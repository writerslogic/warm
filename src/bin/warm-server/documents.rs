// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Document endpoints: ingest (single, batch, NDJSON stream), delete, list, stats, query and
//! index maintenance.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use writerslogic_warm::core::documents::{
    GraphUnavailable, IngestOptions, VectorIndexMode, VectorQueryOptions, MAX_EF,
};
use writerslogic_warm::{chunk_document, DocumentInput, SearchOptions};

use crate::auth::Scope;
use crate::config::*;
use crate::error::{ApiError, ApiResult};
use crate::request::*;
use crate::tenants::{AppState, CoreGuard};
use crate::types::*;
use crate::vindex;

/// One document. `vector` has exactly `--input-dim` finite numbers (omit it only when the server
/// embeds text on-device).
#[derive(Deserialize, JsonSchema)]
pub struct DocIn {
    pub id: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub vector: Option<Vec<f64>>,
    #[serde(default)]
    pub metadata: Option<Value>,
    /// Import-owner digest; must match metadata.warm_import_identity.
    #[serde(default)]
    pub import_identity: Option<String>,
    /// Explicitly adopt a matching legacy source record without an owner stamp.
    #[serde(default)]
    pub import_adopt_legacy: bool,
}

pub struct ValidDoc {
    pub input: DocumentInput,
    /// Length of the metadata's JSON serialization, measured once at validation.
    pub metadata_bytes: usize,
    pub import_adopt_legacy: bool,
}

pub fn dense(values: &[f64], input_dim: usize, what: &str) -> Result<(), ApiError> {
    if values.len() != input_dim {
        return Err(ApiError::bad(format!(
            "{what} must have exactly {input_dim} values (got {})",
            values.len()
        )));
    }
    if !values.iter().all(|v| v.is_finite()) {
        return Err(ApiError::bad(format!("{what} values must be finite")));
    }
    if values.iter().all(|&v| v == 0.0) {
        return Err(ApiError::bad(format!("{what} must not be all zeros")));
    }
    Ok(())
}

pub(crate) fn validate_document_id(id: &str) -> Result<(), ApiError> {
    if id.is_empty()
        || id.len() > MAX_ID_BYTES
        || id.chars().any(char::is_control)
        || id.starts_with("hms:")
    {
        return Err(ApiError::bad(format!(
            "id must be 1..={MAX_ID_BYTES} bytes, without control characters or the reserved \"hms:\" prefix"
        )));
    }
    Ok(())
}

pub fn validate_doc(doc: DocIn, cfg: &Config, server_embeds: bool) -> Result<ValidDoc, ApiError> {
    validate_document_id(&doc.id)?;
    let text = doc.text.unwrap_or_default();
    if text.len() > MAX_TEXT_BYTES {
        return Err(ApiError::bad(format!(
            "text exceeds {MAX_TEXT_BYTES} bytes"
        )));
    }
    let metadata = match doc.metadata {
        None | Some(Value::Null) => json!({}),
        Some(m @ Value::Object(_)) => m,
        Some(_) => return Err(ApiError::bad("metadata must be a JSON object")),
    };
    match (&doc.import_identity, metadata.get("warm_import_identity")) {
        (None, None) if !doc.import_adopt_legacy => {},
        (Some(identity), Some(Value::String(stamp)))
            if valid_import_identity(identity) && identity == stamp => {},
        _ => return Err(ApiError::bad("import_identity must be a lowercase SHA-256 digest matching metadata.warm_import_identity")),
    }
    let metadata_bytes = check_metadata_size(&metadata)?;
    // With an on-device embedder a document may omit its vector; the server embeds its text.
    let embeddings = match doc.vector {
        None if server_embeds && text.split_whitespace().next().is_some() => None,
        vector => {
            let values = vector.unwrap_or_default();
            dense(&values, cfg.input_dim, "vector")?;
            Some(vec![values])
        }
    };
    // The document store indexes text for lexical search and requires at least one
    // word. Queries here are vector-only, so a vector-only document is indexed under a
    // placeholder word that is never stored or returned.
    let has_text = text.split_whitespace().next().is_some();
    let input = DocumentInput {
        id: doc.id,
        text: if has_text { text } else { "_".into() },
        source_uri: None,
        version: None,
        metadata: Some(metadata),
        chunk_words: Some(CHUNK_WORDS),
        overlap_words: Some(0),
        store_text: Some(has_text),
        embeddings,
        title_weight: None,
    };
    match chunk_document(&input) {
        Ok(chunks) if chunks.len() == 1 => Ok(ValidDoc {
            input,
            metadata_bytes,
            import_adopt_legacy: doc.import_adopt_legacy,
        }),
        Ok(_) => Err(ApiError::bad(format!(
            "text must fit one chunk of at most {CHUNK_WORDS} words; split the document and send one vector per part"
        ))),
        Err(e) => Err(ApiError::bad(format!("invalid document: {e}"))),
    }
}

/// The length of `metadata`'s JSON serialization, or an error past `MAX_METADATA_BYTES`.
pub fn check_metadata_size(metadata: &Value) -> Result<usize, ApiError> {
    match serde_json::to_vec(metadata) {
        Ok(bytes) if bytes.len() <= MAX_METADATA_BYTES => Ok(bytes.len()),
        _ => Err(ApiError::bad(format!(
            "metadata exceeds {MAX_METADATA_BYTES} bytes"
        ))),
    }
}

/// Reject a write that would take the tenant past `max_documents_per_tenant`; `fresh` counts
/// the documents it would add and is only evaluated when a quota is set. The caller holds
/// the tenant mutation lease through this check and its commit or rollback.
pub fn enforce_quota(
    state: &AppState,
    core: &CoreGuard,
    fresh: impl FnOnce() -> u64,
) -> Result<(), ApiError> {
    let quota = state.cfg.max_documents_per_tenant;
    if quota == 0 {
        return Ok(());
    }
    if core.document_count() as u64 + core.experience_units() + fresh() > quota {
        state
            .metrics
            .quota_rejections
            .fetch_add(1, Ordering::Relaxed);
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "quota_exceeded",
            format!("tenant document quota of {quota} would be exceeded"),
        )
        .retry_after(60));
    }
    Ok(())
}

