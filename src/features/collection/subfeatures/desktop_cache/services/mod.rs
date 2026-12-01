//! Local Slack Desktop cache importer services (PSD 6.1 subfeature 1,
//! tasks.json `P2-03`).
//!
//! Reads the Slack Desktop app's offline LevelDB/IndexedDB cache —
//! read-only, never touching the live store:
//!
//! 1. [`probe_cache_roots`] — the three PSD install layouts (native
//!    `~/.config/Slack`, Flatpak `~/.var/app/com.slack.Slack/config/Slack`,
//!    Snap `~/snap/slack/current/.config/Slack`),
//! 2. [`copy_to_temp`] — copies the candidate directories to
//!    `/tmp/slackmem-cache-<pid>` so lock contention with a RUNNING Slack
//!    client is impossible (PSD mandate); [`TempCache::cleanup`] deletes
//!    the copy afterwards,
//! 3. [`leveldb_log`] — the LevelDB write-ahead log framing (32 KiB
//!    blocks, 7-byte record headers, FULL/FIRST/MIDDLE/LAST assembly).
//!    CRC verification is deliberately omitted: the importer is tolerant
//!    of torn writes from a live client and skips damaged records,
//! 4. [`snappy`] — a minimal raw-Snappy decompressor (varint preamble +
//!    literal/copy tags). LevelDB compresses blocks with raw Snappy when
//!    enabled; hand-rolling keeps the dependency graph at the PSD 5.1
//!    locked list,
//! 5. [`extract_slack_records`] — Slack Desktop stores message data as
//!    JSON embedded in V8-serialized IndexedDB values; after
//!    decompression the scanner harvests balanced JSON objects carrying a
//!    `"ts"` field and parses them leniently into canonical
//!    [`SlackMessage`]s.
//!
//! Everything is verified OFFLINE against synthetic cache trees built in
//! tests (no real Slack cache ships with the repo).

use crate::features::collection::shared::dto::SlackMessage;

/// The three PSD install layouts, rooted at the user's home.
pub fn probe_cache_roots(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let candidates = [
        home.join(".config/Slack"),
        home.join(".var/app/com.slack.Slack/config/Slack"),
        home.join("snap/slack/current/.config/Slack"),
    ];
    candidates
        .into_iter()
        .filter(|root| root.is_dir())
        .collect()
}

/// A temporary copy of the candidate cache directories.
pub struct TempCache {
    pub root: std::path::PathBuf,
}

impl TempCache {
    /// PSD 6.1: delete the temporary copy (best effort; the OS tmp cleaner
    /// is the backstop).
    pub fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Drop for TempCache {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Copy the candidate cache directories into `/tmp/slackmem-cache-<pid>`
/// (PSD 6.1: "Copies LevelDB/IndexedDB folders to /tmp/slackmem-cache-<pid>
/// to avoid lock contention"). Returns the temp root + the copied
/// directory list. Only regular files are copied (never symlinks) and the
/// walk is depth-limited, bounding hostile cache trees.
pub fn copy_to_temp(
    sources: &[std::path::PathBuf],
    pid: u32,
) -> Result<(std::path::PathBuf, Vec<std::path::PathBuf>), std::io::Error> {
    let temp_root = std::env::temp_dir().join(format!("slackmem-cache-{pid}"));
    let _ = std::fs::remove_dir_all(&temp_root);
    std::fs::create_dir_all(&temp_root)?;

    let mut copied = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let destination = temp_root.join(format!("cache-{index}"));
        copy_tree(source, &destination, 0)?;
        copied.push(destination);
    }
    Ok((temp_root, copied))
}

/// Depth-limited regular-file-only recursive copy.
fn copy_tree(
    source: &std::path::Path,
    destination: &std::path::Path,
    depth: usize,
) -> std::io::Result<()> {
    const MAX_DEPTH: usize = 12;
    if depth > MAX_DEPTH {
        return Ok(());
    }
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree(&entry.path(), &target, depth + 1)?;
        } else if file_type.is_file() {
            let _ = std::fs::copy(entry.path(), &target);
        }
        // Symlinks/others are skipped: never follow links out of the cache.
    }
    Ok(())
}

/// Collect the LevelDB `.log` files under the copied roots.
pub fn collect_log_files(copied: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut logs = Vec::new();
    for root in copied {
        collect_logs_recursive(root, &mut logs, 0);
    }
    logs
}

