//! `mlang.dll` — Internet Explorer Multi-Language Support.
//!
//! Based on Wine 11.23 and 12.0-rc2 `dlls/mlang/` (LGPL-2.1-or-later).
//! See the HTML4 table below for the libxml2 MIT notice.
//! NLS handles Windows code pages. Additional MIME encodings and
//! locale-aware line breaking use the installed ICU data. Conversion
//! operates on complete buffers. Detection rankings and mapped fonts
//! depend on the host's language data and installed faces.
//!
//! Implements `IMultiLanguage`, `IMultiLanguage2`, `IMultiLanguage3`,
//! `IMLangCodePages`, `IMLangFontLink`, `IMLangFontLink2`,
//! `IMLangLineBreakConsole`, `IMLangConvertCharset`, `IEnumCodePage`,
//! `IEnumRfc1766`, `IEnumScript`, and the flat `ConvertINet*` / `LcidToRfc1766*`
//! / `Rfc1766ToLcid*` / `GetGlobalFontLinkObject` APIs.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::com::{guid, Guid, IID_IClassFactory, IID_IUnknown};
use crate::misc::oleaut32::SysAllocString;
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE,
    HRESULT, HWND, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_FALSE, S_OK, UINT, ULONG,
};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (110, "IsConvertINetStringAvailable"),
    (111, "ConvertINetString"),
    (112, "ConvertINetUnicodeToMultiByte"),
    (113, "ConvertINetMultiByteToUnicode"),
    (114, "ConvertINetReset"),
    (120, "LcidToRfc1766A"),
    (121, "LcidToRfc1766W"),
    (122, "Rfc1766ToLcidA"),
    (123, "Rfc1766ToLcidW"),
];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine include/mlang.idl)
// ---------------------------------------------------------------------------

pub const CLSID_CMultiLanguage: Guid = guid("275c23e2-3747-11d0-9fea-00aa003f8646");
pub const CLSID_CMLangConvertCharset: Guid = guid("d66d6f99-cdaa-11d0-b822-00c04fc9b31f");

pub const IID_IMLangCodePages: Guid = guid("359f3443-bd4a-11d0-b188-00aa0038c969");
pub const IID_IMLangFontLink: Guid = guid("359f3441-bd4a-11d0-b188-00aa0038c969");
pub const IID_IMLangFontLink2: Guid = guid("dccfc162-2b38-11d2-b7ec-00c04f8f5d9a");
pub const IID_IMLangLineBreakConsole: Guid = guid("f5be2ee1-bfd7-11d0-b188-00aa0038c969");
pub const IID_IMLangConvertCharset: Guid = guid("d66d6f98-cdaa-11d0-b822-00c04fc9b31f");
pub const IID_IEnumCodePage: Guid = guid("275c23e3-3747-11d0-9fea-00aa003f8646");
pub const IID_IEnumRfc1766: Guid = guid("3dc39d1d-c030-11d0-b81b-00c04fc9b31f");
pub const IID_IEnumScript: Guid = guid("ae5f1430-388b-11d2-8380-00c04f8f5da1");
pub const IID_IMultiLanguage: Guid = guid("275c23e1-3747-11d0-9fea-00aa003f8646");
pub const IID_IMultiLanguage2: Guid = guid("dccfc164-2b38-11d2-b7ec-00c04f8f5d9a");
pub const IID_IMultiLanguage3: Guid = guid("4e5868ab-b157-4623-9acc-6a1d9caebe04");

// ---------------------------------------------------------------------------
// Constants & Structs (mlang.idl)
// ---------------------------------------------------------------------------

const MAX_MIMECP_NAME: usize = 64;
const MAX_MIMECSET_NAME: usize = 50;
const MAX_MIMEFACE_NAME: usize = 32;
const MAX_SCRIPT_NAME: usize = 48;
const MAX_RFC1766_NAME: usize = 6;
const MAX_LOCALE_NAME: usize = 32;

const CP_UNICODE: u32 = 1200;
const CP_UTF16BE: u32 = 1201;
const CP_USASCII: u32 = 20127;
const CP_UTF7: u32 = 65000;
const CP_UTF8: u32 = 65001;

const MIMECONTF_MAILNEWS: u32 = 0x0000_0001;
const MIMECONTF_BROWSER: u32 = 0x0000_0002;
const MIMECONTF_MINIMAL: u32 = 0x0000_0004;
const MIMECONTF_IMPORT: u32 = 0x0000_0008;
const MIMECONTF_SAVABLE_MAILNEWS: u32 = 0x0000_0100;
const MIMECONTF_SAVABLE_BROWSER: u32 = 0x0000_0200;
const MIMECONTF_EXPORT: u32 = 0x0000_0400;
const MIMECONTF_PRIVCONVERTER: u32 = 0x0001_0000;
const MIMECONTF_VALID: u32 = 0x0002_0000;
const MIMECONTF_VALID_NLS: u32 = 0x0004_0000;
const MIMECONTF_MIME_IE4: u32 = 0x1000_0000;
const MIMECONTF_MIME_LATEST: u32 = 0x2000_0000;

const SCRIPTCONTF_FIXED_FONT: u32 = 0x1;
const SCRIPTCONTF_PROPORTIONAL_FONT: u32 = 0x2;

// Script IDs (SCRIPTCONTF)
const SID_ASCII_LATIN: u8 = 3;
const SID_GREEK: u8 = 5;
const SID_CYRILLIC: u8 = 6;
const SID_HEBREW: u8 = 8;
const SID_ARABIC: u8 = 9;
const SID_THAI: u8 = 19;
const SID_HANGUL: u8 = 23;
const SID_KANA: u8 = 24;
const SID_BOPOMOFO: u8 = 25;
const SID_HAN: u8 = 26;

// GDI Charset constants
const ANSI_CHARSET: u8 = 0;
const DEFAULT_CHARSET: u8 = 1;
const SHIFTJIS_CHARSET: u8 = 128;
const HANGEUL_CHARSET: u8 = 129;
const GB2312_CHARSET: u8 = 134;
const CHINESEBIG5_CHARSET: u8 = 136;
const GREEK_CHARSET: u8 = 161;
const TURKISH_CHARSET: u8 = 162;
const VIETNAMESE_CHARSET: u8 = 163;
const HEBREW_CHARSET: u8 = 177;
const ARABIC_CHARSET: u8 = 178;
const BALTIC_CHARSET: u8 = 186;
const RUSSIAN_CHARSET: u8 = 204;
const THAI_CHARSET: u8 = 222;
const EASTEUROPE_CHARSET: u8 = 238;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MIMECPINFO {
    pub dwFlags: DWORD,
    pub uiCodePage: UINT,
    pub uiFamilyCodePage: UINT,
    pub wszDescription: [u16; MAX_MIMECP_NAME],
    pub wszWebCharset: [u16; MAX_MIMECSET_NAME],
    pub wszHeaderCharset: [u16; MAX_MIMECSET_NAME],
    pub wszBodyCharset: [u16; MAX_MIMECSET_NAME],
    pub wszFixedWidthFont: [u16; MAX_MIMEFACE_NAME],
    pub wszProportionalFont: [u16; MAX_MIMEFACE_NAME],
    pub bGDICharset: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MIMECSETINFO {
    pub uiCodePage: UINT,
    pub uiInternetEncoding: UINT,
    pub wszCharset: [u16; MAX_MIMECSET_NAME],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RFC1766INFO {
    pub lcid: u32,
    pub wszRfc1766: [u16; MAX_RFC1766_NAME],
    pub wszLocaleName: [u16; MAX_LOCALE_NAME],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SCRIPTINFO {
    pub ScriptId: u8,
    pub uiCodePage: UINT,
    pub wszDescription: [u16; MAX_SCRIPT_NAME],
    pub wszFixedWidthFont: [u16; MAX_MIMEFACE_NAME],
    pub wszProportionalFont: [u16; MAX_MIMEFACE_NAME],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SCRIPTFONTINFO {
    pub scripts: i64,
    pub wszFont: [u16; MAX_MIMEFACE_NAME],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UNICODERANGE {
    pub wcFrom: u16,
    pub wcTo: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DetectEncodingInfo {
    pub nLangID: UINT,
    pub nCodePage: UINT,
    pub nDocPercent: i32,
    pub nConfidence: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StatStg {
    pwcs_name: *mut u16,
    ty: u32,
    cb_size: u64,
    mtime: u64,
    ctime: u64,
    atime: u64,
    grf_mode: u32,
    grf_locks_supported: u32,
    clsid: [u8; 16],
    grf_state_bits: u32,
    reserved: u32,
}

static MODULE_LOCKS: AtomicI32 = AtomicI32::new(0);
static GLOBAL_FONT_LINK: OnceLock<usize> = OnceLock::new();

// ---------------------------------------------------------------------------
// MIME CodePage & Script Database (ported from Wine 11.23 mlang.c)
// ---------------------------------------------------------------------------

struct MimeCpEntry {
    description: &'static str,
    cp: u32,
    flags: u32,
    web_charset: &'static str,
    header_charset: &'static str,
    body_charset: &'static str,
    alias: Option<&'static str>,
}

struct MlangScript {
    description: &'static str,
    family_codepage: u32,
    gdi_charset: u8,
    fixed_font: &'static str,
    proportional_font: &'static str,
    sid: u8,
    cps: &'static [MimeCpEntry],
}

const F_IMP_EXP_VN_LAT: u32 =
    MIMECONTF_IMPORT | MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST;
const F_IMP_EXP_V_VN_LAT: u32 =
    MIMECONTF_IMPORT | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST;
const F_FULL_WIN: u32 = MIMECONTF_MAILNEWS
    | MIMECONTF_BROWSER
    | MIMECONTF_MINIMAL
    | MIMECONTF_IMPORT
    | MIMECONTF_SAVABLE_MAILNEWS
    | MIMECONTF_SAVABLE_BROWSER
    | MIMECONTF_EXPORT
    | MIMECONTF_VALID
    | MIMECONTF_VALID_NLS
    | MIMECONTF_MIME_LATEST;
const F_FULL_IE4: u32 = F_FULL_WIN | MIMECONTF_MIME_IE4;

const ARABIC_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Arabic (864)", cp: 864, flags: F_IMP_EXP_VN_LAT, web_charset: "ibm864", header_charset: "ibm864", body_charset: "ibm864", alias: None },
    MimeCpEntry { description: "Arabic (1006)", cp: 1006, flags: F_IMP_EXP_VN_LAT, web_charset: "ibm1006", header_charset: "ibm1006", body_charset: "ibm1006", alias: None },
    MimeCpEntry { description: "Arabic (Windows)", cp: 1256, flags: F_FULL_WIN & !MIMECONTF_MINIMAL, web_charset: "windows-1256", header_charset: "windows-1256", body_charset: "windows-1256", alias: None },
    MimeCpEntry { description: "Arabic (ISO)", cp: 28596, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "iso-8859-6", header_charset: "iso-8859-6", body_charset: "iso-8859-6", alias: None },
];

const BALTIC_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Baltic (DOS)", cp: 775, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm775", header_charset: "ibm775", body_charset: "ibm775", alias: None },
    MimeCpEntry { description: "Baltic (Windows)", cp: 1257, flags: F_FULL_WIN, web_charset: "windows-1257", header_charset: "windows-1257", body_charset: "windows-1257", alias: None },
    MimeCpEntry { description: "Baltic (ISO)", cp: 28594, flags: F_FULL_WIN & !MIMECONTF_MINIMAL, web_charset: "iso-8859-4", header_charset: "iso-8859-4", body_charset: "iso-8859-4", alias: None },
    MimeCpEntry { description: "Estonian (ISO)", cp: 28603, flags: F_IMP_EXP_V_VN_LAT, web_charset: "iso-8859-13", header_charset: "iso-8859-13", body_charset: "iso-8859-13", alias: None },
];

const CHINESE_SIMPLIFIED_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Chinese Simplified (Auto-Select)", cp: 50936, flags: MIMECONTF_IMPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "_autodetect_chs", header_charset: "_autodetect_chs", body_charset: "_autodetect_chs", alias: None },
    MimeCpEntry { description: "Chinese Simplified (GB2312)", cp: 936, flags: F_FULL_IE4, web_charset: "gb2312", header_charset: "gb2312", body_charset: "gb2312", alias: None },
    MimeCpEntry { description: "Chinese Simplified (GB2312-80)", cp: 20936, flags: F_IMP_EXP_V_VN_LAT, web_charset: "x-cp20936", header_charset: "x-cp20936", body_charset: "x-cp20936", alias: None },
    MimeCpEntry { description: "Chinese Simplified (HZ)", cp: 52936, flags: F_FULL_IE4 & !MIMECONTF_MINIMAL, web_charset: "hz-gb-2312", header_charset: "hz-gb-2312", body_charset: "hz-gb-2312", alias: None },
    MimeCpEntry { description: "Chinese Simplified (GB18030)", cp: 54936, flags: F_FULL_WIN, web_charset: "GB18030", header_charset: "GB18030", body_charset: "GB18030", alias: None },
    MimeCpEntry { description: "Chinese Simplified (GBK)", cp: 936, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "gbk", header_charset: "gbk", body_charset: "gbk", alias: None },
];

const CHINESE_TRADITIONAL_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Chinese Traditional (Auto-Select)", cp: 50950, flags: MIMECONTF_IMPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "_autodetect_cht", header_charset: "_autodetect_cht", body_charset: "_autodetect_cht", alias: None },
    MimeCpEntry { description: "Chinese Traditional (Big5)", cp: 950, flags: F_FULL_IE4, web_charset: "big5", header_charset: "big5", body_charset: "big5", alias: None },
    MimeCpEntry { description: "Chinese Traditional (CNS)", cp: 20000, flags: F_IMP_EXP_V_VN_LAT, web_charset: "x-Chinese-CNS", header_charset: "x-Chinese-CNS", body_charset: "x-Chinese-CNS", alias: None },
];

const CENTRAL_EUROPEAN_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Central European (DOS)", cp: 852, flags: MIMECONTF_BROWSER | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "ibm852", header_charset: "ibm852", body_charset: "ibm852", alias: None },
    MimeCpEntry { description: "Central European (Windows)", cp: 1250, flags: F_FULL_WIN & !MIMECONTF_MINIMAL, web_charset: "windows-1250", header_charset: "windows-1250", body_charset: "windows-1250", alias: None },
    MimeCpEntry { description: "Central European (Mac)", cp: 10029, flags: F_IMP_EXP_V_VN_LAT, web_charset: "x-mac-ce", header_charset: "x-mac-ce", body_charset: "x-mac-ce", alias: None },
    MimeCpEntry { description: "Central European (ISO)", cp: 28592, flags: F_FULL_IE4, web_charset: "iso-8859-2", header_charset: "iso-8859-2", body_charset: "iso-8859-2", alias: None },
];

const CYRILLIC_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "OEM Cyrillic", cp: 855, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm855", header_charset: "ibm855", body_charset: "ibm855", alias: None },
    MimeCpEntry { description: "Cyrillic (DOS)", cp: 866, flags: MIMECONTF_BROWSER | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "cp866", header_charset: "cp866", body_charset: "cp866", alias: None },
    MimeCpEntry { description: "Cyrillic (Windows)", cp: 1251, flags: F_FULL_WIN & !(MIMECONTF_MINIMAL | MIMECONTF_VALID), web_charset: "windows-1251", header_charset: "windows-1251", body_charset: "windows-1251", alias: None },
    MimeCpEntry { description: "Cyrillic (Mac)", cp: 10007, flags: F_IMP_EXP_VN_LAT, web_charset: "x-mac-cyrillic", header_charset: "x-mac-cyrillic", body_charset: "x-mac-cyrillic", alias: None },
    MimeCpEntry { description: "Cyrillic (KOI8-R)", cp: 20866, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "koi8-r", header_charset: "koi8-r", body_charset: "koi8-r", alias: None },
    MimeCpEntry { description: "Cyrillic (KOI8-U)", cp: 21866, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "koi8-u", header_charset: "koi8-u", body_charset: "koi8-u", alias: None },
    MimeCpEntry { description: "Cyrillic (ISO)", cp: 28595, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "iso-8859-5", header_charset: "iso-8859-5", body_charset: "iso-8859-5", alias: None },
];

const GREEK_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Greek (DOS)", cp: 737, flags: F_IMP_EXP_VN_LAT, web_charset: "ibm737", header_charset: "ibm737", body_charset: "ibm737", alias: None },
    MimeCpEntry { description: "Greek, Modern (DOS)", cp: 869, flags: F_IMP_EXP_VN_LAT, web_charset: "ibm869", header_charset: "ibm869", body_charset: "ibm869", alias: None },
    MimeCpEntry { description: "IBM EBCDIC (Greek Modern)", cp: 875, flags: F_IMP_EXP_VN_LAT, web_charset: "cp875", header_charset: "cp875", body_charset: "cp875", alias: None },
    MimeCpEntry { description: "Greek (Windows)", cp: 1253, flags: F_FULL_WIN & !(MIMECONTF_MINIMAL | MIMECONTF_VALID), web_charset: "windows-1253", header_charset: "windows-1253", body_charset: "windows-1253", alias: None },
    MimeCpEntry { description: "Greek (Mac)", cp: 10006, flags: F_IMP_EXP_VN_LAT, web_charset: "x-mac-greek", header_charset: "x-mac-greek", body_charset: "x-mac-greek", alias: None },
    MimeCpEntry { description: "Greek (ISO)", cp: 28597, flags: F_FULL_IE4 & !MIMECONTF_VALID, web_charset: "iso-8859-7", header_charset: "iso-8859-7", body_charset: "iso-8859-7", alias: None },
];

const HEBREW_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Hebrew (424)", cp: 424, flags: F_IMP_EXP_VN_LAT, web_charset: "ibm424", header_charset: "ibm424", body_charset: "ibm424", alias: None },
    MimeCpEntry { description: "Hebrew (856)", cp: 856, flags: F_IMP_EXP_VN_LAT, web_charset: "cp856", header_charset: "cp856", body_charset: "cp856", alias: None },
    MimeCpEntry { description: "Hebrew (DOS)", cp: 862, flags: MIMECONTF_BROWSER | MIMECONTF_MINIMAL | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "dos-862", header_charset: "dos-862", body_charset: "dos-862", alias: None },
    MimeCpEntry { description: "Hebrew (Windows)", cp: 1255, flags: F_FULL_WIN & !(MIMECONTF_MINIMAL | MIMECONTF_VALID), web_charset: "windows-1255", header_charset: "windows-1255", body_charset: "windows-1255", alias: None },
    MimeCpEntry { description: "Hebrew (ISO-Visual)", cp: 28598, flags: MIMECONTF_BROWSER | MIMECONTF_MINIMAL | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "iso-8859-8", header_charset: "iso-8859-8", body_charset: "iso-8859-8", alias: None },
];

const JAPANESE_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Japanese (Auto-Select)", cp: 50932, flags: MIMECONTF_MAILNEWS | MIMECONTF_BROWSER | MIMECONTF_MINIMAL | MIMECONTF_IMPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "_autodetect", header_charset: "_autodetect", body_charset: "_autodetect", alias: None },
    MimeCpEntry { description: "Japanese (EUC)", cp: 51932, flags: F_FULL_IE4, web_charset: "euc-jp", header_charset: "euc-jp", body_charset: "euc-jp", alias: None },
    MimeCpEntry { description: "Japanese (JIS)", cp: 50220, flags: MIMECONTF_IMPORT | MIMECONTF_MAILNEWS | MIMECONTF_EXPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_VALID_NLS | MIMECONTF_PRIVCONVERTER | MIMECONTF_MIME_LATEST | MIMECONTF_MIME_IE4, web_charset: "iso-2022-jp", header_charset: "iso-2022-jp", body_charset: "iso-2022-jp", alias: None },
    MimeCpEntry { description: "Japanese (JIS 0208-1990 and 0212-1990)", cp: 20932, flags: F_IMP_EXP_V_VN_LAT | MIMECONTF_PRIVCONVERTER, web_charset: "EUC-JP", header_charset: "EUC-JP", body_charset: "EUC-JP", alias: None },
    MimeCpEntry { description: "Japanese (JIS-Allow 1 byte Kana)", cp: 50221, flags: MIMECONTF_MAILNEWS | MIMECONTF_EXPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_VALID_NLS | MIMECONTF_VALID | MIMECONTF_PRIVCONVERTER | MIMECONTF_MIME_LATEST, web_charset: "csISO2022JP", header_charset: "iso-2022-jp", body_charset: "iso-2022-jp", alias: None },
    MimeCpEntry { description: "Japanese (JIS-Allow 1 byte Kana - SO/SI)", cp: 50222, flags: MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_VALID | MIMECONTF_PRIVCONVERTER | MIMECONTF_MIME_LATEST, web_charset: "iso-2022-jp", header_charset: "iso-2022-jp", body_charset: "iso-2022-jp", alias: None },
    MimeCpEntry { description: "Japanese (Mac)", cp: 10001, flags: F_IMP_EXP_V_VN_LAT | MIMECONTF_PRIVCONVERTER, web_charset: "x-mac-japanese", header_charset: "x-mac-japanese", body_charset: "x-mac-japanese", alias: None },
    MimeCpEntry { description: "Japanese (Shift-JIS)", cp: 932, flags: F_FULL_IE4, web_charset: "shift_jis", header_charset: "iso-2022-jp", body_charset: "iso-2022-jp", alias: Some("shift-jis") },
];

const KOREAN_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Korean", cp: 949, flags: F_FULL_WIN & !MIMECONTF_VALID, web_charset: "ks_c_5601-1987", header_charset: "ks_c_5601-1987", body_charset: "ks_c_5601-1987", alias: Some("euc-kr") },
];

const THAI_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Thai (Windows)", cp: 874, flags: MIMECONTF_IMPORT | MIMECONTF_EXPORT | MIMECONTF_MIME_LATEST, web_charset: "ibm-thai", header_charset: "ibm-thai", body_charset: "ibm-thai", alias: Some("windows-874") },
];

const TURKISH_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Turkish (DOS)", cp: 857, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm857", header_charset: "ibm857", body_charset: "ibm857", alias: None },
    MimeCpEntry { description: "IBM EBCDIC (Turkish Latin-5)", cp: 1026, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm1026", header_charset: "ibm1026", body_charset: "ibm1026", alias: None },
    MimeCpEntry { description: "Turkish (Windows)", cp: 1254, flags: F_FULL_WIN, web_charset: "windows-1254", header_charset: "windows-1254", body_charset: "windows-1254", alias: None },
    MimeCpEntry { description: "Turkish (Mac)", cp: 10081, flags: F_IMP_EXP_V_VN_LAT, web_charset: "x-mac-turkish", header_charset: "x-mac-turkish", body_charset: "x-mac-turkish", alias: None },
    MimeCpEntry { description: "Latin 3 (ISO)", cp: 28593, flags: MIMECONTF_MAILNEWS | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "iso-8859-3", header_charset: "iso-8859-3", body_charset: "iso-8859-3", alias: None },
    MimeCpEntry { description: "Turkish (ISO)", cp: 28599, flags: F_FULL_WIN, web_charset: "iso-8859-9", header_charset: "iso-8859-9", body_charset: "iso-8859-9", alias: None },
];

const VIETNAMESE_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Vietnamese (Windows)", cp: 1258, flags: MIMECONTF_MAILNEWS | MIMECONTF_BROWSER | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "windows-1258", header_charset: "windows-1258", body_charset: "windows-1258", alias: None },
];

