// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! `forget`: what it removes, how survivors are re-linked and what it reports.

use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

use super::index::{Edge, Index};
use super::lineage::delete_order;
use super::recall::evaluate;
use super::stamp::{memory_sources, Stamp, KEY, PLAIN_DERIVED};
use super::types::*;
use super::write::{apply_placement, valid_id, CHUNK_WORDS, MAX_BATCH, MAX_LINKS, WRITE_ATTEMPTS};
use super::{Memory, MemoryError};
use crate::core::documents::{BatchTooLarge, DocumentInput};
use crate::core::WarmCore;

pub(super) const MAX_METADATA_BYTES: usize = 64 * 1024;
/// Terms of forgotten text a residual check looks for.
const MAX_RESIDUAL_TERMS: usize = 4096;
/// Facts a residual check reports.
const MAX_RESIDUAL: usize = 100;
const MIN_TERM_CHARS: usize = 3;
/// A term is distinctive when at most this many surviving facts hold it: one in a thousand,
/// within these bounds.
const MIN_HOLDERS: usize = 3;
const MAX_HOLDERS: usize = 64;
/// Older facts that only one removed fact supersedes, by their own `supersededBy`, and so
/// share its delete's transaction: few enough that they always fit.
const MAX_PINNED: usize = 64;

/// What one forget call has established, across the attempts a concurrent write forces.
#[derive(Default)]
pub(super) struct Progress {
    /// Ids whose removal committed.
    removed: BTreeSet<String>,
    revived: BTreeSet<String>,
    kept: BTreeSet<String>,
    /// Terms of the removed text. Held in memory for the call, never stored or reported.
    terms: BTreeSet<String>,
    residual: Option<(Vec<String>, bool)>,
    /// Some text could not be read, so the residual check did not complete.
    incomplete: bool,
}

impl Progress {
    fn report(&self, forgotten: Vec<String>, dry_run: bool, purged: bool) -> ForgetReport {
        let gone: HashSet<&String> = forgotten.iter().collect();
        let surviving = |ids: &BTreeSet<String>| {
            ids.iter()
                .filter(|id| !gone.contains(id))
                .cloned()
                .collect::<Vec<_>>()
        };
        ForgetReport {
            revived: surviving(&self.revived),
            derived_kept: surviving(&self.kept),
            residual: self.residual.as_ref().map(|(ids, _)| ids.clone()),
            residual_truncated: self.incomplete
                || self.residual.as_ref().is_some_and(|(_, cut)| *cut),
            forgotten,
            dry_run,
            purged,
        }
    }
}

/// What one attempt read before its first commit, so that later commits do not depend on an
/// index another thread may rebuild meanwhile.
struct Plan {
    /// Stored facts to remove, in removal order, each with those that must go with it.
    units: Vec<Vec<String>>,
    /// The same facts, flattened.
    order: Vec<String>,
    removing: HashSet<String>,
    stamps: HashMap<String, Stamp>,
    /// Ids the call reaches that are not stored; lineage naming them is scrubbed too.
    missing: HashSet<String>,
    /// What each removed or affected fact superseded.
    predecessors: HashMap<String, Vec<String>>,
    /// Who supersedes each removed or affected fact.
    superseders: HashMap<String, Vec<Edge>>,
    /// For each removed or missing id, the facts that may name it.
    named_by: HashMap<String, Vec<String>>,
}

impl Plan {
    /// The facts that stay stored once `dead` is removed and name one of `ids`, directly or
    /// through removed facts: an earlier transaction re-linked such a fact to an id that
    /// this one may remove.
    fn affected<'a>(
        &'a self,
        ids: impl Iterator<Item = &'a String>,
        dead: &HashSet<String>,
    ) -> BTreeSet<String> {
        let mut stack: Vec<&String> = ids.collect();
        let mut seen: HashSet<&String> = HashSet::new();
        let mut found = BTreeSet::new();
        while let Some(id) = stack.pop() {
            for namer in self.named_by.get(id).into_iter().flatten() {
                if !seen.insert(namer) {
                    continue;
                }
                if dead.contains(namer) {
                    stack.push(namer);
                } else {
                    found.insert(namer.clone());
                }
            }
        }
        found
    }

    fn superseders(&self, id: &str) -> &[Edge] {
        self.superseders.get(id).map_or(&[], Vec::as_slice)
    }

    /// The superseders that keep `id` superseded as it is now: the first to take effect and
    /// the first ingested, among those not in `dead`.
    fn keepers(&self, id: &str, dead: impl Fn(&String) -> bool) -> impl Iterator<Item = &String> {
        let live = || self.superseders(id).iter().filter(|edge| !dead(&edge.by));
        let effective = live().min_by_key(|edge| (edge.effective, edge.ingest, &edge.by));
        let ingest = live().min_by_key(|edge| (edge.ingest, edge.effective, &edge.by));
        effective.into_iter().chain(ingest).map(|edge| &edge.by)
    }
}

