// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Fills a token budget from an already ranked, eligibility-filtered list. Ranking is the
//! caller's; packing decides only what of that list is delivered.
//!
//! Two orders take turns, whichever has spent fewer tokens going next. One is rank order. The
//! other is the three best ranked candidates, then the rest by
//! `1 / (60 + rank) / sqrt(max(tokens, 64))`, so a longer text needs a better rank but shortness
//! below 64 tokens earns nothing. An item that does not fit is skipped. The result is a pure
//! function of the list, the query and the request.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use anyhow::Result;

use super::documents::Analyzer;
use super::memory_api::{
    Dedupe, DedupeMode, FactStatus, Millis, PackReason, PackedResult, PackingCut, PackingSummary,
    Passage, RecallOrder, TurnRole,
};
use super::WarmCore;

/// The name of the built-in token estimator.
pub const ESTIMATOR: &str = "warm-tokens-1";
/// The token cap of a passage when the caller gives none.
pub const DEFAULT_PASSAGE_TOKENS: u32 = 1024;
/// The candidates a budgeted recall considers when the caller gives no limit.
pub const DEFAULT_CANDIDATES: u32 = 200;

const TOP_RANKS: usize = 3;
const DENSITY_FLOOR: usize = 64;
/// Marks that may end one copy of a text and not another. Symbols such as `+`, `#`, `%` or a
/// currency sign carry meaning and stay.
const NEGATORS: [&str; 8] = [
    "no", "not", "never", "none", "nor", "without", "cannot", "neither",
];

/// Estimated tokens of `text`. It needs no tables: ordinary prose and code count somewhat high,
/// random strings and some scripts can count low.
pub fn estimate_tokens(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut tokens = 0;
    let mut at = 0;
    while at < bytes.len() {
        let kind = KINDS[usize::from(bytes[at])];
        // A character outside ASCII counts by itself: three tokens beyond the basic plane.
        if kind == Kind::Other {
            let (length, cost) = match bytes[at] {
                0xf0.. => (4, 3),
                0xe0.. => (3, 1),
                0x80.. => (2, 1),
                _ => (1, 1),
            };
            tokens += cost;
            at += length;
            continue;
        }
        let mut end = at + 1;
        while end < bytes.len() && KINDS[usize::from(bytes[end])] == kind {
            end += 1;
        }
        let run = &bytes[at..end];
        tokens += match kind {
            Kind::Letter => letters(run),
            Kind::Digit => run.len().div_ceil(3),
            // A lone space joins the next word; a run costs one token per eight characters.
            Kind::Space if run.len() == 1 && run != b"\n" => 0,
            Kind::Space => run.len().div_ceil(8),
            Kind::Mark => marks(run),
            Kind::Other => 0,
        };
        at = end;
    }
    if text.is_empty() {
        0
    } else {
        tokens.max(1)
    }
}

/// What a byte of UTF-8 text is counted as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Letter,
    Digit,
    Space,
    Mark,
    /// Counted one character at a time.
    Other,
}

const KINDS: [Kind; 256] = {
    let mut kinds = [Kind::Other; 256];
    let mut byte = 0u8;
    while byte < 0x80 {
        kinds[byte as usize] = if byte.is_ascii_alphabetic() {
            Kind::Letter
        } else if byte.is_ascii_digit() {
            Kind::Digit
        } else if byte.is_ascii_whitespace() {
            Kind::Space
        } else if byte.is_ascii_punctuation() {
            Kind::Mark
        } else {
            Kind::Other
        };
        byte += 1;
    }
    kinds
};

/// A run of ASCII letters, split where a capital starts a new word (`camelCase`, `HTTPServer`).
fn letters(bytes: &[u8]) -> usize {
    let mut tokens = 0;
    let mut start = 0;
    for i in 1..=bytes.len() {
        let boundary = i == bytes.len()
            || (bytes[i].is_ascii_uppercase()
                && (bytes[i - 1].is_ascii_lowercase()
                    || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase)));
        if boundary {
            tokens += word(&bytes[start..i]);
            start = i;
        }
    }
    tokens
}

