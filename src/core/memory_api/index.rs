// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! The in-memory index over fact stamps. It is derived state: rebuilt from the documents when
//! the store's revision moves in a way the memory API did not itself account for, and never
//! persisted. It holds only what recall and policies cannot read from a result's own
//! metadata: the reverse supersession links, the subject groups, the entity postings and the
//! order of conversation turns.
//! A store that uses none of these has an index with no entries.

use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;

use super::stamp::Stamp;
use super::types::{Millis, Turn, TurnRole, TurnView};
use crate::core::engine::memory_access::DocumentView;
use crate::core::WarmCore;

/// A fact that supersedes another, with when that takes effect.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Edge {
    pub by: String,
    /// Valid-time effect: the superseding fact's effective-from.
    pub effective: Millis,
    /// Knowledge-time effect: when the superseding fact was ingested.
    pub ingest: Millis,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Member {
    pub id: String,
    pub effective: Millis,
    pub ingest: Millis,
}

/// The turn held at one position of a session.
#[derive(Debug)]
struct Slot {
    id: String,
    role: TurnRole,
    ingest: Millis,
}

/// Appends the words of `text` to `out`, lowercase and without Latin accents, separated by
/// single spaces, and returns how many there were.
pub(crate) fn fold_words(text: &str, out: &mut String) -> usize {
    use unicode_normalization::UnicodeNormalization;
    let mark = |c: &char| ('\u{300}'..='\u{36f}').contains(c);
    let (mut words, mut inside) = (0, false);
    let mut add = |c: char| {
        if !c.is_alphanumeric() {
            inside = false;
            return;
        }
        if !inside {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            words += 1;
            inside = true;
        }
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.extend(c.to_lowercase().filter(|c| !mark(c)));
        }
    };
    if text.is_ascii() {
        text.chars().for_each(&mut add);
    } else {
        text.nfkd().filter(|c| !mark(c)).for_each(&mut add);
    }
    words
}

/// What two spellings of a name share. A name of one word is itself: ignoring its case would
/// take the word "will" for a person called Will.
pub(crate) fn name_key(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    if fold_words(name, &mut folded) > 1 {
        folded
    } else {
        name.to_owned()
    }
}

#[derive(Default)]
pub(crate) struct Index {
    /// The store revision this index reflects; none when it must be rebuilt.
    pub(crate) revision: Option<u64>,
    /// Validity windows, by fact.
    windowed: HashMap<String, (Option<Millis>, Option<Millis>)>,
    superseded_by: HashMap<String, Vec<Edge>>,
    predecessors: HashMap<String, Vec<String>>,
    by_subject: HashMap<String, Vec<Member>>,
    by_entity: HashMap<String, Vec<String>>,
    /// Subjects by [`name_key`]. Each names what gives it: the fact for an alias, nothing for
    /// the subject itself, which is there while any fact has it.
    by_name: HashMap<String, BTreeSet<(String, Option<String>)>>,
    sessions: HashMap<String, BTreeMap<u32, Slot>>,
}

impl Index {
    /// Every entry, sorted: equal for two indexes that answer every lookup alike.
    #[cfg(test)]
    pub(crate) fn canonical(&self) -> Vec<String> {
        let mut out = vec![format!("windowed {}", self.windowed.len())];
        for (id, edges) in &self.superseded_by {
            out.extend(edges.iter().map(|e| format!("by {id} {e:?}")));
        }
        for (id, olds) in &self.predecessors {
            out.extend(olds.iter().map(|old| format!("old {id} {old}")));
        }
        for (subject, members) in &self.by_subject {
            out.extend(members.iter().map(|m| format!("subject {subject} {m:?}")));
        }
        for (entity, ids) in &self.by_entity {
            out.extend(ids.iter().map(|id| format!("entity {entity} {id}")));
        }
        for (name, subjects) in &self.by_name {
            out.push(format!("name {name} {subjects:?}"));
        }
        for (session, slots) in &self.sessions {
            out.extend(
                slots
                    .iter()
                    .map(|(at, s)| format!("turn {session} {at} {s:?}")),
            );
        }
        out.sort_unstable();
        out
    }

    /// Whether any fact has a validity window or a supersession link, that is, whether
    /// recall must evaluate more than "everything is current".
    pub(crate) fn constrained(&self) -> bool {
        !self.windowed.is_empty() || !self.superseded_by.is_empty()
    }

    pub(crate) fn edges(&self, id: &str) -> &[Edge] {
        self.superseded_by.get(id).map_or(&[], Vec::as_slice)
    }

