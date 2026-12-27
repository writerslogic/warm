// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use anyhow::{bail, Result};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(any(not(target_arch = "wasm32"), feature = "experimental"))]
pub(crate) fn try_lock_exclusive(file: &File) -> Result<(), std::fs::TryLockError> {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        // Rust's File locks exclude Android through 1.96: rust-lang/rust#148325.
        // SAFETY: the borrowed file keeps its descriptor valid throughout flock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            Ok(())
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                Err(std::fs::TryLockError::WouldBlock)
            } else {
                Err(std::fs::TryLockError::Error(error))
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    file.try_lock()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn unlock(file: &File) -> std::io::Result<()> {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the borrowed file keeps its descriptor valid throughout flock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "android"))]
    file.unlock()
}

pub(crate) fn open_regular(path: &Path, write: bool) -> std::io::Result<std::fs::File> {
    open_regular_mode(path, !write, write, false)
}

pub(crate) fn open_regular_read_write(path: &Path) -> std::io::Result<std::fs::File> {
    open_regular_mode(path, true, true, false)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_regular_read_write_create(path: &Path) -> std::io::Result<std::fs::File> {
    open_regular_mode(path, true, true, true)
}

fn open_regular_mode(
    path: &Path,
    read: bool,
    write: bool,
    create: bool,
) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options
        .read(read)
        .write(write)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    let regular = metadata.is_file() && !metadata.file_type().is_symlink();
    #[cfg(windows)]
    let regular = {
        use std::os::windows::fs::MetadataExt;
        regular && metadata.file_attributes() & 0x400 == 0
    };
    if !regular {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "expected a regular file without a link",
        ));
    }
    Ok(file)
}

#[cfg(unix)]
pub(crate) fn positioned_read(file: &File, buf: &mut [u8], at: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, at)
}

#[cfg(unix)]
pub(crate) fn positioned_write(file: &File, buf: &[u8], at: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, at)
}

