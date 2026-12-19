// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! TLS for the FTPS connections: the system's root certificates, and the
//! issuers a server leaves out of its chain, fetched from the caIssuers
//! address written in its certificate, as browsers do. Dreamstime sends only
//! its own certificate.

use std::{
    collections::HashMap,
    fmt, io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, OtherError, RootCertStore,
    SignatureScheme,
    client::{
        ClientSessionMemoryCache, Resumption, WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// The most issuers fetched to complete one chain.
const MAX_FETCHES: usize = 3;
/// The largest certificate taken from a caIssuers address.
const MAX_CERT_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 8 * 1024;
/// How long one fetch may take, from looking up the address to the last byte.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a failed fetch is remembered, so connections opened together
/// don't each wait on the same dead address.
const FAILURE_MEMORY: Duration = Duration::from_secs(60);

/// What the FTPS connections of a process share: the roots they trust and the
/// issuers fetched so far. Make one per process.
pub struct Tls {
    provider: Arc<CryptoProvider>,
    verifier: Arc<ChainVerifier>,
}

impl Tls {
    /// Trusts the system's root certificates. Fails when the system has none;
    /// the error is for the screen, as it may name a file.
    pub fn system() -> Result<Tls, String> {
        let found = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(found.certs);
        if roots.is_empty() {
            return Err(found
                .errors
                .first()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "no root certificates".into()));
        }
        Tls::with_roots(roots)
    }

    /// Trusts these roots only.
    pub fn with_roots(roots: RootCertStore) -> Result<Tls, String> {
        let provider = provider();
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Tls {
            provider,
            verifier: Arc::new(ChainVerifier {
                inner,
                fetched: Mutex::default(),
            }),
        })
    }

    /// The config for one control connection and its data connections. Each
    /// gets a session store of its own, so a data connection resumes the
    /// session of its own control connection, which is what a server that
    /// checks reuse compares.
    pub(crate) fn client_config(&self) -> Arc<ClientConfig> {
        let mut config = ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports TLS 1.2 and 1.3")
            .dangerous()
            .with_custom_certificate_verifier(self.verifier.clone())
            .with_no_client_auth();
        config.resumption = Resumption::store(Arc::new(ClientSessionMemoryCache::new(1)));
        Arc::new(config)
    }

    /// Fetches the issuers a handshake found missing, so that the next
    /// handshake with that server completes its chain. The error is for the
    /// screen.
    pub(crate) async fn complete(&self, missing: &MissingIssuer) -> Result<(), String> {
        let verifier = &self.verifier;
        let mut chain = missing.intermediates.clone();
        let mut current = missing.end_entity.clone();
        for _ in 0..MAX_FETCHES {
            let Some(url) = issuer_url(&current) else {
                break;
            };
            let issuer = match verifier.recall(&url) {
                Some(result) => result?,
                None => {
                    let result = fetch(&url, &current).await;
                    verifier.remember(url, &result);
                    result?
                }
            };
            if !chain.contains(&issuer) {
                chain.push(issuer.clone());
            }
            let result = verifier.inner.verify_server_cert(
                &missing.end_entity,
                &chain,
                &missing.server_name,
                &[],
                UnixTime::now(),
            );
            if !unknown_issuer(&result) {
                break;
            }
            current = issuer;
        }
        Ok(())
    }
}

/// rustls with ring, which XSpace builds with. rustls marks ring's provider
/// deprecated only because ring has no post-quantum key exchange.
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A chain's issuer the server didn't send and that hasn't been fetched yet:
/// what a handshake fails with when fetching it may help.
#[derive(Debug, Clone)]
pub(crate) struct MissingIssuer {
    end_entity: CertificateDer<'static>,
    intermediates: Vec<CertificateDer<'static>>,
    server_name: ServerName<'static>,
}

impl MissingIssuer {
    /// The one a handshake failed with, if that's why it failed.
    pub(crate) fn of(err: &io::Error) -> Option<MissingIssuer> {
        match err.get_ref()?.downcast_ref::<Error>()? {
            Error::InvalidCertificate(CertificateError::Other(other)) => {
                other.0.downcast_ref::<MissingIssuer>().cloned()
            }
            _ => None,
        }
    }
}

impl fmt::Display for MissingIssuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an issuer left out by the server isn't fetched yet")
    }
}

impl std::error::Error for MissingIssuer {}

