//! Verified guest-local retail Windows x64 `combase.dll` (and earlier
//! `ole32.dll`) COM Application Verifier thread-state exports replacing Wine 12
//! stub entries in `db/wine12_exports.tsv`:
//! - `CoVrfGetThreadState`
//! - `CoVrfCheckThreadState`
//! - `CoVrfReleaseThreadState`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `ole32.dll` `6.1.7601.17514`
//!   (`ole32.pdb` `EE489189724F4D47AECCFDB5534824352`):
//!   - `CoVrfCheckThreadState` (ord `1`, RVA `0xce770`, `?CoVrfCheckThreadState@@YAJPEAX@Z`)
//!   - `CoVrfGetThreadState` (ord `2`, RVA `0x10f190`, `?CoVrfGetThreadState@@YAJPEAPEAX@Z`)
//!   - `CoVrfReleaseThreadState` (ord `3`, RVA `0x7d0d0`, `?CoVrfReleaseThreadState@@YAXPEAX@Z`)
//!   - `ComVerifierSettings::ComVerifierSettings` (`0x25a2c` / cold `0x5b4e3`):
//!     tests `PEB->NtGlobalFlag` (`PEB+0xbc`) bit `8` (`0x100`,
//!     `FLG_APPLICATION_VERIFIER`), calls `GetModuleHandleW(L"verifier.dll")`
//!     and `GetProcAddress(..., "VerifierQueryRuntimeFlags")`, invokes
//!     `VerifierQueryRuntimeFlags(&verifying, &flags)` requiring `ret == 0`,
//!     `verifying != 0`, and `(flags & 0x100) != 0` (`RTL_VRF_FLG_COM_CHECKS`),
//!     and reads `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File
//!     Execution Options\<exe_leaf>\ComVerifyThreadState` (`REG_SZ`, default
//!     `TRUE`, `'y'|'Y'|'1'` => `TRUE`, else `FALSE`).
//! - Retail x64 `combase.dll` `10.0.10240.16384`:
//!   - `CoVrfCheckThreadState` (ord `266`, RVA `0x177eb0`)
//!   - `CoVrfGetThreadState` (ord `267`, RVA `0x178360`)
//!   - `CoVrfReleaseThreadState` (ord `268`, RVA `0x178490`)
//! - Retail x64 `combase.dll` `10.0.22621.317`
//!   (`combase.pdb` `3E27B0DC43CA2CFFB5D5D62BD22CDCA5`):
//!   - `CoVrfCheckThreadState` (ord `354`, RVA `0x1fdf10`)
//!   - `CoVrfGetThreadState` (ord `355`, RVA `0x1fe5d0`)
//!   - `CoVrfReleaseThreadState` (ord `356`, RVA `0x1fe6f0`)
//!   - `ComVerifierSettings::ComVerifierSettings` (`0x2fbb4` / cold `0x1593ec`),
//!     `ComVerifierSettings::VerifyThreadStateEnabled` (`0x70c3c`),
//!     `ComVerifierSettings::ReadBooleanFromImageOptionsKey` (`0x1ff110`):
//!     identical 4-part activation gate (`PEB+0xbc & 0x100`, loaded
//!     `verifier.dll!VerifierQueryRuntimeFlags` returning `0` with
//!     `verifying != 0 && (flags & 0x100) != 0`, and IFEO `ComVerifyThreadState`
//!     defaulting `TRUE`).
//!   - `CoVrfGetThreadState(void **ppv)`: NULL `ppv` -> `E_INVALIDARG`; zeroes
//!     `*ppv = NULL`; when disabled returns `S_OK`; when enabled ensures
//!     `TEB->ReservedForOle` (`gs:[0x30]+0x1758`) is allocated (`E_OUTOFMEMORY`
//!     on failure), allocates a 32-byte (`0x20`) state block capturing
//!     `{ cComInits: u32 (+0x00), cOleInits: u32 (+0x04), contextId: GUID (+0x08),
//!     pContextStack: usize (+0x18) }`, writes it to `*ppv`, returns `S_OK`.
//!   - `CoVrfCheckThreadState(void *pv)`: disabled or NULL `pv` -> `S_OK` (`0`);
//!     missing `TEB->ReservedForOle` -> stop `0x10000400` (`"ole32 has been
//!     unloaded and re-loaded"`), returns `S_FALSE` (`1`); checks `cOleInits`
//!     (`0x10000404`), then `cComInits` if `cOleInits` matched (`0x10000403`),
//!     then `contextId` (`0x10000405` unbalanced `CoLeaveServiceDomain` /
//!     `CoEnterServiceDomain`, or `0x10000403` uninitialized and
//!     re-initialized), returning `S_FALSE` (`1`) on any mismatch else `S_OK`.
//!   - `CoVrfReleaseThreadState(void *pv)`: frees non-null state block
//!     unconditionally (no-op on NULL).
//! - Retail x64 `combase.dll` `10.0.26100.863` (and `ole32.dll` `10.0.26100.712`
//!   forwarding `#980`–`#982` to `api-ms-win-core-com-private-l1-1-1.CoVrf*`):
//!   - `CoVrfCheckThreadState` (ord `355`, RVA `0x1c4340`), `CoVrfGetThreadState`
//!     (ord `356`, RVA `0x1c4940`), `CoVrfReleaseThreadState` (ord `357`, RVA
//!     `0x1c4a50`): verified identical ABI, checks, stop codes, and layout.
//! - Retail x64 `ntdll.dll!RtlApplicationVerifierStop` (RVA `0x1347f0`): when
//!   `PEB->NtGlobalFlag & 0x100` is active, forwards the 10 stop arguments
//!   directly to `verifier.dll!VerifierStopMessage` if registered, returning
//!   cleanly otherwise.
//!
//! # Hardening invariants
//! - Retained 32-byte `ThreadStateBlock` snapshots are owned by private
//!   [`crate::heap::ProcessView`] instances inside `LIVE_STATES`, so guest code
//!   cannot prematurely `HeapFree` them or trigger stale-pointer frees on
//!   `CoVrfReleaseThreadState`.
//! - Caller `ppvState` is pinned with [`crate::heap::OutputSpan`] before
//!   invoking guest verifier callbacks and revalidated atomically on final
//!   publication.
//! - Verifier module live identity (`is_module_live`, non-builtin, non-main-exe,
//!   loaded `verifier.dll` match, image info, file identity, path, and VM image
//!   generation) is verified before and after every guest callback.
//! - Invalid or released non-null state pointers passed to
//!   `CoVrfCheckThreadState` while verifier checks are enabled are rejected with
//!   `E_INVALIDARG`.
//! - Re-entrant calls from inside `VerifierQueryRuntimeFlags` or
//!   `VerifierStopMessage` are rejected via a thread-local recursion guard
//!   (`E_UNEXPECTED`).
//! - All output buffers passed to guest callbacks or COM queries are staged in
//!   private [`crate::heap::ProcessView`] allocations (never host stack outputs).
//! - Context identity uses the live `ctx171` `IGetContextId::GetContextId` GUID
//!   for an active service domain and the apartment's own GUID otherwise.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{ctx171, interface, ole32, ole_tls};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::com::Guid;
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::memory::image_generation;
use crate::kernel32::module::lookup_loaded_module;
use crate::misc::oleaut32::marshal::check;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_FALSE, S_OK};
use crate::ProcName;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::{LazyLock, Mutex};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

const FLG_APPLICATION_VERIFIER: u32 = 0x0000_0100;
const RTL_VRF_FLG_COM_CHECKS: u32 = 0x0000_0100;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

const STOP_OLE32_UNLOADED: u64 = 0x1000_0400;
const STOP_COINIT_MISMATCH: u64 = 0x1000_0403;
const STOP_OLEINIT_MISMATCH: u64 = 0x1000_0404;
const STOP_SERVICE_DOMAIN_MISMATCH: u64 = 0x1000_0405;

