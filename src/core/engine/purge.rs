// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! The durable record of purges whose deleted text has not been scrubbed yet.
//!
//! A purge is: [`WarmCore::mark_purge_pending`] (durable), the deletes, then a scrubbing
//! compaction. The marker is a ledger, not a flag: each purge owns a ticket, and a scrubbing
//! compaction removes only the tickets whose deletes had committed before it took its snapshot.
//! One purge finishing therefore never erases the evidence of another that is still in flight.
//! An open that finds any ticket completes the purge before handing the store out, or, when
//! it cannot (a full disk), opens with the purge still pending and says so.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::core::sync::Mutex;

/// Name of the ledger file in the store directory. It exists exactly while a purge is pending.
pub(super) const PURGE_PENDING: &str = "purge.pending";

/// Committed tickets that make a deferred purge scrub at once instead of waiting for the next
/// compaction or open.
pub(super) const DEFERRED_BATCH: usize = 64;

const HEADER: &str = "purge pending\n";

struct Entries {
    next: u64,
    /// Ticket to whether its deletes have all committed.
    entries: BTreeMap<u64, bool>,
    /// Why the last attempt to finish pending purges failed.
    last_error: Option<String>,
    /// The file's length when this process wrote all of it and it ends a line, so a ticket can
    /// be appended. Otherwise the next ticket rewrites the file: a line torn by a crash would
    /// run into an appended one.
    appendable: Option<u64>,
}

pub(super) struct PurgeLedger {
    path: PathBuf,
    state: Mutex<Entries>,
}

impl PurgeLedger {
    /// Reads the ledger of a store directory. Whatever it holds belonged to a process that is
    /// gone, so every ticket counts as committed; a file without a readable ticket (the
    /// pre-ticket marker) is one ticket.
    pub(super) fn open(dir: &Path) -> Result<Self> {
        let path = dir.join(PURGE_PENDING);
        let mut entries = BTreeMap::new();
        let mut next = 0;
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for id in text
                    .lines()
                    .filter_map(|line| line.strip_prefix("ticket ")?.trim().parse::<u64>().ok())
                {
                    entries.insert(id, true);
                    next = next.max(id + 1);
                }
                if entries.is_empty() {
                    entries.insert(next, true);
                    next += 1;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        }
        Ok(Self {
            path,
            state: Mutex::new(Entries {
                next,
                entries,
                last_error: None,
                appendable: None,
            }),
        })
    }

    fn persist(&self, state: &mut Entries) -> Result<()> {
        state.appendable = None;
        let entries = &state.entries;
        if entries.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            return crate::core::durable_file::sync_directory(
                self.path.parent().unwrap_or_else(|| Path::new(".")),
            );
        }
        let mut text = String::from(HEADER);
        for id in entries.keys() {
            text.push_str(&format!("ticket {id}\n"));
        }
        crate::core::durable_file::atomic_write(&self.path, text.as_bytes())?;
        state.appendable = Some(text.len() as u64);
        Ok(())
    }

    /// Makes ticket `id` durable after the ones on file, in one sync instead of the two of a
    /// replaced file. False if the file has to be rewritten.
    fn append(&self, state: &mut Entries, id: u64) -> Result<bool> {
        let Some(length) = state.appendable.take() else {
            return Ok(false);
        };
        let file = std::fs::OpenOptions::new().append(true).open(&self.path);
        let Ok(mut file) = file else {
            return Ok(false);
        };
        if file.metadata()?.len() != length {
            return Ok(false);
        }
        let line = format!("ticket {id}\n");
        crate::core::durable_file::append_synced(&mut file, &self.path, length, line.as_bytes())?;
        state.appendable = Some(length + line.len() as u64);
        Ok(true)
    }

    /// Adds a ticket and makes it durable before returning.
    pub(super) fn mark(&self) -> Result<u64> {
        let mut state = self.state.lock();
        let id = state.next;
        state.entries.insert(id, false);
        let durable = match self.append(&mut state, id) {
            Ok(false) => self.persist(&mut state),
            appended => appended.map(drop),
        };
        if let Err(error) = durable {
            state.entries.remove(&id);
            return Err(error);
        }
        state.next += 1;
        Ok(id)
    }

    /// Records that every delete of the ticket has committed.
    pub(super) fn commit(&self, id: u64) {
        if let Some(committed) = self.state.lock().entries.get_mut(&id) {
            *committed = true;
        }
    }

    pub(super) fn contains(&self, id: u64) -> bool {
        self.state.lock().entries.contains_key(&id)
    }

    /// Tickets whose deletes have committed: a compaction that snapshots after this call
    /// covers all of them.
    pub(super) fn committed(&self) -> Vec<u64> {
        let state = self.state.lock();
        state
            .entries
            .iter()
            .filter_map(|(id, committed)| committed.then_some(*id))
            .collect()
    }

    /// Removes the tickets a finished scrubbing compaction covered.
    pub(super) fn clear(&self, covered: &[u64]) -> Result<()> {
        let mut state = self.state.lock();
        let before = state.entries.clone();
        for id in covered {
            state.entries.remove(id);
        }
        if before.len() != state.entries.len() {
            if let Err(error) = self.persist(&mut state) {
                state.entries = before;
                return Err(error);
            }
        }
        state.last_error = None;
        Ok(())
    }

    pub(super) fn record_failure(&self, error: &anyhow::Error) {
        self.state.lock().last_error = Some(format!("{error:#}"));
    }

    pub(super) fn status(&self) -> PurgeStatus {
        let state = self.state.lock();
        PurgeStatus {
            pending: state.entries.len(),
            committed: state.entries.values().filter(|c| **c).count(),
            last_error: state.last_error.clone(),
        }
    }
}

