// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! A small FTPS client: explicit TLS on the control connection (AUTH TLS),
//! passive data connections under TLS too, and only the commands an upload
//! needs. Data connections resume the control connection's TLS session, and
//! every wait has a limit, so a silent server can't hold an upload forever.

use std::{
    fmt, io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use rustls::{ClientConfig, HandshakeKind, ProtocolVersion, pki_types::ServerName};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{error::Elapsed, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream};

use crate::{
    net::{self, DialError, Login, Reached, dial, open},
    tls::{MissingIssuer, Tls},
};

/// The part of a file written at a time, and so how often progress is reported.
const CHUNK: usize = 64 * 1024;
/// How long to wait for the server's reason after a data connection broke.
const AFTER_ERROR: Duration = Duration::from_secs(5);
/// How long a data connection may stay open after the server confirmed the
/// transfer, for the rest of what it sent to be read.
const GRACE: Duration = Duration::from_millis(500);
/// The most read from a data connection after a file went out.
const DRAIN_LIMIT: usize = 64 * 1024;
const MAX_LINE: usize = 8 * 1024;
const MAX_REPLY: usize = 64 * 1024;

/// How long the waits of a connection may take.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// To open a connection.
    pub connect: Duration,
    /// For the server's reply to a command.
    pub reply: Duration,
    /// For a part of a file to go out; longer means the transfer has stalled.
    pub idle: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            connect: Duration::from_secs(20),
            reply: Duration::from_secs(30),
            idle: Duration::from_secs(30),
        }
    }
}

/// A reply from the server. The text may hold file names, so it's for the
/// screen and never for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub code: u16,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersion {
    Tls12,
    Tls13,
}

impl TlsVersion {
    pub fn as_str(self) -> &'static str {
        match self {
            TlsVersion::Tls12 => "1.2",
            TlsVersion::Tls13 => "1.3",
        }
    }
}

/// A file the server confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    pub bytes: u64,
    /// Its data connection resumed the control connection's TLS session.
    pub resumed: bool,
}

#[derive(Debug)]
pub enum Error {
    /// A name or login holds a line break, which would end the command early,
    /// or is empty.
    BadArgument,
    /// No connection could be opened.
    Connect(io::Error),
    /// The server didn't answer in time.
    Timeout,
    /// The connection closed or broke.
    Network(io::Error),
    /// The server's answer isn't FTP.
    Protocol,
    /// The server doesn't offer TLS.
    NoTls(Reply),
    /// The server's certificate isn't valid for the host. rustls's text.
    Certificate(String),
    /// TLS failed for another reason. rustls's text.
    Tls(String),
    /// The username or password was refused.
    Login(Reply),
    /// The server is busy or closing the connection (421).
    Unavailable(Reply),
    /// The server refused a command.
    Refused(Reply),
    /// The server refused the transfer.
    Transfer(Reply),
    /// All the data went out, but the final reply was lost, for this reason.
    Unconfirmed(&'static str),
    /// Nothing went out for `Options::idle`.
    Stalled,
    /// The file being sent couldn't be read.
    Source(io::Error),
    /// The file being sent ended before its size, or went on past it.
    Changed,
    /// An earlier exchange was cut off, so the server's state isn't known.
    Broken,
}

impl Error {
    /// A fixed code for the log.
    pub fn reason(&self) -> &'static str {
        match self {
            Error::BadArgument => "bad_argument",
            Error::Connect(_) => "connect",
            Error::Timeout => "timeout",
            Error::Network(_) => "network",
            Error::Protocol => "protocol",
            Error::NoTls(_) => "no_tls",
            Error::Certificate(_) => "certificate",
            Error::Tls(_) => "tls",
            Error::Login(_) => "login",
            Error::Unavailable(_) => "unavailable",
            Error::Refused(_) => "refused",
            Error::Transfer(_) => "transfer",
            Error::Unconfirmed(_) => "unconfirmed",
            Error::Stalled => "stalled",
            Error::Source(_) => "source",
            Error::Changed => "changed",
            Error::Broken => "broken",
        }
    }

    pub fn reply(&self) -> Option<&Reply> {
        match self {
            Error::NoTls(reply)
            | Error::Login(reply)
            | Error::Unavailable(reply)
            | Error::Refused(reply)
            | Error::Transfer(reply) => Some(reply),
            _ => None,
        }
    }

    /// What else is known, for the screen and never for the log: the server's
    /// text, or the cause in rustls's or the system's words, which may hold
    /// names from the server's certificate.
    pub fn detail(&self) -> Option<String> {
        match self {
            Error::Connect(e) | Error::Network(e) | Error::Source(e) => Some(e.to_string()),
            Error::Certificate(text) | Error::Tls(text) => Some(text.clone()),
            _ => self.reply().map(|reply| reply.text.clone()),
        }
    }
}

