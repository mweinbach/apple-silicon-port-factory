// Ported from Wine 11.23 dlls/icu/ and include/icu.h (LGPL-2.1-or-later)
//! `icu.dll`: Windows 10+ ICU C API (`u_*`, `uloc_*`, `ucnv_*`, `ucol_*`,
//! `unorm2_*`, `ubrk_*`, `udat_*`, `unum_*`, `ucal_*`, `uidna_*`, `ubidi_*`,
//! `uenum_*`, `uscript_*`).
//!
//! Backed dynamically by Apple's `/usr/lib/libicucore.A.dylib` (present on both
//! macOS and iOS) via `dlopen`/`dlsym`, with clean pure-Rust UTF-16 / Unicode
//! fallbacks whenever a symbol or library is unavailable. All guest pointers are
//! marshaled safely for arbitrary alignment, `ubrk_*` pins owned UTF-16 buffers
//! for iterator lifetime, and every export taking or returning `f64` (`UDate` /
//! `double`) uses `crate::win64_bridge!` + `EXTRA_EXPORTS`.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::sync::{Mutex, OnceLock};

use crate::strings::{read_ansi_bytes_z, read_ansi_z, read_wide_units_z};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// ICU constants & error codes
// ---------------------------------------------------------------------------

pub const U_USING_FALLBACK_WARNING: i32 = -128;
pub const U_USING_DEFAULT_WARNING: i32 = -127;
pub const U_SAFECLONE_ALLOCATED_WARNING: i32 = -126;
pub const U_STRING_NOT_TERMINATED_WARNING: i32 = -124;

pub const U_ZERO_ERROR: i32 = 0;
pub const U_ILLEGAL_ARGUMENT_ERROR: i32 = 1;
pub const U_MISSING_RESOURCE_ERROR: i32 = 2;
pub const U_INVALID_FORMAT_ERROR: i32 = 3;
pub const U_FILE_ACCESS_ERROR: i32 = 4;
pub const U_INTERNAL_PROGRAM_ERROR: i32 = 5;
pub const U_MEMORY_ALLOCATION_ERROR: i32 = 7;
pub const U_INDEX_OUTOFBOUNDS_ERROR: i32 = 8;
pub const U_PARSE_ERROR: i32 = 9;
pub const U_INVALID_CHAR_FOUND: i32 = 10;
pub const U_TRUNCATED_CHAR_FOUND: i32 = 11;
pub const U_ILLEGAL_CHAR_FOUND: i32 = 12;
pub const U_BUFFER_OVERFLOW_ERROR: i32 = 15;
pub const U_UNSUPPORTED_ERROR: i32 = 16;
pub const U_INVALID_STATE_ERROR: i32 = 27;

pub const UBRK_DONE: i32 = -1;
pub const U_NO_NUMERIC_VALUE: f64 = -123456789.0;

#[inline]
fn u_failure(err: i32) -> bool {
    err > U_ZERO_ERROR
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UFieldPosition {
    pub field: i32,
    pub begin_index: i32,
    pub end_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UParseError {
    pub line: i32,
    pub offset: i32,
    pub pre_context: [u16; 16],
    pub post_context: [u16; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UIDNAInfo {
    pub size: i16,
    pub is_transitional_different: i8,
    pub reserved_b3: i8,
    pub errors: u32,
    pub reserved_i2: i32,
    pub reserved_i3: i32,
}

// ---------------------------------------------------------------------------
// Dynamic Apple `/usr/lib/libicucore.A.dylib` loader (macOS + iOS)
// ---------------------------------------------------------------------------

struct IcuLib {
    handle: *mut c_void,
}

// SAFETY: dlopen handle is process-global and dlsym is thread-safe on Darwin.
unsafe impl Send for IcuLib {}
unsafe impl Sync for IcuLib {}

impl IcuLib {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn open() -> Option<Self> {
        const CANDIDATES: &[&[u8]] = &[
            b"/usr/lib/libicucore.A.dylib\0",
            b"libicucore.A.dylib\0",
            b"libicucore.dylib\0",
        ];
        unsafe {
            for p in CANDIDATES {
                let h = libc::dlopen(
                    p.as_ptr().cast::<c_char>(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if !h.is_null() {
                    return Some(Self { handle: h });
                }
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn open() -> Option<Self> {
        None
    }

    unsafe fn sym<T: Copy>(&self, name_z: &[u8]) -> Option<T> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let p = libc::dlsym(self.handle, name_z.as_ptr().cast::<c_char>());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = (self.handle, name_z);
            None
        }
    }
}

fn icu_lib() -> Option<&'static IcuLib> {
    static LIB: OnceLock<Option<IcuLib>> = OnceLock::new();
    LIB.get_or_init(IcuLib::open).as_ref()
}

macro_rules! icu_sym {
    ($name:literal, $ty:ty) => {{
        static CELL: OnceLock<Option<$ty>> = OnceLock::new();
        *CELL.get_or_init(|| {
            icu_lib().and_then(|l| unsafe { l.sym::<$ty>(concat!($name, "\0").as_bytes()) })
        })
    }};
}

// ---------------------------------------------------------------------------
// Unaligned guest marshaling helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn read_err(p: *mut i32) -> i32 {
    if p.is_null() {
        U_ZERO_ERROR
    } else {
        std::ptr::read_unaligned(p)
    }
}

#[inline]
unsafe fn write_err(p: *mut i32, code: i32) {
    if !p.is_null() {
        std::ptr::write_unaligned(p, code);
    }
}

unsafe fn read_u16_aligned(src: *const u16, len: i32) -> Vec<u16> {
    if src.is_null() || len == 0 {
        return Vec::new();
    }
    const MAX_U16: usize = 32 * 1024 * 1024;
    if len < 0 {
        read_wide_units_z(src, MAX_U16)
    } else {
        let n = (len as usize).min(MAX_U16);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(std::ptr::read_unaligned(src.add(i)));
        }
        out
    }
}

unsafe fn read_u16_aligned_z(src: *const u16, len: i32) -> Vec<u16> {
    let mut v = read_u16_aligned(src, len);
    v.push(0);
    v
}

unsafe fn read_u8_counted(src: *const c_char, len: i32) -> Vec<u8> {
    if src.is_null() || len == 0 {
        return Vec::new();
    }
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    if len < 0 {
        read_ansi_bytes_z(src as *const u8, MAX_BYTES)
    } else {
        let n = (len as usize).min(MAX_BYTES);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(std::ptr::read_unaligned((src as *const u8).add(i)));
        }
        out
    }
}

unsafe fn write_u16_icu(
    dst: *mut u16,
    cap: i32,
    units: &[u16],
    err: &mut i32,
) -> i32 {
    let needed = units.len() as i32;
    if cap < 0 || (cap > 0 && dst.is_null()) {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return 0;
    }
    if needed > cap {
        if cap > 0 && !dst.is_null() {
            for (i, &u) in units[..cap as usize].iter().enumerate() {
                std::ptr::write_unaligned(dst.add(i), u);
            }
        }
        *err = U_BUFFER_OVERFLOW_ERROR;
        return needed;
    }
    if !dst.is_null() {
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(dst.add(i), u);
        }
        if needed < cap {
            std::ptr::write_unaligned(dst.add(units.len()), 0u16);
        } else {
            *err = U_STRING_NOT_TERMINATED_WARNING;
        }
    } else if needed == 0 && cap == 0 {
        *err = U_STRING_NOT_TERMINATED_WARNING;
    }
    needed
}

unsafe fn write_cstr_icu(
    dst: *mut c_char,
    cap: i32,
    bytes: &[u8],
    err: &mut i32,
) -> i32 {
    let needed = bytes.len() as i32;
    if cap < 0 || (cap > 0 && dst.is_null()) {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return 0;
    }
    if needed > cap {
        if cap > 0 && !dst.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, cap as usize);
        }
        *err = U_BUFFER_OVERFLOW_ERROR;
        return needed;
    }
    if !dst.is_null() {
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
        }
        if needed < cap {
            std::ptr::write_unaligned((dst as *mut u8).add(bytes.len()), 0u8);
        } else {
            *err = U_STRING_NOT_TERMINATED_WARNING;
        }
    } else if needed == 0 && cap == 0 {
        *err = U_STRING_NOT_TERMINATED_WARNING;
    }
    needed
}

unsafe fn copy_host_u16_to_guest(dst: *mut u16, cap: i32, host: &[u16], written: i32) {
    if dst.is_null() || cap <= 0 {
        return;
    }
    let cap_u = cap as usize;
    let count = (written.max(0) as usize).min(cap_u).min(host.len());
    for i in 0..count {
        std::ptr::write_unaligned(dst.add(i), host[i]);
    }
    if count < cap_u && count < host.len() {
        std::ptr::write_unaligned(dst.add(count), host[count]);
    }
}

unsafe fn copy_host_u8_to_guest(dst: *mut c_char, cap: i32, host: &[u8], written: i32) {
    if dst.is_null() || cap <= 0 {
        return;
    }
    let cap_u = cap as usize;
    let count = (written.max(0) as usize).min(cap_u).min(host.len());
    if count > 0 {
        std::ptr::copy_nonoverlapping(host.as_ptr(), dst as *mut u8, count);
    }
    if count < cap_u && count < host.len() {
        std::ptr::write_unaligned((dst as *mut u8).add(count), host[count]);
    }
}

fn cstring_or_null(s: Option<String>) -> Option<CString> {
    s.map(|v| {
        CString::new(v.clone()).unwrap_or_else(|_| {
            let clean: Vec<u8> = v.bytes().filter(|&b| b != 0).collect();
            CString::new(clean).unwrap_or_default()
        })
    })
}

unsafe fn read_opt_cstr(p: *const c_char) -> Option<CString> {
    if p.is_null() {
        None
    } else {
        cstring_or_null(Some(read_ansi_z(p as *const u8, 65536)))
    }
}

// ---------------------------------------------------------------------------
// Owned text pins for UBreakIterator and fallback objects
// ---------------------------------------------------------------------------

struct FallbackBreakIter {
    text: Vec<u16>,
    boundaries: Vec<i32>,
    pos_idx: usize,
}

impl FallbackBreakIter {
    fn new(kind: i32, text: Vec<u16>) -> Self {
        let boundaries = compute_fallback_boundaries(kind, &text);
        Self {
            text,
            boundaries,
            pos_idx: 0,
        }
    }

    fn set_text(&mut self, kind: i32, text: Vec<u16>) {
        self.boundaries = compute_fallback_boundaries(kind, &text);
        self.text = text;
        self.pos_idx = 0;
    }
}

fn compute_fallback_boundaries(kind: i32, text: &[u16]) -> Vec<i32> {
    let mut b = vec![0i32];
    if text.is_empty() {
        return b;
    }
    let s = String::from_utf16_lossy(text);
    let mut offset = 0i32;
    let mut prev_is_alnum = false;
    let mut prev_is_space = false;
    for (idx, ch) in s.chars().enumerate() {
        let u16_len = ch.len_utf16() as i32;
        if idx > 0 {
            let cur_alnum = ch.is_alphanumeric() || ch == '_';
            let cur_space = ch.is_whitespace();
            let is_brk = match kind {
                0 => true,                                            // UBRK_CHARACTER
                1 => cur_alnum != prev_is_alnum || cur_space != prev_is_space, // UBRK_WORD
                2 => prev_is_space && !cur_space,                     // UBRK_LINE
                _ => false,                                           // UBRK_SENTENCE / TITLE
            };
            if is_brk {
                b.push(offset);
            }
        }
        offset += u16_len;
        if kind == 3 && matches!(ch, '.' | '!' | '?') {
            b.push(offset);
        }
        prev_is_alnum = ch.is_alphanumeric() || ch == '_';
        prev_is_space = ch.is_whitespace();
    }
    if *b.last().unwrap_or(&0) != text.len() as i32 {
        b.push(text.len() as i32);
    }
    b
}

enum BreakHandle {
    Native {
        ptr: *mut c_void,
        _pinned_text: Vec<u16>,
    },
    Fallback {
        kind: i32,
        inner: FallbackBreakIter,
    },
}

// SAFETY: native UBreakIterator handle is owned exclusively inside Mutex table or guarded by handle lock.
unsafe impl Send for BreakHandle {}

fn ubrk_registry() -> &'static Mutex<HashMap<usize, BreakHandle>> {
    static MAP: OnceLock<Mutex<HashMap<usize, BreakHandle>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static FALLBACK_HANDLE_SEQ: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0x1C00_0001);

fn next_fallback_handle() -> *mut c_void {
    FALLBACK_HANDLE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as *mut c_void
}

// ---------------------------------------------------------------------------
// Float-bridged exports (Win64 XMM ABI exact on aarch64)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn u_get_numeric_value_impl(c: i32) -> f64 {
    if let Some(f) = icu_sym!("u_getNumericValue", unsafe extern "C" fn(i32) -> f64) {
        return f(c);
    }
    match char::from_u32(c as u32).and_then(|ch| ch.to_digit(10)) {
        Some(d) => d as f64,
        None => U_NO_NUMERIC_VALUE,
    }
}
crate::win64_bridge!(fn u_get_numeric_value_impl(i32) -> f64);

#[allow(unused_mut, unused_variables)]
mod ucal_now_wrap {
    use super::*;
    pub(super) unsafe extern "win64" fn ucal_get_now_impl() -> f64 {
        if let Some(f) = icu_sym!("ucal_getNow", unsafe extern "C" fn() -> f64) {
            return f();
        }
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }
    crate::win64_bridge!(fn ucal_get_now_impl() -> f64);
}
use ucal_now_wrap::ucal_get_now_impl;

