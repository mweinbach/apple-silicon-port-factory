// Ported from Wine 11.23 dlls/rometadata/ (LGPL-2.1-or-later)
//! `rometadata.dll`: Windows Runtime / ECMA-335 CLI Metadata Dispenser & Reader.
//!
//! Exports `MetaDataGetDispenser` returning `IMetaDataDispenserEx`, which opens `.winmd` /
//! `.NET` PE images (or raw `BSJB` metadata blobs) into a multi-interface COM scope exposing
//! `IMetaDataImport`, `IMetaDataImport2`, `IMetaDataTables`, and `IMetaDataAssemblyImport`.

mod assembly;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock, RwLock, RwLockReadGuard};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid,
    write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::misc::clr::metadata::{read_compressed_uint, AssemblyImage};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::strings::{read_wide_z_opt, write_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Error codes (cor.h / rometadata.h / rometadataapi.idl)
// ---------------------------------------------------------------------------

pub const CLSID_CorMetaDataDispenser: Guid = guid("e5cb7a31-7512-11d2-89ce-0080c792e5d8");
pub const CLSID_CorMetaDataDispenserRuntime: Guid = guid("1ec2de53-75cc-11d2-9775-00a0c9b4d50c");

pub const IID_IMetaDataDispenser: Guid = guid("809c652e-7396-11d2-9771-00a0c9b4d50c");
pub const IID_IMetaDataDispenserEx: Guid = guid("31bcfce2-dafb-11d2-9f81-00c04f79a0a3");
pub const IID_IMetaDataTables: Guid = guid("d8f579ab-402d-4b8e-82d9-5d63b1065c68");
pub const IID_IMetaDataImport: Guid = guid("7dac8207-d3ae-4c75-9b67-92801a497d44");
pub const IID_IMetaDataImport2: Guid = guid("fce5efa0-8bba-4f8e-a036-8f2022b08466");
pub const IID_IMetaDataAssemblyImport: Guid = guid("ee62470b-e94b-424e-9b7c-2f00c9249f93");

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLDB_E_FILE_BADREAD: HRESULT = 0x8013_1107u32 as i32;
const CLDB_E_FILE_CORRUPT: HRESULT = 0x8013_110Eu32 as i32;
const CLDB_E_RECORD_NOTFOUND: HRESULT = 0x8013_1130u32 as i32;

const TABLE_NAMES: [&str; 45] = [
    "Module",
    "TypeRef",
    "TypeDef",
    "FieldPtr",
    "Field",
    "MethodPtr",
    "MethodDef",
    "ParamPtr",
    "Param",
    "InterfaceImpl",
    "MemberRef",
    "Constant",
    "CustomAttribute",
    "FieldMarshal",
    "DeclSecurity",
    "ClassLayout",
    "FieldLayout",
    "StandAloneSig",
    "EventMap",
    "EventPtr",
    "Event",
    "PropertyMap",
    "PropertyPtr",
    "Property",
    "MethodSemantics",
    "MethodImpl",
    "ModuleRef",
    "TypeSpec",
    "ImplMap",
    "FieldRVA",
    "ENCLog",
    "ENCMap",
    "Assembly",
    "AssemblyProcessor",
    "AssemblyOS",
    "AssemblyRef",
    "AssemblyRefProcessor",
    "AssemblyRefOS",
    "File",
    "ExportedType",
    "ManifestResource",
    "NestedClass",
    "GenericParam",
    "MethodSpec",
    "GenericParamConstraint",
];

// ---------------------------------------------------------------------------
// Parsed metadata scope data (backed by clr::metadata::AssemblyImage + raw heaps)
// ---------------------------------------------------------------------------

struct ParsedScope {
    scope_name: String,
    image: AssemblyImage,
    root: std::sync::Arc<[u8]>,
}

impl std::ops::Deref for ParsedScope {
    type Target = AssemblyImage;
    fn deref(&self) -> &AssemblyImage {
        &self.image
    }
}

// Use the same stream boundaries, index widths and decoded tokens for
// MetaDataGetDispenser, GetAssemblyMDImport and the embedded runtime.
fn parse_scope_bytes(bytes: &[u8], scope_name: String) -> Result<ParsedScope, HRESULT> {
    let mut image = if bytes.starts_with(b"BSJB") {
        AssemblyImage::parse_metadata_root(bytes)
    } else {
        AssemblyImage::parse(bytes)
    }.map_err(|_| CLDB_E_FILE_CORRUPT)?;
    if image.table_counts.iter().all(|&n| n == 0) || image.assemblies.len() > 1 {
        return Err(CLDB_E_FILE_CORRUPT);
    }
    // Preserve only the validated metadata directory. Internal imports need
    // exact table bytes, including rows not exposed by the public interfaces.
    let root = if bytes.starts_with(b"BSJB") {
        bytes
    } else {
        image.bytes_at_rva(image.cor20.metadata_rva, image.cor20.metadata_size as usize)
            .ok_or(CLDB_E_FILE_CORRUPT)?
    }.into();
    image.raw = Vec::new();
    Ok(ParsedScope { scope_name, image, root })
}

impl ParsedScope {
    fn string_cstr_ptr(&self, idx: u32) -> Option<*const u8> {
        let i = idx as usize;
        if i < self.strings_heap.len() {
            Some(unsafe { self.strings_heap.as_ptr().add(i) })
        } else {
            None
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

    fn blob_slice(&self, idx: u32) -> Option<(*const u8, u32)> {
        let mut pos = idx as usize;
        let len = read_compressed_uint(&self.blob_heap, &mut pos)? as usize;
        if pos.checked_add(len)? <= self.blob_heap.len() {
            Some((unsafe { self.blob_heap.as_ptr().add(pos) }, len as u32))
        } else {
            None
        }
    }

    fn us_slice(&self, idx: u32) -> Option<(*const u8, u32)> {
        let mut pos = idx as usize;
        let len = read_compressed_uint(&self.us_heap, &mut pos)? as usize;
        if pos.checked_add(len)? <= self.us_heap.len() {
            Some((unsafe { self.us_heap.as_ptr().add(pos) }, len as u32))
        } else {
            None
        }
    }

    fn guid_ptr(&self, idx_1based: u32) -> Option<*const Guid> {
        if idx_1based == 0 {
            return None;
        }
        let off = (idx_1based as usize - 1).checked_mul(16)?;
        if off.checked_add(16)? <= self.guid_heap.len() {
            Some(unsafe { self.guid_heap.as_ptr().add(off) as *const Guid })
        } else {
            None
        }
    }

    fn typedef_full_name(&self, td_idx_0based: usize) -> Option<(String, u32, u32)> {
        let img = &self.image;
        let row = img.type_defs.get(td_idx_0based)?;
        let ns = img.get_string(row.namespace);
        let name = img.get_string(row.name);
        let full = if ns.is_empty() {
            name.to_string()
        } else {
            format!("{ns}.{name}")
        };
        Some((full, row.flags, row.extends))
    }
}

// ---------------------------------------------------------------------------
// Multi-interface Scope COM Object (IMetaDataImport2 + IMetaDataTables + IMetaDataAssemblyImport)
// ---------------------------------------------------------------------------

struct EnumCursor {
    tokens: Vec<u32>,
    pos: usize,
}

#[repr(C)]
struct RoMetaDataScopeObj {
    import_vtbl: *const usize,
    tables_vtbl: *const usize,
    asm_vtbl: *const usize,
    refs: AtomicU32,
    scope: RwLock<ParsedScope>,
    // IMetaDataTables pointers returned before a ReOpen remain valid
    // until final Release. Keep only those heap allocations.
    retired: Mutex<Vec<Vec<u8>>>,
    enums: Mutex<HashMap<usize, EnumCursor>>,
    next_enum_id: AtomicU32,
}

impl RoMetaDataScopeObj {
    fn data(&self) -> RwLockReadGuard<'_, ParsedScope> {
        self.scope.read().unwrap_or_else(|e| e.into_inner())
    }
}

static LIVE_SCOPES: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Pin the current root across ReOpenMetaDataWithMemory. The caller holds
/// a reference to IMetaDataImport. Never dispatch through a foreign vtable.
pub(super) fn import_root(import: *mut c_void) -> Option<std::sync::Arc<[u8]>> {
    let base = (import as usize).checked_sub(offset_of!(RoMetaDataScopeObj, import_vtbl))?;
    let live = LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&base) {
        return None;
    }
    let obj = unsafe { &*(base as *const RoMetaDataScopeObj) };
    Some(obj.data().root.clone())
}


#[inline]
unsafe fn scope_from_import(p: *mut c_void) -> Option<*mut RoMetaDataScopeObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(RoMetaDataScopeObj, import_vtbl)) as *mut RoMetaDataScopeObj)
    }
}

