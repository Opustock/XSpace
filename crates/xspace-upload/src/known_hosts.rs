// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! XSpace's own record of the SSH host keys of the servers it sends to, in
//! OpenSSH's known_hosts format. A server's key is remembered the first time
//! XSpace connects to it, and from then on any other key is refused, as
//! OpenSSH's `StrictHostKeyChecking accept-new` does. Only the server's owner
//! can tell a new key from someone in the middle, so XSpace never decides.
//!
//! Only the first key on record for a server counts. Two XSpace windows that
//! meet a new server at the same moment may both record its key; should the
//! two differ, the second one is never let in.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use russh::keys::{Algorithm, HashAlg, PublicKey};
use xspace_core::paths;

/// The record, kept in one file. Clones share it, so connections that start
/// together agree on the first key a new server shows.
#[derive(Clone)]
pub struct KnownHosts {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    /// Held from reading the record until a new key is added to it.
    lock: Mutex<()>,
}

/// What the record says about the key a server showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It is the key on record.
    Known,
    /// The server was new, and its key is now on record.
    Learned,
    /// The record holds another key for the server: the fingerprint of the
    /// first one, unless its line can't be read.
    Changed { recorded: Option<String> },
}

impl KnownHosts {
    pub fn new(path: impl Into<PathBuf>) -> KnownHosts {
        KnownHosts {
            inner: Arc::new(Inner {
                path: path.into(),
                lock: Mutex::new(()),
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// The algorithm of the key on record for a server, if it has one that
    /// can be read. A record that can't be read says nothing here; `check`
    /// reports it.
    pub(crate) fn recorded_algorithm(&self, host: &str, port: u16) -> Option<Algorithm> {
        let text = self.read().ok()?;
        let name = entry_name(host, port);
        let first = text.lines().find_map(|line| key_for(line, &name))?;
        first.map(|key| key.algorithm())
    }

    /// Checks the key a server showed against the record, and records it when
    /// the server is new.
    pub(crate) fn check(&self, host: &str, port: u16, key: &PublicKey) -> io::Result<Verdict> {
        let name = entry_name(host, port);
        let _held = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let text = self.read()?;
        match text.lines().find_map(|line| key_for(line, &name)) {
            None => {
                self.add(&text, &name, key)?;
                Ok(Verdict::Learned)
            }
            Some(Some(first)) if first.key_data() == key.key_data() => Ok(Verdict::Known),
            Some(first) => Ok(Verdict::Changed {
                recorded: first.as_ref().map(fingerprint),
            }),
        }
    }

    fn read(&self) -> io::Result<String> {
        match fs::read(&self.inner.path) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(err),
        }
    }

    /// Adds a line to the end of the record, which only its owner can read.
    fn add(&self, text: &str, name: &str, key: &PublicKey) -> io::Result<()> {
        if let Some(dir) = self.inner.path.parent()
            && !dir.as_os_str().is_empty()
        {
            paths::ensure_private_dir(dir)?;
        }
        let key = key.to_openssh().map_err(io::Error::other)?;
        let start = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let mut file = paths::open_private(&self.inner.path, true)?;
        file.write_all(format!("{start}{name} {key}\n").as_bytes())?;
        file.sync_all()
    }
}

/// How the record names a server: its host, in brackets with the port when
/// that isn't SSH's own. Host names don't depend on case.
pub fn entry_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

/// The key on a line for the server `name`: None when the line is for
/// another server or for none, Some(None) when it is for this one but its key
/// can't be read, which as the first line for the server matches no key.
/// XSpace writes no markers such as `@revoked`, so a marked line for the
/// server is one it can't read.
fn key_for(line: &str, name: &str) -> Option<Option<PublicKey>> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let mut hosts = fields.next()?;
    let marked = hosts.starts_with('@');
    if marked {
        hosts = fields.next()?;
    }
    if !hosts.split(',').any(|host| host.eq_ignore_ascii_case(name)) {
        return None;
    }
    if marked {
        return Some(None);
    }
    Some(match (fields.next(), fields.next()) {
        (Some(algorithm), Some(data)) => PublicKey::from_openssh(&format!("{algorithm} {data}"))
            .ok()
            .filter(|key| key.algorithm().as_str() == algorithm),
        _ => None,
    })
}

/// A key's fingerprint as OpenSSH shows it: "SHA256:" and base64.
pub(crate) fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use russh::keys::{EcdsaCurve, PrivateKey};

    use super::*;
    use crate::scan::tests::TempDir;

    pub(crate) fn ed25519() -> PrivateKey {
        PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()
    }

    pub(crate) fn ecdsa() -> PrivateKey {
        PrivateKey::random(
            &mut rand::rng(),
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            },
        )
        .unwrap()
    }

    fn record(dir: &TempDir) -> KnownHosts {
        KnownHosts::new(dir.0.join("xspace").join("known_hosts"))
    }

