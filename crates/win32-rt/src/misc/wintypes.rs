// Ported from Wine 11.23 dlls/wintypes/ and dlls/rometadata/ (LGPL-2.1-or-later)
//! wintypes.dll: WinRT parameterized type-name parser (`RoParseTypeName`),
//! WinMD namespace & metadata file resolution (`RoResolveNamespace`,
//! `RoGetMetaDataFile`), `MetaDataGetDispenser` (`IMetaDataDispenserEx` /
//! `IMetaDataImport` / `IMetaDataTables`), API contract queries, and
//! `Windows.Foundation.Metadata.ApiInformation` activation factory.

pub use super::combase::interface::buffer::RoGetBufferMarshaler;
// @exports RoGetBufferMarshaler

mod property_set;
pub use property_set::{RoCreateNonAgilePropertySet, RoCreatePropertySetSerializer};
// @exports RoCreateNonAgilePropertySet RoCreatePropertySetSerializer

use crate::com::{
    com_add_ref, com_call_release, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable,
    IID_IUnknown,
};
use crate::misc::combase::{
    hstring_to_rust, rust_to_hstring, WindowsCreateString, WindowsDeleteString,
    WindowsGetStringLen, WindowsGetStringRawBuffer, WindowsIsStringEmpty,
    WindowsStringHasEmbeddedNull,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings;
use crate::types::*;
use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, IIDs, and CLSIDs
// ---------------------------------------------------------------------------

const RO_E_METADATA_NAME_NOT_FOUND: HRESULT = 0x8000_000Fu32 as i32;
const RO_E_METADATA_NAME_IS_NAMESPACE: HRESULT = 0x8000_0010u32 as i32;
const RO_E_METADATA_INVALID_TYPE_FORMAT: HRESULT = 0x8000_0011u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLDB_E_FILE_CORRUPT: HRESULT = 0x8013_110Eu32 as i32;
const CLDB_E_RECORD_NOTFOUND: HRESULT = 0x8013_1130u32 as i32;

const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;

pub(crate) const CLSID_CorMetaDataDispenser: Guid =
    guid("e5cb7a31-7512-11d2-89ce-0080c792e5d8");
pub(crate) const CLSID_CorMetaDataDispenserRuntime: Guid =
    guid("1ec2de53-75cc-11d2-9775-00a0c9b4d50c");
const IID_IMetaDataDispenser: Guid = guid("809c652e-7396-11d2-9771-00a0c9b4d50c");
const IID_IMetaDataDispenserEx: Guid = guid("31bcfce2-dafb-11d2-9f81-00c04f79a0a3");
const IID_IMetaDataImport: Guid = guid("7dac8207-d3ae-4c75-9b67-92801a497d44");
const IID_IMetaDataImport2: Guid = guid("fce5efa0-8bba-4f8e-a036-8f2022b08466");
const IID_IMetaDataTables: Guid = guid("d8f579ab-402d-4b8e-82d9-5d63b1065c68");
const IID_IApiInformationStatics: Guid = guid("997439fe-f681-4a11-b416-c13a47e8ba36");

// Known WinRT API contracts reported present (matches Wine 11.23 dlls/wintypes/main.c).
const PRESENT_CONTRACTS: &[(&str, u16, u16)] = &[
    ("Windows.Foundation.UniversalApiContract", 10, 0),
    ("Windows.Foundation.FoundationContract", 4, 0),
    ("Windows.Gaming.GamingInputContract", 4, 0),
];

fn contract_is_present(name: &str, major: u16, minor: u16) -> bool {
    for &(contract, max_maj, max_min) in PRESENT_CONTRACTS {
        if contract.eq_ignore_ascii_case(name) {
            return major < max_maj || (major == max_maj && minor <= max_min);
        }
    }
    false
}

// ---------------------------------------------------------------------------
// RoParseTypeName (Wine 11.23 dlls/wintypes/main.c)
// ---------------------------------------------------------------------------

struct ParseTypeContext {
    parts: Vec<usize>,
}

impl ParseTypeContext {
    fn new() -> Self {
        Self { parts: Vec::new() }
    }

    unsafe fn cleanup(&mut self) {
        for h in self.parts.drain(..) {
            let _ = WindowsDeleteString(h);
        }
    }

    unsafe fn add_part(&mut self, slice: &[u16]) -> HRESULT {
        let mut h: usize = 0;
        let hr = WindowsCreateString(slice.as_ptr(), slice.len() as u32, &mut h);
        if hr < 0 {
            return hr;
        }
        self.parts.push(h);
        S_OK
    }
}

unsafe fn parse_part(ctx: &mut ParseTypeContext, input: &[u16]) -> HRESULT {
    let mut start = 0usize;
    let mut end = input.len();

    while start < end && input[start] == b' ' as u16 {
        start += 1;
    }
    while end > start && input[end - 1] == b' ' as u16 {
        end -= 1;
    }

    if start == end {
        return RO_E_METADATA_INVALID_TYPE_FORMAT;
    }

    for &ch in &input[start..end] {
        if ch == b' ' as u16 {
            return RO_E_METADATA_INVALID_TYPE_FORMAT;
        }
    }

    ctx.add_part(&input[start..end])
}

unsafe fn parse_type(ctx: &mut ParseTypeContext, input: &[u16]) -> HRESULT {
    let len = input.len();
    let mut ptr = 0usize;

    while ptr < len {
        let c = input[ptr];
        if c == b'`' as u16 || c == b'<' as u16 || c == b'>' as u16 || c == b',' as u16 {
            break;
        }
        ptr += 1;
    }

    if ptr > 0 && ptr < len && input[ptr] == b'`' as u16 {
        // Move past '`'
        ptr += 1;

        // Expect parameter count '1'..'9'
        if ptr >= len || input[ptr] < b'1' as u16 || input[ptr] > b'9' as u16 {
            return RO_E_METADATA_INVALID_TYPE_FORMAT;
        }
        let parameter_count = (input[ptr] - b'0' as u16) as usize;

        // Move past digit, expect '<'
        ptr += 1;
        if ptr >= len || input[ptr] != b'<' as u16 {
            return RO_E_METADATA_INVALID_TYPE_FORMAT;
        }

        // Add parameterized interface name (e.g. "IVector`1")
        let hr = parse_part(ctx, &input[0..ptr]);
        if hr < 0 {
            return hr;
        }

        // Move past '<'
        ptr += 1;
        let mut nested_level: usize = 1;
        let mut parsed_params: usize = 0;

        for i in 0..parameter_count {
            let part_start = ptr;
            let mut finished_param = false;
            while ptr < len {
                let c = input[ptr];
                if c == b'<' as u16 {
                    nested_level += 1;
                    ptr += 1;
                } else if c == b'>' as u16 {
                    if i == parameter_count - 1 && nested_level == 1 {
                        let hr = parse_type(ctx, &input[part_start..ptr]);
                        if hr < 0 {
                            return hr;
                        }
                        nested_level -= 1;
                        ptr += 1;
                        finished_param = true;
                        break;
                    }
                    if nested_level == 0 {
                        return RO_E_METADATA_INVALID_TYPE_FORMAT;
                    }
                    nested_level -= 1;
                    ptr += 1;
                } else if c == b',' as u16 && nested_level == 1 {
                    let hr = parse_type(ctx, &input[part_start..ptr]);
                    if hr < 0 {
                        return hr;
                    }
                    ptr += 1;
                    finished_param = true;
                    break;
                } else {
                    ptr += 1;
                }
            }
            if finished_param {
                parsed_params += 1;
            }
        }

        if nested_level != 0 || parsed_params != parameter_count {
            return RO_E_METADATA_INVALID_TYPE_FORMAT;
        }

        while ptr < len {
            if input[ptr] != b' ' as u16 {
                return RO_E_METADATA_INVALID_TYPE_FORMAT;
            }
            ptr += 1;
        }

        S_OK
    } else if ptr != len {
        RO_E_METADATA_INVALID_TYPE_FORMAT
    } else {
        parse_part(ctx, input)
    }
}

pub unsafe extern "win64" fn RoParseTypeName(
    type_name: usize,
    parts_count: *mut u32,
    type_name_parts: *mut *mut usize,
) -> HRESULT {
    if parts_count.is_null() || type_name_parts.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(parts_count, 0);
    write_null_out(type_name_parts);

    let len = WindowsGetStringLen(type_name);
    if len == 0 {
        return E_INVALIDARG;
    }
    let mut has_nul: BOOL = FALSE;
    let _ = WindowsStringHasEmbeddedNull(type_name, &mut has_nul);
    if has_nul != FALSE {
        return E_INVALIDARG;
    }

    let raw = WindowsGetStringRawBuffer(type_name, std::ptr::null_mut());
    let mut units = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        units.push(std::ptr::read_unaligned(raw.add(i)));
    }
    if units[0] == b' ' as u16 {
        return RO_E_METADATA_INVALID_TYPE_FORMAT;
    }

    let mut ctx = ParseTypeContext::new();
    let hr = parse_type(&mut ctx, &units);
    if hr < 0 {
        ctx.cleanup();
        return hr;
    }

    let byte_len = ctx.parts.len() * std::mem::size_of::<usize>();
    let mem = CoTaskMemAlloc(byte_len) as *mut usize;
    if mem.is_null() {
        ctx.cleanup();
        return E_OUTOFMEMORY;
    }
    for (i, &h) in ctx.parts.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), h);
    }
    std::ptr::write_unaligned(parts_count, ctx.parts.len() as u32);
    std::ptr::write_unaligned(type_name_parts, mem);
    S_OK
}

