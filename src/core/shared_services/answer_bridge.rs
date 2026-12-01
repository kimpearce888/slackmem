//! Answer-pipeline bridge (PSD 4.1 shared-services slot, tasks.json
//! `P4-03`).
//!
//! The `qa` feature publishes its prompt-preparation pipeline here at
//! manager start (retrieval → `[Mx]` transcript → mode template); the
//! Ask View consumes it. Core-owned payload types only — no
//! cross-feature code imports (PSD 8.2 / verify.sh). Verification is NOT
//! bridged: the Ask View lives inside the qa feature and calls
//! `qa::shared::verify_answer` / `CitationStream` directly.

use std::sync::{Arc, Mutex};

/// One cited message crossing the feature boundary (core-owned mirror of
/// the qa transcript's `TaggedMessage`, plus the drawer jump fields).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedMessageLite {
    pub tag: String,
    pub ts_label: String,
    pub author: String,
    pub text: String,
    pub chunk_id: i64,
    pub channel_id: String,
    pub thread_ts: Option<String>,
}

/// The fully-framed prompt + its citation map (Ask View payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPromptLite {
    pub mode: String,
    pub system: String,
    pub user: String,
    /// Highest valid `[Mx]` index — the verifier's acceptance range.
    pub max_tag: usize,
    pub messages: Vec<CitedMessageLite>,
    pub workspace_id: String,
}

/// Post-generation verification summary (core-owned mirror).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnswerLite {
    pub text: String,
    pub invalid_tags: Vec<String>,
    pub stripped: usize,
}

/// `(workspace_id, question, mode)` → framed prompt, or a failure reason.
pub type PreparePromptFn = Arc<
    dyn Fn(
            &str,
            &str,
            &str,
        ) -> futures::future::BoxFuture<'static, Result<PreparedPromptLite, String>>
        + Send
        + Sync,
>;

/// `(max_tag, raw_answer)` → verified answer (invalid tags stripped).
pub type FinalizeAnswerFn =
    Arc<dyn Fn(usize, &str) -> futures::future::BoxFuture<'static, AnswerLite> + Send + Sync>;

static PREPARE: Mutex<Option<PreparePromptFn>> = Mutex::new(None);
static FINALIZE: Mutex<Option<FinalizeAnswerFn>> = Mutex::new(None);

/// Publish the live prompt pipeline (qa manager start).
pub fn publish_answer_pipeline(prepare: PreparePromptFn, finalize: FinalizeAnswerFn) {
    *PREPARE.lock().expect("prepare slot lock") = Some(prepare);
    *FINALIZE.lock().expect("finalize slot lock") = Some(finalize);
}

/// Take the published prompt pipeline, if any (Ask View use time).
pub fn take_prepare_prompt() -> Option<PreparePromptFn> {
    PREPARE.lock().expect("prepare slot lock").clone()
}

/// Take the published finalizer, if any (Ask View use time).
pub fn take_finalize_answer() -> Option<FinalizeAnswerFn> {
    FINALIZE.lock().expect("finalize slot lock").clone()
}
