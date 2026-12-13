// Ported from Wine 11.23 dlls/apphelp/ (LGPL-2.1-or-later)
//! `apphelp.dll`: Application Compatibility (Shim Database / SDB & AppHelp checks).
//!
//! Supports `SdbInitDatabase` / `SdbReleaseDatabase`, `SdbOpenDatabase` / `SdbCloseDatabase`
//! (with binary `.sdb` `sdbf` header & tag-tree parsing), `SdbGetAppPatchDir`, `SdbTagToString`,
//! `SdbGetTagFromTagID`, `SdbGetFirstChild` / `SdbGetNextChild` / `SdbFindFirstTag` /
//! `SdbFindNextTag`, `ApphelpCheckShellObject`, `ApphelpCheckInstallShieldPackage`,
//! `ApphelpCheckMsiPackage`, `ShimFlushCache`, and per-executable compatibility layer storage.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{read_guid, write_guid, Guid};
use crate::strings::{
    le_u16, le_u32, le_u64, read_wide_z_opt, to_wide_z, write_wide_z,
};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// SDB Constants & Tag Types (sdbapi / appcompatapi)
// ---------------------------------------------------------------------------

pub const TAGID_NULL: u32 = 0;
pub const TAGID_ROOT: u32 = 0;

pub const TAG_TYPE_MASK: u16 = 0xF000;
pub const TAG_TYPE_NULL: u16 = 0x1000;
pub const TAG_TYPE_BYTE: u16 = 0x2000;
pub const TAG_TYPE_WORD: u16 = 0x3000;
pub const TAG_TYPE_DWORD: u16 = 0x4000;
pub const TAG_TYPE_QWORD: u16 = 0x5000;
pub const TAG_TYPE_STRINGREF: u16 = 0x6000;
pub const TAG_TYPE_LIST: u16 = 0x7000;
pub const TAG_TYPE_STRING: u16 = 0x8000;
pub const TAG_TYPE_BINARY: u16 = 0x9000;

pub const TAG_NULL: u16 = 0x0000;
pub const TAG_DATABASE: u16 = 0x7001;
pub const TAG_LIBRARY: u16 = 0x7002;
pub const TAG_INEXCLUDE: u16 = 0x7003;
pub const TAG_SHIM: u16 = 0x7004;
pub const TAG_PATCH: u16 = 0x7005;
pub const TAG_APP: u16 = 0x7006;
pub const TAG_EXE: u16 = 0x7007;
pub const TAG_MATCHING_FILE: u16 = 0x7008;
pub const TAG_SHIM_REF: u16 = 0x7009;
pub const TAG_PATCH_REF: u16 = 0x700A;
pub const TAG_LAYER: u16 = 0x700B;
pub const TAG_FILE: u16 = 0x700C;
pub const TAG_APPHELP: u16 = 0x700D;
pub const TAG_LINK: u16 = 0x700E;
pub const TAG_DATA: u16 = 0x700F;
pub const TAG_MSI_TRANSFORM: u16 = 0x7010;
pub const TAG_MSI_TRANSFORM_REF: u16 = 0x7011;
pub const TAG_MSI_PACKAGE: u16 = 0x7012;
pub const TAG_FLAG: u16 = 0x7013;
pub const TAG_FLAG_REF: u16 = 0x7015;
pub const TAG_STRINGTABLE: u16 = 0x7801;
pub const TAG_INDEXES: u16 = 0x7802;
pub const TAG_INDEX: u16 = 0x7803;

pub const TAG_NAME: u16 = 0x6001;
pub const TAG_DESCRIPTION: u16 = 0x6002;
pub const TAG_MODULE: u16 = 0x6003;
pub const TAG_API: u16 = 0x6004;
pub const TAG_VENDOR: u16 = 0x6005;
pub const TAG_APP_NAME: u16 = 0x6006;
pub const TAG_COMMAND_LINE: u16 = 0x6008;
pub const TAG_COMPANY_NAME: u16 = 0x6009;
pub const TAG_DLLFILE: u16 = 0x600A;
pub const TAG_WILDCARD_NAME: u16 = 0x600B;
pub const TAG_PRODUCT_NAME: u16 = 0x6010;
pub const TAG_PRODUCT_VERSION: u16 = 0x6011;
pub const TAG_FILE_DESCRIPTION: u16 = 0x6012;
pub const TAG_FILE_VERSION: u16 = 0x6013;
pub const TAG_ORIGINAL_FILENAME: u16 = 0x6014;
pub const TAG_INTERNAL_NAME: u16 = 0x6015;
pub const TAG_LEGAL_COPYRIGHT: u16 = 0x6016;
pub const TAG_16BIT_DESCRIPTION: u16 = 0x6017;
pub const TAG_APPHELP_DETAILS: u16 = 0x6018;
pub const TAG_LINK_URL: u16 = 0x6019;
pub const TAG_LINK_TEXT: u16 = 0x601A;
pub const TAG_APPHELP_TITLE: u16 = 0x601B;
pub const TAG_APPHELP_CONTACT: u16 = 0x601C;
pub const TAG_SXS_MANIFEST: u16 = 0x601D;

pub const TAG_SIZE: u16 = 0x4001;
pub const TAG_OFFSET: u16 = 0x4002;
pub const TAG_CHECKSUM: u16 = 0x4003;
pub const TAG_SHIM_TAGID: u16 = 0x4004;
pub const TAG_PATCH_TAGID: u16 = 0x4005;
pub const TAG_MODULE_TYPE: u16 = 0x4006;
pub const TAG_VERDATEHI: u16 = 0x4007;
pub const TAG_VERDATELO: u16 = 0x4008;
pub const TAG_VERFILEOS: u16 = 0x4009;
pub const TAG_VERFILETYPE: u16 = 0x400A;
pub const TAG_PE_CHECKSUM: u16 = 0x400B;
pub const TAG_PREVOSMAJORVER: u16 = 0x400C;
pub const TAG_PREVOSMINORVER: u16 = 0x400D;
pub const TAG_PREVOSPLATFORMID: u16 = 0x400E;
pub const TAG_PREVOSBUILDNO: u16 = 0x400F;
pub const TAG_PROBLEMSEVERITY: u16 = 0x4010;
pub const TAG_HTMLHELPID: u16 = 0x4011;
pub const TAG_INDEX_FLAGS: u16 = 0x4012;
pub const TAG_FLAGS: u16 = 0x4013;
pub const TAG_VALUETYPE: u16 = 0x4014;
pub const TAG_DATA_DWORD: u16 = 0x4015;
pub const TAG_LAYER_TAGID: u16 = 0x4016;
pub const TAG_OS_PLATFORM: u16 = 0x4023;

