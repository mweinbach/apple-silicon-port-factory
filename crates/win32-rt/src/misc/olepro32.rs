// Ported from Wine 11.23 dlls/olepro32/ & dlls/oleaut32/ (LGPL-2.1-or-later)
//! `olepro32.dll`: OLE Property / Font / Picture / Color helpers (`OleIconToCursor`,
//! `OleCreatePropertyFrame`, `OleCreatePropertyFrameIndirect`, `OleLoadPicture`,
//! `OleCreatePictureIndirect`, `OleCreateFontIndirect`, `OleTranslateColor`) plus
//! `IFont`, `IPicture`, `IPersistStream` COM objects and standard COM DLL exports.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_guid, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IPersist,
    IID_IUnknown,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use crate::user32::cursor::CopyIcon;
use crate::user32::misc::GetSysColor;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

mod frame;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (248, "OleIconToCursor"),
    (249, "OleCreatePropertyFrameIndirect"),
    (250, "OleCreatePropertyFrame"),
    (251, "OleLoadPicture"),
    (252, "OleCreatePictureIndirect"),
    (253, "OleCreateFontIndirect"),
    (254, "OleTranslateColor"),
    (255, "DllCanUnloadNow"),
    (256, "DllGetClassObject"),
    (257, "DllRegisterServer"),
    (258, "DllUnregisterServer"),
];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Constants
// ---------------------------------------------------------------------------

pub const CLSID_StdFont: Guid = guid("0be35203-8f91-11ce-9de3-00aa004bb851");
pub const CLSID_StdPicture: Guid = guid("0be35204-8f91-11ce-9de3-00aa004bb851");
pub const IID_IFont: Guid = guid("bef6e002-a874-101a-8bba-00aa00300cab");
pub const IID_IFontDisp: Guid = guid("bef6e003-a874-101a-8bba-00aa00300cab");
pub const IID_IPicture: Guid = guid("7bf80980-bf32-101a-8bbb-00aa00300cab");
pub const IID_IPictureDisp: Guid = guid("7bf80981-bf32-101a-8bbb-00aa00300cab");
pub const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CTL_E_INVALIDPROPERTYVALUE: HRESULT = 0x800A_017Cu32 as i32;
const CTL_E_INVALIDPICTURE: HRESULT = 0x800A_01E1u32 as i32;

const PICTYPE_UNINITIALIZED: i16 = -1;
const PICTYPE_NONE: i16 = 0;
const PICTYPE_BITMAP: i16 = 1;
const PICTYPE_METAFILE: i16 = 2;
const PICTYPE_ICON: i16 = 3;
const PICTYPE_ENHMETAFILE: i16 = 4;

const PICTURE_SCALABLE: u32 = 0x1;
const PICTURE_TRANSPARENT: u32 = 0x2;

const COLOR_SCROLLBAR: i32 = 0;
const COLOR_MENUBAR: i32 = 30;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Win64 ABI Structs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FONTDESC {
    pub cbSizeofstruct: u32,
    pub _pad0: u32,
    pub lpstrName: LPWSTR,
    pub cySize: i64,
    pub sWeight: i16,
    pub sCharset: i16,
    pub fItalic: BOOL,
    pub fUnderline: BOOL,
    pub fStrikethrough: BOOL,
}
const _: () = assert!(std::mem::size_of::<FONTDESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PICTDESC {
    pub cbSizeofstruct: u32,
    pub picType: u32,
    pub h_primary: usize,
    pub arg1: usize, // bmp.hpal: HPALETTE, or (wmf.xExt: i32, wmf.yExt: i32)
}
const _: () = assert!(std::mem::size_of::<PICTDESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OCPFIPARAMS {
    pub cbStructSize: u32,
    pub _pad0: u32,
    pub hWndOwner: HWND,
    pub x: i32,
    pub y: i32,
    pub lpszCaption: LPCWSTR,
    pub cObjects: u32,
    pub _pad1: u32,
    pub lplpUnk: *mut *mut c_void,
    pub cPages: u32,
    pub _pad2: u32,
    pub lpPages: *const Guid,
    pub lcid: LCID,
    pub dispidInitialProperty: i32,
}

// ---------------------------------------------------------------------------
// Generic IDispatch stub methods for IFontDisp / IPictureDisp tear-off faces
// ---------------------------------------------------------------------------

unsafe extern "win64" fn olepro_disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn olepro_disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _itinfo: u32,
    _lcid: LCID,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn olepro_disp_get_ids_of_names<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *const *const u16,
    _cnames: u32,
    _lcid: LCID,
    _rgdispid: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn olepro_disp_invoke<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _wflags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep: *mut c_void,
    _argerr: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// IFont + IFontDisp COM Object (IFont: 27 slots; IFontDisp: 7 IDispatch slots)
// ---------------------------------------------------------------------------

struct OleFontState {
    name: String,
    cy_size: i64,
    weight: i16,
    charset: i16,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    cy_logical: i32,
    cy_himetric: i32,
    hfont: usize,
}

struct OleFontInner {
    state: Mutex<OleFontState>,
}

impl Drop for OleFontInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POleFont = *mut ComObj<OleFontInner>;

struct FontDispFace {
    font: POleFont,
}

impl Drop for FontDispFace {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.font);
        }
    }
}

type PFontDisp = *mut ComObj<FontDispFace>;

