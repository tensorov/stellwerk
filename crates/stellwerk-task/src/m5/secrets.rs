//! # The secret lives in the proxy: the agent process has no path to the token
//!
//! The agent is code that writes models, and the model is suggested. Therefore, the secret is in the reachable area
//! the agent's reachability equals the publication of the secret, and 'we do not transmit it' is not the argument
//! is: sufficient with one path, which no one has enumerated.
//!
//! Therefore, the check here is not «we did not pass», but enumeration and rejection for each subpoint:
//! The environment is built from a white list, command arguments are checked for value, configuration
//! the proxy lies outside the sandbox, and the proxy itself returns the response body — without an authorization header and
//! without the token value, just as on success, as on failure.

use std::fmt;
use std::fs;
use std::iter::once;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Replacement for the value. The "here was" is visible in the output, and it is indistinguishable from the secret.
pub const REDACTED: &str = "<redacted>";

/// Refusal at the secret boundary. Options do not merge: "name is empty", "repetition in the white list"
/// "token in environment", "token in arguments", "configuration in sandbox" and "file not
/// read" behave differently, and silent merging would turn "no data" into
/// refusal (law 6).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SecretError {
    /// Token field is empty. An empty string is "set, empty," not "not set," and
    /// it cannot be substituted further: an empty value is completely washed out of the diagnosis, and
    /// it would return back from there with the word "empty."
    #[error("token {field} is blank: an empty value is a value, and absence is not one")]
    BlankToken { field: &'static str },
    /// Name is repeated in the white list: two claims about the same name, and "took the last one,"
    /// erasing the difference between them silently.
    #[error("`{name}` is listed twice in the agent allowlist: two claims, one name")]
    RepeatedName { name: String },
    /// The token would reach the agent's environment — by name or by value.
    #[error("`{name}` would hand the external token to the agent: refused before launch")]
    TokenInEnvironment { name: String },
    /// Token in command arguments: the list of processes of the machine is read by any user.
    #[error("argument {at} carries the external token: the process list is public")]
    TokenInArguments { at: usize },
    /// Proxy configuration is located in the zone visible to the agent — that is, it is a sandbox file.
    #[error("proxy configuration `{path}` sits inside `{root}`: it must stay outside the sandbox")]
    ConfigInsideSandbox { root: PathBuf, path: PathBuf },
    /// File not read. Separate case: "no file" and "no rights" — different incidents, and
    /// «empty» was neither a thing nor another.
    #[error("proxy configuration `{path}` was not read: {why}")]
    Unreadable { path: PathBuf, why: String },
    /// The request field is empty. The name of the field in the refusal: «invalid request» without it is fixed by reading the source, not the message.
    /// source, not the message.
    #[error("request field `{field}` is blank: an empty value is not an address")]
    EmptyRequestField { field: &'static str },
    /// Translation of a line in a method, host, path, or type - this is an attempt to append a header.
    /// Check BEFORE wire assembly: after `authorization` The appended header would be accepted
    /// by the service as part of the request, and the refusal would be late.
    #[error("request field `{field}` carries a line break: a header would be injected")]
    ControlByte { field: &'static str },
    /// Relative path: no leading `/` The request is read as an absolute form of proxy, and
    /// The service would get a foreign address in the request line.
    #[error("request path is not absolute: it must start with `/`")]
    PathNotAbsolute,
    /// Body without type: the service would parse it by guesswork, and "unknown request" is indistinguishable from
    /// "we assembled it incorrectly."
    #[error("request carries a body without a content type: the service would have to guess")]
    BodyWithoutContentType,
    /// Type without body: a claim about non-existent data. It's a separate case because it's
    /// an error in request assembly, not "empty body."
    #[error("request names a content type but carries no body")]
    ContentTypeWithoutBody,
    /// Body exceeding the ceiling. Size and ceiling in refusal: "too large" without a number does not give
    /// understand how much.
    #[error("request body is {len} bytes, over the {max}-byte limit")]
    BodyTooLarge { len: usize, max: usize },
}

/// Token. `Debug` written by hand and prints the length, not the value: `derive(Debug)` would be
/// token in any rejection message, and this is exactly the channel that is prohibited. `Display` no
/// completely and public access to the value as well: the value exits outward through the only
/// By proxy substitution in the header, which is not returned outward.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    name: String,
    value: String,
}

impl Token {
    /// Name and value are required: an empty name has nothing to rely on for a refusal, and a
    /// value - this is 'specified, empty', and would be read as a real token.
    pub fn new(name: &str, value: &str) -> Result<Self, SecretError> {
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() {
            return Err(SecretError::BlankToken { field: "name" });
        }
        if value.is_empty() {
            return Err(SecretError::BlankToken { field: "value" });
        }
        Ok(Self {
            name: name.to_owned(),
            value: value.to_owned(),
        })
    }

    /// Is there a value in the text. Check by VALUE, not by name: the token name in
    /// the argument or in the request body is not a secret, and a refusal based on it would be false.
    fn has_value(&self, text: &str) -> bool {
        text.contains(&self.value)
    }

    /// Flush. First, the header name together with the remainder of the line — to the end, not to the value:
    /// echo header remains an echo and then, when the token is erased, "here was the header"
    /// "Authorization" is still parsed as a header in another parser. Then itself
    /// value — in the remainder: a token without a header is already a leak, and the order of passes
    /// Significant, because the second one goes by what the first did not find.
    fn redact(&self, text: &str) -> String {
        let by_header: Vec<String> = text
            .split('\n')
            .map(
                |line| match line.to_ascii_lowercase().find("authorization") {
                    // Byte shifts coincide: `to_ascii_lowercase` changes byte by byte and length
                    // does not touch, therefore `at` lowercased string is acceptable and for the original.
                    Some(at) => format!("{}{REDACTED}", &line[..at]),
                    None => line.to_owned(),
                },
            )
            .collect();
        by_header.join("\n").replace(&self.value, REDACTED)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.value.chars().count();
        write!(f, "Token({}, {len} chars)", self.name)
    }
}

/// Agent's built environment: issued variables and - SEPARATELY - those that are not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEnv {
    granted: Vec<(String, String)>,
    /// Names that are not present neither on the host nor in the issuance. List, not a counter: "not configured"]}</think>
    /// The handling of "three items" and "misconfigured" differs.
    pub absent: Vec<String>,
}