fn word(word: &[u8]) -> usize {
    let len = word.len();
    if len > 20 {
        len.div_ceil(2)
    } else if len > 1 && word.iter().all(u8::is_ascii_uppercase) {
        len.div_ceil(4)
    } else {
        1 + len.saturating_sub(9).div_ceil(4)
    }
}

/// A run of ASCII punctuation: a repeated mark merges by eights, distinct marks pair up.
fn marks(run: &[u8]) -> usize {
    let mut tokens = 0;
    let mut singles: usize = 0;
    for group in run.chunk_by(|a, b| a == b) {
        if group.len() == 1 {
            singles += 1;
        } else {
            tokens += singles.div_ceil(2) + group.len().div_ceil(8);
            singles = 0;
        }
    }
    tokens + singles.div_ceil(2)
}

/// One candidate, or one neighbor of an included candidate.
#[derive(Clone, Debug)]
pub struct PackItem {
    pub id: String,
    /// The full stored text; a passage is cut from it.
    pub text: Option<String>,
    pub role: Option<TurnRole>,
    /// Facts differing in status, subject, entities, source, metadata, event time, validity or
    /// role are never duplicates of one another.
    pub status: FactStatus,
    pub subject: Option<String>,
    /// Sorted.
    pub entities: Vec<String>,
    pub source: Option<String>,
    pub metadata: serde_json::Value,
    pub event_time: Option<Millis>,
    pub valid_from: Option<Millis>,
    pub valid_to: Option<Millis>,
    /// Event time, else ingest time: the chronological key.
    pub time: Option<Millis>,
    pub session: Option<(String, u32)>,
    /// False for a result that must be delivered whole or not at all.
    pub cuttable: bool,
    pub semantic_score: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct PackRequest {
    pub token_budget: u32,
    pub passage_tokens: u32,
    pub dedupe: Dedupe,
    /// Every neighbor left out is listed, so all are read even once nothing more can be added.
    pub explain: bool,
    /// At most this many results.
    pub limit: Option<usize>,
    pub order: RecallOrder,
}

/// Where an included result came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackSource {
    /// Index into the candidate list.
    Candidate(usize),
    /// The id of a neighbor turn.
    Neighbor(String),
}

#[derive(Clone, Debug)]
pub struct PackedItem {
    pub source: PackSource,
    /// The delivered text: the whole text, or the passage `packed.passage` locates.
    pub text: String,
    pub packed: PackedResult,
    pub reason: PackReason,
}

#[derive(Clone, Debug)]
pub struct PackOutcome {
    /// In the requested order.
    pub included: Vec<PackedItem>,
    /// Every candidate not included, with `cut` always filled.
    pub summary: PackingSummary,
}

struct Prepared {
    start: usize,
    end: usize,
    tokens: usize,
}

/// Which query terms a text holds. A word is stemmed once however often it recurs, so reading
/// the candidates costs little more than splitting them into words.
struct Matcher {
    analyzer: Analyzer,
    /// The query's terms, sorted and distinct.
    wanted: Vec<String>,
    /// A word to its index in `wanted`, or `None`.
    words: HashMap<Box<str>, Option<u32>, foldhash::fast::RandomState>,
    lower: String,
    seen: Vec<bool>,
}

impl Matcher {
    fn new(analyzer: Analyzer, query: &str) -> Self {
        let wanted: BTreeSet<String> = analyzer.tokens(query, true).into_iter().collect();
        Self {
            analyzer,
            seen: vec![false; wanted.len()],
            wanted: wanted.into_iter().collect(),
            words: HashMap::default(),
            lower: String::new(),
        }
    }

    /// Adds the query term `word` stems to, if it is one not yet in `hits`.
    fn see(&mut self, word: &str, hits: &mut Vec<u32>) {
        let found = match self.words.get(word) {
            Some(&found) => found,
            None => {
                let term = self.analyzer.term(word, true, &mut self.lower);
                let found = self
                    .wanted
                    .binary_search_by(|wanted| wanted.as_str().cmp(&term))
                    .ok()
                    .map(|at| at as u32);
                self.words.insert(word.into(), found);
                found
            }
        };
        if let Some(at) = found {
            if !std::mem::replace(&mut self.seen[at as usize], true) {
                hits.push(at);
            }
        }
    }

