//! The dirty workspace does not transform into a candidate.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use stellwerk_cli::build_runner::{
    accept_candidate, snapshot_workspace, CandidateFile, CandidateVerdict, DirtyWorkspace,
    HARNESS_EXTENSION,
};
use stellwerk_gateway::gate::ContentDigest;

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-c02-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("Sandbox directory");
    root
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("Parent file");
    }
    std::fs::write(path, bytes).expect("Sandbox file");
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("Tree copy");
    for entry in std::fs::read_dir(from).expect("Reading the tree") {
        let entry = entry.expect("Writing the tree");
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = std::fs::symlink_metadata(&src)
            .expect("Metadata")
            .file_type();
        if kind.is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).expect("copy file");
        }
    }
}

fn dirty_files(verdict: CandidateVerdict) -> Vec<String> {
    match verdict {
        CandidateVerdict::Dirty(DirtyWorkspace { files }) => files,
        CandidateVerdict::Clean => panic!("expected refusal, received Clean"),
    }
}

/// An extra file in the workspace is a foreign edit, and the candidate must be rejected with a checklist, not silently accepted.
/// A tree matching the base is a separate state, not "no rejection".
#[test]
fn dirty_workspace_is_refused_with_file_list() {
    let root = scratch("dirty");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    copy_tree(&base, &work);
    write(&work, "src/extra.rs", b"fn extra() {}\n");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(dirty_files(verdict), vec!["src/extra.rs".to_string()]);

    let _ = std::fs::remove_dir_all(&root);
}

/// A tree matching the base is a separate state, not "no rejection". `Clean`It is not "no rejection".
#[test]
fn clean_workspace_is_accepted() {
    let root = scratch("clean");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    write(&base, "README.md", b"# demo\n");
    copy_tree(&base, &work);

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(verdict, CandidateVerdict::Clean);

    let _ = std::fs::remove_dir_all(&root);
}

/// The candidate overwrites the base: if the working file matches the candidate's record, the edit is authorized and the tree is clean.
/// The candidate overwrites the base: if the working file matches the candidate's record, the edit is authorized and the tree is clean.
#[test]
fn candidate_override_is_accepted() {
    let root = scratch("override");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    copy_tree(&base, &work);
    write(&work, "src/lib.rs", b"pub fn one() -> u8 { 2 }\n");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let candidate = vec![CandidateFile {
        path: "src/lib.rs".to_string(),
        digest: ContentDigest::of(b"pub fn one() -> u8 { 2 }\n")
            .as_hex()
            .to_string(),
    }];
    let verdict = accept_candidate(&work, &snapshot, &candidate).expect("candidate check");

    assert_eq!(verdict, CandidateVerdict::Clean);

    let _ = std::fs::remove_dir_all(&root);
}

/// The digest mismatch is not "changed", but a rejection: the bytes are not the ones stated.
#[test]
fn digest_mismatch_is_refused() {
    let root = scratch("digest");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    copy_tree(&base, &work);
    write(&work, "src/lib.rs", b"pub fn one() -> u8 { 9 }\n");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(dirty_files(verdict), vec!["src/lib.rs".to_string()]);

    let _ = std::fs::remove_dir_all(&root);
}

/// The remote file base is not represented as a pair "path + digest", so it must be
/// an error with a name, not silently disappear from the candidate.
#[test]
fn deleted_base_file_is_refused() {
    let root = scratch("deleted");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    copy_tree(&base, &work);
    std::fs::remove_file(work.join("src/lib.rs")).expect("delete test file");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(dirty_files(verdict), vec!["src/lib.rs".to_string()]);

    let _ = std::fs::remove_dir_all(&root);
}

/// A symlink change is a right, not "nothing happened": the snapshot of the link's text contains the digest, so the text is correct.
/// A symlink change is a right, not "nothing happened": the snapshot of the link's text contains the digest, so the text is correct. `link -> target-b.txt` differs from `link -> target-a.txt`.
#[test]
fn symlink_target_change_is_dirty() {
    let root = scratch("symlink");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "target-a.txt", b"a\n");
    write(&base, "target-b.txt", b"b\n");
    std::os::unix::fs::symlink("target-a.txt", base.join("link")).expect("link to the database");
    copy_tree(&base, &work);
    std::fs::remove_file(work.join("link")).expect("delete the copy of the link");
    std::os::unix::fs::symlink("target-b.txt", work.join("link")).expect("link work");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(dirty_files(verdict), vec!["link".to_string()]);

    let _ = std::fs::remove_dir_all(&root);
}

/// `.git` and the agent's service file — not edits and should not give dirt.
#[test]
fn git_and_harness_files_are_not_false_dirt() {
    let root = scratch("harness");
    let base = root.join("base");
    let work = root.join("work");
    write(&base, "src/lib.rs", b"pub fn one() -> u8 { 1 }\n");
    write(&base, HARNESS_EXTENSION, b"// extension\n");
    write(&base, ".git/HEAD", b"ref: refs/heads/main\n");
    copy_tree(&base, &work);
    write(&work, ".git/HEAD", b"ref: refs/heads/other\n");
    write(&work, ".git/index", b"binary index\n");

    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let verdict = accept_candidate(&work, &snapshot, &[]).expect("candidate check");

    assert_eq!(verdict, CandidateVerdict::Clean);

    let _ = std::fs::remove_dir_all(&root);
}

/// The candidate's path outside the workspace or the service path is not "passed through", but becomes
/// a refusal with the name: absolute, `..`, `.git` and the service file.
#[test]
fn candidate_paths_outside_the_workspace_are_refused() {
    let root = scratch("paths");
    let base = root.join("base");
    let work = root.join("work");
    std::fs::create_dir_all(&base).expect("database directory");
    std::fs::create_dir_all(&work).expect("work directory");
    let snapshot = snapshot_workspace(&base).expect("snapshot of the database");
    let digest = ContentDigest::of(b"x").as_hex().to_string();
    let candidate = [
        "/tmp/outside.rs",
        "src/../escape.rs",
        ".git/config",
        HARNESS_EXTENSION,
    ]
    .map(|path| CandidateFile {
        path: path.to_string(),
        digest: digest.clone(),
    })
    .to_vec();

    let verdict = accept_candidate(&work, &snapshot, &candidate).expect("candidate check");

    assert_eq!(
        dirty_files(verdict),
        vec![
            ".git/config".to_string(),
            "/tmp/outside.rs".to_string(),
            "src/../escape.rs".to_string(),
            HARNESS_EXTENSION.to_string(),
        ]
    );

    let _ = std::fs::remove_dir_all(&root);
}
