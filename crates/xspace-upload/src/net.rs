// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What the FTPS and SFTP clients share: the login, opening a connection, and
//! checking the names and words sent to a server.

use std::{fmt, io, net::SocketAddr, time::Duration};

use tokio::{net::TcpStream, time::timeout};

use crate::sftp::HostKey;

/// TCP keepalive, as curl and OpenSSH keep it on: a connection may sit idle
/// while a long file goes out on another, or while the server takes in a
/// big one, and a NAT may drop it meanwhile.
const KEEPALIVE: Duration = Duration::from_secs(60);

/// Where and as whom to log in.
#[derive(Clone, Copy)]
pub struct Login<'a> {
    pub host: &'a str,
    pub port: u16,
    pub username: &'a str,
    pub password: &'a str,
}

/// Leaves out the password, so a debug print can't show it.
impl fmt::Debug for Login<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// How far opening a connection got, so that a failure after the login can
/// be told from a refused one, also when the attempt is cut short.
#[derive(Debug, Default)]
pub(crate) struct Reached {
    /// The server took the username and password.
    pub(crate) logged_in: bool,
    /// The host key of an SFTP server, once the record trusts it.
    pub(crate) host_key: Option<HostKey>,
}

/// Why no connection could be opened.
#[derive(Debug)]
pub(crate) enum DialError {
    Timeout,
    Connect(io::Error),
}

/// Connects to the first address that answers, IPv4 first: PASV, which FTP
/// servers without EPSV fall back to, only speaks IPv4, and a broken IPv6
/// route would cost a whole wait before IPv4 is tried.
pub(crate) async fn dial(host: &str, port: u16, limit: Duration) -> Result<TcpStream, DialError> {
    let found = timeout(limit, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| DialError::Timeout)?
        .map_err(DialError::Connect)?;
    let mut addrs: Vec<SocketAddr> = found.collect();
    addrs.sort_by_key(SocketAddr::is_ipv6);
    let mut last = DialError::Connect(io::Error::new(io::ErrorKind::NotFound, "no address"));
    for addr in addrs {
        match open(addr, limit).await {
            Ok(stream) => {
                let keepalive = socket2::TcpKeepalive::new()
                    .with_time(KEEPALIVE)
                    .with_interval(KEEPALIVE);
                let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&keepalive);
                return Ok(stream);
            }
            Err(err) => last = err,
        }
    }
    Err(last)
}

pub(crate) async fn open(addr: SocketAddr, limit: Duration) -> Result<TcpStream, DialError> {
    let stream = timeout(limit, TcpStream::connect(addr))
        .await
        .map_err(|_| DialError::Timeout)?
        .map_err(DialError::Connect)?;
    // Like curl: a command or the end of a file shouldn't wait on Nagle.
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// A name or a login is never empty, and never holds a line break, which
/// would end an FTP command early and let a file name or a password add
/// commands of its own, or a NUL, which ends a name early on many servers.
pub(crate) fn sendable(arg: &str) -> bool {
    !arg.is_empty() && !arg.contains(['\r', '\n', '\0'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_never_shows_its_password() {
        let login = Login {
            host: "ftps.example.com",
            port: 21,
            username: "contributor",
            password: "hunter2",
        };
        let shown = format!("{login:?}");
        assert!(shown.contains("contributor") && !shown.contains("hunter2"));
    }

    #[test]
    fn names_with_line_breaks_or_nul_are_never_sent() {
        assert!(sendable("/a.jpg"));
        for bad in ["", "a\r\nDELE b", "a\nb", "a\0b"] {
            assert!(!sendable(bad), "{bad:?}");
        }
    }
}