pub fn valid_import_identity(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_import_owner(existing: &Value, incoming: &Value, adopt: bool) -> Result<(), ApiError> {
    match (
        existing.get("warm_import_identity"),
        incoming.get("warm_import_identity"),
    ) {
        (None, None) => Ok(()),
        (Some(Value::String(old)), Some(Value::String(new))) if old == new => Ok(()),
        (None, Some(_)) if adopt => {
            let same_source = ["warm_source", "hms_namespace", "warm_source_id"]
                .iter()
                .all(|key| {
                    existing.get(*key).is_some() && existing.get(*key) == incoming.get(*key)
                });
            let old_parts = existing
                .get("warm_import_parts")
                .or_else(|| existing.get("warm_parts"))
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let new_parts = incoming.get("warm_import_parts").and_then(Value::as_u64);
            if same_source
                && existing.get("warm_part") == incoming.get("warm_part")
                && new_parts == Some(old_parts)
            {
                Ok(())
            } else {
                Err(ApiError::conflict(
                    "legacy import identity or split layout does not match",
                ))
            }
        }
        _ => Err(ApiError::conflict(
            "document belongs to a different import identity; refusing replacement",
        )),
    }
}

fn store_docs(state: &AppState, tenant: &str, docs: Vec<ValidDoc>) -> Result<usize, ApiError> {
    let n = docs.len();
    let mut positions = HashMap::with_capacity(n);
    let mut final_docs: Vec<Option<ValidDoc>> = Vec::with_capacity(n);
    for doc in docs {
        if let Some(previous) = positions.insert(doc.input.id.clone(), final_docs.len()) {
            if let Some(old) = &final_docs[previous] {
                check_import_owner(
                    old.input.metadata.as_ref().expect("validated metadata"),
                    doc.input.metadata.as_ref().expect("validated metadata"),
                    doc.import_adopt_legacy,
                )?;
            }
            final_docs[previous] = None;
        }
        final_docs.push(Some(doc));
    }
    let final_docs: Vec<ValidDoc> = final_docs.into_iter().flatten().collect();
    let core = state.core(tenant)?;
    let mutation = core.quota_lease();
    for doc in &final_docs {
        if let Some(existing) = core
            .get_document_info(&doc.input.id)
            .map_err(ApiError::from_core)?
        {
            check_import_owner(
                &existing.metadata,
                doc.input.metadata.as_ref().expect("validated metadata"),
                doc.import_adopt_legacy,
            )?;
        }
    }
    let mut inputs: Vec<DocumentInput> = final_docs.into_iter().map(|d| d.input).collect();
    enforce_quota(state, &core, || {
        inputs.iter().filter(|d| !core.has_document(&d.id)).count() as u64
    })?;
    let _vector_mutation = core.vector_mutation(&mutation);
    // Every document with a vector enters the persisted vector index first, stamped with the
    // version the index records, so a stop between the two commits is detected at the next
    // open; a definitely failed engine commit takes the rows out again.
    let mut staged: Vec<(String, u64, Vec<f32>)> = Vec::new();
    let mut reconcile = false;
    if let Some(vectors) = core.vectors() {
        for input in &mut inputs {
            let Some(values) = input
                .embeddings
                .as_ref()
                .and_then(|embeddings| (embeddings.len() == 1).then(|| &embeddings[0]))
            else {
                continue;
            };
            let token = vectors.next_token();
            let row = vindex::normalize(values).map_err(|e| ApiError::bad(e.to_string()))?;
            input.version = Some(vindex::version_stamp(token));
            staged.push((input.id.clone(), token, row));
        }
        if staged.len() != inputs.len() {
            reconcile = vectors
                .begin_memory_mutation()
                .map_err(ApiError::internal)?;
        }
        if !staged.is_empty() {
            if let Err(error) = vectors.stage(&staged) {
                vectors.invalidate();
                return Err(ApiError::internal(error));
            }
        }
    }
    // Validated at startup (`Config::validate`); parsed per batch so the engine's error text
    // is the one reported should the two ever disagree.
    let options = IngestOptions {
        encode: state
            .cfg
            .ingest_encode
            .parse()
            .map_err(ApiError::internal)?,
        ..Default::default()
    };
    let outcome = core.memorize_documents_with(inputs, &options);
    #[cfg(test)]
    let outcome = outcome.and_then(|value| {
        if conditional_tests::UNCERTAIN_AFTER_COMMIT.replace(false) {
            return Err(writerslogic_warm::IndeterminateMutationError {
                effect: "injected durable write acknowledgement",
                source: anyhow::anyhow!("injected failure after durable commit"),
            }
            .into());
        }
        Ok(value)
    });
    if let Err(error) = outcome {
        if error.is::<writerslogic_warm::CommittedMutationError>()
            || error.is::<writerslogic_warm::IndeterminateMutationError>()
        {
            if let Some(vectors) = core.vectors().filter(|_| !staged.is_empty()) {
                vectors.invalidate();
            }
            core.bump();
            return Err(ApiError::from_core(error));
        }
        if let Some(vectors) = core.vectors().filter(|_| !staged.is_empty()) {
            let ids: Vec<&str> = staged.iter().map(|(id, _, _)| id.as_str()).collect();
            if let Err(undo) = vectors.remove(&ids) {
                vectors.invalidate();
                crate::log_event!(Error, "vector_index_undo_failed", "tenant" => tenant, "detail" => format!("{undo:#}"));
            }
        }
        if reconcile {
            if let Some(vectors) = core.vectors() {
                if let Err(recovery) = vectors.reconcile_memory_mutation(&core) {
                    crate::log_event!(Error, "vector_index_reconcile_failed", "tenant" => tenant, "detail" => format!("{recovery:#}"));
                }
            }
        }
        return Err(ApiError::from_core(error));
    }
    core.bump();
    if reconcile {
        if let Some(vectors) = core.vectors() {
            vectors
                .reconcile_memory_mutation(&core)
                .map_err(ApiError::committed)?;
        }
    }
    state
        .metrics
        .ingest_documents
        .fetch_add(n as u64, Ordering::Relaxed);
    Ok(n)
}

pub fn validate_batch(docs: &[ValidDoc], input_dim: usize) -> Result<(), ApiError> {
    let mut source_bytes = 0usize;
    let mut metadata_bytes = 0usize;
    let mut embedding_values = 0usize;
    for doc in docs {
        source_bytes += doc.input.id.len() + doc.input.text.len();
        metadata_bytes += doc.metadata_bytes;
        embedding_values += doc
            .input
            .embeddings
            .as_ref()
            .map_or(input_dim, |embeddings| {
                embeddings.iter().map(Vec::len).sum()
            });
        if source_bytes > MAX_BATCH_SOURCE_BYTES
            || metadata_bytes > MAX_BATCH_METADATA_BYTES
            || embedding_values > MAX_BATCH_EMBEDDING_VALUES
        {
            return Err(ApiError::bad(
                "batch exceeds 8 MiB ids/text, 8 MiB metadata or 1048576 embedding values",
            ));
        }
    }
    Ok(())
}

pub async fn add_batch(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    json_write(state, req, Scope::Write, |state, tenant, bytes| {
        let docs: Vec<DocIn> = parse(&bytes)?;
        if docs.is_empty() || docs.len() > state.cfg.max_batch {
            return Err(ApiError::bad(format!(
                "batch must contain 1..={} documents",
                state.cfg.max_batch
            )));
        }
        let valid = docs
            .into_iter()
            .map(|d| validate_doc(d, &state.cfg, state.server_embeds()))
            .collect::<Result<Vec<_>, _>>()?;
        validate_batch(&valid, state.cfg.input_dim)?;
        let n = store_docs(state, tenant, valid)?;
        Ok((StatusCode::OK, body(&Added { added: n })))
    })
    .await
}

pub async fn add_one(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    json_write(state, req, Scope::Write, |state, tenant, bytes| {
        let doc: DocIn = parse(&bytes)?;
        let valid = validate_doc(doc, &state.cfg, state.server_embeds())?;
        let n = store_docs(state, tenant, vec![valid])?;
        Ok((StatusCode::OK, body(&Added { added: n })))
    })
    .await
}

pub fn is_ndjson(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .is_some_and(|t| {
            matches!(
                t.as_str(),
                "application/x-ndjson" | "application/ndjson" | "application/jsonl"
            )
        })
}

const MAX_REPORTED_LINE_ERRORS: usize = 100;

struct StreamTally {
    added: u64,
    rejected: u64,
    errors: Vec<LineError>,
}

impl StreamTally {
    fn reject(&mut self, line: u64, message: String) {
        self.rejected += 1;
        if self.errors.len() < MAX_REPORTED_LINE_ERRORS {
            self.errors.push(LineError { line, message });
        }
    }
}

type Committed = (usize, Vec<(u64, String)>);

impl StreamTally {
    fn apply(&mut self, (added, rejected): Committed) {
        self.added += added as u64;
        for (line, message) in rejected {
            self.reject(line, message);
        }
    }
}

/// Each group is committed on a blocking thread, one at a time, under the stream's single permit.
async fn commit_group(
    state: &Arc<AppState>,
    tenant: &str,
    permit: &Arc<tokio::sync::OwnedSemaphorePermit>,
    lines: Vec<(u64, Vec<u8>)>,
) -> Result<Committed, ApiError> {
    let (state, tenant, permit) = (state.clone(), tenant.to_string(), permit.clone());
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        commit_lines(&state, &tenant, lines)
    })
    .await
    .map_err(ApiError::internal)?
}

