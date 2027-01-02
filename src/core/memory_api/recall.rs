// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! `recall`, `explain`, `get` and `history`.
//!
//! The default path is document search plus one metadata parse and one map lookup per
//! result. When nothing in the store has a validity window or a supersession link and no
//! recency policy is set, recall asks document search for exactly `k` results with the
//! options the caller gave, so its ranking and scores are document search's own. Otherwise it
//! resolves temporal eligibility before candidate selection, then applies recency policies
//! within the caller's candidate budget.
//!
//! Recall is hybrid whenever the store has vectors to compare: with an installed embedder
//! (or a caller-supplied `embedding`) document search blends BM25 with exact cosine, so no
//! separate fusion exists here. A store without an embedder and a query without an embedding
//! ranks lexically, exactly as before. `semanticWeight: 0` asks for lexical ranking even when
//! vectors exist; `fusion: "rrf"` selects reciprocal-rank fusion.

use anyhow::Result;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::index::{Edge, Index};
use super::stamp::{user_metadata, Stamp};
use super::types::*;
use super::{Memory, MemoryError, RecencyContext};
use crate::core::documents::{
    matches_metadata, terms_with, Analyzer, DocumentResult, SearchOptions,
};
use crate::core::pack::{
    PackItem, PackRequest, PackSource, DEFAULT_CANDIDATES, DEFAULT_PASSAGE_TOKENS,
};

/// Searches tried before a recall settles for an index that may trail the searched revision.
const SNAPSHOT_ATTEMPTS: usize = 4;

/// A fact's status at `now`, or none when `known_at` predates its ingest.
pub(super) fn evaluate(
    stamp: Option<&Stamp>,
    edges: &[Edge],
    now: Millis,
    known_at: Option<Millis>,
) -> Option<FactStatus> {
    if let (Some(known), Some(stamp)) = (known_at, stamp) {
        if stamp.ingest > known {
            return None;
        }
    }
    let superseded = edges
        .iter()
        .any(|edge| edge.effective <= now && known_at.is_none_or(|known| edge.ingest <= known));
    if superseded {
        return Some(FactStatus::Superseded);
    }
    let Some(stamp) = stamp else {
        return Some(FactStatus::Current);
    };
    if stamp.valid_to.is_some_and(|to| to <= now) {
        return Some(FactStatus::Expired);
    }
    if stamp.valid_from.is_some_and(|from| from > now) {
        return Some(FactStatus::NotYetValid);
    }
    Some(FactStatus::Current)
}

struct Ranked {
    hit: DocumentResult,
    stamp: Option<Stamp>,
    status: FactStatus,
    recency: f64,
    historical: f64,
    /// The role weight, when the caller gave any.
    role: Option<f64>,
    score: f64,
}

struct Run {
    ranked: Vec<Ranked>,
    now: Millis,
    lexical_weight: f64,
    semantic_weight: f64,
    fusion: String,
}

impl RecallOptions {
    fn search_options(&self, k: u32) -> SearchOptions {
        SearchOptions {
            k: Some(k),
            candidate_limit: self.candidate_limit,
            filter: self.filter.clone(),
            embedding: self.embedding.clone(),
            lexical_weight: self.lexical_weight,
            semantic_weight: self.semantic_weight,
            min_semantic_score: self.min_semantic_score,
            fusion: self.fusion.clone(),
            ..Default::default()
        }
    }
}

fn sorted_ids(edges: &[Edge]) -> Vec<String> {
    let mut edges: Vec<&Edge> = edges.iter().collect();
    edges.sort_by(|a, b| (a.effective, a.ingest, &a.by).cmp(&(b.effective, b.ingest, &b.by)));
    edges.into_iter().map(|edge| edge.by.clone()).collect()
}

/// The query's words through the store analyzer, each unstemmed and stemmed; computed once
/// per query rather than once per explained result.
pub(super) struct ExplainTerms {
    analyzer: Analyzer,
    words: Vec<(String, String)>,
}

pub(super) fn query_terms(analyzer: Analyzer, query: &str) -> ExplainTerms {
    let text = analyzer.prepare(query);
    let mut lower = String::new();
    let words = analyzer
        .words(&text)
        .into_iter()
        .map(|word| {
            let raw = analyzer.term(word, false, &mut lower).into_owned();
            let stem = analyzer.term(word, true, &mut lower).into_owned();
            (raw, stem)
        })
        .filter(|(raw, _)| !raw.is_empty())
        .collect();
    ExplainTerms { analyzer, words }
}

pub(super) fn matched_terms(query: &ExplainTerms, text: &str) -> Vec<String> {
    let stems = terms_with(query.analyzer, text, true);
    let raw = terms_with(query.analyzer, text, false);
    let mut matched: Vec<String> = Vec::new();
    for (lower, stem) in &query.words {
        let hit = raw.contains_key(lower) || stems.contains_key(stem);
        if hit && !matched.contains(lower) {
            matched.push(lower.clone());
        }
    }
    matched
}

impl Memory {
    /// Facts relevant to `query`, best first.
    ///
    /// By default only facts that are current now are returned, ranked as document search
    /// ranks them. `options` selects history, an `as_of` or `known_at` time, a subject or
    /// entities, and per-result explanations.
    ///
    /// With `tokenBudget` the results are those [`recall_packed`](Self::recall_packed) returns.
    pub fn recall(&self, query: &str, options: &RecallOptions) -> Result<Vec<Recalled>> {
        if options.token_budget.is_some() {
            return Ok(self.recall_packed(query, options)?.results);
        }
        self.check_recall_options(options)?;
        let mut results = self.with_revision(|| self.recall_once(query, options))?;
        if options.order == Some(RecallOrder::Chronological) {
            results.sort_by(|a, b| chronological(a).cmp(&chronological(b)));
        }
        Ok(results)
    }

    /// The facts that fill `options.tokenBudget` for `query`, with the account of the packing.
    ///
    /// The candidates come from a search as wide as `candidateLimit`, so their order can differ
    /// from that of a recall that asks for fewer results; see [`WarmCore::pack_recall`] for the
    /// selection. `explain` lists every candidate left out, with the reason.
    ///
    /// [`WarmCore::pack_recall`]: crate::core::WarmCore::pack_recall
    pub fn recall_packed(&self, query: &str, options: &RecallOptions) -> Result<RecallPack> {
        check!(
            options.token_budget.is_some(),
            "a packed recall needs tokenBudget"
        );
        self.check_recall_options(options)?;
        self.with_revision(|| self.pack_once(query, options))
    }