    /// The indexes of the query terms in `text`, ascending.
    fn hits(&mut self, text: &str) -> Vec<u32> {
        let mut hits = Vec::new();
        if self.wanted.is_empty() {
            return hits;
        }
        let text = self.analyzer.prepare(text);
        self.seen.fill(false);
        if self.analyzer.splits_alphanumeric() {
            // The words of these analyzers, without collecting them first.
            for word in text.split(|c: char| !c.is_alphanumeric()) {
                if !word.is_empty() {
                    self.see(word, &mut hits);
                }
            }
        } else {
            for word in self.analyzer.words(&text) {
                self.see(word, &mut hits);
            }
        }
        hits.sort_unstable();
        hits
    }
}

struct Kept {
    /// The included item, without its text.
    item: PackItem,
    /// The normalized full text.
    exact: String,
    /// The delivered text; the fields from here on serve only similarity.
    text: String,
    terms: Vec<String>,
    shingles: Vec<u64>,
    guard: Vec<String>,
}

struct Packer<'a> {
    matcher: Matcher,
    request: &'a PackRequest,
    /// The weight of each query term in the candidate list.
    weights: Vec<f64>,
    total_weight: f64,
    cap: usize,
    used: usize,
    kept: Vec<Kept>,
    best_coverage: f64,
    top_semantic: Option<f64>,
}

