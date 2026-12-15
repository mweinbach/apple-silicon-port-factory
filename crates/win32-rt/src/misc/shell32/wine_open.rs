//! Shell file-open wait operations within one guest process.
//!
//! Unifies:
//! - `#97` `SHWaitForFileToOpen` and `#103` `SignalFileOpen` (Wine 12.0-rc2
//!   `dlls/shell32/shellord.c`, Copyright 1997 Marcus Meissner, 1998 Jürgen
//!   Schmied. LGPL-2.1-or-later)
//! - `#648` `SHWaitOp_Operate`
//!
//! # Primary static ABI & behavioral evidence (official Microsoft retail builds)
//! Verified read-only via PE headers, PDB symbols, and x86/x64 disassembly:
//!
//! 1. **Windows 11 24H2 x64 `shell32.dll`** (`reference-_ih1j5zb`, `ImageBase=0x180000000`):
//!    - `#648` forwards to `SHUNIMPL.#379`, while the live x64 receiver remains in
//!      `CDesktopBrowser::_WndProcBS` handling `WM_USER + 0x13` (`0x413`) at RVA `0xe5d73`:
//!      `pwo = SHLockShared(hMem, dwProcId)` (`SHCORE!#184`) ->
//!      `eax = SHWaitOp_OperateInternal(pwo->dwOptions /*+0x04*/, &pwo->idl /*+0x14*/)`
//!      (RVA `0x1af078`) -> `mov dword ptr [rbx + 0x0c], eax` ->
//!      `SHUnlockShared(pwo)` (`SHCORE!#186`).
//!    - `SHWaitOp_Create` (RVA `0x1677c8`) allocates `cbSize = cbPidl + 0x18` via
//!      `SHAllocShared` (`SHCORE!#182`) with fixed 32-bit wire layout:
//!      - `+0x00`: `cbSize: u32` (`cbPidl + 0x18`, or `0x18` for empty PIDL)
//!      - `+0x04`: `dwOptions: u32` (`0x1` create, `0x2` dec/remove, `0x4` inc, `0x8` signal)
//!      - `+0x08`: `reserved: u32` (`0`)
//!      - `+0x0c`: `hEvent: u32` (zero input; 32-bit guest `HANDLE` written back)
//!      - `+0x10`: `iCount: u32` (`0`)
//!      - `+0x14`: inline `ITEMIDLIST`
//!    - `SignalFileOpen` (RVA `0x167690`) creates a `dwOptions = 0x8` packet, sends
//!      `WM_USER + 0x13`, reads `dword ptr [pwo + 0x0c]`, unlocks, and frees.
//!    - `SHWaitOp_OperateInternal` (RVA `0x1af078`) creates unnamed auto-reset
//!      events via `CreateEventW(NULL, FALSE, FALSE, NULL)`, signals via `SetEvent`,
//!      maintains `iCount` via `0x4` (inc) / `0x2` (dec), and unlinks + closes the
//!      event (returning `NULL`) when `(dwOptions & 0x1) == 0 && iCount == 0`.
//! 2. **Windows XP SP3 `shell32.dll`** (`ref-xp3-fd3qyzlu`, `#648` `_SHWaitOp_Operate@8`
//!    RVA `0xf5767` -> `0xf5631`) and **Windows Server 2003 SP2 `shell32.dll`**
//!    (`ref-ws03-qlh_1760`, `#648` RVA `0x699da` -> `0x69a12`):
//!    - Confirmed ABI `void WINAPI SHWaitOp_Operate(HANDLE hMem, DWORD dwProcId)`
//!      (`ret 8` stdcall) with identical packet layout and `SHWaitOp_OperateInternal`
//!      option semantics.
//!
//! `SignalFileOpen` (`ShlObj_core.h`) announces an explicit open, independent of
//! changes to filesystem content. Do not treat a `CreateFile` probe or a shell
//! change notification as an open by the destination application.

use super::{decode_pidl_bytes_to_path, MAX_PATH_CHARS};
use crate::handles::{self, Event, KObject, WaitResult};
use crate::kernel32::{file, memory, process, threads};
use crate::misc::shlwapi::{SHLockShared, SHUnlockShared};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::collections::BTreeMap;
use std::ptr::{self, null, null_mut};
use std::sync::{Arc, Mutex};

const WOPO_CREATE: DWORD = 1;
const WOPO_DEC: DWORD = 2;
const WOPO_INC: DWORD = 4;
const WOPO_SIGNAL: DWORD = 8;
const WOPO_ALL: DWORD = WOPO_CREATE | WOPO_DEC | WOPO_INC | WOPO_SIGNAL;

const ADD: DWORD = WOPO_CREATE;
const REMOVE: DWORD = WOPO_DEC;
const WAIT: DWORD = WOPO_INC;
const MAX_PENDING: usize = 4096;

/// `SHAllocShared` prepends a 4-byte unsigned payload length before the view.
const SHARED_SIZE_PREFIX: usize = 4;

/// Fixed 32-bit wire layout of a shared `WAITOP` packet (`SHWaitOp_Create`).
const WAITOP_HEVENT_OFFSET: usize = 0x0c;
const WAITOP_IDL_OFFSET: usize = 0x14;
const WAITOP_MIN_SIZE: usize = 0x18;

