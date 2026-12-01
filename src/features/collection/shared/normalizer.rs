//! Markup/mention/Block-Kit text normalizer (PSD 6.1 shared layer).
//!
//! Slack's rich markup is noise for chunking and search:
//!
//! * `<@U01ALEX01>` → `@alex.rivera` (user map from `users.list`;
//!   unknown ids degrade to `@<id>`),
//! * `<#C02INCID1|eng-platform>` → `#eng-platform` (channel map;
//!   unknown ids degrade to `#<id>`),
//! * `<!here>` / `<!channel>` → `@here` / `@channel`; subteams use their
//!   label (`<!subteam^S1|sre-oncall>` → `@sre-oncall`),
//! * `<http://url|label>` → `label (url)`; bare links keep the URL,
//! * Block Kit layouts contribute their `text` fields when the raw `text`
//!   is empty (fallback: sections without `text` degrade to empty strings,
//!   never panic).

use std::collections::HashMap;

use serde_json::Value;

/// Replace Slack markup with plain text using the workspace maps.
pub fn normalize_text(
    text: &str,
    users: &HashMap<String, String>,
    channels: &HashMap<String, String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        if bytes[cursor] == b'<' {
            if let Some((end, replacement)) = find_entity(text, cursor, users, channels) {
                out.push_str(&replacement);
                cursor = end + 1;
                continue;
            }
        }
        // Push the next full UTF-8 scalar (angle brackets are ASCII so byte
        // scanning is safe; other scalars pass through untouched).
        let mut end = cursor + 1;
        while end < bytes.len() && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
            end += 1;
        }
        out.push_str(&text[cursor..end]);
        cursor = end;
    }
    out
}

/// Parse the entity starting at `text[start] == '<'`; returns
/// `(closing_index, replacement)` when recognized.
fn find_entity(
    text: &str,
    start: usize,
    users: &HashMap<String, String>,
    channels: &HashMap<String, String>,
) -> Option<(usize, String)> {
    let rest = &text[start + 1..];
    let close = rest.find('>')?;
    let entity = &rest[..close];

    if let Some(user_id) = entity.strip_prefix('@') {
        let label = users
            .get(user_id)
            .map(|name| format!("@{name}"))
            .unwrap_or_else(|| format!("@{user_id}"));
        return Some((start + 1 + close, label));
    }
    if let Some(channel_entity) = entity.strip_prefix('#') {
        // `<#C…|name>` or bare `<#C…>`
        let (id, label) = match channel_entity.split_once('|') {
            Some((id, name)) => (id, name.to_string()),
            None => (channel_entity, channel_entity.to_string()),
        };
        let label = channels
            .get(id)
            .map(|name| format!("#{name}"))
            .unwrap_or_else(|| format!("#{label}"));
        return Some((start + 1 + close, label));
    }
    if let Some(bang) = entity.strip_prefix('!') {
        if bang == "here" || bang == "channel" {
            return Some((start + 1 + close, format!("@{bang}")));
        }
        if let Some((_, label)) = bang.strip_prefix("subteam^").map(|rest| rest.split_once('|').map(|(id, label)| (id, label)).unwrap_or((rest, rest))) {
            return Some((start + 1 + close, format!("@{label}")));
        }
        return Some((start + 1 + close, bang.to_string()));
    }
    if entity.starts_with("http://") || entity.starts_with("https://") {
        // `<url|label>` → `label (url)`; bare URL keeps itself.
        return Some((start + 1 + close, match entity.split_once('|') {
            Some((url, label)) => format!("{label} ({url})"),
            None => entity.to_string(),
        }));
    }
    None
}

