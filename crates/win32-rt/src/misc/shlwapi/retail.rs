//! Verified retail x64 SHLWAPI ordinal-only exports:
//! - `#288` `IUnknown_CPContainerInvokeIndirect`
//! - `#407` `AssocMakeProgid`
//! - `#409` `AssocMakeApplicationByKeyW`
//! - `#410` `AssocMakeApplicationByKeyA`
//! - `#546` `IUnknown_DoContextMenuPopup`
//!
//! ABI and behavioral contracts verified against Microsoft x64 `shlwapi.dll`
//! disassembly and exact PDB RVA map (`#288` RVA `0x7980`, `#407` RVA `0x1eb00`,
//! `#409` RVA `0x1e850`, `#410` RVA `0x1e790`, `#546` RVA `0x226d0`) and
//! Wine 12 `dlls/shlwapi/shlwapi.spec` (`-noname` ordinal-only slots).
//!
//! Strictly guest-local: operates only on guest COM objects, guest registry
//! (`HKCU`/`HKLM`), guest environment variables, and guest VFS paths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::assoc::{AssocCreate, AssocQueryStringW};
use super::paths::PathIsLFNFileSpecW;
use super::wine_com::{query, valid_buffer, valid_table};
use crate::advapi32 as reg;
use crate::com::{self, guid, ComPtr, Guid};
use crate::kernel32::process::GetEnvironmentVariableW;
use crate::misc::shcore::{
    IUnknown_QueryService, SHCopyKeyW, SHDeleteKeyW, SHGetValueW, SHSetValueW,
};
use crate::misc::shell32::PathFileExistsW;
use crate::strings::{decode_cp, to_wide_z, wlower};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, LPCSTR, LPCWSTR, LPVOID, S_OK,
};
use std::mem::size_of;
use std::ptr::{null, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const HR_NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as i32;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;

const KEY_WRITE: u32 = 0x0002_0006;
const KEY_READ: u32 = 0x0002_0019;
const KEY_READ_WRITE: u32 = 0x0002_001f;
const KEY_ALL_ACCESS_DELETE: u32 = 0x0003_001f;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const IPFL_USECALLBACK: u32 = 0x0000_0001;
const IPFL_USEDEFAULTS: u32 = 0x0000_0002;
const DISPATCH_METHOD: u16 = 1;

const ASSOCMAKEF_VERIFY: u32 = 0x0000_0040;
const ASSOCMAKEF_EXPAND: u32 = 0x0000_0200;
const ASSOCMAKEF_SUBST: u32 = 0x0000_0400;

const ASSOCF_OPEN_BYEXENAME: u32 = 0x0000_0002;
const ASSOCSTR_COMMAND: u32 = 1;
const ASSOCSTR_EXECUTABLE: u32 = 2;
const ASSOCSTR_FRIENDLYAPPNAME: u32 = 4;

const MAX_ASSOC_STR: usize = 4096;
const MAX_MULTI_UNITS: usize = 32768;

const CLSID_QUERY_ASSOCIATIONS: Guid = guid("a07034fd-6caa-4954-ac3f-97a27216f98a");
const IID_IQUERY_ASSOCIATIONS: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");
const IID_ICONTEXTMENUSITE: Guid = guid("0811aebe-0b87-4c54-9e72-548cf649016b");
static IID_NULL: Guid = Guid::ZERO;

const SUBST_ENV_VARS: [&str; 5] = [
    "USERPROFILE",
    "ProgramFiles",
    "SystemRoot",
    "SystemDrive",
    "windir",
];

/// Packed `SHINVOKEPARAMS` layout verified from retail x64 `#288` (`0x7980`,
/// helper `0x7c20`): fields from `pdispparams` (`0x16`) onward are 2-byte
/// packed (total size `0x3e` = 62 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(super) struct ShInvokeParams {
    pub flags: u32,
    pub dispid: i32,
    pub piid: *const Guid,
    pub lcid: u32,
    pub w_flags: u16,
    pub pdispparams: *mut DispParams,
    pub pvar_result: LPVOID,
    pub pexcepinfo: LPVOID,
    pub pu_arg_err: *mut u32,
    pub callback: usize,
}
const _: () = assert!(size_of::<ShInvokeParams>() == 0x3e);

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct DispParams {
    pub rgvarg: LPVOID,
    pub rgdispid_named_args: *mut i32,
    pub c_args: u32,
    pub c_named_args: u32,
}
const _: () = assert!(size_of::<DispParams>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct ConnectData {
    punk: LPVOID,
    cookie: u32,
    _pad: u32,
}
const _: () = assert!(size_of::<ConnectData>() == 16);

/// Retail x64 `ASSOCPROGID` layout verified from `#407` (`0x1eb00`).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AssocProgid {
    pub cb_size: u32,
    pub _pad: u32,
    pub psz_progid: LPCWSTR,
    pub psz_friendly_doc_name: LPCWSTR,
    pub psz_default_icon: LPCWSTR,
    pub p_verbs: *const AssocShell,
    pub psz_extensions: LPCWSTR,
}
const _: () = assert!(size_of::<AssocProgid>() == 0x30);

/// Retail x64 `ASSOCSHELL` / verb table header verified from `#407`/`#408` (`0x1ed80`).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AssocShell {
    pub rg_verbs: *const AssocVerb,
    pub c_verbs: u32,
    pub i_default: u32,
}
const _: () = assert!(size_of::<AssocShell>() == 0x10);

/// Retail x64 `ASSOCVERB` entry verified from `#408` (`0x1eddd`: stride `0x30` = 48 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AssocVerb {
    pub psz_verb: LPCWSTR,
    pub psz_friendly_name: LPCWSTR,
    pub reserved_or_flags: usize,
    pub psz_application: LPCWSTR,
    pub psz_params: LPCWSTR,
    pub reserved2: usize,
}
const _: () = assert!(size_of::<AssocVerb>() == 0x30);

struct RegKey(HANDLE);

impl RegKey {
    fn raw(&self) -> HANDLE {
        self.0
    }

    fn into_raw(self) -> HANDLE {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                reg::RegCloseKey(self.0);
            }
        }
    }
}

struct RestoreDispParams {
    pinv: *mut ShInvokeParams,
    temp_ptr: *mut DispParams,
    active: bool,
}

impl Drop for RestoreDispParams {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                if valid_buffer(self.pinv, size_of::<ShInvokeParams>(), true) {
                    let mut current = self.pinv.read_unaligned();
                    let cur_dp = current.pdispparams;
                    if cur_dp == self.temp_ptr {
                        current.pdispparams = null_mut();
                        self.pinv.write_unaligned(current);
                    }
                }
            }
        }
    }
}

#[inline]
fn hr_from_win32(status: u32) -> HRESULT {
    if status == 0 {
        S_OK
    } else {
        (0x8007_0000 | (status & 0xffff)) as HRESULT
    }
}

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut units = Vec::new();
    for i in 0..=max_units {
        let cell = ptr.wrapping_add(i);
        if !valid_buffer(cell, size_of::<u16>(), false) {
            return Err(E_POINTER);
        }
        let u = cell.read_unaligned();
        if u == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        if i == max_units {
            return Err(E_INVALIDARG);
        }
        units.push(u);
    }
    Err(E_INVALIDARG)
}

unsafe fn read_wide_opt_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_wide_checked(ptr, max_units).map(Some)
    }
}

unsafe fn read_ansi_checked(ptr: LPCSTR, max_bytes: usize) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut bytes = Vec::new();
    for i in 0..=max_bytes {
        let cell = ptr.wrapping_add(i);
        if !valid_buffer(cell, 1, false) {
            return Err(E_POINTER);
        }
        let b = cell.read_unaligned();
        if b == 0 {
            return Ok(bytes);
        }
        if i == max_bytes {
            return Err(E_INVALIDARG);
        }
        bytes.push(b);
    }
    Err(E_INVALIDARG)
}

