//! CLR assembly identity and host binding policy manager (`mscorwks.dll!GetCLRIdentityManager`).
//!
//! Verified against Windows 10 SDK `mscoree.h` (10.0.16299.0) and `windows-rs`
//! `Win32::System::ClrHosting`:
//! - `ICLRAssemblyIdentityManager` (`{15f0a9da-3ff6-4393-9da9-fdfd284e6972}`)
//! - `ICLRAssemblyReferenceList` (`{1b2c9750-2e66-4bda-8b44-0a642c5cd733}`)
//! - `ICLRReferenceAssemblyEnum` (`{d509cb5d-cf32-4876-ae61-67770cf91973}`)
//! - `ICLRProbingAssemblyEnum` (`{d0c5fb1f-416b-4f97-81f4-7ac7dc24dd5d}`)
//! - `ICLRHostBindingPolicyManager` (`{4b3545e7-1856-48c9-a8ba-24b21a753c09}`)

use super::config::checked_input;
use super::identity::display_name;
use super::tokens::{self, MAX_IMAGE};
use crate::com::{
    com_add_ref, com_call_slot, com_from_iface, com_release, guid, qi_helper, read_guid,
    register_vtable_once, ComObj, Guid, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::clr::metadata::{AssemblyImage, AssemblyRow};
use crate::misc::combase::interface::method;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::OnceLock;

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const E_NO_MORE_ITEMS: HRESULT = 0x8007_0103u32 as i32;
const BAD_IMAGE: HRESULT = 0x8007_000Bu32 as i32;
const FUSION_E_INVALID_NAME: HRESULT = 0x8013_1047u32 as i32;

const HOST_BINDING_POLICY_MODIFY_DEFAULT: u32 = 0;
const HOST_BINDING_POLICY_MODIFY_CHAIN: u32 = 1;
const HOST_BINDING_POLICY_MODIFY_REMOVE: u32 = 2;

const E_POLICY_LEVEL_NONE: u32 = 0;
const E_POLICY_LEVEL_APP: u32 = 4;

pub(super) const IID_ICLRAssemblyIdentityManager: Guid =
    guid("15f0a9da-3ff6-4393-9da9-fdfd284e6972");
pub(super) const IID_ICLRAssemblyReferenceList: Guid =
    guid("1b2c9750-2e66-4bda-8b44-0a642c5cd733");
pub(super) const IID_ICLRReferenceAssemblyEnum: Guid =
    guid("d509cb5d-cf32-4876-ae61-67770cf91973");
pub(super) const IID_ICLRProbingAssemblyEnum: Guid =
    guid("d0c5fb1f-416b-4f97-81f4-7ac7dc24dd5d");
pub(super) const IID_ICLRHostBindingPolicyManager: Guid =
    guid("4b3545e7-1856-48c9-a8ba-24b21a753c09");

// ---------------------------------------------------------------------------
// Parsed assembly identity helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedId {
    name: String,
    version: Option<[u16; 4]>,
    culture: Option<String>,
    token: Option<Option<[u8; 8]>>,
    arch: Option<String>,
}

fn parse_version(s: &str) -> Result<[u16; 4], HRESULT> {
    let parts: Vec<&str> = s.trim().split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return Err(FUSION_E_INVALID_NAME);
    }
    let mut ver = [0u16; 4];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(FUSION_E_INVALID_NAME);
        }
        ver[i] = p.parse::<u16>().map_err(|_| FUSION_E_INVALID_NAME)?;
    }
    Ok(ver)
}

fn format_version(v: [u16; 4]) -> String {
    format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3])
}

fn parse_token_hex(s: &str) -> Result<Option<[u8; 8]>, HRESULT> {
    if s.eq_ignore_ascii_case("null") {
        return Ok(None);
    }
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(FUSION_E_INVALID_NAME);
    }
    let mut tok = [0u8; 8];
    for (i, slot) in tok.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| FUSION_E_INVALID_NAME)?;
    }
    Ok(Some(tok))
}

pub(super) fn format_token_hex(t: Option<[u8; 8]>) -> String {
    match t {
        None => "null".to_string(),
        Some(bytes) => bytes.into_iter().map(|b| format!("{b:02x}")).collect(),
    }
}

fn parse_display(display: &str) -> Result<ParsedId, HRESULT> {
    let mut iter = display.split(',').map(str::trim);
    let first = iter.next().unwrap_or("");
    if first.is_empty()
        || first.contains(['=', ':', '/', '\\', '*', '?', '<', '>', '|'])
        || first.chars().any(char::is_control)
    {
        return Err(FUSION_E_INVALID_NAME);
    }
    let mut id = ParsedId {
        name: first.to_string(),
        version: None,
        culture: None,
        token: None,
        arch: None,
    };
    for part in iter {
        let (k, v) = part.split_once('=').ok_or(FUSION_E_INVALID_NAME)?;
        let val = v.trim().trim_matches('"');
        match k.trim().to_ascii_lowercase().as_str() {
            "version" if id.version.is_none() => {
                id.version = Some(parse_version(val)?);
            }
            "culture" if id.culture.is_none() => {
                if val.is_empty() {
                    return Err(FUSION_E_INVALID_NAME);
                }
                id.culture = Some(if val.eq_ignore_ascii_case("neutral") {
                    "neutral".to_string()
                } else {
                    val.to_string()
                });
            }
            "publickeytoken" if id.token.is_none() => {
                id.token = Some(parse_token_hex(val)?);
            }
            "processorarchitecture" if id.arch.is_none() => {
                if !["MSIL", "x86", "IA64", "AMD64", "ARM", "ARM64"]
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(val))
                {
                    return Err(FUSION_E_INVALID_NAME);
                }
                id.arch = Some(val.to_string());
            }
            "retargetable" | "contenttype" | "custom" => {}
            _ => return Err(FUSION_E_INVALID_NAME),
        }
    }
    Ok(id)
}

