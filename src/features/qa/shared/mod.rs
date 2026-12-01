//! Shared layer of the `qa` feature (PSD 6.2, tasks.json `P4-02`).
//!
//! ONE path for all public pipeline types — services, the manager, and
//! tests reference them here (the codegen mounts subfeature internals
//! under `module`, which external code must not reach into):
//!
//! * [`AnswerEngine`] — the LLM boundary for the answer pipeline. The
//!   production engine (the assistant flow drives the `llm_providers`
//!   active provider) lands with `P4-03`; [`StubEngine`] keeps the whole
//!   tagging → prompt → verification pipeline unit-testable offline.
//! * [`TaggedMessage`] / [`Transcript`] — deterministic `[Mx]` message
//!   tagging inside `<slack_transcript>` prompt framing.
//! * [`QaMode`] — the Ask / Decisions / Timeline / Summary templates.
//! * [`verify_answer`] / [`CitationStream`] — post-generation and
//!   streaming `[Mx]` verification (invalid tags stripped + flagged).

use std::sync::Arc;

// ---------------------------------------------------------------------------
// Answer engine boundary (PSD 6.2 qa manager)
// ---------------------------------------------------------------------------

/// One LLM completion engine (PSD 6.2 qa manager boundary).
#[async_trait::async_trait]
pub trait AnswerEngine: Send + Sync {
    /// Complete one fully-framed prompt (system + user).
    async fn complete(&self, system: &str, user: &str) -> Result<String, String>;

    /// Engine identity (logs, diagnostics).
    fn engine_tag(&self) -> String;
}

/// Offline stub engine: echoes the framed transcript so the verification
/// path has realistic citations to check.
pub struct StubEngine;

#[async_trait::async_trait]
impl AnswerEngine for StubEngine {
    async fn complete(&self, _system: &str, user: &str) -> Result<String, String> {
        // Deterministic echo: the first transcript citation repeated with
        // one intentionally invalid tag to exercise the verifier.
        let first = user
            .split("[M1]")
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .unwrap_or("no transcript")
            .trim()
            .to_string();
        Ok(format!(
            "According to [M1]: {first}\nAnd also per [M999]: nothing (invalid).\nAnd [M] malformed stays."
        ))
    }

    fn engine_tag(&self) -> String {
        "stub-echo".to_string()
    }
}

/// Type-erased engine handle for the manager (clonable, Send+Sync).
#[derive(Clone)]
pub struct EngineHandle(pub Arc<dyn AnswerEngine>);

impl std::fmt::Debug for EngineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineHandle")
            .field("tag", &self.0.engine_tag())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Public pipeline types
// ---------------------------------------------------------------------------

/// One tagged transcript message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaggedMessage {
    /// Deterministic citation tag (`M1`-based; the answer writes `[M1]`).
    pub tag: String,
    /// `YYYY-MM-DD HH:MM` label rendered from the chunk's ts window.
    pub ts_label: String,
    /// Author display name parsed from the body line.
    pub author: String,
    /// Message text.
    pub text: String,
    /// The chunk this message came from (drawer jump target).
    pub chunk_id: i64,
    /// Channel the chunk belongs to (drawer jump target).
    pub channel_id: String,
    /// Thread root ts when the chunk is part of a thread (drawer jump
    /// target; `None` for channel-level chunks).
    pub thread_ts: Option<String>,
}

/// A framed transcript, ready to embed in a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    /// `<slack_transcript>…</slack_transcript>` block.
    pub framed: String,
    /// Highest valid tag index (the verifier's acceptance range).
    pub max_tag: usize,
    pub messages: Vec<TaggedMessage>,
}

/// Outcome of verifying one answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Verification {
    /// The cleaned answer text (invalid tags stripped).
    pub text: String,
    /// Every invalid tag seen, in order of appearance.
    pub invalid_tags: Vec<String>,
    /// Number of removed tags (== `invalid_tags.len()`).
    pub stripped: usize,
}

impl Verification {
    pub(crate) fn push_invalid(&mut self, tag: &str) {
        self.invalid_tags.push(tag.to_string());
        self.stripped += 1;
    }
}

/// The four answer modes (PSD 6.2 mode templates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaMode {
    /// Direct question answering.
    Ask,
    /// Extract decisions with their citations.
    Decisions,
    /// Chronological event reconstruction.
    Timeline,
    /// Free-form overview.
    Summary,
}