/// How many purges are waiting for a scrubbing compaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PurgeStatus {
    /// Purges not yet scrubbed: the deleted text of each may still be in the journal.
    pub pending: usize,
    /// Of those, the purges whose deletes have all committed (the next scrubbing compaction
    /// covers them).
    pub committed: usize,
    /// Why the last attempt to finish them failed, if it did.
    pub last_error: Option<String>,
}

/// One purge in progress: created before its deletes, ended by
/// [`WarmCore::finish_purge`](super::WarmCore::finish_purge) or
/// [`WarmCore::defer_purge`](super::WarmCore::defer_purge). A ticket dropped otherwise (an
/// error between the mark and the end) counts as committed, which is safe because a scrub of
/// text that was never deleted removes nothing.
pub struct PurgeTicket {
    id: u64,
    ledger: Arc<PurgeLedger>,
}

impl PurgeTicket {
    pub(super) fn new(id: u64, ledger: Arc<PurgeLedger>) -> Self {
        Self { id, ledger }
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn ledger(&self) -> &PurgeLedger {
        &self.ledger
    }
}

impl Drop for PurgeTicket {
    fn drop(&mut self) {
        self.ledger.commit(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every ticket whose mark returned is found by the next open, wherever the crash cuts the
    /// line being appended, and a ticket marked after such a crash is never merged with it.
    #[test]
    fn appended_tickets_survive_a_crash_at_every_byte() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(PURGE_PENDING);
        let ledger = PurgeLedger::open(dir.path())?;
        let mut lengths = Vec::new();
        for id in 0..12 {
            assert_eq!(ledger.mark()?, id);
            lengths.push(std::fs::metadata(&path)?.len());
        }
        let bytes = std::fs::read(&path)?;
        for cut in lengths[0]..=bytes.len() as u64 {
            std::fs::write(&path, &bytes[..cut as usize])?;
            let marked = lengths.iter().filter(|&&length| length <= cut).count() as u64;
            let reopened = PurgeLedger::open(dir.path())?;
            assert!((0..marked).all(|id| reopened.contains(id)), "cut at {cut}");
            let added = reopened.mark()?;
            let last = reopened.mark()?;
            let again = PurgeLedger::open(dir.path())?;
            for id in (0..marked).chain([added, last]) {
                assert!(again.contains(id), "ticket {id} after a cut at {cut}");
            }
        }
        // A cleared ledger leaves no file, and the next ticket starts a new one.
        let ledger = PurgeLedger::open(dir.path())?;
        ledger.clear(&ledger.committed())?;
        assert!(!path.exists());
        let id = ledger.mark()?;
        assert!(PurgeLedger::open(dir.path())?.contains(id));
        // A ledger changed behind this process is rewritten, not appended to.
        std::fs::write(&path, "purge pending\nticket")?;
        let next = ledger.mark()?;
        let again = PurgeLedger::open(dir.path())?;
        assert!(again.contains(id) && again.contains(next));
        Ok(())
    }
}
