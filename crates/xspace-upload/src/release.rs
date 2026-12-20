// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Asking GitHub which release of XSpace is the latest: one HTTPS request,
//! whose redirect names the release's tag. Nothing is downloaded.

use std::{cmp::Ordering, io, time::Duration};

use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use tokio_rustls::TlsConnector;

use crate::{
    check::Trust,
    net::{self, DialError},
    tls::Tls,
};

const HOST: &str = "github.com";
const PATH: &str = "/Opustock/XSpace/releases/latest";
/// The most of an answer that is read: its status line and headers.
const MAX_HEAD: usize = 16 * 1024;

#[derive(Debug)]
pub enum Error {
    /// The system's root certificates couldn't be loaded.
    Roots,
    /// No answer came in the time allowed.
    Timeout,
    /// The connection or its handshake failed.
    Network(io::Error),
    /// The answer neither named a release nor said there is none, as a
    /// refusal or an error page doesn't.
    Answer,
}

/// The latest release's version, such as "0.2.0", if GitHub names one within
/// `limit`. It names none before the first release, and while the repository
/// is private.
pub fn latest(trust: &Trust, limit: Duration) -> Result<Option<String>, Error> {
    let tls = trust.tls().map_err(|_| Error::Roots)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Error::Network)?;
    let answer = runtime.block_on(ask(&tls, HOST, 443, PATH, limit));
    // Looking up the name can outlast the limit, and nothing waits for it.
    runtime.shutdown_background();
    answer
}

pub(crate) async fn ask(
    tls: &Tls,
    host: &str,
    port: u16,
    path: &str,
    limit: Duration,
) -> Result<Option<String>, Error> {
    timeout(limit, exchange(tls, host, port, path, limit))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn exchange(
    tls: &Tls,
    host: &str,
    port: u16,
    path: &str,
    limit: Duration,
) -> Result<Option<String>, Error> {
    let tcp = net::dial(host, port, limit).await.map_err(|e| match e {
        DialError::Timeout => Error::Timeout,
        DialError::Connect(e) => Error::Network(e),
    })?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| Error::Network(io::ErrorKind::InvalidInput.into()))?;
    let mut stream = TlsConnector::from(tls.client_config())
        .connect(name, tcp)
        .await
        .map_err(Error::Network)?;
    let authority = if port == 443 {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: xspace\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(Error::Network)?;
    let mut head = Vec::new();
    let mut buf = [0; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_HEAD {
        let n = stream.read(&mut buf).await.map_err(Error::Network)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    tag(&head)
}

/// The version that a redirect to a release's page names, as in
/// `Location: https://github.com/Opustock/XSpace/releases/tag/v0.2.0`. None
/// when the page is missing, or when GitHub sends to the list of releases
/// because there is none.
fn tag(answer: &[u8]) -> Result<Option<String>, Error> {
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(Error::Answer)?;
    let head = std::str::from_utf8(&answer[..end]).map_err(|_| Error::Answer)?;
    let mut lines = head.split("\r\n");
    let mut status = lines.next().unwrap_or_default().split(' ');
    if !status.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err(Error::Answer);
    }
    match status.next() {
        Some("404") => return Ok(None),
        Some("301" | "302" | "303" | "307" | "308") => {}
        _ => return Err(Error::Answer),
    }
    let location = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("location")
                .then_some(value.trim())
        })
        .ok_or(Error::Answer)?;
    if let Some((_, tag)) = location.split_once("/releases/tag/") {
        let version = tag.strip_prefix('v').unwrap_or(tag);
        return match is_version(version) {
            true => Ok(Some(version.to_owned())),
            false => Err(Error::Answer),
        };
    }
    match location.ends_with("/releases") {
        true => Ok(None),
        false => Err(Error::Answer),
    }
}

/// A version as `MAJOR.MINOR.PATCH`, maybe with a pre-release such as `-rc.1`.
/// Nothing else is taken, so a tag can't bring other text to the screen.
struct Version<'a> {
    core: [u64; 3],
    pre: Option<&'a str>,
}

fn parse(text: &str) -> Option<Version<'_>> {
    if text.len() > 40 {
        return None;
    }
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let mut numbers = core.split('.').map(number);
    let core = [numbers.next()??, numbers.next()??, numbers.next()??];
    if numbers.next().is_some() {
        return None;
    }
    if let Some(pre) = pre
        && !pre
            .split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return None;
    }
    Some(Version { core, pre })
}

fn number(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    text.parse().ok()
}

pub fn is_version(text: &str) -> bool {
    parse(text).is_some()
}

/// Whether `latest` comes after `current`, as SemVer orders them. False when
/// either isn't a version.
pub fn newer(latest: &str, current: &str) -> bool {
    let (Some(latest), Some(current)) = (parse(latest), parse(current)) else {
        return false;
    };
    let order = latest
        .core
        .cmp(&current.core)
        .then_with(|| match (latest.pre, current.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => pre_release(a, b),
        });
    order == Ordering::Greater
}