struct Rewrite {
    document: DocumentInput,
    old: Stamp,
    new: Stamp,
}

impl Rewrite {
    /// An upper bound on the metadata any transaction of the forget could give this fact:
    /// what it will hold and the links it holds now.
    fn most_bytes(&self) -> usize {
        let document = &self.document;
        let held = document
            .metadata
            .as_ref()
            .map_or(0, |m| m.to_string().len());
        let dropped = self
            .old
            .supersedes
            .iter()
            .filter(|id| !self.new.supersedes.contains(id))
            .chain(&self.old.superseded_by)
            .map(|id| Value::from(id.as_str()).to_string().len() + 1)
            .sum::<usize>();
        // And the key a stamp kept in the version would move to.
        let version = document.version.as_ref().map_or(0, String::len);
        held + version + dropped + 64
    }

    /// Whether nothing but its own `supersededBy` supersedes this fact once `dead` is gone,
    /// and it names one of `removed` there.
    fn hinted_only(&self, plan: &Plan, removed: &str, dead: &HashSet<String>) -> bool {
        self.old.superseded_by.iter().any(|by| by == removed)
            && plan
                .superseders(&self.document.id)
                .iter()
                .all(|edge| dead.contains(&edge.by))
    }
}

impl Memory {
    /// Removes facts. Idempotent: repeating a call removes nothing more.
    ///
    /// One transaction removes and re-links everything, so a crash leaves all of it done or
    /// none of it, up to 4096 changed facts, 8 MiB of rewritten text, 8 MiB of rewritten
    /// metadata, 1048576 rewritten embedding values and 32 MiB in all. A larger forget takes
    /// several: derived facts are removed before their sources and the matched facts last,
    /// so after a crash the same call finds and removes the rest. The crash does not finish
    /// it by itself.
    ///
    /// Without `include_chain`, `include_predecessors` or `include_derived` only the matched
    /// facts go, and a removed successor makes its predecessor current again. The text
    /// segment is zeroed and synced before this returns.
    ///
    /// With `purge` (the default) the delete is also recorded durably as a purge before it
    /// commits, so a crash cannot leave the deleted text without an obligation to erase it.
    /// With `synchronous` the store then compacts and overwrites what the compaction replaced
    /// before returning (`purged` is `true`: no file keeps the deleted text). Otherwise the
    /// scrub is deferred: it runs when `DEFERRED_BATCH` purges are waiting, at the next
    /// `compact`, `compact_scrubbing` or open, whichever comes first, and covers every
    /// deferred purge at once (`purged` is `false` unless this call ran it). Without `purge`
    /// the journal keeps the deleted frames until some later compaction.
    pub fn forget(&self, scope: &ForgetScope, options: &ForgetOptions) -> Result<ForgetReport> {
        if let ForgetScope::Episode { episode } = scope {
            check!(
                !(options.include_derived
                    || options.include_predecessors
                    || options.residual_check),
                "an episode has no lineage: includeDerived, includePredecessors and \
                 residualCheck apply to facts"
            );
            return self.forget_episode(episode, options);
        }
        let mut progress = Progress::default();
        for _ in 0..WRITE_ATTEMPTS {
            let Some(before) = self.planning_revision()? else {
                continue;
            };
            if let Some(report) = self.forget_at_revision(scope, options, before, &mut progress)? {
                return Ok(report);
            }
        }
        Err(MemoryError::Concurrent(
            "memory changed during forgetting; retry to finish any committed prefix".into(),
        )
        .into())
    }

    /// Ends a purge whose deletes committed: scrubs now when asked to, otherwise leaves the
    /// durable ticket for the next scrubbing compaction. Whether the text is erased.
    fn end_purge(&self, ticket: crate::core::PurgeTicket, options: &ForgetOptions) -> Result<bool> {
        if options.synchronous {
            self.core.finish_purge(ticket)?;
            Ok(true)
        } else {
            self.core.defer_purge(ticket)
        }
    }

