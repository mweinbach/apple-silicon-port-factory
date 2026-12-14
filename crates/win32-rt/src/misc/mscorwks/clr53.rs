//! Verified Win64 `mscorwks.dll` activation-context, assembly-manifest (CMS),
//! Fusion application-history, and runtime-metadata bridge exports.
//!
//! Corroborated sources & Win64 ABI verification:
//! - `CreateActContext`, `CreateActContextInternal` (`mscorwks.dll` @53, @26):
//!   Windows SDK `isolation.h`, .NET Reference Source
//!   `System.Deployment.Internal.Isolation.IsolationInterop` & `IActContext`
//!   (`{0af57545-a72a-4fbe-813c-8554ed7d4528}`, 21 vtable slots), and static
//!   Win64 parameter-struct layout (`CreateActContextParameters`,
//!   `CreateActContextParametersSource`, `CreateActContextParametersSourceDefinitionAppid`)
//!   verified in reference Win64 `mscorwks.dll`.
//! - `CreateCMSFromXml`, `CreateCMSFromXmlInternal`, `ParseManifest`,
//!   `ParseManifestInternal` (`mscorwks.dll` @58, @27, @105, @32):
//!   Windows SDK `isolation.h`, .NET Reference Source `IsolationInterop`,
//!   `ICMS` (`{a504e5b0-8ccf-4cb4-9902-c9d1b9abd033}`, 25 vtable slots with
//!   `MetadataSectionEntry` at slot 14), `ISection` (`{285a8862-...}`, 7 slots),
//!   `ISectionEntry` (`{285a8861-...}`, 5 slots), `ISectionWithStringKey`
//!   (`{285a8871-...}`, 5 slots), `ISectionWithReferenceIdentityKey`
//!   (`{285a8876-...}`, 4 slots), `IMetadataSectionEntry` (`{ab1ed79f-...}`,
//!   26 slots), `IFileEntry` (`{a2a55fad-...}`, 18 slots), and
//!   `IManifestParseErrorCallback::OnError` (slot 3, 7 args) verified in
//!   reference Win64 `mscorwks.dll`.
//! - `CreateHistoryReader`, `LookupHistoryAssembly` (`mscorwks.dll` @59, @101):
//!   Microsoft Learn, SSCLI 1.0/2.0 `clr/src/inc/fusionpriv.idl` &
//!   `clr/src/fusion/binder/{hbindlog,histini}.cpp`, with `IID_IHistoryReader`
//!   (`{1d23df4d-a1e2-4b8b-93d6-6ea3dc285a54}`) and `IID_IHistoryAssembly`
//!   (`{e6096a07-e188-4a49-8d50-2a0172a0d205}`) corroborated in reference
//!   Win64 `mscorwks.dll`.
//! - `GetMetaDataInternalInterface`, `GetMetaDataInternalInterfaceFromPublic`,
//!   `GetMetaDataPublicInterfaceFromInternal` (`mscorwks.dll` @81, @82, @83):
//!   SSCLI 2.0 / CoreCLR `metadata.h` (`mdinternal.h`) and static Win64 ABI of
//!   `IID_IMDInternalImport` (`{ce0f34ed-bbc6-11d2-941e-0000f8083460}`) and the
//!   107-slot `MDInternalRO` vtable (`0..106`) verified in reference Win64
//!   `mscorwks.dll`. All read-only metadata token counts, enumerators, name/sig/
//!   props/layout/assembly/generics/custom-attribute/table/version queries run
//!   on parsed ECMA-335 metadata tables and heaps, and round-trip with
//!   `rometadata` (`IMetaDataImport`, `IMetaDataImport2`,
//!   `IMetaDataAssemblyImport`, `IMetaDataTables`).

use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid, IID_IUnknown};
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile};
use crate::kernel32::memory::{
    guest_io_accessible, inaccessible, read_guest_io_bytes, read_terminated_text,
};
use crate::kernel32::threads::CloseHandle;
use crate::misc::clr::metadata::{decode_type_def_or_ref_coded, read_compressed_uint, table as md_table};
use crate::misc::combase::interface::method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::rometadata::{import_root, open_scope_from_bytes, IID_IMetaDataImport};
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const E_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;
const E_SXS_MANIFEST_PARSE_ERROR: HRESULT = 0x8007_36B6u32 as i32;

const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
const MAX_MD_BYTES: usize = 64 * 1024 * 1024;
const MAX_XML_DEPTH: usize = 64;
const MAX_STR_CHARS: usize = 32768;

// CorOpenFlags supported by read-only metadata snapshots (matches rometadata).
const MD_READ_FLAGS: u32 = 0x0002 | 0x0010 | 0x0080 | 0x1000;

// Corroborated IIDs (verified in reference Win64 mscorwks.dll & SDK/SSCLI).
const IID_IEnumUnknown: Guid = guid("00000100-0000-0000-c000-000000000046");
const IID_IReferenceIdentity: Guid = guid("6eaf5ace-7917-4f3c-b129-e046a9704766");
const IID_IDefinitionIdentity: Guid = guid("587bf538-4d90-4a3c-9ef1-58a200a8a9e7");
const IID_IDefinitionAppId: Guid = guid("d91e12d8-98ed-47fa-9936-39421283d59b");
const IID_IReferenceAppId: Guid = guid("054f0bef-9e45-4363-8f5a-2f8e142d9a3b");
const IID_IEnumDefinitionIdentity: Guid = guid("f3549d9c-fc73-4793-9c00-1cd204254c0c");
const IID_IActContext: Guid = guid("0af57545-a72a-4fbe-813c-8554ed7d4528");
const IID_ICMS: Guid = guid("a504e5b0-8ccf-4cb4-9902-c9d1b9abd033");
const IID_ISection: Guid = guid("285a8862-c84a-11d7-850f-005cd062464f");
const IID_ISectionEntry: Guid = guid("285a8861-c84a-11d7-850f-005cd062464f");
const IID_ISectionWithStringKey: Guid = guid("285a8871-c84a-11d7-850f-005cd062464f");
const IID_ISectionWithReferenceIdentityKey: Guid = guid("285a8876-c84a-11d7-850f-005cd062464f");
const IID_IMetadataSectionEntry: Guid = guid("ab1ed79f-943e-407d-a80b-0744e3a95b28");
const IID_IFileEntry: Guid = guid("a2a55fad-349b-469b-bf12-adc33d14a937");
const IID_IHistoryReader: Guid = guid("1d23df4d-a1e2-4b8b-93d6-6ea3dc285a54");
const IID_IHistoryAssembly: Guid = guid("e6096a07-e188-4a49-8d50-2a0172a0d205");
const IID_IMDInternalImport: Guid = guid("ce0f34ed-bbc6-11d2-941e-0000f8083460");

// CreateActContextParameters::Flags bits (isolation.h / IsolationInterop).
const ACTCTX_FLAG_CUSTOM_STORE_LIST: u32 = 0x01;
const ACTCTX_FLAG_CULTURE_LIST: u32 = 0x02;
const ACTCTX_FLAG_PROC_ARCH_LIST: u32 = 0x04;
const ACTCTX_FLAG_PROC_ARCH: u32 = 0x08;
const ACTCTX_FLAG_SOURCE: u32 = 0x10;
const ACTCTX_FLAG_COMPONENT_STORE_TYPE: u32 = 0x20;
const ACTCTX_FLAG_ALL: u32 = 0x3F;

// CreateActContextParametersSource::SourceType values.
const ACTCTX_SOURCE_DEFINITION: u32 = 1;
const ACTCTX_SOURCE_REFERENCE: u32 = 2;

// ---------------------------------------------------------------------------
// Checked unaligned guest I/O & validated COM dispatch helpers
// ---------------------------------------------------------------------------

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

unsafe fn write_out_u32(out: *mut u32, val: u32) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_out_u64(out: *mut u64, val: u64) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<u64>(), true).is_some() {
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

unsafe fn write_out_filetime(out: *mut FILETIME, val: FILETIME) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<FILETIME>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn read_guid_checked(p: *const Guid) -> Result<Guid, HRESULT> {
    if p.is_null() || inaccessible(p as usize, size_of::<Guid>(), false).is_some() {
        return Err(E_POINTER);
    }
    Ok(p.read_unaligned())
}

unsafe fn read_wide_required(p: LPCWSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    read_terminated_text(p as usize, true, MAX_STR_CHARS).map_err(|_| E_POINTER)
}

unsafe fn read_wide_optional(p: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    read_terminated_text(p as usize, true, MAX_STR_CHARS)
        .map(Some)
        .map_err(|_| E_POINTER)
}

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

unsafe fn write_cotask_wide_out(out: *mut LPWSTR, val: Option<&str>) -> HRESULT {
    if write_out_lpwstr(out, null_mut()) != S_OK {
        return E_POINTER;
    }
    let Some(s) = val else {
        return S_OK;
    };
    match alloc_cotask_wide(s) {
        Ok(p) => {
            out.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_counted_wide(s: &str, buf: LPWSTR, pdw_size: *mut u32) -> HRESULT {
    if pdw_size.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(pdw_size as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let cap = pdw_size.read_unaligned() as usize;
    if buf.is_null() && cap > 0 {
        return E_INVALIDARG;
    }
    let words = to_wide_z(s);
    let needed = words.len() as u32;
    pdw_size.write_unaligned(needed);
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

unsafe fn checked_qi<T>(
    this: *mut ComObj<T>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    iids: &[Guid],
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown || iids.contains(&iid) {
        ComObj::add_ref(this);
        ppv.write_unaligned(this.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

struct OwnedCom(*mut c_void);

impl OwnedCom {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    unsafe fn add_ref_clone(&self) -> Result<Self, HRESULT> {
        let addref = method(self.0, 1)?;
        crate::call_guest8(addref, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(self.0))
    }

    fn into_raw(self) -> *mut c_void {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = method(self.0, 2) {
                crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn com_qi_checked(obj: *mut c_void, iid: &Guid) -> Result<OwnedCom, HRESULT> {
    if obj.is_null() {
        return Err(E_INVALIDARG);
    }
    let qi = method(obj, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        obj as u64,
        iid as *const Guid as u64,
        &mut out as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    method(out, 2)?;
    Ok(OwnedCom(out))
}

struct GuestFile(HANDLE);

impl Drop for GuestFile {
    fn drop(&mut self) {
        unsafe {
            if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
                CloseHandle(self.0);
            }
        }
    }
}

fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        E_FAIL
    } else if (err & 0x8000_0000) != 0 {
        err as HRESULT
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as HRESULT
    }
}

unsafe fn read_guest_file_bounded(path: &str, max_bytes: usize) -> Result<Vec<u8>, HRESULT> {
    let wide = to_wide_z(path);
    let h = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(hresult_from_win32(crate::teb::last_error()));
    }
    let file = GuestFile(h);
    let mut size: i64 = 0;
    if GetFileSizeEx(file.0, &mut size) == FALSE {
        return Err(hresult_from_win32(crate::teb::last_error()));
    }
    if size <= 0 {
        return Err(E_INVALIDARG);
    }
    let total = size as usize;
    if total > max_bytes {
        return Err(E_OUTOFMEMORY);
    }
    let mut buf = vec![0u8; total];
    let mut offset = 0usize;
    while offset < total {
        let mut got = 0u32;
        let chunk = (total - offset).min(u32::MAX as usize) as u32;
        if ReadFile(
            file.0,
            buf[offset..].as_mut_ptr().cast(),
            chunk,
            &mut got,
            null_mut(),
        ) == FALSE
        {
            return Err(hresult_from_win32(crate::teb::last_error()));
        }
        if got == 0 {
            break;
        }
        offset += got as usize;
    }
    buf.truncate(offset);
    if buf.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(buf)
}

fn decode_text_bytes(bytes: &[u8]) -> Result<String, HRESULT> {
    if bytes.is_empty() {
        return Err(E_INVALIDARG);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        if (bytes.len() - 2) % 2 != 0 {
            return Err(E_SXS_MANIFEST_PARSE_ERROR);
        }
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units).map_err(|_| E_SXS_MANIFEST_PARSE_ERROR);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        if (bytes.len() - 2) % 2 != 0 {
            return Err(E_SXS_MANIFEST_PARSE_ERROR);
        }
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units).map_err(|_| E_SXS_MANIFEST_PARSE_ERROR);
    }
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    std::str::from_utf8(slice)
        .map(str::to_string)
        .map_err(|_| E_SXS_MANIFEST_PARSE_ERROR)
}

// ---------------------------------------------------------------------------
// 1. Assembly Manifest Parsing (ICMS / ISection / ParseManifest / CreateCMSFromXml)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct XmlParseErr {
    line: u32,
    col: u32,
    cch: u32,
    hr: HRESULT,
}

#[derive(Clone, Debug, Default)]
struct ParsedIdentity {
    attrs: BTreeMap<String, String>,
}

impl ParsedIdentity {
    fn from_xml_attrs(attrs: &[(String, String)]) -> Self {
        let mut out = BTreeMap::new();
        for (k, v) in attrs {
            let local = local_xml_name(k).to_ascii_lowercase();
            out.insert(local, v.clone());
        }
        Self { attrs: out }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.attrs.get(&key.to_ascii_lowercase()).map(String::as_str)
    }

    fn display_text(&self) -> Option<String> {
        let name = self.get("name")?;
        if name.is_empty() {
            return None;
        }
        let mut parts = vec![name.to_string()];
        for (k, label) in [
            ("version", "Version"),
            ("culture", "Culture"),
            ("language", "Culture"),
            ("publickeytoken", "PublicKeyToken"),
            ("processorarchitecture", "ProcessorArchitecture"),
            ("type", "Type"),
        ] {
            if k == "language" && self.get("culture").is_some() {
                continue;
            }
            if let Some(v) = self.get(k) {
                if !v.is_empty() {
                    parts.push(format!("{label}={v}"));
                }
            }
        }
        Some(parts.join(", "))
    }

    fn matches_reference(&self, reference: &ParsedIdentity) -> bool {
        let Some(ref_name) = reference.get("name") else {
            return false;
        };
        let Some(def_name) = self.get("name") else {
            return false;
        };
        if !def_name.eq_ignore_ascii_case(ref_name) {
            return false;
        }
        for key in ["version", "publickeytoken", "processorarchitecture", "type"] {
            if let Some(rv) = reference.get(key) {
                if !rv.is_empty() && rv != "*" {
                    match self.get(key) {
                        Some(dv) if dv.eq_ignore_ascii_case(rv) => {}
                        _ => return false,
                    }
                }
            }
        }
        if let Some(rc) = reference.get("culture").or_else(|| reference.get("language")) {
            let r_norm = normalize_culture(rc);
            if !r_norm.is_empty() && r_norm != "*" {
                let d_norm = normalize_culture(
                    self.get("culture")
                        .or_else(|| self.get("language"))
                        .unwrap_or("neutral"),
                );
                if d_norm != r_norm {
                    return false;
                }
            }
        }
        true
    }
}

fn normalize_culture(c: &str) -> String {
    let low = c.trim().to_ascii_lowercase();
    if low.is_empty() || low == "neutral" {
        "neutral".to_string()
    } else {
        low
    }
}

#[derive(Clone, Debug, Default)]
struct ParsedFileEntry {
    name: String,
    hash_alg: u32,
    load_from: Option<String>,
    source_path: Option<String>,
    import_path: Option<String>,
    source_name: Option<String>,
    location: Option<String>,
    size: u64,
    group: Option<String>,
    flags: u32,
    writable_type: u32,
}

#[derive(Clone, Debug, Default)]
struct ParsedAsmRefEntry {
    identity: ParsedIdentity,
    codebase: Option<String>,
    size: u64,
}

#[derive(Clone, Debug, Default)]
struct ParsedEntryPoint {
    name: String,
    command_file: Option<String>,
    command_params: Option<String>,
    identity: Option<ParsedIdentity>,
}

#[derive(Clone, Debug, Default)]
struct ParsedManifest {
    local_path: Option<String>,
    identity: Option<ParsedIdentity>,
    files: Vec<ParsedFileEntry>,
    asm_refs: Vec<ParsedAsmRefEntry>,
    entry_points: Vec<ParsedEntryPoint>,
    strings: Vec<(String, String)>,
    prog_ids: Vec<(String, String)>,
    com_classes: Vec<(String, String)>,
    clr_surrogates: Vec<(String, String)>,
    window_classes: Vec<String>,
    default_perm_set_id: Option<String>,
    requested_exec_level: Option<String>,
    requested_ui_access: bool,
    runtime_image_version: Option<String>,
    content_type: Option<String>,
    manifest_flags: u32,
}

fn local_xml_name(qname: &str) -> &str {
    match qname.rsplit_once(':') {
        Some((_, local)) => local,
        None => qname,
    }
}

fn unescape_xml(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    if let Ok(cp) = u32::from_str_radix(&ent[2..], 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ if ent.starts_with('#') => {
                    if let Ok(cp) = ent[1..].parse::<u32>() {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
        }
    }
    out.push_str(rest);
    out
}

fn line_col_at(text: &str, byte_pos: usize) -> (u32, u32) {
    let prefix = &text[..byte_pos.min(text.len())];
    let mut line = 1u32;
    let mut col = 1u32;
    for b in prefix.bytes() {
        if b == b'\n' {
            line = line.saturating_add(1);
            col = 1;
        } else if b != b'\r' {
            col = col.saturating_add(1);
        }
    }
    (line, col)
}

fn parse_hash_alg(s: &str) -> u32 {
    match s.trim().to_ascii_lowercase().as_str() {
        "sha1" | "sha-1" | "http://www.w3.org/2000/09/xmldsig#sha1" => 0x8004,
        "sha256" | "sha-256" | "http://www.w3.org/2000/09/xmldsig#sha256" => 0x800C,
        "sha384" | "sha-384" => 0x800D,
        "sha512" | "sha-512" => 0x800E,
        "md5" => 0x8003,
        _ => 0,
    }
}

fn parse_xml_attributes(
    text: &str,
    slice_start: usize,
    raw: &str,
) -> Result<Vec<(String, String)>, XmlParseErr> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut attrs = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            let (line, col) = line_col_at(text, slice_start + i);
            return Err(XmlParseErr {
                line,
                col,
                cch: 1,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        let attr_name = &raw[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            let (line, col) = line_col_at(text, slice_start + name_start);
            return Err(XmlParseErr {
                line,
                col,
                cch: attr_name.len().max(1) as u32,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            let (line, col) = line_col_at(text, slice_start + i);
            return Err(XmlParseErr {
                line,
                col,
                cch: 1,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        let quote = bytes[i];
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            let (line, col) = line_col_at(text, slice_start + val_start);
            return Err(XmlParseErr {
                line,
                col,
                cch: 1,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        let attr_val = unescape_xml(&raw[val_start..i]);
        i += 1;
        attrs.push((attr_name.to_string(), attr_val));
    }
    Ok(attrs)
}

fn find_attr<'a>(attrs: &'a [(String, String)], local: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| local_xml_name(k).eq_ignore_ascii_case(local))
        .map(|(_, v)| v.as_str())
}

fn parse_manifest_xml(text: &str, local_path: Option<String>) -> Result<ParsedManifest, XmlParseErr> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<String> = Vec::new();
    let mut saw_root = false;
    let mut manifest = ParsedManifest {
        local_path,
        ..ParsedManifest::default()
    };

    let mut cur_dep_codebase: Option<String> = None;
    let mut cur_dep_size: u64 = 0;
    let mut cur_entry_point: Option<ParsedEntryPoint> = None;
    let mut cur_text_target: Option<&'static str> = None;
    let mut cur_text_buf = String::new();

    while i < bytes.len() {
        let Some(lt_rel) = text[i..].find('<') else {
            if !stack.is_empty() {
                let (line, col) = line_col_at(text, bytes.len());
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 1,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            }
            if !text[i..].trim().is_empty() {
                let (line, col) = line_col_at(text, i);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 1,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            }
            break;
        };
        let lt = i + lt_rel;
        if cur_text_target.is_some() {
            cur_text_buf.push_str(&text[i..lt]);
        } else if stack.is_empty() && !text[i..lt].trim().is_empty() {
            let (line, col) = line_col_at(text, i);
            return Err(XmlParseErr {
                line,
                col,
                cch: 1,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        i = lt;

        if text[i..].starts_with("<!--") {
            let Some(end_rel) = text[i + 4..].find("-->") else {
                let (line, col) = line_col_at(text, i);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 4,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            };
            i = i + 4 + end_rel + 3;
            continue;
        }
        if text[i..].starts_with("<?") {
            let Some(end_rel) = text[i + 2..].find("?>") else {
                let (line, col) = line_col_at(text, i);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 2,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            };
            i = i + 2 + end_rel + 2;
            continue;
        }
        if text[i..].starts_with("<![CDATA[") {
            let Some(end_rel) = text[i + 9..].find("]]>") else {
                let (line, col) = line_col_at(text, i);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 9,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            };
            if cur_text_target.is_some() {
                cur_text_buf.push_str(&text[i + 9..i + 9 + end_rel]);
            }
            i = i + 9 + end_rel + 3;
            continue;
        }

        // Find closing '>' outside quoted attribute values.
        let mut j = i + 1;
        let mut in_quote: u8 = 0;
        while j < bytes.len() {
            let b = bytes[j];
            if in_quote != 0 {
                if b == in_quote {
                    in_quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                in_quote = b;
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() {
            let (line, col) = line_col_at(text, i);
            return Err(XmlParseErr {
                line,
                col,
                cch: 1,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }

        let inner = text[i + 1..j].trim();
        let inner_offset = i + 1 + (text[i + 1..j].len() - text[i + 1..j].trim_start().len());
        i = j + 1;

        if inner.is_empty() {
            let (line, col) = line_col_at(text, lt);
            return Err(XmlParseErr {
                line,
                col,
                cch: 2,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }

        if let Some(close_name) = inner.strip_prefix('/') {
            let close_name = close_name.trim();
            let Some(open_name) = stack.pop() else {
                let (line, col) = line_col_at(text, lt);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: close_name.len().max(1) as u32,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            };
            if open_name != close_name {
                let (line, col) = line_col_at(text, lt);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: close_name.len().max(1) as u32,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            }
            let local = local_xml_name(&open_name);
            if let Some(target) = cur_text_target.take() {
                let val = unescape_xml(cur_text_buf.trim());
                cur_text_buf.clear();
                if !val.is_empty() {
                    match target {
                        "windowClass" => manifest.window_classes.push(val),
                        "progid" => manifest.prog_ids.push((val, String::new())),
                        _ => {}
                    }
                }
            }
            if local == "dependentAssembly" {
                cur_dep_codebase = None;
                cur_dep_size = 0;
            } else if local == "entryPoint" {
                if let Some(ep) = cur_entry_point.take() {
                    manifest.entry_points.push(ep);
                }
            }
            continue;
        }

        let (tag_body, self_closing) = match inner.strip_suffix('/') {
            Some(stripped) => (stripped.trim_end(), true),
            None => (inner, false),
        };
        let split_pos = tag_body
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(tag_body.len());
        let tag_qname = &tag_body[..split_pos];
        if tag_qname.is_empty()
            || !tag_qname
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        {
            let (line, col) = line_col_at(text, lt);
            return Err(XmlParseErr {
                line,
                col,
                cch: tag_qname.len().max(1) as u32,
                hr: E_SXS_MANIFEST_PARSE_ERROR,
            });
        }
        let attr_raw = &tag_body[split_pos..];
        let attrs = parse_xml_attributes(text, inner_offset + split_pos, attr_raw)?;
        let local = local_xml_name(tag_qname);

        if stack.is_empty() {
            if saw_root || local != "assembly" {
                let (line, col) = line_col_at(text, lt);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: tag_qname.len() as u32,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            }
            saw_root = true;
            if let Some(ver) = find_attr(&attrs, "manifestVersion") {
                if ver != "1.0" {
                    let (line, col) = line_col_at(text, lt);
                    return Err(XmlParseErr {
                        line,
                        col,
                        cch: ver.len().max(1) as u32,
                        hr: E_SXS_MANIFEST_PARSE_ERROR,
                    });
                }
            }
        }

        let parent_local = stack.last().map(|s| local_xml_name(s));
        match local {
            "assemblyIdentity" => {
                let id = ParsedIdentity::from_xml_attrs(&attrs);
                if id.get("name").map(str::is_empty).unwrap_or(true) {
                    let (line, col) = line_col_at(text, lt);
                    return Err(XmlParseErr {
                        line,
                        col,
                        cch: tag_qname.len() as u32,
                        hr: E_SXS_MANIFEST_PARSE_ERROR,
                    });
                }
                match parent_local {
                    Some("assembly") => {
                        manifest.identity = Some(id);
                    }
                    Some("dependentAssembly") => {
                        manifest.asm_refs.push(ParsedAsmRefEntry {
                            identity: id,
                            codebase: cur_dep_codebase.clone(),
                            size: cur_dep_size,
                        });
                    }
                    Some("entryPoint") => {
                        if let Some(ep) = cur_entry_point.as_mut() {
                            if ep.name.is_empty() {
                                if let Some(n) = id.get("name") {
                                    ep.name = n.to_string();
                                }
                            }
                            ep.identity = Some(id);
                        }
                    }
                    _ => {}
                }
            }
            "dependentAssembly" => {
                cur_dep_codebase = find_attr(&attrs, "codebase").map(str::to_string);
                cur_dep_size = find_attr(&attrs, "size")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
            }
            "file" => {
                if let Some(name) = find_attr(&attrs, "name") {
                    if !name.is_empty() {
                        let entry = ParsedFileEntry {
                            name: name.to_string(),
                            hash_alg: find_attr(&attrs, "hashalg")
                                .map(parse_hash_alg)
                                .unwrap_or(0),
                            load_from: find_attr(&attrs, "loadFrom").map(str::to_string),
                            source_path: find_attr(&attrs, "sourcePath").map(str::to_string),
                            import_path: find_attr(&attrs, "importPath").map(str::to_string),
                            source_name: find_attr(&attrs, "sourceName").map(str::to_string),
                            location: find_attr(&attrs, "location").map(str::to_string),
                            size: find_attr(&attrs, "size")
                                .and_then(|s| s.parse::<u64>().ok())
                                .unwrap_or(0),
                            group: find_attr(&attrs, "group").map(str::to_string),
                            flags: 0,
                            writable_type: 0,
                        };
                        manifest.files.push(entry);
                    }
                }
            }
            "entryPoint" => {
                let name = find_attr(&attrs, "name").unwrap_or("").to_string();
                let ep = ParsedEntryPoint {
                    name,
                    ..ParsedEntryPoint::default()
                };
                if self_closing {
                    manifest.entry_points.push(ep);
                } else {
                    cur_entry_point = Some(ep);
                }
            }
            "commandLine" => {
                if let Some(ep) = cur_entry_point.as_mut() {
                    let file = find_attr(&attrs, "file").map(str::to_string);
                    let params = find_attr(&attrs, "parameters").map(str::to_string);
                    if ep.name.is_empty() {
                        if let Some(f) = file.as_deref() {
                            ep.name = f.to_string();
                        }
                    }
                    ep.command_file = file;
                    ep.command_params = params;
                }
            }
            "string" => {
                if let (Some(id), Some(val)) = (find_attr(&attrs, "id"), find_attr(&attrs, "value"))
                {
                    manifest.strings.push((id.to_string(), val.to_string()));
                }
            }
            "comClass" => {
                if let Some(clsid) = find_attr(&attrs, "clsid") {
                    let progid = find_attr(&attrs, "progid").unwrap_or("").to_string();
                    if !progid.is_empty() {
                        manifest.prog_ids.push((progid.clone(), clsid.to_string()));
                    }
                    manifest.com_classes.push((clsid.to_string(), progid));
                }
            }
            "clrClass" | "clrSurrogate" => {
                if let Some(clsid) = find_attr(&attrs, "clsid") {
                    let name = find_attr(&attrs, "name").unwrap_or("").to_string();
                    if let Some(rtv) = find_attr(&attrs, "runtimeVersion") {
                        manifest.runtime_image_version = Some(rtv.to_string());
                    }
                    manifest.clr_surrogates.push((clsid.to_string(), name));
                }
            }
            "requestedExecutionLevel" => {
                if let Some(level) = find_attr(&attrs, "level") {
                    manifest.requested_exec_level = Some(level.to_string());
                }
                if let Some(ui) = find_attr(&attrs, "uiAccess") {
                    manifest.requested_ui_access = ui.eq_ignore_ascii_case("true");
                }
            }
            "defaultAssemblyRequest" => {
                if let Some(ps) = find_attr(&attrs, "permissionSetReference") {
                    manifest.default_perm_set_id = Some(ps.to_string());
                }
            }
            "deployment" => {
                if find_attr(&attrs, "install")
                    .map(|v| v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false)
                {
                    manifest.manifest_flags |= 1;
                }
            }
            "windowClass" if !self_closing => {
                cur_text_target = Some("windowClass");
                cur_text_buf.clear();
            }
            "progid" if !self_closing => {
                cur_text_target = Some("progid");
                cur_text_buf.clear();
            }
            _ => {}
        }

        if !self_closing {
            if stack.len() >= MAX_XML_DEPTH {
                let (line, col) = line_col_at(text, lt);
                return Err(XmlParseErr {
                    line,
                    col,
                    cch: 1,
                    hr: E_SXS_MANIFEST_PARSE_ERROR,
                });
            }
            stack.push(tag_qname.to_string());
        } else if local == "dependentAssembly" {
            cur_dep_codebase = None;
            cur_dep_size = 0;
        }
    }

    if !saw_root || !stack.is_empty() {
        let (line, col) = line_col_at(text, bytes.len());
        return Err(XmlParseErr {
            line,
            col,
            cch: 1,
            hr: E_SXS_MANIFEST_PARSE_ERROR,
        });
    }
    Ok(manifest)
}

unsafe fn invoke_parse_error_cb(
    cb: *mut c_void,
    err: &XmlParseErr,
    host_file: Option<&str>,
) -> Result<(), HRESULT> {
    if cb.is_null() {
        return Ok(());
    }
    let on_error = method(cb, 3)?;
    let wide_host = host_file.map(to_wide_z);
    let host_ptr = wide_host.as_ref().map_or(null(), |w| w.as_ptr());
    crate::call_guest8(
        on_error,
        cb as u64,
        err.line as u64,
        err.col as u64,
        err.cch as u64,
        err.hr as u32 as u64,
        host_ptr as u64,
        0,
        0,
    );
    Ok(())
}

// Create a real isolation.rs IDefinitionIdentity / IReferenceIdentity via GetIdentityAuthority.
unsafe fn build_isolation_identity(
    id: &ParsedIdentity,
    is_definition: bool,
) -> Result<OwnedCom, HRESULT> {
    let text = id.display_text().ok_or(E_INVALIDARG)?;
    let mut auth_raw: *mut c_void = null_mut();
    let hr = super::GetIdentityAuthority(&mut auth_raw);
    if hr < 0 || auth_raw.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let auth = OwnedCom(auth_raw);
    // IIdentityAuthority slot 3 = TextToDefinition, slot 4 = TextToReference.
    let slot = if is_definition { 3 } else { 4 };
    let fn_ptr = method(auth.as_ptr(), slot)?;
    let wide = to_wide_z(&text);
    let mut out_raw: *mut c_void = null_mut();
    let hr2 = crate::call_guest8(
        fn_ptr,
        auth.as_ptr() as u64,
        0,
        wide.as_ptr() as u64,
        &mut out_raw as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr2 < 0 || out_raw.is_null() {
        return Err(if hr2 < 0 { hr2 } else { E_FAIL });
    }
    Ok(OwnedCom(out_raw))
}

// Read attributes from any guest/native IDefinitionIdentity or IReferenceIdentity via COM slot 3.
unsafe fn read_identity_via_com(obj: *mut c_void, expected_iid: &Guid) -> Result<ParsedIdentity, HRESULT> {
    if obj.is_null() {
        return Err(E_INVALIDARG);
    }
    let iface = com_qi_checked(obj, expected_iid)?;
    let get_attr = method(iface.as_ptr(), 3)?;
    let mut attrs = BTreeMap::new();
    for attr_name in [
        "Name",
        "Version",
        "Culture",
        "Language",
        "PublicKeyToken",
        "ProcessorArchitecture",
        "Type",
    ] {
        let name_w = to_wide_z(attr_name);
        let mut out_w: LPWSTR = null_mut();
        let hr = crate::call_guest8(
            get_attr,
            iface.as_ptr() as u64,
            0,
            name_w.as_ptr() as u64,
            &mut out_w as *mut LPWSTR as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 && !out_w.is_null() {
            if let Ok(val) = read_terminated_text(out_w as usize, true, MAX_STR_CHARS) {
                if !val.is_empty() {
                    attrs.insert(attr_name.to_ascii_lowercase(), val);
                }
            }
            CoTaskMemFree(out_w.cast());
        }
    }
    Ok(ParsedIdentity { attrs })
}

// --- IEnumUnknown (7 slots) ---

struct EnumUnknownState {
    items: Vec<OwnedCom>,
    pos: Mutex<usize>,
}

type EnumUnknownObj = ComObj<EnumUnknownState>;

unsafe extern "win64" fn enum_unk_qi(
    this: *mut EnumUnknownObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_IEnumUnknown])
}

unsafe extern "win64" fn enum_unk_next(
    this: *mut EnumUnknownObj,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if !pcelt_fetched.is_null() && write_out_u32(pcelt_fetched, 0) != S_OK {
        return E_POINTER;
    }
    if celt > 0 {
        let Some(bytes) = (celt as usize).checked_mul(size_of::<*mut c_void>()) else {
            return E_INVALIDARG;
        };
        if rgelt.is_null() || inaccessible(rgelt as usize, bytes, true).is_some() {
            return E_POINTER;
        }
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < inner.items.len() {
        let cloned = match inner.items[*pos].add_ref_clone() {
            Ok(c) => c,
            Err(hr) => return hr,
        };
        rgelt.add(fetched as usize).write_unaligned(cloned.into_raw());
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(fetched);
    }
    if fetched == celt {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_unk_skip(this: *mut EnumUnknownObj, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = inner.items.len().saturating_sub(*pos);
    if (celt as usize) <= rem {
        *pos += celt as usize;
        S_OK
    } else {
        *pos = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_unk_reset(this: *mut EnumUnknownObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_unk_clone(
    this: *mut EnumUnknownObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut cloned_items = Vec::with_capacity(inner.items.len());
    for item in &inner.items {
        match item.add_ref_clone() {
            Ok(c) => cloned_items.push(c),
            Err(hr) => return hr,
        }
    }
    let obj = ComObj::new(
        enum_unk_vtable(),
        EnumUnknownState {
            items: cloned_items,
            pos: Mutex::new(cur),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

fn enum_unk_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_unk_qi as *const () as usize,
            com_add_ref::<EnumUnknownState> as *const () as usize,
            com_release::<EnumUnknownState> as *const () as usize,
            enum_unk_next as *const () as usize,
            enum_unk_skip as *const () as usize,
            enum_unk_reset as *const () as usize,
            enum_unk_clone as *const () as usize,
        ]
    })
}

// --- IFileEntry (18 slots) + ISectionEntry (5 slots) multi-interface COM object ---

#[repr(C)]
struct FileEntryComObj {
    file_vtbl: *const usize,
    entry_vtbl: *const usize,
    refs: AtomicU32,
    data: ParsedFileEntry,
}

unsafe fn file_entry_from_file(p: *mut c_void) -> Option<*mut FileEntryComObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(FileEntryComObj, file_vtbl)).cast())
    }
}

unsafe fn file_entry_from_entry(p: *mut c_void) -> Option<*mut FileEntryComObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(FileEntryComObj, entry_vtbl)).cast())
    }
}

unsafe fn file_entry_qi_impl(
    obj: *mut FileEntryComObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iface = if iid == IID_IUnknown || iid == IID_IFileEntry {
        &raw mut (*obj).file_vtbl as *mut c_void
    } else if iid == IID_ISectionEntry {
        &raw mut (*obj).entry_vtbl as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn file_entry_addref_impl(obj: *mut FileEntryComObj) -> u32 {
    if obj.is_null() {
        0
    } else {
        (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}

unsafe fn file_entry_release_impl(obj: *mut FileEntryComObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn fe_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    file_entry_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn fe_addref(this: *mut c_void) -> u32 {
    file_entry_from_file(this).map_or(0, |o| file_entry_addref_impl(o))
}

unsafe extern "win64" fn fe_release(this: *mut c_void) -> u32 {
    file_entry_from_file(this).map_or(0, |o| file_entry_release_impl(o))
}

unsafe extern "win64" fn fe_all_data(_this: *mut c_void, _out: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn fe_get_name(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, Some(&(*obj).data.name))
}

unsafe extern "win64" fn fe_get_hash_alg(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).data.hash_alg)
}

unsafe extern "win64" fn fe_get_load_from(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.load_from.as_deref())
}

unsafe extern "win64" fn fe_get_source_path(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.source_path.as_deref())
}

unsafe extern "win64" fn fe_get_import_path(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.import_path.as_deref())
}

unsafe extern "win64" fn fe_get_source_name(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.source_name.as_deref())
}

unsafe extern "win64" fn fe_get_location(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.location.as_deref())
}

unsafe extern "win64" fn fe_get_hash_value(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_out_ptr(out, null_mut())
}

unsafe extern "win64" fn fe_get_hash_value_size(_this: *mut c_void, out: *mut u32) -> HRESULT {
    write_out_u32(out, 0)
}

unsafe extern "win64" fn fe_get_size(this: *mut c_void, out: *mut u64) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_out_u64(out, (*obj).data.size)
}

unsafe extern "win64" fn fe_get_group(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).data.group.as_deref())
}

unsafe extern "win64" fn fe_get_flags(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).data.flags)
}

unsafe extern "win64" fn fe_get_writable_type(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = file_entry_from_file(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).data.writable_type)
}

unsafe extern "win64" fn fe_get_mui_section(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_out_ptr(out, null_mut())
}

unsafe extern "win64" fn fe_se_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = file_entry_from_entry(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    file_entry_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn fe_se_addref(this: *mut c_void) -> u32 {
    file_entry_from_entry(this).map_or(0, |o| file_entry_addref_impl(o))
}

unsafe extern "win64" fn fe_se_release(this: *mut c_void) -> u32 {
    file_entry_from_entry(this).map_or(0, |o| file_entry_release_impl(o))
}

unsafe extern "win64" fn fe_se_get_field(_this: *mut c_void, _field_id: u32, out: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(out, null_mut()) != S_OK {
        return E_POINTER;
    }
    E_NOT_FOUND
}

unsafe extern "win64" fn fe_se_get_field_name(
    this: *mut c_void,
    field_id: u32,
    out: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = file_entry_from_entry(this) else {
        return E_INVALIDARG;
    };
    let val = match field_id {
        0 => Some((*obj).data.name.as_str()),
        1 => (*obj).data.load_from.as_deref(),
        2 => (*obj).data.source_path.as_deref(),
        _ => return E_NOT_FOUND,
    };
    write_cotask_wide_out(out, val)
}

fn file_entry_vtable() -> *const usize {
    static VT: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            fe_qi as *const () as usize,
            fe_addref as *const () as usize,
            fe_release as *const () as usize,
            fe_all_data as *const () as usize,
            fe_get_name as *const () as usize,
            fe_get_hash_alg as *const () as usize,
            fe_get_load_from as *const () as usize,
            fe_get_source_path as *const () as usize,
            fe_get_import_path as *const () as usize,
            fe_get_source_name as *const () as usize,
            fe_get_location as *const () as usize,
            fe_get_hash_value as *const () as usize,
            fe_get_hash_value_size as *const () as usize,
            fe_get_size as *const () as usize,
            fe_get_group as *const () as usize,
            fe_get_flags as *const () as usize,
            fe_get_writable_type as *const () as usize,
            fe_get_mui_section as *const () as usize,
        ]
    })
}

fn file_entry_se_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            fe_se_qi as *const () as usize,
            fe_se_addref as *const () as usize,
            fe_se_release as *const () as usize,
            fe_se_get_field as *const () as usize,
            fe_se_get_field_name as *const () as usize,
        ]
    })
}

fn alloc_file_entry(data: ParsedFileEntry) -> OwnedCom {
    let raw = Box::into_raw(Box::new(FileEntryComObj {
        file_vtbl: file_entry_vtable(),
        entry_vtbl: file_entry_se_vtable(),
        refs: AtomicU32::new(1),
        data,
    }));
    OwnedCom(raw.cast())
}

// --- Generic ISectionEntry (5 slots) for assembly refs, entry points, strings, etc. ---

struct GenericEntryState {
    fields: Vec<(String, String)>,
    identity: Option<ParsedIdentity>,
}

type GenericEntryObj = ComObj<GenericEntryState>;

unsafe extern "win64" fn ge_qi(
    this: *mut GenericEntryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_ISectionEntry])
}

unsafe extern "win64" fn ge_get_field(
    this: *mut GenericEntryObj,
    field_id: u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if field_id == 0 {
        if let Some(id) = inner.identity.as_ref() {
            return match build_isolation_identity(id, false) {
                Ok(obj) => {
                    ppv.write_unaligned(obj.into_raw());
                    S_OK
                }
                Err(hr) => hr,
            };
        }
    }
    E_NOT_FOUND
}

unsafe extern "win64" fn ge_get_field_name(
    this: *mut GenericEntryObj,
    field_id: u32,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_name, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let Some((_, val)) = inner.fields.get(field_id as usize) else {
        return E_NOT_FOUND;
    };
    write_cotask_wide_out(ppsz_name, Some(val))
}

fn generic_entry_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ge_qi as *const () as usize,
            com_add_ref::<GenericEntryState> as *const () as usize,
            com_release::<GenericEntryState> as *const () as usize,
            ge_get_field as *const () as usize,
            ge_get_field_name as *const () as usize,
        ]
    })
}

