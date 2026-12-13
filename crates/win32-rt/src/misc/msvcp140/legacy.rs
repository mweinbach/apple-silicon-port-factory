//! Win64 exports shared by the pre-VC14 C++ runtimes.
//!
//! Based on Wine 12.0-rc2 dlls/msvcp90/math.c, Copyright 2011 Alexandre
//! Julliard. LGPL-2.1-or-later. The MSVC long double format is binary64.

pub(in crate::misc) mod exceptions;
pub(in crate::misc) mod floating;
pub(in crate::misc) mod precision;
pub(in crate::misc) mod startup;
pub(in crate::misc) mod tentox;
pub(in crate::misc) mod threading;
pub(in crate::misc) mod tss;

pub(super) unsafe fn flush_standard(version: u32, wide: bool) {
    super::standard::flush(version, wide);
}

pub(in crate::misc) static EPSILON: f64 = f64::EPSILON;
pub(in crate::misc) static F_EPSILON: f32 = f32::EPSILON;
pub(in crate::misc) static L_ZERO: f64 = 0.0;

extern "C" {
    fn ldexp(value: f64, power: i32) -> f64;
    fn ldexpf(value: f32, power: i32) -> f32;
}

pub(in crate::misc) unsafe extern "win64" fn dscale(px: *mut f64, power: i32) -> i16 {
    if px.is_null() {
        return 0;
    }
    px.write_unaligned(ldexp(px.read_unaligned(), power));
    crate::misc::msvcp_win::mpw_dtest(px)
}

pub(in crate::misc) unsafe extern "win64" fn fdscale(px: *mut f32, power: i32) -> i16 {
    if px.is_null() {
        return 0;
    }
    px.write_unaligned(ldexpf(px.read_unaligned(), power));
    crate::misc::msvcp_win::mpw_fdtest(px)
}

// Wine 12.0-rc2 dlls/msvcp90/{misc.c,msvcp_main.c}. Copyright 2010
// Piotr Caban for CodeWeavers, LGPL-2.1-or-later. The VC6 _Lockit is an
// empty object and always selects lock zero. Writing a lock index into
// this object would overwrite the next three bytes in its caller.
pub(in crate::misc) unsafe extern "win64" fn lockit60(this: *mut u8) -> *mut u8 {
    super::locks::lock(0);
    this
}

pub(in crate::misc) unsafe extern "win64" fn unlockit60(_this: *mut u8) {
    super::locks::unlock(0);
}

pub(in crate::misc) unsafe extern "win64" fn badoff() -> *const i64 {
    &super::BADOFF
}

// Wine 12.0-rc2 dlls/msvcp90/{misc.c,locale.c,msvcp90.h}, Copyright
// 2010 Piotr Caban for CodeWeavers, LGPL-2.1-or-later. In particular
// VC11 and VC12 return a pointer for both error maps. VC14 returns an
// integer from _Winerror_map and adds a "success" entry at index zero.
use super::{Collvec, ThrdT};
use crate::misc::msvcp_win;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

// DLL-owned state remains separate even if the same program loads two
// standard library versions and takes locks in each of them.
pub(in crate::misc) static RAISE_HANDLERS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

// The placeholder template is an empty C++ class. Distinct one-byte
// objects are required so their addresses compare unequal.
pub(in crate::misc) static PLACEHOLDERS: [[AtomicU8; 20]; 2] =
    [const { [const { AtomicU8::new(0) }; 20] }; 2];

static SHARED_PTR_LOCKS: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];

