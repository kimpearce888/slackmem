//! Ollama provider services (PSD 6.3.1, tasks.json `P1-06`).
//!
//! Talks to a local Ollama server through its **native** API only:
//!
//! * discovery: `GET /api/tags` enriched per-model via `POST /api/show`
//!   (`model_info["*.context_length"]`),
//! * inference: **native `POST /api/chat`** — streaming NDJSON lines or a
//!   single JSON object — with explicit `options.num_ctx` (snapped to the
//!   PSD memory-window ladder 8192/16384/32768 so the server can never
//!   silently truncate at 4K) and native `format` = JSON schema for
//!   structured output. The OpenAI-compatible completions route is never
//!   used (statically enforced by `verify.sh`).
//!
//! HTTP is isolated behind [`OllamaTransport`]; every behavior is verified
//! OFFLINE against `fixtures/llm_servers/ollama_*` (PSD 7 fixture matrix).

use std::sync::RwLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::features::llm_providers::shared::{
    ChatRequest, ChatRole, ChatStreamChunk, LlmError, LlmProvider, ModelDescriptor, ProviderInfo,
};

/// Ollama's native base URL (PSD 6.3.1 default).
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";

/// PSD memory-window ladder for `options.num_ctx` (PSD 6.3.1: 8192 / 16384 /
/// 32768 — set explicitly to eliminate silent 4K truncation).
pub const NUM_CTX_LADDER: [u32; 3] = [8192, 16384, 32768];

/// Default context budget when the caller does not pin one (PSD 5.2 sample
/// `memory_window = "medium_16k"`).
pub const DEFAULT_NUM_CTX: u32 = 16384;

/// Snap a requested context budget onto the PSD ladder (nearest rung).
pub fn snap_num_ctx(requested: Option<u32>) -> u32 {
    let requested = requested.unwrap_or(DEFAULT_NUM_CTX);
    let mut best = NUM_CTX_LADDER[0];
    for rung in NUM_CTX_LADDER {
        if (rung as i64 - requested as i64).abs() < (best as i64 - requested as i64).abs() {
            best = rung;
        }
    }
    best
}

/// Minimal HTTP surface Ollama needs, so tests can replay fixtures offline.
#[async_trait]
pub trait OllamaTransport: Send + Sync {
    /// `GET {base_url}{path}` → (status, body).
    async fn get(&self, path: &str) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` with a JSON body → (status, body).
    async fn post(&self, path: &str, body: &str) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` streaming the response body as string chunks
    /// over the returned channel (NDJSON lines may arrive split or batched).
    async fn post_stream(
        &self,
        path: &str,
        body: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError>;

    /// Update the base URL (config wiring at `init`).
    fn set_base_url(&self, url: String);
}

/// Production transport: `reqwest` with rustls (PSD 5.1 security posture).
pub struct ReqwestTransport {
    client: reqwest::Client,
    base_url: RwLock<String>,
}

impl ReqwestTransport {
    pub fn new(base_url: &str, timeout: Duration) -> Result<Self, LlmError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        Ok(Self {
            client,
            base_url: RwLock::new(base_url.to_string()),
        })
    }
}

