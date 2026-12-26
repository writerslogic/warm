// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//! Journal frame payloads (docs/file-format/index.md). A store writes the format its
//! `store.json` schema names and reads both:
//!
//! - `HMS-TXN-2\0` then the mutations as one JSON array (schema 2);
//! - `HMS-TXN-3\0` then the binary form (schema 3): the mutation count, the frame's sorted
//!   term dictionary, then per mutation a tag byte and its record. Documents and document
//!   deletes are binary; every other mutation is its JSON element, length-prefixed;
//! - `HMS-TXN-4\0` then the binary form, whose last mutation is a bookmark. A store of any
//!   schema writes it, for the frames that carry a bookmark and no others.

use anyhow::{bail, Result};
use rayon::prelude::*;
use std::borrow::Cow;
use std::sync::Arc;

use super::mutation::Mutation;
use crate::core::documents::binary::{
    self, put_bytes, put_varint, DecodedTerms, FrameTerms, Reader, TermCursor,
};
use crate::core::documents::{StoredDocument, TextSegment};

pub(crate) const JSON_MAGIC: &[u8] = crate::core::format::TRANSACTION_MAGIC;
pub(crate) const BINARY_MAGIC: &[u8] = crate::core::format::BINARY_TRANSACTION_MAGIC;

const BOOKMARK_MAGIC: &[u8] = crate::core::format::BOOKMARK_TRANSACTION_MAGIC;

const TAG_JSON: u8 = 0;
const TAG_DOCUMENT: u8 = 1;
const TAG_DELETE_DOCUMENT: u8 = 2;
const TAG_BOOKMARK: u8 = 3;

pub(super) fn binary_body(payload: &[u8]) -> Option<&[u8]> {
    payload
        .strip_prefix(BINARY_MAGIC)
        .or_else(|| payload.strip_prefix(BOOKMARK_MAGIC))
}

pub(super) fn is_only_a_bookmark(body: &[u8]) -> bool {
    body.first() == Some(&1)
        && BinaryDecoder::new(body)
            .and_then(|mut decoder| decoder.next_mutation())
            .is_ok_and(|mutation| matches!(mutation, Some(Mutation::Bookmark(_))))
}

pub(super) fn carries_bookmark(mutations: &[Mutation]) -> bool {
    matches!(mutations.last(), Some(Mutation::Bookmark(_)))
}

/// The frame payload format a store writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JournalFormat {
    /// `HMS-TXN-2`: stores with `store.json` schema 2.
    Json,
    /// `HMS-TXN-3`: stores with `store.json` schema 3.
    Binary,
}

impl JournalFormat {
    pub(crate) fn for_schema(version: u32) -> Self {
        if version >= 3 {
            Self::Binary
        } else {
            Self::Json
        }
    }
}

fn document_of(mutation: &Mutation) -> Option<&StoredDocument> {
    match mutation {
        Mutation::Document(document) if binary::representable(document) => Some(document),
        _ => None,
    }
}

/// `mutations` as an `HMS-TXN-3` payload, or `HMS-TXN-4` with a bookmark.
pub(super) fn binary_payload(mutations: &[Mutation]) -> Result<Vec<u8>> {
    let terms = FrameTerms::new(mutations.iter().filter_map(document_of));
    let mut out = Vec::with_capacity(BINARY_MAGIC.len() + 64);
    out.extend_from_slice(if carries_bookmark(mutations) {
        BOOKMARK_MAGIC
    } else {
        BINARY_MAGIC
    });
    put_varint(&mut out, mutations.len() as u64);
    terms.write(&mut out);
    let range = mutations
        .len()
        .div_ceil(rayon::current_num_threads())
        .max(PARALLEL_MUTATIONS);
    if mutations.len() <= range {
        write_mutations(&mut out, mutations, terms.cursor())?;
        return Ok(out);
    }
    let mut pairs = 0;
    let ranges: Vec<(&[Mutation], usize)> = mutations
        .chunks(range)
        .map(|range| {
            let start = pairs;
            pairs += range
                .iter()
                .filter_map(document_of)
                .flat_map(|document| &document.chunks)
                .map(|chunk| chunk.terms.len())
                .sum::<usize>();
            (range, start)
        })
        .collect();
    let parts = ranges
        .into_par_iter()
        .map(|(range, start)| {
            let mut part = Vec::new();
            write_mutations(&mut part, range, terms.cursor_from(start))?;
            Ok(part)
        })
        .collect::<Result<Vec<Vec<u8>>>>()?;
    out.reserve_exact(parts.iter().map(Vec::len).sum());
    for part in parts {
        out.extend_from_slice(&part);
    }
    Ok(out)
}

