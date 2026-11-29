//! `mlang.dll` — Internet Explorer Multi-Language Support.
//!
//! Ported from Wine 11.23 `dlls/mlang/` (LGPL-2.1-or-later).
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

// FontSignature fsCsb[0] codepage bitmasks (Windows FONTSIGNATURE)
const FS_LATIN1: u32 = 0x0000_0001; // 1252
const FS_LATIN2: u32 = 0x0000_0002; // 1250
const FS_CYRILLIC: u32 = 0x0000_0004; // 1251
const FS_GREEK: u32 = 0x0000_0008; // 1253
const FS_TURKISH: u32 = 0x0000_0010; // 1254
const FS_HEBREW: u32 = 0x0000_0020; // 1255
const FS_ARABIC: u32 = 0x0000_0040; // 1256
const FS_BALTIC: u32 = 0x0000_0080; // 1257
const FS_VIETNAMESE: u32 = 0x0000_0100; // 1258
const FS_THAI: u32 = 0x0001_0000; // 874
const FS_JISJAPAN: u32 = 0x0002_0000; // 932
const FS_CHINESESIMP: u32 = 0x0004_0000; // 936
const FS_WANSUNG: u32 = 0x0008_0000; // 949
const FS_CHINESETRAD: u32 = 0x0010_0000; // 950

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
// RFC 1766 <-> LCID Table
// ---------------------------------------------------------------------------

struct Rfc1766Entry {
    lcid: u32,
    rfc: &'static str,
    name: &'static str,
}

const RFC1766_TABLE: &[Rfc1766Entry] = &[
    Rfc1766Entry { lcid: 0x0001, rfc: "ar", name: "Arabic" },
    Rfc1766Entry { lcid: 0x0401, rfc: "ar-sa", name: "Arabic (Saudi Arabia)" },
    Rfc1766Entry { lcid: 0x0c01, rfc: "ar-eg", name: "Arabic (Egypt)" },
    Rfc1766Entry { lcid: 0x0402, rfc: "bg", name: "Bulgarian" },
    Rfc1766Entry { lcid: 0x0403, rfc: "ca", name: "Catalan" },
    Rfc1766Entry { lcid: 0x0004, rfc: "zh", name: "Chinese" },
    Rfc1766Entry { lcid: 0x0404, rfc: "zh-tw", name: "Chinese (Taiwan)" },
    Rfc1766Entry { lcid: 0x0804, rfc: "zh-cn", name: "Chinese (PRC)" },
    Rfc1766Entry { lcid: 0x0c04, rfc: "zh-hk", name: "Chinese (Hong Kong)" },
    Rfc1766Entry { lcid: 0x1004, rfc: "zh-sg", name: "Chinese (Singapore)" },
    Rfc1766Entry { lcid: 0x0405, rfc: "cs", name: "Czech" },
    Rfc1766Entry { lcid: 0x0406, rfc: "da", name: "Danish" },
    Rfc1766Entry { lcid: 0x0407, rfc: "de", name: "German (Standard)" },
    Rfc1766Entry { lcid: 0x0807, rfc: "de-ch", name: "German (Switzerland)" },
    Rfc1766Entry { lcid: 0x0c07, rfc: "de-at", name: "German (Austria)" },
    Rfc1766Entry { lcid: 0x0408, rfc: "el", name: "Greek" },
    Rfc1766Entry { lcid: 0x0009, rfc: "en", name: "English" },
    Rfc1766Entry { lcid: 0x0409, rfc: "en-us", name: "English (United States)" },
    Rfc1766Entry { lcid: 0x0809, rfc: "en-gb", name: "English (United Kingdom)" },
    Rfc1766Entry { lcid: 0x0c09, rfc: "en-au", name: "English (Australia)" },
    Rfc1766Entry { lcid: 0x1009, rfc: "en-ca", name: "English (Canada)" },
    Rfc1766Entry { lcid: 0x1409, rfc: "en-nz", name: "English (New Zealand)" },
    Rfc1766Entry { lcid: 0x1809, rfc: "en-ie", name: "English (Ireland)" },
    Rfc1766Entry { lcid: 0x040a, rfc: "es", name: "Spanish (Traditional Sort)" },
    Rfc1766Entry { lcid: 0x080a, rfc: "es-mx", name: "Spanish (Mexico)" },
    Rfc1766Entry { lcid: 0x0c0a, rfc: "es-es", name: "Spanish (International Sort)" },
    Rfc1766Entry { lcid: 0x040b, rfc: "fi", name: "Finnish" },
    Rfc1766Entry { lcid: 0x040c, rfc: "fr", name: "French (Standard)" },
    Rfc1766Entry { lcid: 0x080c, rfc: "fr-be", name: "French (Belgium)" },
    Rfc1766Entry { lcid: 0x0c0c, rfc: "fr-ca", name: "French (Canada)" },
    Rfc1766Entry { lcid: 0x100c, rfc: "fr-ch", name: "French (Switzerland)" },
    Rfc1766Entry { lcid: 0x040d, rfc: "he", name: "Hebrew" },
    Rfc1766Entry { lcid: 0x040e, rfc: "hu", name: "Hungarian" },
    Rfc1766Entry { lcid: 0x040f, rfc: "is", name: "Icelandic" },
    Rfc1766Entry { lcid: 0x0410, rfc: "it", name: "Italian (Standard)" },
    Rfc1766Entry { lcid: 0x0810, rfc: "it-ch", name: "Italian (Switzerland)" },
    Rfc1766Entry { lcid: 0x0411, rfc: "ja", name: "Japanese" },
    Rfc1766Entry { lcid: 0x0412, rfc: "ko", name: "Korean" },
    Rfc1766Entry { lcid: 0x0413, rfc: "nl", name: "Dutch (Netherlands)" },
    Rfc1766Entry { lcid: 0x0813, rfc: "nl-be", name: "Dutch (Belgium)" },
    Rfc1766Entry { lcid: 0x0414, rfc: "no", name: "Norwegian (Bokmal)" },
    Rfc1766Entry { lcid: 0x0814, rfc: "nn", name: "Norwegian (Nynorsk)" },
    Rfc1766Entry { lcid: 0x0415, rfc: "pl", name: "Polish" },
    Rfc1766Entry { lcid: 0x0416, rfc: "pt-br", name: "Portuguese (Brazil)" },
    Rfc1766Entry { lcid: 0x0816, rfc: "pt", name: "Portuguese (Portugal)" },
    Rfc1766Entry { lcid: 0x0418, rfc: "ro", name: "Romanian" },
    Rfc1766Entry { lcid: 0x0419, rfc: "ru", name: "Russian" },
    Rfc1766Entry { lcid: 0x041a, rfc: "hr", name: "Croatian" },
    Rfc1766Entry { lcid: 0x041b, rfc: "sk", name: "Slovak" },
    Rfc1766Entry { lcid: 0x041d, rfc: "sv", name: "Swedish" },
    Rfc1766Entry { lcid: 0x041e, rfc: "th", name: "Thai" },
    Rfc1766Entry { lcid: 0x041f, rfc: "tr", name: "Turkish" },
    Rfc1766Entry { lcid: 0x0421, rfc: "id", name: "Indonesian" },
    Rfc1766Entry { lcid: 0x0422, rfc: "uk", name: "Ukrainian" },
    Rfc1766Entry { lcid: 0x0424, rfc: "sl", name: "Slovenian" },
    Rfc1766Entry { lcid: 0x0425, rfc: "et", name: "Estonian" },
    Rfc1766Entry { lcid: 0x0426, rfc: "lv", name: "Latvian" },
    Rfc1766Entry { lcid: 0x0427, rfc: "lt", name: "Lithuanian" },
    Rfc1766Entry { lcid: 0x042a, rfc: "vi", name: "Vietnamese" },
    Rfc1766Entry { lcid: 0x0439, rfc: "hi", name: "Hindi" },
    Rfc1766Entry { lcid: 0x043e, rfc: "ms", name: "Malay" },
];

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
    if p.is_null() {
        return String::new();
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    loop {
        let u = ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
        if i > 1_048_576 {
            break;
        }
    }
    String::from_utf16_lossy(&units)
}

