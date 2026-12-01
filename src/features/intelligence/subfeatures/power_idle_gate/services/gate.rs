//! The concurrency gate (PSD 7, tasks.json `P5-01`).
//!
//! Thin re-export module: the implementation lives in the feature-level
//! `shared` (one path for services, manager, and tests — the codegen
//! mounts subfeature internals under `module`).

pub use crate::features::intelligence::shared::{
    BackgroundGuard, GateLock, InteractiveGuard,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
