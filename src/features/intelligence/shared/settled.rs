//! The ZERO-LLM settled-thread filter (PSD 7, tasks.json `P5-01`).
//!
//! Decides which threads are worth background extraction WITHOUT any
//! model calls — pure aggregation over the chunks tables:
//!
//! settled iff **all three** hold:
//! 1. **idle ≥ 2 h** — `now − last_activity ≥ SETTLE_HORIZON_MS`,
//! 2. **≥ 2 humans** — participants from the header `Participants:`
//!    segment plus real `@mention` tokens in the bodies (Slack apps —
//!    slackbot/bot/app — never count; channel names and dates in the
//!    header are never scanned as names),
//! 3. **≥ 40 words** (summed body words) **OR** an explicit marker
//!    (decision / postmortem / summary / action item / next steps /
//!    recap / conclusion / resolved).
//!
//! Aggregation reads the thread's chunks via own SQL through the core
//! DatabaseHost (PSD 8.2).

use std::sync::Arc;

use rusqlite::params_from_iter;
use rusqlite::types::Value;
use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;

/// PSD 7: a thread settles after 2 hours of inactivity.
pub const SETTLE_HORIZON_MS: i64 = 2 * 60 * 60 * 1000;
/// PSD 7: at least two distinct humans must have participated.
pub const MIN_HUMANS: usize = 2;
/// PSD 7: minimum body word count absent explicit markers.
pub const MIN_WORDS: usize = 40;

/// Slack apps / bots never count as thread participants.
const NON_HUMAN_PREFIXES: [&str; 3] = ["slackbot", "bot", "app"];

/// One thread's zero-LLM aggregate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadAggregate {
    pub thread_ts: String,
    pub channel_id: String,
    /// Last chunk end timestamp (settle-horizon reference).
    pub last_activity_ms: i64,
    /// Distinct human participants (case-insensitive, de-@'d, ordered).
    pub humans: Vec<String>,
    /// Summed body word count.
    pub word_count: usize,
    /// Which explicit markers appeared (thread worth extraction even
    /// below the word floor).
    pub markers: Vec<String>,
}

/// Word count: whitespace-split runs (chunker-consistent).
fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Is this author token a human (not a Slack app/bot)?
fn is_human(author: &str) -> bool {
    let token = author.trim_start_matches('@').to_lowercase();
    if token.is_empty() {
        return false;
    }
    !NON_HUMAN_PREFIXES.iter().any(|prefix| {
        token == *prefix
            || token.starts_with(&format!("{prefix}."))
            || token.starts_with(&format!("{prefix}-"))
    })
}

/// Explicit thread-completion markers (case-insensitive substring).
const MARKERS: [&str; 8] = [
    "decision:",
    "postmortem",
    "summary:",
    "action item",
    "next steps",
    "recap",
    "conclusion:",
    "resolved",
];

fn find_markers(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    MARKERS
        .iter()
        .filter(|marker| lower.contains(*marker))
        .map(|marker| (*marker).to_string())
        .collect()
}

/// Distinct humans across the header `Participants:` segment and real
/// `@mentions` in the bodies (tight parsing — nothing else is a name).
fn extract_humans(headers: &str, bodies: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut humans = Vec::new();

    // Header Participants segment: `Participants: @a, @b` (up to `|`).
    for header in headers.lines() {
        if let Some(segment) = header.split("Participants:").nth(1) {
            let segment = segment.split('|').next().unwrap_or(segment);
            for token in segment.split([',', ' ']) {
                let name = token.trim().trim_start_matches('@');
                if is_human(name) && seen.insert(name.to_lowercase()) {
                    humans.push(name.to_string());
                }
            }
        }
    }

    // Body @mentions: tokens starting with '@', punctuation trimmed.
    for token in bodies.split_whitespace() {
        let token = token.trim_matches(|c: char| {
            matches!(c, ',' | '.' | '!' | '?' | ':' | ';')
        });
        if let Some(name) = token.strip_prefix('@') {
            if is_human(name) && seen.insert(name.to_lowercase()) {
                humans.push(name.to_string());
            }
        }
    }
    humans
}