impl AgentEnv {
    /// White list assembly, not from the host environment: "everything except prohibited" — this
    /// is a list of prohibitions, and the list of prohibitions moves into a variable added later.
    pub fn assemble(
        allowlist: &[&str],
        host: &[(String, String)],
        token: &Token,
    ) -> Result<Self, SecretError> {
        let mut granted: Vec<(String, String)> = Vec::new();
        let mut absent: Vec<String> = Vec::new();
        for name in allowlist {
            let claimed = granted.iter().any(|(n, _)| n.as_str() == *name)
                || absent.iter().any(|n| n.as_str() == *name);
            if claimed {
                return Err(SecretError::RepeatedName {
                    name: (*name).to_owned(),
                });
            }
            match host.iter().find(|(n, _)| n.as_str() == *name) {
                Some((given, value)) => {
                    // Denial by name and value: the white list checks names, while the secret
                    // is checked in substance — renaming it does not de-identify it.
                    if given == &token.name || token.has_value(value) {
                        return Err(SecretError::TokenInEnvironment {
                            name: (*name).to_owned(),
                        });
                    }
                    granted.push(((*name).to_owned(), value.clone()));
                }
                // Absence is its own state, not an empty default value: `NAME=`
                // read as "defined but empty", and then "unconfigured" and "configured in
                // The word 'vacuum' would be one word (Law 6).
                None => absent.push((*name).to_owned()),
            }
        }
        Ok(Self { granted, absent })
    }

