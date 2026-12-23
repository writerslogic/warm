// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! The order in which a forget removes what it reaches. Pure.

use std::collections::{BTreeSet, HashSet};

/// Every id reachable from `roots` through `next`, `roots` included, in the order to remove
/// them: each after everything first reached through it (without cycles, what `next` returns
/// for an id comes before the id), and the roots last. After removing any prefix of this
/// order every remaining id is still reachable from a remaining root, so a removal cut short
/// is finished by repeating it. Iterative, and a cycle ends where it closes.
pub(super) fn delete_order(
    roots: &BTreeSet<String>,
    mut next: impl FnMut(&str) -> Vec<String>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let (mut order, mut last) = (Vec::new(), Vec::new());
    let mut stack: Vec<(String, std::vec::IntoIter<String>)> = Vec::new();
    for root in roots {
        if seen.insert(root.clone()) {
            stack.push((root.clone(), next(root).into_iter()));
        }
        while let Some((_, children)) = stack.last_mut() {
            match children.next() {
                Some(child) => {
                    if seen.insert(child.clone()) {
                        let grandchildren = next(&child).into_iter();
                        stack.push((child, grandchildren));
                    }
                }
                None => {
                    if let Some((done, _)) = stack.pop() {
                        if roots.contains(&done) {
                            last.push(done);
                        } else {
                            order.push(done);
                        }
                    }
                }
            }
        }
    }
    order.append(&mut last);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(roots: &[&str], edges: &[(&str, &str)]) -> Vec<String> {
        let roots = roots.iter().map(|id| id.to_string()).collect();
        delete_order(&roots, |id| {
            edges
                .iter()
                .filter(|(from, _)| *from == id)
                .map(|(_, to)| to.to_string())
                .collect()
        })
    }

    #[test]
    fn derived_go_before_their_sources_and_roots_last() {
        // c derives from a and from b, which derives from a.
        let edges = [("a", "b"), ("a", "c"), ("b", "c")];
        assert_eq!(order(&["a"], &edges), ["c", "b", "a"]);
        assert_eq!(order(&["a", "b"], &edges), ["c", "b", "a"]);
    }

    #[test]
    fn every_prefix_of_a_cycle_leaves_the_rest_reachable_from_a_root() {
        let edges = [("a", "b"), ("b", "c"), ("c", "a"), ("c", "d"), ("d", "b")];
        let all = order(&["a"], &edges);
        assert_eq!(all.len(), 4);
        assert_eq!(all.last().map(String::as_str), Some("a"));
        for removed in 0..all.len() {
            let gone: HashSet<&str> = all[..removed].iter().map(String::as_str).collect();
            let left: BTreeSet<String> = all[removed..].iter().cloned().collect();
            let kept: Vec<(&str, &str)> = edges
                .iter()
                .copied()
                .filter(|(from, to)| !gone.contains(from) && !gone.contains(to))
                .collect();
            let found: BTreeSet<String> = order(&["a"], &kept).into_iter().collect();
            assert_eq!(found, left, "after removing {removed}");
        }
    }
}
