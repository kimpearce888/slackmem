//! Pure backend logic of the `intelligence.knowledge_inbox` subfeature
//! (PSD 6.x, tasks.json `P5-03`) — headless-testable; the GTK frontend
//! stays thin.

use crate::features::intelligence::shared::knowledge_store::KnowledgeRow;

/// The four kind filter chips (mirrors the extractor's kinds).
pub const KIND_OPTIONS: [(&str, &str); 4] = [
    ("Decisions", "decision"),
    ("Action Items", "action_item"),
    ("Risks", "risk"),
    ("Open Questions", "open_question"),
];

/// The Inbox filter state (kind set + Assigned-to-Me + lifecycle).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InboxFilter {
    /// Active kind values; empty = all kinds.
    pub kinds: Vec<String>,
    /// Show only items assigned to me.
    pub assigned_to_me: bool,
    /// Include resolved/dismissed items (default: open only).
    pub include_completed: bool,
}

/// One inbox card's display fields (frontend renders these verbatim).
#[derive(Debug, Clone, PartialEq)]
pub struct InboxCard {
    pub row: KnowledgeRow,
    /// Chip label for the kind (e.g. `Decision`).
    pub kind_label: String,
    /// Confidence percentage (`96%`).
    pub confidence_label: String,
    /// Status chip label (`open` / `resolved` / `dismissed`).
    pub status_label: String,
    /// One-line summary (char-boundary-truncated).
    pub summary_label: String,
}

/// Kind → singular display label.
pub fn kind_label(kind: &str) -> String {
    match kind {
        "decision" => "Decision".to_string(),
        "action_item" => "Action Item".to_string(),
        "risk" => "Risk".to_string(),
        "open_question" => "Open Question".to_string(),
        other => other.to_string(),
    }
}

/// Truncate a summary line on a char boundary (ellipsis appended).
pub fn truncate_summary(summary: &str, max_chars: usize) -> String {
    if summary.chars().count() <= max_chars {
        return summary.to_string();
    }
    let mut end = max_chars;
    while end > 0 && !summary.is_char_boundary(end) {
        end -= 1;
    }
    let mut truncated: String = summary.chars().take(end).collect();
    truncated.push('…');
    truncated
}

/// Filter the loaded rows into display cards (PSD 6.x Inbox rules):
/// lifecycle filter (open only unless `include_completed`), kind filter
/// (empty = all), and the `Assigned to Me` filter (owner == me; items
/// without an owner never match).
pub fn build_cards(rows: &[KnowledgeRow], me_user_id: &str, filter: &InboxFilter) -> Vec<InboxCard> {
    rows.iter()
        .filter(|row| {
            if !filter.include_completed && row.status != crate::features::intelligence::shared::knowledge_store::STATUS_OPEN {
                return false;
            }
            if !filter.kinds.is_empty() && !filter.kinds.iter().any(|kind| kind == &row.kind) {
                return false;
            }
            if filter.assigned_to_me {
                match &row.owner_user_id {
                    Some(owner) if owner == me_user_id => {}
                    _ => return false,
                }
            }
            true
        })
        .map(|row| InboxCard {
            kind_label: kind_label(&row.kind),
            confidence_label: format!("{}%", (row.confidence * 100.0).round() as i64),
            status_label: row.status.clone(),
            summary_label: truncate_summary(&row.statement, 140),
            row: row.clone(),
        })
        .collect()
}

/// Per-kind counts of the OPEN items (the filter chip badges).
pub fn kind_counts(rows: &[KnowledgeRow]) -> Vec<(&'static str, usize)> {
    let mut counts = [("decision", 0usize), ("action_item", 0), ("risk", 0), ("open_question", 0)];
    for row in rows {
        if row.status == crate::features::intelligence::shared::knowledge_store::STATUS_OPEN {
            match row.kind.as_str() {
                "decision" => counts[0].1 += 1,
                "action_item" => counts[1].1 += 1,
                "risk" => counts[2].1 += 1,
                "open_question" => counts[3].1 += 1,
                _ => {}
            }
        }
    }
    counts.to_vec()
}

