// Ported from Wine 11.23 dlls/itss/ (LGPL-2.1-or-later)
//! `itss.dll`: Microsoft InfoTech Storage System (CHM / ITSF v3 archive reader,
//! `IITStorage`, `IStorage` / `IStream` / `IEnumSTATSTG`, `IParseDisplayName`
//! for `CLSID_MSITStore`, `IInternetProtocol` / `IInternetProtocolInfo` for
//! `CLSID_ITSProtocol`, and COM DLL entry points).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_ISequentialStream, IID_IStream, IID_IUnknown,
};
use crate::misc::coml2::{IID_IEnumSTATSTG, IID_IStorage, STATSTG};
use crate::misc::ole32;
use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 include/wine/itss.idl)
// ---------------------------------------------------------------------------

pub const CLSID_MSITStore: Guid = guid("9d148290-b9c8-11d0-a4cc-0000f80149f6");
pub const CLSID_ITSProtocol: Guid = guid("9d148291-b9c8-11d0-a4cc-0000f80149f6");
pub const CLSID_MSFSStore: Guid = guid("d54eee56-aaab-11d0-9e1d-00a0c922e6ec");
pub const CLSID_ITStorage: Guid = guid("5d02926a-212e-11d0-9df9-00a0c922e6ec");

pub const IID_IITStorage: Guid = guid("88cc31de-27ab-11d0-9df9-00a0c922e6ec");
pub const IID_IParseDisplayName: Guid = guid("0000011a-0000-0000-c000-000000000046");
pub const IID_IInternetProtocolRoot: Guid = guid("79eac9e3-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IInternetProtocol: Guid = guid("79eac9e4-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IInternetProtocolInfo: Guid = guid("79eac9ec-baf9-11ce-8c82-00aa004ba90b");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_SEEKERROR: HRESULT = 0x8003_0019u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00FBu32 as i32;
const STG_E_INVALIDNAME: HRESULT = 0x8003_00FCu32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00FFu32 as i32;
const INET_E_DEFAULT_ACTION: HRESULT = 0x800C_0011u32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as i32;

const STGTY_STORAGE: u32 = 1;
const STGTY_STREAM: u32 = 2;
const STATFLAG_NONAME: u32 = 1;
const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;
const STREAM_SEEK_END: u32 = 2;

const PARSE_CANONICALIZE: u32 = 1;
const PARSE_SECURITY_URL: u32 = 17;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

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

fn resolve_chm_path(win_path: &str) -> PathBuf {
    if let Some(p) = crate::path::to_host(win_path) {
        return p;
    }
    PathBuf::from(win_path)
}

// ---------------------------------------------------------------------------
// CHM / ITSF Archive Parser (ITSF header + ITSP directory + PMGL chunks)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ChmEntry {
    path: String,
    space: u64,
    offset: u64,
    length: u64,
}

struct ChmArchive {
    raw: Vec<u8>,
    data_offset: u64,
    entries: BTreeMap<String, ChmEntry>,
}

fn read_encint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    for _ in 0..10 {
        let b = *data.get(*pos)?;
        *pos += 1;
        val = (val << 7) | (b & 0x7F) as u64;
        if (b & 0x80) == 0 {
            return Some(val);
        }
    }
    None
}