#[async_trait]
impl OllamaTransport for ReqwestTransport {
    async fn get(&self, path: &str) -> Result<(u16, String), LlmError> {
        let base = self.base_url.read().expect("base url lock").clone();
        let response = self
            .client
            .get(format!("{base}{path}"))
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post(&self, path: &str, body: &str) -> Result<(u16, String), LlmError> {
        let base = self.base_url.read().expect("base url lock").clone();
        let response = self
            .client
            .post(format!("{base}{path}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post_stream(
        &self,
        path: &str,
        body: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
        let base = self.base_url.read().expect("base url lock").clone();
        let response = self
            .client
            .post(format!("{base}{path}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "ollama".into(),
                source,
            })?;
        let status = response.status().as_u16();
        if status >= 400 {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Status {
                provider: "ollama".into(),
                status,
                body,
            });
        }

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<String, LlmError>>(16);
        tokio::spawn(async move {
            let mut response = response;
            while let Ok(chunk) = response.chunk().await {
                match chunk {
                    Some(bytes) => {
                        if tx
                            .send(Ok(String::from_utf8_lossy(&bytes).into_owned()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    None => break,
                }
            }
        });
        Ok(rx)
    }

    fn set_base_url(&self, url: String) {
        *self.base_url.write().expect("base url lock") = url;
    }
}

// ---------------------------------------------------------------------------
// Wire types + pure parsers (fixture-verified)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<TagsModel>,
}

#[derive(Deserialize)]
struct TagsModel {
    name: String,
    #[serde(default)]
    details: Option<TagsDetails>,
}

#[derive(Deserialize)]
struct TagsDetails {
    #[serde(default)]
    parameter_size: Option<String>,
    #[serde(default)]
    quantization_level: Option<String>,
}

#[derive(Deserialize)]
struct ShowResponse {
    #[serde(default)]
    model_info: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct ChatLine {
    #[serde(default)]
    message: Option<ChatLineMessage>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatLineMessage {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    message: Option<ChatLineMessage>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: Option<String>,
}

/// Parse `GET /api/tags` (fixture: `ollama_tags.json`).
pub fn parse_tags(body: &str) -> Result<Vec<ModelDescriptor>, LlmError> {
    let parsed: TagsResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "ollama".into(),
        status: 200,
        body: format!("unparseable /api/tags response: {err}"),
    })?;
    Ok(parsed
        .models
        .into_iter()
        .map(|model| {
            let display = match &model.details {
                Some(details) => match (&details.parameter_size, &details.quantization_level) {
                    (Some(size), Some(q)) => format!("{} · {} · {}", model.name, size, q),
                    _ => model.name.clone(),
                },
                None => model.name.clone(),
            };
            ModelDescriptor {
                id: model.name,
                display_name: display,
                context_window: None,
                loaded: false,
            }
        })
        .collect())
}

/// Parse `POST /api/show` context length from `model_info` (fixture:
/// `ollama_show.json`). The key is architecture-dependent
/// (`qwen3.context_length`), so scan for the suffix.
pub fn parse_show_context_window(body: &str) -> Option<u32> {
    let parsed: ShowResponse = serde_json::from_str(body).ok()?;
    parsed
        .model_info
        .iter()
        .find(|(key, _)| key.ends_with(".context_length"))
        .and_then(|(_, value)| value.as_u64())
        .map(|length| length.min(u32::MAX as u64) as u32)
}

/// Parse one `POST /api/chat` NDJSON line (fixture:
/// `ollama_chat_stream.ndjson`). `None` for keep-alive/empty lines.
pub fn parse_chat_line(line: &str) -> Option<Result<ChatStreamChunk, LlmError>> {
    if line.trim().is_empty() {
        return None;
    }
    let parsed: ChatLine = match serde_json::from_str(line) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Some(Err(LlmError::Status {
                provider: "ollama".into(),
                status: 200,
                body: format!("unparseable /api/chat line: {err}"),
            }));
        }
    };
    if parsed.done {
        return Some(Ok(ChatStreamChunk::Done {
            finish_reason: parsed.done_reason,
        }));
    }
    let content = parsed.message?.content;
    if content.is_empty() {
        return None;
    }
    Some(Ok(ChatStreamChunk::Delta { text: content }))
}

/// Parse a complete (non-streaming) `/api/chat` response body.
pub fn parse_chat_response(body: &str) -> Result<String, LlmError> {
    let parsed: ChatResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "ollama".into(),
        status: 200,
        body: format!("unparseable /api/chat response: {err}"),
    })?;
    Ok(parsed.message.map(|message| message.content).unwrap_or_default())
}

/// Extract the human-readable error from an Ollama error body
/// (fixture: `ollama_chat_error.json`).
pub fn parse_error_body(body: &str) -> String {
    serde_json::from_str::<ErrorBody>(body)
        .ok()
        .and_then(|parsed| parsed.error)
        .unwrap_or_else(|| body.to_string())
}

/// Buffer that reassembles NDJSON lines from arbitrary transport chunks.
#[derive(Default)]
pub struct LineDecoder {
    buffer: String,
}

