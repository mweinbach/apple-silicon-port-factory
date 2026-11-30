// Ported from Wine 11.23 dlls/diasymreader/ (LGPL-2.1-or-later)
//! `diasymreader.dll`: Managed PDB Symbol Writer (`ISymUnmanagedWriter`..`ISymUnmanagedWriter5`,
//! `ISymUnmanagedDocumentWriter`, and `IPdbWriter`).

use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::strings::{read_wide_z_opt, write_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & ABI structures (corsym.idl / diasymreader.idl)
// ---------------------------------------------------------------------------

pub const CLSID_CorSymWriter_SxS: Guid = guid("0ae2deb0-f901-478b-bb9f-881ee8066788");

pub const IID_ISymUnmanagedDocumentWriter: Guid = guid("b01fafeb-c450-3a4d-beec-b4ceec01e006");
pub const IID_ISymUnmanagedWriter: Guid = guid("ed14aa72-78e2-4884-84e2-334293ae5214");
pub const IID_ISymUnmanagedWriter2: Guid = guid("0b97726e-9e6d-4f05-9a26-424022093caa");
pub const IID_ISymUnmanagedWriter3: Guid = guid("12f1e02c-1e05-4b0e-9468-ebc9d1bb040f");
pub const IID_ISymUnmanagedWriter4: Guid = guid("bc7e3f53-f458-4c23-9dbd-a189e6e96594");
pub const IID_ISymUnmanagedWriter5: Guid = guid("dcf7780d-bde9-45df-acfe-21731a32000c");
pub const IID_IPdbWriter: Guid = guid("98ecee1e-752d-11d3-8d56-00c04f680b2b");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const IMAGE_DEBUG_TYPE_CODEVIEW: u32 = 2;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IMAGE_DEBUG_DIRECTORY {
    pub Characteristics: u32,
    pub TimeDateStamp: u32,
    pub MajorVersion: u16,
    pub MinorVersion: u16,
    pub Type: u32,
    pub SizeOfData: u32,
    pub AddressOfRawData: u32,
    pub PointerToRawData: u32,
}
const _: () = assert!(std::mem::size_of::<IMAGE_DEBUG_DIRECTORY>() == 28);

// ---------------------------------------------------------------------------
// ISymUnmanagedDocumentWriter (5 slots)
// ---------------------------------------------------------------------------

struct SymDocumentWriterInner {
    url: String,
    source: Mutex<Vec<u8>>,
    checksum: Mutex<(Guid, Vec<u8>)>,
}

impl Drop for SymDocumentWriterInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn doc_qi(
    this: *mut ComObj<SymDocumentWriterInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISymUnmanagedDocumentWriter])
}

unsafe extern "win64" fn doc_set_source(
    this: *mut ComObj<SymDocumentWriterInner>,
    source_size: u32,
    source: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let bytes = if source.is_null() || source_size == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(source, source_size as usize).to_vec()
    };
    *ComObj::inner(this)
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = bytes;
    S_OK
}

unsafe extern "win64" fn doc_set_checksum(
    this: *mut ComObj<SymDocumentWriterInner>,
    alg_id: *const Guid,
    checksum_size: u32,
    checksum: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let alg = read_guid(alg_id).unwrap_or(Guid::ZERO);
    let bytes = if checksum.is_null() || checksum_size == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(checksum, checksum_size as usize).to_vec()
    };
    let _ = &ComObj::inner(this).url;
    *ComObj::inner(this)
        .checksum
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = (alg, bytes);
    S_OK
}

fn doc_writer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            doc_qi as *const () as usize,
            com_add_ref::<SymDocumentWriterInner> as *const () as usize,
            com_release::<SymDocumentWriterInner> as *const () as usize,
            doc_set_source as *const () as usize,
            doc_set_checksum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// SymWriter (multi-interface: ISymUnmanagedWriter5 + IPdbWriter)
// ---------------------------------------------------------------------------

struct SymWriterState {
    pdb_guid: Guid,
    pdb_timestamp: u32,
    pdb_age: u32,
    pdb_filename: String,
    entry_point: u32,
    next_scope_id: u32,
}

#[repr(C)]
struct SymWriterObj {
    writer_vtbl: *const usize,
    pdb_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<SymWriterState>,
}

#[inline]
unsafe fn writer_from_sym(p: *mut c_void) -> Option<*mut SymWriterObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(SymWriterObj, writer_vtbl)) as *mut SymWriterObj)
    }
}

