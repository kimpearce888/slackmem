//! Embedding backends for the `search.vector_usearch` subfeature (PSD 6.2
//! subfeature 2, tasks.json `P3-03`).
//!
//! * [`EmbeddingBackend`] — the engine boundary: batched text → fixed-width
//!   L2-normalized vectors. Every downstream piece (HNSW indexing, commit
//!   bookkeeping, retrieval) is backend-agnostic, which keeps the whole
//!   pipeline unit-testable without the 1.2 GB model.
//! * [`FastembedBackend`] — the production engine: in-process fastembed
//!   7.8.0 running `Qwen/Qwen3-Embedding-0.6B` via the
//!   `try_new_from_user_defined` ONNX path (PSD 5.1 lock intent — Qwen3
//!   models are resolved at RUNTIME, no `qwen3-text` cargo feature), with
//!   **MRL 512-dim truncation + L2 renormalization**. Model files resolve
//!   from a local `model_dir` first (operator-provided weights) and fall
//!   back to the Hugging Face Hub download (`hf-hub 0.5`, ureq/rustls —
//!   the locked security posture).
//! * [`DeterministicBackend`] — offline test engine (hash-derived unit
//!   vectors; exact text → identical vector), so the full
//!   embed→index→persist→commit pipeline is exercised deterministically.

use std::path::PathBuf;

/// One embedding engine (PSD 6.2 subfeature 2). Vectors are expected
/// ready-to-index: fixed width, L2-normalized.
pub trait EmbeddingBackend: Send {
    /// Embed one batch of texts, preserving order.
    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;

    /// Human-readable engine identity (logs, diagnostics).
    fn model_tag(&self) -> String;
}

/// L2-normalize in place (PSD 6.2: cosine geometry, unit length).
pub fn l2_normalize(vector: &mut [f32]) {
    let norm: f32 = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for value in vector.iter_mut() {
            *value /= norm;
        }
    }
}

/// PSD 6.2 locked MRL width for Qwen3-Embedding-0.6B.
pub const MRL_DIMENSIONS: usize = 512;
/// Locked Qwen3 embedding repository (PSD 5.1 / 6.2).
pub const QWEN3_EMBEDDING_REPO: &str = "Qwen/Qwen3-Embedding-0.6B";

/// Production engine: fastembed 7.8.0 + Qwen3-Embedding-0.6B, loaded
/// lazily on first use (weights are heavy; construction must stay cheap).
///
/// The ONNX inference stack (`fastembed/onnx` → ort) is deliberately NOT
/// part of the locked default build (PSD 5.1 kept `ort` out of the
/// dependency graph; the ort build needs network-fetched prebuilt
/// binaries). It ships behind the cargo feature `embed-onnx`; without it
/// this engine reports a graceful-unavailable error and the PSD 6.2
/// fallback (pure FTS5) holds — semantic_vector is optional/removable.
pub struct FastembedBackend {
    // Read only by the embed-onnx engine path; dead without the feature.
    #[cfg_attr(not(feature = "embed-onnx"), allow(dead_code))]
    model_dir: PathBuf,
    hf_repo: String,
    #[cfg(feature = "embed-onnx")]
    inner: Option<fastembed::TextEmbedding>,
}

impl FastembedBackend {
    pub fn new(model_dir: PathBuf, hf_repo: impl Into<String>) -> Self {
        Self {
            model_dir,
            hf_repo: hf_repo.into(),
            #[cfg(feature = "embed-onnx")]
            inner: None,
        }
    }

    /// Resolve the four model files (local dir first, then the Hub) and
    /// build the in-process ONNX engine (embed-onnx feature only).
    #[cfg(feature = "embed-onnx")]
    fn load(&mut self) -> Result<(), String> {
        if self.inner.is_some() {
            return Ok(());
        }
        let (onnx, tokenizer, config, special_tokens, tokenizer_config) = self.resolve_files()?;
        let model = fastembed::UserDefinedEmbeddingModel::new(
            onnx,
            fastembed::TokenizerFiles {
                tokenizer_file: tokenizer,
                config_file: config,
                special_tokens_map_file: special_tokens,
                tokenizer_config_file: tokenizer_config,
            },
        );
        let options = fastembed::InitOptionsUserDefined::new(model);
        let engine = fastembed::TextEmbedding::try_new_from_user_defined(options)
            .map_err(|err| format!("fastembed Qwen3 load failed: {err}"))?;
        self.inner = Some(engine);
        Ok(())
    }

