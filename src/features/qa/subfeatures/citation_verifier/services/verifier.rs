//! `[Mx]` citation verification (PSD 6.2, tasks.json `P4-02`).
//!
//! Thin re-export module: the implementation lives in the feature-level
//! `shared` (one path for services, manager, and tests — the codegen
//! mounts subfeature internals under `module`).

pub use crate::features::qa::shared::{verify_answer, CitationStream, Verification};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_tags_survive_invalid_are_stripped_and_flagged() {
        let answer = "Per [M1] the rollout started. See also [M3] and [M99]. Done [M] here.";
        let verification = verify_answer(answer, 3);
        assert_eq!(
            verification.text,
            "Per [M1] the rollout started. See also [M3] and . Done [M] here."
        );
        assert_eq!(verification.invalid_tags, vec!["[M99]".to_string()]);
        assert_eq!(verification.stripped, 1);
    }

    #[test]
    fn zero_and_out_of_range_tags_are_invalid() {
        let verification = verify_answer("[M0] nothing [M4] beyond [M2] ok", 3);
        assert_eq!(verification.text, " nothing beyond [M2] ok");
        assert_eq!(
            verification.invalid_tags,
            vec!["[M0]".to_string(), "[M4]".to_string()]
        );
    }

    #[test]
    fn max_tag_zero_accepts_no_citations() {
        let verification = verify_answer("[M1] alone", 0);
        assert_eq!(verification.text, " alone");
        assert_eq!(verification.invalid_tags, vec!["[M1]".to_string()]);
    }

    #[test]
    fn streaming_holds_partial_tags_across_token_boundaries() {
        let mut stream = CitationStream::new(3);
        // "[M1" split across three feeds, then resolved.
        let out = stream.feed("rollout per [M");
        assert_eq!(out, "rollout per ", "partial tag held back");
        let out = stream.feed("1");
        assert_eq!(out, "", "still pending");
        let out = stream.feed("] done");
        assert_eq!(out, "[M1] done", "valid tag emitted whole");
        let (tail, invalid) = stream.finish();
        assert_eq!(tail, "");
        assert!(invalid.is_empty());
    }

    #[test]
    fn streaming_strips_invalid_tags_immediately() {
        let mut stream = CitationStream::new(2);
        let out = stream.feed("cite [M55] now");
        assert_eq!(out, "cite  now");
        assert_eq!(stream.stripped(), 1);
        let (_, invalid) = stream.finish();
        assert_eq!(invalid, vec!["[M55]".to_string()]);
    }

    #[test]
    fn streaming_passes_brackets_that_are_not_tags() {
        let mut stream = CitationStream::new(3);
        let out = stream.feed("array[0] and [M2] ok [xyz] end");
        assert_eq!(out, "array[0] and [M2] ok [xyz] end");
        let (_, invalid) = stream.finish();
        assert!(invalid.is_empty());
    }

    #[test]
    fn streaming_finish_flushes_an_unclosed_partial() {
        let mut stream = CitationStream::new(3);
        stream.feed("ended mid [M1");
        let (tail, _) = stream.finish();
        assert_eq!(tail, "[M1", "partial tag flushed verbatim");
    }
}
