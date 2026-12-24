//! Workspace snapshots: a deterministic manifest of relative paths, SHA-256 and
//! mode plus a full copy of each file's bytes, and symlink paths with their raw
//! targets. Restore recreates symlinks without following them and refuses paths
//! that would escape the destination root.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const WORKSPACE_SNAPSHOT_VERSION: &str = "stellwerk.workspace-snapshot.v1";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceSnapshot {
    pub version: String,
    pub files: Vec<SnapshotFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symlinks: Vec<SnapshotSymlink>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotFile {
    pub path: String,
    pub sha256: String,
    pub mode: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotSymlink {
    pub path: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("snapshot file `{0}` is missing")]
    MissingFile(String),
    #[error("snapshot does not support {kind} at `{path}`")]
    Unsupported { path: String, kind: String },
    #[error("snapshot path `{0}` is invalid")]
    InvalidPath(String),
    #[error("snapshot checksum mismatch for `{path}`")]
    HashMismatch { path: String },
    #[error("snapshot manifest `{0}` is invalid")]
    InvalidManifest(String),
    #[error("snapshot I/O at `{path}`: {message}")]
    Io { path: String, message: String },
}

pub fn create_snapshot(root: &Path) -> Result<WorkspaceSnapshot, SnapshotError> {
    let meta = fs::metadata(root).map_err(|err| not_found(root, err))?;
    if !meta.is_dir() {
        return Err(unsupported(root, "not a directory"));
    }
    let mut files = Vec::new();
    let mut symlinks = Vec::new();
    walk(root, root, &mut files, &mut symlinks)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    symlinks.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorkspaceSnapshot {
        version: WORKSPACE_SNAPSHOT_VERSION.into(),
        files,
        symlinks,
    })
}

fn walk(
    root: &Path,
    dir: &Path,
    files: &mut Vec<SnapshotFile>,
    symlinks: &mut Vec<SnapshotSymlink>,
) -> Result<(), SnapshotError> {
    for entry in fs::read_dir(dir).map_err(|err| io_error(dir, err))? {
        let path = entry.map_err(|err| io_error(dir, err))?.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| io_error(&path, err))?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(&path).map_err(|err| io_error(&path, err))?;
            let target = target
                .to_str()
                .ok_or_else(|| SnapshotError::InvalidPath(path.display().to_string()))?;
            symlinks.push(SnapshotSymlink {
                path: rel_path(root, &path)?,
                target: target.to_owned(),
            });
        } else if kind.is_dir() {
            walk(root, &path, files, symlinks)?;
        } else if kind.is_file() {
            let bytes = fs::read(&path).map_err(|err| not_found(&path, err))?;
            files.push(SnapshotFile {
                path: rel_path(root, &path)?,
                sha256: super::sha256_hex(&bytes),
                mode: mode_of(&meta),
                bytes,
            });
        } else {
            return Err(unsupported(&path, "not a regular file"));
        }
    }
    Ok(())
}

fn rel_path(root: &Path, path: &Path) -> Result<String, SnapshotError> {
    path.strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .filter(|rel| !rel.is_empty() && !rel.contains('\\'))
        .map(str::to_owned)
        .ok_or_else(|| SnapshotError::InvalidPath(path.display().to_string()))
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_meta: &fs::Metadata) -> u32 {
    0o644
}

pub fn validate_snapshot(snapshot: &WorkspaceSnapshot) -> Result<(), SnapshotError> {
    if snapshot.version != WORKSPACE_SNAPSHOT_VERSION {
        return Err(SnapshotError::InvalidManifest(snapshot.version.clone()));
    }
    let mut paths = BTreeSet::new();
    for file in &snapshot.files {
        if !is_normal(&file.path) {
            return Err(SnapshotError::InvalidPath(file.path.clone()));
        }
        if !paths.insert(file.path.as_str()) {
            return Err(SnapshotError::InvalidManifest(format!(
                "duplicate path `{}`",
                file.path
            )));
        }
        if super::sha256_hex(&file.bytes) != file.sha256 {
            return Err(SnapshotError::HashMismatch {
                path: file.path.clone(),
            });
        }
    }
    for symlink in &snapshot.symlinks {
        if !is_normal(&symlink.path) || symlink.target.is_empty() || symlink.target.contains('\0') {
            return Err(SnapshotError::InvalidPath(symlink.path.clone()));
        }
        if !paths.insert(symlink.path.as_str()) {
            return Err(SnapshotError::InvalidManifest(format!(
                "duplicate path `{}`",
                symlink.path
            )));
        }
    }
    let sorted: Vec<&str> = paths.into_iter().collect();
    for pair in sorted.windows(2) {
        if pair[1].starts_with(pair[0]) && pair[1].as_bytes().get(pair[0].len()) == Some(&b'/') {
            return Err(SnapshotError::InvalidManifest(format!(
                "path `{}` is nested under `{}`",
                pair[1], pair[0]
            )));
        }
    }
    Ok(())
}

