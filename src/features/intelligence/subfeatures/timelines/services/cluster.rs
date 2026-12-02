//! Deterministic topic clustering (PSD 7, tasks.json `P5-04`).
//!
//! Greedy centroid clustering over the knowledge items of a workspace:
//! each item joins the topic whose centroid is most similar (cosine >
//! [`CLUSTER_THRESHOLD`]) or opens a new one. Centroids are running
//! means of member embeddings (re-normalized); labels are the top-3
//! content words of member statements (frequency, then alphabetical
//! tie-break). Fully offline + deterministic — same items rebuild to
//! the same topics, so the store can simply be rebuilt per scan.

use std::collections::BTreeMap;

use crate::features::intelligence::shared::embedding::{cosine, Embedder};
use crate::features::intelligence::shared::knowledge_store::KnowledgeRow;

/// Join an existing topic above this cosine; otherwise open a new one.
pub const CLUSTER_THRESHOLD: f32 = 0.55;

/// Function words excluded from labels (same list the embedder skips).
const STOPWORDS: [&str; 12] = [
    "the", "a", "an", "and", "or", "of", "to", "is", "on", "for", "in", "with",
];

/// One built topic (pre-persistence).
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltTopic {
    pub label: String,
    pub keywords: Vec<String>,
    /// Member item ids (knowledge_items ids), build order.
    pub member_ids: Vec<i64>,
}

/// One content word (normalized: lowercase, suffix-stripped, ≥4 chars,
/// non-stopword) — the same normalization the embedder applies.
fn content_word(raw: &str) -> Option<String> {
    let token = raw
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_lowercase();
    if token.len() < 4 || STOPWORDS.contains(&token.as_str()) {
        return None;
    }
    let mut token = token;
    for suffix in ["ing", "ed", "s"] {
        if token.len() > 4 && token.ends_with(suffix) {
            token.truncate(token.len() - suffix.len());
            break;
        }
    }
    Some(token)
}

/// Top-N content words across the statements (frequency desc,
/// alphabetical tie-break → deterministic labels).
pub fn top_keywords(statements: &[&str], top_n: usize) -> Vec<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for statement in statements {
        for word in statement.split_whitespace() {
            if let Some(token) = content_word(word) {
                *counts.entry(token).or_insert(0) += 1;
            }
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(top_n)
        .map(|(word, _)| word)
        .collect()
}

/// Cluster the items into topics (greedy centroid, threshold join).
pub fn cluster_items(embedder: &dyn Embedder, items: &[KnowledgeRow]) -> Vec<BuiltTopic> {
    // Topic state: centroid vector + members.
    let mut centroids: Vec<Vec<f32>> = Vec::new();
    let mut members: Vec<Vec<i64>> = Vec::new();
    let mut statements: Vec<Vec<String>> = Vec::new();

    for item in items {
        let embedding = embedder.embed(&item.statement);
        // Best existing topic (first max on ties → deterministic).
        let mut best: Option<(usize, f32)> = None;
        for (index, centroid) in centroids.iter().enumerate() {
            let score = cosine(&embedding, centroid);
            if score > CLUSTER_THRESHOLD
                && best.map(|(_, best_score)| score > best_score).unwrap_or(true)
            {
                best = Some((index, score));
            }
        }
        match best {
            Some((index, _)) => {
                // Running mean, then re-normalize.
                let count = members[index].len() as f32;
                for (value, centroid_value) in
                    embedding.iter().zip(centroids[index].iter_mut())
                {
                    *centroid_value = (*centroid_value * count + value) / (count + 1.0);
                }
                let norm = centroids[index]
                    .iter()
                    .map(|v| v * v)
                    .sum::<f32>()
                    .sqrt();
                if norm > f32::EPSILON {
                    for value in &mut centroids[index] {
                        *value /= norm;
                    }
                }
                members[index].push(item.id);
                statements[index].push(item.statement.clone());
            }
            None => {
                centroids.push(embedding);
                members.push(vec![item.id]);
                statements.push(vec![item.statement.clone()]);
            }
        }
    }

    members
        .iter()
        .zip(statements.iter())
        .map(|(ids, texts)| {
            let keywords = top_keywords(
                texts.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
                3,
            );
            let label = if keywords.is_empty() {
                "Miscellaneous".to_string()
            } else {
                keywords
                    .iter()
                    .map(|word| {
                        let mut chars = word.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().collect::<String>()
                                + chars.as_str(),
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            BuiltTopic {
                label,
                keywords,
                member_ids: ids.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::intelligence::shared::embedding::LocalHashEmbedder;

    fn row(id: i64, statement: &str, valid_from: i64) -> KnowledgeRow {
        KnowledgeRow {
            id,
            kind: "decision".to_string(),
            statement: statement.to_string(),
            confidence: 0.9,
            thread_ts: "1760438400.000100".to_string(),
            channel_id: "C01PGTHRD".to_string(),
            valid_from_ms: valid_from,
            valid_until_ms: None,
            superseded_by: None,
            status: "open".to_string(),
            owner_user_id: None,
        }
    }

    #[test]
    fn related_decisions_cluster_together() {
        let embedder = LocalHashEmbedder;
        let items = vec![
            row(1, "stay on postgres 16 through the q4 freeze", 1),
            row(2, "postgres 16 remains through the q4 freeze window", 2),
            row(3, "the mobile nav design review moves to thursday", 3),
        ];
        let topics = cluster_items(&embedder, &items);
        assert_eq!(topics.len(), 2, "two distinct subjects");
        let postgres = topics
            .iter()
            .find(|topic| topic.member_ids.contains(&1))
            .expect("postgres topic");
        assert!(postgres.member_ids.contains(&2));
        assert!(!postgres.member_ids.contains(&3));
    }

    #[test]
    fn rebuild_is_deterministic() {
        let embedder = LocalHashEmbedder;
        let items: Vec<KnowledgeRow> = (0..8)
            .map(|index| {
                row(
                    index + 1,
                    if index % 2 == 0 {
                        "kubernetes rollout schedule for the platform cluster"
                    } else {
                        "ledger sync wal decoder upgrade runbook"
                    },
                    index as i64,
                )
            })
            .collect();
        let first = cluster_items(&embedder, &items);
        let second = cluster_items(&embedder, &items);
        assert_eq!(first, second, "same items → same topics");
        assert_eq!(first.len(), 2);
        assert!(first.iter().all(|topic| topic.member_ids.len() == 4));
    }

    #[test]
    fn labels_are_top_keywords_titled() {
        let keywords = top_keywords(
            &[
                "postgres upgrade window scheduled for january",
                "postgres upgrade runbook for january",
            ],
            3,
        );
        // The stemmer strips the trailing 's': postgres → postgre.
        assert!(keywords.contains(&"postgre".to_string()));
        assert!(keywords.contains(&"upgrade".to_string()));
        assert!(!keywords.iter().any(|word| word == "for"), "stopwords");
        // Frequency + alphabetical tie-break: three words share count 2
        // (january, postgre, upgrade) — alphabetical puts january first.
        assert_eq!(keywords[0], "january");
    }

    #[test]
    fn single_item_opens_its_own_topic() {
        let embedder = LocalHashEmbedder;
        let topics = cluster_items(&embedder, &[row(7, "an isolated note", 1)]);
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].member_ids, vec![7]);
    }
}