unsafe extern "win64" fn ucal_get_millis_impl(cal: *const c_void, status: *mut i32) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let Some(f) = icu_sym!(
        "ucal_getMillis",
        unsafe extern "C" fn(*const c_void, *mut i32) -> f64
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0.0;
    };
    let r = f(cal, &mut err);
    write_err(status, err);
    r
}
crate::win64_bridge!(fn ucal_get_millis_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn ucal_set_millis_impl(cal: *mut c_void, date: f64, status: *mut i32) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "ucal_setMillis",
        unsafe extern "C" fn(*mut c_void, f64, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    f(cal, date, &mut err);
    write_err(status, err);
}
crate::win64_bridge!(fn ucal_set_millis_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn ucal_get_gregorian_change_impl(
    cal: *const c_void,
    status: *mut i32,
) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let Some(f) = icu_sym!(
        "ucal_getGregorianChange",
        unsafe extern "C" fn(*const c_void, *mut i32) -> f64
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0.0;
    };
    let r = f(cal, &mut err);
    write_err(status, err);
    r
}
crate::win64_bridge!(fn ucal_get_gregorian_change_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn ucal_set_gregorian_change_impl(
    cal: *mut c_void,
    date: f64,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "ucal_setGregorianChange",
        unsafe extern "C" fn(*mut c_void, f64, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    f(cal, date, &mut err);
    write_err(status, err);
}
crate::win64_bridge!(fn ucal_set_gregorian_change_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn ucal_is_weekend_impl(
    cal: *const c_void,
    date: f64,
    status: *mut i32,
) -> i8 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucal_isWeekend",
        unsafe extern "C" fn(*const c_void, f64, *mut i32) -> i8
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let r = f(cal, date, &mut err);
    write_err(status, err);
    r
}
crate::win64_bridge!(fn ucal_is_weekend_impl(*const c_void, f64, *mut i32) -> i8);

unsafe extern "win64" fn ucal_get_field_difference_impl(
    cal: *mut c_void,
    target: f64,
    field: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucal_getFieldDifference",
        unsafe extern "C" fn(*mut c_void, f64, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let r = f(cal, target, field, &mut err);
    write_err(status, err);
    r
}
crate::win64_bridge!(fn ucal_get_field_difference_impl(*mut c_void, f64, i32, *mut i32) -> i32);

unsafe extern "win64" fn udat_format_impl(
    format: *const c_void,
    date: f64,
    result: *mut u16,
    result_len: i32,
    position: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "udat_format",
        unsafe extern "C" fn(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut local_pos = if position.is_null() {
        UFieldPosition::default()
    } else {
        std::ptr::read_unaligned(position)
    };
    let pos_ptr = if position.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(format, date, pass_out, result_len, pos_ptr, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    if !position.is_null() {
        std::ptr::write_unaligned(position, local_pos);
    }
    write_err(status, err);
    n
}
crate::win64_bridge!(
    fn udat_format_impl(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
);

unsafe extern "win64" fn udat_parse_impl(
    format: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let Some(f) = icu_sym!(
        "udat_parse",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0.0;
    };
    let aligned = read_u16_aligned_z(text, text_len);
    let pass_text = if text.is_null() {
        std::ptr::null()
    } else {
        aligned.as_ptr()
    };
    let mut local_pos = if parse_pos.is_null() {
        0
    } else {
        std::ptr::read_unaligned(parse_pos)
    };
    let pos_ptr = if parse_pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let r = f(format, pass_text, text_len, pos_ptr, &mut err);
    if !parse_pos.is_null() {
        std::ptr::write_unaligned(parse_pos, local_pos);
    }
    write_err(status, err);
    r
}
crate::win64_bridge!(fn udat_parse_impl(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64);

unsafe extern "win64" fn udat_get_2digit_year_start_impl(
    fmt: *const c_void,
    status: *mut i32,
) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let Some(f) = icu_sym!(
        "udat_get2DigitYearStart",
        unsafe extern "C" fn(*const c_void, *mut i32) -> f64
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0.0;
    };
    let r = f(fmt, &mut err);
    write_err(status, err);
    r
}
crate::win64_bridge!(fn udat_get_2digit_year_start_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn udat_set_2digit_year_start_impl(
    fmt: *mut c_void,
    d: f64,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "udat_set2DigitYearStart",
        unsafe extern "C" fn(*mut c_void, f64, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    f(fmt, d, &mut err);
    write_err(status, err);
}
crate::win64_bridge!(fn udat_set_2digit_year_start_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn unum_format_double_impl(
    fmt: *const c_void,
    number: f64,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_formatDouble",
        unsafe extern "C" fn(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
    ) else {
        let s = format!("{number}");
        let u: Vec<u16> = s.encode_utf16().collect();
        let n = write_u16_icu(result, result_len, &u, &mut err);
        write_err(status, err);
        return n;
    };
    let mut local_pos = if pos.is_null() {
        UFieldPosition::default()
    } else {
        std::ptr::read_unaligned(pos)
    };
    let pos_ptr = if pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, number, pass_out, result_len, pos_ptr, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    if !pos.is_null() {
        std::ptr::write_unaligned(pos, local_pos);
    }
    write_err(status, err);
    n
}
crate::win64_bridge!(
    fn unum_format_double_impl(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
);

unsafe extern "win64" fn unum_format_double_currency_impl(
    fmt: *const c_void,
    number: f64,
    currency: *mut u16,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_formatDoubleCurrency",
        unsafe extern "C" fn(
            *const c_void,
            f64,
            *mut u16,
            *mut u16,
            i32,
            *mut UFieldPosition,
            *mut i32,
        ) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut aligned_cur = read_u16_aligned_z(currency, -1);
    let cur_ptr = if currency.is_null() {
        std::ptr::null_mut()
    } else {
        aligned_cur.as_mut_ptr()
    };
    let mut local_pos = if pos.is_null() {
        UFieldPosition::default()
    } else {
        std::ptr::read_unaligned(pos)
    };
    let pos_ptr = if pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, number, cur_ptr, pass_out, result_len, pos_ptr, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    if !pos.is_null() {
        std::ptr::write_unaligned(pos, local_pos);
    }
    write_err(status, err);
    n
}
crate::win64_bridge!(
    fn unum_format_double_currency_impl(
        *const c_void,
        f64,
        *mut u16,
        *mut u16,
        i32,
        *mut UFieldPosition,
        *mut i32
    ) -> i32
);

unsafe extern "win64" fn unum_parse_double_impl(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let aligned = read_u16_aligned_z(text, text_len);
    let Some(f) = icu_sym!(
        "unum_parseDouble",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
    ) else {
        let s = String::from_utf16_lossy(&aligned[..aligned.len().saturating_sub(1)]);
        return match s.trim().parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                write_err(status, U_PARSE_ERROR);
                0.0
            }
        };
    };
    let pass_text = if text.is_null() {
        std::ptr::null()
    } else {
        aligned.as_ptr()
    };
    let mut local_pos = if parse_pos.is_null() {
        0
    } else {
        std::ptr::read_unaligned(parse_pos)
    };
    let pos_ptr = if parse_pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let r = f(fmt, pass_text, text_len, pos_ptr, &mut err);
    if !parse_pos.is_null() {
        std::ptr::write_unaligned(parse_pos, local_pos);
    }
    write_err(status, err);
    r
}
crate::win64_bridge!(
    fn unum_parse_double_impl(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
);

unsafe extern "win64" fn unum_parse_double_currency_impl(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    currency: *mut u16,
    status: *mut i32,
) -> f64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0.0;
    }
    let Some(f) = icu_sym!(
        "unum_parseDoubleCurrency",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut u16, *mut i32) -> f64
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0.0;
    };
    let aligned = read_u16_aligned_z(text, text_len);
    let pass_text = if text.is_null() {
        std::ptr::null()
    } else {
        aligned.as_ptr()
    };
    let mut local_pos = if parse_pos.is_null() {
        0
    } else {
        std::ptr::read_unaligned(parse_pos)
    };
    let pos_ptr = if parse_pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut cur_buf = [0u16; 8];
    let cur_ptr = if currency.is_null() {
        std::ptr::null_mut()
    } else {
        cur_buf.as_mut_ptr()
    };
    let r = f(fmt, pass_text, text_len, pos_ptr, cur_ptr, &mut err);
    if !parse_pos.is_null() {
        std::ptr::write_unaligned(parse_pos, local_pos);
    }
    if !currency.is_null() {
        for (i, &u) in cur_buf[..4].iter().enumerate() {
            std::ptr::write_unaligned(currency.add(i), u);
        }
    }
    write_err(status, err);
    r
}
crate::win64_bridge!(
    fn unum_parse_double_currency_impl(*const c_void, *const u16, i32, *mut i32, *mut u16, *mut i32) -> f64
);

unsafe extern "win64" fn unum_get_double_attribute_impl(fmt: *const c_void, attr: i32) -> f64 {
    let Some(f) = icu_sym!(
        "unum_getDoubleAttribute",
        unsafe extern "C" fn(*const c_void, i32) -> f64
    ) else {
        return -1.0;
    };
    f(fmt, attr)
}
crate::win64_bridge!(fn unum_get_double_attribute_impl(*const c_void, i32) -> f64);

unsafe extern "win64" fn unum_set_double_attribute_impl(
    fmt: *mut c_void,
    attr: i32,
    new_val: f64,
) {
    if let Some(f) = icu_sym!(
        "unum_setDoubleAttribute",
        unsafe extern "C" fn(*mut c_void, i32, f64)
    ) {
        f(fmt, attr, new_val);
    }
}
crate::win64_bridge!(fn unum_set_double_attribute_impl(*mut c_void, i32, f64) -> ());

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "u_getNumericValue",
        ptr: crate::Ptr(crate::bridge_entry!(u_get_numeric_value_impl)),
    },
    crate::Export {
        name: "ucal_getNow",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_now_impl)),
    },
    crate::Export {
        name: "ucal_getMillis",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_millis_impl)),
    },
    crate::Export {
        name: "ucal_setMillis",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_set_millis_impl)),
    },
    crate::Export {
        name: "ucal_getGregorianChange",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_gregorian_change_impl)),
    },
    crate::Export {
        name: "ucal_setGregorianChange",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_set_gregorian_change_impl)),
    },
    crate::Export {
        name: "ucal_isWeekend",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_is_weekend_impl)),
    },
    crate::Export {
        name: "ucal_getFieldDifference",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_field_difference_impl)),
    },
    crate::Export {
        name: "udat_format",
        ptr: crate::Ptr(crate::bridge_entry!(udat_format_impl)),
    },
    crate::Export {
        name: "udat_parse",
        ptr: crate::Ptr(crate::bridge_entry!(udat_parse_impl)),
    },
    crate::Export {
        name: "udat_get2DigitYearStart",
        ptr: crate::Ptr(crate::bridge_entry!(udat_get_2digit_year_start_impl)),
    },
    crate::Export {
        name: "udat_set2DigitYearStart",
        ptr: crate::Ptr(crate::bridge_entry!(udat_set_2digit_year_start_impl)),
    },
    crate::Export {
        name: "unum_formatDouble",
        ptr: crate::Ptr(crate::bridge_entry!(unum_format_double_impl)),
    },
    crate::Export {
        name: "unum_formatDoubleCurrency",
        ptr: crate::Ptr(crate::bridge_entry!(unum_format_double_currency_impl)),
    },
    crate::Export {
        name: "unum_parseDouble",
        ptr: crate::Ptr(crate::bridge_entry!(unum_parse_double_impl)),
    },
    crate::Export {
        name: "unum_parseDoubleCurrency",
        ptr: crate::Ptr(crate::bridge_entry!(unum_parse_double_currency_impl)),
    },
    crate::Export {
        name: "unum_getDoubleAttribute",
        ptr: crate::Ptr(crate::bridge_entry!(unum_get_double_attribute_impl)),
    },
    crate::Export {
        name: "unum_setDoubleAttribute",
        ptr: crate::Ptr(crate::bridge_entry!(unum_set_double_attribute_impl)),
    },
];

// ---------------------------------------------------------------------------
// Core UTF-16 string & memory operations (`u_str*`, `u_mem*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn u_strlen(s: *const u16) -> i32 {
    if s.is_null() {
        return 0;
    }
    let mut n = 0usize;
    while std::ptr::read_unaligned(s.add(n)) != 0 {
        n += 1;
    }
    n as i32
}

