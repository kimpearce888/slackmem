//! Unsloth Studio provider services (PSD 6.3.3, tasks.json `P1-08`).
//!
//! Talks to a local Unsloth Studio server (llama-server compatible):
//!
//! * endpoint: default `http://127.0.0.1:8888`, auto-probing `:8000` when
//!   the default refuses connections (PSD 6.3.3),
//! * discovery: `GET /v1/models` (OpenAI shape with `loaded`) enriched via
//!   `GET /v1/props` (`default_generation_settings.n_ctx`,
//!   `chat_template_caps.supports_tools`),
//! * inference: `POST /v1/chat/completions` — SSE streaming decoded by the
//!   shared [`SseDecoder`], and **every request unconditionally carries
//!   `"enable_tools": false`** to block server-side host Python/bash/web
//!   tool execution (PSD security mandate),
//! * auth: a Bearer token (`sk-unsloth-...`) from the Linux Secret Service
//!   is MANDATORY — every HTTP call gates on it and surfaces
//!   [`LlmError::MissingApiKey`] otherwise (the preferences UI renders the
//!   inline setup hint).
//!
//! HTTP is isolated behind [`UnslothTransport`]; every behavior is verified
//! OFFLINE against `fixtures/llm_servers/unsloth_*` (PSD 7 fixture matrix).

use std::sync::RwLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::features::llm_providers::shared::{
    ChatRequest, ChatRole, ChatStreamChunk, LlmError, LlmProvider, ModelDescriptor, ProviderInfo,
    SseDecoder,
};

/// Unsloth Studio's default local server (PSD 6.3.3).
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8888";

/// Auto-probe target when the default port refuses connections.
pub const FALLBACK_BASE_URL: &str = "http://127.0.0.1:8000";

/// Canonical Secret Service key for the MANDATORY Bearer token (PSD 5.3).
pub const SECRET_ID: &str = "llm_api_key:unsloth_studio";

/// Minimal HTTP surface Unsloth Studio needs, so tests can replay fixtures
/// offline. Bearer tokens are passed per-call (never logged).
#[async_trait]
pub trait UnslothTransport: Send + Sync {
    /// `GET {base_url}{path}` with mandatory bearer → (status, body).
    async fn get(&self, path: &str, bearer: &str) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` with a JSON body → (status, body).
    async fn post(
        &self,
        path: &str,
        body: &str,
        bearer: &str,
    ) -> Result<(u16, String), LlmError>;

    /// `POST {base_url}{path}` streaming the response body as string chunks
    /// over the returned channel.
    async fn post_stream(
        &self,
        path: &str,
        body: &str,
        bearer: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError>;

    /// Update the base URL (endpoint probe at first use).
    fn set_base_url(&self, url: String);

    /// Current base URL (probe bookkeeping).
    fn base_url(&self) -> String;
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
                provider: "unsloth_studio".into(),
                source,
            })?;
        Ok(Self {
            client,
            base_url: RwLock::new(base_url.to_string()),
        })
    }

    fn request_builder(&self, method: reqwest::Method, path: &str, bearer: &str) -> reqwest::RequestBuilder {
        let base = self.base_url.read().expect("base url lock").clone();
        self.client
            .request(method, format!("{base}{path}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {bearer}"))
    }
}

#[async_trait]
impl UnslothTransport for ReqwestTransport {
    async fn get(&self, path: &str, bearer: &str) -> Result<(u16, String), LlmError> {
        let response = self
            .request_builder(reqwest::Method::GET, path, bearer)
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "unsloth_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "unsloth_studio".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post(&self, path: &str, body: &str, bearer: &str) -> Result<(u16, String), LlmError> {
        let response = self
            .request_builder(reqwest::Method::POST, path, bearer)
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "unsloth_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|source| LlmError::Http {
                provider: "unsloth_studio".into(),
                source,
            })?;
        Ok((status, body))
    }

    async fn post_stream(
        &self,
        path: &str,
        body: &str,
        bearer: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
        let response = self
            .request_builder(reqwest::Method::POST, path, bearer)
            .body(body.to_string())
            .send()
            .await
            .map_err(|source| LlmError::Http {
                provider: "unsloth_studio".into(),
                source,
            })?;
        let status = response.status().as_u16();
        if status >= 400 {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Status {
                provider: "unsloth_studio".into(),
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

    fn base_url(&self) -> String {
        self.base_url.read().expect("base url lock").clone()
    }
}

// ---------------------------------------------------------------------------
// Wire types + pure parsers (fixture-verified)
// ---------------------------------------------------------------------------

/// `GET /v1/models` OpenAI shape (fixture: `unsloth_models.json`).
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
    loaded: bool,
}

/// `GET /v1/props` llama-server shape (fixture: `unsloth_props.json`).
#[derive(Deserialize)]
struct PropsResponse {
    #[serde(default)]
    default_generation_settings: Option<GenerationSettings>,
    #[serde(default)]
    total_slots: Option<u32>,
    #[serde(default)]
    chat_template_caps: Option<ChatTemplateCaps>,
}

#[derive(Deserialize)]
struct GenerationSettings {
    #[serde(default)]
    n_ctx: Option<u64>,
}

#[derive(Deserialize)]
struct ChatTemplateCaps {
    #[serde(default)]
    supports_tools: bool,
}

/// Server-side properties surfaced by `/v1/props`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProps {
    /// `default_generation_settings.n_ctx` — server context window.
    pub context_window: Option<u32>,
    /// `total_slots` — concurrent decode slots.
    pub total_slots: Option<u32>,
    /// `chat_template_caps.supports_tools` — the server may be TOOL-CAPABLE,
    /// which is exactly why every chat request hardcodes `enable_tools:
    /// false` (PSD 6.3.3).
    pub supports_tools: bool,
}