#[cfg(windows)]
pub(crate) fn positioned_write(file: &File, buf: &[u8], at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let n = file.seek_write(&buf[done..], at + done as u64)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        done += n;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn positioned_read(file: &File, buf: &mut [u8], at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let n = file.seek_read(&mut buf[done..], at + done as u64)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn positioned_read(_: &File, _: &mut [u8], _: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn positioned_write(_: &File, _: &[u8], _: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn copy_file_synced(source: &Path, destination: &Path) -> Result<u64> {
    crate::core::failpoint::hit("copy")?;
    let bytes = std::fs::copy(source, destination)?;
    #[cfg(windows)]
    {
        let permissions = std::fs::metadata(destination)?.permissions();
        let read_only = permissions.readonly();
        if read_only {
            let mut writable = permissions.clone();
            writable.set_readonly(false);
            std::fs::set_permissions(destination, writable)?;
        }
        // Restore attributes even when opening the writable flush handle failed.
        let file = std::fs::OpenOptions::new().write(true).open(destination);
        if read_only {
            std::fs::set_permissions(destination, permissions)?;
        }
        file?.sync_all()?;
    }
    #[cfg(unix)]
    File::open(destination)?.sync_all()?;
    Ok(bytes)
}

/// Makes the entries of directory `path` (a rename or create inside it) durable.
pub fn sync_directory(path: &Path) -> Result<()> {
    crate::core::failpoint::hit("dir-sync")?;
    #[cfg(unix)]
    std::fs::File::open(path)?.sync_all()?;
    #[cfg(windows)]
    sync_directory_windows(path)?;
    #[cfg(not(any(unix, windows)))]
    let _ = path;
    Ok(())
}

/// Flushes a directory through a handle opened with `FILE_FLAG_BACKUP_SEMANTICS` (the only way
/// `CreateFileW` opens a directory) and `GENERIC_WRITE` (which `FlushFileBuffers` requires).
/// Microsoft documents neither what this flushes for a directory nor that it persists directory
/// entries; NTFS journals metadata, which orders a rename after the data it names, and this call
/// asks the filesystem to write what it holds for the directory. A filesystem that refuses to
/// flush a directory handle (access denied, not supported) is the platform's own limit: it is
/// logged and the call succeeds, as every other platform call here does for a filesystem
/// without the feature. Any other error propagates.
#[cfg(windows)]
fn sync_directory_windows(path: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER.
    const REFUSED: [i32; 3] = [1, 50, 87];
    let result = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .and_then(|directory| directory.sync_all());
    match result {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || error
                    .raw_os_error()
                    .is_some_and(|code| REFUSED.contains(&code)) =>
        {
            tracing::debug!(%error, path = %path.display(), "the filesystem refused a directory flush");
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Completes the durability of a range of a `MAP_SHARED` mapping of `file` whose `msync`
/// (memmap2 `flush_range`/`flush`) has just returned.
///
/// - macOS: `msync(MS_SYNC)` and `fsync` hand the pages to the drive, whose write cache can
///   still lose them on power failure. `fcntl(F_FULLFSYNC)` also flushes that cache. A
///   filesystem that refuses it (some network and FAT volumes) gets `fsync`, as SQLite does,
///   which is the strongest request such a volume accepts.
/// - Linux: `msync(MS_SYNC)` on a shared file mapping runs `vfs_fsync_range` with `datasync`,
///   the same durability point as `fdatasync` of that range (data written, drive cache flushed
///   on filesystems with write barriers). The arena makes the file length durable when a
///   segment is created or grown, so a data sync suffices; nothing further is done.
/// - Windows: memmap2's flush is `FlushViewOfFile` followed by `FlushFileBuffers`; nothing
///   further is done.
///
/// Not needed after `File::sync_all` or `File::sync_data`: on Apple targets std implements both
/// as `fcntl(F_FULLFSYNC)` (an error, not a fallback, where the volume refuses it), so a second
/// call would repeat the same full drive flush.
pub(crate) fn sync_mapped_file(file: &std::fs::File) -> std::io::Result<()> {
    crate::core::failpoint::hit("file-sync")?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        use std::os::raw::c_int;
        extern "C" {
            fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
            fn fsync(fd: c_int) -> c_int;
        }
        // <sys/fcntl.h>: "fsync + ask the drive to flush to the media".
        const F_FULLFSYNC: c_int = 51;
        let fd = file.as_raw_fd();
        loop {
            // SAFETY: `fd` is open for the lifetime of `file`; F_FULLFSYNC takes no argument.
            if unsafe { fcntl(fd, F_FULLFSYNC) } == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                tracing::debug!(%error, "F_FULLFSYNC refused; falling back to fsync");
                break;
            }
        }
        loop {
            // SAFETY: as above.
            if unsafe { fsync(fd) } == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = file;
        Ok(())
    }
}

/// Whether opening an entry failed because it is gone: not found, or on Windows access denied,
/// which is how a delete-pending file answers.
fn already_removed(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|cause| match cause.kind() {
            NotFound => true,
            PermissionDenied => cfg!(windows),
            _ => false,
        })
}

/// Overwrites a file with zeros, syncs it, then unlinks it, so the bytes are not left in the
/// freed blocks of a filesystem that does not zero them. Copy-on-write and wear-levelled
/// media can still keep prior copies, which no file API controls.
pub(crate) fn scrub_remove_file(path: &Path) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    // Whether the entry is known to be a regular file, which a refused open of it can only mean
    // is already deleted. A directory refuses the open too (access denied on Windows) and is an
    // error.
    let (regular, opened) = match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            // Never write through a link; the target is not ours to overwrite.
            return Ok(std::fs::remove_file(path)?);
        }
        Ok(meta) => (
            meta.is_file(),
            open_regular(path, true).map_err(anyhow::Error::from),
        ),
        Err(error) => (true, Err(error.into())),
    };
    let mut file = match opened {
        Ok(file) => file,
        // Already removed (a race), or on Windows deleted while a reader still holds a handle:
        // the entry stays listed and every open of it is refused. Its content was zeroed
        // before the unlink that left it pending, so there is nothing left to scrub.
        Err(error) if regular && already_removed(&error) => {
            tracing::debug!(%error, path = %path.display(), "scrub skipped an entry that is already deleted");
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(
            file.metadata()?.nlink() == 1,
            "refusing to scrub a multiply linked file"
        );
    }
    crate::core::failpoint::hit("scrub-overwrite")?;
    let mut remaining = file.metadata()?.len();
    let zeros = vec![0u8; 1 << 20];
    file.seek(SeekFrom::Start(0))?;
    while remaining > 0 {
        let n = remaining.min(zeros.len() as u64) as usize;
        file.write_all(&zeros[..n])?;
        remaining -= n as u64;
    }
    file.sync_all()?;
    drop(file);
    crate::core::failpoint::hit("scrub-unlink")?;
    std::fs::remove_file(path)?;
    Ok(())
}

/// [`scrub_remove_file`] for every file under `dir`, then removes the directory tree.
pub(crate) fn scrub_remove_dir(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            scrub_remove_dir(&entry.path())?;
        } else {
            scrub_remove_file(&entry.path())?;
        }
    }
    if let Err(error) = std::fs::remove_dir(dir) {
        // Windows keeps a deleted file listed until the last handle to it closes, and a reader
        // holds one open. The content is already zeroed and unlinked; the empty directory is
        // removed by the next compaction's `scrub_unreferenced`.
        if !(cfg!(windows) && dir.exists()) {
            return Err(error.into());
        }
        tracing::warn!(%error, dir = %dir.display(), "directory removal deferred while a reader holds a handle");
    }
    sync_directory(dir.parent().unwrap_or_else(|| Path::new(".")))
}

/// Manifests that carry a `<name>.crc32` sidecar holding the CRC32 of their bytes, so a flip
/// inside a value that still parses is caught at open and by `warm-admin verify`. Both are
/// written once; `indices.json`, which every flush rewrites, is not on the list: a crash
/// between a rewrite's sidecar and its file would otherwise make an intact store refuse to
/// open, and the file is a cache that already binds itself with a checkpoint and per-file
/// checksums. Older stores may carry an `indices.json.crc32`; it is ignored.
pub(crate) const CHECKSUMMED_MANIFESTS: [&str; 2] = ["store.json", "format.json"];

fn sidecar(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    CHECKSUMMED_MANIFESTS
        .contains(&name)
        .then(|| path.with_file_name(format!("{name}.crc32")))
}

/// Appends `bytes` through `file`, an append handle on `path` whose length is `len`, and syncs
/// them. A failed write or sync cuts the file back to `len`, so the next append starts at a
/// record boundary rather than after a torn record that open-time recovery would truncate at,
/// dropping every later one. The cut goes through a plain write handle: an append-only handle
/// cannot set the length on Windows.
pub(crate) fn append_synced(file: &mut File, path: &Path, len: u64, bytes: &[u8]) -> Result<()> {
    let Err(error) = file.write_all(bytes).and_then(|()| file.sync_data()) else {
        return Ok(());
    };
    let cut = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_len(len).and_then(|()| file.sync_all()));
    Err(match cut {
        Ok(()) => error.into(),
        Err(cut) => anyhow::Error::from(error)
            .context(format!("the partial append could not be cut off: {cut}")),
    })
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if let Some(side) = sidecar(path) {
        // The sidecar lands first: a crash between the two writes leaves a sidecar that does
        // not match the old manifest, which reads as a mismatch rather than a silent accept.
        write_file(
            &side,
            format!("{:08x}\n", crc32fast::hash(bytes)).as_bytes(),
        )?;
    }
    write_file(path, bytes)?;
    sync_directory(parent)
}

