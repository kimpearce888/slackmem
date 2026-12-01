//! Pure backend logic of the `qa.ask_view` subfeature (PSD 6.2,
//! tasks.json `P4-03`) — headless-testable; the GTK frontend stays thin.

/// One scope-filter chip in the Ask View chip row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeChip {
    /// Exact scope token appended to the query (e.g. `#eng-platform`).
    /// The `All` chip carries an empty token (clears every scope).
    pub token: String,
    /// Display label (e.g. `# eng-platform` / `All`).
    pub label: String,
    /// Whether the chip is active for the current query.
    pub active: bool,
}

/// The scope chip row for one raw query: an `All` chip (active when no
/// `#` scope is present) plus one chip per `#channel` token in the query.
pub fn scope_chips_for(raw: &str) -> Vec<ScopeChip> {
    let scopes: Vec<String> = raw
        .split_whitespace()
        .filter(|part| part.starts_with('#') && part.len() > 1)
        .map(str::to_string)
        .collect();
    let mut chips = vec![ScopeChip {
        token: String::new(),
        label: "All".to_string(),
        active: scopes.is_empty(),
    }];
    for scope in scopes {
        chips.push(ScopeChip {
            label: format!("# {}", &scope[1..]),
            token: scope,
            active: true,
        });
    }
    chips
}

/// Apply a scope chip click: `All` clears every scope token; a scope
/// chip toggles its own token (active → removed, inactive → appended).
pub fn apply_scope_chip(raw: &str, token: &str) -> String {
    if token.is_empty() {
        return raw
            .split_whitespace()
            .filter(|part| !part.starts_with('#'))
            .collect::<Vec<_>>()
            .join(" ");
    }
    let parts: Vec<String> = raw
        .split_whitespace()
        .filter(|part| *part != token)
        .map(str::to_string)
        .collect();
    if parts.iter().any(|part| part == token) {
        return parts.join(" ");
    }
    let was_active = raw.split_whitespace().any(|part| part == token);
    if was_active {
        parts.join(" ")
    } else {
        let mut parts = parts;
        parts.push(token.to_string());
        parts.join(" ")
    }
}

/// Mode selector rows: (display label, mode value).
pub fn mode_options() -> [(&'static str, &'static str); 4] {
    [
        ("Ask", "ask"),
        ("Decisions", "decisions"),
        ("Timeline", "timeline"),
        ("Summary", "summary"),
    ]
}

/// XML-escape a fragment for Pango markup.
fn escape_markup(fragment: &str) -> String {
    fragment
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Render one streamed Markdown line into Pango markup (PSD 6.2
/// streaming Markdown response rendering). Supported subset: ATX
/// headers (`#`/`##`/`###`), `**bold**`, back-tick code spans, and
/// `-`/`*` bullets → `•`. Everything else passes through escaped.
fn render_line(line: &str) -> String {
    let mut working = escape_markup(line);
    // Code spans first (their content must not be bolded).
    let mut rendered = String::with_capacity(working.len());
    while let Some(start) = working.find('`') {
        rendered.push_str(&working[..start]);
        let rest = &working[start + 1..];
        match rest.find('`') {
            Some(end) => {
                rendered.push_str(&format!("<tt>{}</tt>", &rest[..end]));
                working = rest[end + 1..].to_string();
            }
            None => {
                rendered.push('`');
                working = rest.to_string();
            }
        }
    }
    rendered.push_str(&working);

    // Inline bold: **text** → <b>text</b> (pairs; a stray unmatched `**`
    // simply bolds the remainder — Markdown-adjacent, deterministic).
    {
        let mut bolded = String::with_capacity(rendered.len());
        let mut parts = rendered.split("**");
        if let Some(first) = parts.next() {
            bolded.push_str(first);
        }
        let mut inside = false;
        for part in parts {
            if inside {
                bolded.push_str(&part);
            } else {
                bolded.push_str("<b>");
                bolded.push_str(&part);
                bolded.push_str("</b>");
            }
            inside = !inside;
        }
        rendered = bolded;
    }

    let trimmed = line.trim_start();
    if trimmed.starts_with("### ") {
        let body = rendered.trim_start_matches('#').trim_start();
        return format!("<b>{body}</b>");
    }
    if trimmed.starts_with("## ") {
        let body = rendered.trim_start_matches('#').trim_start();
        return format!("<b><big>{body}</big></b>");
    }
    if trimmed.starts_with("# ") {
        let body = rendered.trim_start_matches('#').trim_start();
        return format!("<b><big>{body}</big></b>");
    }
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        let indent_len = line.len() - trimmed.len();
        let indent = &line[..indent_len];
        let body = rendered.trim_start();
        // Strip the bullet marker from the rendered body (it may carry
        // markup now — cut the first marker chars conservatively).
        let body = body
            .trim_start_matches(['-', '*', ' '])
            .trim_start();
        return format!("{indent}• {body}");
    }
    rendered
}

/// Render streamed Markdown into Pango markup, line by line, preserving
/// paragraph structure.
pub fn markdown_to_pango(markdown: &str) -> String {
    markdown
        .lines()
        .map(render_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Extract the valid `[Mx]` citations from one answer, in order of first
/// appearance, deduplicated (the Ask View builds one pill per tag).
pub fn extract_citations(answer: &str, max_tag: usize) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut tags = Vec::new();
    let bytes = answer.as_bytes();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'[' {
            let rest = &answer[cursor..];
            if let Some(end) = rest.find(']') {
                let candidate = &rest[..=end];
                if candidate.len() <= 16 {
                    if let Some(number) = parse_tag(candidate) {
                        if number >= 1 && number <= max_tag && seen.insert(number) {
                            tags.push(candidate.to_string());
                        }
                        cursor += candidate.len();
                        continue;
                    }
                }
                cursor += candidate.len();
                continue;
            }
            break;
        }
        cursor += 1;
    }
    tags
}

/// `Some(number)` if `candidate` is exactly `[M<digits>]` (mirrors the
/// qa shared verifier's acceptance rule).
fn parse_tag(candidate: &str) -> Option<usize> {
    let inner = candidate.strip_prefix("[M")?;
    let digits_end = inner
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_digit())
        .map(|(index, _)| index)
        .unwrap_or(inner.len());
    if digits_end == 0 {
        return None;
    }
    let closing = &inner[digits_end..];
    if !closing.starts_with(']') {
        return None;
    }
    inner[..digits_end].parse().ok()
}

