//! Thread-Atomic Chunker engine (PSD 6.2 shared layer, tasks.json
//! `P3-01`).
//!
//! Pure functions — no database, no I/O — turning ordered channel messages
//! into searchable chunks:
//!
//! * **Threaded messages** (`thread_ts` pointing at a root): one atomic
//!   chunk up to 1,800 tokens; mega-threads split into 1,550-token windows
//!   with **250-token overlap**, and the **parent message is pinned at the
//!   top of every sub-chunk** (PSD 6.2).
//! * **Non-threaded channel messages**: partitioned at **15-minute silence
//!   gaps** (900,000 ms) and capped at **1,500 tokens** per chunk.
//! * **Standardized header** on every chunk:
//!   `Channel: #<name> | Date: YYYY-MM-DD | Participants: @u1, @u2`
//!   (participants = sorted unique display names of the chunk's messages).
//! * **SHA-256 `content_hash`** over `header + "\n" + body` — identical
//!   content produces an identical hash, enabling dedup downstream.
//!
//! Token budgeting uses the deterministic `chars/4` heuristic (a stable,
//! allocation-free approximation for English/Latin text; Slack payloads
//! are overwhelmingly ASCII — documented in PROGRESS). Message ts values
//! ride the pipeline end-to-end so every chunk carries the exact
//! `message_ts` list needed for edit/delete invalidation.

use sha2::{Digest, Sha256};

/// PSD 6.2 budget: a thread chunk may hold up to 1,800 tokens.
pub const THREAD_CHUNK_MAX_TOKENS: u64 = 1800;
/// Mega-thread sub-chunk window size (PSD 6.2).
pub const THREAD_WINDOW_TOKENS: u64 = 1550;
/// Mega-thread overlap between consecutive windows (PSD 6.2).
pub const THREAD_OVERLAP_TOKENS: u64 = 250;
/// PSD 6.2 budget: a channel (non-threaded) chunk holds up to 1,500 tokens.
pub const CHANNEL_CHUNK_MAX_TOKENS: u64 = 1500;
/// PSD 6.2: 15-minute silence gap partitions channel messages (ms).
pub const SILENCE_GAP_MS: i64 = 900_000;

/// One Slack message as the chunker sees it (denormalized: usernames and
/// channel names resolved by the caller's SQL read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    /// Slack ts (`"1760440500.000200"`) — the message's natural id.
    pub ts: String,
    /// Channel id the message lives in.
    pub channel_id: String,
    /// Resolved channel display name (`eng-platform`).
    pub channel_name: String,
    /// Sender id; empty for some system payloads.
    pub user_id: String,
    /// Resolved display name (`alex.rivera`); falls back to the id.
    pub username: String,
    /// Message text (normalized at this point by the collection layer).
    pub text: String,
    /// Thread root ts when this message belongs to a thread.
    pub thread_ts: Option<String>,
}

/// Chunk kind (PSD 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkKind {
    /// One atomic thread (or a mega-thread window series).
    Thread,
    /// A silence-window slice of non-threaded channel traffic.
    Channel,
}

/// One produced chunk, ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub channel_id: String,
    pub channel_name: String,
    pub kind: ChunkKind,
    /// Thread root ts (`None` for channel chunks).
    pub thread_ts: Option<String>,
    /// Standardized metadata header (PSD 6.2).
    pub header: String,
    /// Chunk body (message lines; parent pinned for mega-thread windows).
    pub body: String,
    pub start_ts_ms: i64,
    pub end_ts_ms: i64,
    /// SHA-256 over `header + "\n" + body` (hex).
    pub content_hash: String,
    /// Every message ts that feeds this chunk (invalidation mapping).
    pub message_ts: Vec<String>,
}

/// Deterministic token estimate: `ceil(chars / 4)`.
pub fn token_estimate(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    chars.div_ceil(4)
}

/// Slack ts (`"1760440500.000200"`) → epoch milliseconds (fraction read as
/// milliseconds — uniform precision keeps ordering intact).
pub fn ts_to_ms(ts: &str) -> i64 {
    let (secs, millis) = ts.split_once('.').unwrap_or((ts, "0"));
    let secs: i64 = secs.parse().unwrap_or(0);
    let millis: i64 = millis.parse().unwrap_or(0);
    secs * 1000 + millis
}