/// Parse, validate and commit one group of NDJSON lines as one transaction.
fn commit_lines(
    state: &AppState,
    tenant: &str,
    lines: Vec<(u64, Vec<u8>)>,
) -> Result<Committed, ApiError> {
    let mut valid = Vec::with_capacity(lines.len());
    let mut rejected = Vec::new();
    for (number, bytes) in lines {
        let outcome =
            parse::<DocIn>(&bytes).and_then(|d| validate_doc(d, &state.cfg, state.server_embeds()));
        match outcome {
            Ok(doc) => valid.push(doc),
            Err(e) => rejected.push((number, e.message)),
        }
    }
    validate_batch(&valid, state.cfg.input_dim)?;
    let added = if valid.is_empty() {
        0
    } else {
        store_docs(state, tenant, valid)?
    };
    Ok((added, rejected))
}

/// `POST /api/v1/documents/stream`: newline-delimited documents, committed every
/// `--stream-batch` lines. Valid lines are kept even when others are rejected; the response
/// reports counts and the first rejected lines. Not atomic across batches.
pub async fn ingest_stream(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Write)?;
    if !is_ndjson(req.headers()) {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Content-Type must be application/x-ndjson",
        ));
    }
    let permit = acquire(&state).await?;
    let mut stream_body = req.into_body();
    let idle = Duration::from_secs(state.cfg.body_timeout_seconds);
    let (max_line, max_total) = (state.cfg.max_stream_line_bytes, state.cfg.max_stream_bytes);
    let mut tally = StreamTally {
        added: 0,
        rejected: 0,
        errors: Vec::new(),
    };
    let mut pending: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut buffer: Vec<u8> = Vec::new();
    // Leading bytes of `buffer` already searched for a newline: a long line split across many
    // frames is scanned once, not once per frame.
    let mut scanned = 0usize;
    let (mut total, mut line_no) = (0u64, 0u64);
    let mut ended = false;
    let permit = Arc::new(permit);
    while !ended {
        let frame = tokio::time::timeout(idle, stream_body.frame())
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "request_timeout",
                    "request body timed out",
                )
            })?;
        match frame {
            None => ended = true,
            Some(Err(_)) => return Err(ApiError::invalid_body()),
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                total += data.len() as u64;
                if total > max_total {
                    return Err(too_large(format!("stream exceeds {max_total} bytes")));
                }
                buffer.extend_from_slice(&data);
            }
        }
        let mut start = 0;
        while let Some(offset) = buffer[scanned..].iter().position(|b| *b == b'\n') {
            let end = scanned + offset;
            line_no += 1;
            if end - start > max_line {
                return Err(too_large(format!(
                    "line {line_no} exceeds {max_line} bytes"
                )));
            }
            let line = buffer[start..end].trim_ascii();
            if !line.is_empty() {
                pending.push((line_no, line.to_vec()));
                if pending.len() == state.cfg.stream_batch {
                    tally.apply(
                        commit_group(&state, &tenant, &permit, std::mem::take(&mut pending))
                            .await?,
                    );
                }
            }
            start = end + 1;
            scanned = start;
        }
        buffer.drain(..start);
        scanned = buffer.len();
        if buffer.len() > max_line {
            return Err(too_large(format!(
                "line {} exceeds {max_line} bytes",
                line_no + 1
            )));
        }
    }
    let last = buffer.trim_ascii();
    if !last.is_empty() {
        line_no += 1;
        pending.push((line_no, last.to_vec()));
    }
    if !pending.is_empty() {
        tally.apply(commit_group(&state, &tenant, &permit, pending).await?);
    }
    Ok(json_response(
        StatusCode::OK,
        &body(&StreamResult {
            added: tally.added,
            rejected: tally.rejected,
            errors_truncated: tally.rejected as usize > tally.errors.len(),
            errors: tally.errors,
        }),
    ))
}

fn too_large(message: String) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
}

#[derive(Deserialize)]
pub struct DeleteParams {
    #[serde(default = "default_true")]
    purge: bool,
    #[serde(default)]
    synchronous: bool,
    #[serde(default)]
    import_identity: Option<String>,
}

fn default_true() -> bool {
    true
}

pub async fn delete_doc(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    params: Result<Query<DeleteParams>, QueryRejection>,
    req: Request,
) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Write)?;
    // The delete is recorded as a pending purge before it commits; the scrubbing compaction
    // that erases the text runs later (the next compaction, the 64th waiting purge, or the next
    // open) unless `?synchronous=true` asks for it before the response. `?purge=false` opts out:
    // the text segment is scrubbed but the deleted frame stays in the journal until a later
    // compaction. Neither touches the vector log (`vindex.rs`), which only gets a delete frame.
    let Query(DeleteParams {
        purge,
        synchronous,
        import_identity: identity,
    }) = params.map_err(|e| ApiError::bad(format!("invalid query string: {e}")))?;
    if identity
        .as_deref()
        .is_some_and(|identity| !valid_import_identity(identity))
    {
        return Err(ApiError::bad(
            "import_identity must be one lowercase SHA-256 digest",
        ));
    }
    validate_document_id(&id)?;
    let permit = acquire(&state).await?;
    blocking(permit, move || {
        let core = state.core(&tenant)?;
        let mutation = core.quota_lease();
        if let Some(record) = core.get_document_info(&id).map_err(ApiError::from_core)? {
            match (
                record
                    .metadata
                    .get("warm_import_identity")
                    .and_then(Value::as_str),
                identity.as_deref(),
            ) {
                (None, None) => {}
                (Some(old), Some(expected)) if old == expected => {}
                _ => {
                    return Err(ApiError::conflict(
                        "document import identity does not match deletion condition",
                    ))
                }
            }
        }
        let _vector_mutation = core.vector_mutation(&mutation);
        let was_valid = core
            .vectors()
            .map(|vectors| vectors.begin_memory_mutation())
            .transpose()
            .map_err(ApiError::internal)?;
        let erasure = match state.idem.erase(&tenant, None) {
            Ok(erasure) => erasure,
            Err(error) => {
                if was_valid == Some(true) {
                    core.vectors()
                        .expect("vector index remains open")
                        .finish_unchanged_memory_mutation();
                }
                return Err(error);
            }
        };
        let before = core.revision();
        let result = (|| {
            let ticket = if purge {
                Some(core.mark_purge_pending().map_err(ApiError::from_core)?)
            } else {
                None
            };
            if core.delete_document(&id).map_err(ApiError::from_core)? {
                if let Some(vectors) = core.vectors() {
                    if let Err(error) = vectors.remove(&[id.as_str()]) {
                        vectors.invalidate();
                        return Err(ApiError::committed(error));
                    }
                }
                if let Some(ticket) = ticket {
                    if synchronous {
                        core.finish_purge(ticket).map_err(ApiError::committed)?;
                    } else {
                        core.defer_purge(ticket).map_err(ApiError::committed)?;
                    }
                }
                Ok(())
            } else {
                Err(ApiError::not_found("document not found"))
            }
        })();
        if result.is_ok() || core.revision() != before {
            core.bump();
        }
        if was_valid == Some(true)
            && (result.is_ok()
                || (core.revision() == before
                    && result
                        .as_ref()
                        .err()
                        .is_some_and(|error| error.code == "not_found")))
        {
            core.vectors()
                .expect("vector index remains open")
                .finish_unchanged_memory_mutation();
        }
        if let Some(erasure) = erasure {
            erasure.finish()?;
        }
        result
    })
    .await?;
    Ok(json_response(
        StatusCode::OK,
        &body(&Deleted { deleted: true }),
    ))
}