/// Identifiers compared one by one: numbers as numbers and below words, and a
/// shorter list first when the rest is equal.
fn pre_release(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => match (number(x), number(y)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => x.cmp(y),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Ca, HttpsServer};

    fn answer(status: &str, location: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status}\r\nServer: test\r\nLocation: {location}\r\n\r\n<html>")
            .into_bytes()
    }

    #[test]
    fn the_tag_comes_from_a_redirect_to_a_release_page() {
        let page = "https://github.com/Opustock/XSpace/releases/tag";
        let found = |status, location: &str| tag(&answer(status, location)).ok();
        assert_eq!(
            found("302 Found", &format!("{page}/v0.2.0")),
            Some(Some("0.2.0".into()))
        );
        assert_eq!(
            found("301 Moved", &format!("{page}/0.1.0-rc.2")),
            Some(Some("0.1.0-rc.2".into()))
        );
        let lower = b"HTTP/1.1 302 Found\r\nlocation:  /x/releases/tag/v1.0.0 \r\n\r\n";
        assert_eq!(tag(lower).ok(), Some(Some("1.0.0".into())));
        // No release yet, or a private repository.
        let list = "https://github.com/Opustock/XSpace/releases";
        assert_eq!(found("302 Found", list), Some(None));
        assert_eq!(found("404 Not Found", ""), Some(None));
        // Anything else says nothing either way: a known version stays known.
        let unclear: [(&str, &str); 9] = [
            ("200 OK", &format!("{page}/v0.2.0")),
            ("429 Too Many Requests", ""),
            ("503 Service Unavailable", ""),
            (
                "301 Moved",
                "https://github.com/Elsewhere/XSpace/releases/latest",
            ),
            ("302 Found", &format!("{page}/latest")),
            ("302 Found", &format!("{page}/v1.2")),
            ("302 Found", &format!("{page}/v1.02.0")),
            ("302 Found", &format!("{page}/v1.2.3+build")),
            ("302 Found", &format!("{page}/v1.2.3-\u{1b}[31m")),
        ];
        for (status, location) in unclear {
            let said = tag(&answer(status, location));
            assert!(matches!(said, Err(Error::Answer)), "{status} {location}");
        }
        let cut = tag(b"HTTP/1.1 302 Found\r\nLocation: /releases/tag/v1.0.0");
        assert!(matches!(cut, Err(Error::Answer)));
    }

    #[test]
    fn versions_are_ordered_as_semver_orders_them() {
        for (latest, current) in [
            ("0.2.0", "0.1.0"),
            ("0.10.0", "0.9.0"),
            ("1.0.0", "0.99.99"),
            ("0.1.0", "0.1.0-rc.1"),
            ("0.1.0-rc.2", "0.1.0-rc.1"),
            ("0.1.0-rc.10", "0.1.0-rc.9"),
            ("0.1.0-rc", "0.1.0-beta"),
            ("0.1.0-rc.1.1", "0.1.0-rc.1"),
            ("0.1.0-rc.a", "0.1.0-rc.1"),
        ] {
            assert!(newer(latest, current), "{latest} > {current}");
            assert!(!newer(current, latest), "{current} < {latest}");
        }
        for (a, b) in [("0.1.0", "0.1.0"), ("x", "0.1.0"), ("0.2.0", "")] {
            assert!(!newer(a, b), "{a} {b}");
        }
    }

    #[tokio::test]
    async fn github_is_asked_over_https_within_the_limit() {
        let ca = Ca::new("release");
        let tls = Tls::with_roots(ca.roots()).unwrap();
        let limit = Duration::from_secs(10);
        let ask_at = |port| ask(&tls, "127.0.0.1", port, "/latest", limit);
        let found = HttpsServer::start(&ca, Some(("302", "/o/x/releases/tag/v9.1.0"))).await;
        assert_eq!(ask_at(found.port).await.unwrap(), Some("9.1.0".into()));
        assert!(found.requests()[0].starts_with("GET /latest HTTP/1.1\r\n"));
        let none = HttpsServer::start(&ca, Some(("404", ""))).await;
        assert_eq!(ask_at(none.port).await.unwrap(), None);
        // A server XSpace doesn't trust is never asked anything.
        let other =
            HttpsServer::start(&Ca::new("other"), Some(("302", "/releases/tag/v9.1.0"))).await;
        assert!(matches!(ask_at(other.port).await, Err(Error::Network(_))));
        assert!(other.requests().is_empty());
        let silent = HttpsServer::start(&ca, None).await;
        let short = Duration::from_millis(300);
        let answer = timeout(
            Duration::from_secs(5),
            ask(&tls, "127.0.0.1", silent.port, "/latest", short),
        )
        .await
        .expect("a server that never answers is given up on");
        assert!(matches!(answer, Err(Error::Timeout)), "{answer:?}");
    }
}
