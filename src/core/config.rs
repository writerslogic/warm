// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default)]
pub struct WarmConfig {
    /// Create a schema-7 store supporting native vector records. Older stores need an offline upgrade.
    pub vector_records: bool,
    pub text_encoder: super::encoding::TextEncoder,
    pub ivf: IVFConfig,
    pub nsg: NSGConfig,
    pub shard: ShardConfig,
    pub query: QueryConfig,
    pub concepts: ConceptsConfig,
    pub diffusion: DiffusionConfig,
    pub security: SecurityConfig,
    pub provenance: ProvenanceConfig,
    pub privacy: PrivacyConfig,
    pub meaning: MeaningConfig,
    pub cognition: CognitionConfig,
    pub hopfield: super::hopfield::HopfieldConfig,
    pub embedding_space: Option<super::schema::EmbeddingSpace>,
    /// Optional normalized-prefix graph candidates; stored embeddings remain full width.
    pub vector_candidates: Option<VectorCandidateConfig>,
    /// Opt-in degree-64/build-500 graph with single-hop traversal; quality remains approximate.
    pub vector_high_recall: bool,
    pub document_checkpoint: DocumentCheckpointConfig,
    /// Zero and sync every file the engine store retires before unlinking it: at every
    /// compaction and checkpoint, and when the text cache is replaced. A later purge then has
    /// no earlier copy it cannot reach, at the cost of writing as many zeros as the retired
    /// files hold. Applies while the store is open with it set; it is not recorded in the
    /// store. Off by default.
    pub scrub_every_compaction: bool,
    /// Lexical analyzer of a new store, recorded in its `store.json`; `None` takes the store's
    /// recorded one (the legacy analyzer for a new store). Reopening with another one fails.
    pub analyzer: Option<super::documents::Analyzer>,
    /// Options of the local embedder `TextEncoder::LocalEmbedV1` loads (default options when
    /// absent). Ignored by the other encoders.
    #[cfg(feature = "local-embed")]
    pub local_embed: Option<super::embed::EmbedOptions>,
    /// Bounds of one observation in the experience core, and whether form state is parsed
    /// from the accessibility-tree text observations carry.
    pub experience: super::experience::ExperienceConfig,
}

/// Opt-in graph candidate projection and the number of candidates fully reranked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VectorCandidateConfig {
    pub dimensions: usize,
    pub rerank_candidates: usize,
}

impl VectorCandidateConfig {
    pub(crate) fn validate(&self, space: &super::schema::EmbeddingSpace) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=space.dimensions).contains(&self.dimensions),
            "vector candidate dimensions must be 1..=embedding space dimensions"
        );
        anyhow::ensure!(
            (1..=4096).contains(&self.rerank_candidates),
            "vector rerank candidates must be 1..=4096"
        );
        Ok(())
    }
}