/// A lexical text query over the tenant's documents (memory facts included).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchIn {
    /// 1..=8192 bytes with at least one word.
    pub query: String,
    /// 1..=`--max-top-k`, default 10.
    #[serde(default)]
    pub top_k: Option<i64>,
    /// Extra fields per hit: any of `"text"` and `"metadata"`. Default: ids and scores only.
    #[serde(default)]
    pub include: Vec<String>,
    /// BM25 `k1` (finite, at least 0); the engine default when omitted.
    #[serde(default)]
    pub bm25_k1: Option<f64>,
    /// BM25 `b` in [0, 1]; the engine default when omitted.
    #[serde(default)]
    pub bm25_b: Option<f64>,
}

/// Most chunks one text search asks the engine for (its `k` limit).
const MAX_SEARCH_CHUNKS: u32 = 1000;

/// Text ranking (BM25; the model stages when configured) of the tenant's documents by `query`: ids and scores, best first, one hit per
/// document. The response is serialized from the engine's results without an intermediate
/// JSON tree, and stored text or metadata is copied into it only when requested.
pub async fn search(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let t = Instant::now();
    let permit = acquire(&state).await?;
    let t = state.metrics.stage(0, t);
    let bytes = read_body(&state, req.into_body()).await?;
    let t = state.metrics.stage(1, t);
    let out = blocking(permit, move || {
        let q: SearchIn = parse(&bytes)?;
        if q.query.len() > 8192 || q.query.split_whitespace().next().is_none() {
            return Err(ApiError::bad("query requires 1..=8192 bytes with a word"));
        }
        let top_k = q.top_k.unwrap_or(10);
        if top_k < 1 || top_k > i64::from(state.cfg.max_top_k) {
            return Err(ApiError::bad(format!(
                "top_k must be 1..={}",
                state.cfg.max_top_k
            )));
        }
        if q.bm25_k1.is_some_and(|k1| !k1.is_finite() || k1 < 0.0) {
            return Err(ApiError::bad("bm25_k1 must be finite and at least 0"));
        }
        if q.bm25_b.is_some_and(|b| !(0.0..=1.0).contains(&b)) {
            return Err(ApiError::bad("bm25_b must be in [0, 1]"));
        }
        let (mut text, mut metadata) = (false, false);
        for field in &q.include {
            match field.as_str() {
                "text" => text = true,
                "metadata" => metadata = true,
                _ => return Err(ApiError::bad("include accepts \"text\" and \"metadata\"")),
            }
        }
        // The engine ranks chunks and a document longer than one chunk can rank several, of
        // which its best one stands. Ask for as many chunks as documents (more once a search
        // has found documents of several chunks) and widen the request until `top_k` distinct
        // documents are found or the ranking is exhausted.
        let core = state.core(&tenant)?;
        let t = state.metrics.stage(2, t);
        let factor = state.search_chunk_factor.load(Ordering::Relaxed);
        let mut chunks = (top_k as u32).saturating_mul(factor).min(MAX_SEARCH_CHUNKS);
        let mut results = loop {
            let options = SearchOptions {
                k: Some(chunks),
                candidate_limit: Some(chunks),
                lexical_weight: Some(1.0),
                semantic_weight: Some(0.0),
                bm25_k1: q.bm25_k1,
                bm25_b: q.bm25_b,
                ..SearchOptions::default()
            };
            let mut results = core
                .search_documents(&q.query, &options)
                .map_err(ApiError::internal)?;
            let exhausted = results.len() < chunks as usize || chunks == MAX_SEARCH_CHUNKS;
            let mut seen = std::collections::HashSet::with_capacity(results.len());
            results.retain(|hit| seen.insert(hit.document_id.clone()));
            if exhausted || results.len() >= top_k as usize {
                break results;
            }
            // Documents of several chunks rank several times: ask for more from now on.
            state.search_chunk_factor.store(4, Ordering::Relaxed);
            chunks = chunks.saturating_mul(4).min(MAX_SEARCH_CHUNKS);
        };
        drop(core);
        let t = state.metrics.stage(3, t);
        results.truncate(top_k as usize);
        let hits: Vec<SearchHit> = results
            .into_iter()
            .map(|hit| SearchHit {
                id: hit.document_id,
                score: hit.score,
                text: text.then(|| hit.text.unwrap_or_default()),
                metadata: metadata.then_some(hit.metadata),
            })
            .collect();
        let out = serde_json::to_vec(&SearchHits { hits }).map_err(ApiError::internal);
        state.metrics.stage(4, t);
        state.metrics.stage_requests.fetch_add(1, Ordering::Relaxed);
        out
    })
    .await?;
    Ok(json_bytes_response(StatusCode::OK, out))
}

#[derive(Deserialize, JsonSchema)]
pub struct QueryIn {
    /// Intersect metadata filtering with 1..=1000 explicit document IDs; uses exact scoring.
    #[serde(default)]
    pub document_ids: Option<Vec<String>>,
    /// Query embedding: exactly `--input-dim` finite numbers.
    #[serde(default)]
    pub query_vector: Option<Vec<f64>>,
    /// Text query; requires the on-device model stages (`local-models`).
    #[serde(default)]
    pub query: Option<String>,
    /// Date relative times in `query` resolve against (query rewriting).
    #[serde(default)]
    #[cfg_attr(not(feature = "local-models"), allow(dead_code))]
    pub today: Option<String>,
    /// 1..=`--max-top-k`, default 3.
    #[serde(default)]
    pub top_k: Option<i64>,
    /// Keep documents whose metadata contains every key with an equal JSON value.
    #[serde(default)]
    pub filter: Option<Value>,
    /// Route of an unfiltered vector query: `auto` (the graph index when built, else the
    /// exact scan), `exact` or `graph` (409 `index_unavailable` until maintenance built one).
    /// Default: the server's `--query-index`.
    #[serde(default)]
    pub index: Option<String>,
    /// Beam width of a graph-index query, 1..=4096 (recall knob). Default: `--query-ef`.
    #[serde(default)]
    pub ef: Option<u32>,
}

fn query_options(
    cfg: &Config,
    index: Option<&str>,
    ef: Option<u32>,
) -> Result<VectorQueryOptions, ApiError> {
    let mode = match index {
        None => VectorIndexMode::parse(&cfg.query_index).unwrap_or_default(),
        Some(name) => VectorIndexMode::parse(name)
            .ok_or_else(|| ApiError::bad("index must be \"auto\", \"exact\" or \"graph\""))?,
    };
    let ef = ef.unwrap_or(cfg.query_ef);
    if !(1..=MAX_EF as u32).contains(&ef) {
        return Err(ApiError::bad(format!("ef must be 1..={MAX_EF}")));
    }
    Ok(VectorQueryOptions {
        mode,
        ef: ef as usize,
        min_score: -1.0,
        ..VectorQueryOptions::default()
    })
}

