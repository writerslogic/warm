// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use napi_derive::napi;

use crate::EmbeddingSpace;

#[napi(object)]
pub struct WarmConfigJs {
    /// Create a schema-7 store for native vector records; existing older stores require an offline upgrade.
    pub vector_records: Option<bool>,
    pub embedding_model: Option<String>,
    pub embedding_revision: Option<String>,
    pub embedding_dimensions: Option<u32>,
    /// Opt-in normalized graph prefix; supply together with vectorRerankCandidates.
    pub vector_candidate_dimensions: Option<f64>,
    /// Full-vector rerank shortlist (1..=4096); must cover the requested k.
    pub vector_rerank_candidates: Option<f64>,
    /// Opt-in degree-64/build-500 graph with single-hop traversal; quality remains approximate.
    pub vector_high_recall: Option<bool>,
    pub nsg_max_degree: Option<u32>,
    pub nsg_ef_construction: Option<u32>,
    pub nsg_auto_threshold: Option<u32>,
    pub ivf_enabled: Option<bool>,
    pub ivf_n_clusters: Option<u32>,
    pub ivf_n_landmarks: Option<u32>,
    pub ivf_d_reduced: Option<u32>,
    pub ivf_n_probe: Option<u32>,
    pub ivf_auto_threshold: Option<u32>,
    pub shard_enabled: Option<bool>,
    pub shard_count: Option<u32>,
    pub shard_auto_threshold: Option<u32>,
    pub shard_target_size: Option<u32>,
    pub component_similarity_threshold: Option<f64>,
    pub component_max_neighbors: Option<u32>,
    pub concept_similarity_threshold: Option<f64>,
    pub concept_min_cluster_size: Option<u32>,
    pub diffusion_steps: Option<u32>,
    pub diffusion_sigma_max: Option<f64>,
    pub diffusion_sigma_min: Option<f64>,
    pub diffusion_step_size: Option<f64>,
    pub diffusion_n_langevin: Option<u32>,
    pub signing_enabled: Option<bool>,
    pub signing_key_path: Option<String>,
    pub master_key_path: Option<String>,
    /// Zero and sync every file the engine store retires before unlinking it, at every
    /// compaction and checkpoint. Off by default.
    pub scrub_every_compaction: Option<bool>,
    /// Set false for a plaintext store or true to require encryption. Omit to use the store's recorded mode or the creation default.
    pub encryption_enabled: Option<bool>,
    pub encryption_passphrase: Option<String>,
    pub encryption_passphrase_env: Option<String>,
    pub audit_enabled: Option<bool>,
    pub dp_enabled: Option<bool>,
    pub dp_epsilon: Option<f64>,
    pub meaning_enabled: Option<bool>,
    pub meaning_beta: Option<f64>,
    pub meaning_max_fanout: Option<u32>,
    pub meaning_auto_decompose: Option<bool>,
    pub meaning_max_hop_depth: Option<u32>,
    pub cognition_enabled: Option<bool>,
    pub cognition_interval_secs: Option<u32>,
    pub cognition_min_pattern_freq: Option<u32>,
    pub cognition_min_abstraction_members: Option<u32>,
    pub cognition_min_hypothesis_confidence: Option<f64>,
}

