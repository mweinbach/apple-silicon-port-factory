// Ported from Wine 11.23 dlls/inetcomm/ (LGPL-2.1-or-later)
//! `inetcomm.dll`: Internet Messaging / MIME OLE COM layer.
//!
//! Implements `IMimeMessage`, `IMimePropertySet` / `IMimeBody`,
//! `IMimeInternational` (charset lookup, `INETCSETINFO`, `CODEPAGEINFO`,
//! default charset, code-page conversion), `IMimeSecurity`, `IMimeAllocator`,
//! `IMimePropertySchema`, `IVirtualStream` (`CreateStreamOnHGlobal`),
//! RFC-2822 date / Message-ID helpers, and `DllGetClassObject`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IMalloc, IID_IPersist, IID_IStream, IID_IUnknown,
};
use crate::misc::ole32::{
    CoTaskMemAlloc, CoTaskMemFree, CoTaskMemRealloc, CreateStreamOnHGlobal, PropVariantClear,
};
use crate::strings;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, FILETIME,
    HANDLE, HRESULT, INT, LPCSTR, LPSTR, LPVOID, LPWSTR, SIZE_T, S_FALSE, S_OK, TRUE, ULONG,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & MIME error codes (include/mimeole.idl, dlls/inetcomm/inetcomm.idl)
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub const MIME_E_NOT_FOUND: HRESULT = 0x800C_CE05u32 as i32;
pub const MIME_E_BUFFER_TOO_SMALL: HRESULT = 0x800C_CE06u32 as i32;
pub const MIME_E_INVALID_HANDLE: HRESULT = 0x800C_CE09u32 as i32;
pub const MIME_E_NOT_INITIALIZED: HRESULT = 0x800C_CE0Bu32 as i32;
pub const MIME_E_INVALID_OPTION_ID: HRESULT = 0x800C_CE20u32 as i32;
pub const MIME_E_INVALID_HEADER_NAME: HRESULT = 0x800C_CE21u32 as i32;
pub const MIME_E_INVALID_CHARSET_TYPE: HRESULT = 0x800C_CE31u32 as i32;

