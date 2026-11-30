// Ported from Wine 11.23 dlls/scrrun/ (LGPL-2.1-or-later)
//! `scrrun.dll`: Microsoft Scripting Runtime (`Scripting.FileSystemObject` /
//! `IFileSystem3` backed by our VFS, `Scripting.Dictionary` / `IDictionary`,
//! `ITextStream`, `IFile`, `IFolder`, `IDrive`, collections, and `DoOpenPipeStream`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_release, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::dispex::ScriptVal;
use crate::misc::oleaut32::{
    SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement, SysAllocString, SysFreeString,
    VariantClear, VariantInit,
};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 dlls/scrrun/scrrun.idl)
// ---------------------------------------------------------------------------

pub const CLSID_FileSystemObject: Guid = guid("0d43fe01-f093-11cf-8940-00a0c9054228");
pub const CLSID_Dictionary: Guid = guid("ee09b103-97e0-11cf-978f-00a02463e06f");

pub const IID_IDictionary: Guid = guid("42c642c1-97e1-11cf-978f-00a02463e06f");
pub const IID_IDrive: Guid = guid("c7c3f5a0-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IDriveCollection: Guid = guid("c7c3f5a1-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IFolder: Guid = guid("c7c3f5a2-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IFolderCollection: Guid = guid("c7c3f5a3-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IFile: Guid = guid("c7c3f5a4-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IFileCollection: Guid = guid("c7c3f5a5-88a3-11d0-abcb-00a0c90fffc0");
pub const IID_IFileSystem: Guid = guid("0ab5a3d0-e5b6-11d0-abf5-00a0c90fffc0");
pub const IID_IFileSystem3: Guid = guid("2a0b9d10-4b87-11d3-a97a-00104b365c9f");
pub const IID_ITextStream: Guid = guid("53bad8c1-e718-11cf-893d-00a0c9054228");
pub const IID_IEnumVARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const CTL_E_ILLEGALFUNCTIONCALL: HRESULT = 0x800A_0005u32 as i32;
const CTL_E_FILENOTFOUND: HRESULT = 0x800A_0035u32 as i32;
const CTL_E_BADFILEMODE: HRESULT = 0x800A_0036u32 as i32;
const CTL_E_FILEALREADYEXISTS: HRESULT = 0x800A_003Au32 as i32;
const CTL_E_ENDOFFILE: HRESULT = 0x800A_003Eu32 as i32;
const CTL_E_DEVICEUNAVAILABLE: HRESULT = 0x800A_0044u32 as i32;
const CTL_E_PERMISSIONDENIED: HRESULT = 0x800A_0046u32 as i32;
const CTL_E_PATHNOTFOUND: HRESULT = 0x800A_004Cu32 as i32;
const CTL_E_KEY_ALREADY_EXISTS: HRESULT = 0x800A_01C9u32 as i32;
const CTL_E_ELEMENT_NOT_FOUND: HRESULT = 0x800A_802Bu32 as i32;

const IOMODE_FOR_READING: i32 = 1;
const IOMODE_FOR_WRITING: i32 = 2;
const IOMODE_FOR_APPENDING: i32 = 8;

const COMPARE_BINARY: i32 = 0;
const COMPARE_TEXT: i32 = 1;

const SPECIAL_WINDOWS_FOLDER: i32 = 0;
const SPECIAL_SYSTEM_FOLDER: i32 = 1;
const SPECIAL_TEMP_FOLDER: i32 = 2;

const DRIVE_FIXED: i32 = 2;
const FILE_ATTR_NORMAL: i32 = 0;
const FILE_ATTR_READONLY: i32 = 1;
const FILE_ATTR_DIRECTORY: i32 = 16;
const FILE_ATTR_ARCHIVE: i32 = 32;

const VT_VARIANT: u16 = 12;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static TEMP_COUNTER: AtomicU32 = AtomicU32::new(1);

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn read_bstr_opt(p: *const u16) -> String {
    if p.is_null() { String::new() } else { from_wide(p) }
}

// Generic IDispatch defaults.
unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names_none<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn disp_invoke_none<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// VFS Path Helpers
// ---------------------------------------------------------------------------

fn win_to_host(win_path: &str) -> PathBuf {
    if let Some(p) = crate::path::to_host(win_path) {
        p
    } else {
        PathBuf::from(win_path)
    }
}

fn ensure_win_path(path: &str) -> String {
    if path.is_empty() {
        crate::path::cwd()
    } else {
        crate::path::absolute(path)
    }
}

fn fso_drive_name(path: &str) -> String {
    let norm = path.replace('/', "\\");
    let b = norm.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        norm[..2].to_string()
    } else if let Some(rest) = norm.strip_prefix("\\\\") {
        let mut parts = rest.split('\\');
        if let (Some(srv), Some(share)) = (parts.next(), parts.next()) {
            if !srv.is_empty() && !share.is_empty() {
                return format!("\\\\{srv}\\{share}");
            }
        }
        String::new()
    } else {
        String::new()
    }
}

fn fso_file_name(path: &str) -> String {
    let trimmed = path.replace('/', "\\");
    let trimmed = trimmed.trim_end_matches('\\');
    if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.as_bytes()[1] == b':') {
        return String::new();
    }
    match trimmed.rfind('\\') {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => {
            if let Some(idx) = trimmed.rfind(':') {
                trimmed[idx + 1..].to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

fn fso_parent_folder(path: &str) -> String {
    let norm = path.replace('/', "\\");
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.len() <= 2 && trimmed.as_bytes().get(1) == Some(&b':') {
        return String::new();
    }
    match trimmed.rfind('\\') {
        Some(0) => "\\".to_string(),
        Some(idx) => {
            let parent = &trimmed[..idx];
            if parent.len() == 2 && parent.as_bytes()[1] == b':' {
                format!("{parent}\\")
            } else {
                parent.to_string()
            }
        }
        None => String::new(),
    }
}

fn fso_base_name(path: &str) -> String {
    let fname = fso_file_name(path);
    match fname.rfind('.') {
        Some(idx) => fname[..idx].to_string(),
        None => fname,
    }
}

fn fso_extension_name(path: &str) -> String {
    let fname = fso_file_name(path);
    match fname.rfind('.') {
        Some(idx) => fname[idx + 1..].to_string(),
        None => String::new(),
    }
}

fn fso_build_path(base: &str, name: &str) -> String {
    if base.is_empty() {
        return name.to_string();
    }
    if name.is_empty() {
        return base.to_string();
    }
    let b = base.trim_end_matches(['\\', '/']);
    let n = name.trim_start_matches(['\\', '/']);
    format!("{b}\\{n}")
}

fn map_io_err(err: &std::io::Error) -> HRESULT {
    match err.kind() {
        std::io::ErrorKind::NotFound => CTL_E_FILENOTFOUND,
        std::io::ErrorKind::AlreadyExists => CTL_E_FILEALREADYEXISTS,
        std::io::ErrorKind::PermissionDenied => CTL_E_PERMISSIONDENIED,
        _ => E_FAIL,
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path, overwrite: bool) -> Result<(), HRESULT> {
    if !src.is_dir() {
        return Err(CTL_E_PATHNOTFOUND);
    }
    if dst.exists() && !overwrite {
        return Err(CTL_E_FILEALREADYEXISTS);
    }
    fs::create_dir_all(dst).map_err(|e| map_io_err(&e))?;
    for entry in fs::read_dir(src).map_err(|e| map_io_err(&e))? {
        let entry = entry.map_err(|e| map_io_err(&e))?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if sp.is_dir() {
            copy_dir_recursive(&sp, &dp, overwrite)?;
        } else {
            if dp.exists() && !overwrite {
                return Err(CTL_E_FILEALREADYEXISTS);
            }
            fs::copy(&sp, &dp).map_err(|e| map_io_err(&e))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// IEnumVARIANT Helper (for IDictionary::_NewEnum & collections)
// ---------------------------------------------------------------------------

struct EnumVariantInner {
    items: Vec<ScriptVal>,
    pos: Mutex<usize>,
}

impl Drop for EnumVariantInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PEnumVar = *mut ComObj<EnumVariantInner>;

unsafe extern "win64" fn ev_qi(this: PEnumVar, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumVARIANT])
}

unsafe extern "win64" fn ev_next(
    this: PEnumVar,
    celt: u32,
    rgvar: *mut u8,
    pfetched: *mut u32,
) -> HRESULT {
    if !pfetched.is_null() {
        std::ptr::write_unaligned(pfetched, 0);
    }
    if this.is_null() || (celt > 0 && rgvar.is_null()) {
        return E_INVALIDARG;
    }
    let slice: Vec<ScriptVal> = {
        let inner = ComObj::inner(this);
        let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.items.len().saturating_sub(*p);
        let n = (celt as usize).min(avail);
        let items = inner.items[*p..*p + n].to_vec();
        *p += n;
        items
    };
    for (i, v) in slice.iter().enumerate() {
        let hr = v.write_to_variant(rgvar.add(i * 24));
        if hr < 0 {
            return hr;
        }
    }
    if !pfetched.is_null() {
        std::ptr::write_unaligned(pfetched, slice.len() as u32);
    }
    if slice.len() == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ev_skip(this: PEnumVar, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.items.len().saturating_sub(*p);
    let step = (celt as usize).min(avail);
    *p += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ev_reset(this: PEnumVar) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ev_clone(this: PEnumVar, ppenum: *mut *mut c_void) -> HRESULT {
    if this.is_null() || ppenum.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = new_enum_variant(inner.items.clone(), pos);
    std::ptr::write_unaligned(ppenum, cloned);
    S_OK
}

fn enum_variant_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ev_qi as *const () as usize,
            com_add_ref::<EnumVariantInner> as *const () as usize,
            com_release::<EnumVariantInner> as *const () as usize,
            ev_next as *const () as usize,
            ev_skip as *const () as usize,
            ev_reset as *const () as usize,
            ev_clone as *const () as usize,
        ]
    })
}

fn new_enum_variant(items: Vec<ScriptVal>, pos: usize) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_variant_vtbl(),
        EnumVariantInner {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IDictionary (22 slots: 0..7 IDispatch + 7..21 IDictionary)
// ---------------------------------------------------------------------------

struct DictEntry {
    key: ScriptVal,
    val: ScriptVal,
}

struct DictState {
    compare_mode: i32,
    entries: Vec<DictEntry>,
}

struct DictInner {
    state: Mutex<DictState>,
}

impl Drop for DictInner {
    fn drop(&mut self) {
        let old: Vec<DictEntry> = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut g.entries)
        };
        drop(old);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDict = *mut ComObj<DictInner>;

fn dict_keys_equal(a: &ScriptVal, b: &ScriptVal, compare_mode: i32) -> bool {
    match (a, b) {
        (ScriptVal::Empty, ScriptVal::Empty) | (ScriptVal::Null, ScriptVal::Null) => true,
        (ScriptVal::Bool(x), ScriptVal::Bool(y)) => x == y,
        (ScriptVal::Int(x), ScriptVal::Int(y)) => x == y,
        (ScriptVal::Int(_) | ScriptVal::Float(_), ScriptVal::Int(_) | ScriptVal::Float(_)) => {
            a.as_f64() == b.as_f64()
        }
        (ScriptVal::Str(x), ScriptVal::Str(y)) => {
            if compare_mode == COMPARE_TEXT {
                x.eq_ignore_ascii_case(y)
            } else {
                x == y
            }
        }
        _ => false,
    }
}

fn dict_hash_key(k: &ScriptVal, compare_mode: i32) -> i32 {
    let mut h: u32 = 2166136261;
    let s = k.to_js_string();
    for b in s.bytes() {
        let c = if compare_mode == COMPARE_TEXT { b.to_ascii_lowercase() } else { b };
        h ^= c as u32;
        h = h.wrapping_mul(16777619);
    }
    (h & 0x7FFF_FFFF) as i32
}

unsafe fn vec_to_variant_safearray(vals: &[ScriptVal], out_var: *mut u8) -> HRESULT {
    if out_var.is_null() {
        return E_POINTER;
    }
    VariantInit(out_var);
    let psa = SafeArrayCreateVector(VT_VARIANT, 0, vals.len() as u32);
    if psa.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, v) in vals.iter().enumerate() {
        let mut elem = [0u8; 24];
        let hr = v.write_to_variant(elem.as_mut_ptr());
        if hr < 0 {
            let _ = SafeArrayDestroy(psa);
            return hr;
        }
        let idx = i as i32;
        let hr2 = SafeArrayPutElement(psa, &idx, elem.as_ptr() as *const c_void);
        let _ = VariantClear(elem.as_mut_ptr());
        if hr2 < 0 {
            let _ = SafeArrayDestroy(psa);
            return hr2;
        }
    }
    std::ptr::write_unaligned(out_var as *mut u16, 0x2000 | VT_VARIANT); // VT_ARRAY | VT_VARIANT
    std::ptr::write_unaligned(out_var.add(8) as *mut *mut u8, psa);
    S_OK
}

unsafe extern "win64" fn dict_qi(this: PDict, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IDictionary])
}

unsafe extern "win64" fn dict_put_item(
    this: PDict,
    key: *const u8,
    item: *const u8,
) -> HRESULT {
    if this.is_null() || key.is_null() || item.is_null() {
        return E_INVALIDARG;
    }
    let k = ScriptVal::from_variant(key);
    let v = ScriptVal::from_variant(item);
    let old = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = g.compare_mode;
        if let Some(e) = g.entries.iter_mut().find(|e| dict_keys_equal(&e.key, &k, mode)) {
            Some(std::mem::replace(&mut e.val, v))
        } else {
            g.entries.push(DictEntry { key: k, val: v });
            None
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn dict_get_item(
    this: PDict,
    key: *const u8,
    out_item: *mut u8,
) -> HRESULT {
    if this.is_null() || key.is_null() || out_item.is_null() {
        return E_POINTER;
    }
    let k = ScriptVal::from_variant(key);
    let found = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = g.compare_mode;
        if let Some(e) = g.entries.iter().find(|e| dict_keys_equal(&e.key, &k, mode)) {
            e.val.clone()
        } else {
            // Windows/Wine Scripting.Dictionary::get_Item inserts VT_EMPTY when missing.
            g.entries.push(DictEntry { key: k, val: ScriptVal::Empty });
            ScriptVal::Empty
        }
    };
    found.write_to_variant(out_item)
}

unsafe extern "win64" fn dict_add(this: PDict, key: *const u8, item: *const u8) -> HRESULT {
    if this.is_null() || key.is_null() || item.is_null() {
        return E_INVALIDARG;
    }
    let k = ScriptVal::from_variant(key);
    let v = ScriptVal::from_variant(item);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mode = g.compare_mode;
    if g.entries.iter().any(|e| dict_keys_equal(&e.key, &k, mode)) {
        drop(g);
        drop(k);
        drop(v);
        return CTL_E_KEY_ALREADY_EXISTS;
    }
    g.entries.push(DictEntry { key: k, val: v });
    S_OK
}

unsafe extern "win64" fn dict_get_count(this: PDict, pcount: *mut i32) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return E_POINTER;
    }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).entries.len() as i32;
    std::ptr::write_unaligned(pcount, n);
    S_OK
}

unsafe extern "win64" fn dict_exists(this: PDict, key: *const u8, pexists: *mut i16) -> HRESULT {
    if this.is_null() || key.is_null() || pexists.is_null() {
        return E_POINTER;
    }
    let k = ScriptVal::from_variant(key);
    let hit = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.entries.iter().any(|e| dict_keys_equal(&e.key, &k, g.compare_mode))
    };
    drop(k);
    std::ptr::write_unaligned(pexists, if hit { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn dict_items(this: PDict, out: *mut u8) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let vals: Vec<ScriptVal> = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.entries.iter().map(|e| e.val.clone()).collect()
    };
    vec_to_variant_safearray(&vals, out)
}

unsafe extern "win64" fn dict_put_key(this: PDict, key: *const u8, new_key: *const u8) -> HRESULT {
    if this.is_null() || key.is_null() || new_key.is_null() {
        return E_INVALIDARG;
    }
    let k = ScriptVal::from_variant(key);
    let nk = ScriptVal::from_variant(new_key);
    let res = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = g.compare_mode;
        if g.entries.iter().any(|e| dict_keys_equal(&e.key, &nk, mode)) {
            Err(CTL_E_KEY_ALREADY_EXISTS)
        } else if let Some(e) = g.entries.iter_mut().find(|e| dict_keys_equal(&e.key, &k, mode)) {
            Ok(std::mem::replace(&mut e.key, nk))
        } else {
            Err(CTL_E_ELEMENT_NOT_FOUND)
        }
    };
    drop(k);
    match res {
        Ok(old_k) => {
            drop(old_k);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dict_keys(this: PDict, out: *mut u8) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let keys: Vec<ScriptVal> = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.entries.iter().map(|e| e.key.clone()).collect()
    };
    vec_to_variant_safearray(&keys, out)
}

unsafe extern "win64" fn dict_remove(this: PDict, key: *const u8) -> HRESULT {
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let k = ScriptVal::from_variant(key);
    let removed = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = g.compare_mode;
        g.entries
            .iter()
            .position(|e| dict_keys_equal(&e.key, &k, mode))
            .map(|idx| g.entries.remove(idx))
    };
    drop(k);
    match removed {
        Some(entry) => {
            drop(entry);
            S_OK
        }
        None => CTL_E_ELEMENT_NOT_FOUND,
    }
}

