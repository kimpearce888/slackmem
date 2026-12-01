//! Per-workspace Gentle/Normal token pacing with 429 `Retry-After`
//! handling (PSD 6.1 shared layer, tasks.json `P2-02`).
//!
//! * *Gentle*: one Slack call every `2000 ms ± 700 ms` jitter,
//! * *Normal*: one Slack call every `1200 ms ± 300 ms` jitter,
//! * an `HTTP 429` imposes `Retry-After` seconds **plus a 3–8 s safety
//!   margin**, and **three consecutive 429s auto-downgrade** Normal →
//!   Gentle (the slower pace) until the operator changes the setting.
//!
//! The delay *math* is pure and unit-tested offline; [`RateLimiter`]
//! layers the tokio sleep on top and keeps one bucket per workspace.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Pacing profile (PSD 6.1 history backfill).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacingMode {
    /// 2000 ms ± 700 ms — the polite default for shared workspaces.
    Gentle,
    /// 1200 ms ± 300 ms — for private workspaces the operator owns.
    Normal,
}

impl PacingMode {
    /// Nominal inter-request delay in milliseconds.
    pub fn base_ms(self) -> u64 {
        match self {
            Self::Gentle => 2000,
            Self::Normal => 1200,
        }
    }

    /// Half-spread of the uniform jitter in milliseconds.
    pub fn jitter_ms(self) -> u64 {
        match self {
            Self::Gentle => 700,
            Self::Normal => 300,
        }
    }
}

/// Minimum/maximum seconds of extra wait after a 429's `Retry-After`
/// (PSD 6.1: "Retry-After + 3–8 s safety margin").
pub const RETRY_MARGIN_SECS: (u64, u64) = (3, 8);

/// Consecutive 429s before Normal auto-downgrades to Gentle.
pub const DOWNGRADE_THRESHOLD: u32 = 3;

/// CSPRNG-uniform integer in `lo..=hi` (never panics; hi >= lo enforced by
/// the caller sites).
fn uniform_inclusive(lo: u64, hi: u64) -> u64 {
    debug_assert!(lo <= hi);
    let mut bytes = [0u8; 8];
    // getrandom failure would be a system-level catastrophe; fall back to
    // the deterministic midpoint so pacing NEVER blocks a sync.
    if getrandom::fill(&mut bytes).is_err() {
        return lo + (hi - lo) / 2;
    }
    let value = u64::from_le_bytes(bytes);
    lo + value % (hi - lo + 1)
}

/// Pure pacing decision (milliseconds to wait before the NEXT Slack call).
///
/// * healthy requests: `base ± jitter` uniform,
/// * after a 429: `Retry-After + uniform(3..=8) seconds`,
/// * three consecutive 429s downgrade Normal → Gentle.
pub fn plan_delay_ms(
    mode: PacingMode,
    consecutive_429s: u32,
    retry_after_secs: Option<u64>,
) -> u64 {
    let effective_mode = if consecutive_429s >= DOWNGRADE_THRESHOLD && mode == PacingMode::Normal {
        PacingMode::Gentle
    } else {
        mode
    };

    match retry_after_secs {
        Some(retry_after) => {
            let margin_secs =
                uniform_inclusive(RETRY_MARGIN_SECS.0, RETRY_MARGIN_SECS.1);
            (retry_after + margin_secs) * 1000
        }
        None => {
            let base = effective_mode.base_ms();
            let jitter = effective_mode.jitter_ms();
            uniform_inclusive(base - jitter, base + jitter)
        }
    }
}

/// One workspace's pacing state.
#[derive(Debug)]
struct WorkspaceBucket {
    mode: PacingMode,
    consecutive_429s: u32,
    /// Earliest instant the next Slack call may fire.
    next_ready: Instant,
    /// Retry-After carried from the last 429 until the next scheduling.
    pending_retry_after: Option<u64>,
}

impl WorkspaceBucket {
    fn new(mode: PacingMode) -> Self {
        Self {
            mode,
            consecutive_429s: 0,
            next_ready: Instant::now(),
            pending_retry_after: None,
        }
    }
}