pub const CLSID_IMimeBody: Guid = guid("fd853cdb-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IMimeAllocator: Guid = guid("fd853cdd-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IMimeSecurity: Guid = guid("fd853cde-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IVirtualStream: Guid = guid("fd853cdf-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IMimeMessage: Guid = guid("fd853ce3-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_ISMTPTransport: Guid = guid("fd853ce6-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IPOP3Transport: Guid = guid("fd853ce7-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_IIMAPTransport: Guid = guid("fd853ceb-7f86-11d0-8252-00c04fd85ab4");
pub const CLSID_ISMTPTransport2: Guid = guid("0df2c7ec-3435-11d0-81d0-00c04fd85ab4");

pub const IID_IPersistStreamInit: Guid = guid("7fd52380-4e07-101b-ae2d-08002b2ec713");
pub const IID_IMimeInternational: Guid = guid("c5588349-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimeSecurity: Guid = guid("c5588353-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimePropertySchema: Guid = guid("fd853cec-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimePropertySet: Guid = guid("fd853cd3-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimeBody: Guid = guid("c558834c-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimeMessageTree: Guid = guid("fd853cd4-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimeMessage: Guid = guid("fd853cd5-7f86-11d0-8252-00c04fd85ab4");
pub const IID_IMimeAllocator: Guid = guid("c5588351-7f86-11d0-8252-00c04fd85ab4");

pub type HCHARSET = HANDLE;
pub type CODEPAGEID = DWORD;
pub type HBODY = HANDLE;

const CCHMAX_CSET_NAME: usize = 128;
const CCHMAX_LANG_NAME: usize = 128;
const CCHMAX_FACE_NAME: usize = 128;

const CHARSET_BODY: DWORD = 0;
const CHARSET_HEADER: DWORD = 1;
const CHARSET_WEB: DWORD = 2;

const IET_BINARY: DWORD = 0;
const IET_7BIT: DWORD = 2;
const IET_8BIT: DWORD = 3;

const VT_EMPTY: u16 = 0;
const VT_UI4: u16 = 19;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INETCSETINFO {
    pub szName: [u8; CCHMAX_CSET_NAME],
    pub hCharset: HCHARSET,
    pub cpiWindows: CODEPAGEID,
    pub cpiInternet: CODEPAGEID,
    pub dwReserved1: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CODEPAGEINFO {
    pub dwMask: DWORD,
    pub cpiCodePage: CODEPAGEID,
    pub fIsValidCodePage: BOOL,
    pub ulMaxCharSize: ULONG,
    pub fInternetCP: BOOL,
    pub cpiFamily: CODEPAGEID,
    pub szName: [u8; CCHMAX_LANG_NAME],
    pub szBodyCset: [u8; CCHMAX_CSET_NAME],
    pub szHeaderCset: [u8; CCHMAX_CSET_NAME],
    pub szWebCset: [u8; CCHMAX_CSET_NAME],
    pub szFixedFont: [u8; CCHMAX_FACE_NAME],
    pub szVariableFont: [u8; CCHMAX_FACE_NAME],
    pub ietNewsDefault: DWORD,
    pub ietMailDefault: DWORD,
    pub dwReserved1: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BODYOFFSETS {
    pub cbBoundaryStart: DWORD,
    pub cbHeaderStart: DWORD,
    pub cbBodyStart: DWORD,
    pub cbBodyEnd: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROPVARIANT_MINI {
    pub vt: u16,
    pub r1: u16,
    pub r2: u16,
    pub r3: u16,
    pub val_lo: u64,
    pub val_hi: u64,
}
const _: () = assert!(std::mem::size_of::<PROPVARIANT_MINI>() == 24);

static COMPAT_MODE: AtomicU32 = AtomicU32::new(0);
static NEXT_MID_SEQ: AtomicUsize = AtomicUsize::new(1);

// ---------------------------------------------------------------------------
// Helpers for fixed-width ASCII buffers & PROPVARIANT strings
// ---------------------------------------------------------------------------

fn copy_ascii_fixed<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0u8; N];
    let bytes = s.as_bytes();
    let n = bytes.len().min(N - 1);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

unsafe fn alloc_cotask_ansi(s: &str) -> LPSTR {
    let bytes = s.as_bytes();
    let p = CoTaskMemAlloc(bytes.len() + 1) as *mut u8;
    if !p.is_null() {
        if !bytes.is_empty() {
            ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        }
        ptr::write_unaligned(p.add(bytes.len()), 0);
    }
    p
}

unsafe fn alloc_cotask_wide(s: &str) -> LPWSTR {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = w.len() * 2;
    let p = CoTaskMemAlloc(byte_len) as *mut u8;
    if !p.is_null() {
        ptr::copy_nonoverlapping(w.as_ptr() as *const u8, p, byte_len);
    }
    p as LPWSTR
}

unsafe fn prop_name_from_arg(psz_name: LPCSTR) -> Option<String> {
    if psz_name.is_null() {
        return None;
    }
    let raw = psz_name as usize;
    // PID_IS_ID: values < 0x10000 are numeric property IDs (MAKEINTRESOURCE-style).
    if raw < 0x10000 {
        return Some(format!("#pid:{raw}"));
    }
    Some(strings::from_ansi(psz_name).to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// 1. Built-in Charset Registry & IMimeInternational
// ---------------------------------------------------------------------------

struct BuiltinCharset {
    name: &'static str,
    aliases: &'static [&'static str],
    cpi_windows: u32,
    cpi_internet: u32,
    max_char_size: u32,
}

const BUILTIN_CHARSETS: &[BuiltinCharset] = &[
    BuiltinCharset {
        name: "utf-8",
        aliases: &["utf8", "unicode-1-1-utf-8", "cp65001"],
        cpi_windows: 1200,
        cpi_internet: 65001,
        max_char_size: 4,
    },
    BuiltinCharset {
        name: "iso-8859-1",
        aliases: &["latin1", "l1", "iso_8859-1", "iso8859-1", "windows-1252", "cp1252"],
        cpi_windows: 1252,
        cpi_internet: 28591,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "us-ascii",
        aliases: &["ascii", "ansi_x3.4-1968", "us", "iso646-us"],
        cpi_windows: 1252,
        cpi_internet: 20127,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "windows-1252",
        aliases: &["x-ansi", "ansi"],
        cpi_windows: 1252,
        cpi_internet: 1252,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "windows-1250",
        aliases: &["x-cp1250", "cp1250"],
        cpi_windows: 1250,
        cpi_internet: 1250,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "windows-1251",
        aliases: &["x-cp1251", "cp1251"],
        cpi_windows: 1251,
        cpi_internet: 1251,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "iso-8859-2",
        aliases: &["latin2", "iso_8859-2"],
        cpi_windows: 1250,
        cpi_internet: 28592,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "iso-8859-15",
        aliases: &["latin9", "iso_8859-15"],
        cpi_windows: 1252,
        cpi_internet: 28605,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "koi8-r",
        aliases: &["cskoi8r"],
        cpi_windows: 1251,
        cpi_internet: 20866,
        max_char_size: 1,
    },
    BuiltinCharset {
        name: "shift_jis",
        aliases: &["sjis", "shift-jis", "x-sjis", "ms_kanji"],
        cpi_windows: 932,
        cpi_internet: 932,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "iso-2022-jp",
        aliases: &["csiso2022jp"],
        cpi_windows: 932,
        cpi_internet: 50220,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "euc-jp",
        aliases: &["x-euc-jp"],
        cpi_windows: 932,
        cpi_internet: 51932,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "gb2312",
        aliases: &["gbk", "gb_2312-80", "csgb2312"],
        cpi_windows: 936,
        cpi_internet: 936,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "big5",
        aliases: &["cn-big5", "csbig5"],
        cpi_windows: 950,
        cpi_internet: 950,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "euc-kr",
        aliases: &["ks_c_5601-1987", "korean"],
        cpi_windows: 949,
        cpi_internet: 51949,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "utf-16",
        aliases: &["utf-16le", "unicode", "ucs-2"],
        cpi_windows: 1200,
        cpi_internet: 1200,
        max_char_size: 2,
    },
    BuiltinCharset {
        name: "utf-16be",
        aliases: &["unicodefffe"],
        cpi_windows: 1200,
        cpi_internet: 1201,
        max_char_size: 2,
    },
];

struct CharsetState {
    entries: Vec<INETCSETINFO>,
    next_handle: usize,
    default_handle: usize,
}
unsafe impl Send for CharsetState {}

impl CharsetState {
    fn new() -> Self {
        let mut st = Self {
            entries: Vec::new(),
            next_handle: 1,
            default_handle: 0,
        };
        for bc in BUILTIN_CHARSETS {
            let h = st.next_handle;
            st.next_handle += 1;
            st.entries.push(INETCSETINFO {
                szName: copy_ascii_fixed(bc.name),
                hCharset: h as HCHARSET,
                cpiWindows: bc.cpi_windows,
                cpiInternet: bc.cpi_internet,
                dwReserved1: 0,
            });
            if bc.name == "utf-8" {
                st.default_handle = h;
            }
        }
        st
    }

    fn find_by_name(&self, name: &str) -> Option<HCHARSET> {
        let lower = name.trim().to_ascii_lowercase();
        for (idx, bc) in BUILTIN_CHARSETS.iter().enumerate() {
            if bc.name == lower || bc.aliases.iter().any(|a| *a == lower) {
                return Some(self.entries[idx].hCharset);
            }
        }
        for e in &self.entries {
            let n = unsafe { strings::from_ansi(e.szName.as_ptr()) }.to_ascii_lowercase();
            if n == lower {
                return Some(e.hCharset);
            }
        }
        None
    }

    fn find_by_codepage(&self, cp: CODEPAGEID) -> Option<HCHARSET> {
        for e in &self.entries {
            if e.cpiInternet == cp {
                return Some(e.hCharset);
            }
        }
        for e in &self.entries {
            if e.cpiWindows == cp {
                return Some(e.hCharset);
            }
        }
        None
    }

    fn get_info(&self, h: HCHARSET) -> Option<INETCSETINFO> {
        self.entries.iter().find(|e| e.hCharset == h).copied()
    }
}

fn charset_state() -> &'static Mutex<CharsetState> {
    static STATE: OnceLock<Mutex<CharsetState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CharsetState::new()))
}

#[repr(C)]
struct MimeInternationalSingleton {
    vtbl: *const usize,
}
unsafe impl Send for MimeInternationalSingleton {}
unsafe impl Sync for MimeInternationalSingleton {}

unsafe extern "win64" fn internat_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMimeInternational {
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn internat_add_ref(_this: LPVOID) -> ULONG {
    2
}

unsafe extern "win64" fn internat_release(_this: LPVOID) -> ULONG {
    1
}

unsafe extern "win64" fn internat_set_default_charset(
    _this: LPVOID,
    h_charset: HCHARSET,
) -> HRESULT {
    if h_charset.is_null() {
        return E_INVALIDARG;
    }
    let mut st = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.get_info(h_charset).is_none() {
        return MIME_E_INVALID_HANDLE;
    }
    st.default_handle = h_charset as usize;
    S_OK
}

unsafe extern "win64" fn internat_get_default_charset(
    _this: LPVOID,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    if ph_charset.is_null() {
        return E_INVALIDARG;
    }
    let st = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(ph_charset, st.default_handle as HCHARSET);
    S_OK
}

unsafe extern "win64" fn internat_get_codepage_charset(
    _this: LPVOID,
    cpi_codepage: CODEPAGEID,
    ct_cset_type: DWORD,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    if ph_charset.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ph_charset);
    if ct_cset_type != CHARSET_BODY && ct_cset_type != CHARSET_HEADER && ct_cset_type != CHARSET_WEB
    {
        return MIME_E_INVALID_CHARSET_TYPE;
    }
    let st = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.find_by_codepage(cpi_codepage) {
        Some(h) => {
            ptr::write_unaligned(ph_charset, h);
            S_OK
        }
        None => MIME_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn internat_find_charset(
    _this: LPVOID,
    psz_charset: LPCSTR,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    if ph_charset.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ph_charset);
    if psz_charset.is_null() {
        return E_INVALIDARG;
    }
    let name = strings::from_ansi(psz_charset);
    let st = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.find_by_name(&name) {
        Some(h) => {
            ptr::write_unaligned(ph_charset, h);
            S_OK
        }
        None => MIME_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn internat_get_charset_info(
    _this: LPVOID,
    h_charset: HCHARSET,
    p_info: *mut INETCSETINFO,
) -> HRESULT {
    if p_info.is_null() {
        return E_INVALIDARG;
    }
    let st = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.get_info(h_charset) {
        Some(info) => {
            ptr::write_unaligned(p_info, info);
            S_OK
        }
        None => MIME_E_INVALID_HANDLE,
    }
}

unsafe extern "win64" fn internat_get_codepage_info(
    _this: LPVOID,
    cpi_codepage: CODEPAGEID,
    p_info: *mut CODEPAGEINFO,
) -> HRESULT {
    if p_info.is_null() {
        return E_INVALIDARG;
    }
    let found = BUILTIN_CHARSETS
        .iter()
        .find(|b| b.cpi_internet == cpi_codepage || b.cpi_windows == cpi_codepage);
    let Some(bc) = found else {
        return MIME_E_NOT_FOUND;
    };
    let info = CODEPAGEINFO {
        dwMask: 0x7F,
        cpiCodePage: cpi_codepage,
        fIsValidCodePage: TRUE,
        ulMaxCharSize: bc.max_char_size,
        fInternetCP: if bc.cpi_internet == cpi_codepage { TRUE } else { FALSE },
        cpiFamily: bc.cpi_windows,
        szName: copy_ascii_fixed(bc.name),
        szBodyCset: copy_ascii_fixed(bc.name),
        szHeaderCset: copy_ascii_fixed(bc.name),
        szWebCset: copy_ascii_fixed(bc.name),
        szFixedFont: copy_ascii_fixed("Courier New"),
        szVariableFont: copy_ascii_fixed("Arial"),
        ietNewsDefault: IET_8BIT,
        ietMailDefault: IET_8BIT,
        dwReserved1: 0,
    };
    ptr::write_unaligned(p_info, info);
    S_OK
}

unsafe extern "win64" fn internat_can_convert_codepages(
    _this: LPVOID,
    cpi_src: CODEPAGEID,
    cpi_dst: CODEPAGEID,
) -> HRESULT {
    crate::misc::mlang::IsConvertINetStringAvailable(cpi_src, cpi_dst)
}

unsafe extern "win64" fn internat_decode_header(
    _this: LPVOID,
    _h_charset: HCHARSET,
    _psz_data: LPCSTR,
    _p_decoded: LPVOID,
    _p_rfc1522: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn internat_encode_header(
    _this: LPVOID,
    _h_charset: HCHARSET,
    _p_data: LPVOID,
    ppsz_encoded: *mut LPSTR,
    _p_rfc1522: LPVOID,
) -> HRESULT {
    write_null_out(ppsz_encoded);
    E_NOTIMPL
}

unsafe extern "win64" fn internat_convert_buffer(
    _this: LPVOID,
    cpi_src: CODEPAGEID,
    cpi_dst: CODEPAGEID,
    p_in: LPVOID,
    p_out: LPVOID,
    pcb_read: *mut ULONG,
) -> HRESULT {
    if p_in.is_null() || p_out.is_null() || pcb_read.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb_read, 0);
    // BLOB { cbSize: ULONG, pad: ULONG, pBlobData: *mut u8 }
    let in_cb = ptr::read_unaligned(p_in as *const ULONG);
    let in_ptr = ptr::read_unaligned((p_in as *const u8).add(8) as *const *const u8);
    let mut mode: DWORD = 0;
    let mut src_len = in_cb as INT;
    let mut dst_len: INT = 0;
    let hr = crate::misc::mlang::ConvertINetString(
        &mut mode,
        cpi_src,
        cpi_dst,
        in_ptr,
        &mut src_len,
        ptr::null_mut(),
        &mut dst_len,
    );
    if hr != S_OK {
        return hr;
    }
    let out_buf = CoTaskMemAlloc((dst_len.max(0) as usize).max(1)) as *mut u8;
    if out_buf.is_null() {
        return E_OUTOFMEMORY;
    }
    mode = 0;
    src_len = in_cb as INT;
    let hr = crate::misc::mlang::ConvertINetString(
        &mut mode,
        cpi_src,
        cpi_dst,
        in_ptr,
        &mut src_len,
        out_buf,
        &mut dst_len,
    );
    if hr != S_OK {
        CoTaskMemFree(out_buf as LPVOID);
        return hr;
    }
    ptr::write_unaligned(pcb_read, src_len.max(0) as ULONG);
    ptr::write_unaligned(p_out as *mut ULONG, dst_len.max(0) as ULONG);
    ptr::write_unaligned((p_out as *mut u8).add(8) as *mut *mut u8, out_buf);
    S_OK
}

unsafe extern "win64" fn internat_convert_string(
    _this: LPVOID,
    _cpi_src: CODEPAGEID,
    _cpi_dst: CODEPAGEID,
    _p_in: LPVOID,
    _p_out: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn internat_mlang_reset(_this: LPVOID) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn internat_mlang_convert(
    _this: LPVOID,
    cpi_src: CODEPAGEID,
    cpi_dst: CODEPAGEID,
    p_src: LPCSTR,
    pn_src: *mut INT,
    p_dst: LPSTR,
    pn_dst: *mut INT,
) -> HRESULT {
    let mut mode: DWORD = 0;
    crate::misc::mlang::ConvertINetString(&mut mode, cpi_src, cpi_dst, p_src, pn_src, p_dst, pn_dst)
}

unsafe extern "win64" fn internat_rfc1522_decode(
    _this: LPVOID,
    _val: LPCSTR,
    _cs: LPSTR,
    _cch: ULONG,
    ppsz_decoded: *mut LPSTR,
) -> HRESULT {
    write_null_out(ppsz_decoded);
    E_NOTIMPL
}

unsafe extern "win64" fn internat_rfc1522_encode(
    _this: LPVOID,
    _val: LPCSTR,
    _h_cs: HCHARSET,
    ppsz_encoded: *mut LPSTR,
) -> HRESULT {
    write_null_out(ppsz_encoded);
    E_NOTIMPL
}

fn internat_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            internat_qi as *const () as usize,
            internat_add_ref as *const () as usize,
            internat_release as *const () as usize,
            internat_set_default_charset as *const () as usize,
            internat_get_default_charset as *const () as usize,
            internat_get_codepage_charset as *const () as usize,
            internat_find_charset as *const () as usize,
            internat_get_charset_info as *const () as usize,
            internat_get_codepage_info as *const () as usize,
            internat_can_convert_codepages as *const () as usize,
            internat_decode_header as *const () as usize,
            internat_encode_header as *const () as usize,
            internat_convert_buffer as *const () as usize,
            internat_convert_string as *const () as usize,
            internat_mlang_reset as *const () as usize,
            internat_mlang_convert as *const () as usize,
            internat_rfc1522_decode as *const () as usize,
            internat_rfc1522_encode as *const () as usize,
        ]
    })
}

fn internat_singleton() -> LPVOID {
    static OBJ: OnceLock<MimeInternationalSingleton> = OnceLock::new();
    let r = OBJ.get_or_init(|| MimeInternationalSingleton { vtbl: internat_vtbl() });
    (r as *const MimeInternationalSingleton) as LPVOID
}

// ---------------------------------------------------------------------------
// 2. IMimeSecurity (13 vtable slots)
// ---------------------------------------------------------------------------

struct MimeSecurityInner {
    initialized: Mutex<bool>,
}

unsafe extern "win64" fn sec_qi(
    this: *mut ComObj<MimeSecurityInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMimeSecurity])
}

unsafe extern "win64" fn sec_init_new(this: *mut ComObj<MimeSecurityInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.initialized.lock().unwrap_or_else(|e| e.into_inner()) = true;
    S_OK
}

unsafe extern "win64" fn sec_check_init(this: *mut ComObj<MimeSecurityInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if *(*this).inner.initialized.lock().unwrap_or_else(|e| e.into_inner()) {
        S_OK
    } else {
        MIME_E_NOT_INITIALIZED
    }
}

unsafe extern "win64" fn sec_notimpl_2(_this: LPVOID, _a: LPVOID, _b: DWORD) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sec_notimpl_3(_this: LPVOID, _a: LPVOID, _b: LPVOID, _c: DWORD) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sec_notimpl_4(
    _this: LPVOID,
    _a: LPVOID,
    _b: DWORD,
    _c: LPVOID,
    _d: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sec_notimpl_5(
    _this: LPVOID,
    _a: LPVOID,
    _b: DWORD,
    _c: LPVOID,
    _d: LPVOID,
    _e: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

fn sec_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sec_qi as *const () as usize,
            com_add_ref::<MimeSecurityInner> as *const () as usize,
            com_release::<MimeSecurityInner> as *const () as usize,
            sec_init_new as *const () as usize,
            sec_check_init as *const () as usize,
            sec_notimpl_2 as *const () as usize, // EncodeMessage
            sec_notimpl_3 as *const () as usize, // EncodeBody
            sec_notimpl_2 as *const () as usize, // DecodeMessage
            sec_notimpl_3 as *const () as usize, // DecodeBody
            sec_notimpl_5 as *const () as usize, // EnumCertificates
            sec_notimpl_3 as *const () as usize, // GetCertificateName
            sec_notimpl_3 as *const () as usize, // GetMessageType
            sec_notimpl_4 as *const () as usize, // GetCertData
        ]
    })
}

// ---------------------------------------------------------------------------
// 3. IMimeAllocator (17 vtable slots, inherits IMalloc)
// ---------------------------------------------------------------------------

#[repr(C)]
struct MimeAllocatorSingleton {
    vtbl: *const usize,
}
unsafe impl Send for MimeAllocatorSingleton {}
unsafe impl Sync for MimeAllocatorSingleton {}

unsafe extern "win64" fn alloc_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMalloc || iid == IID_IMimeAllocator {
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn alloc_add_ref(_this: LPVOID) -> ULONG {
    2
}

unsafe extern "win64" fn alloc_release(_this: LPVOID) -> ULONG {
    1
}

unsafe extern "win64" fn alloc_alloc(_this: LPVOID, cb: SIZE_T) -> LPVOID {
    CoTaskMemAlloc(cb)
}

unsafe extern "win64" fn alloc_realloc(_this: LPVOID, pv: LPVOID, cb: SIZE_T) -> LPVOID {
    CoTaskMemRealloc(pv, cb)
}

unsafe extern "win64" fn alloc_free(_this: LPVOID, pv: LPVOID) {
    CoTaskMemFree(pv);
}

unsafe extern "win64" fn alloc_get_size(_this: LPVOID, _pv: LPVOID) -> SIZE_T {
    usize::MAX
}

unsafe extern "win64" fn alloc_did_alloc(_this: LPVOID, _pv: LPVOID) -> INT {
    -1
}

unsafe extern "win64" fn alloc_heap_minimize(_this: LPVOID) {}

unsafe extern "win64" fn alloc_free_stub1(_this: LPVOID, _p: LPVOID) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn alloc_free_stub2(_this: LPVOID, _n: ULONG, _p: LPVOID) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn alloc_release_objects(
    _this: LPVOID,
    c_objects: ULONG,
    prgp_unk: *mut LPVOID,
    f_free_array: BOOL,
) -> HRESULT {
    if !prgp_unk.is_null() {
        for i in 0..(c_objects as usize) {
            let p = ptr::read_unaligned(prgp_unk.add(i));
            if !p.is_null() {
                com_call_release(p);
                ptr::write_unaligned(prgp_unk.add(i), ptr::null_mut());
            }
        }
        if f_free_array != 0 {
            CoTaskMemFree(prgp_unk as LPVOID);
        }
    }
    S_OK
}

unsafe extern "win64" fn alloc_prop_variant_clear(_this: LPVOID, pv: LPVOID) -> HRESULT {
    PropVariantClear(pv as *mut u8)
}

fn alloc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            alloc_qi as *const () as usize,
            alloc_add_ref as *const () as usize,
            alloc_release as *const () as usize,
            alloc_alloc as *const () as usize,
            alloc_realloc as *const () as usize,
            alloc_free as *const () as usize,
            alloc_get_size as *const () as usize,
            alloc_did_alloc as *const () as usize,
            alloc_heap_minimize as *const () as usize,
            alloc_free_stub2 as *const () as usize, // FreeParamInfoArray
            alloc_free_stub1 as *const () as usize, // FreeAddressList
            alloc_free_stub1 as *const () as usize, // FreeAddressProps
            alloc_release_objects as *const () as usize,
            alloc_free_stub2 as *const () as usize, // FreeEnumHeaderRowArray
            alloc_free_stub2 as *const () as usize, // FreeEnumPropertyArray
            alloc_free_stub1 as *const () as usize, // FreeThumbprint
            alloc_prop_variant_clear as *const () as usize,
        ]
    })
}