fn alloc_generic_entry(fields: Vec<(String, String)>, identity: Option<ParsedIdentity>) -> OwnedCom {
    let raw = ComObj::new(generic_entry_vtable(), GenericEntryState { fields, identity });
    OwnedCom(raw.cast())
}

// --- IMetadataSectionEntry (26 slots) + ISectionEntry (5 slots) ---

#[repr(C)]
struct MetadataSectionEntryObj {
    meta_vtbl: *const usize,
    entry_vtbl: *const usize,
    refs: AtomicU32,
    local_path: Option<String>,
    content_type: Option<String>,
    runtime_version: Option<String>,
    default_perm_set_id: Option<String>,
    exec_level: Option<String>,
    ui_access: bool,
    manifest_flags: u32,
}

unsafe fn meta_from_meta(p: *mut c_void) -> Option<*mut MetadataSectionEntryObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(MetadataSectionEntryObj, meta_vtbl)).cast())
    }
}

unsafe fn meta_from_entry(p: *mut c_void) -> Option<*mut MetadataSectionEntryObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(MetadataSectionEntryObj, entry_vtbl)).cast())
    }
}

unsafe fn meta_qi_impl(
    obj: *mut MetadataSectionEntryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iface = if iid == IID_IUnknown || iid == IID_IMetadataSectionEntry {
        &raw mut (*obj).meta_vtbl as *mut c_void
    } else if iid == IID_ISectionEntry {
        &raw mut (*obj).entry_vtbl as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn meta_addref_impl(obj: *mut MetadataSectionEntryObj) -> u32 {
    if obj.is_null() {
        0
    } else {
        (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}

unsafe fn meta_release_impl(obj: *mut MetadataSectionEntryObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mse_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    meta_qi_impl(obj, riid, ppv)
}
unsafe extern "win64" fn mse_addref(this: *mut c_void) -> u32 {
    meta_from_meta(this).map_or(0, |o| meta_addref_impl(o))
}
unsafe extern "win64" fn mse_release(this: *mut c_void) -> u32 {
    meta_from_meta(this).map_or(0, |o| meta_release_impl(o))
}
unsafe extern "win64" fn mse_all_data(_this: *mut c_void, _out: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn mse_schema_version(_this: *mut c_void, out: *mut u32) -> HRESULT {
    write_out_u32(out, 1)
}
unsafe extern "win64" fn mse_manifest_flags(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).manifest_flags)
}
unsafe extern "win64" fn mse_zero_u32(_this: *mut c_void, out: *mut u32) -> HRESULT {
    write_out_u32(out, 0)
}
unsafe extern "win64" fn mse_null_ptr(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_out_ptr(out, null_mut())
}
unsafe extern "win64" fn mse_local_path(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).local_path.as_deref())
}
unsafe extern "win64" fn mse_content_type(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).content_type.as_deref())
}
unsafe extern "win64" fn mse_runtime_version(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).runtime_version.as_deref())
}
unsafe extern "win64" fn mse_default_perm_set(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).default_perm_set_id.as_deref())
}
unsafe extern "win64" fn mse_exec_level(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, (*obj).exec_level.as_deref())
}
unsafe extern "win64" fn mse_ui_access(this: *mut c_void, out: *mut BOOL) -> HRESULT {
    let Some(obj) = meta_from_meta(this) else {
        return E_INVALIDARG;
    };
    write_out_bool(out, (*obj).ui_access)
}
unsafe extern "win64" fn mse_null_lpwstr(_this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    write_out_lpwstr(out, null_mut())
}

unsafe extern "win64" fn mse_se_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = meta_from_entry(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    meta_qi_impl(obj, riid, ppv)
}
unsafe extern "win64" fn mse_se_addref(this: *mut c_void) -> u32 {
    meta_from_entry(this).map_or(0, |o| meta_addref_impl(o))
}
unsafe extern "win64" fn mse_se_release(this: *mut c_void) -> u32 {
    meta_from_entry(this).map_or(0, |o| meta_release_impl(o))
}
unsafe extern "win64" fn mse_se_get_field(_this: *mut c_void, _id: u32, out: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(out, null_mut()) != S_OK {
        return E_POINTER;
    }
    E_NOT_FOUND
}
unsafe extern "win64" fn mse_se_get_field_name(this: *mut c_void, id: u32, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = meta_from_entry(this) else {
        return E_INVALIDARG;
    };
    let val = match id {
        0 => (*obj).local_path.as_deref(),
        1 => (*obj).exec_level.as_deref(),
        2 => (*obj).default_perm_set_id.as_deref(),
        _ => return E_NOT_FOUND,
    };
    write_cotask_wide_out(out, val)
}

fn metadata_section_entry_vtable() -> *const usize {
    static VT: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            mse_qi as *const () as usize,
            mse_addref as *const () as usize,
            mse_release as *const () as usize,
            mse_all_data as *const () as usize,
            mse_schema_version as *const () as usize,
            mse_manifest_flags as *const () as usize,
            mse_zero_u32 as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_local_path as *const () as usize,
            mse_zero_u32 as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_zero_u32 as *const () as usize,
            mse_content_type as *const () as usize,
            mse_runtime_version as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_zero_u32 as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_default_perm_set as *const () as usize,
            mse_exec_level as *const () as usize,
            mse_ui_access as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_null_ptr as *const () as usize,
            mse_null_lpwstr as *const () as usize,
            mse_null_ptr as *const () as usize,
        ]
    })
}

fn metadata_section_se_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            mse_se_qi as *const () as usize,
            mse_se_addref as *const () as usize,
            mse_se_release as *const () as usize,
            mse_se_get_field as *const () as usize,
            mse_se_get_field_name as *const () as usize,
        ]
    })
}

// --- ISection (7 slots) + ISectionWithStringKey (5 slots) + ISectionWithReferenceIdentityKey (4 slots) ---

enum SectionEntryItem {
    StringKeyed { key: String, obj: OwnedCom },
    RefIdKeyed { id: ParsedIdentity, obj: OwnedCom },
}

impl SectionEntryItem {
    fn obj(&self) -> &OwnedCom {
        match self {
            Self::StringKeyed { obj, .. } | Self::RefIdKeyed { obj, .. } => obj,
        }
    }
}

#[repr(C)]
struct SectionComObj {
    section_vtbl: *const usize,
    str_key_vtbl: *const usize,
    ref_key_vtbl: *const usize,
    refs: AtomicU32,
    section_id: u32,
    section_name: &'static str,
    supports_str_key: bool,
    supports_ref_key: bool,
    items: Vec<SectionEntryItem>,
}

unsafe fn sec_from_sec(p: *mut c_void) -> Option<*mut SectionComObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(SectionComObj, section_vtbl)).cast())
    }
}

unsafe fn sec_from_str(p: *mut c_void) -> Option<*mut SectionComObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(SectionComObj, str_key_vtbl)).cast())
    }
}

unsafe fn sec_from_ref(p: *mut c_void) -> Option<*mut SectionComObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(SectionComObj, ref_key_vtbl)).cast())
    }
}

unsafe fn sec_qi_impl(
    obj: *mut SectionComObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iface = if iid == IID_IUnknown || iid == IID_ISection {
        &raw mut (*obj).section_vtbl as *mut c_void
    } else if iid == IID_ISectionWithStringKey && (*obj).supports_str_key {
        &raw mut (*obj).str_key_vtbl as *mut c_void
    } else if iid == IID_ISectionWithReferenceIdentityKey && (*obj).supports_ref_key {
        &raw mut (*obj).ref_key_vtbl as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn sec_addref_impl(obj: *mut SectionComObj) -> u32 {
    if obj.is_null() {
        0
    } else {
        (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}

unsafe fn sec_release_impl(obj: *mut SectionComObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sec_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sec_from_sec(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    sec_qi_impl(obj, riid, ppv)
}
unsafe extern "win64" fn sec_addref(this: *mut c_void) -> u32 {
    sec_from_sec(this).map_or(0, |o| sec_addref_impl(o))
}
unsafe extern "win64" fn sec_release(this: *mut c_void) -> u32 {
    sec_from_sec(this).map_or(0, |o| sec_release_impl(o))
}
unsafe extern "win64" fn sec_new_enum(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    let Some(obj) = sec_from_sec(this) else {
        return E_INVALIDARG;
    };
    let mut cloned = Vec::with_capacity((*obj).items.len());
    for item in &(*obj).items {
        match item.obj().add_ref_clone() {
            Ok(c) => cloned.push(c),
            Err(hr) => return hr,
        }
    }
    let en = ComObj::new(
        enum_unk_vtable(),
        EnumUnknownState {
            items: cloned,
            pos: Mutex::new(0),
        },
    );
    pp_enum.write_unaligned(en.cast());
    S_OK
}
unsafe extern "win64" fn sec_count(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = sec_from_sec(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).items.len() as u32)
}
unsafe extern "win64" fn sec_id(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = sec_from_sec(this) else {
        return E_INVALIDARG;
    };
    write_out_u32(out, (*obj).section_id)
}
unsafe extern "win64" fn sec_name(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = sec_from_sec(this) else {
        return E_INVALIDARG;
    };
    write_cotask_wide_out(out, Some((*obj).section_name))
}

unsafe extern "win64" fn sec_str_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sec_from_str(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    sec_qi_impl(obj, riid, ppv)
}
unsafe extern "win64" fn sec_str_addref(this: *mut c_void) -> u32 {
    sec_from_str(this).map_or(0, |o| sec_addref_impl(o))
}
unsafe extern "win64" fn sec_str_release(this: *mut c_void) -> u32 {
    sec_from_str(this).map_or(0, |o| sec_release_impl(o))
}
unsafe extern "win64" fn sec_str_lookup(
    this: *mut c_void,
    wz_key: LPCWSTR,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_unk, null_mut()) != S_OK {
        return E_POINTER;
    }
    let Some(obj) = sec_from_str(this) else {
        return E_INVALIDARG;
    };
    let key = match read_wide_required(wz_key) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    for item in &(*obj).items {
        if let SectionEntryItem::StringKeyed { key: k, obj: entry } = item {
            if k.eq_ignore_ascii_case(&key) {
                return match entry.add_ref_clone() {
                    Ok(c) => {
                        pp_unk.write_unaligned(c.into_raw());
                        S_OK
                    }
                    Err(hr) => hr,
                };
            }
        }
    }
    E_NOT_FOUND
}
unsafe extern "win64" fn sec_str_is_ci(_this: *mut c_void, out: *mut BOOL) -> HRESULT {
    write_out_bool(out, true)
}

unsafe extern "win64" fn sec_ref_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sec_from_ref(this) else {
        let _ = write_out_ptr(ppv, null_mut());
        return E_INVALIDARG;
    };
    sec_qi_impl(obj, riid, ppv)
}
unsafe extern "win64" fn sec_ref_addref(this: *mut c_void) -> u32 {
    sec_from_ref(this).map_or(0, |o| sec_addref_impl(o))
}
unsafe extern "win64" fn sec_ref_release(this: *mut c_void) -> u32 {
    sec_from_ref(this).map_or(0, |o| sec_release_impl(o))
}
unsafe extern "win64" fn sec_ref_lookup(
    this: *mut c_void,
    p_ref_id: *mut c_void,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_unk, null_mut()) != S_OK {
        return E_POINTER;
    }
    let Some(obj) = sec_from_ref(this) else {
        return E_INVALIDARG;
    };
    let target = match read_identity_via_com(p_ref_id, &IID_IReferenceIdentity) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    for item in &(*obj).items {
        if let SectionEntryItem::RefIdKeyed { id, obj: entry } = item {
            if id.matches_reference(&target) {
                return match entry.add_ref_clone() {
                    Ok(c) => {
                        pp_unk.write_unaligned(c.into_raw());
                        S_OK
                    }
                    Err(hr) => hr,
                };
            }
        }
    }
    E_NOT_FOUND
}

fn section_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            sec_qi as *const () as usize,
            sec_addref as *const () as usize,
            sec_release as *const () as usize,
            sec_new_enum as *const () as usize,
            sec_count as *const () as usize,
            sec_id as *const () as usize,
            sec_name as *const () as usize,
        ]
    })
}

fn section_str_key_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            sec_str_qi as *const () as usize,
            sec_str_addref as *const () as usize,
            sec_str_release as *const () as usize,
            sec_str_lookup as *const () as usize,
            sec_str_is_ci as *const () as usize,
        ]
    })
}

fn section_ref_key_vtable() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            sec_ref_qi as *const () as usize,
            sec_ref_addref as *const () as usize,
            sec_ref_release as *const () as usize,
            sec_ref_lookup as *const () as usize,
        ]
    })
}

fn alloc_section(
    section_id: u32,
    section_name: &'static str,
    supports_str_key: bool,
    supports_ref_key: bool,
    items: Vec<SectionEntryItem>,
) -> *mut c_void {
    Box::into_raw(Box::new(SectionComObj {
        section_vtbl: section_vtable(),
        str_key_vtbl: section_str_key_vtable(),
        ref_key_vtbl: section_ref_key_vtable(),
        refs: AtomicU32::new(1),
        section_id,
        section_name,
        supports_str_key,
        supports_ref_key,
        items,
    }))
    .cast()
}

// --- ICMS (25 slots, 0..24 corroborated in reference Win64 mscorwks.dll) ---

struct CmsState {
    manifest: ParsedManifest,
}

type CmsObj = ComObj<CmsState>;

unsafe extern "win64" fn cms_qi(
    this: *mut CmsObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_ICMS])
}

