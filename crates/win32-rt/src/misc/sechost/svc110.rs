//! Retail-verified guest-local SCM/PnP `sechost.dll` exports replacing Wine 12
//! stub declarations in `db/wine12_exports.tsv`:
//! - `I_ScBroadcastServiceControlMessage` (ord `#1129`, RVA `0x4a890`)
//! - `I_ScQueryServiceConfig` (ord `#1132`, RVA `0x1e740`)
//! - `I_ScRegisterPreshutdownRestart` (ord `#1134`, RVA `0x4a960`)
//! - `I_ScReparseServiceDatabase` (ord `#1135`, RVA `0x4aa10`)
//! - `I_ScSendPnPMessage` (ord `#1138`, RVA `0xd090`)
//! - `I_ScSendTSMessage` (ord `#1139`, RVA `0x4a890`, retail COMDAT alias)
//! - `I_ScValidatePnPService` (ord `#1141`, RVA `0xe960`)
//!
//! # Static verification summary
//! Verified via read-only `xcrun llvm-objdump` / PE NDR inspection against:
//! - Microsoft x64 `sechost.dll` 10.0.26100
//!   (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//!   PDB `sechost.pdb` `FC10CFF8C964AA203297E678FB42F3D21`, ImageBase `0x180000000`)
//! - Microsoft x64 `services.exe` 10.0.26100.712
//!   (`sha256: 38492e51cfb7ba698aec1b0eec0f784d8b4c781293f9033ccb26ba4fc378502b`,
//!   PDB `services.pdb` `E6FDA64A44207604B873DADD778CA6371`, ImageBase `0x140000000`)
//!
//! Verified RPC opnums and contracts:
//! - `I_ScQueryServiceConfig` (opnum 55, `services.exe!RI_ScQueryServiceConfig`
//!   `0xe000`, `ScGetRawServiceConfig` `0x78f88`, `ScGetServiceNotificationName`
//!   `0xe14c`):
//!   - Level 1: requires a service handle with `SERVICE_QUERY_CONFIG` (`0x1`);
//!     returns a single `LocalAlloc(LPTR)` block holding three packed `LPWSTR`
//!     fields (`+0x00 lpDisplayName`, `+0x08 lpDescription`, `+0x10 lpImagePath`)
//!     sourced from live guest SCM config.
//!   - Level 2: requires an SCManager handle with `SC_MANAGER_ENUMERATE_SERVICE`
//!     (`0x4`); returns a `LocalAlloc(LPTR, 8)` 64-bit `WNF_STATE_NAME` for guest
//!     database change notifications.
//!   - Level 3: requires a service handle with `SERVICE_QUERY_STATUS` (`0x4`);
//!     returns a `LocalAlloc(LPTR, 8)` per-service status-change `WNF_STATE_NAME`.
//!   - Level 4: requires a service handle with `SERVICE_QUERY_CONFIG` (`0x1`);
//!     returns a `LocalAlloc(LPTR, 8)` per-service property-change `WNF_STATE_NAME`.
//!   - All other levels return `ERROR_INVALID_LEVEL` (`124`).
//! - `I_ScValidatePnPService` (opnum 53, `services.exe!RI_ScValidatePnPService`
//!   `0x8530`, `ScValidatePnPService` `0x7c34`, `ScIsValidServiceName` `0x7d20`):
//!   - Validates service name (`1..=256` WCHARs, no `'/'` or `'\\'`, else
//!     `ERROR_INVALID_NAME`), honors `bImpersonate` via `rpcrt4::RpcImpersonateClient`
//!     / `RpcRevertToSelf`, verifies the guest service exists and is active
//!     (`ERROR_SERVICE_NOT_ACTIVE` when stopped), checks the service's guest ACL
//!     and effective caller token, and writes an opaque 64-bit PnP service context
//!     token to `*phService`.
//! - `I_ScSendPnPMessage` (opnum 52, `services.exe!RI_ScSendPnPMessage` `0x327d0`,
//!   `ScSendPnPMessage` `0x55b34`):
//!   - Accepts `dwControl` in `{11=DEVICEEVENT, 12=HARDWAREPROFILECHANGE,
//!     13=POWEREVENT}`, computes retail payload length (`*(u32*)lpEventData` for
//!     `11`, `0` for `12`, `*(u32*)(lpEventData+16) + 20` for `13` when
//!     `(dwEventType & 0x8000) != 0 && lpEventData != NULL`, max `0x100000`),
//!     resolves `serviceContext` (`ERROR_INVALID_DATA` if unknown), checks live
//!     service state/ACL/accepted controls, invokes the live guest `HandlerEx`
//!     callback with no locks held, and writes the handler return code to
//!     `*lpdwResult`.
//! - `I_ScBroadcastServiceControlMessage` / `I_ScSendTSMessage` (opnum 43,
//!   COMDAT-folded at `sechost.dll` RVA `0x4a890`, `services.exe!RI_ScBroadcastServiceControlMessage`
//!   `0x424d0`, `ScBroadcastServiceControlMessage` `0x161f0`):
//!   - Accepts `dwControl` in `{0x0E=SESSIONCHANGE, 0x0F=PRESHUTDOWN, 0x21}`,
//!     enforces retail payload requirements (`cb > 0 && lp != NULL` for `0x0E`,
//!     `cb >= 16 && lp != NULL` for `0x21`, max `0x100000`), checks caller token
//!     and target service ACLs, and broadcasts to matching live guest services
//!     (and registered preshutdown-restart services for `0x0F`).
//! - `I_ScRegisterPreshutdownRestart` (opnum 57, `services.exe!RI_ScRegisterPreshutdownRestart`
//!   `0x7a300`, `ScRegisterPreshutdownRestart` `0x44abc`):
//!   - Requires `dwFlags == 0`, valid Win32 service name, live `SERVICE_RUNNING`
//!     service with `SERVICE_ACCEPT_PRESHUTDOWN` (`0x100`), caller/service ACL,
//!     and not in active preshutdown (`ERROR_SHUTDOWN_IN_PROGRESS`); registers the
//!     service for preshutdown broadcast delivery.
//! - `I_ScReparseServiceDatabase` (opnum 58, `services.exe!RI_ScReparseServiceDatabase`
//!   `0x7d550`, `ScGetReparseInfo` `0x7c9d0`, `ScPerformReparse` `0x7cb08`):
//!   - Requires `dwFlags < 2`, reads `REG_MULTI_SZ` value `"TransactedServices"`
//!     (`0`) or `"TransactedServices01"` (`1`) under
//!     `HKLM\SYSTEM\CurrentControlSet\Services`, and synchronizes listed guest
//!     services against their guest registry subkeys (creating, updating, or
//!     deleting stopped services; returning `ERROR_SUCCESS_REBOOT_REQUIRED` for
//!     active services).
//!
//! # Scope and limits
//! - Strictly guest-local: touches only the in-memory guest SCM, guest registry,
//!   and guest tokens/ACLs; never contacts host SCM, host registry, or network.
//! - `I_ScPnPGetServiceName` (requires private `advapi32::ServiceStatusHandleObj`),
//!   `I_RegisterSvchostNotificationCallback` (requires `advapi32::StartServiceCtrlDispatcherW`
//!   hook to avoid an inert setter), and `I_ScIsSecurityProcess` (inert 1-byte
//!   write-only flag for `services.exe` ALPC open) are omitted without shared
//!   `advapi32.rs` edits.
//! - Configuration level 1 only. No WNF publisher is available for levels 2-4.
//! - PnP contexts identify one incarnation of a guest service. Broadcasts
//!   and PnP dispatch recheck the live handler and DACL before each call.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{
    service_event_handler, service_sequence, AccessCheck, ChangeServiceConfig2W,
    ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    DuplicateToken, EnumServicesStatusExW, GetTokenInformation, OpenProcessToken, OpenSCManagerW,
    OpenServiceW, OpenThreadToken, QueryServiceConfig2W, QueryServiceConfigW,
    QueryServiceObjectSecurity, QueryServiceStatusEx, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    WaitServiceState, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
};
use crate::kernel32::memory::{self, LocalAlloc, LocalFree};
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::misc::rpcrt4::{RpcImpersonateClient, RpcRevertToSelf};
use crate::teb;
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_HANDLE,
    ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOACCESS,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::types::{BOOL, FALSE, HANDLE, LPCWSTR, TRUE};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_INVALID_SERVICE_CONTROL: u32 = 1052;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_SHUTDOWN_IN_PROGRESS: u32 = 1115;
const ERROR_CANT_OPEN_ANONYMOUS: u32 = 1347;
const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

const SC_MANAGER_CONNECT: u32 = 0x0001;
const SC_MANAGER_ALL_ACCESS: u32 = 0x000F_003F;

const SERVICE_QUERY_CONFIG: u32 = 0x0001;
const SERVICE_QUERY_STATUS: u32 = 0x0004;
const SERVICE_INTERROGATE: u32 = 0x0080;
const SERVICE_USER_DEFINED_CONTROL: u32 = 0x0100;
const READ_CONTROL: u32 = 0x0002_0000;
const SERVICE_ALL_ACCESS: u32 = 0x000F_01FF;

