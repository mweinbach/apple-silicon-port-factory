// Ported from Wine 11.23 dlls/photometadatahandler/ (LGPL-2.1-or-later)
//! `photometadatahandler.dll`: Shell Photo Metadata Property Handler
//! (`CLSID_PhotoMetadataHandler`, `IInitializeWithStream`, `IPropertyStore`)
//! extracting standard image dimensions from PNG, BMP, GIF, and JPEG streams.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Windows Photo Metadata Property Handler CLSID & Shell Property Store IIDs
pub const CLSID_PhotoMetadataHandler: Guid = guid("a38b883c-1682-497e-97b0-0a3a9e801682");
pub const IID_IInitializeWithStream: Guid = guid("b824b49d-22ac-4161-ac8a-9916e8fa3f7f");
pub const IID_IPropertyStore: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

// FMTID_ImageProperties = {6444048F-4C8B-11D1-8B70-080036B11A03}
// PKEY_Image_HorizontalSize = pid 3 (VT_UI4), PKEY_Image_VerticalSize = pid 4 (VT_UI4)
pub const FMTID_ImageProperties: Guid = guid("6444048f-4c8b-11d1-8b70-080036b11a03");
pub const PID_IMAGE_HORIZONTAL_SIZE: u32 = 3;
pub const PID_IMAGE_VERTICAL_SIZE: u32 = 4;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;

const VT_EMPTY: u16 = 0;
const VT_UI4: u16 = 19;

const ISTREAM_READ: usize = 3;
const ISTREAM_SEEK: usize = 5;
const STREAM_SEEK_SET: u32 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PROPERTYKEY {
    pub fmtid: Guid,
    pub pid: u32,
}

fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature + IHDR chunk (width @ 16..20, height @ 20..24 BE)
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // BMP: 'B','M', BITMAPINFOHEADER width @ 18..22 LE, height @ 22..26 LE
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // GIF: GIF87a / GIF89a, width @ 6..8 LE, height @ 8..10 LE
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some((w, h));
    }
    // JPEG: SOI (FF D8) followed by SOF0/SOF2 marker
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC3) && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Multi-Interface PhotoMetadataHandler (IPropertyStore + IInitializeWithStream)
// ---------------------------------------------------------------------------

#[repr(C)]
struct PhotoHandlerObj {
    prop_vtbl: *const usize,
    init_vtbl: *const usize,
    refs: AtomicU32,
    props: Mutex<Vec<(PROPERTYKEY, u32)>>,
}

impl PhotoHandlerObj {
    unsafe fn from_init(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() { return 0; }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }
    unsafe fn query_interface(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() { return E_POINTER; }
        write_null_out(ppv);
        if this.is_null() { return E_INVALIDARG; }
        let Some(iid) = read_guid(riid) else { return E_POINTER; };
        if iid == IID_IUnknown || iid == IID_IPropertyStore {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IInitializeWithStream {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).init_vtbl) as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PHandler = *mut PhotoHandlerObj;

// IPropertyStore (8 slots: IUnknown + GetCount + GetAt + GetValue + SetValue + Commit)
unsafe extern "win64" fn ps_qi(this: PHandler, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    PhotoHandlerObj::query_interface(this, riid, ppv)
}
unsafe extern "win64" fn ps_add_ref(this: PHandler) -> u32 { PhotoHandlerObj::add_ref(this) }
unsafe extern "win64" fn ps_release(this: PHandler) -> u32 { PhotoHandlerObj::release(this) }
unsafe extern "win64" fn ps_get_count(this: PHandler, pc: *mut u32) -> HRESULT {
    if this.is_null() || pc.is_null() { return E_POINTER; }
    let n = (*this).props.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(pc, n);
    S_OK
}
unsafe extern "win64" fn ps_get_at(this: PHandler, idx: u32, pkey: *mut PROPERTYKEY) -> HRESULT {
    if this.is_null() || pkey.is_null() { return E_POINTER; }
    let g = (*this).props.lock().unwrap_or_else(|e| e.into_inner());
    let Some((k, _)) = g.get(idx as usize) else { return E_INVALIDARG; };
    std::ptr::write_unaligned(pkey, *k);
    S_OK
}
unsafe extern "win64" fn ps_get_value(this: PHandler, key: *const PROPERTYKEY, pv: *mut u8) -> HRESULT {
    if this.is_null() || key.is_null() || pv.is_null() { return E_POINTER; }
    std::ptr::write_bytes(pv, 0, 24);
    let want = std::ptr::read_unaligned(key);
    let found = (*this)
        .props
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == want)
        .map(|(_, v)| *v);
    if let Some(val) = found {
        std::ptr::write_unaligned(pv as *mut u16, VT_UI4);
        std::ptr::write_unaligned(pv.add(8) as *mut u32, val);
    } else {
        std::ptr::write_unaligned(pv as *mut u16, VT_EMPTY);
    }
    S_OK
}
unsafe extern "win64" fn ps_set_value(_this: PHandler, _key: *const PROPERTYKEY, _pv: *const u8) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn ps_commit(_this: PHandler) -> HRESULT {
    STG_E_ACCESSDENIED
}

fn prop_store_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            ps_add_ref as *const () as usize,
            ps_release as *const () as usize,
            ps_get_count as *const () as usize,
            ps_get_at as *const () as usize,
            ps_get_value as *const () as usize,
            ps_set_value as *const () as usize,
            ps_commit as *const () as usize,
        ]
    })
}