fn alloc_singleton() -> LPVOID {
    static OBJ: OnceLock<MimeAllocatorSingleton> = OnceLock::new();
    let r = OBJ.get_or_init(|| MimeAllocatorSingleton { vtbl: alloc_vtbl() });
    (r as *const MimeAllocatorSingleton) as LPVOID
}

// ---------------------------------------------------------------------------
// 4. IMimePropertySchema (8 vtable slots)
// ---------------------------------------------------------------------------

struct PropSchemaState {
    by_name: HashMap<String, DWORD>,
    by_id: HashMap<DWORD, String>,
    next_id: DWORD,
}

impl PropSchemaState {
    fn new() -> Self {
        let mut st = Self {
            by_name: HashMap::new(),
            by_id: HashMap::new(),
            next_id: 0x100,
        };
        for &(id, name) in &[
            (1, "Received"),
            (2, "Date"),
            (3, "From"),
            (4, "Subject"),
            (5, "Sender"),
            (6, "To"),
            (7, "Cc"),
            (8, "Bcc"),
            (9, "Reply-To"),
            (10, "Message-ID"),
            (11, "In-Reply-To"),
            (12, "References"),
            (13, "Content-Type"),
            (14, "Content-Transfer-Encoding"),
            (15, "Content-ID"),
            (16, "Content-Description"),
            (17, "Content-Disposition"),
            (18, "Content-Location"),
            (19, "MIME-Version"),
        ] {
            st.by_name.insert(name.to_ascii_lowercase(), id);
            st.by_id.insert(id, name.to_string());
        }
        st
    }
}