const WESTERN_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "IBM EBCDIC (US-Canada)", cp: 37, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm037", header_charset: "ibm037", body_charset: "ibm037", alias: None },
    MimeCpEntry { description: "OEM United States", cp: 437, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm437", header_charset: "ibm437", body_charset: "ibm437", alias: None },
    MimeCpEntry { description: "IBM EBCDIC (International)", cp: 500, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm500", header_charset: "ibm500", body_charset: "ibm500", alias: None },
    MimeCpEntry { description: "Western European (DOS)", cp: 850, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm850", header_charset: "ibm850", body_charset: "ibm850", alias: None },
    MimeCpEntry { description: "Portuguese (DOS)", cp: 860, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm860", header_charset: "ibm860", body_charset: "ibm860", alias: None },
    MimeCpEntry { description: "Icelandic (DOS)", cp: 861, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm861", header_charset: "ibm861", body_charset: "ibm861", alias: None },
    MimeCpEntry { description: "French Canadian (DOS)", cp: 863, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm863", header_charset: "ibm863", body_charset: "ibm863", alias: None },
    MimeCpEntry { description: "Nordic (DOS)", cp: 865, flags: F_IMP_EXP_V_VN_LAT, web_charset: "ibm865", header_charset: "ibm865", body_charset: "ibm865", alias: None },
    MimeCpEntry { description: "Western European (Windows)", cp: 1252, flags: F_FULL_WIN, web_charset: "windows-1252", header_charset: "windows-1252", body_charset: "iso-8859-1", alias: None },
    MimeCpEntry { description: "Western European (Mac)", cp: 10000, flags: F_IMP_EXP_V_VN_LAT, web_charset: "macintosh", header_charset: "macintosh", body_charset: "macintosh", alias: None },
    MimeCpEntry { description: "Icelandic (Mac)", cp: 10079, flags: F_IMP_EXP_V_VN_LAT, web_charset: "x-mac-icelandic", header_charset: "x-mac-icelandic", body_charset: "x-mac-icelandic", alias: None },
    MimeCpEntry { description: "US-ASCII", cp: 20127, flags: MIMECONTF_MAILNEWS | MIMECONTF_IMPORT | MIMECONTF_EXPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "us-ascii", header_charset: "us-ascii", body_charset: "us-ascii", alias: Some("ascii") },
    MimeCpEntry { description: "Western European (ISO)", cp: 28591, flags: F_FULL_WIN & !MIMECONTF_MINIMAL, web_charset: "iso-8859-1", header_charset: "iso-8859-1", body_charset: "iso-8859-1", alias: Some("iso8859-1") },
    MimeCpEntry { description: "Latin 9 (ISO)", cp: 28605, flags: MIMECONTF_MAILNEWS | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "iso-8859-15", header_charset: "iso-8859-15", body_charset: "iso-8859-15", alias: None },
];

const UNICODE_CP: &[MimeCpEntry] = &[
    MimeCpEntry { description: "Unicode", cp: CP_UNICODE, flags: MIMECONTF_MINIMAL | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_BROWSER | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "unicode", header_charset: "unicode", body_charset: "unicode", alias: Some("utf-16") },
    MimeCpEntry { description: "Unicode (Big-Endian)", cp: CP_UTF16BE, flags: MIMECONTF_IMPORT | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_LATEST, web_charset: "unicodeFFFE", header_charset: "unicodeFFFE", body_charset: "unicodeFFFE", alias: Some("utf-16be") },
    MimeCpEntry { description: "Unicode (UTF-7)", cp: CP_UTF7, flags: MIMECONTF_MAILNEWS | MIMECONTF_IMPORT | MIMECONTF_SAVABLE_MAILNEWS | MIMECONTF_EXPORT | MIMECONTF_VALID | MIMECONTF_VALID_NLS | MIMECONTF_MIME_IE4 | MIMECONTF_MIME_LATEST, web_charset: "utf-7", header_charset: "utf-7", body_charset: "utf-7", alias: None },
    MimeCpEntry { description: "Unicode (UTF-8)", cp: CP_UTF8, flags: F_FULL_IE4 & !MIMECONTF_MINIMAL, web_charset: "utf-8", header_charset: "utf-8", body_charset: "utf-8", alias: Some("utf8") },
];

const MLANG_DATA: &[MlangScript] = &[
    MlangScript { description: "Arabic", family_codepage: 1256, gdi_charset: ARABIC_CHARSET, fixed_font: "Simplified Arabic Fixed", proportional_font: "Simplified Arabic", sid: SID_ARABIC, cps: ARABIC_CP },
    MlangScript { description: "Baltic", family_codepage: 1257, gdi_charset: BALTIC_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_ASCII_LATIN, cps: BALTIC_CP },
    MlangScript { description: "Chinese Simplified", family_codepage: 936, gdi_charset: GB2312_CHARSET, fixed_font: "Simsun", proportional_font: "Simsun", sid: SID_HAN, cps: CHINESE_SIMPLIFIED_CP },
    MlangScript { description: "Chinese Traditional", family_codepage: 950, gdi_charset: CHINESEBIG5_CHARSET, fixed_font: "MingLiu", proportional_font: "New MingLiu", sid: SID_BOPOMOFO, cps: CHINESE_TRADITIONAL_CP },
    MlangScript { description: "Central European", family_codepage: 1250, gdi_charset: EASTEUROPE_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_ASCII_LATIN, cps: CENTRAL_EUROPEAN_CP },
    MlangScript { description: "Cyrillic", family_codepage: 1251, gdi_charset: RUSSIAN_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_CYRILLIC, cps: CYRILLIC_CP },
    MlangScript { description: "Greek", family_codepage: 1253, gdi_charset: GREEK_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_GREEK, cps: GREEK_CP },
    MlangScript { description: "Hebrew", family_codepage: 1255, gdi_charset: HEBREW_CHARSET, fixed_font: "Miriam Fixed", proportional_font: "David", sid: SID_HEBREW, cps: HEBREW_CP },
    MlangScript { description: "Japanese", family_codepage: 932, gdi_charset: SHIFTJIS_CHARSET, fixed_font: "MS Gothic", proportional_font: "MS PGothic", sid: SID_KANA, cps: JAPANESE_CP },
    MlangScript { description: "Korean", family_codepage: 949, gdi_charset: HANGEUL_CHARSET, fixed_font: "GulimChe", proportional_font: "Gulim", sid: SID_HANGUL, cps: KOREAN_CP },
    MlangScript { description: "Thai", family_codepage: 874, gdi_charset: THAI_CHARSET, fixed_font: "Tahoma", proportional_font: "Tahoma", sid: SID_THAI, cps: THAI_CP },
    MlangScript { description: "Turkish", family_codepage: 1254, gdi_charset: TURKISH_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_ASCII_LATIN, cps: TURKISH_CP },
    MlangScript { description: "Vietnamese", family_codepage: 1258, gdi_charset: VIETNAMESE_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_ASCII_LATIN, cps: VIETNAMESE_CP },
    MlangScript { description: "Western European", family_codepage: 1252, gdi_charset: ANSI_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: SID_ASCII_LATIN, cps: WESTERN_CP },
    MlangScript { description: "Unicode", family_codepage: CP_UNICODE, gdi_charset: DEFAULT_CHARSET, fixed_font: "Courier New", proportional_font: "Arial", sid: 0, cps: UNICODE_CP },
];

// ---------------------------------------------------------------------------
// RFC 1766 <-> LCID
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/mlang/{mlang.c,tests/mlang.c}, LGPL-2.1-or-later.
// Copyright 2002 Lionel Ulmer, 2003-2004 Mike McCormack,
// 2004-2005 Dmitry Timoshkov and 2009 Detlef Riekenberg.
// ISO names were checked against nls/locale.nls, generated by
// tools/make_unicode (Copyright 2000 Alexandre Julliard).
struct Rfc1766Entry {
    lcid: u32,
    locale: std::ffi::CString,
    full_tag: String,
}

impl Rfc1766Entry {
    fn for_lcid(lcid: u32) -> Option<Self> {
        let resolved = crate::kernel32::string::resolve_lcid(lcid)?;
        if resolved.invariant {
            return Some(Self {
                lcid,
                locale: c"".to_owned(),
                full_tag: "iv".into(),
            });
        }

        // Use the Windows language and region. Apple's data locale can
        // differ (e.g. prs-AF uses fa_AF and quz-BO uses qu_BO). Script
        // subtags and sort suffixes have no RFC1766 storage in MLang.
        let locale = std::ffi::CString::new(resolved.icu_id).ok()?;
        let mut parts = resolved.bcp47.split('_').next()?.split('-');
        let language = parts.next()?;
        if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let country = parts
            .find(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
            .unwrap_or_default();
        let mut full_tag = language.to_ascii_lowercase();
        // MAX_RFC1766_NAME includes the trailing NUL. A country never
        // partially fits, e.g. kok-IN and es-419 become kok and es.
        if !country.is_empty() && language.len() + 1 + country.len() < MAX_RFC1766_NAME {
            full_tag.push('-');
            full_tag.push_str(&country.to_ascii_lowercase());
        }
        Some(Self {
            lcid,
            locale,
            full_tag,
        })
    }

    fn tag(&self, lcid: u32) -> &str {
        // GetLocaleInfo resolves default and neutral LCIDs, but MLang's
        // SUBLANGID and PRIMARYLANGID tests use the original argument.
        let sub = (lcid as u16) >> 10;
        if sub > 1 || (sub == 1 && matches!(lcid & 0x3ff, 1 | 4 | 9)) {
            &self.full_tag
        } else {
            self.full_tag.split('-').next().unwrap_or_default()
        }
    }

    fn enumerated(&self) -> bool {
        // The small set of custom-only neutrals is valid for forward
        // lookup, but has no specific LCID for IEnumRfc1766.
        matches!(self.lcid, 1 | 4 | 9 | 0x007f) || self.lcid > 0x03ff && self.lcid != 0x0460
    }

    fn info(&self, lcid: u32, language: &std::ffi::CStr) -> Option<RFC1766INFO> {
        use crate::misc::icu;

        let mut info = RFC1766INFO {
            lcid,
            wszRfc1766: [0; MAX_RFC1766_NAME],
            wszLocaleName: [0; MAX_LOCALE_NAME],
        };
        write_wbuf(&mut info.wszRfc1766, self.tag(lcid));
        if self.lcid == 0x007f {
            write_wbuf(&mut info.wszLocaleName, "Invariant Language");
            return Some(info);
        }

        let mut text = [0u16; 128];
        let mut err = 0;
        let get = if lcid as u16 >> 10 == 0 {
            icu::uloc_getDisplayLanguage
        } else {
            icu::uloc_getDisplayName
        };
        let n = unsafe {
            get(
                self.locale.as_ptr(),
                language.as_ptr(),
                text.as_mut_ptr(),
                text.len() as i32,
                &mut err,
            )
        };
        if err > 0 || !(1..text.len() as i32).contains(&n) {
            return None;
        }
        // Windows uses a capitalized language for the standalone UI
        // name (e.g. French "Anglais"). Keep ICU's full country name
        // and locale-sensitive capitalization of the initial letter.
        let mut count = n as usize;
        if char::from_u32(text[0] as u32).is_some_and(char::is_lowercase) {
            let mut first = [0u16; 8];
            let width = unsafe {
                icu::u_strToUpper(
                    first.as_mut_ptr(),
                    first.len() as i32,
                    text.as_ptr(),
                    1,
                    language.as_ptr(),
                    &mut err,
                )
            };
            if err > 0 || !(1..=first.len() as i32).contains(&width) {
                return None;
            }
            let width = width as usize;
            count = (count - 1 + width).min(MAX_LOCALE_NAME - 1);
            text.copy_within(1..1 + count - width, width);
            text[..width].copy_from_slice(&first[..width]);
        }
        count = count.min(MAX_LOCALE_NAME - 1);
        if (0xd800..=0xdbff).contains(&text[count - 1]) {
            count -= 1;
        }
        info.wszLocaleName[..count].copy_from_slice(&text[..count]);
        Some(info)
    }
}

fn rfc1766_table() -> &'static [Rfc1766Entry] {
    static TABLE: OnceLock<Vec<Rfc1766Entry>> = OnceLock::new();
    TABLE.get_or_init(|| {
        use crate::kernel32::string::{language_group_lcids, ConvertDefaultLocale};
        // Reuse the kernel's installed locale list. uloc_getAvailable omits
        // Windows LCIDs such as Konkani even when ICU can resolve them.
        // Some neutral locales map to the shared custom ID, so retain the
        // originals for forward queries, including Kashmiri (Arabic).
        let custom = (1..0x0400).filter(|&id| unsafe { ConvertDefaultLocale(id) == 0x1000 });
        let mut ids = language_group_lcids()
            .filter(|&lcid| lcid <= 0xffff)
            .chain([1, 4, 9, 0x007f, 0x0460])
            .chain(custom)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter_map(Rfc1766Entry::for_lcid).collect()
    })
}

fn rfc1766_from_lcid(lcid: u32) -> Option<&'static Rfc1766Entry> {
    use crate::kernel32::string::{language_group_lcids, ConvertDefaultLocale};
    // Strip only a recorded Windows sort suffix. Discarding arbitrary high
    // bits or sublanguage bits would silently accept many invalid LCIDs.
    if lcid > 0xffff && !language_group_lcids().any(|id| id == lcid) {
        return None;
    }
    let base = lcid & 0xffff;
    let lookup = |id| {
        let entries = rfc1766_table();
        let index = entries.binary_search_by_key(&id, |e| e.lcid).ok()?;
        entries.get(index)
    };
    lookup(base).or_else(|| {
        let specific = unsafe { ConvertDefaultLocale(base) };
        (specific != base).then(|| lookup(specific)).flatten()
    })
}

fn rfc1766_language(lang: u16) -> &'static std::ffi::CStr {
    rfc1766_from_lcid(u32::from(lang)).map_or(c"en_US", |e| e.locale.as_c_str())
}

fn lcid_from_rfc1766_str(tag: &str) -> Option<u32> {
    use crate::kernel32::string::{resolve_locale_tag, ConvertDefaultLocale};

    let mut exact: Option<&Rfc1766Entry> = None;
    let mut neutral = None;
    for entry in rfc1766_table().iter().filter(|e| e.enumerated()) {
        let canonical = entry.tag(entry.lcid);
        if canonical.eq_ignore_ascii_case(tag) {
            if tag.len() == 2 {
                return Some(entry.lcid);
            }
            // The six-character field drops scripts and some countries.
            // As in Wine's locale-name enumeration, prefer a neutral
            // language's default, then the first script name in order.
            if let Some(first) = exact {
                let language = canonical.split('-').next()?;
                let default = resolve_locale_tag(language).map(|loc| unsafe {
                    ConvertDefaultLocale(loc.lcid)
                });
                let first_key = (Some(first.lcid) != default, first.locale.as_bytes());
                let next_key = (Some(entry.lcid) != default, entry.locale.as_bytes());
                if first_key <= next_key {
                    continue;
                }
            }
            exact = Some(entry);
        } else if tag.len() == 2
            && canonical
                .split_once('-')
                .is_some_and(|(language, _)| language.eq_ignore_ascii_case(tag))
        {
            // Do not let a prefix of a three-letter language, or an
            // earlier country variant, preempt a later exact match.
            neutral.get_or_insert(entry.lcid & 0x3ff);
        }
    }
    exact.map(|e| e.lcid).or(neutral)
}

unsafe fn write_rfc1766<T: From<u8>>(lcid: u32, dest: *mut T, cap: i32) -> HRESULT {
    if dest.is_null() || cap <= 0 {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(lcid) else {
        return E_FAIL;
    };
    let tag = entry.tag(lcid).as_bytes();
    let written = (tag.len() + 1).min(cap as usize);
    if !crate::misc::icu::text_span(dest, written, true) {
        return E_INVALIDARG;
    }
    // LCMapString writes as many characters as fit. A short buffer
    // receives a prefix, without a synthesized terminator.
    for (index, ch) in tag.iter().copied().chain([0]).take(written).enumerate() {
        dest.add(index).write_unaligned(ch.into());
    }
    if written > tag.len() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe fn read_rfc1766<T: Copy + Into<u16>>(out: *mut u32, src: *const T) -> HRESULT {
    use crate::misc::icu::text_span;
    if src.is_null() || !text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let mut tag = [0u8; MAX_RFC1766_NAME];
    for i in 0..tag.len() {
        if !text_span(src, i + 1, false) {
            return E_INVALIDARG;
        }
        let unit = src.add(i).read_unaligned().into();
        if unit == 0 {
            let Some(lcid) = std::str::from_utf8(&tag[..i])
                .ok()
                .and_then(lcid_from_rfc1766_str)
            else {
                return E_FAIL;
            };
            out.write_unaligned(lcid);
            return S_OK;
        }
        if unit > 0x7f {
            return E_FAIL;
        }
        tag[i] = unit as u8;
    }
    E_FAIL
}

// ---------------------------------------------------------------------------
// Unaligned memory & string helpers
// ---------------------------------------------------------------------------

fn write_wbuf<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = unit;
    }
}

unsafe fn read_wstr_unaligned(p: *const u16) -> String {
    // No MIME or locale name in the database can reach this bound.
    let Ok(len) = crate::misc::icu::checked_terminated_len(p, MAX_MIMECP_NAME) else {
        return String::new();
    };
    if len >= MAX_MIMECP_NAME {
        return String::new();
    }
    let mut units = [0; MAX_MIMECP_NAME];
    for (index, slot) in units[..len].iter_mut().enumerate() {
        *slot = p.add(index).read_unaligned();
    }
    String::from_utf16_lossy(&units[..len])
}

unsafe fn write_wstr_n(dst: *mut u16, cap: usize, s: &str) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let mut i = 0usize;
    for u in s.encode_utf16() {
        if i + 1 >= cap {
            break;
        }
        ptr::write_unaligned(dst.add(i), u);
        i += 1;
    }
    ptr::write_unaligned(dst.add(i), 0);
}

fn fill_cp_info(script: &MlangScript, entry: &MimeCpEntry) -> MIMECPINFO {
    let mut info = MIMECPINFO {
        dwFlags: entry.flags,
        uiCodePage: entry.cp,
        uiFamilyCodePage: script.family_codepage,
        wszDescription: [0; MAX_MIMECP_NAME],
        wszWebCharset: [0; MAX_MIMECSET_NAME],
        wszHeaderCharset: [0; MAX_MIMECSET_NAME],
        wszBodyCharset: [0; MAX_MIMECSET_NAME],
        wszFixedWidthFont: [0; MAX_MIMEFACE_NAME],
        wszProportionalFont: [0; MAX_MIMEFACE_NAME],
        bGDICharset: script.gdi_charset,
    };
    write_wbuf(&mut info.wszDescription, entry.description);
    write_wbuf(&mut info.wszWebCharset, entry.web_charset);
    write_wbuf(&mut info.wszHeaderCharset, entry.header_charset);
    write_wbuf(&mut info.wszBodyCharset, entry.body_charset);
    write_wbuf(&mut info.wszFixedWidthFont, script.fixed_font);
    write_wbuf(&mut info.wszProportionalFont, script.proportional_font);
    info
}

fn find_family_codepage(cp: u32) -> Option<u32> {
    if matches!(cp, 50225 | 51949) {
        return Some(949);
    }
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.cp == cp {
                return Some(script.family_codepage);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Encoding & Japanese Detection / Conversion Engine
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/mlang/mlang.c, Japanese detection and conversion.
// Copyright 2002 Lionel Ulmer, 2003-2004 Mike McCormack,
// 2004-2005 Dmitry Timoshkov and 2009 Detlef Riekenberg.
// SPDX-License-Identifier: LGPL-2.1-or-later
//
// MLang routes all three JIS encoders through CP932, folding halfwidth
// kana into JIS X 0208. Apple's ISO-2022-JP substitutes SUB for those
// characters. Only the U+FF61..U+FF9F range should change width.
fn jis_fold_kana(input: &mut Vec<u16>) {
    const FULL: [char; 63] = [
        '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ',
        'ー', 'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ',
        'ソ', 'タ', 'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ',
        'ホ', 'マ', 'ミ', 'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ',
        'ン', '゛', '゜',
    ];
    let (mut read, mut write) = (0, 0);
    while read < input.len() {
        let unit = input[read];
        read += 1;
        input[write] = if (0xff61..=0xff9f).contains(&unit) {
            let full = FULL[(unit - 0xff61) as usize] as u16;
            let composed = match (unit, input.get(read)) {
                (0xff73, Some(0xff9e)) => Some('ヴ' as u16),
                (0xff76..=0xff84 | 0xff8a..=0xff8e, Some(0xff9e)) => Some(full + 1),
                (0xff8a..=0xff8e, Some(0xff9f)) => Some(full + 2),
                _ => None,
            };
            read += usize::from(composed.is_some());
            composed.unwrap_or(full)
        } else {
            unit
        };
        write += 1;
    }
    input.truncate(write);
}

fn jis_from_unicode(mut units: Vec<u16>, flags: DWORD) -> Option<Vec<u8>> {
    jis_fold_kana(&mut units);
    let (sjis, _) = unsafe { crate::kernel32::string::wide_to_mb(932, flags, &units, None) }.ok()?;
    let mut output = Vec::new();
    output.try_reserve_exact(sjis.len()).ok()?;
    let mut iter = sjis.into_iter();
    let mut shifted = false;
    while let Some(first) = iter.next() {
        let double = matches!(first, 0x81..=0x9f | 0xe0..=0xef);
        output.try_reserve(5).ok()?;
        if shifted != double {
            output.extend_from_slice(if double { b"\x1b$B" } else { b"\x1b(B" });
            shifted = double;
        }
        if double {
            let second = iter.next()?;
            if !matches!(second, 0x40..=0x7e | 0x80..=0xfc) {
                return None;
            }
            let base = if first <= 0x9f { 0x70 } else { 0xb0 };
            let odd = second < 0x9f;
            let row = 2 * (first - base) - u8::from(odd);
            let offset = if odd {
                31 + u8::from(second > 0x7f)
            } else {
                126
            };
            output.extend_from_slice(&[row, second - offset]);
        } else if first.is_ascii() {
            output.push(first);
        } else {
            // CP932 vendor extensions and user-defined rows are outside
            // the two-byte repertoire of the ISO-2022-JP code pages.
            return None;
        }
    }
    if shifted {
        output.try_reserve(3).ok()?;
        output.extend_from_slice(b"\x1b(B");
    }
    Some(output)
}

fn jis_to_sjis(input: &[u8], cp: u32) -> Option<Vec<u8>> {
    #[derive(Clone, Copy)]
    enum Mode {
        Roman,
        Kana,
        Kanji,
    }
    let mut mode = Mode::Roman;
    let mut output = Vec::new();
    output.try_reserve_exact(input.len()).ok()?;
    let mut iter = input.iter().copied();
    while let Some(first) = iter.next() {
        if first == 0x1b {
            mode = match iter.next()? {
                b'K' => Mode::Kanji,
                b'H' => Mode::Roman,
                b'$' => match iter.next()? {
                    b'B' | b'@' => Mode::Kanji,
                    _ => return None,
                },
                b'(' => match iter.next()? {
                    b'B' | b'J' => Mode::Roman,
                    b'I' if cp == 50221 => Mode::Kana,
                    _ => return None,
                },
                _ => return None,
            };
            continue;
        }
        if cp == 50222 && matches!(first, 0x0e | 0x0f) {
            mode = if first == 0x0e {
                Mode::Kana
            } else {
                Mode::Roman
            };
            continue;
        }
        match mode {
            Mode::Roman => output.push(first),
            Mode::Kana if (0x21..=0x5f).contains(&first) => output.push(first + 0x80),
            Mode::Kana => return None,
            Mode::Kanji => {
                let second = iter.next()?;
                if !(0x21..=0x7e).contains(&first) || !(0x21..=0x7e).contains(&second) {
                    return None;
                }
                let base = if first < 0x5f { 0x70 } else { 0xb0 };
                let offset = if first % 2 != 0 {
                    31 + u8::from(second > 0x5f)
                } else {
                    126
                };
                output.extend_from_slice(&[base + first.div_ceil(2), second + offset]);
            }
        }
    }
    Some(output)
}

fn detect_japanese_code(input: &[u8]) -> u32 {
    let mut code = 0u32;
    let mut i = 0usize;
    while (code == 0 || code == 51932) && i < input.len() {
        let c1 = input[i];
        if c1 == 0x1B {
            i += 1;
            if i >= input.len() {
                return code;
            }
            let c2 = input[i];
            if c2 == b'$' {
                i += 1;
                if i >= input.len() {
                    return code;
                }
                let c3 = input[i];
                if c3 == b'B' || c3 == b'@' {
                    code = 50220;
                }
            } else if c2 == b'K' {
                code = 50220;
            }
        } else if c1 >= 129 {
            i += 1;
            if i >= input.len() {
                return code;
            }
            let c2 = input[i];
            if (129..=159).contains(&c1) && (64..=160).contains(&c2) {
                code = 932;
            } else if (161..=254).contains(&c1) && (161..=254).contains(&c2) {
                code = 51932;
            } else if c1 == 142 && (161..=223).contains(&c2) {
                code = 51932;
            }
        }
        i += 1;
    }
    code
}

// Microsoft Learn aa740985, aa740986, aa741217, aa767873 and Code Page
// Identifiers. Wine 12.0-rc2 declares these methods in include/mlang.idl,
// but has no detector implementation. Use the installed ICU confidence
// scores and the same MIME names as GetCharsetInfo.
const MLDETECTCP_7BIT: DWORD = 1;
const MLDETECTCP_8BIT: DWORD = 2;
const MLDETECTCP_DBCS: DWORD = 4;
const MLDETECTCP_HTML: DWORD = 8;

fn detected_page(name: &str) -> Option<u32> {
    match name {
        "UTF-16LE" => Some(CP_UNICODE),
        "UTF-16BE" => Some(CP_UTF16BE),
        "EUC-KR" => Some(51949),
        "ISO-2022-KR" => Some(50225),
        "ISO-8859-8-I" => Some(38598),
        _ => MLANG_DATA
            .iter()
            .flat_map(|s| s.cps)
            .find(|entry| {
                entry.web_charset.eq_ignore_ascii_case(name)
                    || entry
                        .alias
                        .is_some_and(|alias| alias.eq_ignore_ascii_case(name))
            })
            .map(|entry| entry.cp),
    }
}

fn detected_family(cp: u32) -> u32 {
    match cp {
        20949 | 50225 | 51949 => 949,
        38598 => 1255,
        _ => find_family_codepage(cp).unwrap_or(cp),
    }
}

struct CharsetDetector(*mut c_void);

impl Drop for CharsetDetector {
    fn drop(&mut self) {
        unsafe { crate::misc::icu::ucsdet_close(self.0) }
    }
}

// MLang reports document coverage separately from confidence. Measure
// the share of letters matching a candidate language's script(s). The
// detector cannot establish a language from a BOM alone, and an unknown
// language must not be treated as a positive English match.
unsafe fn document_coverage(
    handle: *const c_void,
    language: &std::ffi::CStr,
    bytes: usize,
) -> Result<i32, HRESULT> {
    use crate::misc::icu;
    let mut scripts = [0i32; 8];
    let mut status = 0;
    let n = icu::uscript_getCode(
        language.as_ptr(),
        scripts.as_mut_ptr(),
        scripts.len() as i32,
        &mut status,
    );
    if status > 0 || n <= 0 || n as usize > scripts.len() {
        return Ok(0);
    }
    let mut text = Vec::new();
    text.try_reserve_exact(bytes).map_err(|_| E_OUTOFMEMORY)?;
    text.resize(bytes, 0u16);
    let units = icu::ucsdet_getUChars(handle, text.as_mut_ptr(), bytes as i32, &mut status);
    if status > 0 || units <= 0 || units as usize > bytes {
        return Ok(0);
    }
    text.truncate(units as usize);
    let (mut matched, mut total) = (0usize, 0usize);
    for ch in char::decode_utf16(text)
        .flatten()
        .filter(|c| c.is_alphabetic())
    {
        total += 1;
        if scripts[..n as usize]
            .iter()
            .any(|&script| icu::uscript_hasScript(ch as i32, script) != 0)
        {
            matched += 1;
        }
    }
    Ok((100 * matched).checked_div(total).unwrap_or(0) as i32)
}

unsafe fn detect_encoding_bytes(
    data: &[u8],
    flags: DWORD,
    preferred: DWORD,
    capacity: usize,
) -> Result<Vec<DetectEncodingInfo>, HRESULT> {
    use crate::misc::icu;
    use std::ffi::CStr;
    let related = |cp| preferred == 0 || detected_family(preferred) == detected_family(cp);
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let signature = match data {
        // UTF-32 code pages are managed-only. Do not mistake the
        // overlapping signature for a UTF-16 byte order mark.
        [0xff, 0xfe, 0, 0, ..] | [0, 0, 0xfe, 0xff, ..] => return Ok(Vec::new()),
        [0xef, 0xbb, 0xbf, ..] => Some(CP_UTF8),
        [0xff, 0xfe, ..] => Some(CP_UNICODE),
        [0xfe, 0xff, ..] => Some(CP_UTF16BE),
        _ if data.is_ascii() && !data.contains(&0) && !data.contains(&0x1b) => Some(CP_USASCII),
        _ => None,
    };
    if let Some(cp) = signature {
        return Ok(related(cp)
            .then_some(DetectEncodingInfo {
                nLangID: 0,
                nCodePage: cp,
                nDocPercent: 0,
                nConfidence: 100,
            })
            .into_iter()
            .collect());
    }

    let mut status = 0;
    let raw = icu::ucsdet_open(&mut status);
    if raw.is_null() || status > 0 {
        return Err(E_FAIL);
    }
    let detector = CharsetDetector(raw);
    if flags & MLDETECTCP_HTML != 0 {
        icu::ucsdet_enableInputFilter(detector.0, 1);
    }
    icu::ucsdet_setText(
        detector.0,
        data.as_ptr().cast(),
        data.len() as i32,
        &mut status,
    );
    let mut found = 0;
    let handles = icu::ucsdet_detectAll(detector.0, &mut found, &mut status);
    if status == icu::U_MEMORY_ALLOCATION_ERROR {
        return Err(E_OUTOFMEMORY);
    }
    if status == icu::U_INVALID_CHAR_FOUND {
        return Ok(Vec::new());
    }
    if status > 0 {
        return Err(E_FAIL);
    }
    if handles.is_null() || found <= 0 {
        return Ok(Vec::new());
    }

    let mut candidates = Vec::new();
    for i in 0..found as usize {
        let handle = handles.add(i).read_unaligned();
        let name = icu::ucsdet_getName(handle, &mut status);
        if name.is_null() || status > 0 {
            return Err(E_FAIL);
        }
        let Some(cp) = CStr::from_ptr(name).to_str().ok().and_then(detected_page) else {
            continue;
        };
        if related(cp) && !candidates.iter().any(|&(seen, _)| seen == cp) {
            candidates.push((cp, handle));
        }
    }
    // Source type bits are hints. Prefer matching candidates and retain
    // the detector's ordering and measured confidence within each class.
    candidates.sort_by_key(|&(cp, _)| {
        let kind = match cp {
            50220..=50222 | 50225 | CP_USASCII | CP_UTF7 => MLDETECTCP_7BIT,
            _ if matches!(detected_family(cp), 932 | 936 | 949 | 950) => MLDETECTCP_DBCS,
            _ => MLDETECTCP_8BIT,
        };
        flags & kind == 0
    });
    let mut results = Vec::new();
    for (cp, handle) in candidates.into_iter().take(capacity) {
        let confidence = icu::ucsdet_getConfidence(handle, &mut status);
        let lang = icu::ucsdet_getLanguage(handle, &mut status);
        if status > 0 {
            return Err(E_FAIL);
        }
        let language = if lang.is_null() {
            c""
        } else {
            CStr::from_ptr(lang)
        };
        let language = match (language.is_empty(), cp) {
            (true, 50220..=50222) => c"ja",
            (true, 50225) => c"ko",
            _ => language,
        };
        let primary = language
            .to_str()
            .ok()
            .filter(|s| !s.is_empty())
            .and_then(crate::kernel32::string::resolve_locale_tag)
            .map_or(0, |locale| locale.lcid & 0x3ff);
        let coverage = if primary == 0 {
            0
        } else {
            document_coverage(handle, language, data.len())?
        };
        results.push(DetectEncodingInfo {
            nLangID: primary,
            nCodePage: cp,
            nDocPercent: coverage,
            nConfidence: confidence,
        });
    }
    Ok(results)
}

unsafe fn detection_capacity(
    flags: DWORD,
    output: *mut DetectEncodingInfo,
    count: *mut i32,
) -> Result<usize, HRESULT> {
    use crate::misc::icu::text_span;
    if flags & !0x1f != 0 || !text_span(output, 1, true) || !text_span(count, 1, true) {
        return Err(E_INVALIDARG);
    }
    let n = count.read_unaligned();
    if n <= 0 {
        Err(E_INVALIDARG)
    } else {
        Ok(n as usize)
    }
}

unsafe fn publish_detection(
    detection: Result<Vec<DetectEncodingInfo>, HRESULT>,
    output: *mut DetectEncodingInfo,
    count: *mut i32,
) -> HRESULT {
    use crate::misc::icu::text_span;
    let results = match detection {
        Ok(results) => results,
        Err(hr) => return hr,
    };
    if !text_span(output, results.len(), true) || !text_span(count, 1, true) {
        return E_INVALIDARG;
    }
    for (index, result) in results.iter().enumerate() {
        output.add(index).write_unaligned(*result);
    }
    count.write_unaligned(results.len() as i32);
    if results.is_empty() {
        S_FALSE
    } else {
        S_OK
    }
}

// ---------------------------------------------------------------------------
// Guest IStream helper (never passes raw host fn pointers to call_guest*)
// ---------------------------------------------------------------------------

// IStream methods have INTEGER-class Win64 arguments, including the
// by-value LARGE_INTEGER in Seek. Do not call a guest vtable as host code.
unsafe fn istream_method(stream: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    use crate::misc::icu::{text_span, valid_callback};
    let object = stream.cast::<*const usize>();
    if !text_span(object, 1, false) {
        return Err(E_INVALIDARG);
    }
    let vtbl = object.read_unaligned();
    if !text_span(vtbl, slot + 1, false) {
        return Err(E_INVALIDARG);
    }
    let method = vtbl.add(slot).read_unaligned();
    valid_callback(method).then_some(method).ok_or(E_FAIL)
}

unsafe fn read_stream_bytes(stream: *mut c_void, size: Option<usize>) -> Result<Vec<u8>, HRESULT> {
    const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
    const STREAM_LIMIT: usize = 64 * 1024 * 1024;
    let read = istream_method(stream, 3)?;
    if size.is_some_and(|n| n > STREAM_LIMIT) {
        return Err(E_INVALIDARG);
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let requested = size.map_or(chunk.len(), |n| (n - bytes.len()).min(chunk.len()));
        if requested == 0 {
            break;
        }
        let mut actual = 0u32;
        let hr = crate::call_guest8(
            read,
            stream as u64,
            chunk.as_mut_ptr() as u64,
            requested as u64,
            ptr::addr_of_mut!(actual) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let actual = actual as usize;
        if actual > requested {
            return Err(STG_E_READFAULT);
        }
        if actual > STREAM_LIMIT - bytes.len() {
            return Err(E_INVALIDARG);
        }
        bytes.try_reserve(actual).map_err(|_| E_OUTOFMEMORY)?;
        bytes.extend_from_slice(&chunk[..actual]);
        if actual == 0 || hr == S_FALSE {
            break;
        }
    }
    Ok(bytes)
}

unsafe fn read_all_istream(stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    // ConvertStringInIStream requests STATFLAG_NONAME and consumes input.
    let stat = istream_method(stream, 12)?;
    let mut info = std::mem::zeroed::<StatStg>();
    let hr = crate::call_guest8(
        stat,
        stream as u64,
        ptr::addr_of_mut!(info) as u64,
        1,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    read_stream_bytes(stream, Some(info.cb_size as usize))
}

unsafe fn probe_istream(stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    // The detection stream in Wine's mlang test implements only Read
    // and Seek. Preserve the original byte position on read errors too.
    let seek = istream_method(stream, 5)?;
    let mut position = 0u64;
    let hr = crate::call_guest8(
        seek,
        stream as u64,
        0,
        1,
        ptr::addr_of_mut!(position) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if position > i64::MAX as u64 {
        return Err(E_INVALIDARG);
    }
    let result = read_stream_bytes(stream, None);
    let hr = crate::call_guest8(seek, stream as u64, position, 0, 0, 0, 0, 0, 0) as HRESULT;
    match result {
        Err(error) => Err(error),
        Ok(_) if hr < 0 => Err(hr),
        Ok(bytes) => Ok(bytes),
    }
}

unsafe fn write_all_istream(stream: *mut c_void, data: &[u8]) -> HRESULT {
    const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;
    let write = match istream_method(stream, 4) {
        Ok(method) => method,
        Err(hr) => return hr,
    };
    let mut remaining = data;
    while !remaining.is_empty() {
        let mut actual = 0u32;
        let hr = crate::call_guest8(
            write,
            stream as u64,
            remaining.as_ptr() as u64,
            remaining.len() as u64,
            ptr::addr_of_mut!(actual) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return hr;
        }
        if actual == 0 || actual as usize > remaining.len() {
            return STG_E_WRITEFAULT;
        }
        remaining = &remaining[actual as usize..];
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported Flat APIs (mlang.spec ordinals 110..114, 120..123 + named)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn IsConvertINetStringAvailable(
    dwSrcEncoding: DWORD,
    dwDstEncoding: DWORD,
) -> HRESULT {
    let Some(src_fam) = find_family_codepage(dwSrcEncoding) else {
        return S_FALSE;
    };
    let Some(dst_fam) = find_family_codepage(dwDstEncoding) else {
        return S_FALSE;
    };
    if src_fam == dst_fam || src_fam == CP_UNICODE || dst_fam == CP_UNICODE {
        for cp in [dwSrcEncoding, dwDstEncoding] {
            if mime_converter_name(cp).is_some() && MimeConverter::open(cp).is_err() {
                return S_FALSE;
            }
        }
        return S_OK;
    }
    // IsConvertINetStringAvailable tests family compatibility rather
    // than the indirect UTF-16 conversion path in ConvertINetString.
    S_FALSE
}

// Wine 12.0-rc2 dlls/mlang/mlang.c MIME database and Microsoft Learn
// Code Page Identifiers. These MIME encodings have no pinned Windows
// NLS table here. Use named ICU converters only for the verified set.
// Preserve CP936/949, 20932 and 20949's distinct Windows DBCS mappings.
fn mime_converter_name(cp: u32) -> Option<&'static std::ffi::CStr> {
    match cp {
        424 => Some(c"ibm-424"),
        856 => Some(c"ibm-856"),
        1006 => Some(c"ibm-1006"),
        20936 => Some(c"GB2312"),
        50225 => Some(c"ISO-2022-KR"),
        51949 => Some(c"EUC-KR"),
        52936 => Some(c"HZ-GB-2312"),
        54936 => Some(c"windows-54936"),
        _ => None,
    }
}

struct MimeConverter(*mut c_void);

impl Drop for MimeConverter {
    fn drop(&mut self) {
        unsafe { crate::misc::icu::ucnv_close(self.0) };
    }
}

impl MimeConverter {
    fn open(cp: u32) -> Result<Self, HRESULT> {
        use crate::misc::icu;
        let name = mime_converter_name(cp).ok_or(E_FAIL)?;
        let mut status = 0;
        let converter = unsafe { icu::ucnv_open(name.as_ptr(), &mut status) };
        if converter.is_null() {
            return Err(if status == icu::U_MEMORY_ALLOCATION_ERROR {
                E_OUTOFMEMORY
            } else {
                E_FAIL
            });
        }
        let handle = Self(converter);
        // Use the page's encoding of '?', e.g. 0x6f on EBCDIC 424.
        // Suppress approximation when checking representability.
        unsafe {
            icu::ucnv_setFallback(converter, 0);
            icu::ucnv_setSubstString(converter, &0x3fu16, 1, &mut status);
        }
        if status > 0 {
            return Err(E_FAIL);
        }
        Ok(handle)
    }

    // Stage output because ICU may append a terminator after the result.
    // ConvertINet returns counted bytes or code units, with no such write.
    fn convert<T: Copy + Default>(
        mut run: impl FnMut(*mut T, i32, *mut i32) -> i32,
    ) -> Result<Vec<T>, HRESULT> {
        use crate::misc::icu;
        let mut status = 0;
        let size = run(ptr::null_mut(), 0, &mut status);
        if status == icu::U_MEMORY_ALLOCATION_ERROR {
            return Err(E_OUTOFMEMORY);
        }
        if size < 0 || (status > 0 && status != icu::U_BUFFER_OVERFLOW_ERROR) {
            return Err(E_FAIL);
        }
        let mut output = Vec::new();
        if size != 0 {
            output
                .try_reserve_exact(size as usize)
                .map_err(|_| E_OUTOFMEMORY)?;
            output.resize(size as usize, T::default());
            status = 0;
            if run(output.as_mut_ptr(), size, &mut status) != size || status > 0 {
                return Err(E_FAIL);
            }
        }
        Ok(output)
    }

    fn encode(&self, text: &[u16]) -> Result<Vec<u8>, HRESULT> {
        let len = i32::try_from(text.len()).map_err(|_| E_FAIL)?;
        Self::convert(|p: *mut u8, n, status| unsafe {
            crate::misc::icu::ucnv_fromUChars(self.0, p.cast(), n, text.as_ptr(), len, status)
        })
    }

    fn decode(&self, input: &[u8]) -> Result<Vec<u16>, HRESULT> {
        let len = i32::try_from(input.len()).map_err(|_| E_FAIL)?;
        Self::convert(|p, n, status| unsafe {
            crate::misc::icu::ucnv_toUChars(self.0, p, n, input.as_ptr().cast(), len, status)
        })
    }

    fn roundtrips(&self, text: &[u16]) -> Result<bool, HRESULT> {
        Ok(self.decode(&self.encode(text)?)? == text)
    }
}

// MLang counts do not include an implicit terminator. Explicit lengths
// preserve embedded NULs. Wine 12.0-rc2 dlls/mlang/mlang.c delegates the
// common paths to the Windows NLS converters, including CP_UTF7's atomic
// final sextet and dash on a short destination.
unsafe fn inet_counts_valid(source: *mut i32, dest: *mut i32) -> bool {
    use crate::misc::icu::text_span;
    (source.is_null() || text_span(source, 1, true)) && (dest.is_null() || text_span(dest, 1, true))
}

// The UTF-16 code pages are raw byte streams and have no Windows
// MultiByteToWideChar tables. Copy through byte pointers for the unaligned,
// possibly overlapping source and destination, then swap whole units.
unsafe fn copy_utf16_stream(src: *const u8, dst: *mut u8, bytes: usize, swap: bool) {
    ptr::copy(src, dst, bytes);
    if swap {
        for i in (0..bytes).step_by(2) {
            ptr::swap(dst.add(i), dst.add(i + 1));
        }
    }
}

pub unsafe extern "win64" fn ConvertINetMultiByteToUnicode(
    _pdwMode: *mut DWORD,
    dwEncoding: DWORD,
    pSrcStr: LPCSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPWSTR,
    pcDstSize: *mut i32,
) -> HRESULT {
    use crate::misc::icu::{checked_text_len, text_span};
    if pcDstSize.is_null() || !inet_counts_valid(pcSrcSize, pcDstSize) {
        return E_FAIL;
    }
    let requested = if pcSrcSize.is_null() {
        -1
    } else {
        pcSrcSize.read_unaligned()
    };
    let cap = if pDstStr.is_null() {
        0
    } else {
        pcDstSize.read_unaligned()
    };
    pcDstSize.write_unaligned(0);
    if requested == 0 {
        return S_OK;
    }
    if pSrcStr.is_null() || cap < 0 || !text_span(pDstStr, cap as usize, true) {
        return E_FAIL;
    }

    let raw = matches!(dwEncoding, CP_UNICODE | CP_UTF16BE);
    let count = if raw && requested == -1 {
        checked_text_len(pSrcStr.cast::<u16>(), -1).map(|units| units * 2)
    } else {
        checked_text_len(pSrcStr, requested)
    };
    let Some(len) = count.ok().and_then(|n| i32::try_from(n).ok()) else {
        return E_FAIL;
    };
    if !pcSrcSize.is_null() {
        pcSrcSize.write_unaligned(len);
    }
    if len == 0 {
        return E_FAIL;
    }

    let size = if raw {
        if len % 2 != 0 {
            return E_FAIL;
        }
        let units = len / 2;
        if cap > 0 {
            let bytes = units.min(cap) as usize * 2;
            copy_utf16_stream(pSrcStr, pDstStr.cast(), bytes, dwEncoding == CP_UTF16BE);
            if units > cap {
                return E_FAIL;
            }
        }
        units
    } else {
        let mut cp = dwEncoding;
        if cp == 50932 {
            let input = std::slice::from_raw_parts(pSrcStr, len as usize);
            // Zero means CP_ACP, just as in ConvertUnknownJapaneseToUnicode.
            cp = detect_japanese_code(input);
        }
        if cp == 51932 {
            cp = 20932;
        }
        if mime_converter_name(cp).is_some() {
            let input = std::slice::from_raw_parts(pSrcStr, len as usize);
            let decoded = match MimeConverter::open(cp).and_then(|cnv| cnv.decode(input)) {
                Ok(units) => units,
                Err(hr) => return hr,
            };
            if cap > 0 {
                if decoded.len() > cap as usize {
                    return E_FAIL;
                }
                ptr::copy_nonoverlapping(
                    decoded.as_ptr().cast::<u8>(),
                    pDstStr.cast::<u8>(),
                    decoded.len() * 2,
                );
            }
            decoded.len() as i32
        } else if matches!(cp, 50220..=50222) {
            let input = std::slice::from_raw_parts(pSrcStr, len as usize);
            let Some(sjis) = jis_to_sjis(input, cp) else {
                return E_FAIL;
            };
            crate::kernel32::string::MultiByteToWideChar(
                932, 0, sjis.as_ptr(), sjis.len() as i32, pDstStr, cap,
            )
        } else {
            crate::kernel32::string::MultiByteToWideChar(cp, 0, pSrcStr, len, pDstStr, cap)
        }
    };
    pcDstSize.write_unaligned(size);
    if size == 0 {
        E_FAIL
    } else {
        S_OK
    }
}

// HTML 4 entity names for MLCONVCHARF_NAME_ENTITIZE. Code/name pairs
// adapted from html40EntitiesTable in Wine 12.0-rc2 libs/xml2/HTMLparser.c.
// The libxml2 notice in libs/xml2/COPYING applies to this table.
/*
Except where otherwise noted in the source code (e.g. the files hash.c,
list.c and the trio files, which are covered by a similar licence but
with different Copyright notices) all the files are:

 Copyright (C) 1998-2012 Daniel Veillard.  All Rights Reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is fur-
nished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FIT-
NESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
*/
#[rustfmt::skip]
const HTML_ENTITY_NAMES: &[(u16, &str)] = &[
    (34, "quot"), (38, "amp"), (39, "apos"), (60, "lt"), (62, "gt"), (160, "nbsp"), (161, "iexcl"),
    (162, "cent"), (163, "pound"), (164, "curren"), (165, "yen"), (166, "brvbar"), (167, "sect"),
    (168, "uml"), (169, "copy"), (170, "ordf"), (171, "laquo"), (172, "not"), (173, "shy"), (174, "reg"),
    (175, "macr"), (176, "deg"), (177, "plusmn"), (178, "sup2"), (179, "sup3"), (180, "acute"),
    (181, "micro"), (182, "para"), (183, "middot"), (184, "cedil"), (185, "sup1"), (186, "ordm"),
    (187, "raquo"), (188, "frac14"), (189, "frac12"), (190, "frac34"), (191, "iquest"), (192, "Agrave"),
    (193, "Aacute"), (194, "Acirc"), (195, "Atilde"), (196, "Auml"), (197, "Aring"), (198, "AElig"),
    (199, "Ccedil"), (200, "Egrave"), (201, "Eacute"), (202, "Ecirc"), (203, "Euml"), (204, "Igrave"),
    (205, "Iacute"), (206, "Icirc"), (207, "Iuml"), (208, "ETH"), (209, "Ntilde"), (210, "Ograve"),
    (211, "Oacute"), (212, "Ocirc"), (213, "Otilde"), (214, "Ouml"), (215, "times"), (216, "Oslash"),
    (217, "Ugrave"), (218, "Uacute"), (219, "Ucirc"), (220, "Uuml"), (221, "Yacute"), (222, "THORN"),
    (223, "szlig"), (224, "agrave"), (225, "aacute"), (226, "acirc"), (227, "atilde"), (228, "auml"),
    (229, "aring"), (230, "aelig"), (231, "ccedil"), (232, "egrave"), (233, "eacute"), (234, "ecirc"),
    (235, "euml"), (236, "igrave"), (237, "iacute"), (238, "icirc"), (239, "iuml"), (240, "eth"),
    (241, "ntilde"), (242, "ograve"), (243, "oacute"), (244, "ocirc"), (245, "otilde"), (246, "ouml"),
    (247, "divide"), (248, "oslash"), (249, "ugrave"), (250, "uacute"), (251, "ucirc"), (252, "uuml"),
    (253, "yacute"), (254, "thorn"), (255, "yuml"), (338, "OElig"), (339, "oelig"), (352, "Scaron"),
    (353, "scaron"), (376, "Yuml"), (402, "fnof"), (710, "circ"), (732, "tilde"), (913, "Alpha"),
    (914, "Beta"), (915, "Gamma"), (916, "Delta"), (917, "Epsilon"), (918, "Zeta"), (919, "Eta"),
    (920, "Theta"), (921, "Iota"), (922, "Kappa"), (923, "Lambda"), (924, "Mu"), (925, "Nu"), (926, "Xi"),
    (927, "Omicron"), (928, "Pi"), (929, "Rho"), (931, "Sigma"), (932, "Tau"), (933, "Upsilon"),
    (934, "Phi"), (935, "Chi"), (936, "Psi"), (937, "Omega"), (945, "alpha"), (946, "beta"), (947, "gamma"),
    (948, "delta"), (949, "epsilon"), (950, "zeta"), (951, "eta"), (952, "theta"), (953, "iota"),
    (954, "kappa"), (955, "lambda"), (956, "mu"), (957, "nu"), (958, "xi"), (959, "omicron"), (960, "pi"),
    (961, "rho"), (962, "sigmaf"), (963, "sigma"), (964, "tau"), (965, "upsilon"), (966, "phi"),
    (967, "chi"), (968, "psi"), (969, "omega"), (977, "thetasym"), (978, "upsih"), (982, "piv"),
    (8194, "ensp"), (8195, "emsp"), (8201, "thinsp"), (8204, "zwnj"), (8205, "zwj"), (8206, "lrm"),
    (8207, "rlm"), (8211, "ndash"), (8212, "mdash"), (8216, "lsquo"), (8217, "rsquo"), (8218, "sbquo"),
    (8220, "ldquo"), (8221, "rdquo"), (8222, "bdquo"), (8224, "dagger"), (8225, "Dagger"), (8226, "bull"),
    (8230, "hellip"), (8240, "permil"), (8242, "prime"), (8243, "Prime"), (8249, "lsaquo"),
    (8250, "rsaquo"), (8254, "oline"), (8260, "frasl"), (8364, "euro"), (8465, "image"), (8472, "weierp"),
    (8476, "real"), (8482, "trade"), (8501, "alefsym"), (8592, "larr"), (8593, "uarr"), (8594, "rarr"),
    (8595, "darr"), (8596, "harr"), (8629, "crarr"), (8656, "lArr"), (8657, "uArr"), (8658, "rArr"),
    (8659, "dArr"), (8660, "hArr"), (8704, "forall"), (8706, "part"), (8707, "exist"), (8709, "empty"),
    (8711, "nabla"), (8712, "isin"), (8713, "notin"), (8715, "ni"), (8719, "prod"), (8721, "sum"),
    (8722, "minus"), (8727, "lowast"), (8730, "radic"), (8733, "prop"), (8734, "infin"), (8736, "ang"),
    (8743, "and"), (8744, "or"), (8745, "cap"), (8746, "cup"), (8747, "int"), (8756, "there4"),
    (8764, "sim"), (8773, "cong"), (8776, "asymp"), (8800, "ne"), (8801, "equiv"), (8804, "le"),
    (8805, "ge"), (8834, "sub"), (8835, "sup"), (8836, "nsub"), (8838, "sube"), (8839, "supe"),
    (8853, "oplus"), (8855, "otimes"), (8869, "perp"), (8901, "sdot"), (8968, "lceil"), (8969, "rceil"),
    (8970, "lfloor"), (8971, "rfloor"), (9001, "lang"), (9002, "rang"), (9674, "loz"), (9824, "spades"),
    (9827, "clubs"), (9829, "hearts"), (9830, "diams"),
];

fn html_entity_name(ch: char) -> Option<&'static str> {
    let value = u16::try_from(u32::from(ch)).ok()?;
    let index = HTML_ENTITY_NAMES.binary_search_by_key(&value, |pair| pair.0).ok()?;
    Some(HTML_ENTITY_NAMES[index].1)
}

// Microsoft Learn MLCONVCHAR and IMultiLanguage2, aa741212,
// aa740782, aa740783 and aa740982. The replacement string applies to
// Unicode-to-multibyte conversion only.
const MLCONVCHARF_AUTODETECT: DWORD = 1;
const MLCONVCHARF_NCR_ENTITIZE: DWORD = 2;
const MLCONVCHARF_NAME_ENTITIZE: DWORD = 4;
const MLCONVCHARF_USEDEFCHAR: DWORD = 8;
const MLCONVCHARF_NOBESTFITCHARS: DWORD = 16;
const MLCONVCHARF_DETECTJPN: DWORD = 32;
const WC_NO_BEST_FIT_CHARS: DWORD = 0x0400;

#[derive(Clone, Copy, Default)]
struct EncodeOptions {
    flags: DWORD,
    fallback: *const u16,
}

impl EncodeOptions {
    fn nls_flags(self, cp: u32) -> u32 {
        if !matches!(cp, CP_UTF7 | CP_UTF8 | CP_UNICODE | CP_UTF16BE)
            && self.flags
                & (MLCONVCHARF_NOBESTFITCHARS
                    | MLCONVCHARF_NAME_ENTITIZE
                    | MLCONVCHARF_NCR_ENTITIZE)
                != 0
        {
            WC_NO_BEST_FIT_CHARS
        } else {
            0
        }
    }

    // Replace whole Unicode scalars before encoding. In particular, a
    // surrogate pair needs one entity, and a replacement containing an
    // unmappable character must not recursively expand itself.
    unsafe fn prepare(
        self,
        cp: u32,
        source: *const u16,
        len: usize,
    ) -> Result<Option<Vec<u16>>, HRESULT> {
        use crate::misc::icu::checked_wide_input;
        let custom = self.flags & MLCONVCHARF_USEDEFCHAR != 0 && !self.fallback.is_null();
        if matches!(cp, CP_UNICODE | CP_UTF16BE | CP_UTF7 | CP_UTF8)
            || (!custom && self.flags & (MLCONVCHARF_NCR_ENTITIZE | MLCONVCHARF_NAME_ENTITIZE) == 0)
        {
            return Ok(None);
        }
        let converter = mime_converter_name(cp)
            .map(|_| MimeConverter::open(cp))
            .transpose()?;
        let codepage = match cp {
            50220..=50222 => 932,
            51932 => 20932,
            value => value,
        };
        let fallback = if custom {
            Some(checked_wide_input(self.fallback, -1).map_err(|_| E_INVALIDARG)?)
        } else {
            None
        };
        let input = checked_wide_input(source, len as i32).map_err(|_| E_FAIL)?;
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
        let mut supported = std::collections::HashMap::new();
        for scalar in char::decode_utf16(input) {
            let ch = scalar.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut pair = [0u16; 2];
            let units = ch.encode_utf16(&mut pair);
            let maps = match (supported.get(&ch), converter.as_ref()) {
                (Some(&cached), _) => cached,
                (None, Some(converter)) => {
                    let maps = converter.roundtrips(units)?;
                    supported.insert(ch, maps);
                    maps
                }
                (None, None) => {
                    let (bytes, substituted) = crate::kernel32::string::wide_to_mb(
                        codepage,
                        self.nls_flags(cp),
                        units,
                        None,
                    )
                    .map_err(|_| E_FAIL)?;
                    let vendor =
                        matches!(cp, 50220..=50222) && bytes.len() == 2 && bytes[0] >= 0xf0;
                    let maps = !substituted && !vendor;
                    supported.insert(ch, maps);
                    maps
                }
            };
            if maps {
                out.try_reserve(units.len()).map_err(|_| E_OUTOFMEMORY)?;
                out.extend_from_slice(units);
            } else if let Some(replacement) = &fallback {
                out.try_reserve(replacement.len())
                    .map_err(|_| E_OUTOFMEMORY)?;
                out.extend_from_slice(replacement);
            } else {
                let named = if self.flags & MLCONVCHARF_NAME_ENTITIZE != 0 {
                    html_entity_name(ch)
                } else {
                    None
                };
                let entity = match named {
                    Some(name) => format!("&{name};"),
                    None => format!("&#{};", u32::from(ch)),
                };
                out.try_reserve(entity.len()).map_err(|_| E_OUTOFMEMORY)?;
                out.extend(entity.encode_utf16());
            }
            if out.len() > i32::MAX as usize {
                return Err(E_FAIL);
            }
        }
        Ok(Some(out))
    }
}

pub unsafe extern "win64" fn ConvertINetUnicodeToMultiByte(
    _pdwMode: *mut DWORD,
    dwEncoding: DWORD,
    pSrcStr: LPCWSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPSTR,
    pcDstSize: *mut i32,
) -> HRESULT {
    encode_inet(dwEncoding, pSrcStr, pcSrcSize, pDstStr, pcDstSize, EncodeOptions::default())
}

unsafe fn encode_inet(
    dwEncoding: DWORD,
    pSrcStr: LPCWSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPSTR,
    pcDstSize: *mut i32,
    options: EncodeOptions,
) -> HRESULT {
    use crate::misc::icu::{checked_text_len, text_span};
    if pcDstSize.is_null() {
        return S_OK;
    }
    if !inet_counts_valid(pcSrcSize, pcDstSize) {
        return E_FAIL;
    }
    let requested = if pcSrcSize.is_null() {
        -1
    } else {
        pcSrcSize.read_unaligned()
    };
    let cap = if pDstStr.is_null() {
        0
    } else {
        pcDstSize.read_unaligned()
    };
    pcDstSize.write_unaligned(0);
    if pSrcStr.is_null() || requested == 0 {
        return S_OK;
    }

    let fail = || {
        if !pcSrcSize.is_null() {
            pcSrcSize.write_unaligned(0);
        }
        E_FAIL
    };
    if cap < 0 || !text_span(pDstStr, cap as usize, true) {
        return fail();
    }
    let Ok(len) = checked_text_len(pSrcStr, requested) else {
        return fail();
    };
    if len == 0 {
        return fail();
    }
    let consumed = len as i32;
    let replacement = match options.prepare(dwEncoding, pSrcStr, len) {
        Ok(prepared) => prepared,
        Err(hr) => {
            fail();
            return hr;
        }
    };
    let (pSrcStr, len) = match &replacement {
        Some(text) => (text.as_ptr(), text.len()),
        None => (pSrcStr, len),
    };
    let size = if len == 0 {
        0
    } else if matches!(dwEncoding, CP_UNICODE | CP_UTF16BE) {
        let Ok(bytes) = i32::try_from(len * 2) else {
            return fail();
        };
        if cap > 0 {
            let copied = bytes.min(cap) as usize & !1;
            copy_utf16_stream(pSrcStr.cast(), pDstStr, copied, dwEncoding == CP_UTF16BE);
            if bytes > cap {
                return fail();
            }
        }
        bytes
    } else if mime_converter_name(dwEncoding).is_some() {
        let Ok(input) = crate::misc::icu::checked_wide_input(pSrcStr, len as i32) else {
            return fail();
        };
        let encoded = match MimeConverter::open(dwEncoding).and_then(|cnv| cnv.encode(&input)) {
            Ok(bytes) => bytes,
            Err(hr) => {
                fail();
                return hr;
            }
        };
        if cap > 0 {
            if encoded.len() > cap as usize {
                return fail();
            }
            ptr::copy_nonoverlapping(encoded.as_ptr(), pDstStr, encoded.len());
        }
        encoded.len() as i32
    } else if matches!(dwEncoding, 50220..=50222) {
        let Ok(input) = crate::misc::icu::checked_wide_input(pSrcStr, len as i32) else {
            return fail();
        };
        let Some(jis) = jis_from_unicode(input, options.nls_flags(dwEncoding)) else {
            return fail();
        };
        let Ok(required) = i32::try_from(jis.len()) else {
            return fail();
        };
        // ConvertJapaneseUnicodeToJIS publishes complete escape sequences
        // only. A short destination receives no fragment and the caller
        // gets the full size, as on the explicit sizing path.
        if required > 0 && cap >= required {
            ptr::copy_nonoverlapping(jis.as_ptr(), pDstStr, jis.len());
        }
        required
    } else {
        let cp = if dwEncoding == 51932 {
            20932
        } else {
            dwEncoding
        };
        crate::kernel32::string::WideCharToMultiByte(
            cp,
            options.nls_flags(cp),
            pSrcStr,
            len as i32,
            pDstStr,
            cap,
            ptr::null(),
            ptr::null_mut(),
        )
    };
    if size == 0 && len > 0 {
        return fail();
    }
    if !pcSrcSize.is_null() {
        pcSrcSize.write_unaligned(consumed);
    }
    pcDstSize.write_unaligned(size);
    S_OK
}

pub unsafe extern "win64" fn ConvertINetString(
    pdwMode: *mut DWORD,
    dwSrcEncoding: DWORD,
    dwDstEncoding: DWORD,
    pSrcStr: LPCSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPSTR,
    pcDstSize: *mut i32,
) -> HRESULT {
    convert_inet(
        pdwMode, dwSrcEncoding, dwDstEncoding, pSrcStr, pcSrcSize, pDstStr, pcDstSize,
        EncodeOptions::default(),
    )
}

unsafe fn convert_inet(
    pdwMode: *mut DWORD,
    dwSrcEncoding: DWORD,
    dwDstEncoding: DWORD,
    pSrcStr: LPCSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPSTR,
    pcDstSize: *mut i32,
    options: EncodeOptions,
) -> HRESULT {
    if !inet_counts_valid(pcSrcSize, pcDstSize) {
        return E_FAIL;
    }
    if dwSrcEncoding == CP_UNICODE {
        // Explicit sizes are bytes. Wine uses a temporary WCHAR count in
        // this case, leaving the original source count unchanged. A -1
        // query is passed on and receives the scanned WCHAR count.
        let mut units;
        let count = if pcSrcSize.is_null() || pcSrcSize.read_unaligned() == -1 {
            pcSrcSize
        } else {
            let bytes = pcSrcSize.read_unaligned();
            if bytes < 0 || bytes % 2 != 0 {
                if !pcDstSize.is_null() {
                    pcDstSize.write_unaligned(0);
                }
                return E_FAIL;
            }
            units = bytes / 2;
            &mut units
        };
        return encode_inet(dwDstEncoding, pSrcStr.cast(), count, pDstStr, pcDstSize, options);
    }
    if dwDstEncoding == CP_UNICODE {
        if pcDstSize.is_null() {
            return E_FAIL;
        }
        let cap = if pDstStr.is_null() {
            0
        } else {
            pcDstSize.read_unaligned()
        };
        pcDstSize.write_unaligned(0);
        if cap < 0 {
            return E_FAIL;
        }
        let mut units = cap / 2;
        let hr = ConvertINetMultiByteToUnicode(
            pdwMode,
            dwSrcEncoding,
            pSrcStr,
            pcSrcSize,
            pDstStr.cast(),
            &mut units,
        );
        // Never treat a nonzero, sub-WCHAR byte capacity as a successful
        // size query or round up into the caller's guard byte.
        let Some(bytes) = units.checked_mul(2) else {
            return E_FAIL;
        };
        if cap > 0 && bytes > cap {
            return E_FAIL;
        }
        pcDstSize.write_unaligned(bytes);
        return hr;
    }

    let mut wlen = 0i32;
    let hr = ConvertINetMultiByteToUnicode(
        pdwMode,
        dwSrcEncoding,
        pSrcStr,
        pcSrcSize,
        ptr::null_mut(),
        &mut wlen,
    );
    if hr != S_OK {
        return hr;
    }
    if wlen <= 0 {
        if !pcDstSize.is_null() {
            ptr::write_unaligned(pcDstSize, 0);
        }
        return S_OK;
    }
    let mut wbuf = Vec::new();
    if wbuf.try_reserve_exact(wlen as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    wbuf.resize(wlen as usize, 0u16);
    let hr = ConvertINetMultiByteToUnicode(
        pdwMode,
        dwSrcEncoding,
        pSrcStr,
        pcSrcSize,
        wbuf.as_mut_ptr(),
        &mut wlen,
    );
    if hr != S_OK {
        return hr;
    }
    encode_inet(dwDstEncoding, wbuf.as_ptr(), &mut wlen, pDstStr, pcDstSize, options)
}

pub unsafe extern "win64" fn ConvertINetReset() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn LcidToRfc1766A(
    lcid: u32,
    pszRfc1766: LPSTR,
    nChar: i32,
) -> HRESULT {
    write_rfc1766(lcid, pszRfc1766, nChar)
}

pub unsafe extern "win64" fn LcidToRfc1766W(
    lcid: u32,
    pszRfc1766: LPWSTR,
    nChar: i32,
) -> HRESULT {
    write_rfc1766(lcid, pszRfc1766, nChar)
}

pub unsafe extern "win64" fn Rfc1766ToLcidW(
    pLocale: *mut u32,
    pszRfc1766: LPCWSTR,
) -> HRESULT {
    read_rfc1766(pLocale, pszRfc1766)
}

pub unsafe extern "win64" fn Rfc1766ToLcidA(
    pLocale: *mut u32,
    pszRfc1766: LPCSTR,
) -> HRESULT {
    read_rfc1766(pLocale, pszRfc1766)
}

fn register_mlang_vtables() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        crate::com::register_vtbl_struct(&MLANG_CF_VTBL);
        crate::com::register_vtbl_struct(&ML1_VTBL);
        crate::com::register_vtbl_struct(&ML3_VTBL);
        crate::com::register_vtbl_struct(&FL1_VTBL);
        crate::com::register_vtbl_struct(&FL2_VTBL);
        crate::com::register_vtbl_struct(&LB_VTBL);
        crate::com::register_vtbl_struct(&ENUM_CP_VTBL);
        crate::com::register_vtbl_struct(&ENUM_RFC_VTBL);
        crate::com::register_vtbl_struct(&ENUM_SCRIPT_VTBL);
        crate::com::register_vtbl_struct(&CONVERT_CHARSET_VTBL);
    });
}

pub unsafe extern "win64" fn GetGlobalFontLinkObject(ppObj: *mut *mut c_void) -> HRESULT {
    register_mlang_vtables();
    if !crate::misc::icu::text_span(ppObj, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(ppObj, ptr::null_mut());
    let ptr_addr = *GLOBAL_FONT_LINK.get_or_init(|| {
        let obj = MultiLanguageObj::new();
        Box::into_raw(obj) as usize
    });
    let ml = ptr_addr as *mut MultiLanguageObj;
    ml_qi_inner(ml, &IID_IMLangFontLink, ppObj)
}

// ---------------------------------------------------------------------------
// IEnumCodePage
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/mlang/mlang.c, IEnumCodePage, IEnumScript and
// IEnumRfc1766. Copyright 2002 Lionel Ulmer, 2003-2004 Mike McCormack,
// 2004-2005 Dmitry Timoshkov and 2009 Detlef Riekenberg.
// SPDX-License-Identifier: LGPL-2.1-or-later
//
// All three enumerators return S_OK on a partial, nonempty final batch.
// The count is mandatory even for one item. Validate only the records
// that are actually available, before atomically advancing the cursor.
unsafe fn enum_next<T: Copy>(
    items: &[T],
    position: &AtomicUsize,
    requested: ULONG,
    output: *mut T,
    fetched: *mut ULONG,
) -> HRESULT {
    use crate::misc::icu::text_span;
    if fetched.is_null() {
        return S_FALSE;
    }
    if !text_span(fetched, 1, true) {
        return E_INVALIDARG;
    }
    fetched.write_unaligned(0);
    if output.is_null() {
        return S_FALSE;
    }
    let mut start = position.load(Ordering::Acquire);
    loop {
        let count = (requested as usize).min(items.len().saturating_sub(start));
        if count == 0 {
            return S_FALSE;
        }
        if !text_span(output, count, true) {
            return E_INVALIDARG;
        }
        let end = start + count;
        match position.compare_exchange_weak(start, end, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                for (index, &item) in items[start..end].iter().enumerate() {
                    output.add(index).write_unaligned(item);
                }
                fetched.write_unaligned(count as ULONG);
                return S_OK;
            }
            Err(now) => start = now,
        }
    }
}

fn enum_skip(total: usize, position: &AtomicUsize, requested: ULONG) -> HRESULT {
    let count = requested as usize;
    if count >= total {
        return S_FALSE;
    }
    // Keep an out-of-range skip from putting the next read past the array.
    match position.fetch_update(Ordering::AcqRel, Ordering::Acquire, |start| {
        start.checked_add(count).filter(|&end| end <= total)
    }) {
        Ok(_) => S_OK,
        Err(_) => S_FALSE,
    }
}

#[repr(C)]
struct EnumCodePageVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    clone: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    next: unsafe extern "win64" fn(*mut c_void, ULONG, *mut MIMECPINFO, *mut ULONG) -> HRESULT,
    reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    skip: unsafe extern "win64" fn(*mut c_void, ULONG) -> HRESULT,
}

#[repr(C)]
struct EnumCodePageObj {
    vtbl: *const EnumCodePageVtbl,
    refs: AtomicI32,
    items: Vec<MIMECPINFO>,
    pos: AtomicUsize,
}

static ENUM_CP_VTBL: EnumCodePageVtbl = EnumCodePageVtbl {
    qi: ecp_qi,
    addref: ecp_addref,
    release: ecp_release,
    clone: ecp_clone,
    next: ecp_next,
    reset: ecp_reset,
    skip: ecp_skip,
};

impl EnumCodePageObj {
    fn create(flags: u32) -> *mut c_void {
        let effective = if flags == 0 { MIMECONTF_MIME_LATEST } else { flags };
        let mut items = Vec::new();
        for script in MLANG_DATA {
            for entry in script.cps {
                if (entry.flags & effective) != 0 {
                    items.push(fill_cp_info(script, entry));
                }
            }
        }
        Box::into_raw(Box::new(Self {
            vtbl: &ENUM_CP_VTBL,
            refs: AtomicI32::new(1),
            items,
            pos: AtomicUsize::new(0),
        })) as *mut c_void
    }
}

unsafe extern "win64" fn ecp_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IEnumCodePage {
        ecp_addref(this);
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn ecp_addref(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumCodePageObj);
    (obj.refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe extern "win64" fn ecp_release(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumCodePageObj);
    let r = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(this as *mut EnumCodePageObj));
        return 0;
    }
    r as ULONG
}

unsafe extern "win64" fn ecp_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(pp_enum, 1, true) {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const EnumCodePageObj);
    let cloned = Box::new(EnumCodePageObj {
        vtbl: &ENUM_CP_VTBL,
        refs: AtomicI32::new(1),
        items: obj.items.clone(),
        pos: AtomicUsize::new(obj.pos.load(Ordering::Acquire)),
    });
    ptr::write_unaligned(pp_enum, Box::into_raw(cloned) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ecp_next(
    this: *mut c_void,
    celt: ULONG,
    rgelt: *mut MIMECPINFO,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    let obj = &*(this as *const EnumCodePageObj);
    enum_next(&obj.items, &obj.pos, celt, rgelt, pcelt_fetched)
}

unsafe extern "win64" fn ecp_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumCodePageObj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn ecp_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumCodePageObj);
    enum_skip(obj.items.len(), &obj.pos, celt)
}

// ---------------------------------------------------------------------------
// IEnumRfc1766
// ---------------------------------------------------------------------------

#[repr(C)]
struct EnumRfc1766Vtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    clone: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    next: unsafe extern "win64" fn(*mut c_void, ULONG, *mut RFC1766INFO, *mut ULONG) -> HRESULT,
    reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    skip: unsafe extern "win64" fn(*mut c_void, ULONG) -> HRESULT,
}

#[repr(C)]
struct EnumRfc1766Obj {
    vtbl: *const EnumRfc1766Vtbl,
    refs: AtomicI32,
    items: Vec<RFC1766INFO>,
    pos: AtomicUsize,
}

static ENUM_RFC_VTBL: EnumRfc1766Vtbl = EnumRfc1766Vtbl {
    qi: erfc_qi,
    addref: erfc_addref,
    release: erfc_release,
    clone: erfc_clone,
    next: erfc_next,
    reset: erfc_reset,
    skip: erfc_skip,
};

impl EnumRfc1766Obj {
    unsafe fn create(lang: u16, out: *mut *mut c_void) -> HRESULT {
        if !crate::misc::icu::text_span(out, 1, true) {
            return E_INVALIDARG;
        }
        let language = rfc1766_language(lang);
        let mut items = Vec::new();
        if items.try_reserve_exact(rfc1766_table().len()).is_err() {
            return E_OUTOFMEMORY;
        }
        for entry in rfc1766_table().iter().filter(|e| e.enumerated()) {
            if let Some(info) = entry.info(entry.lcid, language) {
                items.push(info);
            }
        }
        if items.is_empty() {
            return E_FAIL;
        }
        let enumerator = Box::new(Self {
            vtbl: &ENUM_RFC_VTBL,
            refs: AtomicI32::new(1),
            items,
            pos: AtomicUsize::new(0),
        });
        out.write_unaligned(Box::into_raw(enumerator).cast());
        S_OK
    }
}

unsafe extern "win64" fn erfc_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IEnumRfc1766 {
        erfc_addref(this);
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn erfc_addref(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumRfc1766Obj);
    (obj.refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe extern "win64" fn erfc_release(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumRfc1766Obj);
    let r = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(this as *mut EnumRfc1766Obj));
        return 0;
    }
    r as ULONG
}