// ---------------------------------------------------------------------------
// RoResolveNamespace & RoGetMetaDataFile
// ---------------------------------------------------------------------------

fn namespace_matches_file(file_ns: &str, req_ns: &str) -> Option<bool> {
    let f_low = file_ns.to_ascii_lowercase();
    let r_low = req_ns.to_ascii_lowercase();
    if f_low == r_low {
        return Some(true); // exact match
    }
    if f_low.starts_with(&r_low) && f_low.as_bytes().get(r_low.len()) == Some(&b'.') {
        return Some(false);
    }
    if r_low.starts_with(&f_low) && r_low.as_bytes().get(f_low.len()) == Some(&b'.') {
        return Some(false);
    }
    None
}

unsafe fn call_com_args(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return E_NOTIMPL;
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(method, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6)) as HRESULT
}

fn search_winmd_dir(
    dir_win: &str,
    req_ns: &str,
    found_paths: &mut Vec<String>,
    sub_namespaces: &mut BTreeSet<String>,
) -> bool {
    let Some(host_dir) = crate::path::to_host(dir_win) else {
        return false;
    };
    let Ok(rd) = std::fs::read_dir(&host_dir) else {
        return false;
    };
    let req_lower = req_ns.to_ascii_lowercase();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.len() <= 6 || !fname.to_ascii_lowercase().ends_with(".winmd") {
            continue;
        }
        let file_ns = &fname[..fname.len() - 6];
        if let Some(is_exact) = namespace_matches_file(file_ns, req_ns) {
            let trimmed = dir_win.trim_end_matches(['\\', '/']);
            let full_win = format!("{trimmed}\\{fname}");
            if is_exact {
                found_paths.clear();
                found_paths.push(full_win);
                return true;
            }
            found_paths.push(full_win);
            let f_low = file_ns.to_ascii_lowercase();
            if f_low.len() > req_lower.len() + 1
                && f_low.starts_with(&req_lower)
                && f_low.as_bytes()[req_lower.len()] == b'.'
            {
                let rest = &file_ns[req_ns.len() + 1..];
                if let Some(seg) = rest.split('.').next() {
                    if !seg.is_empty() {
                        sub_namespaces.insert(seg.to_string());
                    }
                }
            }
        }
    }
    false
}

unsafe fn alloc_hstring_array(items: &[String]) -> Result<(*mut usize, u32), HRESULT> {
    if items.is_empty() {
        return Ok((std::ptr::null_mut(), 0));
    }
    let arr = CoTaskMemAlloc(items.len() * std::mem::size_of::<usize>()) as *mut usize;
    if arr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut created = Vec::with_capacity(items.len());
    for s in items {
        match rust_to_hstring(s) {
            Ok(h) => created.push(h),
            Err(hr) => {
                for old in created {
                    let _ = WindowsDeleteString(old);
                }
                CoTaskMemFree(arr as *mut c_void);
                return Err(hr);
            }
        }
    }
    for (i, &h) in created.iter().enumerate() {
        std::ptr::write_unaligned(arr.add(i), h);
    }
    Ok((arr, created.len() as u32))
}

pub unsafe extern "win64" fn RoResolveNamespace(
    name: usize,
    windows_meta_data_dir: usize,
    package_graph_dirs_count: u32,
    package_graph_dirs: *const usize,
    meta_data_file_paths_count: *mut u32,
    meta_data_file_paths: *mut *mut usize,
    sub_namespaces_count: *mut u32,
    sub_namespaces: *mut *mut usize,
) -> HRESULT {
    if !meta_data_file_paths_count.is_null() {
        std::ptr::write_unaligned(meta_data_file_paths_count, 0);
    }
    if !meta_data_file_paths.is_null() {
        write_null_out(meta_data_file_paths);
    }
    if !sub_namespaces_count.is_null() {
        std::ptr::write_unaligned(sub_namespaces_count, 0);
    }
    if !sub_namespaces.is_null() {
        write_null_out(sub_namespaces);
    }

    if WindowsIsStringEmpty(name) != FALSE {
        return E_INVALIDARG;
    }
    let mut has_nul: BOOL = FALSE;
    let _ = WindowsStringHasEmbeddedNull(name, &mut has_nul);
    if has_nul != FALSE {
        return E_INVALIDARG;
    }
    if meta_data_file_paths.is_null() && sub_namespaces.is_null() {
        return E_INVALIDARG;
    }
    if meta_data_file_paths_count.is_null() != meta_data_file_paths.is_null() {
        return E_INVALIDARG;
    }
    if sub_namespaces_count.is_null() != sub_namespaces.is_null() {
        return E_INVALIDARG;
    }
    if package_graph_dirs_count > 0 && package_graph_dirs.is_null() {
        return E_INVALIDARG;
    }

    let req_ns = hstring_to_rust(name);
    let mut dirs: Vec<String> = Vec::new();
    let custom_dir = hstring_to_rust(windows_meta_data_dir);
    if !custom_dir.is_empty() {
        dirs.push(custom_dir);
    } else {
        dirs.push("C:\\Windows\\System32\\WinMetadata".to_string());
    }
    for i in 0..package_graph_dirs_count as usize {
        let dh = std::ptr::read_unaligned(package_graph_dirs.add(i));
        let ds = hstring_to_rust(dh);
        if !ds.is_empty() {
            dirs.push(ds);
        }
    }

    let mut found_paths: Vec<String> = Vec::new();
    let mut found_subs: BTreeSet<String> = BTreeSet::new();
    for dir in &dirs {
        if search_winmd_dir(dir, &req_ns, &mut found_paths, &mut found_subs) {
            break;
        }
    }

    if found_paths.is_empty() && found_subs.is_empty() {
        return RO_E_METADATA_NAME_NOT_FOUND;
    }

    if !meta_data_file_paths.is_null() && !found_paths.is_empty() {
        match alloc_hstring_array(&found_paths) {
            Ok((arr, cnt)) => {
                std::ptr::write_unaligned(meta_data_file_paths_count, cnt);
                std::ptr::write_unaligned(meta_data_file_paths, arr);
            }
            Err(hr) => return hr,
        }
    }

    if !sub_namespaces.is_null() && !found_subs.is_empty() {
        let subs: Vec<String> = found_subs.into_iter().collect();
        match alloc_hstring_array(&subs) {
            Ok((arr, cnt)) => {
                std::ptr::write_unaligned(sub_namespaces_count, cnt);
                std::ptr::write_unaligned(sub_namespaces, arr);
            }
            Err(hr) => {
                if !meta_data_file_paths.is_null() {
                    let prev = std::ptr::read_unaligned(meta_data_file_paths);
                    let cnt = std::ptr::read_unaligned(meta_data_file_paths_count);
                    if !prev.is_null() {
                        for i in 0..cnt as usize {
                            let _ = WindowsDeleteString(std::ptr::read_unaligned(prev.add(i)));
                        }
                        CoTaskMemFree(prev as *mut c_void);
                    }
                    std::ptr::write_unaligned(meta_data_file_paths_count, 0);
                    write_null_out(meta_data_file_paths);
                }
                return hr;
            }
        }
    }

    S_OK
}

