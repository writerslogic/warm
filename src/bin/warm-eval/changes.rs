// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Recall of one fixed-seed store as it is loaded, changed, compacted and reopened.
//!
//! Entries that were updated are queried apart from entries nothing touched, so a loss in only
//! the first group points at the update path. Words repeat across documents, so a query has
//! competitors; the right answer is the document it was made from.

use anyhow::{ensure, Result};
use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Instant;
use writerslogic_warm::{
    core::WarmConfig, DocumentInput, EmbeddingSpace, EntangledHVec, SearchOptions, WarmCore,
};

const SEED: u64 = 41;
const VOCABULARY: usize = 600;
const WORDS: usize = 12;
const QUERY_WORDS: usize = 4;
const EMBEDDING: usize = 32;

/// What document or vector `index` holds after `version` updates.
struct Entry {
    words: Vec<String>,
    embedding: Vec<f64>,
    vector: u64,
}

fn entry(index: usize, version: u64) -> Entry {
    let vector = SEED + ((index as u64) << 8) + version;
    let mut rng = SmallRng::seed_from_u64(vector);
    Entry {
        words: (0..WORDS)
            .map(|_| format!("term{}", rng.random_range(0..VOCABULARY)))
            .collect(),
        embedding: (0..EMBEDDING)
            .map(|_| rng.random_range(-1.0..1.0))
            .collect(),
        vector,
    }
}

fn document_id(index: usize) -> String {
    format!("document-{index}")
}

fn vector_id(index: usize) -> String {
    format!("vector-{index}")
}

fn store(warm: &WarmCore, index: usize, version: u64, dimensions: usize) -> Result<()> {
    let entry = entry(index, version);
    warm.memorize_document(DocumentInput {
        id: document_id(index),
        text: entry.words.join(" "),
        source_uri: None,
        version: None,
        metadata: None,
        chunk_words: None,
        overlap_words: None,
        store_text: Some(true),
        embeddings: Some(vec![entry.embedding]),
        title_weight: None,
    })?;
    warm.memorize(
        vector_id(index),
        EntangledHVec::new_deterministic(dimensions, entry.vector),
    )
}

struct Found {
    /// Ids, each with the stored text when the search returns one.
    results: Vec<(String, String)>,
    micros: f64,
    route: String,
}

struct Workload {
    dimensions: usize,
    k: usize,
    /// Documents `0..updated` are updated and the next `deleted` are deleted.
    updated: usize,
    deleted: usize,
    /// First document of the unchanged group, which has as many queries as the updated one.
    unchanged: usize,
}

impl Workload {
    fn search(&self, warm: &WarmCore, kind: &str, entry: &Entry) -> Result<Found> {
        if kind == "vector" {
            let query = EntangledHVec::new_deterministic(self.dimensions, entry.vector);
            let route = warm.explain_query(&query, self.k as u32).route;
            let started = Instant::now();
            let found = warm.query(&query, self.k as u32)?;
            let micros = started.elapsed().as_secs_f64() * 1e6;
            return Ok(Found {
                results: found.into_iter().map(|r| (r.id, String::new())).collect(),
                micros,
                route,
            });
        }
        let words = kind == "words";
        let options = SearchOptions {
            k: Some(self.k as u32),
            embedding: (!words).then(|| entry.embedding.clone()),
            lexical_weight: (!words).then_some(0.0),
            ..Default::default()
        };
        let query = entry.words[..QUERY_WORDS].join(" ");
        let started = Instant::now();
        let found = warm.search_documents(&query, &options)?;
        let micros = started.elapsed().as_secs_f64() * 1e6;
        Ok(Found {
            results: found
                .into_iter()
                .map(|r| (r.document_id, r.text.unwrap_or_default()))
                .collect(),
            micros,
            route: kind.into(),
        })
    }

