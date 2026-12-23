// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Plain data types of the memory API. Every type is serde-serializable (camelCase) so the
//! HTTP, Node and Python surfaces carry them unchanged. Times are Unix milliseconds.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Unix time in milliseconds.
pub type Millis = i64;

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct CapabilitiesRequest {
    #[cfg_attr(feature = "server", schemars(range(min = 1, max = 1)))]
    pub contract_version: Option<u32>,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCapabilities {
    pub contract_version: u32,
    pub profile: String,
    pub operations: Vec<String>,
    pub temporal_queries: bool,
    pub exact_metadata_filters: bool,
    pub subject_entity_filters: bool,
    pub document_pagination: bool,
    pub committed_error_code: String,
}

/// Who spoke a conversation turn.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnRole {
    #[default]
    User,
    Assistant,
    System,
    Tool,
}

impl TurnRole {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Tool => "tool",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        [Self::User, Self::Assistant, Self::System, Self::Tool]
            .into_iter()
            .find(|role| role.name() == name)
    }
}

/// Where a fact sits in a conversation. A fact carrying it is a turn.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Turn {
    /// The conversation this turn belongs to; 1..=256 bytes without control characters.
    #[cfg_attr(feature = "server", schemars(length(min = 1, max = 256)))]
    pub session_id: String,
    /// Order within the session. One turn per (session, position).
    pub position: u32,
    pub role: TurnRole,
}

/// A stored turn with its neighbours, as recall, get and history return it.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnView {
    pub session_id: String,
    pub position: u32,
    pub role: TurnRole,
    /// The turn at the nearest lower surviving position of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_id: Option<String>,
    /// The turn at the nearest higher surviving position of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_id: Option<String>,
}

/// One turn of a [`TurnBatch`]. Every field but `role` and `text` is as on [`RememberInput`].
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnItem {
    pub role: TurnRole,
    #[cfg_attr(feature = "server", schemars(length(min = 1)))]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_time: Option<Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<String>,
}

/// Consecutive turns of one conversation, stored together or not at all.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnBatch {
    #[cfg_attr(feature = "server", schemars(length(min = 1, max = 256)))]
    pub session_id: String,
    /// The position of the first turn; 0 when absent. Turn `i` gets `startPosition + i`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_position: Option<u32>,
    #[cfg_attr(feature = "server", schemars(length(min = 1, max = 4096)))]
    pub turns: Vec<TurnItem>,
}

/// One fact to remember.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "server", schemars(extend("required" = ["text"])))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RememberInput {
    /// Caller-chosen id. Absent: a deterministic id derived from the content, so retrying the
    /// same call stores the same fact once. Ids may not start with `hms:`.
    pub id: Option<String>,
    #[cfg_attr(feature = "server", schemars(length(min = 1)))]
    pub text: String,
    /// When the thing the fact describes happened (for example a conversation's date). It is
    /// not the ingest time, which the store records itself.
    pub event_time: Option<Millis>,
    /// Start of the interval in which the fact holds. Absent: unbounded.
    pub valid_from: Option<Millis>,
    /// End (exclusive) of the interval in which the fact holds. Absent: unbounded.
    pub valid_to: Option<Millis>,
    /// What the fact is about; the key supersession policies match on.
    pub subject: Option<String>,
    /// Ids of facts this one replaces. They are kept and stay queryable as history.
    pub supersedes: Option<Vec<String>>,
    /// Entities the fact mentions; matched exactly by `RecallOptions::entities`.
    pub entities: Option<Vec<String>>,
    /// Caller metadata (a JSON object); exact top-level matches work as recall filters.
    /// The key `_mem` is reserved.
    pub metadata: Option<Value>,
    /// A dense embedding of the text, when the store has an embedding space.
    pub embedding: Option<Vec<f64>>,
    pub source_uri: Option<String>,
    /// Stores the fact as a conversation turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
    /// Ids of the facts this one was made from, at most 256: each a stored fact or an earlier
    /// fact of the same call. A forget with `include_derived` follows them.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "server", schemars(length(max = 256)))]
    pub derived_from: Option<Vec<String>>,
}

/// What `remember` did with one fact.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Remembered {
    pub id: String,
    /// False when the identical fact was already stored under this id (an idempotent retry).
    pub created: bool,
    /// Facts this one supersedes, explicit and policy-resolved.
    pub supersedes: Vec<String>,
    /// Facts that already supersede this one (a late-arriving older fact).
    pub superseded_by: Vec<String>,
    pub ingest_time: Millis,
}

/// A fact's standing at the time recall evaluates it.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FactStatus {
    Current,
    /// A newer fact supersedes it; it stays stored as history.
    Superseded,
    /// Its validity interval ended.
    Expired,
    /// Its validity interval has not started.
    NotYetValid,
}

