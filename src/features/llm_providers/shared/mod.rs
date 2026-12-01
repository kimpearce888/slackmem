//! `llm_providers` shared layer — the parent-child capability interface and
//! transport plumbing (PSD 6.3, tasks.json `P1-05`).
//!
//! Provider subfeatures (`ollama`, `lm_studio`, `unsloth_studio`,
//! `custom_openai`) implement [`LlmProvider`] and hand an
//! [`LlmProviderHandle`] to the manager via
//! `FeatureModule::domain_capability` (PSD 4.1). The manager routes
//! `LlmCommand::StreamChat` / `CompleteJson` through the active provider and
//! runs the 2-attempt [`JsonFallbackEngine`]; the [`SseDecoder`] is the pure
//! transport parser every HTTP-based provider shares.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;


// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Provider-domain error surfaced to callers of the LLM command surface
/// (PSD 4.2 `LlmEvent`/`LlmCommand`).
#[derive(Debug, Error)]
pub enum LlmError {
    /// HTTP transport failure (reqwest, timeouts, non-2xx status).
    #[error("provider `{provider}` request failed: {source}")]
    Http {
        /// Provider ID from [`ProviderInfo::id`].
        provider: String,
        #[source]
        source: reqwest::Error,
    },
    /// The provider returned a non-2xx status with a diagnostic body.
    #[error("provider `{provider}` rejected the request ({status}): {body}")]
    Status {
        /// Provider ID.
        provider: String,
        /// HTTP status code.
        status: u16,
        /// (Truncated) response body for diagnostics.
        body: String,
    },
    /// SSE stream decoding failure (invalid UTF-8).
    #[error("SSE stream decoding failed: {0}")]
    Sse(#[from] std::string::FromUtf8Error),
    /// The provider did not return parseable JSON after all fallback
    /// attempts (PSD 6.3 structured-output fallback engine).
    #[error(
        "provider `{provider}` produced no parseable JSON after the \
         structured-output fallback attempts: {last_output}"
    )]
    JsonFallbackExhausted {
        /// Provider ID.
        provider: String,
        /// Last raw model output (redacted to 400 chars for diagnostics).
        last_output: String,
    },
    /// Streaming or completion requested while no provider module is
    /// attached (P1-06+ ships them).
    #[error("no LLM provider is attached for preset `{0}`")]
    NoProvider(String),
    /// Provider ID not attached to the manager.
    #[error("provider `{0}` is not attached to the manager")]
    UnknownProvider(String),
    /// The provider REQUIRES an API key (PSD 6.3.3 Unsloth Studio) but none
    /// is configured. The preferences UI renders the inline setup hint.
    #[error(
        "provider `{provider}` requires an API key; configure the Bearer          token via Settings → AI Server → API key"
    )]
    MissingApiKey { provider: String },
}

// ---------------------------------------------------------------------------
// DTOs (PSD 4.2 command payloads)
// ---------------------------------------------------------------------------

/// Static marketing/identity metadata every provider subfeature exposes.
#[derive(Debug, Clone)]
pub struct ProviderInfo {
    /// Capability ID (`"ollama"`, `"lm_studio"`, ...) — also the config key
    /// for `[modules."llm_providers.<id>"]` (PSD 5.2).
    pub id: &'static str,
    /// Human-readable dropdown label ("Server App" row, PSD 6.3).
    pub display_name: &'static str,
    /// Default endpoint (`http://127.0.0.1:11434` for Ollama, ...).
    pub default_base_url: &'static str,
    /// Whether the provider REQUIRES a Bearer/API key (drives the
    /// mandatory-key row in preferences, PSD 6.3.3 Unsloth Studio).
    pub requires_api_key: bool,
    /// Whether the provider ACCEPTS an optional Bearer key (PSD 6.3.2 LM
    /// Studio) — the preferences row shows the key field without making it
    /// mandatory. `requires_api_key` stays the hard-auth flag.
    pub optional_api_key: bool,
    /// Whether the provider is *expected* to honor native JSON schema
    /// (`response_format`/`format`). The [`JsonFallbackEngine`] refines this
    /// at runtime through the session capability cache.
    pub native_json_schema_hint: bool,
}