unsafe extern "win64" fn dict_remove_all(this: PDict) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old: Vec<DictEntry> = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut g.entries)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn dict_put_compare_mode(this: PDict, mode: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !g.entries.is_empty() {
        return CTL_E_ILLEGALFUNCTIONCALL;
    }
    g.compare_mode = mode;
    S_OK
}

unsafe extern "win64" fn dict_get_compare_mode(this: PDict, pmode: *mut i32) -> HRESULT {
    if this.is_null() || pmode.is_null() {
        return E_POINTER;
    }
    let m = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).compare_mode;
    std::ptr::write_unaligned(pmode, m);
    S_OK
}

unsafe extern "win64" fn dict_new_enum(this: PDict, ppunk: *mut *mut c_void) -> HRESULT {
    if this.is_null() || ppunk.is_null() {
        return E_POINTER;
    }
    let keys: Vec<ScriptVal> = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.entries.iter().map(|e| e.key.clone()).collect()
    };
    std::ptr::write_unaligned(ppunk, new_enum_variant(keys, 0));
    S_OK
}

unsafe extern "win64" fn dict_hash_val(this: PDict, key: *const u8, out: *mut u8) -> HRESULT {
    if this.is_null() || key.is_null() || out.is_null() {
        return E_POINTER;
    }
    let k = ScriptVal::from_variant(key);
    let mode = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).compare_mode;
    let h = dict_hash_key(&k, mode);
    drop(k);
    ScriptVal::Int(h).write_to_variant(out)
}

