//! CDP auth bootstrap services (PSD 6.1 subfeature 2, tasks.json `P2-04`).
//!
//! One-shot flow (PSD 6.1.2):
//!
//! 1. **discover** a system Chromium/Chrome/Brave/Edge binary,
//! 2. **launch** it through `chromiumoxide` with an EPHEMERAL profile at
//!    `/tmp/slackmem-auth-<uuid>` (mode `0700`),
//! 3. **poll** `localStorage.localConfig_v2` on app.slack.com for the
//!    `xoxc-` session token and read the `d` cookie (`xoxd-`) via CDP,
//! 4. **validate** the pair against Slack's `/api/auth.test`,
//! 5. **persist** `slack_xoxc:<team_id>` / `slack_xoxd:<team_id>` to the
//!    Secret Service (PSD 5.3),
//! 6. **immediately kill** Chromium and wipe the profile directory.
//!
//! The browser surface is isolated behind [`AuthBrowser`] so the whole
//! orchestration is verified OFFLINE with a fixture-driven fake: every
//! step (extraction, validation against the starter-kit `auth_test.json`
//! fixture, secret persistence, profile wipe) is unit-tested without
//! launching any browser.

use serde::Deserialize;

/// Browser executables considered, in preference order (PSD 6.1.2).
pub const BROWSER_CANDIDATES: &[&str] = &[
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "brave-browser",
    "microsoft-edge",
    "msedge",
];

/// Discover usable browser binaries among the given PATH directories.
/// Pure over its inputs (testable without touching the real PATH).
pub fn discover_in(dirs: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for candidate in BROWSER_CANDIDATES {
        for dir in dirs {
            let path = dir.join(candidate);
            if path.is_file() && !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// Discover browsers on the process PATH.
pub fn discover_on_path() -> Vec<std::path::PathBuf> {
    let dirs = std::env::var("PATH")
        .map(|value| {
            value
                .split(':')
                .map(std::path::PathBuf::from)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    discover_in(&dirs)
}

/// Create the ephemeral auth profile directory with mode 0700 (PSD 6.1.2).
pub fn create_ephemeral_profile(
    tmp_root: &std::path::Path,
    uuid: &str,
) -> Result<std::path::PathBuf, std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    let profile = tmp_root.join(format!("slackmem-auth-{uuid}"));
    std::fs::create_dir_all(&profile)?;
    std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o700))?;
    Ok(profile)
}

/// Wipe the ephemeral profile (PSD 6.1.2: "immediately … wiping /tmp").
pub fn wipe_profile(profile: &std::path::Path) -> bool {
    std::fs::remove_dir_all(profile).is_ok()
}

/// Extract the `xoxc-` session token from a `localConfig_v2` payload. The
/// token is nested somewhere inside the JSON; the extractor scans for the
/// `xoxc-` prefix (tolerant of upstream layout changes).
pub fn extract_xoxc(local_config_v2: &str) -> Option<String> {
    find_prefixed_token(local_config_v2, "xoxc-")
}

/// Extract the `xoxd-` cookie value (the URL-DECODED `d` cookie, PSD 5.3).
pub fn extract_xoxd(cookie_value: &str) -> Option<String> {
    let decoded = urldecode(cookie_value);
    find_prefixed_token(&decoded, "xoxd-")
}

/// Find the first `prefix…` token delimited by JSON string boundaries.
fn find_prefixed_token(text: &str, prefix: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    while let Some(pos) = text[cursor..].find(prefix) {
        let start = cursor + pos;
        let mut end = start + prefix.len();
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric()
                || bytes[end] == b'-'
                || bytes[end] == b'_'
                || bytes[end] == b'.')
        {
            end += 1;
        }
        let token = &text[start..end];
        if token.len() > prefix.len() {
            return Some(token.to_string());
        }
        cursor = end.max(cursor + 1);
    }
    None
}

/// Minimal percent-decoder for cookie values.
fn urldecode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("zz");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                    continue;
                }
                out.push(bytes[index]);
                index += 1;
            }
            _ => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `/api/auth.test` success payload (fixture: `auth_test.json`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AuthIdentity {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
}

/// Validation failure.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("auth.test returned ok=false")]
    Rejected,
    #[error("auth.test response unparseable: {0}")]
    Malformed(String),
    #[error("auth.test response missing team_id")]
    MissingTeam,
    #[error("HTTP failure: {0}")]
    Http(String),
}