impl ChmArchive {
    fn parse(raw: Vec<u8>) -> Result<Self, HRESULT> {
        // ITSF Header: magic "ITSF" (4), version (4), header_len (4), unk (4),
        // timestamp (4), lang_id (4), guid1 (16), guid2 (16) = 56 bytes, followed by
        // section table (2 x 16 bytes = 32 bytes), and for v3 data_offset (8 bytes).
        if raw.len() < 88 || &raw[0..4] != b"ITSF" {
            return Err(STG_E_INVALIDHEADER);
        }
        let version = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        if version < 2 || version > 3 {
            return Err(STG_E_INVALIDHEADER);
        }
        let dir_offset_u64 = u64::from_le_bytes(raw[72..80].try_into().unwrap());
        let dir_len_u64 = u64::from_le_bytes(raw[80..88].try_into().unwrap());
        let Ok(dir_offset) = usize::try_from(dir_offset_u64) else {
            return Err(STG_E_INVALIDHEADER);
        };
        let data_offset = if version >= 3 && raw.len() >= 96 {
            u64::from_le_bytes(raw[88..96].try_into().unwrap())
        } else {
            let Some(off) = dir_offset_u64.checked_add(dir_len_u64) else {
                return Err(STG_E_INVALIDHEADER);
            };
            off
        };

        // ITSP Directory Header (84 bytes)
        let Some(dir_end) = dir_offset.checked_add(84) else {
            return Err(STG_E_INVALIDHEADER);
        };
        if dir_end > raw.len() || &raw[dir_offset..dir_offset + 4] != b"ITSP" {
            return Err(STG_E_INVALIDHEADER);
        }
        let dir_hdr_len =
            u32::from_le_bytes(raw[dir_offset + 8..dir_offset + 12].try_into().unwrap()) as usize;
        let chunk_size =
            u32::from_le_bytes(raw[dir_offset + 16..dir_offset + 20].try_into().unwrap()) as usize;
        let num_chunks =
            u32::from_le_bytes(raw[dir_offset + 44..dir_offset + 48].try_into().unwrap()) as usize;
        if chunk_size < 64 {
            return Err(STG_E_INVALIDHEADER);
        }

        let mut entries = BTreeMap::new();
        let Some(chunks_base) = dir_offset.checked_add(dir_hdr_len) else {
            return Err(STG_E_INVALIDHEADER);
        };
        for c in 0..num_chunks {
            let Some(off) = c.checked_mul(chunk_size).and_then(|v| chunks_base.checked_add(v)) else {
                break;
            };
            let Some(chunk_end) = off.checked_add(chunk_size) else {
                break;
            };
            let Some(chunk) = raw.get(off..chunk_end) else {
                break;
            };
            if &chunk[0..4] != b"PMGL" {
                continue;
            }
            let free_space = u32::from_le_bytes(chunk[4..8].try_into().unwrap()) as usize;
            let end = chunk_size.saturating_sub(free_space).min(chunk_size);
            let mut pos = 20usize; // PMGL header is 20 bytes
            while pos < end {
                let Some(name_len) = read_encint(chunk, &mut pos) else {
                    break;
                };
                let Ok(nlen) = usize::try_from(name_len) else {
                    break;
                };
                let Some(name_end) = pos.checked_add(nlen) else {
                    break;
                };
                if name_end > end {
                    break;
                }
                let path = String::from_utf8_lossy(&chunk[pos..name_end]).into_owned();
                pos = name_end;
                let Some(space) = read_encint(chunk, &mut pos) else {
                    break;
                };
                let Some(entry_off) = read_encint(chunk, &mut pos) else {
                    break;
                };
                let Some(entry_len) = read_encint(chunk, &mut pos) else {
                    break;
                };
                let key = path.to_lowercase();
                entries.insert(
                    key,
                    ChmEntry {
                        path,
                        space,
                        offset: entry_off,
                        length: entry_len,
                    },
                );
            }
        }

        Ok(Self {
            raw,
            data_offset,
            entries,
        })
    }

    fn read_entry_bytes(&self, entry: &ChmEntry) -> Option<&[u8]> {
        if entry.space != 0 {
            return None;
        }
        let start = self.data_offset.checked_add(entry.offset)? as usize;
        let end = start.checked_add(entry.length as usize)?;
        self.raw.get(start..end)
    }

    fn find(&self, full_path: &str) -> Option<&ChmEntry> {
        let mut norm = full_path.replace('\\', "/");
        if !norm.starts_with('/') {
            norm.insert(0, '/');
        }
        self.entries.get(&norm.to_lowercase())
    }
}

// ---------------------------------------------------------------------------
// CHM IStream (14 slots)
// ---------------------------------------------------------------------------

struct ChmStreamInner {
    name: String,
    data: Vec<u8>,
    pos: Mutex<u64>,
}

impl Drop for ChmStreamInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PChmStream = *mut ComObj<ChmStreamInner>;

unsafe extern "win64" fn chm_stm_qi(
    this: PChmStream,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISequentialStream, IID_IStream])
}