    fn pack_once(&self, query: &str, options: &RecallOptions) -> Result<RecallPack> {
        let ranking = pooled(options);
        let mut semantic = HashMap::new();
        let documents = self.recall_documents(query, &ranking, Some(&mut semantic))?;
        let mut ranked = self.merge_regions(query, &ranking, documents)?;
        let candidates: Vec<PackItem> = ranked
            .iter_mut()
            .map(|result| pack_item(result, semantic.get(&result.id).copied()))
            .collect();
        let budget = options.token_budget.unwrap_or_default();
        let request = PackRequest {
            token_budget: budget,
            passage_tokens: options.passage_tokens.unwrap_or(DEFAULT_PASSAGE_TOKENS),
            dedupe: options.dedupe.unwrap_or_default(),
            explain: options.explain,
            limit: options.k.map(|k| k as usize),
            order: options.order.unwrap_or_default(),
        };
        let mut found: Vec<Option<Recalled>> = ranked.into_iter().map(Some).collect();
        let mut adjacent: HashMap<String, Recalled> = HashMap::new();
        let by_id: HashMap<String, TurnView> = found
            .iter()
            .flatten()
            .filter_map(|result| Some((result.id.clone(), result.turn.clone()?)))
            .collect();
        // A neighbor has no semantic score, so it cannot pass a floor on one.
        let with_neighbors =
            options.neighbors.unwrap_or(false) && options.min_semantic_score.is_none();
        let outcome = self.core.pack_recall(query, &candidates, &request, |id| {
            let mut items = Vec::new();
            let Some(turn) = by_id.get(id).filter(|_| with_neighbors) else {
                return Ok(items);
            };
            for next in [&turn.previous_id, &turn.next_id].into_iter().flatten() {
                if let Some(mut result) = self.unsearched(next, options)? {
                    items.push(pack_item(&mut result, None));
                    adjacent.insert(next.clone(), result);
                }
            }
            Ok(items)
        })?;
        let terms = options
            .explain
            .then(|| query_terms(self.core.analyzer(), query));
        let results = outcome
            .included
            .into_iter()
            .map(|packed| {
                let mut result = match &packed.source {
                    PackSource::Candidate(i) => found[*i].take(),
                    PackSource::Neighbor(id) => adjacent.remove(id),
                }
                .ok_or_else(|| anyhow::anyhow!("packing selected a result twice"))?;
                if let (PackSource::Neighbor(id), Some(terms)) = (&packed.source, &terms) {
                    result.explanation = Some(self.unranked(id, terms, options)?);
                }
                if let Some(explanation) = result.explanation.as_mut() {
                    explanation.packing = Some(PackingExplanation {
                        reason: packed.reason,
                        tokens: packed.packed.tokens,
                        duplicate_of: None,
                    });
                }
                result.text = Some(packed.text);
                result.packed = Some(packed.packed);
                Ok(result)
            })
            .collect::<Result<Vec<_>>>()?;
        let mut packing = outcome.summary;
        if !options.explain {
            packing.cut = None;
        }
        Ok(RecallPack { results, packing })
    }

    /// The fact `id`, which the search did not return, when the recall's filters admit it.
    pub(super) fn unsearched(&self, id: &str, options: &RecallOptions) -> Result<Option<Recalled>> {
        let Some(document) = self.core.get_document(id)? else {
            return Ok(None);
        };
        let now = options.as_of.unwrap_or_else(|| self.clock.now_millis());
        let index = self.index.read();
        let stamp = Stamp::from_parts(&document.version, &document.metadata);
        let Some(status) = evaluate(stamp.as_ref(), index.edges(id), now, options.known_at) else {
            return Ok(None);
        };
        let history = options.history.unwrap_or(self.config.default_history);
        let known = stamp.unwrap_or_default();
        let eligible = match history {
            HistoryMode::All => true,
            HistoryMode::Current => status == FactStatus::Current,
            HistoryMode::Historical => status != FactStatus::Current,
        } && options
            .subject
            .as_ref()
            .is_none_or(|subject| known.subject.as_deref() == Some(subject.trim()))
            && options.entities.as_ref().is_none_or(|entities| {
                entities
                    .iter()
                    .any(|entity| known.entities.iter().any(|k| k == entity.trim()))
            })
            && options.roles.as_ref().is_none_or(|roles| {
                known
                    .turn
                    .as_ref()
                    .is_some_and(|turn| roles.contains(&turn.role))
            })
            && matches_metadata(&document.metadata, options.filter.as_ref());
        if !eligible {
            return Ok(None);
        }
        Ok(Some(Recalled {
            superseded_by: sorted_ids(index.edges(id)),
            id: id.to_owned(),
            text: document.text,
            score: 0.0,
            status,
            ingest_time: Some(known.ingest),
            event_time: known.event,
            valid_from: known.valid_from,
            valid_to: known.valid_to,
            subject: known.subject,
            entities: known.entities,
            aliases: known.aliases,
            supersedes: known.supersedes,
            metadata: user_metadata(document.metadata),
            source_uri: document.source_uri,
            explanation: None,
            turn: known
                .turn
                .map(|turn| index.turn_view(turn, options.known_at)),
            packed: None,
            linked_from: None,
        }))
    }

    /// The explanation of a fact outside the ranked candidates: its terms, validity and chain.
    fn unranked(
        &self,
        id: &str,
        terms: &ExplainTerms,
        options: &RecallOptions,
    ) -> Result<Explanation> {
        let document = self
            .core
            .get_document(id)?
            .ok_or_else(|| MemoryError::NotFound(format!("unknown fact {id:?}")))?;
        let now = options.as_of.unwrap_or_else(|| self.clock.now_millis());
        let index = self.index.read();
        let stamp = Stamp::from_parts(&document.version, &document.metadata);
        let status = evaluate(stamp.as_ref(), index.edges(id), now, options.known_at)
            .unwrap_or(FactStatus::Current);
        Ok(Explanation {
            retrieved: false,
            rank: None,
            lexical_score: None,
            semantic_score: None,
            retrieval_score: None,
            lexical_weight: options.lexical_weight.unwrap_or(1.0),
            semantic_weight: options.semantic_weight.unwrap_or(1.0),
            fusion: options.fusion.clone().unwrap_or_else(|| "blend".into()),
            matched_terms: document
                .text
                .as_deref()
                .map(|text| matched_terms(terms, text))
                .unwrap_or_default(),
            recency_factor: 1.0,
            historical_factor: 1.0,
            final_score: None,
            status,
            as_of: now,
            known_at: options.known_at,
            valid_from: stamp.as_ref().and_then(|s| s.valid_from),
            valid_to: stamp.as_ref().and_then(|s| s.valid_to),
            within_validity: stamp.as_ref().is_none_or(|s| {
                s.valid_from.is_none_or(|from| from <= now) && s.valid_to.is_none_or(|to| now < to)
            }),
            chain: self.chain(&index, id)?,
            provenance: None,
            role_factor: options
                .role_weights
                .map(|weights| weights.factor(turn_role(stamp.as_ref()))),
            packing: None,
        })
    }