#[inline]
unsafe fn scope_from_tables(p: *mut c_void) -> Option<*mut RoMetaDataScopeObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(RoMetaDataScopeObj, tables_vtbl)) as *mut RoMetaDataScopeObj)
    }
}

#[inline]
unsafe fn scope_from_asm(p: *mut c_void) -> Option<*mut RoMetaDataScopeObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(RoMetaDataScopeObj, asm_vtbl)) as *mut RoMetaDataScopeObj)
    }
}

unsafe fn scope_qi_impl(
    obj: *mut RoMetaDataScopeObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let iface = if iid == IID_IUnknown || iid == IID_IMetaDataImport || iid == IID_IMetaDataImport2
    {
        &raw mut (*obj).import_vtbl as *mut c_void
    } else if iid == IID_IMetaDataTables {
        &raw mut (*obj).tables_vtbl as *mut c_void
    } else if iid == IID_IMetaDataAssemblyImport {
        &raw mut (*obj).asm_vtbl as *mut c_void
    } else {
        crate::com::warn_qi_failed_once("rometadata::Scope", &iid);
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, iface);
    S_OK
}

unsafe fn scope_addref_impl(obj: *mut RoMetaDataScopeObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn scope_release_impl(obj: *mut RoMetaDataScopeObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner()).remove(&(obj as usize));
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe fn write_wide_metadata_str(
    s: &str,
    buf: LPWSTR,
    cch_buf: u32,
    pch_out: *mut u32,
) -> HRESULT {
    let needed = (s.encode_utf16().count() + 1) as u32;
    if !pch_out.is_null() {
        std::ptr::write_unaligned(pch_out, needed);
    }
    if !buf.is_null() && cch_buf > 0 {
        write_wide_z(buf, cch_buf as usize, s);
    }
    S_OK
}

unsafe fn enum_step(
    obj: *mut RoMetaDataScopeObj,
    ph_enum: *mut *mut c_void,
    init_tokens: impl FnOnce() -> Vec<u32>,
    out_buf: *mut u32,
    c_max: u32,
    pc_out: *mut u32,
) -> HRESULT {
    if ph_enum.is_null() {
        return E_INVALIDARG;
    }
    let mut cur_id = std::ptr::read_unaligned(ph_enum) as usize;
    let mut map = (*obj).enums.lock().unwrap_or_else(|e| e.into_inner());
    if cur_id == 0 {
        cur_id = (*obj).next_enum_id.fetch_add(1, Ordering::Relaxed) as usize;
        map.insert(
            cur_id,
            EnumCursor {
                tokens: init_tokens(),
                pos: 0,
            },
        );
        std::ptr::write_unaligned(ph_enum, cur_id as *mut c_void);
    }
    let Some(cursor) = map.get_mut(&cur_id) else {
        return E_INVALIDARG;
    };
    let rem = cursor.tokens.len().saturating_sub(cursor.pos);
    let take = rem.min(c_max as usize);
    if !out_buf.is_null() {
        for i in 0..take {
            std::ptr::write_unaligned(out_buf.add(i), cursor.tokens[cursor.pos + i]);
        }
    }
    cursor.pos += take;
    if !pc_out.is_null() {
        std::ptr::write_unaligned(pc_out, take as u32);
    }
    if take > 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn md_not_impl(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// --- IMetaDataImport / IMetaDataImport2 (73 slots) ---

unsafe extern "win64" fn imp_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    scope_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn imp_addref(p: *mut c_void) -> u32 {
    scope_from_import(p).map_or(0, |o| scope_addref_impl(o))
}

unsafe extern "win64" fn imp_release(p: *mut c_void) -> u32 {
    scope_from_import(p).map_or(0, |o| scope_release_impl(o))
}

unsafe extern "win64" fn imp_close_enum(p: *mut c_void, h_enum: *mut c_void) {
    if let Some(obj) = scope_from_import(p) {
        if !h_enum.is_null() {
            (*obj)
                .enums
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(h_enum as usize));
        }
    }
}

unsafe extern "win64" fn imp_count_enum(
    p: *mut c_void,
    h_enum: *mut c_void,
    pul_count: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    if pul_count.is_null() {
        return E_POINTER;
    }
    let map = (*obj).enums.lock().unwrap_or_else(|e| e.into_inner());
    let cnt = map.get(&(h_enum as usize)).map_or(0, |c| c.tokens.len() as u32);
    std::ptr::write_unaligned(pul_count, cnt);
    S_OK
}

unsafe extern "win64" fn imp_reset_enum(
    p: *mut c_void,
    h_enum: *mut c_void,
    ul_pos: u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let mut map = (*obj).enums.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = map.get_mut(&(h_enum as usize)) {
        c.pos = (ul_pos as usize).min(c.tokens.len());
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn imp_enum_typedefs(
    p: *mut c_void,
    ph_enum: *mut *mut c_void,
    r_type_defs: *mut u32,
    c_max: u32,
    pc_type_defs: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let count = scope.table_counts[0x02];
    enum_step(
        obj,
        ph_enum,
        || (1..=count).map(|rid| 0x0200_0000 | rid).collect(),
        r_type_defs,
        c_max,
        pc_type_defs,
    )
}

unsafe extern "win64" fn imp_enum_typerefs(
    p: *mut c_void,
    ph_enum: *mut *mut c_void,
    r_type_refs: *mut u32,
    c_max: u32,
    pc_type_refs: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let count = scope.table_counts[0x01];
    enum_step(
        obj,
        ph_enum,
        || (1..=count).map(|rid| 0x0100_0000 | rid).collect(),
        r_type_refs,
        c_max,
        pc_type_refs,
    )
}

unsafe extern "win64" fn imp_find_typedef_by_name(
    p: *mut c_void,
    sz_type_def: LPCWSTR,
    _tk_enclosing: u32,
    ptd: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if ptd.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptd, 0);
    let Some(want) = read_wide_z_opt(sz_type_def, 2048) else {
        return E_INVALIDARG;
    };
    for i in 0..scope.type_defs.len() {
        if let Some((full, _, _)) = scope.typedef_full_name(i) {
            if full == want {
                std::ptr::write_unaligned(ptd, 0x0200_0000 | (i as u32 + 1));
                return S_OK;
            }
        }
    }
    CLDB_E_RECORD_NOTFOUND
}

unsafe extern "win64" fn imp_get_scope_props(
    p: *mut c_void,
    sz_name: LPWSTR,
    cch_name: u32,
    pch_name: *mut u32,
    pmvid: *mut Guid,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let mod_name = scope.modules.first().map(|m| scope.get_string(m.name))
        .filter(|s| !s.is_empty())
        .unwrap_or(&scope.scope_name);
    write_wide_metadata_str(mod_name, sz_name, cch_name, pch_name);
    if !pmvid.is_null() {
        let g = scope.modules.first()
            .and_then(|m| scope.guid_ptr(m.mvid))
            .map(|gp| std::ptr::read_unaligned(gp))
            .unwrap_or(Guid::ZERO);
        write_guid(pmvid, g);
    }
    S_OK
}

unsafe extern "win64" fn imp_get_module_from_scope(p: *mut c_void, pmd: *mut u32) -> HRESULT {
    if scope_from_import(p).is_none() {
        return E_INVALIDARG;
    }
    if pmd.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pmd, 0x0000_0001);
    S_OK
}

unsafe extern "win64" fn imp_get_typedef_props(
    p: *mut c_void,
    td: u32,
    sz_type_def: LPWSTR,
    cch_type_def: u32,
    pch_type_def: *mut u32,
    pdw_flags: *mut u32,
    ptk_extends: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if (td >> 24) != 0x02 || (td & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let idx = (td & 0x00FF_FFFF) as usize - 1;
    let Some((full, flags, extends)) = scope.typedef_full_name(idx) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    write_wide_metadata_str(&full, sz_type_def, cch_type_def, pch_type_def);
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, flags);
    }
    if !ptk_extends.is_null() {
        std::ptr::write_unaligned(ptk_extends, extends);
    }
    S_OK
}

unsafe extern "win64" fn imp_get_typeref_props(
    p: *mut c_void,
    tr: u32,
    ptk_res_scope: *mut u32,
    sz_name: LPWSTR,
    cch_name: u32,
    pch_name: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if (tr >> 24) != 0x01 || (tr & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let idx = (tr & 0x00FF_FFFF) as usize - 1;
    let img = &scope.image;
    let Some(row) = img.type_refs.get(idx) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let ns = img.get_string(row.namespace);
    let name = img.get_string(row.name);
    let full = if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}.{name}")
    };
    if !ptk_res_scope.is_null() {
        let rs = row.resolution_scope;
        std::ptr::write_unaligned(ptk_res_scope, rs);
    }
    write_wide_metadata_str(&full, sz_name, cch_name, pch_name);
    S_OK
}