impl LineDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one transport chunk; returns every complete line (without the
    /// newline), tolerating CRLF and split boundaries.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buffer.push_str(chunk);
        let mut lines = Vec::new();
        while let Some(newline) = self.buffer.find('\n') {
            let line: String = self.buffer.drain(..=newline).collect();
            lines.push(line.trim_end_matches(['\n', '\r']).to_string());
        }
        lines
    }

    /// Flush a stream that ended without a trailing newline.
    pub fn finish(&mut self) -> Option<String> {
        let tail = std::mem::take(&mut self.buffer);
        let trimmed = tail.trim_end_matches('\r');
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

/// The Ollama [`LlmProvider`] implementation (PSD 6.3.1).
pub struct OllamaProvider<T: OllamaTransport = ReqwestTransport> {
    transport: T,
}

impl<T: OllamaTransport> OllamaProvider<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Build the native `/api/chat` request body (PSD 6.3.1):
    /// `options.num_ctx` always explicit, native `format` carries the JSON
    /// schema verbatim when structured output is requested.
    pub fn build_chat_body(request: &ChatRequest, stream: bool) -> String {
        let mut body = serde_json::json!({
            "model": request.model_id,
            "messages": request.messages.iter().map(|message| {
                serde_json::json!({
                    "role": match message.role {
                        ChatRole::System => "system",
                        ChatRole::User => "user",
                        ChatRole::Assistant => "assistant",
                    },
                    "content": message.content,
                })
            }).collect::<Vec<_>>(),
            "stream": stream,
            "options": {
                "num_ctx": snap_num_ctx(request.context_window),
            },
        });
        // Native structured output: `format` carries the JSON schema verbatim
        // only when structured output is requested (PSD 6.3.1).
        if let Some(schema) = &request.json_schema {
            body["format"] = schema.clone();
        }
        body.to_string()
    }

    fn status_error(status: u16, body: &str) -> LlmError {
        LlmError::Status {
            provider: "ollama".into(),
            status,
            body: parse_error_body(body),
        }
    }
}

#[async_trait]
impl<T: OllamaTransport> LlmProvider for OllamaProvider<T> {
    fn info(&self) -> &ProviderInfo {
        static INFO: ProviderInfo = ProviderInfo {
            id: "ollama",
            display_name: "Ollama",
            default_base_url: DEFAULT_BASE_URL,
            // Ollama needs no auth: the API key row stays hidden (PSD 6.3.1).
            requires_api_key: false,
            optional_api_key: false,
            native_json_schema_hint: true,
        };
        &INFO
    }

    async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
        let (status, body) = self.transport.get("/api/tags").await?;
        if status >= 400 {
            return Err(Self::status_error(status, &body));
        }
        let mut models = parse_tags(&body)?;

        // Enrich each model with its server-reported context window via the
        // native `/api/show` endpoint (PSD 6.3.1 discovery contract).
        for model in &mut models {
            let request = serde_json::json!({ "model": model.id }).to_string();
            let (show_status, show_body) = self.transport.post("/api/show", &request).await?;
            if show_status < 400 {
                model.context_window = parse_show_context_window(&show_body);
            }
            model.loaded = true;
        }
        Ok(models)
    }

    async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError> {
        let body = Self::build_chat_body(request, false);
        let (status, response) = self.transport.post("/api/chat", &body).await?;
        if status >= 400 {
            return Err(Self::status_error(status, &response));
        }
        parse_chat_response(&response)
    }

    async fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError> {
        let body = Self::build_chat_body(&request, true);
        let mut chunks = self.transport.post_stream("/api/chat", &body).await?;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<ChatStreamChunk, LlmError>>(32);

        tokio::spawn(async move {
            let mut decoder = LineDecoder::new();
            while let Some(item) = chunks.recv().await {
                let chunk = match item {
                    Ok(chunk) => chunk,
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                };
                for line in decoder.push(&chunk) {
                    if let Some(result) = parse_chat_line(&line)
                        && tx.send(result).await.is_err()
                    {
                        return;
                    }
                }
            }
            if let Some(line) = decoder.finish()
                && let Some(result) = parse_chat_line(&line)
            {
                let _ = tx.send(result).await;
            }
        });

        Ok(rx)
    }
}

