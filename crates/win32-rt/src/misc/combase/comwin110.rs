//! Verified guest-local retail Windows 10/11 x64 `combase.dll` window-property
//! interface (WIP) and DDE class-cache exports replacing Wine 12 stub entries
//! in `db/wine12_exports.tsv`:
//! - `InternalRegisterWindowPropInterface`
//! - `InternalGetWindowPropInterface`
//! - `InternalCCGetClassInformationForDde`
//! - `InternalCCGetClassInformationFromKey`
//! - `InternalCCSetDdeServerWindow`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`,
//!    `combase.pdb` SHA-256 `bed589f4ba82761a893764e1ccf51c34b26af7d78d2e8743692cae2c72cdbafc`):
//!   - `InternalRegisterWindowPropInterface` (ord `415`, RVA `0xccbb0` ->
//!     `CRpcResolver::RegisterWindowPropInterface` RVA `0xa66e8`):
//!     `HRESULT WINAPI InternalRegisterWindowPropInterface(HWND hWnd, const STDOBJREF *pStd, const OXID_INFO *pOxidInfo, BOOL fDragDrop, DWORD_PTR *pdwCookie)`.
//!   - `InternalGetWindowPropInterface` (ord `402`, RVA `0xcd0c0` ->
//!     `CRpcResolver::GetWindowPropInterface` RVA `0xa67c8`):
//!     `HRESULT WINAPI InternalGetWindowPropInterface(HWND hWnd, DWORD_PTR dwCookie, BOOL fRevoke, STDOBJREF *pStd, OXID_INFO *pOxidInfo)`.
//!   - `tagSTDOBJREF` (`0x28` bytes, NDR type format string `0x1f8f02 + 0x158`),
//!     `tagOXID_INFO` (`0x40` bytes, `OXIDEntry::FillOXID_INFO` RVA `0x64de0`
//!     and NDR type format string `0x1f8f02 + 0x192`), `MIDL_user_allocate` /
//!     `MIDL_user_free` (`0xa0a70` / `0xceec0`, process heap).
//!   - `InternalCCGetClassInformationForDde` (ord `380`, RVA `0x17d4f0`),
//!     `InternalCCGetClassInformationFromKey` (ord `381`, RVA `0x17d510`),
//!     `InternalCCSetDdeServerWindow` (ord `382`, RVA `0x17d530`).
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`,
//!    `combase.pdb` SHA-256 `bdf656fc7daea74fb2ee9ede96c6e6128f11e13cd0ea44316e51112e9291813e`):
//!   - `InternalCCGetClassInformationForDde` (ord `469`, RVA `0x1cbac0` ->
//!     `CClassCache::GetClassInformationForDde` RVA `0x1cb78c`,
//!     `CLSvrClassEntry::GetDDEInfo` RVA `0x1cba08`,
//!     `CLSvrClassEntry::GetClassInterface` RVA `0x95810`).
//!   - `InternalCCGetClassInformationFromKey` (ord `470`, RVA `0x1cbae0` ->
//!     `CClassCache::GetClassInformationFromKey` RVA `0x1cb8f8`).
//!   - `InternalCCSetDdeServerWindow` (ord `471`, RVA `0x1cbb00`; revoke
//!     `WM_USER` delivery in `CLSvrClassEntry::CFinishObject::Finish` RVA
//!     `0x906c0` -> `0x907b4..0x907dc`).
//!   - Note: `InternalRegisterWindowPropInterface` (ord `514`, RVA `0x192140`)
//!     and `InternalGetWindowPropInterface` (ord `493`, RVA `0x192140`) were
//!     superseded by `*2` variants in Win11 24H2; we implement the live Win10
//!     contract verified above.
//! - Retail x64 `rpcss.dll` `10.0.19041.207`
//!   (SHA-256 `29405230e68e4bd26ca9e115d25a4bbcf6c69007a9066af0550d5a8caf451ff1`,
//!    `rpcss.pdb` SHA-256 `9b3c31aa7486b181bd39a06dffa299a0d881e18246b25ac12028cfe9c9a32f48`):
//!   - `RegisterWindowPropInterface` (RVA `0x35b10`), `CWIPTable::AddEntry`
//!     (RVA `0x3591c`, cookie base `0x1388`), `GetWindowPropInterface` (RVA
//!     `0x40450`), `CWIPTable::GetEntry` (RVA `0x4052c`: `E_INVALIDARG` on
//!     unknown/revoked cookie, `E_ACCESSDENIED` on HWND mismatch, deep-copied
//!     `DUALSTRINGARRAY` returned to caller, slot cleared when `fRevoke != 0`).
//! - Retail x64 `ole32.dll`
//!   (SHA-256 `694bea2e6015f6756ca36245d39cca570ec543a49d02ac68de1a0aad430d129c`,
//!    `ole32.pdb` SHA-256 `3964097189e93a8cebc8bc4fc23ccfcaa73c685e5beed551df29a5d64762bf25`):
//!   - Verified `_tagDdeClassInfo` (`0x20` bytes) and `WM_USER` (`0x0400`)
//!     handling in `SrvrWndProc` (`0x71b30`), `CDDEServer::Create` (`0x705b0`),
//!     and callers at `0x7070f`, `0x70d37`, `0x70d4e`, `0x71f19`, `0x735b2`.
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   - `pub(crate) mod comwin110;`
//!   - `pub use comwin110::{InternalCCGetClassInformationForDde, InternalCCGetClassInformationFromKey, InternalCCSetDdeServerWindow, InternalGetWindowPropInterface, InternalRegisterWindowPropInterface};`
//!   - `// @exports InternalCCGetClassInformationForDde InternalCCGetClassInformationFromKey InternalCCSetDdeServerWindow InternalGetWindowPropInterface InternalRegisterWindowPropInterface`
//!   - In `retire_apartment(id)`: `comwin110::uninitialize(id);`
//! - `crates/win32-rt/src/misc/ole32.rs`:
//!   - In `CoRegisterClassObject`: call `super::combase::comwin110::on_class_object_registered(cookie, clsid, Arc::clone(&punk), cls_context, flags);`
//!   - In `CoRevokeClassObject`: call `super::combase::comwin110::on_class_object_revoked(dw_register);` strictly outside `REGISTERED_CLASS_OBJECTS` lock.
//!   - In `suspend_class_objects`: call `super::combase::comwin110::on_class_objects_suspended(suspend);` strictly outside `REGISTERED_CLASS_OBJECTS` lock.
//! - `crates/win32-rt/src/user32/window.rs`:
//!   - In `free_window(hwnd)`: call `crate::misc::combase::comwin110::on_window_destroyed(hwnd);` (optional eager cleanup; `Weak<Window>` also enforces live HWND lifetime lazily).
//!
//! # Scope and limitations
//! - Guest-local process-scoped WIP table and DDE class-cache metadata; no
//!   cross-process RPCSS/SCM brokering, AppContainer/IL checks, or cross-process
//!   DDE window messaging.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{current_apartment_id, interface, ApartmentId, CoGetTreatAsClass};
use crate::com::{com_call_qi, ComPtr, Guid, IID_IClassFactory};
use crate::misc::ole32;
use crate::misc::oleaut32::marshal::check;
use crate::types::{BOOL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, HRESULT, HWND, S_OK, TRUE};
use crate::user32::message::SendMessageW;
use crate::user32::window::{self, Window};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