unsafe extern "win64" fn imp_enum_methods(
    p: *mut c_void,
    ph_enum: *mut *mut c_void,
    td: u32,
    r_methods: *mut u32,
    c_max: u32,
    pc_tokens: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    enum_step(
        obj,
        ph_enum,
        || {
            let img = &scope.image;
            let rid = td & 0x00FF_FFFF;
            img.type_method_range(rid)
                .map(|mrid| 0x0600_0000 | mrid)
                .collect()
        },
        r_methods,
        c_max,
        pc_tokens,
    )
}

unsafe extern "win64" fn imp_enum_fields(
    p: *mut c_void,
    ph_enum: *mut *mut c_void,
    td: u32,
    r_fields: *mut u32,
    c_max: u32,
    pc_tokens: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    enum_step(
        obj,
        ph_enum,
        || {
            let img = &scope.image;
            let rid = td & 0x00FF_FFFF;
            img.type_field_range(rid)
                .map(|frid| 0x0400_0000 | frid)
                .collect()
        },
        r_fields,
        c_max,
        pc_tokens,
    )
}

unsafe extern "win64" fn imp_get_method_props(
    p: *mut c_void,
    mb: u32,
    p_class: *mut u32,
    sz_method: LPWSTR,
    cch_method: u32,
    pch_method: *mut u32,
    pdw_attr: *mut u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
    pul_rva: *mut u32,
    pdw_impl_flags: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if (mb >> 24) != 0x06 || (mb & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let rid = mb & 0x00FF_FFFF;
    let img = &scope.image;
    let Some(row) = img.method_defs.get(rid as usize - 1) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if !p_class.is_null() {
        let mut owner = 0u32;
        for td_rid in 1..=(img.type_defs.len() as u32) {
            if img.type_method_range(td_rid).contains(&rid) {
                owner = 0x0200_0000 | td_rid;
                break;
            }
        }
        std::ptr::write_unaligned(p_class, owner);
    }
    write_wide_metadata_str(img.get_string(row.name), sz_method, cch_method, pch_method);
    if !pdw_attr.is_null() {
        std::ptr::write_unaligned(pdw_attr, row.flags as u32);
    }
    if let Some((ptr, len)) = scope.blob_slice(row.signature) {
        if !ppv_sig.is_null() {
            std::ptr::write_unaligned(ppv_sig, ptr);
        }
        if !pcb_sig.is_null() {
            std::ptr::write_unaligned(pcb_sig, len);
        }
    }
    if !pul_rva.is_null() {
        std::ptr::write_unaligned(pul_rva, row.rva);
    }
    if !pdw_impl_flags.is_null() {
        std::ptr::write_unaligned(pdw_impl_flags, row.impl_flags as u32);
    }
    S_OK
}

unsafe extern "win64" fn imp_get_field_props(
    p: *mut c_void,
    mb: u32,
    p_class: *mut u32,
    sz_field: LPWSTR,
    cch_field: u32,
    pch_field: *mut u32,
    pdw_attr: *mut u32,
    ppv_sig: *mut *const u8,
    pcb_sig: *mut u32,
    pdw_cplus_type_flag: *mut u32,
    pp_value: *mut *const c_void,
    pcch_value: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if (mb >> 24) != 0x04 || (mb & 0x00FF_FFFF) == 0 {
        return E_INVALIDARG;
    }
    let rid = mb & 0x00FF_FFFF;
    let img = &scope.image;
    let Some(row) = img.fields.get(rid as usize - 1) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    if !p_class.is_null() {
        let mut owner = 0u32;
        for td_rid in 1..=(img.type_defs.len() as u32) {
            if img.type_field_range(td_rid).contains(&rid) {
                owner = 0x0200_0000 | td_rid;
                break;
            }
        }
        std::ptr::write_unaligned(p_class, owner);
    }
    write_wide_metadata_str(img.get_string(row.name), sz_field, cch_field, pch_field);
    if !pdw_attr.is_null() {
        std::ptr::write_unaligned(pdw_attr, row.flags as u32);
    }
    if let Some((ptr, len)) = scope.blob_slice(row.signature) {
        if !ppv_sig.is_null() {
            std::ptr::write_unaligned(ppv_sig, ptr);
        }
        if !pcb_sig.is_null() {
            std::ptr::write_unaligned(pcb_sig, len);
        }
    }
    if !pdw_cplus_type_flag.is_null() {
        std::ptr::write_unaligned(pdw_cplus_type_flag, 0);
    }
    if !pp_value.is_null() {
        std::ptr::write_unaligned(pp_value, std::ptr::null());
    }
    if !pcch_value.is_null() {
        std::ptr::write_unaligned(pcch_value, 0);
    }
    S_OK
}

unsafe extern "win64" fn imp_get_user_string(
    p: *mut c_void,
    stk: u32,
    sz_string: LPWSTR,
    cch_string: u32,
    pch_string: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let off = stk & 0x00FF_FFFF;
    let Some((ptr, len)) = scope.us_slice(off) else {
        return CLDB_E_RECORD_NOTFOUND;
    };
    let chars = (len / 2) as usize;
    if !pch_string.is_null() {
        std::ptr::write_unaligned(pch_string, chars as u32);
    }
    if !sz_string.is_null() && cch_string > 0 {
        let copy_chars = chars.min(cch_string as usize);
        std::ptr::copy_nonoverlapping(ptr, sz_string as *mut u8, copy_chars * 2);
    }
    S_OK
}

unsafe extern "win64" fn imp_is_valid_token(p: *mut c_void, tk: u32) -> BOOL {
    let Some(obj) = scope_from_import(p) else {
        return FALSE;
    };
    let scope = (*obj).data();
    let tbl = (tk >> 24) as usize;
    let rid = tk & 0x00FF_FFFF;
    if tbl < 64 && rid > 0 && rid <= scope.table_counts[tbl] {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn imp_get_version_string(
    p: *mut c_void,
    pwz_buf: LPWSTR,
    cc_buf_size: u32,
    pcc_buf_size: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_import(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    write_wide_metadata_str(&scope.version_string, pwz_buf, cc_buf_size, pcc_buf_size)
}

fn import_vtbl() -> *const usize {
    static V: OnceLock<[usize; 73]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [md_not_impl as *const () as usize; 73];
        t[0] = imp_qi as *const () as usize;
        t[1] = imp_addref as *const () as usize;
        t[2] = imp_release as *const () as usize;
        t[3] = imp_close_enum as *const () as usize;
        t[4] = imp_count_enum as *const () as usize;
        t[5] = imp_reset_enum as *const () as usize;
        t[6] = imp_enum_typedefs as *const () as usize;
        t[8] = imp_enum_typerefs as *const () as usize;
        t[9] = imp_find_typedef_by_name as *const () as usize;
        t[10] = imp_get_scope_props as *const () as usize;
        t[11] = imp_get_module_from_scope as *const () as usize;
        t[12] = imp_get_typedef_props as *const () as usize;
        t[14] = imp_get_typeref_props as *const () as usize;
        t[18] = imp_enum_methods as *const () as usize;
        t[20] = imp_enum_fields as *const () as usize;
        t[30] = imp_get_method_props as *const () as usize;
        t[47] = imp_get_user_string as *const () as usize;
        t[57] = imp_get_field_props as *const () as usize;
        t[61] = imp_is_valid_token as *const () as usize;
        t[71] = imp_get_version_string as *const () as usize;
        t
    })
}

// --- IMetaDataTables (22 slots) ---

unsafe extern "win64" fn tbl_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    scope_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn tbl_addref(p: *mut c_void) -> u32 {
    scope_from_tables(p).map_or(0, |o| scope_addref_impl(o))
}

unsafe extern "win64" fn tbl_release(p: *mut c_void) -> u32 {
    scope_from_tables(p).map_or(0, |o| scope_release_impl(o))
}

unsafe extern "win64" fn tbl_get_string_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, scope.strings_heap.len() as u32);
    S_OK
}

