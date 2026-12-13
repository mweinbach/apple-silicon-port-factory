//! CRT locale & multibyte codepage (`setlocale`, `_wsetlocale`, `localeconv`,
//! `_create_locale`, `_setmbcp`, `_getmbcp`), backed by real Windows/ICU locale
//! and codepage tables via [`crate::kernel32::string`].

// Selected classification, multibyte and collation routines adapted from
// Wine 12.0-rc2, dlls/msvcrt/{ctype,locale,mbcs,string,wcs}.c.
// Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen, 1997, 2000 Uwe Bonnes,
// 1999 Alexandre Julliard, 2000 Jon Griffiths. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::errno::{self, EILSEQ, EINVAL, ERANGE};
use super::string as crt;
use crate::kernel32::string::{self as kstr, ResolvedLocale};
use crate::strings::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) mod legacy_layout;

const LC_ALL: i32 = 0;
const LC_COLLATE: i32 = 1;
const LC_CTYPE: i32 = 2;
const LC_MONETARY: i32 = 3;
const LC_NUMERIC: i32 = 4;
const LC_TIME: i32 = 5;

const _MB_CP_SBCS: i32 = 0;
const _MB_CP_OEM: i32 = -2;
const _MB_CP_ANSI: i32 = -3;
const _MB_CP_LOCALE: i32 = -4;

static C_LOCALE: AtomicBool = AtomicBool::new(true);
static CTYPE_CP: AtomicU32 = AtomicU32::new(0);
static COLLATE_CP: AtomicU32 = AtomicU32::new(0);
static MB_CODEPAGE: AtomicI32 = AtomicI32::new(ACP as i32);

// The CRT has independent LC_CTYPE and multibyte settings. On opt-in,
// snapshot both. Keep immutable category data in a Cell so character,
// numeric and time operations never take a state lock on the hot path.
#[derive(Clone, Copy)]
struct LocaleView {
    is_c: bool,
    ctype: u32,
    collate: u32,
    decimal: &'static NumericDecimal,
    time: &'static TimeLocaleNames,
}

thread_local! {
    static THREAD_LOCALE: RefCell<Option<LocaleState>> = const { RefCell::new(None) };
    static THREAD_VIEW: Cell<Option<LocaleView>> = const { Cell::new(None) };
    static THREAD_MBCP: Cell<Option<i32>> = const { Cell::new(None) };
    static THREAD_MBCTYPE: Cell<[u8; 257]> = const { Cell::new([0; 257]) };
    static THREAD_MBCASEMAP: Cell<[u8; 256]> = const { Cell::new([0; 256]) };
}

pub(crate) fn per_thread_locale() -> bool {
    THREAD_VIEW.get().is_some()
}

pub fn c_locale_active() -> bool {
    THREAD_VIEW.get().map_or_else(|| C_LOCALE.load(Ordering::Relaxed), |v| v.is_c)
}

/// Multibyte code page of the current CRT `LC_CTYPE` locale (0 = "C": bytes map 1:1).
pub fn mb_cp() -> u32 {
    THREAD_VIEW.get().map_or_else(|| CTYPE_CP.load(Ordering::Relaxed), |v| v.ctype)
}

/// Multibyte code page for an optional `_locale_t` (falling back to the current `LC_CTYPE`).
pub(crate) unsafe fn locale_obj_cp(l: *mut c_void) -> u32 {
    if l.is_null() {
        mb_cp()
    } else {
        let e = &locale_snapshot(l).cats[(LC_CTYPE - 1) as usize];
        if e.is_c { 0 } else { e.cp }
    }
}

/// `(cp, icu_locale)` for the active `LC_CTYPE` or an explicit `_locale_t`.
pub(super) unsafe fn ctype_cp_and_icu(l: *mut c_void) -> (u32, String) {
    let (is_c, cp, bcp47) = if l.is_null() {
        with_locale_state(|st, _| {
            let e = &st.cats[(LC_CTYPE - 1) as usize];
            (e.is_c, e.cp, e.bcp47.clone())
        })
    } else {
        let e = &locale_snapshot(l).cats[(LC_CTYPE - 1) as usize];
        (e.is_c, e.cp, e.bcp47.clone())
    };
    if is_c || cp == 0 {
        return (0, String::new());
    }
    let icu_id = kstr::resolve_locale_tag(&bcp47).map(|r| r.icu_id).unwrap_or_default();
    (cp, icu_id)
}

struct NumericDecimal {
    narrow: &'static [u8],
    wide: &'static [u16],
}

static C_NUMERIC_DEC: NumericDecimal = NumericDecimal {
    narrow: b".",
    wide: &[b'.' as u16],
};

static ACTIVE_NUMERIC_DEC: std::sync::atomic::AtomicPtr<NumericDecimal> =
    std::sync::atomic::AtomicPtr::new(&C_NUMERIC_DEC as *const NumericDecimal as *mut NumericDecimal);

fn numeric_decimal_for_entry(num: &LocaleEntry) -> &'static NumericDecimal {
    if num.is_c {
        return &C_NUMERIC_DEC;
    }
    static CACHE: OnceLock<Mutex<HashMap<(String, u32), &'static NumericDecimal>>> = OnceLock::new();
    let m = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (num.bcp47.clone(), num.cp);
    let mut g = m.lock().unwrap();
    if let Some(&d) = g.get(&key) {
        return d;
    }
    let dec_str = kstr::resolve_locale_tag(&num.bcp47)
        .and_then(|loc| kstr::locale_info_for(&loc, 0x0E))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ".".into());
    let wide_vec: Vec<u16> = dec_str.encode_utf16().collect();
    let narrow_vec: Vec<u8> = if num.cp == 0 || num.cp == 65001 {
        dec_str.into_bytes()
    } else {
        kstr::encode_utf16_to_cp(num.cp, &wide_vec, Some(b'.'))
            .ok()
            .map(|(b, _)| b)
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| b".".to_vec())
    };
    let narrow: &'static [u8] = Box::leak(narrow_vec.into_boxed_slice());
    let wide: &'static [u16] = Box::leak(wide_vec.into_boxed_slice());
    let leaked: &'static NumericDecimal = Box::leak(Box::new(NumericDecimal { narrow, wide }));
    g.insert(key, leaked);
    leaked
}

/// Active `LC_NUMERIC` narrow decimal separator bytes (encoded in the locale's code page).
pub(crate) unsafe fn numeric_decimal_narrow(l: *mut c_void) -> &'static [u8] {
    if l.is_null() {
        THREAD_VIEW.get().map_or_else(
            || (*ACTIVE_NUMERIC_DEC.load(Ordering::Acquire)).narrow,
            |v| v.decimal.narrow,
        )
    } else {
        let e = &locale_snapshot(l).cats[(LC_NUMERIC - 1) as usize];
        numeric_decimal_for_entry(e).narrow
    }
}

/// Active `LC_NUMERIC` wide (UTF-16) decimal separator code units.
pub(crate) unsafe fn numeric_decimal_wide(l: *mut c_void) -> &'static [u16] {
    if l.is_null() {
        THREAD_VIEW.get().map_or_else(
            || (*ACTIVE_NUMERIC_DEC.load(Ordering::Acquire)).wide,
            |v| v.decimal.wide,
        )
    } else {
        let e = &locale_snapshot(l).cats[(LC_NUMERIC - 1) as usize];
        numeric_decimal_for_entry(e).wide
    }
}

/// Encode `s` into `cp` bytes (`0` or `65001` => UTF-8).
pub(crate) fn encode_in_cp(s: &str, cp: u32) -> Vec<u8> {
    if cp == 0 || cp == 65001 {
        return s.as_bytes().to_vec();
    }
    let w = to_wide(s);
    kstr::encode_utf16_to_cp(cp, &w, Some(b'?'))
        .map(|(b, _)| b)
        .unwrap_or_else(|_| s.as_bytes().to_vec())
}

/// `(is_c, cp, bcp47)` for the active `LC_COLLATE` or an explicit `_locale_t`.
pub(super) unsafe fn collate_cp_and_bcp47(l: *mut c_void) -> (bool, u32, String) {
    if l.is_null() {
        with_locale_state(|st, _| {
            let e = &st.cats[(LC_COLLATE - 1) as usize];
            (e.is_c, e.cp, e.bcp47.clone())
        })
    } else {
        let e = &locale_snapshot(l).cats[(LC_COLLATE - 1) as usize];
        (e.is_c, e.cp, e.bcp47.clone())
    }
}

pub(crate) struct TimeLocaleNames {
    pub is_c: bool,
    pub cp: u32,
    pub bcp47: String,
    pub days_abbr: [String; 7],
    pub days: [String; 7],
    pub mon_abbr: [String; 12],
    pub mons: [String; 12],
    pub ampm: [String; 2],
    pub short_date: String,
    pub long_date: String,
    pub time_fmt: String,
}

fn c_time_names() -> &'static TimeLocaleNames {
    static C: OnceLock<TimeLocaleNames> = OnceLock::new();
    C.get_or_init(|| TimeLocaleNames {
        is_c: true,
        cp: 0,
        bcp47: String::new(),
        days_abbr: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].map(String::from),
        days: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"].map(String::from),
        mon_abbr: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].map(String::from),
        mons: [
            "January", "February", "March", "April", "May", "June",
            "July", "August", "September", "October", "November", "December",
        ]
        .map(String::from),
        ampm: ["AM".into(), "PM".into()],
        short_date: "MM/dd/yy".into(),
        long_date: "dddd, MMMM dd, yyyy".into(),
        time_fmt: "HH:mm:ss".into(),
    })
}

static ACTIVE_TIME_NAMES: std::sync::atomic::AtomicPtr<TimeLocaleNames> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

fn time_names_for_entry(e: &LocaleEntry) -> &'static TimeLocaleNames {
    if e.is_c {
        return c_time_names();
    }
    static CACHE: OnceLock<Mutex<HashMap<(String, u32), &'static TimeLocaleNames>>> = OnceLock::new();
    let m = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (e.bcp47.clone(), e.cp);
    let mut g = m.lock().unwrap();
    if let Some(&t) = g.get(&key) {
        return t;
    }
    let cdef = c_time_names();
    let Some(loc) = kstr::resolve_locale_tag(&e.bcp47).map(|l| l.with_gregorian_calendar()) else {
        return cdef;
    };
    let q = |lctype: u32, fallback: &str| -> String {
        kstr::locale_info_for(&loc, lctype)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    // Windows LCTYPE day numbering is Mon=0..Sun=6; C struct tm.tm_wday is Sun=0..Sat=6.
    let days: [String; 7] = std::array::from_fn(|wd| {
        let lctype = if wd == 0 { 0x30 } else { 0x2A + (wd as u32 - 1) };
        q(lctype, &cdef.days[wd])
    });
    let days_abbr: [String; 7] = std::array::from_fn(|wd| {
        let lctype = if wd == 0 { 0x37 } else { 0x31 + (wd as u32 - 1) };
        q(lctype, &cdef.days_abbr[wd])
    });
    let mons: [String; 12] = std::array::from_fn(|mo| q(0x38 + mo as u32, &cdef.mons[mo]));
    let mon_abbr: [String; 12] = std::array::from_fn(|mo| q(0x44 + mo as u32, &cdef.mon_abbr[mo]));
    let ampm = [q(0x28, &cdef.ampm[0]), q(0x29, &cdef.ampm[1])];
    let short_date = q(0x1F, &cdef.short_date);
    let long_date = q(0x20, &cdef.long_date);
    let time_fmt = q(0x1003, &cdef.time_fmt);
    let leaked: &'static TimeLocaleNames = Box::leak(Box::new(TimeLocaleNames {
        is_c: false,
        cp: e.cp,
        bcp47: e.bcp47.clone(),
        days_abbr,
        days,
        mon_abbr,
        mons,
        ampm,
        short_date,
        long_date,
        time_fmt,
    }));
    g.insert(key, leaked);
    leaked
}