/// Cookie base from retail `rpcss.dll!CWIPTable::AddEntry` (RVA `0x35a60`).
const WIP_COOKIE_BASE: u64 = 0x1388;

const CLSCTX_LOCAL_SERVER: u32 = 4;
const REGCLS_MULTIPLEUSE: u32 = 1;
const REGCLS_MULTI_SEPARATE: u32 = 2;
const REGCLS_SUSPENDED: u32 = 4;
const REGCLS_SURROGATE: u32 = 8;
/// Matches `CLSvrClassEntry::GetClassInterface` (`0x9584a: test al, 0xb`).
const REGCLS_MULTI_MASK: u32 = REGCLS_MULTIPLEUSE | REGCLS_MULTI_SEPARATE | REGCLS_SURROGATE;
/// Matches `CLSvrClassEntry::GetClassInterface` (`0x958f9: test sil, 0x10`).
const CLS_SINGLEUSE_USED: u32 = 0x10;
/// Matches `CLSvrClassEntry::CFinishObject::Finish` (`0x907c7: mov r9d, 0x400`).
const WM_USER: u32 = 0x0400;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StdObjRef {
    flags: u32,
    c_public_refs: u32,
    oxid: u64,
    oid: u64,
    ipid: Guid,
}

const _: () = {
    assert!(size_of::<StdObjRef>() == 0x28);
    assert!(offset_of!(StdObjRef, flags) == 0x00);
    assert!(offset_of!(StdObjRef, c_public_refs) == 0x04);
    assert!(offset_of!(StdObjRef, oxid) == 0x08);
    assert!(offset_of!(StdObjRef, oid) == 0x10);
    assert!(offset_of!(StdObjRef, ipid) == 0x18);
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct OxidInfo {
    dw_tid: u32,
    dw_pid: u32,
    dw_authn_hint: u32,
    version_major: u16,
    version_minor: u16,
    ipid_rem_unknown: Guid,
    dw_flags: u32,
    _pad: u32,
    psa: *mut u8,
    guid_process_id: Guid,
}

const _: () = {
    assert!(size_of::<OxidInfo>() == 0x40);
    assert!(offset_of!(OxidInfo, dw_tid) == 0x00);
    assert!(offset_of!(OxidInfo, dw_pid) == 0x04);
    assert!(offset_of!(OxidInfo, dw_authn_hint) == 0x08);
    assert!(offset_of!(OxidInfo, version_major) == 0x0c);
    assert!(offset_of!(OxidInfo, version_minor) == 0x0e);
    assert!(offset_of!(OxidInfo, ipid_rem_unknown) == 0x10);
    assert!(offset_of!(OxidInfo, dw_flags) == 0x20);
    assert!(offset_of!(OxidInfo, psa) == 0x28);
    assert!(offset_of!(OxidInfo, guid_process_id) == 0x30);
};

#[derive(Clone, Copy, Debug)]
struct OxidInfoData {
    dw_tid: u32,
    dw_pid: u32,
    dw_authn_hint: u32,
    version_major: u16,
    version_minor: u16,
    ipid_rem_unknown: Guid,
    dw_flags: u32,
    guid_process_id: Guid,
}

impl From<OxidInfo> for OxidInfoData {
    fn from(v: OxidInfo) -> Self {
        Self {
            dw_tid: v.dw_tid,
            dw_pid: v.dw_pid,
            dw_authn_hint: v.dw_authn_hint,
            version_major: v.version_major,
            version_minor: v.version_minor,
            ipid_rem_unknown: v.ipid_rem_unknown,
            dw_flags: v.dw_flags,
            guid_process_id: v.guid_process_id,
        }
    }
}

impl OxidInfoData {
    fn into_wire(self, psa: *mut u8) -> OxidInfo {
        OxidInfo {
            dw_tid: self.dw_tid,
            dw_pid: self.dw_pid,
            dw_authn_hint: self.dw_authn_hint,
            version_major: self.version_major,
            version_minor: self.version_minor,
            ipid_rem_unknown: self.ipid_rem_unknown,
            dw_flags: self.dw_flags,
            _pad: 0,
            psa,
            guid_process_id: self.guid_process_id,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct DdeClassInfo {
    dw_context_mask: u32,
    f_claim_factory: BOOL,
    dw_context: u32,
    dw_flags: u32,
    dw_thread_id: u32,
    dw_registration_key: u32,
    punk: *mut c_void,
}

const _: () = {
    assert!(size_of::<DdeClassInfo>() == 0x20);
    assert!(offset_of!(DdeClassInfo, dw_context_mask) == 0x00);
    assert!(offset_of!(DdeClassInfo, f_claim_factory) == 0x04);
    assert!(offset_of!(DdeClassInfo, dw_context) == 0x08);
    assert!(offset_of!(DdeClassInfo, dw_flags) == 0x0c);
    assert!(offset_of!(DdeClassInfo, dw_thread_id) == 0x10);
    assert!(offset_of!(DdeClassInfo, dw_registration_key) == 0x14);
    assert!(offset_of!(DdeClassInfo, punk) == 0x18);
};

struct WipEntry {
    hwnd: usize,
    window: Weak<Window>,
    std_ref: StdObjRef,
    oxid_info: OxidInfoData,
    psa_security_offset: u16,
    psa_entries: Vec<u16>,
}

struct WipTable {
    next_cookie: u64,
    entries: HashMap<u64, WipEntry>,
}

impl WipTable {
    fn new() -> Self {
        Self {
            next_cookie: WIP_COOKIE_BASE,
            entries: HashMap::new(),
        }
    }

    fn purge_dead(&mut self) {
        self.entries
            .retain(|_, entry| is_live_window(entry.hwnd, &entry.window));
    }
}

static WIP_TABLE: LazyLock<Mutex<WipTable>> = LazyLock::new(|| Mutex::new(WipTable::new()));

fn wip_table() -> MutexGuard<'static, WipTable> {
    WIP_TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

struct DdeClassEntry {
    cookie: u32,
    clsid: [u8; 16],
    punk: Arc<ComPtr>,
    cls_context: u32,
    reg_flags: u32,
    dde_flags: u32,
    owner_apartment: Option<ApartmentId>,
    apartment_id: u32,
    suspended: bool,
    dde_server: Option<(usize, Weak<Window>)>,
}

static DDE_CLASS_TABLE: LazyLock<Mutex<Vec<DdeClassEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn dde_table() -> MutexGuard<'static, Vec<DdeClassEntry>> {
    DDE_CLASS_TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_live_window(hwnd: usize, weak: &Weak<Window>) -> bool {
    let Some(expected) = weak.upgrade() else {
        return false;
    };
    window::get(hwnd).is_some_and(|live| Arc::ptr_eq(&live, &expected))
}

fn apartment_id_u32(id: ApartmentId) -> u32 {
    let n = match id {
        ApartmentId::Sta(n) | ApartmentId::Mta(n) => n,
    };
    let lo = n as u32;
    if lo != 0 {
        lo
    } else {
        1
    }
}

unsafe fn read_dual_string_array(psa: *const u8) -> Option<(u16, Vec<u16>)> {
    if psa.is_null() || check(psa, 4, false).is_err() {
        return None;
    }
    let num_entries = psa.cast::<u16>().read_unaligned();
    let sec_offset = psa.add(2).cast::<u16>().read_unaligned();
    if sec_offset > num_entries {
        return None;
    }
    let byte_len = 4usize.checked_add((num_entries as usize) * 2)?;
    if check(psa, byte_len, false).is_err() {
        return None;
    }
    let mut entries = Vec::with_capacity(num_entries as usize);
    let data = psa.add(4);
    for i in 0..num_entries as usize {
        entries.push(data.add(i * 2).cast::<u16>().read_unaligned());
    }
    Some((sec_offset, entries))
}

unsafe fn alloc_dual_string_array(sec_offset: u16, entries: &[u16]) -> Result<*mut u8, HRESULT> {
    let num_entries = u16::try_from(entries.len()).map_err(|_| E_INVALIDARG)?;
    let byte_len = 4usize + entries.len() * 2;
    let raw = ole32::CoTaskMemAlloc(byte_len).cast::<u8>();
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    raw.cast::<u16>().write_unaligned(num_entries);
    raw.add(2).cast::<u16>().write_unaligned(sec_offset);
    let dst = raw.add(4);
    for (i, &unit) in entries.iter().enumerate() {
        dst.add(i * 2).cast::<u16>().write_unaligned(unit);
    }
    Ok(raw)
}

unsafe fn notify_dde_server_revoke(dde_server: Option<(usize, Weak<Window>)>) {
    if let Some((hwnd, weak)) = dde_server {
        if is_live_window(hwnd, &weak) {
            SendMessageW(hwnd as HWND, WM_USER, 0, 0);
        }
    }
}

/// Lifecycle hook called from `ole32::CoRegisterClassObject` after pushing a
/// live guest registration.
pub(crate) fn on_class_object_registered(
    cookie: u32,
    clsid: [u8; 16],
    punk: Arc<ComPtr>,
    cls_context: u32,
    reg_flags: u32,
) {
    let owner_apartment = current_apartment_id();
    let apartment_id = owner_apartment
        .map(apartment_id_u32)
        .unwrap_or_else(crate::teb::thread_id);
    dde_table().push(DdeClassEntry {
        cookie,
        clsid,
        punk,
        cls_context,
        reg_flags,
        dde_flags: 0,
        owner_apartment,
        apartment_id,
        suspended: (reg_flags & REGCLS_SUSPENDED) != 0,
        dde_server: None,
    });
}

/// Lifecycle hook called from `ole32::CoRevokeClassObject` strictly outside
/// `REGISTERED_CLASS_OBJECTS` lock.
pub(crate) unsafe fn on_class_object_revoked(cookie: u32) {
    let removed = {
        let mut table = dde_table();
        table
            .iter()
            .position(|entry| entry.cookie == cookie)
            .map(|idx| table.remove(idx))
    };
    if let Some(entry) = removed {
        let DdeClassEntry {
            dde_server, punk, ..
        } = entry;
        notify_dde_server_revoke(dde_server);
        drop(punk);
    }
}

/// Keep the DDE index in sync under the class registry lock. Never call out here.
pub(crate) fn on_class_objects_suspended(suspend: bool) {
    let mut table = dde_table();
    for entry in table.iter_mut() {
        if !suspend || (entry.cls_context & CLSCTX_LOCAL_SERVER) != 0 {
            entry.suspended = suspend;
        }
    }
}

/// Lifecycle hook called from `combase::retire_apartment(id)`.
pub(super) unsafe fn uninitialize(id: ApartmentId) {
    let drained: Vec<DdeClassEntry> = {
        let mut table = dde_table();
        let mut removed = Vec::new();
        let mut i = 0;
        while i < table.len() {
            if table[i].owner_apartment == Some(id) {
                removed.push(table.remove(i));
            } else {
                i += 1;
            }
        }
        removed
    };
    for entry in drained {
        let DdeClassEntry {
            dde_server, punk, ..
        } = entry;
        notify_dde_server_revoke(dde_server);
        drop(punk);
    }
}

/// Lifecycle hook called from `user32::window::free_window(hwnd)` to eagerly
/// reap WIP entries and clear dead DDE server windows.
pub(crate) fn on_window_destroyed(hwnd: usize) {
    {
        let mut wip = wip_table();
        wip.entries
            .retain(|_, entry| entry.hwnd != hwnd && is_live_window(entry.hwnd, &entry.window));
    }
    {
        let mut dde = dde_table();
        for entry in dde.iter_mut() {
            if let Some((srv_hwnd, ref weak)) = entry.dde_server {
                if srv_hwnd == hwnd || !is_live_window(srv_hwnd, weak) {
                    entry.dde_server = None;
                }
            }
        }
    }
}

enum DdeLookupOutcome {
    NotFound,
    FailedClearPunk,
    SuccessNoFactory(DdeClassInfo),
    ClaimFactory {
        info: DdeClassInfo,
        punk: Arc<ComPtr>,
    },
}

unsafe fn populate_dde_info(
    entry: &mut DdeClassEntry,
    mut info: DdeClassInfo,
    cur_apt: ApartmentId,
) -> DdeLookupOutcome {
    if (entry.cls_context & info.dw_context_mask) == 0 || entry.owner_apartment != Some(cur_apt) {
        return DdeLookupOutcome::FailedClearPunk;
    }
    info.dw_context = entry.cls_context;
    info.dw_flags = entry.dde_flags;
    info.dw_thread_id = entry.apartment_id;
    info.dw_registration_key = entry.cookie;
    if info.f_claim_factory != 1 {
        info.punk = null_mut();
        return DdeLookupOutcome::SuccessNoFactory(info);
    }
    // Mirrors CLSvrClassEntry::GetClassInterface (RVA 0x95810):
    // reject suspended registrations and consume single-use registrations.
    if entry.suspended {
        return DdeLookupOutcome::FailedClearPunk;
    }
    if (entry.reg_flags & REGCLS_MULTI_MASK) == 0 {
        if (entry.dde_flags & CLS_SINGLEUSE_USED) != 0 {
            return DdeLookupOutcome::FailedClearPunk;
        }
        entry.dde_flags |= CLS_SINGLEUSE_USED;
        entry.cls_context = 0;
    }
    DdeLookupOutcome::ClaimFactory {
        info,
        punk: Arc::clone(&entry.punk),
    }
}

unsafe fn finish_dde_outcome(lp_dde_info: *mut u8, outcome: DdeLookupOutcome) -> BOOL {
    let out = lp_dde_info.cast::<DdeClassInfo>();
    match outcome {
        DdeLookupOutcome::NotFound => FALSE,
        DdeLookupOutcome::FailedClearPunk => {
            lp_dde_info
                .add(offset_of!(DdeClassInfo, punk))
                .cast::<*mut c_void>()
                .write_unaligned(null_mut());
            FALSE
        }
        DdeLookupOutcome::SuccessNoFactory(info) => {
            out.write_unaligned(info);
            TRUE
        }
        DdeLookupOutcome::ClaimFactory { mut info, punk } => {
            let raw = punk.as_ptr();
            if interface::method(raw, 0).is_err() {
                info.punk = null_mut();
                out.write_unaligned(info);
                return FALSE;
            }
            let mut factory = null_mut();
            let hr = com_call_qi(raw, &IID_IClassFactory, &mut factory);
            drop(punk);
            // QI and a racing revoke's final Release can re-enter the guest.
            if check(lp_dde_info, size_of::<DdeClassInfo>(), true).is_err() {
                if hr >= 0 {
                    if let Ok(release) = interface::method(factory, 2) {
                        crate::call_guest8(release, factory as u64, 0, 0, 0, 0, 0, 0, 0);
                    }
                }
                return FALSE;
            }
            if hr < 0 || factory.is_null() {
                info.punk = null_mut();
                out.write_unaligned(info);
                return FALSE;
            }
            info.punk = factory;
            out.write_unaligned(info);
            TRUE
        }
    }
}

/// Retail `combase.dll` `10.0.10240.16384` ord `415`, RVA `0xccbb0` ->
/// `CRpcResolver::RegisterWindowPropInterface` (`0xa66e8`):
/// `HRESULT WINAPI InternalRegisterWindowPropInterface(HWND, const STDOBJREF*, const OXID_INFO*, BOOL, DWORD_PTR*)`.
pub unsafe extern "win64" fn InternalRegisterWindowPropInterface(
    hwnd: HWND,
    p_std: *const u8,
    p_oxid_info: *const u8,
    _f_drag_drop: BOOL,
    pdw_cookie: *mut u64,
) -> HRESULT {
    if check(pdw_cookie.cast(), size_of::<u64>(), true).is_err() {
        return E_INVALIDARG;
    }
    pdw_cookie.write_unaligned(0);
    if check(p_std, size_of::<StdObjRef>(), false).is_err()
        || check(p_oxid_info, size_of::<OxidInfo>(), false).is_err()
    {
        return E_INVALIDARG;
    }
    if hwnd.is_null() {
        return E_INVALIDARG;
    }
    let Some(win) = window::get(hwnd as usize) else {
        return E_INVALIDARG;
    };
    let std_ref = p_std.cast::<StdObjRef>().read_unaligned();
    let oxid_wire = p_oxid_info.cast::<OxidInfo>().read_unaligned();
    let Some((psa_security_offset, psa_entries)) = read_dual_string_array(oxid_wire.psa) else {
        return E_INVALIDARG;
    };

    let cookie = {
        let mut wip = wip_table();
        wip.purge_dead();
        let mut next = wip.next_cookie;
        if next < WIP_COOKIE_BASE {
            next = WIP_COOKIE_BASE;
        }
        while wip.entries.contains_key(&next) {
            next = next.wrapping_add(1).max(WIP_COOKIE_BASE);
        }
        wip.next_cookie = next.wrapping_add(1).max(WIP_COOKIE_BASE);
        wip.entries.insert(
            next,
            WipEntry {
                hwnd: hwnd as usize,
                window: Arc::downgrade(&win),
                std_ref,
                oxid_info: OxidInfoData::from(oxid_wire),
                psa_security_offset,
                psa_entries,
            },
        );
        next
    };

    pdw_cookie.write_unaligned(cookie);
    S_OK
}

/// Retail `combase.dll` `10.0.10240.16384` ord `402`, RVA `0xcd0c0` ->
/// `CRpcResolver::GetWindowPropInterface` (`0xa67c8`):
/// `HRESULT WINAPI InternalGetWindowPropInterface(HWND, DWORD_PTR, BOOL, STDOBJREF*, OXID_INFO*)`.
pub unsafe extern "win64" fn InternalGetWindowPropInterface(
    hwnd: HWND,
    dw_cookie: u64,
    f_revoke: BOOL,
    p_std: *mut u8,
    p_oxid_info: *mut u8,
) -> HRESULT {
    if check(p_std, size_of::<StdObjRef>(), true).is_err()
        || check(p_oxid_info, size_of::<OxidInfo>(), true).is_err()
        || ((p_std as usize) < (p_oxid_info as usize).saturating_add(size_of::<OxidInfo>())
            && (p_oxid_info as usize) < (p_std as usize).saturating_add(size_of::<StdObjRef>()))
    {
        return E_INVALIDARG;
    }
    if dw_cookie < WIP_COOKIE_BASE {
        return E_INVALIDARG;
    }

    let snapshot = {
        let mut wip = wip_table();
        wip.purge_dead();
        let Some(entry) = wip.entries.get(&dw_cookie) else {
            return E_INVALIDARG;
        };
        if entry.hwnd != hwnd as usize {
            return E_ACCESSDENIED;
        }
        (
            entry.std_ref,
            entry.oxid_info,
            entry.psa_security_offset,
            entry.psa_entries.clone(),
            entry.window.clone(),
        )
    };

    let (std_ref, oxid_data, sec_offset, entries, expected_win) = snapshot;
    let psa_ptr = match alloc_dual_string_array(sec_offset, &entries) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };

    if f_revoke != FALSE {
        let revoked = {
            let mut wip = wip_table();
            let same = wip.entries.get(&dw_cookie).is_some_and(|e| {
                e.hwnd == hwnd as usize
                    && e.window.ptr_eq(&expected_win)
                    && is_live_window(e.hwnd, &e.window)
            });
            if same {
                wip.entries.remove(&dw_cookie).is_some()
            } else {
                false
            }
        };
        if !revoked {
            ole32::CoTaskMemFree(psa_ptr.cast());
            return E_INVALIDARG;
        }
    }

    p_std.cast::<StdObjRef>().write_unaligned(std_ref);
    p_oxid_info
        .cast::<OxidInfo>()
        .write_unaligned(oxid_data.into_wire(psa_ptr));
    S_OK
}

/// Retail `combase.dll` `10.0.26100.863` ord `469`, RVA `0x1cbac0` ->
/// `CClassCache::GetClassInformationForDde` (`0x1cb78c`):
/// `BOOL WINAPI InternalCCGetClassInformationForDde(REFCLSID clsid, LPDDECLASSINFO lpDdeInfo)`.
pub unsafe extern "win64" fn InternalCCGetClassInformationForDde(
    rclsid: *const Guid,
    lp_dde_info: *mut u8,
) -> BOOL {
    if check(rclsid.cast(), size_of::<Guid>(), false).is_err()
        || check(lp_dde_info, size_of::<DdeClassInfo>(), true).is_err()
    {
        return FALSE;
    }
    let Some(cur_apt) = current_apartment_id() else {
        return FALSE;
    };
    let original = rclsid.read_unaligned();
    let mut treat_as = Guid::default();
    let treat_hr = CoGetTreatAsClass(&original, &mut treat_as);
    if treat_hr < 0 {
        lp_dde_info
            .add(offset_of!(DdeClassInfo, punk))
            .cast::<*mut c_void>()
            .write_unaligned(null_mut());
        return FALSE;
    }
    let orig_bytes = original.to_bytes();
    let treat_bytes = (treat_hr == S_OK && treat_as != original).then(|| treat_as.to_bytes());
    let req = lp_dde_info.cast::<DdeClassInfo>().read_unaligned();

    let outcome = {
        let mut table = dde_table();
        let find_idx = |target: [u8; 16], table: &[DdeClassEntry]| -> Option<usize> {
            // Prefer an active CLSCTX_LOCAL_SERVER registration in the caller's
            // apartment; fall back to any matching local-server registration so
            // GetDDEInfo enforces the apartment check consistently.
            table
                .iter()
                .rposition(|e| {
                    e.clsid == target
                        && (e.cls_context & CLSCTX_LOCAL_SERVER) != 0
                        && e.owner_apartment == Some(cur_apt)
                })
                .or_else(|| {
                    table.iter().rposition(|e| {
                        e.clsid == target && (e.cls_context & CLSCTX_LOCAL_SERVER) != 0
                    })
                })
        };
        let idx =
            find_idx(orig_bytes, &table).or_else(|| treat_bytes.and_then(|t| find_idx(t, &table)));
        match idx {
            Some(i) => populate_dde_info(&mut table[i], req, cur_apt),
            None => DdeLookupOutcome::NotFound,
        }
    };

    finish_dde_outcome(lp_dde_info, outcome)
}

/// Retail `combase.dll` `10.0.26100.863` ord `470`, RVA `0x1cbae0` ->
/// `CClassCache::GetClassInformationFromKey` (`0x1cb8f8`):
/// `BOOL WINAPI InternalCCGetClassInformationFromKey(LPDDECLASSINFO lpDdeInfo)`.
pub unsafe extern "win64" fn InternalCCGetClassInformationFromKey(lp_dde_info: *mut u8) -> BOOL {
    if check(lp_dde_info, size_of::<DdeClassInfo>(), true).is_err() {
        return FALSE;
    }
    let Some(cur_apt) = current_apartment_id() else {
        return FALSE;
    };
    let req = lp_dde_info.cast::<DdeClassInfo>().read_unaligned();
    if req.dw_registration_key == 0 {
        return FALSE;
    }

    let outcome = {
        let mut table = dde_table();
        match table
            .iter_mut()
            .find(|entry| entry.cookie == req.dw_registration_key)
        {
            Some(entry) => populate_dde_info(entry, req, cur_apt),
            None => DdeLookupOutcome::NotFound,
        }
    };

    finish_dde_outcome(lp_dde_info, outcome)
}

/// Retail `combase.dll` `10.0.26100.863` ord `471`, RVA `0x1cbb00`:
/// `BOOL WINAPI InternalCCSetDdeServerWindow(DWORD dwKey, HWND hwndDdeServer)`.
pub unsafe extern "win64" fn InternalCCSetDdeServerWindow(
    dw_key: u32,
    hwnd_dde_server: HWND,
) -> BOOL {
    let Some(owner) = current_apartment_id() else {
        return FALSE;
    };
    if dw_key == 0 {
        return FALSE;
    }
    let live_window = if hwnd_dde_server.is_null() {
        None
    } else {
        let Some(win) = window::get(hwnd_dde_server as usize) else {
            return FALSE;
        };
        Some((hwnd_dde_server as usize, Arc::downgrade(&win)))
    };

    let mut table = dde_table();
    let Some(entry) = table
        .iter_mut()
        .find(|entry| entry.cookie == dw_key && entry.owner_apartment == Some(owner))
    else {
        return FALSE;
    };
    entry.dde_server = live_window;
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_call_slot, com_release, guid, register_vtable_once,
        ComObj, IID_IUnknown,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::combase::{
        CoGetApartmentID, CoGetProcessIdentifier, CoInitializeEx, CoMarshalInterface,
        CoRegisterClassObject, CoResumeClassObjects, CoRevokeClassObject, CoSuspendClassObjects,
        CoUninitialize, CoUnmarshalInterface,
    };
    use crate::types::{E_NOINTERFACE, E_POINTER};
    use crate::user32::window::{create_virtual_dialog_hwnd, DestroyWindow};
    use crate::user32::{LPARAM, LRESULT, WPARAM};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_STRIDE: usize = 0x4000;

    static TEST_WM_USER_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn test_dde_wndproc(
        _hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_USER {
            TEST_WM_USER_COUNT.fetch_add(1, Ordering::Relaxed);
            return 1;
        }
        0
    }

    struct MockFactory {
        qi_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        ComObj::<MockFactory>::inner(this.cast())
            .qi_calls
            .fetch_add(1, Ordering::Relaxed);
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            com_add_ref::<MockFactory>(this.cast());
            out.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_create_instance(
        _this: *mut c_void,
        _outer: *mut c_void,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_lock_server(_this: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    fn mock_factory_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<MockFactory> as *const () as usize,
                com_release::<MockFactory> as *const () as usize,
                mock_create_instance as *const () as usize,
                mock_lock_server as *const () as usize,
            ]
        })
    }

    unsafe fn make_test_hwnd(tag: &str, wndproc: usize) -> HWND {
        let h = create_virtual_dialog_hwnd(tag, tag, 0, wndproc) as HWND;
        assert!(!h.is_null());
        h
    }

    #[test]
    fn wip_register_get_marshal_unaligned_guard_and_hwnd_lifetime() {
        unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            let hwnd1 = make_test_hwnd("ComWin110Wip1", crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W);
            let hwnd2 = make_test_hwnd("ComWin110Wip2", crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W);

            // Marshal a real COM object to obtain a genuine standard STDOBJREF.
            let obj = ComObj::new(
                mock_factory_vtbl(),
                MockFactory {
                    qi_calls: AtomicU32::new(0),
                },
            );
            let mut stream = null_mut();
            assert_eq!(
                ole32::CreateStreamOnHGlobal(null_mut(), TRUE, &mut stream),
                S_OK
            );
            assert_eq!(
                CoMarshalInterface(stream, &IID_IUnknown, obj.cast(), 3, null_mut(), 0),
                S_OK
            );
            assert_eq!(com_call_slot(stream, 5, 0, 0, 0), S_OK);
            let mut objref = [0u8; 68];
            let mut read_cb = 0u32;
            assert_eq!(
                com_call_slot(
                    stream,
                    3,
                    objref.as_mut_ptr() as u64,
                    objref.len() as u64,
                    std::ptr::addr_of_mut!(read_cb) as u64,
                ),
                S_OK
            );
            assert_eq!(read_cb, 68);
            com_call_release(stream);

            let std_in = objref.as_ptr().add(24).cast::<StdObjRef>().read_unaligned();
            let mut proc_id = Guid::default();
            assert_eq!(CoGetProcessIdentifier(&mut proc_id), S_OK);

            // Build DUALSTRINGARRAY with 6 u16 entries (wSecurityOffset = 4).
            let mut psa_buf = [0u16; 8];
            psa_buf[0] = 6;
            psa_buf[1] = 4;
            psa_buf[2..8].copy_from_slice(&[0x0010, b'n' as u16, b'c' as u16, 0, 0x000a, 0]);

            let oxid_in = OxidInfo {
                dw_tid: crate::teb::thread_id(),
                dw_pid: crate::kernel32::process::GetCurrentProcessId(),
                dw_authn_hint: 2,
                version_major: 5,
                version_minor: 7,
                ipid_rem_unknown: guid("11223344-5566-7788-99aa-bbccddeeff00"),
                dw_flags: 0x0100_0000,
                _pad: 0,
                psa: psa_buf.as_mut_ptr().cast(),
                guid_process_id: proc_id,
            };

            // Unaligned register buffers.
            let mut std_raw = [0xAAu8; size_of::<StdObjRef>() + 2];
            let mut oxid_raw = [0xBBu8; size_of::<OxidInfo>() + 2];
            let mut cookie_raw = [0xCCu8; 10];
            std_raw
                .as_mut_ptr()
                .add(1)
                .cast::<StdObjRef>()
                .write_unaligned(std_in);
            oxid_raw
                .as_mut_ptr()
                .add(1)
                .cast::<OxidInfo>()
                .write_unaligned(oxid_in);
            let cookie_ptr = cookie_raw.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd1,
                    std_raw.as_ptr().add(1),
                    oxid_raw.as_ptr().add(1),
                    TRUE,
                    cookie_ptr,
                ),
                S_OK
            );
            let cookie = cookie_ptr.read_unaligned();
            assert!(cookie >= WIP_COOKIE_BASE);
            assert_eq!((cookie_raw[0], cookie_raw[9]), (0xCC, 0xCC));

            // Mutate caller's psa_buf to prove deep copy.
            psa_buf[2] = 0xDEAD;

            // Wrong HWND must fail E_ACCESSDENIED.
            let mut out_std = StdObjRef::default();
            let mut out_oxid: OxidInfo = std::mem::zeroed();
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd2,
                    cookie,
                    FALSE,
                    std::ptr::addr_of_mut!(out_std).cast(),
                    std::ptr::addr_of_mut!(out_oxid).cast(),
                ),
                E_ACCESSDENIED
            );

            // Peek (fRevoke=0) into unaligned output buffers and unmarshal back.
            let mut out_std_raw = [0xDDu8; size_of::<StdObjRef>() + 2];
            let mut out_oxid_raw = [0xEEu8; size_of::<OxidInfo>() + 2];
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd1,
                    cookie,
                    FALSE,
                    out_std_raw.as_mut_ptr().add(1),
                    out_oxid_raw.as_mut_ptr().add(1),
                ),
                S_OK
            );
            assert_eq!((out_std_raw[0], *out_std_raw.last().unwrap()), (0xDD, 0xDD));
            assert_eq!(
                (out_oxid_raw[0], *out_oxid_raw.last().unwrap()),
                (0xEE, 0xEE)
            );
            let got_std = out_std_raw
                .as_ptr()
                .add(1)
                .cast::<StdObjRef>()
                .read_unaligned();
            let got_oxid = out_oxid_raw
                .as_ptr()
                .add(1)
                .cast::<OxidInfo>()
                .read_unaligned();
            assert_eq!(got_std, std_in);
            assert_eq!(got_oxid.dw_tid, oxid_in.dw_tid);
            assert_eq!(got_oxid.guid_process_id, proc_id);
            assert!(!got_oxid.psa.is_null());
            assert_eq!(got_oxid.psa.cast::<u16>().read_unaligned(), 6);
            assert_eq!(got_oxid.psa.add(2).cast::<u16>().read_unaligned(), 4);
            assert_eq!(got_oxid.psa.add(4).cast::<u16>().read_unaligned(), 0x0010);
            ole32::CoTaskMemFree(got_oxid.psa.cast());

            // Reconstruct OBJREF stream from retrieved STDOBJREF and CoUnmarshalInterface.
            let mut rebuilt = [0u8; 68];
            rebuilt[0..24].copy_from_slice(&objref[0..24]);
            rebuilt
                .as_mut_ptr()
                .add(24)
                .cast::<StdObjRef>()
                .write_unaligned(got_std);
            let mut ustream = null_mut();
            assert_eq!(
                ole32::CreateStreamOnHGlobal(null_mut(), TRUE, &mut ustream),
                S_OK
            );
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(
                    ustream,
                    4,
                    rebuilt.as_ptr() as u64,
                    rebuilt.len() as u64,
                    std::ptr::addr_of_mut!(written) as u64,
                ),
                S_OK
            );
            assert_eq!(written, 68);
            assert_eq!(com_call_slot(ustream, 5, 0, 0, 0), S_OK);
            let mut recovered = null_mut();
            assert_eq!(
                CoUnmarshalInterface(ustream, &IID_IUnknown, &mut recovered),
                S_OK
            );
            assert_eq!(recovered, obj.cast());
            com_call_release(recovered);
            com_call_release(ustream);

            // Revoke (fRevoke=1) succeeds once, then subsequent lookup fails E_INVALIDARG.
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd1,
                    cookie,
                    TRUE,
                    std::ptr::addr_of_mut!(out_std).cast(),
                    std::ptr::addr_of_mut!(out_oxid).cast(),
                ),
                S_OK
            );
            ole32::CoTaskMemFree(out_oxid.psa.cast());
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd1,
                    cookie,
                    FALSE,
                    std::ptr::addr_of_mut!(out_std).cast(),
                    std::ptr::addr_of_mut!(out_oxid).cast(),
                ),
                E_INVALIDARG
            );

            // DestroyWindow invalidates an active WIP registration and rejects new ones.
            psa_buf[2] = 0x0010;
            std::hint::black_box(&psa_buf);
            let mut cookie2 = 0u64;
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd2,
                    std::ptr::addr_of!(std_in).cast(),
                    std::ptr::addr_of!(oxid_in).cast(),
                    FALSE,
                    &mut cookie2,
                ),
                S_OK
            );
            assert_eq!(DestroyWindow(hwnd2), TRUE);
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd2,
                    cookie2,
                    FALSE,
                    std::ptr::addr_of_mut!(out_std).cast(),
                    std::ptr::addr_of_mut!(out_oxid).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd2,
                    std::ptr::addr_of!(std_in).cast(),
                    std::ptr::addr_of!(oxid_in).cast(),
                    FALSE,
                    &mut cookie2,
                ),
                E_INVALIDARG
            );

            // Guard-page checks (0x4000 stride).
            let guard = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!guard.is_null());
            let boundary = guard.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(boundary.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd1,
                    boundary.sub(4),
                    std::ptr::addr_of!(oxid_in).cast(),
                    TRUE,
                    &mut cookie2,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd1,
                    std::ptr::addr_of!(std_in).cast(),
                    std::ptr::addr_of!(oxid_in).cast(),
                    TRUE,
                    boundary.sub(4).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd1,
                    WIP_COOKIE_BASE,
                    FALSE,
                    boundary.sub(4),
                    std::ptr::addr_of_mut!(out_oxid).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(guard.cast(), 0, MEM_RELEASE), TRUE);

            assert_eq!(DestroyWindow(hwnd1), TRUE);
            assert_eq!(ComObj::release(obj), 0);
            CoUninitialize();
        }
    }

    #[test]
    fn dde_class_info_lifecycle_singleuse_suspend_and_server_hwnd() {
        unsafe {
            let clsid_multi = guid("a1b2c3d4-1110-4000-8000-000000000110");
            let clsid_single = guid("a1b2c3d4-1110-4000-8000-000000000111");

            // Uninitialized apartment rejects all three DDE class-cache APIs.
            let mut dde = DdeClassInfo {
                dw_context_mask: 5,
                f_claim_factory: FALSE,
                dw_context: 0,
                dw_flags: 0,
                dw_thread_id: 0,
                dw_registration_key: 1,
                punk: 1usize as *mut c_void,
            };
            assert_eq!(
                InternalCCGetClassInformationForDde(
                    &clsid_multi,
                    std::ptr::addr_of_mut!(dde).cast()
                ),
                FALSE
            );
            assert_eq!(
                InternalCCGetClassInformationFromKey(std::ptr::addr_of_mut!(dde).cast()),
                FALSE
            );
            assert_eq!(InternalCCSetDdeServerWindow(1, null_mut()), FALSE);

            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            let mut apt_id = 0u32;
            assert_eq!(CoGetApartmentID(-1, &mut apt_id), S_OK);

            let fac_multi = ComObj::new(
                mock_factory_vtbl(),
                MockFactory {
                    qi_calls: AtomicU32::new(0),
                },
            );
            let mut cookie_multi = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_multi.to_bytes().as_ptr(),
                    fac_multi.cast(),
                    CLSCTX_LOCAL_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie_multi,
                ),
                S_OK
            );
            assert_ne!(cookie_multi, 0);

            // Query without claiming factory (fClaimFactory = 0).
            dde.dw_context_mask = 5;
            dde.f_claim_factory = 0;
            dde.punk = 0x1234usize as *mut c_void;
            assert_eq!(
                InternalCCGetClassInformationForDde(
                    &clsid_multi,
                    std::ptr::addr_of_mut!(dde).cast()
                ),
                TRUE
            );
            assert_eq!(dde.dw_context, 5);
            assert_eq!(dde.dw_flags, 0);
            assert_eq!(dde.dw_thread_id, apt_id);
            assert_eq!(dde.dw_registration_key, cookie_multi);
            assert!(dde.punk.is_null());

            // Query from key claiming IClassFactory (unaligned buffer).
            let mut dde_raw = [0xAAu8; size_of::<DdeClassInfo>() + 2];
            let mut req = DdeClassInfo {
                dw_context_mask: 5,
                f_claim_factory: 1,
                dw_context: 0,
                dw_flags: 0,
                dw_thread_id: 0,
                dw_registration_key: cookie_multi,
                punk: null_mut(),
            };
            dde_raw
                .as_mut_ptr()
                .add(1)
                .cast::<DdeClassInfo>()
                .write_unaligned(req);
            assert_eq!(
                InternalCCGetClassInformationFromKey(dde_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!((dde_raw[0], *dde_raw.last().unwrap()), (0xAA, 0xAA));
            let got = dde_raw
                .as_ptr()
                .add(1)
                .cast::<DdeClassInfo>()
                .read_unaligned();
            assert_eq!(got.punk, fac_multi.cast());
            assert!(ComObj::inner(fac_multi).qi_calls.load(Ordering::Relaxed) >= 1);
            com_call_release(got.punk);

            // Different STA apartment cannot observe first STA's class registration.
            let clsid_other = clsid_multi;
            let key_other = cookie_multi;
            let other_res = std::thread::spawn(move || {
                assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
                let mut probe = DdeClassInfo {
                    dw_context_mask: 5,
                    f_claim_factory: 0,
                    dw_context: 0,
                    dw_flags: 0,
                    dw_thread_id: 0,
                    dw_registration_key: key_other,
                    punk: 1usize as *mut c_void,
                };
                let by_clsid = InternalCCGetClassInformationForDde(
                    &clsid_other,
                    std::ptr::addr_of_mut!(probe).cast(),
                );
                let punk_after_clsid = probe.punk;
                probe.punk = 1usize as *mut c_void;
                let by_key =
                    InternalCCGetClassInformationFromKey(std::ptr::addr_of_mut!(probe).cast());
                let punk_after_key = probe.punk;
                CoUninitialize();
                (
                    by_clsid,
                    punk_after_clsid.is_null(),
                    by_key,
                    punk_after_key.is_null(),
                )
            })
            .join()
            .unwrap();
            assert_eq!(other_res, (FALSE, true, FALSE, true));

            // CoSuspendClassObjects blocks fClaimFactory=1 while fClaimFactory=0 still succeeds.
            assert_eq!(CoSuspendClassObjects(), S_OK);
            req.f_claim_factory = 1;
            req.punk = 1usize as *mut c_void;
            assert_eq!(
                InternalCCGetClassInformationFromKey(std::ptr::addr_of_mut!(req).cast()),
                FALSE
            );
            assert!(req.punk.is_null());
            req.f_claim_factory = 0;
            assert_eq!(
                InternalCCGetClassInformationFromKey(std::ptr::addr_of_mut!(req).cast()),
                TRUE
            );
            assert_eq!(CoResumeClassObjects(), S_OK);

            // Attach live DDE server HWND; CoRevokeClassObject must deliver WM_USER.
            let wp = crate::user32::register_typed_host_wndproc(test_dde_wndproc);
            let srv_hwnd = make_test_hwnd("ComWin110DdeSrv", wp);
            TEST_WM_USER_COUNT.store(0, Ordering::Relaxed);
            assert_eq!(InternalCCSetDdeServerWindow(cookie_multi, srv_hwnd), TRUE);
            assert_eq!(InternalCCSetDdeServerWindow(0, srv_hwnd), FALSE);
            assert_eq!(
                InternalCCSetDdeServerWindow(cookie_multi, 0xDEAD_BEEFusize as HWND),
                FALSE
            );
            assert_eq!(CoRevokeClassObject(cookie_multi), S_OK);
            assert_eq!(TEST_WM_USER_COUNT.load(Ordering::Relaxed), 1);
            assert_eq!(InternalCCSetDdeServerWindow(cookie_multi, srv_hwnd), FALSE);
            assert_eq!(DestroyWindow(srv_hwnd), TRUE);

            // REGCLS_SINGLEUSE: claimed once, consumed thereafter.
            let fac_single = ComObj::new(
                mock_factory_vtbl(),
                MockFactory {
                    qi_calls: AtomicU32::new(0),
                },
            );
            let mut cookie_single = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_single.to_bytes().as_ptr(),
                    fac_single.cast(),
                    CLSCTX_LOCAL_SERVER,
                    0,
                    &mut cookie_single,
                ),
                S_OK
            );
            let mut single_info = DdeClassInfo {
                dw_context_mask: CLSCTX_LOCAL_SERVER,
                f_claim_factory: 1,
                dw_context: 0,
                dw_flags: 0,
                dw_thread_id: 0,
                dw_registration_key: 0,
                punk: null_mut(),
            };
            assert_eq!(
                InternalCCGetClassInformationForDde(
                    &clsid_single,
                    std::ptr::addr_of_mut!(single_info).cast()
                ),
                TRUE
            );
            assert_eq!(single_info.dw_registration_key, cookie_single);
            assert_eq!(single_info.punk, fac_single.cast());
            com_call_release(single_info.punk);
            single_info.punk = 1usize as *mut c_void;
            assert_eq!(
                InternalCCGetClassInformationFromKey(std::ptr::addr_of_mut!(single_info).cast()),
                FALSE
            );
            assert!(single_info.punk.is_null());
            assert_eq!(CoRevokeClassObject(cookie_single), S_OK);

            // Guard pages (0x4000 stride).
            let guard = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!guard.is_null());
            let boundary = guard.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(boundary.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(
                InternalCCGetClassInformationForDde(
                    boundary.sub(4).cast(),
                    std::ptr::addr_of_mut!(single_info).cast()
                ),
                FALSE
            );
            assert_eq!(
                InternalCCGetClassInformationForDde(&clsid_multi, boundary.sub(8)),
                FALSE
            );
            assert_eq!(InternalCCGetClassInformationFromKey(boundary.sub(8)), FALSE);
            assert_eq!(VirtualFree(guard.cast(), 0, MEM_RELEASE), TRUE);

            assert_eq!(ComObj::release(fac_single), 0);
            assert_eq!(ComObj::release(fac_multi), 0);
            CoUninitialize();
        }
    }
}
