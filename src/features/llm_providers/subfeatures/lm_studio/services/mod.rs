//! LM Studio provider services (PSD 6.3.2, tasks.json `P1-07`).
//!
//! Talks to a local LM Studio server:
//!
//! * discovery: `GET /api/v1/models` (REST shape: `models[]` with `state`
//!   and `max_context_length`), falling back to the OpenAI-shape
//!   `/v1/models` when the REST route is missing (older builds),
//! * optional model load: `POST /api/v1/models/load` with
//!   `context_length` and `flash_attention: true` (PSD 6.3.2),
//! * inference: `POST /v1/chat/completions` — SSE streaming decoded by the
//!   shared [`SseDecoder`] + `parse_openai_chat_chunk`, and
//!   `response_format: json_schema` for structured output,
//! * optional Bearer auth: the token comes from the Linux Secret Service
//!   (`llm_api_key:lm_studio`, PSD 5.3) and is applied to every request
//!   when configured.
//!
//! HTTP is isolated behind [`LmStudioTransport`]; every behavior is
//! verified OFFLINE against `fixtures/llm_servers/lmstudio_*` (PSD 7
//! fixture matrix).

use std::sync::RwLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::features::llm_providers::shared::{
    ChatRequest, ChatRole, ChatStreamChunk, LlmError, LlmProvider, ModelDescriptor, ProviderInfo,
    SseDecoder,
};

/// LM Studio's default local server (PSD 6.3.2).
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:1234";

/// Canonical Secret Service key for the optional Bearer token (PSD 5.3).
pub const SECRET_ID: &str = "llm_api_key:lm_studio";

/// Minimal HTTP surface LM Studio needs, so tests can replay fixtures
/// offline. Bearer tokens are passed per-call (never logged).
#[async_trait]
pub trait LmStudioTransport: Send + Sync {
    /// `GET {base_url}{path}` with optional bearer → (status, body).
    async fn get(&self, path: &str, bearer: Option<&str>) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` with a JSON body → (status, body).
    async fn post(
        &self,
        path: &str,
        body: &str,
        bearer: Option<&str>,
    ) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` streaming the response body as string chunks
    /// over the returned channel.
    async fn post_stream(
        &self,
        path: &str,
        body: &str,
        bearer: Option<&str>,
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
                provider: "lm_studio".into(),
                source,
            })?;
        Ok(Self {
            client,
            base_url: RwLock::new(base_url.to_string()),
        })
    }

    fn request_builder(
        &self,
        method: reqwest::Method,
        path: &str,
        bearer: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let base = self.base_url.read().expect("base url lock").clone();
        let mut request = self
            .client
            .request(method, format!("{base}{path}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if let Some(token) = bearer {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        request
    }
}

#[async_trait]
impl LmStudioTransport for ReqwestTransport {
    async fn get(&self, path: &str, bearer: Option<&str>) -> Result<(u16, String), LlmError> {
        let response = self
            .request_builder(reqwest::Method::GET, path, bearer)
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "lm_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "lm_studio".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post(
        &self,
        path: &str,
        body: &str,
        bearer: Option<&str>,
    ) -> Result<(u16, String), LlmError> {
        let response = self
            .request_builder(reqwest::Method::POST, path, bearer)
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "lm_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "lm_studio".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post_stream(
        &self,
        path: &str,
        body: &str,
        bearer: Option<&str>,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
        let response = self
            .request_builder(reqwest::Method::POST, path, bearer)
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "lm_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        if status >= 400 {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Status {
                provider: "lm_studio".into(),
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

/// LM Studio REST discovery shape (`GET /api/v1/models`, fixture:
/// `lmstudio_v1_models.json`).
#[derive(Deserialize)]
struct RestModelsResponse {
    #[serde(default)]
    models: Vec<RestModel>,
}

#[derive(Deserialize)]
struct RestModel {
    id: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default)]
    quantization: Option<String>,
}

/// OpenAI-shape discovery (`GET /v1/models` fallback on older builds).
#[derive(Deserialize)]
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModel>,
}

#[derive(Deserialize)]
struct OpenAiModel {
    id: String,
}

/// Non-streaming chat completion (`POST /v1/chat/completions` with
/// `stream: false`).
#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    #[serde(default)]
    message: Option<ChatMessageContent>,
}