    /// The facts that are not current at `now`: superseded by then, or outside their window.
    pub(super) fn ineligible(
        &self,
        now: Millis,
        budget: &mut crate::core::query_limits::QueryBudget,
    ) -> anyhow::Result<HashSet<String>> {
        let superseded = self
            .superseded_by
            .iter()
            .filter(|(_, edges)| edges.iter().any(|edge| edge.effective <= now))
            .map(|(id, _)| id);
        let outside = self
            .windowed
            .iter()
            .filter(|(_, (from, to))| {
                to.is_some_and(|to| to <= now) || from.is_some_and(|from| from > now)
            })
            .map(|(id, _)| id);
        let mut ids = HashSet::new();
        for id in superseded.chain(outside) {
            budget.work(1)?;
            budget.reserve(id.len().saturating_add(256))?;
            ids.insert(id.clone());
        }
        Ok(ids)
    }

    pub(super) fn capture_edges(
        &self,
        scope: Option<&BTreeSet<String>>,
        budget: &mut crate::core::query_limits::QueryBudget,
    ) -> anyhow::Result<HashMap<String, Vec<Edge>>> {
        let mut captured = HashMap::new();
        let mut capture = |id: &String,
                           edges: &Vec<Edge>,
                           budget: &mut crate::core::query_limits::QueryBudget|
         -> anyhow::Result<()> {
            budget.work(1 + edges.len())?;
            budget.reserve(256 + id.len() + edges.len() * std::mem::size_of::<Edge>())?;
            for edge in edges {
                budget.reserve(edge.by.len())?;
            }
            captured.insert(id.clone(), edges.clone());
            Ok(())
        };
        if let Some(scope) = scope {
            for id in scope {
                budget.work(1)?;
                if let Some(edges) = self.superseded_by.get(id) {
                    capture(id, edges, budget)?;
                }
            }
        } else {
            for (id, edges) in &self.superseded_by {
                capture(id, edges, budget)?;
            }
        }
        Ok(captured)
    }

    /// Candidates of a subject group, ordered by effect, ingest, id.
    pub(crate) fn members(&self, subject: &str) -> Vec<Member> {
        let mut members = self.by_subject.get(subject).cloned().unwrap_or_default();
        members.sort_by(|a, b| (a.effective, a.ingest, &a.id).cmp(&(b.effective, b.ingest, &b.id)));
        members
    }

    /// The effect and ingest time of a member of a subject group.
    pub(crate) fn member(&self, subject: &str, id: &str) -> Option<(Millis, Millis)> {
        self.by_subject
            .get(subject)?
            .iter()
            .find(|member| member.id == id)
            .map(|member| (member.effective, member.ingest))
    }

    pub(crate) fn entity_ids(&self, entity: &str) -> &[String] {
        self.by_entity.get(entity).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn subject_ids(&self, subject: &str) -> Vec<String> {
        self.subject_id_refs(subject).map(str::to_owned).collect()
    }

    pub(crate) fn subject_id_refs(&self, subject: &str) -> impl Iterator<Item = &str> {
        self.by_subject
            .get(subject)
            .into_iter()
            .flatten()
            .map(|member| member.id.as_str())
    }

    fn name(&mut self, name: &str, subject: &str, by: Option<&str>) {
        self.by_name
            .entry(name_key(name))
            .or_default()
            .insert((subject.to_owned(), by.map(str::to_owned)));
    }

    fn unname(&mut self, name: &str, subject: &str, by: Option<&str>) {
        let key = name_key(name);
        if let Some(subjects) = self.by_name.get_mut(&key) {
            subjects.remove(&(subject.to_owned(), by.map(str::to_owned)));
            if subjects.is_empty() {
                self.by_name.remove(&key);
            }
        }
    }

    pub(super) fn has_names(&self) -> bool {
        !self.by_name.is_empty()
    }

    /// The subjects a [`name_key`] stands for, sorted; one can repeat.
    pub(crate) fn named(&self, key: &str) -> impl Iterator<Item = &str> {
        self.by_name
            .get(key)
            .into_iter()
            .flatten()
            .map(|(subject, _)| subject.as_str())
    }

    /// The id of the turn at `position` of `session`.
    pub(crate) fn occupant(&self, session: &str, position: u32) -> Option<&str> {
        self.sessions
            .get(session)?
            .get(&position)
            .map(|slot| slot.id.as_str())
    }

    /// `turn` with the nearest surviving turns before and after it, among those ingested at
    /// or before `known_at`.
    pub(crate) fn turn_view(&self, turn: Turn, known_at: Option<Millis>) -> TurnView {
        let slots = self.sessions.get(&turn.session_id);
        let known = |slot: &&Slot| known_at.is_none_or(|known| slot.ingest <= known);
        let previous_id = slots.and_then(|slots| {
            let mut before = slots.range(..turn.position).rev().map(|(_, slot)| slot);
            before.find(known).map(|slot| slot.id.clone())
        });
        let next_id = slots.and_then(|slots| {
            let after = (Bound::Excluded(turn.position), Bound::Unbounded);
            let mut after = slots.range(after).map(|(_, slot)| slot);
            after.find(known).map(|slot| slot.id.clone())
        });
        TurnView {
            session_id: turn.session_id,
            position: turn.position,
            role: turn.role,
            previous_id,
            next_id,
        }
    }

    /// Ids of the turns spoken by one of `roles`, in no particular order.
    pub(crate) fn role_ids<'a>(
        &'a self,
        roles: &'a [TurnRole],
    ) -> impl Iterator<Item = (bool, &'a str)> {
        self.sessions
            .values()
            .flat_map(BTreeMap::values)
            .map(|slot| (roles.contains(&slot.role), slot.id.as_str()))
    }

