// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Link following in recall: a hit that lists an entity, or names one in its text, brings in the
//! facts whose subject is that entity, so a question answered by several connected facts can get all of them even when
//! only the first shares words with it.
//!
//! Links are read off the live index at query time and nothing is stored, so correcting or
//! forgetting a fact needs no repair here.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;

use super::index::{fold_words, name_key};
use super::{Index, Memory, RecallOptions, Recalled};

/// Highest-scoring facts whose links are followed, in each round.
const FOLLOWED: usize = 10;
/// Links followed in a row.
const ROUNDS: usize = 2;
/// Smallest `k` whose recall follows links unasked. Below it a linked fact takes too large a share
/// of the results from questions one fact answers.
pub(super) const DEFAULT_MIN_K: u32 = 4;
/// Share of a fact's score that reaches the facts it links to.
const DECAY: f64 = 0.4;
/// Candidates searched, so that a linked fact keeps the score its own words earn.
pub(super) const POOL: u32 = 200;
/// An entity with more facts than this says too little about which of them matter.
const HUB: usize = 64;
/// Facts read from the store by one recall, beyond those the search returned.
const MAX_LOADED: usize = 512;
/// Longest subject, in words, looked for in a fact's text.
const MENTION_WORDS: usize = 8;
/// Leading bytes of a fact's text read for subjects.
const MENTION_BYTES: usize = 4096;

struct Node {
    /// The search score, or what the caller gives a fact the search did not return.
    base: f64,
    /// Place in the search results, past the end for a fact the search did not return.
    rank: usize,
    best: f64,
    from: Option<String>,
    result: Recalled,
}

/// The best hits of `k` that linked facts cannot push out: seven in ten, with one place left open
/// whenever there is more than one.
fn kept(k: usize) -> usize {
    (k * 7).div_ceil(10).min(k.saturating_sub(1)).max(1)
}

/// An order of facts, given best first by their place in the search results, whose first `k` hold
/// the best [`kept`] hits whatever `k` is: how many a token budget takes is not known here.
fn protected_order(ranks: &[usize]) -> Vec<usize> {
    let mut hits: Vec<usize> = (0..ranks.len())
        .filter(|&at| ranks[at] != usize::MAX)
        .collect();
    hits.sort_by_key(|&at| ranks[at]);
    let mut taken = vec![false; ranks.len()];
    let mut order = Vec::with_capacity(ranks.len());
    let (mut hit, mut best) = (0, 0);
    while order.len() < ranks.len() {
        while hits.get(hit).is_some_and(|&at| taken[at]) {
            hit += 1;
        }
        while taken[best] {
            best += 1;
        }
        let at = match hits.get(hit) {
            Some(&at) if hit < kept(order.len() + 1) => at,
            _ => best,
        };
        taken[at] = true;
        order.push(at);
    }
    order
}

/// Subjects that `text` names. The longest name wins, so "New York City" does not also mention
/// "New York".
fn mentions<'a>(index: &'a Index, text: &str, found: &mut Vec<&'a str>) {
    let cut = (0..=text.len().min(MENTION_BYTES))
        .rev()
        .find(|end| text.is_char_boundary(*end));
    let text = &text[..cut.unwrap_or_default()];
    // Each word with its folded span, and where that ends without a possessive.
    let mut folded = String::with_capacity(text.len());
    let mut words: Vec<(&str, usize, usize, usize)> = Vec::new();
    for word in text.split_whitespace() {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        let owner = word
            .strip_suffix("'s")
            .or_else(|| word.strip_suffix("\u{2019}s"));
        let before = folded.len();
        if fold_words(word, &mut folded) == 0 {
            continue;
        }
        let start = before + usize::from(folded[before..].starts_with(' '));
        let end = folded.len();
        let bare = if owner.is_some() {
            end - " s".len()
        } else {
            end
        };
        words.push((owner.unwrap_or(word), start, end, bare));
    }
    let known = |key: &str| index.named(key).next().is_some();
    let mut at = 0;
    while at < words.len() {
        let (word, start, ..) = words[at];
        let longest = MENTION_WORDS.min(words.len() - at);
        let hit = (1..=longest).rev().find_map(|len| {
            let (_, _, end, bare) = words[at + len - 1];
            [Some(end), (bare < end).then_some(bare)]
                .into_iter()
                .flatten()
                .map(|end| &folded[start..end])
                .find(|key| key.contains(' ') && known(key))
                .or_else(|| {
                    let name = len == 1
                        && word.chars().nth(2).is_some()
                        && word.chars().any(char::is_alphabetic);
                    (name && known(word)).then_some(word)
                })
                .map(|key| (key, len))
        });
        at += hit.map_or(1, |(key, len)| {
            found.extend(index.named(key));
            len
        });
    }
}