impl WarmConfigJs {
    pub(super) fn into_config(self) -> anyhow::Result<crate::core::config::WarmConfig> {
        use crate::core::config::*;
        let vector_candidates = match (
            self.vector_candidate_dimensions,
            self.vector_rerank_candidates,
        ) {
            (None, None) => None,
            (Some(dimensions), Some(rerank_candidates)) => {
                anyhow::ensure!(
                    dimensions.is_finite()
                        && dimensions.fract() == 0.0
                        && (1.0..=65536.0).contains(&dimensions),
                    "vectorCandidateDimensions must be an integer in 1..=65536"
                );
                anyhow::ensure!(
                    rerank_candidates.is_finite()
                        && rerank_candidates.fract() == 0.0
                        && (1.0..=4096.0).contains(&rerank_candidates),
                    "vectorRerankCandidates must be an integer in 1..=4096"
                );
                Some(VectorCandidateConfig {
                    dimensions: dimensions as usize,
                    rerank_candidates: rerank_candidates as usize,
                })
            }
            _ => anyhow::bail!(
                "vectorCandidateDimensions and vectorRerankCandidates must be supplied together"
            ),
        };
        let mut cfg = WarmConfig {
            vector_records: self.vector_records.unwrap_or(false),
            vector_candidates,
            vector_high_recall: self.vector_high_recall.unwrap_or(false),
            scrub_every_compaction: self.scrub_every_compaction.unwrap_or(false),
            ..WarmConfig::default()
        };
        if self.embedding_model.is_some()
            || self.embedding_revision.is_some()
            || self.embedding_dimensions.is_some()
        {
            cfg.embedding_space = Some(EmbeddingSpace {
                model: self.embedding_model.unwrap_or_default(),
                revision: self.embedding_revision.unwrap_or_default(),
                dimensions: self.embedding_dimensions.unwrap_or_default() as usize,
                normalization: "l2".into(),
                metric: "cosine".into(),
            });
        }
        if let Some(v) = self.nsg_max_degree {
            cfg.nsg.max_degree = v as usize;
        }
        if let Some(v) = self.nsg_ef_construction {
            cfg.nsg.ef_construction = v as usize;
        }
        if let Some(v) = self.nsg_auto_threshold {
            cfg.nsg.auto_threshold = v as usize;
        }
        if let Some(v) = self.ivf_enabled {
            cfg.ivf.enabled = v;
        }
        if let Some(v) = self.ivf_n_clusters {
            cfg.ivf.n_clusters = v as usize;
        }
        if let Some(v) = self.ivf_n_landmarks {
            cfg.ivf.n_landmarks = v as usize;
        }
        if let Some(v) = self.ivf_d_reduced {
            cfg.ivf.d_reduced = v as usize;
        }
        if let Some(v) = self.ivf_n_probe {
            cfg.ivf.n_probe = v as usize;
        }
        if let Some(v) = self.ivf_auto_threshold {
            cfg.ivf.auto_threshold = v as usize;
        }
        if let Some(v) = self.shard_enabled {
            cfg.shard.enabled = v;
        }
        if let Some(v) = self.shard_count {
            cfg.shard.shard_count = v as usize;
        }
        if let Some(v) = self.shard_auto_threshold {
            cfg.shard.auto_threshold = v as usize;
        }
        if let Some(v) = self.shard_target_size {
            cfg.shard.target_shard_size = v as usize;
        }
        if let Some(v) = self.component_similarity_threshold {
            cfg.query.component_similarity_threshold = v;
        }
        if let Some(v) = self.component_max_neighbors {
            cfg.query.component_max_neighbors = v;
        }
        if let Some(v) = self.concept_similarity_threshold {
            cfg.concepts.similarity_threshold = v;
        }
        if let Some(v) = self.concept_min_cluster_size {
            cfg.concepts.min_cluster_size = v as usize;
        }
        if let Some(v) = self.diffusion_steps {
            cfg.diffusion.steps = v as usize;
        }
        if let Some(v) = self.diffusion_sigma_max {
            cfg.diffusion.sigma_max = v;
        }
        if let Some(v) = self.diffusion_sigma_min {
            cfg.diffusion.sigma_min = v;
        }
        if let Some(v) = self.diffusion_step_size {
            cfg.diffusion.step_size = v;
        }
        if let Some(v) = self.diffusion_n_langevin {
            cfg.diffusion.n_langevin = v as usize;
        }
        if let Some(v) = self.signing_enabled {
            cfg.security.signing_enabled = v;
        }
        if let Some(v) = self.signing_key_path {
            cfg.security.key_path = Some(v);
        }
        if let Some(v) = self.master_key_path {
            cfg.security.master_key_file = Some(v);
        }
        if let Some(v) = self.encryption_enabled {
            cfg.security.encryption_enabled = v;
            cfg.security.plaintext = !v;
        }
        if let Some(v) = self.encryption_passphrase {
            cfg.security.encryption_passphrase = Some(v);
        }
        if let Some(v) = self.encryption_passphrase_env {
            cfg.security.encryption_passphrase_env = Some(v);
        }
        if let Some(v) = self.audit_enabled {
            cfg.security.audit_enabled = v;
        }
        if let Some(v) = self.dp_enabled {
            cfg.privacy.dp_enabled = v;
        }
        if let Some(v) = self.dp_epsilon {
            cfg.privacy.epsilon = v;
        }
        if let Some(v) = self.meaning_enabled {
            cfg.meaning.enabled = v;
        }
        if let Some(v) = self.meaning_beta {
            cfg.meaning.beta = v;
        }
        if let Some(v) = self.meaning_max_fanout {
            cfg.meaning.algebraic_max_fanout = v as usize;
        }
        if let Some(v) = self.meaning_auto_decompose {
            cfg.meaning.auto_decompose = v;
        }
        if let Some(v) = self.meaning_max_hop_depth {
            cfg.meaning.max_hop_depth = v as usize;
        }
        if let Some(v) = self.cognition_enabled {
            cfg.cognition.enabled = v;
        }
        if let Some(v) = self.cognition_interval_secs {
            cfg.cognition.interval_secs = v as u64;
        }
        if let Some(v) = self.cognition_min_pattern_freq {
            cfg.cognition.min_pattern_freq = v as usize;
        }
        if let Some(v) = self.cognition_min_abstraction_members {
            cfg.cognition.min_abstraction_members = v as usize;
        }
        if let Some(v) = self.cognition_min_hypothesis_confidence {
            cfg.cognition.min_hypothesis_confidence = v;
        }
        Ok(cfg)
    }
}
