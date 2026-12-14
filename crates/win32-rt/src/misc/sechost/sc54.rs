//! Retail-verified guest-local SCM `sechost.dll` exports replacing Wine 12
//! stub declarations in `db/wine12_exports.tsv`:
//! - `CreateServiceEx` (ord `#1046`, RVA `0x49c10`)
//! - `I_ScRpcBindA` (ord `#1136`, RVA `0x4c990` -> `0x4c9d0`)
//! - `I_ScRpcBindW` (ord `#1137`, RVA `0x4c9a0` -> `0x4c000` -> `0x0df20`)
//! - `QueryLocalUserServiceName` (ord `#1205`, RVA `0x4aab0`)
//! - `QueryUserServiceName` (ord `#1216`, RVA `0xe100`)
//! - `QueryUserServiceNameForContext` (ord `#1217`, RVA `0x4b460`)
//!
//! # Static verification summary
//! Verified via read-only `xcrun llvm-objdump` / PE NDR inspection against the
//! SHA-verified Microsoft x64 `sechost.dll` reference binary
//! (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//! ImageBase `0x180000000`) and MS-SCMR (`svcctl`) opnums 12/45/59/60:
//!
//! - `CreateServiceEx`: 14-arg Win64 export extending `CreateServiceW` with an
//!   optional 4-byte `lpCreateInfo` header (`byte[0] == 1` revision, `u16` at
//!   offset `+2` PE machine architecture: `0` -> native `RCreateServiceW`,
//!   `0x014C` / `0x8664` -> `RCreateWowService` / `RCreateServiceWOW64W`).
//!   Validates all guest pointers with bounded unaligned I/O and registers the
//!   service in the guest SCM via `advapi32::CreateServiceW`.
//! - `I_ScRpcBindA` / `I_ScRpcBindW`: return a local `rpcrt4` binding handle
//!   for `ncalrpc:[ntsvcs]` configured with `RPC_C_AUTHN_LEVEL_PKT_PRIVACY`
//!   (`6`), `RPC_C_AUTHN_WINNT` (`10`), and mutual-auth dynamic impersonation
//!   QoS. Retail `I_ScRpcBindA` rejects any non-NULL machine name (`NULL`);
//!   `I_ScRpcBindW` normalizes `NULL`, `""`, `"."`, `"localhost"`, optional
//!   leading `\\` (rejecting bare `"\\\\"`), and the local NetBIOS/DNS
//!   computer name to local `ncalrpc:[ntsvcs]`, rejecting remote machines
//!   without network I/O.
//! - `QueryUserServiceNameForContext`: purely local formatter (`L"%s_%I64x"`).
//!   Requires non-NULL template name, non-zero `u64` context LUID, non-NULL
//!   in/out length pointer, and `*lpcchServiceName >= 257` (`0x101`) when
//!   writing; returns `ERROR_INSUFFICIENT_BUFFER` with `*lpcchServiceName = 257`
//!   for smaller buffers or NULL-buffer sizing probes (`*len == 0`).
//! - `QueryUserServiceName` / `QueryLocalUserServiceName`: resolve a registered
//!   guest `SERVICE_USER_SERVICE` (`0x40`, non-instance) template against the
//!   current effective guest token (`OpenThreadToken` fallback
//!   `OpenProcessToken`, `TokenUser` + `TokenSessionId` + `TokenStatistics`
//!   `AuthenticationId`), formatting `<Template>_<AuthenticationId:x>` and
//!   writing the exact required WCHAR count on fit or insufficient-buffer
//!   probes (and `0x101` on lookup/validation errors, matching retail).
//!
//! # Scope and limits
//! - Strictly guest-local: no host SCM, host sessions, or network RPC calls.
//! - `I_ScIsSecurityProcess` (inert write-only flag), `I_ScQueryServiceConfig`
//!   (undocumented opnum 55), `I_ScRegisterPreshutdownRestart` (undocumented
//!   opnum 57), `I_ScReparseServiceDatabase` (undocumented opnum 58), and
//!   `I_ScPnPGetServiceName` / `I_ScBroadcastServiceControlMessage` /
//!   `I_ScSendTSMessage` / `I_ScSendPnPMessage` / `I_ScValidatePnPService`
//!   (require private `advapi32` SCM internals) are intentionally omitted.
//! - None of the 6 exports accept guest callback function pointers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{
    CloseServiceHandle, ConvertSidToStringSidW, ConvertStringSidToSidW, CreateServiceW,
    GetTokenInformation, OpenProcessToken, OpenSCManagerW, OpenServiceW, OpenThreadToken,
    QueryServiceConfigW,
};
use crate::kernel32::memory::{self, LocalFree};
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::sysinfo::GetComputerNameExW;
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::misc::rpcrt4::{
    RpcBindingFromStringBindingW, RpcBindingSetAuthInfoExW, RpcStringBindingComposeW,
    RpcStringFreeW,
};
use crate::teb;
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NOACCESS,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use crate::types::{FALSE, HANDLE, LPCSTR, LPCWSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;

const SC_MANAGER_CONNECT: u32 = 0x0001;
const SERVICE_QUERY_CONFIG: u32 = 0x0001;
const SERVICE_USER_SERVICE: u32 = 0x0000_0040;
const SERVICE_USERSERVICE_INSTANCE: u32 = 0x0000_0080;
const SERVICE_TYPE_KNOWN_MASK: u32 = 0x0000_01FF;

const IMAGE_FILE_MACHINE_UNKNOWN: u16 = 0x0000;
const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER: u32 = 1;
const TOKEN_STATISTICS: u32 = 10;
const TOKEN_SESSION_ID: u32 = 12;

const RPC_C_AUTHN_LEVEL_PKT_PRIVACY: u32 = 6;
const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_QOS_CAPABILITIES_MUTUAL_AUTH: u32 = 1;
const RPC_C_QOS_IDENTITY_DYNAMIC: u32 = 1;
const RPC_C_IMP_LEVEL_IMPERSONATE: u32 = 3;

const USER_SERVICE_NAME_MIN_CCH: u32 = 0x101; // 257 = MAX_SERVICE_NAME_LENGTH + 1
const MAX_SERVICE_NAME_UNITS: usize = 257;
const MAX_PATH_UNITS: usize = 4097;
const MAX_DEPS_UNITS: usize = 4096;
const MAX_SID_STR_UNITS: usize = 512;
const MAX_MACHINE_UNITS: usize = 260;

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

unsafe fn read_guest_wide_units(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = memory::read_terminated_bytes::<2>(ptr as usize, max_units)?;
    Ok(raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}

unsafe fn read_guest_wide_z_opt(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let mut units = read_guest_wide_units(ptr, max_units)?;
    units.push(0);
    Ok(Some(units))
}

unsafe fn read_guest_multi_wide_opt(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut offset_units = 0usize;
    let mut prev_zero = false;
    while offset_units < max_units {
        let mut raw = [0u8; 2];
        let byte_off = offset_units
            .checked_mul(2)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        memory::read_guest_io_bytes(ptr.cast::<u8>().wrapping_add(byte_off), &mut raw)
            .map_err(|_| ERROR_NOACCESS)?;
        let unit = u16::from_le_bytes(raw);
        out.push(unit);
        offset_units += 1;
        if unit == 0 {
            if offset_units == 1 {
                // Empty double-NUL list starting with 0x0000: ensure trailing 0.
                out.push(0);
                return Ok(Some(out));
            }
            if prev_zero {
                return Ok(Some(out));
            }
            prev_zero = true;
        } else {
            prev_zero = false;
        }
    }
    Err(ERROR_INVALID_PARAMETER)
}

unsafe fn write_guest_wide_z(dst: LPWSTR, units: &[u16]) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut bytes = Vec::with_capacity(byte_len);
    for &u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    memory::write_guest_io_bytes(dst.cast(), &bytes).map_err(|_| ERROR_NOACCESS)
}

fn wide_eq_ascii_case(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(&x, &y)| {
        let lx = if (b'A' as u16..=b'Z' as u16).contains(&x) {
            x + 32
        } else {
            x
        };
        let ly = if (b'A' as u16..=b'Z' as u16).contains(&y) {
            y + 32
        } else {
            y
        };
        lx == ly
    })
}

