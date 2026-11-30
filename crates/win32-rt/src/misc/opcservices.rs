// Ported from Wine 11.23 dlls/opcservices/ (LGPL-2.1-or-later)
//! `opcservices.dll`: Open Packaging Conventions (OPC / OOXML) Services
//! (`CLSID_OpcFactory`, `IOpcFactory`, `IOpcUri`, `IOpcPartUri`, `IOpcPackage`,
//! `IOpcPartSet`, `IOpcPart`, `IOpcPartEnumerator`, `IOpcRelationshipSet`,
//! `IOpcRelationship`, `IOpcRelationshipEnumerator`, plus ZIP/DEFLATE package
//! serialization & deserialization).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_slot, com_from_iface, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_ISequentialStream,
    IID_IStream,
};
use crate::misc::coml2::STATSTG;
use crate::misc::ole32;
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::misc::zlib1::{
    host_deflate, host_deflateEnd, host_deflateInit2_, host_inflate, host_inflateEnd,
    host_inflateInit2_, host_zlibVersion, MacZStream, Z_DEFAULT_STRATEGY, Z_DEFLATED, Z_FINISH,
    Z_OK, Z_STREAM_END,
};
use crate::strings::{read_wide_z, read_wide_z_opt, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Constants (Wine 11.23 include/msopc.idl, opcobjectmodel.idl, opcparturi.idl)
// ---------------------------------------------------------------------------

pub const CLSID_OpcFactory: Guid = guid("6b2d6ba0-9f3e-4f27-920b-313cc426a39e");

pub const IID_IOpcFactory: Guid = guid("6d0b4446-cd73-4ab3-94f4-8ccdf6116154");
pub const IID_IUri: Guid = guid("a39ee748-6a27-4817-a6f2-13914bef5890");
pub const IID_IOpcUri: Guid = guid("bc9c1b9b-d62c-49eb-aef0-3b4e0b28ebed");
pub const IID_IOpcPartUri: Guid = guid("7d3babe7-88b2-46ba-85cb-4203cb016c87");
pub const IID_IOpcPackage: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee70");
pub const IID_IOpcPart: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee71");
pub const IID_IOpcRelationship: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee72");
pub const IID_IOpcPartSet: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee73");
pub const IID_IOpcRelationshipSet: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee74");
pub const IID_IOpcPartEnumerator: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee75");
pub const IID_IOpcRelationshipEnumerator: Guid = guid("42195949-3b79-4fc8-89c6-fc7fb979ee76");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const OPC_E_NONCONFORMING_URI: HRESULT = 0x8051_0001u32 as i32;
const OPC_E_RELATIVE_URI_REQUIRED: HRESULT = 0x8051_0002u32 as i32;
const OPC_E_RELATIONSHIP_URI_REQUIRED: HRESULT = 0x8051_0003u32 as i32;
const OPC_E_PART_CANNOT_BE_DIRECTORY: HRESULT = 0x8051_0004u32 as i32;
const OPC_E_NO_SUCH_PART: HRESULT = 0x8051_0008u32 as i32;
const OPC_E_DUPLICATE_PART: HRESULT = 0x8051_0009u32 as i32;
const OPC_E_NO_SUCH_RELATIONSHIP: HRESULT = 0x8051_0010u32 as i32;
const OPC_E_DUPLICATE_RELATIONSHIP: HRESULT = 0x8051_0011u32 as i32;
const OPC_E_ENUM_INVALID_POSITION: HRESULT = 0x8051_0016u32 as i32;
const OPC_E_ZIP_CORRUPTED_ARCHIVE: HRESULT = 0x8051_100Au32 as i32;

const OPC_COMPRESSION_NONE: i32 = -1;
const OPC_COMPRESSION_NORMAL: i32 = 0;

const OPC_STREAM_IO_READ: u32 = 1;
const OPC_STREAM_IO_WRITE: u32 = 2;

const OPC_URI_TARGET_MODE_INTERNAL: u32 = 0;

// Uri_PROPERTY constants
const URI_PROPERTY_ABSOLUTE_URI: u32 = 0;
const URI_PROPERTY_DISPLAY_URI: u32 = 2;
const URI_PROPERTY_EXTENSION: u32 = 4;
const URI_PROPERTY_PATH: u32 = 8;
const URI_PROPERTY_PATH_AND_QUERY: u32 = 9;
const URI_PROPERTY_RAW_URI: u32 = 11;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_REL_ID: AtomicU32 = AtomicU32::new(1);

unsafe fn alloc_cotask_wstr(s: &str) -> *mut u16 {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = ole32::CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if !ptr.is_null() {
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(ptr.add(i), u);
        }
    }
    ptr
}

fn resolve_opc_path(win_path: &str) -> PathBuf {
    if let Some(p) = crate::path::to_host(win_path) {
        return p;
    }
    PathBuf::from(win_path)
}

// ---------------------------------------------------------------------------
// OPC URI normalization & helpers
// ---------------------------------------------------------------------------

fn normalize_part_path(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty() || raw.contains("://") || raw.contains('?') || raw.contains('#') {
        return Err(OPC_E_NONCONFORMING_URI);
    }
    let replaced = raw.replace('\\', "/");
    if replaced.ends_with('/') {
        return Err(OPC_E_PART_CANNOT_BE_DIRECTORY);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if parts.pop().is_none() {
                return Err(OPC_E_NONCONFORMING_URI);
            }
            continue;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err(OPC_E_PART_CANNOT_BE_DIRECTORY);
    }
    Ok(format!("/{}", parts.join("/")))
}

fn compute_rels_part_path(path: &str) -> String {
    if path == "/" {
        return String::from("/_rels/.rels");
    }
    match path.rfind('/') {
        Some(0) | None => format!("/_rels/{}.rels", path.trim_start_matches('/')),
        Some(pos) => {
            let dir = path.get(..pos).unwrap_or("");
            let file = path.get(pos + 1..).unwrap_or("");
            format!("{dir}/_rels/{file}.rels")
        }
    }
}

fn is_rels_part_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower == "/_rels/.rels" {
        return true;
    }
    if !lower.ends_with(".rels") {
        return false;
    }
    let segs: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    segs.len() >= 2 && segs[segs.len() - 2] == "_rels"
}

fn compute_source_path_from_rels(path: &str) -> Option<String> {
    if !is_rels_part_path(path) {
        return None;
    }
    if path.eq_ignore_ascii_case("/_rels/.rels") {
        return Some(String::from("/"));
    }
    let pos = path.rfind("/_rels/")?;
    let dir = path.get(..pos)?;
    let tail = path.get(pos + "/_rels/".len()..)?;
    let base = tail.strip_suffix(".rels").or_else(|| tail.strip_suffix(".RELS"))?;
    if base.is_empty() {
        Some(String::from("/"))
    } else if dir.is_empty() {
        Some(format!("/{base}"))
    } else {
        Some(format!("{dir}/{base}"))
    }
}

fn compute_relative_uri(base_path: &str, target_path: &str) -> String {
    let base_dir: Vec<&str> = if base_path == "/" {
        Vec::new()
    } else {
        let mut s: Vec<&str> = base_path.split('/').filter(|x| !x.is_empty()).collect();
        s.pop();
        s
    };
    let target_segs: Vec<&str> = target_path.split('/').filter(|x| !x.is_empty()).collect();
    let mut common = 0usize;
    while common < base_dir.len()
        && common < target_segs.len()
        && base_dir[common].eq_ignore_ascii_case(target_segs[common])
    {
        common += 1;
    }
    let mut out = Vec::new();
    for _ in common..base_dir.len() {
        out.push("..");
    }
    for seg in &target_segs[common..] {
        out.push(*seg);
    }
    if out.is_empty() {
        String::from(".")
    } else {
        out.join("/")
    }
}

fn combine_part_path(base_path: &str, relative: &str) -> Result<String, HRESULT> {
    let rel = relative.replace('\\', "/");
    if rel.starts_with('/') {
        return normalize_part_path(&rel);
    }
    let base_dir = if base_path == "/" {
        ""
    } else {
        match base_path.rfind('/') {
            Some(pos) => base_path.get(..pos).unwrap_or(""),
            None => "",
        }
    };
    normalize_part_path(&format!("{base_dir}/{rel}"))
}

// ---------------------------------------------------------------------------
// IOpcUri / IOpcPartUri (34-slot vtable: IUnknown + 25 IUri + 3 IOpcUri + 3 IOpcPartUri)
// ---------------------------------------------------------------------------

struct OpcUriInner {
    path: String,
    is_part_uri: bool,
}

impl Drop for OpcUriInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcUri = *mut ComObj<OpcUriInner>;

fn new_opc_uri_obj(path: String, is_part_uri: bool) -> POpcUri {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(opc_part_uri_vtbl(), OpcUriInner { path, is_part_uri })
}