pub async fn query(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let permit = acquire(&state).await?;
    let bytes = read_body(&state, req.into_body()).await?;
    let matches = blocking(permit, move || {
        let q: QueryIn = parse(&bytes)?;
        let top_k = q.top_k.unwrap_or(3);
        if top_k < 1 || top_k > i64::from(state.cfg.max_top_k) {
            return Err(ApiError::bad(format!(
                "top_k must be 1..={}",
                state.cfg.max_top_k
            )));
        }
        let filter = match q.filter {
            None | Some(Value::Null) => None,
            Some(Value::Object(m)) if m.is_empty() => None,
            Some(Value::Object(m)) => Some(m),
            Some(_) => return Err(ApiError::bad("filter must be a JSON object")),
        };
        if let Some(m) = &filter {
            writerslogic_warm::core::documents::validate_filter(Some(&Value::Object(m.clone())))
                .map_err(|e| ApiError::bad(e.to_string()))?;
        }
        let document_ids = q.document_ids;
        if let Some(ids) = &document_ids {
            let mut seen = std::collections::HashSet::new();
            if ids.is_empty()
                || ids.len() > 1000
                || ids
                    .iter()
                    .any(|id| validate_document_id(id).is_err() || !seen.insert(id))
            {
                return Err(ApiError::bad(
                    "document_ids requires 1..=1000 unique valid document IDs",
                ));
            }
        }
        let core = state.core(&tenant)?;
        let options = query_options(&state.cfg, q.index.as_deref(), q.ef)?;
        let hits = match (q.query_vector, q.query) {
            (Some(v), None) => {
                dense(&v, state.cfg.input_dim, "query_vector")?;
                vector_search(&core, v, top_k as u32, filter, document_ids, &options)?
            }
            #[cfg(feature = "local-models")]
            (v, Some(text)) if state.stages.is_some() => {
                if text.trim().is_empty() || text.len() > 8192 {
                    return Err(ApiError::bad("query requires 1..=8192 bytes"));
                }
                if let Some(v) = &v {
                    dense(v, state.cfg.input_dim, "query_vector")?;
                }
                let options = SearchOptions {
                    k: Some(top_k as u32),
                    candidate_limit: Some((top_k as u32).max(100)),
                    filter: filter.map(Value::Object),
                    document_ids,
                    embedding: v,
                    ..SearchOptions::default()
                };
                let stages = state.stages.as_ref().expect("guarded");
                to_matches(
                    core.search_documents_with_models(
                        &text,
                        q.today.as_deref().unwrap_or(""),
                        &options,
                        stages,
                    )
                    .map_err(ApiError::internal)?,
                )
            }
            (_, Some(_)) => {
                return Err(ApiError::bad(
                    "text queries need the server's on-device model stages; send query_vector",
                ))
            }
            (None, None) => return Err(ApiError::bad("query_vector is required")),
        };
        Ok(hits)
    })
    .await?;
    Ok(json_response(StatusCode::OK, &body(&Matches { matches })))
}

/// Query-string parameters of `POST /api/v1/query/vector`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorParams {
    /// 1..=`--max-top-k`, default 10.
    pub top_k: Option<i64>,
    /// Beam width of the graph query, 1..=4096. Default: `--query-ef`.
    pub ef: Option<u32>,
    /// `auto`, `exact` or `graph`; see `query`.
    pub index: Option<String>,
    /// Keep documents whose id is an integer at least this large.
    pub id_gte: Option<i64>,
    /// Keep documents whose id is an integer smaller than this.
    pub id_lt: Option<i64>,
}

/// `POST /api/v1/query/vector`: the nearest documents to a query vector sent as the raw body,
/// `--input-dim` little-endian `f32` values and nothing else. The reply carries ids and cosine
/// scores only, serialized straight from the index's hits. The length is checked against the
/// header before the body is read.
pub async fn query_vector(
    State(state): State<Arc<AppState>>,
    params: Result<Query<VectorParams>, QueryRejection>,
    req: Request,
) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let Query(params) = params.map_err(|e| ApiError::bad(format!("invalid query string: {e}")))?;
    let want = state.cfg.input_dim * 4;
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len != want as u64) {
        return Err(ApiError::bad(format!(
            "the body must be exactly {want} bytes: {} little-endian f32 values",
            state.cfg.input_dim
        )));
    }
    let t = Instant::now();
    let permit = acquire(&state).await?;
    let t = state.metrics.stage(0, t);
    let bytes = read_body_max(&state, req.into_body(), want).await?;
    let t = state.metrics.stage(1, t);
    let out = blocking(permit, move || {
        if bytes.len() != want {
            return Err(ApiError::bad(format!(
                "the body must be exactly {want} bytes: {} little-endian f32 values",
                state.cfg.input_dim
            )));
        }
        let values: Vec<f64> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f64::from(f32::from_le_bytes(*b)))
            .collect();
        drop(bytes);
        dense(&values, state.cfg.input_dim, "query vector")?;
        let top_k = params.top_k.unwrap_or(10);
        if top_k < 1 || top_k > i64::from(state.cfg.max_top_k) {
            return Err(ApiError::bad(format!(
                "top_k must be 1..={}",
                state.cfg.max_top_k
            )));
        }
        let range = match (params.id_gte, params.id_lt) {
            (None, None) => None,
            (low, high) => Some((low.unwrap_or(i64::MIN), high.unwrap_or(i64::MAX))),
        };
        let options = query_options(&state.cfg, params.index.as_deref(), params.ef)?;
        let core = state.core(&tenant)?;
        let epoch = core.vector_epoch();
        let mut retry_exact = epoch & 1 != 0;
        let t = state.metrics.stage(2, t);
        if options.mode != VectorIndexMode::Exact {
            if let Some(vectors) = core
                .vectors()
                .filter(|vectors| !retry_exact && vectors.covers(&core))
            {
                let query = vindex::normalize(&values).map_err(|e| ApiError::bad(e.to_string()))?;
                let hits = vectors
                    .search_range(&query, top_k as usize, options.ef, range)
                    .map_err(ApiError::internal)?;
                let t = state.metrics.stage(3, t);
                // A hit deleted since the capture must not reach the reply; the check is a
                // table lookup, not a read of the stored document.
                let matches: Vec<IdMatch> = hits
                    .into_iter()
                    .filter(|(id, _)| core.has_document(id))
                    .map(|(id, score)| IdMatch {
                        id: id.to_string(),
                        score: f64::from(score),
                    })
                    .collect();
                if core.vector_epoch() == epoch {
                    let out =
                        serde_json::to_vec(&IdMatches { matches }).map_err(ApiError::internal);
                    state.metrics.stage(4, t);
                    state.metrics.stage_requests.fetch_add(1, Ordering::Relaxed);
                    return out;
                }
                retry_exact = true;
            }
        }
        if range.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "index_unavailable",
                "id range filters need the vector graph; run /api/v1/index/maintain first",
            ));
        }
        let mut fallback = options.clone();
        if retry_exact {
            fallback.mode = VectorIndexMode::Exact;
        }
        let hits = core
            .search_vectors(&values, top_k as usize, &fallback)
            .map_err(|e| {
                if e.downcast_ref::<GraphUnavailable>().is_some() {
                    ApiError::new(StatusCode::CONFLICT, "index_unavailable", e.to_string())
                } else {
                    ApiError::internal(e)
                }
            })?;
        let matches = hits
            .into_iter()
            .map(|hit| IdMatch {
                id: hit.document_id,
                score: hit.score,
            })
            .collect();
        serde_json::to_vec(&IdMatches { matches }).map_err(ApiError::internal)
    })
    .await?;
    Ok(json_bytes_response(StatusCode::OK, out))
}