    fn add_edge(&mut self, old: &str, by: &str, effective: Millis, ingest: Millis) {
        let edges = self.superseded_by.entry(old.to_owned()).or_default();
        if edges.iter().any(|edge| edge.by == by) {
            return;
        }
        edges.push(Edge {
            by: by.to_owned(),
            effective,
            ingest,
        });
        let olds = self.predecessors.entry(by.to_owned()).or_default();
        if !olds.iter().any(|existing| existing == old) {
            olds.push(old.to_owned());
        }
    }

    /// Adds a fact. `lookup` supplies the effect and ingest time of a superseder named in the
    /// stamp's `superseded_by`; a superseder it does not know is ignored.
    pub(crate) fn insert(
        &mut self,
        id: &str,
        stamp: &Stamp,
        lookup: &dyn Fn(&str) -> Option<(Millis, Millis)>,
    ) {
        if stamp.windowed() {
            self.windowed
                .insert(id.to_owned(), (stamp.valid_from, stamp.valid_to));
        }
        let effective = stamp.effective_from();
        for old in &stamp.supersedes {
            self.add_edge(old, id, effective, stamp.ingest);
        }
        for by in &stamp.superseded_by {
            if let Some((by_effective, by_ingest)) = lookup(by) {
                self.add_edge(id, by, by_effective, by_ingest);
            }
        }
        if let Some(subject) = &stamp.subject {
            for alias in &stamp.aliases {
                self.name(alias, subject, Some(id));
            }
            self.name(subject, subject, None);
            let members = self.by_subject.entry(subject.clone()).or_default();
            members.retain(|member| member.id != id);
            members.push(Member {
                id: id.to_owned(),
                effective,
                ingest: stamp.ingest,
            });
        }
        for entity in &stamp.entities {
            let ids = self.by_entity.entry(entity.clone()).or_default();
            if !ids.iter().any(|existing| existing == id) {
                ids.push(id.to_owned());
            }
        }
        if let Some(turn) = &stamp.turn {
            self.sessions
                .entry(turn.session_id.clone())
                .or_default()
                .insert(
                    turn.position,
                    Slot {
                        id: id.to_owned(),
                        role: turn.role,
                        ingest: stamp.ingest,
                    },
                );
        }
    }

    /// Removes a fact with every link to and from it.
    pub(crate) fn remove(&mut self, id: &str, stamp: &Stamp) {
        self.windowed.remove(id);
        if let Some(olds) = self.predecessors.remove(id) {
            for old in olds {
                if let Some(edges) = self.superseded_by.get_mut(&old) {
                    edges.retain(|edge| edge.by != id);
                    if edges.is_empty() {
                        self.superseded_by.remove(&old);
                    }
                }
            }
        }
        if let Some(edges) = self.superseded_by.remove(id) {
            for edge in edges {
                if let Some(olds) = self.predecessors.get_mut(&edge.by) {
                    olds.retain(|old| old != id);
                    if olds.is_empty() {
                        self.predecessors.remove(&edge.by);
                    }
                }
            }
        }
        if let Some(subject) = &stamp.subject {
            for alias in &stamp.aliases {
                self.unname(alias, subject, Some(id));
            }
            if let Some(members) = self.by_subject.get_mut(subject) {
                members.retain(|member| member.id != id);
                if members.is_empty() {
                    self.by_subject.remove(subject);
                    self.unname(subject, subject, None);
                }
            }
        }
        for entity in &stamp.entities {
            if let Some(ids) = self.by_entity.get_mut(entity) {
                ids.retain(|existing| existing != id);
                if ids.is_empty() {
                    self.by_entity.remove(entity);
                }
            }
        }
        if let Some(turn) = &stamp.turn {
            if let Some(slots) = self.sessions.get_mut(&turn.session_id) {
                if slots.get(&turn.position).is_some_and(|slot| slot.id == id) {
                    slots.remove(&turn.position);
                }
                if slots.is_empty() {
                    self.sessions.remove(&turn.session_id);
                }
            }
        }
    }

