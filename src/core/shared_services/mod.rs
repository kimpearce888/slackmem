//! Minimal global shared services (PSD 4.4).
//!
//! Only genuinely cross-cutting platform services live here:
//! - [`paths`]   — XDG base-directory resolver (`AppPaths`).
//! - [`config`]  — modular `config.toml` schema & atomic store (`ConfigStore`).
//! - [`secrets`] — Linux Secret Service wrapper via `oo7` (`SecretStore`),
//!   plus the PSD-mandated in-memory test mock.

pub mod answer_bridge;
pub mod config;
pub mod database_host;
pub mod llm_bridge;
pub mod paths;
pub mod retrieval;
pub mod secrets;
