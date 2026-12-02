//! The extraction worker orchestration (PSD 7, tasks.json `P5-02`).
//!
//! `scan_thread` runs one settled thread through the full pipeline:
//! thread messages + provenance id set (from `chunk_messages`) →
//! schema prompt → [`ExtractionClient`] → strict validation
//! (confidence floor + provenance) → cosine superseding (cos > 0.80,
//! same kind, still valid) → bitemporal persistence.
//!
//! The scheduling (power/idle/concurrency gates, settled-thread
//! discovery) is the P5-01 machinery the manager drives; the worker
//! here is the per-thread payload.

use std::collections::HashSet;
use std::sync::Arc;

use rusqlite::params_from_iter;
use rusqlite::types::Value;

use crate::core::shared_services::database_host::DatabaseHost;
use super::client::ExtractionClient;
use super::extract::{validate_extraction, ExtractedItem, Rejection};
use super::store;
use super::supersede::{should_supersede, Embedder};

/// The extraction prompt's system turn (PSD 7 JSON schema contract).
pub const EXTRACTION_SYSTEM: &str = "You extract structured knowledge from a Slack thread transcript. \
Return ONLY a JSON object: {\"items\": [...]}. Each item has: item_type \
(one of \"decision\", \"action_item\", \"risk\", \"open_question\"), summary \
(one crisp sentence), status (\"open\"), owner_user_id (string or null), \
confidence (0.0-1.0, how certain the extraction is), evidence_message_ts \
(an array of message timestamps copied EXACTLY from the transcript's \
[evidence ids] lists — never invent ids), and quote_snippet (a short \
verbatim quote backing the item). Extract only what the transcript \
actually supports.";

/// Outcome of one thread scan.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanOutcome {
    pub thread_ts: String,
    pub accepted: Vec<ExtractedItem>,
    pub rejected: Vec<Rejection>,
    pub superseded: Vec<i64>,
}

/// Load the thread's messages: (chunk_id, body) plus the STRICT
/// provenance id set (every `chunk_messages.message_ts` of the thread's
/// chunks). Own SQL through the core DatabaseHost.
pub fn load_thread_messages(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    channel_id: &str,
    thread_ts: &str,
) -> Result<(Vec<(i64, String)>, HashSet<String>), String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT id, body FROM chunks
             WHERE workspace_id = ?1 AND channel_id = ?2 AND thread_ts = ?3
             ORDER BY start_ts_ms ASC, id ASC",
        )?;
        let chunks = statement
            .query_map(params_from_iter([
                Value::Text(workspace_id.to_string()),
                Value::Text(channel_id.to_string()),
                Value::Text(thread_ts.to_string()),
            ]), |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;

        let chunk_ids: Vec<Value> = chunks
            .iter()
            .map(|(id, _)| Value::Integer(*id))
            .collect();
        let placeholders = (1..=chunk_ids.len())
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut ids = HashSet::new();
        if !chunk_ids.is_empty() {
            let mut message_statement = connection.prepare(&format!(
                "SELECT DISTINCT message_ts FROM chunk_messages
                 WHERE chunk_id IN ({placeholders})"
            ))?;
            let rows = message_statement
                .query_map(params_from_iter(chunk_ids.iter()), |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            ids.extend(rows);
        }
        Ok((chunks, ids))
    })
    .map_err(|err| err.to_string())
}

/// Build the user turn: the thread's chunk bodies, each annotated with
/// its evidence-id list (the ONLY ids the model may cite).
pub fn build_extraction_prompt(
    chunks: &[(i64, String)],
    message_ids: &HashSet<String>,
) -> String {
    // Map chunk_id → its message ids (sorted for determinism).
    let mut sections = String::new();
    // Deterministic id ordering (the model copies ids verbatim from
    // these annotations — the strict provenance check depends on them).
    let mut sorted: Vec<String> = message_ids.iter().cloned().collect();
    sorted.sort();
    for (chunk_id, body) in chunks {
        sections.push_str(&format!(
            "[chunk {chunk_id} | evidence ids: {}]\n{}\n\n",
            sorted.join(", "),
            body
        ));
    }
    format!(
        "Thread transcript:\n\n{sections}Extract the structured knowledge now."
    )
}

/// Run one settled thread through the full extraction pipeline.
/// `allowed_kinds` (QA/user toggle) keeps only the enabled kinds —
/// `None` accepts every validated kind.
pub async fn scan_thread(
    host: &Arc<DatabaseHost>,
    client: &dyn ExtractionClient,
    embedder: &dyn Embedder,
    workspace_id: &str,
    channel_id: &str,
    thread_ts: &str,
    now_ms: i64,
    allowed_kinds: Option<&[&str]>,
) -> Result<ScanOutcome, String> {
    let (chunks, message_ids) =
        load_thread_messages(host, workspace_id, channel_id, thread_ts)?;
    let prompt = build_extraction_prompt(&chunks, &message_ids);
    let raw = client.extract(EXTRACTION_SYSTEM, &prompt).await?;
    let (mut accepted, rejected) = validate_extraction(&raw, &message_ids);
    if let Some(kinds) = allowed_kinds {
        accepted.retain(|item| kinds.contains(&item.kind.as_str()));
    }

    let mut superseded = Vec::new();
    for item in &accepted {
        // Supersede candidates: still-valid rows of the SAME kind whose
        // statement cosine > 0.80 vs the new summary (PSD 7).
        let candidates = store::active_items(host, workspace_id, &item.kind)?;
        // The validated item converts to the feature-level payload.
        let payload = crate::features::intelligence::shared::knowledge_store::KnowledgeItem {
            kind: item.kind.clone(),
            statement: item.summary.clone(),
            evidence_message_ts: item.evidence_message_ts.clone(),
            confidence: item.confidence,
            quote_snippet: item.quote_snippet.clone(),
            owner_user_id: item.owner_user_id.clone(),
        };
        let new_id = store::insert_item(
            host,
            workspace_id,
            channel_id,
            thread_ts,
            &payload,
            now_ms, // valid_from: the thread's activity window opens now
            now_ms, // transaction time
        )?;
        for candidate in candidates {
            if should_supersede(embedder, &item.summary, &candidate.statement) {
                store::supersede_item(host, candidate.id, new_id, now_ms)?;
                superseded.push(candidate.id);
            }
        }
    }
    store::log_scan_summary(accepted.len(), superseded.len(), rejected.len());
    Ok(ScanOutcome {
        thread_ts: thread_ts.to_string(),
        accepted,
        rejected,
        superseded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_annotates_every_chunk_with_the_evidence_ids() {
        let mut ids = HashSet::new();
        ids.insert("1760440500.000130".to_string());
        ids.insert("1760441400.000140".to_string());
        let prompt = build_extraction_prompt(
            &[(1, "[11:15] @alex.rivera: decision: stay on PG 16".to_string())],
            &ids,
        );
        assert!(prompt.contains("[chunk 1 | evidence ids: 1760440500.000130, 1760441400.000140]"));
        assert!(prompt.contains("[11:15] @alex.rivera: decision: stay on PG 16"));
        // Deterministic ordering across calls.
        assert_eq!(prompt, build_extraction_prompt(
            &[(1, "[11:15] @alex.rivera: decision: stay on PG 16".to_string())],
            &ids,
        ));
    }

    #[test]
    fn system_prompt_enforces_the_json_contract() {
        assert!(EXTRACTION_SYSTEM.contains("evidence_message_ts"));
        assert!(EXTRACTION_SYSTEM.contains("never invent ids"));
        assert!(EXTRACTION_SYSTEM.contains("open_question"));
    }
}
