//! LLM stream bridge (PSD 4.1 shared-services slot, tasks.json `P4-03`).
//!
//! The `llm_providers` feature publishes its active provider's streaming
//! chat here at manager start; the `qa` Ask View consumes it for
//! streaming answers. Core-owned event types only — no cross-feature
//! code imports (PSD 8.2 / verify.sh). Without a provider the slot stays
//! empty and the Ask View shows its offline banner (graceful).

use std::sync::{Arc, Mutex};

/// One streamed answer update (core-owned mirror of the providers'
/// `ChatStreamChunk`, PSD 4.2 `TokenStream`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmStreamEvent {
    /// Incremental assistant text.
    Delta(String),
    /// Stream finished; optional provider finish reason.
    Done { finish_reason: Option<String> },
}

/// `(system, user)` → a channel of streamed events, or a failure reason
/// (offline provider, discovery failure — the Ask View banners on it).
pub type StreamAnswerFn = Arc<
    dyn Fn(
            &str,
            &str,
        ) -> futures::future::BoxFuture<
            'static,
            Result<tokio::sync::mpsc::Receiver<LlmStreamEvent>, String>,
        > + Send
        + Sync,
>;

static SLOT: Mutex<Option<StreamAnswerFn>> = Mutex::new(None);

/// Publish the live streaming-answer pipeline (llm_providers start).
pub fn publish_stream_answer(stream: StreamAnswerFn) {
    *SLOT.lock().expect("llm slot lock") = Some(stream);
}

/// Take the published pipeline, if any (Ask View use time).
pub fn take_stream_answer() -> Option<StreamAnswerFn> {
    SLOT.lock().expect("llm slot lock").clone()
}