    #[cfg(feature = "embed-onnx")]
    fn resolve_files(&self) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>), String> {
        let names = [
            "model.onnx",
            "tokenizer.json",
            "config.json",
            "special_tokens_map.json",
            "tokenizer_config.json",
        ];
        // Operator-provided weights win (offline-first).
        if self.model_dir.is_dir() {
            let mut bytes = Vec::with_capacity(names.len());
            for name in names {
                let path = self.model_dir.join(name);
                let data = std::fs::read(&path)
                    .map_err(|err| format!("model file {} unreadable: {err}", path.display()))?;
                bytes.push(data);
            }
            let mut iter = bytes.into_iter();
            return Ok((
                iter.next().unwrap_or_default(),
                iter.next().unwrap_or_default(),
                iter.next().unwrap_or_default(),
                iter.next().unwrap_or_default(),
                iter.next().unwrap_or_default(),
            ));
        }
        // Hub fallback (hf-hub 0.5, ureq/rustls — locked posture).
        let api = hf_hub::api::sync::Api::new().map_err(|err| format!("hf hub init: {err}"))?;
        let repo = api.model(self.hf_repo.clone());
        let mut fetched = Vec::with_capacity(names.len());
        for name in names {
            let cached = repo
                .get(name)
                .map_err(|err| format!("hf download {name} failed: {err}"))?;
            let data = std::fs::read(&cached)
                .map_err(|err| format!("hf cache read {name} failed: {err}"))?;
            fetched.push(data);
        }
        let mut iter = fetched.into_iter();
        Ok((
            iter.next().unwrap_or_default(),
            iter.next().unwrap_or_default(),
            iter.next().unwrap_or_default(),
            iter.next().unwrap_or_default(),
            iter.next().unwrap_or_default(),
        ))
    }
}

impl EmbeddingBackend for FastembedBackend {
    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        #[cfg(feature = "embed-onnx")]
        {
            self.load()?;
            let engine = self
                .inner
                .as_mut()
                .expect("load() guarantees the engine");
            let embeddings = engine
                .embed(texts.to_vec(), Some(64))
                .map_err(|err| format!("fastembed embed failed: {err}"))?;
            // MRL 512-dim truncation + L2 renormalization (PSD 6.2).
            return Ok(embeddings
                .into_iter()
                .map(|mut vector| {
                    vector.truncate(MRL_DIMENSIONS);
                    l2_normalize(&mut vector);
                    vector
                })
                .collect());
        }
        #[cfg(not(feature = "embed-onnx"))]
        {
            let _ = texts;
            Err(
                "fastembed ONNX engine not compiled (PSD 6.2 optional subfeature —                  enable the cargo feature `embed-onnx` and provision                  Qwen/Qwen3-Embedding-0.6B weights)"
                    .into(),
            )
        }
    }

    fn model_tag(&self) -> String {
        format!("fastembed:{}", self.hf_repo)
    }
}

/// Offline test engine: deterministic hash-derived unit vectors. Identical
/// text always yields the identical vector, so seeded chunks can be
/// re-found exactly through the HNSW index.
pub struct DeterministicBackend;

impl EmbeddingBackend for DeterministicBackend {
    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut vector = vec![0f32; MRL_DIMENSIONS];
                for (index, byte) in text.as_bytes().iter().cycle().take(MRL_DIMENSIONS).enumerate()
                {
                    vector[index] = (*byte as f32 / 127.5) - 1.0;
                }
                l2_normalize(&mut vector);
                vector
            })
            .collect())
    }

    fn model_tag(&self) -> String {
        "deterministic-test-hash".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_backend_is_stable_and_normalized() {
        let mut backend = DeterministicBackend;
        let a = backend
            .embed_batch(&["kubernetes rollout postmortem".to_string()])
            .expect("embed");
        let b = backend
            .embed_batch(&["kubernetes rollout postmortem".to_string()])
            .expect("embed");
        assert_eq!(a[0].len(), MRL_DIMENSIONS);
        assert_eq!(a[0], b[0], "identical text -> identical vector");
        let norm: f32 = a[0].iter().map(|value| value * value).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "unit length");
    }

    #[test]
    fn different_texts_embed_differently() {
        let mut backend = DeterministicBackend;
        let vectors = backend
            .embed_batch(&[
                "design critique for onboarding flow".to_string(),
                "kubernetes networking deep dive".to_string(),
            ])
            .expect("embed");
        assert_ne!(vectors[0], vectors[1]);
    }
}
