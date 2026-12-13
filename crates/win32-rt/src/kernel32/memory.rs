//! Virtual memory (VirtualAlloc & co.), heaps (HeapAlloc & co.), Local/Global.
//!
//! VirtualAlloc reservations are tracked with per-range state so that
//! VirtualQuery/VirtualFree behave like Windows (64K allocation granularity,
//! decommitted pages read as zero on recommit).

use crate::heap;
use crate::types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::sync::Mutex;

pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_REPLACE_PLACEHOLDER: u32 = 0x4000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
pub const MEM_FREE: u32 = 0x10000;
pub const MEM_PRIVATE: u32 = 0x20000;
pub const MEM_MAPPED: u32 = 0x40000;
pub const MEM_RESERVE_PLACEHOLDER: u32 = 0x40000;
pub const MEM_RESET: u32 = 0x80000;
pub const MEM_TOP_DOWN: u32 = 0x100000;
pub const MEM_WRITE_WATCH: u32 = 0x200000;
pub const MEM_RESET_UNDO: u32 = 0x1000000;
pub const MEM_LARGE_PAGES: u32 = 0x20000000;
pub const MEM_IMAGE: u32 = 0x1000000;
pub const MEM_PRESERVE_PLACEHOLDER: u32 = 0x2;
pub const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD: u32 = 0x100;
pub const WRITE_WATCH_FLAG_RESET: u32 = 0x01;
const LARGE_PAGE_SIZE: usize = 2 * 1024 * 1024;

const PAGE: usize = 0x1000;
#[cfg(target_arch = "x86_64")]
const HOST_PAGE: usize = 0x1000;
#[cfg(not(target_arch = "x86_64"))]
const HOST_PAGE: usize = 0x4000;
const GRANULARITY: usize = 0x10000;

/// Notified with `[start, end)` whenever guest memory is committed, protected or freed while
/// executable (before or after the change). The x86-64 interpreter caches decoded code and uses
/// this to revalidate run-time generated code (V8 rewrites its code pages between toggling them
/// RWX and RX), see `aw2_game::emu::note_code_region`.
static CODE_REGION_HOOK: std::sync::OnceLock<fn(usize, usize)> = std::sync::OnceLock::new();

pub fn set_code_region_hook(f: fn(usize, usize)) {
    let _ = CODE_REGION_HOOK.set(f);
}

#[inline]
fn is_exec(prot: u32) -> bool {
    prot & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0
}

fn note_code_region(start: usize, end: usize) {
    if let Some(f) = CODE_REGION_HOOK.get() {
        f(start, end);
    }
}

unsafe fn host_mprotect(addr: usize, len: usize, prot: i32) -> i32 {
    let start = addr & !(HOST_PAGE - 1);
    let end = (addr + len + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    if (prot & libc::PROT_WRITE) == 0 {
        HAS_IO_RESTRICTED_PAGES.store(true, std::sync::atomic::Ordering::Release);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let prot = if prot & libc::PROT_WRITE != 0 {
        prot & !libc::PROT_EXEC
    } else {
        prot
    };
    libc::mprotect(start as *mut c_void, end - start, prot)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemAddressRequirements {
    pub lowest_starting_address: usize,
    pub highest_ending_address: usize,
    pub alignment: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemExtendedParameter {
    pub ty_flags: u64,
    pub value: u64,
}

pub unsafe fn parse_extended_alignment(ext: *const c_void, count: u32) -> Result<usize, u32> {
    if count == 0 {
        return Ok(GRANULARITY);
    }
    if ext.is_null() || count > 6 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut align = GRANULARITY;
    let mut seen = 0u32;
    // Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, get_extended_params.
    // Neither the descriptor nor the pointed-to requirements need be aligned.
    for index in 0..count as usize {
        let p = ext.cast::<MemExtendedParameter>().add(index).read_unaligned();
        let ty = (p.ty_flags & 0xff) as u32;
        if !(1..=6).contains(&ty) || seen & (1 << ty) != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        seen |= 1 << ty;
        if ty == 1 {
            if p.value == 0 {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let req = (p.value as *const MemAddressRequirements).read_unaligned();
            if req.alignment != 0 {
                if !req.alignment.is_power_of_two() || req.alignment < GRANULARITY {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                align = req.alignment;
            }
        }
    }
    Ok(align)
}

#[inline]
fn is_writable_prot(prot: u32) -> bool {
    matches!(
        prot & 0xFF,
        PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
    )
}

#[inline]
pub(super) fn validate_page_prot(prot: u32) -> Result<(), u32> {
    const PAGE_NOCACHE: u32 = 0x200;
    const PAGE_WRITECOMBINE: u32 = 0x400;
    const PAGE_TARGETS_INVALID: u32 = 0x4000_0000;
    const VALID_MODIFIERS: u32 = PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | PAGE_TARGETS_INVALID;
    let base = prot & 0xFF;
    let mods = prot & !0xFF;
    // Per Microsoft Learn (Memory Protection Constants):
    // - Exactly one base protection bit in 0x01..=0x80 must be set.
    // - Only documented modifier bits are permitted.
    // - PAGE_GUARD, PAGE_NOCACHE, and PAGE_WRITECOMBINE cannot combine with PAGE_NOACCESS;
    //   PAGE_NOCACHE and PAGE_WRITECOMBINE are mutually exclusive.
    if base.count_ones() != 1 || (mods & !VALID_MODIFIERS) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if (mods & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE)) != 0 && base == PAGE_NOACCESS {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if (mods & PAGE_NOCACHE) != 0 && (mods & PAGE_WRITECOMBINE) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

pub fn win_prot_to_host(p: u32) -> i32 {
    if p & PAGE_GUARD != 0 {
        return libc::PROT_NONE;
    }
    match p & 0xff {
        PAGE_NOACCESS => libc::PROT_NONE,
        PAGE_READONLY => libc::PROT_READ,
        PAGE_READWRITE | PAGE_WRITECOPY => libc::PROT_READ | libc::PROT_WRITE,
        PAGE_EXECUTE => libc::PROT_EXEC | libc::PROT_READ,
        PAGE_EXECUTE_READ => libc::PROT_READ | libc::PROT_EXEC,
        PAGE_EXECUTE_WRITECOPY | PAGE_EXECUTE_READWRITE => libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
        _ => libc::PROT_READ | libc::PROT_WRITE,
    }
}

#[derive(Clone, Copy, Debug)]
struct Seg {
    end: usize,
    state: u32, // MEM_COMMIT / MEM_RESERVE
    prot: u32,
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, map_view,
// free_pages_preserve_placeholder, coalesce_placeholders. Copyright 1997,
// 2002, 2020 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
// PAGE_NOACCESS alone cannot distinguish a placeholder from an ordinary
// reservation. Keep provenance in the same locked record as the extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placeholder {
    Ordinary,
    Free,
    Replaced,
}

#[derive(Clone, Copy, Debug)]
struct Alloc {
    size: usize,
    prot: u32,
    kind: u32, // MEM_PRIVATE / MEM_IMAGE / MEM_MAPPED
    write_watch: bool,
    placeholder: Placeholder,
}

struct VmState {
    allocs: BTreeMap<usize, Alloc>,
    segs: BTreeMap<usize, Seg>,
    /// Host-page-aligned addresses written inside `MEM_WRITE_WATCH` regions since last reset.
    write_watch_dirty: BTreeSet<usize>,
    /// Guest-page-aligned (`4 KiB`) addresses whose enclosing host page was advised
    /// `MADV_FREE_REUSABLE` via `MEM_RESET`. Tracked per guest 4 KiB page so a partial
    /// `MEM_RESET_UNDO` on one subpage preserves loss tracking for untouched sibling
    /// subpages on the same 16 KiB host page.
    reset_discardable: BTreeSet<usize>,
}

static VM: Mutex<VmState> = Mutex::new(VmState {
    allocs: BTreeMap::new(),
    segs: BTreeMap::new(),
    write_watch_dirty: BTreeSet::new(),
    reset_discardable: BTreeSet::new(),
});

#[inline]
fn vm_lock() -> crate::thread::DeferLockGuard<std::sync::MutexGuard<'static, VmState>> {
    crate::thread::defer_lock(&VM)
}
/// Set once any committed page in `VM` is marked `PAGE_NOACCESS` or `PAGE_GUARD`
/// (e.g. packed executables using demand-decryption). Lets speculative JIT code
/// readers avoid taking `VM.lock()` on normal games and multi-threaded `.aot` prewarm.
static HAS_NOACCESS_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once any `MEM_WRITE_WATCH` allocation is created so write-fault handlers can
/// skip taking `VM.lock()` when write-watch is unused.
static HAS_WRITE_WATCH_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once any VM host page has host `PROT_WRITE` stripped while containing a
/// logically writable 4 KiB subpage (clean `MEM_WRITE_WATCH` or mixed subpage
/// protections on 16 KiB host pages), so kernel I/O paths know to check whether
/// destination staging is needed to avoid `EFAULT`.
static HAS_IO_RESTRICTED_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl VmState {
    fn alloc_containing(&self, addr: usize) -> Option<(usize, Alloc)> {
        let (&b, a) = self.allocs.range(..=addr).next_back()?;
        (addr < b + a.size).then_some((b, *a))
    }
    /// Split segments so that `at` is a segment boundary.
    fn split(&mut self, at: usize) {
        if let Some((&s, seg)) = self.segs.range(..at).next_back() {
            if seg.end > at {
                let seg = *seg;
                self.segs.insert(s, Seg { end: at, ..seg });
                self.segs.insert(at, seg);
            }
        }
    }
    fn set_range(&mut self, start: usize, end: usize, state: u32, prot: u32) {
        if state == MEM_COMMIT && ((prot & 0xFF) == PAGE_NOACCESS || (prot & PAGE_GUARD) != 0) {
            HAS_NOACCESS_PAGES.store(true, std::sync::atomic::Ordering::Release);
        }
        self.split(start);
        self.split(end);
        let keys: Vec<usize> = self.segs.range(start..end).map(|(k, _)| *k).collect();
        for k in keys {
            self.segs.remove(&k);
        }
        self.segs.insert(start, Seg { end, state, prot });
    }
    fn remove_range(&mut self, start: usize, end: usize) {
        self.split(start);
        self.split(end);
        let keys: Vec<usize> = self.segs.range(start..end).map(|(k, _)| *k).collect();
        for k in keys {
            self.segs.remove(&k);
        }
    }
    /// Returns `true` if any 4 KiB subpage in `[hp, hp + HOST_PAGE)` is `MEM_COMMIT`.
    fn has_committed_subpage(&self, hp: usize) -> bool {
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    return true;
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Clear write-watch / reset tracking for host pages in `[start, end)` that no longer
    /// contain any committed 4 KiB subpage (so decommitting a single 4 KiB subpage never
    /// discards tracking for surviving committed siblings in the same 16 KiB host page).
    fn clear_tracking_in(&mut self, start: usize, end: usize) {
        let hstart = start & !(HOST_PAGE - 1);
        let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
        let dirty: Vec<usize> = self
            .write_watch_dirty
            .range(hstart..hend)
            .copied()
            .filter(|&hp| !self.has_committed_subpage(hp))
            .collect();
        for hp in dirty {
            self.write_watch_dirty.remove(&hp);
        }
        let res: Vec<usize> = self
            .reset_discardable
            .range(start..end)
            .copied()
            .collect();
        for p in res {
            self.reset_discardable.remove(&p);
        }
    }
    /// Recompute and apply host page protection for `hp` from its surviving committed
    /// 4 KiB subpages: keeps `PROT_NONE` when no subpages are committed or any sibling
    /// is `PAGE_GUARD`/`PAGE_NOACCESS`, strips `PROT_WRITE` whenever any committed
    /// subpage is non-writable (so read-only subpages still fault while valid writes to
    /// writable siblings are emulated) or when a clean `MEM_WRITE_WATCH` writable
    /// subpage needs write trapping armed.
    unsafe fn restore_host_page_prot(&self, hp: usize) -> i32 {
        if self.has_protected_subpage(hp, None) {
            return host_mprotect(hp, HOST_PAGE, libc::PROT_NONE);
        }
        let mut has_committed = false;
        let mut host_prot = 0i32;
        let mut has_non_writable = false;
        let mut arm_write_watch = false;
        let is_dirty = self.write_watch_dirty.contains(&hp);
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    has_committed = true;
                    host_prot |= win_prot_to_host(seg.prot);
                    if !is_writable_prot(seg.prot) {
                        has_non_writable = true;
                    } else if !is_dirty
                        && self.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch)
                    {
                        arm_write_watch = true;
                    }
                }
            }
            sub += PAGE;
        }
        let final_prot = if !has_committed {
            libc::PROT_NONE
        } else if has_non_writable || arm_write_watch {
            host_prot & !libc::PROT_WRITE
        } else {
            host_prot
        };
        host_mprotect(hp, HOST_PAGE, final_prot)
    }
    /// Returns `true` if any committed 4 KiB subpage in the enclosing `HOST_PAGE`
    /// outside `exclude_range` (if given) is non-writable (e.g. `PAGE_READONLY` or
    /// `PAGE_EXECUTE_READ`), requiring host `PROT_WRITE` to stay disabled.
    fn has_non_writable_subpage(&self, hpage: usize, exclude_range: Option<(usize, usize)>) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        let mut sub = hpage;
        while sub < hpage + HOST_PAGE {
            let excluded = exclude_range.is_some_and(|(s, e)| sub >= s && sub < e);
            if !excluded {
                if let Some((&_ss, sseg)) = self.segs.range(..=sub).next_back() {
                    if sub < sseg.end
                        && sseg.state == MEM_COMMIT
                        && !is_writable_prot(sseg.prot)
                    {
                        return true;
                    }
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Returns `true` if any committed 4 KiB subpage in the enclosing `HOST_PAGE`
    /// outside `exclude_range` (if given) has `PAGE_NOACCESS` or `PAGE_GUARD`.
    fn has_protected_subpage(&self, hpage: usize, exclude_range: Option<(usize, usize)>) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        let mut sub = hpage;
        while sub < hpage + HOST_PAGE {
            let excluded = exclude_range.is_some_and(|(s, e)| sub >= s && sub < e);
            if !excluded {
                if let Some((&_ss, sseg)) = self.segs.range(..=sub).next_back() {
                    if sub < sseg.end
                        && sseg.state == MEM_COMMIT
                        && ((sseg.prot & 0xFF) == PAGE_NOACCESS || (sseg.prot & PAGE_GUARD) != 0)
                    {
                        return true;
                    }
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Returns `true` if any host page in `[hstart, hend)` contains a committed 4 KiB
    /// subpage outside `[start_page, end_page)`, meaning a host-page-granularity write-watch
    /// reset would discard dirty tracking for sibling guest pages outside the caller's range.
    fn has_committed_sibling_outside(&self, hstart: usize, hend: usize, start_page: usize, end_page: usize) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        let mut hp = hstart;
        while hp < hend {
            let mut sub = hp;
            while sub < hp + HOST_PAGE {
                if sub < start_page || sub >= end_page {
                    if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                        if sub < seg.end && seg.state == MEM_COMMIT {
                            return true;
                        }
                    }
                }
                sub += PAGE;
            }
            hp += HOST_PAGE;
        }
        false
    }
    /// Rearm write-watch trapping on host page `hp` after clearing its dirty bit:
    /// inspects EVERY 4 KiB subpage in `[hp, hp + HOST_PAGE)` so a `PAGE_READONLY`
    /// first subpage never prevents stripping `PROT_WRITE` when a sibling subpage is
    /// writable, while preserving `PROT_NONE` if any subpage is `PAGE_GUARD`/`PAGE_NOACCESS`.
    unsafe fn rearm_write_watch_host_page(&self, hp: usize) {
        if self.has_protected_subpage(hp, None) {
            return;
        }
        let mut has_writable = false;
        let mut non_write_prot = 0i32;
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    if is_writable_prot(seg.prot) {
                        has_writable = true;
                    }
                    non_write_prot |= win_prot_to_host(seg.prot) & !libc::PROT_WRITE;
                }
            }
            sub += PAGE;
        }
        if has_writable {
            let _ = host_mprotect(hp, HOST_PAGE, non_write_prot);
        }
    }
}

/// Apply host protection for `[start, end)` inside `vm`, preserving `PROT_NONE` on
/// any enclosing 16 KiB host page that contains a `PAGE_GUARD` or `PAGE_NOACCESS`
/// sibling subpage outside `[start, end)`, keeping `PROT_WRITE` disabled whenever
/// any committed subpage on the host page is non-writable (so read-only subpages
/// still trap writes while valid writes to writable siblings are emulated), and
/// stripping `PROT_WRITE` on clean (not-yet-written) host pages with a writable
/// `MEM_WRITE_WATCH` subpage.
unsafe fn apply_range_host_prot(vm: &VmState, start: usize, end: usize, prot: u32, write_watch: bool) -> i32 {
    let base_host = win_prot_to_host(prot);
    let wants_none = (prot & 0xFF) == PAGE_NOACCESS || (prot & PAGE_GUARD) != 0;
    if wants_none {
        return host_mprotect(start, end - start, libc::PROT_NONE);
    }
    let mut hp = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    while hp < hend {
        let p = if vm.has_protected_subpage(hp, Some((start, end))) {
            libc::PROT_NONE
        } else {
            let is_dirty = vm.write_watch_dirty.contains(&hp);
            let mut host_prot = base_host;
            let mut has_non_writable = !is_writable_prot(prot);
            let mut arm_write_watch = !is_dirty && write_watch && is_writable_prot(prot);
            if HOST_PAGE > PAGE {
                let mut sub = hp;
                while sub < hp + HOST_PAGE {
                    if sub < start || sub >= end {
                        if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                            if sub < seg.end && seg.state == MEM_COMMIT {
                                host_prot |= win_prot_to_host(seg.prot);
                                if !is_writable_prot(seg.prot) {
                                    has_non_writable = true;
                                } else if !is_dirty
                                    && vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch)
                                {
                                    arm_write_watch = true;
                                }
                            }
                        }
                    }
                    sub += PAGE;
                }
            }
            if has_non_writable || arm_write_watch {
                host_prot & !libc::PROT_WRITE
            } else {
                host_prot
            }
        };
        let rc = host_mprotect(hp, HOST_PAGE, p);
        if rc != 0 {
            return rc;
        }
        hp += HOST_PAGE;
    }
    0
}

/// Check buffers that will be copied with read_guest_io_bytes or
/// write_guest_io_bytes. A 4 KiB guest page may be accessible only through
/// the VM's staging path because its enclosing host page has a protected
/// sibling. This is not sufficient for a direct pointer dereference.
pub(crate) fn guest_io_accessible(addr: usize, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = addr.checked_add(len) else { return false };
    if addr == 0 || end > isize::MAX as usize {
        return false;
    }
    let mut at = addr;
    while at < end {
        // The staging predicates answer whether *any* accessible page needs
        // staging. Limit each query to one guest page so an allowed prefix
        // cannot mask a guard or a denied suffix in a multi-page output.
        let chunk = (PAGE - at % PAGE).min(end - at);
        if inaccessible(at, chunk, write).is_some() {
            let staged = if write {
                needs_io_write_staging(at, chunk)
            } else {
                needs_io_read_staging(at, chunk)
            };
            if !staged {
                return false;
            }
        }
        at += chunk;
    }
    true
}

/// Returns `true` if `[addr, addr + len)` overlaps any VM-tracked host page whose
/// host `PROT_WRITE` is currently stripped while containing a logically writable 4 KiB
/// subpage (either a clean `MEM_WRITE_WATCH` page or a writable 4 KiB subpage sharing
/// a 16 KiB host page with a non-writable/protected sibling). Kernel read/recv syscalls
/// would otherwise fail with `EFAULT` when copying into such pages.
pub fn needs_io_write_staging(addr: usize, len: usize) -> bool {
    if len == 0
        || addr == 0
        || (!HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire)
            && !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire))
    {
        return false;
    }
    let start_hp = addr & !(HOST_PAGE - 1);
    let end = addr.saturating_add(len);
    let end_hp = end.saturating_add(HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let vm = vm_lock();
    let mut hp = start_hp;
    while hp < end_hp {
        let is_dirty = vm.write_watch_dirty.contains(&hp);
        let mut has_writable_in_range = false;
        let mut has_clean_ww = false;
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if sub + PAGE > addr && sub < end {
                if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                    if sub < seg.end
                        && seg.state == MEM_COMMIT
                        && is_writable_prot(seg.prot)
                        && (seg.prot & PAGE_GUARD) == 0
                    {
                        has_writable_in_range = true;
                        if !is_dirty && vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch) {
                            has_clean_ww = true;
                        }
                    }
                }
            }
            sub += PAGE;
        }
        if has_writable_in_range
            && (has_clean_ww
                || vm.has_non_writable_subpage(hp, None)
                || vm.has_protected_subpage(hp, None))
        {
            return true;
        }
        hp = match hp.checked_add(HOST_PAGE) {
            Some(next) => next,
            None => break,
        };
    }
    false
}