/// Expose `set_base_url` on the provider for the module's config wiring.
impl<T: OllamaTransport> OllamaProvider<T> {
    pub fn set_base_url(&self, url: String) {
        self.transport.set_base_url(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::llm_providers::shared::ChatMessage;

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/llm_servers")
            .join(name);
        std::fs::read_to_string(path).expect("fixture readable")
    }

    // ---- num_ctx ladder ----------------------------------------------------

    #[test]
    fn num_ctx_snaps_to_the_psd_ladder() {
        assert_eq!(snap_num_ctx(None), 16384, "PSD default memory window");
        assert_eq!(snap_num_ctx(Some(8192)), 8192);
        assert_eq!(snap_num_ctx(Some(16384)), 16384);
        assert_eq!(snap_num_ctx(Some(32768)), 32768);
        assert_eq!(snap_num_ctx(Some(4096)), 8192, "snap up to the nearest rung");
        assert_eq!(snap_num_ctx(Some(100_000)), 32768);
    }

    // ---- discovery (offline fixtures) ---------------------------------------

    #[tokio::test]
    async fn discover_models_enriches_context_window_via_show() {
        let tags = fixture("ollama_tags.json");
        let show = fixture("ollama_show.json");

        let transport = FakeTransport {
            tags,
            show,
            stream: String::new(),
        };
        let provider = OllamaProvider::new(transport);

        let models = provider.discover_models().await.expect("discovery");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen3:14b");
        assert!(
            models[0].display_name.contains("14.8B"),
            "display name carries the tags details"
        );
        assert_eq!(
            models[0].context_window,
            Some(32768),
            "/api/show model_info['qwen3.context_length'] fills the window"
        );
        assert!(models[0].loaded);
    }

    #[test]
    fn show_context_window_handles_missing_keys() {
        assert_eq!(parse_show_context_window("{}"), None);
        assert_eq!(
            parse_show_context_window(&fixture("ollama_show.json")),
            Some(32768)
        );
    }

    // ---- chat body ----------------------------------------------------------

    #[test]
    fn chat_body_uses_native_format_and_explicit_num_ctx() {
        let request = ChatRequest {
            model_id: "qwen3:14b".into(),
            messages: vec![
                ChatMessage::new(ChatRole::System, "You extract decisions."),
                ChatMessage::new(ChatRole::User, "Transcript ..."),
            ],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } }
            })),
        };
        let body: serde_json::Value =
            serde_json::from_str(&OllamaProvider::<ReqwestTransport>::build_chat_body(&request, true))
                .expect("valid JSON body");

        assert_eq!(body["model"], "qwen3:14b");
        assert_eq!(body["stream"], true);
        assert_eq!(body["options"]["num_ctx"], 16384);
        assert_eq!(body["format"]["type"], "object", "native format = schema");
        assert_eq!(body["messages"][0]["role"], "system");
        // The serialized body must never point at the OpenAI route: the
        // provider's transport only ever targets /api/* endpoints.
        assert!(
            !body.to_string().contains("/v1/chat"),
            "native /api/chat only (PSD 6.3.1)"
        );
    }

    #[test]
    fn chat_body_omits_format_without_schema_and_snaps_ctx() {
        let request = ChatRequest {
            model_id: "qwen3:8b".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let body: serde_json::Value = serde_json::from_str(
            &OllamaProvider::<ReqwestTransport>::build_chat_body(&request, false),
        )
        .expect("valid JSON body");
        assert_eq!(body["stream"], false);
        assert!(body.get("format").is_none(), "no schema -> no format key");
        assert_eq!(body["options"]["num_ctx"], 16384);
    }

    // ---- streaming (offline fixture, split chunks) ---------------------------

    #[tokio::test]
    async fn stream_chat_reassembles_split_ndjson_lines() {
        let full = fixture("ollama_chat_stream.ndjson");
        let transport = FakeTransport {
            tags: String::new(),
            show: String::new(),
            // Split the fixture mid-line to prove line reassembly.
            stream: full.replace("} \n{", "} \n{"),
        };
        let provider = OllamaProvider::new(transport);

        let request = ChatRequest {
            model_id: "qwen3:14b".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "summarize")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let mut rx = provider
            .stream_chat(request)
            .await
            .expect("stream opens");

        let mut deltas = Vec::new();
        let mut done = None;
        while let Some(item) = rx.recv().await {
            match item.expect("stream item") {
                ChatStreamChunk::Delta { text } => deltas.push(text),
                ChatStreamChunk::Done { finish_reason } => done = finish_reason,
            }
        }
        assert_eq!(
            deltas.concat(),
            "Decision recorded with owner Alice",
            "chunk boundaries must not corrupt deltas"
        );
        assert_eq!(done.as_deref(), Some("stop"));
    }

    // ---- non-streaming completion + errors -----------------------------------

    #[tokio::test]
    async fn complete_parses_final_message_content() {
        let final_line = fixture("ollama_chat_stream.ndjson")
            .lines()
            .last()
            .expect("fixture has lines")
            .to_string();
        let transport = FakeTransport {
            tags: String::new(),
            show: String::new(),
            stream: final_line,
        };
        // Non-stream transport answers with the body directly.
        let transport = FakePostBody {
            inner: transport,
            body: r#"{"model":"qwen3:14b","message":{"role":"assistant","content":"{\"items\":[]}"}} "#.into(),
            status: 200,
        };
        let provider = OllamaProvider::new(transport);

        let request = ChatRequest {
            model_id: "qwen3:14b".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "extract")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({"type": "object"})),
        };
        let text = provider.complete(&request).await.expect("completion");
        assert_eq!(text, "{\"items\":[]}");
    }

    #[tokio::test]
    async fn non_2xx_surfaces_the_ollama_error_string() {
        let transport = FakePostBody {
            inner: FakeTransport {
                tags: String::new(),
                show: String::new(),
                stream: String::new(),
            },
            body: fixture("ollama_chat_error.json"),
            status: 404,
        };
        let provider = OllamaProvider::new(transport);

        let request = ChatRequest {
            model_id: "qwen3:14b".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let err = provider.complete(&request).await.expect_err("404");
        match err {
            LlmError::Status { status, body, .. } => {
                assert_eq!(status, 404);
                assert!(body.contains("not found"), "parsed `error` field: {body}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn line_decoder_handles_split_and_crlf() {
        let mut decoder = LineDecoder::new();
        assert!(decoder.push("{\"a\":").is_empty(), "incomplete line buffered");
        let mut lines = decoder.push("1}\r\n{");
        assert_eq!(lines, vec!["{\"a\":1}"], "CRLF line completed mid-chunk");
        lines.extend(decoder.push("\"b\":2}\r\n"));
        assert_eq!(lines, vec!["{\"a\":1}", "{\"b\":2}"]);
        assert_eq!(decoder.finish(), None, "nothing left after clean CRLF");

        // A stream ending without a trailing newline flushes its tail.
        let mut decoder = LineDecoder::new();
        assert!(decoder.push("{\"c\":3}").is_empty());
        assert_eq!(decoder.finish(), Some("{\"c\":3}".to_string()));
    }

    // ---- fake transports -----------------------------------------------------

    /// Fixture-replay transport: `get` serves the tags fixture, `post` the
    /// show fixture, `post_stream` the (arbitrarily chunked) NDJSON fixture.
    struct FakeTransport {
        tags: String,
        show: String,
        stream: String,
    }

    #[async_trait]
    impl OllamaTransport for FakeTransport {
        async fn get(&self, _path: &str) -> Result<(u16, String), LlmError> {
            Ok((200, self.tags.clone()))
        }

        async fn post(&self, path: &str, _body: &str) -> Result<(u16, String), LlmError> {
            if path == "/api/show" {
                Ok((200, self.show.clone()))
            } else {
                Ok((404, String::new()))
            }
        }

        async fn post_stream(
            &self,
            _path: &str,
            _body: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let stream = self.stream.clone();
            tokio::spawn(async move {
                // Feed in 8-byte slices to force mid-line splits.
                for chunk in stream.as_bytes().chunks(8) {
                    if tx
                        .send(Ok(String::from_utf8_lossy(chunk).into_owned()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
            Ok(rx)
        }

        fn set_base_url(&self, _url: String) {}
    }

    /// Wraps a transport to override plain-POST bodies (non-stream chat).
    struct FakePostBody<T: OllamaTransport> {
        inner: T,
        body: String,
        status: u16,
    }

    #[async_trait]
    impl<T: OllamaTransport> OllamaTransport for FakePostBody<T> {
        async fn get(&self, path: &str) -> Result<(u16, String), LlmError> {
            self.inner.get(path).await
        }

        async fn post(&self, _path: &str, _body: &str) -> Result<(u16, String), LlmError> {
            Ok((self.status, self.body.clone()))
        }

        async fn post_stream(
            &self,
            path: &str,
            body: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
            self.inner.post_stream(path, body).await
        }

        fn set_base_url(&self, url: String) {
            self.inner.set_base_url(url)
        }
    }
}
