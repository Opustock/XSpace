// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Servers for the transfer tests, on the loopback interface: FTPS and SFTP
//! servers that misbehave on request, an HTTP server for caIssuers, a proxy
//! that makes the way to a server long, and a CA that makes the certificates
//! while the tests run. Host keys are made then too, so no key sits in the
//! repository.

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    io::{self, Read, Write},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, CustomExtension, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use russh::{
    Channel, ChannelId, MethodKind, MethodSet, Preferred, kex,
    keys::PrivateKey,
    server::{self, Auth, ChannelOpenHandle, Msg},
};
use russh_sftp::{
    protocol::{
        Attrs, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
        Version,
    },
    server::StatusReply,
};
use rustls::{
    HandshakeKind, RootCertStore, ServerConfig, SupportedProtocolVersion,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::Notify,
    time::Instant,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

pub use crate::metadata::mp4::fixture::source as mp4;
use crate::tls;

pub const USER: &str = "contributor";
pub const PASSWORD: &str = "correct horse";

pub(crate) fn ecdsa() -> PrivateKey {
    use russh::keys::{Algorithm, EcdsaCurve};
    PrivateKey::random(
        &mut rand::rng(),
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
    )
    .unwrap()
}

/// A root, an intermediate under it, and server certificates under that.
pub(crate) struct Ca {
    root: CertificateDer<'static>,
    intermediate: CertifiedIssuer<'static, KeyPair>,
}

impl Ca {
    pub(crate) fn new(name: &str) -> Ca {
        Ca::build(name, None)
    }

    /// A CA whose intermediate gives a caIssuers address for the root.
    pub(crate) fn with_root_at(name: &str, url: &str) -> Ca {
        Ca::build(name, Some(url))
    }

    fn build(name: &str, root_url: Option<&str>) -> Ca {
        let root = CertifiedIssuer::self_signed(ca_params(&format!("{name} root")), key()).unwrap();
        let mut params = ca_params(&format!("{name} intermediate"));
        if let Some(url) = root_url {
            params.custom_extensions.push(aia(url));
        }
        let intermediate = CertifiedIssuer::signed_by(params, key(), &root).unwrap();
        Ca {
            root: root.der().clone(),
            intermediate,
        }
    }

    pub(crate) fn root(&self) -> CertificateDer<'static> {
        self.root.clone()
    }

    pub(crate) fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add(self.root.clone()).unwrap();
        roots
    }

    pub(crate) fn intermediate(&self) -> CertificateDer<'static> {
        self.intermediate.der().clone()
    }

    /// A certificate for 127.0.0.1, issued by the intermediate, with a
    /// caIssuers address when one is given.
    pub(crate) fn server(
        &self,
        ca_issuers: Option<&str>,
    ) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
        let mut params = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        if let Some(url) = ca_issuers {
            params.custom_extensions.push(aia(url));
        }
        let key = key();
        let cert = params.signed_by(&key, &self.intermediate).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        (cert.der().clone(), key)
    }
}

fn key() -> KeyPair {
    KeyPair::generate().unwrap()
}

fn ca_params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
}

/// An authorityInfoAccess extension holding one caIssuers address.
fn aia(url: &str) -> CustomExtension {
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let len = u8::try_from(content.len())
            .ok()
            .filter(|&n| n < 0x80)
            .unwrap();
        [&[tag, len], content].concat()
    }
    let method = tlv(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02]);
    let location = tlv(0x86, url.as_bytes());
    let description = tlv(0x30, &[method, location].concat());
    CustomExtension::from_oid_content(&[1, 3, 6, 1, 5, 5, 7, 1, 1], tlv(0x30, &description))
}

pub(crate) static TLS12_ONLY: &[&SupportedProtocolVersion] = &[&rustls::version::TLS12];
pub(crate) static TLS13_ONLY: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// Hold a transfer after the first nonempty read, then drain without delay.
#[derive(Default)]
pub(crate) struct ReadGate {
    pub received: Notify,
    pub resume: Notify,
}