    fn check_recall_options(&self, options: &RecallOptions) -> Result<()> {
        if let Some(roles) = &options.roles {
            check!(
                (1..=4).contains(&roles.len())
                    && roles
                        .iter()
                        .enumerate()
                        .all(|(i, r)| !roles[..i].contains(r)),
                "roles must name 1..=4 distinct roles"
            );
        }
        if let Some(weights) = &options.role_weights {
            check!(
                weights
                    .values()
                    .into_iter()
                    .flatten()
                    .all(|w| (0.0..=4.0).contains(&w)),
                "roleWeights must be 0..=4"
            );
        }
        if let Some(embedding) = &options.embedding {
            self.check_embedding(embedding, "query embedding")?;
        }
        match options.token_budget {
            Some(budget) => {
                check!(
                    (1..=200_000).contains(&budget),
                    "tokenBudget must be 1..=200000"
                );
                check!(
                    options
                        .passage_tokens
                        .is_none_or(|tokens| (32..=8192).contains(&tokens)),
                    "passageTokens must be 32..=8192"
                );
                check!(
                    options.k.is_none_or(|k| (1..=1000).contains(&k)),
                    "k must be 1..=1000"
                );
            }
            None => check!(
                options.passage_tokens.is_none()
                    && options.dedupe.is_none()
                    && options.neighbors.is_none(),
                "passageTokens, dedupe and neighbors need tokenBudget"
            ),
        }
        Ok(())
    }

    /// [`recall`](Self::recall) without the observations of the experience store.
    #[doc(hidden)]
    pub fn recall_facts(&self, query: &str, options: &RecallOptions) -> Result<Vec<Recalled>> {
        self.check_recall_options(options)?;
        self.with_revision(|| self.recall_documents(query, options, None))
    }

    fn recall_once(&self, query: &str, options: &RecallOptions) -> Result<Vec<Recalled>> {
        let documents = self.recall_documents(query, options, None)?;
        self.merge_regions(query, options, documents)
    }

    /// The ranked facts, with the facts they link to when the options ask for them.
    fn recall_documents(
        &self,
        query: &str,
        options: &RecallOptions,
        semantic: Option<&mut HashMap<String, f64>>,
    ) -> Result<Vec<Recalled>> {
        // A linked fact has no semantic score, so it cannot pass a floor on one.
        let k = options.k.unwrap_or(self.config.default_k);
        let mut follow = options
            .follow_links
            .unwrap_or(k >= super::links::DEFAULT_MIN_K)
            && options.min_semantic_score.is_none();
        if follow {
            self.ensure_fresh()?;
            follow = self.index.read().has_names();
        }
        if !follow {
            return self.search_documents(query, options, semantic);
        }
        let pool = k
            .max(options.candidate_limit.unwrap_or(super::links::POOL))
            .min(1000);
        let wide = RecallOptions {
            k: Some(pool),
            ..options.clone()
        };
        // `k` itself is validated by the search; 0 must not be widened into a valid request.
        let hits = self.search_documents(query, if k == 0 { options } else { &wide }, semantic)?;
        // A fact the search left out scored no more than the last one it returned.
        let unsearched = match hits.last() {
            Some(last) if hits.len() == pool as usize => last.score,
            _ => 0.0,
        };
        let mut results = self.follow_links(hits, unsearched, options, k as usize)?;
        if options.explain {
            let terms = query_terms(self.core.analyzer(), query);
            for result in results.iter_mut().filter(|r| r.explanation.is_none()) {
                result.explanation = Some(self.unranked(&result.id, &terms, options)?);
            }
        }
        Ok(results)
    }

    /// `semantic`, when given, receives the semantic score of each result that has one.
    fn search_documents(
        &self,
        query: &str,
        options: &RecallOptions,
        semantic: Option<&mut HashMap<String, f64>>,
    ) -> Result<Vec<Recalled>> {
        let k = options.k.unwrap_or(self.config.default_k);
        self.core
            .validate_document_search(query, &options.search_options(k))
            .map_err(|error| MemoryError::Invalid(error.to_string()))?;
        let history = options.history.unwrap_or(self.config.default_history);
        self.ensure_fresh()?;
        let Some(mut run) = self.run(query, options, history, k, false)? else {
            return Ok(Vec::new());
        };
        let index = self.index.read();
        let explained_terms = options
            .explain
            .then(|| query_terms(self.core.analyzer(), query));
        let ranked = std::mem::take(&mut run.ranked);
        if let Some(semantic) = semantic {
            semantic.extend(ranked.iter().filter_map(|ranked| {
                Some((ranked.hit.document_id.clone(), ranked.hit.semantic_score?))
            }));
        }
        ranked
            .into_iter()
            .enumerate()
            .map(|(position, ranked)| {
                let explanation = explained_terms
                    .as_ref()
                    .map(|terms| {
                        self.explanation(&index, &run, terms, options, &ranked, Some(position + 1))
                    })
                    .transpose()?;
                Ok(self.recalled(&index, ranked, options.known_at, explanation))
            })
            .collect()
    }

    /// Why `id` does or does not come back for `query`: its lexical and semantic scores,
    /// matched terms, recency and validity adjustments and supersession chain.
    ///
    /// The rank is among the ranked candidates with history included, so it can differ from
    /// the position in a current-only recall. A fact outside the candidates is still
    /// explained, with `retrieved: false`.
    ///
    /// With `tokenBudget`, `packing` says what the budgeted recall of the same options did with
    /// the fact.
    pub fn explain(&self, query: &str, id: &str, options: &RecallOptions) -> Result<Explanation> {
        self.check_recall_options(options)?;
        self.with_revision(|| {
            // A budgeted recall ranks its whole candidate pool, whatever `k` caps.
            let ranking = options.token_budget.map(|_| pooled(options));
            let mut explanation =
                self.explain_once(query, id, ranking.as_ref().unwrap_or(options))?;
            if options.token_budget.is_some() {
                explanation.packing = Some(self.packing_of(query, id, options)?);
            }
            Ok(explanation)
        })
    }