/// The reason and the reply code only, so it's safe to log.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())?;
        match self.reply() {
            Some(reply) => write!(f, " ({})", reply.code),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Error {}

impl From<DialError> for Error {
    fn from(err: DialError) -> Error {
        match err {
            DialError::Timeout => Error::Timeout,
            DialError::Connect(err) => Error::Connect(err),
        }
    }
}

/// A logged-in FTPS connection.
pub struct Client {
    control: Control<TlsStream<TcpStream>>,
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
    /// Where data connections go.
    peer: IpAddr,
    options: Options,
    version: TlsVersion,
    /// False once the server has refused EPSV.
    epsv: bool,
    /// The connection is in TYPE A, after a listing.
    ascii: bool,
    /// Set while an exchange is under way, and left set when one is cut off.
    broken: bool,
    data_connections: u32,
    data_resumed: u32,
}

impl Client {
    /// Connects, switches to TLS and logs in. The password goes out only over
    /// TLS, after the server's certificate has been verified.
    pub async fn connect(tls: &Tls, login: &Login<'_>, options: Options) -> Result<Client, Error> {
        Client::open(tls, login, options, &mut Reached::default()).await
    }

    /// `connect`, noting in `reached` when the server takes the login.
    pub(crate) async fn open(
        tls: &Tls,
        login: &Login<'_>,
        options: Options,
        reached: &mut Reached,
    ) -> Result<Client, Error> {
        check_argument(login.username)?;
        check_argument(login.password)?;
        let name = ServerName::try_from(login.host.to_owned())
            .map_err(|_| Error::Connect(io::ErrorKind::InvalidInput.into()))?;
        let mut completed = false;
        let (stream, peer, config) = loop {
            let tcp = greet(login, options).await?;
            let peer = tcp.peer_addr().map_err(Error::Network)?.ip();
            let config = tls.client_config();
            let handshake = timeout(
                options.reply,
                TlsConnector::from(config.clone()).connect(name.clone(), tcp),
            )
            .await;
            if let Ok(Err(err)) = &handshake
                && !completed
                && let Some(missing) = MissingIssuer::of(err)
            {
                // The server left out an issuer: fetch it, then connect again.
                tls.complete(&missing).await.map_err(Error::Certificate)?;
                completed = true;
                continue;
            }
            break (tls_result(handshake)?, peer, config);
        };
        let version = match stream.get_ref().1.protocol_version() {
            Some(ProtocolVersion::TLSv1_3) => TlsVersion::Tls13,
            _ => TlsVersion::Tls12,
        };
        let mut client = Client {
            control: Control::new(stream, options.reply),
            config,
            name,
            peer,
            options,
            version,
            epsv: true,
            ascii: false,
            broken: false,
            data_connections: 0,
            data_resumed: 0,
        };
        client.log_in(login.username, login.password).await?;
        reached.logged_in = true;
        client.protect().await?;
        Ok(client)
    }

    async fn log_in(&mut self, username: &str, password: &str) -> Result<(), Error> {
        let mut reply = self.command(&format!("USER {username}")).await?;
        if reply.code == 331 {
            reply = self.command(&format!("PASS {password}")).await?;
        }
        match reply.code {
            230 | 202 => Ok(()),
            530 => Err(Error::Login(reply)),
            _ => Err(Error::Refused(reply)),
        }
    }

    /// Data connections under TLS too, and files sent as they are.
    async fn protect(&mut self) -> Result<(), Error> {
        for line in ["PBSZ 0", "PROT P", "TYPE I"] {
            self.expect(line, 200).await?;
        }
        Ok(())
    }

    pub fn tls_version(&self) -> TlsVersion {
        self.version
    }

    /// The data connections opened so far, and how many of them resumed the
    /// control connection's TLS session.
    pub fn data_connections(&self) -> (u32, u32) {
        (self.data_connections, self.data_resumed)
    }

    /// The folder the server put this login in.
    pub async fn pwd(&mut self) -> Result<String, Error> {
        let reply = self.expect("PWD", 257).await?;
        Ok(quoted(&reply.text).unwrap_or_default())
    }

    /// Checks that the connection still answers.
    pub async fn noop(&mut self) -> Result<(), Error> {
        self.expect("NOOP", 200).await.map(drop)
    }

    /// The size of a file on the server, or None when there is no such file.
    pub async fn size(&mut self, path: &str) -> Result<Option<u64>, Error> {
        check_argument(path)?;
        self.binary().await?;
        let reply = self.command(&format!("SIZE {path}")).await?;
        match reply.code {
            213 => reply
                .text
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| Error::Protocol),
            550 => Ok(None),
            _ => Err(Error::Refused(reply)),
        }
    }

    /// False once an exchange broke off midway: the session can't take
    /// another command.
    pub fn usable(&self) -> bool {
        !self.broken
    }

    /// Deletes a file. False when the server has no such file or won't say (550).
    pub async fn delete(&mut self, path: &str) -> Result<bool, Error> {
        check_argument(path)?;
        let reply = self.command(&format!("DELE {path}")).await?;
        match reply.code {
            250 => Ok(true),
            550 => Ok(false),
            _ => Err(Error::Refused(reply)),
        }
    }

    /// The lines in the login folder's listing, to test a login.
    pub async fn list(&mut self) -> Result<usize, Error> {
        self.expect("TYPE A", 200).await?;
        self.ascii = true;
        let mut data = self.transfer("LIST").await?;
        let mut lines = 0;
        let mut last = b'\n';
        let mut buf = [0u8; 8192];
        loop {
            match timeout(self.options.idle, data.stream.read(&mut buf)).await {
                Err(_) => return Err(Error::Stalled),
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    lines += buf[..n].iter().filter(|&&b| b == b'\n').count();
                    last = buf[n - 1];
                }
                // Many servers close without TLS's close_notify; the reply says
                // whether the listing is whole.
                Ok(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Ok(Err(e)) => return Err(Error::Network(e)),
            }
        }
        if last != b'\n' {
            lines += 1;
        }
        // Some servers answer only once the client has closed TLS on the
        // data connection too, and wait until their own time runs out.
        let _ = timeout(self.options.idle, data.stream.shutdown()).await;
        self.finish(data).await?;
        self.binary().await?;
        Ok(lines)
    }

    /// Sends `size` bytes from `body` to `path`, calling `progress` with the
    /// bytes sent so far: zero once STOR is accepted, then after each part.
    /// The file counts as sent only once
    /// the server confirms it, and a body that isn't `size` long is never
    /// confirmed.
    pub async fn store<R>(
        &mut self,
        path: &str,
        mut body: R,
        size: u64,
        mut progress: impl FnMut(u64),
    ) -> Result<Stored, Error>
    where
        R: AsyncRead + Unpin,
    {
        check_argument(path)?;
        self.binary().await?;
        let mut data = self.transfer(&format!("STOR {path}")).await?;
        progress(0);
        let sent = match send(
            &mut body,
            size,
            &mut data.stream,
            self.options.idle,
            &mut progress,
        )
        .await
        {
            Ok(sent) => sent,
            Err(err) => {
                drop(data);
                return Err(self.after_failed_send(err).await);
            }
        };
        let resumed = data.resumed;
        self.finish(data).await.map_err(|e| match e {
            Error::Timeout | Error::Network(_) | Error::Protocol => Error::Unconfirmed(e.reason()),
            other => other,
        })?;
        Ok(Stored {
            bytes: sent,
            resumed,
        })
    }

    /// After dropping an unfinished STOR, the server may still be draining
    /// its socket. Wait for its reply before another connection examines the
    /// file. Never issue another command on this connection.
    pub(crate) async fn wait_for_abort(&mut self) -> Result<(), Error> {
        match self.control.reply().await {
            Ok(_) | Err(Error::Network(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Back to TYPE I after a listing, also one that failed: in TYPE A a
    /// server may change line endings, which would damage a file.
    async fn binary(&mut self) -> Result<(), Error> {
        if self.ascii {
            self.expect("TYPE I", 200).await?;
            self.ascii = false;
        }
        Ok(())
    }

    /// Says goodbye. The connection closes either way.
    pub async fn quit(mut self) {
        let goodbye = async {
            if self.command("QUIT").await.is_ok() {
                let _ = self.control.stream.shutdown().await;
            }
        };
        let _ = timeout(AFTER_ERROR, goodbye).await;
    }

    /// Sends a command and reads its reply. An exchange that doesn't finish,
    /// because it failed or its future was dropped, leaves the client broken.
    async fn command(&mut self, line: &str) -> Result<Reply, Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        self.broken = true;
        self.control.send(line).await?;
        let reply = self.control.reply().await?;
        // The server closes the connection after a 421.
        if reply.code == 421 {
            return Err(Error::Unavailable(reply));
        }
        self.broken = false;
        Ok(reply)
    }

    async fn expect(&mut self, line: &str, code: u16) -> Result<Reply, Error> {
        let reply = self.command(line).await?;
        if reply.code == code {
            Ok(reply)
        } else {
            Err(Error::Refused(reply))
        }
    }

    /// The port of a new passive data connection, which goes to the control
    /// connection's address. The address in a PASV reply is ignored: behind
    /// the server's NAT it may be a private one, and it could be anyone's.
    async fn passive(&mut self) -> Result<u16, Error> {
        if self.epsv {
            let reply = self.command("EPSV").await?;
            match reply.code {
                229 => return epsv_port(&reply.text).ok_or(Error::Protocol),
                500 | 501 | 502 | 504 | 522 => self.epsv = false,
                _ => return Err(Error::Refused(reply)),
            }
        }
        let reply = self.expect("PASV", 227).await?;
        pasv_port(&reply.text).ok_or(Error::Protocol)
    }

    /// Opens a data connection for a command that moves data, up to the
    /// point where the data can flow.
    async fn transfer(&mut self, line: &str) -> Result<Data, Error> {
        let port = self.passive().await?;
        let tcp = open(SocketAddr::new(self.peer, port), self.options.connect).await?;
        // Until the server answers the transfer, closing the data connection
        // resets it, so a server never takes a cut-off file, or an empty one,
        // for a whole one.
        let _ = socket2::SockRef::from(&tcp).set_linger(Some(Duration::ZERO));
        self.broken = true;
        self.control.send(line).await?;
        let handshake = timeout(
            self.options.reply,
            TlsConnector::from(self.config.clone()).connect(self.name.clone(), tcp),
        );
        tokio::pin!(handshake);
        // Servers answer before or after the data connection's handshake.
        let stream = tokio::select! {
            reply = self.control.reply() => {
                let reply = reply?;
                if !(100..200).contains(&reply.code) {
                    return Err(self.refused_transfer(reply));
                }
                tls_result(handshake.await)?
            }
            stream = &mut handshake => match tls_result(stream) {
                Ok(stream) => {
                    let reply = self.control.reply().await?;
                    if !(100..200).contains(&reply.code) {
                        return Err(self.refused_transfer(reply));
                    }
                    stream
                }
                // A server refusing the command may close the data connection
                // before its reply arrives; the reply says why.
                Err(err) => {
                    let wait = self.options.reply.min(AFTER_ERROR);
                    return Err(match timeout(wait, self.control.reply()).await {
                        Ok(Ok(reply)) if !(100..200).contains(&reply.code) => {
                            self.refused_transfer(reply)
                        }
                        _ => err,
                    });
                }
            }
        };
        let resumed = stream.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed);
        self.data_connections += 1;
        self.data_resumed += u32::from(resumed);
        Ok(Data { stream, resumed })
    }

    fn refused_transfer(&mut self, reply: Reply) -> Error {
        if reply.code == 421 {
            return Error::Unavailable(reply);
        }
        self.broken = false;
        Error::Refused(reply)
    }

    /// Reads the server's reply to a finished transfer, and the rest of the
    /// data connection: TLS 1.3 servers send session tickets on it, and
    /// rustls uses a ticket once, so reading them is what lets the next data
    /// connection resume the session too.
    async fn finish(&mut self, mut data: Data) -> Result<(), Error> {
        let reply = {
            let drain = drain(&mut data.stream);
            tokio::pin!(drain);
            tokio::select! {
                biased;
                () = &mut drain => self.control.reply().await,
                reply = self.control.reply() => {
                    let _ = timeout(GRACE, &mut drain).await;
                    reply
                }
            }
        };
        if reply.is_ok() {
            // The server has answered, so the transfer is over either way.
            let _ = socket2::SockRef::from(data.stream.get_ref().0).set_linger(None);
        }
        drop(data);
        let reply = reply?;
        match reply.code {
            226 | 250 => {
                self.broken = false;
                Ok(())
            }
            421 => Err(Error::Unavailable(reply)),
            _ => {
                self.broken = false;
                Err(Error::Transfer(reply))
            }
        }
    }

    /// After a data connection broke, the server's reply usually says why:
    /// 426, 451 or 552. A stall leaves the server's state unknown.
    async fn after_failed_send(&mut self, err: Error) -> Error {
        if !matches!(err, Error::Network(_)) {
            return err;
        }
        match timeout(self.options.reply.min(AFTER_ERROR), self.control.reply()).await {
            Ok(Ok(reply)) if reply.code == 421 => Error::Unavailable(reply),
            Ok(Ok(reply)) => {
                self.broken = false;
                if reply.code >= 400 {
                    Error::Transfer(reply)
                } else {
                    err
                }
            }
            _ => err,
        }
    }
}

/// A data connection, open until its transfer is answered.
struct Data {
    stream: TlsStream<TcpStream>,
    resumed: bool,
}

/// Writes `size` bytes of `body`, then ends our half of the connection: in
/// FTP the end of the connection is the end of the file, so a body that ends
/// early or goes on, as a file rewritten while it's sent, must not get there.
async fn send<R, W>(
    body: &mut R,
    size: u64,
    out: &mut W,
    idle: Duration,
    progress: &mut impl FnMut(u64),
) -> Result<u64, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; CHUNK];
    let mut sent = 0u64;
    loop {
        let n = body.read(&mut buf).await.map_err(Error::Source)?;
        if n == 0 {
            break;
        }
        if sent + n as u64 > size {
            return Err(Error::Changed);
        }
        within(idle, out.write_all(&buf[..n])).await?;
        sent += n as u64;
        progress(sent);
    }
    if sent != size {
        return Err(Error::Changed);
    }
    within(idle, out.shutdown()).await?;
    Ok(sent)
}