fn format_user_service_units(template: &[u16], context: u64) -> Vec<u16> {
    let suffix = format!("_{context:x}");
    let mut out = Vec::with_capacity(template.len() + suffix.len());
    out.extend_from_slice(template);
    out.extend(suffix.encode_utf16());
    out
}

unsafe fn query_computer_name(fmt: u32) -> Option<String> {
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    if GetComputerNameExW(fmt, buf.as_mut_ptr(), &mut len) == FALSE {
        return None;
    }
    let n = (len as usize).min(buf.len());
    String::from_utf16(&buf[..n]).ok()
}

unsafe fn is_local_scm_machine(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let stripped = if let Some(rest) = name.strip_prefix("\\\\") {
        if rest.is_empty() {
            return false;
        }
        rest
    } else {
        name
    };
    if stripped.eq_ignore_ascii_case("localhost") || stripped == "." {
        return true;
    }
    if stripped.eq_ignore_ascii_case(&crate::config::app_config().computer_name) {
        return true;
    }
    if stripped.len() <= 15 {
        if let Some(netbios) = query_computer_name(0) {
            if stripped.eq_ignore_ascii_case(&netbios) {
                return true;
            }
        }
    }
    let no_dot = stripped.strip_suffix('.').unwrap_or(stripped);
    if let Some(fqdn) = query_computer_name(3) {
        if no_dot.eq_ignore_ascii_case(&fqdn) {
            return true;
        }
    }
    false
}