unsafe extern "win64" fn erfc_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(pp_enum, 1, true) {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const EnumRfc1766Obj);
    let cloned = Box::new(EnumRfc1766Obj {
        vtbl: &ENUM_RFC_VTBL,
        refs: AtomicI32::new(1),
        items: obj.items.clone(),
        pos: AtomicUsize::new(obj.pos.load(Ordering::Acquire)),
    });
    ptr::write_unaligned(pp_enum, Box::into_raw(cloned) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn erfc_next(
    this: *mut c_void,
    celt: ULONG,
    rgelt: *mut RFC1766INFO,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    let obj = &*(this as *const EnumRfc1766Obj);
    enum_next(&obj.items, &obj.pos, celt, rgelt, pcelt_fetched)
}

unsafe extern "win64" fn erfc_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumRfc1766Obj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn erfc_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumRfc1766Obj);
    enum_skip(obj.items.len(), &obj.pos, celt)
}

// ---------------------------------------------------------------------------
// IEnumScript
// ---------------------------------------------------------------------------

#[repr(C)]
struct EnumScriptVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    clone: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    next: unsafe extern "win64" fn(*mut c_void, ULONG, *mut SCRIPTINFO, *mut ULONG) -> HRESULT,
    reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    skip: unsafe extern "win64" fn(*mut c_void, ULONG) -> HRESULT,
}