unsafe extern "win64" fn font_disp_qi(
    this: PFontDisp,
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
    if iid == IID_IDispatch || iid == IID_IFontDisp {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    font_qi(ComObj::inner(this).font, &iid, ppv)
}

fn ole_font_disp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            font_disp_qi as *const () as usize,
            com_add_ref::<FontDispFace> as *const () as usize,
            com_release::<FontDispFace> as *const () as usize,
            olepro_disp_get_type_info_count::<FontDispFace> as *const () as usize,
            olepro_disp_get_type_info::<FontDispFace> as *const () as usize,
            olepro_disp_get_ids_of_names::<FontDispFace> as *const () as usize,
            olepro_disp_invoke::<FontDispFace> as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn font_qi(
    this: POleFont,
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
    if iid == IID_IUnknown || iid == IID_IFont {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDispatch || iid == IID_IFontDisp {
        ComObj::add_ref(this);
        let disp = ComObj::new(ole_font_disp_vtbl(), FontDispFace { font: this });
        std::ptr::write_unaligned(ppv, disp as *mut c_void);
        return S_OK;
    }
    crate::com::warn_qi_failed_once("olepro32::IFont", &iid);
    E_NOINTERFACE
}

unsafe extern "win64" fn font_get_name(this: POleFont, pname: *mut *mut u16) -> HRESULT {
    if this.is_null() || pname.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let w = to_wide_z(&st.name);
    let bstr = SysAllocString(w.as_ptr());
    std::ptr::write_unaligned(pname, bstr);
    if bstr.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn font_put_name(this: POleFont, name: *const u16) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if name.is_null() {
        return CTL_E_INVALIDPROPERTYVALUE;
    }
    let s = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.name = s;
    S_OK
}

unsafe extern "win64" fn font_get_size(this: POleFont, psize: *mut i64) -> HRESULT {
    if this.is_null() || psize.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(psize, st.cy_size);
    S_OK
}

unsafe extern "win64" fn font_put_size(this: POleFont, size: i64) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.cy_size = size;
    S_OK
}

unsafe extern "win64" fn font_get_bold(this: POleFont, pbold: *mut BOOL) -> HRESULT {
    if this.is_null() || pbold.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pbold, if st.weight > 550 { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn font_put_bold(this: POleFont, bold: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.weight = if bold != 0 { 700 } else { 400 };
    S_OK
}

unsafe extern "win64" fn font_get_italic(this: POleFont, pitalic: *mut BOOL) -> HRESULT {
    if this.is_null() || pitalic.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pitalic, if st.italic { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn font_put_italic(this: POleFont, italic: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.italic = italic != 0;
    S_OK
}

unsafe extern "win64" fn font_get_underline(this: POleFont, punderline: *mut BOOL) -> HRESULT {
    if this.is_null() || punderline.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(punderline, if st.underline { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn font_put_underline(this: POleFont, underline: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.underline = underline != 0;
    S_OK
}

unsafe extern "win64" fn font_get_strikethrough(this: POleFont, pstrike: *mut BOOL) -> HRESULT {
    if this.is_null() || pstrike.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pstrike, if st.strikethrough { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn font_put_strikethrough(this: POleFont, strike: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.strikethrough = strike != 0;
    S_OK
}

unsafe extern "win64" fn font_get_weight(this: POleFont, pweight: *mut i16) -> HRESULT {
    if this.is_null() || pweight.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pweight, st.weight);
    S_OK
}

unsafe extern "win64" fn font_put_weight(this: POleFont, weight: i16) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.weight = weight;
    S_OK
}

unsafe extern "win64" fn font_get_charset(this: POleFont, pcharset: *mut i16) -> HRESULT {
    if this.is_null() || pcharset.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pcharset, st.charset);
    S_OK
}

unsafe extern "win64" fn font_put_charset(this: POleFont, charset: i16) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.charset = charset;
    S_OK
}

unsafe extern "win64" fn font_get_hfont(this: POleFont, phfont: *mut usize) -> HRESULT {
    if this.is_null() || phfont.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phfont, st.hfont);
    S_OK
}

unsafe extern "win64" fn font_clone(this: POleFont, ppfont: *mut *mut c_void) -> HRESULT {
    if ppfont.is_null() {
        return E_POINTER;
    }
    write_null_out(ppfont);
    if this.is_null() {
        return E_POINTER;
    }
    let cloned = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        OleFontState {
            name: st.name.clone(),
            cy_size: st.cy_size,
            weight: st.weight,
            charset: st.charset,
            italic: st.italic,
            underline: st.underline,
            strikethrough: st.strikethrough,
            cy_logical: st.cy_logical,
            cy_himetric: st.cy_himetric,
            hfont: st.hfont,
        }
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(ole_font_vtbl(), OleFontInner { state: Mutex::new(cloned) });
    std::ptr::write_unaligned(ppfont, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn font_is_equal(this: POleFont, other: *mut c_void) -> HRESULT {
    if this.is_null() || other.is_null() {
        return E_POINTER;
    }
    let (name, cy_size, weight, charset, italic, underline, strike) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.name.clone(),
            st.cy_size,
            st.weight,
            st.charset,
            st.italic,
            st.underline,
            st.strikethrough,
        )
    };
    let mut o_name: *mut u16 = std::ptr::null_mut();
    let mut o_size: i64 = 0;
    let mut o_weight: i16 = 0;
    let mut o_charset: i16 = 0;
    let mut o_italic: BOOL = 0;
    let mut o_underline: BOOL = 0;
    let mut o_strike: BOOL = 0;
    let _ = com_call_slot(other, 3, &mut o_name as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 5, &mut o_size as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 9, &mut o_italic as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 11, &mut o_underline as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 13, &mut o_strike as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 15, &mut o_weight as *mut _ as u64, 0, 0);
    let _ = com_call_slot(other, 17, &mut o_charset as *mut _ as u64, 0, 0);
    let other_name = if o_name.is_null() {
        String::new()
    } else {
        let s = read_wide_z(o_name, DEFAULT_MAX_STR_LEN);
        SysFreeString(o_name);
        s
    };
    let eq = name.eq_ignore_ascii_case(&other_name)
        && cy_size == o_size
        && weight == o_weight
        && charset == o_charset
        && italic == (o_italic != 0)
        && underline == (o_underline != 0)
        && strike == (o_strike != 0);
    if eq { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn font_set_ratio(
    this: POleFont,
    cy_logical: i32,
    cy_himetric: i32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if cy_logical == 0 || cy_himetric == 0 {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.cy_logical = cy_logical;
    st.cy_himetric = cy_himetric;
    S_OK
}

unsafe extern "win64" fn font_query_text_metrics(this: POleFont, ptm: *mut u8) -> HRESULT {
    if this.is_null() || ptm.is_null() {
        return E_POINTER;
    }
    // TEXTMETRICW is 60 bytes; fill baseline metrics derived from font point size.
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let pt = ((st.cy_size / 10_000).clamp(6, 200)) as i32;
    let height = (pt * 96 / 72).max(8);
    let ascent = (height * 4) / 5;
    let descent = height - ascent;
    let mut buf = [0u8; 60];
    buf[0..4].copy_from_slice(&height.to_le_bytes()); // tmHeight
    buf[4..8].copy_from_slice(&ascent.to_le_bytes()); // tmAscent
    buf[8..12].copy_from_slice(&descent.to_le_bytes()); // tmDescent
    buf[20..24].copy_from_slice(&(height / 2).to_le_bytes()); // tmAveCharWidth
    buf[24..28].copy_from_slice(&height.to_le_bytes()); // tmMaxCharWidth
    buf[28..32].copy_from_slice(&(st.weight as i32).to_le_bytes()); // tmWeight
    buf[52] = if st.italic { 1 } else { 0 }; // tmItalic
    buf[53] = if st.underline { 1 } else { 0 }; // tmUnderlined
    buf[54] = if st.strikethrough { 1 } else { 0 }; // tmStruckOut
    buf[56] = st.charset as u8; // tmCharSet
    std::ptr::copy_nonoverlapping(buf.as_ptr(), ptm, buf.len());
    S_OK
}

unsafe extern "win64" fn font_add_ref_hfont(_this: POleFont, hfont: usize) -> HRESULT {
    if hfont == 0 { E_INVALIDARG } else { S_OK }
}

unsafe extern "win64" fn font_release_hfont(_this: POleFont, hfont: usize) -> HRESULT {
    if hfont == 0 { E_INVALIDARG } else { S_OK }
}

unsafe extern "win64" fn font_set_hdc(_this: POleFont, _hdc: usize) -> HRESULT {
    S_OK
}

fn ole_font_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            font_qi as *const () as usize,
            com_add_ref::<OleFontInner> as *const () as usize,
            com_release::<OleFontInner> as *const () as usize,
            font_get_name as *const () as usize,
            font_put_name as *const () as usize,
            font_get_size as *const () as usize,
            font_put_size as *const () as usize,
            font_get_bold as *const () as usize,
            font_put_bold as *const () as usize,
            font_get_italic as *const () as usize,
            font_put_italic as *const () as usize,
            font_get_underline as *const () as usize,
            font_put_underline as *const () as usize,
            font_get_strikethrough as *const () as usize,
            font_put_strikethrough as *const () as usize,
            font_get_weight as *const () as usize,
            font_put_weight as *const () as usize,
            font_get_charset as *const () as usize,
            font_put_charset as *const () as usize,
            font_get_hfont as *const () as usize,
            font_clone as *const () as usize,
            font_is_equal as *const () as usize,
            font_set_ratio as *const () as usize,
            font_query_text_metrics as *const () as usize,
            font_add_ref_hfont as *const () as usize,
            font_release_hfont as *const () as usize,
            font_set_hdc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IPicture + IPersistStream COM Object
// ---------------------------------------------------------------------------

struct OlePictureState {
    pic_type: i16,
    handle: usize,
    hpal: usize,
    width_himetric: i32,
    height_himetric: i32,
    cur_dc: usize,
    keep_original: bool,
    dirty: bool,
    raw_data: Vec<u8>,
}

struct OlePictureInner {
    state: Mutex<OlePictureState>,
}

impl Drop for OlePictureInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POlePicture = *mut ComObj<OlePictureInner>;

struct PicturePersistStream {
    pic: POlePicture,
}

impl Drop for PicturePersistStream {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.pic);
        }
    }
}

type PPicPersist = *mut ComObj<PicturePersistStream>;

struct PictureDispFace {
    pic: POlePicture,
}

impl Drop for PictureDispFace {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.pic);
        }
    }
}

type PPicDisp = *mut ComObj<PictureDispFace>;

unsafe extern "win64" fn pic_disp_qi(
    this: PPicDisp,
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
    if iid == IID_IDispatch || iid == IID_IPictureDisp {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    pic_qi(ComObj::inner(this).pic, &iid, ppv)
}

fn ole_picture_disp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pic_disp_qi as *const () as usize,
            com_add_ref::<PictureDispFace> as *const () as usize,
            com_release::<PictureDispFace> as *const () as usize,
            olepro_disp_get_type_info_count::<PictureDispFace> as *const () as usize,
            olepro_disp_get_type_info::<PictureDispFace> as *const () as usize,
            olepro_disp_get_ids_of_names::<PictureDispFace> as *const () as usize,
            olepro_disp_invoke::<PictureDispFace> as *const () as usize,
        ]
    })
}

