// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! A small SFTP client: SSH with the server's host key checked against
//! XSpace's record (`known_hosts`), a password login, and only the requests
//! an upload needs. A file counts as sent once the server confirms its CLOSE.
//! A transfer that fails or is stopped never sends one: the connection is cut
//! instead, so the server can't take part of a file for all of it. AWS
//! Transfer keeps such a part under the file's name all the same, so it has
//! to be deleted over a new connection.

use std::{
    borrow::Cow,
    collections::VecDeque,
    fmt, io,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};

use russh::{
    ChannelMsg, Disconnect, MethodSet, Preferred,
    client::{self, AuthResult, Handle},
    kex,
    keys::{Algorithm, PublicKey, PublicKeyOrCertificate},
};
use russh_sftp::{
    client::{RawSftpSession, error::Error as SftpError, rawsession::PendingWrite},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::timeout,
};

use crate::{
    known_hosts::{KnownHosts, Verdict, fingerprint},
    net::{self, DialError, Login, Reached, dial},
};

/// The data in one write: what OpenSSH's sftp sends, and what every server
/// takes.
const WRITE_LEN: usize = 32 * 1024;
/// An SSH keepalive goes out when the server has been quiet this long, as
/// OpenSSH's ServerAliveInterval: it keeps a NAT from dropping a connection
/// that waits on a server taking in a big file.
const KEEPALIVE: Duration = Duration::from_secs(60);
/// How long a goodbye may take.
const GOODBYE: Duration = Duration::from_secs(5);
/// The key exchanges offered. russh's own list has no ECDH over NIST curves,
/// and AWS Transfer, behind Vecteezy, offers no curve25519.
const KEX: &[kex::Name] = &[
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::ECDH_SHA2_NISTP256,
    kex::DH_GEX_SHA256,
    kex::DH_G14_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

/// How long the waits of a connection may take, and how many writes may be
/// in flight.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// To open the TCP connection.
    pub connect: Duration,
    /// For each step of the handshake and the login, and for the reply to a
    /// request.
    pub reply: Duration,
    /// For the oldest write in flight to be confirmed; longer means the
    /// transfer has stalled.
    pub idle: Duration,
    /// For the server to confirm a whole file. Some take a while: AWS
    /// Transfer puts the file together in S3 then.
    pub close: Duration,
    /// Writes in flight at once. A connection sends at most this many times
    /// 32 KiB per round trip to the server.
    pub requests: usize,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            connect: Duration::from_secs(20),
            reply: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            close: Duration::from_secs(120),
            requests: 64,
        }
    }
}

/// An SFTP status from the server. Its text may hold file names, so it's for
/// the screen and never for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub code: u32,
    pub text: String,
}

const NO_SUCH_FILE: u32 = StatusCode::NoSuchFile as u32;

impl From<russh_sftp::protocol::Status> for Status {
    fn from(status: russh_sftp::protocol::Status) -> Status {
        Status {
            code: status.status_code as u32,
            text: status
                .error_message
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .to_owned(),
        }
    }
}

/// The host key a server showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    pub algorithm: String,
    /// "SHA256:" and base64, as OpenSSH shows it.
    pub fingerprint: String,
    /// This was the first connection to the server, and its key is now on
    /// record.
    pub learned: bool,
}

/// A file the server took whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    pub bytes: u64,
}

#[derive(Debug)]
pub enum Error {
    /// A name or login is empty, or holds a line break or a NUL.
    BadArgument,
    /// No connection could be opened.
    Connect(io::Error),
    /// The server didn't answer in time.
    Timeout,
    /// The connection closed or broke. The libraries' text.
    Network(String),
    /// The server's answer isn't SSH or SFTP.
    Protocol,
    /// SSH failed: no algorithm in common with the server, or a bad
    /// signature. russh's text.
    Ssh(String),
    /// The server showed another host key than the one on record. Whoever
    /// answered may not be the server, so nothing more was sent.
    HostKeyChanged {
        shown: String,
        recorded: Option<String>,
    },
    /// The record of host keys couldn't be read or written.
    KnownHosts(io::Error),
    /// The username or password was refused. The login methods the server
    /// takes, for the screen.
    Login(String),
    /// The server took the login, and won't start SFTP for it.
    NoSftp,
    /// The server refused a request.
    Refused(Status),
    /// The server didn't take the file: a write or its close failed.
    Transfer(Status),
    /// All of the file went out and its close was sent, but the server didn't
    /// confirm it, for this reason: it may have taken the file. Its size on
    /// the server tells.
    Unconfirmed(&'static str),
    /// No write was confirmed for `Options::idle`.
    Stalled,
    /// The file being sent couldn't be read.
    Source(io::Error),
    /// The file being sent ended before its size, or went on past it.
    Changed,
    /// An earlier exchange was cut off, so the server's state isn't known.
    Broken,
}

impl Error {
    /// A fixed code for the log, the same as FTPS's where they mean the same.
    pub fn reason(&self) -> &'static str {
        match self {
            Error::BadArgument => "bad_argument",
            Error::Connect(_) => "connect",
            Error::Timeout => "timeout",
            Error::Network(_) => "network",
            Error::Protocol => "protocol",
            Error::Ssh(_) => "ssh",
            Error::HostKeyChanged { .. } => "host_key_changed",
            Error::KnownHosts(_) => "known_hosts",
            Error::Login(_) => "login",
            Error::NoSftp => "no_sftp",
            Error::Refused(_) => "refused",
            Error::Transfer(_) => "transfer",
            Error::Unconfirmed(_) => "unconfirmed",
            Error::Stalled => "stalled",
            Error::Source(_) => "source",
            Error::Changed => "changed",
            Error::Broken => "broken",
        }
    }

