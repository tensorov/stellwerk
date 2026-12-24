//! Local receipt signing key and trusted public keyset management.
//!
//! Private key material stays in `$XDG_CONFIG_HOME/stellwerk/receipt.key` (or
//! `$HOME/.config/stellwerk/receipt.key`). Trusted public keys live in
//! `$HOME/.local/share/stellwerk/keys/<kid>.pub`; a missing public key is
//! `KeyMissing`, never a reason to skip signature verification.

use std::path::PathBuf;

use stellwerk_task::receipt::{trusted_keys_dir, ReceiptSigningKey, SigningError, TrustedKeyStore};

pub struct LocalKey {
    pub key: ReceiptSigningKey,
    pub kid: String,
    pub private_path: PathBuf,
    pub public_path: PathBuf,
}

fn signing_key_path() -> Result<PathBuf, SigningError> {
    let root = match std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
            .ok_or_else(|| {
                SigningError::KeyStore(
                    "neither XDG_CONFIG_HOME nor HOME is set; cannot place receipt.key".to_owned(),
                )
            })?,
    };
    Ok(root.join("stellwerk").join("receipt.key"))
}

/// Load the local signing key, generating it on first use, and ensure its
/// public half is present in the trusted keyset.
pub fn ensure_local_signing_key() -> Result<LocalKey, SigningError> {
    let private_path = signing_key_path()?;
    if !private_path.exists() {
        if let Some(parent) = private_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                SigningError::KeyStore(format!("create {}: {err}", parent.display()))
            })?;
        }
        ReceiptSigningKey::generate(&private_path)?;
    }
    let key = ReceiptSigningKey::load(&private_path)?;
    let store = TrustedKeyStore::default_location()?;
    let (kid, public_path) = store.register(&key.public_key())?;
    Ok(LocalKey {
        key,
        kid,
        private_path,
        public_path,
    })
}

pub fn trusted_store() -> Result<TrustedKeyStore, SigningError> {
    let dir = trusted_keys_dir()?;
    Ok(TrustedKeyStore::new(dir))
}