#[derive(Deserialize)]
struct ChatMessageContent {
    #[serde(default)]
    content: String,
}

/// Parse discovery responses of both shapes. The REST shape carries
/// `state` (`loaded` / `not-loaded`) and `max_context_length`; the OpenAI
/// shape only carries ids.
pub fn parse_models(body: &str) -> Result<Vec<ModelDescriptor>, LlmError> {
    if let Ok(rest) = serde_json::from_str::<RestModelsResponse>(body)
        && !rest.models.is_empty()
    {
        return Ok(rest
            .models
            .into_iter()
            .map(|model| ModelDescriptor {
                display_name: match &model.quantization {
                    Some(q) => format!("{} · {}", model.id, q),
                    None => model.id.clone(),
                },
                id: model.id,
                context_window: model
                    .max_context_length
                    .map(|length| length.min(u32::MAX as u64) as u32),
                loaded: model.state.as_deref() == Some("loaded"),
            })
            .collect());
    }

    let openai: OpenAiModelsResponse = serde_json::from_str(body).map_err(|err| {
        LlmError::Status {
            provider: "lm_studio".into(),
            status: 200,
            body: format!("unparseable models response: {err}"),
        }
    })?;
    Ok(openai
        .data
        .into_iter()
        .map(|model| ModelDescriptor {
            display_name: model.id.clone(),
            id: model.id,
            context_window: None,
            loaded: false,
        })
        .collect())
}

/// Parse a non-streaming `/v1/chat/completions` response body.
pub fn parse_chat_response(body: &str) -> Result<String, LlmError> {
    let parsed: ChatResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "lm_studio".into(),
        status: 200,
        body: format!("unparseable chat response: {err}"),
    })?;
    let content = parsed
        .choices
        .first()
        .and_then(|choice| choice.message.as_ref())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    Ok(content)
}

/// Build the `/v1/chat/completions` request body. Structured output rides
/// in `response_format: json_schema` (PSD 6.3.2); no schema → key omitted.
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
    });
    if let Some(schema) = &request.json_schema {
        body["response_format"] = serde_json::json!({
            "type": "json_schema",
            "json_schema": {
                "name": "slackmem_structured_output",
                "strict": true,
                "schema": schema,
            },
        });
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = serde_json::json!(temperature);
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = serde_json::json!(max_tokens);
    }
    body.to_string()
}

/// Build the `POST /api/v1/models/load` body (PSD 6.3.2): `context_length`
/// when the caller pins one, `flash_attention` always on.
pub fn build_load_body(model: &str, context_length: Option<u32>) -> String {
    let mut body = serde_json::json!({
        "model": model,
        "flash_attention": true,
    });
    if let Some(length) = context_length {
        body["context_length"] = serde_json::json!(length);
    }
    body.to_string()
}

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

/// The LM Studio [`LlmProvider`] implementation (PSD 6.3.2).
pub struct LmStudioProvider<T: LmStudioTransport = ReqwestTransport> {
    transport: T,
    /// Optional Bearer token (oo7-backed, PSD 5.3). Kept out of logs;
    /// `bearer_configured` reports presence without exposing the value.
    bearer: RwLock<Option<String>>,
}

impl<T: LmStudioTransport> LmStudioProvider<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            bearer: RwLock::new(None),
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Replace the optional Bearer token (`None` clears it).
    pub fn set_bearer(&self, token: Option<String>) {
        *self.bearer.write().expect("bearer lock") = token;
    }

    /// Whether a Bearer token is configured (presence only — never the
    /// value itself).
    pub fn bearer_configured(&self) -> bool {
        self.bearer.read().expect("bearer lock").is_some()
    }

    fn auth(&self) -> Option<String> {
        self.bearer.read().expect("bearer lock").clone()
    }

    fn status_error(status: u16, body: &str) -> LlmError {
        LlmError::Status {
            provider: "lm_studio".into(),
            status,
            body: body.trim().to_string(),
        }
    }
}