    /// Variable value; `None` — variable is not set. The difference between 'not set' and 'empty' is clear
    /// content type: `Some("")` — is set and empty, `None` — not specified.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.granted
            .iter()
            .find(|(n, _)| n.as_str() == name)
            .map(|(_, v)| v.as_str())
    }

    /// No path: neither by name nor by value. Empty response is the only one
    /// proof instead of 'we have not transmitted anything'.
    pub fn reaches(&self, token: &Token) -> bool {
        self.granted
            .iter()
            .any(|(n, v)| n == &token.name || token.has_value(v))
    }
}

/// Arguments of the agent process. The list of processes of the machine is read by any user, and the token
/// in the argument — this is a publication, not 'a secret that was not output'. The value check is
/// Before vector assembly: `execve` irreversible, but the list of processes survives the process itself.
pub fn agent_argv(token: &Token, program: &str, args: &[&str]) -> Result<Vec<String>, SecretError> {
    for (at, arg) in once(program).chain(args.iter().copied()).enumerate() {
        if token.has_value(arg) {
            return Err(SecretError::TokenInArguments { at });
        }
    }
    let mut argv = vec![program.to_owned()];
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    Ok(argv)
}

/// The response going to the agent: code and body. No authentication header, no token value
/// there is nothing in the structure - and `Debug` here too, because the body comes from outside: its washing is not
/// ornament, but the only reason why the field can be sent outside. The fields
/// are intentionally open: it is safe to read them precisely because the body has passed the washing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyResponse {
    /// Service code: data, not proxy fantasy.
    pub status: u16,
    /// Response body. Already passed the wash: the agent reads it and has no concern with the header.
    pub body: String,
}

/// Ceiling of the request body. One number for checking and testing: literal in two places
/// would silently go away.
pub const MAX_BODY: usize = 1024 * 1024;

/// Request that the proxy will send. Fields are closed, and the constructor checks all of them: value,
/// Unverified data should not reach transport, as shipment cannot be canceled.
/// There are no fields for authorization header here, and there cannot be any — it is only inserted by the proxy.
#[derive(Debug, Clone, Copy)]
pub struct ProxyRequest<'a> {
    method: &'a str,
    host: &'a str,
    path: &'a str,
    content_type: Option<&'a str>,
    body: Option<&'a str>,
}

impl<'a> ProxyRequest<'a> {
    /// All fields are required, except type and body, which come in a pair. An empty body with a type —
    /// data («specified, empty»), a type without a body — build error: these are different things.
    pub fn new(
        method: &'a str,
        host: &'a str,
        path: &'a str,
        content_type: Option<&'a str>,
        body: Option<&'a str>,
    ) -> Result<Self, SecretError> {
        check_line("method", method)?;
        check_line("host", host)?;
        check_line("path", path)?;
        if !path.starts_with('/') {
            return Err(SecretError::PathNotAbsolute);
        }
        match (content_type, body) {
            (None, Some(_)) => return Err(SecretError::BodyWithoutContentType),
            (Some(_), None) => return Err(SecretError::ContentTypeWithoutBody),
            (Some(ct), Some(body)) => {
                check_line("content-type", ct)?;
                if body.len() > MAX_BODY {
                    return Err(SecretError::BodyTooLarge {
                        len: body.len(),
                        max: MAX_BODY,
                    });
                }
            }
            (None, None) => {}
        }
        Ok(Self {
            method,
            host,
            path,
            content_type,
            body,
        })
    }
}

/// Field occupies one line: empty — not an address, with line break — second line
/// of the request, that is, appended header.
fn check_line(field: &'static str, value: &str) -> Result<(), SecretError> {
    if value.trim().is_empty() {
        return Err(SecretError::EmptyRequestField { field });
    }
    if value.contains(['\r', '\n']) {
        return Err(SecretError::ControlByte { field });
    }
    Ok(())
}

/// Proxy — the only place where the token exists. It holds the value, substitutes it in
/// the header itself and outputs the body; the agent does not touch the value.
#[derive(Debug, Clone)]
pub struct TokenProxy {
    token: Token,
}

