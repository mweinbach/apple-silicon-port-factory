// Ported from Wine 11.23 dlls/msi/ and include/msi.h, include/msiquery.h (LGPL-2.1-or-later)
//! `msi.dll`: Windows Installer core API — MSI handle manager, records,
//! structured in-memory & persisted databases, SQL view query engine
//! (`CREATE TABLE`, `INSERT`, `SELECT`, `UPDATE`, `DELETE`, `DROP TABLE` with
//! `?` parameter binding and `WHERE`/`ORDER BY`), summary info, session
//! properties, product/component/feature queries, MD5 file hashing
//! (`MsiGetFileHashA/W`), PE version extraction (`MsiGetFileVersionA/W`),
//! OLE compound-file package verification (`MsiVerifyPackageA/W`), UI/logging
//! state, and `CLSID_MsiInstaller` COM factory.

mod descriptor;
mod registration;
mod session;
pub use session::{
    MsiGetFeatureInfoA, MsiGetFeatureInfoW, MsiGetSourcePathA, MsiGetSourcePathW, MsiGetTargetPathA,
    MsiGetTargetPathW, MsiSetTargetPathA, MsiSetTargetPathW, MsiSetFeatureAttributesA,
    MsiSetFeatureAttributesW,
};
// @exports MsiGetFeatureInfoA MsiGetFeatureInfoW MsiGetSourcePathA MsiGetSourcePathW MsiGetTargetPathA
// @exports MsiGetTargetPathW MsiSetTargetPathA MsiSetTargetPathW MsiSetFeatureAttributesA
// @exports MsiSetFeatureAttributesW
pub use descriptor::{MsiDecomposeDescriptorA, MsiDecomposeDescriptorW, MsiGetShortcutTargetA, MsiGetShortcutTargetW};
pub use registration::{
    MsiQueryComponentStateA, MsiQueryComponentStateW,
    MsiGetProductCodeA, MsiGetProductCodeW, MsiSourceListAddSourceExA, MsiSourceListAddSourceExW,
    MsiSourceListClearSourceA, MsiSourceListClearSourceW, MsiSourceListForceResolutionExA,
    MsiSourceListForceResolutionExW, MsiSourceListEnumSourcesA, MsiSourceListEnumSourcesW,
    MsiSourceListGetInfoA, MsiSourceListGetInfoW, MsiSourceListSetInfoA, MsiSourceListSetInfoW,
    MsiSourceListEnumMediaDisksA, MsiSourceListEnumMediaDisksW, MsiSourceListAddMediaDiskA,
    MsiSourceListAddMediaDiskW, MsiSourceListClearMediaDiskA, MsiSourceListClearMediaDiskW,
};
// @exports MsiDecomposeDescriptorA MsiDecomposeDescriptorW MsiGetShortcutTargetA MsiGetShortcutTargetW
// @exports MsiGetProductCodeA MsiGetProductCodeW
// @exports MsiQueryComponentStateA MsiQueryComponentStateW
// @exports MsiSourceListAddSourceExA MsiSourceListAddSourceExW MsiSourceListClearSourceA
// @exports MsiSourceListClearSourceW MsiSourceListForceResolutionExA MsiSourceListForceResolutionExW
// @exports MsiSourceListEnumSourcesA MsiSourceListEnumSourcesW MsiSourceListGetInfoA MsiSourceListGetInfoW
// @exports MsiSourceListSetInfoA MsiSourceListSetInfoW MsiSourceListEnumMediaDisksA
// @exports MsiSourceListEnumMediaDisksW MsiSourceListAddMediaDiskA MsiSourceListAddMediaDiskW
// @exports MsiSourceListClearMediaDiskA MsiSourceListClearMediaDiskW

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::strings::{
    read_ansi_z, read_wide_z, to_wide_z, write_ansi_z, write_wide_z,
};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (7, "MsiCloseAllHandles"),
    (8, "MsiCloseHandle"),
    (15, "MsiConfigureProductA"),
    (16, "MsiConfigureProductW"),
    (17, "MsiCreateRecord"),
    (20, "MsiDatabaseCommit"),
    (25, "MsiDatabaseGetPrimaryKeysA"),
    (26, "MsiDatabaseGetPrimaryKeysW"),
    (31, "MsiDatabaseOpenViewA"),
    (32, "MsiDatabaseOpenViewW"),
    (36, "MsiEnumClientsA"),
    (37, "MsiEnumClientsW"),
    (40, "MsiEnumComponentsA"),
    (41, "MsiEnumComponentsW"),
    (42, "MsiEnumFeaturesA"),
    (43, "MsiEnumFeaturesW"),
    (44, "MsiEnumProductsA"),
    (45, "MsiEnumProductsW"),
    (46, "MsiEvaluateConditionA"),
    (47, "MsiEvaluateConditionW"),
    (48, "MsiGetLastErrorRecord"),
    (49, "MsiGetActiveDatabase"),
    (52, "MsiGetDatabaseState"),
    (55, "MsiGetFeatureInfoA"),
    (56, "MsiGetFeatureInfoW"),
    (63, "MsiGetLanguage"),
    (64, "MsiGetMode"),
    (65, "MsiGetProductCodeA"),
    (66, "MsiGetProductCodeW"),
    (67, "MsiGetProductInfoA"),
    (70, "MsiGetProductInfoW"),
    (71, "MsiGetProductPropertyA"),
    (72, "MsiGetProductPropertyW"),
    (73, "MsiGetPropertyA"),
    (74, "MsiGetPropertyW"),
    (75, "MsiGetSourcePathA"),
    (76, "MsiGetSourcePathW"),
    (77, "MsiGetSummaryInformationA"),
    (78, "MsiGetSummaryInformationW"),
    (79, "MsiGetTargetPathA"),
    (80, "MsiGetTargetPathW"),
    (87, "MsiInstallProductA"),
    (88, "MsiInstallProductW"),
    (89, "MsiLocateComponentA"),
    (90, "MsiLocateComponentW"),
    (91, "MsiOpenDatabaseA"),
    (92, "MsiOpenDatabaseW"),
    (93, "MsiOpenPackageA"),
    (94, "MsiOpenPackageW"),
    (95, "MsiOpenProductA"),
    (96, "MsiOpenProductW"),
    // Wine 12 dlls/msi/msi.spec assigns 110–125 to the query and record APIs.
    // The next ordinals belong to the separate reinstall-feature family.
    (110, "MsiQueryFeatureStateA"),
    (111, "MsiQueryFeatureStateW"),
    (112, "MsiQueryProductStateA"),
    (113, "MsiQueryProductStateW"),
    (114, "MsiRecordDataSize"),
    (115, "MsiRecordGetFieldCount"),
    (116, "MsiRecordGetInteger"),
    (117, "MsiRecordGetStringA"),
    (118, "MsiRecordGetStringW"),
    (119, "MsiRecordIsNull"),
    (120, "MsiRecordReadStream"),
    (121, "MsiRecordSetInteger"),
    (122, "MsiRecordSetStreamA"),
    (123, "MsiRecordSetStreamW"),
    (124, "MsiRecordSetStringA"),
    (125, "MsiRecordSetStringW"),
    (130, "MsiReinstallProductA"),
    (131, "MsiReinstallProductW"),
    (136, "MsiSetExternalUIA"),
    (137, "MsiSetExternalUIW"),
    (141, "MsiSetInternalUI"),
    (143, "MsiSetMode"),
    (144, "MsiSetPropertyA"),
    (145, "MsiSetPropertyW"),
    (146, "MsiSetTargetPathA"),
    (147, "MsiSetTargetPathW"),
    (148, "MsiSummaryInfoGetPropertyA"),
    (149, "MsiSummaryInfoGetPropertyCount"),
    (150, "MsiSummaryInfoGetPropertyW"),
    (151, "MsiSummaryInfoPersist"),
    (152, "MsiSummaryInfoSetPropertyA"),
    (153, "MsiSummaryInfoSetPropertyW"),
    (156, "MsiVerifyPackageA"),
    (157, "MsiVerifyPackageW"),
    (158, "MsiViewClose"),
    (159, "MsiViewExecute"),
    (160, "MsiViewFetch"),
    (161, "MsiViewGetErrorA"),
    (162, "MsiViewGetErrorW"),
    (163, "MsiViewModify"),
    (164, "MsiDatabaseIsTablePersistentA"),
    (165, "MsiDatabaseIsTablePersistentW"),
    (166, "MsiViewGetColumnInfo"),
    (167, "MsiRecordClearData"),
    (168, "MsiEnableLogA"),
    (169, "MsiEnableLogW"),
    (170, "MsiFormatRecordA"),
    (171, "MsiFormatRecordW"),
    (172, "MsiGetComponentPathA"),
    (173, "MsiGetComponentPathW"),
    (182, "DllGetVersion"),
    (189, "MsiConfigureProductExA"),
    (190, "MsiConfigureProductExW"),
    (194, "MsiGetFileVersionA"),
    (195, "MsiGetFileVersionW"),
    (200, "MsiDecomposeDescriptorA"),
    (201, "MsiDecomposeDescriptorW"),
    (204, "MsiEnumRelatedProductsA"),
    (205, "MsiEnumRelatedProductsW"),
    (206, "MsiSetFeatureAttributesA"),
    (207, "MsiSetFeatureAttributesW"),
    (216, "MsiGetShortcutTargetA"),
    (217, "MsiGetShortcutTargetW"),
    (218, "MsiGetFileHashA"),
    (219, "MsiGetFileHashW"),
    (231, "MsiOpenPackageExA"),
    (232, "MsiOpenPackageExW"),
    (245, "MsiEnumProductsExA"),
    (246, "MsiEnumProductsExW"),
    (247, "MsiGetProductInfoExA"),
    (248, "MsiGetProductInfoExW"),
    (249, "MsiQueryComponentStateA"),
    (250, "MsiQueryComponentStateW"),
    (251, "MsiQueryFeatureStateExA"),
    (252, "MsiQueryFeatureStateExW"),
    (255, "MsiSourceListAddSourceExA"),
    (256, "MsiSourceListAddSourceExW"),
    (257, "MsiSourceListClearSourceA"),
    (258, "MsiSourceListClearSourceW"),
    (261, "MsiSourceListForceResolutionExA"),
    (262, "MsiSourceListForceResolutionExW"),
    (263, "MsiSourceListEnumSourcesA"),
    (264, "MsiSourceListEnumSourcesW"),
    (265, "MsiSourceListGetInfoA"),
    (266, "MsiSourceListGetInfoW"),
    (267, "MsiSourceListSetInfoA"),
    (268, "MsiSourceListSetInfoW"),
    (271, "MsiSourceListEnumMediaDisksA"),
    (272, "MsiSourceListEnumMediaDisksW"),
    (273, "MsiSourceListAddMediaDiskA"),
    (274, "MsiSourceListAddMediaDiskW"),
    (275, "MsiSourceListClearMediaDiskA"),
    (276, "MsiSourceListClearMediaDiskW"),
    (281, "MsiSetExternalUIRecord"),
    (289, "MsiEnumComponentsExA"),
    (290, "MsiEnumComponentsExW"),
    (291, "MsiEnumClientsExA"),
    (292, "MsiEnumClientsExW"),
    (293, "MsiGetComponentPathExA"),
    (294, "MsiGetComponentPathExW"),
];

// ---------------------------------------------------------------------------
// MSI types, constants, and error codes
// ---------------------------------------------------------------------------

pub type MSIHANDLE = u32;
pub type INSTALLSTATE = i32;
pub type INSTALLUILEVEL = u32;

pub const MSI_NULL_INTEGER: i32 = i32::MIN; // 0x8000_0000

pub const INSTALLSTATE_NOTUSED: INSTALLSTATE = -7;
pub const INSTALLSTATE_BADCONFIG: INSTALLSTATE = -6;
pub const INSTALLSTATE_INCOMPLETE: INSTALLSTATE = -5;
pub const INSTALLSTATE_SOURCEABSENT: INSTALLSTATE = -4;
pub const INSTALLSTATE_MOREDATA: INSTALLSTATE = -3;
pub const INSTALLSTATE_INVALIDARG: INSTALLSTATE = -2;
pub const INSTALLSTATE_UNKNOWN: INSTALLSTATE = -1;
pub const INSTALLSTATE_BROKEN: INSTALLSTATE = 0;
pub const INSTALLSTATE_ADVERTISED: INSTALLSTATE = 1;
pub const INSTALLSTATE_ABSENT: INSTALLSTATE = 2;
pub const INSTALLSTATE_LOCAL: INSTALLSTATE = 3;
pub const INSTALLSTATE_SOURCE: INSTALLSTATE = 4;
pub const INSTALLSTATE_DEFAULT: INSTALLSTATE = 5;

pub const INSTALLUILEVEL_NOCHANGE: INSTALLUILEVEL = 0;
pub const INSTALLUILEVEL_DEFAULT: INSTALLUILEVEL = 1;
pub const INSTALLUILEVEL_NONE: INSTALLUILEVEL = 2;
pub const INSTALLUILEVEL_BASIC: INSTALLUILEVEL = 3;
pub const INSTALLUILEVEL_REDUCED: INSTALLUILEVEL = 4;
pub const INSTALLUILEVEL_FULL: INSTALLUILEVEL = 5;

pub const MSIDBOPEN_READONLY: usize = 0;
pub const MSIDBOPEN_TRANSACT: usize = 1;
pub const MSIDBOPEN_DIRECT: usize = 2;
pub const MSIDBOPEN_CREATE: usize = 3;
pub const MSIDBOPEN_CREATEDIRECT: usize = 4;

pub const MSIDBSTATE_ERROR: i32 = -1;
pub const MSIDBSTATE_READ: i32 = 0;
pub const MSIDBSTATE_WRITE: i32 = 1;

pub const MSICONDITION_FALSE: i32 = 0;
pub const MSICONDITION_TRUE: i32 = 1;
pub const MSICONDITION_NONE: i32 = 2;
pub const MSICONDITION_ERROR: i32 = 3;

pub const MSICOLINFO_NAMES: u32 = 0;
pub const MSICOLINFO_TYPES: u32 = 1;

pub const MSIMODIFY_SEEK: i32 = -1;
pub const MSIMODIFY_REFRESH: i32 = 0;
pub const MSIMODIFY_INSERT: i32 = 1;
pub const MSIMODIFY_UPDATE: i32 = 2;
pub const MSIMODIFY_ASSIGN: i32 = 3;
pub const MSIMODIFY_REPLACE: i32 = 4;
pub const MSIMODIFY_MERGE: i32 = 5;
pub const MSIMODIFY_DELETE: i32 = 6;
pub const MSIMODIFY_INSERT_TEMPORARY: i32 = 7;

pub const ERROR_OPEN_FAILED: u32 = 110;
pub const ERROR_BAD_QUERY_SYNTAX: u32 = 1615;
pub const ERROR_INVALID_FIELD: u32 = 1616;
pub const ERROR_INSTALL_PACKAGE_OPEN_FAILED: u32 = 1619;
pub const ERROR_INSTALL_PACKAGE_INVALID: u32 = 1620;
pub const ERROR_FUNCTION_FAILED: u32 = 1627;
pub const ERROR_INVALID_TABLE: u32 = 1628;
pub const ERROR_DATATYPE_MISMATCH: u32 = 1629;
pub const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
pub const ERROR_UNKNOWN_PRODUCT: u32 = 1605;
pub const ERROR_UNKNOWN_FEATURE: u32 = 1606;
pub const ERROR_UNKNOWN_COMPONENT: u32 = 1607;
pub const ERROR_UNKNOWN_PROPERTY: u32 = 1608;
pub const ERROR_INVALID_HANDLE_STATE: u32 = 1609;
pub const ERROR_FILE_INVALID: u32 = 1006;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

