//! The timelines worker orchestration (PSD 7, tasks.json `P5-04`):
//! knowledge items → topics → persisted `topics`/`topic_links`.

use std::sync::Arc;

use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::intelligence::shared::embedding::Embedder;
use crate::features::intelligence::shared::knowledge_store::{load_all_items, KnowledgeRow};
use super::cluster::cluster_items;
use super::store::{rebuild_topics, TopicLinkRow};

/// Run one clustering pass over a workspace's knowledge items and
/// persist the rebuilt topics (deterministic → idempotent).
pub fn cluster_workspace(
    host: &Arc<DatabaseHost>,
    embedder: &dyn Embedder,
    workspace_id: &str,
    now_ms: i64,
) -> Result<(usize, usize), String> {
    let items: Vec<KnowledgeRow> = load_all_items(host, workspace_id)?;
    let built = cluster_items(embedder, &items);
    let links: Vec<TopicLinkRow> = items
        .iter()
        .map(|item| TopicLinkRow {
            topic_id: 0, // assigned by the rebuild via member_ids
            item_id: item.id,
            kind: item.kind.clone(),
            statement: item.statement.clone(),
            quote_snippet: String::new(),
            channel_id: item.channel_id.clone(),
            thread_ts: item.thread_ts.clone(),
            evidence_message_ts: String::new(),
            valid_from_ms: item.valid_from_ms,
            valid_until_ms: item.valid_until_ms,
            superseded_by: item.superseded_by,
            confidence: item.confidence,
            status: item.status.clone(),
        })
        .collect();
    rebuild_topics(host, workspace_id, &built, &links, now_ms)?;
    Ok((built.len(), links.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::intelligence::shared::embedding::LocalHashEmbedder;
    use crate::features::intelligence::shared::knowledge_store::insert_item;

    fn item(kind: &str, statement: &str, owner: Option<&str>) -> crate::features::intelligence::shared::knowledge_store::KnowledgeItem {
        crate::features::intelligence::shared::knowledge_store::KnowledgeItem {
            kind: kind.to_string(),
            statement: statement.to_string(),
            evidence_message_ts: vec!["1760440500.000130".to_string()],
            confidence: 0.9,
            quote_snippet: "quote".to_string(),
            owner_user_id: owner.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn workspace_pass_clusters_and_persists() {
        // Boot + seed knowledge items via the real extractor module
        // migrations, then run the pass.
        let root = std::env::temp_dir().join(format!(
            "slackmem-tlworker-{}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = crate::core::shared_services::paths::MockEnv::new(&[
            ("HOME", home.to_str().expect("utf8")),
        ]);
        let manager = crate::core::application::ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        crate::core::application::run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations");
        let host = ctx.database_host_slot.get().cloned().expect("host");

        insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("decision", "stay on postgres 16 through the q4 freeze", None), 1, 1)
            .expect("insert");
        insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("decision", "postgres 16 remains through the q4 freeze", None), 2, 1)
            .expect("insert");
        insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("risk", "kubernetes rollout may stall the platform", None), 3, 1)
            .expect("insert");

        let (topics, links) =
            cluster_workspace(&host, &LocalHashEmbedder, "T08ACME99", 1_761_050_000_000)
                .expect("cluster pass");
        assert_eq!(topics, 2, "two subjects");
        assert_eq!(links, 3, "every item linked");

        // Idempotent second pass.
        let (topics_again, links_again) =
            cluster_workspace(&host, &LocalHashEmbedder, "T08ACME99", 1_761_060_000_000)
                .expect("second pass");
        assert_eq!((topics_again, links_again), (topics, links));

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