struct PropSchemaInner {
    state: Mutex<PropSchemaState>,
}

unsafe extern "win64" fn schema_qi(
    this: *mut ComObj<PropSchemaInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMimePropertySchema])
}

unsafe extern "win64" fn schema_register_property(
    this: *mut ComObj<PropSchemaInner>,
    psz_name: LPCSTR,
    _dw_flags: DWORD,
    _dw_default_idx: DWORD,
    _vt_default: u16,
    pdw_prop_id: *mut DWORD,
) -> HRESULT {
    if this.is_null() || psz_name.is_null() {
        return E_INVALIDARG;
    }
    let name = strings::from_ansi(psz_name);
    if name.is_empty() {
        return MIME_E_INVALID_HEADER_NAME;
    }
    let lower = name.to_ascii_lowercase();
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let id = if let Some(&existing) = st.by_name.get(&lower) {
        existing
    } else {
        let id = st.next_id;
        st.next_id += 1;
        st.by_name.insert(lower, id);
        st.by_id.insert(id, name);
        id
    };
    if !pdw_prop_id.is_null() {
        ptr::write_unaligned(pdw_prop_id, id);
    }
    S_OK
}

unsafe extern "win64" fn schema_modify_property(
    _this: *mut ComObj<PropSchemaInner>,
    _psz_name: LPCSTR,
    _dw_flags: DWORD,
    _dw_default_idx: DWORD,
    _vt_default: u16,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn schema_get_property_id(
    this: *mut ComObj<PropSchemaInner>,
    psz_name: LPCSTR,
    pdw_prop_id: *mut DWORD,
) -> HRESULT {
    if this.is_null() || psz_name.is_null() || pdw_prop_id.is_null() {
        return E_INVALIDARG;
    }
    let lower = strings::from_ansi(psz_name).to_ascii_lowercase();
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&id) = st.by_name.get(&lower) {
        ptr::write_unaligned(pdw_prop_id, id);
        S_OK
    } else {
        MIME_E_NOT_FOUND
    }
}

unsafe extern "win64" fn schema_get_property_name(
    this: *mut ComObj<PropSchemaInner>,
    dw_prop_id: DWORD,
    ppsz_name: *mut LPSTR,
) -> HRESULT {
    if this.is_null() || ppsz_name.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_name);
    let name = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.by_id.get(&dw_prop_id).cloned()
    };
    match name {
        Some(n) => {
            let p = alloc_cotask_ansi(&n);
            if p.is_null() {
                return E_OUTOFMEMORY;
            }
            ptr::write_unaligned(ppsz_name, p);
            S_OK
        }
        None => MIME_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn schema_register_address_type(
    _this: *mut ComObj<PropSchemaInner>,
    _psz_name: LPCSTR,
    _pdw_adr_type: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

fn schema_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            schema_qi as *const () as usize,
            com_add_ref::<PropSchemaInner> as *const () as usize,
            com_release::<PropSchemaInner> as *const () as usize,
            schema_register_property as *const () as usize,
            schema_modify_property as *const () as usize,
            schema_get_property_id as *const () as usize,
            schema_get_property_name as *const () as usize,
            schema_register_address_type as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 5. IMimePropertySet / IMimeBody (43 vtable slots)
// ---------------------------------------------------------------------------

struct MimeBodyState {
    dirty: bool,
    props: HashMap<String, String>,
    charset: usize,
    encoding: DWORD,
    display_name: String,
    offsets: BODYOFFSETS,
    handle: usize,
    data_stream: LPVOID,
    options: HashMap<DWORD, u64>,
}

struct MimeBodyInner {
    state: Mutex<MimeBodyState>,
}

unsafe impl Send for MimeBodyInner {}
unsafe impl Sync for MimeBodyInner {}

impl Drop for MimeBodyInner {
    fn drop(&mut self) {
        let stream = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let s = st.data_stream;
            st.data_stream = ptr::null_mut();
            s
        };
        if !stream.is_null() {
            unsafe {
                com_call_release(stream);
            }
        }
    }
}

fn new_mime_body_obj(handle: usize) -> *mut ComObj<MimeBodyInner> {
    let default_cs = charset_state().lock().unwrap_or_else(|e| e.into_inner()).default_handle;
    ComObj::new(
        body_vtbl(),
        MimeBodyInner {
            state: Mutex::new(MimeBodyState {
                dirty: false,
                props: HashMap::new(),
                charset: default_cs,
                encoding: IET_7BIT,
                display_name: String::new(),
                offsets: BODYOFFSETS {
                    cbBoundaryStart: 0,
                    cbHeaderStart: 0,
                    cbBodyStart: 0,
                    cbBodyEnd: 0,
                },
                handle,
                data_stream: ptr::null_mut(),
                options: HashMap::new(),
            }),
        },
    )
}

unsafe extern "win64" fn body_qi(
    this: *mut ComObj<MimeBodyInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IPersist, IID_IPersistStreamInit, IID_IMimePropertySet, IID_IMimeBody],
    )
}

unsafe extern "win64" fn body_get_class_id(
    _this: *mut ComObj<MimeBodyInner>,
    pclsid: *mut Guid,
) -> HRESULT {
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_IMimeBody);
    S_OK
}