#[async_trait]
impl<T: LmStudioTransport> LlmProvider for LmStudioProvider<T> {
    fn info(&self) -> &ProviderInfo {
        static INFO: ProviderInfo = ProviderInfo {
            id: "lm_studio",
            display_name: "LM Studio",
            default_base_url: DEFAULT_BASE_URL,
            // PSD 6.3.2: Bearer auth is OPTIONAL (oo7-backed when set).
            requires_api_key: false,
            optional_api_key: true,
            native_json_schema_hint: true,
        };
        &INFO
    }

    async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
        let auth = self.auth();
        let (status, body) = self
            .transport
            .get("/api/v1/models", auth.as_deref())
            .await?;
        // PSD 6.3.2: fall back to the OpenAI-shape route on 404.
        let (status, body) = if status == 404 {
            self.transport.get("/v1/models", auth.as_deref()).await?
        } else {
            (status, body)
        };
        if status >= 400 {
            return Err(Self::status_error(status, &body));
        }
        parse_models(&body)
    }

    async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError> {
        let body = build_chat_body(request, false);
        let (status, response) = self
            .transport
            .post("/v1/chat/completions", &body, self.auth().as_deref())
            .await?;
        if status >= 400 {
            return Err(Self::status_error(status, &response));
        }
        parse_chat_response(&response)
    }

    async fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError> {
        let body = build_chat_body(&request, true);
        let mut chunks = self
            .transport
            .post_stream("/v1/chat/completions", &body, self.auth().as_deref())
            .await?;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<ChatStreamChunk, LlmError>>(32);

        tokio::spawn(async move {
            let mut decoder = SseDecoder::new();
            while let Some(item) = chunks.recv().await {
                let chunk = match item {
                    Ok(chunk) => chunk,
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                };
                for event in decoder.push(&chunk) {
                    // `[DONE]` and deltas flow through the shared parser;
                    // comments/keep-alives carry no data and are skipped.
                    if let Some(chunk_item) = parse_openai_chat_chunk(&event.data)
                        && tx.send(Ok(chunk_item)).await.is_err()
                    {
                        return;
                    }
                }
            }
            for event in decoder.finish() {
                if let Some(chunk_item) = parse_openai_chat_chunk(&event.data) {
                    let _ = tx.send(Ok(chunk_item)).await;
                }
            }
        });

        Ok(rx)
    }

    fn api_key_configured(&self) -> Option<bool> {
        Some(self.bearer_configured())
    }
}

impl<T: LmStudioTransport> LmStudioProvider<T> {
    /// Optional model load (PSD 6.3.2): `POST /api/v1/models/load` with
    /// `context_length` and `flash_attention: true`.
    pub async fn load_model(
        &self,
        model: &str,
        context_length: Option<u32>,
    ) -> Result<(), LlmError> {
        let body = build_load_body(model, context_length);
        let (status, response) = self
            .transport
            .post("/api/v1/models/load", &body, self.auth().as_deref())
            .await?;
        if status >= 400 {
            return Err(Self::status_error(status, &response));
        }
        Ok(())
    }
}