/// Active `LC_TIME` localized names/patterns for the active locale (`l == NULL`) or explicit `_locale_t`.
pub(crate) unsafe fn time_locale_names(l: *mut c_void) -> &'static TimeLocaleNames {
    if l.is_null() {
        if let Some(view) = THREAD_VIEW.get() {
            return view.time;
        }
        let p = ACTIVE_TIME_NAMES.load(Ordering::Acquire);
        if p.is_null() { c_time_names() } else { &*p }
    } else {
        let e = &locale_snapshot(l).cats[(LC_TIME - 1) as usize];
        time_names_for_entry(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocaleEntry {
    is_c: bool,
    bcp47: String,
    crt_name: String,
    cp: u32,
}

impl LocaleEntry {
    fn c_locale() -> Self {
        Self {
            is_c: true,
            bcp47: String::new(),
            crt_name: "C".into(),
            cp: 0,
        }
    }
    fn user_default() -> Self {
        Self {
            is_c: false,
            bcp47: "en-US".into(),
            crt_name: "English_United States.utf8".into(),
            cp: 65001,
        }
    }
    fn max_char_size(&self) -> i32 {
        if self.is_c || self.cp == 0 {
            1
        } else {
            kstr::cp_max_char_size(self.cp) as i32
        }
    }
}

struct LocaleState {
    /// Categories 0..5 correspond to LC_COLLATE(1)..LC_TIME(5).
    cats: [LocaleEntry; 5],
}

fn global_state() -> &'static Mutex<LocaleState> {
    static ST: OnceLock<Mutex<LocaleState>> = OnceLock::new();
    ST.get_or_init(|| {
        Mutex::new(LocaleState {
            cats: [
                LocaleEntry::c_locale(),
                LocaleEntry::c_locale(),
                LocaleEntry::c_locale(),
                LocaleEntry::c_locale(),
                LocaleEntry::c_locale(),
            ],
        })
    })
}

// Wine dlls/msvcrt/mtdll.h maps _SETLOCALE_LOCK to the same recursive
// lock exposed through _lock(19) and _unlock(19) by the legacy CRT.
const SETLOCALE_LOCK: i32 = 19;

struct LocaleGuard(std::marker::PhantomData<*mut ()>);

impl LocaleGuard {
    fn acquire() -> Self {
        unsafe { _lock_locales() };
        Self(std::marker::PhantomData)
    }
}

impl Drop for LocaleGuard {
    fn drop(&mut self) {
        unsafe { _unlock_locales() };
    }
}

fn with_locale_state<T>(f: impl FnOnce(&mut LocaleState, bool) -> T) -> T {
    if per_thread_locale() {
        THREAD_LOCALE.with(|slot| f(slot.borrow_mut().as_mut().unwrap(), true))
    } else {
        // Keep termination deferred until the recursive _SETLOCALE_LOCK
        // has been released too, even when a nested allocator lock exits.
        let _defer = crate::thread::TerminateDeferGuard::enter();
        let _guard = LocaleGuard::acquire();
        f(&mut global_state().lock().unwrap(), false)
    }
}

fn publish_locale(st: &LocaleState, private: bool) {
    legacy_layout::update_current(private, true);
    let ctype = &st.cats[(LC_CTYPE - 1) as usize];
    let collate = &st.cats[(LC_COLLATE - 1) as usize];
    let numeric = &st.cats[(LC_NUMERIC - 1) as usize];
    let icu_id = if ctype.is_c || ctype.cp == 0 {
        String::new()
    } else {
        kstr::resolve_locale_tag(&ctype.bcp47).map(|r| r.icu_id).unwrap_or_default()
    };
    let dec = numeric_decimal_for_entry(numeric);
    let tnames = time_names_for_entry(&st.cats[(LC_TIME - 1) as usize]);
    let handles = st.cats.each_ref().map(|cat| {
        if cat.is_c { 0 } else { kstr::resolve_locale_tag(&cat.bcp47).map_or(0, |loc| loc.lcid) }
    });
    crt::refresh_ctype_tables(ctype.cp, &icu_id, private);
    let table = unsafe { crt::__pctype_func() };
    if private {
        THREAD_VIEW.set(Some(LocaleView {
            is_c: ctype.is_c,
            ctype: ctype.cp,
            collate: collate.cp,
            decimal: dec,
            time: tnames,
        }));
        crate::msvcrt::locale::publish_local_locale(ctype.max_char_size(), table, handles);
        return;
    }
    C_LOCALE.store(ctype.is_c, Ordering::Relaxed);
    CTYPE_CP.store(ctype.cp, Ordering::Relaxed);
    COLLATE_CP.store(collate.cp, Ordering::Relaxed);
    ACTIVE_NUMERIC_DEC.store(dec as *const NumericDecimal as *mut NumericDecimal, Ordering::Release);
    ACTIVE_TIME_NAMES.store(tnames as *const TimeLocaleNames as *mut TimeLocaleNames, Ordering::Release);
    crate::msvcrt::locale::publish_locale(
        ctype.cp, collate.cp, ctype.max_char_size(), table, handles,
    );
}

fn intern_bytes(bytes: &[u8]) -> *mut u8 {
    struct SyncMap(Mutex<HashMap<Vec<u8>, usize>>);
    unsafe impl Sync for SyncMap {}
    static CACHE: OnceLock<SyncMap> = OnceLock::new();
    let m = &CACHE.get_or_init(|| SyncMap(Mutex::new(HashMap::new()))).0;
    let mut g = m.lock().unwrap();
    if let Some(&p) = g.get(bytes) {
        return p as *mut u8;
    }
    let mut v = bytes.to_vec();
    v.push(0);
    let p = Box::leak(v.into_boxed_slice()).as_mut_ptr();
    g.insert(bytes.to_vec(), p as usize);
    p
}

fn intern_ansi(s: &str) -> *mut u8 {
    intern_bytes(s.as_bytes())
}

pub(super) fn intern_in_cp_str(s: &str, cp: u32) -> *const u8 {
    intern_in_cp(s, cp)
}

pub(crate) fn intern_wide_str(s: &str) -> *const u16 {
    intern_wide(s) as *const u16
}

fn intern_in_cp(s: &str, cp: u32) -> *const u8 {
    if cp == 0 || cp == 65001 {
        return intern_bytes(s.as_bytes());
    }
    let w = to_wide(s);
    match kstr::encode_utf16_to_cp(cp, &w, Some(b'?')) {
        Ok((bytes, _)) => intern_bytes(&bytes),
        Err(_) => intern_bytes(s.as_bytes()),
    }
}

fn intern_wide(s: &str) -> *mut u16 {
    struct SyncMap(Mutex<HashMap<String, usize>>);
    unsafe impl Sync for SyncMap {}
    static CACHE: OnceLock<SyncMap> = OnceLock::new();
    let m = &CACHE.get_or_init(|| SyncMap(Mutex::new(HashMap::new()))).0;
    let mut g = m.lock().unwrap();
    if let Some(&p) = g.get(s) {
        return p as *mut u16;
    }
    let p = leak_wide_z(s);
    g.insert(s.to_string(), p as usize);
    p
}

fn parse_codepage_suffix(s: &str) -> Option<u32> {
    let u = s.trim().to_ascii_uppercase();
    match u.as_str() {
        "UTF8" | "UTF-8" | "ACP" | "OCP" => Some(65001),
        _ => {
            let n = u.parse::<u32>().ok()?;
            if kstr::valid_cp(n) {
                Some(kstr::resolve_cp(n))
            } else {
                None
            }
        }
    }
}

/// Map legacy MSVC CRT language/country names and 3-letter abbreviations to BCP-47 tags.
fn legacy_crt_to_bcp47(lang_part: &str) -> Option<&'static str> {
    let lc = lang_part.trim().to_ascii_lowercase().replace('-', "_");
    let (lang, country) = match lc.split_once('_') {
        Some((l, c)) => (l.trim(), Some(c.trim())),
        None => (lc.as_str(), None),
    };
    Some(match (lang, country) {
        ("english" | "enu", None | Some("united states" | "usa" | "us")) => "en-US",
        ("english" | "eng", Some("united kingdom" | "uk" | "gbr" | "britain" | "great britain")) => "en-GB",
        ("english" | "enc", Some("canada" | "can")) => "en-CA",
        ("english" | "ena", Some("australia" | "aus")) => "en-AU",
        ("english", Some("ireland" | "irl")) => "en-IE",
        ("english", Some("new zealand" | "nzl")) => "en-NZ",
        ("english", Some("india" | "ind")) => "en-IN",
        ("german" | "deu" | "ger", None | Some("germany" | "deu" | "de")) => "de-DE",
        ("german" | "dea", Some("austria" | "aut")) => "de-AT",
        ("german" | "des", Some("switzerland" | "che" | "swiss")) => "de-CH",
        ("german", Some("belgium" | "bel")) => "de-BE",
        ("french" | "fra" | "fre", None | Some("france" | "fra" | "fr")) => "fr-FR",
        ("french" | "frc", Some("canada" | "can")) => "fr-CA",
        ("french" | "frs", Some("switzerland" | "che")) => "fr-CH",
        ("french" | "frb", Some("belgium" | "bel")) => "fr-BE",
        ("japanese" | "jpn", None | Some("japan" | "jpn" | "jp")) => "ja-JP",
        ("chinese" | "chs" | "chinese-simplified" | "chinese_simplified", None | Some("china" | "chn" | "cn" | "prc" | "simplified")) => "zh-CN",
        ("chinese" | "cht" | "chinese-traditional" | "chinese_traditional", Some("taiwan" | "twn" | "tw" | "traditional")) => "zh-TW",
        ("chinese", Some("hong kong" | "hong kong sar" | "hong kong sar china" | "hkg" | "hk")) => "zh-HK",
        ("korean" | "kor", None | Some("korea" | "south korea" | "republic of korea" | "kor" | "kr")) => "ko-KR",
        ("spanish" | "esp" | "esn", None | Some("spain" | "esp" | "es")) => "es-ES",
        ("spanish" | "esm", Some("mexico" | "mex" | "mx")) => "es-MX",
        ("italian" | "ita", None | Some("italy" | "ita" | "it")) => "it-IT",
        ("portuguese" | "ptb", None | Some("brazil" | "bra" | "br")) => "pt-BR",
        ("portuguese" | "ptg", Some("portugal" | "prt" | "pt")) => "pt-PT",
        ("russian" | "rus", None | Some("russia" | "rus" | "ru")) => "ru-RU",
        ("dutch" | "nld", None | Some("netherlands" | "nld" | "nl" | "holland")) => "nl-NL",
        ("dutch", Some("belgium" | "bel")) => "nl-BE",
        ("swedish" | "sve", None | Some("sweden" | "swe" | "se")) => "sv-SE",
        ("finnish" | "fin", None | Some("finland" | "fin" | "fi")) => "fi-FI",
        ("danish" | "dan", None | Some("denmark" | "dnk" | "dk")) => "da-DK",
        ("norwegian" | "nor" | "norwegian-bokmal", None | Some("norway" | "nor" | "no")) => "nb-NO",
        ("polish" | "plk", None | Some("poland" | "pol" | "pl")) => "pl-PL",
        ("czech" | "csy", None | Some("czechia" | "czech republic" | "cze" | "cz")) => "cs-CZ",
        ("hungarian" | "hun", None | Some("hungary" | "hun" | "hu")) => "hu-HU",
        ("turkish" | "trk", None | Some("turkey" | "turkiye" | "türkiye" | "tur" | "tr")) => "tr-TR",
        ("greek" | "ell", None | Some("greece" | "grc" | "gr")) => "el-GR",
        ("hebrew" | "heb", None | Some("israel" | "isr" | "il")) => "he-IL",
        ("arabic" | "ara", None | Some("saudi arabia" | "sau" | "sa")) => "ar-SA",
        ("thai" | "tha", None | Some("thailand" | "tha" | "th")) => "th-TH",
        ("ukrainian" | "ukr", None | Some("ukraine" | "ukr" | "ua")) => "uk-UA",
        ("vietnamese" | "vit", None | Some("vietnam" | "vnm" | "vn")) => "vi-VN",
        ("romanian" | "rom", None | Some("romania" | "rou" | "ro")) => "ro-RO",
        ("bulgarian" | "bgr", None | Some("bulgaria" | "bgr" | "bg")) => "bg-BG",
        ("croatian" | "hrv", None | Some("croatia" | "hrv" | "hr")) => "hr-HR",
        ("slovak" | "sky", None | Some("slovakia" | "svk" | "sk")) => "sk-SK",
        ("indonesian" | "ind", None | Some("indonesia" | "idn" | "id")) => "id-ID",
        ("hindi" | "hin", None | Some("india" | "ind" | "in")) => "hi-IN",
        _ => return None,
    })
}

fn generated_crt_names() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lookup_generated_crt_name(base: &str) -> Option<String> {
    generated_crt_names()
        .lock()
        .unwrap()
        .get(&base.trim().to_ascii_lowercase())
        .cloned()
}

fn format_crt_name(loc: &ResolvedLocale, cp: u32) -> String {
    let lang = kstr::locale_info_for(loc, 0x1001).unwrap_or_else(|| loc.bcp47.clone());
    let country = kstr::locale_info_for(loc, 0x1002).unwrap_or_default();
    let cp_str = if cp == 65001 { "utf8".to_string() } else { cp.to_string() };
    let candidate = if country.is_empty() {
        lang
    } else {
        format!("{lang}_{country}")
    };
    // Ensure every formatted CRT name round-trips back to the exact BCP-47 locale tag when
    // passed back to `setlocale`/`_create_locale` (including inside composite `LC_ALL` strings).
    let base = {
        let key = candidate.to_ascii_lowercase();
        let mut map = generated_crt_names().lock().unwrap();
        match map.get(&key) {
            Some(existing) if existing != &loc.bcp47 => loc.bcp47.clone(),
            Some(_) => candidate,
            None => {
                map.insert(key, loc.bcp47.clone());
                candidate
            }
        }
    };
    format!("{base}.{cp_str}")
}

fn parse_single_locale(name: &str) -> Option<LocaleEntry> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("C") || trimmed.eq_ignore_ascii_case("POSIX") {
        return Some(LocaleEntry::c_locale());
    }
    if trimmed.is_empty() {
        return Some(LocaleEntry::user_default());
    }
    // `.codepage` shorthand (e.g. `.UTF8`, `.1252`, `.ACP`, `.OCP`, `.932`)
    if let Some(cp_part) = trimmed.strip_prefix('.') {
        let cp = parse_codepage_suffix(cp_part)?;
        let loc = kstr::resolve_locale_tag("en-US")?;
        return Some(LocaleEntry {
            is_c: false,
            bcp47: loc.bcp47.clone(),
            crt_name: format_crt_name(&loc, cp),
            cp,
        });
    }
    // Split optional `.codepage` suffix from the right (so country names like "St. Lucia" stay
    // intact), after stripping any `@modifier`.
    let no_mod = trimmed.split('@').next().unwrap_or(trimmed).trim();
    let (base, cp_opt) = match no_mod.rsplit_once('.') {
        Some((b, c)) => {
            if let Some(cp) = parse_codepage_suffix(c) {
                (b.trim(), Some(cp))
            } else if lookup_generated_crt_name(no_mod).is_some() {
                (no_mod, None)
            } else {
                return None;
            }
        }
        None => (no_mod, None),
    };
    if base.eq_ignore_ascii_case("C") || base.eq_ignore_ascii_case("POSIX") {
        let cp = cp_opt.unwrap_or(0);
        if cp == 0 {
            return Some(LocaleEntry::c_locale());
        }
        return Some(LocaleEntry {
            is_c: false,
            bcp47: "en-US".into(),
            crt_name: format!("C.{cp}"),
            cp,
        });
    }
    let generated = lookup_generated_crt_name(base);
    let bcp47_candidate = generated
        .as_deref()
        .or_else(|| legacy_crt_to_bcp47(base))
        .unwrap_or(base);
    let loc = kstr::resolve_locale_tag(bcp47_candidate)?;
    if loc.invariant {
        return Some(LocaleEntry::c_locale());
    }
    let default_cp = kstr::locale_info_for(&loc, 0x1004)
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&c| c != 0 && kstr::valid_cp(c))
        .unwrap_or(65001);
    let cp = cp_opt.unwrap_or(default_cp);
    Some(LocaleEntry {
        is_c: false,
        bcp47: loc.bcp47.clone(),
        crt_name: format_crt_name(&loc, cp),
        cp,
    })
}