pub const CLSID_MsiInstaller: Guid = guid("000c1090-0000-0000-c000-000000000046");
pub const IID_IMsiServer: Guid = guid("000c101c-0000-0000-c000-000000000046");

const OLE_CF_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const PORT_MSI_MAGIC: &[u8; 8] = b"PFMSIDB1";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MSIFILEHASHINFO {
    pub dwFileHashInfoSize: u32,
    pub dwData: [u32; 4],
}
const _: () = assert!(std::mem::size_of::<MSIFILEHASHINFO>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DLLVERSIONINFO {
    pub cbSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformID: u32,
}

// ---------------------------------------------------------------------------
// Path resolution helper
// ---------------------------------------------------------------------------

fn resolve_path(raw: &str) -> PathBuf {
    let bytes = raw.as_bytes();
    let looks_win = (bytes.len() >= 2 && bytes[1] == b':') || raw.contains('\\');
    if looks_win {
        if let Some(h) = crate::path::to_host(raw) {
            return h;
        }
    } else if !raw.starts_with('/') {
        if let Some(h) = crate::path::to_host(raw) {
            return h;
        }
    }
    PathBuf::from(raw)
}

fn is_valid_guid_braced(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    for (idx, &ch) in b[1..37].iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Pure-Rust MD5 (RFC 1321) for MsiGetFileHashA/W
// ---------------------------------------------------------------------------

fn md5_digest(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

// ---------------------------------------------------------------------------
// Core MSI data model: Records, Tables, Databases, Views, Sessions, Summary
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum FieldVal {
    Null,
    Int(i32),
    Str(String),
    Stream { data: Vec<u8>, pos: usize },
}

#[derive(Clone, Debug)]
struct MsiRecord {
    fields: Vec<FieldVal>, // index 0 is field 0 (format/key), 1..=n are params
}

impl MsiRecord {
    fn new(param_count: u32) -> Self {
        let count = (param_count as usize).min(65535);
        Self {
            fields: vec![FieldVal::Null; count + 1],
        }
    }

    fn field_count(&self) -> u32 {
        self.fields.len().saturating_sub(1) as u32
    }

    fn get(&self, idx: u32) -> Option<&FieldVal> {
        self.fields.get(idx as usize)
    }

    fn get_mut(&mut self, idx: u32) -> Option<&mut FieldVal> {
        self.fields.get_mut(idx as usize)
    }

    fn as_string(&self, idx: u32) -> String {
        match self.get(idx) {
            Some(FieldVal::Str(s)) => s.clone(),
            Some(FieldVal::Int(n)) => n.to_string(),
            _ => String::new(),
        }
    }

    fn as_int(&self, idx: u32) -> i32 {
        match self.get(idx) {
            Some(FieldVal::Int(n)) => *n,
            Some(FieldVal::Str(s)) => s.trim().parse::<i32>().unwrap_or(MSI_NULL_INTEGER),
            _ => MSI_NULL_INTEGER,
        }
    }
}

#[derive(Clone, Debug)]
struct MsiColumn {
    name: String,
    col_type: String, // e.g., "s72", "i4", "v0"
    is_key: bool,
}

#[derive(Clone, Debug)]
struct MsiTable {
    name: String,
    columns: Vec<MsiColumn>,
    rows: Vec<Vec<FieldVal>>,
    persistent: bool,
}

impl MsiTable {
    fn col_index(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Debug)]
struct MsiDatabase {
    path: Option<PathBuf>,
    read_only: bool,
    tables: BTreeMap<String, MsiTable>,
    summary: BTreeMap<u32, SummaryProp>,
}

#[derive(Clone, Debug)]
enum SummaryProp {
    Int(i32),
    Str(String),
    FileTime(FILETIME),
}

impl MsiDatabase {
    fn new(path: Option<PathBuf>, read_only: bool) -> Self {
        let mut db = Self {
            path,
            read_only,
            tables: BTreeMap::new(),
            summary: BTreeMap::new(),
        };
        // Pre-populate standard `Property` table for convenience
        db.tables.insert(
            "Property".to_string(),
            MsiTable {
                name: "Property".to_string(),
                columns: vec![
                    MsiColumn {
                        name: "Property".to_string(),
                        col_type: "s72".to_string(),
                        is_key: true,
                    },
                    MsiColumn {
                        name: "Value".to_string(),
                        col_type: "l0".to_string(),
                        is_key: false,
                    },
                ],
                rows: Vec::new(),
                persistent: true,
            },
        );
        db
    }

    fn find_table_key(&self, name: &str) -> Option<String> {
        self.tables
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()
    }

    fn get_property(&self, key: &str) -> Option<String> {
        let tbl = self.tables.get("Property")?;
        for row in &tbl.rows {
            if let Some(FieldVal::Str(k)) = row.first() {
                if k == key {
                    return match row.get(1) {
                        Some(FieldVal::Str(v)) => Some(v.clone()),
                        Some(FieldVal::Int(n)) => Some(n.to_string()),
                        _ => Some(String::new()),
                    };
                }
            }
        }
        None
    }

    fn set_property(&mut self, key: &str, value: Option<&str>) {
        let tbl = self.tables.entry("Property".to_string()).or_insert_with(|| MsiTable {
            name: "Property".to_string(),
            columns: vec![
                MsiColumn {
                    name: "Property".to_string(),
                    col_type: "s72".to_string(),
                    is_key: true,
                },
                MsiColumn {
                    name: "Value".to_string(),
                    col_type: "l0".to_string(),
                    is_key: false,
                },
            ],
            rows: Vec::new(),
            persistent: true,
        });
        tbl.rows.retain(|r| !matches!(r.first(), Some(FieldVal::Str(k)) if k == key));
        if let Some(v) = value {
            if !v.is_empty() {
                tbl.rows.push(vec![
                    FieldVal::Str(key.to_string()),
                    FieldVal::Str(v.to_string()),
                ]);
            }
        }
    }

    fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(PORT_MSI_MAGIC);
        let persistent_tables: Vec<&MsiTable> =
            self.tables.values().filter(|t| t.persistent).collect();
        out.extend_from_slice(&(persistent_tables.len() as u32).to_le_bytes());
        for t in persistent_tables {
            write_str_bin(&mut out, &t.name);
            out.extend_from_slice(&(t.columns.len() as u32).to_le_bytes());
            for c in &t.columns {
                write_str_bin(&mut out, &c.name);
                write_str_bin(&mut out, &c.col_type);
                out.push(u8::from(c.is_key));
            }
            out.extend_from_slice(&(t.rows.len() as u32).to_le_bytes());
            for row in &t.rows {
                out.extend_from_slice(&(row.len() as u32).to_le_bytes());
                for f in row {
                    match f {
                        FieldVal::Null => out.push(0),
                        FieldVal::Int(n) => {
                            out.push(1);
                            out.extend_from_slice(&n.to_le_bytes());
                        }
                        FieldVal::Str(s) => {
                            out.push(2);
                            write_str_bin(&mut out, s);
                        }
                        FieldVal::Stream { data, .. } => {
                            out.push(3);
                            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                            out.extend_from_slice(data);
                        }
                    }
                }
            }
        }
        out
    }

    fn deserialize(bytes: &[u8], path: Option<PathBuf>, read_only: bool) -> Option<Self> {
        if bytes.len() < 12 || &bytes[..8] != PORT_MSI_MAGIC {
            return None;
        }
        let mut cur = 8usize;
        let t_count = read_u32_bin(bytes, &mut cur)? as usize;
        let mut db = Self {
            path,
            read_only,
            tables: BTreeMap::new(),
            summary: BTreeMap::new(),
        };
        for _ in 0..t_count {
            let name = read_str_bin(bytes, &mut cur)?;
            let c_count = read_u32_bin(bytes, &mut cur)? as usize;
            let mut columns = Vec::with_capacity(c_count);
            for _ in 0..c_count {
                let cname = read_str_bin(bytes, &mut cur)?;
                let ctype = read_str_bin(bytes, &mut cur)?;
                let is_key = *bytes.get(cur)? != 0;
                cur += 1;
                columns.push(MsiColumn {
                    name: cname,
                    col_type: ctype,
                    is_key,
                });
            }
            let r_count = read_u32_bin(bytes, &mut cur)? as usize;
            let mut rows = Vec::with_capacity(r_count);
            for _ in 0..r_count {
                let f_count = read_u32_bin(bytes, &mut cur)? as usize;
                let mut row = Vec::with_capacity(f_count);
                for _ in 0..f_count {
                    let tag = *bytes.get(cur)?;
                    cur += 1;
                    match tag {
                        0 => row.push(FieldVal::Null),
                        1 => {
                            let n = read_u32_bin(bytes, &mut cur)? as i32;
                            row.push(FieldVal::Int(n));
                        }
                        2 => {
                            let s = read_str_bin(bytes, &mut cur)?;
                            row.push(FieldVal::Str(s));
                        }
                        3 => {
                            let len = read_u32_bin(bytes, &mut cur)? as usize;
                            let end = cur.checked_add(len)?;
                            let slice = bytes.get(cur..end)?;
                            cur = end;
                            row.push(FieldVal::Stream {
                                data: slice.to_vec(),
                                pos: 0,
                            });
                        }
                        _ => return None,
                    }
                }
                rows.push(row);
            }
            db.tables.insert(
                name.clone(),
                MsiTable {
                    name,
                    columns,
                    rows,
                    persistent: true,
                },
            );
        }
        Some(db)
    }
}

fn write_str_bin(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

fn read_u32_bin(data: &[u8], cur: &mut usize) -> Option<u32> {
    let end = cur.checked_add(4)?;
    let s = data.get(*cur..end)?;
    *cur = end;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_str_bin(data: &[u8], cur: &mut usize) -> Option<String> {
    let len = read_u32_bin(data, cur)? as usize;
    let end = cur.checked_add(len)?;
    let s = data.get(*cur..end)?;
    *cur = end;
    Some(String::from_utf8_lossy(s).into_owned())
}

// ---------------------------------------------------------------------------
// Minimal MSI SQL Parser & View Executor
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct WhereCond {
    col: String,
    op: String,
    val: ExprVal,
}

#[derive(Clone, Debug)]
enum ExprVal {
    Param, // `?`
    Null,
    Int(i32),
    Str(String),
}

#[derive(Clone, Debug)]
enum ParsedQuery {
    CreateTable {
        name: String,
        columns: Vec<MsiColumn>,
    },
    DropTable {
        name: String,
    },
    Insert {
        table: String,
        cols: Vec<String>,
        values: Vec<ExprVal>,
        #[allow(dead_code)]
        temporary: bool,
    },
    Select {
        table: String,
        cols: Vec<String>, // empty or ["*"] means all columns
        where_conds: Vec<WhereCond>,
        order_by: Option<String>,
    },
    Update {
        table: String,
        assignments: Vec<(String, ExprVal)>,
        where_conds: Vec<WhereCond>,
    },
    Delete {
        table: String,
        where_conds: Vec<WhereCond>,
    },
}

fn strip_ident_quotes(s: &str) -> String {
    s.trim().trim_matches('`').trim_matches('"').trim_matches('[').trim_matches(']').to_string()
}

fn tokenize_sql(sql: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '\'' {
            let mut s = String::from("'");
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        s.push('\'');
                        i += 2;
                    } else {
                        s.push('\'');
                        i += 1;
                        break;
                    }
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            tokens.push(s);
            continue;
        }
        if c == '`' {
            let mut s = String::new();
            i += 1;
            while i < chars.len() && chars[i] != '`' {
                s.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            tokens.push(s);
            continue;
        }
        if matches!(c, '(' | ')' | ',' | '*' | '?' | ';') {
            tokens.push(c.to_string());
            i += 1;
            continue;
        }
        if matches!(c, '=' | '<' | '>' | '!') {
            let mut op = c.to_string();
            if i + 1 < chars.len() && matches!(chars[i + 1], '=' | '>') {
                op.push(chars[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
            tokens.push(op);
            continue;
        }
        let mut w = String::new();
        while i < chars.len()
            && !chars[i].is_whitespace()
            && !matches!(chars[i], '(' | ')' | ',' | '*' | '?' | '=' | '<' | '>' | '!' | ';')
        {
            w.push(chars[i]);
            i += 1;
        }
        tokens.push(w);
    }
    tokens
}

fn parse_expr_val(tok: &str) -> ExprVal {
    if tok == "?" {
        ExprVal::Param
    } else if tok.eq_ignore_ascii_case("NULL") {
        ExprVal::Null
    } else if tok.starts_with('\'') && tok.ends_with('\'') && tok.len() >= 2 {
        ExprVal::Str(tok[1..tok.len() - 1].to_string())
    } else if let Ok(n) = tok.parse::<i32>() {
        ExprVal::Int(n)
    } else {
        ExprVal::Str(strip_ident_quotes(tok))
    }
}

fn parse_where_clause(tokens: &[String]) -> Vec<WhereCond> {
    let mut conds = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].eq_ignore_ascii_case("AND") {
            i += 1;
            continue;
        }
        if tokens[i].eq_ignore_ascii_case("ORDER") {
            break;
        }
        if i + 2 >= tokens.len() {
            break;
        }
        let col = strip_ident_quotes(&tokens[i]);
        let op = tokens[i + 1].to_ascii_uppercase();
        if op == "IS" {
            if i + 3 < tokens.len() && tokens[i + 2].eq_ignore_ascii_case("NOT") {
                conds.push(WhereCond {
                    col,
                    op: "IS NOT".to_string(),
                    val: ExprVal::Null,
                });
                i += 4;
            } else {
                conds.push(WhereCond {
                    col,
                    op: "IS".to_string(),
                    val: ExprVal::Null,
                });
                i += 3;
            }
        } else {
            let val = parse_expr_val(&tokens[i + 2]);
            conds.push(WhereCond { col, op, val });
            i += 3;
        }
    }
    conds
}

fn parse_msi_sql(sql: &str) -> Result<ParsedQuery, u32> {
    let tokens: Vec<String> = tokenize_sql(sql)
        .into_iter()
        .filter(|t| t != ";")
        .collect();
    if tokens.is_empty() {
        return Err(ERROR_BAD_QUERY_SYNTAX);
    }
    let kw = tokens[0].to_ascii_uppercase();
    match kw.as_str() {
        "CREATE" => {
            if tokens.len() < 4 || !tokens[1].eq_ignore_ascii_case("TABLE") {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let name = strip_ident_quotes(&tokens[2]);
            let open = tokens.iter().position(|t| t == "(").ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            let close = tokens.iter().rposition(|t| t == ")").ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            if close <= open {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let inner = &tokens[open + 1..close];
            // Split top-level comma-separated column specs / PRIMARY KEY
            let mut segments: Vec<&[String]> = Vec::new();
            let mut depth = 0i32;
            let mut start = 0usize;
            for (idx, tok) in inner.iter().enumerate() {
                if tok == "(" {
                    depth += 1;
                } else if tok == ")" {
                    depth -= 1;
                } else if tok == "," && depth == 0 {
                    segments.push(&inner[start..idx]);
                    start = idx + 1;
                }
            }
            if start < inner.len() {
                segments.push(&inner[start..]);
            }
            let mut columns: Vec<MsiColumn> = Vec::new();
            let mut pkeys: Vec<String> = Vec::new();
            for seg in segments {
                if seg.is_empty() {
                    continue;
                }
                if seg.len() >= 2
                    && seg[0].eq_ignore_ascii_case("PRIMARY")
                    && seg[1].eq_ignore_ascii_case("KEY")
                {
                    for tok in &seg[2..] {
                        if tok != "(" && tok != ")" && tok != "," {
                            pkeys.push(strip_ident_quotes(tok));
                        }
                    }
                    continue;
                }
                let col_name = strip_ident_quotes(&seg[0]);
                let raw_type = seg.get(1).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
                let col_type = match raw_type.as_str() {
                    "SHORT" | "INT" | "INTEGER" => "i2".to_string(),
                    "LONG" => "i4".to_string(),
                    "OBJECT" => "v0".to_string(),
                    "CHAR" | "CHARACTER" | "LONGCHAR" => "s0".to_string(),
                    _ => "s0".to_string(),
                };
                // Check inline PRIMARY KEY
                let inline_pk = seg.windows(2).any(|w| {
                    w[0].eq_ignore_ascii_case("PRIMARY") && w[1].eq_ignore_ascii_case("KEY")
                });
                if inline_pk {
                    pkeys.push(col_name.clone());
                }
                columns.push(MsiColumn {
                    name: col_name,
                    col_type,
                    is_key: false,
                });
            }
            for col in &mut columns {
                if pkeys.iter().any(|k| k.eq_ignore_ascii_case(&col.name)) {
                    col.is_key = true;
                }
            }
            if !columns.is_empty() && !columns.iter().any(|c| c.is_key) {
                columns[0].is_key = true;
            }
            Ok(ParsedQuery::CreateTable { name, columns })
        }
        "DROP" => {
            if tokens.len() < 3 || !tokens[1].eq_ignore_ascii_case("TABLE") {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            Ok(ParsedQuery::DropTable {
                name: strip_ident_quotes(&tokens[2]),
            })
        }
        "INSERT" => {
            if tokens.len() < 5 || !tokens[1].eq_ignore_ascii_case("INTO") {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let table = strip_ident_quotes(&tokens[2]);
            let temporary = tokens.last().is_some_and(|t| t.eq_ignore_ascii_case("TEMPORARY"));
            let vals_pos = tokens
                .iter()
                .position(|t| t.eq_ignore_ascii_case("VALUES"))
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            if vals_pos < 3 {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let mut cols = Vec::new();
            for tok in &tokens[3..vals_pos] {
                if tok != "(" && tok != ")" && tok != "," {
                    cols.push(strip_ident_quotes(tok));
                }
            }
            let open = tokens[vals_pos..]
                .iter()
                .position(|t| t == "(")
                .map(|p| p + vals_pos)
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            let close = tokens[open..]
                .iter()
                .position(|t| t == ")")
                .map(|p| p + open)
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            let mut values = Vec::new();
            for tok in &tokens[open + 1..close] {
                if tok != "," {
                    values.push(parse_expr_val(tok));
                }
            }
            Ok(ParsedQuery::Insert {
                table,
                cols,
                values,
                temporary,
            })
        }
        "SELECT" => {
            let from_pos = tokens
                .iter()
                .position(|t| t.eq_ignore_ascii_case("FROM"))
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            if from_pos + 1 >= tokens.len() {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let mut cols = Vec::new();
            for tok in &tokens[1..from_pos] {
                if tok != "," && !tok.eq_ignore_ascii_case("DISTINCT") {
                    cols.push(strip_ident_quotes(tok));
                }
            }
            let table = strip_ident_quotes(&tokens[from_pos + 1]);
            let where_pos = tokens[from_pos + 2..]
                .iter()
                .position(|t| t.eq_ignore_ascii_case("WHERE"))
                .map(|p| p + from_pos + 2);
            let order_pos = tokens[from_pos + 2..]
                .iter()
                .position(|t| t.eq_ignore_ascii_case("ORDER"))
                .map(|p| p + from_pos + 2);
            let where_conds = match where_pos {
                Some(wp) => {
                    if let Some(op) = order_pos {
                        if op <= wp {
                            return Err(ERROR_BAD_QUERY_SYNTAX);
                        }
                    }
                    let end = order_pos.filter(|&op| op > wp).unwrap_or(tokens.len());
                    parse_where_clause(&tokens[wp + 1..end])
                }
                None => Vec::new(),
            };
            let order_by = order_pos.and_then(|op| {
                let idx = if tokens.get(op + 1).is_some_and(|t| t.eq_ignore_ascii_case("BY")) {
                    op + 2
                } else {
                    op + 1
                };
                tokens.get(idx).map(|t| strip_ident_quotes(t))
            });
            Ok(ParsedQuery::Select {
                table,
                cols,
                where_conds,
                order_by,
            })
        }
        "UPDATE" => {
            if tokens.len() < 6 {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let table = strip_ident_quotes(&tokens[1]);
            let set_pos = tokens
                .iter()
                .position(|t| t.eq_ignore_ascii_case("SET"))
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            if set_pos < 2 {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let where_pos = tokens[set_pos + 1..]
                .iter()
                .position(|t| t.eq_ignore_ascii_case("WHERE"))
                .map(|p| p + set_pos + 1);
            let set_end = where_pos.unwrap_or(tokens.len());
            let mut assignments = Vec::new();
            let mut i = set_pos + 1;
            while i + 2 < set_end {
                if tokens[i] == "," {
                    i += 1;
                    continue;
                }
                let col = strip_ident_quotes(&tokens[i]);
                if tokens[i + 1] != "=" {
                    return Err(ERROR_BAD_QUERY_SYNTAX);
                }
                let val = parse_expr_val(&tokens[i + 2]);
                assignments.push((col, val));
                i += 3;
                if i < set_end && tokens[i] == "," {
                    i += 1;
                }
            }
            let where_conds = match where_pos {
                Some(wp) => parse_where_clause(&tokens[wp + 1..]),
                None => Vec::new(),
            };
            Ok(ParsedQuery::Update {
                table,
                assignments,
                where_conds,
            })
        }
        "DELETE" => {
            let from_pos = tokens
                .iter()
                .position(|t| t.eq_ignore_ascii_case("FROM"))
                .ok_or(ERROR_BAD_QUERY_SYNTAX)?;
            if from_pos + 1 >= tokens.len() {
                return Err(ERROR_BAD_QUERY_SYNTAX);
            }
            let table = strip_ident_quotes(&tokens[from_pos + 1]);
            let where_pos = tokens[from_pos + 2..]
                .iter()
                .position(|t| t.eq_ignore_ascii_case("WHERE"))
                .map(|p| p + from_pos + 2);
            let where_conds = match where_pos {
                Some(wp) => parse_where_clause(&tokens[wp + 1..]),
                None => Vec::new(),
            };
            Ok(ParsedQuery::Delete { table, where_conds })
        }
        _ => Err(ERROR_BAD_QUERY_SYNTAX),
    }
}

fn eval_expr(expr: &ExprVal, params: Option<&MsiRecord>, param_idx: &mut u32) -> FieldVal {
    match expr {
        ExprVal::Param => {
            let idx = *param_idx;
            *param_idx += 1;
            params
                .and_then(|r| r.get(idx))
                .cloned()
                .unwrap_or(FieldVal::Null)
        }
        ExprVal::Null => FieldVal::Null,
        ExprVal::Int(n) => FieldVal::Int(*n),
        ExprVal::Str(s) => FieldVal::Str(s.clone()),
    }
}

fn field_cmp(a: &FieldVal, b: &FieldVal) -> std::cmp::Ordering {
    match (a, b) {
        (FieldVal::Null, FieldVal::Null) => std::cmp::Ordering::Equal,
        (FieldVal::Null, _) => std::cmp::Ordering::Less,
        (_, FieldVal::Null) => std::cmp::Ordering::Greater,
        (FieldVal::Int(x), FieldVal::Int(y)) => x.cmp(y),
        (FieldVal::Str(x), FieldVal::Str(y)) => x.cmp(y),
        (FieldVal::Int(x), FieldVal::Str(y)) => {
            if let Ok(yn) = y.parse::<i32>() {
                x.cmp(&yn)
            } else {
                x.to_string().cmp(y)
            }
        }
        (FieldVal::Str(x), FieldVal::Int(y)) => {
            if let Ok(xn) = x.parse::<i32>() {
                xn.cmp(y)
            } else {
                x.cmp(&y.to_string())
            }
        }
        _ => std::cmp::Ordering::Equal,
    }
}

fn row_matches(_table: &MsiTable, row: &[FieldVal], conds: &[(usize, String, FieldVal)]) -> bool {
    for (ci, op, expected) in conds {
        let cell = row.get(*ci).unwrap_or(&FieldVal::Null);
        let ok = match op.as_str() {
            "=" => field_cmp(cell, expected) == std::cmp::Ordering::Equal,
            "<>" | "!=" => field_cmp(cell, expected) != std::cmp::Ordering::Equal,
            "<" => field_cmp(cell, expected) == std::cmp::Ordering::Less,
            "<=" => field_cmp(cell, expected) != std::cmp::Ordering::Greater,
            ">" => field_cmp(cell, expected) == std::cmp::Ordering::Greater,
            ">=" => field_cmp(cell, expected) != std::cmp::Ordering::Less,
            "IS" => matches!(cell, FieldVal::Null),
            "IS NOT" => !matches!(cell, FieldVal::Null),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

struct MsiView {
    db: Arc<Mutex<MsiDatabase>>,
    query: ParsedQuery,
    executed: bool,
    result_cols: Vec<MsiColumn>,
    result_rows: Vec<Vec<FieldVal>>,
    cursor: usize,
    last_error_col: String,
    last_error_code: u32,
}

struct MsiInstall {
    db: Arc<Mutex<MsiDatabase>>,
    properties: HashMap<String, String>,
    modes: HashMap<i32, bool>,
    feature_attrs: HashMap<String, u32>,
    language: u16,
}

struct MsiSummaryInfo {
    db: Arc<Mutex<MsiDatabase>>,
    props: BTreeMap<u32, SummaryProp>,
    writable: bool,
}

enum MsiObject {
    Record(MsiRecord),
    Database(Arc<Mutex<MsiDatabase>>),
    View(MsiView),
    Install(MsiInstall),
    SummaryInfo(MsiSummaryInfo),
}

struct ProductInfo {
    product_code: String,
    upgrade_code: String,
    state: INSTALLSTATE,
    properties: HashMap<String, String>,
    components: HashMap<String, String>, // component GUID -> path
}

struct MsiGlobalState {
    next_handle: MSIHANDLE,
    handles: HashMap<MSIHANDLE, MsiObject>,
    ui_level: INSTALLUILEVEL,
    log_mode: u32,
    log_file: Option<String>,
    products: HashMap<String, ProductInfo>, // uppercased product GUID -> info
    last_error_record: Option<MsiRecord>,
}

impl MsiGlobalState {
    fn new() -> Self {
        Self {
            next_handle: 1,
            handles: HashMap::new(),
            ui_level: INSTALLUILEVEL_DEFAULT,
            log_mode: 0,
            log_file: None,
            products: HashMap::new(),
            last_error_record: None,
        }
    }

    fn alloc(&mut self, obj: MsiObject) -> MSIHANDLE {
        let h = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        self.handles.insert(h, obj);
        h
    }
}

fn msi_state() -> &'static Mutex<MsiGlobalState> {
    static STATE: OnceLock<Mutex<MsiGlobalState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MsiGlobalState::new()))
}

// ---------------------------------------------------------------------------
// Output buffer helpers (MSI convention: *pcchBuf = required chars excl NUL)
// ---------------------------------------------------------------------------

unsafe fn write_msi_string_w(s: &str, buf: LPWSTR, pcch: *mut u32) -> u32 {
    let units: Vec<u16> = s.encode_utf16().collect();
    let needed = units.len() as u32;
    if pcch.is_null() {
        return if buf.is_null() {
            ERROR_SUCCESS
        } else {
            ERROR_INVALID_PARAMETER
        };
    }
    let cap = std::ptr::read_unaligned(pcch);
    if buf.is_null() {
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_SUCCESS;
    }
    if cap <= needed {
        if cap > 0 {
            for (i, &u) in units[..(cap as usize - 1)].iter().enumerate() {
                std::ptr::write_unaligned(buf.add(i), u);
            }
            std::ptr::write_unaligned(buf.add(cap as usize - 1), 0u16);
        }
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_MORE_DATA;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    std::ptr::write_unaligned(buf.add(units.len()), 0u16);
    std::ptr::write_unaligned(pcch, needed);
    ERROR_SUCCESS
}

unsafe fn write_msi_string_a(s: &str, buf: LPSTR, pcch: *mut u32) -> u32 {
    let bytes = s.as_bytes();
    let needed = bytes.len() as u32;
    if pcch.is_null() {
        return if buf.is_null() {
            ERROR_SUCCESS
        } else {
            ERROR_INVALID_PARAMETER
        };
    }
    let cap = std::ptr::read_unaligned(pcch);
    if buf.is_null() {
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_SUCCESS;
    }
    if cap <= needed {
        if cap > 0 {
            let n = (cap as usize) - 1;
            if n > 0 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, n);
            }
            std::ptr::write_unaligned(buf.add(n), 0u8);
        }
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_MORE_DATA;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    std::ptr::write_unaligned(buf.add(bytes.len()), 0u8);
    std::ptr::write_unaligned(pcch, needed);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Handle management
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiCloseHandle(h: MSIHANDLE) -> u32 {
    if h == 0 {
        return ERROR_SUCCESS;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.remove(&h).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn MsiCloseAllHandles() -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let n = st.handles.len() as u32;
    st.handles.clear();
    n
}

pub unsafe extern "win64" fn MsiGetLastErrorRecord() -> MSIHANDLE {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.last_error_record.take() {
        Some(rec) => st.alloc(MsiObject::Record(rec)),
        None => 0,
    }
}

// ---------------------------------------------------------------------------
// Record APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiCreateRecord(c_params: u32) -> MSIHANDLE {
    if c_params > 65535 {
        return 0;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    st.alloc(MsiObject::Record(MsiRecord::new(c_params)))
}

pub unsafe extern "win64" fn MsiRecordGetFieldCount(h_record: MSIHANDLE) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.field_count(),
        _ => u32::MAX,
    }
}

pub unsafe extern "win64" fn MsiRecordIsNull(h_record: MSIHANDLE, i_field: u32) -> BOOL {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get(i_field) {
            Some(FieldVal::Null) | None => TRUE,
            _ => FALSE,
        },
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn MsiRecordGetInteger(h_record: MSIHANDLE, i_field: u32) -> i32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_int(i_field),
        _ => MSI_NULL_INTEGER,
    }
}

pub unsafe extern "win64" fn MsiRecordSetInteger(
    h_record: MSIHANDLE,
    i_field: u32,
    i_value: i32,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = if i_value == MSI_NULL_INTEGER {
                    FieldVal::Null
                } else {
                    FieldVal::Int(i_value)
                };
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_PARAMETER,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordGetStringW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_string(i_field),
        _ => return ERROR_INVALID_HANDLE,
    };
    drop(st);
    write_msi_string_w(&s, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiRecordGetStringA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_string(i_field),
        _ => return ERROR_INVALID_HANDLE,
    };
    drop(st);
    write_msi_string_a(&s, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiRecordSetStringW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value: LPCWSTR,
) -> u32 {
    let val = if sz_value.is_null() {
        FieldVal::Null
    } else {
        let s = read_wide_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            FieldVal::Null
        } else {
            FieldVal::Str(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = val;
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_PARAMETER,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordSetStringA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value: LPCSTR,
) -> u32 {
    let val = if sz_value.is_null() {
        FieldVal::Null
    } else {
        let s = read_ansi_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            FieldVal::Null
        } else {
            FieldVal::Str(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = val;
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_PARAMETER,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordDataSize(h_record: MSIHANDLE, i_field: u32) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get(i_field) {
            Some(FieldVal::Null) | None => 0,
            Some(FieldVal::Int(_)) => 4,
            Some(FieldVal::Str(s)) => s.encode_utf16().count() as u32,
            Some(FieldVal::Stream { data, .. }) => data.len() as u32,
        },
        _ => 0,
    }
}

pub unsafe extern "win64" fn MsiRecordSetStreamW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_file_path: LPCWSTR,
) -> u32 {
    if i_field == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let data = if sz_file_path.is_null() {
        None
    } else {
        let p = resolve_path(&read_wide_z(sz_file_path, 32768));
        match std::fs::read(&p) {
            Ok(bytes) => Some(bytes),
            Err(_) => return ERROR_FILE_NOT_FOUND,
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = match data {
                    Some(d) => FieldVal::Stream { data: d, pos: 0 },
                    None => FieldVal::Null,
                };
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_PARAMETER,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordSetStreamA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_file_path: LPCSTR,
) -> u32 {
    if sz_file_path.is_null() {
        return MsiRecordSetStreamW(h_record, i_field, std::ptr::null());
    }
    let w = to_wide_z(&read_ansi_z(sz_file_path, 32768));
    MsiRecordSetStreamW(h_record, i_field, w.as_ptr())
}

pub unsafe extern "win64" fn MsiRecordReadStream(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_data_buf: LPSTR,
    pcb_data_buf: *mut u32,
) -> u32 {
    if pcb_data_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get_mut(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    match rec.get_mut(i_field) {
        Some(FieldVal::Stream { data, pos }) => {
            let remaining = data.len().saturating_sub(*pos);
            if sz_data_buf.is_null() {
                std::ptr::write_unaligned(pcb_data_buf, remaining as u32);
                return ERROR_SUCCESS;
            }
            let req = std::ptr::read_unaligned(pcb_data_buf) as usize;
            let n = req.min(remaining);
            if n > 0 {
                std::ptr::copy_nonoverlapping(data[*pos..*pos + n].as_ptr(), sz_data_buf, n);
                *pos += n;
            }
            std::ptr::write_unaligned(pcb_data_buf, n as u32);
            ERROR_SUCCESS
        }
        Some(FieldVal::Null) | None => {
            std::ptr::write_unaligned(pcb_data_buf, 0);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_DATATYPE_COMPAT,
    }
}

const ERROR_INVALID_DATATYPE_COMPAT: u32 = ERROR_INVALID_DATATYPE;
const ERROR_INVALID_DATATYPE: u32 = 1804;

pub unsafe extern "win64" fn MsiRecordClearData(h_record: MSIHANDLE) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => {
            for f in &mut rec.fields {
                *f = FieldVal::Null;
            }
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

fn format_msi_record_text(install: Option<&MsiInstall>, rec: &MsiRecord) -> String {
    let tmpl = rec.as_string(0);
    if tmpl.is_empty() {
        let mut parts = Vec::new();
        for i in 1..rec.fields.len() {
            if !matches!(rec.fields[i], FieldVal::Null) {
                parts.push(format!("{i}: {}", rec.as_string(i as u32)));
            }
        }
        return parts.join(" ");
    }
    let mut out = String::with_capacity(tmpl.len());
    let chars: Vec<char> = tmpl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == ']') {
                let token: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                if let Ok(idx) = token.parse::<u32>() {
                    out.push_str(&rec.as_string(idx));
                } else if let Some(inst) = install {
                    if let Some(v) = inst.properties.get(&token) {
                        out.push_str(v);
                    }
                }
                i = i + 2 + rel_end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub unsafe extern "win64" fn MsiFormatRecordW(
    h_install: MSIHANDLE,
    h_record: MSIHANDLE,
    sz_result_buf: LPWSTR,
    pcch_result_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    let install = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Some(inst),
        _ => None,
    };
    let formatted = format_msi_record_text(install, rec);
    drop(st);
    write_msi_string_w(&formatted, sz_result_buf, pcch_result_buf)
}

pub unsafe extern "win64" fn MsiFormatRecordA(
    h_install: MSIHANDLE,
    h_record: MSIHANDLE,
    sz_result_buf: LPSTR,
    pcch_result_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    let install = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Some(inst),
        _ => None,
    };
    let formatted = format_msi_record_text(install, rec);
    drop(st);
    write_msi_string_a(&formatted, sz_result_buf, pcch_result_buf)
}

// ---------------------------------------------------------------------------
// Database & SQL View APIs
// ---------------------------------------------------------------------------

fn open_database_inner(path_str: &str, persist_raw: usize, persist_path: Option<String>) -> Result<MsiDatabase, u32> {
    let host_path = if path_str.is_empty() {
        None
    } else {
        Some(resolve_path(path_str))
    };

    if persist_raw == MSIDBOPEN_CREATE || persist_raw == MSIDBOPEN_CREATEDIRECT {
        if let Some(ref hp) = host_path {
            if let Some(parent) = hp.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let db = MsiDatabase::new(Some(hp.clone()), false);
            std::fs::write(hp, db.serialize()).map_err(|_| ERROR_OPEN_FAILED)?;
            return Ok(db);
        }
        return Ok(MsiDatabase::new(None, false));
    }

    let Some(hp) = host_path else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let bytes = std::fs::read(&hp).map_err(|_| ERROR_OPEN_FAILED)?;
    let read_only = persist_raw == MSIDBOPEN_READONLY && persist_path.is_none();
    let save_path = persist_path.map(|p| resolve_path(&p)).or(Some(hp));

    if bytes.starts_with(PORT_MSI_MAGIC) {
        return MsiDatabase::deserialize(&bytes, save_path, read_only)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID);
    }
    if bytes.len() >= 8 && bytes[..8] == OLE_CF_MAGIC {
        // Real OLE Compound File (Windows .msi package) — open cleanly with metadata.
        return Ok(MsiDatabase::new(save_path, read_only));
    }
    Err(ERROR_INSTALL_PACKAGE_OPEN_FAILED)
}

pub unsafe extern "win64" fn MsiOpenDatabaseW(
    sz_database_path: LPCWSTR,
    sz_persist: LPCWSTR,
    ph_database: *mut MSIHANDLE,
) -> u32 {
    if ph_database.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_database, 0);
    if sz_database_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_database_path, 32768);
    let persist_raw = sz_persist as usize;
    let persist_path = if persist_raw > 0xFFFF {
        Some(read_wide_z(sz_persist, 32768))
    } else {
        None
    };
    match open_database_inner(&path_str, persist_raw, persist_path) {
        Ok(db) => {
            let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let h = st.alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
            std::ptr::write_unaligned(ph_database, h);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiOpenDatabaseA(
    sz_database_path: LPCSTR,
    sz_persist: LPCSTR,
    ph_database: *mut MSIHANDLE,
) -> u32 {
    if ph_database.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_database, 0);
    if sz_database_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_ansi_z(sz_database_path, 32768);
    let persist_raw = sz_persist as usize;
    let persist_path = if persist_raw > 0xFFFF {
        Some(read_ansi_z(sz_persist, 32768))
    } else {
        None
    };
    match open_database_inner(&path_str, persist_raw, persist_path) {
        Ok(db) => {
            let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let h = st.alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
            std::ptr::write_unaligned(ph_database, h);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiDatabaseCommit(h_database: MSIHANDLE) -> u32 {
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    if db.read_only {
        return ERROR_ACCESS_DENIED;
    }
    if let Some(ref hp) = db.path {
        if let Some(parent) = hp.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(hp, db.serialize()).is_err() {
            return ERROR_FUNCTION_FAILED;
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetDatabaseState(h_database: MSIHANDLE) -> i32 {
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return MSIDBSTATE_ERROR,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    if db.read_only {
        MSIDBSTATE_READ
    } else {
        MSIDBSTATE_WRITE
    }
}

pub unsafe extern "win64" fn MsiDatabaseIsTablePersistentW(
    h_database: MSIHANDLE,
    sz_table_name: LPCWSTR,
) -> i32 {
    if sz_table_name.is_null() {
        return MSICONDITION_ERROR;
    }
    let name = read_wide_z(sz_table_name, 1024);
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return MSICONDITION_ERROR,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    match db.find_table_key(&name).and_then(|k| db.tables.get(&k)) {
        Some(t) if t.persistent => MSICONDITION_TRUE,
        Some(_) => MSICONDITION_FALSE,
        None => MSICONDITION_NONE,
    }
}

pub unsafe extern "win64" fn MsiDatabaseIsTablePersistentA(
    h_database: MSIHANDLE,
    sz_table_name: LPCSTR,
) -> i32 {
    if sz_table_name.is_null() {
        return MSICONDITION_ERROR;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    MsiDatabaseIsTablePersistentW(h_database, w.as_ptr())
}

pub unsafe extern "win64" fn MsiDatabaseGetPrimaryKeysW(
    h_database: MSIHANDLE,
    sz_table_name: LPCWSTR,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if sz_table_name.is_null() || ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_record, 0);
    let name = read_wide_z(sz_table_name, 1024);
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    let keys: Vec<String> = {
        let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(k) = db.find_table_key(&name) else {
            return ERROR_INVALID_TABLE;
        };
        let tbl = &db.tables[&k];
        tbl.columns
            .iter()
            .filter(|c| c.is_key)
            .map(|c| c.name.clone())
            .collect()
    };
    let mut rec = MsiRecord::new(keys.len() as u32);
    rec.fields[0] = FieldVal::Str(name);
    for (i, k) in keys.into_iter().enumerate() {
        rec.fields[i + 1] = FieldVal::Str(k);
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.alloc(MsiObject::Record(rec));
    std::ptr::write_unaligned(ph_record, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiDatabaseGetPrimaryKeysA(
    h_database: MSIHANDLE,
    sz_table_name: LPCSTR,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if sz_table_name.is_null() || ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    MsiDatabaseGetPrimaryKeysW(h_database, w.as_ptr(), ph_record)
}

pub unsafe extern "win64" fn MsiDatabaseOpenViewW(
    h_database: MSIHANDLE,
    sz_query: LPCWSTR,
    ph_view: *mut MSIHANDLE,
) -> u32 {
    if sz_query.is_null() || ph_view.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_view, 0);
    let sql = read_wide_z(sz_query, 1024 * 1024);
    let query = match parse_msi_sql(&sql) {
        Ok(q) => q,
        Err(e) => return e,
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.handles.get(&h_database) {
        Some(MsiObject::Database(d)) => Arc::clone(d),
        _ => return ERROR_INVALID_HANDLE,
    };
    let view = MsiView {
        db,
        query,
        executed: false,
        result_cols: Vec::new(),
        result_rows: Vec::new(),
        cursor: 0,
        last_error_col: String::new(),
        last_error_code: 0,
    };
    let h = st.alloc(MsiObject::View(view));
    std::ptr::write_unaligned(ph_view, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiDatabaseOpenViewA(
    h_database: MSIHANDLE,
    sz_query: LPCSTR,
    ph_view: *mut MSIHANDLE,
) -> u32 {
    if sz_query.is_null() || ph_view.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_query, 1024 * 1024));
    MsiDatabaseOpenViewW(h_database, w.as_ptr(), ph_view)
}

pub unsafe extern "win64" fn MsiViewExecute(h_view: MSIHANDLE, h_record: MSIHANDLE) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let params = if h_record == 0 {
        None
    } else {
        match st.handles.get(&h_record) {
            Some(MsiObject::Record(r)) => Some(r.clone()),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    let Some(MsiObject::View(view)) = st.handles.get_mut(&h_view) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut db = view.db.lock().unwrap_or_else(|e| e.into_inner());
    view.result_cols.clear();
    view.result_rows.clear();
    view.cursor = 0;

    let mut param_idx = 1u32;
    let res: Result<(), u32> = match view.query.clone() {
        ParsedQuery::CreateTable { name, columns } => {
            if db.read_only {
                Err(ERROR_ACCESS_DENIED)
            } else {
                db.tables.insert(
                    name.clone(),
                    MsiTable {
                        name,
                        columns,
                        rows: Vec::new(),
                        persistent: true,
                    },
                );
                Ok(())
            }
        }
        ParsedQuery::DropTable { name } => {
            if db.read_only {
                Err(ERROR_ACCESS_DENIED)
            } else if let Some(k) = db.find_table_key(&name) {
                db.tables.remove(&k);
                Ok(())
            } else {
                Err(ERROR_INVALID_TABLE)
            }
        }
        ParsedQuery::Insert {
            table,
            cols,
            values,
            ..
        } => {
            let Some(k) = db.find_table_key(&table) else {
                return ERROR_INVALID_TABLE;
            };
            let tbl = db.tables.get_mut(&k).unwrap();
            let mut row = vec![FieldVal::Null; tbl.columns.len()];
            let evaled: Vec<FieldVal> = values
                .iter()
                .map(|v| eval_expr(v, params.as_ref(), &mut param_idx))
                .collect();
            if cols.is_empty() {
                for (i, val) in evaled.into_iter().enumerate() {
                    if i < row.len() {
                        row[i] = val;
                    }
                }
            } else {
                for (cname, val) in cols.iter().zip(evaled.into_iter()) {
                    if let Some(ci) = tbl.col_index(cname) {
                        row[ci] = val;
                    }
                }
            }
            tbl.rows.push(row);
            Ok(())
        }
        ParsedQuery::Select {
            table,
            cols,
            where_conds,
            order_by,
        } => {
            let Some(k) = db.find_table_key(&table) else {
                return ERROR_INVALID_TABLE;
            };
            let tbl = &db.tables[&k];
            let col_indices: Vec<usize> = if cols.is_empty() || (cols.len() == 1 && cols[0] == "*")
            {
                (0..tbl.columns.len()).collect()
            } else {
                let mut idxs = Vec::with_capacity(cols.len());
                for c in &cols {
                    let Some(ci) = tbl.col_index(c) else {
                        return ERROR_BAD_QUERY_SYNTAX;
                    };
                    idxs.push(ci);
                }
                idxs
            };
            let mut resolved_conds = Vec::with_capacity(where_conds.len());
            for wc in &where_conds {
                let Some(ci) = tbl.col_index(&wc.col) else {
                    return ERROR_BAD_QUERY_SYNTAX;
                };
                let val = eval_expr(&wc.val, params.as_ref(), &mut param_idx);
                resolved_conds.push((ci, wc.op.clone(), val));
            }
            let mut matched: Vec<Vec<FieldVal>> = tbl
                .rows
                .iter()
                .filter(|r| row_matches(tbl, r, &resolved_conds))
                .cloned()
                .collect();
            if let Some(ref ob) = order_by {
                if let Some(oci) = tbl.col_index(ob) {
                    matched.sort_by(|a, b| {
                        let av = a.get(oci).unwrap_or(&FieldVal::Null);
                        let bv = b.get(oci).unwrap_or(&FieldVal::Null);
                        field_cmp(av, bv)
                    });
                }
            }
            view.result_cols = col_indices.iter().map(|&ci| tbl.columns[ci].clone()).collect();
            view.result_rows = matched
                .into_iter()
                .map(|r| {
                    col_indices
                        .iter()
                        .map(|&ci| r.get(ci).cloned().unwrap_or(FieldVal::Null))
                        .collect()
                })
                .collect();
            Ok(())
        }
        ParsedQuery::Update {
            table,
            assignments,
            where_conds,
        } => {
            let Some(k) = db.find_table_key(&table) else {
                return ERROR_INVALID_TABLE;
            };
            let tbl = db.tables.get_mut(&k).unwrap();
            let mut resolved_assign = Vec::with_capacity(assignments.len());
            for (cname, expr) in &assignments {
                let Some(ci) = tbl.col_index(cname) else {
                    return ERROR_BAD_QUERY_SYNTAX;
                };
                resolved_assign.push((ci, eval_expr(expr, params.as_ref(), &mut param_idx)));
            }
            let mut resolved_conds = Vec::with_capacity(where_conds.len());
            for wc in &where_conds {
                let Some(ci) = tbl.col_index(&wc.col) else {
                    return ERROR_BAD_QUERY_SYNTAX;
                };
                resolved_conds.push((
                    ci,
                    wc.op.clone(),
                    eval_expr(&wc.val, params.as_ref(), &mut param_idx),
                ));
            }
            let tbl_ref_cols = tbl.columns.clone();
            let dummy = MsiTable {
                name: tbl.name.clone(),
                columns: tbl_ref_cols,
                rows: Vec::new(),
                persistent: tbl.persistent,
            };
            for row in &mut tbl.rows {
                if row_matches(&dummy, row, &resolved_conds) {
                    for (ci, val) in &resolved_assign {
                        if *ci < row.len() {
                            row[*ci] = val.clone();
                        }
                    }
                }
            }
            Ok(())
        }
        ParsedQuery::Delete { table, where_conds } => {
            let Some(k) = db.find_table_key(&table) else {
                return ERROR_INVALID_TABLE;
            };
            let tbl = db.tables.get_mut(&k).unwrap();
            let mut resolved_conds = Vec::with_capacity(where_conds.len());
            for wc in &where_conds {
                let Some(ci) = tbl.col_index(&wc.col) else {
                    return ERROR_BAD_QUERY_SYNTAX;
                };
                resolved_conds.push((
                    ci,
                    wc.op.clone(),
                    eval_expr(&wc.val, params.as_ref(), &mut param_idx),
                ));
            }
            let dummy = MsiTable {
                name: tbl.name.clone(),
                columns: tbl.columns.clone(),
                rows: Vec::new(),
                persistent: tbl.persistent,
            };
            tbl.rows.retain(|r| !row_matches(&dummy, r, &resolved_conds));
            Ok(())
        }
    };
    match res {
        Ok(()) => {
            view.executed = true;
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiViewFetch(
    h_view: MSIHANDLE,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_record, 0);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let next_row = match st.handles.get_mut(&h_view) {
        Some(MsiObject::View(v)) => {
            if !v.executed {
                return ERROR_FUNCTION_FAILED;
            }
            if v.cursor >= v.result_rows.len() {
                return ERROR_NO_MORE_ITEMS;
            }
            let r = v.result_rows[v.cursor].clone();
            v.cursor += 1;
            r
        }
        _ => return ERROR_INVALID_HANDLE,
    };
    let mut rec = MsiRecord::new(next_row.len() as u32);
    for (i, val) in next_row.into_iter().enumerate() {
        rec.fields[i + 1] = val;
    }
    let h = st.alloc(MsiObject::Record(rec));
    std::ptr::write_unaligned(ph_record, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiViewClose(h_view: MSIHANDLE) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_view) {
        Some(MsiObject::View(v)) => {
            v.executed = false;
            v.result_rows.clear();
            v.cursor = 0;
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiViewModify(
    h_view: MSIHANDLE,
    e_modify_mode: i32,
    h_record: MSIHANDLE,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let rec = match st.handles.get(&h_record) {
        Some(MsiObject::Record(r)) => r.clone(),
        _ => return ERROR_INVALID_HANDLE,
    };
    let Some(MsiObject::View(view)) = st.handles.get_mut(&h_view) else {
        return ERROR_INVALID_HANDLE;
    };
    let table_name = match &view.query {
        ParsedQuery::Select { table, .. } => table.clone(),
        _ => return ERROR_FUNCTION_FAILED,
    };
    let mut db = view.db.lock().unwrap_or_else(|e| e.into_inner());
    let Some(k) = db.find_table_key(&table_name) else {
        return ERROR_INVALID_TABLE;
    };
    let tbl = db.tables.get_mut(&k).unwrap();
    let new_row: Vec<FieldVal> = (0..tbl.columns.len())
        .map(|i| rec.get((i + 1) as u32).cloned().unwrap_or(FieldVal::Null))
        .collect();
    match e_modify_mode {
        MSIMODIFY_INSERT | MSIMODIFY_INSERT_TEMPORARY | MSIMODIFY_MERGE => {
            tbl.rows.push(new_row);
            ERROR_SUCCESS
        }
        MSIMODIFY_ASSIGN | MSIMODIFY_REPLACE | MSIMODIFY_UPDATE => {
            let key_idx = tbl.columns.iter().position(|c| c.is_key).unwrap_or(0);
            if let Some(existing) = tbl
                .rows
                .iter_mut()
                .find(|r| r.get(key_idx) == new_row.get(key_idx))
            {
                *existing = new_row;
            } else {
                tbl.rows.push(new_row);
            }
            ERROR_SUCCESS
        }
        MSIMODIFY_DELETE => {
            let key_idx = tbl.columns.iter().position(|c| c.is_key).unwrap_or(0);
            tbl.rows.retain(|r| r.get(key_idx) != new_row.get(key_idx));
            ERROR_SUCCESS
        }
        MSIMODIFY_REFRESH | MSIMODIFY_SEEK => ERROR_SUCCESS,
        _ => ERROR_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn MsiViewGetColumnInfo(
    h_view: MSIHANDLE,
    e_column_info: u32,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_record, 0);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let cols = match st.handles.get(&h_view) {
        Some(MsiObject::View(v)) => v.result_cols.clone(),
        _ => return ERROR_INVALID_HANDLE,
    };
    let mut rec = MsiRecord::new(cols.len() as u32);
    for (i, c) in cols.into_iter().enumerate() {
        let s = if e_column_info == MSICOLINFO_TYPES {
            c.col_type
        } else {
            c.name
        };
        rec.fields[i + 1] = FieldVal::Str(s);
    }
    let h = st.alloc(MsiObject::Record(rec));
    std::ptr::write_unaligned(ph_record, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiViewGetErrorW(
    h_view: MSIHANDLE,
    sz_column_name_buf: LPWSTR,
    pcch_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let (code, col) = match st.handles.get(&h_view) {
        Some(MsiObject::View(v)) => (v.last_error_code, v.last_error_col.clone()),
        _ => return u32::MAX, // MSIDBERROR_INVALIDARG
    };
    drop(st);
    let _ = write_msi_string_w(&col, sz_column_name_buf, pcch_buf);
    code
}

pub unsafe extern "win64" fn MsiViewGetErrorA(
    h_view: MSIHANDLE,
    sz_column_name_buf: LPSTR,
    pcch_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let (code, col) = match st.handles.get(&h_view) {
        Some(MsiObject::View(v)) => (v.last_error_code, v.last_error_col.clone()),
        _ => return u32::MAX,
    };
    drop(st);
    let _ = write_msi_string_a(&col, sz_column_name_buf, pcch_buf);
    code
}

// ---------------------------------------------------------------------------
// Summary Information APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiGetSummaryInformationW(
    h_database: MSIHANDLE,
    sz_database_path: LPCWSTR,
    ui_update_count: u32,
    ph_summary_info: *mut MSIHANDLE,
) -> u32 {
    if ph_summary_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_summary_info, 0);
    let db_arc = if h_database != 0 {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    } else if !sz_database_path.is_null() {
        let path_str = read_wide_z(sz_database_path, 32768);
        match open_database_inner(
            &path_str,
            if ui_update_count > 0 {
                MSIDBOPEN_TRANSACT
            } else {
                MSIDBOPEN_READONLY
            },
            None,
        ) {
            Ok(d) => Arc::new(Mutex::new(d)),
            Err(e) => return e,
        }
    } else {
        return ERROR_INVALID_PARAMETER;
    };
    let props = db_arc.lock().unwrap_or_else(|e| e.into_inner()).summary.clone();
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.alloc(MsiObject::SummaryInfo(MsiSummaryInfo {
        db: db_arc,
        props,
        writable: ui_update_count > 0,
    }));
    std::ptr::write_unaligned(ph_summary_info, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetSummaryInformationA(
    h_database: MSIHANDLE,
    sz_database_path: LPCSTR,
    ui_update_count: u32,
    ph_summary_info: *mut MSIHANDLE,
) -> u32 {
    if sz_database_path.is_null() {
        return MsiGetSummaryInformationW(
            h_database,
            std::ptr::null(),
            ui_update_count,
            ph_summary_info,
        );
    }
    let w = to_wide_z(&read_ansi_z(sz_database_path, 32768));
    MsiGetSummaryInformationW(h_database, w.as_ptr(), ui_update_count, ph_summary_info)
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyCount(
    h_summary_info: MSIHANDLE,
    pui_property_count: *mut u32,
) -> u32 {
    if pui_property_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_summary_info) {
        Some(MsiObject::SummaryInfo(si)) => {
            std::ptr::write_unaligned(pui_property_count, si.props.len() as u32);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyW(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    pui_data_type: *mut u32,
    pi_value: *mut i32,
    pft_value: *mut FILETIME,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let prop = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_summary_info) {
            Some(MsiObject::SummaryInfo(si)) => si.props.get(&ui_property).cloned(),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    match prop {
        None => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 0); // VT_EMPTY
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Int(v)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 3); // VT_I4
            }
            if !pi_value.is_null() {
                std::ptr::write_unaligned(pi_value, v);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::FileTime(ft)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 64); // VT_FILETIME
            }
            if !pft_value.is_null() {
                std::ptr::write_unaligned(pft_value, ft);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Str(s)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 30); // VT_LPSTR
            }
            write_msi_string_w(&s, sz_value_buf, pcch_value_buf)
        }
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyA(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    pui_data_type: *mut u32,
    pi_value: *mut i32,
    pft_value: *mut FILETIME,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let prop = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_summary_info) {
            Some(MsiObject::SummaryInfo(si)) => si.props.get(&ui_property).cloned(),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    match prop {
        None => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 0);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Int(v)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 3);
            }
            if !pi_value.is_null() {
                std::ptr::write_unaligned(pi_value, v);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::FileTime(ft)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 64);
            }
            if !pft_value.is_null() {
                std::ptr::write_unaligned(pft_value, ft);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Str(s)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 30);
            }
            write_msi_string_a(&s, sz_value_buf, pcch_value_buf)
        }
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoSetPropertyW(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    ui_data_type: u32,
    i_value: i32,
    pft_value: *const FILETIME,
    sz_value: LPCWSTR,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::SummaryInfo(si)) = st.handles.get_mut(&h_summary_info) else {
        return ERROR_INVALID_HANDLE;
    };
    if !si.writable {
        return ERROR_FUNCTION_FAILED;
    }
    match ui_data_type {
        0 => {
            si.props.remove(&ui_property);
        }
        2 | 3 => {
            si.props.insert(ui_property, SummaryProp::Int(i_value));
        }
        30 | 31 => {
            let s = if sz_value.is_null() {
                String::new()
            } else {
                read_wide_z(sz_value, 65536)
            };
            si.props.insert(ui_property, SummaryProp::Str(s));
        }
        64 => {
            let ft = if pft_value.is_null() {
                FILETIME::default()
            } else {
                std::ptr::read_unaligned(pft_value)
            };
            si.props.insert(ui_property, SummaryProp::FileTime(ft));
        }
        _ => return ERROR_DATATYPE_MISMATCH,
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiSummaryInfoSetPropertyA(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    ui_data_type: u32,
    i_value: i32,
    pft_value: *const FILETIME,
    sz_value: LPCSTR,
) -> u32 {
    if sz_value.is_null() {
        return MsiSummaryInfoSetPropertyW(
            h_summary_info,
            ui_property,
            ui_data_type,
            i_value,
            pft_value,
            std::ptr::null(),
        );
    }
    let w = to_wide_z(&read_ansi_z(sz_value, 65536));
    MsiSummaryInfoSetPropertyW(
        h_summary_info,
        ui_property,
        ui_data_type,
        i_value,
        pft_value,
        w.as_ptr(),
    )
}

pub unsafe extern "win64" fn MsiSummaryInfoPersist(h_summary_info: MSIHANDLE) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::SummaryInfo(si)) = st.handles.get(&h_summary_info) else {
        return ERROR_INVALID_HANDLE;
    };
    if !si.writable {
        return ERROR_FUNCTION_FAILED;
    }
    let mut db = si.db.lock().unwrap_or_else(|e| e.into_inner());
    db.summary = si.props.clone();
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Package / Install session & Properties
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiOpenPackageExW(
    sz_package_path: LPCWSTR,
    _dw_options: u32,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_package_path.is_null() || ph_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_product, 0);
    let path_str = read_wide_z(sz_package_path, 32768);
    // `#<handle>` syntax opens a package on an existing database handle.
    let db_arc = if let Some(h_str) = path_str.strip_prefix('#') {
        let Ok(db_h) = h_str.parse::<MSIHANDLE>() else {
            return ERROR_INVALID_PARAMETER;
        };
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&db_h) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    } else {
        match open_database_inner(&path_str, MSIDBOPEN_READONLY, None) {
            Ok(db) => Arc::new(Mutex::new(db)),
            Err(e) => return e,
        }
    };
    let mut props = HashMap::new();
    props.insert("VersionMsi".to_string(), "5.00".to_string());
    props.insert("VersionNT".to_string(), "1000".to_string());
    props.insert("VersionNT64".to_string(), "1000".to_string());
    {
        let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tbl) = db.tables.get("Property") {
            for row in &tbl.rows {
                if let (Some(FieldVal::Str(k)), Some(FieldVal::Str(v))) = (row.first(), row.get(1))
                {
                    props.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.alloc(MsiObject::Install(MsiInstall {
        db: db_arc,
        properties: props,
        modes: HashMap::new(),
        feature_attrs: HashMap::new(),
        language: 1033,
    }));
    std::ptr::write_unaligned(ph_product, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiOpenPackageExA(
    sz_package_path: LPCSTR,
    dw_options: u32,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    MsiOpenPackageExW(w.as_ptr(), dw_options, ph_product)
}

pub unsafe extern "win64" fn MsiOpenPackageW(
    sz_package_path: LPCWSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    MsiOpenPackageExW(sz_package_path, 0, ph_product)
}

pub unsafe extern "win64" fn MsiOpenPackageA(
    sz_package_path: LPCSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    MsiOpenPackageExA(sz_package_path, 0, ph_product)
}

pub unsafe extern "win64" fn MsiOpenProductW(
    sz_product: LPCWSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_product.is_null() || ph_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_product, 0);
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.products.contains_key(&prod.to_ascii_uppercase()) {
        return ERROR_UNKNOWN_PRODUCT;
    }
    drop(st);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let props = st
        .products
        .get(&prod.to_ascii_uppercase())
        .map(|p| p.properties.clone())
        .unwrap_or_default();
    let h = st.alloc(MsiObject::Install(MsiInstall {
        db: Arc::new(Mutex::new(MsiDatabase::new(None, true))),
        properties: props,
        modes: HashMap::new(),
        feature_attrs: HashMap::new(),
        language: 1033,
    }));
    std::ptr::write_unaligned(ph_product, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiOpenProductA(
    sz_product: LPCSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiOpenProductW(w.as_ptr(), ph_product)
}

pub unsafe extern "win64" fn MsiGetActiveDatabase(h_install: MSIHANDLE) -> MSIHANDLE {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Arc::clone(&inst.db),
        _ => return 0,
    };
    st.alloc(MsiObject::Database(db))
}

pub unsafe extern "win64" fn MsiGetPropertyW(
    h_install: MSIHANDLE,
    sz_name: LPCWSTR,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(sz_name, 4096);
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_install) {
            Some(MsiObject::Install(inst)) => inst.properties.get(&name).cloned().unwrap_or_default(),
            Some(MsiObject::Database(db)) => {
                db.lock().unwrap_or_else(|e| e.into_inner()).get_property(&name).unwrap_or_default()
            }
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    write_msi_string_w(&val, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetPropertyA(
    h_install: MSIHANDLE,
    sz_name: LPCSTR,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_ansi_z(sz_name, 4096);
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_install) {
            Some(MsiObject::Install(inst)) => inst.properties.get(&name).cloned().unwrap_or_default(),
            Some(MsiObject::Database(db)) => {
                db.lock().unwrap_or_else(|e| e.into_inner()).get_property(&name).unwrap_or_default()
            }
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    write_msi_string_a(&val, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiSetPropertyW(
    h_install: MSIHANDLE,
    sz_name: LPCWSTR,
    sz_value: LPCWSTR,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(sz_name, 4096);
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let value = if sz_value.is_null() {
        None
    } else {
        let s = read_wide_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_install) {
        Some(MsiObject::Install(inst)) => {
            match value {
                Some(v) => {
                    inst.properties.insert(name, v);
                }
                None => {
                    inst.properties.remove(&name);
                }
            }
            ERROR_SUCCESS
        }
        Some(MsiObject::Database(db)) => {
            db.lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_property(&name, value.as_deref());
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiSetPropertyA(
    h_install: MSIHANDLE,
    sz_name: LPCSTR,
    sz_value: LPCSTR,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wn = to_wide_z(&read_ansi_z(sz_name, 4096));
    if sz_value.is_null() {
        MsiSetPropertyW(h_install, wn.as_ptr(), std::ptr::null())
    } else {
        let wv = to_wide_z(&read_ansi_z(sz_value, 1024 * 1024));
        MsiSetPropertyW(h_install, wn.as_ptr(), wv.as_ptr())
    }
}

pub unsafe extern "win64" fn MsiGetProductPropertyW(
    h_product: MSIHANDLE,
    sz_property: LPCWSTR,
    lp_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    MsiGetPropertyW(h_product, sz_property, lp_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetProductPropertyA(
    h_product: MSIHANDLE,
    sz_property: LPCSTR,
    lp_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    MsiGetPropertyA(h_product, sz_property, lp_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetLanguage(h_install: MSIHANDLE) -> u16 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => inst.language,
        _ => 0,
    }
}

pub unsafe extern "win64" fn MsiGetMode(h_install: MSIHANDLE, e_run_mode: i32) -> BOOL {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => {
            i32::from(inst.modes.get(&e_run_mode).copied().unwrap_or(false))
        }
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn MsiSetMode(
    h_install: MSIHANDLE,
    e_run_mode: i32,
    f_state: BOOL,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_install) {
        Some(MsiObject::Install(inst)) => {
            inst.modes.insert(e_run_mode, f_state != 0);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiEvaluateConditionW(
    h_install: MSIHANDLE,
    sz_condition: LPCWSTR,
) -> i32 {
    if sz_condition.is_null() {
        return MSICONDITION_NONE;
    }
    let cond = read_wide_z(sz_condition, 4096);
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return MSICONDITION_NONE;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(inst)) = st.handles.get(&h_install) else {
        return MSICONDITION_ERROR;
    };
    if let Ok(n) = trimmed.parse::<i32>() {
        return if n != 0 { MSICONDITION_TRUE } else { MSICONDITION_FALSE };
    }
    if let Some(rest) = trimmed.strip_prefix("NOT ").or_else(|| trimmed.strip_prefix("not ")) {
        let name = rest.trim();
        let present = inst.properties.get(name).is_some_and(|v| !v.is_empty());
        return if !present { MSICONDITION_TRUE } else { MSICONDITION_FALSE };
    }
    if let Some((lhs, rhs)) = trimmed.split_once('=') {
        let lval = inst
            .properties
            .get(lhs.trim())
            .cloned()
            .unwrap_or_default();
        let rval = rhs.trim().trim_matches('"');
        return if lval == rval {
            MSICONDITION_TRUE
        } else {
            MSICONDITION_FALSE
        };
    }
    if inst.properties.get(trimmed).is_some_and(|v| !v.is_empty()) {
        MSICONDITION_TRUE
    } else {
        MSICONDITION_FALSE
    }
}

pub unsafe extern "win64" fn MsiEvaluateConditionA(
    h_install: MSIHANDLE,
    sz_condition: LPCSTR,
) -> i32 {
    if sz_condition.is_null() {
        return MSICONDITION_NONE;
    }
    let w = to_wide_z(&read_ansi_z(sz_condition, 4096));
    MsiEvaluateConditionW(h_install, w.as_ptr())
}

// ---------------------------------------------------------------------------
// Product, Component, and Feature queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiQueryProductStateW(sz_product: LPCWSTR) -> INSTALLSTATE {
    if sz_product.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let prod = read_wide_z(sz_product, 128);
    if prod.encode_utf16().count() != 38 {
        return INSTALLSTATE_INVALIDARG;
    }
    if !is_valid_guid_braced(&prod) {
        return INSTALLSTATE_UNKNOWN;
    }
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner())
        .products.get(&prod.to_ascii_uppercase()).map(|p| p.state);
    state.unwrap_or_else(|| registration::state::product_state(&prod))
}

pub unsafe extern "win64" fn MsiQueryProductStateA(sz_product: LPCSTR) -> INSTALLSTATE {
    if sz_product.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let w = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiQueryProductStateW(w.as_ptr())
}

pub unsafe extern "win64" fn MsiEnumProductsW(i_product_index: u32, lp_product_buf: LPWSTR) -> u32 {
    if lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<&String> = st.products.keys().collect();
    keys.sort();
    let Some(code) = keys.get(i_product_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let s = st.products[*code].product_code.clone();
    drop(st);
    write_wide_z(lp_product_buf, 39, &s);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumProductsA(i_product_index: u32, lp_product_buf: LPSTR) -> u32 {
    if lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<&String> = st.products.keys().collect();
    keys.sort();
    let Some(code) = keys.get(i_product_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let s = st.products[*code].product_code.clone();
    drop(st);
    write_ansi_z(lp_product_buf, 39, &s);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumProductsExW(
    sz_product_code: LPCWSTR,
    _sz_user_sid: LPCWSTR,
    dw_context: u32,
    dw_index: u32,
    sz_installed_product_code: LPWSTR,
    pdw_installed_context: *mut u32,
    sz_sid: LPWSTR,
    pcch_sid: *mut u32,
) -> u32 {
    if dw_context == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let filter = if sz_product_code.is_null() {
        None
    } else {
        Some(read_wide_z(sz_product_code, 128).to_ascii_uppercase())
    };
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut list: Vec<String> = st
        .products
        .values()
        .filter(|p| filter.as_ref().map_or(true, |f| p.product_code.eq_ignore_ascii_case(f)))
        .map(|p| p.product_code.clone())
        .collect();
    list.sort();
    drop(st);
    let Some(code) = list.get(dw_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    if !sz_installed_product_code.is_null() {
        write_wide_z(sz_installed_product_code, 39, code);
    }
    if !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, 4); // MSIINSTALLCONTEXT_MACHINE
    }
    if !sz_sid.is_null() && !pcch_sid.is_null() {
        let _ = write_msi_string_w("", sz_sid, pcch_sid);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumProductsExA(
    sz_product_code: LPCSTR,
    sz_user_sid: LPCSTR,
    dw_context: u32,
    dw_index: u32,
    sz_installed_product_code: LPSTR,
    pdw_installed_context: *mut u32,
    sz_sid: LPSTR,
    pcch_sid: *mut u32,
) -> u32 {
    let wp = (!sz_product_code.is_null()).then(|| to_wide_z(&read_ansi_z(sz_product_code, 128)));
    let ws = (!sz_user_sid.is_null()).then(|| to_wide_z(&read_ansi_z(sz_user_sid, 256)));
    let mut code_w = [0u16; 40];
    let rc = MsiEnumProductsExW(
        wp.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        ws.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dw_context,
        dw_index,
        code_w.as_mut_ptr(),
        pdw_installed_context,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if rc == ERROR_SUCCESS && !sz_installed_product_code.is_null() {
        let s = read_wide_z(code_w.as_ptr(), 40);
        write_ansi_z(sz_installed_product_code, 39, &s);
    }
    if rc == ERROR_SUCCESS && !sz_sid.is_null() && !pcch_sid.is_null() {
        let _ = write_msi_string_a("", sz_sid, pcch_sid);
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumRelatedProductsW(
    lp_upgrade_code: LPCWSTR,
    dw_reserved: u32,
    i_product_index: u32,
    lp_product_buf: LPWSTR,
) -> u32 {
    if lp_upgrade_code.is_null() || lp_product_buf.is_null() || dw_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let up = read_wide_z(lp_upgrade_code, 128);
    if !is_valid_guid_braced(&up) {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut matches: Vec<String> = st
        .products
        .values()
        .filter(|p| p.upgrade_code.eq_ignore_ascii_case(&up))
        .map(|p| p.product_code.clone())
        .collect();
    matches.sort();
    drop(st);
    let Some(code) = matches.get(i_product_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    write_wide_z(lp_product_buf, 39, code);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumRelatedProductsA(
    lp_upgrade_code: LPCSTR,
    dw_reserved: u32,
    i_product_index: u32,
    lp_product_buf: LPSTR,
) -> u32 {
    if lp_upgrade_code.is_null() || lp_product_buf.is_null() || dw_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let wu = to_wide_z(&read_ansi_z(lp_upgrade_code, 128));
    let mut wbuf = [0u16; 40];
    let rc = MsiEnumRelatedProductsW(wu.as_ptr(), dw_reserved, i_product_index, wbuf.as_mut_ptr());
    if rc == ERROR_SUCCESS {
        let s = read_wide_z(wbuf.as_ptr(), 40);
        write_ansi_z(lp_product_buf, 39, &s);
    }
    rc
}

pub unsafe extern "win64" fn MsiGetProductInfoW(
    sz_product: LPCWSTR,
    sz_attribute: LPCWSTR,
    lp_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_product.is_null() || sz_attribute.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_wide_z(sz_product, 128);
    let attr = read_wide_z(sz_attribute, 256);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.products.get(&prod.to_ascii_uppercase()) else {
            return ERROR_UNKNOWN_PRODUCT;
        };
        let Some(v) = p.properties.get(&attr) else {
            return ERROR_UNKNOWN_PROPERTY;
        };
        v.clone()
    };
    write_msi_string_w(&val, lp_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetProductInfoA(
    sz_product: LPCSTR,
    sz_attribute: LPCSTR,
    lp_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_product.is_null() || sz_attribute.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_ansi_z(sz_product, 128);
    let attr = read_ansi_z(sz_attribute, 256);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.products.get(&prod.to_ascii_uppercase()) else {
            return ERROR_UNKNOWN_PRODUCT;
        };
        let Some(v) = p.properties.get(&attr) else {
            return ERROR_UNKNOWN_PROPERTY;
        };
        v.clone()
    };
    write_msi_string_a(&val, lp_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetProductInfoExW(
    sz_product_code: LPCWSTR,
    _sz_user_sid: LPCWSTR,
    dw_context: u32,
    sz_property: LPCWSTR,
    sz_value: LPWSTR,
    pcch_value: *mut u32,
) -> u32 {
    if dw_context == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    MsiGetProductInfoW(sz_product_code, sz_property, sz_value, pcch_value)
}

pub unsafe extern "win64" fn MsiGetProductInfoExA(
    sz_product_code: LPCSTR,
    _sz_user_sid: LPCSTR,
    dw_context: u32,
    sz_property: LPCSTR,
    sz_value: LPSTR,
    pcch_value: *mut u32,
) -> u32 {
    if dw_context == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    MsiGetProductInfoA(sz_product_code, sz_property, sz_value, pcch_value)
}

pub unsafe extern "win64" fn MsiGetComponentPathW(
    product: LPCWSTR,
    component: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    MsiGetComponentPathExW(product, component, std::ptr::null(), 7, out, size)
}

pub unsafe extern "win64" fn MsiGetComponentPathA(
    product: LPCSTR,
    component: LPCSTR,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    MsiGetComponentPathExA(product, component, std::ptr::null(), 7, out, size)
}

pub unsafe extern "win64" fn MsiGetComponentPathExW(
    product: LPCWSTR,
    component: LPCWSTR,
    user: LPCWSTR,
    context: u32,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    if product.is_null() || component.is_null() || (!out.is_null() && size.is_null()) {
        return INSTALLSTATE_INVALIDARG;
    }
    let product = crate::strings::from_wide_opt(product).unwrap_or_default();
    let component = crate::strings::from_wide_opt(component).unwrap_or_default();
    let user = crate::strings::from_wide_opt(user);
    match registration::state::component_path(&product, &component, user.as_deref(), context) {
        Ok((state, path)) => match write_msi_string_w(&path, out, size) {
            ERROR_SUCCESS => state,
            ERROR_MORE_DATA => INSTALLSTATE_MOREDATA,
            _ => INSTALLSTATE_INVALIDARG,
        },
        Err(state) => state,
    }
}

pub unsafe extern "win64" fn MsiGetComponentPathExA(
    product: LPCSTR,
    component: LPCSTR,
    user: LPCSTR,
    context: u32,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    if product.is_null() || component.is_null() || (!out.is_null() && size.is_null()) {
        return INSTALLSTATE_INVALIDARG;
    }
    let product = crate::strings::from_ansi_opt(product).unwrap_or_default();
    let component = crate::strings::from_ansi_opt(component).unwrap_or_default();
    let user = crate::strings::from_ansi_opt(user);
    match registration::state::component_path(&product, &component, user.as_deref(), context) {
        Ok((state, path)) => match write_msi_string_a(&path, out, size) {
            ERROR_SUCCESS => state,
            ERROR_MORE_DATA => INSTALLSTATE_MOREDATA,
            _ => INSTALLSTATE_INVALIDARG,
        },
        Err(state) => state,
    }
}

pub unsafe extern "win64" fn MsiLocateComponentW(
    component: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    let mut product = [0u16; 39];
    match MsiGetProductCodeW(component, product.as_mut_ptr()) {
        ERROR_SUCCESS => MsiGetComponentPathW(product.as_ptr(), component, out, size),
        ERROR_INVALID_PARAMETER => INSTALLSTATE_INVALIDARG,
        _ => INSTALLSTATE_UNKNOWN,
    }
}

pub unsafe extern "win64" fn MsiLocateComponentA(
    component: LPCSTR,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    let mut product = [0u8; 39];
    match MsiGetProductCodeA(component, product.as_mut_ptr()) {
        ERROR_SUCCESS => MsiGetComponentPathA(product.as_ptr(), component, out, size),
        ERROR_INVALID_PARAMETER => INSTALLSTATE_INVALIDARG,
        _ => INSTALLSTATE_UNKNOWN,
    }
}

pub unsafe extern "win64" fn MsiEnumComponentsW(
    i_component_index: u32,
    lp_component_buf: LPWSTR,
) -> u32 {
    if lp_component_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut comps: Vec<String> = st
        .products
        .values()
        .flat_map(|p| p.components.keys().cloned())
        .collect();
    comps.sort();
    comps.dedup();
    drop(st);
    let Some(c) = comps.get(i_component_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    write_wide_z(lp_component_buf, 39, c);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumComponentsA(
    i_component_index: u32,
    lp_component_buf: LPSTR,
) -> u32 {
    if lp_component_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut w = [0u16; 40];
    let rc = MsiEnumComponentsW(i_component_index, w.as_mut_ptr());
    if rc == ERROR_SUCCESS {
        write_ansi_z(lp_component_buf, 39, &read_wide_z(w.as_ptr(), 40));
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumComponentsExW(
    _sz_user_sid: LPCWSTR,
    _dw_context: u32,
    dw_index: u32,
    sz_installed_component_code: LPWSTR,
    pdw_installed_context: *mut u32,
    _sz_sid: LPWSTR,
    _pcch_sid: *mut u32,
) -> u32 {
    let rc = MsiEnumComponentsW(dw_index, sz_installed_component_code);
    if rc == ERROR_SUCCESS && !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, 4);
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumComponentsExA(
    _sz_user_sid: LPCSTR,
    _dw_context: u32,
    dw_index: u32,
    sz_installed_component_code: LPSTR,
    pdw_installed_context: *mut u32,
    _sz_sid: LPSTR,
    _pcch_sid: *mut u32,
) -> u32 {
    let rc = MsiEnumComponentsA(dw_index, sz_installed_component_code);
    if rc == ERROR_SUCCESS && !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, 4);
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumClientsW(
    sz_component: LPCWSTR,
    i_product_index: u32,
    lp_product_buf: LPWSTR,
) -> u32 {
    if sz_component.is_null() || lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let comp = read_wide_z(sz_component, 128);
    if !is_valid_guid_braced(&comp) {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut clients: Vec<String> = st
        .products
        .values()
        .filter(|p| p.components.keys().any(|k| k.eq_ignore_ascii_case(&comp)))
        .map(|p| p.product_code.clone())
        .collect();
    clients.sort();
    drop(st);
    if clients.is_empty() {
        return ERROR_UNKNOWN_COMPONENT;
    }
    let Some(c) = clients.get(i_product_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    write_wide_z(lp_product_buf, 39, c);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumClientsA(
    sz_component: LPCSTR,
    i_product_index: u32,
    lp_product_buf: LPSTR,
) -> u32 {
    if sz_component.is_null() || lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wc = to_wide_z(&read_ansi_z(sz_component, 128));
    let mut w = [0u16; 40];
    let rc = MsiEnumClientsW(wc.as_ptr(), i_product_index, w.as_mut_ptr());
    if rc == ERROR_SUCCESS {
        write_ansi_z(lp_product_buf, 39, &read_wide_z(w.as_ptr(), 40));
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumClientsExW(
    sz_component: LPCWSTR,
    _sz_user_sid: LPCWSTR,
    _dw_context: u32,
    dw_product_index: u32,
    sz_product_buf: LPWSTR,
    pdw_installed_context: *mut u32,
    _sz_sid: LPWSTR,
    _pcch_sid: *mut u32,
) -> u32 {
    let rc = MsiEnumClientsW(sz_component, dw_product_index, sz_product_buf);
    if rc == ERROR_SUCCESS && !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, 4);
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumClientsExA(
    sz_component: LPCSTR,
    _sz_user_sid: LPCSTR,
    _dw_context: u32,
    dw_product_index: u32,
    sz_product_buf: LPSTR,
    pdw_installed_context: *mut u32,
    _sz_sid: LPSTR,
    _pcch_sid: *mut u32,
) -> u32 {
    let rc = MsiEnumClientsA(sz_component, dw_product_index, sz_product_buf);
    if rc == ERROR_SUCCESS && !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, 4);
    }
    rc
}

pub unsafe extern "win64" fn MsiEnumFeaturesW(
    product: LPCWSTR, index: u32, feature: LPWSTR, parent: LPWSTR,
) -> u32 {
    if product.is_null() || feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match registration::feature(&read_wide_z(product, 39), index) {
        Ok((name, parent_name)) => {
            write_wide_z(feature, 39, &name);
            write_wide_z(parent, 39, &parent_name);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiEnumFeaturesA(
    product: LPCSTR, index: u32, feature: LPSTR, parent: LPSTR,
) -> u32 {
    if product.is_null() || feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match registration::feature(&read_ansi_z(product, 39), index) {
        Ok((name, parent_name)) => {
            if name.len() > 38 || (!parent.is_null() && parent_name.len() > 38) {
                return ERROR_MORE_DATA;
            }
            write_ansi_z(feature, 39, &name);
            write_ansi_z(parent, 39, &parent_name);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiQueryFeatureStateW(
    sz_product: LPCWSTR,
    sz_feature: LPCWSTR,
) -> INSTALLSTATE {
    if sz_product.is_null() || sz_feature.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return INSTALLSTATE_INVALIDARG;
    }
    let feature = crate::strings::from_wide(sz_feature);
    for context in [1, 2, 4] {
        match registration::state::feature_state(&prod, None, context, &feature) {
            Ok(state) => return state,
            Err(1610) => return INSTALLSTATE_BADCONFIG,
            Err(_) => (),
        }
    }
    INSTALLSTATE_UNKNOWN
}

pub unsafe extern "win64" fn MsiQueryFeatureStateA(
    sz_product: LPCSTR,
    sz_feature: LPCSTR,
) -> INSTALLSTATE {
    if sz_product.is_null() || sz_feature.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    let wf = to_wide_z(&read_ansi_z(sz_feature, 256));
    MsiQueryFeatureStateW(wp.as_ptr(), wf.as_ptr())
}

pub unsafe extern "win64" fn MsiQueryFeatureStateExW(
    sz_product_code: LPCWSTR,
    sz_user_sid: LPCWSTR,
    dw_context: u32,
    sz_feature: LPCWSTR,
    pdw_state: *mut INSTALLSTATE,
) -> u32 {
    if sz_product_code.is_null() || sz_feature.is_null() || pdw_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let product = crate::strings::from_wide(sz_product_code);
    let sid = crate::strings::from_wide_opt(sz_user_sid);
    let feature = crate::strings::from_wide(sz_feature);
    match registration::state::feature_state(&product, sid.as_deref(), dw_context, &feature) {
        Ok(state) => {
            pdw_state.write_unaligned(state);
            ERROR_SUCCESS
        }
        Err(e) => {
            if e == 1610 { pdw_state.write_unaligned(INSTALLSTATE_BADCONFIG); }
            e
        }
    }
}

pub unsafe extern "win64" fn MsiQueryFeatureStateExA(
    sz_product_code: LPCSTR,
    sz_user_sid: LPCSTR,
    dw_context: u32,
    sz_feature: LPCSTR,
    pdw_state: *mut INSTALLSTATE,
) -> u32 {
    if sz_product_code.is_null() || sz_feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product_code, 128));
    let ws = (!sz_user_sid.is_null()).then(|| to_wide_z(&read_ansi_z(sz_user_sid, 256)));
    let wf = to_wide_z(&read_ansi_z(sz_feature, 256));
    MsiQueryFeatureStateExW(
        wp.as_ptr(),
        ws.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dw_context,
        wf.as_ptr(),
        pdw_state,
    )
}

// ---------------------------------------------------------------------------
// UI, Logging, File Version, File Hash (MD5), Package Verification & Install
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiSetInternalUI(
    dw_ui_level: INSTALLUILEVEL,
    ph_wnd: *mut HWND,
) -> INSTALLUILEVEL {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let prev = st.ui_level;
    if dw_ui_level != INSTALLUILEVEL_NOCHANGE {
        st.ui_level = dw_ui_level;
    }
    if !ph_wnd.is_null() {
        std::ptr::write_unaligned(ph_wnd, std::ptr::null_mut());
    }
    prev
}

pub unsafe extern "win64" fn MsiSetExternalUIW(
    _pui_handler: usize,
    _dw_message_filter: u32,
    _pv_context: LPVOID,
) -> usize {
    0
}

pub unsafe extern "win64" fn MsiSetExternalUIA(
    _pui_handler: usize,
    _dw_message_filter: u32,
    _pv_context: LPVOID,
) -> usize {
    0
}

pub unsafe extern "win64" fn MsiSetExternalUIRecord(
    _pui_handler: usize,
    _dw_message_filter: u32,
    _pv_context: LPVOID,
    ppui_prev_handler: *mut usize,
) -> u32 {
    if !ppui_prev_handler.is_null() {
        std::ptr::write_unaligned(ppui_prev_handler, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnableLogW(
    dw_log_mode: u32,
    sz_log_file: LPCWSTR,
    _dw_log_attributes: u32,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    st.log_mode = dw_log_mode;
    st.log_file = if sz_log_file.is_null() {
        None
    } else {
        let s = read_wide_z(sz_log_file, 32768);
        if s.is_empty() { None } else { Some(s) }
    };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnableLogA(
    dw_log_mode: u32,
    sz_log_file: LPCSTR,
    dw_log_attributes: u32,
) -> u32 {
    if sz_log_file.is_null() {
        return MsiEnableLogW(dw_log_mode, std::ptr::null(), dw_log_attributes);
    }
    let w = to_wide_z(&read_ansi_z(sz_log_file, 32768));
    MsiEnableLogW(dw_log_mode, w.as_ptr(), dw_log_attributes)
}

pub unsafe extern "win64" fn MsiGetFileHashW(
    sz_file_path: LPCWSTR,
    dw_options: u32,
    p_hash: *mut MSIFILEHASHINFO,
) -> u32 {
    if sz_file_path.is_null() || dw_options != 0 || p_hash.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_file_path, 32768);
    if path_str.is_empty() {
        return ERROR_PATH_NOT_FOUND;
    }
    let mut info = std::ptr::read_unaligned(p_hash);
    if (info.dwFileHashInfoSize as usize) < std::mem::size_of::<MSIFILEHASHINFO>() {
        return ERROR_INVALID_PARAMETER;
    }
    let host_path = resolve_path(&path_str);
    let data = match std::fs::read(&host_path) {
        Ok(d) => d,
        Err(_) => return ERROR_FILE_NOT_FOUND,
    };
    if data.is_empty() {
        // Per Windows Installer / Wine spec: empty file -> all-zero hash.
        info.dwData = [0, 0, 0, 0];
    } else {
        let digest = md5_digest(&data);
        for i in 0..4 {
            info.dwData[i] = u32::from_le_bytes([
                digest[4 * i],
                digest[4 * i + 1],
                digest[4 * i + 2],
                digest[4 * i + 3],
            ]);
        }
    }
    std::ptr::write_unaligned(p_hash, info);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetFileHashA(
    sz_file_path: LPCSTR,
    dw_options: u32,
    p_hash: *mut MSIFILEHASHINFO,
) -> u32 {
    if sz_file_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_file_path, 32768));
    MsiGetFileHashW(w.as_ptr(), dw_options, p_hash)
}

pub unsafe extern "win64" fn MsiGetFileVersionW(
    sz_file_path: LPCWSTR,
    lp_version_buf: LPWSTR,
    pcch_version_buf: *mut u32,
    lp_lang_buf: LPWSTR,
    pcch_lang_buf: *mut u32,
) -> u32 {
    if sz_file_path.is_null()
        || (!lp_version_buf.is_null() && pcch_version_buf.is_null())
        || (!lp_lang_buf.is_null() && pcch_lang_buf.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_file_path, 32768);
    let host_path = resolve_path(&path_str);
    if !host_path.exists() {
        return ERROR_FILE_NOT_FOUND;
    }

    let mut handle: u32 = 0;
    let sz = crate::misc::version::GetFileVersionInfoSizeW(sz_file_path, &mut handle);
    if sz == 0 {
        return ERROR_FILE_INVALID;
    }
    let mut block = vec![0u8; sz as usize];
    if crate::misc::version::GetFileVersionInfoW(sz_file_path, 0, sz, block.as_mut_ptr()) == 0 {
        return ERROR_FILE_INVALID;
    }

    let mut ret = ERROR_SUCCESS;
    if !lp_version_buf.is_null() || !pcch_version_buf.is_null() {
        let root = to_wide_z("\\");
        let mut p_ffi: *mut u8 = std::ptr::null_mut();
        let mut len: u32 = 0;
        if crate::misc::version::VerQueryValueW(
            block.as_ptr(),
            root.as_ptr(),
            &mut p_ffi,
            &mut len,
        ) != 0
            && !p_ffi.is_null()
            && len >= 16
        {
            let ms = std::ptr::read_unaligned(p_ffi.add(8) as *const u32);
            let ls = std::ptr::read_unaligned(p_ffi.add(12) as *const u32);
            let ver = format!(
                "{}.{}.{}.{}",
                (ms >> 16) & 0xFFFF,
                ms & 0xFFFF,
                (ls >> 16) & 0xFFFF,
                ls & 0xFFFF
            );
            let wrc = write_msi_string_w(&ver, lp_version_buf, pcch_version_buf);
            if wrc != ERROR_SUCCESS {
                ret = wrc;
            }
        } else {
            return ERROR_FILE_INVALID;
        }
    }
    if !lp_lang_buf.is_null() || !pcch_lang_buf.is_null() {
        let trans = to_wide_z("\\VarFileInfo\\Translation");
        let mut p_tr: *mut u8 = std::ptr::null_mut();
        let mut len: u32 = 0;
        let lang_str = if crate::misc::version::VerQueryValueW(
            block.as_ptr(),
            trans.as_ptr(),
            &mut p_tr,
            &mut len,
        ) != 0
            && !p_tr.is_null()
            && len >= 2
        {
            let lang_id = std::ptr::read_unaligned(p_tr as *const u16);
            lang_id.to_string()
        } else {
            "1033".to_string()
        };
        let lrc = write_msi_string_w(&lang_str, lp_lang_buf, pcch_lang_buf);
        if ret == ERROR_SUCCESS && lrc != ERROR_SUCCESS {
            ret = lrc;
        }
    }
    ret
}

pub unsafe extern "win64" fn MsiGetFileVersionA(
    sz_file_path: LPCSTR,
    lp_version_buf: LPSTR,
    pcch_version_buf: *mut u32,
    lp_lang_buf: LPSTR,
    pcch_lang_buf: *mut u32,
) -> u32 {
    if sz_file_path.is_null()
        || (!lp_version_buf.is_null() && pcch_version_buf.is_null())
        || (!lp_lang_buf.is_null() && pcch_lang_buf.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_file_path, 32768));
    let mut vlen = 64u32;
    let mut vbuf = vec![0u16; 64];
    let mut llen = 64u32;
    let mut lbuf = vec![0u16; 64];
    let rc = MsiGetFileVersionW(
        wp.as_ptr(),
        vbuf.as_mut_ptr(),
        &mut vlen,
        lbuf.as_mut_ptr(),
        &mut llen,
    );
    if rc != ERROR_SUCCESS {
        return rc;
    }
    let mut out_rc = ERROR_SUCCESS;
    if !lp_version_buf.is_null() || !pcch_version_buf.is_null() {
        let vs = String::from_utf16_lossy(&vbuf[..vlen as usize]);
        let r = write_msi_string_a(&vs, lp_version_buf, pcch_version_buf);
        if r != ERROR_SUCCESS {
            out_rc = r;
        }
    }
    if !lp_lang_buf.is_null() || !pcch_lang_buf.is_null() {
        let ls = String::from_utf16_lossy(&lbuf[..llen as usize]);
        let r = write_msi_string_a(&ls, lp_lang_buf, pcch_lang_buf);
        if out_rc == ERROR_SUCCESS && r != ERROR_SUCCESS {
            out_rc = r;
        }
    }
    out_rc
}

pub unsafe extern "win64" fn MsiVerifyPackageW(sz_package_path: LPCWSTR) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut h: MSIHANDLE = 0;
    let rc = MsiOpenDatabaseW(sz_package_path, MSIDBOPEN_READONLY as LPCWSTR, &mut h);
    if h != 0 {
        let _ = MsiCloseHandle(h);
    }
    rc
}

pub unsafe extern "win64" fn MsiVerifyPackageA(sz_package_path: LPCSTR) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    MsiVerifyPackageW(w.as_ptr())
}

pub unsafe extern "win64" fn MsiInstallProductW(
    sz_package_path: LPCWSTR,
    _sz_command_line: LPCWSTR,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rc = MsiVerifyPackageW(sz_package_path);
    if rc != ERROR_SUCCESS {
        return rc;
    }
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn MsiInstallProductA(
    sz_package_path: LPCSTR,
    sz_command_line: LPCSTR,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    let wc = (!sz_command_line.is_null()).then(|| to_wide_z(&read_ansi_z(sz_command_line, 32768)));
    MsiInstallProductW(wp.as_ptr(), wc.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}

pub unsafe extern "win64" fn MsiConfigureProductExW(
    sz_product: LPCWSTR,
    _i_install_level: i32,
    _e_install_state: INSTALLSTATE,
    _sz_command_line: LPCWSTR,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_UNKNOWN_PRODUCT
}

pub unsafe extern "win64" fn MsiConfigureProductExA(
    sz_product: LPCSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
    sz_command_line: LPCSTR,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    let wc = (!sz_command_line.is_null()).then(|| to_wide_z(&read_ansi_z(sz_command_line, 32768)));
    MsiConfigureProductExW(
        wp.as_ptr(),
        i_install_level,
        e_install_state,
        wc.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn MsiConfigureProductW(
    sz_product: LPCWSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
) -> u32 {
    MsiConfigureProductExW(sz_product, i_install_level, e_install_state, std::ptr::null())
}

pub unsafe extern "win64" fn MsiConfigureProductA(
    sz_product: LPCSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
) -> u32 {
    MsiConfigureProductExA(sz_product, i_install_level, e_install_state, std::ptr::null())
}

pub unsafe extern "win64" fn MsiReinstallProductW(
    sz_product: LPCWSTR,
    _dw_reinstall_mode: u32,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_UNKNOWN_PRODUCT
}

pub unsafe extern "win64" fn MsiReinstallProductA(
    sz_product: LPCSTR,
    dw_reinstall_mode: u32,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiReinstallProductW(wp.as_ptr(), dw_reinstall_mode)
}

// ---------------------------------------------------------------------------
// COM Automation server (`CLSID_MsiInstaller`) & DLL entry exports
// ---------------------------------------------------------------------------

static MSI_DLL_LOCKS: AtomicU32 = AtomicU32::new(0);

struct MsiInstallerObj;

impl Drop for MsiInstallerObj {
    fn drop(&mut self) {
        MSI_DLL_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn installer_qi(
    this: *mut ComObj<MsiInstallerObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch])
}

unsafe extern "win64" fn installer_get_type_info_count(
    _this: *mut ComObj<MsiInstallerObj>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn installer_get_type_info(
    _this: *mut ComObj<MsiInstallerObj>,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn installer_get_ids_of_names(
    _this: *mut ComObj<MsiInstallerObj>,
    _riid: *const Guid,
    _names: *mut LPWSTR,
    c_names: u32,
    _lcid: u32,
    rg_dispid: *mut i32,
) -> HRESULT {
    if !rg_dispid.is_null() {
        for i in 0..c_names as usize {
            std::ptr::write_unaligned(rg_dispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn installer_invoke(
    _this: *mut ComObj<MsiInstallerObj>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

fn installer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            installer_qi as *const () as usize,
            com_add_ref::<MsiInstallerObj> as *const () as usize,
            com_release::<MsiInstallerObj> as *const () as usize,
            installer_get_type_info_count as *const () as usize,
            installer_get_type_info as *const () as usize,
            installer_get_ids_of_names as *const () as usize,
            installer_invoke as *const () as usize,
        ]
    })
}

struct MsiClassFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<MsiClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<MsiClassFactory>,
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
    MSI_DLL_LOCKS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(installer_vtbl(), MsiInstallerObj);
    let hr = installer_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<MsiClassFactory>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        MSI_DLL_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = MSI_DLL_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<MsiClassFactory> as *const () as usize,
            com_release::<MsiClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut DLLVERSIONINFO) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let mut info = std::ptr::read_unaligned(pdvi);
    if (info.cbSize as usize) < std::mem::size_of::<DLLVERSIONINFO>() {
        return E_INVALIDARG;
    }
    info.dwMajorVersion = 5;
    info.dwMinorVersion = 0;
    info.dwBuildNumber = 19041;
    info.dwPlatformID = 2; // DLLVER_PLATFORM_WINDOWS
    std::ptr::write_unaligned(pdvi, info);
    S_OK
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
        return E_POINTER;
    };
    if clsid == CLSID_MsiInstaller {
        let cf = ComObj::new(cf_vtbl(), MsiClassFactory);
        let hr = cf_qi(cf, riid, ppv);
        ComObj::release(cf);
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MSI_DLL_LOCKS.load(Ordering::Acquire) == 0 {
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
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn msi_record_database_sql_views_and_properties() {
        unsafe {
            // Record lifecycle & formatting
            let rec = MsiCreateRecord(3);
            assert_ne!(rec, 0);
            assert_eq!(MsiRecordGetFieldCount(rec), 3);
            assert_eq!(MsiRecordIsNull(rec, 1), TRUE);
            assert_eq!(MsiRecordSetInteger(rec, 1, 77), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(rec, 1), 77);
            assert_eq!(MsiRecordIsNull(rec, 1), FALSE);
            assert_eq!(MsiRecordSetStringA(rec, 2, b"alpha\0".as_ptr()), ERROR_SUCCESS);
            assert_eq!(MsiRecordDataSize(rec, 2), 5);
            let mut buf = [0u8; 32];
            let mut len = buf.len() as u32;
            assert_eq!(MsiRecordGetStringA(rec, 2, buf.as_mut_ptr(), &mut len), ERROR_SUCCESS);
            assert_eq!(&buf[..len as usize], b"alpha");
            assert_eq!(MsiRecordSetStringA(rec, 0, b"id=[1] name=[2]\0".as_ptr()), ERROR_SUCCESS);
            let mut fbuf = [0u8; 64];
            let mut flen = fbuf.len() as u32;
            assert_eq!(MsiFormatRecordA(0, rec, fbuf.as_mut_ptr(), &mut flen), ERROR_SUCCESS);
            assert_eq!(&fbuf[..flen as usize], b"id=77 name=alpha");
            assert_eq!(MsiCloseHandle(rec), ERROR_SUCCESS);

            // Create database on temp path, run CREATE TABLE / INSERT / SELECT / UPDATE / DELETE, commit & reopen
            let tmp_dir = std::env::temp_dir().join("pf_msi_test_db");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let db_file = tmp_dir.join("sample.msi");
            let _ = std::fs::remove_file(&db_file);
            let db_path_w = to_wide_z(db_file.to_str().unwrap());

            let mut hdb: MSIHANDLE = 0;
            assert_eq!(
                MsiOpenDatabaseW(db_path_w.as_ptr(), MSIDBOPEN_CREATE as LPCWSTR, &mut hdb),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetDatabaseState(hdb), MSIDBSTATE_WRITE);

            // CREATE TABLE
            let mut hv: MSIHANDLE = 0;
            let q_create = to_wide_z(
                "CREATE TABLE `Items` (`Id` INTEGER NOT NULL, `Name` CHAR(64) PRIMARY KEY `Id`)",
            );
            assert_eq!(MsiDatabaseOpenViewW(hdb, q_create.as_ptr(), &mut hv), ERROR_SUCCESS);
            assert_eq!(MsiViewExecute(hv, 0), ERROR_SUCCESS);
            assert_eq!(MsiViewClose(hv), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);
            assert_eq!(
                MsiDatabaseIsTablePersistentW(hdb, to_wide_z("Items").as_ptr()),
                MSICONDITION_TRUE
            );

            // INSERT with ? parameters
            let q_ins = to_wide_z("INSERT INTO `Items` (`Id`, `Name`) VALUES (?, ?)");
            assert_eq!(MsiDatabaseOpenViewW(hdb, q_ins.as_ptr(), &mut hv), ERROR_SUCCESS);
            let p1 = MsiCreateRecord(2);
            MsiRecordSetInteger(p1, 1, 10);
            MsiRecordSetStringA(p1, 2, b"Widget\0".as_ptr());
            assert_eq!(MsiViewExecute(hv, p1), ERROR_SUCCESS);
            MsiRecordSetInteger(p1, 1, 20);
            MsiRecordSetStringA(p1, 2, b"Gadget\0".as_ptr());
            assert_eq!(MsiViewExecute(hv, p1), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(p1), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);

            // Commit and reopen readonly
            assert_eq!(MsiDatabaseCommit(hdb), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hdb), ERROR_SUCCESS);
            assert_eq!(MsiVerifyPackageW(db_path_w.as_ptr()), ERROR_SUCCESS);

            let mut hdb2: MSIHANDLE = 0;
            assert_eq!(
                MsiOpenDatabaseW(db_path_w.as_ptr(), MSIDBOPEN_READONLY as LPCWSTR, &mut hdb2),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetDatabaseState(hdb2), MSIDBSTATE_READ);

            let q_sel = to_wide_z("SELECT `Id`, `Name` FROM `Items` WHERE `Id` = 20");
            assert_eq!(MsiDatabaseOpenViewW(hdb2, q_sel.as_ptr(), &mut hv), ERROR_SUCCESS);
            assert_eq!(MsiViewExecute(hv, 0), ERROR_SUCCESS);
            let mut row_rec: MSIHANDLE = 0;
            assert_eq!(MsiViewFetch(hv, &mut row_rec), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(row_rec, 1), 20);
            let mut nb = [0u8; 32];
            let mut nl = 32u32;
            assert_eq!(MsiRecordGetStringA(row_rec, 2, nb.as_mut_ptr(), &mut nl), ERROR_SUCCESS);
            assert_eq!(&nb[..nl as usize], b"Gadget");
            assert_eq!(MsiCloseHandle(row_rec), ERROR_SUCCESS);
            assert_eq!(MsiViewFetch(hv, &mut row_rec), ERROR_NO_MORE_ITEMS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);

            // OpenPackage via `#<handle>` and test MsiSetProperty / MsiGetProperty
            let pkg_spec = to_wide_z(&format!("#{hdb2}"));
            let mut hpkg: MSIHANDLE = 0;
            assert_eq!(MsiOpenPackageW(pkg_spec.as_ptr(), &mut hpkg), ERROR_SUCCESS);
            assert_eq!(
                MsiSetPropertyA(hpkg, b"APPDIR\0".as_ptr(), b"C:\\Game\0".as_ptr()),
                ERROR_SUCCESS
            );
            let mut pbuf = [0u8; 32];
            let mut plen = 32u32;
            assert_eq!(
                MsiGetPropertyA(hpkg, b"APPDIR\0".as_ptr(), pbuf.as_mut_ptr(), &mut plen),
                ERROR_SUCCESS
            );
            assert_eq!(&pbuf[..plen as usize], b"C:\\Game");
            assert_eq!(MsiCloseHandle(hpkg), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hdb2), ERROR_SUCCESS);
            let _ = std::fs::remove_file(&db_file);
        }
    }

    #[test]
    fn msi_file_hash_ui_log_products_and_com_factory() {
        unsafe {
            // File hash (RFC 1321 MD5 of "abc" = 90015098 3cd24fb0 d6963f7d 28e17f72)
            let tmp_dir = std::env::temp_dir().join("pf_msi_hash_test");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let f_abc = tmp_dir.join("abc.bin");
            let f_empty = tmp_dir.join("empty.bin");
            std::fs::write(&f_abc, b"abc").unwrap();
            std::fs::write(&f_empty, b"").unwrap();

            let mut hi = MSIFILEHASHINFO {
                dwFileHashInfoSize: std::mem::size_of::<MSIFILEHASHINFO>() as u32,
                dwData: [0; 4],
            };
            let w_abc = to_wide_z(f_abc.to_str().unwrap());
            assert_eq!(MsiGetFileHashW(w_abc.as_ptr(), 0, &mut hi), ERROR_SUCCESS);
            assert_eq!(
                hi.dwData,
                [
                    u32::from_le_bytes([0x90, 0x01, 0x50, 0x98]),
                    u32::from_le_bytes([0x3c, 0xd2, 0x4f, 0xb0]),
                    u32::from_le_bytes([0xd6, 0x96, 0x3f, 0x7d]),
                    u32::from_le_bytes([0x28, 0xe1, 0x7f, 0x72]),
                ]
            );

            // Empty file -> all-zero hash per Windows Installer spec
            let w_empty = to_wide_z(f_empty.to_str().unwrap());
            assert_eq!(MsiGetFileHashW(w_empty.as_ptr(), 0, &mut hi), ERROR_SUCCESS);
            assert_eq!(hi.dwData, [0, 0, 0, 0]);
            let _ = std::fs::remove_file(&f_abc);
            let _ = std::fs::remove_file(&f_empty);

            // UI level & logging
            let prev = MsiSetInternalUI(INSTALLUILEVEL_NONE, std::ptr::null_mut());
            assert_eq!(MsiSetInternalUI(prev, std::ptr::null_mut()), INSTALLUILEVEL_NONE);
            assert_eq!(MsiEnableLogA(0xFF, b"C:\\Temp\\msi.log\0".as_ptr(), 0), ERROR_SUCCESS);

            // Product state checks
            assert_eq!(
                MsiQueryProductStateA(b"{12345678-1234-1234-1234-1234567890AB}\0".as_ptr()),
                INSTALLSTATE_UNKNOWN
            );
            assert_eq!(MsiQueryProductStateA(b"not-a-guid\0".as_ptr()), INSTALLSTATE_INVALIDARG);

            // DllGetVersion & COM factory
            let mut dvi = DLLVERSIONINFO {
                cbSize: std::mem::size_of::<DLLVERSIONINFO>() as u32,
                ..Default::default()
            };
            assert_eq!(DllGetVersion(&mut dvi), S_OK);
            assert_eq!(dvi.dwMajorVersion, 5);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut cf), S_OK);
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDispatch as *const Guid) as u64,
                    (&mut disp as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!disp.is_null());
            // IMsiServer is a distinct non-IDispatch interface; must return E_NOINTERFACE
            // rather than exposing the 7-slot IDispatch vtable.
            let mut srv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                installer_qi(disp as *mut ComObj<MsiInstallerObj>, &IID_IMsiServer, &mut srv),
                E_NOINTERFACE
            );
            assert!(srv.is_null());
            com_call_release(disp);
            com_call_release(cf);
        }
    }

    #[test]
    fn parse_msi_sql_rejects_malformed_clause_order_without_panicking() {
        assert!(matches!(
            parse_msi_sql("INSERT INTO VALUES (1, 2)"),
            Err(ERROR_BAD_QUERY_SYNTAX)
        ));
        assert!(matches!(
            parse_msi_sql("SELECT * FROM T ORDER BY a WHERE b = 1"),
            Err(ERROR_BAD_QUERY_SYNTAX)
        ));
        assert!(matches!(
            parse_msi_sql("UPDATE SET a = 1 WHERE b = 2"),
            Err(ERROR_BAD_QUERY_SYNTAX)
        ));
    }

    #[test]
    fn exports_present_in_msi_table() {
        for sym in [
            "MsiOpenDatabaseA",
            "MsiOpenDatabaseW",
            "MsiCloseHandle",
            "MsiCloseAllHandles",
            "MsiDatabaseOpenViewA",
            "MsiDatabaseOpenViewW",
            "MsiViewExecute",
            "MsiViewFetch",
            "MsiViewClose",
            "MsiCreateRecord",
            "MsiRecordGetInteger",
            "MsiRecordGetStringA",
            "MsiRecordGetStringW",
            "MsiRecordDataSize",
            "MsiRecordSetInteger",
            "MsiRecordSetStringA",
            "MsiRecordSetStringW",
            "MsiRecordGetFieldCount",
            "MsiGetPropertyA",
            "MsiGetPropertyW",
            "MsiSetPropertyA",
            "MsiSetPropertyW",
            "MsiQueryProductStateA",
            "MsiQueryProductStateW",
            "MsiEnumProductsA",
            "MsiEnumProductsW",
            "MsiGetProductInfoA",
            "MsiGetProductInfoW",
            "MsiGetComponentPathA",
            "MsiGetComponentPathW",
            "MsiSetInternalUI",
            "MsiEnableLogA",
            "MsiEnableLogW",
            "MsiGetFileVersionA",
            "MsiGetFileVersionW",
            "MsiGetFileHashA",
            "MsiGetFileHashW",
            "MsiVerifyPackageA",
            "MsiVerifyPackageW",
        ] {
            assert!(
                crate::lookup("msi.dll", sym).is_some(),
                "missing msi.dll!{sym}"
            );
        }
    }
}