unsafe extern "win64" fn tbl_get_blob_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, scope.blob_heap.len() as u32);
    S_OK
}

unsafe extern "win64" fn tbl_get_guid_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, scope.guid_heap.len() as u32);
    S_OK
}

unsafe extern "win64" fn tbl_get_us_heap_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, scope.us_heap.len() as u32);
    S_OK
}

unsafe extern "win64" fn tbl_get_num_tables(p: *mut c_void, out: *mut u32) -> HRESULT {
    if scope_from_tables(p).is_none() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, TABLE_NAMES.len() as u32);
    S_OK
}

unsafe extern "win64" fn tbl_get_table_index(
    p: *mut c_void,
    token: u32,
    ix_tbl: *mut u32,
) -> HRESULT {
    if scope_from_tables(p).is_none() {
        return E_INVALIDARG;
    }
    if ix_tbl.is_null() {
        return E_POINTER;
    }
    let idx = token >> 24;
    if (idx as usize) >= TABLE_NAMES.len() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ix_tbl, idx);
    S_OK
}

unsafe extern "win64" fn tbl_get_table_info(
    p: *mut c_void,
    ix_tbl: u32,
    pcb_row: *mut u32,
    pc_rows: *mut u32,
    pc_cols: *mut u32,
    pi_key: *mut u32,
    pp_name: *mut LPCSTR,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let idx = ix_tbl as usize;
    if idx >= TABLE_NAMES.len() {
        return E_INVALIDARG;
    }
    if !pcb_row.is_null() {
        std::ptr::write_unaligned(pcb_row, 0);
    }
    if !pc_rows.is_null() {
        std::ptr::write_unaligned(pc_rows, scope.table_counts[idx]);
    }
    if !pc_cols.is_null() {
        std::ptr::write_unaligned(pc_cols, 0);
    }
    if !pi_key.is_null() {
        std::ptr::write_unaligned(pi_key, u32::MAX);
    }
    if !pp_name.is_null() {
        static NAMES_Z: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
        let list = NAMES_Z.get_or_init(|| {
            TABLE_NAMES
                .iter()
                .map(|n| {
                    let mut v = n.as_bytes().to_vec();
                    v.push(0);
                    Box::leak(v.into_boxed_slice()) as &'static [u8]
                })
                .collect()
        });
        std::ptr::write_unaligned(pp_name, list[idx].as_ptr());
    }
    S_OK
}