fn format_current_name(st: &LocaleState, cat: i32) -> String {
    if cat == LC_ALL {
        let first = &st.cats[0].crt_name;
        if st.cats.iter().all(|c| &c.crt_name == first) {
            first.clone()
        } else {
            format!(
                "LC_COLLATE={};LC_CTYPE={};LC_MONETARY={};LC_NUMERIC={};LC_TIME={}",
                st.cats[0].crt_name,
                st.cats[1].crt_name,
                st.cats[2].crt_name,
                st.cats[3].crt_name,
                st.cats[4].crt_name,
            )
        }
    } else {
        st.cats[(cat - 1) as usize].crt_name.clone()
    }
}

fn apply_setlocale(cat: i32, name: Option<&str>) -> Option<String> {
    if !(LC_ALL..=LC_TIME).contains(&cat) {
        return None;
    }
    let result = with_locale_state(|st, private| set_locale_state(st, private, cat, name));
    if name.is_some() && result.is_some() {
        crate::msvcrt::ptd::refresh_locale();
    }
    result
}

fn set_locale_state(st: &mut LocaleState, private: bool, cat: i32, name: Option<&str>) -> Option<String> {
    if let Some(n) = name {
        if cat == LC_ALL && n.contains(';') && n.contains('=') {
            // Composite string: `LC_COLLATE=...;LC_CTYPE=...;...`
            let mut next = st.cats.clone();
            for part in n.split(';') {
                let (k, v) = part.split_once('=')?;
                let idx = match k.trim() {
                    "LC_COLLATE" => 0,
                    "LC_CTYPE" => 1,
                    "LC_MONETARY" => 2,
                    "LC_NUMERIC" => 3,
                    "LC_TIME" => 4,
                    _ => return None,
                };
                next[idx] = parse_single_locale(v)?;
            }
            st.cats = next;
        } else {
            let entry = parse_single_locale(n)?;
            if cat == LC_ALL {
                for slot in &mut st.cats {
                    *slot = entry.clone();
                }
            } else {
                st.cats[(cat - 1) as usize] = entry;
            }
        }
        publish_locale(st, private);
    }
    Some(format_current_name(st, cat))
}

pub unsafe extern "win64" fn setlocale(cat: i32, name: *const u8) -> *mut u8 {
    let req = from_ansi_opt(name);
    match apply_setlocale(cat, req.as_deref()) {
        Some(res) => {
            log::debug!("setlocale({cat}, {req:?}) -> {res:?}");
            intern_ansi(&res)
        }
        None => std::ptr::null_mut(),
    }
}

pub unsafe extern "win64" fn _wsetlocale(cat: i32, name: *const u16) -> *mut u16 {
    let req = from_wide_opt(name);
    match apply_setlocale(cat, req.as_deref()) {
        Some(res) => {
            log::debug!("_wsetlocale({cat}, {req:?}) -> {res:?}");
            intern_wide(&res)
        }
        None => std::ptr::null_mut(),
    }
}

#[repr(C)]
pub struct Lconv {
    pub decimal_point: *const u8,
    pub thousands_sep: *const u8,
    pub grouping: *const u8,
    pub int_curr_symbol: *const u8,
    pub currency_symbol: *const u8,
    pub mon_decimal_point: *const u8,
    pub mon_thousands_sep: *const u8,
    pub mon_grouping: *const u8,
    pub positive_sign: *const u8,
    pub negative_sign: *const u8,
    pub int_frac_digits: u8,
    pub frac_digits: u8,
    pub p_cs_precedes: u8,
    pub p_sep_by_space: u8,
    pub n_cs_precedes: u8,
    pub n_sep_by_space: u8,
    pub p_sign_posn: u8,
    pub n_sign_posn: u8,
    pub w_decimal_point: *const u16,
    pub w_thousands_sep: *const u16,
    pub w_int_curr_symbol: *const u16,
    pub w_currency_symbol: *const u16,
    pub w_mon_decimal_point: *const u16,
    pub w_mon_thousands_sep: *const u16,
    pub w_positive_sign: *const u16,
    pub w_negative_sign: *const u16,
}
unsafe impl Sync for Lconv {}
unsafe impl Send for Lconv {}

// Wine's __lconv_init switches the eight unavailable C monetary fields
// from CHAR_MAX to UCHAR_MAX. Publish immutable snapshots so concurrent
// readers never see a mix of signed and unsigned sentinels.
static C_MONETARY_MAX: AtomicU8 = AtomicU8::new(i8::MAX as u8);

pub unsafe extern "win64" fn __initialize_lconv_for_unsigned_char() -> i32 {
    C_MONETARY_MAX.store(u8::MAX, Ordering::Release);
    0
}

fn lconv_c(unavailable: u8) -> &'static Lconv {
    static SIGNED: OnceLock<Lconv> = OnceLock::new();
    static UNSIGNED: OnceLock<Lconv> = OnceLock::new();
    let slot = if unavailable == u8::MAX { &UNSIGNED } else { &SIGNED };
    slot.get_or_init(|| {
        let e = leak_ansi_z("");
        let we = leak_wide_z("");
        Lconv {
            decimal_point: leak_ansi_z("."),
            thousands_sep: e,
            grouping: e,
            int_curr_symbol: e,
            currency_symbol: e,
            mon_decimal_point: e,
            mon_thousands_sep: e,
            mon_grouping: e,
            positive_sign: e,
            negative_sign: e,
            int_frac_digits: unavailable,
            frac_digits: unavailable,
            p_cs_precedes: unavailable,
            p_sep_by_space: unavailable,
            n_cs_precedes: unavailable,
            n_sep_by_space: unavailable,
            p_sign_posn: unavailable,
            n_sign_posn: unavailable,
            w_decimal_point: leak_wide_z("."),
            w_thousands_sep: we,
            w_int_curr_symbol: we,
            w_currency_symbol: we,
            w_mon_decimal_point: we,
            w_mon_thousands_sep: we,
            w_positive_sign: we,
            w_negative_sign: we,
        }
    })
}

fn grouping_bytes(s: &str) -> String {
    let mut out = String::new();
    for p in s.split(';') {
        if let Ok(n) = p.trim().parse::<u8>() {
            if n == 0 {
                break;
            }
            out.push(n as char);
        }
    }
    out
}

fn build_lconv(num: &LocaleEntry, mon: &LocaleEntry) -> *const Lconv {
    let unavailable = if mon.is_c { C_MONETARY_MAX.load(Ordering::Acquire) } else { 0 };
    if num.is_c && mon.is_c {
        return lconv_c(unavailable);
    }
    let key = format!("{}|{}|{}|{}|{unavailable}", num.bcp47, num.cp, mon.bcp47, mon.cp);
    struct SyncMap(Mutex<HashMap<String, usize>>);
    unsafe impl Sync for SyncMap {}
    static CACHE: OnceLock<SyncMap> = OnceLock::new();
    let m = &CACHE.get_or_init(|| SyncMap(Mutex::new(HashMap::new()))).0;
    let mut g = m.lock().unwrap();
    if let Some(&ptr) = g.get(&key) {
        return ptr as *const Lconv;
    }

    let (dec_pt, thou_sep, grp) = if num.is_c {
        (".".to_string(), String::new(), String::new())
    } else if let Some(loc) = kstr::resolve_locale_tag(&num.bcp47) {
        (
            kstr::locale_info_for(&loc, 0x0E).unwrap_or_else(|| ".".into()),
            kstr::locale_info_for(&loc, 0x0F).unwrap_or_else(|| ",".into()),
            grouping_bytes(&kstr::locale_info_for(&loc, 0x10).unwrap_or_else(|| "3;0".into())),
        )
    } else {
        (".".to_string(), ",".to_string(), "\x03".to_string())
    };

    let (
        int_curr,
        curr_sym,
        mon_dec,
        mon_thou,
        mon_grp,
        pos_s,
        neg_s,
        frac_d,
        p_cs_precedes,
        p_sep_by_space,
        n_cs_precedes,
        n_sep_by_space,
        p_sign_posn,
        n_sign_posn,
    ) = if mon.is_c {
        (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            unavailable,
            unavailable,
            unavailable,
            unavailable,
            unavailable,
            unavailable,
            unavailable,
        )
    } else if let Some(loc) = kstr::resolve_locale_tag(&mon.bcp47) {
        let q_u8 = |lctype: u32, def: u8| -> u8 {
            kstr::locale_info_for(&loc, lctype)
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(def)
        };
        (
            kstr::locale_info_for(&loc, 0x15).unwrap_or_else(|| "USD".into()),
            kstr::locale_info_for(&loc, 0x14).unwrap_or_else(|| "$".into()),
            kstr::locale_info_for(&loc, 0x16).unwrap_or_else(|| ".".into()),
            kstr::locale_info_for(&loc, 0x17).unwrap_or_else(|| ",".into()),
            grouping_bytes(&kstr::locale_info_for(&loc, 0x18).unwrap_or_else(|| "3;0".into())),
            kstr::locale_info_for(&loc, 0x50).unwrap_or_default(),
            kstr::locale_info_for(&loc, 0x51).unwrap_or_else(|| "-".into()),
            q_u8(0x19, 2),
            q_u8(0x54, 1),
            q_u8(0x55, 0),
            q_u8(0x56, 1),
            q_u8(0x57, 0),
            q_u8(0x52, 3),
            q_u8(0x53, 1),
        )
    } else {
        (
            "USD".into(),
            "$".into(),
            ".".into(),
            ",".into(),
            "\x03".into(),
            String::new(),
            "-".into(),
            2u8,
            1u8,
            0u8,
            1u8,
            0u8,
            3u8,
            1u8,
        )
    };

    let lc = Box::leak(Box::new(Lconv {
        decimal_point: intern_in_cp(&dec_pt, num.cp),
        thousands_sep: intern_in_cp(&thou_sep, num.cp),
        grouping: intern_ansi(&grp),
        int_curr_symbol: intern_in_cp(&int_curr, mon.cp),
        currency_symbol: intern_in_cp(&curr_sym, mon.cp),
        mon_decimal_point: intern_in_cp(&mon_dec, mon.cp),
        mon_thousands_sep: intern_in_cp(&mon_thou, mon.cp),
        mon_grouping: intern_ansi(&mon_grp),
        positive_sign: intern_in_cp(&pos_s, mon.cp),
        negative_sign: intern_in_cp(&neg_s, mon.cp),
        int_frac_digits: frac_d,
        frac_digits: frac_d,
        p_cs_precedes,
        p_sep_by_space,
        n_cs_precedes,
        n_sep_by_space,
        p_sign_posn,
        n_sign_posn,
        w_decimal_point: intern_wide(&dec_pt),
        w_thousands_sep: intern_wide(&thou_sep),
        w_int_curr_symbol: intern_wide(&int_curr),
        w_currency_symbol: intern_wide(&curr_sym),
        w_mon_decimal_point: intern_wide(&mon_dec),
        w_mon_thousands_sep: intern_wide(&mon_thou),
        w_positive_sign: intern_wide(&pos_s),
        w_negative_sign: intern_wide(&neg_s),
    }));
    let ptr = lc as *const Lconv;
    g.insert(key, ptr as usize);
    ptr
}

pub unsafe extern "win64" fn localeconv() -> *const Lconv {
    let (num, mon) = with_locale_state(|st, _| (
        st.cats[(LC_NUMERIC - 1) as usize].clone(),
        st.cats[(LC_MONETARY - 1) as usize].clone(),
    ));
    build_lconv(&num, &mon)
}

pub unsafe extern "win64" fn ___lc_codepage_func() -> u32 {
    mb_cp()
}
pub unsafe extern "win64" fn ___lc_collate_cp_func() -> u32 {
    THREAD_VIEW.get().map_or_else(|| COLLATE_CP.load(Ordering::Relaxed), |v| v.collate)
}
pub unsafe extern "win64" fn ___mb_cur_max_func() -> i32 {
    let cp = mb_cp();
    if cp == 0 {
        1
    } else {
        kstr::cp_max_char_size(cp) as i32
    }
}
pub unsafe extern "win64" fn ___mb_cur_max_l_func(l: *mut c_void) -> i32 {
    if l.is_null() {
        return ___mb_cur_max_func();
    }
    let obj = locale_snapshot(l);
    obj.cats[(LC_CTYPE - 1) as usize].max_char_size()
}

pub unsafe extern "win64" fn ___lc_locale_name_func() -> *const *const u16 {
    let key = with_locale_state(|st, _| {
        let mut ptrs = [0usize; 6];
        for (dst, e) in ptrs[1..].iter_mut().zip(&st.cats) {
            if !e.is_c {
                *dst = intern_wide(&e.bcp47) as usize;
            }
        }
        // LC_ALL is a selector, without its own name. See Wine's
        // msvcr120/tests/msvcr120.c test____lc_locale_name_func.
        ptrs
    });
    struct SyncMap(Mutex<HashMap<[usize; 6], usize>>);
    unsafe impl Sync for SyncMap {}
    static CACHE: OnceLock<SyncMap> = OnceLock::new();
    let m = &CACHE.get_or_init(|| SyncMap(Mutex::new(HashMap::new()))).0;
    let mut g = m.lock().unwrap();
    if let Some(&p) = g.get(&key) {
        return p as *const *const u16;
    }
    let leaked: &'static [usize; 6] = Box::leak(Box::new(key));
    let ptr = leaked.as_ptr() as usize;
    g.insert(key, ptr);
    ptr as *const *const u16
}

