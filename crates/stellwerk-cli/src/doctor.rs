//! `stellwerk doctor`: onboarding checks with explicit states and concrete hints.
//!
//! Missing host tools or model settings are reported as actionable states, not as
//! hidden defaults. `doctor --fix` creates the local policy and receipt signing
//! key under the XDG config directory; it never invents a model token.
use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use stellwerk_task::receipt::{ReceiptSigningKey, SigningError};
use stellwerk_task::runner::PolicyManifest;

const DEFAULT_POLICY: &str = include_str!("../../../policy.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckState {
    Ok,
    Missing,
    Unsupported,
    NeedsModel,
}

impl fmt::Display for CheckState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ok => "Ok",
            Self::Missing => "Missing",
            Self::Unsupported => "Unsupported",
            Self::NeedsModel => "needs-model",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    name: &'static str,
    state: CheckState,
    detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UiError {
    UnsupportedPolicyFile { path: PathBuf, detail: String },
    UnsupportedSigningKey { path: PathBuf, detail: String },
    FixFailed { path: PathBuf, detail: String },
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPolicyFile { path, detail } => write!(
                f,
                "unsupported_policy_file[path={}]: {detail}",
                path.display()
            ),
            Self::UnsupportedSigningKey { path, detail } => write!(
                f,
                "unsupported_signing_key[path={}]: {detail}",
                path.display()
            ),
            Self::FixFailed { path, detail } => {
                write!(f, "fix_failed[path={}]: {detail}", path.display())
            }
        }
    }
}

impl std::error::Error for UiError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DoctorReport {
    checks: Vec<Check>,
    errors: Vec<UiError>,
}

impl DoctorReport {
    pub(crate) fn render(&self) -> String {
        let mut out = String::new();
        for check in &self.checks {
            let _ = writeln!(out, "{}: {} ({})", check.name, check.state, check.detail);
        }
        out
    }

    pub(crate) fn errors(&self) -> &[UiError] {
        &self.errors
    }
}

#[derive(Debug, Default)]
struct Env {
    path: Option<OsString>,
    home: Option<OsString>,
    xdg_config: Option<OsString>,
    pi_bin: Option<OsString>,
    extension: Option<OsString>,
    policy: Option<OsString>,
    base_url: Option<OsString>,
    model_id: Option<OsString>,
    token_file: Option<OsString>,
}

impl Env {
    fn from_process() -> Self {
        let get = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            path: std::env::var_os("PATH"),
            home: get("HOME"),
            xdg_config: get("XDG_CONFIG_HOME"),
            pi_bin: get("PI_BIN"),
            extension: get("STELLWERK_PI_EXTENSION"),
            policy: get("STELLWERK_POLICY"),
            base_url: get("STELLWERK_MODEL_BASE_URL"),
            model_id: get("STELLWERK_MODEL_ID"),
            token_file: get("STELLWERK_MODEL_TOKEN_FILE"),
        }
    }
}

struct Paths {
    policy: PathBuf,
    signing_key: PathBuf,
    public_key: PathBuf,
    token: Option<PathBuf>,
}

fn config_root(env: &Env) -> Option<PathBuf> {
    match &env.xdg_config {
        Some(value) => Some(PathBuf::from(value)),
        None => env
            .home
            .as_ref()
            .map(|home| PathBuf::from(home).join(".config")),
    }
}

fn resolve_paths(policy: Option<&Path>, env: &Env) -> Paths {
    let config = config_root(env).map(|root| root.join("stellwerk"));
    let policy_path = if let Some(path) = policy {
        path.to_path_buf()
    } else if let Some(path) = &env.policy {
        PathBuf::from(path)
    } else if let Some(dir) = &config {
        dir.join("policy.toml")
    } else {
        PathBuf::from("policy.toml")
    };
    let key_dir = config.unwrap_or_else(|| PathBuf::from("."));
    Paths {
        policy: policy_path,
        signing_key: key_dir.join("receipt.key"),
        public_key: key_dir.join("receipt.pub"),
        token: env
            .token_file
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| config_root(env).map(|root| root.join("stellwerk").join("model.token"))),
    }
}

