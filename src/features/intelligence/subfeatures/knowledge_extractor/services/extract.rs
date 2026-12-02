//! Extraction response parsing + validation (PSD 7, tasks.json
//! `P5-02`).
//!
//! Turns the raw model text into validated [`ExtractedItem`]s:
//! * tolerant JSON extraction (code fences, prose around the object —
//!   self-contained; the providers' fallback engine is cross-feature),
//! * the PSD 7 confidence floor — items below
//!   [`CONFIDENCE_FLOOR`](0.75) are DROPPED,
//! * the STRICT provenance check — every `evidence_message_ts` must
//!   exist in the thread's message-id set (from `chunk_messages`); one
//!   unknown id rejects the whole item (not a silent filter),
//! * kind enforcement: `decision` | `action_item` | `risk` |
//!   `open_question`.

use serde_json::Value;

/// PSD 7: extraction results below this confidence are dropped.
pub const CONFIDENCE_FLOOR: f64 = 0.75;

/// The four knowledge kinds.
pub const KINDS: [&str; 4] = ["decision", "action_item", "risk", "open_question"];

/// One validated extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedItem {
    pub kind: String,
    pub summary: String,
    /// Slack message ts the model cited as evidence (validated).
    pub evidence_message_ts: Vec<String>,
    pub confidence: f64,
    pub quote_snippet: String,
    /// Assignee Slack user id (nullable; drives the Inbox
    /// "Assigned to Me" filter).
    pub owner_user_id: Option<String>,
}

/// Why one raw item was rejected ( surfaced for diagnostics/tests).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Rejection {
    #[error("unknown kind {0:?}")]
    UnknownKind(String),
    #[error("confidence {0} below the {1} floor")]
    LowConfidence(f64, f64),
    #[error("provenance: unknown evidence ids {0:?}")]
    UnknownEvidence(Vec<String>),
    #[error("empty summary")]
    EmptySummary,
    #[error("malformed item: {0}")]
    Malformed(String),
}