#[repr(C)]
struct EnumScriptObj {
    vtbl: *const EnumScriptVtbl,
    refs: AtomicI32,
    items: Vec<SCRIPTINFO>,
    pos: AtomicUsize,
}

static ENUM_SCRIPT_VTBL: EnumScriptVtbl = EnumScriptVtbl {
    qi: es_qi,
    addref: es_addref,
    release: es_release,
    clone: es_clone,
    next: es_next,
    reset: es_reset,
    skip: es_skip,
};

impl EnumScriptObj {
    fn create() -> *mut c_void {
        // Wine skips the final Unicode pseudo-script in script enumeration.
        let count = MLANG_DATA.len().saturating_sub(1);
        let mut items = Vec::with_capacity(count);
        for (idx, s) in MLANG_DATA.iter().take(count).enumerate() {
            let mut info = SCRIPTINFO {
                ScriptId: idx as u8,
                uiCodePage: s.family_codepage,
                wszDescription: [0; MAX_SCRIPT_NAME],
                wszFixedWidthFont: [0; MAX_MIMEFACE_NAME],
                wszProportionalFont: [0; MAX_MIMEFACE_NAME],
            };
            write_wbuf(&mut info.wszDescription, s.description);
            write_wbuf(&mut info.wszFixedWidthFont, s.fixed_font);
            write_wbuf(&mut info.wszProportionalFont, s.proportional_font);
            items.push(info);
        }
        Box::into_raw(Box::new(Self {
            vtbl: &ENUM_SCRIPT_VTBL,
            refs: AtomicI32::new(1),
            items,
            pos: AtomicUsize::new(0),
        })) as *mut c_void
    }
}

unsafe extern "win64" fn es_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IEnumScript {
        es_addref(this);
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn es_addref(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumScriptObj);
    (obj.refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe extern "win64" fn es_release(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const EnumScriptObj);
    let r = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(this as *mut EnumScriptObj));
        return 0;
    }
    r as ULONG
}

unsafe extern "win64" fn es_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(pp_enum, 1, true) {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const EnumScriptObj);
    let cloned = Box::new(EnumScriptObj {
        vtbl: &ENUM_SCRIPT_VTBL,
        refs: AtomicI32::new(1),
        items: obj.items.clone(),
        pos: AtomicUsize::new(obj.pos.load(Ordering::Acquire)),
    });
    ptr::write_unaligned(pp_enum, Box::into_raw(cloned) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn es_next(
    this: *mut c_void,
    celt: ULONG,
    rgelt: *mut SCRIPTINFO,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    if rgelt.is_null() || pcelt_fetched.is_null() {
        return E_FAIL;
    }
    let obj = &*(this as *const EnumScriptObj);
    enum_next(&obj.items, &obj.pos, celt, rgelt, pcelt_fetched)
}

unsafe extern "win64" fn es_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumScriptObj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn es_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumScriptObj);
    enum_skip(obj.items.len(), &obj.pos, celt)
}

// ---------------------------------------------------------------------------
// IMLangConvertCharset
// ---------------------------------------------------------------------------

#[repr(C)]
struct ConvertCharsetVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    initialize: unsafe extern "win64" fn(*mut c_void, UINT, UINT, DWORD) -> HRESULT,
    get_src_cp: unsafe extern "win64" fn(*mut c_void, *mut UINT) -> HRESULT,
    get_dst_cp: unsafe extern "win64" fn(*mut c_void, *mut UINT) -> HRESULT,
    get_property: unsafe extern "win64" fn(*mut c_void, *mut DWORD) -> HRESULT,
    do_conversion: unsafe extern "win64" fn(*mut c_void, *const u8, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
    do_conv_to_unicode: unsafe extern "win64" fn(*mut c_void, *const u8, *mut UINT, *mut u16, *mut UINT) -> HRESULT,
    do_conv_from_unicode: unsafe extern "win64" fn(*mut c_void, *const u16, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
}

// The selected pages, properties and last successful detection are one
// state transition. A concurrent Initialize must not leave a conversion
// using the old source page with the new destination page.
#[derive(Default)]
struct CharsetState {
    source: UINT,
    destination: UINT,
    properties: DWORD,
    detected: Option<UINT>,
}

impl CharsetState {
    fn options(&self) -> EncodeOptions {
        EncodeOptions {
            flags: self.properties,
            fallback: ptr::null(),
        }
    }

    unsafe fn japanese_source(
        &self,
        src: *const u8,
        size: *mut UINT,
    ) -> Result<Option<UINT>, HRESULT> {
        use crate::misc::icu::{checked_text_len, text_span};
        let check = self.source == 50932
            || (self.properties & MLCONVCHARF_DETECTJPN != 0
                && detected_family(self.source) == 932);
        if !check || src.is_null() {
            return Ok(None);
        }
        let requested = if size.is_null() {
            -1
        } else if text_span(size, 1, false) {
            size.read_unaligned() as i32
        } else {
            return Err(E_FAIL);
        };
        let len = checked_text_len(src, requested).map_err(|_| E_FAIL)?;
        let cp = detect_japanese_code(std::slice::from_raw_parts(src, len));
        Ok((cp != 0).then_some(cp))
    }
}

#[repr(C)]
struct ConvertCharsetObj {
    vtbl: *const ConvertCharsetVtbl,
    refs: AtomicI32,
    state: std::sync::Mutex<CharsetState>,
}

impl ConvertCharsetObj {
    fn state(&self) -> std::sync::MutexGuard<'_, CharsetState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

static CONVERT_CHARSET_VTBL: ConvertCharsetVtbl = ConvertCharsetVtbl {
    qi: cc_qi,
    addref: cc_addref,
    release: cc_release,
    initialize: cc_initialize,
    get_src_cp: cc_get_src_cp,
    get_dst_cp: cc_get_dst_cp,
    get_property: cc_get_property,
    do_conversion: cc_do_conversion,
    do_conv_to_unicode: cc_do_conv_to_unicode,
    do_conv_from_unicode: cc_do_conv_from_unicode,
};

impl ConvertCharsetObj {
    fn create() -> *mut c_void {
        MODULE_LOCKS.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            vtbl: &CONVERT_CHARSET_VTBL,
            refs: AtomicI32::new(1),
            state: std::sync::Mutex::default(),
        })) as *mut c_void
    }
}

unsafe extern "win64" fn cc_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IMLangConvertCharset {
        cc_addref(this);
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cc_addref(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const ConvertCharsetObj);
    (obj.refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe extern "win64" fn cc_release(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const ConvertCharsetObj);
    let r = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(this as *mut ConvertCharsetObj));
        MODULE_LOCKS.fetch_sub(1, Ordering::AcqRel);
        return 0;
    }
    r as ULONG
}

unsafe extern "win64" fn cc_initialize(
    this: *mut c_void,
    src_cp: UINT,
    dst_cp: UINT,
    prop: DWORD,
) -> HRESULT {
    if prop & !0x3f != 0 {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const ConvertCharsetObj);
    *obj.state() = CharsetState {
        source: src_cp,
        destination: dst_cp,
        // AUTODETECT is an output bit. USEDEFCHAR has a caller-supplied
        // replacement string only on the extended conversion methods.
        properties: prop & !(MLCONVCHARF_AUTODETECT | MLCONVCHARF_USEDEFCHAR),
        detected: None,
    };
    let supported = |cp| {
        matches!(cp, CP_UNICODE | CP_UTF16BE | 50220..=50222 | 51932)
            || crate::kernel32::string::IsValidCodePage(cp) != 0
            || MimeConverter::open(cp).is_ok()
    };
    if (src_cp == 50932 || supported(src_cp)) && supported(dst_cp) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn cc_get_src_cp(this: *mut c_void, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let state = (&*(this as *const ConvertCharsetObj)).state();
    out.write_unaligned(state.detected.unwrap_or(state.source));
    S_OK
}

unsafe extern "win64" fn cc_get_dst_cp(this: *mut c_void, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const ConvertCharsetObj);
    out.write_unaligned(obj.state().destination);
    S_OK
}

unsafe extern "win64" fn cc_get_property(this: *mut c_void, out: *mut DWORD) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let state = (&*(this as *const ConvertCharsetObj)).state();
    let auto = if state.detected.is_some() {
        MLCONVCHARF_AUTODETECT
    } else {
        0
    };
    out.write_unaligned(state.properties | auto);
    S_OK
}

unsafe extern "win64" fn cc_do_conversion(
    this: *mut c_void,
    src: *const u8,
    src_size: *mut UINT,
    dst: *mut u8,
    dst_size: *mut UINT,
) -> HRESULT {
    let mut state = (&*(this as *const ConvertCharsetObj)).state();
    let detected = match state.japanese_source(src, src_size) {
        Ok(detected) => detected,
        Err(hr) => return hr,
    };
    let hr = convert_inet(
        ptr::null_mut(),
        detected.unwrap_or(state.source),
        state.destination,
        src,
        src_size.cast(),
        dst,
        dst_size.cast(),
        state.options(),
    );
    if hr == S_OK {
        state.detected = detected;
    }
    hr
}

unsafe extern "win64" fn cc_do_conv_to_unicode(
    this: *mut c_void,
    src: *const u8,
    src_size: *mut UINT,
    dst: *mut u16,
    dst_size: *mut UINT,
) -> HRESULT {
    let mut state = (&*(this as *const ConvertCharsetObj)).state();
    let detected = match state.japanese_source(src, src_size) {
        Ok(detected) => detected,
        Err(hr) => return hr,
    };
    let hr = ConvertINetMultiByteToUnicode(
        ptr::null_mut(),
        detected.unwrap_or(state.source),
        src,
        src_size.cast(),
        dst,
        dst_size.cast(),
    );
    if hr == S_OK {
        state.detected = detected;
    }
    hr
}

unsafe extern "win64" fn cc_do_conv_from_unicode(
    this: *mut c_void,
    src: *const u16,
    src_size: *mut UINT,
    dst: *mut u8,
    dst_size: *mut UINT,
) -> HRESULT {
    let state = (&*(this as *const ConvertCharsetObj)).state();
    encode_inet(
        state.destination,
        src,
        src_size.cast(),
        dst,
        dst_size.cast(),
        state.options(),
    )
}

// ---------------------------------------------------------------------------
// CMultiLanguage (IMultiLanguage, IMultiLanguage2, IMultiLanguage3,
//                 IMLangFontLink, IMLangFontLink2, IMLangLineBreakConsole)
// ---------------------------------------------------------------------------

#[repr(C)]
struct MultiLanguageVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    get_num_cp: unsafe extern "win64" fn(*mut c_void, *mut UINT) -> HRESULT,
    get_cp_info: unsafe extern "win64" fn(*mut c_void, UINT, *mut MIMECPINFO) -> HRESULT,
    get_family_cp: unsafe extern "win64" fn(*mut c_void, UINT, *mut UINT) -> HRESULT,
    enum_cps: unsafe extern "win64" fn(*mut c_void, DWORD, *mut *mut c_void) -> HRESULT,
    get_charset_info: unsafe extern "win64" fn(*mut c_void, LPCWSTR, *mut MIMECSETINFO) -> HRESULT,
    is_convertible: unsafe extern "win64" fn(*mut c_void, DWORD, DWORD) -> HRESULT,
    convert_string: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, DWORD, *const u8, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
    convert_to_unicode: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u8, *mut UINT, *mut u16, *mut UINT) -> HRESULT,
    convert_from_unicode: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u16, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
    convert_reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    get_rfc1766_from_lcid: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut u16) -> HRESULT,
    get_lcid_from_rfc1766: unsafe extern "win64" fn(*mut c_void, *mut u32, LPCWSTR) -> HRESULT,
    enum_rfc1766: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_rfc1766_info: unsafe extern "win64" fn(*mut c_void, u32, *mut RFC1766INFO) -> HRESULT,
    create_convert_charset: unsafe extern "win64" fn(*mut c_void, UINT, UINT, DWORD, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct MultiLanguage3Vtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    get_num_cp: unsafe extern "win64" fn(*mut c_void, *mut UINT) -> HRESULT,
    get_cp_info: unsafe extern "win64" fn(*mut c_void, UINT, u16, *mut MIMECPINFO) -> HRESULT,
    get_family_cp: unsafe extern "win64" fn(*mut c_void, UINT, *mut UINT) -> HRESULT,
    enum_cps: unsafe extern "win64" fn(*mut c_void, DWORD, u16, *mut *mut c_void) -> HRESULT,
    get_charset_info: unsafe extern "win64" fn(*mut c_void, LPCWSTR, *mut MIMECSETINFO) -> HRESULT,
    is_convertible: unsafe extern "win64" fn(*mut c_void, DWORD, DWORD) -> HRESULT,
    convert_string: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, DWORD, *const u8, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
    convert_to_unicode: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u8, *mut UINT, *mut u16, *mut UINT) -> HRESULT,
    convert_from_unicode: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u16, *mut UINT, *mut u8, *mut UINT) -> HRESULT,
    convert_reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    get_rfc1766_from_lcid: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut u16) -> HRESULT,
    get_lcid_from_rfc1766: unsafe extern "win64" fn(*mut c_void, *mut u32, LPCWSTR) -> HRESULT,
    enum_rfc1766: unsafe extern "win64" fn(*mut c_void, u16, *mut *mut c_void) -> HRESULT,
    get_rfc1766_info: unsafe extern "win64" fn(*mut c_void, u32, u16, *mut RFC1766INFO) -> HRESULT,
    create_convert_charset: unsafe extern "win64" fn(*mut c_void, UINT, UINT, DWORD, *mut *mut c_void) -> HRESULT,
    convert_in_istream: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u16, DWORD, DWORD, *mut c_void, *mut c_void) -> HRESULT,
    convert_to_unicode_ex: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u8, *mut UINT, *mut u16, *mut UINT, DWORD, *const u16) -> HRESULT,
    convert_from_unicode_ex: unsafe extern "win64" fn(*mut c_void, *mut DWORD, DWORD, *const u16, *mut UINT, *mut u8, *mut UINT, DWORD, *const u16) -> HRESULT,
    detect_cp_in_istream: unsafe extern "win64" fn(*mut c_void, DWORD, DWORD, *mut c_void, *mut DetectEncodingInfo, *mut i32) -> HRESULT,
    detect_input_cp: unsafe extern "win64" fn(*mut c_void, DWORD, DWORD, *const u8, *mut i32, *mut DetectEncodingInfo, *mut i32) -> HRESULT,
    validate_cp: unsafe extern "win64" fn(*mut c_void, UINT, HWND) -> HRESULT,
    get_cp_desc: unsafe extern "win64" fn(*mut c_void, UINT, u32, LPWSTR, i32) -> HRESULT,
    is_cp_installable: unsafe extern "win64" fn(*mut c_void, UINT) -> HRESULT,
    set_mime_db_source: unsafe extern "win64" fn(*mut c_void, DWORD) -> HRESULT,
    get_num_scripts: unsafe extern "win64" fn(*mut c_void, *mut UINT) -> HRESULT,
    enum_scripts: unsafe extern "win64" fn(*mut c_void, DWORD, u16, *mut *mut c_void) -> HRESULT,
    validate_cp_ex: unsafe extern "win64" fn(*mut c_void, UINT, HWND, DWORD) -> HRESULT,
    detect_outbound_cp: unsafe extern "win64" fn(*mut c_void, DWORD, LPCWSTR, UINT, *const UINT, UINT, *mut UINT, *mut UINT, *const u16) -> HRESULT,
    detect_outbound_cp_istream: unsafe extern "win64" fn(*mut c_void, DWORD, *mut c_void, *const UINT, UINT, *mut UINT, *mut UINT, *const u16) -> HRESULT,
}

#[repr(C)]
struct FontLinkVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    get_char_cps: unsafe extern "win64" fn(*mut c_void, u16, *mut DWORD) -> HRESULT,
    get_str_cps: unsafe extern "win64" fn(*mut c_void, *const u16, i32, DWORD, *mut DWORD, *mut i32) -> HRESULT,
    cp_to_cps: unsafe extern "win64" fn(*mut c_void, UINT, *mut DWORD) -> HRESULT,
    cps_to_cp: unsafe extern "win64" fn(*mut c_void, DWORD, UINT, *mut UINT) -> HRESULT,
    get_font_cps: unsafe extern "win64" fn(*mut c_void, HANDLE, HANDLE, *mut DWORD) -> HRESULT,
    map_font: unsafe extern "win64" fn(*mut c_void, HANDLE, DWORD, HANDLE, *mut HANDLE) -> HRESULT,
    release_font: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT,
    reset_font_mapping: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
struct FontLink2Vtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    get_char_cps: unsafe extern "win64" fn(*mut c_void, u16, *mut DWORD) -> HRESULT,
    get_str_cps: unsafe extern "win64" fn(*mut c_void, *const u16, i32, DWORD, *mut DWORD, *mut i32) -> HRESULT,
    cp_to_cps: unsafe extern "win64" fn(*mut c_void, UINT, *mut DWORD) -> HRESULT,
    cps_to_cp: unsafe extern "win64" fn(*mut c_void, DWORD, UINT, *mut UINT) -> HRESULT,
    get_font_cps: unsafe extern "win64" fn(*mut c_void, HANDLE, HANDLE, *mut DWORD) -> HRESULT,
    release_font: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT,
    reset_font_mapping: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
    map_font: unsafe extern "win64" fn(*mut c_void, HANDLE, DWORD, u16, *mut HANDLE) -> HRESULT,
    get_font_unicode_ranges: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut UINT, *mut UNICODERANGE) -> HRESULT,
    get_script_font_info: unsafe extern "win64" fn(*mut c_void, u8, DWORD, *mut UINT, *mut SCRIPTFONTINFO) -> HRESULT,
    cp_to_script_id: unsafe extern "win64" fn(*mut c_void, UINT, *mut u8) -> HRESULT,
}

#[repr(C)]
struct LineBreakVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    break_line_ml: unsafe extern "win64" fn(*mut c_void, *mut c_void, i32, i32, i32, i32, *mut i32, *mut i32) -> HRESULT,
    break_line_w: unsafe extern "win64" fn(*mut c_void, u32, *const u16, i32, i32, *mut i32, *mut i32) -> HRESULT,
    break_line_a: unsafe extern "win64" fn(*mut c_void, u32, UINT, *const u8, i32, i32, *mut i32, *mut i32) -> HRESULT,
}

#[repr(C)]
struct MultiLanguageObj {
    vtbl_ml1: *const MultiLanguageVtbl,
    vtbl_ml3: *const MultiLanguage3Vtbl,
    vtbl_fl1: *const FontLinkVtbl,
    vtbl_fl2: *const FontLink2Vtbl,
    vtbl_lb: *const LineBreakVtbl,
    refs: AtomicI32,
}

impl MultiLanguageObj {
    fn new() -> Box<Self> {
        MODULE_LOCKS.fetch_add(1, Ordering::AcqRel);
        Box::new(Self {
            vtbl_ml1: &ML1_VTBL,
            vtbl_ml3: &ML3_VTBL,
            vtbl_fl1: &FL1_VTBL,
            vtbl_fl2: &FL2_VTBL,
            vtbl_lb: &LB_VTBL,
            refs: AtomicI32::new(1),
        })
    }
}

const OFF_ML3: usize = std::mem::offset_of!(MultiLanguageObj, vtbl_ml3);
const OFF_FL1: usize = std::mem::offset_of!(MultiLanguageObj, vtbl_fl1);
const OFF_FL2: usize = std::mem::offset_of!(MultiLanguageObj, vtbl_fl2);
const OFF_LB: usize = std::mem::offset_of!(MultiLanguageObj, vtbl_lb);

unsafe fn ml_from_offset(iface: *mut c_void, off: usize) -> *mut MultiLanguageObj {
    (iface as *mut u8).sub(off) as *mut MultiLanguageObj
}

unsafe fn ml_qi_inner(ml: *mut MultiLanguageObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    let out_ptr: *mut c_void = if id == IID_IUnknown || id == IID_IMultiLanguage {
        ml as *mut c_void
    } else if id == IID_IMultiLanguage2 || id == IID_IMultiLanguage3 {
        (ml as *mut u8).add(OFF_ML3) as *mut c_void
    } else if id == IID_IMLangCodePages || id == IID_IMLangFontLink {
        (ml as *mut u8).add(OFF_FL1) as *mut c_void
    } else if id == IID_IMLangFontLink2 {
        (ml as *mut u8).add(OFF_FL2) as *mut c_void
    } else if id == IID_IMLangLineBreakConsole {
        (ml as *mut u8).add(OFF_LB) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*ml).refs.fetch_add(1, Ordering::AcqRel);
    ptr::write_unaligned(ppv, out_ptr);
    S_OK
}

unsafe fn ml_addref_inner(ml: *mut MultiLanguageObj) -> ULONG {
    ((*ml).refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe fn ml_release_inner(ml: *mut MultiLanguageObj) -> ULONG {
    let r = (*ml).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(ml));
        MODULE_LOCKS.fetch_sub(1, Ordering::AcqRel);
        return 0;
    }
    r as ULONG
}

// --- Shared MultiLanguage operations ---

fn total_cp_count() -> u32 {
    MLANG_DATA.iter().map(|s| s.cps.len() as u32).sum()
}

unsafe fn ml_get_cp_info_impl(cp: UINT, out: *mut MIMECPINFO) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.cp == cp {
                ptr::write_unaligned(out, fill_cp_info(script, entry));
                return S_OK;
            }
        }
    }
    S_FALSE
}

unsafe fn ml_get_charset_info_impl(charset: LPCWSTR, out: *mut MIMECSETINFO) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) || charset.is_null() {
        return E_FAIL;
    }
    let query = read_wstr_unaligned(charset);
    if query.is_empty() {
        return E_FAIL;
    }
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.web_charset.eq_ignore_ascii_case(&query) {
                let mut info = MIMECSETINFO {
                    uiCodePage: script.family_codepage,
                    uiInternetEncoding: entry.cp,
                    wszCharset: [0; MAX_MIMECSET_NAME],
                };
                write_wbuf(&mut info.wszCharset, entry.web_charset);
                ptr::write_unaligned(out, info);
                return S_OK;
            }
            if let Some(alias) = entry.alias {
                if alias.eq_ignore_ascii_case(&query) {
                    let mut info = MIMECSETINFO {
                        uiCodePage: script.family_codepage,
                        uiInternetEncoding: entry.cp,
                        wszCharset: [0; MAX_MIMECSET_NAME],
                    };
                    write_wbuf(&mut info.wszCharset, alias);
                    ptr::write_unaligned(out, info);
                    return S_OK;
                }
            }
        }
    }
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.header_charset.eq_ignore_ascii_case(&query) {
                let mut info = MIMECSETINFO {
                    uiCodePage: script.family_codepage,
                    uiInternetEncoding: entry.cp,
                    wszCharset: [0; MAX_MIMECSET_NAME],
                };
                write_wbuf(&mut info.wszCharset, entry.header_charset);
                ptr::write_unaligned(out, info);
                return S_OK;
            }
        }
    }
    E_FAIL
}

