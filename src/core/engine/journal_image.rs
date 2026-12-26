// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! An image of the documents beside the journal that wrote them.
//!
//! A checkpoint (`documents.ckpt`) replaces the frames before it, and with them the history they
//! hold. A store of facts written through the memory API keeps its journal instead: a flush or
//! close writes the same image as a cache of the state after the frames up to some offset, and the next
//! open maps it and replays only the frames after that.
//!
//! The image is a cache. It is used only if its description names this journal, its last covered
//! frame and the image file; anything else is a full replay, never a failed open. The files are
//! named `seg_*.bin` so that every compaction and scrub, of earlier releases too, removes them
//! with the segments they describe: they hold the text of documents a purge must erase.
//!
//! An image holds no text hypervectors. A store that has some says so ([`Described::omits`]), and
//! they are read back from the journal before anything uses or rewrites them
//! ([`WarmCore::load_omitted_vectors`]).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::WarmCore;
use crate::core::documents::{CheckpointBase, DocumentStore, StoredDocument};
use crate::core::durable_file;
use crate::core::memory_api::is_fact;

/// The image is in one of two files, so that a new one can be written while the other is mapped.
const IMAGES: [&str; 2] = ["seg_documents.a.bin", "seg_documents.b.bin"];
/// Says which file is the image and what it covers. Replaced atomically once that file is synced.
const DESCRIPTION: &str = "seg_documents.meta.bin";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Described {
    version: u32,
    /// Index into [`IMAGES`].
    file: usize,
    /// CRC32 of the image file.
    image: u32,
    /// The last frame the image covers, and the CRC32 of its stored payload.
    frame: usize,
    payload: u32,
    /// Frames before the journal offset replay starts from.
    covered: usize,
    /// Whether documents had text hypervectors, which the image leaves out.
    omits: bool,
    /// The bookmark as of `covered`, and its CRC32.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bookmark: Option<(Arc<[u8]>, u32)>,
}

struct Covered {
    end: usize,
    omits: bool,
    bookmark: Option<Arc<[u8]>>,
}

const VERSION: u32 = 1;

fn file_crc(path: &Path) -> Result<u32> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = crc32fast::Hasher::new();
    let mut block = vec![0; 1 << 20];
    loop {
        match std::io::Read::read(&mut file, &mut block)? {
            0 => return Ok(hasher.finalize()),
            read => hasher.update(&block[..read]),
        }
    }
}

/// Overwrites and removes an image file, which must not be mapped.
fn remove_image(directory: &Path, file: usize) -> Result<()> {
    let path = directory.join(IMAGES[file]);
    if path.symlink_metadata().is_ok() {
        durable_file::scrub_remove_file(&path)?;
        durable_file::sync_directory(directory)?;
    }
    Ok(())
}