/// webpki, plus the issuers it misses from what was fetched before. A
/// handshake can't wait on the network, so a missing issuer that wasn't
/// fetched yet fails it with `MissingIssuer`, for the caller to fetch it and
/// connect again. A fetched certificate only ever serves as an intermediate:
/// the chain must still end at a root the system trusts, with every link
/// checked by webpki.
#[derive(Debug)]
struct ChainVerifier {
    inner: Arc<WebPkiServerVerifier>,
    /// By address: a certificate for the life of the process, a failure for
    /// FAILURE_MEMORY.
    fetched: Mutex<HashMap<String, Fetched>>,
}

#[derive(Debug)]
enum Fetched {
    Cert(CertificateDer<'static>),
    Failed(Instant, String),
}

impl ChainVerifier {
    /// What an address gave before, unless it's a failure that's no longer
    /// remembered.
    fn recall(&self, url: &str) -> Option<Result<CertificateDer<'static>, String>> {
        let fetched = self.fetched.lock().unwrap_or_else(|e| e.into_inner());
        match fetched.get(url)? {
            Fetched::Cert(cert) => Some(Ok(cert.clone())),
            Fetched::Failed(at, error) if at.elapsed() < FAILURE_MEMORY => Some(Err(error.clone())),
            Fetched::Failed(..) => None,
        }
    }

    fn remember(&self, url: String, result: &Result<CertificateDer<'static>, String>) {
        let entry = match result {
            Ok(cert) => Fetched::Cert(cert.clone()),
            Err(error) => Fetched::Failed(Instant::now(), error.clone()),
        };
        let mut fetched = self.fetched.lock().unwrap_or_else(|e| e.into_inner());
        fetched.insert(url, entry);
    }
}

impl ServerCertVerifier for ChainVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let first =
            self.inner
                .verify_server_cert(end_entity, intermediates, server_name, ocsp, now);
        // Only a missing issuer can be fetched; any other fault stands.
        if !unknown_issuer(&first) {
            return first;
        }
        let mut chain = intermediates.to_vec();
        let mut current = end_entity.clone();
        for _ in 0..MAX_FETCHES {
            let Some(url) = issuer_url(&current) else {
                break;
            };
            let issuer = match self.recall(&url) {
                Some(Ok(issuer)) => issuer,
                Some(Err(error)) => return Err(certificate_error(io::Error::other(error))),
                None => {
                    return Err(certificate_error(MissingIssuer {
                        end_entity: end_entity.clone().into_owned(),
                        intermediates: intermediates
                            .iter()
                            .map(|c| c.clone().into_owned())
                            .collect(),
                        server_name: server_name.to_owned(),
                    }));
                }
            };
            if !chain.contains(&issuer) {
                chain.push(issuer.clone());
            }
            let result = self
                .inner
                .verify_server_cert(end_entity, &chain, server_name, ocsp, now);
            if !unknown_issuer(&result) {
                return result;
            }
            current = issuer;
        }
        first
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn certificate_error(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(error))))
}

fn unknown_issuer(result: &Result<ServerCertVerified, Error>) -> bool {
    matches!(
        result,
        Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
    )
}

/// The first plain HTTP caIssuers address in a certificate.
fn issuer_url(cert: &[u8]) -> Option<String> {
    ca_issuers(cert).into_iter().find(|url| is_http(url))
}

fn is_http(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
}

/// Fetches the issuer of `cert` over plain HTTP: HTTPS would need a chain of
/// its own, and the issuer's signature, not the transport, is what's checked.
/// The answer is taken only if it's a certificate named as `cert`'s issuer,
/// so a captive portal's page or a wrong file isn't kept.
async fn fetch(url: &str, cert: &[u8]) -> Result<CertificateDer<'static>, String> {
    let body = match timeout(FETCH_TIMEOUT, get(url)).await {
        Err(_) => return Err("caIssuers fetch timed out".into()),
        Ok(Err(e)) => return Err(e.to_string()),
        Ok(Ok(body)) => body,
    };
    // DER, or PEM, which some CAs serve.
    let issuer = if body.starts_with(b"-----BEGIN") {
        CertificateDer::from_pem_slice(&body).map_err(|_| "caIssuers answer isn't a certificate")?
    } else {
        CertificateDer::from(body)
    };
    let wanted = names(cert).map(|(issuer, _)| issuer);
    match names(&issuer) {
        Some((_, subject)) if Some(subject) == wanted => Ok(issuer),
        _ => Err("caIssuers answer isn't the certificate's issuer".into()),
    }
}

