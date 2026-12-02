//! Idle detection rules + the D-Bus client (PSD 7, tasks.json `P5-01`).
//!
//! * the pure rule — [`idle_ok_for_scan`]: background scans run only
//!   when the user has been idle for at least [`IDLE_THRESHOLD_SECONDS`]
//!   (15 minutes); an UNKNOWN idle state blocks (conservative — never
//!   burn CPU while the user is actively working);
//! * the D-Bus client — [`dbus_idle_seconds`]:
//!   `org.freedesktop.ScreenSaver.GetSessionIdleTime` (GNOME/KDE) on the
//!   SESSION bus returns seconds since the last user input. Wayland
//!   compositors expose the same protocol through their screensaver
//!   portal. Errors → [`IdleReading::unknown`] (never panic).

use tracing::warn;

/// PSD 7 idle threshold: scans wait for ≥15 minutes of user inactivity.
pub const IDLE_THRESHOLD_SECONDS: u64 = 900;

/// One idle reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleReading {
    /// Seconds since the last user input.
    IdleSeconds(u64),
    /// No idle service (headless sandbox, unsupported compositor).
    Unknown,
}

/// Pure gate rule: scans wait for a KNOWN idle ≥ threshold.
pub fn idle_ok_for_scan(reading: IdleReading) -> bool {
    match reading {
        IdleReading::IdleSeconds(seconds) => seconds >= IDLE_THRESHOLD_SECONDS,
        IdleReading::Unknown => false,
    }
}

/// Run one blocking D-Bus probe OFF any async runtime (see battery.rs).
fn off_runtime<T: Send + 'static>(probe: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(probe)
        .join()
        .expect("probe thread panicked")
}

/// Read the session idle time through D-Bus (screensaver protocol).
pub fn dbus_idle_seconds() -> IdleReading {
    match off_runtime(read_idle_seconds) {
        Ok(seconds) => IdleReading::IdleSeconds(seconds),
        Err(err) => {
            warn!(
                error = %err,
                "idle detection unavailable — idle gate blocks background scans"
            );
            IdleReading::Unknown
        }
    }
}

fn read_idle_seconds() -> Result<u64, String> {
    let connection = zbus::blocking::Connection::session()
        .map_err(|err| format!("session bus: {err}"))?;
    // org.freedesktop.ScreenSaver lives on a well-known name; the method
    // returns the idle time in seconds (uint32).
    let message = connection
        .call_method(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            Some("org.freedesktop.ScreenSaver"),
            "GetSessionIdleTime",
            &(),
        )
        .map_err(|err| format!("GetSessionIdleTime: {err}"))?;
    let seconds: u32 = message
        .body()
        .deserialize::<u32>()
        .map_err(|err| format!("idle body: {err}"))?;
    Ok(seconds as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_wait_for_the_full_idle_threshold() {
        assert!(!idle_ok_for_scan(IdleReading::IdleSeconds(0)));
        assert!(!idle_ok_for_scan(IdleReading::IdleSeconds(899)));
        assert!(idle_ok_for_scan(IdleReading::IdleSeconds(900)));
        assert!(idle_ok_for_scan(IdleReading::IdleSeconds(3600)));
    }

    #[test]
    fn unknown_idle_state_blocks_conservatively() {
        assert!(!idle_ok_for_scan(IdleReading::Unknown));
    }

    #[test]
    fn headless_sandbox_degrades_to_unknown() {
        // No session bus in the sandbox — the client must degrade.
        let reading = dbus_idle_seconds();
        assert_eq!(reading, IdleReading::Unknown);
    }
}
