// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use super::*;

const OPEN_REPLAY_BYTES: usize = 8 << 20;
/// The largest frame of several mutations that opening decodes in full.
pub(super) const OPEN_FRAME_BYTES: usize = 1 << 20;

impl WarmCore {
    /// Bundle vectors respecting the PrivacyConfig.
    /// When dp_enabled, uses Laplace noise with the configured epsilon.
    pub fn bundle<V: std::borrow::Borrow<EntangledHVec>>(&self, vectors: &[V]) -> EntangledHVec {
        if self.config.privacy.dp_enabled {
            EntangledHVec::bundle_dp_in_space(vectors, self.config.privacy.epsilon, self.dimensions)
        } else {
            EntangledHVec::bundle(vectors)
        }
    }

    pub(super) fn maybe_encrypt<'a>(&self, data: &'a [u8]) -> Result<std::borrow::Cow<'a, [u8]>> {
        #[cfg(feature = "security")]
        if let Some(ref enc) = self.encryption {
            return enc.encrypt(data).map(std::borrow::Cow::Owned);
        }
        Ok(std::borrow::Cow::Borrowed(data))
    }

    /// Decrypts `data` when the store is encrypted; a plaintext buffer is returned as is.
    pub(super) fn maybe_decrypt(&self, data: Vec<u8>) -> Result<Vec<u8>> {
        #[cfg(feature = "security")]
        if let Some(ref enc) = self.encryption {
            return enc.decrypt(&data);
        }
        Ok(data)
    }

    pub(super) fn load_from_log(&self) -> Result<()> {
        self.load_from_log_after(0)
    }

    /// Replays the frames from offset `from`, the documents before it being installed.
    pub(super) fn load_from_log_after(&self, from: usize) -> Result<()> {
        let shards = self.shards.write();
        self.replay_committed(from, &shards, true)?;
        self.rebuild_meaning_indices();
        Ok(())
    }

    pub(super) fn rebuild_meaning_indices(&self) {
        if let Some(atoms) = &self.atom_memory {
            atoms.rebuild_indices();
        }
        if let Some(composites) = &self.composite_memory {
            composites.rebuild_indices();
        }
    }

    /// Applies every committed frame from journal offset `from` to the end of the journal, in
    /// order, and returns the offset after the last one.
    pub(super) fn replay_from(&self, from: usize, shards: &ShardSet) -> Result<usize> {
        self.replay_committed(from, shards, false)
    }

    fn replay_committed(&self, from: usize, shards: &ShardSet, opening: bool) -> Result<usize> {
        let mut pending = Vec::new();
        let mut pending_bytes = 0;
        let mut pending_start = from;
        let flush = |pending: &mut Vec<Mutation>, bytes: &mut usize, start: usize| -> Result<()> {
            if !pending.is_empty() {
                self.replay_mutations(pending, shards).with_context(|| {
                    format!("cannot replay document frames starting at {start}")
                })?;
                pending.clear();
                *bytes = 0;
            }
            Ok(())
        };
        let mut offset = from;
        while offset < self.arena.stats().used_bytes {
            let (data, _) = self
                .arena
                .read_frame(offset)
                .with_context(|| format!("cannot replay arena frame at {offset}"))?;
            let frame_bytes = data.len();
            // Only an encrypted store can fail here, and the first frame that does is almost
            // always a wrong passphrase rather than damage, so say so instead of hiding it.
            let payload = self.maybe_decrypt(data).with_context(|| {
                format!("cannot decrypt arena frame at {offset}: wrong passphrase, or the store is corrupted")
            })?;
            let binary = journal::binary_body(&payload);
            // Compaction writes frames of nothing but documents. Opening can bulk-index
            // consecutive ones without changing the frame boundaries a refreshing reader sees.
            let small = binary.filter(|body| {
                opening
                    && (frame_bytes <= OPEN_FRAME_BYTES
                        || body.first() == Some(&1) && frame_bytes <= OPEN_REPLAY_BYTES)
            });
            if small.is_none() || pending_bytes + frame_bytes > OPEN_REPLAY_BYTES {
                flush(&mut pending, &mut pending_bytes, pending_start)?;
            }
            let frame_context = || format!("cannot replay arena frame at {offset}");
            if let Some(body) = small {
                let mutations = decode_all(body).with_context(frame_context)?;
                let validate = |mutations: &[Mutation]| {
                    mutations
                        .iter()
                        .try_for_each(|mutation| self.validate_mutation(mutation))
                };
                if mutations.iter().all(|m| matches!(m, Mutation::Document(_))) {
                    validate(&mutations).with_context(frame_context)?;
                    for mutation in mutations {
                        if pending.len() == REPLAY_CHUNK {
                            flush(&mut pending, &mut pending_bytes, pending_start)?;
                        }
                        if pending.is_empty() {
                            pending_start = offset;
                        }
                        pending.push(mutation);
                    }
                    pending_bytes += frame_bytes;
                } else {
                    flush(&mut pending, &mut pending_bytes, pending_start)?;
                    for chunk in mutations.chunks(REPLAY_CHUNK) {
                        validate(chunk)
                            .and_then(|()| self.replay_mutations(chunk, shards))
                            .with_context(frame_context)?;
                    }
                }
            } else if let Some(json) = payload.strip_prefix(mutation::TRANSACTION_MAGIC) {
                self.replay_frame(json, shards)?;
            } else if let Some(body) = binary {
                self.replay_binary_frame(body, shards)
                    .with_context(frame_context)?;
            } else {
                anyhow::bail!(match super::super::format::scan::classify_payload(&payload) {
                    super::super::format::scan::PayloadKind::OtherTransactionVersion(version)
                        if version.parse::<u32>().is_ok_and(|v| {
                            v > super::super::format::TRANSACTION_VERSION_NEWEST
                        }) =>
                    {
                        format!("journal frame format HMS-TXN-{version} is newer than the supported HMS-TXN-4; open the store with a release that supports it")
                    }
                    _ => "unsupported transaction format; re-encode original sources into a new store".to_string(),
                });
            }
            let next = self.arena.next_offset(offset)?;
            if offset == 0 && binary.is_some_and(journal::is_only_a_bookmark) {
                self.image.note_carried(next);
            }
            // Replay owns the decoded data, so later work can reload these pages from disk.
            self.arena
                .release_pages(offset, next.saturating_sub(offset));
            offset = next;
        }
        flush(&mut pending, &mut pending_bytes, pending_start)?;
        Ok(offset)
    }

    /// Decodes one committed journal frame and applies it in order, `REPLAY_CHUNK` mutations
    /// at a time, so a frame written by one large batch is never held decoded in full. The
    /// frame passed its checksum; an invalid mutation still fails the open, as before.
    /// Applies replayed mutations; ones a store served from a checkpoint cannot take
    /// rebuild it first, as they would have when committed.
    pub(super) fn replay_mutations(&self, mutations: &[Mutation], shards: &ShardSet) -> Result<()> {
        if !self.checkpoint_accepts(mutations) {
            self.hydrate_documents()?;
        }
        self.validate_audit_transitions(mutations)?;
        self.apply_mutations(&self.prepare_mutations(mutations), shards)?;
        let segment = self.documents.read().text_segment();
        segment.map_or(Ok(()), |segment| segment.drain_scrubs())
    }

    pub(super) fn replay_frame(&self, json: &[u8], shards: &ShardSet) -> Result<()> {
        struct Chunked<'a, F> {
            apply: F,
            failure: &'a mut Option<anyhow::Error>,
        }
        impl<'de, F: FnMut(&[Mutation]) -> Result<()>> serde::de::Visitor<'de> for Chunked<'_, F> {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a sequence")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                mut self,
                mut seq: A,
            ) -> std::result::Result<(), A::Error> {
                let mut chunk = Vec::with_capacity(REPLAY_CHUNK);
                loop {
                    let next = seq.next_element::<Mutation>()?;
                    let done = next.is_none();
                    chunk.extend(next);
                    if chunk.len() == REPLAY_CHUNK || (done && !chunk.is_empty()) {
                        if let Err(error) = (self.apply)(&chunk) {
                            *self.failure = Some(error);
                            return Err(serde::de::Error::custom("journal replay failed"));
                        }
                        chunk.clear();
                    }
                    if done {
                        return Ok(());
                    }
                }
            }
        }
        let mut failure = None;
        let mut decoder = serde_json::Deserializer::from_slice(json);
        let decoded = serde::Deserializer::deserialize_seq(
            &mut decoder,
            Chunked {
                apply: |chunk: &[Mutation]| {
                    for mutation in chunk {
                        self.validate_mutation(mutation)?;
                    }
                    self.replay_mutations(chunk, shards)
                },
                failure: &mut failure,
            },
        );
        if let Some(error) = failure {
            return Err(error);
        }
        decoded?;
        decoder.end()?;
        Ok(())
    }

    /// [`Self::replay_frame`] for a binary payload body: mutations are decoded and
    /// applied `REPLAY_CHUNK` at a time, the frame's term dictionary held meanwhile.
    pub(super) fn replay_binary_frame(&self, body: &[u8], shards: &ShardSet) -> Result<()> {
        let mut decoder = journal::BinaryDecoder::new(body)?;
        let mut chunk = Vec::with_capacity(REPLAY_CHUNK);
        loop {
            let next = decoder.next_mutation()?;
            let done = next.is_none();
            chunk.extend(next);
            if chunk.len() == REPLAY_CHUNK || (done && !chunk.is_empty()) {
                for mutation in &chunk {
                    self.validate_mutation(mutation)?;
                }
                self.replay_mutations(&chunk, shards)?;
                chunk.clear();
            }
            if done {
                return Ok(());
            }
        }
    }

    /// `mutations` as a journal payload in this store's format, or the one format that carries a
    /// bookmark.
    pub(super) fn transaction_payload(&self, mutations: &[Mutation]) -> Result<Vec<u8>> {
        if journal::carries_bookmark(mutations) {
            return journal::binary_payload(mutations);
        }
        match self.journal {
            journal::JournalFormat::Json => mutation::transaction_payload(mutations),
            journal::JournalFormat::Binary => journal::binary_payload(mutations),
        }
    }
}