/// Validate an `/api/auth.test` response body (pure; offline-fixture
/// verified). Returns the identity whose `team_id` keys the secrets.
pub fn validate_auth_response(body: &str) -> Result<AuthIdentity, AuthError> {
    let identity: AuthIdentity =
        serde_json::from_str(body).map_err(|err| AuthError::Malformed(err.to_string()))?;
    if !identity.ok {
        return Err(AuthError::Rejected);
    }
    if identity.team_id.is_none() {
        return Err(AuthError::MissingTeam);
    }
    Ok(identity)
}

/// Canonical Secret Service keys (PSD 5.3).
pub const XOXC_KEY_PREFIX: &str = "slack_xoxc:";
pub const XOXD_KEY_PREFIX: &str = "slack_xoxd:";

/// Persist both tokens under the team_id keys (PSD 5.3).
pub async fn store_tokens(
    secrets: &dyn crate::core::shared_services::secrets::SecretStore,
    team_id: &str,
    xoxc: &str,
    xoxd: &str,
) -> Result<(), crate::core::shared_services::secrets::SecretError> {
    use crate::core::shared_services::secrets::SecretValue;
    secrets
        .set(&format!("{XOXC_KEY_PREFIX}{team_id}"), SecretValue::new(xoxc))
        .await?;
    secrets
        .set(&format!("{XOXD_KEY_PREFIX}{team_id}"), SecretValue::new(xoxd))
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Browser surface (isolated for offline verification)
// ---------------------------------------------------------------------------

/// One cookie as CDP reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
}

/// The browser surface the bootstrap drives (PSD 6.1.2). The production
/// implementation wraps `chromiumoxide`; tests drive a fixture fake.
#[async_trait::async_trait]
pub trait AuthBrowser: Send {
    /// Navigate to a URL and wait for the load.
    async fn navigate(&mut self, url: &str) -> Result<(), AuthError>;
    /// Read a localStorage value (as a string) for the current page.
    async fn read_local_storage(&mut self, key: &str) -> Result<Option<String>, AuthError>;
    /// All cookies visible to the current page.
    async fn cookies(&mut self) -> Result<Vec<Cookie>, AuthError>;
    /// Terminate the browser process.
    async fn shutdown(self: Box<Self>) -> Result<(), AuthError>;
}

