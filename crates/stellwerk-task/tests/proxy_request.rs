//! N2-00g2: Proxy request body is present, but token still submits only proxy.
//!
//! The form of the wire is checked as a whole, not individual substrings: order of headers.
//! `content-length` in bytes — part of the contract with the transport, and "about that" request
//! means the service will receive a trimmed body. Rejections are checked where they occur — before the call to the transport: a rejection after sending cannot be undone.
//! P. 1: the body and its headers reach the transport exactly in the form it is expecting them.

use stellwerk_task::m5::secrets::{ProxyRequest, SecretError, Token, TokenProxy, MAX_BODY};

const NAME: &str = "NEURALDEEP_TOKEN";
const VALUE: &str = "nd-t0ken-never-on-the-wire-twice";
const HOST: &str = "api.example.ru";
const PATH: &str = "/v1/chat/completions";

fn proxy() -> TokenProxy {
    TokenProxy::new(Token::new(NAME, VALUE).expect("name and value are set"))
}

/// Comparison: the entire line: a substring search would have skipped and the replaced.
/// P. 2: the body and its headers reach the transport exactly in the form it is expecting them.
/// `content-length`, and forgotten `host`.
#[test]
fn the_wire_carries_host_content_type_and_the_body_byte_for_byte() {
    let body = "{\"model\":\"m\",\"messages\":[{\"role\":\"user\",\"content\":\"Hello\"}]}";
    let request = ProxyRequest::new("POST", HOST, PATH, Some("application/json"), Some(body))
        .expect("correct request");
    let sent = proxy().send(request, |wire| {
        let expected = format!(
            "POST {PATH} HTTP/1.1\r\nhost: {HOST}\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nauthorization: Bearer {VALUE}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(wire, expected);
        Ok((200, "{}".to_owned()))
    });
    assert_eq!(sent.expect("proxy responds").status, 200);
}

/// P. 2: body without type — not "let the service guess", but refusal: the body would return
/// a "strange request" instead of "we didn't correctly assemble it".
#[test]
fn a_body_without_a_content_type_is_refused_before_the_transport_runs() {
    let refused =
        ProxyRequest::new("POST", HOST, PATH, None, Some("{}")).expect_err("End-to-end rejection");
    assert!(matches!(refused, SecretError::BodyWithoutContentType));
}

/// P. 3: the body is checked before transport. Otherwise, a refusal would mean "we already sent
/// a megabyte, and then we changed our minds".
#[test]
fn an_oversize_body_is_refused_before_the_transport_runs() {
    let big = "x".repeat(MAX_BODY + 1);
    let refused = ProxyRequest::new("POST", HOST, PATH, Some("application/json"), Some(&big))
        .expect_err("Over-the-top request");
    assert!(matches!(
        refused,
        SecretError::BodyTooLarge { len, max } if len == MAX_BODY + 1 && max == MAX_BODY
    ));
}

/// P. 4: the authorization header inserts a proxy — exactly once. The request does not contain
/// fields for it, so "second header" cannot come from the invoking task.
#[test]
fn the_authorization_header_appears_exactly_once() {
    let request = ProxyRequest::new("GET", HOST, "/user", None, None)
        .expect("Request without body is denied");
    let mut seen = String::new();
    proxy()
        .send(request, |wire| {
            seen.push_str(wire);
            Ok((200, "{}".to_owned()))
        })
        .expect("proxy responds");
    assert_eq!(seen.to_lowercase().matches("authorization:").count(), 1);
    assert_eq!(seen.matches(VALUE).count(), 1);
}

/// P. 5: the line in the path is an attempt to append a header, not a part of the address. A refusal
/// calls a field: "an incorrect request" without a name is fixed by reading the source code.
#[test]
fn a_control_character_in_a_request_field_is_refused_by_name() {
    let injected = ProxyRequest::new("GET", HOST, "/user\r\nx-evil: 1", None, None);
    assert!(matches!(
        injected,
        Err(SecretError::ControlByte { field: "path" })
    ));
    let host = ProxyRequest::new("GET", "api.example.ru\n", "/user", None, None);
    assert!(matches!(
        host,
        Err(SecretError::ControlByte { field: "host" })
    ));
    let relative = ProxyRequest::new("GET", HOST, "v1/chat", None, None);
    assert!(matches!(relative, Err(SecretError::PathNotAbsolute)));
}