/// Write `src` into offset `off_in_hp` of host page `hp` via an isolated ephemeral
/// `mach_vm_remap` alias mapping so the guest mapping at `hp` keeps its exact host
/// protection (`PROT_READ` / `PROT_NONE`) throughout — concurrent guest threads touching
/// read-only, no-access, or guard sibling subpages on `hp` are never exposed to a writable window.
#[cfg(target_vendor = "apple")]
unsafe fn copy_into_restricted_hpage_via_alias(hp: usize, off_in_hp: usize, src: &[u8]) -> Result<(), i32> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_remap(
            target_task: libc::mach_port_t,
            target_address: *mut u64,
            size: u64,
            mask: u64,
            flags: i32,
            src_task: libc::mach_port_t,
            src_address: u64,
            copy: i32,
            cur_protection: *mut i32,
            max_protection: *mut i32,
            inheritance: i32,
        ) -> i32;
        fn mach_vm_protect(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
            set_maximum: i32,
            new_protection: i32,
        ) -> i32;
        fn mach_vm_deallocate(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
        ) -> i32;
    }
    const VM_FLAGS_ANYWHERE: i32 = 1;
    const VM_INHERIT_NONE: i32 = 2;
    const VM_PROT_READ: i32 = 1;
    const VM_PROT_WRITE: i32 = 2;

    let task = mach_task_self_;
    let mut alias: u64 = 0;
    let mut cur_prot: i32 = 0;
    let mut max_prot: i32 = 0;
    if mach_vm_remap(
        task,
        &mut alias,
        HOST_PAGE as u64,
        0,
        VM_FLAGS_ANYWHERE,
        task,
        hp as u64,
        0, // copy = FALSE: share the exact underlying physical page frame
        &mut cur_prot,
        &mut max_prot,
        VM_INHERIT_NONE,
    ) != 0
    {
        return Err(libc::EFAULT);
    }
    if mach_vm_protect(task, alias, HOST_PAGE as u64, 0, VM_PROT_READ | VM_PROT_WRITE) != 0 {
        let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
        return Err(libc::EFAULT);
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    std::ptr::copy_nonoverlapping(src.as_ptr(), (alias as usize + off_in_hp) as *mut u8, src.len());
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn copy_into_restricted_hpage_via_alias(_hp: usize, _off_in_hp: usize, _src: &[u8]) -> Result<(), i32> {
    Err(libc::EFAULT)
}

/// Read `dst.len()` bytes from offset `off_in_hp` of host page `hp` via an isolated ephemeral
/// read-only `mach_vm_remap` alias mapping so the guest mapping at `hp` keeps `PROT_NONE`
/// throughout — concurrent guest threads touching `PAGE_GUARD` or `PAGE_NOACCESS` sibling
/// subpages on `hp` are never exposed and the guard bit is never consumed.
#[cfg(target_vendor = "apple")]
unsafe fn copy_from_restricted_hpage_via_alias(hp: usize, off_in_hp: usize, dst: &mut [u8]) -> Result<(), i32> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_remap(
            target_task: libc::mach_port_t,
            target_address: *mut u64,
            size: u64,
            mask: u64,
            flags: i32,
            src_task: libc::mach_port_t,
            src_address: u64,
            copy: i32,
            cur_protection: *mut i32,
            max_protection: *mut i32,
            inheritance: i32,
        ) -> i32;
        fn mach_vm_protect(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
            set_maximum: i32,
            new_protection: i32,
        ) -> i32;
        fn mach_vm_deallocate(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
        ) -> i32;
    }
    const VM_FLAGS_ANYWHERE: i32 = 1;
    const VM_INHERIT_NONE: i32 = 2;
    const VM_PROT_READ: i32 = 1;

    let task = mach_task_self_;
    let mut alias: u64 = 0;
    let mut cur_prot: i32 = 0;
    let mut max_prot: i32 = 0;
    if mach_vm_remap(
        task,
        &mut alias,
        HOST_PAGE as u64,
        0,
        VM_FLAGS_ANYWHERE,
        task,
        hp as u64,
        0,
        &mut cur_prot,
        &mut max_prot,
        VM_INHERIT_NONE,
    ) != 0
    {
        return Err(libc::EFAULT);
    }
    if mach_vm_protect(task, alias, HOST_PAGE as u64, 0, VM_PROT_READ) != 0 {
        let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
        return Err(libc::EFAULT);
    }
    std::ptr::copy_nonoverlapping((alias as usize + off_in_hp) as *const u8, dst.as_mut_ptr(), dst.len());
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn copy_from_restricted_hpage_via_alias(_hp: usize, _off_in_hp: usize, _dst: &mut [u8]) -> Result<(), i32> {
    Err(libc::EFAULT)
}

/// Returns `true` if `[addr, addr + len)` overlaps any VM-tracked host page kept `PROT_NONE`
/// due to a `PAGE_GUARD` or `PAGE_NOACCESS` sibling while containing a logically readable
/// 4 KiB subpage in `[addr, addr + len)` (so direct kernel `write`/`send` copyin would fail
/// with `EFAULT` unless staged through an isolated read-only alias).
pub fn needs_io_read_staging(addr: usize, len: usize) -> bool {
    if len == 0
        || addr == 0
        || !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire)
    {
        return false;
    }
    let start_hp = addr & !(HOST_PAGE - 1);
    let end = addr.saturating_add(len);
    let end_hp = end.saturating_add(HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let vm = vm_lock();
    let mut hp = start_hp;
    while hp < end_hp {
        if vm.has_protected_subpage(hp, None) {
            let mut sub = hp;
            while sub < hp + HOST_PAGE {
                if sub + PAGE > addr && sub < end {
                    if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                        if sub < seg.end
                            && seg.state == MEM_COMMIT
                            && (seg.prot & 0xFF) != PAGE_NOACCESS
                            && (seg.prot & PAGE_GUARD) == 0
                        {
                            return true;
                        }
                    }
                }
                sub += PAGE;
            }
        }
        hp = match hp.checked_add(HOST_PAGE) {
            Some(next) => next,
            None => break,
        };
    }
    false
}

/// Read `dst.len()` bytes from guest memory at `src` into `dst`, transparently copying any
/// readable 4 KiB subpage on a `PROT_NONE` 16 KiB host page through an isolated read-only
/// `mach_vm_remap` alias without consuming or exposing protected siblings.
///
/// Validates all touched VM-tracked 4 KiB subpages up front and returns `Err(libc::EFAULT)`
/// if any touched VM subpage is uncommitted, `PAGE_NOACCESS`, or `PAGE_GUARD`.
pub unsafe fn read_guest_io_bytes(src: *const u8, dst: &mut [u8]) -> Result<(), i32> {
    if dst.is_empty() {
        return Ok(());
    }
    if src.is_null() {
        return Err(libc::EFAULT);
    }
    if !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        std::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), dst.len());
        return Ok(());
    }
    let src_addr = src as usize;
    let Some(src_end) = src_addr.checked_add(dst.len()) else {
        return Err(libc::EFAULT);
    };
    let vm = vm_lock();
    let mut p = src_addr & !(PAGE - 1);
    let p_end = src_end.saturating_add(PAGE - 1) & !(PAGE - 1);
    while p < p_end {
        if vm.alloc_containing(p).is_some() {
            let Some((&_s, seg)) = vm.segs.range(..=p).next_back() else {
                return Err(libc::EFAULT);
            };
            if p >= seg.end
                || seg.state != MEM_COMMIT
                || (seg.prot & 0xFF) == PAGE_NOACCESS
                || (seg.prot & PAGE_GUARD) != 0
            {
                return Err(libc::EFAULT);
            }
        }
        p = match p.checked_add(PAGE) {
            Some(next) => next,
            None => return Err(libc::EFAULT),
        };
    }
    let mut off = 0usize;
    while off < dst.len() {
        let cur = src_addr + off;
        let hp = cur & !(HOST_PAGE - 1);
        let hp_end = hp.saturating_add(HOST_PAGE);
        let chunk = (hp_end - cur).min(dst.len() - off);
        if vm.has_protected_subpage(hp, None) {
            copy_from_restricted_hpage_via_alias(hp, cur - hp, &mut dst[off..off + chunk])?;
        } else {
            std::ptr::copy_nonoverlapping(cur as *const u8, dst.as_mut_ptr().add(off), chunk);
        }
        off += chunk;
    }
    Ok(())
}

/// Copy `src` into guest memory at `dst`, transparently handling clean `MEM_WRITE_WATCH`
/// pages (marking only the actually written host pages dirty and lifting host `PROT_WRITE`)
/// and writable 4 KiB subpages sharing a 16 KiB host page with non-writable/protected siblings
/// (copying through an isolated writable `mach_vm_remap` alias so the guest mapping's sibling
/// protections are never loosened).
///
/// Validates all touched VM-tracked 4 KiB subpages before mutating memory and returns
/// `Err(libc::EFAULT)` if any touched VM subpage is uncommitted, non-writable, or `PAGE_GUARD`.
pub unsafe fn write_guest_io_bytes(dst: *mut u8, src: &[u8]) -> Result<(), i32> {
    if src.is_empty() {
        return Ok(());
    }
    if dst.is_null() {
        return Err(libc::EFAULT);
    }
    if !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire)
        && !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire)
    {
        std::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
        return Ok(());
    }
    let dst_addr = dst as usize;
    let Some(dst_end) = dst_addr.checked_add(src.len()) else {
        return Err(libc::EFAULT);
    };
    let mut vm = vm_lock();
    // 1. Validate every touched VM-tracked 4 KiB subpage up front before mutating anything.
    let mut p = dst_addr & !(PAGE - 1);
    let p_end = dst_end.saturating_add(PAGE - 1) & !(PAGE - 1);
    while p < p_end {
        if vm.alloc_containing(p).is_some() {
            let Some((&_s, seg)) = vm.segs.range(..=p).next_back() else {
                return Err(libc::EFAULT);
            };
            if p >= seg.end
                || seg.state != MEM_COMMIT
                || !is_writable_prot(seg.prot)
                || (seg.prot & PAGE_GUARD) != 0
            {
                return Err(libc::EFAULT);
            }
        }
        p = match p.checked_add(PAGE) {
            Some(next) => next,
            None => return Err(libc::EFAULT),
        };
    }
    // 2. Copy host-page by host-page, recording write-watch dirty pages. When a restricted
    //    sibling shares the 16 KiB host page, copy through an isolated writable alias so the
    //    guest mapping stays PROT_READ/PROT_NONE throughout.
    let mut off = 0usize;
    while off < src.len() {
        let cur = dst_addr + off;
        let hp = cur & !(HOST_PAGE - 1);
        let hp_end = hp.saturating_add(HOST_PAGE);
        let chunk = (hp_end - cur).min(src.len() - off);
        let mut touches_ww = false;
        let mut sub = cur & !(PAGE - 1);
        let sub_end = (cur + chunk).saturating_add(PAGE - 1) & !(PAGE - 1);
        while sub < sub_end {
            if vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch) {
                touches_ww = true;
                break;
            }
            sub += PAGE;
        }
        let has_restricted_sibling =
            vm.has_protected_subpage(hp, None) || vm.has_non_writable_subpage(hp, None);
        let was_clean_ww = touches_ww && !vm.write_watch_dirty.contains(&hp);
        if has_restricted_sibling {
            copy_into_restricted_hpage_via_alias(hp, cur - hp, &src[off..off + chunk])?;
            if touches_ww {
                vm.write_watch_dirty.insert(hp);
            }
        } else {
            if touches_ww {
                vm.write_watch_dirty.insert(hp);
            }
            if was_clean_ww {
                let _ = vm.restore_host_page_prot(hp);
            }
            std::ptr::copy_nonoverlapping(src.as_ptr().add(off), cur as *mut u8, chunk);
        }
        off += chunk;
    }
    Ok(())
}

/// Record the enclosing host page of `addr` as dirty if it belongs to a
/// `MEM_WRITE_WATCH` allocation (used when a write is emulated on a 16 KiB host
/// page kept `PROT_NONE` for a `PAGE_GUARD`/`PAGE_NOACCESS` sibling).
pub fn mark_write_watch_dirty(addr: usize) {
    if !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let page = addr & !(PAGE - 1);
    let hpage = addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    if vm.alloc_containing(page).is_some_and(|(_, a)| a.write_watch) {
        vm.write_watch_dirty.insert(hpage);
    }
}

/// Handle a hardware write fault on a clean `MEM_WRITE_WATCH` host page.
///
/// Called from the host `SIGBUS`/`SIGSEGV` handler before guest exception dispatch.
/// Returns `true` when `fault_addr` lies in a committed, writable, non-guard page of
/// a `MEM_WRITE_WATCH` allocation and no sibling 4 KiB subpage on the same 16 KiB host
/// page is `PAGE_GUARD` or `PAGE_NOACCESS`: records the host page as written, enables
/// `PROT_WRITE`, and lets the faulting instruction retry natively.
///
/// When a sibling 4 KiB subpage is `PAGE_GUARD` or `PAGE_NOACCESS`, returns `false`
/// without altering host protection so the fault handler emulates the single store
/// without exposing the protected sibling.
pub unsafe fn try_handle_write_watch_fault(fault_addr: usize, is_write: bool) -> bool {
    if !is_write || !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let page = fault_addr & !(PAGE - 1);
    let hpage = fault_addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    let Some((_, alloc)) = vm.alloc_containing(page) else {
        return false;
    };
    if !alloc.write_watch {
        return false;
    }
    let Some((&_s, &seg)) = vm.segs.range(..=page).next_back() else {
        return false;
    };
    if page >= seg.end
        || seg.state != MEM_COMMIT
        || !is_writable_prot(seg.prot)
        || (seg.prot & PAGE_GUARD) != 0
    {
        return false;
    }
    if vm.has_protected_subpage(hpage, Some((page, page + PAGE)))
        || vm.has_non_writable_subpage(hpage, Some((page, page + PAGE)))
    {
        return false;
    }
    vm.write_watch_dirty.insert(hpage);
    vm.restore_host_page_prot(hpage) == 0
}

/// Outcome of consuming a one-shot `PAGE_GUARD` bit on a faulting 4 KiB page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardConsumeResult {
    /// Logical protection before `PAGE_GUARD` was cleared.
    pub old_prot: u32,
    /// `true` when the enclosing 16 KiB host page had to remain `PROT_NONE` because
    /// another 4 KiB sibling subpage in the same host page still has `PAGE_GUARD` or
    /// `PAGE_NOACCESS` (callers must emulate the single faulting access rather than
    /// exposing sibling subpages).
    pub host_kept_none: bool,
}

/// Atomically consume a one-shot `PAGE_GUARD` bit on the faulting 4 KiB page and
/// restore host protection if no sibling 4 KiB subpage in the enclosing host page
/// still carries `PAGE_GUARD` or `PAGE_NOACCESS`.
///
/// Mirrors Windows clearing `PAGE_GUARD` before delivering `STATUS_GUARD_PAGE_VIOLATION`,
/// while preserving remaining 4 KiB sibling protections on 16 KiB Apple Silicon host pages.
pub unsafe fn consume_guard_page(fault_addr: usize) -> Option<GuardConsumeResult> {
    let page = fault_addr & !(PAGE - 1);
    let hpage = fault_addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    let (&_s, &seg) = vm.segs.range(..=page).next_back()?;
    if page >= seg.end || seg.state != MEM_COMMIT || (seg.prot & PAGE_GUARD) == 0 {
        return None;
    }
    let old_prot = seg.prot;
    let new_prot = old_prot & !PAGE_GUARD;
    vm.set_range(page, page + PAGE, MEM_COMMIT, new_prot);

    let sibling_protected = vm.has_protected_subpage(hpage, Some((page, page + PAGE)));

    if !sibling_protected {
        let _ = vm.restore_host_page_prot(hpage);
    }
    note_hpage_prot_change(page, page + PAGE);
    Some(GuardConsumeResult {
        old_prot,
        host_kept_none: sibling_protected,
    })
}

/// Register a PE image (or other host-managed range) so VirtualQuery
/// reports it as MEM_IMAGE with the given per-range protections.
pub fn register_image(base: usize, size: usize, ranges: &[(usize, usize, u32)]) {
    let mut vm = vm_lock();
    vm.allocs.insert(base, Alloc { size, prot: PAGE_EXECUTE_WRITECOPY, kind: MEM_IMAGE, write_watch: false, placeholder: Placeholder::Ordinary });
    vm.set_range(base, base + size, MEM_COMMIT, PAGE_READONLY);
    for &(s, e, p) in ranges {
        vm.set_range(s, e, MEM_COMMIT, p);
    }
}

/// Returns `true` if `addr` lies inside a guest-owned allocation tracked in `VM`
/// (registered PE image, `VirtualAlloc`, or `MapViewOfFile` — never host Mach-O code).
pub fn is_guest_vm_addr(addr: usize) -> bool {
    let page = addr & !(PAGE - 1);
    vm_lock().alloc_containing(page).is_some()
}

/// Returns `true` strictly if `addr` lies inside a committed, executable guest-owned
/// private or mapped virtual memory allocation (`VirtualAlloc` / `MapViewOfFile`),
/// excluding `MEM_IMAGE` (synthetic builtins are handled separately from real guest PEs),
/// uncommitted `MEM_RESERVE`, non-executable pages, `PAGE_NOACCESS`, and `PAGE_GUARD`.
pub fn is_guest_exec_vm_addr(addr: usize) -> bool {
    if addr == 0 {
        return false;
    }
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    let Some((_, alloc)) = vm.alloc_containing(page) else {
        return false;
    };
    if alloc.kind != MEM_PRIVATE && alloc.kind != MEM_MAPPED {
        return false;
    }
    let Some((&_s, seg)) = vm.segs.range(..=page).next_back() else {
        return false;
    };
    page < seg.end
        && seg.state == MEM_COMMIT
        && is_exec(seg.prot)
        && (seg.prot & 0xFF) != PAGE_NOACCESS
        && (seg.prot & PAGE_GUARD) == 0
}

/// Returns `false` if any 16 KiB host page overlapping `[addr, addr + len)` contains
/// a `PAGE_NOACCESS`, `PAGE_GUARD`, or uncommitted (`MEM_RESERVE`) guest page that would
/// fault a speculative read (such as JIT successor flag-liveness lookahead).
/// Fast-paths lock-free when the process has never created protected/noaccess pages.
pub fn is_speculative_read_safe(addr: usize, len: usize) -> bool {
    if !HAS_NOACCESS_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return true;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    let hstart = addr & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let vm = vm_lock();
    let mut sub = hstart;
    while sub < hend {
        if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
            if sub < seg.end {
                if seg.state != MEM_COMMIT
                    || (seg.prot & 0xFF) == PAGE_NOACCESS
                    || (seg.prot & PAGE_GUARD) != 0
                {
                    return false;
                }
            }
        }
        sub += PAGE;
    }
    true
}

pub fn update_protection(start: usize, end: usize, prot: u32) {
    let mut vm = vm_lock();
    vm.set_range(start, end, MEM_COMMIT, prot);
}