/// Parse `/v1/models` (fixture: `unsloth_models.json`).
pub fn parse_models(body: &str) -> Result<Vec<ModelDescriptor>, LlmError> {
    let parsed: ModelsResponse =
        serde_json::from_str(body).map_err(|err| LlmError::Status {
            provider: "unsloth_studio".into(),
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
            loaded: model.loaded,
        })
        .collect())
}

/// Parse `/v1/props` (fixture: `unsloth_props.json`).
pub fn parse_props(body: &str) -> Result<ServerProps, LlmError> {
    let parsed: PropsResponse = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "unsloth_studio".into(),
        status: 200,
        body: format!("unparseable props response: {err}"),
    })?;
    Ok(ServerProps {
        context_window: parsed
            .default_generation_settings
            .and_then(|settings| settings.n_ctx)
            .map(|ctx| ctx.min(u32::MAX as u64) as u32),
        total_slots: parsed.total_slots,
        supports_tools: parsed
            .chat_template_caps
            .map(|caps| caps.supports_tools)
            .unwrap_or(false),
    })
}

/// Build the `/v1/chat/completions` request body. **`enable_tools: false` is
/// unconditionally hardcoded on every request** (PSD 6.3.3: block
/// server-side host Python/bash/web tool execution) — with or without a
/// structured-output schema.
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
        // SECURITY (PSD 6.3.3): the host tool bridge stays off, always.
        "enable_tools": false,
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