fn pixels_to_himetric(px: i32) -> i32 {
    ((px as i64) * 2540 / 96) as i32
}

fn parse_image_header(data: &[u8]) -> Option<(i16, i32, i32)> {
    // Strip optional OLE Picture stream header: "lt\0\0" (0x0000746C) + 4-byte length (at most once).
    let data = if data.len() >= 12 && u32::from_le_bytes(data[0..4].try_into().ok()?) == 0x0000_746C
    {
        &data[8..]
    } else {
        data
    };
    // BMP: 'B','M' + BITMAPINFOHEADER at offset 14
    if data.len() >= 26 && &data[0..2] == b"BM" {
        let w = i32::from_le_bytes(data[18..22].try_into().ok()?);
        let h_raw = i32::from_le_bytes(data[22..26].try_into().ok()?);
        let h = h_raw.checked_abs()?;
        if w > 0 && h > 0 {
            return Some((PICTYPE_BITMAP, pixels_to_himetric(w), pixels_to_himetric(h)));
        }
    }
    // GIF: GIF87a / GIF89a
    if data.len() >= 10 && (&data[0..6] == b"GIF87a" || &data[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([data[6], data[7]]) as i32;
        let h = u16::from_le_bytes([data[8], data[9]]) as i32;
        return Some((PICTYPE_BITMAP, pixels_to_himetric(w), pixels_to_himetric(h)));
    }
    // PNG: 8-byte signature + IHDR
    if data.len() >= 24 && &data[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes(data[16..20].try_into().ok()?) as i32;
        let h = u32::from_be_bytes(data[20..24].try_into().ok()?) as i32;
        return Some((PICTYPE_BITMAP, pixels_to_himetric(w), pixels_to_himetric(h)));
    }
    // JPEG: SOI (FF D8) -> scan for SOF0/SOF2
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 < data.len() {
            if data[i] != 0xFF {
                break;
            }
            let marker = data[i + 1];
            i += 2;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > data.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
            if matches!(marker, 0xC0 | 0xC1 | 0xC2) && i + 7 <= data.len() {
                let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as i32;
                let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as i32;
                return Some((PICTYPE_BITMAP, pixels_to_himetric(w), pixels_to_himetric(h)));
            }
            if seg_len < 2 || i + seg_len > data.len() {
                break;
            }
            i += seg_len;
        }
        return Some((PICTYPE_BITMAP, 0, 0));
    }
    // ICO / CUR: reserved=0, type=1 or 2, count>=1
    if data.len() >= 22 && data[0] == 0 && data[1] == 0 && (data[2] == 1 || data[2] == 2) && data[3] == 0 {
        let w = if data[6] == 0 { 256 } else { data[6] as i32 };
        let h = if data[7] == 0 { 256 } else { data[7] as i32 };
        return Some((PICTYPE_ICON, pixels_to_himetric(w), pixels_to_himetric(h)));
    }
    None
}