pub unsafe extern "win64" fn u_strcpy(dst: *mut u16, src: *const u16) -> *mut u16 {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned(dst.add(i), u);
        if u == 0 {
            break;
        }
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_strncpy(dst: *mut u16, src: *const u16, n: i32) -> *mut u16 {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    let lim = n as usize;
    let mut i = 0usize;
    while i < lim {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned(dst.add(i), u);
        i += 1;
        if u == 0 {
            break;
        }
    }
    while i < lim {
        std::ptr::write_unaligned(dst.add(i), 0u16);
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_strcat(dst: *mut u16, src: *const u16) -> *mut u16 {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let end = u_strlen(dst) as usize;
    u_strcpy(dst.add(end), src);
    dst
}

pub unsafe extern "win64" fn u_strncat(dst: *mut u16, src: *const u16, n: i32) -> *mut u16 {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    let end = u_strlen(dst) as usize;
    let lim = n as usize;
    let mut i = 0usize;
    while i < lim {
        let u = std::ptr::read_unaligned(src.add(i));
        if u == 0 {
            break;
        }
        std::ptr::write_unaligned(dst.add(end + i), u);
        i += 1;
    }
    std::ptr::write_unaligned(dst.add(end + i), 0u16);
    dst
}

pub unsafe extern "win64" fn u_strcmp(s1: *const u16, s2: *const u16) -> i32 {
    if s1 == s2 {
        return 0;
    }
    if s1.is_null() {
        return -1;
    }
    if s2.is_null() {
        return 1;
    }
    let mut i = 0usize;
    loop {
        let a = std::ptr::read_unaligned(s1.add(i));
        let b = std::ptr::read_unaligned(s2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
        if a == 0 {
            return 0;
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn u_strncmp(s1: *const u16, s2: *const u16, n: i32) -> i32 {
    if n <= 0 || s1 == s2 {
        return 0;
    }
    if s1.is_null() {
        return -1;
    }
    if s2.is_null() {
        return 1;
    }
    for i in 0..n as usize {
        let a = std::ptr::read_unaligned(s1.add(i));
        let b = std::ptr::read_unaligned(s2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
        if a == 0 {
            return 0;
        }
    }
    0
}

pub unsafe extern "win64" fn u_strcasecmp(s1: *const u16, s2: *const u16, options: u32) -> i32 {
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, -1, s2, -1, options, &mut err)
}

pub unsafe extern "win64" fn u_strncasecmp(
    s1: *const u16,
    s2: *const u16,
    n: i32,
    options: u32,
) -> i32 {
    if n <= 0 {
        return 0;
    }
    let a = read_u16_aligned(s1, n);
    let b = read_u16_aligned(s2, n);
    let a_len = a.iter().position(|&c| c == 0).unwrap_or(a.len());
    let b_len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(
        a.as_ptr(),
        a_len as i32,
        b.as_ptr(),
        b_len as i32,
        options,
        &mut err,
    )
}

pub unsafe extern "win64" fn u_strCompare(
    s1: *const u16,
    len1: i32,
    s2: *const u16,
    len2: i32,
    code_point_order: i8,
) -> i32 {
    let a = read_u16_aligned(s1, len1);
    let b = read_u16_aligned(s2, len2);
    if let Some(f) = icu_sym!(
        "u_strCompare",
        unsafe extern "C" fn(*const u16, i32, *const u16, i32, i8) -> i32
    ) {
        return f(
            a.as_ptr(),
            a.len() as i32,
            b.as_ptr(),
            b.len() as i32,
            code_point_order,
        );
    }
    if code_point_order != 0 {
        let sa = String::from_utf16_lossy(&a);
        let sb = String::from_utf16_lossy(&b);
        return match sa.cmp(&sb) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
    }
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn u_strCaseCompare(
    s1: *const u16,
    len1: i32,
    s2: *const u16,
    len2: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let a = read_u16_aligned(s1, len1);
    let b = read_u16_aligned(s2, len2);
    if let Some(f) = icu_sym!(
        "u_strCaseCompare",
        unsafe extern "C" fn(*const u16, i32, *const u16, i32, u32, *mut i32) -> i32
    ) {
        let r = f(
            a.as_ptr(),
            a.len() as i32,
            b.as_ptr(),
            b.len() as i32,
            options,
            &mut err,
        );
        write_err(status, err);
        return r;
    }
    let fa = String::from_utf16_lossy(&a).to_lowercase();
    let fb = String::from_utf16_lossy(&b).to_lowercase();
    match fa.cmp(&fb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn u_strchr(s: *const u16, c: u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(s.add(i));
        if u == c {
            return s.add(i) as *mut u16;
        }
        if u == 0 {
            return std::ptr::null_mut();
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn u_strrchr(s: *const u16, c: u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let mut found: *mut u16 = std::ptr::null_mut();
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(s.add(i));
        if u == c {
            found = s.add(i) as *mut u16;
        }
        if u == 0 {
            return found;
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn u_strstr(s: *const u16, sub: *const u16) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    u_strFindFirst(s, -1, sub, -1)
}

pub unsafe extern "win64" fn u_strrstr(s: *const u16, sub: *const u16) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    u_strFindLast(s, -1, sub, -1)
}

pub unsafe extern "win64" fn u_strFindFirst(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    let hay = read_u16_aligned(s, len);
    let needle = read_u16_aligned(sub, sub_len);
    if needle.is_empty() {
        return s as *mut u16;
    }
    hay.windows(needle.len())
        .position(|w| w == needle.as_slice())
        .map_or(std::ptr::null_mut(), |pos| s.add(pos) as *mut u16)
}

pub unsafe extern "win64" fn u_strFindLast(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    let hay = read_u16_aligned(s, len);
    let needle = read_u16_aligned(sub, sub_len);
    if needle.is_empty() {
        return s.add(hay.len()) as *mut u16;
    }
    hay.windows(needle.len())
        .rposition(|w| w == needle.as_slice())
        .map_or(std::ptr::null_mut(), |pos| s.add(pos) as *mut u16)
}

pub unsafe extern "win64" fn u_countChar32(s: *const u16, len: i32) -> i32 {
    if s.is_null() || len == 0 {
        return 0;
    }
    let units = read_u16_aligned(s, len);
    let mut count = 0i32;
    let mut i = 0usize;
    while i < units.len() {
        if (0xD800..=0xDBFF).contains(&units[i])
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            i += 2;
        } else {
            i += 1;
        }
        count += 1;
    }
    count
}

pub unsafe extern "win64" fn u_uastrcpy(dst: *mut u16, src: *const c_char) -> *mut u16 {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let mut i = 0usize;
    loop {
        let b = std::ptr::read_unaligned((src as *const u8).add(i));
        std::ptr::write_unaligned(dst.add(i), b as u16);
        if b == 0 {
            break;
        }
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_uastrncpy(dst: *mut u16, src: *const c_char, n: i32) -> *mut u16 {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    for i in 0..n as usize {
        let b = std::ptr::read_unaligned((src as *const u8).add(i));
        std::ptr::write_unaligned(dst.add(i), b as u16);
        if b == 0 {
            for j in (i + 1)..n as usize {
                std::ptr::write_unaligned(dst.add(j), 0u16);
            }
            break;
        }
    }
    dst
}

pub unsafe extern "win64" fn u_austrcpy(dst: *mut c_char, src: *const u16) -> *mut c_char {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned((dst as *mut u8).add(i), (u & 0xFF) as u8);
        if u == 0 {
            break;
        }
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_austrncpy(dst: *mut c_char, src: *const u16, n: i32) -> *mut c_char {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    for i in 0..n as usize {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned((dst as *mut u8).add(i), (u & 0xFF) as u8);
        if u == 0 {
            for j in (i + 1)..n as usize {
                std::ptr::write_unaligned((dst as *mut u8).add(j), 0u8);
            }
            break;
        }
    }
    dst
}

pub unsafe extern "win64" fn u_charsToUChars(cs: *const c_char, us: *mut u16, length: i32) {
    if cs.is_null() || us.is_null() || length <= 0 {
        return;
    }
    for i in 0..length as usize {
        let b = std::ptr::read_unaligned((cs as *const u8).add(i));
        std::ptr::write_unaligned(us.add(i), b as u16);
    }
}

pub unsafe extern "win64" fn u_UCharsToChars(us: *const u16, cs: *mut c_char, length: i32) {
    if cs.is_null() || us.is_null() || length <= 0 {
        return;
    }
    for i in 0..length as usize {
        let u = std::ptr::read_unaligned(us.add(i));
        std::ptr::write_unaligned((cs as *mut u8).add(i), (u & 0xFF) as u8);
    }
}

pub unsafe extern "win64" fn u_memcpy(dst: *mut u16, src: *const u16, count: i32) -> *mut u16 {
    if !dst.is_null() && !src.is_null() && count > 0 {
        std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, (count as usize) * 2);
    }
    dst
}

pub unsafe extern "win64" fn u_memmove(dst: *mut u16, src: *const u16, count: i32) -> *mut u16 {
    if !dst.is_null() && !src.is_null() && count > 0 {
        std::ptr::copy(src as *const u8, dst as *mut u8, (count as usize) * 2);
    }
    dst
}

pub unsafe extern "win64" fn u_memset(dst: *mut u16, c: u16, count: i32) -> *mut u16 {
    if !dst.is_null() && count > 0 {
        for i in 0..count as usize {
            std::ptr::write_unaligned(dst.add(i), c);
        }
    }
    dst
}

pub unsafe extern "win64" fn u_memcmp(buf1: *const u16, buf2: *const u16, count: i32) -> i32 {
    if count <= 0 || buf1 == buf2 {
        return 0;
    }
    if buf1.is_null() {
        return -1;
    }
    if buf2.is_null() {
        return 1;
    }
    for i in 0..count as usize {
        let a = std::ptr::read_unaligned(buf1.add(i));
        let b = std::ptr::read_unaligned(buf2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
    }
    0
}

pub unsafe extern "win64" fn u_memcmpCodePointOrder(
    s1: *const u16,
    s2: *const u16,
    count: i32,
) -> i32 {
    u_strCompare(s1, count, s2, count, 1)
}

pub unsafe extern "win64" fn u_memcasecmp(
    s1: *const u16,
    s2: *const u16,
    length: i32,
    options: u32,
) -> i32 {
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, length, s2, length, options, &mut err)
}

pub unsafe extern "win64" fn u_memchr(s: *const u16, c: u16, count: i32) -> *mut u16 {
    if s.is_null() || count <= 0 {
        return std::ptr::null_mut();
    }
    for i in 0..count as usize {
        if std::ptr::read_unaligned(s.add(i)) == c {
            return s.add(i) as *mut u16;
        }
    }
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn u_memrchr(s: *const u16, c: u16, count: i32) -> *mut u16 {
    if s.is_null() || count <= 0 {
        return std::ptr::null_mut();
    }
    for i in (0..count as usize).rev() {
        if std::ptr::read_unaligned(s.add(i)) == c {
            return s.add(i) as *mut u16;
        }
    }
    std::ptr::null_mut()
}

// ---------------------------------------------------------------------------
// Case conversion & UTF-8 / UTF-16 / UTF-32 transcoding
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn u_strToUpper(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned(src, src_len);
    if let Some(f) = icu_sym!(
        "u_strToUpper",
        unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32
    ) {
        let loc = read_opt_cstr(locale);
        let mut host = vec![0u16; dest_cap.max(0) as usize];
        let out_ptr = if dest.is_null() || dest_cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr()
        };
        let n = f(
            out_ptr,
            dest_cap,
            aligned.as_ptr(),
            aligned.len() as i32,
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &mut err,
        );
        copy_host_u16_to_guest(dest, dest_cap, &host, n);
        write_err(status, err);
        return n;
    }
    let out: Vec<u16> = String::from_utf16_lossy(&aligned)
        .to_uppercase()
        .encode_utf16()
        .collect();
    let n = write_u16_icu(dest, dest_cap, &out, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_strToLower(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned(src, src_len);
    if let Some(f) = icu_sym!(
        "u_strToLower",
        unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32
    ) {
        let loc = read_opt_cstr(locale);
        let mut host = vec![0u16; dest_cap.max(0) as usize];
        let out_ptr = if dest.is_null() || dest_cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr()
        };
        let n = f(
            out_ptr,
            dest_cap,
            aligned.as_ptr(),
            aligned.len() as i32,
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &mut err,
        );
        copy_host_u16_to_guest(dest, dest_cap, &host, n);
        write_err(status, err);
        return n;
    }
    let out: Vec<u16> = String::from_utf16_lossy(&aligned)
        .to_lowercase()
        .encode_utf16()
        .collect();
    let n = write_u16_icu(dest, dest_cap, &out, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_strToTitle(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    title_iter: *mut c_void,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned(src, src_len);
    if let Some(f) = icu_sym!(
        "u_strToTitle",
        unsafe extern "C" fn(
            *mut u16,
            i32,
            *const u16,
            i32,
            *mut c_void,
            *const c_char,
            *mut i32,
        ) -> i32
    ) {
        let loc = read_opt_cstr(locale);
        let mut host = vec![0u16; dest_cap.max(0) as usize];
        let out_ptr = if dest.is_null() || dest_cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr()
        };
        let n = f(
            out_ptr,
            dest_cap,
            aligned.as_ptr(),
            aligned.len() as i32,
            title_iter,
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &mut err,
        );
        copy_host_u16_to_guest(dest, dest_cap, &host, n);
        write_err(status, err);
        return n;
    }
    let mut out_s = String::new();
    let mut cap_next = true;
    for ch in String::from_utf16_lossy(&aligned).chars() {
        if ch.is_alphabetic() {
            if cap_next {
                out_s.extend(ch.to_uppercase());
                cap_next = false;
            } else {
                out_s.extend(ch.to_lowercase());
            }
        } else {
            out_s.push(ch);
            if ch.is_whitespace() {
                cap_next = true;
            }
        }
    }
    let out: Vec<u16> = out_s.encode_utf16().collect();
    let n = write_u16_icu(dest, dest_cap, &out, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_strFoldCase(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned(src, src_len);
    if let Some(f) = icu_sym!(
        "u_strFoldCase",
        unsafe extern "C" fn(*mut u16, i32, *const u16, i32, u32, *mut i32) -> i32
    ) {
        let mut host = vec![0u16; dest_cap.max(0) as usize];
        let out_ptr = if dest.is_null() || dest_cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr()
        };
        let n = f(
            out_ptr,
            dest_cap,
            aligned.as_ptr(),
            aligned.len() as i32,
            options,
            &mut err,
        );
        copy_host_u16_to_guest(dest, dest_cap, &host, n);
        write_err(status, err);
        return n;
    }
    let out: Vec<u16> = String::from_utf16_lossy(&aligned)
        .to_lowercase()
        .encode_utf16()
        .collect();
    let n = write_u16_icu(dest, dest_cap, &out, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_strToUTF8WithSub(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut c_char {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    if dest_cap < 0 || (dest_cap > 0 && dest.is_null()) || (src.is_null() && src_len != 0) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null_mut();
    }
    let units = read_u16_aligned(src, src_len);
    let mut out = String::with_capacity(units.len());
    let mut num_subs = 0i32;
    for decoded in std::char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(ch) => out.push(ch),
            Err(_) => {
                if subchar < 0 {
                    write_err(status, U_INVALID_CHAR_FOUND);
                    if !p_num_subs.is_null() {
                        std::ptr::write_unaligned(p_num_subs, num_subs);
                    }
                    return std::ptr::null_mut();
                }
                num_subs += 1;
                if let Some(sub) = char::from_u32(subchar as u32) {
                    out.push(sub);
                }
            }
        }
    }
    let n = write_cstr_icu(dest, dest_cap, out.as_bytes(), &mut err);
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, n);
    }
    if !p_num_subs.is_null() {
        std::ptr::write_unaligned(p_num_subs, num_subs);
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strToUTF8(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut c_char {
    u_strToUTF8WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strFromUTF8WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    if dest_cap < 0 || (dest_cap > 0 && dest.is_null()) || (src.is_null() && src_len != 0) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null_mut();
    }
    let bytes = read_u8_counted(src, src_len);
    let mut out_units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut num_subs = 0i32;
    let mut slice: &[u8] = &bytes;
    while !slice.is_empty() {
        match std::str::from_utf8(slice) {
            Ok(valid) => {
                out_units.extend(valid.encode_utf16());
                break;
            }
            Err(e) => {
                let good_len = e.valid_up_to();
                if good_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&slice[..good_len]) {
                        out_units.extend(valid.encode_utf16());
                    }
                }
                if subchar < 0 {
                    write_err(status, U_INVALID_CHAR_FOUND);
                    if !p_num_subs.is_null() {
                        std::ptr::write_unaligned(p_num_subs, num_subs);
                    }
                    return std::ptr::null_mut();
                }
                num_subs += 1;
                if let Some(sub) = char::from_u32(subchar as u32) {
                    let mut buf = [0u16; 2];
                    out_units.extend_from_slice(sub.encode_utf16(&mut buf));
                }
                let advance = good_len + e.error_len().unwrap_or(slice.len() - good_len);
                slice = &slice[advance..];
            }
        }
    }
    let n = write_u16_icu(dest, dest_cap, &out_units, &mut err);
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, n);
    }
    if !p_num_subs.is_null() {
        std::ptr::write_unaligned(p_num_subs, num_subs);
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strFromUTF8(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strFromUTF8WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strFromUTF8Lenient(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strFromUTF8WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        0xFFFD,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strToUTF32(
    dest: *mut i32,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    let units = read_u16_aligned(src, src_len);
    let mut cps = Vec::with_capacity(units.len());
    for d in std::char::decode_utf16(units.iter().copied()) {
        match d {
            Ok(ch) => cps.push(ch as i32),
            Err(_) => {
                write_err(status, U_INVALID_CHAR_FOUND);
                return std::ptr::null_mut();
            }
        }
    }
    let needed = cps.len() as i32;
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, needed);
    }
    if dest_cap < 0 || (dest_cap > 0 && dest.is_null()) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null_mut();
    }
    if needed > dest_cap {
        if !dest.is_null() && dest_cap > 0 {
            for (i, &c) in cps[..dest_cap as usize].iter().enumerate() {
                std::ptr::write_unaligned(dest.add(i), c);
            }
        }
        err = U_BUFFER_OVERFLOW_ERROR;
    } else if !dest.is_null() {
        for (i, &c) in cps.iter().enumerate() {
            std::ptr::write_unaligned(dest.add(i), c);
        }
        if needed < dest_cap {
            std::ptr::write_unaligned(dest.add(cps.len()), 0i32);
        } else {
            err = U_STRING_NOT_TERMINATED_WARNING;
        }
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strFromUTF32(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const i32,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    let mut units = Vec::new();
    if !src.is_null() {
        let mut i = 0usize;
        loop {
            if src_len >= 0 && i >= src_len as usize {
                break;
            }
            let cp = std::ptr::read_unaligned(src.add(i));
            if src_len < 0 && cp == 0 {
                break;
            }
            let Some(ch) = char::from_u32(cp as u32) else {
                write_err(status, U_INVALID_CHAR_FOUND);
                return std::ptr::null_mut();
            };
            let mut buf = [0u16; 2];
            units.extend_from_slice(ch.encode_utf16(&mut buf));
            i += 1;
        }
    }
    let n = write_u16_icu(dest, dest_cap, &units, &mut err);
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, n);
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strToWCS(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    // On Windows wchar_t == UChar (UTF-16LE).
    let units = read_u16_aligned(src, src_len);
    let n = write_u16_icu(dest, dest_cap, &units, &mut err);
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, n);
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strFromWCS(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strToWCS(dest, dest_cap, p_dest_len, src, src_len, status)
}

// ---------------------------------------------------------------------------
// Character classification, case mapping, properties, version, errors
// ---------------------------------------------------------------------------

#[inline]
fn char_pred_fallback(c: i32, pred: fn(char) -> bool) -> i8 {
    match char::from_u32(c as u32) {
        Some(ch) if pred(ch) => 1,
        _ => 0,
    }
}

pub unsafe extern "win64" fn u_isalpha(c: i32) -> i8 {
    icu_sym!("u_isalpha", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphabetic), |f| f(c))
}

pub unsafe extern "win64" fn u_isdigit(c: i32) -> i8 {
    icu_sym!("u_isdigit", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_digit()), |f| f(c))
}

pub unsafe extern "win64" fn u_isalnum(c: i32) -> i8 {
    icu_sym!("u_isalnum", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphanumeric), |f| f(c))
}

pub unsafe extern "win64" fn u_isspace(c: i32) -> i8 {
    icu_sym!("u_isspace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_isWhitespace(c: i32) -> i8 {
    icu_sym!("u_isWhitespace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_isUWhiteSpace(c: i32) -> i8 {
    icu_sym!("u_isUWhiteSpace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_islower(c: i32) -> i8 {
    icu_sym!("u_islower", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_lowercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isupper(c: i32) -> i8 {
    icu_sym!("u_isupper", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_uppercase), |f| f(c))
}

pub unsafe extern "win64" fn u_istitle(c: i32) -> i8 {
    icu_sym!("u_istitle", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |_| false), |f| f(c))
}

pub unsafe extern "win64" fn u_isxdigit(c: i32) -> i8 {
    icu_sym!("u_isxdigit", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_hexdigit()), |f| f(c))
}

pub unsafe extern "win64" fn u_ispunct(c: i32) -> i8 {
    icu_sym!("u_ispunct", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_punctuation()), |f| f(c))
}

pub unsafe extern "win64" fn u_isprint(c: i32) -> i8 {
    icu_sym!("u_isprint", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control()), |f| f(c))
}

pub unsafe extern "win64" fn u_isgraph(c: i32) -> i8 {
    icu_sym!("u_isgraph", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control() && !ch.is_whitespace()), |f| f(c))
}

pub unsafe extern "win64" fn u_iscntrl(c: i32) -> i8 {
    icu_sym!("u_iscntrl", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isblank(c: i32) -> i8 {
    icu_sym!("u_isblank", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch == ' ' || ch == '\t'), |f| f(c))
}

pub unsafe extern "win64" fn u_isdefined(c: i32) -> i8 {
    icu_sym!("u_isdefined", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |_| true), |f| f(c))
}

pub unsafe extern "win64" fn u_isbase(c: i32) -> i8 {
    icu_sym!("u_isbase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control()), |f| f(c))
}

pub unsafe extern "win64" fn u_isISOControl(c: i32) -> i8 {
    icu_sym!("u_isISOControl", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isUAlphabetic(c: i32) -> i8 {
    icu_sym!("u_isUAlphabetic", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphabetic), |f| f(c))
}

pub unsafe extern "win64" fn u_isULowercase(c: i32) -> i8 {
    icu_sym!("u_isULowercase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_lowercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isUUppercase(c: i32) -> i8 {
    icu_sym!("u_isUUppercase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_uppercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDStart(c: i32) -> i8 {
    icu_sym!("u_isIDStart", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_alphabetic() || ch == '_'), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDPart(c: i32) -> i8 {
    icu_sym!("u_isIDPart", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_alphanumeric() || ch == '_'), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDIgnorable(c: i32) -> i8 {
    icu_sym!("u_isIDIgnorable", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isMirrored(c: i32) -> i8 {
    icu_sym!("u_isMirrored", unsafe extern "C" fn(i32) -> i8).map_or_else(
        || char_pred_fallback(c, |ch| matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')),
        |f| f(c),
    )
}

pub unsafe extern "win64" fn u_tolower(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_tolower", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_lowercase().next())
        .map_or(c, |ch| ch as i32)
}

pub unsafe extern "win64" fn u_toupper(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_toupper", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_uppercase().next())
        .map_or(c, |ch| ch as i32)
}

pub unsafe extern "win64" fn u_totitle(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_totitle", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    u_toupper(c)
}

pub unsafe extern "win64" fn u_foldCase(c: i32, options: u32) -> i32 {
    if let Some(f) = icu_sym!("u_foldCase", unsafe extern "C" fn(i32, u32) -> i32) {
        return f(c, options);
    }
    u_tolower(c)
}

pub unsafe extern "win64" fn u_charType(c: i32) -> i8 {
    if let Some(f) = icu_sym!("u_charType", unsafe extern "C" fn(i32) -> i8) {
        return f(c);
    }
    let Some(ch) = char::from_u32(c as u32) else {
        return 0; // U_UNASSIGNED
    };
    if ch.is_uppercase() {
        1 // U_UPPERCASE_LETTER
    } else if ch.is_lowercase() {
        2 // U_LOWERCASE_LETTER
    } else if ch.is_alphabetic() {
        5 // U_OTHER_LETTER
    } else if ch.is_ascii_digit() {
        9 // U_DECIMAL_DIGIT_NUMBER
    } else if ch == ' ' {
        12 // U_SPACE_SEPARATOR
    } else if ch.is_control() {
        15 // U_CONTROL_CHAR
    } else if ch.is_ascii_punctuation() {
        23 // U_OTHER_PUNCTUATION
    } else {
        0
    }
}

pub unsafe extern "win64" fn u_charDirection(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charDirection", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    0 // U_LEFT_TO_RIGHT
}

pub unsafe extern "win64" fn u_charDigitValue(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charDigitValue", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_digit(10))
        .map_or(-1, |d| d as i32)
}

pub unsafe extern "win64" fn u_digit(ch: i32, radix: i8) -> i32 {
    if let Some(f) = icu_sym!("u_digit", unsafe extern "C" fn(i32, i8) -> i32) {
        return f(ch, radix);
    }
    if !(2..=36).contains(&radix) {
        return -1;
    }
    char::from_u32(ch as u32)
        .and_then(|c| c.to_digit(radix as u32))
        .map_or(-1, |d| d as i32)
}

pub unsafe extern "win64" fn u_forDigit(digit: i32, radix: i8) -> i32 {
    if let Some(f) = icu_sym!("u_forDigit", unsafe extern "C" fn(i32, i8) -> i32) {
        return f(digit, radix);
    }
    if !(2..=36).contains(&radix) || digit < 0 || digit >= radix as i32 {
        return 0;
    }
    char::from_digit(digit as u32, radix as u32).map_or(0, |c| c as i32)
}

pub unsafe extern "win64" fn u_charMirror(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charMirror", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    match char::from_u32(c as u32) {
        Some('(') => ')' as i32,
        Some(')') => '(' as i32,
        Some('[') => ']' as i32,
        Some(']') => '[' as i32,
        Some('{') => '}' as i32,
        Some('}') => '{' as i32,
        Some('<') => '>' as i32,
        Some('>') => '<' as i32,
        _ => c,
    }
}

pub unsafe extern "win64" fn u_getCombiningClass(c: i32) -> u8 {
    if let Some(f) = icu_sym!("u_getCombiningClass", unsafe extern "C" fn(i32) -> u8) {
        return f(c);
    }
    0
}

pub unsafe extern "win64" fn u_hasBinaryProperty(c: i32, which: i32) -> i8 {
    if let Some(f) = icu_sym!("u_hasBinaryProperty", unsafe extern "C" fn(i32, i32) -> i8) {
        return f(c, which);
    }
    0
}

pub unsafe extern "win64" fn u_getIntPropertyValue(c: i32, which: i32) -> i32 {
    if let Some(f) = icu_sym!(
        "u_getIntPropertyValue",
        unsafe extern "C" fn(i32, i32) -> i32
    ) {
        return f(c, which);
    }
    0
}

pub unsafe extern "win64" fn u_charName(
    code: i32,
    name_choice: i32,
    buffer: *mut c_char,
    buffer_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "u_charName",
        unsafe extern "C" fn(i32, i32, *mut c_char, i32, *mut i32) -> i32
    ) else {
        let n = write_cstr_icu(buffer, buffer_len, b"", &mut err);
        write_err(status, err);
        return n;
    };
    let mut host = vec![0u8; buffer_len.max(0) as usize];
    let pass_out = if buffer.is_null() || buffer_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr() as *mut c_char
    };
    let n = f(code, name_choice, pass_out, buffer_len, &mut err);
    copy_host_u8_to_guest(buffer, buffer_len, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_charAge(c: i32, version_array: *mut u8) {
    if version_array.is_null() {
        return;
    }
    let mut v = [0u8; 4];
    if let Some(f) = icu_sym!("u_charAge", unsafe extern "C" fn(i32, *mut u8)) {
        f(c, v.as_mut_ptr());
    }
    std::ptr::copy_nonoverlapping(v.as_ptr(), version_array, 4);
}

pub unsafe extern "win64" fn u_errorName(code: i32) -> *const c_char {
    if let Some(f) = icu_sym!("u_errorName", unsafe extern "C" fn(i32) -> *const c_char) {
        return f(code);
    }
    let s: &'static [u8] = match code {
        U_ZERO_ERROR => b"U_ZERO_ERROR\0",
        U_ILLEGAL_ARGUMENT_ERROR => b"U_ILLEGAL_ARGUMENT_ERROR\0",
        U_MISSING_RESOURCE_ERROR => b"U_MISSING_RESOURCE_ERROR\0",
        U_INVALID_FORMAT_ERROR => b"U_INVALID_FORMAT_ERROR\0",
        U_FILE_ACCESS_ERROR => b"U_FILE_ACCESS_ERROR\0",
        U_INTERNAL_PROGRAM_ERROR => b"U_INTERNAL_PROGRAM_ERROR\0",
        U_MEMORY_ALLOCATION_ERROR => b"U_MEMORY_ALLOCATION_ERROR\0",
        U_INDEX_OUTOFBOUNDS_ERROR => b"U_INDEX_OUTOFBOUNDS_ERROR\0",
        U_PARSE_ERROR => b"U_PARSE_ERROR\0",
        U_INVALID_CHAR_FOUND => b"U_INVALID_CHAR_FOUND\0",
        U_BUFFER_OVERFLOW_ERROR => b"U_BUFFER_OVERFLOW_ERROR\0",
        U_UNSUPPORTED_ERROR => b"U_UNSUPPORTED_ERROR\0",
        U_INVALID_STATE_ERROR => b"U_INVALID_STATE_ERROR\0",
        U_STRING_NOT_TERMINATED_WARNING => b"U_STRING_NOT_TERMINATED_WARNING\0",
        _ => b"[BOGUS UErrorCode]\0",
    };
    s.as_ptr() as *const c_char
}

pub unsafe extern "win64" fn u_getVersion(version_array: *mut u8) {
    if version_array.is_null() {
        return;
    }
    let mut v = [70u8, 1, 0, 0];
    if let Some(f) = icu_sym!("u_getVersion", unsafe extern "C" fn(*mut u8)) {
        f(v.as_mut_ptr());
    }
    std::ptr::copy_nonoverlapping(v.as_ptr(), version_array, 4);
}

pub unsafe extern "win64" fn u_getUnicodeVersion(version_array: *mut u8) {
    if version_array.is_null() {
        return;
    }
    let mut v = [14u8, 0, 0, 0];
    if let Some(f) = icu_sym!("u_getUnicodeVersion", unsafe extern "C" fn(*mut u8)) {
        f(v.as_mut_ptr());
    }
    std::ptr::copy_nonoverlapping(v.as_ptr(), version_array, 4);
}

pub unsafe extern "win64" fn u_init(status: *mut i32) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!("u_init", unsafe extern "C" fn(*mut i32)) {
        f(&mut err);
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn u_cleanup() {
    // No-op against process-shared Apple libicucore to avoid invalidating host state.
}

pub unsafe extern "win64" fn u_setMemoryFunctions(
    _context: *const c_void,
    a: usize,
    r: usize,
    f: usize,
    status: *mut i32,
) {
    let err = read_err(status);
    if u_failure(err) {
        return;
    }
    if a == 0 || r == 0 || f == 0 {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
    }
}

// ---------------------------------------------------------------------------
// Locale APIs (`uloc_*`)
// ---------------------------------------------------------------------------

fn fallback_parse_locale(loc: &str) -> (String, String, String, String) {
    let base = loc.split('@').next().unwrap_or(loc).trim();
    if base.is_empty() || base.eq_ignore_ascii_case("root") {
        return (String::new(), String::new(), String::new(), String::new());
    }
    let norm = base.replace('-', "_");
    let parts: Vec<&str> = norm.split('_').collect();
    let lang = parts.first().copied().unwrap_or("").to_ascii_lowercase();
    let p1 = parts.get(1).copied().unwrap_or("");
    if p1.len() == 4 && p1.bytes().all(|b| b.is_ascii_alphabetic()) {
        let mut sc = String::with_capacity(4);
        for (i, ch) in p1.chars().enumerate() {
            sc.push(if i == 0 {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            });
        }
        let country = parts.get(2).copied().unwrap_or("").to_ascii_uppercase();
        let variant = if parts.len() > 3 {
            parts[3..].join("_").to_ascii_uppercase()
        } else {
            String::new()
        };
        (lang, sc, country, variant)
    } else {
        let country = p1.to_ascii_uppercase();
        let variant = if parts.len() > 2 {
            parts[2..].join("_").to_ascii_uppercase()
        } else {
            String::new()
        };
        (lang, String::new(), country, variant)
    }
}

pub unsafe extern "win64" fn uloc_getDefault() -> *const c_char {
    if let Some(f) = icu_sym!("uloc_getDefault", unsafe extern "C" fn() -> *const c_char) {
        let p = f();
        if !p.is_null() {
            return p;
        }
    }
    b"en_US\0".as_ptr() as *const c_char
}

pub unsafe extern "win64" fn uloc_setDefault(new_default: *const c_char, status: *mut i32) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!(
        "uloc_setDefault",
        unsafe extern "C" fn(*const c_char, *mut i32)
    ) {
        let loc = read_opt_cstr(new_default);
        f(
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &mut err,
        );
    }
    write_err(status, err);
}

unsafe fn call_uloc_str_fn(
    sym_fn: Option<unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32>,
    locale_id: *const c_char,
    out: *mut c_char,
    out_cap: i32,
    status: *mut i32,
    fallback: impl FnOnce(&str) -> String,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let loc = read_opt_cstr(locale_id);
    if let Some(f) = sym_fn {
        let mut host = vec![0u8; out_cap.max(0) as usize];
        let pass_out = if out.is_null() || out_cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr() as *mut c_char
        };
        let n = f(
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            pass_out,
            out_cap,
            &mut err,
        );
        copy_host_u8_to_guest(out, out_cap, &host, n);
        write_err(status, err);
        return n;
    }
    let s = loc
        .as_ref()
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|| "en_US".to_string());
    let res = fallback(&s);
    let n = write_cstr_icu(out, out_cap, res.as_bytes(), &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uloc_getName(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getName",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, name, name_cap, status, |s| {
        let (l, sc, c, v) = fallback_parse_locale(s);
        let mut parts = vec![l];
        if !sc.is_empty() {
            parts.push(sc);
        }
        if !c.is_empty() {
            parts.push(c);
        }
        if !v.is_empty() {
            parts.push(v);
        }
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_")
    })
}

pub unsafe extern "win64" fn uloc_canonicalize(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_canonicalize",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, name, name_cap, status, |s| {
        let (l, sc, c, v) = fallback_parse_locale(s);
        let mut parts = vec![l];
        if !sc.is_empty() {
            parts.push(sc);
        }
        if !c.is_empty() {
            parts.push(c);
        }
        if !v.is_empty() {
            parts.push(v);
        }
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_")
    })
}

pub unsafe extern "win64" fn uloc_getBaseName(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getBaseName",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, name, name_cap, status, |s| {
        s.split('@').next().unwrap_or(s).replace('-', "_")
    })
}

pub unsafe extern "win64" fn uloc_getLanguage(
    locale_id: *const c_char,
    language: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getLanguage",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, language, cap, status, |s| {
        fallback_parse_locale(s).0
    })
}

pub unsafe extern "win64" fn uloc_getScript(
    locale_id: *const c_char,
    script: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getScript",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, script, cap, status, |s| {
        fallback_parse_locale(s).1
    })
}

pub unsafe extern "win64" fn uloc_getCountry(
    locale_id: *const c_char,
    country: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getCountry",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, country, cap, status, |s| {
        fallback_parse_locale(s).2
    })
}

pub unsafe extern "win64" fn uloc_getVariant(
    locale_id: *const c_char,
    variant: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getVariant",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, variant, cap, status, |s| {
        fallback_parse_locale(s).3
    })
}

pub unsafe extern "win64" fn uloc_getParent(
    locale_id: *const c_char,
    parent: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uloc_getParent",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32
    );
    call_uloc_str_fn(f, locale_id, parent, cap, status, |s| {
        let norm = s.replace('-', "_");
        match norm.rfind('_') {
            Some(pos) => norm[..pos].to_string(),
            None => String::new(),
        }
    })
}

pub unsafe extern "win64" fn uloc_toLanguageTag(
    locale_id: *const c_char,
    langtag: *mut c_char,
    cap: i32,
    strict: i8,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let loc = read_opt_cstr(locale_id);
    if let Some(f) = icu_sym!(
        "uloc_toLanguageTag",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, i8, *mut i32) -> i32
    ) {
        let mut host = vec![0u8; cap.max(0) as usize];
        let pass_out = if langtag.is_null() || cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr() as *mut c_char
        };
        let n = f(
            loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            pass_out,
            cap,
            strict,
            &mut err,
        );
        copy_host_u8_to_guest(langtag, cap, &host, n);
        write_err(status, err);
        return n;
    }
    let s = loc
        .as_ref()
        .map(|c| c.to_string_lossy().replace('_', "-"))
        .unwrap_or_else(|| "en-US".to_string());
    let n = write_cstr_icu(langtag, cap, s.as_bytes(), &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uloc_forLanguageTag(
    langtag: *const c_char,
    locale_id: *mut c_char,
    cap: i32,
    parsed_len: *mut i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let tag = read_opt_cstr(langtag);
    if let Some(f) = icu_sym!(
        "uloc_forLanguageTag",
        unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32, *mut i32) -> i32
    ) {
        let mut host = vec![0u8; cap.max(0) as usize];
        let pass_out = if locale_id.is_null() || cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr() as *mut c_char
        };
        let mut local_parsed = 0i32;
        let parsed_ptr = if parsed_len.is_null() {
            std::ptr::null_mut()
        } else {
            &mut local_parsed
        };
        let n = f(
            tag.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            pass_out,
            cap,
            parsed_ptr,
            &mut err,
        );
        copy_host_u8_to_guest(locale_id, cap, &host, n);
        if !parsed_len.is_null() {
            std::ptr::write_unaligned(parsed_len, local_parsed);
        }
        write_err(status, err);
        return n;
    }
    let raw = tag
        .as_ref()
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !parsed_len.is_null() {
        std::ptr::write_unaligned(parsed_len, raw.len() as i32);
    }
    let res = raw.replace('-', "_");
    let n = write_cstr_icu(locale_id, cap, res.as_bytes(), &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uloc_getISO3Language(locale_id: *const c_char) -> *const c_char {
    if let Some(f) = icu_sym!(
        "uloc_getISO3Language",
        unsafe extern "C" fn(*const c_char) -> *const c_char
    ) {
        let loc = read_opt_cstr(locale_id);
        return f(loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()));
    }
    b"eng\0".as_ptr() as *const c_char
}

pub unsafe extern "win64" fn uloc_getISO3Country(locale_id: *const c_char) -> *const c_char {
    if let Some(f) = icu_sym!(
        "uloc_getISO3Country",
        unsafe extern "C" fn(*const c_char) -> *const c_char
    ) {
        let loc = read_opt_cstr(locale_id);
        return f(loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()));
    }
    b"USA\0".as_ptr() as *const c_char
}

pub unsafe extern "win64" fn uloc_getLCID(locale_id: *const c_char) -> u32 {
    if let Some(f) = icu_sym!("uloc_getLCID", unsafe extern "C" fn(*const c_char) -> u32) {
        let loc = read_opt_cstr(locale_id);
        return f(loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()));
    }
    0x0409
}