unsafe fn read_wunits_unaligned(p: *const u16, len: isize) -> Vec<u16> {
    if p.is_null() || len == 0 {
        return Vec::new();
    }
    let mut units = Vec::new();
    if len < 0 {
        let mut i = 0usize;
        loop {
            let u = ptr::read_unaligned(p.add(i));
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
    } else {
        let n = len as usize;
        units.reserve(n);
        for i in 0..n {
            units.push(ptr::read_unaligned(p.add(i)));
        }
    }
    units
}

unsafe fn read_cstr_bytes(p: *const u8, len: isize) -> Vec<u8> {
    if p.is_null() || len == 0 {
        return Vec::new();
    }
    if len < 0 {
        let mut out = Vec::new();
        let mut i = 0usize;
        loop {
            let b = ptr::read_unaligned(p.add(i));
            if b == 0 {
                break;
            }
            out.push(b);
            i += 1;
        }
        out
    } else {
        let n = len as usize;
        let mut out = vec![0u8; n];
        ptr::copy_nonoverlapping(p, out.as_mut_ptr(), n);
        out
    }
}

unsafe fn write_wunits_unaligned(dst: *mut u16, units: &[u16]) {
    if dst.is_null() || units.is_empty() {
        return;
    }
    for (i, &u) in units.iter().enumerate() {
        ptr::write_unaligned(dst.add(i), u);
    }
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
    for script in MLANG_DATA {
        for entry in script.cps {
            if entry.cp == cp {
                return Some(script.family_codepage);
            }
        }
    }
    None
}

fn cp_to_fs_bit(cp: u32) -> Option<u32> {
    let fam = find_family_codepage(cp).unwrap_or(cp);
    match fam {
        1252 => Some(FS_LATIN1),
        1250 => Some(FS_LATIN2),
        1251 => Some(FS_CYRILLIC),
        1253 => Some(FS_GREEK),
        1254 => Some(FS_TURKISH),
        1255 => Some(FS_HEBREW),
        1256 => Some(FS_ARABIC),
        1257 => Some(FS_BALTIC),
        1258 => Some(FS_VIETNAMESE),
        874 => Some(FS_THAI),
        932 => Some(FS_JISJAPAN),
        936 => Some(FS_CHINESESIMP),
        949 => Some(FS_WANSUNG),
        950 => Some(FS_CHINESETRAD),
        _ => None,
    }
}

fn fs_bit_to_cp(bit: u32) -> Option<u32> {
    match bit {
        FS_LATIN1 => Some(1252),
        FS_LATIN2 => Some(1250),
        FS_CYRILLIC => Some(1251),
        FS_GREEK => Some(1253),
        FS_TURKISH => Some(1254),
        FS_HEBREW => Some(1255),
        FS_ARABIC => Some(1256),
        FS_BALTIC => Some(1257),
        FS_VIETNAMESE => Some(1258),
        FS_THAI => Some(874),
        FS_JISJAPAN => Some(932),
        FS_CHINESESIMP => Some(936),
        FS_WANSUNG => Some(949),
        FS_CHINESETRAD => Some(950),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Encoding & Japanese Detection / Conversion Engine
// ---------------------------------------------------------------------------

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

fn decode_to_utf16(mut cp: u32, src: &[u8]) -> Result<Vec<u16>, HRESULT> {
    if src.is_empty() {
        return Ok(Vec::new());
    }
    if cp == 50932 {
        cp = match detect_japanese_code(src) {
            0 => 932,
            c => c,
        };
    }
    if cp == 51932 {
        cp = 20932;
    }
    match cp {
        CP_UNICODE => {
            let count = src.len() / 2;
            let mut out = Vec::with_capacity(count);
            for chunk in src.chunks_exact(2) {
                out.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            Ok(out)
        }
        CP_UTF16BE => {
            let count = src.len() / 2;
            let mut out = Vec::with_capacity(count);
            for chunk in src.chunks_exact(2) {
                out.push(u16::from_be_bytes([chunk[0], chunk[1]]));
            }
            Ok(out)
        }
        CP_USASCII => Ok(src.iter().map(|&b| (b & 0x7F) as u16).collect()),
        28591 => Ok(src.iter().map(|&b| b as u16).collect()),
        CP_UTF8 => {
            let s = String::from_utf8_lossy(src);
            Ok(s.encode_utf16().collect())
        }
        CP_UTF7 => decode_utf7(src),
        _ => unsafe {
            crate::kernel32::string::mb_to_wide(cp, 0, src).map_err(|_| E_FAIL)
        },
    }
}

fn encode_from_utf16(mut cp: u32, src: &[u16]) -> Result<Vec<u8>, HRESULT> {
    if src.is_empty() {
        return Ok(Vec::new());
    }
    if cp == 51932 {
        cp = 20932;
    }
    match cp {
        CP_UNICODE => {
            let mut out = Vec::with_capacity(src.len() * 2);
            for &u in src {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        CP_UTF16BE => {
            let mut out = Vec::with_capacity(src.len() * 2);
            for &u in src {
                out.extend_from_slice(&u.to_be_bytes());
            }
            Ok(out)
        }
        CP_USASCII => Ok(src.iter().map(|&u| if u < 0x80 { u as u8 } else { b'?' }).collect()),
        28591 => Ok(src.iter().map(|&u| if u < 0x100 { u as u8 } else { b'?' }).collect()),
        CP_UTF8 => {
            let s = String::from_utf16_lossy(src);
            Ok(s.into_bytes())
        }
        CP_UTF7 => Ok(encode_utf7(src)),
        _ => unsafe {
            crate::kernel32::string::wide_to_mb(cp, 0, src, None)
                .map(|(bytes, _)| bytes)
                .map_err(|_| E_FAIL)
        },
    }
}

fn decode_utf7(src: &[u8]) -> Result<Vec<u16>, HRESULT> {
    const B64_VAL: [i8; 128] = {
        let mut t = [-1i8; 128];
        let mut i = 0usize;
        while i < 26 {
            t[b'A' as usize + i] = i as i8;
            t[b'a' as usize + i] = (26 + i) as i8;
            i += 1;
        }
        let mut d = 0usize;
        while d < 10 {
            t[b'0' as usize + d] = (52 + d) as i8;
            d += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t
    };
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0usize;
    while i < src.len() {
        if src[i] == b'+' {
            i += 1;
            if i < src.len() && src[i] == b'-' {
                out.push(b'+' as u16);
                i += 1;
                continue;
            }
            let mut acc = 0u32;
            let mut bits = 0u32;
            while i < src.len() {
                let b = src[i];
                let v = if b < 128 { B64_VAL[b as usize] } else { -1 };
                if v < 0 {
                    if b == b'-' {
                        i += 1;
                    }
                    break;
                }
                acc = (acc << 6) | (v as u32);
                bits += 6;
                if bits >= 16 {
                    bits -= 16;
                    out.push(((acc >> bits) & 0xFFFF) as u16);
                }
                i += 1;
            }
        } else {
            out.push(src[i] as u16);
            i += 1;
        }
    }
    Ok(out)
}

fn encode_utf7(src: &[u16]) -> Vec<u8> {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let is_direct = |u: u16| -> bool {
        matches!(u, 0x20..=0x7E) && u != b'+' as u16 || matches!(u, 0x09 | 0x0A | 0x0D)
    };
    let mut out = Vec::with_capacity(src.len() * 2);
    let mut i = 0usize;
    while i < src.len() {
        let u = src[i];
        if u == b'+' as u16 {
            out.extend_from_slice(b"+-");
            i += 1;
        } else if is_direct(u) {
            out.push(u as u8);
            i += 1;
        } else {
            out.push(b'+');
            let mut acc = 0u32;
            let mut bits = 0u32;
            while i < src.len() && !is_direct(src[i]) && src[i] != b'+' as u16 {
                acc = (acc << 16) | (src[i] as u32);
                bits += 16;
                while bits >= 6 {
                    bits -= 6;
                    out.push(B64[((acc >> bits) & 0x3F) as usize]);
                }
                i += 1;
            }
            if bits > 0 {
                out.push(B64[((acc << (6 - bits)) & 0x3F) as usize]);
            }
            out.push(b'-');
        }
    }
    out
}

fn detect_encoding_bytes(data: &[u8], pref_cp: u32) -> Vec<DetectEncodingInfo> {
    if data.is_empty() {
        return vec![DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: if pref_cp != 0 { pref_cp } else { CP_USASCII },
            nDocPercent: 100,
            nConfidence: 100,
        }];
    }
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return vec![DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: CP_UTF8,
            nDocPercent: 100,
            nConfidence: 100,
        }];
    }
    if data.starts_with(&[0xFF, 0xFE]) {
        return vec![DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: CP_UNICODE,
            nDocPercent: 100,
            nConfidence: 100,
        }];
    }
    if data.starts_with(&[0xFE, 0xFF]) {
        return vec![DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: CP_UTF16BE,
            nDocPercent: 100,
            nConfidence: 100,
        }];
    }
    let has_high = data.iter().any(|&b| b >= 0x80);
    if !has_high {
        let jp = detect_japanese_code(data);
        if jp == 50220 {
            return vec![DetectEncodingInfo {
                nLangID: 0x0411,
                nCodePage: 50220,
                nDocPercent: 100,
                nConfidence: 95,
            }];
        }
        return vec![DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: CP_USASCII,
            nDocPercent: 100,
            nConfidence: 100,
        }];
    }
    let mut results = Vec::new();
    if std::str::from_utf8(data).is_ok() {
        results.push(DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: CP_UTF8,
            nDocPercent: 100,
            nConfidence: 95,
        });
    }
    let jp = detect_japanese_code(data);
    if jp != 0 {
        results.push(DetectEncodingInfo {
            nLangID: 0x0411,
            nCodePage: jp,
            nDocPercent: 100,
            nConfidence: if results.is_empty() { 85 } else { 60 },
        });
    }
    let fallback_cp = if pref_cp != 0 { pref_cp } else { 1252 };
    if !results.iter().any(|r| r.nCodePage == fallback_cp) {
        results.push(DetectEncodingInfo {
            nLangID: 0x0409,
            nCodePage: fallback_cp,
            nDocPercent: 100,
            nConfidence: if results.is_empty() { 80 } else { 50 },
        });
    }
    results
}