/// Shared SSE parsing helpers re-exported for test clarity.
use crate::features::llm_providers::shared::parse_openai_chat_chunk;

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

    // ---- discovery (offline fixtures) ---------------------------------------

    #[test]
    fn rest_shape_models_carry_state_and_context() {
        let models = parse_models(&fixture("lmstudio_v1_models.json")).expect("parse");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen3-14b-instruct");
        assert!(models[0].loaded, "state=loaded");
        assert_eq!(models[0].context_window, Some(32768));
        assert!(
            models[0].display_name.contains("Q4_K_M"),
            "quantization joins the display name"
        );
        assert!(!models[1].loaded, "state=not-loaded");
        assert_eq!(models[1].context_window, Some(32768));
    }

    #[test]
    fn openai_shape_models_fall_back_to_ids_only() {
        let body = r#"{"object":"list","data":[{"id":"qwen3-14b-instruct","object":"model"}]}"#;
        let models = parse_models(body).expect("parse");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "qwen3-14b-instruct");
        assert!(models[0].context_window.is_none());
        assert!(!models[0].loaded);
    }

    #[tokio::test]
    async fn discovery_falls_back_to_v1_models_on_rest_404() {
        let transport = RecordingTransport {
            v1_models_status: 404,
            v1_models_body: String::new(),
            v0_models_body: r#"{"data":[{"id":"fallback-model"}]}"#.into(),
            chat_body: String::new(),
            chat_status: 200,
            load_status: 200,
            stream: String::new(),
            ..Default::default()
        };
        let provider = LmStudioProvider::new(transport);
        let models = provider.discover_models().await.expect("fallback works");
        assert_eq!(models[0].id, "fallback-model");
        assert_eq!(
            provider.transport().paths.lock().unwrap().clone(),
            vec!["/api/v1/models".to_string(), "/v1/models".to_string()],
            "REST route probed first, OpenAI shape second"
        );
    }

    // ---- chat body ----------------------------------------------------------

    #[test]
    fn chat_body_uses_response_format_json_schema() {
        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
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
            serde_json::from_str(&build_chat_body(&request, true)).expect("valid JSON body");
        assert_eq!(body["model"], "qwen3-14b-instruct");
        assert_eq!(body["stream"], true);
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(
            body["response_format"]["json_schema"]["schema"]["type"],
            "object",
            "schema carried verbatim under json_schema.schema"
        );
        assert_eq!(body["messages"][0]["role"], "system");
    }

    #[test]
    fn chat_body_omits_response_format_without_schema() {
        let request = ChatRequest {
            model_id: "qwen3-8b-instruct".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: Some(0.3),
            max_tokens: Some(512),
            context_window: None,
            json_schema: None,
        };
        let body: serde_json::Value =
            serde_json::from_str(&build_chat_body(&request, false)).expect("valid JSON body");
        assert_eq!(body["stream"], false);
        assert!(body.get("response_format").is_none());
        assert_eq!(body["temperature"], 0.3);
        assert_eq!(body["max_tokens"], 512);
    }

    #[test]
    fn load_body_pins_flash_attention_and_optional_context() {
        let with_ctx: serde_json::Value =
            serde_json::from_str(&build_load_body("qwen3-14b-instruct", Some(16384)))
                .expect("valid JSON body");
        assert_eq!(with_ctx["model"], "qwen3-14b-instruct");
        assert_eq!(with_ctx["context_length"], 16384);
        assert_eq!(with_ctx["flash_attention"], true);

        let without_ctx: serde_json::Value =
            serde_json::from_str(&build_load_body("qwen3-14b-instruct", None))
                .expect("valid JSON body");
        assert!(without_ctx.get("context_length").is_none());
        assert_eq!(without_ctx["flash_attention"], true);
    }

    // ---- streaming (offline fixture, split chunks) ---------------------------

    #[tokio::test]
    async fn stream_chat_decodes_sse_fixture_with_bearer() {
        let transport = RecordingTransport {
            stream: fixture("lmstudio_chat_stream.sse"),
            ..Default::default()
        };
        transport.set_base_url("http://127.0.0.1:1234".into());
        let provider = LmStudioProvider::new(transport);
        provider.set_bearer(Some("sk-lmstudio-test".into()));
        assert!(provider.bearer_configured());

        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "What did the team choose?")],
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
                // Keep the provider finish reason; the terminal `[DONE]`
                // marker carries none and must not overwrite it.
                ChatStreamChunk::Done { finish_reason } => done = finish_reason.or(done),
            }
        }
        assert_eq!(
            deltas.concat(),
            "For Project Phoenix caching, the team reversed Memcached and \
             standardized on Valkey 8 with TLS [M1].",
            "SSE chunk boundaries must not corrupt deltas"
        );
        assert_eq!(done.as_deref(), Some("stop"));
        assert_eq!(
            provider.transport().paths.lock().unwrap().last(),
            Some(&"/v1/chat/completions".to_string())
        );
        let seen_auth = provider
            .transport()
            .bearers
            .lock()
            .unwrap()
            .last()
            .cloned();
        assert_eq!(seen_auth.flatten().as_deref(), Some("sk-lmstudio-test"));
    }

    // ---- non-streaming completion + errors -----------------------------------

    #[tokio::test]
    async fn complete_parses_choices_message_content() {
        // The starter-kit extraction fixture wraps into a choices envelope.
        let extraction = fixture("structured_extraction_response.json");
        let chat_body = serde_json::json!({
            "choices": [
                { "message": { "role": "assistant", "content": extraction } }
            ]
        })
        .to_string();

        let transport = RecordingTransport {
            chat_body,
            chat_status: 200,
            ..Default::default()
        };
        let provider = LmStudioProvider::new(transport);

        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "extract")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({"type": "object"})),
        };
        let text = provider.complete(&request).await.expect("completion");
        assert!(text.contains("\"item_type\": \"decision\""));
        // The structured body actually parses as JSON (PSD fallback input).
        assert!(crate::features::llm_providers::shared::extract_json(&text).is_some());
    }

    #[tokio::test]
    async fn load_model_posts_flash_attention_payload() {
        let transport = RecordingTransport {
            load_status: 200,
            ..Default::default()
        };
        let provider = LmStudioProvider::new(transport);
        provider
            .load_model("qwen3-14b-instruct", Some(16384))
            .await
            .expect("load accepted");

        let bodies = provider.transport().bodies.lock().unwrap().clone();
        let last = bodies.last().expect("load body recorded");
        let parsed: serde_json::Value = serde_json::from_str(last).expect("valid JSON body");
        assert_eq!(parsed["model"], "qwen3-14b-instruct");
        assert_eq!(parsed["context_length"], 16384);
        assert_eq!(parsed["flash_attention"], true);
        assert_eq!(
            provider.transport().paths.lock().unwrap().last(),
            Some(&"/api/v1/models/load".to_string())
        );
    }

    #[tokio::test]
    async fn non_2xx_surfaces_status_error() {
        let transport = RecordingTransport {
            chat_status: 500,
            chat_body: "{\"error\": {\"message\": \"model failed to load\"}}".into(),
            ..Default::default()
        };
        let provider = LmStudioProvider::new(transport);
        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let err = provider.complete(&request).await.expect_err("500");
        match err {
            LlmError::Status { status, body, .. } => {
                assert_eq!(status, 500);
                assert!(body.contains("model failed to load"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn bearer_absent_by_default_and_cleared_on_none() {
        let transport = RecordingTransport::default();
        let provider = LmStudioProvider::new(transport);
        assert!(!provider.bearer_configured(), "no token configured");
        assert_eq!(provider.auth(), None);

        provider.set_bearer(Some("sk-x".into()));
        assert!(provider.bearer_configured());
        provider.set_bearer(None);
        assert!(!provider.bearer_configured());
    }

    // ---- recording transport -------------------------------------------------

    /// Fixture-replay transport that records paths/bodies/bearers for
    /// request-shape assertions.
    #[derive(Default)]
    struct RecordingTransport {
        v1_models_status: u16,
        v1_models_body: String,
        v0_models_body: String,
        chat_body: String,
        chat_status: u16,
        load_status: u16,
        stream: String,
        paths: std::sync::Mutex<Vec<String>>,
        bodies: std::sync::Mutex<Vec<String>>,
        bearers: std::sync::Mutex<Vec<Option<String>>>,
    }

    impl RecordingTransport {
        fn record(&self, path: &str, body: &str, bearer: Option<&str>) {
            self.paths.lock().unwrap().push(path.to_string());
            if !body.is_empty() {
                self.bodies.lock().unwrap().push(body.to_string());
            }
            self.bearers.lock().unwrap().push(bearer.map(str::to_string));
        }
    }

    #[async_trait]
    impl LmStudioTransport for RecordingTransport {
        async fn get(&self, path: &str, bearer: Option<&str>) -> Result<(u16, String), LlmError> {
            self.record(path, "", bearer);
            match path {
                "/api/v1/models" => Ok((self.v1_models_status, self.v1_models_body.clone())),
                "/v1/models" => Ok((200, self.v0_models_body.clone())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post(
            &self,
            path: &str,
            body: &str,
            bearer: Option<&str>,
        ) -> Result<(u16, String), LlmError> {
            self.record(path, body, bearer);
            match path {
                "/v1/chat/completions" => Ok((self.chat_status, self.chat_body.clone())),
                "/api/v1/models/load" => Ok((self.load_status, String::new())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post_stream(
            &self,
            path: &str,
            body: &str,
            bearer: Option<&str>,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
            self.record(path, body, bearer);
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let stream = self.stream.clone();
            tokio::spawn(async move {
                // 11-byte slices force mid-line, mid-event splits.
                for chunk in stream.as_bytes().chunks(11) {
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
}