pub const TAG_TIME: u16 = 0x5001;
pub const TAG_BIN_FILE_VERSION: u16 = 0x5002;
pub const TAG_BIN_PRODUCT_VERSION: u16 = 0x5003;
pub const TAG_MODTIME: u16 = 0x5004;
pub const TAG_FLAG_MASK_KERNEL: u16 = 0x5005;
pub const TAG_UPTO_BIN_PRODUCT_VERSION: u16 = 0x5006;
pub const TAG_DATA_QWORD: u16 = 0x5007;
pub const TAG_FLAG_MASK_USER: u16 = 0x5008;
pub const TAG_FLAGS_NTVDM1: u16 = 0x5009;
pub const TAG_FLAGS_NTVDM2: u16 = 0x500A;
pub const TAG_FLAGS_NTVDM3: u16 = 0x500B;
pub const TAG_FLAG_MASK_SHELL: u16 = 0x500C;
pub const TAG_UPTO_BIN_FILE_VERSION: u16 = 0x500D;

pub const TAG_STRINGTABLE_ITEM: u16 = 0x8801;
pub const TAG_PATCH_BITS: u16 = 0x9002;
pub const TAG_FILE_BITS: u16 = 0x9003;
pub const TAG_EXE_ID: u16 = 0x9004;
pub const TAG_DATA_BITS: u16 = 0x9005;
pub const TAG_MSI_PACKAGE_ID: u16 = 0x9006;
pub const TAG_DATABASE_ID: u16 = 0x9007;

pub const SDB_DATABASE_MAIN_SHIM: u32 = 0x8003_0000;
pub const SDB_DATABASE_MAIN_MSI: u32 = 0x8002_0000;
pub const SDB_DATABASE_MAIN_DRIVERS: u32 = 0x8004_0000;
pub const HID_DOS_PATHS: u32 = 0x0000_0001;
pub const HID_DATABASE_FULLPATH: u32 = 0x0000_0002;

pub const SDB_HEADER_SIZE: usize = 12;

// ---------------------------------------------------------------------------
// Internal SDB state & binary parser
// ---------------------------------------------------------------------------

struct PdbData {
    major_version: u32,
    minor_version: u32,
    bytes: Vec<u8>,
    stringtable_id: u32,
    /// Stable wide string cache for `SdbGetStringTagPtr`
    wide_cache: HashMap<u32, Box<[u16]>>,
}