unsafe fn ml_get_rfc1766_from_lcid_impl(lcid: u32, pbstr: *mut *mut u16) -> HRESULT {
    if !crate::misc::icu::text_span(pbstr, 1, true) {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(lcid) else {
        return E_FAIL;
    };
    let mut wide = [0u16; MAX_RFC1766_NAME];
    write_wbuf(&mut wide, entry.tag(lcid));
    let bstr = SysAllocString(wide.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    pbstr.write_unaligned(bstr);
    S_OK
}

unsafe fn ml_get_rfc1766_info_impl(locale: u32, lang: u16, out: *mut RFC1766INFO) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    if locale as u16 >> 10 == 0 && !matches!(locale & 0x3ff, 1 | 4 | 9) {
        return E_FAIL;
    }
    let Some(entry) = rfc1766_from_lcid(locale) else {
        return E_INVALIDARG;
    };
    let Some(info) = entry.info(locale, rfc1766_language(lang)) else {
        return E_INVALIDARG;
    };
    out.write_unaligned(info);
    S_OK
}

unsafe fn ml_create_convert_charset_impl(
    src_cp: UINT,
    dst_cp: UINT,
    prop: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let obj = ConvertCharsetObj::create();
    let hr = cc_initialize(obj, src_cp, dst_cp, prop);
    if hr < 0 {
        cc_release(obj);
        out.write_unaligned(ptr::null_mut());
    } else {
        // S_FALSE still returns a reusable converter with queryable
        // source and destination pages (Wine's test_IMLangConvertCharset).
        out.write_unaligned(obj);
    }
    hr
}

// --- IMultiLanguage vtable methods ---

unsafe extern "win64" fn ml1_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ml_qi_inner(this as *mut MultiLanguageObj, riid, ppv)
}
unsafe extern "win64" fn ml1_addref(this: *mut c_void) -> ULONG {
    ml_addref_inner(this as *mut MultiLanguageObj)
}
unsafe extern "win64" fn ml1_release(this: *mut c_void) -> ULONG {
    ml_release_inner(this as *mut MultiLanguageObj)
}
unsafe extern "win64" fn ml1_get_num_cp(_this: *mut c_void, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, total_cp_count());
    S_OK
}
unsafe extern "win64" fn ml1_get_cp_info(_this: *mut c_void, cp: UINT, out: *mut MIMECPINFO) -> HRESULT {
    ml_get_cp_info_impl(cp, out)
}
unsafe extern "win64" fn ml1_get_family_cp(_this: *mut c_void, cp: UINT, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return S_FALSE;
    }
    match find_family_codepage(cp) {
        Some(fam) => {
            ptr::write_unaligned(out, fam);
            S_OK
        }
        None => S_FALSE,
    }
}
unsafe extern "win64" fn ml1_enum_cps(_this: *mut c_void, flags: DWORD, out: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumCodePageObj::create(flags));
    S_OK
}
unsafe extern "win64" fn ml1_get_charset_info(_this: *mut c_void, charset: LPCWSTR, out: *mut MIMECSETINFO) -> HRESULT {
    ml_get_charset_info_impl(charset, out)
}
unsafe extern "win64" fn ml1_is_convertible(_this: *mut c_void, src: DWORD, dst: DWORD) -> HRESULT {
    IsConvertINetStringAvailable(src, dst)
}
unsafe extern "win64" fn ml1_convert_string(
    _this: *mut c_void,
    mode: *mut DWORD,
    src_enc: DWORD,
    dst_enc: DWORD,
    src: *const u8,
    src_sz: *mut UINT,
    dst: *mut u8,
    dst_sz: *mut UINT,
) -> HRESULT {
    ConvertINetString(mode, src_enc, dst_enc, src, src_sz as *mut i32, dst, dst_sz as *mut i32)
}
unsafe extern "win64" fn ml1_convert_to_unicode(
    _this: *mut c_void,
    mode: *mut DWORD,
    enc: DWORD,
    src: *const u8,
    src_sz: *mut UINT,
    dst: *mut u16,
    dst_sz: *mut UINT,
) -> HRESULT {
    ConvertINetMultiByteToUnicode(mode, enc, src, src_sz as *mut i32, dst, dst_sz as *mut i32)
}
unsafe extern "win64" fn ml1_convert_from_unicode(
    _this: *mut c_void,
    mode: *mut DWORD,
    enc: DWORD,
    src: *const u16,
    src_sz: *mut UINT,
    dst: *mut u8,
    dst_sz: *mut UINT,
) -> HRESULT {
    ConvertINetUnicodeToMultiByte(mode, enc, src, src_sz as *mut i32, dst, dst_sz as *mut i32)
}
unsafe extern "win64" fn ml1_convert_reset(_this: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn ml1_get_rfc1766_from_lcid(_this: *mut c_void, lcid: u32, out: *mut *mut u16) -> HRESULT {
    ml_get_rfc1766_from_lcid_impl(lcid, out)
}
unsafe extern "win64" fn ml1_get_lcid_from_rfc1766(_this: *mut c_void, out: *mut u32, tag: LPCWSTR) -> HRESULT {
    Rfc1766ToLcidW(out, tag)
}
unsafe extern "win64" fn ml1_enum_rfc1766(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    EnumRfc1766Obj::create(0, out)
}
unsafe extern "win64" fn ml1_get_rfc1766_info(_this: *mut c_void, lcid: u32, out: *mut RFC1766INFO) -> HRESULT {
    ml_get_rfc1766_info_impl(lcid, 0, out)
}
unsafe extern "win64" fn ml1_create_convert_charset(
    _this: *mut c_void,
    src_cp: UINT,
    dst_cp: UINT,
    prop: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    ml_create_convert_charset_impl(src_cp, dst_cp, prop, out)
}

static ML1_VTBL: MultiLanguageVtbl = MultiLanguageVtbl {
    qi: ml1_qi,
    addref: ml1_addref,
    release: ml1_release,
    get_num_cp: ml1_get_num_cp,
    get_cp_info: ml1_get_cp_info,
    get_family_cp: ml1_get_family_cp,
    enum_cps: ml1_enum_cps,
    get_charset_info: ml1_get_charset_info,
    is_convertible: ml1_is_convertible,
    convert_string: ml1_convert_string,
    convert_to_unicode: ml1_convert_to_unicode,
    convert_from_unicode: ml1_convert_from_unicode,
    convert_reset: ml1_convert_reset,
    get_rfc1766_from_lcid: ml1_get_rfc1766_from_lcid,
    get_lcid_from_rfc1766: ml1_get_lcid_from_rfc1766,
    enum_rfc1766: ml1_enum_rfc1766,
    get_rfc1766_info: ml1_get_rfc1766_info,
    create_convert_charset: ml1_create_convert_charset,
};

// --- IMultiLanguage2 / IMultiLanguage3 vtable methods ---

unsafe extern "win64" fn ml3_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ml_qi_inner(ml_from_offset(this, OFF_ML3), riid, ppv)
}
unsafe extern "win64" fn ml3_addref(this: *mut c_void) -> ULONG {
    ml_addref_inner(ml_from_offset(this, OFF_ML3))
}
unsafe extern "win64" fn ml3_release(this: *mut c_void) -> ULONG {
    ml_release_inner(ml_from_offset(this, OFF_ML3))
}
unsafe extern "win64" fn ml3_get_cp_info(_this: *mut c_void, cp: UINT, _lang: u16, out: *mut MIMECPINFO) -> HRESULT {
    ml_get_cp_info_impl(cp, out)
}
unsafe extern "win64" fn ml3_enum_cps(_this: *mut c_void, flags: DWORD, _lang: u16, out: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumCodePageObj::create(flags));
    S_OK
}
unsafe extern "win64" fn ml3_enum_rfc1766(_this: *mut c_void, lang: u16, out: *mut *mut c_void) -> HRESULT {
    EnumRfc1766Obj::create(lang, out)
}
unsafe extern "win64" fn ml3_get_rfc1766_info(_this: *mut c_void, locale: u32, lang: u16, out: *mut RFC1766INFO) -> HRESULT {
    ml_get_rfc1766_info_impl(locale, lang, out)
}
unsafe extern "win64" fn ml3_convert_in_istream(
    _this: *mut c_void,
    mode: *mut DWORD,
    flags: DWORD,
    fallback: *const u16,
    src_enc: DWORD,
    dst_enc: DWORD,
    pstm_in: *mut c_void,
    pstm_out: *mut c_void,
) -> HRESULT {
    if flags & !0x3f != 0 || pstm_out.is_null() {
        return E_INVALIDARG;
    }
    // Reject a missing Write slot before consuming input. Resolve it
    // again before writing because Read can invoke arbitrary guest code.
    if let Err(hr) = istream_method(pstm_out, 4) {
        return hr;
    }
    let options = EncodeOptions { flags, fallback };
    let src = match read_all_istream(pstm_in) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let mut src_len = src.len() as i32;
    let mut dst_len = 0i32;
    let hr = convert_inet(
        mode,
        src_enc,
        dst_enc,
        src.as_ptr(),
        &mut src_len,
        ptr::null_mut(),
        &mut dst_len,
        options,
    );
    if hr < 0 {
        return hr;
    }
    let mut dst = Vec::new();
    if dst.try_reserve_exact(dst_len.max(0) as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    dst.resize(dst_len.max(0) as usize, 0u8);
    let hr = convert_inet(
        mode,
        src_enc,
        dst_enc,
        src.as_ptr(),
        &mut src_len,
        dst.as_mut_ptr(),
        &mut dst_len,
        options,
    );
    if hr < 0 {
        return hr;
    }
    dst.truncate(dst_len.max(0) as usize);
    write_all_istream(pstm_out, &dst)
}
unsafe extern "win64" fn ml3_convert_to_unicode_ex(
    _this: *mut c_void,
    mode: *mut DWORD,
    enc: DWORD,
    src: *const u8,
    src_sz: *mut UINT,
    dst: *mut u16,
    dst_sz: *mut UINT,
    _flag: DWORD,
    _fallback: *const u16,
) -> HRESULT {
    ConvertINetMultiByteToUnicode(mode, enc, src, src_sz as *mut i32, dst, dst_sz as *mut i32)
}
unsafe extern "win64" fn ml3_convert_from_unicode_ex(
    _this: *mut c_void,
    _mode: *mut DWORD,
    enc: DWORD,
    src: *const u16,
    src_sz: *mut UINT,
    dst: *mut u8,
    dst_sz: *mut UINT,
    flags: DWORD,
    fallback: *const u16,
) -> HRESULT {
    if flags & !0x3f != 0 {
        return E_INVALIDARG;
    }
    encode_inet(
        enc, src, src_sz.cast(), dst, dst_sz.cast(), EncodeOptions { flags, fallback },
    )
}
unsafe extern "win64" fn ml3_detect_cp_in_istream(
    _this: *mut c_void,
    flags: DWORD,
    pref_cp: DWORD,
    pstm_in: *mut c_void,
    lp_encoding: *mut DetectEncodingInfo,
    pn_scores: *mut i32,
) -> HRESULT {
    let cap = match detection_capacity(flags, lp_encoding, pn_scores) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let data = match probe_istream(pstm_in) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let detection = detect_encoding_bytes(&data, flags, pref_cp, cap);
    publish_detection(detection, lp_encoding, pn_scores)
}

unsafe extern "win64" fn ml3_detect_input_cp(
    _this: *mut c_void,
    flags: DWORD,
    pref_cp: DWORD,
    p_src: *const u8,
    pc_src: *mut i32,
    lp_encoding: *mut DetectEncodingInfo,
    pn_scores: *mut i32,
) -> HRESULT {
    use crate::misc::icu::{checked_text_len, text_span};
    let cap = match detection_capacity(flags, lp_encoding, pn_scores) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    if p_src.is_null() || !text_span(pc_src, 1, true) {
        return E_INVALIDARG;
    }
    let Ok(len) = checked_text_len(p_src, pc_src.read_unaligned()) else {
        return E_INVALIDARG;
    };
    let data = std::slice::from_raw_parts(p_src, len);
    let detection = detect_encoding_bytes(data, flags, pref_cp, cap);
    let hr = publish_detection(detection, lp_encoding, pn_scores);
    if hr == S_OK {
        pc_src.write_unaligned(len as i32);
    }
    hr
}

unsafe extern "win64" fn ml3_validate_cp(this: *mut c_void, cp: UINT, hwnd: HWND) -> HRESULT {
    ml3_validate_cp_ex(this, cp, hwnd, 0)
}
unsafe extern "win64" fn ml3_get_cp_desc(
    _this: *mut c_void,
    cp: UINT,
    _lcid: u32,
    out: LPWSTR,
    cap: i32,
) -> HRESULT {
    if out.is_null() || cap <= 0 {
        return E_INVALIDARG;
    }
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.cp == cp {
                let written = (cap as usize).min(entry.description.encode_utf16().count() + 1);
                if !crate::misc::icu::text_span(out, written, true) {
                    return E_INVALIDARG;
                }
                write_wstr_n(out, written, entry.description);
                return S_OK;
            }
        }
    }
    S_FALSE
}
unsafe extern "win64" fn ml3_is_cp_installable(this: *mut c_void, cp: UINT) -> HRESULT {
    ml3_validate_cp_ex(this, cp, ptr::null_mut(), 0x4000_0000)
}
unsafe extern "win64" fn ml3_set_mime_db_source(_this: *mut c_void, _src: DWORD) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn ml3_get_num_scripts(_this: *mut c_void, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return S_FALSE;
    }
    ptr::write_unaligned(out, MLANG_DATA.len().saturating_sub(1) as UINT);
    S_OK
}
unsafe extern "win64" fn ml3_enum_scripts(
    _this: *mut c_void,
    _flags: DWORD,
    _lang: u16,
    out: *mut *mut c_void,
) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumScriptObj::create());
    S_OK
}
unsafe extern "win64" fn ml3_validate_cp_ex(
    _this: *mut c_void,
    cp: UINT,
    _hwnd: HWND,
    _iod: DWORD,
) -> HRESULT {
    if mime_converter_name(cp).is_some() {
        return if MimeConverter::open(cp).is_ok() { S_OK } else { S_FALSE };
    }
    if crate::kernel32::string::IsValidCodePage(cp) != 0 || find_family_codepage(cp).is_some() {
        S_OK
    } else {
        S_FALSE
    }
}
// IMultiLanguage3, Wine 12.0-rc2 include/mlang.idl and the outbound
// IStream cases in dlls/mlang/tests/mlang.c. Microsoft Learn MLCP and
// DetectOutboundCodePage[InIStream], aa741214, aa740773, aa740774.
// The two mail/browser flag bits are reserved by Microsoft.
const MLDETECTF_VALID: u32 = 0x04;
const MLDETECTF_VALID_NLS: u32 = 0x08;
const MLDETECTF_PRESERVE_ORDER: u32 = 0x10;
const MLDETECTF_PREFERRED_ONLY: u32 = 0x20;
const MLDETECTF_FILTER_SPECIALCHAR: u32 = 0x40;
const MLDETECTF_EURO_UTF8: u32 = 0x80;

fn can_roundtrip(cp: u32, text: &[u16]) -> bool {
    use crate::kernel32::string::{decode_cp_to_utf16_strict, encode_utf16_to_cp};
    // Reject best-fit mappings as well as outright substitutions. A
    // successful WideCharToMultiByte call alone does not establish either.
    match cp {
        CP_UNICODE | CP_UTF16BE => true,
        CP_UTF8 => char::decode_utf16(text.iter().copied()).all(|c| c.is_ok()),
        CP_USASCII => text.iter().all(|&u| u < 0x80),
        _ if mime_converter_name(cp).is_some() => MimeConverter::open(cp)
            .and_then(|cnv| cnv.roundtrips(text))
            .unwrap_or(false),
        50220..=50222 => jis_from_unicode(text.to_vec(), WC_NO_BEST_FIT_CHARS)
            .and_then(|jis| jis_to_sjis(&jis, cp))
            .and_then(|bytes| decode_cp_to_utf16_strict(932, &bytes, true).ok())
            .is_some_and(|v| v == text),
        _ => {
            let page = if cp == 51932 { 20932 } else { cp };
            let Ok((bytes, false)) = encode_utf16_to_cp(page, text, None) else {
                return false;
            };
            decode_cp_to_utf16_strict(page, &bytes, true).is_ok_and(|v| v == text)
        }
    }
}

struct OutboundQuery {
    flags: DWORD,
    candidates: Vec<UINT>,
    special: Option<std::collections::BTreeSet<u32>>,
    capacity: usize,
}

impl OutboundQuery {
    unsafe fn read(
        flags: DWORD,
        pref: *const UINT,
        n_pref: UINT,
        detected: *mut UINT,
        count: *mut UINT,
        special: *const u16,
    ) -> Result<Self, HRESULT> {
        use crate::kernel32::string::{GetACP, IsValidCodePage};
        use crate::misc::icu::{checked_wide_input, text_span};

        if flags & !0xff != 0
            || !text_span(count, 1, true)
            || !text_span(detected, 1, true)
            || !text_span(pref, n_pref as usize, false)
        {
            return Err(E_INVALIDARG);
        }
        let capacity = count.read_unaligned() as usize;
        if capacity == 0 {
            return Err(E_INVALIDARG);
        }
        let special = if flags & MLDETECTF_FILTER_SPECIALCHAR != 0 && !special.is_null() {
            let units = checked_wide_input(special, -1).map_err(|_| E_INVALIDARG)?;
            Some(char::decode_utf16(units).flatten().map(u32::from).collect())
        } else {
            None
        };

        // Internal priority is deterministic: the ASCII and ANSI pages,
        // then the installed script families. Keep caller-selected pages
        // ahead of the general-purpose Unicode fallbacks.
        let mut stack = vec![CP_USASCII, GetACP()];
        for script in MLANG_DATA {
            let cp = script.family_codepage;
            if cp != CP_UNICODE && !stack.contains(&cp) {
                stack.push(cp);
            }
        }
        let mut candidates = Vec::new();
        if n_pref == 0 {
            candidates = stack;
        } else {
            for i in 0..n_pref as usize {
                let cp = pref.add(i).read_unaligned();
                if !candidates.contains(&cp)
                    && (matches!(cp, CP_UNICODE | CP_UTF16BE | 50220..=50222 | 51932)
                        || IsValidCodePage(cp) != 0
                        || MimeConverter::open(cp).is_ok())
                {
                    candidates.push(cp);
                }
            }
            if flags & MLDETECTF_PRESERVE_ORDER == 0 {
                candidates.sort_by_key(|cp| {
                    stack
                        .iter()
                        .position(|value| value == cp)
                        .unwrap_or(usize::MAX)
                });
            }
        }
        if n_pref == 0 || flags & MLDETECTF_PREFERRED_ONLY == 0 {
            for cp in [CP_UTF8, CP_UTF7, CP_UNICODE] {
                if !candidates.contains(&cp) {
                    candidates.push(cp);
                }
            }
        }
        let mut required = 0;
        if flags & MLDETECTF_VALID != 0 {
            required |= MIMECONTF_VALID;
        }
        if flags & MLDETECTF_VALID_NLS != 0 {
            required |= MIMECONTF_VALID_NLS;
        }
        if required != 0 {
            candidates.retain(|&cp| {
                MLANG_DATA
                    .iter()
                    .flat_map(|s| s.cps)
                    .any(|entry| entry.cp == cp && entry.flags & required == required)
            });
        }
        Ok(Self {
            flags,
            candidates,
            special,
            capacity,
        })
    }

    unsafe fn finish(self, units: Vec<u16>, detected: *mut UINT, count: *mut UINT) -> HRESULT {
        use crate::misc::icu::{text_span, u_charType};
        let euro = self.flags & MLDETECTF_EURO_UTF8 != 0 && units.contains(&0x20ac);
        // Test each distinct scalar once, preserving surrogate pairs. A
        // long stream containing repeated text then has a small probe.
        let mut seen = std::collections::HashSet::new();
        let mut sample = Vec::new();
        let mut malformed = false;
        for ch in char::decode_utf16(units) {
            let value = match &ch {
                Ok(c) => u32::from(*c),
                Err(err) => {
                    // Deduplication or filtering could bring two isolated
                    // surrogates together into an apparent Unicode scalar.
                    malformed = true;
                    u32::from(err.unpaired_surrogate())
                }
            };
            if !seen.insert(value) {
                continue;
            }
            if self.flags & MLDETECTF_FILTER_SPECIALCHAR != 0 {
                let filter = match &self.special {
                    Some(explicit) => explicit.contains(&value),
                    None => matches!(u_charType(value as i32), 19..=29), // punctuation and symbols
                };
                if filter {
                    continue;
                }
            }
            match ch {
                Ok(c) => sample.extend_from_slice(c.encode_utf16(&mut [0u16; 2])),
                Err(err) => sample.push(err.unpaired_surrogate()),
            }
        }
        let pages: Vec<_> = self
            .candidates
            .into_iter()
            .filter(|&cp| !euro || matches!(cp, CP_UTF8 | CP_UTF7 | CP_UNICODE | CP_UTF16BE))
            .filter(|&cp| !malformed || matches!(cp, CP_UNICODE | CP_UTF16BE | CP_UTF7))
            .filter(|&cp| can_roundtrip(cp, &sample))
            .take(self.capacity)
            .collect();
        // Stream callbacks can modify the guest address space. Revalidate
        // both destinations before publishing any result.
        if !text_span(count, 1, true) || !text_span(detected, pages.len(), true) {
            return E_INVALIDARG;
        }
        for (i, &page) in pages.iter().enumerate() {
            detected.add(i).write_unaligned(page);
        }
        count.write_unaligned(pages.len() as UINT);
        if pages.is_empty() {
            S_FALSE
        } else {
            S_OK
        }
    }
}

unsafe extern "win64" fn ml3_detect_outbound_cp(
    _this: *mut c_void,
    flags: DWORD,
    src: LPCWSTR,
    cch: UINT,
    pref: *const UINT,
    n_pref: UINT,
    detected: *mut UINT,
    pn_detected: *mut UINT,
    special: *const u16,
) -> HRESULT {
    let query = match OutboundQuery::read(flags, pref, n_pref, detected, pn_detected, special) {
        Ok(query) => query,
        Err(hr) => return hr,
    };
    let Ok(units) = crate::misc::icu::checked_wide_input(src, cch as i32) else {
        return E_INVALIDARG;
    };
    query.finish(units, detected, pn_detected)
}

unsafe extern "win64" fn ml3_detect_outbound_cp_istream(
    _this: *mut c_void,
    flags: DWORD,
    stream: *mut c_void,
    pref: *const UINT,
    n_pref: UINT,
    detected: *mut UINT,
    pn_detected: *mut UINT,
    special: *const u16,
) -> HRESULT {
    let query = match OutboundQuery::read(flags, pref, n_pref, detected, pn_detected, special) {
        Ok(query) => query,
        Err(hr) => return hr,
    };
    let data = match probe_istream(stream) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let (text, big_endian) = match data.as_slice() {
        [0xfe, 0xff, rest @ ..] => (rest, true),
        [0xff, 0xfe, rest @ ..] => (rest, false),
        rest => (rest, false),
    };
    let mut units = Vec::new();
    if units.try_reserve_exact(text.len().div_ceil(2)).is_err() {
        return E_OUTOFMEMORY;
    }
    let pairs = text.chunks_exact(2);
    for pair in pairs {
        let bytes = [pair[0], pair[1]];
        units.push(if big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        });
    }
    // An unfinished WCHAR must not make a lossy legacy page appear safe.
    if text.len() % 2 != 0 {
        units.push(0xfffd);
    }
    query.finish(units, detected, pn_detected)
}

static ML3_VTBL: MultiLanguage3Vtbl = MultiLanguage3Vtbl {
    qi: ml3_qi,
    addref: ml3_addref,
    release: ml3_release,
    get_num_cp: ml1_get_num_cp,
    get_cp_info: ml3_get_cp_info,
    get_family_cp: ml1_get_family_cp,
    enum_cps: ml3_enum_cps,
    get_charset_info: ml1_get_charset_info,
    is_convertible: ml1_is_convertible,
    convert_string: ml1_convert_string,
    convert_to_unicode: ml1_convert_to_unicode,
    convert_from_unicode: ml1_convert_from_unicode,
    convert_reset: ml1_convert_reset,
    get_rfc1766_from_lcid: ml1_get_rfc1766_from_lcid,
    get_lcid_from_rfc1766: ml1_get_lcid_from_rfc1766,
    enum_rfc1766: ml3_enum_rfc1766,
    get_rfc1766_info: ml3_get_rfc1766_info,
    create_convert_charset: ml1_create_convert_charset,
    convert_in_istream: ml3_convert_in_istream,
    convert_to_unicode_ex: ml3_convert_to_unicode_ex,
    convert_from_unicode_ex: ml3_convert_from_unicode_ex,
    detect_cp_in_istream: ml3_detect_cp_in_istream,
    detect_input_cp: ml3_detect_input_cp,
    validate_cp: ml3_validate_cp,
    get_cp_desc: ml3_get_cp_desc,
    is_cp_installable: ml3_is_cp_installable,
    set_mime_db_source: ml3_set_mime_db_source,
    get_num_scripts: ml3_get_num_scripts,
    enum_scripts: ml3_enum_scripts,
    validate_cp_ex: ml3_validate_cp_ex,
    detect_outbound_cp: ml3_detect_outbound_cp,
    detect_outbound_cp_istream: ml3_detect_outbound_cp_istream,
};

// --- IMLangCodePages / IMLangFontLink / IMLangFontLink2 ---

// Wine 12.0-rc2 dlls/mlang/mlang.c, IMLangFontLink2 and the shared
// font cache. Copyright 2002 Lionel Ulmer, 2003-2004 Mike McCormack,
// 2004-2005 Dmitry Timoshkov and 2009 Detlef Riekenberg.
// SPDX-License-Identifier: LGPL-2.1-or-later

// The font signature represents an actual Windows charset, not the
// broader family used to classify MIME encodings.
fn cp_to_fs_bit(cp: u32) -> Option<u32> {
    let mut info = [0u32; 8];
    let ok = unsafe {
        crate::misc::gdi32::TranslateCharsetInfo(cp as usize as *const u32, info.as_mut_ptr(), 2)
    };
    (ok != 0).then_some(info[6])
}

fn font_charset(mask: u32) -> Option<(u8, u32)> {
    let mut info = [0u32; 8];
    let ok = unsafe { crate::misc::gdi32::TranslateCharsetInfo(&mask, info.as_mut_ptr(), 3) };
    (ok != 0).then_some((info[0] as u8, info[1]))
}

fn char_codepages_mask(ch: u16) -> u32 {
    // GDI's charset map is fixed. Keep its results off the inner path
    // when scanning a run of text. Only the non-Unicode MLang families
    // contribute bits. All 14 contain the complete ASCII range.
    static PAGES: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    let pages = PAGES.get_or_init(|| {
        MLANG_DATA
            .iter()
            .map(|script| script.family_codepage)
            .filter(|&cp| cp != CP_UNICODE)
            .filter_map(|cp| cp_to_fs_bit(cp).map(|bit| (cp, bit)))
            .collect()
    });
    let mut mask = 0;
    for &(cp, bit) in pages {
        if ch < 0x80
            || matches!(
                unsafe { crate::kernel32::string::wide_to_mb(cp, WC_NO_BEST_FIT_CHARS, &[ch], None) },
                Ok((_, false))
            )
        {
            mask |= bit;
        }
    }
    mask
}

unsafe fn fl_get_char_cps_impl(ch: u16, out: *mut DWORD) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, char_codepages_mask(ch));
    S_OK
}

unsafe fn fl_get_str_cps_impl(
    src: *const u16,
    src_len: i32,
    priority_cp: DWORD,
    codepages: *mut DWORD,
    ret_len: *mut i32,
) -> HRESULT {
    use crate::misc::icu::text_span;
    if (!codepages.is_null() && !text_span(codepages, 1, true))
        || (!ret_len.is_null() && !text_span(ret_len, 1, true))
    {
        return E_INVALIDARG;
    }
    if !codepages.is_null() {
        ptr::write_unaligned(codepages, 0);
    }
    if !ret_len.is_null() {
        ptr::write_unaligned(ret_len, 0);
    }
    if src_len <= 0 || !text_span(src, src_len as usize, false) {
        return E_INVALIDARG;
    }
    let mut cps = 0u32;
    let mut run = 0i32;
    for i in 0..src_len {
        let ch = ptr::read_unaligned(src.add(i as usize));
        let cp = char_codepages_mask(ch);
        if cps == 0 {
            cps = cp;
            run = i + 1;
        } else if (cps & cp) != 0 && ((priority_cp & cps) ^ (priority_cp & cp)) == 0 {
            cps &= cp;
            run = i + 1;
        } else {
            break;
        }
    }
    if !codepages.is_null() {
        ptr::write_unaligned(codepages, cps);
    }
    if !ret_len.is_null() {
        ptr::write_unaligned(ret_len, run);
    }
    S_OK
}

unsafe fn fl_cp_to_cps_impl(cp: UINT, out: *mut DWORD) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    match cp_to_fs_bit(cp) {
        Some(mask) => {
            ptr::write_unaligned(out, mask);
            S_OK
        }
        None => {
            ptr::write_unaligned(out, 0);
            E_FAIL
        }
    }
}

unsafe fn fl_cps_to_cp_impl(cps: DWORD, def_cp: UINT, out: *mut UINT) -> HRESULT {
    if !crate::misc::icu::text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, 0);
    if let Some(def_bit) = cp_to_fs_bit(def_cp) {
        if (cps & def_bit) != 0 {
            ptr::write_unaligned(out, def_cp);
            return S_OK;
        }
    }
    for bit_idx in 0..32u32 {
        let mask = 1u32 << bit_idx;
        if (cps & mask) != 0 {
            if let Some((_, cp)) = font_charset(mask) {
                ptr::write_unaligned(out, cp);
                return S_OK;
            }
        }
    }
    E_FAIL
}

unsafe extern "win64" fn fl1_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ml_qi_inner(ml_from_offset(this, OFF_FL1), riid, ppv)
}
unsafe extern "win64" fn fl1_addref(this: *mut c_void) -> ULONG {
    ml_addref_inner(ml_from_offset(this, OFF_FL1))
}
unsafe extern "win64" fn fl1_release(this: *mut c_void) -> ULONG {
    ml_release_inner(ml_from_offset(this, OFF_FL1))
}
unsafe extern "win64" fn fl_get_char_cps(_this: *mut c_void, ch: u16, out: *mut DWORD) -> HRESULT {
    fl_get_char_cps_impl(ch, out)
}
unsafe extern "win64" fn fl_get_str_cps(
    _this: *mut c_void,
    src: *const u16,
    src_len: i32,
    priority: DWORD,
    cps: *mut DWORD,
    ret_len: *mut i32,
) -> HRESULT {
    fl_get_str_cps_impl(src, src_len, priority, cps, ret_len)
}
unsafe extern "win64" fn fl_cp_to_cps(_this: *mut c_void, cp: UINT, out: *mut DWORD) -> HRESULT {
    fl_cp_to_cps_impl(cp, out)
}
unsafe extern "win64" fn fl_cps_to_cp(_this: *mut c_void, cps: DWORD, def_cp: UINT, out: *mut UINT) -> HRESULT {
    fl_cps_to_cp_impl(cps, def_cp, out)
}
// A private compatible DC lets us test candidate fonts without changing
// the caller's selected objects. The signature and glyph lookup must both
// describe the physical font, before fallback to other installed fonts.
const OBJ_FONT: u32 = 6;

struct FontProbe(usize);