/// Journal checkpoints (`documents.ckpt`, see `docs/file-format/index.md`): a compaction
/// that writes the document store as one mapped file in place of the journal frames before it,
/// so a store opens by mapping it and serves unfiltered lexical queries from the mapping.
#[derive(Clone, Debug)]
pub struct DocumentCheckpointConfig {
    /// Write checkpoints. A store that has one opens from it either way: it is the store's data.
    pub enabled: bool,
    /// Journal bytes after the last checkpoint at or above which `flush` or closing the engine
    /// writes a new one: below it, replaying the frames is about as fast.
    pub min_journal_bytes: usize,
    /// Store chunk text in the checkpoint compressed (see `docs/file-format/index.md`), and
    /// cut the text cache file at close: the checkpoint is much smaller and a served hit decodes
    /// its block unless `text_cache_bytes` holds it. Off by default.
    pub compress_text: bool,
    /// Most bytes of decoded chunk text a store served from a checkpoint keeps for later hits (never
    /// more than the compression saves on that store). The
    /// checkpoint holds chunk text compressed, so a hit decodes a block; blocks decoded once stay
    /// here, first come first kept, until the budget is used. `0` decodes on every hit.
    pub text_cache_bytes: usize,
    /// Estimated resident bytes of the live lexical index at which ingest folds it into the
    /// store's checkpoint and drops it from memory (see `docs/file-format/index.md`,
    /// "Streaming folds"). The estimate counts postings and per-chunk records, so the process
    /// holds roughly this much more than its base footprint, not exactly this much. 0 never
    /// folds: the index then grows with the corpus until the engine closes. Folding applies
    /// to unencrypted lexical-only stores that take checkpoints, and not to a store of memory
    /// facts, whose history a fold would end.
    pub index_memory_budget: usize,
    /// A fold rewrites the whole checkpoint, so folding at a fixed budget does work quadratic
    /// in the corpus. Ingest therefore folds once the estimate reaches the larger of
    /// `index_memory_budget` and this fraction of the current checkpoint's size in bytes:
    /// the checkpoint then at most grows by a constant factor per fold and the number of
    /// rewrites is logarithmic in the corpus. 0 keeps the fixed budget.
    pub index_fold_fraction: f64,
    /// Let [`crate::core::WarmCore::compact`] renumber the document slots of a store that takes a
    /// checkpoint so that documents sharing terms sit together (recursive graph bisection), which
    /// shortens posting lists and speeds up conjunctions, phrases and pruned ranking. Results are
    /// unchanged. Only that explicit call reorders: folds, `flush`, closing, background jobs,
    /// warm-server's scheduled pass and snapshots never do. The compaction that reorders holds
    /// writers 3 to 5 times as long as one that does not (see `WarmCore::compact`). On by
    /// default; see `docs/file-format/index.md`, "Document order".
    pub reorder: bool,
    /// Most bytes the reorder of [`crate::core::WarmCore::compact`] may hold beyond a plain
    /// compaction, by the estimate it computes before it builds anything (its forward index is
    /// also capped at 2^28 pairs, 1 GiB). Over it, `compact` compacts without reordering and
    /// `WarmCore::last_reorder` reports `OverBudget`; `WarmCore::reorder_documents` reorders
    /// regardless. 2 GiB by default.
    pub reorder_memory_budget: usize,
    /// BM25 term-frequency saturation `k1` of the store: the constant the checkpoint's derived
    /// lexical tables (rank tables, union window bounds, direct frequency tables, champions,
    /// per-slot norms and pre-weighted lists) are built for when a checkpoint is written, and the
    /// default of a document search that sets no `bm25K1`. Finite and at least 0; 1.2 by default,
    /// which writes the same checkpoint bytes as before this option existed. A query that sets
    /// other constants is scored exactly but without the tables. Tables are built only for
    /// constants whose score is the plain saturation form (`k1 <= 1`, or the defaults).
    pub bm25_k1: f64,
    /// BM25 length normalization `b` of the store, in `[0, 1]`; see `bm25_k1`. 0.75 by default.
    pub bm25_b: f64,
}

impl DocumentCheckpointConfig {
    /// The store's BM25 constants, validated as a query's `bm25K1` and `bm25B` are.
    pub(crate) fn bm25(&self) -> anyhow::Result<super::documents::Bm25> {
        if self.bm25_k1.to_bits() == 1.2f64.to_bits() && self.bm25_b.to_bits() == 0.75f64.to_bits()
        {
            return Ok(super::documents::Bm25::DEFAULT);
        }
        super::documents::Bm25::new(self.bm25_k1, self.bm25_b)
    }
}

impl Default for DocumentCheckpointConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_journal_bytes: 256 << 10,
            compress_text: false,
            text_cache_bytes: 64 << 20,
            index_memory_budget: 64 << 20,
            index_fold_fraction: 20.0,
            reorder: true,
            reorder_memory_budget: 2 << 30,
            bm25_k1: 1.2,
            bm25_b: 0.75,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MeaningConfig {
    pub enabled: bool,
    pub beta: f64,
    pub algebraic_max_fanout: usize,
    pub auto_decompose: bool,
    pub max_hop_depth: usize,
    pub max_rule_depth: usize,
    pub idf_clip_factor: f64,
}