/// How the test FTPS server behaves.
#[derive(Clone)]
pub(crate) struct Behavior {
    pub versions: &'static [&'static SupportedProtocolVersion],
    /// TLS 1.3 session tickets sent after each handshake.
    pub tickets: usize,
    pub epsv: bool,
    /// Refuses to overwrite a file, as Dreamstime does.
    pub refuse_overwrite: bool,
    /// Answers every STOR with this code.
    pub refuse_store: Option<u16>,
    /// Closes each passive listener before the client can reach it.
    pub close_passive: bool,
    /// Names STOR still takes when refuse_store is set.
    pub store_ok: &'static [&'static str],
    /// Leaves an empty file behind a refused STOR, as a server that creates
    /// the file first would.
    pub empty_on_refusal: bool,
    pub size_pause: Option<Duration>,
    pub read_gate: Option<Arc<ReadGate>>,
    /// Waits this long after each read of a file.
    pub read_pause: Option<Duration>,
    /// Never reads a file.
    pub stall: bool,
    /// Closes the data connection after this many bytes of a file.
    pub cut_after: Option<usize>,
    /// How long a partial file takes to appear after a reset.
    pub abort_pause: Option<Duration>,
    /// Apply cut_after and read_pause only to the first n transfers.
    pub faults: Option<usize>,
    /// Answers a cut transfer with 421 instead of 426.
    pub busy_on_cut: bool,
    /// Keep the final reply pending after the file has been published.
    pub final_pause: Option<Duration>,
    /// Lose the control connection in place of a 226.
    pub lose_final: bool,
    /// Move finished files out of the upload folder immediately.
    pub move_files: bool,
    /// Reply to DELE without deleting, with this code.
    pub ignore_delete: Option<u16>,
    /// Closes the control connection after this many bytes of a file.
    pub hang_up_after: Option<usize>,
    /// Answers STOR only after the data connection's handshake.
    pub late_reply: bool,
    /// Never answers STOR, and takes the data connection as it comes.
    pub silent: bool,
    /// Sends a line in the clear right after its reply to AUTH TLS.
    pub inject: bool,
    pub refuse_list: bool,
    /// Refuses PROT P, which comes right after the login.
    pub refuse_prot: bool,
    /// Never answers QUIT.
    pub ignore_quit: bool,
    /// Answers a listing only once the client has closed TLS on the data
    /// connection too, or 5 s later.
    pub await_close: bool,
    /// "120" lines sent before the greeting.
    pub wait_lines: usize,
}

impl Default for Behavior {
    fn default() -> Behavior {
        Behavior {
            versions: rustls::ALL_VERSIONS,
            tickets: 2,
            epsv: true,
            refuse_overwrite: false,
            refuse_store: None,
            close_passive: false,
            store_ok: &[],
            empty_on_refusal: false,
            size_pause: None,
            read_gate: None,
            read_pause: None,
            stall: false,
            cut_after: None,
            abort_pause: None,
            faults: None,
            busy_on_cut: false,
            final_pause: None,
            lose_final: false,
            move_files: false,
            ignore_delete: None,
            hang_up_after: None,
            late_reply: false,
            silent: false,
            inject: false,
            refuse_list: false,
            refuse_prot: false,
            ignore_quit: false,
            await_close: false,
            wait_lines: 0,
        }
    }
}

/// What the test FTPS server saw.
#[derive(Default)]
pub(crate) struct State {
    pub files: HashMap<String, Vec<u8>>,
    /// Transfers that ended in a reset connection rather than at the end of
    /// the file.
    pub aborted: usize,
    /// The files it took as whole, in order.
    pub whole: Vec<String>,
    pub data_handshakes: usize,
    pub data_resumed: usize,
    /// Every command after AUTH TLS; PASS without its argument.
    pub commands: Vec<String>,
    /// Scripted replies to successful logins, before the usual 230.
    pub logins: VecDeque<u16>,
}

pub struct FtpsServer {
    pub port: u16,
    state: Arc<Mutex<State>>,
}

