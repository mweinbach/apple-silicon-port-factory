// Ported from Wine 11.23 dlls/wmphoto/ (LGPL-2.1-or-later)
//! `wmphoto.dll`: Windows Media Photo / JPEG XR (HD Photo) WIC Decoder & Encoder
//! (`CLSID_WICWmpDecoder`, `CLSID_WICWmpEncoder`, `IWICBitmapDecoder`, `IWICBitmapFrameDecode`,
//! `IWICBitmapEncoder`) with real JPEG XR TIFF-IFD container header parsing.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_slot, com_call_slot_raw, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/wmphoto/wmphoto.idl & include/wincodec.idl
pub const CLSID_WICWmpDecoder: Guid = guid("a26cec36-234c-4950-ae16-e34aace71d0d");
pub const CLSID_WICWmpEncoder: Guid = guid("ac4ce3cb-e1c1-44cd-8215-5a1665509ec2");
pub const GUID_ContainerFormatWmp: Guid = guid("57a37caa-367a-4540-916b-f183c5093a4b");

pub const IID_IWICBitmapSource: Guid = guid("00000120-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICBitmapFrameDecode: Guid = guid("3b16811b-6a43-4ec9-a813-3d930c13b940");
pub const IID_IWICBitmapDecoder: Guid = guid("9edde9e7-8dee-47ea-99df-e6faf2ed44bf");
pub const IID_IWICBitmapEncoder: Guid = guid("00000103-a8f2-4877-ba0a-fd2b6645fb94");

pub const GUID_WICPixelFormat24bppBGR: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90c");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const WINCODEC_ERR_WRONGSTATE: HRESULT = 0x8898_2F04u32 as i32;
const WINCODEC_ERR_NOTINITIALIZED: HRESULT = 0x8898_2F0Cu32 as i32;
const WINCODEC_ERR_CODECNOTHUMBNAIL: HRESULT = 0x8898_2F44u32 as i32;
const WINCODEC_ERR_PALETTEUNAVAILABLE: HRESULT = 0x8898_2F45u32 as i32;
const WINCODEC_ERR_FRAMEMISSING: HRESULT = 0x8898_2F62u32 as i32;
const WINCODEC_ERR_BADHEADER: HRESULT = 0x8898_2F61u32 as i32;
const WINCODEC_ERR_STREAMREAD: HRESULT = 0x8898_2F72u32 as i32;
const WINCODEC_ERR_UNSUPPORTEDOPERATION: HRESULT = 0x8898_2F81u32 as i32;

const WICBitmapDecoderCapabilitySameEncoder: u32 = 0x01;
const WICBitmapDecoderCapabilityCanDecodeSomeImages: u32 = 0x10;

const ISTREAM_READ: usize = 3;
const ISTREAM_SEEK: usize = 5;
const STREAM_SEEK_SET: u32 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// JPEG XR / HD Photo (TIFF-IFD `II\xBC\x01`) Container Parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct JxrHeaderInfo {
    width: u32,
    height: u32,
    dpi_x: f64,
    dpi_y: f64,
    pixel_format: Guid,
}

unsafe fn read_all_from_istream(stream: *mut c_void, max_bytes: usize) -> Result<Vec<u8>, HRESULT> {
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut new_pos = 0u64;
    let _ = com_call_slot(
        stream,
        ISTREAM_SEEK,
        0,
        STREAM_SEEK_SET as u64,
        &mut new_pos as *mut u64 as u64,
    );
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    while out.len() < max_bytes {
        let want = chunk.len().min(max_bytes - out.len()) as u32;
        let mut got = 0u32;
        let hr = com_call_slot(
            stream,
            ISTREAM_READ,
            chunk.as_mut_ptr() as u64,
            want as u64,
            &mut got as *mut u32 as u64,
        );
        if hr < 0 {
            return Err(WINCODEC_ERR_STREAMREAD);
        }
        if got == 0 {
            break;
        }
        let n = (got as usize).min(want as usize);
        out.extend_from_slice(&chunk[..n]);
        if n < (want as usize) {
            break;
        }
    }
    Ok(out)
}

fn rd_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_f32_le(b: &[u8], off: usize) -> Option<f32> {
    Some(f32::from_bits(rd_u32_le(b, off)?))
}

