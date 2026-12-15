//! SxS / ClickOnce isolation identity authorities (`mscorwks.dll!GetIdentityAuthority`,
//! `mscorwks.dll!GetAppIdAuthority`).
//!
//! Verified against Windows 10 SDK `isolation.h` (10.0.16299.0) and .NET
//! `System.Deployment.Internal.Isolation.IsolationInterop`:
//! - `IIdentityAuthority` (`{261a6983-c35d-4d0d-aa5b-7867259e77bc}`, 20 methods)
//! - `IDefinitionIdentity` (`{587bf538-4d90-4a3c-9ef1-58a200a8a9e7}`)
//! - `IReferenceIdentity` (`{6eaf5ace-7917-4f3c-b129-e046a9704766}`)
//! - `IEnumIDENTITY_ATTRIBUTE` (`{9cdaae75-246e-4b00-a26d-b9aec137a3eb}`)
//! - `IAppIdAuthority` (`{8c87810c-2541-4f75-b2d0-9af515488e23}`, 16 methods)
//! - `IDefinitionAppId` (`{d91e12d8-98ed-47fa-9936-39421283d59b}`)
//! - `IReferenceAppId` (`{054f0bef-9e45-4363-8f5a-2f8e142d9a3b}`)
//! - `IEnumDefinitionIdentity` (`{f3549d9c-fc73-4793-9c00-1cd204254c0c}`)
//! - `IEnumReferenceIdentity` (`{b30352cf-23da-4577-9b3f-b4e6573be53b}`)

use crate::com::{
    com_add_ref, com_from_iface, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::{Mutex, OnceLock};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;

pub(super) const IID_IReferenceIdentity: Guid = guid("6eaf5ace-7917-4f3c-b129-e046a9704766");
pub(super) const IID_IDefinitionIdentity: Guid = guid("587bf538-4d90-4a3c-9ef1-58a200a8a9e7");
pub(super) const IID_IEnumIDENTITY_ATTRIBUTE: Guid = guid("9cdaae75-246e-4b00-a26d-b9aec137a3eb");
pub(super) const IID_IIdentityAuthority: Guid = guid("261a6983-c35d-4d0d-aa5b-7867259e77bc");
pub(super) const IID_IDefinitionAppId: Guid = guid("d91e12d8-98ed-47fa-9936-39421283d59b");
pub(super) const IID_IReferenceAppId: Guid = guid("054f0bef-9e45-4363-8f5a-2f8e142d9a3b");
pub(super) const IID_IEnumDefinitionIdentity: Guid = guid("f3549d9c-fc73-4793-9c00-1cd204254c0c");
pub(super) const IID_IEnumReferenceIdentity: Guid = guid("b30352cf-23da-4577-9b3f-b4e6573be53b");
pub(super) const IID_IAppIdAuthority: Guid = guid("8c87810c-2541-4f75-b2d0-9af515488e23");

const FLAG_MAKE_READONLY: u32 = 0x2;
const FLAG_CANONICAL: u32 = 0x1;
const FLAG_IGNORE_VERSION: u32 = 0x1;
const FLAG_EXACT_MATCH: u32 = 0x1;

#[repr(C)]
#[derive(Clone, Copy)]
struct IdentityAttribute {
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    psz_value: LPCWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IdentityAttributeBlob {
    ofs_namespace: u32,
    ofs_name: u32,
    ofs_value: u32,
}

const _: () = assert!(size_of::<IdentityAttribute>() == 24);
const _: () = assert!(size_of::<IdentityAttributeBlob>() == 12);

// ---------------------------------------------------------------------------
// Core helpers: CoTaskMem string allocation, guest string reading, FNV-1a
// ---------------------------------------------------------------------------

unsafe fn alloc_cotask_wide(s: &str) -> Result<LPWSTR, HRESULT> {
    let words = to_wide_z(s);
    let bytes = words.len() * 2;
    let raw = CoTaskMemAlloc(bytes);
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), raw.cast::<u8>(), bytes);
    Ok(raw.cast())
}

unsafe fn read_wide_required(p: LPCWSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    read_terminated_text(p as usize, true, 32768).map_err(|_| E_POINTER)
}

unsafe fn read_wide_optional(p: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    read_terminated_text(p as usize, true, 32768)
        .map(Some)
        .map_err(|_| E_POINTER)
}

unsafe fn write_out_ptr(out: *mut *mut c_void, val: *mut c_void) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_out_lpwstr(out: *mut LPWSTR, val: LPWSTR) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<LPWSTR>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_out_bool(out: *mut BOOL, val: bool) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<BOOL>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(if val { TRUE } else { FALSE });
    S_OK
}

unsafe fn write_out_u64(out: *mut u64, val: u64) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<u64>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_out_usize(out: *mut usize, val: usize) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<usize>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

fn fnv1a_64(s: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

// ---------------------------------------------------------------------------
// Identity model (shared by IDefinitionIdentity and IReferenceIdentity)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct IdentityData {
    // Keyed by (lowercased namespace, lowercased name) -> (display namespace, display name, value).
    attrs: BTreeMap<(String, String), (Option<String>, String, String)>,
    read_only: bool,
}

fn canonical_attr_name(ns: Option<&str>, name: &str) -> String {
    if ns.is_none() {
        match name.to_ascii_lowercase().as_str() {
            "name" => return "Name".to_string(),
            "version" => return "Version".to_string(),
            "culture" => return "Culture".to_string(),
            "publickeytoken" => return "PublicKeyToken".to_string(),
            "processorarchitecture" => return "ProcessorArchitecture".to_string(),
            "type" => return "Type".to_string(),
            "language" => return "Language".to_string(),
            _ => {}
        }
    }
    name.to_string()
}

fn attr_key(ns: Option<&str>, name: &str) -> (String, String) {
    (
        ns.unwrap_or("").to_ascii_lowercase(),
        name.to_ascii_lowercase(),
    )
}

fn is_known_null_ns_attr(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "name"
            | "version"
            | "culture"
            | "publickeytoken"
            | "processorarchitecture"
            | "type"
            | "language"
            | "versionscope"
            | "custom"
            | "retargetable"
            | "contenttype"
    )
}

impl IdentityData {
    fn set(&mut self, ns: Option<&str>, name: &str, value: Option<&str>) -> Result<(), HRESULT> {
        if self.read_only {
            return Err(E_ACCESSDENIED);
        }
        if name.is_empty() {
            return Err(E_INVALIDARG);
        }
        let ns_clean = ns.filter(|s| !s.is_empty());
        let key = attr_key(ns_clean, name);
        match value {
            Some(v) => {
                let display = canonical_attr_name(ns_clean, name);
                self.attrs
                    .insert(key, (ns_clean.map(str::to_string), display, v.to_string()));
            }
            None => {
                self.attrs.remove(&key);
            }
        }
        Ok(())
    }

    fn get(&self, ns: Option<&str>, name: &str) -> Option<&str> {
        let ns_clean = ns.filter(|s| !s.is_empty());
        let key = attr_key(ns_clean, name);
        self.attrs.get(&key).map(|(_, _, v)| v.as_str())
    }

