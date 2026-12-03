// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Standalone development adapter. Build in a private Cargo project with a pinned WARM
// checkout and Narrative Graph snapshot. See the evaluation protocol for the manifest.

use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use narrative_graph::{analyze_document, Options};
use serde::Deserialize;
use serde_json::json;
use writerslogic_warm::core::embed::{EmbedOptions, Embedder};

#[derive(Deserialize)]
struct Input {
    key: String,
    query: bool,
    text: String,
}

fn main() -> Result<()> {
    let pack = std::env::args_os()
        .nth(1)
        .context("expected local embedding pack")?;
    let options = EmbedOptions {
        max_length: Some(256),
        threads: 2,
        ..EmbedOptions::default()
    };
    let model = Embedder::from_pack(Path::new(&pack), None, &options)?;
    eprintln!("embedding pack sha256 {}", model.pack_sha256());
    let input = io::stdin().lock();
    let mut out = BufWriter::new(io::stdout().lock());
    let mut remaining = input.lines();
    loop {
        let batch: Vec<Input> = remaining
            .by_ref()
            .take(32)
            .map(|line| Ok(serde_json::from_str(&line?)?))
            .collect::<Result<_>>()?;
        if batch.is_empty() {
            break;
        }
        for query in [false, true] {
            let rows: Vec<_> = batch.iter().filter(|row| row.query == query).collect();
            if rows.is_empty() {
                continue;
            }
            let passages: Vec<_> = rows.iter().map(|row| row.text.as_str()).collect();
            let started = Instant::now();
            let embeddings = if query {
                model.embed_query(&passages)?
            } else {
                model.embed_passages(&passages)?
            };
            let embedding_us = started.elapsed().as_micros() as f64 / rows.len() as f64;
            for (row, embedding) in rows.into_iter().zip(embeddings) {
                let started = Instant::now();
                let extracted = analyze_document(&row.text, &Options::default())?;
                let analysis_us = started.elapsed().as_micros();
                serde_json::to_writer(
                    &mut out,
                    &json!({
                        "key": row.key,
                        "embedding": embedding,
                        "embedding_us": embedding_us,
                        "analysis_us": analysis_us,
                        "mentions": extracted.mentions,
                        "propositions": extracted.propositions,
                        "links": extracted.proposition_links,
                    }),
                )?;
                writeln!(out)?;
            }
        }
    }
    Ok(())
}
