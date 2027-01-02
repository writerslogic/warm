// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//! The memory backend over the WARM document store: one engine store per namespace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use writerslogic_warm::core::experience;
use writerslogic_warm::core::memory_api::{
    self, default_turn_id, FactStatus, Names, PackedResult, PackingSummary, RecallOptions,
    RecallOrder, RoleWeights, TurnRole,
};
use writerslogic_warm::core::pack::{
    PackItem, PackRequest, PackSource, DEFAULT_CANDIDATES, DEFAULT_PASSAGE_TOKENS,
};
use writerslogic_warm::core::query_limits::QueryLimitExceeded;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{
    chunk_document, BatchOp, DocumentInput, DocumentRecord, DocumentResult, SearchOptions, WarmCore,
};

use crate::memory::{
    Fail, ForgetOut, ForgetReq, Hit, Limits, ListReq, Memory, PackArgs, Page, RememberOut,
    RememberReq, Res, SearchReq, Turn, TurnOut, TurnsOut, TurnsReq, RESERVED,
};

const K_CREATED: &str = "hms.created";
const K_UPDATED: &str = "hms.updated";
const K_TITLE: &str = "hms.title";
const K_TAGS: &str = "hms.tags";
const K_LEAD: &str = "hms.lead";
const K_TRAIL: &str = "hms.trail";
const K_BLANK: &str = "hms.blank";
const K_ROLE: &str = "hms.role";
const K_SESSION: &str = "hms.session";
const K_POSITION: &str = "hms.position";
const TAG_PREFIX: &str = "hms.tag.";
/// Placeholder word for a blank memory, which the document store would otherwise reject.
const BLANK_WORD: &str = "_";
const SCAN_PAGE: usize = 256;

pub struct StoreOptions {
    pub root: StoreRoot,
    pub dim: u32,
    pub max_stores: usize,
    pub encrypt: Option<String>,
    /// Opt out of the encrypted default for a new store (`WARM_ENCRYPTION=off` does the same
    /// for the process).
    pub plaintext: bool,
    /// Directory of master keys kept outside the stores.
    pub master_key_dir: Option<PathBuf>,
    pub scrub_every_compaction: bool,
    /// Open every store read-only (`WarmCore::open_read_only`): no store lock is taken, so a
    /// writer elsewhere keeps running, and each call first picks up what it committed.
    pub read_only: bool,
    #[cfg(feature = "local-models")]
    pub stages: Option<Arc<writerslogic_warm::core::models::ModelStages>>,
    #[cfg(feature = "local-models")]
    pub embedding_dim: Option<usize>,
}

pub enum StoreRoot {
    /// Exactly this directory, for every namespace.
    Single(PathBuf),
    /// `<dir>/stores/<namespace>`.
    Namespaced(PathBuf),
}

struct Store {
    core: Arc<WarmCore>,
    /// Follows links between memories. It indexes their names at the first use after a write.
    linked: memory_api::Memory,
    /// Serializes read-modify-write sequences (compare-and-set, create-only, prefix deletes).
    gate: Mutex<()>,
    dir: PathBuf,
    /// Set while one call opens this store's replacement after a compaction.
    reopening: AtomicBool,
}

impl Store {
    fn new(core: WarmCore, dir: PathBuf) -> Self {
        let core = Arc::new(core);
        Self {
            linked: memory_api::Memory::new(core.clone()),
            core,
            gate: Mutex::new(()),
            dir,
            reopening: AtomicBool::new(false),
        }
    }
}

pub struct WarmBackend {
    options: StoreOptions,
    limits: Limits,
    stores: Mutex<HashMap<String, Arc<StoreSlot>>>,
    access: std::sync::atomic::AtomicU64,
}

enum StoreStatus {
    Opening,
    Ready(Arc<Store>),
    Closing,
    Closed,
    Failed(Fail),
}

struct StoreSlot {
    status: Mutex<StoreStatus>,
    ready: Condvar,
    access: std::sync::atomic::AtomicU64,
}

impl StoreSlot {
    fn wait(&self) -> Res<Option<Arc<Store>>> {
        let mut status = self.status.lock();
        loop {
            match &*status {
                StoreStatus::Opening | StoreStatus::Closing => self.ready.wait(&mut status),
                StoreStatus::Ready(store) => return Ok(Some(store.clone())),
                StoreStatus::Closed => return Ok(None),
                StoreStatus::Failed(error) => return Err(error.clone()),
            }
        }
    }
}

struct StoreInitialization<'a> {
    backend: &'a WarmBackend,
    key: &'a str,
    slot: Arc<StoreSlot>,
    complete: bool,
}

impl StoreInitialization<'_> {
    fn finish(mut self, result: Res<Arc<Store>>) -> Res<Arc<Store>> {
        *self.slot.status.lock() = match &result {
            Ok(store) => StoreStatus::Ready(store.clone()),
            Err(error) => StoreStatus::Failed(error.clone()),
        };
        self.slot.ready.notify_all();
        if result.is_err() {
            self.backend.remove_slot(self.key, &self.slot);
        }
        self.complete = true;
        result
    }
}

