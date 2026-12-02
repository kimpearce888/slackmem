//! The extraction LLM boundary (PSD 6.2, tasks.json `P5-02`).
//!
//! ONE completion boundary for the knowledge extractor. The production
//! [`BridgeClient`] drains the core LLM stream bridge (P4-03) into a
//! full string — no cross-feature code imports (PSD 8.2). Tests inject
//! fixture-backed clients so the whole validate→supersede→persist
//! pipeline is deterministic offline.

use std::sync::Mutex;

use crate::core::shared_services::llm_bridge::{take_stream_answer, LlmStreamEvent};

/// One structured-extraction completion engine.
#[async_trait::async_trait]
pub trait ExtractionClient: Send + Sync {
    /// Run one structured-extraction prompt; returns the raw model text.
    async fn extract(&self, system: &str, user: &str) -> Result<String, String>;

    /// Client identity (logs, diagnostics).
    fn client_tag(&self) -> String;
}

/// Production client: drains the core LLM stream bridge.
pub struct BridgeClient;

#[async_trait::async_trait]
impl ExtractionClient for BridgeClient {
    async fn extract(&self, system: &str, user: &str) -> Result<String, String> {
        let stream = take_stream_answer().ok_or_else(|| {
            "no LLM provider connected (offline extraction skipped)".to_string()
        })?;
        let mut receiver = stream(system, user).await?;
        let mut full = String::new();
        while let Some(event) = receiver.recv().await {
            match event {
                LlmStreamEvent::Delta(delta) => full.push_str(&delta),
                LlmStreamEvent::Done { .. } => break,
            }
        }
        if full.trim().is_empty() {
            return Err("empty extraction response".to_string());
        }
        Ok(full)
    }

    fn client_tag(&self) -> String {
        "llm-bridge".to_string()
    }
}

/// Fixture-backed test double (PSD 6.2 engine boundary): returns the
/// queued responses in order, then repeats the last one.
pub struct FixtureTestClient {
    responses: Mutex<Vec<String>>,
}

impl FixtureTestClient {
    pub fn new(responses: Vec<String>) -> Self {
        Self {
            responses: Mutex::new(responses),
        }
    }
}

#[async_trait::async_trait]
impl ExtractionClient for FixtureTestClient {
    async fn extract(&self, _system: &str, _user: &str) -> Result<String, String> {
        let mut queue = self.responses.lock().expect("fixture queue");
        if queue.len() > 1 {
            Ok(queue.remove(0))
        } else {
            queue
                .first()
                .cloned()
                .ok_or_else(|| "no fixture responses configured".to_string())
        }
    }

    fn client_tag(&self) -> String {
        "fixture".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bridge_client_reports_offline_gracefully() {
        // No provider published in this test process section → the
        // client degrades to an error (the worker skips the scan).
        let client = BridgeClient;
        let result = client.extract("system", "user").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("no LLM provider"));
        assert_eq!(client.client_tag(), "llm-bridge");
    }

    #[tokio::test]
    async fn fixture_client_returns_queued_responses_in_order() {
        let client = FixtureTestClient::new(vec![
            "{\"items\":[1]}".to_string(),
            "{\"items\":[2]}".to_string(),
        ]);
        assert_eq!(client.extract("s", "u").await.expect("first"), "{\"items\":[1]}");
        assert_eq!(client.extract("s", "u").await.expect("second"), "{\"items\":[2]}");
        assert_eq!(
            client.extract("s", "u").await.expect("last repeats"),
            "{\"items\":[2]}"
        );
    }
}