unsafe extern "win64" fn body_is_dirty(this: *mut ComObj<MimeBodyInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dirty = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).dirty;
    if dirty { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn body_load(this: *mut ComObj<MimeBodyInner>, p_stm: LPVOID) -> HRESULT {
    if this.is_null() || p_stm.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(p_stm);
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.data_stream;
        st.data_stream = p_stm;
        st.dirty = false;
        prev
    };
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

unsafe extern "win64" fn body_save(
    this: *mut ComObj<MimeBodyInner>,
    p_stm: LPVOID,
    f_clear_dirty: BOOL,
) -> HRESULT {
    if this.is_null() || p_stm.is_null() {
        return E_INVALIDARG;
    }
    if f_clear_dirty != 0 {
        (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).dirty = false;
    }
    S_OK
}

unsafe extern "win64" fn body_get_size_max(
    _this: *mut ComObj<MimeBodyInner>,
    pcb_size: *mut u64,
) -> HRESULT {
    if !pcb_size.is_null() {
        ptr::write_unaligned(pcb_size, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn body_init_new(this: *mut ComObj<MimeBodyInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props.clear();
        st.dirty = false;
        let prev = st.data_stream;
        st.data_stream = ptr::null_mut();
        prev
    };
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

unsafe extern "win64" fn body_get_prop_info(
    _this: *mut ComObj<MimeBodyInner>,
    _psz_name: LPCSTR,
    _p_info: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_set_prop_info(
    _this: *mut ComObj<MimeBodyInner>,
    _psz_name: LPCSTR,
    _p_info: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_get_prop(
    this: *mut ComObj<MimeBodyInner>,
    psz_name: LPCSTR,
    _dw_flags: DWORD,
    p_value: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = prop_name_from_arg(psz_name) else {
        return E_INVALIDARG;
    };
    let val = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props.get(&key).cloned()
    };
    let Some(s) = val else {
        return MIME_E_NOT_FOUND;
    };
    let mut pv = ptr::read_unaligned(p_value);
    if pv.vt == VT_LPWSTR {
        let wp = alloc_cotask_wide(&s);
        if wp.is_null() {
            return E_OUTOFMEMORY;
        }
        pv.val_lo = wp as usize as u64;
    } else {
        let ap = alloc_cotask_ansi(&s);
        if ap.is_null() {
            return E_OUTOFMEMORY;
        }
        pv.vt = VT_LPSTR;
        pv.val_lo = ap as usize as u64;
    }
    ptr::write_unaligned(p_value, pv);
    S_OK
}

unsafe extern "win64" fn body_set_prop(
    this: *mut ComObj<MimeBodyInner>,
    psz_name: LPCSTR,
    _dw_flags: DWORD,
    p_value: *const PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = prop_name_from_arg(psz_name) else {
        return E_INVALIDARG;
    };
    let pv = ptr::read_unaligned(p_value);
    let val_str = match pv.vt {
        VT_LPSTR => {
            let p = pv.val_lo as usize as *const u8;
            if p.is_null() { String::new() } else { strings::from_ansi(p) }
        }
        VT_LPWSTR => {
            let p = pv.val_lo as usize as *const u16;
            if p.is_null() { String::new() } else { strings::from_wide(p) }
        }
        VT_UI4 => format!("{}", pv.val_lo as u32),
        VT_EMPTY => String::new(),
        _ => return E_INVALIDARG,
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.props.insert(key, val_str);
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn body_append_prop(
    this: *mut ComObj<MimeBodyInner>,
    psz_name: LPCSTR,
    dw_flags: DWORD,
    p_value: *const PROPVARIANT_MINI,
) -> HRESULT {
    body_set_prop(this, psz_name, dw_flags, p_value)
}

unsafe extern "win64" fn body_delete_prop(
    this: *mut ComObj<MimeBodyInner>,
    psz_name: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = prop_name_from_arg(psz_name) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.props.remove(&key).is_some() {
        st.dirty = true;
        S_OK
    } else {
        MIME_E_NOT_FOUND
    }
}

unsafe extern "win64" fn body_copy_props(
    _this: *mut ComObj<MimeBodyInner>,
    _c_names: ULONG,
    _prgsz_name: *const LPCSTR,
    _p_dest: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_move_props(
    _this: *mut ComObj<MimeBodyInner>,
    _c_names: ULONG,
    _prgsz_name: *const LPCSTR,
    _p_dest: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_delete_except(
    this: *mut ComObj<MimeBodyInner>,
    c_names: ULONG,
    prgsz_name: *const LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut keep = Vec::new();
    if !prgsz_name.is_null() {
        for i in 0..(c_names as usize) {
            let p = ptr::read_unaligned(prgsz_name.add(i));
            if let Some(k) = prop_name_from_arg(p) {
                keep.push(k);
            }
        }
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.props.retain(|k, _| keep.iter().any(|x| x == k));
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn body_query_prop(
    this: *mut ComObj<MimeBodyInner>,
    psz_name: LPCSTR,
    psz_criteria: LPCSTR,
    f_sub_string: BOOL,
    f_case_sensitive: BOOL,
) -> HRESULT {
    if this.is_null() || psz_criteria.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = prop_name_from_arg(psz_name) else {
        return E_INVALIDARG;
    };
    let criteria = strings::from_ansi(psz_criteria);
    let val = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props.get(&key).cloned()
    };
    let Some(v) = val else {
        return S_FALSE;
    };
    let matched = if f_case_sensitive != 0 {
        if f_sub_string != 0 { v.contains(&criteria) } else { v == criteria }
    } else {
        let vl = v.to_ascii_lowercase();
        let cl = criteria.to_ascii_lowercase();
        if f_sub_string != 0 { vl.contains(&cl) } else { vl == cl }
    };
    if matched { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn body_get_charset(
    this: *mut ComObj<MimeBodyInner>,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    if this.is_null() || ph_charset.is_null() {
        return E_INVALIDARG;
    }
    let cs = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).charset;
    ptr::write_unaligned(ph_charset, cs as HCHARSET);
    S_OK
}

unsafe extern "win64" fn body_set_charset(
    this: *mut ComObj<MimeBodyInner>,
    h_charset: HCHARSET,
    _apply_type: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).charset = h_charset as usize;
    S_OK
}

unsafe extern "win64" fn body_get_parameters(
    _this: *mut ComObj<MimeBodyInner>,
    _psz_name: LPCSTR,
    pc_params: *mut ULONG,
    pprg_param: *mut LPVOID,
) -> HRESULT {
    if !pc_params.is_null() {
        ptr::write_unaligned(pc_params, 0);
    }
    write_null_out(pprg_param);
    S_OK
}

unsafe extern "win64" fn body_is_content_type(
    this: *mut ComObj<MimeBodyInner>,
    psz_pri_type: LPCSTR,
    psz_sub_type: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ct = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props
            .get("content-type")
            .cloned()
            .unwrap_or_else(|| "text/plain".to_string())
    };
    let main = ct.split(';').next().unwrap_or("").trim();
    let mut parts = main.splitn(2, '/');
    let pri = parts.next().unwrap_or("text").trim();
    let sub = parts.next().unwrap_or("plain").trim();
    if !psz_pri_type.is_null() {
        let want_pri = strings::from_ansi(psz_pri_type);
        if !pri.eq_ignore_ascii_case(&want_pri) {
            return S_FALSE;
        }
    }
    if !psz_sub_type.is_null() {
        let want_sub = strings::from_ansi(psz_sub_type);
        if !sub.eq_ignore_ascii_case(&want_sub) {
            return S_FALSE;
        }
    }
    S_OK
}

unsafe extern "win64" fn body_bind_to_object(
    this: *mut ComObj<MimeBodyInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    body_qi(this, riid, ppv)
}

unsafe extern "win64" fn body_clone(
    this: *mut ComObj<MimeBodyInner>,
    pp_clone: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || pp_clone.is_null() {
        return E_INVALIDARG;
    }
    let (props, charset, encoding, display_name) = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.props.clone(), st.charset, st.encoding, st.display_name.clone())
    };
    let cloned = new_mime_body_obj(0);
    {
        let mut st = (*cloned).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props = props;
        st.charset = charset;
        st.encoding = encoding;
        st.display_name = display_name;
    }
    ptr::write_unaligned(pp_clone, cloned as LPVOID);
    S_OK
}

unsafe extern "win64" fn body_set_option(
    this: *mut ComObj<MimeBodyInner>,
    oid: DWORD,
    p_value: *const PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    let pv = ptr::read_unaligned(p_value);
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .options
        .insert(oid, pv.val_lo);
    S_OK
}

unsafe extern "win64" fn body_get_option(
    this: *mut ComObj<MimeBodyInner>,
    oid: DWORD,
    p_value: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .options
        .get(&oid)
        .copied();
    match v {
        Some(val) => {
            ptr::write_unaligned(
                p_value,
                PROPVARIANT_MINI { vt: VT_UI4, r1: 0, r2: 0, r3: 0, val_lo: val, val_hi: 0 },
            );
            S_OK
        }
        None => MIME_E_INVALID_OPTION_ID,
    }
}

unsafe extern "win64" fn body_enum_props(
    _this: *mut ComObj<MimeBodyInner>,
    _dw_flags: DWORD,
    pp_enum: *mut LPVOID,
) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn body_is_type(this: *mut ComObj<MimeBodyInner>, bodytype: DWORD) -> HRESULT {
    // IBT_EMPTY = 0, IBT_CSETTAGGED = 1, IBT_ATTACHMENT = 2, IBT_AUTO = 3
    if this.is_null() {
        return E_INVALIDARG;
    }
    let has_stream = !(*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data_stream
        .is_null();
    if bodytype == 0 {
        return if !has_stream { S_OK } else { S_FALSE };
    }
    S_FALSE
}

unsafe extern "win64" fn body_set_display_name(
    this: *mut ComObj<MimeBodyInner>,
    psz_display: LPCSTR,
) -> HRESULT {
    if this.is_null() || psz_display.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).display_name =
        strings::from_ansi(psz_display);
    S_OK
}

unsafe extern "win64" fn body_get_display_name(
    this: *mut ComObj<MimeBodyInner>,
    ppsz_display: *mut LPSTR,
) -> HRESULT {
    if this.is_null() || ppsz_display.is_null() {
        return E_INVALIDARG;
    }
    let name = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .display_name
        .clone();
    let p = alloc_cotask_ansi(&name);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(ppsz_display, p);
    S_OK
}

unsafe extern "win64" fn body_get_offsets(
    this: *mut ComObj<MimeBodyInner>,
    p_offsets: *mut BODYOFFSETS,
) -> HRESULT {
    if this.is_null() || p_offsets.is_null() {
        return E_INVALIDARG;
    }
    let off = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).offsets;
    ptr::write_unaligned(p_offsets, off);
    S_OK
}

unsafe extern "win64" fn body_get_current_encoding(
    this: *mut ComObj<MimeBodyInner>,
    piet: *mut DWORD,
) -> HRESULT {
    if this.is_null() || piet.is_null() {
        return E_INVALIDARG;
    }
    let enc = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).encoding;
    ptr::write_unaligned(piet, enc);
    S_OK
}

unsafe extern "win64" fn body_set_current_encoding(
    this: *mut ComObj<MimeBodyInner>,
    iet: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).encoding = iet;
    S_OK
}

unsafe extern "win64" fn body_get_estimated_size(
    _this: *mut ComObj<MimeBodyInner>,
    _iet: DWORD,
    pcb_size: *mut ULONG,
) -> HRESULT {
    if pcb_size.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb_size, 0);
    S_OK
}

unsafe extern "win64" fn body_get_data_here(
    _this: *mut ComObj<MimeBodyInner>,
    _iet: DWORD,
    _p_stream: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_get_data(
    this: *mut ComObj<MimeBodyInner>,
    _iet: DWORD,
    pp_stream: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || pp_stream.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_stream);
    let stream = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).data_stream;
    if stream.is_null() {
        return CreateStreamOnHGlobal(ptr::null_mut(), TRUE, pp_stream);
    }
    com_call_add_ref(stream);
    ptr::write_unaligned(pp_stream, stream);
    S_OK
}

unsafe extern "win64" fn body_set_data(
    this: *mut ComObj<MimeBodyInner>,
    iet: DWORD,
    psz_pri_type: LPCSTR,
    psz_sub_type: LPCSTR,
    riid: *const Guid,
    p_object: LPVOID,
) -> HRESULT {
    if this.is_null() || p_object.is_null() {
        return E_INVALIDARG;
    }
    let mut stream: LPVOID = ptr::null_mut();
    let use_iid = read_guid(riid).unwrap_or(IID_IStream);
    if use_iid == IID_IStream || use_iid == IID_IUnknown {
        let hr = com_call_qi(p_object, &IID_IStream, &mut stream);
        if hr < 0 || stream.is_null() {
            com_call_add_ref(p_object);
            stream = p_object;
        }
    } else {
        return E_NOINTERFACE;
    }
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.encoding = iet;
        if !psz_pri_type.is_null() && !psz_sub_type.is_null() {
            let ct = format!(
                "{}/{}",
                strings::from_ansi(psz_pri_type),
                strings::from_ansi(psz_sub_type)
            );
            st.props.insert("content-type".to_string(), ct);
        }
        st.dirty = true;
        let prev = st.data_stream;
        st.data_stream = stream;
        prev
    };
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

unsafe extern "win64" fn body_empty_data(this: *mut ComObj<MimeBodyInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dirty = true;
        let prev = st.data_stream;
        st.data_stream = ptr::null_mut();
        prev
    };
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

unsafe extern "win64" fn body_copy_to(
    _this: *mut ComObj<MimeBodyInner>,
    _p_body: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_get_transmit_info(
    _this: *mut ComObj<MimeBodyInner>,
    _p_info: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_save_to_file(
    _this: *mut ComObj<MimeBodyInner>,
    _iet: DWORD,
    _psz_file: LPCSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn body_get_handle(
    this: *mut ComObj<MimeBodyInner>,
    ph_body: *mut HBODY,
) -> HRESULT {
    if this.is_null() || ph_body.is_null() {
        return E_INVALIDARG;
    }
    let h = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).handle;
    ptr::write_unaligned(ph_body, h as HBODY);
    S_OK
}

fn body_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 43]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            body_qi as *const () as usize,
            com_add_ref::<MimeBodyInner> as *const () as usize,
            com_release::<MimeBodyInner> as *const () as usize,
            body_get_class_id as *const () as usize,
            body_is_dirty as *const () as usize,
            body_load as *const () as usize,
            body_save as *const () as usize,
            body_get_size_max as *const () as usize,
            body_init_new as *const () as usize,
            body_get_prop_info as *const () as usize,
            body_set_prop_info as *const () as usize,
            body_get_prop as *const () as usize,
            body_set_prop as *const () as usize,
            body_append_prop as *const () as usize,
            body_delete_prop as *const () as usize,
            body_copy_props as *const () as usize,
            body_move_props as *const () as usize,
            body_delete_except as *const () as usize,
            body_query_prop as *const () as usize,
            body_get_charset as *const () as usize,
            body_set_charset as *const () as usize,
            body_get_parameters as *const () as usize,
            body_is_content_type as *const () as usize,
            body_bind_to_object as *const () as usize,
            body_clone as *const () as usize,
            body_set_option as *const () as usize,
            body_get_option as *const () as usize,
            body_enum_props as *const () as usize,
            body_is_type as *const () as usize,
            body_set_display_name as *const () as usize,
            body_get_display_name as *const () as usize,
            body_get_offsets as *const () as usize,
            body_get_current_encoding as *const () as usize,
            body_set_current_encoding as *const () as usize,
            body_get_estimated_size as *const () as usize,
            body_get_data_here as *const () as usize,
            body_get_data as *const () as usize,
            body_set_data as *const () as usize,
            body_empty_data as *const () as usize,
            body_copy_to as *const () as usize,
            body_get_transmit_info as *const () as usize,
            body_save_to_file as *const () as usize,
            body_get_handle as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 6. IMimeMessage / IMimeMessageTree (56 vtable slots)
// ---------------------------------------------------------------------------

struct MimeMessageInner {
    root_body: *mut ComObj<MimeBodyInner>,
    flags: Mutex<DWORD>,
}

unsafe impl Send for MimeMessageInner {}
unsafe impl Sync for MimeMessageInner {}

impl Drop for MimeMessageInner {
    fn drop(&mut self) {
        if !self.root_body.is_null() {
            unsafe {
                ComObj::release(self.root_body);
            }
        }
    }
}

unsafe extern "win64" fn msg_qi(
    this: *mut ComObj<MimeMessageInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IPersist, IID_IPersistStreamInit, IID_IMimeMessageTree, IID_IMimeMessage],
    )
}

unsafe extern "win64" fn msg_get_class_id(
    _this: *mut ComObj<MimeMessageInner>,
    pclsid: *mut Guid,
) -> HRESULT {
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_IMimeMessage);
    S_OK
}

