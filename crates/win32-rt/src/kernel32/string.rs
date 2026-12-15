//! Code pages, string comparison/mapping and locale information (NLS),
//! backed natively by Apple's system ICU (`/usr/lib/libicucore.A.dylib`).
//!
//! Default process ANSI/OEM code page is UTF-8 (65001, matching Windows 10 1903+
//! "Use Unicode UTF-8 for worldwide language support"), while explicit Windows
//! code pages (1250–1258, 932, 936, 949, 950, 437, 850, 866, 28591, etc.) and
//! the installed LCIDs and locale names are resolved through the ICU data
//! and the Windows-specific NLS profiles under this module.

use crate::strings::*;
use crate::teb;
use crate::types::*;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

fn set_err(e: u32) {
    teb::set_last_error(e);
}

pub const CP_ACP: u32 = 0;
pub const CP_OEMCP: u32 = 1;
pub const CP_MACCP: u32 = 2;
pub const CP_THREAD_ACP: u32 = 3;
const CP_SYMBOL: u32 = 42;
pub const CP_UTF7: u32 = 65000;
pub const CP_UTF8: u32 = 65001;

const MB_ERR_INVALID_CHARS: u32 = 0x8;
const WC_ERR_INVALID_CHARS: u32 = 0x80;

pub const LOCALE_NAME: &str = "en-US";
pub const LCID_EN_US: u32 = 0x0409;

// ---------------------------------------------------------------------------
// Dynamic Apple libicucore.A.dylib loader (macOS + iOS)
// ---------------------------------------------------------------------------

mod icu {
    use super::*;

    pub const UDAT_FULL: i32 = 0;
    pub const UDAT_MEDIUM: i32 = 2;
    pub const UDAT_SHORT: i32 = 3;
    pub const UDAT_NONE: i32 = -1;

    pub const UDAT_ERAS: i32 = 0;
    pub const UDAT_MONTHS: i32 = 1;
    pub const UDAT_STANDALONE_MONTHS: i32 = 10;
    pub const UDAT_STANDALONE_SHORT_MONTHS: i32 = 11;
    pub const UDAT_SHORT_MONTHS: i32 = 2;
    pub const UDAT_WEEKDAYS: i32 = 3;
    pub const UDAT_SHORT_WEEKDAYS: i32 = 4;
    pub const UDAT_AM_PMS: i32 = 5;
    pub const UDAT_SHORTER_WEEKDAYS: i32 = 20;

    pub const UNUM_DECIMAL: i32 = 1;
    pub const UNUM_CURRENCY: i32 = 2;
    pub const UNUM_PERCENT: i32 = 3;
    pub const UNUM_CURRENCY_ACCOUNTING: i32 = 12;

    pub const UNUM_DECIMAL_SEPARATOR_SYMBOL: i32 = 0;
    pub const UNUM_GROUPING_SEPARATOR_SYMBOL: i32 = 1;
    pub const UNUM_PERCENT_SYMBOL: i32 = 3;
    pub const UNUM_MINUS_SIGN_SYMBOL: i32 = 6;
    pub const UNUM_CURRENCY_SYMBOL: i32 = 8;
    pub const UNUM_INTL_CURRENCY_SYMBOL: i32 = 9;
    pub const UNUM_PERMILL_SYMBOL: i32 = 12;
    pub const UNUM_INFINITY_SYMBOL: i32 = 14;
    pub const UNUM_NAN_SYMBOL: i32 = 15;

    pub const UNUM_MAX_FRACTION_DIGITS: i32 = 6;
    pub const UNUM_GROUPING_SIZE: i32 = 10;
    pub const UNUM_SECONDARY_GROUPING_SIZE: i32 = 15;

    pub const UCAL_FIRST_DAY_OF_WEEK: i32 = 1;
    pub const UCAL_MINIMAL_DAYS_IN_FIRST_WEEK: i32 = 2;

    pub const UCOL_CASE_FIRST: i32 = 2;
    pub const UCOL_STRENGTH: i32 = 5;
    pub const UCOL_NUMERIC_COLLATION: i32 = 7;

    pub const UCOL_PRIMARY: i32 = 0;
    pub const UCOL_SECONDARY: i32 = 1;
    pub const UCOL_QUATERNARY: i32 = 3;
    pub const UCOL_ON: i32 = 17;
    pub const UCOL_LOWER_FIRST: i32 = 24;

    pub const ULOC_LAYOUT_RTL: i32 = 1;
    pub const UMS_US: i32 = 1;

    pub type UConverterToUCallback = unsafe extern "C" fn(
        *const c_void,
        *mut c_void,
        *const c_char,
        i32,
        i32,
        *mut i32,
    );

    pub type UConverterFromUCallback = unsafe extern "C" fn(
        *const c_void,
        *mut c_void,
        *const u16,
        i32,
        i32,
        i32,
        *mut i32,
    );

    type SearchOpen = unsafe extern "C" fn(
        *const u16, i32, *const u16, i32, *const c_void, *mut c_void, *mut i32,
    ) -> *mut c_void;
    type SearchStep = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;

    pub struct SearchApi {
        pub open: SearchOpen,
        pub set_attribute: unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32),
        pub first: SearchStep,
        pub last: SearchStep,
        pub next: SearchStep,
        pub previous: SearchStep,
        pub length: unsafe extern "C" fn(*const c_void) -> i32,
        pub close: unsafe extern "C" fn(*mut c_void),
    }

    type CharName = unsafe extern "C" fn(i32, i32, *mut c_char, i32, *mut i32) -> i32;
    type Decomposition = unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32;

    pub struct CharacterApi {
        pub direction: unsafe extern "C" fn(i32) -> i32,
        pub name: CharName,
        pub nfkd: unsafe extern "C" fn(*mut i32) -> *const c_void,
        pub raw: Decomposition,
    }

    type ComposePair = unsafe extern "C" fn(*const c_void, i32, i32) -> i32;
    type CollatorVersion = unsafe extern "C" fn(*const c_void, *mut u8);
    type CollatorLocale = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char;

    pub struct IcuNls {
        pub decomposition: Option<Decomposition>,
        pub compose_pair: Option<ComposePair>,
        pub ucol_version: Option<CollatorVersion>,
        pub ucol_locale: Option<CollatorLocale>,
        pub search: Option<SearchApi>,
        pub characters: Option<CharacterApi>,
        pub uloc_to_language_tag: unsafe extern "C" fn(*const c_char, *mut c_char, i32, i8, *mut i32) -> i32,
        pub uloc_for_language_tag: unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32, *mut i32) -> i32,
        pub uloc_get_lcid: unsafe extern "C" fn(*const c_char) -> u32,
        pub uloc_get_locale_for_lcid: unsafe extern "C" fn(u32, *mut c_char, i32, *mut i32) -> i32,
        pub uloc_get_language: unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32,
        pub uloc_get_country: unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32,
        pub uloc_get_script: unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32,
        pub uloc_get_iso3_language: unsafe extern "C" fn(*const c_char) -> *const c_char,
        pub uloc_get_iso3_country: unsafe extern "C" fn(*const c_char) -> *const c_char,
        pub uloc_get_display_name: unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32,
        pub uloc_get_display_language: unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32,
        pub uloc_get_display_country: unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32,
        pub uloc_get_char_orientation: unsafe extern "C" fn(*const c_char, *mut i32) -> i32,
        pub uloc_count_available: unsafe extern "C" fn() -> i32,
        pub uloc_get_available: unsafe extern "C" fn(i32) -> *const c_char,
        pub ulocdata_get_measurement_system: unsafe extern "C" fn(*const c_char, *mut i32) -> i32,
        pub unum_open: unsafe extern "C" fn(i32, *const u16, i32, *const c_char, *mut c_void, *mut i32) -> *mut c_void,
        pub unum_get_symbol: unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32,
        pub unum_get_attribute: unsafe extern "C" fn(*const c_void, i32) -> i32,
        pub unum_to_pattern: unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32,
        pub unum_close: unsafe extern "C" fn(*mut c_void),
        pub udat_open: unsafe extern "C" fn(i32, i32, *const c_char, *const u16, i32, *const u16, i32, *mut i32) -> *mut c_void,
        pub udat_to_pattern: unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32,
        pub udat_get_symbols: unsafe extern "C" fn(*const c_void, i32, i32, *mut u16, i32, *mut i32) -> i32,
        pub udat_close: unsafe extern "C" fn(*mut c_void),
        pub udatpg_open: unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void,
        pub udatpg_get_best_pattern: unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32,
        pub udatpg_close: unsafe extern "C" fn(*mut c_void),
        pub ucal_open: unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut i32) -> *mut c_void,
        pub ucal_get_attribute: unsafe extern "C" fn(*const c_void, i32) -> i32,
        pub ucal_close: unsafe extern "C" fn(*mut c_void),
        pub ucurr_for_locale: unsafe extern "C" fn(*const c_char, *mut u16, i32, *mut i32) -> i32,
        pub ucurr_get_name: unsafe extern "C" fn(*const u16, *const c_char, i32, *mut i8, *mut i32, *mut i32) -> *const u16,
        pub ucol_open: unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void,
        pub ucol_set_attribute: unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32),
        pub ucol_strcoll: unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32,
        pub ucol_get_sort_key: unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32,
        pub ucol_close: unsafe extern "C" fn(*mut c_void),
        pub u_str_to_lower: unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32,
        pub u_str_to_upper: unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32,
        pub u_str_to_title: unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *mut c_void, *const c_char, *mut i32) -> i32,
        pub u_str_fold_case: unsafe extern "C" fn(*mut u16, i32, *const u16, i32, u32, *mut i32) -> i32,
        pub unorm2_get_nfd_instance: unsafe extern "C" fn(*mut i32) -> *const c_void,
        pub unorm2_normalize: unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32,
        pub u_char_type: unsafe extern "C" fn(i32) -> i8,
        pub utrans_open_u: unsafe extern "C" fn(*const u16, i32, i32, *const u16, i32, *mut c_void, *mut i32) -> *mut c_void,
        pub utrans_trans_uchars: unsafe extern "C" fn(*const c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut i32),
        pub utrans_close: unsafe extern "C" fn(*mut c_void),
        pub ucnv_open: unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void,
        pub ucnv_to_uchars: unsafe extern "C" fn(*mut c_void, *mut u16, i32, *const c_char, i32, *mut i32) -> i32,
        pub ucnv_from_uchars: unsafe extern "C" fn(*mut c_void, *mut c_char, i32, *const u16, i32, *mut i32) -> i32,
        pub ucnv_set_to_u_callback: unsafe extern "C" fn(
            *mut c_void,
            UConverterToUCallback,
            *const c_void,
            *mut Option<UConverterToUCallback>,
            *mut *const c_void,
            *mut i32,
        ),
        pub ucnv_to_u_cb_stop: UConverterToUCallback,
        pub ucnv_set_subst_chars: unsafe extern "C" fn(*mut c_void, *const c_char, i8, *mut i32),
        pub ucnv_set_from_u_callback: unsafe extern "C" fn(
            *mut c_void,
            UConverterFromUCallback,
            *const c_void,
            *mut Option<UConverterFromUCallback>,
            *mut *const c_void,
            *mut i32,
        ),
        pub ucnv_from_u_cb_substitute: UConverterFromUCallback,
        pub ucnv_get_max_char_size: unsafe extern "C" fn(*const c_void) -> i8,
        pub ucnv_close: unsafe extern "C" fn(*mut c_void),
    }

    pub fn api() -> Option<&'static IcuNls> {
        static ICU: OnceLock<Option<IcuNls>> = OnceLock::new();
        ICU.get_or_init(|| unsafe {
            let mut handle: *mut c_void = std::ptr::null_mut();
            for p in [c"/usr/lib/libicucore.A.dylib", c"libicucore.A.dylib", c"libicucore.dylib"] {
                let h = libc::dlopen(p.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if !h.is_null() {
                    handle = h;
                    break;
                }
            }
            if handle.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:expr, $ty:ty) => {{
                    let p = libc::dlsym(handle, $name.as_ptr());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, $ty>(p)
                }};
            }
            // An older system ICU may lack string search. Resolve it
            // independently so basic conversions remain available there.
            let search = (|| Some(SearchApi {
                open: sym!(c"usearch_openFromCollator", SearchOpen),
                set_attribute: sym!(c"usearch_setAttribute", unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)),
                first: sym!(c"usearch_first", SearchStep),
                last: sym!(c"usearch_last", SearchStep),
                next: sym!(c"usearch_next", SearchStep),
                previous: sym!(c"usearch_previous", SearchStep),
                length: sym!(c"usearch_getMatchedLength", unsafe extern "C" fn(*const c_void) -> i32),
                close: sym!(c"usearch_close", unsafe extern "C" fn(*mut c_void)),
            }))();
            Some(IcuNls {
                decomposition: (|| Some(sym!(c"unorm2_getDecomposition", Decomposition)))(),
                compose_pair: (|| Some(sym!(c"unorm2_composePair", ComposePair)))(),
                ucol_version: (|| Some(sym!(c"ucol_getVersion", CollatorVersion)))(),
                ucol_locale: (|| Some(sym!(c"ucol_getLocaleByType", CollatorLocale)))(),
                search,
                characters: (|| Some(CharacterApi {
                    direction: sym!(c"u_charDirection", unsafe extern "C" fn(i32) -> i32),
                    name: sym!(c"u_charName", CharName),
                    nfkd: sym!(c"unorm2_getNFKDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
                    raw: sym!(c"unorm2_getRawDecomposition", Decomposition),
                }))(),
                uloc_to_language_tag: sym!(c"uloc_toLanguageTag", unsafe extern "C" fn(*const c_char, *mut c_char, i32, i8, *mut i32) -> i32),
                uloc_for_language_tag: sym!(c"uloc_forLanguageTag", unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32, *mut i32) -> i32),
                uloc_get_lcid: sym!(c"uloc_getLCID", unsafe extern "C" fn(*const c_char) -> u32),
                uloc_get_locale_for_lcid: sym!(c"uloc_getLocaleForLCID", unsafe extern "C" fn(u32, *mut c_char, i32, *mut i32) -> i32),
                uloc_get_language: sym!(c"uloc_getLanguage", unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32),
                uloc_get_country: sym!(c"uloc_getCountry", unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32),
                uloc_get_script: sym!(c"uloc_getScript", unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32),
                uloc_get_iso3_language: sym!(c"uloc_getISO3Language", unsafe extern "C" fn(*const c_char) -> *const c_char),
                uloc_get_iso3_country: sym!(c"uloc_getISO3Country", unsafe extern "C" fn(*const c_char) -> *const c_char),
                uloc_get_display_name: sym!(c"uloc_getDisplayName", unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32),
                uloc_get_display_language: sym!(c"uloc_getDisplayLanguage", unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32),
                uloc_get_display_country: sym!(c"uloc_getDisplayCountry", unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32),
                uloc_get_char_orientation: sym!(c"uloc_getCharacterOrientation", unsafe extern "C" fn(*const c_char, *mut i32) -> i32),
                uloc_count_available: sym!(c"uloc_countAvailable", unsafe extern "C" fn() -> i32),
                uloc_get_available: sym!(c"uloc_getAvailable", unsafe extern "C" fn(i32) -> *const c_char),
                ulocdata_get_measurement_system: sym!(c"ulocdata_getMeasurementSystem", unsafe extern "C" fn(*const c_char, *mut i32) -> i32),
                unum_open: sym!(c"unum_open", unsafe extern "C" fn(i32, *const u16, i32, *const c_char, *mut c_void, *mut i32) -> *mut c_void),
                unum_get_symbol: sym!(c"unum_getSymbol", unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32),
                unum_get_attribute: sym!(c"unum_getAttribute", unsafe extern "C" fn(*const c_void, i32) -> i32),
                unum_to_pattern: sym!(c"unum_toPattern", unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32),
                unum_close: sym!(c"unum_close", unsafe extern "C" fn(*mut c_void)),
                udat_open: sym!(c"udat_open", unsafe extern "C" fn(i32, i32, *const c_char, *const u16, i32, *const u16, i32, *mut i32) -> *mut c_void),
                udat_to_pattern: sym!(c"udat_toPattern", unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32),
                udat_get_symbols: sym!(c"udat_getSymbols", unsafe extern "C" fn(*const c_void, i32, i32, *mut u16, i32, *mut i32) -> i32),
                udat_close: sym!(c"udat_close", unsafe extern "C" fn(*mut c_void)),
                udatpg_open: sym!(c"udatpg_open", unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void),
                udatpg_get_best_pattern: sym!(c"udatpg_getBestPattern", unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32),
                udatpg_close: sym!(c"udatpg_close", unsafe extern "C" fn(*mut c_void)),
                ucal_open: sym!(c"ucal_open", unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut i32) -> *mut c_void),
                ucal_get_attribute: sym!(c"ucal_getAttribute", unsafe extern "C" fn(*const c_void, i32) -> i32),
                ucal_close: sym!(c"ucal_close", unsafe extern "C" fn(*mut c_void)),
                ucurr_for_locale: sym!(c"ucurr_forLocale", unsafe extern "C" fn(*const c_char, *mut u16, i32, *mut i32) -> i32),
                ucurr_get_name: sym!(c"ucurr_getName", unsafe extern "C" fn(*const u16, *const c_char, i32, *mut i8, *mut i32, *mut i32) -> *const u16),
                ucol_open: sym!(c"ucol_open", unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void),
                ucol_set_attribute: sym!(c"ucol_setAttribute", unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)),
                ucol_strcoll: sym!(c"ucol_strcoll", unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32),
                ucol_get_sort_key: sym!(c"ucol_getSortKey", unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32),
                ucol_close: sym!(c"ucol_close", unsafe extern "C" fn(*mut c_void)),
                u_str_to_lower: sym!(c"u_strToLower", unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32),
                u_str_to_upper: sym!(c"u_strToUpper", unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32),
                u_str_to_title: sym!(c"u_strToTitle", unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *mut c_void, *const c_char, *mut i32) -> i32),
                u_str_fold_case: sym!(c"u_strFoldCase", unsafe extern "C" fn(*mut u16, i32, *const u16, i32, u32, *mut i32) -> i32),
                unorm2_get_nfd_instance: sym!(c"unorm2_getNFDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
                unorm2_normalize: sym!(c"unorm2_normalize", unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32),
                u_char_type: sym!(c"u_charType", unsafe extern "C" fn(i32) -> i8),
                utrans_open_u: sym!(c"utrans_openU", unsafe extern "C" fn(*const u16, i32, i32, *const u16, i32, *mut c_void, *mut i32) -> *mut c_void),
                utrans_trans_uchars: sym!(c"utrans_transUChars", unsafe extern "C" fn(*const c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut i32)),
                utrans_close: sym!(c"utrans_close", unsafe extern "C" fn(*mut c_void)),
                ucnv_open: sym!(c"ucnv_open", unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void),
                ucnv_to_uchars: sym!(c"ucnv_toUChars", unsafe extern "C" fn(*mut c_void, *mut u16, i32, *const c_char, i32, *mut i32) -> i32),
                ucnv_from_uchars: sym!(c"ucnv_fromUChars", unsafe extern "C" fn(*mut c_void, *mut c_char, i32, *const u16, i32, *mut i32) -> i32),
                ucnv_set_to_u_callback: sym!(
                    c"ucnv_setToUCallBack",
                    unsafe extern "C" fn(
                        *mut c_void,
                        UConverterToUCallback,
                        *const c_void,
                        *mut Option<UConverterToUCallback>,
                        *mut *const c_void,
                        *mut i32,
                    )
                ),
                ucnv_to_u_cb_stop: sym!(c"UCNV_TO_U_CALLBACK_STOP", UConverterToUCallback),
                ucnv_set_subst_chars: sym!(c"ucnv_setSubstChars", unsafe extern "C" fn(*mut c_void, *const c_char, i8, *mut i32)),
                ucnv_set_from_u_callback: sym!(
                    c"ucnv_setFromUCallBack",
                    unsafe extern "C" fn(
                        *mut c_void,
                        UConverterFromUCallback,
                        *const c_void,
                        *mut Option<UConverterFromUCallback>,
                        *mut *const c_void,
                        *mut i32,
                    )
                ),
                ucnv_from_u_cb_substitute: sym!(c"UCNV_FROM_U_CALLBACK_SUBSTITUTE", UConverterFromUCallback),
                ucnv_get_max_char_size: sym!(c"ucnv_getMaxCharSize", unsafe extern "C" fn(*const c_void) -> i8),
                ucnv_close: sym!(c"ucnv_close", unsafe extern "C" fn(*mut c_void)),
            })
        })
        .as_ref()
    }

    pub fn c_str(s: &str) -> CString {
        CString::new(s).unwrap_or_else(|_| CString::new("en_US").unwrap())
    }

    pub unsafe fn call_u16_str(f: impl FnOnce(*mut u16, i32, *mut i32) -> i32) -> Option<String> {
        let mut buf = [0u16; 128];
        let mut st = 0i32;
        let n = f(buf.as_mut_ptr(), buf.len() as i32, &mut st);
        if st <= 0 && n >= 0 {
            let len = (n as usize).min(buf.len());
            return Some(String::from_utf16_lossy(&buf[..len]));
        }
        None
    }

    pub unsafe fn call_ascii_str(f: impl FnOnce(*mut c_char, i32, *mut i32) -> i32) -> Option<String> {
        let mut buf = [0 as c_char; 128];
        let mut st = 0i32;
        let n = f(buf.as_mut_ptr(), buf.len() as i32, &mut st);
        if st <= 0 && n >= 0 {
            let len = (n as usize).min(buf.len() - 1);
            buf[len] = 0;
            return Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned());
        }
        None
    }

    pub fn transliterate(id: &str, input: &[u16]) -> Option<Vec<u16>> {
        let a = api()?;
        let id_u16: Vec<u16> = id.encode_utf16().collect();
        unsafe {
            let mut st = 0i32;
            let tr = (a.utrans_open_u)(
                id_u16.as_ptr(),
                id_u16.len() as i32,
                0, // UTRANS_FORWARD
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut st,
            );
            if tr.is_null() || st > 0 {
                return None;
            }
            let cap = (input.len() * 4 + 32).max(64);
            let mut buf = vec![0u16; cap];
            buf[..input.len()].copy_from_slice(input);
            let mut text_len = input.len() as i32;
            let mut limit = input.len() as i32;
            st = 0;
            (a.utrans_trans_uchars)(tr, buf.as_mut_ptr(), &mut text_len, cap as i32, 0, &mut limit, &mut st);
            (a.utrans_close)(tr);
            if st <= 0 && text_len >= 0 {
                buf.truncate(text_len as usize);
                Some(buf)
            } else {
                None
            }
        }
    }
}

mod bestfit;
mod codepages;
mod dbcs;
mod utf7;

// Wine 12.0-rc2 dlls/kernelbase/locale.c, codepage_names. See codepages.rs.
// Each ICU name chooses the base converter. The Windows-specific maps
// in codepages.rs and dbcs.rs supply the final character assignments.
// UTF-16 names are available to internal converters, but do not have a
// multibyte NLS code page table. Aliases are selectors, not page IDs.
macro_rules! code_pages {
    ($($cp:literal => ($name:literal, $label:literal)),+ $(,)?) => {
        const CODE_PAGES: &[u32] = &[$($cp),+];

        pub(crate) fn icu_cp_name(cp: u32) -> Option<&'static str> {
            match cp {
                $($cp => Some($name),)+
                1200 => Some("UTF-16LE"),
                1201 => Some("UTF-16BE"),
                _ => None,
            }
        }

        fn code_page_label(cp: u32) -> &'static str {
            match cp {
                $($cp => $label,)+
                _ => "",
            }
        }
    };
}

code_pages! {
    37 => ("IBM037", "IBM EBCDIC US Canada"),
    437 => ("IBM437", "OEM United States"),
    500 => ("IBM500", "IBM EBCDIC International"),
    708 => ("ISO-8859-6", "Arabic ASMO"),
    720 => ("windows-720", "Arabic (Transparent ASMO)"),
    737 => ("IBM737", "OEM Greek 437G"),
    775 => ("IBM775", "OEM Baltic"),
    850 => ("IBM850", "OEM Multilingual Latin 1"),
    852 => ("IBM852", "OEM Slovak Latin 2"),
    855 => ("IBM855", "OEM Cyrillic"),
    857 => ("IBM857", "OEM Turkish"),
    860 => ("IBM860", "OEM Portuguese"),
    861 => ("IBM861", "OEM Icelandic"),
    862 => ("IBM862", "OEM Hebrew"),
    863 => ("IBM863", "OEM Canadian French"),
    864 => ("IBM864", "OEM Arabic"),
    865 => ("IBM865", "OEM Nordic"),
    866 => ("IBM866", "OEM Russian"),
    869 => ("IBM869", "OEM Greek"),
    874 => ("windows-874", "ANSI/OEM Thai"),
    875 => ("IBM875", "IBM EBCDIC Greek"),
    932 => ("windows-932", "ANSI/OEM Japanese Shift-JIS"),
    936 => ("windows-936", "ANSI/OEM Simplified Chinese GBK"),
    949 => ("windows-949", "ANSI/OEM Korean Unified Hangul"),
    950 => ("windows-950", "ANSI/OEM Traditional Chinese Big5"),
    1026 => ("IBM1026", "IBM EBCDIC Latin 5 Turkish"),
    1250 => ("windows-1250", "ANSI Eastern Europe"),
    1251 => ("windows-1251", "ANSI Cyrillic"),
    1252 => ("windows-1252", "ANSI Latin 1"),
    1253 => ("windows-1253", "ANSI Greek"),
    1254 => ("windows-1254", "ANSI Turkish"),
    1255 => ("windows-1255", "ANSI Hebrew"),
    1256 => ("windows-1256", "ANSI Arabic"),
    1257 => ("windows-1257", "ANSI Baltic"),
    1258 => ("windows-1258", "ANSI/OEM Viet Nam"),
    1361 => ("windows-949", "Korean Johab"),
    10000 => ("macintosh", "Mac Roman"),
    10001 => ("windows-932", "Mac Japanese"),
    10002 => ("windows-950", "Mac Traditional Chinese"),
    10003 => ("EUC-KR", "Mac Korean"),
    10004 => ("ISO-8859-6", "Mac Arabic"),
    10005 => ("macintosh", "Mac Hebrew"),
    10006 => ("windows-10006", "Mac Greek"),
    10007 => ("windows-10007", "Mac Cyrillic"),
    10008 => ("windows-936", "Mac Simplified Chinese"),
    10010 => ("macintosh", "Mac Romanian"),
    10017 => ("windows-10007", "Mac Ukrainian"),
    10021 => ("windows-874", "Mac Thai"),
    10029 => ("windows-10029", "Mac Latin 2"),
    10079 => ("macintosh", "Mac Icelandic"),
    10081 => ("windows-10081", "Mac Turkish"),
    10082 => ("macintosh", "Mac Croatian"),
    20127 => ("US-ASCII", "US-ASCII (7bit)"),
    20866 => ("KOI8-R", "Russian KOI8"),
    20932 => ("ibm-954", "EUC-JP"),
    20949 => ("EUC-KR", "Korean Wansung"),
    21866 => ("KOI8-U", "Ukrainian KOI8"),
    28591 => ("ISO-8859-1", "ISO 8859-1 Latin 1"),
    28592 => ("ISO-8859-2", "ISO 8859-2 Latin 2 (East European)"),
    28593 => ("ISO-8859-3", "ISO 8859-3 Latin 3 (South European)"),
    28594 => ("ISO-8859-4", "ISO 8859-4 Latin 4 (Baltic old)"),
    28595 => ("ISO-8859-5", "ISO 8859-5 Cyrillic"),
    28596 => ("ISO-8859-6", "ISO 8859-6 Arabic"),
    28597 => ("ISO-8859-7", "ISO 8859-7 Greek"),
    28598 => ("ISO-8859-8", "ISO 8859-8 Hebrew"),
    28599 => ("ISO-8859-9", "ISO 8859-9 Latin 5 (Turkish)"),
    28603 => ("ISO-8859-13", "ISO 8859-13 Latin 7 (Baltic)"),
    28605 => ("ISO-8859-15", "ISO 8859-15 Latin 9 (Euro)"),
    65000 => ("UTF-7", "65000 (UTF-7)"),
    65001 => ("UTF-8", "65001 (UTF-8)"),
}

pub fn resolve_cp(cp: u32) -> u32 {
    match cp {
        CP_ACP | CP_OEMCP => ACP,
        CP_MACCP => 10000, // LOCALE_IDEFAULTMACCODEPAGE of the system locale
        CP_THREAD_ACP => THREAD_LOCALE.with(|id| lcid_code_page(id.get())),
        c => c,
    }
}

pub fn valid_cp(cp: u32) -> bool {
    codepages::installed(resolve_cp(cp))
}

pub unsafe extern "win64" fn GetACP() -> u32 {
    ACP
}
pub unsafe extern "win64" fn GetOEMCP() -> u32 {
    ACP
}
pub unsafe extern "win64" fn IsValidCodePage(cp: u32) -> BOOL {
    codepages::installed(cp) as BOOL
}
pub unsafe extern "win64" fn IsDBCSLeadByte(_b: u8) -> BOOL {
    FALSE
}
pub unsafe extern "win64" fn IsDBCSLeadByteEx(cp: u32, b: u8) -> BOOL {
    dbcs::is_lead(resolve_cp(cp), b) as BOOL
}

pub(crate) fn cp_max_char_size(cp: u32) -> u32 {
    match resolve_cp(cp) {
        65001 => 4,
        65000 => 5,
        c if !dbcs::lead_ranges(c).is_empty() => 2,
        c => {
            if let (Some(a), Some(name)) = (icu::api(), icu_cp_name(c)) {
                let cn = icu::c_str(name);
                unsafe {
                    let mut st = 0i32;
                    let cnv = (a.ucnv_open)(cn.as_ptr(), &mut st);
                    if !cnv.is_null() && st <= 0 {
                        let m = (a.ucnv_get_max_char_size)(cnv).max(1) as u32;
                        (a.ucnv_close)(cnv);
                        return m;
                    }
                }
            }
            1
        }
    }
}

pub unsafe extern "win64" fn GetCPInfo(cp: u32, info: *mut u8) -> BOOL {
    if !valid_cp(cp) || info.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let c = resolve_cp(cp);
    std::ptr::write_bytes(info, 0, 18);
    (info as *mut u32).write_unaligned(cp_max_char_size(c));
    *info.add(4) = codepages::default_byte(c);
    for (i, &(first, last)) in dbcs::lead_ranges(c).iter().enumerate() {
        info.add(6 + i * 2).write(first);
        info.add(7 + i * 2).write(last);
    }
    TRUE
}

// CPINFOEXA/W share the first 24 bytes, including UnicodeDefaultChar.
// Only the trailing MAX_PATH-element CodePageName changes character width.
unsafe fn cp_info_ex(cp: u32, info: *mut u8, wide: bool) -> BOOL {
    if GetCPInfo(cp, info) == 0 {
        return FALSE;
    }
    let c = resolve_cp(cp);
    let replacement = match c {
        CP_UTF7 | CP_UTF8 => 0xfffd,
        _ => dbcs::replacement(c),
    };
    info.add(18).cast::<u16>().write_unaligned(replacement);
    info.add(20).cast::<u32>().write_unaligned(c);
    let name = code_page_label(c);
    if wide {
        write_wide_trunc(name, info.add(24) as *mut u16, 260);
    } else if !write_ansi_buf(name, info.add(24), 260).0 {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetCPInfoExW(cp: u32, _flags: u32, info: *mut u8) -> BOOL {
    cp_info_ex(cp, info, true)
}

pub unsafe extern "win64" fn GetCPInfoExA(cp: u32, _flags: u32, info: *mut u8) -> BOOL {
    cp_info_ex(cp, info, false)
}

pub(crate) fn decode_cp_to_utf16(cp: u32, src: &[u8]) -> Result<Vec<u16>, u32> {
    decode_cp_to_utf16_strict(cp, src, true)
}

pub(crate) fn decode_cp_to_utf16_strict(cp: u32, src: &[u8], strict: bool) -> Result<Vec<u16>, u32> {
    if cp == CP_UTF7 {
        return Ok(utf7::decode(src));
    }
    if let Some(page) = codepages::single_byte(cp) {
        return page.decode(src, strict);
    }
    if !dbcs::lead_ranges(cp).is_empty() {
        return dbcs::page(cp).ok_or(err::ERROR_INVALID_PARAMETER)?.decode(src, strict);
    }
    if let (Some(a), Some(name)) = (icu::api(), icu_cp_name(cp)) {
        let cn = icu::c_str(name);
        unsafe {
            let mut st = 0i32;
            let cnv = (a.ucnv_open)(cn.as_ptr(), &mut st);
            if !cnv.is_null() && st <= 0 {
                if strict {
                    let mut cb_st = 0i32;
                    (a.ucnv_set_to_u_callback)(
                        cnv,
                        a.ucnv_to_u_cb_stop,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut cb_st,
                    );
                }
                let mut out = vec![0u16; src.len() * 2 + 8];
                st = 0;
                let n = (a.ucnv_to_uchars)(
                    cnv,
                    out.as_mut_ptr(),
                    out.len() as i32,
                    src.as_ptr() as *const c_char,
                    src.len() as i32,
                    &mut st,
                );
                if st == 15 && n > 0 {
                    // U_BUFFER_OVERFLOW_ERROR
                    out.resize(n as usize + 1, 0);
                    st = 0;
                    let n2 = (a.ucnv_to_uchars)(
                        cnv,
                        out.as_mut_ptr(),
                        out.len() as i32,
                        src.as_ptr() as *const c_char,
                        src.len() as i32,
                        &mut st,
                    );
                    (a.ucnv_close)(cnv);
                    if st <= 0 && n2 >= 0 {
                        out.truncate(n2 as usize);
                        return Ok(out);
                    }
                    return Err(err::ERROR_NO_UNICODE_TRANSLATION);
                }
                (a.ucnv_close)(cnv);
                if st <= 0 && n >= 0 {
                    out.truncate(n as usize);
                    return Ok(out);
                }
                return Err(err::ERROR_NO_UNICODE_TRANSLATION);
            }
        }
    }
    let s = decode_cp(cp, src).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
    let units: Vec<u16> = s.encode_utf16().collect();
    if strict && units.contains(&0xFFFD) {
        return Err(err::ERROR_NO_UNICODE_TRANSLATION);
    }
    Ok(units)
}

struct FromUTrackCtx {
    used: bool,
    fallback: icu::UConverterFromUCallback,
}

unsafe extern "C" fn track_from_u_subst_cb(
    context: *const c_void,
    args: *mut c_void,
    code_units: *const u16,
    length: i32,
    code_point: i32,
    reason: i32,
    err: *mut i32,
) {
    let ctx = &mut *(context as *mut FromUTrackCtx);
    // UCNV_UNASSIGNED (0), UCNV_ILLEGAL (1), UCNV_IRREGULAR (2)
    if (0..=2).contains(&reason) {
        ctx.used = true;
    }
    (ctx.fallback)(std::ptr::null(), args, code_units, length, code_point, reason, err);
}

pub(crate) fn encode_utf16_to_cp(cp: u32, src: &[u16], default: Option<u8>) -> Result<(Vec<u8>, bool), u32> {
    if cp == CP_UTF7 {
        return utf7::bytes(src);
    }
    if !matches!(cp, CP_UTF8 | 1200 | 1201) && CODE_PAGES.binary_search(&cp).is_ok() {
        return codepages::encode_scalars(cp, src, default);
    }
    if let (Some(a), Some(name)) = (icu::api(), icu_cp_name(cp)) {
        let cn = icu::c_str(name);
        unsafe {
            let mut st = 0i32;
            let cnv = (a.ucnv_open)(cn.as_ptr(), &mut st);
            if !cnv.is_null() && st <= 0 {
                // Configure converter substitution character (Windows default '?' or caller-supplied
                // byte) and track every substitution via ICU's FromU callback instead of scanning
                // output bytes (DBCS converters like CP932/CP936 use 0xFC 0xFC or 0x3F by default).
                let rep = default.unwrap_or(b'?');
                let mut sub_st = 0i32;
                (a.ucnv_set_subst_chars)(cnv, &rep as *const u8 as *const c_char, 1, &mut sub_st);
                let mut track = FromUTrackCtx {
                    used: false,
                    fallback: a.ucnv_from_u_cb_substitute,
                };
                let mut cb_st = 0i32;
                (a.ucnv_set_from_u_callback)(
                    cnv,
                    track_from_u_subst_cb,
                    &mut track as *mut FromUTrackCtx as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut cb_st,
                );
                let mut out = vec![0u8; src.len() * 4 + 8];
                st = 0;
                let n = (a.ucnv_from_uchars)(
                    cnv,
                    out.as_mut_ptr() as *mut c_char,
                    out.len() as i32,
                    src.as_ptr(),
                    src.len() as i32,
                    &mut st,
                );
                if st == 15 && n > 0 {
                    out.resize(n as usize + 1, 0);
                    track.used = false;
                    st = 0;
                    let n2 = (a.ucnv_from_uchars)(
                        cnv,
                        out.as_mut_ptr() as *mut c_char,
                        out.len() as i32,
                        src.as_ptr(),
                        src.len() as i32,
                        &mut st,
                    );
                    (a.ucnv_close)(cnv);
                    if st <= 0 && n2 >= 0 {
                        out.truncate(n2 as usize);
                        return Ok((out, track.used));
                    }
                    return Err(err::ERROR_NO_UNICODE_TRANSLATION);
                }
                (a.ucnv_close)(cnv);
                if st <= 0 && n >= 0 {
                    out.truncate(n as usize);
                    return Ok((out, track.used));
                }
            }
        }
    }
    let s = String::from_utf16_lossy(src);
    let mut used = false;
    let enc: Vec<u8> = s
        .chars()
        .map(|ch| {
            let e = encode_cp(cp, ch.encode_utf8(&mut [0u8; 4]));
            if e == b"?" && ch != '?' {
                used = true;
                default.unwrap_or(b'?')
            } else {
                e[0]
            }
        })
        .collect();
    Ok((enc, used))
}

// ---------------------------------------------------------------------------
// MultiByteToWideChar / WideCharToMultiByte
// ---------------------------------------------------------------------------

pub unsafe fn mb_to_wide(cp: u32, flags: u32, src: &[u8]) -> Result<Vec<u16>, u32> {
    let cp = resolve_cp(cp);
    match cp {
        CP_SYMBOL if flags != 0 => Err(err::ERROR_INVALID_FLAGS),
        CP_SYMBOL => Ok(src.iter()
            .map(|&b| if b < 0x20 { u16::from(b) } else { 0xf000 + u16::from(b) })
            .collect()),
        CP_UTF7 if flags != 0 => Err(err::ERROR_INVALID_FLAGS),
        CP_UTF8 => {
            let s = match std::str::from_utf8(src) {
                Ok(s) => Cow::Borrowed(s),
                Err(_) if flags & MB_ERR_INVALID_CHARS != 0 => return Err(err::ERROR_NO_UNICODE_TRANSLATION),
                Err(_) => String::from_utf8_lossy(src),
            };
            Ok(s.encode_utf16().collect())
        }
        CP_UTF7 => Ok(utf7::decode(src)),
        c if valid_cp(c) => codepages::decode(c, flags, src, usize::MAX).map(|(units, _)| units),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn MultiByteToWideChar(cp: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, cap: i32) -> i32 {
    if src.is_null() || n == 0 || cap < 0 || (cap > 0 && dst.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & !0x0f != 0 {
        set_err(if cp == CP_SYMBOL || valid_cp(cp) { err::ERROR_INVALID_FLAGS } else { err::ERROR_INVALID_PARAMETER });
        return 0;
    }
    let bytes = if n < 0 {
        std::slice::from_raw_parts(src, strlen(src) + 1)
    } else {
        std::slice::from_raw_parts(src, n as usize)
    };
    let cp = resolve_cp(cp);
    let converted = if flags & 2 != 0 && !matches!(cp, CP_SYMBOL | CP_UTF7 | CP_UTF8) && valid_cp(cp) {
        let limit = if cap == 0 { usize::MAX } else { cap as usize };
        codepages::decode(cp, flags, bytes, limit)
    } else {
        mb_to_wide(cp, flags, bytes).map(|w| (w, true))
    };
    let (w, complete) = match converted {
        Ok(w) => w,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    if cap == 0 {
        return w.len() as i32;
    }
    // Guest WCHAR buffers may start on an odd byte. Preserve the partial
    // output convention on insufficient capacity without a typed copy.
    let count = w.len().min(cap as usize);
    std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), dst.cast(), count * 2);
    if !complete || count < w.len() {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    w.len() as i32
}

pub unsafe fn wide_to_mb(cp: u32, flags: u32, src: &[u16], default: Option<u8>) -> Result<(Vec<u8>, bool), u32> {
    let cp = resolve_cp(cp);
    match cp {
        CP_UTF7 if default.is_some() => Err(err::ERROR_INVALID_PARAMETER),
        CP_UTF7 if flags != 0 => Err(err::ERROR_INVALID_FLAGS),
        CP_UTF7 => utf7::bytes(src),
        CP_UTF8 => {
            let mut used = false;
            let mut out = Vec::with_capacity(src.len());
            for r in char::decode_utf16(src.iter().copied()) {
                match r {
                    Ok(c) => {
                        let mut b = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                    }
                    Err(_) if flags & WC_ERR_INVALID_CHARS != 0 => return Err(err::ERROR_NO_UNICODE_TRANSLATION),
                    Err(_) => {
                        used = true;
                        out.extend_from_slice("\u{FFFD}".as_bytes());
                    }
                }
            }
            Ok((out, used))
        }
        c if valid_cp(c) => {
            let default = default.unwrap_or_else(|| codepages::default_byte(c));
            codepages::encode(c, flags, src, u16::from(default), usize::MAX).map(|out| (out.bytes, out.used))
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn WideCharToMultiByte(
    cp: u32,
    flags: u32,
    src: *const u16,
    n: i32,
    dst: *mut u8,
    cap: i32,
    default_char: *const u8,
    used_default: *mut BOOL,
) -> i32 {
    if src.is_null() || n == 0 || cap < 0 || (cap > 0 && dst.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cp == CP_UTF7 && (!default_char.is_null() || !used_default.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & !0x06f0 != 0 || (cp == CP_UTF7 && flags != 0) {
        set_err(if cp == CP_SYMBOL || valid_cp(cp) { err::ERROR_INVALID_FLAGS } else { err::ERROR_INVALID_PARAMETER });
        return 0;
    }
    let count = if n < 0 { wcslen(src) + 1 } else { n as usize };
    if cp == CP_SYMBOL {
        return codepages::encode_symbol(flags, src, count, dst, cap as usize, default_char, used_default);
    }
    if cp == CP_UTF7 {
        return utf7::write(&read_wide_slice(src, count), dst, cap as usize);
    }
    let w = wide_units(src, count);
    let cp = resolve_cp(cp);
    if cp != CP_UTF8 {
        return codepages::write(cp, flags, &w, dst, cap as usize, default_char, used_default);
    }
    let def = if default_char.is_null() { None } else { Some(*default_char) };
    let (b, used) = match wide_to_mb(cp, flags, &w, def) {
        Ok(r) => r,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    if !used_default.is_null() {
        used_default.write_unaligned(used as BOOL);
    }
    if cap == 0 {
        return b.len() as i32;
    }
    if b.len() > cap as usize {
        std::ptr::copy_nonoverlapping(b.as_ptr(), dst, cap as usize);
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(b.as_ptr(), dst, b.len());
    b.len() as i32
}

// ---------------------------------------------------------------------------
// lstr*
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/kernelbase/string.c (Copyright 2019 Nikolay Sivov
// for CodeWeavers) and dlls/kernel32/virtual.c (Copyright 1997 Alexandre
// Julliard). SPDX-License-Identifier: LGPL-2.1-or-later
pub unsafe extern "win64" fn lstrlenA(s: LPCSTR) -> i32 {
    if s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    strlen(s) as i32
}
pub unsafe extern "win64" fn lstrlenW(s: LPCWSTR) -> i32 {
    if s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    wcslen(s) as i32
}
pub unsafe extern "win64" fn lstrcpyW(d: LPWSTR, s: LPCWSTR) -> LPWSTR {
    if d.is_null() || s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let n = wcslen(s);
    std::ptr::copy(s.cast::<u8>(), d.cast::<u8>(), (n + 1) * 2);
    d
}
pub unsafe extern "win64" fn lstrcpyA(d: LPSTR, s: LPCSTR) -> LPSTR {
    if d.is_null() || s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    std::ptr::copy(s, d, strlen(s) + 1);
    d
}

unsafe fn bounded_lstr_copy<T: Copy + Default + PartialEq>(
    d: *mut T, s: *const T, n: i32,
) -> *mut T {
    // The API declares an INT but consumes the count as an unsigned UINT.
    // A zero count touches neither buffer, and one writes only the NUL.
    let count = n as u32 as usize;
    if count == 0 {
        return d;
    }
    if d.is_null() || (count > 1 && s.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut i = 0;
    while i + 1 < count {
        let unit = s.add(i).read_unaligned();
        if unit == T::default() {
            break;
        }
        d.add(i).write_unaligned(unit);
        i += 1;
    }
    d.add(i).write_unaligned(T::default());
    d
}
pub unsafe extern "win64" fn lstrcpynA(d: LPSTR, s: LPCSTR, n: i32) -> LPSTR {
    bounded_lstr_copy(d, s, n)
}
pub unsafe extern "win64" fn lstrcpynW(d: LPWSTR, s: LPCWSTR, n: i32) -> LPWSTR {
    bounded_lstr_copy(d, s, n)
}
pub unsafe extern "win64" fn lstrcatA(d: LPSTR, s: LPCSTR) -> LPSTR {
    if d.is_null() || s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    lstrcpyA(d.add(strlen(d)), s);
    d
}
pub unsafe extern "win64" fn lstrcatW(d: LPWSTR, s: LPCWSTR) -> LPWSTR {
    if d.is_null() || s.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    lstrcpyW(d.add(wcslen(d)), s);
    d
}
pub unsafe extern "win64" fn lstrcmpW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    if a.is_null() || b.is_null() {
        return i32::from(b.is_null()) - i32::from(a.is_null());
    }
    CompareStringW(GetThreadLocale(), 0, a, -1, b, -1) - 2
}
pub unsafe extern "win64" fn lstrcmpiW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    if a.is_null() || b.is_null() {
        return i32::from(b.is_null()) - i32::from(a.is_null());
    }
    CompareStringW(GetThreadLocale(), 1, a, -1, b, -1) - 2
}
pub unsafe extern "win64" fn lstrcmpA(a: LPCSTR, b: LPCSTR) -> i32 {
    if a.is_null() || b.is_null() {
        return i32::from(b.is_null()) - i32::from(a.is_null());
    }
    CompareStringA(GetThreadLocale(), 0x4000_0000, a, -1, b, -1) - 2
}
pub unsafe extern "win64" fn lstrcmpiA(a: LPCSTR, b: LPCSTR) -> i32 {
    if a.is_null() || b.is_null() {
        return i32::from(b.is_null()) - i32::from(a.is_null());
    }
    CompareStringA(GetThreadLocale(), 0x4000_0001, a, -1, b, -1) - 2
}

// Unsuffixed exports in Wine's kernel32.spec are the original ANSI entry points.
pub unsafe extern "win64" fn lstrlen(s: LPCSTR) -> i32 {
    lstrlenA(s)
}
pub unsafe extern "win64" fn lstrcpy(d: LPSTR, s: LPCSTR) -> LPSTR {
    lstrcpyA(d, s)
}
pub unsafe extern "win64" fn lstrcpyn(d: LPSTR, s: LPCSTR, n: i32) -> LPSTR {
    lstrcpynA(d, s, n)
}
pub unsafe extern "win64" fn lstrcat(d: LPSTR, s: LPCSTR) -> LPSTR {
    lstrcatA(d, s)
}
pub unsafe extern "win64" fn lstrcmp(a: LPCSTR, b: LPCSTR) -> i32 {
    lstrcmpA(a, b)
}
pub unsafe extern "win64" fn lstrcmpi(a: LPCSTR, b: LPCSTR) -> i32 {
    lstrcmpiA(a, b)
}

// ---------------------------------------------------------------------------
// CompareString
// ---------------------------------------------------------------------------

const NORM_IGNORECASE: u32 = 0x1;
const NORM_IGNORENONSPACE: u32 = 0x2;
const NORM_IGNORESYMBOLS: u32 = 0x4;
const SORT_DIGITSASNUMBERS: u32 = 0x8;
const LINGUISTIC_IGNORECASE: u32 = 0x10;
const LINGUISTIC_IGNOREDIACRITIC: u32 = 0x20;
const SORT_STRINGSORT: u32 = 0x1000;
const NORM_LINGUISTIC_CASING: u32 = 0x0800_0000;

pub const CSTR_LESS_THAN: i32 = 1;
pub const CSTR_EQUAL: i32 = 2;
pub const CSTR_GREATER_THAN: i32 = 3;

// Borrow aligned inputs on the common conversion path. x86 guest pointers
// may be odd, in which case creating a Rust &[u16] would itself be invalid.
unsafe fn wide_units<'a>(p: LPCWSTR, len: usize) -> Cow<'a, [u16]> {
    if p.is_aligned() {
        Cow::Borrowed(std::slice::from_raw_parts(p, len))
    } else {
        Cow::Owned(read_wide_slice(p, len))
    }
}

unsafe fn wslice<'a>(p: LPCWSTR, n: i32) -> Cow<'a, [u16]> {
    if p.is_null() {
        return Cow::Borrowed(&[]);
    }
    let mut len = 0;
    let limit = if n < 0 { usize::MAX } else { n as usize };
    // CompareString treats the first NUL as the end even for explicit lengths.
    while len < limit && p.add(len).read_unaligned() != 0 {
        len += 1;
    }
    wide_units(p, len)
}

fn strip_diacritic(c: char) -> char {
    // Latin-1 / Latin Extended-A base letters (enough for typical game strings).
    const MAP: &[(&str, char)] = &[
        ("àáâãäåāăą", 'a'),
        ("ÀÁÂÃÄÅĀĂĄ", 'A'),
        ("çćĉċč", 'c'),
        ("ÇĆĈĊČ", 'C'),
        ("èéêëēĕėęě", 'e'),
        ("ÈÉÊËĒĔĖĘĚ", 'E'),
        ("ìíîïĩīĭįı", 'i'),
        ("ÌÍÎÏĨĪĬĮİ", 'I'),
        ("ñńņňŉ", 'n'),
        ("ÑŃŅŇ", 'N'),
        ("òóôõöøōŏő", 'o'),
        ("ÒÓÔÕÖØŌŎŐ", 'O'),
        ("ùúûüũūŭůűų", 'u'),
        ("ÙÚÛÜŨŪŬŮŰŲ", 'U'),
        ("ýÿŷ", 'y'),
        ("ÝŸŶ", 'Y'),
        ("śŝşš", 's'),
        ("ŚŜŞŠ", 'S'),
        ("źżž", 'z'),
        ("ŹŻŽ", 'Z'),
    ];
    for (set, base) in MAP {
        if set.contains(c) {
            return *base;
        }
    }
    c
}

/// Collation key for one char: (primary, case). Lowercase sorts first.
fn coll(c: char, flags: u32) -> (u32, u8) {
    let c = if flags & (NORM_IGNORENONSPACE | LINGUISTIC_IGNOREDIACRITIC) != 0 { strip_diacritic(c) } else { c };
    let lower = c.to_lowercase().next().unwrap_or(c);
    let case = if c.is_uppercase() { 1 } else { 0 };
    // Punctuation/symbols sort before digits before letters (like Windows).
    let class = if lower.is_alphabetic() {
        3
    } else if lower.is_numeric() {
        2
    } else if lower.is_whitespace() {
        0
    } else {
        1
    };
    ((class << 24) | (lower as u32 & 0xFF_FFFF), case)
}

pub fn compare_linguistic(a: &[u16], b: &[u16], flags: u32) -> Ordering {
    let a_norm = normalize_collation_input("", a, flags);
    let b_norm = normalize_collation_input("", b, flags);
    let (a, b) = (a_norm.as_ref(), b_norm.as_ref());
    let ignore_case = flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) != 0;
    let filt = |s: &[u16]| -> Vec<char> {
        char::decode_utf16(s.iter().copied())
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .filter(|c| {
                if flags & NORM_IGNORESYMBOLS != 0 && !c.is_alphanumeric() {
                    return false;
                }
                // Word sort ignores hyphens and apostrophes.
                if flags & SORT_STRINGSORT == 0 && (*c == '-' || *c == '\'') {
                    return false;
                }
                true
            })
            .collect()
    };
    let (ca, cb) = (filt(a), filt(b));
    if flags & SORT_DIGITSASNUMBERS != 0 {
        if let Some(o) = compare_digits_as_numbers(&ca, &cb, flags) {
            return o;
        }
    }
    let ka: Vec<(u32, u8)> = ca.iter().map(|&c| coll(c, flags)).collect();
    let kb: Vec<(u32, u8)> = cb.iter().map(|&c| coll(c, flags)).collect();
    let p = ka.iter().map(|k| k.0).cmp(kb.iter().map(|k| k.0));
    if p != Ordering::Equal || ignore_case {
        return p;
    }
    let c = ka.iter().map(|k| k.1).cmp(kb.iter().map(|k| k.1));
    if c != Ordering::Equal {
        return c;
    }
    // Strings that differ only in ignored chars (hyphens) are ordered by the raw form.
    if flags & SORT_STRINGSORT == 0 {
        return a.len().cmp(&b.len());
    }
    Ordering::Equal
}

fn compare_digits_as_numbers(a: &[char], b: &[char], flags: u32) -> Option<Ordering> {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let na: String = a[si..i].iter().collect::<String>().trim_start_matches('0').to_string();
            let nb: String = b[sj..j].iter().collect::<String>().trim_start_matches('0').to_string();
            let o = na.len().cmp(&nb.len()).then(na.cmp(&nb));
            if o != Ordering::Equal {
                return Some(o);
            }
        } else {
            let o = coll(a[i], flags | NORM_IGNORECASE).0.cmp(&coll(b[j], flags | NORM_IGNORECASE).0);
            if o != Ordering::Equal {
                return Some(o);
            }
            i += 1;
            j += 1;
        }
    }
    Some((a.len() - i).cmp(&(b.len() - j)))
}

fn ord_to_cstr(o: Ordering) -> i32 {
    match o {
        Ordering::Less => CSTR_LESS_THAN,
        Ordering::Equal => CSTR_EQUAL,
        Ordering::Greater => CSTR_GREATER_THAN,
    }
}

// Wine kernelbase/locale.c CompareStringEx accepts the same mask for
// CompareStringW. The ANSI entry point separately rejects numeric sort.
const COMPARE_FLAGS: u32 = NORM_IGNORECASE
    | NORM_IGNORENONSPACE
    | NORM_IGNORESYMBOLS
    | SORT_STRINGSORT
    | NORM_IGNOREKANATYPE
    | NORM_IGNOREWIDTH
    | NORM_LINGUISTIC_CASING
    | LINGUISTIC_IGNORECASE
    | LINGUISTIC_IGNOREDIACRITIC
    | SORT_DIGITSASNUMBERS
    | 0x1000_0000
    | LOCALE_USE_CP_ACP;

pub unsafe extern "win64" fn CompareStringEx(
    locale: LPCWSTR,
    flags: u32,
    a: LPCWSTR,
    na: i32,
    b: LPCWSTR,
    nb: i32,
    _ver: *mut c_void,
    _res: *mut c_void,
    _lparam: isize,
) -> i32 {
    if flags & !COMPARE_FLAGS != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    if a.is_null() || b.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(loc) = resolve_locale_name_w(locale) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let icu_loc = if loc.invariant { "" } else { loc.icu_id.as_str() };
    ord_to_cstr(compare_for_locale(icu_loc, &wslice(a, na), &wslice(b, nb), flags))
}

pub unsafe extern "win64" fn CompareStringW(lcid: u32, flags: u32, a: LPCWSTR, na: i32, b: LPCWSTR, nb: i32) -> i32 {
    if flags & !COMPARE_FLAGS != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    if a.is_null() || b.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(loc) = locale_names::sort_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let icu_loc = if loc.invariant { "" } else { loc.icu_id.as_str() };
    ord_to_cstr(compare_for_locale(icu_loc, &wslice(a, na), &wslice(b, nb), flags))
}

pub unsafe extern "win64" fn CompareStringA(lcid: u32, flags: u32, a: LPCSTR, na: i32, b: LPCSTR, nb: i32) -> i32 {
    if a.is_null() || b.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & (!COMPARE_FLAGS | SORT_DIGITSASNUMBERS) != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let Some(loc) = locale_names::sort_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let cp = if flags & LOCALE_USE_CP_ACP != 0 { ACP } else { lcid_code_page(lcid) };
    let conv = |p: LPCSTR, n: i32| {
        let bytes = if n < 0 { cstr_slice(p) } else { std::slice::from_raw_parts(p, n as usize) };
        mb_to_wide(cp, 0, bytes)
    };
    match (conv(a, na), conv(b, nb)) {
        (Ok(wa), Ok(wb)) => ord_to_cstr(compare_for_locale(&loc.icu_id, &wa, &wb, flags)),
        (Err(e), _) | (_, Err(e)) => {
            set_err(e);
            0
        }
    }
}

mod version;

pub unsafe extern "win64" fn GetNLSVersion(function: u32, lcid: u32, info: *mut u8) -> BOOL {
    version::for_lcid(function, lcid, info)
}

pub unsafe extern "win64" fn GetNLSVersionEx(function: u32, name: LPCWSTR, info: *mut u8) -> BOOL {
    version::for_name(function, name, info)
}

pub unsafe extern "win64" fn IsValidNLSVersion(function: u32, name: LPCWSTR, info: *const u8) -> u32 {
    version::valid(function, name, info)
}

pub unsafe extern "win64" fn IsNLSDefinedString(
    function: u32, _flags: u32, info: *const u8, src: LPCWSTR, n: i32,
) -> BOOL {
    version::defined(function, info, src, n)
}

mod search;

pub unsafe extern "win64" fn FindNLSString(
    lcid: u32, flags: u32, src: LPCWSTR, n: i32, value: LPCWSTR, m: i32, found: *mut i32,
) -> i32 {
    search::find(locale_names::sort_by_id(lcid), flags, src, n, value, m, found)
}

pub unsafe extern "win64" fn FindNLSStringEx(
    name: LPCWSTR, flags: u32, src: LPCWSTR, n: i32, value: LPCWSTR, m: i32,
    found: *mut i32, version: *mut c_void, reserved: *mut c_void, handle: isize,
) -> i32 {
    if !version.is_null() || !reserved.is_null() || handle != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    search::find(resolve_locale_name_w(name), flags, src, n, value, m, found)
}

// Wine 12.0-rc2 dlls/kernelbase/locale.c, CompareStringOrdinal and
// FindStringOrdinal. Ordinal operations compare single UTF-16 code units,
// including lone surrogates and embedded NULs in explicitly sized buffers.
unsafe fn ordinal_len(s: LPCWSTR, n: i32) -> usize {
    if n < 0 { wcslen(s) } else { n as usize }
}

unsafe fn ordinal_cmp(a: LPCWSTR, na: usize, b: LPCWSTR, nb: usize, fold: bool) -> Ordering {
    for i in 0..na.min(nb) {
        let ca = a.add(i).read_unaligned();
        let cb = b.add(i).read_unaligned();
        if ca != cb {
            let order = if fold { wupper(ca).cmp(&wupper(cb)) } else { ca.cmp(&cb) };
            if order != Ordering::Equal {
                return order;
            }
        }
    }
    na.cmp(&nb)
}

pub unsafe extern "win64" fn CompareStringOrdinal(a: LPCWSTR, na: i32, b: LPCWSTR, nb: i32, ignore_case: BOOL) -> i32 {
    if a.is_null() || b.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    ord_to_cstr(ordinal_cmp(a, ordinal_len(a, na), b, ordinal_len(b, nb), ignore_case != 0))
}

pub unsafe extern "win64" fn FindStringOrdinal(
    flags: u32, source: LPCWSTR, n: i32, value: LPCWSTR, m: i32, ignore_case: BOOL,
) -> i32 {
    const STARTS_WITH: u32 = 0x0010_0000;
    const ENDS_WITH: u32 = 0x0020_0000;
    const FROM_START: u32 = 0x0040_0000;
    const FROM_END: u32 = 0x0080_0000;
    if source.is_null() || value.is_null() || n < -1 || m < -1 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if !matches!(flags, STARTS_WITH | ENDS_WITH | FROM_START | FROM_END) {
        set_err(err::ERROR_INVALID_FLAGS);
        return -1;
    }
    let (n, m) = (ordinal_len(source, n), ordinal_len(value, m));
    set_err(0);
    let Some(last) = n.checked_sub(m) else { return -1 };
    let limit = if matches!(flags, FROM_START | FROM_END) { last } else { 0 };
    for step in 0..=limit {
        let at = if matches!(flags, FROM_END | ENDS_WITH) { last - step } else { step };
        if ordinal_cmp(source.add(at), m, value, m, ignore_case != 0) == Ordering::Equal {
            return at as i32;
        }
    }
    -1
}

// Wine 12.0-rc2 dlls/normaliz/normaliz.spec and dlls/kernel32/kernel32.spec
// expose the same five operations. Keep one transformation implementation.
pub unsafe extern "win64" fn IdnToAscii(flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    crate::misc::normaliz::IdnToAscii(flags, src, n, dst, cap)
}
pub unsafe extern "win64" fn IdnToUnicode(flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    crate::misc::normaliz::IdnToUnicode(flags, src, n, dst, cap)
}
pub unsafe extern "win64" fn IdnToNameprepUnicode(flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    crate::misc::normaliz::IdnToNameprepUnicode(flags, src, n, dst, cap)
}
pub unsafe extern "win64" fn NormalizeString(form: i32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    crate::misc::normaliz::NormalizeString(form, src, n, dst, cap)
}
pub unsafe extern "win64" fn IsNormalizedString(form: i32, src: LPCWSTR, n: i32) -> BOOL {
    crate::misc::normaliz::IsNormalizedString(form, src, n)
}

// ---------------------------------------------------------------------------
// LCMapString
// ---------------------------------------------------------------------------

const LCMAP_LOWERCASE: u32 = 0x0000_0100;
const LCMAP_UPPERCASE: u32 = 0x0000_0200;
const LCMAP_TITLECASE: u32 = 0x0000_0300;
const LCMAP_SORTKEY: u32 = 0x0000_0400;
const LCMAP_BYTEREV: u32 = 0x0000_0800;
const LCMAP_HASH: u32 = 0x0004_0000;
const LCMAP_SORTSHOWHYPHENS: u32 = 0x0008_0000;
const LCMAP_HIRAGANA: u32 = 0x0010_0000;
const LCMAP_KATAKANA: u32 = 0x0020_0000;
const LCMAP_HALFWIDTH: u32 = 0x0040_0000;
const LCMAP_FULLWIDTH: u32 = 0x0080_0000;
const LCMAP_LINGUISTIC_CASING: u32 = 0x0100_0000;
const LCMAP_SIMPLIFIED_CHINESE: u32 = 0x0200_0000;
const LCMAP_TRADITIONAL_CHINESE: u32 = 0x0400_0000;
const NORM_IGNOREKANATYPE: u32 = 0x0001_0000;
const NORM_IGNOREWIDTH: u32 = 0x0002_0000;

/// Shared ICU collator setup so `CompareStringEx`/`CompareStringW` and
/// `LCMapStringEx(..., LCMAP_SORTKEY, ...)` always produce identical ordering.
unsafe fn configure_ucollator(a: &icu::IcuNls, col: *mut c_void, flags: u32) {
    let norm_ignore_case = (flags & NORM_IGNORECASE) != 0;
    // `NORM_IGNORECASE` suppresses tertiary distinctions (ICU `UCOL_SECONDARY`), whereas
    // `LINGUISTIC_IGNORECASE` (`u_strFoldCase`), diacritic suppression (`NORM_IGNORENONSPACE` /
    // `LINGUISTIC_IGNOREDIACRITIC`), and symbol/punctuation suppression (`NORM_IGNORESYMBOLS`)
    // are applied in `normalize_collation_input` so non-requested tertiary/quaternary distinctions
    // such as case, width (`A` vs `Ａ`), and Japanese kana type (`か` vs `カ`) remain intact.
    let strength = if norm_ignore_case {
        icu::UCOL_SECONDARY
    } else {
        icu::UCOL_QUATERNARY
    };
    let mut ast = 0i32;
    (a.ucol_set_attribute)(col, icu::UCOL_STRENGTH, strength, &mut ast);
    ast = 0;
    (a.ucol_set_attribute)(col, icu::UCOL_CASE_FIRST, icu::UCOL_LOWER_FIRST, &mut ast);
    if (flags & SORT_DIGITSASNUMBERS) != 0 {
        ast = 0;
        (a.ucol_set_attribute)(col, icu::UCOL_NUMERIC_COLLATION, icu::UCOL_ON, &mut ast);
    }
}

/// Windows word-sort special-weight extraction: strips hyphen `'-'` and apostrophe `'\''`
/// from `s` for primary/secondary/tertiary comparison and records `(position, weight)` entries
/// (`'\''` = `0x02`, `'-'` = `0x03`) for 4th-level tie-breaking and sort-key suffix encoding.
fn word_sort_strip(s: &[u16]) -> (Vec<u16>, Vec<(u32, u8)>) {
    let mut stripped = Vec::with_capacity(s.len());
    let mut special = Vec::new();
    for (idx, &u) in s.iter().enumerate() {
        if u == b'\'' as u16 {
            special.push((idx as u32, 0x02));
        } else if u == b'-' as u16 {
            special.push((idx as u32, 0x03));
        } else {
            stripped.push(u);
        }
    }
    (stripped, special)
}

/// Append Windows word-sort 4th-level special weights to a NUL-terminated ICU sort key using
/// strictly non-zero bytes (`0x02..=0xFF`, big-endian base-254 position + weight) after a
/// `0x01` level separator so `memcmp` matches `compare_for_locale` 1-to-1 and never embeds `0x00`.
fn append_word_sort_weights(key: &mut Vec<u8>, special: &[(u32, u8)]) {
    if special.is_empty() {
        return;
    }
    if key.last() == Some(&0) {
        key.pop();
    }
    key.push(0x01);
    for &(pos, w) in special {
        // Encode `pos` in 4 big-endian base-254 digits shifted by +2 (range 0x02..=0xFF).
        let d3 = (pos % 254) as u8 + 2;
        let q3 = pos / 254;
        let d2 = (q3 % 254) as u8 + 2;
        let q2 = q3 / 254;
        let d1 = (q2 % 254) as u8 + 2;
        let d0 = ((q2 / 254) % 254) as u8 + 2;
        key.extend_from_slice(&[d0, d1, d2, d3, w]);
    }
    key.push(0x00);
}

/// Unicode case folding via Apple ICU (`u_strFoldCase`), using `U_FOLD_CASE_EXCLUDE_SPECIAL_I`
/// for Turkic locales (`tr`, `az`) so Greek `ΟΣ`/`ος`/`οσ` all fold to `οσ`, Turkish `İ`->`i`
/// and `I`->`ı`, and non-case tertiary distinctions (`A` vs `Ａ`, `か` vs `カ`) remain intact.
fn icu_case_fold(icu_locale: &str, src: &[u16]) -> Option<Vec<u16>> {
    let a = icu::api()?;
    let turkic = icu_locale == "tr"
        || icu_locale.starts_with("tr_")
        || icu_locale == "az"
        || icu_locale.starts_with("az_");
    let opts: u32 = if turkic { 1 } else { 0 }; // U_FOLD_CASE_EXCLUDE_SPECIAL_I : U_FOLD_CASE_DEFAULT
    unsafe {
        let mut buf = vec![0u16; src.len() + 16];
        let mut st = 0i32;
        let need = (a.u_str_fold_case)(buf.as_mut_ptr(), buf.len() as i32, src.as_ptr(), src.len() as i32, opts, &mut st);
        if st == 15 && need > 0 {
            buf.resize(need as usize + 1, 0);
            st = 0;
            let n2 = (a.u_str_fold_case)(buf.as_mut_ptr(), buf.len() as i32, src.as_ptr(), src.len() as i32, opts, &mut st);
            if st <= 0 && n2 >= 0 {
                buf.truncate(n2 as usize);
                return Some(buf);
            }
            return None;
        }
        if st <= 0 && need >= 0 {
            buf.truncate(need as usize);
            return Some(buf);
        }
    }
    None
}

fn next_utf16_cp(s: &[u16], i: usize) -> (u32, usize) {
    let u0 = s[i];
    if (0xD800..=0xDBFF).contains(&u0) && i + 1 < s.len() {
        let u1 = s[i + 1];
        if (0xDC00..=0xDFFF).contains(&u1) {
            let cp = 0x10000 + (((u0 as u32 - 0xD800) << 10) | (u1 as u32 - 0xDC00));
            return (cp, 2);
        }
    }
    (u0 as u32, 1)
}

/// Strip non-spacing diacritic marks (`Mn`, `U_NON_SPACING_MARK = 6`) via ICU canonical NFD
/// decomposition while leaving width (`A` vs `Ａ`), kana type (`か` vs `カ`), and case intact.
/// When `linguistic_only` is true (`LINGUISTIC_IGNOREDIACRITIC` without `NORM_IGNORENONSPACE`),
/// marks that produce a distinct primary letter in `icu_locale` (e.g. Swedish `ä`/`ö`/`å`) are
/// preserved while purely secondary diacritics (e.g. `é` -> `e`) are stripped.
fn icu_strip_diacritics(icu_locale: &str, src: &[u16], linguistic_only: bool) -> Option<Vec<u16>> {
    const U_NON_SPACING_MARK: i8 = 6;
    let a = icu::api()?;
    unsafe {
        let mut st = 0i32;
        let nfd = (a.unorm2_get_nfd_instance)(&mut st);
        if nfd.is_null() || st > 0 {
            return None;
        }
        let mut nfd_buf = vec![0u16; src.len() * 2 + 16];
        st = 0;
        let need = (a.unorm2_normalize)(
            nfd,
            src.as_ptr(),
            src.len() as i32,
            nfd_buf.as_mut_ptr(),
            nfd_buf.len() as i32,
            &mut st,
        );
        if st == 15 && need > 0 {
            nfd_buf.resize(need as usize + 1, 0);
            st = 0;
            let n2 = (a.unorm2_normalize)(
                nfd,
                src.as_ptr(),
                src.len() as i32,
                nfd_buf.as_mut_ptr(),
                nfd_buf.len() as i32,
                &mut st,
            );
            if st > 0 || n2 < 0 {
                return None;
            }
            nfd_buf.truncate(n2 as usize);
        } else if st <= 0 && need >= 0 {
            nfd_buf.truncate(need as usize);
        } else {
            return None;
        }

        // Fast path: no non-spacing marks after canonical decomposition.
        let mut has_mark = false;
        let mut i = 0;
        while i < nfd_buf.len() {
            let (cp, len) = next_utf16_cp(&nfd_buf, i);
            if (a.u_char_type)(cp as i32) == U_NON_SPACING_MARK {
                has_mark = true;
                break;
            }
            i += len;
        }
        if !has_mark {
            return Some(src.to_vec());
        }

        let mut out = Vec::with_capacity(nfd_buf.len());
        if !linguistic_only {
            let mut i = 0;
            while i < nfd_buf.len() {
                let (cp, len) = next_utf16_cp(&nfd_buf, i);
                if (a.u_char_type)(cp as i32) != U_NON_SPACING_MARK {
                    out.extend_from_slice(&nfd_buf[i..i + len]);
                }
                i += len;
            }
            return Some(out);
        }

        let cloc = icu::c_str(icu_locale);
        st = 0;
        let col = (a.ucol_open)(cloc.as_ptr(), &mut st);
        if col.is_null() || st > 0 {
            return None;
        }
        let mut ast = 0i32;
        (a.ucol_set_attribute)(col, icu::UCOL_STRENGTH, icu::UCOL_PRIMARY, &mut ast);

        let mut cluster: Vec<u16> = Vec::new();
        let mut cand: Vec<u16> = Vec::new();
        let mut i = 0;
        while i < nfd_buf.len() {
            let (cp, len) = next_utf16_cp(&nfd_buf, i);
            let slice = &nfd_buf[i..i + len];
            if (a.u_char_type)(cp as i32) != U_NON_SPACING_MARK {
                out.extend_from_slice(&cluster);
                cluster.clear();
                cluster.extend_from_slice(slice);
            } else {
                cand.clear();
                cand.extend_from_slice(&cluster);
                cand.extend_from_slice(slice);
                let ord = (a.ucol_strcoll)(
                    col,
                    cand.as_ptr(),
                    cand.len() as i32,
                    cluster.as_ptr(),
                    cluster.len() as i32,
                );
                if ord != 0 {
                    cluster.extend_from_slice(slice);
                }
            }
            i += len;
        }
        out.extend_from_slice(&cluster);
        (a.ucol_close)(col);
        Some(out)
    }
}

/// Strip Unicode separators (`Z*`), ASCII/Unicode control whitespace (`\t`, `\n`, `\r`, etc.),
/// punctuation (`P*`), and symbols (`S*` — math, currency, modifier, other) via ICU `u_charType`
/// so `NORM_IGNORESYMBOLS` ignores symbols & punctuation while preserving quaternary Japanese kana
/// and width distinctions (`か` vs `カ`, `A` vs `Ａ`).
fn icu_strip_symbols(src: &[u16]) -> Option<Vec<u16>> {
    let a = icu::api()?;
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let (cp, len) = next_utf16_cp(src, i);
        let cat = unsafe { (a.u_char_type)(cp as i32) };
        let is_symbol_or_punct = matches!(cat, 12..=14 | 19..=29)
            || (cat == 15 && matches!(cp, 0x09..=0x0D | 0x85));
        if !is_symbol_or_punct {
            out.extend_from_slice(&src[i..i + len]);
        }
        i += len;
    }
    Some(out)
}

/// Normalize width (`NORM_IGNOREWIDTH`), kana type (`NORM_IGNOREKANATYPE`), linguistic
/// case folding (`LINGUISTIC_IGNORECASE` / `NORM_IGNORECASE | NORM_LINGUISTIC_CASING`),
/// diacritic suppression (`NORM_IGNORENONSPACE` / `LINGUISTIC_IGNOREDIACRITIC`), and
/// symbol/punctuation suppression (`NORM_IGNORESYMBOLS`) before collation and sort-key generation
/// so `CompareStringEx`/`CompareStringW`, `LCMAP_SORTKEY`, and `LCMAP_HASH` agree across all flags.
fn normalize_collation_input<'a>(icu_locale: &str, s: &'a [u16], flags: u32) -> Cow<'a, [u16]> {
    let ignore_width = (flags & NORM_IGNOREWIDTH) != 0;
    let ignore_kana = (flags & NORM_IGNOREKANATYPE) != 0;
    let linguistic_case = (flags & LINGUISTIC_IGNORECASE) != 0
        || ((flags & NORM_IGNORECASE) != 0 && (flags & NORM_LINGUISTIC_CASING) != 0);
    let ignore_diacritics = (flags & (NORM_IGNORENONSPACE | LINGUISTIC_IGNOREDIACRITIC)) != 0;
    let linguistic_diacritics =
        (flags & LINGUISTIC_IGNOREDIACRITIC) != 0 && (flags & NORM_IGNORENONSPACE) == 0;
    let ignore_symbols = (flags & NORM_IGNORESYMBOLS) != 0;
    if !ignore_width && !ignore_kana && !linguistic_case && !ignore_diacritics && !ignore_symbols {
        return Cow::Borrowed(s);
    }
    let mut out: Vec<u16> = if ignore_width {
        let mut buf = Vec::with_capacity(s.len());
        let mut i = 0usize;
        while i < s.len() {
            let c = s[i];
            if (0xFF61..=0xFF9F).contains(&c) || (0xFFA0..=0xFFDC).contains(&c) {
                // Fold halfwidth Katakana/Hangul spans to fullwidth so halfwidth `ｶ`/`ｶﾞ`
                // matches fullwidth `カ`/`ガ` (and composes with `NORM_IGNOREKANATYPE` -> `か`/`が`).
                let start = i;
                while i < s.len() && ((0xFF61..=0xFF9F).contains(&s[i]) || (0xFFA0..=0xFFDC).contains(&s[i])) {
                    i += 1;
                }
                if let Some(fw) = icu::transliterate("Halfwidth-Fullwidth", &s[start..i]) {
                    buf.extend_from_slice(&fw);
                } else {
                    buf.extend_from_slice(&s[start..i]);
                }
                continue;
            }
            let mapped = match c {
                0x3000 => 0x0020,
                0xFF01..=0xFF5E => c - 0xFEE0,
                0xFF5F => 0x2985,
                0xFF60 => 0x2986,
                0xFFE0 => 0x00A2,
                0xFFE1 => 0x00A3,
                0xFFE2 => 0x00AC,
                0xFFE3 => 0x00AF,
                0xFFE4 => 0x00A6,
                0xFFE5 => 0x00A5,
                0xFFE6 => 0x20A9,
                0xFFE8 => 0x2502,
                0xFFE9 => 0x2190,
                0xFFEA => 0x2191,
                0xFFEB => 0x2192,
                0xFFEC => 0x2193,
                0xFFED => 0x25A0,
                0xFFEE => 0x25CB,
                _ => c,
            };
            buf.push(mapped);
            i += 1;
        }
        buf
    } else {
        s.to_vec()
    };

    if ignore_kana {
        // Fold fullwidth Katakana -> Hiragana (preserving halfwidth Katakana width distinction
        // unless `NORM_IGNOREWIDTH` also folded halfwidth spans above).
        let mut folded = Vec::with_capacity(out.len());
        for c in out {
            match c {
                0x30A1..=0x30F6 | 0x30FD..=0x30FE => folded.push(c - 0x60),
                0x30F7..=0x30FA => {
                    folded.push(c - 0x68);
                    folded.push(0x3099);
                }
                _ => folded.push(c),
            }
        }
        out = folded;
    }

    if linguistic_case {
        // Apply Unicode case folding (`u_strFoldCase`) rather than contextual lowercasing so
        // Greek `ΟΣ`/`ος`/`οσ` compare equal, Turkic `İ`->`i`/`I`->`ı` holds for `tr`/`az`,
        // and non-case tertiary distinctions (`Ａ`->`ａ` vs `a`, `か` vs `カ`) remain intact.
        out = icu_case_fold(icu_locale, &out)
            .unwrap_or_else(|| out.into_iter().map(wlower).collect());
    }

    if ignore_diacritics {
        if let Some(stripped) = icu_strip_diacritics(icu_locale, &out, linguistic_diacritics) {
            out = stripped;
        }
    }

    if ignore_symbols {
        if let Some(stripped) = icu_strip_symbols(&out) {
            out = stripped;
        }
    }
    Cow::Owned(out)
}

/// Locale-aware comparison via Apple ICU (`ucol_strcoll`), matching `sort_key_for_locale`
/// (including Windows word sort vs `SORT_STRINGSORT`, `NORM_IGNOREWIDTH`, and `NORM_IGNOREKANATYPE`),
/// falling back to `compare_linguistic` if ICU is unavailable.
fn compare_for_locale(icu_locale: &str, lhs: &[u16], rhs: &[u16], flags: u32) -> Ordering {
    let lhs_norm = normalize_collation_input(icu_locale, lhs, flags);
    let rhs_norm = normalize_collation_input(icu_locale, rhs, flags);
    let (lhs, rhs) = (lhs_norm.as_ref(), rhs_norm.as_ref());
    let word_sort = (flags & SORT_STRINGSORT) == 0 && (flags & NORM_IGNORESYMBOLS) == 0;
    if let Some(a) = icu::api() {
        let cloc = icu::c_str(icu_locale);
        unsafe {
            let mut st = 0i32;
            let col = (a.ucol_open)(cloc.as_ptr(), &mut st);
            if !col.is_null() && st <= 0 {
                configure_ucollator(a, col, flags);
                let (ord, lhs_sw, rhs_sw) = if word_sort {
                    let (ls, lsw) = word_sort_strip(lhs);
                    let (rs, rsw) = word_sort_strip(rhs);
                    let r = (a.ucol_strcoll)(col, ls.as_ptr(), ls.len() as i32, rs.as_ptr(), rs.len() as i32);
                    (r, lsw, rsw)
                } else {
                    let r = (a.ucol_strcoll)(col, lhs.as_ptr(), lhs.len() as i32, rhs.as_ptr(), rhs.len() as i32);
                    (r, Vec::new(), Vec::new())
                };
                (a.ucol_close)(col);
                return match ord {
                    x if x < 0 => Ordering::Less,
                    x if x > 0 => Ordering::Greater,
                    _ if word_sort => lhs_sw.cmp(&rhs_sw),
                    _ => Ordering::Equal,
                };
            }
        }
    }
    compare_linguistic(lhs, rhs, flags & !(NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE))
}

/// Locale-aware sort key via Apple ICU (`ucol_getSortKey`), matching `compare_for_locale`
/// (including Windows word sort vs `SORT_STRINGSORT`, `NORM_IGNOREWIDTH`, and `NORM_IGNOREKANATYPE`),
/// falling back to `sort_key` if ICU is unavailable.
fn sort_key_for_locale(icu_locale: &str, s: &[u16], flags: u32) -> Vec<u8> {
    let s_norm = normalize_collation_input(icu_locale, s, flags);
    let s = s_norm.as_ref();
    let word_sort = (flags & SORT_STRINGSORT) == 0 && (flags & NORM_IGNORESYMBOLS) == 0;
    if let Some(a) = icu::api() {
        let cloc = icu::c_str(icu_locale);
        unsafe {
            let mut st = 0i32;
            let col = (a.ucol_open)(cloc.as_ptr(), &mut st);
            if !col.is_null() && st <= 0 {
                configure_ucollator(a, col, flags);
                let (stripped, special) = if word_sort {
                    word_sort_strip(s)
                } else {
                    (Vec::new(), Vec::new())
                };
                let src = if word_sort { stripped.as_slice() } else { s };
                let mut buf = vec![0u8; src.len() * 6 + 16];
                let need = (a.ucol_get_sort_key)(col, src.as_ptr(), src.len() as i32, buf.as_mut_ptr(), buf.len() as i32);
                let got = if need as usize > buf.len() {
                    buf.resize(need as usize, 0);
                    let need2 = (a.ucol_get_sort_key)(col, src.as_ptr(), src.len() as i32, buf.as_mut_ptr(), buf.len() as i32);
                    (a.ucol_close)(col);
                    need2
                } else {
                    (a.ucol_close)(col);
                    need
                };
                if got > 0 {
                    buf.truncate(got as usize);
                    if word_sort {
                        append_word_sort_weights(&mut buf, &special);
                    }
                    return buf;
                }
            }
        }
    }
    sort_key(s, flags & !(NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE))
}

/// Sort key whose `memcmp` order matches [`compare_linguistic`].
pub fn sort_key(s: &[u16], flags: u32) -> Vec<u8> {
    let s_norm = normalize_collation_input("", s, flags);
    let s = s_norm.as_ref();
    let ignore_case = flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) != 0;
    let chars: Vec<char> = char::decode_utf16(s.iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .filter(|c| !(flags & SORT_STRINGSORT == 0 && (*c == '-' || *c == '\'')))
        .filter(|c| !(flags & NORM_IGNORESYMBOLS != 0 && !c.is_alphanumeric()))
        .collect();
    let mut k = Vec::with_capacity(chars.len() * 5 + 4);
    for &c in &chars {
        let (p, _) = coll(c, flags);
        k.extend_from_slice(&p.to_be_bytes());
    }
    k.push(1);
    if !ignore_case {
        for &c in &chars {
            k.push(coll(c, flags).1 + 2);
        }
    }
    k.push(1);
    k.push(0);
    k
}

/// Map a single UTF-16 code unit to upper or lower case using Apple ICU with `icu_locale`
/// (e.g. `"tr_TR"` maps `'i'` -> `'İ'` and `'I'` -> `'ı'`). Returns `u` unchanged if the
/// mapping expands to multiple code units (standard C `toupper`/`towupper` contract).
pub(crate) fn case_map_unit_icu(icu_locale: &str, u: u16, to_upper: bool) -> u16 {
    let mode = if to_upper { LCMAP_UPPERCASE } else { LCMAP_LOWERCASE };
    if let Some(mapped) = icu_case_map(icu_locale, mode, &[u]) {
        if mapped.len() == 1 {
            return mapped[0];
        }
        return u;
    }
    if to_upper { wupper(u) } else { wlower(u) }
}

fn icu_case_map(icu_locale: &str, mode: u32, s: &[u16]) -> Option<Vec<u16>> {
    let a = icu::api()?;
    let cloc = icu::c_str(icu_locale);
    let mut buf = vec![0u16; s.len() * 2 + 16];
    unsafe {
        let mut st = 0i32;
        let run = |dst: *mut u16, cap: i32, st: &mut i32| -> i32 {
            match mode {
                LCMAP_LOWERCASE => (a.u_str_to_lower)(dst, cap, s.as_ptr(), s.len() as i32, cloc.as_ptr(), st),
                LCMAP_UPPERCASE => (a.u_str_to_upper)(dst, cap, s.as_ptr(), s.len() as i32, cloc.as_ptr(), st),
                LCMAP_TITLECASE => (a.u_str_to_title)(dst, cap, s.as_ptr(), s.len() as i32, std::ptr::null_mut(), cloc.as_ptr(), st),
                _ => -1,
            }
        };
        let n = run(buf.as_mut_ptr(), buf.len() as i32, &mut st);
        if st == 15 && n > 0 {
            buf.resize(n as usize + 1, 0);
            st = 0;
            let n2 = run(buf.as_mut_ptr(), buf.len() as i32, &mut st);
            if st <= 0 && n2 >= 0 {
                buf.truncate(n2 as usize);
                return Some(buf);
            }
            return None;
        }
        if st <= 0 && n >= 0 {
            buf.truncate(n as usize);
            Some(buf)
        } else {
            None
        }
    }
}

pub unsafe extern "win64" fn LCMapStringEx(
    locale: LPCWSTR,
    flags: u32,
    src: LPCWSTR,
    n: i32,
    dst: LPWSTR,
    cap: i32,
    _ver: *mut c_void,
    _res: *mut c_void,
    _sort_handle: isize,
) -> i32 {
    if src.is_null() || n == 0 || cap < 0 || (cap > 0 && dst.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let flags = flags & !LOCALE_USE_CP_ACP;
    if src == dst.cast_const() && flags & !(LCMAP_LOWERCASE | LCMAP_UPPERCASE) != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let Some(loc) = resolve_locale_name_w(locale) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let all_known_flags = LCMAP_LOWERCASE
        | LCMAP_UPPERCASE
        | LCMAP_TITLECASE
        | LCMAP_SORTKEY
        | LCMAP_BYTEREV
        | LCMAP_HASH
        | LCMAP_SORTSHOWHYPHENS
        | LCMAP_HIRAGANA
        | LCMAP_KATAKANA
        | LCMAP_HALFWIDTH
        | LCMAP_FULLWIDTH
        | LCMAP_LINGUISTIC_CASING
        | LCMAP_SIMPLIFIED_CHINESE
        | LCMAP_TRADITIONAL_CHINESE
        | NORM_IGNORECASE
        | NORM_IGNORENONSPACE
        | NORM_IGNORESYMBOLS
        | SORT_DIGITSASNUMBERS
        | LINGUISTIC_IGNORECASE
        | LINGUISTIC_IGNOREDIACRITIC
        | SORT_STRINGSORT
        | NORM_IGNOREKANATYPE
        | NORM_IGNOREWIDTH
        | NORM_LINGUISTIC_CASING;
    if (flags & !all_known_flags) != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    // Mutually exclusive flag pairs per Microsoft Learn (`LCMapStringEx`).
    if ((flags & LCMAP_HIRAGANA) != 0 && (flags & LCMAP_KATAKANA) != 0)
        || ((flags & LCMAP_HALFWIDTH) != 0 && (flags & LCMAP_FULLWIDTH) != 0)
        || ((flags & LCMAP_SIMPLIFIED_CHINESE) != 0 && (flags & LCMAP_TRADITIONAL_CHINESE) != 0)
        || ((flags & LCMAP_SORTKEY) != 0 && (flags & LCMAP_HASH) != 0)
    {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let with_nul = n < 0;
    let s: Vec<u16> = if n < 0 {
        crate::strings::read_wide_units_z(src, DEFAULT_MAX_STR_LEN)
    } else {
        crate::strings::read_wide_slice(src, n as usize)
    };
    let icu_loc = if loc.invariant { "" } else { loc.icu_id.as_str() };
    if (flags & LCMAP_SORTKEY) != 0 {
        let k = sort_key_for_locale(icu_loc, &s, flags);
        if cap == 0 {
            return k.len() as i32;
        }
        if k.len() > cap as usize {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        std::ptr::copy_nonoverlapping(k.as_ptr(), dst as *mut u8, k.len());
        return k.len() as i32;
    }
    if (flags & LCMAP_HASH) != 0 {
        // Microsoft Learn (`LCMapStringEx` with `LCMAP_HASH`): computes a locale-sensitive
        // 32-bit hash of the string's sort weights; `cchDest` is in bytes and must be >= 4.
        if cap == 0 {
            return 4;
        }
        if cap < 4 {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        let k = sort_key_for_locale(icu_loc, &s, flags);
        let mut h: u32 = 0x811C_9DC5; // FNV-1a 32-bit over canonical sort-weight bytes
        for &b in &k {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        std::ptr::write_unaligned(dst as *mut u32, h);
        return 4;
    }

    let case_mode = flags & 0x300;
    let case_locale = if (flags & LCMAP_LINGUISTIC_CASING) != 0 { icu_loc } else { "" };
    let mut out: Vec<u16> = match case_mode {
        LCMAP_LOWERCASE => icu_case_map(case_locale, LCMAP_LOWERCASE, &s)
            .unwrap_or_else(|| s.iter().map(|&c| wlower(c)).collect()),
        LCMAP_UPPERCASE => icu_case_map(case_locale, LCMAP_UPPERCASE, &s)
            .unwrap_or_else(|| s.iter().map(|&c| wupper(c)).collect()),
        LCMAP_TITLECASE => icu_case_map(case_locale, LCMAP_TITLECASE, &s).unwrap_or_else(|| {
            let mut prev_alpha = false;
            s.iter()
                .map(|&c| {
                    let a = char::from_u32(c as u32).is_some_and(|ch| ch.is_alphabetic());
                    let r = if a && !prev_alpha { wupper(c) } else { wlower(c) };
                    prev_alpha = a;
                    r
                })
                .collect()
        }),
        _ => s,
    };

    if (flags & LCMAP_HIRAGANA) != 0 {
        out = icu::transliterate("Katakana-Hiragana", &out).unwrap_or_else(|| {
            out.into_iter()
                .map(|c| if (0x30A1..=0x30F6).contains(&c) { c - 0x60 } else { c })
                .collect()
        });
    } else if (flags & LCMAP_KATAKANA) != 0 {
        out = icu::transliterate("Hiragana-Katakana", &out).unwrap_or_else(|| {
            out.into_iter()
                .map(|c| if (0x3041..=0x3096).contains(&c) { c + 0x60 } else { c })
                .collect()
        });
    }

    if (flags & LCMAP_HALFWIDTH) != 0 {
        out = icu::transliterate("Fullwidth-Halfwidth", &out).unwrap_or_else(|| {
            out.into_iter()
                .map(|c| match c {
                    0x3000 => 0x0020,
                    0xFF01..=0xFF5E => c - 0xFEE0,
                    _ => c,
                })
                .collect()
        });
    } else if (flags & LCMAP_FULLWIDTH) != 0 {
        out = icu::transliterate("Halfwidth-Fullwidth", &out).unwrap_or_else(|| {
            out.into_iter()
                .map(|c| match c {
                    0x0020 => 0x3000,
                    0x0021..=0x007E => c + 0xFEE0,
                    _ => c,
                })
                .collect()
        });
    }

    if (flags & LCMAP_SIMPLIFIED_CHINESE) != 0 {
        if let Some(mapped) = icu::transliterate("Traditional-Simplified", &out) {
            out = mapped;
        }
    } else if (flags & LCMAP_TRADITIONAL_CHINESE) != 0 {
        if let Some(mapped) = icu::transliterate("Simplified-Traditional", &out) {
            out = mapped;
        }
    }

    if (flags & LCMAP_BYTEREV) != 0 {
        for c in out.iter_mut() {
            *c = c.swap_bytes();
        }
    }

    if with_nul {
        out.push(0);
    }
    if cap == 0 {
        return out.len() as i32;
    }
    if out.len() > cap as usize {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, dst as *mut u8, out.len() * 2);
    out.len() as i32
}

pub unsafe extern "win64" fn LCMapStringW(lcid: u32, flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    let Some(loc) = locale_names::sort_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let name_w = to_wide_z(&loc.bcp47);
    LCMapStringEx(name_w.as_ptr(), flags, src, n, dst, cap, std::ptr::null_mut(), std::ptr::null_mut(), 0)
}

pub unsafe extern "win64" fn LCMapStringA(lcid: u32, flags: u32, src: LPCSTR, n: i32, dst: LPSTR, cap: i32) -> i32 {
    if src.is_null() || n == 0 || cap < 0 || (cap > 0 && dst.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if (flags & LCMAP_SORTKEY != 0 && src == dst.cast_const())
        || (flags & LCMAP_SORTKEY == 0 && flags & SORT_STRINGSORT != 0)
    {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let cp = if flags & LOCALE_USE_CP_ACP != 0 { ACP } else { lcid_code_page(lcid) };
    let bytes = if n < 0 {
        std::slice::from_raw_parts(src, strlen(src) + 1)
    } else {
        std::slice::from_raw_parts(src, n as usize)
    };
    let w = match mb_to_wide(cp, 0, bytes) {
        Ok(w) => w,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let inner_flags = flags & !LOCALE_USE_CP_ACP;
    if inner_flags & (LCMAP_SORTKEY | LCMAP_HASH) != 0 {
        return LCMapStringW(lcid, inner_flags, w.as_ptr(), w.len() as i32, dst.cast(), cap);
    }
    let need = LCMapStringW(lcid, inner_flags, w.as_ptr(), w.len() as i32, std::ptr::null_mut(), 0);
    if need <= 0 {
        return 0;
    }
    let mut out = vec![0u16; need as usize];
    let count = LCMapStringW(lcid, inner_flags, w.as_ptr(), w.len() as i32, out.as_mut_ptr(), need);
    if count <= 0 {
        return 0;
    }
    WideCharToMultiByte(cp, 0, out.as_ptr(), count, dst, cap, std::ptr::null(), std::ptr::null_mut())
}

// ---------------------------------------------------------------------------
// GetStringType
// ---------------------------------------------------------------------------

pub const C1_UPPER: u16 = 0x1;
pub const C1_LOWER: u16 = 0x2;
pub const C1_DIGIT: u16 = 0x4;
pub const C1_SPACE: u16 = 0x8;
pub const C1_PUNCT: u16 = 0x10;
pub const C1_CNTRL: u16 = 0x20;
pub const C1_BLANK: u16 = 0x40;
pub const C1_XDIGIT: u16 = 0x80;
pub const C1_ALPHA: u16 = 0x100;
pub const C1_DEFINED: u16 = 0x200;

mod ctype;
pub use ctype::ctype1;

pub unsafe extern "win64" fn GetStringTypeW(info: u32, src: LPCWSTR, n: i32, out: *mut u16) -> BOOL {
    if src.is_null() || out.is_null() || n < -1 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !matches!(info, 1 | 2 | 4) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let count = if n == -1 { wcslen(src) + 1 } else { n as usize };
    if info == 1 {
        if icu::api().is_none() {
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        for i in 0..count {
            out.add(i).write_unaligned(ctype1(src.add(i).read_unaligned()));
        }
    } else {
        let Some((api, chars)) = icu::api().and_then(|a| a.characters.as_ref().map(|chars| (a, chars))) else {
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };
        for i in 0..count {
            let unit = src.add(i).read_unaligned();
            out.add(i).write_unaligned(ctype::extended(unit, info, api, chars));
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetStringTypeExW(_lcid: u32, info: u32, src: LPCWSTR, n: i32, out: *mut u16) -> BOOL {
    GetStringTypeW(info, src, n, out)
}

// Wine 12 kernelbase/locale.c writes one WORD per decoded UTF-16 unit,
// which can be fewer WORDs than input bytes for DBCS and UTF-8.
pub unsafe extern "win64" fn GetStringTypeA(lcid: u32, info: u32, src: LPCSTR, n: i32, out: *mut u16) -> BOOL {
    if src.is_null() || out.is_null() || n < -1 || !matches!(info, 1 | 2 | 4) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let cp = lcid_code_page(lcid);
    let count = if n == -1 { strlen(src) + 1 } else { n as usize };
    match mb_to_wide(cp, 0, std::slice::from_raw_parts(src, count)) {
        Ok(units) => GetStringTypeW(info, units.as_ptr(), units.len() as i32, out),
        Err(error) => {
            set_err(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetStringTypeExA(lcid: u32, info: u32, src: LPCSTR, n: i32, out: *mut u16) -> BOOL {
    GetStringTypeA(lcid, info, src, n, out)
}

mod fold;

pub unsafe extern "win64" fn FoldStringA(flags: u32, src: LPCSTR, n: i32, dst: LPSTR, cap: i32) -> i32 {
    fold::ansi(flags, src, n, dst, cap)
}

pub unsafe extern "win64" fn FoldStringW(flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    fold::wide(flags, src, n, dst, cap)
}

// ---------------------------------------------------------------------------
// Locale resolution & ICU-backed NLS queries
// ---------------------------------------------------------------------------

pub const LOCALE_USER_DEFAULT: u32 = 0x400;
pub const LOCALE_SYSTEM_DEFAULT: u32 = 0x800;
pub const LOCALE_CUSTOM_DEFAULT: u32 = 0xC00;
pub const LOCALE_INVARIANT: u32 = 0x7F;

#[derive(Clone, Debug)]
pub(crate) struct ResolvedLocale {
    pub invariant: bool,
    pub lcid: u32,
    pub icu_id: String,
    pub bcp47: String,
}

impl ResolvedLocale {
    fn invariant_loc() -> Self {
        Self {
            invariant: true,
            lcid: LOCALE_INVARIANT,
            icu_id: String::new(),
            bcp47: String::new(),
        }
    }
    fn en_us() -> Self {
        Self {
            invariant: false,
            lcid: LCID_EN_US,
            icu_id: "en_US".into(),
            bcp47: "en-US".into(),
        }
    }
    pub(crate) fn with_gregorian_calendar(&self) -> Self {
        let mut out = self.clone();
        if !out.invariant {
            out.icu_id = gregorian_icu_id(&out.icu_id);
        }
        out
    }
}

fn gregorian_icu_id(icu_id: &str) -> String {
    let base = if icu_id.is_empty() { "en_US" } else { icu_id };
    if let Some((head, kws)) = base.split_once('@') {
        let mut kept: Vec<&str> = kws
            .split(';')
            .filter(|kv| !kv.is_empty() && !kv.to_ascii_lowercase().starts_with("calendar="))
            .collect();
        kept.push("calendar=gregorian");
        format!("{head}@{}", kept.join(";"))
    } else {
        format!("{base}@calendar=gregorian")
    }
}

fn icu_to_bcp47(icu_id: &str) -> String {
    if let Some(a) = icu::api() {
        let c = icu::c_str(icu_id);
        if let Some(tag) = unsafe { icu::call_ascii_str(|b, cap, st| (a.uloc_to_language_tag)(c.as_ptr(), b, cap, 0, st)) } {
            if !tag.is_empty() && tag != "und" {
                return tag;
            }
        }
    }
    icu_id.replace('_', "-")
}

pub(crate) fn resolve_lcid(lcid: u32) -> Option<ResolvedLocale> {
    if let Some(&(id, name, icu_id)) = locale_data::ALTERNATE_SORTS.iter()
        .chain(locale_data::WINDOWS_NAMES)
        .find(|entry| entry.0 == lcid)
    {
        if (id == 0x040a || id > 0xffff) && !locale_names::valid_id(id) {
            return None;
        }
        return Some(ResolvedLocale { invariant: false, lcid: id, icu_id: icu_id.into(), bcp47: name.into() });
    }
    if lcid > 0x000f_ffff {
        return None;
    }
    let base = lcid & 0xFFFF;
    match base {
        0 | LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT | LOCALE_CUSTOM_DEFAULT | 0x1000 | 0x1400 | LCID_EN_US | 0x09 => {
            return Some(ResolvedLocale::en_us());
        }
        LOCALE_INVARIANT => return Some(ResolvedLocale::invariant_loc()),
        _ => {}
    }
    if let Some(a) = icu::api() {
        let icu_id = unsafe {
            icu::call_ascii_str(|b, cap, st| (a.uloc_get_locale_for_lcid)(lcid, b, cap, st))
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    if lcid != base {
                        icu::call_ascii_str(|b, cap, st| (a.uloc_get_locale_for_lcid)(base, b, cap, st))
                            .filter(|s| !s.is_empty())
                    } else {
                        None
                    }
                })
        };
        if let Some(icu_id) = icu_id {
            let bcp47 = icu_to_bcp47(&icu_id);
            return Some(ResolvedLocale { invariant: false, lcid: base, icu_id, bcp47 });
        }
    }
    None
}

pub(crate) fn resolve_locale_tag(name: &str) -> Option<ResolvedLocale> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some(ResolvedLocale::invariant_loc());
    }
    let lc = trimmed.to_ascii_lowercase();
    if lc == "!x-sys-default-locale" || lc == "en-us" || lc == "en_us" {
        return Some(ResolvedLocale::en_us());
    }
    if let Some(&(id, _, _)) = locale_data::ALTERNATE_SORTS.iter()
        .chain(locale_data::WINDOWS_NAMES)
        .find(|entry| locale_data::same_name(entry.1, trimmed))
    {
        return resolve_lcid(id);
    }
    if let Some(alias) = locale_data::alias(&lc.replace('_', "-")) {
        return resolve_locale_tag(alias);
    }
    // Validate BCP-47 syntax before passing to ICU so arbitrary garbage is rejected cleanly.
    let norm = trimmed.replace('_', "-");
    let mut parts = norm.split('-');
    let lang = parts.next()?;
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    for p in parts {
        if p.is_empty() || p.len() > 8 || !p.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
    }
    let a = icu::api()?;
    let c_in = icu::c_str(&norm);
    unsafe {
        let mut parsed_len = 0i32;
        let icu_id = icu::call_ascii_str(|b, cap, st| {
            (a.uloc_for_language_tag)(c_in.as_ptr(), b, cap, &mut parsed_len, st)
        })
        .filter(|s| !s.is_empty() && parsed_len as usize == norm.len())?;
        // Verify ICU actually recognizes the primary language (uloc_getISO3Language is non-empty).
        let c_icu = icu::c_str(&icu_id);
        let iso3 = (a.uloc_get_iso3_language)(c_icu.as_ptr());
        if iso3.is_null() || CStr::from_ptr(iso3).to_bytes().is_empty() {
            return None;
        }
        let lcid = (a.uloc_get_lcid)(c_icu.as_ptr());
        let bcp47 = icu_to_bcp47(&icu_id);
        Some(ResolvedLocale {
            invariant: false,
            lcid: if lcid != 0 { lcid } else { 0x1000 }, // LOCALE_CUSTOM_UNSPECIFIED
            icu_id,
            bcp47,
        })
    }
}

unsafe fn resolve_locale_name_w(name: LPCWSTR) -> Option<ResolvedLocale> {
    if name.is_null() {
        return Some(ResolvedLocale::en_us());
    }
    locale_names::named(&from_wide(name))
}

/// Convert an ICU date/time pattern to a Windows NLS picture string.
fn icu_pattern_to_win(pat: &str, force_4digit_year: bool) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::with_capacity(pat.len() + 4);
    let mut i = 0;
    let mut in_quote = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            in_quote = !in_quote;
            out.push(c);
            i += 1;
            continue;
        }
        if in_quote {
            out.push(c);
            i += 1;
            continue;
        }
        let mut n = 1;
        while i + n < chars.len() && chars[i + n] == c {
            n += 1;
        }
        match c {
            'E' | 'e' | 'c' => {
                if n >= 4 {
                    out.push_str("dddd");
                } else {
                    out.push_str("ddd");
                }
            }
            'a' | 'B' => out.push_str("tt"),
            '\u{202f}' => out.push(' '),
            'y' => {
                if force_4digit_year || n != 2 {
                    out.push_str("yyyy");
                } else {
                    out.push_str("yy");
                }
            }
            'L' => {
                for _ in 0..n.min(4) {
                    out.push('M');
                }
            }
            'G' => out.push_str("gg"),
            'z' | 'Z' | 'v' | 'V' | 'O' => {} // strip timezone suffix from Windows time/date format
            _ => {
                for _ in 0..n {
                    out.push(c);
                }
            }
        }
        i += n;
    }
    out.trim().to_string()
}

/// Infer the ISO 15924 script tag for a locale when `uloc_getScript` does not carry an explicit
/// subtag (ICU omits implicit scripts unless maximized).
fn infer_script(lang: &str, country: &str, explicit_script: &str) -> String {
    if !explicit_script.is_empty() {
        return explicit_script.to_string();
    }
    match lang {
        "ja" => "Jpan",
        "zh" => match country {
            "TW" | "HK" | "MO" => "Hant",
            _ => "Hans",
        },
        "ko" => "Kore",
        "ru" | "uk" | "bg" | "be" | "mk" | "kk" | "ky" | "tt" | "ba" | "sah" | "tg" | "sr" | "mn" => "Cyrl",
        "el" => "Grek",
        "ar" | "fa" | "ur" | "ps" | "ug" | "prs" | "ckb" | "sd" | "ku" => "Arab",
        "he" | "iw" | "yi" => "Hebr",
        "th" => "Thai",
        "hi" | "mr" | "ne" | "sa" | "kok" => "Deva",
        "bn" | "as" => "Beng",
        "pa" => "Guru",
        "gu" => "Gujr",
        "or" => "Orya",
        "ta" => "Taml",
        "te" => "Telu",
        "kn" => "Knda",
        "ml" => "Mlym",
        "si" => "Sinh",
        "lo" => "Laoo",
        "my" => "Mymr",
        "km" => "Khmr",
        "ka" => "Geor",
        "hy" => "Armn",
        "am" | "ti" => "Ethi",
        "bo" | "dz" => "Tibt",
        "dv" => "Thaa",
        "syr" => "Syrc",
        "chr" => "Cher",
        "iu" => "Cans",
        _ => "Latn",
    }
    .to_string()
}

/// Map a Windows ANSI or OEM code page to its documented 64-bit `LOCALESIGNATURE` /
/// `FONTSIGNATURE` code-page bitfield `(word_index, mask)` (`0` = bits 0..31, `1` = bits 32..63).
fn csb_bit_for_cp(cp: u32) -> Option<(usize, u32)> {
    match cp {
        1252 => Some((0, 1 << 0)),
        1250 => Some((0, 1 << 1)),
        1251 => Some((0, 1 << 2)),
        1253 => Some((0, 1 << 3)),
        1254 => Some((0, 1 << 4)),
        1255 => Some((0, 1 << 5)),
        1256 => Some((0, 1 << 6)),
        1257 => Some((0, 1 << 7)),
        1258 => Some((0, 1 << 8)),
        874 => Some((0, 1 << 16)),
        932 => Some((0, 1 << 17)),
        936 => Some((0, 1 << 18)),
        949 => Some((0, 1 << 19)),
        950 => Some((0, 1 << 20)),
        869 => Some((1, 1 << 16)), // bit 48
        866 => Some((1, 1 << 17)), // bit 49
        865 => Some((1, 1 << 18)), // bit 50
        864 => Some((1, 1 << 19)), // bit 51
        863 => Some((1, 1 << 20)), // bit 52
        862 => Some((1, 1 << 21)), // bit 53
        861 => Some((1, 1 << 22)), // bit 54
        860 => Some((1, 1 << 23)), // bit 55
        857 => Some((1, 1 << 24)), // bit 56
        855 => Some((1, 1 << 25)), // bit 57
        852 => Some((1, 1 << 26)), // bit 58
        775 => Some((1, 1 << 27)), // bit 59
        737 => Some((1, 1 << 28)), // bit 60
        708 | 720 => Some((1, 1 << 29)), // bit 61
        850 => Some((1, 1 << 30)), // bit 62
        437 => Some((1, 1 << 31)), // bit 63
        _ => None,
    }
}

/// Populate a 32-byte `LOCALESIGNATURE` (`lsUsb[4]`, `lsCsbDefault[2]`, `lsCsbSupported[2]`)
/// for `loc`. Returns `None` if neither a known Windows code page nor a mapped Unicode script
/// bit is available so callers never receive fabricated Latin-1/CP1252 coverage.
fn build_locale_signature(loc: &ResolvedLocale) -> Option<[u32; 8]> {
    let (lang, country, explicit_script) = if loc.invariant {
        ("en".to_string(), "US".to_string(), String::new())
    } else if let Some(a) = icu::api() {
        let cloc = icu::c_str(&loc.icu_id);
        let l = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_language)(cloc.as_ptr(), b, cap, s)) }
            .unwrap_or_default();
        let c = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_country)(cloc.as_ptr(), b, cap, s)) }
            .unwrap_or_default();
        let sc = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_script)(cloc.as_ptr(), b, cap, s)) }
            .unwrap_or_default();
        (l, c, sc)
    } else {
        let mut parts = loc.bcp47.split('-');
        let l = parts.next().unwrap_or("en").to_ascii_lowercase();
        let mut sc = String::new();
        let mut c = String::new();
        for p in parts {
            if p.len() == 4 && p.chars().all(|ch| ch.is_ascii_alphabetic()) {
                sc = p.to_string();
            } else if p.len() == 2 && p.chars().all(|ch| ch.is_ascii_alphabetic()) {
                c = p.to_ascii_uppercase();
            }
        }
        (l, c, sc)
    };
    let script = infer_script(&lang, &country, &explicit_script);
    let [ansi_cp, oem_cp, _, _] = locale_data::code_pages(&loc.bcp47);

    let mut sig = [0u32; 8];
    let set_usb = |s: &mut [u32; 8], bit: u32| {
        s[(bit / 32) as usize] |= 1u32 << (bit % 32);
    };
    // Per Microsoft Learn LOCALESIGNATURE: bit 127 (MSB of lsUsb[3]) is always 1.
    set_usb(&mut sig, 127);
    set_usb(&mut sig, 0); // Basic Latin

    let mut mapped_script = true;
    match script.as_str() {
        "Latn" => {
            set_usb(&mut sig, 1); // Latin-1 Supplement
            if matches!(ansi_cp, 1250 | 1254 | 1257 | 1258) {
                set_usb(&mut sig, 2); // Latin Extended-A
                set_usb(&mut sig, 3); // Latin Extended-B
            }
            if ansi_cp == 1258 {
                set_usb(&mut sig, 29); // Latin Extended Additional (Vietnamese)
            }
        }
        "Grek" => set_usb(&mut sig, 7),
        "Cyrl" => set_usb(&mut sig, 9),
        "Armn" => set_usb(&mut sig, 10),
        "Hebr" => set_usb(&mut sig, 11),
        "Arab" => set_usb(&mut sig, 13),
        "Deva" => set_usb(&mut sig, 15),
        "Beng" => set_usb(&mut sig, 16),
        "Guru" => set_usb(&mut sig, 17),
        "Gujr" => set_usb(&mut sig, 18),
        "Orya" => set_usb(&mut sig, 19),
        "Taml" => set_usb(&mut sig, 20),
        "Telu" => set_usb(&mut sig, 21),
        "Knda" => set_usb(&mut sig, 22),
        "Mlym" => set_usb(&mut sig, 23),
        "Thai" => set_usb(&mut sig, 24),
        "Laoo" => set_usb(&mut sig, 25),
        "Geor" => set_usb(&mut sig, 26),
        "Jpan" => {
            for b in [48, 49, 50, 59, 68] {
                set_usb(&mut sig, b);
            }
        }
        "Hans" => {
            for b in [48, 59, 68] {
                set_usb(&mut sig, b);
            }
        }
        "Hant" => {
            for b in [48, 51, 59, 61, 68] {
                set_usb(&mut sig, b);
            }
        }
        "Kore" => {
            for b in [28, 52, 56, 59, 68] {
                set_usb(&mut sig, b);
            }
        }
        "Tibt" => set_usb(&mut sig, 70),
        "Syrc" => set_usb(&mut sig, 71),
        "Thaa" => set_usb(&mut sig, 72),
        "Sinh" => set_usb(&mut sig, 73),
        "Mymr" => set_usb(&mut sig, 74),
        "Ethi" => set_usb(&mut sig, 75),
        "Cher" => set_usb(&mut sig, 76),
        "Cans" => set_usb(&mut sig, 77),
        "Khmr" => set_usb(&mut sig, 80),
        "Mong" => set_usb(&mut sig, 81),
        _ => {
            mapped_script = false;
        }
    }
    if !mapped_script && ansi_cp == 0 {
        return None;
    }

    if let Some((w, mask)) = csb_bit_for_cp(ansi_cp) {
        sig[4 + w] |= mask;
        sig[6 + w] |= mask;
    }
    if let Some((w, mask)) = csb_bit_for_cp(oem_cp) {
        sig[4 + w] |= mask;
        sig[6 + w] |= mask;
    }
    if ansi_cp == 1252 {
        // Western European / US locales support both OEM 437 and OEM 850.
        if let Some((w, mask)) = csb_bit_for_cp(437) {
            sig[6 + w] |= mask;
        }
        if let Some((w, mask)) = csb_bit_for_cp(850) {
            sig[6 + w] |= mask;
        }
    }
    Some(sig)
}

fn parse_currency_subpattern(sub: &str, is_neg: bool) -> (u8, u8, u8) {
    let chars: Vec<char> = sub.chars().filter(|&c| c != '\'').collect();
    let curr_pos = chars.iter().position(|&c| c == '¤');
    let num_start = chars.iter().position(|&c| c == '#' || c == '0');
    let num_end = chars.iter().rposition(|&c| c == '#' || c == '0').map(|i| i + 1);
    let (Some(cp), Some(ns), Some(ne)) = (curr_pos, num_start, num_end) else {
        return (1, 0, if is_neg { 1 } else { 3 });
    };
    let cs_precedes = if cp < ns { 1u8 } else { 0u8 };
    let between = if cs_precedes == 1 {
        &chars[cp + 1..ns]
    } else if ne <= cp {
        &chars[ne..cp]
    } else {
        &[]
    };
    let sep_by_space = if between.iter().any(|c| c.is_whitespace()) { 1u8 } else { 0u8 };
    let sign_posn = if !is_neg {
        if cs_precedes == 1 { 3 } else { 1 }
    } else if chars.contains(&'(') && chars.contains(&')') {
        0
    } else {
        let mp = chars.iter().position(|&c| c == '-' || c == '\u{2212}').unwrap_or(0);
        if mp < cp && mp < ns {
            1
        } else if mp > cp && mp >= ne {
            2
        } else if cs_precedes == 1 {
            4
        } else {
            3
        }
    };
    (cs_precedes, sep_by_space, sign_posn)
}

fn parse_currency_pattern(pat: &str) -> (u8, u8) {
    let (pos_sub, neg_sub_owned) = match pat.split_once(';') {
        Some((p, n)) => (p, n.to_string()),
        None => (pat, format!("-{pat}")),
    };
    let (p_cs_precedes, p_sep_by_space, _) = parse_currency_subpattern(pos_sub, false);
    let (n_cs_precedes, n_sep_by_space, n_sign_posn) = parse_currency_subpattern(&neg_sub_owned, true);
    let win_icurrency = match (p_cs_precedes, p_sep_by_space) {
        (1, 0) => 0, // $1.1
        (0, 0) => 1, // 1.1$
        (1, 1) => 2, // $ 1.1
        _ => 3,      // 1.1 $
    };
    let win_inegcurr = match (n_cs_precedes, n_sep_by_space, n_sign_posn) {
        (1, 0, 0) => 0,  // ($1.1)
        (1, 0, 1) => 1,  // -$1.1
        (1, 0, 4) => 2,  // $-1.1
        (1, 0, 2) => 3,  // $1.1-
        (0, 0, 0) => 4,  // (1.1$)
        (0, 0, 1) => 5,  // -1.1$
        (0, 0, 3) => 6,  // 1.1-$
        (0, 0, 2) => 7,  // 1.1$-
        (0, 1, 1) => 8,  // -1.1 $
        (1, 1, 1) => 9,  // -$ 1.1
        (0, 1, 2) => 10, // 1.1 $-
        (1, 1, 2) => 11, // $ 1.1-
        (1, 1, 4) => 12, // $ -1.1
        (0, 1, 3) => 13, // 1.1- $
        (1, 1, 0) => 14, // ($ 1.1)
        (0, 1, 0) => 15, // (1.1 $)
        _ => 1,
    };
    (win_icurrency, win_inegcurr)
}

fn best_calendar_pattern(date_cloc: &CStr, skel: &str) -> Option<String> {
    let a = icu::api()?;
    unsafe {
        let mut st = 0i32;
        let pg = (a.udatpg_open)(date_cloc.as_ptr(), &mut st);
        if pg.is_null() || st > 0 {
            return None;
        }
        let sk: Vec<u16> = skel.encode_utf16().collect();
        let raw = icu::call_u16_str(|b, cap, s| {
            (a.udatpg_get_best_pattern)(pg, sk.as_ptr(), sk.len() as i32, b, cap, s)
        });
        (a.udatpg_close)(pg);
        raw.map(|p| icu_pattern_to_win(&p, true))
    }
}

/// Query a Windows `LCTYPE` value for any resolved locale using Apple ICU.
pub(crate) fn locale_info_for(loc: &ResolvedLocale, lctype: u32) -> Option<String> {
    if loc.invariant {
        return locale_info_en_or_inv(lctype, true).map(|c| c.into_owned());
    }
    let t = lctype & 0x0FFF_FFFF & !0x0800_0000;
    if matches!(t, 0x0b | 0x1004 | 0x1011 | 0x1012) {
        let [ansi, oem, mac, ebcdic] = locale_data::code_pages(&loc.bcp47);
        return Some(match t {
            0x0b => oem.to_string(),
            0x1004 => ansi.to_string(),
            0x1011 => mac.to_string(),
            _ => format!("{ebcdic:03}"),
        });
    }
    if loc.lcid == LCID_EN_US && lctype & LOCALE_NOUSEROVERRIDE == 0 {
        if let Some(value) = settings::query(t).ok()? {
            return Some(value);
        }
    }
    // Fast path for en-US fallback if ICU isn't loaded.
    let Some(a) = icu::api() else {
        return locale_info_en_or_inv(lctype, false).map(|c| c.into_owned());
    };
    // GetLocaleInfoEx preserves the neutral name and its parent. The
    // language ID, sort target and regional fields instead describe its
    // default specific locale. GetLocaleInfoA/W select that locale up front.
    let neutral = locale_names::neutral_default(loc);
    match t {
        0x01 | 0x09 => {
            let id = neutral.and_then(locale_names::by_name).unwrap_or(loc.lcid);
            return Some(format!("{:04x}", id & 0xffff));
        }
        0x59 => return Some(loc.bcp47.split('-').next()?.to_owned()),
        0x5c => return Some(loc.bcp47.clone()),
        0x6d => return Some(locale_data::parent(&loc.bcp47).into()),
        0x6e if loc.lcid > 0xffff => return Some(loc.bcp47.split('_').next()?.to_owned()),
        0x6e | 0x7b => return Some(neutral.unwrap_or(&loc.bcp47).to_owned()),
        0x71 => return Some((neutral.is_some() as u8).to_string()),
        0x1013 => return Some(locale_data::sort_name(loc.lcid).into()),
        _ => {}
    }
    let region = match t {
        0x02 | 0x03 | 0x04 | 0x67 | 0x6c | 0x6f | 0x72 | 0x73 | 0x7a | 0x1001 => None,
        _ => neutral.filter(|name| !name.is_empty()).and_then(locale_names::named),
    };
    let icu_id = &region.as_ref().unwrap_or(loc).icu_id;
    let cloc = icu::c_str(icu_id);
    // `LOCALE_ICALENDARTYPE` (`0x1009`) reports Gregorian (`1`), so date symbols and patterns
    // must query `@calendar=gregorian` rather than a locale's non-Gregorian ICU default
    // (e.g. Islamic for `ar-SA` or Buddhist for `th-TH`). Keep `cloc` clean for display names.
    let date_cloc = icu::c_str(&gregorian_icu_id(icu_id));
    let en_us = c"en_US";

    // The NLS separator and sign fields use CLDR's Latin numbering
    // system even when the native digit set is non-Latin.
    let symbols = if matches!(t, 0x0e | 0x0f | 0x16 | 0x17 | 0x69..=0x6b | 0x76 | 0x77) {
        let sep = if icu_id.contains('@') { ';' } else { '@' };
        Some(icu::c_str(&format!("{icu_id}{sep}numbers=latn")))
    } else {
        None
    };
    let num_sym = |style: i32, sym: i32| -> Option<String> {
        unsafe {
            let cloc = symbols.as_ref().unwrap_or(&cloc);
            let mut st = 0i32;
            let nf = (a.unum_open)(style, std::ptr::null(), 0, cloc.as_ptr(), std::ptr::null_mut(), &mut st);
            if nf.is_null() || st > 0 {
                return None;
            }
            let r = icu::call_u16_str(|b, cap, s| (a.unum_get_symbol)(nf, sym, b, cap, s));
            (a.unum_close)(nf);
            r
        }
    };
    let num_attr = |style: i32, attr: i32| -> Option<i32> {
        unsafe {
            let mut st = 0i32;
            let nf = (a.unum_open)(style, std::ptr::null(), 0, cloc.as_ptr(), std::ptr::null_mut(), &mut st);
            if nf.is_null() || st > 0 {
                return None;
            }
            let v = (a.unum_get_attribute)(nf, attr);
            (a.unum_close)(nf);
            Some(v)
        }
    };
    let name = loc.bcp47.split('_').next()?;
    let primary = name.split('-').next()?;
    let curr_placement = || -> (u8, u8) {
        if let Some(placement) = locale_data::currency_order(name) {
            return placement;
        }
        // Wine tools/make_unicode prefers CLDR accounting patterns so that
        // US negative amounts use parentheses, as required by LOCALE_INEGCURR.
        unsafe {
            let mut st = 0i32;
            let nf = (a.unum_open)(icu::UNUM_CURRENCY_ACCOUNTING, std::ptr::null(), 0, cloc.as_ptr(), std::ptr::null_mut(), &mut st);
            if !nf.is_null() && st <= 0 {
                let pat = icu::call_u16_str(|b, cap, s| (a.unum_to_pattern)(nf, 0, b, cap, s));
                (a.unum_close)(nf);
                if let Some(p) = pat {
                    return parse_currency_pattern(&p);
                }
            }
        }
        parse_currency_pattern("¤#,##0.00")
    };
    let date_pat = |tstyle: i32, dstyle: i32, force4y: bool| -> Option<String> {
        unsafe {
            let mut st = 0i32;
            let df = (a.udat_open)(tstyle, dstyle, date_cloc.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0, &mut st);
            if df.is_null() || st > 0 {
                return None;
            }
            let raw = icu::call_u16_str(|b, cap, s| (a.udat_to_pattern)(df, 0, b, cap, s));
            (a.udat_close)(df);
            raw.map(|p| icu_pattern_to_win(&p, force4y))
        }
    };
    let best_pat = |skel: &str| best_calendar_pattern(&date_cloc, skel);
    let date_sym = |sym_type: i32, idx: i32| -> Option<String> {
        unsafe {
            let mut st = 0i32;
            let df = (a.udat_open)(icu::UDAT_NONE, icu::UDAT_SHORT, date_cloc.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0, &mut st);
            if df.is_null() || st > 0 {
                return None;
            }
            let r = icu::call_u16_str(|b, cap, s| (a.udat_get_symbols)(df, sym_type, idx, b, cap, s));
            (a.udat_close)(df);
            r
        }
    };
    let lang = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_language)(cloc.as_ptr(), b, cap, s)) }.unwrap_or_default();
    let country = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_country)(cloc.as_ptr(), b, cap, s)) }.unwrap_or_default();
    let script = unsafe { icu::call_ascii_str(|b, cap, s| (a.uloc_get_script)(cloc.as_ptr(), b, cap, s)) }.unwrap_or_default();

    let s: String = match t {
        0x02 | 0x72 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_name)(cloc.as_ptr(), en_us.as_ptr(), b, cap, s))
                .unwrap_or_else(|| loc.bcp47.clone())
        },
        0x03 | 0x67 | 0x7a => {
            // Windows uses distinct language IDs for Dari and Quechua
            // and uses Kurdish for ICU's Central Kurdish data locale.
            let iso3 = match primary {
                "ku" => "kur",
                "prs" | "quz" => primary,
                _ => unsafe {
                    let p = (a.uloc_get_iso3_language)(cloc.as_ptr());
                    if p.is_null() { return None; }
                    CStr::from_ptr(p).to_str().ok()?
                },
            };
            match t {
                0x03 => locale_data::abbreviated_language(loc.lcid, iso3),
                0x7a => locale_data::open_type_language(&loc.bcp47, iso3),
                _ => iso3.into(),
            }
        }
        0x04 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_language)(cloc.as_ptr(), cloc.as_ptr(), b, cap, s))
                .unwrap_or_else(|| lang.clone())
        },
        0x05 | 0x0A => geo_by_iso2(&country).map(|g| g.dialing).filter(|&n| n != 0).unwrap_or(1).to_string(),
        0x06 | 0x1002 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_country)(cloc.as_ptr(), en_us.as_ptr(), b, cap, s))
                .unwrap_or_default()
        },
        0x07 | 0x68 if country.len() == 3 => country, // UN M.49 region
        0x07 | 0x68 if matches!(country.as_str(), "EA" | "IC") => String::new(),
        0x07 | 0x68 => unsafe {
            let p = (a.uloc_get_iso3_country)(cloc.as_ptr());
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().to_ascii_uppercase() }
        },
        0x08 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_country)(cloc.as_ptr(), cloc.as_ptr(), b, cap, s))
                .unwrap_or_default()
        },
        0x0C => locale_data::list_separator(name).into(),
        // Wine 12's CLDR data classifies these additional territories
        // under the US measurement system.
        0x0D if matches!(country.as_str(), "BS" | "BZ" | "KY" | "PR" | "PW") => "1".into(),
        0x0D => unsafe {
            let mut st = 0i32;
            let ms = (a.ulocdata_get_measurement_system)(cloc.as_ptr(), &mut st);
            if st <= 0 && ms == icu::UMS_US { "1".into() } else { "0".into() }
        },
        0x0E | 0x16 => {
            if t == 0x16 && name == "fr-CH" {
                ".".into()
            } else if let Some((decimal, _)) = locale_data::separators(name) {
                decimal.into()
            } else {
                num_sym(icu::UNUM_DECIMAL, icu::UNUM_DECIMAL_SEPARATOR_SYMBOL)?
            }
        },
        0x0F | 0x17 => {
            if t == 0x17 && name == "de-AT" {
                ".".into()
            } else if let Some((_, group)) = locale_data::separators(name) {
                group.into()
            } else {
                num_sym(icu::UNUM_DECIMAL, icu::UNUM_GROUPING_SEPARATOR_SYMBOL)?
                    .replace('\u{202f}', "\u{00a0}")
            }
        },
        0x10 | 0x18 => {
            let style = if t == 0x18 { icu::UNUM_CURRENCY } else { icu::UNUM_DECIMAL };
            let g1 = num_attr(style, icu::UNUM_GROUPING_SIZE).unwrap_or(3).max(0);
            let g2 = num_attr(style, icu::UNUM_SECONDARY_GROUPING_SIZE).unwrap_or(0).max(0);
            if g1 == 0 {
                "0".into()
            } else if g2 > 0 && g2 != g1 {
                format!("{g1};{g2};0")
            } else {
                format!("{g1};0")
            }
        }
        0x11 => if primary == "nqo" { "3" } else { "2" }.into(),
        0x12 => "1".into(),
        0x13 => locale_data::native_digits(name),
        0x14 => locale_data::currency_symbol(name, &country).map(str::to_owned)
            .or_else(|| num_sym(icu::UNUM_CURRENCY, icu::UNUM_CURRENCY_SYMBOL))?,
        0x15 => match country.as_str() {
            "001" | "150" | "419" => "XDR".into(),
            "029" => "XCD".into(),
            "VE" => "VES".into(),
            _ => num_sym(icu::UNUM_CURRENCY, icu::UNUM_INTL_CURRENCY_SYMBOL)?,
        },
        0x19 | 0x1A if matches!(country.as_str(), "PK" | "RS") => "2".into(),
        0x19 | 0x1A => num_attr(icu::UNUM_CURRENCY, icu::UNUM_MAX_FRACTION_DIGITS).unwrap_or(2).max(0).to_string(),
        0x1B => curr_placement().0.to_string(),
        0x1C => curr_placement().1.to_string(),
        0x1D | 0x21 | 0x24 | 0x26 | 0x27 => {
            let p = date_pat(icu::UDAT_NONE, icu::UDAT_SHORT, true).unwrap_or_else(|| "M/d/yyyy".into());
            settings::from_picture(t, &p)?
        }
        0x1E | 0x23 | 0x25 | 0x1005 => {
            let p = date_pat(icu::UDAT_MEDIUM, icu::UDAT_NONE, false).unwrap_or_else(|| "h:mm:ss tt".into());
            settings::from_picture(t, &p)?
        }
        0x1F => date_pat(icu::UDAT_NONE, icu::UDAT_SHORT, true).unwrap_or_else(|| "M/d/yyyy".into()),
        0x20 => date_pat(icu::UDAT_NONE, icu::UDAT_FULL, true).unwrap_or_else(|| "dddd, MMMM d, yyyy".into()),
        0x22 => {
            let p = date_pat(icu::UDAT_NONE, icu::UDAT_FULL, true).unwrap_or_else(|| "dddd, MMMM d, yyyy".into());
            settings::from_picture(t, &p)?
        }
        0x28 => date_sym(icu::UDAT_AM_PMS, 0).unwrap_or_else(|| "AM".into()),
        0x29 => date_sym(icu::UDAT_AM_PMS, 1).unwrap_or_else(|| "PM".into()),
        0x2A..=0x30 => {
            let win_d = (t - 0x2A) as i32; // 0=Mon..6=Sun
            let icu_d = ((win_d + 1) % 7) + 1; // 2=Mon..7=Sat, 1=Sun
            date_sym(icu::UDAT_WEEKDAYS, icu_d).unwrap_or_default()
        }
        0x31..=0x37 => {
            let win_d = (t - 0x31) as i32;
            let icu_d = ((win_d + 1) % 7) + 1;
            date_sym(icu::UDAT_SHORT_WEEKDAYS, icu_d).unwrap_or_default()
        }
        0x38..=0x4F => {
            let short = t >= 0x44;
            let genitive = lctype & LOCALE_RETURN_GENITIVE_NAMES != 0;
            let idx = (t - if short { 0x44 } else { 0x38 }) as i32;
            let ordinary = if short { icu::UDAT_SHORT_MONTHS } else { icu::UDAT_MONTHS };
            let standalone = if short { icu::UDAT_STANDALONE_SHORT_MONTHS } else { icu::UDAT_STANDALONE_MONTHS };
            date_sym(if genitive { ordinary } else { standalone }, idx)
                .filter(|s| !s.is_empty()).or_else(|| date_sym(ordinary, idx)).unwrap_or_default()
        }
        0x50 => String::new(),
        0x51 => "-".into(),
        0x52..=0x57 => {
            let (positive, negative) = curr_placement();
            let order = if matches!(t, 0x54 | 0x55) { positive } else { negative };
            settings::from_currency(t, order as usize)?
        }
        0x5A => country,
        0x5B if country == "SJ" => "125".into(),
        0x5B => geo_by_iso2(&country).map_or(0, |g| g.geoid).to_string(),
        0x5D => "HH:mm:ss".into(),
        // The guest has the US keyboard installed independently of
        // the queried language. Wine locale.nls uses the same default.
        0x5E => "0409:00000409".into(),
        0x60..=0x66 => {
            let win_d = (t - 0x60) as i32;
            let icu_d = ((win_d + 1) % 7) + 1;
            date_sym(icu::UDAT_SHORTER_WEEKDAYS, icu_d)
                .or_else(|| date_sym(icu::UDAT_SHORT_WEEKDAYS, icu_d))
                .unwrap_or_default()
        }
        0x69 => num_sym(icu::UNUM_DECIMAL, icu::UNUM_NAN_SYMBOL).unwrap_or_else(|| "NaN".into()),
        0x6A => num_sym(icu::UNUM_DECIMAL, icu::UNUM_INFINITY_SYMBOL).unwrap_or_else(|| "Infinity".into()),
        0x6B => {
            let neg = num_sym(icu::UNUM_DECIMAL, icu::UNUM_MINUS_SIGN_SYMBOL).unwrap_or_else(|| "-".into());
            let inf = num_sym(icu::UNUM_DECIMAL, icu::UNUM_INFINITY_SYMBOL).unwrap_or_else(|| "Infinity".into());
            format!("{neg}{inf}")
        }
        0x6C => locale_data::scripts(name).map(str::to_owned)
            .unwrap_or_else(|| format!("{};", infer_script(&lang, &country, &script))),
        0x6F | 0x1001 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_language)(cloc.as_ptr(), en_us.as_ptr(), b, cap, s))
                .unwrap_or_else(|| lang.clone())
        },
        0x70 if matches!(primary, "ja" | "ko" | "zh") => "2".into(),
        0x70 if name.starts_with("mn-Mong") => "3".into(),
        0x70 if primary == "ku" => "1".into(),
        0x70 => unsafe {
            let mut st = 0i32;
            let orient = (a.uloc_get_char_orientation)(cloc.as_ptr(), &mut st);
            if st <= 0 && orient == icu::ULOC_LAYOUT_RTL { "1".into() } else { "0".into() }
        },
        0x73 => unsafe {
            icu::call_u16_str(|b, cap, s| (a.uloc_get_display_name)(cloc.as_ptr(), cloc.as_ptr(), b, cap, s))
                .unwrap_or_else(|| loc.bcp47.clone())
        },
        0x74 | 0x75 if matches!(primary, "blo" | "co" | "sma" | "smj" | "sms") => "0".into(),
        0x74 | 0x75 if primary == "ku" || matches!(name, "en-CZ" | "en-FR" | "en-LT" | "en-SK") => "1".into(),
        0x74 | 0x75 => unsafe {
            // Wine tools/make_unicode parse_percent_format uses the
            // positive CLDR picture for both NLS percent-order fields.
            let mut status = 0;
            let fmt = (a.unum_open)(icu::UNUM_PERCENT, std::ptr::null(), 0, cloc.as_ptr(), std::ptr::null_mut(), &mut status);
            if fmt.is_null() {
                return None;
            }
            let pat = icu::call_u16_str(|b, cap, s| (a.unum_to_pattern)(fmt, 0, b, cap, s));
            (a.unum_close)(fmt);
            let pat = pat?;
            let (left, right) = pat.split_once('%')?;
            let order = if left.contains('0') {
                u8::from(left.ends_with('0'))
            } else if right.starts_with('#') {
                2
            } else if t == 0x74 {
                7
            } else {
                3
            };
            order.to_string()
        },
        0x76 => num_sym(icu::UNUM_DECIMAL, icu::UNUM_PERCENT_SYMBOL).unwrap_or_else(|| "%".into()),
        0x77 => num_sym(icu::UNUM_DECIMAL, icu::UNUM_PERMILL_SYMBOL).unwrap_or_else(|| "\u{2030}".into()),
        0x78 => best_pat("MMMMd").unwrap_or_else(|| "MMMM d".into()),
        0x79 => date_pat(icu::UDAT_SHORT, icu::UDAT_NONE, false).unwrap_or_else(|| "h:mm tt".into()),
        0x7C => best_pat("yMMMMd").unwrap_or_else(|| "MMMM d, yyyy".into()),
        0x7E => date_sym(icu::UDAT_AM_PMS, 0).and_then(|s| s.chars().next()).map(|c| c.to_string()).unwrap_or_else(|| "A".into()),
        0x7F => date_sym(icu::UDAT_AM_PMS, 1).and_then(|s| s.chars().next()).map(|c| c.to_string()).unwrap_or_else(|| "P".into()),
        0x1003 => date_pat(icu::UDAT_MEDIUM, icu::UDAT_NONE, false).unwrap_or_else(|| "h:mm:ss tt".into()),
        0x1006 => best_pat("yMMMM").unwrap_or_else(|| "MMMM yyyy".into()),
        0x1007 => unsafe {
            // LOCALE_SENGCURRNAME
            let mut st = 0i32;
            let mut code = [0u16; 8];
            let cn = (a.ucurr_for_locale)(cloc.as_ptr(), code.as_mut_ptr(), 8, &mut st);
            if st <= 0 && cn > 0 {
                let mut is_choice = 0i8;
                let mut len = 0i32;
                st = 0;
                let p = (a.ucurr_get_name)(code.as_ptr(), en_us.as_ptr(), 1, &mut is_choice, &mut len, &mut st);
                if !p.is_null() && st <= 0 && len > 0 {
                    String::from_utf16_lossy(std::slice::from_raw_parts(p, len as usize))
                } else {
                    num_sym(icu::UNUM_CURRENCY, icu::UNUM_INTL_CURRENCY_SYMBOL).unwrap_or_default()
                }
            } else {
                String::new()
            }
        },
        0x1008 => unsafe {
            // LOCALE_SNATIVECURRNAME
            let mut st = 0i32;
            let mut code = [0u16; 8];
            let cn = (a.ucurr_for_locale)(cloc.as_ptr(), code.as_mut_ptr(), 8, &mut st);
            if st <= 0 && cn > 0 {
                let mut is_choice = 0i8;
                let mut len = 0i32;
                st = 0;
                let p = (a.ucurr_get_name)(code.as_ptr(), cloc.as_ptr(), 1, &mut is_choice, &mut len, &mut st);
                if !p.is_null() && st <= 0 && len > 0 {
                    String::from_utf16_lossy(std::slice::from_raw_parts(p, len as usize))
                } else {
                    num_sym(icu::UNUM_CURRENCY, icu::UNUM_CURRENCY_SYMBOL).unwrap_or_default()
                }
            } else {
                String::new()
            }
        },
        0x1009 => "1".into(), // LOCALE_ICALENDARTYPE (1 = Gregorian)
        // CLDR US-Letter territories in Wine tools/make_unicode.
        0x100A => if matches!(country.as_str(), "BZ" | "CA" | "CL" | "CO" | "CR" | "GT" | "MX" | "NI" | "PA" | "PH" | "PR" | "SV" | "US" | "VE") {
            "1".into() // LOCALE_IPAPERSIZE, DMPAPER_LETTER
        } else {
            "9".into() // DMPAPER_A4
        },
        0x100B => "0".into(), // no optional calendar installed
        0x100C | 0x100D if country == "CN" => "0".into(),
        0x100D if country == "SI" => "0".into(),
        0x100C if matches!(country.as_str(), "DZ" | "JO") => "5".into(),
        0x100C | 0x100D => unsafe {
            let mut st = 0i32;
            let cal = (a.ucal_open)(std::ptr::null(), 0, cloc.as_ptr(), 0, &mut st);
            if cal.is_null() || st > 0 {
                return None;
            }
            let attr = if t == 0x100c { icu::UCAL_FIRST_DAY_OF_WEEK } else { icu::UCAL_MINIMAL_DAYS_IN_FIRST_WEEK };
            let value = (a.ucal_get_attribute)(cal, attr);
            (a.ucal_close)(cal);
            match (t, value) {
                (0x100c, 1..=7) => ((value + 5) % 7).to_string(), // ICU Sun=1, Windows Mon=0
                (0x100d, 1) => "0".into(),
                (0x100d, 4) => "2".into(),
                (0x100d, 7) => "1".into(),
                _ => return None,
            }
        },
        0x100E | 0x100F => String::new(), // no 13th Gregorian month
        0x1010 => match name {
            "fa" | "fa-IR" | "nqo" | "nqo-GN" | "prs" | "prs-AF" | "sd" | "sd-Arab" | "sd-Arab-PK" => "3",
            "hr" | "hr-HR" | "km" | "km-KH" | "pa-Arab" | "pa-Arab-PK" => "2",
            _ => "1",
        }.into(),
        0x1014 => {
            // Wine tools/make_unicode selects contextual substitution
            // if the native zero falls in the Arabic Unicode block.
            let zero = locale_data::native_digits(name).chars().next()?;
            u8::from(!matches!(zero, '\u{0600}'..='\u{06ff}')).to_string()
        }
        0x1015..=0x1018 => String::new(),
        _ => return None,
    };
    Some(s)
}

/// en-US / invariant static locale data fallback.
pub fn locale_info(lctype: u32, invariant: bool) -> Option<Cow<'static, str>> {
    locale_info_en_or_inv(lctype, invariant)
}

fn locale_info_en_or_inv(lctype: u32, invariant: bool) -> Option<Cow<'static, str>> {
    use std::borrow::Cow::Borrowed as B;
    const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let t = lctype & 0x0FFF_FFFF & !0x0800_0000;
    Some(match t {
        0x01 => B(if invariant { "007f" } else { "0409" }),
        0x09 => B("0409"),
        0x02 | 0x72 => B(if invariant { "Invariant Language (Invariant Country)" } else { "English (United States)" }),
        0x03 => B(if invariant { "IVL" } else { "ENU" }),
        0x04 | 0x6F | 0x1001 => B(if invariant { "Invariant Language" } else { "English" }),
        0x05 | 0x0A => B("1"),
        0x06 | 0x08 | 0x1002 => B(if invariant { "Invariant Country" } else { "United States" }),
        0x07 | 0x68 => B(if invariant { "" } else { "USA" }),
        0x0B => B("437"),
        0x0C => B(","),
        0x0D => B(if invariant { "0" } else { "1" }),
        0x0E | 0x16 => B("."),
        0x0F | 0x17 => B(","),
        0x10 | 0x18 => B("3;0"),
        0x11 | 0x19 | 0x1A => B("2"),
        0x12 => B("1"),
        0x13 => B("0123456789"),
        0x14 => B(if invariant { "\u{a4}" } else { "$" }),
        0x15 => B(if invariant { "XDR" } else { "USD" }),
        0x1B | 0x1C => B("0"),
        0x1D => B("/"),
        0x1E => B(":"),
        0x1F => B(if invariant { "MM/dd/yyyy" } else { "M/d/yyyy" }),
        0x20 => B(if invariant { "dddd, dd MMMM yyyy" } else { "dddd, MMMM d, yyyy" }),
        0x21 => B("0"),
        0x22 | 0x23 | 0x25..=0x27 => B(if invariant { "1" } else { "0" }),
        0x24 => B("1"),
        0x28 => B("AM"),
        0x29 => B("PM"),
        0x2A..=0x30 => B(DAYS[(t - 0x2A) as usize]),
        0x31..=0x37 => B(&DAYS[(t - 0x31) as usize][..3]),
        0x38..=0x43 => B(MONTHS[(t - 0x38) as usize]),
        0x44..=0x4F => B(&MONTHS[(t - 0x44) as usize][..3]),
        0x50 => B(if invariant { "+" } else { "" }),
        0x51 => B("-"),
        0x52 => B("3"),
        0x53 => B("0"),
        0x54 | 0x56 => B("1"),
        0x55 | 0x57 => B("0"),
        0x59 => B(if invariant { "iv" } else { "en" }),
        0x5A => B(if invariant { "IV" } else { "US" }),
        0x5B => B("244"),
        0x5C | 0x6E | 0x7B => B(if invariant { "" } else { LOCALE_NAME }),
        0x7A => B(if invariant { "dflt" } else { "ENG " }),
        0x5D => B("HH:mm:ss"),
        0x5E => B("0409:00000409"),
        0x60..=0x66 => B(&DAYS[(t - 0x60) as usize][..2]),
        0x67 => B(if invariant { "ivl" } else { "eng" }),
        0x69 => B("NaN"),
        0x6A => B("Infinity"),
        0x6B => B("-Infinity"),
        0x6C => B("Latn;"),
        0x6D => B(if invariant { "" } else { "en" }),
        0x70 | 0x71 => B("0"),
        0x73 => B(if invariant { "Invariant Language (Invariant Country)" } else { "English (United States)" }),
        0x74 | 0x75 => B(if invariant { "0" } else { "1" }),
        0x76 => B("%"),
        0x77 => B("\u{2030}"),
        0x78 => B("MMMM d"),
        0x79 => B(if invariant { "HH:mm" } else { "h:mm tt" }),
        0x7C => B("MMMM d, yyyy"),
        0x7E => B("A"),
        0x7F => B("P"),
        0x1003 => B(if invariant { "HH:mm:ss" } else { "h:mm:ss tt" }),
        0x1004 => B("1252"),
        0x1005 => B("0"),
        0x1006 => B(if invariant { "yyyy MMMM" } else { "MMMM yyyy" }),
        0x1007 => B(if invariant { "International Monetary Fund" } else { "US Dollar" }),
        0x1008 => B(if invariant { "International Monetary Fund" } else { "US Dollar" }),
        0x1009 => B("1"),
        0x100A => B(if invariant { "9" } else { "1" }),
        0x100B => B("0"),
        0x100C => B("6"),
        0x100D => B("0"),
        0x100E | 0x100F => B(""),
        0x1013 => B(if invariant { "Maths Alphanumerics" } else { "Default" }),
        0x1010 | 0x1014 => B("1"),
        0x1011 => B("10000"),
        0x1012 => B("037"),
        0x1015..=0x1018 => B(""),
        _ => return None,
    })
}

const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
const LOCALE_RETURN_GENITIVE_NAMES: u32 = 0x1000_0000;
const LOCALE_FONTSIGNATURE: u32 = 0x0058;

pub(crate) unsafe fn get_locale_info_resolved(loc: &ResolvedLocale, lctype: u32, out: *mut u16, cap: i32) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let base_type = lctype & 0x0FFF_FFFF & !0x0800_0000;
    if lctype & LOCALE_RETURN_NUMBER != 0 && !matches!(
        base_type, 0x01 | 0x05 | 0x09..=0x0b | 0x0d | 0x11 | 0x12 | 0x19..=0x1c | 0x21..=0x27
        | 0x52..=0x57 | 0x5b | 0x70 | 0x71 | 0x74 | 0x75 | 0x1004 | 0x1005 | 0x1009..=0x100d
        | 0x1010..=0x1012 | 0x1014
    ) {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    if base_type == LOCALE_FONTSIGNATURE {
        // LOCALESIGNATURE is 16 WCHARs (32 bytes): lsUsb[4], lsCsbDefault[2], lsCsbSupported[2].
        let Some(sig) = build_locale_signature(loc) else {
            set_err(err::ERROR_INVALID_FLAGS);
            return 0;
        };
        if cap == 0 {
            return 16;
        }
        if cap < 16 {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        std::ptr::copy_nonoverlapping(sig.as_ptr() as *const u8, out as *mut u8, 32);
        return 16;
    }
    let Some(v) = locale_info_for(loc, lctype) else {
        // Documented Windows behavior: invalid/unknown LCTYPE returns 0 with ERROR_INVALID_FLAGS.
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    };
    if (lctype & LOCALE_RETURN_NUMBER) != 0 {
        let radix = if matches!(base_type, 0x01 | 0x09) { 16 } else { 10 };
        let Ok(n) = u32::from_str_radix(&v, radix) else {
            set_err(err::ERROR_INVALID_FLAGS);
            return 0;
        };
        if cap == 0 {
            return 2;
        }
        if cap < 2 {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        (out as *mut u32).write_unaligned(n);
        return 2;
    }
    let w = to_wide_z(&v);
    if cap == 0 {
        return w.len() as i32;
    }
    if w.len() > cap as usize {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, out as *mut u8, w.len() * 2);
    w.len() as i32
}

/// `Some(invariant?)` for locale names we serve.
pub unsafe fn locale_name_supported(name: LPCWSTR) -> Option<bool> {
    resolve_locale_name_w(name).map(|l| l.invariant)
}

mod settings;

// SetLocaleInfo writes current-user settings even when the supplied LCID
// differs. The A entry point uses it to select the input encoding.
pub unsafe extern "win64" fn SetLocaleInfoW(_lcid: u32, lctype: u32, value: LPCWSTR) -> BOOL {
    settings::wide(lctype, value)
}

pub unsafe extern "win64" fn SetLocaleInfoA(lcid: u32, lctype: u32, value: LPCSTR) -> BOOL {
    settings::ansi(lcid, lctype, value)
}

pub unsafe extern "win64" fn InvalidateNLSCache() -> BOOL {
    settings::invalidate();
    TRUE
}

pub unsafe extern "win64" fn GetLocaleInfoW(lcid: u32, lctype: u32, out: *mut u16, cap: i32) -> i32 {
    let Some(loc) = locale_names::specific_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    get_locale_info_resolved(&loc, lctype, out, cap)
}

pub unsafe extern "win64" fn GetLocaleInfoEx(name: LPCWSTR, lctype: u32, out: *mut u16, cap: i32) -> i32 {
    let Some(loc) = resolve_locale_name_w(name) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    get_locale_info_resolved(&loc, lctype, out, cap)
}

const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;

// kernelbase/locale.c's get_lcid_codepage gives the configured ACP
// precedence for the actual system LCID. The distinct kernel32/locale.c
// helper used by number/currency output always reads the locale profile.
fn lcid_code_page(lcid: u32) -> u32 {
    if lcid == LCID_EN_US {
        ACP
    } else {
        locale_names::specific_by_id(lcid).map_or(ACP, |loc| locale_ansi_code_page(&loc, 0))
    }
}

fn locale_ansi_code_page(loc: &ResolvedLocale, flags: u32) -> u32 {
    if flags & LOCALE_USE_CP_ACP != 0 {
        return ACP;
    }
    let ansi = locale_data::code_pages(&loc.bcp47)[0];
    if ansi != 0 && valid_cp(ansi) { ansi } else { ACP }
}

pub unsafe extern "win64" fn GetLocaleInfoA(lcid: u32, lctype: u32, out: *mut u8, cap: i32) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if lctype & 0xffff == 0x79 || lctype & LOCALE_RETURN_GENITIVE_NAMES != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let Some(loc) = locale_names::specific_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if lctype & LOCALE_RETURN_NUMBER != 0 || lctype & 0xffff == LOCALE_FONTSIGNATURE {
        let mut tmp = [0u16; 16];
        let bytes = get_locale_info_resolved(&loc, lctype, tmp.as_mut_ptr(), 16) * 2;
        if bytes == 0 || cap == 0 {
            return bytes;
        }
        if cap < bytes {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        std::ptr::copy_nonoverlapping(tmp.as_ptr().cast::<u8>(), out, bytes as usize);
        return bytes;
    }
    let Some(v) = locale_info_for(&loc, lctype) else {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    };
    let cp = locale_ansi_code_page(&loc, lctype);
    let wide = to_wide_z(&v);
    WideCharToMultiByte(cp, 0, wide.as_ptr(), wide.len() as i32, out, cap, std::ptr::null(), std::ptr::null_mut())
}

std::thread_local! {
    static THREAD_LOCALE: std::cell::Cell<u32> = const { std::cell::Cell::new(LCID_EN_US) };
}

pub unsafe extern "win64" fn GetUserDefaultLCID() -> u32 {
    crate::ntdll::language::default_locale(true)
}
pub unsafe extern "win64" fn GetSystemDefaultLCID() -> u32 {
    crate::ntdll::language::default_locale(false)
}
pub unsafe extern "win64" fn GetThreadLocale() -> u32 {
    THREAD_LOCALE.with(|c| c.get())
}
pub unsafe extern "win64" fn SetThreadLocale(l: u32) -> BOOL {
    if !matches!(l, 0 | LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT) && !locale_names::valid_id(l) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(loc) = resolve_lcid(l) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    THREAD_LOCALE.with(|c| c.set(loc.lcid));
    TRUE
}
pub unsafe extern "win64" fn GetUserDefaultLangID() -> u16 {
    crate::ntdll::language::default_locale(true) as u16
}
pub unsafe extern "win64" fn GetSystemDefaultLangID() -> u16 {
    crate::ntdll::language::default_locale(false) as u16
}
pub unsafe extern "win64" fn GetUserDefaultUILanguage() -> u16 {
    crate::ntdll::language::default_ui_language()
}
pub unsafe extern "win64" fn GetSystemDefaultUILanguage() -> u16 {
    crate::ntdll::language::default_locale(false) as u16
}
// Wine 12 kernelbase/locale.c projects the leading ID of the merged
// preference list. Keep this in sync with native resource selection.
pub unsafe extern "win64" fn GetThreadUILanguage() -> u16 {
    const ID_WITH_UI_FALLBACK: u32 = 4 | 0x10 | 0x20;
    let mut size = 0;
    let count = std::ptr::null_mut();
    if GetThreadPreferredUILanguages(ID_WITH_UI_FALLBACK, count, std::ptr::null_mut(), &mut size) == FALSE {
        return 0;
    }
    let mut languages = vec![0u16; size as usize];
    if GetThreadPreferredUILanguages(ID_WITH_UI_FALLBACK, count, languages.as_mut_ptr(), &mut size) == FALSE {
        return 0;
    }
    let first = languages.split(|&c| c == 0).next().unwrap_or_default();
    u16::from_str_radix(&String::from_utf16_lossy(first), 16).unwrap_or_default()
}

pub unsafe extern "win64" fn SetThreadUILanguage(language: u16) -> u16 {
    if language == 0 {
        return GetThreadUILanguage();
    }
    let id = match u32::from(language) {
        LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT | LOCALE_CUSTOM_DEFAULT | 0x1000 | 0x1400 => {
            ConvertDefaultLocale(language.into())
        }
        id => id,
    };
    if !locale_names::valid_id(id) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(locale) = locale_names::specific_by_id(id) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let mut list = to_wide_z(&locale.bcp47);
    list.push(0);
    if SetThreadPreferredUILanguages(8, list.as_ptr(), std::ptr::null_mut()) == FALSE {
        return 0;
    }
    id as u16
}

unsafe fn put_name(out: *mut u16, cap: i32, s: &str) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let w = to_wide_z(s);
    if cap == 0 {
        return w.len() as i32;
    }
    if out.is_null() || (cap as usize) < w.len() {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, out as *mut u8, w.len() * 2);
    w.len() as i32
}

pub unsafe extern "win64" fn GetUserDefaultLocaleName(out: *mut u16, cap: i32) -> i32 {
    put_name(out, cap, LOCALE_NAME)
}
pub unsafe extern "win64" fn GetSystemDefaultLocaleName(out: *mut u16, cap: i32) -> i32 {
    put_name(out, cap, LOCALE_NAME)
}

const LOCALE_ALLOW_NEUTRAL_NAMES: u32 = 0x0800_0000;

pub unsafe extern "win64" fn LCIDToLocaleName(lcid: u32, out: *mut u16, cap: i32, flags: u32) -> i32 {
    if !matches!(lcid, 0 | LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT) && !locale_names::valid_id(lcid) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let id = if flags & LOCALE_ALLOW_NEUTRAL_NAMES != 0 {
        if lcid == 0x09 {
            return put_name(out, cap, "en");
        }
        lcid
    } else if let Some(name) = locale_data::specific_name(lcid) {
        return put_name(out, cap, name);
    } else {
        locale_data::specific_lcid(lcid)
    };
    match resolve_lcid(id) {
        Some(loc) => put_name(out, cap, &loc.bcp47),
        None => {
            set_err(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn LocaleNameToLCID(name: LPCWSTR, flags: u32) -> u32 {
    if name.is_null() {
        return GetUserDefaultLCID();
    }
    let name = from_wide(name);
    if name.eq_ignore_ascii_case("!x-sys-default-locale") {
        return GetSystemDefaultLCID();
    }
    match locale_names::id_for_name(&name, flags & LOCALE_ALLOW_NEUTRAL_NAMES != 0) {
        Some(id) => id,
        None => {
            set_err(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn ResolveLocaleName(name: LPCWSTR, out: *mut u16, cap: i32) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let resolved = if name.is_null() { Some(LOCALE_NAME) } else { locale_names::resolve(&from_wide(name)) };
    let Some(tag) = resolved else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    // Unlike LCIDToLocaleName, this routine writes a terminated prefix
    // when the output buffer is short.
    if cap > 0 && write_wide_trunc(tag, out, cap as usize).0 {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    (tag.len() + 1) as i32
}

pub unsafe extern "win64" fn IsValidLocale(lcid: u32, _flags: u32) -> BOOL {
    locale_names::valid_id(lcid) as BOOL
}
pub unsafe extern "win64" fn IsValidLocaleName(name: LPCWSTR) -> BOOL {
    (!name.is_null() && locale_names::by_name(&from_wide(name)).is_some()) as BOOL
}

// The kernel32 and kernelbase NLS entry points share the callback bridges in
// enumerate. Keep the public declarations here for the kernel32 export scan.
pub mod internal;
mod enumerate;
mod locale_data;
mod locale_names;
pub(crate) use enumerate::installed_ui_languages;

/// MLang's RFC1766 table uses the same Windows language group assignments
/// as EnumLanguageGroupLocalesA/W.
pub(crate) fn language_group_lcids() -> impl Iterator<Item = u32> {
    locale_data::LANGUAGE_GROUPS.iter().flat_map(|(_, ids)| ids.iter().copied())
}

pub unsafe extern "win64" fn ConvertDefaultLocale(lcid: u32) -> u32 {
    match lcid {
        0 | LOCALE_USER_DEFAULT | LOCALE_CUSTOM_DEFAULT | 0x1000 => GetUserDefaultLCID(),
        LOCALE_SYSTEM_DEFAULT => GetSystemDefaultLCID(),
        0x1400 => u32::from(GetUserDefaultUILanguage()),
        _ => locale_data::specific_lcid(lcid),
    }
}

// Wine 12.0-rc2 dlls/kernelbase/locale.c and kernelbase.spec expose
// these four common dispatchers only from kernelbase. Parameter widths
// follow the C LONG_PTR declarations for Win64 guest callbacks.
pub(crate) unsafe extern "win64" fn internal_enum_system_code_pages(callback: usize, flags: u32, unicode: BOOL) -> BOOL {
    enumerate::code_pages(callback, flags, unicode != FALSE)
}

pub(crate) unsafe extern "win64" fn internal_enum_ui_languages(
    callback: usize, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    enumerate::ui_languages(callback, flags, param, unicode != FALSE)
}

pub(crate) unsafe extern "win64" fn internal_enum_system_language_groups(
    callback: usize, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    enumerate::language_groups(callback, flags, param, unicode != FALSE)
}

pub(crate) unsafe extern "win64" fn internal_enum_language_group_locales(
    callback: usize, group: u32, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    enumerate::group_locales(callback, group, flags, param, unicode != FALSE)
}

pub unsafe extern "win64" fn EnumSystemCodePagesA(callback: usize, flags: u32) -> BOOL {
    internal_enum_system_code_pages(callback, flags, FALSE)
}

pub unsafe extern "win64" fn EnumSystemCodePagesW(callback: usize, flags: u32) -> BOOL {
    internal_enum_system_code_pages(callback, flags, TRUE)
}

pub unsafe extern "win64" fn EnumUILanguagesA(callback: usize, flags: u32, param: isize) -> BOOL {
    internal_enum_ui_languages(callback, flags, param, FALSE)
}

pub unsafe extern "win64" fn EnumUILanguagesW(callback: usize, flags: u32, param: isize) -> BOOL {
    internal_enum_ui_languages(callback, flags, param, TRUE)
}

pub unsafe extern "win64" fn IsValidLanguageGroup(group: u32, _flags: u32) -> BOOL {
    // NLS language groups are installed together in this runtime.
    (1..=locale_data::LANGUAGE_GROUPS.len() as u32).contains(&group) as BOOL
}

pub unsafe extern "win64" fn EnumSystemLanguageGroupsA(callback: usize, flags: u32, param: isize) -> BOOL {
    internal_enum_system_language_groups(callback, flags, param, FALSE)
}

pub unsafe extern "win64" fn EnumSystemLanguageGroupsW(callback: usize, flags: u32, param: isize) -> BOOL {
    internal_enum_system_language_groups(callback, flags, param, TRUE)
}

pub unsafe extern "win64" fn EnumLanguageGroupLocalesA(callback: usize, group: u32, flags: u32, param: isize) -> BOOL {
    internal_enum_language_group_locales(callback, group, flags, param, FALSE)
}

pub unsafe extern "win64" fn EnumLanguageGroupLocalesW(callback: usize, group: u32, flags: u32, param: isize) -> BOOL {
    internal_enum_language_group_locales(callback, group, flags, param, TRUE)
}

pub unsafe extern "win64" fn EnumDateFormatsA(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, false, enumerate::Format::Date)
}

pub unsafe extern "win64" fn EnumDateFormatsW(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, true, enumerate::Format::Date)
}

pub unsafe extern "win64" fn EnumDateFormatsExA(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, false, enumerate::Format::DateEx)
}

pub unsafe extern "win64" fn EnumDateFormatsExW(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, true, enumerate::Format::DateEx)
}

pub unsafe extern "win64" fn EnumDateFormatsExEx(callback: usize, name: LPCWSTR, flags: u32, param: isize) -> BOOL {
    enumerate::formats(callback, resolve_locale_name_w(name), flags, true, enumerate::Format::DateExEx(param))
}

pub unsafe extern "win64" fn EnumTimeFormatsA(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, false, enumerate::Format::Time)
}

pub unsafe extern "win64" fn EnumTimeFormatsW(callback: usize, lcid: u32, flags: u32) -> BOOL {
    enumerate::formats(callback, locale_names::specific_by_id(lcid), flags, true, enumerate::Format::Time)
}

pub unsafe extern "win64" fn EnumTimeFormatsEx(callback: usize, name: LPCWSTR, flags: u32, param: isize) -> BOOL {
    enumerate::formats(callback, resolve_locale_name_w(name), flags, true, enumerate::Format::TimeEx(param))
}

pub unsafe extern "win64" fn EnumCalendarInfoA(callback: usize, lcid: u32, cal: u32, ty: u32) -> BOOL {
    enumerate::calendars(callback, locale_names::specific_by_id(lcid), cal, ty, false, enumerate::Calendar::Basic)
}

pub unsafe extern "win64" fn EnumCalendarInfoW(callback: usize, lcid: u32, cal: u32, ty: u32) -> BOOL {
    enumerate::calendars(callback, locale_names::specific_by_id(lcid), cal, ty, true, enumerate::Calendar::Basic)
}

pub unsafe extern "win64" fn EnumCalendarInfoExA(callback: usize, lcid: u32, cal: u32, ty: u32) -> BOOL {
    enumerate::calendars(callback, locale_names::specific_by_id(lcid), cal, ty, false, enumerate::Calendar::Ex)
}

pub unsafe extern "win64" fn EnumCalendarInfoExW(callback: usize, lcid: u32, cal: u32, ty: u32) -> BOOL {
    enumerate::calendars(callback, locale_names::specific_by_id(lcid), cal, ty, true, enumerate::Calendar::Ex)
}

pub unsafe extern "win64" fn EnumCalendarInfoExEx(
    callback: usize, name: LPCWSTR, cal: u32, _reserved: LPCWSTR, ty: u32, param: isize,
) -> BOOL {
    enumerate::calendars(callback, resolve_locale_name_w(name), cal, ty, true, enumerate::Calendar::ExEx(param))
}

type LocaleEnumProcW = unsafe extern "win64" fn(*mut u16) -> BOOL;
type LocaleEnumProcEx = unsafe extern "win64" fn(*mut u16, u32, isize) -> BOOL;

pub unsafe extern "win64" fn EnumSystemLocalesW(f: Option<LocaleEnumProcW>, flags: u32) -> BOOL {
    enumerate::locales(f.map_or(0, |f| f as usize), flags, true, None)
}
pub unsafe extern "win64" fn EnumSystemLocalesA(f: Option<unsafe extern "win64" fn(*mut u8) -> BOOL>, flags: u32) -> BOOL {
    enumerate::locales(f.map_or(0, |f| f as usize), flags, false, None)
}
pub unsafe extern "win64" fn EnumSystemLocalesEx(f: Option<LocaleEnumProcEx>, flags: u32, param: isize, reserved: *mut c_void) -> BOOL {
    if !reserved.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    enumerate::locales(f.map_or(0, |f| f as usize), flags, true, Some(param))
}

// Native and Win32 callers share the same ordered, per-thread and per-process
// language lists. Wine 12.0-rc2 dlls/kernelbase/locale.c delegates these APIs
// through the same NTSTATUS conversion.
fn ui_languages_result(status: NTSTATUS) -> BOOL {
    if status == 0 {
        return TRUE;
    }
    set_err(unsafe { crate::ntdll::RtlNtStatusToDosError(status) });
    FALSE
}

pub unsafe extern "win64" fn GetUserPreferredUILanguages(flags: u32, num: *mut u32, buf: *mut u16, size: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlGetUserPreferredUILanguages(flags, 0, num, buf, size))
}
pub unsafe extern "win64" fn GetSystemPreferredUILanguages(flags: u32, num: *mut u32, buf: *mut u16, size: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlGetSystemPreferredUILanguages(flags, 0, num, buf, size))
}
pub unsafe extern "win64" fn GetThreadPreferredUILanguages(flags: u32, num: *mut u32, buf: *mut u16, size: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlGetThreadPreferredUILanguages(flags, num, buf, size))
}
pub unsafe extern "win64" fn GetProcessPreferredUILanguages(flags: u32, num: *mut u32, buf: *mut u16, size: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlGetProcessPreferredUILanguages(flags, num, buf, size))
}
pub unsafe extern "win64" fn SetProcessPreferredUILanguages(flags: u32, buf: LPCWSTR, num: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlSetProcessPreferredUILanguages(flags, buf, num))
}
pub unsafe extern "win64" fn SetThreadPreferredUILanguages(flags: u32, buf: LPCWSTR, num: *mut u32) -> BOOL {
    ui_languages_result(crate::ntdll::RtlSetThreadPreferredUILanguages(flags, buf, num))
}

// ---------------------------------------------------------------------------
// Geography in the guest NLS and registry namespaces
// ---------------------------------------------------------------------------

// Adapted from Wine 12.0-rc2 dlls/kernelbase/locale.c, LGPL-2.1-or-later.
// Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio César
// Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2002, 2019 Alexandre
// Julliard. Geographic data from nls/locale.nls, generated by tools/make_unicode
// (Copyright 2000 Alexandre Julliard, LGPL-2.1-or-later). Keep the runtime's
// existing coordinates where available. Wine's NLS file uses 0.000 for every
// latitude and longitude, so missing coordinates are explicitly unavailable.
struct GeoEntry {
    geoid: i32,
    class: u32,
    parent: i32,
    iso2: &'static str,
    iso3: &'static str,
    un_num: u16,
    dialing: u16,
    currency: &'static str,
    symbol: &'static str,
    lookup_name: &'static str,
    coordinates: Option<(&'static str, &'static str)>,
}

macro_rules! geo {
    ($id:literal, $class:literal, $parent:literal, $iso2:literal, $iso3:literal,
     $un:literal, $dial:literal, $code:literal, $symbol:literal, $name:literal, $coords:expr) => {
        GeoEntry {
            geoid: $id, class: $class, parent: $parent, iso2: $iso2, iso3: $iso3,
            un_num: $un, dialing: $dial, currency: $code, symbol: $symbol,
            lookup_name: $name, coordinates: $coords,
        }
    };
}

// Ordered by GEOID. The name index is distinct from ISO2, especially for
// historical locations and numeric region names. Only the world has two keys.
#[rustfmt::skip]
const GEO_TABLE: &[GeoEntry] = &[
    geo!(2, 16, 10039880, "AG", "ATG", 28, 1, "XCD", "$", "AG", Some(("17.078", "-61.807"))),
    geo!(3, 16, 47614, "AF", "AFG", 4, 93, "AFN", "؋", "AF", Some(("33.831", "66.026"))),
    geo!(4, 16, 42487, "DZ", "DZA", 12, 213, "DZD", "د.ج.‏", "DZ", Some(("28.163", "2.632"))),
    geo!(5, 16, 47611, "AZ", "AZE", 31, 994, "AZN", "₼", "AZ", Some(("40.288", "47.532"))),
    geo!(6, 16, 47610, "AL", "ALB", 8, 355, "ALL", "Lekë", "AL", Some(("41.145", "20.069"))),
    geo!(7, 16, 47611, "AM", "ARM", 51, 374, "AMD", "֏", "AM", Some(("40.289", "44.948"))),
    geo!(8, 16, 47610, "AD", "AND", 20, 376, "EUR", "€", "AD", Some(("42.541", "1.576"))),
    geo!(9, 16, 42484, "AO", "AGO", 24, 244, "AOA", "Kz", "AO", Some(("-12.296", "17.544"))),
    geo!(10, 16, 26286, "AS", "ASM", 16, 1, "USD", "$", "AS", Some(("-14.307", "-170.718"))),
    geo!(11, 16, 31396, "AR", "ARG", 32, 54, "ARS", "$", "AR", Some(("-35.376", "-65.167"))),
    geo!(12, 16, 10210825, "AU", "AUS", 36, 61, "AUD", "$", "AU", Some(("-25.730", "134.491"))),
    geo!(14, 16, 10210824, "AT", "AUT", 40, 43, "EUR", "€", "AT", Some(("47.588", "14.142"))),
    geo!(17, 16, 47611, "BH", "BHR", 48, 973, "BHD", "د.ب.‏", "BH", Some(("26.019", "50.562"))),
    geo!(18, 16, 10039880, "BB", "BRB", 52, 1, "BBD", "$", "BB", Some(("13.180", "-59.559"))),
    geo!(19, 16, 10039883, "BW", "BWA", 72, 267, "BWP", "P", "BW", Some(("-22.186", "23.814"))),
    geo!(20, 16, 23581, "BM", "BMU", 60, 1, "BMD", "$", "BM", Some(("32.313", "-64.756"))),
    geo!(21, 16, 10210824, "BE", "BEL", 56, 32, "EUR", "€", "BE", Some(("50.643", "4.664"))),
    geo!(22, 16, 10039880, "BS", "BHS", 44, 1, "BSD", "$", "BS", Some(("24.628", "-78.034"))),
    geo!(23, 16, 47614, "BD", "BGD", 50, 880, "BDT", "৳", "BD", Some(("23.845", "90.281"))),
    geo!(24, 16, 27082, "BZ", "BLZ", 84, 501, "BZD", "$", "BZ", Some(("17.219", "-88.703"))),
    geo!(25, 16, 47610, "BA", "BIH", 70, 387, "BAM", "KM", "BA", Some(("44.168", "17.787"))),
    geo!(26, 16, 31396, "BO", "BOL", 68, 591, "BOB", "Bs", "BO", Some(("-16.715", "-64.666"))),
    geo!(27, 16, 47599, "MM", "MMR", 104, 95, "MMK", "K", "MM", Some(("21.154", "96.506"))),
    geo!(28, 16, 42483, "BJ", "BEN", 204, 229, "XOF", "F CFA", "BJ", Some(("9.647", "2.339"))),
    geo!(29, 16, 47609, "BY", "BLR", 112, 375, "BYN", "Br", "BY", Some(("53.538", "28.046"))),
    geo!(30, 16, 20900, "SB", "SLB", 90, 677, "SBD", "$", "SB", None),
    geo!(32, 16, 31396, "BR", "BRA", 76, 55, "BRL", "R$", "BR", Some(("-10.773", "-53.090"))),
    geo!(34, 16, 47614, "BT", "BTN", 64, 975, "BTN", "Nu.", "BT", Some(("27.415", "90.429"))),
    geo!(35, 16, 47609, "BG", "BGR", 100, 359, "EUR", "€", "BG", Some(("42.761", "25.231"))),
    geo!(37, 16, 47599, "BN", "BRN", 96, 673, "BND", "$", "BN", Some(("4.525", "114.754"))),
    geo!(38, 16, 47603, "BI", "BDI", 108, 257, "BIF", "FBu", "BI", None),
    geo!(39, 16, 23581, "CA", "CAN", 124, 1, "CAD", "$", "CA", Some(("62.832", "-95.913"))),
    geo!(40, 16, 47599, "KH", "KHM", 116, 855, "KHR", "៛", "KH", Some(("12.714", "104.923"))),
    geo!(41, 16, 42484, "TD", "TCD", 148, 235, "XAF", "FCFA", "TD", None),
    geo!(42, 16, 47614, "LK", "LKA", 144, 94, "LKR", "රු.", "LK", Some(("7.612", "80.703"))),
    geo!(43, 16, 42484, "CG", "COG", 178, 242, "XAF", "FCFA", "CG", None),
    geo!(44, 16, 42484, "CD", "COD", 180, 243, "CDF", "FC", "CD", None),
    geo!(45, 16, 47600, "CN", "CHN", 156, 86, "CNY", "¥", "CN", Some(("36.553", "103.975"))),
    geo!(46, 16, 31396, "CL", "CHL", 152, 56, "CLP", "$", "CL", Some(("-37.743", "-71.364"))),
    geo!(49, 16, 42484, "CM", "CMR", 120, 237, "XAF", "FCFA", "CM", Some(("5.689", "12.724"))),
    geo!(50, 16, 47603, "KM", "COM", 174, 269, "KMF", "CF", "KM", None),
    geo!(51, 16, 31396, "CO", "COL", 170, 57, "COP", "$", "CO", Some(("3.900", "-73.077"))),
    geo!(54, 16, 27082, "CR", "CRI", 188, 506, "CRC", "₡", "CR", Some(("9.971", "-84.192"))),
    geo!(55, 16, 42484, "CF", "CAF", 140, 236, "XAF", "FCFA", "CF", None),
    geo!(56, 16, 10039880, "CU", "CUB", 192, 53, "CUP", "$", "CU", Some(("21.622", "-79.035"))),
    geo!(57, 16, 42483, "CV", "CPV", 132, 238, "CVE", "​", "CV", None),
    geo!(59, 16, 47611, "CY", "CYP", 196, 357, "EUR", "€", "CY", Some(("35.043", "33.219"))),
    geo!(61, 16, 10039882, "DK", "DNK", 208, 45, "DKK", "kr.", "DK", Some(("55.963", "10.046"))),
    geo!(62, 16, 47603, "DJ", "DJI", 262, 253, "DJF", "Fdj", "DJ", None),
    geo!(63, 16, 10039880, "DM", "DMA", 212, 1, "XCD", "$", "DM", None),
    geo!(65, 16, 10039880, "DO", "DOM", 214, 1, "DOP", "RD$", "DO", Some(("18.895", "-70.493"))),
    geo!(66, 16, 31396, "EC", "ECU", 218, 593, "USD", "$", "EC", Some(("-1.425", "-78.765"))),
    geo!(67, 16, 42487, "EG", "EGY", 818, 20, "EGP", "ج.م.‏", "EG", Some(("26.494", "29.871"))),
    geo!(68, 16, 10039882, "IE", "IRL", 372, 353, "EUR", "€", "IE", Some(("53.175", "-8.151"))),
    geo!(69, 16, 42484, "GQ", "GNQ", 226, 240, "XAF", "FCFA", "GQ", None),
    geo!(70, 16, 10039882, "EE", "EST", 233, 372, "EUR", "€", "EE", Some(("58.674", "25.542"))),
    geo!(71, 16, 47603, "ER", "ERI", 232, 291, "ERN", "Nfk", "ER", None),
    geo!(72, 16, 27082, "SV", "SLV", 222, 503, "USD", "$", "SV", Some(("13.736", "-88.867"))),
    geo!(73, 16, 47603, "ET", "ETH", 231, 251, "ETB", "Br", "ET", Some(("8.626", "39.637"))),
    geo!(75, 16, 47609, "CZ", "CZE", 203, 420, "CZK", "Kč", "CZ", Some(("49.742", "15.338"))),
    geo!(77, 16, 10039882, "FI", "FIN", 246, 358, "EUR", "€", "FI", Some(("64.504", "26.211"))),
    geo!(78, 16, 20900, "FJ", "FJI", 242, 679, "FJD", "$", "FJ", Some(("-17.819", "177.973"))),
    geo!(80, 16, 21206, "FM", "FSM", 583, 691, "USD", "US$", "FM", None),
    geo!(81, 16, 10039882, "FO", "FRO", 234, 298, "DKK", "kr", "FO", None),
    geo!(84, 16, 10210824, "FR", "FRA", 250, 33, "EUR", "€", "FR", Some(("46.564", "2.552"))),
    geo!(86, 16, 42483, "GM", "GMB", 270, 220, "GMD", "D", "GM", None),
    geo!(87, 16, 42484, "GA", "GAB", 266, 241, "XAF", "FCFA", "GA", None),
    geo!(88, 16, 47611, "GE", "GEO", 268, 995, "GEL", "₾", "GE", Some(("42.176", "43.517"))),
    geo!(89, 16, 42483, "GH", "GHA", 288, 233, "GHS", "GH₵", "GH", Some(("7.960", "-1.207"))),
    geo!(90, 16, 47610, "GI", "GIB", 292, 350, "GIP", "£", "GI", Some(("36.132", "-5.353"))),
    geo!(91, 16, 10039880, "GD", "GRD", 308, 1, "XCD", "$", "GD", None),
    geo!(93, 16, 23581, "GL", "GRL", 304, 299, "DKK", "kr.", "GL", Some(("74.710", "-41.391"))),
    geo!(94, 16, 10210824, "DE", "DEU", 276, 49, "EUR", "€", "DE", Some(("51.106", "10.381"))),
    geo!(98, 16, 47610, "GR", "GRC", 300, 30, "EUR", "€", "GR", Some(("39.075", "22.955"))),
    geo!(99, 16, 27082, "GT", "GTM", 320, 502, "GTQ", "Q", "GT", Some(("15.695", "-90.359"))),
    geo!(100, 16, 42483, "GN", "GIN", 324, 224, "GNF", "FG", "GN", None),
    geo!(101, 16, 31396, "GY", "GUY", 328, 592, "GYD", "$", "GY", None),
    geo!(103, 16, 10039880, "HT", "HTI", 332, 509, "HTG", "G", "HT", Some(("18.935", "-72.685"))),
    geo!(104, 16, 47600, "HK", "HKG", 344, 852, "HKD", "HK$", "HK", Some(("22.352", "114.139"))),
    geo!(106, 16, 27082, "HN", "HND", 340, 504, "HNL", "L", "HN", Some(("14.819", "-86.615"))),
    geo!(108, 16, 47610, "HR", "HRV", 191, 385, "EUR", "€", "HR", Some(("45.075", "16.405"))),
    geo!(109, 16, 47609, "HU", "HUN", 348, 36, "HUF", "Ft", "HU", Some(("47.161", "19.395"))),
    geo!(110, 16, 10039882, "IS", "ISL", 352, 354, "ISK", "kr.", "IS", Some(("64.997", "-18.570"))),
    geo!(111, 16, 47599, "ID", "IDN", 360, 62, "IDR", "Rp", "ID", Some(("-2.222", "117.240"))),
    geo!(113, 16, 47614, "IN", "IND", 356, 91, "INR", "₹", "IN", Some(("22.758", "79.566"))),
    geo!(114, 16, 47603, "IO", "IOT", 86, 246, "USD", "US$", "IO", None),
    geo!(116, 16, 47614, "IR", "IRN", 364, 98, "IRR", "ریال", "IR", Some(("32.565", "54.274"))),
    geo!(117, 16, 47611, "IL", "ISR", 376, 972, "ILS", "₪", "IL", Some(("31.448", "35.060"))),
    geo!(118, 16, 47610, "IT", "ITA", 380, 39, "EUR", "€", "IT", Some(("42.791", "12.078"))),
    geo!(119, 16, 42483, "CI", "CIV", 384, 225, "XOF", "F CFA", "CI", None),
    geo!(121, 16, 47611, "IQ", "IRQ", 368, 964, "IQD", "د.ع.‏", "IQ", Some(("33.048", "43.772"))),
    geo!(122, 16, 47600, "JP", "JPN", 392, 81, "JPY", "¥", "JP", Some(("37.549", "137.968"))),
    geo!(124, 16, 10039880, "JM", "JAM", 388, 1, "JMD", "$", "JM", Some(("18.151", "-77.319"))),
    geo!(125, 16, 10039882, "SJ", "SJM", 744, 47, "NOK", "kr", "", None),
    geo!(126, 16, 47611, "JO", "JOR", 400, 962, "JOD", "د.أ.‏", "JO", Some(("31.245", "36.783"))),
    geo!(127, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(129, 16, 47603, "KE", "KEN", 404, 254, "KES", "Ksh", "KE", Some(("0.530", "37.858"))),
    geo!(130, 16, 47590, "KG", "KGZ", 417, 996, "KGS", "сом", "KG", Some(("41.465", "74.555"))),
    geo!(131, 16, 47600, "KP", "PRK", 408, 850, "KPW", "¤", "KP", Some(("40.143", "127.187"))),
    geo!(133, 16, 21206, "KI", "KIR", 296, 686, "AUD", "$", "KI", None),
    geo!(134, 16, 47600, "KR", "KOR", 410, 82, "KRW", "₩", "KR", Some(("36.369", "127.821"))),
    geo!(136, 16, 47611, "KW", "KWT", 414, 965, "KWD", "د.ك.‏", "KW", Some(("29.349", "47.590"))),
    geo!(137, 16, 47590, "KZ", "KAZ", 398, 7, "KZT", "₸", "KZ", Some(("48.160", "67.204"))),
    geo!(138, 16, 47599, "LA", "LAO", 418, 856, "LAK", "₭", "LA", Some(("18.501", "103.765"))),
    geo!(139, 16, 47611, "LB", "LBN", 422, 961, "LBP", "ل.ل.‏", "LB", Some(("33.920", "35.888"))),
    geo!(140, 16, 10039882, "LV", "LVA", 428, 371, "EUR", "€", "LV", Some(("56.854", "24.929"))),
    geo!(141, 16, 10039882, "LT", "LTU", 440, 370, "EUR", "€", "LT", Some(("55.336", "23.897"))),
    geo!(142, 16, 42483, "LR", "LBR", 430, 231, "LRD", "$", "LR", None),
    geo!(143, 16, 47609, "SK", "SVK", 703, 421, "EUR", "€", "SK", Some(("48.707", "19.486"))),
    geo!(145, 16, 10210824, "LI", "LIE", 438, 423, "CHF", "CHF", "LI", Some(("47.152", "9.555"))),
    geo!(146, 16, 10039883, "LS", "LSO", 426, 266, "ZAR", "R", "LS", None),
    geo!(147, 16, 10210824, "LU", "LUX", 442, 352, "EUR", "€", "LU", Some(("49.771", "6.095"))),
    geo!(148, 16, 42487, "LY", "LBY", 434, 218, "LYD", "د.ل.‏", "LY", Some(("27.044", "18.023"))),
    geo!(149, 16, 47603, "MG", "MDG", 450, 261, "MGA", "Ar", "MG", None),
    geo!(151, 16, 47600, "MO", "MAC", 446, 853, "MOP", "MOP$", "MO", Some(("22.157", "113.559"))),
    geo!(152, 16, 47609, "MD", "MDA", 498, 373, "MDL", "L", "MD", Some(("47.199", "28.465"))),
    geo!(154, 16, 47600, "MN", "MNG", 496, 976, "MNT", "₮", "MN", Some(("46.836", "103.067"))),
    geo!(156, 16, 47603, "MW", "MWI", 454, 265, "MWK", "MK", "MW", None),
    geo!(157, 16, 42483, "ML", "MLI", 466, 223, "XOF", "F CFA", "ML", None),
    geo!(158, 16, 10210824, "MC", "MCO", 492, 377, "EUR", "€", "MC", Some(("43.738", "7.425"))),
    geo!(159, 16, 42487, "MA", "MAR", 504, 212, "MAD", "د.م.‏", "MA", Some(("31.838", "-6.374"))),
    geo!(160, 16, 47603, "MU", "MUS", 480, 230, "MUR", "Rs", "MU", None),
    geo!(162, 16, 42483, "MR", "MRT", 478, 222, "MRU", "أ.م.", "MR", None),
    geo!(163, 16, 47610, "MT", "MLT", 470, 356, "EUR", "€", "MT", Some(("35.888", "14.442"))),
    geo!(164, 16, 47611, "OM", "OMN", 512, 968, "OMR", "ر.ع.‏", "OM", Some(("20.605", "56.095"))),
    geo!(165, 16, 47614, "MV", "MDV", 462, 960, "MVR", "ރ.", "MV", None),
    geo!(166, 16, 27082, "MX", "MEX", 484, 52, "MXN", "$", "MX", Some(("23.950", "-102.533"))),
    geo!(167, 16, 47599, "MY", "MYS", 458, 60, "MYR", "RM", "MY", Some(("3.788", "102.313"))),
    geo!(168, 16, 47603, "MZ", "MOZ", 508, 258, "MZN", "MTn", "MZ", None),
    geo!(173, 16, 42483, "NE", "NER", 562, 227, "XOF", "F CFA", "NE", None),
    geo!(174, 16, 20900, "VU", "VUT", 548, 678, "VUV", "VT", "VU", None),
    geo!(175, 16, 42483, "NG", "NGA", 566, 234, "NGN", "₦", "NG", Some(("9.593", "8.105"))),
    geo!(176, 16, 10210824, "NL", "NLD", 528, 31, "EUR", "€", "NL", Some(("52.247", "5.512"))),
    geo!(177, 16, 10039882, "NO", "NOR", 578, 47, "NOK", "kr", "NO", Some(("64.455", "11.503"))),
    geo!(178, 16, 47614, "NP", "NPL", 524, 977, "NPR", "नेरू", "NP", Some(("28.253", "83.944"))),
    geo!(180, 16, 21206, "NR", "NRU", 520, 674, "AUD", "$", "NR", None),
    geo!(181, 16, 31396, "SR", "SUR", 740, 597, "SRD", "$", "SR", None),
    geo!(182, 16, 27082, "NI", "NIC", 558, 505, "NIO", "C$", "NI", Some(("12.840", "-85.035"))),
    geo!(183, 16, 10210825, "NZ", "NZL", 554, 64, "NZD", "$", "NZ", Some(("-42.633", "172.371"))),
    geo!(184, 16, 47611, "PS", "PSE", 275, 972, "ILS", "₪", "PS", None),
    geo!(185, 16, 31396, "PY", "PRY", 600, 595, "PYG", "₲", "PY", Some(("-23.236", "-58.391"))),
    geo!(187, 16, 31396, "PE", "PER", 604, 51, "PEN", "S/", "PE", Some(("-9.164", "-74.375"))),
    geo!(190, 16, 47614, "PK", "PAK", 586, 92, "PKR", "Rs", "PK", Some(("29.967", "69.386"))),
    geo!(191, 16, 47609, "PL", "POL", 616, 48, "PLN", "zł", "PL", Some(("52.125", "19.399"))),
    geo!(192, 16, 27082, "PA", "PAN", 591, 507, "PAB", "B/.", "PA", Some(("8.517", "-80.112"))),
    geo!(193, 16, 47610, "PT", "PRT", 620, 351, "EUR", "€", "PT", Some(("39.599", "-8.501"))),
    geo!(194, 16, 20900, "PG", "PNG", 598, 675, "PGK", "K", "PG", None),
    geo!(195, 16, 21206, "PW", "PLW", 585, 680, "USD", "US$", "PW", None),
    geo!(196, 16, 42483, "GW", "GNB", 624, 245, "XOF", "𞤅𞤊𞤀", "GW", None),
    geo!(197, 16, 47611, "QA", "QAT", 634, 974, "QAR", "ر.ق.‏", "QA", Some(("25.315", "51.191"))),
    geo!(198, 16, 47603, "RE", "REU", 638, 262, "EUR", "€", "RE", None),
    geo!(199, 16, 21206, "MH", "MHL", 584, 692, "USD", "$", "MH", None),
    geo!(200, 16, 47609, "RO", "ROU", 642, 40, "RON", "lei", "RO", Some(("45.844", "24.969"))),
    geo!(201, 16, 47599, "PH", "PHL", 608, 63, "PHP", "₱", "PH", Some(("11.772", "122.879"))),
    geo!(202, 16, 10039880, "PR", "PRI", 630, 1, "USD", "$", "PR", Some(("18.221", "-66.414"))),
    geo!(203, 16, 47609, "RU", "RUS", 643, 7, "RUB", "₽", "RU", Some(("61.988", "96.689"))),
    geo!(204, 16, 47603, "RW", "RWA", 646, 250, "RWF", "RF", "RW", None),
    geo!(205, 16, 47611, "SA", "SAU", 682, 966, "SAR", "ر.س.‏", "SA", Some(("24.127", "44.544"))),
    geo!(206, 16, 23581, "PM", "SPM", 666, 508, "EUR", "€", "PM", None),
    geo!(207, 16, 10039880, "KN", "KNA", 659, 1, "XCD", "$", "KN", None),
    geo!(208, 16, 47603, "SC", "SYC", 690, 248, "SCR", "SR", "SC", None),
    geo!(209, 16, 10039883, "ZA", "ZAF", 710, 27, "ZAR", "R", "ZA", Some(("-28.996", "25.085"))),
    geo!(210, 16, 42483, "SN", "SEN", 686, 221, "XOF", "F CFA", "SN", None),
    geo!(212, 16, 47610, "SI", "SVN", 705, 386, "EUR", "€", "SI", Some(("46.120", "14.817"))),
    geo!(213, 16, 42483, "SL", "SLE", 694, 232, "SLE", "Le", "SL", None),
    geo!(214, 16, 47610, "SM", "SMR", 674, 378, "EUR", "€", "SM", None),
    geo!(215, 16, 47599, "SG", "SGP", 702, 65, "SGD", "$", "SG", Some(("1.351", "103.817"))),
    geo!(216, 16, 47603, "SO", "SOM", 706, 252, "SOS", "S", "SO", None),
    geo!(217, 16, 47610, "ES", "ESP", 724, 34, "EUR", "€", "ES", Some(("40.227", "-3.646"))),
    geo!(218, 16, 10039880, "LC", "LCA", 662, 1, "XCD", "$", "LC", None),
    geo!(219, 16, 42487, "SD", "SDN", 729, 249, "SDG", "ج.س.", "SD", None),
    geo!(220, 16, 10039882, "SJ", "SJM", 744, 47, "NOK", "kr", "SJ", None),
    geo!(221, 16, 10039882, "SE", "SWE", 752, 46, "SEK", "kr", "SE", Some(("62.785", "16.749"))),
    geo!(222, 16, 47611, "SY", "SYR", 760, 963, "SYP", "ل.س.‏", "SY", Some(("35.013", "38.506"))),
    geo!(223, 16, 10210824, "CH", "CHE", 756, 41, "CHF", "CHF", "CH", Some(("46.798", "8.234"))),
    geo!(224, 16, 47611, "AE", "ARE", 784, 971, "AED", "د.إ.‏", "AE", Some(("23.913", "54.329"))),
    geo!(225, 16, 10039880, "TT", "TTO", 780, 1, "TTD", "$", "TT", Some(("10.428", "-61.264"))),
    geo!(227, 16, 47599, "TH", "THA", 764, 66, "THB", "฿", "TH", Some(("15.107", "101.007"))),
    geo!(228, 16, 47590, "TJ", "TJK", 762, 992, "TJS", "сом.", "TJ", Some(("38.530", "71.031"))),
    geo!(231, 16, 26286, "TO", "TON", 776, 676, "TOP", "T$", "TO", None),
    geo!(232, 16, 42483, "TG", "TGO", 768, 228, "XOF", "F CFA", "TG", None),
    geo!(233, 16, 42484, "ST", "STP", 678, 239, "STN", "Db", "ST", None),
    geo!(234, 16, 42487, "TN", "TUN", 788, 216, "TND", "د.ت.‏", "TN", Some(("34.111", "9.555"))),
    geo!(235, 16, 47611, "TR", "TUR", 792, 90, "TRY", "₺", "TR", Some(("39.060", "35.180"))),
    geo!(236, 16, 26286, "TV", "TUV", 798, 688, "AUD", "$", "TV", None),
    geo!(237, 16, 47600, "TW", "TWN", 158, 886, "TWD", "NT$", "TW", Some(("23.753", "120.955"))),
    geo!(238, 16, 47590, "TM", "TKM", 795, 993, "TMT", "¤", "TM", Some(("39.122", "59.376"))),
    geo!(239, 16, 47603, "TZ", "TZA", 834, 255, "TZS", "TSh", "TZ", None),
    geo!(240, 16, 47603, "UG", "UGA", 800, 256, "UGX", "USh", "UG", None),
    geo!(241, 16, 47609, "UA", "UKR", 804, 380, "UAH", "UAH", "UA", Some(("49.016", "31.383"))),
    geo!(242, 16, 10039882, "GB", "GBR", 826, 44, "GBP", "£", "GB", Some(("54.150", "-2.888"))),
    geo!(244, 16, 23581, "US", "USA", 840, 1, "USD", "$", "US", Some(("39.450", "-98.908"))),
    geo!(245, 16, 42483, "BF", "BFA", 854, 226, "XOF", "𞤅𞤊𞤀", "BF", None),
    geo!(246, 16, 31396, "UY", "URY", 858, 598, "UYU", "$", "UY", Some(("-32.799", "-56.013"))),
    geo!(247, 16, 47590, "UZ", "UZB", 860, 998, "UZS", "soʻm", "UZ", Some(("41.750", "63.170"))),
    geo!(248, 16, 10039880, "VC", "VCT", 670, 1, "XCD", "$", "VC", None),
    geo!(249, 16, 31396, "VE", "VEN", 862, 58, "VES", "Bs.S", "VE", Some(("7.125", "-66.166"))),
    geo!(251, 16, 47599, "VN", "VNM", 704, 84, "VND", "₫", "VN", Some(("16.647", "106.298"))),
    geo!(252, 16, 10039880, "VI", "VIR", 850, 1, "USD", "$", "VI", None),
    geo!(253, 16, 47610, "VA", "VAT", 336, 39, "EUR", "€", "VA", None),
    geo!(254, 16, 10039883, "NA", "NAM", 516, 264, "NAD", "$", "NA", None),
    geo!(257, 16, 42487, "EH", "ESH", 732, 212, "MAD", "د.م.‏", "EH", None),
    geo!(258, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(259, 16, 26286, "WS", "WSM", 882, 685, "WST", "WS$", "WS", None),
    geo!(260, 16, 10039883, "SZ", "SWZ", 748, 268, "SZL", "E", "SZ", None),
    geo!(261, 16, 47611, "YE", "YEM", 887, 967, "YER", "ر.ي.‏", "YE", Some(("15.905", "47.590"))),
    geo!(263, 16, 47603, "ZM", "ZMB", 894, 260, "ZMW", "K", "ZM", None),
    geo!(264, 16, 47603, "ZW", "ZWE", 716, 263, "ZWG", "ZWG", "ZW", Some(("-19.000", "29.869"))),
    geo!(269, 16, 47610, "CS", "SCG", 891, 0, "XDR", "¤", "CS", None),
    geo!(270, 16, 47610, "ME", "MNE", 499, 382, "EUR", "€", "ME", Some(("42.789", "19.245"))),
    geo!(271, 16, 47610, "RS", "SRB", 688, 381, "RSD", "¤", "RS", Some(("44.205", "20.790"))),
    geo!(273, 16, 10039880, "CW", "CUW", 531, 599, "XCG", "Cg.", "CW", None),
    geo!(276, 16, 47603, "SS", "SSD", 728, 211, "SSP", "£", "SS", None),
    geo!(300, 16, 10039880, "AI", "AIA", 660, 1, "XCD", "$", "AI", None),
    geo!(301, 16, 39070, "AQ", "ATA", 10, 672, "XDR", "¤", "AQ", None),
    geo!(302, 16, 10039880, "AW", "ABW", 533, 297, "AWG", "Afl.", "AW", None),
    geo!(303, 16, 343, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(304, 16, 10210825, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(305, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(306, 16, 31396, "BV", "BVT", 74, 0, "NOK", "¤", "BV", None),
    geo!(307, 16, 10039880, "KY", "CYM", 136, 1, "KYD", "$", "KY", None),
    geo!(308, 14, 10210824, "XX", "XX", 830, 0, "XDR", "¤", "830", None),
    geo!(309, 16, 10210825, "CX", "CXR", 162, 61, "AUD", "$", "CX", None),
    geo!(310, 16, 27114, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(311, 16, 10210825, "CC", "CCK", 166, 61, "AUD", "$", "CC", None),
    geo!(312, 16, 26286, "CK", "COK", 184, 682, "NZD", "$", "CK", None),
    geo!(313, 16, 10210825, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(314, 16, 114, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(315, 16, 31396, "FK", "FLK", 238, 500, "FKP", "£", "FK", None),
    geo!(317, 16, 31396, "GF", "GUF", 254, 594, "EUR", "€", "GF", None),
    geo!(318, 16, 26286, "PF", "PYF", 258, 689, "XPF", "FCFP", "PF", None),
    geo!(319, 16, 47603, "TF", "ATF", 260, 262, "EUR", "¤", "TF", None),
    geo!(321, 16, 10039880, "GP", "GLP", 312, 590, "EUR", "€", "GP", None),
    geo!(322, 16, 21206, "GU", "GUM", 316, 1, "USD", "$", "GU", None),
    geo!(323, 16, 39070, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(324, 16, 10039882, "GG", "GGY", 831, 44, "GBP", "£", "GG", None),
    geo!(325, 16, 10210825, "HM", "HMD", 334, 0, "AUD", "¤", "HM", None),
    geo!(326, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(327, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(328, 16, 10039882, "JE", "JEY", 832, 44, "GBP", "£", "JE", None),
    geo!(329, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(330, 16, 10039880, "MQ", "MTQ", 474, 596, "EUR", "€", "MQ", None),
    geo!(331, 16, 47603, "YT", "MYT", 175, 262, "EUR", "€", "YT", None),
    geo!(332, 16, 10039880, "MS", "MSR", 500, 1, "XCD", "$", "MS", None),
    geo!(333, 14, 10039880, "AN", "ANT", 530, 0, "XDR", "¤", "AN", None),
    geo!(334, 16, 20900, "NC", "NCL", 540, 687, "XPF", "FCFP", "NC", None),
    geo!(335, 16, 26286, "NU", "NIU", 570, 683, "NZD", "$", "NU", None),
    geo!(336, 16, 10210825, "NF", "NFK", 574, 672, "AUD", "$", "NF", None),
    geo!(337, 16, 21206, "MP", "MNP", 580, 1, "USD", "$", "MP", None),
    geo!(338, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(339, 16, 26286, "PN", "PCN", 612, 870, "NZD", "$", "PN", None),
    geo!(340, 16, 337, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(341, 16, 337, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(342, 16, 31396, "GS", "SGS", 239, 500, "GBP", "£", "GS", None),
    geo!(343, 16, 42483, "SH", "SHN", 654, 290, "SHP", "£", "SH", None),
    geo!(346, 16, 337, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(347, 16, 26286, "TK", "TKL", 772, 690, "NZD", "$", "TK", None),
    geo!(348, 16, 343, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(349, 16, 10039880, "TC", "TCA", 796, 1, "USD", "US$", "TC", None),
    geo!(351, 16, 10039880, "VG", "VGB", 92, 1, "USD", "US$", "VG", None),
    geo!(352, 16, 26286, "WF", "WLF", 876, 681, "XPF", "FCFP", "WF", None),
    geo!(742, 14, 39070, "XX", "XX", 2, 0, "XDR", "¤", "002", None),
    geo!(2129, 14, 39070, "XX", "XX", 142, 0, "XDR", "¤", "142", None),
    geo!(10541, 14, 39070, "XX", "XX", 150, 0, "XDR", "¤", "150", None),
    geo!(15126, 16, 10039882, "IM", "IMN", 833, 44, "GBP", "£", "IM", None),
    geo!(19618, 16, 47610, "MK", "MKD", 807, 389, "MKD", "ден.", "MK", Some(("41.600", "21.700"))),
    geo!(20900, 14, 27114, "XX", "XX", 54, 0, "XDR", "¤", "054", None),
    geo!(21206, 14, 27114, "XX", "XX", 57, 0, "XDR", "¤", "057", None),
    geo!(21242, 16, 161832256, "XX", "XX", 0, 0, "XDR", "¤", "", None),
    geo!(23581, 14, 10026358, "XX", "XX", 21, 0, "XDR", "¤", "021", None),
    geo!(26286, 14, 27114, "XX", "XX", 61, 0, "XDR", "¤", "061", None),
    geo!(27082, 14, 10026358, "XX", "XX", 13, 0, "XDR", "¤", "013", None),
    geo!(27114, 14, 39070, "XX", "XX", 9, 0, "XDR", "¤", "009", None),
    geo!(30967, 16, 10039880, "SX", "SXM", 534, 1, "XCG", "Cg.", "SX", None),
    geo!(31396, 14, 10026358, "XX", "XX", 5, 0, "XDR", "¤", "005", None),
    geo!(31706, 16, 10039880, "MF", "MAF", 663, 590, "EUR", "€", "MF", None),
    geo!(39070, 14, 39070, "XX", "XX", 1, 388, "XDR", "¤", "001", None),
    geo!(42483, 14, 742, "XX", "XX", 11, 0, "XDR", "¤", "011", None),
    geo!(42484, 14, 742, "XX", "XX", 17, 0, "XDR", "¤", "017", None),
    geo!(42487, 14, 742, "XX", "XX", 15, 0, "XDR", "¤", "015", None),
    geo!(47590, 14, 2129, "XX", "XX", 143, 0, "XDR", "¤", "143", None),
    geo!(47599, 14, 2129, "XX", "XX", 35, 0, "XDR", "¤", "035", None),
    geo!(47600, 14, 2129, "XX", "XX", 30, 0, "XDR", "¤", "030", None),
    geo!(47603, 14, 742, "XX", "XX", 14, 0, "XDR", "¤", "014", None),
    geo!(47609, 14, 10541, "XX", "XX", 151, 0, "XDR", "¤", "151", None),
    geo!(47610, 14, 10541, "XX", "XX", 39, 0, "XDR", "¤", "039", None),
    geo!(47611, 14, 2129, "XX", "XX", 145, 0, "XDR", "¤", "145", None),
    geo!(47614, 14, 2129, "XX", "XX", 34, 0, "XDR", "¤", "034", None),
    geo!(7299303, 16, 47599, "TL", "TLS", 626, 670, "USD", "US$", "TL", None),
    geo!(9914689, 16, 47610, "XK", "XKK", 983, 377, "EUR", "€", "XK", None),
    geo!(10026358, 14, 39070, "XX", "XX", 19, 0, "XDR", "¤", "019", None),
    geo!(10028789, 16, 10039882, "AX", "ALA", 248, 358, "EUR", "€", "AX", None),
    geo!(10039880, 14, 10026358, "XX", "XX", 29, 0, "XCD", "EC$", "029", None),
    geo!(10039882, 14, 10541, "XX", "XX", 154, 0, "XDR", "¤", "154", None),
    geo!(10039883, 14, 742, "XX", "XX", 18, 0, "XDR", "¤", "018", None),
    geo!(10210824, 14, 10541, "XX", "XX", 155, 0, "XDR", "¤", "155", None),
    geo!(10210825, 14, 27114, "XX", "XX", 53, 0, "XDR", "¤", "053", None),
    geo!(161832015, 16, 10039880, "BL", "BLM", 652, 590, "EUR", "€", "BL", None),
    geo!(161832256, 16, 21206, "UM", "UMI", 581, 1, "USD", "$", "UM", None),
    geo!(161832257, 14, 10026358, "XX", "XX", 419, 0, "XDR", "¤", "419", None),
    geo!(161832258, 16, 10039880, "BQ", "BES", 535, 599, "USD", "$", "BQ", None),
];

fn geo_by_id(id: i32) -> Option<&'static GeoEntry> {
    GEO_TABLE.binary_search_by_key(&id, |e| e.geoid).ok().map(|i| &GEO_TABLE[i])
}

fn geo_by_iso2(name: &str) -> Option<&'static GeoEntry> {
    if name.is_empty() {
        return None;
    }
    let key = if name.eq_ignore_ascii_case("XX") { "001" } else { name };
    GEO_TABLE.iter().find(|e| e.lookup_name.eq_ignore_ascii_case(key))
}

/// Windows.Globalization.GeographicRegion also accepts alpha-3 and UN-M49
/// codes. Skip historical rows with no NLS name, such as the duplicate SJM.
pub(crate) fn geo_id_for_region_code(code: &str) -> Option<i32> {
    let mut rows = GEO_TABLE.iter().filter(|row| !row.lookup_name.is_empty());
    let region = if code.len() == 3 && code.bytes().all(|c| c.is_ascii_digit()) {
        let number = code.parse::<u16>().ok()?;
        rows.find(|row| number != 0 && row.un_num == number)
    } else if matches!(code.len(), 2 | 3) && code.bytes().all(|c| c.is_ascii_alphabetic()) {
        rows.find(|row| {
            row.iso2 != "XX" && (row.iso2.eq_ignore_ascii_case(code) || row.iso3.eq_ignore_ascii_case(code))
        })
    } else {
        None
    };
    region.map(|row| row.geoid)
}

unsafe fn geo_by_name(name: LPCWSTR) -> Option<&'static GeoEntry> {
    let raw = read_wide_units_z(name, 4);
    if !(2..=3).contains(&raw.len()) {
        return None;
    }
    geo_by_iso2(&String::from_utf16_lossy(&raw))
}

pub unsafe extern "win64" fn EnumSystemGeoID(class: u32, parent: i32, callback: usize) -> BOOL {
    if callback == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !matches!(class, 0 | 14 | 16) {
        set_err(err::ERROR_INVALID_FLAGS);
        return FALSE;
    }
    for geo in GEO_TABLE {
        if (class == 0 || class == geo.class) && (parent == 0 || parent == geo.parent)
            && crate::call_guest8(callback, geo.geoid as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0
        {
            break;
        }
    }
    TRUE
}

// These values live in the emulated HKCU alongside RegSetValueExW writes.
// Neither reading nor changing the guest's region changes the host locale.
const GEO_KEY: &str = r"Control Panel\International\Geo";
const GEO_HKCU: HANDLE = 0x8000_0001usize as HANDLE;

unsafe fn read_geo_setting(name: &str) -> Option<String> {
    let mut buf = [0u16; 40];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let status = crate::advapi32::RegGetValueW(
        GEO_HKCU, to_wide_z(GEO_KEY).as_ptr(), to_wide_z(name).as_ptr(), 2, // RRF_RT_REG_SZ
        std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes,
    );
    (status == 0).then(|| read_wide_z(buf.as_ptr(), buf.len()))
}

unsafe fn write_geo_setting(name: &str, text: &str) -> u32 {
    let value = to_wide_z(text);
    crate::advapi32::RegSetKeyValueW(
        GEO_HKCU, to_wide_z(GEO_KEY).as_ptr(), to_wide_z(name).as_ptr(), 1, // REG_SZ
        value.as_ptr().cast(), (value.len() * 2) as u32,
    )
}

pub unsafe extern "win64" fn GetUserGeoID(class: u32) -> i32 {
    let (key, fallback) = match class {
        16 => ("Nation", 244), // Matches this runtime's default en-US locale.
        14 => ("Region", 39070),
        _ => return -1, // GEOID_NOT_AVAILABLE
    };
    read_geo_setting(key).and_then(|s| s.parse().ok()).unwrap_or(fallback)
}

pub unsafe extern "win64" fn SetUserGeoID(id: i32) -> BOOL {
    let Some(geo) = geo_by_id(id) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut status = write_geo_setting(if geo.class == 16 { "Nation" } else { "Region" }, &id.to_string());
    if status == 0 && geo.class == 16 && geo.iso2 != "XX" {
        status = write_geo_setting("Name", geo.iso2);
    }
    if status != 0 {
        set_err(status);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SetUserGeoName(name: LPCWSTR) -> BOOL {
    let Some(geo) = geo_by_name(name) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    SetUserGeoID(geo.geoid)
}

pub unsafe extern "win64" fn GetUserDefaultGeoName(out: LPWSTR, cap: i32) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let name = read_geo_setting("Name").unwrap_or_else(|| {
        geo_by_id(GetUserGeoID(16)).filter(|e| e.class == 16).map_or("001", |e| e.iso2).into()
    });
    put_name(out, cap, &name)
}

unsafe fn geo_info_string(geo: i32, ty: u32, lang: u16) -> Result<String, u32> {
    let entry = geo_by_id(geo).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let display_locale = || {
        let id = if lang == 0 { GetUserDefaultLangID() } else { lang };
        resolve_lcid(id as u32).ok_or(err::ERROR_INVALID_PARAMETER)
    };
    let val = match ty {
        1 if entry.class != 16 => return Err(teb::last_error()),
        1 | 18 => entry.geoid.to_string(),                     // GEO_NATION / GEO_ID
        2 => entry.coordinates.ok_or(err::ERROR_NOT_SUPPORTED)?.0.into(),
        3 => entry.coordinates.ok_or(err::ERROR_NOT_SUPPORTED)?.1.into(),
        4 => entry.iso2.into(),
        5 => entry.iso3.into(),
        6 => {
            let loc = display_locale()?;
            let language = loc.bcp47.split('-').next().unwrap_or_default();
            format!("{language}-{}", entry.iso2).to_ascii_lowercase()
        }
        7 => format!("{:08X}", display_locale()?.lcid),
        8 => {
            // Localize country and region display names using the system ICU.
            let api = icu::api().ok_or(err::ERROR_NOT_SUPPORTED)?;
            let region = if entry.class == 14 { format!("{:03}", entry.un_num) } else { entry.iso2.into() };
            let country = icu::c_str(&format!("und_{region}"));
            let display = icu::c_str(&display_locale()?.icu_id);
            icu::call_u16_str(|b, c, st| (api.uloc_get_display_country)(country.as_ptr(), display.as_ptr(), b, c, st))
                .ok_or(err::ERROR_NOT_SUPPORTED)?
        }
        9 => return Err(err::ERROR_CALL_NOT_IMPLEMENTED),
        10 | 11 => return Err(teb::last_error()), // Unsupported on Windows, preserves last-error.
        12 => format!("{:03}", entry.un_num),
        13 => entry.parent.to_string(),
        14 => entry.dialing.to_string(),
        15 => entry.currency.into(),
        16 => entry.symbol.into(),
        17 if entry.class == 14 => format!("{:03}", entry.un_num),
        17 => entry.iso2.into(),
        _ => return Err(err::ERROR_INVALID_FLAGS),
    };
    Ok(val)
}

pub unsafe extern "win64" fn GetGeoInfoEx(location: LPCWSTR, ty: u32, out: LPWSTR, cap: i32) -> i32 {
    let Some(entry) = geo_by_name(location) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if matches!(ty, 1 | 6 | 7) {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    GetGeoInfoW(entry.geoid, ty, out, cap, 0)
}

pub unsafe extern "win64" fn GetGeoInfoW(geo: i32, ty: u32, out: *mut u16, cap: i32, lang: u16) -> i32 {
    if cap < 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let wide = match geo_info_string(geo, ty, lang) {
        Ok(value) => to_wide_z(&value),
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    if !out.is_null() && cap > 0 {
        let count = wide.len().min(cap as usize);
        std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), out.cast(), count * 2);
        if count < wide.len() {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
    }
    wide.len() as i32
}

pub unsafe extern "win64" fn GetGeoInfoA(geo: i32, ty: u32, out: *mut u8, cap: i32, lang: u16) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let val = match geo_info_string(geo, ty, lang) {
        Ok(v) => v,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let encoded: Vec<u8> = if ACP == 65001 {
        val.into_bytes()
    } else {
        let units = to_wide(&val);
        encode_utf16_to_cp(ACP, &units, Some(b'?'))
            .map(|(b, _)| b)
            .unwrap_or_else(|_| val.into_bytes())
    };
    let need = encoded.len() as i32 + 1;
    if cap == 0 {
        return need;
    }
    if need > cap {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), out, cap as usize);
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !encoded.is_empty() {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), out, encoded.len());
    }
    *out.add(encoded.len()) = 0;
    need
}

// ---------------------------------------------------------------------------
// Date / time formatting
// ---------------------------------------------------------------------------

mod datetime;

unsafe fn current_or(st: *const SYSTEMTIME) -> SYSTEMTIME {
    if st.is_null() {
        let mut s: SYSTEMTIME = std::mem::zeroed();
        crate::kernel32::time::GetLocalTime(&mut s);
        s
    } else {
        st.read_unaligned()
    }
}

unsafe fn out_wide(s: &str, out: *mut u16, cap: i32) -> i32 {
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let w = to_wide_z(s);
    if cap == 0 {
        return w.len() as i32;
    }
    if w.len() > cap as usize {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), out.cast(), w.len() * 2);
    w.len() as i32
}

const DATE_LONGDATE: u32 = 0x2;
const DATE_YEARMONTH: u32 = 0x8;
const TIME_NOMINUTESORSECONDS: u32 = 0x1;
const TIME_NOSECONDS: u32 = 0x2;
const TIME_NOTIMEMARKER: u32 = 0x4;
const TIME_FORCE24HOURFORMAT: u32 = 0x8;

pub unsafe extern "win64" fn GetDateFormatEx(
    locale: LPCWSTR, flags: u32, st: *const SYSTEMTIME, fmt: LPCWSTR, out: LPWSTR, cap: i32, calendar: LPCWSTR,
) -> i32 {
    if !calendar.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    datetime::wide(resolve_locale_name_w(locale), datetime::Kind::Date, flags, st, fmt, out, cap)
}

pub unsafe extern "win64" fn GetDateFormatW(lcid: u32, flags: u32, st: *const SYSTEMTIME, fmt: LPCWSTR, out: LPWSTR, cap: i32) -> i32 {
    datetime::wide(locale_names::specific_by_id(lcid), datetime::Kind::Date, flags, st, fmt, out, cap)
}

pub unsafe extern "win64" fn GetDateFormatA(lcid: u32, flags: u32, st: *const SYSTEMTIME, fmt: LPCSTR, out: LPSTR, cap: i32) -> i32 {
    datetime::ansi(lcid, datetime::Kind::Date, flags, st, fmt, out, cap)
}

pub(super) unsafe fn time_format_ansi(lcid: u32, flags: u32, st: *const SYSTEMTIME, fmt: LPCSTR, out: LPSTR, cap: i32) -> i32 {
    datetime::ansi(lcid, datetime::Kind::Time, flags, st, fmt, out, cap)
}

pub unsafe extern "win64" fn GetTimeFormatEx(locale: LPCWSTR, flags: u32, st: *const SYSTEMTIME, fmt: LPCWSTR, out: LPWSTR, cap: i32) -> i32 {
    datetime::wide(resolve_locale_name_w(locale), datetime::Kind::Time, flags, st, fmt, out, cap)
}

pub unsafe extern "win64" fn GetTimeFormatW(lcid: u32, flags: u32, st: *const SYSTEMTIME, fmt: LPCWSTR, out: LPWSTR, cap: i32) -> i32 {
    datetime::wide(locale_names::specific_by_id(lcid), datetime::Kind::Time, flags, st, fmt, out, cap)
}

/// Parse a Windows `LOCALE_SGROUPING` string into right-to-left group sizes.
/// A trailing `0` in the returned slice means "stop grouping remaining leading digits";
/// no trailing `0` means "repeat the last group size" (matching `LOCALE_SGROUPING` where a
/// trailing `;0` repeats, while omitting `;0` stops after the listed groups).
fn parse_locale_grouping(s: &str) -> Vec<usize> {
    let mut parts: Vec<usize> = Vec::new();
    for part in s.split(';') {
        if let Ok(n) = part.trim().parse::<usize>() {
            parts.push(n);
        }
    }
    if parts.is_empty() || parts[0] == 0 {
        return Vec::new();
    }
    if let Some(z) = parts.iter().position(|&n| n == 0) {
        // `;0` in LOCALE_SGROUPING repeats the preceding group size.
        parts.truncate(z);
        parts
    } else {
        // No trailing `;0` in LOCALE_SGROUPING: stop grouping remaining leading digits.
        parts.push(0);
        parts
    }
}

/// Decode Windows `NUMBERFMTW.Grouping` integer into right-to-left group sizes:
/// `0` -> `[]`, `3` -> `[3]` (repeat 3), `32` -> `[3, 2]` (3, then repeat 2),
/// `30` -> `[3, 0]` (3 once, then stop), `320` -> `[3, 2, 0]` (3, then 2, then stop).
fn parse_numberfmt_grouping(g: u32) -> Vec<usize> {
    if g == 0 {
        return Vec::new();
    }
    // An interior zero contributes an empty group. Only the final zero
    // terminates grouping (203 -> 1,234,567,,89 while 230 -> 1234,567,89).
    g.to_string().bytes().map(|b| (b - b'0') as usize).collect()
}

fn format_number_string(
    raw: &str,
    num_digits: usize,
    leading_zero: bool,
    groups: &[usize],
    dec_sep: &str,
    thou_sep: &str,
) -> Option<(String, bool)> {
    if raw.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = raw.strip_prefix('-') { (true, r) } else { (false, raw) };
    if rest.is_empty() {
        return None;
    }
    let (int_raw, frac_raw) = match rest.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return None;
            }
            (i, f)
        }
        None => (rest, ""),
    };
    if (int_raw.is_empty() && frac_raw.is_empty())
        || !int_raw.bytes().all(|b| b.is_ascii_digit())
        || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // Round half-up to `num_digits` fractional digits.
    let mut int_digits: Vec<u8> = int_raw.bytes().map(|b| b - b'0').collect();
    let mut frac_digits: Vec<u8> = frac_raw.bytes().map(|b| b - b'0').collect();
    let round_up = frac_digits.get(num_digits).is_some_and(|&d| d >= 5);
    frac_digits.truncate(num_digits);
    while frac_digits.len() < num_digits {
        frac_digits.push(0);
    }
    if round_up {
        let mut carry = 1u8;
        for d in frac_digits.iter_mut().rev() {
            let sum = *d + carry;
            if sum >= 10 {
                *d = sum - 10;
                carry = 1;
            } else {
                *d = sum;
                carry = 0;
                break;
            }
        }
        if carry > 0 {
            for d in int_digits.iter_mut().rev() {
                let sum = *d + carry;
                if sum >= 10 {
                    *d = sum - 10;
                    carry = 1;
                } else {
                    *d = sum;
                    carry = 0;
                    break;
                }
            }
            if carry > 0 {
                int_digits.insert(0, 1);
            }
        }
    }
    // Strip leading zeros on integer part.
    let first_nz = int_digits.iter().position(|&d| d != 0).unwrap_or(int_digits.len());
    let int_trimmed = &int_digits[first_nz..];

    let int_str: String = if int_trimmed.is_empty() {
        if leading_zero || num_digits == 0 {
            "0".into()
        } else {
            String::new()
        }
    } else if groups.is_empty() {
        int_trimmed.iter().map(|&d| (b'0' + d) as char).collect()
    } else {
        // Group digits from right to left using `groups`, stopping if a trailing `0` marker
        // is reached and otherwise repeating the last group size.
        let mut rev_chunks: Vec<String> = Vec::new();
        let mut end = int_trimmed.len();
        let mut gi = 0usize;
        while end > 0 {
            let sz = groups[gi.min(groups.len() - 1)];
            if sz == 0 && gi + 1 == groups.len() {
                let chunk: String = int_trimmed[..end].iter().map(|&d| (b'0' + d) as char).collect();
                rev_chunks.push(chunk);
                break;
            }
            let start = end.saturating_sub(sz);
            let chunk: String = int_trimmed[start..end].iter().map(|&d| (b'0' + d) as char).collect();
            rev_chunks.push(chunk);
            end = start;
            if gi + 1 < groups.len() {
                gi += 1;
            }
        }
        rev_chunks.reverse();
        rev_chunks.join(thou_sep)
    };

    let mut body = int_str;
    if num_digits > 0 {
        body.push_str(dec_sep);
        for d in frac_digits {
            body.push((b'0' + d) as char);
        }
    }

    Some((body, neg))
}

mod numbers;

pub unsafe extern "win64" fn GetNumberFormatEx(
    locale: LPCWSTR, flags: u32, value: LPCWSTR, fmt: *const c_void, out: LPWSTR, cap: i32,
) -> i32 {
    numbers::wide(resolve_locale_name_w(locale), flags, value, fmt, out, cap, numbers::Style::Number)
}

pub unsafe extern "win64" fn GetNumberFormatW(lcid: u32, flags: u32, value: LPCWSTR, fmt: *const c_void, out: LPWSTR, cap: i32) -> i32 {
    numbers::wide(locale_names::specific_by_id(lcid), flags, value, fmt, out, cap, numbers::Style::Number)
}

pub unsafe extern "win64" fn GetNumberFormatA(lcid: u32, flags: u32, value: LPCSTR, fmt: *const c_void, out: LPSTR, cap: i32) -> i32 {
    numbers::ansi(lcid, flags, value, fmt, out, cap, numbers::Style::Number)
}

pub unsafe extern "win64" fn GetCurrencyFormatEx(
    locale: LPCWSTR, flags: u32, value: LPCWSTR, fmt: *const c_void, out: LPWSTR, cap: i32,
) -> i32 {
    numbers::wide(resolve_locale_name_w(locale), flags, value, fmt, out, cap, numbers::Style::Currency)
}

pub unsafe extern "win64" fn GetCurrencyFormatW(lcid: u32, flags: u32, value: LPCWSTR, fmt: *const c_void, out: LPWSTR, cap: i32) -> i32 {
    numbers::wide(locale_names::specific_by_id(lcid), flags, value, fmt, out, cap, numbers::Style::Currency)
}

pub unsafe extern "win64" fn GetCurrencyFormatA(lcid: u32, flags: u32, value: LPCSTR, fmt: *const c_void, out: LPSTR, cap: i32) -> i32 {
    numbers::ansi(lcid, flags, value, fmt, out, cap, numbers::Style::Currency)
}

const CAL_RETURN_NUMBER: u32 = 0x2000_0000;
const CAL_ITWODIGITYEARMAX: u32 = 0x30;

pub unsafe extern "win64" fn SetCalendarInfoA(lcid: u32, cal: u32, ty: u32, data: LPCSTR) -> BOOL {
    settings::set_year(lcid, cal, ty, data, false)
}

pub unsafe extern "win64" fn SetCalendarInfoW(lcid: u32, cal: u32, ty: u32, data: LPCWSTR) -> BOOL {
    settings::set_year(lcid, cal, ty, data.cast(), true)
}

unsafe fn gregorian_era(loc: &ResolvedLocale) -> String {
    let cal_loc = loc.with_gregorian_calendar();
    if let Some(a) = icu::api() {
        let cloc = icu::c_str(&cal_loc.icu_id);
        let mut st = 0i32;
        let df = (a.udat_open)(icu::UDAT_NONE, icu::UDAT_SHORT, cloc.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0, &mut st);
        if !df.is_null() && st <= 0 {
            let s = icu::call_u16_str(|b, c, e| (a.udat_get_symbols)(df, icu::UDAT_ERAS, 1, b, c, e));
            (a.udat_close)(df);
            if let Some(s) = s {
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    "A.D.".into()
}

pub unsafe extern "win64" fn GetCalendarInfoEx(
    locale: LPCWSTR,
    cal: u32,
    _reserved: LPCWSTR,
    ty: u32,
    out: *mut u16,
    cap: i32,
    val: *mut u32,
) -> i32 {
    let return_num = ty & CAL_RETURN_NUMBER != 0;
    if (return_num && (!out.is_null() || cap != 0 || val.is_null()))
        || (!return_num && (cap < 0 || (cap > 0 && out.is_null()) || !val.is_null()))
    {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(loc) = resolve_locale_name_w(locale) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if ty & !(0xffff | LOCALE_NOUSEROVERRIDE | CAL_RETURN_NUMBER | LOCALE_RETURN_GENITIVE_NAMES | LOCALE_USE_CP_ACP) != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    // Two-digit-year cutoffs are per calendar, independent of the
    // locale's list of calendars for date and month formatting.
    if ty & 0xffff == CAL_ITWODIGITYEARMAX {
        let Some(year) = settings::year(cal, ty) else {
            set_err(err::ERROR_INVALID_PARAMETER);
            return 0;
        };
        if return_num {
            val.write_unaligned(year);
            return 2;
        }
        return out_wide(&year.to_string(), out, cap);
    }
    // Only Gregorian calendars (`CAL_GREGORIAN = 1`, `CAL_GREGORIAN_US = 2`) are backed here;
    // reject non-Gregorian or unknown calendar IDs (e.g. `CAL_JAPAN = 3`) honestly with
    // `ERROR_INVALID_PARAMETER` rather than returning fabricated Gregorian data.
    // Explicitly pin `@calendar=gregorian` on `cal_loc.icu_id` so locales whose default ICU
    // calendar is non-Gregorian (e.g. `th-TH` Buddhist, `ar-SA` Islamic) still query Gregorian
    // eras, patterns, and month names when `cal` is 1 or 2.
    let mut cal_loc: ResolvedLocale = match cal {
        1 => loc,
        2 => ResolvedLocale::en_us(),
        _ => {
            set_err(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    cal_loc.icu_id = gregorian_icu_id(if cal_loc.invariant { "en_US" } else { cal_loc.icu_id.as_str() });
    let cal_id = cal;
    let base = ty & 0xFFFF;
    if return_num && !matches!(base, 0x01 | 0x03) {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let res_str: String = match base {
        0x01 => cal_id.to_string(),                                      // CAL_ICALINTVALUE
        0x02 => "Gregorian Calendar".into(),                             // CAL_SCALNAME
        0x03 => "0".into(),                                              // CAL_IYEAROFFSETRANGE
        0x04 => gregorian_era(&cal_loc),                                               // CAL_SERASTRING
        0x05 => locale_info_for(&cal_loc, 0x1F | LOCALE_NOUSEROVERRIDE).unwrap_or_else(|| "M/d/yyyy".into()), // CAL_SSHORTDATE
        0x06 => locale_info_for(&cal_loc, 0x20 | LOCALE_NOUSEROVERRIDE).unwrap_or_else(|| "dddd, MMMM d, yyyy".into()), // CAL_SLONGDATE
        0x07..=0x0D => locale_info_for(&cal_loc, 0x2A + (base - 0x07)).unwrap_or_default(), // CAL_SDAYNAME1..7
        0x0E..=0x14 => locale_info_for(&cal_loc, 0x31 + (base - 0x0E)).unwrap_or_default(), // CAL_SABBREVDAYNAME1..7
        0x15..=0x20 => locale_info_for(&cal_loc, (0x38 + (base - 0x15)) | (ty & LOCALE_RETURN_GENITIVE_NAMES)).unwrap_or_default(), // CAL_SMONTHNAME1..12
        0x21 => String::new(),                                           // CAL_SMONTHNAME13 (Gregorian has 12)
        0x22..=0x2D => locale_info_for(&cal_loc, (0x44 + (base - 0x22)) | (ty & LOCALE_RETURN_GENITIVE_NAMES)).unwrap_or_default(), // CAL_SABBREVMONTHNAME1..12
        0x2E => String::new(),                                           // CAL_SABBREVMONTHNAME13
        0x2F => locale_info_for(&cal_loc, 0x1006 | LOCALE_NOUSEROVERRIDE).unwrap_or_else(|| "MMMM yyyy".into()), // CAL_SYEARMONTH
        0x31..=0x37 => locale_info_for(&cal_loc, 0x60 + (base - 0x31)).unwrap_or_default(), // CAL_SSHORTESTDAYNAME1..7
        0x38 => locale_info_for(&cal_loc, 0x78).unwrap_or_else(|| "MMMM d".into()), // CAL_SMONTHDAY
        0x39 => gregorian_era(&cal_loc),                                               // CAL_SABBREVERASTRING
        0x3A => locale_info_for(&cal_loc, 0x7C).unwrap_or_else(|| "MMMM d, yyyy".into()), // CAL_SRELATIVELONGDATE
        0x3B => "A.D.".into(),                                           // CAL_SENGLISHERANAME
        0x3C => "AD".into(),                                             // CAL_SENGLISHABBREVERANAME
        _ => {
            set_err(err::ERROR_INVALID_FLAGS);
            return 0;
        }
    };

    if return_num {
        let Ok(n) = res_str.parse::<u32>() else {
            set_err(err::ERROR_INVALID_FLAGS);
            return 0;
        };
        std::ptr::write_unaligned(val, n);
        return 2;
    }
    out_wide(&res_str, out, cap)
}

pub unsafe extern "win64" fn GetCalendarInfoW(lcid: u32, cal: u32, ty: u32, out: *mut u16, cap: i32, val: *mut u32) -> i32 {
    let Some(loc) = locale_names::specific_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let name_w = to_wide_z(&loc.bcp47);
    GetCalendarInfoEx(name_w.as_ptr(), cal, std::ptr::null(), ty, out, cap, val)
}

pub unsafe extern "win64" fn GetCalendarInfoA(
    lcid: u32, cal: u32, ty: u32, out: LPSTR, cap: i32, val: *mut u32,
) -> i32 {
    if ty & CAL_RETURN_NUMBER != 0 {
        // The result is a DWORD. The ANSI API reports its size in bytes,
        // while the wide API returns its size in WCHARs.
        return 2 * GetCalendarInfoW(lcid, cal, ty, out.cast(), cap, val);
    }
    if cap < 0 || (cap > 0 && out.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(loc) = locale_names::specific_by_id(lcid) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let mut text = [0u16; 256];
    let len = GetCalendarInfoW(lcid, cal, ty, text.as_mut_ptr(), text.len() as i32, val);
    if len == 0 {
        return 0;
    }
    let cp = locale_ansi_code_page(&loc, ty);
    WideCharToMultiByte(cp, 0, text.as_ptr(), len, out, cap, std::ptr::null(), std::ptr::null_mut())
}

// ---------------------------------------------------------------------------
// PathCch* (`api-ms-win-core-path-l1-1-0.dll` / `kernelbase.dll`)
// ---------------------------------------------------------------------------

const PATHCCH_ALLOW_LONG_PATHS: u32 = 0x0000_0001;
const PATHCCH_FORCE_ENABLE_LONG_NAME_PROCESS: u32 = 0x0000_0002;
const PATHCCH_FORCE_DISABLE_LONG_NAME_PROCESS: u32 = 0x0000_0004;
const PATHCCH_DO_NOT_NORMALIZE_SEGMENTS: u32 = 0x0000_0008;
const PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH: u32 = 0x0000_0010;
const PATHCCH_ENSURE_TRAILING_SLASH: u32 = 0x0000_0020;
const PATHCCH_MAX_CCH: usize = 0x8000;
const MAX_PATH_CCH: usize = 260;
const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_FILENAME_EXCED_RANGE: HRESULT = 0x8007_00CEu32 as i32;

fn is_ascii_alpha_u16(c: u16) -> bool {
    (b'A' as u16..=b'Z' as u16).contains(&c) || (b'a' as u16..=b'z' as u16).contains(&c)
}

// PathCch and PathAlloc behavior adapted from Wine 12.0-rc2,
// dlls/kernelbase/path.c (LGPL-2.1-or-later).
// Copyright 2018 Nikolay Sivov, 2018 Zhiyi Zhang, 2021-2023 Zebediah Figura.
// Keep raw WCHAR offsets. Windows filenames may contain lone surrogates,
// and neither strings nor pointer-sized output slots need be aligned.
const BACKSLASH: u16 = b'\\' as u16;
const DOT: u16 = b'.' as u16;

fn drive_spec(s: &[u16]) -> bool {
    s.len() >= 2 && is_ascii_alpha_u16(s[0]) && s[1] == b':' as u16
}

fn starts_ascii_ci(s: &[u16], prefix: &[u8]) -> bool {
    s.len() >= prefix.len()
        && s.iter().zip(prefix).all(|(&w, &b)| w < 128 && (w as u8).eq_ignore_ascii_case(&b))
}

fn volume_path(s: &[u16]) -> bool {
    s.len() >= 48 && starts_ascii_ci(s, br"\\?\Volume{") && s[47] == b'}' as u16
        && s[11..47].iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-' as u16,
            _ => c < 128 && (c as u8).is_ascii_hexdigit(),
        })
}

fn unc_server_offset(s: &[u16]) -> Option<usize> {
    if starts_ascii_ci(s, br"\\?\UNC\") {
        Some(8)
    } else if s.starts_with(&[BACKSLASH, BACKSLASH]) && s.get(2) != Some(&(b'?' as u16)) {
        Some(2)
    } else {
        None
    }
}

// Unlike SkipRoot, the part protected by RemoveBackslash does not include
// the server or share names. A UNC prefix alone retains its final slash.
fn root_prefix_len(s: &[u16]) -> usize {
    if let Some(off) = unc_server_offset(s) {
        return off;
    }
    let len = if volume_path(s) {
        48
    } else if starts_ascii_ci(s, br"\\?\") && drive_spec(&s[4..]) {
        6
    } else if drive_spec(s) {
        2
    } else {
        return if s.starts_with(&[BACKSLASH, BACKSLASH]) { 2 }
            else { usize::from(s.first() == Some(&BACKSLASH)) };
    };
    len + usize::from(s.get(len) == Some(&BACKSLASH))
}

fn pathcch_root_len(s: &[u16]) -> Option<usize> {
    let mut end = root_prefix_len(s);
    if end == 0 || (end == 2 && starts_ascii_ci(s, br"\\?")) {
        return None;
    }
    if let Some(prefix) = unc_server_offset(s) {
        for part in 0..2 {
            if prefix == 2 && part == 1 && s.get(end) == Some(&BACKSLASH) {
                break;
            }
            let Some(next) = s[end..].iter().position(|&c| c == BACKSLASH) else {
                return Some(s.len());
            };
            end += next + 1;
        }
    }
    Some(end)
}

fn pathcch_strip_len(s: &[u16]) -> Option<usize> {
    let end = pathcch_root_len(s)?;
    if s[end - 1] == BACKSLASH && unc_server_offset(s).is_some_and(|off| s.len() > off) {
        Some(end - 1)
    } else {
        Some(end)
    }
}

unsafe fn path_buffer(path: LPCWSTR, size: usize) -> Option<Vec<u16>> {
    if path.is_null() || !(1..=PATHCCH_MAX_CCH).contains(&size) {
        return None;
    }
    let s = read_wide_units_z(path, size);
    (s.len() < size).then_some(s)
}

unsafe fn write_path(path: LPWSTR, s: &[u16]) {
    std::ptr::copy_nonoverlapping(s.as_ptr().cast::<u8>(), path.cast(), s.len() * 2);
    path.add(s.len()).write_unaligned(0);
}

pub unsafe extern "win64" fn PathCchSkipRoot(path: LPCWSTR, end: *mut LPCWSTR) -> HRESULT {
    if end.is_null() {
        return E_INVALIDARG;
    }
    let offset = path_buffer(path, PATHCCH_MAX_CCH).and_then(|s| pathcch_root_len(&s));
    end.write_unaligned(offset.map_or(std::ptr::null(), |off| path.add(off)));
    if offset.is_some() { S_OK } else { E_INVALIDARG }
}

pub unsafe extern "win64" fn PathIsUNCEx(path: LPCWSTR, server: *mut LPCWSTR) -> BOOL {
    let offset = unc_server_offset(&read_wide_units_z(path, 8));
    if !server.is_null() {
        server.write_unaligned(offset.map_or(std::ptr::null(), |off| path.add(off)));
    }
    offset.is_some() as BOOL
}

pub unsafe extern "win64" fn PathCchIsRoot(path: LPCWSTR) -> BOOL {
    let Some(s) = path_buffer(path, PATHCCH_MAX_CCH) else { return FALSE };
    if let Some(prefix) = unc_server_offset(&s) {
        let tail = &s[prefix..];
        return (!tail.ends_with(&[BACKSLASH]) && tail.iter().filter(|&&c| c == BACKSLASH).count() <= 1) as BOOL;
    }
    (s.last() == Some(&BACKSLASH) && root_prefix_len(&s) == s.len()) as BOOL
}

pub unsafe extern "win64" fn PathCchAddBackslashEx(
    path: LPWSTR, size: usize, end: *mut LPWSTR, remaining: *mut usize,
) -> HRESULT {
    let s = path_buffer(path, size.min(PATHCCH_MAX_CCH));
    let len = s.as_ref().map_or(0, Vec::len);
    let add = len != 0 && s.as_ref().and_then(|p| p.last()) != Some(&BACKSLASH);
    let new_len = len + usize::from(add);
    let fits = s.is_some() && new_len < size;
    if !end.is_null() {
        end.write_unaligned(if fits { path.add(new_len) } else { std::ptr::null_mut() });
    }
    if !remaining.is_null() {
        remaining.write_unaligned(if fits { size - new_len } else { 0 });
    }
    if path.is_null() { return E_INVALIDARG; }
    if !fits { return STRSAFE_E_INSUFFICIENT_BUFFER; }
    if !add { return S_FALSE; }
    path.add(len).write_unaligned(BACKSLASH);
    path.add(new_len).write_unaligned(0);
    S_OK
}

pub unsafe extern "win64" fn PathCchAddBackslash(path: LPWSTR, size: usize) -> HRESULT {
    PathCchAddBackslashEx(path, size, std::ptr::null_mut(), std::ptr::null_mut())
}

pub unsafe extern "win64" fn PathCchRemoveBackslashEx(
    path: LPWSTR, size: usize, end: *mut LPWSTR, remaining: *mut usize,
) -> HRESULT {
    if !end.is_null() { end.write_unaligned(std::ptr::null_mut()); }
    if !remaining.is_null() { remaining.write_unaligned(0); }
    if end.is_null() || remaining.is_null() { return E_INVALIDARG; }
    let Some(s) = path_buffer(path, size.min(PATHCCH_MAX_CCH)) else { return E_INVALIDARG };
    let slash = s.last() == Some(&BACKSLASH);
    let pos = s.len() - usize::from(slash);
    end.write_unaligned(path.add(pos));
    remaining.write_unaligned(size - pos);
    if !slash || pos < root_prefix_len(&s) {
        return S_FALSE;
    }
    path.add(pos).write_unaligned(0);
    S_OK
}

pub unsafe extern "win64" fn PathCchRemoveBackslash(path: LPWSTR, size: usize) -> HRESULT {
    let mut end = std::ptr::null_mut();
    let mut remaining = 0;
    PathCchRemoveBackslashEx(path, size, &mut end, &mut remaining)
}

// The last dot is ignored if followed by a space or a backslash.
fn path_extension(s: &[u16]) -> usize {
    s.iter().rposition(|&c| c == DOT || c == BACKSLASH || c == b' ' as u16)
        .filter(|&i| s[i] == DOT).unwrap_or(s.len())
}

pub unsafe extern "win64" fn PathCchFindExtension(path: LPCWSTR, size: usize, ext: *mut LPCWSTR) -> HRESULT {
    if ext.is_null() { return E_INVALIDARG; }
    let Some(s) = path_buffer(path, size) else {
        ext.write_unaligned(std::ptr::null());
        return E_INVALIDARG;
    };
    ext.write_unaligned(path.add(path_extension(&s)));
    S_OK
}

pub unsafe extern "win64" fn PathCchAddExtension(path: LPWSTR, size: usize, ext: LPCWSTR) -> HRESULT {
    let Some(s) = path_buffer(path, size) else { return E_INVALIDARG };
    let Some(suffix) = path_buffer(ext, PATHCCH_MAX_CCH) else { return E_INVALIDARG };
    if suffix.iter().enumerate().any(|(i, &c)| c == BACKSLASH || c == b' ' as u16 || (i != 0 && c == DOT)) {
        return E_INVALIDARG;
    }
    if path_extension(&s) != s.len() { return S_FALSE; }
    let dot = usize::from(suffix.first() != Some(&DOT));
    if s.len() + dot + suffix.len() >= size { return STRSAFE_E_INSUFFICIENT_BUFFER; }
    if !suffix.is_empty() && suffix != [DOT] {
        if dot != 0 { path.add(s.len()).write_unaligned(DOT); }
        write_path(path.add(s.len() + dot), &suffix);
    }
    S_OK
}

pub unsafe extern "win64" fn PathCchRemoveExtension(path: LPWSTR, size: usize) -> HRESULT {
    let Some(s) = path_buffer(path, size) else { return E_INVALIDARG };
    let pos = path_extension(&s);
    if pos == s.len() { return S_FALSE; }
    std::ptr::write_bytes(path.add(pos).cast::<u8>(), 0, (s.len() - pos) * 2);
    S_OK
}

pub unsafe extern "win64" fn PathCchRenameExtension(path: LPWSTR, size: usize, ext: LPCWSTR) -> HRESULT {
    let hr = PathCchRemoveExtension(path, size);
    if hr < 0 { return hr; }
    // Remove happens first, even when the replacement turns out not to fit.
    let hr = PathCchAddExtension(path, size, ext);
    if hr < 0 { hr } else { S_OK }
}

pub unsafe extern "win64" fn PathCchRemoveFileSpec(path: LPWSTR, size: usize) -> HRESULT {
    let Some(s) = path_buffer(path, size) else { return E_INVALIDARG };
    let root = pathcch_strip_len(&s).unwrap_or(0);
    let mut last = root + s[root..].iter().rposition(|&u| u == BACKSLASH).unwrap_or(0);
    if last > root && s[last - 1] == BACKSLASH && s.get(last + 1) != Some(&(b'?' as u16)) {
        last -= 1;
    }
    if last == s.len() { return S_FALSE; }
    path.add(last).write_unaligned(0);
    S_OK
}

pub unsafe extern "win64" fn PathCchStripToRoot(path: LPWSTR, size: usize) -> HRESULT {
    let Some(s) = path_buffer(path, size) else { return E_INVALIDARG };
    let Some(root) = pathcch_strip_len(&s) else {
        path.write_unaligned(0);
        return E_INVALIDARG;
    };
    if root == s.len() { return S_FALSE; }
    path.add(root).write_unaligned(0);
    S_OK
}

fn strip_path_prefix(s: &mut Vec<u16>) -> bool {
    if starts_ascii_ci(s, br"\\?\UNC\") {
        s.drain(2..8);
    } else if starts_ascii_ci(s, br"\\?\") && drive_spec(&s[4..]) {
        s.drain(..4);
    } else {
        return false;
    }
    true
}

pub unsafe extern "win64" fn PathCchStripPrefix(path: LPWSTR, size: usize) -> HRESULT {
    let Some(mut s) = path_buffer(path, size) else { return E_INVALIDARG };
    if !strip_path_prefix(&mut s) { return S_FALSE; }
    write_path(path, &s);
    S_OK
}

fn check_path_flags(flags: u32) -> Result<(), HRESULT> {
    let force = PATHCCH_FORCE_ENABLE_LONG_NAME_PROCESS | PATHCCH_FORCE_DISABLE_LONG_NAME_PROCESS;
    let allowed = PATHCCH_ALLOW_LONG_PATHS | force | PATHCCH_DO_NOT_NORMALIZE_SEGMENTS
        | PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH | PATHCCH_ENSURE_TRAILING_SLASH;
    let long = flags & PATHCCH_ALLOW_LONG_PATHS != 0;
    if flags & !allowed != 0 || flags & force == force || (flags & force != 0 && !long)
        || (long && flags & PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH != 0)
    {
        Err(E_INVALIDARG)
    } else {
        Ok(())
    }
}

fn canonicalize_pathcch(s: &[u16], flags: u32, combined: bool) -> Result<Vec<u16>, HRESULT> {
    check_path_flags(flags)?;
    let extended = flags & PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH != 0;
    let normalize = !extended && flags & PATHCCH_DO_NOT_NORMALIZE_SEGMENTS == 0;
    if s.len() >= PATHCCH_MAX_CCH || (s.len() >= MAX_PATH_CCH && !extended && flags & PATHCCH_ALLOW_LONG_PATHS == 0) {
        return Err(HRESULT_FILENAME_EXCED_RANGE);
    }
    // Preserve the existing CombineEx policy of keeping parent traversals
    // inside the share root and normalizing each segment of a joined path.
    let mut i = if combined { pathcch_root_len(s).unwrap_or(0) } else { root_prefix_len(s) };
    let mut result = s[..i].to_vec();
    if strip_path_prefix(&mut result) && drive_spec(&result) && result.len() == 2 {
        result.push(BACKSLASH);
    }
    let mut root = result.len();
    while i < s.len() {
        let start = i;
        i += s[i..].iter().position(|&c| c == BACKSLASH).unwrap_or(s.len() - i);
        let part = &s[start..i];
        let boundary = result.is_empty() || result.last() == Some(&BACKSLASH);
        if boundary && (part == [DOT] || part == [DOT, DOT]) {
            // Drop the separator on just one side of the removed component.
            if result.len() > root && result.last() == Some(&BACKSLASH) {
                result.pop();
                if part.len() == 2 {
                    let prev = result.iter().rposition(|&c| c == BACKSLASH).unwrap_or(0);
                    result.truncate(prev.max(root));
                }
            } else if i < s.len() {
                i += 1;
                continue;
            }
            if result.len() == 2 && drive_spec(&result) {
                result.push(BACKSLASH);
                root = 3;
            }
            if result.len() == root && result.last() == Some(&BACKSLASH) && i < s.len() {
                i += 1;
                continue;
            }
        } else {
            let mut end = part.len();
            if normalize && (combined || i == s.len()) {
                while end != 0 && (part[end - 1] == DOT || (combined && part[end - 1] == b' ' as u16)) {
                    if end > 1 && part[end - 1] == DOT && part[end - 2] == b'*' as u16 {
                        break;
                    }
                    end -= 1;
                }
            }
            result.extend_from_slice(&part[..end]);
            if end < part.len() && result.len() == 2 && result[1] == b':' as u16 {
                result.push(BACKSLASH);
            }
        }
        if i < s.len() {
            result.push(BACKSLASH);
            i += 1;
        }
    }
    if result.is_empty() {
        result.push(BACKSLASH);
    }
    if (extended || result.len() >= MAX_PATH_CCH) && flags & PATHCCH_FORCE_ENABLE_LONG_NAME_PROCESS == 0 {
        if drive_spec(&result) {
            result.splice(..0, r"\\?\".encode_utf16());
        } else if combined && unc_server_offset(&result) == Some(2) {
            result.splice(..2, r"\\?\UNC\".encode_utf16());
        }
    }
    if flags & PATHCCH_ENSURE_TRAILING_SLASH != 0 && result.last() != Some(&BACKSLASH) {
        result.push(BACKSLASH);
    }
    if result.len() >= PATHCCH_MAX_CCH { Err(HRESULT_FILENAME_EXCED_RANGE) } else { Ok(result) }
}

unsafe fn path_input(path: LPCWSTR) -> Result<Vec<u16>, HRESULT> {
    if path.is_null() { return Err(E_INVALIDARG); }
    path_buffer(path, PATHCCH_MAX_CCH).ok_or(HRESULT_FILENAME_EXCED_RANGE)
}

unsafe fn combine_pathcch(first: LPCWSTR, more: LPCWSTR, flags: u32, append: bool) -> Result<Vec<u16>, HRESULT> {
    check_path_flags(flags)?;
    if first.is_null() || more.is_null() {
        return canonicalize_pathcch(&path_input(if first.is_null() { more } else { first })?, flags, false);
    }
    let mut base = path_input(first)?;
    let mut tail = path_input(more)?;
    // Support mixed DOS separators in the same way as the existing CombineEx.
    for unit in base.iter_mut().chain(tail.iter_mut()) {
        if *unit == b'/' as u16 { *unit = BACKSLASH; }
    }
    if drive_spec(&tail) || tail.starts_with(&[BACKSLASH, BACKSLASH]) {
        base = tail;
        strip_path_prefix(&mut base);
        if base.len() == 2 && drive_spec(&base) {
            base.push(BACKSLASH);
        }
    } else {
        strip_path_prefix(&mut base);
        let mut rest = tail.as_slice();
        let rooted = rest.first() == Some(&BACKSLASH);
        if rooted {
            if !append { base.truncate(pathcch_strip_len(&base).unwrap_or(0)); }
            rest = &rest[1..];
        }
        if (!rest.is_empty() || (rooted && !append)) && !base.is_empty() && base.last() != Some(&BACKSLASH) {
            base.push(BACKSLASH);
        }
        base.extend_from_slice(rest);
    }
    canonicalize_pathcch(&base, flags, true)
}

unsafe fn allocate_path(result: Result<Vec<u16>, HRESULT>, out: *mut LPWSTR) -> HRESULT {
    let s = match result {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    // PathAlloc* results are released with LocalFree by the caller.
    let mem = super::memory::LocalAlloc(0, (s.len() + 1) * 2).cast::<u16>();
    if mem.is_null() { return E_OUTOFMEMORY; }
    write_path(mem, &s);
    out.write_unaligned(mem);
    S_OK
}

pub unsafe extern "win64" fn PathAllocCanonicalize(path: LPCWSTR, flags: u32, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    out.write_unaligned(std::ptr::null_mut());
    allocate_path(path_input(path).and_then(|s| canonicalize_pathcch(&s, flags, false)), out)
}

pub unsafe extern "win64" fn PathAllocCombine(first: LPCWSTR, more: LPCWSTR, flags: u32, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    out.write_unaligned(std::ptr::null_mut());
    allocate_path(combine_pathcch(first, more, flags, false), out)
}

unsafe fn canonicalize_into(out: LPWSTR, size: usize, input: LPCWSTR, flags: u32, legacy: bool) -> HRESULT {
    if out.is_null() || size == 0 { return E_INVALIDARG; }
    let s = match path_input(input) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let absolute_drive = drive_spec(&s) && s.get(2) == Some(&BACKSLASH);
    if legacy && !absolute_drive && s.len() > MAX_PATH_CCH - 4 {
        return HRESULT_FILENAME_EXCED_RANGE;
    }
    let mut value = match canonicalize_pathcch(&s, flags, false) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if value.len() >= size {
        return if value.len() > MAX_PATH_CCH - 4 && !absolute_drive && s.first() != Some(&BACKSLASH) {
            HRESULT_FILENAME_EXCED_RANGE
        } else {
            STRSAFE_E_INSUFFICIENT_BUFFER
        };
    }
    if size > 3 && value.len() == 2 && drive_spec(&value) {
        value.push(BACKSLASH);
    }
    write_path(out, &value);
    S_OK
}

pub unsafe extern "win64" fn PathCchCanonicalize(out: LPWSTR, size: usize, input: LPCWSTR) -> HRESULT {
    canonicalize_into(out, size, input, 0, true)
}

pub unsafe extern "win64" fn PathCchCanonicalizeEx(out: LPWSTR, size: usize, input: LPCWSTR, flags: u32) -> HRESULT {
    canonicalize_into(out, size, input, flags, false)
}

pub unsafe extern "win64" fn PathCchCombine(out: LPWSTR, size: usize, first: LPCWSTR, more: LPCWSTR) -> HRESULT {
    PathCchCombineEx(out, size, first, more, 0)
}

pub unsafe extern "win64" fn PathCchCombineEx(
    out: LPWSTR, size: usize, first: LPCWSTR, more: LPCWSTR, flags: u32,
) -> HRESULT {
    if out.is_null() || !(1..=PATHCCH_MAX_CCH).contains(&size) { return E_INVALIDARG; }
    let hr = match combine_pathcch(first, more, flags, false) {
        Ok(s) if s.len() < size => {
            write_path(out, &s);
            return S_OK;
        }
        Ok(_) => STRSAFE_E_INSUFFICIENT_BUFFER,
        Err(hr) => hr,
    };
    out.write_unaligned(0);
    hr
}

pub unsafe extern "win64" fn PathCchAppend(path: LPWSTR, size: usize, more: LPCWSTR) -> HRESULT {
    PathCchAppendEx(path, size, more, 0)
}

pub unsafe extern "win64" fn PathCchAppendEx(path: LPWSTR, size: usize, more: LPCWSTR, flags: u32) -> HRESULT {
    if path_buffer(path, size).is_none() { return E_INVALIDARG; }
    // Append leaves its input untouched on failure, unlike Combine.
    match combine_pathcch(path, more, flags, true) {
        Ok(s) if s.len() < size => {
            write_path(path, &s);
            S_OK
        }
        Ok(_) => STRSAFE_E_INSUFFICIENT_BUFFER,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_types_and_numeric_locale_accept_unaligned_guests() {
        #[repr(align(8))]
        struct Buffer([u8; 24]);
        let mut raw = Buffer([0xcd; 24]);
        unsafe {
            let src = raw.0.as_mut_ptr().add(1).cast::<u16>();
            let dst = raw.0.as_mut_ptr().add(9).cast::<u16>();
            src.write_unaligned(b'A' as u16);
            src.add(1).write_unaligned(b'7' as u16);
            src.add(2).write_unaligned(0);
            assert_eq!(GetStringTypeW(1, src, -1, dst), TRUE);
            assert_eq!(read_wide_slice(dst, 3), [ctype1(65), ctype1(55), ctype1(0)]);
            assert_eq!(GetStringTypeA(0x409, 1, b"5".as_ptr(), 1, dst), TRUE);
            assert_eq!(dst.read_unaligned(), ctype1(53));
            let number = raw.0.as_mut_ptr().add(17).cast::<u16>();
            assert_eq!(GetLocaleInfoW(0x409, LOCALE_RETURN_NUMBER | 1, number, 2), 2);
            assert_eq!(number.cast::<u32>().read_unaligned(), 0x409);
            for index in [0, 7, 8, 15, 16, 21] {
                assert_eq!(raw.0[index], 0xcd);
            }
        }
    }

    #[test]
    fn ansi_character_types_count_converted_units_and_keep_trailing_guards() {
        #[repr(align(2))]
        struct Buffer([u8; 10]);
        let mut buf = Buffer([0xcd; 10]);
        unsafe {
            let out = buf.0.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetStringTypeA(0x411, 1, b"\x82\xa0A\0".as_ptr(), -1, out), TRUE);
            assert_eq!(read_wide_slice(out, 3), [C1_ALPHA | C1_DEFINED, ctype1(65), ctype1(0)]);
            assert_eq!(out.add(3).read_unaligned(), 0xcdcd);
            buf.0.fill(0xcd);
            assert_eq!(GetStringTypeExA(0x407, 1, b"\xe9".as_ptr(), 1, out), TRUE);
            assert_eq!(out.read_unaligned(), C1_LOWER | C1_ALPHA | C1_DEFINED);
            assert_eq!(GetStringTypeA(GetSystemDefaultLCID(), 1, "é".as_ptr(), 2, out), TRUE);
            assert_eq!(out.read_unaligned(), ctype1(0xe9));
            assert_eq!(out.add(1).read_unaligned(), 0xcdcd);
            let before = buf.0;
            for (ty, len) in [(3, 1), (1, -2)] {
                assert_eq!(GetStringTypeExA(0x407, ty, b"z".as_ptr(), len, out), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(GetStringTypeW(ty, &65, len, out), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(buf.0, before);
        }
    }

    #[test]
    fn thread_ui_language_tracks_the_preferred_list_and_query_does_not_reset_it() {
        use std::ptr::null_mut;
        const MUI_LANGUAGE_NAME: u32 = 8;
        const THREAD_NAMES: u32 = MUI_LANGUAGE_NAME | 0x40;
        struct Restore(Vec<u16>);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe { SetThreadPreferredUILanguages(MUI_LANGUAGE_NAME, self.0.as_ptr(), null_mut()) };
            }
        }

        unsafe {
            let mut size = 0;
            assert_eq!(GetThreadPreferredUILanguages(THREAD_NAMES, null_mut(), null_mut(), &mut size), TRUE);
            let mut saved = vec![0; size as usize];
            assert_eq!(GetThreadPreferredUILanguages(THREAD_NAMES, null_mut(), saved.as_mut_ptr(), &mut size), TRUE);
            let _restore = Restore(saved);
            let locale = GetThreadLocale();
            let pair = to_wide_z("fr-BE\0de-DE\0");
            assert_eq!(SetThreadPreferredUILanguages(MUI_LANGUAGE_NAME, pair.as_ptr(), null_mut()), TRUE);
            assert_eq!(GetThreadUILanguage(), 0x080c);
            assert_eq!(SetThreadUILanguage(0), 0x080c);
            assert_eq!(SetThreadUILanguage(0x0813), 0x0813);
            assert_eq!(SetThreadUILanguage(0), 0x0813);
            let mut one = [0u16; 12];
            let mut count = 0;
            let mut size = one.len() as u32;
            assert_eq!(GetThreadPreferredUILanguages(THREAD_NAMES, &mut count, one.as_mut_ptr(), &mut size), TRUE);
            assert_eq!((count, size, &one[..7]), (1, 7, to_wide_z("nl-BE\0").as_slice()));
            assert_eq!(SetThreadUILanguage(0xffff), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetThreadUILanguage(), 0x0813);
            assert_eq!(GetThreadLocale(), locale);
        }
    }

    #[test]
    fn locale_enumeration_stops_on_false_with_dirty_upper_register_bits() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        // Wine 12 include/winnls.h declares all three callbacks as returning
        // BOOL. Only EAX is defined, even if the caller can see all of RAX.
        unsafe extern "win64" fn stop(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0xcccc_dddd_0000_0000
        }

        let callback = stop as *const () as u64;
        for name in ["EnumSystemLocalesA", "EnumSystemLocalesW", "EnumSystemLocalesEx"] {
            let entry = crate::lookup("kernel32.dll", name).unwrap();
            let result = unsafe { crate::call_guest8(entry as usize, callback, 0, 0, 0, 0, 0, 0, 0) };
            assert_eq!(result as BOOL, TRUE, "{name}");
            assert_eq!(CALLS.swap(0, Ordering::Relaxed), 1, "{name}");
        }
    }

    #[test]
    fn code_pages_accept_odd_wchar_input_output_and_default_flag() {
        #[repr(align(8))]
        struct Buffer([u8; 40]);
        let source = "é𐐀\0x";
        let n = source.len() as i32;
        let mut raw = Buffer([0xcdu8; 40]);
        unsafe {
            let wide = raw.0.as_mut_ptr().add(1).cast::<u16>();
            let used = raw.0.as_mut_ptr().add(21).cast::<BOOL>();
            let mut dst = [0xabu8; 16];
            let null = std::ptr::null();
            assert_eq!(MultiByteToWideChar(CP_UTF8, 0, source.as_ptr(), n, wide, 5), 5);
            assert_eq!(read_wide_slice(wide, 5), to_wide(source));
            assert_eq!(WideCharToMultiByte(CP_UTF8, 0, wide, 5, dst.as_mut_ptr(), 16, null, used), n);
            assert_eq!(&dst[..n as usize], source.as_bytes());
            assert_eq!(used.read_unaligned(), FALSE);
            assert_eq!(WideCharToMultiByte(CP_UTF8, 0, wide, -1, std::ptr::null_mut(), 0, null, used), n - 1);
            assert_eq!((raw.0[0], raw.0[11], raw.0[20], raw.0[25]), (0xcd, 0xcd, 0xcd, 0xcd));

            let copy = raw.0.as_mut_ptr().add(27).cast::<u16>();
            assert_eq!(lstrcpynW(copy, wide, 4), copy);
            assert_eq!(lstrcmpW(copy, wide), 0);
            assert_eq!(lstrcpyW(copy, wide), copy);
            assert_eq!(CompareStringW(0x409, 0, copy, 4, wide, 4), CSTR_EQUAL);

            wide.add(1).write_unaligned(0x5aa5);
            assert_eq!(MultiByteToWideChar(CP_UTF8, 0, source.as_ptr(), -1, wide, 1), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((wide.read_unaligned(), wide.add(1).read_unaligned()), ('é' as u16, 0x5aa5));
            wide.write_unaligned(0xd800);
            assert_eq!(WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, 1, dst.as_mut_ptr(), 16, null, used), 0);
            assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert_eq!(MultiByteToWideChar(CP_UTF8, 0, source.as_ptr(), -1, std::ptr::null_mut(), 8), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn mb_roundtrip() {
        unsafe {
            let src = "héllo\0";
            let n = MultiByteToWideChar(CP_UTF8, 0, src.as_ptr(), -1, std::ptr::null_mut(), 0);
            assert_eq!(n, 6);
            let mut w = vec![0u16; n as usize];
            MultiByteToWideChar(CP_UTF8, 0, src.as_ptr(), -1, w.as_mut_ptr(), n);
            let m = WideCharToMultiByte(CP_UTF8, 0, w.as_ptr(), -1, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut());
            assert_eq!(m as usize, src.len());
            // MB_ERR_INVALID_CHARS
            let bad = [0xFFu8, 0];
            assert_eq!(MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bad.as_ptr(), -1, std::ptr::null_mut(), 0), 0);
        }
    }
    #[test]
    fn ansi_comparison_and_mapping_use_locale_code_pages_and_validate_flags() {
        unsafe {
            for (id, a, b) in [
                (0x0407, &b"\xc0"[..], &b"\xc1"[..]),
                (0x0411, &b"\x82\xa0"[..], &b"\x82\xa2"[..]),
            ] {
                // Malformed UTF-8 would collapse both strings into identical
                // sequences of replacement characters. The selected Windows
                // encoding instead distinguishes these accents and kana.
                let cmp = CompareStringA(id, 0, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32);
                assert!(matches!(cmp, CSTR_LESS_THAN | CSTR_GREATER_THAN), "{id:x}");
            }
            let empty = b"\0".as_ptr();
            assert_eq!(CompareStringA(0x409, 0, empty, -1, empty, 0), CSTR_EQUAL);
            assert_eq!(CompareStringA(0x409, SORT_DIGITSASNUMBERS, empty, -1, empty, -1), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            let w = to_wide_z("a");
            assert_eq!(CompareStringW(0x409, 0x8000_0000, w.as_ptr(), -1, w.as_ptr(), -1), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            let mut buf = [0xabu8; 8];
            let dp = buf.as_mut_ptr().add(1);
            for (id, flags, lower, upper) in [
                (0x0407, 0, &b"\xe9\0"[..], &b"\xc9\0"[..]),
                (0x0407, LOCALE_USE_CP_ACP, "é\0".as_bytes(), "É\0".as_bytes()),
                (0x0409, 0, "é\0".as_bytes(), "É\0".as_bytes()),
                (0x0411, 0, &b"\x82\x81\0"[..], &b"\x82\x60\0"[..]),
            ] {
                buf.fill(0xab);
                let flags = flags | LCMAP_UPPERCASE;
                let n = LCMapStringA(id, flags, lower.as_ptr(), -1, std::ptr::null_mut(), 0);
                assert_eq!(n as usize, upper.len(), "{id:x}");
                assert_eq!(LCMapStringA(id, flags, lower.as_ptr(), -1, dp, n), n);
                assert_eq!(&buf[1..=n as usize], upper);
                assert_eq!((buf[0], buf[1 + n as usize]), (0xab, 0xab));
                buf.fill(0xab);
                assert_eq!(LCMapStringA(id, flags, lower.as_ptr(), -1, dp, n - 1), 0);
                assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(&buf[1..n as usize], &upper[..upper.len() - 1]);
                assert_eq!(buf[n as usize], 0xab);
            }
            assert_eq!(LCMapStringA(0x409, LCMAP_SORTKEY, dp, 1, dp, 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
        }
    }

    #[test]
    fn compare() {
        let w = |s: &str| to_wide(s);
        assert_eq!(compare_linguistic(&w("apple"), &w("Apple"), 0), Ordering::Less);
        assert_eq!(compare_linguistic(&w("apple"), &w("APPLE"), NORM_IGNORECASE), Ordering::Equal);
        assert_eq!(compare_linguistic(&w("b"), &w("A"), 0), Ordering::Greater);
        let ka = sort_key(&w("apple"), 0);
        let kb = sort_key(&w("Apple"), 0);
        let kc = sort_key(&w("b"), 0);
        assert!(ka < kb && kb < kc);

        // Windows word sort (flags = 0) vs string sort (SORT_STRINGSORT = 0x1000) via ICU:
        // word sort treats '-' and '\'' as 4th-level tie-breakers so "co-op" > "con" and
        // "coop" < "co-op", while other punctuation ("a!b" < "ab") keeps primary weight.
        assert_eq!(compare_for_locale("en_US", &w("co-op"), &w("con"), 0), Ordering::Greater);
        assert_eq!(compare_for_locale("en_US", &w("coop"), &w("co-op"), 0), Ordering::Less);
        assert_eq!(compare_for_locale("en_US", &w("a'b"), &w("a-b"), 0), Ordering::Less);
        assert_eq!(compare_for_locale("en_US", &w("a!b"), &w("ab"), 0), Ordering::Less);
        assert_eq!(compare_for_locale("en_US", &w("co-op"), &w("con"), SORT_STRINGSORT), Ordering::Less);
        assert_eq!(compare_for_locale("en_US", &w("co-op"), &w("coop"), NORM_IGNORESYMBOLS), Ordering::Equal);

        // Sort keys must match compare_for_locale 1-to-1 in both word sort and string sort.
        let k_coop_w = sort_key_for_locale("en_US", &w("coop"), 0);
        let k_co_op_w = sort_key_for_locale("en_US", &w("co-op"), 0);
        let k_con_w = sort_key_for_locale("en_US", &w("con"), 0);
        assert!(k_con_w < k_coop_w && k_coop_w < k_co_op_w);
        assert!(!k_co_op_w[..k_co_op_w.len() - 1].contains(&0));
        let k_co_op_s = sort_key_for_locale("en_US", &w("co-op"), SORT_STRINGSORT);
        let k_con_s = sort_key_for_locale("en_US", &w("con"), SORT_STRINGSORT);
        assert!(k_co_op_s < k_con_s);
    }
    #[test]
    fn date_picture() {
        let st = SYSTEMTIME { wYear: 2023, wMonth: 10, wDayOfWeek: 5, wDay: 27, wHour: 13, wMinute: 5, wSecond: 9, wMilliseconds: 0 };
        let format_picture = |pic: &str, date: bool| unsafe {
            let mut buf = [0u16; 64];
            let fmt = to_wide_z(pic);
            let n = if date {
                GetDateFormatW(LCID_EN_US, 0, &st, fmt.as_ptr(), buf.as_mut_ptr(), 64)
            } else {
                GetTimeFormatW(LCID_EN_US, 0, &st, fmt.as_ptr(), buf.as_mut_ptr(), 64)
            };
            assert!(n > 0);
            from_wide(buf.as_ptr())
        };
        assert_eq!(format_picture("dddd, MMMM d, yyyy", true), "Friday, October 27, 2023");
        assert_eq!(format_picture("h:mm:ss tt", false), "1:05:09 PM");
        assert_eq!(format_picture("'at' HH", false), "at 13");
    }
    #[test]
    fn path_cch_extensions_and_separators_are_bounded_and_unaligned() {
        unsafe {
            let mut storage = [0xabu8; 67];
            let path = storage.as_mut_ptr().add(1).cast::<u16>();
            let mut slots = [0xccu8; 19];
            let end = slots.as_mut_ptr().add(1).cast::<LPWSTR>();
            let remaining = slots.as_mut_ptr().add(10).cast::<usize>();
            write_wide_z(path, 32, r"C:\dir.name\leaf");
            let base = wcslen(path);
            assert_eq!(PathCchFindExtension(path, base, end.cast()), E_INVALIDARG);
            assert!(end.read_unaligned().is_null());
            assert_eq!(PathCchFindExtension(path, base + 1, end.cast()), S_OK);
            assert_eq!(end.read_unaligned(), path.add(base));
            let ext = to_wide_z("dat");
            assert_eq!(PathCchAddExtension(path, base + 4, ext.as_ptr()), STRSAFE_E_INSUFFICIENT_BUFFER);
            assert_eq!(PathCchAddExtension(path, base + 5, ext.as_ptr()), S_OK);
            assert_eq!(PathCchAddExtension(path, 32, ext.as_ptr()), S_FALSE);
            assert_eq!(PathCchFindExtension(path, 32, end.cast()), S_OK);
            assert_eq!(from_wide(end.read_unaligned()), ".dat");
            assert_eq!(PathCchRenameExtension(path, 32, to_wide_z(".gz").as_ptr()), S_OK);
            assert_eq!(from_wide(path), r"C:\dir.name\leaf.gz");
            assert_eq!(PathCchRemoveExtension(path, 32), S_OK);
            assert_eq!(PathCchRemoveExtension(path, 32), S_FALSE);
            assert_eq!(PathCchAddExtension(path, 32, to_wide_z("bad.ext").as_ptr()), E_INVALIDARG);
            assert_eq!(PathCchAddBackslashEx(path, base + 1, end, remaining), STRSAFE_E_INSUFFICIENT_BUFFER);
            assert!(end.read_unaligned().is_null());
            assert_eq!(remaining.read_unaligned(), 0);
            assert_eq!(PathCchAddBackslashEx(path, 32, end, remaining), S_OK);
            assert_eq!(end.read_unaligned(), path.add(base + 1));
            assert_eq!(remaining.read_unaligned(), 32 - base - 1);
            assert_eq!(PathCchAddBackslash(path, 32), S_FALSE);
            assert_eq!(PathCchRemoveBackslashEx(path, 32, end, remaining), S_OK);
            assert_eq!(end.read_unaligned(), path.add(base));
            assert_eq!(remaining.read_unaligned(), 32 - base);
            assert_eq!(PathCchRemoveFileSpec(path, 32), S_OK);
            assert_eq!(from_wide(path), r"C:\dir.name");
            assert_eq!(PathCchStripToRoot(path, 32), S_OK);
            assert_eq!(PathCchRemoveBackslash(path, 32), S_FALSE);
            assert_eq!(from_wide(path), r"C:\");
            assert_eq!(storage[0], 0xab);
            assert_eq!(&storage[65..], &[0xab, 0xab]);
        }
    }

    #[test]
    fn path_cch_unc_volume_and_qualified_names() {
        unsafe {
            for (name, root, server_offset) in [
                (r"C:", FALSE, 0), (r"C:\", TRUE, 0), (r"\\server\share", TRUE, 2),
                (r"\\server\share\", FALSE, 2), (r"\\?\unc\server\share", TRUE, 8),
                (r"\\?\Volume{e51a1864-6f2d-4019-b73d-f4e60e600c26}\", TRUE, 0),
                (r"\\?\Volume{invalid}\", FALSE, 0),
            ] {
                let s = to_wide_z(name);
                let mut server = s.as_ptr();
                assert_eq!(PathCchIsRoot(s.as_ptr()), root, "{name}");
                assert_eq!(PathIsUNCEx(s.as_ptr(), &mut server), (server_offset > 0) as BOOL);
                assert_eq!(server, if server_offset == 0 { std::ptr::null() } else { s.as_ptr().add(server_offset) });
            }
            let mut unc = to_wide_z(r"\\?\UNC\server\share\child");
            assert_eq!(PathCchStripPrefix(unc.as_mut_ptr(), unc.len()), S_OK);
            assert_eq!(from_wide(unc.as_ptr()), r"\\server\share\child");
            assert_eq!(PathCchStripPrefix(unc.as_mut_ptr(), unc.len()), S_FALSE);
            assert_eq!(PathCchStripToRoot(unc.as_mut_ptr(), unc.len()), S_OK);
            assert_eq!(from_wide(unc.as_ptr()), r"\\server\share");
            assert_eq!(PathCchStripToRoot(unc.as_mut_ptr(), unc.len()), S_FALSE);
        }
    }

    #[test]
    fn path_cch_join_append_and_local_alloc_ownership() {
        unsafe {
            let mut out = [0u16; 40];
            let base = to_wide_z(r"C:\a\b");
            let more = to_wide_z(r"\file");
            assert_eq!(PathCchCombine(out.as_mut_ptr(), 40, base.as_ptr(), more.as_ptr()), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"C:\file");
            assert_eq!(PathCchAppend(out.as_mut_ptr(), 8, more.as_ptr()), STRSAFE_E_INSUFFICIENT_BUFFER);
            assert_eq!(from_wide(out.as_ptr()), r"C:\file");
            assert_eq!(PathCchAppendEx(out.as_mut_ptr(), 40, more.as_ptr(), PATHCCH_ENSURE_TRAILING_SLASH), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"C:\file\file\");
            let mut unpaired = to_wide(r"C:\dir\..\");
            unpaired.extend([0xd800, 0]);
            assert_eq!(PathCchCanonicalize(out.as_mut_ptr(), 40, unpaired.as_ptr()), S_OK);
            assert_eq!(&out[..5], &[67, 58, 92, 0xd800, 0]);
            assert_eq!(PathCchCanonicalizeEx(out.as_mut_ptr(), 40, base.as_ptr(), 2), E_INVALIDARG);
            assert_eq!(&out[..5], &[67, 58, 92, 0xd800, 0]);
            let mut allocated = std::ptr::null_mut();
            assert_eq!(PathAllocCanonicalize(to_wide_z("").as_ptr(), 0, &mut allocated), S_OK);
            assert_eq!(from_wide(allocated), r"\");
            assert!(super::super::memory::LocalFree(allocated.cast()).is_null());
            assert_eq!(PathAllocCombine(base.as_ptr(), more.as_ptr(), 0, &mut allocated), S_OK);
            assert_eq!(from_wide(allocated), r"C:\file");
            assert!(super::super::memory::LocalFree(allocated.cast()).is_null());
            assert_eq!(PathAllocCombine(std::ptr::null(), std::ptr::null(), 0, &mut allocated), E_INVALIDARG);
            assert!(allocated.is_null());
        }
    }

    #[test]
    fn path_cch_skip_root_and_combine() {
        unsafe {
            let p1 = to_wide_z("C:\\Users\\alice\\file.txt");
            let mut end: LPCWSTR = std::ptr::null();
            assert_eq!(PathCchSkipRoot(p1.as_ptr(), &mut end), S_OK);
            assert_eq!(from_wide(end), "Users\\alice\\file.txt");

            let unc = to_wide_z("\\\\server\\share\\dir\\a.bin");
            assert_eq!(PathCchSkipRoot(unc.as_ptr(), &mut end), S_OK);
            assert_eq!(from_wide(end), "dir\\a.bin");

            let ext_unc = to_wide_z("\\\\?\\UNC\\srv\\shr\\sub");
            assert_eq!(PathCchSkipRoot(ext_unc.as_ptr(), &mut end), S_OK);
            assert_eq!(from_wide(end), "sub");

            let rel = to_wide_z("relative\\path");
            assert_eq!(PathCchSkipRoot(rel.as_ptr(), &mut end), E_INVALIDARG);
            assert!(end.is_null());

            let mut out = [0u16; 512];
            let base = to_wide_z("C:\\Games\\App\\bin");
            let more = to_wide_z("..\\data\\./cfg.ini");
            assert_eq!(PathCchCombineEx(out.as_mut_ptr(), out.len(), base.as_ptr(), more.as_ptr(), 0), S_OK);
            assert_eq!(from_wide(out.as_ptr()), "C:\\Games\\App\\data\\cfg.ini");

            // Leading single backslash keeps root of pszPathIn
            let root_rel = to_wide_z("\\Windows\\System32");
            assert_eq!(
                PathCchCombineEx(out.as_mut_ptr(), out.len(), base.as_ptr(), root_rel.as_ptr(), PATHCCH_ENSURE_TRAILING_SLASH),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "C:\\Windows\\System32\\");

            // Extended length prefix
            assert_eq!(
                PathCchCombineEx(out.as_mut_ptr(), out.len(), base.as_ptr(), more.as_ptr(), PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "\\\\?\\C:\\Games\\App\\data\\cfg.ini");

            // Insufficient buffer
            let mut tiny = [0u16; 8];
            assert_eq!(
                PathCchCombineEx(tiny.as_mut_ptr(), tiny.len(), base.as_ptr(), more.as_ptr(), 0),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(tiny[0], 0);

            // Empty string & null input rejected cleanly.
            let empty = to_wide_z("");
            let mut empty_end: LPCWSTR = p1.as_ptr();
            assert_eq!(PathCchSkipRoot(empty.as_ptr(), &mut empty_end), E_INVALIDARG);
            assert!(empty_end.is_null());
            assert_eq!(PathCchSkipRoot(std::ptr::null(), &mut empty_end), E_INVALIDARG);
            assert!(empty_end.is_null());

            // Unaligned (odd-byte) guest UTF-16 buffers AND odd-aligned ppsz_root_end out-pointer
            // across drive, UNC, extended UNC, lone backslash, empty, and unpaired surrogate units.
            let mut raw_buf = [0xAAu8; 256];
            let mut raw_out_ptr = [0x55u8; 16];
            let odd_out_ptr = raw_out_ptr.as_mut_ptr().add(1) as *mut LPCWSTR;

            let write_odd_units = |buf: &mut [u8], units: &[u16]| -> LPCWSTR {
                let dst = buf.as_mut_ptr().add(1);
                for (i, &u) in units.iter().enumerate() {
                    std::ptr::write_unaligned(dst.add(i * 2) as *mut u16, u);
                }
                std::ptr::write_unaligned(dst.add(units.len() * 2) as *mut u16, 0u16);
                dst as LPCWSTR
            };

            // Odd-aligned drive path + unpaired surrogate (0xD800) preserved without loss.
            let mut drive_units = to_wide("C:\\dir\\");
            drive_units.push(0xD800);
            drive_units.extend(to_wide("tail.txt"));
            let odd_in = write_odd_units(&mut raw_buf, &drive_units);
            assert_eq!(PathCchSkipRoot(odd_in, odd_out_ptr), S_OK);
            let got_ptr = std::ptr::read_unaligned(odd_out_ptr);
            assert_eq!(got_ptr as usize, (odd_in as usize) + 3 * 2);
            let got_units = crate::strings::read_wide_units_z(got_ptr, 64);
            assert_eq!(got_units, drive_units[3..]);

            // Odd-aligned drive-relative `D:foo` skips 2 code units (`D:`).
            let drive_rel = to_wide("D:foo");
            let odd_in = write_odd_units(&mut raw_buf, &drive_rel);
            assert_eq!(PathCchSkipRoot(odd_in, odd_out_ptr), S_OK);
            let got_ptr = std::ptr::read_unaligned(odd_out_ptr);
            assert_eq!(got_ptr as usize, (odd_in as usize) + 2 * 2);
            assert_eq!(crate::strings::read_wide_z(got_ptr, 64), "foo");

            // Odd-aligned UNC `\\srv\shr\rest` skips `\\srv\shr\`.
            let unc_units = to_wide("\\\\srv\\shr\\rest");
            let odd_in = write_odd_units(&mut raw_buf, &unc_units);
            assert_eq!(PathCchSkipRoot(odd_in, odd_out_ptr), S_OK);
            let got_ptr = std::ptr::read_unaligned(odd_out_ptr);
            assert_eq!(got_ptr as usize, (odd_in as usize) + 10 * 2);
            assert_eq!(crate::strings::read_wide_z(got_ptr, 64), "rest");

            // Odd-aligned extended UNC `\\?\UNC\host\share\leaf`.
            let ext_unc_units = to_wide("\\\\?\\UNC\\host\\share\\leaf");
            let odd_in = write_odd_units(&mut raw_buf, &ext_unc_units);
            assert_eq!(PathCchSkipRoot(odd_in, odd_out_ptr), S_OK);
            let got_ptr = std::ptr::read_unaligned(odd_out_ptr);
            assert_eq!(got_ptr as usize, (odd_in as usize) + 19 * 2);
            assert_eq!(crate::strings::read_wide_z(got_ptr, 64), "leaf");

            // Odd-aligned empty string fails and writes NULL to odd_out_ptr.
            let odd_empty = write_odd_units(&mut raw_buf, &[]);
            assert_eq!(PathCchSkipRoot(odd_empty, odd_out_ptr), E_INVALIDARG);
            assert!(std::ptr::read_unaligned(odd_out_ptr).is_null());

            // PathCchCombineEx with odd-aligned inputs AND odd-aligned output buffer.
            let mut raw_in1 = [0u8; 64];
            let mut raw_in2 = [0u8; 64];
            let mut raw_comb = [0xCCu8; 128];
            let odd_base = write_odd_units(&mut raw_in1, &to_wide("C:\\Alpha\\Beta"));
            let odd_more = write_odd_units(&mut raw_in2, &to_wide("..\\Gamma\\file.bin"));
            let odd_comb = raw_comb.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(PathCchCombineEx(odd_comb, 60, odd_base, odd_more, 0), S_OK);
            assert_eq!(crate::strings::read_wide_z(odd_comb, 60), "C:\\Alpha\\Gamma\\file.bin");
        }
    }

    #[test]
    fn path_cch_combine_ex_dot_resolution_and_segment_normalization() {
        let cases: &[(&str, &str, u32, &str)] = &[
            // Exact "." and ".." always resolve, including with 0x8 and 0x10.
            ("C:\\Games\\App\\bin", "..\\data\\./cfg.ini", 0, "C:\\Games\\App\\data\\cfg.ini"),
            (
                "C:\\Games\\App\\bin",
                "..\\data\\./cfg.ini",
                PATHCCH_DO_NOT_NORMALIZE_SEGMENTS,
                "C:\\Games\\App\\data\\cfg.ini",
            ),
            (
                "C:\\Games\\App\\bin",
                "..\\data\\./cfg.ini",
                PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH,
                "\\\\?\\C:\\Games\\App\\data\\cfg.ini",
            ),
            // Trailing spaces and periods normalized by default, preserved by 0x8 and implied by 0x10.
            ("C:\\dir \\sub", "..\\file. . ", 0, "C:\\dir\\file"),
            (
                "C:\\dir \\sub",
                "..\\file. . ",
                PATHCCH_DO_NOT_NORMALIZE_SEGMENTS,
                "C:\\dir \\file. . ",
            ),
            (
                "C:\\dir \\sub",
                "..\\file. . ",
                PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH,
                "\\\\?\\C:\\dir \\file. . ",
            ),
            ("C:\\a\\b..", ".\\c...\\d ", 0, "C:\\a\\b\\c\\d"),
            (
                "C:\\a\\b..",
                ".\\c...\\d ",
                PATHCCH_DO_NOT_NORMALIZE_SEGMENTS,
                "C:\\a\\b..\\c...\\d ",
            ),
            // Windows wildcard rule: retain a single trailing period immediately after '*' only.
            ("C:\\a", "*...", 0, "C:\\a\\*."),
            ("C:\\a", "*.", 0, "C:\\a\\*."),
            ("C:\\a", "foo?. .", 0, "C:\\a\\foo?"),
            ("C:\\a", "foo?. .", PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, "C:\\a\\foo?. ."),
            ("C:\\a", "*...", PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, "C:\\a\\*..."),
            // Drive and UNC root boundaries preserved under default, 0x8, and 0x10.
            ("C:\\dir", "..\\..\\leaf", 0, "C:\\leaf"),
            ("C:\\dir", "..\\..\\leaf", PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, "C:\\leaf"),
            ("C:\\dir", "..\\..", PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, "C:\\"),
            ("\\\\srv\\shr\\dir", "..\\..\\leaf", 0, "\\\\srv\\shr\\leaf"),
            (
                "\\\\srv\\shr\\dir",
                "..\\..\\leaf",
                PATHCCH_DO_NOT_NORMALIZE_SEGMENTS,
                "\\\\srv\\shr\\leaf",
            ),
            (
                "\\\\srv\\shr\\dir",
                "..\\..\\leaf. ",
                PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH,
                "\\\\?\\UNC\\srv\\shr\\leaf. ",
            ),
            ("\\\\srv\\shr\\dir", "..\\..", PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, "\\\\srv\\shr\\"),
        ];

        unsafe {
            let mut out = [0u16; 512];
            for &(base, more, flags, expected) in cases {
                let base_w = to_wide_z(base);
                let more_w = to_wide_z(more);
                assert_eq!(
                    PathCchCombineEx(out.as_mut_ptr(), out.len(), base_w.as_ptr(), more_w.as_ptr(), flags),
                    S_OK,
                    "PathCchCombineEx({base:?}, {more:?}, {flags:#x})"
                );
                assert_eq!(
                    from_wide(out.as_ptr()),
                    expected,
                    "PathCchCombineEx({base:?}, {more:?}, {flags:#x})"
                );
            }
        }
    }

    #[test]
    fn lcmapstring_ex_hash_casing_and_transliteration() {
        unsafe {
            let en = to_wide_z("en-US");
            let s_hi = to_wide_z("Hello");
            let s_lo = to_wide_z("hello");

            // LCMAP_HASH returns 4 bytes and honors NORM_IGNORECASE.
            assert_eq!(
                LCMapStringEx(en.as_ptr(), LCMAP_HASH, s_hi.as_ptr(), -1, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                4
            );
            let mut h1 = 0u32;
            let mut h2 = 0u32;
            let mut h3 = 0u32;
            assert_eq!(
                LCMapStringEx(en.as_ptr(), LCMAP_HASH | NORM_IGNORECASE, s_hi.as_ptr(), -1, &mut h1 as *mut u32 as LPWSTR, 4, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                4
            );
            assert_eq!(
                LCMapStringEx(en.as_ptr(), LCMAP_HASH | NORM_IGNORECASE, s_lo.as_ptr(), -1, &mut h2 as *mut u32 as LPWSTR, 4, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                4
            );
            assert_eq!(
                LCMapStringEx(en.as_ptr(), LCMAP_HASH, s_hi.as_ptr(), -1, &mut h3 as *mut u32 as LPWSTR, 4, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                4
            );
            assert_eq!(h1, h2);
            // Insufficient buffer fails with ERROR_INSUFFICIENT_BUFFER.
            assert_eq!(
                LCMapStringEx(en.as_ptr(), LCMAP_HASH, s_hi.as_ptr(), -1, &mut h1 as *mut u32 as LPWSTR, 2, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            // LCMapStringA preserves raw 4-byte binary hash output without UTF-16->UTF-8 conversion.
            assert_eq!(LCMapStringA(0x0409, LCMAP_HASH, b"Hello\0".as_ptr(), -1, std::ptr::null_mut(), 0), 4);
            let mut ha = 0u32;
            assert_eq!(
                LCMapStringA(0x0409, LCMAP_HASH, b"Hello\0".as_ptr(), -1, &mut ha as *mut u32 as LPSTR, 4),
                4
            );
            assert_eq!(ha, h3);
            assert_eq!(
                LCMapStringA(0x0409, LCMAP_HASH, b"Hello\0".as_ptr(), -1, &mut ha as *mut u32 as LPSTR, 2),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            // Kana & Width & Chinese transliterations
            let mut out = [0u16; 64];
            let kata = to_wide_z("アイウ");
            let n = LCMapStringEx(en.as_ptr(), LCMAP_HIRAGANA, kata.as_ptr(), -1, out.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "あいう");

            let hira = to_wide_z("あいう");
            let n = LCMapStringEx(en.as_ptr(), LCMAP_KATAKANA, hira.as_ptr(), -1, out.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "アイウ");

            let fw = to_wide_z("ＡＢＣ１２３");
            let n = LCMapStringEx(en.as_ptr(), LCMAP_HALFWIDTH, fw.as_ptr(), -1, out.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "ABC123");

            let hw = to_wide_z("ABC");
            let n = LCMapStringEx(en.as_ptr(), LCMAP_FULLWIDTH, hw.as_ptr(), -1, out.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "ＡＢＣ");

            let trad = to_wide_z("繁體");
            let n = LCMapStringEx(en.as_ptr(), LCMAP_SIMPLIFIED_CHINESE, trad.as_ptr(), -1, out.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "繁体");

            // Turkish linguistic casing
            let tr = to_wide_z("tr-TR");
            let tr_in = to_wide_z("i");
            let n = LCMapStringEx(
                tr.as_ptr(),
                LCMAP_UPPERCASE | LCMAP_LINGUISTIC_CASING,
                tr_in.as_ptr(),
                -1,
                out.as_mut_ptr(),
                64,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "İ");

            // Mutually exclusive flags fail with ERROR_INVALID_FLAGS.
            assert_eq!(
                LCMapStringEx(
                    en.as_ptr(),
                    LCMAP_HIRAGANA | LCMAP_KATAKANA,
                    hira.as_ptr(),
                    -1,
                    out.as_mut_ptr(),
                    64,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            // CompareStringEx / CompareStringW must match LCMapStringEx(LCMAP_SORTKEY) ordering.
            let get_sort_key = |loc: &[u16], s: &[u16], flags: u32| -> Vec<u8> {
                let need = LCMapStringEx(
                    loc.as_ptr(),
                    LCMAP_SORTKEY | flags,
                    s.as_ptr(),
                    -1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                );
                assert!(need > 0);
                let mut k = vec![0u8; need as usize];
                let got = LCMapStringEx(
                    loc.as_ptr(),
                    LCMAP_SORTKEY | flags,
                    s.as_ptr(),
                    -1,
                    k.as_mut_ptr() as LPWSTR,
                    need,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                );
                assert_eq!(got, need);
                k
            };
            let ae = to_wide_z("ä");
            let zz = to_wide_z("z");
            let sv = to_wide_z("sv-SE");
            // en-US: 'ä' sorts before 'z' in BOTH CompareStringEx/W and LCMAP_SORTKEY.
            assert_eq!(CompareStringEx(en.as_ptr(), 0, ae.as_ptr(), -1, zz.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_LESS_THAN);
            assert_eq!(CompareStringW(0x0409, 0, ae.as_ptr(), -1, zz.as_ptr(), -1), CSTR_LESS_THAN);
            assert!(get_sort_key(&en, &ae, 0) < get_sort_key(&en, &zz, 0));
            // sv-SE: 'ä' sorts after 'z' in BOTH CompareStringEx and LCMAP_SORTKEY.
            assert_eq!(CompareStringEx(sv.as_ptr(), 0, ae.as_ptr(), -1, zz.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_GREATER_THAN);
            assert!(get_sort_key(&sv, &ae, 0) > get_sort_key(&sv, &zz, 0));
            // Numeric collation & ignore-diacritics-case-sensitive consistency.
            let f2 = to_wide_z("file2");
            let f10 = to_wide_z("file10");
            assert_eq!(CompareStringEx(en.as_ptr(), SORT_DIGITSASNUMBERS, f2.as_ptr(), -1, f10.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_LESS_THAN);
            assert!(get_sort_key(&en, &f2, SORT_DIGITSASNUMBERS) < get_sort_key(&en, &f10, SORT_DIGITSASNUMBERS));
            let a_lo = to_wide_z("a");
            let a_up = to_wide_z("A");
            assert_eq!(CompareStringEx(en.as_ptr(), NORM_IGNORENONSPACE, ae.as_ptr(), -1, a_lo.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&en, &ae, NORM_IGNORENONSPACE), get_sort_key(&en, &a_lo, NORM_IGNORENONSPACE));
            assert_eq!(CompareStringEx(en.as_ptr(), NORM_IGNORENONSPACE, a_lo.as_ptr(), -1, a_up.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_LESS_THAN);
            assert!(get_sort_key(&en, &a_lo, NORM_IGNORENONSPACE) < get_sort_key(&en, &a_up, NORM_IGNORENONSPACE));

            // NORM_IGNOREWIDTH & NORM_IGNOREKANATYPE fold consistently in CompareStringEx and LCMAP_SORTKEY.
            let ja = to_wide_z("ja-JP");
            let a_fw = to_wide_z("Ａ");
            let ka_hira = to_wide_z("か");
            let ka_kata = to_wide_z("カ");
            let ka_half = to_wide_z("ｶ");
            let ga_hira = to_wide_z("が");
            let ga_half = to_wide_z("ｶﾞ");
            // Without flags: width and kana type are distinguished.
            assert_ne!(CompareStringEx(en.as_ptr(), 0, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(CompareStringEx(en.as_ptr(), 0, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            // NORM_IGNOREWIDTH: A == Ａ and カ == ｶ, while a != Ａ and か != カ.
            assert_eq!(CompareStringEx(en.as_ptr(), NORM_IGNOREWIDTH, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&en, &a_up, NORM_IGNOREWIDTH), get_sort_key(&en, &a_fw, NORM_IGNOREWIDTH));
            assert_ne!(CompareStringEx(en.as_ptr(), NORM_IGNOREWIDTH, a_lo.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(CompareStringEx(ja.as_ptr(), NORM_IGNOREWIDTH, ka_kata.as_ptr(), -1, ka_half.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&ja, &ka_kata, NORM_IGNOREWIDTH), get_sort_key(&ja, &ka_half, NORM_IGNOREWIDTH));
            assert_ne!(CompareStringEx(ja.as_ptr(), NORM_IGNOREWIDTH, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            // NORM_IGNOREKANATYPE: か == カ, while A != Ａ and か != ｶ.
            assert_eq!(CompareStringEx(en.as_ptr(), NORM_IGNOREKANATYPE, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&en, &ka_hira, NORM_IGNOREKANATYPE), get_sort_key(&en, &ka_kata, NORM_IGNOREKANATYPE));
            assert_ne!(CompareStringEx(en.as_ptr(), NORM_IGNOREKANATYPE, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(CompareStringEx(ja.as_ptr(), NORM_IGNOREKANATYPE, ka_hira.as_ptr(), -1, ka_half.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            // Combined NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE: か == ｶ and が == ｶﾞ.
            let wk = NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE;
            assert_eq!(CompareStringEx(ja.as_ptr(), wk, ka_hira.as_ptr(), -1, ka_half.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&ja, &ka_hira, wk), get_sort_key(&ja, &ka_half, wk));
            assert_eq!(CompareStringEx(ja.as_ptr(), wk, ga_hira.as_ptr(), -1, ga_half.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&ja, &ga_hira, wk), get_sort_key(&ja, &ga_half, wk));

            // LINGUISTIC_IGNORECASE suppresses only linguistic casing while preserving width & kana.
            let a_fw_lo = to_wide_z("ａ");
            assert_eq!(CompareStringEx(en.as_ptr(), LINGUISTIC_IGNORECASE, a_lo.as_ptr(), -1, a_up.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&en, &a_lo, LINGUISTIC_IGNORECASE), get_sort_key(&en, &a_up, LINGUISTIC_IGNORECASE));
            assert_eq!(CompareStringEx(en.as_ptr(), LINGUISTIC_IGNORECASE, a_fw_lo.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&en, &a_fw_lo, LINGUISTIC_IGNORECASE), get_sort_key(&en, &a_fw, LINGUISTIC_IGNORECASE));
            assert_ne!(CompareStringEx(en.as_ptr(), LINGUISTIC_IGNORECASE, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&en, &a_up, LINGUISTIC_IGNORECASE), get_sort_key(&en, &a_fw, LINGUISTIC_IGNORECASE));
            assert_ne!(CompareStringEx(en.as_ptr(), LINGUISTIC_IGNORECASE, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&en, &ka_hira, LINGUISTIC_IGNORECASE), get_sort_key(&en, &ka_kata, LINGUISTIC_IGNORECASE));
            // Turkish linguistic casing under LINGUISTIC_IGNORECASE: i == İ, ı == I, i != I.
            let tr = to_wide_z("tr-TR");
            let tr_i = to_wide_z("i");
            let tr_cap_i_dot = to_wide_z("İ");
            let tr_dotless_i = to_wide_z("ı");
            let tr_cap_i = to_wide_z("I");
            assert_eq!(CompareStringEx(tr.as_ptr(), LINGUISTIC_IGNORECASE, tr_i.as_ptr(), -1, tr_cap_i_dot.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&tr, &tr_i, LINGUISTIC_IGNORECASE), get_sort_key(&tr, &tr_cap_i_dot, LINGUISTIC_IGNORECASE));
            assert_eq!(CompareStringEx(tr.as_ptr(), LINGUISTIC_IGNORECASE, tr_dotless_i.as_ptr(), -1, tr_cap_i.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&tr, &tr_dotless_i, LINGUISTIC_IGNORECASE), get_sort_key(&tr, &tr_cap_i, LINGUISTIC_IGNORECASE));
            assert_ne!(CompareStringEx(tr.as_ptr(), LINGUISTIC_IGNORECASE, tr_i.as_ptr(), -1, tr_cap_i.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            // Greek case folding under LINGUISTIC_IGNORECASE: ΟΣ == οσ == ος (not contextual lowercasing).
            let el = to_wide_z("el-GR");
            let gr_upper = to_wide_z("ΟΣ");
            let gr_medial = to_wide_z("οσ");
            let gr_final = to_wide_z("ος");
            assert_eq!(CompareStringEx(el.as_ptr(), LINGUISTIC_IGNORECASE, gr_upper.as_ptr(), -1, gr_medial.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&el, &gr_upper, LINGUISTIC_IGNORECASE), get_sort_key(&el, &gr_medial, LINGUISTIC_IGNORECASE));
            assert_eq!(CompareStringEx(el.as_ptr(), LINGUISTIC_IGNORECASE, gr_upper.as_ptr(), -1, gr_final.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&el, &gr_upper, LINGUISTIC_IGNORECASE), get_sort_key(&el, &gr_final, LINGUISTIC_IGNORECASE));

            // NORM_IGNORENONSPACE and LINGUISTIC_IGNOREDIACRITIC suppress accents while preserving
            // non-diacritic tertiary/quaternary weights (case, width A vs Ａ, kana か vs カ).
            let e_acc_a = to_wide_z("éA");
            let e_plain_a = to_wide_z("eA");
            let e_acc = to_wide_z("é");
            let e_plain = to_wide_z("e");
            for dflag in [NORM_IGNORENONSPACE, LINGUISTIC_IGNOREDIACRITIC] {
                assert_eq!(CompareStringEx(en.as_ptr(), dflag, ae.as_ptr(), -1, a_lo.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_eq!(get_sort_key(&en, &ae, dflag), get_sort_key(&en, &a_lo, dflag));
                assert_eq!(CompareStringEx(en.as_ptr(), dflag, e_acc_a.as_ptr(), -1, e_plain_a.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_eq!(get_sort_key(&en, &e_acc_a, dflag), get_sort_key(&en, &e_plain_a, dflag));
                assert_ne!(CompareStringEx(en.as_ptr(), dflag, a_lo.as_ptr(), -1, a_up.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_ne!(get_sort_key(&en, &a_lo, dflag), get_sort_key(&en, &a_up, dflag));
                assert_ne!(CompareStringEx(en.as_ptr(), dflag, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_ne!(get_sort_key(&en, &a_up, dflag), get_sort_key(&en, &a_fw, dflag));
                assert_ne!(CompareStringEx(en.as_ptr(), dflag, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_ne!(get_sort_key(&en, &ka_hira, dflag), get_sort_key(&en, &ka_kata, dflag));
                assert_ne!(CompareStringEx(ja.as_ptr(), dflag, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_ne!(get_sort_key(&ja, &ka_hira, dflag), get_sort_key(&ja, &ka_kata, dflag));
                // Japanese dakuten is a diacritic: が == か, while が != カ.
                assert_eq!(CompareStringEx(ja.as_ptr(), dflag, ga_hira.as_ptr(), -1, ka_hira.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_eq!(get_sort_key(&ja, &ga_hira, dflag), get_sort_key(&ja, &ka_hira, dflag));
                assert_ne!(CompareStringEx(ja.as_ptr(), dflag, ga_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            }
            // In Swedish (sv-SE), LINGUISTIC_IGNOREDIACRITIC preserves primary letter 'ä' (> 'z')
            // while still ignoring non-primary diacritics like 'é' == 'e'.
            assert_eq!(CompareStringEx(sv.as_ptr(), LINGUISTIC_IGNOREDIACRITIC, ae.as_ptr(), -1, zz.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_GREATER_THAN);
            assert!(get_sort_key(&sv, &ae, LINGUISTIC_IGNOREDIACRITIC) > get_sort_key(&sv, &zz, LINGUISTIC_IGNOREDIACRITIC));
            assert_eq!(CompareStringEx(sv.as_ptr(), LINGUISTIC_IGNOREDIACRITIC, e_acc.as_ptr(), -1, e_plain.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_eq!(get_sort_key(&sv, &e_acc, LINGUISTIC_IGNOREDIACRITIC), get_sort_key(&sv, &e_plain, LINGUISTIC_IGNOREDIACRITIC));

            // NORM_IGNORESYMBOLS suppresses punctuation, whitespace, math, and currency symbols
            // consistently across CompareStringEx and LCMAP_SORTKEY, while preserving digits.
            let ab = to_wide_z("ab");
            for sym_str in ["a-b", "a+b", "a$b", "a€b", "a b"] {
                let s_w = to_wide_z(sym_str);
                assert_eq!(
                    CompareStringEx(en.as_ptr(), NORM_IGNORESYMBOLS, s_w.as_ptr(), -1, ab.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                    CSTR_EQUAL,
                    "NORM_IGNORESYMBOLS should equate {sym_str:?} and \"ab\""
                );
                assert_eq!(
                    get_sort_key(&en, &s_w, NORM_IGNORESYMBOLS),
                    get_sort_key(&en, &ab, NORM_IGNORESYMBOLS),
                    "LCMAP_SORTKEY with NORM_IGNORESYMBOLS should match for {sym_str:?}"
                );
            }
            let a1b = to_wide_z("a1b");
            assert_ne!(CompareStringEx(en.as_ptr(), NORM_IGNORESYMBOLS, a1b.as_ptr(), -1, ab.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&en, &a1b, NORM_IGNORESYMBOLS), get_sort_key(&en, &ab, NORM_IGNORESYMBOLS));
            // NORM_IGNORESYMBOLS preserves width (A != Ａ in en-US) and Japanese kana (か != カ
            // in en-US and ja-JP) while ignoring punctuation/math/currency symbols around kana.
            assert_ne!(CompareStringEx(en.as_ptr(), NORM_IGNORESYMBOLS, a_up.as_ptr(), -1, a_fw.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&en, &a_up, NORM_IGNORESYMBOLS), get_sort_key(&en, &a_fw, NORM_IGNORESYMBOLS));
            assert_ne!(CompareStringEx(en.as_ptr(), NORM_IGNORESYMBOLS, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&en, &ka_hira, NORM_IGNORESYMBOLS), get_sort_key(&en, &ka_kata, NORM_IGNORESYMBOLS));
            assert_ne!(CompareStringEx(ja.as_ptr(), NORM_IGNORESYMBOLS, ka_hira.as_ptr(), -1, ka_kata.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
            assert_ne!(get_sort_key(&ja, &ka_hira, NORM_IGNORESYMBOLS), get_sort_key(&ja, &ka_kata, NORM_IGNORESYMBOLS));
            let kaki = to_wide_z("かき");
            for ja_sym in ["か-き", "か+き", "か$き", "か　き"] {
                let js_w = to_wide_z(ja_sym);
                assert_eq!(CompareStringEx(ja.as_ptr(), NORM_IGNORESYMBOLS, js_w.as_ptr(), -1, kaki.as_ptr(), -1, std::ptr::null_mut(), std::ptr::null_mut(), 0), CSTR_EQUAL);
                assert_eq!(get_sort_key(&ja, &js_w, NORM_IGNORESYMBOLS), get_sort_key(&ja, &kaki, NORM_IGNORESYMBOLS));
            }
        }
    }

    #[test]
    fn get_locale_info_real_locales_and_lctypes() {
        unsafe {
            let query_w = |lcid: u32, lctype: u32| -> String {
                let mut buf = [0u16; 128];
                let n = GetLocaleInfoW(lcid, lctype, buf.as_mut_ptr(), 128);
                assert!(n > 0, "GetLocaleInfoW({lcid:#x}, {lctype:#x}) failed");
                from_wide(buf.as_ptr())
            };
            // de-DE (0x0407): real German data (not en-US!)
            assert_eq!(query_w(0x0407, 0x0E), ","); // LOCALE_SDECIMAL
            assert_eq!(query_w(0x0407, 0x0F), "."); // LOCALE_STHOUSAND
            assert_eq!(query_w(0x0407, 0x14), "€"); // LOCALE_SCURRENCY
            assert_eq!(query_w(0x0407, 0x15), "EUR"); // LOCALE_SINTLSYMBOL
            assert_eq!(query_w(0x0407, 0x2A), "Montag"); // LOCALE_SDAYNAME1
            assert_eq!(query_w(0x0407, 0x38), "Januar"); // LOCALE_SMONTHNAME1
            assert_eq!(query_w(0x0407, 0x0D), "0"); // metric

            // ja-JP (0x0411)
            assert_eq!(query_w(0x0411, 0x15), "JPY");
            assert_eq!(query_w(0x0411, 0x2A), "月曜日");
            assert_eq!(query_w(0x0411, 0x1004), "932");

            // GetLocaleInfoEx with fr-FR
            let fr = to_wide_z("fr-FR");
            let mut buf = [0u16; 128];
            assert!(GetLocaleInfoEx(fr.as_ptr(), 0x2A, buf.as_mut_ptr(), 128) > 0);
            assert_eq!(from_wide(buf.as_ptr()), "lundi");

            // Unicode-only locales report 0 for LOCALE_IDEFAULTANSICODEPAGE and 1 for
            // LOCALE_IDEFAULTCODEPAGE per the Windows NLS contract, while script-aware
            // locales pick the code page matching their script.
            let query_ex = |tag: &str, lctype: u32| -> String {
                let wt = to_wide_z(tag);
                let mut b = [0u16; 128];
                assert!(GetLocaleInfoEx(wt.as_ptr(), lctype, b.as_mut_ptr(), 128) > 0, "GetLocaleInfoEx({tag}, 0x{lctype:x}) failed");
                from_wide(b.as_ptr())
            };
            assert_eq!(query_ex("hi-IN", 0x1004), "0");
            assert_eq!(query_ex("hi-IN", 0x0B), "1");
            assert_eq!(query_ex("ka-GE", 0x1004), "0");
            assert_eq!(query_ex("ka-GE", 0x0B), "1");
            assert_eq!(query_ex("sr-Latn-RS", 0x1004), "1250");
            assert_eq!(query_ex("sr-Cyrl-RS", 0x1004), "1251");
            assert_eq!(query_ex("de-DE", 0x1004), "1252");
            assert_eq!(query_ex("de-DE", 0x0B), "850");
            assert_eq!(query_ex("en-US", 0x1004), "1252");
            assert_eq!(query_ex("en-US", 0x0B), "437");

            // Invalid LCID returns 0 + ERROR_INVALID_PARAMETER (never silently en-US!)
            assert_eq!(GetLocaleInfoW(0x9999, 0x0E, buf.as_mut_ptr(), 128), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Unknown LCTYPE returns 0 + ERROR_INVALID_FLAGS
            assert_eq!(GetLocaleInfoW(0x0409, 0x7FFF, buf.as_mut_ptr(), 128), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            // LOCALE_FONTSIGNATURE (0x58) returns a 16-WCHAR locale-specific LOCALESIGNATURE
            // with MSB bit 127 set, script-specific USB bits, and locale default/supported CSBs.
            let read_sig = |tag: &str| -> [u32; 8] {
                let mut raw = [0u16; 16];
                assert_eq!(GetLocaleInfoEx(to_wide_z(tag).as_ptr(), 0x58, raw.as_mut_ptr(), 16), 16);
                let mut dwords = [0u32; 8];
                std::ptr::copy_nonoverlapping(raw.as_ptr() as *const u8, dwords.as_mut_ptr() as *mut u8, 32);
                dwords
            };
            assert_eq!(GetLocaleInfoW(0x0409, 0x58, buf.as_mut_ptr(), 128), 16);
            let en_sig = read_sig("en-US");
            assert_ne!(en_sig[3] & 0x8000_0000, 0, "en-US lsUsb MSB bit 127 must be set");
            assert_eq!(en_sig[4], 1 << 0, "en-US default ANSI CSB must be CP1252");
            assert_eq!(en_sig[5], 1 << 31, "en-US default OEM CSB must be CP437");

            let ja_sig = read_sig("ja-JP");
            assert_ne!(ja_sig[3] & 0x8000_0000, 0, "ja-JP lsUsb MSB bit 127 must be set");
            assert_eq!(ja_sig[4], 1 << 17, "ja-JP default CSB must be CP932 (not CP1252)");
            assert_eq!(ja_sig[6], 1 << 17, "ja-JP supported CSB must be CP932");
            assert_ne!(ja_sig[1] & ((1 << 17) | (1 << 18) | (1 << 27)), 0, "ja-JP USB must mark Hiragana/Katakana/CJK");

            let ru_sig = read_sig("ru-RU");
            assert_ne!(ru_sig[3] & 0x8000_0000, 0);
            assert_ne!(ru_sig[0] & (1 << 9), 0, "ru-RU USB must mark Cyrillic");
            assert_eq!(ru_sig[4], 1 << 2, "ru-RU default ANSI CSB must be CP1251");
            assert_eq!(ru_sig[5], 1 << 17, "ru-RU default OEM CSB must be CP866");

            let hi_sig = read_sig("hi-IN");
            assert_ne!(hi_sig[3] & 0x8000_0000, 0);
            assert_ne!(hi_sig[0] & (1 << 15), 0, "hi-IN USB must mark Devanagari");
            assert_eq!([hi_sig[4], hi_sig[5], hi_sig[6], hi_sig[7]], [0, 0, 0, 0], "Unicode-only hi-IN has zero legacy CSB bits");

            // GetLocaleInfoA encodes with the locale's default ANSI code page unless LOCALE_USE_CP_ACP.
            let mut abuf = [0u8; 8];
            assert_eq!(GetLocaleInfoA(0x0407, 0x14, std::ptr::null_mut(), 0), 2); // CP1252 "€\0"
            assert_eq!(GetLocaleInfoA(0x0407, 0x14, abuf.as_mut_ptr(), 2), 2);
            assert_eq!(&abuf[..2], &[0x80, 0x00]);
            // With LOCALE_USE_CP_ACP (0x4000_0000), uses ACP (UTF-8 = 4 bytes "E2 82 AC 00").
            assert_eq!(GetLocaleInfoA(0x0407, 0x14 | 0x4000_0000, std::ptr::null_mut(), 0), 4);
            assert_eq!(GetLocaleInfoA(0x0407, 0x14 | 0x4000_0000, abuf.as_mut_ptr(), 4), 4);
            assert_eq!(&abuf[..4], &[0xE2, 0x82, 0xAC, 0x00]);
        }
    }

    #[test]
    fn region_codes_resolve_named_nls_rows_only() {
        for code in ["sJ", "sjM", "744"] {
            assert_eq!(geo_id_for_region_code(code), Some(220));
        }
        for code in ["us", "Usa", "840"] {
            assert_eq!(geo_id_for_region_code(code), Some(244));
        }
        assert_eq!(geo_id_for_region_code("001"), Some(39070));
        for code in ["", "XX", "xx", "000", "+01", "1", "USA ", "ZZ", "0a1"] {
            assert_eq!(geo_id_for_region_code(code), None);
        }
    }

    #[test]
    fn lstrcpyn_counts_bytes_including_nul_and_preserves_guard_bytes() {
        let mut raw = [0xbbu8; 12];
        let null = std::ptr::null();
        unsafe {
            let d = raw.as_mut_ptr().add(1);
            let src = b"a\xffbc\0".as_ptr();
            set_err(1234);
            assert_eq!(lstrcpynA(d, null, 0), d);
            assert_eq!(raw, [0xbb; 12]);
            assert_eq!(lstrcpynA(d, null, 1), d);
            assert_eq!(&raw[..3], &[0xbb, 0, 0xbb]);
            assert_eq!(lstrcpynA(d, src, 3), d);
            assert_eq!(&raw[..5], &[0xbb, b'a', 0xff, 0, 0xbb]);
            assert_eq!(lstrcpyn(d, src, -1), d);
            assert_eq!(&raw[1..7], b"a\xffbc\0\xbb");
            assert_eq!(teb::last_error(), 1234);
            assert!(lstrcpynA(d, null, 2).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(&raw[1..7], b"a\xffbc\0\xbb");
            assert!(lstrcpynA(std::ptr::null_mut(), src, 1).is_null());
            assert_eq!(lstrcpy(d, b"One\0".as_ptr()), d);
            assert_eq!(lstrcat(d, b"Two\0".as_ptr()), d);
            assert_eq!(lstrlen(d), 6);
            assert_eq!(lstrcmpi(d, b"onetwo\0".as_ptr()), 0);
            assert_eq!((lstrcmp(null, null), lstrcmp(null, d), lstrcmp(d, null)), (0, -1, 1));
            let w = d.cast::<u16>();
            assert_eq!(lstrcpynW(w, to_wide_z("éΩ").as_ptr(), -1), w);
            assert_eq!(from_wide(w), "éΩ");
            assert!(lstrcpynW(w, std::ptr::null(), 3).is_null());
        }
    }

    #[test]
    fn geographical_names_parents_and_short_buffers() {
        unsafe {
            assert_eq!(GEO_TABLE.len(), 301);
            assert!(GEO_TABLE.windows(2).all(|pair| pair[0].geoid < pair[1].geoid));
            let mut raw = [0xacu8; 18];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            let ar = to_wide_z("ar");
            assert_eq!(GetGeoInfoEx(ar.as_ptr(), 5, out, 8), 4);
            assert_eq!(from_wide(out), "ARG");
            assert_eq!(GetGeoInfoEx(ar.as_ptr(), 18, out, 8), 3);
            assert_eq!(from_wide(out), "11");
            assert_eq!(GetGeoInfoEx(ar.as_ptr(), 7, out, 8), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(GetGeoInfoEx(to_wide_z("032").as_ptr(), 5, out, 8), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetGeoInfoEx(to_wide_z("001").as_ptr(), 18, out, 8), 6);
            assert_eq!(from_wide(out), "39070");
            assert_eq!(GetGeoInfoW(244, 13, out, 8, 0), 6);
            assert_eq!(from_wide(out), "23581");
            assert_eq!(GetGeoInfoW(23581, 17, out, 8, 0), 4);
            assert_eq!(from_wide(out), "021");
            assert_eq!(GetGeoInfoW(203, 4, out, 2, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(read_wide_units_z(out, 2), to_wide("RU"));
            set_err(0x1234);
            assert_eq!(GetGeoInfoW(39070, 1, out, 8, 0), 0);
            assert_eq!(teb::last_error(), 0x1234);
            assert_eq!((raw[0], raw[17]), (0xac, 0xac));
        }
    }

    #[test]
    fn geographical_enumeration_stops_and_filters_by_direct_parent() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static CALLS: AtomicU32 = AtomicU32::new(0);
        static FIRST: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn collect(
            id: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let n = CALLS.fetch_add(1, Ordering::Relaxed);
            if n == 0 {
                FIRST.store(id as u32, Ordering::Relaxed);
            }
            u64::from(n == 0)
        }
        unsafe {
            let callback = collect as *const () as usize;
            assert_eq!(EnumSystemGeoID(17, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumSystemGeoID(17, 0, callback), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(EnumSystemGeoID(16, 0, callback), TRUE);
            assert_eq!(FIRST.load(Ordering::Relaxed), 2);
            assert_eq!(CALLS.swap(0, Ordering::Relaxed), 2);
            assert_eq!(EnumSystemGeoID(14, 23581, callback), TRUE);
            assert_eq!(CALLS.load(Ordering::Relaxed), 0);
            assert_eq!(EnumSystemGeoID(16, 23581, callback), TRUE);
            assert_eq!(CALLS.swap(0, Ordering::Relaxed), 2);
            assert_eq!(geo_by_id(FIRST.load(Ordering::Relaxed) as i32).unwrap().parent, 23581);
        }
    }

    #[test]
    fn geographical_preferences_use_guest_registry() {
        unsafe {
            let old = ["Nation", "Name", "Region"].map(|key| (key, read_geo_setting(key)));
            let named = SetUserGeoName(to_wide_z("de").as_ptr());
            let region = SetUserGeoID(10541);
            let mut out = [0u16; 8];
            let len = GetUserDefaultGeoName(out.as_mut_ptr(), 8);
            let pair = (GetUserGeoID(16), GetUserGeoID(14));
            let invalid = SetUserGeoID(344);
            let after = read_geo_setting("Nation");
            for (key, value) in old {
                if let Some(text) = value {
                    write_geo_setting(key, &text);
                } else {
                    crate::advapi32::RegDeleteKeyValueW(GEO_HKCU, to_wide_z(GEO_KEY).as_ptr(), to_wide_z(key).as_ptr());
                }
            }
            assert_eq!((named, region, invalid), (TRUE, TRUE, FALSE));
            assert_eq!(pair, (94, 10541));
            assert_eq!(after.as_deref(), Some("94"));
            assert_eq!(len, 3);
            assert_eq!(from_wide(out.as_ptr()), "DE");
            assert_eq!(GetUserGeoID(0), -1);
        }
    }

    #[test]
    fn ordinal_search_modes_preserve_explicit_nuls_and_odd_addresses() {
        unsafe {
            let source = to_wide_z("aB\0Ab");
            let mut raw = [0u8; 13];
            let p = raw.as_mut_ptr().add(1).cast::<u16>();
            std::ptr::copy_nonoverlapping(source.as_ptr().cast::<u8>(), p.cast(), 12);
            let value = to_wide_z("ab");
            let q = value.as_ptr();
            assert_eq!(CompareStringOrdinal(p, 2, q, -1, TRUE), 2);
            assert_eq!(FindStringOrdinal(0x0040_0000, p, 5, q, -1, TRUE), 0);
            assert_eq!(FindStringOrdinal(0x0080_0000, p, 5, q, -1, TRUE), 3);
            assert_eq!(FindStringOrdinal(0x0020_0000, p, 5, q, -1, TRUE), 3);
            assert_eq!(FindStringOrdinal(0x0010_0000, p, 5, q, -1, FALSE), -1);
            assert_eq!(teb::last_error(), 0);
            assert_eq!(FindStringOrdinal(0x0080_0000, p, -1, q, -1, TRUE), 0);
            assert_eq!(FindStringOrdinal(0x0080_0000, p, 5, q, 0, TRUE), 5);
            assert_eq!(FindStringOrdinal(0, p, 5, q, -1, TRUE), -1);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(FindStringOrdinal(0, std::ptr::null(), 5, q, -1, TRUE), -1);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn normalization_and_idn_exports_share_normaliz_behavior() {
        unsafe {
            let decomposed = to_wide_z("e\u{301}");
            let mut out = [0u16; 64];
            assert_eq!(IsNormalizedString(1, decomposed.as_ptr(), 2), FALSE);
            assert_eq!(NormalizeString(1, decomposed.as_ptr(), 2, out.as_mut_ptr(), 64), 1);
            assert_eq!(out[0], 'é' as u16);
            let host = to_wide_z("bücher.example");
            let n = IdnToAscii(0, host.as_ptr(), -1, out.as_mut_ptr(), 64);
            assert!(n > 0);
            assert_eq!(from_wide(out.as_ptr()), "xn--bcher-kva.example");
            let mut unicode = [0u16; 64];
            assert!(IdnToUnicode(0, out.as_ptr(), n, unicode.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(unicode.as_ptr()), "bücher.example");
        }
    }

    #[test]
    fn get_geo_info_real_nations_and_errors() {
        unsafe {
            let query = |geo: i32, ty: u32, lang: u16| -> String {
                let mut buf = [0u16; 128];
                let n = GetGeoInfoW(geo, ty, buf.as_mut_ptr(), 128, lang);
                assert!(n > 0, "GetGeoInfoW({geo}, {ty}) failed");
                from_wide(buf.as_ptr())
            };
            assert_eq!(query(94, 4, 0), "DE");
            assert_eq!(query(94, 5, 0), "DEU");
            assert_eq!(query(94, 15, 0), "EUR");
            assert_eq!(query(94, 14, 0), "49");
            assert_eq!(query(94, 8, 0x0409), "Germany");
            assert_eq!(query(94, 8, 0x0407), "Deutschland");

            assert_eq!(query(122, 4, 0), "JP");
            assert_eq!(query(122, 15, 0), "JPY");
            assert_eq!(query(242, 4, 0), "GB");
            assert_eq!(query(242, 15, 0), "GBP");
            assert_eq!(query(244, 4, 0), "US");
            assert_eq!(query(77, 4, 0), "FI");

            // Invalid GeoID fails cleanly with ERROR_INVALID_PARAMETER (never answers US data!)
            let mut buf = [0u16; 64];
            assert_eq!(GetGeoInfoW(99999, 4, buf.as_mut_ptr(), 64, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetGeoInfoW(94, 999, buf.as_mut_ptr(), 64, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            // GetGeoInfoA (ANSI) + sizing + buffer-too-small + invalid GeoID/type.
            let mut abuf = [0u8; 64];
            assert_eq!(GetGeoInfoA(244, 4, std::ptr::null_mut(), 0, 0), 3);
            assert_eq!(GetGeoInfoA(244, 4, abuf.as_mut_ptr(), 2, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(GetGeoInfoA(244, 4, abuf.as_mut_ptr(), 64, 0), 3);
            assert_eq!(from_ansi(abuf.as_ptr()), "US");
            assert_eq!(GetGeoInfoA(94, 5, abuf.as_mut_ptr(), 64, 0), 4);
            assert_eq!(from_ansi(abuf.as_ptr()), "DEU");
            assert_eq!(GetGeoInfoA(99999, 4, abuf.as_mut_ptr(), 64, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetGeoInfoA(244, 4, std::ptr::null_mut(), 16, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // GetUserDefaultGeoName returns "US" matching GetUserGeoID(16) == 244.
            assert_eq!(GetUserDefaultGeoName(std::ptr::null_mut(), 0), 3);
            assert_eq!(GetUserDefaultGeoName(buf.as_mut_ptr(), 2), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(GetUserDefaultGeoName(buf.as_mut_ptr(), 64), 3);
            assert_eq!(from_wide(buf.as_ptr()), "US");
            assert_eq!(GetUserDefaultGeoName(std::ptr::null_mut(), 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn get_number_format_ex_custom_and_locale() {
        #[repr(C)]
        struct NumberFmtW {
            num_digits: u32,
            leading_zero: u32,
            grouping: u32,
            dec_sep: LPCWSTR,
            thou_sep: LPCWSTR,
            neg_order: u32,
        }
        unsafe {
            let dec = to_wide_z(",");
            let thou = to_wide_z("_");
            let fmt = NumberFmtW {
                num_digits: 2,
                leading_zero: 0,
                grouping: 32,
                dec_sep: dec.as_ptr(),
                thou_sep: thou.as_ptr(),
                neg_order: 0, // (1.1)
            };
            let mut out = [0u16; 64];

            // Custom grouping (3, then 2) + half-up rounding + negative order 0 "(...)"
            let v1 = to_wide_z("-1234567.895");
            assert!(GetNumberFormatEx(std::ptr::null(), 0, v1.as_ptr(), &fmt as *const _ as *const c_void, out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "(12_34_567,90)");

            // Trailing-zero termination marker in NUMBERFMTW.Grouping (30 -> 123456_789; 320 -> 1234_56_789)
            let v_big = to_wide_z("123456789");
            let fmt_30 = NumberFmtW { grouping: 30, ..fmt };
            assert!(GetNumberFormatEx(std::ptr::null(), 0, v_big.as_ptr(), &fmt_30 as *const _ as *const c_void, out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "123456_789,00");
            let fmt_320 = NumberFmtW { grouping: 320, ..fmt };
            assert!(GetNumberFormatEx(std::ptr::null(), 0, v_big.as_ptr(), &fmt_320 as *const _ as *const c_void, out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "1234_56_789,00");

            // LeadingZero = 0 omits leading zero for 0.5
            let v2 = to_wide_z("0.5");
            assert!(GetNumberFormatEx(std::ptr::null(), 0, v2.as_ptr(), &fmt as *const _ as *const c_void, out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), ",50");

            // Locale default formatting for de-DE vs en-US and secondary grouping for en-IN/hi-IN
            let de = to_wide_z("de-DE");
            let v3 = to_wide_z("1234.5");
            assert!(GetNumberFormatEx(de.as_ptr(), 0, v3.as_ptr(), std::ptr::null(), out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "1.234,50");

            let en_in = to_wide_z("en-IN");
            let v4 = to_wide_z("123456789");
            assert!(GetNumberFormatEx(en_in.as_ptr(), 0, v4.as_ptr(), std::ptr::null(), out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "12,34,56,789.00");
            assert!(GetLocaleInfoEx(en_in.as_ptr(), 0x10, out.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(out.as_ptr()), "3;2;0");

            // Non-zero flags with custom NUMBERFMT fails with ERROR_INVALID_FLAGS
            assert_eq!(GetNumberFormatEx(std::ptr::null(), 1, v3.as_ptr(), &fmt as *const _ as *const c_void, out.as_mut_ptr(), 64), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
        }
    }

    #[test]
    fn get_calendar_info_ex_all_types() {
        unsafe {
            let de = to_wide_z("de-DE");
            let mut buf = [0u16; 128];
            let mut num = 0u32;

            assert_eq!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x30 | CAL_RETURN_NUMBER, std::ptr::null_mut(), 0, &mut num), 2);
            assert_eq!(num, 2049);

            assert_eq!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x01 | CAL_RETURN_NUMBER, std::ptr::null_mut(), 0, &mut num), 2);
            assert_eq!(num, 1);

            assert!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x07, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 0);
            assert_eq!(from_wide(buf.as_ptr()), "Montag");

            assert!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x15, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 0);
            assert_eq!(from_wide(buf.as_ptr()), "Januar");

            assert!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x02, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 0);
            assert_eq!(from_wide(buf.as_ptr()), "Gregorian Calendar");

            // Invalid CALTYPE returns 0 + ERROR_INVALID_FLAGS
            assert_eq!(GetCalendarInfoEx(de.as_ptr(), 1, std::ptr::null(), 0x999, buf.as_mut_ptr(), 128, std::ptr::null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            // CAL_GREGORIAN_US (2) returns US English Gregorian names.
            assert!(GetCalendarInfoEx(de.as_ptr(), 2, std::ptr::null(), 0x07, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 0);
            assert_eq!(from_wide(buf.as_ptr()), "Monday");

            // Locales whose default ICU calendar is non-Gregorian (e.g. th-TH Buddhist) still
            // return localized Gregorian era & month data when CAL_GREGORIAN (1) is requested.
            let th = to_wide_z("th-TH");
            assert!(GetCalendarInfoEx(th.as_ptr(), 1, std::ptr::null(), 0x04 /* CAL_SERASTRING */, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 1);
            assert!(!from_wide(buf.as_ptr()).is_empty());
            assert!(GetCalendarInfoEx(th.as_ptr(), 1, std::ptr::null(), 0x15 /* CAL_SMONTHNAME1 */, buf.as_mut_ptr(), 128, std::ptr::null_mut()) > 1);
            assert_eq!(from_wide(buf.as_ptr()), "มกราคม");

            // Non-Gregorian calendars (e.g. CAL_JAPAN = 3) are rejected honestly with ERROR_INVALID_PARAMETER.
            let ja = to_wide_z("ja-JP");
            assert_eq!(GetCalendarInfoEx(ja.as_ptr(), 3, std::ptr::null(), 0x02, buf.as_mut_ptr(), 128, std::ptr::null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetCalendarInfoEx(de.as_ptr(), 0, std::ptr::null(), 0x02, buf.as_mut_ptr(), 128, std::ptr::null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn encode_cp_tracks_icu_substitutions_across_dbcs_and_sbcs() {
        // CP932 (Shift-JIS): '€' is unmappable; ICU default would be FC FC unless configured.
        let (bytes, used) = encode_utf16_to_cp(932, &to_wide("A€B"), None).unwrap();
        assert!(used, "CP932 must report substitution for unmappable '€'");
        assert_eq!(bytes, b"A?B");

        // Caller-supplied default byte must be respected for DBCS too.
        let (bytes_custom, used_custom) = encode_utf16_to_cp(932, &to_wide("A€B"), Some(b'_')).unwrap();
        assert!(used_custom);
        assert_eq!(bytes_custom, b"A_B");

        // CP936 (GBK) / CP949 / CP950 / CP1252: unmappable supplementary char reports substitution.
        for cp in [932u32, 936, 949, 950, 1252] {
            let (b, u) = encode_utf16_to_cp(cp, &to_wide("X😀Y"), Some(b'!')).unwrap();
            assert!(u, "cp {cp} must report substitution for '😀'");
            assert_eq!(b, b"X!Y", "cp {cp} must emit caller default byte");
        }

        // Literal '?' and 0x1A must NOT falsely trigger used_default.
        let (lit_1252, used_1252) = encode_utf16_to_cp(1252, &to_wide("?\x1A€"), None).unwrap();
        assert!(!used_1252);
        assert_eq!(lit_1252, vec![b'?', 0x1A, 0x80]);
        let (lit_932, used_932) = encode_utf16_to_cp(932, &to_wide("?あ"), None).unwrap();
        assert!(!used_932);
        assert_eq!(lit_932, vec![b'?', 0x82, 0xA0]);

        // Strict MultiByteToWideChar(MB_ERR_INVALID_CHARS) rejects lone DBCS lead bytes and
        // invalid trail sequences with ERROR_NO_UNICODE_TRANSLATION; non-strict succeeds lossily.
        unsafe {
            let lone_lead = [0x81u8];
            let bad_pair = [0x81u8, 0x20];
            let mut wbuf = [0u16; 8];
            for cp in [932u32, 936, 949, 950] {
                assert_eq!(
                    MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, lone_lead.as_ptr(), 1, wbuf.as_mut_ptr(), 8),
                    0,
                    "cp {cp} strict decode must reject lone lead byte"
                );
                assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
                assert_eq!(
                    MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bad_pair.as_ptr(), 2, wbuf.as_mut_ptr(), 8),
                    0,
                    "cp {cp} strict decode must reject invalid DBCS sequence"
                );
                assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
                assert!(
                    MultiByteToWideChar(cp, 0, lone_lead.as_ptr(), 1, wbuf.as_mut_ptr(), 8) > 0,
                    "cp {cp} non-strict decode must substitute"
                );
            }
        }
    }
}