fn to_matches(hits: Vec<writerslogic_warm::DocumentResult>) -> Vec<Match> {
    hits.into_iter()
        .map(|hit| Match {
            id: hit.document_id,
            text: hit.text.unwrap_or_default(),
            metadata: hit.metadata,
            score: hit.score,
        })
        .collect()
}

/// An unfiltered `auto` or `graph` query is answered from the persisted vector index while
/// it covers the store (hits are read back from the engine, so a document deleted meanwhile
/// drops out); otherwise, and for `exact`, it goes to the engine's vector dispatch. A
/// filtered query takes the generic path, the only one that applies metadata filters.
fn vector_search(
    core: &CoreGuard,
    query_vector: Vec<f64>,
    top_k: u32,
    filter: Option<serde_json::Map<String, Value>>,
    document_ids: Option<Vec<String>>,
    route: &VectorQueryOptions,
) -> Result<Vec<Match>, ApiError> {
    if filter.is_none() && document_ids.is_none() {
        let epoch = core.vector_epoch();
        let mut retry_exact = epoch & 1 != 0;
        if route.mode != VectorIndexMode::Exact {
            if let Some(vectors) = core
                .vectors()
                .filter(|vectors| !retry_exact && vectors.covers(core))
            {
                let query =
                    vindex::normalize(&query_vector).map_err(|e| ApiError::bad(e.to_string()))?;
                let hits = vectors
                    .search(&query, top_k as usize, route.ef)
                    .map_err(ApiError::internal)?;
                let mut matches = Vec::with_capacity(hits.len());
                for (id, score) in hits {
                    if let Some(record) = core.get_document(&id).map_err(ApiError::from_core)? {
                        matches.push(Match {
                            id: record.id,
                            text: record.text.unwrap_or_default(),
                            metadata: record.metadata,
                            score: f64::from(score),
                        });
                    }
                }
                #[cfg(test)]
                conditional_tests::after_graph_search();
                if core.vector_epoch() == epoch {
                    return Ok(matches);
                }
                retry_exact = true;
            }
        }
        let mut fallback = route.clone();
        if retry_exact {
            fallback.mode = VectorIndexMode::Exact;
        }
        return core
            .search_vectors(&query_vector, top_k as usize, &fallback)
            .map(to_matches)
            .map_err(|e| {
                if e.downcast_ref::<GraphUnavailable>().is_some() {
                    ApiError::new(StatusCode::CONFLICT, "index_unavailable", e.to_string())
                } else {
                    ApiError::internal(e)
                }
            });
    };
    if route.mode == VectorIndexMode::Graph && document_ids.is_none() {
        return Err(ApiError::bad(
            "index \"graph\" does not apply to filtered queries; omit index or send \"exact\"",
        ));
    }
    let options = SearchOptions {
        k: Some(top_k),
        candidate_limit: Some(top_k.max(100)),
        filter: filter.map(Value::Object),
        document_ids,
        embedding: Some(query_vector),
        lexical_weight: Some(0.0),
        semantic_weight: Some(1.0),
        min_semantic_score: Some(-1.0),
        ..SearchOptions::default()
    };
    let hits = core
        .search_documents("", &options)
        .map_err(ApiError::internal)?;
    // The response score of a vector query is the cosine similarity.
    Ok(hits
        .into_iter()
        .map(|hit| Match {
            id: hit.document_id,
            text: hit.text.unwrap_or_default(),
            metadata: hit.metadata,
            score: hit.semantic_score.unwrap_or(0.0),
        })
        .collect())
}

/// The vector index the stats and maintenance responses describe: the persisted graph while
/// it covers the store, the engine's snapshot otherwise.
pub fn vector_index_body(core: &CoreGuard) -> VectorIndexBody {
    match core.vectors() {
        Some(vectors) if vectors.covers(core) => {
            let status = vectors.status();
            VectorIndexBody {
                rows: status.rows,
                graph: status.graph,
                current: status.mutations == 0,
                stale_mutations: status.mutations as u64,
                rebuild_recommended: status.mutations >= vindex::REBUILD_AFTER_MUTATIONS,
            }
        }
        _ => VectorIndexBody::from(core.vector_index_status()),
    }
}

/// Embedded chunks the engine's bounding-box document index accepts (`documents::dense::MAX_ROWS`).
const DENSE_INDEX_MAX_ROWS: usize = 250_000;

pub async fn maintain_index(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Write)?;
    let permit = acquire(&state).await?;
    let bytes = read_body(&state, req.into_body()).await?;
    let trained = blocking(permit, move || {
        if !bytes.is_empty() && parse::<Value>(&bytes)? != json!({}) {
            return Err(ApiError::bad(
                "index maintenance accepts an empty body or {}",
            ));
        }
        let core = state.core(&tenant)?;
        // The vector indexes (graph above --graph-min-rows) first, so the bounding-box index
        // below sees the engine's snapshot current and does not build it a second time.
        core.maintain_vector_indexes(state.cfg.graph_min_rows, true)
            .map_err(ApiError::internal)?;
        // The bounding-box index serves filtered and hybrid queries and holds at most
        // `DENSE_INDEX_MAX_ROWS` embedded chunks; a larger store keeps the exact scan and the
        // persisted graph, which answer every vector query.
        if core.vector_index_status().rows <= DENSE_INDEX_MAX_ROWS {
            core.train_document_index().map_err(ApiError::internal)?;
        }
        Ok((core.document_index_trained(), vector_index_body(&core)))
    })
    .await?;
    let (trained, vector_index) = trained;
    Ok(json_response(
        StatusCode::OK,
        &body(&Maintained {
            document_index_trained: trained,
            vector_index,
        }),
    ))
}

#[derive(Deserialize, JsonSchema)]
pub struct ListParams {
    /// Page size, 1..=1000 (default 100).
    #[serde(default)]
    pub limit: Option<usize>,
    /// The `next_cursor` of the previous page; ids are listed in ascending byte order.
    #[serde(default)]
    pub after: Option<String>,
}

fn etag(state: &AppState, representation: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "W/\"{:x}-{}\"",
        state.epoch,
        crate::auth::hex(&Sha256::digest(representation))
    )
}

fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    let values = headers.get_all(header::IF_NONE_MATCH);
    if values.iter().count() == 1
        && values
            .iter()
            .next()
            .is_some_and(|value| value.as_bytes().trim_ascii() == b"*")
    {
        return true;
    }
    let expected = etag.strip_prefix("W/").unwrap_or(etag).as_bytes();
    let mut matched = false;
    for value in values.iter() {
        let mut remaining = value.as_bytes();
        loop {
            remaining = remaining.trim_ascii_start();
            if remaining.is_empty() {
                break;
            }
            if remaining[0] == b',' {
                remaining = &remaining[1..];
                continue;
            }
            remaining = remaining.strip_prefix(b"W/").unwrap_or(remaining);
            if remaining.first() != Some(&b'"') {
                return false;
            }
            let Some(end) = remaining[1..].iter().position(|byte| *byte == b'"') else {
                return false;
            };
            let end = end + 1;
            if remaining[1..end]
                .iter()
                .any(|byte| !matches!(byte, 0x21 | 0x23..=0x7e | 0x80..=0xff))
            {
                return false;
            }
            matched |= &remaining[..=end] == expected;
            remaining = remaining[end + 1..].trim_ascii_start();
            if remaining.is_empty() {
                break;
            }
            if remaining[0] != b',' {
                return false;
            }
            remaining = &remaining[1..];
        }
    }
    matched
}