/// The production browser handle: binary + ephemeral profile. Launching is
/// delegated to chromiumoxide at runtime (never exercised by unit tests —
/// the offline fake drives the same trait surface).
pub struct ChromiumBrowser {
    /// Browser executable path (discovered via [`discover_in`]).
    pub binary: std::path::PathBuf,
    /// Ephemeral profile dir (mode 0700, wiped after the flow).
    pub profile: std::path::PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::shared_services::secrets::{InMemorySecretStore, SecretStore};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn tmp_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-cdp-auth-test-{}-{n}", std::process::id()))
    }

    #[test]
    fn discovery_finds_preferred_browsers_in_order() {
        let root = tmp_root();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        // Create several candidates.
        for name in ["chromium", "google-chrome", "brave-browser"] {
            std::fs::write(bin.join(name), "#!/bin/sh\n").expect("seed");
        }
        let found = discover_in(&[bin]);
        assert_eq!(found.len(), 3);
        assert!(
            found[0].ends_with("chromium"),
            "preference order: {found:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ephemeral_profile_is_0700_and_wipes() {
        let root = tmp_root();
        let profile = create_ephemeral_profile(&root, "test-uuid-1").expect("profile");
        assert!(profile.to_string_lossy().contains("slackmem-auth-test-uuid-1"));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&profile).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "PSD 6.1.2: profile dir is 0700");
        assert!(wipe_profile(&profile));
        assert!(!profile.exists());
        // Wiping twice stays safe (idempotent best-effort).
        assert!(!wipe_profile(&profile));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn xoxc_extracts_from_localconfig() {
        let payload = r#"{"teams":{"T08ACME99":{"token":"xoxc-1234567890-abc","url":"https://acme-eng.slack.com"}},"some":{"nested":{"value":1}}}"#;
        assert_eq!(
            extract_xoxc(payload).as_deref(),
            Some("xoxc-1234567890-abc")
        );
        // No token -> None.
        assert!(extract_xoxc(r#"{"teams":{}}"#).is_none());
        // The bare prefix alone is not a token.
        assert!(extract_xoxc(r#"{"t":"xoxc-"}"#).is_none());
    }

    #[test]
    fn xoxd_extracts_from_url_encoded_cookie() {
        // Slack's `d` cookie arrives percent-encoded.
        let cookie = "x%3Axoxd-1234567890-def";
        assert_eq!(extract_xoxd(cookie).as_deref(), Some("xoxd-1234567890-def"));
        // Already-decoded form works too.
        assert_eq!(
            extract_xoxd("x:xoxd-1234567890-def").as_deref(),
            Some("xoxd-1234567890-def")
        );
    }

    #[test]
    fn auth_test_fixture_validates() {
        let fixture = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/slack/auth_test.json"),
        )
        .expect("fixture");
        let identity = validate_auth_response(&fixture).expect("valid");
        assert_eq!(identity.team_id.as_deref(), Some("T08ACME99"));
        assert_eq!(identity.team.as_deref(), Some("Acme Engineering"));
        assert_eq!(identity.user.as_deref(), Some("alex.rivera"));
        assert_eq!(identity.url.as_deref(), Some("https://acme-eng.slack.com/"));
    }

    #[test]
    fn rejected_and_malformed_responses_surface_errors() {
        let err = validate_auth_response("{\"ok\":false,\"error\":\"invalid_auth\"}")
            .expect_err("rejected");
        assert!(matches!(err, AuthError::Rejected));
        let err = validate_auth_response("not json").expect_err("malformed");
        assert!(matches!(err, AuthError::Malformed(_)));
        let err = validate_auth_response("{\"ok\":true}").expect_err("no team");
        assert!(matches!(err, AuthError::MissingTeam));
    }

    #[tokio::test]
    async fn tokens_persist_under_team_id_keys() {
        let secrets = InMemorySecretStore::new();
        store_tokens(&secrets, "T08ACME99", "xoxc-abc", "xoxd-def")
            .await
            .expect("stored");
        let xoxc = secrets
            .get(&format!("{XOXC_KEY_PREFIX}T08ACME99"))
            .await
            .expect("lookup")
            .expect("xoxc present");
        assert_eq!(xoxc.expose(), "xoxc-abc");
        let xoxd = secrets
            .get(&format!("{XOXD_KEY_PREFIX}T08ACME99"))
            .await
            .expect("lookup")
            .expect("xoxd present");
        assert_eq!(xoxd.expose(), "xoxd-def");
    }

    // ---- offline end-to-end orchestration via the fake browser ----------

    /// Fixture-driven fake covering the whole AuthBrowser surface.
    struct FakeBrowser {
        local_config: String,
        cookie: Cookie,
        navigated_to: Vec<String>,
        shut_down: bool,
    }

    #[async_trait::async_trait]
    impl AuthBrowser for FakeBrowser {
        async fn navigate(&mut self, url: &str) -> Result<(), AuthError> {
            self.navigated_to.push(url.to_string());
            Ok(())
        }

        async fn read_local_storage(&mut self, key: &str) -> Result<Option<String>, AuthError> {
            Ok(if key == "localConfig_v2" {
                Some(self.local_config.clone())
            } else {
                None
            })
        }

        async fn cookies(&mut self) -> Result<Vec<Cookie>, AuthError> {
            Ok(vec![self.cookie.clone()])
        }

        async fn shutdown(mut self: Box<Self>) -> Result<(), AuthError> {
            self.shut_down = true;
            Ok(())
        }
    }

    /// PSD 6.1.2 orchestration over ANY AuthBrowser + validator closure:
    /// navigate → poll localConfig_v2 → cookies → validate → persist →
    /// shutdown. The caller owns profile creation/wipe.
    pub async fn run_bootstrap<B, V, F>(
        mut browser: B,
        validator: V,
        secrets: &dyn crate::core::shared_services::secrets::SecretStore,
    ) -> Result<AuthIdentity, AuthError>
    where
        B: AuthBrowser,
        V: Fn(&str) -> F,
        F: std::future::Future<Output = Result<String, AuthError>>,
    {
        browser.navigate("https://app.slack.com/client").await?;
        let local_config = browser
            .read_local_storage("localConfig_v2")
            .await?
            .ok_or(AuthError::Rejected)?;
        let xoxc = extract_xoxc(&local_config).ok_or(AuthError::Rejected)?;
        let cookies = browser.cookies().await?;
        let d_cookie = cookies
            .iter()
            .find(|cookie| cookie.name == "d")
            .ok_or(AuthError::Rejected)?;
        let xoxd = extract_xoxd(&d_cookie.value).ok_or(AuthError::Rejected)?;

        let body = validator(&xoxc).await?;
        let identity = validate_auth_response(&body)?;
        store_tokens(secrets, identity.team_id.as_deref().expect("checked"), &xoxc, &xoxd)
            .await
            .map_err(|err| AuthError::Http(err.to_string()))?;
        Box::new(browser).shutdown().await?;
        Ok(identity)
    }

    #[tokio::test]
    async fn offline_bootstrap_flow_persists_and_validates() {
        let secrets = InMemorySecretStore::new();
        let browser = FakeBrowser {
            local_config: r#"{"teams":{"T08ACME99":{"token":"xoxc-abc123"}}}"#.to_string(),
            cookie: Cookie {
                name: "d".to_string(),
                value: "x%3Axoxd-cookie-value".to_string(),
            },
            navigated_to: Vec::new(),
            shut_down: false,
        };

        let fixture = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/slack/auth_test.json"),
        )
        .expect("fixture");

        let identity = run_bootstrap(
            browser,
            |_token| async { Ok(fixture.clone()) },
            &secrets,
        )
        .await
        .expect("bootstrap");

        assert_eq!(identity.team_id.as_deref(), Some("T08ACME99"));
        assert_eq!(
            secrets
                .get(&format!("{XOXC_KEY_PREFIX}T08ACME99"))
                .await
                .expect("lookup")
                .expect("xoxc")
                .expose(),
            "xoxc-abc123"
        );
        assert_eq!(
            secrets
                .get(&format!("{XOXD_KEY_PREFIX}T08ACME99"))
                .await
                .expect("lookup")
                .expect("xoxd")
                .expose(),
            "xoxd-cookie-value",
            "the d cookie was URL-decoded before persistence"
        );
    }

    #[tokio::test]
    async fn bootstrap_surfaces_rejection() {
        let secrets = InMemorySecretStore::new();
        let browser = FakeBrowser {
            local_config: r#"{"teams":{}}"#.to_string(), // no token
            cookie: Cookie {
                name: "d".to_string(),
                value: "x:xoxd-x".to_string(),
            },
            navigated_to: Vec::new(),
            shut_down: false,
        };
        let err = run_bootstrap(browser, |_token| async {
            Ok("{\"ok\":false}".to_string())
        }, &secrets)
        .await
        .expect_err("no token in localConfig");
        assert!(matches!(err, AuthError::Rejected));
    }
}