impl Packer<'_> {
    /// The range of `text` to deliver and its token count; none when no passage fits.
    fn prepare(&mut self, text: &str, cuttable: bool) -> Option<Prepared> {
        let tokens = estimate_tokens(text);
        if !cuttable || tokens <= self.cap {
            return Some(Prepared {
                start: 0,
                end: text.len(),
                tokens,
            });
        }
        let segments = segments(text, self.cap);
        let costs: Vec<usize> = segments
            .iter()
            .map(|&(a, b)| estimate_tokens(&text[a..b]))
            .collect();
        let hits: Vec<Vec<u32>> = segments
            .iter()
            .map(|&(a, b)| self.matcher.hits(&text[a..b]))
            .collect();
        let blank: Vec<bool> = segments
            .iter()
            .map(|&(a, b)| text[a..b].trim().is_empty())
            .collect();
        // How often the window holds each query term.
        let mut counts = vec![0usize; self.weights.len()];
        let (mut end, mut cost, mut filled) = (0, 0, 0usize);
        // (weight, first segment, one past the last).
        let mut best: Option<(f64, usize, usize)> = None;
        for start in 0..segments.len() {
            while end < segments.len() && (end <= start || cost + costs[end] <= self.cap) {
                cost += costs[end];
                filled += usize::from(!blank[end]);
                for &term in &hits[end] {
                    counts[term as usize] += 1;
                }
                end += 1;
            }
            // Summed in term order, so equal windows weigh exactly the same.
            let weight = counts
                .iter()
                .zip(&self.weights)
                .filter(|(&count, _)| count > 0)
                .fold(0.0, |sum, (_, weight)| sum + weight);
            if filled > 0 && best.is_none_or(|(most, ..)| weight > most) {
                best = Some((weight, start, end));
            }
            cost -= costs[start];
            filled -= usize::from(!blank[start]);
            for &term in &hits[start] {
                counts[term as usize] -= 1;
            }
        }
        let (_, first, mut last) = best?;
        while last > first {
            let raw = &text[segments[first].0..segments[last - 1].1];
            let trimmed = raw.trim();
            let tokens = estimate_tokens(trimmed);
            if tokens <= self.cap {
                if trimmed.is_empty() {
                    return None;
                }
                let start = segments[first].0 + (raw.len() - raw.trim_start().len());
                return Some(Prepared {
                    start,
                    end: start + trimmed.len(),
                    tokens,
                });
            }
            last -= 1;
        }
        None
    }

    fn duplicate_of(&self, candidate: &Kept) -> Option<String> {
        let similar = self.request.dedupe == Dedupe::Mode(DedupeMode::Similar);
        self.kept
            .iter()
            .find(|kept| {
                same_fact(&kept.item, &candidate.item)
                    && (kept.exact == candidate.exact
                        || similar
                            && kept.guard == candidate.guard
                            && (kept.text == candidate.text
                                || (!kept.terms.is_empty() && kept.terms == candidate.terms)
                                || near(&kept.shingles, &candidate.shingles)))
            })
            .map(|kept| kept.item.id.clone())
    }

    /// Takes `item` if it fits and is no duplicate; otherwise says why not. The duplicate test
    /// reads the whole text, so it comes last. `hits` are the query terms of the whole text.
    fn admit(
        &mut self,
        item: &PackItem,
        prepared: Option<&Prepared>,
        hits: &[u32],
        source: PackSource,
        reason: PackReason,
    ) -> std::result::Result<PackedItem, PackingCut> {
        let cut = |reason, tokens: usize, duplicate_of| PackingCut {
            id: item.id.clone(),
            reason,
            tokens: saturate(tokens),
            duplicate_of,
        };
        let Some(full) = item.text.as_deref() else {
            return Err(cut(PackReason::NoText, 0, None));
        };
        let Some(prepared) = prepared else {
            return Err(cut(PackReason::OverBudget, estimate_tokens(full), None));
        };
        if self
            .request
            .limit
            .is_some_and(|limit| self.kept.len() >= limit)
        {
            return Err(cut(PackReason::Limit, prepared.tokens, None));
        }
        if self.used + prepared.tokens > self.request.token_budget as usize {
            return Err(cut(PackReason::OverBudget, prepared.tokens, None));
        }
        let text = &full[prepared.start..prepared.end];
        let dedupe = self.request.dedupe != Dedupe::Flag(false);
        let similar = self.request.dedupe == Dedupe::Mode(DedupeMode::Similar);
        let terms = if similar {
            self.matcher.analyzer.tokens(text, true)
        } else {
            Vec::new()
        };
        let candidate = Kept {
            item: PackItem {
                id: item.id.clone(),
                text: None,
                role: item.role,
                status: item.status,
                subject: item.subject.clone(),
                entities: item.entities.clone(),
                source: item.source.clone(),
                metadata: item.metadata.clone(),
                event_time: item.event_time,
                valid_from: item.valid_from,
                valid_to: item.valid_to,
                time: None,
                session: None,
                cuttable: item.cuttable,
                semantic_score: None,
            },
            exact: if dedupe {
                normalized(full)
            } else {
                String::new()
            },
            shingles: shingles(&terms),
            guard: if similar { guard(text) } else { Vec::new() },
            text: if similar {
                text.to_owned()
            } else {
                String::new()
            },
            terms,
        };
        if dedupe {
            if let Some(other) = self.duplicate_of(&candidate) {
                return Err(cut(PackReason::Duplicate, prepared.tokens, Some(other)));
            }
        }
        self.used += prepared.tokens;
        if !self.weights.is_empty() {
            let passage_hits;
            let delivered = if text.len() == full.len() {
                hits
            } else {
                passage_hits = self.matcher.hits(text);
                &passage_hits
            };
            // Folded from 0.0: an empty float `sum` is -0.0.
            let found = delivered
                .iter()
                .fold(0.0, |sum, &term| sum + self.weights[term as usize]);
            self.best_coverage = self.best_coverage.max(found / self.total_weight);
        }
        if let Some(score) = item.semantic_score {
            self.top_semantic = Some(self.top_semantic.map_or(score, |top| top.max(score)));
        }
        self.kept.push(candidate);
        let passage = (prepared.start != 0 || prepared.end != full.len())
            .then(|| passage(full, prepared.start, prepared.end));
        Ok(PackedItem {
            source,
            text: text.to_owned(),
            packed: PackedResult {
                tokens: saturate(prepared.tokens),
                passage,
                neighbor_of: None,
            },
            reason,
        })
    }
}