pub(in crate::misc) unsafe extern "win64" fn spin_lock<const INDEX: usize>() {
    let lock = &SHARED_PTR_LOCKS[INDEX];
    let mut spins = 0;
    while lock
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        if spins == 1000 {
            super::_Thrd_yield();
            spins = 0;
        } else {
            std::hint::spin_loop();
            spins += 1;
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn spin_unlock<const INDEX: usize>() {
    SHARED_PTR_LOCKS[INDEX].store(false, Ordering::Release);
}

pub(in crate::misc) unsafe extern "win64" fn thrd_lt(a: *const ThrdT, b: *const ThrdT) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    let left = ptr::addr_of!((*a).id).read_unaligned();
    let right = ptr::addr_of!((*b).id).read_unaligned();
    i32::from(left < right)
}

pub(in crate::misc) unsafe extern "win64" fn syserror(err: i32) -> *const c_char {
    super::SYSERROR_MAP
        .iter()
        .find(|&&(code, _)| code != 0 && code == err)
        .map_or(ptr::null(), |&(_, msg)| msg.as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn winerror(err: i32) -> *const c_char {
    syserror(super::winerror_map(err))
}

// Until VC11 a _Collvec carries an LCID and a code page. Only the
// low 8 bytes of the guest vector can be accessed. The locale name in
// a translated snapshot must stay alive for the full operation.
unsafe fn with_coll<R>(
    legacy: *const u32,
    invalid: R,
    action: impl FnOnce(*const Collvec) -> R,
) -> R {
    if legacy.is_null() {
        return action(ptr::null());
    }
    let lcid = legacy.read_unaligned();
    let page = legacy.add(1).read_unaligned();
    let mut name = [0u16; 85];
    let locale_name = if lcid == 0 {
        ptr::null_mut()
    } else {
        if crate::kernel32::string::LCIDToLocaleName(lcid, name.as_mut_ptr(), 85, 0) == 0 {
            return invalid;
        }
        name.as_mut_ptr()
    };
    action(&Collvec {
        page,
        _pad: 0,
        locale_name,
    })
}

pub(in crate::misc) unsafe extern "win64" fn strcoll(
    a: *const u8,
    a_end: *const u8,
    b: *const u8,
    b_end: *const u8,
    legacy: *const u32,
) -> i32 {
    with_coll(legacy, -2, |cv| super::_Strcoll(a, a_end, b, b_end, cv))
}

pub(in crate::misc) unsafe extern "win64" fn strxfrm(
    dst: *mut u8,
    dst_end: *mut u8,
    src: *const u8,
    src_end: *const u8,
    legacy: *const u32,
) -> usize {
    with_coll(legacy, i32::MAX as usize, |cv| {
        super::_Strxfrm(dst, dst_end, src, src_end, cv)
    })
}

pub(in crate::misc) unsafe extern "win64" fn wcscoll(
    a: *const u16,
    a_end: *const u16,
    b: *const u16,
    b_end: *const u16,
    legacy: *const u32,
) -> i32 {
    with_coll(legacy, -2, |cv| {
        msvcp_win::mpw_wcscoll(a, a_end, b, b_end, cv.cast())
    })
}

pub(in crate::misc) unsafe extern "win64" fn wcsxfrm(
    dst: *mut u16,
    dst_end: *mut u16,
    src: *const u16,
    src_end: *const u16,
    legacy: *const u32,
) -> usize {
    with_coll(legacy, i32::MAX as usize, |cv| {
        msvcp_win::mpw_wcsxfrm(dst, dst_end, src, src_end, cv.cast())
    })
}

// The earlier _Ctypevec stores its code page in the second word. Narrow
// case conversion consults only that word. Wide conversion ignores it.
unsafe fn page(ctype: *const u32) -> *const c_void {
    if ctype.is_null() {
        ptr::null()
    } else {
        ctype.add(1).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn tolower(ch: i32, ctype: *const u32) -> i32 {
    msvcp_win::mpw_tolower(ch, page(ctype))
}

pub(in crate::misc) unsafe extern "win64" fn toupper(ch: i32, ctype: *const u32) -> i32 {
    msvcp_win::mpw_toupper(ch, page(ctype))
}

pub(in crate::misc) extern "win64" fn yes60(_object: *const c_void) -> *const c_char {
    c"yes".as_ptr()
}

pub(in crate::misc) extern "win64" fn no60(_object: *const c_void) -> *const c_char {
    c"no".as_ptr()
}

// _GetLocaleForCP borrows a VC10 _locale_t. It is shared by code page
// until CRT cleanup. Keep the matching MSVCR100 locale layout and let
// its parser resolve aliases and reject unknown pages.
static CODE_PAGES: std::sync::Mutex<std::collections::BTreeMap<u32, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

unsafe extern "win64" fn release_code_pages() {
    let pages = std::mem::take(&mut *crate::thread::defer_lock(&CODE_PAGES));
    for ptr in pages.into_values() {
        crate::ucrt::locale::_free_locale(ptr as *mut c_void);
    }
}

pub(in crate::misc) unsafe extern "win64" fn locale_for_cp(page: u32) -> *mut c_void {
    use crate::ucrt::locale::legacy_layout::msvcr100;
    let mut pages = crate::thread::defer_lock(&CODE_PAGES);
    if let Some(&locale) = pages.get(&page) {
        return locale as *mut c_void;
    }
    let name = format!(".{page}\0");
    let locale = msvcr100::_create_locale(0, name.as_ptr());
    if !locale.is_null() {
        if pages.is_empty() {
            let callback = release_code_pages as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            if crate::ucrt::runtime::_crt_atexit(callback) != 0 {
                crate::ucrt::locale::_free_locale(locale);
                return ptr::null_mut();
            }
        }
        pages.insert(page, locale as usize);
    }
    locale
}

#[cfg(test)]
pub(in crate::misc) fn check_legacy_numeric(exports: &[crate::Export], version: u32) {
    let entry = |name: &str| {
        let mut rows = exports.iter().filter(|e| e.name == name);
        let ptr = rows
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(rows.next().is_none());
        assert!(!ptr.is_null());
        ptr
    };
    unsafe {
        let scale: unsafe extern "win64" fn(*mut f64, i32) -> i16 =
            std::mem::transmute(entry("_Dscale"));
        let scale_f: unsafe extern "win64" fn(*mut f32, i32) -> i16 =
            std::mem::transmute(entry("_FDscale"));
        let mut raw = [0xa5u8; 10];
        let slot = raw.as_mut_ptr().add(1).cast::<f64>();
        slot.write_unaligned(0.75);
        assert_eq!(scale(slot, 2), -1);
        assert_eq!(slot.read_unaligned(), 3.0);
        assert_eq!(scale(slot, i32::MAX), 1);
        assert_eq!(slot.read_unaligned(), f64::INFINITY);
        slot.cast::<f32>().write_unaligned(1.0);
        assert_eq!(scale_f(slot.cast(), -149), -2);
        assert_eq!(slot.cast::<u32>().read_unaligned(), 1);
        assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
        assert_eq!(entry("_LDscale"), entry("_Dscale"));
        assert_eq!(entry("_LEps").cast::<f64>().read_unaligned(), f64::EPSILON);
        assert_eq!(entry("_FEps").cast::<f32>().read_unaligned(), f32::EPSILON);
        if matches!(version, 70 | 71) {
            // These two providers have only an i386 Wine target. Preserve
            // the C compatibility subset without borrowing any of the
            // incompatible 14.x class, hidden-result or stream layouts.
            let dll = format!("msvcp{version}.dll");
            assert!(exports.iter().all(|row| !row.name.starts_with('?')));
            for name in [
                "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ",
                "?cout@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A",
                "_Getcvt",
                "_Getcoll",
                "_Mtx_init",
                "_Cnd_init",
            ] {
                assert!(crate::lookup(&dll, name).is_none(), "{dll}!{name}");
            }
            let decode: unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut u32) -> usize =
                std::mem::transmute(crate::lookup(&dll, "mbrtowc").unwrap());
            let convert: unsafe extern "win64" fn(
                *mut u8,
                *mut *const u16,
                usize,
                *mut u32,
            ) -> usize = std::mem::transmute(crate::lookup(&dll, "wcsrtombs").unwrap());
            let mut guarded = [0x79u8; 10];
            let state = guarded.as_mut_ptr().add(1).cast::<u32>();
            let wide = guarded.as_mut_ptr().add(6).cast::<u16>();
            state.write_unaligned(0);
            assert_eq!(decode(wide, b"A".as_ptr(), 1, state), 1);
            assert_eq!(wide.read_unaligned(), 65);
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!([guarded[0], guarded[5], guarded[8], guarded[9]], [0x79; 4]);
            let source = [65u16, 0];
            let mut cursor = source.as_ptr();
            let mut bytes = [0xe1u8; 3];
            state.write_unaligned(u32::MAX);
            assert_eq!(convert(bytes.as_mut_ptr(), &mut cursor, 2, state), 1);
            assert_eq!(bytes, [b'A', 0, 0xe1]);
            assert!(cursor.is_null());
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(wide.read_unaligned(), 65);
            assert_eq!([guarded[0], guarded[5], guarded[8], guarded[9]], [0x79; 4]);
        }
        if version >= 90 {
            let parse: unsafe extern "win64" fn(*const u8, *mut *mut u8, i32, *mut i32) -> i64 =
                std::mem::transmute(entry("_Stollx"));
            let mut err = -1;
            let mut end = std::ptr::null_mut();
            let source = b"0x100000001?\0".as_ptr();
            assert_eq!(parse(source, &mut end, 0, &mut err), 0x1_0000_0001);
            assert_eq!((end.cast_const(), err), (source.add(11), 0));
        }
        if version >= 70 {
            let class: unsafe extern "win64" fn(u16, *const std::ffi::c_void) -> i16 =
                std::mem::transmute(entry("_Getwctype"));
            assert_ne!(class(b'9' as u16, std::ptr::null()) & 4, 0);
        }
        let tran: unsafe extern "win64" fn(*const u8) -> u16 = if version <= 110 {
            std::mem::transmute(entry("wctrans"))
        } else {
            crate::ucrt::locale::wctrans
        };
        assert_eq!(tran(b"toupper\0".as_ptr()), 1);
        assert_eq!(tran(b"unknown\0".as_ptr()), 0);
        let gamma = if version == 90 || version == 100 {
            Some("?_XLgamma@tr1@std@@YANN@Z")
        } else if version >= 110 {
            Some("?_XLgamma@std@@YANN@Z")
        } else {
            None
        };
        if let Some(name) = gamma {
            let call: unsafe extern "win64" fn(f64) -> f64 = std::mem::transmute(entry(name));
            assert!((call(4.0) - 6.0f64.ln()).abs() < 1e-13);
        }
        if version == 60 {
            let lock: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                std::mem::transmute(entry("??0_Lockit@std@@QEAA@XZ"));
            let unlock: unsafe extern "win64" fn(*mut u8) =
                std::mem::transmute(entry("??1_Lockit@std@@QEAA@XZ"));
            let mut guarded = [0x74u8; 6];
            let this = guarded.as_mut_ptr().add(1);
            assert_eq!(lock(this), this);
            unlock(this);
            assert_eq!(guarded, [0x74; 6]);
        } else if version == 80 || version == 90 {
            let addr: unsafe extern "win64" fn() -> *const i64 =
                std::mem::transmute(entry("?_BADOFF_func@std@@YAAEB_JXZ"));
            assert_eq!(addr(), entry("?_BADOFF@std@@3_JB").cast());
            assert_eq!(addr().read_unaligned(), -1);
        }
    }
}

#[cfg(test)]
#[test]
fn vc10_code_page_locales_are_stable_separate_and_validated() {
    unsafe {
        let western = locale_for_cp(1252);
        let japanese = locale_for_cp(932);
        assert!(!western.is_null() && !japanese.is_null());
        assert_ne!(western, japanese);
        assert_eq!(locale_for_cp(1252), western);
        assert_eq!(crate::ucrt::locale::locale_obj_cp(western), 1252);
        assert_eq!(crate::ucrt::locale::locale_obj_cp(japanese), 932);
        assert!(locale_for_cp(0xffff_fffe).is_null());
    }
}