/// Renames `temp` over `path`. Windows refuses to replace a file while another handle has it
/// open, and readers open the manifests for an instant at every refresh, so a refusal there is
/// retried for about half a second before it is reported.
fn replace(temp: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    #[cfg(windows)]
    let temp = {
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let mut temp = temp;
        for attempt in 0..10 {
            match temp.persist(path) {
                Ok(_) => return Ok(()),
                Err(refused)
                    if matches!(
                        refused.error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    temp = refused.file;
                    std::thread::sleep(std::time::Duration::from_millis(1 << attempt.min(7)));
                }
                Err(refused) => return Err(refused.into()),
            }
        }
        temp
    };
    temp.persist(path)?;
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    crate::core::failpoint::hit("atomic-create-temp")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    crate::core::failpoint::hit("atomic-write")?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    crate::core::failpoint::hit("atomic-rename")?;
    replace(temp, path)?;
    crate::core::failpoint::hit("atomic-renamed")?;
    Ok(())
}

pub(crate) fn create_identity_parent(path: &Path) -> Result<()> {
    let mut missing = Vec::new();
    for dir in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        if dir.try_exists()? {
            break;
        }
        missing.push(dir);
    }
    std::fs::create_dir_all(path)?;
    for dir in missing.into_iter().rev() {
        sync_directory(
            dir.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
        )?;
    }
    Ok(())
}