async fn within(idle: Duration, write: impl Future<Output = io::Result<()>>) -> Result<(), Error> {
    match timeout(idle, write).await {
        Err(_) => Err(Error::Stalled),
        Ok(Err(e)) => Err(Error::Network(e)),
        Ok(Ok(())) => Ok(()),
    }
}

/// Reads a connection to its end and keeps nothing. An error ends it too: the
/// reply on the control connection says how the transfer went.
async fn drain<S: AsyncRead + Unpin>(stream: &mut S) {
    let mut buf = [0u8; 4096];
    let mut left = DRAIN_LIMIT;
    while left > 0 {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => left = left.saturating_sub(n),
        }
    }
}

fn tls_result(
    result: Result<io::Result<TlsStream<TcpStream>>, Elapsed>,
) -> Result<TlsStream<TcpStream>, Error> {
    match result {
        Err(_) => Err(Error::Timeout),
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(err)) => Err(
            match err
                .get_ref()
                .and_then(|e| e.downcast_ref::<rustls::Error>())
            {
                Some(rustls::Error::InvalidCertificate(e)) => Error::Certificate(e.to_string()),
                Some(e) => Error::Tls(e.to_string()),
                None => Error::Network(err),
            },
        ),
    }
}

/// Opens a control connection up to TLS: the greeting, then AUTH TLS.
async fn greet(login: &Login<'_>, options: Options) -> Result<TcpStream, Error> {
    let tcp = dial(login.host, login.port, options.connect).await?;
    let mut plain = Control::new(tcp, options.reply);
    let mut banner = plain.reply().await?;
    // "120 Ready in a minute" may come before the greeting.
    for _ in 0..3 {
        if !(100..200).contains(&banner.code) {
            break;
        }
        banner = plain.reply().await?;
    }
    match banner.code {
        220 => {}
        421 => return Err(Error::Unavailable(banner)),
        _ => return Err(Error::Refused(banner)),
    }
    plain.send("AUTH TLS").await?;
    let auth = plain.reply().await?;
    if auth.code != 234 {
        return Err(Error::NoTls(auth));
    }
    plain.into_stream()
}