fn dictionary_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dict_qi as *const () as usize,                                   // 0
            com_add_ref::<DictInner> as *const () as usize,                  // 1
            com_release::<DictInner> as *const () as usize,                  // 2
            disp_get_type_info_count::<DictInner> as *const () as usize,     // 3
            disp_get_type_info::<DictInner> as *const () as usize,           // 4
            disp_get_ids_of_names_none::<DictInner> as *const () as usize,   // 5
            disp_invoke_none::<DictInner> as *const () as usize,             // 6
            dict_put_item as *const () as usize,                             // 7: putref_Item
            dict_put_item as *const () as usize,                             // 8: put_Item
            dict_get_item as *const () as usize,                             // 9: get_Item
            dict_add as *const () as usize,                                  // 10: Add
            dict_get_count as *const () as usize,                            // 11: get_Count
            dict_exists as *const () as usize,                               // 12: Exists
            dict_items as *const () as usize,                                // 13: Items
            dict_put_key as *const () as usize,                              // 14: put_Key
            dict_keys as *const () as usize,                                 // 15: Keys
            dict_remove as *const () as usize,                               // 16: Remove
            dict_remove_all as *const () as usize,                           // 17: RemoveAll
            dict_put_compare_mode as *const () as usize,                     // 18: put_CompareMode
            dict_get_compare_mode as *const () as usize,                     // 19: get_CompareMode
            dict_new_enum as *const () as usize,                             // 20: _NewEnum
            dict_hash_val as *const () as usize,                             // 21: get_HashVal
        ]
    })
}

// ---------------------------------------------------------------------------
// ITextStream (20 slots: 0..7 IDispatch + 7..19 ITextStream)
// ---------------------------------------------------------------------------

struct TextStreamState {
    mode: i32,
    unicode: bool,
    closed: bool,
    host_path: Option<PathBuf>,
    read_chars: Vec<char>,
    read_pos: usize,
    line: i32,
    column: i32,
    write_buf: String,
}

impl TextStreamState {
    fn flush(&mut self) -> Result<(), HRESULT> {
        if self.mode == IOMODE_FOR_READING {
            return Ok(());
        }
        let Some(ref path) = self.host_path else {
            return Ok(());
        };
        if self.write_buf.is_empty() {
            return Ok(());
        }
        let mut opts = OpenOptions::new();
        opts.create(true);
        if self.mode == IOMODE_FOR_APPENDING {
            opts.append(true);
        } else {
            opts.write(true).append(true);
        }
        let mut f = opts.open(path).map_err(|e| map_io_err(&e))?;
        if self.unicode {
            let bytes: Vec<u8> = self.write_buf.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            f.write_all(&bytes).map_err(|e| map_io_err(&e))?;
        } else {
            f.write_all(self.write_buf.as_bytes()).map_err(|e| map_io_err(&e))?;
        }
        self.write_buf.clear();
        Ok(())
    }
}

struct TextStreamInner {
    state: Mutex<TextStreamState>,
}

