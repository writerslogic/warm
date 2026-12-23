// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//! Tool definitions and handlers. Handlers parse strictly (unknown fields are errors), validate
//! against `Limits`, and call only the `WarmBackend` methods.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use writerslogic_warm::core::memory_api::{Dedupe, RecallOrder, RoleWeights, TurnRole};

use crate::memory::{
    preview, Fail, ForgetReq, Limits, ListReq, Memory, PackArgs, RememberReq, Res, SearchReq,
    TurnItem, TurnsReq, MAX_SESSION_BYTES, MAX_TURNS,
};
use crate::store::WarmBackend;

pub const ALL_TOOLS: [&str; 8] = [
    "remember", "recall", "search", "get", "forget", "list", "stats", "export",
];
const WRITE_TOOLS: [&str; 2] = ["remember", "forget"];

pub fn requires_write(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}
const LIST_PREVIEW_CHARS: usize = 240;

/// Which tools are exposed and how namespaces are chosen.
#[derive(Clone)]
pub struct Exposure {
    pub enabled: BTreeSet<&'static str>,
    pub namespace_arg: bool,
    pub default_namespace: String,
}

impl Exposure {
    pub fn new(
        requested: &[String],
        read_only: bool,
        namespace_arg: bool,
        default_namespace: String,
    ) -> Result<Self, String> {
        let mut enabled: BTreeSet<&'static str> = if requested.is_empty() {
            ALL_TOOLS.into_iter().collect()
        } else {
            let mut set = BTreeSet::new();
            for name in requested {
                let known = ALL_TOOLS
                    .iter()
                    .find(|t| **t == name.trim())
                    .ok_or_else(|| {
                        format!(
                            "unknown tool {name:?}; known tools: {}",
                            ALL_TOOLS.join(", ")
                        )
                    })?;
                set.insert(*known);
            }
            set
        };
        if read_only {
            enabled.retain(|t| !WRITE_TOOLS.contains(t));
        }
        if enabled.is_empty() {
            return Err("no tools remain enabled".into());
        }
        Ok(Self {
            enabled,
            namespace_arg,
            default_namespace,
        })
    }

    pub fn resolve_namespace(&self, requested: Option<&str>) -> Res<String> {
        match requested {
            None => Ok(self.default_namespace.clone()),
            Some(ns) if !self.namespace_arg => Err(Fail::new(
                "forbidden",
                "this server does not accept a namespace argument",
            )
            .with(json!({"namespace": ns}))),
            Some(ns) if crate::config::valid_namespace(ns) => Ok(ns.to_string()),
            Some(_) => Err(Fail::invalid(
                "namespace is 1 to 64 characters of [a-z0-9_-]",
            )),
        }
    }
}

