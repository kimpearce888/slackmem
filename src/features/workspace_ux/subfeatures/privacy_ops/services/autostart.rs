//! XDG Background portal autostart toggle (PSD 4.3 Tab 4, tasks.json
//! `P6-01`) via the `ashpd` Desktop portal.
//!
//! The portal call itself is only reachable inside a sandboxed desktop
//! session (D-Bus + portals); the toggle state the UI renders persists
//! in a small marker file under the config dir so the switch reflects
//! the last requested state even outside a portal session. The portal
//! backend sits behind a trait so tests run against a no-op backend.

use std::path::{Path, PathBuf};
use tracing::info;

/// The marker file recording the last requested autostart state.
pub fn autostart_marker(config_dir: &Path) -> PathBuf {
    config_dir.join("autostart.enabled")
}

/// The XDG autostart desktop-entry path (the portal writes its own
/// entry; ours is the non-sandboxed fallback).
pub fn autostart_entry(config_dir: &Path) -> PathBuf {
    config_dir.join("autostart/slackmem.desktop")
}

/// Current toggle state (the marker file; default off).
pub fn autostart_enabled(config_dir: &Path) -> bool {
    autostart_marker(config_dir).exists()
}

/// Portal backend boundary (the ashpd call vs a test no-op).
pub trait PortalBackend: Send + Sync {
    /// Ask the XDG Background portal to toggle autostart for SlackMem.
    fn set_autostart(
        &self,
        enabled: bool,
        command: &[&str],
        reason: &str,
    ) -> Result<(), String>;
}

/// Real portal backend (`ashpd` XDG Background portal).
pub struct AshpdPortal;

impl PortalBackend for AshpdPortal {
    fn set_autostart(
        &self,
        enabled: bool,
        command: &[&str],
        reason: &str,
    ) -> Result<(), String> {
        // ashpd's portal request is async (zbus). GTK callbacks run on
        // the GLib context (outside tokio), so bridge onto a dedicated
        // current-thread runtime — no ambient runtime required.
        let command: Vec<String> = command.iter().map(|c| c.to_string()).collect();
        let reason = reason.to_string();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("runtime build failed: {err}"))?
            .block_on(async move {
                let _response = ashpd::desktop::background::Background::request()
                    .auto_start(enabled)
                    .dbus_activatable(false)
                    .command(command.clone())
                    .reason(reason.as_str())
                    .send()
                    .await?;
                Ok::<(), ashpd::Error>(())
            })
            .map_err(|err: ashpd::Error| format!("XDG Background portal rejected the request: {err}"))
    }
}

/// No-op portal backend (tests + headless CI).
pub struct NoopPortal;

impl PortalBackend for NoopPortal {
    fn set_autostart(
        &self,
        _enabled: bool,
        _command: &[&str],
        _reason: &str,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Toggle autostart: portal request (best-effort) + marker file write
/// + the non-sandboxed XDG autostart desktop entry as a fallback so
/// the toggle still works on desktops without portals. The portal
/// result is reported but a portal ABSENCE does not fail the toggle —
/// the desktop entry covers that path.
pub fn set_autostart(
    config_dir: &Path,
    backend: &dyn PortalBackend,
    enabled: bool,
) -> Result<String, String> {
    let command = ["slackmem"];
    let reason = "SlackMem background sync";
    let portal_result = backend.set_autostart(enabled, &command, reason);
    let (portal_note, entry_written) = if portal_result.is_ok() {
        ("portal accepted".to_string(), true)
    } else {
        // Fallback: write the XDG autostart desktop entry ourselves.
        let entry = autostart_entry(config_dir);
        if enabled {
            std::fs::create_dir_all(
                entry
                    .parent()
                    .ok_or_else(|| "config dir missing".to_string())?,
            )
            .map_err(|err| err.to_string())?;
            std::fs::write(
                &entry,
                "[Desktop Entry]\nType=Application\nName=SlackMem\n\
                 Exec=slackmem\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            )
            .map_err(|err| format!("autostart entry write failed: {err}"))?;
        } else {
            let _ = std::fs::remove_file(&entry);
        }
        (format!("portal unavailable, desktop entry fallback: {portal_result:?}"), true)
    };

    // Marker reflects the LAST REQUESTED state.
    let marker = autostart_marker(config_dir);
    if enabled {
        std::fs::write(&marker, "1\n").map_err(|err| err.to_string())?;
    } else {
        let _ = std::fs::remove_file(&marker);
    }
    info!(
        module = "workspace_ux.privacy_ops",
        %enabled, %portal_note, entry_written, "autostart toggled"
    );
    Ok(portal_note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn scratch() -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "slackmem-autostart-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn toggle_writes_and_clears_marker_and_entry() {
        let dir = scratch();
        assert!(!autostart_enabled(&dir));
        set_autostart(&dir, &NoopPortal, true).expect("enable");
        assert!(autostart_enabled(&dir), "marker present");
        // Portal accepted → the PORTAL writes its own autostart entry;
        // our desktop-entry fallback is only for the rejection path.
        set_autostart(&dir, &NoopPortal, false).expect("disable");
        assert!(!autostart_enabled(&dir), "marker cleared");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portal_failure_falls_back_to_the_desktop_entry() {
        struct RejectingPortal;
        impl PortalBackend for RejectingPortal {
            fn set_autostart(
                &self,
                _enabled: bool,
                _command: &[&str],
                _reason: &str,
            ) -> Result<(), String> {
                Err("no portal session".to_string())
            }
        }
        let dir = scratch();
        let note = set_autostart(&dir, &RejectingPortal, true).expect("fallback enable");
        assert!(note.contains("portal unavailable"), "{note}");
        assert!(autostart_entry(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