/// Create the default policy and local receipt signing key under XDG config.
/// Existing files are validated, never overwritten.
pub(crate) fn fix(policy: Option<&Path>) -> Result<Vec<String>, UiError> {
    let env = Env::from_process();
    let paths = resolve_paths(policy, &env);
    let mut notes = Vec::new();

    if paths.policy.exists() {
        validate_policy(&paths.policy)?;
    } else {
        write_file(
            &paths.policy,
            DEFAULT_POLICY.as_bytes(),
            &paths.policy,
            "create default policy",
        )?;
        notes.push(format!("created {}", paths.policy.display()));
    }

    if paths.signing_key.exists() {
        let key = ReceiptSigningKey::load(&paths.signing_key).map_err(|err| match err {
            SigningError::InvalidKey(detail) => UiError::UnsupportedSigningKey {
                path: paths.signing_key.clone(),
                detail,
            },
            other => UiError::UnsupportedSigningKey {
                path: paths.signing_key.clone(),
                detail: other.to_string(),
            },
        })?;
        ensure_public_key(&paths, &key, &mut notes)?;
    } else {
        if let Some(parent) = paths.signing_key.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| UiError::FixFailed {
                    path: paths.signing_key.clone(),
                    detail: format!("create key directory {}: {err}", parent.display()),
                })?;
            }
        }
        let key =
            ReceiptSigningKey::generate(&paths.signing_key).map_err(|err| UiError::FixFailed {
                path: paths.signing_key.clone(),
                detail: err.to_string(),
            })?;
        notes.push(format!("created {}", paths.signing_key.display()));
        ensure_public_key(&paths, &key, &mut notes)?;
    }

    Ok(notes)
}

fn validate_policy(path: &Path) -> Result<(), UiError> {
    let raw = std::fs::read_to_string(path).map_err(|err| UiError::UnsupportedPolicyFile {
        path: path.to_path_buf(),
        detail: format!("unreadable ({err})"),
    })?;
    PolicyManifest::parse(&raw).map_err(|_| UiError::UnsupportedPolicyFile {
        path: path.to_path_buf(),
        detail: format!("{} is not a valid policy manifest", path.display()),
    })?;
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8], error_path: &Path, action: &str) -> Result<(), UiError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| UiError::FixFailed {
                path: error_path.to_path_buf(),
                detail: format!("{action}: {}: {err}", parent.display()),
            })?;
        }
    }
    std::fs::write(path, bytes).map_err(|err| UiError::FixFailed {
        path: error_path.to_path_buf(),
        detail: format!("{action}: {err}"),
    })
}

fn ensure_public_key(
    paths: &Paths,
    key: &ReceiptSigningKey,
    notes: &mut Vec<String>,
) -> Result<(), UiError> {
    if paths.public_key.exists() {
        return Ok(());
    }
    let mut line = String::new();
    for byte in key.public_key().as_bytes() {
        let _ = write!(line, "{byte:02x}");
    }
    line.push('\n');
    write_file(
        &paths.public_key,
        line.as_bytes(),
        &paths.public_key,
        "write public key",
    )?;
    notes.push(format!("created {}", paths.public_key.display()));
    Ok(())
}

pub(crate) fn diagnose(policy: Option<&Path>) -> DoctorReport {
    let env = Env::from_process();
    let paths = resolve_paths(policy, &env);

    let bwrap = probe("bwrap", &["bwrap"], env.path.as_deref());
    let userns = check_userns();
    let git = probe("git", &["git"], env.path.as_deref());
    let pi = check_pi(env.pi_bin.as_deref(), env.home.as_deref());
    let extension = check_extension(env.extension.as_deref());
    let policy_check = check_policy(&paths.policy);
    let endpoint = check_endpoint(&env);
    let keys = check_keys(&paths.signing_key);
    let token = check_token(paths.token.as_deref());

    let model_missing: Vec<&str> = [&pi, &extension, &token, &endpoint]
        .into_iter()
        .filter(|check| check.state != CheckState::Ok)
        .map(|check| check.name)
        .collect();
    let model = if model_missing.is_empty() {
        check("model", CheckState::Ok, endpoint.detail.clone())
    } else {
        check(
            "model",
            CheckState::NeedsModel,
            format!(
                "{} missing; `stellwerk --demo` still works offline",
                model_missing.join(", ")
            ),
        )
    };

    let checks = vec![
        bwrap,
        userns,
        git,
        pi,
        extension,
        policy_check.clone(),
        endpoint,
        keys.clone(),
        token,
        model,
    ];

    let mut errors = Vec::new();
    if policy_check.state == CheckState::Unsupported {
        errors.push(UiError::UnsupportedPolicyFile {
            path: paths.policy.clone(),
            detail: policy_check.detail.clone(),
        });
    }
    if keys.state == CheckState::Unsupported {
        errors.push(UiError::UnsupportedSigningKey {
            path: paths.signing_key.clone(),
            detail: keys.detail.clone(),
        });
    }
    DoctorReport { checks, errors }
}