/// Parse a JPEG XR / Windows Media Photo container header (`II\xBC\x01`, little-endian IFD0).
fn parse_jxr_header(data: &[u8]) -> Result<JxrHeaderInfo, HRESULT> {
    // ITU-T T.832 Annex A: bytes 0..4 must be 'I', 'I', 0xBC, 0x01.
    if data.len() < 8 || &data[0..4] != b"II\xBC\x01" {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    let ifd_off = rd_u32_le(data, 4).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let entry_count = rd_u16_le(data, ifd_off).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut dpi_x = 96.0f64;
    let mut dpi_y = 96.0f64;
    let mut pixel_format = GUID_WICPixelFormat24bppBGR;

    for i in 0..entry_count {
        let base = ifd_off
            .checked_add(2)
            .and_then(|v| v.checked_add(i * 12))
            .ok_or(WINCODEC_ERR_BADHEADER)?;
        if base + 12 > data.len() {
            break;
        }
        let tag = rd_u16_le(data, base).unwrap_or(0);
        let typ = rd_u16_le(data, base + 2).unwrap_or(0);
        let count = rd_u32_le(data, base + 4).unwrap_or(0);
        let val_or_off = rd_u32_le(data, base + 8).unwrap_or(0);
        match tag {
            // 0xBC01: PIXEL_FORMAT (16-byte GUID, stored out-of-line at val_or_off)
            0xBC01 if count == 16 => {
                let off = val_or_off as usize;
                if let Some(slice) = data.get(off..off + 16) {
                    let mut g = [0u8; 16];
                    g.copy_from_slice(slice);
                    pixel_format = Guid::from_bytes(g);
                }
            }
            // 0xBC80: IMAGE_WIDTH (ULONG or USHORT)
            0xBC80 => {
                width = if typ == 3 { val_or_off & 0xFFFF } else { val_or_off };
            }
            // 0xBC81: IMAGE_HEIGHT (ULONG or USHORT)
            0xBC81 => {
                height = if typ == 3 { val_or_off & 0xFFFF } else { val_or_off };
            }
            // 0xBC82: WIDTH_RESOLUTION (FLOAT)
            0xBC82 if typ == 11 => {
                if let Some(f) = rd_f32_le(data, base + 8) {
                    if f.is_finite() && f > 0.0 {
                        dpi_x = f as f64;
                    }
                }
            }
            // 0xBC83: HEIGHT_RESOLUTION (FLOAT)
            0xBC83 if typ == 11 => {
                if let Some(f) = rd_f32_le(data, base + 8) {
                    if f.is_finite() && f > 0.0 {
                        dpi_y = f as f64;
                    }
                }
            }
            _ => {}
        }
    }
    if width == 0 || height == 0 {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    Ok(JxrHeaderInfo {
        width,
        height,
        dpi_x,
        dpi_y,
        pixel_format,
    })
}

// ---------------------------------------------------------------------------
// IWICBitmapFrameDecode (12 slots)
// ---------------------------------------------------------------------------

struct WmpFrameInner {
    info: JxrHeaderInfo,
}
impl Drop for WmpFrameInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFrame = *mut ComObj<WmpFrameInner>;

unsafe extern "win64" fn frm_qi(this: PFrame, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICBitmapFrameDecode])
}
unsafe extern "win64" fn frm_get_size(this: PFrame, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() { return E_INVALIDARG; }
    let info = &ComObj::inner(this).info;
    std::ptr::write_unaligned(pw, info.width);
    std::ptr::write_unaligned(ph, info.height);
    S_OK
}
unsafe extern "win64" fn frm_get_pixel_format(this: PFrame, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() { return E_INVALIDARG; }
    write_guid(pfmt, ComObj::inner(this).info.pixel_format);
    S_OK
}
unsafe extern "win64" fn frm_get_resolution(this: PFrame, pdx: *mut f64, pdy: *mut f64) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() { return E_INVALIDARG; }
    let info = &ComObj::inner(this).info;
    std::ptr::write_unaligned(pdx, info.dpi_x);
    std::ptr::write_unaligned(pdy, info.dpi_y);
    S_OK
}
unsafe extern "win64" fn frm_copy_palette(_this: PFrame, _pal: *mut c_void) -> HRESULT {
    WINCODEC_ERR_PALETTEUNAVAILABLE
}
unsafe extern "win64" fn frm_copy_pixels(
    _this: PFrame,
    _prc: *const c_void,
    _stride: u32,
    _buf_sz: u32,
    _buf: *mut u8,
) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn frm_get_meta_reader(_this: PFrame, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn frm_get_color_contexts(
    _this: PFrame,
    _c_count: u32,
    _pp_ctx: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    if pc_actual.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pc_actual, 0);
    S_OK
}
unsafe extern "win64" fn frm_get_thumbnail(_this: PFrame, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_CODECNOTHUMBNAIL
}