/// The body of an HTTP/1.0 GET.
async fn get(url: &str) -> io::Result<Vec<u8>> {
    let unusable = || io::Error::new(io::ErrorKind::InvalidInput, "unusable caIssuers address");
    // The address comes from a certificate not yet trusted: nothing in it may
    // end the request line early.
    if !is_http(url) || !url.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(unusable());
    }
    let rest = &url[7..];
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains(['@', '[']) {
        return Err(unusable());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().map_err(|_| unusable())?),
        None => (authority, 80),
    };
    let mut addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    // IPv4 first, as for FTPS, so a broken IPv6 route doesn't use up the time.
    addrs.sort_by_key(SocketAddr::is_ipv6);
    let mut stream = None;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e,
        }
    }
    let mut stream = stream.ok_or(last)?;
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: {authority}\r\nUser-Agent: xspace\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    let mut buf = [0u8; 8192];
    // The length of the whole response, once its head gives one: a server that
    // keeps the connection open despite "Connection: close" is done then.
    let mut whole = None;
    while whole.is_none_or(|len| response.len() < len) {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        response.extend_from_slice(&buf[..n]);
        if response.len() > MAX_HEADER_BYTES + MAX_CERT_BYTES {
            return Err(too_large());
        }
        if whole.is_none()
            && let Some(end) = head_end(&response)
            && let Some(len) = content_length(&response[..end])
        {
            if len > MAX_CERT_BYTES {
                return Err(too_large());
            }
            whole = Some(end + 4 + len);
        }
    }
    let end = head_end(&response)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not an HTTP response"))?;
    let status = response[..end].split(|&b| b == b' ').nth(1);
    if !response.starts_with(b"HTTP/1.") || status != Some(b"200") {
        let line = response[..end]
            .split(|&b| b == b'\r')
            .next()
            .unwrap_or_default();
        return Err(io::Error::other(String::from_utf8_lossy(line).into_owned()));
    }
    if let Some(len) = whole {
        if response.len() < len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        response.truncate(len);
    }
    let body = response.split_off(end + 4);
    if body.len() > MAX_CERT_BYTES {
        return Err(too_large());
    }
    Ok(body)
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "caIssuers answer over 64 KB")
}

fn head_end(response: &[u8]) -> Option<usize> {
    response.windows(4).position(|w| w == b"\r\n\r\n")
}

fn content_length(head: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(head).lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const OID: u8 = 0x06;
const BOOLEAN: u8 = 0x01;
const OCTET_STRING: u8 = 0x04;
/// The version of a TBSCertificate, [0] EXPLICIT.
const VERSION: u8 = 0xa0;
/// The extensions of a TBSCertificate, [3] EXPLICIT.
const EXTENSIONS: u8 = 0xa3;
/// GeneralName's uniformResourceIdentifier, [6] IMPLICIT IA5String.
const URI: u8 = 0x86;
/// 1.3.6.1.5.5.7.1.1, authorityInfoAccess.
const AIA: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];
/// 1.3.6.1.5.5.7.48.2, caIssuers.
const CA_ISSUERS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];

/// The issuer and subject names of a certificate, as DER. They're compared
/// byte for byte, as webpki does: a CA copies its subject into what it issues.
fn names(cert: &[u8]) -> Option<(&[u8], &[u8])> {
    let (certificate, _) = der(cert, SEQUENCE)?;
    let (mut tbs, _) = der(certificate, SEQUENCE)?;
    if tbs.first() == Some(&VERSION) {
        tbs = tlv(tbs)?.2;
    }
    let (_, tbs) = der(tbs, INTEGER)?;
    let (_, tbs) = der(tbs, SEQUENCE)?;
    let (issuer, tbs) = element(tbs, SEQUENCE)?;
    let (_, tbs) = der(tbs, SEQUENCE)?;
    let (subject, _) = element(tbs, SEQUENCE)?;
    Some((issuer, subject))
}

/// The caIssuers addresses in a certificate, in the order written. A
/// certificate that can't be read has none: a mistake here can only leave a
/// chain incomplete, never make one trusted.
fn ca_issuers(cert: &[u8]) -> Vec<String> {
    read_ca_issuers(cert).unwrap_or_default()
}