fn check_argument(arg: &str) -> Result<(), Error> {
    if net::sendable(arg) {
        Ok(())
    } else {
        Err(Error::BadArgument)
    }
}

/// The control connection: commands out, replies in.
struct Control<S> {
    stream: S,
    buffer: Vec<u8>,
    limit: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Control<S> {
    fn new(stream: S, limit: Duration) -> Control<S> {
        Control {
            stream,
            buffer: Vec::new(),
            limit,
        }
    }

    async fn send(&mut self, line: &str) -> Result<(), Error> {
        let mut bytes = Vec::with_capacity(line.len() + 2);
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        let write = async {
            self.stream.write_all(&bytes).await?;
            self.stream.flush().await
        };
        match timeout(self.limit, write).await {
            Err(_) => Err(Error::Timeout),
            Ok(Err(e)) => Err(Error::Network(e)),
            Ok(Ok(())) => Ok(()),
        }
    }

    /// The next reply. Safe to cancel: a reply leaves the buffer only once
    /// it's whole.
    async fn reply(&mut self) -> Result<Reply, Error> {
        let limit = self.limit;
        timeout(limit, self.read_reply())
            .await
            .map_err(|_| Error::Timeout)?
    }

    async fn read_reply(&mut self) -> Result<Reply, Error> {
        loop {
            if let Some((reply, used)) = parse_reply(&self.buffer)? {
                self.buffer.drain(..used);
                return Ok(reply);
            }
            let mut chunk = [0u8; 2048];
            let n = self.stream.read(&mut chunk).await.map_err(Error::Network)?;
            if n == 0 {
                return Err(Error::Network(io::ErrorKind::UnexpectedEof.into()));
            }
            self.buffer.extend_from_slice(&chunk[..n]);
        }
    }
}

impl Control<TcpStream> {
    /// The connection, for TLS to take over. Anything the server sent after
    /// its reply to AUTH TLS came in the clear, where anyone on the way could
    /// have put it, so it's an error rather than a reply to the next command.
    fn into_stream(self) -> Result<TcpStream, Error> {
        if self.buffer.is_empty() {
            Ok(self.stream)
        } else {
            Err(Error::Protocol)
        }
    }
}

/// A whole reply at the start of `buffer`, and the bytes it takes. A reply of
/// several lines runs from "123-" to a line starting "123 ".
fn parse_reply(buffer: &[u8]) -> Result<Option<(Reply, usize)>, Error> {
    let mut start = 0;
    let mut code = None;
    let mut lines = Vec::new();
    loop {
        let Some(end) = buffer[start..].iter().position(|&b| b == b'\n') else {
            if buffer.len() - start > MAX_LINE || buffer.len() > MAX_REPLY {
                return Err(Error::Protocol);
            }
            return Ok(None);
        };
        let line = &buffer[start..start + end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        start += end + 1;
        if end > MAX_LINE || start > MAX_REPLY {
            return Err(Error::Protocol);
        }
        let this = reply_code(line);
        match code {
            None => {
                let first = this.ok_or(Error::Protocol)?;
                lines.push(reply_text(&line[3..]));
                if line.get(3) != Some(&b'-') {
                    let text = lines.join("\n");
                    return Ok(Some((Reply { code: first, text }, start)));
                }
                code = Some(first);
            }
            Some(code) if this == Some(code) && line.get(3) != Some(&b'-') => {
                lines.push(reply_text(&line[3..]));
                let text = lines.join("\n");
                return Ok(Some((Reply { code, text }, start)));
            }
            Some(code) if this == Some(code) => lines.push(reply_text(&line[3..])),
            Some(_) => lines.push(reply_text(line)),
        }
    }
}

/// The code a reply line starts with: three digits, then a space, a hyphen or
/// the end of the line.
fn reply_code(line: &[u8]) -> Option<u16> {
    let digits = line.get(..3)?;
    if !digits.iter().all(u8::is_ascii_digit) || !(b'1'..=b'5').contains(&digits[0]) {
        return None;
    }
    if !matches!(line.get(3), None | Some(b' ' | b'-')) {
        return None;
    }
    Some(
        digits
            .iter()
            .fold(0, |code, digit| code * 10 + u16::from(digit - b'0')),
    )
}

fn reply_text(rest: &[u8]) -> String {
    let rest = rest
        .strip_prefix(b" ")
        .or(rest.strip_prefix(b"-"))
        .unwrap_or(rest);
    String::from_utf8_lossy(rest)
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The port in a 229 reply: "Entering Extended Passive Mode (|||6446|)".
fn epsv_port(text: &str) -> Option<u16> {
    let inside = text.split_once('(')?.1.split_once(')')?.0;
    let delimiter = inside.chars().next().filter(char::is_ascii_graphic)?;
    let fields: Vec<&str> = inside.split(delimiter).collect();
    let [a, b, c, port, end] = fields[..] else {
        return None;
    };
    if !(a.is_empty() && b.is_empty() && c.is_empty() && end.is_empty()) {
        return None;
    }
    port.parse().ok().filter(|&port| port != 0)
}

/// The port in a 227 reply: "Entering Passive Mode (h1,h2,h3,h4,p1,p2)".
/// Some servers leave out the parentheses, so the six numbers are looked for
/// anywhere in the text.
fn pasv_port(text: &str) -> Option<u16> {
    text.split(|c: char| !(c.is_ascii_digit() || c == ','))
        .find_map(|run| {
            let numbers = run
                .split(',')
                .map(|n| n.parse::<u8>().ok())
                .collect::<Option<Vec<u8>>>()?;
            let [_, _, _, _, high, low] = numbers[..] else {
                return None;
            };
            Some((u16::from(high) << 8) | u16::from(low))
        })
        .filter(|&port| port != 0)
}

/// The quoted name in a 257 reply, where "" stands for one quote.
fn quoted(text: &str) -> Option<String> {
    let mut chars = text.split_once('"')?.1.chars().peekable();
    let mut name = String::new();
    while let Some(c) = chars.next() {
        if c == '"' {
            if chars.peek() != Some(&'"') {
                return Some(name);
            }
            chars.next();
        }
        name.push(c);
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::testing::{
        Behavior, Ca, FtpsServer, HttpServer, PASSWORD, TLS12_ONLY, TLS13_ONLY, USER,
    };

    fn options() -> Options {
        Options {
            connect: Duration::from_secs(5),
            reply: Duration::from_secs(5),
            idle: Duration::from_secs(5),
        }
    }

    fn login(port: u16) -> Login<'static> {
        Login {
            host: "127.0.0.1",
            port,
            username: USER,
            password: PASSWORD,
        }
    }

    /// A server with a certificate from a fresh test CA, and a `Tls` that trusts it.
    async fn start(behavior: Behavior) -> (Tls, FtpsServer) {
        let ca = Ca::new("XSpace test");
        let (cert, key) = ca.server(None);
        let server = FtpsServer::start(vec![cert, ca.intermediate()], key, behavior).await;
        (Tls::with_roots(ca.roots()).unwrap(), server)
    }

    async fn connect(tls: &Tls, server: &FtpsServer) -> Client {
        Client::connect(tls, &login(server.port), options())
            .await
            .unwrap()
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[tokio::test]
    async fn sends_checks_lists_and_deletes_a_file() {
        let (tls, server) = start(Behavior::default()).await;
        let mut client = connect(&tls, &server).await;
        assert_eq!(client.pwd().await.unwrap(), "/");
        let body = pattern(300_000);
        let mut seen = Vec::new();
        let stored = client
            .store("/a.jpg", &body[..], 300_000, |n| seen.push(n))
            .await
            .unwrap();
        assert_eq!(stored.bytes, 300_000);
        assert!(seen.len() > 1 && seen.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(seen.first(), Some(&0));
        assert_eq!(seen.last(), Some(&300_000));
        assert_eq!(server.state().files["/a.jpg"], body);
        assert_eq!(client.size("/a.jpg").await.unwrap(), Some(300_000));
        assert_eq!(client.list().await.unwrap(), 1);
        assert!(client.delete("/a.jpg").await.unwrap());
        assert_eq!(client.size("/a.jpg").await.unwrap(), None);
        assert!(!client.delete("/a.jpg").await.unwrap());
        client.quit().await;
        assert_eq!(server.state().commands.last().unwrap(), "QUIT");
    }

    #[tokio::test]
    async fn a_listing_closes_its_tls_before_the_reply_is_awaited() {
        let (tls, server) = start(Behavior {
            versions: TLS13_ONLY,
            await_close: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let started = Instant::now();
        assert_eq!(client.list().await.unwrap(), 0);
        // The server would wait 5 s for the client's side of the close.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(client.pwd().await.unwrap(), "/");
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused() {
        let (tls, server) = start(Behavior::default()).await;
        let wrong = Login {
            password: "wrong",
            ..login(server.port)
        };
        let err = Client::connect(&tls, &wrong, options())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(err, Error::Login(Reply { code: 530, .. })),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "login (530)");
    }

    #[tokio::test]
    async fn a_greeting_may_wait_but_not_forever() {
        let (tls, server) = start(Behavior {
            wait_lines: 1,
            ..Behavior::default()
        })
        .await;
        connect(&tls, &server).await.quit().await;
        let (tls, server) = start(Behavior {
            wait_lines: 50,
            ..Behavior::default()
        })
        .await;
        let err = Client::connect(&tls, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(err, Error::Refused(Reply { code: 120, .. })),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn data_connections_resume_the_session_with_tls_1_2() {
        let (tls, server) = start(Behavior {
            versions: TLS12_ONLY,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        assert_eq!(client.tls_version(), TlsVersion::Tls12);
        for i in 0..3 {
            let stored = client
                .store(&format!("/{i}.jpg"), &b"x"[..], 1, |_| {})
                .await;
            assert!(stored.unwrap().resumed);
        }
        let state = server.state();
        assert_eq!((state.data_handshakes, state.data_resumed), (3, 3));
        assert_eq!(client.data_connections(), (3, 3));
    }

    #[tokio::test]
    async fn data_connections_resume_the_session_with_tls_1_3() {
        // One ticket per handshake, and rustls uses each once: the session
        // lasts only if every data connection is read for its new ticket.
        let (tls, server) = start(Behavior {
            versions: TLS13_ONLY,
            tickets: 1,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        assert_eq!(client.tls_version(), TlsVersion::Tls13);
        for i in 0..4 {
            let stored = client
                .store(&format!("/{i}.jpg"), &b"x"[..], 1, |_| {})
                .await;
            assert!(stored.unwrap().resumed, "transfer {i}");
        }
        let state = server.state();
        assert_eq!((state.data_handshakes, state.data_resumed), (4, 4));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_chain_without_intermediates_is_completed_once_per_process() {
        let ca = Ca::new("XSpace test");
        let http = HttpServer::start(ca.intermediate().to_vec());
        let (cert, key) = ca.server(Some(&http.url()));
        // Like Dreamstime: the server sends its own certificate only.
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        let tls = Tls::with_roots(ca.roots()).unwrap();
        connect(&tls, &server).await.quit().await;
        connect(&tls, &server).await.quit().await;
        assert_eq!(http.hits(), 1);
        let another = Tls::with_roots(ca.roots()).unwrap();
        connect(&another, &server).await.quit().await;
        assert_eq!(http.hits(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_fetch_is_not_repeated_right_away() {
        let ca = Ca::new("XSpace test");
        let http = HttpServer::answering("404 Not Found", Vec::new());
        let (cert, key) = ca.server(Some(&http.url()));
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        let tls = Tls::with_roots(ca.roots()).unwrap();
        for _ in 0..2 {
            let err = Client::connect(&tls, &login(server.port), options())
                .await
                .err()
                .unwrap();
            assert!(
                matches!(&err, Error::Certificate(text) if text.contains("404")),
                "{err:?}"
            );
        }
        assert_eq!(http.hits(), 1);
    }

    #[tokio::test]
    async fn a_fetched_certificate_never_becomes_a_root() {
        // Someone on the way presents a certificate of their own and serves
        // its whole chain, root included, from the caIssuers addresses.
        let root_http = HttpServer::start(Vec::new());
        let theirs = Ca::with_root_at("Attacker", &root_http.url());
        root_http.set_body(theirs.root().to_vec());
        let intermediate_http = HttpServer::start(theirs.intermediate().to_vec());
        let (cert, key) = theirs.server(Some(&intermediate_http.url()));
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        let tls = Tls::with_roots(Ca::new("XSpace test").roots()).unwrap();
        let err = Client::connect(&tls, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::Certificate(_)), "{err:?}");
        assert_eq!((intermediate_http.hits(), root_http.hits()), (1, 1));
        assert!(server.state().commands.is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_isnt_the_issuer_is_not_kept() {
        let ca = Ca::new("XSpace test");
        // A captive portal's page, then another CA's certificate.
        let http = HttpServer::start(b"<html>Sign in to the Wi-Fi</html>".to_vec());
        let (cert, key) = ca.server(Some(&http.url()));
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        for wrong in [None, Some(Ca::new("Other").intermediate().to_vec())] {
            if let Some(body) = wrong {
                http.set_body(body);
            }
            let tls = Tls::with_roots(ca.roots()).unwrap();
            let err = Client::connect(&tls, &login(server.port), options())
                .await
                .err()
                .unwrap();
            assert!(
                matches!(&err, Error::Certificate(text) if text.contains("issuer")),
                "{err:?}"
            );
        }
        http.set_body(ca.intermediate().to_vec());
        let tls = Tls::with_roots(ca.roots()).unwrap();
        connect(&tls, &server).await.quit().await;
    }

    #[tokio::test]
    async fn a_chain_that_cannot_be_completed_is_refused_before_the_login() {
        let ca = Ca::new("XSpace test");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/intermediate.der", closed.local_addr().unwrap());
        drop(closed);
        let (cert, key) = ca.server(Some(&url));
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        let tls = Tls::with_roots(ca.roots()).unwrap();
        let err = Client::connect(&tls, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::Certificate(_)), "{err:?}");
        assert!(server.state().commands.is_empty());
    }

    #[tokio::test]
    async fn an_untrusted_certificate_is_refused_before_the_login() {
        let (_, server) = start(Behavior::default()).await;
        let other = Tls::with_roots(Ca::new("Other").roots()).unwrap();
        let err = Client::connect(&other, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::Certificate(_)), "{err:?}");
        assert!(server.state().commands.is_empty());
    }

    #[tokio::test]
    async fn a_ca_issuers_answer_over_64_kb_is_refused() {
        let ca = Ca::new("XSpace test");
        let http = HttpServer::start(vec![0x30; 64 * 1024 + 1]);
        let (cert, key) = ca.server(Some(&http.url()));
        let server = FtpsServer::start(vec![cert], key, Behavior::default()).await;
        let tls = Tls::with_roots(ca.roots()).unwrap();
        let err = Client::connect(&tls, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(&err, Error::Certificate(text) if text.contains("64 KB")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_refused_overwrite_leaves_the_connection_usable() {
        let (tls, server) = start(Behavior {
            refuse_overwrite: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        client
            .store("/a.jpg", &b"first"[..], 5, |_| {})
            .await
            .unwrap();
        let err = client
            .store("/a.jpg", &b"second"[..], 6, |_| {})
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Refused(Reply { code: 550, .. })),
            "{err:?}"
        );
        client.noop().await.unwrap();
        assert!(client.delete("/a.jpg").await.unwrap());
        client
            .store("/a.jpg", &b"second"[..], 6, |_| {})
            .await
            .unwrap();
        assert_eq!(server.state().files["/a.jpg"], b"second");
    }

    #[tokio::test]
    async fn a_slow_server_gets_the_whole_file() {
        // Each wait is far shorter than the idle limit; the transfer as a whole
        // takes longer than it.
        let (tls, server) = start(Behavior {
            read_pause: Some(Duration::from_millis(5)),
            ..Behavior::default()
        })
        .await;
        let mut client = Client::connect(
            &tls,
            &login(server.port),
            Options {
                idle: Duration::from_millis(250),
                ..options()
            },
        )
        .await
        .unwrap();
        let body = pattern(1 << 20);
        let mut reports = 0;
        client
            .store("/slow.mp4", &body[..], 1 << 20, |_| reports += 1)
            .await
            .unwrap();
        assert_eq!(reports, 17);
        assert_eq!(server.state().files["/slow.mp4"], body);
    }

    #[tokio::test]
    async fn a_server_that_stops_reading_stalls_the_transfer() {
        let (tls, server) = start(Behavior {
            stall: true,
            ..Behavior::default()
        })
        .await;
        let mut client = Client::connect(
            &tls,
            &login(server.port),
            Options {
                idle: Duration::from_millis(300),
                ..options()
            },
        )
        .await
        .unwrap();
        // Far more than the socket buffers on both ends hold.
        let body = tokio::io::repeat(7).take(256 << 20);
        let started = Instant::now();
        let err = client
            .store("/big.mp4", body, 256 << 20, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Stalled), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(client.noop().await, Err(Error::Broken)));
    }

    #[tokio::test]
    async fn a_cut_data_connection_fails_the_transfer() {
        let (tls, server) = start(Behavior {
            cut_after: Some(100_000),
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let err = client
            .store("/a.mp4", &pattern(4 << 20)[..], 4 << 20, |_| {})
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Transfer(Reply { code: 426, .. })),
            "{err:?}"
        );
        assert!(server.state().files["/a.mp4"].len() < 4 << 20);
        // What's left of it can be deleted over the same connection.
        assert!(client.delete("/a.mp4").await.unwrap());
    }

    #[tokio::test]
    async fn a_busy_server_cutting_a_transfer_is_unavailable() {
        let (tls, server) = start(Behavior {
            cut_after: Some(100_000),
            busy_on_cut: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let err = client
            .store("/a.mp4", &pattern(4 << 20)[..], 4 << 20, |_| {})
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Unavailable(Reply { code: 421, .. })),
            "{err:?}"
        );
        assert!(matches!(client.noop().await, Err(Error::Broken)));
    }

    #[tokio::test]
    async fn a_lost_control_connection_fails_the_transfer() {
        let (tls, server) = start(Behavior {
            hang_up_after: Some(100_000),
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let err = client
            .store("/a.mp4", &pattern(4 << 20)[..], 4 << 20, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Network(_)), "{err:?}");
        assert!(matches!(client.noop().await, Err(Error::Broken)));
    }

    #[tokio::test]
    async fn a_stopped_transfer_resets_the_data_connection() {
        // TLS 1.2 sends no tickets, so no unread data makes the close a reset
        // by itself, and the server reads slowly enough to be stopped midway.
        let (tls, server) = start(Behavior {
            versions: TLS12_ONLY,
            read_pause: Some(Duration::from_millis(20)),
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let body = pattern(8 << 20);
        let stopped = timeout(
            Duration::from_millis(300),
            client.store("/a.mp4", &body[..], 8 << 20, |_| {}),
        )
        .await;
        assert!(stopped.is_err());
        assert!(matches!(client.noop().await, Err(Error::Broken)));
        assert_eq!(
            aborted(&server, 1).await,
            1,
            "the server took a shorter file as whole"
        );
        assert!(server.state().files["/a.mp4"].len() < body.len());
    }

    #[tokio::test]
    async fn a_failed_listing_leaves_uploads_in_binary_mode() {
        let (tls, server) = start(Behavior {
            refuse_list: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        let err = client.list().await.unwrap_err();
        assert!(
            matches!(err, Error::Refused(Reply { code: 550, .. })),
            "{err:?}"
        );
        client
            .store("/a.jpg", &b"\r\n"[..], 2, |_| {})
            .await
            .unwrap();
        let state = server.state();
        let after: Vec<&str> = state
            .commands
            .iter()
            .skip_while(|c| *c != "LIST")
            .map(String::as_str)
            .collect();
        assert_eq!(after[..3], ["LIST", "TYPE I", "EPSV"]);
    }

    /// Waits for the server to count an aborted transfer.
    async fn aborted(server: &FtpsServer, count: usize) -> usize {
        let started = Instant::now();
        while server.state().aborted < count && started.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server.state().aborted
    }

    #[tokio::test]
    async fn a_data_connection_the_server_never_answers_is_reset() {
        // TLS 1.2: no unread ticket makes the close a reset by itself.
        let (tls, server) = start(Behavior {
            versions: TLS12_ONLY,
            silent: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        // Only now: a busy machine can take longer than this to log in.
        client.options.reply = Duration::from_millis(500);
        client.control.limit = Duration::from_millis(500);
        let err = client
            .store("/a.jpg", &b"x"[..], 1, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Timeout), "{err:?}");
        assert_eq!(
            aborted(&server, 1).await,
            1,
            "the server took an empty file as whole"
        );
    }

    #[tokio::test]
    async fn a_file_that_changes_while_it_is_sent_is_never_confirmed() {
        let (tls, server) = start(Behavior::default()).await;
        for (name, len) in [("/short.jpg", 1000), ("/long.jpg", 3000)] {
            let mut client = connect(&tls, &server).await;
            let mut most = 0;
            let err = client
                .store(name, &pattern(len)[..], 2000, |sent| most = sent)
                .await
                .unwrap_err();
            assert!(matches!(err, Error::Changed), "{name}: {err:?}");
            assert!(most <= 2000, "{name}: {most} bytes went out");
        }
        // The server saw a reset, or nothing at all if it came during the
        // handshake, but never the end of a file.
        assert!(server.state().whole.is_empty());
    }

    #[tokio::test]
    async fn without_epsv_data_connections_fall_back_to_pasv() {
        let (tls, server) = start(Behavior {
            epsv: false,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        client.store("/a.jpg", &b"a"[..], 1, |_| {}).await.unwrap();
        client.store("/b.jpg", &b"b"[..], 1, |_| {}).await.unwrap();
        let state = server.state();
        let count = |verb: &str| state.commands.iter().filter(|c| *c == verb).count();
        assert_eq!((count("EPSV"), count("PASV")), (1, 2));
        assert_eq!(state.files.len(), 2);
    }

    #[tokio::test]
    async fn a_server_that_answers_after_the_data_handshake_works() {
        let (tls, server) = start(Behavior {
            late_reply: true,
            ..Behavior::default()
        })
        .await;
        let mut client = connect(&tls, &server).await;
        client
            .store("/a.jpg", &b"late"[..], 4, |_| {})
            .await
            .unwrap();
        assert_eq!(server.state().files["/a.jpg"], b"late");
    }

    #[tokio::test]
    async fn text_sent_in_the_clear_after_auth_tls_is_refused() {
        let (tls, server) = start(Behavior {
            inject: true,
            ..Behavior::default()
        })
        .await;
        let err = Client::connect(&tls, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::Protocol), "{err:?}");
        assert!(server.state().commands.is_empty());
    }

    #[tokio::test]
    async fn names_with_line_breaks_are_never_sent() {
        let (tls, server) = start(Behavior::default()).await;
        let mut client = connect(&tls, &server).await;
        let err = client
            .store("/a.jpg\r\nDELE /b.jpg", &b"x"[..], 1, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::BadArgument));
        assert!(matches!(client.size("a\nb").await, Err(Error::BadArgument)));
        assert!(matches!(client.delete("").await, Err(Error::BadArgument)));
        client.noop().await.unwrap();
        let bad = Login {
            password: "pass\r\nDELE /b.jpg",
            ..login(server.port)
        };
        let err = Client::connect(&tls, &bad, options()).await.err().unwrap();
        assert!(matches!(err, Error::BadArgument));
        let sent = &server.state().commands;
        assert!(
            !sent
                .iter()
                .any(|c| c.contains("DELE") || c.contains("STOR"))
        );
        assert_eq!(sent.iter().filter(|c| c.starts_with("USER")).count(), 1);
    }

    #[test]
    fn replies_are_read_whole() {
        let parse = |s: &str| parse_reply(s.as_bytes()).unwrap();
        assert_eq!(
            parse("220 Ready\r\n"),
            Some((
                Reply {
                    code: 220,
                    text: "Ready".into()
                },
                11
            ))
        );
        assert_eq!(parse("220 Ready\n").unwrap().1, 10);
        assert_eq!(parse("200\r\n").unwrap().0.text, "");
        assert_eq!(parse("220 Rea"), None);
        assert_eq!(
            parse("230-Welcome\r\n to the\r\n230 Logged in\r\n"),
            Some((
                Reply {
                    code: 230,
                    text: "Welcome\nto the\nLogged in".into()
                },
                37
            ))
        );
        assert_eq!(parse("230-Welcome\r\n230-More\r\n"), None);
        // Another code inside a reply of several lines is part of its text.
        let (reply, used) = parse("211-Features:\r\n 213 SIZE\r\n211 End\r\n200 Next\r\n").unwrap();
        assert_eq!((reply.code, used), (211, 35));
        assert_eq!(reply.text, "Features:\n213 SIZE\nEnd");
        assert_eq!(
            parse("226 \x1b[31mDone\x07\r\n").unwrap().0.text,
            "[31mDone"
        );
        for bad in [
            "HTTP/1.1 400\r\n",
            "22 Short\r\n",
            "2200 Long\r\n",
            "600 Code\r\n",
            "\r\n",
        ] {
            assert!(
                matches!(parse_reply(bad.as_bytes()), Err(Error::Protocol)),
                "{bad:?}"
            );
        }
        let endless = vec![b'2'; MAX_LINE + 1];
        assert!(matches!(parse_reply(&endless), Err(Error::Protocol)));
    }

    #[test]
    fn passive_ports_are_read_from_replies() {
        assert_eq!(
            epsv_port("Entering Extended Passive Mode (|||6446|)"),
            Some(6446)
        );
        assert_eq!(epsv_port("Extended (!!!21!)"), Some(21));
        for bad in [
            "(|||0|)",
            "(||1|6446|)",
            "(|||6446)",
            "(|||70000|)",
            "no port",
            "( || 1|)",
        ] {
            assert_eq!(epsv_port(bad), None, "{bad}");
        }
        assert_eq!(
            pasv_port("Entering Passive Mode (10,0,0,1,195,80)."),
            Some(50000)
        );
        assert_eq!(pasv_port("Entering Passive Mode 10,0,0,1,4,1"), Some(1025));
        assert_eq!(pasv_port("Mode 2 (10,0,0,1,4,1)"), Some(1025));
        for bad in ["(10,0,0,1,256,1)", "(10,0,0,1,4)", "(10,0,0,1,0,0)", "none"] {
            assert_eq!(pasv_port(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_folder_is_read_from_a_pwd_reply() {
        assert_eq!(quoted("\"/\" is the current folder").as_deref(), Some("/"));
        assert_eq!(quoted("\"/a \"\"b\"\"\" here").as_deref(), Some("/a \"b\""));
        assert_eq!(quoted("no quotes"), None);
        assert_eq!(quoted("\"unterminated"), None);
    }

    #[test]
    fn errors_show_codes_and_keep_the_text_for_the_screen() {
        let text = "secret.jpg: Overwrite permission denied";
        let err = Error::Refused(Reply {
            code: 550,
            text: text.into(),
        });
        assert_eq!(
            (err.to_string().as_str(), err.reason()),
            ("refused (550)", "refused")
        );
        assert_eq!(err.detail().as_deref(), Some(text));
        let err = Error::Certificate("presented other.example".into());
        assert_eq!(err.to_string(), "certificate");
        assert!(err.detail().unwrap().contains("other.example"));
        assert_eq!(
            (Error::Stalled.to_string(), Error::Stalled.detail()),
            ("stalled".into(), None)
        );
    }
}