unsafe extern "win64" fn pic_ps_qi(
    this: PPicPersist,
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
    if iid == IID_IPersist || iid == IID_IPersistStream {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    pic_qi(ComObj::inner(this).pic, &iid, ppv)
}

unsafe extern "win64" fn pic_ps_get_class_id(_this: PPicPersist, pclsid: *mut Guid) -> HRESULT {
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_StdPicture);
    S_OK
}

unsafe extern "win64" fn pic_ps_is_dirty(this: PPicPersist) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let pic = ComObj::inner(this).pic;
    let st = ComObj::inner(pic).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.dirty { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn pic_ps_load(this: PPicPersist, pstm: *mut c_void) -> HRESULT {
    if this.is_null() || pstm.is_null() {
        return E_POINTER;
    }
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut nread = 0u32;
        let hr = com_call_slot(
            pstm,
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            &mut nread as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        let got = (nread as usize).min(chunk.len());
        if got == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..got]);
        if data.len() > 64 * 1024 * 1024 {
            return E_OUTOFMEMORY;
        }
    }
    let Some((pic_type, w, h)) = parse_image_header(&data) else {
        return CTL_E_INVALIDPICTURE;
    };
    let pic = ComObj::inner(this).pic;
    let mut st = ComObj::inner(pic).state.lock().unwrap_or_else(|e| e.into_inner());
    st.pic_type = pic_type;
    st.width_himetric = w;
    st.height_himetric = h;
    st.raw_data = data;
    st.dirty = false;
    S_OK
}

unsafe extern "win64" fn pic_ps_save(
    this: PPicPersist,
    pstm: *mut c_void,
    f_clear_dirty: BOOL,
) -> HRESULT {
    if this.is_null() || pstm.is_null() {
        return E_POINTER;
    }
    let pic = ComObj::inner(this).pic;
    let bytes = {
        let mut st = ComObj::inner(pic).state.lock().unwrap_or_else(|e| e.into_inner());
        if f_clear_dirty != 0 {
            st.dirty = false;
        }
        st.raw_data.clone()
    };
    if bytes.is_empty() {
        return S_OK;
    }
    let mut written = 0u32;
    com_call_slot(
        pstm,
        4,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        &mut written as *mut u32 as u64,
    )
}

unsafe extern "win64" fn pic_ps_get_size_max(this: PPicPersist, pcb_size: *mut u64) -> HRESULT {
    if this.is_null() || pcb_size.is_null() {
        return E_POINTER;
    }
    let pic = ComObj::inner(this).pic;
    let st = ComObj::inner(pic).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pcb_size, st.raw_data.len() as u64);
    S_OK
}

fn pic_persist_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pic_ps_qi as *const () as usize,
            com_add_ref::<PicturePersistStream> as *const () as usize,
            com_release::<PicturePersistStream> as *const () as usize,
            pic_ps_get_class_id as *const () as usize,
            pic_ps_is_dirty as *const () as usize,
            pic_ps_load as *const () as usize,
            pic_ps_save as *const () as usize,
            pic_ps_get_size_max as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn pic_qi(
    this: POlePicture,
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
    if iid == IID_IUnknown || iid == IID_IPicture {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDispatch || iid == IID_IPictureDisp {
        ComObj::add_ref(this);
        let disp = ComObj::new(ole_picture_disp_vtbl(), PictureDispFace { pic: this });
        std::ptr::write_unaligned(ppv, disp as *mut c_void);
        return S_OK;
    }
    if iid == IID_IPersist || iid == IID_IPersistStream {
        ComObj::add_ref(this);
        let ps = ComObj::new(pic_persist_stream_vtbl(), PicturePersistStream { pic: this });
        std::ptr::write_unaligned(ppv, ps as *mut c_void);
        return S_OK;
    }
    crate::com::warn_qi_failed_once("olepro32::IPicture", &iid);
    E_NOINTERFACE
}

unsafe extern "win64" fn pic_get_handle(this: POlePicture, phandle: *mut u32) -> HRESULT {
    if this.is_null() || phandle.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phandle, st.handle as u32);
    S_OK
}

unsafe extern "win64" fn pic_get_hpal(this: POlePicture, phpal: *mut u32) -> HRESULT {
    if this.is_null() || phpal.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phpal, st.hpal as u32);
    S_OK
}

unsafe extern "win64" fn pic_get_type(this: POlePicture, ptype: *mut i16) -> HRESULT {
    if this.is_null() || ptype.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ptype, st.pic_type);
    S_OK
}

unsafe extern "win64" fn pic_get_width(this: POlePicture, pwidth: *mut i32) -> HRESULT {
    if this.is_null() || pwidth.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pwidth, st.width_himetric);
    S_OK
}

unsafe extern "win64" fn pic_get_height(this: POlePicture, pheight: *mut i32) -> HRESULT {
    if this.is_null() || pheight.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pheight, st.height_himetric);
    S_OK
}