/// One discoverable model on a provider server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDescriptor {
    /// Provider model ID (e.g. `qwen3-14b-instruct`).
    pub id: String,
    /// Human-readable label (falls back to `id`).
    pub display_name: String,
    /// Context window reported by the server (`max_context_length`,
    /// `POST /api/show`, ...) when known.
    pub context_window: Option<u32>,
    /// Whether the model is loaded on the server (LM Studio `state`).
    pub loaded: bool,
}

/// Chat message role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatRole {
    /// System instruction.
    System,
    /// User turn.
    User,
    /// Assistant turn.
    Assistant,
}

/// One chat transcript entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Sender role.
    pub role: ChatRole,
    /// Message content.
    pub content: String,
}

impl ChatMessage {
    /// Convenience constructor.
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }
}

/// Payload of `LlmCommand::StreamChat` (PSD 4.2).
#[derive(Debug, Clone)]
pub struct ChatRequest {
    /// Target model ID from discovery.
    pub model_id: String,
    /// Transcript to send.
    pub messages: Vec<ChatMessage>,
    /// Sampling temperature override.
    pub temperature: Option<f64>,
    /// Max generated tokens override.
    pub max_tokens: Option<u32>,
    /// Requested context budget (PSD memory window: small_8k / medium_16k /
    /// large_32k). Providers snap it onto their supported ladder — Ollama
    /// maps it to `options.num_ctx` (PSD 6.3.1) to prevent silent 4K
    /// truncation.
    pub context_window: Option<u32>,
    /// JSON schema for native structured output
    /// (`response_format: json_schema` / Ollama native `format`).
    pub json_schema: Option<serde_json::Value>,
}

/// Payload of `LlmCommand::CompleteJson(JsonExtractionRequest) -> Value`
/// (PSD 4.2).
#[derive(Debug, Clone)]
pub struct JsonExtractionRequest {
    /// The chat transcript carrying the extraction task.
    pub chat: ChatRequest,
    /// The JSON schema the answer must satisfy.
    pub schema: serde_json::Value,
}

/// One streamed chat update (PSD 4.2 `TokenStream`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatStreamChunk {
    /// Incremental assistant text.
    Delta { text: String },
    /// Stream finished; optional provider finish reason.
    Done { finish_reason: Option<String> },
}

// ---------------------------------------------------------------------------
// Provider trait (PSD 4.1 parent-child interface)
// ---------------------------------------------------------------------------

/// Domain interface every provider subfeature implements (PSD 4.1: the
/// manager talks to `ollama`/`lm_studio`/`unsloth_studio`/`custom_openai`
/// EXCLUSIVELY through this trait).
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Static identity/endpoint metadata.
    fn info(&self) -> &ProviderInfo;

    /// "Connect & Load Models" discovery (PSD 6.3): list available models.
    async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError>;

    /// Full (non-streaming) completion. The [`JsonFallbackEngine`] drives
    /// this twice when needed; streaming chat bypasses it.
    async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError>;

    /// Streaming chat completion. The provider owns its HTTP task and feeds
    /// the returned channel; the caller drains it until it closes. The
    /// channel is this codebase's `TokenStream` representation (PSD 4.2) —
    /// a tokio channel keeps the dependency graph pure-tokio and lets the
    /// assistant feature bridge chunks onto the GTK thread with
    /// `glib::spawn_future_local` later.
    async fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError>;

    /// Whether an API key is currently configured, for the preferences UI
    /// (PSD 6.3: conditional API key field + required-key hint). `None`
    /// when the provider does not use keys (Ollama) or does not expose the
    /// state.
    fn api_key_configured(&self) -> Option<bool> {
        None
    }
}

/// Concrete wrapper letting the manager downcast a subfeature's erased
/// [`DomainCapability`] payload back to [`LlmProvider`] (Rust cannot
/// downcast `dyn Any` to another trait object directly).
pub struct LlmProviderHandle(pub Arc<dyn LlmProvider>);