fn saturate(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn passage(text: &str, start: usize, end: usize) -> Passage {
    let utf16 = |s: &str| saturate(s.encode_utf16().count());
    let chars = |s: &str| saturate(s.chars().count());
    let (before, inside) = (&text[..start], &text[start..end]);
    Passage {
        start_byte: saturate(start),
        end_byte: saturate(end),
        start_utf16: utf16(before),
        end_utf16: utf16(before) + utf16(inside),
        start_char: chars(before),
        end_char: chars(before) + chars(inside),
    }
}

/// Byte ranges that cover `text`, ending after newlines and sentence ends, each at most `cap`
/// tokens where a single character allows it.
fn segments(text: &str, cap: usize) -> Vec<(usize, usize)> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let spaced = chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if c == '\n' || matches!(c, '。' | '！' | '？') || (matches!(c, '.' | '!' | '?') && spaced)
        {
            let end = at + c.len_utf8();
            sentences.push((start, end));
            start = end;
        }
    }
    if start < text.len() {
        sentences.push((start, text.len()));
    }
    let mut segments = Vec::with_capacity(sentences.len());
    for (start, end) in sentences {
        if estimate_tokens(&text[start..end]) <= cap {
            segments.push((start, end));
            continue;
        }
        let mut piece = (start, start);
        let mut cost = 0;
        for word in spaced_words(&text[start..end]) {
            let tokens = estimate_tokens(word);
            if cost + tokens > cap && piece.1 > piece.0 {
                segments.push(piece);
                piece = (piece.1, piece.1);
                cost = 0;
            }
            if tokens > cap {
                split_word(text, piece.1, piece.1 + word.len(), cap, &mut segments);
                piece = (piece.1 + word.len(), piece.1 + word.len());
            } else {
                piece.1 += word.len();
                cost += tokens;
            }
        }
        if piece.1 > piece.0 {
            segments.push(piece);
        }
    }
    segments
}

/// The words of `text`, each with all the whitespace after it, so that their token counts add up.
fn spaced_words(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let space = text.find(char::is_whitespace).unwrap_or(text.len());
        let next = text.len() - text[space..].trim_start().len();
        let (word, rest) = text.split_at(next);
        text = rest;
        Some(word)
    })
}

/// Splits an unbroken run at character boundaries into pieces of at most `cap` tokens.
fn split_word(
    text: &str,
    mut start: usize,
    end: usize,
    cap: usize,
    into: &mut Vec<(usize, usize)>,
) {
    while start < end {
        let rest = &text[start..end];
        // No counted character is cheaper than an eighth of a token, which bounds the search.
        let bounds: Vec<usize> = rest
            .char_indices()
            .map(|(at, c)| at + c.len_utf8())
            .take(cap.saturating_mul(8))
            .collect();
        let fit = bounds.partition_point(|&b| estimate_tokens(&rest[..b]) <= cap);
        let length = bounds[fit.saturating_sub(1)];
        into.push((start, start + length));
        start += length;
    }
}

fn shingles(terms: &[String]) -> Vec<u64> {
    let mut shingles: Vec<u64> = terms
        .windows(3)
        .map(|window| {
            // Compared only within one call, so the hasher need not be stable across builds.
            let mut hasher = DefaultHasher::new();
            window.hash(&mut hasher);
            hasher.finish()
        })
        .collect();
    shingles.sort_unstable();
    shingles.dedup();
    shingles
}

/// Whether two shingle sets have a Jaccard similarity of at least 0.9.
fn near(a: &[u64], b: &[u64]) -> bool {
    let (small, large) = (a.len().min(b.len()), a.len().max(b.len()));
    if small == 0 || small * 10 < large * 9 {
        return false;
    }
    let shared = a.iter().filter(|x| b.binary_search(x).is_ok()).count();
    shared * 10 >= (a.len() + b.len() - shared) * 9
}

/// The words that keep two otherwise similar texts apart: numbers and English negators.
fn guard(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '’'))
        .filter_map(|word| {
            let word = word.to_lowercase();
            let guarded = word.chars().any(char::is_numeric)
                || NEGATORS.contains(&word.as_str())
                || word.ends_with("n't")
                || word.ends_with("n’t");
            guarded.then_some(word)
        })
        .collect();
    words.sort_unstable();
    words
}

/// Whether the two can be copies of one fact, their texts aside.
fn same_fact(a: &PackItem, b: &PackItem) -> bool {
    a.role == b.role
        && a.status == b.status
        && a.event_time == b.event_time
        && a.valid_from == b.valid_from
        && a.valid_to == b.valid_to
        && a.subject == b.subject
        && a.entities == b.entities
        && a.source == b.source
        && a.metadata == b.metadata
}