/// Per-workspace rate limiter shared by every ingestion subfeature
/// (PSD 6.1: one bucket per workspace, never per call site).
pub struct RateLimiter {
    buckets: Mutex<HashMap<String, WorkspaceBucket>>,
    default_mode: PacingMode,
    /// Multiplier applied to every scheduled delay. Production uses 1.0;
    /// tests pass a tiny scale so PSD-mandated Retry-After waits don't
    /// slow the suite while still exercising the full 429 flow.
    time_scale: f64,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(PacingMode::Gentle)
    }
}

impl RateLimiter {
    /// New limiter; `mode` is the operator's Sync Speed choice applied to
    /// every workspace until a downgrade fires.
    pub fn new(mode: PacingMode) -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            default_mode: mode,
            time_scale: 1.0,
        }
    }

    /// Test/CI constructor: `scale` multiplies every delay (0.0 = no real
    /// sleep while the pacing MATH stays fully exercised).
    pub fn with_time_scale(mode: PacingMode, scale: f64) -> Self {
        Self {
            time_scale: scale.clamp(0.0, 1.0e6),
            ..Self::new(mode)
        }
    }

    /// Sleep until the workspace's next window, then advance it.
    pub async fn wait_permit(&self, workspace_id: &str) {
        let delay = self.advance(workspace_id);
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }

    /// Compute the delay before the workspace's NEXT Slack call and
    /// schedule the following window. Windows CHAIN (next permit opens
    /// `base + fresh`), never extend: a pending window's remainder is
    /// honored, not pushed. Split from [`wait_permit`] so tests can
    /// inspect scheduling without sleeping.
    pub fn advance(&self, workspace_id: &str) -> u64 {
        let mut buckets = self.buckets.lock().expect("limiter lock");
        let bucket = buckets
            .entry(workspace_id.to_string())
            .or_insert_with(|| WorkspaceBucket::new(self.default_mode));

        let now = Instant::now();
        let delay_ms = if bucket.next_ready > now {
            // A window is already pending: wait its remainder.
            (bucket.next_ready - now).as_millis() as u64
        } else {
            // Open window: this call pays the full jitter band.
            let fresh = plan_delay_ms(
                bucket.mode,
                bucket.consecutive_429s,
                bucket.pending_retry_after.take(),
            );
            bucket.next_ready = now + Duration::from_millis(fresh);
            fresh
        };

        // A recorded 429 forces the Retry-After + margin wait NOW, even if
        // a shorter window was pending.
        if let Some(secs) = bucket.pending_retry_after.take() {
            let forced = plan_delay_ms(bucket.mode, bucket.consecutive_429s, Some(secs));
            if forced > delay_ms {
                bucket.next_ready = now + Duration::from_millis(forced);
                return (forced as f64 * self.time_scale) as u64;
            }
        }
        (delay_ms as f64 * self.time_scale) as u64
    }

    /// Record the outcome of a Slack call. `retry_after_secs` present
    /// counts as a 429 (auto-downgrade at the third consecutive one); a
    /// healthy response resets the streak and may upgrade back after a
    /// cooldown of `UPGRADE_AFTER_OK` healthy responses.
    pub fn note_response(&self, workspace_id: &str, retry_after_secs: Option<u64>) {
        let mut buckets = self.buckets.lock().expect("limiter lock");
        let bucket = buckets
            .entry(workspace_id.to_string())
            .or_insert_with(|| WorkspaceBucket::new(self.default_mode));

        if let Some(secs) = retry_after_secs {
            bucket.consecutive_429s += 1;
            bucket.pending_retry_after = Some(secs);
            if bucket.consecutive_429s >= DOWNGRADE_THRESHOLD && bucket.mode == PacingMode::Normal
            {
                bucket.mode = PacingMode::Gentle;
            }
        } else {
            bucket.consecutive_429s = 0;
            bucket.pending_retry_after = None;
        }
    }

    /// Effective mode for a workspace (after any auto-downgrade).
    pub fn effective_mode(&self, workspace_id: &str) -> PacingMode {
        self.buckets
            .lock()
            .expect("limiter lock")
            .get(workspace_id)
            .map(|bucket| bucket.mode)
            .unwrap_or(self.default_mode)
    }

    /// Healthy-response count after which a downgraded workspace returns
    /// to its configured mode (PSD keeps the downgrade sticky for the
    /// session; this returns it only when the operator flips the setting,
    /// so the limiter exposes `set_mode` for the preferences row).
    pub fn set_mode(&self, workspace_id: &str, mode: PacingMode) {
        let mut buckets = self.buckets.lock().expect("limiter lock");
        buckets
            .entry(workspace_id.to_string())
            .or_insert_with(|| WorkspaceBucket::new(mode))
            .mode = mode;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gentle_and_normal_bases_match_the_psd() {
        assert_eq!(PacingMode::Gentle.base_ms(), 2000);
        assert_eq!(PacingMode::Gentle.jitter_ms(), 700);
        assert_eq!(PacingMode::Normal.base_ms(), 1200);
        assert_eq!(PacingMode::Normal.jitter_ms(), 300);
    }

    #[test]
    fn healthy_delays_stay_within_the_jitter_band() {
        for _ in 0..200 {
            let delay = plan_delay_ms(PacingMode::Gentle, 0, None);
            assert!((1300..=2700).contains(&delay), "Gentle band: {delay}");
            let delay = plan_delay_ms(PacingMode::Normal, 0, None);
            assert!((900..=1500).contains(&delay), "Normal band: {delay}");
        }
    }

    #[test]
    fn retry_after_adds_the_safety_margin() {
        for _ in 0..100 {
            let delay = plan_delay_ms(PacingMode::Normal, 1, Some(5));
            // Retry-After 5s + 3..=8s margin = 8..=13s.
            assert!((8000..=13000).contains(&delay), "margin band: {delay}");
        }
    }

    #[test]
    fn three_consecutive_429s_downgrade_normal_to_gentle() {
        let limiter = RateLimiter::new(PacingMode::Normal);
        assert_eq!(limiter.effective_mode("W1"), PacingMode::Normal);

        limiter.note_response("W1", Some(1));
        limiter.note_response("W1", Some(2));
        assert_eq!(limiter.effective_mode("W1"), PacingMode::Normal, "2 < 3");
        limiter.note_response("W1", Some(3));
        assert_eq!(
            limiter.effective_mode("W1"),
            PacingMode::Gentle,
            "third 429 downgrades"
        );

        // A healthy response clears the streak (mode stays Gentle for the
        // session — sticky until the operator changes Sync Speed).
        limiter.note_response("W1", None);
        assert_eq!(limiter.effective_mode("W1"), PacingMode::Gentle);

        // The operator can restore the faster mode explicitly.
        limiter.set_mode("W1", PacingMode::Normal);
        assert_eq!(limiter.effective_mode("W1"), PacingMode::Normal);
    }

    #[test]
    fn workspaces_get_independent_buckets() {
        let limiter = RateLimiter::new(PacingMode::Gentle);
        limiter.note_response("W1", Some(4));
        limiter.note_response("W1", Some(4));
        limiter.note_response("W1", Some(4));
        assert_eq!(limiter.effective_mode("W1"), PacingMode::Gentle);
        assert_eq!(limiter.effective_mode("W2"), PacingMode::Gentle);
        // W2 never saw a 429; its streak is zero.
        limiter.set_mode("W2", PacingMode::Normal);
        limiter.note_response("W2", Some(1));
        limiter.note_response("W2", Some(1));
        assert_eq!(limiter.effective_mode("W2"), PacingMode::Normal);
    }

    #[tokio::test]
    async fn wait_permit_schedules_a_real_window() {
        let limiter = RateLimiter::new(PacingMode::Normal);
        let first = limiter.advance("W1");
        assert!((900..=1500).contains(&first), "first call pays the band: {first}");
        // A second advance INSIDE the window waits only the remainder of
        // the SAME window (no re-roll, no extension). With no clock tick
        // between calls the remainder may equal the band, so assert
        // boundedness rather than strict ordering.
        let second = limiter.advance("W1");
        assert!(second > 0 && second <= first, "remainder: {second} vs {first}");
    }
}