    fn packing_of(
        &self,
        query: &str,
        id: &str,
        options: &RecallOptions,
    ) -> Result<PackingExplanation> {
        let mut explained = options.clone();
        explained.explain = true;
        let pack = self.pack_once(query, &explained)?;
        if let Some(included) = pack.results.into_iter().find(|result| result.id == id) {
            if let Some(packing) = included.explanation.and_then(|e| e.packing) {
                return Ok(packing);
            }
        }
        let cut = pack.packing.cut.into_iter().flatten().find(|c| c.id == id);
        Ok(cut.map_or(
            PackingExplanation {
                reason: PackReason::NotCandidate,
                tokens: 0,
                duplicate_of: None,
            },
            |cut| PackingExplanation {
                reason: cut.reason,
                tokens: cut.tokens,
                duplicate_of: cut.duplicate_of,
            },
        ))
    }

    fn explain_once(&self, query: &str, id: &str, options: &RecallOptions) -> Result<Explanation> {
        // An id shaped like an experience id is one only when the experience store holds it;
        // otherwise it may be a fact stored under that id.
        if let Some(region) = super::experience::region_id(id).filter(|&r| {
            self.core
                .with_experience(|s| s.region_hit(r).is_some())
                .unwrap_or(false)
        }) {
            return self.explain_region(query, region, options);
        }
        if let Some(effect) = super::experience::effect_id(id).filter(|&e| {
            self.core
                .with_experience(|s| s.effect_hit(e).is_some())
                .unwrap_or(false)
        }) {
            return self.explain_effect(query, effect, options);
        }
        self.core
            .validate_document_search(
                query,
                &options.search_options(options.k.unwrap_or(self.config.default_k)),
            )
            .map_err(|error| MemoryError::Invalid(error.to_string()))?;
        self.ensure_fresh()?;
        let document = self
            .core
            .get_document(id)?
            .ok_or_else(|| MemoryError::NotFound(format!("unknown fact {id:?}")))?;
        let k = options.k.unwrap_or(self.config.default_k).min(1000);
        let limit = options
            .candidate_limit
            .unwrap_or_else(|| 100.max(k))
            .clamp(1, 1000);
        let run = self.run(query, options, HistoryMode::All, limit, true)?;
        let now = options.as_of.unwrap_or_else(|| self.clock.now_millis());
        let index = self.index.read();
        if let Some(run) = &run {
            if let Some(position) = run.ranked.iter().position(|r| r.hit.document_id == id) {
                let ranked = &run.ranked[position];
                return self.explanation(
                    &index,
                    run,
                    &query_terms(self.core.analyzer(), query),
                    options,
                    ranked,
                    Some(position + 1),
                );
            }
        }
        let stamp = Stamp::from_parts(&document.version, &document.metadata);
        let status = evaluate(stamp.as_ref(), index.edges(id), now, options.known_at)
            .unwrap_or(FactStatus::Current);
        Ok(Explanation {
            retrieved: false,
            rank: None,
            lexical_score: None,
            semantic_score: None,
            retrieval_score: None,
            lexical_weight: options.lexical_weight.unwrap_or(1.0),
            semantic_weight: options.semantic_weight.unwrap_or(1.0),
            fusion: options.fusion.clone().unwrap_or_else(|| "blend".into()),
            matched_terms: document
                .text
                .as_deref()
                .map(|text| matched_terms(&query_terms(self.core.analyzer(), query), text))
                .unwrap_or_default(),
            recency_factor: 1.0,
            historical_factor: 1.0,
            final_score: None,
            status,
            as_of: now,
            known_at: options.known_at,
            valid_from: stamp.as_ref().and_then(|s| s.valid_from),
            valid_to: stamp.as_ref().and_then(|s| s.valid_to),
            within_validity: stamp.as_ref().is_none_or(|s| {
                s.valid_from.is_none_or(|from| from <= now) && s.valid_to.is_none_or(|to| now < to)
            }),
            chain: self.chain(&index, id)?,
            provenance: None,
            role_factor: options
                .role_weights
                .map(|weights| weights.factor(turn_role(stamp.as_ref()))),
            packing: None,
        })
    }

    /// One stored fact, or none.
    pub fn get(&self, id: &str) -> Result<Option<FactRecord>> {
        let now = self.clock.now_millis();
        self.with_revision(|| self.record(id, now))
    }

    /// Every version of the fact `id` belongs to: it, what it superseded and what superseded
    /// it, in effect order, each with its status now.
    pub fn history(&self, id: &str) -> Result<Vec<FactRecord>> {
        let now = self.clock.now_millis();
        self.with_revision(|| {
            if !self.core.has_document(id) {
                return Err(MemoryError::NotFound(format!("unknown fact {id:?}")).into());
            }
            let members = self.index.read().component(id);
            let mut records = Vec::new();
            for member in members {
                if let Some(record) = self.record(&member, now)? {
                    records.push(record);
                }
            }
            records.sort_by(|a, b| {
                (a.effective_from, a.ingest_time, &a.id).cmp(&(
                    b.effective_from,
                    b.ingest_time,
                    &b.id,
                ))
            });
            Ok(records)
        })
    }

    fn record(&self, id: &str, now: Millis) -> Result<Option<FactRecord>> {
        let Some(document) = self.core.get_document(id)? else {
            return Ok(None);
        };
        let index = self.index.read();
        let stamp = Stamp::from_parts(&document.version, &document.metadata);
        let edges = index.edges(id);
        let status = evaluate(stamp.as_ref(), edges, now, None).unwrap_or(FactStatus::Current);
        let ingest_time = stamp.as_ref().map(|s| s.ingest);
        let known = stamp.unwrap_or_default();
        Ok(Some(FactRecord {
            id: id.to_owned(),
            text: document.text,
            status,
            ingest_time,
            event_time: known.event,
            valid_from: known.valid_from,
            valid_to: known.valid_to,
            effective_from: known.effective_from(),
            subject: known.subject,
            entities: known.entities,
            aliases: known.aliases,
            supersedes: index_predecessors(&index, id, &known.supersedes),
            superseded_by: sorted_ids(edges),
            metadata: user_metadata(document.metadata),
            turn: known.turn.map(|turn| index.turn_view(turn, None)),
        }))
    }