    /// Facts `id` supersedes, directly.
    pub(crate) fn direct_predecessors(&self, id: &str) -> &[String] {
        self.predecessors.get(id).map_or(&[], Vec::as_slice)
    }

    /// Whether `from` supersedes `target`, directly or through a chain.
    pub(crate) fn supersedes_transitively(&self, from: &str, target: &str) -> bool {
        self.walk(from, |index, id| index.direct_predecessors(id).to_vec())
            .contains(target)
    }

    /// The surviving facts `start` supersedes once the facts in `dead` are gone: its direct
    /// predecessors, with each dead one replaced by what it superseded, transitively.
    pub(crate) fn bridge(&self, start: &str, dead: &BTreeSet<String>) -> BTreeSet<String> {
        let mut survivors = BTreeSet::new();
        let mut seen = HashSet::new();
        let mut stack: Vec<String> = self.direct_predecessors(start).to_vec();
        while let Some(next) = stack.pop() {
            if !seen.insert(next.clone()) {
                continue;
            }
            if dead.contains(&next) {
                stack.extend(self.direct_predecessors(&next).iter().cloned());
            } else {
                survivors.insert(next);
            }
        }
        survivors
    }

    /// Every fact `id` supersedes, directly or not.
    pub(crate) fn ancestors(&self, id: &str) -> BTreeSet<String> {
        self.walk(id, |index, id| index.direct_predecessors(id).to_vec())
    }

    /// Every fact that supersedes `id`, directly or not.
    pub(crate) fn descendants(&self, id: &str) -> BTreeSet<String> {
        self.walk(id, |index, id| {
            index.edges(id).iter().map(|edge| edge.by.clone()).collect()
        })
    }

    /// `id` and every fact connected to it by supersession in either direction.
    pub(crate) fn component(&self, id: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::from([id.to_owned()]);
        let mut frontier = vec![id.to_owned()];
        while let Some(next) = frontier.pop() {
            let neighbours = self
                .direct_predecessors(&next)
                .iter()
                .cloned()
                .chain(self.edges(&next).iter().map(|edge| edge.by.clone()));
            for neighbour in neighbours.collect::<Vec<_>>() {
                if seen.insert(neighbour.clone()) {
                    frontier.push(neighbour);
                }
            }
        }
        seen
    }

    /// The facts reachable from `start` through `step`, excluding `start`.
    fn walk(&self, start: &str, step: impl Fn(&Self, &str) -> Vec<String>) -> BTreeSet<String> {
        let mut seen = HashSet::from([start.to_owned()]);
        let mut found = BTreeSet::new();
        let mut frontier = vec![start.to_owned()];
        while let Some(next) = frontier.pop() {
            for neighbour in step(self, &next) {
                if seen.insert(neighbour.clone()) {
                    found.insert(neighbour.clone());
                    frontier.push(neighbour);
                }
            }
        }
        found
    }