#[cfg(feature = "security")]
pub(crate) fn atomic_create(path: &Path, bytes: &[u8]) -> Result<bool> {
    atomic_create_checked(path, bytes, identity_crash_point)
}

pub(crate) fn atomic_create_regular(path: &Path, bytes: &[u8]) -> Result<bool> {
    atomic_create_checked(path, bytes, |_| {})
}

fn atomic_create_checked(path: &Path, bytes: &[u8], checkpoint: impl Fn(&str)) -> Result<bool> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    crate::core::failpoint::hit("atomic-create-temp")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    crate::core::failpoint::hit("atomic-write")?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    crate::core::failpoint::hit("atomic-rename")?;
    checkpoint("synced");
    let created = match temp.persist_noclobber(path) {
        Ok(_) => true,
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error.into()),
    };
    checkpoint("published");
    sync_directory(parent)?;
    checkpoint("durable");
    Ok(created)
}

#[cfg(feature = "security")]
fn identity_crash_point(phase: &str) {
    #[cfg(test)]
    if crate::compatibility::var("WARM_IDENTITY_CRASH_AT")
        .ok()
        .as_deref()
        == Some(phase)
    {
        std::process::exit(84);
    }
    let _ = phase;
}

/// Reads a checksummed manifest. A sidecar that does not match the bytes is an error; a
/// manifest without a sidecar (written before sidecars existed) is returned unverified.
pub(crate) fn read_manifest(path: &Path) -> Result<(Vec<u8>, bool)> {
    let bytes = std::fs::read(path)?;
    let Some(side) = sidecar(path) else {
        return Ok((bytes, false));
    };
    if !side.exists() {
        return Ok((bytes, false));
    }
    let recorded = std::fs::read_to_string(&side)?;
    let recorded = u32::from_str_radix(recorded.trim(), 16)
        .map_err(|e| anyhow::anyhow!("invalid checksum sidecar {}: {e}", side.display()))?;
    let actual = crc32fast::hash(&bytes);
    if recorded != actual {
        bail!(
            "manifest {} fails its checksum (recorded {recorded:08x}, actual {actual:08x}): the store is corrupt",
            path.display()
        );
    }
    Ok((bytes, true))
}

/// Verifies every checksummed manifest present under `store` (and `format.json` under its
/// arena directory); returns the names verified.
pub(crate) fn verify_manifests(store: &Path, arena: &Path) -> Result<Vec<String>> {
    let mut verified = Vec::new();
    for (dir, name) in [(store, "store.json"), (arena, "format.json")] {
        let path = dir.join(name);
        if path.exists() && read_manifest(&path)?.1 {
            verified.push(name.to_string());
        }
    }
    Ok(verified)
}