    pub fn status(&self) -> Option<&Status> {
        match self {
            Error::Refused(status) | Error::Transfer(status) => Some(status),
            _ => None,
        }
    }

    /// What else is known, for the screen and never for the log: the
    /// server's text, the cause in the libraries' or the system's words, the
    /// login methods the server takes, or the fingerprint of the key shown.
    pub fn detail(&self) -> Option<String> {
        match self {
            Error::Connect(e) | Error::Source(e) | Error::KnownHosts(e) => Some(e.to_string()),
            Error::Network(text) | Error::Ssh(text) | Error::Login(text) => Some(text.clone()),
            Error::HostKeyChanged { shown, .. } => Some(shown.clone()),
            _ => self.status().map(|status| status.text.clone()),
        }
    }
}

/// The reason and the status code only, so it's safe to log.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())?;
        match self.status() {
            Some(status) => write!(f, " ({})", status.code),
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

/// A logged-in SFTP connection.
pub struct Client {
    ssh: Handle<Checker>,
    sftp: RawSftpSession,
    cutter: Cutter,
    options: Options,
    host_key: HostKey,
    #[cfg(test)]
    keys_exchanged: Arc<AtomicBool>,
    /// Set while an exchange is under way, and left set when one is cut off.
    broken: bool,
}

impl Client {
    /// Connects, checks the server's host key against the record, logs in
    /// and starts SFTP. The password goes out only to a server whose key is
    /// on record, or that is new and whose key is then recorded.
    pub async fn connect(
        known: &KnownHosts,
        login: &Login<'_>,
        options: Options,
    ) -> Result<Client, Error> {
        Client::open(known, login, options, &mut Reached::default()).await
    }

    /// `connect`, noting in `reached` the host key once the record trusts it,
    /// and when the server takes the login.
    pub(crate) async fn open(
        known: &KnownHosts,
        login: &Login<'_>,
        options: Options,
        reached: &mut Reached,
    ) -> Result<Client, Error> {
        check_argument(login.username)?;
        check_argument(login.password)?;
        let (tcp, cutter) = cuttable(dial(login.host, login.port, options.connect).await?);
        let seen = Arc::new(Mutex::new(None));
        let checker = Checker {
            known: known.clone(),
            host: login.host.to_owned(),
            port: login.port,
            seen: seen.clone(),
            #[cfg(test)]
            keys_exchanged: Arc::default(),
        };
        #[cfg(test)]
        let keys_exchanged = checker.keys_exchanged.clone();
        let recorded = known.recorded_algorithm(login.host, login.port);
        let config = Arc::new(client::Config {
            preferred: Preferred {
                kex: Cow::Borrowed(KEX),
                key: Cow::Owned(host_key_order(recorded.as_ref())),
                ..Preferred::DEFAULT
            },
            keepalive_interval: Some(KEEPALIVE),
            ..client::Config::default()
        });
        let handshake = timeout(options.reply, client::connect_stream(config, tcp, checker)).await;
        let seen = take(&seen);
        // A key the record trusts, and may have just taken in, also when the
        // handshake failed after the check.
        if let Some(Seen::Key {
            key,
            verdict: Ok(verdict @ (Verdict::Known | Verdict::Learned)),
        }) = &seen
        {
            reached.host_key = Some(HostKey {
                algorithm: key.algorithm().to_string(),
                fingerprint: fingerprint(key),
                learned: *verdict == Verdict::Learned,
            });
        }
        let mut ssh = match handshake {
            Err(_) => return Err(Error::Timeout),
            Ok(Err(err)) => return Err(refused_handshake(err, seen)),
            Ok(Ok(ssh)) => ssh,
        };
        let host_key = reached.host_key.clone().ok_or(Error::Protocol)?;
        let auth = timeout(
            options.reply,
            ssh.authenticate_password(login.username, login.password),
        )
        .await;
        match auth {
            Err(_) => return Err(Error::Timeout),
            Ok(Err(err)) => return Err(ssh_error(err)),
            Ok(Ok(AuthResult::Success)) => reached.logged_in = true,
            Ok(Ok(AuthResult::Failure {
                remaining_methods, ..
            })) => return Err(Error::Login(methods(&remaining_methods))),
        }
        let sftp = timeout(options.reply, start_sftp(&ssh, &options))
            .await
            .map_err(|_| Error::Timeout)??;
        Ok(Client {
            ssh,
            sftp,
            cutter,
            options,
            host_key,
            #[cfg(test)]
            keys_exchanged,
            broken: false,
        })
    }

    pub fn host_key(&self) -> &HostKey {
        &self.host_key
    }

    /// False once an exchange was cut off, a transfer failed after the file
    /// was opened, or the server ended the connection: a new one is needed.
    pub fn usable(&self) -> bool {
        !self.broken && !self.ssh.is_closed()
    }

    /// The folder the server put this login in.
    pub async fn pwd(&mut self) -> Result<String, Error> {
        self.begin()?;
        let result = within(self.options.reply, self.sftp.realpath(".")).await;
        self.answered(&result);
        let name = result?;
        name.files
            .into_iter()
            .next()
            .map(|file| file.filename)
            .ok_or(Error::Protocol)
    }

    /// The size of a file on the server, or None when there is no such file.
    pub async fn size(&mut self, path: &str) -> Result<Option<u64>, Error> {
        check_argument(path)?;
        self.begin()?;
        let result = within(self.options.reply, self.sftp.stat(path)).await;
        self.answered(&result);
        match result {
            Ok(attrs) => attrs.attrs.size.map(Some).ok_or(Error::Protocol),
            Err(Error::Refused(status)) if status.code == NO_SUCH_FILE => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Deletes a file. False when the server has no such file.
    pub async fn delete(&mut self, path: &str) -> Result<bool, Error> {
        check_argument(path)?;
        self.begin()?;
        let result = within(self.options.reply, self.sftp.remove(path)).await;
        self.answered(&result);
        match result {
            Ok(_) => Ok(true),
            Err(Error::Refused(status)) if status.code == NO_SUCH_FILE => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// The entries in the login folder, to test a login.
    pub async fn list(&mut self) -> Result<usize, Error> {
        self.begin()?;
        let result = entries(&self.sftp, self.options.reply).await;
        self.answered(&result);
        result
    }

    /// Sends `size` bytes from `body` to a new file at `path`, calling `progress` with the
    /// bytes confirmed so far: zero once OPEN succeeds, then after each
    /// confirmed write. The file counts as sent only
    /// once the server confirms its close, which is never asked for a body
    /// that isn't `size` long or a transfer that went wrong: the connection
    /// is cut instead, also when the returned future is dropped.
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
        self.begin()?;
        // From the open on, the file may be open on the server.
        let unfinished = Unfinished(Some(&self.cutter.0));
        // Another writer can create the file between STAT and OPEN.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let opened = within(
            self.options.reply,
            self.sftp.open(path, flags, FileAttributes::empty()),
        )
        .await;
        let handle = match opened {
            Ok(opened) => opened.handle,
            Err(err @ Error::Refused(_)) => {
                unfinished.finish();
                self.broken = false;
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        progress(0);
        send(
            &self.sftp,
            handle.as_bytes(),
            &mut body,
            size,
            &self.options,
            &mut progress,
        )
        .await?;
        match timeout(self.options.close, self.sftp.close(handle)).await {
            Ok(Ok(_)) => {
                unfinished.finish();
                self.broken = false;
                Ok(Stored { bytes: size })
            }
            // The server has answered: the handle is closed, and the
            // connection can go on.
            Ok(Err(SftpError::Status(status))) => {
                unfinished.finish();
                self.broken = false;
                Err(Error::Transfer(status.into()))
            }
            // The server has all of the file, and may or may not have had
            // the close.
            Err(_) => Err(Error::Unconfirmed(Error::Timeout.reason())),
            Ok(Err(err)) => Err(Error::Unconfirmed(sftp_error(err).reason())),
        }
    }

    /// Says goodbye. The connection closes either way.
    pub async fn quit(mut self) {
        let goodbye = async {
            let _ = self.sftp.close_session();
            if self
                .ssh
                .disconnect(Disconnect::ByApplication, "", "en")
                .await
                .is_ok()
            {
                let _ = (&mut self.ssh).await;
            }
        };
        let _ = timeout(GOODBYE, goodbye).await;
    }

    fn begin(&mut self) -> Result<(), Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        self.broken = true;
        Ok(())
    }

    /// A reply from the server, even a refusal, means the exchange is over.
    fn answered<T>(&mut self, result: &Result<T, Error>) {
        if matches!(result, Ok(_) | Err(Error::Refused(_))) {
            self.broken = false;
        }
    }
}

/// Counts the entries of the login folder, and closes it again unless the
/// connection broke.
async fn entries(sftp: &RawSftpSession, limit: Duration) -> Result<usize, Error> {
    let handle = within(limit, sftp.opendir(".")).await?.handle;
    let mut entries = 0;
    let listed = loop {
        match within(limit, sftp.readdir(handle.clone())).await {
            Ok(name) => {
                entries += name
                    .files
                    .iter()
                    .filter(|file| file.filename != "." && file.filename != "..")
                    .count();
            }
            Err(Error::Refused(status)) if status.code == StatusCode::Eof as u32 => {
                break Ok(entries);
            }
            Err(err) => break Err(err),
        }
    };
    if matches!(listed, Ok(_) | Err(Error::Refused(_))) {
        within(limit, sftp.close(handle)).await?;
    }
    listed
}

/// Writes `size` bytes of `body`, at most `Options::requests` writes in
/// flight, and waits for the server to confirm them all.
async fn send<R: AsyncRead + Unpin>(
    sftp: &RawSftpSession,
    handle: &[u8],
    body: &mut R,
    size: u64,
    options: &Options,
    progress: &mut impl FnMut(u64),
) -> Result<(), Error> {
    let mut buf = vec![0u8; WRITE_LEN];
    let mut in_flight = VecDeque::new();
    let mut sent = 0u64;
    loop {
        let n = fill(body, &mut buf).await.map_err(Error::Source)?;
        if n == 0 {
            break;
        }
        if sent + n as u64 > size {
            return Err(Error::Changed);
        }
        if in_flight.len() >= options.requests.max(1)
            && let Some(oldest) = in_flight.pop_front()
        {
            confirmed(oldest, options.idle, progress).await?;
        }
        let write = sftp
            .write_nowait(handle, sent, &buf[..n])
            .map_err(sftp_error)?;
        sent += n as u64;
        in_flight.push_back((write, sent));
    }
    if sent != size {
        return Err(Error::Changed);
    }
    while let Some(oldest) = in_flight.pop_front() {
        confirmed(oldest, options.idle, progress).await?;
    }
    Ok(())
}

/// Waits for the oldest write in flight. Waiting for them in order means what
/// is confirmed is always a whole start of the file.
async fn confirmed(
    (write, end): (PendingWrite, u64),
    idle: Duration,
    progress: &mut impl FnMut(u64),
) -> Result<(), Error> {
    match timeout(idle, write).await {
        Err(_) => Err(Error::Stalled),
        Ok(Ok(_)) => {
            progress(end);
            Ok(())
        }
        Ok(Err(SftpError::Status(status))) => Err(Error::Transfer(status.into())),
        Ok(Err(err)) => Err(sftp_error(err)),
    }
}

/// Reads until `buf` is full or `body` ends, so writes stay whole.
async fn fill<R: AsyncRead + Unpin>(body: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match body.read(&mut buf[filled..]).await? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Opens a session channel and starts SFTP on it.
async fn start_sftp(ssh: &Handle<Checker>, options: &Options) -> Result<RawSftpSession, Error> {
    let mut channel = ssh.channel_open_session().await.map_err(ssh_error)?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(ssh_error)?;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::Failure) => return Err(Error::NoSftp),
            // The libraries have no words for this one.
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                return Err(Error::Network(String::new()));
            }
            Some(_) => {}
        }
    }
    let longest = options.reply.max(options.idle).max(options.close);
    let config = russh_sftp::client::Config {
        // XSpace's own limits end every wait; this one never comes first.
        request_timeout_secs: longest.as_secs().saturating_add(60),
        ..russh_sftp::client::Config::default()
    };
    let sftp = RawSftpSession::new_with_config(channel.into_stream(), config);
    let version = sftp.init().await.map_err(sftp_error)?;
    if version.version != 3 {
        return Err(Error::Protocol);
    }
    Ok(sftp)
}

/// The host key algorithms to ask for: the kind of the key on record first,
/// so a server with keys of several kinds shows that one, rather than another
/// one that would then be refused.
fn host_key_order(recorded: Option<&Algorithm>) -> Vec<Algorithm> {
    let mut order = Preferred::DEFAULT.key.to_vec();
    if let Some(recorded) = recorded {
        order.sort_by_key(|algorithm| !same_kind(algorithm, recorded));
    }
    order
}

/// An RSA key signs with any of the RSA hashes.
fn same_kind(a: &Algorithm, b: &Algorithm) -> bool {
    match (a, b) {
        (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
        _ => a == b,
    }
}

/// Checks the server's host key during the handshake, and keeps what it saw.
struct Checker {
    known: KnownHosts,
    host: String,
    port: u16,
    seen: Arc<Mutex<Option<Seen>>>,
    #[cfg(test)]
    keys_exchanged: Arc<AtomicBool>,
}

enum Seen {
    Key {
        key: PublicKey,
        verdict: io::Result<Verdict>,
    },
    /// XSpace asks for no certificates, so a server showing one is odd.
    Certificate,
}

impl client::Handler for Checker {
    type Error = russh::Error;

    #[cfg(test)]
    async fn kex_done(
        &mut self,
        _: Option<&[u8]>,
        _: &russh::Names,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.keys_exchanged.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        shown: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let seen = match shown {
            PublicKeyOrCertificate::PublicKey { key, .. } => Seen::Key {
                verdict: self.known.check(&self.host, self.port, key),
                key: key.clone(),
            },
            PublicKeyOrCertificate::Certificate(_) => Seen::Certificate,
        };
        let trusted = matches!(
            seen,
            Seen::Key {
                verdict: Ok(Verdict::Known | Verdict::Learned),
                ..
            }
        );
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(seen);
        Ok(trusted)
    }
}

fn take(seen: &Mutex<Option<Seen>>) -> Option<Seen> {
    seen.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// Why the handshake failed: what the check of the host key found, if it
/// refused the key, or else russh's reason.
fn refused_handshake(err: russh::Error, seen: Option<Seen>) -> Error {
    match seen {
        Some(Seen::Key {
            key,
            verdict: Ok(Verdict::Changed { recorded }),
        }) => Error::HostKeyChanged {
            shown: fingerprint(&key),
            recorded,
        },
        Some(Seen::Key {
            verdict: Err(e), ..
        }) => Error::KnownHosts(e),
        // XSpace asks for no certificates, and russh has no words for this.
        Some(Seen::Certificate) => Error::Ssh(String::new()),
        _ => ssh_error(err),
    }
}

fn ssh_error(err: russh::Error) -> Error {
    match err {
        russh::Error::IO(e) => Error::Network(e.to_string()),
        russh::Error::Disconnect
        | russh::Error::HUP
        | russh::Error::SendError
        | russh::Error::WrongChannel => Error::Network(err.to_string()),
        russh::Error::ConnectionTimeout
        | russh::Error::KeepaliveTimeout
        | russh::Error::InactivityTimeout
        | russh::Error::Elapsed(_) => Error::Timeout,
        russh::Error::Version => Error::Protocol,
        err => Error::Ssh(err.to_string()),
    }
}

fn sftp_error(err: SftpError) -> Error {
    match err {
        SftpError::Status(status) => Error::Refused(status.into()),
        SftpError::Timeout => Error::Timeout,
        SftpError::UnexpectedPacket | SftpError::Limited(_) => Error::Protocol,
        SftpError::IO(text) | SftpError::UnexpectedBehavior(text) => Error::Network(text),
    }
}

async fn within<T>(
    limit: Duration,
    request: impl Future<Output = Result<T, SftpError>>,
) -> Result<T, Error> {
    match timeout(limit, request).await {
        Err(_) => Err(Error::Timeout),
        Ok(result) => result.map_err(sftp_error),
    }
}

fn methods(set: &MethodSet) -> String {
    set.iter()
        .map(<&'static str>::from)
        .collect::<Vec<_>>()
        .join(",")
}

fn check_argument(arg: &str) -> Result<(), Error> {
    if net::sendable(arg) {
        Ok(())
    } else {
        Err(Error::BadArgument)
    }
}

/// The connection's TCP stream for russh, and what the client keeps to cut it
/// whatever russh is in the middle of.
fn cuttable(tcp: TcpStream) -> (Cuttable, Cutter) {
    let cut = Arc::new(Cut::default());
    (
        Cuttable {
            tcp,
            cut: cut.clone(),
        },
        Cutter(cut),
    )
}

/// Whether the connection is cut, and the tasks to wake when it is.
#[derive(Default)]
struct Cut {
    done: AtomicBool,
    /// The tasks waiting to read and to write.
    waiting: Mutex<[Option<Waker>; 2]>,
}

const READ: usize = 0;
const WRITE: usize = 1;

impl Cut {
    fn cut(&self) {
        self.done.store(true, Ordering::SeqCst);
        let waiting =
            std::mem::take(&mut *self.waiting.lock().unwrap_or_else(PoisonError::into_inner));
        for waker in waiting.into_iter().flatten() {
            waker.wake();
        }
    }

    fn is_cut(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// Notes who to wake on a cut before looking, so no cut goes unseen.
    fn seen(&self, side: usize, cx: &Context<'_>) -> bool {
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            match &waiting[side] {
                Some(waker) if waker.will_wake(cx.waker()) => {}
                _ => waiting[side] = Some(cx.waker().clone()),
            }
        }
        self.is_cut()
    }
}

/// Cuts the connection when the client goes.
struct Cutter(Arc<Cut>);

impl Drop for Cutter {
    fn drop(&mut self) {
        self.0.cut();
    }
}

/// The TCP stream russh runs on. Once cut, every read and write fails at
/// once, so russh's task ends and drops it, which then resets the connection
/// rather than closing it: what the server hasn't taken yet never gets there,
/// even when it reads nothing, and the server learns of the end right away.
struct Cuttable {
    tcp: TcpStream,
    cut: Arc<Cut>,
}

fn cut_off() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the connection was cut")
}

impl AsyncRead for Cuttable {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.cut.seen(READ, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut self.tcp).poll_read(cx, buf)
    }
}

impl AsyncWrite for Cuttable {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.cut.seen(WRITE, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut self.tcp).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.cut.seen(WRITE, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.cut.seen(WRITE, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

impl Drop for Cuttable {
    fn drop(&mut self) {
        if self.cut.is_cut() {
            let _ = socket2::SockRef::from(&self.tcp).set_linger(Some(Duration::ZERO));
        }
    }
}

/// Cuts the connection when dropped, unless the transfer it guards finished:
/// a file whose transfer went wrong or was stopped is never closed.
struct Unfinished<'a>(Option<&'a Cut>);

impl Unfinished<'_> {
    fn finish(mut self) {
        self.0 = None;
    }
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if let Some(cut) = self.0 {
            cut.cut();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use russh::keys::EcdsaCurve;

    use super::*;
    use crate::{
        known_hosts::tests::{ecdsa, ed25519},
        scan::tests::TempDir,
        testing::{Delay, PASSWORD, SftpBehavior, SftpServer, USER},
    };

    fn options() -> Options {
        Options {
            connect: Duration::from_secs(5),
            reply: Duration::from_secs(5),
            idle: Duration::from_secs(5),
            close: Duration::from_secs(5),
            ..Options::default()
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

    /// An empty record of host keys, in a folder of its own.
    fn record() -> (TempDir, KnownHosts) {
        let dir = TempDir::new();
        let known = KnownHosts::new(dir.0.join("known_hosts"));
        (dir, known)
    }

    async fn start(behavior: SftpBehavior) -> (TempDir, KnownHosts, SftpServer) {
        let (dir, known) = record();
        (dir, known, SftpServer::start(behavior).await)
    }

    async fn connect(known: &KnownHosts, server: &SftpServer) -> Client {
        Client::connect(known, &login(server.port), options())
            .await
            .unwrap()
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    /// Waits up to two seconds for the client's SSH session to end.
    async fn ended(client: &Client) -> bool {
        for _ in 0..200 {
            if client.ssh.is_closed() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn closed(server: &SftpServer, name: &str) -> bool {
        server.state().requests.contains(&format!("close {name}"))
    }

    #[tokio::test]
    async fn sends_checks_lists_and_deletes_a_file() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let mut client = connect(&known, &server).await;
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
        assert_eq!(server.state().whole, ["/a.jpg"]);
        assert_eq!(client.size("/a.jpg").await.unwrap(), Some(300_000));
        assert_eq!(client.list().await.unwrap(), 1);
        assert!(client.delete("/a.jpg").await.unwrap());
        assert_eq!(client.size("/a.jpg").await.unwrap(), None);
        assert!(!client.delete("/a.jpg").await.unwrap());
        // An empty file is a file too.
        client
            .store("/empty.jpg", &b""[..], 0, |_| {})
            .await
            .unwrap();
        assert_eq!(client.size("/empty.jpg").await.unwrap(), Some(0));
        assert!(client.usable());
        client.quit().await;
    }

    #[tokio::test]
    async fn a_new_server_is_remembered_and_known_next_time() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let client = connect(&known, &server).await;
        let first = client.host_key().clone();
        assert!(first.learned);
        assert_eq!(first.algorithm, "ecdsa-sha2-nistp256");
        assert!(first.fingerprint.starts_with("SHA256:"));
        let text = fs::read_to_string(known.path()).unwrap();
        assert!(
            text.starts_with(&format!("[127.0.0.1]:{} ecdsa-sha2-nistp256 ", server.port)),
            "{text}"
        );
        let again = connect(&known, &server).await;
        assert!(!again.host_key().learned);
        assert_eq!(again.host_key().fingerprint, first.fingerprint);
        assert_eq!(fs::read_to_string(known.path()).unwrap(), text);
    }

    #[tokio::test]
    async fn a_changed_host_key_is_refused_before_the_login() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        // The record holds another key for this server.
        let other = ecdsa();
        let line = format!(
            "[127.0.0.1]:{} {}\n",
            server.port,
            other.public_key().to_openssh().unwrap()
        );
        fs::write(known.path(), &line).unwrap();
        let err = Client::connect(&known, &login(server.port), options())
            .await
            .err()
            .unwrap();
        let Error::HostKeyChanged { shown, recorded } = &err else {
            panic!("{err:?}");
        };
        assert_eq!(recorded.as_deref(), Some(&*fingerprint(other.public_key())));
        assert_ne!(Some(shown), recorded.as_ref());
        assert_eq!(err.to_string(), "host_key_changed");
        assert_eq!(server.state().logins, 0);
        assert_eq!(fs::read_to_string(known.path()).unwrap(), line);
    }

    #[tokio::test]
    async fn the_kind_of_key_on_record_is_asked_for_first() {
        // A server with two keys; XSpace asks for Ed25519 first by default.
        let ecdsa_key = ecdsa();
        let behavior = SftpBehavior {
            keys: vec![ed25519(), ecdsa_key.clone()],
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let line = format!(
            "[127.0.0.1]:{} {}\n",
            server.port,
            ecdsa_key.public_key().to_openssh().unwrap()
        );
        fs::write(known.path(), line).unwrap();
        let client = connect(&known, &server).await;
        assert_eq!(client.host_key().algorithm, "ecdsa-sha2-nistp256");
        assert!(!client.host_key().learned);
    }

    #[test]
    fn the_kind_on_record_leads_the_host_key_algorithms() {
        let default = Preferred::DEFAULT.key.to_vec();
        assert_eq!(host_key_order(None), default);
        let p256 = Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        };
        let order = host_key_order(Some(&p256));
        assert_eq!(order[0], p256);
        assert_eq!(order.len(), default.len());
        // An RSA key on record brings every RSA hash forward, best first.
        let order = host_key_order(Some(&Algorithm::Rsa { hash: None }));
        let rsa = order
            .iter()
            .take_while(|a| matches!(a, Algorithm::Rsa { .. }))
            .count();
        assert_eq!(rsa, 3);
        assert_eq!(
            order[0],
            Algorithm::Rsa {
                hash: Some(russh::keys::HashAlg::Sha512)
            }
        );
    }

    #[tokio::test]
    async fn a_record_that_cannot_be_read_stops_the_login() {
        let server = SftpServer::start(SftpBehavior::default()).await;
        let dir = TempDir::new();
        // A folder where the file should be.
        let known = KnownHosts::new(dir.0.clone());
        let err = Client::connect(&known, &login(server.port), options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::KnownHosts(_)), "{err:?}");
        assert_eq!(server.state().logins, 0);
    }

    #[tokio::test]
    async fn a_server_with_only_curve25519_works_too() {
        static CURVE25519_ONLY: &[kex::Name] = &[
            kex::CURVE25519,
            kex::EXTENSION_SUPPORT_AS_SERVER,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ];
        let behavior = SftpBehavior {
            kex: CURVE25519_ONLY,
            keys: vec![ed25519()],
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let mut client = connect(&known, &server).await;
        assert_eq!(client.host_key().algorithm, "ssh-ed25519");
        client
            .store("/a.jpg", &b"jpeg"[..], 4, |_| {})
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let wrong = Login {
            password: "wrong",
            ..login(server.port)
        };
        let err = Client::connect(&known, &wrong, options())
            .await
            .err()
            .unwrap();
        let Error::Login(methods) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(methods, "password");
        assert_eq!(server.state().logins, 1);
    }

    #[tokio::test]
    async fn a_cut_connection_fails_the_transfer_and_never_closes_the_file() {
        let behavior = SftpBehavior {
            cut_after: Some(100_000),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let mut client = connect(&known, &server).await;
        let body = pattern(1_000_000);
        let err = client
            .store("/a.jpg", &body[..], 1_000_000, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Network(_)), "{err:?}");
        assert!(!client.usable());
        assert!(matches!(client.size("/a.jpg").await, Err(Error::Broken)));
        assert_eq!(server.state().partial, ["/a.jpg"]);
        assert!(server.state().whole.is_empty());
        assert!(!closed(&server, "/a.jpg"));
    }

    #[tokio::test]
    async fn a_stopped_transfer_cuts_the_connection_without_closing_the_file() {
        let behavior = SftpBehavior {
            write_pause: Some(Duration::from_millis(20)),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let mut client = connect(&known, &server).await;
        let body = pattern(4_000_000);
        let confirmed = std::sync::atomic::AtomicU64::new(0);
        {
            let store = client.store("/a.jpg", &body[..], 4_000_000, |n| {
                confirmed.store(n, Ordering::SeqCst);
            });
            tokio::pin!(store);
            // Runs until part of the file is confirmed, then drops the
            // future, which is how a transfer is stopped.
            while confirmed.load(Ordering::SeqCst) == 0 {
                tokio::select! {
                    result = &mut store => panic!("the transfer ended: {result:?}"),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        }
        assert!(confirmed.into_inner() < 4_000_000);
        assert!(!client.usable());
        assert!(ended(&client).await);
        assert!(server.saw(|s| s.partial == ["/a.jpg"]).await);
        assert!(!closed(&server, "/a.jpg"));
        assert!(server.state().whole.is_empty());
    }

    #[tokio::test]
    async fn a_server_that_stops_confirming_writes_stalls_the_transfer() {
        let behavior = SftpBehavior {
            stall_after: Some(100_000),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let opts = Options {
            idle: Duration::from_secs(1),
            ..options()
        };
        let mut client = Client::connect(&known, &login(server.port), opts)
            .await
            .unwrap();
        let body = pattern(4_000_000);
        let started = Instant::now();
        let err = client
            .store("/a.jpg", &body[..], 4_000_000, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Stalled), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(!client.usable());
        assert!(ended(&client).await);
    }

    #[tokio::test]
    async fn a_failed_write_fails_the_transfer_without_closing_the_file() {
        let behavior = SftpBehavior {
            fail_after: Some(100_000),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let mut client = connect(&known, &server).await;
        let body = pattern(1_000_000);
        let err = client
            .store("/a.jpg", &body[..], 1_000_000, |_| {})
            .await
            .unwrap_err();
        let Error::Transfer(status) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(status.code, StatusCode::Failure as u32);
        assert_eq!(err.detail().as_deref(), Some("No space left on device"));
        assert!(!client.usable());
        assert!(server.saw(|s| s.partial == ["/a.jpg"]).await);
        assert!(!closed(&server, "/a.jpg"));
    }

    #[tokio::test]
    async fn a_file_that_changes_while_it_is_sent_is_never_closed() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        // Cut short since its size was taken.
        let mut client = connect(&known, &server).await;
        let err = client
            .store("/short.jpg", &pattern(200_000)[..], 300_000, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Changed), "{err:?}");
        assert!(!client.usable());
        assert!(server.saw(|s| s.partial == ["/short.jpg"]).await);
        // Still growing, as a video being recorded: the transfer ends once
        // the file passes its size.
        let mut client = connect(&known, &server).await;
        let store = client.store("/growing.mov", tokio::io::repeat(7), 100_000, |_| {});
        let err = timeout(Duration::from_secs(5), store)
            .await
            .expect("the transfer ends")
            .unwrap_err();
        assert!(matches!(err, Error::Changed), "{err:?}");
        assert!(server.saw(|s| s.partial.len() == 2).await);
        assert!(server.state().whole.is_empty());
        assert!(!closed(&server, "/short.jpg") && !closed(&server, "/growing.mov"));
    }

    #[tokio::test]
    async fn a_file_that_appears_before_open_is_not_truncated() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let mut client = connect(&known, &server).await;
        assert_eq!(client.size("a.mp4").await.unwrap(), None);
        server.state().files.insert("a.mp4".into(), b"old".to_vec());
        let result = client
            .store("a.mp4", &b"new"[..], 3, |_| panic!("opened"))
            .await;
        assert!(matches!(result, Err(Error::Refused(_))));
        assert_eq!(server.state().files["a.mp4"], b"old");
    }

    #[tokio::test]
    async fn a_refused_open_leaves_the_connection_usable() {
        let behavior = SftpBehavior {
            refuse_open: true,
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let mut client = connect(&known, &server).await;
        let err = client
            .store("/a.jpg", &b"jpeg"[..], 4, |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "refused (3)");
        assert_eq!(err.detail().as_deref(), Some("Permission denied"));
        assert!(client.usable());
        assert_eq!(client.pwd().await.unwrap(), "/");
    }

    #[tokio::test]
    async fn a_slow_close_is_waited_for_longer_than_a_reply() {
        let behavior = SftpBehavior {
            close_pause: Some(Duration::from_millis(1500)),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let opts = Options {
            reply: Duration::from_secs(1),
            close: Duration::from_secs(5),
            ..options()
        };
        let mut client = Client::connect(&known, &login(server.port), opts)
            .await
            .unwrap();
        client
            .store("/a.mov", &pattern(100_000)[..], 100_000, |_| {})
            .await
            .unwrap();
        assert_eq!(server.state().whole, ["/a.mov"]);
    }

    #[tokio::test]
    async fn a_close_that_never_comes_leaves_the_file_unconfirmed() {
        let behavior = SftpBehavior {
            close_pause: Some(Duration::from_secs(60)),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let opts = Options {
            close: Duration::from_secs(1),
            ..options()
        };
        let mut client = Client::connect(&known, &login(server.port), opts)
            .await
            .unwrap();
        let err = client
            .store("/a.mov", &pattern(100_000)[..], 100_000, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Unconfirmed("timeout")), "{err:?}");
        assert!(!client.usable());
        assert!(ended(&client).await);
        // All of it got there.
        assert_eq!(server.state().files["/a.mov"].len(), 100_000);
    }

    #[tokio::test]
    async fn writes_in_flight_hide_the_round_trip() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let far = Delay::start(server.port, Duration::from_millis(100)).await;
        let one = Options {
            requests: 1,
            ..options()
        };
        let mut client = Client::connect(&known, &login(far.port), one)
            .await
            .unwrap();
        // One write at a time: a round trip each.
        let started = Instant::now();
        client
            .store("/small.jpg", &pattern(320 * 1024)[..], 320 * 1024, |_| {})
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(1000));
        let mut client = Client::connect(&known, &login(far.port), options())
            .await
            .unwrap();
        // 128 writes, which one at a time would take 12.8 s.
        let body = pattern(4 * 1024 * 1024);
        let started = Instant::now();
        let store = client.store("/big.mov", &body[..], body.len() as u64, |_| {});
        tokio::time::timeout(Duration::from_secs(4), store)
            .await
            .unwrap()
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(server.state().files["/big.mov"], body);
    }

    #[tokio::test]
    async fn a_connection_the_server_ended_is_no_longer_usable() {
        // Long enough that a busy machine doesn't trip it during the login.
        let behavior = SftpBehavior {
            idle_limit: Some(Duration::from_secs(1)),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        let client = connect(&known, &server).await;
        assert!(client.usable());
        assert!(ended(&client).await);
        assert!(!client.usable());
    }

    #[tokio::test]
    async fn a_transfer_goes_on_through_new_key_exchanges() {
        // Big videos cross the default 1 GiB threshold. Use 256 KiB here.
        let behavior = SftpBehavior {
            rekey_after: Some(256 * 1024),
            ..SftpBehavior::default()
        };
        let (_dir, known, server) = start(behavior).await;
        // Let the client fill its pipeline before it hears about the rekey.
        let far = Delay::start(server.port, Duration::from_millis(100)).await;
        let mut client = Client::connect(&known, &login(far.port), options())
            .await
            .unwrap();
        let exchanged = client.keys_exchanged.clone();
        let mut resumed = false;
        let body = pattern(3_000_000);
        client
            .store("/a.mov", &body[..], body.len() as u64, |n| {
                if n == 0 {
                    // Ignore the initial handshake.
                    exchanged.store(false, Ordering::Relaxed);
                } else {
                    resumed = exchanged.load(Ordering::Relaxed);
                }
            })
            .await
            .unwrap();
        assert!(resumed, "no write confirmed after a key exchange");
        assert_eq!(server.state().files["/a.mov"], body);
        assert!(client.usable());
    }

    #[tokio::test]
    async fn a_cut_connection_is_reset_even_while_the_server_reads_nothing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (mut tcp, cutter) = cuttable(TcpStream::connect(address).await.unwrap());
        let (mut server, _) = listener.accept().await.unwrap();
        // The client writes until the server's window and its own buffer
        // are full, as russh does with a server that stopped reading.
        let writer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let chunk = vec![7u8; 64 * 1024];
            loop {
                if let Err(err) = tcp.write_all(&chunk).await {
                    return err;
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!writer.is_finished());
        drop(cutter);
        let err = timeout(Duration::from_secs(2), writer)
            .await
            .expect("the writer stops")
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
        // The server never sees a clean end, only a reset.
        let mut buf = vec![0u8; 1 << 20];
        let end = loop {
            match timeout(Duration::from_secs(5), server.read(&mut buf))
                .await
                .expect("the server learns of the end")
            {
                Ok(0) => break Ok(()),
                Ok(_) => {}
                Err(err) => break Err(err),
            }
        };
        assert!(end.is_err(), "the connection ended cleanly");
    }

    #[tokio::test]
    async fn names_with_line_breaks_are_never_sent() {
        let (_dir, known, server) = start(SftpBehavior::default()).await;
        let mut client = connect(&known, &server).await;
        let err = client
            .store("/a.jpg\n", &b"x"[..], 1, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::BadArgument));
        assert!(matches!(
            client.delete("a\0b").await,
            Err(Error::BadArgument)
        ));
        assert!(matches!(client.size("").await, Err(Error::BadArgument)));
        assert!(client.usable());
        assert!(server.state().requests.is_empty());
        let bad = Login {
            password: "pass\nword",
            ..login(server.port)
        };
        let err = Client::connect(&known, &bad, options())
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::BadArgument));
        assert_eq!(server.state().logins, 1);
    }

    /// Transfers run in tasks of their own.
    #[allow(dead_code)]
    fn a_client_and_its_transfers_can_move_between_threads(client: &mut Client) {
        fn sendable<T: Send>(_: &T) {}
        sendable(client);
        sendable(&client.store("/a.jpg", &b""[..], 0, |_| {}));
        sendable(&client.size("/a.jpg"));
    }

    #[test]
    fn errors_show_codes_and_keep_the_text_for_the_screen() {
        let refused = Error::Refused(Status {
            code: 2,
            text: "/a.jpg: no such file".into(),
        });
        assert_eq!(refused.to_string(), "refused (2)");
        assert_eq!(refused.detail().as_deref(), Some("/a.jpg: no such file"));
        let changed = Error::HostKeyChanged {
            shown: "SHA256:abc".into(),
            recorded: None,
        };
        assert_eq!(changed.to_string(), "host_key_changed");
        assert_eq!(Error::Unconfirmed("timeout").to_string(), "unconfirmed");
        assert_eq!(
            (Error::Stalled.to_string(), Error::Stalled.detail()),
            ("stalled".into(), None)
        );
        let status = Status::from(russh_sftp::protocol::Status {
            id: 1,
            status_code: StatusCode::PermissionDenied,
            error_message: "denied\u{1b}[31m\r\n".into(),
            language_tag: "en".into(),
        });
        assert_eq!(
            status,
            Status {
                code: 3,
                text: "denied[31m".into()
            }
        );
    }
}
