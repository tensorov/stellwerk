//! Final decision on invocation: tool risk, invoking authority, and class
//! data is consolidated into one `Verdict`.
//!
//! Three independent rules, order is mandatory: risk of the tool, authority
//! causing, data class. `Deny` Returns immediately on any of them;
//! otherwise `Ask` if R2/R3/R4, otherwise `Allow`.
//!
//! Rules are accepted ONLY through contract predicates and `permission_for`:
//! its risk table and own levels here are none.

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::permission::{permission_for, Permission, ToolRisk};
use stellwerk_core::contract::{Action, DataClass, ModelBinding, PolicyLevel};

/// Tool call request: everything the gateway knows before the solution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRequest {
    /// Tool name: in `Ask` A human reads it.
    pub tool: String,
    /// MCP module from which the tool comes.
    pub module: String,
    /// Risk of the tool. `Unclassified` — separate state, not zero risk.
    pub risk: ToolRisk,
    /// Level of authority of the caller.
    pub caller: PolicyLevel,
    /// Data sensitivity class, for data exiting through this call.
    pub data: DataClass,
    /// Binding model that processes them.
    pub model: ModelBinding,
    /// Is there anyone to ask the question. `false` — non-interactive run.
    pub interactive: bool,
}

/// The tool changes the content of the file. An unknown name itself writing
/// It is considered: the list is explicitly named, not derived from the substring of the name.
pub fn writes_content(tool: &str) -> bool {
    matches!(tool, "write" | "edit" | "write_note")
}

/// SHA-256 content. It is considered only based on the actual bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContentDigest(String);

/// The declared digest is not 64 hexadecimal characters: this is the absence
/// of content information, not 'zero hash'.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DigestError {
    #[error("content digest `{value}` is not 64 hex characters")]
    Malformed { value: String },
}

impl ContentDigest {
    /// SHA-256 over the actual bytes of the content, not over the model text.
    pub fn of(bytes: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Parsing the declared digest with form checking: garbage is a separate refusal.
    pub fn parse(hex: &str) -> Result<Self, DigestError> {
        if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DigestError::Malformed {
                value: hex.to_owned(),
            });
        }
        Ok(Self(hex.to_ascii_lowercase()))
    }

    pub fn as_hex(&self) -> &str {
        &self.0
    }
}

/// Full argument of the call together with the digest of the content.
///
/// Fields are closed: the request is collected only [`RequestedCall::new`], which
/// recalculates the digest based on the transmitted bytes and compares it with the declared one. Therefore
/// the declared digest cannot diverge from the content unnoticed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedCall {
    tool: String,
    path: Option<String>,
    argument: Vec<u8>,
    content_digest: ContentDigest,
}

/// The request is not collected: the declared digest does not describe the transmitted bytes.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RequestRefusal {
    #[error("claimed content digest `{claimed}` does not match the bytes: actual `{actual}`")]
    DigestMismatch { claimed: String, actual: String },
}

impl RequestedCall {
    /// Assembles the request from the full argument and declared digest. Digest
    /// is recalculated byte by byte; discrepancy leads to refusal, not trust in the claimant.
    pub fn new(
        tool: impl Into<String>,
        path: Option<String>,
        argument: Vec<u8>,
        claimed: &ContentDigest,
    ) -> Result<Self, RequestRefusal> {
        let actual = ContentDigest::of(&argument);
        if actual != *claimed {
            return Err(RequestRefusal::DigestMismatch {
                claimed: claimed.as_hex().to_owned(),
                actual: actual.as_hex().to_owned(),
            });
        }
        Ok(Self {
            tool: tool.into(),
            path,
            argument,
            content_digest: actual,
        })
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn argument(&self) -> &[u8] {
        &self.argument
    }

    pub fn content_digest(&self) -> &ContentDigest {
        &self.content_digest
    }
}

/// Authorized call: exists only after the gate is resolved and byte by byte
/// is linked to the content digest.
///
/// Fields are closed, and the constructor [`AuthorizedCall::issue`] is not `pub`:
/// The value cannot be collected outside of this module. That right to issue a permission
/// remains with the gate, not with the calling code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedCall {
    tool: String,
    path: String,
    argument: Vec<u8>,
    content_digest: ContentDigest,
    scope: String,
}

/// Current bytes have diverged from authorized ones: the content has been replaced after the decision.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("authorized content `{authorized}` does not match current bytes `{actual}`")]
pub struct ContentMismatch {
    pub authorized: String,
    pub actual: String,
}