impl PdbData {
    fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() < SDB_HEADER_SIZE {
            return None;
        }
        let major = le_u32(&bytes, 0)?;
        let minor = le_u32(&bytes, 4)?;
        if &bytes[8..12] != b"sdbf" {
            return None;
        }
        let mut pdb = Self {
            major_version: major,
            minor_version: minor,
            bytes,
            stringtable_id: TAGID_NULL,
            wide_cache: HashMap::new(),
        };
        // Locate top-level TAG_STRINGTABLE if present.
        let mut cur = pdb.first_child(TAGID_ROOT);
        while cur != TAGID_NULL {
            if pdb.tag_at(cur) == TAG_STRINGTABLE {
                pdb.stringtable_id = cur;
                break;
            }
            cur = pdb.next_child(TAGID_ROOT, cur);
        }
        Some(pdb)
    }

    fn empty() -> Self {
        let mut bytes = Vec::with_capacity(SDB_HEADER_SIZE);
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(b"sdbf");
        Self {
            major_version: 2,
            minor_version: 1,
            bytes,
            stringtable_id: TAGID_NULL,
            wide_cache: HashMap::new(),
        }
    }

    fn tag_at(&self, tagid: u32) -> u16 {
        let off = tagid as usize;
        if off < SDB_HEADER_SIZE || off + 2 > self.bytes.len() {
            return TAG_NULL;
        }
        le_u16(&self.bytes, off).unwrap_or(TAG_NULL)
    }

    /// Returns `(payload_offset, payload_size, total_record_size)`.
    fn record_bounds(&self, tagid: u32) -> Option<(usize, usize, usize)> {
        let off = tagid as usize;
        if off < SDB_HEADER_SIZE || off + 2 > self.bytes.len() {
            return None;
        }
        let tag = le_u16(&self.bytes, off)?;
        match tag & TAG_TYPE_MASK {
            TAG_TYPE_NULL => Some((off + 2, 0, 2)),
            TAG_TYPE_BYTE => (off + 3 <= self.bytes.len()).then_some((off + 2, 1, 3)),
            TAG_TYPE_WORD => (off + 4 <= self.bytes.len()).then_some((off + 2, 2, 4)),
            TAG_TYPE_DWORD | TAG_TYPE_STRINGREF => {
                (off + 6 <= self.bytes.len()).then_some((off + 2, 4, 6))
            }
            TAG_TYPE_QWORD => (off + 10 <= self.bytes.len()).then_some((off + 2, 8, 10)),
            TAG_TYPE_LIST | TAG_TYPE_STRING | TAG_TYPE_BINARY => {
                let sz = le_u32(&self.bytes, off + 2)? as usize;
                let end = off.checked_add(6)?.checked_add(sz)?;
                (end <= self.bytes.len()).then_some((off + 6, sz, 6 + sz))
            }
            _ => None,
        }
    }

    fn container_range(&self, parent: u32) -> Option<(usize, usize)> {
        if parent == TAGID_ROOT {
            Some((SDB_HEADER_SIZE, self.bytes.len()))
        } else {
            let tag = self.tag_at(parent);
            if (tag & TAG_TYPE_MASK) != TAG_TYPE_LIST {
                return None;
            }
            let (payload, sz, _) = self.record_bounds(parent)?;
            Some((payload, payload + sz))
        }
    }

    fn first_child(&self, parent: u32) -> u32 {
        let Some((start, end)) = self.container_range(parent) else {
            return TAGID_NULL;
        };
        if start < end && self.record_bounds(start as u32).is_some() {
            start as u32
        } else {
            TAGID_NULL
        }
    }

    fn next_child(&self, parent: u32, prev: u32) -> u32 {
        let Some((start, end)) = self.container_range(parent) else {
            return TAGID_NULL;
        };
        let p = prev as usize;
        if p < start || p >= end {
            return TAGID_NULL;
        }
        let Some((_, _, rec_sz)) = self.record_bounds(prev) else {
            return TAGID_NULL;
        };
        let next = p + rec_sz;
        if next < end && self.record_bounds(next as u32).is_some() {
            next as u32
        } else {
            TAGID_NULL
        }
    }

    fn read_dword(&self, tagid: u32, default: u32) -> u32 {
        let tag = self.tag_at(tagid);
        if (tag & TAG_TYPE_MASK) != TAG_TYPE_DWORD {
            return default;
        }
        self.record_bounds(tagid)
            .and_then(|(off, _, _)| le_u32(&self.bytes, off))
            .unwrap_or(default)
    }

    fn read_qword(&self, tagid: u32, default: u64) -> u64 {
        let tag = self.tag_at(tagid);
        if (tag & TAG_TYPE_MASK) != TAG_TYPE_QWORD {
            return default;
        }
        self.record_bounds(tagid)
            .and_then(|(off, _, _)| le_u64(&self.bytes, off))
            .unwrap_or(default)
    }

    fn read_byte(&self, tagid: u32, default: u8) -> u8 {
        let tag = self.tag_at(tagid);
        if (tag & TAG_TYPE_MASK) != TAG_TYPE_BYTE {
            return default;
        }
        self.record_bounds(tagid)
            .and_then(|(off, _, _)| self.bytes.get(off).copied())
            .unwrap_or(default)
    }

    fn read_string(&self, tagid: u32) -> Option<String> {
        let tag = self.tag_at(tagid);
        let actual_id = match tag & TAG_TYPE_MASK {
            TAG_TYPE_STRING => tagid,
            TAG_TYPE_STRINGREF => {
                let (off, _, _) = self.record_bounds(tagid)?;
                let rel = le_u32(&self.bytes, off)?;
                if self.stringtable_id == TAGID_NULL {
                    return None;
                }
                let (st_payload, _, _) = self.record_bounds(self.stringtable_id)?;
                (st_payload as u32).checked_add(rel)?
            }
            _ => return None,
        };
        let (off, sz, _) = self.record_bounds(actual_id)?;
        let slice = self.bytes.get(off..off + sz)?;
        let mut units = Vec::with_capacity(sz / 2);
        let mut i = 0;
        while i + 1 < slice.len() {
            let u = u16::from_le_bytes([slice[i], slice[i + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
            i += 2;
        }
        Some(String::from_utf16_lossy(&units))
    }

    fn get_string_ptr(&mut self, tagid: u32) -> *const u16 {
        if let Some(cached) = self.wide_cache.get(&tagid) {
            return cached.as_ptr();
        }
        let Some(s) = self.read_string(tagid) else {
            return std::ptr::null();
        };
        let boxed = to_wide_z(&s).into_boxed_slice();
        let ptr = boxed.as_ptr();
        self.wide_cache.insert(tagid, boxed);
        ptr
    }
}

struct HsdbContext {
    main_pdb: usize,
}

#[derive(Default)]
struct ApphelpState {
    pdbs: HashMap<usize, PdbData>,
    hsdbs: HashMap<usize, HsdbContext>,
    /// Key: (machine: bool, uppercase exe path) -> layer string
    perm_layers: HashMap<(bool, String), String>,
}

fn apphelp_state() -> &'static Mutex<ApphelpState> {
    static S: OnceLock<Mutex<ApphelpState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(ApphelpState::default()))
}

static NEXT_SDB_HANDLE: AtomicUsize = AtomicUsize::new(0x5344_4200);

fn alloc_handle() -> usize {
    NEXT_SDB_HANDLE.fetch_add(8, Ordering::Relaxed)
}

