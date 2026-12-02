//! The knowledge-items store (PSD 7, tasks.json `P5-02`).
//!
//! Thin re-export module: the implementation lives in the feature-level
//! `shared` (one path for both subfeatures and the manager — the codegen
//! mounts subfeature internals under `module`).

pub use crate::features::intelligence::shared::knowledge_store::{
    active_items, count_all, insert_item, load_inbox_items, log_scan_summary,
    set_item_status, status_counts, supersede_item, thread_history,
    KnowledgeItem, KnowledgeRow, MIGRATION_SQL, MIGRATION_V2_SQL, STATUS_DISMISSED,
    STATUS_OPEN, STATUS_RESOLVED,
};
