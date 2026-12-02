//! Embedding + cosine primitives of the `intelligence` feature (PSD 7,
//! tasks.json `P5-02`/`P5-04`).
//!
//! Feature-level `shared` home so BOTH subfeatures (the extractor's
//! superseding and the timelines clustering) use one implementation
//! without sibling-subfeature imports (PSD 8.2).
//!
//! A new extraction SUPERSEDES an older still-valid item of the same
//! kind when their statement embeddings have **cosine > 0.80** (the PSD
//! threshold): the old row gets `valid_until_ms` + `superseded_by`
//! (transaction time), while its `valid_from_ms` stays — the bitemporal
//! pair. Embeddings come from an [`Embedder`]; the production bridge is
//! injected when a vector backend is available, otherwise the
//! deterministic local [`LocalHashEmbedder`] keeps superseding working
//! offline (bag-of-words → 256-dim L2-normalized).

/// One embedding source. Deterministic + cheap so tests are exact.
pub trait Embedder: Send + Sync {
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Local deterministic embedder: hashed bag-of-words, 256 dims,
/// L2-normalized. Similar phrasings land close (cosine > 0.8); unrelated
/// texts are near-orthogonal.
pub struct LocalHashEmbedder;

const DIM: usize = 256;

/// Function words dilute the cosine (they appear in EVERY sentence);
/// content-token similarity is what "same statement, rephrased" means.
const STOPWORDS: [&str; 12] = [
    "the", "a", "an", "and", "or", "of", "to", "is", "on", "for", "in", "with",
];

/// Light suffix stripping so stay/stays and schedule/scheduled hash
/// together (a real neural embedder handles this morphologically).
fn normalize_token(raw: &str) -> Option<String> {
    let token = raw
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_lowercase();
    if token.len() < 2 || STOPWORDS.contains(&token.as_str()) {
        return None;
    }
    let mut token = token;
    for suffix in ["ing", "ed", "s"] {
        if token.len() > 4 && token.ends_with(suffix) {
            token.truncate(token.len() - suffix.len());
            break;
        }
    }
    Some(token)
}

impl Embedder for LocalHashEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; DIM];
        for token in text.split_whitespace() {
            let Some(token) = normalize_token(token) else {
                continue;
            };
            // FNV-1a 32-bit over the normalized token.
            let mut hash: u32 = 0x811c9dc5;
            for byte in token.as_bytes() {
                hash ^= u32::from(*byte);
                hash = hash.wrapping_mul(0x01000193);
            }
            vector[(hash as usize) % DIM] += 1.0;
        }
        let norm = vector
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        if norm > f32::EPSILON {
            for value in &mut vector {
                *value /= norm;
            }
        }
        vector
    }
}

/// Cosine similarity of two vectors (both assumed same-length; returns
/// 0.0 for degenerate inputs).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| x * y)
        .sum();
    let norm_a = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a <= f32::EPSILON || norm_b <= f32::EPSILON {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}

/// PSD 7 superseding threshold.
pub const SUPERSEDE_COSINE: f32 = 0.80;

/// Should `new_text` supersede `existing_text`? (cosine > 0.80)
pub fn should_supersede(
    embedder: &dyn Embedder,
    new_text: &str,
    existing_text: &str,
) -> bool {
    cosine(&embedder.embed(new_text), &embedder.embed(existing_text)) > SUPERSEDE_COSINE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_supersedes() {
        let embedder = LocalHashEmbedder;
        let text = "Stay on Postgres 16 through the Q4 freeze; schedule the PG 17 upgrade for January 18";
        assert!(should_supersede(&embedder, text, text));
        // Self-cosine is exactly 1.0.
        assert!((cosine(&embedder.embed(text), &embedder.embed(text)) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn rephrased_statements_supersede() {
        let embedder = LocalHashEmbedder;
        let old = "stay on postgres 16 through the q4 freeze and schedule the upgrade for january";
        let new = "postgres 16 stays through the q4 freeze; the pg 17 upgrade is scheduled for january";
        assert!(
            should_supersede(&embedder, new, old),
            "same vocabulary reshuffled stays above the threshold"
        );
    }

    #[test]
    fn unrelated_statements_do_not_supersede() {
        let embedder = LocalHashEmbedder;
        let old = "stay on postgres 16 through the q4 freeze";
        let new = "the design review for the mobile nav moved to thursday";
        assert!(!should_supersede(&embedder, new, old));
    }

    #[test]
    fn cosine_handles_degenerate_inputs() {
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[0.0; 8], &[1.0; 8]), 0.0);
        assert_eq!(cosine(&[1.0, 0.0], &[1.0, 2.0, 3.0]), 0.0, "length mismatch");
    }

    #[test]
    fn embedder_is_deterministic_and_normalized() {
        let embedder = LocalHashEmbedder;
        let first = embedder.embed("kubernetes rollout");
        let second = embedder.embed("kubernetes rollout");
        assert_eq!(first, second);
        let norm = first.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "L2-normalized");
        assert_eq!(first.len(), 256);
    }
}