fn collect_logs_recursive(dir: &std::path::Path, logs: &mut Vec<std::path::PathBuf>, depth: usize) {
    const MAX_DEPTH: usize = 12;
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_logs_recursive(&path, logs, depth + 1);
        } else if path.extension().is_some_and(|ext| ext == "log") {
            logs.push(path);
        }
    }
}

// ---------------------------------------------------------------------------
// LevelDB write-ahead log framing
// ---------------------------------------------------------------------------

/// Assemble logical records from a LevelDB log file (32 KiB blocks,
/// 7-byte record headers: crc32[4] len[2] type[1]; FULL=1 FIRST=2
/// MIDDLE=3 LAST=4). Damaged/trailing fragments are skipped (torn-write
/// tolerance; the read-only importer never needs to repair).
pub fn extract_records(log: &[u8]) -> Vec<Vec<u8>> {
    const BLOCK_SIZE: usize = 32768;
    const HEADER: usize = 7;
    const FULL: u8 = 1;
    const FIRST: u8 = 2;
    const MIDDLE: u8 = 3;
    const LAST: u8 = 4;

    let mut records = Vec::new();
    let mut assembled: Option<Vec<u8>> = None;

    let mut offset = 0usize;
    while offset + HEADER <= log.len() {
        let block_remainder = BLOCK_SIZE - (offset % BLOCK_SIZE);
        if block_remainder < HEADER {
            // Block trailer padding — skip to the next block boundary.
            offset += block_remainder;
            continue;
        }
        let length = u16::from_le_bytes([log[offset + 4], log[offset + 5]]) as usize;
        let kind = log[offset + 6];
        let payload_start = offset + HEADER;
        if payload_start + length > log.len() || length == 0 {
            break; // torn tail
        }
        let payload = &log[payload_start..payload_start + length];
        match kind {
            FULL => {
                assembled = None;
                records.push(payload.to_vec());
            }
            FIRST => {
                assembled = Some(payload.to_vec());
            }
            MIDDLE => {
                if let Some(buffer) = assembled.as_mut() {
                    buffer.extend_from_slice(payload);
                }
            }
            LAST => {
                if let Some(mut buffer) = assembled.take() {
                    buffer.extend_from_slice(payload);
                    records.push(buffer);
                }
            }
            _ => {} // zero padding / unknown — skip
        }
        offset = payload_start + length;
    }
    records
}

// ---------------------------------------------------------------------------
// Raw Snappy decompression
// ---------------------------------------------------------------------------