impl FtpsServer {
    /// A loopback server with its own CA, trusted only by this test's client.
    pub async fn local(trust: &crate::check::Trust) -> Self {
        let ca = Ca::new("XSpace test");
        trust.trust_test_ca(&ca);
        let (cert, key) = ca.server(None);
        Self::start(vec![cert, ca.intermediate()], key, Behavior::default()).await
    }

    pub fn uploaded(&self, name: &str) -> Option<Vec<u8>> {
        self.state().files.get(name).cloned()
    }

    pub(crate) async fn start(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        behavior: Behavior,
    ) -> FtpsServer {
        let mut config = ServerConfig::builder_with_provider(tls::provider())
            .with_protocol_versions(behavior.versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        config.send_tls13_tickets = behavior.tickets;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State::default()));
        let session = Session {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            behavior,
            state: state.clone(),
        };
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let session = session.clone();
                tokio::spawn(async move {
                    let _ = session.control(tcp).await;
                });
            }
        });
        FtpsServer { port, state }
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

#[derive(Clone)]
struct Session {
    acceptor: TlsAcceptor,
    behavior: Behavior,
    state: Arc<Mutex<State>>,
}

impl Session {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    async fn control(self, mut tcp: TcpStream) -> io::Result<()> {
        for _ in 0..self.behavior.wait_lines {
            tcp.write_all(b"120 Ready in a minute\r\n").await?;
        }
        tcp.write_all(b"220 XSpace test server\r\n").await?;
        // Byte by byte, so nothing of the TLS handshake is read here.
        let mut line = Vec::new();
        loop {
            match tcp.read_u8().await? {
                b'\n' => break,
                byte => line.push(byte),
            }
        }
        if line.strip_suffix(b"\r") != Some(b"AUTH TLS") {
            return tcp.write_all(b"530 TLS first\r\n").await;
        }
        let reply: &[u8] = if self.behavior.inject {
            b"234 Go ahead\r\n230 Logged in\r\n"
        } else {
            b"234 Go ahead\r\n"
        };
        tcp.write_all(reply).await?;
        let mut control = BufReader::new(self.acceptor.accept(tcp).await?);
        let mut passive = None;
        let mut user = false;
        loop {
            let mut line = String::new();
            if control.read_line(&mut line).await? == 0 {
                return Ok(());
            }
            let line = line.trim_end_matches(['\r', '\n']);
            let (verb, arg) = line.split_once(' ').unwrap_or((line, ""));
            let seen = if verb == "PASS" { verb } else { line };
            self.state().commands.push(seen.to_owned());
            if verb == "SIZE"
                && let Some(pause) = self.behavior.size_pause
            {
                tokio::time::sleep(pause).await;
            }
            let reply = match verb {
                "USER" => {
                    user = arg == USER;
                    "331 Password please".to_owned()
                }
                "PASS" if user && arg == PASSWORD => match self.state().logins.pop_front() {
                    Some(code) => format!("{code} Login"),
                    None => "230 Logged in".to_owned(),
                },
                "PASS" => "530 Login incorrect".to_owned(),
                "PROT" if self.behavior.refuse_prot => "534 Not here".to_owned(),
                "PBSZ" | "PROT" | "TYPE" | "NOOP" => "200 OK".to_owned(),
                "PWD" => "257 \"/\" is the current folder".to_owned(),
                "EPSV" if self.behavior.epsv => {
                    let listener = TcpListener::bind("127.0.0.1:0").await?;
                    let port = listener.local_addr()?.port();
                    if !self.behavior.close_passive {
                        passive = Some(listener);
                    }
                    format!("229 Entering Extended Passive Mode (|||{port}|)")
                }
                "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").await?;
                    let port = listener.local_addr()?.port();
                    passive = Some(listener);
                    // An address that isn't the server's, which clients ignore.
                    format!(
                        "227 Entering Passive Mode (10,9,8,7,{},{})",
                        port >> 8,
                        port & 0xff
                    )
                }
                "SIZE" => match self.state().files.get(arg) {
                    Some(file) => format!("213 {}", file.len()),
                    None => "550 No such file".to_owned(),
                },
                "DELE" if let Some(code) = self.behavior.ignore_delete => format!("{code} Ignored"),
                "DELE" => match self.state().files.remove(arg) {
                    Some(_) => "250 Deleted".to_owned(),
                    None => "550 No such file".to_owned(),
                },
                "STOR" => match self.store(&mut control, passive.take(), arg).await? {
                    Some(reply) => reply,
                    None => return Ok(()),
                },
                "LIST" if self.behavior.refuse_list => "550 No listing here".to_owned(),
                "LIST" => self.list(&mut control, passive.take()).await?,
                "QUIT" if self.behavior.ignore_quit => {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return Ok(());
                }
                "QUIT" => return control.write_all(b"221 Bye\r\n").await,
                _ => "502 Not here".to_owned(),
            };
            control.write_all(format!("{reply}\r\n").as_bytes()).await?;
        }
    }

    async fn accept(&self, listener: TcpListener) -> io::Result<TlsStream<TcpStream>> {
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        let tls = self.acceptor.accept(tcp).await?;
        let resumed = tls.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed);
        let mut state = self.state();
        state.data_handshakes += 1;
        state.data_resumed += usize::from(resumed);
        Ok(tls)
    }

    /// Takes a file. None when the server hangs up.
    async fn store<W: AsyncWrite + Unpin>(
        &self,
        control: &mut W,
        passive: Option<TcpListener>,
        name: &str,
    ) -> io::Result<Option<String>> {
        if self.behavior.refuse_overwrite && self.state().files.contains_key(name) {
            // Closes the data connection before refusing, so the client sees
            // the reset before the reply.
            drop(passive);
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Ok(Some("550 Overwrite permission denied".to_owned()));
        }
        if let Some(code) = self.behavior.refuse_store
            && !self.behavior.store_ok.contains(&name)
        {
            if self.behavior.empty_on_refusal {
                self.state().files.insert(name.to_owned(), Vec::new());
            }
            drop(passive);
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Ok(Some(format!("{code} Not allowed")));
        }
        let Some(listener) = passive else {
            return Ok(Some("425 EPSV or PASV first".to_owned()));
        };
        if !self.behavior.late_reply && !self.behavior.silent {
            control.write_all(b"150 Send it\r\n").await?;
        }
        let mut data = self.accept(listener).await?;
        let faulty = self
            .behavior
            .faults
            .is_none_or(|n| self.state().data_handshakes <= n);
        if self.behavior.late_reply {
            control.write_all(b"150 Send it\r\n").await?;
        }
        if self.behavior.stall {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        let mut file = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        let cut = self.behavior.cut_after.filter(|_| faulty);
        let mut gate = self.behavior.read_gate.as_ref();
        let whole = loop {
            let limit = cut.map_or(buf.len(), |end| buf.len().min(end - file.len()));
            if limit == 0 {
                break false;
            }
            match data.read(&mut buf[..limit]).await {
                Ok(0) => break true,
                Ok(n) => file.extend_from_slice(&buf[..n]),
                // Like most servers, it doesn't insist on TLS's close_notify:
                // the end of the connection is the end of the file.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break true,
                Err(_) => break false,
            }
            if self.behavior.hang_up_after.is_some_and(|n| file.len() >= n) {
                self.keep(name, file, false);
                return Ok(None);
            }
            if let Some(gate) = gate.take() {
                gate.received.notify_one();
                gate.resume.notified().await;
            }
            if faulty && let Some(pause) = self.behavior.read_pause {
                tokio::time::sleep(pause).await;
            }
        };
        if whole {
            let _ = data.shutdown().await;
        }
        drop(data);
        if !whole && let Some(pause) = self.behavior.abort_pause {
            tokio::time::sleep(pause).await;
        }
        self.keep(name, file, whole);
        if whole && self.behavior.move_files {
            self.state().files.remove(name);
        }
        if whole && let Some(pause) = self.behavior.final_pause {
            tokio::time::sleep(pause).await;
        }
        if whole && self.behavior.lose_final {
            return Ok(None);
        }
        let reply = match (whole, self.behavior.busy_on_cut) {
            (true, _) => "226 Transfer complete",
            (false, true) => "421 Too busy, closing",
            (false, false) => "426 Transfer aborted",
        };
        Ok(Some(reply.to_owned()))
    }

    fn keep(&self, name: &str, file: Vec<u8>, whole: bool) {
        let mut state = self.state();
        state.files.insert(name.to_owned(), file);
        if whole {
            state.whole.push(name.to_owned());
        } else {
            state.aborted += 1;
        }
    }

    async fn list<W: AsyncWrite + Unpin>(
        &self,
        control: &mut W,
        passive: Option<TcpListener>,
    ) -> io::Result<String> {
        let Some(listener) = passive else {
            return Ok("425 EPSV or PASV first".to_owned());
        };
        control.write_all(b"150 Listing\r\n").await?;
        let mut data = self.accept(listener).await?;
        let names: Vec<String> = self.state().files.keys().cloned().collect();
        for name in names {
            let line = format!("-rw-r--r-- 1 ftp ftp 1 Dec 19 10:00 {name}\r\n");
            data.write_all(line.as_bytes()).await?;
        }
        data.shutdown().await?;
        if self.behavior.await_close {
            let mut buf = [0u8; 256];
            let closed = async { while matches!(data.read(&mut buf).await, Ok(n) if n > 0) {} };
            let _ = tokio::time::timeout(Duration::from_secs(5), closed).await;
        }
        Ok("226 Listing sent".to_owned())
    }
}