// IInitializeWithStream (4 slots: IUnknown + Initialize)
unsafe extern "win64" fn init_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    PhotoHandlerObj::query_interface(PhotoHandlerObj::from_init(p), riid, ppv)
}
unsafe extern "win64" fn init_add_ref(p: *mut c_void) -> u32 {
    PhotoHandlerObj::add_ref(PhotoHandlerObj::from_init(p))
}
unsafe extern "win64" fn init_release(p: *mut c_void) -> u32 {
    PhotoHandlerObj::release(PhotoHandlerObj::from_init(p))
}
unsafe extern "win64" fn init_with_stream(
    p: *mut c_void,
    p_stream: *mut c_void,
    _grf_mode: u32,
) -> HRESULT {
    if p.is_null() || p_stream.is_null() {
        return E_INVALIDARG;
    }
    let this = PhotoHandlerObj::from_init(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Read header bytes from IStream outside Mutex!
    let mut new_pos = 0u64;
    let _ = com_call_slot(
        p_stream,
        ISTREAM_SEEK,
        0,
        STREAM_SEEK_SET as u64,
        &mut new_pos as *mut u64 as u64,
    );
    let mut buf = vec![0u8; 65536];
    let mut got = 0u32;
    let hr = com_call_slot(
        p_stream,
        ISTREAM_READ,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        &mut got as *mut u32 as u64,
    );
    if hr < 0 {
        return hr;
    }
    buf.truncate((got as usize).min(buf.len()));
    let mut parsed = Vec::new();
    if let Some((w, h)) = probe_image_dimensions(&buf) {
        parsed.push((PROPERTYKEY { fmtid: FMTID_ImageProperties, pid: PID_IMAGE_HORIZONTAL_SIZE }, w));
        parsed.push((PROPERTYKEY { fmtid: FMTID_ImageProperties, pid: PID_IMAGE_VERTICAL_SIZE }, h));
    }
    *(*this).props.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
    S_OK
}

fn init_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            init_qi as *const () as usize,
            init_add_ref as *const () as usize,
            init_release as *const () as usize,
            init_with_stream as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports (Wine 11.23 photometadatahandler.spec)
// ---------------------------------------------------------------------------

struct PhotoFactoryInner;
impl Drop for PhotoFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<PhotoFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    _this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(PhotoHandlerObj {
        prop_vtbl: prop_store_vtbl(),
        init_vtbl: init_stream_vtbl(),
        refs: AtomicU32::new(1),
        props: Mutex::new(Vec::new()),
    }));
    let hr = PhotoHandlerObj::query_interface(obj, riid, ppv);
    PhotoHandlerObj::release(obj);
    hr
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
            com_add_ref::<PhotoFactoryInner> as *const () as usize,
            com_release::<PhotoFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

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
    if clsid != CLSID_PhotoMetadataHandler {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), PhotoFactoryInner);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_IWICImagingFactory};

    #[test]
    fn exports_present_in_photometadatahandler_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "photometadatahandler.dll")
            .expect("photometadatahandler.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn photo_metadata_handler_reads_png_dimensions_from_stream() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_PhotoMetadataHandler, &IID_IClassFactory, &mut cf), S_OK);
            let mut store: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IPropertyStore as *const Guid as u64, &mut store as *mut _ as u64),
                S_OK
            );
            let mut init_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(store, &IID_IInitializeWithStream, &mut init_stream), S_OK);

            // Minimal valid PNG header (640x480)
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&640u32.to_be_bytes());
            png.extend_from_slice(&480u32.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);

            let mut fac: *mut c_void = std::ptr::null_mut();
            let iid_bytes = IID_IWICImagingFactory.to_bytes();
            assert_eq!(crate::misc::windowscodecs::create_imaging_factory(&iid_bytes, &mut fac), S_OK);
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 14, &mut stream as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(stream, 16, png.as_ptr() as u64, png.len() as u64, 0), S_OK);

            assert_eq!(com_call_slot(init_stream, 3, stream as u64, 0, 0), S_OK);

            let mut count = 0u32;
            assert_eq!(com_call_slot(store, 3, &mut count as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(count, 2);

            let key_w = PROPERTYKEY { fmtid: FMTID_ImageProperties, pid: PID_IMAGE_HORIZONTAL_SIZE };
            let key_h = PROPERTYKEY { fmtid: FMTID_ImageProperties, pid: PID_IMAGE_VERTICAL_SIZE };
            let mut pv_w = [0u8; 24];
            let mut pv_h = [0u8; 24];
            assert_eq!(com_call_slot(store, 5, &key_w as *const _ as u64, pv_w.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(com_call_slot(store, 5, &key_h as *const _ as u64, pv_h.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(std::ptr::read_unaligned(pv_w.as_ptr() as *const u16), VT_UI4);
            assert_eq!(std::ptr::read_unaligned(pv_w.as_ptr().add(8) as *const u32), 640);
            assert_eq!(std::ptr::read_unaligned(pv_h.as_ptr().add(8) as *const u32), 480);

            com_call_release(stream);
            com_call_release(fac);
            com_call_release(init_stream);
            com_call_release(store);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn init_with_stream_rejects_null_this() {
        unsafe {
            let mut out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(init_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(init_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(init_release(std::ptr::null_mut()), 0);
            assert_eq!(init_with_stream(std::ptr::null_mut(), std::ptr::null_mut(), 0), E_INVALIDARG);
        }
    }
}