/// Upper bound on a single PIDL byte length for file-open waits (64 KiB).
const MAX_PIDL_BYTES: usize = 0x1_0000;
const MAX_WAITOP_PAYLOAD: usize = WAITOP_MIN_SIZE + MAX_PIDL_BYTES;

const DUPLICATE_SAME_ACCESS: DWORD = 2;

struct Pending {
    /// Real guest kernel event (auto-reset, initially unsignaled, unnamed).
    event: Arc<Event>,
    /// Internal manual-reset wake event (never exposed as a guest handle) so
    /// removing an entry wakes blocked `SHWaitForFileToOpen` waiters without
    /// falsely signaling `event`.
    cancelled: Arc<Event>,
}

struct WaitEntry {
    pending: Arc<Pending>,
    /// Table-owned guest event handle (`HANDLE` as `usize`). Closed on unlink
    /// only if the handle slot still resolves to `pending.event` (preventing
    /// closing a recycled handle if the guest closed it early).
    handle: usize,
    /// Reference count maintained by `SHWaitOp_Operate` (`WOPO_INC` / `WOPO_DEC`).
    ref_count: u32,
}

static OPEN_FILES: Mutex<BTreeMap<String, WaitEntry>> = Mutex::new(BTreeMap::new());

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                threads::CloseHandle(self.0);
            }
        }
    }
}

struct SharedViewGuard(*mut u8);

impl SharedViewGuard {
    fn as_ptr(&self) -> *mut u8 {
        self.0
    }
}

impl Drop for SharedViewGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SHUnlockShared(self.0.cast());
            }
        }
    }
}

/// Checked, TOCTOU-free reader for a guest `LPCITEMIDLIST`.
///
/// Validates allocator heap extent (when heap-owned) and page readability on
/// every `SHITEMID` chunk before copying into an owned buffer, preventing
/// guard-page faults and concurrent length-mutation races.
unsafe fn read_pidl_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let base = pidl as usize;
    let heap_extent = crate::heap::size(pidl.cast_mut().cast());
    let mut out = Vec::<u8>::new();
    let mut off = 0usize;
    loop {
        let hdr_end = off.checked_add(2)?;
        if hdr_end > MAX_PIDL_BYTES {
            return None;
        }
        if let Some(ext) = heap_extent {
            if hdr_end > ext {
                return None;
            }
        }
        let addr = base.checked_add(off)?;
        let mut header = [0; 2];
        if !memory::guest_io_accessible(addr, 2, false)
            || memory::read_guest_io_bytes(addr as *const u8, &mut header).is_err()
        {
            return None;
        }
        let cb = u16::from_le_bytes(header) as usize;
        if cb == 0 {
            out.try_reserve_exact(2).ok()?;
            out.extend_from_slice(&[0, 0]);
            return Some(out);
        }
        if cb < 2 {
            return None;
        }
        let item_end = off.checked_add(cb)?;
        if item_end.checked_add(2)? > MAX_PIDL_BYTES {
            return None;
        }
        if let Some(ext) = heap_extent {
            if item_end > ext {
                return None;
            }
        }
        if !memory::guest_io_accessible(addr, cb, false) {
            return None;
        }
        out.try_reserve(cb).ok()?;
        let start = out.len();
        out.resize(start + cb, 0);
        out[start..start + 2].copy_from_slice(&(cb as u16).to_le_bytes());
        memory::read_guest_io_bytes((addr + 2) as *const u8, &mut out[start + 2..]).ok()?;
        off = item_end;
    }
}

/// Strictly parses a bounded `ITEMIDLIST` from an owned packet snapshot slice.
fn parse_inline_pidl(bytes: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    loop {
        let hdr = bytes.get(pos..pos + 2)?;
        let cb = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
        if cb == 0 {
            let total = pos + 2;
            if total > MAX_PIDL_BYTES {
                return None;
            }
            return Some(&bytes[..total]);
        }
        if cb < 2 {
            return None;
        }
        pos = pos.checked_add(cb)?;
        if pos > MAX_PIDL_BYTES || pos > bytes.len() {
            return None;
        }
    }
}

fn file_key_from_bytes(data: &[u8]) -> Option<String> {
    let name = decode_pidl_bytes_to_path(data)?;
    if name.len() <= 3 || name.encode_utf16().count() >= MAX_PATH_CHARS {
        return None;
    }
    Some(crate::path::normalize(&name).to_lowercase())
}

unsafe fn file_key(pidl: *const u8) -> Option<String> {
    let data = read_pidl_checked(pidl)?;
    file_key_from_bytes(&data)
}

