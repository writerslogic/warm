// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

#[cfg(not(target_arch = "wasm32"))]
pub mod admin;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod admission;
#[cfg(not(target_arch = "wasm32"))]
pub mod agency;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod atom_memory;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod audit;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod audit_effects;
#[cfg(not(target_arch = "wasm32"))]
pub mod cognition;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod composite_memory;
pub(crate) mod config;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod decompose;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod diffusion;
pub mod documents;
pub mod durable_file;
#[cfg(feature = "local-embed")]
pub mod embed;
pub mod encoding;
pub mod experience;
#[cfg(feature = "experimental")]
pub mod experimental;
pub mod failpoint;
pub(crate) mod schema;
#[cfg(not(target_arch = "wasm32"))]
pub mod vector_records;
#[cfg(feature = "experimental")]
pub use experimental::{
    algebraic_codebook, block_codes, bloom_memory, bundle_subset, connection_graph,
    counting_bloom_memory, fpe_time, kmer, operand_retriever, phase_graph,
};
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;
pub mod entangled;
pub(crate) mod error;
#[cfg(not(target_arch = "wasm32"))]
pub mod format;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod graph;
pub mod hardware;
pub(crate) mod hash;
pub mod hopfield;
pub(crate) mod idf;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod index;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod indexed_memory;
pub mod intersection;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ivf;
#[cfg(feature = "security")]
pub mod mask;
#[cfg(not(target_arch = "wasm32"))]
pub mod memory_api;
#[cfg(feature = "local-models")]
pub mod models;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod nsg;
#[cfg(not(target_arch = "wasm32"))]
pub mod pack;
pub mod phase_hvec;
pub mod phase_resonator;
pub(crate) mod posting;
#[cfg(feature = "private-search")]
pub mod private_query;
#[cfg(feature = "provenance")]
pub mod provenance;
#[cfg(not(target_arch = "wasm32"))]
pub mod qgraph;
pub mod query_limits;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod role;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod rules;
#[cfg(not(target_arch = "wasm32"))]
pub mod sealed;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod security;
#[cfg(not(target_arch = "wasm32"))]
pub use index::sparse_impact;
#[cfg(not(target_arch = "wasm32"))]
pub use index::sparse_store;
#[cfg(feature = "security")]
pub use security::scrub_stack;
pub(crate) mod os_memory;
#[cfg(not(target_arch = "wasm32"))]
#[cfg(target_arch = "x86_64")]
pub(crate) mod simd_math;
pub mod sparse;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod storage;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod store_lock;
pub(crate) mod sync;
pub(crate) mod text;
pub(crate) mod tombstone;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod triple_store;
pub(crate) mod types;

pub use config::WarmConfig as HmsConfig;
pub use config::{VectorCandidateConfig, WarmConfig};
#[cfg(not(target_arch = "wasm32"))]
pub use engine::WarmCore as HmsCore;
#[cfg(not(target_arch = "wasm32"))]
pub use engine::{
    HistoricalVector, HistoryBounds, HistoryControl, HistoryError, HistoryOptions, HistoryRequest,
    HistoryRequestError, HistoryResponse, HistoryRevision, HistoryTarget, HistoryView,
    JournalPosition, RevisionKind, TimeResolution,
};
#[cfg(not(target_arch = "wasm32"))]
pub use engine::{PurgeStatus, PurgeTicket};
#[cfg(not(target_arch = "wasm32"))]
pub use engine::{Refresh, WarmCore};
pub use phase_hvec::PhaseHVec;
pub use phase_resonator::{
    phase_resonator_factorize, FactorResult, PhaseResonator, ResonatorConfig,
};
pub use schema::EmbeddingSpace;
pub(crate) const MAX_RAW_FRAME_SIZE: usize = 50 * 1024 * 1024;