fn with_etag(mut response: Response, etag: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// Tag the actual representation, since a write can become visible before its generation bump.
async fn cached_read(
    state: Arc<AppState>,
    tenant: String,
    headers: HeaderMap,
    render: impl FnOnce(&CoreGuard) -> Result<Value, ApiError> + Send + 'static,
) -> ApiResult {
    let permit = acquire(&state).await?;
    let (page, tag) = blocking(permit, move || {
        let representation = {
            let core = state.core(&tenant)?;
            render(&core)?.to_string().into_bytes()
        };
        let tag = etag(&state, &representation);
        if not_modified(&headers, &tag) {
            return Ok((None, tag));
        }
        Ok((Some(representation), tag))
    })
    .await?;
    let response = match page {
        Some(page) => json_bytes_response(StatusCode::OK, page),
        None => StatusCode::NOT_MODIFIED.into_response(),
    };
    Ok(with_etag(response, &tag))
}

pub async fn read_document_chunk(
    State(state): State<Arc<AppState>>,
    path: Result<UrlPath<(String, usize)>, PathRejection>,
    req: Request,
) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let UrlPath((id, index)) =
        path.map_err(|_| ApiError::bad("invalid document id or chunk index"))?;
    validate_document_id(&id)?;
    let headers = req.headers().clone();
    cached_read(state, tenant, headers, move |core| {
        let chunk = core
            .read_document_chunk(&id, index)
            .map_err(ApiError::from_core)?
            .ok_or_else(|| ApiError::not_found("document or chunk not found"))?;
        Ok(body(&chunk))
    })
    .await
}

/// `GET /api/v1/documents`: ids and metadata, paginated by id cursor, with the total count.
pub async fn list_documents(
    State(state): State<Arc<AppState>>,
    params: Result<Query<ListParams>, QueryRejection>,
    req: Request,
) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let Query(params) = params.map_err(|e| ApiError::bad(format!("invalid query string: {e}")))?;
    let limit = params.limit.unwrap_or(100);
    if !(1..=1000).contains(&limit) {
        return Err(ApiError::bad("limit must be 1..=1000"));
    }
    let headers = req.headers().clone();
    cached_read(state, tenant, headers, move |core| {
        let from = params.after.as_deref().map(|after| format!("{after}\0"));
        let mut page = core
            .list_document_info(from.as_deref(), limit + 1)
            .map_err(ApiError::from_core)?;
        let more = page.len() > limit;
        page.truncate(limit);
        let next = more
            .then(|| page.last().map(|record| record.id.clone()))
            .flatten();
        let documents = page
            .into_iter()
            .map(|record| ListedDocument {
                id: record.id,
                metadata: record.metadata,
            })
            .collect();
        Ok(body(&DocumentPage {
            documents,
            next_cursor: next,
            count: core.document_count(),
        }))
    })
    .await
}

/// `GET /api/v1/stats`: document and vector counts and storage use for the tenant.
pub async fn stats(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let headers = req.headers().clone();
    let name = tenant.clone();
    let data_dir = state.cfg.data_dir.clone();
    cached_read(state, tenant, headers, move |core| {
        let health = core.storage_health();
        // Inside the data directory counts too: a copy of it then opens the tenant.
        let key_beside_data = core
            .key_beside_data()
            .map(|beside| beside || core.master_key_within(&data_dir) == Some(true));
        Ok(body(&Stats {
            tenant: name,
            documents: core.document_count(),
            vectors: core.document_embedding_count(),
            document_index_trained: core.document_index_trained(),
            vector_index: vector_index_body(core),
            used_bytes: health.used_bytes,
            capacity_bytes: health.capacity_bytes,
            key_beside_data,
        }))
    })
    .await
}

#[cfg(test)]
mod conditional_tests {
    use super::*;

    thread_local! {
        pub(super) static UNCERTAIN_AFTER_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static AFTER_GRAPH_SEARCH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn after_graph_search() {
        let callback = AFTER_GRAPH_SEARCH.with(|hook| hook.borrow_mut().take());
        if let Some(callback) = callback {
            callback();
        }
    }

    #[test]
    fn graph_query_ignores_staged_replacement_until_commit() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::tests::state_with(directory.path(), 2, &[]);
        let docs = (0..128)
            .map(|i| {
                validate_doc(
                    serde_json::from_value(
                        json!({"id": format!("d{i}"), "text": "word", "vector": [1.0, 0.0]}),
                    )
                    .unwrap(),
                    &state.cfg,
                    false,
                )
                .unwrap()
            })
            .collect();
        store_docs(&state, "default", docs).unwrap();
        let core = state.core("default").unwrap();
        core.maintain_vector_indexes(128, true).unwrap();
        let vectors = core.vectors().unwrap();
        assert!(vectors.covers(&core));
        let lease = core.quota_lease();
        let mutation = core.vector_mutation(&lease);
        vectors
            .stage(&[("d0".into(), vectors.next_token(), vec![0.0, 1.0])])
            .unwrap();
        let route = VectorQueryOptions {
            mode: VectorIndexMode::Graph,
            ..Default::default()
        };
        let hits = vector_search(&core, vec![0.0, 1.0], 128, None, None, &route).unwrap();
        assert_eq!(hits.len(), 128);
        assert!(hits.iter().all(|hit| hit.score.abs() < 1e-6));
        vectors.remove(&["d0"]).unwrap();
        drop(mutation);
    }

