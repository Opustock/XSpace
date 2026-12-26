// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Trying an account: log in, ask for the login folder and list it, then say
//! goodbye, changing nothing on the server. A check runs on a thread of its
//! own, so the shell can draw and take keys meanwhile.

use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use tokio::{sync::oneshot, time::timeout};

use crate::{
    agency::Protocol,
    ftps::{self, TlsVersion},
    known_hosts::KnownHosts,
    net::{Login, Reached},
    sftp::{self, HostKey},
    tls::Tls,
};

/// The longest a check may take: each wait has its own limit, and this one
/// ends a server that keeps a listing trickling.
const LIMIT: Duration = Duration::from_secs(120);

/// What the connections of a process trust: the system's root certificates,
/// loaded the first time an FTPS connection needs them, as loading takes a
/// moment, and XSpace's record of SSH host keys. Make one per process.
pub struct Trust {
    /// Loading is tried again after a failure, so roots added to the system
    /// meanwhile are found without a restart.
    roots: Mutex<Option<Arc<Tls>>>,
    known: KnownHosts,
}

impl Trust {
    /// Trusts the system's roots, and keeps the record of host keys in the
    /// file `known_hosts`.
    pub fn new(known_hosts: impl Into<PathBuf>) -> Trust {
        Trust {
            roots: Mutex::new(None),
            known: KnownHosts::new(known_hosts),
        }
    }

    pub fn known_hosts(&self) -> &KnownHosts {
        &self.known
    }

    #[cfg(any(test, feature = "test-servers"))]
    pub(crate) fn trust_test_ca(&self, ca: &crate::testing::Ca) {
        *self.roots.lock().unwrap() = Some(Arc::new(Tls::with_roots(ca.roots()).unwrap()));
    }

    pub(crate) fn tls(&self) -> Result<Arc<Tls>, Error> {
        let mut roots = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tls) = roots.as_ref() {
            return Ok(tls.clone());
        }
        let tls = Arc::new(Tls::system().map_err(Error::Roots)?);
        *roots = Some(tls.clone());
        Ok(tls)
    }
}

/// Why a connection, login or transfer failed.
#[derive(Debug)]
pub enum Error {
    Ftps(ftps::Error),
    Sftp(sftp::Error),
    /// The system's root certificates couldn't be loaded. The text is for
    /// the screen, as it may name a file.
    Roots(String),
    /// The check ended without an outcome, as when its thread couldn't start.
    Internal,
    /// Files failed one after another, so no more were tried.
    Failing,
}

impl Error {
    /// A fixed code for the log: the client's, when the error is one of theirs.
    pub fn reason(&self) -> &'static str {
        match self {
            Error::Ftps(err) => err.reason(),
            Error::Sftp(err) => err.reason(),
            Error::Roots(_) => "roots",
            Error::Internal => "internal",
            Error::Failing => "failing",
        }
    }

    /// The FTP reply code or the SFTP status code, when the server gave one.
    pub fn code(&self) -> Option<u32> {
        match self {
            Error::Ftps(err) => err.reply().map(|reply| u32::from(reply.code)),
            Error::Sftp(err) => err.status().map(|status| status.code),
            Error::Roots(_) | Error::Internal | Error::Failing => None,
        }
    }

    /// What else is known, for the screen and never for the log.
    pub fn detail(&self) -> Option<String> {
        match self {
            Error::Ftps(err) => err.detail(),
            Error::Sftp(err) => err.detail(),
            Error::Roots(text) => Some(text.clone()),
            Error::Internal | Error::Failing => None,
        }
    }
}

/// The reason and the code only, so it's safe to log.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Ftps(err) => err.fmt(f),
            Error::Sftp(err) => err.fmt(f),
            Error::Roots(_) | Error::Internal | Error::Failing => f.write_str(self.reason()),
        }
    }
}

impl std::error::Error for Error {}

