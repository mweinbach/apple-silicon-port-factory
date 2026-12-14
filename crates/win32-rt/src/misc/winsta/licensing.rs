//! Guest-local Terminal Services server licensing context and policy store for `winsta.dll`.
//!
//! Corroborated ABI & contracts:
//! - System Informer `phnt/include/winsta.h`:
//!   - `HSERVERLICENSING`, `LCPOLICYINFOGENERICA`, `LCPOLICYINFOGENERICW`
//!   - `ServerLicensingOpenA` / `ServerLicensingOpenW` / `ServerLicensingClose`
//!   - `ServerLicensingGetAvailablePolicyIds` / `ServerLicensingGetPolicy` / `ServerLicensingSetPolicy`
//!   - `ServerLicensingDeactivateCurrentPolicy`
//!   - `ServerLicensingGetPolicyInformationA` / `ServerLicensingGetPolicyInformationW`
//!   - `ServerLicensingFreePolicyInformation`
//! - Microsoft WMI `Win32_TerminalServiceSetting::LicensingType` mode IDs (`2` = Per Device,
//!   `4` = Per User, `5` = Not Configured).
//!
//! Scope (`partial`):
//! - Maintains an in-process guest-local licensing policy state and handle table only.
//! - Rejects remote server names with `RPC_S_SERVER_UNAVAILABLE` (1722); performs no host RDS
//!   licensing RPC, CAL issuance, or registry mutation.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use crate::user32::guest;

use super::{is_local_server_name, RPC_S_SERVER_UNAVAILABLE};

const LPTR: u32 = 0x0040; // LMEM_FIXED | LMEM_ZEROINIT

/// Documented RDS licensing policy IDs (`Win32_TerminalServiceSetting::LicensingType`).
pub const POLICY_ID_NONE: ULONG = 0;
pub const POLICY_ID_PER_DEVICE: ULONG = 2;
pub const POLICY_ID_PER_USER: ULONG = 4;
pub const POLICY_ID_NOT_CONFIGURED: ULONG = 5;

const AVAILABLE_POLICY_IDS: [ULONG; 3] = [
    POLICY_ID_PER_DEVICE,
    POLICY_ID_PER_USER,
    POLICY_ID_NOT_CONFIGURED,
];

/// `LCPOLICYINFOGENERICA` (`phnt/include/winsta.h`, Win64 24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LCPOLICYINFOGENERICA {
    pub Version: ULONG,
    pub _pad0: [u8; 4],
    pub Name: LPSTR,
    pub Value: LPSTR,
}
const _: () = {
    assert!(std::mem::size_of::<LCPOLICYINFOGENERICA>() == 24);
    assert!(std::mem::offset_of!(LCPOLICYINFOGENERICA, Name) == 8);
    assert!(std::mem::offset_of!(LCPOLICYINFOGENERICA, Value) == 16);
};

/// `LCPOLICYINFOGENERICW` (`phnt/include/winsta.h`, Win64 24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LCPOLICYINFOGENERICW {
    pub Version: ULONG,
    pub _pad0: [u8; 4],
    pub Name: LPWSTR,
    pub Value: LPWSTR,
}
const _: () = {
    assert!(std::mem::size_of::<LCPOLICYINFOGENERICW>() == 24);
    assert!(std::mem::offset_of!(LCPOLICYINFOGENERICW, Name) == 8);
    assert!(std::mem::offset_of!(LCPOLICYINFOGENERICW, Value) == 16);
};

type Policy = (&'static str, &'static str);

struct LicensingState {
    handles: HashSet<usize>,
    active_policy_id: ULONG,
    loaded: HashMap<ULONG, Policy>,
}

static NEXT_LICENSING_HANDLE: AtomicUsize = AtomicUsize::new(0x5753_8001);

fn licensing_state() -> &'static Mutex<LicensingState> {
    static STATE: OnceLock<Mutex<LicensingState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(LicensingState {
            handles: HashSet::new(),
            active_policy_id: POLICY_ID_NOT_CONFIGURED,
            loaded: HashMap::from([(POLICY_ID_NOT_CONFIGURED, policy_metadata(POLICY_ID_NOT_CONFIGURED).unwrap())]),
        })
    })
}

fn policy_metadata(policy_id: ULONG) -> Option<Policy> {
    match policy_id {
        POLICY_ID_PER_DEVICE => Some(("Per Device", "RDS Per Device CAL Policy")),
        POLICY_ID_PER_USER => Some(("Per User", "RDS Per User CAL Policy")),
        POLICY_ID_NOT_CONFIGURED => Some(("Not Configured", "Default Local Workstation Policy")),
        _ => None,
    }
}

impl LicensingState {
    fn load(&mut self, id: ULONG) -> Option<Policy> {
        if let Some(&record) = self.loaded.get(&id) {
            return Some(record);
        }
        let record = policy_metadata(id)?;
        self.loaded.insert(id, record);
        Some(record)
    }
}