/// Minimal raw-Snappy decompressor. Returns `None` on any malformed input
/// (never panics on hostile data).
pub fn snappy_decompress(input: &[u8]) -> Option<Vec<u8>> {
    // Preamble: varint decoded length.
    let mut decoded_len: usize = 0;
    let mut shift = 0u32;
    let mut cursor = 0usize;
    loop {
        let byte = *input.get(cursor)?;
        cursor += 1;
        decoded_len |= ((byte & 0x7F) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 35 {
            return None;
        }
    }
    if decoded_len > 64 * 1024 * 1024 {
        return None; // sane cap for cache payloads
    }

    let mut output = Vec::with_capacity(decoded_len);
    while cursor < input.len() {
        let tag = input[cursor];
        cursor += 1;
        match tag & 0b11 {
            0b00 => {
                // Literal
                let mut length = (tag >> 2) as usize + 1;
                if length > 60 {
                    let extra = length - 60; // 1..=4 length bytes
                    if cursor + extra > input.len() {
                        return None;
                    }
                    let mut value = 0usize;
                    for (index, byte) in input[cursor..cursor + extra]
                        .iter()
                        .enumerate()
                    {
                        value |= (*byte as usize) << (8 * index);
                    }
                    cursor += extra;
                    length = value + 1;
                }
                if cursor + length > input.len() {
                    return None;
                }
                output.extend_from_slice(&input[cursor..cursor + length]);
                cursor += length;
            }
            0b01 => {
                // Copy with 1-byte offset
                let length = ((tag >> 2) & 0b111) as usize + 4;
                let offset = (((tag >> 5) as usize) << 8) | (*input.get(cursor)? as usize);
                cursor += 1;
                copy_from_back(&mut output, offset, length)?;
            }
            0b10 => {
                // Copy with 2-byte offset
                let length = (tag >> 2) as usize + 1;
                let offset = u16::from_le_bytes([
                    *input.get(cursor)?,
                    *input.get(cursor + 1)?,
                ]) as usize;
                cursor += 2;
                copy_from_back(&mut output, offset, length)?;
            }
            _ => {
                // Copy with 4-byte offset
                let length = (tag >> 2) as usize + 1;
                if cursor + 4 > input.len() {
                    return None;
                }
                let offset = u32::from_le_bytes([
                    input[cursor],
                    input[cursor + 1],
                    input[cursor + 2],
                    input[cursor + 3],
                ]) as usize;
                cursor += 4;
                copy_from_back(&mut output, offset, length)?;
            }
        }
    }

    if output.len() != decoded_len {
        return None;
    }
    Some(output)
}

/// Back-copy with byte-by-byte overlap semantics (required: offset may be
/// smaller than length — runs overlap by design).
fn copy_from_back(output: &mut Vec<u8>, offset: usize, length: usize) -> Option<()> {
    if offset == 0 || offset > output.len() {
        return None;
    }
    let start = output.len() - offset;
    for index in 0..length {
        let byte = output[start + index];
        output.push(byte);
    }
    Some(())
}

/// Snappy literal-only encoder — enough to build synthetic compressed
/// blocks in tests (real encoders emit copies; the decoder above handles
/// both).
#[cfg(test)]
fn snappy_compress_literal_only(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // varint length
    let mut length = data.len();
    loop {
        let byte = (length & 0x7F) as u8;
        length >>= 7;
        if length == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
    // literal chunks of at most 60 bytes (single-byte length tags)
    for chunk in data.chunks(60) {
        out.push(((chunk.len() as u8 - 1) << 2) | 0b00);
        out.extend_from_slice(chunk);
    }
    out
}

// ---------------------------------------------------------------------------
// Slack JSON record harvesting
// ---------------------------------------------------------------------------

/// Maximum harvested record size (hostile-cache bound).
const MAX_RECORD_BYTES: usize = 64 * 1024;

/// Harvest Slack message records from a (possibly V8-serialized) payload.
/// The scanner walks balanced JSON objects (`{…}` with string/escape
/// awareness) and keeps the ones carrying a `"ts"` field, parsing them
/// leniently into [`SlackMessage`]s.
pub fn extract_slack_records(payload: &[u8]) -> Vec<SlackMessage> {
    let text = String::from_utf8_lossy(payload);
    let bytes = text.as_bytes();
    let mut messages = Vec::new();
    let mut index = 0usize;

    while index < bytes.len() {
        if bytes[index] != b'{' {
            index += 1;
            continue;
        }
        if let Some((end, slice)) = balanced_object(&text, index) {
            index = end + 1;
            if slice.len() > MAX_RECORD_BYTES || !slice.contains("\"ts\"") {
                continue;
            }
            if let Ok(message) = serde_json::from_str::<SlackMessage>(&slice) {
                if !message.ts.is_empty() {
                    messages.push(message);
                }
            }
        } else {
            index += 1;
        }
    }
    messages
}

/// Find the balanced JSON object starting at `start`; returns
/// (closing_index, slice). String literals and escapes are respected.
fn balanced_object(text: &str, start: usize) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((index, &text[start..=index]));
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// Full pipeline: harvest messages from a set of copied cache roots.
/// Each log file is read EXACTLY ONCE and decoded from the in-memory
/// bytes (repeated reads of the same path are not guaranteed to be
/// consistent on every filesystem/overlay this runs on).
pub fn harvest_messages(copied: &[std::path::PathBuf]) -> Vec<SlackMessage> {
    let logs: Vec<Vec<u8>> = collect_log_files(copied)
        .iter()
        .filter_map(|path| std::fs::read(path).ok())
        .collect();
    harvest_messages_from_logs(&logs)
}

/// Decode already-read log bytes (plain or Snappy-compressed records —
/// BOTH decodings are attempted, results de-duplicated by `ts`).
pub fn harvest_messages_from_logs(logs: &[Vec<u8>]) -> Vec<SlackMessage> {
    let mut messages: Vec<SlackMessage> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for bytes in logs {
        for record in extract_records(bytes) {
            let mut payloads = vec![record.clone()];
            if let Some(decompressed) = snappy_decompress(&record) {
                payloads.push(decompressed);
            }
            for payload in payloads {
                for message in extract_slack_records(&payload) {
                    if seen.insert(message.ts.clone()) {
                        messages.push(message);
                    }
                }
            }
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn synthetic_home() -> (std::path::PathBuf, std::path::PathBuf) {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-desktop-cache-test-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config/Slack/IndexedDB")).expect("native");
        std::fs::create_dir_all(home.join(".var/app/com.slack.Slack/config/Slack")).expect("flatpak");
        std::fs::create_dir_all(home.join("snap/slack/current/.config/Slack")).expect("snap");
        (root, home)
    }

    fn json_record(ts: &str, text: &str) -> String {
        format!(
            "{{\"type\":\"message\",\"ts\":\"{ts}\",\"user\":\"U01ALEX01\",\"text\":\"{text}\"}}"
        )
    }

    fn write_log(path: &std::path::Path, records: &[String], compress: bool) {
        use std::io::Write;
        const BLOCK_SIZE: usize = 32768;
        let mut file = std::fs::File::create(path).expect("create log");
        let mut buffer: Vec<u8> = Vec::new();

        for record in records {
            let payload = if compress {
                snappy_compress_literal_only(record.as_bytes())
            } else {
                record.as_bytes().to_vec()
            };
            // Frame in 16-byte pieces to force FIRST/MIDDLE/LAST assembly.
            for (index, piece) in payload.chunks(16).enumerate() {
                let header_len = 7;
                if buffer.len() % BLOCK_SIZE > BLOCK_SIZE - header_len {
                    // pad to block boundary
                    let pad = BLOCK_SIZE - (buffer.len() % BLOCK_SIZE);
                    buffer.extend(std::iter::repeat_n(0u8, pad));
                }
                let kind = if payload.len() <= 16 {
                    1u8 // FULL
                } else if index == 0 {
                    2u8 // FIRST
                } else if (index + 1) * 16 >= payload.len() {
                    4u8 // LAST
                } else {
                    3u8 // MIDDLE
                };
                buffer.extend_from_slice(&0u32.to_le_bytes()); // crc (unchecked)
                buffer.extend_from_slice(&(piece.len() as u16).to_le_bytes());
                buffer.push(kind);
                buffer.extend_from_slice(piece);
            }
        }
        // Pad the final block.
        let pad = BLOCK_SIZE - (buffer.len() % BLOCK_SIZE);
        buffer.extend(std::iter::repeat_n(0u8, pad));
        file.write_all(&buffer).expect("write log");
    }

    #[test]
    fn probe_finds_all_three_install_layouts() {
        let (root, home) = synthetic_home();
        let roots = probe_cache_roots(&home);
        assert_eq!(roots.len(), 3, "all three layouts exist");
        assert!(roots[0].ends_with(".config/Slack"));
        assert!(roots[1].ends_with(".var/app/com.slack.Slack/config/Slack"));
        assert!(roots[2].ends_with("snap/slack/current/.config/Slack"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_skips_missing_layouts() {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-desktop-cache-probe-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config/Slack")).expect("native only");
        let roots = probe_cache_roots(&home);
        assert_eq!(roots.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn temp_copy_isolates_and_cleans_up() {
        let (root, home) = synthetic_home();
        std::fs::write(
            home.join(".config/Slack/IndexedDB/file.log"),
            b"payload",
        )
        .expect("seed");

        let sources = probe_cache_roots(&home);
        let (temp_root, copied) = copy_to_temp(&sources, 4242).expect("copy");
        assert!(temp_root.to_string_lossy().contains("slackmem-cache-4242"));
        assert_eq!(copied.len(), 3);
        let logs = collect_log_files(&copied);
        assert_eq!(logs.len(), 1, "the seeded .log is found");

        std::fs::remove_dir_all(&temp_root).expect("cleanup");
        assert!(!temp_root.exists(), "cleanup deletes the copy");
        // The ORIGINAL stays untouched (read-only mandate).
        assert!(home.join(".config/Slack/IndexedDB/file.log").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn leveldb_framing_assembles_fragmented_records() {
        let (root, home) = synthetic_home();
        let log_path = home.join(".config/Slack/IndexedDB/000003.log");
        write_log(
            &log_path,
            &[
                json_record("1760440500.000200", "plain"),
                json_record("1760440600.000300", "fragmented across records"),
            ],
            false,
        );
        let bytes = std::fs::read(&log_path).expect("read");
        let records = extract_records(&bytes);
        assert_eq!(records.len(), 2, "both records reassembled");
        assert!(String::from_utf8_lossy(&records[1]).contains("fragmented"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snappy_roundtrips_literal_payloads_and_rejects_garbage() {
        let payload = b"hello snappy world".to_vec();
        let compressed = snappy_compress_literal_only(&payload);
        let decompressed = snappy_decompress(&compressed).expect("roundtrip");
        assert_eq!(decompressed, payload);

        assert!(snappy_decompress(&[0xFF, 0xFF]).is_none(), "garbage");
        assert!(snappy_decompress(&[]).is_none(), "empty");

        // A back-copy exercise: literal "abcd" (4) then copy1(offset=4,
        // len=8) -> 12 bytes total. Tag = (offset_hi 0 << 5) | ((8-4) << 2)
        // | 01 = 0x11, followed by the low offset byte.
        let mut crafted = vec![0x0C]; // varint decoded length 12
        crafted.push(((4u8 - 1) << 2) | 0b00); // literal len 4
        crafted.extend_from_slice(b"abcd");
        crafted.push((4 << 2) | 0b01); // copy1 tag
        crafted.push(4u8);             // offset low byte
        let out = snappy_decompress(&crafted).expect("copy1");
        assert_eq!(out, b"abcdabcdabcd".to_vec());

        // Copy2 form: literal "abcd" then copy2(offset=4, len=16) -> 20.
        let mut crafted2 = vec![0x14];
        crafted2.push(((4u8 - 1) << 2) | 0b00);
        crafted2.extend_from_slice(b"abcd");
        crafted2.push(((16 - 1) << 2) | 0b10); // copy2 len 16
        crafted2.extend_from_slice(&4u16.to_le_bytes());
        let out2 = snappy_decompress(&crafted2).expect("copy2");
        assert_eq!(out2, b"abcdabcdabcdabcdabcd".to_vec());
    }

    #[test]
    fn records_harvested_through_snappy_and_framing() {
        let (root, home) = synthetic_home();
        let log_path = home.join(".config/Slack/IndexedDB/000004.log");
        write_log(
            &log_path,
            &[
                json_record("1760440500.000200", "hello <@U03DEVON3>"),
                json_record("1760440600.000300", "compressed record"),
            ],
            true, // Snappy-compressed blocks
        );
        let sources = probe_cache_roots(&home);
        let (temp_root, copied) = copy_to_temp(&sources, 7777).expect("copy");
        let messages = harvest_messages(&copied);
        assert_eq!(messages.len(), 2, "both compressed records decoded");
        assert_eq!(messages[0].ts, "1760440500.000200");
        assert_eq!(messages[0].text, "hello <@U03DEVON3>");
        std::fs::remove_dir_all(&temp_root).expect("cleanup");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scanner_harvests_json_amid_v8_noise() {
        // V8 blobs surround the JSON with binary noise and braces inside
        // strings must not confuse the balancer.
        let mut payload: Vec<u8> = vec![0x81, 0x2F, 0xE3, 0x80];
        // The record text carries a JSON-ESCAPED quote (`\"`) and a bare
        // `}` — the balancer must respect string literals and escapes.
        payload.extend_from_slice(
            format!("prefix {} tail", json_record("1.1", "a}b\\\"c")).as_bytes(),
        );
        payload.extend_from_slice(&[0x00, 0xFF, 0x7B, 0x7B]);
        payload.extend_from_slice(json_record("2.2", "second").as_bytes());

        let messages = extract_slack_records(&payload);
        assert_eq!(messages.len(), 2, "both records found despite noise");
        assert_eq!(messages[0].ts, "1.1");
        assert_eq!(messages[0].text, "a}b\"c");
        assert_eq!(messages[1].ts, "2.2");
    }

    #[test]
    fn non_message_objects_are_ignored() {
        let payload = br#"{"ok":true,"channels":[]}"#.to_vec();
        assert!(extract_slack_records(&payload).is_empty());
    }
}