/// Record a mapped view at `[base, base + size)` in VM tracking (used by MapViewOfFile / MapViewOfFile3).
pub fn register_mapped_view(base: usize, size: usize, prot: u32) {
    {
        let mut vm = vm_lock();
        vm.allocs.insert(base, Alloc { size, prot, kind: MEM_MAPPED, write_watch: false, placeholder: Placeholder::Ordinary });
        vm.set_range(base, base + size, MEM_COMMIT, prot);
    }
    if is_exec(prot) {
        note_code_region(base, base + size);
    }
}

pub fn unregister_mapped_view(base: usize, size: usize) {
    let mut vm = vm_lock();
    vm.allocs.remove(&base);
    vm.remove_range(base, base + size);
}

/// Total bytes currently `MEM_COMMIT` inside guest `MEM_PRIVATE` `VirtualAlloc` regions.
pub fn committed_private_bytes() -> u64 {
    let vm = vm_lock();
    let mut total = 0u64;
    for (&start, seg) in &vm.segs {
        if seg.state == MEM_COMMIT {
            if let Some((_, a)) = vm.alloc_containing(start) {
                if a.kind == MEM_PRIVATE {
                    total = total.saturating_add(seg.end.saturating_sub(start) as u64);
                }
            }
        }
    }
    total
}

unsafe fn mmap_reserve(addr: usize, size: usize) -> Option<usize> {
    let p = libc::mmap(addr as *mut c_void, size, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
    if p == libc::MAP_FAILED {
        return None;
    }
    Some(p as usize)
}

/// Reserve `size` bytes aligned to `align` (or exactly at `addr` if non-zero).
unsafe fn reserve_aligned(addr: usize, size: usize, align: usize) -> Option<usize> {
    let align = align.max(GRANULARITY);
    // Own every host page containing the guest extent. In particular the
    // trailing munmap must never begin in the last 16 KiB host page.
    let size = size.checked_add(HOST_PAGE - 1)? & !(HOST_PAGE - 1);
    if addr != 0 {
        let p = mmap_reserve(addr, size)?;
        if p != addr {
            libc::munmap(p as *mut c_void, size);
            return None;
        }
        return Some(p);
    }
    let reserve_len = size.checked_add(align)?;
    let p = mmap_reserve(0, reserve_len)?;
    let aligned = (p + align - 1) & !(align - 1);
    if aligned > p {
        libc::munmap(p as *mut c_void, aligned - p);
    }
    let tail = p + size + align - (aligned + size);
    if tail > 0 {
        libc::munmap((aligned + size) as *mut c_void, tail);
    }
    Some(aligned)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum NtVmError {
    InvalidHandle,
    AccessDenied,
    InvalidParameter,
    InvalidPageProtection,
    ConflictingAddresses,
    NoMemory,
    PrivilegeNotHeld,
    MemoryNotAllocated,
    FreeVmNotAtBase,
    UnableToFreeVm,
    NotCommitted,
    AccessViolation,
}

impl NtVmError {
    pub(super) fn to_win32(self) -> u32 {
        match self {
            Self::InvalidHandle => err::ERROR_INVALID_HANDLE,
            Self::AccessDenied => err::ERROR_ACCESS_DENIED,
            Self::InvalidParameter | Self::InvalidPageProtection => err::ERROR_INVALID_PARAMETER,
            Self::ConflictingAddresses
            | Self::MemoryNotAllocated
            | Self::FreeVmNotAtBase
            | Self::UnableToFreeVm
            | Self::NotCommitted => err::ERROR_INVALID_ADDRESS,
            Self::NoMemory => err::ERROR_NOT_ENOUGH_MEMORY,
            Self::PrivilegeNotHeld => err::ERROR_PRIVILEGE_NOT_HELD,
            Self::AccessViolation => err::ERROR_NOACCESS,
        }
    }
}

pub(crate) fn check_vm_process_handle(proc_: HANDLE) -> Result<(), NtVmError> {
    if is_self_process_handle(proc_) {
        Ok(())
    } else if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
        Err(NtVmError::AccessDenied)
    } else {
        Err(NtVmError::InvalidHandle)
    }
}

pub unsafe fn virtual_alloc(addr: usize, size: usize, ty: u32, prot: u32) -> Result<usize, u32> {
    virtual_alloc_aligned(addr, size, ty, prot, GRANULARITY)
}

pub unsafe fn virtual_alloc_aligned(addr: usize, size: usize, ty: u32, prot: u32, align: usize) -> Result<usize, u32> {
    let r = virtual_alloc_aligned_detailed(addr, size, ty, prot, align);
    match r {
        Ok((win32_p, nt_base, nt_size)) => {
            if is_exec(prot) && ty & MEM_COMMIT != 0 {
                note_code_region(nt_base, nt_base.saturating_add(nt_size));
            }
            Ok(win32_p)
        }
        Err(e) => Err(e.to_win32()),
    }
}

pub(crate) unsafe fn nt_virtual_alloc(
    proc_: HANDLE,
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    align: usize,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    let (_, nt_base, nt_size) = virtual_alloc_aligned_detailed(addr, size, ty, prot, align)?;
    if is_exec(prot) && ty & MEM_COMMIT != 0 {
        note_code_region(nt_base, nt_base.saturating_add(nt_size));
    }
    Ok((nt_base, nt_size))
}

unsafe fn virtual_alloc_aligned_detailed(
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    align: usize,
) -> Result<(usize, usize, usize), NtVmError> {
    if size == 0 {
        return Err(NtVmError::InvalidParameter);
    }
    if memdiag() && (prot & 0xF0 != 0 || ty & MEM_RESET != 0) {
        memdiag_log(format_args!("VirtualAlloc(addr={addr:#x}, size={size:#x}, ty={ty:#x}, prot={prot:#x})"));
    }
    if validate_page_prot(prot).is_err() {
        return Err(NtVmError::InvalidPageProtection);
    }
    let placeholder = ty & MEM_RESERVE_PLACEHOLDER != 0;
    let replace = ty & MEM_REPLACE_PLACEHOLDER != 0;
    if (placeholder
        && (prot != PAGE_NOACCESS
            || ty & MEM_RESERVE == 0
            || ty & !(MEM_RESERVE | MEM_RESERVE_PLACEHOLDER | MEM_TOP_DOWN) != 0))
        || (replace
            && (ty & MEM_RESERVE == 0
                || ty & !(MEM_RESERVE | MEM_REPLACE_PLACEHOLDER | MEM_COMMIT | MEM_WRITE_WATCH | MEM_TOP_DOWN) != 0))
    {
        return Err(NtVmError::InvalidParameter);
    }
    if ty & MEM_LARGE_PAGES != 0 {
        // Per Microsoft Learn (VirtualAlloc / Large-Page Support):
        // - MEM_LARGE_PAGES requires MEM_RESERVE | MEM_COMMIT, cannot combine with
        //   MEM_WRITE_WATCH, PAGE_GUARD, or PAGE_NOACCESS, and requires 2 MiB
        //   multiple size and address alignment.
        // - Even with valid parameters, Windows fails with ERROR_PRIVILEGE_NOT_HELD
        //   when the process token lacks SeLockMemoryPrivilege (and Apple Silicon
        //   XNU does not expose 2 MiB user superpages).
        if (ty & (MEM_RESERVE | MEM_COMMIT)) != (MEM_RESERVE | MEM_COMMIT)
            || (ty & MEM_WRITE_WATCH) != 0
            || (prot & PAGE_GUARD) != 0
            || (prot & 0xFF) == PAGE_NOACCESS
            || (size % LARGE_PAGE_SIZE) != 0
            || (addr != 0 && (addr % LARGE_PAGE_SIZE) != 0)
        {
            return Err(NtVmError::InvalidParameter);
        }
        return Err(NtVmError::PrivilegeNotHeld);
    }
    if ty & MEM_WRITE_WATCH != 0 && (ty & MEM_RESERVE) == 0 {
        // Per Microsoft Learn (VirtualAlloc): MEM_WRITE_WATCH must be specified with MEM_RESERVE.
        return Err(NtVmError::InvalidParameter);
    }
    if (prot & PAGE_GUARD) != 0 && (ty & MEM_COMMIT) == 0 && (ty & (MEM_RESET | MEM_RESET_UNDO)) == 0 {
        // Guard pages only apply to committed pages.
        return Err(NtVmError::InvalidParameter);
    }
    if ty & MEM_RESET != 0 {
        if addr == 0 {
            return Err(NtVmError::ConflictingAddresses);
        }
        let start = addr & !(PAGE - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let mut vm = vm_lock();
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::ConflictingAddresses);
        };
        if end > b + a.size {
            return Err(NtVmError::ConflictingAddresses);
        }
        // Record every guest 4 KiB subpage inside every complete host page handed to XNU
        // `MADV_FREE_REUSABLE`: once marked discardable, XNU can silently purge and zero-refault
        // the page, so `MEM_RESET_UNDO` cannot guarantee the original contents survived.
        let mut hp = (addr + HOST_PAGE - 1) & !(HOST_PAGE - 1);
        let hend = addr.saturating_add(size) & !(HOST_PAGE - 1);
        while hp < hend {
            let mut sub = hp;
            while sub < hp + HOST_PAGE {
                vm.reset_discardable.insert(sub);
                sub += PAGE;
            }
            hp += HOST_PAGE;
        }
        discard_host_pages(addr, size);
        return Ok((addr, start, end - start));
    }
    if ty & MEM_RESET_UNDO != 0 {
        if addr == 0 {
            return Err(NtVmError::ConflictingAddresses);
        }
        let start = addr & !(PAGE - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let mut vm = vm_lock();
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::ConflictingAddresses);
        };
        if end > b + a.size {
            return Err(NtVmError::ConflictingAddresses);
        }
        const MADV_FREE_REUSE: i32 = 8;
        let discardable: Vec<usize> = vm.reset_discardable.range(start..end).copied().collect();
        let any_discardable = !discardable.is_empty();
        let mut reused_hpages = BTreeSet::new();
        for p in discardable {
            let hp = p & !(HOST_PAGE - 1);
            if reused_hpages.insert(hp) {
                // Cancel MADV_FREE_REUSABLE in XNU so future writes stay retained.
                let _ = libc::madvise(hp as *mut c_void, HOST_PAGE, MADV_FREE_REUSE);
            }
            // Clear only the subpages inside `[start, end)` so untouched sibling subpages
            // on the same 16 KiB host page retain their loss tracking.
            vm.reset_discardable.remove(&p);
        }
        if any_discardable {
            // XNU does not expose whether a MADV_FREE_REUSABLE page was purged and
            // zero-refaulted prior to MADV_FREE_REUSE (`mincore` would still report it
            // resident). Fail honestly with ERROR_INVALID_ADDRESS per Microsoft Learn so
            // callers regenerate cached data instead of reusing silently zeroed pages.
            return Err(NtVmError::ConflictingAddresses);
        }
        return Ok((addr, start, end - start));
    }
    let write_watch = (ty & MEM_WRITE_WATCH) != 0;
    if write_watch {
        HAS_WRITE_WATCH_PAGES.store(true, std::sync::atomic::Ordering::Release);
    }
    let mut vm = vm_lock();
    if replace {
        let Some((base, old)) = vm.alloc_containing(addr) else {
            return Err(NtVmError::InvalidParameter);
        };
        let Some(sz) = size.checked_add(PAGE - 1).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        if base != addr || sz != old.size {
            return Err(NtVmError::ConflictingAddresses);
        }
        if old.kind != MEM_PRIVATE || old.placeholder != Placeholder::Free {
            return Err(NtVmError::InvalidParameter);
        }
        if ty & MEM_COMMIT != 0 {
            if apply_range_host_prot(&vm, base, base + sz, prot, write_watch) != 0 {
                // A multi-page protection change can fail after the first page.
                host_mprotect(base, sz, libc::PROT_NONE);
                return Err(NtVmError::InvalidParameter);
            }
            vm.set_range(base, base + sz, MEM_COMMIT, prot);
            if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
                note_hpage_prot_change(base, base + sz);
            }
        }
        vm.allocs.insert(base, Alloc { prot, write_watch, placeholder: Placeholder::Replaced, ..old });
        return Ok((addr, base, sz));
    }
    if ty & (MEM_RESERVE | MEM_RESERVE_PLACEHOLDER) != 0 || (addr == 0 && ty & MEM_COMMIT != 0) {
        let a = addr & !(GRANULARITY - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let sz = end - if addr != 0 { a } else { 0 };
        let base = reserve_aligned(a, sz, align).ok_or(if addr != 0 {
            NtVmError::ConflictingAddresses
        } else {
            NtVmError::NoMemory
        })?;
        let placeholder = if placeholder { Placeholder::Free } else { Placeholder::Ordinary };
        vm.allocs.insert(base, Alloc { size: sz, prot, kind: MEM_PRIVATE, write_watch, placeholder });
        vm.set_range(base, base + sz, MEM_RESERVE, 0);
        if ty & MEM_COMMIT != 0 {
            if apply_range_host_prot(&vm, base, base + sz, prot, write_watch) != 0 {
                return Err(NtVmError::InvalidParameter);
            }
            vm.set_range(base, base + sz, MEM_COMMIT, prot);
            if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
                note_hpage_prot_change(base, base + sz);
            }
        }
        let win32_p = if addr != 0 { addr & !(PAGE - 1) } else { base };
        return Ok((win32_p, base, sz));
    }
    if ty & MEM_COMMIT != 0 {
        if addr == 0 {
            return Err(NtVmError::ConflictingAddresses);
        }
        let start = addr & !(PAGE - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::ConflictingAddresses);
        };
        if end > b + a.size || a.placeholder == Placeholder::Free {
            return Err(NtVmError::ConflictingAddresses);
        }
        if apply_range_host_prot(&vm, start, end, prot, a.write_watch) != 0 {
            return Err(NtVmError::InvalidParameter);
        }
        vm.set_range(start, end, MEM_COMMIT, prot);
        if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
            note_hpage_prot_change(start, end);
        }
        return Ok((addr, start, end - start));
    }
    Err(NtVmError::InvalidParameter)
}

unsafe fn virtual_free_detailed(addr: usize, size: usize, ty: u32) -> Result<(usize, usize), NtVmError> {
    if (ty & MEM_RELEASE) != 0 && (ty & MEM_DECOMMIT) != 0 {
        return Err(NtVmError::InvalidParameter);
    }
    let mut vm = vm_lock();
    if ty & (MEM_PRESERVE_PLACEHOLDER | MEM_COALESCE_PLACEHOLDERS) != 0
        && ty != (MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)
        && ty != (MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS)
    {
        return Err(NtVmError::InvalidParameter);
    }
    if ty == (MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) {
        // A free region may be split at host-page boundaries. A private
        // replacement may only be restored in full in this implementation.
        if size == 0 {
            return Err(NtVmError::InvalidParameter);
        }
        let Some((b, a)) = vm.alloc_containing(addr) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        let Some(end) = addr.checked_add(size) else {
            return Err(NtVmError::InvalidParameter);
        };
        if end > b + a.size || a.placeholder == Placeholder::Ordinary {
            return Err(NtVmError::ConflictingAddresses);
        }
        if a.placeholder == Placeholder::Replaced {
            if addr != b || size != a.size || !addr.is_multiple_of(HOST_PAGE) {
                return Err(NtVmError::ConflictingAddresses);
            }
            // We own this entire private extent and hold the VM lock. Reset
            // the anonymous backing so a later replacement sees zero pages.
            let p = libc::mmap(addr as *mut c_void, size, libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED, -1, 0);
            if p == libc::MAP_FAILED {
                return Err(NtVmError::NoMemory);
            }
            vm.clear_tracking_in(addr, end);
            vm.allocs.insert(addr, Alloc {
                prot: PAGE_NOACCESS, write_watch: false, placeholder: Placeholder::Free, ..a
            });
            vm.set_range(addr, end, MEM_RESERVE, 0);
            return Ok((addr, size));
        }
        if size == a.size || !addr.is_multiple_of(HOST_PAGE)
            || (end != b + a.size && !end.is_multiple_of(HOST_PAGE))
        {
            return Err(NtVmError::ConflictingAddresses);
        }
        vm.allocs.remove(&b);
        if addr > b {
            vm.allocs.insert(b, Alloc { size: addr - b, ..a });
        }
        vm.allocs.insert(addr, Alloc { size, ..a });
        if end < b + a.size {
            vm.allocs.insert(end, Alloc { size: (b + a.size) - end, ..a });
        }
        vm.split(addr);
        vm.split(end);
        return Ok((addr, size));
    }
    if ty & MEM_RELEASE != 0 && ty & MEM_COALESCE_PLACEHOLDERS != 0 {
        if size == 0 {
            return Err(NtVmError::InvalidParameter);
        }
        let Some(end) = addr.checked_add(size) else {
            return Err(NtVmError::InvalidParameter);
        };
        // Check the complete range before mutating any allocation record.
        // Never manufacture a reservation from a hole, a mapped view, a
        // replaced placeholder or a partial final allocation.
        let mut next = addr;
        let mut keys = Vec::new();
        for (&base, alloc) in vm.allocs.range(addr..end) {
            if base != next || alloc.placeholder != Placeholder::Free {
                return Err(NtVmError::ConflictingAddresses);
            }
            keys.push(base);
            next = base + alloc.size;
        }
        if keys.len() < 2 || next != end {
            return Err(NtVmError::ConflictingAddresses);
        }
        let first = vm.allocs[&addr];
        for k in keys {
            vm.allocs.remove(&k);
        }
        vm.allocs.insert(addr, Alloc { size, ..first });
        vm.set_range(addr, end, MEM_RESERVE, 0);
        return Ok((addr, size));
    }
    if ty & MEM_RELEASE != 0 {
        let start = addr & !(PAGE - 1);
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        if a.kind != MEM_PRIVATE {
            return Err(NtVmError::InvalidParameter);
        }
        if size == 0 {
            if start != b {
                return Err(NtVmError::FreeVmNotAtBase);
            }
            libc::munmap(b as *mut c_void, a.size);
            vm.allocs.remove(&b);
            vm.remove_range(b, b + a.size);
            vm.clear_tracking_in(b, b + a.size);
            return Ok((b, a.size));
        }
        // mimalloc over-allocates with VirtualAlloc(MEM_RESERVE) and then trims
        // the unaligned head/tail with VirtualFree(ptr, trim_size, MEM_RELEASE)
        // before calling VirtualAlloc(aligned_ptr, seg_size, MEM_COMMIT).
        // Split the allocation record on page boundaries so the remaining middle stays valid.
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::UnableToFreeVm);
        };
        if start < b || end > b + a.size
            || (a.placeholder != Placeholder::Ordinary
                && (!start.is_multiple_of(HOST_PAGE)
                    || (end != b + a.size && !end.is_multiple_of(HOST_PAGE))))
        {
            return Err(NtVmError::UnableToFreeVm);
        }
        if libc::munmap(start as *mut c_void, end - start) != 0 {
            return Err(NtVmError::UnableToFreeVm);
        }
        vm.allocs.remove(&b);
        if start > b {
            vm.allocs.insert(b, Alloc { size: start - b, ..a });
        }
        if end < b + a.size {
            vm.allocs.insert(end, Alloc { size: (b + a.size) - end, ..a });
        }
        vm.remove_range(start, end);
        vm.clear_tracking_in(start, end);
        return Ok((start, end - start));
    }
    if ty & MEM_DECOMMIT != 0 {
        let start = addr & !(PAGE - 1);
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        if a.kind != MEM_PRIVATE || a.placeholder == Placeholder::Free {
            return Err(NtVmError::UnableToFreeVm);
        }
        let end = if size == 0 {
            if start != b {
                return Err(NtVmError::FreeVmNotAtBase);
            }
            b + a.size
        } else {
            let Some(e) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
                return Err(NtVmError::UnableToFreeVm);
            };
            if e > b + a.size {
                return Err(NtVmError::UnableToFreeVm);
            }
            e
        };
        let mut touched_partial_hpages = [0usize; 2];
        let mut touched_partial_count = 0usize;
        if end > start {
            // Always release every complete 16 KiB host page inside [start, end) via
            // `mmap(PROT_NONE, MAP_FIXED)` so physical RAM is returned immediately to
            // XNU (`phys_footprint` / iOS Jetsam), and only zero any <16 KiB unaligned
            // head/tail sub-pages so a later recommit reads zero.
            let inner_start = (start + HOST_PAGE - 1) & !(HOST_PAGE - 1);
            let inner_end = end & !(HOST_PAGE - 1);
            if inner_end > inner_start {
                let p = libc::mmap(
                    inner_start as *mut c_void,
                    inner_end - inner_start,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
                    -1,
                    0,
                );
                if p == libc::MAP_FAILED {
                    return Err(NtVmError::InvalidParameter);
                }
                if start < inner_start {
                    let _ = host_mprotect(start, inner_start - start, libc::PROT_READ | libc::PROT_WRITE);
                    std::ptr::write_bytes(start as *mut u8, 0, inner_start - start);
                    touched_partial_hpages[touched_partial_count] = start & !(HOST_PAGE - 1);
                    touched_partial_count += 1;
                }
                if inner_end < end {
                    let _ = host_mprotect(inner_end, end - inner_end, libc::PROT_READ | libc::PROT_WRITE);
                    std::ptr::write_bytes(inner_end as *mut u8, 0, end - inner_end);
                    touched_partial_hpages[touched_partial_count] = inner_end & !(HOST_PAGE - 1);
                    touched_partial_count += 1;
                }
            } else {
                // Entire range lies inside one or two partial 16 KiB host pages.
                let _ = host_mprotect(start, end - start, libc::PROT_READ | libc::PROT_WRITE);
                std::ptr::write_bytes(start as *mut u8, 0, end - start);
                let h0 = start & !(HOST_PAGE - 1);
                let h1 = (end - 1) & !(HOST_PAGE - 1);
                touched_partial_hpages[touched_partial_count] = h0;
                touched_partial_count += 1;
                if h1 != h0 {
                    touched_partial_hpages[touched_partial_count] = h1;
                    touched_partial_count += 1;
                }
            }
        }
        vm.set_range(start, end, MEM_RESERVE, 0);
        vm.clear_tracking_in(start, end);
        for &hp in &touched_partial_hpages[..touched_partial_count] {
            vm.restore_host_page_prot(hp);
            note_hpage_prot_change(hp, hp + HOST_PAGE);
        }
        let reported_size = if size == 0 { 0 } else { end - start };
        return Ok((start, reported_size));
    }
    Err(NtVmError::InvalidParameter)
}