unsafe extern "win64" fn cms_get_identity(this: *mut CmsObj, pp_id: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(pp_id, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(id) = ComObj::inner(this).manifest.identity.as_ref() else {
        return S_OK;
    };
    match build_isolation_identity(id, true) {
        Ok(obj) => {
            pp_id.write_unaligned(obj.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn cms_get_file_section(this: *mut CmsObj, ppv: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .files
        .iter()
        .map(|f| SectionEntryItem::StringKeyed {
            key: f.name.clone(),
            obj: alloc_file_entry(f.clone()),
        })
        .collect();
    ppv.write_unaligned(alloc_section(1, "FileSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_asm_ref_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .asm_refs
        .iter()
        .map(|r| {
            let mut fields = Vec::new();
            if let Some(disp) = r.identity.display_text() {
                fields.push(("Identity".to_string(), disp));
            }
            if let Some(cb) = r.codebase.as_ref() {
                fields.push(("Codebase".to_string(), cb.clone()));
            }
            fields.push(("Size".to_string(), r.size.to_string()));
            SectionEntryItem::RefIdKeyed {
                id: r.identity.clone(),
                obj: alloc_generic_entry(fields, Some(r.identity.clone())),
            }
        })
        .collect();
    ppv.write_unaligned(alloc_section(
        6,
        "AssemblyReferenceSection",
        false,
        true,
        items,
    ));
    S_OK
}

unsafe extern "win64" fn cms_get_string_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .strings
        .iter()
        .map(|(k, v)| SectionEntryItem::StringKeyed {
            key: k.clone(),
            obj: alloc_generic_entry(vec![("Value".to_string(), v.clone())], None),
        })
        .collect();
    ppv.write_unaligned(alloc_section(8, "StringSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_entry_point_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .entry_points
        .iter()
        .map(|ep| {
            let mut fields = vec![("Name".to_string(), ep.name.clone())];
            if let Some(f) = ep.command_file.as_ref() {
                fields.push(("CommandFile".to_string(), f.clone()));
            }
            if let Some(p) = ep.command_params.as_ref() {
                fields.push(("CommandParameters".to_string(), p.clone()));
            }
            SectionEntryItem::StringKeyed {
                key: ep.name.clone(),
                obj: alloc_generic_entry(fields, ep.identity.clone()),
            }
        })
        .collect();
    ppv.write_unaligned(alloc_section(9, "EntryPointSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_progid_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .prog_ids
        .iter()
        .map(|(p, c)| SectionEntryItem::StringKeyed {
            key: p.clone(),
            obj: alloc_generic_entry(vec![("ProgId".to_string(), p.clone()), ("Clsid".to_string(), c.clone())], None),
        })
        .collect();
    ppv.write_unaligned(alloc_section(4, "ProgIdRedirectionSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_com_section(this: *mut CmsObj, ppv: *mut *mut c_void) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .com_classes
        .iter()
        .map(|(c, p)| SectionEntryItem::StringKeyed {
            key: c.clone(),
            obj: alloc_generic_entry(vec![("Clsid".to_string(), c.clone()), ("ProgId".to_string(), p.clone())], None),
        })
        .collect();
    ppv.write_unaligned(alloc_section(3, "COMRedirectionSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_clr_surrogate_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .clr_surrogates
        .iter()
        .map(|(c, n)| SectionEntryItem::StringKeyed {
            key: c.clone(),
            obj: alloc_generic_entry(vec![("Clsid".to_string(), c.clone()), ("Name".to_string(), n.clone())], None),
        })
        .collect();
    ppv.write_unaligned(alloc_section(5, "CLRSurrogateSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_window_class_section(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let items: Vec<SectionEntryItem> = ComObj::inner(this)
        .manifest
        .window_classes
        .iter()
        .map(|w| SectionEntryItem::StringKeyed {
            key: w.clone(),
            obj: alloc_generic_entry(vec![("ClassName".to_string(), w.clone())], None),
        })
        .collect();
    ppv.write_unaligned(alloc_section(7, "WindowClassSection", true, false, items));
    S_OK
}

unsafe extern "win64" fn cms_get_metadata_section_entry(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let m = &ComObj::inner(this).manifest;
    let obj = Box::into_raw(Box::new(MetadataSectionEntryObj {
        meta_vtbl: metadata_section_entry_vtable(),
        entry_vtbl: metadata_section_se_vtable(),
        refs: AtomicU32::new(1),
        local_path: m.local_path.clone(),
        content_type: m
            .content_type
            .clone()
            .or_else(|| Some("application/x-ms-manifest".to_string())),
        runtime_version: m.runtime_image_version.clone(),
        default_perm_set_id: m.default_perm_set_id.clone(),
        exec_level: m.requested_exec_level.clone(),
        ui_access: m.requested_ui_access,
        manifest_flags: m.manifest_flags,
    }));
    ppv.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn cms_empty_section<const ID: u32>(
    this: *mut CmsObj,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let name = match ID {
        2 => "CategoryMembershipSection",
        10 => "PermissionSetSection",
        12 => "AssemblyRequestSection",
        13 => "RegistryKeySection",
        14 => "DirectorySection",
        15 => "FileAssociationSection",
        16 => "CompatibleFrameworksSection",
        17 => "EventSection",
        18 => "EventMapSection",
        19 => "EventTagSection",
        20 => "CounterSetSection",
        21 => "CounterSection",
        _ => "Section",
    };
    ppv.write_unaligned(alloc_section(ID, name, true, false, Vec::new()));
    S_OK
}

fn cms_vtable() -> *const usize {
    static VT: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            cms_qi as *const () as usize,
            com_add_ref::<CmsState> as *const () as usize,
            com_release::<CmsState> as *const () as usize,
            cms_get_identity as *const () as usize,
            cms_get_file_section as *const () as usize,
            cms_empty_section::<2> as *const () as usize,
            cms_get_com_section as *const () as usize,
            cms_get_progid_section as *const () as usize,
            cms_get_clr_surrogate_section as *const () as usize,
            cms_get_asm_ref_section as *const () as usize,
            cms_get_window_class_section as *const () as usize,
            cms_get_string_section as *const () as usize,
            cms_get_entry_point_section as *const () as usize,
            cms_empty_section::<10> as *const () as usize,
            cms_get_metadata_section_entry as *const () as usize,
            cms_empty_section::<12> as *const () as usize,
            cms_empty_section::<13> as *const () as usize,
            cms_empty_section::<14> as *const () as usize,
            cms_empty_section::<15> as *const () as usize,
            cms_empty_section::<16> as *const () as usize,
            cms_empty_section::<17> as *const () as usize,
            cms_empty_section::<18> as *const () as usize,
            cms_empty_section::<19> as *const () as usize,
            cms_empty_section::<20> as *const () as usize,
            cms_empty_section::<21> as *const () as usize,
        ]
    })
}

unsafe fn create_cms_from_bytes(
    bytes: &[u8],
    local_path: Option<String>,
    error_cb: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !error_cb.is_null() {
        if let Err(hr) = method(error_cb, 3) {
            return hr;
        }
    }
    let text = match decode_text_bytes(bytes) {
        Ok(t) => t,
        Err(hr) => {
            let err = XmlParseErr {
                line: 1,
                col: 1,
                cch: 1,
                hr,
            };
            let _ = invoke_parse_error_cb(error_cb, &err, local_path.as_deref());
            return hr;
        }
    };
    let manifest = match parse_manifest_xml(&text, local_path.clone()) {
        Ok(m) => m,
        Err(err) => {
            let _ = invoke_parse_error_cb(error_cb, &err, local_path.as_deref());
            return err.hr;
        }
    };
    if iid != IID_IUnknown && iid != IID_ICMS {
        return E_NOINTERFACE;
    }
    let obj = ComObj::new(cms_vtable(), CmsState { manifest });
    ppv.write_unaligned(obj.cast());
    S_OK
}

/// `STDAPI CreateCMSFromXml(const BYTE *buffer, ULONG bufferSize, IManifestParseErrorCallback *pErrorCallback, REFIID riid, LPVOID *ppv)`
pub unsafe extern "win64" fn CreateCMSFromXml(
    buffer: *const u8,
    buffer_size: u32,
    error_cb: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if buffer.is_null() || buffer_size == 0 {
        return E_INVALIDARG;
    }
    if (buffer_size as usize) > MAX_MANIFEST_BYTES {
        return E_OUTOFMEMORY;
    }
    if !guest_io_accessible(buffer as usize, buffer_size as usize, false) {
        return E_POINTER;
    }
    let mut bytes = vec![0u8; buffer_size as usize];
    if read_guest_io_bytes(buffer, &mut bytes).is_err() {
        return E_POINTER;
    }
    create_cms_from_bytes(&bytes, None, error_cb, riid, ppv)
}

/// `STDAPI CreateCMSFromXmlInternal(const BYTE *buffer, ULONG bufferSize, IManifestParseErrorCallback *pErrorCallback, REFIID riid, LPVOID *ppv)`
pub unsafe extern "win64" fn CreateCMSFromXmlInternal(
    buffer: *const u8,
    buffer_size: u32,
    error_cb: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateCMSFromXml(buffer, buffer_size, error_cb, riid, ppv)
}

/// `STDAPI ParseManifest(LPCWSTR pszManifestPath, IManifestParseErrorCallback *pErrorCallback, REFIID riid, LPVOID *ppv)`
pub unsafe extern "win64" fn ParseManifest(
    manifest_path: LPCWSTR,
    error_cb: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    let path = match read_wide_required(manifest_path) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    if read_guid_checked(riid).is_err() {
        return E_POINTER;
    }
    if !error_cb.is_null() {
        if let Err(hr) = method(error_cb, 3) {
            return hr;
        }
    }
    let bytes = match read_guest_file_bounded(&path, MAX_MANIFEST_BYTES) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    create_cms_from_bytes(&bytes, Some(path), error_cb, riid, ppv)
}

/// `STDAPI ParseManifestInternal(LPCWSTR pszManifestPath, IManifestParseErrorCallback *pErrorCallback, REFIID riid, LPVOID *ppv)`
pub unsafe extern "win64" fn ParseManifestInternal(
    manifest_path: LPCWSTR,
    error_cb: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ParseManifest(manifest_path, error_cb, riid, ppv)
}

// ---------------------------------------------------------------------------
// 2. Guest CLR Activation Contexts (CreateActContext / CreateActContextInternal)
// ---------------------------------------------------------------------------

// Win64 CreateActContextParameters offsets verified in reference mscorwks.dll:
// +0x00 Size (u32), +0x04 Flags (u32), +0x08 CustomStoreList (LPCWSTR),
// +0x10 CultureFallbackList (LPCWSTR), +0x18 ProcessorArchitectureList (LPCWSTR),
// +0x20 Source (*const CreateActContextParametersSource), +0x28 ProcArch (u16),
// +0x2c ComponentStoreType (u32).

struct ActCtxComponent {
    id_obj: OwnedCom,
    parsed: ParsedIdentity,
}

struct ActContextState {
    app_id: Option<OwnedCom>,
    app_base_path: Option<String>,
    custom_store_list: Option<String>,
    culture_list: Option<String>,
    proc_arch_list: Option<String>,
    components: Vec<ActCtxComponent>,
    running_state: Mutex<(u32, bool)>,
    prepared: Mutex<bool>,
}

type ActContextObj = ComObj<ActContextState>;

struct ActEnumDefIdState {
    items: Vec<OwnedCom>,
    pos: Mutex<usize>,
}

type ActEnumDefIdObj = ComObj<ActEnumDefIdState>;

unsafe extern "win64" fn act_enum_def_qi(
    this: *mut ActEnumDefIdObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_IEnumDefinitionIdentity])
}

unsafe extern "win64" fn act_enum_def_next(
    this: *mut ActEnumDefIdObj,
    celt: usize,
    rg_out: *mut *mut c_void,
    pcelt_written: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcelt_written.is_null() || inaccessible(pcelt_written as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    pcelt_written.write_unaligned(0);
    if celt > 0 {
        let Some(bytes) = celt.checked_mul(size_of::<*mut c_void>()) else {
            return E_INVALIDARG;
        };
        if rg_out.is_null() || inaccessible(rg_out as usize, bytes, true).is_some() {
            return E_POINTER;
        }
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut written = 0usize;
    while written < celt && *pos < inner.items.len() {
        let cloned = match inner.items[*pos].add_ref_clone() {
            Ok(c) => c,
            Err(hr) => return hr,
        };
        rg_out.add(written).write_unaligned(cloned.into_raw());
        *pos += 1;
        written += 1;
    }
    pcelt_written.write_unaligned(written);
    if written == celt {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn act_enum_def_skip(this: *mut ActEnumDefIdObj, celt: usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = inner.items.len().saturating_sub(*pos);
    if celt <= rem {
        *pos += celt;
        S_OK
    } else {
        *pos = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn act_enum_def_reset(this: *mut ActEnumDefIdObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn act_enum_def_clone(
    this: *mut ActEnumDefIdObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut cloned = Vec::with_capacity(inner.items.len());
    for item in &inner.items {
        match item.add_ref_clone() {
            Ok(c) => cloned.push(c),
            Err(hr) => return hr,
        }
    }
    let obj = ComObj::new(
        act_enum_def_vtable(),
        ActEnumDefIdState {
            items: cloned,
            pos: Mutex::new(cur),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

fn act_enum_def_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            act_enum_def_qi as *const () as usize,
            com_add_ref::<ActEnumDefIdState> as *const () as usize,
            com_release::<ActEnumDefIdState> as *const () as usize,
            act_enum_def_next as *const () as usize,
            act_enum_def_skip as *const () as usize,
            act_enum_def_reset as *const () as usize,
            act_enum_def_clone as *const () as usize,
        ]
    })
}

fn normalize_base_path(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let win_path = if lower.starts_with("file:///") {
        s[8..].replace('/', "\\")
    } else if lower.starts_with("file://") {
        s[7..].replace('/', "\\")
    } else {
        s.replace('/', "\\")
    };
    if win_path.ends_with('\\') {
        return Some(win_path);
    }
    if let Some(sep) = win_path.rfind('\\') {
        let leaf = &win_path[sep + 1..];
        if leaf.contains('.') {
            return Some(win_path[..=sep].to_string());
        }
    }
    Some(format!("{win_path}\\"))
}

unsafe extern "win64" fn act_qi(
    this: *mut ActContextObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_IActContext])
}

unsafe extern "win64" fn act_get_app_id(
    this: *mut ActContextObj,
    pp_app_id: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_app_id, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(app_id) = ComObj::inner(this).app_id.as_ref() else {
        return E_NOT_FOUND;
    };
    match app_id.add_ref_clone() {
        Ok(c) => {
            pp_app_id.write_unaligned(c.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn act_enum_categories(
    this: *mut ActContextObj,
    flags: u32,
    _category: *mut c_void,
    riid: *const Guid,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_IUnknown && iid != IID_IEnumUnknown {
        return E_NOINTERFACE;
    }
    let en = ComObj::new(
        enum_unk_vtable(),
        EnumUnknownState {
            items: Vec::new(),
            pos: Mutex::new(0),
        },
    );
    pp_enum.write_unaligned(en.cast());
    S_OK
}

unsafe extern "win64" fn act_enum_subcategories(
    this: *mut ActContextObj,
    flags: u32,
    _cat_id: *mut c_void,
    _pattern: LPCWSTR,
    riid: *const Guid,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    act_enum_categories(this, flags, null_mut(), riid, pp_enum)
}

unsafe extern "win64" fn act_enum_cat_instances(
    this: *mut ActContextObj,
    flags: u32,
    _cat_id: *mut c_void,
    _subcat: LPCWSTR,
    riid: *const Guid,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    act_enum_categories(this, flags, null_mut(), riid, pp_enum)
}

unsafe extern "win64" fn act_replace_string_macros(
    this: *mut ActContextObj,
    flags: u32,
    psz_culture: LPCWSTR,
    psz_pattern: LPCWSTR,
    ppsz_replaced: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_replaced, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let culture = match read_wide_optional(psz_culture) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let pattern = match read_wide_required(psz_pattern) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let inner = ComObj::inner(this);
    let eff_culture = culture
        .as_deref()
        .or(inner.culture_list.as_deref())
        .unwrap_or("en-US");
    let replaced = pattern
        .replace("$(runtime.windows)", r"C:\Windows")
        .replace("$(runtime.system32)", r"C:\Windows\System32")
        .replace("$(runtime.culture)", eff_culture);
    write_cotask_wide_out(ppsz_replaced, Some(&replaced))
}

unsafe extern "win64" fn act_get_comp_string_table(
    this: *mut ActContextObj,
    flags: u32,
    _comp_idx: u32,
    count: u32,
    p_src: *const LPCWSTR,
    p_dst: *mut LPWSTR,
    _fallbacks: u32,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    if count == 0 {
        return S_OK;
    }
    let Some(bytes) = (count as usize).checked_mul(size_of::<LPCWSTR>()) else {
        return E_INVALIDARG;
    };
    if p_src.is_null()
        || p_dst.is_null()
        || inaccessible(p_src as usize, bytes, false).is_some()
        || inaccessible(p_dst as usize, bytes, true).is_some()
    {
        return E_POINTER;
    }
    for i in 0..count as usize {
        let s = match read_wide_required(p_src.add(i).read_unaligned()) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        match alloc_cotask_wide(&s) {
            Ok(w) => p_dst.add(i).write_unaligned(w),
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn act_get_app_properties(
    this: *mut ActContextObj,
    flags: u32,
    c_props: usize,
    p_names: *const LPCWSTR,
    p_values: *mut LPWSTR,
    p_comp_indices: *mut usize,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    if c_props == 0 {
        return S_OK;
    }
    let Some(ptr_bytes) = c_props.checked_mul(size_of::<LPCWSTR>()) else {
        return E_INVALIDARG;
    };
    let Some(idx_bytes) = c_props.checked_mul(size_of::<usize>()) else {
        return E_INVALIDARG;
    };
    if p_names.is_null()
        || p_values.is_null()
        || inaccessible(p_names as usize, ptr_bytes, false).is_some()
        || inaccessible(p_values as usize, ptr_bytes, true).is_some()
    {
        return E_POINTER;
    }
    if !p_comp_indices.is_null() && inaccessible(p_comp_indices as usize, idx_bytes, true).is_some()
    {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    for i in 0..c_props {
        let name = match read_wide_required(p_names.add(i).read_unaligned()) {
            Ok(n) => n,
            Err(hr) => return hr,
        };
        let val = match name.to_ascii_lowercase().as_str() {
            "applicationbasepath" => inner.app_base_path.as_deref(),
            "customstorelist" => inner.custom_store_list.as_deref(),
            "culturefallbacklist" | "culture" => inner.culture_list.as_deref(),
            "processorarchitecturelist" => inner.proc_arch_list.as_deref(),
            _ => None,
        };
        if let Some(v) = val {
            match alloc_cotask_wide(v) {
                Ok(w) => p_values.add(i).write_unaligned(w),
                Err(hr) => return hr,
            }
        } else {
            p_values.add(i).write_unaligned(null_mut());
        }
        if !p_comp_indices.is_null() {
            p_comp_indices.add(i).write_unaligned(0);
        }
    }
    S_OK
}

unsafe extern "win64" fn act_application_base_path(
    this: *mut ActContextObj,
    flags: u32,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_path, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let Some(base) = ComObj::inner(this).app_base_path.as_deref() else {
        return E_NOT_FOUND;
    };
    write_cotask_wide_out(ppsz_path, Some(base))
}

unsafe extern "win64" fn act_get_component_manifest(
    this: *mut ActContextObj,
    flags: u32,
    p_comp_id: *mut c_void,
    riid: *const Guid,
    pp_manifest: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_manifest, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 || p_comp_id.is_null() {
        return E_INVALIDARG;
    }
    if read_guid_checked(riid).is_err() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let Some(base) = inner.app_base_path.as_deref() else {
        return E_NOT_FOUND;
    };
    let parsed = match read_identity_via_com(p_comp_id, &IID_IDefinitionIdentity) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(name) = parsed.get("name") else {
        return E_INVALIDARG;
    };
    let base_trim = base.trim_end_matches(['\\', '/']);
    for candidate in [
        format!(r"{base_trim}\{name}.manifest"),
        format!(r"{base_trim}\{name}.exe.manifest"),
        format!(r"{base_trim}\{name}.dll.manifest"),
    ] {
        if let Ok(bytes) = read_guest_file_bounded(&candidate, MAX_MANIFEST_BYTES) {
            return create_cms_from_bytes(&bytes, Some(candidate), null_mut(), riid, pp_manifest);
        }
    }
    E_NOT_FOUND
}

unsafe extern "win64" fn act_get_component_payload_path(
    this: *mut ActContextObj,
    flags: u32,
    p_comp_id: *mut c_void,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_path, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 || p_comp_id.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let Some(base) = inner.app_base_path.as_deref() else {
        return E_NOT_FOUND;
    };
    let parsed = match read_identity_via_com(p_comp_id, &IID_IDefinitionIdentity) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !inner.components.is_empty()
        && !inner
            .components
            .iter()
            .any(|c| c.parsed.matches_reference(&parsed))
    {
        return E_NOT_FOUND;
    }
    write_cotask_wide_out(ppsz_path, Some(base))
}

unsafe extern "win64" fn act_find_reference_in_context(
    this: *mut ActContextObj,
    flags: u32,
    p_ref_id: *mut c_void,
    pp_matched_def: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_matched_def, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 || p_ref_id.is_null() {
        return E_INVALIDARG;
    }
    let query = match read_identity_via_com(p_ref_id, &IID_IReferenceIdentity) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    for comp in &ComObj::inner(this).components {
        if comp.parsed.matches_reference(&query) {
            return match comp.id_obj.add_ref_clone() {
                Ok(c) => {
                    pp_matched_def.write_unaligned(c.into_raw());
                    S_OK
                }
                Err(hr) => hr,
            };
        }
    }
    E_NOT_FOUND
}

unsafe extern "win64" fn act_create_from_cat_instance(
    _this: *mut ActContextObj,
    _flags: u32,
    _cat_instance: *const Guid,
    pp_act_ctx: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_act_ctx, null_mut()) != S_OK {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn act_enum_components(
    this: *mut ActContextObj,
    flags: u32,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_enum, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut items = Vec::with_capacity(inner.components.len());
    for c in &inner.components {
        match c.id_obj.add_ref_clone() {
            Ok(cloned) => items.push(cloned),
            Err(hr) => return hr,
        }
    }
    let obj = ComObj::new(
        act_enum_def_vtable(),
        ActEnumDefIdState {
            items,
            pos: Mutex::new(0),
        },
    );
    pp_enum.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn act_prepare_for_execution(
    this: *mut ActContextObj,
    p_inputs: *const c_void,
    p_outputs: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !p_inputs.is_null() && inaccessible(p_inputs as usize, 8, false).is_some() {
        return E_POINTER;
    }
    if !p_outputs.is_null() && inaccessible(p_outputs as usize, 8, true).is_some() {
        return E_POINTER;
    }
    *ComObj::inner(this).prepared.lock().unwrap_or_else(|e| e.into_inner()) = true;
    S_OK
}

unsafe extern "win64" fn act_set_running_state(
    this: *mut ActContextObj,
    flags: u32,
    ul_state: u32,
    pul_disposition: *mut u32,
) -> HRESULT {
    if write_out_u32(pul_disposition, 0) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 || !(1..=3).contains(&ul_state) {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this)
        .running_state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (prev, ever_ran) = *guard;
    let disp = if prev == ul_state {
        1 // NoChange
    } else {
        match ul_state {
            2 => 2, // Starting
            3 => {
                if !ever_ran {
                    guard.1 = true;
                    5 // RunningFirstTime
                } else {
                    4 // Running
                }
            }
            _ => 1,
        }
    };
    guard.0 = ul_state;
    pul_disposition.write_unaligned(disp);
    S_OK
}

unsafe extern "win64" fn act_get_app_state_fs_location(
    this: *mut ActContextObj,
    flags: u32,
    _component: usize,
    _coord_list: *const c_void,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if write_out_lpwstr(ppsz_path, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let Some(base) = ComObj::inner(this).app_base_path.as_deref() else {
        return E_NOT_FOUND;
    };
    let state_path = format!(r"{}\State", base.trim_end_matches(['\\', '/']));
    write_cotask_wide_out(ppsz_path, Some(&state_path))
}

unsafe fn act_find_components_common(
    this: *mut ActContextObj,
    flags: u32,
    count: usize,
    p_ids: *const *mut c_void,
    p_indices: *mut usize,
    p_dispositions: *mut u32,
    expected_iid: &Guid,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    if count == 0 {
        return S_OK;
    }
    let Some(id_bytes) = count.checked_mul(size_of::<*mut c_void>()) else {
        return E_INVALIDARG;
    };
    let Some(idx_bytes) = count.checked_mul(size_of::<usize>()) else {
        return E_INVALIDARG;
    };
    let Some(disp_bytes) = count.checked_mul(size_of::<u32>()) else {
        return E_INVALIDARG;
    };
    if p_ids.is_null()
        || p_indices.is_null()
        || p_dispositions.is_null()
        || inaccessible(p_ids as usize, id_bytes, false).is_some()
        || inaccessible(p_indices as usize, idx_bytes, true).is_some()
        || inaccessible(p_dispositions as usize, disp_bytes, true).is_some()
    {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    for i in 0..count {
        let id_ptr = p_ids.add(i).read_unaligned();
        let query = match read_identity_via_com(id_ptr, expected_iid) {
            Ok(q) => q,
            Err(hr) => return hr,
        };
        if let Some((idx, _)) = inner
            .components
            .iter()
            .enumerate()
            .find(|(_, c)| c.parsed.matches_reference(&query))
        {
            p_indices.add(i).write_unaligned(idx);
            p_dispositions.add(i).write_unaligned(1);
        } else {
            p_indices.add(i).write_unaligned(0);
            p_dispositions.add(i).write_unaligned(0);
        }
    }
    S_OK
}

unsafe extern "win64" fn act_find_components_by_def(
    this: *mut ActContextObj,
    flags: u32,
    count: usize,
    p_defs: *const *mut c_void,
    p_indices: *mut usize,
    p_dispositions: *mut u32,
) -> HRESULT {
    act_find_components_common(
        this,
        flags,
        count,
        p_defs,
        p_indices,
        p_dispositions,
        &IID_IDefinitionIdentity,
    )
}

unsafe extern "win64" fn act_find_components_by_ref(
    this: *mut ActContextObj,
    flags: u32,
    count: usize,
    p_refs: *const *mut c_void,
    p_indices: *mut usize,
    p_dispositions: *mut u32,
) -> HRESULT {
    act_find_components_common(
        this,
        flags,
        count,
        p_refs,
        p_indices,
        p_dispositions,
        &IID_IReferenceIdentity,
    )
}

fn act_context_vtable() -> *const usize {
    static VT: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            act_qi as *const () as usize,
            com_add_ref::<ActContextState> as *const () as usize,
            com_release::<ActContextState> as *const () as usize,
            act_get_app_id as *const () as usize,
            act_enum_categories as *const () as usize,
            act_enum_subcategories as *const () as usize,
            act_enum_cat_instances as *const () as usize,
            act_replace_string_macros as *const () as usize,
            act_get_comp_string_table as *const () as usize,
            act_get_app_properties as *const () as usize,
            act_application_base_path as *const () as usize,
            act_get_component_manifest as *const () as usize,
            act_get_component_payload_path as *const () as usize,
            act_find_reference_in_context as *const () as usize,
            act_create_from_cat_instance as *const () as usize,
            act_enum_components as *const () as usize,
            act_prepare_for_execution as *const () as usize,
            act_set_running_state as *const () as usize,
            act_get_app_state_fs_location as *const () as usize,
            act_find_components_by_def as *const () as usize,
            act_find_components_by_ref as *const () as usize,
        ]
    })
}

unsafe fn extract_appid_components(
    app_id_raw: *mut c_void,
    expected_iid: &Guid,
) -> Result<(OwnedCom, Option<String>, Vec<ActCtxComponent>), HRESULT> {
    let app_id = com_qi_checked(app_id_raw, expected_iid)?;

    // Slot 5 = get_Codebase(out LPWSTR).
    let mut codebase: Option<String> = None;
    if let Ok(get_cb) = method(app_id.as_ptr(), 5) {
        let mut cb_w: LPWSTR = null_mut();
        let hr = crate::call_guest8(
            get_cb,
            app_id.as_ptr() as u64,
            &mut cb_w as *mut LPWSTR as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 && !cb_w.is_null() {
            if let Ok(s) = read_terminated_text(cb_w as usize, true, MAX_STR_CHARS) {
                codebase = normalize_base_path(&s);
            }
            CoTaskMemFree(cb_w.cast());
        }
    }

    // Slot 7 = EnumAppPath(out IEnumDefinitionIdentity / IEnumReferenceIdentity).
    let mut components = Vec::new();
    let comp_iid = if *expected_iid == IID_IDefinitionAppId {
        &IID_IDefinitionIdentity
    } else {
        &IID_IReferenceIdentity
    };
    if let Ok(enum_fn) = method(app_id.as_ptr(), 7) {
        let mut enum_raw: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            enum_fn,
            app_id.as_ptr() as u64,
            &mut enum_raw as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 && !enum_raw.is_null() {
            let enum_obj = OwnedCom(enum_raw);
            if let Ok(next_fn) = method(enum_obj.as_ptr(), 3) {
                for _ in 0..256 {
                    let mut item_raw: *mut c_void = null_mut();
                    let mut fetched: usize = 0;
                    let nhr = crate::call_guest8(
                        next_fn,
                        enum_obj.as_ptr() as u64,
                        1,
                        &mut item_raw as *mut *mut c_void as u64,
                        &mut fetched as *mut usize as u64,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT;
                    if nhr < 0 || fetched == 0 || item_raw.is_null() {
                        break;
                    }
                    let item = OwnedCom(item_raw);
                    if let Ok(parsed) = read_identity_via_com(item.as_ptr(), comp_iid) {
                        components.push(ActCtxComponent {
                            id_obj: item,
                            parsed,
                        });
                    }
                }
            }
        }
    }

    Ok((app_id, codebase, components))
}

/// `STDAPI CreateActContext(const CreateActContextParameters *pParams, IActContext **ppActContext)`
pub unsafe extern "win64" fn CreateActContext(
    params: *const c_void,
    pp_act_ctx: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_act_ctx, null_mut()) != S_OK {
        return E_POINTER;
    }
    if params.is_null() {
        return E_INVALIDARG;
    }
    let base = params as *const u8;
    if inaccessible(base as usize, 8, false).is_some() {
        return E_POINTER;
    }
    let cb_size = base.cast::<u32>().read_unaligned() as usize;
    let flags = base.add(4).cast::<u32>().read_unaligned();
    if cb_size < 8 || cb_size > 4096 || (flags & !ACTCTX_FLAG_ALL) != 0 {
        return E_INVALIDARG;
    }
    if inaccessible(base as usize, cb_size, false).is_some() {
        return E_POINTER;
    }

    let mut custom_store_list = None;
    if (flags & ACTCTX_FLAG_CUSTOM_STORE_LIST) != 0 {
        if cb_size < 0x10 {
            return E_INVALIDARG;
        }
        let p = base.add(0x08).cast::<LPCWSTR>().read_unaligned();
        custom_store_list = match read_wide_optional(p) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    }

    let mut culture_list = None;
    if (flags & ACTCTX_FLAG_CULTURE_LIST) != 0 {
        if cb_size < 0x18 {
            return E_INVALIDARG;
        }
        let p = base.add(0x10).cast::<LPCWSTR>().read_unaligned();
        culture_list = match read_wide_optional(p) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    }

    let mut proc_arch_list = None;
    if (flags & ACTCTX_FLAG_PROC_ARCH_LIST) != 0 {
        if cb_size < 0x20 {
            return E_INVALIDARG;
        }
        let p = base.add(0x18).cast::<LPCWSTR>().read_unaligned();
        proc_arch_list = match read_wide_optional(p) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    }

    if (flags & ACTCTX_FLAG_PROC_ARCH) != 0 && cb_size < 0x2A {
        return E_INVALIDARG;
    }
    if (flags & ACTCTX_FLAG_COMPONENT_STORE_TYPE) != 0 && cb_size < 0x30 {
        return E_INVALIDARG;
    }

    let mut app_id: Option<OwnedCom> = None;
    let mut app_base_path: Option<String> = None;
    let mut components: Vec<ActCtxComponent> = Vec::new();

    if (flags & ACTCTX_FLAG_SOURCE) != 0 {
        if cb_size < 0x28 {
            return E_INVALIDARG;
        }
        let src_ptr = base.add(0x20).cast::<*const u8>().read_unaligned();
        if src_ptr.is_null() {
            return E_INVALIDARG;
        }
        if inaccessible(src_ptr as usize, 0x0C, false).is_some() {
            return E_POINTER;
        }
        let src_size = src_ptr.cast::<u32>().read_unaligned() as usize;
        let src_flags = src_ptr.add(4).cast::<u32>().read_unaligned();
        let src_type = src_ptr.add(8).cast::<u32>().read_unaligned();
        if src_size < 0x18 || src_size > 4096 || src_flags != 0 {
            return E_INVALIDARG;
        }
        if inaccessible(src_ptr as usize, src_size, false).is_some() {
            return E_POINTER;
        }
        let expected_iid = match src_type {
            ACTCTX_SOURCE_DEFINITION => &IID_IDefinitionAppId,
            ACTCTX_SOURCE_REFERENCE => &IID_IReferenceAppId,
            _ => return E_INVALIDARG,
        };
        let data_ptr = src_ptr.add(0x10).cast::<*const u8>().read_unaligned();
        if data_ptr.is_null() {
            return E_INVALIDARG;
        }
        if inaccessible(data_ptr as usize, 0x10, false).is_some() {
            return E_POINTER;
        }
        let data_size = data_ptr.cast::<u32>().read_unaligned() as usize;
        let data_flags = data_ptr.add(4).cast::<u32>().read_unaligned();
        let raw_appid = data_ptr.add(8).cast::<*mut c_void>().read_unaligned();
        if data_size < 0x10 || data_flags != 0 || raw_appid.is_null() {
            return E_INVALIDARG;
        }
        match extract_appid_components(raw_appid, expected_iid) {
            Ok((id_obj, cb, comps)) => {
                app_id = Some(id_obj);
                app_base_path = cb;
                components = comps;
            }
            Err(hr) => return hr,
        }
    }

    if app_base_path.is_none() {
        if let Some(store) = custom_store_list.as_deref() {
            if let Some(first) = store.split(';').next() {
                app_base_path = normalize_base_path(first);
            }
        }
    }

    let obj = ComObj::new(
        act_context_vtable(),
        ActContextState {
            app_id,
            app_base_path,
            custom_store_list,
            culture_list,
            proc_arch_list,
            components,
            running_state: Mutex::new((1, false)),
            prepared: Mutex::new(false),
        },
    );
    pp_act_ctx.write_unaligned(obj.cast());
    S_OK
}

/// `STDAPI CreateActContextInternal(const CreateActContextParameters *pParams, IActContext **ppActContext)`
pub unsafe extern "win64" fn CreateActContextInternal(
    params: *const c_void,
    pp_act_ctx: *mut *mut c_void,
) -> HRESULT {
    CreateActContext(params, pp_act_ctx)
}

// ---------------------------------------------------------------------------
// 3. Fusion Application History (CreateHistoryReader / LookupHistoryAssembly)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct HistoryAssemblyRecord {
    asm_name: String,
    public_key_token: String,
    culture: String,
    ver_ref: String,
    activation_date: FILETIME,
    ver_app_cfg: String,
    ver_pub_cfg: String,
    ver_admin_cfg: String,
}

#[derive(Clone, Debug)]
struct HistorySnapshot {
    activation_date: FILETIME,
    runtime_version: String,
    assemblies: Vec<HistoryAssemblyRecord>,
}

#[derive(Clone, Debug)]
struct HistoryDocument {
    file_path: String,
    app_name: String,
    exe_path: String,
    snapshots: Vec<HistorySnapshot>,
}

fn parse_filetime_tag(tag: &str) -> Option<FILETIME> {
    let (hi_s, lo_s) = tag.trim().split_once('.')?;
    let hi_clean = hi_s.trim().strip_prefix("0x").or_else(|| hi_s.trim().strip_prefix("0X")).unwrap_or(hi_s.trim());
    let lo_clean = lo_s.trim().strip_prefix("0x").or_else(|| lo_s.trim().strip_prefix("0X")).unwrap_or(lo_s.trim());
    let hi = u32::from_str_radix(hi_clean, 16).ok()?;
    let lo = u32::from_str_radix(lo_clean, 16).ok()?;
    Some(FILETIME {
        dwLowDateTime: lo,
        dwHighDateTime: hi,
    })
}

fn parse_ini_sections(text: &str) -> BTreeMap<String, Vec<(String, String)>> {
    let mut sections: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut cur = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            cur = line[1..line.len() - 1].trim().to_ascii_lowercase();
            sections.entry(cur.clone()).or_default();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            sections
                .entry(cur.clone())
                .or_default()
                .push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    sections
}

fn ini_get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn parse_history_ini(file_path: String, text: &str) -> Result<HistoryDocument, HRESULT> {
    let sections = parse_ini_sections(text);
    let Some(header) = sections.get("header") else {
        return Err(E_INVALIDARG);
    };
    let app_name = ini_get(header, "ApplicationName")
        .or_else(|| ini_get(header, "AppName"))
        .unwrap_or("")
        .to_string();
    let exe_path = ini_get(header, "ExeModulePath")
        .or_else(|| ini_get(header, "EXEModulePath"))
        .unwrap_or("")
        .to_string();

    let mut snap_tags: Vec<String> = Vec::new();
    let declared_count = ini_get(header, "NumSnapshots")
        .or_else(|| ini_get(header, "NumActivations"))
        .and_then(|s| s.parse::<usize>().ok());
    if let Some(n) = declared_count {
        for idx in 1..=n.min(1024) {
            if let Some(tag) = ini_get(header, &format!("Snapshot_{idx}"))
                .or_else(|| ini_get(header, &format!("Activation_{idx}")))
            {
                snap_tags.push(tag.to_string());
            }
        }
    } else {
        for (k, v) in header {
            let low = k.to_ascii_lowercase();
            if low.starts_with("snapshot_") || low.starts_with("activation_") {
                snap_tags.push(v.clone());
            }
        }
    }

    let mut snapshots = Vec::new();
    for tag in snap_tags {
        let Some(ft) = parse_filetime_tag(&tag) else {
            continue;
        };
        let sec_key = tag.to_ascii_lowercase();
        let snap_pairs = sections.get(&sec_key);
        let runtime_version = snap_pairs
            .and_then(|p| ini_get(p, "URTVersion").or_else(|| ini_get(p, "RunTimeVersion")))
            .unwrap_or("")
            .to_string();

        let mut asm_keys: Vec<String> = Vec::new();
        if let Some(p) = snap_pairs {
            let asm_n = ini_get(p, "NumAssemblies")
                .or_else(|| ini_get(p, "NumAsms"))
                .and_then(|s| s.parse::<usize>().ok());
            if let Some(n) = asm_n {
                for idx in 1..=n.min(4096) {
                    if let Some(ak) = ini_get(p, &format!("Asm_{idx}")) {
                        asm_keys.push(ak.to_string());
                    }
                }
            } else {
                for (k, v) in p {
                    if k.to_ascii_lowercase().starts_with("asm_") {
                        asm_keys.push(v.clone());
                    }
                }
            }
        }

        let mut assemblies = Vec::new();
        for ak in asm_keys {
            let parts: Vec<&str> = ak.split(',').map(str::trim).collect();
            if parts.len() < 4 {
                continue;
            }
            let asm_name = parts[0].to_string();
            let public_key_token = parts[1].to_string();
            let culture = parts[2].to_string();
            let ver_ref = parts[3].to_string();
            let full_sec = format!("{sec_key}_{}", ak.to_ascii_lowercase());
            let asm_sec = sections
                .get(&full_sec)
                .or_else(|| sections.get(&ak.to_ascii_lowercase()));
            let ver_app_cfg = asm_sec
                .and_then(|p| ini_get(p, "VerAppCfg"))
                .unwrap_or(&ver_ref)
                .to_string();
            let ver_pub_cfg = asm_sec
                .and_then(|p| ini_get(p, "VerPubCfg"))
                .unwrap_or(&ver_app_cfg)
                .to_string();
            let ver_admin_cfg = asm_sec
                .and_then(|p| ini_get(p, "VerAdminCfg"))
                .unwrap_or(&ver_pub_cfg)
                .to_string();
            assemblies.push(HistoryAssemblyRecord {
                asm_name,
                public_key_token,
                culture,
                ver_ref,
                activation_date: ft,
                ver_app_cfg,
                ver_pub_cfg,
                ver_admin_cfg,
            });
        }
        snapshots.push(HistorySnapshot {
            activation_date: ft,
            runtime_version,
            assemblies,
        });
    }

    Ok(HistoryDocument {
        file_path,
        app_name,
        exe_path,
        snapshots,
    })
}

type HistoryAssemblyObj = ComObj<HistoryAssemblyRecord>;

unsafe extern "win64" fn ha_qi(
    this: *mut HistoryAssemblyObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_IHistoryAssembly])
}

unsafe extern "win64" fn ha_get_asm_name(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).asm_name, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_pkt(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).public_key_token, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_culture(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).culture, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_ver_ref(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).ver_ref, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_activation_date(
    this: *mut HistoryAssemblyObj,
    pft: *mut FILETIME,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_out_filetime(pft, ComObj::inner(this).activation_date)
}

unsafe extern "win64" fn ha_get_app_cfg_ver(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).ver_app_cfg, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_pub_cfg_ver(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).ver_pub_cfg, buf, pdw_size)
}

unsafe extern "win64" fn ha_get_admin_cfg_ver(
    this: *mut HistoryAssemblyObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).ver_admin_cfg, buf, pdw_size)
}

fn history_assembly_vtable() -> *const usize {
    static VT: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ha_qi as *const () as usize,
            com_add_ref::<HistoryAssemblyRecord> as *const () as usize,
            com_release::<HistoryAssemblyRecord> as *const () as usize,
            ha_get_asm_name as *const () as usize,
            ha_get_pkt as *const () as usize,
            ha_get_culture as *const () as usize,
            ha_get_ver_ref as *const () as usize,
            ha_get_activation_date as *const () as usize,
            ha_get_app_cfg_ver as *const () as usize,
            ha_get_pub_cfg_ver as *const () as usize,
            ha_get_admin_cfg_ver as *const () as usize,
        ]
    })
}

type HistoryReaderObj = ComObj<HistoryDocument>;

unsafe extern "win64" fn hr_qi(
    this: *mut HistoryReaderObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    checked_qi(this, riid, ppv, &[IID_IHistoryReader])
}

unsafe extern "win64" fn hr_get_file_path(
    this: *mut HistoryReaderObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).file_path, buf, pdw_size)
}

unsafe extern "win64" fn hr_get_app_name(
    this: *mut HistoryReaderObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).app_name, buf, pdw_size)
}

unsafe extern "win64" fn hr_get_exe_path(
    this: *mut HistoryReaderObj,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_counted_wide(&ComObj::inner(this).exe_path, buf, pdw_size)
}

unsafe extern "win64" fn hr_get_num_activations(
    this: *mut HistoryReaderObj,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_out_u32(out, ComObj::inner(this).snapshots.len() as u32)
}

unsafe extern "win64" fn hr_get_activation_date(
    this: *mut HistoryReaderObj,
    dw_idx: u32,
    pft: *mut FILETIME,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let doc = ComObj::inner(this);
    if dw_idx == 0 || (dw_idx as usize) > doc.snapshots.len() {
        return E_INVALIDARG;
    }
    write_out_filetime(pft, doc.snapshots[(dw_idx - 1) as usize].activation_date)
}

unsafe fn find_snapshot<'a>(
    doc: &'a HistoryDocument,
    pft: *const FILETIME,
) -> Result<&'a HistorySnapshot, HRESULT> {
    if pft.is_null() || inaccessible(pft as usize, size_of::<FILETIME>(), false).is_some() {
        return Err(E_POINTER);
    }
    let ft = pft.read_unaligned().to_u64();
    doc.snapshots
        .iter()
        .find(|s| s.activation_date.to_u64() == ft)
        .ok_or(E_NOT_FOUND)
}

unsafe extern "win64" fn hr_get_runtime_version(
    this: *mut HistoryReaderObj,
    pft: *const FILETIME,
    buf: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let snap = match find_snapshot(ComObj::inner(this), pft) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    write_counted_wide(&snap.runtime_version, buf, pdw_size)
}

unsafe extern "win64" fn hr_get_num_assemblies(
    this: *mut HistoryReaderObj,
    pft: *const FILETIME,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let snap = match find_snapshot(ComObj::inner(this), pft) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    write_out_u32(out, snap.assemblies.len() as u32)
}

unsafe extern "win64" fn hr_get_history_assembly(
    this: *mut HistoryReaderObj,
    pft: *const FILETIME,
    dw_idx: u32,
    pp_hist_asm: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_hist_asm, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let snap = match find_snapshot(ComObj::inner(this), pft) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if dw_idx == 0 || (dw_idx as usize) > snap.assemblies.len() {
        return E_INVALIDARG;
    }
    let rec = snap.assemblies[(dw_idx - 1) as usize].clone();
    let obj = ComObj::new(history_assembly_vtable(), rec);
    pp_hist_asm.write_unaligned(obj.cast());
    S_OK
}

fn history_reader_vtable() -> *const usize {
    static VT: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            hr_qi as *const () as usize,
            com_add_ref::<HistoryDocument> as *const () as usize,
            com_release::<HistoryDocument> as *const () as usize,
            hr_get_file_path as *const () as usize,
            hr_get_app_name as *const () as usize,
            hr_get_exe_path as *const () as usize,
            hr_get_num_activations as *const () as usize,
            hr_get_activation_date as *const () as usize,
            hr_get_runtime_version as *const () as usize,
            hr_get_num_assemblies as *const () as usize,
            hr_get_history_assembly as *const () as usize,
        ]
    })
}

/// `STDAPI CreateHistoryReader(LPCWSTR wzFilePath, IHistoryReader **ppHistReader)`
pub unsafe extern "win64" fn CreateHistoryReader(
    file_path: LPCWSTR,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_reader, null_mut()) != S_OK {
        return E_POINTER;
    }
    let path = match read_wide_required(file_path) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let bytes = match read_guest_file_bounded(&path, MAX_HISTORY_BYTES) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let text = match decode_text_bytes(&bytes) {
        Ok(t) => t,
        Err(_) => return E_INVALIDARG,
    };
    let doc = match parse_history_ini(path, &text) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let obj = ComObj::new(history_reader_vtable(), doc);
    pp_reader.write_unaligned(obj.cast());
    S_OK
}

/// `STDAPI LookupHistoryAssembly(LPCWSTR pwzFilePath, FILETIME *pftActivationDate, LPCWSTR pwzAsmName, LPCWSTR pwzPublicKeyToken, LPCWSTR wzCulture, LPCWSTR pwzVerRef, IHistoryAssembly **ppHistAsm)`
pub unsafe extern "win64" fn LookupHistoryAssembly(
    file_path: LPCWSTR,
    activation_date: *const FILETIME,
    asm_name: LPCWSTR,
    public_key_token: LPCWSTR,
    culture: LPCWSTR,
    ver_ref: LPCWSTR,
    pp_hist_asm: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(pp_hist_asm, null_mut()) != S_OK {
        return E_POINTER;
    }
    if activation_date.is_null()
        || inaccessible(activation_date as usize, size_of::<FILETIME>(), false).is_some()
    {
        return E_POINTER;
    }
    let ft = activation_date.read_unaligned().to_u64();
    let path = match read_wide_required(file_path) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let target_name = match read_wide_required(asm_name) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let target_pkt = match read_wide_required(public_key_token) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let target_culture = match read_wide_optional(culture) {
        Ok(opt) => normalize_culture(opt.as_deref().unwrap_or("neutral")),
        Err(hr) => return hr,
    };
    let target_ver = match read_wide_required(ver_ref) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };

    let bytes = match read_guest_file_bounded(&path, MAX_HISTORY_BYTES) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let text = match decode_text_bytes(&bytes) {
        Ok(t) => t,
        Err(_) => return E_INVALIDARG,
    };
    let doc = match parse_history_ini(path, &text) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let Some(snap) = doc
        .snapshots
        .iter()
        .find(|s| s.activation_date.to_u64() == ft)
    else {
        return E_NOT_FOUND;
    };
    let Some(rec) = snap.assemblies.iter().find(|a| {
        a.asm_name.eq_ignore_ascii_case(&target_name)
            && a.public_key_token.eq_ignore_ascii_case(&target_pkt)
            && normalize_culture(&a.culture) == target_culture
            && a.ver_ref.eq_ignore_ascii_case(&target_ver)
    }) else {
        return E_NOT_FOUND;
    };
    let obj = ComObj::new(history_assembly_vtable(), rec.clone());
    pp_hist_asm.write_unaligned(obj.cast());
    S_OK
}

// ---------------------------------------------------------------------------
// 4. Runtime Metadata Bridges & Verified 107-Slot IMDInternalImport
//    (GetMetaDataInternalInterface / FromPublic / PublicFromInternal)
// ---------------------------------------------------------------------------

const CLDB_E_FILE_CORRUPT: HRESULT = 0x8013_110Eu32 as i32;
const CLDB_E_RECORD_NOTFOUND: HRESULT = 0x8013_1130u32 as i32;
const COR_GLOBAL_PARENT_TOKEN: u32 = 0x0200_0001;

const MD_ENUM_SIMPLE: u32 = 0;
const MD_ENUM_DYNARRAY: u32 = 2;
const MD_ENUM_CUSTOM: u32 = 3;

static EMPTY_CSTR: &[u8] = b"\0";
static EMPTY_WSTR: &[u16] = &[0];

// Win64 HENUMInternal (0x38 bytes), verified in reference mscorwks.dll.
#[repr(C)]
#[derive(Clone, Copy)]
struct HEnumInternal {
    tk_kind: u32,
    ul_count: u32,
    enum_type: u32,
    ul_start: u32,
    ul_end: u32,
    ul_cur: u32,
    cursor: [u8; 32],
}

impl HEnumInternal {
    fn zeroed() -> Self {
        Self {
            tk_kind: 0,
            ul_count: 0,
            enum_type: MD_ENUM_SIMPLE,
            ul_start: 0,
            ul_end: 0,
            ul_cur: 0,
            cursor: [0; 32],
        }
    }

    fn dyn_key(&self) -> u64 {
        u64::from_le_bytes([
            self.cursor[0],
            self.cursor[1],
            self.cursor[2],
            self.cursor[3],
            self.cursor[4],
            self.cursor[5],
            self.cursor[6],
            self.cursor[7],
        ])
    }

    fn set_dyn_key(&mut self, key: u64) {
        self.cursor[..8].copy_from_slice(&key.to_le_bytes());
    }
}

// Win64 MDDefaultValue (0x18 bytes: b_type @0x00, value @0x08, cb_size @0x10).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct MdDefaultValue {
    b_type: u8,
    _pad: [u8; 7],
    val: u64,
    cb_size: u32,
    _pad2: u32,
}

// Win64 MD_CLASS_LAYOUT (8 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct MdClassLayout {
    rid_field_cur: u32,
    rid_field_end: u32,
}

// Win64 ASSOCIATE_RECORD (8 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct AssociateRecord {
    memberdef: u32,
    semantics: u32,
}

// Win64 AssemblyMetaDataInternal (0x30 bytes), verified in reference mscorwks.dll.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct AssemblyMetaDataInternal {
    major: u16,
    minor: u16,
    build: u16,
    revision: u16,
    sz_locale: LPCSTR,
    r_processor: *mut u32,
    ul_processor: u32,
    _pad1: u32,
    r_os: *mut c_void,
    ul_os: u32,
    _pad2: u32,
}

#[derive(Clone, Copy)]
struct MdModuleRow {
    name: u32,
    mvid: u32,
}

#[derive(Clone, Copy)]
struct MdTypeRefRow {
    resolution_scope: u32,
    name: u32,
    namespace: u32,
}

#[derive(Clone, Copy)]
struct MdTypeDefRow {
    flags: u32,
    name: u32,
    namespace: u32,
    extends: u32,
    field_list: u32,
    method_list: u32,
}

#[derive(Clone, Copy)]
struct MdFieldRow {
    flags: u16,
    name: u32,
    signature: u32,
}

#[derive(Clone, Copy)]
struct MdMethodDefRow {
    rva: u32,
    impl_flags: u16,
    flags: u16,
    name: u32,
    signature: u32,
    param_list: u32,
}

#[derive(Clone, Copy)]
struct MdParamRow {
    flags: u16,
    sequence: u16,
    name: u32,
}

#[derive(Clone, Copy)]
struct MdInterfaceImplRow {
    class_rid: u32,
    interface: u32,
}

#[derive(Clone, Copy)]
struct MdMemberRefRow {
    class: u32,
    name: u32,
    signature: u32,
}

#[derive(Clone, Copy)]
struct MdConstantRow {
    elem_type: u8,
    parent: u32,
    value: u32,
}

#[derive(Clone, Copy)]
struct MdCustomAttrRow {
    parent: u32,
    attr_type: u32,
    value: u32,
}

#[derive(Clone, Copy)]
struct MdFieldMarshalRow {
    parent: u32,
    native_type: u32,
}

#[derive(Clone, Copy)]
struct MdDeclSecurityRow {
    action: u16,
    parent: u32,
    permission_set: u32,
}

#[derive(Clone, Copy)]
struct MdClassLayoutRow {
    packing_size: u16,
    class_size: u32,
    parent_rid: u32,
}

#[derive(Clone, Copy)]
struct MdFieldLayoutRow {
    offset: u32,
    field_rid: u32,
}

#[derive(Clone, Copy)]
struct MdEventMapRow {
    parent_rid: u32,
    event_list: u32,
}

#[derive(Clone, Copy)]
struct MdEventRow {
    flags: u16,
    name: u32,
    event_type: u32,
}

#[derive(Clone, Copy)]
struct MdPropertyMapRow {
    parent_rid: u32,
    property_list: u32,
}

#[derive(Clone, Copy)]
struct MdPropertyRow {
    flags: u16,
    name: u32,
    sig: u32,
}

#[derive(Clone, Copy)]
struct MdMethodSemanticsRow {
    semantics: u16,
    method_rid: u32,
    association: u32,
}

#[derive(Clone, Copy)]
struct MdMethodImplRow {
    class_rid: u32,
    method_body: u32,
    method_decl: u32,
}

#[derive(Clone, Copy)]
struct MdImplMapRow {
    mapping_flags: u16,
    member_forwarded: u32,
    import_name: u32,
    import_scope_rid: u32,
}

#[derive(Clone, Copy)]
struct MdFieldRvaRow {
    rva: u32,
    field_rid: u32,
}

#[derive(Clone, Copy)]
struct MdAssemblyRow {
    hash_alg: u32,
    version: [u16; 4],
    flags: u32,
    public_key: u32,
    name: u32,
    culture: u32,
    hash_value: u32,
}

#[derive(Clone, Copy)]
struct MdFileRow {
    flags: u32,
    name: u32,
    hash_value: u32,
}

#[derive(Clone, Copy)]
struct MdExportedTypeRow {
    flags: u32,
    type_def_id: u32,
    name: u32,
    namespace: u32,
    implementation: u32,
}

#[derive(Clone, Copy)]
struct MdManifestResourceRow {
    offset: u32,
    flags: u32,
    name: u32,
    implementation: u32,
}

#[derive(Clone, Copy)]
struct MdNestedClassRow {
    nested_rid: u32,
    enclosing_rid: u32,
}

#[derive(Clone, Copy)]
struct MdGenericParamRow {
    number: u16,
    flags: u16,
    owner: u32,
    name: u32,
}

#[derive(Clone, Copy)]
struct MdMethodSpecRow {
    method: u32,
    instantiation: u32,
}

#[derive(Clone, Copy)]
struct MdGenericParamConstraintRow {
    owner_rid: u32,
    constraint: u32,
}

struct InternalMdData {
    version_string_z: Vec<u8>,
    stream_version: u32,
    tables_raw: Vec<u8>,
    table_spans: [(usize, usize); 45],
    table_counts: [u32; 45],
    strings_heap: Vec<u8>,
    strings_raw_len: usize,
    us_heap: Vec<u8>,
    guid_heap: Vec<u8>,
    blob_heap: Vec<u8>,
    modules: Vec<MdModuleRow>,
    type_refs: Vec<MdTypeRefRow>,
    type_defs: Vec<MdTypeDefRow>,
    fields: Vec<MdFieldRow>,
    method_defs: Vec<MdMethodDefRow>,
    params: Vec<MdParamRow>,
    interface_impls: Vec<MdInterfaceImplRow>,
    member_refs: Vec<MdMemberRefRow>,
    constants: Vec<MdConstantRow>,
    custom_attrs: Vec<MdCustomAttrRow>,
    field_marshals: Vec<MdFieldMarshalRow>,
    decl_securities: Vec<MdDeclSecurityRow>,
    class_layouts: Vec<MdClassLayoutRow>,
    field_layouts: Vec<MdFieldLayoutRow>,
    stand_alone_sigs: Vec<u32>,
    event_maps: Vec<MdEventMapRow>,
    events: Vec<MdEventRow>,
    property_maps: Vec<MdPropertyMapRow>,
    properties: Vec<MdPropertyRow>,
    method_semantics: Vec<MdMethodSemanticsRow>,
    method_impls: Vec<MdMethodImplRow>,
    module_refs: Vec<u32>,
    type_specs: Vec<u32>,
    impl_maps: Vec<MdImplMapRow>,
    field_rvas: Vec<MdFieldRvaRow>,
    assemblies: Vec<MdAssemblyRow>,
    assembly_refs: Vec<MdAssemblyRow>,
    files: Vec<MdFileRow>,
    exported_types: Vec<MdExportedTypeRow>,
    manifest_resources: Vec<MdManifestResourceRow>,
    nested_classes: Vec<MdNestedClassRow>,
    generic_params: Vec<MdGenericParamRow>,
    method_specs: Vec<MdMethodSpecRow>,
    generic_param_constraints: Vec<MdGenericParamConstraintRow>,
}

const MD_CODED_TYPE_DEF_OR_REF: &[u8] = &[md_table::TYPE_DEF, md_table::TYPE_REF, md_table::TYPE_SPEC];
const MD_CODED_HAS_CONSTANT: &[u8] = &[md_table::FIELD, md_table::PARAM, md_table::PROPERTY];
const MD_CODED_HAS_CUSTOM_ATTR: &[u8] = &[
    md_table::METHOD_DEF,
    md_table::FIELD,
    md_table::TYPE_REF,
    md_table::TYPE_DEF,
    md_table::PARAM,
    md_table::INTERFACE_IMPL,
    md_table::MEMBER_REF,
    md_table::MODULE,
    md_table::DECL_SECURITY,
    md_table::PROPERTY,
    md_table::EVENT,
    md_table::STAND_ALONE_SIG,
    md_table::MODULE_REF,
    md_table::TYPE_SPEC,
    md_table::ASSEMBLY,
    md_table::ASSEMBLY_REF,
    md_table::FILE,
    md_table::EXPORTED_TYPE,
    md_table::MANIFEST_RESOURCE,
    md_table::GENERIC_PARAM,
    md_table::GENERIC_PARAM_CONSTRAINT,
    md_table::METHOD_SPEC,
];
const MD_CODED_HAS_FIELD_MARSHAL: &[u8] = &[md_table::FIELD, md_table::PARAM];
const MD_CODED_HAS_DECL_SECURITY: &[u8] =
    &[md_table::TYPE_DEF, md_table::METHOD_DEF, md_table::ASSEMBLY];
const MD_CODED_MEMBER_REF_PARENT: &[u8] = &[
    md_table::TYPE_DEF,
    md_table::TYPE_REF,
    md_table::MODULE_REF,
    md_table::METHOD_DEF,
    md_table::TYPE_SPEC,
];
const MD_CODED_HAS_SEMANTICS: &[u8] = &[md_table::EVENT, md_table::PROPERTY];
const MD_CODED_METHOD_DEF_OR_REF: &[u8] = &[md_table::METHOD_DEF, md_table::MEMBER_REF];
const MD_CODED_MEMBER_FORWARDED: &[u8] = &[md_table::FIELD, md_table::METHOD_DEF];
const MD_CODED_IMPLEMENTATION: &[u8] =
    &[md_table::FILE, md_table::ASSEMBLY_REF, md_table::EXPORTED_TYPE];
const MD_CODED_CUSTOM_ATTR_TYPE: &[u8] =
    &[0xFF, 0xFF, md_table::METHOD_DEF, md_table::MEMBER_REF, 0xFF];
const MD_CODED_RESOLUTION_SCOPE: &[u8] = &[
    md_table::MODULE,
    md_table::MODULE_REF,
    md_table::ASSEMBLY_REF,
    md_table::TYPE_REF,
];
const MD_CODED_TYPE_OR_METHOD_DEF: &[u8] = &[md_table::TYPE_DEF, md_table::METHOD_DEF];

fn md_rd_u8(b: &[u8], o: usize) -> Result<u8, HRESULT> {
    b.get(o).copied().ok_or(CLDB_E_FILE_CORRUPT)
}

fn md_rd_u16(b: &[u8], o: usize) -> Result<u16, HRESULT> {
    let s = b.get(o..o + 2).ok_or(CLDB_E_FILE_CORRUPT)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn md_rd_u32(b: &[u8], o: usize) -> Result<u32, HRESULT> {
    let s = b.get(o..o + 4).ok_or(CLDB_E_FILE_CORRUPT)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn md_rd_u64(b: &[u8], o: usize) -> Result<u64, HRESULT> {
    let s = b.get(o..o + 8).ok_or(CLDB_E_FILE_CORRUPT)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn md_rd_idx(b: &[u8], cur: &mut usize, wide: bool) -> Result<u32, HRESULT> {
    if wide {
        let v = md_rd_u32(b, *cur)?;
        *cur += 4;
        Ok(v)
    } else {
        let v = md_rd_u16(b, *cur)? as u32;
        *cur += 2;
        Ok(v)
    }
}

fn md_decode_coded(raw: u32, tag_bits: u32, tables: &[u8]) -> u32 {
    if raw == 0 {
        return 0;
    }
    let tag = (raw & ((1u32 << tag_bits) - 1)) as usize;
    let rid = raw >> tag_bits;
    if rid == 0 {
        return 0;
    }
    match tables.get(tag).copied() {
        Some(t) if t != 0xFF => ((t as u32) << 24) | rid,
        _ => 0,
    }
}

struct MdTableSizes {
    counts: [u32; 45],
    str_wide: bool,
    guid_wide: bool,
    blob_wide: bool,
}

impl MdTableSizes {
    fn guid_sz(&self) -> usize {
        if self.guid_wide { 4 } else { 2 }
    }
    fn tbl_wide(&self, t: u8) -> bool {
        self.counts.get(t as usize).copied().unwrap_or(0) >= 65536
    }
    fn tbl_sz(&self, t: u8) -> usize {
        if self.tbl_wide(t) { 4 } else { 2 }
    }
    fn coded_wide(&self, tag_bits: u32, tables: &[u8]) -> bool {
        let limit = 1u32 << (16 - tag_bits);
        tables
            .iter()
            .any(|&t| t != 0xFF && self.counts.get(t as usize).copied().unwrap_or(0) >= limit)
    }
}

impl InternalMdData {
    fn empty() -> Self {
        Self {
            version_string_z: vec![0],
            stream_version: 0x0002_0000,
            tables_raw: Vec::new(),
            table_spans: [(0, 0); 45],
            table_counts: [0; 45],
            strings_heap: vec![0],
            strings_raw_len: 1,
            us_heap: vec![0],
            guid_heap: Vec::new(),
            blob_heap: vec![0],
            modules: Vec::new(),
            type_refs: Vec::new(),
            type_defs: Vec::new(),
            fields: Vec::new(),
            method_defs: Vec::new(),
            params: Vec::new(),
            interface_impls: Vec::new(),
            member_refs: Vec::new(),
            constants: Vec::new(),
            custom_attrs: Vec::new(),
            field_marshals: Vec::new(),
            decl_securities: Vec::new(),
            class_layouts: Vec::new(),
            field_layouts: Vec::new(),
            stand_alone_sigs: Vec::new(),
            event_maps: Vec::new(),
            events: Vec::new(),
            property_maps: Vec::new(),
            properties: Vec::new(),
            method_semantics: Vec::new(),
            method_impls: Vec::new(),
            module_refs: Vec::new(),
            type_specs: Vec::new(),
            impl_maps: Vec::new(),
            field_rvas: Vec::new(),
            assemblies: Vec::new(),
            assembly_refs: Vec::new(),
            files: Vec::new(),
            exported_types: Vec::new(),
            manifest_resources: Vec::new(),
            nested_classes: Vec::new(),
            generic_params: Vec::new(),
            method_specs: Vec::new(),
            generic_param_constraints: Vec::new(),
        }
    }

    fn from_scope(import: *mut c_void) -> Result<Self, HRESULT> {
        use crate::misc::clr::metadata::{parse_metadata_streams, MetadataStreams};
        let root = import_root(import).ok_or(E_NOINTERFACE)?;
        let MetadataStreams {
            version_string, tables_stream: tables_raw, mut strings_heap,
            mut us_heap, guid_heap, mut blob_heap,
        } = parse_metadata_streams(&root).map_err(|_| CLDB_E_FILE_CORRUPT)?;
        let mut version_string_z = version_string.into_bytes();
        version_string_z.push(0);
        let strings_raw_len = strings_heap.len();
        if strings_heap.is_empty() || *strings_heap.last().unwrap_or(&1) != 0 {
            strings_heap.push(0);
        }
        if us_heap.is_empty() {
            us_heap.push(0);
        }
        if blob_heap.is_empty() {
            blob_heap.push(0);
        }

        let mut data = Self::empty();
        data.version_string_z = version_string_z;
        data.strings_heap = strings_heap;
        data.strings_raw_len = strings_raw_len;
        data.us_heap = us_heap;
        data.guid_heap = guid_heap;
        data.blob_heap = blob_heap;

        if !tables_raw.is_empty() {
            data.parse_tables_stream(&tables_raw)?;
        }
        data.tables_raw = tables_raw;
        if data.table_counts.iter().all(|&n| n == 0) || data.assemblies.len() > 1 {
            return Err(CLDB_E_FILE_CORRUPT);
        }
        Ok(data)
    }

    fn parse_tables_stream(&mut self, t: &[u8]) -> Result<(), HRESULT> {
        if t.len() < 24 {
            return Err(CLDB_E_FILE_CORRUPT);
        }
        let major = md_rd_u8(t, 4)? as u32;
        let minor = md_rd_u8(t, 5)? as u32;
        self.stream_version = (major << 16) | minor;
        let heap_sizes = md_rd_u8(t, 6)?;
        let valid = md_rd_u64(t, 8)?;
        let mut cur = 24usize;
        let mut counts = [0u32; 45];
        for i in 0..64usize {
            if (valid & (1u64 << i)) != 0 {
                let c = md_rd_u32(t, cur)?;
                cur += 4;
                if c > 0x00FF_FFFF {
                    return Err(CLDB_E_FILE_CORRUPT);
                }
                if i < 45 {
                    counts[i] = c;
                } else if c != 0 {
                    return Err(CLDB_E_FILE_CORRUPT);
                }
            }
        }
        if (heap_sizes & 0x40) != 0 {
            cur += 4;
        }
        if cur > t.len() {
            return Err(CLDB_E_FILE_CORRUPT);
        }
        self.table_counts = counts;
        let sz = MdTableSizes {
            counts,
            str_wide: (heap_sizes & 0x01) != 0,
            guid_wide: (heap_sizes & 0x02) != 0,
            blob_wide: (heap_sizes & 0x04) != 0,
        };

        for tid in 0u8..45u8 {
            let n = counts[tid as usize] as usize;
            let start_off = cur;
            if n == 0 {
                self.table_spans[tid as usize] = (start_off, 0);
                continue;
            }
            match tid {
                md_table::MODULE => {
                    for _ in 0..n {
                        cur += 2;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let mvid = md_rd_idx(t, &mut cur, sz.guid_wide)?;
                        cur += sz.guid_sz() * 2;
                        self.modules.push(MdModuleRow { name, mvid });
                    }
                }
                md_table::TYPE_REF => {
                    let rs_w = sz.coded_wide(2, MD_CODED_RESOLUTION_SCOPE);
                    for _ in 0..n {
                        let resolution_scope = md_decode_coded(
                            md_rd_idx(t, &mut cur, rs_w)?,
                            2,
                            MD_CODED_RESOLUTION_SCOPE,
                        );
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let namespace = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        self.type_refs.push(MdTypeRefRow {
                            resolution_scope,
                            name,
                            namespace,
                        });
                    }
                }
                md_table::TYPE_DEF => {
                    let ext_w = sz.coded_wide(2, MD_CODED_TYPE_DEF_OR_REF);
                    let f_w = sz.tbl_wide(md_table::FIELD);
                    let m_w = sz.tbl_wide(md_table::METHOD_DEF);
                    for _ in 0..n {
                        let flags = md_rd_u32(t, cur)?;
                        cur += 4;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let namespace = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let extends = md_decode_coded(
                            md_rd_idx(t, &mut cur, ext_w)?,
                            2,
                            MD_CODED_TYPE_DEF_OR_REF,
                        );
                        let field_list = md_rd_idx(t, &mut cur, f_w)?;
                        let method_list = md_rd_idx(t, &mut cur, m_w)?;
                        self.type_defs.push(MdTypeDefRow {
                            flags,
                            name,
                            namespace,
                            extends,
                            field_list,
                            method_list,
                        });
                    }
                }
                md_table::FIELD_PTR => cur += n * sz.tbl_sz(md_table::FIELD),
                md_table::FIELD => {
                    for _ in 0..n {
                        let flags = md_rd_u16(t, cur)?;
                        cur += 2;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let signature = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.fields.push(MdFieldRow {
                            flags,
                            name,
                            signature,
                        });
                    }
                }
                md_table::METHOD_PTR => cur += n * sz.tbl_sz(md_table::METHOD_DEF),
                md_table::METHOD_DEF => {
                    let p_w = sz.tbl_wide(md_table::PARAM);
                    for _ in 0..n {
                        let rva = md_rd_u32(t, cur)?;
                        let impl_flags = md_rd_u16(t, cur + 4)?;
                        let flags = md_rd_u16(t, cur + 6)?;
                        cur += 8;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let signature = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        let param_list = md_rd_idx(t, &mut cur, p_w)?;
                        self.method_defs.push(MdMethodDefRow {
                            rva,
                            impl_flags,
                            flags,
                            name,
                            signature,
                            param_list,
                        });
                    }
                }
                md_table::PARAM_PTR => cur += n * sz.tbl_sz(md_table::PARAM),
                md_table::PARAM => {
                    for _ in 0..n {
                        let flags = md_rd_u16(t, cur)?;
                        let sequence = md_rd_u16(t, cur + 2)?;
                        cur += 4;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        self.params.push(MdParamRow {
                            flags,
                            sequence,
                            name,
                        });
                    }
                }
                md_table::INTERFACE_IMPL => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    let if_w = sz.coded_wide(2, MD_CODED_TYPE_DEF_OR_REF);
                    for _ in 0..n {
                        let class_rid = md_rd_idx(t, &mut cur, td_w)?;
                        let interface = md_decode_coded(
                            md_rd_idx(t, &mut cur, if_w)?,
                            2,
                            MD_CODED_TYPE_DEF_OR_REF,
                        );
                        self.interface_impls.push(MdInterfaceImplRow {
                            class_rid,
                            interface,
                        });
                    }
                }
                md_table::MEMBER_REF => {
                    let p_w = sz.coded_wide(3, MD_CODED_MEMBER_REF_PARENT);
                    for _ in 0..n {
                        let class = md_decode_coded(
                            md_rd_idx(t, &mut cur, p_w)?,
                            3,
                            MD_CODED_MEMBER_REF_PARENT,
                        );
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let signature = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.member_refs.push(MdMemberRefRow {
                            class,
                            name,
                            signature,
                        });
                    }
                }
                md_table::CONSTANT => {
                    let p_w = sz.coded_wide(2, MD_CODED_HAS_CONSTANT);
                    for _ in 0..n {
                        let elem_type = md_rd_u8(t, cur)?;
                        cur += 2;
                        let parent = md_decode_coded(
                            md_rd_idx(t, &mut cur, p_w)?,
                            2,
                            MD_CODED_HAS_CONSTANT,
                        );
                        let value = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.constants.push(MdConstantRow {
                            elem_type,
                            parent,
                            value,
                        });
                    }
                }
                md_table::CUSTOM_ATTRIBUTE => {
                    let p_w = sz.coded_wide(5, MD_CODED_HAS_CUSTOM_ATTR);
                    let ty_w = sz.coded_wide(3, MD_CODED_CUSTOM_ATTR_TYPE);
                    for _ in 0..n {
                        let parent = md_decode_coded(
                            md_rd_idx(t, &mut cur, p_w)?,
                            5,
                            MD_CODED_HAS_CUSTOM_ATTR,
                        );
                        let attr_type = md_decode_coded(
                            md_rd_idx(t, &mut cur, ty_w)?,
                            3,
                            MD_CODED_CUSTOM_ATTR_TYPE,
                        );
                        let value = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.custom_attrs.push(MdCustomAttrRow {
                            parent,
                            attr_type,
                            value,
                        });
                    }
                }
                md_table::FIELD_MARSHAL => {
                    let p_w = sz.coded_wide(1, MD_CODED_HAS_FIELD_MARSHAL);
                    for _ in 0..n {
                        let parent = md_decode_coded(
                            md_rd_idx(t, &mut cur, p_w)?,
                            1,
                            MD_CODED_HAS_FIELD_MARSHAL,
                        );
                        let native_type = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.field_marshals.push(MdFieldMarshalRow {
                            parent,
                            native_type,
                        });
                    }
                }
                md_table::DECL_SECURITY => {
                    let p_w = sz.coded_wide(2, MD_CODED_HAS_DECL_SECURITY);
                    for _ in 0..n {
                        let action = md_rd_u16(t, cur)?;
                        cur += 2;
                        let parent = md_decode_coded(
                            md_rd_idx(t, &mut cur, p_w)?,
                            2,
                            MD_CODED_HAS_DECL_SECURITY,
                        );
                        let permission_set = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.decl_securities.push(MdDeclSecurityRow {
                            action,
                            parent,
                            permission_set,
                        });
                    }
                }
                md_table::CLASS_LAYOUT => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    for _ in 0..n {
                        let packing_size = md_rd_u16(t, cur)?;
                        let class_size = md_rd_u32(t, cur + 2)?;
                        cur += 6;
                        let parent_rid = md_rd_idx(t, &mut cur, td_w)?;
                        self.class_layouts.push(MdClassLayoutRow {
                            packing_size,
                            class_size,
                            parent_rid,
                        });
                    }
                }
                md_table::FIELD_LAYOUT => {
                    let f_w = sz.tbl_wide(md_table::FIELD);
                    for _ in 0..n {
                        let offset = md_rd_u32(t, cur)?;
                        cur += 4;
                        let field_rid = md_rd_idx(t, &mut cur, f_w)?;
                        self.field_layouts.push(MdFieldLayoutRow { offset, field_rid });
                    }
                }
                md_table::STAND_ALONE_SIG => {
                    for _ in 0..n {
                        let signature = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.stand_alone_sigs.push(signature);
                    }
                }
                md_table::EVENT_MAP => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    let ev_w = sz.tbl_wide(md_table::EVENT);
                    for _ in 0..n {
                        let parent_rid = md_rd_idx(t, &mut cur, td_w)?;
                        let event_list = md_rd_idx(t, &mut cur, ev_w)?;
                        self.event_maps.push(MdEventMapRow {
                            parent_rid,
                            event_list,
                        });
                    }
                }
                md_table::EVENT_PTR => cur += n * sz.tbl_sz(md_table::EVENT),
                md_table::EVENT => {
                    let ty_w = sz.coded_wide(2, MD_CODED_TYPE_DEF_OR_REF);
                    for _ in 0..n {
                        let flags = md_rd_u16(t, cur)?;
                        cur += 2;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let event_type = md_decode_coded(
                            md_rd_idx(t, &mut cur, ty_w)?,
                            2,
                            MD_CODED_TYPE_DEF_OR_REF,
                        );
                        self.events.push(MdEventRow {
                            flags,
                            name,
                            event_type,
                        });
                    }
                }
                md_table::PROPERTY_MAP => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    let pr_w = sz.tbl_wide(md_table::PROPERTY);
                    for _ in 0..n {
                        let parent_rid = md_rd_idx(t, &mut cur, td_w)?;
                        let property_list = md_rd_idx(t, &mut cur, pr_w)?;
                        self.property_maps.push(MdPropertyMapRow {
                            parent_rid,
                            property_list,
                        });
                    }
                }
                md_table::PROPERTY_PTR => cur += n * sz.tbl_sz(md_table::PROPERTY),
                md_table::PROPERTY => {
                    for _ in 0..n {
                        let flags = md_rd_u16(t, cur)?;
                        cur += 2;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let sig = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.properties.push(MdPropertyRow { flags, name, sig });
                    }
                }
                md_table::METHOD_SEMANTICS => {
                    let m_w = sz.tbl_wide(md_table::METHOD_DEF);
                    let a_w = sz.coded_wide(1, MD_CODED_HAS_SEMANTICS);
                    for _ in 0..n {
                        let semantics = md_rd_u16(t, cur)?;
                        cur += 2;
                        let method_rid = md_rd_idx(t, &mut cur, m_w)?;
                        let association = md_decode_coded(
                            md_rd_idx(t, &mut cur, a_w)?,
                            1,
                            MD_CODED_HAS_SEMANTICS,
                        );
                        self.method_semantics.push(MdMethodSemanticsRow {
                            semantics,
                            method_rid,
                            association,
                        });
                    }
                }
                md_table::METHOD_IMPL => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    let mr_w = sz.coded_wide(1, MD_CODED_METHOD_DEF_OR_REF);
                    for _ in 0..n {
                        let class_rid = md_rd_idx(t, &mut cur, td_w)?;
                        let method_body = md_decode_coded(
                            md_rd_idx(t, &mut cur, mr_w)?,
                            1,
                            MD_CODED_METHOD_DEF_OR_REF,
                        );
                        let method_decl = md_decode_coded(
                            md_rd_idx(t, &mut cur, mr_w)?,
                            1,
                            MD_CODED_METHOD_DEF_OR_REF,
                        );
                        self.method_impls.push(MdMethodImplRow {
                            class_rid,
                            method_body,
                            method_decl,
                        });
                    }
                }
                md_table::MODULE_REF => {
                    for _ in 0..n {
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        self.module_refs.push(name);
                    }
                }
                md_table::TYPE_SPEC => {
                    for _ in 0..n {
                        let sig = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.type_specs.push(sig);
                    }
                }
                md_table::IMPL_MAP => {
                    let mf_w = sz.coded_wide(1, MD_CODED_MEMBER_FORWARDED);
                    let mr_w = sz.tbl_wide(md_table::MODULE_REF);
                    for _ in 0..n {
                        let mapping_flags = md_rd_u16(t, cur)?;
                        cur += 2;
                        let member_forwarded = md_decode_coded(
                            md_rd_idx(t, &mut cur, mf_w)?,
                            1,
                            MD_CODED_MEMBER_FORWARDED,
                        );
                        let import_name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let import_scope_rid = md_rd_idx(t, &mut cur, mr_w)?;
                        self.impl_maps.push(MdImplMapRow {
                            mapping_flags,
                            member_forwarded,
                            import_name,
                            import_scope_rid,
                        });
                    }
                }
                md_table::FIELD_RVA => {
                    let f_w = sz.tbl_wide(md_table::FIELD);
                    for _ in 0..n {
                        let rva = md_rd_u32(t, cur)?;
                        cur += 4;
                        let field_rid = md_rd_idx(t, &mut cur, f_w)?;
                        self.field_rvas.push(MdFieldRvaRow { rva, field_rid });
                    }
                }
                md_table::ENC_LOG => cur += n * 8,
                md_table::ENC_MAP => cur += n * 4,
                md_table::ASSEMBLY | md_table::ASSEMBLY_REF => {
                    let is_ref = tid == md_table::ASSEMBLY_REF;
                    for _ in 0..n {
                        let hash_alg = if is_ref {
                            0
                        } else {
                            let v = md_rd_u32(t, cur)?;
                            cur += 4;
                            v
                        };
                        let mut version = [0u16; 4];
                        for part in &mut version {
                            *part = md_rd_u16(t, cur)?;
                            cur += 2;
                        }
                        let flags = md_rd_u32(t, cur)?;
                        cur += 4;
                        let public_key = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let culture = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let hash_value = if is_ref {
                            md_rd_idx(t, &mut cur, sz.blob_wide)?
                        } else {
                            0
                        };
                        let row = MdAssemblyRow {
                            hash_alg,
                            version,
                            flags,
                            public_key,
                            name,
                            culture,
                            hash_value,
                        };
                        if is_ref {
                            self.assembly_refs.push(row);
                        } else {
                            self.assemblies.push(row);
                        }
                    }
                }
                md_table::ASSEMBLY_PROCESSOR => cur += n * 4,
                md_table::ASSEMBLY_OS => cur += n * 12,
                md_table::ASSEMBLY_REF_PROCESSOR => {
                    cur += n * (4 + sz.tbl_sz(md_table::ASSEMBLY_REF));
                }
                md_table::ASSEMBLY_REF_OS => {
                    cur += n * (12 + sz.tbl_sz(md_table::ASSEMBLY_REF));
                }
                md_table::FILE => {
                    for _ in 0..n {
                        let flags = md_rd_u32(t, cur)?;
                        cur += 4;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let hash_value = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.files.push(MdFileRow {
                            flags,
                            name,
                            hash_value,
                        });
                    }
                }
                md_table::EXPORTED_TYPE => {
                    let imp_w = sz.coded_wide(2, MD_CODED_IMPLEMENTATION);
                    for _ in 0..n {
                        let flags = md_rd_u32(t, cur)?;
                        let type_def_id = md_rd_u32(t, cur + 4)?;
                        cur += 8;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let namespace = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let implementation = md_decode_coded(
                            md_rd_idx(t, &mut cur, imp_w)?,
                            2,
                            MD_CODED_IMPLEMENTATION,
                        );
                        self.exported_types.push(MdExportedTypeRow {
                            flags,
                            type_def_id,
                            name,
                            namespace,
                            implementation,
                        });
                    }
                }
                md_table::MANIFEST_RESOURCE => {
                    let imp_w = sz.coded_wide(2, MD_CODED_IMPLEMENTATION);
                    for _ in 0..n {
                        let offset = md_rd_u32(t, cur)?;
                        let flags = md_rd_u32(t, cur + 4)?;
                        cur += 8;
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        let implementation = md_decode_coded(
                            md_rd_idx(t, &mut cur, imp_w)?,
                            2,
                            MD_CODED_IMPLEMENTATION,
                        );
                        self.manifest_resources.push(MdManifestResourceRow {
                            offset,
                            flags,
                            name,
                            implementation,
                        });
                    }
                }
                md_table::NESTED_CLASS => {
                    let td_w = sz.tbl_wide(md_table::TYPE_DEF);
                    for _ in 0..n {
                        let nested_rid = md_rd_idx(t, &mut cur, td_w)?;
                        let enclosing_rid = md_rd_idx(t, &mut cur, td_w)?;
                        self.nested_classes.push(MdNestedClassRow {
                            nested_rid,
                            enclosing_rid,
                        });
                    }
                }
                md_table::GENERIC_PARAM => {
                    let ow_w = sz.coded_wide(1, MD_CODED_TYPE_OR_METHOD_DEF);
                    for _ in 0..n {
                        let number = md_rd_u16(t, cur)?;
                        let flags = md_rd_u16(t, cur + 2)?;
                        cur += 4;
                        let owner = md_decode_coded(
                            md_rd_idx(t, &mut cur, ow_w)?,
                            1,
                            MD_CODED_TYPE_OR_METHOD_DEF,
                        );
                        let name = md_rd_idx(t, &mut cur, sz.str_wide)?;
                        self.generic_params.push(MdGenericParamRow {
                            number,
                            flags,
                            owner,
                            name,
                        });
                    }
                }
                md_table::METHOD_SPEC => {
                    let mr_w = sz.coded_wide(1, MD_CODED_METHOD_DEF_OR_REF);
                    for _ in 0..n {
                        let method = md_decode_coded(
                            md_rd_idx(t, &mut cur, mr_w)?,
                            1,
                            MD_CODED_METHOD_DEF_OR_REF,
                        );
                        let instantiation = md_rd_idx(t, &mut cur, sz.blob_wide)?;
                        self.method_specs.push(MdMethodSpecRow {
                            method,
                            instantiation,
                        });
                    }
                }
                md_table::GENERIC_PARAM_CONSTRAINT => {
                    let gp_w = sz.tbl_wide(md_table::GENERIC_PARAM);
                    let c_w = sz.coded_wide(2, MD_CODED_TYPE_DEF_OR_REF);
                    for _ in 0..n {
                        let owner_rid = md_rd_idx(t, &mut cur, gp_w)?;
                        let constraint = md_decode_coded(
                            md_rd_idx(t, &mut cur, c_w)?,
                            2,
                            MD_CODED_TYPE_DEF_OR_REF,
                        );
                        self.generic_param_constraints
                            .push(MdGenericParamConstraintRow {
                                owner_rid,
                                constraint,
                            });
                    }
                }
                _ => return Err(CLDB_E_FILE_CORRUPT),
            }
            if cur > t.len() {
                return Err(CLDB_E_FILE_CORRUPT);
            }
            self.table_spans[tid as usize] = (start_off, cur - start_off);
        }
        Ok(())
    }

    fn string_ptr(&self, idx: u32) -> LPCSTR {
        let i = idx as usize;
        if i < self.strings_heap.len() {
            unsafe { self.strings_heap.as_ptr().add(i) }
        } else {
            EMPTY_CSTR.as_ptr()
        }
    }

    fn string_str(&self, idx: u32) -> &str {
        let i = idx as usize;
        let Some(slice) = self.strings_heap.get(i..) else {
            return "";
        };
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        std::str::from_utf8(&slice[..end]).unwrap_or("")
    }

    fn blob_slice(&self, idx: u32) -> Option<(&[u8], *const u8, u32)> {
        if idx == 0 {
            return Some((&[], null(), 0));
        }
        let mut pos = idx as usize;
        let len = read_compressed_uint(&self.blob_heap, &mut pos)? as usize;
        let end = pos.checked_add(len)?;
        let slice = self.blob_heap.get(pos..end)?;
        Some((slice, slice.as_ptr(), len as u32))
    }

    fn guid_at(&self, idx_1based: u32) -> Option<Guid> {
        if idx_1based == 0 {
            return None;
        }
        let off = (idx_1based as usize - 1).checked_mul(16)?;
        let s = self.guid_heap.get(off..off + 16)?;
        let mut b = [0u8; 16];
        b.copy_from_slice(s);
        Some(Guid::from_bytes(b))
    }

    fn us_entry(&self, off: u32) -> Option<(*const u16, u32, bool)> {
        let mut pos = off as usize;
        if pos == 0 || pos >= self.us_heap.len() {
            return None;
        }
        let byte_len = read_compressed_uint(&self.us_heap, &mut pos)? as usize;
        let end = pos.checked_add(byte_len)?;
        if end > self.us_heap.len() {
            return None;
        }
        let char_count = (byte_len / 2) as u32;
        let is_80_plus = if (byte_len & 1) != 0 {
            self.us_heap[end - 1] != 0
        } else {
            false
        };
        let ptr = if char_count == 0 {
            EMPTY_WSTR.as_ptr()
        } else {
            unsafe { self.us_heap.as_ptr().add(pos) as *const u16 }
        };
        Some((ptr, char_count, is_80_plus))
    }

    fn type_field_range(&self, td_rid: u32) -> (u32, u32) {
        let Some(row) = td_rid.checked_sub(1).and_then(|i| self.type_defs.get(i as usize)) else {
            return (1, 1);
        };
        let start = row.field_list.max(1);
        let max_end = self.fields.len() as u32 + 1;
        let end = self
            .type_defs
            .get(td_rid as usize)
            .map_or(max_end, |next| next.field_list)
            .min(max_end);
        if start <= end {
            (start, end)
        } else {
            (start, start)
        }
    }

    fn type_method_range(&self, td_rid: u32) -> (u32, u32) {
        let Some(row) = td_rid.checked_sub(1).and_then(|i| self.type_defs.get(i as usize)) else {
            return (1, 1);
        };
        let start = row.method_list.max(1);
        let max_end = self.method_defs.len() as u32 + 1;
        let end = self
            .type_defs
            .get(td_rid as usize)
            .map_or(max_end, |next| next.method_list)
            .min(max_end);
        if start <= end {
            (start, end)
        } else {
            (start, start)
        }
    }

    fn method_param_range(&self, md_rid: u32) -> (u32, u32) {
        let Some(row) = md_rid.checked_sub(1).and_then(|i| self.method_defs.get(i as usize)) else {
            return (1, 1);
        };
        let start = row.param_list.max(1);
        let max_end = self.params.len() as u32 + 1;
        let end = self
            .method_defs
            .get(md_rid as usize)
            .map_or(max_end, |next| next.param_list)
            .min(max_end);
        if start <= end {
            (start, end)
        } else {
            (start, start)
        }
    }

    fn type_property_range(&self, td_rid: u32) -> (u32, u32) {
        let Some(idx) = self.property_maps.iter().position(|r| r.parent_rid == td_rid) else {
            return (1, 1);
        };
        let start = self.property_maps[idx].property_list.max(1);
        let max_end = self.properties.len() as u32 + 1;
        let end = self
            .property_maps
            .get(idx + 1)
            .map_or(max_end, |next| next.property_list)
            .min(max_end);
        if start <= end {
            (start, end)
        } else {
            (start, start)
        }
    }

    fn type_event_range(&self, td_rid: u32) -> (u32, u32) {
        let Some(idx) = self.event_maps.iter().position(|r| r.parent_rid == td_rid) else {
            return (1, 1);
        };
        let start = self.event_maps[idx].event_list.max(1);
        let max_end = self.events.len() as u32 + 1;
        let end = self
            .event_maps
            .get(idx + 1)
            .map_or(max_end, |next| next.event_list)
            .min(max_end);
        if start <= end {
            (start, end)
        } else {
            (start, start)
        }
    }

    fn owner_of_method(&self, md_rid: u32) -> Option<u32> {
        for td_rid in 1..=(self.type_defs.len() as u32) {
            let (s, e) = self.type_method_range(td_rid);
            if md_rid >= s && md_rid < e {
                return Some(0x0200_0000 | td_rid);
            }
        }
        None
    }

    fn owner_of_field(&self, fd_rid: u32) -> Option<u32> {
        for td_rid in 1..=(self.type_defs.len() as u32) {
            let (s, e) = self.type_field_range(td_rid);
            if fd_rid >= s && fd_rid < e {
                return Some(0x0200_0000 | td_rid);
            }
        }
        None
    }

    fn owner_of_param(&self, pd_rid: u32) -> Option<u32> {
        for md_rid in 1..=(self.method_defs.len() as u32) {
            let (s, e) = self.method_param_range(md_rid);
            if pd_rid >= s && pd_rid < e {
                return Some(0x0600_0000 | md_rid);
            }
        }
        None
    }

    fn owner_of_property(&self, prop_rid: u32) -> Option<u32> {
        for pm in &self.property_maps {
            let (s, e) = self.type_property_range(pm.parent_rid);
            if prop_rid >= s && prop_rid < e {
                return Some(0x0200_0000 | pm.parent_rid);
            }
        }
        None
    }

    fn owner_of_event(&self, ev_rid: u32) -> Option<u32> {
        for em in &self.event_maps {
            let (s, e) = self.type_event_range(em.parent_rid);
            if ev_rid >= s && ev_rid < e {
                return Some(0x0200_0000 | em.parent_rid);
            }
        }
        None
    }

    fn custom_attr_type_full_name(&self, attr_type_tok: u32) -> Option<String> {
        let parent_type = match attr_type_tok >> 24 {
            0x06 => self.owner_of_method(attr_type_tok & 0x00FF_FFFF)?,
            0x0A => self
                .member_refs
                .get((attr_type_tok & 0x00FF_FFFF).checked_sub(1)? as usize)?
                .class,
            _ => return None,
        };
        let (ns, name) = match parent_type >> 24 {
            0x01 => {
                let row = self
                    .type_refs
                    .get((parent_type & 0x00FF_FFFF).checked_sub(1)? as usize)?;
                (self.string_str(row.namespace), self.string_str(row.name))
            }
            0x02 => {
                let row = self
                    .type_defs
                    .get((parent_type & 0x00FF_FFFF).checked_sub(1)? as usize)?;
                (self.string_str(row.namespace), self.string_str(row.name))
            }
            _ => return None,
        };
        if ns.is_empty() {
            Some(name.to_string())
        } else {
            Some(format!("{ns}.{name}"))
        }
    }

    fn find_custom_attr_by_name(&self, parent: u32, name: &str) -> Option<(u32, MdCustomAttrRow)> {
        for (i, row) in self.custom_attrs.iter().enumerate() {
            if row.parent == parent {
                if let Some(full) = self.custom_attr_type_full_name(row.attr_type) {
                    if full == name {
                        return Some((0x0C00_0000 | (i as u32 + 1), *row));
                    }
                }
            }
        }
        None
    }

    fn is_valid_token(&self, tk: u32) -> bool {
        let tbl = (tk >> 24) as usize;
        let rid = tk & 0x00FF_FFFF;
        if tbl == 0x70 {
            self.us_entry(rid).is_some()
        } else if tbl < 45 {
            rid >= 1 && rid <= self.table_counts[tbl]
        } else {
            false
        }
    }
}