impl Drop for TextStreamInner {
    fn drop(&mut self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.closed {
            let _ = g.flush();
            g.closed = true;
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PTextStream = *mut ComObj<TextStreamInner>;

fn decode_text_bytes(bytes: &[u8], unicode: bool) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if unicode {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn new_text_stream_file(host_path: PathBuf, mode: i32, create: bool, unicode: bool) -> Result<*mut c_void, HRESULT> {
    let read_chars = match mode {
        IOMODE_FOR_READING => {
            if !host_path.exists() {
                if create {
                    fs::write(&host_path, &[]).map_err(|e| map_io_err(&e))?;
                } else {
                    return Err(CTL_E_FILENOTFOUND);
                }
            }
            let bytes = fs::read(&host_path).map_err(|e| map_io_err(&e))?;
            decode_text_bytes(&bytes, unicode).chars().collect()
        }
        IOMODE_FOR_WRITING => {
            if !create && !host_path.exists() {
                return Err(CTL_E_FILENOTFOUND);
            }
            let init_bytes: &[u8] = if unicode { &[0xFF, 0xFE] } else { &[] };
            fs::write(&host_path, init_bytes).map_err(|e| map_io_err(&e))?;
            Vec::new()
        }
        IOMODE_FOR_APPENDING => {
            if !host_path.exists() {
                if !create {
                    return Err(CTL_E_FILENOTFOUND);
                }
                let init_bytes: &[u8] = if unicode { &[0xFF, 0xFE] } else { &[] };
                fs::write(&host_path, init_bytes).map_err(|e| map_io_err(&e))?;
            }
            Vec::new()
        }
        _ => return Err(E_INVALIDARG),
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Ok(ComObj::new(
        text_stream_vtbl(),
        TextStreamInner {
            state: Mutex::new(TextStreamState {
                mode,
                unicode,
                closed: false,
                host_path: Some(host_path),
                read_chars,
                read_pos: 0,
                line: 1,
                column: 1,
                write_buf: String::new(),
            }),
        },
    ) as *mut c_void)
}

unsafe extern "win64" fn ts_qi(this: PTextStream, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITextStream])
}
unsafe extern "win64" fn ts_get_line(this: PTextStream, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let line = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).line;
    std::ptr::write_unaligned(out, line);
    S_OK
}
unsafe extern "win64" fn ts_get_column(this: PTextStream, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let col = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).column;
    std::ptr::write_unaligned(out, col);
    S_OK
}
unsafe extern "win64" fn ts_at_eos(this: PTextStream, out: *mut i16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    let eos = g.read_pos >= g.read_chars.len();
    std::ptr::write_unaligned(out, if eos { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn ts_at_eol(this: PTextStream, out: *mut i16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    let eol = g.read_pos >= g.read_chars.len()
        || g.read_chars[g.read_pos] == '\n'
        || g.read_chars[g.read_pos] == '\r';
    std::ptr::write_unaligned(out, if eol { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn ts_read(this: PTextStream, chars: i32, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if chars < 0 {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    if g.read_pos >= g.read_chars.len() {
        return CTL_E_ENDOFFILE;
    }
    let end = (g.read_pos + chars as usize).min(g.read_chars.len());
    let mut s = String::new();
    for i in g.read_pos..end {
        let ch = g.read_chars[i];
        s.push(ch);
        if ch == '\n' {
            g.line += 1;
            g.column = 1;
        } else {
            g.column += 1;
        }
    }
    g.read_pos = end;
    drop(g);
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn ts_read_line(this: PTextStream, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    if g.read_pos >= g.read_chars.len() {
        return CTL_E_ENDOFFILE;
    }
    let mut s = String::new();
    while g.read_pos < g.read_chars.len() {
        let ch = g.read_chars[g.read_pos];
        g.read_pos += 1;
        if ch == '\r' {
            if g.read_pos < g.read_chars.len() && g.read_chars[g.read_pos] == '\n' {
                g.read_pos += 1;
            }
            g.line += 1;
            g.column = 1;
            break;
        } else if ch == '\n' {
            g.line += 1;
            g.column = 1;
            break;
        } else {
            s.push(ch);
            g.column += 1;
        }
    }
    drop(g);
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn ts_read_all(this: PTextStream, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    if g.read_pos >= g.read_chars.len() {
        return CTL_E_ENDOFFILE;
    }
    let s: String = g.read_chars[g.read_pos..].iter().collect();
    for ch in s.chars() {
        if ch == '\n' {
            g.line += 1;
            g.column = 1;
        } else {
            g.column += 1;
        }
    }
    g.read_pos = g.read_chars.len();
    drop(g);
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn ts_write(this: PTextStream, text: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_bstr_opt(text);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode == IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    for ch in s.chars() {
        if ch == '\n' {
            g.line += 1;
            g.column = 1;
        } else {
            g.column += 1;
        }
    }
    g.write_buf.push_str(&s);
    if let Err(hr) = g.flush() {
        return hr;
    }
    S_OK
}
unsafe extern "win64" fn ts_write_line(this: PTextStream, text: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut s = read_bstr_opt(text);
    s.push_str("\r\n");
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode == IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    g.line += 1;
    g.column = 1;
    g.write_buf.push_str(&s);
    if let Err(hr) = g.flush() {
        return hr;
    }
    S_OK
}
unsafe extern "win64" fn ts_write_blank_lines(this: PTextStream, lines: i32) -> HRESULT {
    if this.is_null() || lines < 0 {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode == IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    for _ in 0..lines {
        g.write_buf.push_str("\r\n");
        g.line += 1;
        g.column = 1;
    }
    if let Err(hr) = g.flush() {
        return hr;
    }
    S_OK
}
unsafe extern "win64" fn ts_skip(this: PTextStream, chars: i32) -> HRESULT {
    if this.is_null() || chars < 0 {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    let end = (g.read_pos + chars as usize).min(g.read_chars.len());
    for i in g.read_pos..end {
        if g.read_chars[i] == '\n' {
            g.line += 1;
            g.column = 1;
        } else {
            g.column += 1;
        }
    }
    g.read_pos = end;
    S_OK
}
unsafe extern "win64" fn ts_skip_line(this: PTextStream) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.closed || g.mode != IOMODE_FOR_READING {
        return CTL_E_BADFILEMODE;
    }
    while g.read_pos < g.read_chars.len() {
        let ch = g.read_chars[g.read_pos];
        g.read_pos += 1;
        if ch == '\r' {
            if g.read_pos < g.read_chars.len() && g.read_chars[g.read_pos] == '\n' {
                g.read_pos += 1;
            }
            g.line += 1;
            g.column = 1;
            break;
        } else if ch == '\n' {
            g.line += 1;
            g.column = 1;
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn ts_close(this: PTextStream) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !g.closed {
        let _ = g.flush();
        g.closed = true;
    }
    S_OK
}

fn text_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ts_qi as *const () as usize,                                        // 0
            com_add_ref::<TextStreamInner> as *const () as usize,               // 1
            com_release::<TextStreamInner> as *const () as usize,               // 2
            disp_get_type_info_count::<TextStreamInner> as *const () as usize,  // 3
            disp_get_type_info::<TextStreamInner> as *const () as usize,        // 4
            disp_get_ids_of_names_none::<TextStreamInner> as *const () as usize,// 5
            disp_invoke_none::<TextStreamInner> as *const () as usize,          // 6
            ts_get_line as *const () as usize,                                  // 7
            ts_get_column as *const () as usize,                                // 8
            ts_at_eos as *const () as usize,                                    // 9
            ts_at_eol as *const () as usize,                                    // 10
            ts_read as *const () as usize,                                      // 11
            ts_read_line as *const () as usize,                                 // 12
            ts_read_all as *const () as usize,                                  // 13
            ts_write as *const () as usize,                                     // 14
            ts_write_line as *const () as usize,                                // 15
            ts_write_blank_lines as *const () as usize,                         // 16
            ts_skip as *const () as usize,                                      // 17
            ts_skip_line as *const () as usize,                                 // 18
            ts_close as *const () as usize,                                     // 19
        ]
    })
}

// ---------------------------------------------------------------------------
// IDrive (20 slots), IFolder (28 slots), IFile (25 slots), & Collections
// ---------------------------------------------------------------------------

struct DriveInner {
    letter: char,
    vol_name: Mutex<String>,
}
impl Drop for DriveInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PDrive = *mut ComObj<DriveInner>;

unsafe extern "win64" fn drv_qi(this: PDrive, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IDrive])
}
unsafe extern "win64" fn drv_get_path(this: PDrive, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_bstr_out(out, &format!("{}:", ComObj::inner(this).letter))
}
unsafe extern "win64" fn drv_get_letter(this: PDrive, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_bstr_out(out, &ComObj::inner(this).letter.to_string())
}
unsafe extern "win64" fn drv_get_share(_this: PDrive, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "")
}
unsafe extern "win64" fn drv_get_type(_this: PDrive, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, DRIVE_FIXED);
    S_OK
}
unsafe extern "win64" fn drv_get_root(this: PDrive, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let root = format!("{}:\\", ComObj::inner(this).letter);
    std::ptr::write_unaligned(out, new_folder_obj(root));
    S_OK
}
unsafe extern "win64" fn drv_get_space(_this: PDrive, out: *mut u8) -> HRESULT {
    ScriptVal::Float(64.0 * 1024.0 * 1024.0 * 1024.0).write_to_variant(out)
}
unsafe extern "win64" fn drv_get_vol_name(this: PDrive, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).vol_name.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn drv_put_vol_name(this: PDrive, v: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    *ComObj::inner(this).vol_name.lock().unwrap_or_else(|e| e.into_inner()) = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn drv_get_fs(_this: PDrive, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "NTFS")
}
unsafe extern "win64" fn drv_get_serial(_this: PDrive, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0x1234_5678);
    S_OK
}
unsafe extern "win64" fn drv_is_ready(_this: PDrive, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}

fn drive_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            drv_qi as *const () as usize,
            com_add_ref::<DriveInner> as *const () as usize,
            com_release::<DriveInner> as *const () as usize,
            disp_get_type_info_count::<DriveInner> as *const () as usize,
            disp_get_type_info::<DriveInner> as *const () as usize,
            disp_get_ids_of_names_none::<DriveInner> as *const () as usize,
            disp_invoke_none::<DriveInner> as *const () as usize,
            drv_get_path as *const () as usize,
            drv_get_letter as *const () as usize,
            drv_get_share as *const () as usize,
            drv_get_type as *const () as usize,
            drv_get_root as *const () as usize,
            drv_get_space as *const () as usize,
            drv_get_space as *const () as usize,
            drv_get_space as *const () as usize,
            drv_get_vol_name as *const () as usize,
            drv_put_vol_name as *const () as usize,
            drv_get_fs as *const () as usize,
            drv_get_serial as *const () as usize,
            drv_is_ready as *const () as usize,
        ]
    })
}

fn new_drive_obj(letter: char) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        drive_vtbl(),
        DriveInner {
            letter: letter.to_ascii_uppercase(),
            vol_name: Mutex::new("Local Disk".to_string()),
        },
    ) as *mut c_void
}

// IDriveCollection (10 slots)
struct DriveColInner {
    drives: Vec<char>,
}
impl Drop for DriveColInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PDriveCol = *mut ComObj<DriveColInner>;
unsafe extern "win64" fn dcol_qi(this: PDriveCol, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IDriveCollection])
}
unsafe extern "win64" fn dcol_item(this: PDriveCol, key: *const u8, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let kv = ScriptVal::from_variant(key);
    let s = kv.to_js_string();
    let Some(ch) = s.chars().next().map(|c| c.to_ascii_uppercase()) else {
        return CTL_E_DEVICEUNAVAILABLE;
    };
    if ComObj::inner(this).drives.contains(&ch) {
        std::ptr::write_unaligned(out, new_drive_obj(ch));
        S_OK
    } else {
        CTL_E_DEVICEUNAVAILABLE
    }
}
unsafe extern "win64" fn dcol_new_enum(_this: PDriveCol, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_enum_variant(Vec::new(), 0));
    S_OK
}
unsafe extern "win64" fn dcol_count(this: PDriveCol, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).drives.len() as i32);
    S_OK
}
fn drive_col_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dcol_qi as *const () as usize,
            com_add_ref::<DriveColInner> as *const () as usize,
            com_release::<DriveColInner> as *const () as usize,
            disp_get_type_info_count::<DriveColInner> as *const () as usize,
            disp_get_type_info::<DriveColInner> as *const () as usize,
            disp_get_ids_of_names_none::<DriveColInner> as *const () as usize,
            disp_invoke_none::<DriveColInner> as *const () as usize,
            dcol_item as *const () as usize,
            dcol_new_enum as *const () as usize,
            dcol_count as *const () as usize,
        ]
    })
}