// The RPC client exposes status from the service. Our local service keeps
// active records resident and allows other descriptors to be loaded on demand.
pub(super) fn change_policy_residency(handle: HANDLE, id: ULONG, load: bool) -> u32 {
    let mut state = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    if !handle.is_null() && !state.handles.contains(&(handle as usize)) {
        return ERROR_INVALID_HANDLE;
    }
    if load {
        return state.load(id).map_or(ERROR_NOT_FOUND, |_| ERROR_SUCCESS);
    }
    if id != POLICY_ID_NONE && state.active_policy_id == id {
        return 170; // ERROR_BUSY
    }
    state.loaded.remove(&id).map_or(ERROR_NOT_FOUND, |_| ERROR_SUCCESS)
}

fn validate_licensing_handle(h_licensing: HANDLE) -> Result<(), u32> {
    if h_licensing.is_null() {
        return Ok(());
    }
    let st = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.contains(&(h_licensing as usize)) {
        Ok(())
    } else {
        Err(ERROR_INVALID_HANDLE)
    }
}

fn open_local_licensing_handle() -> HANDLE {
    let id = NEXT_LICENSING_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    st.handles.insert(id);
    set_last_error(ERROR_SUCCESS);
    id as HANDLE
}

unsafe fn local_alloc_ansi(s: &str) -> Option<LPSTR> {
    let bytes = s.as_bytes();
    let ptr = LocalAlloc(LPTR, bytes.len() + 1) as LPSTR;
    if ptr.is_null() {
        return None;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    }
    *ptr.add(bytes.len()) = 0;
    Some(ptr)
}

unsafe fn local_alloc_wide(s: &str) -> Option<LPWSTR> {
    let wide = to_wide_z(s);
    let ptr = LocalAlloc(LPTR, wide.len() * 2) as LPWSTR;
    if ptr.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, wide.len() * 2);
    Some(ptr)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/winsta.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ServerLicensingOpenA(p_server_name: LPCSTR) -> HANDLE {
    if p_server_name.is_null() {
        return open_local_licensing_handle();
    }
    let Some(name) = guest::text(p_server_name, true, 260) else {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    };
    if !is_local_server_name(&name) {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    }
    open_local_licensing_handle()
}

pub unsafe extern "win64" fn ServerLicensingOpenW(p_server_name: LPCWSTR) -> HANDLE {
    if p_server_name.is_null() {
        return open_local_licensing_handle();
    }
    // Reject non-pointer reserved values (e.g. small integer sentinels) and remote host names
    // with RPC_S_SERVER_UNAVAILABLE per phnt/include/winsta.h.
    let Some(name) = guest::text(p_server_name.cast::<u8>(), false, 260) else {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    };
    if !is_local_server_name(&name) {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    }
    open_local_licensing_handle()
}

pub unsafe extern "win64" fn ServerLicensingClose(h_licensing: HANDLE) {
    if h_licensing.is_null() {
        set_last_error(ERROR_SUCCESS);
        return;
    }
    let mut st = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.remove(&(h_licensing as usize)) {
        set_last_error(ERROR_SUCCESS);
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
    }
}