impl TokenProxy {
    /// Proxy is created from already read token: reading the file — a separate step with its own
    /// boundary check, and the constructor silently reads whatever it can and from anywhere.
    pub fn new(token: Token) -> Self {
        Self { token }
    }

    /// The request travels across the network as text: the header adds a proxy, and it exists
    /// exactly in this line - in the proxy code. The transport is also our code: the agent does not write to the socket and
    /// does not read from it, so there is no way to insert a token into its arguments.
    ///
    /// Verified `ProxyRequest` cannot express the authorization header: there are no fields for it,
    /// the line breaks in other fields are rejected by the constructor. Prohibiting cheap checks,
    /// but what could not be passed anyway would have been checked.
    pub fn send<F>(
        &self,
        request: ProxyRequest<'_>,
        transport: F,
    ) -> Result<ProxyResponse, ProxyError>
    where
        F: FnOnce(&str) -> Result<(u16, String), String>,
    {
        // The value is substituted from a private field: u `Token` has no even `Display`, therefore
        // and random `format!("{token}")` in the debug code the secret will not be printed.
        let mut wire = format!(
            "{} {} HTTP/1.1\r\nhost: {}\r\n",
            request.method, request.path, request.host
        );
        if let (Some(content_type), Some(body)) = (request.content_type, request.body) {
            wire.push_str(&format!(
                "content-type: {content_type}\r\ncontent-length: {}\r\n",
                body.len()
            ));
        }
        wire.push_str(&format!(
            "authorization: Bearer {}\r\n\r\n",
            self.token.value
        ));
        if let Some(body) = request.body {
            wire.push_str(body);
        }
        match transport(&wire) {
            // The body undergoes the same flush as the reason for the refusal: the external service is entitled
            // to reflect the header in the response, and 'unlikely' in the journal is indistinguishable from 'was'.
            Ok((status, body)) => Ok(ProxyResponse {
                status,
                body: self.token.redact(&body),
            }),
            // Requirement 4: the reason may contain an echo of the header, so it is flushed as well
            // otherwise the refusal would have been that very channel leak, which is prohibited.
            Err(why) => Err(ProxyError::Upstream {
                reason: self.token.redact(&why),
            }),
        }
    }
}

/// Refusal proxy. The reason passed the flush before it became a field: `#[error]` prints
/// `{reason}`, and any other place where this text pops up is clean.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProxyError {
    /// The transport refused, saying this. Said — with the text in which there are no tokens anymore.
    #[error("upstream refused the request: {reason}")]
    Upstream { reason: String },
}

/// The proxy configuration is read from the file OUTSIDE the agent's sandbox. Under the bind-destination it was
/// a sandbox file, not a proxy file: `bwrap` mounts the entire working copy and creates
/// missing directories in the writable layer, so 'hide under the root' cannot be done - it can
/// only do not allow the path to end up under the root.
pub fn read_token_outside(
    path: &Path,
    visible: &[PathBuf],
    name: &str,
) -> Result<Token, SecretError> {
    let asked = lexical(path);
    for root in visible {
        // The same meaning as `Sandbox::preflight`, and the same normalization: path under the root
        // visible to the agent, meaning the proxy configuration under it cannot be.
        let root = lexical(root);
        if asked.starts_with(&root) {
            return Err(SecretError::ConfigInsideSandbox { root, path: asked });
        }
    }
    let why = |why: std::io::Error| SecretError::Unreadable {
        path: asked.clone(),
        why: why.to_string(),
    };
    let text = fs::read_to_string(&asked).map_err(why)?;
    Token::new(name, text.trim())
}

/// Lexical normalization: `..` and `.` solved by hand, without FS — solve 'by existence'
/// can't, then the boundary would be lying exactly where it's dangerous. Upward `/` we don't go up: there's nothing
/// to give. This is THE THIRD repetition of six lines of arithmetic after `sandbox_bwrap::normalize` and
/// `session_identity::lexical`: both are private, and `files_allowed` the packet doesn't allow them to be touched.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