    /// Searches, evaluates and ranks. None when no fact can qualify.
    ///
    /// A fact's status is judged from the supersession index, so the index must describe the
    /// same store revision the search read. A commit landing between the two (this process's
    /// own `remember` before it settles the index, or a write through the core) would otherwise
    /// show a fact next to an unindexed successor and report both as current. After a miss the
    /// index is brought to the store's revision and the search repeats; it takes no writer lock,
    /// so an observer callback running under one may still recall. After `SNAPSHOT_ATTEMPTS`
    /// an explicit retryable error is returned.
    fn run(
        &self,
        query: &str,
        options: &RecallOptions,
        history: HistoryMode,
        k: u32,
        force_wide: bool,
    ) -> Result<Option<Run>> {
        let mut attempt = 1;
        loop {
            let (run, consistent) =
                self.run_once(query, options, history, k, force_wide, Default::default())?;
            if consistent {
                return Ok(run);
            }
            if attempt == SNAPSHOT_ATTEMPTS {
                return Err(MemoryError::Concurrent(
                    "memory changed during recall; retry the operation".into(),
                )
                .into());
            }
            attempt += 1;
            self.ensure_fresh()?;
        }
    }

    /// One search and evaluation, and whether the index matched the revision searched.
    fn run_once(
        &self,
        query: &str,
        options: &RecallOptions,
        history: HistoryMode,
        k: u32,
        force_wide: bool,
        limits: crate::core::query_limits::QueryLimits,
    ) -> Result<(Option<Run>, bool)> {
        let revision = self.core.revision();
        let now = options.as_of.unwrap_or_else(|| self.clock.now_millis());
        use crate::core::query_limits::QueryBudget;
        let mut budget = QueryBudget::new(limits);
        let (indexed, constrained) = {
            let index = self.index.read();
            (index.revision, index.constrained())
        };
        let indexed = indexed == Some(revision);
        let needs_status = constrained || options.known_at.is_some();
        let temporal = needs_status && (history != HistoryMode::All || options.known_at.is_some());
        let scoped =
            options.subject.is_some() || options.entities.is_some() || options.roles.is_some();
        let filtered = options
            .filter
            .as_ref()
            .and_then(serde_json::Value::as_object)
            .is_some_and(|filter| !filter.is_empty());
        let restrict = if filtered && (temporal || scoped) {
            let mut selected = Vec::new();
            let scanned =
                self.core
                    .try_scan_documents(None, options.filter.as_ref(), |document| {
                        if scoped {
                            let stamp = Stamp::from_parts(document.version, document.metadata);
                            if options.subject.as_ref().is_some_and(|subject| {
                                stamp.as_ref().and_then(|stamp| stamp.subject.as_deref())
                                    != Some(subject.trim())
                            }) || options.entities.as_ref().is_some_and(|entities| {
                                !stamp.as_ref().is_some_and(|stamp| {
                                    entities.iter().any(|entity| {
                                        stamp.entities.iter().any(|known| known == entity.trim())
                                    })
                                })
                            }) || options.roles.as_ref().is_some_and(|roles| {
                                !turn_role(stamp.as_ref()).is_some_and(|role| roles.contains(&role))
                            }) {
                                return Ok(());
                            }
                        }
                        budget.work(1)?;
                        budget.reserve(document.id.len().saturating_add(256))?;
                        selected.push(document.id.to_owned());
                        Ok(())
                    })?;
            if scanned != revision {
                return Ok((None, false));
            }
            Some(selected)
        } else {
            Self::restriction(&self.index.read(), options, &mut budget)?
        };
        let mut restrict = match restrict {
            Some(ids) if ids.is_empty() => return Ok((None, indexed)),
            other => other,
        };
        if history == HistoryMode::Historical && !needs_status && !force_wide {
            return Ok((None, indexed));
        }
        // Unrestricted, the facts that are not current are read off the index: excluding them
        // costs what they do, where listing the current ones would visit the whole store.
        // `known_at` depends on every fact's ingest time, which the index does not hold.
        let mut excluded = None;
        let mut statuses = temporal;
        if temporal && restrict.is_none() && options.known_at.is_none() {
            let index = self.index.read();
            if index.revision != Some(revision) {
                return Ok((None, false));
            }
            let ids = index.ineligible(now, &mut budget)?;
            if history == HistoryMode::Current {
                excluded = Some(Arc::new(ids));
                statuses = false;
            } else {
                restrict = Some(ids.into_iter().collect());
            }
        }
        if statuses {
            let scope = restrict
                .take()
                .map(|ids| ids.into_iter().collect::<BTreeSet<_>>());
            let edges = self
                .index
                .read()
                .capture_edges(scope.as_ref(), &mut budget)?;
            let mut eligible = Vec::new();
            let scanned = self
                .core
                .try_scan_documents(scope.as_ref(), None, |document| {
                    budget.work(1)?;
                    let stamp = Stamp::from_parts(document.version, document.metadata);
                    let status = evaluate(
                        stamp.as_ref(),
                        edges.get(document.id).map_or(&[], Vec::as_slice),
                        now,
                        options.known_at,
                    );
                    let keep = status.is_some_and(|status| match history {
                        HistoryMode::All => true,
                        HistoryMode::Current => status == FactStatus::Current,
                        HistoryMode::Historical => status != FactStatus::Current,
                    });
                    if keep {
                        budget.reserve(document.id.len().saturating_mul(4).saturating_add(256))?;
                        eligible.push(document.id.to_owned());
                    }
                    Ok(())
                })?;
            if scanned != revision {
                return Ok((None, false));
            }
            if eligible.is_empty() {
                return Ok((None, indexed && self.core.revision() == revision));
            }
            restrict = Some(eligible);
        }
        let weights = options.role_weights;
        let reorder = !self.recency.is_identity()
            || (needs_status && self.config.historical_weight != 1.0)
            || weights.is_some_and(|w| w.values().into_iter().flatten().any(|v| v != 1.0));
        let wide = reorder || force_wide;
        let fetch = if wide {
            k.max(options.candidate_limit.unwrap_or_else(|| 100.max(k)))
                .min(1000)
        } else {
            k
        };
        let search = SearchOptions {
            document_ids: restrict,
            ..options.search_options(fetch)
        };
        let hits = self
            .core
            .search_documents_excluding(query, &search, excluded.as_ref())?;
        let index = self.index.read();
        // Commits bump the revision inside the gate that excludes the search's capture, so an
        // unchanged revision across the search means the capture saw exactly `revision`.
        let consistent =
            indexed && index.revision == Some(revision) && self.core.revision() == revision;
        let evaluated: Vec<_> = hits
            .into_iter()
            .filter_map(|hit| {
                let stamp = Stamp::from_parts(&hit.version, &hit.metadata);
                let status = evaluate(
                    stamp.as_ref(),
                    index.edges(&hit.document_id),
                    now,
                    options.known_at,
                )?;
                Some((hit, stamp, status))
            })
            .collect();
        drop(index);
        let mut seen: HashSet<String> = HashSet::with_capacity(evaluated.len());
        let mut ranked = Vec::with_capacity(evaluated.len());
        for (hit, stamp, status) in evaluated {
            // Without reordering the result is the first `k` kept hits in search order.
            if !reorder && !force_wide && ranked.len() >= k as usize {
                break;
            }
            if !seen.insert(hit.document_id.clone()) {
                continue;
            }
            let keep = match history {
                HistoryMode::All => true,
                HistoryMode::Current => status == FactStatus::Current,
                HistoryMode::Historical => status != FactStatus::Current,
            };
            if !keep {
                continue;
            }
            let recency = if self.recency.is_identity() {
                1.0
            } else {
                self.recency.factor(&RecencyContext {
                    now,
                    event_time: stamp.as_ref().and_then(|s| s.event),
                    valid_from: stamp.as_ref().and_then(|s| s.valid_from),
                    ingest_time: stamp.as_ref().map(|s| s.ingest),
                    status,
                })
            };
            let historical = if status == FactStatus::Current {
                1.0
            } else {
                self.config.historical_weight
            };
            let role = weights.map_or(1.0, |w| w.factor(turn_role(stamp.as_ref())));
            let score = if reorder {
                hit.score * recency * historical * role
            } else {
                hit.score
            };
            ranked.push(Ranked {
                hit,
                stamp,
                status,
                recency,
                historical,
                role: weights.map(|_| role),
                score,
            });
        }
        if reorder {
            ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
        if !force_wide {
            ranked.truncate(k as usize);
        }
        let run = Run {
            ranked,
            now,
            lexical_weight: options.lexical_weight.unwrap_or(1.0),
            semantic_weight: options.semantic_weight.unwrap_or(1.0),
            fusion: options.fusion.clone().unwrap_or_else(|| "blend".into()),
        };
        Ok((
            Some(run),
            consistent && self.core.memory_revision_matches(revision),
        ))
    }

    /// Ids a subject or entity filter limits recall to; none when unrestricted.
    fn restriction(
        index: &Index,
        options: &RecallOptions,
        budget: &mut crate::core::query_limits::QueryBudget,
    ) -> Result<Option<Vec<String>>> {
        let mut allowed: Option<BTreeSet<&str>> = None;
        if let Some(subject) = &options.subject {
            let mut ids = BTreeSet::new();
            for id in index.subject_id_refs(subject.trim()) {
                budget.work(1)?;
                if !ids.contains(id) {
                    budget.reserve(64)?;
                    ids.insert(id);
                }
            }
            allowed = Some(ids);
        }
        if let Some(entities) = &options.entities {
            let mut union = BTreeSet::new();
            for entity in entities {
                budget.work(1)?;
                for id in index.entity_ids(entity.trim()) {
                    budget.work(1)?;
                    if !union.contains(id.as_str()) {
                        budget.reserve(64)?;
                        union.insert(id.as_str());
                    }
                }
            }
            allowed = Some(match allowed {
                Some(mut existing) => {
                    budget.work(existing.len())?;
                    existing.retain(|id| union.contains(id));
                    existing
                }
                None => union,
            });
        }
        if let Some(roles) = &options.roles {
            let mut spoken = Vec::new();
            for (wanted, id) in index.role_ids(roles) {
                budget.work(1)?;
                if wanted && allowed.as_ref().is_none_or(|allowed| allowed.contains(id)) {
                    budget.reserve(id.len().saturating_add(256))?;
                    spoken.push(id.to_owned());
                }
            }
            spoken.sort_unstable();
            return Ok(Some(spoken));
        }
        allowed
            .map(|ids| {
                let mut owned = Vec::new();
                for id in ids {
                    budget.work(1)?;
                    budget.reserve(id.len().saturating_add(256))?;
                    owned.push(id.to_owned());
                }
                Ok(owned)
            })
            .transpose()
    }

    fn recalled(
        &self,
        index: &Index,
        ranked: Ranked,
        known_at: Option<Millis>,
        explanation: Option<Explanation>,
    ) -> Recalled {
        let Ranked {
            hit,
            stamp,
            status,
            score,
            ..
        } = ranked;
        let ingest_time = stamp.as_ref().map(|s| s.ingest);
        let known = stamp.unwrap_or_default();
        Recalled {
            superseded_by: sorted_ids(index.edges(&hit.document_id)),
            id: hit.document_id,
            text: hit.text,
            score,
            status,
            ingest_time,
            event_time: known.event,
            valid_from: known.valid_from,
            valid_to: known.valid_to,
            subject: known.subject,
            entities: known.entities,
            aliases: known.aliases,
            supersedes: known.supersedes,
            metadata: user_metadata(hit.metadata),
            source_uri: hit.source_uri,
            explanation,
            turn: known.turn.map(|turn| index.turn_view(turn, known_at)),
            packed: None,
            linked_from: None,
        }
    }

    fn explanation(
        &self,
        index: &Index,
        run: &Run,
        query: &ExplainTerms,
        options: &RecallOptions,
        ranked: &Ranked,
        rank: Option<usize>,
    ) -> Result<Explanation> {
        let stamp = ranked.stamp.as_ref();
        let id = &ranked.hit.document_id;
        Ok(Explanation {
            retrieved: true,
            rank,
            lexical_score: Some(ranked.hit.lexical_score),
            semantic_score: ranked.hit.semantic_score,
            retrieval_score: Some(ranked.hit.score),
            lexical_weight: run.lexical_weight,
            semantic_weight: run.semantic_weight,
            fusion: run.fusion.clone(),
            matched_terms: ranked
                .hit
                .text
                .as_deref()
                .map(|text| matched_terms(query, text))
                .unwrap_or_default(),
            recency_factor: ranked.recency,
            historical_factor: ranked.historical,
            final_score: Some(ranked.score),
            status: ranked.status,
            as_of: run.now,
            known_at: options.known_at,
            valid_from: stamp.and_then(|s| s.valid_from),
            valid_to: stamp.and_then(|s| s.valid_to),
            within_validity: stamp.is_none_or(|s| {
                s.valid_from.is_none_or(|from| from <= run.now)
                    && s.valid_to.is_none_or(|to| run.now < to)
            }),
            chain: self.chain(index, id)?,
            provenance: None,
            role_factor: ranked.role,
            packing: None,
        })
    }

    /// The facts `id` supersedes and the facts that supersede it, transitively, in effect
    /// order.
    fn chain(&self, index: &Index, id: &str) -> Result<Vec<ChainLink>> {
        let mut links = Vec::new();
        for (relation, members) in [
            (ChainRelation::Predecessor, index.ancestors(id)),
            (ChainRelation::Successor, index.descendants(id)),
        ] {
            for member in members {
                let Some(info) = self.core.get_document_info(&member)? else {
                    continue;
                };
                let stamp = Stamp::from_parts(&info.version, &info.metadata).unwrap_or_default();
                links.push(ChainLink {
                    id: member,
                    relation,
                    effective_from: stamp.effective_from(),
                    ingest_time: stamp.ingest,
                });
            }
        }
        links.sort_by(|a, b| {
            (a.effective_from, a.ingest_time, &a.id).cmp(&(b.effective_from, b.ingest_time, &b.id))
        });
        Ok(links)
    }
}

/// The options a budgeted recall ranks its candidates with: `k` asks for the whole pool.
fn pooled(options: &RecallOptions) -> RecallOptions {
    let pool = options
        .candidate_limit
        .unwrap_or(DEFAULT_CANDIDATES)
        .clamp(1, 1000);
    RecallOptions {
        k: Some(pool),
        ..options.clone()
    }
}

/// The packing view of `result`. It takes the text: what is delivered replaces it.
fn pack_item(result: &mut Recalled, semantic_score: Option<f64>) -> PackItem {
    PackItem {
        id: result.id.clone(),
        text: result.text.take(),
        role: result.turn.as_ref().map(|turn| turn.role),
        status: result.status,
        subject: result.subject.clone(),
        entities: {
            let mut entities = result.entities.clone();
            entities.sort_unstable();
            entities
        },
        source: result.source_uri.clone(),
        metadata: result.metadata.clone(),
        event_time: result.event_time,
        valid_from: result.valid_from,
        valid_to: result.valid_to,
        time: result.event_time.or(result.ingest_time),
        session: result
            .turn
            .as_ref()
            .map(|turn| (turn.session_id.clone(), turn.position)),
        // A region or an effect row of the experience core is delivered whole.
        cuttable: !(result.ingest_time.is_none() && result.id.starts_with("experience:")),
        semantic_score,
    }
}

/// The key of chronological order: undated last, then time, session, position and id.
fn chronological(result: &Recalled) -> (bool, Option<Millis>, Option<(&str, u32)>, &str) {
    let time = result.event_time.or(result.ingest_time);
    let turn = result.turn.as_ref();
    (
        time.is_none(),
        time,
        turn.map(|t| (t.session_id.as_str(), t.position)),
        &result.id,
    )
}

fn turn_role(stamp: Option<&Stamp>) -> Option<TurnRole> {
    stamp?.turn.as_ref().map(|turn| turn.role)
}

/// The facts `id` supersedes: its own stamp's list, which the index mirrors.
fn index_predecessors(index: &Index, id: &str, stamped: &[String]) -> Vec<String> {
    let mut ids: BTreeSet<String> = stamped.iter().cloned().collect();
    ids.extend(index.direct_predecessors(id).iter().cloned());
    ids.into_iter().collect()
}

#[cfg(test)]
mod scope_budget_tests {
    use super::*;
    use crate::core::query_limits::{QueryBudget, QueryLimitExceeded, QueryLimits};
    use std::sync::Arc;