fn schema(exposure: &Exposure, mut properties: Value, required: &[&str]) -> Value {
    if exposure.namespace_arg {
        properties["namespace"] = json!({
            "type": "string",
            "description": "Store to use; omit for the server's default. 1 to 64 characters of [a-z0-9_-].",
            "pattern": "^[a-z0-9_-]{1,64}$"
        });
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn output_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn memory_schema() -> Value {
    output_schema(
        json!({
            "id": {"type": "string", "description": "Stable memory id."},
            "text": {"type": "string", "description": "Full content, or a preview when `text_truncated` is true."},
            "text_truncated": {"type": "boolean", "description": "Whether text is a preview."},
            "bytes": {"type": "integer", "description": "Length of the full text in UTF-8 bytes."},
            "title": {"type": "string", "description": "Optional display title."},
            "tags": {"type": "array", "items": {"type": "string"}, "description": "Labels attached to the memory."},
            "metadata": {"type": "object", "description": "Stored user metadata.", "additionalProperties": true},
            "created_at": {"type": "integer", "description": "Creation time in Unix milliseconds."},
            "updated_at": {"type": "integer", "description": "Last update time in Unix milliseconds."},
            "version": {"type": "string", "description": "Pass to `remember.if_version` for a conditional update."},
            "derived_from": {"type": "array", "items": {"type": "string"}, "description": "Present for a memory derived from others."},
            "turn": {"type": "object", "description": "Present for a conversation turn.", "properties": {
                "session_id": {"type": "string"},
                "position": {"type": "integer"},
                "role": {"type": "string", "enum": ["user", "assistant", "system", "tool"]}
            }, "required": ["session_id", "position", "role"], "additionalProperties": false}
        }),
        &[
            "id",
            "text",
            "bytes",
            "tags",
            "metadata",
            "created_at",
            "updated_at",
            "version",
        ],
    )
}

fn hit_schema() -> Value {
    output_schema(
        json!({
            "memory": memory_schema(),
            "score": {"type": "number", "description": "Relative combined rank score, not a probability."},
            "lexical_score": {"type": "number", "description": "Lexical ranking contribution."},
            "semantic_score": {"type": "number", "description": "Semantic ranking contribution when a model is configured."},
            "packed": output_schema(json!({
                "tokens": {"type": "integer", "description": "Estimated tokens of the returned text."},
                "passage": output_schema(json!({
                    "start_byte": {"type": "integer"}, "end_byte": {"type": "integer"},
                    "start_utf16": {"type": "integer"}, "end_utf16": {"type": "integer"},
                    "start_char": {"type": "integer"}, "end_char": {"type": "integer"}
                }), &["start_byte", "end_byte", "start_utf16", "end_utf16", "start_char", "end_char"]),
                "neighbor_of": {"type": "string"},
                "reason": {"type": "string", "description": "Why it was included, with `explain`."}
            }), &["tokens"])
        }),
        &["memory", "score", "lexical_score"],
    )
}

/// Tool descriptors, serialized as MCP `Tool` objects.
pub fn definitions(exposure: &Exposure, limits: &Limits) -> Vec<Value> {
    let tags = json!({"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 64},
        "maxItems": limits.max_tags, "description": "Labels; filters match memories carrying every listed tag."});
    let filter = json!({"type": "object", "description": "Exact-match filter on top-level metadata keys.",
        "additionalProperties": true});
    let roles = json!({"type": "array", "items": {"type": "string", "enum": ["user", "assistant", "system", "tool"]},
        "minItems": 1, "maxItems": 4, "uniqueItems": true,
        "description": "Only conversation turns spoken by one of these roles."});
    let weight = json!({"type": "number", "minimum": 0, "maximum": 4});
    let role_weights = json!({"type": "object", "description": "Multiply turn scores by role, within the ranked candidates.",
        "properties": {"user": weight, "assistant": weight, "system": weight, "tool": weight},
        "additionalProperties": false});
    let mut remembered = output_schema(
        json!({
            "id": {"type": "string", "description": "Id of the stored memory."},
            "version": {"type": "string", "description": "New version for a later conditional update."},
            "created": {"type": "boolean", "description": "True when this call created an id."},
            "bytes": {"type": "integer", "description": "Stored text size in UTF-8 bytes."},
            "turns": {"type": "array", "description": "One record per turn, in order, when `turns` was sent.", "items": output_schema(json!({
                "id": {"type": "string"},
                "version": {"type": "string"},
                "created": {"type": "boolean"},
                "bytes": {"type": "integer"}
            }), &["id", "version", "created", "bytes"])},
            "namespace": {"type": "string", "description": "Store namespace used for the write."}
        }),
        &["namespace"],
    );
    remembered["anyOf"] =
        json!([{"required": ["id", "version", "created", "bytes"]}, {"required": ["turns"]}]);
    let all = vec![
        json!({
            "name": "remember",
            "title": "Store memory",
            "description": "Store a durable fact, decision or preference; use `recall` to find one instead. Omit `id` to create a memory; an existing `id` replaces its text, title, tags and metadata, clearing optional fields you omit. A conversation turn keeps its session, position and role. Use `if_version` with a known id to reject concurrent changes, or `create_only` to reject overwrites.",
            "inputSchema": schema(exposure, json!({
                "text": {"type": "string", "maxLength": limits.max_text_bytes, "description": "UTF-8 memory content; must be nonblank unless `allow_empty` is true. The server also enforces a byte limit and a 4,096-word limit."},
                "id": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Stable id; replaces an existing memory with this id."},
                "title": {"type": "string", "maxLength": 256, "description": "Optional display title; does not change the id."},
                "tags": tags,
                "metadata": {"type": "object", "description": format!("Arbitrary JSON object; keys starting with {:?} are reserved.", crate::memory::RESERVED), "additionalProperties": true},
                "if_version": {"type": "string", "description": "Version from `remember` or `get`; write only if the stored version still matches. Cannot combine with `create_only`."},
                "create_only": {"type": "boolean", "default": false, "description": "Reject the write if the chosen id already exists; cannot combine with `if_version`."},
                "allow_empty": {"type": "boolean", "default": false, "description": "Permit blank text for file-like use; otherwise blank text is rejected."},
                "derived_from": {"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 256}, "maxItems": 256, "description": "Ids of stored memories this one was made from, for example a summary's sources. `forget` with `include_derived` removes it with any of them. Like the other optional fields, omitted on an update it is cleared."},
                "session_id": {"type": "string", "minLength": 1, "maxLength": MAX_SESSION_BYTES, "description": "Conversation that `turns` belong to."},
                "start_position": {"type": "integer", "minimum": 0, "maximum": u32::MAX, "default": 0, "description": "Position of the first turn in its conversation."},
                "turns": {"type": "array", "minItems": 1, "maxItems": MAX_TURNS, "description": "Instead of `text`: consecutive turns of one conversation, stored together or not at all. Sending the same turns again stores nothing; other content at a stored position is rejected.", "items": {"type": "object", "properties": {
                    "role": {"type": "string", "enum": ["user", "assistant", "system", "tool"]},
                    "text": {"type": "string", "maxLength": limits.max_text_bytes},
                    "metadata": {"type": "object", "additionalProperties": true}
                }, "required": ["role", "text"], "additionalProperties": false}},
                "observation": {"type": "object", "description": "Instead of `text`: one step of an agent trajectory, {episode, step, tree, url?, action?, goal?, outcome?}, where `tree` is a nested {role, name, props?, handle?, children?} accessibility tree. It is stored by the experience core and found by `recall` as a region of a page, with the episodes and steps where it occurred. Bounded in depth, nodes and bytes.", "additionalProperties": true}
            }), &[]),
            "outputSchema": remembered,
            "annotations": {"title": "Store memory", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        }),
        json!({
            "name": "recall",
            "title": "Recall matching memories",
            "description": "Retrieve full memories ranked for a natural-language question. `tags` require every listed label, and `min_score` drops low relative-score matches; use `search` for exact metadata-key filters, custom ranking weights or fusion, or text previews instead of full memories. Read-only; ranking is lexical by default, with semantic ranking when a model is configured.",
            "inputSchema": schema(exposure, json!({
                "query": {"type": "string", "minLength": 1, "maxLength": 4096, "description": "Natural-language question or phrase to match against stored memories; nonblank, at most 4,096 UTF-8 bytes."},
                "k": {"type": "integer", "minimum": 1, "maximum": limits.max_top_k, "default": 5, "description": "Maximum number of ranked memories to return."},
                "tags": tags,
                "min_score": {"type": "number", "minimum": 0, "maximum": 1, "description": "Drop hits below this relative rank score (0 to 1); this is not a probability."},
                "roles": roles,
                "role_weights": role_weights,
                "token_budget": {"type": "integer", "minimum": 1, "maximum": 200000, "description": "Fill up to this many estimated tokens of text instead of returning `k` results; `k` then only caps them."},
                "passage_tokens": {"type": "integer", "minimum": 32, "maximum": 8192, "default": 1024, "description": "With `token_budget`: longer memories are returned as their best matching passage."},
                "dedupe": {"anyOf": [{"type": "boolean"}, {"type": "string", "enum": ["similar"]}], "default": true, "description": "With `token_budget`: `true` leaves out texts equal after whitespace, case and a final period are normalized; `similar` also leaves out nearly the same words and can drop a memory that differs in one, such as a name or a weekday."},
                "neighbors": {"type": "boolean", "default": false, "description": "With `token_budget`: add the turns directly before and after included turns while budget remains. None are added under a positive `min_score`."},
                "explain": {"type": "boolean", "default": false, "description": "With `token_budget`: give each result the reason it was included and list what was cut."},
                "order": {"type": "string", "enum": ["relevance", "chronological"], "default": "relevance", "description": "Order of the results; chronological is by creation time."}
            }), &["query"]),
            "outputSchema": output_schema(json!({
                "count": {"type": "integer", "description": "Number of returned hits."},
                "results": {"type": "array", "items": hit_schema(), "description": "Ranked hits with full memory text, or passages under `token_budget`."},
                "packing": output_schema(json!({
                    "token_budget": {"type": "integer"},
                    "tokens_used": {"type": "integer"},
                    "estimator": {"type": "string"},
                    "candidates": {"type": "integer"},
                    "coverage": {"type": "number", "description": "Share of the query words' weight found in the best single result; not a confidence."},
                    "top_semantic_score": {"type": "number"},
                    "cut": {"type": "array", "description": "What was left out, with `explain`.", "items": output_schema(json!({
                        "id": {"type": "string"},
                        "reason": {"type": "string"},
                        "tokens": {"type": "integer"},
                        "duplicate_of": {"type": "string"}
                    }), &["id", "reason", "tokens"])}
                }), &["token_budget", "tokens_used", "estimator", "candidates"])
            }), &["count", "results"]),
            "annotations": {"title": "Recall matching memories", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "search",
            "title": "Search memory with filters",
            "description": "Find memories with metadata filters or ranking controls; use `recall` for simpler full-text answers. Read-only. Results contain text previews and relative ranking scores, not probabilities; use `get` to read a result in full. Semantic scores require a configured model.",
            "inputSchema": schema(exposure, json!({
                "query": {"type": "string", "minLength": 1, "maxLength": 4096, "description": "Natural-language phrase to match against stored memories; nonblank, at most 4,096 UTF-8 bytes."},
                "k": {"type": "integer", "minimum": 1, "maximum": limits.max_top_k, "default": 10, "description": "Maximum number of ranked previews to return."},
                "tags": tags,
                "filter": filter,
                "min_score": {"type": "number", "minimum": 0, "maximum": 1, "description": "Drop hits below this relative rank score (0 to 1); this is not a probability."},
                "lexical_weight": {"type": "number", "minimum": 0, "maximum": 100, "description": "Weight for lexical BM25 ranking before fusion, from 0 to 100."},
                "semantic_weight": {"type": "number", "minimum": 0, "maximum": 100, "description": "Weight for model-based semantic ranking before fusion, from 0 to 100; requires a configured model."},
                "fusion": {"type": "string", "enum": ["blend", "rrf"], "description": "How to combine lexical and semantic ranks: weighted score blend or reciprocal rank fusion."},
                "roles": roles,
                "role_weights": role_weights
            }), &["query"]),
            "outputSchema": output_schema(json!({
                "count": {"type": "integer", "description": "Number of returned hits."},
                "results": {"type": "array", "items": hit_schema(), "description": "Ranked hits with text previews and score details."}
            }), &["count", "results"]),
            "annotations": {"title": "Search memory with filters", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "get",
            "title": "Get memory",
            "description": "Read one known memory id in full, including tags, metadata and version. Use an id from `list` or `search`; use `recall` when only a natural-language question is known. Read-only; an unknown id returns an error.",
            "inputSchema": schema(exposure, json!({"id": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Exact id of the memory to read, as returned by `remember`, `list` or `search`."}}), &["id"]),
            "outputSchema": output_schema(json!({
                "memory": memory_schema()
            }), &["memory"]),
            "annotations": {"title": "Get memory", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "forget",
            "title": "Delete memories",
            "description": "Delete memories from the active store by exact id(s) or id prefix; use `remember` to update content instead. Deletion has no undo: inspect prefix matches with `list` first and set `confirm: true` for prefix deletion. Exact ids and a prefix cannot be combined, and a batch failure may leave earlier ids deleted.",
            "inputSchema": schema(exposure, json!({
                "id": {"type": "string", "minLength": 1, "maxLength": 256, "description": "One exact memory id to delete; cannot combine with `prefix`."},
                "ids": {"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 256}, "maxItems": limits.max_forget, "description": "Exact memory ids to delete in one call; cannot combine with `prefix`."},
                "prefix": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Delete every id starting with this prefix; use `list` with the same prefix first."},
                "confirm": {"type": "boolean", "description": "Set true to authorize prefix deletion; exact ids do not need it."},
                "include_derived": {"type": "boolean", "default": false, "description": "Also delete every memory derived from a deleted one (see `remember.derived_from`)."},
                "include_predecessors": {"type": "boolean", "default": false, "description": "Also delete every earlier version a deleted memory superseded, so that none becomes current again."},
                "residual_check": {"type": "boolean", "default": false, "description": "Report surviving memories that still hold distinctive words of the deleted text. Reads every memory."},
                "episode": {"type": "string", "minLength": 1, "maxLength": 256, "description": "Remove every observation step of this episode (see `remember.observation`); cannot combine with ids or `prefix`. The text is scrubbed from the snapshot and journal before the call returns."}
            }), &[]),
            "outputSchema": output_schema(json!({
                "deleted": {"type": "integer", "description": "Number of memories deleted."},
                "missing": {"type": "array", "items": {"type": "string"}, "description": "Requested ids that were not present."},
                "revived": {"type": "array", "items": {"type": "string"}, "description": "Facts that are current again because what superseded them was deleted."},
                "derived_kept": {"type": "array", "items": {"type": "string"}, "description": "Surviving memories derived from a deleted one; they may repeat it."},
                "residual": {"type": "array", "items": {"type": "string"}, "description": "With `residual_check`: surviving memories holding distinctive words of the deleted text, at most 100."},
                "residual_truncated": {"type": "boolean", "description": "The residual check reached a limit and its list is incomplete."}
            }), &["deleted", "missing"]),
            "annotations": {"title": "Delete memories", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "list",
            "title": "List memories",
            "description": "Browse memories in id order, optionally limited by id prefix or tag; use `search` for relevance ranking. Read-only. Returns text previews unless `full` is true; pass `next_cursor` as `cursor` to continue.",
            "inputSchema": schema(exposure, json!({
                "prefix": {"type": "string", "maxLength": 256, "description": "Include only memory ids starting with this prefix."},
                "tag": {"type": "string", "minLength": 1, "maxLength": 64, "description": "Include only memories carrying this tag."},
                "cursor": {"type": "string", "maxLength": 256, "description": "`next_cursor` of the previous page."},
                "limit": {"type": "integer", "minimum": 1, "maximum": limits.max_page, "default": 50, "description": "Maximum memories in this page."},
                "full": {"type": "boolean", "default": false, "description": "Return full text instead of a 240-character preview."}
            }), &[]),
            "outputSchema": output_schema(json!({
                "count": {"type": "integer", "description": "Number of memories in this page."},
                "memories": {"type": "array", "items": memory_schema(), "description": "Memories in id order, with full text or previews."},
                "next_cursor": {"type": ["string", "null"], "description": "Pass a string value as `cursor` to continue; null ends the listing."}
            }), &["count", "memories", "next_cursor"]),
            "annotations": {"title": "List memories", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "stats",
            "title": "Store statistics",
            "description": "Inspect store counts, recall mode, encryption status, storage size and active limits without reading memory contents. Read-only; use `list` to inspect stored memories.",
            "inputSchema": schema(exposure, json!({}), &[]),
            "outputSchema": output_schema(json!({
                "namespace": {"type": "string", "description": "Store namespace being inspected."},
                "store_path": {"type": "string", "description": "Local filesystem path of the store."},
                "memories": {"type": "integer", "description": "Number of stored memories."},
                "embedded_memories": {"type": "integer", "description": "Memories with a semantic embedding."},
                "recall": {"type": "string", "description": "Active lexical or hybrid recall mode."},
                "encryption_at_rest": {"type": "boolean", "description": "Whether the store is encrypted at rest."},
                "storage_bytes": {"type": "integer", "description": "Approximate local store size in bytes."},
                "dimensions": {"type": "integer", "description": "Configured vector dimensions."},
                "limits": {"type": "object", "description": "Active text, metadata, tag, result and export caps.", "additionalProperties": {"type": "integer"}},
                "server_version": {"type": "string", "description": "Version of the core server binary."}
            }), &["namespace", "store_path", "memories", "embedded_memories", "recall", "encryption_at_rest", "storage_bytes", "dimensions", "limits", "server_version"]),
            "annotations": {"title": "Store statistics", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
        json!({
            "name": "export",
            "title": "Export memory contents",
            "description": "Export a portable copy of many memories as JSON, JSONL or Markdown. Use `get` for one known memory, `recall` or `search` to find matches, and `list` for short previews. The text payload is capped by the export byte limit; pass `next_cursor` as `cursor` for more. If the first memory cannot fit, returns too_large; retrieve it with `get` or raise the export cap. Pages read the live store, so concurrent writes can change later pages.",
            "inputSchema": schema(exposure, json!({
                "format": {"type": "string", "enum": ["json", "jsonl", "markdown"], "default": "json", "description": "Serialization of the returned text payload."},
                "prefix": {"type": "string", "maxLength": 256, "description": "Include only memory ids starting with this prefix."},
                "tag": {"type": "string", "minLength": 1, "maxLength": 64, "description": "Include only memories carrying this tag."},
                "cursor": {"type": "string", "maxLength": 256, "description": "`next_cursor` from the previous export segment."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 10000, "default": 1000, "description": "Maximum memories in this export segment, also bounded by the server's byte limit."}
            }), &[]),
            "outputSchema": output_schema(json!({
                "format": {"type": "string", "description": "Serialization used for the text payload."},
                "count": {"type": "integer", "description": "Number of exported memories in this segment."},
                "bytes": {"type": "integer", "description": "Size of the returned text payload in bytes."},
                "next_cursor": {"type": ["string", "null"], "description": "Pass a string value as `cursor` for the next segment; null ends the export."}
            }), &["format", "count", "bytes", "next_cursor"]),
            "annotations": {"title": "Export memory contents", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        }),
    ];
    all.into_iter()
        .filter(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| exposure.enabled.contains(n))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RememberArgs {
    text: Option<String>,
    /// A tree-structured observation (`episode`, `step`, `tree`, optional `url`, `action`,
    /// `goal`, `outcome`), stored by the experience core instead of as a text memory.
    observation: Option<Value>,
    id: Option<String>,
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    metadata: Map<String, Value>,
    if_version: Option<String>,
    #[serde(default)]
    create_only: bool,
    #[serde(default)]
    allow_empty: bool,
    #[serde(default)]
    derived_from: Vec<String>,
    /// The conversation `turns` belong to.
    session_id: Option<String>,
    start_position: Option<u32>,
    /// Consecutive turns, stored instead of `text`.
    turns: Option<Vec<TurnItem>>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallArgs {
    query: String,
    k: Option<usize>,
    #[serde(default)]
    tags: Vec<String>,
    min_score: Option<f64>,
    roles: Option<Vec<TurnRole>>,
    role_weights: Option<RoleWeights>,
    token_budget: Option<u32>,
    passage_tokens: Option<u32>,
    dedupe: Option<Dedupe>,
    neighbors: Option<bool>,
    #[serde(default)]
    explain: bool,
    order: Option<RecallOrder>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
    k: Option<usize>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    filter: Map<String, Value>,
    min_score: Option<f64>,
    lexical_weight: Option<f64>,
    semantic_weight: Option<f64>,
    fusion: Option<String>,
    roles: Option<Vec<TurnRole>>,
    role_weights: Option<RoleWeights>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetArgs {
    id: String,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetArgs {
    /// An episode of observations to remove with everything only it held.
    episode: Option<String>,
    id: Option<String>,
    #[serde(default)]
    ids: Vec<String>,
    prefix: Option<String>,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    include_derived: bool,
    #[serde(default)]
    include_predecessors: bool,
    #[serde(default)]
    residual_check: bool,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    prefix: Option<String>,
    tag: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    #[serde(default)]
    full: bool,
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatsArgs {
    namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    format: Option<String>,
    prefix: Option<String>,
    tag: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    namespace: Option<String>,
}

/// The result of a successful call: structured data plus optional text for the client to show.
pub struct Output {
    pub structured: Value,
    pub text: Option<String>,
}

impl Output {
    fn data(structured: Value) -> Self {
        Self {
            structured,
            text: None,
        }
    }
}

fn parse<T: for<'de> Deserialize<'de>>(arguments: Option<Map<String, Value>>) -> Res<T> {
    serde_json::from_value(Value::Object(arguments.unwrap_or_default()))
        .map_err(|e| Fail::invalid(format!("invalid arguments: {e}")))
}

pub fn memory_json(memory: &Memory) -> Value {
    serde_json::to_value(memory).unwrap_or(Value::Null)
}

/// Runs one tool call. Blocking: callers run it on a blocking thread.
pub fn call(
    backend: &WarmBackend,
    exposure: &Exposure,
    limits: &Limits,
    name: &str,
    arguments: Option<Map<String, Value>>,
) -> Res<Output> {
    if !exposure.enabled.contains(name) {
        return Err(Fail::new(
            "unknown_tool",
            format!("tool {name:?} is not available on this server"),
        ));
    }
    match name {
        "remember" => {
            let a: RememberArgs = parse(arguments)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            if let Some(turns) = a.turns {
                if a.text.is_some()
                    || a.observation.is_some()
                    || a.id.is_some()
                    || a.title.is_some()
                    || !a.tags.is_empty()
                    || !a.metadata.is_empty()
                    || a.if_version.is_some()
                    || a.create_only
                    || a.allow_empty
                    || !a.derived_from.is_empty()
                {
                    return Err(Fail::invalid(
                        "turns combine only with session_id, start_position and namespace",
                    ));
                }
                let req = TurnsReq {
                    session_id: a
                        .session_id
                        .ok_or_else(|| Fail::invalid("turns need `session_id`"))?,
                    start_position: a.start_position.unwrap_or(0),
                    turns,
                };
                req.validate(limits)?;
                let out = backend.remember_turns(&ns, req)?;
                return Ok(Output::data(serde_json::to_value(out).unwrap_or_default()));
            }
            if a.session_id.is_some() || a.start_position.is_some() {
                return Err(Fail::invalid(
                    "session_id and start_position go with `turns`",
                ));
            }
            if let Some(observation) = a.observation {
                if a.text.is_some()
                    || a.id.is_some()
                    || a.title.is_some()
                    || !a.tags.is_empty()
                    || !a.derived_from.is_empty()
                {
                    return Err(Fail::invalid(
                        "an observation cannot combine with text, id, title or tags",
                    ));
                }
                let out = backend.observe(&ns, observation)?;
                return Ok(Output::data(out));
            }
            let text = a
                .text
                .ok_or_else(|| Fail::invalid("remember needs `text` or `observation`"))?;
            let req = RememberReq {
                text,
                id: a.id,
                title: a.title,
                tags: a.tags,
                metadata: a.metadata,
                if_version: a.if_version,
                create_only: a.create_only,
                allow_empty: a.allow_empty,
                derived_from: a.derived_from,
            };
            req.validate(limits)?;
            let out = backend.remember(&ns, req)?;
            Ok(Output::data(serde_json::to_value(out).unwrap_or_default()))
        }
        "recall" | "search" => {
            let is_recall = name == "recall";
            let (ns, req, pack) = if is_recall {
                let a: RecallArgs = parse(arguments)?;
                let pack = PackArgs {
                    token_budget: a.token_budget,
                    passage_tokens: a.passage_tokens,
                    dedupe: a.dedupe,
                    neighbors: a.neighbors,
                    order: a.order,
                    explain: a.explain,
                    limit: Some(a.k.unwrap_or(limits.max_top_k)),
                };
                // A budgeted recall has no default `k`; `req.k` is replaced by the pool.
                let default_k = if pack.token_budget.is_some() { 1 } else { 5 };
                (
                    exposure.resolve_namespace(a.namespace.as_deref())?,
                    SearchReq {
                        query: a.query,
                        k: a.k.unwrap_or(default_k),
                        tags: a.tags,
                        filter: Map::new(),
                        min_score: a.min_score,
                        lexical_weight: None,
                        semantic_weight: None,
                        fusion: None,
                        roles: a.roles,
                        role_weights: a.role_weights,
                    },
                    Some(pack),
                )
            } else {
                let a: SearchArgs = parse(arguments)?;
                (
                    exposure.resolve_namespace(a.namespace.as_deref())?,
                    SearchReq {
                        query: a.query,
                        k: a.k.unwrap_or(10),
                        tags: a.tags,
                        filter: a.filter,
                        min_score: a.min_score,
                        lexical_weight: a.lexical_weight,
                        semantic_weight: a.semantic_weight,
                        fusion: a.fusion,
                        roles: a.roles,
                        role_weights: a.role_weights,
                    },
                    None,
                )
            };
            req.validate(limits)?;
            let (hits, packing) = match &pack {
                Some(pack) => {
                    pack.validate(limits)?;
                    backend.recall_packed(&ns, req, pack)?
                }
                None => (backend.search(&ns, req)?, None),
            };
            let results: Vec<Value> = hits
                .iter()
                .map(|h| {
                    let mut value = serde_json::to_value(h).unwrap_or_default();
                    if !is_recall {
                        let (text, truncated) = preview(&h.memory.text, LIST_PREVIEW_CHARS);
                        value["memory"]["text"] = json!(text);
                        value["memory"]["text_truncated"] = json!(truncated);
                    }
                    value
                })
                .collect();
            let mut out = json!({"count": results.len(), "results": results});
            if let Some(packing) = packing {
                out["packing"] = packing;
            }
            Ok(Output::data(out))
        }
        "get" => {
            let a: GetArgs = parse(arguments)?;
            crate::memory::validate_id(&a.id)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            let memory = backend
                .get(&ns, &a.id)?
                .ok_or_else(|| Fail::not_found(&a.id))?;
            Ok(Output::data(json!({"memory": memory_json(&memory)})))
        }
        "forget" => {
            let a: ForgetArgs = parse(arguments)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            if let Some(episode) = &a.episode {
                if !a.ids.is_empty() || a.id.is_some() || a.prefix.is_some() {
                    return Err(Fail::invalid(
                        "episode cannot combine with id, ids or prefix",
                    ));
                }
                if a.include_derived || a.include_predecessors || a.residual_check {
                    return Err(Fail::invalid(
                        "an episode has no lineage: include_derived, include_predecessors and residual_check apply to memories",
                    ));
                }
                let out = backend.forget_episode(&ns, episode)?;
                return Ok(Output::data(out));
            }
            let mut ids = a.ids;
            ids.extend(a.id);
            if a.prefix.is_some() && !a.confirm {
                return Err(Fail::invalid(
                    "deleting by prefix needs confirm: true; call `list` with the prefix first to see what matches",
                ));
            }
            let req = ForgetReq {
                ids,
                prefix: a.prefix,
                include_derived: a.include_derived,
                include_predecessors: a.include_predecessors,
                residual_check: a.residual_check,
            };
            req.validate(limits)?;
            let out = backend.forget(&ns, req)?;
            Ok(Output::data(serde_json::to_value(out).unwrap_or_default()))
        }
        "list" => {
            let a: ListArgs = parse(arguments)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            let req = ListReq {
                prefix: a.prefix,
                tag: a.tag,
                cursor: a.cursor,
                limit: a.limit.unwrap_or(50),
            };
            req.validate(limits)?;
            let page = backend.list(&ns, req)?;
            let memories: Vec<Value> = page
                .memories
                .iter()
                .map(|m| {
                    let mut value = memory_json(m);
                    if !a.full {
                        let (text, truncated) = preview(&m.text, LIST_PREVIEW_CHARS);
                        value["text"] = json!(text);
                        value["text_truncated"] = json!(truncated);
                    }
                    value
                })
                .collect();
            Ok(Output::data(json!({
                "count": memories.len(),
                "memories": memories,
                "next_cursor": page.next_cursor,
            })))
        }
        "stats" => {
            let a: StatsArgs = parse(arguments)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            Ok(Output::data(backend.stats(&ns)?))
        }
        "export" => {
            let a: ExportArgs = parse(arguments)?;
            let ns = exposure.resolve_namespace(a.namespace.as_deref())?;
            export(backend, limits, &ns, a)
        }
        other => Err(Fail::new(
            "unknown_tool",
            format!("tool {other:?} is not available on this server"),
        )),
    }
}

fn export(backend: &WarmBackend, limits: &Limits, ns: &str, a: ExportArgs) -> Res<Output> {
    let format = a.format.as_deref().unwrap_or("json");
    if !["json", "jsonl", "markdown"].contains(&format) {
        return Err(Fail::invalid("format must be json, jsonl or markdown"));
    }
    let wanted = a.limit.unwrap_or(1000);
    if !(1..=10_000).contains(&wanted) {
        return Err(Fail::invalid("limit must be 1..=10000"));
    }
    let mut cursor = a.cursor;
    let mut count = 0;
    let mut last_id = None;
    let mut payload = if format == "json" {
        "[".into()
    } else {
        String::new()
    };
    let closing_bytes = usize::from(format == "json");
    let mut next_cursor = None;
    'pages: loop {
        let req = ListReq {
            prefix: a.prefix.clone(),
            tag: a.tag.clone(),
            cursor: cursor.clone(),
            limit: limits.max_page.min(wanted - count).max(1),
        };
        req.validate(limits)?;
        let page = backend.list(ns, req)?;
        for memory in page.memories {
            let piece = match format {
                "markdown" => markdown_entry(&memory),
                _ => serde_json::to_string(&memory_json(&memory)).map_err(Fail::internal)?,
            };
            let required = payload
                .len()
                .checked_add(usize::from(count > 0))
                .and_then(|bytes| bytes.checked_add(piece.len()))
                .and_then(|bytes| bytes.checked_add(closing_bytes))
                .ok_or_else(|| {
                    Fail::new(
                        "too_large",
                        "export payload size exceeds addressable memory",
                    )
                })?;
            if required > limits.max_export_bytes {
                if count == 0 {
                    return Err(Fail::new(
                        "too_large",
                        "memory cannot fit the export byte limit; use `get` or raise --max-export-bytes",
                    ).with(json!({
                        "id": memory.id,
                        "required_bytes": required,
                        "max_export_bytes": limits.max_export_bytes,
                    })));
                }
                next_cursor = last_id;
                break 'pages;
            }
            if count > 0 {
                payload.push(if format == "json" { ',' } else { '\n' });
            }
            payload.push_str(&piece);
            count += 1;
            last_id = Some(memory.id);
            if count == wanted {
                next_cursor = page.next_cursor;
                break 'pages;
            }
        }
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    if format == "json" {
        payload.push(']');
    }
    Ok(Output {
        structured: json!({
            "format": format,
            "count": count,
            "bytes": payload.len(),
            "next_cursor": next_cursor,
        }),
        text: Some(payload),
    })
}

fn markdown_entry(m: &Memory) -> String {
    let heading = m.title.as_deref().unwrap_or(&m.id);
    let mut out = format!(
        "## {heading}\n\n- id: `{}`\n- version: `{}`\n",
        m.id, m.version
    );
    if !m.tags.is_empty() {
        let _ = writeln!(out, "- tags: {}", m.tags.join(", "));
    }
    if !m.metadata.is_empty() {
        let _ = writeln!(
            out,
            "- metadata: `{}`",
            serde_json::to_string(&m.metadata).unwrap_or_default()
        );
    }
    out.push('\n');
    out.push_str(&m.text);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::test_limits;
    use crate::store::{StoreOptions, StoreRoot};

    fn export_fixture(dir: &std::path::Path, count: usize) -> (WarmBackend, Limits) {
        let mut limits = test_limits();
        limits.max_text_bytes = 4096;
        limits.max_page = 1;
        let backend = WarmBackend::new(
            StoreOptions {
                root: StoreRoot::Namespaced(dir.to_path_buf()),
                dim: 256,
                max_stores: 1,
                encrypt: None,
                plaintext: true,
                read_only: false,
                #[cfg(feature = "local-models")]
                stages: None,
                #[cfg(feature = "local-models")]
                embedding_dim: None,
            },
            limits.clone(),
        );
        for i in 0..count {
            backend
                .remember(
                    "default",
                    RememberReq {
                        derived_from: Vec::new(),
                        id: Some(format!("item/{i}")),
                        text: format!("{} é雪\n\"quoted\"\\end", "x".repeat(1200)),
                        title: Some("A title".into()),
                        tags: vec!["test".into()],
                        metadata: serde_json::Map::new(),
                        if_version: None,
                        create_only: false,
                        allow_empty: false,
                    },
                )
                .unwrap();
        }
        (backend, limits)
    }

    fn export_page(
        backend: &WarmBackend,
        limits: &Limits,
        format: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Res<Output> {
        export(
            backend,
            limits,
            "default",
            ExportArgs {
                format: Some(format.into()),
                cursor: cursor.map(str::to_string),
                limit,
                prefix: None,
                tag: None,
                namespace: None,
            },
        )
    }

    #[test]
    fn observations_are_stored_recalled_bounded_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, _) = export_fixture(dir.path(), 0);
        let tree = serde_json::json!({"role": "RootWebArea", "name": "Checkout", "children": [
            {"role": "button", "name": "Place order"}, {"role": "button", "name": "Cancel"}]});
        let out = backend
            .observe(
                "default",
                serde_json::json!({"episode": "e1", "step": 0, "url": "http://shop/c", "tree": tree}),
            )
            .unwrap();
        assert_eq!(out["id"], "experience:e1:0");
        let search = || {
            backend
                .search(
                    "default",
                    SearchReq {
                        query: "Place order button".into(),
                        k: 5,
                        tags: Vec::new(),
                        filter: serde_json::Map::new(),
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
        assert!(search()
            .iter()
            .any(|h| h.memory.id.starts_with("experience:r")));
        let mut deep = serde_json::json!({"role": "button", "name": "leaf"});
        for _ in 0..600 {
            deep = serde_json::json!({"role": "group", "name": "g", "children": [deep]});
        }
        let refused = backend
            .observe(
                "default",
                serde_json::json!({"episode": "e2", "step": 0, "tree": deep}),
            )
            .unwrap_err();
        assert_eq!(refused.code, "invalid_argument");
        let gone = backend.forget_episode("default", "e1").unwrap();
        assert_eq!(gone["deleted"], 1);
        assert!(!search()
            .iter()
            .any(|h| h.memory.id.starts_with("experience:")));
    }

    #[test]
    fn export_single_record_obeys_exact_utf8_payload_cap() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 1);
        let mut failures = Vec::new();
        for format in ["json", "jsonl", "markdown"] {
            limits.max_export_bytes = 4096;
            let full = export_page(&backend, &limits, format, None, None).unwrap();
            let expected = full.text.unwrap();
            assert_eq!(full.structured["bytes"], expected.len());
            assert!(expected.len() > 1024);
            for cap in [expected.len() - 1, expected.len(), expected.len() + 1] {
                limits.max_export_bytes = cap;
                let result = export_page(&backend, &limits, format, None, None);
                if cap < expected.len() {
                    match result {
                        Err(error) => assert_eq!(error.code, "too_large"),
                        Ok(out) => failures.push(format!(
                            "{format}: returned {} bytes with cap {cap}",
                            out.text.unwrap().len()
                        )),
                    }
                } else {
                    let out = result.unwrap();
                    assert_eq!(out.text.as_deref(), Some(expected.as_str()));
                    assert_eq!(out.structured["count"], 1);
                    assert_eq!(out.structured["bytes"], expected.len());
                    assert!(out.structured["next_cursor"].is_null());
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn export_framing_and_continuation_respect_exact_byte_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 2);
        let mut failures = Vec::new();
        for format in ["json", "jsonl", "markdown"] {
            limits.max_export_bytes = 4096;
            let full = export_page(&backend, &limits, format, None, None).unwrap();
            let expected = full.text.unwrap();
            assert_eq!(full.structured["count"], 2);
            if format == "json" {
                let records: Vec<Value> = serde_json::from_str(&expected).unwrap();
                assert_eq!(records.len(), 2);
                assert_eq!(records[0]["id"], "item/0");
                assert_eq!(records[1]["id"], "item/1");
            }
            for cap in [expected.len() - 1, expected.len(), expected.len() + 1] {
                limits.max_export_bytes = cap;
                let out = export_page(&backend, &limits, format, None, None).unwrap();
                let payload = out.text.unwrap();
                assert!(payload.len() <= cap);
                assert_eq!(out.structured["bytes"], payload.len());
                if cap < expected.len() {
                    assert_eq!(out.structured["count"], 1);
                    assert_eq!(out.structured["next_cursor"], "item/0");
                    let rest =
                        export_page(&backend, &limits, format, Some("item/0"), None).unwrap();
                    assert_eq!(rest.structured["count"], 1);
                    assert!(rest.structured["next_cursor"].is_null());
                    let separator = if format == "json" { "," } else { "\n" };
                    let rest = rest.text.unwrap();
                    let joined = if format == "json" {
                        format!(
                            "{}{}{}",
                            &payload[..payload.len() - 1],
                            separator,
                            &rest[1..]
                        )
                    } else {
                        format!("{payload}{separator}{rest}")
                    };
                    assert_eq!(joined, expected);
                } else if payload != expected || !out.structured["next_cursor"].is_null() {
                    failures.push(format!("{format}: cap {cap} unnecessarily split payload"));
                }
            }
            limits.max_export_bytes = 4096;
            let limited = export_page(&backend, &limits, format, None, Some(1)).unwrap();
            assert_eq!(limited.structured["count"], 1);
            assert_eq!(limited.structured["next_cursor"], "item/0");
            let last = export_page(&backend, &limits, format, Some("item/0"), Some(1)).unwrap();
            assert_eq!(last.structured["count"], 1);
            assert!(last.structured["next_cursor"].is_null());
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn export_empty_payload_has_exact_framing_and_no_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 0);
        limits.max_export_bytes = 1024;
        for (format, expected) in [("json", "[]"), ("jsonl", ""), ("markdown", "")] {
            let out = export_page(&backend, &limits, format, None, None).unwrap();
            assert_eq!(out.text.as_deref(), Some(expected));
            assert_eq!(out.structured["count"], 0);
            assert_eq!(out.structured["bytes"], expected.len());
            assert!(out.structured["next_cursor"].is_null());
        }
    }

    fn exposure(tools: &[&str], read_only: bool, namespace_arg: bool) -> Result<Exposure, String> {
        let requested: Vec<String> = tools.iter().map(|t| (*t).to_string()).collect();
        Exposure::new(&requested, read_only, namespace_arg, "default".into())
    }

    #[test]
    fn exposure_defaults_read_only_and_unknown_names() {
        assert_eq!(exposure(&[], false, false).unwrap().enabled.len(), 8);
        let ro = exposure(&[], true, false).unwrap();
        assert!(!ro.enabled.contains("remember") && !ro.enabled.contains("forget"));
        assert_eq!(ro.enabled.len(), 6);
        assert!(exposure(&["recall", "nope"], false, false).is_err());
        assert!(
            exposure(&["remember"], true, false).is_err(),
            "nothing left to expose"
        );
    }

    #[test]
    fn definitions_follow_exposure_and_namespace_argument() {
        let limits = test_limits();
        let all = definitions(&exposure(&[], false, false).unwrap(), &limits);
        assert_eq!(all.len(), 8);
        for tool in &all {
            let schema = &tool["inputSchema"];
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            assert!(schema["properties"].get("namespace").is_none());
            for property in schema["properties"].as_object().unwrap().values() {
                assert!(property["description"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()));
            }
            assert!(tool["outputSchema"]["properties"].is_object());
            let _: rmcp::model::Tool = serde_json::from_value(tool.clone()).unwrap();
        }
        let remember = all.iter().find(|t| t["name"] == "remember").unwrap();
        assert_eq!(
            remember["inputSchema"]["properties"]["text"]["maxLength"],
            100
        );
        let with_ns = definitions(&exposure(&["stats"], false, true).unwrap(), &limits);
        assert_eq!(with_ns.len(), 1);
        assert!(with_ns[0]["inputSchema"]["properties"]["namespace"]["pattern"].is_string());
    }

    #[test]
    fn namespace_resolution_is_strict() {
        let closed = exposure(&[], false, false).unwrap();
        assert_eq!(closed.resolve_namespace(None).unwrap(), "default");
        assert_eq!(
            closed.resolve_namespace(Some("x")).unwrap_err().code,
            "forbidden"
        );
        let open = exposure(&[], false, true).unwrap();
        assert_eq!(
            open.resolve_namespace(Some("team-1_a")).unwrap(),
            "team-1_a"
        );
        for bad in ["", "UP", "a/b", "..", "a b", &"x".repeat(65)] {
            assert_eq!(
                open.resolve_namespace(Some(bad)).unwrap_err().code,
                "invalid_argument",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn recall_fills_a_token_budget_with_passages_and_neighbors() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 0);
        limits.max_top_k = 10;
        limits.max_page = 100;
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            call(
                &backend,
                &exposure,
                &limits,
                name,
                arguments.as_object().cloned(),
            )
            .map(|out| out.structured)
        };
        let long = format!(
            "{}The spare key is under the flowerpot.",
            "The weather stayed mild all week. ".repeat(12)
        );
        let batch = json!({"session_id": "s", "turns": [
            {"role": "assistant", "text": "Where did you leave it?"},
            {"role": "user", "text": long},
            {"role": "assistant", "text": "Noted."},
        ]});
        let stored = run("remember", batch).unwrap();
        let hit = stored["turns"][1]["id"].as_str().unwrap().to_string();
        // Without a budget the reply has no packing fields.
        let plain = run("recall", json!({"query": "spare key flowerpot"})).unwrap();
        assert!(plain.get("packing").is_none());
        assert!(plain["results"][0].get("packed").is_none());

        let arguments = json!({"query": "spare key flowerpot", "token_budget": 100,
            "passage_tokens": 32, "neighbors": true, "order": "chronological"});
        let packed = run("recall", arguments).unwrap();
        assert_eq!(packed["packing"]["estimator"], "warm-tokens-1");
        assert_eq!(packed["count"], 3);
        let results = packed["results"].as_array().unwrap();
        assert_eq!(results[1]["memory"]["id"], hit.as_str());
        let text = results[1]["memory"]["text"].as_str().unwrap();
        assert!(text.ends_with("under the flowerpot."), "{text}");
        let start = results[1]["packed"]["passage"]["start_char"]
            .as_u64()
            .unwrap() as usize;
        assert!(long.chars().skip(start).eq(text.chars()), "{text}");
        assert_eq!(results[1]["memory"]["bytes"], long.len());
        assert_eq!(results[0]["packed"]["neighbor_of"], hit.as_str());
        let used: u64 = results
            .iter()
            .map(|r| r["packed"]["tokens"].as_u64().unwrap())
            .sum();
        assert_eq!(packed["packing"]["tokens_used"], used);
        // `k` has no default under a budget and caps when given.
        let capped = run(
            "recall",
            json!({"query": "spare key flowerpot", "token_budget": 1000, "neighbors": true, "k": 2}),
        )
        .unwrap();
        assert_eq!(capped["count"], 2);
        // Neighbors pass the role filter.
        let users = run(
            "recall",
            json!({"query": "spare key", "token_budget": 1000, "neighbors": true, "roles": ["user"]}),
        )
        .unwrap();
        assert_eq!(users["count"], 1);
        for arguments in [
            json!({"query": "q", "token_budget": 0}),
            json!({"query": "q", "token_budget": 200_001}),
            json!({"query": "q", "token_budget": 10, "passage_tokens": 31}),
            json!({"query": "q", "token_budget": 10, "k": 11}),
            json!({"query": "q", "dedupe": false}),
        ] {
            assert_eq!(
                run("recall", arguments.clone()).unwrap_err().code,
                "invalid_argument",
                "{arguments}"
            );
        }
        assert!(run("search", json!({"query": "q", "token_budget": 10})).is_err());
    }

    #[test]
    fn a_budgeted_recall_honours_the_server_limit_floor_and_explain() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 0);
        limits.max_top_k = 3;
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            call(
                &backend,
                &exposure,
                &limits,
                name,
                arguments.as_object().cloned(),
            )
            .map(|out| out.structured)
        };
        let turns: Vec<Value> = ["harbour", "weather", "lunch"]
            .iter()
            .map(|text| json!({"role": "user", "text": text}))
            .collect();
        run("remember", json!({"session_id": "s", "turns": turns})).unwrap();
        let floor = run(
            "recall",
            json!({"query": "harbour", "token_budget": 100, "neighbors": true, "min_score": 0.5}),
        )
        .unwrap();
        assert_eq!(floor["count"], 1, "{floor}");
        for i in 0..8 {
            run("remember", json!({"text": format!("harbour note {i}")})).unwrap();
        }
        let capped = run("recall", json!({"query": "harbour", "token_budget": 1000})).unwrap();
        assert_eq!(capped["count"], 3, "{capped}");
        assert!(capped["packing"].get("cut").is_none());
        assert!(capped["results"][0]["packed"].get("reason").is_none());
        let explained = run(
            "recall",
            json!({"query": "harbour", "token_budget": 1000, "explain": true}),
        )
        .unwrap();
        assert_eq!(explained["results"][0]["packed"]["reason"], "rank");
        assert_eq!(explained["packing"]["cut"][0]["reason"], "limit");
        assert_eq!(
            run("recall", json!({"query": "q", "explain": true}))
                .unwrap_err()
                .code,
            "invalid_argument"
        );
    }

    #[test]
    fn conversation_turns_are_stored_once_filtered_weighted_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 0);
        limits.max_metadata_bytes = 1024;
        limits.max_top_k = 10;
        limits.max_page = 100;
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            call(
                &backend,
                &exposure,
                &limits,
                name,
                arguments.as_object().cloned(),
            )
            .map(|out| out.structured)
        };
        let batch = json!({"session_id": "s", "turns": [
            {"role": "user", "text": "The harbor ferry leaves at noon", "metadata": {"n": 1}},
            {"role": "assistant", "text": "Noted that the harbor ferry leaves at noon"},
            // Weakest match: blend fusion scores the last candidate 0.
            {"role": "system", "text": "The session log mentions a ferry and many other unrelated things besides"},
        ]});
        let first = run("remember", batch.clone()).unwrap();
        let ids: Vec<String> = first["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                assert_eq!(t["created"], true);
                t["id"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            ids[0],
            writerslogic_warm::core::memory_api::default_turn_id("s", 0)
        );
        let retry = run("remember", batch).unwrap();
        for (again, before) in retry["turns"]
            .as_array()
            .unwrap()
            .iter()
            .zip(first["turns"].as_array().unwrap())
        {
            assert_eq!(again["created"], false);
            assert_eq!(again["version"], before["version"]);
        }

        let got = run("get", json!({"id": ids[0]})).unwrap();
        assert_eq!(
            got["memory"]["turn"],
            json!({"session_id": "s", "position": 0, "role": "user"})
        );
        assert_eq!(got["memory"]["metadata"], json!({"n": 1}));

        let found = |arguments: Value| -> Vec<(String, f64)> {
            run("search", arguments).unwrap()["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| {
                    (
                        h["memory"]["id"].as_str().unwrap().to_string(),
                        h["score"].as_f64().unwrap(),
                    )
                })
                .collect()
        };
        for name in ["recall", "search"] {
            let hits = run(
                name,
                json!({"query": "harbor ferry", "roles": ["assistant"]}),
            )
            .unwrap();
            assert_eq!(hits["count"], 1, "{name}");
            assert_eq!(hits["results"][0]["memory"]["turn"]["role"], "assistant");
        }
        let weighted = found(json!({"query": "harbor ferry", "role_weights": {"user": 0}}));
        assert_eq!(weighted[0].0, ids[1]);
        assert!(weighted
            .iter()
            .all(|(_, score)| (0.0..=1.0).contains(score)));
        assert!(weighted.contains(&(ids[0].clone(), 0.0)));
        // Five times this k passes the engine's limit of 1000.
        let wide = WarmBackend::search(
            &backend,
            "default",
            SearchReq {
                query: "harbor ferry".into(),
                k: 201,
                tags: Vec::new(),
                filter: serde_json::Map::new(),
                min_score: None,
                lexical_weight: None,
                semantic_weight: None,
                fusion: None,
                roles: None,
                role_weights: serde_json::from_value(json!({"user": 0})).unwrap(),
            },
        )
        .unwrap();
        assert_eq!(wide.len(), 3);

        for (arguments, code) in [
            (
                json!({"session_id": "s", "turns": [{"role": "user", "text": "Other words"}]}),
                "conflict",
            ),
            (
                json!({"session_id": "s", "start_position": 3, "turns": [
                    {"role": "user", "text": "A new turn"},
                    {"role": "user", "text": "  "}]}),
                "invalid_argument",
            ),
            (
                json!({"session_id": "s", "start_position": 3, "turns": [
                    {"role": "user", "text": "x", "metadata": {"hms.role": "user"}}]}),
                "invalid_argument",
            ),
            (json!({"session_id": "s", "turns": []}), "invalid_argument"),
            (
                json!({"session_id": "", "turns": [{"role": "user", "text": "x"}]}),
                "invalid_argument",
            ),
            (
                json!({"turns": [{"role": "user", "text": "x"}]}),
                "invalid_argument",
            ),
            (json!({"text": "x", "session_id": "s"}), "invalid_argument"),
            (
                json!({"text": "x", "session_id": "s", "turns": [{"role": "user", "text": "x"}]}),
                "invalid_argument",
            ),
            (
                json!({"session_id": "s", "start_position": u32::MAX, "turns": [
                {"role": "user", "text": "x"}, {"role": "user", "text": "y"}]}),
                "invalid_argument",
            ),
            (
                json!({"text": "x", "metadata": {"hms.role": "user"}}),
                "invalid_argument",
            ),
        ] {
            assert_eq!(
                run("remember", arguments.clone()).unwrap_err().code,
                code,
                "{arguments}"
            );
        }
        for arguments in [
            json!({"query": "q", "roles": []}),
            json!({"query": "q", "roles": ["user", "user"]}),
            json!({"query": "q", "role_weights": {"user": 4.5}}),
            json!({"query": "q", "role_weights": {"bot": 1}}),
        ] {
            assert_eq!(
                run("recall", arguments).unwrap_err().code,
                "invalid_argument"
            );
        }
        // Nothing from a rejected batch was stored.
        assert_eq!(run("list", json!({})).unwrap()["count"], 3);

        run("forget", json!({"ids": [ids[0]]})).unwrap();
        assert_eq!(
            run("get", json!({"id": ids[0]})).unwrap_err().code,
            "not_found"
        );
        assert!(found(json!({"query": "harbor ferry", "roles": ["user"]})).is_empty());
    }

    #[test]
    fn forget_follows_derived_from_and_reports_what_it_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, mut limits) = export_fixture(dir.path(), 0);
        limits.max_page = 100;
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            let arguments = arguments.as_object().cloned();
            call(&backend, &exposure, &limits, name, arguments).map(|o| o.structured)
        };
        let put = |id: &str, text: &str, from: Value| {
            run(
                "remember",
                json!({"id": id, "text": text, "derived_from": from}),
            )
            .unwrap()
        };
        put("source", "passport K9931 for quillon", json!([]));
        put("first", "a note about the trip", json!(["source"]));
        put("second", "a note about the note", json!(["first"]));
        put("copy", "quillon carries K9931", json!([]));
        for (arguments, needle) in [
            (
                json!({"text": "x", "derived_from": ["absent"]}),
                "not a stored memory",
            ),
            (
                json!({"id": "x", "text": "x", "derived_from": ["x"]}),
                "derived from itself",
            ),
        ] {
            let error = run("remember", arguments).unwrap_err();
            assert!(error.message.contains(needle), "{}", error.message);
        }
        // The lineage is a field of the memory, not user metadata.
        let got = run("get", json!({"id": "first"})).unwrap();
        assert_eq!(got["memory"]["derived_from"], json!(["source"]));
        assert_eq!(got["memory"]["metadata"], json!({}));
        let listed = run("list", json!({})).unwrap();
        let lineage: Vec<&Value> = listed["memories"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|memory| memory.get("derived_from").is_some())
            .collect();
        assert_eq!(lineage.len(), 2, "{listed}");
        let error = run("forget", json!({"episode": "e", "include_derived": true})).unwrap_err();
        assert!(error.message.contains("no lineage"), "{}", error.message);

        // Without the flag: derived memories stay, are reported, and take over the sources.
        let out = run("forget", json!({"ids": ["first"]})).unwrap();
        assert_eq!(
            out,
            json!({"deleted": 1, "missing": [], "derived_kept": ["second"]})
        );
        let out = run(
            "forget",
            json!({"ids": ["source", "gone"], "include_derived": true, "residual_check": true}),
        )
        .unwrap();
        assert_eq!(
            out,
            json!({"deleted": 2, "missing": ["gone"], "residual": ["copy"]})
        );
        assert_eq!(run("list", json!({})).unwrap()["count"], 1);
        // Nothing to report: the output is what it always was.
        let out = run("forget", json!({"ids": ["copy"]})).unwrap();
        assert_eq!(out, json!({"deleted": 1, "missing": []}));
    }

    #[test]
    fn a_forget_cascade_larger_than_one_write_completes() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, limits) = export_fixture(dir.path(), 0);
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            let arguments = arguments.as_object().cloned();
            call(&backend, &exposure, &limits, name, arguments).map(|o| o.structured)
        };
        run("remember", json!({"id": "hub", "text": "hub"})).unwrap();
        for i in 0..4100 {
            run(
                "remember",
                json!({"id": format!("s{i}"), "text": "spoke", "derived_from": ["hub"]}),
            )
            .unwrap();
        }
        let out = run("forget", json!({"ids": ["hub"], "include_derived": true})).unwrap();
        assert_eq!(out, json!({"deleted": 4101, "missing": []}));
    }

    #[test]
    fn a_memory_without_text_takes_no_lineage() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, limits) = export_fixture(dir.path(), 0);
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            let arguments = arguments.as_object().cloned();
            call(&backend, &exposure, &limits, name, arguments).map(|o| o.structured)
        };
        run("remember", json!({"id": "a", "text": "alpha"})).unwrap();
        let error = run(
            "remember",
            json!({"id": "b", "text": "  ", "derived_from": ["a"]}),
        )
        .unwrap_err();
        assert!(error.message.contains("with text"), "{}", error.message);
    }

    /// The memory API writes ids longer than this server takes; a prefix reaches them.
    #[test]
    fn a_prefix_forget_deletes_ids_longer_than_this_server_writes() {
        use writerslogic_warm::core::memory_api::{Memory, RememberInput};

        let dir = tempfile::tempdir().unwrap();
        let (backend, limits) = export_fixture(dir.path(), 0);
        let exposure = exposure(&[], false, false).unwrap();
        let core = backend
            .core(&exposure.resolve_namespace(None).unwrap())
            .unwrap();
        let long = format!("doc/{}", "x".repeat(300));
        Memory::new(core.clone())
            .remember(RememberInput {
                id: Some(long.clone()),
                text: "quillon".into(),
                ..RememberInput::default()
            })
            .unwrap();
        let arguments = json!({"prefix": "doc/", "confirm": true});
        let out = call(
            &backend,
            &exposure,
            &limits,
            "forget",
            arguments.as_object().cloned(),
        )
        .unwrap()
        .structured;
        assert_eq!(out, json!({"deleted": 1, "missing": []}));
        assert!(!core.has_document(&long));
    }

    #[test]
    fn a_forget_reads_the_lineage_and_history_that_the_memory_api_does() {
        use writerslogic_warm::core::memory_api::{Memory, RememberInput};

        let dir = tempfile::tempdir().unwrap();
        let (backend, limits) = export_fixture(dir.path(), 0);
        let exposure = exposure(&[], false, false).unwrap();
        let run = |name: &str, arguments: Value| {
            let arguments = arguments.as_object().cloned();
            call(&backend, &exposure, &limits, name, arguments).map(|o| o.structured)
        };
        let turns = json!([{"role": "user", "text": "hi"}]);
        let error = run(
            "remember",
            json!({"session_id": "s", "turns": turns, "derived_from": ["a"]}),
        )
        .unwrap_err();
        assert!(
            error.message.contains("turns combine only"),
            "{}",
            error.message
        );

        // A summary from before lineage was recorded says what it replaced, nothing else.
        run("remember", json!({"id": "source", "text": "quillon"})).unwrap();
        run("remember", json!({"id": "older", "text": "first draft"})).unwrap();
        let facts = Memory::new(
            backend
                .core(&exposure.resolve_namespace(None).unwrap())
                .unwrap(),
        );
        let written = |id: &str, old: &str| RememberInput {
            id: Some(id.into()),
            text: format!("quillon {id}"),
            supersedes: Some(vec![old.into()]),
            ..RememberInput::default()
        };
        facts.remember(written("mem:merged:x", "source")).unwrap();
        facts.remember(written("newer", "older")).unwrap();
        let out = run(
            "forget",
            json!({"ids": ["source"], "include_derived": true}),
        )
        .unwrap();
        assert_eq!(out, json!({"deleted": 2, "missing": []}));

        let out = run(
            "forget",
            json!({"ids": ["newer"], "include_predecessors": true}),
        )
        .unwrap();
        assert_eq!(out, json!({"deleted": 2, "missing": []}));

        // A residual check lists memories, not observations.
        run("remember", json!({"id": "gone", "text": "code Z7741"})).unwrap();
        run(
            "remember",
            json!({"id": "copy", "text": "code Z7741 again"}),
        )
        .unwrap();
        let tree = json!({"role": "main", "name": "code Z7741"});
        let observation = json!({"episode": "e", "step": 0, "tree": tree});
        run("remember", json!({"observation": observation})).unwrap();
        let out = run("forget", json!({"ids": ["gone"], "residual_check": true})).unwrap();
        assert_eq!(out["residual"], json!(["copy"]), "{out}");
    }
}
