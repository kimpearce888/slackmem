//! The `topics` / `topic_links` store (PSD 7, tasks.json `P5-04`).
//!
//! Own SQL through the core DatabaseHost. Topics are DERIVED data: the
//! worker rebuilds them per scan (deterministic clustering → identical
//! rebuilds), in one transaction. `topic_links` carries the full
//! citation payload (channel, thread ts, evidence ids, quote) so the
//! Timelines view renders without joining `knowledge_items`.

use std::sync::Arc;

use rusqlite::params;
use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;
use super::cluster::BuiltTopic;

/// The `intelligence.timelines` schema migration.
pub const MIGRATION_SQL: &str = "CREATE TABLE IF NOT EXISTS topics (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            workspace_id  TEXT    NOT NULL,
            label         TEXT    NOT NULL,
            keywords      TEXT    NOT NULL,
            item_count    INTEGER NOT NULL,
            centroid      TEXT    NOT NULL,
            built_at_ms   INTEGER NOT NULL
          );
          CREATE INDEX IF NOT EXISTS idx_topics_workspace
            ON topics (workspace_id, built_at_ms);

          CREATE TABLE IF NOT EXISTS topic_links (
            topic_id           INTEGER NOT NULL,
            item_id            INTEGER NOT NULL,
            workspace_id       TEXT    NOT NULL,
            kind               TEXT    NOT NULL,
            statement          TEXT    NOT NULL,
            quote_snippet      TEXT    NOT NULL,
            channel_id         TEXT    NOT NULL,
            thread_ts          TEXT    NOT NULL,
            evidence_message_ts TEXT   NOT NULL,
            valid_from_ms      INTEGER NOT NULL,
            valid_until_ms     INTEGER,
            superseded_by      INTEGER,
            confidence         REAL    NOT NULL,
            status             TEXT    NOT NULL,
            owner_user_id      TEXT,
            PRIMARY KEY (topic_id, item_id)
          );
          CREATE INDEX IF NOT EXISTS idx_topic_links_item
            ON topic_links (workspace_id, item_id);";

/// One timeline milestone row (a topic-linked knowledge item).
#[derive(Debug, Clone, PartialEq)]
pub struct TopicLinkRow {
    pub topic_id: i64,
    pub item_id: i64,
    pub kind: String,
    pub statement: String,
    pub quote_snippet: String,
    pub channel_id: String,
    pub thread_ts: String,
    pub evidence_message_ts: String,
    pub valid_from_ms: i64,
    pub valid_until_ms: Option<i64>,
    pub superseded_by: Option<i64>,
    pub confidence: f64,
    pub status: String,
}

/// One stored topic.
#[derive(Debug, Clone, PartialEq)]
pub struct TopicRow {
    pub id: i64,
    pub label: String,
    pub keywords: Vec<String>,
    pub item_count: i64,
}