/// Which facts recall returns.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HistoryMode {
    /// Only facts that are current at the evaluation time. The default.
    #[default]
    Current,
    /// Every fact, with its status; ranking is unchanged.
    All,
    /// Only facts that are not current: superseded, expired or not yet valid.
    Historical,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RecallOptions {
    /// Results to return; the configured default (10) when absent. At most 1000.
    #[cfg_attr(feature = "server", schemars(range(min = 1, max = 1000)))]
    pub k: Option<u32>,
    /// Evaluate validity and supersession at this time. Absent: the clock's now.
    pub as_of: Option<Millis>,
    /// Evaluate what the store knew at this ingest time: later facts and later supersessions
    /// are ignored. Absent: everything stored.
    pub known_at: Option<Millis>,
    /// Absent: the configured default.
    pub history: Option<HistoryMode>,
    /// Only facts about this subject.
    pub subject: Option<String>,
    /// Only facts mentioning at least one of these entities.
    pub entities: Option<Vec<String>>,
    /// Exact top-level metadata matches, as in document search.
    pub filter: Option<Value>,
    pub embedding: Option<Vec<f64>>,
    pub lexical_weight: Option<f64>,
    pub semantic_weight: Option<f64>,
    pub min_semantic_score: Option<f64>,
    /// `"blend"` (default) or `"rrf"`, as in document search.
    pub fusion: Option<String>,
    /// Eligible candidates ranked before optional recency adjustment; defaults to document search's.
    pub candidate_limit: Option<u32>,
    /// Attach an [`Explanation`] to every result. Costs nothing when false.
    pub explain: bool,
    /// Only conversation turns spoken by one of these roles (1..=4, no duplicates). Facts that
    /// are not turns are excluded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<TurnRole>>,
    /// Multiplies a turn's score by its role's weight, within the ranked candidates
    /// (`candidateLimit`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_weights: Option<RoleWeights>,
    /// Fills the result up to this many tokens of returned text (1..=200000), counted by the
    /// built-in estimator, instead of returning `k` results. `candidateLimit` (default 200)
    /// candidates are considered and `k`, when given, caps the results.
    #[cfg_attr(feature = "server", schemars(range(min = 1, max = 200000)))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u32>,
    /// A fact longer than this many tokens (32..=8192, default 1024, at most a quarter of the
    /// budget) is returned as its passage best matching the query. Needs `tokenBudget`.
    #[cfg_attr(feature = "server", schemars(range(min = 32, max = 8192)))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passage_tokens: Option<u32>,
    /// What to leave out as a repeat of an included result; default true. Needs `tokenBudget`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedupe: Option<Dedupe>,
    /// Adds the turns before and after included turns while budget remains. Needs
    /// `tokenBudget`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighbors: Option<bool>,
    /// The order of the returned results; `"relevance"` by default. It does not change which
    /// results are returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<RecallOrder>,
}

/// Which candidates of a budgeted recall repeat an included one. Facts of different subject,
/// entities, source, metadata, validity, event time, status or speaker role never do.
///
/// `true` leaves out a text equal to an included one once whitespace, case and a final period
/// are normalized; `false` leaves out nothing.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Dedupe {
    Flag(bool),
    Mode(DedupeMode),
}

impl Default for Dedupe {
    fn default() -> Self {
        Self::Flag(true)
    }
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DedupeMode {
    /// Also leaves out texts that have nearly the same words. This can drop a fact that differs
    /// from an included one in a word, such as a name or a weekday.
    Similar,
}

/// The order recall returns its results in.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecallOrder {
    /// Best first. The default.
    #[default]
    Relevance,
    /// By event time, else ingest time, then session and position; undated results last.
    Chronological,
}

/// Why a candidate is or is not in a budgeted result.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackReason {
    /// Included: taken in rank order.
    Rank,
    /// Included: taken by rank value per token.
    Density,
    /// Included: the turn before or after an included turn.
    Neighbor,
    /// Cut: it did not fit the budget left.
    OverBudget,
    /// Cut: it repeats an included result, as `dedupe` defines it.
    Duplicate,
    /// Cut: `k` results were already included.
    Limit,
    /// Cut: the fact has no stored text to count.
    NoText,
    /// The fact was not among the candidates of the query.
    NotCandidate,
}

/// The packing decision for one fact, in an explanation.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackingExplanation {
    pub reason: PackReason,
    /// Tokens of the text as delivered, or as it would have been.
    pub tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
}

/// A candidate left out of a budgeted result.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackingCut {
    pub id: String,
    pub reason: PackReason,
    pub tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
}

/// Where a returned passage lies in the stored text, end exclusive, in the units each language
/// slices strings by.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Passage {
    /// UTF-8 bytes (Rust).
    pub start_byte: u32,
    pub end_byte: u32,
    /// UTF-16 code units (JavaScript).
    pub start_utf16: u32,
    pub end_utf16: u32,
    /// Unicode code points (Python).
    pub start_char: u32,
    pub end_char: u32,
}