/// The evidence quote chips for the drawer: parse the provenance JSON
/// column into message-ts strings (the Thread Inspector jump targets).
pub fn evidence_chips(evidence_json: &str) -> Vec<String> {
    evidence_json
        .split(|c| c == '"' || c == '[' || c == ']' || c == ',' || c == ' ')
        .filter(|token| {
            token.contains('.')
                && token
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::intelligence::shared::knowledge_store::STATUS_RESOLVED;

    fn row(kind: &str, owner: Option<&str>, status: &str) -> KnowledgeRow {
        KnowledgeRow {
            id: 1,
            kind: kind.to_string(),
            statement: "Ship the ledger-sync v2.4 before the Q4 freeze".to_string(),
            confidence: 0.96,
            thread_ts: "1760438400.000100".to_string(),
            channel_id: "C01PGTHRD".to_string(),
            valid_from_ms: 1_761_000_000_000,
            valid_until_ms: None,
            superseded_by: None,
            status: status.to_string(),
            owner_user_id: owner.map(str::to_string),
        }
    }

    #[test]
    fn filters_apply_lifecycle_kind_and_assignment() {
        let rows = vec![
            row("decision", Some("U01ALEX01"), "open"),
            row("risk", Some("U04KENJI4"), STATUS_RESOLVED),
            row("open_question", None, "open"),
        ];
        // Default: open only, all kinds.
        let cards = build_cards(&rows, "U01ALEX01", &InboxFilter::default());
        assert_eq!(cards.len(), 2, "the resolved risk is hidden");
        assert_eq!(cards[0].kind_label, "Decision");
        assert_eq!(cards[0].confidence_label, "96%");

        // Kind filter.
        let mut filter = InboxFilter::default();
        filter.kinds = vec!["risk".to_string()];
        assert!(build_cards(&rows, "U01ALEX01", &filter).is_empty());

        // Include completed.
        let mut filter = InboxFilter::default();
        filter.include_completed = true;
        assert_eq!(build_cards(&rows, "U01ALEX01", &filter).len(), 3);

        // Assigned to me: only MY open items (ownerless never match).
        let mut filter = InboxFilter::default();
        filter.assigned_to_me = true;
        let cards = build_cards(&rows, "U01ALEX01", &filter);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].row.owner_user_id.as_deref(), Some("U01ALEX01"));
    }

    #[test]
    fn kind_counts_only_count_open_items() {
        let rows = vec![
            row("decision", None, "open"),
            row("decision", None, "open"),
            row("risk", None, "open"),
            row("open_question", None, STATUS_RESOLVED),
        ];
        let counts = kind_counts(&rows);
        assert_eq!(
            counts,
            vec![
                ("decision", 2),
                ("action_item", 0),
                ("risk", 1),
                ("open_question", 0)
            ]
        );
    }

    #[test]
    fn summaries_truncate_on_char_boundaries() {
        let long = "длинное предложение ".repeat(20);
        let label = truncate_summary(&long, 140);
        assert!(label.chars().count() <= 141);
        assert!(label.ends_with('…'));
        assert_eq!(truncate_summary("short", 140), "short");
    }

    #[test]
    fn evidence_chips_parse_the_json_column() {
        let chips = evidence_chips("[\"1760440500.000130\",\"1760441400.000140\"]");
        assert_eq!(
            chips,
            vec![
                "1760440500.000130".to_string(),
                "1760441400.000140".to_string()
            ]
        );
        assert!(evidence_chips("[]").is_empty());
    }

    #[test]
    fn kind_labels_cover_all_four() {
        assert_eq!(kind_label("decision"), "Decision");
        assert_eq!(kind_label("action_item"), "Action Item");
        assert_eq!(kind_label("risk"), "Risk");
        assert_eq!(kind_label("open_question"), "Open Question");
        assert_eq!(KIND_OPTIONS.len(), 4);
    }
}