impl Default for MeaningConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            beta: 24.0,
            algebraic_max_fanout: 40,
            auto_decompose: false,
            max_hop_depth: 10,
            max_rule_depth: 10,
            idf_clip_factor: 3.0,
        }
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(not(test), derive(Default))]
pub struct SecurityConfig {
    pub signing_enabled: bool,
    pub key_path: Option<String>,
    /// Encrypt with a key derived from a passphrase (`encryption_passphrase` or
    /// `encryption_passphrase_env`). New stores are sealed under a random master key
    /// without setting this, whenever the `security` feature is compiled in.
    pub encryption_enabled: bool,
    /// Explicit opt-out of the default: a new store is written unencrypted. An existing store keeps the
    /// protection it was created with, so a plaintext store opens without this.
    pub plaintext: bool,
    /// Master key file of a default-encrypted store. Precedence: this path, then
    /// `WARM_MASTER_KEY_PATH` (`HMS_MASTER_KEY_PATH`), then `<store>/master.key`. Keeping it
    /// outside the store directory keeps a copy of the directory unreadable. It must name a
    /// file; a new store creates it (mode 0600 on Unix, parent directories included), and an
    /// existing store refuses a missing or different key.
    pub master_key_file: Option<String>,
    pub encryption_passphrase: Option<String>,
    /// Name of an environment variable containing the encryption passphrase.
    /// Prefer this over embedding a secret in application configuration.
    pub encryption_passphrase_env: Option<String>,
    pub audit_enabled: bool,
}