const SERVICE_WIN32: u32 = 0x0000_0030;
const SERVICE_ACTIVE: u32 = 0x0000_0001;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_NO_CHANGE: u32 = u32::MAX;
const SERVICE_CONFIG_DESCRIPTION: u32 = 1;

const SERVICE_CONTROL_DEVICEEVENT: u32 = 11;
const SERVICE_CONTROL_HARDWAREPROFILECHANGE: u32 = 12;
const SERVICE_CONTROL_POWEREVENT: u32 = 13;
const SERVICE_CONTROL_SESSIONCHANGE: u32 = 14;
const SERVICE_CONTROL_PRESHUTDOWN: u32 = 15;
const SERVICE_CONTROL_USERMODEREBOOT_LOGON: u32 = 0x21;

const SERVICE_ACCEPT_HARDWAREPROFILECHANGE: u32 = 0x0000_0020;
const SERVICE_ACCEPT_POWEREVENT: u32 = 0x0000_0040;
const SERVICE_ACCEPT_SESSIONCHANGE: u32 = 0x0000_0080;
const SERVICE_ACCEPT_PRESHUTDOWN: u32 = 0x0000_0100;
const SERVICE_ACCEPT_USER_LOGOFF: u32 = 0x0000_1000;

const LPTR: u32 = 0x0040;
const MAX_SERVICE_NAME_UNITS: usize = 257;
const MAX_EVENT_DATA: u32 = 0x0010_0000;
const MAX_TABLE_ENTRIES: usize = 4096;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_IMPERSONATION_LEVEL_CLASS: u32 = 9;
const SECURITY_IMPERSONATION: u32 = 2;

const OWNER_GROUP_DACL_INFO: u32 = 0x0000_0007;
const SERVICE_GENERIC_MAPPING: [u32; 4] = [
    0x0002_008D, // GENERIC_READ
    0x0002_0002, // GENERIC_WRITE
    0x0002_0170, // GENERIC_EXECUTE
    0x000F_01FF, // GENERIC_ALL
];

const PNP_CTX_TAG: u64 = 0x504E_5053_0000_0000;

#[derive(Default)]
struct PnpContextTable {
    next: u64,
    by_token: BTreeMap<u64, (String, u32)>,
    by_name: BTreeMap<String, u64>,
}

static PNP_CONTEXTS: LazyLock<Mutex<PnpContextTable>> = LazyLock::new(Mutex::default);
static PRESHUTDOWN_RESTART_SERVICES: LazyLock<Mutex<BTreeSet<String>>> =
    LazyLock::new(Mutex::default);
static PRESHUTDOWN_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct ScmGuard(HANDLE);
impl Drop for ScmGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RegKeyGuard(HANDLE);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct RpcRevertGuard(bool);
impl Drop for RpcRevertGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                let _ = RpcRevertToSelf();
            }
        }
    }
}

struct PreshutdownPhaseGuard(bool);
impl Drop for PreshutdownPhaseGuard {
    fn drop(&mut self) {
        if self.0 {
            PRESHUTDOWN_IN_PROGRESS.store(false, Ordering::Release);
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn read_guest_u32(src: *const u32) -> Result<u32, u32> {
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut buf = [0u8; 4];
    memory::read_guest_io_bytes(src.cast(), &mut buf).map_err(|_| ERROR_NOACCESS)?;
    Ok(u32::from_le_bytes(buf))
}

unsafe fn write_guest_u32(dst: *mut u32, val: u32) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    memory::write_guest_io_bytes(dst.cast(), &val.to_le_bytes()).map_err(|_| ERROR_NOACCESS)
}

unsafe fn write_guest_u64(dst: *mut u64, val: u64) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    memory::write_guest_io_bytes(dst.cast(), &val.to_le_bytes()).map_err(|_| ERROR_NOACCESS)
}

unsafe fn write_guest_usize(dst: *mut usize, val: usize) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    memory::write_guest_io_bytes(dst.cast(), &val.to_le_bytes()).map_err(|_| ERROR_NOACCESS)
}

unsafe fn read_guest_bytes(src: *const u8, len: usize) -> Result<Vec<u8>, u32> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut buf = vec![0u8; len];
    memory::read_guest_io_bytes(src, &mut buf).map_err(|_| ERROR_NOACCESS)?;
    Ok(buf)
}

unsafe fn read_wide_string_from_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    while i < 8192 {
        let u = ptr.add(i).read_unaligned();
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    String::from_utf16_lossy(&units)
}

/// Retail `services.exe!ScIsValidServiceName` (`0x140007d20`):
/// non-empty, `<= 256` UTF-16 units, containing neither `'/'` nor `'\\'`.
unsafe fn read_valid_service_name(ptr: LPCWSTR) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = match memory::read_terminated_bytes::<2>(ptr as usize, MAX_SERVICE_NAME_UNITS) {
        Ok(b) => b,
        Err(ERROR_INSUFFICIENT_BUFFER) => return Err(ERROR_INVALID_NAME),
        Err(code) => return Err(code),
    };
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if units.is_empty()
        || units.len() > 256
        || units.iter().any(|&c| c == b'/' as u16 || c == b'\\' as u16)
    {
        return Err(ERROR_INVALID_NAME);
    }
    Ok(String::from_utf16_lossy(&units))
}

/// Opens the caller's effective impersonation token. Rejects anonymous tokens
/// and impersonation levels below `SecurityImpersonation` (`2`), matching
/// `services.exe!ScStatusAccessCheck` (`0x14000f10c`).
unsafe fn open_effective_impersonation_token() -> Result<HandleGuard, u32> {
    let mut thread_tok: HANDLE = null_mut();
    if OpenThreadToken(
        GetCurrentThread(),
        TOKEN_QUERY | TOKEN_DUPLICATE,
        TRUE,
        &mut thread_tok,
    ) != FALSE
    {
        let guard = HandleGuard(thread_tok);
        let mut imp_level = 0u32;
        let mut ret_len = 0u32;
        if GetTokenInformation(
            guard.0,
            TOKEN_IMPERSONATION_LEVEL_CLASS,
            (&mut imp_level as *mut u32).cast(),
            4,
            &mut ret_len,
        ) == FALSE
            || imp_level < SECURITY_IMPERSONATION
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        return Ok(guard);
    }
    let last = teb::last_error();
    if last == ERROR_CANT_OPEN_ANONYMOUS || last != ERROR_NO_TOKEN {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut proc_tok: HANDLE = null_mut();
    if OpenProcessToken(
        GetCurrentProcess(),
        TOKEN_QUERY | TOKEN_DUPLICATE,
        &mut proc_tok,
    ) == FALSE
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let proc_guard = HandleGuard(proc_tok);
    let mut imp_tok: HANDLE = null_mut();
    if DuplicateToken(proc_guard.0, SECURITY_IMPERSONATION, &mut imp_tok) == FALSE
        || imp_tok.is_null()
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(HandleGuard(imp_tok))
}

/// Evaluates effective caller token and live service DACL via
/// `QueryServiceObjectSecurity` + `AccessCheck`.
unsafe fn check_service_acl(h_service: HANDLE, desired_access: u32) -> Result<(), u32> {
    let imp_tok = open_effective_impersonation_token()?;
    let mut needed = 0u32;
    let probe =
        QueryServiceObjectSecurity(h_service, OWNER_GROUP_DACL_INFO, null_mut(), 0, &mut needed);
    if probe == FALSE {
        let code = teb::last_error();
        if code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
            return Err(if code == 0 { ERROR_ACCESS_DENIED } else { code });
        }
    }
    if needed < 20 || needed > 65536 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut sd = vec![0u8; needed as usize];
    if QueryServiceObjectSecurity(
        h_service,
        OWNER_GROUP_DACL_INFO,
        sd.as_mut_ptr(),
        needed,
        &mut needed,
    ) == FALSE
    {
        return Err(teb::last_error());
    }
    let mut priv_buf = [0u8; 64];
    let mut priv_len = priv_buf.len() as u32;
    let mut granted = 0u32;
    let mut status: BOOL = FALSE;
    if AccessCheck(
        sd.as_ptr(),
        imp_tok.0,
        desired_access,
        SERVICE_GENERIC_MAPPING.as_ptr().cast(),
        priv_buf.as_mut_ptr(),
        &mut priv_len,
        &mut granted,
        &mut status,
    ) == FALSE
        || status == FALSE
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(())
}

unsafe fn query_service_config_w_local(h_service: HANDLE) -> Result<(String, String), u32> {
    let mut needed = 0u32;
    if QueryServiceConfigW(h_service, null_mut(), 0, &mut needed) == FALSE {
        let code = teb::last_error();
        if code != ERROR_INSUFFICIENT_BUFFER || needed < 64 {
            return Err(code);
        }
    }
    let mut buf = vec![0u8; needed as usize];
    if QueryServiceConfigW(h_service, buf.as_mut_ptr(), needed, &mut needed) == FALSE {
        return Err(teb::last_error());
    }
    let bin_ptr = usize::from_le_bytes(buf[16..24].try_into().unwrap()) as *const u16;
    let disp_ptr = usize::from_le_bytes(buf[56..64].try_into().unwrap()) as *const u16;
    Ok((
        read_wide_string_from_ptr(disp_ptr),
        read_wide_string_from_ptr(bin_ptr),
    ))
}