    pub(super) fn forget_at_revision(
        &self,
        scope: &ForgetScope,
        options: &ForgetOptions,
        before: u64,
        progress: &mut Progress,
    ) -> Result<Option<ForgetReport>> {
        let plan = self.plan_forget(scope, options)?;
        let dead = &plan.removing;
        let affected = plan.affected(plan.order.iter().chain(&plan.missing), dead);
        let rewrites = rewrite_all(&self.core, &plan, affected, dead)?;
        self.check_size(&plan, &rewrites)?;
        let revived = self.revived(&plan, &rewrites)?;
        let kept = self.derived_kept(&plan);
        if options.residual_check {
            for id in &plan.order {
                match self.core.get_document(id) {
                    Ok(document) => {
                        if let Some(text) = document.and_then(|d| d.text) {
                            progress.terms.extend(residual_terms(&self.core, &text));
                        }
                    }
                    Err(_) => progress.incomplete = true,
                }
            }
        }
        let mut forgotten = plan.order.clone();
        forgotten.sort_unstable();
        if options.dry_run || (plan.order.is_empty() && rewrites.is_empty()) {
            if !self.core.memory_revision_matches(before) {
                return Ok(None);
            }
            progress.revived.extend(revived);
            progress.kept.extend(kept);
            if options.dry_run {
                self.check_residual(options, dead, progress);
                return Ok(Some(progress.report(forgotten, true, false)));
            }
            let forgotten: Vec<String> = progress.removed.iter().cloned().collect();
            let mut purged = false;
            // A call that committed its deletes and then failed to purge left the text for
            // this one to erase.
            if forgotten.is_empty()
                && options.purge
                && options.synchronous
                && self.core.purge_pending()
            {
                crate::core::error::after_commit(
                    "forgotten-data purge",
                    self.core.compact_scrubbing(),
                )?;
                purged = true;
            }
            if !forgotten.is_empty() {
                crate::core::error::after_commit(
                    "forgotten-text synchronization",
                    self.core.sync_text_segment(),
                )?;
                if options.purge {
                    // The deletes are already committed (an earlier attempt), so the purge
                    // can be marked and ended in one step.
                    let ticket = self.core.mark_purge_pending()?;
                    purged = crate::core::error::after_commit(
                        "forgotten-data purge",
                        self.end_purge(ticket, options),
                    )?;
                }
                if let Some(observer) = &self.observer {
                    observer.on_forgotten(&forgotten);
                }
            }
            self.check_residual(options, dead, progress);
            return Ok(Some(progress.report(forgotten, false, purged)));
        }
        let ticket = if options.purge {
            // Durable before the first delete commits, so a crash from here on is finished by
            // the next open.
            Some(self.core.mark_purge_pending()?)
        } else {
            None
        };
        let changes: Vec<(String, Stamp, Stamp)> = rewrites
            .iter()
            .map(|r| (r.document.id.clone(), r.old.clone(), r.new.clone()))
            .collect();
        let mut revision = before;
        let finished = self.commit_forget(&plan, rewrites, &mut revision, &mut progress.removed);
        if revision != before {
            progress.revived.extend(revived);
            progress.kept.extend(kept);
        }
        if !finished? {
            return Ok(None);
        }
        crate::core::error::after_commit(
            "forgotten-text synchronization",
            self.core.sync_text_segment(),
        )?;
        // Several transactions rewrite what only the store knows by now: rebuild then.
        let commits = revision.wrapping_sub(before);
        if commits == 1 {
            self.settle(before, commits, |index| {
                for (id, stamp) in &plan.stamps {
                    index.remove(id, stamp);
                }
                for (id, old, new) in &changes {
                    index.relink(id, old, new);
                }
                true
            });
        } else {
            self.index.write().revision = None;
        }
        let mut purged = false;
        if let Some(ticket) = ticket {
            purged = crate::core::error::after_commit(
                "forgotten-data purge",
                self.end_purge(ticket, options),
            )?;
            if purged {
                self.index.write().revision = None;
            }
        }
        let forgotten: Vec<String> = progress.removed.iter().cloned().collect();
        if let Some(observer) = &self.observer {
            observer.on_forgotten(&forgotten);
        }
        self.check_residual(options, dead, progress);
        Ok(Some(progress.report(forgotten, false, purged)))
    }