fn rfc1766_from_lcid(lcid: u32) -> Option<&'static Rfc1766Entry> {
    let masked = lcid & 0xFFFF;
    if let Some(e) = RFC1766_TABLE.iter().find(|e| e.lcid == masked) {
        return Some(e);
    }
    let primary = masked & 0x3FF;
    RFC1766_TABLE.iter().find(|e| (e.lcid & 0x3FF) == primary)
}

fn lcid_from_rfc1766_str(tag: &str) -> Option<u32> {
    let trimmed = tag.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(e) = RFC1766_TABLE.iter().find(|e| e.rfc.eq_ignore_ascii_case(trimmed)) {
        return Some(e.lcid);
    }
    if trimmed.len() == 2 {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(e) = RFC1766_TABLE.iter().find(|e| {
            e.rfc.eq_ignore_ascii_case(&lower)
                || e.rfc.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(&lower))
        }) {
            return Some(e.lcid & 0x3FF);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Guest IStream helper (never passes raw host fn pointers to call_guest*)
// ---------------------------------------------------------------------------

unsafe fn read_all_istream(pstm: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if pstm.is_null() {
        return Err(E_INVALIDARG);
    }
    let vtbl = ptr::read_unaligned(pstm as *const *const usize);
    if vtbl.is_null() {
        return Err(E_INVALIDARG);
    }
    // IStream::Stat is vtable slot 12
    let stat_fn = ptr::read_unaligned(vtbl.add(12));
    // ISequentialStream::Read is vtable slot 3
    let read_fn = ptr::read_unaligned(vtbl.add(3));
    if stat_fn == 0 || read_fn == 0 {
        return Err(E_FAIL);
    }
    let mut stat = StatStg {
        pwcs_name: ptr::null_mut(),
        ty: 0,
        cb_size: 0,
        mtime: 0,
        ctime: 0,
        atime: 0,
        grf_mode: 0,
        grf_locks_supported: 0,
        clsid: [0; 16],
        grf_state_bits: 0,
        reserved: 0,
    };
    let hr = crate::call_guest8(
        stat_fn,
        pstm as u64,
        (&mut stat as *mut StatStg) as u64,
        1, // STATFLAG_NONAME
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if stat.cb_size > 64 * 1024 * 1024 {
        return Err(E_INVALIDARG);
    }
    let size = stat.cb_size as usize;
    let mut buf = vec![0u8; size];
    let mut total = 0usize;
    while total < size {
        let mut read = 0u32;
        let hr = crate::call_guest8(
            read_fn,
            pstm as u64,
            buf.as_mut_ptr().add(total) as u64,
            (size - total) as u64,
            (&mut read as *mut u32) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if read == 0 {
            break;
        }
        total += read as usize;
    }
    buf.truncate(total);
    Ok(buf)
}

unsafe fn write_all_istream(pstm: *mut c_void, data: &[u8]) -> HRESULT {
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let vtbl = ptr::read_unaligned(pstm as *const *const usize);
    if vtbl.is_null() {
        return E_INVALIDARG;
    }
    // ISequentialStream::Write is vtable slot 4
    let write_fn = ptr::read_unaligned(vtbl.add(4));
    if write_fn == 0 {
        return E_FAIL;
    }
    let mut written = 0u32;
    crate::call_guest8(
        write_fn,
        pstm as u64,
        data.as_ptr() as u64,
        data.len() as u64,
        (&mut written as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT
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
        return S_OK;
    }
    // We can convert through UTF-16 between any two supported encodings.
    S_OK
}

pub unsafe extern "win64" fn ConvertINetMultiByteToUnicode(
    _pdwMode: *mut DWORD,
    dwEncoding: DWORD,
    pSrcStr: LPCSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPWSTR,
    pcDstSize: *mut i32,
) -> HRESULT {
    if pcDstSize.is_null() {
        return S_OK;
    }
    let mut src_len = if pcSrcSize.is_null() {
        -1
    } else {
        ptr::read_unaligned(pcSrcSize)
    };
    if src_len == 0 || pSrcStr.is_null() {
        ptr::write_unaligned(pcDstSize, 0);
        return S_OK;
    }

    let dst_cap = if pDstStr.is_null() {
        0usize
    } else {
        ptr::read_unaligned(pcDstSize).max(0) as usize
    };

    let bytes = if dwEncoding == CP_UNICODE {
        if src_len < 0 {
            let units = read_wunits_unaligned(pSrcStr as *const u16, -1);
            src_len = (units.len() * 2) as i32;
            let mut b = Vec::with_capacity(units.len() * 2);
            for u in units {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b
        } else {
            read_cstr_bytes(pSrcStr, src_len as isize)
        }
    } else {
        let b = read_cstr_bytes(pSrcStr, src_len as isize);
        if src_len < 0 {
            src_len = b.len() as i32;
        }
        b
    };

    if !pcSrcSize.is_null() {
        ptr::write_unaligned(pcSrcSize, src_len);
    }

    let wide = match decode_to_utf16(dwEncoding, &bytes) {
        Ok(w) => w,
        Err(hr) => {
            ptr::write_unaligned(pcDstSize, 0);
            return hr;
        }
    };

    if pDstStr.is_null() {
        ptr::write_unaligned(pcDstSize, wide.len() as i32);
        return S_OK;
    }

    let copy_len = wide.len().min(dst_cap);
    write_wunits_unaligned(pDstStr, &wide[..copy_len]);
    ptr::write_unaligned(pcDstSize, copy_len as i32);
    if wide.len() > dst_cap && dst_cap == 0 {
        return E_FAIL;
    }
    S_OK
}

pub unsafe extern "win64" fn ConvertINetUnicodeToMultiByte(
    _pdwMode: *mut DWORD,
    dwEncoding: DWORD,
    pSrcStr: LPCWSTR,
    pcSrcSize: *mut i32,
    pDstStr: LPSTR,
    pcDstSize: *mut i32,
) -> HRESULT {
    if pcDstSize.is_null() {
        return S_OK;
    }
    let mut src_len = if pcSrcSize.is_null() {
        -1
    } else {
        ptr::read_unaligned(pcSrcSize)
    };
    let dst_cap = if pDstStr.is_null() {
        0usize
    } else {
        ptr::read_unaligned(pcDstSize).max(0) as usize
    };
    ptr::write_unaligned(pcDstSize, 0);

    if pSrcStr.is_null() || src_len == 0 {
        return S_OK;
    }

    let units = read_wunits_unaligned(pSrcStr, src_len as isize);
    if src_len < 0 {
        src_len = units.len() as i32;
    }
    if !pcSrcSize.is_null() {
        ptr::write_unaligned(pcSrcSize, src_len);
    }

    let bytes = match encode_from_utf16(dwEncoding, &units) {
        Ok(b) => b,
        Err(hr) => {
            if !pcSrcSize.is_null() {
                ptr::write_unaligned(pcSrcSize, 0);
            }
            return hr;
        }
    };

    if pDstStr.is_null() {
        ptr::write_unaligned(pcDstSize, bytes.len() as i32);
        return S_OK;
    }

    if bytes.len() > dst_cap {
        if dst_cap > 0 {
            ptr::copy_nonoverlapping(bytes.as_ptr(), pDstStr, dst_cap);
            ptr::write_unaligned(pcDstSize, dst_cap as i32);
            return S_OK;
        }
        if !pcSrcSize.is_null() {
            ptr::write_unaligned(pcSrcSize, 0);
        }
        return E_FAIL;
    }

    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), pDstStr, bytes.len());
    }
    ptr::write_unaligned(pcDstSize, bytes.len() as i32);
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
    if dwSrcEncoding == CP_UNICODE {
        let mut wlen = if pcSrcSize.is_null() {
            -1
        } else {
            let n = ptr::read_unaligned(pcSrcSize);
            if n < 0 { -1 } else { n / 2 }
        };
        let hr = ConvertINetUnicodeToMultiByte(
            pdwMode,
            dwDstEncoding,
            pSrcStr as LPCWSTR,
            &mut wlen,
            pDstStr,
            pcDstSize,
        );
        if !pcSrcSize.is_null() {
            ptr::write_unaligned(pcSrcSize, wlen.saturating_mul(2));
        }
        return hr;
    }
    if dwDstEncoding == CP_UNICODE {
        if pcDstSize.is_null() {
            return S_OK;
        }
        let mut dst_wchars = if pDstStr.is_null() {
            0
        } else {
            ptr::read_unaligned(pcDstSize) / 2
        };
        let hr = ConvertINetMultiByteToUnicode(
            pdwMode,
            dwSrcEncoding,
            pSrcStr,
            pcSrcSize,
            pDstStr as LPWSTR,
            &mut dst_wchars,
        );
        ptr::write_unaligned(pcDstSize, dst_wchars.saturating_mul(2));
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
    let mut wbuf = vec![0u16; wlen as usize];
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
    ConvertINetUnicodeToMultiByte(
        pdwMode,
        dwDstEncoding,
        wbuf.as_ptr(),
        &mut wlen,
        pDstStr,
        pcDstSize,
    )
}

pub unsafe extern "win64" fn ConvertINetReset() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn LcidToRfc1766A(
    lcid: u32,
    pszRfc1766: LPSTR,
    nChar: i32,
) -> HRESULT {
    if pszRfc1766.is_null() || nChar <= 0 {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(lcid) else {
        return E_FAIL;
    };
    let bytes = entry.rfc.as_bytes();
    let cap = nChar as usize;
    let copy_len = bytes.len().min(cap.saturating_sub(1));
    ptr::copy_nonoverlapping(bytes.as_ptr(), pszRfc1766, copy_len);
    ptr::write_unaligned(pszRfc1766.add(copy_len), 0);
    if bytes.len() + 1 > cap {
        E_INVALIDARG
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn LcidToRfc1766W(
    lcid: u32,
    pszRfc1766: LPWSTR,
    nChar: i32,
) -> HRESULT {
    if pszRfc1766.is_null() || nChar <= 0 {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(lcid) else {
        return E_FAIL;
    };
    let units: Vec<u16> = entry.rfc.encode_utf16().collect();
    let cap = nChar as usize;
    write_wstr_n(pszRfc1766, cap, entry.rfc);
    if units.len() + 1 > cap {
        E_INVALIDARG
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn Rfc1766ToLcidW(
    pLocale: *mut u32,
    pszRfc1766: LPCWSTR,
) -> HRESULT {
    if pLocale.is_null() || pszRfc1766.is_null() {
        return E_INVALIDARG;
    }
    let tag = read_wstr_unaligned(pszRfc1766);
    match lcid_from_rfc1766_str(&tag) {
        Some(lcid) => {
            ptr::write_unaligned(pLocale, lcid);
            S_OK
        }
        None => E_FAIL,
    }
}

pub unsafe extern "win64" fn Rfc1766ToLcidA(
    pLocale: *mut u32,
    pszRfc1766: LPCSTR,
) -> HRESULT {
    if pLocale.is_null() || pszRfc1766.is_null() {
        return E_INVALIDARG;
    }
    let bytes = read_cstr_bytes(pszRfc1766, -1);
    let tag = String::from_utf8_lossy(&bytes);
    match lcid_from_rfc1766_str(&tag) {
        Some(lcid) => {
            ptr::write_unaligned(pLocale, lcid);
            S_OK
        }
        None => E_FAIL,
    }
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
    if ppObj.is_null() {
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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
    if pp_enum.is_null() {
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
    if !pcelt_fetched.is_null() {
        ptr::write_unaligned(pcelt_fetched, 0);
    }
    if rgelt.is_null() {
        return S_FALSE;
    }
    let obj = &*(this as *const EnumCodePageObj);
    let pos = obj.pos.load(Ordering::Acquire);
    let avail = obj.items.len().saturating_sub(pos);
    let take = (celt as usize).min(avail);
    if take == 0 {
        return S_FALSE;
    }
    for i in 0..take {
        ptr::write_unaligned(rgelt.add(i), obj.items[pos + i]);
    }
    obj.pos.store(pos + take, Ordering::Release);
    if !pcelt_fetched.is_null() {
        ptr::write_unaligned(pcelt_fetched, take as ULONG);
    }
    if take == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ecp_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumCodePageObj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn ecp_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumCodePageObj);
    let pos = obj.pos.load(Ordering::Acquire);
    let next = pos.saturating_add(celt as usize);
    if next > obj.items.len() {
        obj.pos.store(obj.items.len(), Ordering::Release);
        return S_FALSE;
    }
    obj.pos.store(next, Ordering::Release);
    S_OK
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
    fn create() -> *mut c_void {
        let mut items = Vec::with_capacity(RFC1766_TABLE.len());
        for e in RFC1766_TABLE {
            let mut info = RFC1766INFO {
                lcid: e.lcid,
                wszRfc1766: [0; MAX_RFC1766_NAME],
                wszLocaleName: [0; MAX_LOCALE_NAME],
            };
            write_wbuf(&mut info.wszRfc1766, e.rfc);
            write_wbuf(&mut info.wszLocaleName, e.name);
            items.push(info);
        }
        Box::into_raw(Box::new(Self {
            vtbl: &ENUM_RFC_VTBL,
            refs: AtomicI32::new(1),
            items,
            pos: AtomicUsize::new(0),
        })) as *mut c_void
    }
}

unsafe extern "win64" fn erfc_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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
    if pp_enum.is_null() {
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
    if !pcelt_fetched.is_null() {
        ptr::write_unaligned(pcelt_fetched, 0);
    }
    if rgelt.is_null() {
        return S_FALSE;
    }
    let obj = &*(this as *const EnumRfc1766Obj);
    let pos = obj.pos.load(Ordering::Acquire);
    let avail = obj.items.len().saturating_sub(pos);
    let take = (celt as usize).min(avail);
    if take == 0 {
        return S_FALSE;
    }
    for i in 0..take {
        ptr::write_unaligned(rgelt.add(i), obj.items[pos + i]);
    }
    obj.pos.store(pos + take, Ordering::Release);
    if !pcelt_fetched.is_null() {
        ptr::write_unaligned(pcelt_fetched, take as ULONG);
    }
    if take == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn erfc_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumRfc1766Obj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn erfc_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumRfc1766Obj);
    let pos = obj.pos.load(Ordering::Acquire);
    let next = pos.saturating_add(celt as usize);
    if next > obj.items.len() {
        obj.pos.store(obj.items.len(), Ordering::Release);
        return S_FALSE;
    }
    obj.pos.store(next, Ordering::Release);
    S_OK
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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
    if pp_enum.is_null() {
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
    ptr::write_unaligned(pcelt_fetched, 0);
    let obj = &*(this as *const EnumScriptObj);
    let pos = obj.pos.load(Ordering::Acquire);
    let avail = obj.items.len().saturating_sub(pos);
    let take = (celt as usize).min(avail);
    if take == 0 {
        return S_FALSE;
    }
    for i in 0..take {
        ptr::write_unaligned(rgelt.add(i), obj.items[pos + i]);
    }
    obj.pos.store(pos + take, Ordering::Release);
    ptr::write_unaligned(pcelt_fetched, take as ULONG);
    if take == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn es_reset(this: *mut c_void) -> HRESULT {
    let obj = &*(this as *const EnumScriptObj);
    obj.pos.store(0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn es_skip(this: *mut c_void, celt: ULONG) -> HRESULT {
    let obj = &*(this as *const EnumScriptObj);
    let pos = obj.pos.load(Ordering::Acquire);
    let next = pos.saturating_add(celt as usize);
    if next > obj.items.len() {
        obj.pos.store(obj.items.len(), Ordering::Release);
        return S_FALSE;
    }
    obj.pos.store(next, Ordering::Release);
    S_OK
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

#[repr(C)]
struct ConvertCharsetObj {
    vtbl: *const ConvertCharsetVtbl,
    refs: AtomicI32,
    src_cp: std::sync::atomic::AtomicU32,
    dst_cp: std::sync::atomic::AtomicU32,
    prop: std::sync::atomic::AtomicU32,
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
            src_cp: std::sync::atomic::AtomicU32::new(0),
            dst_cp: std::sync::atomic::AtomicU32::new(0),
            prop: std::sync::atomic::AtomicU32::new(0),
        })) as *mut c_void
    }
}

unsafe extern "win64" fn cc_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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

unsafe extern "win64" fn cc_initialize(this: *mut c_void, src_cp: UINT, dst_cp: UINT, prop: DWORD) -> HRESULT {
    let obj = &*(this as *const ConvertCharsetObj);
    obj.src_cp.store(src_cp, Ordering::Release);
    obj.dst_cp.store(dst_cp, Ordering::Release);
    obj.prop.store(prop, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn cc_get_src_cp(this: *mut c_void, out: *mut UINT) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const ConvertCharsetObj);
    ptr::write_unaligned(out, obj.src_cp.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn cc_get_dst_cp(this: *mut c_void, out: *mut UINT) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const ConvertCharsetObj);
    ptr::write_unaligned(out, obj.dst_cp.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn cc_get_property(this: *mut c_void, out: *mut DWORD) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let obj = &*(this as *const ConvertCharsetObj);
    ptr::write_unaligned(out, obj.prop.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn cc_do_conversion(
    this: *mut c_void,
    src: *const u8,
    src_size: *mut UINT,
    dst: *mut u8,
    dst_size: *mut UINT,
) -> HRESULT {
    let obj = &*(this as *const ConvertCharsetObj);
    ConvertINetString(
        ptr::null_mut(),
        obj.src_cp.load(Ordering::Acquire),
        obj.dst_cp.load(Ordering::Acquire),
        src,
        src_size as *mut i32,
        dst,
        dst_size as *mut i32,
    )
}

unsafe extern "win64" fn cc_do_conv_to_unicode(
    this: *mut c_void,
    src: *const u8,
    src_size: *mut UINT,
    dst: *mut u16,
    dst_size: *mut UINT,
) -> HRESULT {
    let obj = &*(this as *const ConvertCharsetObj);
    ConvertINetMultiByteToUnicode(
        ptr::null_mut(),
        obj.src_cp.load(Ordering::Acquire),
        src,
        src_size as *mut i32,
        dst,
        dst_size as *mut i32,
    )
}

unsafe extern "win64" fn cc_do_conv_from_unicode(
    this: *mut c_void,
    src: *const u16,
    src_size: *mut UINT,
    dst: *mut u8,
    dst_size: *mut UINT,
) -> HRESULT {
    let obj = &*(this as *const ConvertCharsetObj);
    ConvertINetUnicodeToMultiByte(
        ptr::null_mut(),
        obj.dst_cp.load(Ordering::Acquire),
        src,
        src_size as *mut i32,
        dst,
        dst_size as *mut i32,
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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
    if out.is_null() {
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
    if out.is_null() || charset.is_null() {
        return E_FAIL;
    }
    let query = read_wstr_unaligned(charset);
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
    if pbstr.is_null() {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(lcid) else {
        return E_FAIL;
    };
    let mut wide: Vec<u16> = entry.rfc.encode_utf16().collect();
    wide.push(0);
    let bstr = SysAllocString(wide.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(pbstr, bstr);
    S_OK
}

unsafe fn ml_get_rfc1766_info_impl(locale: u32, out: *mut RFC1766INFO) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(entry) = rfc1766_from_lcid(locale) else {
        return E_INVALIDARG;
    };
    let mut info = RFC1766INFO {
        lcid: locale,
        wszRfc1766: [0; MAX_RFC1766_NAME],
        wszLocaleName: [0; MAX_LOCALE_NAME],
    };
    write_wbuf(&mut info.wszRfc1766, entry.rfc);
    write_wbuf(&mut info.wszLocaleName, entry.name);
    ptr::write_unaligned(out, info);
    S_OK
}

unsafe fn ml_create_convert_charset_impl(
    src_cp: UINT,
    dst_cp: UINT,
    prop: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let obj = ConvertCharsetObj::create();
    cc_initialize(obj, src_cp, dst_cp, prop);
    ptr::write_unaligned(out, obj);
    S_OK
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
    if out.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, total_cp_count());
    S_OK
}
unsafe extern "win64" fn ml1_get_cp_info(_this: *mut c_void, cp: UINT, out: *mut MIMECPINFO) -> HRESULT {
    ml_get_cp_info_impl(cp, out)
}
unsafe extern "win64" fn ml1_get_family_cp(_this: *mut c_void, cp: UINT, out: *mut UINT) -> HRESULT {
    if out.is_null() {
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
    if out.is_null() {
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
    if out.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumRfc1766Obj::create());
    S_OK
}
unsafe extern "win64" fn ml1_get_rfc1766_info(_this: *mut c_void, lcid: u32, out: *mut RFC1766INFO) -> HRESULT {
    ml_get_rfc1766_info_impl(lcid, out)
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
    if out.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumCodePageObj::create(flags));
    S_OK
}
unsafe extern "win64" fn ml3_enum_rfc1766(_this: *mut c_void, _lang: u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(out, EnumRfc1766Obj::create());
    S_OK
}
unsafe extern "win64" fn ml3_get_rfc1766_info(_this: *mut c_void, locale: u32, _lang: u16, out: *mut RFC1766INFO) -> HRESULT {
    ml_get_rfc1766_info_impl(locale, out)
}
unsafe extern "win64" fn ml3_convert_in_istream(
    _this: *mut c_void,
    mode: *mut DWORD,
    _flag: DWORD,
    _fallback: *const u16,
    src_enc: DWORD,
    dst_enc: DWORD,
    pstm_in: *mut c_void,
    pstm_out: *mut c_void,
) -> HRESULT {
    let src = match read_all_istream(pstm_in) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let mut src_len = src.len() as i32;
    let mut dst_len = 0i32;
    let hr = ConvertINetString(
        mode,
        src_enc,
        dst_enc,
        src.as_ptr(),
        &mut src_len,
        ptr::null_mut(),
        &mut dst_len,
    );
    if hr < 0 {
        return hr;
    }
    let mut dst = vec![0u8; dst_len.max(0) as usize];
    let hr = ConvertINetString(
        mode,
        src_enc,
        dst_enc,
        src.as_ptr(),
        &mut src_len,
        dst.as_mut_ptr(),
        &mut dst_len,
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
    mode: *mut DWORD,
    enc: DWORD,
    src: *const u16,
    src_sz: *mut UINT,
    dst: *mut u8,
    dst_sz: *mut UINT,
    _flag: DWORD,
    _fallback: *const u16,
) -> HRESULT {
    ConvertINetUnicodeToMultiByte(mode, enc, src, src_sz as *mut i32, dst, dst_sz as *mut i32)
}
unsafe extern "win64" fn ml3_detect_cp_in_istream(
    _this: *mut c_void,
    _flag: DWORD,
    pref_cp: DWORD,
    pstm_in: *mut c_void,
    lp_encoding: *mut DetectEncodingInfo,
    pn_scores: *mut i32,
) -> HRESULT {
    if lp_encoding.is_null() || pn_scores.is_null() {
        return E_INVALIDARG;
    }
    let max_scores = ptr::read_unaligned(pn_scores).max(0) as usize;
    if max_scores == 0 {
        return E_INVALIDARG;
    }
    let data = match read_all_istream(pstm_in) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let detected = detect_encoding_bytes(&data, pref_cp);
    let count = detected.len().min(max_scores);
    for (i, item) in detected.iter().take(count).enumerate() {
        ptr::write_unaligned(lp_encoding.add(i), *item);
    }
    ptr::write_unaligned(pn_scores, count as i32);
    S_OK
}
unsafe extern "win64" fn ml3_detect_input_cp(
    _this: *mut c_void,
    _flag: DWORD,
    pref_cp: DWORD,
    p_src: *const u8,
    pc_src: *mut i32,
    lp_encoding: *mut DetectEncodingInfo,
    pn_scores: *mut i32,
) -> HRESULT {
    if p_src.is_null() || pc_src.is_null() || lp_encoding.is_null() || pn_scores.is_null() {
        return E_INVALIDARG;
    }
    let max_scores = ptr::read_unaligned(pn_scores).max(0) as usize;
    if max_scores == 0 {
        return E_INVALIDARG;
    }
    let src_len = ptr::read_unaligned(pc_src);
    let data = read_cstr_bytes(p_src, src_len as isize);
    let detected = detect_encoding_bytes(&data, pref_cp);
    let count = detected.len().min(max_scores);
    for (i, item) in detected.iter().take(count).enumerate() {
        ptr::write_unaligned(lp_encoding.add(i), *item);
    }
    ptr::write_unaligned(pn_scores, count as i32);
    S_OK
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
                write_wstr_n(out, cap as usize, entry.description);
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
    if out.is_null() {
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
    if out.is_null() {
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
    if crate::kernel32::string::IsValidCodePage(cp) != 0 || find_family_codepage(cp).is_some() {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn ml3_detect_outbound_cp(
    _this: *mut c_void,
    _flags: DWORD,
    src: LPCWSTR,
    cch: UINT,
    pref: *const UINT,
    n_pref: UINT,
    detected: *mut UINT,
    pn_detected: *mut UINT,
    _special: *const u16,
) -> HRESULT {
    if detected.is_null() || pn_detected.is_null() {
        return E_INVALIDARG;
    }
    let cap = ptr::read_unaligned(pn_detected);
    if cap == 0 {
        return E_INVALIDARG;
    }
    let units = if src.is_null() || cch == 0 {
        Vec::new()
    } else {
        read_wunits_unaligned(src, cch as isize)
    };
    let all_ascii = units.iter().all(|&u| u < 0x80);
    let mut chosen = CP_UTF8;
    if !pref.is_null() && n_pref > 0 {
        for i in 0..(n_pref as usize) {
            let pcp = ptr::read_unaligned(pref.add(i));
            if pcp == CP_UTF8 || (all_ascii && (pcp == CP_USASCII || pcp == 1252)) {
                chosen = pcp;
                break;
            }
        }
    } else if all_ascii && !units.is_empty() {
        chosen = CP_USASCII;
    }
    ptr::write_unaligned(detected, chosen);
    ptr::write_unaligned(pn_detected, 1);
    S_OK
}
unsafe extern "win64" fn ml3_detect_outbound_cp_istream(
    _this: *mut c_void,
    _flags: DWORD,
    _pstm: *mut c_void,
    _pref: *const UINT,
    _n_pref: UINT,
    detected: *mut UINT,
    pn_detected: *mut UINT,
    _special: *const u16,
) -> HRESULT {
    if detected.is_null() || pn_detected.is_null() || ptr::read_unaligned(pn_detected) == 0 {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(detected, CP_UTF8);
    ptr::write_unaligned(pn_detected, 1);
    S_OK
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

fn char_codepages_mask(ch: u16) -> u32 {
    if ch < 0x80 {
        return FS_LATIN1
            | FS_LATIN2
            | FS_CYRILLIC
            | FS_GREEK
            | FS_TURKISH
            | FS_HEBREW
            | FS_ARABIC
            | FS_BALTIC
            | FS_VIETNAMESE
            | FS_THAI
            | FS_JISJAPAN
            | FS_CHINESESIMP
            | FS_WANSUNG
            | FS_CHINESETRAD;
    }
    let mut mask = 0u32;
    let single = [ch];
    for script in MLANG_DATA.iter().take(MLANG_DATA.len().saturating_sub(1)) {
        if let Some(bit) = cp_to_fs_bit(script.family_codepage) {
            if let Ok((_, used_default)) =
                unsafe { crate::kernel32::string::wide_to_mb(script.family_codepage, 0, &single, None) }
            {
                if !used_default {
                    mask |= bit;
                }
            }
        }
    }
    if mask == 0 {
        // Fallback script heuristics when ICU is unavailable
        mask = match ch {
            0x00A0..=0x00FF => FS_LATIN1,
            0x0100..=0x017F => FS_LATIN2 | FS_BALTIC | FS_TURKISH,
            0x0370..=0x03FF => FS_GREEK,
            0x0400..=0x04FF => FS_CYRILLIC,
            0x0590..=0x05FF => FS_HEBREW,
            0x0600..=0x06FF => FS_ARABIC,
            0x0E00..=0x0E7F => FS_THAI,
            0x3040..=0x30FF => FS_JISJAPAN,
            0xAC00..=0xD7AF => FS_WANSUNG,
            0x4E00..=0x9FFF => FS_CHINESESIMP | FS_CHINESETRAD | FS_JISJAPAN,
            _ => FS_LATIN1,
        };
    }
    mask
}

unsafe fn fl_get_char_cps_impl(ch: u16, out: *mut DWORD) -> HRESULT {
    if out.is_null() {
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
    if !codepages.is_null() {
        ptr::write_unaligned(codepages, 0);
    }
    if !ret_len.is_null() {
        ptr::write_unaligned(ret_len, 0);
    }
    if src.is_null() || src_len <= 0 {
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
    if out.is_null() {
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
    if out.is_null() {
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
            if let Some(cp) = fs_bit_to_cp(mask) {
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
unsafe extern "win64" fn fl_get_font_cps(
    _this: *mut c_void,
    hdc: HANDLE,
    hfont: HANDLE,
    out: *mut DWORD,
) -> HRESULT {
    if !out.is_null() {
        ptr::write_unaligned(out, 0);
    }
    if hdc.is_null() || hfont.is_null() {
        return E_FAIL;
    }
    if !out.is_null() {
        ptr::write_unaligned(out, FS_LATIN1);
    }
    S_OK
}
unsafe extern "win64" fn fl1_map_font(
    _this: *mut c_void,
    hdc: HANDLE,
    _cps: DWORD,
    src_font: HANDLE,
    dst_font: *mut HANDLE,
) -> HRESULT {
    if hdc.is_null() || src_font.is_null() {
        return E_FAIL;
    }
    if !dst_font.is_null() {
        ptr::write_unaligned(dst_font, src_font);
    }
    S_OK
}
unsafe extern "win64" fn fl_release_font(_this: *mut c_void, hfont: HANDLE) -> HRESULT {
    if hfont.is_null() { E_FAIL } else { S_OK }
}
unsafe extern "win64" fn fl_reset_font_mapping(_this: *mut c_void) -> HRESULT {
    S_OK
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
    _ch: u16,
    out_font: *mut HANDLE,
) -> HRESULT {
    if hdc.is_null() || out_font.is_null() {
        return if out_font.is_null() { E_INVALIDARG } else { E_FAIL };
    }
    if cps == 0 {
        return E_FAIL;
    }
    // Return NULL font handle safely if no GDI current font is attached; caller handles fallback.
    ptr::write_unaligned(out_font, ptr::null_mut());
    E_FAIL
}
unsafe extern "win64" fn fl2_get_font_unicode_ranges(
    _this: *mut c_void,
    hdc: HANDLE,
    pui_ranges: *mut UINT,
    p_uranges: *mut UNICODERANGE,
) -> HRESULT {
    if pui_ranges.is_null() {
        return E_INVALIDARG;
    }
    if hdc.is_null() {
        return E_FAIL;
    }
    // Report Basic Latin + Latin-1 Supplement range.
    const DEFAULT_RANGES: &[UNICODERANGE] = &[
        UNICODERANGE { wcFrom: 0x0020, wcTo: 0x007E },
        UNICODERANGE { wcFrom: 0x00A0, wcTo: 0x00FF },
    ];
    if p_uranges.is_null() {
        ptr::write_unaligned(pui_ranges, DEFAULT_RANGES.len() as UINT);
        return S_OK;
    }
    let cap = ptr::read_unaligned(pui_ranges) as usize;
    let count = DEFAULT_RANGES.len().min(cap);
    for (i, r) in DEFAULT_RANGES.iter().take(count).enumerate() {
        ptr::write_unaligned(p_uranges.add(i), *r);
    }
    ptr::write_unaligned(pui_ranges, count as UINT);
    S_OK
}
unsafe extern "win64" fn fl2_get_script_font_info(
    _this: *mut c_void,
    sid: u8,
    flags: DWORD,
    pui_fonts: *mut UINT,
    p_script_font: *mut SCRIPTFONTINFO,
) -> HRESULT {
    if pui_fonts.is_null() {
        return E_INVALIDARG;
    }
    let effective = if flags == 0 { SCRIPTCONTF_PROPORTIONAL_FONT } else { flags };
    let cap = ptr::read_unaligned(pui_fonts) as usize;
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
unsafe extern "win64" fn lb_break_line_w(
    _this: *mut c_void,
    _locale: u32,
    src: *const u16,
    cch_src: i32,
    max_cols: i32,
    pcch_line: *mut i32,
    pcch_skip: *mut i32,
) -> HRESULT {
    if pcch_line.is_null() || pcch_skip.is_null() {
        return E_INVALIDARG;
    }
    let mut line = cch_src.max(0);
    let mut skip = 0i32;
    if !src.is_null() && cch_src > max_cols && max_cols > 0 {
        line = max_cols;
        let mut i = max_cols - 1;
        while i >= 0 {
            if ptr::read_unaligned(src.add(i as usize)) == b' ' as u16 {
                while i >= 0 && ptr::read_unaligned(src.add(i as usize)) == b' ' as u16 {
                    i -= 1;
                    line -= 1;
                    skip += 1;
                }
                break;
            }
            i -= 1;
        }
    }
    ptr::write_unaligned(pcch_line, line);
    ptr::write_unaligned(pcch_skip, skip);
    S_OK
}
unsafe extern "win64" fn lb_break_line_a(
    _this: *mut c_void,
    _locale: u32,
    cp: UINT,
    src: *const u8,
    cch_src: i32,
    max_cols: i32,
    pcch_line: *mut i32,
    pcch_skip: *mut i32,
) -> HRESULT {
    if pcch_line.is_null() || pcch_skip.is_null() {
        return E_INVALIDARG;
    }
    let mut line = cch_src.max(0);
    let mut skip = 0i32;
    if !src.is_null() && (cp == CP_USASCII || cp == 1252 || cp == CP_UTF8) && cch_src > max_cols && max_cols > 0 {
        line = max_cols;
        let mut i = max_cols - 1;
        while i >= 0 {
            if ptr::read_unaligned(src.add(i as usize)) == b' ' {
                while i >= 0 && ptr::read_unaligned(src.add(i as usize)) == b' ' {
                    i -= 1;
                    line -= 1;
                    skip += 1;
                }
                break;
            }
            i -= 1;
        }
    }
    ptr::write_unaligned(pcch_line, line);
    ptr::write_unaligned(pcch_skip, skip);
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if riid.is_null() {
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() {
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
    if ppv.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(ppv, ptr::null_mut());
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = ptr::read_unaligned(riid);
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    let clsid = ptr::read_unaligned(rclsid);
    let kind = if clsid == CLSID_CMultiLanguage {
        MlangClassKind::MultiLanguage
    } else if clsid == CLSID_CMLangConvertCharset {
        MlangClassKind::ConvertCharset
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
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
            assert_eq!(mask, FS_LATIN1);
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
            assert_ne!(ch_cps & FS_LATIN1, 0);
            ((*fl1_vtbl).release)(gfl);
        }
    }
}
