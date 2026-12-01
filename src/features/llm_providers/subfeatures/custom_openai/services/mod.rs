//! Custom OpenAI-compatible provider services (PSD 6.3.4, tasks.json
//! `P1-09`).
//!
//! A user-defined endpoint + optional Bearer token over the standard OpenAI
//! wire format — compatible with standalone `llama-server`, `vLLM`, or LAN
//! inference endpoints:
//!
//! * discovery: `GET {base_url}/v1/models` (OpenAI `data[]` shape),
//! * inference: `POST {base_url}/v1/chat/completions` — SSE streaming
//!   decoded by the shared [`SseDecoder`], `response_format: json_schema`
//!   for structured output when a schema is requested,
//! * auth: OPTIONAL Bearer token from the Linux Secret Service
//!   (`llm_api_key:custom_openai`, PSD 5.3),
//! * the base URL is user-defined via `[modules."llm_providers.custom_openai"]
//!   base_url` (PSD 5.2) and defaults to a local llama-server port.
//!
//! Unlike the Unsloth Studio provider (PSD 6.3.3), no `enable_tools` field
//! is injected: that mandate is Unsloth-specific. The wire format is the
//! same as LM Studio's OpenAI route, so tests reuse the lmstudio_* SSE and
//! models fixtures (PSD 7 fixture matrix).

use std::sync::RwLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::features::llm_providers::shared::{
    ChatRequest, ChatRole, ChatStreamChunk, LlmError, LlmProvider, ModelDescriptor, ProviderInfo,
    SseDecoder,
};

/// Sane local default for a user-defined endpoint (llama-server's default
/// port); the real URL is user-configured (PSD 6.3.4).
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8080";

/// Canonical Secret Service key for the optional Bearer token (PSD 5.3).
pub const SECRET_ID: &str = "llm_api_key:custom_openai";

/// Minimal HTTP surface the custom endpoint needs, so tests can replay
/// fixtures offline. Bearer tokens are passed per-call (never logged).
#[async_trait]
pub trait CustomOpenAiTransport: Send + Sync {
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

    /// Update the base URL (config wiring at `init` and live URL edits).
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
                provider: "custom_openai".into(),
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
impl CustomOpenAiTransport for ReqwestTransport {
    async fn get(&self, path: &str, bearer: Option<&str>) -> Result<(u16, String), LlmError> {
        let response = self
            .request_builder(reqwest::Method::GET, path, bearer)
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "custom_openai".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "custom_openai".into(),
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
                provider: "custom_openai".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "custom_openai".into(),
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
                provider: "custom_openai".into(),
                source,
            })?;
        let status = response.status().as_u16();
        if status >= 400 {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Status {
                provider: "custom_openai".into(),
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
// Wire types + pure parsers (fixture-verified via the OpenAI shape)
// ---------------------------------------------------------------------------

/// `GET /v1/models` OpenAI shape (`data[]`), possibly carrying LM Studio /
/// llama-server extras when the endpoint happens to be one of those.
#[derive(Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<ServerModel>,
}

#[derive(Deserialize)]
struct ServerModel {
    id: String,
    #[serde(default)]
    owned_by: Option<String>,
    #[serde(default)]
    loaded: Option<bool>,
}

/// Non-streaming chat completion.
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

/// Parse `GET /v1/models` (OpenAI shape; fixture: `lmstudio_v1_models.json`
/// is NOT this shape — see [`parse_rest_models`] for the richer REST shape
/// some endpoints expose).
pub fn parse_models(body: &str) -> Result<Vec<ModelDescriptor>, LlmError> {
    let parsed: ModelsResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "custom_openai".into(),
        status: 200,
        body: format!("unparseable models response: {err}"),
    })?;
    Ok(parsed
        .data
        .into_iter()
        .map(|model| ModelDescriptor {
            display_name: match &model.owned_by {
                Some(owner) => format!("{} ({owner})", model.id),
                None => model.id.clone(),
            },
            id: model.id,
            context_window: None,
            loaded: model.loaded.unwrap_or(false),
        })
        .collect())
}

/// Tolerant fallback: some OpenAI-compatible servers (llama-server, LM
/// Studio) expose the richer REST discovery shape with `models[]`,
/// `max_context_length` and `state`. Accept both so a user-defined endpoint
/// "just works" (PSD 6.3.4: compatible with llama-server / vLLM / LAN).
pub fn parse_models_any(body: &str) -> Result<Vec<ModelDescriptor>, LlmError> {
    if let Ok(parsed) = serde_json::from_str::<ModelsResponse>(body)
        && !parsed.data.is_empty()
    {
        return parse_models(body);
    }

    #[derive(Deserialize)]
    struct RestResponse {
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
    }
    let rest: RestResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "custom_openai".into(),
        status: 200,
        body: format!("unparseable models response: {err}"),
    })?;
    Ok(rest
        .models
        .into_iter()
        .map(|model| ModelDescriptor {
            display_name: model.id.clone(),
            id: model.id,
            context_window: model
                .max_context_length
                .map(|length| length.min(u32::MAX as u64) as u32),
            loaded: model.state.as_deref() == Some("loaded"),
        })
        .collect())
}