// IFolderCollection (11 slots) & IFileCollection (10 slots)
struct PathColInner {
    dir_win: String,
    is_folder: bool,
    entries: Vec<String>,
}
impl Drop for PathColInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PPathCol = *mut ComObj<PathColInner>;
unsafe extern "win64" fn fcol_qi(this: PPathCol, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() { write_null_out(ppv); return E_INVALIDARG; }
    if ComObj::inner(this).is_folder {
        qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IFolderCollection])
    } else {
        qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IFileCollection])
    }
}
unsafe extern "win64" fn fcol_add(this: PPathCol, name: *const u16, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let n = read_bstr_opt(name);
    let full = fso_build_path(&ComObj::inner(this).dir_win, &n);
    let host = win_to_host(&full);
    if host.exists() {
        return CTL_E_FILEALREADYEXISTS;
    }
    if let Err(e) = fs::create_dir(&host) {
        return map_io_err(&e);
    }
    std::ptr::write_unaligned(out, new_folder_obj(full));
    S_OK
}
unsafe extern "win64" fn fcol_item(this: PPathCol, key: *const u8, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let kv = ScriptVal::from_variant(key);
    let target = kv.to_js_string();
    let inner = ComObj::inner(this);
    let Some(found) = inner.entries.iter().find(|p| fso_file_name(p).eq_ignore_ascii_case(&target)) else {
        return if inner.is_folder { CTL_E_PATHNOTFOUND } else { CTL_E_FILENOTFOUND };
    };
    let obj = if inner.is_folder { new_folder_obj(found.clone()) } else { new_file_obj(found.clone()) };
    std::ptr::write_unaligned(out, obj);
    S_OK
}
unsafe extern "win64" fn fcol_new_enum(_this: PPathCol, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_enum_variant(Vec::new(), 0));
    S_OK
}
unsafe extern "win64" fn fcol_count(this: PPathCol, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).entries.len() as i32);
    S_OK
}
fn folder_col_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fcol_qi as *const () as usize,
            com_add_ref::<PathColInner> as *const () as usize,
            com_release::<PathColInner> as *const () as usize,
            disp_get_type_info_count::<PathColInner> as *const () as usize,
            disp_get_type_info::<PathColInner> as *const () as usize,
            disp_get_ids_of_names_none::<PathColInner> as *const () as usize,
            disp_invoke_none::<PathColInner> as *const () as usize,
            fcol_add as *const () as usize,
            fcol_item as *const () as usize,
            fcol_new_enum as *const () as usize,
            fcol_count as *const () as usize,
        ]
    })
}
fn file_col_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fcol_qi as *const () as usize,
            com_add_ref::<PathColInner> as *const () as usize,
            com_release::<PathColInner> as *const () as usize,
            disp_get_type_info_count::<PathColInner> as *const () as usize,
            disp_get_type_info::<PathColInner> as *const () as usize,
            disp_get_ids_of_names_none::<PathColInner> as *const () as usize,
            disp_invoke_none::<PathColInner> as *const () as usize,
            fcol_item as *const () as usize,
            fcol_new_enum as *const () as usize,
            fcol_count as *const () as usize,
        ]
    })
}

fn new_path_collection(dir_win: &str, is_folder: bool) -> *mut c_void {
    let host = win_to_host(dir_win);
    let mut entries = Vec::new();
    if let Ok(rd) = fs::read_dir(&host) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if (is_folder && p.is_dir()) || (!is_folder && p.is_file()) {
                if let Some(name) = entry.file_name().to_str() {
                    entries.push(fso_build_path(dir_win, name));
                }
            }
        }
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let vtbl = if is_folder { folder_col_vtbl() } else { file_col_vtbl() };
    ComObj::new(
        vtbl,
        PathColInner {
            dir_win: dir_win.to_string(),
            is_folder,
            entries,
        },
    ) as *mut c_void
}

// IFolder (28 slots: 0..7 IDispatch + 7..27 IFolder)
struct FolderInner {
    win_path: Mutex<String>,
}
impl Drop for FolderInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFolder = *mut ComObj<FolderInner>;

unsafe extern "win64" fn fld_qi(this: PFolder, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IFolder])
}
unsafe extern "win64" fn fld_get_path(this: PFolder, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn fld_get_name(this: PFolder, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_bstr_out(out, &fso_file_name(&s))
}
unsafe extern "win64" fn fld_put_name(this: PFolder, name: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let new_name = read_bstr_opt(name);
    let mut g = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner());
    let parent = fso_parent_folder(&g);
    let new_win = fso_build_path(&parent, &new_name);
    if let Err(e) = fs::rename(win_to_host(&g), win_to_host(&new_win)) {
        return map_io_err(&e);
    }
    *g = new_win;
    S_OK
}
unsafe extern "win64" fn fld_get_drive(this: PFolder, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ch = s.chars().next().unwrap_or('C');
    std::ptr::write_unaligned(out, new_drive_obj(ch));
    S_OK
}
unsafe extern "win64" fn fld_get_parent(this: PFolder, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let p = fso_parent_folder(&s);
    if p.is_empty() {
        return S_OK;
    }
    std::ptr::write_unaligned(out, new_folder_obj(p));
    S_OK
}
unsafe extern "win64" fn fld_get_attrs(_this: PFolder, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, FILE_ATTR_DIRECTORY);
    S_OK
}
unsafe extern "win64" fn fld_put_attrs(_this: PFolder, _a: i32) -> HRESULT { S_OK }
unsafe extern "win64" fn fld_get_date(_this: PFolder, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0.0);
    S_OK
}
unsafe extern "win64" fn fld_get_type(_this: PFolder, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "File Folder")
}
unsafe extern "win64" fn fld_delete(this: PFolder, _force: i16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    fs::remove_dir_all(win_to_host(&s)).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fld_copy(this: PFolder, dest: *const u16, overwrite: i16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let d = ensure_win_path(&read_bstr_opt(dest));
    copy_dir_recursive(&win_to_host(&s), &win_to_host(&d), overwrite != 0).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fld_move(this: PFolder, dest: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let d = ensure_win_path(&read_bstr_opt(dest));
    let mut g = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = fs::rename(win_to_host(&g), win_to_host(&d)) {
        return map_io_err(&e);
    }
    *g = d;
    S_OK
}
unsafe extern "win64" fn fld_is_root(this: PFolder, out: *mut i16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let is_root = s.len() <= 3 && s.ends_with('\\');
    std::ptr::write_unaligned(out, if is_root { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fld_get_size(this: PFolder, out: *mut u8) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(win_to_host(&s)) {
        for e in rd.filter_map(|e| e.ok()) {
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    total = total.saturating_add(m.len());
                }
            }
        }
    }
    ScriptVal::Float(total as f64).write_to_variant(out)
}
unsafe extern "win64" fn fld_get_subfolders(this: PFolder, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, new_path_collection(&s, true));
    S_OK
}
unsafe extern "win64" fn fld_get_files(this: PFolder, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, new_path_collection(&s, false));
    S_OK
}
unsafe extern "win64" fn fld_create_text_file(
    this: PFolder,
    fname: *const u16,
    overwrite: i16,
    unicode: i16,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let base = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let full = fso_build_path(&base, &read_bstr_opt(fname));
    let host = win_to_host(&full);
    if host.exists() && overwrite == 0 {
        return CTL_E_FILEALREADYEXISTS;
    }
    match new_text_stream_file(host, IOMODE_FOR_WRITING, true, unicode != 0) {
        Ok(ts) => {
            std::ptr::write_unaligned(out, ts);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn folder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 28]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fld_qi as *const () as usize,                                      // 0
            com_add_ref::<FolderInner> as *const () as usize,                  // 1
            com_release::<FolderInner> as *const () as usize,                  // 2
            disp_get_type_info_count::<FolderInner> as *const () as usize,     // 3
            disp_get_type_info::<FolderInner> as *const () as usize,           // 4
            disp_get_ids_of_names_none::<FolderInner> as *const () as usize,   // 5
            disp_invoke_none::<FolderInner> as *const () as usize,             // 6
            fld_get_path as *const () as usize,                                // 7: Path
            fld_get_name as *const () as usize,                                // 8: get_Name
            fld_put_name as *const () as usize,                                // 9: put_Name
            fld_get_path as *const () as usize,                                // 10: ShortPath
            fld_get_name as *const () as usize,                                // 11: ShortName
            fld_get_drive as *const () as usize,                               // 12: Drive
            fld_get_parent as *const () as usize,                              // 13: ParentFolder
            fld_get_attrs as *const () as usize,                               // 14: get_Attributes
            fld_put_attrs as *const () as usize,                               // 15: put_Attributes
            fld_get_date as *const () as usize,                                // 16: DateCreated
            fld_get_date as *const () as usize,                                // 17: DateLastModified
            fld_get_date as *const () as usize,                                // 18: DateLastAccessed
            fld_get_type as *const () as usize,                                // 19: Type
            fld_delete as *const () as usize,                                  // 20: Delete
            fld_copy as *const () as usize,                                    // 21: Copy
            fld_move as *const () as usize,                                    // 22: Move
            fld_is_root as *const () as usize,                                 // 23: IsRootFolder
            fld_get_size as *const () as usize,                                // 24: Size
            fld_get_subfolders as *const () as usize,                          // 25: SubFolders
            fld_get_files as *const () as usize,                               // 26: Files
            fld_create_text_file as *const () as usize,                        // 27: CreateTextFile
        ]
    })
}

