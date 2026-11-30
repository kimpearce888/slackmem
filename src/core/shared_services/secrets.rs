//! Linux Secret Service wrapper (PSD 5.3, PRD 7.2–7.3).
//!
//! Slack tokens (`xoxc-`), cookies (`xoxd-`), provider API keys and the
//! 32-byte SQLCipher master key live exclusively in the Linux Secret Service
//! (GNOME Keyring / KDE KWallet) through `oo7`, under the application ID
//! `io.slackmem.SlackMem`. Secrets are never written to `config.toml`,
//! stdout, or logs: [`SecretValue`] is zeroized on drop and redacts `Debug`.
//!
//! [`InMemorySecretStore`] is the mandated in-memory mock used by offline
//! unit tests (and as a last-resort fallback in headless CI so the rest of
//! the application can still boot without a session keyring).

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use thiserror::Error;
use tokio::sync::Mutex;

/// Secret Service item attribute: owning application (PSD 5.3).
pub const APPLICATION_ATTR: &str = "application";
/// Secret Service item attribute: SlackMem schema key (PSD 5.3).
pub const KEY_ATTR: &str = "key";
/// Secret Service application namespace for every SlackMem secret (PSD 5.3).
pub const APPLICATION_ID: &str = "io.slackmem.SlackMem";

/// Canonical `key` attribute value for the SQLCipher master key (PSD 5.3).
pub const DB_MASTER_KEY: &str = "db_master_key";

/// Canonical `key` attribute value for a workspace `xoxc-` session token.
#[allow(dead_code)] // consumed by collection.cdp_auth (P2-04) and the sync features
pub fn slack_xoxc_key(workspace_id: &str) -> String {
    format!("slack_xoxc:{workspace_id}")
}

/// Canonical `key` attribute value for a workspace `xoxd-` session cookie.
#[allow(dead_code)] // consumed by collection.cdp_auth (P2-04) and the sync features
pub fn slack_xoxd_key(workspace_id: &str) -> String {
    format!("slack_xoxd:{workspace_id}")
}

/// Canonical `key` attribute value for an LLM provider Bearer token.
#[allow(dead_code)] // consumed by llm_providers presets (P1-07/P1-08)
pub fn llm_api_key_key(provider_id: &str) -> String {
    format!("llm_api_key:{provider_id}")
}

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("Secret Service failure: {0}")]
    Oo7(#[from] oo7::Error),
    #[error("stored secret is not valid UTF-8")]
    InvalidUtf8,
    #[error("CSPRNG failure: {0}")]
    Random(#[from] getrandom::Error),
}

/// A secret string that is wiped from memory on drop and never rendered by
/// `Debug`/`Display` (PRD 7.3 secret hygiene).
pub struct SecretValue {
    inner: String,
}

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            inner: value.into(),
        }
    }

    /// Explicitly expose the secret. Every call site is a security-relevant
    /// boundary (keyring store, `PRAGMA key`, HTTP auth header).
    pub fn expose(&self) -> &str {
        &self.inner
    }
}

impl Clone for SecretValue {
    fn clone(&self) -> Self {
        Self::new(self.inner.clone())
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([REDACTED])")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Drop for SecretValue {
    fn drop(&mut self) {
        // Volatile zeroization so the optimizer cannot elide the wipe.
        unsafe {
            for byte in self.inner.as_mut_vec() {
                std::ptr::write_volatile(byte, 0);
            }
        }
    }
}

/// Generate the 64-char hex encoding of a 32-byte CSPRNG SQLCipher master key
/// (PSD 5.3: passed to `PRAGMA key = "x'<hex>'"`).
pub fn generate_master_key() -> Result<SecretValue, SecretError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    debug_assert_eq!(hex.len(), 64);
    Ok(SecretValue::new(hex))
}

/// Storage backend for SlackMem secrets (PSD 5.3).
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Store (or atomically replace) the value for a canonical key.
    async fn set(&self, key: &str, value: SecretValue) -> Result<(), SecretError>;

    /// Fetch the value for a canonical key; `None` when absent.
    async fn get(&self, key: &str) -> Result<Option<SecretValue>, SecretError>;

    /// Remove the canonical key. Idempotent.
    #[allow(dead_code)] // consumed by P6-01 data-wipe and P2-04 re-auth flows
    async fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// Which backend backs the active [`SecretStore`]; surfaced in the UI status
/// card and logs (never the secret values themselves).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretsBackend {
    /// Linux Secret Service via `oo7` (GNOME Keyring / KDE KWallet).
    LinuxSecretService,
    /// In-memory mock — tests and headless fallback only. Secrets do NOT
    /// survive process exit in this mode.
    InMemory,
}

impl fmt::Display for SecretsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LinuxSecretService => f.write_str("linux-secret-service"),
            Self::InMemory => f.write_str("in-memory"),
        }
    }
}