unsafe fn extract_uri_path(uri_iface: *mut c_void) -> Option<String> {
    if uri_iface.is_null() {
        return None;
    }
    if let Some(native) = com_from_iface::<OpcUriInner>(uri_iface, opc_part_uri_vtbl()) {
        return Some(native.inner.path.clone());
    }
    // Generic fallback via IUri::GetRawUri (slot 18) or GetPath (slot 15)
    let mut bstr: *mut u16 = std::ptr::null_mut();
    if com_call_slot(uri_iface, 18, &mut bstr as *mut _ as u64, 0, 0) == S_OK && !bstr.is_null() {
        let s = read_wide_z(bstr, DEFAULT_MAX_STR_LEN);
        SysFreeString(bstr);
        return Some(s);
    }
    None
}

unsafe fn write_bstr_out(pbstr: *mut *mut u16, s: &str) -> HRESULT {
    if pbstr.is_null() {
        return E_POINTER;
    }
    let w = to_wide_z(s);
    let b = SysAllocString(w.as_ptr());
    std::ptr::write_unaligned(pbstr, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn uri_qi(
    this: POpcUri,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let is_part = ComObj::inner(this).is_part_uri;
    if is_part {
        qi_helper(this, riid, ppv, &[IID_IUri, IID_IOpcUri, IID_IOpcPartUri])
    } else {
        qi_helper(this, riid, ppv, &[IID_IUri, IID_IOpcUri])
    }
}

fn uri_extension(path: &str) -> Option<&str> {
    let fname = path.rsplit('/').next().unwrap_or("");
    let dot = fname.rfind('.')?;
    if dot == 0 { None } else { fname.get(dot..) }
}

unsafe extern "win64" fn uri_get_property_bstr(
    this: POpcUri,
    uri_prop: u32,
    pbstr: *mut *mut u16,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() || pbstr.is_null() {
        return E_POINTER;
    }
    let path = &ComObj::inner(this).path;
    match uri_prop {
        URI_PROPERTY_PATH | URI_PROPERTY_PATH_AND_QUERY | URI_PROPERTY_RAW_URI | URI_PROPERTY_DISPLAY_URI | URI_PROPERTY_ABSOLUTE_URI => {
            write_bstr_out(pbstr, path)
        }
        URI_PROPERTY_EXTENSION => match uri_extension(path) {
            Some(ext) => write_bstr_out(pbstr, ext),
            None => {
                let _ = write_bstr_out(pbstr, "");
                S_FALSE
            }
        },
        _ => {
            let _ = write_bstr_out(pbstr, "");
            S_FALSE
        }
    }
}

unsafe extern "win64" fn uri_get_property_length(
    this: POpcUri,
    uri_prop: u32,
    pcch: *mut u32,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() || pcch.is_null() {
        return E_POINTER;
    }
    let path = &ComObj::inner(this).path;
    match uri_prop {
        URI_PROPERTY_PATH | URI_PROPERTY_PATH_AND_QUERY | URI_PROPERTY_RAW_URI | URI_PROPERTY_DISPLAY_URI | URI_PROPERTY_ABSOLUTE_URI => {
            std::ptr::write_unaligned(pcch, path.encode_utf16().count() as u32);
            S_OK
        }
        URI_PROPERTY_EXTENSION => match uri_extension(path) {
            Some(ext) => {
                std::ptr::write_unaligned(pcch, ext.encode_utf16().count() as u32);
                S_OK
            }
            None => {
                std::ptr::write_unaligned(pcch, 0);
                S_FALSE
            }
        },
        _ => {
            std::ptr::write_unaligned(pcch, 0);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn uri_get_property_dword(
    _this: POpcUri,
    _uri_prop: u32,
    pdw: *mut u32,
    _dw_flags: u32,
) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw, 0);
    S_FALSE
}

unsafe extern "win64" fn uri_has_property(
    this: POpcUri,
    uri_prop: u32,
    pf_has: *mut BOOL,
) -> HRESULT {
    if this.is_null() || pf_has.is_null() {
        return E_POINTER;
    }
    let path = &ComObj::inner(this).path;
    let has = match uri_prop {
        URI_PROPERTY_PATH | URI_PROPERTY_PATH_AND_QUERY | URI_PROPERTY_RAW_URI | URI_PROPERTY_DISPLAY_URI => true,
        URI_PROPERTY_EXTENSION => uri_extension(path).is_some(),
        _ => false,
    };
    std::ptr::write_unaligned(pf_has, if has { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn uri_get_path_prop(this: POpcUri, pbstr: *mut *mut u16) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_bstr_out(pbstr, &ComObj::inner(this).path)
}

unsafe extern "win64" fn uri_get_empty_prop(_this: POpcUri, pbstr: *mut *mut u16) -> HRESULT {
    let hr = write_bstr_out(pbstr, "");
    if hr < 0 { hr } else { S_FALSE }
}

unsafe extern "win64" fn uri_get_extension(this: POpcUri, pbstr: *mut *mut u16) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    match uri_extension(&ComObj::inner(this).path) {
        Some(ext) => write_bstr_out(pbstr, ext),
        None => {
            let _ = write_bstr_out(pbstr, "");
            S_FALSE
        }
    }
}

unsafe extern "win64" fn uri_get_zero_dword(_this: POpcUri, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw, 0);
    S_FALSE
}

unsafe extern "win64" fn uri_get_properties(this: POpcUri, pdw_flags: *mut u32) -> HRESULT {
    if this.is_null() || pdw_flags.is_null() {
        return E_POINTER;
    }
    let mut flags: u32 = (1 << URI_PROPERTY_PATH)
        | (1 << URI_PROPERTY_PATH_AND_QUERY)
        | (1 << URI_PROPERTY_RAW_URI)
        | (1 << URI_PROPERTY_DISPLAY_URI);
    if uri_extension(&ComObj::inner(this).path).is_some() {
        flags |= 1 << URI_PROPERTY_EXTENSION;
    }
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn uri_is_equal(
    this: POpcUri,
    p_uri: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if pf_equal.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_equal, FALSE);
    if this.is_null() {
        return E_POINTER;
    }
    if p_uri.is_null() {
        return S_OK;
    }
    let Some(other) = extract_uri_path(p_uri) else {
        return S_OK;
    };
    let eq = ComObj::inner(this).path.eq_ignore_ascii_case(&other);
    std::ptr::write_unaligned(pf_equal, if eq { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn opc_uri_get_rels_part_uri(
    this: POpcUri,
    pp_rels_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_rels_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_rels_uri);
    if this.is_null() {
        return E_POINTER;
    }
    let path = &ComObj::inner(this).path;
    if is_rels_part_path(path) {
        return OPC_E_RELATIONSHIP_URI_REQUIRED;
    }
    let rels = compute_rels_part_path(path);
    let obj = new_opc_uri_obj(rels, true);
    std::ptr::write_unaligned(pp_rels_uri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn opc_uri_get_relative_uri(
    this: POpcUri,
    target_part_uri: *mut c_void,
    pp_relative_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_relative_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_relative_uri);
    if this.is_null() || target_part_uri.is_null() {
        return E_POINTER;
    }
    let Some(target) = extract_uri_path(target_part_uri) else {
        return E_INVALIDARG;
    };
    let rel = compute_relative_uri(&ComObj::inner(this).path, &target);
    let obj = new_opc_uri_obj(rel, false);
    std::ptr::write_unaligned(pp_relative_uri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn opc_uri_combine_part_uri(
    this: POpcUri,
    relative_uri: *mut c_void,
    pp_combined: *mut *mut c_void,
) -> HRESULT {
    if pp_combined.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_combined);
    if this.is_null() || relative_uri.is_null() {
        return E_POINTER;
    }
    let Some(rel) = extract_uri_path(relative_uri) else {
        return E_INVALIDARG;
    };
    if rel.contains("://") {
        return OPC_E_RELATIVE_URI_REQUIRED;
    }
    match combine_part_path(&ComObj::inner(this).path, &rel) {
        Ok(combined) => {
            let obj = new_opc_uri_obj(combined, true);
            std::ptr::write_unaligned(pp_combined, obj as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn opc_uri_compare_part_uri(
    this: POpcUri,
    part_uri: *mut c_void,
    p_cmp: *mut i32,
) -> HRESULT {
    if p_cmp.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_cmp, 0);
    if this.is_null() || part_uri.is_null() {
        return E_POINTER;
    }
    let Some(other) = extract_uri_path(part_uri) else {
        return E_INVALIDARG;
    };
    let a = ComObj::inner(this).path.to_ascii_lowercase();
    let b = other.to_ascii_lowercase();
    let cmp = match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    std::ptr::write_unaligned(p_cmp, cmp);
    S_OK
}

unsafe extern "win64" fn opc_uri_get_source_uri(
    this: POpcUri,
    pp_source: *mut *mut c_void,
) -> HRESULT {
    if pp_source.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_source);
    if this.is_null() {
        return E_POINTER;
    }
    let Some(src) = compute_source_path_from_rels(&ComObj::inner(this).path) else {
        return OPC_E_RELATIONSHIP_URI_REQUIRED;
    };
    let is_part = src != "/";
    let obj = new_opc_uri_obj(src, is_part);
    std::ptr::write_unaligned(pp_source, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn opc_uri_is_rels_part_uri(
    this: POpcUri,
    pf_is_rels: *mut BOOL,
) -> HRESULT {
    if this.is_null() || pf_is_rels.is_null() {
        return E_POINTER;
    }
    let is_r = is_rels_part_path(&ComObj::inner(this).path);
    std::ptr::write_unaligned(pf_is_rels, if is_r { TRUE } else { FALSE });
    S_OK
}

fn opc_part_uri_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 34]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            uri_qi as *const () as usize,
            com_add_ref::<OpcUriInner> as *const () as usize,
            com_release::<OpcUriInner> as *const () as usize,
            uri_get_property_bstr as *const () as usize,     // 3: GetPropertyBSTR
            uri_get_property_length as *const () as usize,   // 4: GetPropertyLength
            uri_get_property_dword as *const () as usize,    // 5: GetPropertyDWORD
            uri_has_property as *const () as usize,          // 6: HasProperty
            uri_get_empty_prop as *const () as usize,        // 7: GetAbsoluteUri
            uri_get_empty_prop as *const () as usize,        // 8: GetAuthority
            uri_get_path_prop as *const () as usize,         // 9: GetDisplayUri
            uri_get_empty_prop as *const () as usize,        // 10: GetDomain
            uri_get_extension as *const () as usize,         // 11: GetExtension
            uri_get_empty_prop as *const () as usize,        // 12: GetFragment
            uri_get_empty_prop as *const () as usize,        // 13: GetHost
            uri_get_empty_prop as *const () as usize,        // 14: GetPassword
            uri_get_path_prop as *const () as usize,         // 15: GetPath
            uri_get_path_prop as *const () as usize,         // 16: GetPathAndQuery
            uri_get_empty_prop as *const () as usize,        // 17: GetQuery
            uri_get_path_prop as *const () as usize,         // 18: GetRawUri
            uri_get_empty_prop as *const () as usize,        // 19: GetSchemeName
            uri_get_empty_prop as *const () as usize,        // 20: GetUserInfo
            uri_get_empty_prop as *const () as usize,        // 21: GetUserName
            uri_get_zero_dword as *const () as usize,        // 22: GetHostType
            uri_get_zero_dword as *const () as usize,        // 23: GetPort
            uri_get_zero_dword as *const () as usize,        // 24: GetScheme
            uri_get_zero_dword as *const () as usize,        // 25: GetZone
            uri_get_properties as *const () as usize,        // 26: GetProperties
            uri_is_equal as *const () as usize,              // 27: IsEqual
            opc_uri_get_rels_part_uri as *const () as usize, // 28: GetRelationshipsPartUri
            opc_uri_get_relative_uri as *const () as usize,  // 29: GetRelativeUri
            opc_uri_combine_part_uri as *const () as usize,  // 30: CombinePartUri
            opc_uri_compare_part_uri as *const () as usize,  // 31: ComparePartUri
            opc_uri_get_source_uri as *const () as usize,    // 32: GetSourceUri
            opc_uri_is_rels_part_uri as *const () as usize,  // 33: IsRelationshipsPartUri
        ]
    })
}

// ---------------------------------------------------------------------------
// In-Memory & File-Backed IStream helpers for OPC parts and CreateStreamOnFile
// ---------------------------------------------------------------------------

struct VecStreamInner {
    data: Arc<Mutex<Vec<u8>>>,
    pos: Mutex<u64>,
}

impl Drop for VecStreamInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PVecStream = *mut ComObj<VecStreamInner>;

unsafe extern "win64" fn vstm_qi(
    this: PVecStream,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISequentialStream, IID_IStream])
}

unsafe extern "win64" fn vstm_read(
    this: PVecStream,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let off = (*pos as usize).min(data.len());
    let n = (data.len() - off).min(cb as usize);
    if n > 0 {
        std::ptr::copy_nonoverlapping(data.as_ptr().add(off), pv, n);
        *pos += n as u64;
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, n as u32);
    }
    if n < cb as usize { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn vstm_write(
    this: PVecStream,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let off = *pos as usize;
    let Some(end) = off.checked_add(cb as usize) else {
        return E_OUTOFMEMORY;
    };
    if data.len() < end {
        data.resize(end, 0);
    }
    if cb > 0 {
        std::ptr::copy_nonoverlapping(pv, data.as_mut_ptr().add(off), cb as usize);
        *pos += cb as u64;
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

unsafe extern "win64" fn vstm_seek(
    this: PVecStream,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = inner.data.lock().unwrap_or_else(|e| e.into_inner()).len() as i128;
    let base: i128 = match dw_origin {
        0 => 0,
        1 => *pos as i128,
        2 => len,
        _ => return E_INVALIDARG,
    };
    let target = base + dlib_move as i128;
    if target < 0 || target > u64::MAX as i128 {
        return E_INVALIDARG;
    }
    *pos = target as u64;
    if !plib_new_pos.is_null() {
        std::ptr::write_unaligned(plib_new_pos, *pos);
    }
    S_OK
}

unsafe extern "win64" fn vstm_set_size(this: PVecStream, new_size: u64) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut data = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    data.resize(new_size as usize, 0);
    S_OK
}

unsafe extern "win64" fn vstm_copy_to(
    this: PVecStream,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() || pstm.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let chunk = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let data = inner.data.lock().unwrap_or_else(|e| e.into_inner());
        let off = (*pos as usize).min(data.len());
        let n = ((data.len() - off) as u64).min(cb) as usize;
        *pos += n as u64;
        data[off..off + n].to_vec()
    };
    let mut written = 0u32;
    let hr = if chunk.is_empty() {
        S_OK
    } else {
        com_call_slot(
            pstm,
            4,
            chunk.as_ptr() as u64,
            chunk.len() as u64,
            &mut written as *mut u32 as u64,
        )
    };
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, chunk.len() as u64);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, written as u64);
    }
    hr
}

unsafe extern "win64" fn vstm_ok(_this: PVecStream) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn vstm_commit(_this: PVecStream, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn vstm_lock(_this: PVecStream, _o: u64, _c: u64, _t: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn vstm_stat(
    this: PVecStream,
    pstatstg: *mut STATSTG,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return E_POINTER;
    }
    let len = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).len() as u64;
    std::ptr::write_unaligned(
        pstatstg,
        STATSTG {
            ty: 2,
            cb_size: len,
            ..STATSTG::default()
        },
    );
    S_OK
}

unsafe extern "win64" fn vstm_clone(this: PVecStream, ppstm: *mut *mut c_void) -> HRESULT {
    if ppstm.is_null() {
        return E_POINTER;
    }
    write_null_out(ppstm);
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        vec_stream_vtbl(),
        VecStreamInner {
            data: Arc::clone(&inner.data),
            pos: Mutex::new(cur),
        },
    );
    std::ptr::write_unaligned(ppstm, obj as *mut c_void);
    S_OK
}

fn vec_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            vstm_qi as *const () as usize,
            com_add_ref::<VecStreamInner> as *const () as usize,
            com_release::<VecStreamInner> as *const () as usize,
            vstm_read as *const () as usize,
            vstm_write as *const () as usize,
            vstm_seek as *const () as usize,
            vstm_set_size as *const () as usize,
            vstm_copy_to as *const () as usize,
            vstm_commit as *const () as usize,
            vstm_ok as *const () as usize,
            vstm_lock as *const () as usize,
            vstm_lock as *const () as usize,
            vstm_stat as *const () as usize,
            vstm_clone as *const () as usize,
        ]
    })
}