unsafe extern "win64" fn chm_stm_read(
    this: PChmStream,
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
    let off = (*pos as usize).min(inner.data.len());
    let n = (inner.data.len() - off).min(cb as usize);
    if n > 0 {
        std::ptr::copy_nonoverlapping(inner.data.as_ptr().add(off), pv, n);
        *pos += n as u64;
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, n as u32);
    }
    if n < cb as usize { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn chm_stm_write(
    _this: PChmStream,
    _pv: *const u8,
    _cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn chm_stm_seek(
    this: PChmStream,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let base: i128 = match dw_origin {
        STREAM_SEEK_SET => 0,
        STREAM_SEEK_CUR => *pos as i128,
        STREAM_SEEK_END => inner.data.len() as i128,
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

unsafe extern "win64" fn chm_stm_set_size(_this: PChmStream, _sz: u64) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn chm_stm_copy_to(
    this: PChmStream,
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
    let chunk = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let off = (*pos as usize).min(inner.data.len());
        let n = ((inner.data.len() - off) as u64).min(cb) as usize;
        *pos += n as u64;
        inner.data[off..off + n].to_vec()
    };
    let mut written = 0u32;
    let hr = if chunk.is_empty() {
        S_OK
    } else {
        crate::com::com_call_slot(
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

unsafe extern "win64" fn chm_stm_commit(_this: PChmStream, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn chm_stm_revert(_this: PChmStream) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn chm_stm_lock(_this: PChmStream, _o: u64, _c: u64, _t: u32) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn chm_stm_stat(
    this: PChmStream,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let pwcs_name = if grf_stat_flag == STATFLAG_NONAME {
        std::ptr::null_mut()
    } else {
        alloc_cotask_wstr(&inner.name)
    };
    std::ptr::write_unaligned(
        pstatstg,
        STATSTG {
            pwcs_name,
            ty: STGTY_STREAM,
            cb_size: inner.data.len() as u64,
            ..STATSTG::default()
        },
    );
    S_OK
}

unsafe extern "win64" fn chm_stm_clone(this: PChmStream, ppstm: *mut *mut c_void) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstm);
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        chm_stream_vtbl(),
        ChmStreamInner {
            name: inner.name.clone(),
            data: inner.data.clone(),
            pos: Mutex::new(cur),
        },
    );
    std::ptr::write_unaligned(ppstm, obj as *mut c_void);
    S_OK
}

fn chm_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            chm_stm_qi as *const () as usize,
            com_add_ref::<ChmStreamInner> as *const () as usize,
            com_release::<ChmStreamInner> as *const () as usize,
            chm_stm_read as *const () as usize,
            chm_stm_write as *const () as usize,
            chm_stm_seek as *const () as usize,
            chm_stm_set_size as *const () as usize,
            chm_stm_copy_to as *const () as usize,
            chm_stm_commit as *const () as usize,
            chm_stm_revert as *const () as usize,
            chm_stm_lock as *const () as usize,
            chm_stm_lock as *const () as usize,
            chm_stm_stat as *const () as usize,
            chm_stm_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// CHM IEnumSTATSTG (7 slots)
// ---------------------------------------------------------------------------

struct ChmEnumInner {
    items: Vec<(String, u32, u64)>,
    index: Mutex<usize>,
}

impl Drop for ChmEnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PChmEnum = *mut ComObj<ChmEnumInner>;

unsafe extern "win64" fn chm_enum_qi(
    this: PChmEnum,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumSTATSTG])
}

unsafe extern "win64" fn chm_enum_next(
    this: PChmEnum,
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
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *idx < inner.items.len() {
        let (name, ty, sz) = &inner.items[*idx];
        std::ptr::write_unaligned(
            rgelt.add(fetched as usize),
            STATSTG {
                pwcs_name: alloc_cotask_wstr(name),
                ty: *ty,
                cb_size: *sz,
                ..STATSTG::default()
            },
        );
        *idx += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn chm_enum_skip(this: PChmEnum, celt: u32) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let next = (*idx).saturating_add(celt as usize);
    if next <= inner.items.len() {
        *idx = next;
        S_OK
    } else {
        *idx = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn chm_enum_reset(this: PChmEnum) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn chm_enum_clone(this: PChmEnum, ppenum: *mut *mut c_void) -> HRESULT {
    if ppenum.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppenum);
    let inner = ComObj::inner(this);
    let idx = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        chm_enum_vtbl(),
        ChmEnumInner {
            items: inner.items.clone(),
            index: Mutex::new(idx),
        },
    );
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

fn chm_enum_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            chm_enum_qi as *const () as usize,
            com_add_ref::<ChmEnumInner> as *const () as usize,
            com_release::<ChmEnumInner> as *const () as usize,
            chm_enum_next as *const () as usize,
            chm_enum_skip as *const () as usize,
            chm_enum_reset as *const () as usize,
            chm_enum_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// CHM IStorage (18 slots)
// ---------------------------------------------------------------------------

struct ChmStorageInner {
    archive: Arc<ChmArchive>,
    prefix: String, // e.g. "/" or "/sub/"
}

impl Drop for ChmStorageInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PChmStg = *mut ComObj<ChmStorageInner>;

unsafe extern "win64" fn chm_stg_qi(
    this: PChmStg,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IStorage])
}

unsafe extern "win64" fn chm_stg_readonly(
    _this: PChmStg,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
    _e: usize,
) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn chm_stg_open_stream(
    this: PChmStg,
    pwcs_name: LPCWSTR,
    _reserved1: *mut c_void,
    _grf_mode: u32,
    _reserved2: u32,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstm);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let name = read_wide_z(pwcs_name, DEFAULT_MAX_STR_LEN);
    let inner = ComObj::inner(this);
    let full = format!("{}{}", inner.prefix, name.trim_start_matches(['/', '\\']));
    let Some(entry) = inner.archive.find(&full) else {
        return STG_E_FILENOTFOUND;
    };
    let Some(slice) = inner.archive.read_entry_bytes(entry) else {
        return E_NOTIMPL;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        chm_stream_vtbl(),
        ChmStreamInner {
            name,
            data: slice.to_vec(),
            pos: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(ppstm, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn chm_stg_open_storage(
    this: PChmStg,
    pwcs_name: LPCWSTR,
    _priority: *mut c_void,
    _grf_mode: u32,
    _snb: *const *const u16,
    _reserved: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    if ppstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg);
    if this.is_null() || pwcs_name.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let name = read_wide_z(pwcs_name, DEFAULT_MAX_STR_LEN);
    let inner = ComObj::inner(this);
    let sub_prefix = format!(
        "{}{}/",
        inner.prefix,
        name.trim_matches(['/', '\\'])
    );
    let lower = sub_prefix.to_lowercase();
    let exists = inner.archive.entries.keys().any(|k| k.starts_with(&lower));
    if !exists {
        return STG_E_FILENOTFOUND;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        chm_storage_vtbl(),
        ChmStorageInner {
            archive: Arc::clone(&inner.archive),
            prefix: sub_prefix,
        },
    );
    std::ptr::write_unaligned(ppstg, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn chm_stg_commit(_this: PChmStg, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn chm_stg_revert(_this: PChmStg) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn chm_stg_enum_elements(
    this: PChmStg,
    _r1: u32,
    _r2: *mut c_void,
    _r3: u32,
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
    let lower_pfx = inner.prefix.to_lowercase();
    let mut dirs = std::collections::BTreeSet::new();
    let mut items = Vec::new();
    for entry in inner.archive.entries.values() {
        let lower_path = entry.path.to_lowercase();
        if let Some(rest) = lower_path.strip_prefix(&lower_pfx) {
            if rest.is_empty() {
                continue;
            }
            let orig_rest = entry.path.get(inner.prefix.len()..).unwrap_or(rest);
            if let Some((dir, _)) = orig_rest.split_once('/') {
                if !dir.is_empty() && dirs.insert(dir.to_lowercase()) {
                    items.push((dir.to_string(), STGTY_STORAGE, 0));
                }
            } else {
                items.push((orig_rest.to_string(), STGTY_STREAM, entry.length));
            }
        }
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(chm_enum_vtbl(), ChmEnumInner { items, index: Mutex::new(0) });
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn chm_stg_stat(
    this: PChmStg,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if grf_stat_flag != 0 && grf_stat_flag != STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    let inner = ComObj::inner(this);
    let pwcs_name = if grf_stat_flag == STATFLAG_NONAME {
        std::ptr::null_mut()
    } else {
        alloc_cotask_wstr(&inner.prefix)
    };
    std::ptr::write_unaligned(
        pstatstg,
        STATSTG {
            pwcs_name,
            ty: STGTY_STORAGE,
            clsid: CLSID_ITStorage,
            ..STATSTG::default()
        },
    );
    S_OK
}

fn chm_storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            chm_stg_qi as *const () as usize,
            com_add_ref::<ChmStorageInner> as *const () as usize,
            com_release::<ChmStorageInner> as *const () as usize,
            chm_stg_readonly as *const () as usize, // CreateStream
            chm_stg_open_stream as *const () as usize,
            chm_stg_readonly as *const () as usize, // CreateStorage
            chm_stg_open_storage as *const () as usize,
            chm_stg_readonly as *const () as usize, // CopyTo
            chm_stg_readonly as *const () as usize, // MoveElementTo
            chm_stg_commit as *const () as usize,
            chm_stg_revert as *const () as usize,
            chm_stg_enum_elements as *const () as usize,
            chm_stg_readonly as *const () as usize, // DestroyElement
            chm_stg_readonly as *const () as usize, // RenameElement
            chm_stg_readonly as *const () as usize, // SetElementTimes
            chm_stg_readonly as *const () as usize, // SetClass
            chm_stg_readonly as *const () as usize, // SetStateBits
            chm_stg_stat as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IITStorage (13 slots)
// ---------------------------------------------------------------------------

struct ItStorageInner;

impl Drop for ItStorageInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PItStorage = *mut ComObj<ItStorageInner>;

unsafe extern "win64" fn its_qi(
    this: PItStorage,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IITStorage])
}

unsafe extern "win64" fn its_create_docfile(
    _this: PItStorage,
    _name: LPCWSTR,
    _mode: u32,
    _res: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppstg);
    E_NOTIMPL
}

unsafe extern "win64" fn its_create_docfile_lb(
    _this: PItStorage,
    _lb: *mut c_void,
    _mode: u32,
    _res: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppstg);
    E_NOTIMPL
}

unsafe extern "win64" fn its_is_storage_file(_this: PItStorage, pwcs_name: LPCWSTR) -> HRESULT {
    let Some(win_path) = read_wide_z_opt(pwcs_name, DEFAULT_MAX_STR_LEN) else {
        return STG_E_INVALIDNAME;
    };
    let host = resolve_chm_path(&win_path);
    let Ok(mut f) = std::fs::File::open(&host) else {
        return STG_E_FILENOTFOUND;
    };
    let mut magic = [0u8; 4];
    use std::io::Read;
    match f.read_exact(&mut magic) {
        Ok(()) if &magic == b"ITSF" => S_OK,
        _ => S_FALSE,
    }
}

unsafe extern "win64" fn its_is_storage_lb(_this: PItStorage, plkbyt: *mut c_void) -> HRESULT {
    if plkbyt.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let mut sig = [0u8; 4];
    let mut nread = 0u32;
    let _ = crate::com::com_call_slot_raw(
        plkbyt,
        3,
        &[0u64, sig.as_mut_ptr() as u64, 4, &mut nread as *mut u32 as u64],
    );
    if nread == 4 && &sig == b"ITSF" { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn its_open_storage(
    _this: PItStorage,
    pwcs_name: LPCWSTR,
    _priority: *mut c_void,
    _grf_mode: u32,
    _snb: *const *const u16,
    _reserved: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    if ppstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    write_null_out(ppstg);
    let Some(win_path) = read_wide_z_opt(pwcs_name, DEFAULT_MAX_STR_LEN) else {
        return STG_E_INVALIDNAME;
    };
    let host = resolve_chm_path(&win_path);
    let Ok(bytes) = std::fs::read(&host) else {
        return STG_E_FILENOTFOUND;
    };
    let archive = match ChmArchive::parse(bytes) {
        Ok(a) => Arc::new(a),
        Err(hr) => return hr,
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        chm_storage_vtbl(),
        ChmStorageInner {
            archive,
            prefix: String::from("/"),
        },
    );
    std::ptr::write_unaligned(ppstg, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn its_open_storage_lb(
    _this: PItStorage,
    _lb: *mut c_void,
    _priority: *mut c_void,
    _mode: u32,
    _snb: *const *const u16,
    _reserved: u32,
    ppstg: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppstg);
    E_NOTIMPL
}

unsafe extern "win64" fn its_set_times(
    _this: PItStorage,
    _name: LPCWSTR,
    _c: *const FILETIME,
    _a: *const FILETIME,
    _m: *const FILETIME,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn its_set_control_data(_this: PItStorage, _data: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn its_default_control_data(
    _this: PItStorage,
    pp_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_data);
    E_NOTIMPL
}

unsafe extern "win64" fn its_compact(_this: PItStorage, _name: LPCWSTR, _lev: u32) -> HRESULT {
    E_NOTIMPL
}

fn it_storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            its_qi as *const () as usize,
            com_add_ref::<ItStorageInner> as *const () as usize,
            com_release::<ItStorageInner> as *const () as usize,
            its_create_docfile as *const () as usize,
            its_create_docfile_lb as *const () as usize,
            its_is_storage_file as *const () as usize,
            its_is_storage_lb as *const () as usize,
            its_open_storage as *const () as usize,
            its_open_storage_lb as *const () as usize,
            its_set_times as *const () as usize,
            its_set_control_data as *const () as usize,
            its_default_control_data as *const () as usize,
            its_compact as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITSProtocol (`IInternetProtocol` + `IInternetProtocolInfo`)
// ---------------------------------------------------------------------------

struct ItsProtocolInner;

impl Drop for ItsProtocolInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PItsProto = *mut ComObj<ItsProtocolInner>;

unsafe extern "win64" fn proto_qi(
    this: PItsProto,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IInternetProtocolRoot || iid == IID_IInternetProtocol {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(its_protocol_vtbl(), ItsProtocolInner);
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    if iid == IID_IInternetProtocolInfo {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(its_protocol_info_vtbl(), ItsProtocolInner);
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    let _ = this;
    E_NOINTERFACE
}

unsafe extern "win64" fn proto_unimpl(_this: PItsProto) -> HRESULT {
    E_NOTIMPL
}

fn its_protocol_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            proto_qi as *const () as usize,
            com_add_ref::<ItsProtocolInner> as *const () as usize,
            com_release::<ItsProtocolInner> as *const () as usize,
            proto_unimpl as *const () as usize, // Start
            proto_unimpl as *const () as usize, // Continue
            proto_unimpl as *const () as usize, // Abort
            proto_unimpl as *const () as usize, // Terminate
            proto_unimpl as *const () as usize, // Suspend
            proto_unimpl as *const () as usize, // Resume
            proto_unimpl as *const () as usize, // Read
            proto_unimpl as *const () as usize, // Seek
            proto_unimpl as *const () as usize, // LockRequest
            proto_unimpl as *const () as usize, // UnlockRequest
        ]
    })
}

fn strip_its_scheme(url: &str) -> Option<&str> {
    let lower = url.to_ascii_lowercase();
    for pfx in ["its:", "ms-its:", "mk:@msitstore:"] {
        if lower.starts_with(pfx) {
            return url.get(pfx.len()..);
        }
    }
    None
}

unsafe extern "win64" fn proto_info_parse_url(
    _this: PItsProto,
    pwz_url: LPCWSTR,
    parse_action: u32,
    _dw_parse_flags: u32,
    pwz_result: LPWSTR,
    cch_result: u32,
    pcch_result: *mut u32,
    _dw_reserved: u32,
) -> HRESULT {
    if pwz_url.is_null() || pcch_result.is_null() {
        return E_INVALIDARG;
    }
    if parse_action != PARSE_CANONICALIZE && parse_action != PARSE_SECURITY_URL {
        return INET_E_DEFAULT_ACTION;
    }
    let url = read_wide_z(pwz_url, DEFAULT_MAX_STR_LEN);
    let Some(rest) = strip_its_scheme(&url) else {
        return INET_E_DEFAULT_ACTION;
    };
    let out = if parse_action == PARSE_SECURITY_URL {
        let chm_part = rest.split("::").next().unwrap_or(rest);
        format!("file://{}", chm_part.replace('\\', "/"))
    } else {
        url
    };
    let needed = (out.encode_utf16().count() + 1) as u32;
    std::ptr::write_unaligned(pcch_result, needed);
    if pwz_result.is_null() || cch_result < needed {
        return E_OUTOFMEMORY;
    }
    write_wide_z(pwz_result, cch_result as usize, &out);
    S_OK
}

unsafe extern "win64" fn proto_info_combine_url(
    _this: PItsProto,
    pwz_base_url: LPCWSTR,
    pwz_relative_url: LPCWSTR,
    _dw_combine_flags: u32,
    pwz_result: LPWSTR,
    cch_result: u32,
    pcch_result: *mut u32,
    _dw_reserved: u32,
) -> HRESULT {
    if pwz_base_url.is_null() || pwz_relative_url.is_null() || pcch_result.is_null() {
        return E_INVALIDARG;
    }
    let base = read_wide_z(pwz_base_url, DEFAULT_MAX_STR_LEN);
    let rel = read_wide_z(pwz_relative_url, DEFAULT_MAX_STR_LEN);
    let combined = if rel.starts_with('/') {
        if let Some((prefix, _)) = base.split_once("::") {
            format!("{prefix}::{rel}")
        } else {
            format!("{base}{rel}")
        }
    } else if let Some(idx) = base.rfind('/') {
        format!("{}{rel}", base.get(..=idx).unwrap_or(&base))
    } else {
        format!("{base}/{rel}")
    };
    let needed = (combined.encode_utf16().count() + 1) as u32;
    std::ptr::write_unaligned(pcch_result, needed);
    if pwz_result.is_null() || cch_result < needed {
        return E_OUTOFMEMORY;
    }
    write_wide_z(pwz_result, cch_result as usize, &combined);
    S_OK
}

unsafe extern "win64" fn proto_info_compare_url(
    _this: PItsProto,
    pwz_url1: LPCWSTR,
    pwz_url2: LPCWSTR,
    _dw_flags: u32,
) -> HRESULT {
    let u1 = read_wide_z_opt(pwz_url1, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    let u2 = read_wide_z_opt(pwz_url2, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    if u1.eq_ignore_ascii_case(&u2) { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn proto_info_query_info(
    _this: PItsProto,
    _url: LPCWSTR,
    _opt: u32,
    _flags: u32,
    _buf: *mut c_void,
    _cb: u32,
    _pcb: *mut u32,
    _res: u32,
) -> HRESULT {
    E_NOTIMPL
}

fn its_protocol_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            proto_qi as *const () as usize,
            com_add_ref::<ItsProtocolInner> as *const () as usize,
            com_release::<ItsProtocolInner> as *const () as usize,
            proto_info_parse_url as *const () as usize,
            proto_info_combine_url as *const () as usize,
            proto_info_compare_url as *const () as usize,
            proto_info_query_info as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// MSITStore IParseDisplayName (4 slots)
// ---------------------------------------------------------------------------

struct MsitParseInner;

impl Drop for MsitParseInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PMsitParse = *mut ComObj<MsitParseInner>;

unsafe extern "win64" fn msit_qi(
    this: PMsitParse,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IParseDisplayName])
}

unsafe extern "win64" fn msit_parse_display_name(
    _this: PMsitParse,
    _pbc: *mut c_void,
    psz_display_name: LPCWSTR,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk_out);
    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, 0);
    }
    let Some(name) = read_wide_z_opt(psz_display_name, DEFAULT_MAX_STR_LEN) else {
        return MK_E_SYNTAX;
    };
    if strip_its_scheme(&name).is_none() && !name.contains("::") {
        return MK_E_SYNTAX;
    }
    E_NOTIMPL
}

fn msit_parse_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            msit_qi as *const () as usize,
            com_add_ref::<MsitParseInner> as *const () as usize,
            com_release::<MsitParseInner> as *const () as usize,
            msit_parse_display_name as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

struct ItssClassFactory {
    clsid: Guid,
}

impl Drop for ItssClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PItssCf = *mut ComObj<ItssClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PItssCf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PItssCf,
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
    let clsid = ComObj::inner(this).clsid;
    if clsid == CLSID_ITStorage || clsid == CLSID_MSFSStore {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(it_storage_vtbl(), ItStorageInner);
        let hr = its_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else if clsid == CLSID_ITSProtocol {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(its_protocol_vtbl(), ItsProtocolInner);
        let hr = proto_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else if clsid == CLSID_MSITStore {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(msit_parse_vtbl(), MsitParseInner);
        let hr = msit_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

unsafe extern "win64" fn cf_lock_server(_this: PItssCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn itss_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ItssClassFactory> as *const () as usize,
            com_release::<ItssClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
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
    if clsid != CLSID_ITStorage
        && clsid != CLSID_MSFSStore
        && clsid != CLSID_ITSProtocol
        && clsid != CLSID_MSITStore
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(itss_cf_vtbl(), ItssClassFactory { clsid });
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

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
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
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::strings::to_wide_z;

    fn build_synthetic_chm(file_path: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        // Build PMGL chunk (512 bytes)
        let mut chunk = vec![0u8; 512];
        chunk[0..4].copy_from_slice(b"PMGL");
        let mut entry = Vec::new();
        let name_b = file_path.as_bytes();
        entry.push(name_b.len() as u8);
        entry.extend_from_slice(name_b);
        entry.push(0); // space 0 (uncompressed)
        entry.push(0); // offset 0
        entry.push(payload.len() as u8);
        let free_space = (512 - 20 - entry.len()) as u32;
        chunk[4..8].copy_from_slice(&free_space.to_le_bytes());
        chunk[20..20 + entry.len()].copy_from_slice(&entry);

        // ITSP header (84 bytes)
        let mut itsp = vec![0u8; 84];
        itsp[0..4].copy_from_slice(b"ITSP");
        itsp[4..8].copy_from_slice(&1u32.to_le_bytes());
        itsp[8..12].copy_from_slice(&84u32.to_le_bytes());
        itsp[16..20].copy_from_slice(&512u32.to_le_bytes());
        itsp[44..48].copy_from_slice(&1u32.to_le_bytes());

        let dir_offset: u64 = 96;
        let dir_len: u64 = (itsp.len() + chunk.len()) as u64;
        let data_offset: u64 = dir_offset + dir_len;

        // ITSF v3 header (96 bytes)
        let mut itsf = vec![0u8; 96];
        itsf[0..4].copy_from_slice(b"ITSF");
        itsf[4..8].copy_from_slice(&3u32.to_le_bytes());
        itsf[8..12].copy_from_slice(&96u32.to_le_bytes());
        itsf[72..80].copy_from_slice(&dir_offset.to_le_bytes());
        itsf[80..88].copy_from_slice(&dir_len.to_le_bytes());
        itsf[88..96].copy_from_slice(&data_offset.to_le_bytes());

        out.extend_from_slice(&itsf);
        out.extend_from_slice(&itsp);
        out.extend_from_slice(&chunk);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn itss_chm_storage_stream_and_protocol() {
        unsafe {
            let tmp = std::env::temp_dir().join(format!("itss_test_{}.chm", std::process::id()));
            let payload = b"<html>Help Topic</html>";
            let chm = build_synthetic_chm("/topics/index.htm", payload);
            std::fs::write(&tmp, &chm).unwrap();
            let wpath = to_wide_z(tmp.to_str().unwrap());

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_ITStorage, &IID_IClassFactory, &mut cf), S_OK);
            let mut its: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IITStorage as *const Guid as u64, &mut its as *mut _ as u64),
                S_OK
            );

            // StgIsStorageFile returns S_OK for ITSF header
            assert_eq!(com_call_slot(its, 5, wpath.as_ptr() as u64, 0, 0), S_OK);

            // Open CHM as IStorage
            let mut stg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    its,
                    7,
                    &[wpath.as_ptr() as u64, 0, 0, 0, 0, &mut stg as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            assert!(!stg.is_null());

            // Open substorage "topics" -> stream "index.htm"
            let wsub = to_wide_z("topics");
            let mut sub: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    6,
                    &[wsub.as_ptr() as u64, 0, 0, 0, 0, &mut sub as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let wfile = to_wide_z("index.htm");
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    sub,
                    4,
                    &[wfile.as_ptr() as u64, 0, 0, 0, &mut stm as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut rbuf = [0u8; 64];
            let mut nread = 0u32;
            let _ = com_call_slot(stm, 3, rbuf.as_mut_ptr() as u64, 64, &mut nread as *mut _ as u64);
            assert_eq!(&rbuf[..nread as usize], payload);

            com_call_release(stm);
            com_call_release(sub);
            com_call_release(stg);
            com_call_release(its);
            com_call_release(cf);
            let _ = std::fs::remove_file(&tmp);

            // Test ITSProtocol IInternetProtocolInfo::CombineUrl
            let mut pcf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_ITSProtocol, &IID_IClassFactory, &mut pcf), S_OK);
            let mut pinfo: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    pcf,
                    3,
                    0,
                    &IID_IInternetProtocolInfo as *const Guid as u64,
                    &mut pinfo as *mut _ as u64
                ),
                S_OK
            );
            let base = to_wide_z("ms-its:C:\\help.chm::/a/b.htm");
            let rel = to_wide_z("c.htm");
            let mut out = [0u16; 128];
            let mut out_len = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    pinfo,
                    4,
                    &[
                        base.as_ptr() as u64,
                        rel.as_ptr() as u64,
                        0,
                        out.as_mut_ptr() as u64,
                        128,
                        &mut out_len as *mut _ as u64,
                        0,
                    ]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(read_wide_z(out.as_ptr(), 128), "ms-its:C:\\help.chm::/a/c.htm");
            com_call_release(pinfo);
            com_call_release(pcf);

            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(DllInstall(TRUE, std::ptr::null()), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn chm_malformed_header_and_pmgl_overflow_do_not_panic() {
        // 1. v2 header where dir_offset + dir_len overflows u64
        let mut v2 = vec![0u8; 88];
        v2[0..4].copy_from_slice(b"ITSF");
        v2[4..8].copy_from_slice(&2u32.to_le_bytes());
        v2[72..80].copy_from_slice(&u64::MAX.to_le_bytes());
        v2[80..88].copy_from_slice(&16u64.to_le_bytes());
        assert_eq!(ChmArchive::parse(v2).err(), Some(STG_E_INVALIDHEADER));

        // 2. Valid header + ITSP + PMGL chunk whose encint name_len is u64::MAX
        let dir_off = 96usize;
        let dir_hdr_len = 84usize;
        let chunk_size = 64usize;
        let mut raw = vec![0u8; dir_off + dir_hdr_len + chunk_size];
        raw[0..4].copy_from_slice(b"ITSF");
        raw[4..8].copy_from_slice(&3u32.to_le_bytes());
        raw[72..80].copy_from_slice(&(dir_off as u64).to_le_bytes());
        raw[80..88].copy_from_slice(&((dir_hdr_len + chunk_size) as u64).to_le_bytes());
        let raw_len = raw.len() as u64;
        raw[88..96].copy_from_slice(&raw_len.to_le_bytes());
        raw[dir_off..dir_off + 4].copy_from_slice(b"ITSP");
        raw[dir_off + 8..dir_off + 12].copy_from_slice(&(dir_hdr_len as u32).to_le_bytes());
        raw[dir_off + 16..dir_off + 20].copy_from_slice(&(chunk_size as u32).to_le_bytes());
        raw[dir_off + 44..dir_off + 48].copy_from_slice(&1u32.to_le_bytes());
        let pmgl = dir_off + dir_hdr_len;
        raw[pmgl..pmgl + 4].copy_from_slice(b"PMGL");
        // Encode u64::MAX as 10-byte encint at offset +20: 9 bytes of 0xFF + 0x7F
        for i in 0..9 {
            raw[pmgl + 20 + i] = 0xFF;
        }
        raw[pmgl + 29] = 0x7F;
        let arch = ChmArchive::parse(raw).expect("malformed PMGL entry should terminate cleanly");
        assert!(arch.entries.is_empty());
    }
}
