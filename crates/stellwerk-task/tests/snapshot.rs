//! Workspace snapshot create/restore and bundle integration.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::events::event_id;
use stellwerk_task::receipt::{
    self, export_path_with_workspace, SnapshotError, SnapshotFile, WorkspaceSnapshot,
    WORKSPACE_SNAPSHOT_VERSION,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("sw-snapshot-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(future)
}

fn event(id: &str, event_type: &str, payload: &[(&str, &str)]) -> Event {
    let mut map = BTreeMap::new();
    for (key, value) in payload {
        map.insert((*key).to_owned(), (*value).to_owned());
    }
    Event {
        id: id.to_owned(),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        risk: EventRisk::NotApplicable,
        payload: map,
        ts: "2026-12-09T00:00:00Z".to_owned(),
    }
}

fn checkpoint() -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        &event_id("task-1", 0, stellwerk_task::runner::POLICY_CHECKPOINT_EVENT),
        stellwerk_task::runner::POLICY_CHECKPOINT_EVENT,
        &[
            ("task_id", "task-1"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
        ],
    )
}

fn call(seq: u64) -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        &event_id("task-1", seq, "run.call"),
        "run.call",
        &[
            ("task_id", "task-1"),
            ("tool", "read"),
            ("module", "fs"),
            ("status", "succeeded"),
            ("interactive", "false"),
            ("output_sha256", "abc"),
            ("receipt_version", "stellwerk.receipt.v2"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
            ("rule_id", "r0-allow"),
            ("reason_code", "read_only_local"),
        ],
    )
}

#[test]
fn create_and_restore_round_trip() {
    let src = scratch("roundtrip-src");
    let dst = scratch("roundtrip-dst");
    std::fs::write(src.join("a.txt"), b"alpha").expect("write a");
    std::fs::create_dir_all(src.join("nested")).expect("nested");
    std::fs::write(src.join("nested/b.txt"), b"beta").expect("write b");

    let snapshot = receipt::create_snapshot(&src).expect("snapshot");
    let paths: Vec<&str> = snapshot
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, vec!["a.txt", "nested/b.txt"]);

    receipt::restore_snapshot(&snapshot, &dst).expect("restore");
    assert_eq!(std::fs::read(dst.join("a.txt")).expect("a"), b"alpha");
    assert_eq!(std::fs::read(dst.join("nested/b.txt")).expect("b"), b"beta");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in &snapshot.files {
            let meta = std::fs::metadata(dst.join(&file.path)).expect("meta");
            assert_eq!(meta.permissions().mode() & 0o7777, file.mode);
        }
    }
}