impl ParsedId {
    fn format(&self) -> String {
        let mut s = self.name.clone();
        if let Some(v) = self.version {
            s.push_str(", Version=");
            s.push_str(&format_version(v));
        }
        if let Some(c) = &self.culture {
            s.push_str(", Culture=");
            s.push_str(c);
        }
        if let Some(t) = self.token {
            s.push_str(", PublicKeyToken=");
            s.push_str(&format_token_hex(t));
        }
        if let Some(a) = &self.arch {
            s.push_str(", processorArchitecture=");
            s.push_str(a);
        }
        s
    }

    fn matches_entry(&self, target: &Self) -> bool {
        if !self.name.eq_ignore_ascii_case(&target.name) {
            return false;
        }
        if let (Some(a), Some(b)) = (self.version, target.version) {
            if a != b {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (&self.culture, &target.culture) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (self.token, target.token) {
            if a != b {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (&self.arch, &target.arch) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
        }
        true
    }
}

fn assembly_ref_display(image: &AssemblyImage, row: &AssemblyRow) -> Result<String, HRESULT> {
    let name = image.get_string(row.name);
    if name.is_empty() {
        return Err(BAD_IMAGE);
    }
    let culture = image.get_string(row.culture);
    let culture_str = if culture.is_empty() {
        "neutral"
    } else {
        culture
    };
    let [a, b, c, d] = row.version;
    let tok = if row.public_key == 0 {
        "null".to_string()
    } else {
        let blob = image.get_blob(row.public_key);
        let bytes = if (row.flags & 1) != 0 {
            // PublicKey flag set: blob is full public key, hash to 8-byte token.
            tokens::token(blob)?
        } else if blob.len() == 8 {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(blob);
            arr
        } else {
            return Err(BAD_IMAGE);
        };
        format_token_hex(Some(bytes))
    };
    Ok(format!(
        "{name}, Version={a}.{b}.{c}.{d}, Culture={culture_str}, PublicKeyToken={tok}"
    ))
}

unsafe fn write_wide_sized(text: &str, buf: LPWSTR, pcch: *mut u32) -> HRESULT {
    if pcch.is_null() || inaccessible(pcch as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let words = to_wide_z(text);
    let cap = pcch.read_unaligned() as usize;
    pcch.write_unaligned(words.len() as u32);
    if buf.is_null() || cap < words.len() {
        return E_INSUFFICIENT_BUFFER;
    }
    let bytes = words.len() * 2;
    if inaccessible(buf as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), buf.cast::<u8>(), bytes);
    S_OK
}

unsafe fn drain_guest_stream(p_stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if p_stream.is_null() {
        return Err(E_POINTER);
    }
    let proxy = checked_input(p_stream)?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut got = 0u32;
        let hr = com_call_slot(
            proxy.as_ptr(),
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            (&raw mut got) as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        if got == 0 {
            break;
        }
        let n = (got as usize).min(chunk.len());
        if out.len().saturating_add(n) > MAX_IMAGE {
            return Err(E_OUTOFMEMORY);
        }
        out.extend_from_slice(&chunk[..n]);
        if hr == S_FALSE {
            break;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// ICLRAssemblyReferenceList
// ---------------------------------------------------------------------------

struct RefListState {
    entries: Vec<ParsedId>,
}

type RefListObj = ComObj<RefListState>;

unsafe extern "win64" fn ref_list_qi(
    this: *mut RefListObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICLRAssemblyReferenceList])
}

unsafe extern "win64" fn ref_list_is_string_in(
    this: *mut RefListObj,
    pwz_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || pwz_name.is_null() {
        return E_INVALIDARG;
    }
    let Ok(text) = read_terminated_text(pwz_name as usize, true, 32768) else {
        return E_POINTER;
    };
    let candidate = match parse_display(&text) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let state = ComObj::inner(this);
    if state.entries.iter().any(|e| e.matches_entry(&candidate)) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ref_list_is_asm_name_in(
    this: *mut RefListObj,
    p_name: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_name.is_null() {
        return E_INVALIDARG;
    }
    // Call IAssemblyName::GetDisplayName (vtable slot 6) safely via interface::method.
    let get_disp = match method(p_name, 6) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let mut len = 0u32;
    let hr = crate::call_guest8(
        get_disp,
        p_name as u64,
        0,
        (&raw mut len) as u64,
        0xA7, // ASM_DISPLAYF_FULL
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 && hr != E_INSUFFICIENT_BUFFER {
        return hr;
    }
    if len == 0 || len > 32768 {
        return E_INVALIDARG;
    }
    let mut wide = vec![0u16; len as usize];
    let get_disp2 = match method(p_name, 6) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let hr = crate::call_guest8(
        get_disp2,
        p_name as u64,
        wide.as_mut_ptr() as u64,
        (&raw mut len) as u64,
        0xA7,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let display = String::from_utf16_lossy(&wide[..end]);
    let candidate = match parse_display(&display) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let state = ComObj::inner(this);
    if state.entries.iter().any(|e| e.matches_entry(&candidate)) {
        S_OK
    } else {
        S_FALSE
    }
}

fn ref_list_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ref_list_qi as *const () as usize,
            com_add_ref::<RefListState> as *const () as usize,
            com_release::<RefListState> as *const () as usize,
            ref_list_is_string_in as *const () as usize,
            ref_list_is_asm_name_in as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ICLRReferenceAssemblyEnum & ICLRProbingAssemblyEnum
// ---------------------------------------------------------------------------

struct StringEnumState {
    items: Vec<String>,
}

type StringEnumObj = ComObj<StringEnumState>;

unsafe extern "win64" fn ref_enum_qi(
    this: *mut StringEnumObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICLRReferenceAssemblyEnum])
}

unsafe extern "win64" fn probe_enum_qi(
    this: *mut StringEnumObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICLRProbingAssemblyEnum])
}

unsafe extern "win64" fn string_enum_get(
    this: *mut StringEnumObj,
    dw_index: u32,
    pwz_buffer: LPWSTR,
    pcch_buffer: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcch_buffer.is_null()
        || inaccessible(pcch_buffer as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    let state = ComObj::inner(this);
    let Some(item) = state.items.get(dw_index as usize) else {
        return E_NO_MORE_ITEMS;
    };
    write_wide_sized(item, pwz_buffer, pcch_buffer)
}

fn ref_enum_vtable() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ref_enum_qi as *const () as usize,
            com_add_ref::<StringEnumState> as *const () as usize,
            com_release::<StringEnumState> as *const () as usize,
            string_enum_get as *const () as usize,
        ]
    })
}