const MAX_LIVE_STATES: usize = 4096;
const MAX_VERIFIER_DEPTH: u8 = 1;

const MSG_OLE32_UNLOADED: &[u8] = b"ole32 has been unloaded and re-loaded\0";
const MSG_OLEINITS_CHANGED: &[u8] = b"The number of OleInits on this thread has changed\0";
const MSG_COINITS_CHANGED: &[u8] = b"The number of CoInits on this thread has changed\0";
const MSG_UNBALANCED_LEAVE_SD: &[u8] = b"Unbalanced call to CoLeaveServiceDomain detected\0";
const MSG_UNBALANCED_ENTER_SD: &[u8] = b"Unbalanced call to CoEnterServiceDomain detected\0";
const MSG_THREAD_REINIT: &[u8] = b"This thread has been uninitialized and re-initialized\0";

const DESC_CUR_OLEINITS: &[u8] = b"Current number of OleInits\0";
const DESC_OLD_OLEINITS: &[u8] = b"Old number of OleInits\0";
const DESC_CUR_COINITS: &[u8] = b"Current number of CoInits\0";
const DESC_OLD_COINITS: &[u8] = b"Old number of CoInits\0";
const DESC_CUR_OBJ_CTX: &[u8] = b"Current object context (ole32!CObjectContext)\0";
const DESC_STACK_UNAVAILABLE: &[u8] = b"Stack unavailable\0";
const DESC_EMPTY: &[u8] = b"\0";

#[repr(C)]
#[derive(Clone, Copy)]
struct ThreadStateBlock {
    c_com_inits: u32,
    c_ole_inits: u32,
    context_id: Guid,
    context_stack: usize,
}

const _: () = {
    assert!(size_of::<ThreadStateBlock>() == 0x20);
    assert!(offset_of!(ThreadStateBlock, c_com_inits) == 0x00);
    assert!(offset_of!(ThreadStateBlock, c_ole_inits) == 0x04);
    assert!(offset_of!(ThreadStateBlock, context_id) == 0x08);
    assert!(offset_of!(ThreadStateBlock, context_stack) == 0x18);
};

#[derive(Clone, Copy)]
struct SavedThreadState {
    com_inits: u32,
    ole_inits: u32,
    context_id: Guid,
    in_service_domain: bool,
}

struct LiveStateEntry {
    _view: ProcessView,
    saved: SavedThreadState,
}

static LIVE_STATES: LazyLock<Mutex<HashMap<usize, LiveStateEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

thread_local! {
    static VERIFIER_DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct VerifierDepthGuard;

impl VerifierDepthGuard {
    fn enter() -> Option<Self> {
        VERIFIER_DEPTH
            .try_with(|depth| {
                let cur = depth.get();
                if cur >= MAX_VERIFIER_DEPTH {
                    return None;
                }
                depth.set(cur + 1);
                Some(Self)
            })
            .ok()
            .flatten()
    }
}

impl Drop for VerifierDepthGuard {
    fn drop(&mut self) {
        let _ = VERIFIER_DEPTH.try_with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// `HRESULT WINAPI CoVrfGetThreadState(void **ppvState)`
pub unsafe extern "win64" fn CoVrfGetThreadState(ppv_state: *mut *mut c_void) -> HRESULT {
    if ppv_state.is_null() {
        return E_INVALIDARG;
    }
    let Some(output) =
        OutputSpan::capture(ppv_state as usize, size_of::<*mut c_void>(), writable_range)
    else {
        return E_INVALIDARG;
    };
    if !output.publish(None, || ppv_state.write_unaligned(null_mut())) {
        return E_INVALIDARG;
    }

    let Some(_depth) = VerifierDepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    if active_verifier_module().is_none() {
        return S_OK;
    }

    let teb_ptr = teb::current();
    let existing_tls = teb::field::<*mut u8>(teb_ptr, ole_tls::RESERVED_FOR_OLE);
    if existing_tls.is_null() {
        let Some(tls_stage) = ProcessView::new(size_of::<*mut u8>()) else {
            return E_OUTOFMEMORY;
        };
        let alloc_tls = tls_stage.as_ptr().cast::<*mut u8>();
        if ole_tls::InternalTlsAllocData(alloc_tls) < 0 {
            return E_OUTOFMEMORY;
        }
    } else {
        ole_tls::refresh();
    }

    let snap = capture_live_thread_state();
    {
        let states = LIVE_STATES.lock().unwrap_or_else(|e| e.into_inner());
        if states.len() >= MAX_LIVE_STATES {
            return E_OUTOFMEMORY;
        }
    }

    let Some(view) = ProcessView::new(size_of::<ThreadStateBlock>()) else {
        return E_OUTOFMEMORY;
    };
    let raw = view.as_ptr().cast::<ThreadStateBlock>();
    let raw_addr = raw as usize;

    let block = ThreadStateBlock {
        c_com_inits: snap.com_inits,
        c_ole_inits: snap.ole_inits,
        context_id: snap.context_id,
        context_stack: snap.service_ctx_ptr,
    };
    raw.write_unaligned(block);

    let saved = SavedThreadState {
        com_inits: snap.com_inits,
        ole_inits: snap.ole_inits,
        context_id: snap.context_id,
        in_service_domain: snap.in_service_domain,
    };
    {
        let mut states = LIVE_STATES.lock().unwrap_or_else(|e| e.into_inner());
        if states.len() >= MAX_LIVE_STATES || states.try_reserve(1).is_err() {
            drop(states);
            drop(view);
            return E_OUTOFMEMORY;
        }
        states.insert(raw_addr, LiveStateEntry { _view: view, saved });
    }

    if !output.publish(None, || ppv_state.write_unaligned(raw.cast())) {
        let removed = {
            let mut states = LIVE_STATES.lock().unwrap_or_else(|e| e.into_inner());
            states.remove(&raw_addr)
        };
        drop(removed);
        return E_POINTER;
    }
    S_OK
}

/// `HRESULT WINAPI CoVrfCheckThreadState(void *pvState)`
pub unsafe extern "win64" fn CoVrfCheckThreadState(pv_state: *mut c_void) -> HRESULT {
    let Some(_depth) = VerifierDepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    let Some(verifier) = active_verifier_module() else {
        return S_OK;
    };
    if pv_state.is_null() {
        return S_OK;
    }

    let saved = {
        let states = LIVE_STATES.lock().unwrap_or_else(|e| e.into_inner());
        states.get(&(pv_state as usize)).map(|entry| entry.saved)
    };
    let Some(saved) = saved else {
        return E_INVALIDARG;
    };

    let tls_ptr = teb::field::<usize>(teb::current(), ole_tls::RESERVED_FOR_OLE);
    if tls_ptr == 0 {
        report_verifier_stop(
            &verifier,
            STOP_OLE32_UNLOADED,
            MSG_OLE32_UNLOADED,
            0,
            DESC_EMPTY,
            0,
            DESC_EMPTY,
            0,
            DESC_EMPTY,
            0,
            DESC_EMPTY,
        );
        return S_FALSE;
    }

    let cur = capture_live_thread_state();
    let mut mismatch = false;

    if cur.ole_inits != saved.ole_inits {
        report_verifier_stop(
            &verifier,
            STOP_OLEINIT_MISMATCH,
            MSG_OLEINITS_CHANGED,
            cur.ole_inits as u64,
            DESC_CUR_OLEINITS,
            saved.ole_inits as u64,
            DESC_OLD_OLEINITS,
            0,
            DESC_STACK_UNAVAILABLE,
            0,
            DESC_STACK_UNAVAILABLE,
        );
        mismatch = true;
    }

    if cur.com_inits != saved.com_inits && !mismatch {
        report_verifier_stop(
            &verifier,
            STOP_COINIT_MISMATCH,
            MSG_COINITS_CHANGED,
            cur.com_inits as u64,
            DESC_CUR_COINITS,
            saved.com_inits as u64,
            DESC_OLD_COINITS,
            0,
            DESC_STACK_UNAVAILABLE,
            0,
            DESC_STACK_UNAVAILABLE,
        );
        mismatch = true;
    }

    if cur.context_id != saved.context_id {
        if saved.in_service_domain {
            let msg = if cur.in_service_domain {
                MSG_UNBALANCED_ENTER_SD
            } else {
                MSG_UNBALANCED_LEAVE_SD
            };
            report_verifier_stop(
                &verifier,
                STOP_SERVICE_DOMAIN_MISMATCH,
                msg,
                cur.current_ctx_ptr as u64,
                DESC_CUR_OBJ_CTX,
                0,
                DESC_STACK_UNAVAILABLE,
                0,
                DESC_STACK_UNAVAILABLE,
                0,
                DESC_EMPTY,
            );
        } else if cur.in_service_domain {
            report_verifier_stop(
                &verifier,
                STOP_SERVICE_DOMAIN_MISMATCH,
                MSG_UNBALANCED_ENTER_SD,
                cur.current_ctx_ptr as u64,
                DESC_CUR_OBJ_CTX,
                0,
                DESC_STACK_UNAVAILABLE,
                0,
                DESC_STACK_UNAVAILABLE,
                0,
                DESC_EMPTY,
            );
        } else {
            report_verifier_stop(
                &verifier,
                STOP_COINIT_MISMATCH,
                MSG_THREAD_REINIT,
                cur.com_inits as u64,
                DESC_CUR_COINITS,
                0,
                DESC_EMPTY,
                0,
                DESC_STACK_UNAVAILABLE,
                0,
                DESC_STACK_UNAVAILABLE,
            );
        }
        mismatch = true;
    }

    if mismatch {
        S_FALSE
    } else {
        S_OK
    }
}

/// `void WINAPI CoVrfReleaseThreadState(void *pvState)`
pub unsafe extern "win64" fn CoVrfReleaseThreadState(pv_state: *mut c_void) {
    if pv_state.is_null() {
        return;
    }
    let removed = {
        let mut states = LIVE_STATES.lock().unwrap_or_else(|e| e.into_inner());
        states.remove(&(pv_state as usize))
    };
    drop(removed);
}

// ---------------------------------------------------------------------------
// Internal helpers (placed after all `extern "win64"` exports so build.rs
// scans every export before the first `#[cfg(test)]` token)
// ---------------------------------------------------------------------------

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, false).is_ok())
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, true).is_ok())
}

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[repr(C)]
struct StagedQueryBuf {
    verifying: u32,
    flags: u32,
}