    /// Looks for forgotten terms in what survives. It only reports: a failure leaves the
    /// check marked incomplete and never stops a removal.
    fn check_residual(
        &self,
        options: &ForgetOptions,
        dead: &HashSet<String>,
        progress: &mut Progress,
    ) {
        if !options.residual_check {
            return;
        }
        // Facts and MCP memories: a plain document carries no stamp.
        match residual_matches(&self.core, &progress.terms, dead, |version, metadata| {
            Stamp::from_parts(version, metadata).is_some() || metadata.get("hms.created").is_some()
        }) {
            Ok(found) => progress.residual = Some(found),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "residual check did not complete");
                progress.incomplete = true;
            }
        }
    }

    fn plan_forget(&self, scope: &ForgetScope, options: &ForgetOptions) -> Result<Plan> {
        let matched = self.resolve_scope(scope)?;
        let index = self.index.read();
        let mut chain = BTreeSet::new();
        if options.include_chain {
            for id in &matched {
                chain.extend(index.component(id));
            }
        }
        let mut older = BTreeSet::new();
        if options.include_predecessors {
            // One walk for all of them: a walk per fact is quadratic on a long chain.
            let mut stack: Vec<String> = matched.iter().chain(&chain).cloned().collect();
            while let Some(id) = stack.pop() {
                if !older.contains(&id) {
                    stack.extend(index.direct_predecessors(&id).iter().cloned());
                    older.insert(id);
                }
            }
        }
        let reached = delete_order(&matched, |id| {
            // Older matched facts go first, so that none is left current by the removal of
            // a newer one.
            let mut next: Vec<String> = index
                .direct_predecessors(id)
                .iter()
                .filter(|older| matched.contains(*older))
                .cloned()
                .collect();
            if chain.contains(id) {
                next.extend(index.edges(id).iter().map(|edge| edge.by.clone()));
            }
            if chain.contains(id) || older.contains(id) {
                next.extend(index.direct_predecessors(id).iter().cloned());
            }
            if options.include_derived {
                next.extend(index.dependents(id).cloned());
            }
            next
        });
        drop(index);
        let mut plan = Plan {
            units: Vec::new(),
            order: Vec::new(),
            removing: HashSet::new(),
            stamps: HashMap::new(),
            missing: HashSet::new(),
            predecessors: HashMap::new(),
            superseders: HashMap::new(),
            named_by: HashMap::new(),
        };
        let mut stored = Vec::new();
        for id in reached {
            match self.core.get_document_info(&id)? {
                Some(info) => {
                    let stamp = lineage(&self.core, &id, &info.version, &info.metadata)?;
                    plan.stamps.insert(id.clone(), stamp.unwrap_or_default());
                    plan.removing.insert(id.clone());
                    stored.push(id);
                }
                None => {
                    plan.missing.insert(id);
                }
            }
        }
        let index = self.index.read();
        for id in stored.iter().chain(&plan.missing) {
            let mut named: Vec<String> = index.dependents(id).cloned().collect();
            if plan.removing.contains(id) {
                named.extend(index.edges(id).iter().map(|edge| edge.by.clone()));
                // An older fact that arrived late names its superseder.
                named.extend(index.direct_predecessors(id).iter().cloned());
            }
            for fact in named.iter().chain([id]) {
                plan.predecessors
                    .insert(fact.clone(), index.direct_predecessors(fact).to_vec());
                plan.superseders
                    .insert(fact.clone(), index.edges(fact).to_vec());
            }
            if !named.is_empty() {
                plan.named_by.insert(id.clone(), named);
            }
        }
        drop(index);
        plan.units = units(&plan, &matched, stored);
        plan.order = plan.units.concat();
        Ok(plan)
    }

    /// Refuses, before anything is written, a forget that would need several transactions
    /// and could not be sure to finish them. A forget that fits one is left to it.
    fn check_size(&self, plan: &Plan, rewrites: &[Rewrite]) -> Result<()> {
        let overfull = rewrites
            .iter()
            .find(|r| r.most_bytes() > MAX_METADATA_BYTES);
        let mut hinted: HashMap<&str, usize> = HashMap::new();
        for rewrite in rewrites {
            for by in &rewrite.old.superseded_by {
                if plan.removing.contains(by) && rewrite.hinted_only(plan, by, &plan.removing) {
                    *hinted.entry(by).or_default() += 1;
                }
            }
        }
        let crowded = hinted.into_iter().find(|(_, count)| *count > MAX_PINNED);
        if overfull.is_none() && crowded.is_none() {
            return Ok(());
        }
        let documents = rewrites.iter().map(|r| r.document.clone()).collect();
        if plan.order.len() + rewrites.len() <= MAX_BATCH
            && self.core.memory_documents_fit(documents, &plan.order)?
        {
            return Ok(());
        }
        Err(refusal(match (overfull, crowded) {
            (Some(rewrite), _) => &rewrite.document.id,
            (None, Some((id, _))) => id,
            (None, None) => unreachable!("checked above"),
        }))
    }

    /// Surviving facts that are superseded now and will be current after the removal.
    fn revived(&self, plan: &Plan, rewrites: &[Rewrite]) -> Result<BTreeSet<String>> {
        let dead = &plan.removing;
        let now = self.clock.now_millis();
        let candidates: BTreeSet<&String> = plan
            .order
            .iter()
            .filter_map(|id| plan.predecessors.get(id))
            .flatten()
            .filter(|id| !dead.contains(*id))
            .collect();
        let mut revived = BTreeSet::new();
        for id in candidates {
            let Some(info) = self.core.get_document_info(id)? else {
                continue;
            };
            let stamp = Stamp::from_parts(&info.version, &info.metadata);
            let mut edges: Vec<Edge> = self.index.read().edges(id).to_vec();
            if evaluate(stamp.as_ref(), &edges, now, None) != Some(FactStatus::Superseded) {
                continue;
            }
            edges.retain(|edge| !dead.contains(&edge.by));
            let own = rewrites.iter().find(|r| r.document.id == *id);
            for rewrite in rewrites {
                if rewrite.new.supersedes.binary_search(id).is_ok() {
                    edges.push(Edge {
                        by: rewrite.document.id.clone(),
                        effective: rewrite.new.effective_from(),
                        ingest: rewrite.new.ingest,
                    });
                }
            }
            let after = own.map_or(stamp.as_ref(), |own| Some(&own.new));
            if evaluate(after, &edges, now, None) == Some(FactStatus::Current) {
                revived.insert(id.clone());
            }
        }
        Ok(revived)
    }

    /// Surviving facts derived, directly or not, from a removed one.
    fn derived_kept(&self, plan: &Plan) -> BTreeSet<String> {
        let dead = &plan.removing;
        let index: &Index = &self.index.read();
        let mut seen: HashSet<&String> = HashSet::new();
        let mut frontier: Vec<&String> = plan.order.iter().collect();
        let mut kept = BTreeSet::new();
        while let Some(next) = frontier.pop() {
            for derived in index.dependents(next) {
                if seen.insert(derived) {
                    frontier.push(derived);
                    if !dead.contains(derived) {
                        kept.insert(derived.clone());
                    }
                }
            }
        }
        kept
    }

    /// Commits the removal and the re-linking, in one transaction where they fit. No
    /// transaction leaves a stored fact naming an id it deleted. False when another write
    /// came first. `revision` advances with each commit and `removed` takes each committed
    /// id, also when this fails.
    fn commit_forget(
        &self,
        plan: &Plan,
        rewrites: Vec<Rewrite>,
        revision: &mut u64,
        removed: &mut BTreeSet<String>,
    ) -> Result<bool> {
        if plan.order.len() + rewrites.len() <= MAX_BATCH {
            let documents = rewrites.iter().map(|r| r.document.clone()).collect();
            match commit_changes(&self.core, documents, &plan.order, revision) {
                Err(error) if error.is::<BatchTooLarge>() => {}
                Ok(true) => {
                    removed.extend(plan.order.iter().cloned());
                    return Ok(true);
                }
                done => return done,
            }
        }
        drop(rewrites);
        let mut dead = HashSet::new();
        let mut start = 0;
        // Lineage that names an id stored nowhere can go at any time: with the first batch.
        let mut missing: Vec<&String> = plan.missing.iter().collect();
        while start < plan.units.len() || !missing.is_empty() {
            let mut size = 0;
            let mut ids = 0;
            while let Some(unit) = plan.units.get(start + size) {
                ids += unit.len();
                if ids > MAX_BATCH {
                    break;
                }
                size += 1;
            }
            loop {
                let batch = plan.units[start..start + size].concat();
                dead.extend(batch.iter().cloned());
                let affected = plan.affected(batch.iter().chain(missing.iter().copied()), &dead);
                let mut rewrites = rewrite_all(&self.core, plan, affected, &dead)?;
                if batch.len() + rewrites.len() <= MAX_BATCH {
                    let documents = rewrites.iter().map(|r| r.document.clone()).collect();
                    match commit_changes(&self.core, documents, &batch, revision) {
                        Err(error) if error.is::<BatchTooLarge>() => {}
                        Ok(true) => {
                            removed.extend(batch);
                            break;
                        }
                        done => return done,
                    }
                }
                if size <= 1 {
                    // More facts name these than fit beside their delete: some are
                    // re-linked first, while what they name is still stored.
                    let pinned = order_by_tie(plan, &mut rewrites, &batch, &dead);
                    let documents = rewrites.into_iter().map(|r| r.document).collect();
                    if !commit_ahead(&self.core, documents, &batch, pinned, revision)? {
                        return Ok(false);
                    }
                    removed.extend(batch);
                    break;
                }
                for id in &batch {
                    dead.remove(id);
                }
                size /= 2;
            }
            start += size;
            missing.clear();
        }
        Ok(true)
    }

    fn resolve_scope(&self, scope: &ForgetScope) -> Result<BTreeSet<String>> {
        match scope {
            ForgetScope::Episode { .. } => Ok(BTreeSet::new()),
            ForgetScope::Ids { ids } => {
                check!(
                    ids.iter().all(|id| valid_id(id)),
                    "ids must be valid fact ids"
                );
                Ok(ids.iter().cloned().collect())
            }
            ForgetScope::Subject { subject } => Ok(self
                .index
                .read()
                .subject_ids(subject.trim())
                .into_iter()
                .collect()),
            ForgetScope::Entity { entity } => Ok(self
                .index
                .read()
                .entity_ids(entity.trim())
                .iter()
                .cloned()
                .collect()),
            ForgetScope::IngestedBefore { time } => {
                self.scan_ids(|_, stamp| stamp.is_some_and(|stamp| stamp.ingest < *time))
            }
            ForgetScope::EventBefore { time } => self.scan_ids(|_, stamp| {
                stamp.is_some_and(|stamp| {
                    stamp.event.or(stamp.valid_from).unwrap_or(stamp.ingest) < *time
                })
            }),
            ForgetScope::Matching { filter } => {
                let Some(filter) = filter.as_object().filter(|f| !f.is_empty()) else {
                    invalid!("filter must be a non-empty JSON object");
                };
                check!(
                    !filter.contains_key(KEY),
                    "metadata key {KEY:?} is reserved"
                );
                let mut ids = BTreeSet::new();
                self.core.try_scan_documents(None, None, |document| {
                    if Stamp::from_parts(document.version, document.metadata).is_some()
                        && filter
                            .iter()
                            .all(|(key, value)| document.metadata.get(key) == Some(value))
                    {
                        ids.insert(document.id.to_owned());
                    }
                    Ok(())
                })?;
                Ok(ids)
            }
        }
    }

    fn scan_ids(&self, keep: impl Fn(&str, Option<&Stamp>) -> bool) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        self.core.try_scan_documents(None, None, |document| {
            let stamp = Stamp::from_parts(document.version, document.metadata);
            if stamp.is_some() && keep(document.id, stamp.as_ref()) {
                ids.insert(document.id.to_owned());
            }
            Ok(())
        })?;
        Ok(ids)
    }
}

