//! Shared layer of the `intelligence` feature (PSD 7, tasks.json
//! `P5-01`).
//!
//! [`IntelligenceGateHandle`] — the type-erased capability payload the
//! manager downcasts for `power_idle_gate` (feature-level `shared/` so
//! the manager survives subfeature removability, PSD 8.2). The P5-02
//! extraction worker consumes it for scheduling decisions.

pub mod battery;
pub mod embedding;
pub mod idle;
pub mod settled;
pub mod knowledge_store;

use std::sync::{Arc, Mutex};

/// Type-erased extraction runner (PSD 4.1): the manager drives settled
/// scans through this handle WITHOUT importing the extractor subfeature
/// (feature-level `shared/`, PSD 8.2 removability). The count return
/// keeps the trait free of child-owned types.
#[async_trait::async_trait]
pub trait ExtractRunner: Send + Sync {
    /// Run one settled thread through the pipeline; returns the number
    /// of accepted knowledge items. `allowed_kinds` forwards the user's
    /// kind toggles (`None` = every kind).
    async fn extract_thread(
        &self,
        workspace_id: &str,
        channel_id: &str,
        thread_ts: &str,
        now_ms: i64,
        allowed_kinds: Option<&[&str]>,
    ) -> Result<usize, String>;
}

/// The downcastable capability payload for
/// `intelligence.knowledge_extractor`.
#[derive(Clone)]
pub struct ExtractorHandle {
    pub runner: Arc<dyn ExtractRunner>,
}

/// Who currently holds the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    Background(u64),
    Interactive,
}

#[derive(Debug, Default)]
struct GateState {
    holder: Option<Holder>,
    generation: u64,
}

/// The concurrency-1 gate with interactive preemption.
#[derive(Debug, Default)]
pub struct GateLock {
    state: Mutex<GateState>,
}

impl GateLock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Try to start ONE background job (concurrency = 1). Returns None
    /// when the gate is held (by another scan or an interactive turn).
    /// The guard OWNS the Arc — it flows across the capability boundary
    /// without borrowing a local handle.
    pub fn try_background(self: &Arc<Self>) -> Option<BackgroundGuard> {
        let mut state = self.state.lock().expect("gate state");
        if state.holder.is_some() {
            return None;
        }
        state.generation += 1;
        let generation = state.generation;
        state.holder = Some(Holder::Background(generation));
        Some(BackgroundGuard {
            generation,
            lock: Arc::clone(self),
        })
    }

    /// Interactive Q&A preemption (PSD 7: immediate, never waits). Any
    /// background holder becomes preempted (its generation is stale) and
    /// aborts on its next check.
    pub fn interactive_acquire(self: &Arc<Self>) -> InteractiveGuard {
        let mut state = self.state.lock().expect("gate state");
        state.generation += 1;
        state.holder = Some(Holder::Interactive);
        InteractiveGuard {
            lock: Arc::clone(self),
        }
    }

    /// A background job checks this between work units: true once its
    /// generation is stale (an interactive turn preempted it).
    pub fn background_preempted(&self, generation: u64) -> bool {
        let state = self.state.lock().expect("gate state");
        state.generation != generation
    }

    /// True when the gate is free (no holder at all).
    pub fn is_idle(&self) -> bool {
        let state = self.state.lock().expect("gate state");
        state.holder.is_none()
    }

    fn release_background(&self, generation: u64) {
        let mut state = self.state.lock().expect("gate state");
        if state.holder == Some(Holder::Background(generation)) {
            state.holder = None;
        }
    }

    fn release_interactive(&self) {
        let mut state = self.state.lock().expect("gate state");
        if state.holder == Some(Holder::Interactive) {
            state.holder = None;
        }
    }
}

/// RAII guard for one background job (owns its gate Arc).
#[derive(Debug)]
pub struct BackgroundGuard {
    generation: u64,
    lock: Arc<GateLock>,
}

impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        self.lock.release_background(self.generation);
    }
}

impl BackgroundGuard {
    /// The job's generation (preemption checks).
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// RAII guard for an interactive turn (owns its gate Arc).
#[derive(Debug)]
pub struct InteractiveGuard {
    lock: Arc<GateLock>,
}

impl Drop for InteractiveGuard {
    fn drop(&mut self) {
        self.lock.release_interactive();
    }
}

#[derive(Clone)]
pub struct IntelligenceGateHandle {
    /// The concurrency-1 gate with interactive preemption.
    pub gate: Arc<GateLock>,
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    #[test]
    fn background_concurrency_is_one() {
        let lock = Arc::new(GateLock::new());
        let first = lock.try_background();
        assert!(first.is_some());
        assert!(
            lock.try_background().is_none(),
            "a second background job is rejected"
        );
        {
            // An interactive turn while a background job holds the gate:
            // it acquires instantly (preemption) and releases on drop.
            let _interactive = lock.interactive_acquire();
            assert!(lock.background_preempted(first.as_ref().expect("guard").generation()));
        }
        drop(first);
        assert!(lock.is_idle(), "dropping the guard releases the gate");
        assert!(lock.try_background().is_some(), "re-acquisition works");
    }

    #[test]
    fn interactive_preemption_is_immediate() {
        let lock = Arc::new(GateLock::new());
        let background = lock.try_background().expect("background holder");
        let generation = background.generation();

        // Interactive NEVER waits — it acquires while the background job
        // is still (nominally) holding the gate.
        let interactive = lock.interactive_acquire();
        assert!(
            lock.background_preempted(generation),
            "the background generation is stale instantly"
        );

        drop(interactive);
        drop(background);
        assert!(lock.is_idle(), "both guards dropped — gate free again");
    }

    #[test]
    fn preemption_survives_guards_being_dropped_out_of_order() {
        let lock = Arc::new(GateLock::new());
        let background = lock.try_background().expect("background holder");
        let generation = background.generation();
        let interactive = lock.interactive_acquire();
        // The background job aborts FIRST (it saw the stale generation).
        drop(background);
        // The interactive turn finishes second.
        drop(interactive);
        assert!(lock.is_idle());
        assert!(lock.background_preempted(generation), "stale forever");
        assert!(lock.try_background().is_some());
    }
}