pub unsafe fn virtual_free(addr: usize, size: usize, ty: u32) -> Result<(), u32> {
    virtual_free_detailed(addr, size, ty).map(|_| ()).map_err(NtVmError::to_win32)
}

pub(crate) unsafe fn nt_virtual_free(
    proc_: HANDLE,
    addr: usize,
    size: usize,
    ty: u32,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    let was_exec = query(addr).filter(|i| is_exec(i.protect)).map(|i| (i.base_address, i.region_size));
    let (out_base, out_size) = virtual_free_detailed(addr, size, ty)?;
    if let Some((b, s)) = was_exec {
        let end = if out_size == 0 { b + s } else { out_base.saturating_add(out_size) };
        note_code_region(out_base, end.max(out_base + PAGE));
    }
    Ok((out_base, out_size))
}

pub unsafe extern "win64" fn VirtualAlloc(addr: *mut c_void, size: usize, ty: u32, prot: u32) -> *mut c_void {
    // Placeholder flags are accepted only by the extended allocation entry points.
    if ty & (MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER) != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    match virtual_alloc(addr as usize, size, ty, prot) {
        Ok(p) => p as *mut c_void,
        Err(e) => {
            log::debug!("VirtualAlloc({addr:p}, 0x{size:x}, 0x{ty:x}, 0x{prot:x}) failed: {e}");
            crate::teb::set_last_error(e);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn VirtualAllocEx(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32, prot: u32) -> *mut c_void {
    if is_self_process_handle(proc_) {
        return VirtualAlloc(addr, size, ty, prot);
    }
    if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
        // Cross-process VM allocation requires Mach `task_for_pid` (blocked by macOS SIP/sandbox
        // without debugger entitlements). Matches Windows when the handle lacks PROCESS_VM_OPERATION.
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn VirtualAlloc2(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32, prot: u32, ext: *mut c_void, next: u32) -> *mut c_void {
    // Per Microsoft Learn (VirtualAlloc2): a NULL process handle targets the current process.
    if !proc_.is_null() && !is_self_process_handle(proc_) {
        if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
            // Cross-process VM allocation is unsupported on macOS/iOS without debugger entitlements;
            // matches Windows when the handle lacks PROCESS_VM_OPERATION.
            crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        } else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        }
        return std::ptr::null_mut();
    }
    let align = match parse_extended_alignment(ext, next) {
        Ok(a) => a,
        Err(e) => {
            crate::teb::set_last_error(e);
            return std::ptr::null_mut();
        }
    };
    match virtual_alloc_aligned(addr as usize, size, ty, prot, align) {
        Ok(p) => p as *mut c_void,
        Err(e) => {
            log::debug!("VirtualAlloc2({addr:p}, 0x{size:x}, 0x{ty:x}, 0x{prot:x}, align=0x{align:x}) failed: {e}");
            crate::teb::set_last_error(e);
            std::ptr::null_mut()
        }
    }
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c, Copyright 1997 Alexandre
// Julliard, LGPL-2.1-or-later. App allocations reject executable protection.
// On desktop, VirtualProtectFromApp shares VirtualProtect's policy, so the
// existing guest protection tracking and host W^X enforcement still apply.
pub unsafe extern "win64" fn VirtualAllocFromApp(
    addr: LPVOID, size: usize, ty: u32, prot: u32,
) -> LPVOID {
    if is_exec(prot) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    VirtualAlloc(addr, size, ty, prot)
}

pub unsafe extern "win64" fn VirtualAlloc2FromApp(
    process: HANDLE, addr: LPVOID, size: usize, ty: u32, prot: u32, ext: LPVOID, count: u32,
) -> LPVOID {
    if is_exec(prot) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    VirtualAlloc2(process, addr, size, ty, prot, ext, count)
}

pub unsafe extern "win64" fn VirtualProtectFromApp(
    addr: LPVOID, size: usize, prot: u32, old: *mut u32,
) -> BOOL {
    VirtualProtect(addr, size, prot, old)
}

pub unsafe extern "win64" fn VirtualAllocExNuma(
    process: HANDLE, addr: LPVOID, size: usize, ty: u32, prot: u32, _preferred_node: u32,
) -> LPVOID {
    // Node preference permits fallback. The entire guest is one unified node.
    VirtualAllocEx(process, addr, size, ty, prot)
}

pub unsafe extern "win64" fn GetWriteWatch(
    flags: u32,
    base: *mut c_void,
    region_size: usize,
    addresses: *mut *mut c_void,
    count: *mut usize,
    granularity: *mut u32,
) -> u32 {
    if (flags & !WRITE_WATCH_FLAG_RESET) != 0
        || base.is_null()
        || region_size == 0
        || addresses.is_null()
        || count.is_null()
        || granularity.is_null()
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let start = base as usize;
    let Some(end) = start.checked_add(region_size) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    };
    let hstart = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    // Read caller capacity BEFORE acquiring `VM` so a fault on a clean `MEM_WRITE_WATCH`
    // or `PAGE_GUARD` output buffer cannot self-deadlock on `VM`.
    let cap = std::ptr::read_unaligned(count);
    let start_page = start & !(PAGE - 1);
    let end_page = (end + PAGE - 1) & !(PAGE - 1);
    let dirty: Vec<usize> = {
        let mut vm = vm_lock();
        let Some((alloc_base, alloc)) = vm.alloc_containing(start_page) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return u32::MAX;
        };
        if !alloc.write_watch || end > alloc_base + alloc.size {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        if (flags & WRITE_WATCH_FLAG_RESET) != 0
            && vm.has_committed_sibling_outside(hstart, hend, start_page, end_page)
        {
            log::warn!(
                "GetWriteWatch(WRITE_WATCH_FLAG_RESET, {base:p}, {region_size:#x}): partial {HOST_PAGE}-byte host-page reset would discard sibling dirty pages"
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return u32::MAX;
        }
        let dirty: Vec<usize> = vm.write_watch_dirty.range(hstart..hend).take(cap).copied().collect();
        if (flags & WRITE_WATCH_FLAG_RESET) != 0 {
            // Per Microsoft Learn (GetWriteWatch): when WRITE_WATCH_FLAG_RESET is set,
            // reset only the pages whose addresses were returned in `addresses`.
            for &hp in &dirty {
                vm.write_watch_dirty.remove(&hp);
                vm.rearm_write_watch_host_page(hp);
            }
        }
        dirty
    };
    // Write guest output buffers strictly AFTER releasing `VM` so output buffers residing
    // on clean `MEM_WRITE_WATCH` or `PAGE_GUARD` pages fault cleanly without deadlocking.
    for (i, &hp) in dirty.iter().enumerate() {
        std::ptr::write_unaligned(addresses.add(i), hp as *mut c_void);
    }
    std::ptr::write_unaligned(count, dirty.len());
    std::ptr::write_unaligned(granularity, HOST_PAGE as u32);
    0
}

pub unsafe extern "win64" fn ResetWriteWatch(base: *mut c_void, region_size: usize) -> u32 {
    if base.is_null() || region_size == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let start = base as usize;
    let Some(end) = start.checked_add(region_size) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    };
    let start_page = start & !(PAGE - 1);
    let end_page = (end + PAGE - 1) & !(PAGE - 1);
    let hstart = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    let Some((alloc_base, alloc)) = vm.alloc_containing(start_page) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    };
    if !alloc.write_watch || end > alloc_base + alloc.size {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    if vm.has_committed_sibling_outside(hstart, hend, start_page, end_page) {
        log::warn!(
            "ResetWriteWatch({base:p}, {region_size:#x}): partial {HOST_PAGE}-byte host-page reset would discard sibling dirty pages"
        );
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return u32::MAX;
    }
    let dirty: Vec<usize> = vm.write_watch_dirty.range(hstart..hend).copied().collect();
    for hp in dirty {
        vm.write_watch_dirty.remove(&hp);
        vm.rearm_write_watch_host_page(hp);
    }
    0
}

pub unsafe extern "win64" fn VirtualFree(addr: *mut c_void, size: usize, ty: u32) -> BOOL {
    let was_exec = query(addr as usize).filter(|i| is_exec(i.protect)).map(|i| (i.base_address, i.region_size));
    match virtual_free(addr as usize, size, ty) {
        Ok(()) => {
            if let Some((b, s)) = was_exec {
                let end = if size == 0 { b + s } else { (addr as usize + size + PAGE - 1) & !(PAGE - 1) };
                note_code_region(addr as usize & !(PAGE - 1), end.max(addr as usize + PAGE));
            }
            TRUE
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn VirtualFreeEx(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32) -> BOOL {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    VirtualFree(addr, size, ty)
}

fn memdiag() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("AW2_MEMDIAG").is_ok_and(|s| s.trim() == "1"))
}

fn memdiag_log(args: std::fmt::Arguments) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n <= 200 || n.is_power_of_two() {
        log::warn!("memdiag #{n}: {args}");
    }
}

static RECENT_HPAGE_PROT: [std::sync::atomic::AtomicUsize; 512] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 512];

fn note_hpage_prot_change(start: usize, end: usize) {
    let mut hp = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    while hp < hend {
        RECENT_HPAGE_PROT[(hp >> 14) & 511].store(hp, std::sync::atomic::Ordering::Release);
        hp += HOST_PAGE;
    }
}

/// True if `VirtualProtect` recently transitioned protection involving `PAGE_NOACCESS` /
/// `PAGE_GUARD` on the 16 KiB host page containing `hpage`.
pub fn hpage_had_prot_change(hpage: usize) -> bool {
    let aligned = hpage & !(HOST_PAGE - 1);
    RECENT_HPAGE_PROT[(aligned >> 14) & 511].load(std::sync::atomic::Ordering::Acquire) == aligned
}

unsafe fn virtual_protect_detailed(
    addr: *mut c_void,
    size: usize,
    prot: u32,
    old: *mut u32,
) -> Result<(usize, usize), NtVmError> {
    if old.is_null() {
        return Err(NtVmError::AccessViolation);
    }
    if size == 0 {
        return Err(NtVmError::InvalidParameter);
    }
    if validate_page_prot(prot).is_err() {
        return Err(NtVmError::InvalidPageProtection);
    }
    let start = addr as usize & !(PAGE - 1);
    let Some(last) = (addr as usize).checked_add(size - 1).filter(|&v| v <= usize::MAX - HOST_PAGE) else {
        return Err(NtVmError::InvalidParameter);
    };
    let end = (last & !(PAGE - 1)) + PAGE;
    let mut prev = query(start).map(|i| i.protect).unwrap_or(PAGE_READWRITE);
    if memdiag() && (prot | prev) & 0xF0 != 0 {
        memdiag_log(format_args!("VirtualProtect({addr:p}, {size:#x}, {prot:#x}) prev={prev:#x}"));
    }
    let mut deferred_noaccess_sibling = false;
    let mprotect_rc = {
        let mut vm = vm_lock();
        let tracked = vm.alloc_containing(start);
        let write_watch = tracked.is_some_and(|(_, a)| a.write_watch);
        if let Some((base, alloc)) = tracked {
            let first = vm.segs.range(..=start).next_back().map(|(_, s)| s);
            if end > base + alloc.size
                || !first.is_some_and(|s| s.end > start && s.state == MEM_COMMIT)
                || vm.segs.range(start..end).any(|(_, s)| s.state != MEM_COMMIT)
            {
                return Err(NtVmError::NotCommitted);
            }
            prev = first.unwrap().prot;
        }
        // On 16 KiB host pages (Apple Silicon), if a sub-host-page non-writable
        // VirtualProtect (e.g. PAGE_EXECUTE_READ after decrypting one 4 KiB page)
        // still shares its 16 KiB hardware page with another PAGE_NOACCESS / PAGE_GUARD
        // 4 KiB sub-page, keep the host page PROT_NONE until all sibling sub-pages are
        // unlocked so other threads cannot race into still-encrypted siblings.
        let is_writable = is_writable_prot(prot);
        if HOST_PAGE > PAGE && !is_writable && prot != PAGE_NOACCESS && (prot & PAGE_GUARD) == 0 && (end - start) < HOST_PAGE {
            let hbase = start & !(HOST_PAGE - 1);
            let mut sub = hbase;
            while sub < hbase + HOST_PAGE {
                if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                    if !(start..end).contains(&sub) && sub < seg.end && seg.state == MEM_COMMIT && (seg.prot == PAGE_NOACCESS || (seg.prot & PAGE_GUARD) != 0) {
                        deferred_noaccess_sibling = true;
                        break;
                    }
                }
                sub += PAGE;
            }
        }
        if prev == PAGE_NOACCESS
            || (prev & PAGE_GUARD) != 0
            || prot == PAGE_NOACCESS
            || (prot & PAGE_GUARD) != 0
            || deferred_noaccess_sibling
        {
            note_hpage_prot_change(start, end);
        }
        // Keep `host_mprotect` serialized under `VM` so concurrent VirtualProtect calls
        // on sibling 4 KiB sub-pages within one 16 KiB host page cannot apply out of order.
        let rc = if deferred_noaccess_sibling {
            host_mprotect(start, end - start, libc::PROT_NONE)
        } else {
            apply_range_host_prot(&vm, start, end, prot, write_watch)
        };
        if rc == 0 && tracked.is_some() {
            vm.set_range(start, end, MEM_COMMIT, prot);
        }
        rc
    };
    if mprotect_rc != 0 {
        return Err(NtVmError::ConflictingAddresses);
    }
    old.write_unaligned(if prev == 0 { PAGE_NOACCESS } else { prev });
    if is_exec(prot) || is_exec(prev) {
        note_code_region(start, end);
    }
    Ok((start, end - start))
}

pub(crate) unsafe fn nt_virtual_protect(
    proc_: HANDLE,
    addr: *mut c_void,
    size: usize,
    prot: u32,
    old: *mut u32,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    virtual_protect_detailed(addr, size, prot, old)
}

pub unsafe extern "win64" fn VirtualProtect(addr: *mut c_void, size: usize, prot: u32, old: *mut u32) -> BOOL {
    if old.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match virtual_protect_detailed(addr, size, prot, old) {
        Ok(_) => TRUE,
        Err(e) => {
            crate::teb::set_last_error(e.to_win32());
            FALSE
        }
    }
}

/// Ensure the 16 KiB host page containing `addr` has at least `PROT_READ`
/// (fallback when a sibling 4 KiB sub-page is permanently `PAGE_NOACCESS`).
pub unsafe fn ensure_host_page_readable(addr: usize) {
    let _ = host_mprotect(addr, PAGE, libc::PROT_READ);
}

/// Run `f` while holding the global `VM` mutex so concurrent `VirtualProtect` /
/// `VirtualAlloc` / `VirtualFree` / `consume_guard_page` calls cannot race with
/// temporary host-page freezing during cross-page atomic emulation.
pub unsafe fn with_vm_lock<R>(f: impl FnOnce() -> R) -> R {
    let _vm = vm_lock();
    f()
}

pub unsafe extern "win64" fn VirtualProtectEx(proc_: HANDLE, addr: *mut c_void, size: usize, prot: u32, old: *mut u32) -> BOOL {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    VirtualProtect(addr, size, prot, old)
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct MemoryBasicInformation {
    pub base_address: usize,
    pub allocation_base: usize,
    pub allocation_protect: u32,
    pub partition_id: u16,
    pub _pad: u16,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub ty: u32,
    pub _pad2: u32,
}

pub fn query(addr: usize) -> Option<MemoryBasicInformation> {
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    if let Some((b, a)) = vm.alloc_containing(page) {
        let (&s, seg) = vm.segs.range(..=page).next_back()?;
        let _ = s;
        // Extend over following contiguous segments with identical state/protection.
        let mut end = seg.end;
        for (&ns, n) in vm.segs.range(seg.end..b + a.size) {
            if ns == end && n.state == seg.state && n.prot == seg.prot {
                end = n.end;
            } else {
                break;
            }
        }
        return Some(MemoryBasicInformation {
            base_address: page,
            allocation_base: b,
            allocation_protect: a.prot,
            partition_id: 0,
            _pad: 0,
            region_size: end - page,
            state: seg.state,
            protect: if seg.state == MEM_COMMIT { seg.prot } else { 0 },
            ty: a.kind,
            _pad2: 0,
        });
    }
    drop(vm);
    // Thread stacks: report the whole stack as one committed region.
    for t in crate::thread::all_tebs().into_iter().chain(std::iter::once(crate::teb::current_raw())) {
        if t.is_null() {
            continue;
        }
        let (lo, hi): (usize, usize) = unsafe {
            (crate::teb::field(t, crate::teb::off::DEALLOCATION_STACK), crate::teb::field(t, crate::teb::off::STACK_BASE))
        };
        if page >= lo && page < hi {
            return Some(MemoryBasicInformation {
                base_address: page,
                allocation_base: lo,
                allocation_protect: PAGE_READWRITE,
                partition_id: 0,
                _pad: 0,
                region_size: hi - page,
                state: MEM_COMMIT,
                protect: PAGE_READWRITE,
                ty: MEM_PRIVATE,
                _pad2: 0,
            });
        }
    }
    host_query(page)
}

#[repr(C, packed(4))]
struct VmRegionBasicInfo64 {
    protection: i32,
    max_protection: i32,
    inheritance: u32,
    shared: u32,
    reserved: u32,
    offset: u64,
    behavior: i32,
    user_wired_count: u16,
}
const VM_REGION_BASIC_INFO_64: i32 = 9;
extern "C" {
    fn mach_vm_region(
        task: libc::mach_port_t,
        address: *mut u64,
        size: *mut u64,
        flavor: i32,
        info: *mut i32,
        count: *mut u32,
        object_name: *mut libc::mach_port_t,
    ) -> i32;
}

/// Fallback for host-owned memory (malloc heap, host libraries): ask Mach.
fn host_query(page: usize) -> Option<MemoryBasicInformation> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
    }
    unsafe {
        let mut address: u64 = page as u64;
        let mut size: u64 = 0;
        let mut info: VmRegionBasicInfo64 = std::mem::zeroed();
        let mut count = (std::mem::size_of::<VmRegionBasicInfo64>() / 4) as u32;
        let mut obj: libc::mach_port_t = 0;
        let task = mach_task_self_;
        let rc = mach_vm_region(
            task,
            &mut address,
            &mut size,
            VM_REGION_BASIC_INFO_64,
            &mut info as *mut _ as *mut i32,
            &mut count,
            &mut obj,
        );
        if rc != 0 {
            return None;
        }
        if address as usize > page {
            // Free gap before the next region.
            return Some(MemoryBasicInformation {
                base_address: page,
                allocation_base: 0,
                allocation_protect: 0,
                partition_id: 0,
                _pad: 0,
                region_size: address as usize - page,
                state: MEM_FREE,
                protect: PAGE_NOACCESS,
                ty: 0,
                _pad2: 0,
            });
        }
        let p = info.protection;
        let prot = match (p & 1 != 0, p & 2 != 0, p & 4 != 0) {
            (_, _, true) if p & 2 != 0 => PAGE_EXECUTE_READWRITE,
            (_, _, true) => PAGE_EXECUTE_READ,
            (_, true, _) => PAGE_READWRITE,
            (true, _, _) => PAGE_READONLY,
            _ => PAGE_NOACCESS,
        };
        Some(MemoryBasicInformation {
            base_address: page,
            allocation_base: address as usize,
            allocation_protect: prot,
            partition_id: 0,
            _pad: 0,
            region_size: (address + size) as usize - page,
            state: MEM_COMMIT,
            protect: prot,
            ty: MEM_PRIVATE,
            _pad2: 0,
        })
    }
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c and dlls/ntdll/unix/virtual.c
// (get_memory_region_info), Copyright 1997, 2002, 2020 Alexandre Julliard,
// LGPL-2.1-or-later. The Win32 structure is the 32-byte prefix of the native
// 48-byte MEMORY_REGION_INFORMATION. Win7 callers also pass the 24-byte prefix.
#[repr(C)]
struct RegionInfo {
    base: usize,
    protection: u32,
    flags: u32,
    size: usize,
    commit: usize,
}

