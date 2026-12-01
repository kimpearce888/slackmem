//! Mode templates for the QA pipeline (PSD 6.2, tasks.json `P4-02`).
//!
//! Thin re-export module: `QaMode` lives in the feature-level `shared`.

pub use crate::features::qa::shared::QaMode;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_case_insensitive_with_ask_default() {
        assert_eq!(QaMode::parse("Timeline"), QaMode::Timeline);
        assert_eq!(QaMode::parse("  DECISIONS "), QaMode::Decisions);
        assert_eq!(QaMode::parse("summary"), QaMode::Summary);
        assert_eq!(QaMode::parse("whatever"), QaMode::Ask);
        assert_eq!(QaMode::parse(""), QaMode::Ask);
    }

    #[test]
    fn every_mode_has_instructions_and_framing() {
        for mode in [QaMode::Ask, QaMode::Decisions, QaMode::Timeline, QaMode::Summary] {
            assert!(!mode.system_instructions().is_empty());
            assert!(mode.system_instructions().contains("slack_transcript"));
            assert!(!mode.user_framing("kubernetes outage").is_empty());
            assert!(mode
                .user_framing("kubernetes outage")
                .contains("kubernetes outage"));
        }
    }
}