    #[test]
    fn graph_query_retries_when_replacement_commits_during_search() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::tests::state_with(directory.path(), 2, &[]);
        let docs = (0..128)
            .map(|i| {
                validate_doc(
                    serde_json::from_value(
                        json!({"id": format!("d{i}"), "text": "word", "vector": [1.0, 0.0]}),
                    )
                    .unwrap(),
                    &state.cfg,
                    false,
                )
                .unwrap()
            })
            .collect();
        store_docs(&state, "default", docs).unwrap();
        let core = state.core("default").unwrap();
        core.maintain_vector_indexes(128, true).unwrap();
        let writer = state.clone();
        AFTER_GRAPH_SEARCH.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let doc = validate_doc(
                    serde_json::from_value(json!({"id":"d0", "text":"new", "vector":[0.0, 1.0]}))
                        .unwrap(),
                    &writer.cfg,
                    false,
                )
                .unwrap();
                store_docs(&writer, "default", vec![doc]).unwrap();
            }))
        });
        let route = VectorQueryOptions {
            mode: VectorIndexMode::Graph,
            ..Default::default()
        };
        let hits = vector_search(&core, vec![0.0, 1.0], 1, None, None, &route).unwrap();
        assert_eq!(hits[0].id, "d0");
        assert!((hits[0].score - 1.0).abs() < 1e-6);
    }

    #[test]
    fn interrupted_memory_mutation_keeps_dirty_marker_through_close_and_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("memory.json");
        std::fs::write(&config, r#"{"onIdConflict":"replace"}"#).unwrap();
        let options = ["--memory-config", config.to_str().unwrap()];
        let state = crate::tests::state_with(directory.path(), 2, &options);
        let doc = validate_doc(
            serde_json::from_value(json!({"id":"d", "text":"old", "vector":[1.0, 0.0]})).unwrap(),
            &state.cfg,
            false,
        )
        .unwrap();
        store_docs(&state, "default", vec![doc]).unwrap();
        let core = state.core("default").unwrap();
        let vectors = core.vectors().unwrap();
        assert!(vectors.begin_memory_mutation().unwrap());
        core.memory()
            .call(
                "remember",
                json!({"id":"d", "text":"new", "embedding":[0.0, 1.0]}),
            )
            .unwrap();
        vectors.close().unwrap();
        assert!(directory
            .path()
            .join("tenants")
            .join(crate::tenants::tenant_hex("default"))
            .join("vindex/dirty")
            .exists());
        drop(core);
        drop(state);
        let reopened = crate::tests::state_with(directory.path(), 2, &options);
        let core = reopened.core("default").unwrap();
        assert_eq!(core.vectors().unwrap().live(), 0);
        assert_eq!(
            core.get_document("d").unwrap().unwrap().text.as_deref(),
            Some("new")
        );
    }

    #[test]
    fn reopen_repairs_stale_clean_index_from_older_server() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("memory.json");
        std::fs::write(&config, r#"{"onIdConflict":"replace"}"#).unwrap();
        let options = ["--memory-config", config.to_str().unwrap()];
        let state = crate::tests::state_with(directory.path(), 2, &options);
        let doc = validate_doc(
            serde_json::from_value(json!({"id":"d", "text":"old", "vector":[1.0, 0.0]})).unwrap(),
            &state.cfg,
            false,
        )
        .unwrap();
        store_docs(&state, "default", vec![doc]).unwrap();
        let core = state.core("default").unwrap();
        core.memory()
            .call(
                "remember",
                json!({"id":"d", "text":"new", "embedding":[0.0, 1.0]}),
            )
            .unwrap();
        core.vectors().unwrap().close().unwrap();
        drop(core);
        drop(state);
        let reopened = crate::tests::state_with(directory.path(), 2, &options);
        let core = reopened.core("default").unwrap();
        assert_eq!(core.vectors().unwrap().live(), 0);
        assert_eq!(
            core.get_document("d").unwrap().unwrap().text.as_deref(),
            Some("new")
        );
    }

    #[test]
    fn uncertain_ingest_retains_staged_vectors_for_reopen_reconciliation() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::tests::state_with(directory.path(), 2, &[]);
        let input = serde_json::from_value(json!({
            "id": "record", "text": "stored text", "metadata": {},
            "embeddings": [[1.0, 0.0]]
        }))
        .unwrap();
        UNCERTAIN_AFTER_COMMIT.set(true);
        let error = store_docs(
            &state,
            "default",
            vec![ValidDoc {
                input,
                metadata_bytes: 2,
                import_adopt_legacy: false,
            }],
        )
        .unwrap_err();
        assert_eq!(error.code, "mutation_uncertain");
        {
            let core = state.core("default").unwrap();
            assert!(core.has_document("record"));
            assert_eq!(core.vectors().unwrap().live(), 1);
        }
        drop(state);
        let reopened = crate::tests::state_with(directory.path(), 2, &[]);
        let core = reopened.core("default").unwrap();
        assert!(core.has_document("record"));
        let hits = core.vectors().unwrap().search(&[1.0, 0.0], 1, 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.as_ref(), "record");
    }

    fn matches(values: &[&[u8]], tag: &str) -> bool {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(
                header::IF_NONE_MATCH,
                HeaderValue::from_bytes(value).unwrap(),
            );
        }
        not_modified(&headers, tag)
    }

    #[test]
    fn weak_comparison_ignores_strength_and_combines_field_lines() {
        for current in ["W/\"version\"", "\"version\""] {
            for supplied in [b"W/\"version\"".as_slice(), b"\"version\""] {
                assert!(matches(&[supplied], current));
                assert!(matches(&[b"\"other\"", supplied], current));
                assert!(matches(&[supplied, b"\"other\""], current));
            }
        }
        assert!(!matches(&[b"\"VERSION\""], "W/\"version\""));
    }

    #[test]
    fn entity_tag_lists_preserve_quoted_commas_and_opaque_bytes() {
        assert!(matches(
            &[b" , \"other,tag\",\tW/\"version\", ,"],
            "\"version\""
        ));
        assert!(matches(&[b"\"other\", W/\"a,b\""], "W/\"a,b\""));
        assert!(matches(&[b"\"\xff\", \"version\""], "W/\"version\""));
        assert!(matches(&[b"\"a\\b\""], "W/\"a\\b\""));
        assert!(matches(&[b"\"\""], "W/\"\""));
    }

    #[test]
    fn malformed_conditions_do_not_produce_not_modified() {
        assert!(matches(&[b"\t* "], "W/\"version\""));
        for value in [
            "\"version\", *",
            "*, *",
            "*,",
            "*x",
            "version",
            "w/\"version\"",
            "\"version\" trailing",
            "\"version\", \"unfinished",
            "\"ver sion\"",
            "",
            ", ,",
        ] {
            assert!(!matches(&[value.as_bytes()], "W/\"version\""), "{value}");
        }
        assert!(!matches(&[b"*", b"\"version\""], "W/\"version\""));
        assert!(!matches(&[b"\"version\"", b"garbage"], "W/\"version\""));
        assert!(!matches(&[], "W/\"version\""));
    }

    #[tokio::test]
    async fn visible_metadata_changes_cannot_reuse_the_previous_validator() {
        fn document(value: &str) -> DocumentInput {
            serde_json::from_value(json!({
                "id": "record", "text": "stored text", "metadata": {"value": value}
            }))
            .unwrap()
        }
        async fn read(state: Arc<AppState>, tag: Option<HeaderValue>) -> Response {
            let mut request = Request::builder()
                .uri("/api/v1/documents?limit=1")
                .header(header::AUTHORIZATION, "Bearer test-key")
                .body(axum::body::Body::empty())
                .unwrap();
            if let Some(tag) = tag {
                request.headers_mut().insert(header::IF_NONE_MATCH, tag);
            }
            let principal = state.auth.authenticate(request.headers()).unwrap();
            request.extensions_mut().insert(Arc::new(principal));
            list_documents(
                State(state),
                Ok(Query(ListParams {
                    limit: Some(1),
                    after: None,
                })),
                request,
            )
            .await
            .unwrap()
        }
        let directory = tempfile::tempdir().unwrap();
        let state = crate::tests::state_with(directory.path(), 2, &[]);
        {
            let core = state.core("default").unwrap();
            core.memorize_document(document("before")).unwrap();
            core.bump();
        }
        let initial = read(state.clone(), None).await;
        let before = initial.headers()[header::ETAG].clone();
        let committed = Arc::new(tokio::sync::Notify::new());
        let notification = committed.clone();
        let (release, wait) = std::sync::mpsc::channel();
        let writer_state = state.clone();
        let writer = tokio::task::spawn_blocking(move || {
            let core = writer_state.core("default").unwrap();
            core.memorize_document(document("after")).unwrap();
            notification.notify_one();
            wait.recv().unwrap();
            core.bump();
        });
        tokio::time::timeout(Duration::from_secs(5), committed.notified())
            .await
            .unwrap();
        let updated = read(state.clone(), None).await;
        let after = updated.headers()[header::ETAG].clone();
        let bytes = axum::body::to_bytes(updated.into_body(), 16 * 1024)
            .await
            .unwrap();
        let updated: Value = serde_json::from_slice(&bytes).unwrap();
        let conditional = read(state, Some(before.clone())).await;
        release.send(()).unwrap();
        writer.await.unwrap();
        assert_eq!(updated["documents"][0]["metadata"]["value"], "after");
        assert_ne!(after, before);
        assert_eq!(conditional.status(), StatusCode::OK);
    }
}