fn parse_guid_text(s: &str) -> Option<Guid> {
    if !s.is_ascii() { return None; }
    let clean = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = clean.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = u8::from_str_radix(&parts[3][0..2], 16).ok()?;
    d4[1] = u8::from_str_radix(&parts[3][2..4], 16).ok()?;
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Guid { d1, d2, d3, d4 })
}

struct InternalMdState {
    public_scope: OwnedCom,
    data: Arc<InternalMdData>,
    dyn_enums: Mutex<HashMap<u64, Vec<u32>>>,
    next_enum_key: AtomicU64,
}

impl InternalMdState {
    fn insert_dyn_enum(&self, tokens: Vec<u32>) -> u64 {
        let key = self.next_enum_key.fetch_add(1, Ordering::Relaxed);
        self.dyn_enums
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, tokens);
        key
    }

    fn remove_dyn_enum(&self, key: u64) {
        if key != 0 {
            self.dyn_enums
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
    }
}

#[repr(C)]
struct InternalMdObj {
    #[allow(dead_code)]
    vtbl: *const usize,
    refs: AtomicU32,
    inner: InternalMdState,
}

static LIVE_INTERNAL_MD: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

unsafe fn read_cstr_opt(p: LPCSTR) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    read_terminated_text(p as usize, false, MAX_STR_CHARS)
        .map(Some)
        .map_err(|_| E_POINTER)
}