/// Parse a non-streaming `/v1/chat/completions` response body.
pub fn parse_chat_response(body: &str) -> Result<String, LlmError> {
    #[derive(Deserialize)]
    struct Response {
        #[serde(default)]
        choices: Vec<Choice>,
    }
    #[derive(Deserialize)]
    struct Choice {
        #[serde(default)]
        message: Option<Message>,
    }
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        content: String,
    }
    let parsed: Response = serde_json::from_str(body).map_err(|err| LlmError::Status {
        provider: "unsloth_studio".into(),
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

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

/// The Unsloth Studio [`LlmProvider`] implementation (PSD 6.3.3).
pub struct UnslothStudioProvider<T: UnslothTransport = ReqwestTransport> {
    transport: T,
    /// MANDATORY Bearer token (oo7-backed, PSD 5.3). Absent until
    /// configured — every HTTP call gates on it.
    bearer: RwLock<Option<String>>,
    /// Set after the first successful endpoint probe (:8888 → :8000).
    endpoint_resolved: RwLock<bool>,
}

impl<T: UnslothTransport> UnslothStudioProvider<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            bearer: RwLock::new(None),
            endpoint_resolved: RwLock::new(false),
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Replace the mandatory Bearer token (`None` revokes access).
    pub fn set_bearer(&self, token: Option<String>) {
        *self.bearer.write().expect("bearer lock") = token;
    }

    /// Whether the mandatory Bearer token is configured (presence only —
    /// never the value itself).
    pub fn bearer_configured(&self) -> bool {
        self.bearer.read().expect("bearer lock").is_some()
    }

    fn auth(&self) -> Result<String, LlmError> {
        self.bearer
            .read()
            .expect("bearer lock")
            .clone()
            .ok_or_else(|| LlmError::MissingApiKey {
                provider: "unsloth_studio".into(),
            })
    }

    /// PSD 6.3.3 endpoint probe: the default `:8888` is tried first; a
    /// connection-level failure (refused/unreachable — transport-level
    /// error) switches to `:8000` and retries once. HTTP-level errors
    /// (401/404/…) mean the server IS reachable and flow through untouched.
    /// Discovery is the first contact ("Connect & Load Models"), so the
    /// probe rides on its first GET — no wasted round-trip on the happy
    /// path, and resolution happens at most once per session.
    async fn get_with_probe(
        &self,
        path: &str,
        auth: &str,
    ) -> Result<(u16, String), LlmError> {
        match self.transport.get(path, auth).await {
            Err(_) if !*self.endpoint_resolved.read().expect("probe lock") => {
                self.transport.set_base_url(FALLBACK_BASE_URL.to_string());
                *self.endpoint_resolved.write().expect("probe lock") = true;
                self.transport.get(path, auth).await
            }
            other => {
                *self.endpoint_resolved.write().expect("probe lock") = true;
                other
            }
        }
    }

    fn status_error(status: u16, body: &str) -> LlmError {
        LlmError::Status {
            provider: "unsloth_studio".into(),
            status,
            body: body.trim().to_string(),
        }
    }
}

#[async_trait]
impl<T: UnslothTransport> LlmProvider for UnslothStudioProvider<T> {
    fn info(&self) -> &ProviderInfo {
        static INFO: ProviderInfo = ProviderInfo {
            id: "unsloth_studio",
            display_name: "Unsloth Studio",
            default_base_url: DEFAULT_BASE_URL,
            // PSD 6.3.3: MANDATORY `sk-unsloth-...` Bearer from oo7; the
            // preferences UI renders the inline setup hint when absent.
            requires_api_key: true,
            optional_api_key: false,
            native_json_schema_hint: true,
        };
        &INFO
    }

    async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
        let auth = self.auth()?;
        let (status, body) = self.get_with_probe("/v1/models", &auth).await?;
        if status >= 400 {
            return Err(Self::status_error(status, &body));
        }
        let mut models = parse_models(&body)?;

        // Enrich with server props (context window + tool-capability probe
        // surface for the UI, PSD 6.3.3).
        let (props_status, props_body) = self.transport.get("/v1/props", &auth).await?;
        if props_status < 400
            && let Ok(props) = parse_props(&props_body)
            && let Some(ctx) = props.context_window
        {
            for model in &mut models {
                model.context_window = Some(ctx);
            }
        }
        Ok(models)
    }

    async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError> {
        let auth = self.auth()?;
        let body = build_chat_body(request, false);
        let (status, response) = self
            .transport
            .post("/v1/chat/completions", &body, &auth)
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
        let auth = self.auth()?;
        let body = build_chat_body(&request, true);
        let mut chunks = self
            .transport
            .post_stream("/v1/chat/completions", &body, &auth)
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

    // ---- discovery (offline fixtures) ---------------------------------------

    #[test]
    fn models_fixture_parses_loaded_flag_and_owner() {
        let models = parse_models(&fixture("unsloth_models.json")).expect("parse");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "unsloth/Qwen3-14B-GGUF");
        assert!(models[0].loaded);
        assert!(models[0].display_name.contains("unsloth"));
    }

    #[test]
    fn props_fixture_parses_context_and_tool_capability() {
        let props = parse_props(&fixture("unsloth_props.json")).expect("parse");
        assert_eq!(props.context_window, Some(32768));
        assert_eq!(props.total_slots, Some(1));
        assert!(props.supports_tools, "server IS tool-capable — the exact \
            reason every request hardcodes enable_tools=false (PSD 6.3.3)");
    }

    #[tokio::test]
    async fn discover_models_enriches_context_via_props() {
        let transport = RecordingTransport {
            models_body: fixture("unsloth_models.json"),
            props_body: fixture("unsloth_props.json"),
            ..Default::default()
        };
        let provider = UnslothStudioProvider::new(transport);
        provider.set_bearer(Some("sk-unsloth-test".into()));

        let models = provider.discover_models().await.expect("discovery");
        assert_eq!(models[0].context_window, Some(32768));
        let paths = provider.transport().paths.lock().unwrap().clone();
        assert_eq!(paths, vec!["/v1/models", "/v1/props"]);
    }

    // ---- chat body: the security mandate -------------------------------------

    #[test]
    fn chat_body_hardcodes_enable_tools_false_always() {
        let make_request = |schema| ChatRequest {
            model_id: "unsloth/Qwen3-14B-GGUF".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: schema,
        };

        let plain: serde_json::Value = serde_json::from_str(&build_chat_body(
            &make_request(None),
            true,
        ))
        .expect("valid JSON body");
        assert_eq!(plain["enable_tools"], false, "unconditional (PSD 6.3.3)");
        assert!(plain.get("response_format").is_none());

        let structured: serde_json::Value = serde_json::from_str(&build_chat_body(
            &make_request(Some(serde_json::json!({"type": "object"}))),
            false,
        ))
        .expect("valid JSON body");
        assert_eq!(structured["enable_tools"], false, "still unconditional");
        assert_eq!(structured["response_format"]["type"], "json_schema");
    }

    // ---- streaming (offline fixture, split chunks) ---------------------------

    #[tokio::test]
    async fn stream_chat_decodes_sse_fixture_with_bearer() {
        let transport = RecordingTransport {
            stream: fixture("unsloth_chat_stream.sse"),
            ..Default::default()
        };
        let provider = UnslothStudioProvider::new(transport);
        provider.set_bearer(Some("sk-unsloth-test".into()));

        let request = ChatRequest {
            model_id: "unsloth/Qwen3-14B-GGUF".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "Who owns the runbook?")],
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
                // The terminal [DONE] carries no finish reason.
                ChatStreamChunk::Done { finish_reason } => done = finish_reason.or(done),
            }
        }
        assert_eq!(
            deltas.concat(),
            "@devon.patel owns publishing the Q1 Postgres 17 runbook and \
             staging soak-test checklist by Friday [M5]."
        );
        assert_eq!(done.as_deref(), Some("stop"));
    }

    // ---- mandatory key gate ----------------------------------------------------

    #[tokio::test]
    async fn missing_key_blocks_every_call_without_http() {
        let transport = RecordingTransport::default();
        let provider = UnslothStudioProvider::new(transport);
        assert!(!provider.bearer_configured());

        let request = ChatRequest {
            model_id: "unsloth/Qwen3-14B-GGUF".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let err = provider
            .complete(&request)
            .await
            .expect_err("no key configured");
        assert!(matches!(err, LlmError::MissingApiKey { provider } if provider == "unsloth_studio"));

        let stream_err = provider
            .stream_chat(request.clone())
            .await
            .expect_err("no key configured");
        assert!(matches!(stream_err, LlmError::MissingApiKey { .. }));

        let discover_err = provider.discover_models().await.expect_err("no key");
        assert!(matches!(discover_err, LlmError::MissingApiKey { .. }));

        assert!(
            provider.transport().paths.lock().unwrap().is_empty(),
            "no HTTP traffic may happen without the mandatory key"
        );
    }

    // ---- endpoint probe (:8888 -> :8000) ---------------------------------------

    #[tokio::test]
    async fn probe_falls_back_to_8000_on_connection_refusal() {
        let transport = RecordingTransport {
            models_body: fixture("unsloth_models.json"),
            // Connection-level failure on the FIRST attempt at :8888.
            fail_first_get: true,
            ..Default::default()
        };
        let provider = UnslothStudioProvider::new(transport);
        provider.set_bearer(Some("sk-unsloth-test".into()));

        let models = provider.discover_models().await.expect("fallback discovery");
        assert_eq!(models[0].id, "unsloth/Qwen3-14B-GGUF");
        assert_eq!(
            provider.transport().base_url(),
            FALLBACK_BASE_URL,
            "transport switched to the :8000 probe target"
        );
        let paths = provider.transport().paths.lock().unwrap().clone();
        // refused GET (probe trigger) + retried /v1/models + /v1/props
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0], "/v1/models", "the probe rides on discovery");
        // The probe runs once: a second discovery must not re-probe.
        let _ = provider.discover_models().await;
        let paths = provider.transport().paths.lock().unwrap().clone();
        assert_eq!(paths.len(), 5, "no re-probe after resolution");
    }

    // ---- non-streaming completion + errors -------------------------------------

    #[tokio::test]
    async fn complete_parses_choices_message_content() {
        let transport = RecordingTransport {
            chat_body: r#"{"choices":[{"message":{"role":"assistant","content":"{\"items\":[]}"}}]}"#
                .into(),
            ..Default::default()
        };
        let provider = UnslothStudioProvider::new(transport);
        provider.set_bearer(Some("sk-unsloth-test".into()));

        let request = ChatRequest {
            model_id: "unsloth/Qwen3-14B-GGUF".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "extract")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: Some(serde_json::json!({"type": "object"})),
        };
        let text = provider.complete(&request).await.expect("completion");
        assert_eq!(text, "{\"items\":[]}");
        // The recorded request body carries the security mandate.
        let bodies = provider.transport().bodies.lock().unwrap().clone();
        let last: serde_json::Value =
            serde_json::from_str(bodies.last().expect("body recorded")).expect("valid JSON body");
        assert_eq!(last["enable_tools"], false);
    }

    #[tokio::test]
    async fn non_2xx_surfaces_status_error() {
        let transport = RecordingTransport {
            chat_status: 401,
            chat_body: "{\"error\": \"invalid api key\"}".into(),
            ..Default::default()
        };
        let provider = UnslothStudioProvider::new(transport);
        provider.set_bearer(Some("sk-wrong".into()));

        let request = ChatRequest {
            model_id: "unsloth/Qwen3-14B-GGUF".into(),
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            temperature: None,
            max_tokens: None,
            context_window: None,
            json_schema: None,
        };
        let err = provider.complete(&request).await.expect_err("401");
        match err {
            LlmError::Status { status, body, .. } => {
                assert_eq!(status, 401);
                assert!(body.contains("invalid api key"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    // ---- recording transport -----------------------------------------------------

    /// Fixture-replay transport that records paths/bodies for request-shape
    /// assertions and can simulate a connection refusal at :8888.
    #[derive(Default)]
    struct RecordingTransport {
        models_body: String,
        props_body: String,
        chat_body: String,
        chat_status: u16,
        stream: String,
        fail_first_get: bool,
        paths: std::sync::Mutex<Vec<String>>,
        bodies: std::sync::Mutex<Vec<String>>,
        base: std::sync::Mutex<String>,
        gets: std::sync::atomic::AtomicUsize,
    }

    impl RecordingTransport {
        fn record(&self, path: &str, body: &str) {
            self.paths.lock().unwrap().push(path.to_string());
            if !body.is_empty() {
                self.bodies.lock().unwrap().push(body.to_string());
            }
        }
    }

    #[async_trait]
    impl UnslothTransport for RecordingTransport {
        async fn get(&self, path: &str, _bearer: &str) -> Result<(u16, String), LlmError> {
            let attempt = self.gets.fetch_add(1, Ordering::SeqCst);
            self.record(path, "");
            // Simulate connection refusal for the endpoint probe.
            if self.fail_first_get && attempt == 0 {
                return Err(LlmError::Http {
                    provider: "unsloth_studio".into(),
                    source: reqwest::get("http://127.0.0.1:1")
                        .await
                        .expect_err("unreachable port yields an error"),
                });
            }
            match path {
                "/v1/models" => Ok((200, self.models_body.clone())),
                "/v1/props" => Ok((200, self.props_body.clone())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post(&self, path: &str, body: &str, _bearer: &str) -> Result<(u16, String), LlmError> {
            self.record(path, body);
            match path {
                "/v1/chat/completions" => Ok((self.chat_status, self.chat_body.clone())),
                _ => Ok((404, String::new())),
            }
        }

        async fn post_stream(
            &self,
            path: &str,
            body: &str,
            _bearer: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<String, LlmError>>, LlmError> {
            self.record(path, body);
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let stream = self.stream.clone();
            tokio::spawn(async move {
                // 13-byte slices force mid-line, mid-event splits.
                for chunk in stream.as_bytes().chunks(13) {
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

        fn set_base_url(&self, url: String) {
            *self.base.lock().unwrap() = url;
        }

        fn base_url(&self) -> String {
            self.base.lock().unwrap().clone()
        }
    }

    use std::sync::atomic::Ordering;
}