#[inline]
unsafe fn writer_from_pdb(p: *mut c_void) -> Option<*mut SymWriterObj> {
    if p.is_null() {
        None
    } else {
        Some((p as *mut u8).sub(offset_of!(SymWriterObj, pdb_vtbl)) as *mut SymWriterObj)
    }
}

unsafe fn writer_qi_impl(
    obj: *mut SymWriterObj,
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
    let iface: *mut c_void = if iid == IID_IUnknown
        || iid == IID_ISymUnmanagedWriter
        || iid == IID_ISymUnmanagedWriter2
        || iid == IID_ISymUnmanagedWriter3
        || iid == IID_ISymUnmanagedWriter4
        || iid == IID_ISymUnmanagedWriter5
    {
        &raw mut (*obj).writer_vtbl as *mut c_void
    } else if iid == IID_IPdbWriter {
        &raw mut (*obj).pdb_vtbl as *mut c_void
    } else {
        crate::com::warn_qi_failed_once("diasymreader::SymWriter", &iid);
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, iface);
    S_OK
}

unsafe fn writer_addref_impl(obj: *mut SymWriterObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn writer_release_impl(obj: *mut SymWriterObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe fn create_sym_writer(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    let obj = Box::into_raw(Box::new(SymWriterObj {
        writer_vtbl: sym_writer_vtbl(),
        pdb_vtbl: pdb_writer_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SymWriterState {
            pdb_guid: Guid::from_bytes(crate::misc::new_guid()),
            pdb_timestamp: now,
            pdb_age: 1,
            pdb_filename: String::new(),
            entry_point: 0,
            next_scope_id: 1,
        }),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let hr = writer_qi_impl(obj, riid, ppv);
    writer_release_impl(obj);
    hr
}

// --- ISymUnmanagedWriter5 methods (36 slots) ---

unsafe extern "win64" fn sw_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = writer_from_sym(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    writer_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn sw_addref(this: *mut c_void) -> u32 {
    writer_from_sym(this).map_or(0, |o| writer_addref_impl(o))
}

unsafe extern "win64" fn sw_release(this: *mut c_void) -> u32 {
    writer_from_sym(this).map_or(0, |o| writer_release_impl(o))
}

unsafe extern "win64" fn sw_define_document(
    this: *mut c_void,
    url: LPCWSTR,
    _lang: *const Guid,
    _vendor: *const Guid,
    _doc_type: *const Guid,
    ret_val: *mut *mut c_void,
) -> HRESULT {
    if writer_from_sym(this).is_none() {
        return E_INVALIDARG;
    }
    if ret_val.is_null() {
        return E_POINTER;
    }
    let url_s = read_wide_z_opt(url, 4096).unwrap_or_default();
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let doc = ComObj::new(
        doc_writer_vtbl(),
        SymDocumentWriterInner {
            url: url_s,
            source: Mutex::new(Vec::new()),
            checksum: Mutex::new((Guid::ZERO, Vec::new())),
        },
    );
    std::ptr::write_unaligned(ret_val, doc as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sw_set_user_entry_point(this: *mut c_void, entry: u32) -> HRESULT {
    let Some(obj) = writer_from_sym(this) else {
        return E_INVALIDARG;
    };
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry_point = entry;
    S_OK
}

unsafe extern "win64" fn sw_open_scope(
    this: *mut c_void,
    _start_offset: u32,
    ret_val: *mut u32,
) -> HRESULT {
    let Some(obj) = writer_from_sym(this) else {
        return E_INVALIDARG;
    };
    if ret_val.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_scope_id;
    st.next_scope_id = st.next_scope_id.wrapping_add(1).max(1);
    std::ptr::write_unaligned(ret_val, id);
    S_OK
}

unsafe extern "win64" fn sw_initialize(
    this: *mut c_void,
    _emitter: *mut c_void,
    filename: LPCWSTR,
    _stream: *mut c_void,
    _full_build: BOOL,
) -> HRESULT {
    let Some(obj) = writer_from_sym(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fname) = read_wide_z_opt(filename, 4096) {
        st.pdb_filename = fname;
    }
    st.pdb_timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    S_OK
}

unsafe extern "win64" fn sw_initialize2(
    this: *mut c_void,
    emitter: *mut c_void,
    temp_filename: LPCWSTR,
    stream: *mut c_void,
    full_build: BOOL,
    final_filename: LPCWSTR,
) -> HRESULT {
    let chosen = if !final_filename.is_null() {
        final_filename
    } else {
        temp_filename
    };
    sw_initialize(this, emitter, chosen, stream, full_build)
}

unsafe extern "win64" fn sw_get_debug_info(
    this: *mut c_void,
    idd: *mut IMAGE_DEBUG_DIRECTORY,
    c_data: u32,
    pc_data: *mut u32,
    data: *mut u8,
) -> HRESULT {
    let Some(obj) = writer_from_sym(this) else {
        return E_INVALIDARG;
    };
    let (pdb_guid, pdb_age, pdb_ts, pdb_name) = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.pdb_guid, st.pdb_age, st.pdb_timestamp, st.pdb_filename.clone())
    };
    let mut name_bytes = pdb_name.into_bytes();
    name_bytes.push(0);
    let data_size = (4 + 16 + 4 + name_bytes.len()) as u32;

    if !pc_data.is_null() {
        std::ptr::write_unaligned(pc_data, data_size);
    }
    if !idd.is_null() {
        let mut dir = std::ptr::read_unaligned(idd);
        dir.Characteristics = 0;
        dir.TimeDateStamp = pdb_ts;
        dir.MajorVersion = 0;
        dir.MinorVersion = 0;
        dir.Type = IMAGE_DEBUG_TYPE_CODEVIEW;
        dir.SizeOfData = data_size;
        std::ptr::write_unaligned(idd, dir);
    }
    if !data.is_null() {
        if c_data < data_size {
            return HRESULT_INSUFFICIENT_BUFFER;
        }
        std::ptr::copy_nonoverlapping(b"RSDS".as_ptr(), data, 4);
        let gbytes = pdb_guid.to_bytes();
        std::ptr::copy_nonoverlapping(gbytes.as_ptr(), data.add(4), 16);
        std::ptr::copy_nonoverlapping(pdb_age.to_le_bytes().as_ptr(), data.add(20), 4);
        std::ptr::copy_nonoverlapping(name_bytes.as_ptr(), data.add(24), name_bytes.len());
    }
    S_OK
}

unsafe extern "win64" fn sw_noop_ok(_this: *mut c_void) -> HRESULT {
    S_OK
}

fn sym_writer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 36]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [sw_noop_ok as *const () as usize; 36];
        t[0] = sw_qi as *const () as usize;
        t[1] = sw_addref as *const () as usize;
        t[2] = sw_release as *const () as usize;
        t[3] = sw_define_document as *const () as usize;
        t[4] = sw_set_user_entry_point as *const () as usize;
        t[7] = sw_open_scope as *const () as usize;
        t[20] = sw_initialize as *const () as usize;
        t[21] = sw_get_debug_info as *const () as usize;
        t[24] = sw_initialize2 as *const () as usize;
        t[32] = sw_get_debug_info as *const () as usize; // GetDebugInfoWithPadding
        t
    })
}

// --- IPdbWriter methods (8 slots) ---

unsafe extern "win64" fn pdb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = writer_from_pdb(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    writer_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn pdb_addref(this: *mut c_void) -> u32 {
    writer_from_pdb(this).map_or(0, |o| writer_addref_impl(o))
}

unsafe extern "win64" fn pdb_release(this: *mut c_void) -> u32 {
    writer_from_pdb(this).map_or(0, |o| writer_release_impl(o))
}

unsafe extern "win64" fn pdb_set_path(
    this: *mut c_void,
    fullpath: LPCWSTR,
    _stream: *mut c_void,
    _fullbuild: BOOL,
) -> HRESULT {
    let Some(obj) = writer_from_pdb(this) else {
        return E_INVALIDARG;
    };
    if let Some(p) = read_wide_z_opt(fullpath, 4096) {
        (*obj)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pdb_filename = p;
    }
    S_OK
}

unsafe extern "win64" fn pdb_open_mod(
    _this: *mut c_void,
    _modname: LPCWSTR,
    _filename: LPCWSTR,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn pdb_close_mod(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn pdb_get_path(
    this: *mut c_void,
    cc_data: u32,
    pcc_data: *mut u32,
    path: LPWSTR,
) -> HRESULT {
    let Some(obj) = writer_from_pdb(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pdb_filename
        .clone();
    let needed = (s.encode_utf16().count() + 1) as u32;
    if !pcc_data.is_null() {
        std::ptr::write_unaligned(pcc_data, needed);
    }
    if !path.is_null() {
        if cc_data < needed {
            return HRESULT_INSUFFICIENT_BUFFER;
        }
        write_wide_z(path, cc_data as usize, &s);
    }
    S_OK
}

unsafe extern "win64" fn pdb_get_signature_age(
    this: *mut c_void,
    timestamp: *mut u32,
    age: *mut u32,
) -> HRESULT {
    let Some(obj) = writer_from_pdb(this) else {
        return E_INVALIDARG;
    };
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if !timestamp.is_null() {
        std::ptr::write_unaligned(timestamp, st.pdb_timestamp);
    }
    if !age.is_null() {
        std::ptr::write_unaligned(age, st.pdb_age);
    }
    S_OK
}

fn pdb_writer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            pdb_qi as *const () as usize,
            pdb_addref as *const () as usize,
            pdb_release as *const () as usize,
            pdb_set_path as *const () as usize,
            pdb_open_mod as *const () as usize,
            pdb_close_mod as *const () as usize,
            pdb_get_path as *const () as usize,
            pdb_get_signature_age as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_CorSymWriter_SxS
// ---------------------------------------------------------------------------

struct DiaClassFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<DiaClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<DiaClassFactory>,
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
    create_sym_writer(riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<DiaClassFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DiaClassFactory> as *const () as usize,
            com_release::<DiaClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_CorSymWriter_SxS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), DiaClassFactory);
    let hr = cf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllGetClassObjectInternal(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DllGetClassObject(rclsid, riid, ppv)
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Relaxed) == 0 {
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

pub unsafe extern "win64" fn VSDllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn VSDllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CreateNGenPdbWriter(
    _pdb_path: LPCWSTR,
    _emitter: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_writer);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::strings::to_wide_z;

    #[test]
    fn class_factory_creates_sym_writer_and_emits_rsds_debug_info() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CorSymWriter_SxS, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut writer: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<DiaClassFactory>,
                    std::ptr::null_mut(),
                    &IID_ISymUnmanagedWriter5,
                    &mut writer
                ),
                S_OK
            );
            assert!(!writer.is_null());

            let pdb_name = to_wide_z("C:\\build\\app.pdb");
            assert_eq!(
                sw_initialize(writer, std::ptr::null_mut(), pdb_name.as_ptr(), std::ptr::null_mut(), TRUE),
                S_OK
            );

            // DefineDocument returns real ISymUnmanagedDocumentWriter
            let doc_url = to_wide_z("C:\\src\\main.cs");
            let mut doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sw_define_document(
                    writer,
                    doc_url.as_ptr(),
                    &Guid::ZERO,
                    &Guid::ZERO,
                    &Guid::ZERO,
                    &mut doc
                ),
                S_OK
            );
            assert!(!doc.is_null());
            assert_eq!(com_call_release(doc), 0);

            // GetDebugInfo writes RSDS signature + GUID + age + UTF-8 path
            let mut idd = IMAGE_DEBUG_DIRECTORY::default();
            let mut needed = 0u32;
            assert_eq!(
                sw_get_debug_info(writer, &mut idd, 0, &mut needed, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(idd.Type, IMAGE_DEBUG_TYPE_CODEVIEW);
            assert_eq!(idd.SizeOfData, needed);

            let mut buf = vec![0u8; needed as usize];
            assert_eq!(
                sw_get_debug_info(writer, &mut idd, needed, &mut needed, buf.as_mut_ptr()),
                S_OK
            );
            assert_eq!(&buf[0..4], b"RSDS");
            assert_eq!(u32::from_le_bytes(buf[20..24].try_into().unwrap()), 1);
            assert_eq!(&buf[24..buf.len() - 1], b"C:\\build\\app.pdb");

            // Query IPdbWriter and verify GetSignatureAge
            let mut pdb: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(writer, &IID_IPdbWriter, &mut pdb), S_OK);
            let mut ts = 0u32;
            let mut age = 0u32;
            assert_eq!(pdb_get_signature_age(pdb, &mut ts, &mut age), S_OK);
            assert_eq!(age, 1);

            assert_eq!(com_call_release(pdb), 1);
            assert_eq!(com_call_release(writer), 0);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
