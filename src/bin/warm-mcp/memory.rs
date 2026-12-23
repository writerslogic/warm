// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//! The memory model and request validation the tool handlers are written against.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use writerslogic_warm::core::memory_api::{Dedupe, RecallOrder, RoleWeights, TurnRole};

/// Structured failure with a stable machine-readable code.
#[derive(Debug, Clone, Serialize)]
pub struct Fail {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }
    pub fn with(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
    /// Names the batch item a failure belongs to.
    pub fn at_turn(mut self, index: usize) -> Self {
        self.message = format!("turn {index}: {}", self.message);
        self
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", message)
    }
    pub fn not_found(id: &str) -> Self {
        Self::new("not_found", format!("no memory with id {id:?}")).with(json!({"id": id}))
    }
    /// An unexpected failure: the cause goes to stderr, the caller gets a fixed message.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        crate::log::error(&format!("internal error: {cause:#}"));
        Self::new("internal", "internal error; see the server log")
    }

    pub fn mutation_committed(cause: impl std::fmt::Display, details: Value) -> Self {
        crate::log::error(&format!("committed mutation follow-up failed: {cause:#}"));
        Self::new(
            "mutation_committed",
            "data mutation is durable; reconcile by id before retrying",
        )
        .with(details)
    }

    pub fn mutation_uncertain(cause: impl std::fmt::Display, details: Value) -> Self {
        crate::log::error(&format!("uncertain mutation outcome: {cause:#}"));
        Self::new(
            "mutation_uncertain",
            "data mutation outcome is uncertain; reopen or reconcile before retrying",
        )
        .with(details)
    }
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_text_bytes: usize,
    pub max_metadata_bytes: usize,
    pub max_tags: usize,
    pub max_top_k: usize,
    pub max_page: usize,
    pub max_export_bytes: usize,
    pub max_forget: usize,
}

pub const MAX_ID_BYTES: usize = 256;
pub const MAX_TITLE_CHARS: usize = 256;
pub const MAX_TAG_CHARS: usize = 64;
pub const MAX_QUERY_BYTES: usize = 4096;
/// Prefix of metadata keys the server owns; callers cannot set them.
pub const RESERVED: &str = "hms.";
pub const MAX_DERIVED_FROM: usize = 256;
pub const MAX_SESSION_BYTES: usize = 256;
pub const MAX_TURNS: usize = 1024;
/// Text and metadata bytes of one turn batch, below the engine's one-frame write limit.
pub const MAX_TURN_BATCH_BYTES: usize = 8 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct Memory {
    pub id: String,
    pub text: String,
    /// Length of `text` in UTF-8 bytes (stays exact when a listing truncates `text`).
    pub bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub metadata: Map<String, Value>,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    pub updated_at: i64,
    /// Changes on every write; pass it as `if_version` for compare-and-set.
    pub version: String,
    /// Present for a conversation turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
    /// The memories this one was derived from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derived_from: Vec<String>,
}

/// Where a memory sits in a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Turn {
    pub session_id: String,
    pub position: u32,
    pub role: TurnRole,
}

/// One turn of a batch, as the caller sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnItem {
    pub role: TurnRole,
    pub text: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