/// Extract the first balanced JSON object/array from noisy model text
/// (skips ``` fences and prose; tracks string state + escapes).
pub fn extract_json_payload(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut start: Option<usize> = None;
    let mut open_stack: Vec<u8> = Vec::new();
    for (index, byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match *byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                if depth == 0 {
                    start = Some(index);
                }
                depth += 1;
                open_stack.push(*byte);
            }
            b'}' | b']' => {
                if depth == 0 {
                    continue;
                }
                depth -= 1;
                open_stack.pop();
                if depth == 0 {
                    let start = start?;
                    return Some(&text[start..=index]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse + validate the raw model output against the thread's valid
/// message ids. Returns the accepted items (in model order) and every
/// rejection (strict provenance: unknown ids reject the whole item).
pub fn validate_extraction(
    raw: &str,
    valid_message_ids: &std::collections::HashSet<String>,
) -> (Vec<ExtractedItem>, Vec<Rejection>) {
    let Some(payload) = extract_json_payload(raw) else {
        return (
            Vec::new(),
            vec![Rejection::Malformed("no JSON payload found".to_string())],
        );
    };
    let parsed: Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(err) => {
            return (
                Vec::new(),
                vec![Rejection::Malformed(format!("invalid JSON: {err}"))],
            )
        }
    };
    // Accept either a bare array or an `items`-keyed object (the fixture
    // and the prompt schema use `items`).
    let items = match &parsed {
        Value::Array(items) => items.clone(),
        Value::Object(object) => object
            .get("items")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    for item in items {
        let kind = item
            .get("item_type")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let summary = item
            .get("summary")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let confidence = item
            .get("confidence")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        let evidence: Vec<String> = item
            .get("evidence_message_ts")
            .and_then(|value| value.as_array())
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let quote = item
            .get("quote_snippet")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();

        if !KINDS.contains(&kind.as_str()) {
            rejected.push(Rejection::UnknownKind(kind));
            continue;
        }
        if summary.is_empty() {
            rejected.push(Rejection::EmptySummary);
            continue;
        }
        if confidence < CONFIDENCE_FLOOR {
            rejected.push(Rejection::LowConfidence(confidence, CONFIDENCE_FLOOR));
            continue;
        }
        let unknown: Vec<String> = evidence
            .iter()
            .filter(|id| !valid_message_ids.contains(*id))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            // STRICT: one unknown id rejects the item whole.
            rejected.push(Rejection::UnknownEvidence(unknown));
            continue;
        }
        let owner = item
            .get("owner_user_id")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        accepted.push(ExtractedItem {
            kind,
            summary,
            evidence_message_ts: evidence,
            confidence,
            quote_snippet: quote,
            owner_user_id: owner,
        });
    }
    (accepted, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn ids(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    #[test]
    fn payload_extraction_skips_fences_and_prose() {
        let fenced = "Here you go:\n```json\n{\"items\":[]}\n```";
        assert_eq!(extract_json_payload(fenced), Some("{\"items\":[]}"));
        let nested = "prefix [1, {\"a\": \"b]c\"}] suffix";
        assert_eq!(extract_json_payload(nested), Some("[1, {\"a\": \"b]c\"}]"));
        assert_eq!(extract_json_payload("no json here"), None);
    }

    #[test]
    fn fixture_validates_with_the_below_floor_item_dropped() {
        // The repo fixture (PSD gate): 4 items ≥ floor + 1 risk at 0.48.
        let fixture = include_str!("../../../../../../fixtures/llm_servers/structured_extraction_response.json");
        let valid = ids(&[
            "1760439000.000110",
            "1760439600.000120",
            "1760440500.000130",
            "1760441400.000140",
            "1760442300.000150",
        ]);
        let (accepted, rejected) = validate_extraction(fixture, &valid);
        assert_eq!(accepted.len(), 4, "the 0.48 risk is dropped");
        assert_eq!(
            accepted
                .iter()
                .map(|item| item.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["decision", "action_item", "risk", "open_question"]
        );
        assert!(accepted.iter().all(|item| item.confidence >= CONFIDENCE_FLOOR));
        assert_eq!(rejected.len(), 1);
        assert!(matches!(
            &rejected[0],
            Rejection::LowConfidence(0.48, 0.75)
        ));
    }

    #[test]
    fn strict_provenance_rejects_items_with_unknown_evidence() {
        let raw = r#"{"items":[
            {"item_type":"decision","summary":"ship it","confidence":0.9,
             "evidence_message_ts":["1760440500.000130"]},
            {"item_type":"risk","summary":"hallucinated","confidence":0.9,
             "evidence_message_ts":["1760440500.000130","9999999999.999999"]}
        ]}"#;
        let valid = ids(&["1760440500.000130"]);
        let (accepted, rejected) = validate_extraction(raw, &valid);
        assert_eq!(accepted.len(), 1, "the fully-provenanced item survives");
        assert_eq!(accepted[0].kind, "decision");
        assert_eq!(rejected.len(), 1);
        assert_eq!(
            rejected[0],
            Rejection::UnknownEvidence(vec!["9999999999.999999".to_string()])
        );
    }

    #[test]
    fn unknown_kinds_and_empty_summaries_reject() {
        let raw = r#"{"items":[
            {"item_type":"joke","summary":"ha","confidence":0.9,
             "evidence_message_ts":[]},
            {"item_type":"risk","summary":"  ","confidence":0.9,
             "evidence_message_ts":[]},
            {"item_type":"risk","summary":"ok","confidence":0.9,
             "evidence_message_ts":[]}
        ]}"#;
        let (accepted, rejected) = validate_extraction(raw, &HashSet::new());
        assert_eq!(accepted.len(), 1);
        assert_eq!(rejected.len(), 2);
        assert!(matches!(rejected[0], Rejection::UnknownKind(ref kind) if kind == "joke"));
        assert!(matches!(rejected[1], Rejection::EmptySummary));
    }

    #[test]
    fn garbage_payload_reports_malformed() {
        let (accepted, rejected) = validate_extraction("totally not json", &HashSet::new());
        assert!(accepted.is_empty());
        assert_eq!(rejected.len(), 1);
        assert!(matches!(rejected[0], Rejection::Malformed(_)));
    }
}