unsafe extern "win64" fn pic_render(
    this: POlePicture,
    hdc: usize,
    _x: i32,
    _y: i32,
    _cx: i32,
    _cy: i32,
    _x_src: i32,
    _y_src: i32,
    _cx_src: i32,
    _cy_src: i32,
    _prc_wbounds: *const c_void,
) -> HRESULT {
    if this.is_null() || hdc == 0 {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn pic_set_hpal(this: POlePicture, hpal: u32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.hpal = hpal as usize;
    S_OK
}

unsafe extern "win64" fn pic_get_cur_dc(this: POlePicture, phdc: *mut usize) -> HRESULT {
    if this.is_null() || phdc.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phdc, st.cur_dc);
    S_OK
}

unsafe extern "win64" fn pic_select_picture(
    this: POlePicture,
    hdc_in: usize,
    phdc_out: *mut usize,
    phbmp_out: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let prev_dc = st.cur_dc;
    st.cur_dc = hdc_in;
    if !phdc_out.is_null() {
        std::ptr::write_unaligned(phdc_out, prev_dc);
    }
    if !phbmp_out.is_null() {
        std::ptr::write_unaligned(phbmp_out, st.handle as u32);
    }
    S_OK
}

unsafe extern "win64" fn pic_get_keep_original(this: POlePicture, pkeep: *mut BOOL) -> HRESULT {
    if this.is_null() || pkeep.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pkeep, if st.keep_original { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn pic_put_keep_original(this: POlePicture, keep: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.keep_original = keep != 0;
    S_OK
}

unsafe extern "win64" fn pic_picture_changed(this: POlePicture) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn pic_save_as_file(
    this: POlePicture,
    pstm: *mut c_void,
    _f_save_mem_copy: BOOL,
    pcb_size: *mut i32,
) -> HRESULT {
    if this.is_null() || pstm.is_null() {
        return E_POINTER;
    }
    let bytes = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.raw_data.clone()
    };
    let mut written = 0u32;
    let hr = if bytes.is_empty() {
        S_OK
    } else {
        com_call_slot(
            pstm,
            4,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            &mut written as *mut u32 as u64,
        )
    };
    if !pcb_size.is_null() {
        std::ptr::write_unaligned(pcb_size, written as i32);
    }
    hr
}

unsafe extern "win64" fn pic_get_attributes(this: POlePicture, pdw_attr: *mut u32) -> HRESULT {
    if this.is_null() || pdw_attr.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let attr = match st.pic_type {
        PICTYPE_METAFILE | PICTYPE_ENHMETAFILE => PICTURE_SCALABLE | PICTURE_TRANSPARENT,
        PICTYPE_ICON => PICTURE_TRANSPARENT,
        _ => 0,
    };
    std::ptr::write_unaligned(pdw_attr, attr);
    S_OK
}

fn ole_picture_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pic_qi as *const () as usize,
            com_add_ref::<OlePictureInner> as *const () as usize,
            com_release::<OlePictureInner> as *const () as usize,
            pic_get_handle as *const () as usize,
            pic_get_hpal as *const () as usize,
            pic_get_type as *const () as usize,
            pic_get_width as *const () as usize,
            pic_get_height as *const () as usize,
            pic_render as *const () as usize,
            pic_set_hpal as *const () as usize,
            pic_get_cur_dc as *const () as usize,
            pic_select_picture as *const () as usize,
            pic_get_keep_original as *const () as usize,
            pic_put_keep_original as *const () as usize,
            pic_picture_changed as *const () as usize,
            pic_save_as_file as *const () as usize,
            pic_get_attributes as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_StdFont & CLSID_StdPicture
// ---------------------------------------------------------------------------

struct OleProClassFactory {
    clsid: Guid,
}

impl Drop for OleProClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POleProCf = *mut ComObj<OleProClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: POleProCf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: POleProCf,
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
    if clsid == CLSID_StdFont {
        OleCreateFontIndirect(std::ptr::null(), riid, ppv)
    } else if clsid == CLSID_StdPicture {
        OleCreatePictureIndirect(std::ptr::null(), riid, TRUE, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

unsafe extern "win64" fn cf_lock_server(_this: POleProCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn olepro_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<OleProClassFactory> as *const () as usize,
            com_release::<OleProClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Win32 APIs (olepro32.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OleIconToCursor(_hinst_exe: HINSTANCE, h_icon: usize) -> usize {
    if h_icon == 0 {
        return 0;
    }
    CopyIcon(h_icon)
}

pub unsafe extern "win64" fn OleCreatePropertyFrameIndirect(
    lp_params: *const OCPFIPARAMS,
) -> HRESULT {
    // Wine 12.0-rc2 dlls/oleaut32/olepropframe.c checks the full
    // OCPFIPARAMS size and page array even for zero pages. Check the
    // leading count separately so short structures are safe to reject.
    use crate::kernel32::memory::inaccessible;
    let size = std::mem::size_of::<OCPFIPARAMS>();
    if lp_params.is_null() || inaccessible(lp_params as usize, 4, false).is_some() {
        return E_POINTER;
    }
    if lp_params.cast::<u32>().read_unaligned() as usize != size {
        return E_INVALIDARG;
    }
    if inaccessible(lp_params as usize, size, false).is_some() {
        return E_POINTER;
    }
    let params = std::ptr::read_unaligned(lp_params);
    if params.lpPages.is_null() || (params.cObjects > 0 && params.lplpUnk.is_null()) {
        return E_POINTER;
    }
    if params.cPages == 0 {
        return S_OK;
    }
    frame::run(&params)
}

// The ninth argument starts the Darwin stack tail. Consume its entire
// Win64 slot so dwReserved and pvReserved remain at SP+8 and SP+16.
#[cfg(target_arch = "aarch64")]
type PropertyFrameLcidSlot = u64;
#[cfg(not(target_arch = "aarch64"))]
type PropertyFrameLcidSlot = LCID;

pub unsafe extern "win64" fn OleCreatePropertyFrame(
    hwnd_owner: HWND,
    x: u32,
    y: u32,
    lpsz_caption: LPCWSTR,
    c_objects: u32,
    pp_unk: *mut *mut c_void,
    c_pages: u32,
    p_page_clsid: *const Guid,
    lcid: PropertyFrameLcidSlot,
    _dw_reserved: u32,
    _pv_reserved: *mut c_void,
) -> HRESULT {
    let params = OCPFIPARAMS {
        cbStructSize: std::mem::size_of::<OCPFIPARAMS>() as u32,
        _pad0: 0,
        hWndOwner: hwnd_owner,
        x: x as i32,
        y: y as i32,
        lpszCaption: lpsz_caption,
        cObjects: c_objects,
        _pad1: 0,
        lplpUnk: pp_unk,
        cPages: c_pages,
        _pad2: 0,
        lpPages: p_page_clsid,
        lcid: lcid as LCID,
        dispidInitialProperty: 0,
    };
    OleCreatePropertyFrameIndirect(&params)
}

pub unsafe extern "win64" fn OleCreateFontIndirect(
    lp_font_desc: *const FONTDESC,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    let state = if lp_font_desc.is_null() {
        OleFontState {
            name: String::from("System"),
            cy_size: 80_000,
            weight: 0,
            charset: 0,
            italic: false,
            underline: false,
            strikethrough: false,
            cy_logical: 96,
            cy_himetric: 2540,
            hfont: 0,
        }
    } else {
        let fd = std::ptr::read_unaligned(lp_font_desc);
        if fd.lpstrName.is_null() {
            return CTL_E_INVALIDPROPERTYVALUE;
        }
        OleFontState {
            name: read_wide_z(fd.lpstrName, DEFAULT_MAX_STR_LEN),
            cy_size: fd.cySize,
            weight: fd.sWeight,
            charset: fd.sCharset,
            italic: fd.fItalic != 0,
            underline: fd.fUnderline != 0,
            strikethrough: fd.fStrikethrough != 0,
            cy_logical: 96,
            cy_himetric: 2540,
            hfont: 0,
        }
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(ole_font_vtbl(), OleFontInner { state: Mutex::new(state) });
    let hr = font_qi(obj, riid, ppv_obj);
    ComObj::release(obj);
    hr
}

pub unsafe extern "win64" fn OleCreatePictureIndirect(
    lp_pict_desc: *const PICTDESC,
    riid: *const Guid,
    _f_own: BOOL,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    let state = if lp_pict_desc.is_null() {
        OlePictureState {
            pic_type: PICTYPE_UNINITIALIZED,
            handle: 0,
            hpal: 0,
            width_himetric: 0,
            height_himetric: 0,
            cur_dc: 0,
            keep_original: false,
            dirty: false,
            raw_data: Vec::new(),
        }
    } else {
        // Read PICTDESC header first and validate cbSizeofstruct before reading variant fields.
        // Win64 layout (olectl.h): cbSizeofstruct @0 (4), picType @4 (4), handle @8 (8),
        // bmp.hpal @16 (8) OR wmf.xExt @16 (4) + wmf.yExt @20 (4). Total size = 24 bytes;
        // PICTYPE_ICON/ENHMETAFILE callers may pass 16 bytes; NONE/UNINITIALIZED may pass 8 bytes.
        let base = lp_pict_desc as *const u8;
        let cb = std::ptr::read_unaligned(base as *const u32) as usize;
        if cb < 8 {
            return E_INVALIDARG;
        }
        let pic_type_i32 = std::ptr::read_unaligned(base.add(4) as *const i32);
        let (ptype, handle, hpal, w, h) = match pic_type_i32 {
            x if x == PICTYPE_UNINITIALIZED as i32 => (PICTYPE_UNINITIALIZED, 0, 0, 0, 0),
            x if x == PICTYPE_NONE as i32 => (PICTYPE_NONE, 0, 0, 0, 0),
            x if x == PICTYPE_BITMAP as i32 => {
                if cb < 24 {
                    return E_INVALIDARG;
                }
                let hbmp = std::ptr::read_unaligned(base.add(8) as *const usize);
                let pal = std::ptr::read_unaligned(base.add(16) as *const usize);
                (PICTYPE_BITMAP, hbmp, pal, 0, 0)
            }
            x if x == PICTYPE_METAFILE as i32 => {
                if cb < 24 {
                    return E_INVALIDARG;
                }
                let hmeta = std::ptr::read_unaligned(base.add(8) as *const usize);
                let x_ext = std::ptr::read_unaligned(base.add(16) as *const i32);
                let y_ext = std::ptr::read_unaligned(base.add(20) as *const i32);
                (PICTYPE_METAFILE, hmeta, 0, x_ext, y_ext)
            }
            x if x == PICTYPE_ICON as i32 => {
                if cb < 16 {
                    return E_INVALIDARG;
                }
                let hicon = std::ptr::read_unaligned(base.add(8) as *const usize);
                (PICTYPE_ICON, hicon, 0, 0, 0)
            }
            x if x == PICTYPE_ENHMETAFILE as i32 => {
                if cb < 16 {
                    return E_INVALIDARG;
                }
                let hemf = std::ptr::read_unaligned(base.add(8) as *const usize);
                (PICTYPE_ENHMETAFILE, hemf, 0, 0, 0)
            }
            _ => return E_UNEXPECTED_HR,
        };
        OlePictureState {
            pic_type: ptype,
            handle,
            hpal,
            width_himetric: w,
            height_himetric: h,
            cur_dc: 0,
            keep_original: false,
            dirty: false,
            raw_data: Vec::new(),
        }
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(ole_picture_vtbl(), OlePictureInner { state: Mutex::new(state) });
    let hr = pic_qi(obj, riid, ppv_obj);
    ComObj::release(obj);
    hr
}

const E_UNEXPECTED_HR: HRESULT = 0x8000_FFFFu32 as i32;

pub unsafe extern "win64" fn OleLoadPicture(
    lpstream: *mut c_void,
    l_size: i32,
    f_runmode: BOOL,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    if lpstream.is_null() {
        return E_POINTER;
    }
    let mut data = Vec::new();
    let max_to_read = if l_size > 0 { l_size as usize } else { 64 * 1024 * 1024 };
    let mut chunk = [0u8; 4096];
    while data.len() < max_to_read {
        let want = (max_to_read - data.len()).min(chunk.len()) as u32;
        let mut nread = 0u32;
        let hr = com_call_slot(
            lpstream,
            3,
            chunk.as_mut_ptr() as u64,
            want as u64,
            &mut nread as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        let got = (nread as usize).min(want as usize);
        if got == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..got]);
    }
    let Some((pic_type, w, h)) = parse_image_header(&data) else {
        return CTL_E_INVALIDPICTURE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        ole_picture_vtbl(),
        OlePictureInner {
            state: Mutex::new(OlePictureState {
                pic_type,
                handle: 0,
                hpal: 0,
                width_himetric: w,
                height_himetric: h,
                cur_dc: 0,
                keep_original: f_runmode == 0,
                dirty: false,
                raw_data: data,
            }),
        },
    );
    let hr = pic_qi(obj, riid, ppv_obj);
    ComObj::release(obj);
    hr
}

pub unsafe extern "win64" fn OleTranslateColor(
    clr: u32,
    hpal: usize,
    p_color_ref: *mut u32,
) -> HRESULT {
    let high_byte = ((clr >> 24) & 0xFF) as u8;
    let translated = match high_byte {
        0x00 => {
            if hpal != 0 {
                0x0200_0000 | (clr & 0x00FF_FFFF)
            } else {
                clr
            }
        }
        0x01 => clr,
        0x02 => clr,
        0x80 => {
            let index = (clr & 0xFF) as i32;
            if !(COLOR_SCROLLBAR..=COLOR_MENUBAR).contains(&index) {
                return E_INVALIDARG;
            }
            GetSysColor(index)
        }
        _ => return E_INVALIDARG,
    };
    if !p_color_ref.is_null() {
        std::ptr::write_unaligned(p_color_ref, translated);
    }
    S_OK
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
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_StdFont && clsid != CLSID_StdPicture {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(olepro_cf_vtbl(), OleProClassFactory { clsid });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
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
    use crate::com::com_call_release;
    use crate::misc::ole32::CreateStreamOnHGlobal;

    #[test]
    fn ole_translate_color_cases() {
        unsafe {
            let mut cr = 0u32;
            assert_eq!(OleTranslateColor(0x0011_2233, 0, &mut cr), S_OK);
            assert_eq!(cr, 0x0011_2233);
            assert_eq!(OleTranslateColor(0x0011_2233, 0x1234, &mut cr), S_OK);
            assert_eq!(cr, 0x0211_2233);
            assert_eq!(OleTranslateColor(0x8000_0005, 0, &mut cr), S_OK); // COLOR_WINDOW
            assert_eq!(OleTranslateColor(0x8000_00FF, 0, &mut cr), E_INVALIDARG);
            assert_eq!(OleTranslateColor(0x0300_0000, 0, &mut cr), E_INVALIDARG);
            assert_eq!(OleTranslateColor(0x0000_0000, 0, std::ptr::null_mut()), S_OK);
        }
    }

    #[test]
    fn ole_create_font_and_picture_and_load_picture() {
        unsafe {
            let mut font: *mut c_void = std::ptr::null_mut();
            assert_eq!(OleCreateFontIndirect(std::ptr::null(), &IID_IFont, &mut font), S_OK);
            assert!(!font.is_null());
            let mut name_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(font, 3, &mut name_bstr as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(read_wide_z(name_bstr, 64), "System");
            SysFreeString(name_bstr);

            let mut sz: i64 = 0;
            assert_eq!(com_call_slot(font, 5, &mut sz as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(sz, 80_000);

            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(font, 20, &mut cloned as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(font, 21, cloned as u64, 0, 0), S_OK);
            com_call_release(cloned);
            com_call_release(font);

            // Load a minimal valid 16x8 GIF header via IStream
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stm), S_OK);
            let gif = b"GIF89a\x10\x00\x08\x00\x00\x00\x00;";
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(stm, 4, gif.as_ptr() as u64, gif.len() as u64, &mut written as *mut _ as u64),
                S_OK
            );
            assert_eq!(com_call_slot(stm, 5, 0, 0, 0), S_OK); // Seek(0, SET)

            let mut pic: *mut c_void = std::ptr::null_mut();
            assert_eq!(OleLoadPicture(stm, gif.len() as i32, TRUE, &IID_IPicture, &mut pic), S_OK);
            let mut ptype: i16 = 0;
            let mut w: i32 = 0;
            let mut h: i32 = 0;
            assert_eq!(com_call_slot(pic, 5, &mut ptype as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(pic, 6, &mut w as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(pic, 7, &mut h as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(ptype, PICTYPE_BITMAP);
            assert_eq!(w, pixels_to_himetric(16));
            assert_eq!(h, pixels_to_himetric(8));

            com_call_release(pic);
            com_call_release(stm);
        }
    }

    #[test]
    fn property_frame_automation_forwards_validate_win64_parameters() {
        unsafe {
            assert_eq!(std::mem::size_of::<OCPFIPARAMS>(), 72);
            let mut bytes = [0u8; 74];
            let ptr = bytes.as_mut_ptr().add(1).cast::<OCPFIPARAMS>();
            assert_eq!(OleCreatePropertyFrameIndirect(ptr), E_INVALIDARG);
            ptr.cast::<u32>().write_unaligned(72);
            assert_eq!(OleCreatePropertyFrameIndirect(ptr), E_POINTER);
            std::ptr::addr_of_mut!((*ptr).lpPages).write_unaligned(&IID_IUnknown);
            assert_eq!(OleCreatePropertyFrameIndirect(ptr), S_OK);
            std::ptr::addr_of_mut!((*ptr).cPages).write_unaligned(1);
            assert_eq!(OleCreatePropertyFrameIndirect(ptr), 0x8004_0154u32 as i32);
            std::ptr::addr_of_mut!((*ptr).cPages).write_unaligned(101);
            assert_eq!(OleCreatePropertyFrameIndirect(ptr), E_INVALIDARG);
            for (slot, name, function) in [
                (416, "OleCreatePropertyFrameIndirect", OleCreatePropertyFrameIndirect as *const ()),
                (417, "OleCreatePropertyFrame", OleCreatePropertyFrame as *const ()),
            ] {
                assert_eq!(crate::lookup("oleaut32.dll", name), Some(function));
                assert_eq!(crate::lookup_ordinal("oleaut32.dll", slot), Some(function));
            }
        }
    }

    #[test]
    fn olepro32_exports_ordinals_and_class_factory() {
        unsafe {
            assert_eq!(OleCreatePropertyFrameIndirect(std::ptr::null()), E_POINTER);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_StdFont, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());
            com_call_release(cf);

            let bogus = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                DllGetClassObject(&bogus, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );

            assert!(ORDINALS.iter().any(|&(o, n)| o == 248 && n == "OleIconToCursor"));
            assert!(ORDINALS.iter().any(|&(o, n)| o == 254 && n == "OleTranslateColor"));
            assert!(ORDINALS.iter().any(|&(o, n)| o == 255 && n == "DllCanUnloadNow"));
        }
    }

    #[test]
    fn idispatch_faces_pictdesc_layout_and_header_panics() {
        unsafe {
            // 1. Dedicated IDispatch faces for IFontDisp and IPictureDisp (no vtable type confusion)
            let mut font: *mut c_void = std::ptr::null_mut();
            assert_eq!(OleCreateFontIndirect(std::ptr::null(), &IID_IFont, &mut font), S_OK);
            let mut fdisp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(font, 0, &IID_IFontDisp as *const Guid as u64, &mut fdisp as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(font, fdisp);
            let mut ctinfo: u32 = 99;
            assert_eq!(com_call_slot(fdisp, 3, &mut ctinfo as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(ctinfo, 0);
            let mut ptinfo: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_slot(fdisp, 4, 0, 0, &mut ptinfo as *mut _ as u64), E_NOTIMPL);
            assert!(ptinfo.is_null());
            // Round-trip QI back to IFont
            let mut font2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(fdisp, 0, &IID_IFont as *const Guid as u64, &mut font2 as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(font2, font);
            com_call_release(font2);
            com_call_release(fdisp);
            com_call_release(font);

            // 2. Win64 16-byte PICTYPE_ICON PICTDESC (must not read past 16 bytes)
            let mut icon_desc = [0u8; 16];
            icon_desc[0..4].copy_from_slice(&16u32.to_le_bytes());
            icon_desc[4..8].copy_from_slice(&(PICTYPE_ICON as u32).to_le_bytes());
            icon_desc[8..16].copy_from_slice(&0x1234u64.to_le_bytes());
            let mut ipic: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                OleCreatePictureIndirect(icon_desc.as_ptr() as *const PICTDESC, &IID_IPicture, FALSE, &mut ipic),
                S_OK
            );
            let mut pdisp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ipic, 0, &IID_IPictureDisp as *const Guid as u64, &mut pdisp as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(ipic, pdisp);
            ctinfo = 77;
            assert_eq!(com_call_slot(pdisp, 3, &mut ctinfo as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(ctinfo, 0);
            com_call_release(pdisp);
            com_call_release(ipic);

            // 3. Win64 24-byte PICTYPE_METAFILE PICTDESC: xExt @16, yExt @20
            let mut wmf_desc = [0u8; 24];
            wmf_desc[0..4].copy_from_slice(&24u32.to_le_bytes());
            wmf_desc[4..8].copy_from_slice(&(PICTYPE_METAFILE as u32).to_le_bytes());
            wmf_desc[8..16].copy_from_slice(&0x5678u64.to_le_bytes());
            wmf_desc[16..20].copy_from_slice(&320i32.to_le_bytes());
            wmf_desc[20..24].copy_from_slice(&240i32.to_le_bytes());
            let mut wpic: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                OleCreatePictureIndirect(wmf_desc.as_ptr() as *const PICTDESC, &IID_IPicture, FALSE, &mut wpic),
                S_OK
            );
            let mut w: i32 = 0;
            let mut h: i32 = 0;
            assert_eq!(com_call_slot(wpic, 6, &mut w as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(wpic, 7, &mut h as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(w, 320);
            assert_eq!(h, 240);
            com_call_release(wpic);

            // Too-small cbSizeofstruct rejected
            let mut bad_desc = [0u8; 16];
            bad_desc[0..4].copy_from_slice(&12u32.to_le_bytes());
            bad_desc[4..8].copy_from_slice(&(PICTYPE_ICON as u32).to_le_bytes());
            assert_eq!(
                OleCreatePictureIndirect(bad_desc.as_ptr() as *const PICTDESC, &IID_IPicture, FALSE, &mut wpic),
                E_INVALIDARG
            );

            // 4. BMP height == i32::MIN & repeating 0x0000_746C header must not panic/overflow
            let mut bad_bmp = vec![0u8; 32];
            bad_bmp[0..2].copy_from_slice(b"BM");
            bad_bmp[18..22].copy_from_slice(&16i32.to_le_bytes());
            bad_bmp[22..26].copy_from_slice(&i32::MIN.to_le_bytes());
            assert!(parse_image_header(&bad_bmp).is_none());

            let mut rep_lt = Vec::with_capacity(8192);
            for _ in 0..1024 {
                rep_lt.extend_from_slice(&0x0000_746Cu32.to_le_bytes());
                rep_lt.extend_from_slice(&0u32.to_le_bytes());
            }
            assert!(parse_image_header(&rep_lt).is_none());

            // Single 0x0000_746C header + valid GIF still succeeds
            let mut wrapped_gif = Vec::new();
            wrapped_gif.extend_from_slice(&0x0000_746Cu32.to_le_bytes());
            wrapped_gif.extend_from_slice(&14u32.to_le_bytes());
            wrapped_gif.extend_from_slice(b"GIF89a\x04\x00\x05\x00\x00\x00\x00;");
            assert_eq!(
                parse_image_header(&wrapped_gif),
                Some((PICTYPE_BITMAP, pixels_to_himetric(4), pixels_to_himetric(5)))
            );
        }
    }
}