/// What lineage and re-linking read of the document `id`: a fact's stamp, and the sources
/// the MCP server recorded for a memory it wrote, which is one chunk with its text stored.
/// The same key on any other document is the caller's own.
pub(super) fn lineage(
    core: &WarmCore,
    id: &str,
    version: &str,
    metadata: &Value,
) -> Result<Option<Stamp>> {
    let stamp = Stamp::from_parts(version, metadata);
    Ok(match memory_sources(metadata) {
        Some(sources) if core.holds_one_text_chunk(id)? => Some(Stamp {
            derived: Some(sources),
            ..stamp.unwrap_or_default()
        }),
        _ => stamp,
    })
}

/// The roots last and, without cycles, older before newer (`delete_order`), grouped with the
/// removed facts that supersede a matched one: such a fact goes with the last matched one it
/// supersedes, so that removing it does not make an older one current meanwhile.
fn units(plan: &Plan, matched: &BTreeSet<String>, stored: Vec<String>) -> Vec<Vec<String>> {
    let mut with: HashMap<&String, &String> = HashMap::new();
    for root in stored.iter().filter(|id| matched.contains(*id)) {
        for keeper in plan.keepers(root, |by| matched.contains(by)) {
            if plan.removing.contains(keeper) {
                with.insert(keeper, root);
            }
        }
    }
    let mut followers: HashMap<&String, Vec<String>> = HashMap::new();
    for id in &stored {
        if let Some((keeper, root)) = with.get_key_value(id) {
            followers.entry(root).or_default().push((*keeper).clone());
        }
    }
    stored
        .iter()
        .filter(|id| !with.contains_key(id))
        .map(|id| {
            let mut unit = followers.remove(id).unwrap_or_default();
            unit.push(id.clone());
            unit
        })
        .collect()
}