#[test]
fn missing_root_is_typed() {
    let missing = std::env::temp_dir().join(format!(
        "sw-snapshot-missing-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&missing);
    match receipt::create_snapshot(&missing) {
        Err(SnapshotError::MissingFile(_)) => {}
        other => panic!("expected MissingFile, got {other:?}"),
    }
}

#[test]
fn hash_mismatch_is_refused() {
    let src = scratch("mismatch-src");
    let dst = scratch("mismatch-dst");
    std::fs::write(src.join("a.txt"), b"alpha").expect("write a");
    let mut snapshot = receipt::create_snapshot(&src).expect("snapshot");
    snapshot.files[0].bytes[0] = b'z';

    match receipt::restore_snapshot(&snapshot, &dst) {
        Err(SnapshotError::HashMismatch { .. }) => {}
        other => panic!("expected HashMismatch, got {other:?}"),
    }
    assert!(
        !dst.join("a.txt").exists(),
        "no file may be written after a hash mismatch"
    );
}

#[test]
fn parent_escape_is_refused() {
    let root = scratch("escape");
    let snapshot = WorkspaceSnapshot {
        version: WORKSPACE_SNAPSHOT_VERSION.to_owned(),
        files: vec![SnapshotFile {
            path: "../escape".to_owned(),
            sha256: "0".repeat(64),
            mode: 0o644,
            bytes: b"x".to_vec(),
        }],
        symlinks: Vec::new(),
    };

    match receipt::restore_snapshot(&snapshot, &root) {
        Err(SnapshotError::InvalidPath(_)) => {}
        other => panic!("expected InvalidPath, got {other:?}"),
    }
    assert!(!root.parent().expect("parent").join("escape").exists());
}

#[cfg(unix)]
#[test]
fn symlink_is_captured_and_restored_without_following() {
    let outside = scratch("symlink-outside");
    let target = outside.join("target.txt");
    std::fs::write(&target, b"secret").expect("target");

    let src = scratch("symlink-src");
    std::fs::write(src.join("real.txt"), b"real").expect("real");
    std::os::unix::fs::symlink(&target, src.join("link.txt")).expect("link");
    let snapshot = receipt::create_snapshot(&src).expect("snapshot");
    assert_eq!(
        snapshot
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["real.txt"]
    );
    assert_eq!(snapshot.symlinks.len(), 1);
    assert_eq!(snapshot.symlinks[0].path, "link.txt");
    assert_eq!(
        snapshot.symlinks[0].target,
        target.to_str().expect("target")
    );

    let dst = scratch("symlink-dst");
    receipt::restore_snapshot(&snapshot, &dst).expect("restore");
    let restored = std::fs::symlink_metadata(dst.join("link.txt")).expect("link meta");
    assert!(restored.file_type().is_symlink());
    assert_eq!(
        std::fs::read_link(dst.join("link.txt")).expect("read link"),
        target
    );
    assert_eq!(std::fs::read(&target).expect("outside"), b"secret");
}

#[cfg(unix)]
#[test]
fn symlink_is_not_followed_when_restoring_a_file() {
    let outside = scratch("symlink-file-outside");
    std::fs::write(outside.join("target.txt"), b"secret").expect("target");

    let snapshot_src = scratch("symlink-dst-src");
    std::fs::write(snapshot_src.join("file.txt"), b"payload").expect("payload");
    let snapshot = receipt::create_snapshot(&snapshot_src).expect("snapshot");
    let dst = scratch("symlink-dst");
    std::os::unix::fs::symlink(outside.join("target.txt"), dst.join("file.txt")).expect("dst link");
    match receipt::restore_snapshot(&snapshot, &dst) {
        Err(SnapshotError::Unsupported { .. }) => {}
        other => panic!("expected destination symlink Unsupported, got {other:?}"),
    }
    assert_eq!(
        std::fs::read(outside.join("target.txt")).expect("outside"),
        b"secret",
        "outside target must not be written"
    );
}

#[test]
fn export_bundle_contains_snapshot_manifest() {
    let dir = scratch("bundle-export");
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(workspace.join("sub")).expect("workspace");
    std::fs::write(workspace.join("root.txt"), b"root").expect("root");
    std::fs::write(workspace.join("sub/child.txt"), b"child").expect("child");

    let db = dir.join("receipts.db");
    let out = dir.join("bundle.json");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store.append(checkpoint()).await.expect("checkpoint");
        store.append(call(0)).await.expect("call");
        receipt::write_anchor(&store, "task-1")
            .await
            .expect("anchor");
    });
    drop(store);

    block_on(export_path_with_workspace(
        &db,
        "task-1",
        &out,
        Some(&workspace),
    ))
    .expect("export");

    let bundle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&out).expect("read bundle")).expect("parse bundle");
    let files = bundle["workspace_snapshot"]["files"]
        .as_array()
        .expect("snapshot files");
    let paths: Vec<&str> = files
        .iter()
        .map(|file| file["path"].as_str().expect("path"))
        .collect();
    assert_eq!(paths, vec!["root.txt", "sub/child.txt"]);
    let sha = bundle["manifest"]["workspace_snapshot_sha256"]
        .as_str()
        .expect("manifest snapshot hash");
    assert_eq!(sha.len(), 64);

    let report = receipt::verify_bundle_path(&out, Some("task-1")).expect("verify bundle");
    assert!(report.is_verified(), "report={report:?}");
}
