//! Pure backend logic of the Timelines view (PSD 7, tasks.json
//! `P5-04`) — chronological project milestones with superseded-decision
//! trails and thread citations; headless-testable.

use crate::features::intelligence::subfeatures::timelines::module::services::store::{
    TopicLinkRow, TopicRow,
};

/// One rendered milestone (the frontend renders these verbatim).
#[derive(Debug, Clone, PartialEq)]
pub struct Milestone {
    pub link: TopicLinkRow,
    /// UTC date label of `valid_from_ms` (`2025-10-14`).
    pub date_label: String,
    /// Kind chip label (singular).
    pub kind_label: String,
    /// Superseded trail: the statement of the successor item
    /// (`superseded_by`), resolved within the topic's links.
    pub superseded_by_statement: Option<String>,
    /// True when this milestone has been superseded.
    pub is_superseded: bool,
    /// Citation chip: `#channel @ thread_ts`.
    pub citation_label: String,
}

/// One topic section of the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineSection {
    pub topic: TopicRow,
    /// Milestones, chronological (oldest first).
    pub milestones: Vec<Milestone>,
}

/// UTC date label from epoch millis (`chrono`).
pub fn date_label(valid_from_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(valid_from_ms)
        .map(|datetime| datetime.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Build the timeline sections: every topic (largest first, as stored)
/// with its milestones in chronological order; superseded milestones
/// carry the successor statement (resolved via `superseded_by` → the
/// successor's item id within the same topic's links).
pub fn build_timeline(topics: &[TopicRow], links_by_topic: &[(i64, Vec<TopicLinkRow>)]) -> Vec<TimelineSection> {
    topics
        .iter()
        .map(|topic| {
            let links = links_by_topic
                .iter()
                .find(|(topic_id, _)| topic_id == &topic.id)
                .map(|(_, links)| links.clone())
                .unwrap_or_default();
            let milestones = links
                .iter()
                .map(|link| Milestone {
                    superseded_by_statement: link.superseded_by.and_then(|successor_id| {
                        links
                            .iter()
                            .find(|candidate| candidate.item_id == successor_id)
                            .map(|successor| successor.statement.clone())
                    }),
                    is_superseded: link.valid_until_ms.is_some() || link.superseded_by.is_some(),
                    date_label: date_label(link.valid_from_ms),
                    kind_label: kind_label(&link.kind),
                    citation_label: format!(
                        "#{} @ {}",
                        channel_display(&link.channel_id),
                        link.thread_ts
                    ),
                    link: link.clone(),
                })
                .collect();
            TimelineSection {
                topic: topic.clone(),
                milestones,
            }
        })
        .collect()
}

/// Kind → singular display label (mirrors the Inbox view model).
pub fn kind_label(kind: &str) -> String {
    match kind {
        "decision" => "Decision".to_string(),
        "action_item" => "Action Item".to_string(),
        "risk" => "Risk".to_string(),
        "open_question" => "Open Question".to_string(),
        other => other.to_string(),
    }
}

/// Channel display name (the store carries raw ids; display drops the
/// prefix for readability).
fn channel_display(channel_id: &str) -> String {
    channel_id.trim_start_matches('C').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(item_id: i64, statement: &str, valid_from: i64, superseded_by: Option<i64>, until: Option<i64>) -> TopicLinkRow {
        TopicLinkRow {
            topic_id: 11,
            item_id,
            kind: "decision".to_string(),
            statement: statement.to_string(),
            quote_snippet: "quote".to_string(),
            channel_id: "C01PGTHRD".to_string(),
            thread_ts: "1760438400.000100".to_string(),
            evidence_message_ts: "[\"1760440500.000130\"]".to_string(),
            valid_from_ms: valid_from,
            valid_until_ms: until,
            superseded_by,
            confidence: 0.94,
            status: "open".to_string(),
        }
    }

    #[test]
    fn timeline_orders_chronologically_and_resolves_trails() {
        let topic = TopicRow {
            id: 11,
            label: "Postgres Upgrade".to_string(),
            keywords: vec!["postgres".to_string()],
            item_count: 3,
        };
        let links = vec![
            // The FIRST decision, superseded by item 2.
            link(1, "stay on PG 16 through Q4", 1_761_000_000_000, Some(2), Some(1_761_010_000_000)),
            // Its successor (current).
            link(2, "PG 17 upgrade window on January 18", 1_761_010_000_000, None, None),
            // An unrelated milestone after both.
            link(3, "runbook published by Friday", 1_761_020_000_000, None, None),
        ];
        let sections = build_timeline(&[topic], &[(11, links)]);
        assert_eq!(sections.len(), 1);
        let milestones = &sections[0].milestones;
        assert_eq!(milestones.len(), 3);
        // Chronological.
        assert!(milestones[0].link.valid_from_ms < milestones[1].link.valid_from_ms);
        // The superseded trail resolves to the successor's statement.
        assert_eq!(
            milestones[0].superseded_by_statement.as_deref(),
            Some("PG 17 upgrade window on January 18")
        );
        assert!(milestones[0].is_superseded);
        assert!(!milestones[1].is_superseded);
        assert!(milestones[1].superseded_by_statement.is_none());
        // Citations carry channel + thread.
        assert_eq!(milestones[0].citation_label, "#01PGTHRD @ 1760438400.000100");
        // Date labels render.
        assert!(!milestones[0].date_label.is_empty());
        assert!(milestones[0].date_label.contains('-'));
    }

    #[test]
    fn superseded_flag_covers_valid_until_without_pointer() {
        let topic = TopicRow { id: 1, label: "T".into(), keywords: vec![], item_count: 1 };
        let links = vec![link(9, "old decision", 1, None, Some(2_000_000_000))];
        let sections = build_timeline(&[topic], &[(1, links)]);
        assert!(sections[0].milestones[0].is_superseded);
        assert!(sections[0].milestones[0].superseded_by_statement.is_none());
    }

    #[test]
    fn date_labels_are_utc_iso() {
        assert_eq!(date_label(0), "1970-01-01");
        assert_eq!(date_label(1_761_000_000_000).len(), 10);
        // Pre-epoch millis render as their (pre-1970) UTC date.
        assert_eq!(date_label(-1), "1969-12-31");
    }

    #[test]
    fn kind_labels_cover_all_four() {
        assert_eq!(kind_label("decision"), "Decision");
        assert_eq!(kind_label("action_item"), "Action Item");
        assert_eq!(kind_label("risk"), "Risk");
        assert_eq!(kind_label("open_question"), "Open Question");
    }
}