    /// Rebuilds the index from the store's documents.
    pub(crate) fn rebuild(core: &WarmCore) -> Result<Self> {
        let mut stamps: Vec<(String, Stamp)> = Vec::new();
        let revision = core.try_scan_documents(None, None, |document: DocumentView<'_>| {
            if let Some(stamp) = Stamp::from_parts(document.version, document.metadata) {
                if stamp.windowed()
                    || stamp.subject.is_some()
                    || !stamp.supersedes.is_empty()
                    || !stamp.superseded_by.is_empty()
                    || !stamp.entities.is_empty()
                    || stamp.turn.is_some()
                {
                    stamps.push((document.id.to_owned(), stamp));
                }
            }
            Ok(())
        })?;
        let known: HashMap<&str, (Millis, Millis)> = stamps
            .iter()
            .map(|(id, stamp)| (id.as_str(), (stamp.effective_from(), stamp.ingest)))
            .collect();
        let lookup = |id: &str| known.get(id).copied();
        let mut index = Self::default();
        // Stamps naming a missing predecessor would create an edge keyed by a fact that does
        // not exist; the edge is harmless (nothing looks it up) and is dropped with the
        // superseder if that is forgotten.
        for (id, stamp) in &stamps {
            index.insert(id, stamp, &lookup);
        }
        index.revision = Some(revision);
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporal_edge_capture_enforces_work_and_byte_boundaries() {
        use crate::core::query_limits::{QueryBudget, QueryLimitExceeded, QueryLimits};
        let mut index = Index::default();
        index.insert("new", &stamp(2, &["old"]), &|_| None);
        let bytes = 256 + 6 + std::mem::size_of::<Edge>();
        for limit in [bytes - 1, bytes, bytes + 1] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_bytes: limit,
                ..Default::default()
            });
            let result = index.capture_edges(None, &mut budget);
            assert_eq!(result.is_ok(), limit >= bytes);
            if let Err(error) = result {
                assert_eq!(
                    error.downcast_ref::<QueryLimitExceeded>().unwrap().resource,
                    "bytes"
                );
            }
        }
        for limit in [1, 2, 3] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_work: limit,
                ..Default::default()
            });
            assert_eq!(index.capture_edges(None, &mut budget).is_ok(), limit >= 2);
        }
    }

    #[test]
    fn scoped_edges_include_outside_superseders_and_charge_only_selected_edges() {
        use crate::core::query_limits::{QueryBudget, QueryLimits};
        let mut index = Index::default();
        index.insert("new", &stamp(2, &["old"]), &|_| None);
        for i in 0..100 {
            index.insert(&format!("irrelevant-{i}"), &stamp(2, &["other"]), &|_| None);
        }
        let scope = BTreeSet::from(["old".into()]);
        let bytes = 256 + 6 + std::mem::size_of::<Edge>();
        for limit in [bytes - 1, bytes, bytes + 1] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_work: 3,
                max_bytes: limit,
                ..Default::default()
            });
            let result = index.capture_edges(Some(&scope), &mut budget);
            assert_eq!(result.is_ok(), limit >= bytes);
            if let Ok(edges) = result {
                assert_eq!(edges.len(), 1);
                assert_eq!(edges["old"][0].by, "new");
            }
        }
        for limit in [2, 3, 4] {
            let mut budget = QueryBudget::new(QueryLimits {
                max_work: limit,
                ..Default::default()
            });
            assert_eq!(
                index.capture_edges(Some(&scope), &mut budget).is_ok(),
                limit >= 3
            );
        }
        let mut budget = QueryBudget::new(QueryLimits {
            max_work: 0,
            max_bytes: 0,
            ..Default::default()
        });
        assert!(index
            .capture_edges(Some(&BTreeSet::new()), &mut budget)
            .unwrap()
            .is_empty());
    }

    fn stamp(ingest: Millis, supersedes: &[&str]) -> Stamp {
        Stamp {
            ingest,
            supersedes: supersedes.iter().map(|s| s.to_string()).collect(),
            ..Stamp::default()
        }
    }

    #[test]
    fn insert_and_remove_are_inverse_and_chains_are_transitive() {
        let mut index = Index::default();
        let none = |_: &str| None;
        index.insert("b", &stamp(2, &["a"]), &none);
        index.insert("c", &stamp(3, &["b"]), &none);
        assert!(index.supersedes_transitively("c", "a"));
        assert!(!index.supersedes_transitively("a", "c"));
        assert_eq!(
            index.component("a"),
            BTreeSet::from(["a".into(), "b".into(), "c".into()])
        );
        assert_eq!(index.descendants("a").len(), 2);
        assert_eq!(index.ancestors("c").len(), 2);
        index.remove("c", &stamp(3, &["b"]));
        assert!(index.edges("b").is_empty());
        index.remove("b", &stamp(2, &["a"]));
        assert!(!index.constrained());
    }

    #[test]
    fn superseded_by_hint_without_a_known_superseder_is_ignored() {
        let mut index = Index::default();
        let hinted = Stamp {
            ingest: 1,
            superseded_by: vec!["ghost".into()],
            ..Stamp::default()
        };
        index.insert("old", &hinted, &|_| None);
        assert!(index.edges("old").is_empty());
        index.insert("old", &hinted, &|id| (id == "ghost").then_some((9, 9)));
        assert_eq!(index.edges("old").len(), 1);
    }
}