// `DomainCapability` is blanket-implemented for every Send+Sync+'static
// type, so the handle is erasable without a manual impl (PSD 4.1 bridge).

// ---------------------------------------------------------------------------
// SSE transport decoder (pure, incremental)
// ---------------------------------------------------------------------------

/// One decoded Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// `event:` field, when present.
    pub event: Option<String>,
    /// Joined `data:` payload (multi-line data joined with `\n`).
    pub data: String,
}

impl SseEvent {
    /// `true` when the payload is the OpenAI stream terminator.
    pub fn is_done_marker(&self) -> bool {
        self.data.trim() == "[DONE]"
    }
}

/// Incremental SSE decoder shared by every HTTP provider (PSD 6.3 shared
/// layer). Feed response body chunks via [`SseDecoder::push`]; complete
/// events come back in order. Comments (`: ...`) and unknown fields are
/// ignored; CRLF and split chunk boundaries are handled.
#[derive(Default)]
pub struct SseDecoder {
    buffer: String,
    current_event: Option<String>,
    current_data: Vec<String>,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one transport chunk, returning every event it completed.
    pub fn push(&mut self, chunk: &str) -> Vec<SseEvent> {
        self.buffer.push_str(chunk);
        let mut events = Vec::new();

        // Process only complete lines; keep the trailing fragment buffered.
        while let Some(newline) = self.buffer.find('\n') {
            let line: String = self.buffer.drain(..=newline).collect();
            let line = line.trim_end_matches(['\n', '\r']);
            if let Some(event) = self.handle_line(line) {
                events.push(event);
            }
        }
        events
    }

    /// Flush a stream that ended without a final blank line.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let tail = std::mem::take(&mut self.buffer);
        let mut events = Vec::new();
        if let Some(event) = self.handle_line(tail.trim_end_matches('\r')) {
            events.push(event);
        }
        if let Some(event) = self.take_event() {
            events.push(event);
        }
        events
    }

    /// Handle one complete line; returns an event when the line dispatches
    /// one (blank line after buffered fields).
    fn handle_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.take_event();
        }
        if line.starts_with(':') {
            return None; // comment / keep-alive
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "event" => self.current_event = Some(value.to_string()),
            "data" => self.current_data.push(value.to_string()),
            _ => {} // id / retry / unknown — ignored
        }
        None
    }

    /// Assemble and clear the pending event, if any field was seen.
    fn take_event(&mut self) -> Option<SseEvent> {
        if self.current_event.is_none() && self.current_data.is_empty() {
            return None;
        }
        let event = SseEvent {
            event: self.current_event.take(),
            data: self.current_data.join("\n"),
        };
        self.current_data.clear();
        Some(event)
    }
}

// ---------------------------------------------------------------------------
// Structured-output helpers (PSD 6.3 JSON fallback engine)
// ---------------------------------------------------------------------------

/// Strip markdown fences and extract the first parseable JSON value from a
/// model answer (fallback step 2 of PSD 6.3: "markdown fence strip").
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    let trimmed = text.trim();
    let candidate = if let Some(start) = trimmed.find("```") {
        // Take the first fenced block; skip an optional language tag line.
        let body = &trimmed[start + 3..];
        let body = body.strip_prefix("json").unwrap_or(body);
        let body = body.strip_prefix("JSON").unwrap_or(body);
        let end = body.find("```").unwrap_or(body.len());
        body[..end].trim()
    } else {
        trimmed
    };

    if let Ok(value) = serde_json::from_str(candidate) {
        return Some(value);
    }
    // Last resort: the model wrapped JSON in prose — take the widest
    // brace/bracket span and retry once.
    let first = candidate.find(['{', '['])?;
    let last = candidate.rfind(['}', ']'])?;
    if last > first {
        serde_json::from_str(&candidate[first..=last]).ok()
    } else {
        None
    }
}