impl FontProbe {
    unsafe fn new(hdc: usize) -> Option<Self> {
        if hdc == 0 || crate::misc::gdi32::GetCurrentObject(hdc, OBJ_FONT) == 0 {
            return None;
        }
        let probe = crate::misc::gdi32::CreateCompatibleDC(hdc);
        (probe != 0).then(|| Self(probe))
    }

    unsafe fn signature(&self, font: usize) -> Option<(u32, u32)> {
        use crate::misc::gdi32;
        let old = gdi32::SelectObject(self.0, font);
        if old == 0 {
            return None;
        }
        let mut sig = [0u32; 6];
        let charset = gdi32::GetTextCharsetInfo(self.0, sig.as_mut_ptr(), 0);
        gdi32::SelectObject(self.0, old);
        Some((charset, sig[4]))
    }

    unsafe fn contains(&self, font: usize, ch: u16) -> bool {
        use crate::misc::gdi32;
        let old = gdi32::SelectObject(self.0, font);
        if old == 0 {
            return false;
        }
        let mut glyph = 0;
        let n = gdi32::GetGlyphIndicesW(self.0, &ch, 1, &mut glyph, 1);
        gdi32::SelectObject(self.0, old);
        n == 1 && glyph != 0 && glyph != u16::MAX
    }
}

impl Drop for FontProbe {
    fn drop(&mut self) {
        unsafe { crate::misc::gdi32::DeleteDC(self.0) };
    }
}

unsafe extern "win64" fn fl_get_font_cps(
    _this: *mut c_void,
    hdc: HANDLE,
    hfont: HANDLE,
    out: *mut DWORD,
) -> HRESULT {
    if !out.is_null() {
        if !crate::misc::icu::text_span(out, 1, true) {
            return E_INVALIDARG;
        }
        out.write_unaligned(0);
    }
    if crate::misc::gdi32::GetObjectType(hfont as usize) != OBJ_FONT {
        return E_FAIL;
    }
    let Some(probe) = FontProbe::new(hdc as usize) else {
        return E_FAIL;
    };
    let Some((_, mask)) = probe.signature(hfont as usize) else {
        return E_FAIL;
    };
    if !out.is_null() {
        out.write_unaligned(mask);
    }
    S_OK
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FontTarget {
    Charset(u8, u32),
    Character(u16),
}

struct LinkedFont {
    source: usize,
    target: FontTarget,
    handle: usize,
}

// Both interfaces own the same cache. ReleaseFont removes a mapping, not
// a reference count, and must never delete a caller-owned source font.
static LINKED_FONTS: std::sync::Mutex<Vec<LinkedFont>> = std::sync::Mutex::new(Vec::new());

unsafe fn find_linked_font(source: usize, target: FontTarget) -> Option<usize> {
    let handle = LINKED_FONTS
        .lock()
        .unwrap()
        .iter()
        .find(|f| f.source == source && f.target == target)?
        .handle;
    // A guest can delete an HFONT directly. Never return a dead handle.
    if crate::misc::gdi32::GetObjectType(handle) == OBJ_FONT {
        Some(handle)
    } else {
        LINKED_FONTS.lock().unwrap().retain(|f| f.handle != handle);
        None
    }
}

unsafe fn create_linked_font(
    hdc: usize,
    source: usize,
    target: FontTarget,
    mut logfont: [u8; 92],
) -> Result<Option<usize>, HRESULT> {
    use crate::misc::gdi32;
    if let Some(handle) = find_linked_font(source, target) {
        return Ok(Some(handle));
    }
    let Some(probe) = FontProbe::new(hdc) else {
        return Err(E_FAIL);
    };
    let charset = match target {
        FontTarget::Charset(cs, _) => cs,
        FontTarget::Character(_) => DEFAULT_CHARSET,
    };
    let mut found = 0;
    // Searching by Unicode character (Microsoft Learn aa741044) must
    // include families that have no Windows code-page signature bit.
    let mut previous = String::new();
    let ok = gdi32::walk_font_families(hdc, charset as u32, |name, cs| {
        if name.is_empty() || previous == name || name.encode_utf16().count() >= 32 {
            return true;
        }
        previous.clear();
        previous.push_str(name);
        // LOGFONTW. Preserve the source style and height, reset the width,
        // and use the enumerated family's actual name and charset.
        logfont[4..8].fill(0);
        logfont[23] = cs;
        logfont[28..].fill(0);
        for (unit, bytes) in name.encode_utf16().zip(logfont[28..].chunks_exact_mut(2)) {
            bytes.copy_from_slice(&unit.to_le_bytes());
        }
        let font = gdi32::CreateFontIndirectW(logfont.as_ptr());
        if font == 0 {
            return true;
        }
        let matches = match target {
            FontTarget::Charset(requested, mask) => probe
                .signature(font)
                .is_some_and(|(actual, bits)| actual == u32::from(requested) && bits & mask != 0),
            FontTarget::Character(ch) => probe.contains(font, ch),
        };
        if matches {
            found = font;
            false
        } else {
            gdi32::DeleteObject(font);
            true
        }
    });
    if !ok {
        if found != 0 {
            gdi32::DeleteObject(found);
        }
        return Err(E_FAIL);
    }
    if found == 0 {
        return Ok(None);
    }

    // Do not hold the cache lock across GDI calls. Other callers can
    // finish an identical search while CoreText enumerates the family.
    let mut cache = LINKED_FONTS.lock().unwrap();
    if let Some(entry) = cache
        .iter()
        .find(|f| f.source == source && f.target == target)
    {
        let winner = entry.handle;
        drop(cache);
        gdi32::DeleteObject(found);
        return Ok(Some(winner));
    }
    if cache.try_reserve(1).is_err() {
        drop(cache);
        gdi32::DeleteObject(found);
        return Err(E_OUTOFMEMORY);
    }
    cache.push(LinkedFont {
        source,
        target,
        handle: found,
    });
    Ok(Some(found))
}

unsafe fn map_font(
    hdc: usize,
    source: usize,
    codepages: u32,
    character: Option<u16>,
    output: *mut HANDLE,
) -> HRESULT {
    use crate::misc::gdi32;
    if hdc == 0 || source == 0 {
        return E_FAIL;
    }
    if !output.is_null() && !crate::misc::icu::text_span(output, 1, true) {
        return E_INVALIDARG;
    }
    let mut logfont = [0u8; 92];
    if gdi32::GetCurrentObject(hdc, OBJ_FONT) == 0
        || gdi32::GetObjectType(source) != OBJ_FONT
        || gdi32::GetObjectW(source, 92, logfont.as_mut_ptr()) != 92
    {
        return E_FAIL;
    }
    let pages = (0..32).filter_map(|index| {
        let mask = codepages & (1u32 << index);
        if mask == 0 {
            return None;
        }
        font_charset(mask).map(|(cs, _)| FontTarget::Charset(cs, mask))
    });
    for target in pages.chain(character.map(FontTarget::Character)) {
        match create_linked_font(hdc, source, target, logfont) {
            Ok(Some(font)) => {
                if !output.is_null() {
                    output.write_unaligned(font as HANDLE);
                }
                return S_OK;
            }
            Ok(None) => {}
            Err(hr) => return hr,
        }
    }
    E_FAIL
}

unsafe extern "win64" fn fl1_map_font(
    _this: *mut c_void,
    hdc: HANDLE,
    cps: DWORD,
    src_font: HANDLE,
    dst_font: *mut HANDLE,
) -> HRESULT {
    map_font(hdc as usize, src_font as usize, cps, None, dst_font)
}

unsafe fn release_linked_font(entry: LinkedFont) -> HRESULT {
    use crate::misc::gdi32;
    if gdi32::GetObjectType(entry.handle) != OBJ_FONT {
        return E_FAIL;
    }
    if gdi32::DeleteObject(entry.handle) != 0 {
        S_OK
    } else {
        // A saved DC can still retain the object. Keep ownership so
        // ReleaseFont or ResetFontMapping can retry after RestoreDC.
        LINKED_FONTS.lock().unwrap().push(entry);
        E_FAIL
    }
}

unsafe extern "win64" fn fl_release_font(_this: *mut c_void, hfont: HANDLE) -> HRESULT {
    let mut cache = LINKED_FONTS.lock().unwrap();
    let Some(index) = cache.iter().position(|f| f.handle == hfont as usize) else {
        return E_FAIL;
    };
    let entry = cache.swap_remove(index);
    drop(cache);
    release_linked_font(entry)
}

unsafe extern "win64" fn fl_reset_font_mapping(_this: *mut c_void) -> HRESULT {
    let entries = std::mem::take(&mut *LINKED_FONTS.lock().unwrap());
    let mut result = S_OK;
    for entry in entries {
        if release_linked_font(entry) != S_OK {
            result = E_FAIL;
        }
    }
    result
}

static FL1_VTBL: FontLinkVtbl = FontLinkVtbl {
    qi: fl1_qi,
    addref: fl1_addref,
    release: fl1_release,
    get_char_cps: fl_get_char_cps,
    get_str_cps: fl_get_str_cps,
    cp_to_cps: fl_cp_to_cps,
    cps_to_cp: fl_cps_to_cp,
    get_font_cps: fl_get_font_cps,
    map_font: fl1_map_font,
    release_font: fl_release_font,
    reset_font_mapping: fl_reset_font_mapping,
};

unsafe extern "win64" fn fl2_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ml_qi_inner(ml_from_offset(this, OFF_FL2), riid, ppv)
}
unsafe extern "win64" fn fl2_addref(this: *mut c_void) -> ULONG {
    ml_addref_inner(ml_from_offset(this, OFF_FL2))
}
unsafe extern "win64" fn fl2_release(this: *mut c_void) -> ULONG {
    ml_release_inner(ml_from_offset(this, OFF_FL2))
}
unsafe extern "win64" fn fl2_map_font(
    _this: *mut c_void,
    hdc: HANDLE,
    cps: DWORD,
    ch: u16,
    out_font: *mut HANDLE,
) -> HRESULT {
    if hdc.is_null() {
        return E_FAIL;
    }
    if cps == 0 && out_font.is_null() {
        return E_INVALIDARG;
    }
    if cps == 0 && (0xd800..=0xdfff).contains(&ch) {
        return E_FAIL;
    }
    let source = crate::misc::gdi32::GetCurrentObject(hdc as usize, OBJ_FONT);
    map_font(
        hdc as usize,
        source,
        cps,
        (cps == 0).then_some(ch),
        out_font,
    )
}

unsafe extern "win64" fn fl2_get_font_unicode_ranges(
    _this: *mut c_void,
    hdc: HANDLE,
    pui_ranges: *mut UINT,
    p_uranges: *mut UNICODERANGE,
) -> HRESULT {
    use crate::misc::icu::text_span;
    if !text_span(pui_ranges, 1, true) {
        return E_INVALIDARG;
    }
    // GDI takes no destination size. A single snapshot avoids a race
    // between the usual size and data queries if a DC changes font.
    // At most every other BMP code unit can start a disjoint WCRANGE.
    const MAX_WORDS: usize = 4 + 65536 / 2;
    let mut glyphset = Vec::<u32>::new();
    if glyphset.try_reserve_exact(MAX_WORDS).is_err() {
        return E_OUTOFMEMORY;
    }
    let bytes = crate::misc::gdi32::GetFontUnicodeRanges(hdc as usize, glyphset.as_mut_ptr().cast())
        as usize;
    if !(16..=MAX_WORDS * 4).contains(&bytes) {
        return E_FAIL;
    }
    glyphset.set_len(bytes / 4);
    let total = glyphset[3] as usize;
    if total != glyphset.len() - 4 {
        return E_FAIL;
    }
    if p_uranges.is_null() {
        pui_ranges.write_unaligned(total as u32);
        return S_OK;
    }
    // Microsoft Learn aa741041 and aa767886 define an input capacity
    // and an inclusive high endpoint. Never overrun a short guest array.
    let count = total.min(pui_ranges.read_unaligned() as usize);
    if !text_span(p_uranges, count, true) {
        return E_FAIL;
    }
    for (index, &range) in glyphset[4..4 + count].iter().enumerate() {
        let wcFrom = range as u16;
        let glyphs = (range >> 16) as u16;
        let Some(wcTo) = glyphs.checked_sub(1).and_then(|n| wcFrom.checked_add(n)) else {
            return E_FAIL;
        };
        p_uranges
            .add(index)
            .write_unaligned(UNICODERANGE { wcFrom, wcTo });
    }
    pui_ranges.write_unaligned(count as u32);
    S_OK
}

unsafe extern "win64" fn fl2_get_script_font_info(
    _this: *mut c_void,
    sid: u8,
    flags: DWORD,
    pui_fonts: *mut UINT,
    p_script_font: *mut SCRIPTFONTINFO,
) -> HRESULT {
    if !crate::misc::icu::text_span(pui_fonts, 1, true) {
        return E_INVALIDARG;
    }
    let effective = if flags == 0 { SCRIPTCONTF_PROPORTIONAL_FONT } else { flags };
    let cap = if p_script_font.is_null() {
        0
    } else {
        let count = MLANG_DATA.iter().filter(|s| s.sid == sid).count();
        let cap = count.min(pui_fonts.read_unaligned() as usize);
        if !crate::misc::icu::text_span(p_script_font, cap, true) {
            return E_INVALIDARG;
        }
        cap
    };
    let mut written = 0usize;
    for s in MLANG_DATA {
        if s.sid == sid {
            if !p_script_font.is_null() {
                if written >= cap {
                    break;
                }
                let mut info = SCRIPTFONTINFO {
                    scripts: 1i64 << (s.sid as u32),
                    wszFont: [0; MAX_MIMEFACE_NAME],
                };
                if effective == SCRIPTCONTF_FIXED_FONT {
                    write_wbuf(&mut info.wszFont, s.fixed_font);
                } else {
                    write_wbuf(&mut info.wszFont, s.proportional_font);
                }
                ptr::write_unaligned(p_script_font.add(written), info);
            }
            written += 1;
        }
    }
    ptr::write_unaligned(pui_fonts, written as UINT);
    S_OK
}
unsafe extern "win64" fn fl2_cp_to_script_id(_this: *mut c_void, cp: UINT, p_sid: *mut u8) -> HRESULT {
    if cp == CP_UNICODE {
        return E_FAIL;
    }
    for s in MLANG_DATA {
        if s.family_codepage == cp {
            if !p_sid.is_null() {
                if !crate::misc::icu::text_span(p_sid, 1, true) {
                    return E_INVALIDARG;
                }
                ptr::write_unaligned(p_sid, s.sid);
            }
            return S_OK;
        }
    }
    E_FAIL
}

static FL2_VTBL: FontLink2Vtbl = FontLink2Vtbl {
    qi: fl2_qi,
    addref: fl2_addref,
    release: fl2_release,
    get_char_cps: fl_get_char_cps,
    get_str_cps: fl_get_str_cps,
    cp_to_cps: fl_cp_to_cps,
    cps_to_cp: fl_cps_to_cp,
    get_font_cps: fl_get_font_cps,
    release_font: fl_release_font,
    reset_font_mapping: fl_reset_font_mapping,
    map_font: fl2_map_font,
    get_font_unicode_ranges: fl2_get_font_unicode_ranges,
    get_script_font_info: fl2_get_script_font_info,
    cp_to_script_id: fl2_cp_to_script_id,
};

// --- IMLangLineBreakConsole ---

unsafe extern "win64" fn lb_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ml_qi_inner(ml_from_offset(this, OFF_LB), riid, ppv)
}
unsafe extern "win64" fn lb_addref(this: *mut c_void) -> ULONG {
    ml_addref_inner(ml_from_offset(this, OFF_LB))
}
unsafe extern "win64" fn lb_release(this: *mut c_void) -> ULONG {
    ml_release_inner(ml_from_offset(this, OFF_LB))
}

// Microsoft Learn aa741035, aa741036 and aa741037. Wine 12.0-rc2
// include/mlang.idl supplies the ABI. Its wide implementation always
// returns the full length, even when the string exceeds the column limit.
// The ML object variant is explicitly documented as unimplemented.
unsafe extern "win64" fn lb_break_line_ml(
    _this: *mut c_void,
    _src: *mut c_void,
    _pos: i32,
    _len: i32,
    _min_col: i32,
    _max_col: i32,
    _line_len: *mut i32,
    _skip_len: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

struct ConsoleBreak(*mut c_void);

impl ConsoleBreak {
    fn new(kind: i32, locale: &std::ffi::CStr, text: &[u16]) -> Result<Self, HRESULT> {
        let mut error = 0;
        let iter = unsafe {
            crate::misc::icu::ubrk_open(
                kind,
                locale.as_ptr(),
                text.as_ptr(),
                text.len() as i32,
                &mut error,
            )
        };
        if iter.is_null() {
            return Err(if error == crate::misc::icu::U_MEMORY_ALLOCATION_ERROR {
                E_OUTOFMEMORY
            } else {
                E_FAIL
            });
        }
        Ok(Self(iter))
    }
}

impl Drop for ConsoleBreak {
    fn drop(&mut self) {
        unsafe { crate::misc::icu::ubrk_close(self.0) };
    }
}

// A grapheme is displayed as one cluster. A combining mark or joiner
// contributes no extra width. F and W are the full-width and wide East
// Asian Width values. Emoji presentation also occupies two cells.
fn console_width(cluster: &[u16]) -> usize {
    use crate::misc::icu::{u_charType, u_getIntPropertyValue, u_hasBinaryProperty};
    if let [0..=0x7f] = cluster {
        return 1;
    }
    let mut width = 0;
    let emoji_style = cluster.contains(&0xfe0f);
    for scalar in char::decode_utf16(cluster.iter().copied()) {
        let cp = scalar.unwrap_or(char::REPLACEMENT_CHARACTER) as i32;
        unsafe {
            if matches!(u_charType(cp), 6 | 7 | 16) {
                continue;
            }
            if matches!(u_getIntPropertyValue(cp, 0x1004), 3 | 5)
                || u_hasBinaryProperty(cp, 58) != 0
                || (emoji_style && u_hasBinaryProperty(cp, 57) != 0)
            {
                return 2;
            }
        }
        width = 1;
    }
    width
}

fn console_space(unit: u16) -> bool {
    // Exclude NBSP, FIGURE SPACE, and NARROW NO-BREAK SPACE.
    matches!(unit, 9 | 0x20 | 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200b | 0x205f | 0x3000)
}

// Return two positions in the source, the end of displayable content
// and the start of the next line. Keep all calculations in UTF-16 here.
fn console_line(locale: u32, units: &[u16], columns: usize) -> Result<(usize, usize), HRESULT> {
    use crate::misc::icu::{ubrk_isBoundary, ubrk_next, ubrk_preceding};
    let hard = units
        .iter()
        .position(|&u| matches!(u, 0x0a..=0x0d | 0x85 | 0x2028 | 0x2029))
        .unwrap_or(units.len());
    let after = match &units[hard..] {
        [13, 10, ..] => hard + 2,
        [] => hard,
        _ => hard + 1,
    };
    if hard == 0 {
        return Ok((0, after));
    }
    let resolved = crate::kernel32::string::resolve_lcid(locale).ok_or(E_FAIL)?;
    let locale = std::ffi::CString::new(resolved.icu_id).map_err(|_| E_FAIL)?;
    let text = &units[..hard];
    if text.iter().any(|&u| u > 0x7f) && !crate::misc::icu::has_console_layout() {
        return Err(E_FAIL);
    }
    let mut limit = 0;
    let mut width = 0;
    let graphemes = ConsoleBreak::new(0, &locale, text)?;
    while limit < hard {
        let next = unsafe { ubrk_next(graphemes.0) };
        if next <= limit as i32 || next as usize > hard {
            return Err(E_FAIL);
        }
        width += console_width(&text[limit..next as usize]);
        if width > columns {
            break;
        }
        limit = next as usize;
    }
    drop(graphemes);
    if limit == hard {
        return Ok((hard, after));
    }
    if limit == 0 && !console_space(text[0]) {
        // No complete glyph fits. Never split a surrogate pair or
        // report success without consuming any input.
        return Err(E_FAIL);
    }
    let mut line = limit;
    if limit > 0 && !console_space(text[limit]) && !console_space(text[limit - 1]) {
        // ICU uses the locale's line rules (including dictionary-based
        // breaks). A single word wider than the console is hard wrapped
        // at the last complete grapheme that fits.
        let lines = ConsoleBreak::new(2, &locale, text)?;
        if unsafe { ubrk_isBoundary(lines.0, limit as i32) } == 0 {
            let boundary = unsafe { ubrk_preceding(lines.0, limit as i32) };
            if boundary > 0 && boundary as usize <= limit {
                line = boundary as usize;
            }
        }
    }
    while line > 0 && console_space(text[line - 1]) {
        line -= 1;
    }
    let mut next = line;
    while next < hard && console_space(text[next]) {
        next += 1;
    }
    Ok((line, if next == hard { after } else { next }))
}

unsafe extern "win64" fn lb_break_line_w(
    _this: *mut c_void,
    locale: u32,
    src: *const u16,
    cch_src: i32,
    max_cols: i32,
    pcch_line: *mut i32,
    pcch_skip: *mut i32,
) -> HRESULT {
    use crate::misc::icu::{checked_wide_input, text_span};
    if cch_src < 0
        || max_cols <= 0
        || !text_span(pcch_line, 1, true)
        || !text_span(pcch_skip, 1, true)
    {
        return E_INVALIDARG;
    }
    let text = match checked_wide_input(src, cch_src) {
        Ok(text) => text,
        Err(crate::misc::icu::U_MEMORY_ALLOCATION_ERROR) => return E_OUTOFMEMORY,
        Err(_) => return E_INVALIDARG,
    };
    let (line, next) = match console_line(locale, &text, max_cols as usize) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    pcch_line.write_unaligned(line as i32);
    pcch_skip.write_unaligned((next - line) as i32);
    S_OK
}

fn console_decode(page: u32, bytes: &[u8]) -> Result<Vec<u16>, HRESULT> {
    use crate::kernel32::string::mb_to_wide;
    match page {
        CP_UNICODE | CP_UTF16BE => {
            if bytes.len() % 2 != 0 {
                return Err(E_FAIL);
            }
            let order = if page == CP_UNICODE {
                u16::from_le_bytes
            } else {
                u16::from_be_bytes
            };
            let mut units = Vec::new();
            units
                .try_reserve_exact(bytes.len() / 2)
                .map_err(|_| E_OUTOFMEMORY)?;
            units.extend(bytes.chunks_exact(2).map(|pair| order([pair[0], pair[1]])));
            Ok(units)
        }
        _ if mime_converter_name(page).is_some() => MimeConverter::open(page)?.decode(bytes),
        50220..=50222 => {
            let sjis = jis_to_sjis(bytes, page).ok_or(E_FAIL)?;
            unsafe { mb_to_wide(932, 8, &sjis) }.map_err(|_| E_FAIL)
        }
        _ => {
            // MB_ERR_INVALID_CHARS prevents a truncated UTF-8 or DBCS
            // sequence from being treated as a legal split point.
            let flags = if matches!(page, 42 | CP_UTF7) { 0 } else { 8 };
            unsafe { mb_to_wide(page, flags, bytes) }.map_err(|_| E_FAIL)
        }
    }
}

// BreakLineA measures its outputs in original source bytes. Counting the
// input lead bytes preserves alternate encodings that do not round-trip.
fn console_byte_position(
    page: u32,
    bytes: &[u8],
    units: &[u16],
    end: usize,
) -> Result<usize, HRESULT> {
    use crate::kernel32::string::{encode_utf16_to_cp, IsDBCSLeadByteEx};
    if end == units.len() {
        return Ok(bytes.len());
    }
    if end == 0 {
        return Ok(0);
    }
    let prefix = &units[..end];
    match page {
        CP_UNICODE | CP_UTF16BE => Ok(end * 2),
        CP_UTF8 => char::decode_utf16(prefix.iter().copied())
            .try_fold(0, |n, c| c.map(|c| n + c.len_utf8()).map_err(|_| E_FAIL)),
        CP_UTF7 | 50220..=50222 => {
            // A stateful shift may span the proposed break. Only accept
            // a restartable byte boundary, so the next call can decode
            // the remaining string without the discarded shift state.
            let encoded = if page == CP_UTF7 {
                encode_utf16_to_cp(page, prefix, None)
                    .map_err(|_| E_FAIL)?
                    .0
            } else {
                jis_from_unicode(prefix.to_vec(), WC_NO_BEST_FIT_CHARS).ok_or(E_FAIL)?
            };
            if bytes.starts_with(&encoded)
                && console_decode(page, &bytes[encoded.len()..])? == units[end..]
            {
                Ok(encoded.len())
            } else {
                log::warn!("IMLangLineBreakConsole::BreakLineA cannot restart code page {page} at the requested break");
                Err(E_FAIL)
            }
        }
        _ if mime_converter_name(page).is_some() => {
            let converter = MimeConverter::open(page)?;
            let encoded = converter.encode(prefix)?;
            if bytes.starts_with(&encoded) && converter.decode(&bytes[encoded.len()..])? == units[end..] {
                Ok(encoded.len())
            } else {
                Err(E_FAIL)
            }
        }
        _ if bytes.len() == units.len() => Ok(end),
        _ => {
            let mut pos = 0;
            for _ in prefix {
                let byte = *bytes.get(pos).ok_or(E_FAIL)?;
                pos += 1 + usize::from(unsafe { IsDBCSLeadByteEx(page, byte) } != 0);
            }
            if pos <= bytes.len() && console_decode(page, &bytes[..pos])? == prefix {
                Ok(pos)
            } else {
                Err(E_FAIL)
            }
        }
    }
}

unsafe extern "win64" fn lb_break_line_a(
    _this: *mut c_void,
    locale: u32,
    cp: UINT,
    src: *const u8,
    cch_src: i32,
    max_cols: i32,
    pcch_line: *mut i32,
    pcch_skip: *mut i32,
) -> HRESULT {
    use crate::misc::icu::text_span;
    if cch_src < 0
        || max_cols <= 0
        || !text_span(src, cch_src as usize, false)
        || !text_span(pcch_line, 1, true)
        || !text_span(pcch_skip, 1, true)
    {
        return E_INVALIDARG;
    }
    let bytes = if cch_src == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(src, cch_src as usize)
    };
    let page = if cp == 50932 {
        detect_japanese_code(bytes)
    } else {
        cp
    };
    let page = crate::kernel32::string::resolve_cp(if page == 51932 { 20932 } else { page });
    let result = console_decode(page, bytes).and_then(|units| {
        let (line, next) = console_line(locale, &units, max_cols as usize)?;
        let first = console_byte_position(page, bytes, &units, line)?;
        let second = if line == next {
            first
        } else {
            console_byte_position(page, bytes, &units, next)?
        };
        if first > second || second > bytes.len() {
            return Err(E_FAIL);
        }
        Ok((first, second))
    });
    let (line, next) = match result {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    pcch_line.write_unaligned(line as i32);
    pcch_skip.write_unaligned((next - line) as i32);
    S_OK
}

static LB_VTBL: LineBreakVtbl = LineBreakVtbl {
    qi: lb_qi,
    addref: lb_addref,
    release: lb_release,
    break_line_ml: lb_break_line_ml,
    break_line_w: lb_break_line_w,
    break_line_a: lb_break_line_a,
};

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum MlangClassKind {
    MultiLanguage,
    ConvertCharset,
}

#[repr(C)]
struct MlangCfVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    addref: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    release: unsafe extern "win64" fn(*mut c_void) -> ULONG,
    create_instance: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut c_void, BOOL) -> HRESULT,
}

#[repr(C)]
struct MlangClassFactory {
    vtbl: *const MlangCfVtbl,
    refs: AtomicI32,
    kind: MlangClassKind,
}

