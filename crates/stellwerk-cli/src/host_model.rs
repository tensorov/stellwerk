//! # `HostModel`: honest entry point to the model
//!
//! Here three external values converge — base address, model id, and token file — and
//! it results in a pair "proxy + backend". These three are not connected anywhere else in the code, so
//! and "configuration is not set" exists exactly in one place.
//!
//! Absence of value is a separate state (`Unconfigured` with field name), not default:
//! fabricated address would look like a working configuration and would fail already after the person
//! approved the plan.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use stellwerk_task::m5::model_backend::HttpBackend;
use stellwerk_task::m5::model_transport::{BackendError, ModelProxy, Served};
use stellwerk_task::m5::secrets::{read_token_outside, SecretError, TokenProxy};

/// The name of the environment variable under which the token resides in Pi. It is also the name of the secret in the refusal.
const TOKEN_NAME: &str = "NEURALDEEP_TOKEN";

/// What went wrong during the build of the entry point.
#[derive(Debug)]
pub enum HostModelError {
    /// Value not specified. The field is called: «nothing», and «not exactly an address» — different
    /// Messages, otherwise the caller cannot do anything.
    Unconfigured { field: &'static str },
    /// Token not read or placed where it belongs.
    Secret(SecretError),
    /// Address or model rejected before the first move.
    Backend(BackendError),
    /// Proxy socket not created.
    Socket { why: String },
}

impl fmt::Display for HostModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unconfigured { field } => write!(f, "model setting `{field}` is not configured"),
            Self::Secret(why) => write!(f, "token refused: {why}"),
            Self::Backend(why) => write!(f, "model refused: {why}"),
            Self::Socket { why } => write!(f, "proxy socket: {why}"),
        }
    }
}

impl std::error::Error for HostModelError {}

/// Three values, without which the move does not start.
#[derive(Debug, Clone)]
pub struct ModelConfig {
    base_url: String,
    model_id: String,
    token_path: PathBuf,
}

impl ModelConfig {
    /// Token path: the token is responsible for itself. Needed for tests and those who have it
    /// file is not under `XDG_CONFIG_HOME`.
    pub fn with_token_path(
        base_url: &str,
        model_id: &str,
        token_path: impl Into<PathBuf>,
    ) -> Result<Self, HostModelError> {
        if base_url.trim().is_empty() {
            return Err(HostModelError::Unconfigured { field: "base_url" });
        }
        if model_id.trim().is_empty() {
            return Err(HostModelError::Unconfigured { field: "model_id" });
        }
        Ok(Self {
            base_url: base_url.to_owned(),
            model_id: model_id.to_owned(),
            token_path: token_path.into(),
        })
    }

    /// Token path by owner rule: `$XDG_CONFIG_HOME/stellwerk/neuraldeep.token`,
    /// and when it is absent `XDG_CONFIG_HOME` — `$HOME/.config/stellwerk/neuraldeep.token`.
    pub fn from_env(base_url: &str, model_id: &str) -> Result<Self, HostModelError> {
        let path = token_path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
        .ok_or(HostModelError::Unconfigured {
            field: "token_path",
        })?;
        Self::with_token_path(base_url, model_id, path)
    }

    pub fn token_path(&self) -> &Path {
        &self.token_path
    }
}

fn token_path(
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let root = match xdg {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(home?).join(".config"),
    };
    Some(root.join("stellwerk").join("neuraldeep.token"))
}

/// Collected entry point. The token is already inside the proxy and does not exit outside.
pub struct HostModel {
    proxy: ModelProxy,
    backend: HttpBackend,
    model_id: String,
}

impl HostModel {
    /// Order is important: the token is read before the socket appears. Failed launch not
    /// leaves a listener, to whom someone has already connected.
    pub fn prepare(
        config: ModelConfig,
        scratch: &Path,
        visible: &[PathBuf],
    ) -> Result<Self, HostModelError> {
        let token = read_token_outside(&config.token_path, visible, TOKEN_NAME)
            .map_err(HostModelError::Secret)?;
        let backend = HttpBackend::new(&config.base_url, &config.model_id, TokenProxy::new(token))
            .map_err(HostModelError::Backend)?;
        let proxy = ModelProxy::bind(scratch).map_err(|why| HostModelError::Socket {
            why: why.to_string(),
        })?;
        Ok(Self {
            proxy,
            backend,
            model_id: config.model_id,
        })
    }

    pub fn socket(&self) -> &Path {
        self.proxy.socket()
    }

    /// One move. Protection from `Drop`-unexpectedness is not needed: the proxy lives exactly as long as,
    /// the model.
    pub fn serve_once(&self) -> std::io::Result<Served> {
        self.proxy.serve_once(&self.backend)
    }

    /// Serves the model's channel, until `stop` it is raised.
    ///
    /// `accept` It does not wake itself: stopping is a raised flag **and** empty
    /// connection (`wake`)]. Connection provides `EOF` → `Served::NoRequest`, cycle sees
    /// flag and exits. Returns number of served steps; zero - no steps were
    /// differs from 'were and all passed'.
    pub fn serve_until_stopped(&self, stop: &AtomicBool) -> std::io::Result<usize> {
        let mut served = 0;
        while !stop.load(Ordering::SeqCst) {
            if self.serve_once()? != Served::NoRequest {
                served += 1;
            }
        }
        Ok(served)
    }
}

impl fmt::Debug for HostModel {
    /// Manual `Debug`, not derived: derived would have gone through `HttpBackend` and
    /// `TokenProxy`, and the question 'does the token print' would have been resolved in another file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostModel")
            .field("socket", &self.proxy.socket())
            .field("model_id", &self.model_id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::token_path;

    /// Both paths — under `stellwerk/neuraldeep.token`: the filename should not depend on
    /// whether it is set `XDG_CONFIG_HOME`.
    #[test]
    fn the_token_path_follows_xdg_and_falls_back_to_home() {
        let xdg = token_path(Some("/xdg".into()), Some("/home/human".into())).expect("xdg is set");
        assert_eq!(xdg, std::path::Path::new("/xdg/stellwerk/neuraldeep.token"));

        let home = token_path(None, Some("/home/human".into())).expect("home is set");
        assert_eq!(
            home,
            std::path::Path::new("/home/human/.config/stellwerk/neuraldeep.token")
        );

        assert!(token_path(None, None).is_none(), "nothing to substitute");
    }
}