    #[test]
    fn temporal_capture_budgets_only_scoped_metadata_matches() -> Result<()> {
        use super::super::ManualClock;
        use serde_json::json;

        let directory = tempfile::tempdir()?;
        let core = Arc::new(crate::WarmCore::new(
            256,
            Some(directory.path().display().to_string()),
            None,
        )?);
        let memory = Memory::new(core).with_clock(Arc::new(ManualClock::new(100)));
        for (id, subject, supersedes) in [
            ("old", "wanted", None),
            ("current", "wanted", None),
            ("outside", "other", Some(vec!["old".into()])),
        ] {
            memory.remember(RememberInput {
                id: Some(id.into()),
                text: "evidence".into(),
                subject: Some(subject.into()),
                entities: Some(vec![subject.into()]),
                supersedes,
                valid_from: Some(0),
                metadata: Some(json!({"group": subject, "nested": {"group": subject}})),
                ..Default::default()
            })?;
        }
        for i in 0..40 {
            memory.remember(RememberInput {
                id: Some(format!("unrelated-{i}")),
                text: "evidence".into(),
                subject: Some("crowded".into()),
                entities: Some(vec!["crowded".into()]),
                valid_to: Some(50),
                supersedes: Some(vec!["outside".into()]),
                metadata: Some(json!({"group": "other", "nested": {"group": "other"}})),
                ..Default::default()
            })?;
        }
        memory.remember(RememberInput {
            id: Some("needle".into()),
            text: "evidence".into(),
            subject: Some("crowded".into()),
            entities: Some(vec!["crowded".into()]),
            metadata: Some(json!({"group": "needle"})),
            ..Default::default()
        })?;
        let limits = QueryLimits {
            max_work: 16,
            max_bytes: 2048,
            ..Default::default()
        };
        for options in [
            RecallOptions {
                subject: Some("wanted".into()),
                ..Default::default()
            },
            RecallOptions {
                entities: Some(vec!["wanted".into()]),
                ..Default::default()
            },
            RecallOptions {
                filter: Some(json!({"group": "wanted"})),
                ..Default::default()
            },
            RecallOptions {
                filter: Some(json!({"nested": {"group": "wanted"}})),
                ..Default::default()
            },
            RecallOptions {
                subject: Some("wanted".into()),
                filter: Some(json!({"group": "wanted"})),
                ..Default::default()
            },
        ] {
            for (history, expected) in [
                (HistoryMode::Current, "current"),
                (HistoryMode::Historical, "old"),
            ] {
                let (run, consistent) =
                    memory.run_once("evidence", &options, history, 1, false, limits)?;
                assert!(consistent);
                let run = run.unwrap();
                assert_eq!(run.ranked.len(), 1);
                assert_eq!(run.ranked[0].hit.document_id, expected);
            }
        }
        let result = memory.run_once(
            "evidence",
            &RecallOptions::default(),
            HistoryMode::Current,
            1,
            false,
            limits,
        );
        assert!(result.err().unwrap().is::<QueryLimitExceeded>());
        for options in [
            RecallOptions {
                subject: Some("crowded".into()),
                filter: Some(json!({"group": "needle"})),
                ..Default::default()
            },
            RecallOptions {
                entities: Some(vec!["crowded".into()]),
                filter: Some(json!({"group": "needle"})),
                ..Default::default()
            },
        ] {
            for history in [HistoryMode::Current, HistoryMode::All] {
                let (run, consistent) =
                    memory.run_once("evidence", &options, history, 1, false, limits)?;
                assert!(consistent);
                assert_eq!(run.unwrap().ranked[0].hit.document_id, "needle");
            }
        }
        Ok(())
    }