#[cfg(test)]
impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            signing_enabled: false,
            key_path: None,
            encryption_enabled: false,
            // The crate's own unit tests exercise engine mechanics (checkpoint layout, file
            // recovery) on plaintext stores; the encrypted default is covered by the
            // integration tests, which link the library without `cfg(test)`.
            plaintext: true,
            master_key_file: None,
            encryption_passphrase: None,
            encryption_passphrase_env: None,
            audit_enabled: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProvenanceConfig {
    pub enabled: bool,
    pub key_path: Option<String>,
    pub auto_sign: bool,
    pub status_list_url: Option<String>,
    #[cfg(feature = "provenance-scitt")]
    pub scitt_endpoint: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PrivacyConfig {
    /// Enable epsilon-differential privacy in bundle operations.
    pub dp_enabled: bool,
    /// Privacy budget epsilon. Smaller = more private, noisier.
    /// Typical range: 0.1 (strong) to 10.0 (weak).
    pub epsilon: f64,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            dp_enabled: false,
            epsilon: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueryConfig {
    pub component_similarity_threshold: f64,
    pub component_max_neighbors: u32,
}

impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            component_similarity_threshold: 0.05,
            component_max_neighbors: 20,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConceptsConfig {
    pub similarity_threshold: f64,
    pub min_cluster_size: usize,
}

impl Default for ConceptsConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.3,
            min_cluster_size: 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiffusionConfig {
    pub steps: usize,
    pub sigma_max: f64,
    pub sigma_min: f64,
    pub step_size: f64,
    pub n_langevin: usize,
}

impl Default for DiffusionConfig {
    fn default() -> Self {
        Self {
            steps: 10,
            sigma_max: 0.5,
            sigma_min: 0.01,
            step_size: 0.1,
            n_langevin: 5,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ShardConfig {
    pub enabled: bool,
    pub shard_count: usize,
    pub auto_threshold: usize,
    pub target_shard_size: usize,
}

impl Default for ShardConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            shard_count: 0,
            auto_threshold: 1_000_000,
            target_shard_size: 250_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NSGConfig {
    pub max_degree: usize,
    pub ef_construction: usize,
    pub auto_threshold: usize,
    pub seed: u64,
}

impl Default for NSGConfig {
    fn default() -> Self {
        Self {
            max_degree: 32,
            ef_construction: 128,
            auto_threshold: 10_000,
            seed: 42,
        }
    }
}

#[derive(Clone, Debug)]
pub struct IVFConfig {
    /// Controls auto-training only. Manual `train_ivf()` works regardless.
    pub enabled: bool,
    pub n_clusters: usize,
    pub n_landmarks: usize,
    pub d_reduced: usize,
    pub n_probe: usize,
    pub auto_threshold: usize,
}

impl Default for IVFConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            n_clusters: 256,
            n_landmarks: 1024,
            d_reduced: 128,
            n_probe: 8,
            auto_threshold: 10_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CognitionConfig {
    pub enabled: bool,
    pub interval_secs: u64,
    pub min_pattern_freq: usize,
    pub min_abstraction_members: usize,
    pub min_shared_relations: usize,
    pub min_peer_coverage: f64,
    pub hypothesis_beta: f64,
    pub min_hypothesis_confidence: f64,
    pub min_analogy_relations: usize,
    pub governor_duplicate_threshold: f64,
    pub governor_max_scan_size: usize,
    pub governor_forget_unreferenced: bool,
    pub refine_atoms: bool,
}

impl Default for CognitionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 60,
            min_pattern_freq: 3,
            min_abstraction_members: 3,
            min_shared_relations: 2,
            min_peer_coverage: 0.5,
            hypothesis_beta: 24.0,
            min_hypothesis_confidence: 0.3,
            min_analogy_relations: 2,
            governor_duplicate_threshold: 0.95,
            governor_max_scan_size: 1000,
            governor_forget_unreferenced: false,
            refine_atoms: false,
        }
    }
}

impl WarmConfig {
    /// The default configuration with the plaintext opt-out set: a new store is written
    /// unencrypted. An existing store keeps the protection it was created with.
    pub fn unencrypted() -> Self {
        let mut config = Self::default();
        config.security.plaintext = true;
        config
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        self.document_checkpoint.bm25()?;
        anyhow::ensure!(
            self.text_encoder != super::encoding::TextEncoder::MultiscaleCappedUnionV1
                || cfg!(feature = "experimental"),
            "capped-union text encoding requires a build with the experimental feature"
        );
        anyhow::ensure!(
            self.text_encoder != super::encoding::TextEncoder::LocalEmbedV1
                || cfg!(feature = "local-embed"),
            "the local-embed-v1 text encoder requires a build with the local-embed feature"
        );
        anyhow::ensure!(
            cfg!(feature = "security")
                || !(self.security.signing_enabled || self.security.encryption_enabled),
            "signing/encryption requires a build with the security feature"
        );
        anyhow::ensure!(
            cfg!(feature = "provenance") || !self.provenance.enabled,
            "provenance requires a build with the provenance feature"
        );
        anyhow::ensure!(
            self.privacy.epsilon.is_finite() && self.privacy.epsilon > 0.0,
            "privacy epsilon must be finite and positive"
        );
        anyhow::ensure!(
            self.shard.target_shard_size > 0 && self.shard.shard_count <= 1024,
            "invalid shard configuration"
        );
        anyhow::ensure!(
            self.meaning.beta.is_finite() && self.meaning.beta > 0.0,
            "meaning beta must be finite and positive"
        );
        if let Some(candidates) = &self.vector_candidates {
            let space = self.embedding_space.as_ref().ok_or_else(|| {
                anyhow::anyhow!("vector candidates require a full embedding space")
            })?;
            candidates.validate(space)?;
        }
        anyhow::ensure!(
            !self.vector_high_recall || self.embedding_space.is_some(),
            "high-recall vector graphs require an embedding space"
        );
        if let Some(space) = &self.embedding_space {
            anyhow::ensure!(!space.model.is_empty() && !space.revision.is_empty() && (1..=65536).contains(&space.dimensions)
                && space.metric == "cosine" && matches!(space.normalization.as_str(), "l2" | "none"),
                "embedding space requires model, revision, dimensions 1..=65536, normalization l2/none and metric cosine");
        }
        Ok(())
    }
}