fn region_information(addr: usize) -> Option<RegionInfo> {
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    if let Some((base, allocation)) = vm.alloc_containing(page) {
        let end = base.checked_add(allocation.size)?;
        // A mapped view charges private commit only for copy-on-write pages.
        // Protection changes inside a reservation do not split the region.
        let mut commit = 0;
        for (&start, seg) in vm.segs.range(base..end) {
            if seg.state == MEM_COMMIT
                && (allocation.kind == MEM_PRIVATE
                    || matches!(seg.prot & 0xff, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY))
            {
                commit += seg.end.min(end).saturating_sub(start);
            }
        }
        return Some(RegionInfo {
            base,
            protection: allocation.prot,
            // Wine ntdll/tests/virtual.c expects zero RegionType bits for
            // private reservations and pagefile mappings.
            flags: 0,
            size: allocation.size.checked_next_multiple_of(PAGE)?,
            commit: commit.checked_next_multiple_of(PAGE)?,
        });
    }
    drop(vm);
    // Use the same stack and host-heap boundaries as VirtualQuery.
    let info = query(page)?;
    if info.state == MEM_FREE || info.allocation_base == 0 {
        return None;
    }
    let size = info
        .base_address
        .checked_sub(info.allocation_base)?
        .checked_add(info.region_size)?;
    Some(RegionInfo {
        base: info.allocation_base,
        protection: info.allocation_protect,
        flags: 0,
        size,
        commit: if info.state == MEM_COMMIT { size } else { 0 },
    })
}

pub unsafe extern "win64" fn QueryVirtualMemoryInformation(
    process: HANDLE,
    addr: *const c_void,
    class: u32,
    out: LPVOID,
    len: usize,
    returned: *mut usize,
) -> BOOL {
    if class != 0 {
        return FALSE;
    } // MemoryRegionInfo is the only supported class.
    if len < 24 {
        crate::teb::set_last_error(err::ERROR_BAD_LENGTH);
        return FALSE;
    }
    if let Err(e) = check_vm_process_handle(process) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    if out.is_null() {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let Some(region) = region_information(addr as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    };
    let count = if len >= std::mem::size_of::<RegionInfo>() {
        32
    } else {
        24
    };
    std::ptr::copy_nonoverlapping(
        std::ptr::addr_of!(region).cast::<u8>(),
        out.cast::<u8>(),
        count,
    );
    if !returned.is_null() {
        // NtQueryVirtualMemory reports the size including PartitionId and
        // NodePreference even when the caller requested an older prefix.
        returned.write_unaligned(48);
    }
    TRUE
}

pub unsafe extern "win64" fn VirtualQuery(addr: *const c_void, out: *mut MemoryBasicInformation, len: usize) -> usize {
    if out.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if len < std::mem::size_of::<MemoryBasicInformation>() {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    match query(addr as usize) {
        Some(i) => {
            std::ptr::write_unaligned(out, i);
            std::mem::size_of::<MemoryBasicInformation>()
        }
        None => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn VirtualQueryEx(proc_: HANDLE, addr: *const c_void, out: *mut MemoryBasicInformation, len: usize) -> usize {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return 0;
    }
    VirtualQuery(addr, out, len)
}

fn is_self_process_handle(h: HANDLE) -> bool {
    h == crate::handles::CURRENT_PROCESS
        || crate::handles::get_as::<crate::kernel32::process::ProcessObj>(h).is_some()
}

pub unsafe extern "win64" fn ReadProcessMemory(
    proc_: HANDLE,
    base_addr: *const c_void,
    buf: *mut c_void,
    size: usize,
    bytes_read: *mut usize,
) -> BOOL {
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, 0);
    }
    if !is_self_process_handle(proc_) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if buf.is_null() && size > 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if size == 0 {
        return TRUE;
    }
    let addr = base_addr as usize;
    // Handle KUSER_SHARED_DATA shadow page reads on Apple Silicon.
    const KUSER_BASE: usize = 0x7FFE_0000;
    const KUSER_END: usize = 0x7FFE_1000;
    if addr >= KUSER_BASE && addr.saturating_add(size) <= KUSER_END {
        let shadow = crate::teb::kuser_shadow_page();
        std::ptr::copy_nonoverlapping(shadow.add(addr - KUSER_BASE), buf as *mut u8, size);
        if !bytes_read.is_null() {
            std::ptr::write_unaligned(bytes_read, size);
        }
        return TRUE;
    }
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_read_overwrite(task: u32, addr: u64, size: u64, data: u64, outsize: *mut u64) -> i32;
    }
    let mut got: u64 = 0;
    let kr = mach_vm_read_overwrite(mach_task_self_, addr as u64, size as u64, buf as u64, &mut got);
    if kr != 0 {
        crate::teb::set_last_error(err::ERROR_PARTIAL_COPY);
        return FALSE;
    }
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, got as usize);
    }
    TRUE
}

pub unsafe extern "win64" fn WriteProcessMemory(
    proc_: HANDLE,
    base_addr: *mut c_void,
    buf: *const c_void,
    size: usize,
    bytes_written: *mut usize,
) -> BOOL {
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, 0);
    }
    if !is_self_process_handle(proc_) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if (base_addr.is_null() || buf.is_null()) && size > 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if size == 0 {
        return TRUE;
    }
    std::ptr::copy_nonoverlapping(buf as *const u8, base_addr as *mut u8, size);
    let _ = FlushInstructionCache(proc_, base_addr, size);
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, size);
    }
    TRUE
}