/// Whether a provider honors native JSON schema output, learned at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonSchemaCapability {
    /// Attempt 1 (native `response_format`/`format`) produced valid JSON.
    NativeSupported,
    /// The provider ignored or rejected the schema; explicit JSON-only retry
    /// is the working path.
    NativeUnsupported,
}

/// Session-scoped capability cache shared by every engine instance in the
/// process (PSD 6.3: "session-scoped capability cache").
pub type JsonCapabilityCache = Arc<Mutex<HashMap<String, JsonSchemaCapability>>>;

/// 2-attempt structured JSON fallback engine (PSD 6.3):
///
/// 1. **Native schema attempt** — provider called with `json_schema`
///    attached; the answer is validated via [`extract_json`] (which includes
///    the markdown fence strip). Success caches
///    [`JsonSchemaCapability::NativeSupported`].
/// 2. **Explicit JSON-only retry** — the request is re-sent WITHOUT the
///    schema and with a strict "JSON only" instruction appended. Success
///    caches [`JsonSchemaCapability::NativeUnsupported`] so later calls skip
///    the wasted native attempt.
///
/// The engine trusts the cache: a provider known to support the schema gets
/// exactly one native attempt; a known-unsupported provider goes straight to
/// the JSON-only form.
pub struct JsonFallbackEngine {
    cache: JsonCapabilityCache,
}

impl JsonFallbackEngine {
    /// Engine over a (possibly shared) capability cache.
    pub fn new(cache: JsonCapabilityCache) -> Self {
        Self { cache }
    }

    /// Instruction appended to the JSON-only retry attempt.
    pub const JSON_ONLY_INSTRUCTION: &'static str =
        "Respond with a single valid JSON value only. No markdown fences, \
         no prose, no explanation — JSON only.";

    /// Run the fallback ladder for one extraction request.
    pub async fn complete(
        &self,
        provider: &dyn LlmProvider,
        request: &JsonExtractionRequest,
    ) -> Result<serde_json::Value, LlmError> {
        let provider_id = provider.info().id;
        let cached = self.capability(provider_id);

        let native_request = Self::with_schema(request);
        let plain_request = Self::json_only(request);

        /// Outcome of the native-schema attempt (drives capability caching).
        enum NativeAttempt {
            /// Native call succeeded (text may still be unparseable).
            Completed,
            /// Native call failed (transport or provider-side rejection) and
            /// the JSON-only retry already served as attempt 2.
            Failed,
            /// Skipped entirely (cached `NativeUnsupported`).
            Skipped,
        }

        let (text, native_outcome) = match cached {
            // Known-unsupported: skip the native attempt entirely.
            Some(JsonSchemaCapability::NativeUnsupported) => {
                (provider.complete(&plain_request).await?, NativeAttempt::Skipped)
            }
            // Known-supported (or unknown): try the native schema first.
            _ => match provider.complete(&native_request).await {
                Ok(text) => (text, NativeAttempt::Completed),
                Err(_native_err) => {
                    // Native attempt rejected (transport or provider-side):
                    // the retry IS the explicit JSON-only attempt.
                    (provider.complete(&plain_request).await?, NativeAttempt::Failed)
                }
            },
        };

        if let Some(value) = extract_json(&text) {
            match native_outcome {
                NativeAttempt::Completed => {
                    self.remember(provider_id, JsonSchemaCapability::NativeSupported);
                }
                // A successful JSON-only retry right after a rejected native
                // attempt is direct evidence the provider ignores schemas.
                NativeAttempt::Failed => {
                    self.remember(provider_id, JsonSchemaCapability::NativeUnsupported);
                }
                NativeAttempt::Skipped => {}
            }
            return Ok(value);
        }

        // PSD fallback ladder: the native attempt produced no parseable JSON
        // — run the explicit JSON-only retry (attempt 2) and report ITS
        // output on failure (the last attempt is the diagnostic that counts).
        let last_output = if matches!(native_outcome, NativeAttempt::Completed) {
            let retry_text = provider.complete(&plain_request).await?;
            if let Some(value) = extract_json(&retry_text) {
                self.remember(provider_id, JsonSchemaCapability::NativeUnsupported);
                return Ok(value);
            }
            retry_text
        } else {
            text
        };

        Err(LlmError::JsonFallbackExhausted {
            provider: provider_id.to_string(),
            last_output: redact(&last_output),
        })
    }