pub unsafe extern "win64" fn RoGetMetaDataFile(
    name: usize,
    meta_data_dispenser: *mut c_void,
    meta_data_file_path: *mut usize,
    meta_data_import: *mut *mut c_void,
    type_def_token: *mut u32,
) -> HRESULT {
    if !meta_data_file_path.is_null() {
        std::ptr::write_unaligned(meta_data_file_path, 0);
    }
    if !meta_data_import.is_null() {
        write_null_out(meta_data_import);
    }
    if !type_def_token.is_null() {
        std::ptr::write_unaligned(type_def_token, 0);
    }
    if WindowsIsStringEmpty(name) != FALSE {
        return E_INVALIDARG;
    }
    let mut has_nul: BOOL = FALSE;
    let _ = WindowsStringHasEmbeddedNull(name, &mut has_nul);
    if has_nul != FALSE {
        return E_INVALIDARG;
    }

    let full_name = hstring_to_rust(name);
    if full_name.contains('`') || full_name.contains('<') || full_name.contains('>') {
        return RO_E_METADATA_INVALID_TYPE_FORMAT;
    }
    let Some((ns_part, _type_part)) = full_name.rsplit_once('.') else {
        return RO_E_METADATA_NAME_NOT_FOUND;
    };
    if ns_part.is_empty() {
        return RO_E_METADATA_NAME_NOT_FOUND;
    }

    let Ok(ns_hstr) = rust_to_hstring(ns_part) else {
        return E_OUTOFMEMORY;
    };
    let mut count: u32 = 0;
    let mut paths: *mut usize = std::ptr::null_mut();
    let hr = RoResolveNamespace(
        ns_hstr,
        0,
        0,
        std::ptr::null(),
        &mut count,
        &mut paths,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    let _ = WindowsDeleteString(ns_hstr);
    if hr < 0 || count == 0 || paths.is_null() {
        return if hr < 0 { hr } else { RO_E_METADATA_NAME_NOT_FOUND };
    }

    let mut owned_dispenser: *mut c_void = std::ptr::null_mut();
    let dispenser = if !meta_data_dispenser.is_null() {
        meta_data_dispenser
    } else {
        let clsid = CLSID_CorMetaDataDispenser.to_bytes();
        let iid = IID_IMetaDataDispenserEx.to_bytes();
        let dhr = MetaDataGetDispenser(clsid.as_ptr(), iid.as_ptr(), &mut owned_dispenser);
        if dhr < 0 {
            for i in 0..count as usize {
                let _ = WindowsDeleteString(std::ptr::read_unaligned(paths.add(i)));
            }
            CoTaskMemFree(paths as *mut c_void);
            return dhr;
        }
        owned_dispenser
    };

    let mut result_hr = RO_E_METADATA_NAME_NOT_FOUND;
    let wide_full = strings::to_wide_z(&full_name);

    for i in 0..count as usize {
        let path_h = std::ptr::read_unaligned(paths.add(i));
        let path_w = WindowsGetStringRawBuffer(path_h, std::ptr::null_mut());
        let mut import_obj: *mut c_void = std::ptr::null_mut();
        let iid_import = IID_IMetaDataImport;
        let open_hr = call_com_args(
            dispenser,
            4, // IMetaDataDispenser::OpenScope
            &[
                path_w as u64,
                0,
                (&iid_import as *const Guid) as u64,
                (&mut import_obj as *mut *mut c_void) as u64,
            ],
        );

        if open_hr >= 0 && !import_obj.is_null() {
            let mut token: u32 = 0;
            let find_hr = call_com_args(
                import_obj,
                9, // IMetaDataImport::FindTypeDefByName
                &[wide_full.as_ptr() as u64, 0, (&mut token as *mut u32) as u64],
            );
            if find_hr >= 0 && token != 0 {
                if !meta_data_file_path.is_null() {
                    let mut dup: usize = 0;
                    let _ = crate::misc::combase::WindowsDuplicateString(path_h, &mut dup);
                    std::ptr::write_unaligned(meta_data_file_path, dup);
                }
                if !type_def_token.is_null() {
                    std::ptr::write_unaligned(type_def_token, token);
                }
                if !meta_data_import.is_null() {
                    std::ptr::write_unaligned(meta_data_import, import_obj);
                } else {
                    com_call_release(import_obj);
                }
                result_hr = S_OK;
                break;
            }
            com_call_release(import_obj);
        }
    }

    if !owned_dispenser.is_null() {
        com_call_release(owned_dispenser);
    }
    for i in 0..count as usize {
        let _ = WindowsDeleteString(std::ptr::read_unaligned(paths.add(i)));
    }
    CoTaskMemFree(paths as *mut c_void);

    if result_hr == RO_E_METADATA_NAME_NOT_FOUND {
        // If the requested name itself resolved as a namespace, report RO_E_METADATA_NAME_IS_NAMESPACE.
        let mut ns_cnt: u32 = 0;
        let mut ns_paths: *mut usize = std::ptr::null_mut();
        if RoResolveNamespace(
            name,
            0,
            0,
            std::ptr::null(),
            &mut ns_cnt,
            &mut ns_paths,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == S_OK
        {
            for i in 0..ns_cnt as usize {
                let _ = WindowsDeleteString(std::ptr::read_unaligned(ns_paths.add(i)));
            }
            CoTaskMemFree(ns_paths as *mut c_void);
            return RO_E_METADATA_NAME_IS_NAMESPACE;
        }
    }

    result_hr
}

// ---------------------------------------------------------------------------
// ECMA-335 / WinMD Metadata Scope (`IMetaDataImport2` + `IMetaDataTables`)
// ---------------------------------------------------------------------------

struct ParsedMetadata {
    scope_name: String,
    version_string: String,
    strings_heap: Vec<u8>,
    blob_heap: Vec<u8>,
    guid_heap: Vec<u8>,
    us_heap: Vec<u8>,
    table_counts: [u32; 64],
    typedefs: Vec<(u32, String, u32, u32)>, // (token, full_name, flags, extends)
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn locate_bsjb(data: &[u8]) -> Option<usize> {
    // Direct BSJB metadata root
    if data.len() >= 16 && &data[0..4] == b"BSJB" {
        return Some(0);
    }
    // PE32 / PE32+ image containing COM descriptor (DataDirectory[14])
    if data.len() >= 0x40 && &data[0..2] == b"MZ" {
        let pe_off = read_u32_le(data, 0x3C)? as usize;
        if data.get(pe_off..pe_off.checked_add(4)?) == Some(b"PE\0\0") {
            let num_sections = read_u16_le(data, pe_off.checked_add(6)?)? as usize;
            let opt_size = read_u16_le(data, pe_off.checked_add(20)?)? as usize;
            let opt_off = pe_off.checked_add(24)?;
            let magic = read_u16_le(data, opt_off)?;
            let dd_off = match magic {
                0x10B => opt_off.checked_add(96)?,  // PE32
                0x20B => opt_off.checked_add(112)?, // PE32+
                _ => return None,
            };
            let cli_rva = read_u32_le(data, dd_off.checked_add(14 * 8)?)?;
            if cli_rva != 0 {
                let sec_table = opt_off.checked_add(opt_size)?;
                let rva_to_off = |rva: u32| -> Option<usize> {
                    for i in 0..num_sections {
                        let s = sec_table.checked_add(i.checked_mul(40)?)?;
                        let v_size = read_u32_le(data, s.checked_add(8)?)?;
                        let v_addr = read_u32_le(data, s.checked_add(12)?)?;
                        let raw_size = read_u32_le(data, s.checked_add(16)?)?;
                        let raw_ptr = read_u32_le(data, s.checked_add(20)?)?;
                        let span = v_size.max(raw_size);
                        if rva >= v_addr && rva < v_addr.saturating_add(span) {
                            return Some(raw_ptr.checked_add(rva - v_addr)? as usize);
                        }
                    }
                    None
                };
                if let Some(cli_off) = rva_to_off(cli_rva) {
                    let md_rva = read_u32_le(data, cli_off.checked_add(8)?)?;
                    if let Some(md_off) = rva_to_off(md_rva) {
                        if data.get(md_off..md_off.checked_add(4)?) == Some(b"BSJB") {
                            return Some(md_off);
                        }
                    }
                }
            }
        }
    }
    None
}

fn read_cstr_from_heap(heap: &[u8], idx: usize) -> String {
    if idx >= heap.len() {
        return String::new();
    }
    let slice = &heap[idx..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

fn parse_metadata_bytes(data: &[u8], scope_name: String) -> Result<ParsedMetadata, HRESULT> {
    let root_off = locate_bsjb(data).ok_or(CLDB_E_FILE_CORRUPT)?;
    let root = data.get(root_off..).ok_or(CLDB_E_FILE_CORRUPT)?;
    if root.len() < 20 || &root[0..4] != b"BSJB" {
        return Err(CLDB_E_FILE_CORRUPT);
    }
    let ver_len = read_u32_le(root, 12).ok_or(CLDB_E_FILE_CORRUPT)? as usize;
    let ver_bytes = root.get(16..16 + ver_len).ok_or(CLDB_E_FILE_CORRUPT)?;
    let ver_end = ver_bytes.iter().position(|&b| b == 0).unwrap_or(ver_bytes.len());
    let version_string = String::from_utf8_lossy(&ver_bytes[..ver_end]).into_owned();

    let mut pos = 16 + ver_len;
    // Flags (2) + Streams count (2)
    let streams_count = read_u16_le(root, pos + 2).ok_or(CLDB_E_FILE_CORRUPT)? as usize;
    pos += 4;

    let mut strings_heap = Vec::new();
    let mut blob_heap = Vec::new();
    let mut guid_heap = Vec::new();
    let mut us_heap = Vec::new();
    let mut tilde_stream: Option<&[u8]> = None;

    for _ in 0..streams_count {
        let s_off = read_u32_le(root, pos).ok_or(CLDB_E_FILE_CORRUPT)? as usize;
        let s_size = read_u32_le(root, pos + 4).ok_or(CLDB_E_FILE_CORRUPT)? as usize;
        pos += 8;
        let name_start = pos;
        while pos < root.len() && root[pos] != 0 {
            pos += 1;
        }
        let s_name = String::from_utf8_lossy(&root[name_start..pos]).into_owned();
        pos += 1;
        // Align to 4 bytes
        pos = (pos + 3) & !3;

        let payload = root.get(s_off..s_off + s_size).ok_or(CLDB_E_FILE_CORRUPT)?;
        match s_name.as_str() {
            "#Strings" => strings_heap = payload.to_vec(),
            "#Blob" => blob_heap = payload.to_vec(),
            "#GUID" => guid_heap = payload.to_vec(),
            "#US" => us_heap = payload.to_vec(),
            "#~" | "#-" => tilde_stream = Some(payload),
            _ => {}
        }
    }

    let mut table_counts = [0u32; 64];
    let mut typedefs = Vec::new();

    if let Some(t) = tilde_stream {
        if t.len() >= 24 {
            let heap_sizes = t[6];
            let str_idx_size: usize = if (heap_sizes & 0x01) != 0 { 4 } else { 2 };
            let guid_idx_size: usize = if (heap_sizes & 0x02) != 0 { 4 } else { 2 };
            let valid_mask = read_u64_le(t, 8).unwrap_or(0);
            let mut tpos = 24usize;
            for tid in 0..64usize {
                if (valid_mask & (1u64 << tid)) != 0 {
                    if let Some(cnt) = read_u32_le(t, tpos) {
                        table_counts[tid] = cnt;
                        tpos += 4;
                    }
                }
            }

            // Compute minimal row sizes for tables 0 (Module), 1 (TypeRef), 2 (TypeDef) to decode TypeDefs.
            let read_idx = |buf: &[u8], off: usize, sz: usize| -> usize {
                if sz == 4 {
                    read_u32_le(buf, off).unwrap_or(0) as usize
                } else {
                    read_u16_le(buf, off).unwrap_or(0) as usize
                }
            };
            let coded_size = |tables: &[usize], bits: u32| -> usize {
                let max_rows = tables.iter().map(|&i| table_counts[i]).max().unwrap_or(0);
                if max_rows < (1u32 << (16 - bits)) { 2 } else { 4 }
            };

            // Skip Table 0 (Module): Generation(2) + Name(str) + Mvid(guid) + EncId(guid) + EncBaseId(guid)
            let mod_row = 2 + str_idx_size + guid_idx_size * 3;
            tpos = tpos.saturating_add(mod_row * table_counts[0] as usize);

            // Skip Table 1 (TypeRef): ResolutionScope(coded 2 bits: 0,0x1A,0x23,0x01) + TypeName(str) + TypeNamespace(str)
            let res_scope_sz = coded_size(&[0x00, 0x1A, 0x23, 0x01], 2);
            let typeref_row = res_scope_sz + str_idx_size * 2;
            tpos = tpos.saturating_add(typeref_row * table_counts[1] as usize);

            // Parse Table 2 (TypeDef): Flags(4) + TypeName(str) + TypeNamespace(str) + Extends(TypeDefOrRef 2b) + FieldList + MethodList
            let tdor_sz = coded_size(&[0x02, 0x01, 0x1B], 2);
            let field_sz: usize = if table_counts[0x04] < 65536 { 2 } else { 4 };
            let method_sz: usize = if table_counts[0x06] < 65536 { 2 } else { 4 };
            let typedef_row = 4 + str_idx_size * 2 + tdor_sz + field_sz + method_sz;

            for row in 0..table_counts[2] as usize {
                let r_off = tpos + row * typedef_row;
                if r_off + typedef_row > t.len() {
                    break;
                }
                let flags = read_u32_le(t, r_off).unwrap_or(0);
                let name_idx = read_idx(t, r_off + 4, str_idx_size);
                let ns_idx = read_idx(t, r_off + 4 + str_idx_size, str_idx_size);
                let extends = read_idx(t, r_off + 4 + str_idx_size * 2, tdor_sz) as u32;
                let tname = read_cstr_from_heap(&strings_heap, name_idx);
                let tns = read_cstr_from_heap(&strings_heap, ns_idx);
                let full = if tns.is_empty() {
                    tname
                } else {
                    format!("{tns}.{tname}")
                };
                let token = 0x0200_0000u32 | ((row + 1) as u32);
                typedefs.push((token, full, flags, extends));
            }
        }
    }

    Ok(ParsedMetadata {
        scope_name,
        version_string,
        strings_heap,
        blob_heap,
        guid_heap,
        us_heap,
        table_counts,
        typedefs,
    })
}

#[repr(C)]
struct MetaDataScopeObj {
    vtbl_import: *const usize,
    vtbl_tables: *const usize,
    refs: AtomicU32,
    md: ParsedMetadata,
}

// IUnknown (0..=2) + IMetaDataImport (62 methods: 3..=64) + IMetaDataImport2 (8 methods: 65..=72) = 73 slots.
static MD_IMPORT_VTBL: OnceLock<[usize; 73]> = OnceLock::new();
static MD_TABLES_VTBL: OnceLock<[usize; 22]> = OnceLock::new();

unsafe extern "win64" fn md_import_qi(
    this: *mut MetaDataScopeObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMetaDataImport || iid == IID_IMetaDataImport2 {
        md_import_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IMetaDataTables {
        md_import_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_tables) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn md_import_add_ref(this: *mut MetaDataScopeObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn md_import_release(this: *mut MetaDataScopeObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn md_import_close_enum(_this: *mut MetaDataScopeObj, _henum: *mut c_void) {}

unsafe extern "win64" fn md_import_find_typedef_by_name(
    this: *mut MetaDataScopeObj,
    sz_type_def: LPCWSTR,
    _tk_enclosing: u32,
    ptd: *mut u32,
) -> HRESULT {
    if ptd.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptd, 0);
    if sz_type_def.is_null() {
        return E_INVALIDARG;
    }
    let want = strings::from_wide(sz_type_def);
    for &(tok, ref full, _, _) in &(*this).md.typedefs {
        if full == &want {
            std::ptr::write_unaligned(ptd, tok);
            return S_OK;
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

unsafe extern "win64" fn md_import_get_scope_props(
    this: *mut MetaDataScopeObj,
    sz_name: *mut u16,
    cch_name: u32,
    pch_name: *mut u32,
    pmvid: *mut Guid,
) -> HRESULT {
    let w = strings::to_wide_z(&(*this).md.scope_name);
    if !pch_name.is_null() {
        std::ptr::write_unaligned(pch_name, w.len() as u32);
    }
    if !sz_name.is_null() && cch_name > 0 {
        let copy_len = w.len().min(cch_name as usize);
        for i in 0..copy_len {
            std::ptr::write_unaligned(sz_name.add(i), w[i]);
        }
        std::ptr::write_unaligned(sz_name.add(copy_len - 1), 0);
    }
    if !pmvid.is_null() {
        let mut g = Guid::ZERO;
        let scope = &*this;
        if scope.md.guid_heap.len() >= 16 {
            let mut b = [0u8; 16];
            b.copy_from_slice(&scope.md.guid_heap[0..16]);
            g = Guid::from_bytes(b);
        }
        std::ptr::write_unaligned(pmvid, g);
    }
    S_OK
}

unsafe extern "win64" fn md_import_get_typedef_props(
    this: *mut MetaDataScopeObj,
    td: u32,
    sz_type_def: *mut u16,
    cch_type_def: u32,
    pch_type_def: *mut u32,
    pdw_flags: *mut u32,
    ptk_extends: *mut u32,
) -> HRESULT {
    let Some(&(_, ref name, flags, extends)) = (*this).md.typedefs.iter().find(|x| x.0 == td) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let w = strings::to_wide_z(name);
    if !pch_type_def.is_null() {
        std::ptr::write_unaligned(pch_type_def, w.len() as u32);
    }
    if !sz_type_def.is_null() && cch_type_def > 0 {
        let copy_len = w.len().min(cch_type_def as usize);
        for i in 0..copy_len {
            std::ptr::write_unaligned(sz_type_def.add(i), w[i]);
        }
        std::ptr::write_unaligned(sz_type_def.add(copy_len - 1), 0);
    }
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, flags);
    }
    if !ptk_extends.is_null() {
        std::ptr::write_unaligned(ptk_extends, extends);
    }
    S_OK
}

unsafe extern "win64" fn md_import_is_valid_token(this: *mut MetaDataScopeObj, tk: u32) -> BOOL {
    let tbl = (tk >> 24) as usize;
    let rid = tk & 0x00FF_FFFF;
    (tbl < 64 && rid > 0 && rid <= (*this).md.table_counts[tbl]) as BOOL
}

unsafe extern "win64" fn md_import_get_version_string(
    this: *mut MetaDataScopeObj,
    pwz_buf: *mut u16,
    cc_buf_size: u32,
    pcc_buf_size: *mut u32,
) -> HRESULT {
    let w = strings::to_wide_z(&(*this).md.version_string);
    if !pcc_buf_size.is_null() {
        std::ptr::write_unaligned(pcc_buf_size, w.len() as u32);
    }
    if !pwz_buf.is_null() && cc_buf_size > 0 {
        let copy_len = w.len().min(cc_buf_size as usize);
        for i in 0..copy_len {
            std::ptr::write_unaligned(pwz_buf.add(i), w[i]);
        }
        std::ptr::write_unaligned(pwz_buf.add(copy_len - 1), 0);
    }
    S_OK
}

unsafe extern "win64" fn md_not_impl() -> HRESULT {
    E_NOTIMPL
}

unsafe fn scope_from_tables(p: *mut c_void) -> *mut MetaDataScopeObj {
    let off = std::mem::offset_of!(MetaDataScopeObj, vtbl_tables);
    (p as *mut u8).sub(off) as *mut MetaDataScopeObj
}

unsafe extern "win64" fn md_tables_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    md_import_qi(scope_from_tables(p), riid, ppv)
}
unsafe extern "win64" fn md_tables_add_ref(p: *mut c_void) -> u32 {
    md_import_add_ref(scope_from_tables(p))
}
unsafe extern "win64" fn md_tables_release(p: *mut c_void) -> u32 {
    md_import_release(scope_from_tables(p))
}
unsafe extern "win64" fn md_tables_get_string_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*scope_from_tables(p)).md.strings_heap.len() as u32);
    S_OK
}
unsafe extern "win64" fn md_tables_get_blob_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*scope_from_tables(p)).md.blob_heap.len() as u32);
    S_OK
}
unsafe extern "win64" fn md_tables_get_guid_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*scope_from_tables(p)).md.guid_heap.len() as u32);
    S_OK
}
unsafe extern "win64" fn md_tables_get_us_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*scope_from_tables(p)).md.us_heap.len() as u32);
    S_OK
}
unsafe extern "win64" fn md_tables_get_num_tables(_p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 45);
    S_OK
}