/// In-memory [`SecretStore`] — the PSD-mandated test mock.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    items: Mutex<HashMap<String, SecretValue>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SecretStore for InMemorySecretStore {
    async fn set(&self, key: &str, value: SecretValue) -> Result<(), SecretError> {
        self.items.lock().await.insert(key.to_string(), value);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(self.items.lock().await.get(key).cloned())
    }

    #[allow(dead_code)] // consumed by P6-01 data-wipe and P2-04 re-auth flows
    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.items.lock().await.remove(key);
        Ok(())
    }
}

/// [`SecretStore`] backed by the Linux Secret Service via `oo7` (PSD 5.3).
///
/// Every item carries `application = "io.slackmem.SlackMem"` plus the schema
/// `key`, so items are namespaced per application exactly as the spec table
/// requires and unrelated applications never observe SlackMem secrets.
#[derive(Debug)]
pub struct Oo7SecretStore {
    keyring: oo7::Keyring,
}

impl Oo7SecretStore {
    /// Open the user's default Secret Service collection.
    pub async fn open() -> Result<Self, SecretError> {
        let keyring = oo7::Keyring::new().await?;
        Ok(Self { keyring })
    }

    fn attributes(key: &str) -> HashMap<String, String> {
        HashMap::from([
            (APPLICATION_ATTR.to_string(), APPLICATION_ID.to_string()),
            (KEY_ATTR.to_string(), key.to_string()),
        ])
    }
}

#[async_trait]
impl SecretStore for Oo7SecretStore {
    async fn set(&self, key: &str, value: SecretValue) -> Result<(), SecretError> {
        self.keyring
            .create_item(
                &format!("SlackMem {key}"),
                &Self::attributes(key),
                oo7::Secret::text(value.expose()),
                true, // replace existing item (re-auth lifecycle, PSD 5.3)
            )
            .await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<SecretValue>, SecretError> {
        let items = self.keyring.search_items(&Self::attributes(key)).await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        let secret = item.secret().await?;
        let text =
            String::from_utf8(secret.as_bytes().to_vec()).map_err(|_| SecretError::InvalidUtf8)?;
        Ok(Some(SecretValue::new(text)))
    }

    #[allow(dead_code)] // consumed by P6-01 data-wipe and P2-04 re-auth flows
    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.keyring.delete(&Self::attributes(key)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_store_crud_lifecycle() {
        let store = InMemorySecretStore::new();
        assert!(store.get("db_master_key").await.unwrap().is_none());

        store
            .set("db_master_key", SecretValue::new("a1b2c3"))
            .await
            .unwrap();
        assert_eq!(
            store.get("db_master_key").await.unwrap().unwrap().expose(),
            "a1b2c3"
        );

        // Overwrite-on-set lifecycle (PSD 5.3: re-auth overwrites tokens).
        store
            .set("db_master_key", SecretValue::new("d4e5f6"))
            .await
            .unwrap();
        assert_eq!(
            store.get("db_master_key").await.unwrap().unwrap().expose(),
            "d4e5f6"
        );

        store.delete("db_master_key").await.unwrap();
        assert!(store.get("db_master_key").await.unwrap().is_none());
        // Idempotent delete.
        store.delete("db_master_key").await.unwrap();
    }

    #[tokio::test]
    async fn keys_are_namespaced_per_workspace_and_provider() {
        let store = InMemorySecretStore::new();
        store
            .set(
                &slack_xoxc_key("T0123456"),
                SecretValue::new("xoxc-workspace-a"),
            )
            .await
            .unwrap();
        store
            .set(
                &slack_xoxc_key("T6543210"),
                SecretValue::new("xoxc-workspace-b"),
            )
            .await
            .unwrap();
        store
            .set(
                &llm_api_key_key("unsloth_studio"),
                SecretValue::new("sk-unsloth-demo"),
            )
            .await
            .unwrap();

        assert_eq!(
            store
                .get(&slack_xoxc_key("T0123456"))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            "xoxc-workspace-a"
        );
        assert_eq!(
            store
                .get(&slack_xoxc_key("T6543210"))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            "xoxc-workspace-b"
        );
        assert_eq!(
            store
                .get(&llm_api_key_key("unsloth_studio"))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            "sk-unsloth-demo"
        );
        assert!(
            store
                .get(&slack_xoxd_key("T0123456"))
                .await
                .unwrap()
                .is_none(),
            "unrelated schema key must not leak across namespaces"
        );
    }

    #[test]
    fn master_key_is_64_hex_chars_and_unique_per_call() {
        let first = generate_master_key().unwrap();
        let second = generate_master_key().unwrap();
        let (a, b) = (first.expose().to_string(), second.expose().to_string());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b, "CSPRNG must never repeat master keys");
        assert!(
            a.chars().all(|c| c.is_ascii_hexdigit()),
            "master key must be 64-char hex for PRAGMA key = \"x'<hex>'\""
        );
    }

    #[test]
    fn secrets_never_leak_through_debug_or_display() {
        let secret = SecretValue::new("xoxd-super-secret-cookie");
        let rendered = format!("{secret:?} {secret}");
        assert!(!rendered.contains("xoxd-super-secret-cookie"));
        assert!(rendered.contains("[REDACTED]"));
    }
}