fn probe_enum_vtable() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            probe_enum_qi as *const () as usize,
            com_add_ref::<StringEnumState> as *const () as usize,
            com_release::<StringEnumState> as *const () as usize,
            string_enum_get as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ICLRAssemblyIdentityManager
// ---------------------------------------------------------------------------

struct ClrAsmIdManager;
type ClrAsmIdManagerObj = ComObj<ClrAsmIdManager>;

unsafe extern "win64" fn asm_mgr_qi(
    this: *mut ClrAsmIdManagerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICLRAssemblyIdentityManager])
}

unsafe extern "win64" fn asm_mgr_get_ref_list(
    _this: *mut ClrAsmIdManagerObj,
    ppwz_refs: *const LPCWSTR,
    num_refs: u32,
    pp_list: *mut *mut c_void,
) -> HRESULT {
    if pp_list.is_null() || inaccessible(pp_list as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_list.write_unaligned(null_mut());
    if num_refs > 0 {
        let Some(total) = (num_refs as usize).checked_mul(size_of::<LPCWSTR>()) else {
            return E_INVALIDARG;
        };
        if ppwz_refs.is_null() || inaccessible(ppwz_refs as usize, total, false).is_some() {
            return E_POINTER;
        }
    }
    let mut entries = Vec::with_capacity(num_refs as usize);
    for i in 0..(num_refs as usize) {
        let ptr = ppwz_refs.add(i).read_unaligned();
        if ptr.is_null() {
            return E_INVALIDARG;
        }
        let Ok(text) = read_terminated_text(ptr as usize, true, 32768) else {
            return E_POINTER;
        };
        let parsed = match parse_display(&text) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        entries.push(parsed);
    }
    let obj = ComObj::new(ref_list_vtable(), RefListState { entries });
    pp_list.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn asm_mgr_get_binding_from_file(
    _this: *mut ClrAsmIdManagerObj,
    pwz_file: LPCWSTR,
    dw_flags: u32,
    pwz_buffer: LPWSTR,
    pcch_buffer: *mut u32,
) -> HRESULT {
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if pcch_buffer.is_null()
        || inaccessible(pcch_buffer as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    let (bytes, _) = match super::read_image(pwz_file) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let image = match AssemblyImage::parse(&bytes) {
        Ok(img) => img,
        Err(_) => return BAD_IMAGE,
    };
    let disp = match display_name(&image) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    write_wide_sized(&disp, pwz_buffer, pcch_buffer)
}

unsafe extern "win64" fn asm_mgr_get_binding_from_stream(
    _this: *mut ClrAsmIdManagerObj,
    p_stream: *mut c_void,
    dw_flags: u32,
    pwz_buffer: LPWSTR,
    pcch_buffer: *mut u32,
) -> HRESULT {
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if pcch_buffer.is_null()
        || inaccessible(pcch_buffer as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    let bytes = match drain_guest_stream(p_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let image = match AssemblyImage::parse(&bytes) {
        Ok(img) => img,
        Err(_) => return BAD_IMAGE,
    };
    let disp = match display_name(&image) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    write_wide_sized(&disp, pwz_buffer, pcch_buffer)
}

unsafe fn is_excluded(exclude_list: *mut c_void, display: &str) -> Result<bool, HRESULT> {
    if exclude_list.is_null() {
        return Ok(false);
    }
    if inaccessible(exclude_list as usize, size_of::<usize>(), false).is_some() {
        return Err(E_POINTER);
    }
    if let Some(local) = com_from_iface::<RefListState>(exclude_list, ref_list_vtable()) {
        let parsed = parse_display(display)?;
        return Ok(local.inner.entries.iter().any(|e| e.matches_entry(&parsed)));
    }
    // Guest custom ICLRAssemblyReferenceList: call slot 3 IsStringAssemblyReferenceInList safely.
    let cb = method(exclude_list, 3)?;
    let wide = to_wide_z(display);
    let hr = crate::call_guest8(cb, exclude_list as u64, wide.as_ptr() as u64, 0, 0, 0, 0, 0, 0)
        as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(hr == S_OK)
}

unsafe fn collect_referenced_assemblies(
    bytes: &[u8],
    exclude_list: *mut c_void,
) -> Result<*mut c_void, HRESULT> {
    let image = AssemblyImage::parse(bytes).map_err(|_| BAD_IMAGE)?;
    let mut items = Vec::with_capacity(image.assembly_refs.len());
    for row in &image.assembly_refs {
        let disp = assembly_ref_display(&image, row)?;
        if !is_excluded(exclude_list, &disp)? {
            items.push(disp);
        }
    }
    Ok(ComObj::new(ref_enum_vtable(), StringEnumState { items }).cast())
}

unsafe extern "win64" fn asm_mgr_get_refs_from_file(
    _this: *mut ClrAsmIdManagerObj,
    pwz_file: LPCWSTR,
    dw_flags: u32,
    p_exclude: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() || inaccessible(pp_enum as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_enum.write_unaligned(null_mut());
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    let (bytes, _) = match super::read_image(pwz_file) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    match collect_referenced_assemblies(&bytes, p_exclude) {
        Ok(obj) => {
            pp_enum.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn asm_mgr_get_refs_from_stream(
    _this: *mut ClrAsmIdManagerObj,
    p_stream: *mut c_void,
    dw_flags: u32,
    p_exclude: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() || inaccessible(pp_enum as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_enum.write_unaligned(null_mut());
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    let bytes = match drain_guest_stream(p_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    match collect_referenced_assemblies(&bytes, p_exclude) {
        Ok(obj) => {
            pp_enum.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn asm_mgr_get_probing(
    _this: *mut ClrAsmIdManagerObj,
    dw_machine_type: u32,
    dw_flags: u32,
    pwz_ref_id: LPCWSTR,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() || inaccessible(pp_enum as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_enum.write_unaligned(null_mut());
    if dw_flags != 0 || pwz_ref_id.is_null() {
        return E_INVALIDARG;
    }
    let Ok(text) = read_terminated_text(pwz_ref_id as usize, true, 32768) else {
        return E_POINTER;
    };
    let parsed = match parse_display(&text) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let mut items = Vec::with_capacity(3);
    if parsed.arch.is_some() {
        items.push(parsed.format());
    } else {
        let machine_arch = match dw_machine_type {
            0x014c => Some("x86"),
            0x8664 => Some("AMD64"),
            0x0200 => Some("IA64"),
            0x01c4 => Some("ARM"),
            0xaa64 => Some("ARM64"),
            0 => None,
            _ => return E_INVALIDARG,
        };
        let base = parsed.format();
        if let Some(arch) = machine_arch {
            items.push(format!("{base}, processorArchitecture={arch}"));
        }
        items.push(format!("{base}, processorArchitecture=MSIL"));
        items.push(base);
    }
    let obj = ComObj::new(probe_enum_vtable(), StringEnumState { items });
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn asm_mgr_is_strongly_named(
    _this: *mut ClrAsmIdManagerObj,
    pwz_asm_id: LPCWSTR,
    pb_strong: *mut BOOL,
) -> HRESULT {
    if pb_strong.is_null() || inaccessible(pb_strong as usize, size_of::<BOOL>(), true).is_some() {
        return E_POINTER;
    }
    pb_strong.write_unaligned(FALSE);
    if pwz_asm_id.is_null() {
        return E_INVALIDARG;
    }
    let Ok(text) = read_terminated_text(pwz_asm_id as usize, true, 32768) else {
        return E_POINTER;
    };
    let parsed = match parse_display(&text) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let is_strong = matches!(parsed.token, Some(Some(_)));
    pb_strong.write_unaligned(if is_strong { TRUE } else { FALSE });
    S_OK
}

fn asm_id_manager_vtable() -> *const usize {
    static VT: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            asm_mgr_qi as *const () as usize,
            com_add_ref::<ClrAsmIdManager> as *const () as usize,
            com_release::<ClrAsmIdManager> as *const () as usize,
            asm_mgr_get_ref_list as *const () as usize,
            asm_mgr_get_binding_from_file as *const () as usize,
            asm_mgr_get_binding_from_stream as *const () as usize,
            asm_mgr_get_refs_from_file as *const () as usize,
            asm_mgr_get_refs_from_stream as *const () as usize,
            asm_mgr_get_probing as *const () as usize,
            asm_mgr_is_strongly_named as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ICLRHostBindingPolicyManager (bindingRedirect XML evaluator & mutator)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct BindingRedirectRule {
    pub(super) name: String,
    pub(super) public_key_token: Option<[u8; 8]>,
    pub(super) culture: String,
    pub(super) old_low: [u16; 4],
    pub(super) old_high: [u16; 4],
    pub(super) new_version: [u16; 4],
}

pub(super) fn decode_policy_xml(bytes: &[u8]) -> Result<String, HRESULT> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    std::str::from_utf8(slice)
        .map(str::to_string)
        .map_err(|_| E_INVALIDARG)
}

fn xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", attr.to_ascii_lowercase());
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let pos = search_from + rel;
        let boundary_ok = pos == 0
            || tag.as_bytes()[pos - 1].is_ascii_whitespace()
            || tag.as_bytes()[pos - 1] == b'<';
        if !boundary_ok {
            search_from = pos + 1;
            continue;
        }
        let after = &tag[pos + needle.len()..];
        let trimmed = after.trim_start();
        let quote = trimmed.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let rest = &trimmed[1..];
        let end = rest.find(quote as char)?;
        return Some(&rest[..end]);
    }
    None
}

fn parse_version_range(s: &str) -> Result<([u16; 4], [u16; 4]), HRESULT> {
    if let Some((a, b)) = s.split_once('-') {
        let lo = parse_version(a)?;
        let hi = parse_version(b)?;
        if lo > hi {
            return Err(E_INVALIDARG);
        }
        Ok((lo, hi))
    } else {
        let v = parse_version(s)?;
        Ok((v, v))
    }
}

pub(super) fn parse_policy_rules(xml: &str) -> Result<Vec<BindingRedirectRule>, HRESULT> {
    if xml.trim().is_empty() {
        return Ok(Vec::new());
    }
    let lower = xml.to_ascii_lowercase();
    let mut rules = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = lower[cursor..].find("<dependentassembly") {
        let start = cursor + rel_start;
        let Some(rel_end) = lower[start..].find("</dependentassembly>") else {
            return Err(E_INVALIDARG);
        };
        let block = &xml[start..start + rel_end];
        let block_lower = &lower[start..start + rel_end];
        cursor = start + rel_end + "</dependentassembly>".len();

        let Some(id_start) = block_lower.find("<assemblyidentity") else {
            continue;
        };
        let Some(id_end) = block[id_start..].find('>') else {
            return Err(E_INVALIDARG);
        };
        let id_tag = &block[id_start..id_start + id_end + 1];
        let Some(name) = xml_attr(id_tag, "name") else {
            continue;
        };
        let token = match xml_attr(id_tag, "publicKeyToken") {
            Some(tok) => parse_token_hex(tok)?,
            None => None,
        };
        let culture = xml_attr(id_tag, "culture")
            .unwrap_or("neutral")
            .to_string();

        let mut r_pos = 0usize;
        while let Some(rel_br) = block_lower[r_pos..].find("<bindingredirect") {
            let br_start = r_pos + rel_br;
            let Some(br_end) = block[br_start..].find('>') else {
                return Err(E_INVALIDARG);
            };
            let br_tag = &block[br_start..br_start + br_end + 1];
            r_pos = br_start + br_end + 1;
            let Some(old_s) = xml_attr(br_tag, "oldVersion") else {
                continue;
            };
            let Some(new_s) = xml_attr(br_tag, "newVersion") else {
                continue;
            };
            let (old_low, old_high) = parse_version_range(old_s)?;
            let new_version = parse_version(new_s)?;
            rules.push(BindingRedirectRule {
                name: name.to_string(),
                public_key_token: token,
                culture: culture.clone(),
                old_low,
                old_high,
                new_version,
            });
        }
    }
    Ok(rules)
}

fn serialize_policy_rules(rules: &[BindingRedirectRule]) -> Vec<u8> {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<configuration>\r\n  <runtime>\r\n    <assemblyBinding xmlns=\"urn:schemas-microsoft-com:asm.v1\">\r\n",
    );
    for rule in rules {
        let old_str = if rule.old_low == rule.old_high {
            format_version(rule.old_low)
        } else {
            format!("{}-{}", format_version(rule.old_low), format_version(rule.old_high))
        };
        let new_str = format_version(rule.new_version);
        let tok_str = format_token_hex(rule.public_key_token);
        xml.push_str(&format!(
            "      <dependentAssembly>\r\n        <assemblyIdentity name=\"{}\" publicKeyToken=\"{}\" culture=\"{}\" />\r\n        <bindingRedirect oldVersion=\"{}\" newVersion=\"{}\" />\r\n      </dependentAssembly>\r\n",
            rule.name, tok_str, rule.culture, old_str, new_str
        ));
    }
    xml.push_str("    </assemblyBinding>\r\n  </runtime>\r\n</configuration>\r\n");
    xml.into_bytes()
}

struct BindingPolicyManager;
type BindingPolicyManagerObj = ComObj<BindingPolicyManager>;

unsafe extern "win64" fn policy_mgr_qi(
    this: *mut BindingPolicyManagerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICLRHostBindingPolicyManager])
}

unsafe extern "win64" fn policy_mgr_modify(
    _this: *mut BindingPolicyManagerObj,
    pwz_source: LPCWSTR,
    pwz_target: LPCWSTR,
    pb_policy: *const u8,
    cb_policy: u32,
    dw_flags: u32,
    pb_new_policy: *mut u8,
    pcb_new_policy: *mut u32,
) -> HRESULT {
    if pcb_new_policy.is_null()
        || inaccessible(pcb_new_policy as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    if dw_flags > HOST_BINDING_POLICY_MODIFY_REMOVE {
        return E_INVALIDARG;
    }
    if pwz_source.is_null() || (dw_flags != HOST_BINDING_POLICY_MODIFY_REMOVE && pwz_target.is_null())
    {
        return E_INVALIDARG;
    }
    let Ok(src_text) = read_terminated_text(pwz_source as usize, true, 32768) else {
        return E_POINTER;
    };
    let src_id = match parse_display(&src_text) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let Some(src_ver) = src_id.version else {
        return E_INVALIDARG;
    };

    let tgt_id = if pwz_target.is_null() {
        None
    } else {
        let Ok(tgt_text) = read_terminated_text(pwz_target as usize, true, 32768) else {
            return E_POINTER;
        };
        match parse_display(&tgt_text) {
            Ok(id) => Some(id),
            Err(hr) => return hr,
        }
    };

    let mut policy_bytes = Vec::new();
    if cb_policy > 0 {
        if pb_policy.is_null() || inaccessible(pb_policy as usize, cb_policy as usize, false).is_some()
        {
            return E_POINTER;
        }
        policy_bytes.resize(cb_policy as usize, 0);
        copy_nonoverlapping(pb_policy, policy_bytes.as_mut_ptr(), cb_policy as usize);
    }
    let xml = match decode_policy_xml(&policy_bytes) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut rules = match parse_policy_rules(&xml) {
        Ok(r) => r,
        Err(hr) => return hr,
    };

    let src_tok = src_id.token.flatten();
    let src_culture = src_id
        .culture
        .clone()
        .unwrap_or_else(|| "neutral".to_string());
    let same_identity = |r: &BindingRedirectRule| {
        r.name.eq_ignore_ascii_case(&src_id.name)
            && r.public_key_token == src_tok
            && r.culture.eq_ignore_ascii_case(&src_culture)
    };

    match dw_flags {
        HOST_BINDING_POLICY_MODIFY_REMOVE => {
            rules.retain(|r| !(same_identity(r) && r.old_low <= src_ver && src_ver <= r.old_high));
        }
        HOST_BINDING_POLICY_MODIFY_DEFAULT | HOST_BINDING_POLICY_MODIFY_CHAIN => {
            let Some(tgt) = tgt_id else {
                return E_INVALIDARG;
            };
            let Some(tgt_ver) = tgt.version else {
                return E_INVALIDARG;
            };
            if !tgt.name.eq_ignore_ascii_case(&src_id.name) {
                return E_INVALIDARG;
            }
            if dw_flags == HOST_BINDING_POLICY_MODIFY_CHAIN {
                for r in &mut rules {
                    if same_identity(r) && r.new_version == src_ver {
                        r.new_version = tgt_ver;
                    }
                }
            }
            rules.retain(|r| !(same_identity(r) && r.old_low == src_ver && r.old_high == src_ver));
            rules.push(BindingRedirectRule {
                name: src_id.name.clone(),
                public_key_token: src_tok,
                culture: src_culture,
                old_low: src_ver,
                old_high: src_ver,
                new_version: tgt_ver,
            });
        }
        _ => return E_INVALIDARG,
    }

    let out_bytes = serialize_policy_rules(&rules);
    let cap = pcb_new_policy.read_unaligned() as usize;
    pcb_new_policy.write_unaligned(out_bytes.len() as u32);
    if pb_new_policy.is_null() || cap < out_bytes.len() {
        return E_INSUFFICIENT_BUFFER;
    }
    if inaccessible(pb_new_policy as usize, out_bytes.len(), true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(out_bytes.as_ptr(), pb_new_policy, out_bytes.len());
    S_OK
}

unsafe extern "win64" fn policy_mgr_evaluate(
    _this: *mut BindingPolicyManagerObj,
    pwz_ref_id: LPCWSTR,
    pb_policy: *const u8,
    cb_policy: u32,
    pwz_post_policy: LPWSTR,
    pcch_post_policy: *mut u32,
    pdw_policies_applied: *mut u32,
) -> HRESULT {
    if pcch_post_policy.is_null()
        || inaccessible(pcch_post_policy as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    if !pdw_policies_applied.is_null()
        && inaccessible(pdw_policies_applied as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    if pwz_ref_id.is_null() {
        return E_INVALIDARG;
    }
    let Ok(ref_text) = read_terminated_text(pwz_ref_id as usize, true, 32768) else {
        return E_POINTER;
    };
    let mut parsed = match parse_display(&ref_text) {
        Ok(id) => id,
        Err(hr) => return hr,
    };

    let mut policy_bytes = Vec::new();
    if cb_policy > 0 {
        if pb_policy.is_null() || inaccessible(pb_policy as usize, cb_policy as usize, false).is_some()
        {
            return E_POINTER;
        }
        policy_bytes.resize(cb_policy as usize, 0);
        copy_nonoverlapping(pb_policy, policy_bytes.as_mut_ptr(), cb_policy as usize);
    }
    let xml = match decode_policy_xml(&policy_bytes) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let rules = match parse_policy_rules(&xml) {
        Ok(r) => r,
        Err(hr) => return hr,
    };

    let mut level = E_POLICY_LEVEL_NONE;
    if let Some(ver) = parsed.version {
        let tok = parsed.token.flatten();
        let cult = parsed.culture.as_deref().unwrap_or("neutral");
        for rule in &rules {
            if rule.name.eq_ignore_ascii_case(&parsed.name)
                && rule.public_key_token == tok
                && rule.culture.eq_ignore_ascii_case(cult)
                && rule.old_low <= ver
                && ver <= rule.old_high
            {
                if rule.new_version != ver {
                    parsed.version = Some(rule.new_version);
                    level = E_POLICY_LEVEL_APP;
                }
                break;
            }
        }
    }
    if !pdw_policies_applied.is_null() {
        pdw_policies_applied.write_unaligned(level);
    }
    let post = parsed.format();
    write_wide_sized(&post, pwz_post_policy, pcch_post_policy)
}

fn binding_policy_manager_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            policy_mgr_qi as *const () as usize,
            com_add_ref::<BindingPolicyManager> as *const () as usize,
            com_release::<BindingPolicyManager> as *const () as usize,
            policy_mgr_modify as *const () as usize,
            policy_mgr_evaluate as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported entry point (`mscorwks.dll!GetCLRIdentityManager`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetCLRIdentityManager(
    riid: *const Guid,
    pp_manager: *mut *mut c_void,
) -> HRESULT {
    if pp_manager.is_null()
        || inaccessible(pp_manager as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_manager.write_unaligned(null_mut());
    if riid.is_null() || inaccessible(riid as usize, size_of::<Guid>(), false).is_some() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_ICLRAssemblyIdentityManager || iid == IID_IUnknown {
        let obj = ComObj::new(asm_id_manager_vtable(), ClrAsmIdManager);
        pp_manager.write_unaligned(obj.cast());
        S_OK
    } else if iid == IID_ICLRHostBindingPolicyManager {
        let obj = ComObj::new(binding_policy_manager_vtable(), BindingPolicyManager);
        pp_manager.write_unaligned(obj.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::misc::fusion::{
        CreateAssemblyNameObject, CANOF_PARSE_DISPLAY_NAME,
    };
    use crate::strings::from_wide;

    #[test]
    fn identity_manager_inspects_stream_probing_refs_and_strong_name() {
        let entry: unsafe extern "win64" fn(*const Guid, *mut *mut c_void) -> HRESULT =
            GetCLRIdentityManager;
        assert_eq!(
            crate::lookup("mscorwks.dll", "GetCLRIdentityManager"),
            Some(entry as *const ())
        );

        unsafe {
            assert_eq!(
                GetCLRIdentityManager(&IID_ICLRAssemblyIdentityManager, null_mut()),
                E_POINTER
            );
            let mut mgr = null_mut();
            let bad_iid = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(GetCLRIdentityManager(&bad_iid, &raw mut mgr), E_NOINTERFACE);
            assert!(mgr.is_null());

            assert_eq!(
                GetCLRIdentityManager(&IID_ICLRAssemblyIdentityManager, &raw mut mgr),
                S_OK
            );
            assert!(!mgr.is_null());

            // Build synthetic managed image with two AssemblyRefs and write it to guest VFS.
            let mut b = TestAsmBuilder::new("HostApp");
            b.add_assembly_ref("DepAlpha");
            b.add_assembly_ref("DepBeta");
            let raw = b.build();

            let root = std::env::temp_dir().join(format!("clr_id_mgr_{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            let prefix = format!(r"C:\test_clr_id_mgr_{}", std::process::id());
            crate::path::add_mount(&prefix, &root);
            std::fs::write(root.join("host.dll"), &raw).unwrap();
            let file_w = to_wide_z(&format!(r"{prefix}\host.dll"));

            // GetBindingIdentityFromFile: size probe then fill.
            let mut cch = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    4,
                    &[file_w.as_ptr() as u64, 0, 0, (&raw mut cch) as u64],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            let mut buf = vec![0u16; cch as usize];
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    4,
                    &[
                        file_w.as_ptr() as u64,
                        0,
                        buf.as_mut_ptr() as u64,
                        (&raw mut cch) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let binding = from_wide(buf.as_ptr());
            assert!(binding.starts_with("HostApp, Version=1.0.0.0, Culture=neutral"));

            // GetBindingIdentityFromStream via CreateConfigStream.
            let mut stream = null_mut();
            assert_eq!(super::super::CreateConfigStream(file_w.as_ptr(), &raw mut stream), S_OK);
            let mut scch = buf.len() as u32;
            let mut sbuf = vec![0u16; buf.len()];
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    5,
                    &[
                        stream as u64,
                        0,
                        sbuf.as_mut_ptr() as u64,
                        (&raw mut scch) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(sbuf.as_ptr()), binding);
            assert_eq!(com_call_release(stream), 0);

            // Exclude list with DepAlpha -> GetReferencedAssembliesFromFile yields only DepBeta.
            let excl_name = to_wide_z("DepAlpha");
            let excl_ptrs = [excl_name.as_ptr()];
            let mut excl_list = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    3,
                    &[excl_ptrs.as_ptr() as u64, 1, (&raw mut excl_list) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            // Verify IsAssemblyReferenceInList with Fusion IAssemblyName.
            let mut asm_name = null_mut();
            assert_eq!(
                CreateAssemblyNameObject(
                    &raw mut asm_name,
                    to_wide_z("DepAlpha, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null")
                        .as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(excl_list, 4, &[asm_name as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_release(asm_name), 0);

            let mut ref_enum = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    6,
                    &[
                        file_w.as_ptr() as u64,
                        0,
                        excl_list as u64,
                        (&raw mut ref_enum) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut rbuf = [0u16; 256];
            let mut rcch = rbuf.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ref_enum,
                    3,
                    &[0, rbuf.as_mut_ptr() as u64, (&raw mut rcch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(from_wide(rbuf.as_ptr()).starts_with("DepBeta, Version="));
            assert_eq!(
                com_call_slot_raw(
                    ref_enum,
                    3,
                    &[1, rbuf.as_mut_ptr() as u64, (&raw mut rcch) as u64],
                )
                .unwrap() as HRESULT,
                E_NO_MORE_ITEMS
            );
            assert_eq!(com_call_release(ref_enum), 0);
            assert_eq!(com_call_release(excl_list), 0);

            // GetProbingAssembliesFromReference + IsStronglyNamed.
            let strong_ref =
                to_wide_z("LibX, Version=1.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089");
            let mut is_strong: BOOL = 0;
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    9,
                    &[strong_ref.as_ptr() as u64, (&raw mut is_strong) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(is_strong, TRUE);

            let mut probe_enum = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    8,
                    &[0x8664, 0, strong_ref.as_ptr() as u64, (&raw mut probe_enum) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            for (idx, suffix) in [
                (0u32, "processorArchitecture=AMD64"),
                (1u32, "processorArchitecture=MSIL"),
            ] {
                let mut pcch = rbuf.len() as u32;
                assert_eq!(
                    com_call_slot_raw(
                        probe_enum,
                        3,
                        &[idx as u64, rbuf.as_mut_ptr() as u64, (&raw mut pcch) as u64],
                    )
                    .unwrap() as HRESULT,
                    S_OK
                );
                assert!(from_wide(rbuf.as_ptr()).ends_with(suffix));
            }
            assert_eq!(com_call_release(probe_enum), 0);
            assert_eq!(com_call_release(mgr), 0);

            let _ = std::fs::remove_file(root.join("host.dll"));
            let _ = std::fs::remove_dir(root);
        }
    }

    #[test]
    fn host_binding_policy_manager_modifies_chains_and_evaluates() {
        unsafe {
            let mut pm = null_mut();
            assert_eq!(
                GetCLRIdentityManager(&IID_ICLRHostBindingPolicyManager, &raw mut pm),
                S_OK
            );
            let src =
                to_wide_z("DemoLib, Version=1.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089");
            let mid =
                to_wide_z("DemoLib, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089");
            let dst =
                to_wide_z("DemoLib, Version=3.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089");

            // Add 1.0.0.0 -> 2.0.0.0.
            let mut need = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    pm,
                    3,
                    &[
                        src.as_ptr() as u64,
                        mid.as_ptr() as u64,
                        0,
                        0,
                        HOST_BINDING_POLICY_MODIFY_DEFAULT as u64,
                        0,
                        (&raw mut need) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            let mut xml1 = vec![0u8; need as usize];
            assert_eq!(
                com_call_slot_raw(
                    pm,
                    3,
                    &[
                        src.as_ptr() as u64,
                        mid.as_ptr() as u64,
                        0,
                        0,
                        HOST_BINDING_POLICY_MODIFY_DEFAULT as u64,
                        xml1.as_mut_ptr() as u64,
                        (&raw mut need) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            // Chain 2.0.0.0 -> 3.0.0.0; 1.0.0.0 must now evaluate to 3.0.0.0.
            let mut need2 = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    pm,
                    3,
                    &[
                        mid.as_ptr() as u64,
                        dst.as_ptr() as u64,
                        xml1.as_ptr() as u64,
                        xml1.len() as u64,
                        HOST_BINDING_POLICY_MODIFY_CHAIN as u64,
                        0,
                        (&raw mut need2) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            let mut xml2 = vec![0u8; need2 as usize];
            assert_eq!(
                com_call_slot_raw(
                    pm,
                    3,
                    &[
                        mid.as_ptr() as u64,
                        dst.as_ptr() as u64,
                        xml1.as_ptr() as u64,
                        xml1.len() as u64,
                        HOST_BINDING_POLICY_MODIFY_CHAIN as u64,
                        xml2.as_mut_ptr() as u64,
                        (&raw mut need2) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut post_buf = [0u16; 256];
            let mut post_cch = post_buf.len() as u32;
            let mut level = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    pm,
                    4,
                    &[
                        src.as_ptr() as u64,
                        xml2.as_ptr() as u64,
                        xml2.len() as u64,
                        post_buf.as_mut_ptr() as u64,
                        (&raw mut post_cch) as u64,
                        (&raw mut level) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(level, E_POLICY_LEVEL_APP);
            assert_eq!(
                from_wide(post_buf.as_ptr()),
                "DemoLib, Version=3.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089"
            );
            assert_eq!(com_call_release(pm), 0);
        }
    }
}