unsafe fn query_service_description_w_local(h_service: HANDLE) -> Result<String, u32> {
    let mut needed = 0u32;
    if QueryServiceConfig2W(
        h_service,
        SERVICE_CONFIG_DESCRIPTION,
        null_mut(),
        0,
        &mut needed,
    ) == FALSE
    {
        let code = teb::last_error();
        if code != ERROR_INSUFFICIENT_BUFFER || needed < 8 {
            return Err(code);
        }
    }
    let mut buf = vec![0u8; needed as usize];
    if QueryServiceConfig2W(
        h_service,
        SERVICE_CONFIG_DESCRIPTION,
        buf.as_mut_ptr(),
        needed,
        &mut needed,
    ) == FALSE
    {
        return Err(teb::last_error());
    }
    let desc_ptr = usize::from_le_bytes(buf[0..8].try_into().unwrap()) as *const u16;
    Ok(read_wide_string_from_ptr(desc_ptr))
}

unsafe fn query_service_status_process_local(
    h_service: HANDLE,
) -> Result<SERVICE_STATUS_PROCESS, u32> {
    let mut ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    if QueryServiceStatusEx(
        h_service,
        0,
        (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast(),
        std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
        &mut needed,
    ) == FALSE
    {
        return Err(teb::last_error());
    }
    Ok(ssp)
}

/// `sechost.dll!I_ScQueryServiceConfig` (ord `#1132`, RVA `0x1e740`;
/// `services.exe!RI_ScQueryServiceConfig`, opnum 55, RVA `0xe000`).
pub unsafe extern "win64" fn I_ScQueryServiceConfig(
    h_service: HANDLE,
    dw_info_level: u32,
    pp_config_buffer: *mut *mut c_void,
) -> u32 {
    if pp_config_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(pp_config_buffer as usize, 8, true) {
        return ERROR_NOACCESS;
    }

    match dw_info_level {
        1 => {
            // Retail ScGetRawServiceConfig (0x140078f88): requires a service
            // handle with SERVICE_QUERY_CONFIG and packs LPWSTR[3]
            // (DisplayName, Description, ImagePath) + strings into one
            // LocalAlloc(LPTR) block.
            let (display, image) = match query_service_config_w_local(h_service) {
                Ok(pair) => pair,
                Err(code) => return code,
            };
            let description = match query_service_description_w_local(h_service) {
                Ok(desc) => desc,
                Err(code) => return code,
            };

            let disp_units = (!display.is_empty()).then(|| wide_z(&display));
            let desc_units = (!description.is_empty()).then(|| wide_z(&description));
            let img_units = (!image.is_empty()).then(|| wide_z(&image));

            let mut total = 24usize;
            for opt in [&disp_units, &desc_units, &img_units] {
                if let Some(u) = opt {
                    let Some(bytes) = u.len().checked_mul(2) else {
                        return ERROR_NOT_ENOUGH_MEMORY;
                    };
                    let Some(next) = total.checked_add(bytes) else {
                        return ERROR_NOT_ENOUGH_MEMORY;
                    };
                    total = next;
                }
            }

            let raw = LocalAlloc(LPTR, total) as *mut u8;
            if raw.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            let mut cursor = 24usize;
            for (slot, opt) in [
                (0usize, &disp_units),
                (8usize, &desc_units),
                (16usize, &img_units),
            ] {
                if let Some(u) = opt {
                    let dst = raw.add(cursor);
                    raw.add(slot).cast::<usize>().write_unaligned(dst as usize);
                    for (i, &unit) in u.iter().enumerate() {
                        dst.add(i * 2).cast::<u16>().write_unaligned(unit);
                    }
                    cursor += u.len() * 2;
                }
            }
            if let Err(code) = write_guest_usize(pp_config_buffer.cast(), raw as usize) {
                let _ = LocalFree(raw.cast());
                return code;
            }
            ERROR_SUCCESS
        }
        2 => {
            // Retail ScGetServiceSetChangeNotificationName (0x140048b34):
            // requires an SCManager handle with SC_MANAGER_ENUMERATE_SERVICE.
            let mut needed = 0u32;
            let mut returned = 0u32;
            if EnumServicesStatusExW(
                h_service,
                0,
                SERVICE_WIN32,
                3,
                null_mut(),
                0,
                &mut needed,
                &mut returned,
                null_mut(),
                null(),
            ) == FALSE
            {
                let code = teb::last_error();
                if code != ERROR_MORE_DATA && code != ERROR_INSUFFICIENT_BUFFER {
                    return code;
                }
            }
            ERROR_NOT_SUPPORTED
        }
        3 => {
            if WaitServiceState(h_service, 0x7f, 0, null_mut()) == 0 {
                return teb::last_error();
            }
            ERROR_NOT_SUPPORTED
        }
        4 => {
            query_service_config_w_local(h_service).map_or_else(|err| err, |_| ERROR_NOT_SUPPORTED)
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

/// `sechost.dll!I_ScValidatePnPService` (ord `#1141`, RVA `0xe960`;
/// `services.exe!RI_ScValidatePnPService`, opnum 53, RVA `0x8530`).
pub unsafe extern "win64" fn I_ScValidatePnPService(
    _psz_machine_name: LPCWSTR,
    psz_service_name: LPCWSTR,
    b_impersonate: BOOL,
    ph_service: *mut u64,
) -> u32 {
    if !_psz_machine_name.is_null() {
        return ERROR_NOT_SUPPORTED;
    }
    if ph_service.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(ph_service as usize, 8, true) {
        return ERROR_NOACCESS;
    }
    let service_name = match read_valid_service_name(psz_service_name) {
        Ok(name) => name,
        Err(code) => return code,
    };

    let mut revert = RpcRevertGuard(false);
    if b_impersonate != FALSE {
        if crate::misc::rpcrt4::I_RpcGetCurrentCallHandle() == 0 {
            return 1725; // RPC_S_NO_CALL_ACTIVE, before resolving the implicit binding.
        }
        let rc = RpcImpersonateClient(0) as u32;
        if rc != ERROR_SUCCESS {
            return rc;
        }
        revert.0 = true;
    }

    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return teb::last_error();
    }
    let _scm = ScmGuard(scm);

    let name_w = wide_z(&service_name);
    let svc = OpenServiceW(
        scm,
        name_w.as_ptr(),
        SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG | READ_CONTROL,
    );
    if svc.is_null() {
        return teb::last_error();
    }
    let _svc = ScmGuard(svc);

    let status = match query_service_status_process_local(svc) {
        Ok(st) => st,
        Err(code) => return code,
    };
    if status.dwCurrentState == SERVICE_STOPPED {
        return ERROR_SERVICE_NOT_ACTIVE;
    }
    if let Err(code) = check_service_acl(svc, SERVICE_QUERY_STATUS | SERVICE_INTERROGATE) {
        return code;
    }

    let Some(sequence) = service_sequence(svc) else {
        return ERROR_INVALID_DATA;
    };
    let canonical = service_name.to_ascii_lowercase();
    let token = {
        let mut table = PNP_CONTEXTS.lock().unwrap();
        if let Some(&old) = table.by_name.get(&canonical) {
            if !table
                .by_token
                .get(&old)
                .is_some_and(|(_, seq)| *seq == sequence)
            {
                table.by_name.remove(&canonical);
                table.by_token.remove(&old);
            }
        }
        if let Some(&existing) = table.by_name.get(&canonical) {
            existing
        } else {
            if table.by_token.len() >= MAX_TABLE_ENTRIES {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            let Some(id) = table.next.checked_add(1) else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            table.next = id;
            let tok = PNP_CTX_TAG | id;
            table.by_token.insert(tok, (canonical.clone(), sequence));
            table.by_name.insert(canonical, tok);
            tok
        }
    };

    if let Err(code) = write_guest_u64(ph_service, token) {
        return code;
    }
    ERROR_SUCCESS
}

/// `sechost.dll!I_ScSendPnPMessage` (ord `#1138`, RVA `0xd090`;
/// `services.exe!RI_ScSendPnPMessage`, opnum 52, RVA `0x327d0`).
pub unsafe extern "win64" fn I_ScSendPnPMessage(
    _h_service_status: HANDLE,
    service_context: u64,
    dw_control: u32,
    dw_event_type: u32,
    lp_event_data: *const u8,
    lpdw_result: *mut u32,
) -> u32 {
    if !_h_service_status.is_null() {
        return ERROR_NOT_SUPPORTED;
    }
    if service_context == 0 || dw_control == 0 || lpdw_result.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(lpdw_result as usize, 4, true) {
        return ERROR_NOACCESS;
    }

    // Retail sechost!0x18000d0e5 + services!0x140055c30 payload validation.
    let mut payload = match dw_control {
        SERVICE_CONTROL_DEVICEEVENT => {
            if lp_event_data.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let cb = match read_guest_u32(lp_event_data.cast()) {
                Ok(v) => v,
                Err(code) => return code,
            };
            if cb < 4 || cb > MAX_EVENT_DATA {
                return ERROR_INVALID_PARAMETER;
            }
            match read_guest_bytes(lp_event_data, cb as usize) {
                Ok(bytes) => Some(bytes),
                Err(code) => return code,
            }
        }
        SERVICE_CONTROL_HARDWAREPROFILECHANGE => None,
        SERVICE_CONTROL_POWEREVENT => {
            if (dw_event_type & 0x8000) != 0 && !lp_event_data.is_null() {
                let data_len = match read_guest_u32(lp_event_data.wrapping_add(16).cast()) {
                    Ok(v) => v,
                    Err(code) => return code,
                };
                let Some(cb) = data_len.checked_add(20) else {
                    return ERROR_INVALID_PARAMETER;
                };
                if cb > MAX_EVENT_DATA {
                    return ERROR_INVALID_PARAMETER;
                }
                match read_guest_bytes(lp_event_data, cb as usize) {
                    Ok(bytes) => Some(bytes),
                    Err(code) => return code,
                }
            } else {
                None
            }
        }
        _ => return ERROR_INVALID_PARAMETER,
    };

    let (service_name, sequence) = {
        let table = PNP_CONTEXTS.lock().unwrap();
        match table.by_token.get(&service_context) {
            Some(name) => name.clone(),
            None => return ERROR_INVALID_DATA,
        }
    };

    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return teb::last_error();
    }
    let _scm = ScmGuard(scm);

    let name_w = wide_z(&service_name);
    let svc = OpenServiceW(
        scm,
        name_w.as_ptr(),
        SERVICE_QUERY_STATUS | SERVICE_INTERROGATE | SERVICE_USER_DEFINED_CONTROL | READ_CONTROL,
    );
    if svc.is_null() {
        let code = teb::last_error();
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            let mut table = PNP_CONTEXTS.lock().unwrap();
            table.by_token.remove(&service_context);
            if table.by_name.get(&service_name) == Some(&service_context) {
                table.by_name.remove(&service_name);
            }
            return ERROR_INVALID_DATA;
        }
        return code;
    }
    if service_sequence(svc) != Some(sequence) {
        CloseServiceHandle(svc);
        return ERROR_INVALID_DATA;
    }
    let _svc = ScmGuard(svc);

    let status = match query_service_status_process_local(svc) {
        Ok(st) => st,
        Err(code) => return code,
    };
    if status.dwCurrentState == SERVICE_STOPPED {
        return ERROR_SERVICE_NOT_ACTIVE;
    }
    if let Err(code) = check_service_acl(svc, SERVICE_QUERY_STATUS | SERVICE_INTERROGATE) {
        return code;
    }

    let accepts = match dw_control {
        SERVICE_CONTROL_DEVICEEVENT => status.dwServiceType & SERVICE_WIN32 != 0,
        SERVICE_CONTROL_HARDWAREPROFILECHANGE => {
            status.dwControlsAccepted & SERVICE_ACCEPT_HARDWAREPROFILECHANGE != 0
        }
        SERVICE_CONTROL_POWEREVENT => status.dwControlsAccepted & SERVICE_ACCEPT_POWEREVENT != 0,
        _ => false,
    };
    if !accepts {
        return ERROR_INVALID_SERVICE_CONTROL;
    }

    // Prefer direct live HandlerEx dispatch (preserving dwEventType, lpEventData,
    // and HandlerEx return code) with zero locks held across call_guest8.
    let required = match dw_control {
        SERVICE_CONTROL_HARDWAREPROFILECHANGE => SERVICE_ACCEPT_HARDWAREPROFILECHANGE,
        SERVICE_CONTROL_POWEREVENT => SERVICE_ACCEPT_POWEREVENT,
        _ => 0,
    };
    if let Ok(resolver) = service_event_handler(svc, required) {
        if let Some((proc_addr, ctx)) = resolver() {
            if crate::misc::combase::interface::validate_function(proc_addr).is_err() {
                return ERROR_INVALID_DATA;
            }
            let data_ptr = payload.as_mut().map_or(0u64, |buf| buf.as_mut_ptr() as u64);
            let handler_rc = crate::call_guest8(
                proc_addr,
                dw_control as u64,
                dw_event_type as u64,
                data_ptr,
                ctx as u64,
                0,
                0,
                0,
                0,
            ) as u32;
            if let Err(code) = write_guest_u32(lpdw_result, handler_rc) {
                return code;
            }
            return ERROR_SUCCESS;
        }
    }

    if dw_control == SERVICE_CONTROL_HARDWAREPROFILECHANGE && dw_event_type == 0 {
        let mut st = SERVICE_STATUS::default();
        let rc = if ControlService(svc, dw_control, &mut st) != FALSE {
            ERROR_SUCCESS
        } else {
            let err = teb::last_error();
            if err == ERROR_SERVICE_NOT_ACTIVE || err == ERROR_INVALID_SERVICE_CONTROL {
                return err;
            }
            err
        };
        if let Err(code) = write_guest_u32(lpdw_result, rc) {
            return code;
        }
        return ERROR_SUCCESS;
    }

    if dw_control == SERVICE_CONTROL_POWEREVENT {
        return ERROR_CALL_NOT_IMPLEMENTED;
    }
    ERROR_NOT_SUPPORTED
}

unsafe fn enumerate_active_win32_services(scm: HANDLE) -> Result<Vec<(String, u32)>, u32> {
    let mut needed = 0u32;
    let mut count = 0u32;
    let mut resume = 0u32;
    if EnumServicesStatusExW(
        scm,
        0,
        SERVICE_WIN32,
        SERVICE_ACTIVE,
        null_mut(),
        0,
        &mut needed,
        &mut count,
        &mut resume,
        null(),
    ) != FALSE
    {
        return Ok(Vec::new());
    }
    let code = teb::last_error();
    if code != ERROR_MORE_DATA && code != ERROR_INSUFFICIENT_BUFFER {
        return Err(code);
    }
    if needed == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u8; needed as usize];
    resume = 0;
    if EnumServicesStatusExW(
        scm,
        0,
        SERVICE_WIN32,
        SERVICE_ACTIVE,
        buf.as_mut_ptr(),
        needed,
        &mut needed,
        &mut count,
        &mut resume,
        null(),
    ) == FALSE
    {
        return Err(teb::last_error());
    }
    let mut out = Vec::with_capacity(count as usize);
    const STRIDE: usize = 56;
    for i in 0..count as usize {
        let off = i * STRIDE;
        if off + STRIDE > buf.len() {
            break;
        }
        let name_ptr = usize::from_le_bytes(buf[off..off + 8].try_into().unwrap()) as *const u16;
        let accepted = u32::from_le_bytes(buf[off + 24..off + 28].try_into().unwrap());
        let name = read_wide_string_from_ptr(name_ptr);
        if !name.is_empty() {
            out.push((name, accepted));
        }
    }
    Ok(out)
}

unsafe fn deliver_broadcast_to_service(
    scm: HANDLE,
    service_name: &str,
    dw_control: u32,
    dw_event_type: u32,
    payload: &Option<Vec<u8>>,
) {
    let name_w = wide_z(service_name);
    let svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS);
    if svc.is_null() {
        return;
    }
    let _svc = ScmGuard(svc);
    if check_service_acl(svc, SERVICE_QUERY_STATUS | SERVICE_INTERROGATE).is_err() {
        return;
    }
    let required = match dw_control {
        SERVICE_CONTROL_SESSIONCHANGE => SERVICE_ACCEPT_SESSIONCHANGE,
        SERVICE_CONTROL_PRESHUTDOWN => SERVICE_ACCEPT_PRESHUTDOWN,
        _ => SERVICE_ACCEPT_USER_LOGOFF,
    };
    if let Ok(resolver) = service_event_handler(svc, required) {
        if let Some((proc_addr, ctx)) = resolver() {
            if crate::misc::combase::interface::validate_function(proc_addr).is_err() {
                return;
            }
            let mut local_copy = payload.clone();
            let data_ptr = local_copy
                .as_mut()
                .map_or(0u64, |buf| buf.as_mut_ptr() as u64);
            let _ = crate::call_guest8(
                proc_addr,
                dw_control as u64,
                dw_event_type as u64,
                data_ptr,
                ctx as u64,
                0,
                0,
                0,
                0,
            );
            return;
        }
    }
    if dw_control == SERVICE_CONTROL_PRESHUTDOWN
        || (dw_event_type == 0 && payload.as_ref().is_none_or(Vec::is_empty))
    {
        let mut st = SERVICE_STATUS::default();
        let _ = ControlService(svc, dw_control, &mut st);
    }
}