unsafe extern "win64" fn tbl_get_string(
    p: *mut c_void,
    ix_string: u32,
    pp_string: *mut LPCSTR,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if pp_string.is_null() {
        return E_POINTER;
    }
    let Some(ptr) = scope.string_cstr_ptr(ix_string) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pp_string, ptr);
    S_OK
}

unsafe extern "win64" fn tbl_get_blob(
    p: *mut c_void,
    ix_blob: u32,
    pcb_data: *mut u32,
    pp_data: *mut *const c_void,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let Some((ptr, len)) = scope.blob_slice(ix_blob) else {
        return E_INVALIDARG;
    };
    if !pcb_data.is_null() {
        std::ptr::write_unaligned(pcb_data, len);
    }
    if !pp_data.is_null() {
        std::ptr::write_unaligned(pp_data, ptr as *const c_void);
    }
    S_OK
}

unsafe extern "win64" fn tbl_get_guid(
    p: *mut c_void,
    ix_guid: u32,
    pp_guid: *mut *const Guid,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if pp_guid.is_null() {
        return E_POINTER;
    }
    let Some(ptr) = scope.guid_ptr(ix_guid) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pp_guid, ptr);
    S_OK
}

unsafe extern "win64" fn tbl_get_user_string(
    p: *mut c_void,
    ix_us: u32,
    pcb_data: *mut u32,
    pp_data: *mut *const c_void,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    let Some((ptr, len)) = scope.us_slice(ix_us) else {
        return E_INVALIDARG;
    };
    if !pcb_data.is_null() {
        std::ptr::write_unaligned(pcb_data, len);
    }
    if !pp_data.is_null() {
        std::ptr::write_unaligned(pp_data, ptr as *const c_void);
    }
    S_OK
}