/// The directory holding the live journal of the arena at `base`. A writer may publish a new
/// generation and remove the old one between a reader's two looks, so a missing directory is an
/// error only while `CURRENT` still names it.
pub(crate) fn arena_generation(base: &Path) -> Result<PathBuf> {
    let pointer = base.join("CURRENT");
    if !pointer.exists() {
        return Ok(base.to_path_buf());
    }
    let mut name = std::fs::read_to_string(&pointer)?;
    loop {
        if !name.starts_with("gen-")
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("invalid arena generation pointer");
        }
        let path = base.join(&name);
        if path.symlink_metadata().is_ok_and(|found| found.is_dir()) {
            return Ok(path);
        }
        let live = std::fs::read_to_string(&pointer)?;
        if live == name {
            bail!("arena generation is missing or is a symbolic link");
        }
        name = live;
    }
}

/// Bytes per block of a streamed file: every [`BlockWriter`] write and [`Spool`] read moves
/// whole blocks of this size (the last one shorter), so streamed persistence is block-addressed
/// and a sealed block container can replace these two types without touching their callers.
pub(crate) const STREAM_BLOCK: usize = 64 * 1024;

/// A file written strictly forward in [`STREAM_BLOCK`]-byte blocks. This is the one place
/// streamed bytes reach a file: callers append with [`BlockWriter::write`] and end with either
/// [`BlockWriter::finish_synced`] (a durable, atomically published file) or
/// [`BlockWriter::finish_spool`] (a temporary run that is read back and then discarded).
pub(crate) struct BlockWriter {
    file: tempfile::NamedTempFile,
    block: Vec<u8>,
    len: u64,
}

impl BlockWriter {
    /// A new temporary file in `directory`; it disappears unless it is finished into a file.
    pub(crate) fn create_in(directory: &Path) -> Result<Self> {
        Ok(Self {
            file: tempfile::NamedTempFile::new_in(directory)?,
            block: Vec::with_capacity(STREAM_BLOCK),
            len: 0,
        })
    }

    /// Bytes written so far, buffered or not.
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    pub(crate) fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        self.len += bytes.len() as u64;
        while !bytes.is_empty() {
            let room = STREAM_BLOCK - self.block.len();
            let (now, later) = bytes.split_at(room.min(bytes.len()));
            self.block.extend_from_slice(now);
            bytes = later;
            if self.block.len() == STREAM_BLOCK {
                self.flush_block()?;
            }
        }
        Ok(())
    }

    fn flush_block(&mut self) -> Result<()> {
        if !self.block.is_empty() {
            self.file.as_file_mut().write_all(&self.block)?;
            self.block.clear();
        }
        Ok(())
    }

    /// Ends the file as a run to be read back with [`Spool::for_each_block`].
    pub(crate) fn finish_spool(mut self) -> Result<Spool> {
        self.flush_block()?;
        Ok(Spool {
            file: self.file,
            len: self.len,
        })
    }

    /// Syncs the file and publishes it at `path` (rename), then syncs the directory: after a
    /// crash `path` holds the whole file or what it held before.
    pub(crate) fn finish_synced(mut self, path: &Path) -> Result<u64> {
        self.flush_block()?;
        self.file.as_file().sync_all()?;
        let len = self.len;
        replace(self.file, path)?;
        sync_directory(path.parent().unwrap_or_else(|| Path::new(".")))?;
        Ok(len)
    }
}

/// A finished run of a [`BlockWriter`], readable once or more block by block.
pub(crate) struct Spool {
    file: tempfile::NamedTempFile,
    len: u64,
}

impl Spool {
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The temporary file, to map it read-only: it is private to this run.
    pub(crate) fn file(&self) -> &std::fs::File {
        self.file.as_file()
    }