/// Mutations each thread writes at least.
const PARALLEL_MUTATIONS: usize = 64;

/// Writes `mutations`, whose documents' ids `cursor` gives in order.
fn write_mutations(
    out: &mut Vec<u8>,
    mutations: &[Mutation],
    mut cursor: TermCursor<'_>,
) -> Result<()> {
    for mutation in mutations {
        if let Some(document) = document_of(mutation) {
            out.push(TAG_DOCUMENT);
            binary::write_document(out, document, None, &mut cursor)?;
        } else if let Mutation::DeleteDocument { id } = mutation {
            out.push(TAG_DELETE_DOCUMENT);
            put_bytes(out, id.as_bytes());
        } else if let Mutation::Bookmark(bookmark) = mutation {
            out.push(TAG_BOOKMARK);
            put_bytes(out, bookmark);
        } else {
            out.push(TAG_JSON);
            put_bytes(out, &serde_json::to_vec(mutation)?);
        }
    }
    Ok(())
}

/// Stored documents as one `HMS-TXN-3` payload, their chunk text resolved from `segment`
/// (compaction frames carry text inline). The binary form must be able to carry each
/// ([`carried_by_binary`]).
pub(super) fn binary_documents_payload(
    documents: &[&StoredDocument],
    segment: Option<&TextSegment>,
) -> Result<Vec<u8>> {
    let terms = FrameTerms::new(documents.iter().copied());
    let mut cursor = terms.cursor();
    let mut out = Vec::with_capacity(BINARY_MAGIC.len() + 64);
    out.extend_from_slice(BINARY_MAGIC);
    put_varint(&mut out, documents.len() as u64);
    terms.write(&mut out);
    for document in documents {
        out.push(TAG_DOCUMENT);
        binary::write_document(&mut out, document, segment, &mut cursor)?;
    }
    Ok(out)
}

pub(super) use binary::representable as carried_by_binary;

/// The mutations of an `HMS-TXN-3` or `HMS-TXN-4` payload body (after the magic), decoded one at a time.
pub(crate) struct BinaryDecoder<'a> {
    reader: Reader<'a>,
    terms: DecodedTerms,
    remaining: usize,
}

impl<'a> BinaryDecoder<'a> {
    pub(crate) fn new(body: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body);
        // Every mutation is at least its tag and one more byte.
        let remaining = reader.count(2)?;
        let terms = DecodedTerms::read(&mut reader)?;
        Ok(Self {
            reader,
            terms,
            remaining,
        })
    }

    pub(super) fn next_mutation(&mut self) -> Result<Option<Mutation>> {
        if self.remaining == 0 {
            anyhow::ensure!(
                self.reader.is_empty(),
                "binary journal payload has bytes after its last mutation"
            );
            return Ok(None);
        }
        self.remaining -= 1;
        Ok(Some(match self.reader.byte()? {
            TAG_JSON => serde_json::from_slice(self.reader.bytes()?)?,
            TAG_DOCUMENT => Mutation::Document(Arc::new(binary::read_document(
                &mut self.reader,
                &self.terms,
            )?)),
            TAG_DELETE_DOCUMENT => Mutation::DeleteDocument {
                id: self.reader.str()?.to_owned(),
            },
            TAG_BOOKMARK => Mutation::Bookmark(self.reader.bytes()?.into()),
            other => bail!("binary journal mutation tag {other} is invalid"),
        }))
    }
}

