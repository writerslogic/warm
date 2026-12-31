// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use super::{
    mutation::{validate_public_id, Mutation},
    WarmCore,
};
use crate::core::documents::{self, VectorIndexMode, VectorQueryOptions};
use crate::core::vector_records::{self as records, *};
use anyhow::{ensure, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const MAX_TRANSACTION_BYTES: usize = 32 * 1024 * 1024;
const MAX_BATCH_METADATA: usize = 8 * 1024 * 1024;
const MAX_EMBEDDING_VALUES: usize = 1_048_576;

impl WarmCore {
    fn vector_record_revision(&self, revision: u64) -> String {
        let instance: String = self
            .vector_record_instance
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("vr1:{instance}:{revision:016x}")
    }

    fn check_vector_record_revision(&self, expected: Option<&str>) -> Result<u64> {
        let revision = self.revision();
        if expected.is_some_and(|expected| {
            expected.len() != 53 || expected != self.vector_record_revision(revision)
        }) {
            return Err(VectorRecordRevisionConflict.into());
        }
        Ok(revision)
    }

    fn require_vector_records(&self) -> Result<usize> {
        ensure!(self.schema >= crate::core::format::VECTOR_RECORDS_SCHEMA_VERSION,
            "vector records require store schema 7; create with vectorRecords or use warm-format upgrade to create an upgraded copy");
        self.config
            .embedding_space
            .as_ref()
            .map(|space| space.dimensions)
            .ok_or_else(|| anyhow::anyhow!("vector records require an embedding space"))
    }

    pub fn mutate_vector_records(
        &self,
        operations: Vec<VectorRecordOperation>,
        options: &VectorRecordRevisionOptions,
    ) -> Result<VectorRecordMutationResult> {
        let embedding_dimensions = self.require_vector_records()?;
        ensure!(
            (1..=documents::MAX_BATCH_ITEMS).contains(&operations.len()),
            "vector record transaction requires 1..=4096 operations"
        );
        let mut mutations = Vec::with_capacity(operations.len());
        let mut actions = Vec::with_capacity(operations.len());
        let mut metadata_bytes = 0usize;
        let mut embedding_values = 0usize;
        let mut id_bytes = 0usize;
        for operation in operations {
            let (op, id, record) = match operation {
                VectorRecordOperation::Insert { record } => {
                    ("insert", record.id.clone(), Some(record))
                }
                VectorRecordOperation::Upsert { record } => {
                    ("upsert", record.id.clone(), Some(record))
                }
                VectorRecordOperation::Delete { id } => ("delete", id, None),
            };
            validate_public_id(&id)?;
            ensure!(
                id.len() <= u16::MAX as usize - "hms:chunk::0".len(),
                "vector record ID exceeds chunk ID bound"
            );
            id_bytes = id_bytes
                .checked_add(id.len())
                .filter(|&n| n <= MAX_BATCH_METADATA)
                .ok_or_else(|| anyhow::anyhow!("vector record batch ID bytes exceed 8 MiB"))?;
            if let Some(record) = record {
                documents::serialized_size(&record.metadata, MAX_RECORD_BYTES)?;
                embedding_values = embedding_values
                    .checked_add(record.vector.len())
                    .filter(|&n| n <= MAX_EMBEDDING_VALUES)
                    .ok_or_else(|| {
                        anyhow::anyhow!("vector record batch exceeds 1048576 embedding values")
                    })?;
                let document = records::prepare(record, self.dimensions, embedding_dimensions)?;
                metadata_bytes = metadata_bytes
                    .checked_add(documents::serialized_size(
                        &document.metadata,
                        MAX_RECORD_BYTES,
                    )?)
                    .filter(|&n| n <= MAX_BATCH_METADATA)
                    .ok_or_else(|| anyhow::anyhow!("vector record batch metadata exceeds 8 MiB"))?;
                mutations.push(Mutation::Document(Arc::new(document)));
            } else {
                mutations.push(Mutation::DeleteDocument { id: id.clone() });
            }
            actions.push((op, id));
        }
        let deleted: Vec<String> = actions
            .iter()
            .filter(|(op, _)| *op == "delete")
            .map(|(_, id)| id.clone())
            .collect();
        self.audit_deletes(&mut mutations, deleted.iter().map(String::as_str))?;
        let payload = self.transaction_payload(&mutations)?;
        ensure!(
            payload.len() <= MAX_TRANSACTION_BYTES,
            "vector record transaction exceeds 32 MiB"
        );
        let (revision, outcomes) = self.commit_serialized_checked(&mutations, &payload, || {
            self.check_vector_record_revision(options.if_revision.as_deref())?;
            let store = self.documents.read();
            let mut staged: BTreeMap<&str, bool> = BTreeMap::new();
            let mut outcomes = Vec::with_capacity(actions.len());
            for (op, id) in &actions {
                let op = *op;
                let id = id.as_str();
                let exists = if let Some(exists) = staged.get(id) {
                    *exists
                } else {
                    // Checkpoints contain ordinary documents, which `get` does not expose.
                    let previous = store.get(id);
                    ensure!(
                        previous.map_or_else(
                            || !store.contains_key(id),
                            |document| records::is_record(document)
                        ),
                        "vector record ID belongs to an ordinary document"
                    );
                    previous.is_some()
                };
                ensure!(
                    op != "insert" || !exists,
                    "vector record insert requires an absent ID"
                );
                staged.insert(id, op != "delete");
                outcomes.push(VectorRecordOutcome {
                    op: op.into(),
                    id: id.into(),
                    created: (op != "delete").then_some(!exists),
                    deleted: (op == "delete").then_some(exists),
                });
            }
            Ok(outcomes)
        })?;
        // Delivery moves the revision, so the caller's next `if_revision` must name the later one.
        let revision = revision + self.finish_deletes(deleted.iter().map(String::as_str))?;
        Ok(VectorRecordMutationResult {
            revision: self.vector_record_revision(revision),
            outcomes,
        })
    }

    pub fn get_vector_record(
        &self,
        id: &str,
        options: &VectorRecordRevisionOptions,
    ) -> Result<VectorRecordGetResult> {
        self.require_vector_records()?;
        validate_public_id(id)?;
        // Checkpoints cannot contain vector records; every record is in the overlay.
        let _read = self.mutation_gate.read();
        let revision = self.check_vector_record_revision(options.if_revision.as_deref())?;
        let store = self.documents.read();
        let record = store
            .get(id)
            .filter(|document| records::is_record(document))
            .map(|document| read_input(document))
            .transpose()?;
        Ok(VectorRecordGetResult {
            revision: self.vector_record_revision(revision),
            record,
        })
    }

    /// `from` is inclusive; pass `nextFrom` unchanged to continue the same revision.
    pub fn list_vector_records(
        &self,
        options: &VectorRecordListOptions,
    ) -> Result<VectorRecordListResult> {
        self.require_vector_records()?;
        let limit = options.limit.unwrap_or(100.0);
        ensure!(
            limit.is_finite() && limit.fract() == 0.0 && (1.0..=1000.0).contains(&limit),
            "limit must be an integer in 1..=1000"
        );
        if let Some(from) = &options.from {
            validate_public_id(from)?;
        }
        let _read = self.mutation_gate.read();
        let revision = self.check_vector_record_revision(options.if_revision.as_deref())?;
        let store = self.documents.read();
        let mut documents = store
            .shared_values_from(options.from.as_deref().unwrap_or(""))
            .filter(|document| records::is_record(document));
        let records = documents
            .by_ref()
            .take(limit as usize)
            .map(|document| records::read(&document, options.include_vectors.unwrap_or(true)))
            .collect::<Result<Vec<_>>>()?;
        let next_from = documents.next().map(|document| document.id.clone());
        Ok(VectorRecordListResult {
            revision: self.vector_record_revision(revision),
            records,
            next_from,
        })
    }

    pub fn query_vector_records(
        &self,
        vector: &[f64],
        k: usize,
        options: &VectorRecordQueryOptions,
    ) -> Result<VectorRecordQueryResult> {
        self.query_vector_records_inner(vector, k, options, None)
    }

    pub fn query_vectra_records(
        &self,
        vector: &[f64],
        k: usize,
        filter: &serde_json::Value,
        options: &VectorRecordQueryOptions,
    ) -> Result<VectorRecordQueryResult> {
        let filter = records::vectra_filter::Filter::parse(filter)?;
        self.query_vector_records_inner(vector, k, options, Some(&filter))
    }

    fn query_vector_records_inner(
        &self,
        vector: &[f64],
        k: usize,
        options: &VectorRecordQueryOptions,
        filter: Option<&records::vectra_filter::Filter>,
    ) -> Result<VectorRecordQueryResult> {
        let dimensions = self.require_vector_records()?;
        let mode = options
            .mode
            .as_deref()
            .map_or(Some(VectorIndexMode::Exact), VectorIndexMode::parse)
            .ok_or_else(|| anyhow::anyhow!("mode must be exact, auto or graph"))?;
        let ef = options.ef.unwrap_or(documents::DEFAULT_EF as f64);
        ensure!(
            ef.is_finite() && ef.fract() == 0.0 && (1.0..=documents::MAX_EF as f64).contains(&ef),
            "ef must be an integer in 1..=4096"
        );
        let requested = options
            .document_ids
            .as_ref()
            .map(|ids| {
                let mut bytes = 0usize;
                ensure!(
                    ids.len() <= MAX_EMBEDDING_VALUES,
                    "vector record eligibility exceeds 1048576 IDs"
                );
                let mut unique = BTreeSet::new();
                for id in ids {
                    validate_public_id(id)?;
                    bytes = bytes
                        .checked_add(id.len())
                        .filter(|&n| n <= MAX_BATCH_METADATA)
                        .ok_or_else(|| {
                            anyhow::anyhow!("vector record eligibility exceeds 8 MiB")
                        })?;
                    ensure!(
                        unique.insert(id.as_str()),
                        "vector record eligibility IDs must be unique"
                    );
                }
                Ok(unique)
            })
            .transpose()?;
        for attempt in 0..3 {
            let (revision, candidates) = {
                let _read = self.mutation_gate.read();
                let revision = self.check_vector_record_revision(options.if_revision.as_deref())?;
                let store = self.documents.read();
                let candidates = if let Some(filter) = filter {
                    let indexed = store.vectra_filter_candidates(filter)?;
                    let documents: Box<dyn Iterator<Item = Arc<documents::StoredDocument>> + '_> =
                        match (indexed, requested.as_ref()) {
                            (Some(indexed), Some(requested)) if requested.len() < indexed.len() => {
                                Box::new(requested.iter().filter_map(|id| store.get(id).cloned()))
                            }
                            (Some(indexed), _) => {
                                Box::new(indexed.iter().filter_map(|id| store.get(id).cloned()))
                            }
                            (None, Some(requested)) => {
                                Box::new(requested.iter().filter_map(|id| store.get(id).cloned()))
                            }
                            (None, None) => Box::new(store.shared_values()),
                        };
                    let mut selected = Vec::new();
                    let mut bytes = 0usize;
                    for document in documents {
                        if !records::is_record(&document)
                            || requested
                                .as_ref()
                                .is_some_and(|ids| !ids.contains(document.id.as_str()))
                            || !filter.matches(&document)
                        {
                            continue;
                        }
                        ensure!(
                            selected.len() < MAX_EMBEDDING_VALUES,
                            "vector record eligibility exceeds 1048576 IDs"
                        );
                        bytes = bytes
                            .checked_add(document.id.len())
                            .filter(|&n| n <= MAX_BATCH_METADATA)
                            .ok_or_else(|| {
                                anyhow::anyhow!("vector record eligibility exceeds 8 MiB")
                            })?;
                        selected.push(document);
                    }
                    Some(selected)
                } else if let Some(requested) = &requested {
                    Some(
                        requested
                            .iter()
                            .filter_map(|id| {
                                store
                                    .get(id)
                                    .filter(|document| records::is_record(document))
                                    .cloned()
                            })
                            .collect(),
                    )
                } else if store.vector_search_only_records() {
                    None
                } else {
                    Some(
                        store
                            .shared_values()
                            .filter(|document| records::is_record(document))
                            .collect(),
                    )
                };
                (revision, candidates)
            };
            let min_score = options.min_score.unwrap_or(-1.0);
            let (hits, diagnostics) = if let Some(candidates) = candidates {
                (
                    rank_records(candidates, vector, dimensions, k, min_score)?,
                    documents::VectorSearchDiagnostics {
                        route: documents::VectorSearchRoute::FilteredExact,
                        candidate_dimensions: dimensions,
                        shortlist_limit: None,
                        graph_degree: None,
                        graph_build_ef: None,
                    },
                )
            } else {
                let found = self.search_vectors_with_report(
                    vector,
                    k,
                    &VectorQueryOptions {
                        mode,
                        ef: ef as usize,
                        min_score,
                        ..Default::default()
                    },
                )?;
                (
                    found
                        .results
                        .into_iter()
                        .map(|hit| (hit.document_id, hit.score))
                        .collect(),
                    found.diagnostics,
                )
            };
            #[cfg(test)]
            tests::after_ranking();
            let _read = self.mutation_gate.read();
            if revision != self.revision() {
                if options.if_revision.is_some() || attempt == 2 {
                    return Err(VectorRecordRevisionConflict.into());
                }
                continue;
            }
            let store = self.documents.read();
            let mut results = Vec::with_capacity(hits.len());
            for (id, score) in hits {
                let document = store.get(&id).ok_or_else(|| {
                    anyhow::anyhow!("ranked vector record disappeared without a revision change")
                })?;
                ensure!(
                    records::is_record(document),
                    "ranked result is not a vector record"
                );
                results.push(read_hit(
                    document,
                    score,
                    options.raw_vectors.unwrap_or(false),
                )?);
            }
            return Ok(VectorRecordQueryResult {
                revision: self.vector_record_revision(revision),
                results,
                diagnostics,
            });
        }
        unreachable!("last changed attempt returns conflict")
    }
}

fn rank_records(
    candidates: Vec<Arc<documents::StoredDocument>>,
    vector: &[f64],
    dimensions: usize,
    k: usize,
    min_score: f64,
) -> Result<Vec<(String, f64)>> {
    struct Candidate<'a> {
        document: &'a documents::StoredDocument,
        score: f64,
    }
    impl PartialEq for Candidate<'_> {
        fn eq(&self, other: &Self) -> bool {
            self.cmp(other).is_eq()
        }
    }
    impl Eq for Candidate<'_> {}
    impl PartialOrd for Candidate<'_> {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Candidate<'_> {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            other
                .score
                .total_cmp(&self.score)
                .then_with(|| self.document.id.cmp(&other.document.id))
        }
    }
    ensure!(
        (1..=documents::MAX_K).contains(&k),
        "require 1 <= k <= {}",
        documents::MAX_K
    );
    ensure!(
        min_score.is_finite() && (-1.0..=1.0).contains(&min_score),
        "minScore must be in [-1,1]"
    );
    let query = documents::normalize_embedding(vector, dimensions)?;
    let mut hits = std::collections::BinaryHeap::with_capacity(k.min(candidates.len()));
    for document in &candidates {
        let embedding = document
            .chunks
            .first()
            .and_then(|chunk| chunk.embedding.as_ref())
            .ok_or_else(|| anyhow::anyhow!("vector record is missing its embedding"))?;
        ensure!(
            document.chunks.len() == 1 && embedding.len() == dimensions,
            "invalid vector record embedding"
        );
        let score = embedding.cosine(&query);
        if score >= min_score {
            let candidate = Candidate { document, score };
            if hits.len() < k {
                hits.push(candidate);
            } else if let Some(mut worst) = hits.peek_mut() {
                if candidate < *worst {
                    *worst = candidate;
                }
            }
        }
    }
    Ok(hits
        .into_sorted_vec()
        .into_iter()
        .map(|candidate| (candidate.document.id.clone(), candidate.score))
        .collect())
}

fn read_input(document: &documents::StoredDocument) -> Result<VectorRecordInput> {
    let record = records::read(document, true)?;
    Ok(VectorRecordInput {
        id: record.id,
        vector: record.vector.expect("requested vector"),
        metadata: record.metadata,
    })
}

fn read_hit(
    document: &documents::StoredDocument,
    score: f64,
    raw: bool,
) -> Result<VectorRecordHit> {
    if raw {
        let (f64le, metadata) = records::envelope(document)?;
        return Ok(VectorRecordHit {
            item: VectorRecordInput {
                id: document.id.clone(),
                vector: Vec::new(),
                metadata: metadata.clone(),
            },
            score,
            vector_base64: Some(f64le.to_owned()),
        });
    }
    Ok(VectorRecordHit {
        item: read_input(document)?,
        score,
        vector_base64: None,
    })
}

#[cfg(test)]
mod tests;