fn targets(index: &Index, fact: &Recalled) -> Vec<String> {
    let mut subjects: Vec<&str> = Vec::new();
    for entity in &fact.entities {
        subjects.extend(index.named(&name_key(entity)));
    }
    mentions(
        index,
        fact.text.as_deref().unwrap_or_default(),
        &mut subjects,
    );
    subjects.sort_unstable();
    subjects.dedup();
    let mut ids = Vec::new();
    for subject in subjects {
        if fact.subject.as_deref() == Some(subject) {
            continue;
        }
        let members: Vec<&str> = index.subject_id_refs(subject).take(HUB + 1).collect();
        if members.len() <= HUB {
            ids.extend(
                members
                    .into_iter()
                    .filter(|id| *id != fact.id)
                    .map(String::from),
            );
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

impl Memory {
    /// Re-ranks `hits`, best first, with the facts they link to and keeps the best `k`. A linked
    /// fact passes the same filters as a hit, and starts from `unsearched` if it is not one.
    pub(super) fn follow_links(
        &self,
        hits: Vec<Recalled>,
        unsearched: f64,
        options: &RecallOptions,
        k: usize,
    ) -> Result<Vec<Recalled>> {
        let mut order: Vec<String> = hits.iter().map(|hit| hit.id.clone()).collect();
        let mut nodes: HashMap<String, Option<Node>> = hits
            .into_iter()
            .enumerate()
            .map(|(rank, result)| {
                let node = Node {
                    rank,
                    base: result.score,
                    best: result.score,
                    from: None,
                    result,
                };
                (node.result.id.clone(), Some(node))
            })
            .collect();
        let mut frontier: Vec<String> = order.iter().take(FOLLOWED).cloned().collect();
        let mut loaded = 0;
        for round in 1..=ROUNDS {
            // Ordered, so ties and the load bound resolve the same way every time.
            let mut reached: BTreeMap<String, (f64, String)> = BTreeMap::new();
            for from in frontier.drain(..) {
                let Some(Some(node)) = nodes.get(&from) else {
                    continue;
                };
                let passed = DECAY * node.best;
                for id in targets(&self.index.read(), &node.result) {
                    let (base, best) = match nodes.get(&id) {
                        Some(Some(target)) => (target.base, target.best),
                        Some(None) => continue,
                        // Worth returning in an open place even when its link passes on nothing.
                        None => (unsearched, f64::NEG_INFINITY),
                    };
                    let score = base + passed;
                    if score > reached.get(&id).map_or(best, |(best, _)| *best) {
                        reached.insert(id, (score, from.clone()));
                    }
                }
            }
            // Scores only rise, so a fact below the current `k`th best cannot be returned.
            let mut best: Vec<f64> = nodes.values().flatten().map(|node| node.best).collect();
            best.sort_by(|a, b| b.total_cmp(a));
            let floor = k.checked_sub(1).and_then(|last| best.get(last).copied());
            let mut reached: Vec<(String, (f64, String))> = reached.into_iter().collect();
            reached.sort_by(|(_, (a, _)), (_, (b, _))| b.total_cmp(a));
            for (id, (score, from)) in reached {
                let leads = round < ROUNDS && frontier.len() < FOLLOWED;
                if !leads && floor.is_some_and(|floor| score < floor) {
                    break;
                }
                if !nodes.contains_key(&id) {
                    if loaded == MAX_LOADED {
                        continue;
                    }
                    loaded += 1;
                    let node = self.unsearched(&id, options)?.map(|result| Node {
                        rank: usize::MAX,
                        base: unsearched,
                        best: unsearched,
                        from: None,
                        result,
                    });
                    if node.is_some() {
                        order.push(id.clone());
                    }
                    nodes.insert(id.clone(), node);
                }
                if let Some(Some(node)) = nodes.get_mut(&id) {
                    node.best = score;
                    node.from = Some(from);
                    if leads {
                        frontier.push(id);
                    }
                }
            }
        }
        let mut ranked: Vec<Node> = order
            .iter()
            .filter_map(|id| nodes.remove(id).flatten())
            .collect();
        ranked.sort_by(|a, b| b.best.total_cmp(&a.best));
        let protected = kept(k);
        let mut open = k.saturating_sub(ranked.iter().filter(|n| n.rank < protected).count());
        ranked.retain(|node| {
            let free = node.rank >= protected && open > 0;
            open -= usize::from(free);
            node.rank < protected || free
        });
        if options.token_budget.is_some() {
            let ranks: Vec<usize> = ranked.iter().map(|node| node.rank).collect();
            let mut nodes: Vec<Option<Node>> = ranked.into_iter().map(Some).collect();
            ranked = protected_order(&ranks)
                .into_iter()
                .filter_map(|at| nodes[at].take())
                .collect();
        }
        Ok(ranked
            .into_iter()
            .map(|node| Recalled {
                score: node.best,
                linked_from: node.from,
                ..node.result
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ForgetOptions, ForgetScope, RememberInput};
    use super::*;
    use std::sync::Arc;

    fn fact(id: &str, text: &str, subject: &str, entities: &[&str]) -> RememberInput {
        RememberInput {
            id: Some(id.into()),
            text: text.into(),
            subject: Some(subject.into()),
            entities: Some(entities.iter().map(|e| e.to_string()).collect()),
            ..Default::default()
        }
    }

    fn memory(dir: &std::path::Path, facts: Vec<RememberInput>) -> Result<Memory> {
        let core = crate::WarmCore::new(256, Some(dir.display().to_string()), None)?;
        let memory = Memory::new(Arc::new(core));
        memory.remember_many(facts)?;
        Ok(memory)
    }

    fn chain() -> Vec<RememberInput> {
        vec![
            fact(
                "film",
                "The film Solaris was directed by Ann.",
                "Solaris",
                &["Ann"],
            ),
            fact("wed", "Ann married Bo in spring.", "Ann", &["Bo"]),
            fact("town", "Bo comes from Oslo.", "Bo", &["Oslo"]),
            fact("far", "Oslo lies on a fjord.", "Oslo", &["fjord"]),
        ]
    }

    fn follow() -> RecallOptions {
        RecallOptions {
            follow_links: Some(true),
            ..Default::default()
        }
    }

    fn found(memory: &Memory, options: &RecallOptions) -> Result<Vec<(String, Option<String>)>> {
        Ok(memory
            .recall("Solaris film", options)?
            .into_iter()
            .map(|r| (r.id, r.linked_from))
            .collect())
    }

    #[test]
    fn two_links_are_followed_and_named_by_default_from_four_results() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let memory = memory(dir.path(), chain())?;
        let linked = [
            ("film".to_string(), None),
            ("wed".to_string(), Some("film".to_string())),
            ("town".to_string(), Some("wed".to_string())),
        ];
        let default = |k, token_budget, follow_links| {
            let options = RecallOptions {
                k,
                token_budget,
                follow_links,
                ..Default::default()
            };
            found(&memory, &options)
        };
        for (k, budget) in [(None, None), (Some(4), None), (None, Some(1000))] {
            assert_eq!(default(k, budget, None)?, linked, "{k:?} {budget:?}");
            assert_eq!(default(k, budget, Some(false))?, linked[..1]);
        }
        assert_eq!(default(Some(3), None, None)?, linked[..1]);
        assert_eq!(found(&memory, &follow())?, linked);
        let budgeted = RecallOptions {
            token_budget: Some(1000),
            explain: true,
            ..follow()
        };
        assert_eq!(found(&memory, &budgeted)?, linked);
        for k in 1..=3 {
            let options = RecallOptions {
                k: Some(k),
                ..follow()
            };
            assert_eq!(found(&memory, &options)?, linked[..k as usize]);
        }
        Ok(())
    }

    #[test]
    fn a_replaced_filtered_or_forgotten_fact_neither_returns_nor_leads_on() -> Result<()> {
        let film = [("film".to_string(), None)];
        let dir = tempfile::tempdir()?;
        let mut facts = chain();
        for fact in &mut facts {
            let kind = if fact.id.as_deref() == Some("wed") {
                "private"
            } else {
                "open"
            };
            fact.metadata = Some(serde_json::json!({ "kind": kind }));
        }
        let memory = memory(dir.path(), facts)?;
        let filtered = RecallOptions {
            filter: Some(serde_json::json!({"kind": "open"})),
            ..follow()
        };
        assert_eq!(found(&memory, &filtered)?, film);
        let mut newer = fact("solo", "Ann never married.", "Ann", &[]);
        newer.supersedes = Some(vec!["wed".into()]);
        memory.remember(newer)?;
        let now: Vec<_> = found(&memory, &follow())?
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(now, ["film", "solo"]);
        let ids = vec!["solo".into(), "wed".into()];
        memory.forget(&ForgetScope::Ids { ids }, &ForgetOptions::default())?;
        assert_eq!(found(&memory, &follow())?, film);
        Ok(())
    }

    #[test]
    fn an_entity_with_too_many_facts_is_not_followed() -> Result<()> {
        for count in [HUB - 1, HUB, HUB + 1] {
            let dir = tempfile::tempdir()?;
            let mut facts = vec![chain().remove(0)];
            facts.extend((0..count).map(|n| fact(&format!("n{n}"), "Unrelated.", "Ann", &[])));
            let options = RecallOptions {
                k: Some(1000),
                ..follow()
            };
            let expected = if count <= HUB { count + 1 } else { 1 };
            assert_eq!(
                found(&memory(dir.path(), facts)?, &options)?.len(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn linked_facts_cannot_push_out_the_best_hits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut facts = vec![chain().remove(0)];
        for n in 0..4 {
            facts.push(fact(&format!("n{n}"), "Unrelated.", "Ann", &[]));
        }
        let long = "about many other things, people and places ".repeat(20);
        facts.push(fact("second", &format!("A film {long}"), "Other", &[]));
        facts.push(fact("third", &format!("A film {long}{long}"), "More", &[]));
        let memory = memory(dir.path(), facts)?;
        for (k, kept) in [(2, false), (4, true), (5, true)] {
            let options = RecallOptions {
                k: Some(k),
                ..follow()
            };
            let results = found(&memory, &options)?;
            assert_eq!(results.len(), k as usize);
            assert_eq!(results.iter().any(|(id, _)| id == "second"), kept, "k {k}");
            assert!(results.iter().any(|(_, from)| from.is_some()), "k {k}");
        }
        Ok(())
    }

    #[test]
    fn every_prefix_of_a_budgeted_order_holds_the_best_hits() {
        assert_eq!(
            [1, 2, 3, 4, 5, 10, 20].map(kept),
            [1, 1, 2, 3, 4, 7, 14],
            "seven in ten, rounded up, with a place left open"
        );
        const LINKED: usize = usize::MAX;
        assert_eq!(protected_order(&[LINKED, LINKED, 0, 1]), [2, 0, 3, 1]);
        assert_eq!(protected_order(&[0, 1, 2]), [0, 1, 2]);
        assert_eq!(protected_order(&[LINKED, LINKED]), [0, 1]);
        // Twenty linked facts above forty hits, the hits themselves in reverse.
        let ranks: Vec<usize> = std::iter::repeat_n(LINKED, 20)
            .chain((0..40).rev())
            .collect();
        let order = protected_order(&ranks);
        for k in 1..=40 {
            let first: Vec<usize> = order[..k].iter().map(|&at| ranks[at]).collect();
            assert!((0..kept(k)).all(|rank| first.contains(&rank)), "k {k}");
        }
        let mut all = order.clone();
        all.sort_unstable();
        assert_eq!(all, (0..60).collect::<Vec<_>>());
    }

    #[test]
    fn a_subject_named_in_the_text_is_followed_without_entities() -> Result<()> {
        for (text, subject, follows) in [
            ("The film Solaris was directed by Ann Lee.", "Ann Lee", true),
            (
                "Solaris (film): \u{201c}Ann Lee\u{201d}, and others.",
                "Ann Lee",
                true,
            ),
            ("The Solaris film is Ann Lee's best.", "Ann Lee", true),
            (
                "The Solaris film is Ann Lee\u{2019}s best.",
                "Ann Lee",
                true,
            ),
            ("The Solaris film, by Ann Lee Smith.", "Ann Lee", true),
            ("The Solaris film, by Joann Leeds.", "Ann Lee", false),
            ("The Solaris film, by ann lee.", "Ann Lee", true),
            ("The Solaris film, by ANN-LEE!", "Ann Lee", true),
            (
                "The Solaris film, by Zoe Munoz.",
                "Zo\u{eb} Mu\u{f1}oz",
                true,
            ),
            ("The Solaris film, at lee's cafe.", "Lee's Caf\u{e9}", true),
            ("The Solaris film, by Ann.", "Ann", true),
            ("The Solaris film will open.", "Will", false),
            ("Will the Solaris film open?", "Will", true),
            ("The Solaris film of 1972.", "1972", false),
            (
                "Solaris film \u{65e5}\u{672c}\u{8a9e}.",
                "\u{65e5}\u{672c}\u{8a9e}",
                true,
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let facts = vec![
                fact("film", text, "Solaris", &[]),
                fact("next", "Unrelated words.", subject, &[]),
            ];
            let found = found(&memory(dir.path(), facts)?, &follow())?;
            assert_eq!(found.len(), if follows { 2 } else { 1 }, "{text}");
        }
        Ok(())
    }

    #[test]
    fn the_longest_name_wins_and_long_text_is_cut_on_a_character() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let long = format!("Solaris film {} Ann Lee", "\u{65e5}".repeat(MENTION_BYTES));
        let facts = vec![
            fact(
                "film",
                "The Solaris film opened in New York City.",
                "Solaris",
                &[],
            ),
            fact("long", &long, "Solaris film", &[]),
            fact("city", "Unrelated words.", "New York City", &[]),
            fact("state", "Unrelated words.", "New York", &[]),
            fact("ann", "Unrelated words.", "Ann Lee", &[]),
        ];
        let mut ids: Vec<_> = found(&memory(dir.path(), facts)?, &follow())?
            .into_iter()
            .map(|r| r.0)
            .collect();
        ids.sort();
        assert_eq!(ids, ["city", "film", "long"]);
        Ok(())
    }

    #[test]
    fn an_alias_stands_for_its_subject_until_the_fact_that_gave_it_is_forgotten() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut naming = fact("name", "Her doctor.", "Ann Lee", &[]);
        naming.aliases = Some(vec!["Dr. Lee".into(), "Annie".into()]);
        let facts = vec![
            fact("text", "Solaris film night with dr lee.", "one", &[]),
            fact("listed", "Solaris film night.", "two", &["Annie"]),
            naming,
            fact("other", "Unrelated words.", "Ann Lee", &[]),
        ];
        let memory = memory(dir.path(), facts)?;
        assert_eq!(memory.get("name")?.unwrap().aliases, ["Dr. Lee", "Annie"]);
        let ids = |memory: &Memory| -> Result<Vec<String>> {
            let mut ids: Vec<_> = found(memory, &follow())?.into_iter().map(|r| r.0).collect();
            ids.sort();
            Ok(ids)
        };
        assert_eq!(ids(&memory)?, ["listed", "name", "other", "text"]);
        let scope = ForgetScope::Ids {
            ids: vec!["name".into()],
        };
        memory.forget(&scope, &ForgetOptions::default())?;
        assert_eq!(ids(&memory)?, ["listed", "text"]);
        let mut nameless = fact("x", "Text.", "s", &[]);
        nameless.subject = None;
        nameless.aliases = Some(vec!["y".into()]);
        assert!(memory.remember(nameless).is_err());
        Ok(())
    }
}