#[derive(Clone, PartialEq, Eq)]
struct VerifierModule {
    hmod: usize,
    image_info: Option<(u32, usize)>,
    file_identity: Option<(u64, u64)>,
    win_path: Option<String>,
    generation: Option<u64>,
    #[cfg(test)]
    test_gen: Option<u64>,
}

struct LiveThreadState {
    com_inits: u32,
    ole_inits: u32,
    context_id: Guid,
    service_ctx_ptr: usize,
    current_ctx_ptr: usize,
    in_service_domain: bool,
}

unsafe fn capture_live_thread_state() -> LiveThreadState {
    let (com_inits, ole_inits, _, _) = ole32::thread_snapshot();
    if let Some((svc_ptr, context_id)) = ctx171::service_context_identity() {
        return LiveThreadState {
            com_inits,
            ole_inits,
            context_id,
            service_ctx_ptr: svc_ptr,
            current_ctx_ptr: svc_ptr,
            in_service_domain: true,
        };
    }

    if com_inits != 0 {
        if let Some(context_id) = super::default_context_id() {
            return LiveThreadState {
                com_inits,
                ole_inits,
                context_id,
                service_ctx_ptr: 0,
                current_ctx_ptr: ctx171::default_apartment_context_token().unwrap_or(0),
                in_service_domain: false,
            };
        }
    }

    LiveThreadState {
        com_inits,
        ole_inits,
        context_id: Guid::ZERO,
        service_ctx_ptr: 0,
        current_ctx_ptr: 0,
        in_service_domain: false,
    }
}