unsafe fn read_multi_wide_checked(ptr: LPCWSTR) -> Result<Vec<String>, HRESULT> {
    let mut list = Vec::new();
    let mut offset = 0usize;
    loop {
        if offset >= MAX_MULTI_UNITS {
            return Err(E_INVALIDARG);
        }
        let first = ptr.wrapping_add(offset);
        if !valid_buffer(first, size_of::<u16>(), false) {
            return Err(E_POINTER);
        }
        if first.read_unaligned() == 0 {
            break;
        }
        let mut units = Vec::new();
        loop {
            if offset >= MAX_MULTI_UNITS {
                return Err(E_INVALIDARG);
            }
            let cell = ptr.wrapping_add(offset);
            if !valid_buffer(cell, size_of::<u16>(), false) {
                return Err(E_POINTER);
            }
            let u = cell.read_unaligned();
            offset += 1;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        list.push(String::from_utf16_lossy(&units));
    }
    Ok(list)
}

fn valid_subkey_component(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.contains(['\\', '/', '\0'])
        && name.encode_utf16().count() <= 255
}

fn path_file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn has_extension(file_name: &str) -> bool {
    file_name.rfind('.').is_some()
}

/// Replicates retail `0x18001dd20` whitespace trimming on UTF-16 code units:
/// strips leading and trailing characters `<= 0x20`, preserving a single space
/// when an all-space string began with `0x20`.
fn trim_command_exe(input: &str) -> String {
    let units: Vec<u16> = input.encode_utf16().collect();
    let first = units.first().copied().unwrap_or(0);
    let mut start = 0usize;
    while start < units.len() && units[start] <= 0x20 {
        start += 1;
    }
    let mut end = units.len();
    while end > start && units[end - 1] <= 0x20 {
        end -= 1;
    }
    if start == end && first == 0x20 {
        return " ".to_string();
    }
    String::from_utf16_lossy(&units[start..end])
}

/// Replicates retail `0x18001e348` + `0x18001e600` command-line formatting for
/// `AssocMakeProgid` verb registration.
unsafe fn format_assoc_command(flags: u32, app: &str, params: Option<&str>) -> (String, u32) {
    let params_str = match params {
        Some(p) if !p.is_empty() => p,
        _ => "\"%1\"",
    };
    let mut eff_flags = flags;
    let mut exe = app.to_string();

    let already_quoted = exe.len() >= 2 && exe.starts_with('"') && exe.ends_with('"');
    let need_quote = if already_quoted {
        false
    } else {
        let wide = to_wide_z(&exe);
        PathIsLFNFileSpecW(wide.as_ptr()) != FALSE
    };

    if (eff_flags & ASSOCMAKEF_SUBST) != 0 {
        let exe_units: Vec<u16> = exe.encode_utf16().collect();
        let mut env_buf = [0u16; 260];
        for var_name in SUBST_ENV_VARS {
            let var_w = to_wide_z(var_name);
            let len =
                GetEnvironmentVariableW(var_w.as_ptr(), env_buf.as_mut_ptr(), env_buf.len() as u32)
                    as usize;
            if len == 0 || len >= env_buf.len() || exe_units.len() < len {
                continue;
            }
            let prefix_matches = exe_units[..len]
                .iter()
                .zip(&env_buf[..len])
                .all(|(&a, &b)| wlower(a) == wlower(b));
            if prefix_matches {
                let tail = String::from_utf16_lossy(&exe_units[len..]);
                exe = format!("%{var_name}%{tail}");
                eff_flags |= ASSOCMAKEF_EXPAND;
                break;
            }
        }
    }

    exe = trim_command_exe(&exe);
    if need_quote && exe.contains(' ') && !(exe.starts_with('"') && exe.ends_with('"')) {
        exe = format!("\"{exe}\"");
    }

    let command = format!("{exe} {params_str}");
    let reg_type = if (eff_flags & ASSOCMAKEF_EXPAND) != 0 {
        REG_EXPAND_SZ
    } else {
        REG_SZ
    };
    (command, reg_type)
}

unsafe fn open_or_create_subkey(
    parent: HANDLE,
    subkey: &str,
    sam: u32,
    create: bool,
) -> Result<RegKey, HRESULT> {
    if parent.is_null() {
        return Err(HR_NO_ASSOCIATION);
    }
    let sub_w = to_wide_z(subkey);
    let mut out = null_mut();
    let status = if create {
        reg::RegCreateKeyExW(
            parent,
            sub_w.as_ptr(),
            0,
            null_mut(),
            0,
            sam,
            null_mut(),
            &mut out,
            null_mut(),
        )
    } else {
        reg::RegOpenKeyExW(parent, sub_w.as_ptr(), 0, sam, &mut out)
    };
    if status != 0 {
        Err(hr_from_win32(status))
    } else {
        Ok(RegKey(out))
    }
}

unsafe fn set_reg_string(key: HANDLE, sub: Option<&str>, value: &str, reg_type: u32) -> u32 {
    let sub_w = sub.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let data = to_wide_z(value);
    SHSetValueW(
        key,
        sub_ptr,
        null(),
        reg_type,
        data.as_ptr().cast(),
        (data.len() * size_of::<u16>()) as u32,
    )
}

struct ParsedVerb {
    name: Option<String>,
    friendly_name: Option<String>,
    application: Option<String>,
    params: Option<String>,
}

struct ParsedShell {
    verbs: Vec<ParsedVerb>,
    i_default: u32,
}

unsafe fn parse_shell_spec(shell_ptr: *const AssocShell) -> Result<ParsedShell, HRESULT> {
    if !valid_buffer(shell_ptr, size_of::<AssocShell>(), false) {
        return Err(E_POINTER);
    }
    let shell = shell_ptr.read_unaligned();
    if shell.c_verbs == 0 {
        return Err(E_INVALIDARG);
    }
    if shell.rg_verbs.is_null() {
        return Err(E_INVALIDARG);
    }
    let Some(total_bytes) = (shell.c_verbs as usize).checked_mul(size_of::<AssocVerb>()) else {
        return Err(E_INVALIDARG);
    };
    if !valid_buffer(shell.rg_verbs, total_bytes, false) {
        return Err(E_POINTER);
    }

    let mut verbs = Vec::with_capacity(shell.c_verbs as usize);
    let mut non_null_count = 0usize;
    for i in 0..shell.c_verbs as usize {
        let raw = shell.rg_verbs.wrapping_add(i).read_unaligned();
        if raw.psz_verb.is_null() {
            verbs.push(ParsedVerb {
                name: None,
                friendly_name: None,
                application: None,
                params: None,
            });
            continue;
        }
        let name = read_wide_checked(raw.psz_verb, 255)?;
        if !valid_subkey_component(&name) {
            return Err(E_INVALIDARG);
        }
        let friendly_name = read_wide_opt_checked(raw.psz_friendly_name, MAX_ASSOC_STR)?;
        let application = read_wide_opt_checked(raw.psz_application, MAX_ASSOC_STR)?;
        let params = read_wide_opt_checked(raw.psz_params, MAX_ASSOC_STR)?;
        non_null_count += 1;
        verbs.push(ParsedVerb {
            name: Some(name),
            friendly_name,
            application,
            params,
        });
    }
    if non_null_count == 0 {
        return Err(E_INVALIDARG);
    }
    Ok(ParsedShell {
        verbs,
        i_default: shell.i_default,
    })
}

unsafe fn apply_shell_verbs(
    flags: u32,
    hk_progid: HANDLE,
    default_app: &str,
    shell: &ParsedShell,
) -> HRESULT {
    let mut hr = E_INVALIDARG;
    for (idx, verb) in shell.verbs.iter().enumerate() {
        let Some(ref verb_name) = verb.name else {
            continue;
        };
        let subkey = format!("shell\\{verb_name}");
        if idx as u32 == shell.i_default {
            let _ = set_reg_string(hk_progid, Some("shell"), verb_name, REG_SZ);
        }
        if let Ok(existing) =
            open_or_create_subkey(hk_progid, &subkey, KEY_ALL_ACCESS_DELETE, false)
        {
            let _ = SHDeleteKeyW(existing.raw(), null());
        }
        let Ok(hk_verb) = open_or_create_subkey(hk_progid, &subkey, KEY_WRITE, true) else {
            continue;
        };
        if let Some(ref friendly) = verb.friendly_name {
            let _ = set_reg_string(hk_verb.raw(), None, friendly, REG_SZ);
        }
        let app_for_verb = verb.application.as_deref().unwrap_or(default_app);
        let (command, reg_type) = format_assoc_command(flags, app_for_verb, verb.params.as_deref());
        let st = set_reg_string(hk_verb.raw(), Some("command"), &command, reg_type);
        hr = hr_from_win32(st);
    }
    hr
}

/// `SHLWAPI` ordinal `#288` (`IUnknown_CPContainerInvokeIndirect`, ordinal-only).
///
/// Finds the `IConnectionPoint` for `riid_cp` on `punk`, enumerates connected
/// sinks, optionally calls `pinv.callback(pdisp, pinv)` when `IPFL_USECALLBACK`
/// is set, and invokes `IDispatch::Invoke` on each sink.
pub(super) unsafe extern "win64" fn IUnknown_CPContainerInvokeIndirect(
    punk: LPVOID,
    riid_cp: *const Guid,
    pinv: *mut ShInvokeParams,
) -> HRESULT {
    if punk.is_null() {
        return E_NOINTERFACE;
    }
    if !valid_table(punk, 0)
        || !valid_buffer(riid_cp, size_of::<Guid>(), false)
        || !valid_buffer(pinv, size_of::<ShInvokeParams>(), false)
    {
        return E_POINTER;
    }

    let mut params = pinv.read_unaligned();
    let initial_dp = params.pdispparams;
    let initial_flags = params.flags;
    let needs_write = initial_dp.is_null()
        || (initial_flags & IPFL_USECALLBACK) == 0
        || (initial_flags & IPFL_USEDEFAULTS) != 0;
    if needs_write && !valid_buffer(pinv, size_of::<ShInvokeParams>(), true) {
        return E_POINTER;
    }

    let container = match query(punk, &com::IID_IConnectionPointContainer) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if !valid_table(container.as_ptr(), 4) {
        return E_POINTER;
    }
    let mut raw_cp: LPVOID = null_mut();
    let hr = com::com_call_slot(
        container.as_ptr(),
        4,
        riid_cp as u64,
        &mut raw_cp as *mut LPVOID as u64,
        0,
    );
    drop(container);
    if hr < 0 {
        return hr;
    }
    if raw_cp.is_null() {
        return E_NOINTERFACE;
    }
    if !valid_table(raw_cp, 2) {
        return E_POINTER;
    }
    let cp = match ComPtr::from_raw(raw_cp) {
        Some(p) => p,
        None => return E_NOINTERFACE,
    };
    if !valid_table(cp.as_ptr(), 7) {
        return E_POINTER;
    }

    let mut empty_dp = DispParams {
        rgvarg: null_mut(),
        rgdispid_named_args: null_mut(),
        c_args: 0,
        c_named_args: 0,
    };
    let empty_ptr = &mut empty_dp as *mut DispParams;
    let mut installed_empty = false;
    if initial_dp.is_null() {
        params.pdispparams = empty_ptr;
        installed_empty = true;
    }
    if (initial_flags & IPFL_USECALLBACK) == 0 {
        params.callback = 0;
    }
    if (initial_flags & IPFL_USEDEFAULTS) != 0 {
        params.piid = &IID_NULL;
        params.lcid = 0;
        params.w_flags = DISPATCH_METHOD;
        params.pvar_result = null_mut();
        params.pexcepinfo = null_mut();
        params.pu_arg_err = null_mut();
    }
    if needs_write {
        if !valid_buffer(pinv, size_of::<ShInvokeParams>(), true) {
            return E_POINTER;
        }
        pinv.write_unaligned(params);
    }
    let _restore = RestoreDispParams {
        pinv,
        temp_ptr: empty_ptr,
        active: installed_empty,
    };

    let mut cp_iid = Guid::ZERO;
    let iid_hr = com::com_call_slot(cp.as_ptr(), 3, &mut cp_iid as *mut Guid as u64, 0, 0);
    let preferred_iid = (iid_hr == S_OK).then_some(cp_iid);

    let mut raw_enum: LPVOID = null_mut();
    let enum_hr = com::com_call_slot(cp.as_ptr(), 7, &mut raw_enum as *mut LPVOID as u64, 0, 0);
    if enum_hr < 0 {
        return enum_hr;
    }
    if raw_enum.is_null() || !valid_table(raw_enum, 2) {
        return E_POINTER;
    }
    let Some(penum) = ComPtr::from_raw(raw_enum) else {
        return E_POINTER;
    };
    if !valid_table(penum.as_ptr(), 3) {
        return E_POINTER;
    }

    loop {
        let mut cd = ConnectData {
            punk: null_mut(),
            cookie: 0,
            _pad: 0,
        };
        let mut fetched: u32 = 0;
        let next_hr = com::com_call_slot(
            penum.as_ptr(),
            3,
            1,
            &mut cd as *mut ConnectData as u64,
            &mut fetched as *mut u32 as u64,
        );
        if next_hr != S_OK {
            break;
        }
        if cd.punk.is_null() || !valid_table(cd.punk, 2) {
            break;
        }
        let Some(sink) = ComPtr::from_raw(cd.punk) else {
            break;
        };

        let dispatch = preferred_iid
            .as_ref()
            .and_then(|id| query(sink.as_ptr(), id).ok())
            .or_else(|| query(sink.as_ptr(), &com::IID_IDispatch).ok());
        let Some(dispatch) = dispatch else {
            continue;
        };

        if !valid_buffer(pinv, size_of::<ShInvokeParams>(), false) {
            return E_POINTER;
        }
        let cur = pinv.read_unaligned();
        let cb = cur.callback;
        if cb != 0 {
            if !crate::kernel32::threadpool::valid_callback(cb) {
                return E_POINTER;
            }
            let cb_hr =
                crate::call_guest8(cb, dispatch.as_ptr() as u64, pinv as u64, 0, 0, 0, 0, 0, 0)
                    as HRESULT;
            if cb_hr < 0 {
                break;
            }
            if cb_hr != S_OK {
                continue;
            }
        }

        // Reload after callback so per-sink modifications to `pinv` take effect.
        if !valid_buffer(pinv, size_of::<ShInvokeParams>(), false) {
            return E_POINTER;
        }
        let cur = pinv.read_unaligned();
        let cur_dispid = cur.dispid;
        let cur_piid = cur.piid;
        let cur_lcid = cur.lcid;
        let cur_w_flags = cur.w_flags;
        let cur_pdp = cur.pdispparams;
        let cur_pvar = cur.pvar_result;
        let cur_pexcep = cur.pexcepinfo;
        let cur_parg = cur.pu_arg_err;
        if valid_table(dispatch.as_ptr(), 6) {
            let vtbl = dispatch.as_ptr().cast::<*const usize>().read_unaligned();
            let invoke_fn = vtbl.add(6).read_unaligned();
            if invoke_fn != 0 {
                let _ = crate::call_guest9(
                    invoke_fn,
                    [
                        dispatch.as_ptr() as u64,
                        u64::from(cur_dispid as u32),
                        cur_piid as u64,
                        u64::from(cur_lcid),
                        u64::from(cur_w_flags),
                        cur_pdp as u64,
                        cur_pvar as u64,
                        cur_pexcep as u64,
                        cur_parg as u64,
                    ],
                );
            }
        }
    }

    S_OK
}

/// `SHLWAPI` ordinal `#546` (`IUnknown_DoContextMenuPopup`, ordinal-only).
///
/// Queries `punk_site` for `SID_SContextMenuSite` / `IID_IContextMenuSite`
/// (`{0811AEBE-0B87-4C54-9E72-548CF649016B}`) via `IUnknown_QueryService`, then
/// invokes `IContextMenuSite::DoContextMenuPopup(punk_cm, flags, pt)` (slot 3)
/// and releases the site interface.
pub(super) unsafe extern "win64" fn IUnknown_DoContextMenuPopup(
    punk_site: LPVOID,
    punk_cm: LPVOID,
    flags: u32,
    pt: u64,
) -> HRESULT {
    if punk_site.is_null() {
        return E_FAIL;
    }
    if !valid_table(punk_site, 0) {
        return E_POINTER;
    }
    let mut raw_site = null_mut();
    let hr = IUnknown_QueryService(
        punk_site,
        &IID_ICONTEXTMENUSITE,
        &IID_ICONTEXTMENUSITE,
        &mut raw_site,
    );
    if hr < 0 {
        return hr;
    }
    if raw_site.is_null() {
        return E_NOINTERFACE;
    }
    if !valid_table(raw_site, 2) {
        return E_POINTER;
    }
    let Some(site) = ComPtr::from_raw(raw_site) else {
        return E_NOINTERFACE;
    };
    if !valid_table(site.as_ptr(), 3) {
        return E_POINTER;
    }
    com::com_call_slot(site.as_ptr(), 3, punk_cm as u64, u64::from(flags), pt)
}

/// `SHLWAPI` ordinal `#407` (`AssocMakeProgid`, ordinal-only).
///
/// Registers a ProgID, optional friendly document name, `DefaultIcon`, shell
/// verbs (using the retail 48-byte `ASSOCVERB` stride), and double-NUL
/// extension list under `HKCU\Software\Classes`.
pub(super) unsafe extern "win64" fn AssocMakeProgid(
    flags: u32,
    application: LPCWSTR,
    progid: *const AssocProgid,
    out_key: *mut HANDLE,
) -> HRESULT {
    if application.is_null() || progid.is_null() {
        return E_INVALIDARG;
    }
    if !valid_buffer(progid, size_of::<AssocProgid>(), false) {
        return E_POINTER;
    }
    if !out_key.is_null() && !valid_buffer(out_key, size_of::<HANDLE>(), true) {
        return E_POINTER;
    }

    let spec = progid.read_unaligned();
    if spec.cb_size < size_of::<AssocProgid>() as u32 {
        return E_INVALIDARG;
    }
    let app_str = match read_wide_checked(application, MAX_ASSOC_STR) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if spec.psz_progid.is_null() {
        return E_INVALIDARG;
    }
    let progid_str = match read_wide_checked(spec.psz_progid, 255) {
        Ok(s) if valid_subkey_component(&s) => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let friendly_doc = match read_wide_opt_checked(spec.psz_friendly_doc_name, MAX_ASSOC_STR) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let default_icon = match read_wide_opt_checked(spec.psz_default_icon, MAX_ASSOC_STR) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let parsed_shell = if spec.p_verbs.is_null() {
        None
    } else {
        match parse_shell_spec(spec.p_verbs) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        }
    };
    let extensions = if spec.psz_extensions.is_null() {
        None
    } else {
        match read_multi_wide_checked(spec.psz_extensions) {
            Ok(v) => {
                if v.iter().any(|ext| !valid_subkey_component(ext)) {
                    return E_INVALIDARG;
                }
                Some(v)
            }
            Err(hr) => return hr,
        }
    };

    if (flags & ASSOCMAKEF_VERIFY) != 0 {
        let app_w = to_wide_z(&app_str);
        if PathFileExistsW(app_w.as_ptr()) == FALSE {
            return E_INVALIDARG;
        }
    }

    let hk_classes = match open_or_create_subkey(HKCU, r"Software\classes", KEY_READ_WRITE, true) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let hk_progid = match open_or_create_subkey(hk_classes.raw(), &progid_str, KEY_WRITE, true) {
        Ok(k) => k,
        Err(hr) => return hr,
    };

    if let Some(ref doc) = friendly_doc {
        let _ = set_reg_string(hk_progid.raw(), None, doc, REG_SZ);
    }
    if let Some(ref icon) = default_icon {
        let _ = set_reg_string(hk_progid.raw(), Some("DefaultIcon"), icon, REG_SZ);
    }

    let mut hr = S_OK;
    if let Some(ref shell) = parsed_shell {
        hr = apply_shell_verbs(flags, hk_progid.raw(), &app_str, shell);
        if hr < 0 {
            return hr;
        }
    }

    if let Some(ref exts) = extensions {
        for ext in exts {
            let st = set_reg_string(hk_classes.raw(), Some(ext), &progid_str, REG_SZ);
            if st != 0 {
                break;
            }
        }
    }

    if !out_key.is_null() {
        out_key.write_unaligned(hk_progid.into_raw());
    }
    hr
}

unsafe fn query_assoc_executable(
    pqa: LPVOID,
    assoc_flags: u32,
    verb: Option<&str>,
) -> Option<String> {
    let verb_w = verb.map(to_wide_z);
    let verb_ptr = verb_w.as_ref().map_or(0, |v| v.as_ptr() as u64);
    let mut buf = [0u16; 260];
    let mut cch = buf.len() as u32;
    let hr = com::com_call_slot_raw(
        pqa,
        4,
        &[
            u64::from(assoc_flags),
            u64::from(ASSOCSTR_EXECUTABLE),
            verb_ptr,
            buf.as_mut_ptr() as u64,
            &mut cch as *mut u32 as u64,
        ],
    )? as HRESULT;
    if hr < 0 {
        return None;
    }
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

unsafe fn verb_matches_exe(pqa: LPVOID, assoc_flags: u32, verb: &str, exe_name: &str) -> bool {
    let Some(resolved) = query_assoc_executable(pqa, assoc_flags, Some(verb)) else {
        return false;
    };
    path_file_name(&resolved).eq_ignore_ascii_case(exe_name)
}

unsafe fn copy_verb_if_new(hk_shell_src: HANDLE, hk_app_dst: HANDLE, verb_name: &str) -> HRESULT {
    let dst_sub = to_wide_z(&format!("shell\\{verb_name}"));
    let mut hk_dst = null_mut();
    let mut disp: u32 = 0;
    let status = reg::RegCreateKeyExW(
        hk_app_dst,
        dst_sub.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null_mut(),
        &mut hk_dst,
        &mut disp,
    );
    if status != 0 || hk_dst.is_null() {
        return hr_from_win32(status);
    }
    let dst_guard = RegKey(hk_dst);
    if disp == REG_CREATED_NEW_KEY {
        let verb_w = to_wide_z(verb_name);
        let copy_st = SHCopyKeyW(hk_shell_src, verb_w.as_ptr(), dst_guard.raw(), 0);
        if copy_st != 0 {
            return E_UNEXPECTED;
        }
    }
    S_OK
}

unsafe fn copy_matching_verbs(
    hk_assoc: HANDLE,
    hk_app: HANDLE,
    pqa: LPVOID,
    assoc_flags: u32,
    exe_name: &str,
) -> HRESULT {
    let Ok(hk_shell) = open_or_create_subkey(hk_assoc, "shell", KEY_READ, false) else {
        return E_INVALIDARG;
    };
    let mut hr = E_INVALIDARG;
    let mut idx: u32 = 0;
    let mut name_buf = [0u16; 260];
    loop {
        let mut cch = name_buf.len() as u32;
        let st = reg::RegEnumKeyExW(
            hk_shell.raw(),
            idx,
            name_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if st != 0 {
            break;
        }
        let sub_name = String::from_utf16_lossy(&name_buf[..cch as usize]);
        if verb_matches_exe(pqa, assoc_flags, &sub_name, exe_name) {
            hr = copy_verb_if_new(hk_shell.raw(), hk_app, &sub_name);
        }
        idx += 1;
    }

    let mut default_buf = [0u16; 260];
    let mut cb = (default_buf.len() * size_of::<u16>()) as u32;
    let st = SHGetValueW(
        hk_shell.raw(),
        null(),
        null(),
        null_mut(),
        default_buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if st == 0 && cb > 0 {
        let shell_w = to_wide_z("shell");
        let _ = SHSetValueW(
            hk_app,
            shell_w.as_ptr(),
            null(),
            REG_SZ,
            default_buf.as_ptr().cast(),
            cb,
        );
    }
    hr
}

/// `SHLWAPI` ordinal `#409` (`AssocMakeApplicationByKeyW`, ordinal-only).
///
/// Resolves the executable from `key` (`IQueryAssociations::Init` +
/// `ASSOCSTR_EXECUTABLE`), checks `Applications\<exe>` via
/// `AssocQueryStringW(ASSOCF_OPEN_BYEXENAME, ASSOCSTR_COMMAND, ...)`, and if
/// absent creates `HKLM\Software\Classes\Applications\<exe>[.exe]` and copies
/// either the specified verb or all verbs matching that executable.
pub(super) unsafe extern "win64" fn AssocMakeApplicationByKeyW(
    flags: u32,
    key: HANDLE,
    verb: LPCWSTR,
) -> HRESULT {
    let verb_str = match read_wide_opt_checked(verb, 255) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if let Some(ref v) = verb_str {
        if !valid_subkey_component(v) {
            return E_INVALIDARG;
        }
    }

    let verify_flag = flags & ASSOCMAKEF_VERIFY;
    let assoc_flags = verify_flag;

    let mut raw_pqa = null_mut();
    let create_hr = AssocCreate(
        &CLSID_QUERY_ASSOCIATIONS,
        &IID_IQUERY_ASSOCIATIONS,
        &mut raw_pqa,
    );
    if create_hr < 0 || raw_pqa.is_null() {
        return E_OUTOFMEMORY;
    }
    let Some(pqa) = ComPtr::from_raw(raw_pqa) else {
        return E_OUTOFMEMORY;
    };

    let init_hr = match com::com_call_slot_raw(pqa.as_ptr(), 3, &[0, 0, key as u64, 0]) {
        Some(v) => v as HRESULT,
        None => return E_NOTIMPL,
    };
    if init_hr < 0 {
        return HR_NO_ASSOCIATION;
    }

    let Some(exe_path) = query_assoc_executable(pqa.as_ptr(), assoc_flags, verb_str.as_deref())
    else {
        return HR_NO_ASSOCIATION;
    };
    if exe_path == "%1" {
        return HR_NO_ASSOCIATION;
    }
    let exe_name = path_file_name(&exe_path);
    if !valid_subkey_component(exe_name) {
        return HR_NO_ASSOCIATION;
    }

    let query_flags = assoc_flags | ASSOCF_OPEN_BYEXENAME;
    let exe_name_w = to_wide_z(exe_name);
    let verb_w = verb_str.as_deref().map(to_wide_z);
    let verb_w_ptr = verb_w.as_ref().map_or(null(), |v| v.as_ptr());

    let mut probe_cch: u32 = 0;
    let mut hr = AssocQueryStringW(
        query_flags,
        ASSOCSTR_COMMAND,
        exe_name_w.as_ptr(),
        verb_w_ptr,
        null_mut(),
        &mut probe_cch,
    );

    if hr < 0 {
        let app_subkey = if has_extension(exe_name) {
            format!("Software\\Classes\\Applications\\{exe_name}")
        } else {
            format!("Software\\Classes\\Applications\\{exe_name}.exe")
        };
        if let Ok(hk_app) = open_or_create_subkey(HKLM, &app_subkey, KEY_WRITE, true) {
            if let Some(ref v) = verb_str {
                if verb_matches_exe(pqa.as_ptr(), assoc_flags, v, exe_name) {
                    match open_or_create_subkey(key, "shell", KEY_READ, false) {
                        Ok(hk_shell) => {
                            hr = copy_verb_if_new(hk_shell.raw(), hk_app.raw(), v);
                        }
                        Err(_) => {
                            hr = E_UNEXPECTED;
                        }
                    }
                }
            } else {
                hr = copy_matching_verbs(key, hk_app.raw(), pqa.as_ptr(), assoc_flags, exe_name);
            }
        }
    }

    if verify_flag != 0 && hr >= 0 {
        let mut friendly_cch: u32 = 0;
        let _ = AssocQueryStringW(
            query_flags,
            ASSOCSTR_FRIENDLYAPPNAME,
            exe_name_w.as_ptr(),
            null(),
            null_mut(),
            &mut friendly_cch,
        );
    }

    hr
}

/// `SHLWAPI` ordinal `#410` (`AssocMakeApplicationByKeyA`, ordinal-only).
///
/// Converts an optional ANSI verb to UTF-16 and delegates to
/// `AssocMakeApplicationByKeyW`.
pub(super) unsafe extern "win64" fn AssocMakeApplicationByKeyA(
    flags: u32,
    key: HANDLE,
    verb: LPCSTR,
) -> HRESULT {
    if verb.is_null() {
        return AssocMakeApplicationByKeyW(flags, key, null());
    }
    let bytes = match read_ansi_checked(verb, 255) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let text =
        decode_cp(0, &bytes).unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned());
    let wide = to_wide_z(&text);
    AssocMakeApplicationByKeyW(flags, key, wide.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::kernel32::process::SetEnvironmentVariableW;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const CONNECT_E_NOCONNECTION: HRESULT = 0x8004_0200u32 as i32;
    const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
    const S_FALSE: HRESULT = 1;
    const IID_CUSTOM_EVENT: Guid = guid("11223344-5566-7788-99aa-bbccddeeff01");
    const IID_SERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");

    #[test]
    fn retail_ordinals_stay_ordinal_only() {
        for (ord, ptr, hidden) in [
            (
                288u16,
                IUnknown_CPContainerInvokeIndirect as *const (),
                "IUnknown_CPContainerInvokeIndirect",
            ),
            (407, AssocMakeProgid as *const (), "AssocMakeProgid"),
            (
                409,
                AssocMakeApplicationByKeyW as *const (),
                "AssocMakeApplicationByKeyW",
            ),
            (
                410,
                AssocMakeApplicationByKeyA as *const (),
                "AssocMakeApplicationByKeyA",
            ),
            (
                546,
                IUnknown_DoContextMenuPopup as *const (),
                "IUnknown_DoContextMenuPopup",
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ord), Some(ptr));
            assert!(crate::lookup("shlwapi.dll", hidden).is_none());
        }
    }

    // ---- #546 IUnknown_DoContextMenuPopup tests ----

    struct MockCmsState {
        last_cm: AtomicU32,
        last_flags: AtomicU32,
        last_x: AtomicI32,
        last_y: AtomicI32,
        calls: AtomicU32,
        return_hr: AtomicI32,
    }

    static CMS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    static SP_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn cms_qi(
        this: *mut ComObj<MockCmsState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICONTEXTMENUSITE])
    }

    unsafe extern "win64" fn cms_popup(
        this: *mut ComObj<MockCmsState>,
        cm: LPVOID,
        flags: u32,
        pt: u64,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.last_cm.store(cm as usize as u32, Ordering::SeqCst);
        st.last_flags.store(flags, Ordering::SeqCst);
        st.last_x.store(pt as u32 as i32, Ordering::SeqCst);
        st.last_y.store((pt >> 32) as u32 as i32, Ordering::SeqCst);
        st.calls.fetch_add(1, Ordering::SeqCst);
        st.return_hr.load(Ordering::SeqCst)
    }

    struct MockSpState {
        cms: *mut ComObj<MockCmsState>,
        null_on_success: bool,
        fail_hr: HRESULT,
    }

    unsafe extern "win64" fn sp_qi(
        this: *mut ComObj<MockSpState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_SERVICE_PROVIDER])
    }

    unsafe extern "win64" fn sp_query_service(
        this: *mut ComObj<MockSpState>,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let st = ComObj::inner(this);
        if st.fail_hr < 0 {
            return st.fail_hr;
        }
        if sid.is_null()
            || iid.is_null()
            || sid.read_unaligned() != IID_ICONTEXTMENUSITE
            || iid.read_unaligned() != IID_ICONTEXTMENUSITE
        {
            return E_NOINTERFACE;
        }
        if st.null_on_success {
            return S_OK;
        }
        ComObj::add_ref(st.cms);
        out.write_unaligned(st.cms.cast());
        S_OK
    }

    #[test]
    fn do_context_menu_popup_dispatches_and_validates() {
        unsafe {
            assert_eq!(
                IUnknown_DoContextMenuPopup(null_mut(), null_mut(), 0, 0),
                E_FAIL
            );
            assert_eq!(
                IUnknown_DoContextMenuPopup(1usize as LPVOID, null_mut(), 0, 0),
                E_POINTER
            );

            let cms_vtbl = register_vtable_once(&CMS_VTBL, || {
                [
                    cms_qi as *const () as usize,
                    com_add_ref::<MockCmsState> as *const () as usize,
                    com_release::<MockCmsState> as *const () as usize,
                    cms_popup as *const () as usize,
                ]
            });
            let sp_vtbl = register_vtable_once(&SP_VTBL, || {
                [
                    sp_qi as *const () as usize,
                    com_add_ref::<MockSpState> as *const () as usize,
                    com_release::<MockSpState> as *const () as usize,
                    sp_query_service as *const () as usize,
                ]
            });

            let cms = ComObj::new(
                cms_vtbl,
                MockCmsState {
                    last_cm: AtomicU32::new(0),
                    last_flags: AtomicU32::new(0),
                    last_x: AtomicI32::new(0),
                    last_y: AtomicI32::new(0),
                    calls: AtomicU32::new(0),
                    return_hr: AtomicI32::new(S_OK),
                },
            );
            let sp = ComObj::new(
                sp_vtbl,
                MockSpState {
                    cms,
                    null_on_success: false,
                    fail_hr: S_OK,
                },
            );

            // Pack POINT { x = -42, y = 137 } as Win64 64-bit register value.
            let pt = (u64::from((-42i32) as u32)) | (u64::from(137u32) << 32);
            let fake_cm = 0x1234_5670usize as LPVOID;
            assert_eq!(
                IUnknown_DoContextMenuPopup(sp.cast(), fake_cm, 0x0103, pt),
                S_OK
            );
            let st = ComObj::inner(cms);
            assert_eq!(st.calls.load(Ordering::SeqCst), 1);
            assert_eq!(st.last_cm.load(Ordering::SeqCst), 0x1234_5670);
            assert_eq!(st.last_flags.load(Ordering::SeqCst), 0x0103);
            assert_eq!(st.last_x.load(Ordering::SeqCst), -42);
            assert_eq!(st.last_y.load(Ordering::SeqCst), 137);
            assert_eq!(ComObj::ref_count(cms), 1);

            // Custom HRESULT propagation.
            st.return_hr.store(E_ABORT, Ordering::SeqCst);
            assert_eq!(
                IUnknown_DoContextMenuPopup(sp.cast(), fake_cm, 0x0002, pt),
                E_ABORT
            );
            assert_eq!(ComObj::ref_count(cms), 1);

            // QueryService returning S_OK with NULL interface -> E_NOINTERFACE.
            let sp_null = ComObj::new(
                sp_vtbl,
                MockSpState {
                    cms,
                    null_on_success: true,
                    fail_hr: S_OK,
                },
            );
            assert_eq!(
                IUnknown_DoContextMenuPopup(sp_null.cast(), fake_cm, 0, 0),
                E_NOINTERFACE
            );

            // QueryService failure propagation.
            let sp_fail = ComObj::new(
                sp_vtbl,
                MockSpState {
                    cms,
                    null_on_success: false,
                    fail_hr: E_NOINTERFACE,
                },
            );
            assert_eq!(
                IUnknown_DoContextMenuPopup(sp_fail.cast(), fake_cm, 0, 0),
                E_NOINTERFACE
            );

            ComObj::release(sp_fail);
            ComObj::release(sp_null);
            ComObj::release(sp);
            assert_eq!(ComObj::ref_count(cms), 1);
            ComObj::release(cms);
        }
    }

    // ---- #288 IUnknown_CPContainerInvokeIndirect tests ----

    struct MockSinkState {
        id: u32,
        accept_custom: bool,
        invokes: AtomicU32,
        last_dispid: AtomicI32,
        last_wflags: AtomicU32,
        last_lcid: AtomicU32,
        saw_nonnull_dp: AtomicU32,
    }

    static SINK_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    static ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    static CP_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    static CPC_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn sink_qi(
        this: *mut ComObj<MockSinkState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if ComObj::inner(this).accept_custom {
            qi_helper(this, iid, out, &[IID_CUSTOM_EVENT, com::IID_IDispatch])
        } else {
            qi_helper(this, iid, out, &[com::IID_IDispatch])
        }
    }

    unsafe extern "win64" fn sink_stub(_this: *mut ComObj<MockSinkState>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn sink_invoke(
        this: *mut ComObj<MockSinkState>,
        dispid: i32,
        riid: *const Guid,
        lcid: u32,
        w_flags: u16,
        pdp: *const DispParams,
        _pvar: LPVOID,
        _pexcep: LPVOID,
        _parg: *mut u32,
    ) -> HRESULT {
        if !riid.is_null() && riid.read_unaligned() != Guid::ZERO {
            return E_INVALIDARG;
        }
        let st = ComObj::inner(this);
        st.invokes.fetch_add(1, Ordering::SeqCst);
        st.last_dispid.store(dispid, Ordering::SeqCst);
        st.last_wflags.store(u32::from(w_flags), Ordering::SeqCst);
        st.last_lcid.store(lcid, Ordering::SeqCst);
        if !pdp.is_null() {
            st.saw_nonnull_dp.store(1, Ordering::SeqCst);
        }
        S_OK
    }

    struct MockEnumState {
        sinks: Vec<*mut ComObj<MockSinkState>>,
        index: AtomicU32,
    }

    unsafe extern "win64" fn enum_qi(
        this: *mut ComObj<MockEnumState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[com::IID_IEnumConnections])
    }

    unsafe extern "win64" fn enum_next(
        this: *mut ComObj<MockEnumState>,
        celt: u32,
        rgcd: *mut ConnectData,
        fetched: *mut u32,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        let idx = st.index.load(Ordering::SeqCst) as usize;
        if celt == 0 || idx >= st.sinks.len() {
            if !fetched.is_null() {
                fetched.write_unaligned(0);
            }
            return S_FALSE;
        }
        st.index.store((idx + 1) as u32, Ordering::SeqCst);
        let sink = st.sinks[idx];
        ComObj::add_ref(sink);
        rgcd.write_unaligned(ConnectData {
            punk: sink.cast(),
            cookie: (idx + 1) as u32,
            _pad: 0,
        });
        if !fetched.is_null() {
            fetched.write_unaligned(1);
        }
        S_OK
    }

    unsafe extern "win64" fn enum_stub(_this: *mut ComObj<MockEnumState>) -> HRESULT {
        E_NOTIMPL
    }

    struct MockCpState {
        sinks: Vec<*mut ComObj<MockSinkState>>,
    }

    unsafe extern "win64" fn cp_qi(
        this: *mut ComObj<MockCpState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[com::IID_IConnectionPoint])
    }

    unsafe extern "win64" fn cp_get_iid(
        _this: *mut ComObj<MockCpState>,
        out: *mut Guid,
    ) -> HRESULT {
        out.write_unaligned(IID_CUSTOM_EVENT);
        S_OK
    }

    unsafe extern "win64" fn cp_stub(_this: *mut ComObj<MockCpState>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn cp_enum(this: *mut ComObj<MockCpState>, out: *mut LPVOID) -> HRESULT {
        let enum_vtbl = register_vtable_once(&ENUM_VTBL, || {
            [
                enum_qi as *const () as usize,
                com_add_ref::<MockEnumState> as *const () as usize,
                com_release::<MockEnumState> as *const () as usize,
                enum_next as *const () as usize,
                enum_stub as *const () as usize,
                enum_stub as *const () as usize,
                enum_stub as *const () as usize,
            ]
        });
        let penum = ComObj::new(
            enum_vtbl,
            MockEnumState {
                sinks: ComObj::inner(this).sinks.clone(),
                index: AtomicU32::new(0),
            },
        );
        out.write_unaligned(penum.cast());
        S_OK
    }

    struct MockCpcState {
        cp: *mut ComObj<MockCpState>,
    }

    unsafe extern "win64" fn cpc_qi(
        this: *mut ComObj<MockCpcState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[com::IID_IConnectionPointContainer])
    }

    unsafe extern "win64" fn cpc_enum(_this: *mut ComObj<MockCpcState>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn cpc_find(
        this: *mut ComObj<MockCpcState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        out.write_unaligned(null_mut());
        if iid.read_unaligned() != IID_CUSTOM_EVENT {
            return CONNECT_E_NOCONNECTION;
        }
        let cp = ComObj::inner(this).cp;
        ComObj::add_ref(cp);
        out.write_unaligned(cp.cast());
        S_OK
    }

    static CB_LOG: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    unsafe extern "win64" fn test_callback(
        pdisp: *mut ComObj<MockSinkState>,
        pinv: *mut ShInvokeParams,
    ) -> HRESULT {
        let id = ComObj::inner(pdisp).id;
        CB_LOG.lock().unwrap().push(id);
        let mut p = pinv.read_unaligned();
        let pdp = p.pdispparams;
        // Verify temporary empty DISPPARAMS is visible inside callback.
        if pdp.is_null() {
            return E_POINTER;
        }
        match id {
            1 => {
                // Modify dispid before Invoke for sink 1.
                p.dispid = 701;
                pinv.write_unaligned(p);
                S_OK
            }
            2 => S_FALSE, // Skip Invoke for sink 2, continue to sink 3.
            3 => E_ABORT, // Stop enumeration early before sink 4.
            _ => S_OK,
        }
    }

    #[test]
    fn cp_container_invoke_indirect_defaults_callbacks_and_unaligned() {
        unsafe {
            assert_eq!(
                IUnknown_CPContainerInvokeIndirect(null_mut(), &IID_CUSTOM_EVENT, null_mut()),
                E_NOINTERFACE
            );

            let sink_vtbl = register_vtable_once(&SINK_VTBL, || {
                [
                    sink_qi as *const () as usize,
                    com_add_ref::<MockSinkState> as *const () as usize,
                    com_release::<MockSinkState> as *const () as usize,
                    sink_stub as *const () as usize,
                    sink_stub as *const () as usize,
                    sink_stub as *const () as usize,
                    sink_invoke as *const () as usize,
                ]
            });
            let cp_vtbl = register_vtable_once(&CP_VTBL, || {
                [
                    cp_qi as *const () as usize,
                    com_add_ref::<MockCpState> as *const () as usize,
                    com_release::<MockCpState> as *const () as usize,
                    cp_get_iid as *const () as usize,
                    cp_stub as *const () as usize,
                    cp_stub as *const () as usize,
                    cp_stub as *const () as usize,
                    cp_enum as *const () as usize,
                ]
            });
            let cpc_vtbl = register_vtable_once(&CPC_VTBL, || {
                [
                    cpc_qi as *const () as usize,
                    com_add_ref::<MockCpcState> as *const () as usize,
                    com_release::<MockCpcState> as *const () as usize,
                    cpc_enum as *const () as usize,
                    cpc_find as *const () as usize,
                ]
            });

            let make_sink = |id: u32, accept_custom: bool| {
                ComObj::new(
                    sink_vtbl,
                    MockSinkState {
                        id,
                        accept_custom,
                        invokes: AtomicU32::new(0),
                        last_dispid: AtomicI32::new(0),
                        last_wflags: AtomicU32::new(0),
                        last_lcid: AtomicU32::new(0),
                        saw_nonnull_dp: AtomicU32::new(0),
                    },
                )
            };
            let s1 = make_sink(1, true);
            let s2 = make_sink(2, false); // IDispatch fallback
            let s3 = make_sink(3, true);
            let s4 = make_sink(4, true);

            let cp = ComObj::new(
                cp_vtbl,
                MockCpState {
                    sinks: vec![s1, s2, s3, s4],
                },
            );
            let cpc = ComObj::new(cpc_vtbl, MockCpcState { cp });

            // Negative pointer & unknown IID checks.
            assert_eq!(
                IUnknown_CPContainerInvokeIndirect(cpc.cast(), null(), null_mut()),
                E_POINTER
            );
            let mut odd_buf = [0xaau8; 1 + size_of::<ShInvokeParams>() + 1];
            let pinv = odd_buf.as_mut_ptr().add(1).cast::<ShInvokeParams>();
            pinv.write_unaligned(ShInvokeParams {
                flags: IPFL_USEDEFAULTS,
                dispid: 55,
                piid: 0xdeadusize as *const Guid,
                lcid: 99,
                w_flags: 0,
                pdispparams: null_mut(),
                pvar_result: 0xbeefusize as LPVOID,
                pexcepinfo: 0xcafeusize as LPVOID,
                pu_arg_err: 0xfaceusize as *mut u32,
                callback: test_callback as *const () as usize,
            });
            assert_eq!(
                IUnknown_CPContainerInvokeIndirect(cpc.cast(), &com::IID_IUnknown, pinv),
                CONNECT_E_NOCONNECTION
            );

            // 1. IPFL_USEDEFAULTS without IPFL_USECALLBACK: clears callback, fills defaults,
            //    invokes all 4 sinks (including IDispatch fallback on s2), restores NULL pdispparams.
            CB_LOG.lock().unwrap().clear();
            assert_eq!(
                IUnknown_CPContainerInvokeIndirect(cpc.cast(), &IID_CUSTOM_EVENT, pinv),
                S_OK
            );
            let after = pinv.read_unaligned();
            let cb_after = after.callback;
            let piid_after = after.piid;
            let lcid_after = after.lcid;
            let wflags_after = after.w_flags;
            let pdp_after = after.pdispparams;
            let pvar_after = after.pvar_result;
            assert_eq!(cb_after, 0);
            assert_eq!(piid_after, &IID_NULL as *const Guid);
            assert_eq!(lcid_after, 0);
            assert_eq!(wflags_after, DISPATCH_METHOD);
            assert!(pdp_after.is_null());
            assert!(pvar_after.is_null());
            assert!(CB_LOG.lock().unwrap().is_empty());
            for s in [s1, s2, s3, s4] {
                let st = ComObj::inner(s);
                assert_eq!(st.invokes.load(Ordering::SeqCst), 1);
                assert_eq!(st.last_dispid.load(Ordering::SeqCst), 55);
                assert_eq!(st.last_wflags.load(Ordering::SeqCst), 1);
                assert_eq!(st.saw_nonnull_dp.load(Ordering::SeqCst), 1);
                assert_eq!(ComObj::ref_count(s), 1);
            }

            // 2. IPFL_USECALLBACK | IPFL_USEDEFAULTS: s1 invoked with mutated dispid 701,
            //    s2 skipped (S_FALSE), s3 aborts enumeration (E_ABORT), s4 never visited.
            pinv.write_unaligned(ShInvokeParams {
                flags: IPFL_USECALLBACK | IPFL_USEDEFAULTS,
                dispid: 99,
                piid: null(),
                lcid: 0,
                w_flags: 0,
                pdispparams: null_mut(),
                pvar_result: null_mut(),
                pexcepinfo: null_mut(),
                pu_arg_err: null_mut(),
                callback: test_callback as *const () as usize,
            });
            assert_eq!(
                IUnknown_CPContainerInvokeIndirect(cpc.cast(), &IID_CUSTOM_EVENT, pinv),
                S_OK
            );
            assert_eq!(*CB_LOG.lock().unwrap(), vec![1, 2, 3]);
            assert_eq!(ComObj::inner(s1).invokes.load(Ordering::SeqCst), 2);
            assert_eq!(ComObj::inner(s1).last_dispid.load(Ordering::SeqCst), 701);
            assert_eq!(ComObj::inner(s2).invokes.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(s3).invokes.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(s4).invokes.load(Ordering::SeqCst), 1);
            let pdp_end = pinv.read_unaligned().pdispparams;
            assert!(pdp_end.is_null());
            assert_eq!((odd_buf[0], odd_buf[odd_buf.len() - 1]), (0xaa, 0xaa));

            ComObj::release(cpc);
            assert_eq!(ComObj::ref_count(cp), 1);
            ComObj::release(cp);
            for s in [s1, s2, s3, s4] {
                assert_eq!(ComObj::ref_count(s), 1);
                ComObj::release(s);
            }
        }
    }

    // ---- #407 AssocMakeProgid & #409/#410 AssocMakeApplicationByKeyW/A tests ----

    unsafe fn read_reg_str_and_type(root: HANDLE, sub: &str) -> Option<(String, u32)> {
        let hk = open_or_create_subkey(root, sub, KEY_READ, false).ok()?;
        let mut buf = [0u16; 512];
        let mut cb = (buf.len() * size_of::<u16>()) as u32;
        let mut ty: u32 = 0;
        let st = reg::RegQueryValueExW(
            hk.raw(),
            null(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr().cast(),
            &mut cb,
        );
        if st != 0 {
            return None;
        }
        let units = (cb as usize / 2).min(buf.len());
        let len = buf[..units].iter().position(|&u| u == 0).unwrap_or(units);
        Some((String::from_utf16_lossy(&buf[..len]), ty))
    }

    #[test]
    fn assoc_make_progid_and_make_application_by_key_end_to_end() {
        unsafe {
            let pid = std::process::id();
            let progid_name = format!("PortRetailProgid.{pid}");
            let subst_progid = format!("PortRetailSubst.{pid}");
            let ext_a = format!(".rta{pid}");
            let ext_b = format!(".rtb{pid}");
            let app_exe = format!("PortRetailApp{pid}.exe");
            let other_exe = format!("PortRetailOther{pid}.exe");
            let noext_exe = format!("PortRetailNoExt{pid}");

            let dir = std::env::temp_dir().join(format!("port-shlwapi-retail-{pid}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("My Apps")).unwrap();
            std::fs::write(dir.join("My Apps").join(&app_exe), b"fixture").unwrap();
            std::fs::write(dir.join(&other_exe), b"fixture").unwrap();
            std::fs::write(dir.join(&noext_exe), b"fixture").unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\RetailVerify", &dir);

            let cleanup = || {
                for p in [
                    format!(r"Software\Classes\{progid_name}"),
                    format!(r"Software\Classes\{subst_progid}"),
                    format!(r"Software\Classes\{ext_a}"),
                    format!(r"Software\Classes\{ext_b}"),
                    format!(r"Software\Classes\PortRetailNoExtKey.{pid}"),
                    format!(r"Software\Classes\PortRetailPct1.{pid}"),
                ] {
                    let _ = SHDeleteKeyW(HKCU, to_wide_z(&p).as_ptr());
                }
                for p in [
                    format!(r"Software\Classes\Applications\{app_exe}"),
                    format!(r"Software\Classes\Applications\{noext_exe}.exe"),
                ] {
                    let _ = SHDeleteKeyW(HKLM, to_wide_z(&p).as_ptr());
                }
            };
            cleanup();

            // Negative AssocMakeProgid checks.
            let app_w = to_wide_z(&format!(r"Q:\RetailVerify\My Apps\{app_exe}"));
            let other_app = to_wide_z(&format!(r"Q:\RetailVerify\{other_exe}"));
            let progid_w = to_wide_z(&progid_name);
            let bad_size = AssocProgid {
                cb_size: 16,
                _pad: 0,
                psz_progid: progid_w.as_ptr(),
                psz_friendly_doc_name: null(),
                psz_default_icon: null(),
                p_verbs: null(),
                psz_extensions: null(),
            };
            assert_eq!(
                AssocMakeProgid(0, null(), &bad_size, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                AssocMakeProgid(0, app_w.as_ptr(), null(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                AssocMakeProgid(0, app_w.as_ptr(), &bad_size, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                AssocMakeProgid(0, app_w.as_ptr(), 1usize as *const AssocProgid, null_mut()),
                E_POINTER
            );

            // ASSOCMAKEF_VERIFY rejects missing executable cleanly.
            let verify_spec = AssocProgid {
                cb_size: size_of::<AssocProgid>() as u32,
                _pad: 0,
                psz_progid: progid_w.as_ptr(),
                psz_friendly_doc_name: null(),
                psz_default_icon: null(),
                p_verbs: null(),
                psz_extensions: null(),
            };
            assert_eq!(
                AssocMakeProgid(
                    ASSOCMAKEF_VERIFY,
                    to_wide_z(r"Q:\RetailVerify\missing.exe").as_ptr(),
                    &verify_spec,
                    null_mut(),
                ),
                E_INVALIDARG
            );

            // Seed a stale ddeexec subkey under open to verify AssocMakeProgid clears it.
            let stale_path = format!(r"Software\Classes\{progid_name}\shell\open\ddeexec");
            let _ = set_reg_string(HKCU, Some(&stale_path), "stale", REG_SZ);

            // Positive AssocMakeProgid(ASSOCMAKEF_VERIFY) with odd-aligned structs,
            // 48-byte AssocVerb stride, LFN space quoting, default verb index 1,
            // and double-NUL extensions.
            let doc_name = to_wide_z("Retail Document");
            let icon_w = to_wide_z(r"Q:\RetailVerify\icon.ico,0");
            let v_open = to_wide_z("open");
            let v_edit = to_wide_z("edit");
            let v_print = to_wide_z("print");
            let edit_label = to_wide_z("&Edit Retail");
            let edit_params = to_wide_z("/edit \"%1\"");
            let print_params = to_wide_z("/p \"%1\"");

            let verbs = [
                AssocVerb {
                    psz_verb: v_open.as_ptr(),
                    psz_friendly_name: null(),
                    reserved_or_flags: 0,
                    psz_application: null(),
                    psz_params: null(),
                    reserved2: 0,
                },
                AssocVerb {
                    psz_verb: v_edit.as_ptr(),
                    psz_friendly_name: edit_label.as_ptr(),
                    reserved_or_flags: 0,
                    psz_application: null(),
                    psz_params: edit_params.as_ptr(),
                    reserved2: 0,
                },
                AssocVerb {
                    psz_verb: v_print.as_ptr(),
                    psz_friendly_name: null(),
                    reserved_or_flags: 0,
                    psz_application: other_app.as_ptr(),
                    psz_params: print_params.as_ptr(),
                    reserved2: 0,
                },
            ];
            let mut odd_shell = [0xbbu8; 1 + size_of::<AssocShell>() + 1];
            let shell_ptr = odd_shell.as_mut_ptr().add(1).cast::<AssocShell>();
            shell_ptr.write_unaligned(AssocShell {
                rg_verbs: verbs.as_ptr(),
                c_verbs: verbs.len() as u32,
                i_default: 1,
            });

            let mut exts_multi: Vec<u16> = ext_a.encode_utf16().collect();
            exts_multi.push(0);
            exts_multi.extend(ext_b.encode_utf16());
            exts_multi.push(0);
            exts_multi.push(0);

            let mut odd_spec = [0xccu8; 1 + size_of::<AssocProgid>() + 1];
            let spec_ptr = odd_spec.as_mut_ptr().add(1).cast::<AssocProgid>();
            spec_ptr.write_unaligned(AssocProgid {
                cb_size: size_of::<AssocProgid>() as u32,
                _pad: 0,
                psz_progid: progid_w.as_ptr(),
                psz_friendly_doc_name: doc_name.as_ptr(),
                psz_default_icon: icon_w.as_ptr(),
                p_verbs: shell_ptr,
                psz_extensions: exts_multi.as_ptr(),
            });

            let mut odd_hkey = [0xddu8; 1 + size_of::<HANDLE>() + 1];
            let out_hkey_ptr = odd_hkey.as_mut_ptr().add(1).cast::<HANDLE>();

            assert_eq!(
                AssocMakeProgid(ASSOCMAKEF_VERIFY, app_w.as_ptr(), spec_ptr, out_hkey_ptr),
                S_OK
            );
            let hk_progid = out_hkey_ptr.read_unaligned();
            assert!(!hk_progid.is_null());
            assert_eq!((odd_spec[0], odd_spec[odd_spec.len() - 1]), (0xcc, 0xcc));
            assert_eq!((odd_hkey[0], odd_hkey[odd_hkey.len() - 1]), (0xdd, 0xdd));

            // Verify registry results from AssocMakeProgid.
            let base = format!(r"Software\Classes\{progid_name}");
            assert_eq!(
                read_reg_str_and_type(HKCU, &base),
                Some(("Retail Document".to_string(), REG_SZ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\DefaultIcon")),
                Some((r"Q:\RetailVerify\icon.ico,0".to_string(), REG_SZ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\shell")),
                Some(("edit".to_string(), REG_SZ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\shell\open\ddeexec")),
                None
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\shell\open\command")),
                Some((
                    format!("\"Q:\\RetailVerify\\My Apps\\{app_exe}\" \"%1\""),
                    REG_SZ
                ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\shell\edit")),
                Some(("&Edit Retail".to_string(), REG_SZ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"{base}\shell\edit\command")),
                Some((
                    format!("\"Q:\\RetailVerify\\My Apps\\{app_exe}\" /edit \"%1\""),
                    REG_SZ
                ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"Software\Classes\{ext_a}")),
                Some((progid_name.clone(), REG_SZ))
            );
            assert_eq!(
                read_reg_str_and_type(HKCU, &format!(r"Software\Classes\{ext_b}")),
                Some((progid_name.clone(), REG_SZ))
            );

            // Positive ASSOCMAKEF_SUBST: substitutes guest-local USERPROFILE and writes REG_EXPAND_SZ.
            let env_var = to_wide_z("USERPROFILE");
            let mut old_profile = [0u16; 260];
            let old_len = GetEnvironmentVariableW(
                env_var.as_ptr(),
                old_profile.as_mut_ptr(),
                old_profile.len() as u32,
            );
            let _ =
                SetEnvironmentVariableW(env_var.as_ptr(), to_wide_z(r"Q:\RetailVerify").as_ptr());
            let subst_progid_w = to_wide_z(&subst_progid);
            let subst_verb = [AssocVerb {
                psz_verb: v_open.as_ptr(),
                psz_friendly_name: null(),
                reserved_or_flags: 0,
                psz_application: null(),
                psz_params: null(),
                reserved2: 0,
            }];
            let subst_shell = AssocShell {
                rg_verbs: subst_verb.as_ptr(),
                c_verbs: 1,
                i_default: 0,
            };
            let subst_spec = AssocProgid {
                cb_size: size_of::<AssocProgid>() as u32,
                _pad: 0,
                psz_progid: subst_progid_w.as_ptr(),
                psz_friendly_doc_name: null(),
                psz_default_icon: null(),
                p_verbs: &subst_shell,
                psz_extensions: null(),
            };
            assert_eq!(
                AssocMakeProgid(ASSOCMAKEF_SUBST, app_w.as_ptr(), &subst_spec, null_mut()),
                S_OK
            );
            if old_len > 0 {
                let _ = SetEnvironmentVariableW(env_var.as_ptr(), old_profile.as_ptr());
            } else {
                let _ = SetEnvironmentVariableW(env_var.as_ptr(), null());
            }
            assert_eq!(
                read_reg_str_and_type(
                    HKCU,
                    &format!(r"Software\Classes\{subst_progid}\shell\open\command")
                ),
                Some((
                    format!("\"%USERPROFILE%\\My Apps\\{app_exe}\" \"%1\""),
                    REG_EXPAND_SZ
                ))
            );

            // Positive AssocMakeApplicationByKeyW(0, hk_progid, NULL):
            // Copies `open` and `edit` (same exe), skips `print` (different exe),
            // copies default verb `"edit"`.
            assert_eq!(AssocMakeApplicationByKeyW(0, hk_progid, null()), S_OK);
            let app_base = format!(r"Software\Classes\Applications\{app_exe}");
            assert_eq!(
                read_reg_str_and_type(HKLM, &format!(r"{app_base}\shell")),
                Some(("edit".to_string(), REG_SZ))
            );
            assert!(
                read_reg_str_and_type(HKLM, &format!(r"{app_base}\shell\open\command")).is_some()
            );
            assert!(
                read_reg_str_and_type(HKLM, &format!(r"{app_base}\shell\edit\command")).is_some()
            );
            assert_eq!(
                read_reg_str_and_type(HKLM, &format!(r"{app_base}\shell\print\command")),
                None
            );

            // Second call returns S_FALSE (already registered under Applications\<exe>).
            assert_eq!(AssocMakeApplicationByKeyW(0, hk_progid, null()), S_FALSE);
            reg::RegCloseKey(hk_progid);

            // Positive AssocMakeApplicationByKeyA with explicit odd-aligned ANSI verb and
            // extensionless exe name (appends `.exe`).
            let noext_key_path = format!(r"Software\Classes\PortRetailNoExtKey.{pid}");
            let hk_noext =
                open_or_create_subkey(HKCU, &noext_key_path, KEY_READ_WRITE, true).unwrap();
            let _ = set_reg_string(
                hk_noext.raw(),
                Some(r"shell\view\command"),
                &format!(r"Q:\RetailVerify\{noext_exe} /v %1"),
                REG_SZ,
            );
            let mut odd_ansi = [0xeeu8; 1 + 5 + 1];
            odd_ansi[1..6].copy_from_slice(b"view\0");
            assert_eq!(
                AssocMakeApplicationByKeyA(0, hk_noext.raw(), odd_ansi.as_ptr().add(1)),
                S_OK
            );
            assert_eq!(
                read_reg_str_and_type(
                    HKLM,
                    &format!(r"Software\Classes\Applications\{noext_exe}.exe\shell\view\command")
                ),
                Some((format!(r"Q:\RetailVerify\{noext_exe} /v %1"), REG_SZ))
            );

            // Negative AssocMakeApplicationByKeyW/A checks: NULL key, "%1" command, bad pointer.
            assert_eq!(
                AssocMakeApplicationByKeyW(0, null_mut(), null()),
                HR_NO_ASSOCIATION
            );
            assert_eq!(
                AssocMakeApplicationByKeyA(0, null_mut(), null()),
                HR_NO_ASSOCIATION
            );
            assert_eq!(
                AssocMakeApplicationByKeyW(0, hk_noext.raw(), 1usize as LPCWSTR),
                E_POINTER
            );
            assert_eq!(
                AssocMakeApplicationByKeyA(0, hk_noext.raw(), 1usize as LPCSTR),
                E_POINTER
            );
            let pct1_key = open_or_create_subkey(
                HKCU,
                &format!(r"Software\Classes\PortRetailPct1.{pid}"),
                KEY_READ_WRITE,
                true,
            )
            .unwrap();
            let _ = set_reg_string(
                pct1_key.raw(),
                Some(r"shell\open\command"),
                "\"%1\" %*",
                REG_SZ,
            );
            assert_eq!(
                AssocMakeApplicationByKeyW(0, pct1_key.raw(), null()),
                HR_NO_ASSOCIATION
            );

            cleanup();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