fn new_vec_stream(data: Arc<Mutex<Vec<u8>>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(vec_stream_vtbl(), VecStreamInner { data, pos: Mutex::new(0) }) as *mut c_void
}

// File-backed IStream for CreateStreamOnFile
struct FileStreamInner {
    file: Mutex<std::fs::File>,
    writable: bool,
}

impl Drop for FileStreamInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFileStream = *mut ComObj<FileStreamInner>;

unsafe extern "win64" fn fstm_qi(
    this: PFileStream,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISequentialStream, IID_IStream])
}

unsafe extern "win64" fn fstm_read(
    this: PFileStream,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_POINTER;
    }
    let mut buf = vec![0u8; cb as usize];
    let mut f = ComObj::inner(this).file.lock().unwrap_or_else(|e| e.into_inner());
    match f.read(&mut buf) {
        Ok(n) => {
            if n > 0 {
                std::ptr::copy_nonoverlapping(buf.as_ptr(), pv, n);
            }
            if !pcb_read.is_null() {
                std::ptr::write_unaligned(pcb_read, n as u32);
            }
            if n < cb as usize { S_FALSE } else { S_OK }
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn fstm_write(
    this: PFileStream,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    if !inner.writable {
        return 0x8003_0005u32 as i32; // STG_E_ACCESSDENIED
    }
    if cb == 0 {
        return S_OK;
    }
    let slice = std::slice::from_raw_parts(pv, cb as usize);
    let mut f = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    match f.write_all(slice) {
        Ok(()) => {
            if !pcb_written.is_null() {
                std::ptr::write_unaligned(pcb_written, cb);
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn fstm_seek(
    this: PFileStream,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let from = match dw_origin {
        0 => {
            if dlib_move < 0 {
                return E_INVALIDARG;
            }
            SeekFrom::Start(dlib_move as u64)
        }
        1 => SeekFrom::Current(dlib_move),
        2 => SeekFrom::End(dlib_move),
        _ => return E_INVALIDARG,
    };
    let mut f = ComObj::inner(this).file.lock().unwrap_or_else(|e| e.into_inner());
    match f.seek(from) {
        Ok(pos) => {
            if !plib_new_pos.is_null() {
                std::ptr::write_unaligned(plib_new_pos, pos);
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn fstm_set_size(this: PFileStream, new_size: u64) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let f = ComObj::inner(this).file.lock().unwrap_or_else(|e| e.into_inner());
    if f.set_len(new_size).is_ok() { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn fstm_copy_to(
    _this: PFileStream,
    _pstm: *mut c_void,
    _cb: u64,
    _r: *mut u64,
    _w: *mut u64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn fstm_commit(this: PFileStream, _flags: u32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut f = ComObj::inner(this).file.lock().unwrap_or_else(|e| e.into_inner());
    if f.flush().is_ok() { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn fstm_revert(_this: PFileStream) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn fstm_lock(_this: PFileStream, _o: u64, _c: u64, _t: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn fstm_stat(
    this: PFileStream,
    pstatstg: *mut STATSTG,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return E_POINTER;
    }
    let f = ComObj::inner(this).file.lock().unwrap_or_else(|e| e.into_inner());
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    std::ptr::write_unaligned(
        pstatstg,
        STATSTG {
            ty: 2,
            cb_size: len,
            ..STATSTG::default()
        },
    );
    S_OK
}

unsafe extern "win64" fn fstm_clone(_this: PFileStream, ppstm: *mut *mut c_void) -> HRESULT {
    write_null_out(ppstm);
    E_NOTIMPL
}

fn file_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fstm_qi as *const () as usize,
            com_add_ref::<FileStreamInner> as *const () as usize,
            com_release::<FileStreamInner> as *const () as usize,
            fstm_read as *const () as usize,
            fstm_write as *const () as usize,
            fstm_seek as *const () as usize,
            fstm_set_size as *const () as usize,
            fstm_copy_to as *const () as usize,
            fstm_commit as *const () as usize,
            fstm_revert as *const () as usize,
            fstm_lock as *const () as usize,
            fstm_lock as *const () as usize,
            fstm_stat as *const () as usize,
            fstm_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// OPC Object Model Data Structures
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct OpcRelData {
    id: String,
    rel_type: String,
    source_path: String,
    target_uri: String,
    target_mode: u32,
}

struct OpcRelSetData {
    source_path: String,
    rels: Mutex<Vec<OpcRelData>>,
}

struct OpcPartData {
    path: String,
    content_type: String,
    compression: i32,
    content: Arc<Mutex<Vec<u8>>>,
    rels: Arc<OpcRelSetData>,
}

struct OpcPackageData {
    parts: Mutex<BTreeMap<String, Arc<OpcPartData>>>,
    rels: Arc<OpcRelSetData>,
}

// ---------------------------------------------------------------------------
// IOpcRelationship (8 slots) & IOpcRelationshipEnumerator (7 slots)
// ---------------------------------------------------------------------------

struct OpcRelInner {
    data: OpcRelData,
}

impl Drop for OpcRelInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcRel = *mut ComObj<OpcRelInner>;

unsafe extern "win64" fn rel_qi(
    this: POpcRel,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcRelationship])
}

unsafe extern "win64" fn rel_get_id(this: POpcRel, pid: *mut *mut u16) -> HRESULT {
    if this.is_null() || pid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pid, alloc_cotask_wstr(&ComObj::inner(this).data.id));
    S_OK
}

unsafe extern "win64" fn rel_get_type(this: POpcRel, ptype: *mut *mut u16) -> HRESULT {
    if this.is_null() || ptype.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptype, alloc_cotask_wstr(&ComObj::inner(this).data.rel_type));
    S_OK
}

unsafe extern "win64" fn rel_get_source_uri(this: POpcRel, ppuri: *mut *mut c_void) -> HRESULT {
    if this.is_null() || ppuri.is_null() {
        return E_POINTER;
    }
    let src = &ComObj::inner(this).data.source_path;
    let obj = new_opc_uri_obj(src.clone(), src != "/");
    std::ptr::write_unaligned(ppuri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rel_get_target_uri(this: POpcRel, ppuri: *mut *mut c_void) -> HRESULT {
    if this.is_null() || ppuri.is_null() {
        return E_POINTER;
    }
    let data = &ComObj::inner(this).data;
    let is_part = data.target_mode == OPC_URI_TARGET_MODE_INTERNAL && data.target_uri.starts_with('/');
    let obj = new_opc_uri_obj(data.target_uri.clone(), is_part);
    std::ptr::write_unaligned(ppuri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rel_get_target_mode(this: POpcRel, pmode: *mut u32) -> HRESULT {
    if this.is_null() || pmode.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pmode, ComObj::inner(this).data.target_mode);
    S_OK
}

fn opc_rel_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rel_qi as *const () as usize,
            com_add_ref::<OpcRelInner> as *const () as usize,
            com_release::<OpcRelInner> as *const () as usize,
            rel_get_id as *const () as usize,
            rel_get_type as *const () as usize,
            rel_get_source_uri as *const () as usize,
            rel_get_target_uri as *const () as usize,
            rel_get_target_mode as *const () as usize,
        ]
    })
}

struct OpcRelEnumInner {
    items: Vec<OpcRelData>,
    pos: Mutex<isize>, // -1 = before first
}

impl Drop for OpcRelEnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcRelEnum = *mut ComObj<OpcRelEnumInner>;

unsafe extern "win64" fn rel_enum_qi(
    this: POpcRelEnum,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcRelationshipEnumerator])
}

unsafe extern "win64" fn rel_enum_move_next(this: POpcRelEnum, has_next: *mut BOOL) -> HRESULT {
    if this.is_null() || has_next.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = inner.items.len() as isize;
    if *pos < len {
        *pos += 1;
    }
    std::ptr::write_unaligned(has_next, if *pos >= 0 && *pos < len { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn rel_enum_move_prev(this: POpcRelEnum, has_prev: *mut BOOL) -> HRESULT {
    if this.is_null() || has_prev.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = inner.items.len() as isize;
    if *pos >= 0 {
        *pos -= 1;
    }
    std::ptr::write_unaligned(has_prev, if *pos >= 0 && *pos < len { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn rel_enum_get_current(
    this: POpcRelEnum,
    pp_rel: *mut *mut c_void,
) -> HRESULT {
    if pp_rel.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_rel);
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    if pos < 0 || (pos as usize) >= inner.items.len() {
        return OPC_E_ENUM_INVALID_POSITION;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_rel_vtbl(), OpcRelInner { data: inner.items[pos as usize].clone() });
    std::ptr::write_unaligned(pp_rel, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rel_enum_clone(
    this: POpcRelEnum,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_rel_enum_vtbl(),
        OpcRelEnumInner {
            items: inner.items.clone(),
            pos: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

fn opc_rel_enum_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rel_enum_qi as *const () as usize,
            com_add_ref::<OpcRelEnumInner> as *const () as usize,
            com_release::<OpcRelEnumInner> as *const () as usize,
            rel_enum_move_next as *const () as usize,
            rel_enum_move_prev as *const () as usize,
            rel_enum_get_current as *const () as usize,
            rel_enum_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IOpcRelationshipSet (10 slots)
// ---------------------------------------------------------------------------

struct OpcRelSetInner {
    set: Arc<OpcRelSetData>,
}

impl Drop for OpcRelSetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcRelSet = *mut ComObj<OpcRelSetInner>;

fn serialize_rels_xml(rels: &[OpcRelData]) -> Vec<u8> {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );
    for r in rels {
        let mode_attr = if r.target_mode != OPC_URI_TARGET_MODE_INTERNAL {
            " TargetMode=\"External\""
        } else {
            ""
        };
        xml.push_str(&format!(
            "  <Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"{mode_attr}/>\n",
            xml_escape(&r.id),
            xml_escape(&r.rel_type),
            xml_escape(&r.target_uri),
        ));
    }
    xml.push_str("</Relationships>\n");
    xml.into_bytes()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

unsafe extern "win64" fn rset_qi(
    this: POpcRelSet,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcRelationshipSet])
}

unsafe extern "win64" fn rset_get_rel(
    this: POpcRelSet,
    rel_id: LPCWSTR,
    pp_rel: *mut *mut c_void,
) -> HRESULT {
    if pp_rel.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_rel);
    if this.is_null() || rel_id.is_null() {
        return E_POINTER;
    }
    let id = read_wide_z(rel_id, DEFAULT_MAX_STR_LEN);
    let found = {
        let list = ComObj::inner(this).set.rels.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().find(|r| r.id == id).cloned()
    };
    match found {
        Some(data) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(opc_rel_vtbl(), OpcRelInner { data });
            std::ptr::write_unaligned(pp_rel, obj as *mut c_void);
            S_OK
        }
        None => OPC_E_NO_SUCH_RELATIONSHIP,
    }
}

unsafe extern "win64" fn rset_create_rel(
    this: POpcRelSet,
    rel_id: LPCWSTR,
    rel_type: LPCWSTR,
    target_uri: *mut c_void,
    target_mode: u32,
    pp_rel: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_rel);
    if this.is_null() || rel_type.is_null() || target_uri.is_null() {
        return E_POINTER;
    }
    let rtype = read_wide_z(rel_type, DEFAULT_MAX_STR_LEN);
    if rtype.is_empty() {
        return E_INVALIDARG;
    }
    let Some(target) = extract_uri_path(target_uri) else {
        return E_INVALIDARG;
    };
    let id = match read_wide_z_opt(rel_id, DEFAULT_MAX_STR_LEN) {
        Some(s) if !s.is_empty() => s,
        _ => format!("R{:08X}", NEXT_REL_ID.fetch_add(1, Ordering::Relaxed)),
    };
    let inner = ComObj::inner(this);
    let data = OpcRelData {
        id: id.clone(),
        rel_type: rtype,
        source_path: inner.set.source_path.clone(),
        target_uri: target,
        target_mode,
    };
    {
        let mut list = inner.set.rels.lock().unwrap_or_else(|e| e.into_inner());
        if list.iter().any(|r| r.id == id) {
            return OPC_E_DUPLICATE_RELATIONSHIP;
        }
        list.push(data.clone());
    }
    if !pp_rel.is_null() {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(opc_rel_vtbl(), OpcRelInner { data });
        std::ptr::write_unaligned(pp_rel, obj as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn rset_delete_rel(this: POpcRelSet, rel_id: LPCWSTR) -> HRESULT {
    if this.is_null() || rel_id.is_null() {
        return E_POINTER;
    }
    let id = read_wide_z(rel_id, DEFAULT_MAX_STR_LEN);
    let mut list = ComObj::inner(this).set.rels.lock().unwrap_or_else(|e| e.into_inner());
    let before = list.len();
    list.retain(|r| r.id != id);
    if list.len() < before { S_OK } else { OPC_E_NO_SUCH_RELATIONSHIP }
}

unsafe extern "win64" fn rset_rel_exists(
    this: POpcRelSet,
    rel_id: LPCWSTR,
    pf_exists: *mut BOOL,
) -> HRESULT {
    if this.is_null() || rel_id.is_null() || pf_exists.is_null() {
        return E_POINTER;
    }
    let id = read_wide_z(rel_id, DEFAULT_MAX_STR_LEN);
    let exists = ComObj::inner(this)
        .set
        .rels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|r| r.id == id);
    std::ptr::write_unaligned(pf_exists, if exists { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn rset_get_enum(this: POpcRelSet, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_POINTER;
    }
    let items = ComObj::inner(this).set.rels.lock().unwrap_or_else(|e| e.into_inner()).clone();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_rel_enum_vtbl(), OpcRelEnumInner { items, pos: Mutex::new(-1) });
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rset_get_enum_for_type(
    this: POpcRelSet,
    rel_type: LPCWSTR,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() || rel_type.is_null() {
        return E_POINTER;
    }
    let wanted = read_wide_z(rel_type, DEFAULT_MAX_STR_LEN);
    let items: Vec<OpcRelData> = ComObj::inner(this)
        .set
        .rels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|r| r.rel_type == wanted)
        .cloned()
        .collect();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_rel_enum_vtbl(), OpcRelEnumInner { items, pos: Mutex::new(-1) });
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rset_get_content_stream(
    this: POpcRelSet,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if this.is_null() {
        return E_POINTER;
    }
    let rels = ComObj::inner(this).set.rels.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let bytes = serialize_rels_xml(&rels);
    let stm = new_vec_stream(Arc::new(Mutex::new(bytes)));
    std::ptr::write_unaligned(pp_stream, stm);
    S_OK
}

fn opc_rel_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rset_qi as *const () as usize,
            com_add_ref::<OpcRelSetInner> as *const () as usize,
            com_release::<OpcRelSetInner> as *const () as usize,
            rset_get_rel as *const () as usize,
            rset_create_rel as *const () as usize,
            rset_delete_rel as *const () as usize,
            rset_rel_exists as *const () as usize,
            rset_get_enum as *const () as usize,
            rset_get_enum_for_type as *const () as usize,
            rset_get_content_stream as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IOpcPart (8 slots), IOpcPartEnumerator (7 slots), IOpcPartSet (8 slots)
// ---------------------------------------------------------------------------

struct OpcPartInner {
    part: Arc<OpcPartData>,
}

impl Drop for OpcPartInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcPart = *mut ComObj<OpcPartInner>;

unsafe extern "win64" fn part_qi(
    this: POpcPart,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcPart])
}

unsafe extern "win64" fn part_get_rel_set(this: POpcPart, pp_set: *mut *mut c_void) -> HRESULT {
    if pp_set.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_set);
    if this.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_rel_set_vtbl(),
        OpcRelSetInner {
            set: Arc::clone(&ComObj::inner(this).part.rels),
        },
    );
    std::ptr::write_unaligned(pp_set, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn part_get_content_stream(
    this: POpcPart,
    pp_stm: *mut *mut c_void,
) -> HRESULT {
    if pp_stm.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stm);
    if this.is_null() {
        return E_POINTER;
    }
    let stm = new_vec_stream(Arc::clone(&ComObj::inner(this).part.content));
    std::ptr::write_unaligned(pp_stm, stm);
    S_OK
}

unsafe extern "win64" fn part_get_name(this: POpcPart, pp_uri: *mut *mut c_void) -> HRESULT {
    if pp_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_uri);
    if this.is_null() {
        return E_POINTER;
    }
    let obj = new_opc_uri_obj(ComObj::inner(this).part.path.clone(), true);
    std::ptr::write_unaligned(pp_uri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn part_get_content_type(this: POpcPart, ptype: *mut *mut u16) -> HRESULT {
    if this.is_null() || ptype.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptype, alloc_cotask_wstr(&ComObj::inner(this).part.content_type));
    S_OK
}

unsafe extern "win64" fn part_get_compression(this: POpcPart, popts: *mut i32) -> HRESULT {
    if this.is_null() || popts.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(popts, ComObj::inner(this).part.compression);
    S_OK
}

fn opc_part_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            part_qi as *const () as usize,
            com_add_ref::<OpcPartInner> as *const () as usize,
            com_release::<OpcPartInner> as *const () as usize,
            part_get_rel_set as *const () as usize,
            part_get_content_stream as *const () as usize,
            part_get_name as *const () as usize,
            part_get_content_type as *const () as usize,
            part_get_compression as *const () as usize,
        ]
    })
}

struct OpcPartEnumInner {
    items: Vec<Arc<OpcPartData>>,
    pos: Mutex<isize>,
}

impl Drop for OpcPartEnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcPartEnum = *mut ComObj<OpcPartEnumInner>;

unsafe extern "win64" fn part_enum_qi(
    this: POpcPartEnum,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcPartEnumerator])
}

unsafe extern "win64" fn part_enum_move_next(this: POpcPartEnum, has_next: *mut BOOL) -> HRESULT {
    if this.is_null() || has_next.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = inner.items.len() as isize;
    if *pos < len {
        *pos += 1;
    }
    std::ptr::write_unaligned(has_next, if *pos >= 0 && *pos < len { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn part_enum_move_prev(this: POpcPartEnum, has_prev: *mut BOOL) -> HRESULT {
    if this.is_null() || has_prev.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = inner.items.len() as isize;
    if *pos >= 0 {
        *pos -= 1;
    }
    std::ptr::write_unaligned(has_prev, if *pos >= 0 && *pos < len { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn part_enum_get_current(
    this: POpcPartEnum,
    pp_part: *mut *mut c_void,
) -> HRESULT {
    if pp_part.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_part);
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    if pos < 0 || (pos as usize) >= inner.items.len() {
        return OPC_E_ENUM_INVALID_POSITION;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_part_vtbl(),
        OpcPartInner {
            part: Arc::clone(&inner.items[pos as usize]),
        },
    );
    std::ptr::write_unaligned(pp_part, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn part_enum_clone(
    this: POpcPartEnum,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_part_enum_vtbl(),
        OpcPartEnumInner {
            items: inner.items.clone(),
            pos: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

fn opc_part_enum_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            part_enum_qi as *const () as usize,
            com_add_ref::<OpcPartEnumInner> as *const () as usize,
            com_release::<OpcPartEnumInner> as *const () as usize,
            part_enum_move_next as *const () as usize,
            part_enum_move_prev as *const () as usize,
            part_enum_get_current as *const () as usize,
            part_enum_clone as *const () as usize,
        ]
    })
}

struct OpcPartSetInner {
    pkg: Arc<OpcPackageData>,
}

impl Drop for OpcPartSetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcPartSet = *mut ComObj<OpcPartSetInner>;

unsafe extern "win64" fn pset_qi(
    this: POpcPartSet,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcPartSet])
}

unsafe extern "win64" fn pset_get_part(
    this: POpcPartSet,
    name: *mut c_void,
    pp_part: *mut *mut c_void,
) -> HRESULT {
    if pp_part.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_part);
    if this.is_null() || name.is_null() {
        return E_POINTER;
    }
    let Some(path) = extract_uri_path(name) else {
        return E_INVALIDARG;
    };
    let key = path.to_ascii_lowercase();
    let found = {
        let parts = ComObj::inner(this).pkg.parts.lock().unwrap_or_else(|e| e.into_inner());
        parts.get(&key).map(Arc::clone)
    };
    match found {
        Some(part) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(opc_part_vtbl(), OpcPartInner { part });
            std::ptr::write_unaligned(pp_part, obj as *mut c_void);
            S_OK
        }
        None => OPC_E_NO_SUCH_PART,
    }
}

unsafe extern "win64" fn pset_create_part(
    this: POpcPartSet,
    name: *mut c_void,
    content_type: LPCWSTR,
    compression_options: i32,
    pp_part: *mut *mut c_void,
) -> HRESULT {
    if pp_part.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_part);
    if this.is_null() || name.is_null() || content_type.is_null() {
        return E_POINTER;
    }
    let Some(path) = extract_uri_path(name) else {
        return E_INVALIDARG;
    };
    let ctype = read_wide_z(content_type, DEFAULT_MAX_STR_LEN);
    let key = path.to_ascii_lowercase();
    let part = Arc::new(OpcPartData {
        path: path.clone(),
        content_type: ctype,
        compression: compression_options,
        content: Arc::new(Mutex::new(Vec::new())),
        rels: Arc::new(OpcRelSetData {
            source_path: path,
            rels: Mutex::new(Vec::new()),
        }),
    });
    {
        let mut parts = ComObj::inner(this).pkg.parts.lock().unwrap_or_else(|e| e.into_inner());
        if parts.contains_key(&key) {
            return OPC_E_DUPLICATE_PART;
        }
        parts.insert(key, Arc::clone(&part));
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_part_vtbl(), OpcPartInner { part });
    std::ptr::write_unaligned(pp_part, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pset_delete_part(this: POpcPartSet, name: *mut c_void) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_POINTER;
    }
    let Some(path) = extract_uri_path(name) else {
        return E_INVALIDARG;
    };
    let key = path.to_ascii_lowercase();
    let mut parts = ComObj::inner(this).pkg.parts.lock().unwrap_or_else(|e| e.into_inner());
    if parts.remove(&key).is_some() { S_OK } else { OPC_E_NO_SUCH_PART }
}

unsafe extern "win64" fn pset_part_exists(
    this: POpcPartSet,
    name: *mut c_void,
    pf_exists: *mut BOOL,
) -> HRESULT {
    if this.is_null() || name.is_null() || pf_exists.is_null() {
        return E_POINTER;
    }
    let Some(path) = extract_uri_path(name) else {
        return E_INVALIDARG;
    };
    let key = path.to_ascii_lowercase();
    let exists = ComObj::inner(this)
        .pkg
        .parts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&key);
    std::ptr::write_unaligned(pf_exists, if exists { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn pset_get_enum(this: POpcPartSet, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_POINTER;
    }
    let items: Vec<Arc<OpcPartData>> = ComObj::inner(this)
        .pkg
        .parts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_part_enum_vtbl(), OpcPartEnumInner { items, pos: Mutex::new(-1) });
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

fn opc_part_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pset_qi as *const () as usize,
            com_add_ref::<OpcPartSetInner> as *const () as usize,
            com_release::<OpcPartSetInner> as *const () as usize,
            pset_get_part as *const () as usize,
            pset_create_part as *const () as usize,
            pset_delete_part as *const () as usize,
            pset_part_exists as *const () as usize,
            pset_get_enum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IOpcPackage (5 slots)
// ---------------------------------------------------------------------------

struct OpcPackageInner {
    pkg: Arc<OpcPackageData>,
}

impl Drop for OpcPackageInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcPackage = *mut ComObj<OpcPackageInner>;

unsafe extern "win64" fn pkg_qi(
    this: POpcPackage,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcPackage])
}

unsafe extern "win64" fn pkg_get_part_set(
    this: POpcPackage,
    pp_part_set: *mut *mut c_void,
) -> HRESULT {
    if pp_part_set.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_part_set);
    if this.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_part_set_vtbl(),
        OpcPartSetInner {
            pkg: Arc::clone(&ComObj::inner(this).pkg),
        },
    );
    std::ptr::write_unaligned(pp_part_set, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pkg_get_rel_set(
    this: POpcPackage,
    pp_rel_set: *mut *mut c_void,
) -> HRESULT {
    if pp_rel_set.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_rel_set);
    if this.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        opc_rel_set_vtbl(),
        OpcRelSetInner {
            set: Arc::clone(&ComObj::inner(this).pkg.rels),
        },
    );
    std::ptr::write_unaligned(pp_rel_set, obj as *mut c_void);
    S_OK
}

fn opc_package_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pkg_qi as *const () as usize,
            com_add_ref::<OpcPackageInner> as *const () as usize,
            com_release::<OpcPackageInner> as *const () as usize,
            pkg_get_part_set as *const () as usize,
            pkg_get_rel_set as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ZIP / DEFLATE archive writer & reader (backed by system libz)
// ---------------------------------------------------------------------------

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn raw_deflate(input: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let mut strm: MacZStream = std::mem::zeroed();
        let rc = host_deflateInit2_(
            &mut strm,
            6,
            Z_DEFLATED,
            -15, // raw deflate (ZIP method 8)
            8,
            Z_DEFAULT_STRATEGY,
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        );
        if rc != Z_OK {
            return None;
        }
        let mut out = vec![0u8; input.len() + (input.len() / 10) + 64];
        strm.next_in = input.as_ptr();
        strm.avail_in = input.len() as u32;
        strm.next_out = out.as_mut_ptr();
        strm.avail_out = out.len() as u32;
        let rc = host_deflate(&mut strm, Z_FINISH);
        let written = strm.total_out;
        host_deflateEnd(&mut strm);
        if rc != Z_STREAM_END {
            return None;
        }
        out.truncate(written);
        Some(out)
    }
}

const MAX_INFLATE_SIZE: usize = 256 * 1024 * 1024;
const MAX_INITIAL_INFLATE_ALLOC: usize = 4 * 1024 * 1024;

fn raw_inflate(input: &[u8], expected_size: usize) -> Option<Vec<u8>> {
    if expected_size > MAX_INFLATE_SIZE || input.len() > u32::MAX as usize {
        return None;
    }
    unsafe {
        let mut strm: MacZStream = std::mem::zeroed();
        let rc = host_inflateInit2_(
            &mut strm,
            -15, // raw inflate
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        );
        if rc != Z_OK {
            return None;
        }
        let init_cap = expected_size.clamp(64, MAX_INITIAL_INFLATE_ALLOC);
        let mut out = vec![0u8; init_cap];
        strm.next_in = input.as_ptr();
        strm.avail_in = input.len() as u32;
        let mut total = 0usize;
        loop {
            if total == out.len() {
                if out.len() >= MAX_INFLATE_SIZE {
                    host_inflateEnd(&mut strm);
                    return None;
                }
                let next_len = out.len().saturating_mul(2).clamp(64, MAX_INFLATE_SIZE);
                out.resize(next_len, 0);
            }
            strm.next_out = out.as_mut_ptr().add(total);
            strm.avail_out = (out.len() - total).min(u32::MAX as usize) as u32;
            let rc = host_inflate(&mut strm, Z_FINISH);
            total = strm.total_out;
            if total > out.len() {
                host_inflateEnd(&mut strm);
                return None;
            }
            if rc == Z_STREAM_END {
                host_inflateEnd(&mut strm);
                out.truncate(total);
                return Some(out);
            }
            if rc != Z_OK && rc != -5 {
                host_inflateEnd(&mut strm);
                return None;
            }
            if strm.avail_in == 0 && strm.avail_out > 0 {
                host_inflateEnd(&mut strm);
                return None;
            }
        }
    }
}

fn build_opc_zip(pkg: &OpcPackageData) -> Vec<u8> {
    let mut entries: Vec<(String, Vec<u8>, bool)> = Vec::new();
    let mut ct_xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n",
    );

    let root_rels = pkg.rels.rels.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !root_rels.is_empty() {
        entries.push(("_rels/.rels".to_string(), serialize_rels_xml(&root_rels), true));
    }

    let parts: Vec<Arc<OpcPartData>> = pkg
        .parts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();

    for p in &parts {
        ct_xml.push_str(&format!(
            "<Override PartName=\"{}\" ContentType=\"{}\"/>\n",
            xml_escape(&p.path),
            xml_escape(&p.content_type),
        ));
        let data = p.content.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let zip_name = p.path.trim_start_matches('/').to_string();
        entries.push((zip_name, data, p.compression != OPC_COMPRESSION_NONE));

        let prels = p.rels.rels.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !prels.is_empty() {
            let rpath = compute_rels_part_path(&p.path).trim_start_matches('/').to_string();
            entries.push((rpath, serialize_rels_xml(&prels), true));
        }
    }

    ct_xml.push_str("</Types>\n");
    entries.insert(0, ("[Content_Types].xml".to_string(), ct_xml.into_bytes(), true));

    let mut archive = Vec::new();
    let mut central_dir = Vec::new();

    for (name, data, want_deflate) in &entries {
        let local_off = archive.len() as u32;
        let crc = crc32(data);
        let (method, payload): (u16, Vec<u8>) = if *want_deflate && !data.is_empty() {
            match raw_deflate(data) {
                Some(def) if def.len() < data.len() => (8, def),
                _ => (0, data.clone()),
            }
        } else {
            (0, data.clone())
        };
        let name_b = name.as_bytes();

        // Local file header (30 bytes)
        archive.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        archive.extend_from_slice(&20u16.to_le_bytes()); // version needed
        archive.extend_from_slice(&0u16.to_le_bytes());  // flags
        archive.extend_from_slice(&method.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());  // mod time
        archive.extend_from_slice(&0u16.to_le_bytes());  // mod date
        archive.extend_from_slice(&crc.to_le_bytes());
        archive.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(data.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());  // extra len
        archive.extend_from_slice(name_b);
        archive.extend_from_slice(&payload);

        // Central directory header (46 bytes)
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0u16.to_le_bytes());  // flags
        central_dir.extend_from_slice(&method.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central_dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central_dir.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central_dir.extend_from_slice(&local_off.to_le_bytes());
        central_dir.extend_from_slice(name_b);
    }

    let cd_offset = archive.len() as u32;
    let cd_size = central_dir.len() as u32;
    archive.extend_from_slice(&central_dir);

    // End of Central Directory record (22 bytes)
    let count = entries.len() as u16;
    archive.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&count.to_le_bytes());
    archive.extend_from_slice(&count.to_le_bytes());
    archive.extend_from_slice(&cd_size.to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive
}

fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = tag.get(start..)?;
    let end = rest.find('"')?;
    let val = rest.get(..end)?;
    Some(
        val.replace("&quot;", "\"")
            .replace("&gt;", ">")
            .replace("&lt;", "<")
            .replace("&amp;", "&"),
    )
}

fn parse_opc_zip(bytes: &[u8]) -> Result<Arc<OpcPackageData>, HRESULT> {
    // Locate EOCD signature 0x06054B50 from end of archive.
    if bytes.len() < 22 {
        return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
    }
    let search_start = bytes.len().saturating_sub(65557);
    let mut eocd_pos = None;
    for i in (search_start..=bytes.len() - 22).rev() {
        if &bytes[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let Some(ep) = eocd_pos else {
        return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
    };
    let entry_count = u16::from_le_bytes([bytes[ep + 10], bytes[ep + 11]]) as usize;
    let cd_offset = u32::from_le_bytes(bytes[ep + 16..ep + 20].try_into().unwrap()) as usize;

    let mut raw_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > bytes.len() || &bytes[pos..pos + 4] != b"PK\x01\x02" {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        }
        let method = u16::from_le_bytes([bytes[pos + 10], bytes[pos + 11]]);
        let comp_sz = u32::from_le_bytes(bytes[pos + 20..pos + 24].try_into().unwrap()) as usize;
        let uncomp_sz = u32::from_le_bytes(bytes[pos + 24..pos + 28].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 30], bytes[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[pos + 32], bytes[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes(bytes[pos + 42..pos + 46].try_into().unwrap()) as usize;
        if pos + 46 + name_len > bytes.len() {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        }
        let name = String::from_utf8_lossy(&bytes[pos + 46..pos + 46 + name_len]).into_owned();
        pos += 46 + name_len + extra_len + comment_len;

        if local_off + 30 > bytes.len() || &bytes[local_off..local_off + 4] != b"PK\x03\x04" {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        }
        let l_name_len = u16::from_le_bytes([bytes[local_off + 26], bytes[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([bytes[local_off + 28], bytes[local_off + 29]]) as usize;
        let Some(data_start) = local_off
            .checked_add(30)
            .and_then(|v| v.checked_add(l_name_len))
            .and_then(|v| v.checked_add(l_extra_len))
        else {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        };
        let Some(data_end) = data_start.checked_add(comp_sz) else {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        };
        let Some(comp_slice) = bytes.get(data_start..data_end) else {
            return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE);
        };
        let content = match method {
            0 => comp_slice.to_vec(),
            8 => raw_inflate(comp_slice, uncomp_sz).ok_or(OPC_E_ZIP_CORRUPTED_ARCHIVE)?,
            _ => return Err(OPC_E_ZIP_CORRUPTED_ARCHIVE),
        };
        raw_files.insert(name, content);
    }

    // Parse [Content_Types].xml for overrides & defaults
    let mut overrides: BTreeMap<String, String> = BTreeMap::new();
    let mut defaults: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ct_bytes) = raw_files.get("[Content_Types].xml") {
        let ct_str = String::from_utf8_lossy(ct_bytes);
        for chunk in ct_str.split('<') {
            if chunk.starts_with("Override ") {
                if let (Some(pn), Some(ct)) = (extract_xml_attr(chunk, "PartName"), extract_xml_attr(chunk, "ContentType")) {
                    overrides.insert(pn.to_ascii_lowercase(), ct);
                }
            } else if chunk.starts_with("Default ") {
                if let (Some(ext), Some(ct)) = (extract_xml_attr(chunk, "Extension"), extract_xml_attr(chunk, "ContentType")) {
                    defaults.insert(ext.to_ascii_lowercase(), ct);
                }
            }
        }
    }

    let pkg = Arc::new(OpcPackageData {
        parts: Mutex::new(BTreeMap::new()),
        rels: Arc::new(OpcRelSetData {
            source_path: String::from("/"),
            rels: Mutex::new(Vec::new()),
        }),
    });

    // Populate parts (excluding [Content_Types].xml and .rels files)
    let mut rels_files: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, data) in raw_files {
        if name.eq_ignore_ascii_case("[Content_Types].xml") || name.ends_with('/') {
            continue;
        }
        let norm_path = format!("/{}", name.trim_start_matches('/'));
        if is_rels_part_path(&norm_path) {
            rels_files.push((norm_path, data));
            continue;
        }
        let lower = norm_path.to_ascii_lowercase();
        let ctype = overrides
            .get(&lower)
            .cloned()
            .or_else(|| {
                uri_extension(&norm_path)
                    .and_then(|e| defaults.get(&e.trim_start_matches('.').to_ascii_lowercase()))
                    .cloned()
            })
            .unwrap_or_else(|| String::from("application/octet-stream"));
        let part = Arc::new(OpcPartData {
            path: norm_path.clone(),
            content_type: ctype,
            compression: OPC_COMPRESSION_NORMAL,
            content: Arc::new(Mutex::new(data)),
            rels: Arc::new(OpcRelSetData {
                source_path: norm_path,
                rels: Mutex::new(Vec::new()),
            }),
        });
        pkg.parts.lock().unwrap_or_else(|e| e.into_inner()).insert(lower, part);
    }

    // Parse .rels XML files into package or part relationship sets
    for (rpath, rdata) in rels_files {
        let Some(src_path) = compute_source_path_from_rels(&rpath) else {
            continue;
        };
        let xml = String::from_utf8_lossy(&rdata);
        let mut parsed = Vec::new();
        for chunk in xml.split('<') {
            if chunk.starts_with("Relationship ") {
                if let (Some(id), Some(rt), Some(target)) = (
                    extract_xml_attr(chunk, "Id"),
                    extract_xml_attr(chunk, "Type"),
                    extract_xml_attr(chunk, "Target"),
                ) {
                    let mode = match extract_xml_attr(chunk, "TargetMode").as_deref() {
                        Some("External") => 1,
                        _ => OPC_URI_TARGET_MODE_INTERNAL,
                    };
                    parsed.push(OpcRelData {
                        id,
                        rel_type: rt,
                        source_path: src_path.clone(),
                        target_uri: target,
                        target_mode: mode,
                    });
                }
            }
        }
        if src_path == "/" {
            pkg.rels.rels.lock().unwrap_or_else(|e| e.into_inner()).extend(parsed);
        } else if let Some(part) = pkg
            .parts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&src_path.to_ascii_lowercase())
        {
            part.rels.rels.lock().unwrap_or_else(|e| e.into_inner()).extend(parsed);
        }
    }

    Ok(pkg)
}

// ---------------------------------------------------------------------------
// IOpcFactory (10 slots)
// ---------------------------------------------------------------------------

struct OpcFactoryInner;

impl Drop for OpcFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcFactory = *mut ComObj<OpcFactoryInner>;

unsafe extern "win64" fn fac_qi(
    this: POpcFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOpcFactory])
}