/// Pure rule: is this thread settled right now?
pub fn is_settled(aggregate: &ThreadAggregate, now_ms: i64) -> bool {
    let idle = now_ms - aggregate.last_activity_ms >= SETTLE_HORIZON_MS;
    let humans = aggregate.humans.len() >= MIN_HUMANS;
    let substance =
        aggregate.word_count >= MIN_WORDS || !aggregate.markers.is_empty();
    idle && humans && substance
}

/// Aggregate every thread of one workspace from the chunks tables (own
/// SQL through the core DatabaseHost).
pub fn load_thread_aggregates(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
) -> Result<Vec<ThreadAggregate>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT thread_ts, channel_id, MAX(end_ts_ms),
                    GROUP_CONCAT(body, char(10)),
                    COALESCE(GROUP_CONCAT(header, char(10)), '')
             FROM chunks
             WHERE workspace_id = ?1 AND thread_ts IS NOT NULL
             GROUP BY thread_ts, channel_id",
        )?;
        let rows = statement
            .query_map(params_from_iter([Value::Text(workspace_id.to_string())]), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut aggregates = Vec::with_capacity(rows.len());
        for (thread_ts, channel_id, last_activity_ms, bodies, headers) in rows {
            let humans = extract_humans(&headers, &bodies);
            let word_count = count_words(&bodies);
            let markers = find_markers(&format!("{headers} {bodies}"));
            aggregates.push(ThreadAggregate {
                thread_ts,
                channel_id,
                last_activity_ms,
                humans,
                word_count,
                markers,
            });
        }
        // Newest activity first (scan order preference).
        aggregates.sort_by(|a, b| b.last_activity_ms.cmp(&a.last_activity_ms));
        info!(
            module = "intelligence.power_idle_gate",
            threads = aggregates.len(),
            "thread aggregates loaded"
        );
        Ok(aggregates)
    })
    .map_err(|err| err.to_string())
}