    /// Measures every search for both groups; `changed` says whether the changes were made.
    fn step(&self, warm: &WarmCore, name: &str, changed: bool) -> Result<(Value, f64)> {
        let version = u64::from(changed);
        let mut groups = Vec::new();
        let mut lowest = 1.0_f64;
        let mut stale = 0;
        for kind in ["words", "embedding", "vector"] {
            let id = if kind == "vector" {
                vector_id
            } else {
                document_id
            };
            for (group, first, version) in
                [("changed", 0, version), ("unchanged", self.unchanged, 0)]
            {
                let (mut hits, mut latency, mut routes) = (0, Vec::new(), Vec::new());
                for index in first..first + self.updated {
                    let found = self.search(warm, kind, &entry(index, version))?;
                    hits += usize::from(found.results.iter().any(|(found, _)| *found == id(index)));
                    latency.push(found.micros);
                    if !routes.contains(&found.route) {
                        routes.push(found.route);
                    }
                }
                latency.sort_by(f64::total_cmp);
                let recall = hits as f64 / self.updated as f64;
                lowest = lowest.min(recall);
                groups.push(json!({
                    "search": kind, "group": group, "queries": self.updated, "routes": routes,
                    "recall_at_k": recall,
                    "p50_latency_us": super::percentile(&latency, 0.50),
                    "p95_latency_us": super::percentile(&latency, 0.95),
                    "p99_latency_us": super::percentile(&latency, 0.99),
                }));
            }
            if changed {
                // What replaced and deleted entries held, which only a stale index still finds.
                for index in 0..self.updated + self.deleted {
                    let old = entry(index, 0);
                    let text = old.words.join(" ");
                    for (found, found_text) in self.search(warm, kind, &old)?.results {
                        let gone = (self.updated..self.updated + self.deleted)
                            .any(|deleted| found == id(deleted));
                        stale += usize::from(gone || found_text == text);
                    }
                }
            }
        }
        ensure!(
            stale == 0,
            "{stale} deleted or replaced entries were returned after step {name:?}"
        );
        Ok((
            json!({"step": name, "stale_results": stale, "groups": groups}),
            lowest,
        ))
    }
}

pub fn run(documents: usize, dimensions: usize, k: usize, minimum: f64) -> Result<()> {
    ensure!(documents >= 12, "--changes needs at least 12 documents");
    ensure!((1..=1000).contains(&k), "k must be 1..=1000");
    let workload = Workload {
        dimensions,
        k,
        updated: documents / 6,
        deleted: documents / 12,
        unchanged: documents / 2,
    };
    let directory = tempfile::tempdir()?;
    let open = |path: &Path| {
        WarmCore::new(
            u32::try_from(dimensions)?,
            Some(path.display().to_string()),
            Some(WarmConfig {
                embedding_space: Some(EmbeddingSpace {
                    model: "random".into(),
                    revision: "1".into(),
                    dimensions: EMBEDDING,
                    normalization: "l2".into(),
                    metric: "cosine".into(),
                }),
                ..Default::default()
            }),
        )
    };
    let warm = open(directory.path())?;
    for index in 0..documents {
        store(&warm, index, 0, dimensions)?;
    }
    warm.train_nsg()?;
    let mut steps = vec![workload.step(&warm, "loaded", false)?];

    for index in 0..workload.updated {
        store(&warm, index, 1, dimensions)?;
    }
    for index in workload.updated..workload.updated + workload.deleted {
        ensure!(
            warm.delete_document(&document_id(index))? && warm.delete(&vector_id(index))?,
            "entry {index} was not there to delete"
        );
    }
    steps.push(workload.step(&warm, "changed", true)?);
    warm.compact()?;
    steps.push(workload.step(&warm, "compacted", true)?);
    drop(warm);
    steps.push(workload.step(&open(directory.path())?, "reopened", true)?);

    let lowest = steps.iter().fold(1.0_f64, |low, step| low.min(step.1));
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "schema_version": 1, "evaluation": "recall_after_changes", "seed": SEED,
            "warm_version": env!("CARGO_PKG_VERSION"), "documents": documents,
            "dimensions": dimensions, "k": k, "updated": workload.updated,
            "deleted": workload.deleted, "lowest_recall_at_k": lowest,
            "steps": steps.into_iter().map(|step| step.0).collect::<Vec<_>>(),
        }))?
    );
    ensure!(
        lowest >= minimum,
        "recall@{k} {lowest:.4} is below required {minimum:.4}"
    );
    Ok(())
}