/// Sorts the rewrites that precede or accompany the delete of `batch` by how they keep what
/// it removes superseded, and returns how many at the end must be in the delete's
/// transaction. Lineage goes first, then superseders, so that they have taken over the older
/// facts before those stop naming the removed one.
fn order_by_tie(
    plan: &Plan,
    rewrites: &mut [Rewrite],
    batch: &[String],
    dead: &HashSet<String>,
) -> usize {
    let keepers: HashSet<&String> = batch
        .iter()
        .flat_map(|id| plan.keepers(id, |by| dead.contains(by)))
        .collect();
    let tie = |r: &Rewrite| {
        if keepers.contains(&r.document.id) || batch.iter().any(|id| r.hinted_only(plan, id, dead))
        {
            3
        } else if batch.iter().any(|id| r.old.superseded_by.contains(id)) {
            2
        } else {
            u8::from(batch.iter().any(|id| r.old.supersedes.contains(id)))
        }
    };
    rewrites.sort_by_cached_key(tie);
    rewrites.iter().filter(|r| tie(r) == 3).count()
}

fn commit_changes(
    core: &WarmCore,
    documents: Vec<DocumentInput>,
    deleted: &[String],
    revision: &mut u64,
) -> Result<bool> {
    if documents.is_empty() && deleted.is_empty() {
        return Ok(true);
    }
    crate::core::failpoint::hit("forget-commit")?;
    if !deleted.is_empty() {
        crate::core::failpoint::hit("forget-delete")?;
    }
    if !core.change_memory_documents(documents, deleted, *revision)? {
        return Ok(false);
    }
    *revision = revision.wrapping_add(1);
    Ok(true)
}

/// Commits `documents` and the delete of `deleted`. What the delete's transaction cannot
/// take goes before it, from the front; the last `pinned` never do.
fn commit_ahead(
    core: &WarmCore,
    documents: Vec<DocumentInput>,
    deleted: &[String],
    pinned: usize,
    revision: &mut u64,
) -> Result<bool> {
    let mut rest = documents.as_slice();
    loop {
        let spare = rest.len().saturating_sub(pinned);
        if rest.len() + deleted.len() <= MAX_BATCH || spare == 0 {
            match commit_changes(core, rest.to_vec(), deleted, revision) {
                Err(error) if error.is::<BatchTooLarge>() && spare > 0 => {}
                done => return done,
            }
        }
        let mut size = spare.min(MAX_BATCH);
        loop {
            match commit_changes(core, rest[..size].to_vec(), &[], revision) {
                Err(error) if error.is::<BatchTooLarge>() && size > 1 => size /= 2,
                Ok(true) => break,
                done => return done,
            }
        }
        rest = &rest[size..];
    }
}