fn tag_name_str(tag: u16) -> &'static str {
    match tag {
        TAG_DATABASE => "DATABASE",
        TAG_LIBRARY => "LIBRARY",
        TAG_INEXCLUDE => "INEXCLUDE",
        TAG_SHIM => "SHIM",
        TAG_PATCH => "PATCH",
        TAG_APP => "APP",
        TAG_EXE => "EXE",
        TAG_MATCHING_FILE => "MATCHING_FILE",
        TAG_SHIM_REF => "SHIM_REF",
        TAG_PATCH_REF => "PATCH_REF",
        TAG_LAYER => "LAYER",
        TAG_FILE => "FILE",
        TAG_APPHELP => "APPHELP",
        TAG_LINK => "LINK",
        TAG_DATA => "DATA",
        TAG_MSI_TRANSFORM => "MSI_TRANSFORM",
        TAG_MSI_TRANSFORM_REF => "MSI_TRANSFORM_REF",
        TAG_MSI_PACKAGE => "MSI_PACKAGE",
        TAG_FLAG => "FLAG",
        TAG_FLAG_REF => "FLAG_REF",
        TAG_STRINGTABLE => "STRINGTABLE",
        TAG_INDEXES => "INDEXES",
        TAG_INDEX => "INDEX",
        TAG_NAME => "NAME",
        TAG_DESCRIPTION => "DESCRIPTION",
        TAG_MODULE => "MODULE",
        TAG_API => "API",
        TAG_VENDOR => "VENDOR",
        TAG_APP_NAME => "APP_NAME",
        TAG_COMMAND_LINE => "COMMAND_LINE",
        TAG_COMPANY_NAME => "COMPANY_NAME",
        TAG_DLLFILE => "DLLFILE",
        TAG_WILDCARD_NAME => "WILDCARD_NAME",
        TAG_PRODUCT_NAME => "PRODUCT_NAME",
        TAG_PRODUCT_VERSION => "PRODUCT_VERSION",
        TAG_FILE_DESCRIPTION => "FILE_DESCRIPTION",
        TAG_FILE_VERSION => "FILE_VERSION",
        TAG_ORIGINAL_FILENAME => "ORIGINAL_FILENAME",
        TAG_INTERNAL_NAME => "INTERNAL_NAME",
        TAG_LEGAL_COPYRIGHT => "LEGAL_COPYRIGHT",
        TAG_16BIT_DESCRIPTION => "16BIT_DESCRIPTION",
        TAG_APPHELP_DETAILS => "APPHELP_DETAILS",
        TAG_LINK_URL => "LINK_URL",
        TAG_LINK_TEXT => "LINK_TEXT",
        TAG_APPHELP_TITLE => "APPHELP_TITLE",
        TAG_APPHELP_CONTACT => "APPHELP_CONTACT",
        TAG_SXS_MANIFEST => "SXS_MANIFEST",
        TAG_SIZE => "SIZE",
        TAG_OFFSET => "OFFSET",
        TAG_CHECKSUM => "CHECKSUM",
        TAG_SHIM_TAGID => "SHIM_TAGID",
        TAG_PATCH_TAGID => "PATCH_TAGID",
        TAG_MODULE_TYPE => "MODULE_TYPE",
        TAG_VERDATEHI => "VERDATEHI",
        TAG_VERDATELO => "VERDATELO",
        TAG_VERFILEOS => "VERFILEOS",
        TAG_VERFILETYPE => "VERFILETYPE",
        TAG_PE_CHECKSUM => "PE_CHECKSUM",
        TAG_PREVOSMAJORVER => "PREVOSMAJORVER",
        TAG_PREVOSMINORVER => "PREVOSMINORVER",
        TAG_PREVOSPLATFORMID => "PREVOSPLATFORMID",
        TAG_PREVOSBUILDNO => "PREVOSBUILDNO",
        TAG_PROBLEMSEVERITY => "PROBLEMSEVERITY",
        TAG_HTMLHELPID => "HTMLHELPID",
        TAG_INDEX_FLAGS => "INDEX_FLAGS",
        TAG_FLAGS => "FLAGS",
        TAG_VALUETYPE => "VALUETYPE",
        TAG_DATA_DWORD => "DATA_DWORD",
        TAG_LAYER_TAGID => "LAYER_TAGID",
        TAG_OS_PLATFORM => "OS_PLATFORM",
        TAG_TIME => "TIME",
        TAG_BIN_FILE_VERSION => "BIN_FILE_VERSION",
        TAG_BIN_PRODUCT_VERSION => "BIN_PRODUCT_VERSION",
        TAG_MODTIME => "MODTIME",
        TAG_FLAG_MASK_KERNEL => "FLAG_MASK_KERNEL",
        TAG_UPTO_BIN_PRODUCT_VERSION => "UPTO_BIN_PRODUCT_VERSION",
        TAG_DATA_QWORD => "DATA_QWORD",
        TAG_FLAG_MASK_USER => "FLAG_MASK_USER",
        TAG_FLAGS_NTVDM1 => "FLAGS_NTVDM1",
        TAG_FLAGS_NTVDM2 => "FLAGS_NTVDM2",
        TAG_FLAGS_NTVDM3 => "FLAGS_NTVDM3",
        TAG_FLAG_MASK_SHELL => "FLAG_MASK_SHELL",
        TAG_UPTO_BIN_FILE_VERSION => "UPTO_BIN_FILE_VERSION",
        TAG_STRINGTABLE_ITEM => "STRINGTABLE_ITEM",
        TAG_PATCH_BITS => "PATCH_BITS",
        TAG_FILE_BITS => "FILE_BITS",
        TAG_EXE_ID => "EXE_ID",
        TAG_DATA_BITS => "DATA_BITS",
        TAG_MSI_PACKAGE_ID => "MSI_PACKAGE_ID",
        TAG_DATABASE_ID => "DATABASE_ID",
        _ => "InvalidTag",
    }
}

fn tag_wide_ptr(tag: u16) -> *const u16 {
    static TABLE: OnceLock<Mutex<HashMap<u16, usize>>> = OnceLock::new();
    let map = TABLE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&ptr) = g.get(&tag) {
        return ptr as *const u16;
    }
    let name = tag_name_str(tag);
    let ptr = crate::strings::leak_wide_z(name) as usize;
    g.insert(tag, ptr);
    ptr as *const u16
}

fn resolve_sdb_host_path(win_path: &str, path_type: u32) -> std::path::PathBuf {
    let cleaned = if path_type == 1 {
        // NT_PATH: strip `\??\` prefix if present.
        win_path.strip_prefix("\\??\\").unwrap_or(win_path)
    } else {
        win_path
    };
    crate::path::to_host(cleaned).unwrap_or_else(|| std::path::PathBuf::from(cleaned))
}