unsafe extern "win64" fn tbl_get_next_string(
    p: *mut c_void,
    ix_string: u32,
    p_next: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_tables(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if p_next.is_null() {
        return E_POINTER;
    }
    let s = scope.string_str(ix_string);
    let next = (ix_string as usize) + s.len() + 1;
    if next < scope.strings_heap.len() {
        std::ptr::write_unaligned(p_next, next as u32);
        S_OK
    } else {
        std::ptr::write_unaligned(p_next, 0);
        S_FALSE
    }
}

fn tables_vtbl() -> *const usize {
    static V: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [md_not_impl as *const () as usize; 22];
        t[0] = tbl_qi as *const () as usize;
        t[1] = tbl_addref as *const () as usize;
        t[2] = tbl_release as *const () as usize;
        t[3] = tbl_get_string_heap_size as *const () as usize;
        t[4] = tbl_get_blob_heap_size as *const () as usize;
        t[5] = tbl_get_guid_heap_size as *const () as usize;
        t[6] = tbl_get_us_heap_size as *const () as usize;
        t[7] = tbl_get_num_tables as *const () as usize;
        t[8] = tbl_get_table_index as *const () as usize;
        t[9] = tbl_get_table_info as *const () as usize;
        t[14] = tbl_get_string as *const () as usize;
        t[15] = tbl_get_blob as *const () as usize;
        t[16] = tbl_get_guid as *const () as usize;
        t[17] = tbl_get_user_string as *const () as usize;
        t[18] = tbl_get_next_string as *const () as usize;
        t
    })
}

// --- IMetaDataAssemblyImport (17 slots) ---

unsafe extern "win64" fn asm_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    scope_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn asm_addref(p: *mut c_void) -> u32 {
    scope_from_asm(p).map_or(0, |o| scope_addref_impl(o))
}

unsafe extern "win64" fn asm_release(p: *mut c_void) -> u32 {
    scope_from_asm(p).map_or(0, |o| scope_release_impl(o))
}

unsafe extern "win64" fn asm_get_assembly_from_scope(
    p: *mut c_void,
    ptk_assembly: *mut u32,
) -> HRESULT {
    let Some(obj) = scope_from_asm(p) else {
        return E_INVALIDARG;
    };
    let scope = (*obj).data();
    if ptk_assembly.is_null() {
        return E_POINTER;
    }
    if scope.table_counts[0x20] == 0 {
        return CLDB_E_RECORD_NOTFOUND;
    }
    std::ptr::write_unaligned(ptk_assembly, 0x2000_0001);
    S_OK
}

pub(super) unsafe fn open_scope_from_bytes(
    bytes: &[u8],
    name: String,
    riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    let scope = match parse_scope_bytes(bytes, name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    open_parsed_scope(scope, riid, pp_unk)
}

unsafe fn open_parsed_scope(
    scope: ParsedScope,
    riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    let obj = Box::into_raw(Box::new(RoMetaDataScopeObj {
        import_vtbl: import_vtbl(),
        tables_vtbl: tables_vtbl(),
        asm_vtbl: assembly::vtable(),
        refs: AtomicU32::new(1),
        scope: RwLock::new(scope),
        retired: Mutex::new(Vec::new()),
        enums: Mutex::new(HashMap::new()),
        next_enum_id: AtomicU32::new(1),
    }));
    LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner()).insert(obj as usize);
    let hr = scope_qi_impl(obj, riid, pp_unk);
    scope_release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// IMetaDataDispenserEx (12 slots)
// ---------------------------------------------------------------------------

// CorOpenFlags accepted by a snapshot reader. Ownership transfer and
// writable scopes require an allocator or an emitter we do not implement.
const READ_FLAGS: u32 = 0x0002 | 0x0010 | 0x0080 | 0x1000;

unsafe fn snapshot(ptr: *const c_void, len: u32, flags: u32) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() || len == 0 || flags & !READ_FLAGS != 0 {
        return Err(E_INVALIDARG);
    }
    if len > 64 * 1024 * 1024 {
        return Err(E_OUTOFMEMORY);
    }
    if !guest_io_accessible(ptr as usize, len as usize, false) {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0; len as usize];
    read_guest_io_bytes(ptr.cast(), &mut bytes).map_err(|_| E_POINTER)?;
    Ok(bytes)
}

pub(super) unsafe fn reopen_scope(
    p: *mut c_void,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let bytes = match snapshot(data, size, flags) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let scope = match parse_scope_bytes(&bytes, "<memory>".to_string()) {
        Ok(scope) => scope,
        Err(hr) => return hr,
    };
    // Never cast a foreign IUnknown to an internal object. The live set
    // excludes released scopes and serializes the swap with final release.
    let live = LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(base) = [
        offset_of!(RoMetaDataScopeObj, import_vtbl),
        offset_of!(RoMetaDataScopeObj, tables_vtbl),
        offset_of!(RoMetaDataScopeObj, asm_vtbl),
    ].iter().filter_map(|&offset| (p as usize).checked_sub(offset))
        .find(|addr| live.contains(addr)) else {
        return E_NOINTERFACE;
    };
    let obj = &*(base as *const RoMetaDataScopeObj);
    let mut current = obj.scope.write().unwrap_or_else(|e| e.into_inner());
    let old = std::mem::replace(&mut *current, scope).image;
    obj.retired.lock().unwrap_or_else(|e| e.into_inner()).extend([
        old.strings_heap, old.guid_heap, old.blob_heap, old.us_heap,
    ].into_iter().filter(|heap| !heap.is_empty()));
    obj.enums.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}

struct DispenserInner {
    options: Mutex<HashMap<Guid, [u8; 24]>>,
}

unsafe extern "win64" fn disp_qi(
    this: *mut ComObj<DispenserInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMetaDataDispenser, IID_IMetaDataDispenserEx])
}