/// The mutations of a transaction payload of any format.
#[cfg(test)]
pub(super) fn decode(payload: &[u8]) -> Result<Vec<Mutation>> {
    if let Some(json) = payload.strip_prefix(JSON_MAGIC) {
        return Ok(serde_json::from_slice(json)?);
    }
    let body =
        binary_body(payload).ok_or_else(|| anyhow::anyhow!("payload has no journal magic"))?;
    let mut decoder = BinaryDecoder::new(body)?;
    let mut mutations = Vec::new();
    while let Some(mutation) = decoder.next_mutation()? {
        mutations.push(mutation);
    }
    Ok(mutations)
}

/// The JSON mutation array of a transaction payload of any format, as an `HMS-TXN-2`
/// payload of the same mutations carries it; `None` without a journal magic this build reads.
/// For tools that inspect frames as JSON.
pub(crate) fn payload_json(payload: &[u8]) -> Option<Result<Cow<'_, [u8]>>> {
    if let Some(json) = payload.strip_prefix(JSON_MAGIC) {
        return Some(Ok(Cow::Borrowed(json)));
    }
    let body = binary_body(payload)?;
    Some((|| {
        let mut decoder = BinaryDecoder::new(body)?;
        let mut mutations = Vec::new();
        while let Some(mutation) = decoder.next_mutation()? {
            mutations.push(mutation);
        }
        Ok(Cow::Owned(serde_json::to_vec(&mutations)?))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::documents::{self, EncodeMode, StoredChunk};
    use crate::core::encoding::TextEncoder;
    use crate::core::entangled::EntangledHVec;
    use crate::DocumentInput;
    use serde_json::json;

    fn input(value: serde_json::Value) -> DocumentInput {
        serde_json::from_value(value).unwrap()
    }

    /// Mutations covering every field the binary form carries: prepared documents (text kept
    /// and dropped, title weighting, embeddings, each encode mode, several chunks, non-ASCII
    /// terms) and hand-built ones (an explicit chunk id, unstemmed and long terms that keep the
    /// tree table, a vector), next to mutations carried as JSON.
    fn mutations() -> Vec<Mutation> {
        let prepare = |value, mode| {
            Mutation::Document(Arc::new(
                documents::prepare_with_options(
                    input(value),
                    64,
                    Some(2),
                    None,
                    TextEncoder::default(),
                    &documents::IngestOptions {
                        encode: mode,
                        ..Default::default()
                    },
                )
                .unwrap(),
            ))
        };
        let mut odd = documents::prepare_with_options(
            input(json!({"id": "odd", "text": "zeta alpha", "sourceUri": "s:é", "metadata": {"k": [1.5, null, "v"]}})),
            64,
            None,
            None,
            TextEncoder::default(),
            &documents::IngestOptions {
                encode: EncodeMode::Lexical,
                ..Default::default()
            },
        )
        .unwrap();
        let chunk: &mut StoredChunk = &mut odd.chunks[0];
        chunk.id = "custom:chunk".into();
        chunk.stemmed = false;
        chunk.vector = EntangledHVec {
            dim: 64,
            indices: vec![0, 7, 63],
        };
        chunk.vector_state = documents::VectorState::Encoded;
        chunk.terms =
            std::collections::BTreeMap::from([("x".repeat(40), u32::MAX), ("y".repeat(41), 0)])
                .into();
        vec![
            prepare(
                json!({"id": "a", "text": "Title Running\nrunners ran café Οδός", "titleWeight": 3,
                       "embeddings": [[1.0, -0.25]], "version": "7"}),
                EncodeMode::Eager,
            ),
            prepare(
                json!({"id": "b", "text": "one two three four five six", "chunkWords": 2,
                       "overlapWords": 1, "storeText": false}),
                EncodeMode::Lexical,
            ),
            prepare(
                json!({"id": "c", "text": "deferred words here"}),
                EncodeMode::Deferred,
            ),
            Mutation::Document(Arc::new(odd)),
            Mutation::DeleteDocument {
                id: "gone\"é".into(),
            },
            Mutation::Delete {
                id: "vector".into(),
            },
            Mutation::DeleteAtom {
                id: "absent-atom".into(),
            },
            Mutation::DeleteComposite {
                id: "absent-composite".into(),
            },
            Mutation::RefreshMeaningIndices {},
            Mutation::Vector {
                id: "v".into(),
                vector: EntangledHVec::new_deterministic(64, 3),
            },
        ]
    }

    /// A binary payload reads back as exactly the mutations it was built from: the same JSON
    /// an `HMS-TXN-2` payload of them holds, and the same binary bytes when encoded again.
    #[test]
    fn binary_payload_round_trips_every_field() -> Result<()> {
        let mutations = mutations();
        let payload = binary_payload(&mutations)?;
        assert!(payload.starts_with(BINARY_MAGIC));
        let json = payload_json(&payload).unwrap()?;
        assert_eq!(&*json, serde_json::to_vec(&mutations)?.as_slice());
        let decoded = decode(&payload)?;
        assert_eq!(binary_payload(&decoded)?, payload);
        Ok(())
    }

    #[test]
    fn a_bookmark_changes_the_frame_version_and_round_trips() -> Result<()> {
        for bookmark in [&b""[..], b"\0\xff save 7", &[7; 1024]] {
            for mut mutations in [Vec::new(), mutations()] {
                mutations.push(Mutation::Bookmark(bookmark.into()));
                let payload = binary_payload(&mutations)?;
                assert!(payload.starts_with(BOOKMARK_MAGIC));
                let decoded = decode(&payload)?;
                assert!(matches!(decoded.last(), Some(Mutation::Bookmark(b)) if **b == *bookmark));
                assert_eq!(binary_payload(&decoded)?, payload);
                for end in BOOKMARK_MAGIC.len()..payload.len() {
                    assert!(payload_json(&payload[..end]).unwrap().is_err());
                }
            }
        }
        Ok(())
    }

    /// A frame's bytes depend neither on the thread count nor on whether its documents already
    /// share a dictionary, one with words of documents outside the frame included.
    #[test]
    fn payload_bytes_do_not_depend_on_threads_or_shared_terms() -> Result<()> {
        let mut seed = 7u64;
        let mut mutations: Vec<Mutation> = (0..300)
            .map(|id| {
                let words: Vec<String> = (0..90)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        format!("w{}", seed % 1500)
                    })
                    .collect();
                let document = documents::prepare_with_options(
                    input(
                        json!({"id": id.to_string(), "text": words.join(" "), "chunkWords": 4096}),
                    ),
                    64,
                    None,
                    None,
                    TextEncoder::default(),
                    &documents::IngestOptions {
                        encode: EncodeMode::Lexical,
                        positions: true,
                        whole_document: true,
                        ..Default::default()
                    },
                )?;
                Ok(Mutation::Document(Arc::new(document)))
            })
            .collect::<Result<_>>()?;
        let on = |threads, mutations: &[Mutation]| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()?
                .install(|| binary_payload(mutations))
        };
        let (whole, part) = (on(1, &mutations)?, on(1, &mutations[..200])?);
        assert_eq!(on(7, &mutations)?, whole);
        let mut shared: Vec<_> = mutations
            .iter_mut()
            .map(|mutation| match mutation {
                Mutation::Document(document) => document,
                _ => unreachable!(),
            })
            .collect();
        documents::DocumentStore::share_document_terms(&mut shared);
        for threads in [1, 7] {
            assert_eq!(on(threads, &mutations)?, whole);
            assert_eq!(on(threads, &mutations[..200])?, part);
        }
        Ok(())
    }

    /// Damaged binary payloads fail to decode; none panics or allocates from a hostile length.
    #[test]
    fn truncated_or_corrupted_payloads_are_errors() -> Result<()> {
        let payload = binary_payload(&mutations())?;
        for end in BINARY_MAGIC.len()..payload.len() {
            assert!(
                payload_json(&payload[..end]).unwrap().is_err(),
                "prefix {end}"
            );
        }
        for at in BINARY_MAGIC.len()..payload.len() {
            for value in [0x00, 0x7f, 0x80, 0xff] {
                let mut damaged = payload.clone();
                damaged[at] = value;
                let _ = payload_json(&damaged).unwrap();
            }
        }
        let mut huge = BINARY_MAGIC.to_vec();
        put_varint(&mut huge, u64::MAX);
        assert!(payload_json(&huge).unwrap().is_err());
        Ok(())
    }
}