/// An HTTP server that answers every request the same way and keeps the
/// connection open afterwards, as some do. It runs on a thread of its own, so
/// a blocking fetch can reach it from inside a handshake.
pub(crate) struct HttpServer {
    port: u16,
    hits: Arc<AtomicUsize>,
    body: Arc<Mutex<Vec<u8>>>,
}

impl HttpServer {
    pub(crate) fn start(body: Vec<u8>) -> HttpServer {
        HttpServer::answering("200 OK", body)
    }

    pub(crate) fn answering(status: &'static str, body: Vec<u8>) -> HttpServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let body = Arc::new(Mutex::new(body));
        let (counter, answer) = (hits.clone(), body.clone());
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let body = answer.lock().unwrap().clone();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/pkix-cert\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                open.push(stream);
            }
        });
        HttpServer { port, hits, body }
    }

    pub(crate) fn set_body(&self, body: Vec<u8>) {
        *self.body.lock().unwrap() = body;
    }

    pub(crate) fn url(&self) -> String {
        format!("http://127.0.0.1:{}/intermediate.der", self.port)
    }

    pub(crate) fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

/// An HTTPS server for 127.0.0.1 that gives every request the same status
/// and `Location`, or never answers when there's no answer to give.
pub(crate) struct HttpsServer {
    pub(crate) port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl HttpsServer {
    pub(crate) async fn start(
        ca: &Ca,
        answer: Option<(&'static str, &'static str)>,
    ) -> HttpsServer {
        let (cert, key) = ca.server(None);
        let config = ServerConfig::builder_with_provider(tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert, ca.intermediate()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (acceptor, seen) = (acceptor.clone(), seen.clone());
                tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut request = Vec::new();
                    let mut buf = [0; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => request.extend_from_slice(&buf[..n]),
                        }
                    }
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&request).into_owned());
                    let Some((status, location)) = answer else {
                        return std::future::pending().await;
                    };
                    let head = format!(
                        "HTTP/1.1 {status} Test\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        HttpsServer { port, requests }
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// The key exchanges AWS Transfer offers in the end: ECDH over NIST P-256,
/// and no curve25519.
pub(crate) static AWS_KEX: &[kex::Name] = &[
    kex::ECDH_SHA2_NISTP256,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];

/// How the test SFTP server behaves.
#[derive(Clone)]
pub struct SftpBehavior {
    /// Its host keys. A client is shown the one of the kind it asks for first.
    pub keys: Vec<PrivateKey>,
    pub kex: &'static [kex::Name],
    /// Waits this long before confirming each write.
    pub write_pause: Option<Duration>,
    /// Stops confirming writes, and reading, once a file has this many bytes.
    pub stall_after: Option<usize>,
    /// Drops the connection once a file has this many bytes.
    pub cut_after: Option<usize>,
    /// Apply cut_after and write_pause only to the first n connections.
    pub faults: Option<usize>,
    /// Publish a cut file only after the first stat on a fresh connection.
    pub late_partial: bool,
    /// Keep a cut file out of sight, as AWS may for a while after a cut.
    pub hide_partial: bool,
    /// Answers writes with a failure once a file has this many bytes, as a
    /// full disk would.
    pub fail_after: Option<usize>,
    /// Waits this long before confirming that a file is closed.
    pub close_pause: Option<Duration>,
    pub refuse_open: bool,
    /// Takes the login, then refuses to start SFTP.
    pub refuse_sftp: bool,
    /// Ends a connection that has sent nothing for this long.
    pub idle_limit: Option<Duration>,
    /// Requests a key exchange after receiving this many bytes.
    pub rekey_after: Option<usize>,
}

impl Default for SftpBehavior {
    fn default() -> SftpBehavior {
        SftpBehavior {
            keys: vec![ecdsa()],
            kex: AWS_KEX,
            write_pause: None,
            stall_after: None,
            cut_after: None,
            faults: None,
            late_partial: false,
            hide_partial: false,
            fail_after: None,
            close_pause: None,
            refuse_open: false,
            refuse_sftp: false,
            idle_limit: None,
            rekey_after: None,
        }
    }
}

/// What the test SFTP server saw.
#[derive(Default)]
pub struct SftpState {
    pub files: HashMap<String, Vec<u8>>,
    /// The files whose close it confirmed: the ones it took as whole.
    pub whole: Vec<String>,
    /// The files still open when their connection ended, which AWS Transfer
    /// keeps as they are (PARTIAL_CLOSE).
    pub partial: Vec<String>,
    pending: HashMap<String, Vec<u8>>,
    /// Passwords tried.
    pub logins: usize,
    /// "open", "close" and "remove", each with its file.
    pub requests: Vec<String>,
}

pub struct SftpServer {
    pub port: u16,
    state: Arc<Mutex<SftpState>>,
}

impl SftpServer {
    pub async fn start(behavior: SftpBehavior) -> SftpServer {
        let mut config = server::Config {
            keys: behavior.keys.clone(),
            preferred: Preferred {
                kex: Cow::Borrowed(behavior.kex),
                ..Preferred::DEFAULT
            },
            methods: MethodSet::from(&[MethodKind::Password][..]),
            auth_rejection_time: Duration::ZERO,
            inactivity_timeout: behavior.idle_limit,
            ..server::Config::default()
        };
        if let Some(bytes) = behavior.rekey_after {
            config.limits = russh::Limits::new(1 << 30, bytes, Duration::from_secs(3600));
            // russh stops draining replies during a rekey. SFTP must be able to
            // queue a reply for every write in flight or it can stop reading too.
            config.event_buffer_size = crate::sftp::Options::default().requests;
        }
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(SftpState::default()));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let cut = Arc::new(Notify::new());
                let ssh = Ssh {
                    behavior: behavior.clone(),
                    state: shared.clone(),
                    cut: cut.clone(),
                    channels: HashMap::new(),
                };
                let config = config.clone();
                tokio::spawn(async move {
                    let Ok((handle, session)) = server::start_stream(config, tcp, ssh).await else {
                        return;
                    };
                    // Ending the session drops the connection, as a server
                    // that goes away.
                    tokio::select! {
                        _ = session => {}
                        () = cut.notified() => {}
                    }
                    drop(handle);
                });
            }
        });
        SftpServer { port, state }
    }

    pub fn state(&self) -> MutexGuard<'_, SftpState> {
        self.state.lock().unwrap()
    }

    /// Waits up to five seconds for the server to see something.
    pub async fn saw(&self, what: impl Fn(&SftpState) -> bool) -> bool {
        for _ in 0..500 {
            if what(&self.state()) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
}

struct Ssh {
    behavior: SftpBehavior,
    state: Arc<Mutex<SftpState>>,
    cut: Arc<Notify>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let mut state = self.state.lock().unwrap();
        state.logins += 1;
        if self.behavior.faults.is_some_and(|n| state.logins > n) {
            self.behavior.cut_after = None;
            self.behavior.write_pause = None;
        }
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            // As OpenSSH and AWS Transfer do: passwords may still be tried.
            Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                partial_success: false,
            }
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        match self.channels.remove(&id) {
            Some(channel) if name == "sftp" && !self.behavior.refuse_sftp => {
                session.channel_success(id)?;
                let files = Files {
                    behavior: self.behavior.clone(),
                    state: self.state.clone(),
                    cut: self.cut.clone(),
                    open: HashMap::new(),
                    handles: 0,
                };
                russh_sftp::server::run(channel.into_stream(), files).await;
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }
}

enum Open {
    File(String),
    Folder { listed: bool },
}

/// The SFTP side of one connection, with the files in memory.
struct Files {
    behavior: SftpBehavior,
    state: Arc<Mutex<SftpState>>,
    cut: Arc<Notify>,
    open: HashMap<String, Open>,
    handles: u32,
}

impl Files {
    fn state(&self) -> MutexGuard<'_, SftpState> {
        self.state.lock().unwrap()
    }

    fn add(&mut self, open: Open) -> String {
        self.handles += 1;
        let handle = format!("h{}", self.handles);
        self.open.insert(handle.clone(), open);
        handle
    }

    fn file(&self, handle: &SftpHandle) -> Option<String> {
        match self.open.get(&handle_key(handle)) {
            Some(Open::File(name)) => Some(name.clone()),
            _ => None,
        }
    }
}