/// Extract plain text from a Block Kit layout (`blocks` JSON). Returns
/// `None` for absent/empty layouts or blocks without text.
pub fn normalize_blocks(blocks_json: &str) -> Option<String> {
    let layout: Value = serde_json::from_str(blocks_json).ok()?;
    let blocks = layout.as_array()?;
    let mut parts = Vec::new();
    collect_block_text(&Value::Array(blocks.clone()), &mut parts);
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn collect_block_text(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_block_text(item, parts);
            }
        }
        Value::Object(map) => {
            // `{"type": "text"/"mrkdwn", "text": "…"}` and rich text leaves.
            let kind = map.get("type").and_then(Value::as_str);
            if matches!(kind, Some("text") | Some("mrkdwn") | Some("plain_text")) {
                if let Some(body) = map.get("text").and_then(Value::as_str) {
                    if !body.trim().is_empty() {
                        parts.push(body.trim().to_string());
                    }
                }
            }
            // Recurse into the structural containers AND the nested `text`
            // object (a section's `type` is "section", so the leaf check
            // above only fires on the inner text/mrkdwn/plain_text node).
            for key in ["blocks", "elements", "fields", "text"] {
                if let Some(nested) = map.get(key) {
                    collect_block_text(nested, parts);
                }
            }
        }
        _ => {}
    }
}

/// Message-level helper: normalize `text`, falling back to the Block Kit
/// layout when the raw text is empty.
pub fn normalize_message(
    raw_text: &str,
    blocks: Option<&str>,
    users: &HashMap<String, String>,
    channels: &HashMap<String, String>,
) -> String {
    if !raw_text.trim().is_empty() {
        normalize_text(raw_text, users, channels)
    } else if let Some(blocks) = blocks.and_then(normalize_blocks) {
        normalize_text(&blocks, users, channels)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maps() -> (
        HashMap<String, String>,
        HashMap<String, String>,
    ) {
        let mut users = HashMap::new();
        users.insert("U01ALEX01".to_string(), "alex.rivera".to_string());
        users.insert("U03DEVON3".to_string(), "devon.patel".to_string());
        let mut channels = HashMap::new();
        channels.insert("C02INCID1".to_string(), "incidents".to_string());
        (users, channels)
    }

    #[test]
    fn mentions_resolve_via_user_map() {
        let (users, channels) = maps();
        assert_eq!(
            normalize_text("<@U01ALEX01> owns the runbook", &users, &channels),
            "@alex.rivera owns the runbook"
        );
    }

    #[test]
    fn channel_mentions_use_the_label() {
        let (users, channels) = maps();
        assert_eq!(
            normalize_text("tail latency in <#C02INCID1|incidents> spiked", &users, &channels),
            "tail latency in #incidents spiked"
        );
    }

    #[test]
    fn unknown_ids_degrade_to_their_ids() {
        let (users, channels) = maps();
        assert_eq!(
            normalize_text("<@U999GHOST> in <#C999GONE>", &users, &channels),
            "@U999GHOST in #C999GONE"
        );
    }

    #[test]
    fn bang_entities_and_links_normalize() {
        let (users, channels) = maps();
        assert_eq!(normalize_text("<!here> paged", &users, &channels), "@here paged");
        assert_eq!(
            normalize_text("<!channel> rollout", &users, &channels),
            "@channel rollout"
        );
        assert_eq!(
            normalize_text("<!subteam^S1|sre-oncall> ack", &users, &channels),
            "@sre-oncall ack"
        );
        assert_eq!(
            normalize_text("see <https://wiki/V8|the memo>", &users, &channels),
            "see the memo (https://wiki/V8)"
        );
        assert_eq!(
            normalize_text("see <https://wiki/V8>", &users, &channels),
            "see https://wiki/V8"
        );
    }

    #[test]
    fn plain_text_passes_through_unharmed() {
        let (users, channels) = maps();
        let text = "Valkey 8 · p99 < 5ms — déjà vu ✅";
        assert_eq!(normalize_text(text, &users, &channels), text);
    }

    #[test]
    fn block_kit_layouts_yield_text_when_raw_text_empty() {
        let (users, channels) = maps();
        let blocks = r#"[{"type":"section","text":{"type":"mrkdwn","text":"Deploy <@U01ALEX01> at 14:00"}},{"type":"section","fields":[{"type":"plain_text","text":"Env: staging"}]}]"#;
        assert_eq!(
            normalize_message("", Some(blocks), &users, &channels),
            "Deploy @alex.rivera at 14:00\nEnv: staging"
        );
    }

    #[test]
    fn raw_text_wins_over_blocks() {
        let (users, channels) = maps();
        assert_eq!(
            normalize_message("plain", Some(r#"[{"type":"section","text":{"type":"mrkdwn","text":"blocks"}}]"#), &users, &channels),
            "plain"
        );
    }
}
