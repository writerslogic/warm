// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use super::WarmCore;
use crate::core::entangled::EntangledHVec;
use crate::core::types::RetrievalResult;
use anyhow::Result;

impl WarmCore {
    /// Stores the fact (head, relation, tail) under `id`, replacing any fact with that id.
    ///
    /// Requires meaning memory: the exact tuple is kept in the triple store and the vector is a
    /// role-shifted composite, so `(a, r, b)`, `(b, r, a)` and `(a, r, a)` stay distinct.
    /// Releases before 0.7.8 stored `head XOR relation XOR tail` without meaning memory; those
    /// records stay plain vectors and must be reingested from their source tuples.
    pub fn memorize_triplet(&self, id: String, h: String, r: String, t: String) -> Result<()> {
        super::mutation::validate_public_id(&id)?;
        self.commit(&[super::mutation::Mutation::Triplet {
            id,
            subject: h,
            relation: r,
            object: t,
        }])
    }

    /// Encode an ordered sequence using position-based permutation and memorize it.
    pub fn memorize_sequence(&self, id: String, sequence: &[String]) -> Result<()> {
        if sequence.is_empty() {
            return Ok(());
        }
        self.memorize(id, self.encode_sequence(sequence)?)
    }

    /// Returns the ids of stored facts whose subject is exactly `h` and relation exactly `r`,
    /// at most `k`, in insertion order, each with similarity 1.0. An absent fact returns no
    /// result. Approximate role-aware association is [`Self::structural_query`].
    pub fn query_triplet(&self, h: String, r: String, k: u32) -> Result<Vec<RetrievalResult>> {
        for value in [&h, &r] {
            super::mutation::validate_id(value)?;
        }
        let _transaction = self.mutation_gate.read();
        let Some(triples) = self.triple_store.as_ref() else {
            anyhow::bail!("triplet queries require meaningEnabled");
        };
        let mut results = Vec::new();
        triples.visit(Some(&h), Some(&r), None, |t| {
            if results.len() >= k as usize {
                return false;
            }
            results.push(RetrievalResult {
                id: t.composite_id.clone(),
                similarity: 1.0,
            });
            true
        });
        Ok(results)
    }

    /// Find analogy: A is to B as C is to ? Returns k closest matches.
    pub fn find_analogy(&self, a: &str, b: &str, c: &str, k: u32) -> Vec<RetrievalResult> {
        self.try_find_analogy(a, b, c, k).expect(
            "analogy encoding failed; use try_find_analogy to handle model or resource errors",
        )
    }

    pub fn try_find_analogy(
        &self,
        a: &str,
        b: &str,
        c: &str,
        k: u32,
    ) -> Result<Vec<RetrievalResult>> {
        let vec_a = self.try_encode_text(a)?;
        let vec_b = self.try_encode_text(b)?;
        let vec_c = self.try_encode_text(c)?;
        let target = vec_a.bind(&vec_b).bind(&vec_c);
        self.query(&target, k)
    }

    /// Query for sequences matching a partial sequence prefix.
    pub fn query_sequence(&self, partial: &[String], k: u32) -> Result<Vec<RetrievalResult>> {
        if partial.is_empty() {
            return Ok(vec![]);
        }
        self.query(&self.encode_sequence(partial)?, k)
    }

    /// Bundles `items`, each permuted by its position.
    fn encode_sequence(&self, items: &[String]) -> Result<EntangledHVec> {
        let texts: Vec<_> = items.iter().map(String::as_str).collect();
        let vecs: Vec<EntangledHVec> = self
            .try_encode_texts(&texts)?
            .into_iter()
            .enumerate()
            .map(|(i, vector)| vector.permute(i))
            .collect();
        Ok(self.bundle(&vecs))
    }
}
