//! Historical Windows NT 4.0 / Windows 2000 (`5.0`) `shell32.dll` shell
//! change-notification receiver exports replacing two Wine 12 stub rows in
//! `db/wine12_exports.tsv`:
//!   - `#643` `SHChangeNotifyReceive`
//!   - `#646` `SHChangeRegistrationReceive`
//!
//! # Primary static ABI & behavioral evidence (official Microsoft retail builds)
//! Verified read-only via PE headers, CodeView MSF 2.00 / 7.00 PDB public
//! symbol parsing, and x86/x64 disassembly against:
//!
//! 1. **Windows 2000 SP4 `shell32.dll` `5.0.3900.7105`** (KB921398 / MS06-045,
//!    `Machine=0x014c`, `ImageBase=0x7cf30000`, MSDL key `44B5F1A2246000`,
//!    SHA-256 `4eb671e5a7bc05489f3b9a337c04ad0f5b4e01258907ae1299066312c49521ed`)
//!    with matching MSDL **`shell32.dbg`** (`44B5F1A2246000`) and MSF 2.00
//!    **`shell32.pdb`** (`44B508211`):
//!    - `#643` `_SHChangeNotifyReceive@16` (RVA `0x1e227`):
//!      `VOID WINAPI SHChangeNotifyReceive(LONG lEvent, UINT uFlags, LPCITEMIDLIST pidl, LPCITEMIDLIST pidlExtra)`.
//!      Calls `GetTickCount()` and forwards `(lEvent, uFlags, pidl, pidlExtra, dwEventTime)`
//!      to `_SHChangeNotifyReceiveEx@20` (RVA `0x5bde8`).
//!      - `uFlags & 0x8000` (`SHCNF_ONLYNOTIFYINTERNALS`): skips client delivery
//!        (`__SHChangeNotifyAddEventToClientQueues@16`, RVA `0x5b4a4`).
//!      - `uFlags & 0x4000` (`SHCNF_NO_INTERNALS`): skips `_NotifyShellInternals@16`
//!        (RVA `0x5bca8`).
//!      - When `lEvent != 0` and `(uFlags & 0x8000) == 0`, delivers the PIDL-typed
//!        event to matching registered clients in the live notification table.
//!        Because `_SHChangeNotify@16` (RVA `0x1dff9`) converts path/DWORD inputs
//!        into PIDLs before forwarding the original `uFlags` into
//!        `_SHChangeNotifyTransmit@20` (RVA `0x5bee7`) -> `_SHChangeNotifyReceiveEx@20`,
//!        `pidl` and `pidlExtra` are always `LPCITEMIDLIST` pointers regardless of
//!        low-byte `SHCNF_TYPE` bits in `uFlags`.
//!    - `#646` `_SHChangeRegistrationReceive@8` (RVA `0x21906`):
//!      `BOOL WINAPI SHChangeRegistrationReceive(HANDLE hChangeRegistration, DWORD dwProcId)`.
//!      Locks the `SHAllocShared` `CHANGEREGISTRATION` packet via `SHLockShared`
//!      and unlocks it via `SHUnlockShared` before returning.
//!      Exact wire format verified against `_SHChangeRegistration_Create@36`
//!      (RVA `0x21862`), `_SHChangeNotifyRegister@24` (RVA `0x214bc`), and
//!      `_SHChangeNotifyDeregister@4` (RVA `0x5c715`) — 32-byte (`0x20`) header
//!      followed by optional inline `ITEMIDLIST`:
//!      - `+0x00`: `uCmd: u32` (`1` = register, `2` = deregister)
//!      - `+0x04`: `ulID: u32` (input ID for `uCmd == 2`; output ID written back
//!        in-place for `uCmd == 1`)
//!      - `+0x08`: `hwnd: u32` (32-bit sign-extended `HWND`, `LongToHandle`)
//!      - `+0x0c`: `uMsg: u32`
//!      - `+0x10`: `fSources: i32`
//!      - `+0x14`: `lEvents: i32`
//!      - `+0x18`: `fRecursive: BOOL`
//!      - `+0x1c`: `uidl: u32` (byte offset from packet start to inline PIDL, or `0`
//!        when `NULL`; `_SHChangeRegistration_Create` writes `0x20` when non-NULL)
//!      - `uCmd == 1`: registers a single `SHChangeNotifyEntry { pidl, fRecursive }`
//!        in the live notification table, writes the returned registration ID (`0` on
//!        failure) back into `[pcr + 0x04]`, unlocks, and returns `TRUE`.
//!      - `uCmd == 2`: deregisters `pcr->ulID` from the live notification table,
//!        unlocks, and returns the `BOOL` deregistration result.
//!      - Any other `uCmd` or lock/validation failure unlocks and returns `FALSE`.
//!
//! 2. **Cross-corroboration on later Windows releases**:
//!    - **Windows XP SP3 `shell32.dll` `6.0.2900.5512`** (`4802A111817000`, PDB
//!      `69B3829BB6884926A5B97BF04E812C6B2`) and **Windows Server 2003 SP2
//!      `shell32.dll` `6.0.3790.3959`** (`45D70ABB7fe000`): `#643` (`0xfadb6` /
//!      `0x1179c6`) was reduced to `ret 0x10` and `#646` (`0x32215` / `0x43cdd`)
//!      to `xor eax, eax; ret 8`.
//!    - **Windows 10 1507 x64 `10.0.10240.18608`** (`5ED612DC1524000`) and
//!      **Windows 11 24H2 x64 `10.0.26100.863`** (`CE9E2E1B6e6000`): `#643`
//!      forwards to `SHUNIMPL.#66` and `#646` forwards to `SHUNIMPL.#67`.
//!    - **Windows 11 24H2 x64 `windows.storage.dll` `10.0.26100.863`**
//!      (`320651F1822000`, PDB `3D78230DF041182ABEE03363FBB753851`):
//!      `CChangeNotify::_OnChangeRegistration` (`0x136130`, `movsxd rdx, dword ptr [rbx+0xc]`)
//!      and `CChangeRegistration::_Init` (`0x135cd0`) confirm that Win64
//!      shared-memory change-registration packets store `HWND` as a 32-bit
//!      sign-extended `DWORD` (`HandleToLong` / `LongToHandle`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::notify::{deliver_change, SHChangeNotifyDeregister, SHChangeNotifyRegister};
use crate::kernel32::{file, memory, process, threads};
use crate::misc::shlwapi::{SHLockShared, SHUnlockShared};
use crate::teb;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{self, null, null_mut};