impl QaMode {
    /// Parse a mode name (case-insensitive); unknown → `Ask` (default).
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "decisions" => Self::Decisions,
            "timeline" => Self::Timeline,
            "summary" => Self::Summary,
            _ => Self::Ask,
        }
    }

    /// Canonical name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Decisions => "decisions",
            Self::Timeline => "timeline",
            Self::Summary => "summary",
        }
    }

    /// Mode-specific system instructions (PSD 6.2 mode templates).
    pub fn system_instructions(self) -> &'static str {
        match self {
            Self::Ask => {
                "You answer the user's question strictly from the <slack_transcript> \
                 content. Cite every factual claim with the message tag it came from, \
                 like [M2]. If the transcript does not contain the answer, say so."
            }
            Self::Decisions => {
                "You extract DECISIONS made in the <slack_transcript>: what was decided, \
                 by whom, and any stated rationale. One decision per bullet. Cite the \
                 deciding message tag like [M3] on every bullet. Ignore chatter."
            }
            Self::Timeline => {
                "You reconstruct a chronological TIMELINE of events from the \
                 <slack_transcript>. One event per bullet in transcript order, each \
                 opening with its timestamp. Cite the event's message tag like [M4]."
            }
            Self::Summary => {
                "You summarize the <slack_transcript>: the thread's topic, key points, \
                 open questions and next steps. Keep it under 200 words. Cite the \
                 messages you used with tags like [M1]."
            }
        }
    }

    /// Mode-specific framing of the user turn (around the transcript).
    pub fn user_framing(self, question: &str) -> String {
        match self {
            Self::Ask => format!("Question: {question}"),
            Self::Decisions => format!("Extract the decisions for: {question}"),
            Self::Timeline => format!("Build the timeline for: {question}"),
            Self::Summary => format!("Summarize the discussion around: {question}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Citation verification (PSD 6.2, tasks.json `P4-02`)
// ---------------------------------------------------------------------------

/// One complete tag candidate: `Some(tag_number)` if `candidate` is
/// exactly `[M<digits>]`.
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

/// Post-generation verification (PSD 6.2): scan the answer for `[Mx]`
/// tags — valid (`1..=max_tag`) tags survive, invalid tags are stripped
/// (swallowing one adjacent space so no double spaces remain) and
/// flagged in order of appearance.
pub fn verify_answer(answer: &str, max_tag: usize) -> Verification {
    let mut verification = Verification::default();
    let bytes = answer.as_bytes();
    let mut out = String::with_capacity(answer.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'[' {
            let rest = &answer[cursor..];
            if let Some(end) = rest.find(']') {
                let candidate = &rest[..=end];
                if candidate.len() <= 16 {
                    if let Some(number) = parse_tag(candidate) {
                        if number >= 1 && number <= max_tag {
                            out.push_str(candidate);
                        } else {
                            verification.push_invalid(candidate);
                            // Swallow one adjacent space so stripping does
                            // not leave double spaces behind.
                            if out.ends_with(' ')
                                && answer[cursor + candidate.len()..].starts_with(' ')
                            {
                                cursor += 1;
                            }
                        }
                        cursor += candidate.len();
                        continue;
                    }
                }
                // A bracket that is NOT a tag: emit verbatim.
                out.push_str(candidate);
                cursor += candidate.len();
                continue;
            }
            // Unterminated bracket: copy the tail verbatim.
            out.push_str(rest);
            break;
        }
        let next = answer[cursor + 1..]
            .find('[')
            .map(|offset| cursor + 1 + offset)
            .unwrap_or(bytes.len());
        out.push_str(&answer[cursor..next]);
        cursor = next;
    }
    verification.text = out;
    verification
}

/// Streaming citation scanner (PSD 6.2 streaming verification). Feeds
/// model tokens as they arrive; holds back possibly-partial tags across
/// token boundaries, emits clean text immediately, suppresses invalid
/// tags, and reports the invalid list on `finish`.
#[derive(Debug, Default)]
pub struct CitationStream {
    max_tag: usize,
    /// Partial `[M…` carried between feeds.
    pending: String,
    invalid_tags: Vec<String>,
    stripped: usize,
}

impl CitationStream {
    pub fn new(max_tag: usize) -> Self {
        Self {
            max_tag,
            pending: String::new(),
            invalid_tags: Vec::new(),
            stripped: 0,
        }
    }

    /// Feed one streamed token; returns the clean text to emit NOW
    /// (partial tags are held back until they resolve).
    pub fn feed(&mut self, token: &str) -> String {
        let mut buffer = std::mem::take(&mut self.pending);
        buffer.push_str(token);
        let mut emit = String::with_capacity(buffer.len());
        let bytes = buffer.as_bytes();
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            if bytes[cursor] == b'[' {
                let rest = &buffer[cursor..];
                match rest.find(']') {
                    Some(end) => {
                        let candidate = &rest[..=end];
                        if candidate.len() <= 16 {
                            if let Some(number) = parse_tag(candidate) {
                                if number >= 1 && number <= self.max_tag {
                                    emit.push_str(candidate);
                                } else {
                                    self.invalid_tags.push(candidate.to_string());
                                    self.stripped += 1;
                                }
                                cursor += candidate.len();
                                continue;
                            }
                        }
                        // A bracket that is NOT a tag: emit verbatim.
                        emit.push_str(candidate);
                        cursor += candidate.len();
                        continue;
                    }
                    None => {
                        // No closing bracket yet: if this could still
                        // become a tag, hold it pending; else emit.
                        if rest.len() < 15
                            && rest[1..].chars().all(|ch| ch == 'M' || ch.is_ascii_digit())
                        {
                            self.pending = rest.to_string();
                            return emit;
                        }
                        emit.push_str(rest);
                        cursor = bytes.len();
                        continue;
                    }
                }
            }
            let next = buffer[cursor + 1..]
                .find('[')
                .map(|offset| cursor + 1 + offset)
                .unwrap_or(bytes.len());
            emit.push_str(&buffer[cursor..next]);
            cursor = next;
        }
        emit
    }

    /// Flush any held-back partial tag (stream ended mid-tag) and report
    /// the invalid tags seen.
    pub fn finish(mut self) -> (String, Vec<String>) {
        let pending = std::mem::take(&mut self.pending);
        (pending, self.invalid_tags)
    }

    /// Number of stripped invalid tags so far.
    pub fn stripped(&self) -> usize {
        self.stripped
    }
}

// ---------------------------------------------------------------------------
// Cross-boundary payloads + verifier handle (PSD 4.1)
// ---------------------------------------------------------------------------

/// A fully-framed answer prompt (PSD 6.2 qa manager payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPrompt {
    /// Canonical mode name (`ask`/`decisions`/`timeline`/`summary`).
    pub mode: String,
    /// System turn: mode instructions + citation rules.
    pub system: String,
    /// User turn: mode framing + `<slack_transcript>` block + question.
    pub user: String,
    /// The transcript summary (max valid tag; drawer jump targets).
    pub transcript: TranscriptLite,
}

/// Cross-boundary transcript summary (core-testable, no widget deps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptLite {
    /// Highest valid `[Mx]` index — the verifier's acceptance range.
    pub max_tag: usize,
}