fn new_folder_obj(win_path: String) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(folder_vtbl(), FolderInner { win_path: Mutex::new(win_path) }) as *mut c_void
}

// IFile (25 slots: 0..7 IDispatch + 7..24 IFile)
struct FileInner {
    win_path: Mutex<String>,
}
impl Drop for FileInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFile = *mut ComObj<FileInner>;

unsafe extern "win64" fn fl_qi(this: PFile, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IFile])
}
unsafe extern "win64" fn fl_get_path(this: PFile, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn fl_get_name(this: PFile, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_bstr_out(out, &fso_file_name(&s))
}
unsafe extern "win64" fn fl_put_name(this: PFile, name: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let new_name = read_bstr_opt(name);
    let mut g = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner());
    let new_win = fso_build_path(&fso_parent_folder(&g), &new_name);
    if let Err(e) = fs::rename(win_to_host(&g), win_to_host(&new_win)) {
        return map_io_err(&e);
    }
    *g = new_win;
    S_OK
}
unsafe extern "win64" fn fl_get_drive(this: PFile, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, new_drive_obj(s.chars().next().unwrap_or('C')));
    S_OK
}
unsafe extern "win64" fn fl_get_parent(this: PFile, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, new_folder_obj(fso_parent_folder(&s)));
    S_OK
}
unsafe extern "win64" fn fl_get_attrs(this: PFile, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ro = fs::metadata(win_to_host(&s))
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);
    let attr = if ro { FILE_ATTR_READONLY | FILE_ATTR_ARCHIVE } else { FILE_ATTR_ARCHIVE | FILE_ATTR_NORMAL };
    std::ptr::write_unaligned(out, attr);
    S_OK
}
unsafe extern "win64" fn fl_put_attrs(_this: PFile, _a: i32) -> HRESULT { S_OK }
unsafe extern "win64" fn fl_get_date(_this: PFile, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0.0);
    S_OK
}
unsafe extern "win64" fn fl_get_size(this: PFile, out: *mut u8) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let sz = fs::metadata(win_to_host(&s)).map(|m| m.len()).unwrap_or(0);
    if sz <= i32::MAX as u64 {
        ScriptVal::Int(sz as i32).write_to_variant(out)
    } else {
        ScriptVal::Float(sz as f64).write_to_variant(out)
    }
}
unsafe extern "win64" fn fl_get_type(_this: PFile, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "File")
}
unsafe extern "win64" fn fl_delete(this: PFile, _force: i16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    fs::remove_file(win_to_host(&s)).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fl_copy(this: PFile, dest: *const u16, overwrite: i16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let d = ensure_win_path(&read_bstr_opt(dest));
    let dh = win_to_host(&d);
    if dh.exists() && overwrite == 0 {
        return CTL_E_FILEALREADYEXISTS;
    }
    fs::copy(win_to_host(&s), &dh).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fl_move(this: PFile, dest: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let d = ensure_win_path(&read_bstr_opt(dest));
    let mut g = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = fs::rename(win_to_host(&g), win_to_host(&d)) {
        return map_io_err(&e);
    }
    *g = d;
    S_OK
}
unsafe extern "win64" fn fl_open_as_text_stream(
    this: PFile,
    iomode: i32,
    format: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let s = ComObj::inner(this).win_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match new_text_stream_file(win_to_host(&s), iomode, false, format == -1) {
        Ok(ts) => {
            std::ptr::write_unaligned(out, ts);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn file_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fl_qi as *const () as usize,                                     // 0
            com_add_ref::<FileInner> as *const () as usize,                  // 1
            com_release::<FileInner> as *const () as usize,                  // 2
            disp_get_type_info_count::<FileInner> as *const () as usize,     // 3
            disp_get_type_info::<FileInner> as *const () as usize,           // 4
            disp_get_ids_of_names_none::<FileInner> as *const () as usize,   // 5
            disp_invoke_none::<FileInner> as *const () as usize,             // 6
            fl_get_path as *const () as usize,                               // 7: Path
            fl_get_name as *const () as usize,                               // 8: get_Name
            fl_put_name as *const () as usize,                               // 9: put_Name
            fl_get_path as *const () as usize,                               // 10: ShortPath
            fl_get_name as *const () as usize,                               // 11: ShortName
            fl_get_drive as *const () as usize,                              // 12: Drive
            fl_get_parent as *const () as usize,                             // 13: ParentFolder
            fl_get_attrs as *const () as usize,                              // 14: get_Attributes
            fl_put_attrs as *const () as usize,                              // 15: put_Attributes
            fl_get_date as *const () as usize,                               // 16: DateCreated
            fl_get_date as *const () as usize,                               // 17: DateLastModified
            fl_get_date as *const () as usize,                               // 18: DateLastAccessed
            fl_get_size as *const () as usize,                               // 19: Size
            fl_get_type as *const () as usize,                               // 20: Type
            fl_delete as *const () as usize,                                 // 21: Delete
            fl_copy as *const () as usize,                                   // 22: Copy
            fl_move as *const () as usize,                                   // 23: Move
            fl_open_as_text_stream as *const () as usize,                    // 24: OpenAsTextStream
        ]
    })
}

fn new_file_obj(win_path: String) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(file_vtbl(), FileInner { win_path: Mutex::new(win_path) }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IFileSystem3 (34 slots: 0..7 IDispatch + 7..31 IFileSystem + 32..33 IFileSystem3)
// ---------------------------------------------------------------------------

struct FileSystemInner;
impl Drop for FileSystemInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFS = *mut ComObj<FileSystemInner>;

fn mounted_drive_letters() -> Vec<char> {
    let mut letters = Vec::new();
    for (win, _) in crate::path::list_mounts() {
        let b = win.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            let ch = (b[0] as char).to_ascii_uppercase();
            if !letters.contains(&ch) {
                letters.push(ch);
            }
        }
    }
    if letters.is_empty() {
        letters.push('C');
    }
    letters.sort();
    letters
}

unsafe extern "win64" fn fs_qi(this: PFS, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IFileSystem, IID_IFileSystem3])
}

