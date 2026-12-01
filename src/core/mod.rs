//! SlackMem core kernel.
//!
//! `src/core/` contains zero Slack-specific, search-specific, or LLM-specific
//! business logic (PSD section 4): only the application lifecycle, the module
//! registry, communication buses, and minimal OS-level shared services.

pub mod application;
pub mod communication;
pub mod module_registry;
pub mod shared_services;
