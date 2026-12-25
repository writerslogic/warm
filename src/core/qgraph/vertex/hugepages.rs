// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use super::*;

/// On unless `WARM_QGRAPH_HUGEPAGES` is set to 0: the large arrays of an index built in this
/// process or opened onto the heap (code rows, neighbour lists, scales, norm terms, residual
/// rows, neighbour blocks) are advised into transparent huge pages before they are first
/// touched, so the random row fetches of a search share one TLB entry per 2 MiB instead of
/// needing one per 4 KiB (on x86 a page walk per fetch once the index outgrows the TLB's
/// reach). Linux only; a no-op elsewhere, and where transparent huge pages are disabled.
/// Read once.
pub(super) fn huge_pages() -> bool {
    static HUGE: OnceLock<bool> = OnceLock::new();
    *HUGE.get_or_init(|| env_knob::<u8>("WARM_QGRAPH_HUGEPAGES").unwrap_or(1) != 0)
}

/// Huge-page advice given by this process (see [`huge_page_status`]).
pub(super) static HUGE_ADVISED_BYTES: AtomicU64 = AtomicU64::new(0);
pub(super) static HUGE_ADVICE_FAILED: AtomicU64 = AtomicU64::new(0);
/// Test hook: treat every `madvise` as failed, the result under THP `never`, a seccomp filter
/// or a sandbox that rejects the call.
#[cfg(test)]
pub(super) static FAIL_HUGE_ADVICE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// What the huge-page advice of this process achieved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct HugePageStatus {
    /// The advice is on (`WARM_QGRAPH_HUGEPAGES` unset or non-zero).
    pub enabled: bool,
    /// Bytes for which `madvise(MADV_HUGEPAGE)` or, for a preloaded mapping, `MADV_COLLAPSE`
    /// succeeded.
    pub advised_bytes: u64,
    /// `madvise` calls that failed (each falls back to base pages; nothing else changes).
    pub failed_calls: u64,
    /// `AnonHugePages` of the whole process from `/proc/self/smaps_rollup`, whoever asked for
    /// them (the allocator may hold huge pages of its own). `None` where the file is
    /// unreadable (outside Linux, or a sandbox without it). [`VGraph::code_rows_huge_bytes`]
    /// gives the figure for one index's code rows.
    pub anon_huge_bytes: Option<u64>,
}

/// The huge-page advice given so far and the huge pages the process holds.
pub fn huge_page_status() -> HugePageStatus {
    let anon_huge_bytes = std::fs::read_to_string("/proc/self/smaps_rollup")
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|l| l.starts_with("AnonHugePages:"))?;
            let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
            Some(kib * 1024)
        });
    HugePageStatus {
        enabled: huge_pages(),
        advised_bytes: HUGE_ADVISED_BYTES.load(Ordering::Relaxed),
        failed_calls: HUGE_ADVICE_FAILED.load(Ordering::Relaxed),
        anon_huge_bytes,
    }
}

/// `AnonHugePages` of the mappings of `/proc/self/smaps` that overlap `[ptr, ptr + len)`;
/// `None` where the file is unreadable. A mapping may hold other allocations too, so this
/// bounds the huge pages behind the range from above.
pub(super) fn huge_bytes_behind(ptr: *const u8, len: usize) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/smaps").ok()?;
    let (lo, hi) = (ptr as u64, ptr as u64 + len as u64);
    let mut total = 0u64;
    let mut inside = false;
    for line in text.lines() {
        let head = line.split_whitespace().next().unwrap_or("");
        if let Some((a, b)) = head.split_once('-') {
            if let (Ok(a), Ok(b)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) {
                inside = a < hi && lo < b;
                continue;
            }
        }
        if inside {
            if let Some(rest) = line.strip_prefix("AnonHugePages:") {
                let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
                total += kib * 1024;
            }
        }
    }
    Some(total)
}

