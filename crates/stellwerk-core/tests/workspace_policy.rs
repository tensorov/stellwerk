//! RED specification: network policy for the work station.
//!
//! `NetworkPolicy::allows` announced `todo!()`Invariants that must be fulfilled after implementation:
//! Denies any URL, including an empty string and "localhost".
//!   * `Deny` Compares the host exactly, not by prefix (otherwise
//!   * `AllowList` would pass through).
//!     `evil.example.com` Denies all URLs, including an empty string and "localhost". `example.com`);
//!   * `Allow` Allows everything and requires a clear owner's decision.

use std::collections::BTreeMap;
use stellwerk_core::contract::{NetworkPolicy, WorkspaceSpec};

fn workspace(policy: NetworkPolicy) -> WorkspaceSpec {
    WorkspaceSpec {
        id: "ws-1".to_owned(),
        base_commit: "033eb934c916ca2f1b3973126a44b2ecc8b3207a".to_owned(),
        repos: vec!["stellwerk".to_owned()],
        tools_allow: vec!["read".to_owned(), "edit".to_owned()],
        tools_deny: vec!["rm".to_owned()],
        mcp_servers: vec!["polyforge".to_owned()],
        network_policy: policy,
        env: BTreeMap::new(),
    }
}

/// The most important rule of offline-first mode: workers default do not go to the network.
#[test]
fn deny_rejects_every_url() {
    let policy = NetworkPolicy::Deny;
    for url in [
        "",
        "https://example.com",
        "http://localhost:11434/v1",
        "https://registry.npmjs.org",
        "file:///etc/passwd",
        "not-a-url-at-all",
    ] {
        assert!(!policy.allows(url), "Deny is obligated to deny. {url:?}");
    }
}

#[test]
fn allow_list_permits_only_listed_hosts() {
    let policy = NetworkPolicy::AllowList(vec![
        "example.com".to_owned(),
        "registry.npmjs.org".to_owned(),
    ]);
    assert!(policy.allows("https://example.com"));
    assert!(policy.allows("https://registry.npmjs.org/oh-my-pi"));
    for url in [
        "https://evil.example.com",
        "https://example.com.evil.net",
        "https://localhost",
        "",
    ] {
        assert!(
            !policy.allows(url),
            "AllowList is obligated to deny. {url:?}"
        );
    }
}

/// An empty AllowList forbids everything — as Deny. Otherwise, it's a configuration error.
/// It would just open the network silently.
#[test]
fn empty_allow_list_denies_everything() {
    let policy = NetworkPolicy::AllowList(vec![]);
    assert!(!policy.allows("https://example.com"));
    assert!(!policy.allows(""));
}

#[test]
fn allow_permits_any_url() {
    let policy = NetworkPolicy::Allow;
    assert!(policy.allows("https://example.com"));
    assert!(policy.allows(""));
    assert!(policy.allows("not-a-url-at-all"));
}

#[test]
fn policy_is_inside_workspace_spec() {
    // Sanity: the policy didn't get lost during the build of the specification.
    let ws = workspace(NetworkPolicy::Deny);
    assert_eq!(ws.network_policy, NetworkPolicy::Deny);
    let ws = workspace(NetworkPolicy::AllowList(vec!["example.com".to_owned()]));
    match &ws.network_policy {
        NetworkPolicy::AllowList(hosts) => assert_eq!(hosts, &["example.com".to_owned()]),
        other => panic!("expected AllowList, got {other:?}"),
    }
}

#[test]
fn workspace_roundtrips_through_json() {
    let ws = workspace(NetworkPolicy::AllowList(vec!["example.com".to_owned()]));
    let json = serde_json::to_string(&ws).expect("must serialize");
    let restored: WorkspaceSpec = serde_json::from_str(&json).expect("must deserialize");
    assert_eq!(ws, restored);
}

/// `deny_unknown_fields`: The working place from the future version should not silently lose restrictions when parsing with an old reader.
/// It would mean executing a command that was denied.
/// `tools_deny` It would mean executing a command that was denied.
#[test]
fn workspace_rejects_unknown_fields() {
    let bad = serde_json::json!({
        "id": "ws-1", "base_commit": "abc", "network_policy": "deny", "surprise": 1
    });
    assert!(serde_json::from_value::<WorkspaceSpec>(bad).is_err());
}

#[test]
fn workspace_defaulted_collections_may_be_omitted() {
    // repos/tools/env are optional: minimum working space is
    // identifier, commit, and network policy.
    let minimal = serde_json::json!({
        "id": "ws-1", "base_commit": "abc", "network_policy": "deny"
    });
    let ws: WorkspaceSpec = serde_json::from_value(minimal).expect("must parse minimal");
    assert!(ws.repos.is_empty());
    assert!(ws.tools_allow.is_empty());
    assert!(ws.tools_deny.is_empty());
}