pub unsafe extern "win64" fn uloc_getLocaleForLCID(
    host_id: u32,
    locale: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    if let Some(f) = icu_sym!(
        "uloc_getLocaleForLCID",
        unsafe extern "C" fn(u32, *mut c_char, i32, *mut i32) -> i32
    ) {
        let mut host = vec![0u8; cap.max(0) as usize];
        let pass_out = if locale.is_null() || cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr() as *mut c_char
        };
        let n = f(host_id, pass_out, cap, &mut err);
        copy_host_u8_to_guest(locale, cap, &host, n);
        write_err(status, err);
        return n;
    }
    let s = if host_id == 0x0409 { "en_US" } else { "" };
    let n = write_cstr_icu(locale, cap, s.as_bytes(), &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uloc_countAvailable() -> i32 {
    if let Some(f) = icu_sym!("uloc_countAvailable", unsafe extern "C" fn() -> i32) {
        return f();
    }
    1
}

pub unsafe extern "win64" fn uloc_getAvailable(n: i32) -> *const c_char {
    if let Some(f) = icu_sym!(
        "uloc_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    ) {
        return f(n);
    }
    if n == 0 {
        b"en_US\0".as_ptr() as *const c_char
    } else {
        std::ptr::null()
    }
}

pub unsafe extern "win64" fn uloc_isRightToLeft(locale: *const c_char) -> i8 {
    if let Some(f) = icu_sym!("uloc_isRightToLeft", unsafe extern "C" fn(*const c_char) -> i8) {
        let loc = read_opt_cstr(locale);
        return f(loc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()));
    }
    let loc = read_opt_cstr(locale);
    if let Some(c) = loc {
        let l = fallback_parse_locale(&c.to_string_lossy()).0;
        if matches!(l.as_str(), "ar" | "he" | "iw" | "fa" | "ur") {
            return 1;
        }
    }
    0
}