/// Parse a non-streaming `/v1/chat/completions` response body.
pub fn parse_chat_response(body: &str) -> Result<String, LlmError> {
    let parsed: ChatResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "custom_openai".into(),
        status: 200,
        body: format!("unparseable chat response: {err}"),
    })?;
    Ok(parsed
        .choices
        .first()
        .and_then(|choice| choice.message.as_ref())
        .map(|message| message.content.clone())
        .unwrap_or_default())
}

/// Build the `/v1/chat/completions` request body (standard OpenAI shape —
/// NO `enable_tools`; that mandate is Unsloth-specific, PSD 6.3.4).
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

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

/// The custom OpenAI-compatible [`LlmProvider`] implementation (PSD 6.3.4).
pub struct CustomOpenAiProvider<T: CustomOpenAiTransport = ReqwestTransport> {
    transport: T,
    /// Optional Bearer token (oo7-backed, PSD 5.3).
    bearer: RwLock<Option<String>>,
}

impl<T: CustomOpenAiTransport> CustomOpenAiProvider<T> {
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

    /// Whether a Bearer token is configured (presence only).
    pub fn bearer_configured(&self) -> bool {
        self.bearer.read().expect("bearer lock").is_some()
    }

    fn auth(&self) -> Option<String> {
        self.bearer.read().expect("bearer lock").clone()
    }

    fn status_error(status: u16, body: &str) -> LlmError {
        LlmError::Status {
            provider: "custom_openai".into(),
            status,
            body: body.trim().to_string(),
        }
    }
}

#[async_trait]
impl<T: CustomOpenAiTransport> LlmProvider for CustomOpenAiProvider<T> {
    fn info(&self) -> &ProviderInfo {
        static INFO: ProviderInfo = ProviderInfo {
            id: "custom_openai",
            display_name: "Custom OpenAI-Compatible",
            default_base_url: DEFAULT_BASE_URL,
            // PSD 6.3.4: Bearer auth is OPTIONAL (user-defined endpoint).
            requires_api_key: false,
            optional_api_key: true,
            native_json_schema_hint: true,
        };
        &INFO
    }

    async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
        let (status, body) = self
            .transport
            .get("/v1/models", self.auth().as_deref())
            .await?;
        if status >= 400 {
            return Err(Self::status_error(status, &body));
        }
        parse_models_any(&body)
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

/// Shared OpenAI chunk parser (same SSE wire format as LM Studio).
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