fn check(name: &'static str, state: CheckState, detail: impl Into<String>) -> Check {
    Check {
        name,
        state,
        detail: detail.into(),
    }
}

enum Lookup {
    Found,
    Unsupported(PathBuf),
    Missing,
}

fn probe(name: &'static str, programs: &[&str], path_env: Option<&std::ffi::OsStr>) -> Check {
    let mut unusable = None;
    let missing: Vec<_> = programs
        .iter()
        .filter_map(|program| match find_on_path(program, path_env) {
            Lookup::Found => None,
            Lookup::Unsupported(path) => {
                unusable = Some(path);
                None
            }
            Lookup::Missing => Some(*program),
        })
        .collect();
    if !missing.is_empty() {
        let hint = match name {
            "bwrap" => "install bubblewrap (`sudo apt-get install bubblewrap` or `sudo pacman -S bubblewrap`)",
            "git" => "install git (`sudo apt-get install git` or `sudo pacman -S git`)",
            _ => "install the tool or fix `PATH`",
        };
        return check(
            name,
            CheckState::Missing,
            format!("not found on PATH: {}; hint: {hint}", missing.join(", ")),
        );
    }
    if let Some(path) = unusable {
        return check(
            name,
            CheckState::Unsupported,
            format!(
                "found but not executable: {}; hint: `chmod +x {}` or replace it",
                path.display(),
                path.display()
            ),
        );
    }
    check(
        name,
        CheckState::Ok,
        format!("{} on PATH", programs.join(", ")),
    )
}

fn find_on_path(program: &str, path_env: Option<&std::ffi::OsStr>) -> Lookup {
    let Some(path) = path_env else {
        return Lookup::Missing;
    };
    let mut unusable = None;
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Lookup::Found;
        }
        if unusable.is_none() && candidate.exists() {
            unusable = Some(candidate);
        }
    }
    unusable.map_or(Lookup::Missing, Lookup::Unsupported)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && path
            .metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

fn check_userns() -> Check {
    let clone_flag = std::fs::read_to_string("/proc/sys/kernel/unprivileged_userns_clone")
        .ok()
        .map(|value| value.trim().to_owned());
    let max_ns = std::fs::read_to_string("/proc/sys/user/max_user_namespaces")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok());
    let clone_disabled = clone_flag.as_deref() == Some("0");
    let max_zero = max_ns == Some(0);
    if clone_disabled || max_zero {
        return check(
            "kernel.userns",
            CheckState::Unsupported,
            "unprivileged user namespaces are disabled; hint: enable `user.max_user_namespaces` and `kernel.unprivileged_userns_clone=1` (or run on a host where they are enabled)",
        );
    }
    if clone_flag.is_some() || max_ns.is_some_and(|max| max > 0) {
        let detail = match (clone_flag.as_deref(), max_ns) {
            (Some(flag), Some(max)) => {
                format!("unprivileged_userns_clone={flag} max_user_namespaces={max}")
            }
            (Some(flag), None) => format!("unprivileged_userns_clone={flag}"),
            (None, Some(max)) => format!("max_user_namespaces={max}"),
            (None, None) => unreachable!(),
        };
        check("kernel.userns", CheckState::Ok, detail)
    } else {
        check(
            "kernel.userns",
            CheckState::Unsupported,
            "cannot read user-namespace sysctls; hint: check `/proc/sys/user/max_user_namespaces` on the host",
        )
    }
}

fn check_pi(pi_bin: Option<&std::ffi::OsStr>, home: Option<&std::ffi::OsStr>) -> Check {
    let path = match (pi_bin, home) {
        (Some(path), _) => PathBuf::from(path),
        (None, Some(home)) => PathBuf::from(home).join(".pi/agent/bin/pi"),
        (None, None) => {
            return check(
                "pi",
                CheckState::NeedsModel,
                "PI_BIN and HOME are unset; hint: set `PI_BIN=/path/to/pi`",
            )
        }
    };
    if is_executable(&path) {
        return check("pi", CheckState::Ok, path.display().to_string());
    }
    let why = if path.exists() {
        "found but not executable"
    } else {
        "not found"
    };
    check(
        "pi",
        CheckState::NeedsModel,
        format!(
            "{why}: {}; hint: set `PI_BIN={}` to an executable Pi 1.0.2 (or install it at `$HOME/.pi/agent/bin/pi`)",
            path.display(),
            path.display()
        ),
    )
}