/// `SHAllocShared` prepends a 4-byte unsigned payload length before the view.
const SHARED_SIZE_PREFIX: usize = 4;

/// Verified size of the Windows 2000 `CHANGEREGISTRATION` fixed header (`0x20`).
const CHANGEREG_HEADER_SIZE: usize = 0x20;

/// Verified `CHANGEREGISTRATION.uCmd` values (`_SHChangeRegistrationReceive@8`).
const SHCR_REGISTER: u32 = 1;
const SHCR_DEREGISTER: u32 = 2;

/// Upper bound on a single PIDL byte length (matches `shell32::pidl_byte_len`).
const MAX_PIDL_BYTES: usize = 0x10_0000;

/// Upper bound on accepted `CHANGEREGISTRATION` payload bytes.
const MAX_CHANGEREG_PAYLOAD: usize = CHANGEREG_HEADER_SIZE + MAX_PIDL_BYTES + 0x100;

/// `SHCNF_TYPE` mask (low byte) and internal receive flags verified in
/// Windows 2000 SP4 `_SHChangeNotifyReceiveEx@20` (RVA `0x5bde8`).
const SHCNF_TYPE_MASK: u32 = 0x0000_00ff;
const SHCNF_NO_INTERNALS: u32 = 0x0000_4000;
const SHCNF_NO_CLIENTS: u32 = 0x0000_8000;

const SHCNE_ASSOCCHANGED: u32 = 0x0800_0000;
const SHCNE_INTERRUPT: u32 = 0x8000_0000;

const DUPLICATE_SAME_ACCESS: u32 = 2;

/// Win64 `SHChangeNotifyEntry` layout (`{ LPCITEMIDLIST pidl; BOOL fRecursive; }`).
#[repr(C)]
struct ShChangeNotifyEntry {
    pidl: *const u8,
    recursive: BOOL,
}

/// RAII guard owning a private `SHLockShared` view so every exit path unlocks.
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

/// Checked unaligned reader for a guest `LPCITEMIDLIST`.
///
/// Validates heap extent (when allocator-owned) and page readability on every
/// `SHITEMID` chunk before copying into a private owned buffer, preventing
/// guard-page faults and TOCTOU races.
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
        if addr.checked_add(2).is_none() || memory::inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let cb = ptr::read_unaligned(addr as *const u16) as usize;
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
        if addr.checked_add(cb).is_none() || memory::inaccessible(addr, cb, false).is_some() {
            return None;
        }
        out.try_reserve(cb).ok()?;
        let start = out.len();
        out.resize(start + cb, 0);
        // Never copy a second, potentially changed guest length into the
        // validated chain that will be parsed by the notification code.
        out[start..start + 2].copy_from_slice(&(cb as u16).to_le_bytes());
        ptr::copy_nonoverlapping((addr + 2) as *const u8, out.as_mut_ptr().add(start + 2), cb - 2);
        off = item_end;
    }
}