impl Drop for StoreInitialization<'_> {
    fn drop(&mut self) {
        if !self.complete {
            *self.slot.status.lock() =
                StoreStatus::Failed(Fail::internal("store initialization interrupted"));
            self.slot.ready.notify_all();
            self.backend.remove_slot(self.key, &self.slot);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn fresh_version() -> String {
    format!("{:016x}", rand::random::<u64>())
}

pub fn generated_id() -> String {
    format!("mem-{:011x}-{:08x}", now_ms(), rand::random::<u32>())
}

impl WarmBackend {
    pub fn new(options: StoreOptions, limits: Limits) -> Self {
        Self {
            options,
            limits,
            stores: Mutex::new(HashMap::new()),
            access: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn remove_slot(&self, key: &str, slot: &Arc<StoreSlot>) {
        let mut stores = self.stores.lock();
        if stores
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, slot))
        {
            stores.remove(key);
        }
    }

    fn store(&self, namespace: &str) -> Res<Arc<Store>> {
        let store = self.store_with(namespace, |dir| self.open(dir))?;
        if !self.options.read_only {
            return Ok(store);
        }
        // New commits are applied in place; only a compaction (a generation this engine no
        // longer reads) needs a fresh engine, which replaces this one for later calls while
        // calls already running keep the one they hold.
        if !matches!(
            store
                .core
                .refresh_in_place()
                .map_err(|e| Fail::internal(format!("{e:#}")))?,
            writerslogic_warm::Refresh::Reopen
        ) {
            return Ok(store);
        }
        // One call opens the replacement; the others serve what this engine holds (it reads from
        // memory, so a compaction under it changes nothing they see) instead of each opening the
        // whole store again.
        if store
            .reopening
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(store);
        }
        let core = match self.open(&store.dir) {
            Ok(core) => core,
            Err(error) => {
                store.reopening.store(false, Ordering::Release);
                return Err(error);
            }
        };
        let fresh = Arc::new(Store::new(core, store.dir.clone()));
        let key = match &self.options.root {
            StoreRoot::Single(_) => "",
            StoreRoot::Namespaced(_) => namespace,
        };
        if let Some(slot) = self.stores.lock().get(key) {
            let mut status = slot.status.lock();
            if matches!(&*status, StoreStatus::Ready(current) if Arc::ptr_eq(current, &store)) {
                *status = StoreStatus::Ready(fresh.clone());
            }
        }
        Ok(fresh)
    }

    fn store_with(
        &self,
        namespace: &str,
        mut open: impl FnMut(&Path) -> Res<WarmCore>,
    ) -> Res<Arc<Store>> {
        let key = match &self.options.root {
            StoreRoot::Single(_) => "",
            StoreRoot::Namespaced(_) => namespace,
        };
        loop {
            let (slot, initialize, closing) = {
                let mut stores = self.stores.lock();
                let access = self.access.fetch_add(1, Ordering::Relaxed);
                if let Some(slot) = stores.get(key) {
                    slot.access.store(access, Ordering::Relaxed);
                    (slot.clone(), false, None)
                } else {
                    let occupied = stores
                        .values()
                        .filter(|s| {
                            !matches!(*s.status.lock(), StoreStatus::Closing | StoreStatus::Closed)
                        })
                        .count();
                    let closing = if occupied >= self.options.max_stores {
                        let idle = stores.iter().filter(|(_, slot)| Arc::strong_count(slot) == 1)
                            .filter(|(_, slot)| matches!(&*slot.status.lock(), StoreStatus::Ready(store) if Arc::strong_count(store) == 1))
                            .min_by_key(|(_, slot)| slot.access.load(Ordering::Relaxed))
                            .map(|(key, slot)| (key.clone(), slot.clone()));
                        let Some((old_key, old_slot)) = idle else {
                            return Err(Fail::new(
                                "too_many_stores",
                                "all open namespaces are active; retry after an operation finishes",
                            ));
                        };
                        let StoreStatus::Ready(store) =
                            std::mem::replace(&mut *old_slot.status.lock(), StoreStatus::Closing)
                        else {
                            unreachable!()
                        };
                        Some((old_key, old_slot, store))
                    } else {
                        None
                    };
                    if self.options.max_stores == 0 {
                        return Err(Fail::new("too_many_stores", "max_stores must be positive"));
                    }
                    let slot = Arc::new(StoreSlot {
                        status: Mutex::new(StoreStatus::Opening),
                        ready: Condvar::new(),
                        access: std::sync::atomic::AtomicU64::new(access),
                    });
                    stores.insert(key.to_string(), slot.clone());
                    (slot, true, closing)
                }
            };
            if !initialize {
                if let Some(store) = slot.wait()? {
                    return Ok(store);
                }
                continue;
            }
            let reservation = StoreInitialization {
                backend: self,
                key,
                slot,
                complete: false,
            };
            if let Some((old_key, old_slot, store)) = closing {
                drop(store);
                self.remove_slot(&old_key, &old_slot);
                *old_slot.status.lock() = StoreStatus::Closed;
                old_slot.ready.notify_all();
            }
            let dir = match &self.options.root {
                StoreRoot::Single(dir) => dir.clone(),
                StoreRoot::Namespaced(root) => root.join("stores").join(namespace),
            };
            return reservation.finish(open(&dir).map(|core| Arc::new(Store::new(core, dir))));
        }
    }

    fn open(&self, dir: &Path) -> Res<WarmCore> {
        let mut config = WarmConfig::default();
        #[cfg(feature = "local-models")]
        if let Some(embedder) = self
            .options
            .stages
            .as_ref()
            .and_then(|s| s.embedder.as_ref())
        {
            config.embedding_space = Some(embedder.space());
        }
        config.security.plaintext = self.options.plaintext;
        config.scrub_every_compaction = self.options.scrub_every_compaction;
        if let Some(keys) = &self.options.master_key_dir {
            let name = match &self.options.root {
                StoreRoot::Single(_) => "store".into(),
                StoreRoot::Namespaced(_) => dir.file_name().unwrap_or_default().to_string_lossy(),
            };
            config.security.master_key_file =
                Some(keys.join(format!("{name}.key")).display().to_string());
        }
        if let Some(env) = &self.options.encrypt {
            config.security.encryption_enabled = true;
            config.security.encryption_passphrase_env = Some(env.clone());
        }
        let opened = if self.options.read_only {
            WarmCore::open_read_only(
                self.options.dim,
                Some(dir.display().to_string()),
                Some(config),
            )
        } else {
            WarmCore::new(
                self.options.dim,
                Some(dir.display().to_string()),
                Some(config),
            )
        };
        let core = opened.map_err(|e| {
            let text = format!("{e:#}");
            if text.contains("is not a WARM store") {
                Fail::new(
                    "store_unavailable",
                    "the store does not exist; a read-only server never creates one",
                )
                .with(json!({"store": dir.display().to_string()}))
            } else if text.contains("already open") {
                Fail::new(
                    "store_locked",
                    "the store is open in another process; run one warm-mcp with \
                         --transport http and point every client at it",
                )
                .with(json!({"store": dir.display().to_string()}))
            } else if text.contains("passphrase") || text.contains("decrypt") {
                Fail::new(
                    "store_unavailable",
                    "the store could not be opened with the configured encryption setting",
                )
            } else {
                Fail::internal(text)
            }
        })?;
        #[cfg(feature = "local-models")]
        core.set_model_stages(self.options.stages.clone())
            .map_err(Fail::internal)?;
        Ok(core)
    }

    /// Open the configured default store now, so locking and decryption problems surface at
    /// startup rather than on the first call.
    pub fn preopen(&self, namespace: &str) -> Res<()> {
        self.store(namespace).map(|_| ())
    }

    fn semantic(&self) -> bool {
        #[cfg(feature = "local-models")]
        {
            self.options.embedding_dim.is_some()
        }
        #[cfg(not(feature = "local-models"))]
        {
            false
        }
    }
}

fn tag_filter(tags: &[String], filter: &Map<String, Value>) -> Value {
    let mut map = filter.clone();
    for tag in tags {
        map.insert(format!("{TAG_PREFIX}{tag}"), Value::Bool(true));
    }
    Value::Object(map)
}

/// The text stored in the document index and the whitespace needed to restore the original.
fn encode_text(req: &RememberReq) -> (String, bool, Map<String, Value>) {
    let mut extra = Map::new();
    let trimmed = req.text.trim();
    if trimmed.is_empty() {
        extra.insert(K_BLANK.into(), Value::String(req.text.clone()));
        return (BLANK_WORD.into(), false, extra);
    }
    let lead = &req.text[..req.text.len() - req.text.trim_start().len()];
    let trail = &req.text[req.text.trim_end().len()..];
    if !lead.is_empty() {
        extra.insert(K_LEAD.into(), Value::String(lead.into()));
    }
    if !trail.is_empty() {
        extra.insert(K_TRAIL.into(), Value::String(trail.into()));
    }
    (trimmed.to_string(), true, extra)
}

fn ms_of(meta: &Map<String, Value>, key: &str) -> i64 {
    // f64 -> i64 `as` saturates and maps NaN to 0, which is the intended clamp here.
    meta.get(key)
        .and_then(Value::as_f64)
        .map_or(0, |v| v as i64)
}

fn memory_from(id: &str, text: Option<&str>, metadata: &Value, version: &str) -> Memory {
    let empty = Map::new();
    let meta = metadata.as_object().unwrap_or(&empty);
    let text = match meta.get(K_BLANK).and_then(Value::as_str) {
        Some(blank) => blank.to_string(),
        None => format!(
            "{}{}{}",
            meta.get(K_LEAD).and_then(Value::as_str).unwrap_or(""),
            text.unwrap_or(""),
            meta.get(K_TRAIL).and_then(Value::as_str).unwrap_or("")
        ),
    };
    Memory {
        id: id.to_string(),
        bytes: text.len(),
        text,
        title: meta
            .get(K_TITLE)
            .and_then(Value::as_str)
            .map(str::to_string),
        tags: meta
            .get(K_TAGS)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        names: Names::read(version, metadata),
        metadata: meta
            .iter()
            .filter(|(k, _)| !k.starts_with(RESERVED) && *k != Names::KEY)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        created_at: ms_of(meta, K_CREATED),
        updated_at: ms_of(meta, K_UPDATED),
        version: version.to_string(),
        turn: turn_of(meta),
    }
}

fn role_of(meta: &Map<String, Value>) -> Option<TurnRole> {
    TurnRole::deserialize(meta.get(K_ROLE)?).ok()
}

fn turn_of(meta: &Map<String, Value>) -> Option<Turn> {
    let position = meta.get(K_POSITION)?.as_f64()?;
    Some(Turn {
        session_id: meta.get(K_SESSION)?.as_str()?.to_string(),
        // Written from a u32, so the cast is exact.
        position: position as u32,
        role: role_of(meta)?,
    })
}

/// The document one `remember` stores. `meta` holds the server's keys beyond those every
/// memory has.
fn document(
    id: &str,
    req: &RememberReq,
    mut meta: Map<String, Value>,
    created: i64,
    now: i64,
) -> Res<(DocumentInput, String)> {
    let (text, store_text, extra) = encode_text(req);
    meta.extend(extra);
    meta.extend(req.metadata.clone());
    // Millisecond timestamps are stored as floats: the store indexes every integer
    // metadata value for filtering, and a unique timestamp per memory would bloat it.
    meta.insert(K_CREATED.into(), json!(created as f64));
    meta.insert(K_UPDATED.into(), json!(now as f64));
    if let Some(stamp) = req.names.stamp(now) {
        meta.insert(Names::KEY.into(), stamp);
    }
    if let Some(title) = &req.title {
        meta.insert(K_TITLE.into(), json!(title));
    }
    let mut tags = req.tags.clone();
    tags.sort();
    tags.dedup();
    for tag in &tags {
        meta.insert(format!("{TAG_PREFIX}{tag}"), Value::Bool(true));
    }
    meta.insert(K_TAGS.into(), json!(tags));
    let version = fresh_version();
    let input = DocumentInput {
        id: id.to_string(),
        text,
        source_uri: None,
        version: Some(version.clone()),
        metadata: Some(Value::Object(meta)),
        chunk_words: Some(4096),
        overlap_words: Some(0),
        store_text: Some(store_text),
        embeddings: None,
        title_weight: None,
    };
    match chunk_document(&input) {
        Ok(chunks) if chunks.len() == 1 => Ok((input, version)),
        Ok(_) => Err(Fail::new(
            "too_large",
            "text does not fit one storage chunk (4096 words, 64 KiB); split it",
        )),
        Err(e) => Err(Fail::invalid(format!("invalid memory: {e}"))),
    }
}

fn record_memory(record: &DocumentRecord) -> Memory {
    memory_from(
        &record.id,
        record.text.as_deref(),
        &record.metadata,
        &record.version,
    )
}

/// The packing view of `memory`. It takes the text: what is delivered replaces it.
fn pack_item(memory: &mut Memory, semantic_score: Option<f64>) -> PackItem {
    PackItem {
        id: memory.id.clone(),
        text: Some(std::mem::take(&mut memory.text)),
        role: memory.turn.as_ref().map(|turn| turn.role),
        status: FactStatus::Current,
        subject: memory.names.subject.clone().or(memory.title.clone()),
        entities: {
            let mut labels = memory.tags.clone();
            labels.extend_from_slice(&memory.names.entities);
            labels.sort_unstable();
            labels
        },
        source: None,
        metadata: Value::Object(memory.metadata.clone()),
        event_time: None,
        valid_from: None,
        valid_to: None,
        time: (memory.created_at != 0).then_some(memory.created_at),
        session: memory
            .turn
            .as_ref()
            .map(|turn| (turn.session_id.clone(), turn.position)),
        // A region or an effect row of the experience core is delivered whole.
        cuttable: !(memory.created_at == 0 && memory.id.starts_with("experience:")),
        semantic_score,
    }
}

/// The key of chronological order: undated last, then creation time, session, position and id.
fn chronological(memory: &Memory) -> (bool, i64, Option<(&str, u32)>, &str) {
    let turn = memory.turn.as_ref();
    (
        memory.created_at == 0,
        memory.created_at,
        turn.map(|t| (t.session_id.as_str(), t.position)),
        &memory.id,
    )
}

fn packed_json(packed: &PackedResult) -> Value {
    let mut out = json!({"tokens": packed.tokens});
    if let Some(p) = packed.passage {
        out["passage"] = json!({
            "start_byte": p.start_byte, "end_byte": p.end_byte,
            "start_utf16": p.start_utf16, "end_utf16": p.end_utf16,
            "start_char": p.start_char, "end_char": p.end_char,
        });
    }
    if let Some(of) = &packed.neighbor_of {
        out["neighbor_of"] = json!(of);
    }
    out
}

fn packing_json(summary: &PackingSummary) -> Value {
    let mut out = json!({
        "token_budget": summary.token_budget,
        "tokens_used": summary.tokens_used,
        "estimator": summary.estimator,
        "candidates": summary.candidates,
    });
    if let Some(coverage) = summary.coverage {
        out["coverage"] = json!(coverage);
    }
    if let Some(score) = summary.top_semantic_score {
        out["top_semantic_score"] = json!(score);
    }
    if let Some(cut) = &summary.cut {
        out["cut"] = cut
            .iter()
            .map(|c| {
                let mut entry = json!({"id": c.id, "reason": c.reason, "tokens": c.tokens});
                if let Some(of) = &c.duplicate_of {
                    entry["duplicate_of"] = json!(of);
                }
                entry
            })
            .collect();
    }
    out
}

fn search_failure(error: anyhow::Error) -> Fail {
    match error.downcast_ref::<QueryLimitExceeded>() {
        Some(limit) => Fail::new(QueryLimitExceeded::CODE, limit.to_string()),
        None => Fail::invalid(format!("search failed: {error:#}")),
    }
}

fn hit_from(result: DocumentResult) -> Hit {
    Hit {
        memory: memory_from(
            &result.document_id,
            result.text.as_deref(),
            &result.metadata,
            &result.version,
        ),
        score: result.score,
        lexical_score: result.lexical_score,
        semantic_score: result.semantic_score,
        packed: None,
        linked_from: None,
    }
}

/// Multiplies each turn's score by its role's weight and re-sorts, ties keeping search order.
/// Dividing by the largest weight keeps scores in 0..=1.
fn reweight(results: &mut [DocumentResult], weights: RoleWeights) {
    let largest = [
        weights.user,
        weights.assistant,
        weights.system,
        weights.tool,
    ]
    .into_iter()
    .flatten()
    .fold(1.0_f64, f64::max);
    for result in results.iter_mut() {
        let weight = result
            .metadata
            .as_object()
            .and_then(role_of)
            .and_then(|role| match role {
                TurnRole::User => weights.user,
                TurnRole::Assistant => weights.assistant,
                TurnRole::System => weights.system,
                TurnRole::Tool => weights.tool,
            });
        result.score *= weight.unwrap_or(1.0) / largest;
    }
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
}

fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = 0usize;
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 100_000 {
                return total;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}

impl WarmBackend {
    /// Flush every open store; called once at shutdown after in-flight work has finished.
    pub fn flush_all(&self) {
        let stores: Vec<_> = self
            .stores
            .lock()
            .iter()
            .filter_map(|(namespace, slot)| match &*slot.status.lock() {
                StoreStatus::Ready(store) => Some((namespace.clone(), store.clone())),
                _ => None,
            })
            .collect();
        for (namespace, store) in stores {
            if let Err(e) = store.core.flush() {
                crate::log::error(&format!("flush of namespace {namespace} failed: {e:#}"));
            }
        }
    }

    /// Writes are refused up front by a read-only backend, with a code a client can act on.
    fn writable(&self) -> Res<()> {
        if self.options.read_only {
            return Err(Fail::new(
                "read_only",
                "this server opens its stores read-only; write through the process that owns the store",
            ));
        }
        Ok(())
    }

    fn committed_write(cause: anyhow::Error, details: Value) -> Fail {
        if cause.is::<writerslogic_warm::ReadOnlyError>() {
            Fail::new("read_only", cause.to_string())
        } else if cause.is::<writerslogic_warm::CommittedMutationError>() {
            Fail::mutation_committed(cause, details)
        } else if cause.is::<writerslogic_warm::IndeterminateMutationError>() {
            Fail::mutation_uncertain(cause, details)
        } else {
            Fail::internal(cause)
        }
    }

    pub fn remember(&self, namespace: &str, req: RememberReq) -> Res<RememberOut> {
        self.writable()?;
        let store = self.store(namespace)?;
        let id = req.id.clone().unwrap_or_else(generated_id);
        let _write = store.gate.lock();
        let existing = store.core.get_document_info(&id).map_err(Fail::internal)?;
        if req.create_only && existing.is_some() {
            return Err(Fail::new("already_exists", format!("memory {id:?} exists"))
                .with(json!({"id": id})));
        }
        if let Some(expected) = &req.if_version {
            let current = existing.as_ref().map(|d| d.version.as_str());
            if current != Some(expected.as_str()) {
                return Err(Fail::new(
                    "version_conflict",
                    "the memory changed since it was read; read it again and retry",
                )
                .with(json!({"id": id, "current_version": current})));
            }
        }
        let now = now_ms();
        let created = existing
            .as_ref()
            .and_then(|d| d.metadata.as_object())
            .map_or(now, |m| ms_of(m, K_CREATED));
        // An update cannot name the turn fields, so a turn keeps the ones it was stored with.
        let turn: Map<String, Value> = existing
            .as_ref()
            .and_then(|d| d.metadata.as_object())
            .into_iter()
            .flatten()
            .filter(|(key, _)| [K_ROLE, K_SESSION, K_POSITION].contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let (input, version) = document(&id, &req, turn, created, now)?;
        // No tool reads text hypervectors, and without them the store opens from a checkpoint.
        let options = writerslogic_warm::core::documents::IngestOptions {
            encode: writerslogic_warm::core::documents::EncodeMode::Lexical,
            ..Default::default()
        };
        store
            .core
            .memorize_document_with(input, &options)
            .map_err(|error| {
                Self::committed_write(
                    error,
                    json!({
                        "id": id,
                        "version": version,
                        "created": existing.is_none(),
                        "namespace": namespace,
                    }),
                )
            })?;
        Ok(RememberOut {
            id,
            version,
            created: existing.is_none(),
            bytes: req.text.len(),
            namespace: namespace.to_string(),
        })
    }

    /// Stores consecutive turns in one atomic write. A turn already stored unchanged is left
    /// as it is; anything else at its id is a conflict and nothing is written.
    pub fn remember_turns(&self, namespace: &str, req: TurnsReq) -> Res<TurnsOut> {
        self.writable()?;
        let store = self.store(namespace)?;
        let _write = store.gate.lock();
        let now = now_ms();
        let mut ops = Vec::new();
        let mut turns = Vec::with_capacity(req.turns.len());
        for (index, (position, item)) in (req.start_position..).zip(&req.turns).enumerate() {
            let id = default_turn_id(&req.session_id, position);
            let turn = Turn {
                session_id: req.session_id.clone(),
                position,
                role: item.role,
            };
            let existing = store.core.get_document(&id).map_err(Fail::internal)?;
            let (version, created) = match existing.map(|record| record_memory(&record)) {
                Some(stored)
                    if stored.turn.as_ref() == Some(&turn)
                        && stored.text == item.text
                        && stored.metadata == item.metadata =>
                {
                    (stored.version, false)
                }
                Some(_) => {
                    return Err(Fail::new(
                        "conflict",
                        "another memory is stored at this session and position",
                    )
                    .with(json!({"id": id}))
                    .at_turn(index))
                }
                None => {
                    let meta = Map::from_iter([
                        (K_ROLE.to_string(), json!(item.role)),
                        (K_SESSION.to_string(), json!(req.session_id)),
                        // A float, as timestamps are, to stay out of integer value indexing.
                        (K_POSITION.to_string(), json!(f64::from(position))),
                    ]);
                    let request = item.request(None);
                    let (document, version) = document(&id, &request, meta, now, now)
                        .map_err(|fail| fail.at_turn(index))?;
                    ops.push(BatchOp::Memorize { document });
                    (version, true)
                }
            };
            turns.push(TurnOut {
                id,
                version,
                created,
                bytes: item.text.len(),
            });
        }
        if !ops.is_empty() {
            let ids: Vec<&str> = turns.iter().map(|t| t.id.as_str()).collect();
            store.core.write_batch(ops).map_err(|error| {
                Self::committed_write(error, json!({"ids": ids, "namespace": namespace}))
            })?;
        }
        Ok(TurnsOut {
            turns,
            namespace: namespace.to_string(),
        })
    }

    pub fn get(&self, namespace: &str, id: &str) -> Res<Option<Memory>> {
        let store = self.store(namespace)?;
        Ok(store
            .core
            .get_document(id)
            .map_err(Fail::internal)?
            .map(|r| record_memory(&r)))
    }

    /// Stores one observation step in the namespace's experience core.
    pub fn observe(&self, namespace: &str, observation: Value) -> Res<Value> {
        self.writable()?;
        let store = self.store(namespace)?;
        let _write = store.gate.lock();
        let limits = store.core.experience_limits();
        if !experience::is_observation_shape(&observation) {
            return Err(Fail::invalid(
                "an observation needs an `episode` string, a `step` number and a `tree` object",
            ));
        }
        experience::check_observation_value(&observation, &limits)
            .map_err(|e| Fail::invalid(e.to_string()))?;
        let bytes = serde_json::to_vec(&observation).map_or(0, |v| v.len());
        let parsed = experience::ObservationInput::from_value(observation)
            .map_err(|e| Fail::invalid(format!("invalid observation: {e}")))?;
        let id = format!(
            "experience:{}:{}",
            parsed.observation.episode, parsed.observation.step
        );
        let outcome = store
            .core
            .with_experience_mut(|s| s.ingest_inputs_within(vec![parsed], None))
            .map_err(|e| Fail::invalid(e.to_string()))?
            .map_err(|(_, e)| match e {
                experience::ExperienceError::Limit { .. }
                | experience::ExperienceError::Invalid(_)
                | experience::ExperienceError::OutOfOrder { .. }
                | experience::ExperienceError::Conflict { .. }
                | experience::ExperienceError::Unverifiable { .. } => Fail::invalid(e.to_string()),
                other => Fail::internal(other),
            })?;
        Ok(json!({
            "id": id,
            "version": "",
            "created": outcome[0] == experience::Ingested::Applied,
            "bytes": bytes,
            "namespace": namespace,
        }))
    }

    /// Removes an episode of observations and scrubs it from the snapshot and journal.
    pub fn forget_episode(&self, namespace: &str, episode: &str) -> Res<Value> {
        self.writable()?;
        let store = self.store(namespace)?;
        let _write = store.gate.lock();
        // Read first: purging through the writer would create an experience store in a
        // namespace that holds only documents.
        if !store
            .core
            .with_experience(|s| s.has_episode(episode))
            .unwrap_or(false)
        {
            return Ok(json!({"deleted": 0, "missing": [episode]}));
        }
        let report = store
            .core
            .with_experience_mut(|s| s.purge_episode(episode))
            .map_err(Fail::internal)?
            .map_err(Fail::internal)?;
        let (deleted, missing) = match report {
            Some(_) => (1, Vec::new()),
            None => (0, vec![episode.to_string()]),
        };
        Ok(json!({"deleted": deleted, "missing": missing}))
    }

    /// `recall` with `token_budget` or `order`. With a budget the hits fill it, taken from the
    /// first 200 of a search wider than a plain recall's, so their order can differ; the second
    /// value is the account of the packing.
    pub fn recall_packed(
        &self,
        namespace: &str,
        mut req: SearchReq,
        args: &PackArgs,
    ) -> Res<(Vec<Hit>, Option<Value>)> {
        let Some(budget) = args.token_budget else {
            let mut hits = self.search(namespace, req)?;
            if args.order == Some(RecallOrder::Chronological) {
                hits.sort_by(|a, b| chronological(&a.memory).cmp(&chronological(&b.memory)));
            }
            return Ok((hits, None));
        };
        req.k = DEFAULT_CANDIDATES as usize;
        let (query, tags, roles) = (req.query.clone(), req.tags.clone(), req.roles.clone());
        let min_score = req.min_score;
        let store = self.store(namespace)?;
        let mut ranked = self.search(namespace, req)?;
        let candidates: Vec<PackItem> = ranked
            .iter_mut()
            .map(|hit| pack_item(&mut hit.memory, hit.semantic_score))
            .collect();
        let request = PackRequest {
            token_budget: budget,
            passage_tokens: args.passage_tokens.unwrap_or(DEFAULT_PASSAGE_TOKENS),
            dedupe: args.dedupe.unwrap_or_default(),
            explain: args.explain,
            limit: args.limit,
            order: args.order.unwrap_or_default(),
        };
        // A neighbor has no score, so it cannot pass a floor on one.
        let with_neighbors = args.neighbors.unwrap_or(false) && min_score.is_none_or(|m| m <= 0.0);
        let mut adjacent: HashMap<String, Memory> = HashMap::new();
        let turns: HashMap<&str, &Turn> = ranked
            .iter()
            .filter_map(|hit| Some((hit.memory.id.as_str(), hit.memory.turn.as_ref()?)))
            .collect();
        let outcome = store
            .core
            .pack_recall(&query, &candidates, &request, |id| {
                let mut items = Vec::new();
                let Some(turn) = turns.get(id).filter(|_| with_neighbors) else {
                    return Ok(items);
                };
                let positions = [turn.position.checked_sub(1), turn.position.checked_add(1)];
                for position in positions.into_iter().flatten() {
                    let next = default_turn_id(&turn.session_id, position);
                    let Some(record) = store.core.get_document(&next)? else {
                        continue;
                    };
                    let mut memory = record_memory(&record);
                    let eligible = memory.turn.as_ref().is_some_and(|other| {
                        other.session_id == turn.session_id
                            && other.position == position
                            && roles
                                .as_ref()
                                .is_none_or(|roles| roles.contains(&other.role))
                    }) && tags.iter().all(|tag| memory.tags.contains(tag));
                    if eligible {
                        items.push(pack_item(&mut memory, None));
                        adjacent.insert(next, memory);
                    }
                }
                Ok(items)
            })
            .map_err(Fail::internal)?;
        let mut ranked: Vec<Option<Hit>> = ranked.into_iter().map(Some).collect();
        let hits = outcome
            .included
            .into_iter()
            .map(|item| {
                let hit = match &item.source {
                    PackSource::Candidate(i) => ranked[*i].take(),
                    PackSource::Neighbor(id) => adjacent.remove(id).map(|memory| Hit {
                        memory,
                        score: 0.0,
                        lexical_score: 0.0,
                        semantic_score: None,
                        packed: None,
                        linked_from: None,
                    }),
                };
                let mut hit =
                    hit.ok_or_else(|| Fail::internal("packing selected a memory twice"))?;
                hit.memory.text = item.text;
                let mut packed = packed_json(&item.packed);
                if args.explain {
                    packed["reason"] = json!(item.reason);
                }
                hit.packed = Some(packed);
                Ok(hit)
            })
            .collect::<Res<Vec<_>>>()?;
        let mut summary = outcome.summary;
        if !args.explain {
            summary.cut = None;
        }
        Ok((hits, Some(packing_json(&summary))))
    }

    pub fn search(&self, namespace: &str, req: SearchReq) -> Res<Vec<Hit>> {
        let store = self.store(namespace)?;
        let mut filter = tag_filter(&req.tags, &req.filter);
        if let (Some(roles), Some(map)) = (&req.roles, filter.as_object_mut()) {
            map.insert(K_ROLE.into(), json!({"$in": roles}));
        }
        let given = filter.as_object().is_some_and(|m| !m.is_empty());
        let mut results = if req.follow_links {
            Self::linked_hits(&store, &req, given.then(|| filter.clone()))?
        } else {
            Self::document_hits(&store, &req, given.then(|| filter.clone()))?
        };
        // `min_score` applies to the document scores the caller can compare; once regions merge in
        // every score is a rank-fused value relative to the best one.
        results.retain(|hit| req.min_score.is_none_or(|min| hit.score >= min));
        // Regions of observations have no tags or metadata, so a filtered search skips them.
        let regions = if !given {
            store
                .core
                .with_experience(|s| {
                    let mut hits: Vec<DocumentResult> = s
                        .search_regions(&req.query, req.k)?
                        .into_iter()
                        .map(|h| h.into_document_result())
                        .collect();
                    // Regions and effect rows are two ranked lists; both merge by rank below.
                    hits.extend(
                        s.search_effects(&req.query, req.k)?
                            .into_iter()
                            .map(|h| h.into_document_result()),
                    );
                    Ok::<_, experience::ExperienceError>(hits)
                })
                .transpose()
                .map_err(Fail::internal)?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if !regions.is_empty() {
            // The two lists come from separate lexical indexes, so they merge by rank
            // (`experience::rank_fusion_score`); the score is relative to the best fused one.
            let mut merged: Vec<(f64, Hit)> = results
                .into_iter()
                .enumerate()
                .map(|(i, r)| (experience::rank_fusion_score(i + 1), r))
                .collect();
            // `regions` holds the region list followed by the effect list; each restarts at rank 1.
            let mut rank = 0;
            let mut in_effects = false;
            for h in regions {
                let effect = h.metadata["kind"] == "experience-effect";
                if effect != in_effects {
                    in_effects = effect;
                    rank = 0;
                }
                rank += 1;
                merged.push((experience::rank_fusion_score(rank), hit_from(h)));
            }
            merged.sort_by(|a, b| b.0.total_cmp(&a.0));
            merged.truncate(req.k);
            let top = merged.first().map_or(1.0, |m| m.0);
            results = merged
                .into_iter()
                .map(|(fused, mut r)| {
                    r.score = fused / top;
                    r
                })
                .collect();
        }
        Ok(results)
    }

    fn document_hits(store: &Store, req: &SearchReq, filter: Option<Value>) -> Res<Vec<Hit>> {
        let candidates = (req.k as u32 * 5).clamp(100, 4096);
        // Weights reorder the candidate pool; without one that is not 1 the search is unchanged.
        let weights = req.role_weights.filter(|w| {
            [w.user, w.assistant, w.system, w.tool]
                .into_iter()
                .flatten()
                .any(|v| v != 1.0)
        });
        let options = SearchOptions {
            k: Some(if weights.is_some() {
                // The engine takes at most 1000; `req.k` is never above that.
                candidates.min(1000)
            } else {
                req.k as u32
            }),
            candidate_limit: Some(candidates),
            filter,
            lexical_weight: req.lexical_weight,
            semantic_weight: req.semantic_weight,
            fusion: req.fusion.clone(),
            ..SearchOptions::default()
        };
        let mut results = store
            .core
            .search_documents(&req.query, &options)
            .map_err(search_failure)?;
        if let Some(weights) = weights {
            reweight(&mut results, weights);
            results.truncate(req.k);
        }
        Ok(results.into_iter().map(hit_from).collect())
    }

    fn linked_hits(store: &Store, req: &SearchReq, filter: Option<Value>) -> Res<Vec<Hit>> {
        let options = RecallOptions {
            k: Some(req.k as u32),
            filter,
            lexical_weight: req.lexical_weight,
            semantic_weight: req.semantic_weight,
            fusion: req.fusion.clone(),
            follow_links: Some(true),
            explain: true,
            ..RecallOptions::default()
        };
        let facts = store
            .linked
            .recall_facts(&req.query, &options)
            .map_err(search_failure)?;
        let mut hits = Vec::with_capacity(facts.len());
        for fact in facts {
            // Gone if another call deleted it since.
            let Some(record) = store.core.get_document(&fact.id).map_err(Fail::internal)? else {
                continue;
            };
            let scores = fact.explanation.as_ref();
            hits.push(Hit {
                memory: record_memory(&record),
                score: fact.score,
                lexical_score: scores.and_then(|e| e.lexical_score).unwrap_or(0.0),
                semantic_score: scores.and_then(|e| e.semantic_score),
                packed: None,
                linked_from: fact.linked_from,
            });
        }
        Ok(hits)
    }

    pub fn list(&self, namespace: &str, req: ListReq) -> Res<Page> {
        self.list_with(namespace, req, |_| {})
    }

    fn list_with(
        &self,
        namespace: &str,
        req: ListReq,
        mut before_read: impl FnMut(&str),
    ) -> Res<Page> {
        let store = self.store(namespace)?;
        let tag_key = req.tag.as_ref().map(|t| format!("{TAG_PREFIX}{t}"));
        let prefix = req.prefix.as_deref().unwrap_or("");
        // Start at the later of the prefix and the successor of the cursor.
        let mut from = match req.cursor.as_deref() {
            Some(cursor) if cursor >= prefix => format!("{cursor}\0"),
            _ => prefix.to_string(),
        };
        let mut memories = Vec::new();
        loop {
            let batch = store
                .core
                .list_document_info(Some(&from), SCAN_PAGE)
                .map_err(Fail::internal)?;
            let exhausted = batch.len() < SCAN_PAGE;
            for record in &batch {
                if !record.id.starts_with(prefix) {
                    // Ids are ordered, so the prefix range has ended.
                    return Ok(Page {
                        memories,
                        next_cursor: None,
                    });
                }
                let tagged = tag_key
                    .as_ref()
                    .is_none_or(|k| record.metadata.get(k).and_then(Value::as_bool) == Some(true));
                if !tagged {
                    continue;
                }
                if memories.len() == req.limit {
                    let last = memories.last().map(|m: &Memory| m.id.clone());
                    return Ok(Page {
                        memories,
                        next_cursor: last,
                    });
                }
                before_read(&record.id);
                let Some(current) = store
                    .core
                    .get_document(&record.id)
                    .map_err(Fail::internal)?
                else {
                    continue;
                };
                if tag_key
                    .as_ref()
                    .is_some_and(|k| current.metadata.get(k).and_then(Value::as_bool) != Some(true))
                {
                    continue;
                }
                memories.push(record_memory(&current));
            }
            match batch.last() {
                Some(last) if !exhausted => from = format!("{}\0", last.id),
                _ => {
                    return Ok(Page {
                        memories,
                        next_cursor: None,
                    })
                }
            }
        }
    }

    pub fn forget(&self, namespace: &str, req: ForgetReq) -> Res<ForgetOut> {
        self.writable()?;
        let store = self.store(namespace)?;
        let _write = store.gate.lock();
        let mut ids = req.ids.clone();
        if let Some(prefix) = &req.prefix {
            let mut from = prefix.clone();
            'scan: loop {
                let batch = store
                    .core
                    .list_document_info(Some(&from), SCAN_PAGE)
                    .map_err(Fail::internal)?;
                for record in &batch {
                    if !record.id.starts_with(prefix.as_str()) {
                        break 'scan;
                    }
                    if ids.len() >= self.limits.max_forget {
                        return Err(Fail::new(
                            "too_many",
                            format!(
                                "more than {} memories match the prefix; narrow it or raise --max-forget",
                                self.limits.max_forget
                            ),
                        ));
                    }
                    ids.push(record.id.clone());
                }
                match batch.last() {
                    Some(last) if batch.len() == SCAN_PAGE => from = format!("{}\0", last.id),
                    _ => break,
                }
            }
        }
        let mut deleted = 0;
        let mut missing = Vec::new();
        let ticket = if ids.is_empty() {
            None
        } else {
            Some(store.core.mark_purge_pending().map_err(Fail::internal)?)
        };
        for id in ids {
            if store.core.delete_document(&id).map_err(|error| {
                Self::committed_write(
                    error,
                    json!({
                        "id": id,
                        "deleted_so_far": deleted,
                        "missing_so_far": missing,
                        "namespace": namespace,
                    }),
                )
            })? {
                deleted += 1;
            } else {
                missing.push(id);
            }
        }
        if let Some(ticket) = ticket.filter(|_| deleted > 0) {
            // When the tool returns, no current file holds the text: the journal is rewritten
            // without it and the replaced files are overwritten. One compaction covers the whole call.
            store.core.finish_purge(ticket).map_err(|error| {
                Self::committed_write(
                    error,
                    json!({"deleted": deleted, "missing": missing, "namespace": namespace}),
                )
            })?;
        }
        Ok(ForgetOut { deleted, missing })
    }

    pub fn stats(&self, namespace: &str) -> Res<Value> {
        let store = self.store(namespace)?;
        let security = store.core.security_status();
        let mut stats = json!({
            "namespace": namespace,
            "store_path": store.dir.display().to_string(),
            "memories": store.core.document_count(),
            "embedded_memories": store.core.document_embedding_count(),
            "recall": if self.semantic() { "hybrid lexical and semantic" } else { "lexical (BM25) with metadata filters" },
            "encryption_at_rest": security["encryptionActive"],
            "storage_bytes": dir_size(&store.dir),
            "dimensions": store.core.dimensions(),
            "limits": {
                "max_text_bytes": self.limits.max_text_bytes,
                "max_metadata_bytes": self.limits.max_metadata_bytes,
                "max_tags": self.limits.max_tags,
                "max_top_k": self.limits.max_top_k,
                "max_page": self.limits.max_page,
                "max_export_bytes": self.limits.max_export_bytes,
            },
            "server_version": env!("CARGO_PKG_VERSION"),
        });
        if let Some(beside) = store.core.key_beside_data() {
            let (StoreRoot::Single(root) | StoreRoot::Namespaced(root)) = &self.options.root;
            // Inside the store root counts too: a copy of it then opens the namespace.
            stats["key_beside_data"] =
                (beside || store.core.master_key_within(root) == Some(true)).into();
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{test_limits, TurnItem};

    fn backend(dir: &Path) -> WarmBackend {
        backend_with(dir, false)
    }

    fn backend_with(dir: &Path, read_only: bool) -> WarmBackend {
        WarmBackend::new(
            StoreOptions {
                root: StoreRoot::Namespaced(dir.to_path_buf()),
                dim: 256,
                max_stores: 2,
                encrypt: None,
                plaintext: true,
                master_key_dir: None,
                scrub_every_compaction: false,
                read_only,
                #[cfg(feature = "local-models")]
                stages: None,
                #[cfg(feature = "local-models")]
                embedding_dim: None,
            },
            test_limits(),
        )
    }

    #[cfg(feature = "security")]
    #[test]
    fn a_namespace_key_kept_outside_the_root_is_used_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let keys = tempfile::tempdir().unwrap();
        let backend = |key_dir: Option<&Path>| {
            let options = StoreOptions {
                root: StoreRoot::Namespaced(dir.path().to_path_buf()),
                dim: 256,
                max_stores: 2,
                encrypt: None,
                plaintext: false,
                master_key_dir: key_dir.map(Path::to_path_buf),
                scrub_every_compaction: false,
                read_only: false,
                #[cfg(feature = "local-models")]
                stages: None,
                #[cfg(feature = "local-models")]
                embedding_dim: None,
            };
            WarmBackend::new(options, test_limits())
        };
        let outside = backend(Some(keys.path()));
        put(&outside, "a", "alpha canary", &[]);
        assert_eq!(outside.stats("t").unwrap()["key_beside_data"], false);
        assert!(keys.path().join("t.key").is_file());
        assert!(!dir.path().join("stores/t/master.key").exists());
        drop(outside);
        let reopened = backend(Some(keys.path()));
        assert_eq!(reopened.stats("t").unwrap()["memories"], 1);
        drop(reopened);

        assert!(backend(None).stats("t").is_err());
        assert!(!dir.path().join("stores/t/master.key").exists());

        let beside = backend(None);
        assert_eq!(beside.stats("u").unwrap()["key_beside_data"], true);
    }

    fn put(b: &WarmBackend, id: &str, text: &str, tags: &[&str]) -> RememberOut {
        b.remember(
            "t",
            RememberReq {
                names: Names::default(),
                text: text.into(),
                id: Some(id.into()),
                title: None,
                tags: tags.iter().map(|t| (*t).to_string()).collect(),
                metadata: Map::new(),
                if_version: None,
                create_only: false,
                allow_empty: true,
            },
        )
        .unwrap()
    }

    fn search_req(query: &str, min_score: Option<f64>) -> SearchReq {
        SearchReq {
            follow_links: false,
            query: query.into(),
            k: 10,
            tags: Vec::new(),
            filter: Map::new(),
            min_score,
            lexical_weight: None,
            semantic_weight: None,
            fusion: None,
            roles: None,
            role_weights: None,
        }
    }

    #[test]
    fn a_read_only_backend_runs_beside_the_writer_and_follows_its_commits() {
        let dir = tempfile::tempdir().unwrap();
        let writer = backend(dir.path());
        put(&writer, "a", "first memory", &[]);
        let reader = backend_with(dir.path(), true);
        assert!(reader.get("t", "a").unwrap().is_some());

        put(&writer, "b", "second memory", &[]);
        assert!(
            reader.get("t", "b").unwrap().is_some(),
            "reader did not refresh"
        );
        let hits = reader.search("t", search_req("second", None)).unwrap();
        assert!(hits.iter().any(|hit| hit.memory.id == "b"));

        let error = reader
            .remember(
                "t",
                RememberReq {
                    names: Names::default(),
                    text: "denied".into(),
                    id: Some("c".into()),
                    title: None,
                    tags: Vec::new(),
                    metadata: Map::new(),
                    if_version: None,
                    create_only: false,
                    allow_empty: true,
                },
            )
            .unwrap_err();
        assert_eq!(error.code, "read_only");
        assert!(writer.get("t", "c").unwrap().is_none());

        let missing = reader.get("absent", "a").unwrap_err();
        assert_eq!(missing.code, "store_unavailable");
        assert!(!dir.path().join("stores").join("absent").exists());
    }

    #[test]
    fn min_score_filters_documents_when_regions_merge_in() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        put(
            &b,
            "d1",
            "checkout order policy for the place order button",
            &[],
        );
        let q = "place order button";
        let weak = b.search("t", search_req(q, None)).unwrap();
        assert_eq!(weak.len(), 1);
        let cutoff = weak[0].score * 1.01 + 1e-6;
        b.observe(
            "t",
            json!({"episode": "e1", "step": 0, "url": "http://shop/c", "tree":
                {"role": "RootWebArea", "name": "Checkout", "children": [
                    {"role": "button", "name": "Place order"}]}}),
        )
        .unwrap();
        let hits = b.search("t", search_req(q, Some(cutoff))).unwrap();
        let found: Vec<&str> = hits.iter().map(|h| h.memory.id.as_str()).collect();
        assert!(!found.contains(&"d1"), "{found:?}");
        assert!(
            found.iter().any(|i| i.starts_with("experience:")),
            "{found:?}"
        );
    }

    #[test]
    fn forgetting_an_unknown_episode_creates_no_experience_store() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        put(&b, "d1", "text", &[]);
        let out = b.forget_episode("t", "nope").unwrap();
        assert_eq!(out["deleted"], 0);
        let found = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
            .any(|e| e.file_name().to_string_lossy().starts_with("experience."));
        assert!(!found);
    }

    fn ids(page: &Page) -> Vec<&str> {
        page.memories.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn updating_a_turn_by_id_keeps_its_session_position_and_role() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        let stored = b
            .remember_turns(
                "t",
                TurnsReq {
                    session_id: "s".into(),
                    start_position: 3,
                    turns: vec![TurnItem {
                        role: TurnRole::User,
                        text: "the ferry leaves at noon".into(),
                        metadata: Map::new(),
                    }],
                },
            )
            .unwrap();
        let id = stored.turns[0].id.clone();
        let before = b.get("t", &id).unwrap().unwrap();
        put(&b, &id, "the ferry leaves at one", &[]);
        let after = b.get("t", &id).unwrap().unwrap();
        assert_eq!(after.text, "the ferry leaves at one");
        assert_eq!(after.turn, before.turn);
        let hits = b
            .search(
                "t",
                SearchReq {
                    roles: Some(vec![TurnRole::User]),
                    ..search_req("ferry", None)
                },
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        // A memory that was not a turn does not become one.
        put(&b, "plain", "first", &[]);
        put(&b, "plain", "second", &[]);
        assert!(b.get("t", "plain").unwrap().unwrap().turn.is_none());
    }

    #[test]
    fn text_round_trips_exactly_including_whitespace_and_blank() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        for text in [
            "plain",
            "\n  lead and trail\n\n",
            "inner   gaps\tkept",
            "  \n",
            "",
        ] {
            put(&b, "x", text, &[]);
            assert_eq!(b.get("t", "x").unwrap().unwrap().text, text, "{text:?}");
        }
    }

    #[test]
    fn replace_keeps_created_at_and_changes_version() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        let first = put(&b, "x", "one", &[]);
        let created = b.get("t", "x").unwrap().unwrap().created_at;
        let second = put(&b, "x", "two", &[]);
        assert!(first.created && !second.created);
        assert_ne!(first.version, second.version);
        let m = b.get("t", "x").unwrap().unwrap();
        assert_eq!((m.created_at, m.text.as_str()), (created, "two"));
        assert!(m.updated_at >= created);
    }

    #[test]
    fn compare_and_set_and_create_only() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        let v1 = put(&b, "x", "one", &[]).version;
        let req = |text: &str, if_version: Option<&str>, create_only: bool| RememberReq {
            names: Names::default(),
            text: text.into(),
            id: Some("x".into()),
            title: None,
            tags: vec![],
            metadata: Map::new(),
            if_version: if_version.map(str::to_string),
            create_only,
            allow_empty: false,
        };
        assert_eq!(
            b.remember("t", req("n", None, true)).unwrap_err().code,
            "already_exists"
        );
        let v2 = b
            .remember("t", req("two", Some(&v1), false))
            .unwrap()
            .version;
        let stale = b.remember("t", req("three", Some(&v1), false)).unwrap_err();
        assert_eq!(stale.code, "version_conflict");
        assert_eq!(stale.details.unwrap()["current_version"], v2);
        assert_eq!(b.get("t", "x").unwrap().unwrap().text, "two");
    }

    #[test]
    fn list_pages_by_prefix_and_tag_without_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        for i in 0..7 {
            put(
                &b,
                &format!("a/{i}"),
                "alpha",
                if i % 2 == 0 { &["even"] } else { &[] },
            );
        }
        put(&b, "b/0", "beta", &["even"]);
        let list = |prefix: Option<&str>, tag: Option<&str>, cursor: Option<&str>, limit| {
            b.list(
                "t",
                ListReq {
                    prefix: prefix.map(str::to_string),
                    tag: tag.map(str::to_string),
                    cursor: cursor.map(str::to_string),
                    limit,
                },
            )
            .unwrap()
        };
        let p1 = list(Some("a/"), None, None, 3);
        assert_eq!(ids(&p1), ["a/0", "a/1", "a/2"]);
        let p2 = list(Some("a/"), None, p1.next_cursor.as_deref(), 3);
        assert_eq!(ids(&p2), ["a/3", "a/4", "a/5"]);
        let p3 = list(Some("a/"), None, p2.next_cursor.as_deref(), 3);
        assert_eq!(ids(&p3), ["a/6"]);
        assert!(p3.next_cursor.is_none());
        let exact = list(Some("a/"), None, None, 7);
        assert_eq!(exact.memories.len(), 7);
        assert!(
            exact.next_cursor.is_none(),
            "limit == matches must not invent a next page"
        );
        let even = list(None, Some("even"), None, 10);
        assert_eq!(ids(&even), ["a/0", "a/2", "a/4", "a/6", "b/0"]);
        // A cursor before the prefix does not rewind past it.
        assert_eq!(ids(&list(Some("b/"), None, Some("a/3"), 10)), ["b/0"]);
    }

    #[test]
    fn list_reads_text_only_for_selected_records() {
        let mut failures = Vec::new();
        for scenario in ["lookahead", "tag", "prefix"] {
            let dir = tempfile::tempdir().unwrap();
            let b = backend(dir.path());
            put(&b, "a/first", "healthy alpha", &["keep"]);
            let second = if scenario == "prefix" {
                "b/second"
            } else {
                "a/second"
            };
            let text = "damaged beta";
            put(&b, second, text, &[]);
            let path = dir.path().join("stores/t/documents.text");
            let original = std::fs::read(&path).unwrap();
            let positions: Vec<_> = original
                .windows(text.len())
                .enumerate()
                .filter_map(|(at, bytes)| (bytes == text.as_bytes()).then_some(at))
                .collect();
            assert_eq!(positions.len(), 1);
            let mut damaged = original.clone();
            damaged[positions[0]] ^= 1;
            std::fs::write(&path, &damaged).unwrap();
            let selected = b.get("t", second);
            let result = b.list(
                "t",
                ListReq {
                    prefix: (scenario == "prefix").then(|| "a/".into()),
                    tag: (scenario == "tag").then(|| "keep".into()),
                    limit: if scenario == "lookahead" { 1 } else { 10 },
                    ..ListReq::default()
                },
            );
            let selected_page = b.list(
                "t",
                ListReq {
                    prefix: Some(second.into()),
                    limit: 1,
                    ..ListReq::default()
                },
            );
            std::fs::write(&path, &original).unwrap();
            assert_eq!(selected.unwrap_err().code, "internal");
            assert_eq!(selected_page.unwrap_err().code, "internal");
            match result {
                Ok(page) => {
                    assert_eq!(ids(&page), ["a/first"]);
                    assert_eq!(
                        page.next_cursor.as_deref(),
                        (scenario == "lookahead").then_some("a/first")
                    );
                }
                Err(error) => failures.push(format!("{scenario}: {}", error.message)),
            }
            let repaired = b
                .list(
                    "t",
                    ListReq {
                        limit: 10,
                        ..ListReq::default()
                    },
                )
                .unwrap();
            assert_eq!(ids(&repaired), ["a/first", second]);
            assert_eq!(repaired.memories[1].text, text);
            assert!(repaired.next_cursor.is_none());
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn list_rechecks_tags_and_skips_deleted_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        for id in ["a", "b", "c", "d"] {
            put(&b, id, "original", &["keep"]);
        }
        let req = ListReq {
            tag: Some("keep".into()),
            limit: 1,
            ..ListReq::default()
        };
        let mut reads = Vec::new();
        let page = b
            .list_with("t", req.clone(), |id| {
                reads.push(id.to_string());
                if id == "a" {
                    put(&b, id, "replacement", &[]);
                } else if id == "b" {
                    assert_eq!(
                        b.forget(
                            "t",
                            ForgetReq {
                                ids: vec![id.into()],
                                prefix: None
                            }
                        )
                        .unwrap()
                        .deleted,
                        1
                    );
                }
            })
            .unwrap();
        assert_eq!(reads, ["a", "b", "c"]);
        assert_eq!(ids(&page), ["c"]);
        assert_eq!(page.next_cursor.as_deref(), Some("c"));
        let last = b
            .list(
                "t",
                ListReq {
                    cursor: page.next_cursor,
                    ..req
                },
            )
            .unwrap();
        assert_eq!(ids(&last), ["d"]);
        assert!(last.next_cursor.is_none());
    }

    #[test]
    fn list_keeps_matches_across_metadata_scan_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        for i in 0..=SCAN_PAGE {
            put(
                &b,
                &format!("r/{i:03}"),
                "alpha",
                if i >= SCAN_PAGE - 2 { &["keep"] } else { &[] },
            );
        }
        let expected: Vec<_> = (SCAN_PAGE - 2..=SCAN_PAGE)
            .map(|i| format!("r/{i:03}"))
            .collect();
        for limit in 1..=3 {
            let mut seen = Vec::new();
            let mut cursor = None;
            for _ in 0..3 {
                let page = b
                    .list(
                        "t",
                        ListReq {
                            prefix: Some("r/".into()),
                            tag: Some("keep".into()),
                            cursor,
                            limit,
                        },
                    )
                    .unwrap();
                assert!(!page.memories.is_empty());
                seen.extend(page.memories.into_iter().map(|m| m.id));
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(seen, expected);
            assert!(cursor.is_none());
        }
    }

    #[test]
    fn forget_by_ids_and_prefix_and_search_by_tag() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        put(&b, "n/1", "red apples grow in orchards", &["fruit"]);
        put(&b, "n/2", "green apples are tart", &["fruit", "green"]);
        put(&b, "m/1", "apples in the music store", &[]);
        let search = |tags: &[&str]| {
            b.search(
                "t",
                SearchReq {
                    follow_links: false,
                    query: "apples".into(),
                    k: 5,
                    tags: tags.iter().map(|t| (*t).to_string()).collect(),
                    filter: Map::new(),
                    min_score: None,
                    lexical_weight: None,
                    semantic_weight: None,
                    fusion: None,
                    roles: None,
                    role_weights: None,
                },
            )
            .unwrap()
        };
        assert_eq!(search(&[]).len(), 3);
        assert_eq!(search(&["fruit"]).len(), 2);
        assert_eq!(search(&["fruit", "green"]).len(), 1);
        let out = b
            .forget(
                "t",
                ForgetReq {
                    ids: vec!["m/1".into(), "m/9".into()],
                    prefix: None,
                },
            )
            .unwrap();
        assert_eq!((out.deleted, out.missing), (1, vec!["m/9".to_string()]));
        let out = b
            .forget(
                "t",
                ForgetReq {
                    ids: vec![],
                    prefix: Some("n/".into()),
                },
            )
            .unwrap();
        assert_eq!(out.deleted, 2);
        assert!(search(&[]).is_empty());
        assert_eq!(b.stats("t").unwrap()["memories"], 0);
    }

    #[test]
    fn committed_mutation_errors_keep_reconcile_identity() {
        let error: anyhow::Error = writerslogic_warm::CommittedMutationError {
            effect: "test sidecar",
            source: anyhow::anyhow!("injected post-commit failure"),
        }
        .into();
        let fail = WarmBackend::committed_write(
            error,
            json!({"id": "generated", "version": "v1", "namespace": "t"}),
        );
        assert_eq!(fail.code, "mutation_committed");
        let details = fail.details.unwrap();
        assert_eq!(details["id"], "generated");
        assert_eq!(details["version"], "v1");
        assert_eq!(details["namespace"], "t");

        let uncertain: anyhow::Error = writerslogic_warm::IndeterminateMutationError {
            effect: "journal rollback",
            source: anyhow::anyhow!("injected rollback failure"),
        }
        .into();
        let fail = WarmBackend::committed_write(uncertain, json!({"id": "generated"}));
        assert_eq!(fail.code, "mutation_uncertain");
        assert_eq!(fail.details.unwrap()["id"], "generated");

        let before_commit = WarmBackend::committed_write(
            anyhow::anyhow!("validation failed before commit"),
            json!({"id": "unused"}),
        );
        assert_eq!(before_commit.code, "internal");
        assert!(before_commit.details.is_none());
    }

    #[test]
    fn locked_store_and_store_cap_are_structured_errors() {
        let dir = tempfile::tempdir().unwrap();
        let first = backend(dir.path());
        let one = first.store("one").unwrap();
        let second = backend(dir.path());
        assert_eq!(second.preopen("one").unwrap_err().code, "store_locked");
        let two = first.store("two").unwrap();
        assert_eq!(first.preopen("three").unwrap_err().code, "too_many_stores");
        drop(two);
        first.preopen("three").unwrap();
        assert!(Arc::ptr_eq(&one, &first.store("one").unwrap()));
        drop(one);
        first.preopen("two").unwrap();
    }

    #[test]
    fn opening_a_namespace_does_not_block_an_existing_store() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        b.preopen("ready").unwrap();
        let (started, started_rx) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        let (finished, finished_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let backend = &b;
            let opening = scope.spawn(move || {
                backend
                    .store_with("slow", |path| {
                        started.send(()).unwrap();
                        release_rx.recv().unwrap();
                        backend.open(path)
                    })
                    .map(|_| ())
            });
            started_rx.recv().unwrap();
            scope.spawn(|| {
                finished.send(b.preopen("ready")).unwrap();
            });
            let progress = finished_rx.recv_timeout(std::time::Duration::from_secs(3));
            release.send(()).unwrap();
            opening.join().unwrap().unwrap();
            progress
                .expect("ready namespace blocked behind unrelated initialization")
                .unwrap();
        });
    }

    #[test]
    fn concurrent_namespace_open_has_one_initializer_and_failure_is_retryable() {
        let dir = tempfile::tempdir().unwrap();
        let b = backend(dir.path());
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let barrier = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let open = || {
                barrier.wait();
                b.store_with("same", |path| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    b.open(path)
                })
                .unwrap()
            };
            let a = scope.spawn(open);
            let c = scope.spawn(open);
            barrier.wait();
            assert!(Arc::ptr_eq(&a.join().unwrap(), &c.join().unwrap()));
        });
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(b
            .store_with("failed", |_| Err(Fail::internal("injected failure")))
            .is_err());
        b.preopen("failed").unwrap();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.store_with("panic", |_| panic!("injected unwind"))
        }));
        assert!(panic.is_err());
        b.preopen("panic").unwrap();
    }

    #[test]
    fn data_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = backend(dir.path());
            put(&b, "keep", "durable fact about glaciers", &["geo"]);
            b.flush_all();
        }
        let b = backend(dir.path());
        let m = b.get("t", "keep").unwrap().unwrap();
        assert_eq!(
            (m.text.as_str(), m.tags.clone()),
            ("durable fact about glaciers", vec!["geo".to_string()])
        );
    }
}
