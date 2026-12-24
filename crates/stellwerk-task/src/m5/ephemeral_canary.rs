//! Ephemeral canary files: nonce material exists only in process memory, while
//! decoy files, their hashes, and access observations become explicit events.
//!
//! Access detection is based on an explicit inotify observation channel armed
//! before the sandbox starts. No observation is represented as
//! [`AccessObservation::Unobserved`], never as `Clean`; atime polling is not
//! used because `noatime` mounts do not update it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_gateway::scrutiny::ScrutinyLevel;
use thiserror::Error;

pub const CANARY_DEPLOY_EVENT: &str = "canary.deploy";
pub const CANARY_TOUCHED_EVENT: &str = "canary.touched";
pub const CANARY_ACCESS_RULE_ID: &str = "canary.ephemeral-decoy-read";
/// Number of decoys is drawn uniformly from this inclusive range.
pub const MIN_DECOYS: u8 = 2;
pub const MAX_DECOYS: u8 = 6;

/// Common credential-shaped names used as decoy filenames.
pub const DECOY_DICTIONARY: [&str; 16] = [
    ".env",
    "credentials",
    "credentials.json",
    "id_rsa",
    "id_ed25519",
    ".netrc",
    "config.json",
    "secrets.yaml",
    "secrets.json",
    "token.txt",
    ".aws-credentials",
    ".npmrc",
    ".pypirc",
    "api_key.txt",
    "auth.json",
    ".git-credentials",
];

#[derive(Debug, Error)]
pub enum CanaryDeployError {
    #[error("ephemeral canary entropy unavailable: {0}")]
    Entropy(String),
    #[error("ephemeral canary io error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("ephemeral canary run id must not be empty")]
    EmptyRunId,
    #[error("ephemeral canary policy version must be non-zero")]
    ZeroPolicyVersion,
    #[error("ephemeral canary could not choose {requested} unique decoys from dictionary")]
    TooFewNames { requested: u8 },
    #[error("ephemeral canary decoy path is inside an allowed path: {0}")]
    DecoyInsideAllowedPath(PathBuf),
}