/// Only parse the owned snapshot. A second guest view can still edit the packet.
fn read_inline_pidl(payload: &[u8], uidl: usize) -> Result<Option<&[u8]>, ()> {
    if uidl == 0 {
        return Ok(None);
    }
    if uidl < CHANGEREG_HEADER_SIZE || uidl >= payload.len() {
        return Err(());
    }
    let bytes = &payload[uidl..];
    let mut pos = 0usize;
    loop {
        let header = bytes.get(pos..pos + 2).ok_or(())?;
        let cb = u16::from_le_bytes([header[0], header[1]]) as usize;
        if cb == 0 {
            let total = pos + 2;
            if total > MAX_PIDL_BYTES {
                return Err(());
            }
            return Ok(Some(&bytes[..total]));
        }
        if cb < 2 {
            return Err(());
        }
        pos = pos.checked_add(cb).ok_or(())?;
        if pos > MAX_PIDL_BYTES || pos > bytes.len() {
            return Err(());
        }
    }
}

/// `shell32.dll!SHChangeNotifyReceive` (`#643`).
///
/// Receives a PIDL-based shell change notification and dispatches it through
/// the live guest notification table (`notify::SHChangeNotify`).
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`5.0.3900.7105`,
/// `_SHChangeNotifyReceive@16` RVA `0x1e227` -> `_SHChangeNotifyReceiveEx@20`
/// RVA `0x5bde8`).
pub unsafe extern "win64" fn SHChangeNotifyReceive(
    event: i32,
    flags: u32,
    pidl1: *const c_void,
    pidl2: *const c_void,
) {
    if event == 0 {
        return;
    }
    let kind = event as u32 & !SHCNE_INTERRUPT;
    if flags & SHCNF_NO_CLIENTS != 0 {
        if flags & SHCNF_NO_INTERNALS == 0 && kind == SHCNE_ASSOCCHANGED {
            super::wine_icons::invalidate_icon_cache();
        }
        return;
    }

    let copy1 = if pidl1.is_null() {
        None
    } else {
        match read_pidl_checked(pidl1.cast()) {
            Some(bytes) => Some(bytes),
            None => return,
        }
    };
    let copy2 = if pidl2.is_null() {
        None
    } else {
        match read_pidl_checked(pidl2.cast()) {
            Some(bytes) => Some(bytes),
            None => return,
        }
    };

    // `_SHChangeNotifyReceive@16` always accepts `LPCITEMIDLIST` payloads even
    // when forwarded `uFlags` still carries a low-byte `SHCNF_TYPE` tag.
    let idlist_flags = flags & !SHCNF_TYPE_MASK;
    let p1 = copy1
        .as_ref()
        .map_or(null(), |v| v.as_ptr().cast::<c_void>());
    let p2 = copy2
        .as_ref()
        .map_or(null(), |v| v.as_ptr().cast::<c_void>());
    deliver_change(event, idlist_flags, p1, p2, flags & SHCNF_NO_INTERNALS == 0);
}

