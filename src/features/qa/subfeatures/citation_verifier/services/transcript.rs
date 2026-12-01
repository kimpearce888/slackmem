//! Deterministic `[Mx]` message tagging inside `<slack_transcript>` prompt
//! framing (PSD 6.2, tasks.json `P4-02`).
//!
//! The Memory Window's ranked chunks (already chronologically ordered by
//! the P4-01 reranker) are flattened into one message series: every body
//! line (`[HH:MM] @user: text`) becomes a tagged transcript row
//! `[M1] 2025-10-20 11:15 @user: text`, framed by the
//! `<slack_transcript>…</slack_transcript>` block the assistant prompt
//! expects. Tag numbering is fully deterministic (chunk order × line
//! order) — the verifier maps `[Mx]` citations back to messages by the
//! same construction.
//!
//! Public types live in the feature-level `shared` (one path for
//! services, manager, and tests).

use rusqlite::params_from_iter;
use rusqlite::types::Value;
use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::qa::shared::{TaggedMessage, Transcript};

/// Parse one `[HH:MM] @user: text` body line into (author, text).
fn parse_line(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix('[')?;
    let (time, rest) = rest.split_once(']')?;
    if time.len() != 5 || !time.contains(':') {
        return None;
    }
    let rest = rest.trim_start();
    let author = rest.strip_prefix('@')?;
    let (author, text) = author.split_once(": ")?;
    Some((author.to_string(), text.to_string()))
}

/// Load the selected chunks' bodies (own SQL through the core
/// DatabaseHost) and build the framed transcript.
pub fn build_transcript(
    host: &std::sync::Arc<DatabaseHost>,
    workspace_id: &str,
    chunk_ids: &[i64],
    date_labels: &[(i64, String)],
) -> Result<Transcript, String> {
    if chunk_ids.is_empty() {
        return Ok(Transcript {
            framed: "<slack_transcript>\n</slack_transcript>".to_string(),
            max_tag: 0,
            messages: Vec::new(),
        });
    }
    let values: Vec<Value> = chunk_ids
        .iter()
        .map(|id| Value::Integer(*id))
        .chain([Value::Text(workspace_id.to_string())])
        .collect();
    let placeholders = (1..=chunk_ids.len())
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let bodies: Vec<(i64, String, i64, String, Option<String>)> = host
        .with_connection(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT id, body, start_ts_ms, channel_id, thread_ts FROM chunks
                 WHERE id IN ({placeholders}) AND workspace_id = ?{}",
                chunk_ids.len() + 1
            ))?;
            let mut rows = statement
                .query_map(params_from_iter(values.iter()), |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let position: std::collections::HashMap<i64, usize> = chunk_ids
                .iter()
                .enumerate()
                .map(|(rank, id)| (*id, rank))
                .collect();
            rows.sort_by_key(|(id, _, _, _, _)| position.get(id).copied().unwrap_or(usize::MAX));
            Ok(rows)
        })
        .map_err(|err| err.to_string())?;

    let date_for = |chunk_id: i64, start_ts_ms: i64| -> String {
        date_labels
            .iter()
            .find(|(id, _)| *id == chunk_id)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| {
                // UTC date from epoch ms (Howard Hinnant civil algorithm).
                let days = start_ts_ms.div_euclid(86_400_000);
                let z = days + 719_468;
                let era = z.div_euclid(146_097);
                let doe = z - era * 146_097;
                let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
                let y = yoe + era * 400;
                let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
                let mp = (5 * doy + 2) / 153;
                let d = doy - (153 * mp + 2) / 5 + 1;
                let m = if mp < 10 { mp + 3 } else { mp - 9 };
                let y = if m <= 2 { y + 1 } else { y };
                format!("{y:04}-{m:02}-{d:02}")
            })
    };

    let mut messages = Vec::new();
    for (chunk_id, body, start_ts_ms, channel_id, thread_ts) in &bodies {
        let date = date_for(*chunk_id, *start_ts_ms);
        for line in body.lines() {
            let Some((author, text)) = parse_line(line) else {
                continue;
            };
            let time = line
                .split(']')
                .next()
                .and_then(|part| part.strip_prefix('['))
                .unwrap_or("00:00")
                .to_string();
            let tag = format!("M{}", messages.len() + 1);
            messages.push(TaggedMessage {
                tag,
                ts_label: format!("{date} {time}"),
                author,
                text,
                chunk_id: *chunk_id,
                channel_id: channel_id.clone(),
                thread_ts: thread_ts.clone(),
            });
        }
    }

    let rows = messages
        .iter()
        .map(|message| {
            format!(
                "[{}] {} @{}: {}",
                message.tag, message.ts_label, message.author, message.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let framed = format!("<slack_transcript>\n{rows}\n</slack_transcript>");
    let max_tag = messages.len();
    info!(
        module = "qa.citation_verifier",
        messages = max_tag,
        chunks = bodies.len(),
        "transcript framed"
    );
    Ok(Transcript {
        framed,
        max_tag,
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (std::sync::Arc<DatabaseHost>, crate::core::module_registry::ModuleRegistry) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-transcript-{}-{n}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        (ctx.database_host_slot.get().cloned().expect("host"), registry)
    }

    fn seed(host: &std::sync::Arc<DatabaseHost>) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            for (id, body, start) in [
                (
                    1,
                    "[11:15] @alex.rivera: rollout started\n[11:16] @sarah.chen: acknowledged",
                    1_761_000_000_000i64,
                ),
                (2, "[11:18] @alex.rivera: deploy complete", 1_761_000_100_000),
            ] {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                        ?1, ?2, ?2, ?3, '0')",
                    rusqlite::params![body, start, format!("hash{id}")],
                )?;
            }
            Ok(())
        })
        .expect("seed");
    }

    #[tokio::test]
    async fn tagging_is_deterministic_and_framed() {
        let (host, mut registry) = boot().await;
        seed(&host);
        let transcript = build_transcript(
            &host,
            "T08ACME99",
            &[1, 2],
            &[(1, "2025-10-20".into()), (2, "2025-10-20".into())],
        )
        .expect("transcript");
        assert_eq!(transcript.max_tag, 3);
        assert_eq!(transcript.messages[0].tag, "M1");
        assert_eq!(transcript.messages[0].author, "alex.rivera");
        assert_eq!(transcript.messages[2].tag, "M3");
        assert!(transcript
            .framed
            .starts_with("<slack_transcript>\n[M1] 2025-10-20 11:15 @alex.rivera: rollout started"));
        assert!(transcript.framed.ends_with("</slack_transcript>"));
        registry.stop_all().await;
    }

    #[tokio::test]
    async fn empty_candidate_list_frames_an_empty_transcript() {
        let (host, mut registry) = boot().await;
        let transcript = build_transcript(&host, "T08ACME99", &[], &[]).expect("empty");
        assert_eq!(transcript.max_tag, 0);
        assert_eq!(transcript.framed, "<slack_transcript>\n</slack_transcript>");
        registry.stop_all().await;
    }
}