unsafe fn read_henum(p: *const HEnumInternal) -> Result<HEnumInternal, HRESULT> {
    if p.is_null() || inaccessible(p as usize, size_of::<HEnumInternal>(), false).is_some() {
        return Err(E_POINTER);
    }
    Ok(p.read_unaligned())
}

unsafe fn write_henum(p: *mut HEnumInternal, v: HEnumInternal) -> HRESULT {
    if p.is_null() || inaccessible(p as usize, size_of::<HEnumInternal>(), true).is_some() {
        return E_POINTER;
    }
    p.write_unaligned(v);
    S_OK
}

unsafe fn write_opt_u32(out: *mut u32, val: u32) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    write_out_u32(out, val)
}

unsafe fn write_opt_u16(out: *mut u16, val: u16) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, size_of::<u16>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_opt_cstr(out: *mut LPCSTR, val: LPCSTR) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, size_of::<LPCSTR>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_opt_const_ptr(out: *mut *const c_void, val: *const c_void) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, size_of::<*const c_void>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_opt_sig_ptr(out: *mut *const u8, val: *const u8) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, size_of::<*const u8>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_opt_guid(out: *mut Guid, val: Guid) -> HRESULT {
    if out.is_null() {
        return S_OK;
    }
    if inaccessible(out as usize, size_of::<Guid>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

// Slot 0: QueryInterface
unsafe extern "win64" fn imd_qi(
    this: *mut InternalMdObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown || iid == IID_IMDInternalImport {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        ppv.write_unaligned(this.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

// Slot 1: AddRef
unsafe extern "win64" fn imd_addref(this: *mut InternalMdObj) -> u32 {
    if this.is_null() {
        0
    } else {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}

// Slot 2: Release
unsafe extern "win64" fn imd_release(this: *mut InternalMdObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_INTERNAL_MD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

// Slot 3: ULONG GetCountWithTokenKind(DWORD tkKind)
unsafe extern "win64" fn imd_get_count_with_token_kind(
    this: *mut InternalMdObj,
    tk_kind: u32,
) -> u32 {
    if this.is_null() || (tk_kind & 0x00FF_FFFF) != 0 {
        return 0;
    }
    let d = &(*this).inner.data;
    let tbl = (tk_kind >> 24) as usize;
    if tbl >= 45 {
        return 0;
    }
    let count = d.table_counts[tbl];
    if tbl == md_table::TYPE_DEF as usize {
        count.saturating_sub(1)
    } else {
        count
    }
}

// Slot 4: HRESULT EnumTypeDefInit(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_typedef_init(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let total = (*this).inner.data.as_ref().table_counts[md_table::TYPE_DEF as usize];
    let mut e = HEnumInternal::zeroed();
    e.tk_kind = 0x0200_0000;
    e.enum_type = MD_ENUM_SIMPLE;
    e.ul_start = 2;
    e.ul_cur = 2;
    e.ul_end = total.saturating_add(1);
    e.ul_count = total.saturating_sub(1);
    write_henum(ph_enum, e)
}

// Slots 5 & 19: ULONG EnumTypeDefGetCount / EnumGetCount(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_get_count(
    _this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) -> u32 {
    read_henum(ph_enum).map_or(0, |e| e.ul_count)
}

// Slots 6 & 20: void EnumTypeDefReset / EnumReset(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_reset(
    _this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) {
    if let Ok(mut e) = read_henum(ph_enum) {
        e.ul_cur = e.ul_start;
        let _ = write_henum(ph_enum, e);
    }
}

// Slot 7: bool EnumTypeDefNext(HENUMInternal *phEnum, mdTypeDef *ptd)
unsafe extern "win64" fn imd_enum_typedef_next(
    _this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
    ptd: *mut u32,
) -> u8 {
    let Ok(mut e) = read_henum(ph_enum) else {
        return 0;
    };
    if ptd.is_null() || inaccessible(ptd as usize, size_of::<u32>(), true).is_some() {
        return 0;
    }
    if e.ul_cur < e.ul_end {
        ptd.write_unaligned(0x0200_0000 | e.ul_cur);
        e.ul_cur += 1;
        let _ = write_henum(ph_enum, e);
        1
    } else {
        0
    }
}

// Slots 8 & 21: void EnumTypeDefClose / EnumClose(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_close(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) {
    if this.is_null() {
        return;
    }
    if let Ok(mut e) = read_henum(ph_enum) {
        if e.enum_type == MD_ENUM_DYNARRAY {
            (*this).inner.remove_dyn_enum(e.dyn_key());
            e.set_dyn_key(0);
            e.ul_count = 0;
            e.ul_cur = e.ul_end;
            let _ = write_henum(ph_enum, e);
        }
    }
}

// Slot 9: HRESULT EnumMethodImplInit(mdTypeDef td, HENUMInternal *phEnumBody, HENUMInternal *phEnumDecl)
unsafe extern "win64" fn imd_enum_method_impl_init(
    this: *mut InternalMdObj,
    td: u32,
    ph_body: *mut HEnumInternal,
    ph_decl: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (td >> 24) != 0x02 || (td & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let td_rid = td & 0x00FF_FFFF;
    let d = &(*this).inner.data;
    let mut bodies = Vec::new();
    let mut decls = Vec::new();
    for row in &d.method_impls {
        if row.class_rid == td_rid {
            bodies.push(row.method_body);
            decls.push(row.method_decl);
        }
    }
    let count = bodies.len() as u32;
    let k1 = (*this).inner.insert_dyn_enum(bodies);
    let k2 = (*this).inner.insert_dyn_enum(decls);

    let mut eb = HEnumInternal::zeroed();
    eb.tk_kind = 0x1900_0000;
    eb.enum_type = MD_ENUM_DYNARRAY;
    eb.ul_count = count;
    eb.ul_end = count;
    eb.set_dyn_key(k1);

    let mut ed = HEnumInternal::zeroed();
    ed.tk_kind = 0x1900_0000;
    ed.enum_type = MD_ENUM_DYNARRAY;
    ed.ul_count = count;
    ed.ul_end = count;
    ed.set_dyn_key(k2);

    if write_henum(ph_body, eb) != S_OK || write_henum(ph_decl, ed) != S_OK {
        (*this).inner.remove_dyn_enum(k1);
        (*this).inner.remove_dyn_enum(k2);
        return E_POINTER;
    }
    S_OK
}

// Slot 10: ULONG EnumMethodImplGetCount(HENUMInternal *phEnumBody, HENUMInternal *phEnumDecl)
unsafe extern "win64" fn imd_enum_method_impl_get_count(
    _this: *mut InternalMdObj,
    ph_body: *mut HEnumInternal,
    _ph_decl: *mut HEnumInternal,
) -> u32 {
    read_henum(ph_body).map_or(0, |e| e.ul_count)
}

// Slot 11: void EnumMethodImplReset(HENUMInternal *phEnumBody, HENUMInternal *phEnumDecl)
unsafe extern "win64" fn imd_enum_method_impl_reset(
    this: *mut InternalMdObj,
    ph_body: *mut HEnumInternal,
    ph_decl: *mut HEnumInternal,
) {
    imd_enum_reset(this, ph_body);
    imd_enum_reset(this, ph_decl);
}

// Slot 12: bool EnumMethodImplNext(phEnumBody, phEnumDecl, ptkBody, ptkDecl)
// Verified in reference mscorwks.dll (returns bool in AL: 1 = item, 0 = done).
unsafe extern "win64" fn imd_enum_method_impl_next(
    this: *mut InternalMdObj,
    ph_body: *mut HEnumInternal,
    ph_decl: *mut HEnumInternal,
    ptk_body: *mut u32,
    ptk_decl: *mut u32,
) -> u8 {
    if this.is_null() {
        return 0;
    }
    let (Ok(mut eb), Ok(mut ed)) = (read_henum(ph_body), read_henum(ph_decl)) else {
        return 0;
    };
    if ptk_body.is_null()
        || ptk_decl.is_null()
        || inaccessible(ptk_body as usize, size_of::<u32>(), true).is_some()
        || inaccessible(ptk_decl as usize, size_of::<u32>(), true).is_some()
    {
        return 0;
    }
    if eb.ul_cur >= eb.ul_end {
        return 0;
    }
    let idx = eb.ul_cur as usize;
    let map = (*this)
        .inner
        .dyn_enums
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (Some(bv), Some(dv)) = (map.get(&eb.dyn_key()), map.get(&ed.dyn_key())) else {
        return 0;
    };
    let (Some(&b_tok), Some(&d_tok)) = (bv.get(idx), dv.get(idx)) else {
        return 0;
    };
    ptk_body.write_unaligned(b_tok);
    ptk_decl.write_unaligned(d_tok);
    eb.ul_cur += 1;
    ed.ul_cur = eb.ul_cur;
    let _ = write_henum(ph_body, eb);
    let _ = write_henum(ph_decl, ed);
    1
}

// Slot 13: void EnumMethodImplClose(HENUMInternal *phEnumBody, HENUMInternal *phEnumDecl)
unsafe extern "win64" fn imd_enum_method_impl_close(
    this: *mut InternalMdObj,
    ph_body: *mut HEnumInternal,
    ph_decl: *mut HEnumInternal,
) {
    imd_enum_close(this, ph_body);
    imd_enum_close(this, ph_decl);
}

// Slot 14: HRESULT EnumGlobalFunctionsInit(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_global_functions_init(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    imd_enum_init(this, 0x0600_0000, COR_GLOBAL_PARENT_TOKEN, ph_enum)
}

// Slot 15: HRESULT EnumGlobalFieldsInit(HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_global_fields_init(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    imd_enum_init(this, 0x0400_0000, COR_GLOBAL_PARENT_TOKEN, ph_enum)
}

unsafe fn write_simple_enum(
    ph_enum: *mut HEnumInternal,
    tk_kind: u32,
    start: u32,
    end: u32,
) -> HRESULT {
    let mut e = HEnumInternal::zeroed();
    e.tk_kind = tk_kind & 0xFF00_0000;
    e.enum_type = MD_ENUM_SIMPLE;
    e.ul_start = start;
    e.ul_cur = start;
    e.ul_end = end;
    e.ul_count = end.saturating_sub(start);
    write_henum(ph_enum, e)
}

unsafe fn write_dyn_enum(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
    tk_kind: u32,
    tokens: Vec<u32>,
) -> HRESULT {
    let count = tokens.len() as u32;
    let key = if count > 0 {
        (*this).inner.insert_dyn_enum(tokens)
    } else {
        0
    };
    let mut e = HEnumInternal::zeroed();
    e.tk_kind = tk_kind & 0xFF00_0000;
    e.enum_type = if count > 0 {
        MD_ENUM_DYNARRAY
    } else {
        MD_ENUM_SIMPLE
    };
    e.ul_count = count;
    e.ul_end = count;
    e.set_dyn_key(key);
    let hr = write_henum(ph_enum, e);
    if hr != S_OK && key != 0 {
        (*this).inner.remove_dyn_enum(key);
    }
    hr
}

// Slot 16: HRESULT EnumInit(DWORD tkKind, mdToken tkParent, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_init(
    this: *mut InternalMdObj,
    tk_kind: u32,
    tk_parent: u32,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let kind = tk_kind & 0xFF00_0000;
    let parent_rid = tk_parent & 0x00FF_FFFF;
    match kind {
        0x0400_0000 => {
            if tk_parent == 0 {
                return imd_enum_all_init(this, kind, ph_enum);
            }
            if (tk_parent >> 24) != 0x02 || parent_rid == 0 || (parent_rid as usize) > d.type_defs.len()
            {
                return CLDB_E_RECORD_NOTFOUND;
            }
            let (s, e) = d.type_field_range(parent_rid);
            write_simple_enum(ph_enum, kind, s, e)
        }
        0x0600_0000 => {
            if tk_parent == 0 {
                return imd_enum_all_init(this, kind, ph_enum);
            }
            if (tk_parent >> 24) != 0x02 || parent_rid == 0 || (parent_rid as usize) > d.type_defs.len()
            {
                return CLDB_E_RECORD_NOTFOUND;
            }
            let (s, e) = d.type_method_range(parent_rid);
            write_simple_enum(ph_enum, kind, s, e)
        }
        0x0800_0000 => {
            if tk_parent == 0 {
                return imd_enum_all_init(this, kind, ph_enum);
            }
            if (tk_parent >> 24) != 0x06
                || parent_rid == 0
                || (parent_rid as usize) > d.method_defs.len()
            {
                return CLDB_E_RECORD_NOTFOUND;
            }
            let (s, e) = d.method_param_range(parent_rid);
            write_simple_enum(ph_enum, kind, s, e)
        }
        0x0900_0000 => {
            let tokens: Vec<u32> = d
                .interface_impls
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.class_rid == parent_rid)
                .map(|(i, _)| 0x0900_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        0x0A00_0000 => {
            let tokens: Vec<u32> = d
                .member_refs
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.class == tk_parent)
                .map(|(i, _)| 0x0A00_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        0x0C00_0000 => {
            let tokens: Vec<u32> = d
                .custom_attrs
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.parent == tk_parent)
                .map(|(i, _)| 0x0C00_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        0x0E00_0000 => {
            let tokens: Vec<u32> = d
                .decl_securities
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.parent == tk_parent)
                .map(|(i, _)| 0x0E00_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        0x1400_0000 => {
            if tk_parent == 0 {
                return imd_enum_all_init(this, kind, ph_enum);
            }
            let (s, e) = d.type_event_range(parent_rid);
            write_simple_enum(ph_enum, kind, s, e)
        }
        0x1700_0000 => {
            if tk_parent == 0 {
                return imd_enum_all_init(this, kind, ph_enum);
            }
            let (s, e) = d.type_property_range(parent_rid);
            write_simple_enum(ph_enum, kind, s, e)
        }
        0x2A00_0000 => {
            let tokens: Vec<u32> = d
                .generic_params
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.owner == tk_parent)
                .map(|(i, _)| 0x2A00_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        0x2C00_0000 => {
            let tokens: Vec<u32> = d
                .generic_param_constraints
                .iter()
                .enumerate()
                .filter(|(_, r)| tk_parent == 0 || r.owner_rid == parent_rid)
                .map(|(i, _)| 0x2C00_0000 | (i as u32 + 1))
                .collect();
            write_dyn_enum(this, ph_enum, kind, tokens)
        }
        _ if tk_parent == 0 => imd_enum_all_init(this, kind, ph_enum),
        _ => E_INVALIDARG,
    }
}

// Slot 17: HRESULT EnumAllInit(DWORD tkKind, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_all_init(
    this: *mut InternalMdObj,
    tk_kind: u32,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let kind = tk_kind & 0xFF00_0000;
    let tbl = (kind >> 24) as usize;
    if tbl >= 45 {
        return E_INVALIDARG;
    }
    let count = (*this).inner.data.as_ref().table_counts[tbl];
    write_simple_enum(ph_enum, kind, 1, count.saturating_add(1))
}

// Slot 18: bool EnumNext(HENUMInternal *phEnum, mdToken *ptk)
unsafe extern "win64" fn imd_enum_next(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
    ptk: *mut u32,
) -> u8 {
    if this.is_null() {
        return 0;
    }
    let Ok(mut e) = read_henum(ph_enum) else {
        return 0;
    };
    if ptk.is_null() || inaccessible(ptk as usize, size_of::<u32>(), true).is_some() {
        return 0;
    }
    if e.ul_cur >= e.ul_end {
        return 0;
    }
    let tok = if e.enum_type == MD_ENUM_SIMPLE {
        e.tk_kind | e.ul_cur
    } else if e.enum_type == MD_ENUM_DYNARRAY {
        let map = (*this)
            .inner
            .dyn_enums
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(vec) = map.get(&e.dyn_key()) else {
            return 0;
        };
        let Some(&t) = vec.get(e.ul_cur as usize) else {
            return 0;
        };
        t
    } else {
        return 0;
    };
    ptk.write_unaligned(tok);
    e.ul_cur += 1;
    let _ = write_henum(ph_enum, e);
    1
}

// Slot 22: HRESULT EnumPermissionSetsInit(mdToken tkParent, CorDeclSecurity Action, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_permission_sets_init(
    this: *mut InternalMdObj,
    tk_parent: u32,
    action: u32,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let tokens: Vec<u32> = d
        .decl_securities
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            (tk_parent == 0 || r.parent == tk_parent) && (action == 0 || (r.action as u32) == action)
        })
        .map(|(i, _)| 0x0E00_0000 | (i as u32 + 1))
        .collect();
    let empty = tokens.is_empty();
    let hr = write_dyn_enum(this, ph_enum, 0x0E00_0000, tokens);
    if hr < 0 {
        hr
    } else if empty {
        S_FALSE
    } else {
        S_OK
    }
}

// Slot 23: HRESULT EnumCustomAttributeByNameInit(mdToken tkParent, LPCSTR szName, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_custom_attribute_by_name_init(
    this: *mut InternalMdObj,
    tk_parent: u32,
    sz_name: LPCSTR,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    let tokens: Vec<u32> = d
        .custom_attrs
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            if r.parent != tk_parent {
                return false;
            }
            match want.as_deref() {
                None | Some("") => true,
                Some(n) => d.custom_attr_type_full_name(r.attr_type).as_deref() == Some(n),
            }
        })
        .map(|(i, _)| 0x0C00_0000 | (i as u32 + 1))
        .collect();
    let empty = tokens.is_empty();
    let hr = write_dyn_enum(this, ph_enum, 0x0C00_0000, tokens);
    if hr < 0 {
        hr
    } else if empty {
        S_FALSE
    } else {
        S_OK
    }
}

// Slot 24: HRESULT GetParentToken(mdToken tkChild, mdToken *ptkParent)
unsafe extern "win64" fn imd_get_parent_token(
    this: *mut InternalMdObj,
    tk_child: u32,
    ptk_parent: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ptk_parent.is_null() || inaccessible(ptk_parent as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let rid = tk_child & 0x00FF_FFFF;
    if rid == 0 {
        return E_INVALIDARG;
    }
    let parent = match tk_child >> 24 {
        0x02 => {
            return imd_get_nested_class_props(this, tk_child, ptk_parent);
        }
        0x04 => d.owner_of_field(rid),
        0x06 => d.owner_of_method(rid),
        0x08 => d.owner_of_param(rid),
        0x09 => d
            .interface_impls
            .get((rid - 1) as usize)
            .map(|r| 0x0200_0000 | r.class_rid),
        0x0C => d.custom_attrs.get((rid - 1) as usize).map(|r| r.parent),
        0x14 => d.owner_of_event(rid),
        0x17 => d.owner_of_property(rid),
        0x2A => d.generic_params.get((rid - 1) as usize).map(|r| r.owner),
        0x2C => d
            .generic_param_constraints
            .get((rid - 1) as usize)
            .map(|r| 0x2A00_0000 | r.owner_rid),
        _ => return E_INVALIDARG,
    };
    match parent {
        Some(p) => {
            ptk_parent.write_unaligned(p);
            S_OK
        }
        None => CLDB_E_RECORD_NOTFOUND,
    }
}

// Slot 25: void GetCustomAttributeProps(mdCustomAttribute at, mdToken *ptkType)
// Verified void return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_custom_attribute_props(
    this: *mut InternalMdObj,
    at: u32,
    ptk_type: *mut u32,
) {
    if this.is_null() || ptk_type.is_null() {
        return;
    }
    let d = &(*this).inner.data;
    let tok = (at & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.custom_attrs.get(i as usize))
        .map_or(0, |r| r.attr_type);
    let _ = write_out_u32(ptk_type, tok);
}

// Slot 26: void GetCustomAttributeAsBlob(mdCustomAttribute cv, void const **ppBlob, ULONG *pcbSize)
// Verified void return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_custom_attribute_as_blob(
    this: *mut InternalMdObj,
    cv: u32,
    pp_blob: *mut *const c_void,
    pcb_size: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let d = &(*this).inner.data;
    let (ptr, len) = (cv & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.custom_attrs.get(i as usize))
        .and_then(|r| d.blob_slice(r.value))
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    let _ = write_opt_const_ptr(pp_blob, ptr);
    let _ = write_opt_u32(pcb_size, len);
}

// Slot 27: HRESULT GetScopeProps(LPCSTR *pszName, GUID *pmvid)
unsafe extern "win64" fn imd_get_scope_props(
    this: *mut InternalMdObj,
    psz_name: *mut LPCSTR,
    pmvid: *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let (name_ptr, mvid) = if let Some(m) = d.modules.first() {
        (
            d.string_ptr(m.name),
            d.guid_at(m.mvid).unwrap_or(Guid::ZERO),
        )
    } else {
        (EMPTY_CSTR.as_ptr(), Guid::ZERO)
    };
    if write_opt_cstr(psz_name, name_ptr) != S_OK || write_opt_guid(pmvid, mvid) != S_OK {
        return E_POINTER;
    }
    S_OK
}

// Slot 28: HRESULT FindMethodDef(mdTypeDef classdef, LPCSTR szName, PCCOR_SIGNATURE pvSig, ULONG cbSig, mdMethodDef *pmd)
unsafe extern "win64" fn imd_find_method_def(
    this: *mut InternalMdObj,
    classdef: u32,
    sz_name: LPCSTR,
    pv_sig: *const u8,
    cb_sig: u32,
    pmd: *mut u32,
) -> HRESULT {
    imd_find_method_def_using_compare(this, classdef, sz_name, pv_sig, cb_sig, null(), null_mut(), pmd)
}