pub unsafe extern "win64" fn VirtualLock(_a: *mut c_void, _s: usize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn VirtualUnlock(_a: *mut c_void, _s: usize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn FlushInstructionCache(_p: HANDLE, a: *const c_void, s: usize) -> BOOL {
    if !a.is_null() && s > 0 {
        let start = (a as usize) & !(PAGE - 1);
        let end = ((a as usize).saturating_add(s) + PAGE - 1) & !(PAGE - 1);
        note_code_region(start, end);
    }
    TRUE
}

pub unsafe extern "win64" fn FlushProcessWriteBuffers() {
    // Issue a real process-wide IPI/serialization barrier across every active thread in
    // this task. On Darwin, `thread_suspend` invokes XNU `thread_wait`, delivering a
    // cross-CPU AST/IPI to any core running that thread and waiting until it leaves
    // userspace (full hardware memory barrier + pipeline serialization) before we
    // immediately resume it. Serializing callers with `FLUSH_LOCK` prevents mutual
    // suspension, and zero heap allocations occur between suspend and resume.
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    #[cfg(target_vendor = "apple")]
    {
        static FLUSH_LOCK: Mutex<()> = Mutex::new(());
        let _g = crate::thread::defer_lock(&FLUSH_LOCK);
        extern "C" {
            static mach_task_self_: libc::mach_port_t;
            fn mach_thread_self() -> libc::mach_port_t;
            fn task_threads(
                target_task: libc::mach_port_t,
                act_list: *mut *mut libc::mach_port_t,
                act_list_cnt: *mut u32,
            ) -> i32;
            fn thread_suspend(target_act: libc::mach_port_t) -> i32;
            fn thread_resume(target_act: libc::mach_port_t) -> i32;
            fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
            fn mach_vm_deallocate(task: libc::mach_port_t, address: u64, size: u64) -> i32;
        }
        let task = mach_task_self_;
        let me = mach_thread_self();
        let mut list: *mut libc::mach_port_t = std::ptr::null_mut();
        let mut count: u32 = 0;
        if task_threads(task, &mut list, &mut count) == 0 && !list.is_null() {
            for i in 0..count as usize {
                let port = *list.add(i);
                if port != me && thread_suspend(port) == 0 {
                    let _ = thread_resume(port);
                }
                let _ = mach_port_deallocate(task, port);
            }
            let bytes = (count as u64) * (std::mem::size_of::<libc::mach_port_t>() as u64);
            let _ = mach_vm_deallocate(task, list as u64, bytes);
        }
        let _ = mach_port_deallocate(task, me);
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

pub unsafe extern "win64" fn PrefetchVirtualMemory(_p: HANDLE, _n: usize, _e: *mut c_void, _f: u32) -> BOOL {
    TRUE
}

/// Release only the complete host pages lying entirely inside `[addr, addr + size)`.
///
/// Windows discards at 4 KB granularity but Apple Silicon host pages are 16 KB, and the kernel
/// rounds an `madvise` range outward to whole host pages. Using `MADV_FREE_REUSABLE` (7 on
/// Darwin) immediately deducts reclaimed pages from XNU's `phys_footprint` ledger (critical
/// for staying under iOS Jetsam limits), falling back to `MADV_FREE` if rejected.
unsafe fn discard_host_pages(addr: usize, size: usize) {
    const MADV_FREE_REUSABLE: i32 = 7;
    let start = (addr + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let end = (addr + size) & !(HOST_PAGE - 1);
    if end > start {
        if libc::madvise(start as *mut c_void, end - start, MADV_FREE_REUSABLE) != 0 {
            libc::madvise(start as *mut c_void, end - start, libc::MADV_FREE);
        }
    }
}

pub unsafe extern "win64" fn DiscardVirtualMemory(a: *mut c_void, s: usize) -> u32 {
    if memdiag() {
        memdiag_log(format_args!("DiscardVirtualMemory({a:p}, {s:#x})"));
    }
    discard_host_pages(a as usize, s);
    0
}

pub unsafe extern "win64" fn OfferVirtualMemory(_a: *mut c_void, _s: usize, _p: u32) -> u32 {
    0
}

pub unsafe extern "win64" fn ReclaimVirtualMemory(_a: *const c_void, _s: usize) -> u32 {
    0
}

// ---------------------------------------------------------------------------
// Heaps
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetProcessHeap() -> HANDLE {
    heap::process_heap()
}

pub unsafe extern "win64" fn GetProcessHeaps(n: u32, out: *mut HANDLE) -> u32 {
    let all = heap::all_heaps();
    if !out.is_null() && (n as usize) >= all.len() {
        for (i, &h) in all.iter().enumerate() {
            std::ptr::write_unaligned(out.add(i), h);
        }
    }
    all.len() as u32
}

pub unsafe extern "win64" fn HeapCreate(_opts: u32, _init: usize, _max: usize) -> HANDLE {
    heap::create_heap()
}

pub unsafe extern "win64" fn HeapDestroy(h: HANDLE) -> BOOL {
    if heap::destroy_heap(h) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn HeapAlloc(h: HANDLE, flags: u32, size: usize) -> *mut c_void {
    let p = heap::alloc_in(h, size, flags & heap::HEAP_ZERO_MEMORY != 0);
    if p.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    p
}

pub unsafe extern "win64" fn HeapFree(_h: HANDLE, _flags: u32, p: *mut c_void) -> BOOL {
    if heap::free(p) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

pub unsafe extern "win64" fn HeapReAlloc(_h: HANDLE, flags: u32, p: *mut c_void, size: usize) -> *mut c_void {
    let r = heap::realloc(p, size, flags & heap::HEAP_ZERO_MEMORY != 0, flags & heap::HEAP_REALLOC_IN_PLACE_ONLY != 0);
    if r.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    r
}

pub unsafe extern "win64" fn HeapSize(_h: HANDLE, _flags: u32, p: *const c_void) -> usize {
    heap::size(p as *mut c_void).unwrap_or(usize::MAX)
}

pub unsafe extern "win64" fn HeapValidate(_h: HANDLE, _f: u32, p: *const c_void) -> BOOL {
    if p.is_null() {
        TRUE
    } else {
        heap::is_ours(p as *mut c_void) as BOOL
    }
}

pub unsafe extern "win64" fn HeapCompact(_h: HANDLE, _f: u32) -> usize {
    0x10_0000
}

pub unsafe extern "win64" fn HeapLock(_h: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn HeapUnlock(_h: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn HeapWalk(h: HANDLE, entry: *mut c_void) -> BOOL {
    if entry.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // PROCESS_HEAP_ENTRY (x64, 40 bytes):
    // +0 lpData(*mut c_void), +8 cbData(u32), +12 cbOverhead(u8),
    // +13 iRegionIndex(u8), +14 wFlags(u16; 0x0004 = PROCESS_HEAP_ENTRY_BUSY)
    let prev = std::ptr::read_unaligned(entry as *const *const c_void);
    match heap::walk_next(h, prev) {
        Some((ptr, sz)) => {
            let p = entry as *mut u8;
            std::ptr::write_bytes(p, 0, 40);
            std::ptr::write_unaligned(p as *mut *mut c_void, ptr);
            std::ptr::write_unaligned(p.add(8) as *mut u32, sz.min(u32::MAX as usize) as u32);
            std::ptr::write_unaligned(p.add(12), 16u8);
            std::ptr::write_unaligned(p.add(13), 0u8);
            std::ptr::write_unaligned(p.add(14) as *mut u16, 0x0004u16); // PROCESS_HEAP_ENTRY_BUSY
            TRUE
        }
        None => {
            crate::teb::set_last_error(err::ERROR_NO_MORE_ITEMS);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn HeapSetInformation(_h: HANDLE, _c: u32, _i: *mut c_void, _l: usize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn HeapQueryInformation(_h: HANDLE, class: u32, info: *mut c_void, len: usize, ret: *mut usize) -> BOOL {
    if class == 0 {
        // HeapCompatibilityInformation: 2 = low-fragmentation heap
        if !ret.is_null() {
            *ret = 4;
        }
        if len < 4 || info.is_null() {
            crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
        *(info as *mut u32) = 2;
        return TRUE;
    }
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

// Local and global memory share a heap. Semantics and the guest-visible slot
// layout follow Wine 12.0-rc2 dlls/kernelbase/memory.c (Copyright 1997
// Alexandre Julliard) and dlls/kernel32/heap.c (Copyright 1995, 1996 Alexandre
// Julliard, 1996 Huw Davies, 1998 Ulrich Weigand), LGPL-2.1-or-later.
const LMEM_MOVEABLE: u32 = 0x2;
const LMEM_ZEROINIT: u32 = 0x40;
const LMEM_MODIFY: u32 = 0x80;
const LMEM_DISCARDABLE: u32 = 0xf00;
const GMEM_DISCARDABLE: u32 = 0x100;
const GMEM_DDESHARE: u32 = 0x2000;
const GMEM_DISCARDED: u32 = 0x4000;
const GMEM_INVALID_HANDLE: u32 = 0x8000;
const ERROR_DISCARDED: u32 = 157;
const ERROR_NOT_LOCKED: u32 = 158;

// Some callers inspect the handle directly. Its address points at the second
// word in a 16-byte entry and stays fixed across reallocations. Never take
// ownership of a pointer read from a guest-writable slot.
#[repr(C, align(16))]
struct GlobalSlot {
    state: std::sync::atomic::AtomicUsize,
    data: std::sync::atomic::AtomicUsize,
}

static GLOBAL_SLOTS: [GlobalSlot; 0x10000] = [const {
    GlobalSlot {
        state: std::sync::atomic::AtomicUsize::new(0),
        data: std::sync::atomic::AtomicUsize::new(0),
    }
}; 0x10000];

#[derive(Clone, Copy)]
struct MovableBlock {
    data: usize,
    flags: u32,
    locks: u8,
}

impl MovableBlock {
    fn publish(self, index: usize) {
        use std::sync::atomic::Ordering::Release;
        let mut state = 3 | ((self.locks as usize) << 16); // USED | MOVEABLE
        if self.flags & GMEM_DISCARDABLE != 0 {
            state |= 4;
        }
        if self.data == 0 {
            state |= 8;
        }
        if self.flags & GMEM_DDESHARE != 0 {
            state |= 0x8000;
        }
        GLOBAL_SLOTS[index].data.store(self.data, Release);
        GLOBAL_SLOTS[index].state.store(state, Release);
    }
}

struct MovableTable {
    entries: Vec<Option<MovableBlock>>,
    free: Vec<usize>,
    by_data: BTreeMap<usize, usize>,
}

static MOVABLE: Mutex<MovableTable> = Mutex::new(MovableTable {
    entries: Vec::new(),
    free: Vec::new(),
    by_data: BTreeMap::new(),
});

fn slot_handle(index: usize) -> HANDLE {
    GLOBAL_SLOTS[index].data.as_ptr().cast()
}

impl MovableTable {
    fn index(&self, handle: HANDLE) -> Option<usize> {
        let offset = (handle as usize).checked_sub(slot_handle(0) as usize)?;
        let index = offset / std::mem::size_of::<GlobalSlot>();
        self.entries.get(index)?.as_ref()?;
        (slot_handle(index) == handle).then_some(index)
    }

    fn insert(&mut self, data: HANDLE, flags: u32, global: bool) -> HANDLE {
        let index = if let Some(index) = self.free.pop() {
            index
        } else if self.entries.len() < GLOBAL_SLOTS.len() {
            self.entries.push(None);
            self.entries.len() - 1
        } else {
            return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
        };
        let mut attrs = if global { flags & GMEM_DDESHARE } else { 0 };
        if flags & LMEM_DISCARDABLE != 0 {
            attrs |= GMEM_DISCARDABLE;
        }
        let block = MovableBlock {
            data: data as usize,
            flags: attrs,
            locks: 0,
        };
        self.entries[index] = Some(block);
        if !data.is_null() {
            self.by_data.insert(data as usize, index);
        }
        block.publish(index);
        slot_handle(index)
    }
}

fn memory_error(error: u32) -> HANDLE {
    crate::teb::set_last_error(error);
    std::ptr::null_mut()
}

/// Recognize a live memory object, including zero-sized HGLOBALs.
pub(crate) unsafe fn is_global_handle(handle: HANDLE) -> bool {
    let table = crate::thread::defer_lock(&MOVABLE);
    table.index(handle).is_some() || heap::is_ours(handle)
}

unsafe fn local_alloc(flags: u32, size: usize, global: bool) -> HANDLE {
    let movable = flags & LMEM_MOVEABLE != 0;
    let data = if movable && size == 0 {
        std::ptr::null_mut()
    } else {
        let len = if global && size == 0 { 1 } else { size };
        let ptr = heap::alloc(len, flags & LMEM_ZEROINIT != 0);
        if ptr.is_null() {
            return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        ptr
    };
    if !movable {
        return data;
    }
    let handle = crate::thread::defer_lock(&MOVABLE).insert(data, flags, global);
    if handle.is_null() {
        heap::free(data);
    }
    handle
}

pub unsafe extern "win64" fn LocalAlloc(flags: u32, size: usize) -> HANDLE {
    local_alloc(flags, size, false)
}

pub unsafe extern "win64" fn GlobalAlloc(flags: u32, size: usize) -> HANDLE {
    local_alloc(flags, size, true)
}

pub unsafe extern "win64" fn LocalFree(handle: HANDLE) -> HANDLE {
    use std::sync::atomic::Ordering::Release;
    if handle.is_null() {
        return handle;
    }
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let data = table.entries[index].unwrap().data;
        if heap::free(data as HANDLE) {
            table.by_data.remove(&data);
            table.entries[index] = None;
            table.free.push(index);
            GLOBAL_SLOTS[index].data.store(0, Release);
            GLOBAL_SLOTS[index].state.store(0, Release);
            return std::ptr::null_mut();
        }
    } else if !table.by_data.contains_key(&(handle as usize))
        && heap::is_ours(handle)
        && heap::free(handle)
    {
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    handle
}

pub unsafe extern "win64" fn GlobalFree(handle: HANDLE) -> HANDLE {
    LocalFree(handle)
}

unsafe fn local_realloc(handle: HANDLE, size: usize, flags: u32, global: bool) -> HANDLE {
    let mut table = crate::thread::defer_lock(&MOVABLE);
    let movable = flags & LMEM_MOVEABLE != 0;
    let zero = flags & LMEM_ZEROINIT != 0;
    let Some(index) = table.index(handle) else {
        if table.by_data.contains_key(&(handle as usize)) || !heap::is_ours(handle) {
            return memory_error(err::ERROR_INVALID_HANDLE);
        }
        if flags & LMEM_MODIFY != 0 {
            // Only GlobalReAlloc can convert a fixed allocation in place.
            return if global && movable {
                table.insert(handle, flags, false)
            } else {
                handle
            };
        }
        if flags & LMEM_DISCARDABLE != 0 {
            return memory_error(err::ERROR_INVALID_PARAMETER);
        }
        let data = heap::realloc(handle, size, zero, !movable);
        if data.is_null() {
            return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        return data;
    };
    let mut block = table.entries[index].unwrap();
    if flags & LMEM_MODIFY != 0 {
        if flags & LMEM_DISCARDABLE != 0 {
            block.flags |= GMEM_DISCARDABLE;
        }
    } else {
        if global && block.locks != 0 && (size == 0 || flags & GMEM_DISCARDABLE != 0) {
            // Like GlobalReAlloc in kernel32/heap.c, leave last error untouched.
            return std::ptr::null_mut();
        }
        if flags & LMEM_DISCARDABLE != 0 {
            return memory_error(err::ERROR_INVALID_PARAMETER);
        }
        let data = if size == 0 {
            if !movable || block.locks != 0 {
                return memory_error(err::ERROR_INVALID_PARAMETER);
            }
            if !heap::free(block.data as HANDLE) {
                return memory_error(err::ERROR_INVALID_HANDLE);
            }
            std::ptr::null_mut()
        } else {
            let data = heap::realloc(
                block.data as HANDLE,
                size,
                zero,
                block.locks != 0 && !movable,
            );
            if data.is_null() {
                return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            data
        };
        table.by_data.remove(&block.data);
        block.data = data as usize;
        if !data.is_null() {
            table.by_data.insert(block.data, index);
        }
    }
    table.entries[index] = Some(block);
    block.publish(index);
    handle
}

pub unsafe extern "win64" fn LocalReAlloc(handle: HANDLE, size: usize, flags: u32) -> HANDLE {
    local_realloc(handle, size, flags, false)
}

pub unsafe extern "win64" fn GlobalReAlloc(handle: HANDLE, size: usize, flags: u32) -> HANDLE {
    local_realloc(handle, size, flags, true)
}

pub unsafe extern "win64" fn LocalLock(handle: HANDLE) -> LPVOID {
    if handle.is_null() {
        return handle;
    }
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].as_mut().unwrap();
        if block.data == 0 {
            return memory_error(ERROR_DISCARDED);
        }
        block.locks = block.locks.saturating_add(1);
        block.publish(index);
        return block.data as LPVOID;
    }
    if heap::is_ours(handle) {
        return handle;
    }
    memory_error(err::ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn GlobalLock(handle: HANDLE) -> LPVOID {
    LocalLock(handle)
}

unsafe fn local_unlock(handle: HANDLE, global: bool) -> BOOL {
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].as_mut().unwrap();
        if block.locks != 0 {
            block.locks -= 1;
            block.publish(index);
            if block.locks != 0 {
                return TRUE;
            }
            crate::teb::set_last_error(0);
            return FALSE;
        }
    } else if !heap::is_ours(handle) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    } else if global {
        return TRUE;
    }
    crate::teb::set_last_error(ERROR_NOT_LOCKED);
    FALSE
}

pub unsafe extern "win64" fn LocalUnlock(handle: HANDLE) -> BOOL {
    local_unlock(handle, false)
}

pub unsafe extern "win64" fn GlobalUnlock(handle: HANDLE) -> BOOL {
    local_unlock(handle, true)
}

pub unsafe extern "win64" fn LocalSize(handle: HANDLE) -> usize {
    let table = crate::thread::defer_lock(&MOVABLE);
    let ptr = if let Some(index) = table.index(handle) {
        let data = table.entries[index].unwrap().data;
        if data == 0 {
            return 0;
        }
        data as HANDLE
    } else {
        handle
    };
    heap::size(ptr).unwrap_or_else(|| {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        0
    })
}

pub unsafe extern "win64" fn GlobalSize(handle: HANDLE) -> usize {
    LocalSize(handle)
}

pub unsafe extern "win64" fn LocalHandle(ptr: *const c_void) -> HANDLE {
    if ptr.is_null() {
        return memory_error(err::ERROR_INVALID_PARAMETER);
    }
    let table = crate::thread::defer_lock(&MOVABLE);
    if let Some(&index) = table.by_data.get(&(ptr as usize)) {
        return slot_handle(index);
    }
    if heap::is_ours(ptr.cast_mut()) {
        return ptr.cast_mut();
    }
    memory_error(err::ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn GlobalHandle(ptr: *const c_void) -> HANDLE {
    LocalHandle(ptr)
}

pub unsafe extern "win64" fn GlobalFlags(handle: HANDLE) -> u32 {
    let table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].unwrap();
        let state = if block.data == 0 { GMEM_DISCARDED } else { 0 };
        return block.flags | state | block.locks as u32;
    }
    if heap::is_ours(handle) {
        return 0;
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    GMEM_INVALID_HANDLE
}

pub unsafe extern "win64" fn LocalFlags(handle: HANDLE) -> u32 {
    let flags = GlobalFlags(handle);
    if flags & GMEM_DISCARDABLE != 0 {
        flags | LMEM_DISCARDABLE
    } else {
        flags
    }
}

pub unsafe extern "win64" fn GlobalWire(handle: HANDLE) -> LPVOID {
    GlobalLock(handle)
}

pub unsafe extern "win64" fn GlobalUnWire(handle: HANDLE) -> BOOL {
    GlobalUnlock(handle)
}

pub unsafe extern "win64" fn GlobalFix(handle: HANDLE) {
    GlobalLock(handle);
}

pub unsafe extern "win64" fn GlobalUnfix(handle: HANDLE) {
    GlobalUnlock(handle);
}

/// Query the actual host mapping, including shared-cache submaps. The short
/// reply in mach/vm_region.h avoids collecting page statistics on every call.
pub(crate) fn accessible_host_end(at: usize, write: bool) -> Option<usize> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_region_recurse(
            task: libc::mach_port_t, address: *mut u64, size: *mut u64,
            depth: *mut u32, info: *mut i32, count: *mut u32,
        ) -> i32;
    }
    // vm_region_submap_short_info_64, packed to four bytes by the Mach ABI.
    let mut info = [0i32; 12];
    let mut count = info.len() as u32;
    let (mut base, mut size, mut depth) = (at as u64, 0, u32::MAX);
    let status = unsafe {
        mach_vm_region_recurse(
            mach_task_self_, &mut base, &mut size, &mut depth, info.as_mut_ptr(), &mut count,
        )
    };
    let required = if write { libc::PROT_WRITE } else { libc::PROT_READ };
    if status != 0 || base > at as u64 || count < 9 || info[8] != 0 || info[0] & required == 0 {
        return None;
    }
    (base as usize).checked_add(size as usize).filter(|&end| end > at)
}

/// First byte that a direct guest buffer access cannot reach. This is a
/// snapshot, so callers must still synchronize changes to the mapping.
/// Check both the 4 KiB guest protections and the host permissions. Neither
/// alone suffices for adjacent subpages with different protections on ARM64.
pub(crate) fn inaccessible(addr: usize, len: usize, write: bool) -> Option<usize> {
    let Some(end) = addr.checked_add(len) else { return Some(addr) };
    let mut at = addr;
    while at < end {
        let Some(host_end) = accessible_host_end(at, write) else { return Some(at) };
        let stop = end.min(host_end);
        let vm = vm_lock();
        while at < stop {
            if let Some(seg) = vm.segs.range(..=at).next_back().map(|(_, s)| s).filter(|s| at < s.end) {
                if seg.state != MEM_COMMIT
                    || seg.prot & (PAGE_GUARD | PAGE_NOACCESS) != 0
                    || (write && !is_writable_prot(seg.prot))
                {
                    return Some(at);
                }
                at = stop.min(seg.end);
            } else {
                // Host-owned memory, e.g. a stack or heap buffer. Resume the
                // guest check at the next recorded boundary, if any.
                at = vm.segs.range(at + 1..stop).next().map_or(stop, |(&next, _)| next);
            }
        }
    }
    None
}

pub unsafe extern "win64" fn IsBadWritePtr(lp: *mut c_void, ucb: usize) -> BOOL {
    inaccessible(lp as usize, ucb, true).is_some() as BOOL
}

pub unsafe extern "win64" fn IsBadReadPtr(lp: *const c_void, ucb: usize) -> BOOL {
    inaccessible(lp as usize, ucb, false).is_some() as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_buffer_probe_stops_at_first_denied_byte_without_consuming_guard() {
        unsafe {
            let mut data = [0u8; 5];
            assert_eq!(IsBadReadPtr(std::ptr::null(), 0), FALSE);
            assert_eq!(IsBadWritePtr(std::ptr::null_mut(), 1), TRUE);
            assert_eq!(IsBadWritePtr(data.as_mut_ptr().add(1).cast(), 4), FALSE);
            assert_eq!(inaccessible(usize::MAX - 1, 4, false), Some(usize::MAX - 1));
            let base = virtual_alloc(0, 3 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let ro = base + HOST_PAGE;
            let guard = ro + HOST_PAGE;
            let mut old = 0;
            assert_eq!(VirtualProtect(ro as LPVOID, HOST_PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(VirtualProtect(guard as LPVOID, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            assert_eq!(inaccessible(ro - 3, 4, true), Some(ro));
            assert_eq!(inaccessible(ro - 3, 4, false), None);
            assert_eq!(inaccessible(guard - 3, 4, false), Some(guard));
            assert_eq!(IsBadReadPtr(guard as *const c_void, 1), TRUE);
            assert_ne!(query(guard).unwrap().protect & PAGE_GUARD, 0);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn virtual_region_reports_whole_reservation_and_private_commit() {
        unsafe {
            let process = crate::handles::CURRENT_PROCESS;
            let p = VirtualAlloc(
                std::ptr::null_mut(),
                GRANULARITY,
                MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!p.is_null());
            let addr = p.cast::<u8>().add(PAGE + 7).cast::<c_void>();
            let mut buf = [0xabu8; 34];
            let out = buf.as_mut_ptr().add(1);
            let mut size = [0xceu8; 10];
            let result = size.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 23, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(buf, [0xab; 34]);
            assert_eq!(size, [0xce; 10]);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 24, result),
                TRUE
            );
            assert_eq!(result.read_unaligned(), 48);
            assert_eq!(out.cast::<usize>().read_unaligned(), p as usize);
            assert_eq!(out.add(16).cast::<usize>().read_unaligned(), GRANULARITY);
            assert_eq!(&buf[25..], &[0xab; 9]);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 32, result),
                TRUE
            );
            assert_eq!(out.add(24).cast::<usize>().read_unaligned(), 0);
            assert!(!VirtualAlloc(p, 2 * PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
            let mut old = 0;
            assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 32, result),
                TRUE
            );
            let info = out.cast::<RegionInfo>().read_unaligned();
            assert_eq!(info.base, p as usize);
            assert_eq!(info.protection, PAGE_READWRITE);
            assert_eq!(info.size, GRANULARITY);
            assert_eq!(info.commit, 2 * PAGE);
            assert_eq!(
                (buf[0], buf[33], size[0], size[9]),
                (0xab, 0xab, 0xce, 0xce)
            );
            assert_eq!(
                QueryVirtualMemoryInformation(std::ptr::null_mut(), addr, 0, out.cast(), 32, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert_eq!(
                QueryVirtualMemoryInformation(process, std::ptr::null(), 0, out.cast(), 32, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
        }
    }

    #[test]
    fn placeholder_replacement_requires_exact_provenance_and_discards_old_data() {
        unsafe {
            let null = std::ptr::null_mut();
            let reserve = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
            let replace = MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER;
            let preserve = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
            let alloc = |base, size, ty, prot| VirtualAlloc2(null, base, size, ty, prot, null, 0);

            assert!(VirtualAlloc(null, GRANULARITY, reserve, PAGE_NOACCESS).is_null());
            assert!(alloc(null, GRANULARITY, reserve, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let ordinary = VirtualAlloc(null, GRANULARITY, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!ordinary.is_null());
            ordinary.cast::<u32>().write_unaligned(0xfee1_dead);
            assert!(alloc(ordinary, GRANULARITY, replace, PAGE_READONLY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ordinary, GRANULARITY, preserve), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(query(ordinary as usize).unwrap().protect, PAGE_READWRITE);
            assert_eq!(ordinary.cast::<u32>().read_unaligned(), 0xfee1_dead);
            assert_eq!(VirtualFree(ordinary, 0, MEM_RELEASE), TRUE);
            assert!(alloc(ordinary, GRANULARITY, replace, PAGE_READWRITE).is_null());

            let base = alloc(null, GRANULARITY, reserve, PAGE_NOACCESS);
            assert!(!base.is_null());
            assert!(alloc(base, GRANULARITY, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(alloc(base, HOST_PAGE, replace, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            let tail = base.cast::<u8>().add(HOST_PAGE).cast();
            assert!(alloc(tail, GRANULARITY - HOST_PAGE, replace, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(alloc(base, GRANULARITY, replace, PAGE_READWRITE), base);
            base.cast::<u32>().write_unaligned(0xabcd_1234);
            assert!(alloc(base, GRANULARITY, replace, PAGE_READONLY).is_null());
            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), FALSE);
            assert_eq!(base.cast::<u32>().read_unaligned(), 0xabcd_1234);
            assert_eq!(VirtualFree(base, GRANULARITY, preserve), TRUE);
            let info = query(base as usize).unwrap();
            assert_eq!((info.state, info.allocation_protect, info.region_size),
                (MEM_RESERVE, PAGE_NOACCESS, GRANULARITY));
            assert_eq!(alloc(base, GRANULARITY, replace, PAGE_READONLY), base);
            assert_eq!(base.cast::<u32>().read_unaligned(), 0);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn coalescing_requires_adjacent_whole_free_placeholders() {
        unsafe {
            let null = std::ptr::null_mut();
            let base = VirtualAlloc2(null, null, GRANULARITY,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null, 0);
            assert!(!base.is_null());
            let preserve = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
            let coalesce = MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS;
            let tail = base.cast::<u8>().add(HOST_PAGE).cast::<c_void>();
            let tail_len = GRANULARITY - HOST_PAGE;
            assert_eq!(VirtualFree(base, GRANULARITY, preserve), FALSE);
            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), TRUE);
            assert_eq!(query(base as usize).unwrap().region_size, HOST_PAGE);
            assert_eq!(query(tail as usize).unwrap().region_size, tail_len);
            assert_eq!(VirtualFree(base, HOST_PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY - PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY + PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), TRUE);
            assert_eq!(query(base as usize).unwrap().region_size, GRANULARITY);

            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), TRUE);
            assert_eq!(VirtualAlloc2(null, tail, tail_len,
                MEM_RESERVE | MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null, 0), tail);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), FALSE);
            assert_eq!(VirtualFree(tail, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), FALSE);
            assert_eq!(query(base as usize).unwrap().region_size, HOST_PAGE);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn extended_parameters_validate_unaligned_requirements_and_duplicates() {
        unsafe {
            let mut req_raw = [0u8; 25];
            let req = req_raw.as_mut_ptr().add(1).cast::<MemAddressRequirements>();
            let mut params_raw = [0u8; 33];
            let params = params_raw
                .as_mut_ptr()
                .add(1)
                .cast::<MemExtendedParameter>();
            req.write_unaligned(MemAddressRequirements {
                lowest_starting_address: 0,
                highest_ending_address: 0,
                alignment: 2 * GRANULARITY,
            });
            let descriptor = MemExtendedParameter {
                ty_flags: 1,
                value: req as u64,
            };
            params.write_unaligned(descriptor);
            params.add(1).write_unaligned(descriptor);
            assert_eq!(
                parse_extended_alignment(params.cast(), 1),
                Ok(2 * GRANULARITY)
            );
            assert_eq!(
                parse_extended_alignment(params.cast(), 2),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                parse_extended_alignment(std::ptr::null(), 1),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            params.add(1).write_unaligned(MemExtendedParameter {
                ty_flags: 2,
                value: 0,
            });
            let p = VirtualAlloc2FromApp(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GRANULARITY,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
                params.cast(),
                2,
            );
            assert!(!p.is_null());
            assert_eq!(p as usize % (2 * GRANULARITY), 0);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            params.write_unaligned(MemExtendedParameter {
                ty_flags: 1,
                value: 0,
            });
            assert_eq!(
                parse_extended_alignment(params.cast(), 1),
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
    }

    #[test]
    fn movable_handles_survive_resize_and_discard() {
        unsafe {
            let flags = LMEM_MOVEABLE | LMEM_ZEROINIT;
            let handle = GlobalAlloc(flags | GMEM_DISCARDABLE | GMEM_DDESHARE, 7);
            assert_eq!(handle as usize & 15, 8);
            assert!(is_global_handle(handle));
            let p = GlobalLock(handle).cast::<u8>();
            assert!(!p.is_null());
            assert_ne!(handle, p.cast());
            assert_eq!(handle.cast::<usize>().read_unaligned(), p as usize);
            assert_eq!(handle.cast::<usize>().sub(1).read_unaligned(), 0x18007);
            assert_eq!(GlobalHandle(p.cast()), handle);
            assert_eq!(LocalHandle(p.cast()), handle);
            assert!(GlobalHandle(p.add(1).cast()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GlobalFlags(handle), GMEM_DISCARDABLE | GMEM_DDESHARE | 1);
            assert_eq!(LocalFlags(handle), LMEM_DISCARDABLE | GMEM_DDESHARE | 1);
            assert_eq!(std::slice::from_raw_parts(p, 7), &[0; 7]);
            p.write(0x23);
            assert_eq!(LocalLock(handle), p.cast());
            assert_eq!(GlobalUnlock(handle), TRUE);
            crate::teb::set_last_error(0x1234);
            assert!(GlobalReAlloc(handle, 0, flags).is_null());
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(LocalUnlock(handle), FALSE);
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOCKED);
            assert_eq!(GlobalReAlloc(handle, 8192, flags), handle);
            assert_eq!(GlobalSize(handle), 8192);
            let resized = GlobalWire(handle).cast::<u8>();
            assert_eq!(resized.read(), 0x23);
            assert!(std::slice::from_raw_parts(resized.add(7), 8192 - 7)
                .iter()
                .all(|&b| b == 0));
            assert_eq!(GlobalHandle(resized.cast()), handle);
            assert_eq!(GlobalUnWire(handle), FALSE);
            assert!(GlobalReAlloc(handle, usize::MAX, flags).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(GlobalSize(handle), 8192);
            assert_eq!(GlobalReAlloc(handle, 0, flags), handle);
            assert_eq!(GlobalSize(handle), 0);
            assert_eq!(handle.cast::<usize>().read_unaligned(), 0);
            assert_eq!(
                GlobalFlags(handle),
                GMEM_DISCARDABLE | GMEM_DDESHARE | GMEM_DISCARDED
            );
            assert!(LocalLock(handle).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_DISCARDED);
            assert_eq!(LocalReAlloc(handle, 4, LMEM_ZEROINIT), handle);
            assert_eq!(LocalSize(handle), 4);
            assert_eq!(LocalLock(handle).cast::<u32>().read_unaligned(), 0);
            LocalUnlock(handle);
            assert!(LocalFree(handle).is_null());
            assert_eq!(GlobalFlags(handle), GMEM_INVALID_HANDLE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GlobalFree(handle), handle);
            assert!(!is_global_handle(handle));
        }
    }

    #[test]
    fn fixed_local_and_global_zero_length_and_modify() {
        unsafe {
            let local = LocalAlloc(0, 0);
            let global = GlobalAlloc(0, 0);
            assert!(!local.is_null() && !global.is_null());
            assert_eq!(LocalSize(local), 0);
            assert_eq!(GlobalSize(global), 1);
            assert_eq!(LocalLock(local), local);
            assert_eq!(GlobalLock(global), global);
            assert_eq!(GlobalFlags(global), 0);
            assert_eq!(GlobalUnlock(global), TRUE);
            assert_eq!(LocalUnlock(local), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOCKED);
            let modify = LMEM_MODIFY | LMEM_MOVEABLE;
            assert_eq!(LocalReAlloc(local, 37, modify), local);
            assert_eq!(GlobalHandle(local), local);
            assert!(LocalFree(local).is_null());
            global.cast::<u8>().write(41);
            let handle = GlobalReAlloc(global, 37, modify);
            assert!(!handle.is_null());
            assert_ne!(handle, global);
            assert_eq!(GlobalSize(handle), 1);
            assert_eq!(GlobalHandle(global), handle);
            assert_eq!(GlobalLock(handle), global);
            assert_eq!(global.cast::<u8>().read(), 41);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert!(GlobalReAlloc(handle, 0, GMEM_DISCARDABLE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                LocalReAlloc(handle, 0, LMEM_MODIFY | GMEM_DISCARDABLE),
                handle
            );
            assert_eq!(LocalFlags(handle), LMEM_DISCARDABLE);
            assert!(GlobalFree(handle).is_null());
            assert!(GlobalHandle(std::ptr::null()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(GlobalAlloc(LMEM_MOVEABLE, usize::MAX).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
        }
    }

    #[test]
    fn opaque_memory_handles_at_a_protected_page_boundary_are_rejected() {
        unsafe {
            let base = virtual_alloc(0, 2 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let mut old = 0;
            assert_eq!(VirtualProtect(base as LPVOID, HOST_PAGE, PAGE_NOACCESS, &mut old), TRUE);
            let p = (base + HOST_PAGE) as HANDLE;
            assert_eq!(heap::size(p), None);
            assert!(!is_global_handle(p));
            assert!(GlobalHandle(p).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(LocalLock(p).is_null());
            assert_eq!(GlobalSize(p), 0);
            assert_eq!(LocalFree(p), p);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn movable_locks_saturate_and_invalid_handles_are_rejected() {
        unsafe {
            let handle = LocalAlloc(LMEM_MOVEABLE, 0);
            assert!(is_global_handle(handle));
            assert_eq!(LocalFlags(handle), GMEM_DISCARDED);
            assert!(LocalLock(handle).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_DISCARDED);
            assert_eq!(LocalReAlloc(handle, 23, 0), handle);
            for _ in 0..300 {
                GlobalFix(handle);
            }
            assert_eq!(GlobalFlags(handle), 255);
            assert!(LocalReAlloc(handle, 0, LMEM_MOVEABLE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for _ in 0..255 {
                GlobalUnfix(handle);
            }
            assert_eq!(GlobalFlags(handle), 0);
            assert!(GlobalFree(handle).is_null());
            for invalid in [1usize as HANDLE, handle, usize::MAX as HANDLE] {
                assert!(GlobalLock(invalid).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(LocalFlags(invalid), GMEM_INVALID_HANDLE);
                assert_eq!(GlobalSize(invalid), 0);
                assert!(GlobalReAlloc(invalid, 8, LMEM_MOVEABLE).is_null());
                assert_eq!(GlobalFree(invalid), invalid);
            }
        }
    }

    #[test]
    fn movable_locks_are_counted_across_threads() {
        unsafe {
            let handle = GlobalAlloc(LMEM_MOVEABLE, 8);
            let addr = handle as usize;
            let barrier = std::sync::Barrier::new(5);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        let data = GlobalLock(addr as HANDLE);
                        assert!(!data.is_null());
                        assert_eq!(GlobalHandle(data), addr as HANDLE);
                        barrier.wait();
                        barrier.wait();
                        GlobalUnlock(addr as HANDLE);
                    });
                }
                barrier.wait();
                let locks = GlobalFlags(handle);
                barrier.wait();
                assert_eq!(locks, 4);
            });
            assert_eq!(GlobalFlags(handle), 0);
            assert!(GlobalFree(handle).is_null());
        }
    }

    #[test]
    fn app_allocations_and_numa_use_the_tracked_vm() {
        unsafe {
            let null = std::ptr::null_mut();
            let flags = MEM_RESERVE | MEM_COMMIT;
            for protection in [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY] {
                assert!(VirtualAllocFromApp(null, PAGE, flags, protection).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert!(VirtualAlloc2FromApp(null, null, PAGE, flags, protection | PAGE_GUARD, null, 0).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            let p = VirtualAllocFromApp(null, HOST_PAGE, flags, PAGE_READWRITE);
            assert!(!p.is_null());
            let mut raw = [0xa5u8; 6];
            let old = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(VirtualProtectFromApp(p, HOST_PAGE, PAGE_READONLY, old), TRUE);
            assert_eq!(old.read_unaligned(), PAGE_READWRITE);
            assert_eq!(query(p as usize).unwrap().protect, PAGE_READONLY);
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            let p = VirtualAlloc2FromApp(null, null, PAGE, flags, PAGE_READWRITE, null, 0);
            assert!(!p.is_null());
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert!(VirtualAllocExNuma(null, null, PAGE, flags, PAGE_READWRITE, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let p = VirtualAllocExNuma(crate::handles::CURRENT_PROCESS, null, PAGE, flags, PAGE_READWRITE, 7);
            assert!(!p.is_null());
            assert_eq!(query(p as usize).unwrap().state, MEM_COMMIT);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn reserve_commit_decommit() {
        unsafe {
            let p = virtual_alloc(0, 0x40000, MEM_RESERVE, PAGE_NOACCESS).unwrap();
            assert_eq!(p % GRANULARITY, 0);
            let q = query(p).unwrap();
            assert_eq!(q.state, MEM_RESERVE);
            assert_eq!(q.region_size, 0x40000);
            virtual_alloc(p + 0x1000, 0x2000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            *((p + 0x1000) as *mut u32) = 0xabcd;
            let q = query(p + 0x1000).unwrap();
            assert_eq!((q.state, q.protect, q.region_size, q.allocation_base), (MEM_COMMIT, PAGE_READWRITE, 0x2000, p));
            virtual_free(p + 0x1000, 0x1000, MEM_DECOMMIT).unwrap();
            virtual_alloc(p + 0x1000, 0x1000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            assert_eq!(*((p + 0x1000) as *mut u32), 0);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
            assert!(virtual_free(p, 0, MEM_RELEASE).is_err());
        }
    }

    #[test]
    fn decommit_unaligned_releases_inner_host_pages_and_preserves_neighbors() {
        unsafe {
            let p = virtual_alloc(0, 0x20000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            // Fill 128 KiB with non-zero bytes
            std::ptr::write_bytes(p as *mut u8, 0x5A, 0x20000);
            // Decommit an unaligned 64 KiB slice [p + 4 KiB, p + 68 KiB), spanning 3 complete
            // 16 KiB inner host pages plus partial 4 KiB head/tail sub-pages.
            virtual_free(p + 0x1000, 0x10000, MEM_DECOMMIT).unwrap();
            // Neighboring live bytes before and after must remain untouched.
            assert_eq!(*(p as *const u8), 0x5A);
            assert_eq!(*((p + 0x0FFF) as *const u8), 0x5A);
            assert_eq!(*((p + 0x11000) as *const u8), 0x5A);
            assert_eq!(*((p + 0x1FFFF) as *const u8), 0x5A);
            // Recommit the decommitted range and verify every byte reads zero.
            virtual_alloc(p + 0x1000, 0x10000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            let slice = std::slice::from_raw_parts((p + 0x1000) as *const u8, 0x10000);
            assert!(slice.iter().all(|&b| b == 0));
            // Neighbors still intact after recommit.
            assert_eq!(*(p as *const u8), 0x5A);
            assert_eq!(*((p + 0x11000) as *const u8), 0x5A);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn custom_heap_walk_and_destroy_track_and_free_blocks() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());
            let p1 = HeapAlloc(h, heap::HEAP_ZERO_MEMORY, 64);
            let p2 = HeapAlloc(h, heap::HEAP_ZERO_MEMORY, 128);
            assert!(!p1.is_null() && !p2.is_null());

            // Walk live entries on custom heap
            let mut entry = [0u8; 40];
            let mut seen = Vec::new();
            while HeapWalk(h, entry.as_mut_ptr() as *mut c_void) == TRUE {
                let ptr = (entry.as_ptr() as *const *mut c_void).read_unaligned();
                let sz = (entry.as_ptr().add(8) as *const u32).read_unaligned();
                let flags = (entry.as_ptr().add(14) as *const u16).read_unaligned();
                assert_eq!(flags, 0x0004);
                seen.push((ptr, sz));
            }
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
            assert_eq!(seen.len(), 2);
            assert!(seen.contains(&(p1, 64)));
            assert!(seen.contains(&(p2, 128)));

            // Destroying the heap frees outstanding blocks cleanly and rejects double-destroy.
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(HeapDestroy(h), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn mem_large_pages_matches_windows_without_privilege() {
        unsafe {
            // Invalid flag combination / misalignment -> ERROR_INVALID_PARAMETER.
            assert!(VirtualAlloc(std::ptr::null_mut(), 0x1000, MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(std::ptr::null_mut(), LARGE_PAGE_SIZE, MEM_RESERVE | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid 2 MiB MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES without SeLockMemoryPrivilege -> ERROR_PRIVILEGE_NOT_HELD.
            assert!(VirtualAlloc(std::ptr::null_mut(), LARGE_PAGE_SIZE, MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
        }
    }

    #[test]
    fn page_guard_validation_and_oneshot_consumption() {
        unsafe {
            // PAGE_GUARD | PAGE_NOACCESS is invalid per Windows docs.
            let p = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(p, 0x1000, PAGE_NOACCESS | PAGE_GUARD, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Setting PAGE_GUARD on a single 4 KiB subpage inside a 16 KiB host page clears
            // cleanly when no sibling subpage is guarded/noaccess.
            assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            assert_eq!(old, PAGE_READWRITE);
            let q = query(p as usize).unwrap();
            assert_eq!(q.protect, PAGE_READWRITE | PAGE_GUARD);

            let res = consume_guard_page(p as usize).expect("first consume");
            assert_eq!(res.old_prot, PAGE_READWRITE | PAGE_GUARD);
            assert!(!res.host_kept_none);
            assert_eq!(consume_guard_page(p as usize), None);
            let q2 = query(p as usize).unwrap();
            assert_eq!(q2.protect, PAGE_READWRITE);
            *(p as *mut u32) = 0x1234_5678;
            assert_eq!(*(p as *const u32), 0x1234_5678);

            // Guarding a full 16 KiB range and consuming only the first 4 KiB subpage preserves
            // sibling PAGE_GUARD protections (keeping the host page PROT_NONE until all siblings clear).
            assert_eq!(VirtualProtect(p, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            let first = consume_guard_page(p as usize).expect("consume subpage 0");
            assert_eq!(first.old_prot, PAGE_READWRITE | PAGE_GUARD);
            if HOST_PAGE > PAGE {
                assert!(first.host_kept_none, "host page must stay PROT_NONE while sibling subpages remain guarded");
                assert_eq!(query((p as usize) + PAGE).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
                for sub in 1..(HOST_PAGE / PAGE) {
                    let r = consume_guard_page((p as usize) + sub * PAGE).expect("consume sibling");
                    assert_eq!(r.host_kept_none, sub + 1 < HOST_PAGE / PAGE);
                }
            }
            // Once all siblings are consumed, native access is restored.
            *(p as *mut u32) = 0x5566_7788;
            assert_eq!(*(p as *const u32), 0x5566_7788);

            // Guarding page 0 next to a PAGE_NOACCESS sibling keeps the host page PROT_NONE
            // so the PAGE_NOACCESS sibling is never exposed.
            if HOST_PAGE > PAGE {
                assert_eq!(VirtualProtect((p as usize + PAGE) as *mut c_void, PAGE, PAGE_NOACCESS, &mut old), TRUE);
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
                let r = consume_guard_page(p as usize).expect("consume next to PAGE_NOACCESS");
                assert!(r.host_kept_none, "PAGE_NOACCESS sibling must remain protected");
                assert_eq!(VirtualProtect((p as usize + PAGE) as *mut c_void, PAGE, PAGE_READWRITE, &mut old), TRUE);

                // Consuming a PAGE_READONLY | PAGE_GUARD subpage next to a PAGE_READWRITE sibling
                // must restore subpage 0 to PAGE_READONLY logically and keep host PROT_WRITE
                // disabled (PROT_READ only) so writes to subpage 0 still trap while reads work
                // natively and valid writes to subpage 1 are emulated by the fault handler.
                #[cfg(target_vendor = "apple")]
                unsafe fn host_vm_prot(addr: usize) -> i32 {
                    extern "C" {
                        fn mach_task_self() -> u32;
                        fn mach_vm_region(
                            target_task: u32,
                            address: *mut u64,
                            size: *mut u64,
                            flavor: i32,
                            info: *mut i32,
                            info_cnt: *mut u32,
                            object_name: *mut u32,
                        ) -> i32;
                    }
                    let mut qaddr = addr as u64;
                    let mut qsize = 0u64;
                    let mut info = [0i32; 9];
                    let mut cnt = 9u32;
                    let mut obj = 0u32;
                    assert_eq!(
                        mach_vm_region(mach_task_self(), &mut qaddr, &mut qsize, 9, info.as_mut_ptr(), &mut cnt, &mut obj),
                        0
                    );
                    info[0]
                }

                *((p as usize + PAGE) as *mut u32) = 0x1122_3344;
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY | PAGE_GUARD, &mut old), TRUE);
                let ro_res = consume_guard_page(p as usize).expect("consume PAGE_READONLY|PAGE_GUARD next to RW sibling");
                assert_eq!(ro_res.old_prot, PAGE_READONLY | PAGE_GUARD);
                assert!(!ro_res.host_kept_none);
                assert_eq!(query(p as usize).unwrap().protect, PAGE_READONLY);
                assert_eq!(query((p as usize) + PAGE).unwrap().protect, PAGE_READWRITE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "mixed PAGE_READONLY + PAGE_READWRITE host page must remain PROT_READ"
                );
                assert_eq!(*((p as usize + PAGE) as *const u32), 0x1122_3344);
                // Restoring subpage 0 back to PAGE_READWRITE restores native host PROT_WRITE.
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE, &mut old), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ | libc::PROT_WRITE
                );
                *((p as usize + PAGE) as *mut u32) = 0xDEAD_BEEF;
                assert_eq!(*((p as usize + PAGE) as *const u32), 0xDEAD_BEEF);

                // VirtualProtect(base, 4096, PAGE_READONLY) on a 16 KiB PAGE_READWRITE region
                // must also disable host PROT_WRITE so writes to subpage 0 still trap.
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY, &mut old), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "VirtualProtect(PAGE_READONLY) on 4 KiB subpage must strip host PROT_WRITE"
                );
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE, &mut old), TRUE);

                // In a clean MEM_WRITE_WATCH allocation with a PAGE_READONLY sibling,
                // try_handle_write_watch_fault must NOT unprotect host PROT_WRITE (so the fault
                // handler emulates the sibling write and calls mark_write_watch_dirty instead).
                let ww = VirtualAlloc(
                    std::ptr::null_mut(),
                    HOST_PAGE,
                    MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                    PAGE_READWRITE,
                );
                assert!(!ww.is_null());
                assert_eq!(VirtualProtect(ww, PAGE, PAGE_READONLY | PAGE_GUARD, &mut old), TRUE);
                let ww_res = consume_guard_page(ww as usize).expect("consume RO guard in clean write-watch");
                assert!(!ww_res.host_kept_none);
                assert_eq!(query(ww as usize).unwrap().protect, PAGE_READONLY);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(ww as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "mixed RO + RW write-watch host page must keep PROT_WRITE stripped"
                );
                assert!(
                    !try_handle_write_watch_fault((ww as usize) + PAGE + 4, true),
                    "write-watch fast path must not grant host PROT_WRITE while a sibling is PAGE_READONLY"
                );
                assert_eq!(VirtualFree(ww, 0, MEM_RELEASE), TRUE);
            }

            // VirtualAlloc with MEM_COMMIT | PAGE_GUARD directly (single 4 KiB page).
            let p2 = VirtualAlloc(std::ptr::null_mut(), PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD);
            assert!(!p2.is_null());
            assert_eq!(query(p2 as usize).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            let r2 = consume_guard_page(p2 as usize).expect("consume p2");
            assert!(!r2.host_kept_none);
            *(p2 as *mut u32) = 0xCAFE_BABE;
            assert_eq!(*(p2 as *const u32), 0xCAFE_BABE);

            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(p2, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn write_watch_tracks_resets_and_validates() {
        unsafe {
            // MEM_WRITE_WATCH without MEM_RESERVE fails with ERROR_INVALID_PARAMETER.
            assert!(VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let region_sz = HOST_PAGE * 4;
            let base = VirtualAlloc(std::ptr::null_mut(), region_sz, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE);
            assert!(!base.is_null());

            // Initially 0 dirty pages.
            let mut addrs = [std::ptr::null_mut(); 8];
            let mut count = addrs.len();
            let mut gran = 0u32;
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);
            assert_eq!(gran, HOST_PAGE as u32);

            // Simulate hardware write faults on host page 1 and host page 3.
            let p1 = (base as usize) + HOST_PAGE;
            let p3 = (base as usize) + HOST_PAGE * 3;
            assert!(try_handle_write_watch_fault(p1 + 16, true));
            *(p1 as *mut u32) = 0xAAAA_BBBB;
            assert!(try_handle_write_watch_fault(p3 + 64, true));
            *(p3 as *mut u32) = 0xCCCC_DDDD;

            // Non-reset query returns both pages in ascending order.
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 2);
            assert_eq!(addrs[0] as usize, p1);
            assert_eq!(addrs[1] as usize, p3);

            // Partial reset (capacity 1) resets ONLY the first returned page (p1), leaving p3 dirty.
            count = 1;
            assert_eq!(GetWriteWatch(WRITE_WATCH_FLAG_RESET, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, p1);

            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, p3);

            // ResetWriteWatch clears remaining dirty pages.
            assert_eq!(ResetWriteWatch(base, region_sz), 0);
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);

            // On 16 KiB host pages, a PAGE_GUARD or PAGE_NOACCESS sibling subpage prevents
            // try_handle_write_watch_fault from lifting host protection on the whole host page;
            // emulated stores record dirtiness via mark_write_watch_dirty instead.
            if HOST_PAGE > PAGE {
                let mut old = 0u32;
                let p0 = base as usize;
                assert_eq!(VirtualProtect((p0 + PAGE) as *mut c_void, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
                assert!(
                    !try_handle_write_watch_fault(p0 + 16, true),
                    "write-watch fast path must not unprotect a host page with a PAGE_GUARD sibling"
                );
                mark_write_watch_dirty(p0 + 16);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p0);
                // Clear sibling guard and verify normal reset.
                assert_eq!(VirtualProtect((p0 + PAGE) as *mut c_void, PAGE, PAGE_READWRITE, &mut old), TRUE);
                assert_eq!(ResetWriteWatch(base, region_sz), 0);
            }

            // On 16 KiB host pages, decommitting a single 4 KiB subpage must preserve
            // write-watch trapping on clean surviving siblings and preserve dirty state on
            // already-written surviving siblings until all subpages are decommitted or reset.
            if HOST_PAGE > PAGE {
                #[cfg(target_vendor = "apple")]
                unsafe fn query_host_vm_prot(addr: usize) -> i32 {
                    const VM_REGION_BASIC_INFO_64: i32 = 9;
                    const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
                    extern "C" {
                        fn mach_task_self() -> u32;
                        fn mach_vm_region(
                            target_task: u32,
                            address: *mut u64,
                            size: *mut u64,
                            flavor: i32,
                            info: *mut i32,
                            info_cnt: *mut u32,
                            object_name: *mut u32,
                        ) -> i32;
                    }
                    let mut query_addr = addr as u64;
                    let mut query_size = 0u64;
                    let mut info = [0i32; 9];
                    let mut count = VM_REGION_BASIC_INFO_COUNT_64;
                    let mut obj = 0u32;
                    let kr = mach_vm_region(
                        mach_task_self(),
                        &mut query_addr,
                        &mut query_size,
                        VM_REGION_BASIC_INFO_64,
                        info.as_mut_ptr(),
                        &mut count,
                        &mut obj,
                    );
                    assert_eq!(kr, 0, "mach_vm_region failed: {kr}");
                    assert!(query_addr <= addr as u64 && (addr as u64) < query_addr + query_size);
                    info[0]
                }

                // 1. Clean host page: decommit subpage 0 -> host page must rearm read-only (no VM_PROT_WRITE).
                let p2 = (base as usize) + HOST_PAGE * 2;
                assert_eq!(VirtualFree(p2 as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    query_host_vm_prot(p2) & libc::PROT_WRITE,
                    0,
                    "clean write-watch host page must keep PROT_WRITE stripped after sibling subpage decommit"
                );
                // Subsequent write fault on surviving sibling subpage 1 is still tracked.
                assert!(try_handle_write_watch_fault(p2 + PAGE + 8, true));
                *((p2 + PAGE) as *mut u32) = 0x1357_2468;
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p2);

                // 2. Dirty host page: decommit sibling subpage 2 -> dirty record for surviving subpage 1 stays intact.
                assert_eq!(VirtualFree((p2 + PAGE * 2) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p2);

                // ResetWriteWatch clears dirty state and rearms write trapping on the remaining committed subpages.
                assert_eq!(ResetWriteWatch(base, region_sz), 0);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(p2) & libc::PROT_WRITE, 0);

                // 3. Decommit remaining committed subpages -> host page drops to PROT_NONE and tracking clears.
                assert!(try_handle_write_watch_fault(p2 + PAGE + 16, true));
                assert_eq!(VirtualFree((p2 + PAGE) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                assert_eq!(VirtualFree((p2 + PAGE * 3) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 0);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(p2), 0);
            }

            // Non-write-watch region rejected with u32::MAX / ERROR_INVALID_PARAMETER.
            let plain = VirtualAlloc(std::ptr::null_mut(), HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!plain.is_null());
            assert_eq!(GetWriteWatch(0, plain, HOST_PAGE, addrs.as_mut_ptr(), &mut count, &mut gran), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(ResetWriteWatch(plain, HOST_PAGE), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(plain, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn mem_reset_and_undo_and_virtual_alloc_ex_and_flush_buffers() {
        unsafe {
            // MEM_RESET on full host pages marks them MADV_FREE_REUSABLE; MEM_RESET_UNDO
            // must fail honestly with ERROR_INVALID_ADDRESS because XNU cannot prove a
            // discardable page was not purged and zero-refaulted. On 16 KiB host pages, a
            // partial MEM_RESET_UNDO on the first 4 KiB must preserve loss tracking for the
            // remaining 12 KiB sibling subpages.
            let sz = HOST_PAGE * 2;
            let p = VirtualAlloc(std::ptr::null_mut(), sz, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());
            *(p as *mut u64) = 0x1122_3344_5566_7788;
            assert_eq!(VirtualAlloc(p, sz, MEM_RESET, PAGE_READWRITE), p);
            if HOST_PAGE > PAGE {
                assert!(VirtualAlloc(p, PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
                // Untouched sibling subpages on the same 16 KiB host page still report data loss!
                let sibling = (p as usize + PAGE) as *mut c_void;
                assert!(VirtualAlloc(sibling, HOST_PAGE - PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
                // Second host page also still reports data loss.
                let hp2 = (p as usize + HOST_PAGE) as *mut c_void;
                assert!(VirtualAlloc(hp2, HOST_PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            } else {
                assert!(VirtualAlloc(p, sz, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            }
            // Once MADV_FREE_REUSE has been restored and cleared, a subsequent MEM_RESET_UNDO
            // on retained memory (or a sub-host-page MEM_RESET that never advised MADV_FREE_REUSABLE)
            // succeeds truthfully.
            *(p as *mut u64) = 0x8877_6655_4433_2211;
            if HOST_PAGE > PAGE {
                assert_eq!(VirtualAlloc(p, PAGE, MEM_RESET, PAGE_READWRITE), p);
            }
            assert_eq!(VirtualAlloc(p, PAGE, MEM_RESET_UNDO, PAGE_READWRITE), p);
            assert_eq!(*(p as *const u64), 0x8877_6655_4433_2211);
            assert!(VirtualAlloc(std::ptr::null_mut(), sz, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);

            // VirtualAllocEx: CURRENT_PROCESS and OpenProcess(self) succeed; NULL/bogus -> ERROR_INVALID_HANDLE.
            let p_ex = VirtualAllocEx(crate::handles::CURRENT_PROCESS, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p_ex.is_null());
            assert_eq!(VirtualFree(p_ex, 0, MEM_RELEASE), TRUE);

            let self_h = crate::kernel32::process::OpenProcess(0x1FFFFF, FALSE, std::process::id());
            assert!(!self_h.is_null());
            let p_ex2 = VirtualAllocEx(self_h, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p_ex2.is_null());
            assert_eq!(VirtualFree(p_ex2, 0, MEM_RELEASE), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(self_h), TRUE);

            assert!(VirtualAllocEx(std::ptr::null_mut(), std::ptr::null_mut(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // VirtualAlloc2: NULL process handle targets current process per Windows docs.
            let p2 = VirtualAlloc2(std::ptr::null_mut(), std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, std::ptr::null_mut(), 0);
            assert!(!p2.is_null());
            assert_eq!(VirtualFree(p2, 0, MEM_RELEASE), TRUE);
            assert!(VirtualAlloc2(0xDEADusize as HANDLE, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, std::ptr::null_mut(), 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // FlushProcessWriteBuffers completes cleanly under multi-threaded load.
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s2 = std::sync::Arc::clone(&stop);
            let worker = std::thread::spawn(move || {
                while !s2.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
            for _ in 0..8 {
                FlushProcessWriteBuffers();
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            worker.join().unwrap();
        }
    }

    #[cfg(target_vendor = "apple")]
    unsafe fn query_host_vm_prot(addr: usize) -> i32 {
        const VM_REGION_BASIC_INFO_64: i32 = 9;
        const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
        extern "C" {
            fn mach_task_self() -> u32;
            fn mach_vm_region(
                target_task: u32,
                address: *mut u64,
                size: *mut u64,
                flavor: i32,
                info: *mut i32,
                info_cnt: *mut u32,
                object_name: *mut u32,
            ) -> i32;
        }
        let mut query_addr = addr as u64;
        let mut query_size = 0u64;
        let mut info = [0i32; 9];
        let mut count = VM_REGION_BASIC_INFO_COUNT_64;
        let mut obj = 0u32;
        let kr = mach_vm_region(
            mach_task_self(),
            &mut query_addr,
            &mut query_size,
            VM_REGION_BASIC_INFO_64,
            info.as_mut_ptr(),
            &mut count,
            &mut obj,
        );
        assert_eq!(kr, 0, "mach_vm_region failed: {kr}");
        info[0]
    }

    #[test]
    fn write_watch_and_mixed_subpage_kernel_io_reads() {
        use crate::kernel32::file::{CreatePipe, PeekNamedPipe, ReadFile, ReadFileEx, WriteFile, OVERLAPPED};
        unsafe {
            // 1. Clean MEM_WRITE_WATCH buffer (2 host pages) passed directly to disk ReadFile,
            //    overlapped ReadFile, ReadFileEx, and ResetWriteWatch + re-read.
            let region_sz = HOST_PAGE * 2;
            let buf = VirtualAlloc(
                std::ptr::null_mut(),
                region_sz,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!buf.is_null());
            let base = buf as usize;
            let mut addrs = [std::ptr::null_mut::<c_void>(); 8];
            let mut count = addrs.len();
            let mut gran = 0u32;
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);

            // Create a temporary disk file under virtual W:\ drive.
            let tmp_dir = std::env::temp_dir().join(format!("win32rt_ww_io_{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp_file = tmp_dir.join("payload.bin");
            std::fs::write(&tmp_file, b"hello write-watch disk io!").unwrap();
            crate::path::add_mount("W:", &tmp_dir);
            let hdisk = crate::kernel32::file::create_file(
                "W:\\payload.bin",
                0x8000_0000, // GENERIC_READ
                3,           // OPEN_EXISTING
                0,
            )
            .expect("open test disk file");

            // Sync disk ReadFile into clean MEM_WRITE_WATCH page 0: succeeds and marks ONLY page 0 dirty!
            let mut got = 0u32;
            assert_eq!(ReadFile(hdisk, buf, region_sz as u32, &mut got, std::ptr::null_mut()), TRUE);
            assert_eq!(got, 26);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 26), b"hello write-watch disk io!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);

            // ResetWriteWatch rearms page 0; overlapped ReadFile at offset 6 into page 1 marks ONLY page 1 dirty!
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.offset = 6;
            let page1 = (base + HOST_PAGE) as *mut c_void;
            assert_eq!(ReadFile(hdisk, page1, 11, &mut got, &mut ov), TRUE);
            assert_eq!(got, 11);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 11), b"write-watch");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            // ResetWriteWatch + ReadFileEx into clean page 0 also succeeds and marks page 0 dirty.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let mut ov_ex: OVERLAPPED = std::mem::zeroed();
            assert_eq!(ReadFileEx(hdisk, buf, 5, &mut ov_ex, None), TRUE);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 5), b"hello");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);
            assert_eq!(crate::kernel32::threads::CloseHandle(hdisk), TRUE);
            let _ = std::fs::remove_dir_all(&tmp_dir);

            // 2. Clean MEM_WRITE_WATCH buffer with anonymous pipe: PeekNamedPipe + sync ReadFile + overlapped ReadFile.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let (mut prd, mut pwr) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(CreatePipe(&mut prd, &mut pwr, std::ptr::null_mut(), 0), TRUE);
            let mut written = 0u32;
            assert_eq!(WriteFile(pwr, b"pipe-sync!".as_ptr() as *const c_void, 10, &mut written, std::ptr::null_mut()), TRUE);
            let mut peeked = 0u32;
            assert_eq!(
                PeekNamedPipe(prd, page1, 10, &mut peeked, std::ptr::null_mut(), std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(peeked, 10);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 10), b"pipe-sync!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            assert_eq!(ReadFile(prd, buf, 10, &mut got, std::ptr::null_mut()), TRUE);
            assert_eq!(got, 10);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 10), b"pipe-sync!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);

            // Overlapped pipe ReadFile into clean page 1 after ResetWriteWatch.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            assert_eq!(WriteFile(pwr, b"pipe-ov".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
            let mut pov: OVERLAPPED = std::mem::zeroed();
            assert_eq!(ReadFile(prd, page1, 7, &mut got, &mut pov), TRUE);
            assert_eq!(got, 7);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 7), b"pipe-ov");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            // 3. Mixed 4 KiB PAGE_READONLY + 4 KiB PAGE_READWRITE subpages on one 16 KiB host page:
            //    pipe ReadFile into the writable sibling succeeds while keeping host page PROT_READ,
            //    and ReadFile into the PAGE_READONLY sibling fails cleanly.
            if HOST_PAGE > PAGE {
                let mut old_prot = 0u32;
                assert_eq!(VirtualProtect(buf, PAGE, PAGE_READONLY, &mut old_prot), TRUE);
                assert_eq!(ResetWriteWatch(buf, region_sz), 0);
                let rw_sub = (base + PAGE) as *mut c_void;
                assert_eq!(WriteFile(pwr, b"subpage".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, rw_sub, 7, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(got, 7);
                assert_eq!(std::slice::from_raw_parts(rw_sub as *const u8, 7), b"subpage");
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(base), 1, "host page must stay PROT_READ for RO sibling");
                assert_eq!(WriteFile(pwr, b"rofail!".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, buf, 7, &mut got, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                // Kernel EFAULT leaves the unread pipe bytes intact; drain them before the next pipe test.
                let mut drain_buf = [0u8; 7];
                assert_eq!(ReadFile(prd, drain_buf.as_mut_ptr() as *mut c_void, 7, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&drain_buf[..got as usize], b"rofail!");

                // 4. Partial host-page ResetWriteWatch / GetWriteWatch(WRITE_WATCH_FLAG_RESET)
                //    must fail honestly with ERROR_NOT_SUPPORTED and preserve sibling dirty records!
                assert_eq!(ResetWriteWatch(buf, PAGE), u32::MAX);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                count = addrs.len();
                assert_eq!(
                    GetWriteWatch(WRITE_WATCH_FLAG_RESET, buf, PAGE, addrs.as_mut_ptr(), &mut count, &mut gran),
                    u32::MAX
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                // Non-resetting GetWriteWatch still reports the dirty host page intact.
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, base);
                // Full host-page reset succeeds cleanly.
                assert_eq!(ResetWriteWatch(buf, HOST_PAGE), 0);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 0);

                // 5. Ordinary (non-write-watch) RW allocation with first 4 KiB protected PAGE_NOACCESS:
                //    host_mprotect(..., PROT_NONE) sets HAS_IO_RESTRICTED_PAGES even if no prior
                //    write-watch or RO restriction existed, so ReadFile into the writable sibling
                //    succeeds via the isolated alias while the host page stays PROT_NONE.
                let plain = VirtualAlloc(std::ptr::null_mut(), HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
                assert!(!plain.is_null());
                let plain_base = plain as usize;
                HAS_IO_RESTRICTED_PAGES.store(false, std::sync::atomic::Ordering::Release);
                let prev_ww = HAS_WRITE_WATCH_PAGES.swap(false, std::sync::atomic::Ordering::AcqRel);
                let mut old_p = 0u32;
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_NOACCESS, &mut old_p), TRUE);
                assert!(HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire));
                let plain_rw_sub = (plain_base + PAGE) as *mut c_void;
                assert!(needs_io_write_staging(plain_rw_sub as usize, 8));
                assert_eq!(WriteFile(pwr, b"noacc-rw".as_ptr() as *const c_void, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, plain_rw_sub, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(got, 8);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(plain_base), 0, "host page must stay PROT_NONE for NOACCESS sibling");
                assert_eq!(WriteFile(pwr, b"failnoac".as_ptr() as *const c_void, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, plain, 8, &mut got, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                let mut drain_noacc = [0u8; 8];
                assert_eq!(ReadFile(prd, drain_noacc.as_mut_ptr() as *mut c_void, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&drain_noacc[..got as usize], b"failnoac");
                // Restore PAGE_READWRITE on subpage 0 to verify the alias write actually landed in subpage 1.
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_READWRITE, &mut old_p), TRUE);
                assert_eq!(std::slice::from_raw_parts(plain_rw_sub as *const u8, 8), b"noacc-rw");

                // 6. WriteFile source on a readable 4 KiB sibling sharing a 16 KiB host page with
                //    a PAGE_GUARD sibling succeeds via the isolated read-only alias without
                //    consuming or exposing PAGE_GUARD, while reading from the guarded subpage fails.
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old_p), TRUE);
                assert!(needs_io_read_staging(plain_rw_sub as usize, 8));
                assert_eq!(WriteFile(pwr, plain_rw_sub, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(written, 8);
                let mut rx = [0u8; 8];
                assert_eq!(ReadFile(prd, rx.as_mut_ptr() as *mut c_void, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&rx[..got as usize], b"noacc-rw");
                // Guard bit on subpage 0 must still be armed and host page still PROT_NONE.
                assert_eq!(query(plain_base).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(plain_base), 0, "host page must stay PROT_NONE for PAGE_GUARD sibling");
                // Passing the PAGE_GUARD subpage itself as a WriteFile source fails cleanly with ERROR_NOACCESS.
                assert_eq!(WriteFile(pwr, plain, 8, &mut written, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                assert_eq!(query(plain_base).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);

                HAS_WRITE_WATCH_PAGES.store(prev_ww, std::sync::atomic::Ordering::Release);
                assert_eq!(VirtualFree(plain, 0, MEM_RELEASE), TRUE);
            }

            assert_eq!(crate::kernel32::threads::CloseHandle(prd), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(pwr), TRUE);
            assert_eq!(VirtualFree(buf, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn virtual_ex_validates_process_handle_and_decommit_bounds() {
        unsafe {
            let p = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());

            // VirtualProtectEx / VirtualQueryEx / VirtualFreeEx reject invalid process handles.
            let mut old = 0u32;
            assert_eq!(VirtualProtectEx(std::ptr::null_mut(), p, PAGE, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualProtectEx(0xDEADusize as HANDLE, p, PAGE, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let mut mbi = MemoryBasicInformation::default();
            let mbi_sz = std::mem::size_of::<MemoryBasicInformation>();
            assert_eq!(VirtualQueryEx(std::ptr::null_mut(), p, &mut mbi, mbi_sz), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualQuery(p, std::ptr::null_mut(), mbi_sz), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // VirtualQuery writes safely to unaligned output buffer.
            let mut raw = [0u8; std::mem::size_of::<MemoryBasicInformation>() + 1];
            let unaligned = raw.as_mut_ptr().add(1) as *mut MemoryBasicInformation;
            assert_eq!(VirtualQueryEx(crate::handles::CURRENT_PROCESS, p, unaligned, mbi_sz), mbi_sz);
            let q = std::ptr::read_unaligned(unaligned);
            assert_eq!(q.allocation_base, p as usize);
            assert_eq!(q.state, MEM_COMMIT);

            // MEM_DECOMMIT exceeding allocation size must fail without corrupting neighbors.
            assert_eq!(VirtualFree(p, 0x20000, MEM_DECOMMIT), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);

            assert_eq!(VirtualFreeEx(std::ptr::null_mut(), p, 0, MEM_RELEASE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualFreeEx(crate::handles::CURRENT_PROCESS, p, 0, MEM_RELEASE), TRUE);
        }
    }
}