fn wmp_frame_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            frm_qi as *const () as usize,
            com_add_ref::<WmpFrameInner> as *const () as usize,
            com_release::<WmpFrameInner> as *const () as usize,
            frm_get_size as *const () as usize,
            frm_get_pixel_format as *const () as usize,
            frm_get_resolution as *const () as usize,
            frm_copy_palette as *const () as usize,
            frm_copy_pixels as *const () as usize,
            frm_get_meta_reader as *const () as usize,
            frm_get_color_contexts as *const () as usize,
            frm_get_thumbnail as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWICBitmapDecoder (14 slots)
// ---------------------------------------------------------------------------

struct WmpDecoderInner {
    parsed: Mutex<Option<JxrHeaderInfo>>,
}
impl Drop for WmpDecoderInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PDec = *mut ComObj<WmpDecoderInner>;

unsafe extern "win64" fn dec_qi(this: PDec, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapDecoder])
}
unsafe extern "win64" fn dec_query_capability(
    _this: PDec,
    p_stream: *mut c_void,
    pdw_cap: *mut u32,
) -> HRESULT {
    if p_stream.is_null() || pdw_cap.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pdw_cap, 0);
    let data = match read_all_from_istream(p_stream, 16) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if data.len() >= 4 && &data[0..4] == b"II\xBC\x01" {
        std::ptr::write_unaligned(
            pdw_cap,
            WICBitmapDecoderCapabilitySameEncoder | WICBitmapDecoderCapabilityCanDecodeSomeImages,
        );
    }
    S_OK
}
unsafe extern "win64" fn dec_initialize(
    this: PDec,
    p_stream: *mut c_void,
    _cache_opts: u32,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() { return E_INVALIDARG; }
    if ComObj::inner(this).parsed.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let data = match read_all_from_istream(p_stream, 16 * 1024 * 1024) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let info = match parse_jxr_header(&data) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let mut g = ComObj::inner(this).parsed.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_some() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    *g = Some(info);
    S_OK
}
unsafe extern "win64" fn dec_get_container_format(_this: PDec, pfmt: *mut Guid) -> HRESULT {
    if pfmt.is_null() { return E_INVALIDARG; }
    write_guid(pfmt, GUID_ContainerFormatWmp);
    S_OK
}
unsafe extern "win64" fn dec_get_decoder_info(_this: PDec, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn dec_copy_palette(_this: PDec, _pal: *mut c_void) -> HRESULT {
    WINCODEC_ERR_PALETTEUNAVAILABLE
}
unsafe extern "win64" fn dec_get_meta_reader(_this: PDec, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn dec_get_preview(_this: PDec, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn dec_get_color_contexts(
    _this: PDec,
    _c_count: u32,
    _pp_ctx: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    if pc_actual.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pc_actual, 0);
    S_OK
}
unsafe extern "win64" fn dec_get_thumbnail(_this: PDec, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_CODECNOTHUMBNAIL
}
unsafe extern "win64" fn dec_get_frame_count(this: PDec, pcount: *mut u32) -> HRESULT {
    if this.is_null() || pcount.is_null() { return E_INVALIDARG; }
    let has = ComObj::inner(this).parsed.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if !has {
        return WINCODEC_ERR_NOTINITIALIZED;
    }
    std::ptr::write_unaligned(pcount, 1);
    S_OK
}
unsafe extern "win64" fn dec_get_frame(this: PDec, idx: u32, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_INVALIDARG; }
    write_null_out(out);
    let info = ComObj::inner(this).parsed.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(info) = info else { return WINCODEC_ERR_NOTINITIALIZED; };
    if idx != 0 {
        return WINCODEC_ERR_FRAMEMISSING;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let frm = ComObj::new(wmp_frame_vtbl(), WmpFrameInner { info }) as *mut c_void;
    std::ptr::write_unaligned(out, frm);
    S_OK
}

fn wmp_decoder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dec_qi as *const () as usize,
            com_add_ref::<WmpDecoderInner> as *const () as usize,
            com_release::<WmpDecoderInner> as *const () as usize,
            dec_query_capability as *const () as usize,
            dec_initialize as *const () as usize,
            dec_get_container_format as *const () as usize,
            dec_get_decoder_info as *const () as usize,
            dec_copy_palette as *const () as usize,
            dec_get_meta_reader as *const () as usize,
            dec_get_preview as *const () as usize,
            dec_get_color_contexts as *const () as usize,
            dec_get_thumbnail as *const () as usize,
            dec_get_frame_count as *const () as usize,
            dec_get_frame as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWICBitmapEncoder (13 slots)
// ---------------------------------------------------------------------------

struct WmpEncoderInner {
    initialized: Mutex<bool>,
}
impl Drop for WmpEncoderInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PEnc = *mut ComObj<WmpEncoderInner>;

unsafe extern "win64" fn enc_qi(this: PEnc, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapEncoder])
}
unsafe extern "win64" fn enc_initialize(this: PEnc, stream: *mut c_void, _opt: u32) -> HRESULT {
    if this.is_null() || stream.is_null() { return E_INVALIDARG; }
    let mut g = ComObj::inner(this).initialized.lock().unwrap_or_else(|e| e.into_inner());
    if *g { return WINCODEC_ERR_WRONGSTATE; }
    *g = true;
    S_OK
}
unsafe extern "win64" fn enc_get_container_format(_this: PEnc, pfmt: *mut Guid) -> HRESULT {
    if pfmt.is_null() { return E_INVALIDARG; }
    write_guid(pfmt, GUID_ContainerFormatWmp);
    S_OK
}
unsafe extern "win64" fn enc_unsup_1(_this: PEnc, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn enc_unsup_in_ptr(_this: PEnc, _in_ptr: *mut c_void) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn enc_unsup_0(_this: PEnc) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn enc_unsup_2(_this: PEnc, _a: u32, _b: *mut c_void) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}
unsafe extern "win64" fn enc_create_new_frame(
    _this: PEnc,
    pp_frame: *mut *mut c_void,
    pp_opts: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_frame);
    write_null_out(pp_opts);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

