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

mod apphelp_attrs;
mod sdb52;
mod sdb98;
mod shim182;
mod app196;
// @exports SdbShowApphelpDialog SdbShowApphelpFromQuery
pub use app196::{SdbShowApphelpDialog, SdbShowApphelpFromQuery};
mod notify383;
// @exports SdbApphelpNotify
pub use notify383::SdbApphelpNotify;
pub use shim182::{
    SdbDumpSearchPathPartCaches, SdbGetShowDebugInfoOption, SdbGetShowDebugInfoOptionValue,
    SdbSetApphelpDebugParameters,
};
// @exports SdbDumpSearchPathPartCaches SdbGetShowDebugInfoOption SdbGetShowDebugInfoOptionValue SdbSetApphelpDebugParameters
mod mp110;
pub use mp110::*;
// @exports ApphelpFixMsiPackageExe ApphelpGetMsiProperties ApphelpGetNTVDMInfo ApphelpCreateAppcompatData
// @exports ApphelpParseModuleData ApphelpQueryModuleData ApphelpQueryModuleDataEx
pub use sdb98::*;
// @exports SdbGetFileInfo SdbFreeFileInfo SdbOpenApphelpInformation SdbOpenApphelpInformationByID
// @exports SdbQueryApphelpInformation SdbCloseApphelpInformation SdbCreateHelpCenterURL
pub use sdb52::*;
// @exports SdbInitDatabaseEx SdbSetImageType SdbOpenLocalDatabase SdbCloseLocalDatabase SdbGetLocalPDB
// @exports SdbResolveDatabase SdbOpenDbFromGuid SdbGetNthUserSdb SdbAddLayerTagRefToQuery SdbGetNamedLayer
// @exports SdbBuildCompatEnvVariables SdbGetDllPath SdbQueryBlockUpgrade SdbQueryReinstallUpgrade SdbQueryContext
// @exports SdbQueryName SdbGetDatabaseMatch SdbFindFirstMsiPackage SdbFindFirstMsiPackage_Str SdbFindNextMsiPackage
// @exports SdbGetMsiPackageInformation SdbEnumMsiTransforms SdbReadMsiTransformInfo SdbCreateMsiTransformFile
mod retail;
pub use retail::*;
// @exports ApphelpGetFileAttributes ApphelpFreeFileAttributes SdbGetFileImageType SdbGetFileImageTypeEx
// @exports SdbStringDuplicate SdbStringReplace SdbStringReplaceArray SdbEscapeApphelpURL SdbLoadString
// @exports SdbOpenApphelpDetailsDatabaseSP SdbGetLayerName SdbGetItemFromItemRef SdbReadPatchBits
// @exports SdbGetEntryFlags SdbSetEntryFlags SdbReadEntryInformation SdbReadApphelpData SdbQueryFlagInfo SdbFreeFlagInfo
// @exports ShimDbgPrint
pub use apphelp_attrs::ShimDbgPrint;
mod cache;
// @exports ShimDumpCache
pub use cache::ShimDumpCache;
mod cache383;
// @exports ApphelpUpdateCacheEntry
pub use cache383::ApphelpUpdateCacheEntry;

mod file;
use file::guest_bytes;
pub use file::{SdbGetFileAttributes, SdbFreeFileAttributes};
// @exports SdbGetFileAttributes SdbFreeFileAttributes
pub use file::{SdbOpenApphelpDetailsDatabase, SdbOpenApphelpResourceFile};
// @exports SdbOpenApphelpDetailsDatabase SdbOpenApphelpResourceFile

mod writer;
pub use writer::*;
// @exports SdbWriteNULLTag SdbWriteBYTETag SdbWriteWORDTag SdbWriteDWORDTag SdbWriteQWORDTag
// @exports SdbWriteStringTag SdbWriteStringTagDirect SdbWriteStringRefTag SdbWriteBinaryTag SdbWriteBinaryTagFromFile
// @exports SdbBeginWriteListTag SdbEndWriteListTag SdbDeclareIndex SdbCommitIndexes
// @exports SdbStartIndexing SdbStopIndexing SdbMakeIndexKeyFromString SdbGetIndex
// @exports SdbFindFirstDWORDIndexedTag SdbFindNextDWORDIndexedTag SdbFindFirstStringIndexedTag SdbFindNextStringIndexedTag