/// An account that works.
#[derive(Debug)]
pub struct Checked {
    /// From opening the connection to the end of the listing.
    pub took: Duration,
    /// The entries in the login folder.
    pub entries: usize,
    /// The TLS version of an FTPS connection.
    pub tls: Option<TlsVersion>,
    /// The host key an SFTP server showed.
    pub host_key: Option<HostKey>,
}

/// An account that doesn't work, and how far the check got.
#[derive(Debug)]
pub struct Failed {
    /// The server took the login, and what came after failed.
    pub logged_in: bool,
    /// The host key an SFTP server showed, when the record trusts it: one
    /// recorded by this check stays on record whatever came after.
    pub host_key: Option<HostKey>,
    pub error: Error,
}

/// A logged-in connection.
pub(crate) enum Open {
    Ftps(Box<ftps::Client>),
    Sftp(Box<sftp::Client>),
}

impl Open {
    pub(crate) async fn quit(self) {
        match self {
            Open::Ftps(client) => client.quit().await,
            Open::Sftp(client) => client.quit().await,
        }
    }
}

/// Logs in, asks for the login folder and lists it. Asking for the folder
/// shows that the account works past the login: a server may take the login
/// and refuse what comes after, as when the account has no folder, and an
/// FTPS listing needs a data connection, which a firewall may block.
async fn try_account(
    trust: &Trust,
    protocol: Protocol,
    login: &Login<'_>,
    reached: &mut Reached,
) -> Result<(Checked, Open), Error> {
    match protocol {
        Protocol::Ftps => {
            let tls = trust.tls()?;
            let started = Instant::now();
            let mut client = ftps::Client::open(&tls, login, ftps::Options::default(), reached)
                .await
                .map_err(Error::Ftps)?;
            client.pwd().await.map_err(Error::Ftps)?;
            let entries = client.list().await.map_err(Error::Ftps)?;
            let checked = Checked {
                took: started.elapsed(),
                entries,
                tls: Some(client.tls_version()),
                host_key: None,
            };
            Ok((checked, Open::Ftps(Box::new(client))))
        }
        Protocol::Sftp => {
            let started = Instant::now();
            let options = sftp::Options::default();
            let mut client = sftp::Client::open(&trust.known, login, options, reached)
                .await
                .map_err(Error::Sftp)?;
            client.pwd().await.map_err(Error::Sftp)?;
            let entries = client.list().await.map_err(Error::Sftp)?;
            let checked = Checked {
                took: started.elapsed(),
                entries,
                tls: None,
                host_key: Some(client.host_key().clone()),
            };
            Ok((checked, Open::Sftp(Box::new(client))))
        }
    }
}

/// `try_account` within `limit`, with how far it got when it failed, and the
/// connection to say goodbye on when it worked.
async fn within(
    limit: Duration,
    trust: &Trust,
    protocol: Protocol,
    login: &Login<'_>,
) -> (Result<Checked, Failed>, Option<Open>) {
    let mut reached = Reached::default();
    let tried = timeout(limit, try_account(trust, protocol, login, &mut reached)).await;
    let error = match tried {
        Ok(Ok((checked, open))) => return (Ok(checked), Some(open)),
        Ok(Err(error)) => error,
        Err(_) => match protocol {
            Protocol::Ftps => Error::Ftps(ftps::Error::Timeout),
            Protocol::Sftp => Error::Sftp(sftp::Error::Timeout),
        },
    };
    let failed = Failed {
        logged_in: reached.logged_in,
        host_key: reached.host_key,
        error,
    };
    (Err(failed), None)
}

/// Logs in, asks for the login folder and lists it, then says goodbye.
pub async fn check(
    trust: &Trust,
    protocol: Protocol,
    login: &Login<'_>,
) -> Result<Checked, Failed> {
    let (outcome, open) = within(LIMIT, trust, protocol, login).await;
    if let Some(open) = open {
        open.quit().await;
    }
    outcome
}