unsafe extern "win64" fn fac_create_root_uri(
    _this: POpcFactory,
    pp_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_uri);
    let obj = new_opc_uri_obj(String::from("/"), false);
    std::ptr::write_unaligned(pp_uri, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fac_create_part_uri(
    _this: POpcFactory,
    pwz_uri: LPCWSTR,
    pp_part_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_part_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_part_uri);
    if pwz_uri.is_null() {
        return E_POINTER;
    }
    let raw = read_wide_z(pwz_uri, DEFAULT_MAX_STR_LEN);
    match normalize_part_path(&raw) {
        Ok(norm) => {
            let obj = new_opc_uri_obj(norm, true);
            std::ptr::write_unaligned(pp_part_uri, obj as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fac_create_stream_on_file(
    _this: POpcFactory,
    filename: LPCWSTR,
    io_mode: u32,
    _sa: *const c_void,
    _flags: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(win_path) = read_wide_z_opt(filename, DEFAULT_MAX_STR_LEN) else {
        return E_POINTER;
    };
    let host = resolve_opc_path(&win_path);
    let (file_res, writable) = match io_mode {
        OPC_STREAM_IO_READ => (std::fs::File::open(&host), false),
        OPC_STREAM_IO_WRITE => (
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&host),
            true,
        ),
        _ => return E_INVALIDARG,
    };
    let Ok(file) = file_res else {
        return 0x8007_0002u32 as i32; // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        file_stream_vtbl(),
        FileStreamInner {
            file: Mutex::new(file),
            writable,
        },
    );
    std::ptr::write_unaligned(pp_stream, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fac_create_package(
    _this: POpcFactory,
    pp_package: *mut *mut c_void,
) -> HRESULT {
    if pp_package.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_package);
    let pkg = Arc::new(OpcPackageData {
        parts: Mutex::new(BTreeMap::new()),
        rels: Arc::new(OpcRelSetData {
            source_path: String::from("/"),
            rels: Mutex::new(Vec::new()),
        }),
    });
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_package_vtbl(), OpcPackageInner { pkg });
    std::ptr::write_unaligned(pp_package, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fac_read_package_from_stream(
    _this: POpcFactory,
    stream: *mut c_void,
    _flags: u32,
    pp_package: *mut *mut c_void,
) -> HRESULT {
    if pp_package.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_package);
    if stream.is_null() {
        return E_POINTER;
    }
    let _ = com_call_slot(stream, 5, 0, 0, 0); // Seek(0, SET)
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut nread = 0u32;
        let hr = com_call_slot(
            stream,
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            &mut nread as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        let got = (nread as usize).min(chunk.len());
        if got == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..got]);
        if data.len() > 256 * 1024 * 1024 {
            return E_OUTOFMEMORY;
        }
    }
    match parse_opc_zip(&data) {
        Ok(pkg) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(opc_package_vtbl(), OpcPackageInner { pkg });
            std::ptr::write_unaligned(pp_package, obj as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fac_write_package_to_stream(
    _this: POpcFactory,
    package: *mut c_void,
    _flags: u32,
    stream: *mut c_void,
) -> HRESULT {
    if package.is_null() || stream.is_null() {
        return E_POINTER;
    }
    let Some(pkg_obj) = com_from_iface::<OpcPackageInner>(package, opc_package_vtbl()) else {
        return E_INVALIDARG;
    };
    let zip_bytes = build_opc_zip(&pkg_obj.inner.pkg);
    let mut written = 0u32;
    com_call_slot(
        stream,
        4,
        zip_bytes.as_ptr() as u64,
        zip_bytes.len() as u64,
        &mut written as *mut u32 as u64,
    )
}

unsafe extern "win64" fn fac_create_dsig_mgr(
    _this: POpcFactory,
    _package: *mut c_void,
    pp_mgr: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_mgr);
    E_NOTIMPL
}

fn opc_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fac_qi as *const () as usize,
            com_add_ref::<OpcFactoryInner> as *const () as usize,
            com_release::<OpcFactoryInner> as *const () as usize,
            fac_create_root_uri as *const () as usize,
            fac_create_part_uri as *const () as usize,
            fac_create_stream_on_file as *const () as usize,
            fac_create_package as *const () as usize,
            fac_read_package_from_stream as *const () as usize,
            fac_write_package_to_stream as *const () as usize,
            fac_create_dsig_mgr as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

struct OpcClassFactory;

impl Drop for OpcClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POpcCf = *mut ComObj<OpcClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: POpcCf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: POpcCf,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(opc_factory_vtbl(), OpcFactoryInner);
    let hr = fac_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: POpcCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn opc_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<OpcClassFactory> as *const () as usize,
            com_release::<OpcClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_OpcFactory {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(opc_cf_vtbl(), OpcClassFactory);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::misc::ole32::CreateStreamOnHGlobal;

    #[test]
    fn opc_factory_uri_package_zip_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_OpcFactory, &IID_IClassFactory, &mut cf), S_OK);
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IOpcFactory as *const Guid as u64, &mut fac as *mut _ as u64),
                S_OK
            );

            // Root URI & Part URI & relationships URI & relative URI
            let mut root_uri: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 3, &mut root_uri as *mut _ as u64, 0, 0), S_OK);
            let wpart = to_wide_z("/word/document.xml");
            let mut part_uri: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(fac, 4, wpart.as_ptr() as u64, &mut part_uri as *mut _ as u64, 0),
                S_OK
            );
            let mut rels_uri: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(part_uri, 28, &mut rels_uri as *mut _ as u64, 0, 0), S_OK);
            let mut raw_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(rels_uri, 18, &mut raw_bstr as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(read_wide_z(raw_bstr, 128), "/word/_rels/document.xml.rels");
            SysFreeString(raw_bstr);

            let mut is_rels: BOOL = FALSE;
            assert_eq!(com_call_slot(rels_uri, 33, &mut is_rels as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(is_rels, TRUE);
            com_call_release(rels_uri);
            com_call_release(root_uri);

            // Create package, add part + relationship, serialize to ZIP stream, read back
            let mut pkg: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 6, &mut pkg as *mut _ as u64, 0, 0), S_OK);

            let mut pset: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg, 3, &mut pset as *mut _ as u64, 0, 0), S_OK);
            let wctype = to_wide_z("application/xml");
            let mut part: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    pset,
                    4,
                    &[part_uri as u64, wctype.as_ptr() as u64, OPC_COMPRESSION_NORMAL as u64, &mut part as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut cstm: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(part, 4, &mut cstm as *mut _ as u64, 0, 0), S_OK);
            let xml = b"<doc>Hello OPC ZIP Package!</doc>";
            assert_eq!(com_call_slot(cstm, 4, xml.as_ptr() as u64, xml.len() as u64, 0), S_OK);
            com_call_release(cstm);

            let mut rset: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg, 4, &mut rset as *mut _ as u64, 0, 0), S_OK);
            let wrid = to_wide_z("rId1");
            let wrtype = to_wide_z("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument");
            assert_eq!(
                com_call_slot_raw(
                    rset,
                    4,
                    &[wrid.as_ptr() as u64, wrtype.as_ptr() as u64, part_uri as u64, OPC_URI_TARGET_MODE_INTERNAL as u64, 0]
                ),
                Some(S_OK as u64)
            );
            com_call_release(rset);

            // Write ZIP package to HGlobal IStream
            let mut zip_stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut zip_stm), S_OK);
            assert_eq!(com_call_slot(fac, 8, pkg as u64, 0, zip_stm as u64), S_OK);

            // Read back package from ZIP stream
            let mut pkg2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 7, zip_stm as u64, 0, &mut pkg2 as *mut _ as u64), S_OK);
            let mut pset2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(pkg2, 3, &mut pset2 as *mut _ as u64, 0, 0), S_OK);
            let mut part2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(pset2, 3, part_uri as u64, &mut part2 as *mut _ as u64, 0), S_OK);
            let mut cstm2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(part2, 4, &mut cstm2 as *mut _ as u64, 0, 0), S_OK);
            let mut rbuf = [0u8; 64];
            let mut nread = 0u32;
            let _ = com_call_slot(cstm2, 3, rbuf.as_mut_ptr() as u64, 64, &mut nread as *mut _ as u64);
            assert_eq!(&rbuf[..nread as usize], xml);

            com_call_release(cstm2);
            com_call_release(part2);
            com_call_release(pset2);
            com_call_release(pkg2);
            com_call_release(zip_stm);
            com_call_release(part);
            com_call_release(pset);
            com_call_release(pkg);
            com_call_release(part_uri);
            com_call_release(fac);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // Untrusted expected_size exceeding MAX_INFLATE_SIZE rejected without OOM
            assert!(raw_inflate(b"abc", u32::MAX as usize).is_none());
        }
    }
}