    #[test]
    fn scoped_postings_are_bounded_before_capture_and_intersection() {
        let mut index = Index::default();
        for id in ["a", "b", "c"] {
            index.insert(
                id,
                &Stamp {
                    subject: Some("subject".into()),
                    entities: vec!["entity".into()],
                    ..Stamp::default()
                },
                &|_| None,
            );
        }
        let options = RecallOptions {
            subject: Some("subject".into()),
            ..RecallOptions::default()
        };
        for work in [5, 6, 7] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_work: work,
                ..QueryLimits::default()
            });
            let result = Memory::restriction(&index, &options, &mut budget);
            assert_eq!(result.is_ok(), work >= 6);
        }
        let bytes = 3 * (64 + 256 + 1);
        for limit in [bytes - 1, bytes, bytes + 1] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_bytes: limit,
                ..QueryLimits::default()
            });
            let result = Memory::restriction(&index, &options, &mut budget);
            assert_eq!(result.is_ok(), limit >= bytes);
        }
        let options = RecallOptions {
            entities: Some(vec!["entity".into()]),
            ..options
        };
        let mut budget = QueryBudget::new(QueryLimits {
            max_bytes: 63,
            ..QueryLimits::default()
        });
        let error = Memory::restriction(&index, &options, &mut budget).unwrap_err();
        assert_eq!(
            error.downcast_ref::<QueryLimitExceeded>().unwrap().resource,
            "bytes"
        );
        let mut budget = QueryBudget::new(QueryLimits::default());
        assert_eq!(
            Memory::restriction(&index, &options, &mut budget)
                .unwrap()
                .unwrap(),
            vec!["a", "b", "c"]
        );
    }

    /// Recall over the whole store reads the facts that are not current off the index; scoped to
    /// an entity every fact mentions it checks each fact. Both must answer alike.
    #[test]
    fn unscoped_recall_equals_recall_scoped_to_every_fact() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().display().to_string();
        let memory = Memory::new(Arc::new(crate::WarmCore::new(256, Some(path), None)?));
        for i in 0..60_i64 {
            memory.remember(RememberInput {
                id: Some(format!("f{i}")),
                text: format!("shared w{} w{} w{}", i % 5, i % 7, i % 11),
                entities: Some(vec!["all".into()]),
                event_time: Some(i),
                valid_from: (i % 6 == 0).then_some(i),
                valid_to: (i % 4 == 0).then_some(i + 20),
                supersedes: (i % 9 == 8).then(|| vec![format!("f{}", i - 3)]),
                ..Default::default()
            })?;
        }
        memory.forget(
            &ForgetScope::Ids {
                ids: vec!["f8".into(), "f17".into(), "f20".into()],
            },
            &ForgetOptions::default(),
        )?;
        for as_of in [None, Some(0), Some(15), Some(30), Some(64)] {
            for history in [HistoryMode::Current, HistoryMode::Historical] {
                for query in ["shared w1", "w2 w3", "absent"] {
                    let options = RecallOptions {
                        as_of,
                        history: Some(history),
                        k: Some(8),
                        ..Default::default()
                    };
                    let scoped = RecallOptions {
                        entities: Some(vec!["all".into()]),
                        ..options.clone()
                    };
                    assert_eq!(
                        serde_json::to_value(memory.recall(query, &options)?)?,
                        serde_json::to_value(memory.recall(query, &scoped)?)?,
                        "{query} {history:?} at {as_of:?}"
                    );
                }
            }
        }
        Ok(())
    }

    /// The ceilings `docs/concepts.md` states for role recall under the default query budget.
    #[test]
    fn role_recall_charges_each_matching_turn_and_more_once_a_fact_is_superseded() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let core = Arc::new(crate::WarmCore::new(
            256,
            Some(directory.path().display().to_string()),
            None,
        )?);
        let memory = Memory::new(core);
        const TURNS: usize = 8;
        let turns = (0..TURNS)
            .map(|_| TurnItem {
                text: "evidence".into(),
                ..Default::default()
            })
            .collect();
        let stored = memory.remember_conversation(TurnBatch {
            session_id: "s".into(),
            start_position: None,
            turns,
        })?;
        let id = stored[0].id.len();
        assert!(stored.iter().all(|turn| turn.id.len() == id));
        let roles = RecallOptions {
            roles: Some(vec![TurnRole::User]),
            ..Default::default()
        };
        let check = |per_turn: usize| -> Result<()> {
            let needed = TURNS * per_turn;
            for max_bytes in [needed - 1, needed, needed + 1] {
                let limits = QueryLimits {
                    max_bytes,
                    ..Default::default()
                };
                let run =
                    memory.run_once("evidence", &roles, HistoryMode::Current, 1, false, limits);
                assert_eq!(run.is_ok(), max_bytes >= needed, "{max_bytes} for {needed}");
            }
            Ok(())
        };
        let listed = id + 256;
        check(listed)?;
        let default = QueryLimits::default().max_bytes;
        assert_eq!((id, default / listed), (41, 225_955));
        // One supersession anywhere in the store makes recall check every listed turn's status.
        for (fact, supersedes) in [("old", None), ("new", Some(vec!["old".into()]))] {
            memory.remember(RememberInput {
                id: Some(fact.into()),
                text: "unrelated".into(),
                supersedes,
                ..Default::default()
            })?;
        }
        let checked = listed + 4 * id + 256;
        check(checked)?;
        assert_eq!(default / checked, 93_596);
        Ok(())
    }
}