unsafe extern "win64" fn disp_define_scope(
    _this: *mut ComObj<DispenserInner>,
    _rclsid: *const Guid,
    _flags: u32,
    _riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_open_scope(
    _this: *mut ComObj<DispenserInner>,
    sz_scope: LPCWSTR,
    open_flags: u32,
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
    if open_flags & !READ_FLAGS != 0 {
        return E_INVALIDARG;
    }
    let (bytes, path) = match super::mscoree::read_image(sz_scope) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    open_scope_from_bytes(&bytes, path, riid, pp_unk)
}

unsafe extern "win64" fn disp_open_scope_on_memory(
    _this: *mut ComObj<DispenserInner>,
    p_data: *const c_void,
    cb_data: u32,
    open_flags: u32,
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
    let bytes = match snapshot(p_data, cb_data, open_flags) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    open_scope_from_bytes(&bytes, "<memory>".to_string(), riid, pp_unk)
}

unsafe extern "win64" fn disp_set_option(
    this: *mut ComObj<DispenserInner>,
    option_id: *const Guid,
    value: *const u8,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let Some(opt) = read_guid(option_id) else {
        return E_INVALIDARG;
    };
    let mut raw = [0u8; 24];
    std::ptr::copy_nonoverlapping(value, raw.as_mut_ptr(), 24);
    ComObj::inner(this)
        .options
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(opt, raw);
    S_OK
}

unsafe extern "win64" fn disp_get_option(
    this: *mut ComObj<DispenserInner>,
    option_id: *const Guid,
    pvalue: *mut u8,
) -> HRESULT {
    if this.is_null() || pvalue.is_null() {
        return E_INVALIDARG;
    }
    let Some(opt) = read_guid(option_id) else {
        return E_INVALIDARG;
    };
    let val = ComObj::inner(this)
        .options
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&opt)
        .copied();
    if let Some(raw) = val {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), pvalue, 24);
        S_OK
    } else {
        CLDB_E_FILE_BADREAD
    }
}