fn md_import_vtbl() -> *const usize {
    register_vtable_once(&MD_IMPORT_VTBL, || {
        let mut t = [md_not_impl as *const () as usize; 73];
        t[0] = md_import_qi as *const () as usize;
        t[1] = md_import_add_ref as *const () as usize;
        t[2] = md_import_release as *const () as usize;
        t[3] = md_import_close_enum as *const () as usize;
        t[9] = md_import_find_typedef_by_name as *const () as usize;
        t[10] = md_import_get_scope_props as *const () as usize;
        t[12] = md_import_get_typedef_props as *const () as usize;
        t[61] = md_import_is_valid_token as *const () as usize;
        t[71] = md_import_get_version_string as *const () as usize;
        t
    })
}

fn md_tables_vtbl() -> *const usize {
    register_vtable_once(&MD_TABLES_VTBL, || {
        let mut t = [md_not_impl as *const () as usize; 22];
        t[0] = md_tables_qi as *const () as usize;
        t[1] = md_tables_add_ref as *const () as usize;
        t[2] = md_tables_release as *const () as usize;
        t[3] = md_tables_get_string_heap_size as *const () as usize;
        t[4] = md_tables_get_blob_heap_size as *const () as usize;
        t[5] = md_tables_get_guid_heap_size as *const () as usize;
        t[6] = md_tables_get_us_heap_size as *const () as usize;
        t[7] = md_tables_get_num_tables as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IMetaDataDispenserEx (`MetaDataGetDispenser`)
// ---------------------------------------------------------------------------

struct MetaDataDispenserInner {
    options: Mutex<HashMap<Guid, [u8; 24]>>,
}

static DISPENSER_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe extern "win64" fn dispenser_qi(
    this: *mut ComObj<MetaDataDispenserInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMetaDataDispenser, IID_IMetaDataDispenserEx])
}

unsafe extern "win64" fn dispenser_define_scope(
    _this: *mut ComObj<MetaDataDispenserInner>,
    _rclsid: *const Guid,
    _create_flags: u32,
    _riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe fn open_metadata_bytes(
    bytes: &[u8],
    scope_name: String,
    riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    let md = match parse_metadata_bytes(bytes, scope_name) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let obj = Box::into_raw(Box::new(MetaDataScopeObj {
        vtbl_import: md_import_vtbl(),
        vtbl_tables: md_tables_vtbl(),
        refs: AtomicU32::new(1),
        md,
    }));
    let hr = md_import_qi(obj, riid, pp_unk);
    md_import_release(obj);
    hr
}

unsafe extern "win64" fn dispenser_open_scope(
    _this: *mut ComObj<MetaDataDispenserInner>,
    sz_scope: LPCWSTR,
    _open_flags: u32,
    riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_unk);
    if sz_scope.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let win_path = strings::from_wide(sz_scope);
    let Some(host_path): Option<PathBuf> = crate::path::to_host(&win_path) else {
        return HRESULT_ERROR_FILE_NOT_FOUND;
    };
    let Ok(bytes) = std::fs::read(&host_path) else {
        return HRESULT_ERROR_FILE_NOT_FOUND;
    };
    open_metadata_bytes(&bytes, win_path, riid, pp_unk)
}

unsafe extern "win64" fn dispenser_open_scope_on_memory(
    _this: *mut ComObj<MetaDataDispenserInner>,
    p_data: *const c_void,
    cb_data: u32,
    _open_flags: u32,
    riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_unk);
    if p_data.is_null() || cb_data == 0 || riid.is_null() {
        return E_INVALIDARG;
    }
    let bytes = std::slice::from_raw_parts(p_data as *const u8, cb_data as usize);
    open_metadata_bytes(bytes, String::from("<memory>"), riid, pp_unk)
}