/// Consecutive turns of one conversation, stored together or not at all.
#[derive(Debug, Clone)]
pub struct TurnsReq {
    pub session_id: String,
    pub start_position: u32,
    pub turns: Vec<TurnItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnOut {
    pub id: String,
    pub version: String,
    pub created: bool,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnsOut {
    pub turns: Vec<TurnOut>,
    pub namespace: String,
}

#[derive(Debug, Clone)]
pub struct RememberReq {
    pub text: String,
    pub id: Option<String>,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub metadata: Map<String, Value>,
    pub if_version: Option<String>,
    pub create_only: bool,
    pub allow_empty: bool,
    /// Ids of the memories this one was made from.
    pub derived_from: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RememberOut {
    pub id: String,
    pub version: String,
    pub created: bool,
    pub bytes: usize,
    pub namespace: String,
}

#[derive(Debug, Clone)]
pub struct SearchReq {
    pub query: String,
    pub k: usize,
    pub tags: Vec<String>,
    pub filter: Map<String, Value>,
    pub min_score: Option<f64>,
    pub lexical_weight: Option<f64>,
    pub semantic_weight: Option<f64>,
    pub fusion: Option<String>,
    /// Only turns spoken by one of these roles.
    pub roles: Option<Vec<TurnRole>>,
    pub role_weights: Option<RoleWeights>,
}

/// The budget options of `recall`.
#[derive(Debug, Clone, Default)]
pub struct PackArgs {
    pub token_budget: Option<u32>,
    pub passage_tokens: Option<u32>,
    pub dedupe: Option<Dedupe>,
    pub neighbors: Option<bool>,
    pub order: Option<RecallOrder>,
    /// List what was cut, and why each result was included.
    pub explain: bool,
    /// The most results of a budgeted recall: the caller's `k`, else the server's limit.
    pub limit: Option<usize>,
}

impl PackArgs {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        let Some(budget) = self.token_budget else {
            if self.passage_tokens.is_some()
                || self.dedupe.is_some()
                || self.neighbors.is_some()
                || self.explain
            {
                return Err(Fail::invalid(
                    "passage_tokens, dedupe, neighbors and explain need token_budget",
                ));
            }
            return Ok(());
        };
        if !(1..=200_000).contains(&budget) {
            return Err(Fail::invalid("token_budget must be 1..=200000"));
        }
        if self
            .passage_tokens
            .is_some_and(|tokens| !(32..=8192).contains(&tokens))
        {
            return Err(Fail::invalid("passage_tokens must be 32..=8192"));
        }
        if self
            .limit
            .is_some_and(|k| !(1..=limits.max_top_k).contains(&k))
        {
            return Err(Fail::invalid(format!("k must be 1..={}", limits.max_top_k)));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub memory: Memory,
    /// Relative rank score in 0..=1 (top-normalized lexical and semantic blend), not a probability.
    pub score: f64,
    pub lexical_score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_score: Option<f64>,
    /// Present in a budgeted recall.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct ListReq {
    pub prefix: Option<String>,
    pub tag: Option<String>,
    /// Id of the last memory of the previous page.
    pub cursor: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub memories: Vec<Memory>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ForgetReq {
    pub ids: Vec<String>,
    pub prefix: Option<String>,
    /// Also remove every memory derived from a removed one.
    pub include_derived: bool,
    /// Also remove every memory that a removed one superseded, directly or not.
    pub include_predecessors: bool,
    /// Report surviving memories that still hold distinctive terms of the removed text.
    pub residual_check: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ForgetOut {
    pub deleted: usize,
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub revived: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derived_kept: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residual: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub residual_truncated: bool,
}

pub fn validate_id(id: &str) -> Res<()> {
    if id.is_empty() || id.len() > MAX_ID_BYTES || id.chars().any(char::is_control) {
        return Err(Fail::invalid(format!(
            "id must be 1..={MAX_ID_BYTES} bytes without control characters"
        )));
    }
    if id.starts_with("hms:") {
        return Err(Fail::invalid("ids starting with \"hms:\" are reserved"));
    }
    Ok(())
}

pub fn validate_tag(tag: &str) -> Res<()> {
    if tag.is_empty() || tag.chars().count() > MAX_TAG_CHARS || tag.chars().any(char::is_control) {
        return Err(Fail::invalid(format!(
            "a tag is 1..={MAX_TAG_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

pub fn validate_metadata(meta: &Map<String, Value>, limits: &Limits) -> Res<()> {
    if let Some(key) = meta
        .keys()
        .find(|k| k.starts_with(RESERVED) || k.is_empty())
    {
        return Err(Fail::invalid(format!(
            "metadata key {key:?} is empty or uses the reserved prefix {RESERVED:?}"
        )));
    }
    let size = serde_json::to_vec(meta).map_or(usize::MAX, |v| v.len());
    if size > limits.max_metadata_bytes {
        return Err(Fail::new(
            "too_large",
            format!("metadata exceeds {} bytes", limits.max_metadata_bytes),
        ));
    }
    Ok(())
}

impl RememberReq {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        if self.derived_from.len() > MAX_DERIVED_FROM {
            return Err(Fail::invalid(format!(
                "at most {MAX_DERIVED_FROM} derived_from ids"
            )));
        }
        for id in &self.derived_from {
            validate_id(id)?;
        }
        // Blank text is not kept, and a memory without its text carries no lineage.
        if !self.derived_from.is_empty() && self.text.trim().is_empty() {
            return Err(Fail::invalid("derived_from needs a memory with text"));
        }
        if self.text.len() > limits.max_text_bytes {
            return Err(Fail::new(
                "too_large",
                format!(
                    "text is {} bytes; the limit is {}. Split it into several memories.",
                    self.text.len(),
                    limits.max_text_bytes
                ),
            ));
        }
        if self.text.trim().is_empty() && !self.allow_empty {
            return Err(Fail::invalid(
                "text must not be blank (pass allow_empty for file-like use)",
            ));
        }
        if self.text.split_whitespace().count() > 4096 {
            return Err(Fail::new(
                "too_large",
                "text has more than 4096 words; split it into several memories",
            ));
        }
        if let Some(id) = &self.id {
            validate_id(id)?;
        }
        if let Some(title) = &self.title {
            if title.chars().count() > MAX_TITLE_CHARS || title.chars().any(char::is_control) {
                return Err(Fail::invalid(format!(
                    "title is at most {MAX_TITLE_CHARS} characters without control characters"
                )));
            }
        }
        if self.tags.len() > limits.max_tags {
            return Err(Fail::invalid(format!(
                "at most {} tags per memory",
                limits.max_tags
            )));
        }
        self.tags.iter().try_for_each(|t| validate_tag(t))?;
        validate_metadata(&self.metadata, limits)?;
        if self.create_only && self.if_version.is_some() {
            return Err(Fail::invalid(
                "create_only and if_version cannot be combined",
            ));
        }
        Ok(())
    }
}

impl TurnsReq {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        let session = &self.session_id;
        if session.is_empty()
            || session.len() > MAX_SESSION_BYTES
            || session.chars().any(char::is_control)
        {
            return Err(Fail::invalid(format!(
                "session_id must be 1..={MAX_SESSION_BYTES} bytes without control characters"
            )));
        }
        if !(1..=MAX_TURNS).contains(&self.turns.len()) {
            return Err(Fail::invalid(format!("turns holds 1..={MAX_TURNS} items")));
        }
        if u32::try_from(self.turns.len() - 1)
            .ok()
            .and_then(|last| self.start_position.checked_add(last))
            .is_none()
        {
            return Err(Fail::invalid("turn positions exceed 4294967295"));
        }
        let mut bytes = 0usize;
        for (index, turn) in self.turns.iter().enumerate() {
            let request = turn.request(None);
            request
                .validate(limits)
                .map_err(|fail| fail.at_turn(index))?;
            bytes = bytes
                .saturating_add(turn.text.len())
                .saturating_add(serde_json::to_vec(&turn.metadata).map_or(usize::MAX, |v| v.len()));
        }
        if bytes > MAX_TURN_BATCH_BYTES {
            return Err(Fail::new(
                "too_large",
                format!("turns exceed {MAX_TURN_BATCH_BYTES} bytes; send them in several calls"),
            ));
        }
        Ok(())
    }
}

impl TurnItem {
    /// The same memory as a `remember` request, so one set of bounds covers both.
    pub fn request(&self, id: Option<String>) -> RememberReq {
        RememberReq {
            text: self.text.clone(),
            id,
            title: None,
            tags: Vec::new(),
            metadata: self.metadata.clone(),
            if_version: None,
            create_only: false,
            allow_empty: false,
            derived_from: Vec::new(),
        }
    }
}

impl SearchReq {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        if self.query.trim().is_empty() || self.query.len() > MAX_QUERY_BYTES {
            return Err(Fail::invalid(format!(
                "query must be non-blank and at most {MAX_QUERY_BYTES} bytes"
            )));
        }
        if !(1..=limits.max_top_k).contains(&self.k) {
            return Err(Fail::invalid(format!("k must be 1..={}", limits.max_top_k)));
        }
        if self.tags.len() > limits.max_tags {
            return Err(Fail::invalid("too many tags"));
        }
        self.tags.iter().try_for_each(|t| validate_tag(t))?;
        if let Some(key) = self.filter.keys().find(|k| k.starts_with(RESERVED)) {
            return Err(Fail::invalid(format!(
                "filter key {key:?} uses the reserved prefix {RESERVED:?}; use tags"
            )));
        }
        if self.filter.len() > 16 {
            return Err(Fail::invalid("filter has at most 16 keys"));
        }
        writerslogic_warm::core::documents::validate_filter(Some(&Value::Object(
            self.filter.clone(),
        )))
        .map_err(|e| Fail::invalid(e.to_string()))?;
        if let Some(s) = self.min_score {
            if !(0.0..=1.0).contains(&s) {
                return Err(Fail::invalid("min_score must be within 0..=1"));
            }
        }
        for w in [self.lexical_weight, self.semantic_weight]
            .into_iter()
            .flatten()
        {
            if !w.is_finite() || !(0.0..=100.0).contains(&w) {
                return Err(Fail::invalid("weights must be within 0..=100"));
            }
        }
        if self
            .fusion
            .as_deref()
            .is_some_and(|f| f != "blend" && f != "rrf")
        {
            return Err(Fail::invalid("fusion must be \"blend\" or \"rrf\""));
        }
        if let Some(roles) = &self.roles {
            let repeated = roles
                .iter()
                .enumerate()
                .any(|(i, role)| roles[..i].contains(role));
            if roles.is_empty() || repeated {
                return Err(Fail::invalid("roles must name 1..=4 distinct roles"));
            }
        }
        if let Some(w) = &self.role_weights {
            if [w.user, w.assistant, w.system, w.tool]
                .into_iter()
                .flatten()
                .any(|w| !(0.0..=4.0).contains(&w))
            {
                return Err(Fail::invalid("role_weights must be within 0..=4"));
            }
        }
        Ok(())
    }
}

impl ListReq {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        if !(1..=limits.max_page).contains(&self.limit) {
            return Err(Fail::invalid(format!(
                "limit must be 1..={}",
                limits.max_page
            )));
        }
        if let Some(tag) = &self.tag {
            validate_tag(tag)?;
        }
        for s in [&self.prefix, &self.cursor].into_iter().flatten() {
            if s.len() > MAX_ID_BYTES || s.contains('\0') {
                return Err(Fail::invalid("prefix and cursor are at most 256 bytes"));
            }
        }
        Ok(())
    }
}

impl ForgetReq {
    pub fn validate(&self, limits: &Limits) -> Res<()> {
        if self.ids.is_empty() == self.prefix.is_none() {
            return Err(Fail::invalid("pass either ids or prefix"));
        }
        if self.ids.len() > limits.max_forget {
            return Err(Fail::invalid(format!(
                "at most {} ids per call",
                limits.max_forget
            )));
        }
        self.ids.iter().try_for_each(|id| validate_id(id))?;
        if let Some(p) = &self.prefix {
            if p.is_empty() || p.len() > MAX_ID_BYTES || p.contains('\0') {
                return Err(Fail::invalid("prefix must be 1..=256 bytes"));
            }
        }
        Ok(())
    }
}

/// Truncate to at most `max` characters on a character boundary.
pub fn preview(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (text[..at].to_string(), true),
        None => (text.to_string(), false),
    }
}

#[cfg(test)]
pub fn test_limits() -> Limits {
    Limits {
        max_text_bytes: 100,
        max_metadata_bytes: 64,
        max_tags: 2,
        max_top_k: 5,
        max_page: 10,
        max_export_bytes: 4096,
        max_forget: 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remember(text: &str) -> RememberReq {
        RememberReq {
            derived_from: Vec::new(),
            text: text.into(),
            id: None,
            title: None,
            tags: vec![],
            metadata: Map::new(),
            if_version: None,
            create_only: false,
            allow_empty: false,
        }
    }

    fn code(result: Res<()>) -> Option<&'static str> {
        result.err().map(|e| e.code)
    }

    #[test]
    fn remember_bounds() {
        let limits = test_limits();
        let with_id = |id: &str| RememberReq {
            id: Some(id.into()),
            ..remember("x")
        };
        let tags = |n: usize| RememberReq {
            tags: (0..n).map(|i| format!("t{i}")).collect(),
            ..remember("x")
        };
        // {"k":"<v>"} is 8 bytes plus the value.
        let meta = |value: &str| {
            let mut m = Map::new();
            m.insert("k".into(), Value::String(value.into()));
            RememberReq {
                metadata: m,
                ..remember("x")
            }
        };
        let reserved_key = RememberReq {
            metadata: Map::from_iter([("hms.created".to_string(), Value::Null)]),
            ..remember("x")
        };
        for (name, request, expected) in [
            ("text at limit", remember(&"a".repeat(100)), None),
            (
                "text over limit",
                remember(&"a".repeat(101)),
                Some("too_large"),
            ),
            ("blank text", remember("   "), Some("invalid_argument")),
            ("id at limit", with_id(&"i".repeat(MAX_ID_BYTES)), None),
            (
                "id over limit",
                with_id(&"i".repeat(MAX_ID_BYTES + 1)),
                Some("invalid_argument"),
            ),
            ("empty id", with_id(""), Some("invalid_argument")),
            (
                "reserved id",
                with_id("hms:chunk:1"),
                Some("invalid_argument"),
            ),
            (
                "control character in id",
                with_id("a\nb"),
                Some("invalid_argument"),
            ),
            ("tags at limit", tags(2), None),
            ("tags over limit", tags(3), Some("invalid_argument")),
            ("metadata at limit", meta(&"v".repeat(56)), None),
            (
                "metadata over limit",
                meta(&"v".repeat(57)),
                Some("too_large"),
            ),
            (
                "reserved metadata key",
                reserved_key,
                Some("invalid_argument"),
            ),
        ] {
            assert_eq!(code(request.validate(&limits)), expected, "{name}");
        }
    }

    #[test]
    fn search_list_and_forget_bounds() {
        let limits = test_limits();
        let search = |k: usize| SearchReq {
            query: "q".into(),
            k,
            tags: vec![],
            filter: Map::new(),
            min_score: None,
            lexical_weight: None,
            semantic_weight: None,
            fusion: None,
            roles: None,
            role_weights: None,
        };
        let list = |limit: usize| ListReq {
            limit,
            ..ListReq::default()
        };
        let forget = |n: usize| ForgetReq {
            include_predecessors: false,
            include_derived: false,
            residual_check: false,
            ids: (0..n).map(|i| format!("id{i}")).collect(),
            prefix: None,
        };
        for (name, result, expected) in [
            (
                "search k below range",
                search(0).validate(&limits),
                Some("invalid_argument"),
            ),
            ("search k at limit", search(5).validate(&limits), None),
            (
                "search k over limit",
                search(6).validate(&limits),
                Some("invalid_argument"),
            ),
            (
                "list limit below range",
                list(0).validate(&limits),
                Some("invalid_argument"),
            ),
            ("list limit at limit", list(10).validate(&limits), None),
            (
                "list limit over limit",
                list(11).validate(&limits),
                Some("invalid_argument"),
            ),
            (
                "forget without ids or prefix",
                forget(0).validate(&limits),
                Some("invalid_argument"),
            ),
            ("forget ids at limit", forget(3).validate(&limits), None),
            (
                "forget ids over limit",
                forget(4).validate(&limits),
                Some("invalid_argument"),
            ),
        ] {
            assert_eq!(code(result), expected, "{name}");
        }
    }

    #[test]
    fn preview_cuts_on_a_character_boundary() {
        assert_eq!(preview("héllo wörld", 5), ("héllo".to_string(), true));
        assert_eq!(preview("abc", 3), ("abc".to_string(), false));
    }
}