/// `shell32.dll!SHChangeRegistrationReceive` (`#646`).
///
/// Locks a genuine `SHAllocShared` `CHANGEREGISTRATION` packet, executes
/// registration (`uCmd == 1`, writing the assigned ID back into `ulID`) or
/// deregistration (`uCmd == 2`) against the live guest notification table, and
/// unlocks the shared view.
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`5.0.3900.7105`,
/// `_SHChangeRegistrationReceive@8` RVA `0x21906` and
/// `_SHChangeRegistration_Create@36` RVA `0x21862`).
pub unsafe extern "win64" fn SHChangeRegistrationReceive(
    h_change_registration: HANDLE,
    dw_proc_id: DWORD,
) -> BOOL {
    if h_change_registration.is_null() {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if dw_proc_id != process::GetCurrentProcessId() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // Hold our own duplicate section handle across extent query and mapping so
    // a concurrent `SHFreeShared` on the caller's handle cannot race us.
    let current = process::GetCurrentProcess();
    let mut dup: HANDLE = null_mut();
    if threads::DuplicateHandle(
        current,
        h_change_registration,
        current,
        &mut dup,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
    {
        return FALSE;
    }
    let extent = file::mapping_size(dup);
    let view = if extent.is_some_and(|n| n <= (MAX_CHANGEREG_PAYLOAD + SHARED_SIZE_PREFIX) as u64)
        && file::SharedOutput::acquire(dup).is_ok()
    {
        SHLockShared(dup, dw_proc_id)
    } else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        null_mut()
    };
    threads::CloseHandle(dup);
    if view.is_null() {
        return FALSE;
    }
    let guard = SharedViewGuard(view.cast::<u8>());

    let extent_bytes = extent.unwrap_or(0) as usize;
    if extent_bytes < SHARED_SIZE_PREFIX + CHANGEREG_HEADER_SIZE {
        teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    }
    let base = guard.as_ptr();
    let payload_len = base
        .sub(SHARED_SIZE_PREFIX)
        .cast::<u32>()
        .read_unaligned() as usize;
    if payload_len < CHANGEREG_HEADER_SIZE
        || payload_len > extent_bytes - SHARED_SIZE_PREFIX
        || payload_len > MAX_CHANGEREG_PAYLOAD
    {
        teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    }

    let mut snapshot = vec![0u8; payload_len];
    ptr::copy_nonoverlapping(base, snapshot.as_mut_ptr(), payload_len);
    let word = |off| u32::from_le_bytes(snapshot[off..off + 4].try_into().unwrap());
    let u_cmd = word(0);
    let ul_id = word(4);
    let raw_hwnd = word(8);
    let u_msg = word(0x0c);
    let f_sources = word(0x10) as i32;
    let l_events = word(0x14) as i32;
    let f_recursive = word(0x18) as BOOL;
    let uidl = word(0x1c) as usize;

    match u_cmd {
        SHCR_REGISTER => {
            let Ok(inline_pidl) = read_inline_pidl(&snapshot, uidl) else {
                teb::set_last_error(err::ERROR_INVALID_DATA);
                return FALSE;
            };
            let entry = ShChangeNotifyEntry {
                pidl: inline_pidl.as_ref().map_or(null(), |v| v.as_ptr()),
                recursive: f_recursive,
            };
            // Sign-extend 32-bit wire HWND (`LongToHandle`), matching Windows
            // x64 shared-memory registration packets.
            let hwnd = (raw_hwnd as i32 as isize) as HWND;
            let new_id = SHChangeNotifyRegister(
                hwnd,
                f_sources,
                l_events,
                u_msg,
                1,
                (&entry as *const ShChangeNotifyEntry).cast(),
            );
            let reg_err = if new_id == 0 {
                Some(teb::last_error())
            } else {
                None
            };
            base.add(0x04).cast::<u32>().write_unaligned(new_id);
            drop(guard);
            if let Some(code) = reg_err {
                teb::set_last_error(code);
            }
            TRUE
        }
        SHCR_DEREGISTER => {
            let ok = SHChangeNotifyDeregister(ul_id);
            drop(guard);
            ok
        }
        _ => {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{SHChangeNotification_Lock, SHChangeNotification_Unlock};
    use crate::misc::shlwapi::{SHAllocShared, SHFreeShared};
    use crate::user32::window;
    use std::cell::{Cell, RefCell};

    type WorkerFn = unsafe extern "win64" fn(usize, HWND, u32, u32, usize, isize) -> HWND;

    const MSG_OLD: u32 = 0x8611;
    const MSG_NEW: u32 = 0x8612;
    const SHCNRF_SHELLLEVEL: i32 = 0x0002;
    const SHCNRF_NEWDELIVERY: i32 = 0x8000;
    const SHCNE_RENAMEITEM: i32 = 0x0000_0001;
    const SHCNE_CREATE: i32 = 0x0000_0002;
    const SHCNE_DELETE: i32 = 0x0000_0004;
    const SHCNE_UPDATEITEM: i32 = 0x0000_2000;
    const SHCNE_UPDATEIMAGE: i32 = 0x0000_8000;
    const SHCNE_ASSOCCHANGED_I: i32 = 0x0800_0000;

    #[derive(Debug, PartialEq)]
    struct SeenEvent {
        hwnd: usize,
        msg: u32,
        event: i32,
        paths: [Option<String>; 2],
        raw0_len: usize,
    }

    thread_local! {
        static SEEN: RefCell<Vec<SeenEvent>> = const { RefCell::new(Vec::new()) };
        static DEREG_SELF_ID: Cell<u32> = const { Cell::new(0) };
        static DESTROY_OTHER_HWND: Cell<usize> = const { Cell::new(0) };
    }

    unsafe fn pack_change_reg(
        u_cmd: u32,
        ul_id: u32,
        hwnd: HWND,
        u_msg: u32,
        f_sources: i32,
        l_events: i32,
        f_recursive: BOOL,
        uidl_override: Option<u32>,
        pidl: Option<&[u8]>,
        pid: u32,
    ) -> HANDLE {
        let uidl = uidl_override.unwrap_or_else(|| {
            if pidl.is_some() {
                CHANGEREG_HEADER_SIZE as u32
            } else {
                0
            }
        });
        let total = match pidl {
            Some(bytes) if uidl as usize >= CHANGEREG_HEADER_SIZE => {
                (uidl as usize).max(CHANGEREG_HEADER_SIZE) + bytes.len()
            }
            _ => CHANGEREG_HEADER_SIZE,
        };
        let mut buf = vec![0u8; total];
        buf[0x00..0x04].copy_from_slice(&u_cmd.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&ul_id.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&(hwnd as usize as u32).to_le_bytes());
        buf[0x0c..0x10].copy_from_slice(&u_msg.to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&f_sources.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&l_events.to_le_bytes());
        buf[0x18..0x1c].copy_from_slice(&f_recursive.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&uidl.to_le_bytes());
        if let Some(bytes) = pidl {
            if uidl as usize >= CHANGEREG_HEADER_SIZE {
                buf[uidl as usize..uidl as usize + bytes.len()].copy_from_slice(bytes);
            }
        }
        SHAllocShared(buf.as_ptr().cast(), buf.len() as u32, pid)
    }

    unsafe fn read_reg_ul_id(handle: HANDLE, pid: u32) -> u32 {
        let p = SHLockShared(handle, pid) as *const u8;
        assert!(!p.is_null());
        let id = p.add(0x04).cast::<u32>().read_unaligned();
        assert_eq!(SHUnlockShared(p.cast_mut().cast()), TRUE);
        id
    }

    unsafe extern "win64" fn test_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: usize,
        lp: isize,
    ) -> isize {
        if !matches!(msg, MSG_OLD | MSG_NEW) {
            return crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp);
        }
        let mut event = lp as i32;
        let mut pair = wp as *mut *mut u8;
        let lock = if msg == MSG_NEW {
            pair = null_mut();
            SHChangeNotification_Lock(wp as HANDLE, lp as u32, &mut pair, &mut event)
        } else {
            null_mut()
        };
        if !pair.is_null() {
            let mut raw0_len = 0usize;
            let paths = [0usize, 1].map(|i| {
                let p = pair.add(i).read_unaligned();
                let bytes = super::super::read_pidl_bytes(p);
                if i == 0 {
                    raw0_len = bytes.as_ref().map_or(0, Vec::len);
                }
                bytes.and_then(|v| super::super::decode_pidl_bytes_to_path(&v))
            });
            SEEN.with(|v| {
                v.borrow_mut().push(SeenEvent {
                    hwnd: hwnd as usize,
                    msg,
                    event,
                    paths,
                    raw0_len,
                });
            });
        }
        if !lock.is_null() {
            SHChangeNotification_Unlock(lock);
        }

        // Optional reentrant deregistration via SHChangeRegistrationReceive.
        let dereg_id = DEREG_SELF_ID.with(|c| c.replace(0));
        if dereg_id != 0 {
            let pid = process::GetCurrentProcessId();
            let pkt = pack_change_reg(
                SHCR_DEREGISTER,
                dereg_id,
                null_mut(),
                0,
                0,
                0,
                FALSE,
                None,
                None,
                pid,
            );
            assert!(!pkt.is_null());
            assert_eq!(SHChangeRegistrationReceive(pkt, pid), TRUE);
            assert_eq!(SHFreeShared(pkt, pid), TRUE);
        }

        // Optional reentrant destruction of a second subscriber window.
        let victim = DESTROY_OTHER_HWND.with(|c| c.replace(0));
        if victim != 0 {
            window::DestroyWindow(victim as HWND);
        }
        0
    }

    unsafe fn make_worker_window() -> HWND {
        let create: WorkerFn =
            std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 278).unwrap());
        let proc = crate::user32::register_typed_host_wndproc(test_wndproc);
        let hwnd = create(proc, -3isize as HWND, 0, 0, 0, 0);
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn registration_receive_and_notify_receive_roundtrip_old_and_new_delivery() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                crate::lookup("shell32.dll", "SHChangeNotifyReceive"),
                Some(SHChangeNotifyReceive as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 643),
                Some(SHChangeNotifyReceive as *const ())
            );
            assert_eq!(
                crate::lookup("shell32.dll", "SHChangeRegistrationReceive"),
                Some(SHChangeRegistrationReceive as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 646),
                Some(SHChangeRegistrationReceive as *const ())
            );

            SEEN.with(|v| v.borrow_mut().clear());
            let pid = process::GetCurrentProcessId();
            let hwnd = make_worker_window();

            let root_pidl =
                super::super::build_pidl_bytes_for_path(r"C:\shell196_root", true, 0, 0x10)
                    .unwrap();
            let child_pidl = super::super::build_pidl_bytes_for_path(
                r"C:\shell196_root\sub\alpha.txt",
                false,
                0,
                0x20,
            )
            .unwrap();
            let renamed_pidl = super::super::build_pidl_bytes_for_path(
                r"C:\shell196_root\sub\beta.txt",
                false,
                0,
                0x20,
            )
            .unwrap();
            let outside_pidl =
                super::super::build_pidl_bytes_for_path(r"C:\other_dir\x.txt", false, 0, 0x20)
                    .unwrap();

            // Register recursive new-delivery watch via genuine SHAllocShared packet
            // with standard uidl = 0x20.
            let reg_new = pack_change_reg(
                SHCR_REGISTER,
                0,
                hwnd,
                MSG_NEW,
                SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
                SHCNE_CREATE | SHCNE_RENAMEITEM | SHCNE_UPDATEIMAGE | SHCNE_ASSOCCHANGED_I,
                TRUE,
                Some(0x20),
                Some(&root_pidl),
                pid,
            );
            assert!(!reg_new.is_null());
            assert_eq!(SHChangeRegistrationReceive(reg_new, pid), TRUE);
            let id_new = read_reg_ul_id(reg_new, pid);
            assert_ne!(id_new, 0);
            assert_eq!(SHFreeShared(reg_new, pid), TRUE);

            // Register old-delivery watch with odd-aligned uidl = 0x21.
            let reg_old = pack_change_reg(
                SHCR_REGISTER,
                0,
                hwnd,
                MSG_OLD,
                SHCNRF_SHELLLEVEL,
                SHCNE_CREATE | SHCNE_DELETE,
                FALSE,
                Some(0x21),
                Some(&root_pidl),
                pid,
            );
            assert!(!reg_old.is_null());
            assert_eq!(SHChangeRegistrationReceive(reg_old, pid), TRUE);
            let id_old = read_reg_ul_id(reg_old, pid);
            assert_ne!(id_old, 0);
            assert_ne!(id_old, id_new);
            assert_eq!(SHFreeShared(reg_old, pid), TRUE);

            // Deliver recursive create via SHChangeNotifyReceive with odd-aligned
            // PIDL pointer and legacy SHCNF_PATHW | SHCNF_FLUSH bits in uFlags
            // (must still be treated as LPCITEMIDLIST).
            let mut unaligned = vec![0xA5u8; child_pidl.len() + 2];
            unaligned[1..1 + child_pidl.len()].copy_from_slice(&child_pidl);
            SHChangeNotifyReceive(
                SHCNE_CREATE,
                0x1005, // SHCNF_PATHW | SHCNF_FLUSH
                unaligned.as_ptr().add(1).cast(),
                null(),
            );

            // Non-matching outside path must not fire either watch.
            SHChangeNotifyReceive(SHCNE_CREATE, 0x1000, outside_pidl.as_ptr().cast(), null());

            // SHCNF_NO_CLIENTS (0x8000) suppresses client delivery.
            SHChangeNotifyReceive(
                SHCNE_CREATE,
                SHCNF_NO_CLIENTS,
                child_pidl.as_ptr().cast(),
                null(),
            );

            // Rename event with two PIDLs (old outside -> new inside).
            SHChangeNotifyReceive(
                SHCNE_RENAMEITEM,
                0x1000,
                outside_pidl.as_ptr().cast(),
                renamed_pidl.as_ptr().cast(),
            );

            // SHCNE_UPDATEIMAGE carrying packed SHChangeDWORDAsIDList PIDL with
            // SHCNF_DWORD | SHCNF_FLUSH (0x1003) still treated as PIDL.
            let mut img_pidl = [0u8; 12];
            img_pidl[0..2].copy_from_slice(&10u16.to_le_bytes());
            img_pidl[2..6].copy_from_slice(&7u32.to_le_bytes());
            SHChangeNotifyReceive(SHCNE_UPDATEIMAGE, 0x1003, img_pidl.as_ptr().cast(), null());

            // SHCNE_ASSOCCHANGED with NULL PIDLs.
            SHChangeNotifyReceive(SHCNE_ASSOCCHANGED_I, 0x1000, null(), null());

            SEEN.with(|v| {
                let s = v.borrow();
                assert_eq!(s.len(), 4);
                assert_eq!(s[0].msg, MSG_NEW);
                assert_eq!(s[0].event, SHCNE_CREATE);
                assert_eq!(
                    s[0].paths,
                    [Some(r"C:\shell196_root\sub\alpha.txt".into()), None]
                );
                assert_eq!(s[1].msg, MSG_NEW);
                assert_eq!(s[1].event, SHCNE_RENAMEITEM);
                assert_eq!(
                    s[1].paths,
                    [
                        Some(r"C:\other_dir\x.txt".into()),
                        Some(r"C:\shell196_root\sub\beta.txt".into()),
                    ]
                );
                assert_eq!(s[2].msg, MSG_NEW);
                assert_eq!(s[2].event, SHCNE_UPDATEIMAGE);
                assert_eq!(s[2].raw0_len, 12);
                assert_eq!(s[3].msg, MSG_NEW);
                assert_eq!(s[3].event, SHCNE_ASSOCCHANGED_I);
            });

            // Direct child under C:\shell196_root fires non-recursive old watch too.
            SEEN.with(|v| v.borrow_mut().clear());
            let direct_pidl = super::super::build_pidl_bytes_for_path(
                r"C:\shell196_root\top.txt",
                false,
                0,
                0x20,
            )
            .unwrap();
            SHChangeNotifyReceive(SHCNE_CREATE, 0, direct_pidl.as_ptr().cast(), null());
            SEEN.with(|v| assert_eq!(v.borrow().len(), 2));

            // Deregister both via SHChangeRegistrationReceive (uCmd == 2) and
            // verify double-deregister returns FALSE.
            for id in [id_new, id_old] {
                let dereg = pack_change_reg(
                    SHCR_DEREGISTER,
                    id,
                    null_mut(),
                    0,
                    0,
                    0,
                    FALSE,
                    None,
                    None,
                    pid,
                );
                assert!(!dereg.is_null());
                assert_eq!(SHChangeRegistrationReceive(dereg, pid), TRUE);
                assert_eq!(SHChangeRegistrationReceive(dereg, pid), FALSE);
                assert_eq!(SHFreeShared(dereg, pid), TRUE);
            }

            SEEN.with(|v| v.borrow_mut().clear());
            SHChangeNotifyReceive(SHCNE_CREATE, 0, direct_pidl.as_ptr().cast(), null());
            SEEN.with(|v| assert!(v.borrow().is_empty()));

            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }

    #[test]
    fn reentrant_callback_deregister_and_window_destruction_revalidate_safely() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            SEEN.with(|v| v.borrow_mut().clear());
            let pid = process::GetCurrentProcessId();
            let hwnd_a = make_worker_window();
            let hwnd_b = make_worker_window();

            // Register wildcard watches (uidl == 0) for A then B.
            let reg_a = pack_change_reg(
                SHCR_REGISTER,
                0,
                hwnd_a,
                MSG_NEW,
                SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
                SHCNE_UPDATEITEM,
                TRUE,
                None,
                None,
                pid,
            );
            assert_eq!(SHChangeRegistrationReceive(reg_a, pid), TRUE);
            let id_a = read_reg_ul_id(reg_a, pid);
            assert_ne!(id_a, 0);
            assert_eq!(SHFreeShared(reg_a, pid), TRUE);

            let reg_b = pack_change_reg(
                SHCR_REGISTER,
                0,
                hwnd_b,
                MSG_OLD,
                SHCNRF_SHELLLEVEL,
                SHCNE_UPDATEITEM,
                TRUE,
                None,
                None,
                pid,
            );
            assert_eq!(SHChangeRegistrationReceive(reg_b, pid), TRUE);
            let id_b = read_reg_ul_id(reg_b, pid);
            assert_ne!(id_b, 0);
            assert_eq!(SHFreeShared(reg_b, pid), TRUE);

            // During A's callback, A deregisters itself via SHChangeRegistrationReceive
            // and destroys B before B can be notified.
            DEREG_SELF_ID.with(|c| c.set(id_a));
            DESTROY_OTHER_HWND.with(|c| c.set(hwnd_b as usize));

            let item =
                super::super::build_pidl_bytes_for_path(r"C:\shell196_reentry.txt", false, 0, 0x20)
                    .unwrap();
            SHChangeNotifyReceive(SHCNE_UPDATEITEM, 0x1000, item.as_ptr().cast(), null());

            SEEN.with(|v| {
                let s = v.borrow();
                assert_eq!(s.len(), 1);
                assert_eq!(s[0].hwnd, hwnd_a as usize);
            });

            // Neither A (deregistered) nor B (destroyed) receives a second event.
            SEEN.with(|v| v.borrow_mut().clear());
            SHChangeNotifyReceive(SHCNE_UPDATEITEM, 0x1000, item.as_ptr().cast(), null());
            SEEN.with(|v| assert!(v.borrow().is_empty()));
            assert_eq!(SHChangeNotifyDeregister(id_a), FALSE);
            assert_eq!(SHChangeNotifyDeregister(id_b), FALSE);

            assert_ne!(window::DestroyWindow(hwnd_a), FALSE);
        }
    }

    #[test]
    fn malformed_packets_invalid_handles_and_guard_pages_fail_cleanly() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let pid = process::GetCurrentProcessId();
            let hwnd = make_worker_window();

            // Null handle, foreign PID, and non-section kernel handle.
            assert_eq!(SHChangeRegistrationReceive(null_mut(), pid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(SHChangeRegistrationReceive(ev, pid), FALSE);
            assert_eq!(threads::CloseHandle(ev), TRUE);

            // Truncated packet (< 0x20 bytes).
            let tiny = [0u8; 16];
            let h_tiny = SHAllocShared(tiny.as_ptr().cast(), tiny.len() as u32, pid);
            assert!(!h_tiny.is_null());
            assert_eq!(SHChangeRegistrationReceive(h_tiny, pid), FALSE);
            assert_eq!(SHChangeRegistrationReceive(h_tiny, 0), FALSE);
            assert_eq!(SHChangeRegistrationReceive(h_tiny, pid ^ 0x1234), FALSE);
            assert_eq!(SHFreeShared(h_tiny, pid), TRUE);

            // Unknown uCmd preserves ulID and returns FALSE.
            let h_bad_cmd = pack_change_reg(
                99,
                0xCAFE_BABE,
                hwnd,
                MSG_OLD,
                SHCNRF_SHELLLEVEL,
                SHCNE_CREATE,
                FALSE,
                None,
                None,
                pid,
            );
            assert_eq!(SHChangeRegistrationReceive(h_bad_cmd, pid), FALSE);
            assert_eq!(read_reg_ul_id(h_bad_cmd, pid), 0xCAFE_BABE);
            assert_eq!(SHFreeShared(h_bad_cmd, pid), TRUE);

            // Overlapping uidl (< 0x20), out-of-bounds uidl, and malformed inline PIDL (cb == 1 / unterminated).
            let good_pidl =
                super::super::build_pidl_bytes_for_path(r"C:\shell196_bad", true, 0, 0x10).unwrap();
            for (uidl, payload) in [
                (0x10u32, None),
                (0x40u32, None),
                (0x20u32, Some([1u8, 0, 0, 0].as_slice())),
                (0x20u32, Some([4u8, 0, 0xaa, 0xbb].as_slice())),
                (0x20u32, Some([0xffu8, 0].as_slice())),
            ] {
                let pkt = pack_change_reg(
                    SHCR_REGISTER,
                    0x1122_3344,
                    hwnd,
                    MSG_OLD,
                    SHCNRF_SHELLLEVEL,
                    SHCNE_CREATE,
                    FALSE,
                    Some(uidl),
                    payload,
                    pid,
                );
                assert!(!pkt.is_null());
                assert_eq!(SHChangeRegistrationReceive(pkt, pid), FALSE);
                assert_eq!(read_reg_ul_id(pkt, pid), 0x1122_3344);
                assert_eq!(SHFreeShared(pkt, pid), TRUE);
            }

            // Valid uCmd == 1 with invalid HWND clears ulID to 0 and returns TRUE
            // (matching Win2k SP4 _SHChangeRegistrationReceive@8).
            let h_bad_hwnd = pack_change_reg(
                SHCR_REGISTER,
                0xDEAD_BEEF,
                0x0000_0004usize as HWND,
                MSG_OLD,
                SHCNRF_SHELLLEVEL,
                SHCNE_CREATE,
                FALSE,
                None,
                None,
                pid,
            );
            assert_eq!(SHChangeRegistrationReceive(h_bad_hwnd, pid), TRUE);
            assert_eq!(read_reg_ul_id(h_bad_hwnd, pid), 0);
            assert_eq!(SHFreeShared(h_bad_hwnd, pid), TRUE);

            // Guard-page (0x4000 stride) exact abutment vs 1-byte straddle for SHChangeNotifyReceive.
            let reg = pack_change_reg(
                SHCR_REGISTER,
                0,
                hwnd,
                MSG_NEW,
                SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
                SHCNE_CREATE | SHCNE_RENAMEITEM,
                TRUE,
                None,
                None,
                pid,
            );
            assert_eq!(SHChangeRegistrationReceive(reg, pid), TRUE);
            let reg_id = read_reg_ul_id(reg, pid);
            assert_ne!(reg_id, 0);
            assert_eq!(SHFreeShared(reg, pid), TRUE);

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
            SEEN.with(|v| v.borrow_mut().clear());
            let exact = boundary.sub(good_pidl.len());
            ptr::copy_nonoverlapping(good_pidl.as_ptr(), exact, good_pidl.len());
            SHChangeNotifyReceive(SHCNE_CREATE, 0x1000, exact.cast(), null());
            SEEN.with(|v| assert_eq!(v.borrow().len(), 1));

            // 1-byte straddle into PAGE_NOACCESS fails safely with no delivery.
            SEEN.with(|v| v.borrow_mut().clear());
            let straddle = boundary.sub(good_pidl.len() - 1);
            ptr::copy_nonoverlapping(good_pidl.as_ptr(), straddle, good_pidl.len() - 1);
            SHChangeNotifyReceive(SHCNE_CREATE, 0x1000, straddle.cast(), null());
            SHChangeNotifyReceive(SHCNE_RENAMEITEM, 0x1000, exact.cast(), straddle.cast());
            SHChangeNotifyReceive(0, 0x1000, boundary.cast(), boundary.cast());
            SEEN.with(|v| assert!(v.borrow().is_empty()));

            assert_ne!(
                memory::VirtualFree(region.cast(), 0, memory::MEM_RELEASE),
                FALSE
            );
            assert_eq!(SHChangeNotifyDeregister(reg_id), TRUE);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }
}