unsafe fn bind_local_scm() -> HANDLE {
    let protseq = wide_z("ncalrpc");
    let endpoint = wide_z("ntsvcs");
    let mut str_binding: *mut u16 = null_mut();
    if RpcStringBindingComposeW(
        null(),
        protseq.as_ptr(),
        null(),
        endpoint.as_ptr(),
        null(),
        &mut str_binding,
    ) != 0
        || str_binding.is_null()
    {
        return null_mut();
    }
    let mut binding: usize = 0;
    let rc = RpcBindingFromStringBindingW(str_binding, &mut binding);
    let _ = RpcStringFreeW(&mut str_binding);
    if rc != 0 || binding == 0 {
        return null_mut();
    }
    // Retail sechost!0x18000df20 configures PKT_PRIVACY + WINNT + mutual-auth
    // dynamic impersonation QoS on the local `ncalrpc:[ntsvcs]` handle.
    let qos_v1: [u32; 4] = [
        1,
        RPC_C_QOS_CAPABILITIES_MUTUAL_AUTH,
        RPC_C_QOS_IDENTITY_DYNAMIC,
        RPC_C_IMP_LEVEL_IMPERSONATE,
    ];
    let _ = RpcBindingSetAuthInfoExW(
        binding,
        null(),
        RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
        RPC_C_AUTHN_WINNT,
        0,
        0,
        qos_v1.as_ptr().cast(),
    );
    binding as HANDLE
}

struct EffectiveTokenIdentity {
    sid_units: Vec<u16>,
    session_id: u32,
    auth_id: u64,
}

unsafe fn query_effective_token_identity() -> Result<EffectiveTokenIdentity, u32> {
    let mut token: HANDLE = null_mut();
    if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &mut token) == FALSE
        && OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == FALSE
    {
        return Err(teb::last_error());
    }
    struct TokenGuard(HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = TokenGuard(token);

    let mut session_id: u32 = 0;
    let mut ret_len: u32 = 0;
    if GetTokenInformation(
        token,
        TOKEN_SESSION_ID,
        (&mut session_id as *mut u32).cast::<u8>(),
        4,
        &mut ret_len,
    ) == FALSE
    {
        return Err(teb::last_error());
    }

    let mut stats = [0u8; 56];
    let mut stats_len: u32 = 0;
    if GetTokenInformation(
        token,
        TOKEN_STATISTICS,
        stats.as_mut_ptr(),
        stats.len() as u32,
        &mut stats_len,
    ) == FALSE
        || stats_len < 16
    {
        return Err(teb::last_error());
    }
    let auth_id = u64::from_le_bytes(stats[8..16].try_into().unwrap());

    let mut user_len: u32 = 0;
    if GetTokenInformation(token, TOKEN_USER, null_mut(), 0, &mut user_len) == FALSE {
        let err = teb::last_error();
        if err != ERROR_INSUFFICIENT_BUFFER || user_len < 16 {
            return Err(err);
        }
    }
    let mut user_buf = vec![0u8; user_len as usize];
    let mut user_ret: u32 = 0;
    if GetTokenInformation(
        token,
        TOKEN_USER,
        user_buf.as_mut_ptr(),
        user_len,
        &mut user_ret,
    ) == FALSE
        || user_buf.len() < 8
    {
        return Err(teb::last_error());
    }
    let sid_ptr = usize::from_le_bytes(user_buf[0..8].try_into().unwrap()) as *const u8;
    if sid_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut sid_w: LPWSTR = null_mut();
    if ConvertSidToStringSidW(sid_ptr, &mut sid_w) == FALSE || sid_w.is_null() {
        return Err(teb::last_error());
    }
    let sid_units = read_guest_wide_units(sid_w.cast_const(), MAX_SID_STR_UNITS);
    let _ = LocalFree(sid_w.cast());
    let sid_units = sid_units?;

    Ok(EffectiveTokenIdentity {
        sid_units,
        session_id,
        auth_id,
    })
}

unsafe fn fail_user_service_query(service_name_len: *mut u32, code: u32) -> u32 {
    let _ = write_guest_u32(service_name_len, USER_SERVICE_NAME_MIN_CCH);
    code
}

unsafe fn query_guest_service_type(template_units: &[u16]) -> Result<u32, u32> {
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return Err(teb::last_error());
    }
    struct ScGuard(HANDLE);
    impl Drop for ScGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
    let _scm_guard = ScGuard(scm);

    let mut template_z = Vec::with_capacity(template_units.len() + 1);
    template_z.extend_from_slice(template_units);
    template_z.push(0);

    let svc = OpenServiceW(scm, template_z.as_ptr(), SERVICE_QUERY_CONFIG);
    if svc.is_null() {
        return Err(teb::last_error());
    }
    let _svc_guard = ScGuard(svc);

    let mut needed: u32 = 0;
    if QueryServiceConfigW(svc, null_mut(), 0, &mut needed) == FALSE {
        let err = teb::last_error();
        if err != ERROR_INSUFFICIENT_BUFFER || needed < 64 {
            return Err(err);
        }
    }
    let mut cfg_buf = vec![0u8; needed as usize];
    let mut out_needed: u32 = 0;
    if QueryServiceConfigW(svc, cfg_buf.as_mut_ptr(), needed, &mut out_needed) == FALSE
        || cfg_buf.len() < 4
    {
        return Err(teb::last_error());
    }
    Ok(u32::from_le_bytes(cfg_buf[0..4].try_into().unwrap()))
}