    fn parse(text: &str, flags: u32) -> Result<Self, HRESULT> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut data = IdentityData::default();
        let allow_unknown = (flags & 0x1) != 0;
        let mut first = true;
        for raw_part in trimmed.split(',') {
            let part = raw_part.trim();
            if part.is_empty() {
                return Err(E_INVALIDARG);
            }
            if let Some((lhs, rhs)) = part.split_once('=') {
                let lhs = lhs.trim();
                let mut val = rhs.trim();
                if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                    val = &val[1..val.len() - 1];
                }
                if lhs.is_empty() {
                    return Err(E_INVALIDARG);
                }
                let (ns, name) = match lhs.split_once(':') {
                    Some((n, k)) if !n.is_empty() && !k.is_empty() => (Some(n.trim()), k.trim()),
                    Some(_) => return Err(E_INVALIDARG),
                    None => (None, lhs),
                };
                if ns.is_none() && !allow_unknown && !is_known_null_ns_attr(name) {
                    return Err(E_INVALIDARG);
                }
                let key = attr_key(ns, name);
                if data.attrs.contains_key(&key) {
                    return Err(E_INVALIDARG);
                }
                data.set(ns, name, Some(val))?;
            } else if first {
                // Leading simple assembly name: `MyAsm, Version=...`
                data.set(None, "Name", Some(part))?;
            } else {
                return Err(E_INVALIDARG);
            }
            first = false;
        }
        data.read_only = (flags & FLAG_MAKE_READONLY) != 0;
        Ok(data)
    }

    fn format(&self, flags: u32) -> String {
        let canonical = (flags & FLAG_CANONICAL) != 0;
        if canonical {
            let mut parts = Vec::with_capacity(self.attrs.len());
            for ((ns_k, name_k), (_, _, val)) in &self.attrs {
                let v = val.to_ascii_lowercase();
                if ns_k.is_empty() {
                    parts.push(format!("{name_k}={v}"));
                } else {
                    parts.push(format!("{ns_k}:{name_k}={v}"));
                }
            }
            return parts.join(", ");
        }

        let mut parts = Vec::with_capacity(self.attrs.len());
        let mut emitted = Vec::new();
        if let Some((_, _, name_val)) = self.attrs.get(&(String::new(), "name".to_string())) {
            parts.push(name_val.clone());
            emitted.push((String::new(), "name".to_string()));
        }
        for well_known in [
            "version",
            "culture",
            "publickeytoken",
            "processorarchitecture",
            "type",
            "language",
        ] {
            let key = (String::new(), well_known.to_string());
            if let Some((_, disp, val)) = self.attrs.get(&key) {
                parts.push(format!("{disp}={val}"));
                emitted.push(key);
            }
        }
        for (key, (ns, disp, val)) in &self.attrs {
            if emitted.contains(key) {
                continue;
            }
            if let Some(ns) = ns {
                parts.push(format!("{ns}:{disp}={val}"));
            } else {
                parts.push(format!("{disp}={val}"));
            }
        }
        parts.join(", ")
    }

    fn key_form(&self, ignore_version: bool) -> String {
        let mut parts = Vec::with_capacity(self.attrs.len());
        for ((ns_k, name_k), (_, _, val)) in &self.attrs {
            if ignore_version && ns_k.is_empty() && name_k == "version" {
                continue;
            }
            let v = val.to_ascii_lowercase();
            if ns_k.is_empty() {
                parts.push(format!("{name_k}={v}"));
            } else {
                parts.push(format!("{ns_k}:{name_k}={v}"));
            }
        }
        parts.join(",")
    }

    fn equals(&self, other: &Self, ignore_version: bool) -> bool {
        self.key_form(ignore_version) == other.key_form(ignore_version)
    }

    fn matches_reference(&self, reference: &Self, exact: bool) -> bool {
        if exact {
            return self.equals(reference, false);
        }
        for (key, (_, _, ref_val)) in &reference.attrs {
            match self.attrs.get(key) {
                Some((_, _, def_val)) if def_val.eq_ignore_ascii_case(ref_val) => {}
                _ => return false,
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// IEnumIDENTITY_ATTRIBUTE
// ---------------------------------------------------------------------------

struct AttrEntry {
    ns: Option<Box<[u16]>>,
    name: Box<[u16]>,
    value: Box<[u16]>,
}

struct EnumIdentityAttrState {
    entries: Vec<AttrEntry>,
    index: Mutex<usize>,
}

impl EnumIdentityAttrState {
    fn from_identity(data: &IdentityData) -> Self {
        let mut entries = Vec::with_capacity(data.attrs.len());
        for (ns, name, value) in data.attrs.values() {
            entries.push(AttrEntry {
                ns: ns.as_deref().map(|s| to_wide_z(s).into_boxed_slice()),
                name: to_wide_z(name).into_boxed_slice(),
                value: to_wide_z(value).into_boxed_slice(),
            });
        }
        Self {
            entries,
            index: Mutex::new(0),
        }
    }

    fn entry_blob_size(entry: &AttrEntry) -> usize {
        let ns_bytes = entry.ns.as_ref().map_or(0, |w| w.len() * 2);
        size_of::<IdentityAttributeBlob>() + ns_bytes + entry.name.len() * 2 + entry.value.len() * 2
    }
}

type EnumAttrObj = ComObj<EnumIdentityAttrState>;

unsafe extern "win64" fn enum_attr_qi(
    this: *mut EnumAttrObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumIDENTITY_ATTRIBUTE])
}

unsafe extern "win64" fn enum_attr_next(
    this: *mut EnumAttrObj,
    celt: usize,
    rg_attrs: *mut IdentityAttribute,
    pcelt_written: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 1 && pcelt_written.is_null() {
        return E_POINTER;
    }
    if !pcelt_written.is_null()
        && inaccessible(pcelt_written as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    if celt > 0 {
        let Some(total) = celt.checked_mul(size_of::<IdentityAttribute>()) else {
            return E_INVALIDARG;
        };
        if rg_attrs.is_null() || inaccessible(rg_attrs as usize, total, true).is_some() {
            return E_POINTER;
        }
    }
    let state = ComObj::inner(this);
    let mut idx = state.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut written = 0usize;
    while written < celt && *idx < state.entries.len() {
        let e = &state.entries[*idx];
        let item = IdentityAttribute {
            psz_namespace: e.ns.as_ref().map_or(null(), |w| w.as_ptr()),
            psz_name: e.name.as_ptr(),
            psz_value: e.value.as_ptr(),
        };
        rg_attrs.add(written).write_unaligned(item);
        *idx += 1;
        written += 1;
    }
    if !pcelt_written.is_null() {
        pcelt_written.write_unaligned(written);
    }
    if written == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_attr_current_into_buffer(
    this: *mut EnumAttrObj,
    cb_available: usize,
    pb_data: *mut u8,
    pcb_used: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb_used.is_null() || inaccessible(pcb_used as usize, size_of::<usize>(), true).is_some() {
        return E_POINTER;
    }
    let state = ComObj::inner(this);
    let mut idx = state.index.lock().unwrap_or_else(|e| e.into_inner());
    if *idx >= state.entries.len() {
        pcb_used.write_unaligned(0);
        return S_OK;
    }
    let e = &state.entries[*idx];
    let needed = EnumIdentityAttrState::entry_blob_size(e);
    pcb_used.write_unaligned(needed);
    if cb_available < needed {
        return E_INSUFFICIENT_BUFFER;
    }
    if pb_data.is_null() || inaccessible(pb_data as usize, needed, true).is_some() {
        return E_POINTER;
    }
    let mut pos = size_of::<IdentityAttributeBlob>();
    let ofs_namespace = if let Some(ns) = &e.ns {
        let start = pos as u32;
        let bytes = ns.len() * 2;
        copy_nonoverlapping(ns.as_ptr().cast::<u8>(), pb_data.add(pos), bytes);
        pos += bytes;
        start
    } else {
        0
    };
    let ofs_name = pos as u32;
    let name_bytes = e.name.len() * 2;
    copy_nonoverlapping(e.name.as_ptr().cast::<u8>(), pb_data.add(pos), name_bytes);
    pos += name_bytes;

    let ofs_value = pos as u32;
    let val_bytes = e.value.len() * 2;
    copy_nonoverlapping(e.value.as_ptr().cast::<u8>(), pb_data.add(pos), val_bytes);

    let blob = IdentityAttributeBlob {
        ofs_namespace,
        ofs_name,
        ofs_value,
    };
    pb_data.cast::<IdentityAttributeBlob>().write_unaligned(blob);
    *idx += 1;
    S_OK
}

unsafe extern "win64" fn enum_attr_skip(this: *mut EnumAttrObj, celt: usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let mut idx = state.index.lock().unwrap_or_else(|e| e.into_inner());
    let rem = state.entries.len().saturating_sub(*idx);
    if celt <= rem {
        *idx += celt;
        S_OK
    } else {
        *idx = state.entries.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_attr_reset(this: *mut EnumAttrObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    *state.index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_attr_clone(
    this: *mut EnumAttrObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let pos = *state.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned_entries = state
        .entries
        .iter()
        .map(|e| AttrEntry {
            ns: e.ns.clone(),
            name: e.name.clone(),
            value: e.value.clone(),
        })
        .collect();
    let obj = ComObj::new(
        enum_attr_vtable(),
        EnumIdentityAttrState {
            entries: cloned_entries,
            index: Mutex::new(pos),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn enum_attr_current_size(
    this: *mut EnumAttrObj,
    pcb_required: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let idx = *state.index.lock().unwrap_or_else(|e| e.into_inner());
    let needed = state
        .entries
        .get(idx)
        .map_or(0, EnumIdentityAttrState::entry_blob_size);
    write_out_usize(pcb_required, needed)
}

fn enum_attr_vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_attr_qi as *const () as usize,
            com_add_ref::<EnumIdentityAttrState> as *const () as usize,
            com_release::<EnumIdentityAttrState> as *const () as usize,
            enum_attr_next as *const () as usize,
            enum_attr_current_into_buffer as *const () as usize,
            enum_attr_skip as *const () as usize,
            enum_attr_reset as *const () as usize,
            enum_attr_clone as *const () as usize,
            enum_attr_current_size as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDefinitionIdentity & IReferenceIdentity COM objects
// ---------------------------------------------------------------------------

struct IdentityInner {
    is_definition: bool,
    data: Mutex<IdentityData>,
}

type IdentityObj = ComObj<IdentityInner>;

unsafe extern "win64" fn def_id_qi(
    this: *mut IdentityObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDefinitionIdentity])
}

unsafe extern "win64" fn ref_id_qi(
    this: *mut IdentityObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IReferenceIdentity])
}

unsafe extern "win64" fn id_get_attribute(
    this: *mut IdentityObj,
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    ppsz_value: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_value, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ns = match read_wide_optional(psz_namespace) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let name = match read_wide_required(psz_name) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let inner = ComObj::inner(this);
    let data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let Some(val) = data.get(ns.as_deref(), &name) else {
        return S_OK;
    };
    match alloc_cotask_wide(val) {
        Ok(ptr) => {
            ppsz_value.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn id_set_attribute(
    this: *mut IdentityObj,
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    psz_value: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ns = match read_wide_optional(psz_namespace) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let name = match read_wide_required(psz_name) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let value = match read_wide_optional(psz_value) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let inner = ComObj::inner(this);
    let mut data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
    match data.set(ns.as_deref(), &name, value.as_deref()) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn id_enum_attributes(
    this: *mut IdentityObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let obj = ComObj::new(enum_attr_vtable(), EnumIdentityAttrState::from_identity(&data));
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn id_clone(
    this: *mut IdentityObj,
    c_deltas: usize,
    rg_deltas: *const IdentityAttribute,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_out, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if c_deltas > 0 {
        let Some(total) = c_deltas.checked_mul(size_of::<IdentityAttribute>()) else {
            return E_INVALIDARG;
        };
        if rg_deltas.is_null() || inaccessible(rg_deltas as usize, total, false).is_some() {
            return E_POINTER;
        }
    }
    let inner = ComObj::inner(this);
    let mut cloned = inner.data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    cloned.read_only = false;
    for i in 0..c_deltas {
        let delta = rg_deltas.add(i).read_unaligned();
        let ns = match read_wide_optional(delta.psz_namespace) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let name = match read_wide_required(delta.psz_name) {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => return E_INVALIDARG,
            Err(hr) => return hr,
        };
        let val = match read_wide_optional(delta.psz_value) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Err(hr) = cloned.set(ns.as_deref(), &name, val.as_deref()) {
            return hr;
        }
    }
    let ptr = alloc_identity(cloned, inner.is_definition);
    pp_out.write_unaligned(ptr);
    S_OK
}

fn def_id_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            def_id_qi as *const () as usize,
            com_add_ref::<IdentityInner> as *const () as usize,
            com_release::<IdentityInner> as *const () as usize,
            id_get_attribute as *const () as usize,
            id_set_attribute as *const () as usize,
            id_enum_attributes as *const () as usize,
            id_clone as *const () as usize,
        ]
    })
}

fn ref_id_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ref_id_qi as *const () as usize,
            com_add_ref::<IdentityInner> as *const () as usize,
            com_release::<IdentityInner> as *const () as usize,
            id_get_attribute as *const () as usize,
            id_set_attribute as *const () as usize,
            id_enum_attributes as *const () as usize,
            id_clone as *const () as usize,
        ]
    })
}

fn alloc_identity(data: IdentityData, is_definition: bool) -> *mut c_void {
    let vtbl = if is_definition {
        def_id_vtable()
    } else {
        ref_id_vtable()
    };
    ComObj::new(
        vtbl,
        IdentityInner {
            is_definition,
            data: Mutex::new(data),
        },
    )
    .cast()
}

/// Manifest attributes are already parsed. A display string would reparse
/// punctuation in values and can lose the distinction between language and culture.
pub(in crate::misc) fn create_manifest_identity(
    attrs: &BTreeMap<String, String>,
    is_definition: bool,
) -> Result<*mut c_void, HRESULT> {
    if attrs.get("name").is_none_or(String::is_empty) {
        return Err(E_INVALIDARG);
    }
    let mut data = IdentityData::default();
    for (name, value) in attrs {
        if name.contains('\0') || value.contains('\0') {
            return Err(E_INVALIDARG);
        }
        data.set(None, name, Some(value))?;
    }
    Ok(alloc_identity(data, is_definition))
}

pub(super) fn create_identity_from_display(
    display: &str,
    is_definition: bool,
) -> Result<*mut c_void, HRESULT> {
    let data = IdentityData::parse(display, 0)?;
    Ok(alloc_identity(data, is_definition))
}

unsafe fn extract_identity(ptr: *mut c_void, expect_def: bool) -> Result<IdentityData, HRESULT> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<usize>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    let expected_vtbl = if expect_def {
        def_id_vtable()
    } else {
        ref_id_vtable()
    };
    let Some(obj) = com_from_iface::<IdentityInner>(ptr, expected_vtbl) else {
        return Err(E_INVALIDARG);
    };
    Ok(obj.inner.data.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

// ---------------------------------------------------------------------------
// IIdentityAuthority (20 methods, slots 3..22)
// ---------------------------------------------------------------------------

struct IdentityAuthority;
type IdentityAuthorityObj = ComObj<IdentityAuthority>;

unsafe extern "win64" fn ia_qi(
    this: *mut IdentityAuthorityObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IIdentityAuthority])
}

unsafe fn ia_text_to_id(
    flags: u32,
    psz_identity: LPCWSTR,
    pp_out: *mut *mut c_void,
    is_definition: bool,
) -> HRESULT {
    if write_out_ptr(pp_out, null_mut()) != S_OK {
        return E_POINTER;
    }
    let text = match read_wide_required(psz_identity) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    match IdentityData::parse(&text, flags) {
        Ok(data) => {
            pp_out.write_unaligned(alloc_identity(data, is_definition));
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn ia_id_to_text(
    flags: u32,
    id_ptr: *mut c_void,
    ppsz_out: *mut LPWSTR,
    expect_def: bool,
) -> HRESULT {
    if write_out_lpwstr(ppsz_out, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_identity(id_ptr, expect_def) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let text = data.format(flags);
    match alloc_cotask_wide(&text) {
        Ok(ptr) => {
            ppsz_out.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn ia_id_to_text_buffer(
    flags: u32,
    id_ptr: *mut c_void,
    cch_buf: usize,
    wch_buf: LPWSTR,
    pcch_written: *mut usize,
    expect_def: bool,
) -> HRESULT {
    if pcch_written.is_null()
        || inaccessible(pcch_written as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    let data = match extract_identity(id_ptr, expect_def) {
        Ok(d) => d,
        Err(hr) => {
            pcch_written.write_unaligned(0);
            return hr;
        }
    };
    let words = to_wide_z(&data.format(flags));
    pcch_written.write_unaligned(words.len());
    if cch_buf < words.len() {
        return E_INSUFFICIENT_BUFFER;
    }
    let bytes = words.len() * 2;
    if wch_buf.is_null() || inaccessible(wch_buf as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), wch_buf.cast::<u8>(), bytes);
    S_OK
}

unsafe fn ia_id_to_text_len(
    flags: u32,
    id_ptr: *mut c_void,
    pcch_required: *mut usize,
    expect_def: bool,
) -> HRESULT {
    if pcch_required.is_null()
        || inaccessible(pcch_required as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    let data = match extract_identity(id_ptr, expect_def) {
        Ok(d) => d,
        Err(hr) => {
            pcch_required.write_unaligned(0);
            return hr;
        }
    };
    let words = to_wide_z(&data.format(flags));
    pcch_required.write_unaligned(words.len());
    S_OK
}

unsafe extern "win64" fn ia_text_to_definition(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    psz_identity: LPCWSTR,
    pp_def: *mut *mut c_void,
) -> HRESULT {
    ia_text_to_id(flags, psz_identity, pp_def, true)
}

unsafe extern "win64" fn ia_text_to_reference(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    psz_identity: LPCWSTR,
    pp_ref: *mut *mut c_void,
) -> HRESULT {
    ia_text_to_id(flags, psz_identity, pp_ref, false)
}

unsafe extern "win64" fn ia_definition_to_text(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    ppsz_out: *mut LPWSTR,
) -> HRESULT {
    ia_id_to_text(flags, p_def, ppsz_out, true)
}

unsafe extern "win64" fn ia_definition_to_text_buffer(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    cch_buf: usize,
    wch_buf: LPWSTR,
    pcch_written: *mut usize,
) -> HRESULT {
    ia_id_to_text_buffer(flags, p_def, cch_buf, wch_buf, pcch_written, true)
}

unsafe extern "win64" fn ia_reference_to_text(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    ppsz_out: *mut LPWSTR,
) -> HRESULT {
    ia_id_to_text(flags, p_ref, ppsz_out, false)
}

unsafe extern "win64" fn ia_reference_to_text_buffer(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    cch_buf: usize,
    wch_buf: LPWSTR,
    pcch_written: *mut usize,
) -> HRESULT {
    ia_id_to_text_buffer(flags, p_ref, cch_buf, wch_buf, pcch_written, false)
}

unsafe extern "win64" fn ia_are_definitions_equal(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p1: *mut c_void,
    p2: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(d1), Ok(d2)) = (extract_identity(p1, true), extract_identity(p2, true)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if d1.equals(&d2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn ia_are_references_equal(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p1: *mut c_void,
    p2: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(r1), Ok(r2)) = (extract_identity(p1, false), extract_identity(p2, false)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if r1.equals(&r2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn ia_are_textual_equal(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    left: LPCWSTR,
    right: LPCWSTR,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(l), Ok(r)) = (read_wide_required(left), read_wide_required(right)) else {
        return E_INVALIDARG;
    };
    let (Ok(d1), Ok(d2)) = (IdentityData::parse(&l, 0), IdentityData::parse(&r, 0)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if d1.equals(&d2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn ia_does_def_match_ref(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    p_ref: *mut c_void,
    pf_matches: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_matches, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(d), Ok(r)) = (extract_identity(p_def, true), extract_identity(p_ref, false)) else {
        return E_INVALIDARG;
    };
    pf_matches.write_unaligned(
        if d.matches_reference(&r, (flags & FLAG_EXACT_MATCH) != 0) {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn ia_does_textual_def_match_ref(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    psz_def: LPCWSTR,
    psz_ref: LPCWSTR,
    pf_matches: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_matches, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(sd), Ok(sr)) = (read_wide_required(psz_def), read_wide_required(psz_ref)) else {
        return E_INVALIDARG;
    };
    let (Ok(d), Ok(r)) = (IdentityData::parse(&sd, 0), IdentityData::parse(&sr, 0)) else {
        return E_INVALIDARG;
    };
    pf_matches.write_unaligned(
        if d.matches_reference(&r, (flags & FLAG_EXACT_MATCH) != 0) {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn ia_hash_reference(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    pull_key: *mut u64,
) -> HRESULT {
    if write_out_u64(pull_key, 0) != S_OK {
        return E_POINTER;
    }
    let data = match extract_identity(p_ref, false) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    pull_key.write_unaligned(fnv1a_64(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)));
    S_OK
}

unsafe extern "win64" fn ia_hash_definition(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    pull_key: *mut u64,
) -> HRESULT {
    if write_out_u64(pull_key, 0) != S_OK {
        return E_POINTER;
    }
    let data = match extract_identity(p_def, true) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    pull_key.write_unaligned(fnv1a_64(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)));
    S_OK
}

unsafe extern "win64" fn ia_generate_def_key(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    ppsz_key: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_key, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_identity(p_def, true) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)) {
        Ok(ptr) => {
            ppsz_key.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ia_generate_ref_key(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    ppsz_key: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_key, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_identity(p_ref, false) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)) {
        Ok(ptr) => {
            ppsz_key.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ia_create_definition(
    _this: *mut IdentityAuthorityObj,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_new, null_mut()) != S_OK {
        return E_POINTER;
    }
    pp_new.write_unaligned(alloc_identity(IdentityData::default(), true));
    S_OK
}

unsafe extern "win64" fn ia_create_reference(
    _this: *mut IdentityAuthorityObj,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_new, null_mut()) != S_OK {
        return E_POINTER;
    }
    pp_new.write_unaligned(alloc_identity(IdentityData::default(), false));
    S_OK
}

unsafe extern "win64" fn ia_definition_to_text_len(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    pcch_required: *mut usize,
) -> HRESULT {
    ia_id_to_text_len(flags, p_def, pcch_required, true)
}

unsafe extern "win64" fn ia_reference_to_text_len(
    _this: *mut IdentityAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    pcch_required: *mut usize,
) -> HRESULT {
    ia_id_to_text_len(flags, p_ref, pcch_required, false)
}

fn identity_authority_vtable() -> *const usize {
    static VT: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ia_qi as *const () as usize,
            com_add_ref::<IdentityAuthority> as *const () as usize,
            com_release::<IdentityAuthority> as *const () as usize,
            ia_text_to_definition as *const () as usize,
            ia_text_to_reference as *const () as usize,
            ia_definition_to_text as *const () as usize,
            ia_definition_to_text_buffer as *const () as usize,
            ia_reference_to_text as *const () as usize,
            ia_reference_to_text_buffer as *const () as usize,
            ia_are_definitions_equal as *const () as usize,
            ia_are_references_equal as *const () as usize,
            ia_are_textual_equal as *const () as usize,
            ia_are_textual_equal as *const () as usize,
            ia_does_def_match_ref as *const () as usize,
            ia_does_textual_def_match_ref as *const () as usize,
            ia_hash_reference as *const () as usize,
            ia_hash_definition as *const () as usize,
            ia_generate_def_key as *const () as usize,
            ia_generate_ref_key as *const () as usize,
            ia_create_definition as *const () as usize,
            ia_create_reference as *const () as usize,
            ia_definition_to_text_len as *const () as usize,
            ia_reference_to_text_len as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumDefinitionIdentity & IEnumReferenceIdentity
// ---------------------------------------------------------------------------

struct EnumIdentityListState {
    is_definition: bool,
    items: Vec<IdentityData>,
    index: Mutex<usize>,
}

type EnumIdListObj = ComObj<EnumIdentityListState>;

unsafe extern "win64" fn enum_def_id_qi(
    this: *mut EnumIdListObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumDefinitionIdentity])
}

unsafe extern "win64" fn enum_ref_id_qi(
    this: *mut EnumIdListObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumReferenceIdentity])
}

unsafe extern "win64" fn enum_id_list_next(
    this: *mut EnumIdListObj,
    celt: usize,
    rg_out: *mut *mut c_void,
    pcelt_written: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 1 && pcelt_written.is_null() {
        return E_POINTER;
    }
    if !pcelt_written.is_null()
        && inaccessible(pcelt_written as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    if celt > 0 {
        let Some(total) = celt.checked_mul(size_of::<*mut c_void>()) else {
            return E_INVALIDARG;
        };
        if rg_out.is_null() || inaccessible(rg_out as usize, total, true).is_some() {
            return E_POINTER;
        }
    }
    let state = ComObj::inner(this);
    let mut idx = state.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut written = 0usize;
    while written < celt && *idx < state.items.len() {
        let ptr = alloc_identity(state.items[*idx].clone(), state.is_definition);
        rg_out.add(written).write_unaligned(ptr);
        *idx += 1;
        written += 1;
    }
    if !pcelt_written.is_null() {
        pcelt_written.write_unaligned(written);
    }
    if written == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_id_list_skip(this: *mut EnumIdListObj, celt: usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let mut idx = state.index.lock().unwrap_or_else(|e| e.into_inner());
    let rem = state.items.len().saturating_sub(*idx);
    if celt <= rem {
        *idx += celt;
        S_OK
    } else {
        *idx = state.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_id_list_reset(this: *mut EnumIdListObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    *state.index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_id_list_clone(
    this: *mut EnumIdListObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let state = ComObj::inner(this);
    let pos = *state.index.lock().unwrap_or_else(|e| e.into_inner());
    let vtbl = if state.is_definition {
        enum_def_id_vtable()
    } else {
        enum_ref_id_vtable()
    };
    let obj = ComObj::new(
        vtbl,
        EnumIdentityListState {
            is_definition: state.is_definition,
            items: state.items.clone(),
            index: Mutex::new(pos),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

fn enum_def_id_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_def_id_qi as *const () as usize,
            com_add_ref::<EnumIdentityListState> as *const () as usize,
            com_release::<EnumIdentityListState> as *const () as usize,
            enum_id_list_next as *const () as usize,
            enum_id_list_skip as *const () as usize,
            enum_id_list_reset as *const () as usize,
            enum_id_list_clone as *const () as usize,
        ]
    })
}

fn enum_ref_id_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_ref_id_qi as *const () as usize,
            com_add_ref::<EnumIdentityListState> as *const () as usize,
            com_release::<EnumIdentityListState> as *const () as usize,
            enum_id_list_next as *const () as usize,
            enum_id_list_skip as *const () as usize,
            enum_id_list_reset as *const () as usize,
            enum_id_list_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDefinitionAppId & IReferenceAppId
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct AppIdData {
    subscription_id: Option<String>,
    codebase: Option<String>,
    path: Vec<IdentityData>,
}

impl AppIdData {
    fn parse(text: &str, flags: u32) -> Result<Self, HRESULT> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(E_INVALIDARG);
        }
        let (codebase, rest) = match trimmed.split_once('#') {
            Some((cb, r)) => (Some(cb.trim().to_string()).filter(|s| !s.is_empty()), r.trim()),
            None => (None, trimmed),
        };
        if rest.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut path = Vec::new();
        for seg in rest.split('/') {
            let s = seg.trim();
            if s.is_empty() {
                return Err(E_INVALIDARG);
            }
            path.push(IdentityData::parse(s, flags)?);
        }
        Ok(Self {
            subscription_id: None,
            codebase,
            path,
        })
    }

    fn format(&self, flags: u32) -> String {
        let joined: Vec<String> = self.path.iter().map(|id| id.format(flags)).collect();
        let body = joined.join("/");
        match &self.codebase {
            Some(cb) if !cb.is_empty() => format!("{cb}#{body}"),
            _ => body,
        }
    }

    fn key_form(&self, ignore_version: bool) -> String {
        let joined: Vec<String> = self
            .path
            .iter()
            .map(|id| id.key_form(ignore_version))
            .collect();
        let body = joined.join("/");
        match &self.codebase {
            Some(cb) if !cb.is_empty() => format!("{}#{body}", cb.to_ascii_lowercase()),
            _ => body,
        }
    }

    fn equals(&self, other: &Self, ignore_version: bool) -> bool {
        self.key_form(ignore_version) == other.key_form(ignore_version)
    }

    fn matches_reference(&self, reference: &Self, exact: bool) -> bool {
        if let Some(ref_cb) = &reference.codebase {
            match &self.codebase {
                Some(def_cb) if def_cb.eq_ignore_ascii_case(ref_cb) => {}
                _ => return false,
            }
        }
        if self.path.len() != reference.path.len() {
            return false;
        }
        self.path
            .iter()
            .zip(&reference.path)
            .all(|(d, r)| d.matches_reference(r, exact))
    }
}

struct AppIdInner {
    is_definition: bool,
    data: Mutex<AppIdData>,
}

type AppIdObj = ComObj<AppIdInner>;

unsafe extern "win64" fn def_appid_qi(
    this: *mut AppIdObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDefinitionAppId])
}

unsafe extern "win64" fn ref_appid_qi(
    this: *mut AppIdObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IReferenceAppId])
}

unsafe extern "win64" fn appid_get_subscription(
    this: *mut AppIdObj,
    ppsz_sub: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_sub, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let data = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sub) = data.subscription_id.as_deref() else {
        return S_OK;
    };
    match alloc_cotask_wide(sub) {
        Ok(ptr) => {
            ppsz_sub.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn appid_put_subscription(
    this: *mut AppIdObj,
    psz_sub: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let sub = match read_wide_optional(psz_sub) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .subscription_id = sub;
    S_OK
}

unsafe extern "win64" fn appid_get_codebase(
    this: *mut AppIdObj,
    ppsz_cb: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_cb, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let data = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    let Some(cb) = data.codebase.as_deref() else {
        return S_OK;
    };
    match alloc_cotask_wide(cb) {
        Ok(ptr) => {
            ppsz_cb.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn appid_put_codebase(
    this: *mut AppIdObj,
    psz_cb: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cb = match read_wide_optional(psz_cb) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .codebase = cb;
    S_OK
}

unsafe extern "win64" fn appid_enum_app_path(
    this: *mut AppIdObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let items = inner
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .path
        .clone();
    let vtbl = if inner.is_definition {
        enum_def_id_vtable()
    } else {
        enum_ref_id_vtable()
    };
    let obj = ComObj::new(
        vtbl,
        EnumIdentityListState {
            is_definition: inner.is_definition,
            items,
            index: Mutex::new(0),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn def_appid_set_app_path(
    this: *mut AppIdObj,
    count: usize,
    rg_ids: *const *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if count > 0 {
        let Some(total) = count.checked_mul(size_of::<*mut c_void>()) else {
            return E_INVALIDARG;
        };
        if rg_ids.is_null() || inaccessible(rg_ids as usize, total, false).is_some() {
            return E_POINTER;
        }
    }
    let mut new_path = Vec::with_capacity(count);
    for i in 0..count {
        let id_ptr = rg_ids.add(i).read_unaligned();
        match extract_identity(id_ptr, true) {
            Ok(d) => new_path.push(d),
            Err(hr) => return hr,
        }
    }
    ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .path = new_path;
    S_OK
}

fn def_appid_vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            def_appid_qi as *const () as usize,
            com_add_ref::<AppIdInner> as *const () as usize,
            com_release::<AppIdInner> as *const () as usize,
            appid_get_subscription as *const () as usize,
            appid_put_subscription as *const () as usize,
            appid_get_codebase as *const () as usize,
            appid_put_codebase as *const () as usize,
            appid_enum_app_path as *const () as usize,
            def_appid_set_app_path as *const () as usize,
        ]
    })
}

fn ref_appid_vtable() -> *const usize {
    static VT: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ref_appid_qi as *const () as usize,
            com_add_ref::<AppIdInner> as *const () as usize,
            com_release::<AppIdInner> as *const () as usize,
            appid_get_subscription as *const () as usize,
            appid_put_subscription as *const () as usize,
            appid_get_codebase as *const () as usize,
            appid_put_codebase as *const () as usize,
            appid_enum_app_path as *const () as usize,
        ]
    })
}

fn alloc_appid(data: AppIdData, is_definition: bool) -> *mut c_void {
    let vtbl = if is_definition {
        def_appid_vtable()
    } else {
        ref_appid_vtable()
    };
    ComObj::new(
        vtbl,
        AppIdInner {
            is_definition,
            data: Mutex::new(data),
        },
    )
    .cast()
}

unsafe fn extract_appid(ptr: *mut c_void, expect_def: bool) -> Result<AppIdData, HRESULT> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<usize>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    let expected_vtbl = if expect_def {
        def_appid_vtable()
    } else {
        ref_appid_vtable()
    };
    let Some(obj) = com_from_iface::<AppIdInner>(ptr, expected_vtbl) else {
        return Err(E_INVALIDARG);
    };
    Ok(obj.inner.data.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

// ---------------------------------------------------------------------------
// IAppIdAuthority (16 methods, slots 3..18)
// ---------------------------------------------------------------------------

struct AppIdAuthority;
type AppIdAuthorityObj = ComObj<AppIdAuthority>;

unsafe extern "win64" fn app_auth_qi(
    this: *mut AppIdAuthorityObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAppIdAuthority])
}

unsafe fn app_text_to_id(
    flags: u32,
    psz_identity: LPCWSTR,
    pp_out: *mut *mut c_void,
    is_definition: bool,
) -> HRESULT {
    if write_out_ptr(pp_out, null_mut()) != S_OK {
        return E_POINTER;
    }
    let text = match read_wide_required(psz_identity) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    match AppIdData::parse(&text, flags) {
        Ok(data) => {
            pp_out.write_unaligned(alloc_appid(data, is_definition));
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn app_id_to_text(
    flags: u32,
    ptr: *mut c_void,
    ppsz_out: *mut LPWSTR,
    expect_def: bool,
) -> HRESULT {
    if write_out_lpwstr(ppsz_out, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_appid(ptr, expect_def) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&data.format(flags)) {
        Ok(p) => {
            ppsz_out.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn app_auth_text_to_def(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    psz: LPCWSTR,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    app_text_to_id(flags, psz, pp_out, true)
}

unsafe extern "win64" fn app_auth_text_to_ref(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    psz: LPCWSTR,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    app_text_to_id(flags, psz, pp_out, false)
}

unsafe extern "win64" fn app_auth_def_to_text(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    ppsz_out: *mut LPWSTR,
) -> HRESULT {
    app_id_to_text(flags, p_def, ppsz_out, true)
}

unsafe extern "win64" fn app_auth_ref_to_text(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    ppsz_out: *mut LPWSTR,
) -> HRESULT {
    app_id_to_text(flags, p_ref, ppsz_out, false)
}

unsafe extern "win64" fn app_auth_are_defs_equal(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p1: *mut c_void,
    p2: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(d1), Ok(d2)) = (extract_appid(p1, true), extract_appid(p2, true)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if d1.equals(&d2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn app_auth_are_refs_equal(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p1: *mut c_void,
    p2: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(r1), Ok(r2)) = (extract_appid(p1, false), extract_appid(p2, false)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if r1.equals(&r2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn app_auth_are_textual_equal(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    left: LPCWSTR,
    right: LPCWSTR,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_equal, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(l), Ok(r)) = (read_wide_required(left), read_wide_required(right)) else {
        return E_INVALIDARG;
    };
    let (Ok(d1), Ok(d2)) = (AppIdData::parse(&l, 0), AppIdData::parse(&r, 0)) else {
        return E_INVALIDARG;
    };
    pf_equal.write_unaligned(if d1.equals(&d2, (flags & FLAG_IGNORE_VERSION) != 0) {
        TRUE
    } else {
        FALSE
    });
    S_OK
}

unsafe extern "win64" fn app_auth_does_def_match_ref(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    p_ref: *mut c_void,
    pf_matches: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_matches, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(d), Ok(r)) = (extract_appid(p_def, true), extract_appid(p_ref, false)) else {
        return E_INVALIDARG;
    };
    pf_matches.write_unaligned(
        if d.matches_reference(&r, (flags & FLAG_EXACT_MATCH) != 0) {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn app_auth_does_textual_match(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    psz_def: LPCWSTR,
    psz_ref: LPCWSTR,
    pf_matches: *mut BOOL,
) -> HRESULT {
    if write_out_bool(pf_matches, false) != S_OK {
        return E_POINTER;
    }
    let (Ok(sd), Ok(sr)) = (read_wide_required(psz_def), read_wide_required(psz_ref)) else {
        return E_INVALIDARG;
    };
    let (Ok(d), Ok(r)) = (AppIdData::parse(&sd, 0), AppIdData::parse(&sr, 0)) else {
        return E_INVALIDARG;
    };
    pf_matches.write_unaligned(
        if d.matches_reference(&r, (flags & FLAG_EXACT_MATCH) != 0) {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn app_auth_hash_ref(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    pull_key: *mut u64,
) -> HRESULT {
    if write_out_u64(pull_key, 0) != S_OK {
        return E_POINTER;
    }
    let data = match extract_appid(p_ref, false) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    pull_key.write_unaligned(fnv1a_64(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)));
    S_OK
}

unsafe extern "win64" fn app_auth_hash_def(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    pull_key: *mut u64,
) -> HRESULT {
    if write_out_u64(pull_key, 0) != S_OK {
        return E_POINTER;
    }
    let data = match extract_appid(p_def, true) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    pull_key.write_unaligned(fnv1a_64(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)));
    S_OK
}

unsafe extern "win64" fn app_auth_gen_def_key(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_def: *mut c_void,
    ppsz_key: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_key, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_appid(p_def, true) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)) {
        Ok(p) => {
            ppsz_key.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn app_auth_gen_ref_key(
    _this: *mut AppIdAuthorityObj,
    flags: u32,
    p_ref: *mut c_void,
    ppsz_key: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_key, null_mut()) != S_OK {
        return E_POINTER;
    }
    let data = match extract_appid(p_ref, false) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&data.key_form((flags & FLAG_IGNORE_VERSION) != 0)) {
        Ok(p) => {
            ppsz_key.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn app_auth_create_def(
    _this: *mut AppIdAuthorityObj,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_new, null_mut()) != S_OK {
        return E_POINTER;
    }
    pp_new.write_unaligned(alloc_appid(AppIdData::default(), true));
    S_OK
}

unsafe extern "win64" fn app_auth_create_ref(
    _this: *mut AppIdAuthorityObj,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_new, null_mut()) != S_OK {
        return E_POINTER;
    }
    pp_new.write_unaligned(alloc_appid(AppIdData::default(), false));
    S_OK
}

fn appid_authority_vtable() -> *const usize {
    static VT: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            app_auth_qi as *const () as usize,
            com_add_ref::<AppIdAuthority> as *const () as usize,
            com_release::<AppIdAuthority> as *const () as usize,
            app_auth_text_to_def as *const () as usize,
            app_auth_text_to_ref as *const () as usize,
            app_auth_def_to_text as *const () as usize,
            app_auth_ref_to_text as *const () as usize,
            app_auth_are_defs_equal as *const () as usize,
            app_auth_are_refs_equal as *const () as usize,
            app_auth_are_textual_equal as *const () as usize,
            app_auth_are_textual_equal as *const () as usize,
            app_auth_does_def_match_ref as *const () as usize,
            app_auth_does_textual_match as *const () as usize,
            app_auth_hash_ref as *const () as usize,
            app_auth_hash_def as *const () as usize,
            app_auth_gen_def_key as *const () as usize,
            app_auth_gen_ref_key as *const () as usize,
            app_auth_create_def as *const () as usize,
            app_auth_create_ref as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported entry points (`mscorwks.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetIdentityAuthority(pp_authority: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(pp_authority, null_mut()) != S_OK {
        return E_POINTER;
    }
    let obj = ComObj::new(identity_authority_vtable(), IdentityAuthority);
    pp_authority.write_unaligned(obj.cast());
    S_OK
}

pub unsafe extern "win64" fn GetAppIdAuthority(pp_authority: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(pp_authority, null_mut()) != S_OK {
        return E_POINTER;
    }
    let obj = ComObj::new(appid_authority_vtable(), AppIdAuthority);
    pp_authority.write_unaligned(obj.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::from_wide;

    #[test]
    fn identity_authority_round_trip_match_enum_and_clone() {
        let entry: unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT = GetIdentityAuthority;
        assert_eq!(
            crate::lookup("mscorwks.dll", "GetIdentityAuthority"),
            Some(entry as *const ())
        );
        unsafe {
            assert_eq!(GetIdentityAuthority(null_mut()), E_POINTER);
            let mut auth = null_mut();
            assert_eq!(GetIdentityAuthority(&raw mut auth), S_OK);
            assert!(!auth.is_null());

            let mut alias = null_mut();
            assert_eq!(com_call_qi(auth, &IID_IIdentityAuthority, &raw mut alias), S_OK);
            assert_eq!(com_call_release(alias), 1);

            let def_str =
                to_wide_z("Sample, Version=1.2.3.4, Culture=neutral, PublicKeyToken=b77a5c561934e089");
            let ref_str = to_wide_z("Sample, Version=1.2.3.4, Culture=neutral");
            let mut def_id = null_mut();
            let mut ref_id = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    3,
                    &[0, def_str.as_ptr() as u64, (&raw mut def_id) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    4,
                    &[0, ref_str.as_ptr() as u64, (&raw mut ref_id) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            // Match definition against partial reference, and exact-match mismatch.
            let mut matched: BOOL = 0;
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    13,
                    &[0, def_id as u64, ref_id as u64, (&raw mut matched) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(matched, TRUE);
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    13,
                    &[
                        FLAG_EXACT_MATCH as u64,
                        def_id as u64,
                        ref_id as u64,
                        (&raw mut matched) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(matched, FALSE);

            // DefinitionToText + DefinitionToTextBufferLength + DefinitionToTextBuffer.
            let mut text_ptr: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot_raw(auth, 5, &[0, def_id as u64, (&raw mut text_ptr) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            let text = from_wide(text_ptr);
            assert!(text.starts_with("Sample, Version=1.2.3.4"));
            CoTaskMemFree(text_ptr.cast());

            let mut need: usize = 0;
            assert_eq!(
                com_call_slot_raw(auth, 21, &[0, def_id as u64, (&raw mut need) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(need, text.encode_utf16().count() + 1);
            let mut buf = vec![0u16; need];
            let mut written: usize = 0;
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    6,
                    &[
                        0,
                        def_id as u64,
                        need as u64,
                        buf.as_mut_ptr() as u64,
                        (&raw mut written) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(written, need);
            assert_eq!(from_wide(buf.as_ptr()), text);

            // Hash + GenerateDefinitionKey (ignore version).
            let mut h1 = 0u64;
            let mut h2 = 0u64;
            let mut key_ptr: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot_raw(auth, 16, &[0, def_id as u64, (&raw mut h1) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    16,
                    &[FLAG_IGNORE_VERSION as u64, def_id as u64, (&raw mut h2) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_ne!(h1, 0);
            assert_ne!(h1, h2);
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    17,
                    &[
                        FLAG_IGNORE_VERSION as u64,
                        def_id as u64,
                        (&raw mut key_ptr) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!from_wide(key_ptr).contains("version="));
            CoTaskMemFree(key_ptr.cast());

            // EnumAttributes + CurrentSize + CurrentIntoBuffer.
            let mut attr_enum = null_mut();
            assert_eq!(
                com_call_slot_raw(def_id, 5, &[(&raw mut attr_enum) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut req_bytes: usize = 0;
            assert_eq!(
                com_call_slot_raw(attr_enum, 8, &[(&raw mut req_bytes) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(req_bytes > size_of::<IdentityAttributeBlob>());
            let mut blob_buf = vec![0u8; req_bytes];
            let mut used: usize = 0;
            assert_eq!(
                com_call_slot_raw(
                    attr_enum,
                    4,
                    &[
                        req_bytes as u64,
                        blob_buf.as_mut_ptr() as u64,
                        (&raw mut used) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(used, req_bytes);
            let hdr = blob_buf.as_ptr().cast::<IdentityAttributeBlob>().read_unaligned();
            assert!(hdr.ofs_name >= size_of::<IdentityAttributeBlob>() as u32);
            assert!(hdr.ofs_value > hdr.ofs_name);
            assert_eq!(com_call_release(attr_enum), 0);

            // Clone with delta replacing Version.
            let ver_name = to_wide_z("Version");
            let ver_val = to_wide_z("2.0.0.0");
            let delta = IdentityAttribute {
                psz_namespace: null(),
                psz_name: ver_name.as_ptr(),
                psz_value: ver_val.as_ptr(),
            };
            let mut cloned = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    def_id,
                    6,
                    &[1, (&raw const delta) as u64, (&raw mut cloned) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut got_ver: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cloned,
                    3,
                    &[0, ver_name.as_ptr() as u64, (&raw mut got_ver) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(got_ver), "2.0.0.0");
            CoTaskMemFree(got_ver.cast());

            assert_eq!(com_call_release(cloned), 0);
            assert_eq!(com_call_release(def_id), 0);
            assert_eq!(com_call_release(ref_id), 0);
            assert_eq!(com_call_release(auth), 0);
        }
    }

    #[test]
    fn appid_authority_parses_enumerates_and_matches_paths() {
        let entry: unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT = GetAppIdAuthority;
        assert_eq!(
            crate::lookup("mscorwks.dll", "GetAppIdAuthority"),
            Some(entry as *const ())
        );
        unsafe {
            assert_eq!(GetAppIdAuthority(null_mut()), E_POINTER);
            let mut auth = null_mut();
            assert_eq!(GetAppIdAuthority(&raw mut auth), S_OK);

            let app_def = to_wide_z(
                "https://app.local/demo.application#Demo.app, Version=1.0.0.0, Culture=neutral/Demo.exe, Version=1.0.0.0, Culture=neutral",
            );
            let app_ref = to_wide_z("Demo.app, Version=1.0.0.0/Demo.exe, Version=1.0.0.0");
            let mut def_id = null_mut();
            let mut ref_id = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    3,
                    &[0, app_def.as_ptr() as u64, (&raw mut def_id) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    4,
                    &[0, app_ref.as_ptr() as u64, (&raw mut ref_id) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut matched: BOOL = 0;
            assert_eq!(
                com_call_slot_raw(
                    auth,
                    11,
                    &[0, def_id as u64, ref_id as u64, (&raw mut matched) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(matched, TRUE);

            // EnumAppPath returns 2 IDefinitionIdentity elements.
            let mut path_enum = null_mut();
            assert_eq!(
                com_call_slot_raw(def_id, 7, &[(&raw mut path_enum) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut items = [null_mut::<std::ffi::c_void>(); 2];
            let mut written: usize = 0;
            assert_eq!(
                com_call_slot_raw(
                    path_enum,
                    3,
                    &[2, items.as_mut_ptr() as u64, (&raw mut written) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(written, 2);
            for item in items {
                assert!(!item.is_null());
                assert_eq!(com_call_release(item), 0);
            }
            assert_eq!(com_call_release(path_enum), 0);
            assert_eq!(com_call_release(def_id), 0);
            assert_eq!(com_call_release(ref_id), 0);
            assert_eq!(com_call_release(auth), 0);
        }
    }
}
