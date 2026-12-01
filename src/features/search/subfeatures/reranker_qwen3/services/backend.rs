//! Reranking backends for the `search.reranker_qwen3` subfeature (PSD 6.2,
//! tasks.json `P4-01`).
//!
//! * [`RerankBackend`] — the engine boundary: `(query, candidates)` → one
//!   relevance score per candidate. Every downstream rule (0.25 abstention
//!   threshold, Memory Window budgeting, chronological re-sort) is
//!   backend-agnostic, keeping the pipeline unit-testable without the
//!   model.
//! * [`FastembedReranker`] — the production engine: in-process fastembed
//!   7.8.0 `Qwen/Qwen3-Reranker-0.6B` via the user-defined ONNX path
//!   (runtime resolution — same locked-spec intent as P3-03; local model
//!   dir first, Hugging Face Hub fallback). Gated behind the `embed-onnx`
//!   cargo feature like the embedding engine; without it the engine
//!   reports a graceful-unavailable error and the manager falls back to
//!   plain RRF order.
//! * [`DeterministicReranker`] — offline test engine: byte-pattern
//!   mismatch fraction (identical text → 1.0, unrelated text → ≈0).

/// One reranking engine (PSD 6.2 subfeature 3). Scores are unbounded
/// floats; the service applies the PSD 0.25 abstention threshold.
pub trait RerankBackend: Send {
    /// Score one query against each candidate text, preserving order.
    fn rerank(&mut self, query: &str, candidates: &[String]) -> Result<Vec<f32>, String>;

    /// Human-readable engine identity (logs, diagnostics).
    fn model_tag(&self) -> String;
}

/// Locked Qwen3 reranker repository (PSD 5.1 / 6.2).
pub const QWEN3_RERANKER_REPO: &str = "Qwen/Qwen3-Reranker-0.6B";

/// Production engine: fastembed 7.8.0 + Qwen3-Reranker-0.6B, loaded
/// lazily on first use (same shape as P3-03's FastembedBackend).
pub struct FastembedReranker {
    // Read only by the embed-onnx engine path; dead without the feature.
    #[cfg_attr(not(feature = "embed-onnx"), allow(dead_code))]
    model_dir: std::path::PathBuf,
    hf_repo: String,
    #[cfg(feature = "embed-onnx")]
    inner: Option<fastembed::TextReranking>,
}

impl FastembedReranker {
    pub fn new(model_dir: std::path::PathBuf, hf_repo: impl Into<String>) -> Self {
        Self {
            model_dir,
            hf_repo: hf_repo.into(),
            #[cfg(feature = "embed-onnx")]
            inner: None,
        }
    }

    /// Resolve the model files (local dir first, then the Hub) and build
    /// the in-process ONNX engine (embed-onnx feature only).
    #[cfg(feature = "embed-onnx")]
    fn load(&mut self) -> Result<(), String> {
        if self.inner.is_some() {
            return Ok(());
        }
        let names = [
            "model.onnx",
            "tokenizer.json",
            "config.json",
            "special_tokens_map.json",
            "tokenizer_config.json",
        ];
        let resolve_local = self.model_dir.is_dir();
        let mut bytes = Vec::with_capacity(names.len());
        if resolve_local {
            for name in names {
                let path = self.model_dir.join(name);
                let data = std::fs::read(&path)
                    .map_err(|err| format!("model file {} unreadable: {err}", path.display()))?;
                bytes.push(data);
            }
        } else {
            let api =
                hf_hub::api::sync::Api::new().map_err(|err| format!("hf hub init: {err}"))?;
            let repo = api.model(self.hf_repo.clone());
            for name in names {
                let cached = repo
                    .get(name)
                    .map_err(|err| format!("hf download {name} failed: {err}"))?;
                let data = std::fs::read(&cached)
                    .map_err(|err| format!("hf cache read {name} failed: {err}"))?;
                bytes.push(data);
            }
        }
        let mut iter = bytes.into_iter();
        let model = fastembed::UserDefinedRerankingModel::new(
            iter.next().unwrap_or_default(),
            fastembed::TokenizerFiles {
                tokenizer_file: iter.next().unwrap_or_default(),
                config_file: iter.next().unwrap_or_default(),
                special_tokens_map_file: iter.next().unwrap_or_default(),
                tokenizer_config_file: iter.next().unwrap_or_default(),
            },
        );
        let options = fastembed::RerankInitOptionsUserDefined::new();
        let engine = fastembed::TextReranking::try_new_from_user_defined(model, options)
            .map_err(|err| format!("fastembed Qwen3 reranker load failed: {err}"))?;
        self.inner = Some(engine);
        Ok(())
    }
}

impl RerankBackend for FastembedReranker {
    fn rerank(&mut self, query: &str, candidates: &[String]) -> Result<Vec<f32>, String> {
        #[cfg(feature = "embed-onnx")]
        {
            self.load()?;
            let engine = self.inner.as_mut().expect("load() guarantees the engine");
            let results = engine
                .rerank(query, candidates.to_vec(), false, None)
                .map_err(|err| format!("fastembed rerank failed: {err}"))?;
            // RerankResult { index, score } — restore candidate order.
            let mut scores = vec![0f32; candidates.len()];
            for result in results {
                scores[result.index] = result.score;
            }
            return Ok(scores);
        }
        #[cfg(not(feature = "embed-onnx"))]
        {
            let _ = (query, candidates);
            Err(
                "fastembed ONNX reranker not compiled (PSD 6.2 optional subfeature — \
                 enable the cargo feature `embed-onnx` and provision \
                 Qwen/Qwen3-Reranker-0.6B weights)"
                    .into(),
            )
        }
    }

    fn model_tag(&self) -> String {
        format!("fastembed:{}", self.hf_repo)
    }
}

/// Offline test engine: byte-pattern mismatch fraction. Identical text
/// scores exactly 1.0; unrelated texts score near 0 — deterministic and
/// monotone for the pipeline tests.
pub struct DeterministicReranker;

impl RerankBackend for DeterministicReranker {
    fn rerank(&mut self, query: &str, candidates: &[String]) -> Result<Vec<f32>, String> {
        const SAMPLE: usize = 512;
        let query_bytes: Vec<u8> = query.as_bytes().iter().cycle().take(SAMPLE).copied().collect();
        Ok(candidates
            .iter()
            .map(|candidate| {
                let candidate_bytes: Vec<u8> = candidate
                    .as_bytes()
                    .iter()
                    .cycle()
                    .take(SAMPLE)
                    .copied()
                    .collect();
                let mismatches = query_bytes
                    .iter()
                    .zip(&candidate_bytes)
                    .filter(|(q, c)| q != c)
                    .count();
                1.0 - mismatches as f32 / SAMPLE as f32
            })
            .collect())
    }

    fn model_tag(&self) -> String {
        "deterministic-test-mismatch".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_scores_one_unrelated_scores_low() {
        let mut backend = DeterministicReranker;
        let scores = backend
            .rerank(
                "kubernetes rollout postmortem",
                &[
                    "kubernetes rollout postmortem".to_string(),
                    "design critique for onboarding flow".to_string(),
                ],
            )
            .expect("rerank");
        assert!((scores[0] - 1.0).abs() < f32::EPSILON, "exact match -> 1.0");
        assert!(
            scores[1] < 0.25,
            "unrelated text below the abstention threshold: {}",
            scores[1]
        );
    }
}