unsafe extern "win64" fn msg_is_dirty(this: *mut ComObj<MimeMessageInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_is_dirty((*this).inner.root_body)
}

unsafe extern "win64" fn msg_load(this: *mut ComObj<MimeMessageInner>, p_stm: LPVOID) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_load((*this).inner.root_body, p_stm)
}

unsafe extern "win64" fn msg_save(
    this: *mut ComObj<MimeMessageInner>,
    p_stm: LPVOID,
    f_clear_dirty: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_save((*this).inner.root_body, p_stm, f_clear_dirty)
}

unsafe extern "win64" fn msg_get_size_max(
    this: *mut ComObj<MimeMessageInner>,
    pcb: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_size_max((*this).inner.root_body, pcb)
}

unsafe extern "win64" fn msg_init_new(this: *mut ComObj<MimeMessageInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_init_new((*this).inner.root_body)
}

unsafe extern "win64" fn msg_get_message_source(
    this: *mut ComObj<MimeMessageInner>,
    pp_stream: *mut LPVOID,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_data((*this).inner.root_body, IET_BINARY, pp_stream)
}

unsafe extern "win64" fn msg_get_message_size(
    _this: *mut ComObj<MimeMessageInner>,
    pcb_size: *mut ULONG,
    _dw_flags: DWORD,
) -> HRESULT {
    if pcb_size.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pcb_size, 0);
    S_OK
}

unsafe extern "win64" fn msg_get_flags(
    this: *mut ComObj<MimeMessageInner>,
    pdw_flags: *mut DWORD,
) -> HRESULT {
    if this.is_null() || pdw_flags.is_null() {
        return E_INVALIDARG;
    }
    let f = *(*this).inner.flags.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pdw_flags, f);
    S_OK
}

unsafe extern "win64" fn msg_commit(_this: *mut ComObj<MimeMessageInner>, _dw: DWORD) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn msg_hands_off_storage(_this: *mut ComObj<MimeMessageInner>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn msg_bind_to_object(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_qi((*this).inner.root_body, riid, ppv)
}

unsafe extern "win64" fn msg_get_body(
    this: *mut ComObj<MimeMessageInner>,
    location: DWORD,
    _h_pivot: HBODY,
    ph_body: *mut HBODY,
) -> HRESULT {
    if this.is_null() || ph_body.is_null() {
        return E_INVALIDARG;
    }
    // IBL_ROOT = 0
    if location == 0 {
        ptr::write_unaligned(ph_body, 1usize as HBODY);
        S_OK
    } else {
        write_null_out(ph_body);
        MIME_E_NOT_FOUND
    }
}

unsafe extern "win64" fn msg_count_bodies(
    _this: *mut ComObj<MimeMessageInner>,
    _h_parent: HBODY,
    _f_recurse: BOOL,
    pc_bodies: *mut ULONG,
) -> HRESULT {
    if pc_bodies.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pc_bodies, 1);
    S_OK
}

unsafe extern "win64" fn msg_get_charset(
    this: *mut ComObj<MimeMessageInner>,
    ph_cs: *mut HCHARSET,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_charset((*this).inner.root_body, ph_cs)
}

unsafe extern "win64" fn msg_set_charset(
    this: *mut ComObj<MimeMessageInner>,
    h_cs: HCHARSET,
    apply: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_set_charset((*this).inner.root_body, h_cs, apply)
}

unsafe extern "win64" fn msg_is_body_type(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    bt: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_is_type((*this).inner.root_body, bt)
}

unsafe extern "win64" fn msg_is_content_type(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    pri: LPCSTR,
    sub: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_is_content_type((*this).inner.root_body, pri, sub)
}

unsafe extern "win64" fn msg_query_body_prop(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    name: LPCSTR,
    crit: LPCSTR,
    sub: BOOL,
    cs: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_query_prop((*this).inner.root_body, name, crit, sub, cs)
}