/// Where and as whom a check logs in, owned by the check's thread. It has no
/// `Debug`, so the password can't be printed by accident.
pub struct Target {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl Target {
    pub(crate) fn login(&self) -> Login<'_> {
        Login {
            host: &self.host,
            port: self.port,
            username: &self.username,
            password: &self.password,
        }
    }
}

/// A check under way on a thread of its own. Dropping it stops the check,
/// which closes its connection.
pub struct Running {
    outcome: mpsc::Receiver<Result<Checked, Failed>>,
    _stop: oneshot::Sender<()>,
}

impl Running {
    /// The outcome, once there is one.
    pub fn outcome(&self) -> Option<Result<Checked, Failed>> {
        match self.outcome.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(no_outcome())),
        }
    }

    /// Waits for the outcome, which comes once.
    pub fn wait(&self) -> Result<Checked, Failed> {
        self.outcome.recv().unwrap_or_else(|_| Err(no_outcome()))
    }
}

/// A thread that couldn't start, or stopped without an outcome, would
/// otherwise leave the shell waiting forever.
fn no_outcome() -> Failed {
    Failed {
        logged_in: false,
        host_key: None,
        error: Error::Internal,
    }
}

/// Starts a check on a thread of its own.
pub fn start(trust: Arc<Trust>, target: Target) -> Running {
    spawn(trust, target, LIMIT)
}