unsafe fn active_verifier_module() -> Option<VerifierModule> {
    let _err_guard = LastErrorGuard::save();

    let global_flags: u32 = teb::field(teb::peb(), teb::peb_off::NT_GLOBAL_FLAG);
    if (global_flags & FLG_APPLICATION_VERIFIER) == 0 {
        return None;
    }

    let verifier = lookup_verifier_module()?;
    let query_target = resolve_verifier_proc(&verifier, "VerifierQueryRuntimeFlags")?;

    let stage = ProcessView::new(size_of::<StagedQueryBuf>())?;
    let raw = stage.as_ptr().cast::<StagedQueryBuf>();
    let stage_base = raw as usize;
    let stage_len = size_of::<StagedQueryBuf>();
    if !writable_range(stage_base, stage_len) {
        return None;
    }
    addr_of_mut!((*raw).verifying).write_unaligned(0);
    addr_of_mut!((*raw).flags).write_unaligned(0);

    let status = crate::call_guest8(
        query_target,
        addr_of_mut!((*raw).verifying) as usize as u64,
        addr_of_mut!((*raw).flags) as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as u32;

    if !is_verifier_module_live(&verifier) || !readable_range(stage_base, stage_len) {
        return None;
    }
    let verifying = addr_of!((*raw).verifying).read_unaligned();
    let flags = addr_of!((*raw).flags).read_unaligned();
    drop(stage);

    if status != 0 || verifying == 0 || (flags & RTL_VRF_FLG_COM_CHECKS) == 0 {
        return None;
    }

    if !read_ifeo_verify_thread_state_default_true() {
        return None;
    }

    if !is_verifier_module_live(&verifier) {
        return None;
    }

    Some(verifier)
}

#[allow(clippy::too_many_arguments)]
unsafe fn report_verifier_stop(
    verifier: &VerifierModule,
    code: u64,
    message: &'static [u8],
    param1: u64,
    desc1: &'static [u8],
    param2: u64,
    desc2: &'static [u8],
    param3: u64,
    desc3: &'static [u8],
    param4: u64,
    desc4: &'static [u8],
) {
    let _err_guard = LastErrorGuard::save();
    let Some(stop_target) = resolve_verifier_proc(verifier, "VerifierStopMessage") else {
        return;
    };
    let _ = crate::call_guest10(
        stop_target,
        [
            code,
            message.as_ptr() as usize as u64,
            param1,
            desc1.as_ptr() as usize as u64,
            param2,
            desc2.as_ptr() as usize as u64,
            param3,
            desc3.as_ptr() as usize as u64,
            param4,
            desc4.as_ptr() as usize as u64,
        ],
    );
}

unsafe fn read_ifeo_verify_thread_state_default_true() -> bool {
    let Some(leaf) = current_exe_leaf() else {
        return true;
    };

    let ifeo_root_w =
        to_wide_z(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options");
    let mut h_ifeo: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        ifeo_root_w.as_ptr(),
        0,
        KEY_READ,
        &mut h_ifeo,
    ) != 0
        || h_ifeo.is_null()
    {
        return true;
    }

    let leaf_w = to_wide_z(&leaf);
    let mut h_img: HANDLE = null_mut();
    let mut enabled = true;
    if RegOpenKeyExW(h_ifeo, leaf_w.as_ptr(), 0, KEY_READ, &mut h_img) == 0 && !h_img.is_null() {
        let val_w = to_wide_z("ComVerifyThreadState");
        let mut reg_type = 0u32;
        let mut buf = [0u16; 5];
        let mut cb = (buf.len() * size_of::<u16>()) as u32;
        if RegQueryValueExW(
            h_img,
            val_w.as_ptr(),
            null_mut(),
            &mut reg_type,
            buf.as_mut_ptr().cast(),
            &mut cb,
        ) == 0
            && reg_type == REG_SZ
            && cb >= 2
        {
            let ch = buf[0];
            enabled = ch == b'y' as u16 || ch == b'Y' as u16 || ch == b'1' as u16;
        }
        let _ = RegCloseKey(h_img);
    }
    let _ = RegCloseKey(h_ifeo);
    enabled
}

unsafe fn lookup_verifier_module() -> Option<VerifierModule> {
    #[cfg(test)]
    if let Some(m) = tests::test_verifier_module() {
        return m;
    }
    let loader = crate::try_loader()?;
    let hmod = lookup_loaded_module("verifier.dll", None)?;
    if hmod == 0
        || (hmod & 3) != 0
        || !loader.is_module_live(hmod)
        || loader.is_builtin_module(hmod)
        || loader.get_module_handle(None) == Some(hmod)
    {
        return None;
    }
    Some(VerifierModule {
        hmod,
        image_info: loader.module_image_info(hmod),
        file_identity: loader.mapped_image_identity(hmod),
        win_path: loader.module_path(Some(hmod)),
        generation: image_generation(hmod, 1),
        #[cfg(test)]
        test_gen: None,
    })
}

fn is_verifier_module_live(module: &VerifierModule) -> bool {
    let hmod = module.hmod;
    if hmod == 0 || (hmod & 3) != 0 {
        return false;
    }
    #[cfg(test)]
    if let Some(expected_gen) = module.test_gen {
        return tests::test_verifier_module_live(hmod, expected_gen);
    }
    let Some(loader) = crate::try_loader() else {
        return false;
    };
    loader.is_module_live(hmod)
        && !loader.is_builtin_module(hmod)
        && loader.get_module_handle(None) != Some(hmod)
        && lookup_loaded_module("verifier.dll", None) == Some(hmod)
        && loader.module_image_info(hmod) == module.image_info
        && loader.mapped_image_identity(hmod) == module.file_identity
        && match (&module.win_path, loader.module_path(Some(hmod))) {
            (Some(expected), Some(current)) => current.eq_ignore_ascii_case(expected),
            (None, None) => true,
            _ => false,
        }
        && image_generation(hmod, 1) == module.generation
}

unsafe fn resolve_verifier_proc(module: &VerifierModule, name: &str) -> Option<usize> {
    if !is_verifier_module_live(module) {
        return None;
    }
    #[cfg(test)]
    if let Some(expected_gen) = module.test_gen {
        let proc = tests::test_verifier_proc(module.hmod, expected_gen, name)?;
        return interface::validate_function(proc).ok();
    }
    let loader = crate::try_loader()?;
    let proc = loader.get_proc_address(module.hmod, ProcName::Name(name))?;
    let target = interface::validate_function(proc).ok()?;
    if !loader.is_guest_pe_code(target)
        || loader.module_from_address(target) != Some(module.hmod)
        || image_generation(target, 1) != module.generation
    {
        return None;
    }
    Some(target)
}

unsafe fn current_exe_leaf() -> Option<String> {
    #[cfg(test)]
    if let Some(leaf) = tests::test_exe_leaf() {
        return leaf;
    }
    let full = crate::try_loader()?.module_path(None)?;
    let leaf = full.rsplit(['\\', '/']).next().unwrap_or("");
    (!leaf.is_empty()).then(|| leaf.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, guid, IID_IUnknown};
    use crate::heap;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, HeapSize, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::types::{FALSE, TRUE};
    use std::ffi::CStr;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::Arc;

    const IID_IOBJ_CONTEXT: Guid = guid("000001c6-0000-0000-c000-000000000046");
    const IID_IGET_CONTEXT_ID: Guid = guid("000001dd-0000-0000-c000-000000000046");

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_MULTITHREADED: u32 = 0x0;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_DWORD: u32 = 4;
    const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    const MOCK_VERIFIER_HANDLE: usize = 0x0000_0001_5F45_0000;

    #[derive(Clone)]
    struct MockVerifierConfig {
        module: Option<usize>,
        live: bool,
        generation: u64,
        query_proc: Option<usize>,
        stop_proc: Option<usize>,
        exe_leaf: Option<String>,
    }

    static TEST_HOOK: LazyLock<Mutex<Option<MockVerifierConfig>>> =
        LazyLock::new(|| Mutex::new(None));

    type QueryAction = Box<dyn FnMut(*mut u32, *mut u32) + Send>;
    type StopAction = Box<dyn FnMut(u64) + Send>;

    static QUERY_ACTION: LazyLock<Mutex<Option<QueryAction>>> = LazyLock::new(|| Mutex::new(None));
    static STOP_ACTION: LazyLock<Mutex<Option<StopAction>>> = LazyLock::new(|| Mutex::new(None));

    pub(super) fn test_verifier_module() -> Option<Option<VerifierModule>> {
        let guard = TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = guard.as_ref()?;
        if !cfg.live {
            return Some(None);
        }
        let Some(hmod) = cfg.module else {
            return Some(None);
        };
        if hmod == 0 || (hmod & 3) != 0 {
            return Some(None);
        }
        Some(Some(VerifierModule {
            hmod,
            image_info: None,
            file_identity: None,
            win_path: None,
            generation: None,
            test_gen: Some(cfg.generation),
        }))
    }

    pub(super) fn test_verifier_module_live(hmod: usize, expected_gen: u64) -> bool {
        let guard = TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_some_and(|cfg| {
            cfg.live && cfg.module == Some(hmod) && cfg.generation == expected_gen
        })
    }

    pub(super) fn test_verifier_proc(hmod: usize, expected_gen: u64, name: &str) -> Option<usize> {
        let guard = TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = guard.as_ref()?;
        if !cfg.live || cfg.module != Some(hmod) || cfg.generation != expected_gen {
            return None;
        }
        match name {
            "VerifierQueryRuntimeFlags" => cfg.query_proc,
            "VerifierStopMessage" => cfg.stop_proc,
            _ => None,
        }
    }

    pub(super) fn test_exe_leaf() -> Option<Option<String>> {
        TEST_HOOK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.exe_leaf.clone())
    }

    static MOCK_QUERY_STATUS: AtomicU32 = AtomicU32::new(0);
    static MOCK_QUERY_VERIFYING: AtomicU32 = AtomicU32::new(1);
    static MOCK_QUERY_FLAGS: AtomicU32 = AtomicU32::new(RTL_VRF_FLG_COM_CHECKS);
    static MOCK_QUERY_CALLS: AtomicU32 = AtomicU32::new(0);

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedStop {
        code: u64,
        message: String,
        param1: u64,
        desc1: String,
        param2: u64,
        desc2: String,
        param3: u64,
        desc3: String,
        param4: u64,
        desc4: String,
    }

    static RECORDED_STOPS: LazyLock<Mutex<Vec<RecordedStop>>> =
        LazyLock::new(|| Mutex::new(Vec::new()));

    unsafe extern "win64" fn mock_query_runtime_flags(verifying: *mut u32, flags: *mut u32) -> u64 {
        MOCK_QUERY_CALLS.fetch_add(1, Ordering::AcqRel);
        if !verifying.is_null() {
            verifying.write_unaligned(MOCK_QUERY_VERIFYING.load(Ordering::Acquire));
        }
        if !flags.is_null() {
            flags.write_unaligned(MOCK_QUERY_FLAGS.load(Ordering::Acquire));
        }
        let action = QUERY_ACTION
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut f) = action {
            f(verifying, flags);
        }
        MOCK_QUERY_STATUS.load(Ordering::Acquire) as u64
    }

    unsafe fn read_cstr_opt(ptr: u64) -> String {
        if ptr == 0 {
            return String::new();
        }
        CStr::from_ptr(ptr as *const std::ffi::c_char)
            .to_string_lossy()
            .into_owned()
    }

    unsafe extern "win64" fn mock_stop_message(
        code: u64,
        message: u64,
        param1: u64,
        desc1: u64,
        param2: u64,
        desc2: u64,
        param3: u64,
        desc3: u64,
        param4: u64,
        desc4: u64,
    ) -> u64 {
        let rec = RecordedStop {
            code,
            message: read_cstr_opt(message),
            param1,
            desc1: read_cstr_opt(desc1),
            param2,
            desc2: read_cstr_opt(desc2),
            param3,
            desc3: read_cstr_opt(desc3),
            param4,
            desc4: read_cstr_opt(desc4),
        };
        RECORDED_STOPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(rec);
        let action = STOP_ACTION.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut f) = action {
            f(code);
        }
        0
    }

    struct EnvGuard {
        saved_global_flags: u32,
        ifeo_leaf: String,
    }

    impl EnvGuard {
        unsafe fn new(ifeo_leaf: &str, with_stop: bool) -> Self {
            crate::register_native_va(
                mock_query_runtime_flags as *const () as usize as u64,
                mock_query_runtime_flags as *const () as usize,
            );
            crate::register_native_va(
                mock_stop_message as *const () as usize as u64,
                mock_stop_message as *const () as usize,
            );
            let peb = teb::peb();
            let saved_global_flags = teb::field::<u32>(peb, teb::peb_off::NT_GLOBAL_FLAG);
            MOCK_QUERY_STATUS.store(0, Ordering::Release);
            MOCK_QUERY_VERIFYING.store(1, Ordering::Release);
            MOCK_QUERY_FLAGS.store(RTL_VRF_FLG_COM_CHECKS, Ordering::Release);
            MOCK_QUERY_CALLS.store(0, Ordering::Release);
            *QUERY_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *STOP_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
            RECORDED_STOPS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(MockVerifierConfig {
                module: Some(MOCK_VERIFIER_HANDLE),
                live: true,
                generation: 1,
                query_proc: Some(mock_query_runtime_flags as *const () as usize),
                stop_proc: with_stop.then_some(mock_stop_message as *const () as usize),
                exe_leaf: Some(ifeo_leaf.to_string()),
            });
            Self {
                saved_global_flags,
                ifeo_leaf: ifeo_leaf.to_string(),
            }
        }

        unsafe fn set_peb_verifier_flag(&self, enabled: bool) {
            let peb = teb::peb();
            let cur = teb::field::<u32>(peb, teb::peb_off::NT_GLOBAL_FLAG);
            let next = if enabled {
                cur | FLG_APPLICATION_VERIFIER
            } else {
                cur & !FLG_APPLICATION_VERIFIER
            };
            teb::set_field(peb, teb::peb_off::NT_GLOBAL_FLAG, next);
        }

        unsafe fn set_ifeo_value(&self, ty: u32, bytes: &[u8]) {
            let path = format!(
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{}",
                self.ifeo_leaf
            );
            let path_w = to_wide_z(&path);
            let mut key: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                path_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0);
            let val_w = to_wide_z("ComVerifyThreadState");
            assert_eq!(
                RegSetValueExW(
                    key,
                    val_w.as_ptr(),
                    0,
                    ty,
                    bytes.as_ptr(),
                    bytes.len() as u32
                ),
                0
            );
            assert_eq!(RegCloseKey(key), 0);
        }

        unsafe fn set_ifeo_sz(&self, value: &str) {
            let wide = to_wide_z(value);
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr().cast::<u8>(),
                wide.len() * size_of::<u16>(),
            );
            self.set_ifeo_value(REG_SZ, bytes);
        }

        unsafe fn delete_ifeo_key(&self) {
            let path = format!(
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{}",
                self.ifeo_leaf
            );
            let path_w = to_wide_z(&path);
            let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, path_w.as_ptr());
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                self.delete_ifeo_key();
                teb::set_field(
                    teb::peb(),
                    teb::peb_off::NT_GLOBAL_FLAG,
                    self.saved_global_flags,
                );
            }
            *QUERY_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *STOP_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *TEST_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            RECORDED_STOPS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }

    fn take_stops() -> Vec<RecordedStop> {
        std::mem::take(&mut *RECORDED_STOPS.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn set_query_action(f: impl FnMut(*mut u32, *mut u32) + Send + 'static) {
        *QUERY_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    fn set_stop_action(f: impl FnMut(u64) + Send + 'static) {
        *STOP_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    unsafe fn create_frozen_context() -> *mut c_void {
        let mut ctx = null_mut();
        assert_eq!(
            ole32::CoCreateInstance(
                (&ctx171::CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                null_mut(),
                CLSCTX_INPROC_SERVER,
                (&IID_IOBJ_CONTEXT as *const Guid).cast(),
                &mut ctx,
            ),
            S_OK
        );
        assert!(!ctx.is_null());
        // IObjContext::Freeze is slot 7.
        assert_eq!(com_call_slot_raw(ctx, 7, &[]).unwrap() as HRESULT, S_OK);
        ctx
    }

    unsafe fn query_object_context_guid(ctx: *mut c_void) -> Guid {
        let mut p_get_id = null_mut();
        assert_eq!(com_call_qi(ctx, &IID_IGET_CONTEXT_ID, &mut p_get_id), S_OK);
        assert!(!p_get_id.is_null());
        let mut id = Guid::ZERO;
        assert_eq!(
            com_call_slot_raw(p_get_id, 3, &[(&mut id as *mut Guid) as usize as u64]).unwrap()
                as HRESULT,
            S_OK
        );
        com_call_release(p_get_id);
        assert_ne!(id, Guid::ZERO);
        id
    }

    #[test]
    fn activation_gates_and_parameter_validation() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_gate_test.exe", true);
            env.set_peb_verifier_flag(false);

            // NULL ppv always returns E_INVALIDARG even when disabled.
            assert_eq!(CoVrfGetThreadState(null_mut()), E_INVALIDARG);

            // Disabled: zeroes *ppv (unaligned + guard bytes), returns S_OK, preserves LastError.
            teb::set_last_error(0x4570);
            let mut raw = [0xA5u8; 10];
            let unaligned_ppv = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            unaligned_ppv.write_unaligned(0xDEAD_BEEFusize as *mut c_void);
            assert_eq!(CoVrfGetThreadState(unaligned_ppv), S_OK);
            assert!(unaligned_ppv.read_unaligned().is_null());
            assert_eq!((raw[0], raw[9]), (0xA5, 0xA5));
            assert_eq!(teb::last_error(), 0x4570);
            assert_eq!(MOCK_QUERY_CALLS.load(Ordering::Acquire), 0);

            // Disabled Check/Release tolerate NULL and bogus pointers without crashing.
            assert_eq!(CoVrfCheckThreadState(null_mut()), S_OK);
            assert_eq!(CoVrfCheckThreadState(0x1234usize as *mut c_void), S_OK);
            CoVrfReleaseThreadState(null_mut());
            CoVrfReleaseThreadState(0x1234usize as *mut c_void);

            // Enable PEB flag: test every VerifierQueryRuntimeFlags failure mode.
            env.set_peb_verifier_flag(true);
            let mut st: *mut c_void = null_mut();

            // 1. verifier.dll not loaded.
            TEST_HOOK.lock().unwrap().as_mut().unwrap().module = None;
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(st.is_null());

            // 2. verifier.dll loaded, missing VerifierQueryRuntimeFlags.
            TEST_HOOK.lock().unwrap().as_mut().unwrap().module = Some(MOCK_VERIFIER_HANDLE);
            TEST_HOOK.lock().unwrap().as_mut().unwrap().query_proc = None;
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(st.is_null());

            // 3. VerifierQueryRuntimeFlags returns non-zero status.
            TEST_HOOK.lock().unwrap().as_mut().unwrap().query_proc =
                Some(mock_query_runtime_flags as *const () as usize);
            MOCK_QUERY_STATUS.store(0xC000_0001, Ordering::Release);
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(st.is_null());
            assert!(MOCK_QUERY_CALLS.load(Ordering::Acquire) >= 1);

            // 4. Verifying == 0.
            MOCK_QUERY_STATUS.store(0, Ordering::Release);
            MOCK_QUERY_VERIFYING.store(0, Ordering::Release);
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(st.is_null());

            // 5. Missing RTL_VRF_FLG_COM_CHECKS (0x100).
            MOCK_QUERY_VERIFYING.store(1, Ordering::Release);
            MOCK_QUERY_FLAGS.store(0x00FF, Ordering::Release);
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(st.is_null());

            // 6. Valid runtime flags, IFEO ComVerifyThreadState disables via "0", "n", "No".
            MOCK_QUERY_FLAGS.store(RTL_VRF_FLG_COM_CHECKS, Ordering::Release);
            for off in ["0", "n", "No"] {
                env.set_ifeo_sz(off);
                assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
                assert!(st.is_null(), "expected disabled for IFEO {off:?}");
            }

            // 7. Non-REG_SZ value falls back to retail default TRUE.
            env.set_ifeo_value(REG_DWORD, &0u32.to_le_bytes());
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(!st.is_null());
            CoVrfReleaseThreadState(st);

            // 8. Explicit enable values "1", "y", "Y", and absent key.
            for on in ["1", "y", "Y"] {
                env.set_ifeo_sz(on);
                st = null_mut();
                assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
                assert!(!st.is_null(), "expected enabled for IFEO {on:?}");
                CoVrfReleaseThreadState(st);
            }
            env.delete_ifeo_key();
            st = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(!st.is_null());
            assert_eq!(CoVrfCheckThreadState(st), S_OK);
            assert!(take_stops().is_empty());

            // NULL ppv still returns E_INVALIDARG when enabled.
            assert_eq!(CoVrfGetThreadState(null_mut()), E_INVALIDARG);

            // NULL pvState returns S_OK when enabled; bogus/released non-null rejected with E_INVALIDARG.
            assert_eq!(CoVrfCheckThreadState(null_mut()), S_OK);
            assert_eq!(
                CoVrfCheckThreadState(0x1234usize as *mut c_void),
                E_INVALIDARG
            );
            assert!(take_stops().is_empty());

            // Release works even after disabling verifier; double-release is safe;
            // post-release check is rejected with E_INVALIDARG when enabled.
            env.set_peb_verifier_flag(false);
            CoVrfReleaseThreadState(st);
            CoVrfReleaseThreadState(st);
            env.set_peb_verifier_flag(true);
            assert_eq!(CoVrfCheckThreadState(st), E_INVALIDARG);
            assert!(take_stops().is_empty());

            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn live_com_ole_service_domain_and_tls_unload_checks() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_state_test.exe", true);
            env.set_peb_verifier_flag(true);

            // 1. Snapshot on uninitialized thread populates TEB->ReservedForOle.
            let mut st0 = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st0), S_OK);
            assert!(!st0.is_null());
            assert_ne!(
                teb::field::<usize>(teb::current(), ole_tls::RESERVED_FOR_OLE),
                0
            );
            let blk0 = st0.cast::<ThreadStateBlock>().read_unaligned();
            assert_eq!(
                (blk0.c_com_inits, blk0.c_ole_inits, blk0.context_stack),
                (0, 0, 0)
            );
            assert_eq!(blk0.context_id, Guid::ZERO);
            assert_eq!(CoVrfCheckThreadState(st0), S_OK);
            assert!(take_stops().is_empty());
            CoVrfReleaseThreadState(st0);

            // 2. STA CoInitializeEx: balanced -> S_OK, extra CoInitializeEx -> 0x10000403.
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut st_sta = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st_sta), S_OK);
            let blk_sta = st_sta.cast::<ThreadStateBlock>().read_unaligned();
            assert_eq!(
                (
                    blk_sta.c_com_inits,
                    blk_sta.c_ole_inits,
                    blk_sta.context_stack
                ),
                (1, 0, 0)
            );
            assert_ne!(blk_sta.context_id, Guid::ZERO);
            assert_eq!(CoVrfCheckThreadState(st_sta), S_OK);
            assert!(take_stops().is_empty());

            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_FALSE
            );
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_COINIT_MISMATCH);
            assert_eq!(
                stops[0].message,
                "The number of CoInits on this thread has changed"
            );
            assert_eq!((stops[0].param1, stops[0].param2), (2, 1));
            assert_eq!(stops[0].desc1, "Current number of CoInits");
            assert_eq!(stops[0].desc2, "Old number of CoInits");

            ole32::CoUninitialize();
            assert_eq!(CoVrfCheckThreadState(st_sta), S_OK);
            assert!(take_stops().is_empty());

            // 3. OleInitialize imbalance -> 0x10000404 ONLY (no duplicate CoInits stop).
            assert_eq!(ole32::OleInitialize(null_mut()), S_OK);
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_OLEINIT_MISMATCH);
            assert_eq!(
                stops[0].message,
                "The number of OleInits on this thread has changed"
            );
            assert_eq!((stops[0].param1, stops[0].param2), (1, 0));
            ole32::OleUninitialize();
            assert_eq!(CoVrfCheckThreadState(st_sta), S_OK);
            assert!(take_stops().is_empty());

            // 4. Service domain enter/leave/re-enter detection (0x10000405) using actual ctx171 IDs.
            let ctx1 = create_frozen_context();
            let ctx2 = create_frozen_context();
            let ctx1_id = query_object_context_guid(ctx1);
            let ctx2_id = query_object_context_guid(ctx2);
            assert_ne!(ctx1_id, ctx2_id);

            assert_eq!(ctx171::CoPushServiceDomain(ctx1), S_OK);
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_SERVICE_DOMAIN_MISMATCH);
            assert_eq!(
                stops[0].message,
                "Unbalanced call to CoEnterServiceDomain detected"
            );
            assert_ne!(stops[0].param1, 0);
            assert_eq!(
                stops[0].desc1,
                "Current object context (ole32!CObjectContext)"
            );

            // Snapshot while inside ctx1: context_id matches ctx1's actual IGetContextId GUID.
            let mut st_sd = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st_sd), S_OK);
            let blk_sd = st_sd.cast::<ThreadStateBlock>().read_unaligned();
            assert_eq!(blk_sd.context_stack, ctx1 as usize);
            assert_eq!(blk_sd.context_id, ctx1_id);
            assert_ne!(blk_sd.context_id, blk_sta.context_id);
            assert_eq!(CoVrfCheckThreadState(st_sd), S_OK);
            assert!(take_stops().is_empty());

            assert_eq!(ctx171::CoPushServiceDomain(ctx2), S_OK);
            let mut st_sd2 = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st_sd2), S_OK);
            let blk_sd2 = st_sd2.cast::<ThreadStateBlock>().read_unaligned();
            assert_eq!(blk_sd2.context_stack, ctx2 as usize);
            assert_eq!(blk_sd2.context_id, ctx2_id);
            CoVrfReleaseThreadState(st_sd2);

            assert_eq!(CoVrfCheckThreadState(st_sd), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_SERVICE_DOMAIN_MISMATCH);
            assert_eq!(
                stops[0].message,
                "Unbalanced call to CoEnterServiceDomain detected"
            );

            // Pop ctx2 -> back in ctx1 -> st_sd matches again.
            let mut popped = null_mut();
            assert_eq!(ctx171::CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            assert_eq!(CoVrfCheckThreadState(st_sd), S_OK);
            assert!(take_stops().is_empty());

            // Pop ctx1 -> left ctx1 -> st_sd reports Unbalanced CoLeaveServiceDomain, st_sta matches.
            popped = null_mut();
            assert_eq!(ctx171::CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            assert_eq!(CoVrfCheckThreadState(st_sd), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_SERVICE_DOMAIN_MISMATCH);
            assert_eq!(
                stops[0].message,
                "Unbalanced call to CoLeaveServiceDomain detected"
            );
            assert_eq!(CoVrfCheckThreadState(st_sta), S_OK);
            assert!(take_stops().is_empty());
            CoVrfReleaseThreadState(st_sd);
            com_call_release(ctx2);
            com_call_release(ctx1);

            // 5. Uninitialize + re-initialize STA (same count 1, new apartment context ID) -> 0x10000403.
            ole32::CoUninitialize();
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_COINIT_MISMATCH);
            assert_eq!(
                stops[0].message,
                "This thread has been uninitialized and re-initialized"
            );
            assert_eq!(stops[0].param1, 1);

            // 6. Clearing TEB->ReservedForOle (ole32 unload) -> 0x10000400.
            ole_tls::CleanupTlsOleState(null_mut());
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_OLE32_UNLOADED);
            assert_eq!(stops[0].message, "ole32 has been unloaded and re-loaded");

            // 7. Missing VerifierStopMessage export still returns S_FALSE cleanly without crashing.
            TEST_HOOK.lock().unwrap().as_mut().unwrap().stop_proc = None;
            assert_eq!(CoVrfCheckThreadState(st_sta), S_FALSE);
            assert!(take_stops().is_empty());

            CoVrfReleaseThreadState(st_sta);
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn context_ids_follow_apartment_lifetime_including_mta_cookies() {
        fn snapshot() -> Guid {
            unsafe {
                let mut state = null_mut();
                assert_eq!(CoVrfGetThreadState(&mut state), S_OK);
                assert!(!state.is_null());
                let id = state.cast::<ThreadStateBlock>().read_unaligned().context_id;
                CoVrfReleaseThreadState(state);
                assert_ne!(id, Guid::ZERO);
                id
            }
        }
        fn mta() -> Guid {
            std::thread::spawn(|| unsafe {
                assert_eq!(
                    ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                    S_OK
                );
                let id = snapshot();
                ole32::CoUninitialize();
                ole_tls::CleanupTlsOleState(null_mut());
                id
            })
            .join()
            .unwrap()
        }
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_ids.exe", true);
            env.set_peb_verifier_flag(true);
            let mut cookie = null_mut();
            assert_eq!(super::super::CoIncrementMTAUsage(&mut cookie), S_OK);
            let shared = mta();
            assert_eq!(mta(), shared);
            assert_eq!(super::super::CoDecrementMTAUsage(cookie), S_OK);
            assert_ne!(mta(), shared);
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let sta = snapshot();
            assert_eq!(sta, snapshot());
            assert_ne!(sta, shared);
            ole32::CoUninitialize();
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_ne!(snapshot(), sta);
            ole32::CoUninitialize();
            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn worker_thread_isolation_and_mta_lifecycle() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_mt_test.exe", true);
            env.set_peb_verifier_flag(true);

            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut main_state = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut main_state), S_OK);
            assert!(!main_state.is_null());

            // Worker thread enters/leaves MTA and creates a service domain; main thread stays clean.
            std::thread::spawn(|| {
                assert_eq!(
                    ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                    S_OK
                );
                let mut w_state = null_mut();
                assert_eq!(CoVrfGetThreadState(&mut w_state), S_OK);
                assert!(!w_state.is_null());
                let mut unk = null_mut();
                assert_eq!(
                    ole32::CoCreateInstance(
                        (&ctx171::CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                        null_mut(),
                        CLSCTX_INPROC_SERVER,
                        (&IID_IUnknown as *const Guid).cast(),
                        &mut unk,
                    ),
                    S_OK
                );
                com_call_release(unk);
                assert_eq!(CoVrfCheckThreadState(w_state), S_OK);
                CoVrfReleaseThreadState(w_state);
                ole32::CoUninitialize();
                ole_tls::CleanupTlsOleState(null_mut());
            })
            .join()
            .unwrap();

            assert_eq!(CoVrfCheckThreadState(main_state), S_OK);
            assert!(take_stops().is_empty());
            CoVrfReleaseThreadState(main_state);
            ole32::CoUninitialize();
            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn process_view_ownership_and_staged_callback_buffers() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_view_test.exe", true);
            env.set_peb_verifier_flag(true);

            let heap_h = GetProcessHeap();
            let observed_query_free_rejected = Arc::new(AtomicBool::new(false));
            let observed_query_size = Arc::new(AtomicUsize::new(0));
            let free_flag = Arc::clone(&observed_query_free_rejected);
            let size_flag = Arc::clone(&observed_query_size);
            set_query_action(move |verifying, flags| {
                let h = GetProcessHeap();
                assert!(!verifying.is_null() && !flags.is_null());
                assert!(heap::is_ours(verifying.cast()));
                assert_eq!(flags as usize, verifying as usize + size_of::<u32>());
                let sz = HeapSize(h, 0, verifying.cast());
                let freed = HeapFree(h, 0, verifying.cast());
                size_flag.store(sz, Ordering::Release);
                free_flag.store(freed == FALSE, Ordering::Release);
            });

            let mut st = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(!st.is_null());
            assert_eq!(
                observed_query_size.load(Ordering::Acquire),
                size_of::<StagedQueryBuf>()
            );
            assert!(
                observed_query_free_rejected.load(Ordering::Acquire),
                "staged query outputs must be backed by ProcessView and reject guest HeapFree"
            );

            // Retained ThreadStateBlock is ProcessView-backed: HeapSize matches 0x20,
            // guest HeapFree is rejected, and CoVrfReleaseThreadState drops it cleanly.
            assert_eq!(HeapSize(heap_h, 0, st), size_of::<ThreadStateBlock>());
            assert_eq!(HeapFree(heap_h, 0, st), FALSE);
            assert_eq!(CoVrfCheckThreadState(st), S_OK);

            // CoVrfReleaseThreadState must never free a foreign guest heap allocation.
            let foreign = HeapAlloc(heap_h, HEAP_ZERO_MEMORY, size_of::<ThreadStateBlock>());
            assert!(!foreign.is_null());
            CoVrfReleaseThreadState(foreign);
            assert_eq!(HeapSize(heap_h, 0, foreign), size_of::<ThreadStateBlock>());
            assert_eq!(CoVrfCheckThreadState(foreign), E_INVALIDARG);
            assert_eq!(HeapFree(heap_h, 0, foreign), TRUE);

            // Genuine release drops ProcessView and invalidates future checks.
            CoVrfReleaseThreadState(st);
            assert_eq!(CoVrfCheckThreadState(st), E_INVALIDARG);
            assert!(take_stops().is_empty());

            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn output_span_revalidation_across_verifier_callbacks() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_span_test.exe", true);
            env.set_peb_verifier_flag(true);

            let heap_h = GetProcessHeap();
            let before_live = LIVE_STATES.lock().unwrap().len();

            // 1. HeapFree + immediate ABA realloc of ppvState inside VerifierQueryRuntimeFlags.
            let heap_ppv =
                HeapAlloc(heap_h, HEAP_ZERO_MEMORY, size_of::<*mut c_void>()).cast::<*mut c_void>();
            assert!(!heap_ppv.is_null());
            let heap_ppv_addr = heap_ppv as usize;
            let aba_slot = Arc::new(AtomicUsize::new(0));
            let aba_out = Arc::clone(&aba_slot);
            set_query_action(move |_, _| {
                let h = GetProcessHeap();
                assert_eq!(HeapFree(h, 0, heap_ppv_addr as *mut c_void), TRUE);
                let reused = HeapAlloc(h, HEAP_ZERO_MEMORY, size_of::<*mut c_void>());
                if !reused.is_null() {
                    reused
                        .cast::<usize>()
                        .write_unaligned(0x55AA_55AA_55AA_55AA);
                }
                aba_out.store(reused as usize, Ordering::Release);
            });
            assert_eq!(CoVrfGetThreadState(heap_ppv), E_POINTER);
            assert_eq!(LIVE_STATES.lock().unwrap().len(), before_live);
            let aba_addr = aba_slot.load(Ordering::Acquire);
            if aba_addr != 0 {
                assert_eq!(
                    (aba_addr as *const usize).read_unaligned(),
                    0x55AA_55AA_55AA_55AA
                );
                assert_eq!(HeapFree(heap_h, 0, aba_addr as *mut c_void), TRUE);
            }

            // 2. VirtualProtect(PAGE_READONLY) of ppvState inside VerifierQueryRuntimeFlags.
            let vm_ppv = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                .cast::<*mut c_void>();
            assert!(!vm_ppv.is_null());
            let vm_addr = vm_ppv as usize;
            set_query_action(move |_, _| {
                let mut old = 0u32;
                assert_eq!(
                    VirtualProtect(vm_addr as *mut c_void, 4096, PAGE_READONLY, &mut old),
                    TRUE
                );
            });
            assert_eq!(CoVrfGetThreadState(vm_ppv), E_POINTER);
            assert!(vm_ppv.read_unaligned().is_null());
            assert_eq!(LIVE_STATES.lock().unwrap().len(), before_live);
            assert_eq!(VirtualFree(vm_ppv.cast(), 0, MEM_RELEASE), TRUE);

            // 3. VirtualFree of ppvState inside VerifierQueryRuntimeFlags.
            let vm_ppv2 = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                .cast::<*mut c_void>();
            assert!(!vm_ppv2.is_null());
            let vm_addr2 = vm_ppv2 as usize;
            set_query_action(move |_, _| {
                assert_eq!(VirtualFree(vm_addr2 as *mut c_void, 0, MEM_RELEASE), TRUE);
            });
            assert_eq!(CoVrfGetThreadState(vm_ppv2), E_POINTER);
            assert_eq!(LIVE_STATES.lock().unwrap().len(), before_live);

            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn module_live_identity_recursion_and_mid_callback_release() {
        std::thread::spawn(|| unsafe {
            let env = EnvGuard::new("verifier457_hardening_test.exe", true);
            env.set_peb_verifier_flag(true);

            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut st = null_mut();
            assert_eq!(CoVrfGetThreadState(&mut st), S_OK);
            assert!(!st.is_null());

            // 1. Recursion guard inside VerifierQueryRuntimeFlags.
            let st_addr = st as usize;
            let nested_get_hr = Arc::new(AtomicI32::new(S_OK));
            let nested_check_hr = Arc::new(AtomicI32::new(S_OK));
            let nested_out_is_null = Arc::new(AtomicBool::new(false));
            let (p_get_hr, p_chk_hr, p_null) = (
                Arc::clone(&nested_get_hr),
                Arc::clone(&nested_check_hr),
                Arc::clone(&nested_out_is_null),
            );
            let calls_before = MOCK_QUERY_CALLS.load(Ordering::Acquire);
            set_query_action(move |_, _| {
                let mut inner_st = 0xDEADusize as *mut c_void;
                let hr1 = CoVrfGetThreadState(&mut inner_st);
                let hr2 = CoVrfCheckThreadState(st_addr as *mut c_void);
                p_get_hr.store(hr1, Ordering::Release);
                p_chk_hr.store(hr2, Ordering::Release);
                p_null.store(inner_st.is_null(), Ordering::Release);
            });
            assert_eq!(CoVrfCheckThreadState(st), S_OK);
            assert_eq!(nested_get_hr.load(Ordering::Acquire), E_UNEXPECTED);
            assert_eq!(nested_check_hr.load(Ordering::Acquire), E_UNEXPECTED);
            assert!(nested_out_is_null.load(Ordering::Acquire));
            assert_eq!(MOCK_QUERY_CALLS.load(Ordering::Acquire), calls_before + 1);

            // 2. Recursion guard inside VerifierStopMessage.
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_FALSE
            );
            nested_get_hr.store(S_OK, Ordering::Release);
            nested_check_hr.store(S_OK, Ordering::Release);
            nested_out_is_null.store(false, Ordering::Release);
            let (p_get_hr, p_chk_hr, p_null) = (
                Arc::clone(&nested_get_hr),
                Arc::clone(&nested_check_hr),
                Arc::clone(&nested_out_is_null),
            );
            set_stop_action(move |_| {
                let mut inner_st = 0xBEEFusize as *mut c_void;
                let hr1 = CoVrfGetThreadState(&mut inner_st);
                let hr2 = CoVrfCheckThreadState(st_addr as *mut c_void);
                p_get_hr.store(hr1, Ordering::Release);
                p_chk_hr.store(hr2, Ordering::Release);
                p_null.store(inner_st.is_null(), Ordering::Release);
            });
            assert_eq!(CoVrfCheckThreadState(st), S_FALSE);
            assert_eq!(nested_get_hr.load(Ordering::Acquire), E_UNEXPECTED);
            assert_eq!(nested_check_hr.load(Ordering::Acquire), E_UNEXPECTED);
            assert!(nested_out_is_null.load(Ordering::Acquire));
            assert_eq!(take_stops().len(), 1);
            ole32::CoUninitialize();

            // 3. Verifier module unloaded during VerifierQueryRuntimeFlags -> treated as inactive.
            set_query_action(|_, _| {
                TEST_HOOK.lock().unwrap().as_mut().unwrap().live = false;
            });
            let mut st_unloaded = 0x1usize as *mut c_void;
            assert_eq!(CoVrfGetThreadState(&mut st_unloaded), S_OK);
            assert!(st_unloaded.is_null());

            // 4. Verifier module replaced (same HMODULE, new generation) during VerifierQueryRuntimeFlags.
            {
                let mut guard = TEST_HOOK.lock().unwrap();
                let cfg = guard.as_mut().unwrap();
                cfg.live = true;
                cfg.generation = 2;
            }
            set_query_action(|_, _| {
                TEST_HOOK.lock().unwrap().as_mut().unwrap().generation = 3;
            });
            let mut st_replaced = 0x1usize as *mut c_void;
            assert_eq!(CoVrfGetThreadState(&mut st_replaced), S_OK);
            assert!(st_replaced.is_null());

            // 5. Two-stop mismatch (OleInitialize + CoPushServiceDomain): unload/replace during
            //    stop #1 suppresses stop #2 while still returning S_FALSE.
            let ctx = create_frozen_context();
            assert_eq!(ole32::OleInitialize(null_mut()), S_OK);
            assert_eq!(ctx171::CoPushServiceDomain(ctx), S_OK);
            set_stop_action(|code| {
                assert_eq!(code, STOP_OLEINIT_MISMATCH);
                TEST_HOOK.lock().unwrap().as_mut().unwrap().live = false;
            });
            assert_eq!(CoVrfCheckThreadState(st), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_OLEINIT_MISMATCH);

            // Repeat with same-HMODULE generation replacement during stop #1.
            {
                let mut guard = TEST_HOOK.lock().unwrap();
                let cfg = guard.as_mut().unwrap();
                cfg.live = true;
                cfg.generation = 4;
            }
            set_stop_action(|code| {
                assert_eq!(code, STOP_OLEINIT_MISMATCH);
                TEST_HOOK.lock().unwrap().as_mut().unwrap().generation = 5;
            });
            assert_eq!(CoVrfCheckThreadState(st), S_FALSE);
            let stops = take_stops();
            assert_eq!(stops.len(), 1);
            assert_eq!(stops[0].code, STOP_OLEINIT_MISMATCH);

            let mut popped = null_mut();
            assert_eq!(ctx171::CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(ctx);
            ole32::OleUninitialize();

            // 6. State released mid-callback during VerifierQueryRuntimeFlags -> E_INVALIDARG, 0 stops.
            set_query_action(move |_, _| {
                CoVrfReleaseThreadState(st_addr as *mut c_void);
            });
            assert_eq!(CoVrfCheckThreadState(st), E_INVALIDARG);
            assert!(take_stops().is_empty());

            ole32::CoUninitialize();
            ole_tls::CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }
}