/// What packing did to a returned result.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackedResult {
    /// Estimated tokens of the returned text.
    pub tokens: u32,
    /// Present when the text is a passage of the stored text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passage: Option<Passage>,
    /// Present for a turn added because it is next to this result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neighbor_of: Option<String>,
}

/// A budgeted recall as a whole.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackingSummary {
    pub token_budget: u32,
    /// The sum of the results' `packed.tokens`; never above `tokenBudget`.
    pub tokens_used: u32,
    /// The token estimator that counted, by name.
    pub estimator: String,
    /// Candidates considered.
    pub candidates: u32,
    /// The largest share, 0 to 1, of the query terms' weight found in any one returned text.
    /// It measures word coverage, not whether the question can be answered. Absent when the
    /// query has no terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<f64>,
    /// The largest semantic score among the returned results, when vectors were compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_semantic_score: Option<f64>,
    /// The candidates left out; present with `explain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<Vec<PackingCut>>,
}

/// The results of a budgeted recall with the account of the packing.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallPack {
    pub results: Vec<Recalled>,
    pub packing: PackingSummary,
}

/// Score multipliers by speaker role, each 0..=4. A role not named, and a fact that is not a
/// turn, weigh 1.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RoleWeights {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<f64>,
}

impl RoleWeights {
    pub(crate) fn values(&self) -> [Option<f64>; 4] {
        [self.user, self.assistant, self.system, self.tool]
    }

    pub(crate) fn factor(&self, role: Option<TurnRole>) -> f64 {
        match role {
            Some(TurnRole::User) => self.user,
            Some(TurnRole::Assistant) => self.assistant,
            Some(TurnRole::System) => self.system,
            Some(TurnRole::Tool) => self.tool,
            None => None,
        }
        .unwrap_or(1.0)
    }
}

/// One fact returned by recall.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recalled {
    pub id: String,
    pub text: Option<String>,
    /// The document search score after the recency policy.
    pub score: f64,
    pub status: FactStatus,
    pub ingest_time: Option<Millis>,
    pub event_time: Option<Millis>,
    pub valid_from: Option<Millis>,
    pub valid_to: Option<Millis>,
    pub subject: Option<String>,
    pub entities: Vec<String>,
    pub supersedes: Vec<String>,
    pub superseded_by: Vec<String>,
    /// The caller's metadata, without the reserved `_mem` key.
    pub metadata: Value,
    pub source_uri: Option<String>,
    pub explanation: Option<Explanation>,
    /// Present when the fact is a conversation turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnView>,
    /// Present in a budgeted recall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packed: Option<PackedResult>,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChainRelation {
    /// This fact (transitively) supersedes the linked one.
    Predecessor,
    /// The linked fact (transitively) supersedes this one.
    Successor,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainLink {
    pub id: String,
    pub relation: ChainRelation,
    /// When the link takes effect on the valid-time axis.
    pub effective_from: Millis,
    pub ingest_time: Millis,
}

/// Why a fact matched and how it was adjusted.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Explanation {
    /// False when the fact was not among the ranked candidates for the query (explain
    /// still reports its terms, validity and chain).
    pub retrieved: bool,
    /// 1-based position among the ranked candidates, after the recency policy.
    pub rank: Option<usize>,
    pub lexical_score: Option<f64>,
    pub semantic_score: Option<f64>,
    /// The fused document search score before the recency policy.
    pub retrieval_score: Option<f64>,
    pub lexical_weight: f64,
    pub semantic_weight: f64,
    pub fusion: String,
    /// Query words that match the fact's text (after stemming).
    pub matched_terms: Vec<String>,
    /// The recency policy's multiplier; 1 when none is configured.
    pub recency_factor: f64,
    /// The multiplier for a non-current fact (`historicalWeight`); 1 for a current one.
    pub historical_factor: f64,
    pub final_score: Option<f64>,
    pub status: FactStatus,
    pub as_of: Millis,
    pub known_at: Option<Millis>,
    pub valid_from: Option<Millis>,
    pub valid_to: Option<Millis>,
    pub within_validity: bool,
    pub chain: Vec<ChainLink>,
    /// For a result from the experience core: the episodes and steps where the region
    /// occurred (at most eight, in episode order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Vec<ObservationProvenance>>,
    /// The role weight applied to the score; present only when `roleWeights` was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_factor: Option<f64>,
    /// The packing decision; present only when `tokenBudget` was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packing: Option<PackingExplanation>,
}

/// Where a region of an observation occurred.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationProvenance {
    pub episode: String,
    pub step: u32,
    /// How many times the region occurs in that step.
    pub count: u32,
}