/// `sechost.dll!I_ScBroadcastServiceControlMessage` (ord `#1129`, RVA `0x4a890`;
/// `services.exe!RI_ScBroadcastServiceControlMessage`, opnum 43, RVA `0x424d0`).
pub unsafe extern "win64" fn I_ScBroadcastServiceControlMessage(
    dw_control: u32,
    dw_event_type: u32,
    cb_event_data: u32,
    lp_event_data: *const u8,
) -> u32 {
    let (required_accept, payload) = match dw_control {
        SERVICE_CONTROL_SESSIONCHANGE => {
            if cb_event_data < 8 || lp_event_data.is_null() || cb_event_data > MAX_EVENT_DATA {
                return ERROR_INVALID_PARAMETER;
            }
            match read_guest_bytes(lp_event_data, cb_event_data as usize) {
                Ok(bytes) => (SERVICE_ACCEPT_SESSIONCHANGE, Some(bytes)),
                Err(code) => return code,
            }
        }
        SERVICE_CONTROL_PRESHUTDOWN => {
            if cb_event_data != 0 {
                if lp_event_data.is_null() || cb_event_data > MAX_EVENT_DATA {
                    return ERROR_INVALID_PARAMETER;
                }
                match read_guest_bytes(lp_event_data, cb_event_data as usize) {
                    Ok(bytes) => (SERVICE_ACCEPT_PRESHUTDOWN, Some(bytes)),
                    Err(code) => return code,
                }
            } else {
                (SERVICE_ACCEPT_PRESHUTDOWN, None)
            }
        }
        SERVICE_CONTROL_USERMODEREBOOT_LOGON => {
            if cb_event_data < 16 || lp_event_data.is_null() || cb_event_data > MAX_EVENT_DATA {
                return ERROR_INVALID_PARAMETER;
            }
            match read_guest_bytes(lp_event_data, cb_event_data as usize) {
                Ok(bytes) => (SERVICE_ACCEPT_USER_LOGOFF, Some(bytes)),
                Err(code) => return code,
            }
        }
        _ => return ERROR_INVALID_PARAMETER,
    };

    if let Err(code) = open_effective_impersonation_token() {
        return code;
    }

    // Retail services!0x1400163f1: session change -1 / -2 short-circuits cleanly.
    if dw_control == SERVICE_CONTROL_SESSIONCHANGE
        && (dw_event_type == u32::MAX || dw_event_type == u32::MAX - 1)
    {
        return ERROR_SUCCESS;
    }

    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
    if scm.is_null() {
        return teb::last_error();
    }
    let _scm = ScmGuard(scm);

    let active = match enumerate_active_win32_services(scm) {
        Ok(list) => list,
        Err(code) => return code,
    };

    if dw_control == SERVICE_CONTROL_PRESHUTDOWN {
        if PRESHUTDOWN_IN_PROGRESS.swap(true, Ordering::AcqRel) {
            return ERROR_SHUTDOWN_IN_PROGRESS;
        }
        let _phase = PreshutdownPhaseGuard(true);

        let registered: BTreeSet<String> = {
            let mut set = PRESHUTDOWN_RESTART_SERVICES.lock().unwrap();
            std::mem::take(&mut *set)
        };
        let mut delivered = BTreeSet::new();

        // Deliver first to services explicitly registered via
        // I_ScRegisterPreshutdownRestart, then remaining preshutdown services.
        for (name, accepted) in &active {
            if (*accepted & required_accept) == 0 {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if registered.contains(&lower) && delivered.insert(lower) {
                deliver_broadcast_to_service(scm, name, dw_control, dw_event_type, &payload);
            }
        }
        for (name, accepted) in &active {
            if (*accepted & required_accept) == 0 {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if delivered.insert(lower) {
                deliver_broadcast_to_service(scm, name, dw_control, dw_event_type, &payload);
            }
        }
        return ERROR_SUCCESS;
    }

    for (name, accepted) in &active {
        if (*accepted & required_accept) != 0 {
            deliver_broadcast_to_service(scm, name, dw_control, dw_event_type, &payload);
        }
    }
    ERROR_SUCCESS
}

/// `sechost.dll!I_ScSendTSMessage` (ord `#1139`, RVA `0x4a890`).
/// Retail COMDAT-folded alias of `I_ScBroadcastServiceControlMessage`.
pub unsafe extern "win64" fn I_ScSendTSMessage(
    dw_control: u32,
    dw_event_type: u32,
    cb_event_data: u32,
    lp_event_data: *const u8,
) -> u32 {
    I_ScBroadcastServiceControlMessage(dw_control, dw_event_type, cb_event_data, lp_event_data)
}

/// `sechost.dll!I_ScRegisterPreshutdownRestart` (ord `#1134`, RVA `0x4a960`;
/// `services.exe!RI_ScRegisterPreshutdownRestart`, opnum 57, RVA `0x7a300`).
pub unsafe extern "win64" fn I_ScRegisterPreshutdownRestart(
    psz_service_name: LPCWSTR,
    dw_flags: u32,
) -> u32 {
    let service_name = match read_valid_service_name(psz_service_name) {
        Ok(name) => name,
        Err(code) => return code,
    };
    if dw_flags != 0 {
        return ERROR_INVALID_PARAMETER;
    }

    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return teb::last_error();
    }
    let _scm = ScmGuard(scm);

    let name_w = wide_z(&service_name);
    let svc = OpenServiceW(
        scm,
        name_w.as_ptr(),
        SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG | READ_CONTROL,
    );
    if svc.is_null() {
        return teb::last_error();
    }
    let _svc = ScmGuard(svc);

    if let Err(code) = check_service_acl(svc, SERVICE_QUERY_STATUS | SERVICE_INTERROGATE) {
        return code;
    }

    let status = match query_service_status_process_local(svc) {
        Ok(st) => st,
        Err(code) => return code,
    };
    if (status.dwControlsAccepted & SERVICE_ACCEPT_PRESHUTDOWN) == 0
        || (status.dwServiceType & SERVICE_WIN32) == 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    if status.dwCurrentState != SERVICE_RUNNING {
        return ERROR_SERVICE_NOT_ACTIVE;
    }
    let mut set = PRESHUTDOWN_RESTART_SERVICES.lock().unwrap();
    if PRESHUTDOWN_IN_PROGRESS.load(Ordering::Acquire) {
        return ERROR_SHUTDOWN_IN_PROGRESS;
    }

    if !set.contains(&service_name.to_ascii_lowercase()) && set.len() >= MAX_TABLE_ENTRIES {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    set.insert(service_name.to_ascii_lowercase());
    ERROR_SUCCESS
}

unsafe fn reg_query_dword(hkey: HANDLE, value_name: &str) -> Option<u32> {
    let name_w = wide_z(value_name);
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut len = 4u32;
    if RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    ) == ERROR_SUCCESS
        && ty == REG_DWORD
        && len == 4
    {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

unsafe fn reg_query_wide_string(hkey: HANDLE, value_name: &str) -> Option<String> {
    let name_w = wide_z(value_name);
    let mut ty = 0u32;
    let mut len = 0u32;
    let probe = RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut len,
    );
    if (probe != ERROR_SUCCESS && probe != ERROR_MORE_DATA)
        || (ty != REG_SZ && ty != REG_EXPAND_SZ)
        || len < 2
        || len > 8192
        || len % 2 != 0
    {
        return None;
    }
    let mut raw = vec![0u8; len as usize];
    if RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut len,
    ) != ERROR_SUCCESS
    {
        return None;
    }
    let take = (len as usize).min(raw.len()) & !1;
    let mut units: Vec<u16> = raw[..take]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(pos) = units.iter().position(|&u| u == 0) {
        units.truncate(pos);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn reg_query_multi_sz_units(hkey: HANDLE, value_name: &str) -> Result<Vec<u16>, u32> {
    let name_w = wide_z(value_name);
    let mut ty = 0u32;
    let mut len = 0u32;
    let probe = RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut len,
    );
    if (probe != ERROR_SUCCESS && probe != ERROR_MORE_DATA)
        || ty != REG_MULTI_SZ
        || len < 4
        || len > 65536
        || len % 2 != 0
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut raw = vec![0u8; len as usize];
    if RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut len,
    ) != ERROR_SUCCESS
        || ty != REG_MULTI_SZ
        || len < 4
        || len % 2 != 0
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let take = (len as usize).min(raw.len()) & !1;
    let units: Vec<u16> = raw[..take]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if units.len() < 2 || units[units.len() - 1] != 0 || units[units.len() - 2] != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(units)
}

fn parse_reparse_multi_sz(units: &[u16]) -> Result<Vec<String>, u32> {
    let mut names = Vec::new();
    let mut idx = 0usize;
    while idx < units.len() {
        if units[idx] == 0 {
            break;
        }
        let start = idx;
        while idx < units.len() && units[idx] != 0 {
            idx += 1;
        }
        if idx >= units.len() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let slice = &units[start..idx];
        if slice.len() > 256 || slice.iter().any(|&c| c == b'/' as u16 || c == b'\\' as u16) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        names.push(String::from_utf16_lossy(slice));
        idx += 1;
    }
    Ok(names)
}

/// `sechost.dll!I_ScReparseServiceDatabase` (ord `#1135`, RVA `0x4aa10`;
/// `services.exe!RI_ScReparseServiceDatabase`, opnum 58, RVA `0x7d550`).
pub unsafe extern "win64" fn I_ScReparseServiceDatabase(dw_flags: u32) -> u32 {
    if dw_flags >= 2 {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(token) = open_effective_impersonation_token() else {
        return ERROR_ACCESS_DENIED;
    };
    let mut elevated = 0u32;
    let mut len = 0;
    if GetTokenInformation(token.0, 20, (&raw mut elevated).cast(), 4, &mut len) == FALSE
        || elevated == 0
    {
        return ERROR_ACCESS_DENIED;
    }

    let services_root_w = wide_z(r"SYSTEM\CurrentControlSet\Services");
    let mut services_key: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        services_root_w.as_ptr(),
        0,
        KEY_READ,
        &mut services_key,
    ) != ERROR_SUCCESS
        || services_key.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let _services_key = RegKeyGuard(services_key);

    let value_name = if dw_flags == 0 {
        "TransactedServices"
    } else {
        "TransactedServices01"
    };
    let multi_units = match reg_query_multi_sz_units(services_key, value_name) {
        Ok(u) => u,
        Err(code) => return code,
    };
    let service_names = match parse_reparse_multi_sz(&multi_units) {
        Ok(list) => list,
        Err(code) => return code,
    };

    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
    if scm.is_null() {
        return teb::last_error();
    }
    let _scm = ScmGuard(scm);

    let mut result_code = ERROR_SUCCESS;
    for svc_name in service_names {
        let svc_name_w = wide_z(&svc_name);
        let existing = OpenServiceW(scm, svc_name_w.as_ptr(), SERVICE_ALL_ACCESS);
        let mut subkey: HANDLE = null_mut();
        if existing.is_null() && teb::last_error() != ERROR_SERVICE_DOES_NOT_EXIST {
            return teb::last_error();
        }
        let _existing = ScmGuard(existing);
        let rc = RegOpenKeyExW(services_key, svc_name_w.as_ptr(), 0, KEY_READ, &mut subkey);
        if rc != ERROR_SUCCESS && rc != crate::types::err::ERROR_FILE_NOT_FOUND {
            return rc;
        }
        if rc == ERROR_SUCCESS && subkey.is_null() {
            return ERROR_INVALID_HANDLE;
        }
        let has_subkey = rc == ERROR_SUCCESS;
        let _subkey = RegKeyGuard(if has_subkey { subkey } else { null_mut() });

        if !existing.is_null() {
            let status = match query_service_status_process_local(existing) {
                Ok(st) => st,
                Err(_) => {
                    result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                    continue;
                }
            };
            if status.dwCurrentState != SERVICE_STOPPED {
                result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                continue;
            }
            if !has_subkey {
                if DeleteService(existing) == FALSE {
                    result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                }
                continue;
            }

            let svc_type = reg_query_dword(subkey, "Type").unwrap_or(SERVICE_NO_CHANGE);
            let start_type = reg_query_dword(subkey, "Start").unwrap_or(SERVICE_NO_CHANGE);
            let err_ctrl = reg_query_dword(subkey, "ErrorControl").unwrap_or(SERVICE_NO_CHANGE);
            let image = reg_query_wide_string(subkey, "ImagePath").map(|s| wide_z(&s));
            let display = reg_query_wide_string(subkey, "DisplayName")
                .filter(|s| !s.is_empty())
                .map(|s| wide_z(&s));
            let group = reg_query_wide_string(subkey, "Group").map(|s| wide_z(&s));
            let deps = reg_query_multi_sz_units(subkey, "DependOnService").ok();

            if ChangeServiceConfigW(
                existing,
                svc_type,
                start_type,
                err_ctrl,
                image.as_ref().map_or(null(), |v| v.as_ptr()),
                group.as_ref().map_or(null(), |v| v.as_ptr()),
                null_mut(),
                deps.as_ref().map_or(null(), |v| v.as_ptr()),
                null(),
                null(),
                display.as_ref().map_or(null(), |v| v.as_ptr()),
            ) == FALSE
            {
                result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                continue;
            }
            if let Some(desc) = reg_query_wide_string(subkey, "Description") {
                let desc_w = wide_z(&desc);
                let ptr_val = desc_w.as_ptr() as usize;
                if ChangeServiceConfig2W(
                    existing,
                    SERVICE_CONFIG_DESCRIPTION,
                    (&ptr_val as *const usize).cast(),
                ) == FALSE
                {
                    return teb::last_error();
                }
            }
        } else if has_subkey {
            let Some(svc_type) = reg_query_dword(subkey, "Type").filter(|&t| t != 0) else {
                result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                continue;
            };
            let start_type = reg_query_dword(subkey, "Start").unwrap_or(3);
            let err_ctrl = reg_query_dword(subkey, "ErrorControl").unwrap_or(1);
            let image = reg_query_wide_string(subkey, "ImagePath").map(|s| wide_z(&s));
            let display = reg_query_wide_string(subkey, "DisplayName")
                .filter(|s| !s.is_empty())
                .map(|s| wide_z(&s));
            let group = reg_query_wide_string(subkey, "Group").map(|s| wide_z(&s));
            let deps = reg_query_multi_sz_units(subkey, "DependOnService").ok();

            let created = CreateServiceW(
                scm,
                svc_name_w.as_ptr(),
                display.as_ref().map_or(null(), |v| v.as_ptr()),
                SERVICE_ALL_ACCESS,
                svc_type,
                start_type,
                err_ctrl,
                image.as_ref().map_or(null(), |v| v.as_ptr()),
                group.as_ref().map_or(null(), |v| v.as_ptr()),
                null_mut(),
                deps.as_ref().map_or(null(), |v| v.as_ptr()),
                null(),
                null(),
            );
            if created.is_null() {
                result_code = ERROR_SUCCESS_REBOOT_REQUIRED;
                continue;
            }
            let _created = ScmGuard(created);
            if let Some(desc) = reg_query_wide_string(subkey, "Description") {
                let desc_w = wide_z(&desc);
                let ptr_val = desc_w.as_ptr() as usize;
                if ChangeServiceConfig2W(
                    created,
                    SERVICE_CONFIG_DESCRIPTION,
                    (&ptr_val as *const usize).cast(),
                ) == FALSE
                {
                    return teb::last_error();
                }
            }
        }
    }

    result_code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, ImpersonateAnonymousToken,
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW,
        RegisterServiceCtrlHandlerExW, RevertToSelf, SetServiceObjectSecurity, SetServiceStatus,
    };
    use std::sync::atomic::{AtomicU32, AtomicUsize};

    const WRITE_DAC: u32 = 0x0004_0000;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const KEY_WRITE: u32 = 0x0002_0006;

    static LAST_CTRL: AtomicU32 = AtomicU32::new(0);
    static LAST_EV: AtomicU32 = AtomicU32::new(0);
    static LAST_DATA_FIRST_U32: AtomicU32 = AtomicU32::new(0);
    static LAST_CTX: AtomicUsize = AtomicUsize::new(0);
    static REENTRANT_PRESHUTDOWN_RC: AtomicU32 = AtomicU32::new(u32::MAX);
    static REENTRANT_TARGET_NAME: LazyLock<Mutex<Vec<u16>>> = LazyLock::new(Mutex::default);

    unsafe extern "win64" fn test_handler_ex(
        ctrl: u32,
        ev: u32,
        data: *const u8,
        ctx: usize,
    ) -> u32 {
        LAST_CTRL.store(ctrl, Ordering::SeqCst);
        LAST_EV.store(ev, Ordering::SeqCst);
        LAST_CTX.store(ctx, Ordering::SeqCst);
        if !data.is_null() {
            let first = data.cast::<u32>().read_unaligned();
            LAST_DATA_FIRST_U32.store(first, Ordering::SeqCst);
        } else {
            LAST_DATA_FIRST_U32.store(0, Ordering::SeqCst);
        }
        if ctrl == SERVICE_CONTROL_PRESHUTDOWN {
            let name = REENTRANT_TARGET_NAME.lock().unwrap().clone();
            if !name.is_empty() {
                let rc = I_ScRegisterPreshutdownRestart(name.as_ptr(), 0);
                REENTRANT_PRESHUTDOWN_RC.store(rc, Ordering::SeqCst);
            }
        }
        if ctrl == SERVICE_CONTROL_DEVICEEVENT {
            0x1234
        } else if ctrl == SERVICE_CONTROL_POWEREVENT {
            0x5678
        } else {
            ERROR_SUCCESS
        }
    }

    unsafe fn set_service_sddl(h_svc: HANDLE, sddl: &str) {
        let sddl_w = wide_z(sddl);
        let mut sd: *mut c_void = null_mut();
        assert_eq!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ),
            TRUE
        );
        assert!(!sd.is_null());
        assert_eq!(
            SetServiceObjectSecurity(h_svc, DACL_SECURITY_INFORMATION, sd.cast()),
            TRUE
        );
        assert!(LocalFree(sd).is_null());
    }

    #[test]
    fn query_service_config_levels_and_access_checks() {
        unsafe {
            let scm_all = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm_all.is_null());
            let scm_conn = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
            assert!(!scm_conn.is_null());

            let name_w = wide_z("Svc110QueryCfgUnit");
            let disp_w = wide_z("Svc110 Display Name");
            let bin_w = wide_z(r"C:\Guest\svc110.exe");
            let h_svc = CreateServiceW(
                scm_all,
                name_w.as_ptr(),
                disp_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                0x10,
                3,
                1,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());

            let desc_w = wide_z("Guest local description");
            let desc_ptr = desc_w.as_ptr() as usize;
            assert_eq!(
                ChangeServiceConfig2W(
                    h_svc,
                    SERVICE_CONFIG_DESCRIPTION,
                    (&desc_ptr as *const usize).cast(),
                ),
                TRUE
            );

            // Level 1 unaligned out-slot returns packed DisplayName/Description/ImagePath.
            let mut unaligned_out = [0u8; 12];
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 1, unaligned_out.as_mut_ptr().add(1).cast()),
                ERROR_SUCCESS
            );
            let raw_ptr =
                usize::from_le_bytes(unaligned_out[1..9].try_into().unwrap()) as *const u8;
            assert!(!raw_ptr.is_null());
            let p_disp = raw_ptr.cast::<*const u16>().read_unaligned();
            let p_desc = raw_ptr.add(8).cast::<*const u16>().read_unaligned();
            let p_img = raw_ptr.add(16).cast::<*const u16>().read_unaligned();
            assert_eq!(read_wide_string_from_ptr(p_disp), "Svc110 Display Name");
            assert_eq!(read_wide_string_from_ptr(p_desc), "Guest local description");
            assert_eq!(read_wide_string_from_ptr(p_img), r"C:\Guest\svc110.exe");
            assert!(LocalFree(raw_ptr.cast_mut().cast()).is_null());

            // Level 1 rejects SCManager handle and handles lacking SERVICE_QUERY_CONFIG.
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                I_ScQueryServiceConfig(scm_all, 1, &mut out),
                ERROR_INVALID_HANDLE
            );
            let h_status_only = OpenServiceW(scm_all, name_w.as_ptr(), SERVICE_QUERY_STATUS);
            assert!(!h_status_only.is_null());
            assert_eq!(
                I_ScQueryServiceConfig(h_status_only, 1, &mut out),
                ERROR_ACCESS_DENIED
            );

            // Level 2 requires SCManager handle with SC_MANAGER_ENUMERATE_SERVICE.
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 2, &mut out),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                I_ScQueryServiceConfig(scm_conn, 2, &mut out),
                ERROR_ACCESS_DENIED
            );
            for (handle, level) in [(scm_all, 2), (h_svc, 3), (h_svc, 4)] {
                assert_eq!(
                    I_ScQueryServiceConfig(handle, level, &mut out),
                    ERROR_NOT_SUPPORTED
                );
                assert!(out.is_null());
            }
            // Level 4 rejects handle without SERVICE_QUERY_CONFIG; invalid levels -> 124.
            assert_eq!(
                I_ScQueryServiceConfig(h_status_only, 4, &mut out),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 0, &mut out),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 5, &mut out),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 1, null_mut()),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(CloseServiceHandle(h_status_only), TRUE);
            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm_conn), TRUE);
            assert_eq!(CloseServiceHandle(scm_all), TRUE);
        }
    }

    #[test]
    fn validate_and_send_pnp_message_acl_and_live_handler_roundtrip() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let name_w = wide_z("Svc110PnPUnit");
            let bin_w = wide_z(r"C:\Guest\pnp.exe");
            let h_svc = CreateServiceW(
                scm,
                name_w.as_ptr(),
                name_w.as_ptr(),
                SERVICE_ALL_ACCESS | WRITE_DAC,
                0x10,
                3,
                1,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());

            // Stopped service fails validation with ERROR_SERVICE_NOT_ACTIVE.
            let mut ctx_tok = 0u64;
            assert_eq!(
                I_ScValidatePnPService(null(), name_w.as_ptr(), FALSE, &mut ctx_tok),
                ERROR_SERVICE_NOT_ACTIVE
            );

            // Register live HandlerEx and mark service running.
            set_service_sddl(h_svc, "D:(A;;GA;;;WD)");
            let handler = test_handler_ex as *const () as usize;
            crate::register_native_va(handler as u64, handler);
            let sh = RegisterServiceCtrlHandlerExW(
                name_w.as_ptr(),
                test_handler_ex as *const () as *const c_void,
                0xBEEFusize as *mut c_void,
            );
            assert!(!sh.is_null());
            let running = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_POWEREVENT
                    | SERVICE_ACCEPT_HARDWAREPROFILECHANGE,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &running), TRUE);

            // Bad names & bImpersonate outside RPC call.
            let slash_w = wide_z(r"Bad\Name");
            assert_eq!(
                I_ScValidatePnPService(null(), slash_w.as_ptr(), FALSE, &mut ctx_tok),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                I_ScValidatePnPService(null(), name_w.as_ptr(), TRUE, &mut ctx_tok),
                1725 // RPC_S_NO_CALL_ACTIVE
            );

            // Unaligned output pointer succeeds.
            let mut unaligned_tok = [0u8; 12];
            assert_eq!(
                I_ScValidatePnPService(
                    null(),
                    name_w.as_ptr(),
                    FALSE,
                    unaligned_tok.as_mut_ptr().add(1).cast()
                ),
                ERROR_SUCCESS
            );
            ctx_tok = u64::from_le_bytes(unaligned_tok[1..9].try_into().unwrap());
            assert_ne!(ctx_tok, 0);

            // Send DEVICEEVENT (11) with unaligned DEV_BROADCAST_HDR.
            let mut dev_hdr = [0u8; 33];
            dev_hdr[1..5].copy_from_slice(&32u32.to_le_bytes());
            dev_hdr[5..9].copy_from_slice(&5u32.to_le_bytes());
            let mut res_bytes = [0u8; 8];
            assert_eq!(
                I_ScSendPnPMessage(
                    null_mut(),
                    ctx_tok,
                    SERVICE_CONTROL_DEVICEEVENT,
                    0x8000,
                    dev_hdr.as_ptr().add(1),
                    res_bytes.as_mut_ptr().add(1).cast(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                u32::from_le_bytes(res_bytes[1..5].try_into().unwrap()),
                0x1234
            );
            assert_eq!(
                LAST_CTRL.load(Ordering::SeqCst),
                SERVICE_CONTROL_DEVICEEVENT
            );
            assert_eq!(LAST_EV.load(Ordering::SeqCst), 0x8000);
            assert_eq!(LAST_DATA_FIRST_U32.load(Ordering::SeqCst), 32);
            assert_eq!(LAST_CTX.load(Ordering::SeqCst), 0xBEEF);

            // Send POWEREVENT (13) with PBT_POWERSETTINGCHANGE (0x8013) + 24-byte struct.
            let mut pwr = [0u8; 25];
            pwr[1..5].copy_from_slice(&0x1122_3344u32.to_le_bytes());
            pwr[17..21].copy_from_slice(&4u32.to_le_bytes()); // DataLength = 4 -> cb = 24
            let mut res = 0u32;
            assert_eq!(
                I_ScSendPnPMessage(
                    null_mut(),
                    ctx_tok,
                    SERVICE_CONTROL_POWEREVENT,
                    0x8013,
                    pwr.as_ptr().add(1),
                    &mut res,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(res, 0x5678);
            assert_eq!(LAST_DATA_FIRST_U32.load(Ordering::SeqCst), 0x1122_3344);

            // Unknown context -> ERROR_INVALID_DATA; bad control -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                I_ScSendPnPMessage(
                    null_mut(),
                    0xDEAD_BEEF,
                    SERVICE_CONTROL_HARDWAREPROFILECHANGE,
                    0,
                    null(),
                    &mut res,
                ),
                ERROR_INVALID_DATA
            );
            assert_eq!(
                I_ScSendPnPMessage(null_mut(), ctx_tok, 99, 0, null(), &mut res),
                ERROR_INVALID_PARAMETER
            );

            // Restrictive DACL denies both ValidatePnPService and SendPnPMessage.
            set_service_sddl(h_svc, "D:(D;;GA;;;WD)");
            assert_eq!(
                I_ScValidatePnPService(null(), name_w.as_ptr(), FALSE, &mut ctx_tok),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                I_ScSendPnPMessage(
                    null_mut(),
                    ctx_tok,
                    SERVICE_CONTROL_HARDWAREPROFILECHANGE,
                    0,
                    null(),
                    &mut res,
                ),
                ERROR_ACCESS_DENIED
            );

            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }

    #[test]
    fn preshutdown_restart_and_broadcast_and_ts_message() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let name_w = wide_z("Svc110BroadcastUnit");
            let bin_w = wide_z(r"C:\Guest\bc.exe");
            let h_svc = CreateServiceW(
                scm,
                name_w.as_ptr(),
                name_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                0x10,
                3,
                1,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());

            set_service_sddl(h_svc, "D:(A;;GA;;;WD)");
            let handler = test_handler_ex as *const () as usize;
            crate::register_native_va(handler as u64, handler);
            let sh = RegisterServiceCtrlHandlerExW(
                name_w.as_ptr(),
                test_handler_ex as *const () as *const c_void,
                0xCAFEusize as *mut c_void,
            );
            assert!(!sh.is_null());

            // Without SERVICE_ACCEPT_PRESHUTDOWN -> ERROR_INVALID_PARAMETER.
            let no_preshut = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_POWEREVENT | SERVICE_ACCEPT_SESSIONCHANGE,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &no_preshut), TRUE);
            assert_eq!(
                I_ScRegisterPreshutdownRestart(name_w.as_ptr(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_ScRegisterPreshutdownRestart(name_w.as_ptr(), 1),
                ERROR_INVALID_PARAMETER
            );

            // Enable SERVICE_ACCEPT_PRESHUTDOWN -> registration succeeds.
            let full = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_POWEREVENT
                    | SERVICE_ACCEPT_SESSIONCHANGE
                    | SERVICE_ACCEPT_PRESHUTDOWN,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &full), TRUE);
            assert_eq!(
                I_ScRegisterPreshutdownRestart(name_w.as_ptr(), 0),
                ERROR_SUCCESS
            );

            // Broadcast SESSIONCHANGE via I_ScSendTSMessage.
            let mut wts = [0u8; 9];
            wts[1..5].copy_from_slice(&8u32.to_le_bytes());
            wts[5..9].copy_from_slice(&2u32.to_le_bytes());
            assert_eq!(
                I_ScSendTSMessage(SERVICE_CONTROL_SESSIONCHANGE, 5, 8, wts.as_ptr().add(1)),
                ERROR_SUCCESS
            );
            assert_eq!(
                LAST_CTRL.load(Ordering::SeqCst),
                SERVICE_CONTROL_SESSIONCHANGE
            );
            assert_eq!(LAST_EV.load(Ordering::SeqCst), 5);
            assert_eq!(LAST_DATA_FIRST_U32.load(Ordering::SeqCst), 8);

            // Broadcast PRESHUTDOWN; verify re-entrant registration returns
            // ERROR_SHUTDOWN_IN_PROGRESS and phase resets afterward.
            *REENTRANT_TARGET_NAME.lock().unwrap() = name_w.clone();
            REENTRANT_PRESHUTDOWN_RC.store(u32::MAX, Ordering::SeqCst);
            assert_eq!(
                I_ScBroadcastServiceControlMessage(SERVICE_CONTROL_PRESHUTDOWN, 0, 0, null()),
                ERROR_SUCCESS
            );
            *REENTRANT_TARGET_NAME.lock().unwrap() = Vec::new();
            assert_eq!(
                LAST_CTRL.load(Ordering::SeqCst),
                SERVICE_CONTROL_PRESHUTDOWN
            );
            assert_eq!(
                REENTRANT_PRESHUTDOWN_RC.load(Ordering::SeqCst),
                ERROR_SHUTDOWN_IN_PROGRESS
            );
            assert_eq!(
                I_ScRegisterPreshutdownRestart(name_w.as_ptr(), 0),
                ERROR_SUCCESS
            );

            // Anonymous impersonation fails broadcast with ERROR_ACCESS_DENIED.
            assert_eq!(ImpersonateAnonymousToken(GetCurrentThread()), TRUE);
            assert_eq!(
                I_ScBroadcastServiceControlMessage(SERVICE_CONTROL_PRESHUTDOWN, 0, 0, null()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RevertToSelf(), TRUE);

            // Invalid broadcast controls & payloads.
            assert_eq!(
                I_ScBroadcastServiceControlMessage(1, 0, 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_ScBroadcastServiceControlMessage(SERVICE_CONTROL_SESSIONCHANGE, 5, 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_ScBroadcastServiceControlMessage(
                    SERVICE_CONTROL_USERMODEREBOOT_LOGON,
                    5,
                    8,
                    wts.as_ptr().add(1)
                ),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }

    #[test]
    fn reparse_service_database_syncs_guest_registry_to_scm() {
        unsafe {
            assert_eq!(I_ScReparseServiceDatabase(2), ERROR_INVALID_PARAMETER);
            assert_eq!(I_ScReparseServiceDatabase(0), ERROR_ACCESS_DENIED);
            let _admin = crate::advapi32::test_admin_token();

            let root_w = wide_z(r"SYSTEM\CurrentControlSet\Services");
            let mut root_key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    root_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut root_key,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let _root_guard = RegKeyGuard(root_key);

            let svc_name = "Svc110ReparseUnit";
            let svc_w = wide_z(svc_name);
            let mut svc_key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    root_key,
                    svc_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut svc_key,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );

            let ty = 0x10u32.to_le_bytes();
            let start = 3u32.to_le_bytes();
            let errc = 1u32.to_le_bytes();
            let img_w = wide_z(r"C:\Guest\reparse_v1.exe");
            let disp_w = wide_z("Reparse V1");
            let desc_w = wide_z("Desc V1");
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("Type").as_ptr(),
                    0,
                    REG_DWORD,
                    ty.as_ptr(),
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("Start").as_ptr(),
                    0,
                    REG_DWORD,
                    start.as_ptr(),
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("ErrorControl").as_ptr(),
                    0,
                    REG_DWORD,
                    errc.as_ptr(),
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("ImagePath").as_ptr(),
                    0,
                    REG_SZ,
                    img_w.as_ptr().cast(),
                    (img_w.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("DisplayName").as_ptr(),
                    0,
                    REG_SZ,
                    disp_w.as_ptr().cast(),
                    (disp_w.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("Description").as_ptr(),
                    0,
                    REG_SZ,
                    desc_w.as_ptr().cast(),
                    (desc_w.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );

            let mut multi = wide_z(svc_name);
            multi.push(0);
            let ts0 = wide_z("TransactedServices");
            let ts1 = wide_z("TransactedServices01");
            assert_eq!(
                RegSetValueExW(
                    root_key,
                    ts0.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    multi.as_ptr().cast(),
                    (multi.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    root_key,
                    ts1.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    multi.as_ptr().cast(),
                    (multi.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );

            // Reparse(0) materializes the registry service into guest SCM.
            assert_eq!(I_ScReparseServiceDatabase(0), ERROR_SUCCESS);

            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let h_svc = OpenServiceW(scm, svc_w.as_ptr(), SERVICE_ALL_ACCESS);
            assert!(!h_svc.is_null());
            let mut raw_cfg: *mut c_void = null_mut();
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 1, &mut raw_cfg),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_wide_string_from_ptr(raw_cfg.cast::<*const u16>().read_unaligned()),
                "Reparse V1"
            );
            assert_eq!(
                read_wide_string_from_ptr(
                    raw_cfg
                        .cast::<u8>()
                        .add(8)
                        .cast::<*const u16>()
                        .read_unaligned()
                ),
                "Desc V1"
            );
            assert!(LocalFree(raw_cfg).is_null());

            // Update registry DisplayName and reparse via flag 1 (TransactedServices01).
            let disp2_w = wide_z("Reparse V2");
            assert_eq!(
                RegSetValueExW(
                    svc_key,
                    wide_z("DisplayName").as_ptr(),
                    0,
                    REG_SZ,
                    disp2_w.as_ptr().cast(),
                    (disp2_w.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(I_ScReparseServiceDatabase(1), ERROR_SUCCESS);
            assert_eq!(
                I_ScQueryServiceConfig(h_svc, 1, &mut raw_cfg),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_wide_string_from_ptr(raw_cfg.cast::<*const u16>().read_unaligned()),
                "Reparse V2"
            );
            assert!(LocalFree(raw_cfg).is_null());

            // Active service listed in TransactedServices yields ERROR_SUCCESS_REBOOT_REQUIRED.
            set_service_sddl(h_svc, "D:(A;;GA;;;WD)");
            let handler = test_handler_ex as *const () as usize;
            crate::register_native_va(handler as u64, handler);
            let sh = RegisterServiceCtrlHandlerExW(
                svc_w.as_ptr(),
                test_handler_ex as *const () as *const c_void,
                null_mut(),
            );
            assert!(!sh.is_null());
            let active_st = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_RUNNING,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &active_st), TRUE);
            assert_eq!(I_ScReparseServiceDatabase(0), ERROR_SUCCESS_REBOOT_REQUIRED);
            let stopped_st = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_STOPPED,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &stopped_st), TRUE);

            // Delete registry subkey and reparse -> removes stopped service from SCM.
            assert_eq!(RegCloseKey(svc_key), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(root_key, svc_w.as_ptr()), ERROR_SUCCESS);
            assert_eq!(I_ScReparseServiceDatabase(0), ERROR_SUCCESS);
            assert!(OpenServiceW(scm, svc_w.as_ptr(), SERVICE_QUERY_CONFIG).is_null());
            assert_eq!(teb::last_error(), ERROR_SERVICE_DOES_NOT_EXIST);

            let _ = RegDeleteValueW(root_key, ts0.as_ptr());
            let _ = RegDeleteValueW(root_key, ts1.as_ptr());
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }
}