unsafe extern "win64" fn disp_open_scope_on_itypeinfo(
    _this: *mut ComObj<DispenserInner>,
    _ti: *mut c_void,
    _flags: u32,
    _riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_cor_system_dir(
    _this: *mut ComObj<DispenserInner>,
    sz_buf: LPWSTR,
    cch_buf: u32,
    pch_buf: *mut u32,
) -> HRESULT {
    write_wide_metadata_str("C:\\Windows\\System32\\", sz_buf, cch_buf, pch_buf)
}

unsafe extern "win64" fn disp_find_assembly(
    _this: *mut ComObj<DispenserInner>,
    _a: LPCWSTR,
    _b: LPCWSTR,
    _c: LPCWSTR,
    _d: LPCWSTR,
    _e: LPWSTR,
    _f: u32,
    _g: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn disp_find_assembly_module(
    _this: *mut ComObj<DispenserInner>,
    _a: LPCWSTR,
    _b: LPCWSTR,
    _c: LPCWSTR,
    _d: LPCWSTR,
    _e: LPCWSTR,
    _f: LPWSTR,
    _g: u32,
    _h: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

fn dispenser_vtbl() -> *const usize {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            disp_qi as *const () as usize,
            com_add_ref::<DispenserInner> as *const () as usize,
            com_release::<DispenserInner> as *const () as usize,
            disp_define_scope as *const () as usize,
            disp_open_scope as *const () as usize,
            disp_open_scope_on_memory as *const () as usize,
            disp_set_option as *const () as usize,
            disp_get_option as *const () as usize,
            disp_open_scope_on_itypeinfo as *const () as usize,
            disp_get_cor_system_dir as *const () as usize,
            disp_find_assembly as *const () as usize,
            disp_find_assembly_module as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported rometadata.dll entry point
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MetaDataGetDispenser(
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
    if riid.is_null() {
        return E_INVALIDARG;
    }
    if clsid != CLSID_CorMetaDataDispenser && clsid != CLSID_CorMetaDataDispenserRuntime {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = ComObj::new(
        dispenser_vtbl(),
        DispenserInner {
            options: Mutex::new(HashMap::new()),
        },
    );
    let hr = disp_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::strings::{read_ansi_z, read_wide_z, to_wide_z};

    #[test]
    fn dispenser_opens_pe_metadata_and_reads_tables_and_typedefs() {
        let mut b = TestAsmBuilder::new("RoTestWinMd");
        let aref = b.add_assembly_ref("mscorlib");
        let tref = b.add_type_ref(aref, "System", "Object");
        b.add_type_def("Windows.Test", "Widget", Some(tref));
        let pe_bytes = b.build();

        unsafe {
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MetaDataGetDispenser(
                    &CLSID_CorMetaDataDispenser,
                    &IID_IMetaDataDispenserEx,
                    &mut disp
                ),
                S_OK
            );
            assert!(!disp.is_null());

            // Open scope directly on in-memory PE image.
            let mut imp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                disp_open_scope_on_memory(
                    disp as *mut ComObj<DispenserInner>,
                    pe_bytes.as_ptr() as *const c_void,
                    pe_bytes.len() as u32,
                    0,
                    &IID_IMetaDataImport2,
                    &mut imp
                ),
                S_OK
            );
            assert!(!imp.is_null());

            // FindTypeDefByName
            let wname = to_wide_z("Windows.Test.Widget");
            let mut td = 0u32;
            assert_eq!(imp_find_typedef_by_name(imp, wname.as_ptr(), 0, &mut td), S_OK);
            assert_eq!(td >> 24, 0x02);
            assert_eq!(imp_is_valid_token(imp, td), TRUE);

            // GetTypeDefProps
            let mut tbuf = [0u16; 64];
            let mut tlen = 0u32;
            let mut flags = 0u32;
            assert_eq!(
                imp_get_typedef_props(
                    imp,
                    td,
                    tbuf.as_mut_ptr(),
                    64,
                    &mut tlen,
                    &mut flags,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(read_wide_z(tbuf.as_ptr(), 64), "Windows.Test.Widget");
            assert_eq!(flags, 0x0010_0001);

            // QueryInterface for IMetaDataTables and verify heap/table metadata.
            let mut tbl: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(imp, &IID_IMetaDataTables, &mut tbl), S_OK);
            let mut str_sz = 0u32;
            assert_eq!(tbl_get_string_heap_size(tbl, &mut str_sz), S_OK);
            assert!(str_sz > 0);
            let mut rows = 0u32;
            let mut tname: LPCSTR = std::ptr::null();
            assert_eq!(
                tbl_get_table_info(
                    tbl,
                    0x02,
                    std::ptr::null_mut(),
                    &mut rows,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut tname
                ),
                S_OK
            );
            assert_eq!(rows, 2); // <Module> + Widget
            assert_eq!(read_ansi_z(tname, 32), "TypeDef");

            // Verify TypeRef props + ResolutionScope decoding.
            let mut tr_scope = 0u32;
            let mut tr_name = [0u16; 64];
            let mut tr_len = 0u32;
            assert_eq!(
                imp_get_typeref_props(
                    imp,
                    0x0100_0001,
                    &mut tr_scope,
                    tr_name.as_mut_ptr(),
                    64,
                    &mut tr_len
                ),
                S_OK
            );
            assert_eq!(tr_scope, 0x2300_0001);
            assert_eq!(read_wide_z(tr_name.as_ptr(), 64), "System.Object");

            // QueryInterface for IMetaDataAssemblyImport and dispatch via COM vtable slots.
            let mut asm: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(imp, &IID_IMetaDataAssemblyImport, &mut asm), S_OK);
            let asm_vtbl = std::ptr::read_unaligned(asm as *const *const usize);
            let get_asm_from_scope_fn: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(*asm_vtbl.add(12));
            let mut atk = 0u32;
            assert_eq!(get_asm_from_scope_fn(asm, &mut atk), S_OK);
            assert_eq!(atk, 0x2000_0001);

            // Slot 13 is FindExportedTypeByName. A missing type must leave
            // the read-only szName pointer intact.
            let find_exported_fn: unsafe extern "win64" fn(
                *mut c_void,
                LPCWSTR,
                u32,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(*asm_vtbl.add(13));
            let ro_name = to_wide_z("Exported.Foo");
            let orig_word = ro_name[0];
            let mut exp_tok = 0u32;
            assert_eq!(find_exported_fn(asm, ro_name.as_ptr(), 0, &mut exp_tok), CLDB_E_RECORD_NOTFOUND);
            assert_eq!(ro_name[0], orig_word);

            // Slot 3 is GetAssemblyProps.
            let get_asm_props_fn: unsafe extern "win64" fn(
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
            ) -> HRESULT = std::mem::transmute(*asm_vtbl.add(3));
            let mut aname = [0u16; 64];
            let mut alen = 0u32;
            assert_eq!(
                get_asm_props_fn(
                    asm,
                    atk,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    aname.as_mut_ptr(),
                    64,
                    &mut alen,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(read_wide_z(aname.as_ptr(), 64), "RoTestWinMd");

            assert_eq!(com_call_release(asm), 2);
            assert_eq!(com_call_release(tbl), 1);
            assert_eq!(com_call_release(imp), 0);
            assert_eq!(com_call_release(disp), 0);
        }
    }

    #[test]
    fn truncated_tilde_table_counts_rejected_without_oom() {
        // Build a minimal BSJB metadata blob with a #~ stream claiming 0xFFFF_FFFF TypeRef rows.
        let mut blob = Vec::<u8>::new();
        blob.extend_from_slice(b"BSJB");
        blob.extend_from_slice(&1u16.to_le_bytes()); // MajorVersion
        blob.extend_from_slice(&1u16.to_le_bytes()); // MinorVersion
        blob.extend_from_slice(&0u32.to_le_bytes()); // Reserved
        let ver = b"v4.0.30319\0\0";
        blob.extend_from_slice(&(ver.len() as u32).to_le_bytes());
        blob.extend_from_slice(ver);
        blob.extend_from_slice(&0u16.to_le_bytes()); // Flags
        blob.extend_from_slice(&1u16.to_le_bytes()); // 1 stream: #~

        // Stream header for "#~\0\0" (12 bytes: offset, size, name)
        let stream_off = (blob.len() + 12) as u32;
        let mut tilde = Vec::<u8>::new();
        tilde.extend_from_slice(&0u32.to_le_bytes()); // Reserved
        tilde.push(2); // Major
        tilde.push(0); // Minor
        tilde.push(0); // HeapSizes
        tilde.push(1); // Reserved
        let valid: u64 = (1u64 << 0x01) | (1u64 << 0x02); // TypeRef + TypeDef
        tilde.extend_from_slice(&valid.to_le_bytes());
        tilde.extend_from_slice(&0u64.to_le_bytes()); // Sorted
        tilde.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // huge TypeRef count
        tilde.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // huge TypeDef count

        blob.extend_from_slice(&stream_off.to_le_bytes());
        blob.extend_from_slice(&(tilde.len() as u32).to_le_bytes());
        blob.extend_from_slice(b"#~\0\0");
        blob.extend_from_slice(&tilde);

        unsafe {
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MetaDataGetDispenser(
                    &CLSID_CorMetaDataDispenser,
                    &IID_IMetaDataDispenserEx,
                    &mut disp
                ),
                S_OK
            );
            let mut imp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                disp_open_scope_on_memory(
                    disp as *mut ComObj<DispenserInner>,
                    blob.as_ptr() as *const c_void,
                    blob.len() as u32,
                    0,
                    &IID_IMetaDataImport2,
                    &mut imp
                ),
                CLDB_E_FILE_CORRUPT
            );
            assert!(imp.is_null());
            assert_eq!(com_call_release(disp), 0);
        }
    }
}