impl AuthorizedCall {
    /// The only door to value: only it and only inside the module.
    fn issue(requested: &RequestedCall, basis_scope: &str) -> Option<Self> {
        let scope = format!("{basis_scope}#sha256:{}", requested.content_digest.as_hex());
        Some(Self {
            tool: requested.tool.clone(),
            path: requested.path.clone()?,
            argument: requested.argument.clone(),
            content_digest: requested.content_digest.clone(),
            scope,
        })
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn argument(&self) -> &[u8] {
        &self.argument
    }

    pub fn content_digest(&self) -> &ContentDigest {
        &self.content_digest
    }

    /// Authorization together with digest: authorization of different content
    /// does not look the same.
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Verifies current bytes with authorized ones. Substitution after authorization — refusal.
    pub fn verify_content(&self, current: &[u8]) -> Result<(), ContentMismatch> {
        let actual = ContentDigest::of(current);
        if actual == self.content_digest {
            return Ok(());
        }
        Err(ContentMismatch {
            authorized: self.content_digest.as_hex().to_owned(),
            actual: actual.as_hex().to_owned(),
        })
    }
}

/// Decision on typed call. `Refused` Carries the cause because without it
/// the agent will not understand what exactly did not match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallDecision {
    Authorized(AuthorizedCall),
    Refused { reason: String },
}

/// Authorizes the record by full argument and digest. The content has already been verified in
/// [`RequestedCall::new`], and `scope` gets digest, so two different bodies under
/// one path does not give the same resolution.
pub fn authorize_write(requested: &RequestedCall, basis_scope: &str) -> CallDecision {
    AuthorizedCall::issue(requested, basis_scope).map_or_else(
        || CallDecision::Refused {
            reason: "write_without_path: a write without a path has nothing to apply to".to_owned(),
        },
        CallDecision::Authorized,
    )
}

/// Decision on the call.
///
/// `Suspended` separated from `Deny` intentionally: 'prohibited by policy' and 'no one
/// responded
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Allowed.
    Allow,
    /// Ask a person; without interaction it becomes `Suspended`.
    Ask,
    /// Question asked, no answer.
    Suspended,
    /// Refusal. The reason is mandatory: without it the agent won't know what to do.
    Deny { reason: String },
}

/// Final verdict on the call.
///
/// Answer window — 24h, for R4 — 4h, and its expiration gives `Failed(approval_timeout)`,
/// and not `Deny` (V4). The count lives in the packet inbox/approval: u `decide` no hours,
/// but the fabricated time would decide the run, without asking anyone.
pub fn decide(req: &CallRequest) -> Verdict {
    // Rule 1 — the risk of the tool, through `permission_for`: there is no table.
    let permission = match permission_for(req.risk) {
        Ok(permission) => permission,
        Err(err) => return deny(format!("risk_table_incomplete: {err}")),
    };

    let needs_approval = match req.risk {
        // In2: `Unclassified` — absence of data, not zero risk. Ask about
        // unknown tool is only accessible by the policy owner, and only when
        // ask realistically: 'think a moment' is indistinguishable from
        // permission, and `Suspended` inappropriate — there is no one to ask.
        ToolRisk::Unclassified => {
            if !req.interactive {
                return deny(
                    "unclassified_tool: the tool's risk is undefined and there is nobody to ask — classify the tool in modules.toml",
                );
            }
            if !req.caller.permits(Action::GrantRoles) {
                return deny(
                    "unclassified_tool: the tool's risk is undefined; only the policy owner can answer for it",
                );
            }
            true
        }
        ToolRisk::Classified(class) => {
            // R5: Irreversible destruction is not delegated to an agent under any
            // At the level, including L5Owner. Refusal comes from the table to `Ask`, therefore
            // R5 is not requested and not suspended: the owner does force-push by hand.
            if permission == Permission::Deny {
                return deny(format!(
                    "risk_denied: class {class:?} is denied by the RISK_PERMISSION table"
                ));
            }
            // Level is taken only from the contract (ADR-0002: R3 and R4 require
            // L5Owner). Lack of level denies DO Ask: for L2Contributor it is not possible
            // to ask for network access, it is accepted by the one who has the right.
            if req.caller < class.required_level() {
                return deny(format!(
                    "insufficient_level: {:?} is below the required {:?}",
                    req.caller,
                    class.required_level()
                ));
            }
            permission == Permission::Ask
        }
    };

    // Rule 3 — data, the only predicate `permits_model`. Binding
    // is mandatory in the type, therefore «no binding» is not representable: to leave anonymously
    // data cannot.
    if !req.data.permits_model(&req.model) {
        return deny(format!(
            "data_class_exceeds_model: {:?} exceeds what binding {:?} holds ({:?})",
            req.data, req.model.provider, req.model.retention
        ));
    }

    if !needs_approval {
        return Verdict::Allow;
    }
    // In4: `Ask` without interaction — `Suspended`, not `Deny`: «no one responded» and
    // «prohibited by policy» are obligated to differ in status and in evidence.
    if req.interactive {
        Verdict::Ask
    } else {
        Verdict::Suspended
    }
}

/// `Deny` with a mandatory reason: an empty line would not tell the agent what to do.
fn deny(reason: impl Into<String>) -> Verdict {
    Verdict::Deny {
        reason: reason.into(),
    }
}