fn decode_all(body: &[u8]) -> Result<Vec<Mutation>> {
    let mut decoder = journal::BinaryDecoder::new(body)?;
    let mut mutations = Vec::new();
    while let Some(mutation) = decoder.next_mutation()? {
        mutations.push(mutation);
    }
    Ok(mutations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_compacted_document_frames_across_batch_boundaries() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = Some(directory.path().display().to_string());
        let open = || WarmCore::new(256, path.clone(), None);
        let document = |index: usize, version: &str| {
            serde_json::from_value(serde_json::json!({
                "id": format!("doc-{index:04}"), "version": version,
                "text": format!("Harbor source {index} revision {version}.")
            }))
        };
        let writer = open()?;
        writer.memorize_documents(
            (0..REPLAY_CHUNK + 2)
                .map(|index| document(index, "original"))
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )?;
        writer.compact_without_reorder()?;
        writer.memorize_document(document(REPLAY_CHUNK - 1, "intermediate")?)?;
        writer.memorize_document(document(REPLAY_CHUNK - 1, "current")?)?;
        writer.delete_document(&format!("doc-{:04}", REPLAY_CHUNK))?;
        drop(writer);

        let reopened = open()?;
        assert_eq!(reopened.document_count(), REPLAY_CHUNK + 1);
        for (index, version) in [
            (REPLAY_CHUNK - 1, "current"),
            (REPLAY_CHUNK + 1, "original"),
        ] {
            let chunk = reopened
                .read_document_chunk(&format!("doc-{index:04}"), 0)?
                .context("missing recovered chunk")?;
            assert_eq!(chunk.document.version, version);
            assert_eq!(
                chunk.text.as_deref(),
                Some(format!("Harbor source {index} revision {version}.").as_str())
            );
        }
        assert!(!reopened.has_document(&format!("doc-{:04}", REPLAY_CHUNK)));
        Ok(())
    }
}