/// The settled subset, newest activity first.
pub fn settled_threads(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    now_ms: i64,
) -> Result<Vec<ThreadAggregate>, String> {
    Ok(load_thread_aggregates(host, workspace_id)?
        .into_iter()
        .filter(|aggregate| is_settled(aggregate, now_ms))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (Arc<DatabaseHost>, crate::core::module_registry::ModuleRegistry) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-settled-{}-{n}", std::process::id()));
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

    fn seed_thread(
        host: &Arc<DatabaseHost>,
        thread_ts: &str,
        bodies: &[&str],
        end_ms: i64,
    ) {
        seed_thread_with_participants(
            host,
            thread_ts,
            bodies,
            end_ms,
            "Participants: @alex.rivera, @sarah.chen",
        );
    }

    fn seed_thread_with_participants(
        host: &Arc<DatabaseHost>,
        thread_ts: &str,
        bodies: &[&str],
        end_ms: i64,
        participants: &str,
    ) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO channels (workspace_id, id, name)
                 VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            let header = format!(
                "Channel: #eng-platform | Date: 2025-10-20 | {participants}"
            );
            for (index, body) in bodies.iter().enumerate() {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'thread', ?1,
                        ?2, ?3, ?4, ?4, ?5, '0')",
                    rusqlite::params![
                        thread_ts,
                        header,
                        body,
                        end_ms + index as i64 * 1000,
                        format!("hash{}{index}", thread_ts.replace('.', ""))
                    ],
                )?;
            }
            Ok(())
        })
        .expect("seed thread");
    }

    fn now_after(hours: i64) -> i64 {
        1_761_000_000_000 + hours * 3_600_000
    }

    #[tokio::test]
    async fn settled_thread_meets_all_three_rules() {
        let (host, mut registry) = boot().await;
        // Marker-satisfying bodies (the "decision:" marker + 2 humans
        // from the header + 2h idle).
        seed_thread(
            &host,
            "1760440500.000100",
            &["[11:15] @alex.rivera: decision: restart the proxy", "[11:20] @sarah.chen: +1 from me"],
            1_761_000_000_000,
        );
        let aggregates = load_thread_aggregates(&host, "T08ACME99").expect("aggregates");
        assert_eq!(aggregates.len(), 1);
        let aggregate = &aggregates[0];
        assert!(aggregate.humans.contains(&"alex.rivera".to_string()));
        assert!(aggregate.humans.contains(&"sarah.chen".to_string()));
        assert!(
            !aggregate.humans.iter().any(|h| h.contains("eng-platform")),
            "channel names are never participants"
        );
        assert!(aggregate.markers.iter().any(|m| m.contains("decision")));
        let settled = settled_threads(&host, "T08ACME99", now_after(3)).expect("settled");
        assert_eq!(settled.len(), 1, "2h idle + 2 humans + explicit marker");
        registry.stop_all().await;
    }

    #[tokio::test]
    async fn word_floor_or_marker_satisfies_substance() {
        // A long thread (>40 words) settles without markers.
        let (host, mut registry) = boot().await;
        let long_body = "[11:15] @alex.rivera: the rollout shows memory growth in the bridge process under sustained websocket fan-out load, and restarts only mask the symptom for a few hours before the proxy climbs again; we need a real fix, a leak hunt in the muxer, and a guardrail before the launch window opens next week";
        seed_thread(&host, "1760440500.000200", &[long_body], 1_761_000_000_000);
        let settled = settled_threads(&host, "T08ACME99", now_after(3)).expect("settled");
        assert_eq!(settled.len(), 1, ">=40 words + 2 humans + 2h idle");

        // Marker path: short bodies, explicit decision marker.
        let (host2, mut registry2) = boot().await;
        seed_thread(
            &host2,
            "1760440500.000300",
            &["[11:15] @alex.rivera: decision: ship it", "[11:16] @sarah.chen: +1"],
            1_761_000_000_000,
        );
        let settled2 = settled_threads(&host2, "T08ACME99", now_after(3)).expect("settled");
        assert_eq!(settled2.len(), 1, "explicit marker satisfies substance");
        assert!(settled2[0].markers.iter().any(|m| m.contains("decision")));
        registry2.stop_all().await;
        registry.stop_all().await;
    }

    #[tokio::test]
    async fn each_rule_can_fail_independently() {
        let (host, mut registry) = boot().await;
        // 1. Too recent (1h): not settled regardless of content.
        seed_thread(
            &host,
            "1760440500.000400",
            &["[11:15] @alex.rivera: decision: ship it", "[11:16] @sarah.chen: +1"],
            1_761_000_000_000,
        );
        assert!(
            settled_threads(&host, "T08ACME99", now_after(1))
                .expect("recent")
                .is_empty()
        );

        // 2. One human only (header lists one; the second speaker is
        // slackbot, which never counts).
        seed_thread_with_participants(
            &host,
            "1760440500.000500",
            &["[11:15] @alex.rivera: decision: ship it", "[11:16] @slackbot: deployed"],
            1_761_000_100_000,
            "Participants: @alex.rivera",
        );
        let settled = settled_threads(&host, "T08ACME99", now_after(4)).expect("one human");
        assert!(
            settled.iter().all(|a| a.thread_ts != "1760440500.000500"),
            "slackbot does not count as a second human"
        );

        // 3. Under 40 words and no markers.
        seed_thread(
            &host,
            "1760440500.000600",
            &["[11:15] @alex.rivera: hello", "[11:16] @sarah.chen: hi"],
            1_761_000_200_000,
        );
        let settled = settled_threads(&host, "T08ACME99", now_after(5)).expect("thin thread");
        assert!(
            settled.iter().all(|a| a.thread_ts != "1760440500.000600"),
            "thin threads without markers stay unsettled"
        );
        registry.stop_all().await;
    }

    #[test]
    fn human_detection_excludes_apps() {
        assert!(is_human("alex.rivera"));
        assert!(is_human("@sarah.chen"));
        assert!(!is_human("slackbot"));
        assert!(!is_human("app"));
        assert!(!is_human("bot-x"));
        assert!(!is_human(""));
    }

    #[test]
    fn participant_extraction_is_tight() {
        // Header Participants segment + body mentions; no header noise.
        let humans = extract_humans(
            "Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera, @sarah.chen",
            "[11:15] @pat.ko: cc @jamie.wu\n[11:16] @slackbot: ping",
        );
        assert_eq!(
            humans,
            vec![
                "alex.rivera".to_string(),
                "sarah.chen".to_string(),
                "pat.ko".to_string(),
                "jamie.wu".to_string()
            ]
        );
    }

    #[test]
    fn word_count_is_whitespace_split() {
        assert_eq!(count_words("one two three"), 3);
        assert_eq!(count_words("  spaced\tout\nheavily  "), 3);
        assert_eq!(count_words(""), 0);
    }
}