    /// Build the native-schema variant of the request.
    fn with_schema(request: &JsonExtractionRequest) -> ChatRequest {
        let mut chat = request.chat.clone();
        chat.json_schema = Some(request.schema.clone());
        chat
    }

    /// Build the explicit JSON-only variant (schema removed, instruction
    /// appended).
    fn json_only(request: &JsonExtractionRequest) -> ChatRequest {
        let mut chat = request.chat.clone();
        chat.json_schema = None;
        chat.messages.push(ChatMessage::new(
            ChatRole::System,
            Self::JSON_ONLY_INSTRUCTION,
        ));
        chat
    }

    fn capability(&self, provider_id: &str) -> Option<JsonSchemaCapability> {
        self.cache
            .lock()
            .expect("capability cache mutex")
            .get(provider_id)
            .copied()
    }

    fn remember(&self, provider_id: &str, capability: JsonSchemaCapability) {
        self.cache
            .lock()
            .expect("capability cache mutex")
            .insert(provider_id.to_string(), capability);
    }
}

/// Trim long model output for error diagnostics.
fn redact(text: &str) -> String {
    const LIMIT: usize = 400;
    if text.len() <= LIMIT {
        text.to_string()
    } else {
        let mut cut = LIMIT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…[truncated]", &text[..cut])
    }
}

/// Parse one OpenAI-compatible `chat.completion.chunk` SSE data payload into
/// a [`ChatStreamChunk`] (shared by LM Studio / Unsloth Studio /
/// custom_openai, PSD 6.3.2–6.3.4). `None` for role-only/empty deltas.
pub fn parse_openai_chat_chunk(data: &str) -> Option<ChatStreamChunk> {
    if data.trim() == "[DONE]" {
        return Some(ChatStreamChunk::Done { finish_reason: None });
    }
    let value: serde_json::Value = serde_json::from_str(data).ok()?;
    let choice = value.get("choices")?.get(0)?;
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|reason| reason.as_str())
        .map(str::to_string);
    let delta_text = choice
        .get("delta")
        .and_then(|delta| delta.get("content"))
        .and_then(|content| content.as_str())
        .map(str::to_string);

    match (delta_text, finish_reason) {
        (Some(text), _) if !text.is_empty() => Some(ChatStreamChunk::Delta { text }),
        (None, Some(reason)) => Some(ChatStreamChunk::Done {
            finish_reason: Some(reason),
        }),
        _ => None,
    }
}