unsafe extern "win64" fn dispenser_set_option(
    this: *mut ComObj<MetaDataDispenserInner>,
    option_id: *const Guid,
    value: *const u8,
) -> HRESULT {
    let Some(opt) = read_guid(option_id) else {
        return E_INVALIDARG;
    };
    if value.is_null() {
        return E_INVALIDARG;
    }
    let mut raw = [0u8; 24];
    std::ptr::copy_nonoverlapping(value, raw.as_mut_ptr(), 24);
    ComObj::inner(this)
        .options
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(opt, raw);
    S_OK
}

unsafe extern "win64" fn dispenser_get_option(
    this: *mut ComObj<MetaDataDispenserInner>,
    option_id: *const Guid,
    pvalue: *mut u8,
) -> HRESULT {
    let Some(opt) = read_guid(option_id) else {
        return E_INVALIDARG;
    };
    if pvalue.is_null() {
        return E_POINTER;
    }
    if let Some(raw) = ComObj::inner(this)
        .options
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&opt)
        .copied()
    {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), pvalue, 24);
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn dispenser_open_scope_on_itypeinfo(
    _this: *mut ComObj<MetaDataDispenserInner>,
    _p_iti: *mut c_void,
    _open_flags: u32,
    _riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn dispenser_get_cor_system_dir(
    _this: *mut ComObj<MetaDataDispenserInner>,
    sz_buf: *mut u16,
    cch_buf: u32,
    pch_buf: *mut u32,
) -> HRESULT {
    let dir = strings::to_wide_z("C:\\Windows\\System32\\");
    if !pch_buf.is_null() {
        std::ptr::write_unaligned(pch_buf, dir.len() as u32);
    }
    if !sz_buf.is_null() && cch_buf > 0 {
        let n = dir.len().min(cch_buf as usize);
        for i in 0..n {
            std::ptr::write_unaligned(sz_buf.add(i), dir[i]);
        }
        std::ptr::write_unaligned(sz_buf.add(n - 1), 0);
    }
    S_OK
}

unsafe extern "win64" fn dispenser_find_assembly(
    _this: *mut ComObj<MetaDataDispenserInner>,
    _app_base: LPCWSTR,
    _priv_bin: LPCWSTR,
    _global_bin: LPCWSTR,
    _asm_name: LPCWSTR,
    _name: *mut u16,
    _cch: u32,
    _pcch: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dispenser_find_assembly_module(
    _this: *mut ComObj<MetaDataDispenserInner>,
    _app_base: LPCWSTR,
    _priv_bin: LPCWSTR,
    _global_bin: LPCWSTR,
    _asm_name: LPCWSTR,
    _mod_name: LPCWSTR,
    _name: *mut u16,
    _cch: u32,
    _pcch: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

fn dispenser_vtbl() -> *const usize {
    register_vtable_once(&DISPENSER_VTBL, || {
        [
            dispenser_qi as *const () as usize,
            com_add_ref::<MetaDataDispenserInner> as *const () as usize,
            com_release::<MetaDataDispenserInner> as *const () as usize,
            dispenser_define_scope as *const () as usize,
            dispenser_open_scope as *const () as usize,
            dispenser_open_scope_on_memory as *const () as usize,
            dispenser_set_option as *const () as usize,
            dispenser_get_option as *const () as usize,
            dispenser_open_scope_on_itypeinfo as *const () as usize,
            dispenser_get_cor_system_dir as *const () as usize,
            dispenser_find_assembly as *const () as usize,
            dispenser_find_assembly_module as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_metadata_dispenser(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(
        dispenser_vtbl(),
        MetaDataDispenserInner {
            options: Mutex::new(HashMap::new()),
        },
    );
    let hr = dispenser_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn MetaDataGetDispenser(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    if clsid != CLSID_CorMetaDataDispenser && clsid != CLSID_CorMetaDataDispenserRuntime {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    create_metadata_dispenser(riid as *const Guid, ppv)
}

// ---------------------------------------------------------------------------
// API Contract Queries & Windows.Foundation.Metadata.ApiInformation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RoIsApiContractMajorVersionPresent(
    name: LPCWSTR,
    major_version: u16,
    present: *mut BOOL,
) -> HRESULT {
    if present.is_null() {
        return E_POINTER;
    }
    if name.is_null() {
        std::ptr::write_unaligned(present, FALSE);
        return E_INVALIDARG;
    }
    let cname = strings::from_wide(name);
    std::ptr::write_unaligned(present, contract_is_present(&cname, major_version, 0) as BOOL);
    S_OK
}

pub unsafe extern "win64" fn RoIsApiContractPresent(
    name: LPCWSTR,
    major_version: u16,
    minor_version: u16,
    present: *mut BOOL,
) -> HRESULT {
    if present.is_null() {
        return E_POINTER;
    }
    if name.is_null() {
        std::ptr::write_unaligned(present, FALSE);
        return E_INVALIDARG;
    }
    let cname = strings::from_wide(name);
    std::ptr::write_unaligned(
        present,
        contract_is_present(&cname, major_version, minor_version) as BOOL,
    );
    S_OK
}

#[repr(C)]
struct ApiInfoFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static API_INFO_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static API_INFO_STATICS_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

unsafe extern "win64" fn aif_qi(
    this: *mut ApiInfoFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        aif_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IApiInformationStatics {
        aif_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn aif_add_ref(this: *mut ApiInfoFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn aif_release(this: *mut ApiInfoFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn aif_get_iids(
    _this: *mut ApiInfoFactoryObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IApiInformationStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe extern "win64" fn aif_get_runtime_class_name(
    _this: *mut ApiInfoFactoryObj,
    class_name: *mut usize,
) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring("Windows.Foundation.Metadata.ApiInformation") {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn aif_get_trust_level(
    _this: *mut ApiInfoFactoryObj,
    trust: *mut i32,
) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, 0);
    S_OK
}

unsafe extern "win64" fn aif_activate_instance(
    _this: *mut ApiInfoFactoryObj,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe fn aif_from_statics(p: *mut c_void) -> *mut ApiInfoFactoryObj {
    let off = std::mem::offset_of!(ApiInfoFactoryObj, vtbl_statics);
    (p as *mut u8).sub(off) as *mut ApiInfoFactoryObj
}

unsafe extern "win64" fn ais_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    aif_qi(aif_from_statics(p), riid, ppv)
}
unsafe extern "win64" fn ais_add_ref(p: *mut c_void) -> u32 {
    aif_add_ref(aif_from_statics(p))
}
unsafe extern "win64" fn ais_release(p: *mut c_void) -> u32 {
    aif_release(aif_from_statics(p))
}
unsafe extern "win64" fn ais_get_iids(p: *mut c_void, count: *mut u32, iids: *mut *mut Guid) -> HRESULT {
    aif_get_iids(aif_from_statics(p), count, iids)
}
unsafe extern "win64" fn ais_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    aif_get_runtime_class_name(aif_from_statics(p), out)
}
unsafe extern "win64" fn ais_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    aif_get_trust_level(aif_from_statics(p), out)
}
unsafe extern "win64" fn ais_is_type_present(
    _p: *mut c_void,
    type_name: usize,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if type_name == 0 {
        return E_INVALIDARG;
    }
    let name = hstring_to_rust(type_name);
    let known = matches!(
        name.as_str(),
        "Windows.Foundation.PropertyValue"
            | "Windows.Foundation.Uri"
            | "Windows.Foundation.Metadata.ApiInformation"
    );
    std::ptr::write_unaligned(value, known as u8);
    S_OK
}
unsafe extern "win64" fn ais_is_member_false(
    _p: *mut c_void,
    type_name: usize,
    _member: usize,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if type_name == 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, 0);
    S_OK
}
unsafe extern "win64" fn ais_is_method_arity(
    _p: *mut c_void,
    type_name: usize,
    _method: usize,
    _arity: u32,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if type_name == 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, 0);
    S_OK
}
unsafe extern "win64" fn ais_is_contract_major(
    _p: *mut c_void,
    contract_name: usize,
    major: u16,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if contract_name == 0 {
        return E_INVALIDARG;
    }
    let name = hstring_to_rust(contract_name);
    std::ptr::write_unaligned(value, contract_is_present(&name, major, 0) as u8);
    S_OK
}
unsafe extern "win64" fn ais_is_contract_major_minor(
    _p: *mut c_void,
    contract_name: usize,
    major: u16,
    minor: u16,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if contract_name == 0 {
        return E_INVALIDARG;
    }
    let name = hstring_to_rust(contract_name);
    std::ptr::write_unaligned(value, contract_is_present(&name, major, minor) as u8);
    S_OK
}

fn api_info_factory_vtbl() -> *const usize {
    register_vtable_once(&API_INFO_FACTORY_VTBL, || {
        [
            aif_qi as *const () as usize,
            aif_add_ref as *const () as usize,
            aif_release as *const () as usize,
            aif_get_iids as *const () as usize,
            aif_get_runtime_class_name as *const () as usize,
            aif_get_trust_level as *const () as usize,
            aif_activate_instance as *const () as usize,
        ]
    })
}

fn api_info_statics_vtbl() -> *const usize {
    register_vtable_once(&API_INFO_STATICS_VTBL, || {
        [
            ais_qi as *const () as usize,
            ais_add_ref as *const () as usize,
            ais_release as *const () as usize,
            ais_get_iids as *const () as usize,
            ais_get_rcn as *const () as usize,
            ais_get_trust as *const () as usize,
            ais_is_type_present as *const () as usize,
            ais_is_member_false as *const () as usize,        // IsMethodPresent
            ais_is_method_arity as *const () as usize,        // IsMethodPresentWithArity
            ais_is_member_false as *const () as usize,        // IsEventPresent
            ais_is_member_false as *const () as usize,        // IsPropertyPresent
            ais_is_member_false as *const () as usize,        // IsReadOnlyPropertyPresent
            ais_is_member_false as *const () as usize,        // IsWriteablePropertyPresent
            ais_is_member_false as *const () as usize,        // IsEnumNamedValuePresent
            ais_is_contract_major as *const () as usize,      // IsApiContractPresentByMajor
            ais_is_contract_major_minor as *const () as usize, // IsApiContractPresentByMajorAndMinor
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == "Windows.Foundation.Metadata.ApiInformation" {
        let obj = Box::into_raw(Box::new(ApiInfoFactoryObj {
            vtbl_factory: api_info_factory_vtbl(),
            vtbl_statics: api_info_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = aif_qi(obj, iid, out);
        aif_release(obj);
        return Some(hr);
    }
    None
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    if let Some(hr) = try_get_activation_factory(&name, &IID_IActivationFactory, factory) {
        return hr;
    }
    // Delegate other WinRT foundation classes to combase::RoGetActivationFactory.
    let iid = IID_IActivationFactory.to_bytes();
    let hr = crate::misc::combase::RoGetActivationFactory(activatable_class_id, iid.as_ptr(), factory);
    if hr == crate::types::S_OK {
        S_OK
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_qi;

    unsafe fn parse_type_helper(s: &str) -> Result<Vec<String>, HRESULT> {
        let h = rust_to_hstring(s).unwrap();
        let mut count: u32 = 0;
        let mut parts: *mut usize = std::ptr::null_mut();
        let hr = RoParseTypeName(h, &mut count, &mut parts);
        let _ = WindowsDeleteString(h);
        if hr < 0 {
            return Err(hr);
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let ph = std::ptr::read_unaligned(parts.add(i));
            out.push(hstring_to_rust(ph));
            let _ = WindowsDeleteString(ph);
        }
        CoTaskMemFree(parts as *mut c_void);
        Ok(out)
    }

    #[test]
    fn ro_parse_type_name_simple_and_nested_generics() {
        unsafe {
            assert_eq!(
                parse_type_helper("Windows.Foundation.Uri").unwrap(),
                vec!["Windows.Foundation.Uri"]
            );
            assert_eq!(
                parse_type_helper("Windows.Foundation.Collections.IVector`1<Windows.Foundation.Uri>")
                    .unwrap(),
                vec![
                    "Windows.Foundation.Collections.IVector`1",
                    "Windows.Foundation.Uri",
                ]
            );
            assert_eq!(
                parse_type_helper(
                    "Windows.Foundation.Collections.IMap`2<String, Windows.Foundation.Collections.IVector`1<Int32>>"
                )
                .unwrap(),
                vec![
                    "Windows.Foundation.Collections.IMap`2",
                    "String",
                    "Windows.Foundation.Collections.IVector`1",
                    "Int32",
                ]
            );
            // Trailing space after '>' is valid per Wine tests; leading space is rejected.
            assert_eq!(
                parse_type_helper("Foo`1< Bar > ").unwrap(),
                vec!["Foo`1", "Bar"]
            );
            assert_eq!(parse_type_helper(" Foo"), Err(RO_E_METADATA_INVALID_TYPE_FORMAT));
            assert_eq!(parse_type_helper("Foo`0<Bar>"), Err(RO_E_METADATA_INVALID_TYPE_FORMAT));
            assert_eq!(parse_type_helper("Foo`2<Bar>"), Err(RO_E_METADATA_INVALID_TYPE_FORMAT));
            assert_eq!(parse_type_helper("Foo`1<Bar"), Err(RO_E_METADATA_INVALID_TYPE_FORMAT));
            assert_eq!(parse_type_helper("Foo Bar"), Err(RO_E_METADATA_INVALID_TYPE_FORMAT));
            assert_eq!(parse_type_helper(""), Err(E_INVALIDARG));
        }
    }

    #[test]
    fn ro_resolve_namespace_with_temp_winmd_dir() {
        let dir = std::env::temp_dir().join(format!("wintypes_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Windows.UI.Xaml.winmd"), b"dummy").unwrap();
        std::fs::write(dir.join("Windows.UI.Input.winmd"), b"dummy").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("Y:\\WintypesNsTest", &dir);
        let win_dir = crate::path::to_win(&dir).expect("scoped mount resolves temp dir");

        unsafe {
            let ns = rust_to_hstring("Windows.UI").unwrap();
            let dir_h = rust_to_hstring(&win_dir).unwrap();
            let mut fcount: u32 = 0;
            let mut fpaths: *mut usize = std::ptr::null_mut();
            let mut scount: u32 = 0;
            let mut subs: *mut usize = std::ptr::null_mut();

            assert_eq!(
                RoResolveNamespace(
                    ns,
                    dir_h,
                    0,
                    std::ptr::null(),
                    &mut fcount,
                    &mut fpaths,
                    &mut scount,
                    &mut subs,
                ),
                S_OK
            );
            assert_eq!(fcount, 2);
            assert_eq!(scount, 2);
            let mut sub_names = Vec::new();
            for i in 0..scount as usize {
                let sh = std::ptr::read_unaligned(subs.add(i));
                sub_names.push(hstring_to_rust(sh));
                let _ = WindowsDeleteString(sh);
            }
            assert_eq!(sub_names, vec!["Input", "Xaml"]);
            for i in 0..fcount as usize {
                let _ = WindowsDeleteString(std::ptr::read_unaligned(fpaths.add(i)));
            }
            CoTaskMemFree(fpaths as *mut c_void);
            CoTaskMemFree(subs as *mut c_void);
            let _ = WindowsDeleteString(ns);
            let _ = WindowsDeleteString(dir_h);

            // Missing namespace returns RO_E_METADATA_NAME_NOT_FOUND
            let missing = rust_to_hstring("Nonexistent.Namespace").unwrap();
            let mut mc: u32 = 0;
            let mut mp: *mut usize = std::ptr::null_mut();
            assert_eq!(
                RoResolveNamespace(
                    missing,
                    0,
                    0,
                    std::ptr::null(),
                    &mut mc,
                    &mut mp,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                RO_E_METADATA_NAME_NOT_FOUND
            );
            let _ = WindowsDeleteString(missing);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_dispenser_and_bsjb_scope() {
        // Construct a minimal valid ECMA-335 BSJB metadata blob with #Strings and #~ (1 TypeDef).
        let mut strings_heap = vec![0u8];
        let name_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Widget\0");
        let ns_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Demo.App\0");
        while strings_heap.len() % 4 != 0 {
            strings_heap.push(0);
        }

        let mut tilde = vec![0u8; 24];
        tilde[4] = 2; // MajorVersion
        tilde[5] = 0; // MinorVersion
        tilde[6] = 0; // HeapSizes (all 2-byte)
        // Valid mask: bit 2 (TypeDef)
        tilde[8..16].copy_from_slice(&(1u64 << 2).to_le_bytes());
        // Row count for TypeDef = 1
        tilde.extend_from_slice(&1u32.to_le_bytes());
        // TypeDef row: Flags(4) + Name(2) + Namespace(2) + Extends(2) + FieldList(2) + MethodList(2) = 14 bytes
        tilde.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // Public
        tilde.extend_from_slice(&name_off.to_le_bytes());
        tilde.extend_from_slice(&ns_off.to_le_bytes());
        tilde.extend_from_slice(&0u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        while tilde.len() % 4 != 0 {
            tilde.push(0);
        }

        let mut blob = Vec::new();
        blob.extend_from_slice(b"BSJB");
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        let ver = b"WindowsRuntime 1.4\0\0"; // 20 bytes (4-byte aligned)
        blob.extend_from_slice(&(ver.len() as u32).to_le_bytes());
        blob.extend_from_slice(ver);
        blob.extend_from_slice(&0u16.to_le_bytes()); // flags
        blob.extend_from_slice(&2u16.to_le_bytes()); // 2 streams

        // Stream headers: "#Strings\0" (padded to 12 bytes) and "#~\0\0" (4 bytes)
        let sh1_len = 8 + 12;
        let sh2_len = 8 + 4;
        let str_off = (blob.len() + sh1_len + sh2_len) as u32;
        let tilde_off = str_off + strings_heap.len() as u32;

        blob.extend_from_slice(&str_off.to_le_bytes());
        blob.extend_from_slice(&(strings_heap.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#Strings\0\0\0\0");

        blob.extend_from_slice(&tilde_off.to_le_bytes());
        blob.extend_from_slice(&(tilde.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#~\0\0");

        blob.extend_from_slice(&strings_heap);
        blob.extend_from_slice(&tilde);

        unsafe {
            let mut disp: *mut c_void = std::ptr::null_mut();
            let clsid = CLSID_CorMetaDataDispenser.to_bytes();
            let iid = IID_IMetaDataDispenserEx.to_bytes();
            assert_eq!(MetaDataGetDispenser(clsid.as_ptr(), iid.as_ptr(), &mut disp), S_OK);
            assert!(!disp.is_null());

            // OpenScopeOnMemory -> IMetaDataImport
            let mut import: *mut c_void = std::ptr::null_mut();
            let iid_imp = IID_IMetaDataImport;
            let hr = call_com_args(
                disp,
                5, // OpenScopeOnMemory
                &[
                    blob.as_ptr() as u64,
                    blob.len() as u64,
                    0,
                    (&iid_imp as *const Guid) as u64,
                    (&mut import as *mut *mut c_void) as u64,
                ],
            );
            assert_eq!(hr, S_OK);
            assert!(!import.is_null());

            let target = strings::to_wide_z("Demo.App.Widget");
            let mut token: u32 = 0;
            let fhr = call_com_args(
                import,
                9, // FindTypeDefByName
                &[target.as_ptr() as u64, 0, (&mut token as *mut u32) as u64],
            );
            assert_eq!(fhr, S_OK);
            assert_eq!(token, 0x0200_0001);

            // QI for IMetaDataTables and check string heap size
            let mut tables: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(import, &IID_IMetaDataTables, &mut tables), S_OK);
            let mut str_sz: u32 = 0;
            let shr = call_com_args(tables, 3, &[(&mut str_sz as *mut u32) as u64]);
            assert_eq!(shr, S_OK);
            assert_eq!(str_sz as usize, strings_heap.len());

            com_call_release(tables);
            com_call_release(import);
            com_call_release(disp);
        }
    }

    #[test]
    fn api_information_contract_checks() {
        unsafe {
            let name = strings::to_wide_z("Windows.Foundation.UniversalApiContract");
            let mut present: BOOL = FALSE;
            assert_eq!(RoIsApiContractMajorVersionPresent(name.as_ptr(), 10, &mut present), S_OK);
            assert_eq!(present, TRUE);
            assert_eq!(RoIsApiContractMajorVersionPresent(name.as_ptr(), 99, &mut present), S_OK);
            assert_eq!(present, FALSE);

            // Activate ApiInformation via combase::RoGetActivationFactory
            let cls = rust_to_hstring("Windows.Foundation.Metadata.ApiInformation").unwrap();
            let mut statics: *mut c_void = std::ptr::null_mut();
            let iid = IID_IApiInformationStatics.to_bytes();
            assert_eq!(
                crate::misc::combase::RoGetActivationFactory(cls, iid.as_ptr(), &mut statics),
                S_OK
            );
            let contract_h = rust_to_hstring("Windows.Foundation.UniversalApiContract").unwrap();
            let mut ok: u8 = 0;
            let hr = call_com_args(
                statics,
                14, // IsApiContractPresentByMajor
                &[contract_h as u64, 8, (&mut ok as *mut u8) as u64],
            );
            assert_eq!(hr, S_OK);
            assert_eq!(ok, 1);
            com_call_release(statics);
            let _ = WindowsDeleteString(contract_h);
            let _ = WindowsDeleteString(cls);
        }
    }

    #[test]
    fn wintypes_exports_and_ro_get_metadata_file() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "wintypes.dll")
            .expect("wintypes.dll registered");
        for req in [
            "RoParseTypeName",
            "RoResolveNamespace",
            "RoGetMetaDataFile",
            "MetaDataGetDispenser",
            "RoIsApiContractPresent",
            "DllGetActivationFactory",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "wintypes.dll missing export {req}"
            );
        }

        // Write a real BSJB .winmd file to a temp dir and verify RoGetMetaDataFile resolves it!
        let dir = std::env::temp_dir().join(format!("wintypes_gmdf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut strings_heap = vec![0u8];
        let name_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Gadget\0");
        let ns_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Acme.Tools\0");
        while strings_heap.len() % 4 != 0 {
            strings_heap.push(0);
        }
        let mut tilde = vec![0u8; 24];
        tilde[4] = 2;
        tilde[8..16].copy_from_slice(&(1u64 << 2).to_le_bytes());
        tilde.extend_from_slice(&1u32.to_le_bytes());
        tilde.extend_from_slice(&0x0000_0001u32.to_le_bytes());
        tilde.extend_from_slice(&name_off.to_le_bytes());
        tilde.extend_from_slice(&ns_off.to_le_bytes());
        tilde.extend_from_slice(&0u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        while tilde.len() % 4 != 0 {
            tilde.push(0);
        }
        let mut blob = Vec::new();
        blob.extend_from_slice(b"BSJB");
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        let ver = b"WindowsRuntime 1.4\0\0";
        blob.extend_from_slice(&(ver.len() as u32).to_le_bytes());
        blob.extend_from_slice(ver);
        blob.extend_from_slice(&0u16.to_le_bytes());
        blob.extend_from_slice(&2u16.to_le_bytes());
        let str_off = (blob.len() + 20 + 12) as u32;
        let tilde_off = str_off + strings_heap.len() as u32;
        blob.extend_from_slice(&str_off.to_le_bytes());
        blob.extend_from_slice(&(strings_heap.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#Strings\0\0\0\0");
        blob.extend_from_slice(&tilde_off.to_le_bytes());
        blob.extend_from_slice(&(tilde.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#~\0\0");
        blob.extend_from_slice(&strings_heap);
        blob.extend_from_slice(&tilde);

        std::fs::write(dir.join("Acme.Tools.winmd"), &blob).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("C:\\Windows\\System32\\WinMetadata", &dir);

        unsafe {
            let type_h = rust_to_hstring("Acme.Tools.Gadget").unwrap();
            let mut md_path: usize = 0;
            let mut md_imp: *mut c_void = std::ptr::null_mut();
            let mut tok: u32 = 0;
            assert_eq!(
                RoGetMetaDataFile(
                    type_h,
                    std::ptr::null_mut(),
                    &mut md_path,
                    &mut md_imp,
                    &mut tok,
                ),
                S_OK
            );
            assert!(hstring_to_rust(md_path).ends_with("Acme.Tools.winmd"));
            assert_eq!(tok, 0x0200_0001);
            assert!(!md_imp.is_null());
            com_call_release(md_imp);
            let _ = WindowsDeleteString(md_path);
            let _ = WindowsDeleteString(type_h);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_import_vtable_slots_and_malformed_pe_overflow() {
        // 1. Malformed PE section header whose raw_ptr + (rva - v_addr) would overflow u32.
        let mut bad_pe = vec![0u8; 0x300];
        bad_pe[0..2].copy_from_slice(b"MZ");
        bad_pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bad_pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        bad_pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // num_sections = 1
        bad_pe[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // opt_size
        let opt_off = 0x98usize;
        bad_pe[opt_off..opt_off + 2].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
        let dd14 = opt_off + 112 + 14 * 8;
        bad_pe[dd14..dd14 + 4].copy_from_slice(&0x2010u32.to_le_bytes()); // cli_rva
        let sec = opt_off + 0xF0;
        bad_pe[sec + 8..sec + 12].copy_from_slice(&0x1000u32.to_le_bytes()); // v_size
        bad_pe[sec + 12..sec + 16].copy_from_slice(&0x2000u32.to_le_bytes()); // v_addr
        bad_pe[sec + 16..sec + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // raw_size
        bad_pe[sec + 20..sec + 24].copy_from_slice(&0xFFFF_FFF8u32.to_le_bytes()); // raw_ptr overflows +0x10
        assert_eq!(locate_bsjb(&bad_pe), None);

        // 2. Verify IMetaDataImport::IsValidToken at slot 61 and IMetaDataImport2::GetVersionString at slot 71.
        let mut strings_heap = vec![0u8];
        let name_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Alpha\0");
        let ns_off = strings_heap.len() as u16;
        strings_heap.extend_from_slice(b"Test.Ns\0");
        while strings_heap.len() % 4 != 0 {
            strings_heap.push(0);
        }
        let mut tilde = vec![0u8; 24];
        tilde[4] = 2;
        tilde[8..16].copy_from_slice(&(1u64 << 2).to_le_bytes());
        tilde.extend_from_slice(&1u32.to_le_bytes());
        tilde.extend_from_slice(&0x0000_0001u32.to_le_bytes());
        tilde.extend_from_slice(&name_off.to_le_bytes());
        tilde.extend_from_slice(&ns_off.to_le_bytes());
        tilde.extend_from_slice(&0u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        tilde.extend_from_slice(&1u16.to_le_bytes());
        while tilde.len() % 4 != 0 {
            tilde.push(0);
        }
        let mut blob = Vec::new();
        blob.extend_from_slice(b"BSJB");
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        let ver = b"WindowsRuntime 1.4\0\0";
        blob.extend_from_slice(&(ver.len() as u32).to_le_bytes());
        blob.extend_from_slice(ver);
        blob.extend_from_slice(&0u16.to_le_bytes());
        blob.extend_from_slice(&2u16.to_le_bytes());
        let str_off = (blob.len() + 20 + 12) as u32;
        let tilde_off = str_off + strings_heap.len() as u32;
        blob.extend_from_slice(&str_off.to_le_bytes());
        blob.extend_from_slice(&(strings_heap.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#Strings\0\0\0\0");
        blob.extend_from_slice(&tilde_off.to_le_bytes());
        blob.extend_from_slice(&(tilde.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#~\0\0");
        blob.extend_from_slice(&strings_heap);
        blob.extend_from_slice(&tilde);

        unsafe {
            let mut disp: *mut c_void = std::ptr::null_mut();
            let clsid = CLSID_CorMetaDataDispenser.to_bytes();
            let iid = IID_IMetaDataDispenserEx.to_bytes();
            assert_eq!(MetaDataGetDispenser(clsid.as_ptr(), iid.as_ptr(), &mut disp), S_OK);
            let mut imp2: *mut c_void = std::ptr::null_mut();
            let iid_imp2 = IID_IMetaDataImport2;
            assert_eq!(
                call_com_args(
                    disp,
                    5,
                    &[
                        blob.as_ptr() as u64,
                        blob.len() as u64,
                        0,
                        (&iid_imp2 as *const Guid) as u64,
                        (&mut imp2 as *mut *mut c_void) as u64,
                    ],
                ),
                S_OK
            );

            // Slot 61 = IMetaDataImport::IsValidToken
            assert_eq!(call_com_args(imp2, 61, &[0x0200_0001]) as BOOL, TRUE);
            assert_eq!(call_com_args(imp2, 61, &[0x0200_9999]) as BOOL, FALSE);
            // Slot 63 = GetNativeCallConvFromSig (unimplemented stub -> E_NOTIMPL, NOT IsValidToken)
            assert_eq!(call_com_args(imp2, 63, &[0, 0, 0]), E_NOTIMPL);
            // Slot 71 = IMetaDataImport2::GetVersionString
            let mut vbuf = [0u16; 64];
            let mut vlen: u32 = 0;
            assert_eq!(
                call_com_args(
                    imp2,
                    71,
                    &[vbuf.as_mut_ptr() as u64, 64, (&mut vlen as *mut u32) as u64],
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(vbuf.as_ptr()), "WindowsRuntime 1.4");

            com_call_release(imp2);
            com_call_release(disp);
        }
    }
}