// ---------------------------------------------------------------------------
// Character set converters (`ucnv_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ucnv_open(name: *const c_char, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ucnv_open",
        unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let cname = read_opt_cstr(name);
    let h = f(
        cname.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        &mut err,
    );
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn ucnv_openU(name: *const u16, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ucnv_openU",
        unsafe extern "C" fn(*const u16, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let aligned = read_u16_aligned_z(name, -1);
    let pass = if name.is_null() {
        std::ptr::null()
    } else {
        aligned.as_ptr()
    };
    let h = f(pass, &mut err);
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn ucnv_close(cnv: *mut c_void) {
    if cnv.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("ucnv_close", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_reset(cnv: *mut c_void) {
    if let Some(f) = icu_sym!("ucnv_reset", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_resetToUnicode(cnv: *mut c_void) {
    if let Some(f) = icu_sym!("ucnv_resetToUnicode", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_resetFromUnicode(cnv: *mut c_void) {
    if let Some(f) = icu_sym!("ucnv_resetFromUnicode", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_toUChars(
    cnv: *mut c_void,
    dest: *mut u16,
    dest_cap: i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucnv_toUChars",
        unsafe extern "C" fn(*mut c_void, *mut u16, i32, *const c_char, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u16; dest_cap.max(0) as usize];
    let pass_out = if dest.is_null() || dest_cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(cnv, pass_out, dest_cap, src, src_len, &mut err);
    copy_host_u16_to_guest(dest, dest_cap, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn ucnv_fromUChars(
    cnv: *mut c_void,
    dest: *mut c_char,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucnv_fromUChars",
        unsafe extern "C" fn(*mut c_void, *mut c_char, i32, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = read_u16_aligned_z(src, src_len);
    let pass_src = if src.is_null() {
        std::ptr::null()
    } else {
        aligned.as_ptr()
    };
    let mut host = vec![0u8; dest_cap.max(0) as usize];
    let pass_out = if dest.is_null() || dest_cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr() as *mut c_char
    };
    let n = f(cnv, pass_out, dest_cap, pass_src, src_len, &mut err);
    copy_host_u8_to_guest(dest, dest_cap, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn ucnv_convert(
    to_name: *const c_char,
    from_name: *const c_char,
    target: *mut c_char,
    target_cap: i32,
    source: *const c_char,
    source_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucnv_convert",
        unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *mut c_char,
            i32,
            *const c_char,
            i32,
            *mut i32,
        ) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u8; target_cap.max(0) as usize];
    let pass_out = if target.is_null() || target_cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr() as *mut c_char
    };
    let n = f(to_name, from_name, pass_out, target_cap, source, source_len, &mut err);
    copy_host_u8_to_guest(target, target_cap, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn ucnv_getDefaultName() -> *const c_char {
    if let Some(f) = icu_sym!("ucnv_getDefaultName", unsafe extern "C" fn() -> *const c_char) {
        let p = f();
        if !p.is_null() {
            return p;
        }
    }
    b"UTF-8\0".as_ptr() as *const c_char
}

pub unsafe extern "win64" fn ucnv_getName(cnv: *const c_void, status: *mut i32) -> *const c_char {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null();
    }
    let Some(f) = icu_sym!(
        "ucnv_getName",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_char
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let p = f(cnv, &mut err);
    write_err(status, err);
    p
}

pub unsafe extern "win64" fn ucnv_getMaxCharSize(cnv: *const c_void) -> i8 {
    if let Some(f) = icu_sym!(
        "ucnv_getMaxCharSize",
        unsafe extern "C" fn(*const c_void) -> i8
    ) {
        return f(cnv);
    }
    4
}

pub unsafe extern "win64" fn ucnv_getMinCharSize(cnv: *const c_void) -> i8 {
    if let Some(f) = icu_sym!(
        "ucnv_getMinCharSize",
        unsafe extern "C" fn(*const c_void) -> i8
    ) {
        return f(cnv);
    }
    1
}

pub unsafe extern "win64" fn ucnv_getType(cnv: *const c_void) -> i32 {
    if let Some(f) = icu_sym!("ucnv_getType", unsafe extern "C" fn(*const c_void) -> i32) {
        return f(cnv);
    }
    -1
}

pub unsafe extern "win64" fn ucnv_countAvailable() -> i32 {
    if let Some(f) = icu_sym!("ucnv_countAvailable", unsafe extern "C" fn() -> i32) {
        return f();
    }
    0
}

pub unsafe extern "win64" fn ucnv_getAvailableName(n: i32) -> *const c_char {
    if let Some(f) = icu_sym!(
        "ucnv_getAvailableName",
        unsafe extern "C" fn(i32) -> *const c_char
    ) {
        return f(n);
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn ucnv_compareNames(name1: *const c_char, name2: *const c_char) -> i32 {
    if let Some(f) = icu_sym!(
        "ucnv_compareNames",
        unsafe extern "C" fn(*const c_char, *const c_char) -> i32
    ) {
        return f(name1, name2);
    }
    let a = read_opt_cstr(name1)
        .map(|c| c.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let b = read_opt_cstr(name2)
        .map(|c| c.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

// ---------------------------------------------------------------------------
// Collation (`ucol_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ucol_open(loc: *const c_char, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ucol_open",
        unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let cloc = read_opt_cstr(loc);
    let h = f(
        cloc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        &mut err,
    );
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn ucol_close(coll: *mut c_void) {
    if coll.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("ucol_close", unsafe extern "C" fn(*mut c_void)) {
        f(coll);
    }
}

pub unsafe extern "win64" fn ucol_strcoll(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i32 {
    let s = read_u16_aligned(source, source_len);
    let t = read_u16_aligned(target, target_len);
    if let Some(f) = icu_sym!(
        "ucol_strcoll",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32
    ) {
        return f(coll, s.as_ptr(), s.len() as i32, t.as_ptr(), t.len() as i32);
    }
    match s.cmp(&t) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ucol_strcollUTF8(
    coll: *const c_void,
    source: *const c_char,
    source_len: i32,
    target: *const c_char,
    target_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    if let Some(f) = icu_sym!(
        "ucol_strcollUTF8",
        unsafe extern "C" fn(*const c_void, *const c_char, i32, *const c_char, i32, *mut i32) -> i32
    ) {
        let r = f(coll, source, source_len, target, target_len, &mut err);
        write_err(status, err);
        return r;
    }
    let a = read_u8_counted(source, source_len);
    let b = read_u8_counted(target, target_len);
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ucol_equal(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(ucol_strcoll(coll, source, source_len, target, target_len) == 0)
}

pub unsafe extern "win64" fn ucol_greater(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(ucol_strcoll(coll, source, source_len, target, target_len) > 0)
}

pub unsafe extern "win64" fn ucol_greaterOrEqual(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(ucol_strcoll(coll, source, source_len, target, target_len) >= 0)
}

pub unsafe extern "win64" fn ucol_getStrength(coll: *const c_void) -> i32 {
    if let Some(f) = icu_sym!("ucol_getStrength", unsafe extern "C" fn(*const c_void) -> i32) {
        return f(coll);
    }
    2 // UCOL_TERTIARY
}

pub unsafe extern "win64" fn ucol_setStrength(coll: *mut c_void, strength: i32) {
    if let Some(f) = icu_sym!("ucol_setStrength", unsafe extern "C" fn(*mut c_void, i32)) {
        f(coll, strength);
    }
}

pub unsafe extern "win64" fn ucol_getAttribute(
    coll: *const c_void,
    attr: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "ucol_getAttribute",
        unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let r = f(coll, attr, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn ucol_setAttribute(
    coll: *mut c_void,
    attr: i32,
    value: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "ucol_setAttribute",
        unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    f(coll, attr, value, &mut err);
    write_err(status, err);
}

pub unsafe extern "win64" fn ucol_getSortKey(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    result: *mut u8,
    result_len: i32,
) -> i32 {
    let Some(f) = icu_sym!(
        "ucol_getSortKey",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32
    ) else {
        return 0;
    };
    let s = read_u16_aligned(source, source_len);
    f(coll, s.as_ptr(), s.len() as i32, result, result_len)
}

// ---------------------------------------------------------------------------
// Normalization (`unorm2_*`)
// ---------------------------------------------------------------------------

unsafe fn unorm2_call_singleton(
    f: Option<unsafe extern "C" fn(*mut i32) -> *const c_void>,
    status: *mut i32,
) -> *const c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null();
    }
    let Some(f) = f else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let p = f(&mut err);
    write_err(status, err);
    p
}

pub unsafe extern "win64" fn unorm2_getNFCInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFCInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFDInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKCInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFKCInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKDInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFKDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKCCasefoldInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!(
            "unorm2_getNFKCCasefoldInstance",
            unsafe extern "C" fn(*mut i32) -> *const c_void
        ),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_normalize(
    norm2: *const c_void,
    src: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_normalize",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = read_u16_aligned(src, length);
    let mut host = vec![0u16; capacity.max(0) as usize];
    let pass_out = if dest.is_null() || capacity <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(
        norm2,
        aligned.as_ptr(),
        aligned.len() as i32,
        pass_out,
        capacity,
        &mut err,
    );
    copy_host_u16_to_guest(dest, capacity, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn unorm2_isNormalized(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i8 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_isNormalized",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i8
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = read_u16_aligned(s, length);
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_quickCheck(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 2; // UNORM_MAYBE
    }
    let Some(f) = icu_sym!(
        "unorm2_quickCheck",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 2;
    };
    let aligned = read_u16_aligned(s, length);
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_spanQuickCheckYes(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_spanQuickCheckYes",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = read_u16_aligned(s, length);
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_composePair(norm2: *const c_void, a: i32, b: i32) -> i32 {
    if let Some(f) = icu_sym!(
        "unorm2_composePair",
        unsafe extern "C" fn(*const c_void, i32, i32) -> i32
    ) {
        return f(norm2, a, b);
    }
    -1
}

pub unsafe extern "win64" fn unorm2_getCombiningClass(norm2: *const c_void, c: i32) -> u8 {
    if let Some(f) = icu_sym!(
        "unorm2_getCombiningClass",
        unsafe extern "C" fn(*const c_void, i32) -> u8
    ) {
        return f(norm2, c);
    }
    0
}

pub unsafe extern "win64" fn unorm2_hasBoundaryBefore(norm2: *const c_void, c: i32) -> i8 {
    if let Some(f) = icu_sym!(
        "unorm2_hasBoundaryBefore",
        unsafe extern "C" fn(*const c_void, i32) -> i8
    ) {
        return f(norm2, c);
    }
    1
}

pub unsafe extern "win64" fn unorm2_hasBoundaryAfter(norm2: *const c_void, c: i32) -> i8 {
    if let Some(f) = icu_sym!(
        "unorm2_hasBoundaryAfter",
        unsafe extern "C" fn(*const c_void, i32) -> i8
    ) {
        return f(norm2, c);
    }
    1
}

pub unsafe extern "win64" fn unorm2_isInert(norm2: *const c_void, c: i32) -> i8 {
    if let Some(f) = icu_sym!("unorm2_isInert", unsafe extern "C" fn(*const c_void, i32) -> i8) {
        return f(norm2, c);
    }
    0
}

pub unsafe extern "win64" fn unorm2_getDecomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "unorm2_getDecomposition",
        unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let mut host = vec![0u16; cap.max(0) as usize];
    let pass_out = if decomp.is_null() || cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(norm2, c, pass_out, cap, &mut err);
    if n >= 0 {
        copy_host_u16_to_guest(decomp, cap, &host, n);
    }
    write_err(status, err);
    n
}

// ---------------------------------------------------------------------------
// Break iterators (`ubrk_*`) with owned UTF-16 lifetime pinning
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ubrk_open(
    kind: i32,
    locale: *const c_char,
    text: *const u16,
    text_len: i32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let pinned = if text.is_null() {
        Vec::new()
    } else {
        read_u16_aligned(text, text_len)
    };
    if let Some(f) = icu_sym!(
        "ubrk_open",
        unsafe extern "C" fn(i32, *const c_char, *const u16, i32, *mut i32) -> *mut c_void
    ) {
        let cloc = read_opt_cstr(locale);
        let (t_ptr, t_len) = if text.is_null() {
            (std::ptr::null(), 0)
        } else {
            (pinned.as_ptr(), pinned.len() as i32)
        };
        let bi = f(
            kind,
            cloc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            t_ptr,
            t_len,
            &mut err,
        );
        write_err(status, err);
        if !bi.is_null() && !u_failure(err) {
            let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
            reg.insert(
                bi as usize,
                BreakHandle::Native {
                    ptr: bi,
                    _pinned_text: pinned,
                },
            );
        }
        return bi;
    }
    let handle = next_fallback_handle();
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.insert(
        handle as usize,
        BreakHandle::Fallback {
            kind,
            inner: FallbackBreakIter::new(kind, pinned),
        },
    );
    write_err(status, U_ZERO_ERROR);
    handle
}

pub unsafe extern "win64" fn ubrk_close(bi: *mut c_void) {
    if bi.is_null() {
        return;
    }
    let removed = {
        let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.remove(&(bi as usize))
    };
    match removed {
        Some(BreakHandle::Native { ptr, .. }) => {
            if let Some(f) = icu_sym!("ubrk_close", unsafe extern "C" fn(*mut c_void)) {
                f(ptr);
            }
        }
        Some(BreakHandle::Fallback { .. }) => {}
        None => {
            if let Some(f) = icu_sym!("ubrk_close", unsafe extern "C" fn(*mut c_void)) {
                f(bi);
            }
        }
    }
}

pub unsafe extern "win64" fn ubrk_setText(
    bi: *mut c_void,
    text: *const u16,
    text_len: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) || bi.is_null() {
        return;
    }
    let pinned = if text.is_null() {
        Vec::new()
    } else {
        read_u16_aligned(text, text_len)
    };
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    match reg.get_mut(&(bi as usize)) {
        Some(BreakHandle::Native { ptr, _pinned_text }) => {
            *_pinned_text = pinned;
            if let Some(f) = icu_sym!(
                "ubrk_setText",
                unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
            ) {
                f(*ptr, _pinned_text.as_ptr(), _pinned_text.len() as i32, &mut err);
            }
        }
        Some(BreakHandle::Fallback { kind, inner }) => {
            inner.set_text(*kind, pinned);
        }
        None => {
            if let Some(f) = icu_sym!(
                "ubrk_setText",
                unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
            ) {
                let p = pinned.as_ptr();
                let l = pinned.len() as i32;
                f(bi, p, l, &mut err);
                reg.insert(
                    bi as usize,
                    BreakHandle::Native {
                        ptr: bi,
                        _pinned_text: pinned,
                    },
                );
            }
        }
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ubrk_first(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        inner.pos_idx = 0;
        return *inner.boundaries.first().unwrap_or(&UBRK_DONE);
    }
    drop(reg);
    icu_sym!("ubrk_first", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_last(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        inner.pos_idx = inner.boundaries.len().saturating_sub(1);
        return *inner.boundaries.last().unwrap_or(&UBRK_DONE);
    }
    drop(reg);
    icu_sym!("ubrk_last", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_next(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if inner.pos_idx + 1 < inner.boundaries.len() {
            inner.pos_idx += 1;
            return inner.boundaries[inner.pos_idx];
        }
        return UBRK_DONE;
    }
    drop(reg);
    icu_sym!("ubrk_next", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_previous(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if inner.pos_idx > 0 {
            inner.pos_idx -= 1;
            return inner.boundaries[inner.pos_idx];
        }
        return UBRK_DONE;
    }
    drop(reg);
    icu_sym!("ubrk_previous", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_current(bi: *const c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get(&(bi as usize)) {
        return inner.boundaries.get(inner.pos_idx).copied().unwrap_or(UBRK_DONE);
    }
    drop(reg);
    icu_sym!("ubrk_current", unsafe extern "C" fn(*const c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_following(bi: *mut c_void, offset: i32) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if let Some(idx) = inner.boundaries.iter().position(|&b| b > offset) {
            inner.pos_idx = idx;
            return inner.boundaries[idx];
        }
        return UBRK_DONE;
    }
    drop(reg);
    icu_sym!("ubrk_following", unsafe extern "C" fn(*mut c_void, i32) -> i32)
        .map_or(UBRK_DONE, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_preceding(bi: *mut c_void, offset: i32) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if let Some(idx) = inner.boundaries.iter().rposition(|&b| b < offset) {
            inner.pos_idx = idx;
            return inner.boundaries[idx];
        }
        return UBRK_DONE;
    }
    drop(reg);
    icu_sym!("ubrk_preceding", unsafe extern "C" fn(*mut c_void, i32) -> i32)
        .map_or(UBRK_DONE, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_isBoundary(bi: *mut c_void, offset: i32) -> i8 {
    if bi.is_null() {
        return 0;
    }
    let reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get(&(bi as usize)) {
        return i8::from(inner.boundaries.contains(&offset));
    }
    drop(reg);
    icu_sym!("ubrk_isBoundary", unsafe extern "C" fn(*mut c_void, i32) -> i8)
        .map_or(0, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_getRuleStatus(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return 0;
    }
    icu_sym!("ubrk_getRuleStatus", unsafe extern "C" fn(*mut c_void) -> i32).map_or(0, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_countAvailable() -> i32 {
    icu_sym!("ubrk_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |f| f())
}

pub unsafe extern "win64" fn ubrk_getAvailable(index: i32) -> *const c_char {
    icu_sym!(
        "ubrk_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(index))
}

// ---------------------------------------------------------------------------
// Date/Time formatting (`udat_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn udat_open(
    time_style: i32,
    date_style: i32,
    locale: *const c_char,
    tz_id: *const u16,
    tz_id_len: i32,
    pattern: *const u16,
    pattern_len: i32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "udat_open",
        unsafe extern "C" fn(
            i32,
            i32,
            *const c_char,
            *const u16,
            i32,
            *const u16,
            i32,
            *mut i32,
        ) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let cloc = read_opt_cstr(locale);
    let tz = read_u16_aligned_z(tz_id, tz_id_len);
    let pat = read_u16_aligned_z(pattern, pattern_len);
    let h = f(
        time_style,
        date_style,
        cloc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        if tz_id.is_null() { std::ptr::null() } else { tz.as_ptr() },
        tz_id_len,
        if pattern.is_null() { std::ptr::null() } else { pat.as_ptr() },
        pattern_len,
        &mut err,
    );
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn udat_close(fmt: *mut c_void) {
    if fmt.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("udat_close", unsafe extern "C" fn(*mut c_void)) {
        f(fmt);
    }
}

pub unsafe extern "win64" fn udat_clone(fmt: *const c_void, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "udat_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let h = f(fmt, &mut err);
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn udat_toPattern(
    fmt: *const c_void,
    localized: i8,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "udat_toPattern",
        unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, localized, pass_out, result_len, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn udat_applyPattern(
    fmt: *mut c_void,
    localized: i8,
    pattern: *const u16,
    pattern_len: i32,
) {
    let Some(f) = icu_sym!(
        "udat_applyPattern",
        unsafe extern "C" fn(*mut c_void, i8, *const u16, i32)
    ) else {
        return;
    };
    let pat = read_u16_aligned_z(pattern, pattern_len);
    let pass = if pattern.is_null() {
        std::ptr::null()
    } else {
        pat.as_ptr()
    };
    f(fmt, localized, pass, pattern_len);
}

pub unsafe extern "win64" fn udat_getCalendar(fmt: *const c_void) -> *const c_void {
    icu_sym!("udat_getCalendar", unsafe extern "C" fn(*const c_void) -> *const c_void)
        .map_or(std::ptr::null(), |f| f(fmt))
}

pub unsafe extern "win64" fn udat_setCalendar(fmt: *mut c_void, cal: *const c_void) {
    if let Some(f) = icu_sym!("udat_setCalendar", unsafe extern "C" fn(*mut c_void, *const c_void))
    {
        f(fmt, cal);
    }
}

pub unsafe extern "win64" fn udat_getNumberFormat(fmt: *const c_void) -> *const c_void {
    icu_sym!(
        "udat_getNumberFormat",
        unsafe extern "C" fn(*const c_void) -> *const c_void
    )
    .map_or(std::ptr::null(), |f| f(fmt))
}

pub unsafe extern "win64" fn udat_setNumberFormat(fmt: *mut c_void, num: *const c_void) {
    if let Some(f) = icu_sym!(
        "udat_setNumberFormat",
        unsafe extern "C" fn(*mut c_void, *const c_void)
    ) {
        f(fmt, num);
    }
}

pub unsafe extern "win64" fn udat_countSymbols(fmt: *const c_void, kind: i32) -> i32 {
    icu_sym!("udat_countSymbols", unsafe extern "C" fn(*const c_void, i32) -> i32)
        .map_or(0, |f| f(fmt, kind))
}

pub unsafe extern "win64" fn udat_getSymbols(
    fmt: *const c_void,
    kind: i32,
    index: i32,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "udat_getSymbols",
        unsafe extern "C" fn(*const c_void, i32, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, kind, index, pass_out, result_len, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    write_err(status, err);
    n
}

// ---------------------------------------------------------------------------
// Number formatting (`unum_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn unum_open(
    style: i32,
    pattern: *const u16,
    pattern_len: i32,
    locale: *const c_char,
    parse_err: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "unum_open",
        unsafe extern "C" fn(
            i32,
            *const u16,
            i32,
            *const c_char,
            *mut UParseError,
            *mut i32,
        ) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let pat = read_u16_aligned_z(pattern, pattern_len);
    let cloc = read_opt_cstr(locale);
    let mut local_pe = UParseError::default();
    let pe_ptr = if parse_err.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pe
    };
    let h = f(
        style,
        if pattern.is_null() { std::ptr::null() } else { pat.as_ptr() },
        pattern_len,
        cloc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        pe_ptr,
        &mut err,
    );
    if !parse_err.is_null() {
        std::ptr::write_unaligned(parse_err, local_pe);
    }
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn unum_close(fmt: *mut c_void) {
    if fmt.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("unum_close", unsafe extern "C" fn(*mut c_void)) {
        f(fmt);
    }
}

pub unsafe extern "win64" fn unum_clone(fmt: *const c_void, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "unum_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let h = f(fmt, &mut err);
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn unum_format(
    fmt: *const c_void,
    number: i32,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_format",
        unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
    ) else {
        let u: Vec<u16> = number.to_string().encode_utf16().collect();
        let n = write_u16_icu(result, result_len, &u, &mut err);
        write_err(status, err);
        return n;
    };
    let mut local_pos = if pos.is_null() {
        UFieldPosition::default()
    } else {
        std::ptr::read_unaligned(pos)
    };
    let pos_ptr = if pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, number, pass_out, result_len, pos_ptr, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    if !pos.is_null() {
        std::ptr::write_unaligned(pos, local_pos);
    }
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn unum_formatInt64(
    fmt: *const c_void,
    number: i64,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_formatInt64",
        unsafe extern "C" fn(*const c_void, i64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
    ) else {
        let u: Vec<u16> = number.to_string().encode_utf16().collect();
        let n = write_u16_icu(result, result_len, &u, &mut err);
        write_err(status, err);
        return n;
    };
    let mut local_pos = if pos.is_null() {
        UFieldPosition::default()
    } else {
        std::ptr::read_unaligned(pos)
    };
    let pos_ptr = if pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, number, pass_out, result_len, pos_ptr, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    if !pos.is_null() {
        std::ptr::write_unaligned(pos, local_pos);
    }
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn unum_parse(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned_z(text, text_len);
    let Some(f) = icu_sym!(
        "unum_parse",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> i32
    ) else {
        let s = String::from_utf16_lossy(&aligned[..aligned.len().saturating_sub(1)]);
        return match s.trim().parse::<i32>() {
            Ok(v) => v,
            Err(_) => {
                write_err(status, U_PARSE_ERROR);
                0
            }
        };
    };
    let mut local_pos = if parse_pos.is_null() {
        0
    } else {
        std::ptr::read_unaligned(parse_pos)
    };
    let pos_ptr = if parse_pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let r = f(
        fmt,
        if text.is_null() { std::ptr::null() } else { aligned.as_ptr() },
        text_len,
        pos_ptr,
        &mut err,
    );
    if !parse_pos.is_null() {
        std::ptr::write_unaligned(parse_pos, local_pos);
    }
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unum_parseInt64(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> i64 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let aligned = read_u16_aligned_z(text, text_len);
    let Some(f) = icu_sym!(
        "unum_parseInt64",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> i64
    ) else {
        let s = String::from_utf16_lossy(&aligned[..aligned.len().saturating_sub(1)]);
        return match s.trim().parse::<i64>() {
            Ok(v) => v,
            Err(_) => {
                write_err(status, U_PARSE_ERROR);
                0
            }
        };
    };
    let mut local_pos = if parse_pos.is_null() {
        0
    } else {
        std::ptr::read_unaligned(parse_pos)
    };
    let pos_ptr = if parse_pos.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_pos
    };
    let r = f(
        fmt,
        if text.is_null() { std::ptr::null() } else { aligned.as_ptr() },
        text_len,
        pos_ptr,
        &mut err,
    );
    if !parse_pos.is_null() {
        std::ptr::write_unaligned(parse_pos, local_pos);
    }
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unum_getAttribute(fmt: *const c_void, attr: i32) -> i32 {
    icu_sym!("unum_getAttribute", unsafe extern "C" fn(*const c_void, i32) -> i32)
        .map_or(-1, |f| f(fmt, attr))
}

pub unsafe extern "win64" fn unum_setAttribute(fmt: *mut c_void, attr: i32, new_val: i32) {
    if let Some(f) = icu_sym!("unum_setAttribute", unsafe extern "C" fn(*mut c_void, i32, i32)) {
        f(fmt, attr, new_val);
    }
}

pub unsafe extern "win64" fn unum_getSymbol(
    fmt: *const c_void,
    symbol: i32,
    buf: *mut u16,
    buf_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_getSymbol",
        unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u16; buf_len.max(0) as usize];
    let pass_out = if buf.is_null() || buf_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, symbol, pass_out, buf_len, &mut err);
    copy_host_u16_to_guest(buf, buf_len, &host, n);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn unum_setSymbol(
    fmt: *mut c_void,
    symbol: i32,
    value: *const u16,
    len: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "unum_setSymbol",
        unsafe extern "C" fn(*mut c_void, i32, *const u16, i32, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    let val = read_u16_aligned_z(value, len);
    f(
        fmt,
        symbol,
        if value.is_null() { std::ptr::null() } else { val.as_ptr() },
        len,
        &mut err,
    );
    write_err(status, err);
}

pub unsafe extern "win64" fn unum_toPattern(
    fmt: *const c_void,
    is_localized: i8,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "unum_toPattern",
        unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut host = vec![0u16; result_len.max(0) as usize];
    let pass_out = if result.is_null() || result_len <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(fmt, is_localized, pass_out, result_len, &mut err);
    copy_host_u16_to_guest(result, result_len, &host, n);
    write_err(status, err);
    n
}

// ---------------------------------------------------------------------------
// Calendar (`ucal_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ucal_open(
    zone_id: *const u16,
    len: i32,
    locale: *const c_char,
    cal_type: i32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ucal_open",
        unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let zid = read_u16_aligned_z(zone_id, len);
    let cloc = read_opt_cstr(locale);
    let h = f(
        if zone_id.is_null() { std::ptr::null() } else { zid.as_ptr() },
        len,
        cloc.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        cal_type,
        &mut err,
    );
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn ucal_close(cal: *mut c_void) {
    if cal.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("ucal_close", unsafe extern "C" fn(*mut c_void)) {
        f(cal);
    }
}

pub unsafe extern "win64" fn ucal_clone(cal: *const c_void, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ucal_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let h = f(cal, &mut err);
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn ucal_get(cal: *const c_void, field: i32, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucal_get",
        unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let r = f(cal, field, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn ucal_set(cal: *mut c_void, field: i32, value: i32) {
    if let Some(f) = icu_sym!("ucal_set", unsafe extern "C" fn(*mut c_void, i32, i32)) {
        f(cal, field, value);
    }
}

pub unsafe extern "win64" fn ucal_setDate(
    cal: *mut c_void,
    year: i32,
    month: i32,
    date: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ucal_setDate",
        unsafe extern "C" fn(*mut c_void, i32, i32, i32, *mut i32)
    ) {
        f(cal, year, month, date, &mut err);
    } else {
        err = U_UNSUPPORTED_ERROR;
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ucal_setDateTime(
    cal: *mut c_void,
    year: i32,
    month: i32,
    date: i32,
    hour: i32,
    minute: i32,
    second: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ucal_setDateTime",
        unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32, i32, i32, *mut i32)
    ) {
        f(cal, year, month, date, hour, minute, second, &mut err);
    } else {
        err = U_UNSUPPORTED_ERROR;
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ucal_add(
    cal: *mut c_void,
    field: i32,
    amount: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ucal_add",
        unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
    ) {
        f(cal, field, amount, &mut err);
    } else {
        err = U_UNSUPPORTED_ERROR;
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ucal_roll(
    cal: *mut c_void,
    field: i32,
    amount: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ucal_roll",
        unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
    ) {
        f(cal, field, amount, &mut err);
    } else {
        err = U_UNSUPPORTED_ERROR;
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ucal_clear(cal: *mut c_void) {
    if let Some(f) = icu_sym!("ucal_clear", unsafe extern "C" fn(*mut c_void)) {
        f(cal);
    }
}

pub unsafe extern "win64" fn ucal_clearField(cal: *mut c_void, field: i32) {
    if let Some(f) = icu_sym!("ucal_clearField", unsafe extern "C" fn(*mut c_void, i32)) {
        f(cal, field);
    }
}

pub unsafe extern "win64" fn ucal_isSet(cal: *const c_void, field: i32) -> i8 {
    icu_sym!("ucal_isSet", unsafe extern "C" fn(*const c_void, i32) -> i8)
        .map_or(0, |f| f(cal, field))
}

pub unsafe extern "win64" fn ucal_getAttribute(cal: *const c_void, attr: i32) -> i32 {
    icu_sym!("ucal_getAttribute", unsafe extern "C" fn(*const c_void, i32) -> i32)
        .map_or(-1, |f| f(cal, attr))
}

pub unsafe extern "win64" fn ucal_setAttribute(cal: *mut c_void, attr: i32, new_val: i32) {
    if let Some(f) = icu_sym!("ucal_setAttribute", unsafe extern "C" fn(*mut c_void, i32, i32)) {
        f(cal, attr, new_val);
    }
}

pub unsafe extern "win64" fn ucal_inDaylightTime(cal: *const c_void, status: *mut i32) -> i8 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ucal_inDaylightTime",
        unsafe extern "C" fn(*const c_void, *mut i32) -> i8
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let r = f(cal, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn ucal_getDefaultTimeZone(
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    if let Some(f) = icu_sym!(
        "ucal_getDefaultTimeZone",
        unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32
    ) {
        let mut host = vec![0u16; cap.max(0) as usize];
        let pass_out = if result.is_null() || cap <= 0 {
            std::ptr::null_mut()
        } else {
            host.as_mut_ptr()
        };
        let n = f(pass_out, cap, &mut err);
        copy_host_u16_to_guest(result, cap, &host, n);
        write_err(status, err);
        return n;
    }
    let utc: Vec<u16> = "UTC".encode_utf16().collect();
    let n = write_u16_icu(result, cap, &utc, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn ucal_getTZDataVersion(status: *mut i32) -> *const c_char {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null();
    }
    if let Some(f) = icu_sym!(
        "ucal_getTZDataVersion",
        unsafe extern "C" fn(*mut i32) -> *const c_char
    ) {
        let p = f(&mut err);
        write_err(status, err);
        return p;
    }
    b"2024a\0".as_ptr() as *const c_char
}

// ---------------------------------------------------------------------------
// IDNA UTS #46 (`uidna_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn uidna_openUTS46(options: u32, status: *mut i32) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "uidna_openUTS46",
        unsafe extern "C" fn(u32, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let h = f(options, &mut err);
    write_err(status, err);
    h
}

pub unsafe extern "win64" fn uidna_close(idna: *mut c_void) {
    if idna.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("uidna_close", unsafe extern "C" fn(*mut c_void)) {
        f(idna);
    }
}

unsafe fn uidna_u16_call(
    sym_fn: Option<
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32,
    >,
    idna: *const c_void,
    src: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = sym_fn else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = read_u16_aligned_z(src, len);
    let mut local_info = if info.is_null() {
        UIDNAInfo {
            size: std::mem::size_of::<UIDNAInfo>() as i16,
            ..Default::default()
        }
    } else {
        std::ptr::read_unaligned(info)
    };
    let info_ptr = if info.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_info
    };
    let mut host = vec![0u16; cap.max(0) as usize];
    let pass_out = if dest.is_null() || cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr()
    };
    let n = f(
        idna,
        if src.is_null() { std::ptr::null() } else { aligned.as_ptr() },
        len,
        pass_out,
        cap,
        info_ptr,
        &mut err,
    );
    copy_host_u16_to_guest(dest, cap, &host, n);
    if !info.is_null() {
        std::ptr::write_unaligned(info, local_info);
    }
    write_err(status, err);
    n
}

unsafe fn uidna_utf8_call(
    sym_fn: Option<
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32,
    >,
    idna: *const c_void,
    src: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = sym_fn else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let mut local_info = if info.is_null() {
        UIDNAInfo {
            size: std::mem::size_of::<UIDNAInfo>() as i16,
            ..Default::default()
        }
    } else {
        std::ptr::read_unaligned(info)
    };
    let info_ptr = if info.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_info
    };
    let mut host = vec![0u8; cap.max(0) as usize];
    let pass_out = if dest.is_null() || cap <= 0 {
        std::ptr::null_mut()
    } else {
        host.as_mut_ptr() as *mut c_char
    };
    let n = f(idna, src, len, pass_out, cap, info_ptr, &mut err);
    copy_host_u8_to_guest(dest, cap, &host, n);
    if !info.is_null() {
        std::ptr::write_unaligned(info, local_info);
    }
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uidna_labelToASCII(
    idna: *const c_void,
    label: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToASCII",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToUnicode(
    idna: *const c_void,
    label: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToUnicode",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToASCII(
    idna: *const c_void,
    name: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToASCII",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToUnicode(
    idna: *const c_void,
    name: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToUnicode",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToASCII_UTF8(
    idna: *const c_void,
    label: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToASCII_UTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToUnicodeUTF8(
    idna: *const c_void,
    label: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToUnicodeUTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToASCII_UTF8(
    idna: *const c_void,
    name: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToASCII_UTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToUnicodeUTF8(
    idna: *const c_void,
    name: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToUnicodeUTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, name, len, dest, cap, info, status)
}

// ---------------------------------------------------------------------------
// BiDi (`ubidi_*`), Enumeration (`uenum_*`), and Script (`uscript_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ubidi_open() -> *mut c_void {
    icu_sym!("ubidi_open", unsafe extern "C" fn() -> *mut c_void)
        .map_or(std::ptr::null_mut(), |f| f())
}

pub unsafe extern "win64" fn ubidi_openSized(
    max_length: i32,
    max_run_count: i32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null_mut();
    }
    let Some(f) = icu_sym!(
        "ubidi_openSized",
        unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null_mut();
    };
    let h = f(max_length, max_run_count, &mut err);
    write_err(status, err);
    h
}

fn ubidi_registry() -> &'static Mutex<HashMap<usize, Box<[u16]>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Box<[u16]>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn ubidi_close(bidi: *mut c_void) {
    if bidi.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("ubidi_close", unsafe extern "C" fn(*mut c_void)) {
        f(bidi);
    }
    let old = ubidi_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(bidi as usize));
    drop(old);
}

pub unsafe extern "win64" fn ubidi_setPara(
    bidi: *mut c_void,
    text: *const u16,
    length: i32,
    para_level: u8,
    embedding_levels: *mut u8,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    let Some(f) = icu_sym!(
        "ubidi_setPara",
        unsafe extern "C" fn(*mut c_void, *const u16, i32, u8, *mut u8, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    // Per ICU's ubidi_setPara contract, UBiDi retains the text pointer without copying
    // until the next ubidi_setPara or ubidi_close. Pin an owned boxed slice (stable address)
    // in ubidi_registry() and drop any previous buffer only after ubidi_setPara returns.
    let pinned: Option<Box<[u16]>> = if text.is_null() {
        None
    } else {
        Some(read_u16_aligned(text, length).into_boxed_slice())
    };
    let (ptr, len) = match &pinned {
        Some(buf) => (buf.as_ptr(), buf.len() as i32),
        None => (std::ptr::null(), 0),
    };
    f(bidi, ptr, len, para_level, embedding_levels, &mut err);
    if !bidi.is_null() {
        let old = {
            let mut map = ubidi_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(buf) = pinned {
                map.insert(bidi as usize, buf)
            } else {
                map.remove(&(bidi as usize))
            }
        };
        drop(old);
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ubidi_getDirection(bidi: *const c_void) -> i32 {
    icu_sym!("ubidi_getDirection", unsafe extern "C" fn(*const c_void) -> i32)
        .map_or(0, |f| f(bidi))
}

pub unsafe extern "win64" fn ubidi_getBaseDirection(text: *const u16, length: i32) -> i32 {
    let aligned = read_u16_aligned(text, length);
    icu_sym!(
        "ubidi_getBaseDirection",
        unsafe extern "C" fn(*const u16, i32) -> i32
    )
    .map_or(3, |f| f(aligned.as_ptr(), aligned.len() as i32))
}

pub unsafe extern "win64" fn ubidi_countRuns(bidi: *mut c_void, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let Some(f) = icu_sym!(
        "ubidi_countRuns",
        unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let r = f(bidi, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn ubidi_getVisualRun(
    bidi: *mut c_void,
    run_index: i32,
    p_logical_start: *mut i32,
    p_length: *mut i32,
) -> i32 {
    let Some(f) = icu_sym!(
        "ubidi_getVisualRun",
        unsafe extern "C" fn(*mut c_void, i32, *mut i32, *mut i32) -> i32
    ) else {
        return 0;
    };
    let mut start = 0i32;
    let mut len = 0i32;
    let dir = f(bidi, run_index, &mut start, &mut len);
    if !p_logical_start.is_null() {
        std::ptr::write_unaligned(p_logical_start, start);
    }
    if !p_length.is_null() {
        std::ptr::write_unaligned(p_length, len);
    }
    dir
}

pub unsafe extern "win64" fn uenum_close(en: *mut c_void) {
    if en.is_null() {
        return;
    }
    if let Some(f) = icu_sym!("uenum_close", unsafe extern "C" fn(*mut c_void)) {
        f(en);
    }
}

pub unsafe extern "win64" fn uenum_count(en: *mut c_void, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "uenum_count",
        unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let r = f(en, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn uenum_next(
    en: *mut c_void,
    result_len: *mut i32,
    status: *mut i32,
) -> *const c_char {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null();
    }
    let Some(f) = icu_sym!(
        "uenum_next",
        unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const c_char
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let mut len = 0i32;
    let r = f(
        en,
        if result_len.is_null() { std::ptr::null_mut() } else { &mut len },
        &mut err,
    );
    if !result_len.is_null() {
        std::ptr::write_unaligned(result_len, len);
    }
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn uenum_unext(
    en: *mut c_void,
    result_len: *mut i32,
    status: *mut i32,
) -> *const u16 {
    let mut err = read_err(status);
    if u_failure(err) {
        return std::ptr::null();
    }
    let Some(f) = icu_sym!(
        "uenum_unext",
        unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const u16
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let mut len = 0i32;
    let r = f(
        en,
        if result_len.is_null() { std::ptr::null_mut() } else { &mut len },
        &mut err,
    );
    if !result_len.is_null() {
        std::ptr::write_unaligned(result_len, len);
    }
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn uenum_reset(en: *mut c_void, status: *mut i32) {
    let mut err = read_err(status);
    if u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!("uenum_reset", unsafe extern "C" fn(*mut c_void, *mut i32)) {
        f(en, &mut err);
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn uscript_getScript(codepoint: i32, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "uscript_getScript",
        unsafe extern "C" fn(i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let r = f(codepoint, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn uscript_getName(script_code: i32) -> *const c_char {
    icu_sym!(
        "uscript_getName",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(script_code))
}

pub unsafe extern "win64" fn uscript_getShortName(script_code: i32) -> *const c_char {
    icu_sym!(
        "uscript_getShortName",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(script_code))
}

pub unsafe extern "win64" fn uscript_isRightToLeft(script_code: i32) -> i8 {
    icu_sym!("uscript_isRightToLeft", unsafe extern "C" fn(i32) -> i8)
        .map_or(0, |f| f(script_code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ffi::CStr;

    #[test]
    fn icu_case_utf8_and_char_props() {
        unsafe {
            let src = to_wide_z("Straße abc");
            let mut dst = [0u16; 32];
            let mut err = U_ZERO_ERROR;
            let n = u_strToUpper(
                dst.as_mut_ptr(),
                dst.len() as i32,
                src.as_ptr(),
                -1,
                b"de_DE\0".as_ptr() as *const c_char,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&dst[..n as usize]), "STRASSE ABC");

            let mut low = [0u16; 32];
            let n2 = u_strToLower(
                low.as_mut_ptr(),
                low.len() as i32,
                dst.as_ptr(),
                n,
                b"en_US\0".as_ptr() as *const c_char,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&low[..n2 as usize]), "strasse abc");

            // UTF-16 <-> UTF-8 roundtrip including emoji surrogate pair
            let wide = to_wide_z("Hello 🌍!");
            let mut utf8 = [0u8; 32];
            let mut utf8_len = 0i32;
            u_strToUTF8(
                utf8.as_mut_ptr() as *mut c_char,
                utf8.len() as i32,
                &mut utf8_len,
                wide.as_ptr(),
                -1,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(std::str::from_utf8(&utf8[..utf8_len as usize]).unwrap(), "Hello 🌍!");

            let mut back = [0u16; 32];
            let mut back_len = 0i32;
            u_strFromUTF8(
                back.as_mut_ptr(),
                back.len() as i32,
                &mut back_len,
                utf8.as_ptr() as *const c_char,
                utf8_len,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&back[..back_len as usize]), "Hello 🌍!");

            // Character classification & numeric value bridge
            assert_eq!(u_isalpha('A' as i32), 1);
            assert_eq!(u_isdigit('7' as i32), 1);
            assert_eq!(u_isspace(' ' as i32), 1);
            assert_eq!(u_tolower('Z' as i32), 'z' as i32);
            assert_eq!(u_toupper('a' as i32), 'A' as i32);
            assert!((u_get_numeric_value_impl('9' as i32) - 9.0).abs() < 1e-12);
            assert_eq!(CStr::from_ptr(u_errorName(U_ZERO_ERROR)).to_str().unwrap(), "U_ZERO_ERROR");
        }
    }

    #[test]
    fn icu_locale_converter_collator_norm_break_format_idna() {
        unsafe {
            let mut err = U_ZERO_ERROR;

            // Locale parsing
            let mut lang = [0u8; 16];
            let mut country = [0u8; 16];
            let l_n = uloc_getLanguage(
                b"en-US\0".as_ptr() as *const c_char,
                lang.as_mut_ptr() as *mut c_char,
                16,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(&lang[..l_n as usize], b"en");
            let c_n = uloc_getCountry(
                b"en-US\0".as_ptr() as *const c_char,
                country.as_mut_ptr() as *mut c_char,
                16,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(&country[..c_n as usize], b"US");

            // Converter
            let cnv = ucnv_open(b"UTF-8\0".as_ptr() as *const c_char, &mut err);
            assert_eq!(err, U_ZERO_ERROR);
            assert!(!cnv.is_null());
            let mut u16_buf = [0u16; 16];
            let n = ucnv_toUChars(
                cnv,
                u16_buf.as_mut_ptr(),
                16,
                b"caf\xC3\xA9".as_ptr() as *const c_char,
                5,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&u16_buf[..n as usize]), "café");
            ucnv_close(cnv);

            // Collator (en_US inherits root collation, returning U_USING_DEFAULT_WARNING <= 0)
            let coll = ucol_open(b"en_US\0".as_ptr() as *const c_char, &mut err);
            assert!(!u_failure(err), "ucol_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!coll.is_null());
            let a = to_wide_z("apple");
            let b = to_wide_z("banana");
            assert!(ucol_strcoll(coll, a.as_ptr(), -1, b.as_ptr(), -1) < 0);
            ucol_close(coll);

            // Normalization NFC (e + U+0301 -> U+00E9)
            let nfc = unorm2_getNFCInstance(&mut err);
            assert!(!u_failure(err), "unorm2_getNFCInstance failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!nfc.is_null());
            let decomposed: [u16; 2] = [0x0065, 0x0301];
            let mut composed = [0u16; 8];
            let nc = unorm2_normalize(
                nfc,
                decomposed.as_ptr(),
                2,
                composed.as_mut_ptr(),
                8,
                &mut err,
            );
            assert!(!u_failure(err), "unorm2_normalize failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(nc, 1);
            assert_eq!(composed[0], 0x00E9);

            // Break iterator (word)
            let sample = to_wide_z("hello world");
            let bi = ubrk_open(
                1, // UBRK_WORD
                b"en_US\0".as_ptr() as *const c_char,
                sample.as_ptr(),
                (sample.len() - 1) as i32,
                &mut err,
            );
            assert!(!u_failure(err), "ubrk_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!bi.is_null());
            assert_eq!(ubrk_first(bi), 0);
            assert_eq!(ubrk_next(bi), 5);
            ubrk_close(bi);

            // Number formatter + f64 bridge
            let num = unum_open(
                1, // UNUM_DECIMAL
                std::ptr::null(),
                0,
                b"en_US\0".as_ptr() as *const c_char,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!num.is_null());
            let mut fbuf = [0u16; 32];
            let fn_len = unum_format_double_impl(
                num,
                1234.5,
                fbuf.as_mut_ptr(),
                32,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_formatDouble failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(String::from_utf16_lossy(&fbuf[..fn_len as usize]), "1,234.5");
            let parsed = unum_parse_double_impl(
                num,
                fbuf.as_ptr(),
                fn_len,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_parseDouble failed with {err}");
            err = U_ZERO_ERROR;
            assert!((parsed - 1234.5).abs() < 1e-9);
            unum_close(num);

            // Calendar + Date format
            assert!(ucal_get_now_impl() > 1_000_000_000_000.0);
            let cal = ucal_open(
                std::ptr::null(),
                0,
                b"en_US\0".as_ptr() as *const c_char,
                1, // UCAL_GREGORIAN
                &mut err,
            );
            assert!(!u_failure(err), "ucal_open failed with {err}");
            err = U_ZERO_ERROR;
            ucal_setDateTime(cal, 2025, 0, 15, 12, 30, 0, &mut err);
            assert!(!u_failure(err), "ucal_setDateTime failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(ucal_get(cal, 1, &mut err), 2025); // UCAL_YEAR
            assert!(!u_failure(err), "ucal_get failed with {err}");
            err = U_ZERO_ERROR;
            ucal_close(cal);

            // IDNA UTS #46
            let idna = uidna_openUTS46(0, &mut err);
            assert!(!u_failure(err), "uidna_openUTS46 failed with {err}");
            err = U_ZERO_ERROR;
            let mut info = UIDNAInfo {
                size: std::mem::size_of::<UIDNAInfo>() as i16,
                ..Default::default()
            };
            let mut ascii_dom = [0u8; 64];
            let dn = uidna_nameToASCII_UTF8(
                idna,
                "münchen.de".as_ptr() as *const c_char,
                "münchen.de".len() as i32,
                ascii_dom.as_mut_ptr() as *mut c_char,
                64,
                &mut info,
                &mut err,
            );
            assert!(!u_failure(err), "uidna_nameToASCII_UTF8 failed with {err}");
            assert_eq!(&ascii_dom[..dn as usize], b"xn--mnchen-3ya.de");
            uidna_close(idna);
        }
    }

    #[test]
    fn exports_present_in_icu_table() {
        for sym in [
            "u_strToUpper",
            "u_strToLower",
            "u_strFoldCase",
            "u_strToUTF8",
            "u_strFromUTF8",
            "u_strlen",
            "u_strcpy",
            "u_strcmp",
            "u_strcasecmp",
            "u_isalpha",
            "u_isdigit",
            "u_isspace",
            "u_islower",
            "u_isupper",
            "u_tolower",
            "u_toupper",
            "u_charType",
            "u_errorName",
            "u_getVersion",
            "u_getNumericValue",
            "uloc_getDefault",
            "uloc_getName",
            "uloc_getLanguage",
            "uloc_getCountry",
            "uloc_canonicalize",
            "ucnv_open",
            "ucnv_close",
            "ucnv_toUChars",
            "ucnv_fromUChars",
            "ucnv_getDefaultName",
            "ucol_open",
            "ucol_close",
            "ucol_strcoll",
            "unorm2_getNFCInstance",
            "unorm2_getNFDInstance",
            "unorm2_normalize",
            "ubrk_open",
            "ubrk_close",
            "ubrk_first",
            "ubrk_next",
            "udat_open",
            "udat_format",
            "udat_parse",
            "unum_open",
            "unum_formatDouble",
            "unum_parseDouble",
            "ucal_open",
            "ucal_getNow",
            "ucal_getMillis",
            "ucal_setMillis",
            "uidna_openUTS46",
            "uidna_nameToASCII",
        ] {
            assert!(
                crate::lookup("icu.dll", sym).is_some(),
                "missing icu.dll!{sym}"
            );
        }
    }

    #[test]
    fn ubidi_set_para_pins_text_until_next_call_and_close() {
        unsafe {
            let bidi = ubidi_open();
            assert!(!bidi.is_null());

            // Mixed LTR ("abc ") + RTL Hebrew ("\u{05D0}\u{05D1}\u{05D2}")
            let mut guest_buf = to_wide_z("abc \u{05D0}\u{05D1}\u{05D2}");
            let mut err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                guest_buf.as_ptr(),
                (guest_buf.len() - 1) as i32,
                0xFE, // UBIDI_DEFAULT_LTR
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "ubidi_setPara failed with {err}");
            // Overwrite guest buffer to confirm UBiDi reads the pinned copy, not guest stack memory.
            guest_buf.fill(0);
            assert!(
                ubidi_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&(bidi as usize))
            );
            let dir = ubidi_getDirection(bidi);
            assert_eq!(dir, 2); // UBIDI_MIXED
            let runs = ubidi_countRuns(bidi, &mut err);
            assert!(!u_failure(err));
            assert_eq!(runs, 2);

            // Replace paragraph with pure LTR text
            let ltr = to_wide_z("hello");
            err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                ltr.as_ptr(),
                (ltr.len() - 1) as i32,
                0xFE,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err));
            assert_eq!(ubidi_getDirection(bidi), 0); // UBIDI_LTR

            // Null text passes null through safely and releases the pinned buffer
            err = U_ZERO_ERROR;
            ubidi_setPara(bidi, std::ptr::null(), 0, 0, std::ptr::null_mut(), &mut err);
            assert!(
                !ubidi_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&(bidi as usize))
            );

            // Re-pin and verify ubidi_close releases registry entry
            err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                ltr.as_ptr(),
                (ltr.len() - 1) as i32,
                0,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err));
            assert!(
                ubidi_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&(bidi as usize))
            );
            ubidi_close(bidi);
            assert!(
                !ubidi_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&(bidi as usize))
            );
        }
    }
}
