use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use stellwerk_store::SqliteStore;

use crate::approval::{self, Decision};

const MAX_HEADER: usize = 8 * 1024;
const MAX_BODY: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

pub fn sign_body(token: &[u8], body: &[u8]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token);
    hex(ring::hmac::sign(&key, body).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_digit(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|digit| digit as u8)
}

fn hex_decode(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, pair) in text.as_bytes().chunks(2).enumerate() {
        out[index] = hex_digit(pair[0])? * 16 + hex_digit(pair[1])?;
    }
    Some(out)
}

pub fn signature_ok(token: &[u8], provided: &str, body: &[u8]) -> bool {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token);
    hex_decode(provided).is_some_and(|tag| ring::hmac::verify(&key, body, &tag).is_ok())
}

#[derive(Deserialize)]
struct Wire {
    request: String,
    decision: DecisionWire,
}

#[derive(Deserialize)]
enum DecisionWire {
    #[serde(rename = "allow")]
    Allow,
    #[serde(rename = "deny")]
    Deny,
}

fn parse_wire(body: &[u8]) -> Result<(String, Decision), serde_json::Error> {
    let wire: Wire = serde_json::from_slice(body)?;
    let decision = match wire.decision {
        DecisionWire::Allow => Decision::Allow,
        DecisionWire::Deny => Decision::Deny,
    };
    Ok((wire.request, decision))
}

fn find_boundary(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn read_request(stream: &mut TcpStream) -> io::Result<(String, String, Option<String>, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        if find_boundary(&buf).is_some() {
            break;
        }
        if buf.len() > MAX_HEADER {
            return Err(io::Error::new(ErrorKind::InvalidData, "header too large"));
        }
        let mut chunk = [0u8; 512];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed",
            ));
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    // The header is only the bytes before the boundary; the body starts after it.
    let idx = find_boundary(&buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad head"))?;
    let mut body: Vec<u8> = buf[idx + 4..].to_vec();
    let text = String::from_utf8_lossy(&buf[..idx]).into_owned();
    let mut lines = text.split("\r\n");
    let request_line = match lines.next() {
        Some(line) => line,
        None => return Err(io::Error::new(io::ErrorKind::InvalidData, "empty request")),
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut signature = None;
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "x-stellwerk-signature" => signature = Some(value.trim().to_owned()),
                "content-length" => {
                    content_length = value
                        .trim()
                        .parse()
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad length"))?
                }
                _ => {}
            }
        }
    }
    if content_length > MAX_BODY {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
    }
    // Fill only until Content-Length is satisfied; truncate to it.
    let mut chunk = [0u8; 512];
    while body.len() < content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed",
            ));
        }
        let take = read.min(content_length - body.len());
        body.extend_from_slice(&chunk[..take]);
    }
    body.truncate(content_length);
    Ok((method, path, signature, body))
}

fn respond(stream: &mut TcpStream, code: u16, body: &str) -> io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

fn process(
    mut stream: TcpStream,
    store: &SqliteStore,
    inbox: &Path,
    token: &[u8],
) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let (method, path, signature, body) = read_request(&mut stream)?;
    if method != "POST" {
        return respond(&mut stream, 405, "{\"error\":\"method_not_allowed\"}");
    }
    if path != "/approve" {
        return respond(&mut stream, 404, "{\"error\":\"not_found\"}");
    }
    // A missing or wrong HMAC is an auth failure: never treated as allowed.
    let valid = match &signature {
        Some(value) => signature_ok(token, value, &body),
        None => false,
    };
    if !valid {
        return respond(&mut stream, 401, "{\"error\":\"unauthorized\"}");
    }
    let (request_hash, decision) = match parse_wire(&body) {
        Ok(parsed) => parsed,
        Err(_) => return respond(&mut stream, 400, "{\"error\":\"bad_request\"}"),
    };
    let outcome = tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(async { approval::resolve(store, inbox, &request_hash, decision).await });
    let (code, payload) = match outcome {
        Ok(_) => (200, "{\"status\":\"ok\"}"),
        Err(approval::ResolveError::AlreadyResolved { .. })
        | Err(approval::ResolveError::NotFound(_)) => (409, "{\"error\":\"conflict\"}"),
        Err(approval::ResolveError::NotAwaiting(_))
        | Err(approval::ResolveError::InvalidRequest(_)) => (400, "{\"error\":\"bad_request\"}"),
        Err(_) => (500, "{\"error\":\"internal\"}"),
    };
    respond(&mut stream, code, payload)
}

pub fn bind() -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", 0))
}

pub fn serve(
    listener: TcpListener,
    store: Arc<SqliteStore>,
    inbox: PathBuf,
    token: Vec<u8>,
    max_requests: u32,
) -> io::Result<()> {
    for _ in 0..max_requests {
        let (stream, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        process(stream, &store, &inbox, &token)?;
    }
    Ok(())
}