/// Asks the kernel to back the 2 MiB-aligned interior of `[ptr, ptr + len)` with transparent
/// huge pages (Linux `MADV_HUGEPAGE`). Must run before the pages are first touched, so the
/// page-fault path allocates them huge where THP is `always` or `madvise`; afterwards only
/// `khugepaged` could collapse them, slowly. A no-op outside Linux. A failure (THP `never`,
/// a kernel without THP, a filtered syscall) is counted and otherwise ignored: the advice
/// changes paging policy only, never the mapping or its contents.
pub(super) fn advise_huge_pages(ptr: *const u8, len: usize) {
    #[cfg(target_os = "linux")]
    {
        const HUGE: usize = 2 << 20;
        const MADV_HUGEPAGE: i32 = 14;
        extern "C" {
            fn madvise(addr: *mut std::ffi::c_void, len: usize, advice: i32) -> i32;
        }
        let start = (ptr as usize).next_multiple_of(HUGE);
        let end = (ptr as usize + len) & !(HUGE - 1);
        if start < end {
            #[cfg(test)]
            if FAIL_HUGE_ADVICE.load(Ordering::Relaxed) {
                HUGE_ADVICE_FAILED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // SAFETY: `[start, end)` lies inside the live allocation `[ptr, ptr + len)` and
            // `madvise` with `MADV_HUGEPAGE` reads or writes nothing in it.
            let rc = unsafe { madvise(start as *mut std::ffi::c_void, end - start, MADV_HUGEPAGE) };
            if rc == 0 {
                HUGE_ADVISED_BYTES.fetch_add((end - start) as u64, Ordering::Relaxed);
            } else {
                HUGE_ADVICE_FAILED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (ptr, len);
}

/// True when huge-page advice is on and `bytes` is at most a quarter of the memory the kernel
/// reports available (`MemAvailable`), so an owned copy of an index file cannot crowd out the
/// rest of the machine. Always false off Linux, where the advice does nothing.
pub(super) fn heap_copy_fits(bytes: u64) -> bool {
    #[cfg(target_os = "linux")]
    {
        if !huge_pages() {
            return false;
        }
        let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
            return false;
        };
        let kib = text
            .lines()
            .find_map(|l| l.strip_prefix("MemAvailable:"))
            .and_then(|r| r.split_whitespace().next()?.parse::<u64>().ok());
        kib.is_some_and(|k| bytes <= k.saturating_mul(1024) / 4)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = bytes;
        false
    }
}

/// [`advise_huge_pages`] over the capacity of a freshly allocated, still untouched vector when
/// [`huge_pages`] is on.
pub(super) fn huge_capacity<T>(ptr: *const T, capacity: usize) {
    if huge_pages() {
        advise_huge_pages(ptr.cast::<u8>(), capacity * std::mem::size_of::<T>());
    }
}
/// A read-only shared mapping of a whole file that starts on a huge-page boundary, so that the
/// kernel can back it with huge pages every process mapping the file shares.
#[cfg(target_os = "linux")]
pub(super) struct SharedMap {
    ptr: std::ptr::NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping is read-only and owned by this value until it is dropped.
#[cfg(target_os = "linux")]
unsafe impl Send for SharedMap {}
// SAFETY: as for `Send`.
#[cfg(target_os = "linux")]
unsafe impl Sync for SharedMap {}

#[cfg(target_os = "linux")]
impl SharedMap {
    const HUGE: usize = 2 << 20;
    /// Maps the first `len` bytes of `file`, which must hold that many.
    ///
    /// # Safety
    /// The file is neither written nor truncated while the mapping lives.
    pub(super) unsafe fn new(file: &std::fs::File, len: usize) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let room = len
            .checked_add(Self::HUGE)
            .filter(|_| len > 0)
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        // SAFETY: a fresh anonymous reservation; nothing else refers to its addresses.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                room,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        let skip = (base as usize).next_multiple_of(Self::HUGE) - base as usize;
        // SAFETY: `skip < HUGE`, so `len` bytes from there lie inside the reservation it replaces.
        let at = unsafe {
            let at = base.cast::<u8>().add(skip).cast::<libc::c_void>();
            libc::mmap(
                at,
                len,
                libc::PROT_READ,
                libc::MAP_SHARED | libc::MAP_FIXED,
                file.as_raw_fd(),
                0,
            )
        };
        if at == libc::MAP_FAILED {
            let error = std::io::Error::last_os_error();
            // SAFETY: the reservation made above.
            unsafe { libc::munmap(base, room) };
            return Err(error);
        }
        // SAFETY: the parts of the reservation on either side of the mapping, whose end the
        // kernel rounded up to a page (`sysconf` cannot fail for the page size).
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let end = skip + len.next_multiple_of(page);
            if skip > 0 {
                libc::munmap(base, skip);
            }
            if end < room {
                libc::munmap(base.cast::<u8>().add(end).cast(), room - end);
            }
        }
        let ptr = std::ptr::NonNull::new(at.cast()).expect("a mapping is never at null");
        Ok(Self { ptr, len })
    }

    /// Reads the file into huge pages now (`MADV_COLLAPSE`, Linux 6.1), which every process that
    /// opens it this way then shares: one page-table entry per 2 MiB, not 512 in each process.
    /// It works for files in memory (tmpfs, memfd) whatever the system's huge-page setting, and
    /// for others where the kernel has huge pages for read-only files. Best effort: a part the
    /// kernel declines keeps its base pages.
    pub(super) fn collapse(&self) {
        const MADV_COLLAPSE: libc::c_int = 25;
        if !huge_pages() {
            return;
        }
        for at in (0..self.len / Self::HUGE).map(|i| i * Self::HUGE) {
            // SAFETY: a range inside the mapping, whose bytes the advice leaves as they are.
            let done = unsafe {
                libc::madvise(self.ptr.as_ptr().add(at).cast(), Self::HUGE, MADV_COLLAPSE) == 0
            };
            if done {
                HUGE_ADVISED_BYTES.fetch_add(Self::HUGE as u64, Ordering::Relaxed);
                continue;
            }
            HUGE_ADVICE_FAILED.fetch_add(1, Ordering::Relaxed);
            // The kernel or the file system has none to give; other errors pass.
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
                return;
            }
        }
    }

    /// Drops this process's page-table entries; a later read maps the pages again.
    pub(super) fn release(&self) -> std::io::Result<()> {
        // SAFETY: the mapping made by `new`; its bytes are the file's, so they read the same.
        match unsafe { libc::madvise(self.ptr.as_ptr().cast(), self.len, libc::MADV_DONTNEED) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: `len` readable bytes that live as long as `self` and are never written.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

#[cfg(target_os = "linux")]
impl Drop for SharedMap {
    fn drop(&mut self) {
        // SAFETY: the mapping made by `new`, which nothing can refer to any longer.
        unsafe { libc::munmap(self.ptr.as_ptr().cast(), self.len) };
    }
}