/// Truncate a citation pill label: `@author: text` capped at ~72 chars.
pub fn pill_label(author: &str, text: &str) -> String {
    let mut label = format!("@{author}: {text}");
    if label.len() > 72 {
        let mut end = 72;
        while end > 0 && !label.is_char_boundary(end) {
            end -= 1;
        }
        label.truncate(end);
        label.push('…');
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_chips_track_all_and_channels() {
        let chips = scope_chips_for("#eng-platform kubernetes rollout");
        assert_eq!(chips.len(), 2);
        assert!(!chips[0].active, "All is inactive while a scope is present");
        assert_eq!(chips[1].token, "#eng-platform");
        assert!(chips[1].active);
        let chips = scope_chips_for("kubernetes rollout");
        assert_eq!(chips.len(), 1);
        assert!(chips[0].active, "All active without scopes");
    }

    #[test]
    fn applying_the_all_chip_clears_every_scope() {
        let raw = "#eng-platform #design-critique kubernetes";
        assert_eq!(apply_scope_chip(raw, ""), "kubernetes");
    }

    #[test]
    fn toggling_a_scope_chip_adds_and_removes_its_token() {
        let raw = "#eng-platform kubernetes";
        assert_eq!(apply_scope_chip(raw, "#eng-platform"), "kubernetes");
        assert_eq!(
            apply_scope_chip("kubernetes", "#design-critique"),
            "kubernetes #design-critique"
        );
    }

    #[test]
    fn markdown_headers_bold_code_and_bullets_render() {
        let markdown = "## Rollout summary\nPer [M1] the **deploy** succeeded:\n- `bridge` ok\n- postmortem filed";
        let rendered = markdown_to_pango(markdown);
        assert!(rendered.contains("<b><big>Rollout summary</big></b>"));
        assert!(rendered.contains("<b>deploy</b>"));
        assert!(rendered.contains("<tt>bridge</tt>"));
        assert!(rendered.contains("• postmortem filed"));
        assert!(rendered.contains("• `bridge` ok") || rendered.contains("• <tt>bridge</tt> ok"));
        assert!(!rendered.contains("## "));
        assert!(!rendered.contains("**"));
    }

    #[test]
    fn markdown_escapes_xml_specials() {
        let rendered = markdown_to_pango("bugs <script> & kubernetes");
        assert!(rendered.contains("&lt;script&gt; &amp;"));
    }

    #[test]
    fn citations_extract_in_order_deduplicated() {
        let answer = "Per [M2] then [M1] again [M2] plus [M99] beyond [M0].";
        assert_eq!(
            extract_citations(answer, 3),
            vec!["[M2]".to_string(), "[M1]".to_string()]
        );
    }

    #[test]
    fn pill_labels_truncate_on_char_boundaries() {
        let long = "длинный текст ".repeat(20);
        let label = pill_label("alex.rivera", &long);
        assert!(label.chars().count() <= 75);
        assert!(label.ends_with('…'));
        assert_eq!(pill_label("alex.rivera", "short"), "@alex.rivera: short");
    }

    #[test]
    fn mode_options_cover_all_four_modes() {
        let options = mode_options();
        assert_eq!(options.len(), 4);
        assert_eq!(options[0], ("Ask", "ask"));
        assert_eq!(options[3], ("Summary", "summary"));
    }
}
