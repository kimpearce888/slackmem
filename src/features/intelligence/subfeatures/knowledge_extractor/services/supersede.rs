//! Bitemporal superseding primitives (PSD 7, tasks.json `P5-02`).
//!
//! Thin re-export module: the implementation lives in the feature-level
//! `shared` (the P5-04 clustering shares it; PSD 8.2 — no
//! sibling-subfeature imports).

pub use crate::features::intelligence::shared::embedding::{
    cosine, should_supersede, Embedder, LocalHashEmbedder, SUPERSEDE_COSINE,
};