static MLANG_CF_VTBL: MlangCfVtbl = MlangCfVtbl {
    qi: cf_qi,
    addref: cf_addref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

unsafe extern "win64" fn cf_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IClassFactory {
        cf_addref(this);
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cf_addref(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const MlangClassFactory);
    (obj.refs.fetch_add(1, Ordering::AcqRel) + 1) as ULONG
}

unsafe extern "win64" fn cf_release(this: *mut c_void) -> ULONG {
    let obj = &*(this as *const MlangClassFactory);
    let r = obj.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if r <= 0 {
        drop(Box::from_raw(this as *mut MlangClassFactory));
        return 0;
    }
    r as ULONG
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if !crate::misc::icu::text_span(riid, 1, false) {
        return E_INVALIDARG;
    }
    let cf = &*(this as *const MlangClassFactory);
    match cf.kind {
        MlangClassKind::MultiLanguage => {
            let ml = Box::into_raw(MultiLanguageObj::new());
            let hr = ml_qi_inner(ml, riid, ppv);
            ml_release_inner(ml);
            hr
        }
        MlangClassKind::ConvertCharset => {
            let cc = ConvertCharsetObj::create();
            let hr = cc_qi(cc, riid, ppv);
            cc_release(cc);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(_this: *mut c_void, lock: BOOL) -> HRESULT {
    if lock != 0 {
        MODULE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        MODULE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_mlang_vtables();
    if !crate::misc::icu::text_span(ppv, 1, true) {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !crate::misc::icu::text_span(rclsid, 1, false)
        || !crate::misc::icu::text_span(riid, 1, false)
    {
        return E_INVALIDARG;
    }
    let clsid = ptr::read_unaligned(rclsid);
    let kind = if clsid == CLSID_CMultiLanguage {
        MlangClassKind::MultiLanguage
    } else if clsid == CLSID_CMLangConvertCharset {
        MlangClassKind::ConvertCharset
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let iid = ptr::read_unaligned(riid);
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    let cf = Box::new(MlangClassFactory {
        vtbl: &MLANG_CF_VTBL,
        refs: AtomicI32::new(1),
        kind,
    });
    ptr::write_unaligned(ppv, Box::into_raw(cf) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_LOCKS.load(Ordering::Acquire) == 0 {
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
    use crate::misc::oleaut32::SysFreeString;

    #[test]
    fn struct_layouts_match_windows_abi() {
        assert_eq!(std::mem::size_of::<MIMECPINFO>(), 572);
        assert_eq!(std::mem::size_of::<MIMECSETINFO>(), 108);
        assert_eq!(std::mem::size_of::<RFC1766INFO>(), 80);
        assert_eq!(std::mem::size_of::<SCRIPTINFO>(), 232);
        assert_eq!(std::mem::size_of::<SCRIPTFONTINFO>(), 72);
        assert_eq!(std::mem::size_of::<UNICODERANGE>(), 4);
        assert_eq!(std::mem::size_of::<DetectEncodingInfo>(), 16);
    }

    #[test]
    fn convert_inet_utf8_utf16_and_latin1() {
        unsafe {
            assert_eq!(IsConvertINetStringAvailable(65001, 1200), S_OK);
            assert_eq!(IsConvertINetStringAvailable(1252, 65001), S_OK);
            assert_eq!(IsConvertINetStringAvailable(999999, 65001), S_FALSE);

            let src = "Héllo 世界";
            let mut src_len = src.len() as i32;
            let mut dst_len = 0i32;
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    ptr::null_mut(),
                    CP_UTF8,
                    src.as_ptr(),
                    &mut src_len,
                    ptr::null_mut(),
                    &mut dst_len,
                ),
                S_OK
            );
            assert_eq!(dst_len, 8);
            let mut wbuf = vec![0u16; dst_len as usize];
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    ptr::null_mut(),
                    CP_UTF8,
                    src.as_ptr(),
                    &mut src_len,
                    wbuf.as_mut_ptr(),
                    &mut dst_len,
                ),
                S_OK
            );
            assert_eq!(String::from_utf16_lossy(&wbuf), src);

            // Round-trip back to UTF-8
            let mut out_len = 0i32;
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    ptr::null_mut(),
                    CP_UTF8,
                    wbuf.as_ptr(),
                    &mut dst_len,
                    ptr::null_mut(),
                    &mut out_len,
                ),
                S_OK
            );
            let mut obuf = vec![0u8; out_len as usize];
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    ptr::null_mut(),
                    CP_UTF8,
                    wbuf.as_ptr(),
                    &mut dst_len,
                    obuf.as_mut_ptr(),
                    &mut out_len,
                ),
                S_OK
            );
            assert_eq!(std::str::from_utf8(&obuf).unwrap(), src);

            // ISO-8859-1 -> UTF-8 via ConvertINetString
            let latin1 = [b'c', b'a', b'f', 0xE9]; // "café"
            let mut s_len = latin1.len() as i32;
            let mut d_len = 32i32;
            let mut out_utf8 = vec![0u8; 32];
            assert_eq!(
                ConvertINetString(
                    ptr::null_mut(),
                    28591,
                    CP_UTF8,
                    latin1.as_ptr(),
                    &mut s_len,
                    out_utf8.as_mut_ptr(),
                    &mut d_len,
                ),
                S_OK
            );
            assert_eq!(std::str::from_utf8(&out_utf8[..d_len as usize]).unwrap(), "café");
        }
    }

    #[test]
    fn convert_inet_short_buffers_and_size_queries_follow_nls() {
        unsafe {
            let mode = ptr::null_mut();
            let source = [97u16, 98, 99, 0];
            let mut bytes = [0x55u8; 8];
            let mut src_len = 4;
            let mut dest_len = 0;
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    mode, 1252, source.as_ptr(), &mut src_len, bytes.as_mut_ptr(), &mut dest_len,
                ),
                S_OK
            );
            assert_eq!((src_len, dest_len), (4, 4));
            assert_eq!(bytes, [0x55; 8]);
            dest_len = 3;
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    mode, 1252, source.as_ptr(), &mut src_len, bytes.as_mut_ptr(), &mut dest_len,
                ),
                E_FAIL
            );
            assert_eq!((src_len, dest_len), (0, 0));
            assert_eq!(&bytes[..4], b"abcU");
            src_len = -1;
            dest_len = 8;
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    mode, 1252, source.as_ptr(), &mut src_len, bytes.as_mut_ptr(), &mut dest_len,
                ),
                S_OK
            );
            assert_eq!((src_len, dest_len), (3, 3));
            assert_eq!(&bytes[..4], b"abcU");
            let mut wide = [0x5555u16; 4];
            src_len = -1;
            dest_len = 2;
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    mode, 1252, c"abc".as_ptr().cast(), &mut src_len, wide.as_mut_ptr(), &mut dest_len,
                ),
                E_FAIL
            );
            assert_eq!((src_len, dest_len), (3, 0));
            assert_eq!(wide, [97, 98, 0x5555, 0x5555]);
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    mode, 1252, c"abc".as_ptr().cast(), &mut src_len, wide.as_mut_ptr(), &mut dest_len,
                ),
                S_OK
            );
            assert_eq!(dest_len, 3);
            assert_eq!(wide, [97, 98, 0x5555, 0x5555]);
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    mode, 1252, c"abc".as_ptr().cast(), &mut src_len, wide.as_mut_ptr(), ptr::null_mut(),
                ),
                E_FAIL
            );
            assert_eq!(IsConvertINetStringAvailable(1252, 932), S_FALSE);
            assert_eq!(IsConvertINetStringAvailable(CP_UTF7, 932), S_OK);
        }
    }

    #[test]
    fn convert_inet_utf7_preserves_direct_nuls_and_final_pair() {
        unsafe {
            let mode = ptr::null_mut();
            let source: Vec<u16> = "A+!\t@\0B".encode_utf16().collect();
            let expected = b"A+-+ACE-\t+AEA-\0B";
            let mut bytes = [0xccu8; 24];
            let mut odd = [u64::MAX; 4];
            let wide = odd.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let mut counts = [u64::MAX; 2];
            let n = counts.as_mut_ptr().cast::<u8>().add(1).cast::<i32>();
            let cap = n.add(1);
            n.write_unaligned(source.len() as i32);
            cap.write_unaligned(24);
            assert_eq!(
                ConvertINetUnicodeToMultiByte(mode, CP_UTF7, source.as_ptr(), n, bytes.as_mut_ptr(), cap),
                S_OK
            );
            assert_eq!(cap.read_unaligned(), expected.len() as i32);
            assert_eq!(&bytes[..expected.len()], expected);
            assert_eq!(bytes[expected.len()], 0xcc);
            assert_eq!(
                ConvertINetMultiByteToUnicode(mode, CP_UTF7, bytes.as_ptr(), cap, wide, n),
                S_OK
            );
            assert_eq!(n.read_unaligned(), source.len() as i32);
            for (i, &u) in source.iter().enumerate() {
                assert_eq!(wide.add(i).read_unaligned(), u);
            }
            assert_eq!(wide.add(source.len()).read_unaligned(), 0xffff);
            wide.write_unaligned(0x4f60);
            n.write_unaligned(1);
            cap.write_unaligned(4);
            bytes.fill(0xcc);
            assert_eq!(
                ConvertINetUnicodeToMultiByte(mode, CP_UTF7, wide, n, bytes.as_mut_ptr(), cap),
                E_FAIL
            );
            assert_eq!((n.read_unaligned(), cap.read_unaligned()), (0, 0));
            assert_eq!(&bytes[..5], b"+T2\xcc\xcc");
        }
    }

    #[test]
    fn convert_inet_utf16_byte_orders_allow_overlapping_odd_addresses() {
        unsafe {
            let mut storage = [u64::MAX; 2];
            let start = storage.as_mut_ptr().cast::<u8>().add(1);
            let source = [0u8, 65, 0xd8, 0x3d, 0xde, 0, 0, 0];
            ptr::copy_nonoverlapping(source.as_ptr(), start, source.len());
            let wide = start.add(2).cast::<u16>();
            let (mut n, mut cap) = (-1, 3);
            assert_eq!(
                ConvertINetMultiByteToUnicode(
                    ptr::null_mut(), CP_UTF16BE, start, &mut n, wide, &mut cap,
                ),
                S_OK
            );
            assert_eq!((n, cap), (6, 3));
            assert_eq!(crate::misc::icu::checked_wide_input(wide, 3).unwrap(), [65, 0xd83d, 0xde00]);
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    ptr::null_mut(), CP_UTF16BE, wide, &mut cap, start, &mut n,
                ),
                S_OK
            );
            assert_eq!((n, cap), (6, 3));
            assert_eq!(std::slice::from_raw_parts(start, 6), &source[..6]);
            assert_eq!(start.add(8).read(), 0xff);
        }
    }

    #[test]
    fn convert_inet_jis_kana_and_escape_boundaries() {
        unsafe {
            let mode = ptr::null_mut();
            let source: Vec<u16> = "Xｶﾞﾊﾟｳﾞ日\r\nﾃY".encode_utf16().collect();
            let normalized: Vec<u16> = "Xガパヴ日\r\nテY".encode_utf16().collect();
            let expected = b"X\x1b$B%,%Q%tF|\x1b(B\r\n\x1b$B%F\x1b(BY";
            let mut bytes = [0xccu8; 40];
            for cp in 50220..=50222 {
                let mut n = source.len() as i32;
                for limit in [0, 10, expected.len()] {
                    let mut cap = limit as i32;
                    bytes.fill(0xcc);
                    assert_eq!(
                        ConvertINetUnicodeToMultiByte(
                            mode, cp, source.as_ptr(), &mut n, bytes.as_mut_ptr(), &mut cap,
                        ),
                        S_OK
                    );
                    assert_eq!(cap as usize, expected.len());
                    assert_eq!(n as usize, source.len());
                    if limit < expected.len() {
                        assert_eq!(bytes, [0xcc; 40]);
                    } else {
                        assert_eq!(&bytes[..limit], expected);
                        assert_eq!(bytes[limit], 0xcc);
                    }
                }
                for decoder in [cp, 50932] {
                    let mut storage = [u64::MAX; 4];
                    let dst = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                    let mut count = expected.len() as i32;
                    let mut cap = 14;
                    assert_eq!(
                        ConvertINetMultiByteToUnicode(
                            mode, decoder, bytes.as_ptr(), &mut count, dst, &mut cap,
                        ),
                        S_OK
                    );
                    assert_eq!(cap as usize, normalized.len());
                    for (i, &unit) in normalized.iter().enumerate() {
                        assert_eq!(dst.add(i).read_unaligned(), unit);
                    }
                    assert_eq!(dst.add(normalized.len()).read_unaligned(), 0xffff);
                }
            }
            for (cp, input) in [(50221, b"\x1b(I1\x1b(B" as &[u8]), (50222, b"\x0e1\x0f")] {
                let (mut n, mut cap, mut out) = (input.len() as i32, 1, 0);
                assert_eq!(
                    ConvertINetMultiByteToUnicode(mode, cp, input.as_ptr(), &mut n, &mut out, &mut cap),
                    S_OK
                );
                assert_eq!((cap, out), (1, 0xff71));
            }
            for input in [b"X\x1b" as &[u8], b"\x1b$", b"\x1b$B!", b"\x1b$B !", b"\x1b$D"] {
                let (mut n, mut cap, mut out) = (input.len() as i32, 1, 0xffff);
                assert_eq!(
                    ConvertINetMultiByteToUnicode(
                        mode, 50220, input.as_ptr(), &mut n, &mut out, &mut cap,
                    ),
                    E_FAIL
                );
                assert_eq!((cap, out), (0, 0xffff));
            }
        }
    }

    #[test]
    fn convert_inet_string_counts_bytes_at_unicode_boundaries() {
        unsafe {
            let mode = ptr::null_mut();
            let mut bytes = [0xccu8; 8];
            let mut n = 2;
            let mut cap = 1;
            assert_eq!(
                ConvertINetString(
                    mode, 1252, CP_UNICODE, b"ab".as_ptr(), &mut n, bytes.as_mut_ptr(), &mut cap,
                ),
                E_FAIL
            );
            assert_eq!((n, cap, bytes), (2, 0, [0xcc; 8]));
            cap = 3;
            assert_eq!(
                ConvertINetString(
                    mode, 1252, CP_UNICODE, b"ab".as_ptr(), &mut n, bytes.as_mut_ptr(), &mut cap,
                ),
                E_FAIL
            );
            assert_eq!((n, cap, &bytes[..3]), (2, 0, &b"a\0\xcc"[..]));
            cap = 5;
            assert_eq!(
                ConvertINetString(
                    mode, 1252, CP_UNICODE, b"ab".as_ptr(), &mut n, bytes.as_mut_ptr(), &mut cap,
                ),
                S_OK
            );
            assert_eq!((n, cap, &bytes[..5]), (2, 4, &b"a\0b\0\xcc"[..]));
            let mut back = [0xcc; 4];
            n = 3;
            assert_eq!(
                ConvertINetString(
                    mode, CP_UNICODE, 1252, bytes.as_ptr(), &mut n, back.as_mut_ptr(), &mut cap,
                ),
                E_FAIL
            );
            assert_eq!((n, cap, back), (3, 0, [0xcc; 4]));
            n = 4;
            cap = 4;
            assert_eq!(
                ConvertINetString(
                    mode, CP_UNICODE, 1252, bytes.as_ptr(), &mut n, back.as_mut_ptr(), &mut cap,
                ),
                S_OK
            );
            assert_eq!((n, cap, &back), (4, 2, b"ab\xcc\xcc"));
        }
    }

    #[test]
    fn convert_inet_japanese_euc_alias_and_detection() {
        unsafe {
            let utf16 = ['あ' as u16, 'イ' as u16, 'ｳ' as u16, '日' as u16];
            let euc = b"\xa4\xa2\xa5\xa4\x8e\xb3\xc6\xfc";
            for cp in [20932, 51932] {
                let mut n = 4;
                let mut dst = [0xcc; 9];
                let mut size = 9;
                assert_eq!(
                    ConvertINetUnicodeToMultiByte(
                        ptr::null_mut(), cp, utf16.as_ptr(), &mut n, dst.as_mut_ptr(), &mut size,
                    ),
                    S_OK
                );
                assert_eq!(size, 8);
                assert_eq!(&dst[..8], euc);
                assert_eq!(dst[8], 0xcc);
            }
            for cp in [20932, 51932, 50932] {
                let mut n = 8;
                let mut wide = [0u16; 4];
                let mut size = 4;
                assert_eq!(
                    ConvertINetMultiByteToUnicode(
                        ptr::null_mut(), cp, euc.as_ptr(), &mut n, wide.as_mut_ptr(), &mut size,
                    ),
                    S_OK
                );
                assert_eq!((n, size, wide), (8, 4, utf16));
            }
        }
    }

    #[test]
    fn named_entity_table_matches_libxml_html4_pairs() {
        // FNV-1a of each little-endian code unit and NUL-terminated name,
        // computed from the pinned, ordered html40EntitiesTable rows.
        assert_eq!(HTML_ENTITY_NAMES.len(), 253);
        assert!(HTML_ENTITY_NAMES.windows(2).all(|p| p[0].0 < p[1].0));
        let mut fingerprint = 0xcbf2_9ce4_8422_2325u64;
        for &(unit, name) in HTML_ENTITY_NAMES {
            let ch = char::from_u32(unit as u32).unwrap();
            assert_eq!(html_entity_name(ch), Some(name));
            for b in unit.to_le_bytes().into_iter().chain(name.bytes()).chain([0]) {
                fingerprint = (fingerprint ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
        }
        assert_eq!(fingerprint, 0xc969_f091_9e0d_f4ed);
        assert_eq!(html_entity_name('\''), Some("apos"));
        assert_eq!(html_entity_name('é'), Some("eacute"));
        assert_eq!(html_entity_name('Π'), Some("Pi"));
        assert_eq!(html_entity_name('≠'), Some("ne"));
        assert_eq!(html_entity_name('♦'), Some("diams"));
        assert_eq!(html_entity_name('🙂'), None);
    }

    #[test]
    fn convert_from_unicode_ex_substitutes_whole_scalars_and_counts_input() {
        unsafe {
            for (cp, text, flags, replacement, expected) in [
                (932, "¥", 0, "", "\\"),
                (932, "¥", MLCONVCHARF_NOBESTFITCHARS, "", "?"),
                (20127, "é€🙂", MLCONVCHARF_NAME_ENTITIZE, "", "&eacute;&euro;&#128578;"),
                (20127, "é€🙂", MLCONVCHARF_NCR_ENTITIZE, "", "&#233;&#8364;&#128578;"),
                (1252, "x雪🙂", MLCONVCHARF_USEDEFCHAR, "[?]", "x[?][?]"),
                (1252, "雪🙂", MLCONVCHARF_USEDEFCHAR, "", ""),
                (1252, "雪", MLCONVCHARF_USEDEFCHAR, "雪", "?"),
            ] {
                let units: Vec<_> = text.encode_utf16().collect();
                let fallback: Vec<_> = replacement.encode_utf16().chain([0]).collect();
                let mut bytes = [0xcc; 48];
                let mut n = units.len() as u32;
                for mut cap in [0, bytes.len() as u32] {
                    let query = cap == 0;
                    assert_eq!(
                        (ML3_VTBL.convert_from_unicode_ex)(
                            ptr::null_mut(), ptr::null_mut(), cp, units.as_ptr(), &mut n,
                            bytes.as_mut_ptr(), &mut cap, flags, fallback.as_ptr(),
                        ),
                        S_OK
                    );
                    assert_eq!(n as usize, units.len());
                    assert_eq!(cap as usize, expected.len(), "{text}");
                    if query {
                        assert_eq!(bytes[0], 0xcc);
                    } else {
                        assert_eq!(&bytes[..expected.len()], expected.as_bytes());
                        assert_eq!(bytes[expected.len()], 0xcc);
                    }
                }
            }
        }
    }

    #[test]
    fn conversion_object_updates_detection_and_reinitializes_after_unsupported_page() {
        unsafe {
            let mut obj = ptr::null_mut();
            assert_eq!(ml_create_convert_charset_impl(0, CP_UTF8, 0, &mut obj), S_FALSE);
            assert!(!obj.is_null());
            let vt = &**obj.cast::<*const ConvertCharsetVtbl>();
            let mut cp = u32::MAX;
            assert_eq!((vt.get_src_cp)(obj, &mut cp), S_OK);
            assert_eq!(cp, 0);
            assert_eq!((vt.get_dst_cp)(obj, &mut cp), S_OK);
            assert_eq!(cp, CP_UTF8);
            assert_eq!((vt.get_src_cp)(obj, ptr::null_mut()), E_INVALIDARG);
            assert_eq!((vt.initialize)(obj, 932, CP_UNICODE, MLCONVCHARF_DETECTJPN), S_OK);
            let source = b"\x1b$BF|\x1b(B";
            let (mut n, mut cap) = (8, 1);
            let mut out = 0;
            assert_eq!((vt.do_conv_to_unicode)(obj, source.as_ptr(), &mut n, &mut out, &mut cap), S_OK);
            assert_eq!((n, out, cap), (8, '日' as u16, 1));
            assert_eq!((vt.get_src_cp)(obj, &mut cp), S_OK);
            assert_eq!(cp, 50220);
            assert_eq!((vt.get_property)(obj, &mut cp), S_OK);
            assert_eq!(cp, MLCONVCHARF_AUTODETECT | MLCONVCHARF_DETECTJPN);

            assert_eq!((vt.initialize)(obj, CP_UTF8, CP_USASCII, MLCONVCHARF_NAME_ENTITIZE), S_OK);
            assert_eq!((vt.get_property)(obj, &mut cp), S_OK);
            assert_eq!(cp, MLCONVCHARF_NAME_ENTITIZE);
            n = 3;
            cap = 12;
            let mut output = [0xcc; 12];
            assert_eq!((vt.do_conversion)(obj, "€".as_ptr(), &mut n, output.as_mut_ptr(), &mut cap), S_OK);
            assert_eq!((n, cap), (3, 6));
            assert_eq!(&output[..7], b"&euro;\xcc");
            assert_eq!((vt.release)(obj), 0);
        }
    }

    #[test]
    fn inbound_detector_reports_measured_language_and_related_encodings() {
        unsafe {
            let text: Vec<u16> = "カタカナ弁当で一緒に食べました。".repeat(8).encode_utf16().collect();
            let (mut bytes, substituted) =
                crate::kernel32::string::encode_utf16_to_cp(932, &text, None).unwrap();
            assert!(!substituted);
            let size = bytes.len();
            bytes.push(0);
            let mut storage = [u64::MAX; 12];
            let output = storage.as_mut_ptr().cast::<u8>().add(1).cast::<DetectEncodingInfo>();
            let mut n = -1;
            let mut scores = 1;
            assert_eq!(
                (ML3_VTBL.detect_input_cp)(
                    ptr::null_mut(), MLDETECTCP_DBCS, 932, bytes.as_ptr(), &mut n, output, &mut scores,
                ),
                S_OK
            );
            let best = output.read_unaligned();
            assert_eq!((n as usize, scores), (size, 1));
            assert_eq!((best.nCodePage, best.nLangID), (932, 0x11));
            assert!(best.nConfidence > 0);
            assert_eq!(best.nDocPercent, 100);
            assert_eq!(output.add(1).read_unaligned().nCodePage, u32::MAX);
            let bom = b"\xef\xbb\xbfhello";
            for (preferred, expected) in [(1252, S_FALSE), (1200, S_OK), (0, S_OK)] {
                n = bom.len() as i32;
                scores = 3;
                assert_eq!(
                    (ML3_VTBL.detect_input_cp)(
                        ptr::null_mut(), 0, preferred, bom.as_ptr(), &mut n, output, &mut scores,
                    ),
                    expected
                );
                assert_eq!(scores, i32::from(expected == S_OK));
                if scores != 0 {
                    let row = output.read_unaligned();
                    assert_eq!((row.nCodePage, row.nLangID, row.nDocPercent), (CP_UTF8, 0, 0));
                }
            }
            for (requested, expected) in [(0, S_FALSE), (-2, E_INVALIDARG)] {
                scores = 1;
                n = requested;
                assert_eq!(
                    (ML3_VTBL.detect_input_cp)(
                        ptr::null_mut(), 0, 0, bom.as_ptr(), &mut n, output, &mut scores,
                    ),
                    expected
                );
                assert_eq!(scores, i32::from(expected == E_INVALIDARG));
            }
        }
    }

    #[test]
    fn outbound_checks_roundtrips_order_and_filtered_text() {
        unsafe {
            let strict = MLDETECTF_PRESERVE_ORDER | MLDETECTF_PREFERRED_ONLY;
            for (text, flags, choices, special, expected) in [
                ("café", strict, &[28591, 20127, 1252, 1252][..], "", &[28591, 1252][..]),
                ("カナ", strict, &[1252, 932, 65001], "", &[932, 65001]),
                ("☃", strict, &[1252, 932], "", &[]),
                ("A☃", strict | MLDETECTF_FILTER_SPECIALCHAR, &[20127], "", &[20127]),
                ("Aé", strict | MLDETECTF_FILTER_SPECIALCHAR, &[20127], "é", &[20127]),
                ("€", strict | MLDETECTF_EURO_UTF8, &[1252, 65001], "", &[65001]),
                ("𐐀", strict, &[1252, 65001, 65000, 1200], "", &[65001, 65000, 1200]),
            ] {
                let source: Vec<_> = text.encode_utf16().collect();
                let custom: Vec<_> = special.encode_utf16().chain([0]).collect();
                let mut output = [u64::MAX; 4];
                let pages = output.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
                let count = pages.add(5);
                count.write_unaligned(4);
                let hr = (ML3_VTBL.detect_outbound_cp)(
                    ptr::null_mut(), flags, source.as_ptr(), source.len() as u32,
                    choices.as_ptr(), choices.len() as u32, pages, count,
                    if special.is_empty() { ptr::null() } else { custom.as_ptr() },
                );
                assert_eq!(hr, if expected.is_empty() { S_FALSE } else { S_OK }, "{text}");
                assert_eq!(count.read_unaligned() as usize, expected.len(), "{text}");
                for (i, &page) in expected.iter().enumerate() {
                    assert_eq!(pages.add(i).read_unaligned(), page);
                }
                assert_eq!(pages.add(expected.len()).read_unaligned(), u32::MAX);
            }
        }
    }

    #[test]
    fn outbound_cannot_repair_isolated_surrogates_by_deduplication() {
        unsafe {
            let input = [0x61u16, 0xd800, 0x61, 0xdc00];
            let choices = [CP_UTF8, CP_UNICODE, CP_UTF16BE];
            let mut out = [0u32; 3];
            let mut count = 3;
            assert_eq!(
                (ML3_VTBL.detect_outbound_cp)(
                    ptr::null_mut(), MLDETECTF_PRESERVE_ORDER | MLDETECTF_PREFERRED_ONLY,
                    input.as_ptr(), 4, choices.as_ptr(), 3, out.as_mut_ptr(), &mut count, ptr::null(),
                ),
                S_OK
            );
            assert_eq!((count, out), (2, [CP_UNICODE, CP_UTF16BE, 0]));
        }
    }

    #[test]
    fn codepage_masks_use_strict_representability_and_priority_runs() {
        // Wine 12.0-rc2 dlls/mlang/tests/mlang.c, IMLangFontLink_Test.
        const ALL: u32 = 0x001f_01ff;
        const CYRILLIC: u32 = 0x000e_0004;
        const JIS: u32 = 1 << 17;
        unsafe {
            let mut storage = [0xccu8; 19];
            let src = storage.as_mut_ptr().add(1).cast::<u16>();
            let mask = storage.as_mut_ptr().add(9).cast::<u32>();
            let used = storage.as_mut_ptr().add(13).cast::<i32>();
            for (i, (ch, bits)) in [(0x64, ALL), (0x436, CYRILLIC), (0xff90, JIS), (0x160, 0x93)]
                .into_iter().enumerate()
            {
                src.add(i).write_unaligned(ch);
                assert_eq!((FL1_VTBL.get_char_cps)(ptr::null_mut(), ch, mask), S_OK);
                assert_eq!(mask.read_unaligned(), bits);
            }
            for (priority, bits, len) in [(0, JIS, 3), (1, ALL, 1), (4, CYRILLIC, 2), (JIS, JIS, 3)] {
                assert_eq!((FL2_VTBL.get_str_cps)(ptr::null_mut(), src, 4, priority, mask, used), S_OK);
                assert_eq!((mask.read_unaligned(), used.read_unaligned()), (bits, len));
            }
            // A best-fit conversion of YEN SIGN to 0x5c on CP932
            // does not put the character in that codepage.
            assert_eq!(char_codepages_mask(0xa5), 0x179);
            assert_eq!(char_codepages_mask(0xd800), 0);
            assert_eq!(fl_get_str_cps_impl(ptr::null(), 4, 0, mask, used), E_INVALIDARG);
            assert_eq!((mask.read_unaligned(), used.read_unaligned()), (0, 0));
            assert_eq!(fl_get_str_cps_impl(src, -1, 0, mask, used), E_INVALIDARG);
            assert_eq!(fl_get_str_cps_impl(src, 4, 0, ptr::null_mut(), ptr::null_mut()), S_OK);
            for (cp, bits) in [(932, JIS), (1361, 1 << 21), (65001, 1 << 26), (42, 1 << 31)] {
                assert_eq!(fl_cp_to_cps_impl(cp, mask), S_OK);
                assert_eq!(mask.read_unaligned(), bits);
                assert_eq!(fl_cps_to_cp_impl(bits, 1035, mask), S_OK);
                assert_eq!(mask.read_unaligned(), cp);
            }
            for cp in [28591, 50220, u32::MAX] {
                assert_eq!(fl_cp_to_cps_impl(cp, mask), E_FAIL);
                assert_eq!(mask.read_unaligned(), 0);
            }
            assert_eq!(fl_cps_to_cp_impl(0x41, 1256, mask), S_OK);
            assert_eq!(mask.read_unaligned(), 1256);
            assert_eq!(fl_cps_to_cp_impl(0x41, 28591, mask), S_OK);
            assert_eq!(mask.read_unaligned(), 1252);
            assert_eq!(storage[0], 0xcc);
            assert_eq!(storage[17..], [0xcc; 2]);
        }
    }

    #[test]
    fn mime_converters_use_counted_outputs_for_east_asian_and_ibm_pages() {
        unsafe {
            // Korean and HZ allow a leading designation or mode reset.
            // Assert the characters and bytes within the selected mode.
            for (cp, text, expected) in [
                (424, "Aאב?", &b"\xc1AB\x6f"[..]),
                (856, "Aאב?", b"A\x80\x81?"),
                (1006, "A\u{fe8d}?", b"A\xb0?"),
                (20936, "A中文?", b"A\xd6\xd0\xce\xc4?"),
                (51949, "A한국?", b"A\xc7\xd1\xb1\xb9?"),
                (54936, "A😀中文?", b"A\x94\x39\xfc\x36\xd6\xd0\xce\xc4?"),
                (52936, "A中文?", b"A~{VPND~}?"),
                (50225, "A한국?", b"A\x1b$)C\x0eGQ19\x0f?"),
            ] {
                let units: Vec<_> = text.encode_utf16().collect();
                assert!(can_roundtrip(cp, &units), "code page {cp}");
                assert_eq!(IsConvertINetStringAvailable(cp, CP_UNICODE), S_OK);
                let mut input = units.len() as i32;
                let mut size = 0;
                assert_eq!(
                    ConvertINetUnicodeToMultiByte(
                        ptr::null_mut(),
                        cp,
                        units.as_ptr(),
                        &mut input,
                        ptr::null_mut(),
                        &mut size,
                    ),
                    S_OK,
                    "code page {cp}"
                );
                let mut target = vec![0xcc; size as usize + 2];
                let mut cap = size;
                assert_eq!(
                    ConvertINetUnicodeToMultiByte(
                        ptr::null_mut(),
                        cp,
                        units.as_ptr(),
                        &mut input,
                        target.as_mut_ptr().add(1),
                        &mut cap,
                    ),
                    S_OK
                );
                assert_eq!((cap, input), (size, units.len() as i32));
                assert_eq!((target[0], *target.last().unwrap()), (0xcc, 0xcc));
                let actual = &target[1..target.len() - 1];
                match cp {
                    52936 => assert_eq!(actual.strip_prefix(b"~}").unwrap_or(actual), expected),
                    50225 => assert!(actual == expected || actual == b"\x1b$)CA\x0eGQ19\x0f?"),
                    _ => assert_eq!(actual, expected, "code page {cp}"),
                }
                for source in [actual, expected] {
                    let mut raw = vec![0xccu8; 2 * units.len() + 2];
                    let dst = raw.as_mut_ptr().add(1).cast::<u16>();
                    let mut n = source.len() as i32;
                    let mut count = units.len() as i32;
                    assert_eq!(
                        ConvertINetMultiByteToUnicode(
                            ptr::null_mut(),
                            cp,
                            source.as_ptr(),
                            &mut n,
                            dst,
                            &mut count,
                        ),
                        S_OK,
                        "code page {cp}"
                    );
                    assert_eq!(count, units.len() as i32);
                    assert_eq!((raw[0], *raw.last().unwrap()), (0xcc, 0xcc));
                    for (i, &ch) in units.iter().enumerate() {
                        assert_eq!(dst.add(i).read_unaligned(), ch, "code page {cp}");
                    }
                }
            }
            let text = [0x4e2d, 0x6587];
            let mut count = 2;
            let mut insufficient = 3;
            let mut output = [0xcc; 4];
            assert_eq!(
                ConvertINetUnicodeToMultiByte(
                    ptr::null_mut(),
                    54936,
                    text.as_ptr(),
                    &mut count,
                    output.as_mut_ptr(),
                    &mut insufficient,
                ),
                E_FAIL
            );
            assert_eq!((count, insufficient, output), (0, 0, [0xcc; 4]));
            assert!(!can_roundtrip(424, &text));
            assert_eq!(
                MimeConverter::open(424).unwrap().encode(&text).unwrap(),
                b"\x6f\x6f"
            );
            assert!(MimeConverter::open(0xffff).is_err());
        }
    }

    #[test]
    fn code_page_and_script_enumerators_keep_partial_batches_and_clone_positions() {
        unsafe {
            let total = total_cp_count();
            let mut pages = ptr::null_mut();
            assert_eq!(ml3_enum_cps(ptr::null_mut(), 0, 0, &mut pages), S_OK);
            let mut storage = vec![0xccu8; 2 + 2 * std::mem::size_of::<MIMECPINFO>()];
            let batch = storage.as_mut_ptr().add(1).cast::<MIMECPINFO>();
            let mut raw = [0xccu8; 6];
            let count = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(ecp_next(pages, 1, batch, ptr::null_mut()), S_FALSE);
            assert_eq!(ecp_next(pages, 1, ptr::null_mut(), count), S_FALSE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(ecp_skip(pages, total), S_FALSE);
            assert_eq!(ecp_next(pages, 1, batch, count), S_OK);
            assert_eq!(batch.read_unaligned().uiCodePage, 864);
            assert_eq!(ecp_skip(pages, total - 3), S_OK);
            let mut cloned = ptr::null_mut();
            assert_eq!(ecp_clone(pages, &mut cloned), S_OK);
            for object in [pages, cloned] {
                assert_eq!(ecp_next(object, u32::MAX, batch, count), S_OK);
                assert_eq!(count.read_unaligned(), 2);
                assert_eq!(batch.read_unaligned().uiCodePage, CP_UTF7);
                let last = batch.add(1).read_unaligned();
                assert_eq!(last.uiCodePage, CP_UTF8);
                assert_eq!(read_wstr_unaligned(last.wszWebCharset.as_ptr()), "utf-8");
                assert_eq!(ecp_next(object, 1, batch, count), S_FALSE);
                assert_eq!(count.read_unaligned(), 0);
                assert_eq!(ecp_reset(object), S_OK);
                assert_eq!(ecp_next(object, 1, batch, count), S_OK);
                assert_eq!(batch.read_unaligned().uiCodePage, 864);
                assert_eq!(ecp_release(object), 0);
            }
            assert_eq!((storage[0], *storage.last().unwrap()), (0xcc, 0xcc));

            let mut scripts = ptr::null_mut();
            assert_eq!(ml3_enum_scripts(ptr::null_mut(), 0, 0, &mut scripts), S_OK);
            let mut total = 0;
            assert_eq!(ml3_get_num_scripts(ptr::null_mut(), &mut total), S_OK);
            let item = batch.cast::<SCRIPTINFO>();
            assert_eq!(es_next(scripts, 0, ptr::null_mut(), count), E_FAIL);
            assert_eq!(es_next(scripts, 1, item, ptr::null_mut()), E_FAIL);
            assert_eq!(es_skip(scripts, total - 1), S_OK);
            assert_eq!(es_next(scripts, 5, item, count), S_OK);
            assert_eq!(count.read_unaligned(), 1);
            let last = item.read_unaligned();
            assert_eq!(u32::from(last.ScriptId), total - 1);
            assert_eq!(last.uiCodePage, 1252);
            assert_eq!(es_next(scripts, 1, item, count), S_FALSE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(es_release(scripts), 0);
            assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn mime_charset_resolution_preserves_alias_spelling_and_description_bounds() {
        unsafe {
            let mut record: MIMECSETINFO = std::mem::zeroed();
            for (input, canonical, encoding) in [
                ("ASCII", "ascii", 20127),
                ("ISO-8859-1", "iso-8859-1", 28591),
                ("ISO8859-1", "iso8859-1", 28591),
                ("UTF8", "utf8", 65001),
                ("SHIFT_JIS", "shift_jis", 932),
            ] {
                let text = input.encode_utf16().chain([0]).collect::<Vec<_>>();
                assert_eq!(ml_get_charset_info_impl(text.as_ptr(), &mut record), S_OK);
                assert_eq!(record.uiInternetEncoding, encoding);
                assert_eq!(read_wstr_unaligned(record.wszCharset.as_ptr()), canonical);
            }
            for input in ["ISO88591", "-ISO88591", " ISO-8859-1", ""] {
                let text = input.encode_utf16().chain([0]).collect::<Vec<_>>();
                assert_eq!(ml_get_charset_info_impl(text.as_ptr(), &mut record), E_FAIL);
            }
            let no_nul = [65u16; MAX_MIMECP_NAME];
            assert_eq!(
                ml_get_charset_info_impl(no_nul.as_ptr(), &mut record),
                E_FAIL
            );
            let mut storage = [0xccu8; 12];
            let out = storage.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                ml3_get_cp_desc(ptr::null_mut(), CP_UTF8, 0x409, out, 5),
                S_OK
            );
            assert_eq!(read_wstr_unaligned(out), "Unic");
            assert_eq!((storage[0], storage[11]), (0xcc, 0xcc));
            assert_eq!(
                ml3_get_cp_desc(ptr::null_mut(), 99999, 0x409, out, 5),
                S_FALSE
            );
            assert_eq!(read_wstr_unaligned(out), "Unic");
        }
    }

    #[test]
    fn console_lines_count_cells_and_skip_whole_separators() {
        unsafe {
            let mut storage = [0xccu8; 11];
            let line = storage.as_mut_ptr().add(1).cast::<i32>();
            let skip = storage.as_mut_ptr().add(5).cast::<i32>();
            let this = ptr::null_mut();
            for (text, max, chars, skipped) in [
                ("Hello world!", 8, 5, 1),
                ("Hello    world!", 6, 5, 4),
                ("abcdef", 4, 4, 0),
                ("a\u{0301}bc", 1, 2, 0),
                ("東京大学", 4, 2, 0),
                ("ｶｷｸ", 2, 2, 0),
                ("A🙂B", 3, 3, 0),
                ("👩‍🔬!", 2, 5, 0),
                ("A\r\nB", 10, 1, 2),
                ("\nA", 1, 0, 1),
                ("a  \r\nZ", 1, 1, 4),
                ("", 1, 0, 0),
            ] {
                let units: Vec<u16> = text.encode_utf16().collect();
                let mut raw = vec![0xccu8; units.len() * 2 + 2];
                let ptr = raw.as_mut_ptr().add(1).cast::<u16>();
                for (index, unit) in units.iter().enumerate() {
                    ptr.add(index).write_unaligned(*unit);
                }
                assert_eq!(
                    (LB_VTBL.break_line_w)(this, 0x411, ptr, units.len() as i32, max, line, skip),
                    S_OK,
                    "{text}"
                );
                assert_eq!(
                    (line.read_unaligned(), skip.read_unaligned()),
                    (chars, skipped),
                    "{text}"
                );
            }
            let units = [0x65e5];
            line.write_unaligned(-1);
            skip.write_unaligned(-1);
            assert_eq!(
                (LB_VTBL.break_line_w)(this, 0x411, units.as_ptr(), 1, 1, line, skip),
                E_FAIL
            );
            assert_eq!(
                (LB_VTBL.break_line_w)(this, 0x411, units.as_ptr(), -1, 1, line, skip),
                E_INVALIDARG
            );
            assert_eq!(
                (LB_VTBL.break_line_w)(this, 0x411, ptr::null(), 1, 2, line, skip),
                E_INVALIDARG
            );
            assert_eq!(
                (LB_VTBL.break_line_w)(this, 0x411, units.as_ptr(), 1, 0, line, skip),
                E_INVALIDARG
            );
            assert_eq!(
                (LB_VTBL.break_line_ml)(this, ptr::null_mut(), 0, 0, 0, 2, line, skip),
                E_NOTIMPL
            );
            assert_eq!((line.read_unaligned(), skip.read_unaligned()), (-1, -1));
            assert_eq!((storage[0], storage[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn console_ansi_offsets_follow_source_encoding_and_never_split_a_shift() {
        unsafe {
            let this = ptr::null_mut();
            for (page, input, max, bytes, skipped) in [
                (20127, &b"hello world!"[..], 7, 5, 1),
                (1252, b"caf\xe9  au lait", 5, 4, 2),
                (932, b"\x93\xfa\x96\x7b", 2, 2, 0),
                (932, b"\x93\xfa \x96\x7b", 2, 2, 1),
                (65001, "A🙂B".as_bytes(), 3, 5, 0),
                (65001, "日　A".as_bytes(), 2, 3, 3),
                (1201, b"\x00A\x00 \x00B", 1, 2, 2),
                (50220, b"\x1b$BF|K\\\x1b(B A", 4, 10, 1),
            ] {
                let (mut line, mut skip) = (-1, -1);
                assert_eq!(
                    (LB_VTBL.break_line_a)(
                        this,
                        0x411,
                        page,
                        input.as_ptr(),
                        input.len() as i32,
                        max,
                        &mut line,
                        &mut skip
                    ),
                    S_OK,
                    "{page}"
                );
                assert_eq!((line, skip), (bytes, skipped), "{page}");
            }
            for (page, input) in [
                (65001, &b"\xe2\x82"[..]),
                (932, b"\x93"),
                (50220, b"\x1b$BF|K\\\x1b(B"),
                (65000, b"+ZeVnLA-"),
                (99999, b"ABC"),
            ] {
                let (mut line, mut skip) = (-1, -1);
                assert_eq!(
                    (LB_VTBL.break_line_a)(
                        this,
                        0x411,
                        page,
                        input.as_ptr(),
                        input.len() as i32,
                        2,
                        &mut line,
                        &mut skip
                    ),
                    E_FAIL,
                    "{page}"
                );
                assert_eq!((line, skip), (-1, -1));
            }
        }
    }

    #[test]
    fn font_links_share_owned_objects_and_query_real_unicode_coverage() {
        use crate::misc::gdi32;
        unsafe {
            let this = ptr::null_mut();
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let hdc = dc as HANDLE;
            let source = gdi32::GetCurrentObject(dc, OBJ_FONT) as HANDLE;
            assert!(!source.is_null());
            let mut mapped: HANDLE = ptr::null_mut();
            assert_eq!(fl1_map_font(this, hdc, 1, source, ptr::null_mut()), S_OK);
            assert_eq!(fl1_map_font(this, hdc, 1, source, &mut mapped), S_OK);
            assert!(!mapped.is_null());
            assert_ne!(mapped, source);
            let mut again: HANDLE = ptr::null_mut();
            assert_eq!(fl2_map_font(this, hdc, 1, 0, &mut again), S_OK);
            assert_eq!(mapped, again);
            assert_eq!(fl_release_font(this, source), E_FAIL);
            let mut bits = u32::MAX;
            assert_eq!(fl_get_font_cps(this, hdc, mapped, &mut bits), S_OK);
            assert_ne!(bits & 1, 0);
            assert_eq!(fl_get_font_cps(this, hdc, mapped, ptr::null_mut()), S_OK);
            assert_eq!(
                fl_get_font_cps(this, 0xabcu64 as HANDLE, mapped, &mut bits),
                E_FAIL
            );
            assert_eq!(bits, 0);
            assert_eq!(gdi32::GetCurrentObject(dc, OBJ_FONT), source as usize);
            assert_eq!(fl_release_font(this, mapped), S_OK);
            assert_eq!(fl_release_font(this, mapped), E_FAIL);
            assert_eq!(fl_get_font_cps(this, hdc, mapped, &mut bits), E_FAIL);
            assert_eq!(
                fl2_map_font(this, hdc, 0, 0x41, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(fl2_map_font(this, hdc, 0, 0xd800, &mut mapped), E_FAIL);
            assert_eq!(fl2_map_font(this, hdc, 0, 0x41, &mut mapped), S_OK);
            assert_eq!(gdi32::SelectObject(dc, mapped as usize), source as usize);
            let mut glyph = 0;
            assert_eq!(gdi32::GetGlyphIndicesW(dc, &0x41, 1, &mut glyph, 1), 1);
            assert!(!matches!(glyph, 0 | u16::MAX));

            let mut count = 0;
            assert_eq!(
                fl2_get_font_unicode_ranges(this, hdc, &mut count, ptr::null_mut()),
                S_OK
            );
            assert!(count > 0);
            let mut storage = vec![0xffu8; count as usize * 4 + 2];
            let ranges = storage.as_mut_ptr().add(1).cast::<UNICODERANGE>();
            let mut short = count - 1;
            assert_eq!(
                fl2_get_font_unicode_ranges(this, hdc, &mut short, ranges),
                S_OK
            );
            assert_eq!(short, count - 1);
            assert_eq!(
                ranges.add(short as usize).cast::<u32>().read_unaligned(),
                u32::MAX
            );
            assert_eq!(
                fl2_get_font_unicode_ranges(this, hdc, &mut count, ranges),
                S_OK
            );
            let mut contains_a = false;
            let mut previous = None;
            for index in 0..count as usize {
                let r = ranges.add(index).read_unaligned();
                assert!(r.wcFrom <= r.wcTo);
                assert!(previous.is_none_or(|last: u16| last.saturating_add(1) < r.wcFrom));
                previous = Some(r.wcTo);
                contains_a |= (r.wcFrom..=r.wcTo).contains(&0x41);
            }
            assert!(contains_a);
            assert_eq!(storage[0], 0xff);
            assert_eq!(*storage.last().unwrap(), 0xff);
            assert_eq!(gdi32::SelectObject(dc, source as usize), mapped as usize);
            assert_eq!(fl_reset_font_mapping(this), S_OK);
            assert_eq!(gdi32::GetObjectType(mapped as usize), 0);
            assert_eq!(fl_release_font(this, mapped), E_FAIL);
            assert_ne!(gdi32::DeleteDC(dc), 0);
            assert_eq!(
                fl2_get_font_unicode_ranges(this, hdc, &mut count, ranges),
                E_FAIL
            );
        }
    }

    #[repr(C)]
    struct ProbeStream {
        vtable: *const usize,
        bytes: &'static [u8],
        pos: usize,
        read_error: HRESULT,
    }

    unsafe extern "win64" fn test_read(
        this: u64, dst: u64, requested: u64, actual: u64,
        _: u64, _: u64, _: u64, _: u64,
    ) -> u64 {
        let stream = &mut *(this as *mut ProbeStream);
        let remaining = &stream.bytes[stream.pos..];
        let n = remaining.len().min(requested as usize).min(3);
        ptr::copy_nonoverlapping(remaining.as_ptr(), dst as *mut u8, n);
        stream.pos += n;
        (actual as *mut u32).write_unaligned(n as u32);
        if stream.read_error < 0 {
            return stream.read_error as u64;
        }
        u64::from(n == remaining.len())
    }

    unsafe extern "win64" fn test_seek(
        this: u64, offset: u64, origin: u64, position: u64,
        _: u64, _: u64, _: u64, _: u64,
    ) -> u64 {
        let stream = &mut *(this as *mut ProbeStream);
        match (origin, offset) {
            (0, n) if n <= stream.bytes.len() as u64 => stream.pos = n as usize,
            (1, 0) => {}
            _ => return E_INVALIDARG as u64,
        }
        if position != 0 {
            (position as *mut u64).write_unaligned(stream.pos as u64);
        }
        S_OK as u64
    }

    #[test]
    fn outbound_stream_restores_position_and_limits_results() {
        unsafe {
            let mut slots = [0usize; 14];
            slots[3] = test_read as *const () as usize;
            slots[5] = test_seek as *const () as usize;
            for callback in [slots[3], slots[5]] {
                crate::register_native_va(callback as u64, callback);
            }
            let mut stream = ProbeStream {
                vtable: slots.as_ptr(),
                bytes: b"..VCARD2.1test;test",
                pos: 2,
                read_error: S_OK,
            };
            let object = ptr::addr_of_mut!(stream).cast();
            let pref = [1250, 1251, 1252, CP_UTF8];
            let expected = [CP_UTF8, CP_UTF7, CP_UNICODE];
            for n_pref in [3, 4] {
                for cap in 0..=4 {
                    let mut pages = [0u32; 5];
                    let mut count = cap;
                    let hr = (ML3_VTBL.detect_outbound_cp_istream)(
                        ptr::null_mut(), MLDETECTF_PRESERVE_ORDER, object, pref.as_ptr(), n_pref,
                        pages.as_mut_ptr(), &mut count, ptr::null(),
                    );
                    assert_eq!(hr, if cap == 0 { E_INVALIDARG } else { S_OK });
                    let n = cap.min(3) as usize;
                    assert_eq!(count as usize, n);
                    assert_eq!(&pages[..n], &expected[..n]);
                    assert_eq!(pages[n], 0);
                    assert_eq!(stream.pos, 2);
                }
            }
            stream.bytes = b"..\xfe\xff\x00A\x00B";
            let mut page = 0;
            let mut count = 1;
            assert_eq!(
                (ML3_VTBL.detect_outbound_cp_istream)(
                    ptr::null_mut(), 0, object, ptr::null(), 0, &mut page, &mut count, ptr::null(),
                ),
                S_OK
            );
            assert_eq!(page, CP_USASCII);
            stream.read_error = E_FAIL;
            page = 0;
            assert_eq!(
                (ML3_VTBL.detect_outbound_cp_istream)(
                    ptr::null_mut(), 0, object, ptr::null(), 0, &mut page, &mut count, ptr::null(),
                ),
                E_FAIL
            );
            assert_eq!((page, stream.pos), (0, 2));
        }
    }

    #[test]
    fn rfc1766_exact_sublanguages_and_odd_addresses() {
        unsafe {
            for (lcid, tag) in [
                (1, "ar"),
                (4, "zh"),
                (9, "en"),
                (0x0407, "de"),
                (0x0807, "de-ch"),
                (0x0c07, "de-at"),
                (0x1007, "de-lu"),
                (0x1407, "de-li"),
                (0x140c, "fr-lu"),
                (0x180c, "fr-mc"),
                (0x0414, "nb"),
                (0x0814, "nn-no"),
                (0x0416, "pt"),
                (0x0816, "pt-pt"),
                (0x0457, "kok"),
                (0x046b, "quz"),
                (0x0486, "quc"),
                (0x048c, "prs"),
                (0x0492, "ku"),
                (0x4c09, "en-ae"),
                (0x1c1a, "sr-ba"),
            ] {
                let mut ansi = [0xccu8; 8];
                let mut wide = [u64::MAX; 2];
                let text = wide.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                assert_eq!(LcidToRfc1766A(lcid, ansi.as_mut_ptr().add(1), 6), S_OK);
                assert_eq!(LcidToRfc1766W(lcid, text, 6), S_OK);
                assert_eq!(&ansi[1..1 + tag.len()], tag.as_bytes());
                assert_eq!((ansi[0], ansi[tag.len() + 1], ansi[tag.len() + 2]), (0xcc, 0, 0xcc));
                assert_eq!(read_wstr_unaligned(text), tag);
                assert_eq!(text.add(tag.len() + 1).read_unaligned(), 0xffff);
                let mut out = u64::MAX;
                let id = ptr::from_mut(&mut out).cast::<u8>().add(1).cast::<u32>();
                assert_eq!(Rfc1766ToLcidW(id, text), S_OK);
                assert_eq!(id.read_unaligned(), lcid);
                ansi.make_ascii_uppercase();
                id.write_unaligned(0);
                assert_eq!(Rfc1766ToLcidA(id, ansi.as_ptr().add(1)), S_OK);
                assert_eq!(id.read_unaligned(), lcid);
                assert_eq!((out as u8, out >> 40), (0xff, 0xffffff));
            }
        }
    }

    #[test]
    fn rfc1766_rejects_unknown_sorts_sublanguages_and_malformed_tags() {
        unsafe {
            let mut buf = [0x55u8; 8];
            for lcid in [u32::MAX, 0xfc09, 0x7fff, 0x20407, 0x10000409] {
                assert_eq!(LcidToRfc1766A(lcid, buf.as_mut_ptr(), 6), E_FAIL);
                assert_eq!(buf, [0x55; 8]);
            }
            assert_eq!(LcidToRfc1766A(0x10407, buf.as_mut_ptr(), 6), S_OK);
            assert_eq!(&buf[..4], b"de\0U");
            assert_eq!(LcidToRfc1766A(9, ptr::null_mut(), 6), E_INVALIDARG);
            assert_eq!(LcidToRfc1766A(9, buf.as_mut_ptr(), 0), E_INVALIDARG);
            assert_eq!(LcidToRfc1766A(9, buf.as_mut_ptr(), -1), E_INVALIDARG);
            assert_eq!(LcidToRfc1766A(0x0409, buf.as_mut_ptr(), 5), E_INVALIDARG);
            assert_eq!(&buf[..6], b"en-usU");
            let mut wide = [0x5555u16; 6];
            assert_eq!(LcidToRfc1766W(0x0809, wide.as_mut_ptr(), 4), E_INVALIDARG);
            assert_eq!(&wide, &[101, 110, 45, 103, 0x5555, 0x5555]);

            let mut out = 0xabcd1234u32;
            for name in ["", "e", "-", "e-", "en-", "en_us", " en", "en ", "qu", "en-us-x", "€"] {
                let c = std::ffi::CString::new(name).unwrap();
                let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
                assert_eq!(Rfc1766ToLcidA(&mut out, c.as_ptr().cast()), E_FAIL);
                assert_eq!(Rfc1766ToLcidW(&mut out, w.as_ptr()), E_FAIL);
                assert_eq!(out, 0xabcd1234);
            }
            assert_eq!(Rfc1766ToLcidW(&mut out, ptr::null()), E_INVALIDARG);
            assert_eq!(Rfc1766ToLcidA(ptr::null_mut(), b"en\0".as_ptr()), E_INVALIDARG);
            let bad = usize::MAX as *const u16;
            assert_eq!(Rfc1766ToLcidW(&mut out, bad), E_INVALIDARG);
            assert_eq!(out, 0xabcd1234);
        }
    }

    #[test]
    fn rfc1766_info_bstr_and_enumeration_share_resolved_tags() {
        unsafe {
            let mut storage = [u64::MAX; 11];
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<RFC1766INFO>();
            for (lcid, lang, tag, localized) in [
                (9, 0x0409, "en", "English"),
                (0x0407, 9, "de", "German (Germany)"),
                (0x1009, 0x0407, "en-ca", "Englisch (Kanada)"),
                (0x1009, 0x040c, "en-ca", "Anglais (Canada)"),
            ] {
                assert_eq!(ml_get_rfc1766_info_impl(lcid, lang, out), S_OK);
                let record = out.read_unaligned();
                assert_eq!(record.lcid, lcid);
                assert_eq!(read_wstr_unaligned(record.wszRfc1766.as_ptr()), tag);
                assert_eq!(read_wstr_unaligned(record.wszLocaleName.as_ptr()), localized);
            }
            assert_eq!((storage[0] as u8, storage[10] >> 8), (0xff, u64::MAX >> 8));
            for invalid in [0, 7, 0x10] {
                assert_eq!(ml_get_rfc1766_info_impl(invalid, 9, out), E_FAIL);
            }
            assert_eq!(ml_get_rfc1766_info_impl(0xfc09, 9, out), E_INVALIDARG);
            assert_eq!(ml_get_rfc1766_info_impl(9, 9, ptr::null_mut()), E_INVALIDARG);

            let mut en = ptr::null_mut();
            assert_eq!(EnumRfc1766Obj::create(9, &mut en), S_OK);
            assert_eq!(erfc_next(en, 1, out, ptr::null_mut()), S_FALSE);
            let mut fetched = 42;
            let mut saw = [false; 3];
            while erfc_next(en, 1, out, &mut fetched) == S_OK {
                assert_eq!(fetched, 1);
                let entry = out.read_unaligned();
                for (i, id) in [0x1007, 0x0457, 0x4c09].into_iter().enumerate() {
                    if entry.lcid == id {
                        let mut bstr = ptr::null_mut();
                        assert_eq!(ml_get_rfc1766_from_lcid_impl(id, &mut bstr), S_OK);
                        assert_eq!(read_wstr_unaligned(bstr), read_wstr_unaligned(entry.wszRfc1766.as_ptr()));
                        SysFreeString(bstr);
                        saw[i] = true;
                    }
                }
            }
            assert_eq!(fetched, 0);
            assert_eq!(saw, [true; 3]);
            assert_eq!(erfc_reset(en), S_OK);
            let mut cloned = ptr::null_mut();
            assert_eq!(erfc_clone(en, &mut cloned), S_OK);
            assert_eq!(erfc_next(en, 1, out, &mut fetched), S_OK);
            let first = out.read_unaligned().lcid;
            assert_eq!(erfc_release(en), 0);
            assert_eq!(erfc_next(cloned, 1, out, &mut fetched), S_OK);
            assert_eq!(out.read_unaligned().lcid, first);
            assert_eq!(erfc_release(cloned), 0);
        }
    }

    #[test]
    fn rfc1766_lcid_roundtrip() {
        unsafe {
            let mut buf_a = [0u8; 16];
            assert_eq!(LcidToRfc1766A(0x0409, buf_a.as_mut_ptr(), 16), S_OK);
            let s = std::ffi::CStr::from_ptr(buf_a.as_ptr() as *const i8).to_str().unwrap();
            assert_eq!(s, "en-us");

            let mut buf_w = [0u16; 16];
            assert_eq!(LcidToRfc1766W(0x0411, buf_w.as_mut_ptr(), 16), S_OK);
            assert_eq!(read_wstr_unaligned(buf_w.as_ptr()), "ja");

            let mut lcid = 0u32;
            assert_eq!(Rfc1766ToLcidA(&mut lcid, b"en-US\0".as_ptr()), S_OK);
            assert_eq!(lcid, 0x0409);

            let zh: Vec<u16> = "zh-cn\0".encode_utf16().collect();
            assert_eq!(Rfc1766ToLcidW(&mut lcid, zh.as_ptr()), S_OK);
            assert_eq!(lcid, 0x0804);
        }
    }

    #[test]
    fn com_multilanguage2_and_enumerators() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CMultiLanguage, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());

            let cf_vtbl = *(cf as *const *const MlangCfVtbl);
            let mut ml2: *mut c_void = ptr::null_mut();
            assert_eq!(((*cf_vtbl).create_instance)(cf, ptr::null_mut(), &IID_IMultiLanguage2, &mut ml2), S_OK);
            ((*cf_vtbl).release)(cf);

            let vtbl = *(ml2 as *const *const MultiLanguage3Vtbl);

            // Codepage info & charset lookup
            let mut n_cp = 0u32;
            assert_eq!(((*vtbl).get_num_cp)(ml2, &mut n_cp), S_OK);
            assert!(n_cp >= 50);

            let mut cp_info: MIMECPINFO = std::mem::zeroed();
            assert_eq!(((*vtbl).get_cp_info)(ml2, CP_UTF8, 0x0409, &mut cp_info), S_OK);
            assert_eq!(cp_info.uiCodePage, CP_UTF8);
            assert_eq!(read_wstr_unaligned(cp_info.wszWebCharset.as_ptr()), "utf-8");

            let cs_name: Vec<u16> = "windows-1252\0".encode_utf16().collect();
            let mut cs_info: MIMECSETINFO = std::mem::zeroed();
            assert_eq!(((*vtbl).get_charset_info)(ml2, cs_name.as_ptr(), &mut cs_info), S_OK);
            assert_eq!(cs_info.uiInternetEncoding, 1252);

            // RFC1766 BSTR
            let mut bstr: *mut u16 = ptr::null_mut();
            assert_eq!(((*vtbl).get_rfc1766_from_lcid)(ml2, 0x0409, &mut bstr), S_OK);
            assert_eq!(read_wstr_unaligned(bstr), "en-us");
            SysFreeString(bstr);

            // EnumCodePages
            let mut ecp: *mut c_void = ptr::null_mut();
            assert_eq!(((*vtbl).enum_cps)(ml2, MIMECONTF_BROWSER, 0x0409, &mut ecp), S_OK);
            let ecp_vtbl = *(ecp as *const *const EnumCodePageVtbl);
            let mut batch = [std::mem::zeroed::<MIMECPINFO>(); 4];
            let mut fetched = 0u32;
            assert_eq!(((*ecp_vtbl).next)(ecp, 4, batch.as_mut_ptr(), &mut fetched), S_OK);
            assert_eq!(fetched, 4);
            ((*ecp_vtbl).release)(ecp);

            // EnumRfc1766
            let mut erfc: *mut c_void = ptr::null_mut();
            assert_eq!(((*vtbl).enum_rfc1766)(ml2, 0x0409, &mut erfc), S_OK);
            let erfc_vtbl = *(erfc as *const *const EnumRfc1766Vtbl);
            let mut rfc_item: RFC1766INFO = std::mem::zeroed();
            let mut rfc_fetched = 0u32;
            assert_eq!(((*erfc_vtbl).next)(erfc, 1, &mut rfc_item, &mut rfc_fetched), S_OK);
            assert_eq!(rfc_fetched, 1);
            ((*erfc_vtbl).release)(erfc);

            // DetectInputCodepage
            let sample = "Hello UTF-8 世界";
            let mut src_len = sample.len() as i32;
            let mut enc = [std::mem::zeroed::<DetectEncodingInfo>(); 4];
            let mut scores = 4i32;
            assert_eq!(
                ((*vtbl).detect_input_cp)(ml2, 0, 0, sample.as_ptr(), &mut src_len, enc.as_mut_ptr(), &mut scores),
                S_OK
            );
            assert!(scores >= 1);
            assert_eq!(enc[0].nCodePage, CP_UTF8);

            // QI to IMLangFontLink2
            let mut fl2: *mut c_void = ptr::null_mut();
            assert_eq!(((*vtbl).qi)(ml2, &IID_IMLangFontLink2, &mut fl2), S_OK);
            let fl2_vtbl = *(fl2 as *const *const FontLink2Vtbl);
            let mut mask = 0u32;
            assert_eq!(((*fl2_vtbl).cp_to_cps)(fl2, 1252, &mut mask), S_OK);
            assert_eq!(mask, 1); // FS_LATIN1
            let mut cp_back = 0u32;
            assert_eq!(((*fl2_vtbl).cps_to_cp)(fl2, mask, 0, &mut cp_back), S_OK);
            assert_eq!(cp_back, 1252);
            let mut sid = 0u8;
            assert_eq!(((*fl2_vtbl).cp_to_script_id)(fl2, 932, &mut sid), S_OK);
            assert_eq!(sid, SID_KANA);
            ((*fl2_vtbl).release)(fl2);

            ((*vtbl).release)(ml2);

            // GetGlobalFontLinkObject
            let mut gfl: *mut c_void = ptr::null_mut();
            assert_eq!(GetGlobalFontLinkObject(&mut gfl), S_OK);
            assert!(!gfl.is_null());
            let fl1_vtbl = *(gfl as *const *const FontLinkVtbl);
            let mut ch_cps = 0u32;
            assert_eq!(((*fl1_vtbl).get_char_cps)(gfl, b'A' as u16, &mut ch_cps), S_OK);
            assert_ne!(ch_cps & 1, 0); // FS_LATIN1
            ((*fl1_vtbl).release)(gfl);
        }
    }
}