pub unsafe extern "win64" fn _configthreadlocale(flag: i32) -> i32 {
    config_thread_locale(flag, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn config_thread_locale(
    flag: i32,
    invalid: fn(&str),
) -> i32 {
    const ENABLE: i32 = 1;
    const DISABLE: i32 = 2;
    let old = if per_thread_locale() { ENABLE } else { DISABLE };
    match flag {
        0 => {}
        ENABLE if old == DISABLE => {
            let st = with_locale_state(|global, _| LocaleState { cats: global.cats.clone() });
            set_thread_mbcp(MB_CODEPAGE.load(Ordering::Acquire));
            publish_locale(&st, true);
            THREAD_LOCALE.replace(Some(st));
        }
        DISABLE if old == ENABLE => {
            legacy_layout::update_current(true, true);
            legacy_layout::update_current(true, false);
            THREAD_VIEW.set(None);
            THREAD_MBCP.set(None);
            crt::clear_thread_ctype_tables();
            THREAD_LOCALE.take();
        }
        ENABLE | DISABLE => {}
        _ => {
            invalid_locale_param("_configthreadlocale", invalid);
            return -1;
        }
    }
    crate::msvcrt::ptd::set_private_locale(per_thread_locale());
    if flag == DISABLE && old == ENABLE {
        crate::msvcrt::ptd::refresh_locale();
    }
    old
}

pub unsafe extern "win64" fn _lock_locales() {
    crate::msvcrt::_lock(SETLOCALE_LOCK);
}

pub unsafe extern "win64" fn _unlock_locales() {
    crate::msvcrt::_unlock(SETLOCALE_LOCK);
}

// Win64 corecrt.h exposes the first three fields of __crt_locale_data.
// _chvalidchk_l and _ischartype_l read this prefix directly, even when
// no call to a function in this DLL occurs.
#[repr(C)]
struct LocalePublic {
    pctype: *const u16,
    mb_cur_max: i32,
    lc_codepage: u32,
}
const _: () = assert!(std::mem::size_of::<LocalePublic>() == 16);
const _: () = assert!(std::mem::offset_of!(LocalePublic, mb_cur_max) == 8);
const _: () = assert!(std::mem::offset_of!(LocalePublic, lc_codepage) == 12);

enum LocaleStorage {
    Modern {
        _info: Box<LocalePublic>,
        _mb: Box<legacy_layout::MbcInfo>,
    },
    Legacy {
        _views: Box<legacy_layout::LegacyLayout>,
    },
}

#[repr(C)]
struct LocaleHandle {
    // Exactly the two pointers in the public _locale_tstruct.
    pair: [usize; 2],
    _storage: LocaleStorage,
}

struct LocaleSnapshot {
    pair: [usize; 2],
    mbcs_codepage: u32,
    cats: [LocaleEntry; 5],
}

// Keep Rust strings outside the guest-visible _locale_tstruct. Callers can
// copy its two pointers to a packed record. Such a borrowed view is valid
// until the owning locale is freed. Never cast one to a Rust allocation.
fn live_locales() -> &'static Mutex<HashMap<usize, Arc<LocaleSnapshot>>> {
    static LIVE: OnceLock<Mutex<HashMap<usize, Arc<LocaleSnapshot>>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn locale_snapshot(l: *mut c_void) -> Arc<LocaleSnapshot> {
    let pair = l.cast::<[usize; 2]>().read_unaligned();
    let live = live_locales().lock().unwrap();
    let known = live.get(&(l as usize)).filter(|s| s.pair == pair)
        .or_else(|| live.values().find(|s| s.pair == pair));
    if let Some(snapshot) = known {
        return Arc::clone(snapshot);
    }
    drop(live);
    // Foreign _locale_t internals are not interchangeable between CRTs.
    // Don't traverse a stale or unrecognized locinfo as a Rust object.
    log::warn!("unrecognized _locale_t view {l:p}, using C classification");
    errno::set(EINVAL);
    static C: OnceLock<Arc<LocaleSnapshot>> = OnceLock::new();
    Arc::clone(C.get_or_init(|| Arc::new(LocaleSnapshot {
        pair: [0; 2],
        mbcs_codepage: 0,
        cats: std::array::from_fn(|_| LocaleEntry::c_locale()),
    })))
}

fn own_locale(
    cats: [LocaleEntry; 5], mbcs_codepage: u32, version: u16, current: bool,
) -> Option<*mut c_void> {
    let (pair, storage) = if version >= 140 {
        let ctype = &cats[(LC_CTYPE - 1) as usize];
        let icu = if ctype.is_c {
            String::new()
        } else {
            kstr::resolve_locale_tag(&ctype.bcp47).map(|r| r.icu_id).unwrap_or_default()
        };
        let (base, _, _) = crt::locale_table_ptrs(ctype.cp, &icu);
        let info = Box::new(LocalePublic {
            pctype: base.wrapping_add(1), // the preceding entry is EOF
            mb_cur_max: ctype.max_char_size(),
            lc_codepage: ctype.cp,
        });
        let mb = legacy_layout::make_mbcinfo(mbcs_codepage, ctype);
        let pair = [std::ptr::from_ref(&*info) as usize, std::ptr::from_ref(&*mb) as usize];
        (pair, LocaleStorage::Modern { _info: info, _mb: mb })
    } else {
        let views = Box::new(legacy_layout::new(&cats, mbcs_codepage, version, current)?);
        let (locinfo, mbcinfo) = views.pointers();
        ([locinfo as usize, mbcinfo as usize], LocaleStorage::Legacy { _views: views })
    };
    let handle = Box::into_raw(Box::new(LocaleHandle { pair, _storage: storage }));
    let snapshot = Arc::new(LocaleSnapshot { pair, mbcs_codepage, cats });
    live_locales().lock().unwrap().insert(handle as usize, snapshot);
    Some(handle.cast())
}

fn build_locale_obj(cat: i32, raw: &str, version: u16) -> Option<*mut c_void> {
    let mut cats = [
        LocaleEntry::c_locale(),
        LocaleEntry::c_locale(),
        LocaleEntry::c_locale(),
        LocaleEntry::c_locale(),
        LocaleEntry::c_locale(),
    ];
    if cat == LC_ALL && raw.contains(';') && raw.contains('=') {
        for part in raw.split(';') {
            let (k, v) = part.split_once('=')?;
            let idx = match k.trim() {
                "LC_COLLATE" => 0,
                "LC_CTYPE" => 1,
                "LC_MONETARY" => 2,
                "LC_NUMERIC" => 3,
                "LC_TIME" => 4,
                _ => return None,
            };
            cats[idx] = parse_single_locale(v)?;
        }
    } else {
        let entry = parse_single_locale(raw)?;
        if cat == LC_ALL {
            for slot in &mut cats {
                *slot = entry.clone();
            }
        } else {
            cats[(cat - 1) as usize] = entry;
        }
    }
    let mbcs_codepage = cats[(LC_CTYPE - 1) as usize].cp;
    own_locale(cats, mbcs_codepage, version, false)
}

pub unsafe extern "win64" fn _create_locale(cat: i32, name: *const u8) -> *mut c_void {
    create_locale_for(cat, name, 140)
}

unsafe fn create_locale_for(cat: i32, name: *const u8, version: u16) -> *mut c_void {
    if !(LC_ALL..=LC_TIME).contains(&cat) || name.is_null() {
        return std::ptr::null_mut();
    }
    build_locale_obj(cat, &from_ansi(name), version).unwrap_or(std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wcreate_locale(cat: i32, name: *const u16) -> *mut c_void {
    wcreate_locale_for(cat, name, 140)
}

unsafe fn wcreate_locale_for(cat: i32, name: *const u16, version: u16) -> *mut c_void {
    if !(LC_ALL..=LC_TIME).contains(&cat) || name.is_null() {
        return std::ptr::null_mut();
    }
    build_locale_obj(cat, &from_wide(name), version).unwrap_or(std::ptr::null_mut())
}
pub unsafe extern "win64" fn _free_locale(l: *mut c_void) {
    if l.is_null() {
        return;
    }
    let owned = live_locales().lock().unwrap().remove(&(l as usize));
    if owned.is_some() {
        // Drop the locale after releasing the registry, including any
        // legacy time snapshot and reference-counted category tables.
        drop(Box::from_raw(l.cast::<LocaleHandle>()));
    } else {
        errno::set(EINVAL);
    }
}
pub unsafe extern "win64" fn _get_current_locale() -> *mut c_void {
    current_locale_for(140)
}

// _initptd optionally inherits an existing locinfo. Only acquire references
// from a live manager-owned allocation, never from a guest-supplied pointer.
pub(crate) fn ptd_layout(version: u16, locinfo: *mut c_void) -> Option<legacy_layout::LegacyLayout> {
    let cats = with_locale_state(|st, _| st.cats.clone());
    let mut view = legacy_layout::new(&cats, unsafe { _getmbcp() } as u32, version, true)?;
    if !locinfo.is_null() && view.pointers().0 != locinfo {
        let registry = live_locales().lock().unwrap();
        let (addr, _) = registry.iter().find(|(_, s)| s.pair[0] == locinfo as usize)?;
        // _free_locale removes the entry under this same lock before
        // destroying the handle. Its private storage follows the guest pair.
        let storage = unsafe { &(*(*addr as *const LocaleHandle))._storage };
        let LocaleStorage::Legacy { _views } = storage else { return None };
        view.borrow_locinfo(_views);
    }
    Some(view)
}

unsafe fn current_locale_for(version: u16) -> *mut c_void {
    let cats = with_locale_state(|st, _| st.cats.clone());
    own_locale(cats, _getmbcp() as u32, version, true).unwrap_or(std::ptr::null_mut())
}
pub unsafe extern "win64" fn __acrt_get_qualified_locale(_a: *const c_void, _b: *mut c_void, _c: *mut c_void) -> i32 {
    0
}
pub unsafe extern "win64" fn _getmbcp() -> i32 {
    THREAD_MBCP.get().unwrap_or_else(|| MB_CODEPAGE.load(Ordering::Acquire))
}
pub unsafe extern "win64" fn _setmbcp(cp: i32) -> i32 {
    let resolved = match cp {
        _MB_CP_SBCS => 0,
        _MB_CP_OEM => 437,
        _MB_CP_ANSI => ACP as i32,
        _MB_CP_LOCALE => mb_cp() as i32,
        c if c > 0 && kstr::valid_cp(c as u32) => kstr::resolve_cp(c as u32) as i32,
        _ => {
            errno::set(EINVAL);
            return -1;
        }
    };
    if per_thread_locale() {
        set_thread_mbcp(resolved);
    } else {
        publish_mbctype(Some(resolved));
    }
    crate::msvcrt::ptd::refresh_locale();
    0
}


/// The multibyte string API uses _setmbcp, independently of isleadbyte and
/// the standard C character conversion routines, which use LC_CTYPE.
pub(super) unsafe fn mbcs_cp(l: *mut c_void) -> u32 {
    if l.is_null() {
        _getmbcp() as u32
    } else {
        locale_snapshot(l).mbcs_codepage
    }
}

pub unsafe extern "win64" fn _isleadbyte_l(c: i32, l: *mut c_void) -> i32 {
    crt::_isctype_l(c, crt::_LEADBYTE as i32, l)
}

pub unsafe extern "win64" fn isleadbyte(c: i32) -> i32 {
    crt::_isctype(c, crt::_LEADBYTE as i32)
}

pub unsafe extern "win64" fn _isblank_l(c: i32, l: *mut c_void) -> i32 {
    // The UCRT _l entry uses just the table bit, unlike the pre-140 CRT.
    crt::_isctype_l(c, crt::_BLANK as i32, l)
}

pub unsafe extern "win64" fn __iswcsym(c: u16) -> i32 {
    (c == b'_' as u16 || crt::iswalnum(c) != 0) as i32
}

pub unsafe extern "win64" fn __iswcsymf(c: u16) -> i32 {
    (c == b'_' as u16 || crt::iswalpha(c) != 0) as i32
}

pub unsafe extern "win64" fn _iswcsym_l(c: u16, l: *mut c_void) -> i32 {
    (c == b'_' as u16 || _iswalnum_l(c, l) != 0) as i32
}

pub unsafe extern "win64" fn _iswcsymf_l(c: u16, l: *mut c_void) -> i32 {
    (c == b'_' as u16 || _iswalpha_l(c, l) != 0) as i32
}

pub unsafe extern "win64" fn is_wctype(c: u16, mask: u16) -> i32 {
    crt::iswctype(c, mask)
}

// The public MSVCRT _ALPHA mask includes both case bits, while the
// kernel's C1_ALPHA and our raw ctype table bit are just 0x0100.
const ALPHA_MASK: u16 = crt::ALPHA_MASK;
const GRAPH_MASK: u16 = ALPHA_MASK | crt::_DIGIT | crt::_PUNCT;
const PRINT_MASK: u16 = GRAPH_MASK | crt::_BLANK;

pub unsafe extern "win64" fn wctype(property: *const u8) -> u16 {
    if property.is_null() {
        return 0;
    }
    match cstr_slice(property) {
        b"alnum" => ALPHA_MASK | crt::_DIGIT,
        b"alpha" => ALPHA_MASK,
        b"cntrl" => crt::_CONTROL,
        b"digit" => crt::_DIGIT,
        b"graph" => GRAPH_MASK,
        b"lower" => crt::_LOWER,
        b"print" => PRINT_MASK,
        b"punct" => crt::_PUNCT,
        b"space" => crt::_SPACE,
        b"upper" => crt::_UPPER,
        b"xdigit" => crt::_HEX,
        _ => 0,
    }
}

pub unsafe extern "win64" fn wctrans(property: *const u8) -> u16 {
    if property.is_null() {
        return 0;
    }
    match cstr_slice(property) {
        b"toupper" => 1,
        b"tolower" => 2,
        _ => 0,
    }
}

pub unsafe extern "win64" fn towctrans(c: u16, category: u16) -> u16 {
    if category == 1 { crt::towupper(c) } else { crt::towlower(c) }
}

// Wine's wide classification uses the Unicode tables independent of
// LC_CTYPE. The locale only affects conversion to/from multibyte text.
// Use explicit signatures so the ARM64 Win64 pass guards each wint_t.
pub unsafe extern "win64" fn _iswalnum_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswalnum(c)
}
pub unsafe extern "win64" fn _iswalpha_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswalpha(c)
}
pub unsafe extern "win64" fn _iswcntrl_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswcntrl(c)
}
pub unsafe extern "win64" fn _iswdigit_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswdigit(c)
}
pub unsafe extern "win64" fn _iswgraph_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswgraph(c)
}
pub unsafe extern "win64" fn _iswlower_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswlower(c)
}
pub unsafe extern "win64" fn _iswprint_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswprint(c)
}
pub unsafe extern "win64" fn _iswpunct_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswpunct(c)
}
pub unsafe extern "win64" fn _iswspace_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswspace(c)
}
pub unsafe extern "win64" fn _iswupper_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswupper(c)
}
pub unsafe extern "win64" fn _iswxdigit_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswxdigit(c)
}
pub unsafe extern "win64" fn _iswblank_l(c: u16, _l: *mut c_void) -> i32 {
    crt::iswblank(c)
}