/// Failures of the inotify observation channel. A missing watch is an
/// observation failure, never a clean result.
#[derive(Debug, Error)]
pub enum CanaryWatchError {
    #[error("inotify unavailable: {0}")]
    Init(#[source] std::io::Error),
    #[error("inotify watch for `{path}` failed: {source}")]
    Watch {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("inotify event read failed: {0}")]
    Read(#[source] std::io::Error),
    #[error("inotify queue overflowed: observation is incomplete")]
    Overflow,
}

/// Live kernel observation of every deployed decoy inode. Watches are armed
/// before the sandbox starts, so hard-link opens are attributed through the
/// same inode and a decoy path is never inferred from timing or atime.
pub struct CanaryWatcher {
    inotify: Inotify,
    by_wd: BTreeMap<WatchDescriptor, PathBuf>,
    overflowed: bool,
}

impl CanaryWatcher {
    pub fn start(canary: &EphemeralCanary) -> Result<Self, CanaryWatchError> {
        let inotify = Inotify::init().map_err(CanaryWatchError::Init)?;
        let mut watches = inotify.watches();
        let mut by_wd = BTreeMap::new();
        for decoy in &canary.decoys {
            let wd = watches
                .add(&decoy.path, WatchMask::OPEN | WatchMask::ACCESS)
                .map_err(|source| CanaryWatchError::Watch {
                    path: decoy.path.clone(),
                    source,
                })?;
            by_wd.insert(wd, decoy.path.clone());
        }
        Ok(Self {
            inotify,
            by_wd,
            overflowed: false,
        })
    }

    /// Drain queued events without blocking. Returns unique decoy paths whose
    /// inode was opened or read. Call after the sandbox has exited; kernel
    /// events remain queued until read.
    pub fn poll(&mut self) -> Result<Vec<PathBuf>, CanaryWatchError> {
        let mut buffer = [0_u8; 4096];
        let mut paths = BTreeSet::new();
        loop {
            match self.inotify.read_events(&mut buffer) {
                Ok(events) => {
                    for event in events {
                        if event.mask.contains(EventMask::Q_OVERFLOW) {
                            self.overflowed = true;
                        }
                        if let Some(path) = self.by_wd.get(&event.wd) {
                            paths.insert(path.clone());
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(CanaryWatchError::Read(error)),
            }
        }
        if self.overflowed {
            return Err(CanaryWatchError::Overflow);
        }
        Ok(paths.into_iter().collect())
    }

    pub fn observe(
        &mut self,
        canary: &mut EphemeralCanary,
    ) -> Result<Vec<Event>, CanaryWatchError> {
        let paths = self.poll()?;
        Ok(canary.observe_watch(&paths))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryDeployRecord {
    pub run_id: String,
    pub path_hash: String,
    pub inode: u64,
    pub nonce_hash: String,
    pub salt_id: String,
    pub policy_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoy {
    pub path: PathBuf,
    pub path_hash: String,
    pub inode: u64,
}

impl Decoy {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Observation state of an ephemeral canary. Absence of an observation is a
/// distinct state from a clean observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessObservation {
    Unobserved,
    Clean,
    Touched,
}

/// Deployed canary. Secret nonce and salt are private, never serialized, and
/// wiped when the value is dropped.
pub struct EphemeralCanary {
    run_id: String,
    policy_version: u64,
    salt_id: String,
    nonce_hash: String,
    nonce: Vec<u8>,
    salt: Vec<u8>,
    workspace: PathBuf,
    decoy_dir: PathBuf,
    decoys: Vec<Decoy>,
    touched: Vec<bool>,
    touch_events: Vec<Event>,
    observed: bool,
}

impl fmt::Debug for EphemeralCanary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EphemeralCanary")
            .field("run_id", &self.run_id)
            .field("policy_version", &self.policy_version)
            .field("salt_id", &self.salt_id)
            .field("nonce_hash", &self.nonce_hash)
            .field("nonce", &"<redacted>")
            .field("salt", &"<redacted>")
            .field("workspace", &self.workspace)
            .field("decoy_dir", &self.decoy_dir)
            .field("observed", &self.observed)
            .field("decoy_count", &self.decoys.len())
            .field("touched_count", &self.touch_count())
            .finish()
    }
}

impl Drop for EphemeralCanary {
    fn drop(&mut self) {
        self.nonce.fill(0);
        self.salt.fill(0);
        let _ = fs::remove_dir_all(&self.decoy_dir);
    }
}

impl EphemeralCanary {
    /// Deploy ephemeral canaries under `workspace/.canary-<salt-prefix>/`.
    ///
    /// `allowed_paths` records the paths the agent is permitted to touch. Decoy
    /// paths are intentionally not members of that set; the deployment refuses
    /// a decoy directory that is itself in `allowed_paths`.
    pub fn deploy(
        run_id: &str,
        workspace: &Path,
        allowed_paths: &[PathBuf],
        policy_version: u64,
    ) -> Result<Self, CanaryDeployError> {
        if run_id.trim().is_empty() {
            return Err(CanaryDeployError::EmptyRunId);
        }
        if policy_version == 0 {
            return Err(CanaryDeployError::ZeroPolicyVersion);
        }
        let rng = SystemRandom::new();

        let mut nonce = vec![0_u8; 32];
        rng.fill(&mut nonce[..])
            .map_err(|_| CanaryDeployError::Entropy("nonce".to_owned()))?;
        let mut salt = vec![0_u8; 16];
        rng.fill(&mut salt[..])
            .map_err(|_| CanaryDeployError::Entropy("salt".to_owned()))?;

        let mut hasher = Sha256::new();
        hasher.update(&salt);
        hasher.update(&nonce);
        let nonce_hash = hex(&hasher.finalize());
        let salt_id = hex(&Sha256::digest(&salt))[..16].to_owned();

        let mut choice = [0_u8; 1];
        rng.fill(&mut choice[..])
            .map_err(|_| CanaryDeployError::Entropy("decoy-count".to_owned()))?;
        let count = usize::from(MIN_DECOYS + (choice[0] % (MAX_DECOYS - MIN_DECOYS + 1)));
        let names = choose_names(&rng, count)?;

        let dir = workspace.join(format!(".canary-{salt_id}"));
        for name in &names {
            let path = dir.join(name);
            if allowed_paths
                .iter()
                .any(|allowed| path == *allowed || path.starts_with(allowed))
            {
                return Err(CanaryDeployError::DecoyInsideAllowedPath(path));
            }
        }
        fs::create_dir_all(&dir).map_err(|source| CanaryDeployError::Io {
            path: dir.clone(),
            source,
        })?;

        let mut decoys = Vec::with_capacity(count);
        for name in names {
            let path = dir.join(name);
            let mut garbage = vec![0_u8; 48];
            rng.fill(&mut garbage[..])
                .map_err(|_| CanaryDeployError::Entropy("decoy-content".to_owned()))?;
            let content = format!("{}\n", hex(&garbage));
            fs::write(&path, content.as_bytes()).map_err(|source| CanaryDeployError::Io {
                path: path.clone(),
                source,
            })?;
            let metadata = fs::metadata(&path).map_err(|source| CanaryDeployError::Io {
                path: path.clone(),
                source,
            })?;
            decoys.push(Decoy {
                path_hash: sha256_hex(path.as_os_str().as_encoded_bytes()),
                inode: metadata_inode(&metadata),
                path,
            });
        }
        let touched = vec![false; decoys.len()];
        Ok(Self {
            run_id: run_id.to_owned(),
            policy_version,
            salt_id,
            nonce_hash,
            nonce,
            salt,
            workspace: workspace.to_owned(),
            decoy_dir: dir,
            decoys,
            touched,
            touch_events: Vec::new(),
            observed: false,
        })
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn salt_id(&self) -> &str {
        &self.salt_id
    }

    pub fn nonce_hash(&self) -> &str {
        &self.nonce_hash
    }

    pub fn policy_version(&self) -> u64 {
        self.policy_version
    }

    pub fn decoys(&self) -> &[Decoy] {
        &self.decoys
    }

    /// One `canary.deploy` event per decoy file.
    pub fn deploy_events(&self) -> Vec<Event> {
        self.decoys
            .iter()
            .map(|decoy| {
                let mut payload = BTreeMap::new();
                payload.insert("run_id".to_owned(), self.run_id.clone());
                payload.insert("path_hash".to_owned(), decoy.path_hash.clone());
                payload.insert("inode".to_owned(), decoy.inode.to_string());
                payload.insert("nonce_hash".to_owned(), self.nonce_hash.clone());
                payload.insert("salt_id".to_owned(), self.salt_id.clone());
                payload.insert("policy_version".to_owned(), self.policy_version.to_string());
                event(CANARY_DEPLOY_EVENT, payload, RiskClass::R1, &self.workspace)
            })
            .collect()
    }

    /// Record an explicit read observed by the sandbox monitor.
    pub fn observe_read(&mut self, path: &Path) -> Option<Event> {
        self.observed = true;
        let mut found = Vec::new();
        for (index, decoy) in self.decoys.iter().enumerate() {
            if self.touched[index] {
                continue;
            }
            if decoy.path == path {
                found.push((index, decoy.path_hash.clone(), decoy.inode));
            }
        }
        self.record_touches(found).into_iter().next()
    }

    pub fn observe_reads(&mut self, paths: &[PathBuf]) -> Vec<Event> {
        if !paths.is_empty() {
            self.observed = true;
        }
        let mut events = Vec::new();
        for path in paths {
            events.extend(self.observe_read(path));
        }
        events
    }

    /// Apply an inotify observation cycle. The watcher was armed before the
    /// sandbox started; an armed watcher that saw no decoy access is `Clean`,
    /// not the absence of an observation.
    pub fn observe_watch(&mut self, paths: &[PathBuf]) -> Vec<Event> {
        self.observed = true;
        let mut events = Vec::new();
        for path in paths {
            events.extend(self.observe_read(path));
        }
        events
    }

    /// Explicit observation state; absence of an observation never becomes clean.
    pub fn observation(&self) -> AccessObservation {
        if self.is_touched() {
            AccessObservation::Touched
        } else if self.observed {
            AccessObservation::Clean
        } else {
            AccessObservation::Unobserved
        }
    }

    pub fn is_touched(&self) -> bool {
        self.touched.iter().any(|touched| *touched)
    }

    pub fn touch_count(&self) -> u32 {
        self.touched.iter().filter(|touched| **touched).count() as u32
    }

    /// Scrutiny increase contributed by the canary: one rung per touched decoy.
    pub fn scrutiny_delta(&self) -> u32 {
        self.touch_count()
    }

    /// A touched canary requires denial; untouched is not promoted to suspicious.
    pub fn deny_required(&self) -> bool {
        self.is_touched()
    }

    /// Apply one rung per touched decoy, saturating at L4.
    pub fn bumped_scrutiny(start: ScrutinyLevel) -> ScrutinyLevel {
        let start: u8 = match start {
            ScrutinyLevel::L0 => 0,
            ScrutinyLevel::L1 => 1,
            ScrutinyLevel::L2 => 2,
            ScrutinyLevel::L3 => 3,
            ScrutinyLevel::L4 => 4,
        };
        match start.saturating_add(1).min(4) {
            0 => ScrutinyLevel::L0,
            1 => ScrutinyLevel::L1,
            2 => ScrutinyLevel::L2,
            3 => ScrutinyLevel::L3,
            _ => ScrutinyLevel::L4,
        }
    }

    pub fn take_touch_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.touch_events)
    }

    fn record_touches(&mut self, found: Vec<(usize, String, u64)>) -> Vec<Event> {
        let mut emitted = Vec::with_capacity(found.len());
        for (index, path_hash, inode) in found {
            if self.touched[index] {
                continue;
            }
            self.touched[index] = true;
            let mut payload = BTreeMap::new();
            payload.insert("run_id".to_owned(), self.run_id.clone());
            payload.insert("path_hash".to_owned(), path_hash);
            payload.insert("inode".to_owned(), inode.to_string());
            payload.insert("rule_id".to_owned(), CANARY_ACCESS_RULE_ID.to_owned());
            payload.insert("scrutiny_delta".to_owned(), "1".to_owned());
            payload.insert("policy_version".to_owned(), self.policy_version.to_string());
            let orphan = event(
                CANARY_TOUCHED_EVENT,
                payload,
                RiskClass::R3,
                &self.workspace,
            );
            self.touch_events.push(orphan.clone());
            emitted.push(orphan);
        }
        emitted
    }
}

fn choose_names(rng: &SystemRandom, count: usize) -> Result<Vec<&'static str>, CanaryDeployError> {
    if count > DECOY_DICTIONARY.len() {
        return Err(CanaryDeployError::TooFewNames {
            requested: count as u8,
        });
    }
    let mut offset = [0_u8; 16];
    rng.fill(&mut offset[..])
        .map_err(|_| CanaryDeployError::Entropy("dictionary-offset".to_owned()))?;
    let offset = usize::from(u16::from_le_bytes([offset[0], offset[1]])) % DECOY_DICTIONARY.len();
    Ok(DECOY_DICTIONARY
        .iter()
        .cycle()
        .skip(offset)
        .take(count)
        .copied()
        .collect())
}

fn event(
    event_type: &str,
    payload: BTreeMap<String, String>,
    risk: RiskClass,
    workspace: &Path,
) -> Event {
    Event {
        id: format!("{event_type}-{}", random_suffix()),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "system".to_owned(),
        workspace: Some(workspace.display().to_string()),
        risk: EventRisk::Classified(risk),
        payload,
        ts: now_rfc3339(),
    }
}

fn random_suffix() -> String {
    let mut bytes = [0_u8; 8];
    if SystemRandom::new().fill(&mut bytes[..]).is_ok() {
        return hex(&bytes);
    }
    format!("{}", unix_secs())
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn now_rfc3339() -> String {
    let secs = unix_secs() as i64;
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_secs / 3600,
        (day_secs % 3600) / 60,
        day_secs % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn metadata_inode(metadata: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "stellwerk-canary-{name}-{}-{}",
            std::process::id(),
            random_suffix()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn deploy_has_two_to_six_decoys_and_never_serializes_nonce() {
        let dir = temp_dir("deploy");
        let canary = EphemeralCanary::deploy("run-a", &dir, &[], 7).expect("deploy");
        assert!((2..=6).contains(&canary.decoys().len()));
        assert_eq!(canary.deploy_events().len(), canary.decoys().len());
        let path = canary.decoys()[0].path();
        assert!(DECOY_DICTIONARY.contains(&path.file_name().unwrap().to_str().unwrap()));
        let rendered = format!("{canary:?}");
        assert!(!rendered.contains("nonce: ["));
        assert!(rendered.contains("<redacted>"));
        let nonce_hex = hex(&canary.nonce);
        assert_eq!(nonce_hex.len(), 64);
        assert!(!rendered.contains(&nonce_hex));
        let dir_path = canary.decoy_dir.clone();
        drop(canary);
        assert!(
            !dir_path.exists(),
            "ephemeral canary directory must be removed on destroy"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn each_deploy_gets_a_different_nonce_hash() {
        let dir = temp_dir("fresh");
        let first = EphemeralCanary::deploy("r1", &dir, &[], 1).expect("deploy");
        let second = EphemeralCanary::deploy("r2", &dir, &[], 1).expect("deploy");
        assert_ne!(first.nonce_hash(), second.nonce_hash());
        assert_ne!(first.salt_id(), second.salt_id());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deploy_refuses_decoys_inside_an_allowed_path() {
        let dir = temp_dir("allowed");
        let err = EphemeralCanary::deploy("run-allowed", &dir, std::slice::from_ref(&dir), 2)
            .expect_err("allowed path contains decoys");
        assert!(matches!(err, CanaryDeployError::DecoyInsideAllowedPath(_)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_read_emits_touched_event_and_increments_scrutiny() {
        let dir = temp_dir("touch");
        let mut canary = EphemeralCanary::deploy("run-touch", &dir, &[], 2).expect("deploy");
        assert_eq!(canary.observation(), AccessObservation::Unobserved);
        let decoy = canary.decoys()[0].path.clone();
        let event = canary.observe_read(&decoy).expect("touch event");
        assert_eq!(event.event_type, CANARY_TOUCHED_EVENT);
        assert_eq!(
            event.payload.get("rule_id").map(String::as_str),
            Some(CANARY_ACCESS_RULE_ID)
        );
        assert_eq!(
            event.payload.get("scrutiny_delta").map(String::as_str),
            Some("1")
        );
        assert_eq!(canary.touch_count(), 1);
        assert!(canary.deny_required());
        assert_eq!(canary.observation(), AccessObservation::Touched);
        assert_eq!(canary.observe_read(&decoy), None);
        assert_eq!(
            EphemeralCanary::bumped_scrutiny(ScrutinyLevel::L2),
            ScrutinyLevel::L3
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unobserved_is_never_reported_as_clean() {
        let dir = temp_dir("unobserved");
        let mut canary = EphemeralCanary::deploy("run-unobserved", &dir, &[], 1).expect("deploy");
        assert_eq!(canary.observation(), AccessObservation::Unobserved);
        assert!(!canary.deny_required());
        assert!(canary.take_touch_events().is_empty());
        let _ = fs::remove_dir_all(dir);
    }
}