fn handle_key(handle: &SftpHandle) -> String {
    String::from_utf8_lossy(handle.as_bytes()).into_owned()
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_owned(),
        language_tag: "en-US".to_owned(),
    }
}

/// A connection that ends with a file still open leaves that file as it is.
impl Drop for Files {
    fn drop(&mut self) {
        let names: Vec<String> = self
            .open
            .drain()
            .filter_map(|(_, open)| match open {
                Open::File(name) => Some(name),
                Open::Folder { .. } => None,
            })
            .collect();
        let mut state = self.state();
        if self.behavior.hide_partial {
            for name in &names {
                state.files.remove(name);
            }
        }
        state.partial.extend(names);
    }
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusReply;

    fn unimplemented(&self) -> StatusReply {
        StatusCode::OpUnsupported.into()
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusReply> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, _: String) -> Result<Name, StatusReply> {
        Ok(Name {
            id,
            files: vec![File::dummy("/")],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusReply> {
        self.state().requests.push(format!("open {filename}"));
        if self.behavior.refuse_open {
            return Err(StatusCode::PermissionDenied.with_message("Permission denied"));
        }
        if !flags.contains(OpenFlags::WRITE | OpenFlags::CREATE) {
            return Err(StatusCode::OpUnsupported.into());
        }
        {
            let mut state = self.state();
            if flags.contains(OpenFlags::EXCLUDE) && state.files.contains_key(&filename) {
                return Err(StatusCode::Failure.into());
            }
            state.files.insert(filename.clone(), Vec::new());
        }
        let handle = self.add(Open::File(filename));
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusReply> {
        let Some(name) = self.file(&handle) else {
            return Err(StatusCode::Failure.into());
        };
        let len = {
            let mut state = self.state();
            let file = state.files.entry(name.clone()).or_default();
            let start = usize::try_from(offset).unwrap();
            let end = start + data.len();
            if file.len() < end {
                file.resize(end, 0);
            }
            file[start..end].copy_from_slice(&data);
            file.len()
        };
        if self.behavior.cut_after.is_some_and(|n| len >= n) {
            self.open.remove(&handle_key(&handle));
            {
                let mut state = self.state();
                if self.behavior.late_partial {
                    let file = state.files.remove(&name).unwrap();
                    state.pending.insert(name.clone(), file);
                }
                if self.behavior.hide_partial {
                    state.files.remove(&name);
                }
                state.partial.push(name);
            }
            self.cut.notify_one();
            std::future::pending::<()>().await;
        }
        if self.behavior.stall_after.is_some_and(|n| len >= n) {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        if self.behavior.fail_after.is_some_and(|n| len >= n) {
            return Err(StatusCode::Failure.with_message("No space left on device"));
        }
        if let Some(pause) = self.behavior.write_pause {
            tokio::time::sleep(pause).await;
        }
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusReply> {
        match self.open.remove(&handle_key(&handle)) {
            Some(Open::File(name)) => {
                self.state().requests.push(format!("close {name}"));
                if let Some(pause) = self.behavior.close_pause {
                    tokio::time::sleep(pause).await;
                }
                self.state().whole.push(name);
                Ok(ok(id))
            }
            Some(Open::Folder { .. }) => Ok(ok(id)),
            None => Err(StatusCode::Failure.into()),
        }
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusReply> {
        let mut state = self.state();
        state.requests.push(format!("remove {filename}"));
        match state.files.remove(&filename) {
            Some(_) => Ok(ok(id)),
            None => Err(StatusCode::NoSuchFile.into()),
        }
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusReply> {
        let mut state = self.state();
        if let Some(file) = state.pending.remove(&path) {
            state.files.insert(path, file);
            return Err(StatusCode::NoSuchFile.into());
        }
        match state.files.get(&path) {
            Some(file) => Ok(Attrs {
                id,
                attrs: FileAttributes {
                    size: Some(file.len() as u64),
                    ..FileAttributes::default()
                },
            }),
            None => Err(StatusCode::NoSuchFile.into()),
        }
    }

    async fn opendir(&mut self, id: u32, _: String) -> Result<Handle, StatusReply> {
        let handle = self.add(Open::Folder { listed: false });
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusReply> {
        let names: Vec<String> = self.state().files.keys().cloned().collect();
        match self.open.get_mut(&handle_key(&handle)) {
            Some(Open::Folder { listed }) if !*listed => {
                *listed = true;
                let files = [".".to_owned(), "..".to_owned()]
                    .into_iter()
                    .chain(names)
                    .map(File::dummy)
                    .collect();
                Ok(Name { id, files })
            }
            Some(Open::Folder { .. }) => Err(StatusCode::Eof.into()),
            _ => Err(StatusCode::Failure.into()),
        }
    }
}

/// A TCP proxy that holds what the server sends for `delay` before passing it
/// on, as a long way to the server would: every reply comes a round trip
/// after its request.
pub(crate) struct Delay {
    pub port: u16,
}

impl Delay {
    pub(crate) async fn start(target: u16, delay: Duration) -> Delay {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)).await else {
                    continue;
                };
                let (mut from_client, to_client) = client.into_split();
                let (from_server, mut to_server) = server.into_split();
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_client, &mut to_server).await;
                    let _ = to_server.shutdown().await;
                });
                tokio::spawn(delayed(from_server, to_client, delay));
            }
        });
        Delay { port }
    }
}

async fn delayed(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, delay: Duration) {
    let (queue, mut due) = tokio::sync::mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            if queue
                .send((Instant::now() + delay, buf[..n].to_vec()))
                .is_err()
            {
                return;
            }
        }
    });
    while let Some((when, bytes)) = due.recv().await {
        tokio::time::sleep_until(when).await;
        if to.write_all(&bytes).await.is_err() {
            break;
        }
    }
    let _ = to.shutdown().await;
    reader.abort();
}