    /// Calls `f` with each block in file order.
    pub(crate) fn for_each_block(&self, mut f: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut block = vec![0u8; STREAM_BLOCK];
        let mut at = 0u64;
        while at < self.len {
            let n = (self.len - at).min(STREAM_BLOCK as u64) as usize;
            positioned_read(self.file.as_file(), &mut block[..n], at)?;
            f(&block[..n])?;
            at += n as u64;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_holding_the_old_file_does_not_fail_its_replacement() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("CURRENT");
        atomic_write(&path, b"old")?;
        let held = std::fs::File::open(&path)?;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                drop(held);
            });
            atomic_write(&path, b"new")
        })?;
        assert_eq!(std::fs::read(&path)?, b"new");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_generation_lookup_follows_a_writer_that_replaces_it() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path();
        let publish = |n: usize| -> Result<()> {
            std::fs::create_dir(base.join(format!("gen-{n}")))?;
            // Not synced, so that a removal often lands between a reader's two looks.
            std::fs::write(base.join("next"), format!("gen-{n}"))?;
            Ok(std::fs::rename(base.join("next"), base.join("CURRENT"))?)
        };
        publish(0)?;
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| -> Result<()> {
                        while !done.load(std::sync::atomic::Ordering::Acquire) {
                            arena_generation(base)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            let wrote = (1..5_000).try_for_each(|n| -> Result<()> {
                publish(n)?;
                Ok(std::fs::remove_dir(base.join(format!("gen-{}", n - 1)))?)
            });
            done.store(true, std::sync::atomic::Ordering::Release);
            for reader in readers {
                reader.join().unwrap()?;
            }
            wrote
        })?;
        std::fs::remove_dir(base.join("gen-4999"))?;
        assert!(arena_generation(base).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn exclusive_locks_interoperate_with_native_flock() -> Result<()> {
        use std::os::fd::AsRawFd;
        let root = tempfile::tempdir()?;
        let path = root.path().join("lock");
        let first = open_regular_read_write_create(&path)?;
        let second = open_regular_read_write(&path)?;
        try_lock_exclusive(&first)?;
        // SAFETY: both files own live descriptors throughout each call.
        assert_eq!(
            unsafe { libc::flock(second.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(matches!(
            try_lock_exclusive(&second),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        unlock(&first)?;
        // SAFETY: second owns its descriptor for the duration of flock.
        assert_eq!(
            unsafe { libc::flock(second.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert!(matches!(
            try_lock_exclusive(&first),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        // SAFETY: second owns its descriptor for the duration of flock.
        assert_eq!(unsafe { libc::flock(second.as_raw_fd(), libc::LOCK_UN) }, 0);
        try_lock_exclusive(&first)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cloned_descriptor_keeps_lock_until_explicit_release() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("lock");
        let first = open_regular_read_write_create(&path)?;
        let second = open_regular_read_write(&path)?;
        try_lock_exclusive(&first)?;
        let inherited = first.try_clone()?;
        drop(first);
        assert!(matches!(
            try_lock_exclusive(&second),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        unlock(&inherited)?;
        try_lock_exclusive(&second)?;
        drop(second);
        try_lock_exclusive(&inherited)?;
        Ok(())
    }

    #[test]
    fn scrub_rejects_non_files_and_preserves_external_hardlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("directory");
        std::fs::create_dir(&directory)?;
        assert!(scrub_remove_file(&directory).is_err());
        #[cfg(unix)]
        {
            let external = root.path().join("external");
            let candidate = root.path().join("candidate");
            std::fs::write(&external, b"not owned by compaction")?;
            std::fs::hard_link(&external, &candidate)?;
            assert!(scrub_remove_file(&candidate).is_err());
            assert_eq!(std::fs::read(&external)?, b"not owned by compaction");
            std::fs::remove_file(&candidate)?;
            std::os::unix::fs::symlink(&external, &candidate)?;
            scrub_remove_file(&candidate)?;
            assert_eq!(std::fs::read(&external)?, b"not owned by compaction");
            assert!(!candidate.exists());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn fifo_open_is_nonblocking_and_rejected() -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir()?;
        let path = root.path().join("fifo");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: name is NUL-terminated and lives through the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(open_regular(&path, false).is_err());
        assert!(scrub_remove_file(&path).is_err());
        Ok(())
    }
}