unsafe extern "win64" fn msg_get_body_prop(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    pv: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_prop((*this).inner.root_body, name, flags, pv)
}

unsafe extern "win64" fn msg_set_body_prop(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    name: LPCSTR,
    flags: DWORD,
    pv: *const PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_set_prop((*this).inner.root_body, name, flags, pv)
}

unsafe extern "win64" fn msg_delete_body_prop(
    this: *mut ComObj<MimeMessageInner>,
    _h_body: HBODY,
    name: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_delete_prop((*this).inner.root_body, name)
}

unsafe extern "win64" fn msg_set_option(
    this: *mut ComObj<MimeMessageInner>,
    oid: DWORD,
    pv: *const PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_set_option((*this).inner.root_body, oid, pv)
}

unsafe extern "win64" fn msg_get_option(
    this: *mut ComObj<MimeMessageInner>,
    oid: DWORD,
    pv: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_option((*this).inner.root_body, oid, pv)
}

unsafe extern "win64" fn msg_get_prop(
    this: *mut ComObj<MimeMessageInner>,
    name: LPCSTR,
    flags: DWORD,
    pv: *mut PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_get_prop((*this).inner.root_body, name, flags, pv)
}

unsafe extern "win64" fn msg_set_prop(
    this: *mut ComObj<MimeMessageInner>,
    name: LPCSTR,
    flags: DWORD,
    pv: *const PROPVARIANT_MINI,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_set_prop((*this).inner.root_body, name, flags, pv)
}

unsafe extern "win64" fn msg_delete_prop(
    this: *mut ComObj<MimeMessageInner>,
    name: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_delete_prop((*this).inner.root_body, name)
}

unsafe extern "win64" fn msg_query_prop(
    this: *mut ComObj<MimeMessageInner>,
    name: LPCSTR,
    crit: LPCSTR,
    sub: BOOL,
    cs: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_query_prop((*this).inner.root_body, name, crit, sub, cs)
}

unsafe extern "win64" fn msg_notimpl_generic(
    _this: LPVOID,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
    _e: usize,
) -> HRESULT {
    E_NOTIMPL
}

fn msg_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 56]> = OnceLock::new();
    let ni = msg_notimpl_generic as *const () as usize;
    register_vtable_once(&VTBL, || {
        [
            msg_qi as *const () as usize,
            com_add_ref::<MimeMessageInner> as *const () as usize,
            com_release::<MimeMessageInner> as *const () as usize,
            msg_get_class_id as *const () as usize,
            msg_is_dirty as *const () as usize,
            msg_load as *const () as usize,
            msg_save as *const () as usize,
            msg_get_size_max as *const () as usize,
            msg_init_new as *const () as usize,
            msg_get_message_source as *const () as usize,
            msg_get_message_size as *const () as usize,
            ni, // LoadOffsetTable
            ni, // SaveOffsetTable
            msg_get_flags as *const () as usize,
            msg_commit as *const () as usize,
            msg_hands_off_storage as *const () as usize,
            msg_bind_to_object as *const () as usize,
            ni, // SaveBody
            ni, // InsertBody
            msg_get_body as *const () as usize,
            ni, // DeleteBody
            ni, // MoveBody
            msg_count_bodies as *const () as usize,
            ni, // FindFirst
            ni, // FindNext
            ni, // ResolveURL
            ni, // ToMultipart
            ni, // GetBodyOffsets
            msg_get_charset as *const () as usize,
            msg_set_charset as *const () as usize,
            msg_is_body_type as *const () as usize,
            msg_is_content_type as *const () as usize,
            msg_query_body_prop as *const () as usize,
            msg_get_body_prop as *const () as usize,
            msg_set_body_prop as *const () as usize,
            msg_delete_body_prop as *const () as usize,
            msg_set_option as *const () as usize,
            msg_get_option as *const () as usize,
            ni, // CreateWebPage
            msg_get_prop as *const () as usize,
            msg_set_prop as *const () as usize,
            msg_delete_prop as *const () as usize,
            msg_query_prop as *const () as usize,
            ni, // GetTextBody
            ni, // SetTextBody
            ni, // AttachObject
            ni, // AttachFile
            ni, // AttachURL
            ni, // GetAttachments
            ni, // GetAddressTable
            ni, // GetSender
            ni, // GetAddressTypes
            ni, // GetAddressFormat
            ni, // EnumAddressTypes
            ni, // SplitMessage
            ni, // GetRootMoniker
        ]
    })
}

fn new_mime_message_obj() -> *mut ComObj<MimeMessageInner> {
    let root = new_mime_body_obj(1);
    ComObj::new(msg_vtbl(), MimeMessageInner { root_body: root, flags: Mutex::new(0) })
}

// ---------------------------------------------------------------------------
// 7. ClassFactory & DllGetClassObject
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum InetCommClass {
    MimeMessage,
    MimeBody,
    MimeSecurity,
    MimeAllocator,
    VirtualStream,
}

struct InetCommCfInner {
    kind: InetCommClass,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<InetCommCfInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<InetCommCfInner>,
    p_outer: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if !p_outer.is_null() && iid != IID_IUnknown {
        return CLASS_E_NOAGGREGATION;
    }
    let mut obj: LPVOID = ptr::null_mut();
    let hr = match (*this).inner.kind {
        InetCommClass::MimeMessage => MimeOleCreateMessage(p_outer, &mut obj),
        InetCommClass::MimeBody => MimeOleCreateBody(&mut obj),
        InetCommClass::MimeSecurity => MimeOleCreateSecurity(&mut obj),
        InetCommClass::MimeAllocator => MimeOleGetAllocator(&mut obj),
        InetCommClass::VirtualStream => MimeOleCreateVirtualStream(&mut obj),
    };
    if hr < 0 || obj.is_null() {
        return hr;
    }
    if iid == IID_IUnknown {
        ptr::write_unaligned(ppv, obj);
        return S_OK;
    }
    let qi_hr = com_call_qi(obj, &iid, ppv);
    com_call_release(obj);
    qi_hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<InetCommCfInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<InetCommCfInner> as *const () as usize,
            com_release::<InetCommCfInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 8. Exported DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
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
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_IMimeMessage {
        InetCommClass::MimeMessage
    } else if clsid == CLSID_IMimeBody {
        InetCommClass::MimeBody
    } else if clsid == CLSID_IMimeSecurity {
        InetCommClass::MimeSecurity
    } else if clsid == CLSID_IMimeAllocator {
        InetCommClass::MimeAllocator
    } else if clsid == CLSID_IVirtualStream {
        InetCommClass::VirtualStream
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), InetCommCfInner { kind });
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