/// A stored fact with its history links, as `get` and `history` return it.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactRecord {
    pub id: String,
    pub text: Option<String>,
    pub status: FactStatus,
    pub ingest_time: Option<Millis>,
    pub event_time: Option<Millis>,
    pub valid_from: Option<Millis>,
    pub valid_to: Option<Millis>,
    /// When the fact takes effect on the valid-time axis.
    pub effective_from: Millis,
    pub subject: Option<String>,
    pub entities: Vec<String>,
    pub supersedes: Vec<String>,
    pub superseded_by: Vec<String>,
    pub metadata: Value,
    /// Present when the fact is a conversation turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnView>,
    /// The facts this one was derived from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_from: Vec<String>,
}

/// What `forget` removes.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ForgetScope {
    /// These fact ids.
    Ids { ids: Vec<String> },
    /// Every fact about a subject.
    Subject { subject: String },
    /// Every fact mentioning an entity.
    Entity { entity: String },
    /// Facts ingested before this time.
    IngestedBefore { time: Millis },
    /// Facts whose event time (else valid-from, else ingest time) is before this time.
    EventBefore { time: Millis },
    /// Facts whose caller metadata contains all these top-level values.
    Matching { filter: Value },
    /// Every observation step of one episode held by the experience core. The episode is
    /// removed and its text scrubbed from the snapshot and journal before the call returns.
    Episode { episode: String },
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ForgetOptions {
    /// Also remove every fact linked to a matched one by supersession, in both directions,
    /// so no version of the chain survives. Default: only the matched facts; a successor's
    /// removal makes its predecessor current again.
    pub include_chain: bool,
    /// Report what would be removed without removing it.
    pub dry_run: bool,
    /// Purge what the delete leaves in the journal: the delete is recorded durably as a purge
    /// before it commits, so a crash cannot leave deleted text without an obligation to erase
    /// it, and a scrubbing compaction overwrites what the compaction replaced. Default: `true`.
    /// With `false` the delete is logical: the append-only journal keeps the deleted frames
    /// (and time-travel reads them) until some later compaction.
    pub purge: bool,
    /// With `purge`, run the scrubbing compaction before returning, so the text is in no file
    /// of the store when the call returns. Default: `false`, which defers the scrub: the call
    /// returns once the delete and the pending purge are durable, and the next
    /// `compact`, `compact_scrubbing`, open, or the 64th waiting purge erases the text of every
    /// deferred delete in one compaction. A compaction costs time that grows with the store, so
    /// one per delete does not scale.
    pub synchronous: bool,
    /// Also remove every fact derived, directly or not, from a removed one. A fact with
    /// several sources goes when any of them does. Default: `false`.
    pub include_derived: bool,
    /// Also remove every fact a matched one superseded, directly or not, so that removing the
    /// latest version does not make an older one current. Default: `false`.
    pub include_predecessors: bool,
    /// Report the surviving facts that still hold distinctive terms of the removed text
    /// (see [`ForgetReport::residual`]). Reads every stored fact. Default: `false`.
    pub residual_check: bool,
}

impl Default for ForgetOptions {
    fn default() -> Self {
        Self {
            include_chain: false,
            dry_run: false,
            purge: true,
            synchronous: false,
            include_derived: false,
            include_predecessors: false,
            residual_check: false,
        }
    }
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetReport {
    /// Ids removed (or, for a dry run, that would be removed), sorted.
    pub forgotten: Vec<String>,
    pub dry_run: bool,
    /// The deleted text is in no file of the store. `false` after a deferred purge (see
    /// [`ForgetOptions::synchronous`]) until the scrubbing compaction that covers it ends.
    pub purged: bool,
    /// Surviving facts that were superseded and are current again because of this call,
    /// sorted. Omitted when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revived: Vec<String>,
    /// Surviving facts derived, directly or not, from a removed one, sorted: they may repeat
    /// it. Omitted when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_kept: Vec<String>,
    /// Present only with [`ForgetOptions::residual_check`]: surviving facts that hold a
    /// distinctive term of the removed text, most such terms first, at most 100. A term is
    /// distinctive when few surviving facts hold it (one in a thousand, at least 3 and at
    /// most 64). Only fact text is compared, so a paraphrase is not found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual: Option<Vec<String>>,
    /// The residual check is incomplete: more than 4096 terms or 100 facts, or it could not
    /// read the store, in which case `residual` is absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub residual_truncated: bool,
}

/// What a consolidation run did or would do.
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsolidationReport {
    /// Facts written; each supersedes its sources.
    pub created: Vec<Remembered>,
    /// Sources removed. Empty unless destructive consolidation was explicitly allowed.
    pub forgotten: Vec<String>,
    pub dry_run: bool,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ConsolidateOptions {
    pub dry_run: bool,
    /// Honor a policy's request to remove consolidated sources. Without it sources remain as
    /// superseded history.
    pub allow_destructive: bool,
}
