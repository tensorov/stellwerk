use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

pub const MAX_BODY: usize = 1024 * 1024;
pub const MAX_LINE: usize = 8192;
pub const MAX_HEADER_COUNT: usize = 64;
pub const MAX_HEADER_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            body: Vec::new(),
        }
    }

    pub fn json(status: u16, value: &impl serde::Serialize) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
        let mut response = Self {
            status,
            headers: BTreeMap::new(),
            body,
        };
        response.set_header("content-type", "application/json; charset=utf-8");
        response
    }

    pub fn text(status: u16, content_type: &str, body: String) -> Self {
        let mut response = Self {
            status,
            headers: BTreeMap::new(),
            body: body.into_bytes(),
        };
        response.set_header("content-type", content_type);
        response
    }

    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        let mut response = Self {
            status,
            headers: BTreeMap::new(),
            body,
        };
        response.set_header("content-type", content_type);
        response
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers
            .insert(name.to_ascii_lowercase(), value.to_owned());
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.set_header(name, value);
        self
    }

    pub fn write_to(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        let mut has_content_type = false;
        for (name, value) in &self.headers {
            if name.eq_ignore_ascii_case("content-length")
                || name.eq_ignore_ascii_case("connection")
                || name.eq_ignore_ascii_case("transfer-encoding")
            {
                continue;
            }
            if name.eq_ignore_ascii_case("content-type") {
                has_content_type = true;
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        if !has_content_type && !self.body.is_empty() {
            head.push_str("Content-Type: application/octet-stream\r\n");
        }
        if !self.headers.contains_key("cache-control") {
            head.push_str("Cache-Control: no-store\r\n");
        }
        if !self.headers.contains_key("x-content-type-options") {
            head.push_str("X-Content-Type-Options: nosniff\r\n");
        }
        head.push_str(&format!("Content-Length: {}\r\n", self.body.len()));
        head.push_str("Connection: close\r\n\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

#[derive(Debug, Clone)]
pub struct HttpError {
    pub status: u16,
    pub code: &'static str,
    pub detail: String,
}

impl HttpError {
    pub fn new(status: u16, code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            code,
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(400, "bad_request", detail)
    }
}

pub fn read_request(reader: &mut BufReader<TcpStream>) -> Result<Option<Request>, HttpError> {
    let mut line = Vec::new();
    let read = read_line(reader, &mut line, MAX_LINE)?;
    if read == 0 {
        return Ok(None);
    }
    let request_line = std::str::from_utf8(&line)
        .map_err(|_| HttpError::bad_request("request line is not UTF-8"))?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .ok_or_else(|| HttpError::bad_request("missing method"))?;
    let target = parts
        .next()
        .ok_or_else(|| HttpError::bad_request("missing target"))?;
    let version = parts
        .next()
        .ok_or_else(|| HttpError::bad_request("missing HTTP version"))?;
    if parts.next().is_some() {
        return Err(HttpError::bad_request("malformed request line"));
    }
    if !valid_token(method) {
        return Err(HttpError::bad_request("invalid method"));
    }
    if version != "HTTP/1.1" {
        return Err(HttpError::new(
            505,
            "http_version_not_supported",
            "only HTTP/1.1 is supported",
        ));
    }
    if !target.starts_with('/') {
        return Err(HttpError::bad_request(
            "request target must be an origin-form path",
        ));
    }
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    let path = percent_decode(raw_path, false)?;
    let query = match raw_query {
        Some(raw) if !raw.is_empty() => parse_query(raw)?,
        _ => Vec::new(),
    };

    let mut headers = BTreeMap::new();
    let mut header_bytes = 0usize;
    let mut header_count = 0usize;
    loop {
        line.clear();
        let read = read_line(reader, &mut line, MAX_LINE)?;
        if read == 0 {
            return Err(HttpError::bad_request("unexpected end of headers"));
        }
        header_bytes = header_bytes.saturating_add(read);
        if header_bytes > MAX_HEADER_BYTES {
            return Err(HttpError::new(
                431,
                "headers_too_large",
                "request headers exceed the configured limit",
            ));
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| HttpError::bad_request("header is not UTF-8"))?
            .trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return Err(HttpError::new(
                431,
                "headers_too_large",
                "too many request headers",
            ));
        }
        let (name, value) = text
            .split_once(':')
            .ok_or_else(|| HttpError::bad_request("malformed header"))?;
        if !valid_token(name) {
            return Err(HttpError::bad_request("invalid header name"));
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        if value
            .bytes()
            .any(|byte| byte < 0x20 && byte != b'\t' || byte == 0x7f)
        {
            return Err(HttpError::bad_request(
                "invalid control character in header",
            ));
        }
        if headers.contains_key(&name) {
            if name == "host" || name == "content-length" || name == "transfer-encoding" {
                return Err(HttpError::bad_request(format!("duplicate {name} header")));
            }
            let existing = headers.get(&name).cloned().unwrap_or_default();
            headers.insert(name, format!("{existing}, {value}"));
        } else {
            headers.insert(name, value.to_owned());
        }
    }

    if !headers.contains_key("host") {
        return Err(HttpError::bad_request("HTTP/1.1 requires Host"));
    }
    if headers.contains_key("transfer-encoding") {
        return Err(HttpError::new(
            501,
            "transfer_encoding_not_supported",
            "Transfer-Encoding is not supported; send Content-Length",
        ));
    }
    let content_length = match headers.get("content-length") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| HttpError::bad_request("invalid Content-Length"))?,
        None => 0,
    };
    if content_length > MAX_BODY {
        return Err(HttpError::new(
            413,
            "payload_too_large",
            "request body exceeds the configured limit",
        ));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        std::io::Read::read_exact(reader, &mut body)
            .map_err(|_| HttpError::bad_request("request body is truncated"))?;
    }

    Ok(Some(Request {
        method: method.to_owned(),
        target: target.to_owned(),
        path,
        query,
        headers,
        body,
    }))
}

fn read_line(
    reader: &mut BufReader<TcpStream>,
    line: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, HttpError> {
    let mut total = 0usize;
    loop {
        let available = reader
            .fill_buf()
            .map_err(|error| HttpError::bad_request(format!("read request: {error}")))?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(take) > limit + 2 {
            return Err(HttpError::new(
                431,
                "headers_too_large",
                "request line or header exceeds the configured limit",
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn parse_query(raw: &str) -> Result<Vec<(String, String)>, HttpError> {
    let mut query = Vec::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        query.push((percent_decode(key, true)?, percent_decode(value, true)?));
    }
    Ok(query)
}

fn percent_decode(raw: &str, plus_as_space: bool) -> Result<String, HttpError> {
    let bytes = raw.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err(HttpError::bad_request("invalid percent encoding"));
                }
                let high = hex(bytes[index + 1])
                    .ok_or_else(|| HttpError::bad_request("invalid percent encoding"))?;
                let low = hex(bytes[index + 2])
                    .ok_or_else(|| HttpError::bad_request("invalid percent encoding"))?;
                output.push((high << 4) | low);
                index += 3;
            }
            b'+' if plus_as_space => {
                output.push(b' ');
                index += 1;
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(output).map_err(|_| HttpError::bad_request("path or query is not UTF-8"))
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Response",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        (client, server)
    }

    fn parse(raw: &[u8]) -> Result<Option<Request>, HttpError> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut writer = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        writer.write_all(raw).expect("write");
        writer
            .shutdown(std::net::Shutdown::Write)
            .expect("shutdown");
        let mut reader = BufReader::new(server);
        read_request(&mut reader)
    }

    #[test]
    fn response_write_enforces_framing_and_default_headers() {
        let (mut client, mut server) = socket_pair();
        let mut response = Response::text(201, "text/plain", "hello".to_owned());
        response
            .headers
            .insert("Content-Length".to_owned(), "999".to_owned());
        response
            .headers
            .insert("Connection".to_owned(), "keep-alive".to_owned());
        response
            .headers
            .insert("Transfer-Encoding".to_owned(), "chunked".to_owned());
        response.set_header("Cache-Control", "private");
        response.set_header("X-Content-Type-Options", "nosniff");
        response.write_to(&mut server).expect("write");
        drop(server);
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).expect("read");
        let text = String::from_utf8(raw).expect("utf8");
        assert!(text.starts_with("HTTP/1.1 201 Created\r\n"), "{text}");
        assert!(text.contains("content-type: text/plain\r\n"), "{text}");
        assert!(text.contains("Content-Length: 5\r\n"), "{text}");
        assert!(!text.contains("999"), "{text}");
        assert!(!text.contains("keep-alive"), "{text}");
        assert!(!text.contains("chunked"), "{text}");
        assert_eq!(text.matches("cache-control:").count(), 1, "{text}");
        assert_eq!(text.matches("x-content-type-options:").count(), 1, "{text}");
        assert!(text.ends_with("\r\n\r\nhello"), "{text}");

        let (mut client, mut server) = socket_pair();
        Response::empty(204).write_to(&mut server).expect("write");
        drop(server);
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).expect("read");
        let text = String::from_utf8(raw).expect("utf8");
        assert!(text.starts_with("HTTP/1.1 204 No Content\r\n"), "{text}");
        assert!(
            !text.to_ascii_lowercase().contains("content-type:"),
            "{text}"
        );
        assert!(text.contains("Cache-Control: no-store\r\n"), "{text}");
        assert!(
            text.contains("X-Content-Type-Options: nosniff\r\n"),
            "{text}"
        );

        let (mut client, mut server) = socket_pair();
        let mut response = Response::empty(200);
        response.body = b"raw".to_vec();
        response.write_to(&mut server).expect("write");
        drop(server);
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).expect("read");
        let text = String::from_utf8(raw).expect("utf8");
        assert!(
            text.contains("Content-Type: application/octet-stream\r\n"),
            "{text}"
        );
    }

    #[test]
    fn status_reason_covers_every_defined_status() {
        let cases = [
            (200, "OK"),
            (201, "Created"),
            (202, "Accepted"),
            (204, "No Content"),
            (304, "Not Modified"),
            (400, "Bad Request"),
            (401, "Unauthorized"),
            (403, "Forbidden"),
            (404, "Not Found"),
            (405, "Method Not Allowed"),
            (409, "Conflict"),
            (410, "Gone"),
            (412, "Precondition Failed"),
            (413, "Payload Too Large"),
            (415, "Unsupported Media Type"),
            (422, "Unprocessable Entity"),
            (428, "Precondition Required"),
            (429, "Too Many Requests"),
            (431, "Request Header Fields Too Large"),
            (500, "Internal Server Error"),
            (501, "Not Implemented"),
            (503, "Service Unavailable"),
            (505, "HTTP Version Not Supported"),
            (418, "Response"),
        ];
        for (status, expected) in cases {
            assert_eq!(reason(status), expected, "status {status}");
        }
    }

    #[test]
    fn token_and_percent_decoding_cover_boundaries() {
        assert!(valid_token("GET"));
        assert!(valid_token("Az09!#$%&'*+-.^_`|~"));
        assert!(!valid_token(""));
        assert!(!valid_token("bad token"));
        assert!(!valid_token("bad@token"));
        assert!(!valid_token("bad/token"));

        assert_eq!(percent_decode("a%20b", false).expect("decode"), "a b");
        assert_eq!(percent_decode("a+b", false).expect("decode"), "a+b");
        assert_eq!(percent_decode("a+b", true).expect("decode"), "a b");
        assert_eq!(
            percent_decode("x%30%39%61%62%63%64%65%66%41%42%43%44%45%46", true).expect("decode"),
            "x09abcdefABCDEF"
        );
        assert_eq!(percent_decode("%C3%A9", false).expect("decode"), "é");
        assert_eq!(percent_decode("%7F", false).expect("decode"), "\u{7f}");
        assert!(percent_decode("%", false).is_err());
        assert!(percent_decode("%4", false).is_err());
        assert!(percent_decode("%GG", false).is_err());
        assert!(percent_decode("%80", false).is_err());

        assert_eq!(hex(b'0'), Some(0));
        assert_eq!(hex(b'9'), Some(9));
        assert_eq!(hex(b'a'), Some(10));
        assert_eq!(hex(b'f'), Some(15));
        assert_eq!(hex(b'A'), Some(10));
        assert_eq!(hex(b'F'), Some(15));
        assert_eq!(hex(b'g'), None);
        assert_eq!(hex(b'G'), None);
        assert_eq!(hex(b'/'), None);
    }

    #[test]
    fn request_parser_handles_queries_limits_and_malformed_input() {
        let request =
            parse(b"GET /a%2Fb?x=1+2&empty=&flag&pct=%41 HTTP/1.1\r\nHost: example\r\n\r\n")
                .expect("parse")
                .expect("request");
        assert_eq!(request.path, "/a/b");
        assert_eq!(
            request.query,
            vec![
                ("x".to_owned(), "1 2".to_owned()),
                ("empty".to_owned(), String::new()),
                ("flag".to_owned(), String::new()),
                ("pct".to_owned(), "A".to_owned()),
            ]
        );
        let empty_query = parse(b"GET /v1/meta? HTTP/1.1\r\nHost: example\r\n\r\n")
            .expect("parse")
            .expect("request");
        assert!(empty_query.query.is_empty());
        let exact_body = vec![b'x'; MAX_BODY];
        let exact_header =
            format!("GET / HTTP/1.1\r\nHost: example\r\nContent-Length: {MAX_BODY}\r\n\r\n");
        let mut exact = exact_header.into_bytes();
        exact.extend_from_slice(&exact_body);
        assert_eq!(
            parse(&exact)
                .expect("exact body size is accepted")
                .expect("request")
                .body
                .len(),
            MAX_BODY
        );
        let over = format!(
            "GET / HTTP/1.1\r\nHost: example\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        assert_eq!(
            parse(over.as_bytes()).expect_err("oversized body").status,
            413
        );
        let custom =
            parse(b"GET /v1/meta HTTP/1.1\r\nHost: example\r\nX-Test: one\r\nX-Test: two\r\n\r\n")
                .expect("parse")
                .expect("request");
        assert_eq!(
            custom.headers.get("x-test").map(String::as_str),
            Some("one, two")
        );

        for raw in [
            b"GET / HTTP/1.1\r\nHost: one\r\nHost: two\r\n\r\n".as_slice(),
            b"GET / HTTP/1.1\r\nHost: example\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: example\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n",
        ] {
            assert_eq!(parse(raw).expect_err("duplicate framing header").status, 400);
        }
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nX-Tab:\tstill-ok\r\n\r\n")
                .expect("tab")
                .expect("request")
                .headers
                .get("x-tab")
                .map(String::as_str),
            Some("still-ok")
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nX-Del: a\x7fb\r\n\r\n")
                .expect_err("del")
                .status,
            400
        );
        assert_eq!(
            parse(b"GET /?a%20b=1 HTTP/1.1\r\nHost: example\r\nContent-Length: 0\r\n\r\n")
                .expect("zero body")
                .expect("request")
                .query,
            vec![("a b".to_owned(), "1".to_owned())]
        );
        assert_eq!(
            parse(b"GET / HTTP/1.0\r\nHost: example\r\n\r\n")
                .expect_err("version")
                .status,
            505
        );
        assert_eq!(
            parse(b"GET relative HTTP/1.1\r\nHost: example\r\n\r\n")
                .expect_err("origin")
                .status,
            400
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: one\r\nHost: two\r\n\r\n")
                .expect_err("duplicate host")
                .status,
            400
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nContent-Length: one\r\n\r\n")
                .expect_err("content length")
                .status,
            400
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nX-Bad: a\x01b\r\n\r\n")
                .expect_err("control")
                .status,
            400
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nContent-Length: 1048577\r\n\r\n")
                .expect_err("too large")
                .status,
            413
        );
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: example\r\nContent-Length: 1048576\r\n\r\n")
                .expect_err("truncated")
                .status,
            400
        );

        let mut exactly_headers = b"GET / HTTP/1.1\r\nHost: example\r\n".to_vec();
        for index in 0..63 {
            exactly_headers.extend_from_slice(format!("X-{index}: value\r\n").as_bytes());
        }
        exactly_headers.extend_from_slice(b"\r\n");
        assert!(parse(&exactly_headers)
            .expect("64 headers allowed")
            .is_some());
        let mut too_many = b"GET / HTTP/1.1\r\nHost: example\r\n".to_vec();
        for index in 0..64 {
            too_many.extend_from_slice(format!("X-{index}: value\r\n").as_bytes());
        }
        too_many.extend_from_slice(b"\r\n");
        assert_eq!(parse(&too_many).expect_err("65 headers").status, 431);

        let build_at_limit = |extra: usize| {
            let mut raw = b"GET / HTTP/1.1\r\nHost: example\r\n".to_vec();
            let mut total = b"Host: example\r\n".len();
            for index in 0..5 {
                let name = format!("X-Limit-{index}: ");
                let target = if index < 4 {
                    6500
                } else {
                    MAX_HEADER_BYTES - 2 - total + extra
                };
                let value_len = target - name.len() - 2;
                raw.extend_from_slice(name.as_bytes());
                raw.extend(std::iter::repeat_n(b'a', value_len));
                raw.extend_from_slice(b"\r\n");
                total += target;
            }
            raw.extend_from_slice(b"\r\n");
            raw
        };
        let exact_bytes = build_at_limit(0);
        assert!(parse(&exact_bytes).expect("exact header bytes").is_some());
        let over_bytes = build_at_limit(1);
        assert_eq!(
            parse(&over_bytes).expect_err("over header bytes").status,
            431
        );

        let mut exact_line = vec![b'G'; (MAX_LINE + 2) - 1];
        exact_line.push(b'\n');
        let result = parse(&exact_line);
        assert_eq!(result.expect_err("missing target").status, 400);
        let mut too_long = vec![b'G'; MAX_LINE + 2];
        too_long.push(b'\n');
        assert_eq!(parse(&too_long).expect_err("long line").status, 431);
    }
}