pub unsafe extern "win64" fn ServerLicensingGetAvailablePolicyIds(
    h_licensing: HANDLE,
    pp_policy_ids: *mut *mut ULONG,
    p_policy_count: *mut ULONG,
) -> BOOL {
    if pp_policy_ids.is_null()
        || p_policy_count.is_null()
        || !guest::valid(pp_policy_ids as usize, std::mem::size_of::<*mut ULONG>(), true)
        || !guest::valid(p_policy_count as usize, std::mem::size_of::<ULONG>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pp_policy_ids, std::ptr::null_mut());
    std::ptr::write_unaligned(p_policy_count, 0);

    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return FALSE;
    }

    let bytes = std::mem::size_of_val(&AVAILABLE_POLICY_IDS);
    let buf = LocalAlloc(LPTR, bytes) as *mut ULONG;
    if buf.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    for (i, &id) in AVAILABLE_POLICY_IDS.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), id);
    }
    std::ptr::write_unaligned(pp_policy_ids, buf);
    std::ptr::write_unaligned(p_policy_count, AVAILABLE_POLICY_IDS.len() as ULONG);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ServerLicensingGetPolicy(
    h_licensing: HANDLE,
    p_policy_id: *mut ULONG,
) -> BOOL {
    if p_policy_id.is_null() || !guest::valid(p_policy_id as usize, std::mem::size_of::<ULONG>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return FALSE;
    }
    let active = licensing_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active_policy_id;
    std::ptr::write_unaligned(p_policy_id, active);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ServerLicensingSetPolicy(
    h_licensing: HANDLE,
    policy_id: ULONG,
    p_policy_value: *mut ULONG,
) -> ULONG {
    if p_policy_value.is_null()
        || !guest::valid(p_policy_value as usize, std::mem::size_of::<ULONG>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return e;
    }
    let mut st = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.load(policy_id).is_none() {
        std::ptr::write_unaligned(p_policy_value, ERROR_INVALID_PARAMETER);
        set_last_error(ERROR_SUCCESS);
        return ERROR_SUCCESS;
    }
    st.active_policy_id = policy_id;
    drop(st);
    std::ptr::write_unaligned(p_policy_value, ERROR_SUCCESS);
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ServerLicensingDeactivateCurrentPolicy(h_licensing: HANDLE) -> BOOL {
    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return FALSE;
    }
    let mut st = licensing_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.active_policy_id == POLICY_ID_NONE {
        set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    }
    st.active_policy_id = POLICY_ID_NONE;
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ServerLicensingGetPolicyInformationA(
    h_licensing: HANDLE,
    policy_id: ULONG,
    p_version: *mut ULONG,
    pp_info: *mut *mut LCPOLICYINFOGENERICA,
) -> BOOL {
    if p_version.is_null()
        || pp_info.is_null()
        || !guest::valid(p_version as usize, std::mem::size_of::<ULONG>(), true)
        || !guest::valid(pp_info as usize, std::mem::size_of::<*mut LCPOLICYINFOGENERICA>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pp_info, std::ptr::null_mut());

    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return FALSE;
    }
    let Some((name, desc)) = licensing_state().lock().unwrap().load(policy_id) else {
        set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    };

    let req_ver = std::ptr::read_unaligned(p_version);
    let _clamped = req_ver.min(1);
    std::ptr::write_unaligned(p_version, 1);

    let outer = LocalAlloc(LPTR, std::mem::size_of::<LCPOLICYINFOGENERICA>())
        as *mut LCPOLICYINFOGENERICA;
    if outer.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    let Some(name_ptr) = local_alloc_ansi(name) else {
        LocalFree(outer as HANDLE);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    };
    let Some(val_ptr) = local_alloc_ansi(desc) else {
        LocalFree(name_ptr as HANDLE);
        LocalFree(outer as HANDLE);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    };

    std::ptr::write_unaligned(
        outer,
        LCPOLICYINFOGENERICA {
            Version: 1,
            _pad0: [0; 4],
            Name: name_ptr,
            Value: val_ptr,
        },
    );
    std::ptr::write_unaligned(pp_info, outer);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ServerLicensingGetPolicyInformationW(
    h_licensing: HANDLE,
    policy_id: ULONG,
    p_version: *mut ULONG,
    pp_info: *mut *mut LCPOLICYINFOGENERICW,
) -> BOOL {
    if p_version.is_null()
        || pp_info.is_null()
        || !guest::valid(p_version as usize, std::mem::size_of::<ULONG>(), true)
        || !guest::valid(pp_info as usize, std::mem::size_of::<*mut LCPOLICYINFOGENERICW>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pp_info, std::ptr::null_mut());

    if let Err(e) = validate_licensing_handle(h_licensing) {
        set_last_error(e);
        return FALSE;
    }
    let Some((name, desc)) = licensing_state().lock().unwrap().load(policy_id) else {
        set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    };

    let req_ver = std::ptr::read_unaligned(p_version);
    let _clamped = req_ver.min(1);
    std::ptr::write_unaligned(p_version, 1);

    let outer = LocalAlloc(LPTR, std::mem::size_of::<LCPOLICYINFOGENERICW>())
        as *mut LCPOLICYINFOGENERICW;
    if outer.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    let Some(name_ptr) = local_alloc_wide(name) else {
        LocalFree(outer as HANDLE);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    };
    let Some(val_ptr) = local_alloc_wide(desc) else {
        LocalFree(name_ptr as HANDLE);
        LocalFree(outer as HANDLE);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    };

    std::ptr::write_unaligned(
        outer,
        LCPOLICYINFOGENERICW {
            Version: 1,
            _pad0: [0; 4],
            Name: name_ptr,
            Value: val_ptr,
        },
    );
    std::ptr::write_unaligned(pp_info, outer);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ServerLicensingFreePolicyInformation(
    pp_info: *mut *mut LCPOLICYINFOGENERICW,
) {
    if pp_info.is_null()
        || !guest::valid(pp_info as usize, std::mem::size_of::<*mut LCPOLICYINFOGENERICW>(), false)
    {
        return;
    }
    let inner = std::ptr::read_unaligned(pp_info);
    if inner.is_null()
        || !guest::valid(inner as usize, std::mem::size_of::<LCPOLICYINFOGENERICW>(), false)
    {
        return;
    }
    // Both LCPOLICYINFOGENERICW and LCPOLICYINFOGENERICA share identical 24-byte layout
    // (Version u32, 4-byte pad, ptr1, ptr2). Per phnt/include/winsta.h, only version 1 records
    // are freed, and the caller's pointer slot (*pp_info) is intentionally NOT cleared.
    let rec = std::ptr::read_unaligned(inner);
    if rec.Version != 1 {
        return;
    }
    if !rec.Name.is_null() {
        LocalFree(rec.Name as *mut c_void);
    }
    if !rec.Value.is_null() {
        LocalFree(rec.Value as *mut c_void);
    }
    LocalFree(inner as *mut c_void);
}