// Slot 29: HRESULT FindParamOfMethod(mdMethodDef md, ULONG iSeq, mdParamDef *pparamdef)
unsafe extern "win64" fn imd_find_param_of_method(
    this: *mut InternalMdObj,
    md: u32,
    i_seq: u32,
    pparamdef: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pparamdef, 0) != S_OK {
        return E_POINTER;
    }
    if (md >> 24) != 0x06 || (md & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let (s, e) = d.method_param_range(md & 0x00FF_FFFF);
    for rid in s..e {
        if let Some(p) = d.params.get((rid - 1) as usize) {
            if (p.sequence as u32) == i_seq {
                pparamdef.write_unaligned(0x0800_0000 | rid);
                return S_OK;
            }
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 30: void GetNameOfTypeDef(mdTypeDef classdef, LPCSTR *pszname, LPCSTR *psznamespace)
// Verified void return and (name, namespace) order in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_of_typedef(
    this: *mut InternalMdObj,
    classdef: u32,
    psz_name: *mut LPCSTR,
    psz_namespace: *mut LPCSTR,
) {
    if this.is_null() || (classdef >> 24) != 0x02 {
        return;
    }
    let d = &(*this).inner.data;
    let (n, ns) = (classdef & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_defs.get(i as usize))
        .map_or((EMPTY_CSTR.as_ptr(), EMPTY_CSTR.as_ptr()), |r| {
            (d.string_ptr(r.name), d.string_ptr(r.namespace))
        });
    let _ = write_opt_cstr(psz_name, n);
    let _ = write_opt_cstr(psz_namespace, ns);
}

// Slot 31: HRESULT GetIsDualOfTypeDef(mdTypeDef classdef, ULONG *pDual)
unsafe extern "win64" fn imd_get_is_dual_of_typedef(
    this: *mut InternalMdObj,
    classdef: u32,
    p_dual: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_dual.is_null() || inaccessible(p_dual as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let mut iface_type = 0u32;
    let hr = imd_get_iface_type_of_typedef(this, classdef, &mut iface_type);
    if hr < 0 {
        return hr;
    }
    let is_dual = if hr == S_FALSE || iface_type == 0 { 1 } else { 0 };
    p_dual.write_unaligned(is_dual);
    S_OK
}

// Slot 32: HRESULT GetIfaceTypeOfTypeDef(mdTypeDef classdef, ULONG *pIface)
unsafe extern "win64" fn imd_get_iface_type_of_typedef(
    this: *mut InternalMdObj,
    classdef: u32,
    p_iface: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(p_iface, 0) != S_OK {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let Some((_, row)) = d.find_custom_attr_by_name(
        classdef,
        "System.Runtime.InteropServices.InterfaceTypeAttribute",
    ) else {
        return S_FALSE;
    };
    if let Some((blob, _, _)) = d.blob_slice(row.value) {
        if blob.len() >= 4 {
            let v = u16::from_le_bytes([blob[2], blob[3]]) as u32 & 0x3;
            p_iface.write_unaligned(v);
            return S_OK;
        }
    }
    S_FALSE
}

// Slot 33: LPCSTR GetNameOfMethodDef(mdMethodDef md)
// Verified LPCSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_of_method_def(
    this: *mut InternalMdObj,
    md: u32,
) -> LPCSTR {
    if this.is_null() {
        return EMPTY_CSTR.as_ptr();
    }
    let d = &(*this).inner.data;
    (md & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.method_defs.get(i as usize))
        .map_or(EMPTY_CSTR.as_ptr(), |r| d.string_ptr(r.name))
}

// Slot 34: LPCSTR GetNameAndSigOfMethodDef(mdMethodDef md, PCCOR_SIGNATURE *ppvSigBlob, ULONG *pcbSigBlob)
// Verified LPCSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_and_sig_of_method_def(
    this: *mut InternalMdObj,
    md: u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> LPCSTR {
    if this.is_null() {
        let _ = write_opt_sig_ptr(ppv_sig, null());
        let _ = write_opt_u32(pcb_sig, 0);
        return EMPTY_CSTR.as_ptr();
    }
    let d = &(*this).inner.data;
    let Some(row) = (md & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.method_defs.get(i as usize))
    else {
        let _ = write_opt_sig_ptr(ppv_sig, null());
        let _ = write_opt_u32(pcb_sig, 0);
        return EMPTY_CSTR.as_ptr();
    };
    let (sig_ptr, sig_len) = d
        .blob_slice(row.signature)
        .map_or((null(), 0), |(_, p, l)| (p, l));
    let _ = write_opt_sig_ptr(ppv_sig, sig_ptr);
    let _ = write_opt_u32(pcb_sig, sig_len);
    d.string_ptr(row.name)
}

// Slot 35: LPCSTR GetNameOfFieldDef(mdFieldDef fd)
// Verified LPCSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_of_field_def(
    this: *mut InternalMdObj,
    fd: u32,
) -> LPCSTR {
    if this.is_null() {
        return EMPTY_CSTR.as_ptr();
    }
    let d = &(*this).inner.data;
    (fd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.fields.get(i as usize))
        .map_or(EMPTY_CSTR.as_ptr(), |r| d.string_ptr(r.name))
}

// Slot 36: void GetNameOfTypeRef(mdTypeRef classref, LPCSTR *psznamespace, LPCSTR *pszname)
// Verified void return and (namespace, name) order in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_of_typeref(
    this: *mut InternalMdObj,
    classref: u32,
    psz_namespace: *mut LPCSTR,
    psz_name: *mut LPCSTR,
) {
    if this.is_null() {
        return;
    }
    let d = &(*this).inner.data;
    let (ns, n) = (classref & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_refs.get(i as usize))
        .map_or((EMPTY_CSTR.as_ptr(), EMPTY_CSTR.as_ptr()), |r| {
            (d.string_ptr(r.namespace), d.string_ptr(r.name))
        });
    let _ = write_opt_cstr(psz_namespace, ns);
    let _ = write_opt_cstr(psz_name, n);
}

// Slot 37: mdToken GetResolutionScopeOfTypeRef(mdTypeRef classref)
// Verified mdToken direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_resolution_scope_of_typeref(
    this: *mut InternalMdObj,
    classref: u32,
) -> u32 {
    if this.is_null() {
        return 0;
    }
    let d = &(*this).inner.data;
    (classref & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_refs.get(i as usize))
        .map_or(0, |r| r.resolution_scope)
}

