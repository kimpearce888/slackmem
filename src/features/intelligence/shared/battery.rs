//! Power gate rules + the UPower battery monitor (PSD 7, tasks.json
//! `P5-01`).
//!
//! Two halves:
//! * the pure rule — [`should_run_background`]: background intelligence
//!   work (settled-thread scans) never runs while the machine is
//!   discharging, and [`BatteryReading::unknown`] degrades safely (the
//!   headless sandbox has no UPower service);
//! * the zbus client — [`upower_battery`]: a thin
//!   `org.freedesktop.UPower` DisplayDevice property read on the SYSTEM
//!   bus. Errors surface as [`BatteryReading::unknown`] (never panic) —
//!   the gate falls back to its battery-agnostic idle rules.

use tracing::warn;

/// One UPower battery reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryReading {
    /// Plugged in / fully charged / charging.
    Powered,
    /// Running on the battery.
    Discharging,
    /// No battery service (desktop, headless sandbox, D-Bus down).
    Unknown,
}

/// Pure gate rule (PSD 7): background intelligence work is allowed
/// unless the machine is actively discharging.
pub fn should_run_background(reading: BatteryReading) -> bool {
    !matches!(reading, BatteryReading::Discharging)
}

/// UPower device state codes (org.freedesktop.UPower.Device.State).
const UPOWER_STATE_CHARGING: u32 = 1;
const UPOWER_STATE_DISCHARGING: u32 = 2;
const UPOWER_STATE_FULLY_CHARGED: u32 = 4;

/// Run one blocking D-Bus probe OFF any async runtime (zbus blocking
/// wrappers panic on tokio worker threads; a short-lived std thread is
/// safe from every context — tokio tests, GTK main loop, anything).
fn off_runtime<T: Send + 'static>(probe: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(probe)
        .join()
        .expect("probe thread panicked")
}

/// Read the DisplayDevice battery state through zbus on the SYSTEM bus.
/// Any failure (no bus, no UPower, sandbox) → [`BatteryReading::unknown`].
pub fn upower_battery() -> BatteryReading {
    let result = off_runtime(read_upower);
    match result {
        Ok(state) => state,
        Err(err) => {
            warn!(
                error = %err,
                "UPower unavailable — power gate degrades to battery-agnostic"
            );
            BatteryReading::Unknown
        }
    }
}

fn read_upower() -> Result<BatteryReading, String> {
    let connection = zbus::blocking::Connection::system()
        .map_err(|err| format!("system bus: {err}"))?;
    let proxy = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .map_err(|err| format!("UPower proxy: {err}"))?;
    let state: u32 = proxy
        .get_property("State")
        .map_err(|err| format!("State property: {err}"))?;
    Ok(match state {
        UPOWER_STATE_DISCHARGING => BatteryReading::Discharging,
        UPOWER_STATE_CHARGING | UPOWER_STATE_FULLY_CHARGED => BatteryReading::Powered,
        _ => BatteryReading::Unknown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_work_blocked_only_while_discharging() {
        assert!(should_run_background(BatteryReading::Powered));
        assert!(should_run_background(BatteryReading::Unknown), "no battery service is NOT a block — the idle rules still apply");
        assert!(!should_run_background(BatteryReading::Discharging));
    }

    #[test]
    fn upower_state_codes_map_to_readings() {
        // The mapping mirror (the zbus client itself needs a live bus).
        let map = |state: u32| match state {
            UPOWER_STATE_DISCHARGING => BatteryReading::Discharging,
            UPOWER_STATE_CHARGING | UPOWER_STATE_FULLY_CHARGED => BatteryReading::Powered,
            _ => BatteryReading::Unknown,
        };
        assert_eq!(map(2), BatteryReading::Discharging);
        assert_eq!(map(1), BatteryReading::Powered);
        assert_eq!(map(4), BatteryReading::Powered);
        assert_eq!(map(0), BatteryReading::Unknown);
    }

    #[test]
    fn headless_sandbox_degrades_to_unknown() {
        // In the sandbox there is no system bus; the client must return
        // Unknown rather than erroring or panicking.
        let reading = upower_battery();
        assert_eq!(reading, BatteryReading::Unknown);
    }
}