fn wmp_encoder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enc_qi as *const () as usize,
            com_add_ref::<WmpEncoderInner> as *const () as usize,
            com_release::<WmpEncoderInner> as *const () as usize,
            enc_initialize as *const () as usize,
            enc_get_container_format as *const () as usize,
            enc_unsup_1 as *const () as usize,        // GetEncoderInfo
            enc_unsup_2 as *const () as usize,        // SetColorContexts
            enc_unsup_in_ptr as *const () as usize,   // SetPalette
            enc_unsup_in_ptr as *const () as usize,   // SetThumbnail
            enc_unsup_in_ptr as *const () as usize,   // SetPreview
            enc_create_new_frame as *const () as usize,
            enc_unsup_0 as *const () as usize,        // Commit
            enc_unsup_1 as *const () as usize,        // GetMetadataQueryWriter
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports (Wine 11.23 wmphoto.spec)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum WmphotoClass {
    Decoder,
    Encoder,
}

struct WmphotoFactoryInner {
    kind: WmphotoClass,
}
impl Drop for WmphotoFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<WmphotoFactoryInner>;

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
        WmphotoClass::Decoder => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(wmp_decoder_vtbl(), WmpDecoderInner { parsed: Mutex::new(None) });
            let hr = dec_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        WmphotoClass::Encoder => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(wmp_encoder_vtbl(), WmpEncoderInner { initialized: Mutex::new(false) });
            let hr = enc_qi(obj, riid, ppv);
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
            com_add_ref::<WmphotoFactoryInner> as *const () as usize,
            com_release::<WmphotoFactoryInner> as *const () as usize,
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
    let kind = if clsid == CLSID_WICWmpDecoder {
        WmphotoClass::Decoder
    } else if clsid == CLSID_WICWmpEncoder {
        WmphotoClass::Encoder
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), WmphotoFactoryInner { kind });
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[allow(dead_code)]
fn _keep_imports() {
    let _ = com_call_slot_raw;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, IID_IWICImagingFactory};

    fn build_synthetic_jxr(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        // Header: 'I','I', 0xBC, 0x01, IFD0 offset = 8
        buf.extend_from_slice(b"II\xBC\x01");
        buf.extend_from_slice(&8u32.to_le_bytes());
        // IFD0: 3 entries (0xBC01 pixel format, 0xBC80 width, 0xBC81 height)
        buf.extend_from_slice(&3u16.to_le_bytes());
        let guid_off = (8 + 2 + 3 * 12 + 4) as u32;
        // Tag 0xBC01 (BYTE, 16, guid_off)
        buf.extend_from_slice(&0xBC01u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&guid_off.to_le_bytes());
        // Tag 0xBC80 (LONG, 1, width)
        buf.extend_from_slice(&0xBC80u16.to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&width.to_le_bytes());
        // Tag 0xBC81 (LONG, 1, height)
        buf.extend_from_slice(&0xBC81u16.to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&height.to_le_bytes());
        // Next IFD = 0
        buf.extend_from_slice(&0u32.to_le_bytes());
        // Pixel format GUID payload
        buf.extend_from_slice(&GUID_WICPixelFormat24bppBGR.to_bytes());
        buf
    }

    #[test]
    fn exports_present_in_wmphoto_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "wmphoto.dll").expect("wmphoto.dll registered");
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
    fn wmp_decoder_parses_jxr_ifd_header_via_wic_stream() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_WICWmpDecoder, &IID_IClassFactory, &mut cf), S_OK);
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IWICBitmapDecoder as *const Guid as u64, &mut dec as *mut _ as u64),
                S_OK
            );

            // Container format == GUID_ContainerFormatWmp
            let mut fmt = Guid::ZERO;
            assert_eq!(com_call_slot(dec, 5, &mut fmt as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(fmt, GUID_ContainerFormatWmp);

            // Create a WIC IWICStream backed by our synthetic JXR bytes
            let jxr = build_synthetic_jxr(320, 240);
            let mut wic_fac: *mut c_void = std::ptr::null_mut();
            let iid_bytes = IID_IWICImagingFactory.to_bytes();
            assert_eq!(crate::misc::windowscodecs::create_imaging_factory(&iid_bytes, &mut wic_fac), S_OK);
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(wic_fac, 14, &mut stream as *mut _ as u64, 0, 0), S_OK);
            // IWICStream::InitializeFromMemory is slot 16
            assert_eq!(com_call_slot(stream, 16, jxr.as_ptr() as u64, jxr.len() as u64, 0), S_OK);

            // QueryCapability -> CanDecodeSomeImages | SameEncoder
            let mut cap = 0u32;
            assert_eq!(com_call_slot(dec, 3, stream as u64, &mut cap as *mut _ as u64, 0), S_OK);
            assert_eq!(cap, WICBitmapDecoderCapabilitySameEncoder | WICBitmapDecoderCapabilityCanDecodeSomeImages);

            // Initialize & read frame dimensions
            assert_eq!(com_call_slot(dec, 4, stream as u64, 0, 0), S_OK);
            let mut fc = 0u32;
            assert_eq!(com_call_slot(dec, 12, &mut fc as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(fc, 1);

            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(dec, 13, 0, &mut frame as *mut _ as u64, 0), S_OK);
            let (mut w, mut h) = (0u32, 0u32);
            assert_eq!(com_call_slot(frame, 3, &mut w as *mut _ as u64, &mut h as *mut _ as u64, 0), S_OK);
            assert_eq!((w, h), (320, 240));

            com_call_release(frame);
            com_call_release(stream);
            com_call_release(wic_fac);
            com_call_release(dec);
            com_call_release(cf);
        }
    }

    #[test]
    fn wmp_encoder_set_input_ptrs_do_not_corrupt_caller_objects() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_WICWmpEncoder, &IID_IClassFactory, &mut cf), S_OK);
            let mut enc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IWICBitmapEncoder as *const Guid as u64, &mut enc as *mut _ as u64),
                S_OK
            );
            // Sentinel object with non-zero "vtable pointer" in its first word.
            let mut fake_com_obj: [usize; 2] = [0xDEAD_BEEF_CAFE_BABE, 1];
            let obj_ptr = fake_com_obj.as_mut_ptr() as *mut c_void;
            for slot in [7usize, 8, 9] {
                assert_eq!(
                    com_call_slot(enc, slot, obj_ptr as u64, 0, 0),
                    WINCODEC_ERR_UNSUPPORTEDOPERATION
                );
                assert_eq!(
                    fake_com_obj[0], 0xDEAD_BEEF_CAFE_BABE,
                    "encoder slot {slot} must not overwrite input COM object vtable"
                );
            }
            com_call_release(enc);
            com_call_release(cf);
        }
    }
}