fn read_ca_issuers(cert: &[u8]) -> Option<Vec<String>> {
    let (certificate, _) = der(cert, SEQUENCE)?;
    let (mut tbs, _) = der(certificate, SEQUENCE)?;
    let mut extensions = None;
    while !tbs.is_empty() {
        let (tag, value, rest) = tlv(tbs)?;
        if tag == EXTENSIONS {
            extensions = Some(value);
            break;
        }
        tbs = rest;
    }
    let mut urls = Vec::new();
    let Some(extensions) = extensions else {
        return Some(urls);
    };
    let (mut list, _) = der(extensions, SEQUENCE)?;
    while !list.is_empty() {
        let (extension, rest) = der(list, SEQUENCE)?;
        list = rest;
        let (id, mut fields) = der(extension, OID)?;
        if id != AIA {
            continue;
        }
        if let Some((_, rest)) = der(fields, BOOLEAN) {
            fields = rest;
        }
        let (value, _) = der(fields, OCTET_STRING)?;
        let (mut access, _) = der(value, SEQUENCE)?;
        while !access.is_empty() {
            let (description, rest) = der(access, SEQUENCE)?;
            access = rest;
            let (method, location) = der(description, OID)?;
            if method != CA_ISSUERS {
                continue;
            }
            if let Some((uri, _)) = der(location, URI)
                && let Ok(uri) = std::str::from_utf8(uri)
            {
                urls.push(uri.to_owned());
            }
        }
    }
    Some(urls)
}

/// The contents of a DER element with this tag, and what follows it.
fn der(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (found, value, rest) = tlv(input)?;
    (found == tag).then_some((value, rest))
}

/// A whole DER element with this tag, its header included, and what follows.
fn element(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (_, rest) = der(input, tag)?;
    Some((&input[..input.len() - rest.len()], rest))
}

/// One DER element: its tag, its contents and what follows it.
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    // Tags above 30 take more bytes; certificates don't use them where read here.
    if tag & 0x1f == 0x1f {
        return None;
    }
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let len = rest[..count]
            .iter()
            .fold(0usize, |len, &b| (len << 8) | usize::from(b));
        (len, &rest[count..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Ca;

    #[test]
    fn ca_issuers_addresses_are_read_from_a_certificate() {
        let ca = Ca::new("XSpace test");
        let url = "http://127.0.0.1:8080/intermediate.der";
        let (with, _) = ca.server(Some(url));
        assert_eq!(ca_issuers(&with), vec![url.to_string()]);
        let (without, _) = ca.server(None);
        assert!(ca_issuers(&without).is_empty());
        assert!(ca_issuers(&ca.intermediate()).is_empty());
    }

    #[test]
    fn a_damaged_certificate_has_no_addresses_or_names() {
        let ca = Ca::new("XSpace test");
        let (cert, _) = ca.server(Some("http://127.0.0.1/i.der"));
        for len in 0..cert.len() {
            assert!(ca_issuers(&cert[..len]).is_empty(), "cut at {len}");
            assert!(names(&cert[..len]).is_none(), "cut at {len}");
        }
        assert!(ca_issuers(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]).is_empty());
        assert!(ca_issuers(b"not a certificate").is_empty());
    }

    #[test]
    fn a_certificates_issuer_is_its_issuers_subject() {
        let ca = Ca::new("XSpace test");
        let (leaf, _) = ca.server(None);
        let intermediate = ca.intermediate();
        let root = ca.root();
        let (leaf_issuer, leaf_subject) = names(&leaf).unwrap();
        let (inter_issuer, inter_subject) = names(&intermediate).unwrap();
        let (root_issuer, root_subject) = names(&root).unwrap();
        assert_eq!(leaf_issuer, inter_subject);
        assert_eq!(inter_issuer, root_subject);
        assert_eq!(root_issuer, root_subject);
        assert_ne!(leaf_subject, inter_subject);
    }

    #[tokio::test]
    async fn only_plain_http_addresses_are_fetched() {
        assert!(is_http("http://r11.i.lencr.org/"));
        assert!(is_http("HTTP://R11.I.LENCR.ORG/"));
        assert!(!is_http("https://r11.i.lencr.org/"));
        assert!(!is_http("ldap://example.org/"));
        assert!(!is_http("http:/"));
        for url in [
            "https://127.0.0.1/a",
            "http://127.0.0.1/a b",
            "http://127.0.0.1/a\r\nHost: x",
            "http://user@127.0.0.1/a",
            "http:///a",
            "http://127.0.0.1:port/a",
        ] {
            let err = get(url).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{url}");
        }
    }
}