unsafe fn resolve_user_service_name(
    template_units: &[u16],
    sid_units: &[u16],
    session_id: u32,
    service_name: LPWSTR,
    cap: u32,
    service_name_len: *mut u32,
) -> u32 {
    let mut sid_z = Vec::with_capacity(sid_units.len() + 1);
    sid_z.extend_from_slice(sid_units);
    sid_z.push(0);
    let mut parsed_sid: *mut c_void = null_mut();
    if ConvertStringSidToSidW(sid_z.as_ptr(), &mut parsed_sid) == FALSE || parsed_sid.is_null() {
        return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
    }
    let _ = LocalFree(parsed_sid);

    let service_type = match query_guest_service_type(template_units) {
        Ok(ty) => ty,
        Err(code) => return fail_user_service_query(service_name_len, code),
    };
    if (service_type & SERVICE_USER_SERVICE) == 0
        || (service_type & SERVICE_USERSERVICE_INSTANCE) != 0
    {
        return fail_user_service_query(service_name_len, ERROR_SERVICE_DOES_NOT_EXIST);
    }

    let identity = match query_effective_token_identity() {
        Ok(id) => id,
        Err(code) => return fail_user_service_query(service_name_len, code),
    };
    if session_id != identity.session_id
        || !wide_eq_ascii_case(sid_units, &identity.sid_units)
        || identity.auth_id == 0
    {
        return fail_user_service_query(service_name_len, ERROR_SERVICE_DOES_NOT_EXIST);
    }

    let formatted = format_user_service_units(template_units, identity.auth_id);
    let Ok(needed_cch) = u32::try_from(formatted.len() + 1) else {
        return fail_user_service_query(service_name_len, ERROR_INVALID_NAME);
    };
    if needed_cch > USER_SERVICE_NAME_MIN_CCH {
        return fail_user_service_query(service_name_len, ERROR_INVALID_NAME);
    }

    if cap < needed_cch {
        let _ = write_guest_u32(service_name_len, needed_cch);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    if let Err(code) = write_guest_wide_z(service_name, &formatted) {
        return fail_user_service_query(service_name_len, code);
    }
    let _ = write_guest_u32(service_name_len, needed_cch);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported sechost.dll entry points
// ---------------------------------------------------------------------------

/// `sechost.dll!CreateServiceEx` (ord `#1046`, RVA `0x49c10`).
pub unsafe extern "win64" fn CreateServiceEx(
    h_sc_manager: HANDLE,
    service_name: LPCWSTR,
    display_name: LPCWSTR,
    desired_access: u32,
    service_type: u32,
    start_type: u32,
    error_control: u32,
    binary_path: LPCWSTR,
    load_order_group: LPCWSTR,
    tag_id: *mut u32,
    dependencies: LPCWSTR,
    service_start_name: LPCWSTR,
    password: LPCWSTR,
    create_info: *const u8,
) -> HANDLE {
    if !create_info.is_null() {
        let mut hdr = [0u8; 4];
        if memory::read_guest_io_bytes(create_info, &mut hdr).is_err() {
            teb::set_last_error(ERROR_NOACCESS);
            return null_mut();
        }
        if hdr[0] != 1 {
            teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let arch = u16::from_le_bytes([hdr[2], hdr[3]]);
        if !matches!(
            arch,
            IMAGE_FILE_MACHINE_UNKNOWN | IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_AMD64
        ) {
            teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
    }

    if (service_type & !SERVICE_TYPE_KNOWN_MASK) != 0 || start_type > 4 || error_control > 3 {
        teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }

    let svc_name = match read_guest_wide_units(service_name, MAX_SERVICE_NAME_UNITS) {
        Ok(units) if units.is_empty() => {
            teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        Ok(mut units) => {
            units.push(0);
            units
        }
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            teb::set_last_error(ERROR_INVALID_NAME);
            return null_mut();
        }
        Err(code) => {
            teb::set_last_error(code);
            return null_mut();
        }
    };

    let disp_name = match read_guest_wide_z_opt(display_name, MAX_SERVICE_NAME_UNITS) {
        Ok(v) => v,
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            teb::set_last_error(ERROR_INVALID_NAME);
            return null_mut();
        }
        Err(code) => {
            teb::set_last_error(code);
            return null_mut();
        }
    };

    let bin_path = match read_guest_wide_z_opt(binary_path, MAX_PATH_UNITS) {
        Ok(v) => v,
        Err(code) => {
            teb::set_last_error(code);
            return null_mut();
        }
    };

    let load_group = match read_guest_wide_z_opt(load_order_group, MAX_SERVICE_NAME_UNITS) {
        Ok(v) => v,
        Err(code) => {
            teb::set_last_error(code);
            return null_mut();
        }
    };

    if !tag_id.is_null() {
        if !memory::guest_io_accessible(tag_id as usize, 4, true) {
            teb::set_last_error(ERROR_NOACCESS);
            return null_mut();
        }
        if load_group.as_ref().is_none_or(|g| g.len() <= 1) {
            teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
    }

    let deps = match read_guest_multi_wide_opt(dependencies, MAX_DEPS_UNITS) {
        Ok(v) => v,
        Err(code) => {
            teb::set_last_error(code);
            return null_mut();
        }
    };

    // Never silently substitute the default service identity for an explicit one.
    if !service_start_name.is_null() || !password.is_null() {
        teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }

    // Account and password material are never retained or inspected in guest SCM.
    CreateServiceW(
        h_sc_manager,
        svc_name.as_ptr(),
        disp_name.as_ref().map_or(null(), |v| v.as_ptr()),
        desired_access,
        service_type,
        start_type,
        error_control,
        bin_path.as_ref().map_or(null(), |v| v.as_ptr()),
        load_group.as_ref().map_or(null(), |v| v.as_ptr()),
        tag_id,
        deps.as_ref().map_or(null(), |v| v.as_ptr()),
        null(),
        null(),
    )
}

/// `sechost.dll!I_ScRpcBindA` (ord `#1136`, RVA `0x4c990` -> `0x4c9d0`).
pub unsafe extern "win64" fn I_ScRpcBindA(machine_name: LPCSTR) -> HANDLE {
    if !machine_name.is_null() {
        return null_mut();
    }
    bind_local_scm()
}

/// `sechost.dll!I_ScRpcBindW` (ord `#1137`, RVA `0x4c9a0` -> `0x4c000`).
pub unsafe extern "win64" fn I_ScRpcBindW(machine_name: LPCWSTR) -> HANDLE {
    if !machine_name.is_null() {
        let Ok(units) = read_guest_wide_units(machine_name, MAX_MACHINE_UNITS) else {
            return null_mut();
        };
        let Ok(name) = String::from_utf16(&units) else {
            return null_mut();
        };
        if !is_local_scm_machine(&name) {
            return null_mut();
        }
    }
    bind_local_scm()
}

/// `sechost.dll!QueryUserServiceNameForContext` (ord `#1217`, RVA `0x4b460`).
pub unsafe extern "win64" fn QueryUserServiceNameForContext(
    template_service_name: LPCWSTR,
    context: u64,
    service_name: LPWSTR,
    service_name_len: *mut u32,
) -> u32 {
    if template_service_name.is_null() || context == 0 || service_name_len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = match read_guest_u32(service_name_len) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !memory::guest_io_accessible(service_name_len as usize, 4, true) {
        return ERROR_NOACCESS;
    }

    if service_name.is_null() {
        if cap != 0 {
            return ERROR_INVALID_PARAMETER;
        }
        let _ = write_guest_u32(service_name_len, USER_SERVICE_NAME_MIN_CCH);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if cap < USER_SERVICE_NAME_MIN_CCH {
        let _ = write_guest_u32(service_name_len, USER_SERVICE_NAME_MIN_CCH);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    let template_units = match read_guest_wide_units(template_service_name, MAX_PATH_UNITS) {
        Ok(units) => units,
        Err(code) => return code,
    };
    let formatted = format_user_service_units(&template_units, context);
    let total_cch = formatted.len() + 1;
    if total_cch > USER_SERVICE_NAME_MIN_CCH as usize {
        return ERROR_INSUFFICIENT_BUFFER;
    }

    if let Err(code) = write_guest_wide_z(service_name, &formatted) {
        return code;
    }
    let _ = write_guest_u32(service_name_len, total_cch as u32);
    ERROR_SUCCESS
}

/// `sechost.dll!QueryUserServiceName` (ord `#1216`, RVA `0xe100`).
pub unsafe extern "win64" fn QueryUserServiceName(
    template_service_name: LPCWSTR,
    user_sid_string: LPCWSTR,
    session_id: u32,
    service_name: LPWSTR,
    service_name_len: *mut u32,
) -> u32 {
    if service_name_len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = match read_guest_u32(service_name_len) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !memory::guest_io_accessible(service_name_len as usize, 4, true) {
        return ERROR_NOACCESS;
    }
    if template_service_name.is_null()
        || user_sid_string.is_null()
        || (service_name.is_null() && cap != 0)
    {
        return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
    }

    let template_units = match read_guest_wide_units(template_service_name, MAX_SERVICE_NAME_UNITS)
    {
        Ok(units) if units.is_empty() => {
            return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
        }
        Ok(units) => units,
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            return fail_user_service_query(service_name_len, ERROR_INVALID_NAME);
        }
        Err(code) => return fail_user_service_query(service_name_len, code),
    };

    let sid_units = match read_guest_wide_units(user_sid_string, MAX_SID_STR_UNITS) {
        Ok(units) if units.is_empty() => {
            return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
        }
        Ok(units) => units,
        Err(code) => return fail_user_service_query(service_name_len, code),
    };

    resolve_user_service_name(
        &template_units,
        &sid_units,
        session_id,
        service_name,
        cap,
        service_name_len,
    )
}

/// `sechost.dll!QueryLocalUserServiceName` (ord `#1205`, RVA `0x4aab0`).
pub unsafe extern "win64" fn QueryLocalUserServiceName(
    template_service_name: LPCWSTR,
    service_name: LPWSTR,
    service_name_len: *mut u32,
) -> u32 {
    if service_name_len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = match read_guest_u32(service_name_len) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !memory::guest_io_accessible(service_name_len as usize, 4, true) {
        return ERROR_NOACCESS;
    }
    if template_service_name.is_null() || (service_name.is_null() && cap != 0) {
        return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
    }

    let template_units = match read_guest_wide_units(template_service_name, MAX_SERVICE_NAME_UNITS)
    {
        Ok(units) if units.is_empty() => {
            return fail_user_service_query(service_name_len, ERROR_INVALID_PARAMETER);
        }
        Ok(units) => units,
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            return fail_user_service_query(service_name_len, ERROR_INVALID_NAME);
        }
        Err(code) => return fail_user_service_query(service_name_len, code),
    };

    let identity = match query_effective_token_identity() {
        Ok(id) => id,
        Err(code) => return fail_user_service_query(service_name_len, code),
    };

    resolve_user_service_name(
        &template_units,
        &identity.sid_units,
        identity.session_id,
        service_name,
        cap,
        service_name_len,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::DeleteService;
    use crate::misc::rpcrt4::{
        RpcBindingFree, RpcBindingInqAuthInfoExW, RpcBindingToStringBindingW,
    };
    use crate::types::err::ERROR_INVALID_HANDLE;

    const ERROR_SERVICE_EXISTS: u32 = 1073;
    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
    const SERVICE_USER_OWN_PROCESS: u32 = 0x0000_0050;

    fn read_wide_slice_z(buf: &[u8]) -> String {
        let mut units = Vec::new();
        for chunk in buf.chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn create_service_ex_validates_create_info_and_registers_in_guest_scm() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), 0x000F_003F);
            assert!(!scm.is_null());

            let name = wide_z("Sc54CreateExSvc");
            let disp = wide_z("SC54 CreateEx Display");
            let path = wide_z("C:\\Local\\sc54.exe");
            let deps: Vec<u16> = "DepA\0DepB\0\0".encode_utf16().collect();

            // Invalid create_info revision (!= 1) rejected before SCM creation.
            let bad_rev: [u8; 4] = [2, 0, 0, 0];
            assert!(CreateServiceEx(
                scm,
                name.as_ptr(),
                disp.as_ptr(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                deps.as_ptr(),
                null(),
                null(),
                bad_rev.as_ptr(),
            )
            .is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);

            // Unsupported machine architecture rejected.
            let bad_arch: [u8; 4] = [1, 0, 0x34, 0x12];
            assert!(CreateServiceEx(
                scm,
                name.as_ptr(),
                disp.as_ptr(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                bad_arch.as_ptr(),
            )
            .is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);

            // Unaligned valid WOW64 i386 create_info creates a live guest service.
            let mut wow_raw = [0u8; 5];
            wow_raw[1..5].copy_from_slice(&[1, 0, 0x4C, 0x01]);
            let svc = CreateServiceEx(
                scm,
                name.as_ptr(),
                disp.as_ptr(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                deps.as_ptr(),
                null(),
                null(),
                wow_raw.as_ptr().add(1),
            );
            assert!(!svc.is_null());

            // Duplicate creation fails with ERROR_SERVICE_EXISTS.
            assert!(CreateServiceEx(
                scm,
                name.as_ptr(),
                disp.as_ptr(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            )
            .is_null());
            assert_eq!(teb::last_error(), ERROR_SERVICE_EXISTS);

            // Service is visible via OpenServiceW + QueryServiceConfigW.
            let opened = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_CONFIG);
            assert!(!opened.is_null());
            let mut needed = 0u32;
            assert_eq!(QueryServiceConfigW(opened, null_mut(), 0, &mut needed), FALSE);
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut cfg = vec![0u8; needed as usize];
            assert_eq!(
                QueryServiceConfigW(opened, cfg.as_mut_ptr(), needed, &mut needed),
                TRUE
            );
            assert_eq!(
                u32::from_le_bytes(cfg[0..4].try_into().unwrap()),
                SERVICE_WIN32_OWN_PROCESS
            );
            assert_eq!(CloseServiceHandle(opened), TRUE);

            // Invalid SCM handle fails with ERROR_INVALID_HANDLE.
            let other = wide_z("Sc54BadScm");
            assert!(CreateServiceEx(
                null_mut(),
                other.as_ptr(),
                null(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            )
            .is_null());
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);

            assert_eq!(DeleteService(svc), TRUE);
            assert_eq!(CloseServiceHandle(svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }

    #[test]
    fn rpc_bind_a_and_w_produce_local_ntsvcs_binding_and_reject_remote() {
        unsafe {
            // I_ScRpcBindA rejects any non-NULL machine name (retail 0x18004c9da).
            assert!(I_ScRpcBindA(b"localhost\0".as_ptr()).is_null());
            assert!(I_ScRpcBindA(b"\0".as_ptr()).is_null());

            // I_ScRpcBindA(NULL) returns a valid local ncalrpc:[ntsvcs] binding.
            let h_a = I_ScRpcBindA(null());
            assert!(!h_a.is_null());
            let mut sb: *mut u16 = null_mut();
            assert_eq!(RpcBindingToStringBindingW(h_a as usize, &mut sb), 0);
            assert!(!sb.is_null());
            assert_eq!(crate::strings::from_wide(sb), "ncalrpc:[ntsvcs]");
            assert_eq!(RpcStringFreeW(&mut sb), 0);

            let mut level = 0u32;
            let mut authn = 0u32;
            let mut authz = 0u32;
            let mut qos = [0u32; 4];
            assert_eq!(
                RpcBindingInqAuthInfoExW(
                    h_a as usize,
                    null_mut(),
                    &mut level,
                    &mut authn,
                    null_mut(),
                    &mut authz,
                    1,
                    qos.as_mut_ptr().cast(),
                ),
                0
            );
            assert_eq!(level, RPC_C_AUTHN_LEVEL_PKT_PRIVACY);
            assert_eq!(authn, RPC_C_AUTHN_WINNT);
            assert_eq!(qos, [1, 1, 1, 3]);
            let mut slot = h_a as usize;
            assert_eq!(RpcBindingFree(&mut slot), 0);
            assert_eq!(slot, 0);

            // I_ScRpcBindW accepts NULL, empty, ".", "localhost", "\\\\localhost", local name.
            for local in ["", ".", "localhost", "\\\\localhost", "\\\\."] {
                let w = wide_z(local);
                let h = I_ScRpcBindW(w.as_ptr());
                assert!(!h.is_null(), "expected local bind for {local:?}");
                let mut s = h as usize;
                assert_eq!(RpcBindingFree(&mut s), 0);
            }
            let h_null = I_ScRpcBindW(null());
            assert!(!h_null.is_null());
            let mut s_null = h_null as usize;
            assert_eq!(RpcBindingFree(&mut s_null), 0);

            // Bare "\\\\" and remote machine names are rejected without network I/O.
            for bad in ["\\\\", "remote-host.invalid", "\\\\remote-host"] {
                let w = wide_z(bad);
                assert!(I_ScRpcBindW(w.as_ptr()).is_null(), "expected null for {bad:?}");
            }
        }
    }

    #[test]
    fn query_user_service_name_for_context_enforces_retail_sizing_and_format() {
        unsafe {
            let tmpl = wide_z("Sc54CtxSvc");
            let mut len = 0u32;
            assert_eq!(
                QueryUserServiceNameForContext(null(), 1, null_mut(), &mut len),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                QueryUserServiceNameForContext(tmpl.as_ptr(), 0, null_mut(), &mut len),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                QueryUserServiceNameForContext(tmpl.as_ptr(), 1, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // NULL buffer with non-zero length -> ERROR_INVALID_PARAMETER.
            len = 5;
            assert_eq!(
                QueryUserServiceNameForContext(tmpl.as_ptr(), 0x1a2b, null_mut(), &mut len),
                ERROR_INVALID_PARAMETER
            );

            // NULL buffer with zero length -> ERROR_INSUFFICIENT_BUFFER, *len = 257.
            len = 0;
            assert_eq!(
                QueryUserServiceNameForContext(tmpl.as_ptr(), 0x1a2b, null_mut(), &mut len),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len, USER_SERVICE_NAME_MIN_CCH);

            // Buffer smaller than 257 -> ERROR_INSUFFICIENT_BUFFER, *len = 257.
            let mut small = [0u16; 256];
            len = 256;
            assert_eq!(
                QueryUserServiceNameForContext(tmpl.as_ptr(), 0x1a2b, small.as_mut_ptr(), &mut len),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len, USER_SERVICE_NAME_MIN_CCH);

            // Unaligned buffer (>= 257 WCHARs) & unaligned length output.
            let mut raw_out = vec![0u8; 257 * 2 + 3];
            let mut raw_len = [0u8; 7];
            raw_len[1..5].copy_from_slice(&257u32.to_le_bytes());
            assert_eq!(
                QueryUserServiceNameForContext(
                    tmpl.as_ptr(),
                    0x1a2b_3c4d_5eu64,
                    raw_out.as_mut_ptr().add(1).cast(),
                    raw_len.as_mut_ptr().add(1).cast(),
                ),
                ERROR_SUCCESS
            );
            let out_len = u32::from_le_bytes(raw_len[1..5].try_into().unwrap());
            let expected = "Sc54CtxSvc_1a2b3c4d5e";
            assert_eq!(out_len as usize, expected.len() + 1);
            assert_eq!(read_wide_slice_z(&raw_out[1..]), expected);
        }
    }

    #[test]
    fn query_user_and_local_user_service_name_resolve_guest_user_templates() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), 0x000F_003F);
            assert!(!scm.is_null());

            let tmpl = wide_z("Sc54UserTmpl");
            let regular = wide_z("Sc54RegularSvc");
            let path = wide_z("C:\\Local\\sc54user.exe");

            let user_svc = CreateServiceEx(
                scm,
                tmpl.as_ptr(),
                tmpl.as_ptr(),
                0x000F_01FF,
                SERVICE_USER_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            );
            assert!(!user_svc.is_null());

            let reg_svc = CreateServiceEx(
                scm,
                regular.as_ptr(),
                regular.as_ptr(),
                0x000F_01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            );
            assert!(!reg_svc.is_null());

            let id = query_effective_token_identity().unwrap();
            let expected = format!("Sc54UserTmpl_{:x}", id.auth_id);
            let mut sid_z = id.sid_units.clone();
            sid_z.push(0);

            // Sizing probe on QueryLocalUserServiceName returns exact needed cch.
            let mut len = 0u32;
            assert_eq!(
                QueryLocalUserServiceName(tmpl.as_ptr(), null_mut(), &mut len),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len as usize, expected.len() + 1);

            // QueryLocalUserServiceName succeeds with exact buffer into unaligned storage.
            let mut out_raw = vec![0u8; (len as usize) * 2 + 2];
            assert_eq!(
                QueryLocalUserServiceName(
                    tmpl.as_ptr(),
                    out_raw.as_mut_ptr().add(1).cast(),
                    &mut len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_slice_z(&out_raw[1..]), expected);

            // QueryUserServiceName with matching SID + session returns identical name.
            let mut len2 = 0u32;
            assert_eq!(
                QueryUserServiceName(tmpl.as_ptr(), sid_z.as_ptr(), id.session_id, null_mut(), &mut len2),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len2 as usize, expected.len() + 1);
            let mut out2 = vec![0u16; len2 as usize];
            assert_eq!(
                QueryUserServiceName(
                    tmpl.as_ptr(),
                    sid_z.as_ptr(),
                    id.session_id,
                    out2.as_mut_ptr(),
                    &mut len2
                ),
                ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(out2.as_ptr()), expected);

            // Mismatched session, non-user service, missing service -> ERROR_SERVICE_DOES_NOT_EXIST + len=257.
            let mut err_len = 0u32;
            assert_eq!(
                QueryUserServiceName(
                    tmpl.as_ptr(),
                    sid_z.as_ptr(),
                    id.session_id.wrapping_add(99),
                    null_mut(),
                    &mut err_len
                ),
                ERROR_SERVICE_DOES_NOT_EXIST
            );
            assert_eq!(err_len, USER_SERVICE_NAME_MIN_CCH);

            err_len = 0;
            assert_eq!(
                QueryLocalUserServiceName(regular.as_ptr(), null_mut(), &mut err_len),
                ERROR_SERVICE_DOES_NOT_EXIST
            );
            assert_eq!(err_len, USER_SERVICE_NAME_MIN_CCH);

            let missing = wide_z("Sc54MissingSvc");
            err_len = 0;
            assert_eq!(
                QueryLocalUserServiceName(missing.as_ptr(), null_mut(), &mut err_len),
                ERROR_SERVICE_DOES_NOT_EXIST
            );
            assert_eq!(err_len, USER_SERVICE_NAME_MIN_CCH);

            // Malformed SID rejected with ERROR_INVALID_PARAMETER.
            let bad_sid = wide_z("not-a-sid");
            err_len = 0;
            assert_eq!(
                QueryUserServiceName(
                    tmpl.as_ptr(),
                    bad_sid.as_ptr(),
                    id.session_id,
                    null_mut(),
                    &mut err_len
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(err_len, USER_SERVICE_NAME_MIN_CCH);

            assert_eq!(DeleteService(reg_svc), TRUE);
            assert_eq!(CloseServiceHandle(reg_svc), TRUE);
            assert_eq!(DeleteService(user_svc), TRUE);
            assert_eq!(CloseServiceHandle(user_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }
}