impl WarmCore {
    /// Serves the documents from the image beside the journal if there is a valid one, and
    /// returns the offset to replay from.
    pub(super) fn open_journal_image(&self) -> Option<usize> {
        let directory = self.arena.data_dir();
        directory.join(DESCRIPTION).symlink_metadata().ok()?;
        match self.try_journal_image(&directory) {
            Ok(from) => Some(from),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "document image not used; replaying the journal");
                None
            }
        }
    }

    fn try_journal_image(&self, directory: &Path) -> Result<usize> {
        let description = self.maybe_decrypt(std::fs::read(directory.join(DESCRIPTION))?)?;
        let described: Described = serde_json::from_slice(&description)?;
        ensure!(described.version == VERSION, "another image version");
        ensure!(
            described.covered <= self.arena.stats().used_bytes,
            "the image covers more than the journal holds"
        );
        let (payload, _) = self.arena.read_frame(described.frame)?;
        ensure!(
            crc32fast::hash(&payload) == described.payload,
            "the image covers another journal"
        );
        // A rotation since moves the next frame to a new segment.
        let from = self.arena.next_offset(described.frame)?;
        ensure!(
            from >= described.covered && from <= self.arena.stats().used_bytes,
            "the image ends inside the journal's frames"
        );
        let name = IMAGES.get(described.file).context("no such image file")?;
        let path = directory.join(name);
        ensure!(
            file_crc(&path)? == described.image,
            "another image is in its place"
        );
        ensure!(
            described
                .bookmark
                .as_ref()
                .is_none_or(|(bookmark, crc)| crc32fast::hash(bookmark) == *crc),
            "the described bookmark is damaged"
        );
        self.serve_image_at(&path)?;
        *self.bookmark.write() = described.bookmark.map(|(bookmark, _)| bookmark);
        self.journal_image
            .file
            .store(described.file, Ordering::Release);
        self.journal_image.mapped.store(true, Ordering::Release);
        // Left by a process that did not close.
        if let Err(error) = remove_image(directory, 1 - described.file) {
            tracing::warn!(error = %format!("{error:#}"), "superseded document image not removed");
        }
        self.journal_image
            .omits
            .store(described.omits, Ordering::Release);
        self.journal_image
            .frame
            .store(described.frame, Ordering::Release);
        self.journal_image.covered.store(from, Ordering::Release);
        self.journal_image.facts.store(true, Ordering::Release);
        Ok(from)
    }

    /// Whether automatic checkpoints would cost this store history: it holds facts, whose
    /// journal answers `query_history`, and only an explicit compaction or a purge may drop it.
    pub(super) fn keeps_journal(&self) -> bool {
        self.journal_image.facts.load(Ordering::Acquire)
    }

    /// [`Self::keeps_journal`], for a store whose facts may all be in its checkpoint, where no
    /// frame shows them: looks at each document of the checkpoint until it finds one, forgotten
    /// ones too, which its history still has.
    pub(super) fn holds_facts(&self) -> Result<bool> {
        if self.keeps_journal() {
            return Ok(true);
        }
        let Some(base) = self.history_base()? else {
            return Ok(false);
        };
        for info in base.document_infos() {
            let (info, _) = info?;
            if is_fact(&info.version, &info.metadata) {
                self.journal_image.facts.store(true, Ordering::Release);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Writes an image of the store when enough frames follow the last one: at close
    /// `document_checkpoint.min_journal_bytes` of them, and at a flush also a quarter of what
    /// the last one covers, so that all flushes together write a bounded multiple of the journal.
    pub(super) fn write_journal_image_if_due(&self, closing: bool) -> Result<()> {
        let covered = self.journal_image.covered.load(Ordering::Acquire);
        let pending = self.arena.stats().used_bytes.saturating_sub(covered);
        let least = self.config.document_checkpoint.min_journal_bytes;
        if pending == 0
            || pending
                < if closing {
                    least
                } else {
                    least.max(covered / 4)
                }
            || !self.takes_journal_image()
        {
            return Ok(());
        }
        let Some(_compaction) = self.compaction.try_lock() else {
            return Ok(());
        };
        let directory = self.arena.data_dir();
        // The last image stays until the new one is described. Without a mapping either file is
        // free; the other one than last time is used, so the last one is still whole.
        let last = self.journal_image.file.load(Ordering::Acquire);
        let file = 1 - last;
        remove_image(&directory, file)?;
        let mapped = self.journal_image.mapped.load(Ordering::Acquire);
        let written = self.write_journal_image(&directory, file);
        match written {
            Ok(true) if mapped => {}
            Ok(true) => {
                self.journal_image.file.store(file, Ordering::Release);
                remove_image(&directory, last)?;
            }
            Ok(false) | Err(_) => remove_image(&directory, file)?,
        }
        written.map(drop)
    }

    /// Whether an image may stand for every frame so far. Holds while the caller keeps commits
    /// out.
    fn takes_journal_image(&self) -> bool {
        !self.read_only
            && self.is_opened()
            && self.writes_checkpoints()
            // The purge drops the image.
            && !self.purge_pending()
            // A record still to be delivered is in a frame the image would skip.
            && self.audit_pending.read().is_empty()
            // A checkpoint is the state before the first frame of this generation.
            && !self.has_checkpoint_file()
    }

    /// Unmaps the image this engine opened from and removes it if a newer one was written.
    /// Nothing else may use the engine.
    pub(super) fn release_journal_image(&self) -> Result<()> {
        if !self.journal_image.mapped.load(Ordering::Acquire)
            || !self.journal_image.superseded.load(Ordering::Acquire)
        {
            return Ok(());
        }
        let serving = self.take_serving_image();
        *self.documents.write() = DocumentStore::opened();
        // A view that outlives the engine still reads it; the next open removes it.
        if serving.is_some_and(|image| Arc::strong_count(&image) > 1) {
            return Ok(());
        }
        let file = self.journal_image.file.load(Ordering::Acquire);
        remove_image(&self.arena.data_dir(), file)
    }

    /// Writes the image to `file` and then the description that names it; false, with neither
    /// in use, if an image cannot hold the documents.
    fn write_journal_image(&self, directory: &Path, file: usize) -> Result<bool> {
        let path = directory.join(IMAGES[file]);
        let Some(Covered {
            end,
            omits,
            bookmark,
        }) = self.write_image_file(directory, &path)?
        else {
            return Ok(false);
        };
        // From the last covered frame, not the offset after it: a rotation since then leaves the
        // end of a segment there.
        let mut frame = match self.journal_image.covered.load(Ordering::Acquire) {
            0 => 0,
            _ => self
                .arena
                .next_offset(self.journal_image.frame.load(Ordering::Acquire))?,
        };
        loop {
            match self.arena.next_offset(frame)? {
                next if next >= end => break,
                next => frame = next,
            }
        }
        let described = Described {
            version: VERSION,
            file,
            image: file_crc(&path)?,
            frame,
            payload: crc32fast::hash(&self.arena.read_frame(frame)?.0),
            covered: end,
            omits,
            bookmark: bookmark.map(|bookmark| {
                let crc = crc32fast::hash(&bookmark);
                (bookmark, crc)
            }),
        };
        durable_file::sync_directory(directory)?;
        let description = serde_json::to_vec(&described)?;
        let description = self.maybe_encrypt(&description)?;
        durable_file::atomic_write(&directory.join(DESCRIPTION), &description)?;
        self.journal_image.frame.store(frame, Ordering::Release);
        self.journal_image.covered.store(end, Ordering::Release);
        self.journal_image.superseded.store(true, Ordering::Release);
        Ok(true)
    }

    /// Writes the live documents, without hypervectors, to `path`, and returns the end of the
    /// frames they are the state of, whether hypervectors were left out and the bookmark there;
    /// `None` if an image cannot hold them.
    fn write_image_file(&self, directory: &Path, path: &Path) -> Result<Option<Covered>> {
        let generation = directory
            .file_name()
            .context("the journal has no name")?
            .to_string_lossy()
            .into_owned();
        self.documents.write().omit_vectors();
        let merges = || self.streams_checkpoints() && self.documents.read().can_merge_checkpoint();
        if !merges() {
            self.hydrate_documents()?;
            self.documents.write().omit_vectors();
        }
        let _transaction = self.mutation_gate.maintenance();
        // What the image covers must survive a crash before the image does.
        self.arena.flush()?;
        let end = self.arena.stats().used_bytes;
        // Commits ran until the lease was taken.
        if !self.takes_journal_image() {
            return Ok(None);
        }
        let merges = merges();
        let store = self.documents.read();
        if store.has_base() && !merges {
            return Ok(None);
        }
        let omits = self.journal_image.omits.load(Ordering::Acquire) || store.holds_vectors();
        let covered = Covered {
            end,
            omits,
            bookmark: self.bookmark.read().clone(),
        };
        if merges {
            let written = self.stream_image(&store, path, &generation, None)?;
            return Ok(written.map(|_| covered));
        }
        let Some(bytes) = self.encode_checkpoint(&store, &generation)? else {
            return Ok(None);
        };
        drop(store);
        let mut file = std::fs::File::create_new(path)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        Ok(Some(covered))
    }

    /// Reads the text hypervectors an image left out back from the journal, before anything
    /// queries, counts, persists or rewrites them. Takes the write lease: the caller holds none.
    pub(super) fn load_omitted_vectors(&self) -> Result<()> {
        if !self.journal_image.omits.load(Ordering::Acquire) {
            return Ok(());
        }
        self.hydrate_documents()?;
        {
            let transaction = self.mutation_gate.begin_write();
            if !self.journal_image.omits.load(Ordering::Acquire) {
                return Ok(());
            }
            let encoded: Vec<Arc<StoredDocument>> = {
                let store = self.documents.read();
                self.journal_documents()?
                    .into_values()
                    .filter(|document| {
                        document.chunks.iter().any(|c| c.vector_state.is_encoded())
                            && store
                                .get(&document.id)
                                .is_some_and(|live| live.version == document.version)
                    })
                    .collect()
            };
            let shards = self.shards.write();
            for document in &encoded {
                for chunk in &document.chunks {
                    if chunk.vector_state.is_encoded() {
                        shards.insert(chunk.id.clone(), chunk.vector.clone(), self.dimensions)?;
                    }
                }
            }
            self.documents.write().insert_batch(encoded)?;
            shards.try_for_each_shard(|shard| shard.rebuild_inverted_index(self.dimensions))?;
            self.journal_image.omits.store(false, Ordering::Release);
            let _publication = transaction.publish();
        }
        self.load_indices()
    }

    /// [`Self::load_omitted_vectors`] for a call that reports no error: it answers without them.
    pub(super) fn try_load_omitted_vectors(&self) {
        if let Err(error) = self.load_omitted_vectors() {
            tracing::error!(error = %format!("{error:#}"), "stored text vectors could not be read back");
        }
    }

    pub(super) fn omits_vectors(&self) -> bool {
        self.journal_image.omits.load(Ordering::Acquire)
    }

    /// Serves the documents from the image at `path`, as from a checkpoint.
    fn serve_image_at(&self, path: &Path) -> Result<()> {
        let image = Arc::new(self.load_checkpoint(path)?);
        *self.documents.write() = DocumentStore::over(CheckpointBase::new(Arc::clone(&image)));
        self.set_serving_image(image);
        Ok(())
    }
}

/// What the engine knows of the image beside its journal.
#[derive(Default)]
pub(super) struct JournalImage {
    /// Whether a fact was written or read: see [`WarmCore::keeps_journal`].
    pub(super) facts: std::sync::atomic::AtomicBool,
    /// Whether the documents came from an image that left their hypervectors in the journal.
    omits: std::sync::atomic::AtomicBool,
    /// The journal offset the image covers; 0 without one.
    covered: std::sync::atomic::AtomicUsize,
    /// The last frame before `covered`.
    frame: std::sync::atomic::AtomicUsize,
    /// The file last written, or the one this engine opened from while that is mapped.
    file: std::sync::atomic::AtomicUsize,
    /// Whether this engine opened from `file`, which then stays until it closes.
    mapped: std::sync::atomic::AtomicBool,
    /// Whether this engine wrote an image.
    superseded: std::sync::atomic::AtomicBool,
}

impl JournalImage {
    pub(super) fn note(&self, document: &StoredDocument) {
        if !self.facts.load(Ordering::Relaxed) && is_fact(&document.version, &document.metadata) {
            self.facts.store(true, Ordering::Release);
        }
    }

    /// A compaction published: the image went with the journal it covered.
    pub(super) fn reset(&self) {
        self.covered.store(0, Ordering::Release);
        self.mapped.store(false, Ordering::Release);
        self.superseded.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::memory_api::{
        ForgetOptions, ForgetScope, ManualClock, Memory, MemoryConfig, RecallOptions, RememberInput,
    };
    use crate::core::{documents, WarmConfig};
    use serde_json::{json, Value};

    fn config(plaintext: bool) -> WarmConfig {
        let mut config = WarmConfig::default();
        config.document_checkpoint.min_journal_bytes = 0;
        config.security.plaintext = plaintext;
        config
    }

    fn open(dir: &Path, config: &WarmConfig) -> Arc<WarmCore> {
        let path = Some(dir.display().to_string());
        Arc::new(WarmCore::new(256, path, Some(config.clone())).unwrap())
    }

    /// Writes facts `range`, superseding some and forgetting others without a purge.
    fn write(core: &Arc<WarmCore>, vectors: bool, range: std::ops::Range<i64>) {
        let config = MemoryConfig {
            text_vectors: vectors,
            ..Default::default()
        };
        let clock = Arc::new(ManualClock::new(0));
        let memory = Memory::with_config(core.clone(), config)
            .unwrap()
            .with_clock(clock.clone());
        for i in range {
            clock.set(1_000 + i);
            let input = RememberInput {
                id: Some(format!("f{i}")),
                text: format!("fact number{i} group{}", i % 5),
                metadata: Some(json!({ "n": i })),
                supersedes: (i % 6 == 5).then(|| vec![format!("f{}", i - 3)]),
                ..Default::default()
            };
            memory.remember(input).unwrap();
            if i % 7 == 6 {
                let ids = vec![format!("f{}", i - 4)];
                let options = ForgetOptions {
                    purge: false,
                    ..Default::default()
                };
                memory.forget(&ForgetScope::Ids { ids }, &options).unwrap();
            }
        }
    }

    fn documents(core: &Arc<WarmCore>) -> Value {
        let memory = Memory::new(core.clone());
        let recalled: Vec<_> = (0..5)
            .map(|g| {
                let options = RecallOptions {
                    as_of: Some(5_000),
                    ..Default::default()
                };
                memory.recall(&format!("group{g}"), &options).unwrap()
            })
            .collect();
        json!([core.list_documents(None, 1_000).unwrap(), recalled])
    }

    fn vectors(core: &WarmCore) -> Value {
        let hits: Vec<_> = (0..5)
            .map(|g| {
                let query = core.encode_text(&format!("fact group{g}"));
                let mut hits: Vec<_> = core
                    .query(&query, 50)
                    .unwrap()
                    .into_iter()
                    .map(|hit| (hit.id, hit.similarity.to_bits()))
                    .collect();
                hits.sort();
                hits
            })
            .collect();
        json!([core.vector_count(), hits])
    }

    /// The only image beside a journal.
    fn image_of(journal: &Path) -> std::path::PathBuf {
        let mut images = IMAGES.map(|name| journal.join(name)).into_iter();
        let image = images.find(|path| path.exists()).unwrap();
        assert!(!images.any(|path| path.exists()), "one image is kept");
        image
    }

    fn described(core: &WarmCore) -> bool {
        core.arena.data_dir().join(DESCRIPTION).exists()
    }

    /// A store reopened from an image answers as one that replays its whole journal: documents,
    /// recall, text vectors and every historical position, over several sessions, whether it is
    /// encrypted and whether its facts have vectors. Its history starts where the journal does.
    #[test]
    fn an_image_answers_as_the_whole_journal_does() {
        for (plaintext, encoded) in [(true, false), (true, true), (false, false), (false, true)] {
            let (with, without) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let imaged = config(plaintext);
            let mut replayed = imaged.clone();
            replayed.document_checkpoint.enabled = false;
            let mut positions = Vec::new();
            for session in 0..4 {
                let cores = [open(with.path(), &imaged), open(without.path(), &replayed)];
                assert_eq!(described(&cores[0]), session > 0);
                assert_eq!(cores[0].serves_from_checkpoint(), session > 0);
                assert_eq!(cores[0].omits_vectors(), session > 0 && encoded);
                assert!(!described(&cores[1]));
                for core in &cores {
                    // The last session writes facts of the other kind.
                    write(
                        core,
                        encoded != (session == 3),
                        session * 20..session * 20 + 20,
                    );
                    core.flush().unwrap();
                }
                let context = format!("{plaintext} {encoded} {session}");
                assert_eq!(documents(&cores[0]), documents(&cores[1]), "{context}");
                positions.push(cores[0].journal_position());
                let bounds = cores[0].history_bounds().unwrap();
                assert_eq!(bounds.oldest.offset, 0, "{context}");
                for at in &positions {
                    let seen = |core: &WarmCore, offset: u64| {
                        let mut at = core.journal_position();
                        at.offset = offset;
                        let view = core.history_view(&at).unwrap();
                        serde_json::to_value(view.list_documents(None, 1_000).unwrap()).unwrap()
                    };
                    // The facts' ids and times are the same, so both journals have one layout.
                    if plaintext {
                        assert_eq!(seen(&cores[0], at.offset), seen(&cores[1], at.offset));
                    } else {
                        seen(&cores[0], at.offset);
                    }
                }
                // Sessions 0 and 2 close without having read the vectors back.
                if session % 2 == 1 {
                    assert_eq!(vectors(&cores[0]), vectors(&cores[1]), "{context}");
                    assert!(!cores[0].omits_vectors());
                    assert_eq!(documents(&cores[0]), documents(&cores[1]), "{context}");
                }
            }
            // A compaction rewrites the vectors an image left out.
            let cores = [open(with.path(), &imaged), open(without.path(), &replayed)];
            for core in &cores {
                core.compact().unwrap();
            }
            assert!(!described(&cores[0]));
            assert_eq!(vectors(&cores[0]), vectors(&cores[1]));
            drop(cores);
            let cores = [open(with.path(), &imaged), open(without.path(), &replayed)];
            assert_eq!(vectors(&cores[0]), vectors(&cores[1]));
            assert_eq!(documents(&cores[0]), documents(&cores[1]));
        }
    }

    /// Only a valid image of this journal is used: any other opens the store from the journal,
    /// and the next close replaces it.
    #[test]
    fn a_damaged_or_foreign_image_is_ignored() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let config = config(true);
        for (path, range) in [(dir.path(), 0..30), (other.path(), 210..240)] {
            write(&open(path, &config), true, range);
        }
        let expected = {
            let core = open(dir.path(), &config);
            assert!(core.serves_from_checkpoint());
            (documents(&core), vectors(&core))
        };
        let journal = dir.path().join("vectors_data.bin");
        let foreign = other.path().join("vectors_data.bin");
        let saved = [
            std::fs::read(image_of(&journal)).unwrap(),
            std::fs::read(journal.join(DESCRIPTION)).unwrap(),
        ];
        let named = image_of(&journal);
        let mut damages: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::new();
        for at in [0, 9, 40, saved[0].len() / 2, saved[0].len() - 1] {
            let mut image = saved[0].clone();
            image[at] ^= 1;
            damages.push((format!("image byte {at}"), image, saved[1].clone()));
            let short = saved[0][..at].to_vec();
            damages.push((format!("image cut at {at}"), short, saved[1].clone()));
        }
        for at in 0..saved[1].len() {
            let short = saved[1][..at].to_vec();
            damages.push((format!("description cut at {at}"), saved[0].clone(), short));
        }
        let image = std::fs::read(image_of(&foreign)).unwrap();
        let description = std::fs::read(foreign.join(DESCRIPTION)).unwrap();
        damages.push(("foreign image".into(), image.clone(), saved[1].clone()));
        damages.push(("foreign pair".into(), image, description));
        for (name, image, description) in damages {
            for name in IMAGES {
                let _ = std::fs::remove_file(journal.join(name));
            }
            std::fs::write(&named, image).unwrap();
            std::fs::write(journal.join(DESCRIPTION), description).unwrap();
            let core = open(dir.path(), &config);
            assert!(!core.serves_from_checkpoint(), "{name}");
            assert_eq!((documents(&core), vectors(&core)), expected, "{name}");
            drop(core);
            let core = open(dir.path(), &config);
            assert!(core.serves_from_checkpoint(), "{name}: replaced at close");
            assert_eq!(documents(&core), expected.0, "{name}");
        }
    }

    /// A store that is flushed but never closed, or stopped at any step of writing an image,
    /// opens with everything it held, and from the last image that was finished.
    #[test]
    fn a_store_that_is_never_closed_opens_from_its_last_image() {
        let config = config(true);
        for closed_before in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            if closed_before {
                write(&open(dir.path(), &config), true, 0..20);
            }
            let core = open(dir.path(), &config);
            let journal = core.arena.data_dir();
            let reopened = |context: &str, served: bool| {
                let copy = tempfile::tempdir().unwrap();
                copy_store(dir.path(), copy.path());
                let other = open(copy.path(), &config);
                assert_eq!(other.serves_from_checkpoint(), served, "{context}");
                assert_eq!(documents(&other), documents(&core), "{context}");
                assert_eq!(vectors(&other), vectors(&core), "{context}");
                if served {
                    image_of(&other.arena.data_dir());
                }
            };
            for round in 1..5 {
                write(&core, true, round * 20..round * 20 + 20);
                let context = format!("{closed_before} {round}");
                reopened(&context, closed_before || round > 1);
                // Stopped after the image, before its description.
                let last = core.journal_image.file.load(Ordering::Acquire);
                remove_image(&journal, 1 - last).unwrap();
                let path = journal.join(IMAGES[1 - last]);
                core.write_image_file(&journal, &path).unwrap().unwrap();
                // The second flush of a store that maps an image replaces the described one.
                let replaces = closed_before && round > 1;
                reopened(&context, !replaces && (closed_before || round > 1));
                core.flush().unwrap();
                let covered = core.journal_image.covered.load(Ordering::Acquire);
                assert_eq!(covered, core.arena.stats().used_bytes, "{context}");
                reopened(&context, true);
            }
            drop(core);
            image_of(&journal);
        }
    }

    /// Writers and readers may run while a flush writes an image.
    #[test]
    fn an_image_written_beside_writers_covers_what_it_says() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(true);
        let core = open(dir.path(), &config);
        write(&core, false, 0..10);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| write(&core, false, 10..130));
            while !writer.is_finished() {
                core.flush().unwrap();
                let copy = tempfile::tempdir().unwrap();
                let held = core.mutation_gate.maintenance();
                copy_store(dir.path(), copy.path());
                let expected = core.list_documents(None, 1_000).unwrap();
                drop(held);
                let other = open(copy.path(), &config);
                assert!(other.serves_from_checkpoint());
                let listed = other.list_documents(None, 1_000).unwrap();
                assert_eq!(json!(listed), json!(expected));
            }
        });
    }

    fn copy_store(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            // Windows refuses to read a lock file another handle holds.
            if entry.file_name() == crate::core::store_lock::LOCK_FILE {
                continue;
            }
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_store(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// An image never covers a frame with other state than documents, though the frame commits
    /// after the write was found due.
    #[test]
    fn a_commit_beside_the_write_of_an_image_is_not_skipped() {
        for served in [false, true] {
            for audited in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut config = config(true);
                config.security.audit_enabled = audited;
                write(&open(dir.path(), &config), true, 0..20);
                if !served {
                    std::fs::remove_file(dir.path().join("vectors_data.bin").join(DESCRIPTION))
                        .unwrap();
                }
                let core = open(dir.path(), &config);
                assert_eq!(core.serves_from_checkpoint(), served);
                let journal = core.arena.data_dir();
                let path =
                    journal.join(IMAGES[1 - core.journal_image.file.load(Ordering::Acquire)]);
                let _ = std::fs::remove_file(&path);
                if audited {
                    let intent = core.audit_intent(crate::core::audit::AuditOp::Delete, "x");
                    core.audit_pending.write().push_back(intent.unwrap());
                } else {
                    let vector = core.encode_text("raw");
                    core.memorize("raw".into(), vector).unwrap();
                }
                assert!(core.write_image_file(&journal, &path).unwrap().is_none());
                assert!(!path.exists());
            }
        }
    }

    /// A new segment after an image starts neither the next image nor the replay at the end of
    /// the last one.
    #[test]
    fn images_cover_frames_across_a_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(true);
        write(&open(dir.path(), &config), true, 0..20);
        let core = open(dir.path(), &config);
        for round in 1..4 {
            core.arena.rotate_at_next_write();
            write(&core, true, round * 20..round * 20 + 20);
            let copies = [(); 2].map(|()| {
                let copy = tempfile::tempdir().unwrap();
                copy_store(dir.path(), copy.path());
                core.flush().unwrap();
                copy
            });
            assert_eq!(
                core.journal_image.covered.load(Ordering::Acquire),
                core.arena.stats().used_bytes
            );
            for copy in copies {
                let other = open(copy.path(), &config);
                assert!(other.serves_from_checkpoint());
                assert_eq!(documents(&other), documents(&core));
                assert_eq!(vectors(&other), vectors(&core));
                assert_eq!(other.history_bounds().unwrap().oldest.offset, 0);
            }
        }
    }

    /// Facts stored with vectors by an earlier release, then superseded, bridged and forgotten
    /// by one that stores none, while the vectors are still in the journal only.
    #[test]
    fn facts_with_vectors_are_rewritten_as_without_an_image() {
        let (with, without) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let imaged = config(true);
        let mut replayed = imaged.clone();
        replayed.document_checkpoint.enabled = false;
        let stores = || [open(with.path(), &imaged), open(without.path(), &replayed)];
        for core in stores() {
            write(&core, true, 0..30);
        }
        let cores = stores();
        assert!(cores[0].omits_vectors());
        for core in &cores {
            let clock = Arc::new(ManualClock::new(2_000));
            let memory = Memory::new(core.clone()).with_clock(clock);
            let input = RememberInput {
                id: Some("newer".into()),
                text: "fact newer group1".into(),
                supersedes: Some(vec!["f20".into(), "f29".into()]),
                ..Default::default()
            };
            memory.remember(input).unwrap();
            // f23 supersedes f20 and f29 supersedes f26: the survivors are written again.
            let ids = vec!["f29".into(), "f23".into()];
            let options = ForgetOptions {
                purge: false,
                ..Default::default()
            };
            memory.forget(&ForgetScope::Ids { ids }, &options).unwrap();
        }
        assert!(cores[0].omits_vectors());
        assert_eq!(documents(&cores[0]), documents(&cores[1]));
        drop(cores);
        let cores = stores();
        assert!(cores[0].omits_vectors());
        assert_eq!(vectors(&cores[0]), vectors(&cores[1]));
        assert!(cores[0].vector_count() > 0);
        for core in &cores {
            core.compact().unwrap();
        }
        drop(cores);
        let cores = stores();
        assert_eq!(vectors(&cores[0]), vectors(&cores[1]));
        assert_eq!(documents(&cores[0]), documents(&cores[1]));
    }

    /// A flush never ends the history of a compacted store of facts either, though only its
    /// checkpoint shows that it holds any. The next open folds what no close did.
    #[test]
    fn a_flush_keeps_the_history_of_a_compacted_fact_store() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(true);
        let core = open(dir.path(), &config);
        write(&core, false, 0..20);
        core.compact().unwrap();
        drop(core);
        let core = open(dir.path(), &config);
        let start = core.journal_position();
        let scope = ForgetScope::Ids {
            ids: (0..20).map(|i| format!("f{i}")).collect(),
        };
        let options = ForgetOptions {
            purge: false,
            ..Default::default()
        };
        Memory::new(core.clone()).forget(&scope, &options).unwrap();
        let document = json!({ "id": "note", "text": "a note" });
        let options = documents::IngestOptions {
            encode: documents::EncodeMode::Lexical,
            ..Default::default()
        };
        let input = serde_json::from_value(document).unwrap();
        core.memorize_document_with(input, &options).unwrap();
        core.flush().unwrap();
        assert_eq!(core.history_bounds().unwrap().oldest, start);
        let expected = documents(&core);
        let copy = tempfile::tempdir().unwrap();
        copy_store(dir.path(), copy.path());
        let other = open(copy.path(), &config);
        assert_eq!(other.arena.stats().used_bytes, 0, "folded at open");
        assert_eq!(documents(&other), expected);
    }

    /// The image holds text a purge must erase: every way of purging removes and overwrites it.
    #[cfg(unix)]
    #[test]
    fn a_purge_overwrites_the_image() {
        use std::os::unix::fs::FileExt;
        for (deferred, flushed) in [(false, false), (true, false), (false, true), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let config = config(true);
            write(&open(dir.path(), &config), true, 0..20);
            let core = open(dir.path(), &config);
            assert!(core.serves_from_checkpoint());
            let journal = core.arena.data_dir();
            let held = std::fs::File::open(image_of(&journal)).unwrap();
            let holds = |file: &std::fs::File| {
                let mut bytes = vec![0; file.metadata().unwrap().len() as usize];
                file.read_exact_at(&mut bytes, 0).unwrap();
                bytes.windows(8).any(|window| window == b"number12")
            };
            assert!(holds(&held));
            // A second image, beside the mapped one.
            let second = flushed.then(|| {
                write(&core, true, 20..40);
                core.flush().unwrap();
                let file = 1 - core.journal_image.file.load(Ordering::Acquire);
                std::fs::File::open(journal.join(IMAGES[file])).unwrap()
            });
            assert!(second.iter().all(&holds));
            let options = ForgetOptions {
                purge: true,
                ..Default::default()
            };
            let ids = vec!["f12".to_owned()];
            let scope = ForgetScope::Ids { ids };
            Memory::new(core.clone()).forget(&scope, &options).unwrap();
            if deferred {
                drop(core);
                drop(open(dir.path(), &config));
            } else {
                core.compact_scrubbing().unwrap();
                drop(core);
            }
            assert!(!holds(&held), "deferred {deferred}");
            assert!(!second.iter().any(&holds), "deferred {deferred}");
            let mut stack = vec![dir.path().to_path_buf()];
            while let Some(path) = stack.pop() {
                if path.is_dir() {
                    stack.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
                } else {
                    let file = std::fs::File::open(&path).unwrap();
                    assert!(!holds(&file), "{} {deferred}", path.display());
                }
            }
        }
    }
}