/// `text` in lower case with single spaces and without a final period. Any other final
/// punctuation stays: a question or an exclamation is not the statement.
fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().flat_map(char::to_lowercase));
    }
    let kept = out
        .strip_suffix(['.', '。'])
        .map_or(out.len(), |rest| rest.trim_end().len());
    // A lone period is compared as it stands.
    if kept > 0 {
        out.truncate(kept);
    }
    out
}

/// The chronological key of an item: undated last, then time, session, position and id.
fn when(item: &PackItem) -> (bool, Option<Millis>, Option<&(String, u32)>, &str) {
    (
        item.time.is_none(),
        item.time,
        item.session.as_ref(),
        &item.id,
    )
}

impl WarmCore {
    /// Selects from `candidates`, best first, what `request` delivers for `query`. `neighbors`
    /// returns the eligible turns next to an included one; they fill only what is left over.
    pub fn pack_recall(
        &self,
        query: &str,
        candidates: &[PackItem],
        request: &PackRequest,
        mut neighbors: impl FnMut(&str) -> Result<Vec<PackItem>>,
    ) -> Result<PackOutcome> {
        let mut matcher = Matcher::new(self.analyzer(), query);
        let found: Vec<Vec<u32>> = candidates
            .iter()
            .map(|item| {
                item.text
                    .as_deref()
                    .map_or_else(Vec::new, |text| matcher.hits(text))
            })
            .collect();
        let mut frequency = vec![0usize; matcher.wanted.len()];
        for &term in found.iter().flatten() {
            frequency[term as usize] += 1;
        }
        let weights: Vec<f64> = frequency
            .iter()
            .map(|&df| (1.0 + (candidates.len() + 1) as f64 / (1.0 + df as f64)).ln())
            .collect();
        let budget = request.token_budget;
        let mut packer = Packer {
            matcher,
            request,
            total_weight: weights.iter().fold(0.0, |sum, w| sum + w),
            weights,
            cap: request.passage_tokens.min((budget / 4).max(32)).min(budget) as usize,
            used: 0,
            kept: Vec::new(),
            best_coverage: 0.0,
            top_semantic: None,
        };
        let prepared: Vec<Option<Prepared>> = candidates
            .iter()
            .map(|item| {
                item.text
                    .as_deref()
                    .and_then(|text| packer.prepare(text, item.cuttable))
            })
            .collect();
        let priority = |i: usize| {
            let tokens = prepared[i].as_ref().map_or(0, |p| p.tokens);
            1.0 / (60 + i + 1) as f64 / (tokens.max(DENSITY_FLOOR) as f64).sqrt()
        };
        let mut by_density: Vec<usize> = (0..candidates.len()).collect();
        by_density.sort_by(|&a, &b| {
            (a >= TOP_RANKS)
                .cmp(&(b >= TOP_RANKS))
                .then_with(|| {
                    if a < TOP_RANKS {
                        Ordering::Equal
                    } else {
                        priority(b).total_cmp(&priority(a))
                    }
                })
                .then(a.cmp(&b))
        });
        // Candidate index, or `candidates.len() + n` for the n-th neighbor, and the item.
        let mut included: Vec<(usize, Cow<'_, PackItem>, PackedItem)> = Vec::new();
        let mut cut = Vec::new();
        // Rank order and density order take turns, whichever has spent less going next, so
        // neither can leave the other less than half the budget. Each candidate is tried once.
        let mut queues = [
            (0..candidates.len()).collect::<Vec<_>>().into_iter(),
            by_density.into_iter(),
        ];
        let mut spent = [0usize; 2];
        let mut open = [true; 2];
        let mut tried = vec![false; candidates.len()];
        while let Some(side) = (0..2)
            .filter(|&side| open[side])
            .min_by_key(|&side| spent[side])
        {
            let Some(i) = queues[side].find(|&i| !tried[i]) else {
                open[side] = false;
                continue;
            };
            tried[i] = true;
            let reason = [PackReason::Rank, PackReason::Density][side];
            match packer.admit(
                &candidates[i],
                prepared[i].as_ref(),
                &found[i],
                PackSource::Candidate(i),
                reason,
            ) {
                Ok(packed) => {
                    spent[side] += packed.packed.tokens as usize;
                    included.push((i, Cow::Borrowed(&candidates[i]), packed));
                }
                Err(left) => cut.push(left),
            }
        }
        let mut seen: HashSet<String> = candidates.iter().map(|item| item.id.clone()).collect();
        let main = included.len();
        let mut added = 0;
        for n in 0..main {
            // A full budget or `k` admits nothing more, so nothing more needs reading.
            let limited = request
                .limit
                .is_some_and(|limit| packer.kept.len() >= limit);
            let full = limited || packer.used >= budget as usize;
            if full && !request.explain {
                break;
            }
            let of = included[n].1.id.clone();
            for item in neighbors(&of)? {
                if !seen.insert(item.id.clone()) {
                    continue;
                }
                let prepared = item
                    .text
                    .as_deref()
                    .and_then(|text| packer.prepare(text, item.cuttable));
                let hits = item
                    .text
                    .as_deref()
                    .map_or_else(Vec::new, |text| packer.matcher.hits(text));
                let source = PackSource::Neighbor(item.id.clone());
                let reason = PackReason::Neighbor;
                // Nothing more is taken, even a text that counts no token: `explain` only lists.
                if full {
                    cut.push(PackingCut {
                        id: item.id.clone(),
                        reason: if limited {
                            PackReason::Limit
                        } else {
                            PackReason::OverBudget
                        },
                        tokens: saturate(prepared.as_ref().map_or(0, |p| p.tokens)),
                        duplicate_of: None,
                    });
                    continue;
                }
                match packer.admit(&item, prepared.as_ref(), &hits, source, reason) {
                    Ok(mut packed) => {
                        packed.packed.neighbor_of = Some(of.clone());
                        included.push((candidates.len() + added, Cow::Owned(item), packed));
                        added += 1;
                    }
                    Err(left) => cut.push(left),
                }
            }
        }
        match request.order {
            RecallOrder::Relevance => included.sort_by_key(|(rank, ..)| *rank),
            RecallOrder::Chronological => included.sort_by(|a, b| when(&a.1).cmp(&when(&b.1))),
        }
        Ok(PackOutcome {
            summary: PackingSummary {
                token_budget: budget,
                tokens_used: saturate(packer.used),
                estimator: ESTIMATOR.to_owned(),
                candidates: saturate(candidates.len()),
                coverage: (!packer.weights.is_empty()).then_some(packer.best_coverage.min(1.0)),
                top_semantic_score: packer.top_semantic,
                cut: Some(cut),
            },
            included: included.into_iter().map(|(.., packed)| packed).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimator_counts_by_rule() {
        for (text, tokens) in [
            ("", 0),
            (" ", 1),
            ("a b", 2),
            ("the harbour ferry", 3),
            ("abcdefghi", 1),
            ("abcdefghij", 2),
            ("abcdefghijklmn", 3),
            ("abcdefghijklmnopqrst", 4),
            ("abcdefghijklmnopqrstu", 11),
            ("camelCase", 2),
            ("HTTPServer", 2),
            ("NASA", 1),
            ("ZYGOTE", 2),
            ("123", 1),
            ("1234", 2),
            ("a  b", 3),
            ("a\nb", 3),
            ("a.", 2),
            ("):", 1),
            ("):;", 2),
            ("--------", 1),
            ("---------", 2),
            ("a**:", 3),
            ("é", 1),
            ("日本", 2),
            ("😀", 3),
        ] {
            assert_eq!(estimate_tokens(text), tokens, "{text:?}");
        }
    }

    #[test]
    fn segments_cover_the_text_within_the_cap() {
        for text in [
            "One. Two! Three?\nFour without end",
            "版本。更新！\n",
            &"word ".repeat(100),
            &"é".repeat(100),
            &"-=".repeat(100),
            &format!("a{}b", " ".repeat(500)),
            &format!("a.{}b", "\n".repeat(500)),
            &"word \t\r\n  ".repeat(100),
            &format!("{}end{}", " ".repeat(300), "\n ".repeat(300)),
        ] {
            for cap in [3, 7, 32] {
                let segments = segments(text, cap);
                let joined: String = segments.iter().map(|&(a, b)| &text[a..b]).collect();
                assert_eq!(joined, text, "{cap}");
                for (a, b) in segments {
                    assert!(estimate_tokens(&text[a..b]) <= cap, "{:?}", &text[a..b]);
                }
            }
        }
    }

    #[test]
    fn a_passage_is_never_only_whitespace() {
        let dir = tempfile::tempdir().unwrap();
        let core = WarmCore::new(256, Some(dir.path().display().to_string()), None).unwrap();
        for text in [
            format!("\n{}", "quartz ".repeat(200)),
            format!("{}{}", " \n".repeat(400), "quartz ".repeat(200)),
        ] {
            let item = PackItem {
                id: "a".into(),
                text: Some(text),
                role: None,
                status: FactStatus::Current,
                subject: None,
                entities: Vec::new(),
                source: None,
                metadata: serde_json::Value::Null,
                event_time: None,
                valid_from: None,
                valid_to: None,
                time: None,
                session: None,
                cuttable: true,
                semantic_score: None,
            };
            let request = PackRequest {
                token_budget: 7000,
                passage_tokens: 32,
                dedupe: Dedupe::default(),
                explain: false,
                limit: None,
                order: RecallOrder::Relevance,
            };
            let outcome = core
                .pack_recall("harbour", &[item], &request, |_| Ok(Vec::new()))
                .unwrap();
            assert_eq!(outcome.included.len(), 1);
            assert!(outcome.included[0].text.starts_with("quartz"));
        }
    }

    #[test]
    fn matching_finds_the_terms_tokenizing_finds() {
        let texts = [
            "The harbour ferries were LEAVING; a ferry's leave is left.",
            "Cafe\u{301} CAFÉ café naïve ΟΔΟΣ οδός İstanbul ISTANBUL",
            "版本更新了版本 ۱۲۳ 123 १२३ हिन्दी किताबें کتاب‌ها",
            "camelCase_snake-case x2 2x C++ $5 ... \n\t",
        ];
        let analyzers = "legacy english arabic danish dutch finnish french german greek hungarian \
                         italian norwegian portuguese romanian russian spanish swedish tamil \
                         turkish persian hindi bigram";
        for name in analyzers.split_whitespace() {
            let analyzer: Analyzer = name.parse().unwrap();
            for query in texts {
                let mut matcher = Matcher::new(analyzer, query);
                for text in texts.iter().chain(&texts) {
                    let terms: BTreeSet<String> = analyzer.tokens(text, true).into_iter().collect();
                    let expected: Vec<u32> = (0..matcher.wanted.len() as u32)
                        .filter(|&at| terms.contains(&matcher.wanted[at as usize]))
                        .collect();
                    assert_eq!(matcher.hits(text), expected, "{name} {query:?} {text:?}");
                }
            }
        }
    }

    #[test]
    fn explaining_does_not_change_what_is_included() {
        let dir = tempfile::tempdir().unwrap();
        let core = WarmCore::new(256, Some(dir.path().display().to_string()), None).unwrap();
        let item = |id: &str, text: &str| PackItem {
            id: id.into(),
            text: Some(text.into()),
            role: None,
            status: FactStatus::Current,
            subject: None,
            entities: Vec::new(),
            source: None,
            metadata: serde_json::Value::Null,
            event_time: None,
            valid_from: None,
            valid_to: None,
            time: None,
            session: None,
            cuttable: true,
            semantic_score: None,
        };
        for limit in [Some(1), None] {
            let ids = [false, true].map(|explain| {
                let request = PackRequest {
                    token_budget: 1,
                    passage_tokens: 32,
                    dedupe: Dedupe::default(),
                    explain,
                    limit,
                    order: RecallOrder::Relevance,
                };
                let outcome = core
                    .pack_recall("harbour", &[item("a", "harbour")], &request, |_| {
                        Ok(vec![item("empty", "")])
                    })
                    .unwrap();
                let ids: Vec<PackSource> = outcome.included.into_iter().map(|p| p.source).collect();
                ids
            });
            assert_eq!(ids[0], ids[1], "{limit:?}");
        }
    }
}