/// UTC `YYYY-MM-DD` for a chunk header from epoch milliseconds
/// (Howard Hinnant's civil-date algorithm — no external time crate).
pub fn date_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `HH:MM` stamp for one message line (UTC).
fn time_from_ms(ms: i64) -> String {
    let millis_of_day = ms.rem_euclid(86_400_000);
    let minutes = millis_of_day / 60_000;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// One body line: `[HH:MM] @user: text`.
fn message_line(row: &MessageRow, ms: i64) -> String {
    let username = if row.username.is_empty() {
        &row.user_id
    } else {
        &row.username
    };
    format!("[{}] @{}: {}", time_from_ms(ms), username, row.text)
}

/// Build the standardized header (PSD 6.2).
fn build_header(channel_name: &str, start_ms: i64, rows: &[&MessageRow], row_ms: &[i64]) -> String {
    let mut participants: Vec<&str> = rows
        .iter()
        .zip(row_ms)
        .filter(|(row, _)| !row.username.is_empty() || !row.user_id.is_empty())
        .map(|(row, _)| {
            if row.username.is_empty() {
                row.user_id.as_str()
            } else {
                row.username.as_str()
            }
        })
        .collect();
    participants.sort_unstable();
    participants.dedup();
    let list = if participants.is_empty() {
        "@system".to_string()
    } else {
        participants
            .iter()
            .map(|name| format!("@{name}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Channel: #{} | Date: {} | Participants: {}",
        channel_name,
        date_from_ms(*row_ms.first().unwrap_or(&start_ms)),
        list
    )
}

/// SHA-256 hex over `header + "\n" + body`.
pub fn content_hash(header: &str, body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(header.as_bytes());
    hasher.update(b"\n");
    hasher.update(body.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Split `lines` (each `(line, ts, ms)`) into runs of at most `max_tokens`,
/// preserving order. Every run is non-empty unless `lines` is empty.
fn bounded_runs(
    lines: &[(String, String, i64)],
    max_tokens: u64,
) -> Vec<Vec<(String, String, i64)>> {
    let mut runs: Vec<Vec<(String, String, i64)>> = Vec::new();
    let mut current: Vec<(String, String, i64)> = Vec::new();
    let mut current_tokens = 0u64;
    for line in lines {
        let tokens = token_estimate(&line.0);
        if !current.is_empty() && current_tokens + tokens > max_tokens {
            runs.push(std::mem::take(&mut current));
            current_tokens = 0;
        }
        current_tokens += tokens;
        current.push(line.clone());
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

/// Chunk one thread: root + replies (already ordered by ts). Returns the
/// single atomic chunk, or the mega-thread window series with the parent
/// pinned at the top of every sub-chunk (PSD 6.2).
fn chunk_thread(root: &MessageRow, replies: &[MessageRow], channel_id: &str) -> Vec<Chunk> {
    let mut all: Vec<MessageRow> = Vec::with_capacity(replies.len() + 1);
    all.push(root.clone());
    all.extend(replies.iter().cloned());
    let all_ms: Vec<i64> = all.iter().map(|row| ts_to_ms(&row.ts)).collect();

    let header = build_header(&root.channel_name, all_ms[0], &all.iter().collect::<Vec<_>>(), &all_ms);
    let lines: Vec<(String, String, i64)> = all
        .iter()
        .zip(&all_ms)
        .map(|(row, ms)| (message_line(row, *ms), row.ts.clone(), *ms))
        .collect();
    let thread_ts = root.ts.clone();

    let total_tokens: u64 = lines.iter().map(|(line, _, _)| token_estimate(line)).sum();
    let windows: Vec<Vec<(String, String, i64)>> = if total_tokens <= THREAD_CHUNK_MAX_TOKENS {
        vec![lines]
    } else {
        // Mega-thread: 1,550-token windows with 250-token overlap. The
        // parent line rides on top of every window and does not consume
        // the window budget.
        let parent_line = (message_line(root, all_ms[0]), root.ts.clone(), all_ms[0]);
        let mut windows = Vec::new();
        let mut index = 0usize;
        while index < lines.len() {
            let mut window: Vec<(String, String, i64)> = Vec::new();
            let mut tokens = 0u64;
            let mut cursor = index;
            while cursor < lines.len() {
                let line_tokens = token_estimate(&lines[cursor].0);
                if !window.is_empty() && tokens + line_tokens > THREAD_WINDOW_TOKENS {
                    break;
                }
                tokens += line_tokens;
                window.push(lines[cursor].clone());
                cursor += 1;
            }
            if window.is_empty() {
                break;
            }
            windows.push(window);
            if cursor >= lines.len() {
                break;
            }
            // Back up ~250 tokens for the overlap (at least one message),
            // reading the pushed window (the local was moved).
            let pushed = windows.last().expect("just pushed");
            let mut back = 0usize;
            let mut overlap_tokens = 0u64;
            while cursor > index + 1 && back < pushed.len() {
                let candidate = &pushed[pushed.len() - 1 - back];
                if overlap_tokens + token_estimate(&candidate.0) > THREAD_OVERLAP_TOKENS
                    && back > 0
                {
                    break;
                }
                overlap_tokens += token_estimate(&candidate.0);
                back += 1;
                if overlap_tokens >= THREAD_OVERLAP_TOKENS {
                    break;
                }
            }
            index = cursor - back.min(cursor - index - 1);
        }
        // Pin the parent line at the top of every window.
        windows
            .into_iter()
            .map(|window| {
                let mut pinned = vec![parent_line.clone()];
                pinned.extend(window);
                pinned
            })
            .collect()
    };

    windows
        .into_iter()
        .map(|window| {
            let start = window.first().map(|(_, _, ms)| *ms).unwrap_or(0);
            let end = window.last().map(|(_, _, ms)| *ms).unwrap_or(0);
            let body = window
                .iter()
                .map(|(line, _, _)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let hash = content_hash(&header, &body);
            Chunk {
                channel_id: channel_id.to_string(),
                channel_name: root.channel_name.clone(),
                kind: ChunkKind::Thread,
                thread_ts: Some(thread_ts.clone()),
                header: header.clone(),
                body,
                start_ts_ms: start,
                end_ts_ms: end,
                content_hash: hash,
                message_ts: window.iter().map(|(_, ts, _)| ts.clone()).collect(),
            }
        })
        .collect()
}

/// Chunk a full channel's messages (PSD 6.2): threads atomically, channel
/// traffic by 15-minute silence windows capped at 1,500 tokens.
pub fn chunk_channel(messages: &[MessageRow], channel_id: &str) -> Vec<Chunk> {
    if messages.is_empty() {
        return Vec::new();
    }

    // Threads: a message whose thread_ts equals its own ts is a thread
    // ROOT (Slack convention); every other threaded message is a reply
    // grouped under its root ts.
    let mut roots: Vec<String> = Vec::new();
    let mut replies_by_root: std::collections::HashMap<String, Vec<MessageRow>> =
        std::collections::HashMap::new();
    for row in messages {
        if let Some(thread_ts) = &row.thread_ts {
            if thread_ts != &row.ts {
                replies_by_root
                    .entry(thread_ts.clone())
                    .or_default()
                    .push(row.clone());
            } else {
                roots.push(row.ts.clone());
            }
        }
    }
    // Roots referenced only by replies (parent not in the page).
    for root in replies_by_root.keys() {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots.sort_by_key(|ts| ts_to_ms(ts));

    let mut chunks = Vec::new();

    for root_ts in &roots {
        let root = messages
            .iter()
            .find(|row| &row.ts == root_ts && row.thread_ts.as_deref() == Some(root_ts.as_str()))
            .cloned()
            .unwrap_or_else(|| MessageRow {
                ts: root_ts.clone(),
                thread_ts: Some(root_ts.clone()),
                ..messages[0].clone()
            });
        let replies = replies_by_root.get(root_ts).cloned().unwrap_or_default();
        chunks.extend(chunk_thread(&root, &replies, channel_id));
    }

    // Non-threaded traffic, ordered by ts, partitioned at silence gaps.
    let mut non_threaded: Vec<(MessageRow, i64)> = messages
        .iter()
        .filter(|row| row.thread_ts.is_none() || row.thread_ts.as_deref() == Some(row.ts.as_str()))
        .filter(|row| !roots.contains(&row.ts))
        .map(|row| (row.clone(), ts_to_ms(&row.ts)))
        .collect();
    non_threaded.sort_by_key(|(_, ms)| *ms);
    let channel_traffic = non_threaded;

    if !channel_traffic.is_empty() {
        let mut partitions: Vec<Vec<(MessageRow, i64)>> = Vec::new();
        let mut current: Vec<(MessageRow, i64)> = vec![channel_traffic[0].clone()];
        for pair in channel_traffic.iter().skip(1) {
            let gap = pair.1 - current.last().map(|(_, ms)| *ms).unwrap_or(pair.1);
            if gap >= SILENCE_GAP_MS {
                partitions.push(std::mem::take(&mut current));
            }
            current.push(pair.clone());
        }
        if !current.is_empty() {
            partitions.push(current);
        }

        for partition in partitions {
            let lines: Vec<(String, String, i64)> = partition
                .iter()
                .map(|(row, ms)| (message_line(row, *ms), row.ts.clone(), *ms))
                .collect();
            let rows: Vec<&MessageRow> = partition.iter().map(|(row, _)| row).collect();
            let ms_only: Vec<i64> = partition.iter().map(|(_, ms)| *ms).collect();
            let header = build_header(&partition[0].0.channel_name, lines[0].2, &rows, &ms_only);
            for run in bounded_runs(&lines, CHANNEL_CHUNK_MAX_TOKENS) {
                let start = run.first().map(|(_, _, ms)| *ms).unwrap_or(0);
                let end = run.last().map(|(_, _, ms)| *ms).unwrap_or(0);
                let body = run
                    .iter()
                    .map(|(line, _, _)| line.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let hash = content_hash(&header, &body);
                chunks.push(Chunk {
                    channel_id: channel_id.to_string(),
                    channel_name: partition[0].0.channel_name.clone(),
                    kind: ChunkKind::Channel,
                    thread_ts: None,
                    header: header.clone(),
                    body,
                    start_ts_ms: start,
                    end_ts_ms: end,
                    content_hash: hash,
                    message_ts: run.iter().map(|(_, ts, _)| ts.clone()).collect(),
                });
            }
        }
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    const CH: &str = "C01PLAT01";

    fn row(ts: &str, user: &str, name: &str, text: &str) -> MessageRow {
        MessageRow {
            ts: ts.to_string(),
            channel_id: CH.to_string(),
            channel_name: "eng-platform".to_string(),
            user_id: user.to_string(),
            username: name.to_string(),
            text: text.to_string(),
            thread_ts: None,
        }
    }

    #[test]
    fn token_estimate_and_ts_conversion_match_the_psd_math() {
        assert_eq!(token_estimate("abcd"), 1);
        assert_eq!(token_estimate("abcde"), 2);
        assert_eq!(token_estimate(""), 0);
        assert_eq!(ts_to_ms("1760440500.000200"), 1_760_440_500_200);
        assert_eq!(date_from_ms(1_760_440_500_200), "2025-10-14");
    }

    #[test]
    fn headers_use_the_standardized_psd_format() {
        let messages = vec![
            row("1760440500.000100", "U01ALEX01", "alex.rivera", "hello"),
            row("1760440500.000200", "U03DEVON3", "devon.patel", "hi"),
        ];
        let chunks = chunk_channel(&messages, CH);
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].header,
            "Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera, @devon.patel"
        );
    }

    #[test]
    fn non_threaded_traffic_partitions_at_the_15_minute_silence_gap() {
        let base = 1_760_440_500;
        let messages = vec![
            row(&format!("{base}.000001"), "U01ALEX01", "alex.rivera", "one"),
            row(&format!("{}.000002", base + 600), "U03DEVON3", "devon.patel", "two"),
            row(&format!("{}.000003", base + 1200), "U01ALEX01", "alex.rivera", "three"),
            // 40-minute gap -> new chunk.
            row(&format!("{}.000004", base + 3600), "U03DEVON3", "devon.patel", "four"),
        ];
        let chunks = chunk_channel(&messages, CH);
        assert_eq!(chunks.len(), 2, "900000 ms gap splits");
        assert_eq!(chunks[0].message_ts.len(), 3);
        assert_eq!(chunks[1].message_ts.len(), 1);
        assert!(chunks.iter().all(|chunk| chunk.kind == ChunkKind::Channel));
        assert!(chunks.iter().all(|chunk| chunk.thread_ts.is_none()));
    }

    #[test]
    fn channel_chunks_respect_the_1500_token_cap() {
        let base = 1_760_440_500;
        // Ten messages of ~400 tokens each inside ONE silence window.
        let filler = "x".repeat(400 * 4);
        let messages: Vec<MessageRow> = (0..10)
            .map(|index| {
                row(
                    &format!("{}.{:06}", base, index + 1),
                    "U01ALEX01",
                    "alex.rivera",
                    &format!("{index} {filler}"),
                )
            })
            .collect();
        let chunks = chunk_channel(&messages, CH);
        assert!(chunks.len() > 1, "the window must split at the cap");
        for chunk in &chunks {
            assert!(
                token_estimate(&chunk.body) <= CHANNEL_CHUNK_MAX_TOKENS,
                "chunk over the 1500 cap: {}",
                token_estimate(&chunk.body)
            );
        }
    }

    #[test]
    fn threads_chunk_atomically_with_complete_ts_mapping() {
        let base = 1_760_440_500;
        let mut root = row(&format!("{base}.000100"), "U02SARAH2", "sarah.chen", "thread root");
        root.thread_ts = Some(root.ts.clone());
        let mut reply_a = row(&format!("{base}.000200"), "U01ALEX01", "alex.rivera", "reply A");
        reply_a.thread_ts = Some(root.ts.clone());
        let mut reply_b = row(&format!("{base}.000300"), "U03DEVON3", "devon.patel", "reply B");
        reply_b.thread_ts = Some(root.ts.clone());
        // Some plain traffic around the thread.
        let plain = row(&format!("{base}.000400"), "U01ALEX01", "alex.rivera", "plain");

        let chunks = chunk_channel(&[root, reply_a, reply_b, plain], CH);
        assert_eq!(chunks.len(), 2, "one thread chunk + one channel chunk");

        let thread = &chunks[0];
        assert_eq!(thread.kind, ChunkKind::Thread);
        assert_eq!(
            thread.thread_ts.as_deref(),
            Some(format!("{base}.000100").as_str())
        );
        assert_eq!(thread.message_ts.len(), 3, "root + 2 replies mapped");
        assert!(thread.message_ts.contains(&format!("{base}.000200")));
        assert!(thread.body.contains("@sarah.chen: thread root"));
        assert!(thread.body.contains("@alex.rivera: reply A"));
    }

    #[test]
    fn mega_threads_split_into_pinned_overlapping_windows() {
        let base = 1_760_440_500;
        let filler = "y".repeat(300 * 4); // ~300 tokens per message
        let mut root = row(&format!("{base}.000100"), "U02SARAH2", "sarah.chen", "MEGA ROOT");
        root.thread_ts = Some(root.ts.clone());
        let mut messages = vec![root.clone()];
        for index in 0..10u32 {
            let mut reply = row(
                &format!("{}.{:06}", base, index + 2),
                "U01ALEX01",
                "alex.rivera",
                &format!("reply {index} {filler}"),
            );
            reply.thread_ts = Some(root.ts.clone());
            messages.push(reply);
        }

        let chunks = chunk_channel(&messages, CH);
        assert!(chunks.len() > 1, "6000+ tokens must split");
        let parent_line = "[11:15] @sarah.chen: MEGA ROOT";
        for chunk in &chunks {
            assert!(
                chunk.body.starts_with(parent_line),
                "parent pinned at the top: {}",
                &chunk.body[..80.min(chunk.body.len())]
            );
        }
        // Overlap: the first reply line of window N+1 was the last reply of
        // window N (the parent line is the same in both, so strip it).
        for pair in chunks.windows(2) {
            let tail_lines: Vec<&str> = pair[0].body.split("\n\n").skip(1).collect();
            let head_lines: Vec<&str> = pair[1].body.split("\n\n").skip(1).collect();
            assert!(
                !head_lines.is_empty()
                    && tail_lines
                        .last()
                        .map(|last| head_lines.contains(last))
                        .unwrap_or(false),
                "250-token overlap bridges consecutive windows"
            );
        }
    }

    #[test]
    fn content_hash_is_stable_and_content_sensitive() {
        let header = "Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera";
        let a = content_hash(header, "body one");
        let b = content_hash(header, "body one");
        let c = content_hash(header, "body two");
        assert_eq!(a, b, "identical content -> identical hash");
        assert_ne!(a, c, "different content -> different hash");
        assert_eq!(a.len(), 64, "SHA-256 hex");
    }

    #[test]
    fn roots_referenced_only_by_replies_are_synthesized() {
        let base = 1_760_440_500;
        // The parent row is missing; only replies reference it.
        let mut reply = row(&format!("{base}.000200"), "U01ALEX01", "alex.rivera", "orphan reply");
        reply.thread_ts = Some(format!("{base}.000100"));
        let chunks = chunk_channel(&[reply], CH);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].kind, ChunkKind::Thread);
        assert_eq!(
            chunks[0].thread_ts.as_deref(),
            Some(format!("{base}.000100").as_str())
        );
    }
}
