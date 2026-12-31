// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Link following in recall: a hit that mentions an entity brings in the facts whose subject is
//! that entity, so a question answered by several connected facts can get all of them even when
//! only the first shares words with it.
//!
//! Links are read off the live index at query time and nothing is stored, so correcting or
//! forgetting a fact needs no repair here.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;

use super::{Index, Memory, RecallOptions, Recalled};

/// Highest-scoring hits whose links are followed.
const SEEDS: usize = 10;
/// Links followed in a row.
const ROUNDS: usize = 2;
/// Share of a fact's score that reaches the facts it links to.
const DECAY: f64 = 0.4;
/// Candidates searched, so that a linked fact keeps the score its own words earn.
pub(super) const POOL: u32 = 200;
/// An entity with more facts than this says too little about which of them matter.
const HUB: usize = 64;
/// Facts read from the store by one recall, beyond those the search returned.
const MAX_LOADED: usize = 512;

struct Node {
    /// The search score, 0 for a fact the search did not return.
    base: f64,
    best: f64,
    from: Option<String>,
    result: Recalled,
}

fn targets(index: &Index, fact: &Recalled) -> Vec<String> {
    let mut ids = Vec::new();
    for entity in &fact.entities {
        if fact.subject.as_ref() == Some(entity) {
            continue;
        }
        let members: Vec<&str> = index.subject_id_refs(entity).take(HUB + 1).collect();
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
    /// fact passes the same filters as a hit.
    pub(super) fn follow_links(
        &self,
        hits: Vec<Recalled>,
        options: &RecallOptions,
        k: usize,
    ) -> Result<Vec<Recalled>> {
        let mut order: Vec<String> = hits.iter().map(|hit| hit.id.clone()).collect();
        let mut nodes: HashMap<String, Option<Node>> = hits
            .into_iter()
            .map(|result| {
                let node = Node {
                    base: result.score,
                    best: result.score,
                    from: None,
                    result,
                };
                (node.result.id.clone(), Some(node))
            })
            .collect();
        let mut frontier: Vec<String> = order.iter().take(SEEDS).cloned().collect();
        let mut loaded = 0;
        for _ in 0..ROUNDS {
            // Ordered, so ties and the load bound resolve the same way every time.
            let mut reached: BTreeMap<String, (f64, String)> = BTreeMap::new();
            for from in &frontier {
                let Some(Some(node)) = nodes.get(from) else {
                    continue;
                };
                let passed = DECAY * node.best;
                let linked = targets(&self.index.read(), &node.result);
                for id in linked {
                    if !nodes.contains_key(&id) {
                        if loaded == MAX_LOADED {
                            continue;
                        }
                        loaded += 1;
                        let node = self.unsearched(&id, options)?.map(|result| Node {
                            base: 0.0,
                            best: 0.0,
                            from: None,
                            result,
                        });
                        if node.is_some() {
                            order.push(id.clone());
                        }
                        nodes.insert(id.clone(), node);
                    }
                    let Some(Some(target)) = nodes.get(&id) else {
                        continue;
                    };
                    let score = target.base + passed;
                    let known = reached.get(&id).map_or(target.best, |(best, _)| *best);
                    if score > known {
                        reached.insert(id, (score, from.clone()));
                    }
                }
            }
            for (id, (score, from)) in &reached {
                if let Some(Some(node)) = nodes.get_mut(id) {
                    node.best = *score;
                    node.from = Some(from.clone());
                }
            }
            frontier = reached.into_keys().collect();
            frontier.sort_by(|a, b| {
                let best = |id| {
                    nodes
                        .get(id)
                        .and_then(Option::as_ref)
                        .map_or(0.0, |n| n.best)
                };
                best(b).total_cmp(&best(a))
            });
        }
        let mut ranked: Vec<Node> = order
            .iter()
            .filter_map(|id| nodes.remove(id).flatten())
            .collect();
        ranked.sort_by(|a, b| b.best.total_cmp(&a.best));
        ranked.truncate(k);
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
    fn two_links_are_followed_and_named_only_when_asked() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let memory = memory(dir.path(), chain())?;
        assert_eq!(
            found(&memory, &RecallOptions::default())?,
            [("film".to_string(), None)]
        );
        let linked = [
            ("film".to_string(), None),
            ("wed".to_string(), Some("film".to_string())),
            ("town".to_string(), Some("wed".to_string())),
        ];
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
}