fn is_normal(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

pub fn restore_snapshot(snapshot: &WorkspaceSnapshot, root: &Path) -> Result<(), SnapshotError> {
    validate_snapshot(snapshot)?;
    if root.as_os_str().is_empty() || root == Path::new("/") {
        return Err(unsupported(root, "invalid restore root"));
    }
    let existed = match fs::symlink_metadata(root) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(unsupported(root, "symlink")),
        Ok(meta) if !meta.is_dir() => return Err(unsupported(root, "not a directory")),
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(io_error(root, err)),
    };
    if existed {
        for file in &snapshot.files {
            prepare_target(root, &file.path)?;
        }
    }
    let parent = root
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
    let name = root
        .file_name()
        .ok_or_else(|| unsupported(root, "invalid restore root"))?
        .to_string_lossy();
    let tag = restore_tag();
    let staging = parent.join(format!(".{name}.restore-{tag}"));
    let backup = parent.join(format!(".{name}.backup-{tag}"));
    remove_any(&staging)?;
    remove_any(&backup)?;
    fs::create_dir_all(&staging).map_err(|err| io_error(&staging, err))?;
    if let Err(err) = write_staged(snapshot, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    if existed {
        if let Err(err) = fs::rename(root, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(io_error(root, err));
        }
    }
    if let Err(err) = fs::rename(&staging, root) {
        if existed {
            let _ = fs::rename(&backup, root);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(io_error(root, err));
    }
    if existed {
        fs::remove_dir_all(&backup).map_err(|err| io_error(&backup, err))?;
    }
    Ok(())
}

fn write_staged(snapshot: &WorkspaceSnapshot, staging: &Path) -> Result<(), SnapshotError> {
    for file in &snapshot.files {
        let target = staging.join(&file.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        fs::write(&target, &file.bytes).map_err(|err| io_error(&target, err))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(file.mode & 0o7777))
                .map_err(|err| io_error(&target, err))?;
        }
    }
    for symlink in &snapshot.symlinks {
        let target = staging.join(&symlink.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&symlink.target, &target)
            .map_err(|err| io_error(&target, err))?;
        #[cfg(not(unix))]
        return Err(unsupported(&target, "symlink"));
    }
    Ok(())
}

fn restore_tag() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn remove_any(path: &Path) -> Result<(), SnapshotError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            fs::remove_dir_all(path).map_err(|err| io_error(path, err))
        }
        Ok(_) => fs::remove_file(path).map_err(|err| io_error(path, err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error(path, err)),
    }
}

fn prepare_target(root: &Path, rel: &str) -> Result<PathBuf, SnapshotError> {
    let target = root.join(rel);
    let mut current = target.parent();
    while let Some(dir) = current {
        if dir == root {
            break;
        }
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(unsupported(dir, "symlink")),
            Ok(meta) if !meta.is_dir() => return Err(unsupported(dir, "not a directory")),
            _ => {}
        }
        current = dir.parent();
    }
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(unsupported(&target, "symlink")),
        Ok(meta) if meta.is_dir() => return Err(unsupported(&target, "directory")),
        _ => {}
    }
    Ok(target)
}

fn not_found(path: &Path, err: std::io::Error) -> SnapshotError {
    if err.kind() == std::io::ErrorKind::NotFound {
        SnapshotError::MissingFile(path.display().to_string())
    } else {
        io_error(path, err)
    }
}

fn io_error(path: &Path, err: std::io::Error) -> SnapshotError {
    let (path, message) = (path.display().to_string(), err.to_string());
    SnapshotError::Io { path, message }
}

fn unsupported(path: &Path, kind: &str) -> SnapshotError {
    let (path, kind) = (path.display().to_string(), kind.to_owned());
    SnapshotError::Unsupported { path, kind }
}