pub unsafe extern "win64" fn MimeOleCreateMessage(
    p_unk_outer: LPVOID,
    pp_message: *mut LPVOID,
) -> HRESULT {
    if pp_message.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_message);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = new_mime_message_obj();
    ptr::write_unaligned(pp_message, obj as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn MimeOleCreateBody(pp_body: *mut LPVOID) -> HRESULT {
    if pp_body.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_body);
    let obj = new_mime_body_obj(0);
    ptr::write_unaligned(pp_body, obj as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn MimeOleCreatePropertySet(
    p_unk_outer: LPVOID,
    pp_property_set: *mut LPVOID,
) -> HRESULT {
    if pp_property_set.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_property_set);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = new_mime_body_obj(0);
    ptr::write_unaligned(pp_property_set, obj as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn MimeOleCreateVirtualStream(pp_stream: *mut LPVOID) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    CreateStreamOnHGlobal(ptr::null_mut(), TRUE, pp_stream)
}

pub unsafe extern "win64" fn MimeOleCreateSecurity(pp_security: *mut LPVOID) -> HRESULT {
    if pp_security.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_security);
    let obj = ComObj::new(sec_vtbl(), MimeSecurityInner { initialized: Mutex::new(false) });
    ptr::write_unaligned(pp_security, obj as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn MimeOleGetAllocator(pp_alloc: *mut LPVOID) -> HRESULT {
    if pp_alloc.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pp_alloc, alloc_singleton());
    S_OK
}

pub unsafe extern "win64" fn MimeOleGetPropertySchema(pp_schema: *mut LPVOID) -> HRESULT {
    if pp_schema.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::new(schema_vtbl(), PropSchemaInner { state: Mutex::new(PropSchemaState::new()) });
    ptr::write_unaligned(pp_schema, obj as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn MimeOleGetInternat(pp_internat: *mut LPVOID) -> HRESULT {
    if pp_internat.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pp_internat, internat_singleton());
    S_OK
}

pub unsafe extern "win64" fn MimeOleFindCharset(
    psz_charset: LPCSTR,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    internat_find_charset(internat_singleton(), psz_charset, ph_charset)
}

pub unsafe extern "win64" fn MimeOleGetCharsetInfo(
    h_charset: HCHARSET,
    p_info: *mut INETCSETINFO,
) -> HRESULT {
    internat_get_charset_info(internat_singleton(), h_charset, p_info)
}

pub unsafe extern "win64" fn MimeOleGetDefaultCharset(ph_charset: *mut HCHARSET) -> HRESULT {
    internat_get_default_charset(internat_singleton(), ph_charset)
}

pub unsafe extern "win64" fn MimeOleSetDefaultCharset(h_charset: HCHARSET) -> HRESULT {
    internat_set_default_charset(internat_singleton(), h_charset)
}

pub unsafe extern "win64" fn MimeOleGetCodePageCharset(
    cpi_codepage: CODEPAGEID,
    ct_cset_type: DWORD,
    ph_charset: *mut HCHARSET,
) -> HRESULT {
    internat_get_codepage_charset(internat_singleton(), cpi_codepage, ct_cset_type, ph_charset)
}

pub unsafe extern "win64" fn MimeOleGetCodePageInfo(
    cpi_codepage: CODEPAGEID,
    p_info: *mut CODEPAGEINFO,
) -> HRESULT {
    internat_get_codepage_info(internat_singleton(), cpi_codepage, p_info)
}

pub unsafe extern "win64" fn MimeOleSetCompatMode(dw_mode: DWORD) -> HRESULT {
    COMPAT_MODE.store(dw_mode, Ordering::Relaxed);
    S_OK
}

pub unsafe extern "win64" fn MimeOleGenerateMID(
    psz_mid: LPSTR,
    cch_max: DWORD,
    _f_arpanet: BOOL,
) -> HRESULT {
    if psz_mid.is_null() || cch_max < 16 {
        return MIME_E_BUFFER_TOO_SMALL;
    }
    let seq = NEXT_MID_SEQ.fetch_add(1, Ordering::AcqRel);
    let mid = format!("<{:08x}.{:08x}@localhost>", seq, std::process::id());
    let b = mid.as_bytes();
    if b.len() + 1 > cch_max as usize {
        return MIME_E_BUFFER_TOO_SMALL;
    }
    ptr::copy_nonoverlapping(b.as_ptr(), psz_mid, b.len());
    ptr::write_unaligned(psz_mid.add(b.len()), 0);
    S_OK
}

pub unsafe extern "win64" fn MimeOleGenerateCID(
    psz_cid: LPSTR,
    cch_max: DWORD,
    f_arpanet: BOOL,
) -> HRESULT {
    MimeOleGenerateMID(psz_cid, cch_max, f_arpanet)
}

pub unsafe extern "win64" fn MimeOleFileTimeToInetDate(
    pft: *const FILETIME,
    psz_date: LPSTR,
    cch_max: DWORD,
) -> HRESULT {
    if pft.is_null() || psz_date.is_null() || cch_max < 32 {
        return E_INVALIDARG;
    }
    let ft = ptr::read_unaligned(pft).to_u64();
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let unix_secs = ft.saturating_sub(EPOCH_DIFF_100NS) / 10_000_000;
    let t = unix_secs as libc::time_t;
    let mut tm: libc::tm = std::mem::zeroed();
    if libc::gmtime_r(&t, &mut tm).is_null() {
        return E_INVALIDARG;
    }
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let wday = DAYS[(tm.tm_wday as usize) % 7];
    let mon = MONTHS[(tm.tm_mon as usize) % 12];
    let formatted = format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
        wday,
        tm.tm_mday,
        mon,
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );
    let b = formatted.as_bytes();
    if b.len() + 1 > cch_max as usize {
        return MIME_E_BUFFER_TOO_SMALL;
    }
    ptr::copy_nonoverlapping(b.as_ptr(), psz_date, b.len());
    ptr::write_unaligned(psz_date.add(b.len()), 0);
    S_OK
}

pub unsafe extern "win64" fn MimeGetAddressFormatW(
    _riid: *const Guid,
    _object: LPVOID,
    _addr_type: DWORD,
    _addr_format: DWORD,
    address: *mut LPWSTR,
) -> HRESULT {
    write_null_out(address);
    E_NOTIMPL
}

pub unsafe extern "win64" fn MimeOleObjectFromMoniker(
    _bindf: DWORD,
    _moniker: LPVOID,
    _binding: LPVOID,
    _riid: *const Guid,
    out: *mut LPVOID,
    moniker_new: *mut LPVOID,
) -> HRESULT {
    write_null_out(out);
    write_null_out(moniker_new);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateSMTPTransport(pp_transport: *mut LPVOID) -> HRESULT {
    write_null_out(pp_transport);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreatePOP3Transport(pp_transport: *mut LPVOID) -> HRESULT {
    write_null_out(pp_transport);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateIMAPTransport(pp_transport: *mut LPVOID) -> HRESULT {
    write_null_out(pp_transport);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_inetcomm_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "MimeOleCreateMessage",
            "MimeOleCreatePropertySet",
            "MimeOleCreateBody",
            "MimeOleFindCharset",
            "MimeOleGetCharsetInfo",
            "MimeOleGetDefaultCharset",
            "MimeOleSetDefaultCharset",
            "MimeOleCreateVirtualStream",
            "MimeOleCreateSecurity",
            "MimeOleGetAllocator",
            "MimeOleGetPropertySchema",
            "MimeOleGetInternat",
            "MimeOleSetCompatMode",
            "MimeOleGenerateMID",
            "MimeOleFileTimeToInetDate",
        ] {
            assert!(
                crate::lookup("inetcomm.dll", sym).is_some(),
                "missing inetcomm.dll!{sym}"
            );
        }
    }

    #[test]
    fn charset_lookup_and_info() {
        unsafe {
            let mut h_utf8: HCHARSET = ptr::null_mut();
            assert_eq!(MimeOleFindCharset(b"UTF-8\0".as_ptr(), &mut h_utf8), S_OK);
            assert!(!h_utf8.is_null());

            let mut info: INETCSETINFO = std::mem::zeroed();
            assert_eq!(MimeOleGetCharsetInfo(h_utf8, &mut info), S_OK);
            assert_eq!(strings::from_ansi(info.szName.as_ptr()), "utf-8");
            assert_eq!(info.cpiInternet, 65001);

            let mut h_latin: HCHARSET = ptr::null_mut();
            assert_eq!(MimeOleFindCharset(b"latin1\0".as_ptr(), &mut h_latin), S_OK);
            assert_ne!(h_latin, h_utf8);

            let mut missing: HCHARSET = ptr::null_mut();
            assert_eq!(
                MimeOleFindCharset(b"no-such-charset-xyz\0".as_ptr(), &mut missing),
                MIME_E_NOT_FOUND
            );
            assert!(missing.is_null());

            let mut cp_info: CODEPAGEINFO = std::mem::zeroed();
            assert_eq!(MimeOleGetCodePageInfo(65001, &mut cp_info), S_OK);
            assert_eq!(cp_info.fIsValidCodePage, TRUE);
            assert_eq!(strings::from_ansi(cp_info.szBodyCset.as_ptr()), "utf-8");
        }
    }

    #[test]
    fn message_propertyset_virtualstream_and_security() {
        unsafe {
            let mut msg: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut msg), S_OK);
            assert!(!msg.is_null());

            let subj = b"Hello World\0";
            let pv_in = PROPVARIANT_MINI {
                vt: VT_LPSTR,
                r1: 0,
                r2: 0,
                r3: 0,
                val_lo: subj.as_ptr() as usize as u64,
                val_hi: 0,
            };
            assert_eq!(
                msg_set_prop(
                    msg as *mut ComObj<MimeMessageInner>,
                    b"Subject\0".as_ptr(),
                    0,
                    &pv_in
                ),
                S_OK
            );
            let mut pv_out = PROPVARIANT_MINI {
                vt: VT_LPSTR,
                r1: 0,
                r2: 0,
                r3: 0,
                val_lo: 0,
                val_hi: 0,
            };
            assert_eq!(
                msg_get_prop(
                    msg as *mut ComObj<MimeMessageInner>,
                    b"subject\0".as_ptr(),
                    0,
                    &mut pv_out
                ),
                S_OK
            );
            let s = strings::from_ansi(pv_out.val_lo as usize as *const u8);
            assert_eq!(s, "Hello World");
            CoTaskMemFree(pv_out.val_lo as usize as LPVOID);
            assert_eq!(com_call_release(msg), 0);

            // PropertySet
            let mut ps: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut ps), S_OK);
            assert_eq!(
                body_is_content_type(
                    ps as *mut ComObj<MimeBodyInner>,
                    b"text\0".as_ptr(),
                    b"plain\0".as_ptr()
                ),
                S_OK
            );
            assert_eq!(com_call_release(ps), 0);

            // VirtualStream
            let mut strm: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateVirtualStream(&mut strm), S_OK);
            assert!(!strm.is_null());
            assert_eq!(com_call_release(strm), 0);

            // Security
            let mut sec: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateSecurity(&mut sec), S_OK);
            assert_eq!(sec_check_init(sec as *mut ComObj<MimeSecurityInner>), MIME_E_NOT_INITIALIZED);
            assert_eq!(sec_init_new(sec as *mut ComObj<MimeSecurityInner>), S_OK);
            assert_eq!(sec_check_init(sec as *mut ComObj<MimeSecurityInner>), S_OK);
            assert_eq!(com_call_release(sec), 0);

            // DllGetClassObject
            let mut cf: LPVOID = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_IMimeMessage, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());
            assert_eq!(com_call_release(cf), 0);
        }
    }
}