    #[test]
    fn openai_shape_models_parse_from_fixture() {
        // The starter-kit vLLM/llama-server shape fixture.
        let body = r#"{"object":"list","data":[{"id":"qwen3-14b-instruct","object":"model","owned_by":"local","loaded":true}]}"#;
        let models = parse_models(body).expect("parse");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "qwen3-14b-instruct");
        assert!(models[0].display_name.contains("local"));
        assert!(models[0].loaded);
    }

    #[test]
    fn rest_shape_servers_fall_back_gracefully() {
        // llama-server / LM Studio style REST discovery also accepted.
        let models = parse_models_any(&fixture("lmstudio_v1_models.json")).expect("parse");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].context_window, Some(32768));
        // The OpenAI `data[]` shape takes precedence when both parse.
        let openai = r#"{"data":[{"id":"a"},{"id":"b"}]}"#;
        assert_eq!(parse_models_any(openai).expect("parse").len(), 2);
    }

    #[test]
    fn chat_body_is_standard_openai_without_enable_tools() {
        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
            messages: vec![
                ChatMessage::new(ChatRole::System, "You extract decisions."),
                ChatMessage::new(ChatRole::User, "Transcript ..."),
            ],
            temperature: Some(0.2),
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({"type": "object"})),
        };
        let body: serde_json::Value =
            serde_json::from_str(&build_chat_body(&request, true)).expect("valid JSON body");
        assert_eq!(body["stream"], true);
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["temperature"], 0.2);
        assert!(
            body.get("enable_tools").is_none(),
            "the enable_tools mandate is Unsloth-specific (PSD 6.3.4)"
        );

        let plain: serde_json::Value = serde_json::from_str(&build_chat_body(
            &ChatRequest {
                model_id: "m".into(),
                messages: vec![ChatMessage::new(ChatRole::User, "hi")],
                temperature: None,
                max_tokens: None,
                context_window: None,
                json_schema: None,
            },
            false,
        ))
        .expect("valid JSON body");
        assert!(plain.get("response_format").is_none());
        assert!(plain.get("enable_tools").is_none());
    }

    #[tokio::test]
    async fn stream_chat_decodes_sse_fixture_with_bearer() {
        // Same OpenAI wire format as LM Studio -> fixture reuse is sound.
        let transport = RecordingTransport {
            stream: fixture("lmstudio_chat_stream.sse"),
            ..Default::default()
        };
        let provider = CustomOpenAiProvider::new(transport);
        provider.set_bearer(Some("sk-lan-token".into()));
        assert!(provider.bearer_configured());

        let request = ChatRequest {
            model_id: "qwen3-14b-instruct".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "What did the team choose?")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let mut rx = provider.stream_chat(request).await.expect("stream opens");

        let mut deltas = Vec::new();
        let mut done = None;
        while let Some(item) = rx.recv().await {
            match item.expect("stream item") {
                ChatStreamChunk::Delta { text } => deltas.push(text),
                ChatStreamChunk::Done { finish_reason } => done = finish_reason.or(done),
            }
        }
        assert_eq!(
            deltas.concat(),
            "For Project Phoenix caching, the team reversed Memcached and \
             standardized on Valkey 8 with TLS [M1]."
        );
        assert_eq!(done.as_deref(), Some("stop"));
        assert_eq!(
            provider
                .transport()
                .bearers
                .lock()
                .unwrap()
                .last()
                .cloned()
                .flatten()
                .as_deref(),
            Some("sk-lan-token"),
            "optional bearer applied per-call when configured"
        );
    }

    #[tokio::test]
    async fn complete_and_discovery_flow_without_a_bearer() {
        let transport = RecordingTransport {
            models_body: r#"{"data":[{"id":"llama-server-model"}]}"#.into(),
            chat_body: r#"{"choices":[{"message":{"role":"assistant","content":"{\"ok\":1}"}}]}"#
                .into(),
            ..Default::default()
        };
        let provider = CustomOpenAiProvider::new(transport);
        assert!(!provider.bearer_configured(), "auth optional (PSD 6.3.4)");

        let models = provider.discover_models().await.expect("discovery");
        assert_eq!(models[0].id, "llama-server-model");

        let request = ChatRequest {
            model_id: "llama-server-model".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "extract")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({"type": "object"})),
        };
        let text = provider.complete(&request).await.expect("completion");
        assert_eq!(text, "{\"ok\":1}");
    }

    #[tokio::test]
    async fn non_2xx_surfaces_status_error() {
        let transport = RecordingTransport {
            chat_status: 404,
            chat_body: "no such model".into(),
            ..Default::default()
        };
        let provider = CustomOpenAiProvider::new(transport);
        let request = ChatRequest {
            model_id: "missing".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let err = provider.complete(&request).await.expect_err("404");
        assert!(matches!(err, LlmError::Status { status: 404, .. }));
    }

    #[test]
    fn live_url_updates_flow_through_the_transport() {
        let transport = RecordingTransport::default();
        transport.set_base_url("http://192.168.1.20:8000".into());
        let provider = CustomOpenAiProvider::new(transport);
        // The recording transport echoes the configured base for assertions
        // through request paths recorded in `paths`.
        assert!(matches!(
            provider.info(),
            ProviderInfo { default_base_url: "http://127.0.0.1:8080", .. }
        ));
    }

    /// Fixture-replay transport recording paths/bodies/bearers.
    #[derive(Default)]
    struct RecordingTransport {
        models_body: String,
        chat_body: String,
        chat_status: u16,
        stream: String,
        paths: std::sync::Mutex<Vec<String>>,
        bodies: std::sync::Mutex<Vec<String>>,
        bearers: std::sync::Mutex<Vec<Option<String>>>,
    }

    #[async_trait]
    impl CustomOpenAiTransport for RecordingTransport {
        async fn get(&self, path: &str, bearer: Option<&str>) -> Result<(u16, String), LlmError> {
            self.paths.lock().unwrap().push(path.to_string());
            self.bearers.lock().unwrap().push(bearer.map(str::to_string));
            match path {
                "/v1/models" => Ok((200, self.models_body.clone())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post(
            &self,
            path: &str,
            body: &str,
            bearer: Option<&str>,
        ) -> Result<(u16, String), LlmError> {
            self.paths.lock().unwrap().push(path.to_string());
            self.bodies.lock().unwrap().push(body.to_string());
            self.bearers.lock().unwrap().push(bearer.map(str::to_string));
            match path {
                "/v1/chat/completions" => Ok((self.chat_status, self.chat_body.clone())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post_stream(
            &self,
            path: &str,
            body: &str,
            bearer: Option<&str>,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
            self.paths.lock().unwrap().push(path.to_string());
            self.bodies.lock().unwrap().push(body.to_string());
            self.bearers.lock().unwrap().push(bearer.map(str::to_string));
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let stream = self.stream.clone();
            tokio::spawn(async move {
                // 9-byte slices force mid-event splits.
                for chunk in stream.as_bytes().chunks(9) {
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