    #[test]
    fn a_new_server_is_remembered_then_known() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let key = ed25519();
        let key = key.public_key();
        assert_eq!(
            hosts.check("sftp.example.com", 22, key).unwrap(),
            Verdict::Learned
        );
        let text = fs::read_to_string(hosts.path()).unwrap();
        assert_eq!(
            text,
            format!("sftp.example.com {}\n", key.to_openssh().unwrap())
        );
        assert_eq!(
            hosts.check("sftp.example.com", 22, key).unwrap(),
            Verdict::Known
        );
        assert_eq!(
            hosts.recorded_algorithm("sftp.example.com", 22),
            Some(Algorithm::Ed25519)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(hosts.path()), 0o600);
            assert_eq!(mode(hosts.path().parent().unwrap()), 0o700);
        }
    }

    #[test]
    fn another_key_for_a_known_server_is_refused_and_not_recorded() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let first = ed25519();
        hosts
            .check("sftp.example.com", 22, first.public_key())
            .unwrap();
        // Another key of the same kind, then one of another kind.
        for other in [ed25519(), ecdsa()] {
            assert_eq!(
                hosts
                    .check("sftp.example.com", 22, other.public_key())
                    .unwrap(),
                Verdict::Changed {
                    recorded: Some(fingerprint(first.public_key()))
                }
            );
        }
        let text = fs::read_to_string(hosts.path()).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn only_the_first_key_on_record_counts() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let (first, second) = (ecdsa(), ed25519());
        fs::create_dir_all(hosts.path().parent().unwrap()).unwrap();
        // As two windows that met the server at the same moment might leave it.
        let line = |key: &PrivateKey| {
            format!(
                "sftp.example.com {}\n",
                key.public_key().to_openssh().unwrap()
            )
        };
        fs::write(hosts.path(), line(&first) + &line(&second)).unwrap();
        assert_eq!(
            hosts
                .check("sftp.example.com", 22, second.public_key())
                .unwrap(),
            Verdict::Changed {
                recorded: Some(fingerprint(first.public_key()))
            }
        );
        assert_eq!(
            hosts
                .check("sftp.example.com", 22, first.public_key())
                .unwrap(),
            Verdict::Known
        );
        assert_eq!(
            hosts.recorded_algorithm("sftp.example.com", 22),
            Some(first.public_key().algorithm())
        );
    }

    #[test]
    fn servers_are_told_apart_by_port_but_not_by_case() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let (a, b) = (ed25519(), ed25519());
        hosts.check("sftp.example.com", 22, a.public_key()).unwrap();
        assert_eq!(
            hosts
                .check("sftp.example.com", 2222, b.public_key())
                .unwrap(),
            Verdict::Learned
        );
        assert_eq!(
            hosts.check("SFTP.Example.COM", 22, a.public_key()).unwrap(),
            Verdict::Known
        );
        let text = fs::read_to_string(hosts.path()).unwrap();
        assert!(text.contains("\n[sftp.example.com]:2222 ssh-ed25519 "));
    }

    #[test]
    fn a_line_that_cannot_be_read_never_lets_a_key_in() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let key = ed25519();
        fs::create_dir_all(hosts.path().parent().unwrap()).unwrap();
        // A broken line for another server doesn't matter; one for this
        // server, or one with a marker, means it isn't new.
        fs::write(
            hosts.path(),
            "other.example.com ssh-ed25519 AAAA\n\
             sftp.example.com ssh-ed25519 AAAAbroken\n\
             @revoked marked.example.com ssh-ed25519 AAAA",
        )
        .unwrap();
        for host in ["sftp.example.com", "marked.example.com"] {
            assert_eq!(
                hosts.check(host, 22, key.public_key()).unwrap(),
                Verdict::Changed { recorded: None },
                "{host}"
            );
        }
        // A key whose stated kind doesn't match its data is no key either.
        let mismatched = key
            .public_key()
            .to_openssh()
            .unwrap()
            .replace("ssh-ed25519", "ecdsa-sha2-nistp256");
        fs::write(hosts.path(), format!("mixed.example.com {mismatched}")).unwrap();
        assert_eq!(
            hosts
                .check("mixed.example.com", 22, key.public_key())
                .unwrap(),
            Verdict::Changed { recorded: None }
        );
        // A new server goes on a line of its own.
        assert_eq!(
            hosts
                .check("other.example.com", 2222, key.public_key())
                .unwrap(),
            Verdict::Learned
        );
        let text = fs::read_to_string(hosts.path()).unwrap();
        assert!(text.ends_with('\n') && text.lines().count() == 2, "{text}");
    }

    #[test]
    fn connections_that_start_together_record_one_key() {
        let dir = TempDir::new();
        let hosts = record(&dir);
        let key = ecdsa();
        let verdicts: Vec<Verdict> = std::thread::scope(|scope| {
            let tasks: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| hosts.check("sftp.example.com", 22, key.public_key())))
                .collect();
            tasks
                .into_iter()
                .map(|t| t.join().unwrap().unwrap())
                .collect()
        });
        assert_eq!(
            verdicts.iter().filter(|v| **v == Verdict::Learned).count(),
            1
        );
        assert!(
            verdicts
                .iter()
                .all(|v| matches!(v, Verdict::Learned | Verdict::Known))
        );
        let text = fs::read_to_string(hosts.path()).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn a_record_that_cannot_be_opened_is_an_error() {
        let dir = TempDir::new();
        // A folder where the file should be.
        let hosts = KnownHosts::new(dir.0.clone());
        let key = ed25519();
        assert!(
            hosts
                .check("sftp.example.com", 22, key.public_key())
                .is_err()
        );
        assert_eq!(hosts.recorded_algorithm("sftp.example.com", 22), None);
    }
}
