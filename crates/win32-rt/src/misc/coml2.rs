// Ported from Wine 11.23 dlls/coml2/ (LGPL-2.1-or-later)
//! `coml2.dll`: OLE2 Structured Storage (Compound File Binary Format v3),
//! `ILockBytes` on `HGLOBAL`, `IStorage` / `IStream` / `IEnumSTATSTG` /
//! `IPropertySetStorage` / `IPropertyStorage`, property-set name/FMTID
//! conversion, and `PROPVARIANT` helpers forwarding to `crate::misc::ole32`.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, com_from_iface,
    com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid, write_null_out,
    ComObj, Guid, IID_ISequentialStream, IID_IStream, IID_IUnknown,
};
use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalReAlloc, GlobalSize, GlobalUnlock};
use crate::misc::ole32;
use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

mod retail;

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1", ptr: crate::Ptr(retail::StgOpenAsyncDocfileOnIFillLockBytes as *const ()) },
    crate::Export { name: "#2", ptr: crate::Ptr(retail::StgGetIFillLockBytesOnILockBytes as *const ()) },
    crate::Export { name: "#3", ptr: crate::Ptr(retail::StgGetIFillLockBytesOnFile as *const ()) },
    crate::Export { name: "#4", ptr: crate::Ptr(retail::StgConvertVariantToProperty as *const ()) },
    crate::Export { name: "#5", ptr: crate::Ptr(retail::StgConvertPropertyToVariant as *const ()) },
    crate::Export { name: "#6", ptr: crate::Ptr(retail::StgPropertyLengthAsVariant as *const ()) },
    crate::Export { name: "#7", ptr: crate::Ptr(retail::StgOpenStorageOnHandle as *const ()) },
    crate::Export { name: "#8", ptr: crate::Ptr(retail::StgPropVariantChangeType as *const ()) },
    crate::Export { name: "#11", ptr: crate::Ptr(retail::DfGetClass as *const ()) },
    crate::Export { name: "#12", ptr: crate::Ptr(retail::GetDocumentBitStg as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "#1"),
    (2, "#2"),
    (3, "#3"),
    (4, "#4"),
    (5, "#5"),
    (6, "#6"),
    (7, "#7"),
    (8, "#8"),
    (11, "#11"),
    (12, "#12"),
];

// ---------------------------------------------------------------------------
// Constants & IIDs
// ---------------------------------------------------------------------------

pub const IID_ILockBytes: Guid = guid("0000000a-0000-0000-c000-000000000046");
pub const IID_IStorage: Guid = guid("0000000b-0000-0000-c000-000000000046");
pub const IID_IEnumSTATSTG: Guid = guid("0000000d-0000-0000-c000-000000000046");
pub const IID_IPropertyStorage: Guid = guid("00000138-0000-0000-c000-000000000046");
pub const IID_IPropertySetStorage: Guid = guid("0000013a-0000-0000-c000-000000000046");
pub const IID_IEnumSTATPROPSTG: Guid = guid("00000139-0000-0000-c000-000000000046");
pub const IID_IEnumSTATPROPSETSTG: Guid = guid("0000013b-0000-0000-c000-000000000046");

pub const FMTID_SummaryInformation: Guid = guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9");
pub const FMTID_DocSummaryInformation: Guid = guid("d5cdd502-2e9c-101b-9397-08002b2cf9ae");
pub const FMTID_UserDefinedProperties: Guid = guid("d5cdd505-2e9c-101b-9397-08002b2cf9ae");

const STORAGE_MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_PATHNOTFOUND: HRESULT = 0x8003_0003u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_SEEKERROR: HRESULT = 0x8003_0019u32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001Du32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as i32;
const STG_E_FILEALREADYEXISTS: HRESULT = 0x8003_0050u32 as i32;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const STG_E_INVALIDNAME: HRESULT = 0x8003_00FCu32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00FFu32 as i32;
const STG_E_INUSE: HRESULT = 0x8003_0100u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00FBu32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const STGTY_STORAGE: u32 = 1;
const STGTY_STREAM: u32 = 2;
const STGTY_LOCKBYTES: u32 = 3;

const STATFLAG_DEFAULT: u32 = 0;
const STATFLAG_NONAME: u32 = 1;

const STGM_READWRITE: u32 = 0x0000_0002;
const STGM_SHARE_EXCLUSIVE: u32 = 0x0000_0010;
const STGM_CREATE: u32 = 0x0000_1000;
const STGM_CONVERT: u32 = 0x0002_0000;

const STGFMT_STORAGE: u32 = 0;
const STGFMT_FILE: u32 = 3;
const STGFMT_ANY: u32 = 4;
const STGFMT_DOCFILE: u32 = 5;

const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;

const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;
const STREAM_SEEK_END: u32 = 2;

const OLE_STREAM_VERSION_MAGIC: u32 = 0x0200_0001;
const OLE_STREAM_CONVERT_FLAG: u32 = 0x0000_0004;

// Compound File Binary Format (MS-CFB v3) constants
const CFB_SECTOR_SIZE: usize = 512;
const CFB_MINI_SECTOR_SIZE: usize = 64;
const CFB_MINI_CUTOFF: usize = 4096;
const CFB_FREESECT: u32 = 0xFFFF_FFFF;
const CFB_ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const CFB_FATSECT: u32 = 0xFFFF_FFFD;
const CFB_DIFSECT: u32 = 0xFFFF_FFFC;
const CFB_NOSTREAM: u32 = 0xFFFF_FFFF;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STATSTG {
    pub pwcs_name: *mut u16,
    pub ty: u32,
    pub _pad0: u32,
    pub cb_size: u64,
    pub mtime: FILETIME,
    pub ctime: FILETIME,
    pub atime: FILETIME,
    pub grf_mode: u32,
    pub grf_locks_supported: u32,
    pub clsid: Guid,
    pub grf_state_bits: u32,
    pub reserved: u32,
}
const _: () = assert!(std::mem::size_of::<STATSTG>() == 80);

impl Default for STATSTG {
    fn default() -> Self {
        Self {
            pwcs_name: std::ptr::null_mut(),
            ty: 0,
            _pad0: 0,
            cb_size: 0,
            mtime: FILETIME::default(),
            ctime: FILETIME::default(),
            atime: FILETIME::default(),
            grf_mode: 0,
            grf_locks_supported: 0,
            clsid: Guid::ZERO,
            grf_state_bits: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STATPROPSETSTG {
    pub fmtid: Guid,
    pub clsid: Guid,
    pub grf_flags: u32,
    pub mtime: FILETIME,
    pub ctime: FILETIME,
    pub atime: FILETIME,
    pub dw_os_version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROPSPEC {
    pub ul_kind: u32,
    pub _pad0: u32,
    pub union_val: usize,
}
const _: () = assert!(std::mem::size_of::<PROPSPEC>() == 16);

const PRSPEC_LPWSTR: u32 = 0;
const PRSPEC_PROPID: u32 = 1;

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

fn resolve_storage_path(win_path: &str) -> PathBuf {
    if let Some(p) = crate::path::to_host(win_path) {
        return p;
    }
    PathBuf::from(win_path)
}

fn valid_element_name(name: &str) -> bool {
    if name.is_empty() || name.encode_utf16().count() > 31 {
        return false;
    }
    !name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '!'))
}

// ---------------------------------------------------------------------------
// HGLOBALLockBytes (`ILockBytes` on `HGLOBAL`)
// ---------------------------------------------------------------------------

struct HGlobalLockBytesState {
    handle: HANDLE,
    delete_on_release: bool,
    size: u64,
}

unsafe impl Send for HGlobalLockBytesState {}

struct HGlobalLockBytes {
    state: Mutex<HGlobalLockBytesState>,
}

impl Drop for HGlobalLockBytes {
    fn drop(&mut self) {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.delete_on_release && !st.handle.is_null() {
            unsafe {
                GlobalFree(st.handle);
            }
        }
    }
}

type PLockBytes = *mut ComObj<HGlobalLockBytes>;

unsafe extern "win64" fn lb_qi(
    this: PLockBytes,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ILockBytes])
}

unsafe extern "win64" fn lb_read_at(
    this: PLockBytes,
    ul_offset: u64,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return STG_E_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if cb == 0 || ul_offset >= st.size {
        return S_OK;
    }
    let avail = (st.size - ul_offset).min(cb as u64) as usize;
    let buf = GlobalLock(st.handle) as *const u8;
    if buf.is_null() {
        return STG_E_READFAULT;
    }
    std::ptr::copy_nonoverlapping(buf.add(ul_offset as usize), pv, avail);
    GlobalUnlock(st.handle);
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, avail as u32);
    }
    S_OK
}