/// Re-links each of `survivors` for the removal of `dead`.
fn rewrite_all(
    core: &WarmCore,
    plan: &Plan,
    survivors: BTreeSet<String>,
    dead: &HashSet<String>,
) -> Result<Vec<Rewrite>> {
    survivors
        .iter()
        .filter_map(|id| rewrite(core, plan, id, dead).transpose())
        .collect()
}

fn refusal(id: &str) -> anyhow::Error {
    MemoryError::Invalid(format!(
        "cannot forget: {id:?} has too many links to older versions for them to be kept \
         superseded; forget those too, with includePredecessors or includeChain"
    ))
    .into()
}

/// Re-links `survivor` for the removal of `dead`; none when nothing about it changes. A
/// survivor that superseded a removed fact takes over what that one superseded, so that
/// removing a fact from the middle of a chain does not make an older version current again;
/// one derived from a removed fact takes over its sources. Only its links change.
///
/// The metadata stays within the engine's limit: the lineage is shortened first. When the
/// superseded ids do not fit even so, the forget is refused.
fn rewrite(
    core: &WarmCore,
    plan: &Plan,
    survivor: &str,
    dead: &HashSet<String>,
) -> Result<Option<Rewrite>> {
    let Some(parts) = core.document_parts(survivor)? else {
        return Ok(None);
    };
    // Storing one again would lose the other chunks, or the terms of text not kept.
    let Some(text) = parts.text.filter(|_| parts.chunks == 1) else {
        return Ok(None);
    };
    let Some(mut stamp) = lineage(core, survivor, &parts.version, &parts.metadata)? else {
        return Ok(None);
    };
    let old = stamp.clone();
    let stamped = Stamp::from_parts(&parts.version, &parts.metadata).is_some();
    let plain = memory_sources(&parts.metadata).is_some();
    let gone = |id: &String| dead.contains(id) || plan.missing.contains(id);
    let older = plan.predecessors.get(survivor);
    let older = older.map_or(&[][..], Vec::as_slice);
    let supersedes: BTreeSet<String> = stamp
        .supersedes
        .iter()
        .filter(|id| !gone(id))
        .cloned()
        .collect();
    let mut adopted = Vec::new();
    if older.iter().any(gone) {
        let next = through(older, gone, |id| {
            plan.predecessors.get(id).map_or(&[][..], Vec::as_slice)
        });
        adopted.extend(next.into_iter().filter(|id| !supersedes.contains(id)));
    }
    let mut hints: Vec<String> = stamp.superseded_by.clone();
    hints.retain(|id| !gone(id));
    hints.sort_unstable();

    let sources = stamp.sources(survivor).to_vec();
    let lineage_changed = sources.iter().any(gone);
    let mut direct: BTreeSet<String> = sources.iter().filter(|id| !gone(id)).cloned().collect();
    let mut bridged = BTreeSet::new();
    if lineage_changed {
        let none = Vec::new();
        bridged = through(&sources, gone, |id| {
            plan.stamps
                .get(id)
                .map_or(none.as_slice(), |stamp| stamp.sources(id))
        });
        bridged.retain(|id| id != survivor && !direct.contains(id));
        if direct.len() + bridged.len() > MAX_LINKS {
            bridged.clear();
        }
    }
    let mut current = old.supersedes.clone();
    current.sort_unstable();
    let mut old_hints = old.superseded_by.clone();
    old_hints.sort_unstable();
    let relinked =
        !adopted.is_empty() || !supersedes.iter().eq(current.iter()) || hints != old_hints;
    if !relinked && !lineage_changed {
        return Ok(None);
    }
    // A summary from before lineage was recorded states its sources in `supersedes`;
    // record them before that list changes.
    let record = lineage_changed || (relinked && !sources.is_empty());
    if relinked {
        stamp.superseded_by = hints;
    }
    let kept_direct: Vec<String> = direct.iter().cloned().collect();
    if record {
        direct.extend(bridged);
        stamp.derived = Some(direct.into_iter().collect());
    }

    // The persisted form of a stamp, and whether its metadata is within the limit.
    let render = |stamp: &Stamp| -> Result<(Option<String>, Value, bool)> {
        let mut metadata = parts.metadata.clone();
        let mut version = Some(parts.version.clone());
        if stamped {
            version = apply_placement(stamp, &mut metadata);
        }
        if let Some(map) = metadata.as_object_mut() {
            if plain {
                map.insert(PLAIN_DERIVED.into(), stamp.derived.clone().into());
            }
        }
        let fits = serde_json::to_vec(&metadata)?.len() <= MAX_METADATA_BYTES;
        Ok((version, metadata, fits))
    };
    // `supersedes` with what was taken over, then the lineage as long as it fits.
    let fit = |stamp: &mut Stamp, adopted: &[String]| -> Result<(Option<String>, Value, bool)> {
        if relinked {
            let mut all = supersedes.clone();
            all.extend(adopted.iter().cloned());
            stamp.supersedes = all.into_iter().collect();
        }
        let mut rendered = render(stamp)?;
        let full = stamp.derived.clone();
        for shorter in [&kept_direct, &Vec::new()] {
            if rendered.2 || !record {
                break;
            }
            stamp.derived = Some(shorter.clone());
            rendered = render(stamp)?;
        }
        if !rendered.2 {
            stamp.derived = full;
        }
        Ok(rendered)
    };
    let mut rendered = fit(&mut stamp, &adopted)?;
    if !rendered.2 {
        // Between two transactions a fact may not hold every id still to be removed.
        adopted.retain(|id| !plan.removing.contains(id));
        rendered = fit(&mut stamp, &adopted)?;
        if !rendered.2 && plan.removing.contains(survivor) {
            rendered = fit(&mut stamp, &[])?;
        }
    }
    let (version, metadata, fits) = rendered;
    if !fits {
        return Err(refusal(survivor));
    }

    // A chunk's span does not count the whitespace before it, which its text does not keep.
    let text = " ".repeat(parts.start_byte as usize) + &text;
    Ok(Some(Rewrite {
        old,
        new: stamp,
        document: DocumentInput {
            id: survivor.to_owned(),
            text,
            source_uri: parts.source_uri,
            version,
            metadata: Some(metadata),
            chunk_words: Some(CHUNK_WORDS),
            overlap_words: Some(0),
            store_text: Some(true),
            embeddings: parts.embedding.map(|embedding| vec![embedding]),
            title_weight: None,
        },
    }))
}

