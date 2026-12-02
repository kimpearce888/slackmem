//! Services of the `intelligence.power_idle_gate` subfeature.
//!
//! The scheduling primitives (battery/idle probes, the concurrency gate)
//! live in the feature-level `shared` so the feature manager survives
//! this subfeature's removal (PSD 8.2 — the P2-07 rule). This
//! subfeature owns the settled-thread filter.

pub use crate::features::intelligence::shared::{battery, idle};

pub use crate::features::intelligence::shared::settled;
