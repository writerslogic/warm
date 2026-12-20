// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Instant;
use writerslogic_warm::core::documents::{EncodeMode, IngestOptions};
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{DocumentInput, EmbeddingSpace, SearchOptions, WarmCore};

fn bytes(root: &Path, dir: &Path, files: &mut BTreeMap<String, [u64; 2]>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let child = entry.path();
        if entry.file_type()?.is_dir() {
            bytes(root, &child, files)?;
        } else if entry.file_type()?.is_file() {
            let metadata = entry.metadata()?;
            files.insert(
                child.strip_prefix(root).unwrap().display().to_string(),
                [metadata.len(), metadata.blocks() * 512],
            );
        }
    }
    Ok(())
}

fn rss() -> std::io::Result<BTreeMap<String, u64>> {
    let mut output = BTreeMap::new();
    for line in fs::read_to_string("/proc/self/status")?.lines() {
        if let Some((key, fields)) = line.split_once(':') {
            if matches!(key, "VmRSS" | "VmHWM" | "RssAnon" | "RssFile") {
                let kib = fields
                    .split_ascii_whitespace()
                    .next()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap();
                output.insert(key.to_owned(), kib);
            }
        }
    }
    Ok(output)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [documents, queries, directory, style] = args.as_slice() else {
        return Err("expected documents.jsonl queries.jsonl store {dense,plain,lz4}".into());
    };
    let root = Path::new(directory);
    if root.exists() {
        return Err("provide a fresh store directory".into());
    }
    let initial = rss()?;
    let dense = style == "dense";
    let mut config = WarmConfig {
        embedding_space: dense.then(|| EmbeddingSpace {
            model: "granite-embedding-30m-english-int8".to_owned(),
            revision: "frontier-pack".to_owned(),
            dimensions: 384,
            normalization: "l2".to_owned(),
            metric: "cosine".to_owned(),
        }),
        ..WarmConfig::default()
    };
    config.document_checkpoint.compress_text = style == "lz4";
    config.document_checkpoint.text_cache_bytes = 0;
    let warm = WarmCore::new(1024, Some(directory.to_owned()), Some(config.clone()))?;
    let options = IngestOptions {
        encode: EncodeMode::Lexical,
        ..Default::default()
    };
    let start = Instant::now();
    let mut batch = Vec::with_capacity(64);
    let mut n = 0;
    let mut source_bytes = 0;
    for line in BufReader::new(File::open(documents)?).lines() {
        let mut input: DocumentInput = serde_json::from_str(&line?)?;
        input.chunk_words = Some(4096);
        if !dense {
            input.embeddings = None;
        }
        source_bytes += input.text.len();
        batch.push(input);
        n += 1;
        if batch.len() == 64 {
            warm.memorize_documents_with(std::mem::take(&mut batch), &options)?;
        }
    }
    if !batch.is_empty() {
        warm.memorize_documents_with(batch, &options)?;
    }
    let ingest = start.elapsed().as_secs_f64();
    let mut before_compaction = BTreeMap::new();
    bytes(root, root, &mut before_compaction)?;
    let start = Instant::now();
    warm.compact()?;
    warm.flush()?;
    drop(warm);
    let compact = start.elapsed().as_secs_f64();
    let mut after_compaction = BTreeMap::new();
    bytes(root, root, &mut after_compaction)?;
    let start = Instant::now();
    let reopened = WarmCore::new(1024, Some(directory.to_owned()), Some(config))?;
    let reopen = start.elapsed().as_secs_f64();
    let reopened_rss = rss()?;
    let mut hits = 0;
    let mut hybrid = Vec::new();
    let mut lexical = Vec::new();
    for (i, row) in BufReader::new(File::open(queries)?).lines().enumerate() {
        let (query, vector): (String, Vec<f64>) = serde_json::from_str(&row?)?;
        for use_dense in [i % 2 == 0, i % 2 != 0] {
            if use_dense && !dense {
                continue;
            }
            let options = SearchOptions {
                k: Some(8),
                fusion: Some("rrf".to_owned()),
                embedding: use_dense.then(|| vector.clone()),
                ..Default::default()
            };
            let start = Instant::now();
            hits += reopened.search_documents(&query, &options)?.len();
            (if use_dense { &mut hybrid } else { &mut lexical })
                .push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let percentiles = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        let last = (values.len() - 1) as f64;
        serde_json::json!({"p50": values[(last * 0.5).round() as usize],
                           "p95": values[(last * 0.95).round() as usize]})
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "documents": n, "source_bytes": source_bytes, "style": style, "returned_hits": hits,
            "checkpoint_serving": reopened.serves_from_checkpoint(), "ingest_seconds": ingest,
            "compact_seconds": compact, "reopen_seconds": reopen, "lexical_ms": percentiles(lexical),
        "hybrid_ms": dense.then(|| percentiles(hybrid)), "rss_kib": {"initial": initial, "reopen": reopened_rss,
                                                           "after_queries": rss()?},
        "file_bytes_columns": ["logical", "allocated"],
            "before_compaction": before_compaction, "after_compaction": after_compaction,
        }))?
    );
    Ok(())
}