// ---------------------------------------------------------------------------
// Exported AppHelp / SDB APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ApphelpCheckShellObject(
    clsid: *const Guid,
    _shim: BOOL,
    flags: *mut u64,
) -> BOOL {
    let _ = read_guid(clsid);
    if !flags.is_null() {
        std::ptr::write_unaligned(flags, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn ApphelpCheckInstallShieldPackage(
    _ptr: *mut c_void,
    _path: LPCWSTR,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ApphelpCheckMsiPackage(_ptr: *mut c_void, _path: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ApphelpCheckExe(
    _path: LPCWSTR,
    _shim: BOOL,
    _use_env: BOOL,
    _use_flags: BOOL,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ApphelpCheckRunApp(
    _file_handle: HANDLE,
    _exe_path: LPCWSTR,
    _env: *const c_void,
    _exe_type: u32,
    _reason: *mut u32,
    _app_compat_data: *mut *mut c_void,
    _app_compat_data_size: *mut u32,
    _sdb_query_result: *mut *mut c_void,
    _sdb_query_result_size: *mut u32,
    _app_compat_flags: *mut u32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ApphelpCheckRunAppEx(
    _file_handle: HANDLE,
    _exe_path: LPCWSTR,
    _env: *const c_void,
    _exe_type: u32,
    _reason: *mut u32,
    _app_compat_data: *mut *mut c_void,
    _app_compat_data_size: *mut u32,
    _sdb_query_result: *mut *mut c_void,
    _sdb_query_result_size: *mut u32,
    _app_compat_flags: *mut u32,
    _fusion_flags: *mut u32,
    _unused1: *mut c_void,
    _unused2: *mut c_void,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ShimFlushCache(
    _hwnd: HWND,
    _instance: HINSTANCE,
    _cmdline: LPCSTR,
    _cmd: i32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SdbOpenDatabase(path: LPCWSTR, path_type: u32) -> HANDLE {
    let Some(win_path) = read_wide_z_opt(path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if win_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let host_path = resolve_sdb_host_path(&win_path, path_type);
    let Ok(bytes) = std::fs::read(&host_path) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return std::ptr::null_mut();
    };
    let Some(pdb) = PdbData::from_bytes(bytes) else {
        set_last_error(ERROR_INVALID_DATA);
        return std::ptr::null_mut();
    };
    let h = alloc_handle();
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs.insert(h, pdb);
    h as HANDLE
}

pub unsafe extern "win64" fn SdbCloseDatabase(pdb: HANDLE) {
    if pdb.is_null() {
        return;
    }
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs.remove(&(pdb as usize));
}

pub unsafe extern "win64" fn SdbCreateDatabase(path: LPCWSTR, _path_type: u32) -> HANDLE {
    let Some(win_path) = read_wide_z_opt(path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if win_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let h = alloc_handle();
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs.insert(h, PdbData::empty());
    h as HANDLE
}

pub unsafe extern "win64" fn SdbCloseDatabaseWrite(pdb: HANDLE) {
    SdbCloseDatabase(pdb);
}

pub unsafe extern "win64" fn SdbInitDatabase(flags: u32, path: LPCWSTR) -> HANDLE {
    let pdb_handle = if let Some(win_path) = read_wide_z_opt(path, 4096) {
        if !win_path.is_empty() {
            let ptype = if (flags & HID_DOS_PATHS) != 0 { 0 } else { 1 };
            let host_path = resolve_sdb_host_path(&win_path, ptype);
            if let Ok(bytes) = std::fs::read(&host_path) {
                if let Some(pdb) = PdbData::from_bytes(bytes) {
                    let h = alloc_handle();
                    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
                    st.pdbs.insert(h, pdb);
                    h
                } else {
                    set_last_error(ERROR_INVALID_DATA);
                    return std::ptr::null_mut();
                }
            } else if (flags & HID_DATABASE_FULLPATH) != 0 {
                set_last_error(ERROR_FILE_NOT_FOUND);
                return std::ptr::null_mut();
            } else {
                let h = alloc_handle();
                let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
                st.pdbs.insert(h, PdbData::empty());
                h
            }
        } else {
            let h = alloc_handle();
            let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            st.pdbs.insert(h, PdbData::empty());
            h
        }
    } else {
        let h = alloc_handle();
        let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        st.pdbs.insert(h, PdbData::empty());
        h
    };

    let hsdb = alloc_handle();
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.hsdbs.insert(
        hsdb,
        HsdbContext {
            main_pdb: pdb_handle,
        },
    );
    hsdb as HANDLE
}

pub unsafe extern "win64" fn SdbReleaseDatabase(hsdb: HANDLE) {
    if hsdb.is_null() {
        return;
    }
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ctx) = st.hsdbs.remove(&(hsdb as usize)) {
        st.pdbs.remove(&ctx.main_pdb);
    }
}

pub unsafe extern "win64" fn SdbGetAppPatchDir(_hsdb: HANDLE, path: LPWSTR, size: u32) -> BOOL {
    if path.is_null() || size == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let dir = "C:\\Windows\\AppPatch";
    let needed = dir.encode_utf16().count() + 1;
    if (size as usize) < needed {
        write_wide_z(path, size as usize, "");
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(path, size as usize, dir);
    TRUE
}

pub unsafe extern "win64" fn SdbTagToString(tag: u16) -> LPCWSTR {
    tag_wide_ptr(tag)
}

pub unsafe extern "win64" fn SdbGetTagFromTagID(pdb: HANDLE, tagid: u32) -> u16 {
    if pdb.is_null() {
        return TAG_NULL;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(TAG_NULL, |p| p.tag_at(tagid))
}

pub unsafe extern "win64" fn SdbGetFirstChild(pdb: HANDLE, parent: u32) -> u32 {
    if pdb.is_null() {
        return TAGID_NULL;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(TAGID_NULL, |p| p.first_child(parent))
}

pub unsafe extern "win64" fn SdbGetNextChild(pdb: HANDLE, parent: u32, prev: u32) -> u32 {
    if pdb.is_null() {
        return TAGID_NULL;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(TAGID_NULL, |p| p.next_child(parent, prev))
}

pub unsafe extern "win64" fn SdbFindFirstTag(pdb: HANDLE, parent: u32, tag: u16) -> u32 {
    if pdb.is_null() {
        return TAGID_NULL;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.pdbs.get(&(pdb as usize)) else {
        return TAGID_NULL;
    };
    let mut cur = p.first_child(parent);
    while cur != TAGID_NULL {
        if p.tag_at(cur) == tag {
            return cur;
        }
        cur = p.next_child(parent, cur);
    }
    TAGID_NULL
}

pub unsafe extern "win64" fn SdbFindNextTag(pdb: HANDLE, parent: u32, prev: u32) -> u32 {
    if pdb.is_null() || prev == TAGID_NULL {
        return TAGID_NULL;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.pdbs.get(&(pdb as usize)) else {
        return TAGID_NULL;
    };
    let wanted = p.tag_at(prev);
    let mut cur = p.next_child(parent, prev);
    while cur != TAGID_NULL {
        if p.tag_at(cur) == wanted {
            return cur;
        }
        cur = p.next_child(parent, cur);
    }
    TAGID_NULL
}

pub unsafe extern "win64" fn SdbReadBYTETag(pdb: HANDLE, tagid: u32, default: u8) -> u8 {
    if pdb.is_null() {
        return default;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(default, |p| p.read_byte(tagid, default))
}

pub unsafe extern "win64" fn SdbReadDWORDTag(pdb: HANDLE, tagid: u32, default: u32) -> u32 {
    if pdb.is_null() {
        return default;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(default, |p| p.read_dword(tagid, default))
}

pub unsafe extern "win64" fn SdbReadQWORDTag(pdb: HANDLE, tagid: u32, default: u64) -> u64 {
    if pdb.is_null() {
        return default;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get(&(pdb as usize))
        .map_or(default, |p| p.read_qword(tagid, default))
}

pub unsafe extern "win64" fn SdbReadStringTag(
    pdb: HANDLE,
    tagid: u32,
    buf: LPWSTR,
    buf_chars: u32,
) -> BOOL {
    if pdb.is_null() || buf.is_null() || buf_chars == 0 {
        return FALSE;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.pdbs.get(&(pdb as usize)).and_then(|p| p.read_string(tagid)) else {
        return FALSE;
    };
    let needed = s.encode_utf16().count() + 1;
    if (buf_chars as usize) < needed {
        return FALSE;
    }
    write_wide_z(buf, buf_chars as usize, &s);
    TRUE
}

pub unsafe extern "win64" fn SdbGetStringTagPtr(pdb: HANDLE, tagid: u32) -> LPCWSTR {
    if pdb.is_null() {
        return std::ptr::null();
    }
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs
        .get_mut(&(pdb as usize))
        .map_or(std::ptr::null(), |p| p.get_string_ptr(tagid))
}

// Wine 12.0-rc2 dlls/apphelp/apphelp.spec declares the name as a stub.
// Microsoft Learn SdbGetBinaryTagData specifies a borrowed pointer or NULL.
// The checked payload stays in the database image until SdbCloseDatabase.
pub unsafe extern "win64" fn SdbGetBinaryTagData(pdb: HANDLE, tagid: u32) -> *mut c_void {
    let mut state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = state.pdbs.get_mut(&(pdb as usize)) else {
        return std::ptr::null_mut();
    };
    if db.tag_at(tagid) & TAG_TYPE_MASK != TAG_TYPE_BINARY {
        return std::ptr::null_mut();
    }
    let Some((offset, _, _)) = db.record_bounds(tagid) else {
        return std::ptr::null_mut();
    };
    db.bytes.as_mut_ptr().add(offset).cast()
}

pub unsafe extern "win64" fn SdbReadBinaryTag(
    pdb: HANDLE,
    tagid: u32,
    buf: *mut u8,
    buf_size: u32,
) -> BOOL {
    if pdb.is_null() || buf.is_null() {
        return FALSE;
    }
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.pdbs.get(&(pdb as usize)) else {
        return FALSE;
    };
    if (p.tag_at(tagid) & TAG_TYPE_MASK) != TAG_TYPE_BINARY {
        return FALSE;
    }
    let Some((off, sz, _)) = p.record_bounds(tagid) else {
        return FALSE;
    };
    if (buf_size as usize) < sz {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(p.bytes.as_ptr().add(off), buf, sz);
    TRUE
}

pub unsafe extern "win64" fn SdbGetDatabaseVersion(
    path: LPCWSTR,
    major: *mut u32,
    minor: *mut u32,
) -> BOOL {
    let h = SdbOpenDatabase(path, 0);
    if h.is_null() {
        return FALSE;
    }
    {
        let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = st.pdbs.get(&(h as usize)) {
            if !major.is_null() {
                std::ptr::write_unaligned(major, p.major_version);
            }
            if !minor.is_null() {
                std::ptr::write_unaligned(minor, p.minor_version);
            }
        }
    }
    SdbCloseDatabase(h);
    TRUE
}

pub unsafe extern "win64" fn SdbIsNullGUID(g: *const Guid) -> BOOL {
    match read_guid(g) {
        Some(val) if val == Guid::ZERO => TRUE,
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn SdbGUIDToString(
    g: *const Guid,
    buf: LPWSTR,
    cch_size: u32,
) -> BOOL {
    let Some(val) = read_guid(g) else {
        return FALSE;
    };
    if buf.is_null() || cch_size < 39 {
        return FALSE;
    }
    let s = format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        val.d1,
        val.d2,
        val.d3,
        val.d4[0],
        val.d4[1],
        val.d4[2],
        val.d4[3],
        val.d4[4],
        val.d4[5],
        val.d4[6],
        val.d4[7]
    );
    write_wide_z(buf, cch_size as usize, &s);
    TRUE
}

pub unsafe extern "win64" fn SdbGUIDFromString(s: LPCWSTR, out: *mut Guid) -> BOOL {
    let Some(text) = read_wide_z_opt(s, 128) else {
        return FALSE;
    };
    if out.is_null() {
        return FALSE;
    }
    let trimmed = text.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5 || parts[3].len() != 4 || parts[4].len() != 12 {
        return FALSE;
    }
    let (Ok(d1), Ok(d2), Ok(d3), Ok(p3), Ok(p4)) = (
        u32::from_str_radix(parts[0], 16),
        u16::from_str_radix(parts[1], 16),
        u16::from_str_radix(parts[2], 16),
        u16::from_str_radix(parts[3], 16),
        u64::from_str_radix(parts[4], 16),
    ) else {
        return FALSE;
    };
    let g = Guid::new(
        d1,
        d2,
        d3,
        [
            (p3 >> 8) as u8,
            p3 as u8,
            (p4 >> 40) as u8,
            (p4 >> 32) as u8,
            (p4 >> 24) as u8,
            (p4 >> 16) as u8,
            (p4 >> 8) as u8,
            p4 as u8,
        ],
    );
    write_guid(out, g);
    TRUE
}

pub unsafe extern "win64" fn SdbSetPermLayerKeys(
    path: LPCWSTR,
    layers: LPCWSTR,
    machine: BOOL,
) -> BOOL {
    let Some(exe) = read_wide_z_opt(path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let key = (machine != 0, exe.to_ascii_uppercase());
    let val = read_wide_z_opt(layers, 4096).unwrap_or_default();
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    if val.is_empty() {
        st.perm_layers.remove(&key);
    } else {
        st.perm_layers.insert(key, val);
    }
    TRUE
}

pub unsafe extern "win64" fn SdbGetPermLayerKeys(
    path: LPCWSTR,
    layers: LPWSTR,
    size: *mut u32,
    flags: u32,
) -> BOOL {
    let Some(exe) = read_wide_z_opt(path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let key_upper = exe.to_ascii_uppercase();
    let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let want_machine = (flags & 2) != 0;
    let found = st
        .perm_layers
        .get(&(want_machine, key_upper.clone()))
        .or_else(|| st.perm_layers.get(&(!want_machine, key_upper)))
        .cloned();
    let Some(val) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let needed_bytes = ((val.encode_utf16().count() + 1) * 2) as u32;
    let cap_bytes = std::ptr::read_unaligned(size);
    std::ptr::write_unaligned(size, needed_bytes);
    if layers.is_null() || cap_bytes < needed_bytes {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(layers, (cap_bytes / 2) as usize, &val);
    TRUE
}

pub unsafe extern "win64" fn SetPermLayerState(
    path: LPCWSTR,
    layer: LPCWSTR,
    _flags: u32,
    machine: BOOL,
    enable: BOOL,
) -> BOOL {
    let Some(exe) = read_wide_z_opt(path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(layer_name) = read_wide_z_opt(layer, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let key = (machine != 0, exe.to_ascii_uppercase());
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut list: Vec<String> = st
        .perm_layers
        .get(&key)
        .map(|s| s.split_whitespace().map(|w| w.to_string()).collect())
        .unwrap_or_default();
    if enable != 0 {
        if !list.iter().any(|l| l.eq_ignore_ascii_case(&layer_name)) {
            list.push(layer_name);
        }
    } else {
        list.retain(|l| !l.eq_ignore_ascii_case(&layer_name));
    }
    if list.is_empty() {
        st.perm_layers.remove(&key);
    } else {
        st.perm_layers.insert(key, list.join(" "));
    }
    TRUE
}

pub unsafe extern "win64" fn AllowPermLayer(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetPermLayers(
    path: LPCWSTR,
    layers: LPWSTR,
    size: *mut u32,
    flags: u32,
) -> BOOL {
    SdbGetPermLayerKeys(path, layers, size, flags)
}

pub unsafe extern "win64" fn SetPermLayers(
    path: LPCWSTR,
    layers: LPCWSTR,
    machine: BOOL,
) -> BOOL {
    SdbSetPermLayerKeys(path, layers, machine)
}

pub unsafe extern "win64" fn SdbGetMatchingExe(
    _hsdb: HANDLE,
    _path: LPCWSTR,
    _module_name: LPCWSTR,
    _env: LPCWSTR,
    _flags: u32,
    query_result: *mut c_void,
) -> BOOL {
    if !query_result.is_null() {
        // Leave caller buffer untouched (no match found).
    }
    FALSE
}

pub unsafe extern "win64" fn SdbReleaseMatchingExe(_hsdb: HANDLE, _tagref: u32) {}

pub unsafe extern "win64" fn SdbGetTagIDFromTagRef(
    _hsdb: HANDLE,
    tagref: u32,
    _pdb: *mut HANDLE,
    tagid: *mut u32,
) -> BOOL {
    if tagid.is_null() {
        return FALSE;
    }
    std::ptr::write_unaligned(tagid, tagref & 0x0FFF_FFFF);
    TRUE
}

pub unsafe extern "win64" fn SdbTagIDToTagRef(
    _hsdb: HANDLE,
    _pdb: HANDLE,
    tagid: u32,
    tagref: *mut u32,
) -> BOOL {
    if tagref.is_null() {
        return FALSE;
    }
    std::ptr::write_unaligned(tagref, tagid);
    TRUE
}

pub unsafe extern "win64" fn SdbIsTagrefFromMainDB(tagref: u32) -> BOOL {
    if (tagref & 0xF000_0000) == 0 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn SdbIsTagrefFromLocalDB(tagref: u32) -> BOOL {
    if (tagref & 0xF000_0000) != 0 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn SdbGetDatabaseID(pdb: HANDLE, guid_out: *mut Guid) -> BOOL {
    if pdb.is_null() || guid_out.is_null() {
        return FALSE;
    }
    let db = SdbFindFirstTag(pdb, TAGID_ROOT, TAG_DATABASE);
    if db == TAGID_NULL {
        return FALSE;
    }
    let id_tag = SdbFindFirstTag(pdb, db, TAG_DATABASE_ID);
    if id_tag == TAGID_NULL {
        return FALSE;
    }
    SdbReadBinaryTag(pdb, id_tag, guid_out as *mut u8, 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::strings::read_wide_z;

    fn build_sample_sdb() -> Vec<u8> {
        let mut sdb = Vec::new();
        // Header: major=2, minor=1, magic="sdbf"
        sdb.extend_from_slice(&2u32.to_le_bytes());
        sdb.extend_from_slice(&1u32.to_le_bytes());
        sdb.extend_from_slice(b"sdbf");

        // Build DATABASE list payload: NAME (STRINGREF -> 0) + DATA_DWORD (0x12345678)
        let mut db_body = Vec::new();
        db_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        db_body.extend_from_slice(&0u32.to_le_bytes());
        db_body.extend_from_slice(&TAG_DATA_DWORD.to_le_bytes());
        db_body.extend_from_slice(&0x1234_5678u32.to_le_bytes());

        sdb.extend_from_slice(&TAG_DATABASE.to_le_bytes());
        sdb.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        sdb.extend_from_slice(&db_body);

        // Build STRINGTABLE list payload with one STRINGTABLE_ITEM ("TestDB\0")
        let mut item = Vec::new();
        for u in to_wide_z("TestDB") {
            item.extend_from_slice(&u.to_le_bytes());
        }
        let mut st_body = Vec::new();
        st_body.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
        st_body.extend_from_slice(&(item.len() as u32).to_le_bytes());
        st_body.extend_from_slice(&item);

        sdb.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
        sdb.extend_from_slice(&(st_body.len() as u32).to_le_bytes());
        sdb.extend_from_slice(&st_body);
        sdb
    }

    #[test]
    fn check_shell_object_and_apppatch_dir() {
        unsafe {
            let g = guid("a5e46e3a-8849-11d1-9d8c-00c04fc99d61");
            let mut flags = 0xDEAD_BEEFu64;
            assert_eq!(ApphelpCheckShellObject(&g, FALSE, &mut flags), TRUE);
            assert_eq!(flags, 0);
            assert_eq!(ApphelpCheckShellObject(&Guid::ZERO, TRUE, std::ptr::null_mut()), TRUE);
            assert_eq!(ShimFlushCache(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), 0), TRUE);

            let mut dir = [0u16; 64];
            assert_eq!(SdbGetAppPatchDir(std::ptr::null_mut(), dir.as_mut_ptr(), 64), TRUE);
            assert_eq!(read_wide_z(dir.as_ptr(), 64), "C:\\Windows\\AppPatch");

            assert_eq!(read_wide_z(SdbTagToString(TAG_DATABASE), 32), "DATABASE");
            assert_eq!(read_wide_z(SdbTagToString(TAG_EXE), 32), "EXE");
            assert_eq!(read_wide_z(SdbTagToString(0xFFFF), 32), "InvalidTag");
        }
    }

    #[test]
    fn open_parse_and_traverse_binary_sdb() {
        let tmp = std::env::temp_dir().join(format!("apphelp_test_{}.sdb", std::process::id()));
        std::fs::write(&tmp, build_sample_sdb()).unwrap();
        let wpath = to_wide_z(tmp.to_str().unwrap());

        unsafe {
            let pdb = SdbOpenDatabase(wpath.as_ptr(), 0);
            assert!(!pdb.is_null());

            let db_id = SdbFindFirstTag(pdb, TAGID_ROOT, TAG_DATABASE);
            assert_ne!(db_id, TAGID_NULL);
            assert_eq!(SdbGetTagFromTagID(pdb, db_id), TAG_DATABASE);

            let name_id = SdbFindFirstTag(pdb, db_id, TAG_NAME);
            assert_ne!(name_id, TAGID_NULL);
            let mut name_buf = [0u16; 32];
            assert_eq!(SdbReadStringTag(pdb, name_id, name_buf.as_mut_ptr(), 32), TRUE);
            assert_eq!(read_wide_z(name_buf.as_ptr(), 32), "TestDB");

            let name_ptr = SdbGetStringTagPtr(pdb, name_id);
            assert!(!name_ptr.is_null());
            assert_eq!(read_wide_z(name_ptr, 32), "TestDB");

            let dw_id = SdbFindFirstTag(pdb, db_id, TAG_DATA_DWORD);
            assert_eq!(SdbReadDWORDTag(pdb, dw_id, 0), 0x1234_5678);

            SdbCloseDatabase(pdb);

            let hsdb = SdbInitDatabase(SDB_DATABASE_MAIN_SHIM, std::ptr::null());
            assert!(!hsdb.is_null());
            SdbReleaseDatabase(hsdb);
        }

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn perm_layers_and_guid_roundtrip() {
        unsafe {
            let exe = to_wide_z("C:\\Games\\Sample.exe");
            let layers = to_wide_z("WIN8RTM RUNASADMIN");
            assert_eq!(SdbSetPermLayerKeys(exe.as_ptr(), layers.as_ptr(), FALSE), TRUE);

            let mut buf = [0u16; 64];
            let mut sz = (buf.len() * 2) as u32;
            assert_eq!(SdbGetPermLayerKeys(exe.as_ptr(), buf.as_mut_ptr(), &mut sz, 0), TRUE);
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "WIN8RTM RUNASADMIN");

            let rm = to_wide_z("WIN8RTM");
            assert_eq!(SetPermLayerState(exe.as_ptr(), rm.as_ptr(), 0, FALSE, FALSE), TRUE);
            sz = (buf.len() * 2) as u32;
            assert_eq!(SdbGetPermLayerKeys(exe.as_ptr(), buf.as_mut_ptr(), &mut sz, 0), TRUE);
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "RUNASADMIN");

            let g = guid("12345678-9abc-def0-1234-56789abcdef0");
            let mut gs = [0u16; 48];
            assert_eq!(SdbGUIDToString(&g, gs.as_mut_ptr(), 48), TRUE);
            let mut g2 = Guid::ZERO;
            assert_eq!(SdbGUIDFromString(gs.as_ptr(), &mut g2), TRUE);
            assert_eq!(g2, g);
            assert_eq!(SdbIsNullGUID(&Guid::ZERO), TRUE);
            assert_eq!(SdbIsNullGUID(&g), FALSE);
        }
    }

    #[test]
    fn binary_tag_pointer_uses_the_checked_record_extent() {
        let mut bytes = build_sample_sdb();
        let binary_id = bytes.len() as u32;
        bytes.extend_from_slice(&(TAG_TYPE_BINARY | 1).to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 3]);
        let bad_id = bytes.len() as u32;
        bytes.extend_from_slice(&(TAG_TYPE_BINARY | 2).to_le_bytes());
        bytes.extend_from_slice(&100u32.to_le_bytes());
        let db = PdbData::from_bytes(bytes).unwrap();
        let h = alloc_handle();
        apphelp_state().lock().unwrap_or_else(|e| e.into_inner()).pdbs.insert(h, db);
        let handle = h as HANDLE;
        unsafe {
            let data = SdbGetBinaryTagData(handle, binary_id).cast::<u8>();
            assert!(!data.is_null());
            assert_eq!(std::slice::from_raw_parts(data, 3), &[1, 0, 3]);
            assert!(SdbGetBinaryTagData(handle, bad_id).is_null());
            assert!(SdbGetBinaryTagData(handle, SDB_HEADER_SIZE as u32).is_null());
            assert!(SdbGetBinaryTagData(handle, u32::MAX).is_null());
            SdbCloseDatabase(handle);
            assert!(SdbGetBinaryTagData(handle, binary_id).is_null());
        }
    }
}
