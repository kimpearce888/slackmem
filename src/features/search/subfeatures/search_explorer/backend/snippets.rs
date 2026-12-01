//! Snippet extraction + term highlighting (PSD 6.2, tasks.json `P3-04`).
//!
//! Pure text logic backing the Search view's result rows: window the
//! chunk body around the first query-term hit, XML-escape it, and wrap
//! every term occurrence in `<b>` Pango markup so the view can render
//! highlights with `set_use_markup(true)`.

/// XML-escape a fragment for Pango markup (also used for headers).
pub fn escape_markup(fragment: &str) -> String {
    fragment
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Case-insensitive byte position of the first term occurrence.
fn first_match(haystack: &str, terms: &[String]) -> Option<usize> {
    let lower = haystack.to_lowercase();
    terms
        .iter()
        .filter(|term| !term.is_empty())
        .filter_map(|term| lower.find(&term.to_lowercase()))
        .min()
}

/// Wrap every term occurrence inside `text` (already a window) in `<b>`
/// markup, preserving order. Case-insensitive; terms never nest or span
/// each other's tags.
fn highlight(text: &str, terms: &[String]) -> String {
    let lower = text.to_lowercase();
    let needles: Vec<String> = terms
        .iter()
        .filter(|term| !term.is_empty())
        .map(|term| term.to_lowercase())
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while cursor < text.len() {
        // Earliest term match at or after the cursor.
        let next = needles
            .iter()
            .filter_map(|needle| lower[cursor..].find(needle).map(|pos| (cursor + pos, needle)))
            .min_by_key(|(pos, _)| *pos);
        let Some((pos, needle)) = next else {
            out.push_str(&escape_markup(&text[cursor..]));
            break;
        };
        // Match boundaries must respect char boundaries.
        if !text.is_char_boundary(pos) {
            out.push_str(&escape_markup(&text[cursor..pos + 1]));
            cursor = pos + 1;
            continue;
        }
        let end = pos + needle.len();
        if !text.is_char_boundary(end) {
            out.push_str(&escape_markup(&text[cursor..end]));
            cursor = end;
            continue;
        }
        out.push_str(&escape_markup(&text[cursor..pos]));
        out.push_str("<b>");
        out.push_str(&escape_markup(&text[pos..end]));
        out.push_str("</b>");
        cursor = end;
    }
    out
}

/// Build the Pango-markup snippet for one result row: an ellipsized
/// window around the first term hit with `<b>` highlights.
pub fn highlight_snippet(body: &str, terms: &[String], window: usize) -> String {
    let window = window.max(24);
    let Some(pos) = first_match(body, terms) else {
        // No term match: head of the body, still escaped + highlighted.
        let end = body
            .char_indices()
            .map(|(index, _)| index)
            .take_while(|index| *index <= window)
            .count();
        return highlight(&body[..end], &[]);
    };
    // Center the window on the match, respecting char boundaries.
    let start = body[..pos]
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= pos.saturating_sub(window / 2))
        .last()
        .unwrap_or(0);
    let end = body
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= (start + window).min(body.len()))
        .last()
        .unwrap_or(body.len());
    let mut snippet = String::new();
    if start > 0 {
        snippet.push('…');
    }
    snippet.push_str(&highlight(&body[start..end], terms));
    if end < body.len() {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_every_term_occurrence_with_markup() {
        let snippet = highlight_snippet(
            "kubernetes rollout postmortem details about the kubernetes bridge",
            &["kubernetes".to_string()],
            200,
        );
        assert!(snippet.contains("<b>kubernetes</b> rollout"));
        assert_eq!(snippet.matches("<b>kubernetes</b>").count(), 2);
        assert!(!snippet.contains('&'), "escaped output, no raw ampersands");
    }

    #[test]
    fn windows_around_the_first_hit_with_ellipses() {
        let body = format!("{} needle {}", "x".repeat(300), "tail".repeat(50));
        let snippet = highlight_snippet(&body, &["needle".to_string()], 80);
        assert!(snippet.starts_with('…'), "long prefix elided");
        assert!(snippet.ends_with('…'), "long suffix elided");
        assert!(snippet.contains("<b>needle</b>"));
        assert!(snippet.len() < 200, "windowed, not the whole 1200-char body");
    }

    #[test]
    fn xml_specials_are_escaped_and_never_break_markup() {
        let snippet = highlight_snippet(
            "bugs <script> & kubernetes quotes \" here",
            &["kubernetes".to_string()],
            200,
        );
        assert!(snippet.contains("&lt;script&gt; &amp;"));
        assert!(snippet.contains("<b>kubernetes</b>"));
    }

    #[test]
    fn no_match_falls_back_to_the_escaped_head() {
        let body = "design critique for onboarding flow & friends";
        let snippet = highlight_snippet(body, &["kubernetes".to_string()], 200);
        assert_eq!(snippet, "design critique for onboarding flow &amp; friends");
    }

    #[test]
    fn matching_is_case_insensitive() {
        let snippet = highlight_snippet("Kubernetes Rollout", &["kubernetes".to_string()], 200);
        assert!(snippet.contains("<b>Kubernetes</b>"));
    }
}