unsafe extern "win64" fn lb_write_at(
    this: PLockBytes,
    ul_offset: u64,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return STG_E_INVALIDPOINTER;
    }
    if cb == 0 {
        return S_OK;
    }
    let Some(end) = ul_offset.checked_add(cb as u64) else {
        return STG_E_MEDIUMFULL;
    };
    if end > u32::MAX as u64 {
        return STG_E_MEDIUMFULL;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if end > st.size {
        let new_h = GlobalReAlloc(st.handle, end as usize, GMEM_MOVEABLE | GMEM_ZEROINIT);
        if new_h.is_null() {
            return STG_E_MEDIUMFULL;
        }
        st.handle = new_h;
        st.size = end;
    }
    let buf = GlobalLock(st.handle) as *mut u8;
    if buf.is_null() {
        return STG_E_WRITEFAULT;
    }
    std::ptr::copy_nonoverlapping(pv, buf.add(ul_offset as usize), cb as usize);
    GlobalUnlock(st.handle);
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

unsafe extern "win64" fn lb_flush(_this: PLockBytes) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn lb_set_size(this: PLockBytes, lib_new_size: u64) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if lib_new_size > u32::MAX as u64 {
        return STG_E_INVALIDFUNCTION;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.size == lib_new_size {
        return S_OK;
    }
    let new_h = GlobalReAlloc(st.handle, lib_new_size as usize, GMEM_MOVEABLE | GMEM_ZEROINIT);
    if new_h.is_null() {
        return STG_E_MEDIUMFULL;
    }
    st.handle = new_h;
    st.size = lib_new_size;
    S_OK
}

unsafe extern "win64" fn lb_lock_region(
    _this: PLockBytes,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn lb_unlock_region(
    _this: PLockBytes,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn lb_stat(
    this: PLockBytes,
    pstatstg: *mut STATSTG,
    _grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let out = STATSTG {
        ty: STGTY_LOCKBYTES,
        cb_size: st.size,
        ..STATSTG::default()
    };
    std::ptr::write_unaligned(pstatstg, out);
    S_OK
}

fn lockbytes_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            lb_qi as *const () as usize,
            com_add_ref::<HGlobalLockBytes> as *const () as usize,
            com_release::<HGlobalLockBytes> as *const () as usize,
            lb_read_at as *const () as usize,
            lb_write_at as *const () as usize,
            lb_flush as *const () as usize,
            lb_set_size as *const () as usize,
            lb_lock_region as *const () as usize,
            lb_unlock_region as *const () as usize,
            lb_stat as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Compound File Binary Format (MS-CFB v3) Tree + Serialization
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StreamEntry {
    data: Vec<u8>,
    ctime: u64,
    mtime: u64,
    atime: u64,
}

#[derive(Clone)]
struct StorageNode {
    clsid: Guid,
    state_bits: u32,
    ctime: u64,
    mtime: u64,
    atime: u64,
    streams: BTreeMap<String, StreamEntry>,
    substorages: BTreeMap<String, StorageNode>,
}

impl StorageNode {
    fn new() -> Self {
        let now = now_filetime();
        Self {
            clsid: Guid::ZERO,
            state_bits: 0,
            ctime: now,
            mtime: now,
            atime: now,
            streams: BTreeMap::new(),
            substorages: BTreeMap::new(),
        }
    }

    fn find_stream_key(&self, name: &str) -> Option<String> {
        let lower = name.to_lowercase();
        self.streams.keys().find(|k| k.to_lowercase() == lower).cloned()
    }

    fn find_substorage_key(&self, name: &str) -> Option<String> {
        let lower = name.to_lowercase();
        self.substorages.keys().find(|k| k.to_lowercase() == lower).cloned()
    }

    fn get_node(&self, path: &[String]) -> Option<&StorageNode> {
        let mut cur = self;
        for seg in path {
            let key = cur.find_substorage_key(seg)?;
            cur = cur.substorages.get(&key)?;
        }
        Some(cur)
    }

    fn get_node_mut(&mut self, path: &[String]) -> Option<&mut StorageNode> {
        let mut cur = self;
        for seg in path {
            let key = cur.find_substorage_key(seg)?;
            cur = cur.substorages.get_mut(&key)?;
        }
        Some(cur)
    }
}

struct FlatDirEntry {
    name: String,
    obj_type: u8,
    left: u32,
    right: u32,
    child: u32,
    clsid: Guid,
    state_bits: u32,
    ctime: u64,
    mtime: u64,
    start_sector: u32,
    size: u64,
}

fn cfb_compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    let au: Vec<u16> = a.to_uppercase().encode_utf16().collect();
    let bu: Vec<u16> = b.to_uppercase().encode_utf16().collect();
    au.len().cmp(&bu.len()).then_with(|| au.cmp(&bu))
}

fn build_rbtree(ids: &[(String, u32)], entries: &mut [FlatDirEntry]) -> u32 {
    if ids.is_empty() {
        return CFB_NOSTREAM;
    }
    let mid = ids.len() / 2;
    let id = ids[mid].1;
    let left = build_rbtree(&ids[..mid], entries);
    let right = build_rbtree(&ids[mid + 1..], entries);
    entries[id as usize].left = left;
    entries[id as usize].right = right;
    id
}

fn serialize_cfb(root: &StorageNode) -> Vec<u8> {
    let mut entries: Vec<FlatDirEntry> = Vec::new();
    let mut mini_stream: Vec<u8> = Vec::new();
    let mut mini_fat: Vec<u32> = Vec::new();
    let mut regular_sectors: Vec<[u8; CFB_SECTOR_SIZE]> = Vec::new();
    let mut fat: Vec<u32> = Vec::new();

    fn alloc_regular_chain(
        data: &[u8],
        regular_sectors: &mut Vec<[u8; CFB_SECTOR_SIZE]>,
        fat: &mut Vec<u32>,
    ) -> u32 {
        if data.is_empty() {
            return CFB_ENDOFCHAIN;
        }
        let first = regular_sectors.len() as u32;
        let chunks = data.chunks(CFB_SECTOR_SIZE);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            let mut sec = [0u8; CFB_SECTOR_SIZE];
            sec[..chunk.len()].copy_from_slice(chunk);
            regular_sectors.push(sec);
            let sid = first + i as u32;
            fat.push(if i + 1 < count { sid + 1 } else { CFB_ENDOFCHAIN });
        }
        first
    }

    fn alloc_mini_chain(
        data: &[u8],
        mini_stream: &mut Vec<u8>,
        mini_fat: &mut Vec<u32>,
    ) -> u32 {
        if data.is_empty() {
            return CFB_ENDOFCHAIN;
        }
        let first = mini_fat.len() as u32;
        let chunks = data.chunks(CFB_MINI_SECTOR_SIZE);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            mini_stream.extend_from_slice(chunk);
            if chunk.len() < CFB_MINI_SECTOR_SIZE {
                mini_stream.resize(mini_stream.len() + (CFB_MINI_SECTOR_SIZE - chunk.len()), 0);
            }
            let sid = first + i as u32;
            mini_fat.push(if i + 1 < count { sid + 1 } else { CFB_ENDOFCHAIN });
        }
        first
    }

    fn emit_storage(
        name: &str,
        obj_type: u8,
        node: &StorageNode,
        entries: &mut Vec<FlatDirEntry>,
        mini_stream: &mut Vec<u8>,
        mini_fat: &mut Vec<u32>,
        regular_sectors: &mut Vec<[u8; CFB_SECTOR_SIZE]>,
        fat: &mut Vec<u32>,
    ) -> u32 {
        let my_id = entries.len() as u32;
        entries.push(FlatDirEntry {
            name: name.to_string(),
            obj_type,
            left: CFB_NOSTREAM,
            right: CFB_NOSTREAM,
            child: CFB_NOSTREAM,
            clsid: node.clsid,
            state_bits: node.state_bits,
            ctime: node.ctime,
            mtime: node.mtime,
            start_sector: 0,
            size: 0,
        });

        let mut children: Vec<(String, u32)> = Vec::new();
        for (sname, st) in &node.streams {
            let sid = entries.len() as u32;
            let (start_sec, sz) = if st.data.is_empty() {
                (CFB_ENDOFCHAIN, 0)
            } else if st.data.len() < CFB_MINI_CUTOFF {
                (alloc_mini_chain(&st.data, mini_stream, mini_fat), st.data.len() as u64)
            } else {
                (alloc_regular_chain(&st.data, regular_sectors, fat), st.data.len() as u64)
            };
            entries.push(FlatDirEntry {
                name: sname.clone(),
                obj_type: 2,
                left: CFB_NOSTREAM,
                right: CFB_NOSTREAM,
                child: CFB_NOSTREAM,
                clsid: Guid::ZERO,
                state_bits: 0,
                ctime: st.ctime,
                mtime: st.mtime,
                start_sector: start_sec,
                size: sz,
            });
            children.push((sname.clone(), sid));
        }

        for (subname, subnode) in &node.substorages {
            let cid = emit_storage(
                subname,
                1,
                subnode,
                entries,
                mini_stream,
                mini_fat,
                regular_sectors,
                fat,
            );
            children.push((subname.clone(), cid));
        }

        children.sort_by(|a, b| cfb_compare_names(&a.0, &b.0));
        let root_child = build_rbtree(&children, entries);
        entries[my_id as usize].child = root_child;
        my_id
    }

    emit_storage(
        "Root Entry",
        5,
        root,
        &mut entries,
        &mut mini_stream,
        &mut mini_fat,
        &mut regular_sectors,
        &mut fat,
    );

    // Store mini-stream container in regular sectors and point root entry to it.
    if !mini_stream.is_empty() {
        let mini_start = alloc_regular_chain(&mini_stream, &mut regular_sectors, &mut fat);
        entries[0].start_sector = mini_start;
        entries[0].size = mini_stream.len() as u64;
    } else {
        entries[0].start_sector = CFB_ENDOFCHAIN;
        entries[0].size = 0;
    }

    // Store mini-FAT sectors if present.
    let (first_minifat_sec, num_minifat_secs) = if !mini_fat.is_empty() {
        let mut bytes = Vec::with_capacity(mini_fat.len() * 4);
        for &v in &mini_fat {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let rem = bytes.len() % CFB_SECTOR_SIZE;
        if rem != 0 {
            let pad_entries = (CFB_SECTOR_SIZE - rem) / 4;
            for _ in 0..pad_entries {
                bytes.extend_from_slice(&CFB_FREESECT.to_le_bytes());
            }
        }
        let count = (bytes.len() / CFB_SECTOR_SIZE) as u32;
        let first = alloc_regular_chain(&bytes, &mut regular_sectors, &mut fat);
        (first, count)
    } else {
        (CFB_ENDOFCHAIN, 0)
    };

    // Build directory sectors (4 entries of 128 bytes per 512-byte sector).
    let mut dir_bytes = Vec::with_capacity(entries.len().div_ceil(4) * CFB_SECTOR_SIZE);
    for e in &entries {
        let mut rec = [0u8; 128];
        let mut units: Vec<u16> = e.name.encode_utf16().take(31).collect();
        units.push(0);
        for (i, &u) in units.iter().enumerate() {
            rec[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        let name_bytes = (units.len() * 2) as u16;
        rec[0x40..0x42].copy_from_slice(&name_bytes.to_le_bytes());
        rec[0x42] = e.obj_type;
        rec[0x43] = 1; // black
        rec[0x44..0x48].copy_from_slice(&e.left.to_le_bytes());
        rec[0x48..0x4C].copy_from_slice(&e.right.to_le_bytes());
        rec[0x4C..0x50].copy_from_slice(&e.child.to_le_bytes());
        rec[0x50..0x60].copy_from_slice(&e.clsid.to_bytes());
        rec[0x60..0x64].copy_from_slice(&e.state_bits.to_le_bytes());
        rec[0x64..0x6C].copy_from_slice(&e.ctime.to_le_bytes());
        rec[0x6C..0x74].copy_from_slice(&e.mtime.to_le_bytes());
        rec[0x74..0x78].copy_from_slice(&e.start_sector.to_le_bytes());
        rec[0x78..0x80].copy_from_slice(&e.size.to_le_bytes());
        dir_bytes.extend_from_slice(&rec);
    }
    let rem = dir_bytes.len() % CFB_SECTOR_SIZE;
    if rem != 0 {
        dir_bytes.resize(dir_bytes.len() + (CFB_SECTOR_SIZE - rem), 0);
    }
    let first_dir_sec = alloc_regular_chain(&dir_bytes, &mut regular_sectors, &mut fat);

    // Compute how many FAT sectors we need (each holds 128 u32 entries).
    let entries_per_fat = CFB_SECTOR_SIZE / 4;
    let mut num_fat_secs = 1usize;
    loop {
        let total_entries = fat.len() + num_fat_secs;
        let needed = total_entries.div_ceil(entries_per_fat).max(1);
        if needed <= num_fat_secs {
            break;
        }
        num_fat_secs = needed;
    }

    let first_fat_sec = regular_sectors.len() as u32;
    let mut difat_list: Vec<u32> = Vec::with_capacity(num_fat_secs);
    for i in 0..num_fat_secs {
        difat_list.push(first_fat_sec + i as u32);
        fat.push(CFB_FATSECT);
    }

    // Pad FAT to full sector boundary with FREESECT.
    while fat.len() % entries_per_fat != 0 {
        fat.push(CFB_FREESECT);
    }

    for chunk in fat.chunks(entries_per_fat) {
        let mut sec = [0u8; CFB_SECTOR_SIZE];
        for (i, &v) in chunk.iter().enumerate() {
            sec[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        regular_sectors.push(sec);
    }

    // Build 512-byte header.
    let mut header = [0u8; CFB_SECTOR_SIZE];
    header[0x00..0x08].copy_from_slice(&STORAGE_MAGIC);
    header[0x18..0x1A].copy_from_slice(&0x003Eu16.to_le_bytes());
    header[0x1A..0x1C].copy_from_slice(&0x0003u16.to_le_bytes());
    header[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
    header[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
    header[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
    header[0x2C..0x30].copy_from_slice(&(num_fat_secs as u32).to_le_bytes());
    header[0x30..0x34].copy_from_slice(&first_dir_sec.to_le_bytes());
    header[0x38..0x3C].copy_from_slice(&(CFB_MINI_CUTOFF as u32).to_le_bytes());
    header[0x3C..0x40].copy_from_slice(&first_minifat_sec.to_le_bytes());
    header[0x40..0x44].copy_from_slice(&num_minifat_secs.to_le_bytes());
    header[0x44..0x48].copy_from_slice(&CFB_ENDOFCHAIN.to_le_bytes());
    header[0x48..0x4C].copy_from_slice(&0u32.to_le_bytes());

    for i in 0..109 {
        let v = difat_list.get(i).copied().unwrap_or(CFB_FREESECT);
        let off = 0x4C + i * 4;
        header[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    let mut out = Vec::with_capacity((1 + regular_sectors.len()) * CFB_SECTOR_SIZE);
    out.extend_from_slice(&header);
    for sec in &regular_sectors {
        out.extend_from_slice(sec);
    }
    out
}

fn parse_cfb(data: &[u8]) -> Result<StorageNode, HRESULT> {
    if data.len() < CFB_SECTOR_SIZE || data[..8] != STORAGE_MAGIC {
        return Err(STG_E_INVALIDHEADER);
    }
    let read_u16 = |off: usize| -> u16 {
        u16::from_le_bytes([data[off], data[off + 1]])
    };
    let read_u32 = |off: usize| -> u32 {
        u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };

    let sector_shift = read_u16(0x1E);
    if sector_shift != 9 && sector_shift != 12 {
        return Err(STG_E_INVALIDHEADER);
    }
    let sector_size = 1usize << sector_shift;
    let mini_shift = read_u16(0x20);
    let mini_sector_size = if mini_shift > 0 && mini_shift < sector_shift {
        1usize << mini_shift
    } else {
        CFB_MINI_SECTOR_SIZE
    };
    let max_sectors = data.len() / sector_size;
    let num_fat_secs = (read_u32(0x2C) as usize).min(max_sectors);
    let first_dir_sec = read_u32(0x30);
    let mini_cutoff = read_u32(0x38) as usize;
    let first_minifat_sec = read_u32(0x3C);
    let first_difat_sec = read_u32(0x44);
    let num_difat_secs = (read_u32(0x48) as usize).min(max_sectors);

    let sector_slice = |sid: u32| -> Option<&[u8]> {
        let start = (sid as usize).checked_add(1)?.checked_mul(sector_size)?;
        let end = start.checked_add(sector_size)?;
        data.get(start..end)
    };

    // Gather FAT sector IDs from header DIFAT + chained DIFAT sectors.
    let mut fat_sids: Vec<u32> = Vec::with_capacity(num_fat_secs.min(4096));
    for i in 0..109 {
        let sid = read_u32(0x4C + i * 4);
        if sid < CFB_DIFSECT && fat_sids.len() < num_fat_secs {
            fat_sids.push(sid);
        }
    }
    let mut cur_difat = first_difat_sec;
    let mut difat_hops = 0usize;
    let max_difat_hops = num_difat_secs.min(1024);
    while cur_difat < CFB_DIFSECT && difat_hops < max_difat_hops && fat_sids.len() < num_fat_secs {
        let Some(sec) = sector_slice(cur_difat) else {
            break;
        };
        let count = sector_size / 4 - 1;
        for i in 0..count {
            let sid = u32::from_le_bytes(sec[i * 4..i * 4 + 4].try_into().unwrap());
            if sid < CFB_DIFSECT && fat_sids.len() < num_fat_secs {
                fat_sids.push(sid);
            }
        }
        cur_difat = u32::from_le_bytes(sec[count * 4..count * 4 + 4].try_into().unwrap());
        difat_hops += 1;
    }

    // Build FAT table.
    let mut fat: Vec<u32> = Vec::with_capacity(fat_sids.len().saturating_mul(sector_size / 4).min(65536));
    for sid in fat_sids {
        let Some(sec) = sector_slice(sid) else {
            return Err(STG_E_INVALIDHEADER);
        };
        for chunk in sec.chunks_exact(4) {
            fat.push(u32::from_le_bytes(chunk.try_into().unwrap()));
        }
    }

    let read_chain = |start_sid: u32, max_bytes: Option<usize>| -> Vec<u8> {
        let mut out = Vec::new();
        let mut sid = start_sid;
        let mut visited = 0usize;
        let max_hops = fat.len().min(65536);
        while sid < CFB_DIFSECT && visited <= max_hops {
            let Some(sec) = sector_slice(sid) else {
                break;
            };
            out.extend_from_slice(sec);
            if let Some(lim) = max_bytes {
                if out.len() >= lim {
                    out.truncate(lim);
                    break;
                }
            }
            sid = fat.get(sid as usize).copied().unwrap_or(CFB_ENDOFCHAIN);
            visited += 1;
        }
        if let Some(lim) = max_bytes {
            out.truncate(lim);
        }
        out
    };

    // Parse directory entries.
    let dir_bytes = read_chain(first_dir_sec, None);
    let mut dir_entries: Vec<FlatDirEntry> = Vec::new();
    for rec in dir_bytes.chunks_exact(128) {
        let obj_type = rec[0x42];
        let name_len = u16::from_le_bytes([rec[0x40], rec[0x41]]) as usize;
        let chars = (name_len / 2).min(32);
        let mut units = Vec::with_capacity(chars);
        for i in 0..chars {
            let u = u16::from_le_bytes([rec[i * 2], rec[i * 2 + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        let name = String::from_utf16_lossy(&units);
        let left = u32::from_le_bytes(rec[0x44..0x48].try_into().unwrap());
        let right = u32::from_le_bytes(rec[0x48..0x4C].try_into().unwrap());
        let child = u32::from_le_bytes(rec[0x4C..0x50].try_into().unwrap());
        let clsid = Guid::from_bytes(rec[0x50..0x60].try_into().unwrap());
        let state_bits = u32::from_le_bytes(rec[0x60..0x64].try_into().unwrap());
        let ctime = u64::from_le_bytes(rec[0x64..0x6C].try_into().unwrap());
        let mtime = u64::from_le_bytes(rec[0x6C..0x74].try_into().unwrap());
        let start_sector = u32::from_le_bytes(rec[0x74..0x78].try_into().unwrap());
        let raw_size = u64::from_le_bytes(rec[0x78..0x80].try_into().unwrap());
        let size = if sector_shift == 9 { raw_size & 0xFFFF_FFFF } else { raw_size };

        dir_entries.push(FlatDirEntry {
            name,
            obj_type,
            left,
            right,
            child,
            clsid,
            state_bits,
            ctime,
            mtime,
            start_sector,
            size,
        });
    }

    if dir_entries.is_empty() || dir_entries[0].obj_type != 5 {
        return Err(STG_E_INVALIDHEADER);
    }

    // Read mini-stream & mini-FAT if present.
    let mini_stream = if dir_entries[0].size > 0 && dir_entries[0].start_sector < CFB_DIFSECT {
        read_chain(dir_entries[0].start_sector, Some(dir_entries[0].size as usize))
    } else {
        Vec::new()
    };
    let mut mini_fat: Vec<u32> = Vec::new();
    if first_minifat_sec < CFB_DIFSECT {
        let mf_bytes = read_chain(first_minifat_sec, None);
        for chunk in mf_bytes.chunks_exact(4) {
            mini_fat.push(u32::from_le_bytes(chunk.try_into().unwrap()));
        }
    }

    let read_mini_chain = |start_sid: u32, size: usize| -> Vec<u8> {
        let capped_size = size.min(mini_stream.len());
        let mut out = Vec::with_capacity(capped_size.min(65536));
        let mut sid = start_sid;
        let mut visited = 0usize;
        let max_hops = mini_fat.len().min(65536);
        while sid < CFB_DIFSECT && visited <= max_hops && out.len() < capped_size {
            let Some(off) = (sid as usize).checked_mul(mini_sector_size) else {
                break;
            };
            let Some(end) = off.checked_add(mini_sector_size) else {
                break;
            };
            let Some(chunk) = mini_stream.get(off..end) else {
                break;
            };
            out.extend_from_slice(chunk);
            sid = mini_fat.get(sid as usize).copied().unwrap_or(CFB_ENDOFCHAIN);
            visited += 1;
        }
        out.truncate(capped_size);
        out
    };

    fn collect_tree(
        entry_id: u32,
        dir_entries: &[FlatDirEntry],
        visited: &mut Vec<bool>,
        out: &mut Vec<usize>,
    ) {
        let idx = entry_id as usize;
        if entry_id == CFB_NOSTREAM || idx >= dir_entries.len() || visited[idx] {
            return;
        }
        visited[idx] = true;
        collect_tree(dir_entries[idx].left, dir_entries, visited, out);
        out.push(idx);
        collect_tree(dir_entries[idx].right, dir_entries, visited, out);
    }

    fn build_node(
        dir_idx: usize,
        dir_entries: &[FlatDirEntry],
        visited: &mut Vec<bool>,
        mini_cutoff: usize,
        read_chain: &dyn Fn(u32, Option<usize>) -> Vec<u8>,
        read_mini_chain: &dyn Fn(u32, usize) -> Vec<u8>,
    ) -> StorageNode {
        let e = &dir_entries[dir_idx];
        let mut node = StorageNode {
            clsid: e.clsid,
            state_bits: e.state_bits,
            ctime: e.ctime,
            mtime: e.mtime,
            atime: e.mtime,
            streams: BTreeMap::new(),
            substorages: BTreeMap::new(),
        };
        let mut child_indices = Vec::new();
        collect_tree(e.child, dir_entries, visited, &mut child_indices);
        for cidx in child_indices {
            let ce = &dir_entries[cidx];
            match ce.obj_type {
                1 => {
                    let sub = build_node(cidx, dir_entries, visited, mini_cutoff, read_chain, read_mini_chain);
                    node.substorages.insert(ce.name.clone(), sub);
                }
                2 => {
                    let sz = ce.size as usize;
                    let bytes = if sz == 0 {
                        Vec::new()
                    } else if sz < mini_cutoff {
                        read_mini_chain(ce.start_sector, sz)
                    } else {
                        read_chain(ce.start_sector, Some(sz))
                    };
                    node.streams.insert(
                        ce.name.clone(),
                        StreamEntry {
                            data: bytes,
                            ctime: ce.ctime,
                            mtime: ce.mtime,
                            atime: ce.mtime,
                        },
                    );
                }
                _ => {}
            }
        }
        node
    }

    let mut visited = vec![false; dir_entries.len()];
    visited[0] = true;
    Ok(build_node(
        0,
        &dir_entries,
        &mut visited,
        mini_cutoff,
        &read_chain,
        &read_mini_chain,
    ))
}

// ---------------------------------------------------------------------------
// Backing storage abstraction (Memory / File / ILockBytes)
// ---------------------------------------------------------------------------

struct LockBytesRef(usize);

impl LockBytesRef {
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for LockBytesRef {
    fn drop(&mut self) {
        let lb = self.as_ptr();
        if !lb.is_null() {
            unsafe {
                com_call_release(lb);
            }
        }
    }
}

#[derive(Clone)]
enum StorageBacking {
    Memory,
    File(PathBuf),
    LockBytes(Arc<LockBytesRef>),
}

struct RootStorageState {
    root: StorageNode,
    backing: StorageBacking,
}

impl RootStorageState {
    fn prepare_flush(&self) -> (StorageBacking, Option<Vec<u8>>) {
        match &self.backing {
            StorageBacking::Memory => (StorageBacking::Memory, None),
            StorageBacking::File(p) => (StorageBacking::File(p.clone()), Some(serialize_cfb(&self.root))),
            StorageBacking::LockBytes(lb) => {
                (StorageBacking::LockBytes(Arc::clone(lb)), Some(serialize_cfb(&self.root)))
            }
        }
    }
}

fn execute_flush(backing: StorageBacking, bytes: Option<Vec<u8>>) -> HRESULT {
    let Some(bytes) = bytes else {
        return S_OK;
    };
    match backing {
        StorageBacking::Memory => S_OK,
        StorageBacking::File(path) => match std::fs::write(path, &bytes) {
            Ok(()) => S_OK,
            Err(_) => STG_E_WRITEFAULT,
        },
        StorageBacking::LockBytes(lb_ref) => {
            let lb = lb_ref.as_ptr();
            if lb.is_null() {
                return STG_E_INVALIDPOINTER;
            }
            if bytes.len() > u32::MAX as usize {
                return STG_E_MEDIUMFULL;
            }
            unsafe {
                let mut written = 0u32;
                let hr = com_call_slot_raw(
                    lb,
                    4, // ILockBytes::WriteAt
                    &[0u64, bytes.as_ptr() as u64, bytes.len() as u64, &mut written as *mut u32 as u64],
                )
                .map(|v| v as HRESULT)
                .unwrap_or(E_FAIL);
                if hr < 0 {
                    return hr;
                }
                // Do not truncate the previous file after a partial write.
                // A successful Commit requires all three backing operations.
                if written as usize != bytes.len() {
                    return STG_E_WRITEFAULT;
                }
                let hr = com_call_slot(lb, 6, bytes.len() as u64, 0, 0); // SetSize
                if hr < 0 {
                    return hr;
                }
                com_call_slot(lb, 5, 0, 0, 0) // Flush
            }
        }
    }
}

fn flush_root(root_arc: &Arc<Mutex<RootStorageState>>) -> HRESULT {
    let (backing, bytes) = {
        let root = root_arc.lock().unwrap_or_else(|e| e.into_inner());
        root.prepare_flush()
    };
    execute_flush(backing, bytes)
}

// ---------------------------------------------------------------------------
// StorageStreamObj (`IStream` inside a Compound File storage)
// ---------------------------------------------------------------------------

struct StorageStreamInner {
    root: Arc<Mutex<RootStorageState>>,
    storage_path: Vec<String>,
    stream_name: String,
    pos: Mutex<u64>,
    grf_mode: u32,
}

type PStgStream = *mut ComObj<StorageStreamInner>;

unsafe extern "win64" fn stg_stm_qi(
    this: PStgStream,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISequentialStream, IID_IStream])
}

unsafe extern "win64" fn stg_stm_read(
    this: PStgStream,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
    let Some(node) = root.root.get_node(&inner.storage_path) else {
        return STG_E_FILENOTFOUND;
    };
    let Some(key) = node.find_stream_key(&inner.stream_name) else {
        return STG_E_FILENOTFOUND;
    };
    let data = &node.streams[&key].data;
    let off = (*pos as usize).min(data.len());
    let avail = (data.len() - off).min(cb as usize);
    if avail > 0 {
        std::ptr::copy_nonoverlapping(data.as_ptr().add(off), pv, avail);
        *pos += avail as u64;
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, avail as u32);
    }
    if avail < cb as usize { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn stg_stm_write(
    this: PStgStream,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.storage_path) else {
            return STG_E_FILENOTFOUND;
        };
        let Some(key) = node.find_stream_key(&inner.stream_name) else {
            return STG_E_FILENOTFOUND;
        };
        let entry = node.streams.get_mut(&key).unwrap();
        let off = *pos as usize;
        let Some(end) = off.checked_add(cb as usize) else {
            return STG_E_MEDIUMFULL;
        };
        if entry.data.len() < end {
            entry.data.resize(end, 0);
        }
        if cb > 0 {
            std::ptr::copy_nonoverlapping(pv, entry.data.as_mut_ptr().add(off), cb as usize);
            *pos += cb as u64;
        }
        entry.mtime = now_filetime();
    }
    let hr = flush_root(&inner.root);
    if hr < 0 {
        return hr;
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

unsafe extern "win64" fn stg_stm_seek(
    this: PStgStream,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = {
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        root.root
            .get_node(&inner.storage_path)
            .and_then(|n| n.find_stream_key(&inner.stream_name).map(|k| n.streams[&k].data.len() as u64))
            .unwrap_or(0)
    };
    let base: i128 = match dw_origin {
        STREAM_SEEK_SET => 0,
        STREAM_SEEK_CUR => *pos as i128,
        STREAM_SEEK_END => len as i128,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let target = base + dlib_move as i128;
    if target < 0 || target > u64::MAX as i128 {
        return STG_E_SEEKERROR;
    }
    *pos = target as u64;
    if !plib_new_pos.is_null() {
        std::ptr::write_unaligned(plib_new_pos, *pos);
    }
    S_OK
}

unsafe extern "win64" fn stg_stm_set_size(this: PStgStream, lib_new_size: u64) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.storage_path) else {
            return STG_E_FILENOTFOUND;
        };
        let Some(key) = node.find_stream_key(&inner.stream_name) else {
            return STG_E_FILENOTFOUND;
        };
        let entry = node.streams.get_mut(&key).unwrap();
        entry.data.resize(lib_new_size as usize, 0);
        entry.mtime = now_filetime();
    }
    flush_root(&inner.root)
}

unsafe extern "win64" fn stg_stm_copy_to(
    this: PStgStream,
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
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let chunk_data = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node(&inner.storage_path) else {
            return STG_E_FILENOTFOUND;
        };
        let Some(key) = node.find_stream_key(&inner.stream_name) else {
            return STG_E_FILENOTFOUND;
        };
        let data = &node.streams[&key].data;
        let off = (*pos as usize).min(data.len());
        let n = ((data.len() - off) as u64).min(cb) as usize;
        *pos += n as u64;
        data[off..off + n].to_vec()
    };
    // Call destination IStream::Write outside locks.
    let mut written = 0u32;
    let hr = if chunk_data.is_empty() {
        S_OK
    } else {
        com_call_slot(
            pstm,
            4,
            chunk_data.as_ptr() as u64,
            chunk_data.len() as u64,
            &mut written as *mut u32 as u64,
        )
    };
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, chunk_data.len() as u64);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, written as u64);
    }
    hr
}

unsafe extern "win64" fn stg_stm_commit(this: PStgStream, _flags: u32) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    flush_root(&ComObj::inner(this).root)
}

unsafe extern "win64" fn stg_stm_revert(_this: PStgStream) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stg_stm_lock_region(
    _this: PStgStream,
    _off: u64,
    _cb: u64,
    _ty: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn stg_stm_unlock_region(
    _this: PStgStream,
    _off: u64,
    _cb: u64,
    _ty: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn stg_stm_stat(
    this: PStgStream,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if grf_stat_flag != STATFLAG_DEFAULT && grf_stat_flag != STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    let inner = ComObj::inner(this);
    let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
    let Some(node) = root.root.get_node(&inner.storage_path) else {
        return STG_E_FILENOTFOUND;
    };
    let Some(key) = node.find_stream_key(&inner.stream_name) else {
        return STG_E_FILENOTFOUND;
    };
    let e = &node.streams[&key];
    let pwcs_name = if grf_stat_flag == STATFLAG_NONAME {
        std::ptr::null_mut()
    } else {
        alloc_cotask_wstr(&key)
    };
    let st = STATSTG {
        pwcs_name,
        ty: STGTY_STREAM,
        _pad0: 0,
        cb_size: e.data.len() as u64,
        mtime: FILETIME::from_u64(e.mtime),
        ctime: FILETIME::from_u64(e.ctime),
        atime: FILETIME::from_u64(e.atime),
        grf_mode: inner.grf_mode,
        grf_locks_supported: 0,
        clsid: Guid::ZERO,
        grf_state_bits: 0,
        reserved: 0,
    };
    std::ptr::write_unaligned(pstatstg, st);
    S_OK
}

unsafe extern "win64" fn stg_stm_clone(this: PStgStream, ppstm: *mut *mut c_void) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstm);
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let cur_pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let obj = ComObj::new(
        stg_stream_vtbl(),
        StorageStreamInner {
            root: Arc::clone(&inner.root),
            storage_path: inner.storage_path.clone(),
            stream_name: inner.stream_name.clone(),
            pos: Mutex::new(cur_pos),
            grf_mode: inner.grf_mode,
        },
    );
    std::ptr::write_unaligned(ppstm, obj as *mut c_void);
    S_OK
}

fn stg_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            stg_stm_qi as *const () as usize,
            com_add_ref::<StorageStreamInner> as *const () as usize,
            com_release::<StorageStreamInner> as *const () as usize,
            stg_stm_read as *const () as usize,
            stg_stm_write as *const () as usize,
            stg_stm_seek as *const () as usize,
            stg_stm_set_size as *const () as usize,
            stg_stm_copy_to as *const () as usize,
            stg_stm_commit as *const () as usize,
            stg_stm_revert as *const () as usize,
            stg_stm_lock_region as *const () as usize,
            stg_stm_unlock_region as *const () as usize,
            stg_stm_stat as *const () as usize,
            stg_stm_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumSTATSTG (7 slots: IUnknown + Next, Skip, Reset, Clone)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StatItem {
    name: String,
    ty: u32,
    cb_size: u64,
    mtime: u64,
    ctime: u64,
    atime: u64,
    clsid: Guid,
    state_bits: u32,
}

struct EnumStatStgInner {
    items: Vec<StatItem>,
    index: Mutex<usize>,
}

type PEnumStatStg = *mut ComObj<EnumStatStgInner>;

unsafe extern "win64" fn enum_stat_qi(
    this: PEnumStatStg,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumSTATSTG])
}

unsafe extern "win64" fn enum_stat_next(
    this: PEnumStatStg,
    celt: u32,
    rgelt: *mut STATSTG,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, 0);
    }
    if this.is_null() || (celt > 0 && rgelt.is_null()) {
        return STG_E_INVALIDPOINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return STG_E_INVALIDPARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *idx < inner.items.len() {
        let item = &inner.items[*idx];
        let st = STATSTG {
            pwcs_name: alloc_cotask_wstr(&item.name),
            ty: item.ty,
            _pad0: 0,
            cb_size: item.cb_size,
            mtime: FILETIME::from_u64(item.mtime),
            ctime: FILETIME::from_u64(item.ctime),
            atime: FILETIME::from_u64(item.atime),
            grf_mode: 0,
            grf_locks_supported: 0,
            clsid: item.clsid,
            grf_state_bits: item.state_bits,
            reserved: 0,
        };
        std::ptr::write_unaligned(rgelt.add(fetched as usize), st);
        *idx += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_stat_skip(this: PEnumStatStg, celt: u32) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let target = (*idx).saturating_add(celt as usize);
    if target <= inner.items.len() {
        *idx = target;
        S_OK
    } else {
        *idx = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_stat_reset(this: PEnumStatStg) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let mut idx = ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner());
    *idx = 0;
    S_OK
}

unsafe extern "win64" fn enum_stat_clone(
    this: PEnumStatStg,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let idx = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let obj = ComObj::new(
        enum_stat_vtbl(),
        EnumStatStgInner {
            items: inner.items.clone(),
            index: Mutex::new(idx),
        },
    );
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

fn enum_stat_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_stat_qi as *const () as usize,
            com_add_ref::<EnumStatStgInner> as *const () as usize,
            com_release::<EnumStatStgInner> as *const () as usize,
            enum_stat_next as *const () as usize,
            enum_stat_skip as *const () as usize,
            enum_stat_reset as *const () as usize,
            enum_stat_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IPropertyStorage (15 slots) + IPropertySetStorage (7 slots)
// ---------------------------------------------------------------------------

struct OwnedPropVariant([u8; 24]);

unsafe impl Send for OwnedPropVariant {}
unsafe impl Sync for OwnedPropVariant {}

impl Drop for OwnedPropVariant {
    fn drop(&mut self) {
        unsafe {
            let _ = ole32::PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

struct PropertyStorageState {
    fmtid: Guid,
    clsid: Guid,
    grf_flags: u32,
    ctime: u64,
    mtime: u64,
    atime: u64,
    props: BTreeMap<u32, Arc<OwnedPropVariant>>,
    names: BTreeMap<u32, String>,
}

struct PropertyStorageInner {
    state: Mutex<PropertyStorageState>,
}

type PPropStg = *mut ComObj<PropertyStorageInner>;

enum ResolvedPropSpec {
    PropId(u32),
    Name(String),
    Unknown,
}

unsafe fn read_prop_specs(cpspec: u32, rgpspec: *const PROPSPEC) -> Vec<ResolvedPropSpec> {
    let mut specs = Vec::with_capacity((cpspec as usize).min(4096));
    for i in 0..cpspec as usize {
        let spec = std::ptr::read_unaligned(rgpspec.add(i));
        let resolved = match spec.ul_kind {
            PRSPEC_PROPID => ResolvedPropSpec::PropId(spec.union_val as u32),
            PRSPEC_LPWSTR => {
                let p = spec.union_val as *const u16;
                if p.is_null() {
                    ResolvedPropSpec::Unknown
                } else {
                    ResolvedPropSpec::Name(read_wide_z(p, DEFAULT_MAX_STR_LEN))
                }
            }
            _ => ResolvedPropSpec::Unknown,
        };
        specs.push(resolved);
    }
    specs
}

unsafe extern "win64" fn propstg_qi(
    this: PPropStg,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertyStorage])
}

unsafe extern "win64" fn propstg_read_multiple(
    this: PPropStg,
    cpspec: u32,
    rgpspec: *const PROPSPEC,
    rgpropvar: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if cpspec == 0 {
        return S_FALSE;
    }
    if rgpspec.is_null() || rgpropvar.is_null() {
        return E_INVALIDARG;
    }
    let specs = read_prop_specs(cpspec, rgpspec);
    let snapshot: Vec<Option<Arc<OwnedPropVariant>>> = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        specs
            .iter()
            .map(|spec| {
                let pid = match spec {
                    ResolvedPropSpec::PropId(id) => Some(*id),
                    ResolvedPropSpec::Name(name) => st
                        .names
                        .iter()
                        .find(|(_, v)| v.eq_ignore_ascii_case(name))
                        .map(|(&k, _)| k),
                    ResolvedPropSpec::Unknown => None,
                };
                pid.and_then(|id| st.props.get(&id).map(Arc::clone))
            })
            .collect()
    };
    let mut found_any = false;
    for (i, item) in snapshot.iter().enumerate() {
        let dst = rgpropvar.add(i * 24);
        std::ptr::write_bytes(dst, 0, 24);
        if let Some(src) = item {
            let hr = ole32::PropVariantCopy(dst, src.0.as_ptr());
            if hr < 0 {
                // Clean up already-populated outputs on error.
                for j in 0..i {
                    let _ = ole32::PropVariantClear(rgpropvar.add(j * 24));
                }
                return hr;
            }
            found_any = true;
        }
    }
    if found_any { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn propstg_write_multiple(
    this: PPropStg,
    cpspec: u32,
    rgpspec: *const PROPSPEC,
    rgpropvar: *const u8,
    propid_name_first: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if cpspec == 0 {
        return S_OK;
    }
    if rgpspec.is_null() || rgpropvar.is_null() {
        return E_INVALIDARG;
    }
    let specs = read_prop_specs(cpspec, rgpspec);
    for spec in &specs {
        if matches!(spec, ResolvedPropSpec::Unknown) {
            return STG_E_INVALIDPARAMETER;
        }
    }
    // Copy all incoming PROPVARIANTs outside the mutex so guest AddRef/Release never run under lock.
    let mut copies: Vec<Option<Arc<OwnedPropVariant>>> = Vec::with_capacity(specs.len());
    for i in 0..specs.len() {
        let mut raw = [0u8; 24];
        let hr = ole32::PropVariantCopy(raw.as_mut_ptr(), rgpropvar.add(i * 24));
        if hr < 0 {
            return hr;
        }
        copies.push(Some(Arc::new(OwnedPropVariant(raw))));
    }

    let mut displaced: Vec<Arc<OwnedPropVariant>> = Vec::new();
    let res = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next_id = propid_name_first.max(2);
        let mut status = S_OK;
        for (spec, slot) in specs.into_iter().zip(copies.iter_mut()) {
            let pid = match spec {
                ResolvedPropSpec::PropId(id) => id,
                ResolvedPropSpec::Name(name) => {
                    if let Some((&k, _)) = st.names.iter().find(|(_, v)| v.eq_ignore_ascii_case(&name)) {
                        k
                    } else {
                        let mut found = None;
                        let mut cand = next_id;
                        loop {
                            if !st.names.contains_key(&cand) && !st.props.contains_key(&cand) {
                                found = Some(cand);
                                break;
                            }
                            let Some(next) = cand.checked_add(1) else {
                                break;
                            };
                            cand = next;
                        }
                        let Some(id) = found else {
                            status = STG_E_MEDIUMFULL;
                            break;
                        };
                        st.names.insert(id, name);
                        next_id = id.checked_add(1).unwrap_or(u32::MAX);
                        id
                    }
                }
                ResolvedPropSpec::Unknown => {
                    status = STG_E_INVALIDPARAMETER;
                    break;
                }
            };
            if let Some(val) = slot.take() {
                if let Some(old) = st.props.insert(pid, val) {
                    displaced.push(old);
                }
            }
        }
        if status == S_OK {
            st.mtime = now_filetime();
        }
        status
    };
    // Drop displaced and any unconsumed copies strictly outside mutex.
    drop(displaced);
    drop(copies);
    res
}

unsafe extern "win64" fn propstg_delete_multiple(
    this: PPropStg,
    cpspec: u32,
    rgpspec: *const PROPSPEC,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if cpspec == 0 {
        return S_OK;
    }
    if rgpspec.is_null() {
        return E_INVALIDARG;
    }
    let specs = read_prop_specs(cpspec, rgpspec);
    let mut removed: Vec<Arc<OwnedPropVariant>> = Vec::new();
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        for spec in &specs {
            let pid = match spec {
                ResolvedPropSpec::PropId(id) => Some(*id),
                ResolvedPropSpec::Name(name) => st
                    .names
                    .iter()
                    .find(|(_, v)| v.eq_ignore_ascii_case(name))
                    .map(|(&k, _)| k),
                ResolvedPropSpec::Unknown => None,
            };
            if let Some(id) = pid {
                if let Some(old) = st.props.remove(&id) {
                    removed.push(old);
                }
            }
        }
        st.mtime = now_filetime();
    }
    drop(removed);
    S_OK
}

unsafe extern "win64" fn propstg_read_property_names(
    this: PPropStg,
    cpropid: u32,
    rgpropid: *const u32,
    rglpwstr: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || (cpropid > 0 && (rgpropid.is_null() || rglpwstr.is_null())) {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut any = false;
    for i in 0..cpropid as usize {
        let id = std::ptr::read_unaligned(rgpropid.add(i));
        if let Some(name) = st.names.get(&id) {
            std::ptr::write_unaligned(rglpwstr.add(i), alloc_cotask_wstr(name));
            any = true;
        } else {
            std::ptr::write_unaligned(rglpwstr.add(i), std::ptr::null_mut());
        }
    }
    if any { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn propstg_write_property_names(
    this: PPropStg,
    cpropid: u32,
    rgpropid: *const u32,
    rglpwstr: *const *const u16,
) -> HRESULT {
    if this.is_null() || (cpropid > 0 && (rgpropid.is_null() || rglpwstr.is_null())) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..cpropid as usize {
        let id = std::ptr::read_unaligned(rgpropid.add(i));
        let p = std::ptr::read_unaligned(rglpwstr.add(i));
        if !p.is_null() {
            st.names.insert(id, read_wide_z(p, DEFAULT_MAX_STR_LEN));
        }
    }
    S_OK
}

unsafe extern "win64" fn propstg_delete_property_names(
    this: PPropStg,
    cpropid: u32,
    rgpropid: *const u32,
) -> HRESULT {
    if this.is_null() || (cpropid > 0 && rgpropid.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..cpropid as usize {
        let id = std::ptr::read_unaligned(rgpropid.add(i));
        st.names.remove(&id);
    }
    S_OK
}

unsafe extern "win64" fn propstg_commit(_this: PPropStg, _grf_commit_flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn propstg_revert(_this: PPropStg) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn propstg_enum(_this: PPropStg, ppenum: *mut *mut c_void) -> HRESULT {
    write_null_out(ppenum);
    E_NOTIMPL
}

unsafe extern "win64" fn propstg_set_times(
    this: PPropStg,
    pctime: *const FILETIME,
    patime: *const FILETIME,
    pmtime: *const FILETIME,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !pctime.is_null() {
        st.ctime = std::ptr::read_unaligned(pctime).to_u64();
    }
    if !patime.is_null() {
        st.atime = std::ptr::read_unaligned(patime).to_u64();
    }
    if !pmtime.is_null() {
        st.mtime = std::ptr::read_unaligned(pmtime).to_u64();
    }
    S_OK
}

unsafe extern "win64" fn propstg_set_class(this: PPropStg, clsid: *const Guid) -> HRESULT {
    if this.is_null() || clsid.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.clsid = std::ptr::read_unaligned(clsid);
    S_OK
}

unsafe extern "win64" fn propstg_stat(
    this: PPropStg,
    pstatpsstg: *mut STATPROPSETSTG,
) -> HRESULT {
    if this.is_null() || pstatpsstg.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let out = STATPROPSETSTG {
        fmtid: st.fmtid,
        clsid: st.clsid,
        grf_flags: st.grf_flags,
        mtime: FILETIME::from_u64(st.mtime),
        ctime: FILETIME::from_u64(st.ctime),
        atime: FILETIME::from_u64(st.atime),
        dw_os_version: 0x0002_000A, // Win32
    };
    std::ptr::write_unaligned(pstatpsstg, out);
    S_OK
}

fn prop_storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            propstg_qi as *const () as usize,
            com_add_ref::<PropertyStorageInner> as *const () as usize,
            com_release::<PropertyStorageInner> as *const () as usize,
            propstg_read_multiple as *const () as usize,
            propstg_write_multiple as *const () as usize,
            propstg_delete_multiple as *const () as usize,
            propstg_read_property_names as *const () as usize,
            propstg_write_property_names as *const () as usize,
            propstg_delete_property_names as *const () as usize,
            propstg_commit as *const () as usize,
            propstg_revert as *const () as usize,
            propstg_enum as *const () as usize,
            propstg_set_times as *const () as usize,
            propstg_set_class as *const () as usize,
            propstg_stat as *const () as usize,
        ]
    })
}

fn create_prop_storage_obj(fmtid: Guid, clsid: Guid, grf_flags: u32) -> *mut c_void {
    let now = now_filetime();
    ComObj::new(
        prop_storage_vtbl(),
        PropertyStorageInner {
            state: Mutex::new(PropertyStorageState {
                fmtid,
                clsid,
                grf_flags,
                ctime: now,
                mtime: now,
                atime: now,
                props: BTreeMap::new(),
                names: BTreeMap::new(),
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IPropertySetStorage tear-off backed by a StorageObj
// ---------------------------------------------------------------------------

struct PropertySetStorageInner {
    root: Arc<Mutex<RootStorageState>>,
    path: Vec<String>,
    sets: Mutex<BTreeMap<[u8; 16], *mut ComObj<PropertyStorageInner>>>,
}

unsafe impl Send for PropertySetStorageInner {}

impl Drop for PropertySetStorageInner {
    fn drop(&mut self) {
        let map = std::mem::take(&mut *self.sets.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, ptr) in map {
            unsafe {
                ComObj::release(ptr);
            }
        }
    }
}

type PPropSetStg = *mut ComObj<PropertySetStorageInner>;

unsafe extern "win64" fn propset_qi(
    this: PPropSetStg,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertySetStorage])
}

unsafe extern "win64" fn propset_create(
    this: PPropSetStg,
    rfmtid: *const Guid,
    pclsid: *const Guid,
    grf_flags: u32,
    _grf_mode: u32,
    ppprstg: *mut *mut c_void,
) -> HRESULT {
    if ppprstg.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppprstg);
    let Some(fmtid) = read_guid(rfmtid) else {
        return E_INVALIDARG;
    };
    let clsid = read_guid(pclsid).unwrap_or(Guid::ZERO);
    let inner = ComObj::inner(this);
    let key = fmtid.to_bytes();
    let obj = create_prop_storage_obj(fmtid, clsid, grf_flags) as *mut ComObj<PropertyStorageInner>;
    let old = {
        let mut sets = inner.sets.lock().unwrap_or_else(|e| e.into_inner());
        ComObj::add_ref(obj); // ref for map
        sets.insert(key, obj)
    };
    if let Some(prev) = old {
        ComObj::release(prev);
    }
    // Also ensure corresponding property stream exists in storage node.
    let mut need_flush = false;
    if let Ok(mut root) = inner.root.lock() {
        if let Some(node) = root.root.get_node_mut(&inner.path) {
            let mut wbuf = [0u16; 64];
            if FmtIdToPropStgName(&fmtid, wbuf.as_mut_ptr()) == S_OK {
                let sname = read_wide_z(wbuf.as_ptr(), 64);
                let now = now_filetime();
                node.streams.entry(sname).or_insert(StreamEntry {
                    data: Vec::new(),
                    ctime: now,
                    mtime: now,
                    atime: now,
                });
                need_flush = true;
            }
        }
    }
    if need_flush {
        let _ = flush_root(&inner.root);
    }
    std::ptr::write_unaligned(ppprstg, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn propset_open(
    this: PPropSetStg,
    rfmtid: *const Guid,
    _grf_mode: u32,
    ppprstg: *mut *mut c_void,
) -> HRESULT {
    if ppprstg.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppprstg);
    let Some(fmtid) = read_guid(rfmtid) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    let key = fmtid.to_bytes();
    let found = {
        let sets = inner.sets.lock().unwrap_or_else(|e| e.into_inner());
        let ptr = sets.get(&key).copied();
        if let Some(obj) = ptr {
            // Atomic refcount bump on our native ComObj while holding the lock prevents
            // a concurrent propset_delete/propset_create from freeing `obj` before add_ref.
            ComObj::add_ref(obj);
        }
        ptr
    };
    if let Some(obj) = found {
        std::ptr::write_unaligned(ppprstg, obj as *mut c_void);
        S_OK
    } else {
        STG_E_FILENOTFOUND
    }
}

unsafe extern "win64" fn propset_delete(this: PPropSetStg, rfmtid: *const Guid) -> HRESULT {
    let Some(fmtid) = read_guid(rfmtid) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    let old = {
        let mut sets = inner.sets.lock().unwrap_or_else(|e| e.into_inner());
        sets.remove(&fmtid.to_bytes())
    };
    if let Some(prev) = old {
        ComObj::release(prev);
        S_OK
    } else {
        STG_E_FILENOTFOUND
    }
}

unsafe extern "win64" fn propset_enum(_this: PPropSetStg, ppenum: *mut *mut c_void) -> HRESULT {
    write_null_out(ppenum);
    E_NOTIMPL
}

fn propset_storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            propset_qi as *const () as usize,
            com_add_ref::<PropertySetStorageInner> as *const () as usize,
            com_release::<PropertySetStorageInner> as *const () as usize,
            propset_create as *const () as usize,
            propset_open as *const () as usize,
            propset_delete as *const () as usize,
            propset_enum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IStorage (18 slots: IUnknown + 15 IStorage methods)
// ---------------------------------------------------------------------------

struct StorageInner {
    root: Arc<Mutex<RootStorageState>>,
    path: Vec<String>,
    display_name: String,
    grf_mode: u32,
}

type PStorage = *mut ComObj<StorageInner>;

unsafe extern "win64" fn stg_qi(
    this: PStorage,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IStorage {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IPropertySetStorage {
        let inner = ComObj::inner(this);
        let obj = ComObj::new(
            propset_storage_vtbl(),
            PropertySetStorageInner {
                root: Arc::clone(&inner.root),
                path: inner.path.clone(),
                sets: Mutex::new(BTreeMap::new()),
            },
        );
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    crate::com::warn_qi_failed_once("coml2::IStorage", &iid);
    E_NOINTERFACE
}

unsafe extern "win64" fn stg_create_stream(
    this: PStorage,
    pwcs_name: LPCWSTR,
    grf_mode: u32,
    reserved1: u32,
    reserved2: u32,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstm);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved1 != 0 || reserved2 != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let name = read_wide_z(pwcs_name, 64);
    if !valid_element_name(&name) {
        return STG_E_INVALIDNAME;
    }
    let inner = ComObj::inner(this);
    {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        if node.find_substorage_key(&name).is_some() {
            return STG_E_FILEALREADYEXISTS;
        }
        if let Some(existing) = node.find_stream_key(&name) {
            if (grf_mode & STGM_CREATE) == 0 {
                return STG_E_FILEALREADYEXISTS;
            }
            node.streams.remove(&existing);
        }
        let now = now_filetime();
        node.streams.insert(
            name.clone(),
            StreamEntry {
                data: Vec::new(),
                ctime: now,
                mtime: now,
                atime: now,
            },
        );
    }
    // A backing callback may release its last IStorage reference.
    let root = Arc::clone(&inner.root);
    let storage_path = inner.path.clone();
    let hr = flush_root(&root);
    if hr < 0 {
        return hr;
    }
    let stm = ComObj::new(
        stg_stream_vtbl(),
        StorageStreamInner {
            root,
            storage_path,
            stream_name: name,
            pos: Mutex::new(0),
            grf_mode,
        },
    );
    std::ptr::write_unaligned(ppstm, stm as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stg_open_stream(
    this: PStorage,
    pwcs_name: LPCWSTR,
    reserved1: *mut c_void,
    grf_mode: u32,
    reserved2: u32,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstm);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if !reserved1.is_null() || reserved2 != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let name = read_wide_z(pwcs_name, 64);
    let inner = ComObj::inner(this);
    let actual_name = {
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        match node.find_stream_key(&name) {
            Some(k) => k,
            None => return STG_E_FILENOTFOUND,
        }
    };
    let stm = ComObj::new(
        stg_stream_vtbl(),
        StorageStreamInner {
            root: Arc::clone(&inner.root),
            storage_path: inner.path.clone(),
            stream_name: actual_name,
            pos: Mutex::new(0),
            grf_mode,
        },
    );
    std::ptr::write_unaligned(ppstm, stm as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stg_create_storage(
    this: PStorage,
    pwcs_name: LPCWSTR,
    grf_mode: u32,
    reserved1: u32,
    reserved2: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    if ppstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved1 != 0 || reserved2 != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let name = read_wide_z(pwcs_name, 64);
    if !valid_element_name(&name) {
        return STG_E_INVALIDNAME;
    }
    let inner = ComObj::inner(this);
    {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        if node.find_stream_key(&name).is_some() {
            return STG_E_FILEALREADYEXISTS;
        }
        if let Some(existing) = node.find_substorage_key(&name) {
            if (grf_mode & STGM_CREATE) == 0 {
                return STG_E_FILEALREADYEXISTS;
            }
            node.substorages.remove(&existing);
        }
        node.substorages.insert(name.clone(), StorageNode::new());
    }
    let root = Arc::clone(&inner.root);
    let mut sub_path = inner.path.clone();
    let hr = flush_root(&root);
    if hr < 0 {
        return hr;
    }
    sub_path.push(name.clone());
    let sub = ComObj::new(
        storage_vtbl(),
        StorageInner {
            root,
            path: sub_path,
            display_name: name,
            grf_mode,
        },
    );
    std::ptr::write_unaligned(ppstg, sub as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stg_open_storage(
    this: PStorage,
    pwcs_name: LPCWSTR,
    _pstg_priority: *mut c_void,
    grf_mode: u32,
    _snb_exclude: *const *const u16,
    reserved: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    if ppstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let name = read_wide_z(pwcs_name, 64);
    let inner = ComObj::inner(this);
    let actual_name = {
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        match node.find_substorage_key(&name) {
            Some(k) => k,
            None => return STG_E_FILENOTFOUND,
        }
    };
    let mut sub_path = inner.path.clone();
    sub_path.push(actual_name.clone());
    let sub = ComObj::new(
        storage_vtbl(),
        StorageInner {
            root: Arc::clone(&inner.root),
            path: sub_path,
            display_name: actual_name,
            grf_mode,
        },
    );
    std::ptr::write_unaligned(ppstg, sub as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stg_copy_to(
    this: PStorage,
    _ciid_exclude: u32,
    _rgiid_exclude: *const Guid,
    _snb_exclude: *const *const u16,
    pstg_dest: *mut c_void,
) -> HRESULT {
    if this.is_null() || pstg_dest.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let snapshot = {
        let inner = ComObj::inner(this);
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        match root.root.get_node(&inner.path) {
            Some(n) => n.clone(),
            None => return STG_E_PATHNOTFOUND,
        }
    };
    // If destination is also one of our native storages, copy directly.
    if let Some(dst) = com_from_iface::<StorageInner>(pstg_dest, storage_vtbl()) {
        let copied = {
            let mut dst_root = dst.inner.root.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dst_node) = dst_root.root.get_node_mut(&dst.inner.path) {
                dst_node.clsid = snapshot.clsid;
                dst_node.state_bits = snapshot.state_bits;
                for (k, v) in snapshot.streams {
                    dst_node.streams.insert(k, v);
                }
                for (k, v) in snapshot.substorages {
                    dst_node.substorages.insert(k, v);
                }
                true
            } else {
                false
            }
        };
        if copied {
            return flush_root(&dst.inner.root);
        }
        return STG_E_PATHNOTFOUND;
    }
    // Generic fallback via COM vtable calls on pstg_dest (outside all locks).
    let _ = com_call_slot(pstg_dest, 15, &snapshot.clsid as *const Guid as u64, 0, 0);
    for (name, st) in &snapshot.streams {
        let wname: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut stm: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot_raw(
            pstg_dest,
            3, // CreateStream
            &[
                wname.as_ptr() as u64,
                (STGM_READWRITE | STGM_CREATE | STGM_SHARE_EXCLUSIVE) as u64,
                0,
                0,
                &mut stm as *mut *mut c_void as u64,
            ],
        )
        .map(|v| v as HRESULT)
        .unwrap_or(E_FAIL);
        if hr >= 0 && !stm.is_null() {
            if !st.data.is_empty() {
                let mut written = 0u32;
                let _ = com_call_slot(
                    stm,
                    4,
                    st.data.as_ptr() as u64,
                    st.data.len() as u64,
                    &mut written as *mut u32 as u64,
                );
            }
            com_call_release(stm);
        }
    }
    S_OK
}

unsafe extern "win64" fn stg_move_element_to(
    this: PStorage,
    pwcs_name: LPCWSTR,
    pstg_dest: *mut c_void,
    pwcs_new_name: LPCWSTR,
    grf_flags: u32,
) -> HRESULT {
    if this.is_null() || pwcs_name.is_null() || pstg_dest.is_null() || pwcs_new_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let old_name = read_wide_z(pwcs_name, 64);
    let new_name = read_wide_z(pwcs_new_name, 64);
    if !valid_element_name(&new_name) {
        return STG_E_INVALIDNAME;
    }
    let is_copy = grf_flags == 1; // STGMOVE_COPY
    let inner = ComObj::inner(this);
    let Some(dst) = com_from_iface::<StorageInner>(pstg_dest, storage_vtbl()) else {
        return E_NOTIMPL;
    };
    let same_root = Arc::ptr_eq(&inner.root, &dst.inner.root);
    if same_root {
        let res = {
            let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
            let removed_stream = {
                let Some(src) = root.root.get_node_mut(&inner.path) else {
                    return STG_E_PATHNOTFOUND;
                };
                if let Some(k) = src.find_stream_key(&old_name) {
                    if is_copy { Some(src.streams[&k].clone()) } else { src.streams.remove(&k) }
                } else {
                    None
                }
            };
            if let Some(st) = removed_stream {
                let Some(dnode) = root.root.get_node_mut(&dst.inner.path) else {
                    return STG_E_PATHNOTFOUND;
                };
                dnode.streams.insert(new_name, st);
                S_OK
            } else {
                let removed_sub = {
                    let Some(src) = root.root.get_node_mut(&inner.path) else {
                        return STG_E_PATHNOTFOUND;
                    };
                    if let Some(k) = src.find_substorage_key(&old_name) {
                        if is_copy { Some(src.substorages[&k].clone()) } else { src.substorages.remove(&k) }
                    } else {
                        None
                    }
                };
                if let Some(sub) = removed_sub {
                    let Some(dnode) = root.root.get_node_mut(&dst.inner.path) else {
                        return STG_E_PATHNOTFOUND;
                    };
                    dnode.substorages.insert(new_name, sub);
                    S_OK
                } else {
                    STG_E_FILENOTFOUND
                }
            }
        };
        if res == S_OK { flush_root(&inner.root) } else { res }
    } else {
        let extracted = {
            let mut src_root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
            let Some(src) = src_root.root.get_node_mut(&inner.path) else {
                return STG_E_PATHNOTFOUND;
            };
            if let Some(k) = src.find_stream_key(&old_name) {
                let s = if is_copy { src.streams[&k].clone() } else { src.streams.remove(&k).unwrap() };
                Ok((Some(s), None))
            } else if let Some(k) = src.find_substorage_key(&old_name) {
                let s = if is_copy { src.substorages[&k].clone() } else { src.substorages.remove(&k).unwrap() };
                Ok((None, Some(s)))
            } else {
                Err(STG_E_FILENOTFOUND)
            }
        };
        if extracted.is_ok() && !is_copy {
            let _ = flush_root(&inner.root);
        }
        match extracted {
            Ok((Some(st), None)) => {
                {
                    let mut dst_root = dst.inner.root.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(dnode) = dst_root.root.get_node_mut(&dst.inner.path) else {
                        return STG_E_PATHNOTFOUND;
                    };
                    dnode.streams.insert(new_name, st);
                }
                flush_root(&dst.inner.root)
            }
            Ok((None, Some(sub))) => {
                {
                    let mut dst_root = dst.inner.root.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(dnode) = dst_root.root.get_node_mut(&dst.inner.path) else {
                        return STG_E_PATHNOTFOUND;
                    };
                    dnode.substorages.insert(new_name, sub);
                }
                flush_root(&dst.inner.root)
            }
            Err(hr) => hr,
            _ => STG_E_FILENOTFOUND,
        }
    }
}

unsafe extern "win64" fn stg_commit(this: PStorage, _grf_commit_flags: u32) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    flush_root(&ComObj::inner(this).root)
}

unsafe extern "win64" fn stg_revert(_this: PStorage) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stg_enum_elements(
    this: PStorage,
    reserved1: u32,
    reserved2: *mut c_void,
    reserved3: u32,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved1 != 0 || !reserved2.is_null() || reserved3 != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let inner = ComObj::inner(this);
    let items = {
        let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        let mut out = Vec::new();
        for (name, sub) in &node.substorages {
            out.push(StatItem {
                name: name.clone(),
                ty: STGTY_STORAGE,
                cb_size: 0,
                mtime: sub.mtime,
                ctime: sub.ctime,
                atime: sub.atime,
                clsid: sub.clsid,
                state_bits: sub.state_bits,
            });
        }
        for (name, st) in &node.streams {
            out.push(StatItem {
                name: name.clone(),
                ty: STGTY_STREAM,
                cb_size: st.data.len() as u64,
                mtime: st.mtime,
                ctime: st.ctime,
                atime: st.atime,
                clsid: Guid::ZERO,
                state_bits: 0,
            });
        }
        out
    };
    let obj = ComObj::new(enum_stat_vtbl(), EnumStatStgInner { items, index: Mutex::new(0) });
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stg_destroy_element(this: PStorage, pwcs_name: LPCWSTR) -> HRESULT {
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let name = read_wide_z(pwcs_name, 64);
    let inner = ComObj::inner(this);
    let removed = {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        if let Some(k) = node.find_stream_key(&name) {
            node.streams.remove(&k);
            true
        } else if let Some(k) = node.find_substorage_key(&name) {
            node.substorages.remove(&k);
            true
        } else {
            false
        }
    };
    if removed { flush_root(&inner.root) } else { STG_E_FILENOTFOUND }
}

unsafe extern "win64" fn stg_rename_element(
    this: PStorage,
    pwcs_old_name: LPCWSTR,
    pwcs_new_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || pwcs_old_name.is_null() || pwcs_new_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let old_name = read_wide_z(pwcs_old_name, 64);
    let new_name = read_wide_z(pwcs_new_name, 64);
    if !valid_element_name(&new_name) {
        return STG_E_INVALIDNAME;
    }
    let inner = ComObj::inner(this);
    let renamed = {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        if node.find_stream_key(&new_name).is_some() || node.find_substorage_key(&new_name).is_some() {
            return STG_E_FILEALREADYEXISTS;
        }
        if let Some(k) = node.find_stream_key(&old_name) {
            let v = node.streams.remove(&k).unwrap();
            node.streams.insert(new_name, v);
            true
        } else if let Some(k) = node.find_substorage_key(&old_name) {
            let v = node.substorages.remove(&k).unwrap();
            node.substorages.insert(new_name, v);
            true
        } else {
            false
        }
    };
    if renamed { flush_root(&inner.root) } else { STG_E_FILENOTFOUND }
}

unsafe extern "win64" fn stg_set_element_times(
    this: PStorage,
    pwcs_name: LPCWSTR,
    pctime: *const FILETIME,
    patime: *const FILETIME,
    pmtime: *const FILETIME,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let updated = {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        if pwcs_name.is_null() {
            if !pctime.is_null() {
                node.ctime = std::ptr::read_unaligned(pctime).to_u64();
            }
            if !patime.is_null() {
                node.atime = std::ptr::read_unaligned(patime).to_u64();
            }
            if !pmtime.is_null() {
                node.mtime = std::ptr::read_unaligned(pmtime).to_u64();
            }
            true
        } else {
            let name = read_wide_z(pwcs_name, 64);
            if let Some(k) = node.find_stream_key(&name) {
                let st = node.streams.get_mut(&k).unwrap();
                if !pctime.is_null() {
                    st.ctime = std::ptr::read_unaligned(pctime).to_u64();
                }
                if !patime.is_null() {
                    st.atime = std::ptr::read_unaligned(patime).to_u64();
                }
                if !pmtime.is_null() {
                    st.mtime = std::ptr::read_unaligned(pmtime).to_u64();
                }
                true
            } else if let Some(k) = node.find_substorage_key(&name) {
                let sub = node.substorages.get_mut(&k).unwrap();
                if !pctime.is_null() {
                    sub.ctime = std::ptr::read_unaligned(pctime).to_u64();
                }
                if !patime.is_null() {
                    sub.atime = std::ptr::read_unaligned(patime).to_u64();
                }
                if !pmtime.is_null() {
                    sub.mtime = std::ptr::read_unaligned(pmtime).to_u64();
                }
                true
            } else {
                false
            }
        }
    };
    if updated { flush_root(&inner.root) } else { STG_E_FILENOTFOUND }
}

unsafe extern "win64" fn stg_set_class(this: PStorage, clsid: *const Guid) -> HRESULT {
    if this.is_null() || clsid.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let g = std::ptr::read_unaligned(clsid);
    let inner = ComObj::inner(this);
    {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        node.clsid = g;
    }
    flush_root(&inner.root)
}

unsafe extern "win64" fn stg_set_state_bits(
    this: PStorage,
    grf_state_bits: u32,
    grf_mask: u32,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    {
        let mut root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = root.root.get_node_mut(&inner.path) else {
            return STG_E_PATHNOTFOUND;
        };
        node.state_bits = (node.state_bits & !grf_mask) | (grf_state_bits & grf_mask);
    }
    flush_root(&inner.root)
}

unsafe extern "win64" fn stg_stat(
    this: PStorage,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if grf_stat_flag != STATFLAG_DEFAULT && grf_stat_flag != STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    let inner = ComObj::inner(this);
    let root = inner.root.lock().unwrap_or_else(|e| e.into_inner());
    let Some(node) = root.root.get_node(&inner.path) else {
        return STG_E_PATHNOTFOUND;
    };
    let pwcs_name = if grf_stat_flag == STATFLAG_NONAME {
        std::ptr::null_mut()
    } else {
        alloc_cotask_wstr(&inner.display_name)
    };
    let st = STATSTG {
        pwcs_name,
        ty: STGTY_STORAGE,
        _pad0: 0,
        cb_size: 0,
        mtime: FILETIME::from_u64(node.mtime),
        ctime: FILETIME::from_u64(node.ctime),
        atime: FILETIME::from_u64(node.atime),
        grf_mode: inner.grf_mode,
        grf_locks_supported: 0,
        clsid: node.clsid,
        grf_state_bits: node.state_bits,
        reserved: 0,
    };
    std::ptr::write_unaligned(pstatstg, st);
    S_OK
}

fn storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            stg_qi as *const () as usize,
            com_add_ref::<StorageInner> as *const () as usize,
            com_release::<StorageInner> as *const () as usize,
            stg_create_stream as *const () as usize,
            stg_open_stream as *const () as usize,
            stg_create_storage as *const () as usize,
            stg_open_storage as *const () as usize,
            stg_copy_to as *const () as usize,
            stg_move_element_to as *const () as usize,
            stg_commit as *const () as usize,
            stg_revert as *const () as usize,
            stg_enum_elements as *const () as usize,
            stg_destroy_element as *const () as usize,
            stg_rename_element as *const () as usize,
            stg_set_element_times as *const () as usize,
            stg_set_class as *const () as usize,
            stg_set_state_bits as *const () as usize,
            stg_stat as *const () as usize,
        ]
    })
}

fn new_root_storage(
    root: StorageNode,
    backing: StorageBacking,
    display_name: String,
    grf_mode: u32,
) -> *mut ComObj<StorageInner> {
    let state = Arc::new(Mutex::new(RootStorageState {
        root,
        backing,
    }));
    ComObj::new(
        storage_vtbl(),
        StorageInner {
            root: state,
            path: Vec::new(),
            display_name,
            grf_mode,
        },
    )
}

unsafe fn read_all_lockbytes(plkbyt: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if plkbyt.is_null() {
        return Err(STG_E_INVALIDPOINTER);
    }
    let mut stat = STATSTG::default();
    let hr = com_call_slot(plkbyt, 9, &mut stat as *mut STATSTG as u64, STATFLAG_NONAME as u64, 0);
    if hr < 0 {
        return Err(hr);
    }
    let total = stat.cb_size as usize;
    let mut buf = vec![0u8; total];
    let mut offset = 0usize;
    while offset < total {
        let chunk = (total - offset).min(65536) as u32;
        let mut read = 0u32;
        let hr = com_call_slot_raw(
            plkbyt,
            3, // ReadAt
            &[
                offset as u64,
                buf.as_mut_ptr().add(offset) as u64,
                chunk as u64,
                &mut read as *mut u32 as u64,
            ],
        )
        .map(|v| v as HRESULT)
        .unwrap_or(E_FAIL);
        if hr < 0 {
            return Err(hr);
        }
        if read == 0 {
            break;
        }
        offset += read as usize;
    }
    buf.truncate(offset);
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Exported Win32 APIs (coml2.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Coml2DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    Coml2DllGetClassObject(rclsid, riid, ppv)
}

pub unsafe extern "win64" fn CreateILockBytesOnHGlobal(
    hglobal: HANDLE,
    f_delete_on_release: BOOL,
    pp_lkbyt: *mut *mut c_void,
) -> HRESULT {
    if pp_lkbyt.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_lkbyt);
    let handle = if hglobal.is_null() {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 0);
        if h.is_null() {
            return E_OUTOFMEMORY;
        }
        h
    } else {
        hglobal
    };
    let size = GlobalSize(handle) as u64;
    let obj = ComObj::new(
        lockbytes_vtbl(),
        HGlobalLockBytes {
            state: Mutex::new(HGlobalLockBytesState {
                handle,
                delete_on_release: f_delete_on_release != 0,
                size,
            }),
        },
    );
    std::ptr::write_unaligned(pp_lkbyt, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn GetHGlobalFromILockBytes(
    plkbyt: *mut c_void,
    phglobal: *mut HANDLE,
) -> HRESULT {
    if plkbyt.is_null() || phglobal.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(phglobal, std::ptr::null_mut());
    let Some(obj) = com_from_iface::<HGlobalLockBytes>(plkbyt, lockbytes_vtbl()) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phglobal, st.handle);
    S_OK
}

const FMT_MAP: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz012345";

pub unsafe extern "win64" fn FmtIdToPropStgName(rfmtid: *const Guid, osz_name: LPWSTR) -> HRESULT {
    let Some(fmtid) = read_guid(rfmtid) else {
        return E_INVALIDARG;
    };
    if osz_name.is_null() {
        return E_INVALIDARG;
    }
    if fmtid == FMTID_SummaryInformation {
        write_wide_z(osz_name, 32, "\x05SummaryInformation");
        return S_OK;
    }
    if fmtid == FMTID_DocSummaryInformation || fmtid == FMTID_UserDefinedProperties {
        write_wide_z(osz_name, 32, "\x05DocumentSummaryInformation");
        return S_OK;
    }
    let bytes = fmtid.to_bytes();
    let mut out = [0u16; 32];
    let mut pos = 0usize;
    out[pos] = 5;
    pos += 1;
    let mut idx = 0usize;
    let mut bits_remaining: u32 = 8;
    while idx < bytes.len() {
        let mut val = (bytes[idx] >> (8 - bits_remaining)) as u32;
        if bits_remaining >= 5 {
            let mut ch = FMT_MAP[(val & 0x1F) as usize];
            if bits_remaining == 8 && ch.is_ascii_lowercase() {
                ch = ch.to_ascii_uppercase();
            }
            out[pos] = ch as u16;
            pos += 1;
            bits_remaining -= 5;
            if bits_remaining == 0 {
                idx += 1;
                bits_remaining = 8;
            }
        } else {
            idx += 1;
            if idx < bytes.len() {
                val |= (bytes[idx] as u32) << bits_remaining;
            }
            out[pos] = FMT_MAP[(val & 0x1F) as usize] as u16;
            pos += 1;
            bits_remaining += 3;
        }
    }
    out[pos] = 0;
    for (i, &u) in out[..=pos].iter().enumerate() {
        std::ptr::write_unaligned(osz_name.add(i), u);
    }
    S_OK
}

pub unsafe extern "win64" fn PropStgNameToFmtId(osz_name: LPCWSTR, rfmtid: *mut Guid) -> HRESULT {
    if rfmtid.is_null() {
        return E_INVALIDARG;
    }
    if osz_name.is_null() {
        return STG_E_INVALIDNAME;
    }
    let s = read_wide_z(osz_name, 64);
    if s.eq_ignore_ascii_case("\x05DocumentSummaryInformation") {
        write_guid(rfmtid, FMTID_DocSummaryInformation);
        return S_OK;
    }
    if s.eq_ignore_ascii_case("\x05SummaryInformation") {
        write_guid(rfmtid, FMTID_SummaryInformation);
        return S_OK;
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() < 27 {
        return STG_E_INVALIDNAME;
    }
    let mut bytes = [0u8; 16];
    let mut byte_idx: isize = -1;
    let mut str_idx = 0usize;
    let mut bits = 0u32;
    while bits < 128 {
        let bits_used = bits % 8;
        if bits_used == 0 {
            byte_idx += 1;
        }
        str_idx += 1;
        if str_idx >= units.len() {
            return STG_E_INVALIDNAME;
        }
        let ch = units[str_idx];
        let val: u32 = if (b'A' as u16..=b'Z' as u16).contains(&ch) {
            (ch - b'A' as u16) as u32
        } else if (b'a' as u16..=b'z' as u16).contains(&ch) {
            (ch - b'a' as u16) as u32
        } else if (b'0' as u16..=b'5' as u16).contains(&ch) {
            (ch - b'0' as u16) as u32 + 26
        } else {
            return STG_E_INVALIDNAME;
        };
        bytes[byte_idx as usize] |= (val << bits_used) as u8;
        let bits_stored = (8 - bits_used).min(5);
        if bits_stored < 5 {
            let rem = val >> (8 - bits_used);
            if bits + bits_stored == 128 {
                if rem != 0 {
                    return STG_E_INVALIDNAME;
                }
                break;
            }
            byte_idx += 1;
            bytes[byte_idx as usize] |= rem as u8;
        }
        bits += 5;
    }
    write_guid(rfmtid, Guid::from_bytes(bytes));
    S_OK
}

pub unsafe extern "win64" fn WriteClassStg(pstg: *mut c_void, rclsid: *const Guid) -> HRESULT {
    if pstg.is_null() {
        return E_INVALIDARG;
    }
    if rclsid.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    com_call_slot(pstg, 15, rclsid as u64, 0, 0)
}

pub unsafe extern "win64" fn ReadClassStg(pstg: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    if pstg.is_null() || pclsid.is_null() {
        return E_INVALIDARG;
    }
    let mut stat = STATSTG::default();
    let hr = com_call_slot(pstg, 17, &mut stat as *mut STATSTG as u64, STATFLAG_NONAME as u64, 0);
    if hr >= 0 {
        write_guid(pclsid, stat.clsid);
    }
    hr
}

pub unsafe extern "win64" fn WriteClassStm(pstm: *mut c_void, rclsid: *const Guid) -> HRESULT {
    if pstm.is_null() || rclsid.is_null() {
        return E_INVALIDARG;
    }
    let g = std::ptr::read_unaligned(rclsid);
    let bytes = g.to_bytes();
    com_call_slot(pstm, 4, bytes.as_ptr() as u64, 16, 0)
}

pub unsafe extern "win64" fn ReadClassStm(pstm: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    if pstm.is_null() || pclsid.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pclsid, Guid::ZERO);
    let mut buf = [0u8; 16];
    let mut read = 0u32;
    let hr = com_call_slot(pstm, 3, buf.as_mut_ptr() as u64, 16, &mut read as *mut u32 as u64);
    if hr < 0 {
        return hr;
    }
    if read != 16 {
        return STG_E_READFAULT;
    }
    write_guid(pclsid, Guid::from_bytes(buf));
    S_OK
}

pub unsafe extern "win64" fn GetConvertStg(pstg: *mut c_void) -> HRESULT {
    if pstg.is_null() {
        return E_INVALIDARG;
    }
    let name: [u16; 5] = [1, b'O' as u16, b'l' as u16, b'e' as u16, 0];
    let mut stream: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot_raw(
        pstg,
        4, // IStorage::OpenStream
        &[
            name.as_ptr() as u64,
            0,
            STGM_SHARE_EXCLUSIVE as u64,
            0,
            &mut stream as *mut *mut c_void as u64,
        ],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(E_FAIL);
    if hr < 0 {
        return hr;
    }
    let mut hdr = [0u8; 8];
    let mut read = 0u32;
    let rhr = com_call_slot(stream, 3, hdr.as_mut_ptr() as u64, 8, &mut read as *mut u32 as u64);
    com_call_release(stream);
    if rhr < 0 {
        return rhr;
    }
    if read != 8 {
        return E_FAIL;
    }
    let ver = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
    let flags = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
    if ver != OLE_STREAM_VERSION_MAGIC {
        return E_FAIL;
    }
    if (flags & OLE_STREAM_CONVERT_FLAG) != 0 { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn StgIsStorageILockBytes(plkbyt: *mut c_void) -> HRESULT {
    if plkbyt.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let mut sig = [0u8; 8];
    let mut read = 0u32;
    let _ = com_call_slot_raw(
        plkbyt,
        3, // ILockBytes::ReadAt
        &[0u64, sig.as_mut_ptr() as u64, 8, &mut read as *mut u32 as u64],
    );
    if read == 8 && sig == STORAGE_MAGIC { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn StgIsStorageFile(pwcs_name: LPCWSTR) -> HRESULT {
    let Some(win_path) = read_wide_z_opt(pwcs_name, DEFAULT_MAX_STR_LEN) else {
        return STG_E_INVALIDNAME;
    };
    let host_path = resolve_storage_path(&win_path);
    let Ok(mut f) = std::fs::File::open(&host_path) else {
        return STG_E_FILENOTFOUND;
    };
    let mut magic = [0u8; 8];
    use std::io::Read;
    match f.read_exact(&mut magic) {
        Ok(()) if magic == STORAGE_MAGIC => S_OK,
        _ => S_FALSE,
    }
}

pub unsafe extern "win64" fn StgCreateDocfile(
    pwcs_name: LPCWSTR,
    grf_mode: u32,
    reserved: u32,
    ppstg_open: *mut *mut c_void,
) -> HRESULT {
    if ppstg_open.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg_open);
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let (backing, display_name) = if let Some(win_path) = read_wide_z_opt(pwcs_name, DEFAULT_MAX_STR_LEN) {
        if win_path.is_empty() {
            (StorageBacking::Memory, String::new())
        } else {
            let host = resolve_storage_path(&win_path);
            if host.exists() && (grf_mode & (STGM_CREATE | STGM_CONVERT)) == 0 {
                return STG_E_FILEALREADYEXISTS;
            }
            (StorageBacking::File(host), win_path)
        }
    } else {
        (StorageBacking::Memory, String::new())
    };
    let obj = new_root_storage(StorageNode::new(), backing, display_name, grf_mode);
    let hr = flush_root(&ComObj::inner(obj).root);
    if hr < 0 {
        ComObj::release(obj);
        return hr;
    }
    std::ptr::write_unaligned(ppstg_open, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn StgCreateDocfileOnILockBytes(
    plkbyt: *mut c_void,
    grf_mode: u32,
    reserved: u32,
    ppstg_open: *mut *mut c_void,
) -> HRESULT {
    if ppstg_open.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg_open);
    if plkbyt.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    crate::com::com_call_add_ref(plkbyt);
    let obj = new_root_storage(
        StorageNode::new(),
        StorageBacking::LockBytes(Arc::new(LockBytesRef(plkbyt as usize))),
        String::new(),
        grf_mode,
    );
    let hr = flush_root(&ComObj::inner(obj).root);
    if hr < 0 {
        ComObj::release(obj);
        return hr;
    }
    std::ptr::write_unaligned(ppstg_open, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn StgOpenStorage(
    pwcs_name: LPCWSTR,
    _pstg_priority: *mut c_void,
    grf_mode: u32,
    _snb_exclude: *const *const u16,
    reserved: u32,
    ppstg_open: *mut *mut c_void,
) -> HRESULT {
    if ppstg_open.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg_open);
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let Some(win_path) = read_wide_z_opt(pwcs_name, DEFAULT_MAX_STR_LEN) else {
        return STG_E_INVALIDNAME;
    };
    if win_path.is_empty() {
        return STG_E_INVALIDNAME;
    }
    let host = resolve_storage_path(&win_path);
    let data = match std::fs::read(&host) {
        Ok(d) => d,
        Err(e) => {
            return match e.kind() {
                std::io::ErrorKind::NotFound => STG_E_FILENOTFOUND,
                std::io::ErrorKind::PermissionDenied => STG_E_ACCESSDENIED,
                _ => STG_E_READFAULT,
            };
        }
    };
    let root = match parse_cfb(&data) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let obj = new_root_storage(root, StorageBacking::File(host), win_path, grf_mode);
    std::ptr::write_unaligned(ppstg_open, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn StgOpenStorageOnILockBytes(
    plkbyt: *mut c_void,
    _pstg_priority: *mut c_void,
    grf_mode: u32,
    _snb_exclude: *const *const u16,
    reserved: u32,
    ppstg_open: *mut *mut c_void,
) -> HRESULT {
    if ppstg_open.is_null() || plkbyt.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg_open);
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let data = match read_all_lockbytes(plkbyt) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let root = match parse_cfb(&data) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    crate::com::com_call_add_ref(plkbyt);
    let obj = new_root_storage(
        root,
        StorageBacking::LockBytes(Arc::new(LockBytesRef(plkbyt as usize))),
        String::new(),
        grf_mode,
    );
    std::ptr::write_unaligned(ppstg_open, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn StgCreateStorageEx(
    pwcs_name: LPCWSTR,
    grf_mode: u32,
    stgfmt: u32,
    grf_attrs: u32,
    _pstg_options: *mut c_void,
    reserved: *mut c_void,
    riid: *const Guid,
    pp_object_open: *mut *mut c_void,
) -> HRESULT {
    if pp_object_open.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(pp_object_open);
    if !reserved.is_null() {
        return STG_E_INVALIDPARAMETER;
    }
    if stgfmt != STGFMT_FILE && grf_attrs != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let Some(iid) = read_guid(riid) else {
        return STG_E_INVALIDPOINTER;
    };
    if !matches!(stgfmt, STGFMT_STORAGE | STGFMT_DOCFILE | STGFMT_ANY) {
        return STG_E_INVALIDPARAMETER;
    }
    let mut stg: *mut c_void = std::ptr::null_mut();
    let hr = StgCreateDocfile(pwcs_name, grf_mode, 0, &mut stg);
    if hr < 0 {
        return hr;
    }
    let qhr = com_call_qi(stg, &iid, pp_object_open);
    com_call_release(stg);
    qhr
}

pub unsafe extern "win64" fn StgOpenStorageEx(
    pwcs_name: LPCWSTR,
    grf_mode: u32,
    stgfmt: u32,
    grf_attrs: u32,
    _pstg_options: *mut c_void,
    reserved: *mut c_void,
    riid: *const Guid,
    pp_object_open: *mut *mut c_void,
) -> HRESULT {
    if pp_object_open.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(pp_object_open);
    if !reserved.is_null() {
        return STG_E_INVALIDPARAMETER;
    }
    if stgfmt != STGFMT_FILE && grf_attrs != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let Some(iid) = read_guid(riid) else {
        return STG_E_INVALIDPOINTER;
    };
    if !matches!(stgfmt, STGFMT_STORAGE | STGFMT_DOCFILE | STGFMT_ANY) {
        return STG_E_INVALIDPARAMETER;
    }
    let mut stg: *mut c_void = std::ptr::null_mut();
    let hr = StgOpenStorage(pwcs_name, std::ptr::null_mut(), grf_mode, std::ptr::null(), 0, &mut stg);
    if hr < 0 {
        return hr;
    }
    let qhr = com_call_qi(stg, &iid, pp_object_open);
    com_call_release(stg);
    qhr
}

pub unsafe extern "win64" fn StgSetTimes(
    lpsz_name: LPCWSTR,
    pctime: *const FILETIME,
    patime: *const FILETIME,
    pmtime: *const FILETIME,
) -> HRESULT {
    let mut stg: *mut c_void = std::ptr::null_mut();
    let hr = StgOpenStorage(
        lpsz_name,
        std::ptr::null_mut(),
        STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
        std::ptr::null(),
        0,
        &mut stg,
    );
    if hr < 0 {
        return hr;
    }
    let r = com_call_slot_raw(
        stg,
        14, // IStorage::SetElementTimes
        &[0, pctime as u64, patime as u64, pmtime as u64],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(E_FAIL);
    com_call_release(stg);
    r
}

pub unsafe extern "win64" fn StgCreatePropSetStg(
    pstg: *mut c_void,
    reserved: u32,
    pp_propset: *mut *mut c_void,
) -> HRESULT {
    if pp_propset.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(pp_propset);
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    if pstg.is_null() {
        return E_INVALIDARG;
    }
    com_call_qi(pstg, &IID_IPropertySetStorage, pp_propset)
}

pub unsafe extern "win64" fn StgCreatePropStg(
    p_unk: *mut c_void,
    fmt: *const Guid,
    pclsid: *const Guid,
    grf_flags: u32,
    reserved: u32,
    pp_prop_stg: *mut *mut c_void,
) -> HRESULT {
    if pp_prop_stg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(pp_prop_stg);
    if p_unk.is_null() || reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let Some(fmtid) = read_guid(fmt) else {
        return STG_E_INVALIDPARAMETER;
    };
    let clsid = read_guid(pclsid).unwrap_or(Guid::ZERO);
    let obj = create_prop_storage_obj(fmtid, clsid, grf_flags);
    std::ptr::write_unaligned(pp_prop_stg, obj);
    S_OK
}

pub unsafe extern "win64" fn StgOpenPropStg(
    p_unk: *mut c_void,
    fmt: *const Guid,
    grf_flags: u32,
    reserved: u32,
    pp_prop_stg: *mut *mut c_void,
) -> HRESULT {
    if pp_prop_stg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(pp_prop_stg);
    if p_unk.is_null() || reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    let Some(fmtid) = read_guid(fmt) else {
        return STG_E_INVALIDPARAMETER;
    };
    let mut pss: *mut c_void = std::ptr::null_mut();
    if com_call_qi(p_unk, &IID_IPropertySetStorage, &mut pss) == S_OK && !pss.is_null() {
        let hr = com_call_slot(
            pss,
            4, // IPropertySetStorage::Open
            &fmtid as *const Guid as u64,
            STGM_READWRITE as u64,
            pp_prop_stg as u64,
        );
        com_call_release(pss);
        if hr == S_OK {
            return S_OK;
        }
    }
    let obj = create_prop_storage_obj(fmtid, Guid::ZERO, grf_flags);
    std::ptr::write_unaligned(pp_prop_stg, obj);
    S_OK
}

pub unsafe extern "win64" fn PropVariantClear(pv: *mut u8) -> HRESULT {
    ole32::PropVariantClear(pv)
}

pub unsafe extern "win64" fn PropVariantCopy(pvar_dest: *mut u8, pvar_src: *const u8) -> HRESULT {
    ole32::PropVariantCopy(pvar_dest, pvar_src)
}

// Keep `STG_E_INUSE` used if referenced in tests or future callers.
#[allow(dead_code)]
const _STG_E_INUSE_REF: HRESULT = STG_E_INUSE;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn fmtid_prop_stg_name_roundtrip() {
        unsafe {
            let mut buf = [0u16; 64];
            assert_eq!(FmtIdToPropStgName(&FMTID_SummaryInformation, buf.as_mut_ptr()), S_OK);
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "\x05SummaryInformation");

            let mut back = Guid::ZERO;
            assert_eq!(PropStgNameToFmtId(buf.as_ptr(), &mut back), S_OK);
            assert_eq!(back, FMTID_SummaryInformation);

            assert_eq!(FmtIdToPropStgName(&FMTID_DocSummaryInformation, buf.as_mut_ptr()), S_OK);
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "\x05DocumentSummaryInformation");
            assert_eq!(PropStgNameToFmtId(buf.as_ptr(), &mut back), S_OK);
            assert_eq!(back, FMTID_DocSummaryInformation);

            // Arbitrary custom FMTID roundtrip via base32 encoding
            let custom = guid("12345678-9abc-def0-1234-56789abcdef0");
            assert_eq!(FmtIdToPropStgName(&custom, buf.as_mut_ptr()), S_OK);
            assert_eq!(buf[0], 5);
            let mut decoded = Guid::ZERO;
            assert_eq!(PropStgNameToFmtId(buf.as_ptr(), &mut decoded), S_OK);
            assert_eq!(decoded, custom);

            // Error cases
            assert_eq!(FmtIdToPropStgName(std::ptr::null(), buf.as_mut_ptr()), E_INVALIDARG);
            assert_eq!(PropStgNameToFmtId(std::ptr::null(), &mut decoded), STG_E_INVALIDNAME);
            assert_eq!(PropStgNameToFmtId(buf.as_ptr(), std::ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn failed_lockbytes_operations_prevent_publication_and_stop_the_flush() {
        use std::sync::atomic::{AtomicU32, Ordering};

        struct Probe {
            fault: AtomicU32,
            calls: AtomicU32,
        }
        type This = *mut ComObj<Probe>;

        unsafe extern "win64" fn write(
            this: This,
            _offset: u64,
            _bytes: *const u8,
            len: u32,
            done: *mut u32,
        ) -> HRESULT {
            let p = ComObj::inner(this);
            p.calls.fetch_or(1, Ordering::SeqCst);
            let fault = p.fault.load(Ordering::SeqCst);
            done.write_unaligned(if fault == 1 { len.saturating_sub(1) } else { len });
            if fault == 0 { STG_E_ACCESSDENIED } else { S_OK }
        }
        unsafe extern "win64" fn resize(this: This, _len: u64) -> HRESULT {
            let p = ComObj::inner(this);
            p.calls.fetch_or(2, Ordering::SeqCst);
            if p.fault.load(Ordering::SeqCst) == 2 { STG_E_MEDIUMFULL } else { S_OK }
        }
        unsafe extern "win64" fn flush(this: This) -> HRESULT {
            let p = ComObj::inner(this);
            p.calls.fetch_or(4, Ordering::SeqCst);
            if p.fault.load(Ordering::SeqCst) == 3 { E_FAIL } else { S_OK }
        }
        static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || [
            0,
            com_add_ref::<Probe> as *const () as usize,
            com_release::<Probe> as *const () as usize,
            0,
            write as *const () as usize,
            flush as *const () as usize,
            resize as *const () as usize,
            0, 0, 0,
        ]);
        unsafe {
            for (fault, hr, calls) in [
                (0, STG_E_ACCESSDENIED, 1),
                (1, STG_E_WRITEFAULT, 1),
                (2, STG_E_MEDIUMFULL, 3),
                (3, E_FAIL, 7),
                (4, S_OK, 7),
            ] {
                let probe = ComObj::new(table, Probe {
                    fault: AtomicU32::new(fault),
                    calls: AtomicU32::new(0),
                });
                let mut out = 1usize as *mut c_void;
                let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
                assert_eq!(StgCreateDocfileOnILockBytes(probe.cast(), mode, 0, &mut out), hr);
                assert_eq!(ComObj::inner(probe).calls.load(Ordering::SeqCst), calls);
                if hr < 0 {
                    assert!(out.is_null());
                } else {
                    assert!(!out.is_null());
                    let p = ComObj::inner(probe);
                    let doc = out.cast::<ComObj<StorageInner>>();
                    let name = to_wide_z("First");
                    let mut child = std::ptr::null_mut();
                    p.fault.store(1, Ordering::SeqCst);
                    assert_eq!(
                        stg_create_stream(doc, name.as_ptr(), mode, 0, 0, &mut child),
                        STG_E_WRITEFAULT,
                    );
                    assert!(child.is_null());
                    p.fault.store(2, Ordering::SeqCst);
                    let second = to_wide_z("Second");
                    assert_eq!(
                        stg_create_storage(doc, second.as_ptr(), mode, 0, 0, &mut child),
                        STG_E_MEDIUMFULL,
                    );
                    assert!(child.is_null());
                    p.fault.store(4, Ordering::SeqCst);
                    assert_eq!(stg_create_stream(doc, name.as_ptr(), mode, 0, 0, &mut child), S_OK);
                    let mut written = 9;
                    p.fault.store(3, Ordering::SeqCst);
                    assert_eq!(stg_stm_write(child.cast(), b"x".as_ptr(), 1, &mut written), E_FAIL);
                    assert_eq!(written, 0);
                    assert_eq!(stg_commit(doc, 0), E_FAIL);
                    p.fault.store(4, Ordering::SeqCst);
                    assert_eq!(stg_commit(doc, 0), S_OK);
                    com_call_release(child);
                    com_call_release(out);
                }
                assert_eq!(com_release(probe), 0);
            }
        }
    }

    #[test]
    fn lockbytes_and_docfile_on_ilockbytes_roundtrip() {
        unsafe {
            let mut lb: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateILockBytesOnHGlobal(std::ptr::null_mut(), TRUE, &mut lb), S_OK);
            assert!(!lb.is_null());

            let mut hg: HANDLE = std::ptr::null_mut();
            assert_eq!(GetHGlobalFromILockBytes(lb, &mut hg), S_OK);
            assert!(!hg.is_null());

            // Initially empty => not a storage
            assert_eq!(StgIsStorageILockBytes(lb), S_FALSE);

            let mut stg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                StgCreateDocfileOnILockBytes(lb, STGM_READWRITE | STGM_CREATE | STGM_SHARE_EXCLUSIVE, 0, &mut stg),
                S_OK
            );
            assert_eq!(StgIsStorageILockBytes(lb), S_OK);

            // Write class CLSID + stream + substorage
            let clsid = guid("aabbccdd-1122-3344-5566-778899aabbcc");
            assert_eq!(WriteClassStg(stg, &clsid), S_OK);
            let mut read_clsid = Guid::ZERO;
            assert_eq!(ReadClassStg(stg, &mut read_clsid), S_OK);
            assert_eq!(read_clsid, clsid);

            let sname = to_wide_z("TestStream");
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[sname.as_ptr() as u64, (STGM_READWRITE | STGM_CREATE) as u64, 0, 0, &mut stm as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let payload = b"Hello Compound File!";
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(stm, 4, payload.as_ptr() as u64, payload.len() as u64, &mut written as *mut u32 as u64),
                S_OK
            );
            assert_eq!(written as usize, payload.len());
            com_call_release(stm);
            com_call_release(stg);

            // Re-open compound file from ILockBytes and verify contents
            let mut stg2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                StgOpenStorageOnILockBytes(lb, std::ptr::null_mut(), STGM_READWRITE, std::ptr::null(), 0, &mut stg2),
                S_OK
            );
            let mut read_clsid2 = Guid::ZERO;
            assert_eq!(ReadClassStg(stg2, &mut read_clsid2), S_OK);
            assert_eq!(read_clsid2, clsid);

            let mut stm2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg2,
                    4,
                    &[sname.as_ptr() as u64, 0, STGM_READWRITE as u64, 0, &mut stm2 as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut buf = [0u8; 64];
            let mut nread = 0u32;
            let _ = com_call_slot(stm2, 3, buf.as_mut_ptr() as u64, buf.len() as u64, &mut nread as *mut u32 as u64);
            assert_eq!(&buf[..nread as usize], payload);
            com_call_release(stm2);
            com_call_release(stg2);
            com_call_release(lb);
        }
    }

    #[test]
    fn docfile_file_and_convert_and_propvariant() {
        unsafe {
            let tmp = std::env::temp_dir().join(format!("coml2_test_{}.stg", std::process::id()));
            let _ = std::fs::remove_file(&tmp);
            let wpath = to_wide_z(tmp.to_str().unwrap());

            let mut stg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                StgCreateStorageEx(
                    wpath.as_ptr(),
                    STGM_READWRITE | STGM_CREATE | STGM_SHARE_EXCLUSIVE,
                    STGFMT_DOCFILE,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &IID_IStorage,
                    &mut stg,
                ),
                S_OK
            );
            assert_eq!(StgIsStorageFile(wpath.as_ptr()), S_OK);

            // Write \1Ole stream with convert flag and test GetConvertStg
            let ole_name: [u16; 5] = [1, b'O' as u16, b'l' as u16, b'e' as u16, 0];
            let mut ole_stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[ole_name.as_ptr() as u64, (STGM_READWRITE | STGM_CREATE) as u64, 0, 0, &mut ole_stm as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut ole_hdr = [0u8; 8];
            ole_hdr[0..4].copy_from_slice(&OLE_STREAM_VERSION_MAGIC.to_le_bytes());
            ole_hdr[4..8].copy_from_slice(&OLE_STREAM_CONVERT_FLAG.to_le_bytes());
            assert_eq!(com_call_slot(ole_stm, 4, ole_hdr.as_ptr() as u64, 8, 0), S_OK);
            com_call_release(ole_stm);
            assert_eq!(GetConvertStg(stg), S_OK);

            // Test PropertySetStorage via StgCreatePropSetStg
            let mut pss: *mut c_void = std::ptr::null_mut();
            assert_eq!(StgCreatePropSetStg(stg, 0, &mut pss), S_OK);
            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    pss,
                    3,
                    &[&FMTID_SummaryInformation as *const Guid as u64, 0, 0, STGM_READWRITE as u64, &mut ps as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            com_call_release(ps);
            com_call_release(pss);
            com_call_release(stg);

            // Verify StgOpenStorageEx re-opens cleanly
            let mut stg2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                StgOpenStorageEx(
                    wpath.as_ptr(),
                    STGM_READWRITE,
                    STGFMT_STORAGE,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &IID_IStorage,
                    &mut stg2,
                ),
                S_OK
            );
            assert_eq!(GetConvertStg(stg2), S_OK);
            com_call_release(stg2);

            // PropVariantCopy & PropVariantClear forward cleanly
            let mut src = [0u8; 24];
            src[0..2].copy_from_slice(&3u16.to_le_bytes()); // VT_I4
            src[8..12].copy_from_slice(&42i32.to_le_bytes());
            let mut dst = [0u8; 24];
            assert_eq!(PropVariantCopy(dst.as_mut_ptr(), src.as_ptr()), S_OK);
            assert_eq!(i32::from_le_bytes(dst[8..12].try_into().unwrap()), 42);
            assert_eq!(PropVariantClear(dst.as_mut_ptr()), S_OK);

            let _ = std::fs::remove_file(&tmp);
        }
    }

    #[test]
    fn cfb_malformed_headers_and_propstg_edge_cases() {
        // 1. Corrupt CFB with huge num_fat_secs and DIFAT cycle must not OOM or hang.
        let mut corrupt = vec![0u8; 512];
        corrupt[0..8].copy_from_slice(&STORAGE_MAGIC);
        corrupt[26..28].copy_from_slice(&3u16.to_le_bytes()); // v3
        corrupt[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        corrupt[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector_shift = 512
        corrupt[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini_shift = 64
        corrupt[44..48].copy_from_slice(&u32::MAX.to_le_bytes()); // untrusted num_fat_secs
        corrupt[68..72].copy_from_slice(&0u32.to_le_bytes()); // DIFAT sector 0
        corrupt[72..76].copy_from_slice(&u32::MAX.to_le_bytes()); // untrusted num_difat_secs
        assert!(parse_cfb(&corrupt).is_err());

        // 2. Corrupt CFB with huge mini_cutoff and untrusted huge stream size in read_mini_chain.
        let mut node = StorageNode::new();
        node.streams.insert(
            "Tiny".to_string(),
            StreamEntry {
                data: b"hi".to_vec(),
                ctime: 0,
                mtime: 0,
                atime: 0,
            },
        );
        let mut blob = serialize_cfb(&node);
        // Set mini_cutoff to u32::MAX and patch "Tiny" dir entry size to 0xFFFF_FFFE
        blob[0x38..0x3C].copy_from_slice(&u32::MAX.to_le_bytes());
        let first_dir_sec = u32::from_le_bytes(blob[0x30..0x34].try_into().unwrap()) as usize;
        let tiny_dir_off = (first_dir_sec + 1) * CFB_SECTOR_SIZE + 128; // entry 1
        blob[tiny_dir_off + 120..tiny_dir_off + 128].copy_from_slice(&0xFFFF_FFFEu64.to_le_bytes());
        let parsed = parse_cfb(&blob).expect("capped mini-stream parse should not OOM");
        assert!(parsed.streams.get("Tiny").unwrap().data.len() <= CFB_SECTOR_SIZE);

        // 3. PropertyStorage write/read/delete + propid_name_first == u32::MAX saturation
        unsafe {
            let mut lb: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateILockBytesOnHGlobal(std::ptr::null_mut(), TRUE, &mut lb), S_OK);
            let mut stg: *mut c_void = std::ptr::null_mut();
            assert_eq!(StgCreateDocfileOnILockBytes(lb, STGM_READWRITE | STGM_CREATE, 0, &mut stg), S_OK);
            let mut pss: *mut c_void = std::ptr::null_mut();
            assert_eq!(StgCreatePropSetStg(stg, 0, &mut pss), S_OK);
            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    pss,
                    3,
                    &[&FMTID_SummaryInformation as *const Guid as u64, 0, 0, STGM_READWRITE as u64, &mut ps as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            // Open same property set via propset_open (refcount bumped under lock)
            let mut ps2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(pss, 4, &FMTID_SummaryInformation as *const Guid as u64, STGM_READWRITE as u64, &mut ps2 as *mut _ as u64),
                S_OK
            );
            assert_eq!(ps, ps2);

            // Occupy u32::MAX, then request a named property starting at u32::MAX -> STG_E_MEDIUMFULL (no hang!)
            let spec_max = PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: u32::MAX as usize };
            let mut pv_in = [0u8; 24];
            pv_in[0..2].copy_from_slice(&3u16.to_le_bytes()); // VT_I4
            pv_in[8..12].copy_from_slice(&123i32.to_le_bytes());
            assert_eq!(
                com_call_slot_raw(ps, 4, &[1, &spec_max as *const _ as u64, pv_in.as_ptr() as u64, 2]),
                Some(S_OK as u64)
            );
            let wname = to_wide_z("OverflowName");
            let spec_name = PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: wname.as_ptr() as usize };
            assert_eq!(
                com_call_slot_raw(ps, 4, &[1, &spec_name as *const _ as u64, pv_in.as_ptr() as u64, u32::MAX as u64]),
                Some(STG_E_MEDIUMFULL as u32 as u64)
            );
            // Read back u32::MAX and delete it
            let mut pv_out = [0u8; 24];
            assert_eq!(
                com_call_slot(ps, 3, 1, &spec_max as *const _ as u64, pv_out.as_mut_ptr() as u64),
                S_OK
            );
            assert_eq!(i32::from_le_bytes(pv_out[8..12].try_into().unwrap()), 123);
            assert_eq!(com_call_slot(ps, 5, 1, &spec_max as *const _ as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(ps, 3, 1, &spec_max as *const _ as u64, pv_out.as_mut_ptr() as u64),
                S_FALSE
            );

            com_call_release(ps2);
            com_call_release(ps);
            com_call_release(pss);
            com_call_release(stg);
            com_call_release(lb);
        }
    }
}