unsafe extern "win64" fn fs_get_drives(_this: PFS, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let col = ComObj::new(drive_col_vtbl(), DriveColInner { drives: mounted_drive_letters() }) as *mut c_void;
    std::ptr::write_unaligned(out, col);
    S_OK
}
unsafe extern "win64" fn fs_build_path(_this: PFS, path: *const u16, name: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_build_path(&read_bstr_opt(path), &read_bstr_opt(name)))
}
unsafe extern "win64" fn fs_get_drive_name(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_drive_name(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_parent_folder_name(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_parent_folder(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_file_name(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_file_name(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_base_name(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_base_name(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_extension_name(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &fso_extension_name(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_abs_path(_this: PFS, path: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, &ensure_win_path(&read_bstr_opt(path)))
}
unsafe extern "win64" fn fs_get_temp_name(_this: PFS, out: *mut *mut u16) -> HRESULT {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    write_bstr_out(out, &format!("rad{n:05X}.tmp"))
}
unsafe extern "win64" fn fs_drive_exists(_this: PFS, spec: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = read_bstr_opt(spec);
    let exists = s
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .is_some_and(|ch| mounted_drive_letters().contains(&ch));
    std::ptr::write_unaligned(out, if exists { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fs_file_exists(_this: PFS, spec: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = read_bstr_opt(spec);
    let exists = !s.is_empty() && win_to_host(&ensure_win_path(&s)).is_file();
    std::ptr::write_unaligned(out, if exists { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fs_folder_exists(_this: PFS, spec: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = read_bstr_opt(spec);
    let exists = !s.is_empty() && win_to_host(&ensure_win_path(&s)).is_dir();
    std::ptr::write_unaligned(out, if exists { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fs_get_drive(_this: PFS, spec: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let s = read_bstr_opt(spec);
    let Some(ch) = s.chars().next().map(|c| c.to_ascii_uppercase()) else {
        return E_INVALIDARG;
    };
    if !mounted_drive_letters().contains(&ch) {
        return CTL_E_DEVICEUNAVAILABLE;
    }
    std::ptr::write_unaligned(out, new_drive_obj(ch));
    S_OK
}
unsafe extern "win64" fn fs_get_file(_this: PFS, path: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let win = ensure_win_path(&read_bstr_opt(path));
    if !win_to_host(&win).is_file() {
        return CTL_E_FILENOTFOUND;
    }
    std::ptr::write_unaligned(out, new_file_obj(win));
    S_OK
}
unsafe extern "win64" fn fs_get_folder(_this: PFS, path: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let win = ensure_win_path(&read_bstr_opt(path));
    if !win_to_host(&win).is_dir() {
        return CTL_E_PATHNOTFOUND;
    }
    std::ptr::write_unaligned(out, new_folder_obj(win));
    S_OK
}
unsafe extern "win64" fn fs_get_special_folder(_this: PFS, sf: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let win = match sf {
        SPECIAL_WINDOWS_FOLDER => "C:\\Windows",
        SPECIAL_SYSTEM_FOLDER => "C:\\Windows\\System32",
        SPECIAL_TEMP_FOLDER => "C:\\Windows\\Temp",
        _ => return E_INVALIDARG,
    };
    let host = win_to_host(win);
    let _ = fs::create_dir_all(&host);
    std::ptr::write_unaligned(out, new_folder_obj(win.to_string()));
    S_OK
}
unsafe extern "win64" fn fs_delete_file(_this: PFS, spec: *const u16, _force: i16) -> HRESULT {
    let win = ensure_win_path(&read_bstr_opt(spec));
    fs::remove_file(win_to_host(&win)).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_delete_folder(_this: PFS, spec: *const u16, _force: i16) -> HRESULT {
    let win = ensure_win_path(&read_bstr_opt(spec));
    let host = win_to_host(&win);
    if !host.is_dir() {
        return CTL_E_PATHNOTFOUND;
    }
    fs::remove_dir_all(&host).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_move_file(_this: PFS, src: *const u16, dst: *const u16) -> HRESULT {
    let sh = win_to_host(&ensure_win_path(&read_bstr_opt(src)));
    let dh = win_to_host(&ensure_win_path(&read_bstr_opt(dst)));
    if !sh.is_file() { return CTL_E_FILENOTFOUND; }
    if dh.exists() { return CTL_E_FILEALREADYEXISTS; }
    fs::rename(&sh, &dh).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_move_folder(_this: PFS, src: *const u16, dst: *const u16) -> HRESULT {
    let sh = win_to_host(&ensure_win_path(&read_bstr_opt(src)));
    let dh = win_to_host(&ensure_win_path(&read_bstr_opt(dst)));
    if !sh.is_dir() { return CTL_E_PATHNOTFOUND; }
    if dh.exists() { return CTL_E_FILEALREADYEXISTS; }
    fs::rename(&sh, &dh).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_copy_file(_this: PFS, src: *const u16, dst: *const u16, overwrite: i16) -> HRESULT {
    let sh = win_to_host(&ensure_win_path(&read_bstr_opt(src)));
    let dh = win_to_host(&ensure_win_path(&read_bstr_opt(dst)));
    if !sh.is_file() { return CTL_E_FILENOTFOUND; }
    if dh.exists() && overwrite == 0 { return CTL_E_FILEALREADYEXISTS; }
    fs::copy(&sh, &dh).map_err(|e| map_io_err(&e)).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_copy_folder(_this: PFS, src: *const u16, dst: *const u16, overwrite: i16) -> HRESULT {
    let sh = win_to_host(&ensure_win_path(&read_bstr_opt(src)));
    let dh = win_to_host(&ensure_win_path(&read_bstr_opt(dst)));
    copy_dir_recursive(&sh, &dh, overwrite != 0).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn fs_create_folder(_this: PFS, path: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let win = ensure_win_path(&read_bstr_opt(path));
    let host = win_to_host(&win);
    if host.exists() {
        return CTL_E_FILEALREADYEXISTS;
    }
    if let Err(e) = fs::create_dir(&host) {
        return map_io_err(&e);
    }
    std::ptr::write_unaligned(out, new_folder_obj(win));
    S_OK
}
unsafe extern "win64" fn fs_create_text_file(
    _this: PFS,
    fname: *const u16,
    overwrite: i16,
    unicode: i16,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let host = win_to_host(&ensure_win_path(&read_bstr_opt(fname)));
    if host.exists() && overwrite == 0 {
        return CTL_E_FILEALREADYEXISTS;
    }
    match new_text_stream_file(host, IOMODE_FOR_WRITING, true, unicode != 0) {
        Ok(ts) => {
            std::ptr::write_unaligned(out, ts);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn fs_open_text_file(
    _this: PFS,
    fname: *const u16,
    iomode: i32,
    create: i16,
    format: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let host = win_to_host(&ensure_win_path(&read_bstr_opt(fname)));
    match new_text_stream_file(host, iomode, create != 0, format == -1) {
        Ok(ts) => {
            std::ptr::write_unaligned(out, ts);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn fs_get_standard_stream(
    _this: PFS,
    stream_type: i32,
    unicode: i16,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let mode = if stream_type == 0 { IOMODE_FOR_READING } else { IOMODE_FOR_WRITING };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let ts = ComObj::new(
        text_stream_vtbl(),
        TextStreamInner {
            state: Mutex::new(TextStreamState {
                mode,
                unicode: unicode != 0,
                closed: false,
                host_path: None,
                read_chars: Vec::new(),
                read_pos: 0,
                line: 1,
                column: 1,
                write_buf: String::new(),
            }),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(out, ts);
    S_OK
}
unsafe extern "win64" fn fs_get_file_version(_this: PFS, _fname: *const u16, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "")
}

fn filesystem3_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 34]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fs_qi as *const () as usize,                                           // 0
            com_add_ref::<FileSystemInner> as *const () as usize,                  // 1
            com_release::<FileSystemInner> as *const () as usize,                  // 2
            disp_get_type_info_count::<FileSystemInner> as *const () as usize,     // 3
            disp_get_type_info::<FileSystemInner> as *const () as usize,           // 4
            disp_get_ids_of_names_none::<FileSystemInner> as *const () as usize,   // 5
            disp_invoke_none::<FileSystemInner> as *const () as usize,             // 6
            fs_get_drives as *const () as usize,                                   // 7: Drives
            fs_build_path as *const () as usize,                                   // 8: BuildPath
            fs_get_drive_name as *const () as usize,                               // 9: GetDriveName
            fs_get_parent_folder_name as *const () as usize,                       // 10: GetParentFolderName
            fs_get_file_name as *const () as usize,                                // 11: GetFileName
            fs_get_base_name as *const () as usize,                                // 12: GetBaseName
            fs_get_extension_name as *const () as usize,                           // 13: GetExtensionName
            fs_get_abs_path as *const () as usize,                                 // 14: GetAbsolutePathName
            fs_get_temp_name as *const () as usize,                                // 15: GetTempName
            fs_drive_exists as *const () as usize,                                 // 16: DriveExists
            fs_file_exists as *const () as usize,                                  // 17: FileExists
            fs_folder_exists as *const () as usize,                                // 18: FolderExists
            fs_get_drive as *const () as usize,                                    // 19: GetDrive
            fs_get_file as *const () as usize,                                     // 20: GetFile
            fs_get_folder as *const () as usize,                                   // 21: GetFolder
            fs_get_special_folder as *const () as usize,                           // 22: GetSpecialFolder
            fs_delete_file as *const () as usize,                                  // 23: DeleteFile
            fs_delete_folder as *const () as usize,                                // 24: DeleteFolder
            fs_move_file as *const () as usize,                                    // 25: MoveFile
            fs_move_folder as *const () as usize,                                  // 26: MoveFolder
            fs_copy_file as *const () as usize,                                    // 27: CopyFile
            fs_copy_folder as *const () as usize,                                  // 28: CopyFolder
            fs_create_folder as *const () as usize,                                // 29: CreateFolder
            fs_create_text_file as *const () as usize,                             // 30: CreateTextFile
            fs_open_text_file as *const () as usize,                               // 31: OpenTextFile
            fs_get_standard_stream as *const () as usize,                          // 32: GetStandardStream
            fs_get_file_version as *const () as usize,                             // 33: GetFileVersion
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum ScrrunClass {
    FileSystemObject,
    Dictionary,
}

struct ScrrunFactoryInner {
    kind: ScrrunClass,
}
impl Drop for ScrrunFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<ScrrunFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    if this.is_null() { return E_INVALIDARG; }
    match ComObj::inner(this).kind {
        ScrrunClass::FileSystemObject => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(filesystem3_vtbl(), FileSystemInner);
            let hr = fs_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        ScrrunClass::Dictionary => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                dictionary_vtbl(),
                DictInner {
                    state: Mutex::new(DictState {
                        compare_mode: COMPARE_BINARY,
                        entries: Vec::new(),
                    }),
                },
            );
            let hr = dict_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}
unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ScrrunFactoryInner> as *const () as usize,
            com_release::<ScrrunFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 scrrun.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_INVALIDARG; };
    let kind = if clsid == CLSID_FileSystemObject {
        ScrrunClass::FileSystemObject
    } else if clsid == CLSID_Dictionary {
        ScrrunClass::Dictionary
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), ScrrunFactoryInner { kind });
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DoOpenPipeStream(
    _pipe: HANDLE,
    mode: i32,
    ret: *mut *mut c_void,
) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let ts = ComObj::new(
        text_stream_vtbl(),
        TextStreamInner {
            state: Mutex::new(TextStreamState {
                mode,
                unicode: false,
                closed: false,
                host_path: None,
                read_chars: Vec::new(),
                read_pos: 0,
                line: 1,
                column: 1,
                write_buf: String::new(),
            }),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(ret, ts);
    S_OK
}

pub unsafe extern "win64" fn DLLGetDocumentation(
    _plib: *mut c_void,
    _hinst: HINSTANCE,
    _dw_help_ctx: DWORD,
    pbstr_help: *mut *mut u16,
) -> HRESULT {
    write_null_out(pbstr_help);
    E_NOTIMPL
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = SysFreeString;
    let _ = com_call_release;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::oleaut32::{SafeArrayGetUBound, VariantClear};

    #[test]
    fn exports_present_in_scrrun_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "scrrun.dll").expect("scrrun.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "DoOpenPipeStream",
            "DLLGetDocumentation",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn dictionary_crud_compare_mode_and_safearray_keys() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_Dictionary, &IID_IClassFactory, &mut cf), S_OK);
            let mut dict: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IDictionary as *const Guid as u64, &mut dict as *mut _ as u64),
                S_OK
            );

            // Set TextCompare (case-insensitive) while empty
            assert_eq!(com_call_slot(dict, 18, COMPARE_TEXT as u64, 0, 0), S_OK);

            // Add ("Alpha", 100)
            let mut k1 = [0u8; 24];
            let mut v1 = [0u8; 24];
            ScriptVal::Str("Alpha".to_string()).write_to_variant(k1.as_mut_ptr());
            ScriptVal::Int(100).write_to_variant(v1.as_mut_ptr());
            assert_eq!(com_call_slot(dict, 10, k1.as_ptr() as u64, v1.as_ptr() as u64, 0), S_OK);

            // Duplicate case-insensitive key rejected
            let mut k1_lo = [0u8; 24];
            ScriptVal::Str("alpha".to_string()).write_to_variant(k1_lo.as_mut_ptr());
            assert_eq!(
                com_call_slot(dict, 10, k1_lo.as_ptr() as u64, v1.as_ptr() as u64, 0),
                CTL_E_KEY_ALREADY_EXISTS
            );

            // Exists("alpha") == VARIANT_TRUE
            let mut ex = 0i16;
            assert_eq!(com_call_slot(dict, 12, k1_lo.as_ptr() as u64, &mut ex as *mut _ as u64, 0), S_OK);
            assert_eq!(ex, VARIANT_TRUE);

            // Changing CompareMode while non-empty fails
            assert_eq!(com_call_slot(dict, 18, COMPARE_BINARY as u64, 0, 0), CTL_E_ILLEGALFUNCTIONCALL);

            // Keys() returns SAFEARRAY of length 1
            let mut keys_var = [0u8; 24];
            assert_eq!(com_call_slot(dict, 15, keys_var.as_mut_ptr() as u64, 0, 0), S_OK);
            let psa = std::ptr::read_unaligned(keys_var.as_ptr().add(8) as *const *mut u8);
            let mut ub = -1i32;
            assert_eq!(SafeArrayGetUBound(psa, 1, &mut ub), S_OK);
            assert_eq!(ub, 0);

            let _ = VariantClear(keys_var.as_mut_ptr());
            let _ = VariantClear(k1.as_mut_ptr());
            let _ = VariantClear(k1_lo.as_mut_ptr());
            let _ = VariantClear(v1.as_mut_ptr());
            com_call_release(dict);
            com_call_release(cf);
        }
    }

    #[test]
    fn filesystem3_vfs_folder_file_and_text_stream_roundtrip() {
        unsafe {
            // Mount a unique temporary directory under X:\ for isolated VFS testing.
            let tmp_root = std::env::temp_dir().join(format!("scrrun_test_{}", std::process::id()));
            let _ = fs::remove_dir_all(&tmp_root);
            fs::create_dir_all(&tmp_root).unwrap();
            crate::path::add_mount("X:\\", &tmp_root);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_FileSystemObject, &IID_IClassFactory, &mut cf), S_OK);
            let mut fso: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IFileSystem3 as *const Guid as u64, &mut fso as *mut _ as u64),
                S_OK
            );

            // BuildPath & GetBaseName / GetExtensionName
            let p1 = alloc_bstr("X:\\sub");
            let p2 = alloc_bstr("hello.txt");
            let mut joined: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(fso, 8, p1 as u64, p2 as u64, &mut joined as *mut _ as u64),
                S_OK
            );
            assert_eq!(from_wide(joined), "X:\\sub\\hello.txt");

            let mut base: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(fso, 12, joined as u64, &mut base as *mut _ as u64, 0), S_OK);
            assert_eq!(from_wide(base), "hello");
            SysFreeString(base);

            // CreateFolder("X:\sub")
            let mut fld: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fso, 29, p1 as u64, &mut fld as *mut _ as u64, 0), S_OK);
            assert!(!fld.is_null());

            // FolderExists("X:\sub") == TRUE
            let mut exists = 0i16;
            assert_eq!(com_call_slot(fso, 18, p1 as u64, &mut exists as *mut _ as u64, 0), S_OK);
            assert_eq!(exists, VARIANT_TRUE);

            // CreateTextFile("X:\sub\hello.txt", TRUE, FALSE) & WriteLine
            let mut ts: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    fso,
                    30,
                    &[joined as u64, VARIANT_TRUE as u16 as u64, 0, &mut ts as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let line1 = alloc_bstr("Line One");
            let line2 = alloc_bstr("Line Two");
            assert_eq!(com_call_slot(ts, 15, line1 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(ts, 15, line2 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(ts, 19, 0, 0, 0), S_OK); // Close
            com_call_release(ts);
            SysFreeString(line1);
            SysFreeString(line2);

            // OpenTextFile for reading & verify ReadLine
            let mut rts: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    fso,
                    31,
                    &[joined as u64, IOMODE_FOR_READING as u64, 0, 0, &mut rts as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut got1: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(rts, 12, &mut got1 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got1), "Line One");
            SysFreeString(got1);
            let mut got2: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(rts, 12, &mut got2 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got2), "Line Two");
            SysFreeString(got2);
            let mut eos = 0i16;
            assert_eq!(com_call_slot(rts, 9, &mut eos as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(eos, VARIANT_TRUE);
            com_call_release(rts);

            // GetFile & check Size
            let mut file_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fso, 20, joined as u64, &mut file_obj as *mut _ as u64, 0), S_OK);
            let mut sz_var = [0u8; 24];
            assert_eq!(com_call_slot(file_obj, 19, sz_var.as_mut_ptr() as u64, 0, 0), S_OK);
            assert_eq!(std::ptr::read_unaligned(sz_var.as_ptr().add(8) as *const i32), 20);
            com_call_release(file_obj);

            // DeleteFile & verify gone
            assert_eq!(com_call_slot(fso, 23, joined as u64, 0, 0), S_OK);
            let mut fexists = VARIANT_TRUE;
            assert_eq!(com_call_slot(fso, 17, joined as u64, &mut fexists as *mut _ as u64, 0), S_OK);
            assert_eq!(fexists, VARIANT_FALSE);

            SysFreeString(joined);
            SysFreeString(p1);
            SysFreeString(p2);
            com_call_release(fld);
            com_call_release(fso);
            com_call_release(cf);
            let _ = fs::remove_dir_all(&tmp_root);
        }
    }
}