unsafe fn create_wait_entry() -> Result<WaitEntry, DWORD> {
    let handle = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
    if handle.is_null() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let Some(event) = handles::get_as::<Event>(handle) else {
        threads::CloseHandle(handle);
        return Err(err::ERROR_INVALID_HANDLE);
    };
    if u32::try_from(handle as usize).is_err() {
        handles::close(handle);
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(WaitEntry {
        pending: Arc::new(Pending {
            event,
            cancelled: Arc::new(Event::new(true, false, None)),
        }),
        handle: handle as usize,
        ref_count: 0,
    })
}

/// Returns a live 32-bit guest `HANDLE` referring to `entry.pending.event`.
/// Never returns a closed handle or a handle slot recycled for another object.
unsafe fn ensure_live_handle(entry: &mut WaitEntry) -> Result<u32, DWORD> {
    let current = entry.handle as HANDLE;
    if handles::get_as::<Event>(current).is_some_and(|e| Arc::ptr_eq(&e, &entry.pending.event)) {
        return u32::try_from(entry.handle).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let fresh = handles::insert(Arc::clone(&entry.pending.event) as Arc<dyn KObject>);
    let Ok(narrow) = u32::try_from(fresh as usize) else {
        handles::close(fresh);
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    entry.handle = fresh as usize;
    Ok(narrow)
}

/// Completes removal of an unlinked wait entry: wakes blocked waiters via
/// `cancelled` without falsely signaling `event`, and closes the table-owned
/// handle only if it still refers to the same `Event` object.
fn finish_removed_entry(entry: WaitEntry) {
    entry.pending.cancelled.set();
    let h = entry.handle as HANDLE;
    if handles::get_as::<Event>(h).is_some_and(|e| Arc::ptr_eq(&e, &entry.pending.event)) {
        handles::close(h);
    }
}

/// Pins and validates a genuine `SHAllocShared` private section handle owned by
/// `dw_proc_id == GetCurrentProcessId()`, then maps it via `SHLockShared`.
unsafe fn lock_waitop_packet(
    h_mem: HANDLE,
    dw_proc_id: DWORD,
) -> Result<(SharedViewGuard, usize), DWORD> {
    if h_mem.is_null() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if dw_proc_id == 0 || dw_proc_id != process::GetCurrentProcessId() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    // Hold our own duplicate section handle across validation and lock so a
    // concurrent `SHFreeShared` / `CloseHandle` cannot race or recycle `h_mem`.
    let current = process::GetCurrentProcess();
    let mut dup: HANDLE = null_mut();
    if threads::DuplicateHandle(
        current,
        h_mem,
        current,
        &mut dup,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
    {
        let code = last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_INVALID_HANDLE
        });
    }
    let _dup_guard = HandleGuard(dup);

    let grant = file::SharedOutput::acquire(dup).map_err(|_| err::ERROR_INVALID_HANDLE)?;
    if !grant.is_shell_shared() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let Some(extent_u64) = file::mapping_size(dup) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    if extent_u64 < (SHARED_SIZE_PREFIX + WAITOP_MIN_SIZE) as u64
        || extent_u64 > (SHARED_SIZE_PREFIX + MAX_WAITOP_PAYLOAD) as u64
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let extent_bytes = extent_u64 as usize;

    let view = SHLockShared(dup, dw_proc_id);
    drop(_dup_guard);
    if view.is_null() {
        let code = last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_INVALID_HANDLE
        });
    }
    let guard = SharedViewGuard(view.cast::<u8>());

    let payload_len = guard
        .as_ptr()
        .sub(SHARED_SIZE_PREFIX)
        .cast::<u32>()
        .read_unaligned() as usize;
    if payload_len != extent_bytes - SHARED_SIZE_PREFIX
        || payload_len < WAITOP_MIN_SIZE
        || payload_len > MAX_WAITOP_PAYLOAD
    {
        return Err(err::ERROR_INVALID_DATA);
    }

    Ok((guard, payload_len))
}

fn fail(error: DWORD) -> BOOL {
    set_last_error(error);
    FALSE
}

pub unsafe extern "win64" fn SignalFileOpen(pidl: *const u8) -> BOOL {
    let Some(key) = file_key(pidl) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let event = {
        let files = OPEN_FILES.lock().unwrap();
        let Some(entry) = files.get(&key) else {
            return fail(err::ERROR_NOT_FOUND);
        };
        Arc::clone(&entry.pending.event)
    };
    event.set();
    TRUE
}