/// Rebuild all topics + links for one workspace (one transaction; the
/// deterministic clustering makes rebuilds idempotent).
pub fn rebuild_topics(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    topics: &[BuiltTopic],
    links: &[TopicLinkRow],
    built_at_ms: i64,
) -> Result<(), String> {
    host.with_connection(|connection| {
        connection.execute("BEGIN", [])?;
        let result = (|| -> Result<(), rusqlite::Error> {
            connection.execute(
                "DELETE FROM topic_links WHERE workspace_id = ?1",
                params![workspace_id],
            )?;
            connection.execute(
                "DELETE FROM topics WHERE workspace_id = ?1",
                params![workspace_id],
            )?;
            for topic in topics {
                connection.execute(
                    "INSERT INTO topics
                        (workspace_id, label, keywords, item_count, centroid, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        workspace_id,
                        topic.label,
                        serde_json::to_string(&topic.keywords)
                            .unwrap_or_else(|_| "[]".to_string()),
                        topic.member_ids.len() as i64,
                        // The centroid itself is not rendered; store the
                        // member count marker (embeddings stay internal).
                        format!("{}", topic.member_ids.len()),
                        built_at_ms
                    ],
                )?;
                let topic_id = connection.last_insert_rowid();
                for link in links.iter().filter(|link| topic.member_ids.contains(&link.item_id)) {
                    connection.execute(
                        "INSERT INTO topic_links
                            (topic_id, item_id, workspace_id, kind, statement, quote_snippet,
                             channel_id, thread_ts, evidence_message_ts, valid_from_ms,
                             valid_until_ms, superseded_by, confidence, status, owner_user_id)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                        params![
                            topic_id,
                            link.item_id,
                            workspace_id,
                            link.kind,
                            link.statement,
                            link.quote_snippet,
                            link.channel_id,
                            link.thread_ts,
                            link.evidence_message_ts,
                            link.valid_from_ms,
                            link.valid_until_ms,
                            link.superseded_by,
                            link.confidence,
                            link.status,
                            None::<String>, // owner: the timeline does not filter by assignee
                        ],
                    )?;
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                connection.execute("COMMIT", [])?;
                Ok(())
            }
            Err(err) => {
                let _ = connection.execute("ROLLBACK", []);
                Err(err)
            }
        }
    })
    .map_err(|err| err.to_string())?;
    info!(
        module = "intelligence.timelines",
        topics = topics.len(),
        links = links.len(),
        "topics rebuilt"
    );
    Ok(())
}

/// Stored topics for a workspace (largest first → the view's chips).
pub fn load_topics(host: &Arc<DatabaseHost>, workspace_id: &str) -> Result<Vec<TopicRow>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT id, label, keywords, item_count FROM topics
             WHERE workspace_id = ?1
             ORDER BY item_count DESC, id ASC",
        )?;
        let rows = statement
            .query_map(params![workspace_id], |row| {
                let keywords_json: String = row.get(2)?;
                Ok(TopicRow {
                    id: row.get(0)?,
                    label: row.get(1)?,
                    keywords: serde_json::from_str(&keywords_json).unwrap_or_default(),
                    item_count: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Timeline links for one topic (chronological, oldest first).
pub fn load_topic_links(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    topic_id: i64,
) -> Result<Vec<TopicLinkRow>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT topic_id, item_id, kind, statement, quote_snippet, channel_id,
                    thread_ts, evidence_message_ts, valid_from_ms, valid_until_ms,
                    superseded_by, confidence, status
             FROM topic_links
             WHERE workspace_id = ?1 AND topic_id = ?2
             ORDER BY valid_from_ms ASC, item_id ASC",
        )?;
        let rows = statement
            .query_map(params![workspace_id, topic_id], |row| {
                Ok(TopicLinkRow {
                    topic_id: row.get(0)?,
                    item_id: row.get(1)?,
                    kind: row.get(2)?,
                    statement: row.get(3)?,
                    quote_snippet: row.get(4)?,
                    channel_id: row.get(5)?,
                    thread_ts: row.get(6)?,
                    evidence_message_ts: row.get(7)?,
                    valid_from_ms: row.get(8)?,
                    valid_until_ms: row.get(9)?,
                    superseded_by: row.get(10)?,
                    confidence: row.get(11)?,
                    status: row.get(12)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Counts (tests + diagnostics).
pub fn count_topics(host: &Arc<DatabaseHost>) -> Result<i64, String> {
    host.with_connection(|connection| {
        connection
            .query_row("SELECT COUNT(*) FROM topics", [], |row| row.get::<_, i64>(0))
    })
    .map_err(|err| err.to_string())
}

pub fn count_links(host: &Arc<DatabaseHost>) -> Result<i64, String> {
    host.with_connection(|connection| {
        connection
            .query_row("SELECT COUNT(*) FROM topic_links", [], |row| row.get::<_, i64>(0))
    })
    .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> Arc<DatabaseHost> {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-tstore-{}-{n}", std::process::id()));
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
        ctx.database_host_slot.get().cloned().expect("host")
    }

    fn link(item_id: i64, statement: &str, superseded_by: Option<i64>) -> TopicLinkRow {
        TopicLinkRow {
            topic_id: 0, // assigned by the rebuild
            item_id,
            kind: "decision".to_string(),
            statement: statement.to_string(),
            quote_snippet: "quote".to_string(),
            channel_id: "C01PGTHRD".to_string(),
            thread_ts: "1760438400.000100".to_string(),
            evidence_message_ts: "[\"1760440500.000130\"]".to_string(),
            valid_from_ms: 1_761_000_000_000 + item_id,
            valid_until_ms: None,
            superseded_by,
            confidence: 0.9,
            status: "open".to_string(),
        }
    }

    #[tokio::test]
    async fn rebuild_persists_topics_and_links_idempotently() {
        let host = boot().await;
        let topics = vec![BuiltTopic {
            label: "Postgres Upgrade".to_string(),
            keywords: vec!["postgres".to_string(), "upgrade".to_string()],
            member_ids: vec![1, 2],
        }];
        let links = vec![
            link(1, "stay on PG 16", None),
            link(2, "PG 17 in January", Some(1)),
        ];
        rebuild_topics(&host, "T08ACME99", &topics, &links, 1_761_050_000_000)
            .expect("rebuild");
        assert_eq!(count_topics(&host).expect("topics"), 1);
        assert_eq!(count_links(&host).expect("links"), 2);

        let loaded = load_topics(&host, "T08ACME99").expect("topics");
        assert_eq!(loaded[0].label, "Postgres Upgrade");
        assert_eq!(loaded[0].keywords.len(), 2);
        let rows = load_topic_links(&host, "T08ACME99", loaded[0].id).expect("links");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item_id, 1, "chronological order");
        assert_eq!(rows[1].superseded_by, Some(1));

        // Idempotent rebuild: identical counts.
        rebuild_topics(&host, "T08ACME99", &topics, &links, 1_761_060_000_000)
            .expect("rebuild again");
        assert_eq!(count_topics(&host).expect("topics"), 1);
        assert_eq!(count_links(&host).expect("links"), 2);
    }

    #[tokio::test]
    async fn link_membership_follows_built_topics() {
        let host = boot().await;
        let topics = vec![
            BuiltTopic { label: "A".into(), keywords: vec![], member_ids: vec![1] },
            BuiltTopic { label: "B".into(), keywords: vec![], member_ids: vec![2] },
        ];
        let links = vec![link(1, "first", None), link(2, "second", None)];
        rebuild_topics(&host, "T08ACME99", &topics, &links, 1).expect("rebuild");
        let loaded = load_topics(&host, "T08ACME99").expect("topics");
        let a = loaded.iter().find(|topic| topic.label == "A").expect("A");
        let rows = load_topic_links(&host, "T08ACME99", a.id).expect("links");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item_id, 1);
    }
}
