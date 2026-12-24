//! # Conduct: parsing the base address, TLS and reading the response
//!
//! Layer knows only bytes: it receives a ready HTTP request from `TokenProxy` and returns
//! code and body. The token is not read and not printed.
//!
//! `http` allowed only on loopback: tests should not become a way to send
//! token in plain text. The rest — `https` with certificate verification.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::sync::Arc;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

const HTTPS_PORT: u16 = 443;
const HTTP_PORT: u16 = 80;
/// Header ceiling: without it, a server that doesn't close the connection would keep reading forever, and 'no response' would become a deadlock.
/// Forever, and 'no answer' would be a hang-up.
const MAX_HEAD: usize = 64 * 1024;

/// Parsed base address: schema, host, port and path prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseUrl {
    scheme: Scheme,
    host: String,
    port: u16,
    prefix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Https,
    LoopbackHttp,
}

impl BaseUrl {
    /// Schemes except `http`/`https` — refusal: 'unknown schema', guessed as `https`,
    /// would send the request to the wrong place.
    pub fn parse(base_url: &str) -> Result<Self, String> {
        let (scheme, rest) = base_url
            .split_once("://")
            .ok_or_else(|| "base url has no scheme".to_owned())?;
        let (scheme, default_port) = match scheme {
            "https" => (Scheme::Https, HTTPS_PORT),
            "http" => (Scheme::LoopbackHttp, HTTP_PORT),
            other => return Err(format!("unsupported scheme `{other}`")),
        };
        let (authority, prefix) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (
                host,
                port.parse()
                    .map_err(|_| "port in base url is not a number".to_owned())?,
            ),
            None => (authority, default_port),
        };
        if host.trim().is_empty() {
            return Err("base url names no host".to_owned());
        }
        if scheme == Scheme::LoopbackHttp && !is_loopback(host) {
            return Err(
                "plain http is allowed only on loopback: the token would travel unencrypted"
                    .to_owned(),
            );
        }
        Ok(Self {
            scheme,
            host: host.to_owned(),
            port,
            prefix: prefix.trim_end_matches('/').to_owned(),
        })
    }

    /// Header value `host`: port is required because it needs to be parsed from the address
    /// service doesn't need it, but divergence from `connect` would be silent.
    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Request path: prefix from the base address plus the method suffix.
    pub fn path(&self, tail: &str) -> String {
        format!("{}{tail}", self.prefix)
    }

    /// One exchange: record the entire target, then read exactly until the end of the body by `content-length`.
    /// `read_to_end` It would depend on the closing of the connection, and the service is entitled to keep it open.
    pub fn exchange(&self, wire: &str) -> Result<(u16, String), String> {
        let stream = TcpStream::connect((self.host.as_str(), self.port))
            .map_err(|why| format!("connect: {why}"))?;
        match self.scheme {
            Scheme::LoopbackHttp => round_trip(stream, wire),
            Scheme::Https => {
                let name = ServerName::try_from(self.host.clone())
                    .map_err(|why| format!("server name: {why}"))?;
                let mut roots = RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                let config = ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let connection = ClientConnection::new(Arc::new(config), name)
                    .map_err(|why| format!("tls: {why}"))?;
                round_trip(StreamOwned::new(connection, stream), wire)
            }
        }
    }
}

fn round_trip<S: Read + Write>(mut stream: S, wire: &str) -> Result<(u16, String), String> {
    stream
        .write_all(wire.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|why| format!("send: {why}"))?;
    let mut raw: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|why| format!("receive: {why}"))?;
        if read == 0 {
            return Err("service closed the connection before the body was complete".to_owned());
        }
        raw.extend_from_slice(&chunk[..read]);
        match find_head(&raw) {
            Some(head) => {
                if chunked(&raw[..head]) {
                    return Err("chunked response is not supported".to_owned());
                }
                let length = content_length(&raw[..head])
                    .ok_or_else(|| "response carries no content-length".to_owned())?;
                if raw.len() >= head + length {
                    let status = status(&raw[..head])?;
                    let body = String::from_utf8_lossy(&raw[head..head + length]).into_owned();
                    return Ok((status, body));
                }
            }
            None if raw.len() > MAX_HEAD => {
                return Err("response headers exceed the limit".to_owned());
            }
            None => {}
        }
    }
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}

/// End of headers: empty line. It returns the position of the first byte of the body.
fn find_head(raw: &[u8]) -> Option<usize> {
    raw.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|at| at + 4)
}

fn head_line<'a>(head: &'a [u8], prefix: &str) -> Option<&'a str> {
    std::str::from_utf8(head).ok()?.lines().find_map(|line| {
        line.to_ascii_lowercase()
            .strip_prefix(prefix)
            .map(|_| line[prefix.len()..].trim())
    })
}

fn content_length(head: &[u8]) -> Option<usize> {
    head_line(head, "content-length:")?.parse().ok()
}

fn chunked(head: &[u8]) -> bool {
    head_line(head, "transfer-encoding:")
        .map(|value| value.eq_ignore_ascii_case("chunked"))
        .unwrap_or(false)
}

fn status(head: &[u8]) -> Result<u16, String> {
    std::str::from_utf8(head)
        .ok()
        .and_then(|text| text.lines().next())
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| "response carries no status line".to_owned())
}