fn spawn(trust: Arc<Trust>, target: Target, limit: Duration) -> Running {
    let (send, outcome) = mpsc::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    // A thread that can't start drops `send`, and `Running` reports that.
    let _ = thread::Builder::new()
        .name("xspace-check".to_owned())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let login = target.login();
            let goodbye = runtime.block_on(async {
                tokio::select! {
                    (outcome, open) = within(limit, &trust, target.protocol, &login) => {
                        let _ = send.send(outcome);
                        open
                    }
                    // The `Running` was dropped: dropping the check closes its connection.
                    _ = stopped => None,
                }
            });
            // The outcome is out, so no one waits on the goodbye, and the
            // shell dropping the `Running` doesn't cut it short.
            if let Some(open) = goodbye {
                runtime.block_on(open.quit());
            }
        });
    Running {
        outcome,
        _stop: stop,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;

    use tokio::{io::AsyncReadExt, net::TcpListener};

    use super::*;
    use crate::{
        scan::tests::TempDir,
        testing::{Behavior, Ca, FtpsServer, PASSWORD, SftpBehavior, SftpServer, USER},
    };

    fn login(port: u16) -> Login<'static> {
        Login {
            host: "127.0.0.1",
            port,
            username: USER,
            password: PASSWORD,
        }
    }

    pub(crate) fn target(protocol: Protocol, port: u16) -> Target {
        Target {
            protocol,
            host: "127.0.0.1".to_owned(),
            port,
            username: USER.to_owned(),
            password: PASSWORD.to_owned(),
        }
    }

    /// A record of host keys in a folder of its own and, when there's a CA,
    /// TLS that trusts it alone.
    pub(crate) fn trust(dir: &TempDir, ca: Option<&Ca>) -> Trust {
        let trust = Trust::new(dir.0.join("known_hosts"));
        if let Some(ca) = ca {
            trust.trust_test_ca(ca);
        }
        trust
    }

    pub(crate) async fn ftps_server(behavior: Behavior) -> (Ca, FtpsServer) {
        let ca = Ca::new("XSpace test");
        let (cert, key) = ca.server(None);
        let server = FtpsServer::start(vec![cert, ca.intermediate()], key, behavior).await;
        (ca, server)
    }

    /// The FTP commands that change nothing on a server.
    const READ_ONLY: &[&str] = &[
        "USER", "PASS", "PBSZ", "PROT", "TYPE", "PWD", "EPSV", "PASV", "LIST", "QUIT",
    ];

    #[tokio::test]
    async fn an_ftps_account_is_tried_without_changing_anything() {
        let (ca, server) = ftps_server(Behavior::default()).await;
        server.state().files.insert("/waiting.jpg".into(), vec![1]);
        let dir = TempDir::new();
        let checked = check(&trust(&dir, Some(&ca)), Protocol::Ftps, &login(server.port))
            .await
            .unwrap();
        assert_eq!(checked.entries, 1);
        assert!(checked.tls.is_some() && checked.host_key.is_none());
        let state = server.state();
        assert_eq!(state.files.len(), 1);
        let verbs: Vec<&str> = state
            .commands
            .iter()
            .map(|c| c.split(' ').next().unwrap())
            .collect();
        assert!(
            verbs.contains(&"LIST") && verbs.contains(&"PWD"),
            "{verbs:?}"
        );
        assert!(verbs.iter().all(|v| READ_ONLY.contains(v)), "{verbs:?}");
        assert_eq!(verbs.last(), Some(&"QUIT"));
    }

    #[tokio::test]
    async fn a_refused_password_fails_at_the_login() {
        let (ca, server) = ftps_server(Behavior::default()).await;
        let dir = TempDir::new();
        let wrong = Login {
            password: "wrong",
            ..login(server.port)
        };
        let failed = check(&trust(&dir, Some(&ca)), Protocol::Ftps, &wrong)
            .await
            .unwrap_err();
        assert!(!failed.logged_in);
        assert_eq!(
            (failed.error.reason(), failed.error.code()),
            ("login", Some(530))
        );
        assert_eq!(failed.error.to_string(), "login (530)");
        assert_eq!(failed.error.detail().as_deref(), Some("Login incorrect"));
    }

    #[tokio::test]
    async fn what_fails_after_an_ftps_login_is_told_apart() {
        for behavior in [
            // Right after the login, before the client is ready.
            Behavior {
                refuse_prot: true,
                ..Behavior::default()
            },
            Behavior {
                refuse_list: true,
                ..Behavior::default()
            },
        ] {
            let (ca, server) = ftps_server(behavior).await;
            let dir = TempDir::new();
            let failed = check(&trust(&dir, Some(&ca)), Protocol::Ftps, &login(server.port))
                .await
                .unwrap_err();
            assert!(failed.logged_in, "{failed:?}");
            assert_eq!(failed.error.reason(), "refused");
        }
    }

    #[tokio::test]
    async fn an_sftp_account_is_tried_and_its_server_remembered() {
        let server = SftpServer::start(SftpBehavior::default()).await;
        server.state().files.insert("/waiting.jpg".into(), vec![1]);
        let dir = TempDir::new();
        let trust = trust(&dir, None);
        let first = check(&trust, Protocol::Sftp, &login(server.port))
            .await
            .unwrap();
        assert_eq!(first.entries, 1);
        assert!(first.tls.is_none());
        let key = first.host_key.unwrap();
        assert!(key.learned && key.fingerprint.starts_with("SHA256:"));
        let record = fs::read_to_string(trust.known_hosts().path()).unwrap();
        assert!(record.starts_with(&format!("[127.0.0.1]:{} ", server.port)));
        let again = check(&trust, Protocol::Sftp, &login(server.port))
            .await
            .unwrap();
        let again = again.host_key.unwrap();
        assert!(!again.learned);
        assert_eq!(again.fingerprint, key.fingerprint);
        let state = server.state();
        assert_eq!(state.logins, 2);
        assert!(state.requests.is_empty(), "{:?}", state.requests);
        assert_eq!(state.files.len(), 1);
    }

    #[tokio::test]
    async fn a_key_recorded_by_a_failed_check_is_still_told() {
        let server = SftpServer::start(SftpBehavior::default()).await;
        let dir = TempDir::new();
        let trust = trust(&dir, None);
        let wrong = Login {
            password: "wrong",
            ..login(server.port)
        };
        let failed = check(&trust, Protocol::Sftp, &wrong).await.unwrap_err();
        assert!(!failed.logged_in);
        assert_eq!(failed.error.reason(), "login");
        let key = failed.host_key.unwrap();
        assert!(key.learned);
        assert!(trust.known_hosts().path().exists());
    }

    #[tokio::test]
    async fn an_sftp_login_without_sftp_fails_after_the_login() {
        let server = SftpServer::start(SftpBehavior {
            refuse_sftp: true,
            ..SftpBehavior::default()
        })
        .await;
        let dir = TempDir::new();
        let failed = check(&trust(&dir, None), Protocol::Sftp, &login(server.port))
            .await
            .unwrap_err();
        assert!(failed.logged_in);
        assert_eq!(failed.error.reason(), "no_sftp");
        assert!(failed.host_key.is_some());
    }

    #[test]
    fn a_check_on_its_own_thread_gives_its_outcome() {
        let dir = TempDir::new();
        // A port nothing listens on once the listener is gone.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let running = start(Arc::new(trust(&dir, None)), target(Protocol::Sftp, port));
        let failed = running.wait().unwrap_err();
        assert!(!failed.logged_in);
        assert_eq!(failed.error.reason(), "connect");
    }

    /// A server that takes the connection and never greets, and that
    /// connection.
    async fn silent(running: impl FnOnce(u16) -> Running) -> (Running, tokio::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let running = running(listener.local_addr().unwrap().port());
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("the check never connected")
            .unwrap();
        (running, tcp)
    }

    #[tokio::test]
    async fn dropping_a_check_closes_its_connection() {
        let dir = TempDir::new();
        let ca = Ca::new("XSpace test");
        let trust = Arc::new(trust(&dir, Some(&ca)));
        let (running, mut tcp) = silent(|port| start(trust, target(Protocol::Ftps, port))).await;
        assert!(running.outcome().is_none());
        drop(running);
        let mut buf = [0u8; 16];
        let read = tokio::time::timeout(Duration::from_secs(5), tcp.read(&mut buf))
            .await
            .expect("the connection stays open");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    }

    #[tokio::test]
    async fn a_check_ends_within_its_limit() {
        let dir = TempDir::new();
        let ca = Ca::new("XSpace test");
        let trust = Arc::new(trust(&dir, Some(&ca)));
        let limit = Duration::from_millis(300);
        let started = Instant::now();
        let (running, _tcp) =
            silent(|port| spawn(trust, target(Protocol::Ftps, port), limit)).await;
        let failed = tokio::task::spawn_blocking(move || running.wait())
            .await
            .unwrap()
            .unwrap_err();
        assert!(!failed.logged_in);
        assert_eq!(failed.error.reason(), "timeout");
        // The client's own wait for a greeting is 30 s.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn the_outcome_comes_before_the_goodbye() {
        let (ca, server) = ftps_server(Behavior {
            ignore_quit: true,
            ..Behavior::default()
        })
        .await;
        let dir = TempDir::new();
        let started = Instant::now();
        let running = start(
            Arc::new(trust(&dir, Some(&ca))),
            target(Protocol::Ftps, server.port),
        );
        let checked = tokio::task::spawn_blocking(move || running.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(checked.entries, 0);
        // A goodbye that's never answered waits 5 s.
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        // It's said all the same, after the outcome and with no one waiting.
        for _ in 0..500 {
            if server.state().commands.last().is_some_and(|c| c == "QUIT") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no goodbye: {:?}", server.state().commands);
    }

    #[test]
    fn a_check_that_ends_without_an_outcome_says_so() {
        let (send, outcome) = mpsc::channel();
        let (stop, _stopped) = oneshot::channel();
        let running = Running {
            outcome,
            _stop: stop,
        };
        assert!(running.outcome().is_none());
        drop(send);
        let failed = running.outcome().unwrap().unwrap_err();
        assert_eq!(failed.error.reason(), "internal");
    }
}