impl TranscriptLite {
    pub fn empty() -> Self {
        Self { max_tag: 0 }
    }

    pub fn from(transcript: &Transcript) -> Self {
        Self {
            max_tag: transcript.max_tag,
        }
    }
}

/// UTC `YYYY-MM-DD` label for a chunk ts window (chunker-calendar math).
pub fn utc_date_label(start_ts_ms: i64) -> String {
    let days = start_ts_ms.div_euclid(86_400_000);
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

/// Type-erased citation-verifier handle (PSD 4.1, tasks.json `P4-02`) —
/// feature-level `shared/` so the manager survives subfeature
/// removability (PSD 8.2).
#[derive(Clone)]
pub struct CitationVerifierHandle {
    /// `(&workspace_id, &[chunk_id], &[(chunk_id, date_label)])` → framed
    /// transcript (deterministic `[Mx]` tagging, `<slack_transcript>`).
    pub build_transcript: Arc<
        dyn Fn(
                &str,
                &[i64],
                &[(i64, String)],
            ) -> futures::future::BoxFuture<'static, Result<Transcript, String>>
            + Send
            + Sync,
    >,
    /// `(&answer, max_tag)` → verification (invalid tags stripped+flagged).
    pub verify: Arc<
        dyn Fn(&str, usize) -> futures::future::BoxFuture<'static, Verification> + Send + Sync,
    >,
    /// `(max_tag)` → a fresh streaming scanner for the answer stream.
    pub stream_scanner: Arc<
        dyn Fn(usize) -> futures::future::BoxFuture<'static, CitationStream> + Send + Sync,
    >,
}