/// Manual `fmt::Debug` is intentionally not derived on the engine: the cache
/// may hold provider IDs only, and the default derive adds nothing useful.
impl fmt::Debug for JsonFallbackEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsonFallbackEngine")
            .field(
                "cached_providers",
                &self
                    .cache
                    .lock()
                    .expect("capability cache mutex")
                    .keys()
                    .cloned()
                    .collect::<Vec<String>>(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- SSE decoder ------------------------------------------------------

    #[test]
    fn sse_decodes_basic_openai_chunks() {
        let mut decoder = SseDecoder::new();
        let events = decoder.push("data: {\"a\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].data, "{\"a\":1}");
        assert!(!events[0].is_done_marker());
        assert!(events[1].is_done_marker());
        assert!(events[1].event.is_none());
    }

    #[test]
    fn sse_handles_crlf_comments_and_event_fields() {
        let mut decoder = SseDecoder::new();
        let events = decoder.push(": keep-alive\r\n\r\nevent: error\r\ndata: boom\r\n\r\n");
        assert_eq!(events.len(), 1, "comment-only block dispatches nothing");
        assert_eq!(events[0].event.as_deref(), Some("error"));
        assert_eq!(events[0].data, "boom");
    }

    #[test]
    fn sse_reassembles_chunks_split_across_pushes() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.push("data: {\"del").is_empty());
        assert!(decoder.push("ta\":\"hi\"}\n").is_empty(), "no blank line yet");
        let events = decoder.push("\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "{\"delta\":\"hi\"}");
    }

    #[test]
    fn sse_joins_multiline_data_and_finishes_without_blank_line() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.push("data: line1\ndata: line2\n").is_empty());
        let events = decoder.finish();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "line1\nline2");
    }

    // ---- OpenAI chunk mapping ---------------------------------------------

    #[test]
    fn openai_chunk_maps_delta_done_and_ignores_empty() {
        assert_eq!(
            parse_openai_chat_chunk(
                "{\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}"
            ),
            Some(ChatStreamChunk::Delta { text: "Hel".into() })
        );
        assert_eq!(
            parse_openai_chat_chunk(
                "{\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}"
            ),
            Some(ChatStreamChunk::Done {
                finish_reason: Some("stop".into())
            })
        );
        assert_eq!(
            parse_openai_chat_chunk("[DONE]"),
            Some(ChatStreamChunk::Done { finish_reason: None })
        );
        assert_eq!(
            parse_openai_chat_chunk("{\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}"),
            None,
            "role-only delta carries no user-visible content"
        );
        assert_eq!(parse_openai_chat_chunk("not json"), None);
    }

    // ---- JSON extraction ---------------------------------------------------

    #[test]
    fn extract_json_parses_plain_fenced_and_wrapped_output() {
        assert_eq!(extract_json("{\"a\":1}"), Some(serde_json::json!({"a":1})));
        assert_eq!(
            extract_json("```json\n{\"a\":2}\n```"),
            Some(serde_json::json!({"a":2})),
            "markdown fence strip (PSD fallback step 2)"
        );
        assert_eq!(
            extract_json("Sure! Here it is: [1, 2, 3] hope that helps"),
            Some(serde_json::json!([1, 2, 3])),
            "prose-wrapped JSON is recovered via the span heuristic"
        );
        assert_eq!(extract_json("no json here"), None);
    }

    // ---- Fallback engine ---------------------------------------------------

    /// Mock provider whose answers are scripted per attempt kind.
    struct ScriptedProvider {
        info: ProviderInfo,
        /// Answer for the native-schema attempt.
        native_answer: String,
        /// Answer for the JSON-only attempt.
        plain_answer: String,
        /// Fail the native attempt with a transport error instead of text.
        native_errors: bool,
        native_calls: Mutex<usize>,
        plain_calls: Mutex<usize>,
    }

    #[async_trait]
    impl LlmProvider for ScriptedProvider {
        fn info(&self) -> &ProviderInfo {
            &self.info
        }

        async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
            Ok(Vec::new())
        }

        async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError> {
            if request.json_schema.is_some() {
                *self.native_calls.lock().expect("native call counter") += 1;
                if self.native_errors {
                    return Err(LlmError::NoProvider("scripted".into()));
                }
                Ok(self.native_answer.clone())
            } else {
                *self.plain_calls.lock().expect("plain call counter") += 1;
                assert!(
                    request
                        .messages
                        .iter()
                        .any(|m| m.content == JsonFallbackEngine::JSON_ONLY_INSTRUCTION),
                    "JSON-only attempt must append the strict instruction"
                );
                Ok(self.plain_answer.clone())
            }
        }

        async fn stream_chat(
            &self,
            _request: ChatRequest,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError> {
            Err(LlmError::NoProvider("scripted".into()))
        }
    }

    fn scripted(
        id: &'static str,
        native_answer: &str,
        plain_answer: &str,
        native_errors: bool,
    ) -> ScriptedProvider {
        ScriptedProvider {
            info: ProviderInfo {
                id,
                display_name: id,
                default_base_url: "http://127.0.0.1:1",
                requires_api_key: false,
                optional_api_key: false,
                native_json_schema_hint: true,
            },
            native_answer: native_answer.to_string(),
            plain_answer: plain_answer.to_string(),
            native_errors,
            native_calls: Mutex::new(0),
            plain_calls: Mutex::new(0),
        }
    }

    fn request() -> JsonExtractionRequest {
        JsonExtractionRequest {
            chat: ChatRequest {
                model_id: "m".into(),
                messages: vec![ChatMessage::new(ChatRole::User, "extract")],
                temperature: None,
                max_tokens: None,
                context_window: None,
                json_schema: None,
            },
            schema: serde_json::json!({"type": "object"}),
        }
    }

    #[tokio::test]
    async fn native_success_caches_support() {
        let cache: JsonCapabilityCache = Arc::default();
        let provider = scripted("p1", "{\"ok\":true}", "", false);
        let engine = JsonFallbackEngine::new(Arc::clone(&cache));

        let value = engine.complete(&provider, &request()).await.unwrap();
        assert_eq!(value, serde_json::json!({"ok": true}));
        assert_eq!(*provider.native_calls.lock().unwrap(), 1);
        assert_eq!(*provider.plain_calls.lock().unwrap(), 0);
        assert_eq!(
            cache.lock().unwrap().get("p1"),
            Some(&JsonSchemaCapability::NativeSupported)
        );
    }

    #[tokio::test]
    async fn fenced_native_output_still_counts_as_supported() {
        let cache: JsonCapabilityCache = Arc::default();
        let provider = scripted("p2", "```json\n{\"ok\":1}\n```", "", false);
        let engine = JsonFallbackEngine::new(cache);

        let value = engine.complete(&provider, &request()).await.unwrap();
        assert_eq!(value, serde_json::json!({"ok": 1}));
        assert_eq!(*provider.plain_calls.lock().unwrap(), 0, "fence strip suffices");
    }

    #[tokio::test]
    async fn invalid_native_output_triggers_json_only_retry_and_caches_unsupported() {
        let cache: JsonCapabilityCache = Arc::default();
        let provider = scripted("p3", "I am a chatty model, no JSON.", "{\"ok\":2}", false);
        let engine = JsonFallbackEngine::new(Arc::clone(&cache));

        let value = engine.complete(&provider, &request()).await.unwrap();
        assert_eq!(value, serde_json::json!({"ok": 2}));
        assert_eq!(*provider.native_calls.lock().unwrap(), 1);
        assert_eq!(*provider.plain_calls.lock().unwrap(), 1);
        assert_eq!(
            cache.lock().unwrap().get("p3"),
            Some(&JsonSchemaCapability::NativeUnsupported)
        );

        // Session cache: the next call skips the native attempt entirely.
        let value = engine.complete(&provider, &request()).await.unwrap();
        assert_eq!(value, serde_json::json!({"ok": 2}));
        assert_eq!(*provider.native_calls.lock().unwrap(), 1, "cache skips native attempt");
        assert_eq!(*provider.plain_calls.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn native_transport_error_falls_back_to_json_only() {
        let cache: JsonCapabilityCache = Arc::default();
        let provider = scripted("p4", "", "{\"ok\":3}", true);
        let engine = JsonFallbackEngine::new(Arc::clone(&cache));

        let value = engine.complete(&provider, &request()).await.unwrap();
        assert_eq!(value, serde_json::json!({"ok": 3}));
        assert_eq!(*provider.plain_calls.lock().unwrap(), 1);
        assert_eq!(
            cache.lock().unwrap().get("p4"),
            Some(&JsonSchemaCapability::NativeUnsupported)
        );
    }

    #[tokio::test]
    async fn exhausted_fallback_reports_last_output() {
        let cache: JsonCapabilityCache = Arc::default();
        let provider = scripted("p5", "garbage one", "garbage two", false);
        let engine = JsonFallbackEngine::new(cache);

        let err = engine.complete(&provider, &request()).await.unwrap_err();
        match err {
            LlmError::JsonFallbackExhausted { provider, last_output } => {
                assert_eq!(provider, "p5");
                assert!(last_output.contains("garbage two"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