/// What stands where the gone ids of `start` were: each replaced by what `next` gives for it,
/// transitively.
fn through<'a>(
    start: &'a [String],
    gone: impl Fn(&String) -> bool,
    next: impl Fn(&'a str) -> &'a [String],
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut seen: HashSet<&String> = HashSet::new();
    let mut stack: Vec<&'a String> = start.iter().collect();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if gone(id) {
            stack.extend(next(id));
        } else {
            found.insert(id.clone());
        }
    }
    found
}

/// The terms of `text` a residual check looks for.
fn residual_terms(core: &WarmCore, text: &str) -> impl Iterator<Item = String> {
    core.analyzer()
        .tokens(text, true)
        .into_iter()
        .filter(|term| term.chars().count() >= MIN_TERM_CHARS)
}

/// Stored documents outside `dead` that `checked` takes (by version and metadata) and that
/// hold a distinctive term among `terms`, most such terms first, and whether a cap cut the
/// check short. One pass over the stored text.
fn residual_matches(
    core: &WarmCore,
    terms: &BTreeSet<String>,
    dead: &HashSet<String>,
    checked: impl Fn(&str, &Value) -> bool,
) -> Result<(Vec<String>, bool)> {
    let mut candidates: Vec<&String> = terms.iter().collect();
    candidates.sort_by_cached_key(|term| {
        (
            !term.chars().any(char::is_numeric),
            std::cmp::Reverse(term.chars().count()),
            (*term).clone(),
        )
    });
    let mut truncated = candidates.len() > MAX_RESIDUAL_TERMS;
    let mut holders: HashMap<&str, Vec<usize>> = candidates
        .into_iter()
        .take(MAX_RESIDUAL_TERMS)
        .map(|term| (term.as_str(), Vec::new()))
        .collect();
    if holders.is_empty() {
        return Ok((Vec::new(), truncated));
    }
    crate::core::failpoint::hit("residual-scan")?;
    let mut ids = Vec::new();
    core.try_scan_documents(None, None, |document| {
        if !dead.contains(document.id) && checked(document.version, document.metadata) {
            ids.push(document.id.to_owned());
        }
        Ok(())
    })?;
    for (at, id) in ids.iter().enumerate() {
        let Some(text) = core.get_document(id)?.and_then(|d| d.text) else {
            continue;
        };
        let found: HashSet<String> = residual_terms(core, &text).collect();
        for term in found {
            if let Some(holding) = holders.get_mut(term.as_str()) {
                if holding.len() <= MAX_HOLDERS {
                    holding.push(at);
                }
            }
        }
    }
    let distinctive = (ids.len() / 1000).clamp(MIN_HOLDERS, MAX_HOLDERS);
    let mut matches: HashMap<usize, usize> = HashMap::new();
    for holding in holders.values().filter(|h| h.len() <= distinctive) {
        for &at in holding {
            *matches.entry(at).or_default() += 1;
        }
    }
    let mut ranked: Vec<(usize, &String)> = matches
        .into_iter()
        .map(|(at, count)| (count, &ids[at]))
        .collect();
    ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    truncated |= ranked.len() > MAX_RESIDUAL;
    ranked.truncate(MAX_RESIDUAL);
    Ok((
        ranked.into_iter().map(|(_, id)| id.clone()).collect(),
        truncated,
    ))
}
