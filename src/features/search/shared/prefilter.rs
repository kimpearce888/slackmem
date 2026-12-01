//! Structured metadata pre-filter parser (PSD 6.2 shared layer, tasks.json
//! `P3-02`).
//!
//! Extracts structured constraints out of a raw query string before BM25
//! matching:
//!
//! * `#eng-platform` — channel filter (matched against `channels.name`),
//! * `@alex.rivera` — participant filter (resolved through the
//!   `chunk_messages` → `messages` → `users` mapping for exactness),
//! * `from:2025-10-01` / `to:2025-10-14` — UTC date bounds (a chunk
//!   matches when its ts window OVERLAPS the bound),
//! * everything else — free-text terms handed to FTS5 BM25.
//!
//! Multiple `#channel` / `@user` tokens accumulate into OR lists; date
//! bounds keep the tightest window. Unknown structured tokens (e.g.
//! `from:not-a-date`) fall through to the free text so BM25 still sees
//! them rather than silently dropping content.

/// Parsed structured pre-filters + the remaining free-text query.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Prefilter {
    /// Free-text terms for BM25 matching.
    pub text: Vec<String>,
    /// Channel names (without `#`) — OR list.
    pub channels: Vec<String>,
    /// Participant display names (without `@`) — OR list.
    pub users: Vec<String>,
    /// Inclusive lower bound (chunk `end_ts_ms >= from_ms`).
    pub from_ms: Option<i64>,
    /// Inclusive upper bound (chunk `start_ts_ms <= to_ms`; `to:YYYY-MM-DD`
    /// resolves to that day's last millisecond).
    pub to_ms: Option<i64>,
}

/// Parse a raw query into [`Prefilter`].
pub fn parse(raw: &str) -> Prefilter {
    let mut filter = Prefilter::default();
    for token in raw.split_whitespace() {
        if let Some(channel) = token.strip_prefix('#') {
            if !channel.is_empty() {
                filter.channels.push(channel.to_string());
                continue;
            }
        }
        if let Some(user) = token.strip_prefix('@') {
            if !user.is_empty() {
                filter.users.push(user.to_string());
                continue;
            }
        }
        if let Some(date) = token.strip_prefix("from:") {
            if let Some(ms) = parse_utc_date_ms(date) {
                // Tightest lower bound wins.
                filter.from_ms = Some(filter.from_ms.map_or(ms, |current| current.max(ms)));
                continue;
            }
        }
        if let Some(date) = token.strip_prefix("to:") {
            if let Some(ms) = parse_utc_date_ms(date) {
                // `to:YYYY-MM-DD` covers that whole day (end-of-day
                // inclusive); the tightest upper bound wins.
                let end_of_day = ms + 86_400_000 - 1;
                filter.to_ms =
                    Some(filter.to_ms.map_or(end_of_day, |current| current.min(end_of_day)));
                continue;
            }
        }
        filter.text.push(token.to_string());
    }
    filter
}

/// Build the FTS5 MATCH expression: each free-text term becomes a quoted
/// phrase token (embedded quotes doubled — no FTS5 syntax injection)
/// joined with OR. OR maximizes recall for conversational queries ("did
/// the rollout finish?" must find the rollout chunk); BM25 then ranks
/// documents matching MORE terms higher, so precision survives.
pub fn match_expression(terms: &[String]) -> String {
    terms
        .iter()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Parse `YYYY-MM-DD` → epoch milliseconds (UTC midnight) via Howard
/// Hinnant's `days_from_civil`. `None` on malformed input.
pub fn parse_utc_date_ms(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400_000)
}

/// Days in a month (leap-aware February).
fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 from a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_all_structured_token_kinds() {
        let filter = parse("#eng-platform @alex.rivera kubernetes rollout from:2025-10-01 to:2025-10-14");
        assert_eq!(filter.channels, vec!["eng-platform"]);
        assert_eq!(filter.users, vec!["alex.rivera"]);
        assert_eq!(filter.text, vec!["kubernetes", "rollout"]);
        assert_eq!(filter.from_ms, Some(1_759_276_800_000)); // 2025-10-01 UTC
        assert_eq!(filter.to_ms, Some(1_760_486_399_999)); // 2025-10-14 end-of-day
    }

    #[test]
    fn multiple_channels_and_users_accumulate_into_or_lists() {
        let filter = parse("#eng-platform #design-critique @alex.rivera @sarah.chen outage");
        assert_eq!(
            filter.channels,
            vec!["eng-platform", "design-critique"]
        );
        assert_eq!(filter.users, vec!["alex.rivera", "sarah.chen"]);
        assert_eq!(filter.text, vec!["outage"]);
    }

    #[test]
    fn malformed_structured_tokens_fall_through_to_text() {
        let filter = parse("# @ from:not-a-date plain");
        assert!(filter.channels.is_empty());
        assert!(filter.users.is_empty());
        assert!(filter.from_ms.is_none());
        assert_eq!(filter.text, vec!["#", "@", "from:not-a-date", "plain"]);
    }

    #[test]
    fn tightest_date_window_wins() {
        let filter = parse("from:2025-10-10 from:2025-10-01 to:2025-10-20 to:2025-10-14");
        assert_eq!(filter.from_ms, Some(1_760_054_400_000)); // 2025-10-10
        assert_eq!(filter.to_ms, Some(1_760_486_399_999)); // 2025-10-14 end-of-day
    }

    #[test]
    fn match_expression_quotes_every_term_with_or() {
        let expression = match_expression(&["kubernetes".to_string(), "roll-out\"x".to_string()]);
        assert_eq!(expression, "\"kubernetes\" OR \"roll-out\"\"x\"");
    }

    #[test]
    fn date_math_round_trips_through_the_chunker_calendar() {
        // 2025-10-14 UTC midnight == the same civil date the chunker's
        // date_from_ms renders for that day's chunk headers.
        let ms = parse_utc_date_ms("2025-10-14").expect("valid date");
        assert_eq!(ms, 1_760_400_000_000);
        assert!(parse_utc_date_ms("2025-13-01").is_none());
        assert!(parse_utc_date_ms("2025-02-30").is_none()); // day out of range guard
        assert!(parse_utc_date_ms("not-a-date").is_none());
    }
}