const NLSCMPERROR: i32 = i32::MAX;

fn invalid_locale_param(name: &str, invalid: fn(&str)) {
    errno::set(EINVAL);
    invalid(name);
}

unsafe fn compare_units(a: &[u16], b: &[u16], tag: &str, ignore_case: bool) -> i32 {
    let (Ok(na), Ok(nb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        errno::set(EINVAL);
        return NLSCMPERROR;
    };
    let loc = to_wide_z(tag);
    let flags = if ignore_case { 1 /* NORM_IGNORECASE */ } else { 0x1000 /* SORT_STRINGSORT */ };
    let ret = kstr::CompareStringEx(
        loc.as_ptr(), flags, a.as_ptr(), na, b.as_ptr(), nb,
        std::ptr::null_mut(), std::ptr::null_mut(), 0,
    );
    if ret == 0 {
        errno::set(EINVAL);
        NLSCMPERROR
    } else {
        ret - 2
    }
}

// The _mbs collation APIs use the multibyte code page for DBCS,
// independently of LC_COLLATE. Non-DBCS locales take the strcoll path.
// Character-counted DBCS prefixes can have different byte lengths.
pub(super) unsafe fn mb_collate(
    a: *const u8, b: *const u8, n: usize, m: usize, ignore_case: bool, l: *mut c_void,
) -> i32 {
    checked_mb_collate(a, b, n, m, ignore_case, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_mb_collate(
    a: *const u8, b: *const u8, n: usize, m: usize, ignore_case: bool, l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    if n == 0 && m == 0 { return 0; }
    if a.is_null() || b.is_null() || n > i32::MAX as usize || m > i32::MAX as usize {
        invalid_locale_param("_mbscoll_l", invalid);
        return NLSCMPERROR;
    }
    let cp = mbcs_cp(l);
    let tag = match cp {
        932 => "ja-JP",
        936 => "zh-CN",
        949 => "ko-KR",
        950 => "zh-TW",
        _ => return checked_narrow_coll(a, b, Some(n), ignore_case, l, invalid),
    };
    let (Ok(wa), Ok(wb)) = (decode_collate(a, n, cp), decode_collate(b, m, cp)) else {
        errno::set(EINVAL);
        return NLSCMPERROR;
    };
    let (Ok(na), Ok(nb)) = (i32::try_from(wa.len()), i32::try_from(wb.len())) else {
        errno::set(EINVAL);
        return NLSCMPERROR;
    };
    let loc = to_wide_z(tag);
    let result = kstr::CompareStringEx(
        loc.as_ptr(), u32::from(ignore_case), wa.as_ptr(), na, wb.as_ptr(), nb,
        std::ptr::null_mut(), std::ptr::null_mut(), 0,
    );
    if result == 0 { errno::set(EINVAL); return NLSCMPERROR; }
    result - 2
}

pub unsafe extern "win64" fn _mbsnbcoll_l(
    a: *const u8, b: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    mb_collate(a, b, n, n, false, l)
}
pub unsafe extern "win64" fn _mbsnbicoll_l(
    a: *const u8, b: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    mb_collate(a, b, n, n, true, l)
}
pub unsafe extern "win64" fn _mbscoll_l(a: *const u8, b: *const u8, l: *mut c_void) -> i32 {
    _mbsnbcoll_l(a, b, i32::MAX as usize, l)
}
pub unsafe extern "win64" fn _mbsicoll_l(a: *const u8, b: *const u8, l: *mut c_void) -> i32 {
    _mbsnbicoll_l(a, b, i32::MAX as usize, l)
}
pub unsafe extern "win64" fn _mbsnbcoll(a: *const u8, b: *const u8, n: usize) -> i32 {
    _mbsnbcoll_l(a, b, n, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _mbsnbicoll(a: *const u8, b: *const u8, n: usize) -> i32 {
    _mbsnbicoll_l(a, b, n, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _mbscoll(a: *const u8, b: *const u8) -> i32 {
    _mbscoll_l(a, b, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _mbsicoll(a: *const u8, b: *const u8) -> i32 {
    _mbsicoll_l(a, b, std::ptr::null_mut())
}

unsafe fn decode_collate(s: *const u8, max: usize, cp: u32) -> Result<Vec<u16>, u32> {
    let bytes = std::slice::from_raw_parts(s, crt::strnlen(s, max));
    kstr::decode_cp_to_utf16(cp, bytes)
}

pub(super) unsafe fn narrow_coll(
    a: *const u8, b: *const u8, max: Option<usize>, ignore_case: bool, l: *mut c_void,
) -> i32 {
    checked_narrow_coll(a, b, max, ignore_case, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_narrow_coll(
    a: *const u8, b: *const u8, max: Option<usize>, ignore_case: bool, l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    let n = max.unwrap_or(usize::MAX);
    if n == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() || max.is_some_and(|n| n > i32::MAX as usize) {
        invalid_locale_param("_strcoll_l", invalid);
        return NLSCMPERROR;
    }
    let (is_c, cp, tag) = collate_cp_and_bcp47(l);
    if is_c {
        return if ignore_case { crt::checked_strnicmp(a, b, max.unwrap_or(i32::MAX as usize), l, invalid) } else { crt::strncmp(a, b, n) };
    }
    match (decode_collate(a, n, cp), decode_collate(b, n, cp)) {
        (Ok(wa), Ok(wb)) => compare_units(&wa, &wb, &tag, ignore_case),
        _ => {
            errno::set(EILSEQ);
            NLSCMPERROR
        }
    }
}

pub(super) unsafe fn wide_coll(
    a: *const u16, b: *const u16, max: Option<usize>, ignore_case: bool, l: *mut c_void,
) -> i32 {
    checked_wide_coll(a, b, max, ignore_case, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_wide_coll(
    a: *const u16, b: *const u16, max: Option<usize>, ignore_case: bool, l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    let n = max.unwrap_or(usize::MAX);
    if n == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() || max.is_some_and(|n| n > i32::MAX as usize) {
        invalid_locale_param("_wcscoll_l", invalid);
        return NLSCMPERROR;
    }
    let (is_c, _, tag) = collate_cp_and_bcp47(l);
    if is_c {
        return if ignore_case { crt::checked_wcsnicmp(a, b, n, l, invalid) } else { crt::wcsncmp(a, b, n) };
    }
    // CompareStringEx accepts aligned UTF-16 slices internally. Copy guest
    // code units without imposing a host alignment requirement.
    let wa = read_wide_slice(a, crt::wcsnlen(a, n));
    let wb = read_wide_slice(b, crt::wcsnlen(b, n));
    compare_units(&wa, &wb, &tag, ignore_case)
}

macro_rules! collate_exports {
    ($unit:ty, $cmp:ident, $full:ident, $fold:ident, $prefix:ident, $prefix_fold:ident) => {
        pub unsafe extern "win64" fn $full(a: *const $unit, b: *const $unit, l: *mut c_void) -> i32 {
            $cmp(a, b, None, false, l)
        }
        pub unsafe extern "win64" fn $fold(a: *const $unit, b: *const $unit, l: *mut c_void) -> i32 {
            $cmp(a, b, None, true, l)
        }
        pub unsafe extern "win64" fn $prefix(a: *const $unit, b: *const $unit, n: usize, l: *mut c_void) -> i32 {
            $cmp(a, b, Some(n), false, l)
        }
        pub unsafe extern "win64" fn $prefix_fold(a: *const $unit, b: *const $unit, n: usize, l: *mut c_void) -> i32 {
            $cmp(a, b, Some(n), true, l)
        }
    };
}

collate_exports!(u8, narrow_coll, _strcoll_l, _stricoll_l, _strncoll_l, _strnicoll_l);
collate_exports!(u16, wide_coll, _wcscoll_l, _wcsicoll_l, _wcsncoll_l, _wcsnicoll_l);
// @exports _strcoll_l _stricoll_l _strncoll_l _strnicoll_l
// @exports _wcscoll_l _wcsicoll_l _wcsncoll_l _wcsnicoll_l

// The C locale copies up to n elements and pads with zeros, even when the
// source is too long to terminate. Other locales return byte sort weights
// (widened one byte at a time for wcsxfrm) with a single trailing zero.
unsafe fn transform<T: Copy + From<u8>>(
    dest: *mut T, src: *const T, n: usize, l: *mut c_void,
    len: impl FnOnce(*const T) -> usize,
    decode: impl FnOnce(*const T, usize, u32) -> Result<Vec<u16>, u32>,
    invalid: fn(&str),
) -> usize {
    // Microsoft Learn strxfrm, wcsxfrm. Reject excessive counts before
    // reading the source, consulting the locale or padding the output.
    if src.is_null() || (dest.is_null() && n != 0) || n > i32::MAX as usize {
        invalid_locale_param("_strxfrm_l", invalid);
        return NLSCMPERROR as usize;
    }
    let (is_c, cp, tag) = collate_cp_and_bcp47(l);
    let len = len(src);
    if is_c {
        let copied = n.min(len);
        if copied != 0 {
            std::ptr::copy(src.cast::<u8>(), dest.cast::<u8>(), copied * std::mem::size_of::<T>());
        }
        if n > copied {
            std::ptr::write_bytes(dest.add(copied).cast::<u8>(), 0, (n - copied) * std::mem::size_of::<T>());
        }
        return len;
    }
    if len == 0 {
        if n != 0 {
            dest.write_unaligned(T::from(0));
        }
        return 0;
    }
    let loc = to_wide_z(&tag);
    let key = decode(src, len, cp).ok().and_then(|units| {
        let count = i32::try_from(units.len()).ok()?;
        let map = |out: *mut u16, cap| kstr::LCMapStringEx(
            loc.as_ptr(), 0x400, units.as_ptr(), count, out, cap,
            std::ptr::null_mut(), std::ptr::null_mut(), 0,
        );
        let need = map(std::ptr::null_mut(), 0);
        if need <= 0 {
            return None;
        }
        let mut bytes = vec![0u8; need as usize];
        if map(bytes.as_mut_ptr().cast(), need) != need || bytes.last() != Some(&0) {
            return None;
        }
        Some(bytes)
    });
    let Some(key) = key else {
        if n != 0 {
            dest.write_unaligned(T::from(0));
        }
        errno::set(EILSEQ);
        return NLSCMPERROR as usize;
    };
    if n != 0 {
        if n < key.len() {
            dest.write_unaligned(T::from(0));
            errno::set(ERANGE);
        } else {
            for (i, &byte) in key.iter().enumerate() {
                dest.add(i).write_unaligned(T::from(byte));
            }
        }
    }
    key.len() - 1
}

pub unsafe extern "win64" fn _strxfrm_l(dest: *mut u8, src: *const u8, n: usize, l: *mut c_void) -> usize {
    checked_strxfrm(dest, src, n, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_strxfrm(
    dest: *mut u8, src: *const u8, n: usize, l: *mut c_void,
    invalid: fn(&str),
) -> usize {
    transform(dest, src, n, l, |s| crt::strlen(s), |s, len, cp| {
        kstr::decode_cp_to_utf16(cp, std::slice::from_raw_parts(s, len))
    }, invalid)
}

pub unsafe extern "win64" fn _wcsxfrm_l(dest: *mut u16, src: *const u16, n: usize, l: *mut c_void) -> usize {
    checked_wcsxfrm(dest, src, n, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_wcsxfrm(
    dest: *mut u16, src: *const u16, n: usize, l: *mut c_void,
    invalid: fn(&str),
) -> usize {
    transform(dest, src, n, l, |s| crt::wcslen(s), |s, len, _| Ok(read_wide_slice(s, len)), invalid)
}


// The CRT byte table reserves index zero for EOF. A byte can belong to
// multiple classes, including both lead and trail. CPINFO only supplies
// the lead ranges, the trail ranges are from Wine's g_cpextrainfo.
const MB_KANA: u8 = 0x01;
const MB_PUNCT: u8 = 0x02;
const MB_LEAD: u8 = 0x04;
const MB_TRAIL: u8 = 0x08;
const MB_UPPER: u8 = 0x10;
const MB_LOWER: u8 = 0x20;

pub(super) fn mb_lead(cp: u32, b: u8) -> bool {
    cp != 0 && unsafe { kstr::IsDBCSLeadByteEx(cp, b) != 0 }
}

fn mb_trail(cp: u32, b: u8) -> bool {
    match cp {
        932 => matches!(b, 0x40..=0x7e | 0x80..=0xfc),
        936 => (0x40..=0xfe).contains(&b),
        949 => (0x41..=0xfe).contains(&b),
        950 => matches!(b, 0x40..=0x7e | 0xa1..=0xfe),
        _ => false,
    }
}

fn mb_legal(cp: u32, c: u32) -> bool {
    mb_lead(cp, (c >> 8) as u8) && mb_trail(cp, c as u8)
}

// IBM EBCDIC code pages have no ASCII-compatible lower half.
pub(super) fn has_ascii_prefix(cp: u32) -> bool {
    !matches!(cp, 37 | 500 | 875 | 1026)
}

pub(super) fn mb_unit(cp: u32, c: u32) -> Option<u16> {
    if c < 0x80 && has_ascii_prefix(cp) {
        return Some(c as u16);
    }
    if cp == 0 {
        return None;
    }
    let bytes = (c as u16).to_be_bytes();
    let src = if c > 0xff { &bytes[..] } else { &bytes[1..] };
    let units = kstr::decode_cp_to_utf16_strict(cp, src, true).ok()?;
    match units.as_slice() {
        [u] => Some(*u),
        _ => None,
    }
}

pub(super) fn build_mbctype(cp: u32) -> [u8; 257] {
    let mut table = [0; 257];
    for b in 0..=u8::MAX {
        let mut flags = if mb_trail(cp, b) { MB_TRAIL } else { 0 };
        if mb_lead(cp, b) {
            flags |= MB_LEAD;
        } else if let Some(unit) = mb_unit(cp, b as u32) {
            let bits = kstr::ctype1(unit);
            if bits & crt::_UPPER != 0 {
                flags |= MB_UPPER;
            }
            if bits & crt::_LOWER != 0 {
                flags |= MB_LOWER;
            }
        }
        if cp == 932 {
            flags |= match b {
                0xa1..=0xa5 => MB_PUNCT,
                0xa6..=0xdf => MB_KANA,
                _ => 0,
            };
        }
        table[b as usize + 1] = flags;
    }
    table
}

// Legacy data imports and __p__mbctype have to agree even when the caller
// keeps the address across _setmbcp. Initialize ASCII before any CRT call,
// then refresh the whole table whenever the selected code page changes.
const fn initial_mbctype() -> [AtomicU8; 257] {
    let mut table = [const { AtomicU8::new(0) }; 257];
    let mut b = 0usize;
    while b < 26 {
        table[b'A' as usize + 1 + b] = AtomicU8::new(MB_UPPER);
        table[b'a' as usize + 1 + b] = AtomicU8::new(MB_LOWER);
        b += 1;
    }
    table
}
pub(crate) static LEGACY_MBCTYPE: [AtomicU8; 257] = initial_mbctype();

fn publish_mbctype(selected: Option<i32>) {
    static PUBLISHED: Mutex<bool> = Mutex::new(false);
    let mut published = crate::thread::defer_lock(&PUBLISHED);
    if selected.is_none() && *published { return; }
    let cp = selected.unwrap_or_else(|| MB_CODEPAGE.load(Ordering::Relaxed));
    let (entry, casemap) = super::mbcs::codepage_tables(cp as u32);
    for (dst, &flags) in LEGACY_MBCTYPE.iter().zip(entry.iter()) {
        dst.store(flags, Ordering::Relaxed);
    }
    if selected.is_some() {
        legacy_layout::update_current(false, false);
    }
    super::mbcs::publish_mbcasemap(&casemap);
    *published = true;
    MB_CODEPAGE.store(cp, Ordering::Release);
}

fn set_thread_mbcp(cp: i32) {
    if THREAD_MBCP.get() == Some(cp) {
        return;
    }
    legacy_layout::update_current(true, false);
    let (flags, casemap) = super::mbcs::codepage_tables(cp as u32);
    THREAD_MBCTYPE.set(flags);
    THREAD_MBCASEMAP.set(casemap);
    THREAD_MBCP.set(Some(cp));
}

pub(super) fn thread_mbcasemap() -> Option<*mut u8> {
    per_thread_locale().then(|| THREAD_MBCASEMAP.with(|table| table.as_ptr().cast()))
}

pub unsafe extern "win64" fn __p__mbctype() -> *mut u8 {
    if per_thread_locale() {
        return THREAD_MBCTYPE.with(|table| table.as_ptr().cast());
    }
    publish_mbctype(None);
    LEGACY_MBCTYPE.as_ptr().cast_mut().cast()
}

// Character APIs have two entry points. The plain form takes the current
// multibyte code page and the _l form uses the supplied locale snapshot.
macro_rules! mb_classifier {
    ($($name:ident, $local:ident => |$c:ident, $cp:ident| $body:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(c: u32) -> i32 {
            $local(c, std::ptr::null_mut())
        }
        pub unsafe extern "win64" fn $local($c: u32, l: *mut c_void) -> i32 {
            let $cp = mbcs_cp(l);
            ($body) as i32
        }
    )*};
}

mb_classifier! {
    _ismbblead, _ismbblead_l => |c, cp| mb_lead(cp, c as u8);
    _ismbbtrail, _ismbbtrail_l => |c, cp| mb_trail(cp, c as u8);
    _ismbclegal, _ismbclegal_l => |c, cp| mb_legal(cp, c);
    _ismbbkana, _ismbbkana_l => |c, cp| cp == 932 && (0xa1..=0xdf).contains(&c);
    _ismbchira, _ismbchira_l => |c, cp| cp == 932 && (0x829f..=0x82f1).contains(&c);
    _ismbckata, _ismbckata_l => |c, cp| cp == 932 && (0x8340..=0x8396).contains(&c) && c != 0x837f;
    _ismbcl0, _ismbcl0_l => |c, cp| cp == 932 && (0x8140..=0x889e).contains(&c) && mb_legal(cp, c);
    _ismbcl1, _ismbcl1_l => |c, cp| cp == 932 && (0x889f..=0x9872).contains(&c) && mb_legal(cp, c);
    _ismbcl2, _ismbcl2_l => |c, cp| cp == 932 && (0x989f..=0xeaa4).contains(&c) && mb_legal(cp, c);
}
// @exports _ismbblead _ismbblead_l _ismbbtrail _ismbbtrail_l _ismbclegal _ismbclegal_l
// @exports _ismbbkana _ismbbkana_l _ismbchira _ismbchira_l _ismbckata _ismbckata_l
// @exports _ismbcl0 _ismbcl0_l _ismbcl1 _ismbcl1_l _ismbcl2 _ismbcl2_l

fn mb_class(cp: u32, c: u32) -> u16 {
    let Some(wc) = mb_unit(cp, c) else { return 0 };
    let mut bits = crt::wctype_bits(wc);
    // Fullwidth decimal digits on the supported East Asian code pages
    // are C1_DIGIT as well. Rust's char::to_digit only handles ASCII.
    if (0xff10..=0xff19).contains(&wc) {
        bits |= crt::_DIGIT;
    }
    bits
}

fn mb_symbol(cp: u32, c: u32) -> bool {
    let Some(wc) = mb_unit(cp, c) else { return false };
    let mut ty = 0u16;
    unsafe { kstr::GetStringTypeW(4, &wc, 1, &mut ty) != 0 && ty & 8 != 0 }
}

mb_classifier! {
    _ismbcalnum, _ismbcalnum_l => |c, cp| mb_class(cp, c) & (ALPHA_MASK | crt::_DIGIT);
    _ismbcalpha, _ismbcalpha_l => |c, cp| mb_class(cp, c) & ALPHA_MASK;
    _ismbcdigit, _ismbcdigit_l => |c, cp| mb_class(cp, c) & crt::_DIGIT;
    _ismbcgraph, _ismbcgraph_l => |c, cp| mb_class(cp, c) & GRAPH_MASK;
    _ismbclower, _ismbclower_l => |c, cp| mb_class(cp, c) & crt::_LOWER;
    _ismbcprint, _ismbcprint_l => |c, cp| mb_class(cp, c) & PRINT_MASK;
    _ismbcpunct, _ismbcpunct_l => |c, cp| mb_class(cp, c) & crt::_PUNCT;
    _ismbcspace, _ismbcspace_l => |c, cp| mb_class(cp, c) & crt::_SPACE;
    _ismbcupper, _ismbcupper_l => |c, cp| mb_class(cp, c) & crt::_UPPER;
    _ismbcsymbol, _ismbcsymbol_l => |c, cp| mb_symbol(cp, c);
}
// @exports _ismbcalnum _ismbcalnum_l _ismbcalpha _ismbcalpha_l _ismbcdigit _ismbcdigit_l
// @exports _ismbcgraph _ismbcgraph_l _ismbclower _ismbclower_l _ismbcprint _ismbcprint_l
// @exports _ismbcpunct _ismbcpunct_l _ismbcspace _ismbcspace_l _ismbcupper _ismbcupper_l
// @exports _ismbcsymbol _ismbcsymbol_l

const MBC_ILLEGAL: i32 = -1;
const MBC_SINGLE: i32 = 0;
const MBC_LEAD: i32 = 1;
const MBC_TRAIL: i32 = 2;

// Classify a position, not the byte value alone. A dangling lead marks
// the next byte as a trail position even when that byte is illegal.
unsafe fn follows_lead(s: *const u8, count: usize, cp: u32) -> Option<bool> {
    let mut lead = false;
    for i in 0..count {
        let b = s.add(i).read();
        if b == 0 {
            return None;
        }
        lead = !lead && mb_lead(cp, b);
    }
    Some(lead)
}

pub(crate) unsafe fn mb_position(
    start: *const u8, pos: *const u8, l: *mut c_void, trail: bool, invalid: fn(&str),
) -> i32 {
    if start.is_null() || pos.is_null() {
        invalid_locale_param(if trail { "_ismbstrail_l" } else { "_ismbslead_l" }, invalid);
        return 0;
    }
    let Some(count) = (pos as usize).checked_sub(start as usize) else { return 0 };
    let cp = mbcs_cp(l);
    if !matches!(cp, 932 | 936 | 949 | 950) {
        return 0;
    }
    let Some(after_lead) = follows_lead(start, count, cp) else { return 0 };
    if if trail { after_lead } else { !after_lead && mb_lead(cp, pos.read()) } {
        -1
    } else {
        0
    }
}

pub unsafe extern "win64" fn _ismbslead_l(start: *const u8, pos: *const u8, l: *mut c_void) -> i32 {
    mb_position(start, pos, l, false, super::runtime::invalid_parameter)
}

pub unsafe extern "win64" fn _ismbstrail_l(start: *const u8, pos: *const u8, l: *mut c_void) -> i32 {
    mb_position(start, pos, l, true, super::runtime::invalid_parameter)
}

pub unsafe extern "win64" fn _ismbslead(start: *const u8, pos: *const u8) -> i32 {
    _ismbslead_l(start, pos, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _ismbstrail(start: *const u8, pos: *const u8) -> i32 {
    _ismbstrail_l(start, pos, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _mbbtype_l(c: u8, previous: i32, l: *mut c_void) -> i32 {
    let cp = mbcs_cp(l);
    if previous == MBC_LEAD {
        if mb_trail(cp, c) { MBC_TRAIL } else { MBC_ILLEGAL }
    } else if mb_lead(cp, c) {
        MBC_LEAD
    } else if crt::_isprint_l(c as i32, l) != 0 {
        MBC_SINGLE
    } else {
        MBC_ILLEGAL
    }
}

pub unsafe extern "win64" fn _mbbtype(c: u8, previous: i32) -> i32 {
    _mbbtype_l(c, previous, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _mbsbtype_l(s: *const u8, count: usize, l: *mut c_void) -> i32 {
    checked_mbsbtype(s, count, l, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn checked_mbsbtype(
    s: *const u8, count: usize, l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    if s.is_null() {
        invalid_locale_param("_mbsbtype_l", invalid);
        return MBC_ILLEGAL;
    }
    let cp = mbcs_cp(l);
    let Some(lead) = follows_lead(s, count, cp) else { return MBC_ILLEGAL };
    let b = s.add(count).read();
    if lead {
        if mb_trail(cp, b) { MBC_TRAIL } else { MBC_ILLEGAL }
    } else if mb_lead(cp, b) {
        MBC_LEAD
    } else {
        MBC_SINGLE
    }
}

pub unsafe extern "win64" fn _mbsbtype(s: *const u8, count: usize) -> i32 {
    _mbsbtype_l(s, count, std::ptr::null_mut())
}

// Shift-JIS conversion only applies to code page 932. Other code pages
// preserve the complete argument. Invalid JIS pairs in 932 return zero.
macro_rules! sjis_mapping {
    ($($name:ident, $local:ident => |$c:ident| $body:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(c: u32) -> u32 {
            $local(c, std::ptr::null_mut())
        }
        pub unsafe extern "win64" fn $local($c: u32, l: *mut c_void) -> u32 {
            if mbcs_cp(l) != 932 { return $c; }
            $body
        }
    )*};
}

fn jis_to_sjis(c: u32) -> u32 {
    let row = (c >> 8) & 0xff;
    let cell = c & 0xff;
    if !(0x21..=0x7e).contains(&row) || !(0x21..=0x7e).contains(&cell) {
        return 0;
    }
    let lead = (row - 0x21) / 2 + if row < 0x5f { 0x81 } else { 0xc1 };
    let mut trail = cell + if row & 1 != 0 { 0x1f } else { 0x7d };
    trail += u32::from(trail >= 0x7f);
    (lead << 8) | trail
}

fn sjis_to_jis(c: u32) -> u32 {
    let lead = (c >> 8) & 0xff;
    let trail = c & 0xff;
    if !mb_legal(932, c) || lead >= 0xf0 {
        return 0;
    }
    let mut row = 0x21 + (lead - if lead >= 0xe0 { 0xc1 } else { 0x81 }) * 2;
    let cell = if trail >= 0x9f {
        row += 1;
        trail - 0x7e
    } else {
        trail - 0x1f - u32::from(trail > 0x7f)
    };
    (row << 8) | cell
}

// The CRT's halfwidth mappings are intentionally lossy, for instance
// both voiced and unvoiced kana can map to the same one-byte character.
// Lookup data from Wine 12.0-rc2 dlls/msvcrt/mbcs.c (LGPL-2.1-or-later).
#[rustfmt::skip]
const DB_932: [u8; 158] = [
    0x40, 0x49, 0x68, 0x94, 0x90, 0x93, 0x95, 0x66, 0x69, 0x6a, 0x96, 0x7b, 0x43, 0x7c, 0x44,
    0x5e, 0x4f, 0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x46, 0x47, 0x83, 0x81,
    0x84, 0x48, 0x97, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b,
    0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x6d,
    0x8f, 0x6e, 0x4f, 0x76, 0x77, 0x78, 0x79, 0x6d, 0x8f, 0x6e, 0x4f, 0x51, 0x65, 0x81, 0x82,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x91,
    0x92, 0x93, 0x94, 0x95, 0x50, 0x42, 0x75, 0x76, 0x41, 0x45, 0x92, 0x40, 0x42, 0x44, 0x46,
    0x48, 0x83, 0x85, 0x87, 0x62, 0x5b, 0x41, 0x43, 0x45, 0x47, 0x49, 0x4a, 0x4c, 0x4e, 0x50,
    0x52, 0x54, 0x56, 0x58, 0x5a, 0x5c, 0x5e, 0x60, 0x63, 0x65, 0x67, 0x69, 0x6a, 0x6b, 0x6c,
    0x6d, 0x6e, 0x71, 0x74, 0x77, 0x7a, 0x7d, 0x7e, 0x80, 0x81, 0x82, 0x84, 0x86, 0x88, 0x89,
    0x8a, 0x8b, 0x8c, 0x8d, 0x8f, 0x93, 0x4a, 0x4b,
];

#[rustfmt::skip]
const SB_PUNCT_932: [u8; 88] = [
    0x20, 0xa4, 0xa1, 0x2c, 0x2e, 0xa5, 0x3a, 0x3b, 0x3f, 0x21, 0xde, 0xdf, 0x00, 0x00, 0x00,
    0x5e, 0x7e, 0x5f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb0, 0x00, 0x00,
    0x2f, 0x00, 0x00, 0x00, 0x7c, 0x00, 0x00, 0x60, 0x27, 0x00, 0x22, 0x28, 0x29, 0x00, 0x00,
    0x5b, 0x5d, 0x7b, 0x7d, 0x00, 0x00, 0x00, 0x00, 0xa2, 0xa3, 0x00, 0x00, 0x00, 0x00, 0x2b,
    0x2d, 0x00, 0x00, 0x00, 0x00, 0x3d, 0x00, 0x3c, 0x3e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x5c, 0x24, 0x00, 0x00, 0x25, 0x23, 0x26, 0x2a, 0x40,
];

#[rustfmt::skip]
const SB_KANA_932: [u8; 86] = [
    0xa7, 0xb1, 0xa8, 0xb2, 0xa9, 0xb3, 0xaa, 0xb4, 0xab, 0xb5, 0xb6, 0xb6, 0xb7, 0xb7, 0xb8,
    0xb8, 0xb9, 0xb9, 0xba, 0xba, 0xbb, 0xbb, 0xbc, 0xbc, 0xbd, 0xbd, 0xbe, 0xbe, 0xbf, 0xbf,
    0xc0, 0xc0, 0xc1, 0xc1, 0xaf, 0xc2, 0xc2, 0xc3, 0xc3, 0xc4, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8,
    0xc9, 0xca, 0xca, 0xca, 0xcb, 0xcb, 0xcb, 0xcc, 0xcc, 0xcc, 0xcd, 0xcd, 0xcd, 0xce, 0xce,
    0xce, 0xcf, 0xd0, 0xd1, 0xd2, 0xd3, 0xac, 0xd4, 0xad, 0xd5, 0xae, 0xd6, 0xd7, 0xd8, 0xd9,
    0xda, 0xdb, 0xdc, 0xdc, 0xb2, 0xb4, 0xa6, 0xdd, 0xb3, 0xb6, 0xb9,
];

fn to_double_byte(c: u32) -> u32 {
    let (prefix, index) = match c {
        0x20..=0x7e => (if (c as u8).is_ascii_alphanumeric() { 0x8200 } else { 0x8100 }, c - 0x20),
        0xa1..=0xdf => (if (0xa6..=0xdd).contains(&c) && c != 0xb0 { 0x8300 } else { 0x8100 }, c - 0xa1 + 0x5f),
        _ => return c,
    };
    prefix | DB_932[index as usize] as u32
}

fn to_single_byte(c: u32) -> u32 {
    match c {
        0x829f..=0x82f1 => SB_KANA_932[(c - 0x829f) as usize] as u32,
        0x8340..=0x8396 if c != 0x837f => SB_KANA_932[(c - 0x8340 - u32::from(c > 0x837f)) as usize] as u32,
        0x8140..=0x8197 => match SB_PUNCT_932[(c - 0x8140) as usize] {
            0 => c,
            b => b as u32,
        },
        0x824f..=0x8258 | 0x8260..=0x8279 => c - 0x821f,
        0x8281..=0x829a => c - 0x8220,
        _ => c,
    }
}

sjis_mapping! {
    _mbcjistojms, _mbcjistojms_l => |c| jis_to_sjis(c);
    _mbcjmstojis, _mbcjmstojis_l => |c| sjis_to_jis(c);
    _mbbtombc, _mbbtombc_l => |c| to_double_byte(c);
    _mbctombb, _mbctombb_l => |c| to_single_byte(c);
    _mbctohira, _mbctohira_l => |c| match c {
        0x8340..=0x8393 if c != 0x837f => c - 0x8340 + 0x829f - u32::from(c > 0x837f),
        _ => c,
    };
    _mbctokata, _mbctokata_l => |c| match c {
        0x829f..=0x82f1 => c - 0x829f + 0x8340 + u32::from(c >= 0x82de),
        _ => c,
    };
}
// @exports _mbcjistojms _mbcjistojms_l _mbcjmstojis _mbcjmstojis_l _mbbtombc _mbbtombc_l
// @exports _mbctombb _mbctombb_l _mbctohira _mbctohira_l _mbctokata _mbctokata_l

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_locale_handle_publishes_inline_classification_and_supports_packed_views() {
        unsafe {
            let create: unsafe extern "win64" fn(i32, *const u8) -> *mut c_void = std::mem::transmute(
                crate::lookup("ucrtbase.dll", "_create_locale").unwrap(),
            );
            let release: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(
                crate::lookup("ucrtbase.dll", "_free_locale").unwrap(),
            );
            assert!(create(LC_ALL, std::ptr::null()).is_null());
            assert!(create(6, b"de-DE\0".as_ptr()).is_null());
            let narrow = create(LC_ALL, b"de-DE\0".as_ptr());
            let wide = _wcreate_locale(LC_CTYPE, to_wide_z("ja-JP").as_ptr());
            assert!(!narrow.is_null() && !wide.is_null());
            let pair = narrow.cast::<[usize; 2]>().read_unaligned();
            let ctype = (pair[0] as *const LocalePublic).read_unaligned();
            assert_eq!((ctype.lc_codepage, ctype.mb_cur_max), (1252, 1));
            assert_eq!(ctype.pctype.offset(-1).read_unaligned(), 0);
            assert_ne!(ctype.pctype.add(0xe4).read_unaligned() & crt::_ALPHA, 0);
            let pair = wide.cast::<[usize; 2]>().read_unaligned();
            let ctype = (pair[0] as *const LocalePublic).read_unaligned();
            assert_eq!((ctype.lc_codepage, ctype.mb_cur_max), (932, 2));
            assert_ne!(ctype.pctype.add(0x82).read_unaligned() & crt::_LEADBYTE, 0);
            assert_eq!((pair[1] as *const u32).add(1).read_unaligned(), 932);
            assert_ne!(*(pair[1] as *const u8).add(28 + 0x83) & MB_LEAD, 0);
            let mut packed = [0x66u8; 18];
            let borrowed = packed.as_mut_ptr().add(1);
            std::ptr::copy_nonoverlapping(narrow.cast::<u8>(), borrowed, 16);
            assert_eq!(locale_obj_cp(borrowed.cast()), 1252);
            assert_eq!(___mb_cur_max_l_func(borrowed.cast()), 1);
            assert_eq!(numeric_decimal_narrow(borrowed.cast()), b",");
            assert_ne!(crt::_isalpha_l(0xe4, borrowed.cast()), 0);
            std::ptr::copy_nonoverlapping(wide.cast::<u8>(), borrowed, 16);
            assert_eq!(locale_obj_cp(borrowed.cast()), 932);
            assert_eq!(mbcs_cp(borrowed.cast()), 932);
            assert_eq!(___mb_cur_max_l_func(borrowed.cast()), 2);
            assert_ne!(_ismbblead_l(0x82, borrowed.cast()), 0);
            assert_eq!((packed[0], packed[17]), (0x66, 0x66));
            release(narrow);
            release(wide);
            release(std::ptr::null_mut());
            let live = live_locales().lock().unwrap();
            assert!(!live.contains_key(&(narrow as usize)));
            assert!(!live.contains_key(&(wide as usize)));
        }
    }

    #[test]
    fn private_locale_and_multibyte_codepage_track_only_the_active_thread() {
        use super::super::mbcs::__p__mbcasemap;
        unsafe {
            let config: unsafe extern "win64" fn(i32) -> i32 = std::mem::transmute(
                crate::lookup("ucrtbase.dll", "_configthreadlocale").unwrap(),
            );
            let saved = apply_setlocale(LC_ALL, None).unwrap();
            let saved_cp = _getmbcp();
            assert_eq!(config(0), 2);
            _lock_locales();
            _lock_locales();
            let set_c = setlocale(LC_ALL, b"C\0".as_ptr());
            _unlock_locales();
            _unlock_locales();
            assert!(!set_c.is_null());
            assert_eq!(_setmbcp(1252), 0);
            let global_mb = __p__mbctype();
            let global_case = __p__mbcasemap();
            assert_eq!(config(1), 2);
            assert_eq!(config(0), 1);
            assert_eq!(_getmbcp(), 1252);
            assert_eq!(crt::__pctype_func(), crt::CTYPE.as_ptr().add(1));
            assert_ne!(__p__mbctype(), global_mb);
            assert_ne!(__p__mbcasemap(), global_case);

            assert!(!setlocale(LC_ALL, b"de-DE\0".as_ptr()).is_null());
            assert!(!_wsetlocale(LC_CTYPE, to_wide_z("ja-JP").as_ptr()).is_null());
            assert_eq!(config(1), 1);
            assert_eq!(mb_cp(), 932);
            assert_eq!(___lc_collate_cp_func(), 1252);
            assert_eq!(___mb_cur_max_func(), 2);
            let names = ___lc_locale_name_func();
            assert!(names.read_unaligned().is_null());
            assert_eq!(from_wide(names.add(1).read_unaligned()), "de-DE");
            assert_eq!(from_wide(names.add(2).read_unaligned()), "ja-JP");
            assert_eq!(from_ansi((*localeconv()).decimal_point), ",");
            assert_eq!(numeric_decimal_narrow(std::ptr::null_mut()), b",");
            assert_eq!(numeric_decimal_wide(std::ptr::null_mut()), &[44]);
            assert_eq!(time_locale_names(std::ptr::null_mut()).bcp47, "de-DE");
            assert_ne!(isleadbyte(0x82), 0);
            assert_eq!(_ismbblead(0x82), 0);
            assert_eq!(_setmbcp(_MB_CP_LOCALE), 0);
            assert_eq!(_getmbcp(), 932);
            assert_ne!(*__p__mbctype().add(0x83) & MB_LEAD, 0);
            assert_eq!(*global_mb.add(0x83) & MB_LEAD, 0);
            let snapshot = _get_current_locale();

            std::thread::spawn(|| {
                assert_eq!(_configthreadlocale(0), 2);
                assert!(c_locale_active());
                assert_eq!(_getmbcp(), 1252);
                assert_eq!(numeric_decimal_narrow(std::ptr::null_mut()), b".");
                assert!(time_locale_names(std::ptr::null_mut()).is_c);
                assert!(!setlocale(LC_ALL, b".UTF8\0".as_ptr()).is_null());
                assert_eq!(_setmbcp(_MB_CP_LOCALE), 0);
            }).join().unwrap();

            assert_eq!((mb_cp(), _getmbcp()), (932, 932));
            assert_eq!(config(2), 1);
            assert_eq!((mb_cp(), _getmbcp()), (65001, 65001));
            assert_eq!(config(2), 2);
            assert_eq!(__p__mbctype(), global_mb);
            assert_eq!(__p__mbcasemap(), global_case);
            assert_eq!(___mb_cur_max_l_func(snapshot), 2);
            assert_eq!(mbcs_cp(snapshot), 932);
            assert_eq!(numeric_decimal_narrow(snapshot), b",");
            _free_locale(snapshot);
            apply_setlocale(LC_ALL, Some(&saved)).unwrap();
            assert_eq!(_setmbcp(saved_cp), 0);
        }
    }

    #[test]
    fn invalid_locale_mode_dispatches_outside_the_locale_lock_and_preserves_state() {
        use super::super::runtime::_set_thread_local_invalid_parameter_handler;
        static MODE: AtomicI32 = AtomicI32::new(-1);
        unsafe extern "win64" fn invalid(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            MODE.store(_configthreadlocale(0), Ordering::Relaxed);
            0
        }
        unsafe {
            let saved = errno::get();
            let handler = _set_thread_local_invalid_parameter_handler(invalid as *const () as usize);
            let old = _configthreadlocale(1);
            let result = _configthreadlocale(99);
            let error = errno::get();
            _set_thread_local_invalid_parameter_handler(handler);
            _configthreadlocale(old);
            errno::set(saved);
            assert_eq!(result, -1);
            assert_eq!(MODE.load(Ordering::Relaxed), 1);
            assert_eq!(error, EINVAL);
        }
    }

    #[test]
    fn unsigned_char_startup_selects_all_eight_c_monetary_sentinels() {
        unsafe {
            let c = parse_single_locale("C").unwrap();
            let other = parse_single_locale("de-DE").unwrap();
            let fields = |value: *const Lconv| {
                std::ptr::addr_of!((*value).int_frac_digits).cast::<[u8; 8]>().read_unaligned()
            };
            let previous = C_MONETARY_MAX.swap(127, Ordering::AcqRel);
            let signed = fields(build_lconv(&c, &c));
            let international = fields(build_lconv(&c, &other));
            let mixed = fields(build_lconv(&other, &c));
            let init: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "__initialize_lconv_for_unsigned_char").unwrap());
            let status = init();
            let unsigned = fields(build_lconv(&c, &c));
            let mixed_unsigned = fields(build_lconv(&other, &c));
            let still_international = fields(build_lconv(&c, &other));
            C_MONETARY_MAX.store(previous, Ordering::Release);
            assert_eq!(status, 0);
            assert_eq!((signed, mixed), ([127; 8], [127; 8]));
            assert_eq!((unsigned, mixed_unsigned), ([255; 8], [255; 8]));
            assert_eq!(international, still_international);
        }
    }

    #[test]
    fn mbcs_snapshot_keeps_its_own_codepage_and_character_boundaries() {
        unsafe {
            let previous = _getmbcp();
            assert_eq!(_setmbcp(932), 0);
            let snap = _get_current_locale();
            assert!(!snap.is_null());
            let table = __p__mbctype();
            assert_ne!(*table.add(0x82 + 1) & MB_LEAD, 0);
            assert_eq!(_setmbcp(_MB_CP_SBCS), 0);
            assert_eq!(__p__mbctype(), table);
            assert_eq!(*table.add(0x82 + 1) & MB_LEAD, 0);
            assert_ne!(*table.add(b'A' as usize + 1) & MB_UPPER, 0);
            let text = [0x82, 0xa0, b'A', 0x82, 0];
            let p = text.as_ptr();
            assert_eq!(_ismbslead(p, p), 0);
            assert_eq!(_ismbslead_l(p, p, snap), -1);
            assert_eq!(_ismbstrail_l(p, p.add(1), snap), -1);
            assert_eq!(_ismbslead_l(p, p.add(1), snap), 0);
            for (pos, kind) in [1, 2, 0, 1, -1].into_iter().enumerate() {
                assert_eq!(_mbsbtype_l(p, pos, snap), kind);
            }
            assert_eq!(crt::_mbscmp_l(p, [0xb1, 0].as_ptr(), snap), 1);
            assert_eq!(_mbcjistojms_l(0x2422, snap), 0x82a0);
            assert_eq!(_mbcjmstojis_l(0x82a0, snap), 0x2422);
            assert_eq!(_mbcjmstojis_l(0x817f, snap), 0);
            assert_eq!(_mbctokata_l(0x82a0, snap), 0x8341);
            assert_eq!(_mbctohira_l(0x8341, snap), 0x82a0);
            assert_eq!(_mbbtombc_l(0x41, snap), 0x8260);
            assert_eq!(_mbctombb_l(0x8260, snap), 0x41);
            assert_eq!(_mbcjistojms(0x2422), 0x2422);
            _free_locale(snap);
            assert_eq!(_setmbcp(previous), 0);
        }
    }

    #[test]
    fn c_sort_keys_obey_capacity_and_wide_classifier_masks() {
        unsafe {
            let loc = _create_locale(LC_ALL, b"C\0".as_ptr());
            assert!(!loc.is_null());
            assert_eq!(_strnicoll_l(b"Abb\0".as_ptr(), b"aBc\0".as_ptr(), 2, loc), 0);
            assert_eq!(_stricoll_l(b"a\0".as_ptr(), b"A\0".as_ptr(), loc), 0);
            assert_eq!(_mbsicoll_l(b"AbC\0".as_ptr(), b"abc\0".as_ptr(), loc), 0);
            assert!(_strcoll_l(b"a\0".as_ptr(), b"b\0".as_ptr(), loc) < 0);
            let mut bytes = [0xccu8; 5];
            let src = b"xyz\0".as_ptr();
            assert_eq!(_strxfrm_l(std::ptr::null_mut(), src, 0, loc), 3);
            assert_eq!(_strxfrm_l(bytes.as_mut_ptr(), src, 2, loc), 3);
            assert_eq!(bytes, [b'x', b'y', 0xcc, 0xcc, 0xcc]);
            assert_eq!(_strxfrm_l(bytes.as_mut_ptr(), src, 4, loc), 3);
            assert_eq!(&bytes, b"xyz\0\xcc");
            let mut out = [0xaau8; 8];
            let wide = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_wcsxfrm_l(wide, [0x1234, 0x5678, 0].as_ptr(), 3, loc), 2);
            assert_eq!(out, [0xaa, 0x34, 0x12, 0x78, 0x56, 0, 0, 0xaa]);
            assert_eq!(wctype(b"alpha\0".as_ptr()), 0x103);
            assert_eq!(wctype(b"unknown\0".as_ptr()), 0);
            assert_ne!(_iswupper_l(0x41, loc), 0);
            assert_eq!(_iswlower_l(0x41, loc), 0);
            assert_eq!(_iswcsym_l(b'1' as u16, loc), 1);
            assert_eq!(_iswcsymf_l(b'1' as u16, loc), 0);
            assert_eq!(_iswcsymf_l(b'_' as u16, loc), 1);
            assert_eq!(_iswcsym_l(b'-' as u16, loc), 0);
            assert_eq!(towctrans(0x41, wctrans(b"tolower\0".as_ptr())), 0x61);
            assert_eq!(towctrans(0x61, wctrans(b"toupper\0".as_ptr())), 0x41);
            _free_locale(loc);
        }
    }

    #[test]
    fn setlocale_real_locales_lconv_and_setmbcp() {
        unsafe {
            // Start in C locale
            let r = setlocale(LC_ALL, b"C\0".as_ptr());
            assert!(!r.is_null());
            assert_eq!(from_ansi(r), "C");
            assert!(c_locale_active());
            assert_eq!(___lc_codepage_func(), 0);
            assert_eq!(___mb_cur_max_func(), 1);

            // Switch to de-DE (German, default CP1252) and inspect real lconv encoded in CP1252!
            let r = setlocale(LC_ALL, b"de-DE\0".as_ptr());
            assert!(!r.is_null());
            assert!(from_ansi(r).contains("German"), "got {}", from_ansi(r));
            assert_eq!(___lc_codepage_func(), 1252);
            let lc = &*localeconv();
            assert_eq!(from_ansi(lc.decimal_point), ",");
            assert_eq!(from_ansi(lc.thousands_sep), ".");
            assert_eq!(cstr_slice(lc.currency_symbol), &[0x80]); // Euro sign in CP1252
            assert_eq!(from_ansi(lc.int_curr_symbol), "EUR");
            assert_eq!(from_wide(lc.w_decimal_point), ",");
            assert_eq!(from_wide(lc.w_currency_symbol), "€");
            // German monetary placement: "1.234,56 €" / "-1.234,56 €"
            assert_eq!(lc.p_cs_precedes, 0);
            assert_eq!(lc.p_sep_by_space, 1);
            assert_eq!(lc.n_cs_precedes, 0);
            assert_eq!(lc.n_sep_by_space, 1);
            assert_eq!(lc.p_sign_posn, 1);
            assert_eq!(lc.n_sign_posn, 1);

            // en-IN secondary grouping propagates into localeconv().grouping as [3, 2].
            assert!(!setlocale(LC_ALL, b"en-IN\0".as_ptr()).is_null());
            let lc_in = &*localeconv();
            assert_eq!(cstr_slice(lc_in.grouping), &[3, 2]);
            assert_eq!(lc_in.p_cs_precedes, 1);
            assert_eq!(lc_in.p_sep_by_space, 0);

            // Restore de-DE before CP1252 mbstowcs/wcstombs assertions.
            assert!(!setlocale(LC_ALL, b"de-DE\0".as_ptr()).is_null());

            // Verify mbstowcs / wcstombs honor CP1252 when LC_CTYPE is de-DE!
            let euro_cp1252 = [0x80u8, 0];
            let mut w_euro = [0u16; 4];
            assert_eq!(super::super::convert::mbstowcs(w_euro.as_mut_ptr(), euro_cp1252.as_ptr(), 4), 1);
            assert_eq!(w_euro[0], 0x20AC);
            let mut m_euro = [0u8; 8];
            assert_eq!(super::super::convert::wcstombs(m_euro.as_mut_ptr(), w_euro.as_ptr(), 8), 1);
            assert_eq!(m_euro[0], 0x80);

            // Switching to de-DE.utf8 encodes narrow currency_symbol in UTF-8 without reusing CP1252 cache!
            let r = setlocale(LC_ALL, b"de-DE.utf8\0".as_ptr());
            assert!(!r.is_null());
            assert_eq!(___lc_codepage_func(), 65001);
            let lc_u8 = &*localeconv();
            assert_eq!(cstr_slice(lc_u8.currency_symbol), "€".as_bytes());
            assert_eq!(from_wide(lc_u8.w_currency_symbol), "€");

            // Legacy CRT name with Shift-JIS codepage (932 -> MB_CUR_MAX == 2)
            let r = setlocale(LC_ALL, b"Japanese_Japan.932\0".as_ptr());
            assert!(!r.is_null());
            assert_eq!(___lc_codepage_func(), 932);
            assert_eq!(___mb_cur_max_func(), 2);

            // Per-category setlocale + composite LC_ALL query & roundtrip (including ICU locales
            // whose formatted names use multi-word country names like "Korean_South Korea.949"
            // or less-common combinations like "de-BE" / "es-AR").
            for tag in ["ko-KR", "de-BE", "es-AR", "hi-IN"] {
                let ctag = std::ffi::CString::new(tag).unwrap();
                let r = setlocale(LC_ALL, ctag.as_ptr() as *const u8);
                assert!(!r.is_null(), "setlocale({tag}) failed");
                let saved = from_ansi(r);
                let saved_cp = ___lc_codepage_func();
                if tag == "hi-IN" {
                    // Unicode-only locales have LOCALE_IDEFAULTANSICODEPAGE == 0 and must
                    // select UTF-8 (65001) so strftime("%B") preserves Devanagari bytes.
                    assert_eq!(saved_cp, 65001);
                    let tm = super::super::time::Tm {
                        tm_sec: 0,
                        tm_min: 0,
                        tm_hour: 12,
                        tm_mday: 15,
                        tm_mon: 0,
                        tm_year: 126,
                        tm_wday: 4,
                        tm_yday: 14,
                        tm_isdst: 0,
                    };
                    let mut sbuf = [0u8; 64];
                    let n = super::super::time::strftime(sbuf.as_mut_ptr(), sbuf.len(), b"%B\0".as_ptr(), &tm);
                    assert!(n > 0);
                    let month = std::str::from_utf8(&sbuf[..n]).unwrap();
                    assert!(!month.contains('?'), "hi-IN strftime(\"%B\") must not lose Devanagari: {month:?}");
                    assert_eq!(month, "जनवरी");
                }
                assert!(!setlocale(LC_ALL, b"C\0".as_ptr()).is_null());
                let csaved = std::ffi::CString::new(saved.as_str()).unwrap();
                let restored = setlocale(LC_ALL, csaved.as_ptr() as *const u8);
                assert!(!restored.is_null(), "round-trip setlocale({saved}) failed");
                assert_eq!(from_ansi(restored), saved);
                assert_eq!(___lc_codepage_func(), saved_cp);
            }
            assert!(!setlocale(LC_ALL, b"ko-KR\0".as_ptr()).is_null());
            assert!(!setlocale(LC_NUMERIC, b"C\0".as_ptr()).is_null());
            let comp = from_ansi(setlocale(LC_ALL, std::ptr::null()));
            assert!(comp.contains("LC_NUMERIC=C"), "composite={comp}");
            assert_eq!(from_ansi((*localeconv()).decimal_point), ".");
            // Save/switch/restore composite LC_ALL string containing ko-KR + C.
            assert!(!setlocale(LC_ALL, b"C\0".as_ptr()).is_null());
            let ccomp = std::ffi::CString::new(comp.as_str()).unwrap();
            let comp_restored = setlocale(LC_ALL, ccomp.as_ptr() as *const u8);
            assert!(!comp_restored.is_null(), "composite round-trip failed for {comp}");
            assert_eq!(from_ansi(comp_restored), comp);

            // Invalid locale returns NULL and preserves state
            assert!(setlocale(LC_ALL, b"not_a_real_locale_xyz\0".as_ptr()).is_null());

            // _create_locale + ___mb_cur_max_l_func
            let l_utf8 = _create_locale(LC_ALL, b"fr-FR.utf8\0".as_ptr());
            assert!(!l_utf8.is_null());
            assert_eq!(___mb_cur_max_l_func(l_utf8), 4);
            _free_locale(l_utf8);

            // _setmbcp / _getmbcp across real Windows code pages and special constants
            assert_eq!(_setmbcp(932), 0);
            assert_eq!(_getmbcp(), 932);
            assert_eq!(_setmbcp(1252), 0);
            assert_eq!(_getmbcp(), 1252);
            assert_eq!(_setmbcp(_MB_CP_SBCS), 0);
            assert_eq!(_getmbcp(), 0);
            assert_eq!(_setmbcp(_MB_CP_ANSI), 0);
            assert_eq!(_getmbcp(), ACP as i32);
            assert_eq!(_setmbcp(999999), -1);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_getmbcp(), ACP as i32);

            // Locales whose default ICU calendar is non-Gregorian (e.g. ar-SA Islamic,
            // th-TH Buddhist) must still supply Gregorian month names and date patterns for
            // CRT `strftime`/`wcsftime`, which index `tm_mon` on the Gregorian calendar.
            assert!(!setlocale(LC_TIME, b"ar-SA\0".as_ptr()).is_null());
            let jan = super::super::time::Tm {
                tm_sec: 0,
                tm_min: 0,
                tm_hour: 12,
                tm_mday: 15,
                tm_mon: 0,
                tm_year: 126,
                tm_wday: 4,
                tm_yday: 14,
                tm_isdst: 0,
            };
            let mut wbuf = [0u16; 64];
            let wn = super::super::time::wcsftime(wbuf.as_mut_ptr(), wbuf.len(), crate::strings::to_wide_z("%B").as_ptr(), &jan);
            assert!(wn > 0);
            let ar_jan = String::from_utf16_lossy(&wbuf[..wn]);
            assert_eq!(ar_jan, "يناير", "ar-SA LC_TIME must use Gregorian January, not Islamic Muharram");
            assert!(!setlocale(LC_TIME, b"ar-SA.utf8\0".as_ptr()).is_null());
            let mut abuf = [0u8; 64];
            let an = super::super::time::strftime(abuf.as_mut_ptr(), abuf.len(), b"%B\0".as_ptr(), &jan);
            assert!(an > 0);
            assert_eq!(std::str::from_utf8(&abuf[..an]).unwrap(), "يناير");

            // Restore default C locale for subsequent serial tests
            assert!(!setlocale(LC_ALL, b"C\0".as_ptr()).is_null());
        }
    }
}
