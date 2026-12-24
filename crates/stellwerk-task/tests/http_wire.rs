//! N2-00g3a: The server is real, but local: TLS is not involved in these tests, but the test is verified.
//!
//! The server is real, but local: TLS is not involved in these tests, but the test is verified.
//! Rule to be open HTTP outside loopback is rejected until connection.
//! Separate checks for "no body length" and "chunked" — refusals, not empty body.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use stellwerk_task::m5::http_wire::BaseUrl;

/// End-to-end acceptance is passed through the ceiling: the exchange that did not occur must fail the test, not hold the flow until the timeout of the run.
/// Do not hold the flow until the timeout of the run. `accept` Do not keep the flow until the timeout of the run.
fn accept_within(listener: &TcpListener) -> std::net::TcpStream {
    listener
        .set_nonblocking(true)
        .expect("non-blocking listener");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "no data exchange started after 5 seconds"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(why) => panic!("Connection: {why}"),
        }
    }
}

/// The server delivers exactly the bytes it was given: otherwise, the "no content-length" check would fail.
/// The answer checks for the presence of the request it contains.
fn serve_raw(response: String) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Local port.");
    let port = listener.local_addr().expect("Address.").port();
    let worker = std::thread::spawn(move || {
        let mut stream = accept_within(&listener);
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk).expect("Request read.");
        request.extend_from_slice(&chunk[..read]);
        stream
            .write_all(response.as_bytes())
            .expect("Response recorded.");
        stream.flush().expect("Response sent.");
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://127.0.0.1:{port}/v1"), worker)
}

/// P. 1: The address is fully parsed — the default port for the scheme and path prefix, without which the request would go to the root of the service.
/// P. 2: Open HTTP outside the loopback is denied until the connection is established, and the reason is called.
#[test]
fn the_base_url_yields_authority_and_path_with_the_prefix() {
    let base = BaseUrl::parse("https://api.example.ru/v1/").expect("address parsed");
    assert_eq!(base.authority(), "api.example.ru:443");
    assert_eq!(base.path("/chat/completions"), "/v1/chat/completions");

    let explicit = BaseUrl::parse("http://127.0.0.1:8080").expect("address parsed");
    assert_eq!(explicit.authority(), "127.0.0.1:8080");
    assert_eq!(explicit.path("/x"), "/x");
}

/// P. 3: The exchange returns the exact length as declared.
#[test]
fn plain_http_outside_loopback_is_refused() {
    let refused = BaseUrl::parse("http://api.example.ru/v1").expect_err("not loopback");
    assert!(refused.contains("loopback"), "{refused}");
    let unknown = BaseUrl::parse("ftp://api.example.ru/v1").expect_err("foreign scheme");
    assert!(unknown.contains("scheme"), "{unknown}");
}

/// The fake must return all records, otherwise the task validation doesn't check the filter runner.
#[test]
fn an_exchange_returns_the_status_and_the_declared_body() {
    let (url, worker) = serve_raw(
        "HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\n{\"a\":1}".to_owned(),
    );
    let (status, body) = BaseUrl::parse(&url)
        .expect("address parsed")
        .exchange("GET /v1 HTTP/1.1\r\nhost: x\r\n\r\n")
        .expect("The exchange was successful.");
    let request = worker.join().expect("server finished");
    assert_eq!(status, 200);
    assert_eq!(body, "{\"a\":1}");
    assert!(request.starts_with("GET /v1 HTTP/1.1\r\n"), "{request}");
}

/// P. 4: `chunked` — refusal, not chopped: to gather it without splitting into chunks would mean
/// to give the invoking party the whole answer as if it were a whole.
#[test]
fn a_chunked_response_is_refused() {
    let (url, worker) = serve_raw(
        "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n0\r\n\r\n"
            .to_owned(),
    );
    let refused = BaseUrl::parse(&url)
        .expect("address parsed")
        .exchange("GET /v1 HTTP/1.1\r\nhost: x\r\n\r\n")
        .expect_err("Chunked — refusal.");
    worker.join().expect("server finished");
    assert!(refused.contains("chunked"), "{refused}");
}

/// The answer without the body length — refusal. The silent "until the connection is closed" would return
/// an empty keep-alive and would be considered an answer.
#[test]
fn a_response_without_content_length_is_refused() {
    let (url, worker) = serve_raw("HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n{}".to_owned());
    let refused = BaseUrl::parse(&url)
        .expect("address parsed")
        .exchange("GET /v1 HTTP/1.1\r\nhost: x\r\n\r\n")
        .expect_err("No length — refusal.");
    worker.join().expect("server finished");
    assert!(refused.contains("content-length"), "{refused}");
}
