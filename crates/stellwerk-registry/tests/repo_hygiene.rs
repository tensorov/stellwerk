//! Repository hygiene guard for the public tree.
//!
//! Reads the tracked set exclusively through `git ls-files -z` — never a filesystem
//! walk — so untracked internal artifacts (ignored on disk) cannot create false
//! failures, and a file forced back into the index is caught immediately.
//!
//! Forbidden path tokens are assembled at runtime: this file is itself a tracked
//! `crates/**/*.rs` file, so a literal token would make the guard flag its own source.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Locate the workspace root from the compile-time crate directory.
fn repo_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    loop {
        if dir.join(".git").exists() {
            return dir;
        }
        assert!(
            dir.pop(),
            "no .git found above {}",
            env!("CARGO_MANIFEST_DIR")
        );
    }
}

/// The authoritative tracked set, NUL-delimited so spaces in paths are safe.
fn tracked(root: &Path) -> Vec<String> {
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .expect("git ls-files -z must run");
    assert!(
        out.status.success(),
        "git ls-files -z failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("tracked paths are UTF-8")
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Working-tree content of a tracked path (lossy for binary blobs).
fn content(root: &Path, rel: &str) -> String {
    let bytes = std::fs::read(root.join(rel))
        .unwrap_or_else(|e| panic!("cannot read tracked file {rel}: {e}"));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Build a hidden directory token (`.` + name) without writing it literally.
fn dot(name: &str) -> String {
    format!(".{name}")
}

/// Plan trees are the only places allowed to carry local paths and redacted examples.
fn is_plan(path: &str) -> bool {
    path.starts_with(".omo/plans/") || path.starts_with(".sisyphus/plans/")
}

/// Public-tree allowlist: only product sources, public docs, and release/community
/// configuration may ship. Internal planning trees, runtime traces, and private notes
/// are excluded even when they happen to share an allowed top-level directory.
fn is_public_tree_path(path: &str) -> bool {
    if path.starts_with(".omo/") || path.starts_with(".sisyphus/") || path.ends_with(".jsonl.gz") {
        return false;
    }

    if matches!(
        path,
        "AGENTS.md"
            | "PROGRESS.md"
            | "docs/PIVOT.md"
            | "docs/PROMETHEUS_PROMPT.md"
            | "docs/PI_1_0_2_PROBE.md"
    ) {
        return false;
    }

    matches!(
        path,
        "Cargo.toml"
            | "Cargo.lock"
            | "CHANGELOG.md"
            | "CITATION.cff"
            | "CODE_OF_CONDUCT.md"
            | "CONTRIBUTING.md"
            | "Dockerfile"
            | ".dockerignore"
            | ".gitignore"
            | "FAQ.md"
            | "LICENSE-APACHE"
            | "NOTICES.md"
            | "README.md"
            | "ROADMAP.md"
            | "SECURITY.md"
            | "justfile"
            | "modules.lock"
            | "modules.toml"
            | "opencode.json"
            | "policy.toml"
            | "rust-toolchain.toml"
    ) || [
        ".cargo/",
        ".github/",
        ".nexus/",
        ".opencode/",
        ".stellwerk/",
        "artifacts/",
        "crates/",
        "design/",
        "docs/",
        "examples/",
        "modules/",
        "packaging/",
        "profiles/",
        "scripts/",
        "tests/",
        "xtask/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

/// Attestation receipt bundles are the one `.stellwerk/` artifact that must
/// travel with the tree; everything else under it is runtime state.
fn is_attestation_receipt(path: &str) -> bool {
    path.strip_prefix(".stellwerk/attestations/")
        .is_some_and(|name| {
            !name.is_empty() && !name.contains('/') && name.ends_with(".receipt-bundle.v1")
        })
}

/// `ssh -p <digits> <host>` where the host carries a real (alphabetic) TLD.
fn has_ssh_endpoint(line: &str, prefix: &str) -> bool {
    let Some(pos) = line.find(prefix) else {
        return false;
    };
    let rest = &line[pos + prefix.len()..];
    let port_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if port_len == 0 {
        return false;
    }
    let Some(host) = rest[port_len..].strip_prefix(' ') else {
        return false;
    };
    let host = host.split_whitespace().next().unwrap_or("");
    host.split('.')
        .skip(1)
        .any(|tld| tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// Private `192.168.<n>.<n>` address, assembled so the source has no literal form.
fn has_private_ip(line: &str, net: &str) -> bool {
    let Some(pos) = line.find(net) else {
        return false;
    };
    let rest = &line[pos + net.len()..];
    let third = rest.bytes().take_while(u8::is_ascii_digit).count();
    if third == 0 {
        return false;
    }
    let Some(rest) = rest[third..].strip_prefix('.') else {
        return false;
    };
    rest.bytes().take_while(u8::is_ascii_digit).count() > 0
}

fn is_alnum(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn is_pat_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_xox_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

fn is_upper_digit(byte: u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit()
}

fn is_base64ish(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn is_bearer_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

fn is_assignment_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'+' | b'_' | b'-')
}

fn has_prefixed_token(line: &str, prefix: &str, min: usize, allowed: fn(u8) -> bool) -> bool {
    line.match_indices(prefix).any(|(index, _)| {
        line.as_bytes()[index + prefix.len()..]
            .iter()
            .take_while(|byte| allowed(**byte))
            .count()
            >= min
    })
}

fn has_private_key_literal(line: &str) -> bool {
    line.match_indices("-----BEGIN ").any(|(index, _)| {
        let rest = &line[index + "-----BEGIN ".len()..];
        rest.find("PRIVATE KEY-----").is_some_and(|end| {
            rest[..end]
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b' ')
        })
    })
}

fn has_assignment_literal(line: &str) -> bool {
    ["API_KEY", "TOKEN", "SECRET", "PASSWORD"]
        .iter()
        .any(|name| {
            line.match_indices(name).any(|(index, _)| {
                let rest = line[index + name.len()..].trim_start();
                let Some(value) = rest.strip_prefix('=') else {
                    return false;
                };
                value
                    .trim_start()
                    .bytes()
                    .take_while(|byte| is_assignment_char(*byte))
                    .count()
                    >= 20
            })
        })
}

fn has_canary_literal(line: &str) -> bool {
    has_prefixed_token(line, "ghp_", 20, is_alnum)
        || has_prefixed_token(line, "github_pat_", 20, is_pat_char)
        || has_prefixed_token(line, "gho_", 20, is_alnum)
        || ["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"]
            .iter()
            .any(|prefix| has_prefixed_token(line, prefix, 10, is_xox_char))
        || has_prefixed_token(line, "AKIA", 16, is_upper_digit)
        || has_prefixed_token(line, "AIza", 35, is_base64ish)
        || has_prefixed_token(line, "sk-", 20, is_alnum)
        || has_private_key_literal(line)
        || has_assignment_literal(line)
        || has_prefixed_token(line, "Bearer ", 30, is_bearer_char)
}

#[test]
fn no_internal_artifact_classes_are_tracked() {
    assert!(is_attestation_receipt(
        ".stellwerk/attestations/e1-e2.receipt-bundle.v1"
    ));
    assert!(!is_attestation_receipt(
        ".stellwerk/attestations/E1-E2.json"
    ));
    assert!(!is_attestation_receipt(".stellwerk/budget-ledger.jsonl"));
    assert!(!is_attestation_receipt(".stellwerk/attestations/notes.txt"));
    assert!(!is_attestation_receipt(
        ".stellwerk/attestations/nested/e1-e2.receipt-bundle.v1"
    ));

    let root = repo_root();
    let prefixes: Vec<String> = [
        "night",
        "stellwerk",
        "ablation-pi",
        "mutation-evidence",
        "PLACEHOLDER",
    ]
    .iter()
    .map(|name| format!("{}/", dot(name)))
    .chain([
        "docs/diagnostics/".to_owned(),
        format!("{}/archive/", dot("omo")),
    ])
    .collect();
    let needles = ["__pycache__/", "mutants.out"];

    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|p| !is_attestation_receipt(p))
        .filter(|p| {
            prefixes.iter().any(|x| p.starts_with(x)) || needles.iter().any(|x| p.contains(x))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "tracked internal artifacts: {offenders:#?}"
    );
}

#[test]
fn no_local_home_paths_outside_plans() {
    let root = repo_root();
    let user = std::env::var("USER").unwrap_or_else(|_| "local-user".to_string());
    let needle = format!("/home/{user}");
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|p| !is_plan(p))
        .filter(|p| content(&root, p).contains(&needle))
        .collect();
    assert!(
        offenders.is_empty(),
        "local home path outside plans: {offenders:#?}"
    );
}

#[test]
fn required_public_files_are_tracked() {
    let root = repo_root();
    let files = tracked(&root);
    for required in ["LICENSE-APACHE", "README.md"] {
        assert!(
            files.iter().any(|p| p == required),
            "required public file is not tracked: {required}"
        );
    }
}

#[test]
fn public_tree_paths_are_allowlisted() {
    let root = repo_root();
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|path| !is_public_tree_path(path))
        .collect();
    assert!(
        offenders.is_empty(),
        "tracked paths outside the public-tree allowlist: {offenders:#?}"
    );
}

#[test]
fn internal_paths_are_rejected_by_public_tree_allowlist() {
    for path in [
        ".omo/plans/M1/packet-01.md",
        ".sisyphus/plans/M1/packet-01.md",
        "PROGRESS.md",
        "AGENTS.md",
        "docs/PIVOT.md",
        "docs/PROMETHEUS_PROMPT.md",
        "docs/PI_1_0_2_PROBE.md",
        "scripts/worker/tests/traces/run.jsonl.gz",
        "unknown-internal-file.txt",
    ] {
        assert!(
            !is_public_tree_path(path),
            "internal path passed public-tree allowlist: {path}"
        );
    }

    for path in [
        "README.md",
        "artifacts/b3/stellwerk-b3-k3-1797922674.jsonl",
        "crates/stellwerk-cli/src/main.rs",
        "docs/quickstart.md",
        ".github/workflows/ci.yml",
    ] {
        assert!(
            is_public_tree_path(path),
            "public path rejected by public-tree allowlist: {path}"
        );
    }
}

#[test]
fn no_private_omo_runtime_is_tracked() {
    let root = repo_root();
    let prefixes: Vec<String> = ["evidence", "run-continuation", "drafts"]
        .iter()
        .map(|dir| format!("{}/{dir}/", dot("omo")))
        .collect();
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|p| prefixes.iter().any(|x| p.starts_with(x)))
        .collect();
    assert!(
        offenders.is_empty(),
        "tracked private OMO runtime: {offenders:#?}"
    );
}

#[test]
fn no_removed_path_references_in_public_sources() {
    let root = repo_root();
    let needles = [
        format!("{}/", dot("night")),
        format!("{}/FINDINGS", dot("stellwerk")),
        format!("{}/DUPLICATES", dot("stellwerk")),
    ];
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|p| {
            (p.starts_with("crates/") && p.ends_with(".rs"))
                || (p.starts_with("docs/") && !p.starts_with("docs/adr/"))
        })
        .filter(|p| {
            let text = content(&root, p);
            needles.iter().any(|n| text.contains(n))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "removed path references in public sources: {offenders:#?}"
    );
}

#[test]
fn no_token_shaped_canary_literals_in_tracked_files() {
    let root = repo_root();
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|path| content(&root, path).lines().any(has_canary_literal))
        .collect();
    assert!(
        offenders.is_empty(),
        "tracked files contain token-shaped canary literals: {offenders:#?}"
    );
}

#[test]
fn no_internal_names_in_public_files() {
    let root = repo_root();
    let needles = [
        ["Poly", "Forge"].concat(),
        ["Sisy", "phus"].concat(),
        ["tensor", "ov"].concat(),
        ["/tmp/", "opencode"].concat(),
    ];
    let offenders: Vec<String> = tracked(&root)
        .into_iter()
        .filter(|path| {
            let text = content(&root, path);
            needles.iter().any(|needle| text.contains(needle))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "internal names in public files: {offenders:#?}"
    );
}

#[test]
fn no_live_endpoints_in_plans() {
    let root = repo_root();
    let ssh_prefix = format!("{} -p ", "ssh");
    let private_net = format!("{}.{}.", "192", "168");
    let mut offenders: Vec<String> = Vec::new();
    for path in tracked(&root).into_iter().filter(|p| is_plan(p)) {
        let text = content(&root, &path);
        if text
            .lines()
            .any(|line| has_ssh_endpoint(line, &ssh_prefix) || has_private_ip(line, &private_net))
        {
            offenders.push(path);
        }
    }
    assert!(
        offenders.is_empty(),
        "live endpoints in plans: {offenders:#?}"
    );
}