pub(super) unsafe extern "win64" fn SHWaitForFileToOpen(
    pidl: *const u8,
    flags: DWORD,
    timeout: DWORD,
) -> BOOL {
    if flags == 0 || flags & !(ADD | REMOVE | WAIT) != 0 {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    let Some(key) = file_key(pidl) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let pending = {
        let mut files = OPEN_FILES.lock().unwrap();
        if let Some(entry) = files.get(&key) {
            Arc::clone(&entry.pending)
        } else if flags & ADD != 0 {
            if files.len() >= MAX_PENDING {
                return fail(err::ERROR_NOT_ENOUGH_QUOTA);
            }
            let entry = match create_wait_entry() {
                Ok(entry) => entry,
                Err(code) => return fail(code),
            };
            let pending = Arc::clone(&entry.pending);
            files.insert(key.clone(), entry);
            pending
        } else {
            return fail(err::ERROR_NOT_FOUND);
        }
    };

    let outcome = if flags & WAIT == 0 {
        Some(true)
    } else {
        let objs: [Arc<dyn KObject>; 2] = [
            Arc::clone(&pending.event) as Arc<dyn KObject>,
            Arc::clone(&pending.cancelled) as Arc<dyn KObject>,
        ];
        match handles::wait_for(&objs, false, timeout, false) {
            WaitResult::Object(0) => Some(true),
            WaitResult::Object(1) => {
                // If signaled and immediately removed (e.g., WOPO_SIGNAL with
                // ref_count == 0), consume the signal instead of failing.
                let ev: [Arc<dyn KObject>; 1] = [Arc::clone(&pending.event) as Arc<dyn KObject>];
                if handles::wait_for(&ev, false, 0, false) == WaitResult::Object(0) {
                    Some(true)
                } else {
                    Some(false)
                }
            }
            WaitResult::Timeout => None,
            _ => Some(false),
        }
    };

    if flags & REMOVE != 0 {
        let removed = {
            let mut files = OPEN_FILES.lock().unwrap();
            // An older waiter must never remove a replacement for the same path,
            // nor destroy an entry still referenced by multiple SHWaitOp holders.
            if let Some(entry) = files.get_mut(&key) {
                if Arc::ptr_eq(&entry.pending, &pending) {
                    if entry.ref_count > 1 {
                        entry.ref_count -= 1;
                        None
                    } else {
                        files.remove(&key)
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            finish_removed_entry(entry);
        }
    }

    match outcome {
        Some(true) => TRUE,
        Some(false) => fail(err::ERROR_NOT_FOUND),
        None => fail(err::ERROR_TIMEOUT),
    }
}

/// `shell32.dll!SHWaitOp_Operate` (`#648`).
///
/// Locks a guest `SHAllocShared` `WAITOP` packet via `SHLockShared`, executes
/// the requested `WOPO_*` wait-list operation (`0x1` create, `0x2` dec/remove,
/// `0x4` inc, `0x8` signal) against the unified file-open wait table backed by
/// real guest events, writes the 32-bit resulting event `HANDLE` (or `0`) into
/// `pwo->hEvent` (`+0x0c`), and unlocks the shared view.
pub unsafe extern "win64" fn SHWaitOp_Operate(h_mem: HANDLE, dw_proc_id: DWORD) {
    let (guard, payload_len) = match lock_waitop_packet(h_mem, dw_proc_id) {
        Ok(locked) => locked,
        Err(code) => {
            set_last_error(code);
            return;
        }
    };

    let base = guard.as_ptr();
    let mut snapshot = vec![0u8; payload_len];
    ptr::copy_nonoverlapping(base, snapshot.as_mut_ptr(), payload_len);

    let cb_size = u32::from_le_bytes(snapshot[0..4].try_into().unwrap()) as usize;
    let dw_options = u32::from_le_bytes(snapshot[4..8].try_into().unwrap());
    if cb_size != payload_len {
        drop(guard);
        set_last_error(err::ERROR_INVALID_DATA);
        return;
    }
    if dw_options & !WOPO_ALL != 0 {
        drop(guard);
        set_last_error(err::ERROR_INVALID_FLAGS);
        return;
    }

    let Some(pidl_bytes) = parse_inline_pidl(&snapshot[WAITOP_IDL_OFFSET..cb_size]) else {
        drop(guard);
        set_last_error(err::ERROR_INVALID_DATA);
        return;
    };

    let Some(key) = file_key_from_bytes(pidl_bytes) else {
        base.add(WAITOP_HEVENT_OFFSET)
            .cast::<u32>()
            .write_unaligned(0);
        drop(guard);
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return;
    };

    let mut out_handle: u32 = 0;
    let mut err_code: Option<DWORD> = None;
    let mut removed: Option<WaitEntry> = None;

    {
        let mut files = OPEN_FILES.lock().unwrap();
        if !files.contains_key(&key) && (dw_options & WOPO_CREATE) != 0 {
            if files.len() >= MAX_PENDING {
                err_code = Some(err::ERROR_NOT_ENOUGH_QUOTA);
            } else {
                match create_wait_entry() {
                    Ok(entry) => {
                        files.insert(key.clone(), entry);
                    }
                    Err(code) => {
                        err_code = Some(code);
                    }
                }
            }
        }

        if err_code.is_none() {
            if let Some(entry) = files.get_mut(&key) {
                if (dw_options & WOPO_INC) != 0 {
                    entry.ref_count = entry.ref_count.saturating_add(1);
                }
                if (dw_options & WOPO_SIGNAL) != 0 {
                    entry.pending.event.set();
                }
                if (dw_options & WOPO_DEC) != 0 {
                    entry.ref_count = entry.ref_count.saturating_sub(1);
                }
                if (dw_options & WOPO_CREATE) == 0 && entry.ref_count == 0 {
                    removed = files.remove(&key);
                    out_handle = 0;
                } else {
                    match ensure_live_handle(entry) {
                        Ok(h) => out_handle = h,
                        Err(code) => {
                            out_handle = 0;
                            err_code = Some(code);
                        }
                    }
                }
            }
        }
    }

    if let Some(entry) = removed {
        finish_removed_entry(entry);
    }

    base.add(WAITOP_HEVENT_OFFSET)
        .cast::<u32>()
        .write_unaligned(out_handle);
    drop(guard);
    if let Some(code) = err_code {
        set_last_error(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shlwapi::{SHAllocShared, SHFreeShared};

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const WAIT_FAILED: u32 = 0xFFFF_FFFF;

    unsafe fn pack_waitop(
        cb_size_override: Option<u32>,
        dw_options: u32,
        sentinel_handle: u32,
        pidl: Option<&[u8]>,
        total_override: Option<usize>,
        pid: u32,
    ) -> HANDLE {
        let pidl_len = pidl.map_or(0, |p| p.len());
        let default_total = WAITOP_MIN_SIZE + pidl_len;
        let total = total_override.unwrap_or(default_total);
        let mut buf = vec![0u8; total];
        if total >= 4 {
            let cb = cb_size_override.unwrap_or(default_total as u32);
            buf[0..4].copy_from_slice(&cb.to_le_bytes());
        }
        if total >= 8 {
            buf[4..8].copy_from_slice(&dw_options.to_le_bytes());
        }
        if total >= 16 {
            buf[WAITOP_HEVENT_OFFSET..WAITOP_HEVENT_OFFSET + 4]
                .copy_from_slice(&sentinel_handle.to_le_bytes());
        }
        if let Some(p) = pidl {
            if WAITOP_IDL_OFFSET + p.len() <= total {
                buf[WAITOP_IDL_OFFSET..WAITOP_IDL_OFFSET + p.len()].copy_from_slice(p);
            }
        }
        SHAllocShared(buf.as_ptr().cast(), buf.len() as u32, pid)
    }

    unsafe fn read_waitop_handle(h_mem: HANDLE, pid: u32) -> u32 {
        let view = SHLockShared(h_mem, pid).cast::<u8>();
        assert!(!view.is_null());
        let h = view
            .add(WAITOP_HEVENT_OFFSET)
            .cast::<u32>()
            .read_unaligned();
        assert_eq!(SHUnlockShared(view.cast()), TRUE);
        h
    }

    #[test]
    fn waits_are_scoped_to_logical_files_and_expire() {
        unsafe {
            let before = handles::live_count();
            let mut raw = vec![0xaa];
            raw.extend(
                super::super::build_pidl_bytes_for_path(r"Q:\Watch\β.bin", false, 2, 32).unwrap(),
            );
            let item = raw.as_ptr().add(1);
            let other =
                super::super::build_pidl_bytes_for_path(r"Q:\Watch\other", false, 7, 0).unwrap();
            let updated =
                super::super::build_pidl_bytes_for_path(r"q:\watch\Β.BIN", false, 9, 0).unwrap();
            assert_eq!(SignalFileOpen(null()), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, 0x80, 0), FALSE);
            assert_eq!(SignalFileOpen(item), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, ADD, 0), TRUE);
            assert_eq!(SHWaitForFileToOpen(item, WAIT, 1), FALSE);
            assert_eq!(last_error(), err::ERROR_TIMEOUT);
            assert_eq!(SignalFileOpen(other.as_ptr()), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, WAIT, 0), FALSE);
            let worker = std::thread::spawn(move || SignalFileOpen(updated.as_ptr()));
            assert_eq!(SHWaitForFileToOpen(item, WAIT | REMOVE, 5000), TRUE);
            assert_eq!(worker.join().unwrap(), TRUE);
            assert_eq!(SignalFileOpen(item), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, ADD | WAIT | REMOVE, 0), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, REMOVE, 0), FALSE);
            assert_eq!(handles::live_count(), before);
        }
    }

    #[test]
    fn waitop_operate_positive_refcount_and_unified_events() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let before = handles::live_count();

            let pidl_a =
                super::super::build_pidl_bytes_for_path(r"Q:\WaitOp\Alpha.dat", false, 16, 0)
                    .unwrap();
            let pidl_a_upper =
                super::super::build_pidl_bytes_for_path(r"q:\waitop\ALPHA.DAT", false, 32, 0)
                    .unwrap();
            let pidl_b =
                super::super::build_pidl_bytes_for_path(r"Q:\WaitOp\Beta.dat", false, 8, 0)
                    .unwrap();

            // 1. WOPO_CREATE | WOPO_INC creates one real auto-reset guest event with ref_count = 1.
            let p_create = pack_waitop(
                None,
                WOPO_CREATE | WOPO_INC,
                0xDEAD_BEEF,
                Some(&pidl_a),
                None,
                pid,
            );
            assert!(!p_create.is_null());
            SHWaitOp_Operate(p_create, pid);
            let h1 = read_waitop_handle(p_create, pid);
            assert_ne!(h1, 0);
            assert_ne!(h1, 0xDEAD_BEEF);
            assert_eq!(SHFreeShared(p_create, pid), TRUE);

            // Real guest event starts unsignaled.
            assert_eq!(
                threads::WaitForSingleObject(h1 as usize as HANDLE, 0),
                WAIT_TIMEOUT
            );

            // 2. Second WOPO_CREATE + WOPO_INC reuses the exact same handle (no handle leak) and bumps ref_count to 2.
            let p_inc = pack_waitop(None, WOPO_INC, 0, Some(&pidl_a_upper), None, pid);
            SHWaitOp_Operate(p_inc, pid);
            let h2 = read_waitop_handle(p_inc, pid);
            assert_eq!(h2, h1);
            assert_eq!(SHFreeShared(p_inc, pid), TRUE);

            // 3. SignalFileOpen signals the unified real guest event (auto-reset).
            assert_eq!(SignalFileOpen(pidl_b.as_ptr()), FALSE);
            assert_eq!(SignalFileOpen(pidl_a_upper.as_ptr()), TRUE);
            assert_eq!(
                threads::WaitForSingleObject(h1 as usize as HANDLE, 0),
                WAIT_OBJECT_0
            );
            assert_eq!(
                threads::WaitForSingleObject(h1 as usize as HANDLE, 0),
                WAIT_TIMEOUT
            );

            // 4. WOPO_SIGNAL wakes a blocked SHWaitForFileToOpen thread on the same path.
            let pidl_sig = pidl_a_upper.clone();
            let worker = std::thread::spawn(move || {
                let pkt = pack_waitop(None, WOPO_SIGNAL, 0, Some(&pidl_sig), None, pid);
                assert!(!pkt.is_null());
                SHWaitOp_Operate(pkt, pid);
                let out = read_waitop_handle(pkt, pid);
                assert_eq!(SHFreeShared(pkt, pid), TRUE);
                out
            });
            assert_eq!(SHWaitForFileToOpen(pidl_a.as_ptr(), WAIT, 5000), TRUE);
            assert_eq!(worker.join().unwrap(), h1);

            // 5. First WOPO_DEC drops ref_count 2 -> 1 (entry stays alive, returns h1).
            let p_dec1 = pack_waitop(None, WOPO_DEC, 0, Some(&pidl_a), None, pid);
            SHWaitOp_Operate(p_dec1, pid);
            assert_eq!(read_waitop_handle(p_dec1, pid), h1);
            assert_eq!(SHFreeShared(p_dec1, pid), TRUE);

            // 6. Second WOPO_DEC drops ref_count 1 -> 0 (unlinks, closes h1, writes 0).
            let p_dec2 = pack_waitop(None, WOPO_DEC, 0xCAFE_BABE, Some(&pidl_a_upper), None, pid);
            SHWaitOp_Operate(p_dec2, pid);
            assert_eq!(read_waitop_handle(p_dec2, pid), 0);
            assert_eq!(SHFreeShared(p_dec2, pid), TRUE);

            // Handle was genuinely closed and entry is gone.
            assert_eq!(
                threads::WaitForSingleObject(h1 as usize as HANDLE, 0),
                WAIT_FAILED
            );
            assert_eq!(SignalFileOpen(pidl_a.as_ptr()), FALSE);

            // 7. WOPO_CREATE alone (ref_count = 0) + DuplicateHandle + WOPO_SIGNAL:
            //    signals the underlying event, closes the table handle, writes 0.
            let p_c0 = pack_waitop(None, WOPO_CREATE, 0, Some(&pidl_b), None, pid);
            SHWaitOp_Operate(p_c0, pid);
            let hb = read_waitop_handle(p_c0, pid);
            assert_ne!(hb, 0);
            assert_eq!(SHFreeShared(p_c0, pid), TRUE);

            let cur = process::GetCurrentProcess();
            let mut hdup: HANDLE = null_mut();
            assert_eq!(
                threads::DuplicateHandle(
                    cur,
                    hb as usize as HANDLE,
                    cur,
                    &mut hdup,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                TRUE
            );
            let p_s0 = pack_waitop(None, WOPO_SIGNAL, 0x1234_5678, Some(&pidl_b), None, pid);
            SHWaitOp_Operate(p_s0, pid);
            assert_eq!(read_waitop_handle(p_s0, pid), 0);
            assert_eq!(SHFreeShared(p_s0, pid), TRUE);

            assert_eq!(
                threads::WaitForSingleObject(hb as usize as HANDLE, 0),
                WAIT_FAILED
            );
            assert_eq!(threads::WaitForSingleObject(hdup, 0), WAIT_OBJECT_0);
            assert_eq!(threads::CloseHandle(hdup), TRUE);

            // 8. Premature guest CloseHandle + handle reuse protection:
            //    never closes or signals a recycled handle slot.
            let p_reuse = pack_waitop(None, WOPO_CREATE | WOPO_INC, 0, Some(&pidl_b), None, pid);
            SHWaitOp_Operate(p_reuse, pid);
            let h_stolen = read_waitop_handle(p_reuse, pid);
            assert_ne!(h_stolen, 0);
            assert_eq!(SHFreeShared(p_reuse, pid), TRUE);
            assert_eq!(threads::CloseHandle(h_stolen as usize as HANDLE), TRUE);

            let unrelated = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!unrelated.is_null());

            assert_eq!(SignalFileOpen(pidl_b.as_ptr()), TRUE);
            assert_eq!(threads::WaitForSingleObject(unrelated, 0), WAIT_TIMEOUT);

            let p_refresh = pack_waitop(None, WOPO_CREATE, 0, Some(&pidl_b), None, pid);
            SHWaitOp_Operate(p_refresh, pid);
            let h_fresh = read_waitop_handle(p_refresh, pid);
            assert_ne!(h_fresh, 0);
            assert_ne!(h_fresh as usize, unrelated as usize);
            assert_eq!(SHFreeShared(p_refresh, pid), TRUE);

            let p_cleanup = pack_waitop(None, WOPO_DEC, 0, Some(&pidl_b), None, pid);
            SHWaitOp_Operate(p_cleanup, pid);
            assert_eq!(read_waitop_handle(p_cleanup, pid), 0);
            assert_eq!(SHFreeShared(p_cleanup, pid), TRUE);

            // Unrelated event must remain live and unsignaled.
            assert_eq!(threads::WaitForSingleObject(unrelated, 0), WAIT_TIMEOUT);
            assert_eq!(threads::CloseHandle(unrelated), TRUE);

            assert_eq!(handles::live_count(), before);
        }
    }

    #[test]
    fn waitop_operate_negative_validation_and_guard_pages() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let before = handles::live_count();
            let pidl = super::super::build_pidl_bytes_for_path(r"Q:\WaitOp\Guard.bin", false, 4, 0)
                .unwrap();

            // 1. NULL handle, raw pointer, non-section handle, wrong PID, freed handle.
            set_last_error(0);
            SHWaitOp_Operate(null_mut(), pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            let mut fake_buf = [0u8; 0x40];
            fake_buf[0..4].copy_from_slice(&(0x40u32).to_le_bytes());
            fake_buf[4..8].copy_from_slice(&WOPO_CREATE.to_le_bytes());
            fake_buf[WAITOP_HEVENT_OFFSET..WAITOP_HEVENT_OFFSET + 4]
                .copy_from_slice(&0xA5A5_5A5Au32.to_le_bytes());
            set_last_error(0);
            SHWaitOp_Operate(fake_buf.as_mut_ptr().cast(), pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                u32::from_le_bytes(fake_buf[12..16].try_into().unwrap()),
                0xA5A5_5A5A
            );

            let ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            set_last_error(0);
            SHWaitOp_Operate(ev, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(threads::CloseHandle(ev), TRUE);

            // A raw section cannot impersonate SHAllocShared even with a
            // correct prefix, packet length and inline PIDL.
            let raw_map = file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                memory::PAGE_READWRITE,
                0,
                0x100,
                null(),
            );
            assert!(!raw_map.is_null());
            let forged = file::MapViewOfFile(raw_map, 6, 0, 0, 0).cast::<u8>();
            assert!(!forged.is_null());
            forged.cast::<u32>().write_unaligned(0xfc);
            forged.add(4).cast::<u32>().write_unaligned(0xfc);
            forged.add(8).cast::<u32>().write_unaligned(WOPO_CREATE);
            assert!(pidl.len() <= 0xfc - WAITOP_IDL_OFFSET);
            ptr::copy_nonoverlapping(pidl.as_ptr(), forged.add(4 + WAITOP_IDL_OFFSET), pidl.len());
            assert_eq!(file::UnmapViewOfFile(forged.cast()), TRUE);
            set_last_error(0);
            SHWaitOp_Operate(raw_map, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(threads::CloseHandle(raw_map), TRUE);

            let exec_map = file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                memory::PAGE_EXECUTE_READWRITE,
                0,
                0x100,
                null(),
            );
            assert!(!exec_map.is_null());
            set_last_error(0);
            SHWaitOp_Operate(exec_map, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(threads::CloseHandle(exec_map), TRUE);

            // Wrong PID & freed handle.
            let valid = pack_waitop(None, WOPO_CREATE, 0x1111_2222, Some(&pidl), None, pid);
            assert!(!valid.is_null());
            set_last_error(0);
            SHWaitOp_Operate(valid, 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read_waitop_handle(valid, pid), 0x1111_2222);
            set_last_error(0);
            SHWaitOp_Operate(valid, pid ^ 0x5555);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read_waitop_handle(valid, pid), 0x1111_2222);
            assert_eq!(SHFreeShared(valid, pid), TRUE);

            set_last_error(0);
            SHWaitOp_Operate(valid, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            // 2. Undersized, oversized, bad cbSize, invalid flags, malformed inline PIDL, empty PIDL.
            let tiny = SHAllocShared([0u8; 16].as_ptr().cast(), 16, pid);
            assert!(!tiny.is_null());
            set_last_error(0);
            SHWaitOp_Operate(tiny, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(SHFreeShared(tiny, pid), TRUE);

            let huge = SHAllocShared(null(), (MAX_WAITOP_PAYLOAD + 4) as u32, pid);
            assert!(!huge.is_null());
            set_last_error(0);
            SHWaitOp_Operate(huge, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(SHFreeShared(huge, pid), TRUE);

            let bad_cb_zero =
                pack_waitop(Some(0), WOPO_CREATE, 0x5555_6666, Some(&pidl), None, pid);
            SHWaitOp_Operate(bad_cb_zero, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(read_waitop_handle(bad_cb_zero, pid), 0x5555_6666);
            assert_eq!(SHFreeShared(bad_cb_zero, pid), TRUE);

            let bad_cb_over = pack_waitop(
                Some((WAITOP_MIN_SIZE + pidl.len() + 4) as u32),
                WOPO_CREATE,
                0x5555_6666,
                Some(&pidl),
                None,
                pid,
            );
            SHWaitOp_Operate(bad_cb_over, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(read_waitop_handle(bad_cb_over, pid), 0x5555_6666);
            assert_eq!(SHFreeShared(bad_cb_over, pid), TRUE);

            let bad_flags = pack_waitop(None, 0x80, 0x7777_8888, Some(&pidl), None, pid);
            SHWaitOp_Operate(bad_flags, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(read_waitop_handle(bad_flags, pid), 0x7777_8888);
            assert_eq!(SHFreeShared(bad_flags, pid), TRUE);

            let bad_pidl_cb1 = [1u8, 0, 0, 0];
            let p_cb1 = pack_waitop(
                None,
                WOPO_CREATE,
                0x9999_AAAA,
                Some(&bad_pidl_cb1),
                None,
                pid,
            );
            SHWaitOp_Operate(p_cb1, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(read_waitop_handle(p_cb1, pid), 0x9999_AAAA);
            assert_eq!(SHFreeShared(p_cb1, pid), TRUE);

            let bad_pidl_unterm = [6u8, 0, 0xAA, 0xBB, 0xCC, 0xDD];
            let p_unterm = pack_waitop(
                Some((WAITOP_IDL_OFFSET + bad_pidl_unterm.len()) as u32),
                WOPO_CREATE,
                0x9999_BBBB,
                Some(&bad_pidl_unterm),
                Some(WAITOP_IDL_OFFSET + bad_pidl_unterm.len()),
                pid,
            );
            SHWaitOp_Operate(p_unterm, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(read_waitop_handle(p_unterm, pid), 0x9999_BBBB);
            assert_eq!(SHFreeShared(p_unterm, pid), TRUE);

            // Empty PIDL (SHWaitOp_Create(opts, NULL, pid) shape) writes 0 and sets ERROR_INVALID_PARAMETER.
            let p_empty = pack_waitop(None, WOPO_CREATE, 0xBEEF_CAFE, None, None, pid);
            SHWaitOp_Operate(p_empty, pid);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read_waitop_handle(p_empty, pid), 0);
            assert_eq!(SHFreeShared(p_empty, pid), TRUE);

            // 3. 16 KiB (0x4000) guard-page boundary checks for SHWaitForFileToOpen,
            //    SignalFileOpen, and SHWaitOp_Operate.
            let region = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_RESERVE | memory::MEM_COMMIT,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    region.add(0x4000).cast(),
                    0x4000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot,
                ),
                FALSE
            );
            let boundary = region.add(0x4000);

            // Exact abutment succeeds.
            let exact = boundary.sub(pidl.len());
            ptr::copy_nonoverlapping(pidl.as_ptr(), exact, pidl.len());
            assert_eq!(SHWaitForFileToOpen(exact, ADD, 0), TRUE);
            assert_eq!(SignalFileOpen(exact), TRUE);
            assert_eq!(SHWaitForFileToOpen(exact, WAIT | REMOVE, 0), TRUE);

            // 1-byte straddle and guard page base fail cleanly without faulting.
            let straddle = boundary.sub(pidl.len() - 1);
            ptr::copy_nonoverlapping(pidl.as_ptr(), straddle, pidl.len() - 1);
            assert_eq!(SHWaitForFileToOpen(straddle, ADD, 0), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SignalFileOpen(straddle), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SHWaitForFileToOpen(boundary, ADD, 0), FALSE);
            assert_eq!(SignalFileOpen(boundary), FALSE);

            // Passing guard page address as hMem to SHWaitOp_Operate fails cleanly.
            set_last_error(0);
            SHWaitOp_Operate(boundary.cast(), pid);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            // 16 KiB-spanning shared packet (payload 0x4000 => mapping 0x4004) works cleanly.
            let p_16k = pack_waitop(
                Some(0x4000),
                WOPO_CREATE | WOPO_INC,
                0,
                Some(&pidl),
                Some(0x4000),
                pid,
            );
            assert!(!p_16k.is_null());
            SHWaitOp_Operate(p_16k, pid);
            let h_16k = read_waitop_handle(p_16k, pid);
            assert_ne!(h_16k, 0);
            assert_eq!(SHFreeShared(p_16k, pid), TRUE);

            let p_16k_dec = pack_waitop(None, WOPO_DEC, 0, Some(&pidl), None, pid);
            SHWaitOp_Operate(p_16k_dec, pid);
            assert_eq!(read_waitop_handle(p_16k_dec, pid), 0);
            assert_eq!(SHFreeShared(p_16k_dec, pid), TRUE);

            assert_ne!(
                memory::VirtualFree(region.cast(), 0, memory::MEM_RELEASE),
                FALSE
            );
            assert_eq!(handles::live_count(), before);
        }
    }
}