mod query;
pub use query::*;
// @exports SdbQueryDataExTagID SdbQueryDataEx SdbQueryData SdbFindFirstNamedTag

mod information;
pub use information::*;
// @exports SdbGetDatabaseInformation SdbGetDatabaseInformationByName SdbFreeDatabaseInformation
// @exports SdbGetStandardDatabaseGUID SdbIsStandardDatabase SdbReadApphelpDetailsData

mod compat;
pub use compat::*;
// @exports SdbGetLayerTagRef SdbRegisterDatabase SdbUnregisterDatabase
// @exports SdbPackAppCompatData SdbGetAppCompatDataSize

mod grabmi;
pub use grabmi::*;
// @exports SdbGrabMatchingInfo SdbGrabMatchingInfoEx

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

pub const TAG_DATA_STRING: u16 = 0x601E;
pub const TAG_16BIT_MODULE_NAME: u16 = 0x6020;
pub const TAG_EXPORT_NAME: u16 = 0x6024;
pub const TAG_INDEX_TAG: u16 = 0x3802;
pub const TAG_INDEX_KEY: u16 = 0x3803;
pub const TAG_INDEX_BITS: u16 = 0x9801;
pub const TAG_LINKER_VERSION: u16 = 0x401C;
pub const TAG_LINK_DATE: u16 = 0x401D;
pub const TAG_UPTO_LINK_DATE: u16 = 0x401E;
pub const TAG_EXE_WRAPPER: u16 = 0x4031;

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
pub const TAG_LANGID: u16 = 0x4011;
pub const TAG_VER_LANGUAGE: u16 = 0x4012;
pub const TAG_HTMLHELPID: u16 = 0x4015;
pub const TAG_INDEX_FLAGS: u16 = 0x4016;
pub const TAG_FLAGS: u16 = 0x4017;
pub const TAG_VALUETYPE: u16 = 0x4018;
pub const TAG_DATA_DWORD: u16 = 0x4019;
pub const TAG_LAYER_TAGID: u16 = 0x401A;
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
        if start < end && self.record_bounds(start as u32).is_some_and(|(_, _, n)| start + n <= end) {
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
        if next < end && self.record_bounds(next as u32).is_some_and(|(_, _, n)| next + n <= end) {
            next as u32
        } else {
            TAGID_NULL
        }
    }

    /// Check the boundaries all the way down from the root. Bytes inside
    /// a binary or string value must never be interpreted as a TAGREF.
    fn contains_record(&self, id: u32) -> bool {
        if id == TAGID_ROOT {
            return true;
        }
        let mut parent = TAGID_ROOT;
        loop {
            let mut item = self.first_child(parent);
            while item != TAGID_NULL && item < id {
                let Some((_, _, len)) = self.record_bounds(item) else { return false };
                if id as usize >= item as usize + len {
                    item = self.next_child(parent, item);
                } else {
                    break;
                }
            }
            if item == id {
                return true;
            }
            if item == TAGID_NULL || item > id || self.tag_at(item) & TAG_TYPE_MASK != TAG_TYPE_LIST {
                return false;
            }
            parent = item;
        }
    }

    fn find_child(&self, parent: u32, tag: u16) -> Option<u32> {
        let mut child = self.first_child(parent);
        while child != TAGID_NULL {
            if self.tag_at(child) == tag {
                return Some(child);
            }
            child = self.next_child(parent, child);
        }
        None
    }

    fn read_word(&self, tagid: u32, default: u16) -> u16 {
        let tag = self.tag_at(tagid);
        if (tag & TAG_TYPE_MASK) != TAG_TYPE_WORD {
            return default;
        }
        self.record_bounds(tagid)
            .and_then(|(off, _, _)| le_u16(&self.bytes, off))
            .unwrap_or(default)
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

    fn string_bytes(&self, tagid: u32) -> Option<&[u8]> {
        let actual = match self.tag_at(tagid) & TAG_TYPE_MASK {
            TAG_TYPE_STRING => tagid,
            TAG_TYPE_STRINGREF => {
                let (off, _, _) = self.record_bounds(tagid)?;
                let rel = le_u32(&self.bytes, off)?;
                let (base, size, _) = self.record_bounds(self.stringtable_id)?;
                // Offsets count from TAG_STRINGTABLE itself. Accept the old
                // zero-based first item emitted by the original fixture too.
                let item = if rel == 0 {
                    base as u32
                } else {
                    self.stringtable_id.checked_add(rel)?
                };
                let (_, _, total) = self.record_bounds(item)?;
                if (item as usize) < base || item as usize + total > base + size
                    || self.tag_at(item) != TAG_STRINGTABLE_ITEM
                {
                    return None;
                }
                item
            }
            _ => return None,
        };
        let (off, size, _) = self.record_bounds(actual)?;
        let bytes = self.bytes.get(off..off + size)?;
        (size % 2 == 0 && bytes.ends_with(&[0, 0])).then_some(bytes)
    }

    fn read_string(&self, tagid: u32) -> Option<String> {
        let slice = self.string_bytes(tagid)?;
        let sz = slice.len();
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

#[derive(Default)]
struct HsdbContext {
    main_pdb: usize,
    local_pdb: usize,
    image_type: u16,
    user_sdbs: HashMap<(bool, String), Vec<Guid>>,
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
        TAG_DATA_STRING => "DATA_STRING",
        TAG_16BIT_MODULE_NAME => "16BIT_MODULE_NAME",
        TAG_EXPORT_NAME => "EXPORT_NAME",
        TAG_VER_LANGUAGE => "VER_LANGUAGE",
        TAG_LANGID => "LANGID",
        TAG_INDEX_TAG => "INDEX_TAG",
        TAG_INDEX_KEY => "INDEX_KEY",
        TAG_INDEX_BITS => "INDEX_BITS",
        TAG_LINKER_VERSION => "LINKER_VERSION",
        TAG_LINK_DATE => "LINK_DATE",
        TAG_UPTO_LINK_DATE => "UPTO_LINK_DATE",
        TAG_EXE_WRAPPER => "EXE_WRAPPER",
        TAG_HTMLHELPID => "HTMLHELPID",
        TAG_INDEX_FLAGS => "INDEX_FLAGS",
        TAG_FLAGS => "FLAGS",
        TAG_VALUETYPE => "DATA_VALUETYPE",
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

fn read_sdb(win_path: &str, path_type: u32) -> Result<PdbData, u32> {
    let path = match path_type {
        0 => win_path,
        1 => win_path.strip_prefix(r"\??\").unwrap_or(win_path),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let bytes = guest_bytes(path, 64 * 1024 * 1024)?;
    PdbData::from_bytes(bytes).ok_or(ERROR_INVALID_DATA)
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
    let Ok(win_path) = crate::kernel32::memory::read_terminated_text(path as usize, true, 32768) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return NULL;
    };
    let pdb = match read_sdb(&win_path, path_type) {
        Ok(database) => database,
        Err(code) => {
            set_last_error(code);
            return NULL;
        }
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
    writer::discard(pdb);
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs.remove(&(pdb as usize));
}

pub unsafe extern "win64" fn SdbCreateDatabase(path: LPCWSTR, path_type: u32) -> HANDLE {
    writer::create(path, path_type).unwrap_or_else(|error| {
        set_last_error(error);
        std::ptr::null_mut()
    })
}

pub unsafe extern "win64" fn SdbCloseDatabaseWrite(pdb: HANDLE) {
    if let Err(error) = writer::finish(pdb) {
        set_last_error(error);
    }
}

pub unsafe extern "win64" fn SdbInitDatabase(flags: u32, path: LPCWSTR) -> HANDLE {
    let pdb = if path.is_null() {
        if flags & HID_DATABASE_FULLPATH != 0 {
            set_last_error(ERROR_INVALID_PARAMETER);
            return NULL;
        }
        // The virtual machine has no registered platform databases.
        PdbData::empty()
    } else {
        let Ok(win_path) = crate::kernel32::memory::read_terminated_text(path as usize, true, 32768) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return NULL;
        };
        let ptype = if flags & HID_DOS_PATHS != 0 { 0 } else { 1 };
        match read_sdb(&win_path, ptype) {
            Ok(database) => database,
            Err(code) => {
                set_last_error(code);
                return NULL;
            }
        }
    };
    let pdb_handle = alloc_handle();
    let hsdb = alloc_handle();
    let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.pdbs.insert(pdb_handle, pdb);
    st.hsdbs.insert(
        hsdb,
        HsdbContext {
            main_pdb: pdb_handle,
            ..Default::default()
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
        st.pdbs.remove(&ctx.local_pdb);
        drop(st);
        sdb98::cleanup_hsdb_file_infos(hsdb as usize);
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
    if (buf_chars as usize) < needed
        || crate::kernel32::memory::inaccessible(buf as usize, needed * 2, true).is_some()
    {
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
    if crate::kernel32::memory::inaccessible(buf as usize, sz, true).is_some() {
        return FALSE;
    }
    std::ptr::copy(p.bytes.as_ptr().add(off), buf, sz);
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
    drop(st);
    let _ = ApphelpUpdateCacheEntry(path, INVALID_HANDLE_VALUE, TRUE, FALSE);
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
    if path.is_null() || layers.is_null() {
        return FALSE;
    }
    let result = SdbSetPermLayerKeys(path, layers, machine);
    let _ = ApphelpUpdateCacheEntry(path, INVALID_HANDLE_VALUE, TRUE, FALSE);
    result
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
    hsdb: HANDLE,
    tagref: u32,
    pdb: *mut HANDLE,
    tagid: *mut u32,
) -> BOOL {
    use crate::kernel32::memory::inaccessible;
    if inaccessible(tagid as usize, 4, true).is_some()
        || (!pdb.is_null() && inaccessible(pdb as usize, 8, true).is_some())
    {
        return FALSE;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((owner, id, _)) = sdb52::resolve_tagref_any(&state, hsdb, tagref) else { return FALSE };
    if !pdb.is_null() {
        pdb.write_unaligned(owner as HANDLE);
    }
    tagid.write_unaligned(id);
    TRUE
}

pub unsafe extern "win64" fn SdbTagIDToTagRef(
    hsdb: HANDLE,
    pdb: HANDLE,
    tagid: u32,
    tagref: *mut u32,
) -> BOOL {
    if crate::kernel32::memory::inaccessible(tagref as usize, 4, true).is_some()
        || tagid & 0xf000_0000 != 0 || pdb.is_null()
    {
        return FALSE;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = state.hsdbs.get(&(hsdb as usize)) else { return FALSE };
    let prefix = if ctx.local_pdb == pdb as usize { 0x1000_0000 } else { 0 };
    let tr = prefix | tagid;
    if sdb52::resolve_tagref_any(&state, hsdb, tr).map(|t| t.0) != Some(pdb as usize) {
        return FALSE;
    }
    tagref.write_unaligned(tr);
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

fn resolve_tagref<'a>(state: &'a ApphelpState, hsdb: HANDLE, tagref: u32) -> Option<&'a PdbData> {
    let (pdb, _, _) = sdb52::resolve_tagref_any(state, hsdb, tagref)?;
    state.pdbs.get(&pdb)
}

pub unsafe extern "win64" fn SdbFindFirstTagRef(hsdb: HANDLE, parent: u32, tag: u16) -> u32 {
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = resolve_tagref(&state, hsdb, parent) else {
        return TAGID_NULL;
    };
    let prefix = parent & 0xf000_0000;
    let parent = parent & 0x0fff_ffff;
    let mut cur = db.first_child(parent);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == tag {
            return prefix | cur;
        }
        cur = db.next_child(parent, cur);
    }
    TAGID_NULL
}

pub unsafe extern "win64" fn SdbFindNextTagRef(hsdb: HANDLE, parent: u32, prev: u32) -> u32 {
    if prev & 0x0fff_ffff == TAGID_NULL || (parent ^ prev) & 0xF000_0000 != 0 {
        return TAGID_NULL;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = resolve_tagref(&state, hsdb, parent) else {
        return TAGID_NULL;
    };
    let prefix = parent & 0xf000_0000;
    let parent = parent & 0x0fff_ffff;
    let prev = prev & 0x0fff_ffff;
    if !db.contains_record(prev) {
        return TAGID_NULL;
    }
    let wanted = db.tag_at(prev);
    let mut cur = db.next_child(parent, prev);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == wanted {
            return prefix | cur;
        }
        cur = db.next_child(parent, cur);
    }
    TAGID_NULL
}

pub unsafe extern "win64" fn SdbReadWORDTagRef(hsdb: HANDLE, tagref: u32, default: u16) -> u16 {
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    resolve_tagref(&state, hsdb, tagref).map_or(default, |db| db.read_word(tagref & 0x0fff_ffff, default))
}

pub unsafe extern "win64" fn SdbReadDWORDTagRef(hsdb: HANDLE, tagref: u32, default: u32) -> u32 {
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    resolve_tagref(&state, hsdb, tagref).map_or(default, |db| db.read_dword(tagref & 0x0fff_ffff, default))
}

pub unsafe extern "win64" fn SdbReadQWORDTagRef(hsdb: HANDLE, tagref: u32, default: u64) -> u64 {
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    resolve_tagref(&state, hsdb, tagref).map_or(default, |db| db.read_qword(tagref & 0x0fff_ffff, default))
}

pub unsafe extern "win64" fn SdbReadStringTagRef(
    hsdb: HANDLE,
    tagref: u32,
    buf: LPWSTR,
    buf_chars: u32,
) -> BOOL {
    if buf.is_null() || buf_chars == 0 {
        return FALSE;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = resolve_tagref(&state, hsdb, tagref).and_then(|db| db.read_string(tagref & 0x0fff_ffff)) else {
        return FALSE;
    };
    let needed = s.encode_utf16().count() + 1;
    if (buf_chars as usize) < needed
        || crate::kernel32::memory::inaccessible(buf as usize, needed * 2, true).is_some()
    {
        return FALSE;
    }
    write_wide_z(buf, buf_chars as usize, &s);
    TRUE
}

pub unsafe extern "win64" fn SdbGetDatabaseID(pdb: HANDLE, guid_out: *mut Guid) -> BOOL {
    if pdb.is_null() || guid_out.is_null() {
        return FALSE;
    }
    if crate::kernel32::memory::inaccessible(guid_out as usize, 16, true).is_some() {
        return FALSE;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = state.pdbs.get(&(pdb as usize)) else { return FALSE };
    let record = db.find_child(TAGID_ROOT, TAG_DATABASE)
        .and_then(|root| db.find_child(root, TAG_DATABASE_ID))
        .and_then(|id| db.record_bounds(id));
    let Some((offset, 16, _)) = record else { return FALSE };
    std::ptr::copy(db.bytes.as_ptr().add(offset), guid_out.cast::<u8>(), 16);
    TRUE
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
        let dir = std::env::temp_dir().join(format!("apphelp_test_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\apphelp-test", &dir);
        let tmp = dir.join("fixture.sdb");
        std::fs::write(&tmp, build_sample_sdb()).unwrap();
        let wpath = to_wide_z(r"Q:\apphelp-test\fixture.sdb");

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

        std::fs::remove_file(&tmp).unwrap();
        std::fs::remove_dir(&dir).unwrap();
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

    #[test]
    fn tagref_navigation_reads_and_exports_match_hsdb_contract() {
        for sym in [
            "SdbWriteBYTETag",
            "SdbWriteStringTagDirect",
            "SdbFindNextDWORDIndexedTag",
            "SdbFindFirstStringIndexedTag",
            "SdbFindNextStringIndexedTag",
            "SdbGetDatabaseInformationByName",
            "SdbReadApphelpDetailsData",
            "SdbFindFirstTagRef",
            "SdbFindNextTagRef",
            "SdbReadWORDTagRef",
            "SdbReadDWORDTagRef",
            "SdbReadQWORDTagRef",
            "SdbReadStringTagRef",
        ] {
            assert!(crate::lookup("apphelp.dll", sym).is_some(), "missing apphelp.dll!{sym}");
        }

        // Build an SDB with DATABASE -> two EXE entries containing WORD/DWORD/QWORD/STRINGREF.
        let mut st_item = Vec::new();
        for u in to_wide_z("FirstExe") {
            st_item.extend_from_slice(&u.to_le_bytes());
        }
        let mut st_body = Vec::new();
        st_body.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
        st_body.extend_from_slice(&(st_item.len() as u32).to_le_bytes());
        st_body.extend_from_slice(&st_item);

        let mut exe1_body = Vec::new();
        exe1_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        exe1_body.extend_from_slice(&6u32.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_INDEX_TAG.to_le_bytes()); // TAG_TYPE_WORD
        exe1_body.extend_from_slice(&0xBEEFu16.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_SIZE.to_le_bytes());
        exe1_body.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_TIME.to_le_bytes());
        exe1_body.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());

        let mut exe2_body = Vec::new();
        exe2_body.extend_from_slice(&TAG_SIZE.to_le_bytes());
        exe2_body.extend_from_slice(&0x5566_7788u32.to_le_bytes());

        let mut db_body = Vec::new();
        db_body.extend_from_slice(&TAG_EXE.to_le_bytes());
        db_body.extend_from_slice(&(exe1_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&exe1_body);
        db_body.extend_from_slice(&TAG_EXE.to_le_bytes());
        db_body.extend_from_slice(&(exe2_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&exe2_body);

        let mut bytes = PdbData::empty().bytes;
        bytes.extend_from_slice(&TAG_DATABASE.to_le_bytes());
        bytes.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&db_body);
        bytes.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
        bytes.extend_from_slice(&(st_body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&st_body);

        let pdb_h = alloc_handle();
        let hsdb_h = alloc_handle();
        {
            let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            st.pdbs.insert(pdb_h, PdbData::from_bytes(bytes).unwrap());
            st.hsdbs.insert(hsdb_h, HsdbContext { main_pdb: pdb_h, ..Default::default() });
        }
        let hsdb = hsdb_h as HANDLE;

        unsafe {
            let tr_db = SdbFindFirstTagRef(hsdb, TAGID_ROOT, TAG_DATABASE);
            assert_ne!(tr_db, TAGID_NULL);
            let tr_exe1 = SdbFindFirstTagRef(hsdb, tr_db, TAG_EXE);
            assert_ne!(tr_exe1, TAGID_NULL);
            let tr_exe2 = SdbFindNextTagRef(hsdb, tr_db, tr_exe1);
            assert_ne!(tr_exe2, TAGID_NULL);
            assert_ne!(tr_exe1, tr_exe2);
            assert_eq!(SdbFindNextTagRef(hsdb, tr_db, tr_exe2), TAGID_NULL);

            let tr_word = SdbFindFirstTagRef(hsdb, tr_exe1, TAG_INDEX_TAG);
            let tr_dword = SdbFindFirstTagRef(hsdb, tr_exe1, TAG_SIZE);
            let tr_qword = SdbFindFirstTagRef(hsdb, tr_exe1, TAG_TIME);
            let tr_name = SdbFindFirstTagRef(hsdb, tr_exe1, TAG_NAME);
            let tr_size2 = SdbFindFirstTagRef(hsdb, tr_exe2, TAG_SIZE);

            assert_eq!(SdbReadWORDTagRef(hsdb, tr_word, 0), 0xBEEF);
            assert_eq!(SdbReadDWORDTagRef(hsdb, tr_dword, 0), 0x1122_3344);
            assert_eq!(SdbReadQWORDTagRef(hsdb, tr_qword, 0), 0x0102_0304_0506_0708);
            assert_eq!(SdbReadDWORDTagRef(hsdb, tr_size2, 0), 0x5566_7788);

            // Wrong type, interior offset, and local-DB TAGREF return defaults.
            assert_eq!(SdbReadWORDTagRef(hsdb, tr_dword, 0xCAFE), 0xCAFE);
            assert_eq!(SdbReadDWORDTagRef(hsdb, tr_dword + 1, 7), 7);
            assert_eq!(SdbReadDWORDTagRef(hsdb, tr_dword | 0x1000_0000, 9), 9);
            assert_eq!(SdbReadQWORDTagRef(hsdb, tr_word, 0xDEAD), 0xDEAD);

            // Unaligned wide string buffer & insufficient buffer rejection.
            let mut raw = [0x99u8; 40];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SdbReadStringTagRef(hsdb, tr_name, unaligned, 4), FALSE);
            assert_eq!(raw, [0x99; 40]);
            assert_eq!(SdbReadStringTagRef(hsdb, tr_name, unaligned, 16), TRUE);
            assert_eq!(read_wide_z(unaligned, 16), "FirstExe");
            assert_eq!(raw[0], 0x99);
            assert_eq!(SdbReadStringTagRef(hsdb, tr_dword, unaligned, 16), FALSE);

            SdbReleaseDatabase(hsdb);
            assert_eq!(SdbFindFirstTagRef(hsdb, TAGID_ROOT, TAG_DATABASE), TAGID_NULL);
            assert_eq!(SdbReadDWORDTagRef(hsdb, tr_dword, 123), 123);
        }
    }
}