fn check_extension(extension: Option<&std::ffi::OsStr>) -> Check {
    let Some(path) = extension else {
        return check(
            "extension",
            CheckState::NeedsModel,
            "STELLWERK_PI_EXTENSION is unset; hint: `export STELLWERK_PI_EXTENSION=/absolute/path/to/stellwerk_transport.ts`",
        );
    };
    let path = PathBuf::from(path);
    let (state, detail) = if path.is_file() {
        (CheckState::Ok, path.display().to_string())
    } else {
        (
            CheckState::NeedsModel,
            format!(
                "{} is not a file; hint: `export STELLWERK_PI_EXTENSION=/absolute/path/to/stellwerk_transport.ts`",
                path.display()
            ),
        )
    };
    check("extension", state, detail)
}

fn check_policy(path: &Path) -> Check {
    let (state, detail) = match std::fs::read_to_string(path) {
        Ok(raw) => match PolicyManifest::parse(&raw) {
            Ok(m) => (
                CheckState::Ok,
                format!(
                    "{} id={} version={}",
                    path.display(),
                    m.policy_id,
                    m.version
                ),
            ),
            Err(_) => (
                CheckState::Unsupported,
                format!("{} is not a valid policy manifest", path.display()),
            ),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (
            CheckState::Missing,
            format!(
                "{} not found; hint: run `stellwerk doctor --fix` or set `STELLWERK_POLICY`",
                path.display()
            ),
        ),
        Err(err) => (
            CheckState::Unsupported,
            format!("{} unreadable ({})", path.display(), err.kind()),
        ),
    };
    check("policy", state, detail)
}

fn check_endpoint(env: &Env) -> Check {
    let base_url = env.base_url.as_deref().and_then(|value| value.to_str());
    let model_id = env.model_id.as_deref().and_then(|value| value.to_str());
    match (base_url, model_id) {
        (Some(""), _) | (_, Some("")) => check(
            "endpoint",
            CheckState::Unsupported,
            "empty model setting; set `STELLWERK_MODEL_BASE_URL` and `STELLWERK_MODEL_ID`"
                .to_string(),
        ),
        (Some(base_url), Some(model_id))
            if base_url.starts_with("http://") || base_url.starts_with("https://") =>
        {
            check(
                "endpoint",
                CheckState::Ok,
                format!("{base_url} model={model_id}"),
            )
        }
        (Some(_), Some(_)) => check(
            "endpoint",
            CheckState::Unsupported,
            "model base URL must start with http:// or https://".to_string(),
        ),
        (None, None) => check(
            "endpoint",
            CheckState::NeedsModel,
            "set `STELLWERK_MODEL_BASE_URL` and `STELLWERK_MODEL_ID`".to_string(),
        ),
        (None, Some(_)) => check(
            "endpoint",
            CheckState::NeedsModel,
            "set `STELLWERK_MODEL_BASE_URL`".to_string(),
        ),
        (Some(_), None) => check(
            "endpoint",
            CheckState::NeedsModel,
            "set `STELLWERK_MODEL_ID`".to_string(),
        ),
    }
}

fn check_keys(path: &Path) -> Check {
    let (state, detail) = match ReceiptSigningKey::load(path) {
        Ok(_) => (CheckState::Ok, path.display().to_string()),
        Err(SigningError::KeyUnavailable(_)) => (
            CheckState::Missing,
            format!(
                "{} not found; hint: run `stellwerk doctor --fix` to create a local receipt key",
                path.display()
            ),
        ),
        Err(err) => (
            CheckState::Unsupported,
            format!("{} invalid: {err}", path.display()),
        ),
    };
    check("keys", state, detail)
}

fn check_token(path: Option<&Path>) -> Check {
    let Some(path) = path else {
        return check(
            "token",
            CheckState::NeedsModel,
            "HOME and XDG_CONFIG_HOME are unset; hint: set `XDG_CONFIG_HOME` or `HOME`",
        );
    };
    match std::fs::read_to_string(path) {
        Ok(raw) if raw.trim().is_empty() => check(
            "token",
            CheckState::NeedsModel,
            format!(
                "{} is empty; hint: write a model token to that file and `chmod 600` it",
                path.display()
            ),
        ),
        Ok(_) => check("token", CheckState::Ok, path.display().to_string()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => check(
            "token",
            CheckState::NeedsModel,
            format!(
                "{} not found; hint: write your model token to that file and `chmod 600` it",
                path.display()
            ),
        ),
        Err(err) => check(
            "token",
            CheckState::NeedsModel,
            format!(
                "{} unreadable ({}); hint: fix permissions or recreate it",
                path.display(),
                err.kind()
            ),
        ),
    }
}
