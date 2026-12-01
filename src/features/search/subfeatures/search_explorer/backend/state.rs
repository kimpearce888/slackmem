//! Filter-pill query state for the Search view (PSD 6.2, tasks.json
//! `P3-04`).
//!
//! The Search view renders one removable pill per structured token in the
//! query (`#channel`, `@user`, `from:`/`to:`). [`QueryState`] parses the
//! raw query (reusing the PSD 6.2 shared-layer prefilter), and
//! [`remove_token`] implements the pill's ✕ action: rewrite the query
//! without that token and re-run the search.

use crate::features::search::shared::prefilter::{self, Prefilter};

/// One pill descriptor derived from the raw query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pill {
    /// Exact token (the ✕ removal key), e.g. `#eng-platform`.
    pub token: String,
    /// Display label, e.g. `# eng-platform`.
    pub label: String,
}

/// Structured pills for one raw query, in appearance order.
pub fn pills_for(raw: &str) -> Vec<Pill> {
    let Prefilter {
        channels,
        users,
        from_ms: _,
        to_ms: _,
        text: _,
    } = prefilter::parse(raw);
    let mut pills = Vec::new();
    let mut push = |token: String, label: String| pills.push(Pill { token, label });
    for channel in channels {
        push(format!("#{channel}"), format!("# {channel}"));
    }
    for user in users {
        push(format!("@{user}"), format!("@ {user}"));
    }
    // Date bounds are visible as pills too — reconstruct the original
    // tokens by scanning (parse() consumed the date strings, so re-scan).
    for token in raw.split_whitespace() {
        if token.starts_with("from:") && prefilter::parse_utc_date_ms(&token[5..]).is_some() {
            push(token.to_string(), format!("from {}", &token[5..]));
        }
        if token.starts_with("to:") && prefilter::parse_utc_date_ms(&token[3..]).is_some() {
            push(token.to_string(), format!("to {}", &token[3..]));
        }
    }
    pills
}

/// Rewrite the raw query without one exact token (pill ✕ action).
pub fn remove_token(raw: &str, token: &str) -> String {
    raw.split_whitespace()
        .filter(|part| *part != token)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pills_reflect_every_structured_token_kind() {
        let pills = pills_for(
            "#eng-platform @alex.rivera kubernetes rollout from:2025-10-01 to:2025-10-14",
        );
        let tokens: Vec<&str> = pills.iter().map(|pill| pill.token.as_str()).collect();
        assert_eq!(
            tokens,
            vec!["#eng-platform", "@alex.rivera", "from:2025-10-01", "to:2025-10-14"]
        );
        assert_eq!(pills[0].label, "# eng-platform");
        assert_eq!(pills[3].label, "to 2025-10-14");
    }

    #[test]
    fn malformed_structured_tokens_never_become_pills() {
        let pills = pills_for("# @ from:not-a-date plain text");
        assert!(pills.is_empty(), "bare #/@ and bad dates are plain text");
    }

    #[test]
    fn remove_token_rewrites_the_query_exactly() {
        let raw = "#eng-platform @alex.rivera kubernetes rollout";
        assert_eq!(remove_token(raw, "#eng-platform"), "@alex.rivera kubernetes rollout");
        assert_eq!(remove_token(raw, "@alex.rivera"), "#eng-platform kubernetes rollout");
        // Unknown tokens leave the query untouched.
        assert_eq!(remove_token(raw, "#design-critique"), raw);
    }
}