// Slot 38: HRESULT FindTypeRefByName(LPCSTR szNamespace, LPCSTR szName, mdToken tkResolutionScope, mdTypeRef *ptk)
unsafe extern "win64" fn imd_find_typeref_by_name(
    this: *mut InternalMdObj,
    sz_namespace: LPCSTR,
    sz_name: LPCSTR,
    tk_res_scope: u32,
    ptk: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(ptk, 0) != S_OK {
        return E_POINTER;
    }
    let want_ns = match read_cstr_opt(sz_namespace) {
        Ok(s) => s.unwrap_or_default(),
        Err(hr) => return hr,
    };
    let want_name = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    for (i, row) in d.type_refs.iter().enumerate() {
        if (tk_res_scope == 0 || row.resolution_scope == tk_res_scope)
            && d.string_str(row.name) == want_name
            && d.string_str(row.namespace) == want_ns
        {
            ptk.write_unaligned(0x0100_0000 | (i as u32 + 1));
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 39: HRESULT GetTypeDefProps(mdTypeDef classdef, DWORD *pdwAttr, mdToken *ptkExtends)
unsafe extern "win64" fn imd_get_typedef_props(
    this: *mut InternalMdObj,
    classdef: u32,
    pdw_attr: *mut u32,
    ptk_extends: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (classdef >> 24) != 0x02 {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (classdef & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_defs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_u32(pdw_attr, row.flags) != S_OK || write_opt_u32(ptk_extends, row.extends) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 40: HRESULT GetItemGuid(mdToken tkObj, CLSID *pGuid)
unsafe extern "win64" fn imd_get_item_guid(
    this: *mut InternalMdObj,
    tk_obj: u32,
    p_guid: *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_guid.is_null() || inaccessible(p_guid as usize, size_of::<Guid>(), true).is_some() {
        return E_POINTER;
    }
    p_guid.write_unaligned(Guid::ZERO);
    let d = &(*this).inner.data;
    let Some((_, row)) =
        d.find_custom_attr_by_name(tk_obj, "System.Runtime.InteropServices.GuidAttribute")
    else {
        return S_FALSE;
    };
    let Some((blob, _, _)) = d.blob_slice(row.value) else {
        return S_FALSE;
    };
    if blob.len() < 4 || blob[0] != 0x01 || blob[1] != 0x00 {
        return S_FALSE;
    }
    let mut pos = 2usize;
    let Some(slen) = read_compressed_uint(blob, &mut pos) else {
        return S_FALSE;
    };
    let Some(sbytes) = blob.get(pos..pos.saturating_add(slen as usize)) else {
        return S_FALSE;
    };
    let Ok(text) = std::str::from_utf8(sbytes) else {
        return S_FALSE;
    };
    let Some(g) = parse_guid_text(text) else {
        return S_FALSE;
    };
    p_guid.write_unaligned(g);
    S_OK
}

// Slot 41: HRESULT GetNestedClassProps(mdTypeDef tkNestedClass, mdTypeDef *ptkEnclosingClass)
unsafe extern "win64" fn imd_get_nested_class_props(
    this: *mut InternalMdObj,
    tk_nested: u32,
    ptk_enclosing: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_opt_u32(ptk_enclosing, 0) != S_OK {
        return E_POINTER;
    }
    let rid = tk_nested & 0x00FF_FFFF;
    let d = &(*this).inner.data;
    for row in &d.nested_classes {
        if row.nested_rid == rid {
            let _ = write_opt_u32(ptk_enclosing, 0x0200_0000 | row.enclosing_rid);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 42: ULONG GetCountNestedClasses(mdTypeDef tkEnclosingClass)
// Verified ULONG direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_count_nested_classes(
    this: *mut InternalMdObj,
    tk_enclosing: u32,
) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rid = tk_enclosing & 0x00FF_FFFF;
    (*this).inner.data.as_ref()
        .nested_classes
        .iter()
        .filter(|r| r.enclosing_rid == rid)
        .count() as u32
}

// Slot 43: ULONG GetNestedClasses(mdTypeDef tkEnclosingClass, mdTypeDef *rNestedClasses, ULONG ulNestedClasses)
// Verified ULONG direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_nested_classes(
    this: *mut InternalMdObj,
    tk_enclosing: u32,
    r_nested: *mut u32,
    ul_nested: u32,
) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rid = tk_enclosing & 0x00FF_FFFF;
    let mut count = 0u32;
    for row in &(*this).inner.data.as_ref().nested_classes {
        if row.enclosing_rid == rid {
            if !r_nested.is_null() && count < ul_nested {
                let dst = r_nested.add(count as usize);
                if inaccessible(dst as usize, size_of::<u32>(), true).is_none() {
                    dst.write_unaligned(0x0200_0000 | row.nested_rid);
                }
            }
            count += 1;
        }
    }
    count
}

// Slot 44: HRESULT GetModuleRefProps(mdModuleRef mur, LPCSTR *pszName)
unsafe extern "win64" fn imd_get_module_ref_props(
    this: *mut InternalMdObj,
    mur: u32,
    psz_name: *mut LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if psz_name.is_null() || inaccessible(psz_name as usize, size_of::<LPCSTR>(), true).is_some() {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let Some(&name_idx) = (mur & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.module_refs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    psz_name.write_unaligned(d.string_ptr(name_idx));
    S_OK
}

// Slot 45: PCCOR_SIGNATURE GetSigOfMethodDef(mdMethodDef tkMethodDef, ULONG *pcbSigBlob)
// Verified PCCOR_SIGNATURE direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_sig_of_method_def(
    this: *mut InternalMdObj,
    md: u32,
    pcb_sig: *mut u32,
) -> *const u8 {
    if this.is_null() {
        let _ = write_opt_u32(pcb_sig, 0);
        return null();
    }
    let d = &(*this).inner.data;
    let (ptr, len) = (md & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.method_defs.get(i as usize))
        .and_then(|r| d.blob_slice(r.signature))
        .map_or((null(), 0), |(_, p, l)| (p, l));
    let _ = write_opt_u32(pcb_sig, len);
    ptr
}

// Slot 46: PCCOR_SIGNATURE GetSigOfFieldDef(mdFieldDef tkFieldDef, ULONG *pcbSigBlob)
// Verified PCCOR_SIGNATURE direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_sig_of_field_def(
    this: *mut InternalMdObj,
    fd: u32,
    pcb_sig: *mut u32,
) -> *const u8 {
    if this.is_null() {
        let _ = write_opt_u32(pcb_sig, 0);
        return null();
    }
    let d = &(*this).inner.data;
    let (ptr, len) = (fd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.fields.get(i as usize))
        .and_then(|r| d.blob_slice(r.signature))
        .map_or((null(), 0), |(_, p, l)| (p, l));
    let _ = write_opt_u32(pcb_sig, len);
    ptr
}

// Slot 47: PCCOR_SIGNATURE GetSigFromToken(mdToken tk, ULONG *pcbSig)
// Verified PCCOR_SIGNATURE direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_sig_from_token(
    this: *mut InternalMdObj,
    tk: u32,
    pcb_sig: *mut u32,
) -> *const u8 {
    if this.is_null() {
        let _ = write_opt_u32(pcb_sig, 0);
        return null();
    }
    let d = &(*this).inner.data;
    let blob_idx = match tk >> 24 {
        0x04 => (tk & 0x00FF_FFFF)
            .checked_sub(1)
            .and_then(|i| d.fields.get(i as usize))
            .map(|r| r.signature),
        0x06 => (tk & 0x00FF_FFFF)
            .checked_sub(1)
            .and_then(|i| d.method_defs.get(i as usize))
            .map(|r| r.signature),
        0x11 => (tk & 0x00FF_FFFF)
            .checked_sub(1)
            .and_then(|i| d.stand_alone_sigs.get(i as usize))
            .copied(),
        0x1B => (tk & 0x00FF_FFFF)
            .checked_sub(1)
            .and_then(|i| d.type_specs.get(i as usize))
            .copied(),
        _ => None,
    };
    let (ptr, len) = blob_idx
        .and_then(|b| d.blob_slice(b))
        .map_or((null(), 0), |(_, p, l)| (p, l));
    let _ = write_opt_u32(pcb_sig, len);
    ptr
}

// Slot 48: DWORD GetMethodDefProps(mdMethodDef md)
// Verified DWORD direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_method_def_props(this: *mut InternalMdObj, md: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    (md & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| (*this).inner.data.as_ref().method_defs.get(i as usize))
        .map_or(0, |r| r.flags as u32)
}

// Slot 49: HRESULT GetMethodImplProps(mdToken tk, ULONG *pulCodeRVA, DWORD *pdwImplFlags)
unsafe extern "win64" fn imd_get_method_impl_props(
    this: *mut InternalMdObj,
    tk: u32,
    pul_code_rva: *mut u32,
    pdw_impl_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(row) = (tk & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| (*this).inner.data.as_ref().method_defs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_u32(pul_code_rva, row.rva) != S_OK
        || write_opt_u32(pdw_impl_flags, row.impl_flags as u32) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 50: HRESULT GetFieldRVA(mdFieldDef fd, ULONG *pulCodeRVA)
unsafe extern "win64" fn imd_get_field_rva(
    this: *mut InternalMdObj,
    fd: u32,
    pul_code_rva: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pul_code_rva, 0) != S_OK {
        return E_POINTER;
    }
    let rid = fd & 0x00FF_FFFF;
    for row in &(*this).inner.data.as_ref().field_rvas {
        if row.field_rid == rid {
            pul_code_rva.write_unaligned(row.rva);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 51: DWORD GetFieldDefProps(mdFieldDef fd)
// Verified DWORD direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_field_def_props(this: *mut InternalMdObj, fd: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    (fd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| (*this).inner.data.as_ref().fields.get(i as usize))
        .map_or(0, |r| r.flags as u32)
}

// Slot 52: HRESULT GetDefaultValue(mdToken tk, MDDefaultValue *pDefaultValue)
unsafe extern "win64" fn imd_get_default_value(
    this: *mut InternalMdObj,
    tk: u32,
    p_def: *mut MdDefaultValue,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_def.is_null() || inaccessible(p_def as usize, size_of::<MdDefaultValue>(), true).is_some()
    {
        return E_POINTER;
    }
    let mut out = MdDefaultValue {
        b_type: 0,
        _pad: [0; 7],
        val: 0,
        cb_size: 0,
        _pad2: 0,
    };
    let d = &(*this).inner.data;
    let Some(row) = d.constants.iter().find(|r| r.parent == tk) else {
        p_def.write_unaligned(out);
        return S_FALSE;
    };
    let Some((blob, ptr, len)) = d.blob_slice(row.value) else {
        p_def.write_unaligned(out);
        return CLDB_E_FILE_CORRUPT;
    };
    out.b_type = row.elem_type;
    out.cb_size = len;
    out.val = match row.elem_type {
        0x02 | 0x04 | 0x05 => blob.first().copied().unwrap_or(0) as u64,
        0x03 | 0x06 | 0x07 => {
            if blob.len() >= 2 {
                u16::from_le_bytes([blob[0], blob[1]]) as u64
            } else {
                0
            }
        }
        0x08 | 0x09 | 0x0C => {
            if blob.len() >= 4 {
                u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as u64
            } else {
                0
            }
        }
        0x0A | 0x0B | 0x0D => {
            if blob.len() >= 8 {
                u64::from_le_bytes([
                    blob[0], blob[1], blob[2], blob[3], blob[4], blob[5], blob[6], blob[7],
                ])
            } else {
                0
            }
        }
        0x0E => ptr as u64,
        _ => 0,
    };
    p_def.write_unaligned(out);
    S_OK
}

// Slot 53: HRESULT GetDispIdOfMemberDef(mdToken tk, ULONG *pDispid)
unsafe extern "win64" fn imd_get_dispid_of_member_def(
    this: *mut InternalMdObj,
    tk: u32,
    p_dispid: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(p_dispid, u32::MAX) != S_OK {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let Some((_, row)) =
        d.find_custom_attr_by_name(tk, "System.Runtime.InteropServices.DispIdAttribute")
    else {
        return S_FALSE;
    };
    if let Some((blob, _, _)) = d.blob_slice(row.value) {
        if blob.len() >= 6 {
            let v = u32::from_le_bytes([blob[2], blob[3], blob[4], blob[5]]);
            p_dispid.write_unaligned(v);
            return S_OK;
        }
    }
    S_FALSE
}

// Slot 54: mdToken GetTypeOfInterfaceImpl(mdInterfaceImpl iiImpl)
// Verified mdToken direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_type_of_interface_impl(
    this: *mut InternalMdObj,
    ii_impl: u32,
) -> u32 {
    if this.is_null() {
        return 0;
    }
    (ii_impl & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| (*this).inner.data.as_ref().interface_impls.get(i as usize))
        .map_or(0, |r| r.interface)
}

// Slot 55: HRESULT FindTypeDef(LPCSTR szNamespace, LPCSTR szName, mdToken tkEnclosingClass, mdTypeDef *ptypedef)
unsafe extern "win64" fn imd_find_typedef(
    this: *mut InternalMdObj,
    sz_namespace: LPCSTR,
    sz_name: LPCSTR,
    tk_enclosing: u32,
    ptypedef: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(ptypedef, 0) != S_OK {
        return E_POINTER;
    }
    let want_ns = match read_cstr_opt(sz_namespace) {
        Ok(s) => s.unwrap_or_default(),
        Err(hr) => return hr,
    };
    let want_name = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    let want_enclosing = tk_enclosing & 0x00FF_FFFF;
    for (i, row) in d.type_defs.iter().enumerate() {
        let rid = i as u32 + 1;
        let enclosing = d
            .nested_classes
            .iter()
            .find(|nc| nc.nested_rid == rid)
            .map_or(0, |nc| nc.enclosing_rid);
        if enclosing == want_enclosing
            && d.string_str(row.name) == want_name
            && d.string_str(row.namespace) == want_ns
        {
            ptypedef.write_unaligned(0x0200_0000 | rid);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 56: LPCSTR GetNameAndSigOfMemberRef(mdMemberRef mr, PCCOR_SIGNATURE *ppvSigBlob, ULONG *pcbSigBlob)
// Verified LPCSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_name_and_sig_of_member_ref(
    this: *mut InternalMdObj,
    mr: u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> LPCSTR {
    if this.is_null() {
        let _ = write_opt_sig_ptr(ppv_sig, null());
        let _ = write_opt_u32(pcb_sig, 0);
        return EMPTY_CSTR.as_ptr();
    }
    let d = &(*this).inner.data;
    let Some(row) = (mr & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.member_refs.get(i as usize))
    else {
        let _ = write_opt_sig_ptr(ppv_sig, null());
        let _ = write_opt_u32(pcb_sig, 0);
        return EMPTY_CSTR.as_ptr();
    };
    let (sig_ptr, sig_len) = d
        .blob_slice(row.signature)
        .map_or((null(), 0), |(_, p, l)| (p, l));
    let _ = write_opt_sig_ptr(ppv_sig, sig_ptr);
    let _ = write_opt_u32(pcb_sig, sig_len);
    d.string_ptr(row.name)
}

// Slot 57: mdToken GetParentOfMemberRef(mdMemberRef memberref)
// Verified mdToken direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_parent_of_member_ref(
    this: *mut InternalMdObj,
    mr: u32,
) -> u32 {
    if this.is_null() {
        return 0;
    }
    (mr & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| (*this).inner.data.as_ref().member_refs.get(i as usize))
        .map_or(0, |r| r.class)
}

// Slot 58: LPCSTR GetParamDefProps(mdParamDef paramdef, USHORT *pusSequence, DWORD *pdwAttr)
// Verified LPCSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_param_def_props(
    this: *mut InternalMdObj,
    pd: u32,
    pus_seq: *mut u16,
    pdw_attr: *mut u32,
) -> LPCSTR {
    if this.is_null() {
        let _ = write_opt_u16(pus_seq, 0);
        let _ = write_opt_u32(pdw_attr, 0);
        return EMPTY_CSTR.as_ptr();
    }
    let d = &(*this).inner.data;
    let Some(row) = (pd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.params.get(i as usize))
    else {
        let _ = write_opt_u16(pus_seq, 0);
        let _ = write_opt_u32(pdw_attr, 0);
        return EMPTY_CSTR.as_ptr();
    };
    let _ = write_opt_u16(pus_seq, row.sequence);
    let _ = write_opt_u32(pdw_attr, row.flags as u32);
    d.string_ptr(row.name)
}

// Slot 59: HRESULT GetPropertyInfoForMethodDef(mdMethodDef md, mdProperty *ppd, LPCSTR *pName, ULONG *pSemantic)
unsafe extern "win64" fn imd_get_property_info_for_method_def(
    this: *mut InternalMdObj,
    md: u32,
    ppd: *mut u32,
    p_name: *mut LPCSTR,
    p_semantic: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let md_rid = md & 0x00FF_FFFF;
    let d = &(*this).inner.data;
    for row in &d.method_semantics {
        if row.method_rid == md_rid && (row.association >> 24) == 0x17 {
            let prop_rid = row.association & 0x00FF_FFFF;
            let name_ptr = prop_rid
                .checked_sub(1)
                .and_then(|i| d.properties.get(i as usize))
                .map_or(EMPTY_CSTR.as_ptr(), |p| d.string_ptr(p.name));
            if write_opt_u32(ppd, row.association) != S_OK
                || write_opt_cstr(p_name, name_ptr) != S_OK
                || write_opt_u32(p_semantic, row.semantics as u32) != S_OK
            {
                return E_POINTER;
            }
            return S_OK;
        }
    }
    S_FALSE
}

// Slot 60: HRESULT GetClassPackSize(mdTypeDef td, ULONG *pdwPackSize)
unsafe extern "win64" fn imd_get_class_pack_size(
    this: *mut InternalMdObj,
    td: u32,
    pdw_pack: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pdw_pack, 0) != S_OK {
        return E_POINTER;
    }
    let rid = td & 0x00FF_FFFF;
    for row in &(*this).inner.data.as_ref().class_layouts {
        if row.parent_rid == rid {
            pdw_pack.write_unaligned(row.packing_size as u32);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 61: HRESULT GetClassTotalSize(mdTypeDef td, ULONG *pdwClassSize)
unsafe extern "win64" fn imd_get_class_total_size(
    this: *mut InternalMdObj,
    td: u32,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pdw_size, 0) != S_OK {
        return E_POINTER;
    }
    let rid = td & 0x00FF_FFFF;
    for row in &(*this).inner.data.as_ref().class_layouts {
        if row.parent_rid == rid {
            pdw_size.write_unaligned(row.class_size);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 62: HRESULT GetClassLayoutInit(mdTypeDef td, MD_CLASS_LAYOUT *pLayout)
unsafe extern "win64" fn imd_get_class_layout_init(
    this: *mut InternalMdObj,
    td: u32,
    p_layout: *mut MdClassLayout,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_layout.is_null()
        || inaccessible(p_layout as usize, size_of::<MdClassLayout>(), true).is_some()
    {
        return E_POINTER;
    }
    let (s, e) = (*this).inner.data.as_ref().type_field_range(td & 0x00FF_FFFF);
    p_layout.write_unaligned(MdClassLayout {
        rid_field_cur: s,
        rid_field_end: e,
    });
    S_OK
}

// Slot 63: HRESULT GetClassLayoutNext(MD_CLASS_LAYOUT *pLayout, mdFieldDef *pfd, ULONG *pulOffset)
unsafe extern "win64" fn imd_get_class_layout_next(
    this: *mut InternalMdObj,
    p_layout: *mut MdClassLayout,
    pfd: *mut u32,
    pul_offset: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_layout.is_null()
        || inaccessible(p_layout as usize, size_of::<MdClassLayout>(), true).is_some()
        || pfd.is_null()
        || inaccessible(pfd as usize, size_of::<u32>(), true).is_some()
        || pul_offset.is_null()
        || inaccessible(pul_offset as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    let mut layout = p_layout.read_unaligned();
    let d = &(*this).inner.data;
    while layout.rid_field_cur < layout.rid_field_end {
        let frid = layout.rid_field_cur;
        layout.rid_field_cur += 1;
        if let Some(fl) = d.field_layouts.iter().find(|r| r.field_rid == frid) {
            p_layout.write_unaligned(layout);
            pfd.write_unaligned(0x0400_0000 | frid);
            pul_offset.write_unaligned(fl.offset);
            return S_OK;
        }
    }
    p_layout.write_unaligned(layout);
    pfd.write_unaligned(0);
    pul_offset.write_unaligned(0);
    S_FALSE
}

// Slot 64: HRESULT GetFieldMarshal(mdFieldDef fd, PCCOR_SIGNATURE *pSigNativeType, ULONG *pcbNativeType)
unsafe extern "win64" fn imd_get_field_marshal(
    this: *mut InternalMdObj,
    fd: u32,
    p_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_opt_sig_ptr(p_sig, null()) != S_OK || write_opt_u32(pcb_sig, 0) != S_OK {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let Some(row) = d.field_marshals.iter().find(|r| r.parent == fd) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let Some((_, ptr, len)) = d.blob_slice(row.native_type) else {
        return CLDB_E_FILE_CORRUPT;
    };
    let _ = write_opt_sig_ptr(p_sig, ptr);
    let _ = write_opt_u32(pcb_sig, len);
    S_OK
}

// Slot 65: HRESULT FindProperty(mdTypeDef td, LPCSTR szPropName, mdProperty *pProp)
unsafe extern "win64" fn imd_find_property(
    this: *mut InternalMdObj,
    td: u32,
    sz_name: LPCSTR,
    p_prop: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(p_prop, 0) != S_OK {
        return E_POINTER;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    let (s, e) = d.type_property_range(td & 0x00FF_FFFF);
    for rid in s..e {
        if let Some(prop) = d.properties.get((rid - 1) as usize) {
            if d.string_str(prop.name) == want {
                p_prop.write_unaligned(0x1700_0000 | rid);
                return S_OK;
            }
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 66: HRESULT GetPropertyProps(mdProperty prop, LPCSTR *szProperty, DWORD *pdwPropFlags, PCCOR_SIGNATURE *ppvSig, ULONG *pcbSig)
unsafe extern "win64" fn imd_get_property_props(
    this: *mut InternalMdObj,
    prop: u32,
    sz_prop: *mut LPCSTR,
    pdw_flags: *mut u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (prop & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.properties.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (sig_ptr, sig_len) = d.blob_slice(row.sig).map_or((null(), 0), |(_, p, l)| (p, l));
    if write_opt_cstr(sz_prop, d.string_ptr(row.name)) != S_OK
        || write_opt_u32(pdw_flags, row.flags as u32) != S_OK
        || write_opt_sig_ptr(ppv_sig, sig_ptr) != S_OK
        || write_opt_u32(pcb_sig, sig_len) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 67: HRESULT FindEvent(mdTypeDef td, LPCSTR szEventName, mdEvent *pEvent)
unsafe extern "win64" fn imd_find_event(
    this: *mut InternalMdObj,
    td: u32,
    sz_name: LPCSTR,
    p_event: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(p_event, 0) != S_OK {
        return E_POINTER;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    let (s, e) = d.type_event_range(td & 0x00FF_FFFF);
    for rid in s..e {
        if let Some(ev) = d.events.get((rid - 1) as usize) {
            if d.string_str(ev.name) == want {
                p_event.write_unaligned(0x1400_0000 | rid);
                return S_OK;
            }
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 68: HRESULT GetEventProps(mdEvent ev, LPCSTR *pszEvent, DWORD *pdwEventFlags, mdToken *ptkEventType)
unsafe extern "win64" fn imd_get_event_props(
    this: *mut InternalMdObj,
    ev: u32,
    psz_event: *mut LPCSTR,
    pdw_flags: *mut u32,
    ptk_event_type: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (ev & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.events.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_cstr(psz_event, d.string_ptr(row.name)) != S_OK
        || write_opt_u32(pdw_flags, row.flags as u32) != S_OK
        || write_opt_u32(ptk_event_type, row.event_type) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 69: HRESULT FindAssociate(mdToken evprop, DWORD associate, mdMethodDef *pmd)
unsafe extern "win64" fn imd_find_associate(
    this: *mut InternalMdObj,
    evprop: u32,
    associate: u32,
    pmd: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pmd, 0) != S_OK {
        return E_POINTER;
    }
    for row in &(*this).inner.data.as_ref().method_semantics {
        if row.association == evprop && (row.semantics as u32) == associate {
            pmd.write_unaligned(0x0600_0000 | row.method_rid);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 70: HRESULT EnumAssociateInit(mdToken evprop, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_enum_associate_init(
    this: *mut InternalMdObj,
    evprop: u32,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let indices: Vec<u32> = (*this).inner.data.as_ref()
        .method_semantics
        .iter()
        .enumerate()
        .filter(|(_, r)| r.association == evprop)
        .map(|(i, _)| i as u32)
        .collect();
    write_dyn_enum(this, ph_enum, 0x1800_0000, indices)
}

// Slot 71: HRESULT GetAllAssociates(HENUMInternal *phEnum, ASSOCIATE_RECORD *pAssociateRec, ULONG cAssociateRec)
unsafe extern "win64" fn imd_get_all_associates(
    this: *mut InternalMdObj,
    ph_enum: *mut HEnumInternal,
    p_rec: *mut AssociateRecord,
    c_rec: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let e = match read_henum(ph_enum) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if e.ul_count == 0 {
        return S_OK;
    }
    let take = (e.ul_count as usize).min(c_rec as usize);
    if take > 0
        && (p_rec.is_null()
            || inaccessible(p_rec as usize, take * size_of::<AssociateRecord>(), true).is_some())
    {
        return E_POINTER;
    }
    let map = (*this)
        .inner
        .dyn_enums
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let Some(indices) = map.get(&e.dyn_key()) else {
        return S_OK;
    };
    let d = &(*this).inner.data;
    for (slot_i, &sem_idx) in indices.iter().take(take).enumerate() {
        if let Some(row) = d.method_semantics.get(sem_idx as usize) {
            p_rec.add(slot_i).write_unaligned(AssociateRecord {
                memberdef: 0x0600_0000 | row.method_rid,
                semantics: row.semantics as u32,
            });
        }
    }
    S_OK
}

// Slot 72: HRESULT GetPermissionSetProps(mdPermission pm, DWORD *pdwAction, void const **ppvPermission, ULONG *pcbPermission)
unsafe extern "win64" fn imd_get_permission_set_props(
    this: *mut InternalMdObj,
    pm: u32,
    pdw_action: *mut u32,
    ppv_perm: *mut *const c_void,
    pcb_perm: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (pm & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.decl_securities.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (ptr, len) = d
        .blob_slice(row.permission_set)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    if write_opt_u32(pdw_action, row.action as u32) != S_OK
        || write_opt_const_ptr(ppv_perm, ptr) != S_OK
        || write_opt_u32(pcb_perm, len) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 73: LPCWSTR GetUserString(mdString stk, ULONG *pchString, BOOL *pbIs80Plus)
// Verified LPCWSTR direct return in reference Win64 mscorwks.dll.
unsafe extern "win64" fn imd_get_user_string(
    this: *mut InternalMdObj,
    stk: u32,
    pch_string: *mut u32,
    pb_is_80_plus: *mut BOOL,
) -> LPCWSTR {
    if this.is_null() {
        let _ = write_opt_u32(pch_string, 0);
        if !pb_is_80_plus.is_null() {
            let _ = write_out_bool(pb_is_80_plus, false);
        }
        return null();
    }
    let off = stk & 0x00FF_FFFF;
    let Some((ptr, chars, is_80_plus)) = (*this).inner.data.as_ref().us_entry(off) else {
        let _ = write_opt_u32(pch_string, 0);
        if !pb_is_80_plus.is_null() {
            let _ = write_out_bool(pb_is_80_plus, false);
        }
        return null();
    };
    let _ = write_opt_u32(pch_string, chars);
    if !pb_is_80_plus.is_null() {
        let _ = write_out_bool(pb_is_80_plus, is_80_plus);
    }
    ptr
}

// Slot 74: HRESULT GetPinvokeMap(mdToken tk, DWORD *pdwMappingFlags, LPCSTR *pszImportName, mdModuleRef *pmrImportDLL)
unsafe extern "win64" fn imd_get_pinvoke_map(
    this: *mut InternalMdObj,
    tk: u32,
    pdw_flags: *mut u32,
    psz_import_name: *mut LPCSTR,
    pmr_import_dll: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = d.impl_maps.iter().find(|r| r.member_forwarded == tk) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_u32(pdw_flags, row.mapping_flags as u32) != S_OK
        || write_opt_cstr(psz_import_name, d.string_ptr(row.import_name)) != S_OK
        || write_opt_u32(pmr_import_dll, 0x1A00_0000 | row.import_scope_rid) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 75: HRESULT ConvertTextSigToComSig(...) — MDInternalRO returns E_NOTIMPL.
unsafe extern "win64" fn imd_convert_text_sig_to_com_sig(
    _this: *mut InternalMdObj,
    _f_create: BOOL,
    _p_sig: LPCSTR,
    _pqb_new_sig: *mut c_void,
    _pcb_count: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe fn write_asm_meta_internal(
    d: &InternalMdData,
    row: &MdAssemblyRow,
    p_meta: *mut AssemblyMetaDataInternal,
) -> HRESULT {
    if p_meta.is_null() {
        return S_OK;
    }
    if inaccessible(p_meta as usize, size_of::<AssemblyMetaDataInternal>(), true).is_some() {
        return E_POINTER;
    }
    let mut cur = p_meta.read_unaligned();
    cur.major = row.version[0];
    cur.minor = row.version[1];
    cur.build = row.version[2];
    cur.revision = row.version[3];
    cur.sz_locale = d.string_ptr(row.culture);
    cur.ul_processor = 0;
    cur.ul_os = 0;
    p_meta.write_unaligned(cur);
    S_OK
}

// Slot 76: HRESULT GetAssemblyProps(mda, ppbPublicKey, pcbPublicKey, pulHashAlgId, pszName, pMetaData, pdwAssemblyFlags)
unsafe extern "win64" fn imd_get_assembly_props(
    this: *mut InternalMdObj,
    mda: u32,
    ppb_pk: *mut *const c_void,
    pcb_pk: *mut u32,
    pul_hash_alg: *mut u32,
    psz_name: *mut LPCSTR,
    p_meta: *mut AssemblyMetaDataInternal,
    pdw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (mda & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.assemblies.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (pk_ptr, pk_len) = d
        .blob_slice(row.public_key)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    if write_opt_const_ptr(ppb_pk, pk_ptr) != S_OK
        || write_opt_u32(pcb_pk, pk_len) != S_OK
        || write_opt_u32(pul_hash_alg, row.hash_alg) != S_OK
        || write_opt_cstr(psz_name, d.string_ptr(row.name)) != S_OK
        || write_asm_meta_internal(d, row, p_meta) != S_OK
        || write_opt_u32(pdw_flags, row.flags | u32::from(pk_len != 0)) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 77: HRESULT GetAssemblyRefProps(mdar, ppbPK, pcbPK, pszName, pMetaData, ppbHash, pcbHash, pdwFlags)
unsafe extern "win64" fn imd_get_assembly_ref_props(
    this: *mut InternalMdObj,
    mdar: u32,
    ppb_pk: *mut *const c_void,
    pcb_pk: *mut u32,
    psz_name: *mut LPCSTR,
    p_meta: *mut AssemblyMetaDataInternal,
    ppb_hash: *mut *const c_void,
    pcb_hash: *mut u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (mdar & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.assembly_refs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (pk_ptr, pk_len) = d
        .blob_slice(row.public_key)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    let (h_ptr, h_len) = d
        .blob_slice(row.hash_value)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    if write_opt_const_ptr(ppb_pk, pk_ptr) != S_OK
        || write_opt_u32(pcb_pk, pk_len) != S_OK
        || write_opt_cstr(psz_name, d.string_ptr(row.name)) != S_OK
        || write_asm_meta_internal(d, row, p_meta) != S_OK
        || write_opt_const_ptr(ppb_hash, h_ptr) != S_OK
        || write_opt_u32(pcb_hash, h_len) != S_OK
        || write_opt_u32(pdw_flags, row.flags) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 78: HRESULT GetFileProps(mdf, pszName, ppbHashValue, pcbHashValue, pdwFileFlags)
unsafe extern "win64" fn imd_get_file_props(
    this: *mut InternalMdObj,
    mdf: u32,
    psz_name: *mut LPCSTR,
    ppb_hash: *mut *const c_void,
    pcb_hash: *mut u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (mdf & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.files.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (h_ptr, h_len) = d
        .blob_slice(row.hash_value)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    if write_opt_cstr(psz_name, d.string_ptr(row.name)) != S_OK
        || write_opt_const_ptr(ppb_hash, h_ptr) != S_OK
        || write_opt_u32(pcb_hash, h_len) != S_OK
        || write_opt_u32(pdw_flags, row.flags) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 79: HRESULT GetExportedTypeProps(mdct, pszNamespace, pszName, ptkImplementation, ptkTypeDef, pdwFlags)
unsafe extern "win64" fn imd_get_exported_type_props(
    this: *mut InternalMdObj,
    mdct: u32,
    psz_ns: *mut LPCSTR,
    psz_name: *mut LPCSTR,
    ptk_impl: *mut u32,
    ptk_td: *mut u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (mdct & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.exported_types.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_cstr(psz_ns, d.string_ptr(row.namespace)) != S_OK
        || write_opt_cstr(psz_name, d.string_ptr(row.name)) != S_OK
        || write_opt_u32(ptk_impl, row.implementation) != S_OK
        || write_opt_u32(ptk_td, row.type_def_id) != S_OK
        || write_opt_u32(pdw_flags, row.flags) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 80: HRESULT GetManifestResourceProps(mdmr, pszName, ptkImplementation, pdwOffset, pdwFlags)
unsafe extern "win64" fn imd_get_manifest_resource_props(
    this: *mut InternalMdObj,
    mdmr: u32,
    psz_name: *mut LPCSTR,
    ptk_impl: *mut u32,
    pdw_offset: *mut u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (mdmr & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.manifest_resources.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_cstr(psz_name, d.string_ptr(row.name)) != S_OK
        || write_opt_u32(ptk_impl, row.implementation) != S_OK
        || write_opt_u32(pdw_offset, row.offset) != S_OK
        || write_opt_u32(pdw_flags, row.flags) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 81: HRESULT FindExportedTypeByName(LPCSTR szNamespace, LPCSTR szName, mdExportedType tkEnclosing, mdExportedType *pmct)
unsafe extern "win64" fn imd_find_exported_type_by_name(
    this: *mut InternalMdObj,
    sz_ns: LPCSTR,
    sz_name: LPCSTR,
    tk_enclosing: u32,
    pmct: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pmct, 0) != S_OK {
        return E_POINTER;
    }
    let want_ns = match read_cstr_opt(sz_ns) {
        Ok(s) => s.unwrap_or_default(),
        Err(hr) => return hr,
    };
    let want_name = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    for (i, row) in d.exported_types.iter().enumerate() {
        let parent = if (row.implementation >> 24) == 0x27 {
            row.implementation
        } else {
            0
        };
        if parent == tk_enclosing
            && d.string_str(row.name) == want_name
            && d.string_str(row.namespace) == want_ns
        {
            pmct.write_unaligned(0x2700_0000 | (i as u32 + 1));
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 82: HRESULT FindManifestResourceByName(LPCSTR szName, mdManifestResource *pmmr)
unsafe extern "win64" fn imd_find_manifest_resource_by_name(
    this: *mut InternalMdObj,
    sz_name: LPCSTR,
    pmmr: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pmmr, 0) != S_OK {
        return E_POINTER;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    for (i, row) in d.manifest_resources.iter().enumerate() {
        if d.string_str(row.name) == want {
            pmmr.write_unaligned(0x2800_0000 | (i as u32 + 1));
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 83: HRESULT GetAssemblyFromScope(mdAssembly *ptkAssembly)
unsafe extern "win64" fn imd_get_assembly_from_scope(
    this: *mut InternalMdObj,
    ptk_assembly: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(ptk_assembly, 0) != S_OK {
        return E_POINTER;
    }
    if (*this).inner.data.as_ref().table_counts[md_table::ASSEMBLY as usize] == 0 {
        return CLDB_E_RECORD_NOTFOUND;
    }
    ptk_assembly.write_unaligned(0x2000_0001);
    S_OK
}

// Slot 84: HRESULT GetCustomAttributeByName(mdToken tkObj, LPCUTF8 szName, const void **ppData, ULONG *pcbData)
unsafe extern "win64" fn imd_get_custom_attribute_by_name(
    this: *mut InternalMdObj,
    tk_obj: u32,
    sz_name: LPCSTR,
    pp_data: *mut *const c_void,
    pcb_data: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_opt_const_ptr(pp_data, null()) != S_OK || write_opt_u32(pcb_data, 0) != S_OK {
        return E_POINTER;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    let Some((_, row)) = d.find_custom_attr_by_name(tk_obj, &want) else {
        return S_FALSE;
    };
    let (ptr, len) = d
        .blob_slice(row.value)
        .map_or((null(), 0), |(_, p, l)| (p.cast::<c_void>(), l));
    let _ = write_opt_const_ptr(pp_data, ptr);
    let _ = write_opt_u32(pcb_data, len);
    S_OK
}

// Slot 85: HRESULT GetTypeSpecFromToken(mdTypeSpec typespec, PCCOR_SIGNATURE *ppvSig, ULONG *pcbSig)
unsafe extern "win64" fn imd_get_type_spec_from_token(
    this: *mut InternalMdObj,
    ts: u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(&sig_idx) = (ts & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_specs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let Some((_, ptr, len)) = d.blob_slice(sig_idx) else {
        return CLDB_E_FILE_CORRUPT;
    };
    if write_opt_sig_ptr(ppv_sig, ptr) != S_OK || write_opt_u32(pcb_sig, len) != S_OK {
        return E_POINTER;
    }
    S_OK
}

// Slot 86: HRESULT SetUserContextData(IUnknown *pIUnk) — MDInternalRO returns E_NOTIMPL.
unsafe extern "win64" fn imd_set_user_context_data(
    _this: *mut InternalMdObj,
    _p_unk: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

// Slot 87: BOOL IsValidToken(mdToken tk)
unsafe extern "win64" fn imd_is_valid_token(this: *mut InternalMdObj, tk: u32) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if (*this).inner.data.as_ref().is_valid_token(tk) {
        TRUE
    } else {
        FALSE
    }
}

// Slot 88: HRESULT TranslateSigWithScope(...) — requires internal C++ CQuickBytes/IMetaDataEmit.
unsafe extern "win64" fn imd_translate_sig_with_scope(
    _this: *mut InternalMdObj,
    _p_asm_imp: *mut c_void,
    _pb_hash: *const c_void,
    _cb_hash: u32,
    _pb_sig: *const u8,
    _cb_sig: u32,
    _p_asm_emit: *mut c_void,
    _p_emit: *mut c_void,
    _pqk_sig: *mut c_void,
    _pcb_sig: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

// Slot 89: IMetaModelCommon* GetMetaModelCommon() — non-COM internal C++ pointer.
unsafe extern "win64" fn imd_get_meta_model_common(_this: *mut InternalMdObj) -> *mut c_void {
    null_mut()
}

// Slot 90: IUnknown* GetCachedPublicInterface(BOOL fWithLock) — MDInternalRO returns NULL.
unsafe extern "win64" fn imd_get_cached_public_interface(
    _this: *mut InternalMdObj,
    _f_with_lock: BOOL,
) -> *mut c_void {
    null_mut()
}

// Slot 91: HRESULT SetCachedPublicInterface(IUnknown *pUnk) — MDInternalRO returns E_FAIL.
unsafe extern "win64" fn imd_set_cached_public_interface(
    _this: *mut InternalMdObj,
    _p_unk: *mut c_void,
) -> HRESULT {
    E_FAIL
}

// Slot 92: UTSemReadWrite* GetReaderWriterLock() — MDInternalRO returns NULL.
unsafe extern "win64" fn imd_get_reader_writer_lock(_this: *mut InternalMdObj) -> *mut c_void {
    null_mut()
}

// Slot 93: HRESULT SetReaderWriterLock(UTSemReadWrite *pSem) — MDInternalRO returns S_OK.
unsafe extern "win64" fn imd_set_reader_writer_lock(
    _this: *mut InternalMdObj,
    _p_sem: *mut c_void,
) -> HRESULT {
    S_OK
}

// Slot 94: mdModule GetModuleFromScope() — returns TokenFromRid(1, mdtModule) = 0x00000001.
unsafe extern "win64" fn imd_get_module_from_scope(_this: *mut InternalMdObj) -> u32 {
    0x0000_0001
}

// Slot 95: HRESULT FindMethodDefUsingCompare(td, szName, pvSig, cbSig, pSignatureCompare, pSignatureArgs, pmd)
unsafe extern "win64" fn imd_find_method_def_using_compare(
    this: *mut InternalMdObj,
    classdef: u32,
    sz_name: LPCSTR,
    pv_sig: *const u8,
    cb_sig: u32,
    p_cmp: *const c_void,
    p_args: *mut c_void,
    pmd: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pmd, 0) != S_OK {
        return E_POINTER;
    }
    let want_name = match read_cstr_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let want_sig = if !pv_sig.is_null() && cb_sig > 0 {
        if !guest_io_accessible(pv_sig as usize, cb_sig as usize, false) {
            return E_POINTER;
        }
        let mut buf = vec![0u8; cb_sig as usize];
        if read_guest_io_bytes(pv_sig, &mut buf).is_err() {
            return E_POINTER;
        }
        Some(buf)
    } else {
        None
    };
    let d = &(*this).inner.data;
    let td_rid = if classdef == 0 {
        1
    } else if (classdef >> 24) == 0x02 {
        classdef & 0x00FF_FFFF
    } else {
        return E_INVALIDARG;
    };
    let (s, e) = d.type_method_range(td_rid);
    for rid in s..e {
        let Some(row) = d.method_defs.get((rid - 1) as usize) else {
            continue;
        };
        if d.string_str(row.name) != want_name {
            continue;
        }
        if let Some(ref expected) = want_sig {
            let Some((cand, cand_ptr, cand_len)) = d.blob_slice(row.signature) else {
                continue;
            };
            let matched = if !p_cmp.is_null() {
                crate::call_guest8(
                    p_cmp as usize,
                    cand_ptr as u64,
                    cand_len as u64,
                    pv_sig as u64,
                    cb_sig as u64,
                    p_args as u64,
                    0,
                    0,
                    0,
                ) as i32
                    != 0
            } else {
                cand == expected.as_slice()
            };
            if !matched {
                continue;
            }
        }
        pmd.write_unaligned(0x0600_0000 | rid);
        return S_OK;
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 96: HRESULT GetFieldOffset(mdFieldDef fd, ULONG *pulOffset)
unsafe extern "win64" fn imd_get_field_offset(
    this: *mut InternalMdObj,
    fd: u32,
    pul_offset: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(pul_offset, 0) != S_OK {
        return E_POINTER;
    }
    let rid = fd & 0x00FF_FFFF;
    for row in &(*this).inner.data.as_ref().field_layouts {
        if row.field_rid == rid {
            pul_offset.write_unaligned(row.offset);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

// Slot 97: HRESULT GetMethodSpecProps(mdMethodSpec ms, mdToken *tkParent, PCCOR_SIGNATURE *ppvSigBlob, ULONG *pcbSigBlob)
unsafe extern "win64" fn imd_get_method_spec_props(
    this: *mut InternalMdObj,
    ms: u32,
    ptk_parent: *mut u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (ms & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.method_specs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let (ptr, len) = d
        .blob_slice(row.instantiation)
        .map_or((null(), 0), |(_, p, l)| (p, l));
    if write_opt_u32(ptk_parent, row.method) != S_OK
        || write_opt_sig_ptr(ppv_sig, ptr) != S_OK
        || write_opt_u32(pcb_sig, len) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 98: HRESULT GetTableInfoWithIndex(ULONG index, void **pTable, void **pTableSize)
// Verified in reference Win64 mscorwks.dll: 0..44 = tables, 45 = #Strings, 46 = #Blob, 47 = #GUID, 48 = #US.
unsafe extern "win64" fn imd_get_table_info_with_index(
    this: *mut InternalMdObj,
    index: u32,
    p_table: *mut *const c_void,
    p_table_size: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_table.is_null()
        || p_table_size.is_null()
        || inaccessible(p_table as usize, size_of::<*const c_void>(), true).is_some()
        || inaccessible(p_table_size as usize, size_of::<usize>(), true).is_some()
    {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let (ptr, len) = match index {
        0..=44 => {
            let (off, sz) = d.table_spans[index as usize];
            if sz == 0 || off + sz > d.tables_raw.len() {
                (null(), 0)
            } else {
                (d.tables_raw.as_ptr().add(off).cast::<c_void>(), sz)
            }
        }
        45 => (d.strings_heap.as_ptr().cast::<c_void>(), d.strings_raw_len),
        46 => (d.blob_heap.as_ptr().cast::<c_void>(), d.blob_heap.len()),
        47 => (
            if d.guid_heap.is_empty() {
                null()
            } else {
                d.guid_heap.as_ptr().cast::<c_void>()
            },
            d.guid_heap.len(),
        ),
        48 => (d.us_heap.as_ptr().cast::<c_void>(), d.us_heap.len()),
        _ => return E_INVALIDARG,
    };
    p_table.write_unaligned(ptr);
    p_table_size.write_unaligned(len);
    S_OK
}

// Slot 99: HRESULT ApplyEditAndContinue(void *pDeltaMD, ULONG cbDeltaMD, IMDInternalImport **ppv)
unsafe extern "win64" fn imd_apply_edit_and_continue(
    _this: *mut InternalMdObj,
    _p_delta: *const c_void,
    _cb_delta: u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !ppv.is_null() {
        let _ = write_out_ptr(ppv, null_mut());
    }
    E_NOTIMPL
}

// Slot 100: HRESULT GetGenericParamProps(rd, pulSequence, pdwAttr, ptOwner, reserved, szName)
unsafe extern "win64" fn imd_get_generic_param_props(
    this: *mut InternalMdObj,
    rd: u32,
    pul_seq: *mut u32,
    pdw_attr: *mut u32,
    pt_owner: *mut u32,
    reserved: *mut u32,
    sz_name: *mut LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (rd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.generic_params.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_u32(pul_seq, row.number as u32) != S_OK
        || write_opt_u32(pdw_attr, row.flags as u32) != S_OK
        || write_opt_u32(pt_owner, row.owner) != S_OK
        || write_opt_u32(reserved, 0) != S_OK
        || write_opt_cstr(sz_name, d.string_ptr(row.name)) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 101: HRESULT GetGenericParamConstraintProps(rd, ptGenericParam, ptkConstraintType)
unsafe extern "win64" fn imd_get_generic_param_constraint_props(
    this: *mut InternalMdObj,
    rd: u32,
    pt_gp: *mut u32,
    ptk_constraint: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let Some(row) = (rd & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.generic_param_constraints.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if write_opt_u32(pt_gp, 0x2A00_0000 | row.owner_rid) != S_OK
        || write_opt_u32(ptk_constraint, row.constraint) != S_OK
    {
        return E_POINTER;
    }
    S_OK
}

// Slot 102: HRESULT GetVersionString(LPCSTR *pVer)
unsafe extern "win64" fn imd_get_version_string(
    this: *mut InternalMdObj,
    p_ver: *mut LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_ver.is_null() || inaccessible(p_ver as usize, size_of::<LPCSTR>(), true).is_some() {
        return E_POINTER;
    }
    p_ver.write_unaligned((*this).inner.data.as_ref().version_string_z.as_ptr());
    S_OK
}

// Slot 103: HRESULT SafeAndSlowEnumCustomAttributeByNameInit(mdToken tkParent, LPCSTR szName, HENUMInternal *phEnum)
unsafe extern "win64" fn imd_safe_and_slow_enum_ca_by_name_init(
    this: *mut InternalMdObj,
    tk_parent: u32,
    _sz_name: LPCSTR,
    ph_enum: *mut HEnumInternal,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let d = &(*this).inner.data;
    let has_any = d.custom_attrs.iter().any(|r| r.parent == tk_parent);
    let mut e = HEnumInternal::zeroed();
    e.tk_kind = 0x0C00_0000;
    e.enum_type = MD_ENUM_CUSTOM;
    if has_any {
        e.ul_start = 1;
        e.ul_cur = 1;
        e.ul_end = d.custom_attrs.len() as u32 + 1;
    }
    let hr = write_henum(ph_enum, e);
    if hr < 0 {
        hr
    } else if has_any {
        S_OK
    } else {
        S_FALSE
    }
}

// Slot 104: HRESULT SafeAndSlowEnumCustomAttributeByNameNext(mdToken tkParent, LPCSTR szName, HENUMInternal *phEnum, mdCustomAttribute *mdAttribute)
unsafe extern "win64" fn imd_safe_and_slow_enum_ca_by_name_next(
    this: *mut InternalMdObj,
    tk_parent: u32,
    sz_name: LPCSTR,
    ph_enum: *mut HEnumInternal,
    md_attr: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut e = match read_henum(ph_enum) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if write_out_u32(md_attr, 0) != S_OK {
        return E_POINTER;
    }
    let want = match read_cstr_opt(sz_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let d = &(*this).inner.data;
    while e.ul_cur < e.ul_end {
        let rid = e.ul_cur;
        e.ul_cur += 1;
        if let Some(row) = d.custom_attrs.get((rid - 1) as usize) {
            if row.parent == tk_parent {
                let name_ok = match want.as_deref() {
                    None | Some("") => true,
                    Some(n) => d.custom_attr_type_full_name(row.attr_type).as_deref() == Some(n),
                };
                if name_ok {
                    let _ = write_henum(ph_enum, e);
                    md_attr.write_unaligned(0x0C00_0000 | rid);
                    return S_OK;
                }
            }
        }
    }
    let _ = write_henum(ph_enum, e);
    S_FALSE
}

// Slot 105: HRESULT GetTypeDefRefTokenInTypeSpec(mdTypeSpec tkTypeSpec, mdToken *tkEnclosedToken)
unsafe extern "win64" fn imd_get_typedef_ref_token_in_typespec(
    this: *mut InternalMdObj,
    tk_ts: u32,
    tk_enclosed: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if write_out_u32(tk_enclosed, 0) != S_OK {
        return E_POINTER;
    }
    let d = &(*this).inner.data;
    let Some(&sig_idx) = (tk_ts & 0x00FF_FFFF)
        .checked_sub(1)
        .and_then(|i| d.type_specs.get(i as usize))
    else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let Some((blob, _, _)) = d.blob_slice(sig_idx) else {
        return CLDB_E_FILE_CORRUPT;
    };
    let mut pos = 0usize;
    while pos < blob.len() {
        let et = blob[pos];
        pos += 1;
        match et {
            // CMOD_REQD / CMOD_OPT followed by compressed TypeDefOrRef coded token
            0x1F | 0x20 => {
                if read_compressed_uint(blob, &mut pos).is_none() {
                    return S_FALSE;
                }
            }
            // PINNED / GENERICINST prefix -> step into inner type
            0x45 | 0x15 => {}
            // VALUETYPE / CLASS followed by compressed TypeDefOrRef coded token
            0x11 | 0x12 => {
                let Some(coded) = read_compressed_uint(blob, &mut pos) else {
                    return S_FALSE;
                };
                let tok = decode_type_def_or_ref_coded(coded);
                let tbl = tok >> 24;
                if tbl == 0x01 || tbl == 0x02 {
                    tk_enclosed.write_unaligned(tok);
                    return S_OK;
                }
                return S_FALSE;
            }
            _ => return S_FALSE,
        }
    }
    S_FALSE
}

// Slot 106: DWORD GetMetadataStreamVersion()
unsafe extern "win64" fn imd_get_metadata_stream_version(this: *mut InternalMdObj) -> u32 {
    if this.is_null() {
        0
    } else {
        (*this).inner.data.as_ref().stream_version
    }
}

fn internal_md_vtable() -> *const usize {
    static VT: OnceLock<[usize; 107]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            imd_qi as *const () as usize,                                  // 0
            imd_addref as *const () as usize,                              // 1
            imd_release as *const () as usize,                             // 2
            imd_get_count_with_token_kind as *const () as usize,           // 3
            imd_enum_typedef_init as *const () as usize,                   // 4
            imd_enum_get_count as *const () as usize,                      // 5
            imd_enum_reset as *const () as usize,                          // 6
            imd_enum_typedef_next as *const () as usize,                   // 7
            imd_enum_close as *const () as usize,                          // 8
            imd_enum_method_impl_init as *const () as usize,               // 9
            imd_enum_method_impl_get_count as *const () as usize,          // 10
            imd_enum_method_impl_reset as *const () as usize,              // 11
            imd_enum_method_impl_next as *const () as usize,               // 12
            imd_enum_method_impl_close as *const () as usize,              // 13
            imd_enum_global_functions_init as *const () as usize,          // 14
            imd_enum_global_fields_init as *const () as usize,             // 15
            imd_enum_init as *const () as usize,                           // 16
            imd_enum_all_init as *const () as usize,                       // 17
            imd_enum_next as *const () as usize,                           // 18
            imd_enum_get_count as *const () as usize,                      // 19
            imd_enum_reset as *const () as usize,                          // 20
            imd_enum_close as *const () as usize,                          // 21
            imd_enum_permission_sets_init as *const () as usize,           // 22
            imd_enum_custom_attribute_by_name_init as *const () as usize,  // 23
            imd_get_parent_token as *const () as usize,                    // 24
            imd_get_custom_attribute_props as *const () as usize,          // 25
            imd_get_custom_attribute_as_blob as *const () as usize,        // 26
            imd_get_scope_props as *const () as usize,                     // 27
            imd_find_method_def as *const () as usize,                     // 28
            imd_find_param_of_method as *const () as usize,                // 29
            imd_get_name_of_typedef as *const () as usize,                 // 30
            imd_get_is_dual_of_typedef as *const () as usize,              // 31
            imd_get_iface_type_of_typedef as *const () as usize,           // 32
            imd_get_name_of_method_def as *const () as usize,              // 33
            imd_get_name_and_sig_of_method_def as *const () as usize,      // 34
            imd_get_name_of_field_def as *const () as usize,               // 35
            imd_get_name_of_typeref as *const () as usize,                 // 36
            imd_get_resolution_scope_of_typeref as *const () as usize,     // 37
            imd_find_typeref_by_name as *const () as usize,                // 38
            imd_get_typedef_props as *const () as usize,                   // 39
            imd_get_item_guid as *const () as usize,                       // 40
            imd_get_nested_class_props as *const () as usize,              // 41
            imd_get_count_nested_classes as *const () as usize,            // 42
            imd_get_nested_classes as *const () as usize,                  // 43
            imd_get_module_ref_props as *const () as usize,                // 44
            imd_get_sig_of_method_def as *const () as usize,               // 45
            imd_get_sig_of_field_def as *const () as usize,                // 46
            imd_get_sig_from_token as *const () as usize,                  // 47
            imd_get_method_def_props as *const () as usize,                // 48
            imd_get_method_impl_props as *const () as usize,               // 49
            imd_get_field_rva as *const () as usize,                       // 50
            imd_get_field_def_props as *const () as usize,                 // 51
            imd_get_default_value as *const () as usize,                   // 52
            imd_get_dispid_of_member_def as *const () as usize,            // 53
            imd_get_type_of_interface_impl as *const () as usize,          // 54
            imd_find_typedef as *const () as usize,                        // 55
            imd_get_name_and_sig_of_member_ref as *const () as usize,      // 56
            imd_get_parent_of_member_ref as *const () as usize,            // 57
            imd_get_param_def_props as *const () as usize,                 // 58
            imd_get_property_info_for_method_def as *const () as usize,    // 59
            imd_get_class_pack_size as *const () as usize,                 // 60
            imd_get_class_total_size as *const () as usize,                // 61
            imd_get_class_layout_init as *const () as usize,               // 62
            imd_get_class_layout_next as *const () as usize,               // 63
            imd_get_field_marshal as *const () as usize,                   // 64
            imd_find_property as *const () as usize,                       // 65
            imd_get_property_props as *const () as usize,                  // 66
            imd_find_event as *const () as usize,                          // 67
            imd_get_event_props as *const () as usize,                     // 68
            imd_find_associate as *const () as usize,                      // 69
            imd_enum_associate_init as *const () as usize,                 // 70
            imd_get_all_associates as *const () as usize,                  // 71
            imd_get_permission_set_props as *const () as usize,            // 72
            imd_get_user_string as *const () as usize,                     // 73
            imd_get_pinvoke_map as *const () as usize,                     // 74
            imd_convert_text_sig_to_com_sig as *const () as usize,         // 75
            imd_get_assembly_props as *const () as usize,                  // 76
            imd_get_assembly_ref_props as *const () as usize,              // 77
            imd_get_file_props as *const () as usize,                      // 78
            imd_get_exported_type_props as *const () as usize,             // 79
            imd_get_manifest_resource_props as *const () as usize,         // 80
            imd_find_exported_type_by_name as *const () as usize,          // 81
            imd_find_manifest_resource_by_name as *const () as usize,      // 82
            imd_get_assembly_from_scope as *const () as usize,             // 83
            imd_get_custom_attribute_by_name as *const () as usize,        // 84
            imd_get_type_spec_from_token as *const () as usize,            // 85
            imd_set_user_context_data as *const () as usize,               // 86
            imd_is_valid_token as *const () as usize,                      // 87
            imd_translate_sig_with_scope as *const () as usize,            // 88
            imd_get_meta_model_common as *const () as usize,               // 89
            imd_get_cached_public_interface as *const () as usize,         // 90
            imd_set_cached_public_interface as *const () as usize,         // 91
            imd_get_reader_writer_lock as *const () as usize,              // 92
            imd_set_reader_writer_lock as *const () as usize,              // 93
            imd_get_module_from_scope as *const () as usize,               // 94
            imd_find_method_def_using_compare as *const () as usize,       // 95
            imd_get_field_offset as *const () as usize,                    // 96
            imd_get_method_spec_props as *const () as usize,               // 97
            imd_get_table_info_with_index as *const () as usize,           // 98
            imd_apply_edit_and_continue as *const () as usize,             // 99
            imd_get_generic_param_props as *const () as usize,             // 100
            imd_get_generic_param_constraint_props as *const () as usize,  // 101
            imd_get_version_string as *const () as usize,                  // 102
            imd_safe_and_slow_enum_ca_by_name_init as *const () as usize,  // 103
            imd_safe_and_slow_enum_ca_by_name_next as *const () as usize,  // 104
            imd_get_typedef_ref_token_in_typespec as *const () as usize,   // 105
            imd_get_metadata_stream_version as *const () as usize,         // 106
        ]
    })
}

fn alloc_internal_md(
    public_scope: OwnedCom,
    data: Arc<InternalMdData>,
) -> *mut c_void {
    let raw = Box::into_raw(Box::new(InternalMdObj {
        vtbl: internal_md_vtable(),
        refs: AtomicU32::new(1),
        inner: InternalMdState {
            public_scope,
            data,
            dyn_enums: Mutex::new(HashMap::new()),
            next_enum_key: AtomicU64::new(1),
        },
    }));
    LIVE_INTERNAL_MD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize);
    raw.cast()
}

/// `STDAPI GetMetaDataInternalInterface(LPVOID pData, ULONG cbData, DWORD flags, REFIID riid, void **ppv)`
pub unsafe extern "win64" fn GetMetaDataInternalInterface(
    data: *const c_void,
    cb_data: u32,
    flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if data.is_null() || cb_data == 0 || (flags & !MD_READ_FLAGS) != 0 {
        return E_INVALIDARG;
    }
    if (cb_data as usize) > MAX_MD_BYTES {
        return E_OUTOFMEMORY;
    }
    if !guest_io_accessible(data as usize, cb_data as usize, false) {
        return E_POINTER;
    }
    let mut bytes = vec![0u8; cb_data as usize];
    if read_guest_io_bytes(data.cast(), &mut bytes).is_err() {
        return E_POINTER;
    }
    let mut pub_raw: *mut c_void = null_mut();
    let hr = open_scope_from_bytes(
        &bytes,
        "<memory>".to_string(),
        &IID_IMetaDataImport,
        &mut pub_raw,
    );
    if hr < 0 || pub_raw.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let pub_scope = OwnedCom(pub_raw);
    if iid != IID_IUnknown && iid != IID_IMDInternalImport {
        return E_NOINTERFACE;
    }
    publish_internal(pub_scope, ppv)
}

unsafe fn publish_internal(scope: OwnedCom, out: *mut *mut c_void) -> HRESULT {
    let data = match InternalMdData::from_scope(scope.as_ptr()) {
        Ok(data) => Arc::new(data),
        Err(hr) => return hr,
    };
    let obj = alloc_internal_md(scope, data);
    let hr = write_out_ptr(out, obj);
    if hr < 0 {
        imd_release(obj.cast());
    }
    hr
}

/// `STDAPI GetMetaDataInternalInterfaceFromPublic(void *pv, REFIID riid, void **ppv)`
pub unsafe extern "win64" fn GetMetaDataInternalInterfaceFromPublic(
    pv: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if pv.is_null() {
        return E_INVALIDARG;
    }
    if iid != IID_IUnknown && iid != IID_IMDInternalImport {
        return E_NOINTERFACE;
    }
    match com_qi_checked(pv, &IID_IMetaDataImport) {
        Ok(scope) => publish_internal(scope, ppv),
        Err(hr) => hr,
    }
}

/// `STDAPI GetMetaDataPublicInterfaceFromInternal(void *pv, REFIID riid, void **ppv)`
pub unsafe extern "win64" fn GetMetaDataPublicInterfaceFromInternal(
    pv: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr(ppv, null_mut()) != S_OK {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if pv.is_null() {
        return E_INVALIDARG;
    }

    // Pin under the live-set lock; never resurrect an object in final Release.
    let canonical = pv.cast::<InternalMdObj>();
    {
        let live = LIVE_INTERNAL_MD.lock().unwrap_or_else(|e| e.into_inner());
        if !live.contains(&(pv as usize)) || (*canonical).refs.fetch_update(
            Ordering::AcqRel, Ordering::Acquire,
            |n| n.checked_add(1).filter(|_| n != 0),
        ).is_err() {
            return E_INVALIDARG;
        }
    }
    let _keep = OwnedCom(pv);
    let pub_ptr = (*canonical).inner.public_scope.as_ptr();
    match com_qi_checked(pub_ptr, &iid) {
        Ok(iface) => {
            let hr = write_out_ptr(ppv, iface.as_ptr());
            if hr == S_OK { iface.into_raw(); }
            hr
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::clr::metadata::test_asm::{TestAsmBuilder, TestMethodBody};
    use crate::misc::mscoree::isolation::GetAppIdAuthority;
    use crate::misc::rometadata::{
        MetaDataGetDispenser, CLSID_CorMetaDataDispenser, IID_IMetaDataDispenser, IID_IMetaDataAssemblyImport,
    };
    use crate::strings::{read_ansi_z, read_wide_z};

    unsafe fn slot(p: *mut c_void, idx: usize) -> usize {
        p.cast::<*const usize>()
            .read_unaligned()
            .add(idx)
            .read_unaligned()
    }

    #[test]
    fn cms_from_xml_and_parse_manifest_and_error_callback() {
        static CB_CALLS: AtomicU32 = AtomicU32::new(0);
        static CB_LINE: AtomicU32 = AtomicU32::new(0);

        #[repr(C)]
        struct TestErrCb {
            #[allow(dead_code)]
            vtbl: *const usize,
        }
        unsafe extern "win64" fn cb_qi(_: *mut c_void, _: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            let _ = write_out_ptr(ppv, null_mut());
            E_NOINTERFACE
        }
        unsafe extern "win64" fn cb_add(_: *mut c_void) -> u32 {
            1
        }
        unsafe extern "win64" fn cb_rel(_: *mut c_void) -> u32 {
            1
        }
        unsafe extern "win64" fn cb_on_error(
            _: *mut c_void,
            line: u32,
            _col: u32,
            _cch: u32,
            hr: HRESULT,
            _host: LPCWSTR,
            _cnt: u32,
            _params: *const LPCWSTR,
        ) -> HRESULT {
            assert_eq!(hr, E_SXS_MANIFEST_PARSE_ERROR);
            CB_CALLS.fetch_add(1, Ordering::SeqCst);
            CB_LINE.store(line, Ordering::SeqCst);
            S_OK
        }
        static CB_VT: OnceLock<[usize; 4]> = OnceLock::new();
        let vt = register_vtable_once(&CB_VT, || {
            [
                cb_qi as *const () as usize,
                cb_add as *const () as usize,
                cb_rel as *const () as usize,
                cb_on_error as *const () as usize,
            ]
        });
        let mut cb = TestErrCb { vtbl: vt };

        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <assemblyIdentity name="DemoApp" version="2.1.0.0" processorArchitecture="amd64" publicKeyToken="0123456789abcdef" language="neutral" />
  <file name="helper.dll" size="4096" hashalg="SHA1" />
  <dependency>
    <dependentAssembly codebase="CoreLib.dll" size="8192">
      <assemblyIdentity name="CoreLib" version="1.5.0.0" publicKeyToken="b77a5c561934e089" processorArchitecture="msil" language="neutral" />
    </dependentAssembly>
  </dependency>
  <entryPoint name="MainEntry">
    <commandLine file="DemoApp.exe" parameters="--run" />
  </entryPoint>
  <trustInfo>
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;

        let root = std::env::temp_dir().join(format!("clr53_cms_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr53_cms_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let manifest_host = root.join("DemoApp.manifest");
        std::fs::write(&manifest_host, xml).unwrap();
        let manifest_guest = to_wide_z(&format!(r"{prefix}\DemoApp.manifest"));

        unsafe {
            // Malformed XML triggers validated IManifestParseErrorCallback::OnError.
            CB_CALLS.store(0, Ordering::SeqCst);
            let bad = b"<assembly>\n<unclosed>";
            let mut cms: *mut c_void = null_mut();
            assert_eq!(
                CreateCMSFromXml(
                    bad.as_ptr(),
                    bad.len() as u32,
                    (&mut cb as *mut TestErrCb).cast(),
                    &IID_ICMS,
                    &mut cms
                ),
                E_SXS_MANIFEST_PARSE_ERROR
            );
            assert!(cms.is_null());
            assert_eq!(CB_CALLS.load(Ordering::SeqCst), 1);
            assert!(CB_LINE.load(Ordering::SeqCst) >= 2);

            // Valid XML via ParseManifestInternal.
            assert_eq!(
                ParseManifestInternal(manifest_guest.as_ptr(), null_mut(), &IID_ICMS, &mut cms),
                S_OK
            );
            assert!(!cms.is_null());

            // Slot 3: get_Identity
            let get_id: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(cms, 3));
            let mut id_obj: *mut c_void = null_mut();
            assert_eq!(get_id(cms, &mut id_obj), S_OK);
            let parsed_id = read_identity_via_com(id_obj, &IID_IDefinitionIdentity).unwrap();
            assert_eq!(parsed_id.get("name"), Some("DemoApp"));
            assert_eq!(parsed_id.get("version"), Some("2.1.0.0"));
            com_call_release(id_obj);

            // Slot 4: get_FileSection + ISectionWithStringKey::Lookup + IFileEntry::get_Size
            let get_fs: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(cms, 4));
            let mut fsec: *mut c_void = null_mut();
            assert_eq!(get_fs(cms, &mut fsec), S_OK);
            let get_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(slot(fsec, 4));
            let mut cnt = 0u32;
            assert_eq!(get_cnt(fsec, &mut cnt), S_OK);
            assert_eq!(cnt, 1);

            let mut str_key: *mut c_void = null_mut();
            assert_eq!(com_call_qi(fsec, &IID_ISectionWithStringKey, &mut str_key), S_OK);
            let lookup: unsafe extern "win64" fn(*mut c_void, LPCWSTR, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(str_key, 3));
            let mut fentry: *mut c_void = null_mut();
            assert_eq!(lookup(str_key, to_wide_z("HELPER.DLL").as_ptr(), &mut fentry), S_OK);
            let get_size: unsafe extern "win64" fn(*mut c_void, *mut u64) -> HRESULT =
                std::mem::transmute(slot(fentry, 13));
            let mut sz = 0u64;
            assert_eq!(get_size(fentry, &mut sz), S_OK);
            assert_eq!(sz, 4096);
            com_call_release(fentry);
            com_call_release(str_key);
            com_call_release(fsec);

            // Slot 14: get_MetadataSectionEntry -> get_RequestedExecutionLevel (slot 20)
            let get_mse: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(cms, 14));
            let mut mse: *mut c_void = null_mut();
            assert_eq!(get_mse(cms, &mut mse), S_OK);
            let get_lvl: unsafe extern "win64" fn(*mut c_void, *mut LPWSTR) -> HRESULT =
                std::mem::transmute(slot(mse, 20));
            let mut lvl_w: LPWSTR = null_mut();
            assert_eq!(get_lvl(mse, &mut lvl_w), S_OK);
            assert_eq!(read_wide_z(lvl_w, 64), "asInvoker");
            CoTaskMemFree(lvl_w.cast());
            com_call_release(mse);

            com_call_release(cms);
        }

        let _ = std::fs::remove_file(manifest_host);
        let _ = std::fs::remove_dir(root);
    }

    #[test]
    fn activation_context_roundtrip_and_queries() {
        unsafe {
            let mut app_auth: *mut c_void = null_mut();
            assert_eq!(GetAppIdAuthority(&mut app_auth), S_OK);
            let text_to_def: unsafe extern "win64" fn(*mut c_void, u32, LPCWSTR, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(app_auth, 3));
            let mut def_appid: *mut c_void = null_mut();
            let app_text = to_wide_z(
                "file:///C:/DemoApps/MyApp/MyApp.application#MyApp, Version=1.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef/MyLib, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089",
            );
            assert_eq!(text_to_def(app_auth, 0, app_text.as_ptr(), &mut def_appid), S_OK);

            #[allow(dead_code)]
            #[repr(C)]
            struct SrcDefAppId {
                size: u32,
                flags: u32,
                app_id: *mut c_void,
            }
            #[allow(dead_code)]
            #[repr(C)]
            struct Src {
                size: u32,
                flags: u32,
                src_type: u32,
                _pad: u32,
                data: *const SrcDefAppId,
            }
            #[allow(dead_code)]
            #[repr(C)]
            struct Params {
                size: u32,
                flags: u32,
                custom_store: LPCWSTR,
                culture: LPCWSTR,
                proc_arch_list: LPCWSTR,
                source: *const Src,
                proc_arch: u16,
                _pad: u16,
                store_type: u32,
            }
            let src_def = SrcDefAppId {
                size: size_of::<SrcDefAppId>() as u32,
                flags: 0,
                app_id: def_appid,
            };
            let src = Src {
                size: size_of::<Src>() as u32,
                flags: 0,
                src_type: ACTCTX_SOURCE_DEFINITION,
                _pad: 0,
                data: &src_def,
            };
            let culture = to_wide_z("en-US");
            let params = Params {
                size: size_of::<Params>() as u32,
                flags: ACTCTX_FLAG_SOURCE | ACTCTX_FLAG_CULTURE_LIST,
                custom_store: null(),
                culture: culture.as_ptr(),
                proc_arch_list: null(),
                source: &src,
                proc_arch: 0,
                _pad: 0,
                store_type: 0,
            };

            let mut act_ctx: *mut c_void = null_mut();
            assert_eq!(
                CreateActContext((&params as *const Params).cast(), &mut act_ctx),
                S_OK
            );
            assert!(!act_ctx.is_null());

            // Slot 10: ApplicationBasePath
            let get_base: unsafe extern "win64" fn(*mut c_void, u32, *mut LPWSTR) -> HRESULT =
                std::mem::transmute(slot(act_ctx, 10));
            let mut base_w: LPWSTR = null_mut();
            assert_eq!(get_base(act_ctx, 0, &mut base_w), S_OK);
            assert_eq!(read_wide_z(base_w, 256), r"C:\DemoApps\MyApp\");
            CoTaskMemFree(base_w.cast());

            // Slot 15: EnumComponents
            let enum_comps: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(slot(act_ctx, 15));
            let mut en: *mut c_void = null_mut();
            assert_eq!(enum_comps(act_ctx, 0, &mut en), S_OK);
            let next_fn: unsafe extern "win64" fn(*mut c_void, usize, *mut *mut c_void, *mut usize) -> HRESULT =
                std::mem::transmute(slot(en, 3));
            let mut comps = [null_mut(); 4];
            let mut got = 0usize;
            assert_eq!(next_fn(en, 4, comps.as_mut_ptr(), &mut got), S_FALSE);
            assert_eq!(got, 2);
            for c in comps.iter().take(got) {
                com_call_release(*c);
            }
            com_call_release(en);

            // Slot 17: SetApplicationRunningState
            let set_state: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(act_ctx, 17));
            let mut disp = 0u32;
            assert_eq!(set_state(act_ctx, 0, 3, &mut disp), S_OK);
            assert_eq!(disp, 5); // RunningFirstTime
            assert_eq!(set_state(act_ctx, 0, 3, &mut disp), S_OK);
            assert_eq!(disp, 1); // NoChange

            com_call_release(act_ctx);
            com_call_release(def_appid);
            com_call_release(app_auth);
        }
    }

    #[test]
    fn history_reader_and_lookup_assembly() {
        let root = std::env::temp_dir().join(format!("clr53_hist_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr53_hist_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let ini_host = root.join("app.ini");
        let ini_content = "[Header]\r\n\
ApplicationName=HistApp\r\n\
ExeModulePath=C:\\HistApp\\HistApp.exe\r\n\
NumSnapshots=1\r\n\
Snapshot_1=1d9a0001.00002020\r\n\
\r\n\
[1d9a0001.00002020]\r\n\
URTVersion=v2.0.50727\r\n\
NumAssemblies=1\r\n\
Asm_1=SampleLib,b77a5c561934e089,neutral,1.0.0.0\r\n\
\r\n\
[1d9a0001.00002020_SampleLib,b77a5c561934e089,neutral,1.0.0.0]\r\n\
VerAppCfg=1.1.0.0\r\n\
VerPubCfg=1.2.0.0\r\n\
VerAdminCfg=1.3.0.0\r\n";
        std::fs::write(&ini_host, ini_content).unwrap();
        let ini_guest = to_wide_z(&format!(r"{prefix}\app.ini"));

        unsafe {
            let mut reader: *mut c_void = null_mut();
            assert_eq!(CreateHistoryReader(ini_guest.as_ptr(), &mut reader), S_OK);
            assert!(!reader.is_null());

            let get_num: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(slot(reader, 6));
            let mut n_act = 0u32;
            assert_eq!(get_num(reader, &mut n_act), S_OK);
            assert_eq!(n_act, 1);

            let get_date: unsafe extern "win64" fn(*mut c_void, u32, *mut FILETIME) -> HRESULT =
                std::mem::transmute(slot(reader, 7));
            let mut ft = FILETIME::default();
            assert_eq!(get_date(reader, 1, &mut ft), S_OK);
            assert_eq!(ft.dwHighDateTime, 0x1d9a_0001);
            assert_eq!(ft.dwLowDateTime, 0x0000_2020);

            let mut hasm: *mut c_void = null_mut();
            assert_eq!(
                LookupHistoryAssembly(
                    ini_guest.as_ptr(),
                    &ft,
                    to_wide_z("SampleLib").as_ptr(),
                    to_wide_z("b77a5c561934e089").as_ptr(),
                    null(),
                    to_wide_z("1.0.0.0").as_ptr(),
                    &mut hasm
                ),
                S_OK
            );
            let get_admin: unsafe extern "win64" fn(*mut c_void, LPWSTR, *mut u32) -> HRESULT =
                std::mem::transmute(slot(hasm, 10));
            let mut buf = [0u16; 32];
            let mut cch = buf.len() as u32;
            assert_eq!(get_admin(hasm, buf.as_mut_ptr(), &mut cch), S_OK);
            assert_eq!(read_wide_z(buf.as_ptr(), 32), "1.3.0.0");

            com_call_release(hasm);
            com_call_release(reader);
        }

        let _ = std::fs::remove_file(ini_host);
        let _ = std::fs::remove_dir(root);
    }

    #[test]
    fn runtime_metadata_internal_public_roundtrip() {
        let asm = TestAsmBuilder::new("BridgeProbe").build();
        unsafe {
            let mut internal: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataInternalInterface(
                    asm.as_ptr().cast(),
                    asm.len() as u32,
                    0,
                    &IID_IMDInternalImport,
                    &mut internal
                ),
                S_OK
            );
            assert!(!internal.is_null());

            let mut asm_imp: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataPublicInterfaceFromInternal(
                    internal,
                    &IID_IMetaDataAssemblyImport,
                    &mut asm_imp
                ),
                S_OK
            );
            assert!(!asm_imp.is_null());

            // Read assembly name via real IMetaDataAssemblyImport::GetAssemblyProps (slot 3).
            let get_props: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const c_void,
                *mut u32,
                *mut u32,
                LPWSTR,
                u32,
                *mut u32,
                *mut c_void,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(asm_imp, 3));
            let mut name_buf = [0u16; 64];
            let mut name_len = 0u32;
            assert_eq!(
                get_props(
                    asm_imp,
                    0x2000_0001,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    name_buf.as_mut_ptr(),
                    64,
                    &mut name_len,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(read_wide_z(name_buf.as_ptr(), 64), "BridgeProbe");

            // Round-trip back from public -> internal -> public.
            let mut internal2: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataInternalInterfaceFromPublic(
                    asm_imp,
                    &IID_IMDInternalImport,
                    &mut internal2
                ),
                S_OK
            );
            let mut imp2: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataPublicInterfaceFromInternal(
                    internal2,
                    &IID_IMetaDataImport,
                    &mut imp2
                ),
                S_OK
            );
            assert!(!imp2.is_null());

            com_call_release(imp2);
            com_call_release(internal2);
            com_call_release(asm_imp);
            com_call_release(internal);
        }
    }

    #[test]
    fn imd_internal_import_queries_counts_enums_and_from_public_scope() {
        let mut b = TestAsmBuilder::new("MetaProbe");
        let mscorlib = b.add_assembly_ref("mscorlib");
        let obj_tr = b.add_type_ref(mscorlib, "System", "Object");
        let ctor_sig = [0x20u8, 0x00, 0x01];
        let ctor_mr = b.add_member_ref_on_typeref(obj_tr, ".ctor", &ctor_sig);
        let td_rid = b.add_type_def("Demo.Ns", "Widget", Some(obj_tr));
        let td_tok = 0x0200_0000 | td_rid;
        let fd_tok = b.add_field(0x0006, "Count", 0x08);
        let get_sig = [0x20u8, 0x00, 0x08];
        let md_tok = b.add_method(
            0x0086,
            0x0000,
            "get_Value",
            &get_sig,
            Some(TestMethodBody::tiny(vec![0x16, 0x2A])),
        );
        let md_rid = md_tok & 0x00FF_FFFF;
        let pinv_sig = [0x00u8, 0x00, 0x08];
        let pinv_tok = b.add_method(0x2016, 0x0080, "GetTick", &pinv_sig, None);
        b.add_pinvoke(pinv_tok & 0x00FF_FFFF, "kernel32.dll", "GetTickCount", 0x0001);
        let prop_sig = [0x28u8, 0x00, 0x08];
        let prop_rid = b.add_property(td_rid, "Value", &prop_sig, Some(md_rid), None);
        let prop_tok = 0x1700_0000 | prop_rid;
        let us_tok = b.add_user_string("HelloMD");
        let sas_tok = b.add_standalone_locals(&[0x08]);
        let asm = b.build();

        unsafe {
            let mut imd: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataInternalInterface(
                    asm.as_ptr().cast(),
                    asm.len() as u32,
                    0,
                    &IID_IMDInternalImport,
                    &mut imd
                ),
                S_OK
            );
            assert!(!imd.is_null());

            // Slot 3: GetCountWithTokenKind (TypeDef excludes global <Module>)
            let get_cnt: unsafe extern "win64" fn(*mut c_void, u32) -> u32 =
                std::mem::transmute(slot(imd, 3));
            assert_eq!(get_cnt(imd, 0x0200_0000), 1);
            assert_eq!(get_cnt(imd, 0x0100_0000), 1);
            assert_eq!(get_cnt(imd, 0x0400_0000), 1);
            assert_eq!(get_cnt(imd, 0x0600_0000), 2);
            assert_eq!(get_cnt(imd, 0x0A00_0000), 1);
            assert_eq!(get_cnt(imd, 0x2000_0000), 1);
            assert_eq!(get_cnt(imd, 0x2300_0000), 1);

            // Slots 4..8: EnumTypeDefInit/GetCount/Reset/Next/Close
            let enum_td_init: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) -> HRESULT =
                std::mem::transmute(slot(imd, 4));
            let enum_td_cnt: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) -> u32 =
                std::mem::transmute(slot(imd, 5));
            let enum_td_reset: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) =
                std::mem::transmute(slot(imd, 6));
            let enum_td_next: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal, *mut u32) -> u8 =
                std::mem::transmute(slot(imd, 7));
            let enum_td_close: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) =
                std::mem::transmute(slot(imd, 8));
            let mut he = HEnumInternal::zeroed();
            assert_eq!(enum_td_init(imd, &mut he), S_OK);
            assert_eq!(enum_td_cnt(imd, &mut he), 1);
            let mut got_td = 0u32;
            assert_eq!(enum_td_next(imd, &mut he, &mut got_td), 1);
            assert_eq!(got_td, td_tok);
            assert_eq!(enum_td_next(imd, &mut he, &mut got_td), 0);
            enum_td_reset(imd, &mut he);
            assert_eq!(enum_td_next(imd, &mut he, &mut got_td), 1);
            assert_eq!(got_td, td_tok);
            enum_td_close(imd, &mut he);

            // Slots 16..21: EnumInit / EnumNext / EnumGetCount / EnumClose on methods
            let enum_init: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut HEnumInternal) -> HRESULT =
                std::mem::transmute(slot(imd, 16));
            let enum_next: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal, *mut u32) -> u8 =
                std::mem::transmute(slot(imd, 18));
            let enum_cnt: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) -> u32 =
                std::mem::transmute(slot(imd, 19));
            let enum_close: unsafe extern "win64" fn(*mut c_void, *mut HEnumInternal) =
                std::mem::transmute(slot(imd, 21));
            let mut hm = HEnumInternal::zeroed();
            assert_eq!(enum_init(imd, 0x0600_0000, td_tok, &mut hm), S_OK);
            assert_eq!(enum_cnt(imd, &mut hm), 2);
            let mut m1 = 0u32;
            let mut m2 = 0u32;
            assert_eq!(enum_next(imd, &mut hm, &mut m1), 1);
            assert_eq!(enum_next(imd, &mut hm, &mut m2), 1);
            assert_eq!(enum_next(imd, &mut hm, &mut m2), 0);
            assert_eq!(m1, md_tok);
            assert_eq!(m2, pinv_tok);
            enum_close(imd, &mut hm);

            // Slot 24: GetParentToken
            let get_parent: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 24));
            let mut par = 0u32;
            assert_eq!(get_parent(imd, md_tok, &mut par), S_OK);
            assert_eq!(par, td_tok);
            assert_eq!(get_parent(imd, fd_tok, &mut par), S_OK);
            assert_eq!(par, td_tok);

            // Slot 27: GetScopeProps
            let get_scope: unsafe extern "win64" fn(*mut c_void, *mut LPCSTR, *mut Guid) -> HRESULT =
                std::mem::transmute(slot(imd, 27));
            let mut mod_name: LPCSTR = null();
            let mut mvid = Guid::ZERO;
            assert_eq!(get_scope(imd, &mut mod_name, &mut mvid), S_OK);
            assert_eq!(read_ansi_z(mod_name, 64), "MetaProbe.dll");

            // Slot 28: FindMethodDef
            let find_md: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                LPCSTR,
                *const u8,
                u32,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 28));
            let mut found_md = 0u32;
            assert_eq!(
                find_md(
                    imd,
                    td_tok,
                    b"get_Value\0".as_ptr(),
                    get_sig.as_ptr(),
                    get_sig.len() as u32,
                    &mut found_md
                ),
                S_OK
            );
            assert_eq!(found_md, md_tok);

            // Slot 30: GetNameOfTypeDef (void, name then namespace)
            let get_td_name: unsafe extern "win64" fn(*mut c_void, u32, *mut LPCSTR, *mut LPCSTR) =
                std::mem::transmute(slot(imd, 30));
            let mut td_n: LPCSTR = null();
            let mut td_ns: LPCSTR = null();
            get_td_name(imd, td_tok, &mut td_n, &mut td_ns);
            assert_eq!(read_ansi_z(td_n, 64), "Widget");
            assert_eq!(read_ansi_z(td_ns, 64), "Demo.Ns");

            // Slot 33 & 34 & 35: GetNameOfMethodDef / GetNameAndSigOfMethodDef / GetNameOfFieldDef
            let get_mname: unsafe extern "win64" fn(*mut c_void, u32) -> LPCSTR =
                std::mem::transmute(slot(imd, 33));
            let get_mname_sig: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const u8,
                *mut u32,
            ) -> LPCSTR = std::mem::transmute(slot(imd, 34));
            let get_fname: unsafe extern "win64" fn(*mut c_void, u32) -> LPCSTR =
                std::mem::transmute(slot(imd, 35));
            assert_eq!(read_ansi_z(get_mname(imd, md_tok), 64), "get_Value");
            let mut msig_p: *const u8 = null();
            let mut msig_l = 0u32;
            let mn2 = get_mname_sig(imd, md_tok, &mut msig_p, &mut msig_l);
            assert_eq!(read_ansi_z(mn2, 64), "get_Value");
            assert_eq!(msig_l, get_sig.len() as u32);
            assert_eq!(std::slice::from_raw_parts(msig_p, msig_l as usize), &get_sig);
            assert_eq!(read_ansi_z(get_fname(imd, fd_tok), 64), "Count");

            // Slot 36 & 37 & 38: TypeRef queries (namespace then name!)
            let get_tr_name: unsafe extern "win64" fn(*mut c_void, u32, *mut LPCSTR, *mut LPCSTR) =
                std::mem::transmute(slot(imd, 36));
            let get_tr_scope: unsafe extern "win64" fn(*mut c_void, u32) -> u32 =
                std::mem::transmute(slot(imd, 37));
            let find_tr: unsafe extern "win64" fn(*mut c_void, LPCSTR, LPCSTR, u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 38));
            let tr_tok = 0x0100_0000 | obj_tr;
            let mut tr_ns: LPCSTR = null();
            let mut tr_n: LPCSTR = null();
            get_tr_name(imd, tr_tok, &mut tr_ns, &mut tr_n);
            assert_eq!(read_ansi_z(tr_ns, 64), "System");
            assert_eq!(read_ansi_z(tr_n, 64), "Object");
            assert_eq!(get_tr_scope(imd, tr_tok), 0x2300_0000 | mscorlib);
            let mut found_tr = 0u32;
            assert_eq!(
                find_tr(
                    imd,
                    b"System\0".as_ptr(),
                    b"Object\0".as_ptr(),
                    0x2300_0000 | mscorlib,
                    &mut found_tr
                ),
                S_OK
            );
            assert_eq!(found_tr, tr_tok);

            // Slot 39 & 55: GetTypeDefProps & FindTypeDef
            let get_td_props: unsafe extern "win64" fn(*mut c_void, u32, *mut u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 39));
            let find_td: unsafe extern "win64" fn(*mut c_void, LPCSTR, LPCSTR, u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 55));
            let mut td_attr = 0u32;
            let mut td_ext = 0u32;
            assert_eq!(get_td_props(imd, td_tok, &mut td_attr, &mut td_ext), S_OK);
            assert_eq!(td_attr, 0x0010_0001);
            assert_eq!(td_ext, tr_tok);
            let mut found_td = 0u32;
            assert_eq!(
                find_td(imd, b"Demo.Ns\0".as_ptr(), b"Widget\0".as_ptr(), 0, &mut found_td),
                S_OK
            );
            assert_eq!(found_td, td_tok);

            // Slots 45..49, 51: Signatures, MethodDefProps, MethodImplProps, FieldDefProps
            let get_msig: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> *const u8 =
                std::mem::transmute(slot(imd, 45));
            let get_fsig: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> *const u8 =
                std::mem::transmute(slot(imd, 46));
            let get_sig_tok: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> *const u8 =
                std::mem::transmute(slot(imd, 47));
            let get_mprops: unsafe extern "win64" fn(*mut c_void, u32) -> u32 =
                std::mem::transmute(slot(imd, 48));
            let get_mimpl: unsafe extern "win64" fn(*mut c_void, u32, *mut u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 49));
            let get_fprops: unsafe extern "win64" fn(*mut c_void, u32) -> u32 =
                std::mem::transmute(slot(imd, 51));
            let mut cb = 0u32;
            assert!(!get_msig(imd, md_tok, &mut cb).is_null() && cb == 3);
            assert!(!get_fsig(imd, fd_tok, &mut cb).is_null() && cb == 2);
            assert!(!get_sig_tok(imd, sas_tok, &mut cb).is_null() && cb == 3);
            assert_eq!(get_mprops(imd, md_tok), 0x0086);
            let mut rva = 0u32;
            let mut impl_f = 0u32;
            assert_eq!(get_mimpl(imd, md_tok, &mut rva, &mut impl_f), S_OK);
            assert!(rva > 0);
            assert_eq!(get_fprops(imd, fd_tok), 0x0006);

            // Slots 56 & 57: MemberRef
            let get_mr: unsafe extern "win64" fn(*mut c_void, u32, *mut *const u8, *mut u32) -> LPCSTR =
                std::mem::transmute(slot(imd, 56));
            let get_mr_par: unsafe extern "win64" fn(*mut c_void, u32) -> u32 =
                std::mem::transmute(slot(imd, 57));
            let mut mr_sig: *const u8 = null();
            let mut mr_len = 0u32;
            assert_eq!(read_ansi_z(get_mr(imd, ctor_mr, &mut mr_sig, &mut mr_len), 64), ".ctor");
            assert_eq!(mr_len, 3);
            assert_eq!(get_mr_par(imd, ctor_mr), tr_tok);

            // Slots 59, 65, 66, 69, 70, 71: Property & MethodSemantics
            let get_prop_for_m: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut u32,
                *mut LPCSTR,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 59));
            let find_prop: unsafe extern "win64" fn(*mut c_void, u32, LPCSTR, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 65));
            let get_prop: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut LPCSTR,
                *mut u32,
                *mut *const u8,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 66));
            let find_assoc: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 69));
            let enum_assoc: unsafe extern "win64" fn(*mut c_void, u32, *mut HEnumInternal) -> HRESULT =
                std::mem::transmute(slot(imd, 70));
            let get_all_assoc: unsafe extern "win64" fn(
                *mut c_void,
                *mut HEnumInternal,
                *mut AssociateRecord,
                u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 71));
            let mut fp = 0u32;
            assert_eq!(find_prop(imd, td_tok, b"Value\0".as_ptr(), &mut fp), S_OK);
            assert_eq!(fp, prop_tok);
            let mut pname: LPCSTR = null();
            let mut pflags = 0u32;
            let mut psig: *const u8 = null();
            let mut psig_l = 0u32;
            assert_eq!(get_prop(imd, prop_tok, &mut pname, &mut pflags, &mut psig, &mut psig_l), S_OK);
            assert_eq!(read_ansi_z(pname, 64), "Value");
            assert_eq!(psig_l, 3);
            let mut got_p = 0u32;
            let mut got_pn: LPCSTR = null();
            let mut got_sem = 0u32;
            assert_eq!(get_prop_for_m(imd, md_tok, &mut got_p, &mut got_pn, &mut got_sem), S_OK);
            assert_eq!(got_p, prop_tok);
            assert_eq!(read_ansi_z(got_pn, 64), "Value");
            assert_eq!(got_sem, 2);
            let mut assoc_md = 0u32;
            assert_eq!(find_assoc(imd, prop_tok, 2, &mut assoc_md), S_OK);
            assert_eq!(assoc_md, md_tok);
            let mut ha = HEnumInternal::zeroed();
            assert_eq!(enum_assoc(imd, prop_tok, &mut ha), S_OK);
            assert_eq!(enum_cnt(imd, &mut ha), 1);
            let mut recs = [AssociateRecord { memberdef: 0, semantics: 0 }; 2];
            assert_eq!(get_all_assoc(imd, &mut ha, recs.as_mut_ptr(), 2), S_OK);
            assert_eq!(recs[0].memberdef, md_tok);
            assert_eq!(recs[0].semantics, 2);
            enum_close(imd, &mut ha);

            // Slot 73: GetUserString
            let get_us: unsafe extern "win64" fn(*mut c_void, u32, *mut u32, *mut BOOL) -> LPCWSTR =
                std::mem::transmute(slot(imd, 73));
            let mut us_cch = 0u32;
            let mut us_80 = 0i32;
            let us_p = get_us(imd, us_tok, &mut us_cch, &mut us_80);
            assert!(!us_p.is_null());
            assert_eq!(us_cch, 7);
            assert_eq!(us_80, 0);
            let mut us_units = Vec::new();
            for i in 0..us_cch as usize {
                us_units.push(us_p.add(i).read_unaligned());
            }
            assert_eq!(String::from_utf16_lossy(&us_units), "HelloMD");

            // Slot 74 & 44: GetPinvokeMap & GetModuleRefProps
            let get_pinv: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut u32,
                *mut LPCSTR,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 74));
            let get_modref: unsafe extern "win64" fn(*mut c_void, u32, *mut LPCSTR) -> HRESULT =
                std::mem::transmute(slot(imd, 44));
            let mut pm_flags = 0u32;
            let mut pm_name: LPCSTR = null();
            let mut pm_dll = 0u32;
            assert_eq!(get_pinv(imd, pinv_tok, &mut pm_flags, &mut pm_name, &mut pm_dll), S_OK);
            assert_eq!(pm_flags, 0x0001);
            assert_eq!(read_ansi_z(pm_name, 64), "GetTickCount");
            let mut dll_name: LPCSTR = null();
            assert_eq!(get_modref(imd, pm_dll, &mut dll_name), S_OK);
            assert_eq!(read_ansi_z(dll_name, 64), "kernel32.dll");

            // Slots 76, 77, 83: Assembly & AssemblyRef
            let get_asm_scope: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(slot(imd, 83));
            let get_asm_props: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const c_void,
                *mut u32,
                *mut u32,
                *mut LPCSTR,
                *mut AssemblyMetaDataInternal,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 76));
            let get_ar_props: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const c_void,
                *mut u32,
                *mut LPCSTR,
                *mut AssemblyMetaDataInternal,
                *mut *const c_void,
                *mut u32,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(imd, 77));
            let mut mda = 0u32;
            assert_eq!(get_asm_scope(imd, &mut mda), S_OK);
            assert_eq!(mda, 0x2000_0001);
            let mut aname: LPCSTR = null();
            let mut ameta = AssemblyMetaDataInternal {
                major: 0,
                minor: 0,
                build: 0,
                revision: 0,
                sz_locale: null(),
                r_processor: null_mut(),
                ul_processor: 0,
                _pad1: 0,
                r_os: null_mut(),
                ul_os: 0,
                _pad2: 0,
            };
            assert_eq!(
                get_asm_props(
                    imd,
                    mda,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut aname,
                    &mut ameta,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(read_ansi_z(aname, 64), "MetaProbe");
            assert_eq!(ameta.major, 1);
            let mut arname: LPCSTR = null();
            assert_eq!(
                get_ar_props(
                    imd,
                    0x2300_0000 | mscorlib,
                    null_mut(),
                    null_mut(),
                    &mut arname,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(read_ansi_z(arname, 64), "mscorlib");

            // Slots 87, 94, 98, 102, 106: IsValidToken, GetModuleFromScope, GetTableInfoWithIndex, GetVersionString, GetMetadataStreamVersion
            let is_valid: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL =
                std::mem::transmute(slot(imd, 87));
            let get_mod: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(slot(imd, 94));
            let get_tbl_info: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const c_void,
                *mut usize,
            ) -> HRESULT = std::mem::transmute(slot(imd, 98));
            let get_ver: unsafe extern "win64" fn(*mut c_void, *mut LPCSTR) -> HRESULT =
                std::mem::transmute(slot(imd, 102));
            let get_sver: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(slot(imd, 106));
            assert_eq!(is_valid(imd, td_tok), TRUE);
            assert_eq!(is_valid(imd, us_tok), TRUE);
            assert_eq!(is_valid(imd, 0x0200_0099), FALSE);
            assert_eq!(get_mod(imd), 0x0000_0001);
            let mut tbl_p: *const c_void = null();
            let mut tbl_sz: usize = 0;
            assert_eq!(get_tbl_info(imd, 45, &mut tbl_p, &mut tbl_sz), S_OK);
            assert!(!tbl_p.is_null() && tbl_sz > 0);
            assert_eq!(get_tbl_info(imd, 99, &mut tbl_p, &mut tbl_sz), E_INVALIDARG);
            let mut ver_p: LPCSTR = null();
            assert_eq!(get_ver(imd, &mut ver_p), S_OK);
            assert_eq!(read_ansi_z(ver_p, 64), "v4.0.30319");
            assert_eq!(get_sver(imd), 0x0002_0000);

            // Also verify GetMetaDataInternalInterfaceFromPublic on an uncached rometadata dispenser scope!
            let mut disp: *mut c_void = null_mut();
            assert_eq!(
                MetaDataGetDispenser(&CLSID_CorMetaDataDispenser, &IID_IMetaDataDispenser, &mut disp),
                S_OK
            );
            let open_mem: unsafe extern "win64" fn(
                *mut c_void,
                *const c_void,
                u32,
                u32,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(slot(disp, 5));
            let mut pub_scope: *mut c_void = null_mut();
            assert_eq!(
                open_mem(
                    disp,
                    asm.as_ptr().cast(),
                    asm.len() as u32,
                    0,
                    &IID_IMetaDataImport,
                    &mut pub_scope
                ),
                S_OK
            );
            let mut imd_from_pub: *mut c_void = null_mut();
            assert_eq!(
                GetMetaDataInternalInterfaceFromPublic(
                    pub_scope,
                    &IID_IMDInternalImport,
                    &mut imd_from_pub
                ),
                S_OK
            );
            assert_eq!(get_cnt(imd_from_pub, 0x0200_0000), 1);
            assert_eq!(get_cnt(imd_from_pub, 0x0600_0000), 2);
            let mut pub_aname: LPCSTR = null();
            assert_eq!(
                get_asm_props(
                    imd_from_pub,
                    0x2000_0001,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut pub_aname,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(read_ansi_z(pub_aname, 64), "MetaProbe");
            let mut pub_td_n: LPCSTR = null();
            let mut pub_td_ns: LPCSTR = null();
            get_td_name(imd_from_pub, td_tok, &mut pub_td_n, &mut pub_td_ns);
            assert_eq!(read_ansi_z(pub_td_n, 64), "Widget");
            assert_eq!(read_ansi_z(pub_td_ns, 64), "Demo.Ns");

            // Reopening a public scope changes subsequent conversions, while
            // the older private snapshot and its table pointers stay valid.
            let other = TestAsmBuilder::new("Reopened").build();
            assert_eq!(crate::misc::rometadata::reopen_scope(
                pub_scope, other.as_ptr().cast(), other.len() as u32, 0,
            ), S_OK);
            let mut fresh = null_mut();
            assert_eq!(GetMetaDataInternalInterfaceFromPublic(
                pub_scope, &IID_IMDInternalImport, &mut fresh,
            ), S_OK);
            assert_eq!(get_cnt(fresh, 0x0600_0000), 0);
            assert_eq!(get_cnt(imd_from_pub, 0x0600_0000), 2);
            assert_eq!(read_ansi_z(pub_td_n, 64), "Widget");
            com_call_release(fresh);
            com_call_release(imd_from_pub);
            com_call_release(pub_scope);
            com_call_release(disp);
            com_call_release(imd);
        }
    }
}
