// Ported from Wine 11.23 dlls/icu/ and include/icu.h (LGPL-2.1-or-later)
// Text API expansion follows Wine 12.0-rc2 dlls/icu/icu.spec (Wine project
// authors, LGPL-2.1-or-later) and include/icu.h (Copyright © 2016-2025
// Unicode, Inc., Unicode-3.0). The text algorithms below are native Rust.
//! `icu.dll`: Windows 10+ ICU C API (`u_*`, `uloc_*`, `ucnv_*`, `ucol_*`,
//! `unorm2_*`, `ubrk_*`, `udat_*`, `unum_*`, `ucal_*`, `uidna_*`, `ubidi_*`,
//! `uenum_*`, `uscript_*`, `uset_*`, `ucpmap_*`, `uiter_*`, `utf8_*`).
//!
//! Rust implements the core text codecs, iterator providers, bidirectional
//! index maps and Unicode set algebra. Unicode tables, normalization and set
//! pattern parsing use typed adapters to Apple's existing `libicucore` loader.
//! Their results follow the installed Unicode data version. Guest text may be
//! unaligned. Break iterators pin owned UTF-16 buffers for their lifetime.
//! Exports taking or returning `f64` use `crate::win64_bridge!` + `EXTRA_EXPORTS`.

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
pub const U_NO_WRITE_PERMISSION: i32 = 30;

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
    let Ok(a_len) = checked_terminated_len(s1, n as usize) else { return 0 };
    let Ok(b_len) = checked_terminated_len(s2, n as usize) else { return 0 };
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, a_len as i32, s2, b_len as i32, options, &mut err)
}

// ICU strings may contain isolated surrogates. They are searchable code points
// in their own right, unlike a high/low pair, whose halves never match separately.
#[inline]
fn is_lead(u: u16) -> bool {
    (0xd800..=0xdbff).contains(&u)
}

#[inline]
fn is_trail(u: u16) -> bool {
    (0xdc00..=0xdfff).contains(&u)
}

#[inline]
fn join_surrogates(lead: u16, trail: u16) -> i32 {
    0x10000 + (((lead as i32) - 0xd800) << 10) + ((trail as i32) - 0xdc00)
}

// The caller ensures i < limit. For terminated text limit is usize::MAX,
// so the lookahead only happens when the current unit is non-NUL.
#[inline]
unsafe fn utf16_point(s: *const u16, i: usize, limit: usize) -> (i32, usize) {
    let first = s.add(i).read_unaligned();
    if is_lead(first) && i + 1 < limit {
        let second = s.add(i + 1).read_unaligned();
        if is_trail(second) {
            return (join_surrogates(first, second), 2);
        }
    }
    (first as i32, 1)
}

#[inline]
unsafe fn paired_unit(s: *const u16, i: usize, limit: usize, u: u16) -> bool {
    (is_lead(u) && i + 1 < limit && is_trail(s.add(i + 1).read_unaligned()))
        || (is_trail(u) && i != 0 && is_lead(s.add(i - 1).read_unaligned()))
}

unsafe fn compare_units(
    a: *const u16,
    len_a: usize,
    b: *const u16,
    len_b: usize,
    stop_at_nul: bool,
    code_point_order: bool,
) -> i32 {
    let len_a = if a.is_null() { 0 } else { len_a };
    let len_b = if b.is_null() { 0 } else { len_b };
    for i in 0..len_a.min(len_b) {
        let x = a.add(i).read_unaligned();
        let y = b.add(i).read_unaligned();
        if x != y {
            // Move unpaired surrogates and the high BMP before paired units.
            // This keeps the ordinary code-unit difference on the fast path.
            let mut diff = x as i32 - y as i32;
            if code_point_order && x >= 0xd800 && y >= 0xd800 {
                if !paired_unit(a, i, len_a, x) {
                    diff -= 0x2800;
                }
                if !paired_unit(b, i, len_b, y) {
                    diff += 0x2800;
                }
            }
            return diff;
        }
        if stop_at_nul && x == 0 {
            return 0;
        }
    }
    len_a.cmp(&len_b) as i32
}

pub unsafe extern "win64" fn u_strcmpCodePointOrder(s1: *const u16, s2: *const u16) -> i32 {
    compare_units(s1, usize::MAX, s2, usize::MAX, true, true)
}

pub unsafe extern "win64" fn u_strncmpCodePointOrder(
    s1: *const u16,
    s2: *const u16,
    n: i32,
) -> i32 {
    let limit = if n < 0 { usize::MAX } else { n as usize };
    compare_units(s1, limit, s2, limit, true, true)
}

pub unsafe extern "win64" fn u_strCompare(
    s1: *const u16,
    len1: i32,
    s2: *const u16,
    len2: i32,
    code_point_order: i8,
) -> i32 {
    if len1 < 0 && len2 < 0 {
        return compare_units(s1, usize::MAX, s2, usize::MAX, true, code_point_order != 0);
    }
    let len1 = if len1 < 0 { u_strlen(s1) } else { len1 };
    let len2 = if len2 < 0 { u_strlen(s2) } else { len2 };
    compare_units(
        s1,
        len1 as usize,
        s2,
        len2 as usize,
        false,
        code_point_order != 0,
    )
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
    let (a, b) = match (checked_wide_input(s1, len1), checked_wide_input(s2, len2)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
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

unsafe fn find_point(s: *const u16, limit: usize, c: i32, last: bool) -> *mut u16 {
    let mut found = std::ptr::null_mut();
    if s.is_null() || !(0..=0x10ffff).contains(&c) {
        return found;
    }
    let mut i = 0;
    while i < limit {
        let (cp, width) = utf16_point(s, i, limit);
        if cp == c {
            found = s.add(i).cast_mut();
            if !last {
                break;
            }
        }
        if limit == usize::MAX && cp == 0 {
            break;
        }
        i += width;
    }
    found
}

pub unsafe extern "win64" fn u_strchr(s: *const u16, c: u16) -> *mut u16 {
    u_strchr32(s, c as i32)
}

pub unsafe extern "win64" fn u_strrchr(s: *const u16, c: u16) -> *mut u16 {
    u_strrchr32(s, c as i32)
}

pub unsafe extern "win64" fn u_strchr32(s: *const u16, c: i32) -> *mut u16 {
    find_point(s, usize::MAX, c, false)
}

pub unsafe extern "win64" fn u_strrchr32(s: *const u16, c: i32) -> *mut u16 {
    find_point(s, usize::MAX, c, true)
}

// Match the delimiter set by code point, but report offsets in UTF-16 units.
unsafe fn span_units(s: *const u16, set: *const u16, include: bool) -> usize {
    let mut i = 0;
    if !s.is_null() && !set.is_null() {
        loop {
            let (cp, width) = utf16_point(s, i, usize::MAX);
            if cp == 0 || u_strchr32(set, cp).is_null() == include {
                break;
            }
            i += width;
        }
    }
    i
}

pub unsafe extern "win64" fn u_strspn(s: *const u16, set: *const u16) -> i32 {
    span_units(s, set, true) as i32
}

pub unsafe extern "win64" fn u_strcspn(s: *const u16, set: *const u16) -> i32 {
    span_units(s, set, false) as i32
}

pub unsafe extern "win64" fn u_strpbrk(s: *const u16, set: *const u16) -> *mut u16 {
    if s.is_null() || set.is_null() {
        return std::ptr::null_mut();
    }
    let p = s.add(span_units(s, set, false));
    if p.read_unaligned() == 0 {
        std::ptr::null_mut()
    } else {
        p.cast_mut()
    }
}

pub unsafe extern "win64" fn u_strtok_r(
    src: *mut u16,
    delim: *const u16,
    save_state: *mut *mut u16,
) -> *mut u16 {
    if save_state.is_null() || delim.is_null() {
        return std::ptr::null_mut();
    }
    let src = if src.is_null() {
        save_state.read_unaligned()
    } else {
        src
    };
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let token = src.add(span_units(src, delim, true));
    if token.read_unaligned() == 0 {
        save_state.write_unaligned(std::ptr::null_mut());
        return std::ptr::null_mut();
    }
    let end = u_strpbrk(token, delim);
    if end.is_null() {
        save_state.write_unaligned(std::ptr::null_mut());
    } else {
        // ICU overwrites one UChar and resumes immediately after it, even
        // when the matched delimiter is a supplementary character.
        end.write_unaligned(0);
        save_state.write_unaligned(end.add(1));
    }
    token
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

unsafe fn find_substring(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
    last: bool,
) -> *mut u16 {
    if s.is_null() || sub.is_null() || len < -1 || sub_len < -1 {
        return std::ptr::null_mut();
    }
    let m = if sub_len == -1 {
        u_strlen(sub)
    } else {
        sub_len
    } as usize;
    if m == 0 {
        return s.cast_mut();
    }
    if m == 1 {
        let limit = if len == -1 { usize::MAX } else { len as usize };
        return find_point(s, limit, sub.read_unaligned() as i32, last);
    }
    let n = if len == -1 { u_strlen(s) } else { len } as usize;
    if m > n {
        return std::ptr::null_mut();
    }
    let first = sub.read_unaligned();
    let check_start = is_trail(first);
    let check_end = is_lead(sub.add(m - 1).read_unaligned());
    let mut candidates = 0..=n - m;
    let matches = |&i: &usize| {
        s.add(i).read_unaligned() == first
            && !(check_start && i != 0 && is_lead(s.add(i - 1).read_unaligned()))
            && !(check_end && i + m < n && is_trail(s.add(i + m).read_unaligned()))
            && u_memcmp(s.add(i), sub, m as i32) == 0
    };
    let pos = if last {
        candidates.rfind(matches)
    } else {
        candidates.find(matches)
    };
    pos.map_or(std::ptr::null_mut(), |i| s.add(i).cast_mut())
}

pub unsafe extern "win64" fn u_strFindFirst(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    find_substring(s, len, sub, sub_len, false)
}

pub unsafe extern "win64" fn u_strFindLast(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    find_substring(s, len, sub, sub_len, true)
}

unsafe fn count_points(s: *const u16, len: i32, threshold: i32) -> i32 {
    if s.is_null() || len < -1 {
        return 0;
    }
    let limit = if len == -1 { usize::MAX } else { len as usize };
    let mut i = 0;
    let mut count = 0;
    while i < limit && count < threshold {
        let (cp, width) = utf16_point(s, i, limit);
        if len == -1 && cp == 0 {
            break;
        }
        count += 1;
        i += width;
    }
    count
}

pub unsafe extern "win64" fn u_countChar32(s: *const u16, len: i32) -> i32 {
    count_points(s, len, i32::MAX)
}

pub unsafe extern "win64" fn u_strHasMoreChar32Than(s: *const u16, len: i32, number: i32) -> i8 {
    if number < 0 {
        return 1;
    }
    if s.is_null() || len < -1 || (len >= 0 && len <= number) {
        return 0;
    }
    // Every code point occupies at most two UChars.
    if len > number.saturating_mul(2) {
        return 1;
    }
    (count_points(s, len, number.saturating_add(1)) > number) as i8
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
    let n = count.max(0) as usize;
    compare_units(s1, n, s2, n, false, true)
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
    u_memchr32(s, c as i32, count)
}

pub unsafe extern "win64" fn u_memrchr(s: *const u16, c: u16, count: i32) -> *mut u16 {
    u_memrchr32(s, c as i32, count)
}

pub unsafe extern "win64" fn u_memchr32(s: *const u16, c: i32, count: i32) -> *mut u16 {
    find_point(s, count.max(0) as usize, c, false)
}

pub unsafe extern "win64" fn u_memrchr32(s: *const u16, c: i32, count: i32) -> *mut u16 {
    find_point(s, count.max(0) as usize, c, true)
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

// Streaming transcoding. Count the whole result even when the destination is
// short, without allocating based on an untrusted length or clipping the input.
struct Transcode<T> {
    dest: *mut T,
    capacity: usize,
    needed: usize,
    subchar: i32,
    substitutions: usize,
}

impl<T: Copy> Transcode<T> {
    unsafe fn push(&mut self, unit: T) {
        if self.needed < self.capacity {
            self.dest.add(self.needed).write_unaligned(unit);
        }
        self.needed += 1;
    }

    fn substitute(&mut self) -> Result<i32, i32> {
        if self.subchar < 0 {
            return Err(U_INVALID_CHAR_FOUND);
        }
        self.substitutions += 1;
        Ok(self.subchar)
    }
}

impl Transcode<u16> {
    unsafe fn push_point(&mut self, cp: i32) {
        if cp > 0xffff {
            self.push((0xd7c0 + (cp >> 10)) as u16);
            self.push(0xdc00 | (cp as u16 & 0x3ff));
        } else {
            self.push(cp as u16);
        }
    }
}

unsafe fn transcode<T: Copy + Default, S: Copy + Default + PartialEq>(
    dest: *mut T,
    cap: i32,
    out_len: *mut i32,
    src: *const S,
    src_len: i32,
    subchar: i32,
    num_subs: *mut i32,
    status: *mut i32,
    convert: impl FnOnce(&mut Transcode<T>, usize) -> Result<(), i32>,
) -> *mut T {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    if cap < 0
        || !text_span(dest, cap as usize, true)
        || (!out_len.is_null() && !text_span(out_len, 1, true))
        || (!num_subs.is_null() && !text_span(num_subs, 1, true))
        || src_len < -1
        || (src.is_null() && src_len != 0)
        || subchar > 0x10ffff
        || (0xd800..=0xdfff).contains(&subchar)
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null_mut();
    }
    let limit = match checked_text_len(src, src_len) {
        Ok(n) => n,
        Err(code) => {
            write_err(status, code);
            return std::ptr::null_mut();
        }
    };
    if !num_subs.is_null() {
        num_subs.write_unaligned(0);
    }
    let mut output = Transcode {
        dest,
        capacity: cap as usize,
        needed: 0,
        subchar,
        substitutions: 0,
    };
    if let Err(code) = convert(&mut output, limit) {
        write_err(status, code);
        return std::ptr::null_mut();
    }
    let Ok(needed) = i32::try_from(output.needed) else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return std::ptr::null_mut();
    };
    if !out_len.is_null() {
        out_len.write_unaligned(needed);
    }
    if !num_subs.is_null() {
        num_subs.write_unaligned(output.substitutions as i32);
    }
    if needed > cap {
        err = U_BUFFER_OVERFLOW_ERROR;
    } else if needed == cap {
        err = U_STRING_NOT_TERMINATED_WARNING;
    } else {
        dest.add(output.needed).write_unaligned(T::default());
        if err == U_STRING_NOT_TERMINATED_WARNING {
            err = U_ZERO_ERROR;
        }
    }
    write_err(status, err);
    dest
}

// The caller handles ASCII. This also encodes individual surrogate code units
// and NUL in the two- and three-byte forms used by Java's modified UTF-8.
fn encode_multibyte(cp: i32, buf: &mut [u8; 4]) -> usize {
    let width = if cp <= 0x7ff {
        2
    } else if cp <= 0xffff {
        3
    } else {
        4
    };
    let mut value = cp;
    for i in (1..width).rev() {
        buf[i] = 0x80 | (value as u8 & 0x3f);
        value >>= 6;
    }
    buf[0] = [0, 0, 0xc0, 0xe0, 0xf0][width] | value as u8;
    width
}

// Return the code point (or -1) and the number of bytes in the maximal
// well-formed prefix including the lead. A bad continuation is never consumed.
unsafe fn decode_utf8_tail(
    lead: u8,
    tail: *const u8,
    available: usize,
    allow_surrogates: bool,
) -> (i32, usize) {
    let (mut value, width) = match lead {
        0xc2..=0xdf => (lead & 0x1f, 2),
        0xe0..=0xef => (lead & 0x0f, 3),
        0xf0..=0xf4 => (lead & 7, 4),
        _ => return (-1, 1),
    };
    let mut cp = value as i32;
    for i in 0..width - 1 {
        if i >= available {
            return (-1, i + 1);
        }
        value = tail.add(i).read_unaligned();
        if !(0x80..=0xbf).contains(&value)
            || (i == 0
                && ((lead == 0xe0 && value < 0xa0)
                    || (lead == 0xed && value >= 0xa0 && !allow_surrogates)
                    || (lead == 0xf0 && value < 0x90)
                    || (lead == 0xf4 && value >= 0x90)))
        {
            return (-1, i + 1);
        }
        cp = (cp << 6) | (value & 0x3f) as i32;
    }
    (cp, width)
}

unsafe fn decode_java_tail(lead: u8, tail: *const u8, available: usize) -> (i32, usize) {
    // DataInput.readUTF accepts structurally complete two- and three-byte
    // sequences including overlong forms and encoded UTF-16 surrogates.
    if (0xc0..=0xef).contains(&lead) && available != 0 {
        let b1 = tail.read_unaligned();
        if (0x80..=0xbf).contains(&b1) {
            if lead <= 0xdf {
                return ((((lead & 31) as i32) << 6) | (b1 & 63) as i32, 2);
            }
            if available > 1 {
                let b2 = tail.add(1).read_unaligned();
                if (0x80..=0xbf).contains(&b2) {
                    let cp =
                        (((lead & 15) as i32) << 12) | (((b1 & 63) as i32) << 6) | (b2 & 63) as i32;
                    return (cp, 3);
                }
            }
        }
    }
    // An otherwise valid four-byte sequence is one illegal Java sequence.
    let (_, width) = decode_utf8_tail(lead, tail, available, false);
    (-1, width)
}

unsafe fn encode_utf8_string(
    output: &mut Transcode<c_char>,
    src: *const u16,
    limit: usize,
    java: bool,
) -> Result<(), i32> {
    let mut i = 0;
    while i < limit {
        let (mut cp, width) = if java {
            (src.add(i).read_unaligned() as i32, 1)
        } else {
            utf16_point(src, i, limit)
        };
        i += width;
        if !java && (0xd800..=0xdfff).contains(&cp) {
            cp = output.substitute()?;
        }
        if cp < 0x80 && !(java && cp == 0) {
            output.push(cp as c_char);
        } else {
            let mut bytes = [0; 4];
            let n = encode_multibyte(cp, &mut bytes);
            if output.needed + n <= output.capacity {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    output.dest.add(output.needed).cast::<u8>(),
                    n,
                );
            }
            output.needed += n;
        }
    }
    Ok(())
}

unsafe fn decode_utf8_string(
    output: &mut Transcode<u16>,
    src: *const u8,
    limit: usize,
    java: bool,
) -> Result<(), i32> {
    let mut i = 0;
    while i < limit {
        let lead = src.add(i).read_unaligned();
        if lead < 0x80 {
            output.push(lead as u16);
            i += 1;
            continue;
        }
        let tail = src.add(i + 1);
        let remaining = limit - i - 1;
        let (cp, width) = if java {
            decode_java_tail(lead, tail, remaining)
        } else {
            decode_utf8_tail(lead, tail, remaining, false)
        };
        i += width;
        if cp < 0 {
            let replacement = output.substitute()?;
            if java && output.needed >= output.capacity {
                // The Java converter counts one UChar per remaining illegal
                // sequence in its preflight pass, even for a non-BMP subchar.
                output.needed += 1;
            } else {
                output.push_point(replacement);
            }
        } else {
            output.push_point(cp);
        }
    }
    Ok(())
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
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| encode_utf8_string(out, src, limit, false),
    )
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

pub unsafe extern "win64" fn u_strToJavaModifiedUTF8(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut c_char {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
        |out, limit| encode_utf8_string(out, src, limit, true),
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
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| decode_utf8_string(out, src.cast(), limit, false),
    )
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

pub unsafe extern "win64" fn u_strFromJavaModifiedUTF8WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| decode_utf8_string(out, src.cast(), limit, true),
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
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
        |out, limit| {
            // Counted lenient input requires one available UChar per byte.
            if src_len > dest_cap {
                if !p_dest_len.is_null() {
                    p_dest_len.write_unaligned(src_len);
                }
                return Err(U_BUFFER_OVERFLOW_ERROR);
            }
            let src = src.cast::<u8>();
            let mut i = 0;
            while i < limit {
                let lead = src.add(i).read_unaligned();
                i += 1;
                // Deliberately skip shortest-form, continuation and scalar
                // validation here only. Truncated sequences still stop safely.
                let (mut cp, width) = match lead {
                    0..=0xbf => (lead as i32, 1),
                    0xc0..=0xdf => ((lead - 0xc0) as i32, 2),
                    0xe0..=0xef => ((lead - 0xe0) as i32, 3),
                    _ => ((lead - 0xf0) as i32, 4),
                };
                for _ in 1..width {
                    if i == limit {
                        out.push(0xfffd);
                        return Ok(());
                    }
                    cp = (cp << 6) + src.add(i).read_unaligned() as i32 - 0x80;
                    i += 1;
                }
                if width == 4 {
                    out.push((0xd7c0 + (cp >> 10)) as u16);
                    out.push(0xdc00 | (cp as u16 & 0x3ff));
                } else {
                    out.push(cp as u16);
                }
            }
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn u_strToUTF32WithSub(
    dest: *mut i32,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut i32 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| {
            let mut i = 0;
            while i < limit {
                let (mut cp, width) = utf16_point(src, i, limit);
                if (0xd800..=0xdfff).contains(&cp) {
                    cp = out.substitute()?;
                }
                out.push(cp);
                i += width;
            }
            Ok(())
        },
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
    u_strToUTF32WithSub(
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

pub unsafe extern "win64" fn u_strFromUTF32WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const i32,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| {
            let mut skipped = 0;
            for i in 0..limit {
                let mut cp = src.add(i).read_unaligned();
                if char::from_u32(cp as u32).is_none() {
                    cp = out.substitute()?;
                }
                // ICU's UTF-32 converter commits pairs atomically. If there is
                // one slot left, a later BMP character can still fill it.
                if cp > 0xffff && out.needed + 1 == out.capacity {
                    skipped += 2;
                } else {
                    out.push_point(cp);
                }
            }
            out.needed += skipped;
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn u_strFromUTF32(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const i32,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strFromUTF32WithSub(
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

// Property aliases and integer maps. The names and value domains are data
// from the same Unicode version that supplies u_getIntPropertyValue.
fn property_limits(which: i32) -> (i32, i32) {
    if (0..=64).contains(&which) {
        // The binary selectors through Extended_Pictographic in Wine's
        // UProperty are all boolean. Newer selectors depend on host data.
        return (0, 1);
    }
    if !(0..0x2000).contains(&which) {
        return (0, -1);
    }
    let Some(maximum) = icu_sym!("u_getIntPropertyMaxValue", unsafe extern "C" fn(i32) -> i32)
    else {
        return (0, -1);
    };
    let Some(minimum) = icu_sym!("u_getIntPropertyMinValue", unsafe extern "C" fn(i32) -> i32)
    else {
        return (0, -1);
    };
    unsafe { (minimum(which), maximum(which)) }
}

pub unsafe extern "win64" fn u_getIntPropertyMinValue(which: i32) -> i32 {
    property_limits(which).0
}

pub unsafe extern "win64" fn u_getIntPropertyMaxValue(which: i32) -> i32 {
    property_limits(which).1
}

// UAX #44 loose matching ignores ASCII whitespace, hyphen, underscore and
// case. Keep invariant bytes separate from the guest's active ANSI code page.
unsafe fn property_alias(src: *const c_char) -> Option<Vec<u8>> {
    if checked_text_len(src, -1).is_err() {
        return None;
    }
    let mut alias = Vec::new();
    let mut s = src.cast::<u8>();
    loop {
        let b = s.read_unaligned();
        s = s.add(1);
        match b {
            0 if alias.is_empty() => return None,
            0 => {
                alias.try_reserve(1).ok()?;
                alias.push(0);
                return Some(alias);
            }
            b' ' | b'\t'..=b'\r' | b'-' | b'_' => continue,
            0x80..=0xff => return None,
            _ => {
                alias.try_reserve(1).ok()?;
                alias.push(b.to_ascii_lowercase());
            }
        }
    }
}

pub unsafe extern "win64" fn u_getPropertyEnum(alias: *const c_char) -> i32 {
    let Some(alias) = property_alias(alias) else {
        return -1;
    };
    let Some(lookup) = icu_sym!(
        "u_getPropertyEnum",
        unsafe extern "C" fn(*const c_char) -> i32
    ) else {
        return -1;
    };
    lookup(alias.as_ptr().cast())
}

pub unsafe extern "win64" fn u_getPropertyValueEnum(which: i32, alias: *const c_char) -> i32 {
    if which < 0 {
        return -1;
    }
    let Some(alias) = property_alias(alias) else {
        return -1;
    };
    let Some(lookup) = icu_sym!(
        "u_getPropertyValueEnum",
        unsafe extern "C" fn(i32, *const c_char) -> i32
    ) else {
        return -1;
    };
    lookup(which, alias.as_ptr().cast())
}

// These invariant names are static ICU data, with the lifetime of the
// process-wide library. Higher name choices can select additional aliases.
pub unsafe extern "win64" fn u_getPropertyName(which: i32, choice: i32) -> *const c_char {
    if which < 0 || choice < 0 {
        return std::ptr::null();
    }
    let Some(name) = icu_sym!(
        "u_getPropertyName",
        unsafe extern "C" fn(i32, i32) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    name(which, choice)
}

pub unsafe extern "win64" fn u_getPropertyValueName(
    which: i32,
    value: i32,
    choice: i32,
) -> *const c_char {
    // General_Category_Mask has sparse, grouped values. It must not be
    // rejected based on the maximum enumerated General_Category value.
    if which < 0 || value < 0 || choice < 0 {
        return std::ptr::null();
    }
    let Some(name) = icu_sym!(
        "u_getPropertyValueName",
        unsafe extern "C" fn(i32, i32, i32) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    name(which, value, choice)
}

// Integer maps belong to ICU. Accept only immutable maps obtained through
// this API, and release the registry lock before invoking a guest filter.
fn property_maps() -> &'static Mutex<HashMap<usize, i32>> {
    static MAPS: OnceLock<Mutex<HashMap<usize, i32>>> = OnceLock::new();
    MAPS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn property_of_map(map: *const c_void) -> Option<i32> {
    property_maps()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(map as usize))
        .copied()
}

pub unsafe extern "win64" fn u_getIntPropertyMap(which: i32, status: *mut i32) -> *const c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    if !(0x1000..0x2000).contains(&which) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    }
    let Some(open) = icu_sym!(
        "u_getIntPropertyMap",
        unsafe extern "C" fn(i32, *mut i32) -> *const c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let map = open(which, &mut err);
    if !map.is_null() && !u_failure(err) {
        property_maps()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(map as usize, which);
    }
    write_err(status, err);
    map
}

pub unsafe extern "win64" fn ucpmap_get(map: *const c_void, c: i32) -> u32 {
    let Some(which) = property_of_map(map) else {
        return 0;
    };
    if (0..=0x10ffff).contains(&c) {
        return u_getIntPropertyValue(c, which) as u32;
    }
    // The error value is property-dependent, for example USCRIPT_UNKNOWN
    // rather than USCRIPT_COMMON for an out-of-range script query.
    let Some(get) = icu_sym!(
        "ucpmap_get",
        unsafe extern "C" fn(*const c_void, i32) -> u32
    ) else {
        return 0;
    };
    get(map, c)
}

#[derive(Clone, Copy)]
struct PropertyFilter {
    callback: usize,
    context: *const c_void,
}

unsafe extern "C" fn filter_property(data: *const c_void, value: u32) -> u32 {
    let guest = data.cast::<PropertyFilter>().read_unaligned();
    crate::call_guest8(
        guest.callback,
        guest.context as u64,
        value as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as u32
}

pub unsafe extern "win64" fn ucpmap_getRange(
    map: *const c_void,
    start: i32,
    option: i32,
    surrogate_value: u32,
    filter: usize,
    context: *const c_void,
    value: *mut u32,
) -> i32 {
    if !(0..=0x10ffff).contains(&start) || property_of_map(map).is_none() {
        return -1;
    }
    type Filter = unsafe extern "C" fn(*const c_void, u32) -> u32;
    let Some(get_range) = icu_sym!(
        "ucpmap_getRange",
        unsafe extern "C" fn(
            *const c_void,
            i32,
            i32,
            u32,
            Option<Filter>,
            *const c_void,
            *mut u32,
        ) -> i32
    ) else {
        return -1;
    };
    let adapter = PropertyFilter {
        callback: filter,
        context,
    };
    let mut result = 0;
    let end = get_range(
        map,
        start,
        option,
        surrogate_value,
        (filter != 0).then_some(filter_property as Filter),
        std::ptr::addr_of!(adapter).cast(),
        &mut result,
    );
    if end >= start && !value.is_null() {
        value.write_unaligned(result);
    }
    end
}

// Native Unicode data transforms require aligned input. Unlike convenience
// readers for diagnostics, these operations must never silently truncate text.
// Check each mapped region, including a final unaligned unit that straddles
// a guard page. A readable VM mapping can extend past a guest heap block.
// As with VirtualQuery the caller must keep its mapping alive during the call.
unsafe fn text_span<T>(src: *const T, count: usize, write: bool) -> bool {
    if count == 0 {
        return true;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    !src.is_null()
        && bytes <= isize::MAX as usize
        && (src as usize).checked_add(bytes).is_some()
        && crate::kernel32::memory::inaccessible(src as usize, bytes, write).is_none()
        && crate::heap::size(src.cast_mut().cast()).is_none_or(|size| bytes <= size)
}

unsafe fn checked_terminated_len<T: Copy + Default + PartialEq>(
    src: *const T,
    max: usize,
) -> Result<usize, i32> {
    if max == 0 {
        return Ok(0);
    }
    if !text_span(src, 1, false) {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    let width = std::mem::size_of::<T>();
    let limit =
        crate::heap::size(src.cast_mut().cast()).map_or(max, |bytes| max.min(bytes / width));
    let mut i = 0;
    while i < limit {
        let addr = src.wrapping_add(i) as usize;
        let left = 0x1000 - (addr & 0xfff);
        let slots = (left / width).max(1).min(limit - i);
        if crate::kernel32::memory::inaccessible(addr, slots * width, false).is_some() {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        for j in i..i + slots {
            if src.wrapping_add(j).read_unaligned() == T::default() {
                return Ok(j);
            }
        }
        i += slots;
    }
    if limit < max {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    Ok(limit)
}

unsafe fn checked_text_len<T: Copy + Default + PartialEq>(
    src: *const T,
    len: i32,
) -> Result<usize, i32> {
    if len < -1 {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    if len == -1 {
        let n = checked_terminated_len(src, i32::MAX as usize + 1)?;
        if n > i32::MAX as usize {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        return Ok(n);
    }
    if !text_span(src, len as usize, false) {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    Ok(len as usize)
}

unsafe fn checked_text_input<T: Copy + Default + PartialEq>(
    src: *const T,
    length: i32,
) -> Result<Vec<T>, i32> {
    let n = checked_text_len(src, length)?;
    let mut aligned = Vec::new();
    aligned
        .try_reserve_exact(n)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    for i in 0..n {
        aligned.push(src.wrapping_add(i).read_unaligned());
    }
    Ok(aligned)
}

unsafe fn checked_wide_input(src: *const u16, len: i32) -> Result<Vec<u16>, i32> {
    checked_text_input(src, len)
}

fn overlapping_wide(a: *const u16, n: usize, b: *const u16, m: usize) -> bool {
    n != 0
        && m != 0
        && (a as usize) < (b as usize).saturating_add(m * 2)
        && (b as usize) < (a as usize).saturating_add(n * 2)
}

// For ICU operations that leave the caller's buffer unchanged on overflow,
// stage only a small initial result or the existing prefix, then grow to the
// actual required length. Never allocate based only on a guest capacity.
unsafe fn checked_wide_output(
    dest: *mut u16,
    cap: i32,
    initial: &[u16],
    status: *mut i32,
    failure: i32,
    mut transform: impl FnMut(*mut u16, i32, *mut i32) -> i32,
) -> i32 {
    let incoming = read_err(status);
    if status.is_null() || u_failure(incoming) {
        return failure;
    }
    if cap < 0 || initial.len() > cap as usize || !text_span(dest, cap as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return failure;
    }
    let mut capacity = cap.min(64.max(initial.len() as i32));
    let mut buffer = Vec::<u16>::new();
    loop {
        buffer.clear();
        if buffer.try_reserve_exact(capacity as usize).is_err() {
            write_err(status, U_MEMORY_ALLOCATION_ERROR);
            return failure;
        }
        buffer.extend_from_slice(initial);
        buffer.resize(capacity as usize, 0);
        let out = if capacity == 0 {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr()
        };
        let mut err = incoming;
        let n = transform(out, capacity, &mut err);
        if capacity < cap
            && n >= capacity
            && n <= cap
            && (err == U_BUFFER_OVERFLOW_ERROR || err == U_STRING_NOT_TERMINATED_WARNING)
        {
            capacity = cap.min(n.saturating_add(1));
            continue;
        }
        if n >= 0 && n <= capacity && !u_failure(err) {
            copy_host_u16_to_guest(dest, cap, &buffer, n);
        }
        write_err(status, err);
        return n;
    }
}

pub unsafe extern "win64" fn u_getFC_NFKC_Closure(
    cp: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        let Some(closure) = icu_sym!(
            "u_getFC_NFKC_Closure",
            unsafe extern "C" fn(i32, *mut u16, i32, *mut i32) -> i32
        ) else {
            write_err(err, U_UNSUPPORTED_ERROR);
            return 0;
        };
        closure(cp, out, cap, err)
    })
}

pub unsafe extern "win64" fn u_shapeArabic(
    src: *const u16,
    src_len: i32,
    dest: *mut u16,
    capacity: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    if src.is_null() || capacity < 0 || (capacity > 0 && dest.is_null()) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let source = match checked_wide_input(src, src_len) {
        Ok(units) => units,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    if overlapping_wide(src, source.len(), dest, capacity as usize) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(shape) = icu_sym!(
        "u_shapeArabic",
        unsafe extern "C" fn(*const u16, i32, *mut u16, i32, u32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        shape(source.as_ptr(), source.len() as i32, out, cap, options, err)
    })
}

// Java identifier rules are category-based, not the Unicode ID_Start and
// ID_Continue binary properties. Category numbers follow Wine's UCharCategory.
pub unsafe extern "win64" fn u_isJavaIDStart(c: i32) -> i8 {
    matches!(u_charType(c), 1..=5 | 22 | 25) as i8 // L, Pc, Sc
}

pub unsafe extern "win64" fn u_isJavaIDPart(c: i32) -> i8 {
    // Add Mn, Mc, Nd, Nl, Cf and the identifier-ignorable controls.
    (matches!(u_charType(c), 1..=6 | 8..=10 | 16 | 22 | 25)
        || matches!(c, 0..=8 | 14..=27 | 0x7f..=0x9f)) as i8
}

pub unsafe extern "win64" fn u_isJavaSpaceChar(c: i32) -> i8 {
    matches!(u_charType(c), 12..=14) as i8 // Zs, Zl, Zp
}

pub unsafe extern "win64" fn u_getBidiPairedBracket(c: i32) -> i32 {
    const UCHAR_BIDI_PAIRED_BRACKET_TYPE: i32 = 0x1015;
    if u_getIntPropertyValue(c, UCHAR_BIDI_PAIRED_BRACKET_TYPE) != 0 {
        u_charMirror(c)
    } else {
        c
    }
}

pub unsafe extern "win64" fn ublock_getCode(c: i32) -> i32 {
    const UCHAR_BLOCK: i32 = 0x1001;
    u_getIntPropertyValue(c, UCHAR_BLOCK)
}

pub unsafe extern "win64" fn u_enumCharTypes(callback: usize, context: *const c_void) {
    if callback == 0 {
        return;
    }
    // Each callback receives one maximal half-open range. Stop immediately
    // when its UBool result is false, including for the initial C0 range.
    let mut first = 0;
    let mut category = u_charType(0);
    for next in 1..=0x110000 {
        let value = if next < 0x110000 {
            u_charType(next)
        } else {
            -1
        };
        if value != category {
            let more = crate::call_guest8(
                callback,
                context as u64,
                first as u64,
                next as u64,
                category as u64,
                0,
                0,
                0,
                0,
            ) as i8;
            if more == 0 {
                break;
            }
            first = next;
            category = value;
        }
    }
}

pub unsafe extern "win64" fn u_stringHasBinaryProperty(
    s: *const u16,
    length: i32,
    which: i32,
) -> i8 {
    if s.is_null() || length == 0 || which < 0 {
        return 0;
    }
    let Ok(limit) = checked_text_len(s, length.max(-1)) else {
        return 0;
    };
    if limit == 0 {
        return 0;
    }
    let (first, width) = utf16_point(s, 0, limit);
    if width == limit {
        return u_hasBinaryProperty(first, which);
    }
    // UTS #51 introduced the string-valued emoji properties after the
    // Extended_Pictographic selector. Older properties have no string values.
    if which <= 64 {
        return 0;
    }
    let Some(query) = icu_sym!(
        "u_stringHasBinaryProperty",
        unsafe extern "C" fn(*const u16, i32, i32) -> i8
    ) else {
        return 0; // No data for the requested string property.
    };
    let Ok(units) = checked_wide_input(s, length.max(-1)) else {
        return 0;
    };
    query(units.as_ptr(), units.len() as i32, which)
}

pub unsafe extern "win64" fn u_charFromName(
    name_choice: i32,
    name: *const c_char,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0xffff;
    }
    if name_choice >= 4 || !matches!(checked_text_len(name, -1), Ok(n) if n > 0) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0xffff;
    }
    let Some(lookup) = icu_sym!(
        "u_charFromName",
        unsafe extern "C" fn(i32, *const c_char, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0xffff;
    };
    // Invariant bytes have alignment one and must not be re-encoded as ANSI.
    let code = lookup(name_choice, name, &mut err);
    write_err(status, err);
    code
}

#[derive(Clone, Copy)]
struct NameEnumeration {
    callback: usize,
    context: *mut c_void,
}

unsafe extern "C" fn visit_icu_name(
    data: *mut c_void,
    code: i32,
    choice: i32,
    name: *const c_char,
    length: i32,
) -> i8 {
    let guest = data.cast::<NameEnumeration>().read_unaligned();
    crate::call_guest8(
        guest.callback,
        guest.context as u64,
        code as u64,
        choice as u64,
        name as u64,
        length as u64,
        0,
        0,
        0,
    ) as i8
}

pub unsafe extern "win64" fn u_enumCharNames(
    start: i32,
    limit: i32,
    callback: usize,
    context: *mut c_void,
    name_choice: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    if callback == 0 || name_choice >= 4 {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    type Visitor = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char, i32) -> i8;
    let Some(enumerate) = icu_sym!(
        "u_enumCharNames",
        unsafe extern "C" fn(i32, i32, Visitor, *mut c_void, i32, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    // The host calls the adapter synchronously. The guest address is never
    // handed to ICU as native code, and the adapter keeps no global state.
    let mut visitor = NameEnumeration { callback, context };
    enumerate(
        start,
        limit,
        visit_icu_name,
        std::ptr::addr_of_mut!(visitor).cast(),
        name_choice,
        &mut err,
    );
    write_err(status, err);
}

pub unsafe extern "win64" fn u_charName(
    code: i32,
    name_choice: i32,
    buffer: *mut c_char,
    buffer_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if buffer_len < 0 || !text_span(buffer, buffer_len as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(f) = icu_sym!(
        "u_charName",
        unsafe extern "C" fn(i32, i32, *mut c_char, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    // The output is byte-aligned. Avoid allocating the guest's entire
    // declared capacity for a character name or overwriting on failed input.
    let n = f(code, name_choice, buffer, buffer_len, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_getDataVersion(version: *mut u8, status: *mut i32) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    if version.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    let Some(query) = icu_sym!("u_getDataVersion", unsafe extern "C" fn(*mut u8, *mut i32)) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    let mut fields = [0; 4];
    query(fields.as_mut_ptr(), &mut err);
    if !u_failure(err) {
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
    write_err(status, err);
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

// Opaque UnicodeSet handles. Keep code-point ranges as a sorted alternating
// list of starts and exclusive limits. Unlike the serialized format below,
// this internal list includes a final 0x110000 limit. Strings are separate
// elements ordered by UTF-16 code units, including the empty string.
#[derive(Clone, Default, PartialEq, Eq)]
struct SetElements {
    bounds: Vec<i32>,
    strings: std::collections::BTreeSet<Vec<u16>>,
}

#[derive(Clone, Copy)]
enum SetOp {
    Union,
    Difference,
    Intersection,
    ExclusiveOr,
}

impl SetOp {
    fn combine(self, a: bool, b: bool) -> bool {
        match self {
            Self::Union => a || b,
            Self::Difference => a && !b,
            Self::Intersection => a && b,
            Self::ExclusiveOr => a != b,
        }
    }
}

impl SetElements {
    fn range(start: i32, end: i32) -> Self {
        let mut set = Self::default();
        let (start, end) = (start.clamp(0, 0x10ffff), end.clamp(0, 0x10ffff));
        if start <= end {
            set.bounds.extend([start, end + 1]);
        }
        set
    }

    fn contains(&self, cp: i32) -> bool {
        self.bounds.partition_point(|&b| b <= cp) % 2 != 0
    }

    fn contains_range(&self, start: i32, end: i32) -> bool {
        let i = self.bounds.partition_point(|&b| b <= start);
        i % 2 != 0 && end < self.bounds[i]
    }

    fn count_points(&self) -> i32 {
        self.bounds.chunks_exact(2).map(|r| r[1] - r[0]).sum()
    }

    fn combine_bounds(&mut self, other: &[i32], op: SetOp) {
        // Sweep both lists at once. Toggling equal endpoints together
        // coalesces touching runs and removes zero-width gaps.
        let mut bounds = Vec::with_capacity(self.bounds.len() + other.len());
        let (mut a, mut b) = (0, 0);
        while a < self.bounds.len() || b < other.len() {
            let x = self.bounds.get(a).copied().unwrap_or(i32::MAX);
            let y = other.get(b).copied().unwrap_or(i32::MAX);
            a += usize::from(x <= y);
            b += usize::from(y <= x);
            if op.combine(a & 1 != 0, b & 1 != 0) != (bounds.len() & 1 != 0) {
                bounds.push(x.min(y));
            }
        }
        self.bounds = bounds;
    }

    fn combine(&mut self, other: &Self, op: SetOp) {
        self.combine_bounds(&other.bounds, op);
        match op {
            SetOp::Union => self.strings.extend(other.strings.iter().cloned()),
            SetOp::Difference => self.strings.retain(|s| !other.strings.contains(s)),
            SetOp::Intersection => self.strings.retain(|s| other.strings.contains(s)),
            SetOp::ExclusiveOr => {
                self.strings = self
                    .strings
                    .symmetric_difference(&other.strings)
                    .cloned()
                    .collect();
            }
        }
    }

    fn contains_all(&self, other: &Self) -> bool {
        other.strings.is_subset(&self.strings)
            && other
                .bounds
                .chunks_exact(2)
                .all(|r| self.contains_range(r[0], r[1] - 1))
    }

    fn intersects(&self, other: &Self) -> bool {
        !self.strings.is_disjoint(&other.strings)
            || other.bounds.chunks_exact(2).any(|r| {
                let i = self.bounds.partition_point(|&b| b <= r[0]);
                i & 1 != 0 || self.bounds.get(i).is_some_and(|&b| b < r[1])
            })
    }

    fn from_points(text: &[u16]) -> Self {
        let mut points = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let (cp, width) = unsafe { utf16_point(text.as_ptr(), i, text.len()) };
            points.push(cp);
            i += width;
        }
        points.sort_unstable();
        points.dedup();
        let mut set = Self::default();
        for cp in points {
            if set.bounds.last() == Some(&cp) {
                set.bounds.pop();
            } else {
                set.bounds.push(cp);
            }
            set.bounds.push(cp + 1);
        }
        set
    }
}

fn single_set_point(units: &[u16]) -> Option<i32> {
    match units {
        [unit] => Some(*unit as i32),
        [lead, trail] if is_lead(*lead) && is_trail(*trail) => Some(join_surrogates(*lead, *trail)),
        _ => None,
    }
}

struct UnicodeSetEntry {
    // A guest receives an opaque identity, never a pointer to Rust vectors.
    _identity: Box<u8>,
    elements: SetElements,
    frozen: bool,
    property: Option<i32>,
    pattern: Option<(Vec<u16>, u32)>,
}

fn unicode_sets() -> &'static Mutex<HashMap<usize, UnicodeSetEntry>> {
    static SETS: OnceLock<Mutex<HashMap<usize, UnicodeSetEntry>>> = OnceLock::new();
    SETS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_unicode_set(elements: SetElements, frozen: bool, property: Option<i32>) -> *mut c_void {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if property.is_some() {
        if let Some((&key, _)) = sets.iter().find(|(_, entry)| entry.property == property) {
            return key as *mut c_void;
        }
    }
    let mut identity = Box::new(0u8);
    let key = std::ptr::addr_of_mut!(*identity) as usize;
    sets.insert(
        key,
        UnicodeSetEntry {
            _identity: identity,
            elements,
            frozen,
            property,
            pattern: None,
        },
    );
    key as *mut c_void
}

fn read_set<T>(set: *const c_void, fallback: T, read: impl FnOnce(&SetElements) -> T) -> T {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    sets.get(&(set as usize))
        .map_or(fallback, |entry| read(&entry.elements))
}

fn change_set(set: *mut c_void, change: impl FnOnce(&mut SetElements)) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) {
        change(&mut entry.elements);
        entry.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_open(start: i32, end: i32) -> *mut c_void {
    register_unicode_set(SetElements::range(start, end), false, None)
}

pub unsafe extern "win64" fn uset_openEmpty() -> *mut c_void {
    register_unicode_set(SetElements::default(), false, None)
}

pub unsafe extern "win64" fn uset_close(set: *mut c_void) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let key = set as usize;
    if sets.get(&key).is_some_and(|entry| entry.property.is_none()) {
        sets.remove(&key);
    }
}

fn clone_unicode_set(set: *const c_void, thaw: bool) -> *mut c_void {
    let snapshot = {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        sets.get(&(set as usize)).map(|entry| {
            (
                entry.elements.clone(),
                entry.frozen && !thaw,
                entry.pattern.clone(),
            )
        })
    };
    snapshot.map_or(std::ptr::null_mut(), |(elements, frozen, pattern)| {
        let copy = register_unicode_set(elements, frozen, None);
        let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = sets.get_mut(&(copy as usize)) {
            entry.pattern = pattern;
        }
        copy
    })
}

pub unsafe extern "win64" fn uset_clone(set: *const c_void) -> *mut c_void {
    clone_unicode_set(set, false)
}

pub unsafe extern "win64" fn uset_cloneAsThawed(set: *const c_void) -> *mut c_void {
    clone_unicode_set(set, true)
}

pub unsafe extern "win64" fn uset_isFrozen(set: *const c_void) -> i8 {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    sets.get(&(set as usize)).is_some_and(|entry| entry.frozen) as i8
}

pub unsafe extern "win64" fn uset_freeze(set: *mut c_void) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = sets.get_mut(&(set as usize)) {
        entry.frozen = true;
    }
}

pub unsafe extern "win64" fn uset_clear(set: *mut c_void) {
    change_set(set, |s| *s = SetElements::default());
}

pub unsafe extern "win64" fn uset_compact(set: *mut c_void) {
    change_set(set, |s| s.bounds.shrink_to_fit());
}

pub unsafe extern "win64" fn uset_removeAllStrings(set: *mut c_void) {
    change_set(set, |s| s.strings.clear());
}

pub unsafe extern "win64" fn uset_set(set: *mut c_void, start: i32, end: i32) {
    change_set(set, |s| *s = SetElements::range(start, end));
}

fn change_set_range(set: *mut c_void, start: i32, end: i32, op: SetOp) {
    let range = SetElements::range(start, end);
    change_set(set, |s| {
        if range.bounds.is_empty() && matches!(op, SetOp::Intersection) {
            *s = SetElements::default();
        } else {
            s.combine_bounds(&range.bounds, op);
        }
    });
}

pub unsafe extern "win64" fn uset_add(set: *mut c_void, c: i32) {
    change_set_range(set, c, c, SetOp::Union);
}

pub unsafe extern "win64" fn uset_addRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Union);
}

pub unsafe extern "win64" fn uset_remove(set: *mut c_void, c: i32) {
    change_set_range(set, c, c, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_removeRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retain(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complement(set: *mut c_void) {
    change_set_range(set, 0, 0x10ffff, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_complementRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::ExclusiveOr);
}

unsafe fn change_set_text(
    set: *mut c_void,
    text: *const u16,
    length: i32,
    individual: bool,
    op: SetOp,
) {
    let Ok(units) = checked_wide_input(text, length) else {
        return;
    };
    let mut other = SetElements::default();
    if individual {
        other = SetElements::from_points(&units);
    } else if let Some(cp) = single_set_point(&units) {
        change_set_range(set, cp, cp, op);
        return;
    } else {
        other.strings.insert(units);
    }
    change_set(set, |s| s.combine(&other, op));
}

pub unsafe extern "win64" fn uset_addString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_addAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementAllCodePoints(
    set: *mut c_void,
    s: *const u16,
    len: i32,
) {
    change_set_text(set, s, len, true, SetOp::ExclusiveOr);
}

fn change_sets(set: *mut c_void, other: *const c_void, op: SetOp) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if std::ptr::eq(set, other) {
        if matches!(op, SetOp::Difference | SetOp::ExclusiveOr) {
            if let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) {
                entry.elements = SetElements::default();
                entry.pattern = None;
            }
        }
        return;
    }
    let [Some(a), Some(b)] = sets.get_disjoint_mut([&(set as usize), &(other as usize)]) else {
        return;
    };
    if !a.frozen {
        a.elements.combine(&b.elements, op);
        a.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_addAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_contains(set: *const c_void, cp: i32) -> i8 {
    read_set(set, false, |s| s.contains(cp)) as i8
}

pub unsafe extern "win64" fn uset_containsRange(set: *const c_void, start: i32, end: i32) -> i8 {
    read_set(set, false, |s| s.contains_range(start, end)) as i8
}

pub unsafe extern "win64" fn uset_containsString(
    set: *const c_void,
    text: *const u16,
    length: i32,
) -> i8 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, false, |s| {
        single_set_point(&units).map_or_else(|| s.strings.contains(&units), |cp| s.contains(cp))
    }) as i8
}

// USET_SPAN_CONTAINED may need to revisit a shorter match to reach a
// longer span. USET_SPAN_SIMPLE always takes the longest next match. Keep
// positions in the original encoding so UTF-8 answers count bytes.
fn span_set<T: Eq>(
    set: &SetElements,
    text: &[T],
    strings: &[&[T]],
    condition: i32,
    backwards: bool,
    point: impl Fn(usize) -> (i32, usize),
    boundary: impl Fn(usize) -> bool,
) -> usize {
    let n = text.len();
    let mut pending = std::collections::BTreeSet::new();
    let mut i = 0;
    let branch = condition == 1 && !strings.is_empty();
    while i < n {
        let pos = if backwards { n - i } else { i };
        let (cp, width) = point(pos);
        let mut best = if set.contains(cp) { width } else { 0 };
        for token in strings {
            let size = token.len();
            if size == 0 || size > n - i {
                continue;
            }
            let (start, limit) = if backwards {
                (pos - size, pos)
            } else {
                (pos, pos + size)
            };
            if text[start..limit] == **token && boundary(if backwards { start } else { limit }) {
                if branch && best != 0 {
                    pending.insert(i + best);
                }
                best = best.max(size);
                if branch && size < best {
                    pending.insert(i + size);
                }
            }
        }
        if condition == 0 {
            if best != 0 {
                break;
            }
            i += width;
        } else if branch {
            if best != 0 {
                pending.insert(i + best);
            }
            let Some(next) = pending.pop_first() else {
                break;
            };
            i = next;
        } else if best != 0 {
            i += best;
        } else {
            break;
        }
    }
    if backwards {
        n - i
    } else {
        i
    }
}

fn span_set_wide(set: &SetElements, units: &[u16], condition: i32, backwards: bool) -> usize {
    let strings: Vec<_> = set.strings.iter().map(Vec::as_slice).collect();
    span_set(
        set,
        units,
        &strings,
        condition,
        backwards,
        |pos| unsafe {
            if backwards {
                let (cp, begin) = previous_utf16_point(units.as_ptr(), pos);
                (cp, pos - begin)
            } else {
                utf16_point(units.as_ptr(), pos, units.len())
            }
        },
        |i| i == 0 || i == units.len() || !is_lead(units[i - 1]) || !is_trail(units[i]),
    )
}

pub unsafe extern "win64" fn uset_containsAllCodePoints(
    set: *const c_void,
    text: *const u16,
    length: i32,
) -> i8 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, false, |s| {
        span_set_wide(s, &units, 1, false) == units.len()
    }) as i8
}

pub unsafe extern "win64" fn uset_span(
    set: *const c_void,
    text: *const u16,
    length: i32,
    condition: i32,
) -> i32 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, 0, |s| {
        span_set_wide(s, &units, condition, false) as i32
    })
}

pub unsafe extern "win64" fn uset_spanBack(
    set: *const c_void,
    text: *const u16,
    length: i32,
    condition: i32,
) -> i32 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, 0, |s| span_set_wide(s, &units, condition, true) as i32)
}

unsafe fn span_set_utf8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
    backwards: bool,
) -> i32 {
    if text.is_null() || length < -1 {
        return 0;
    }
    let Ok(bytes) = checked_text_input(text.cast::<u8>(), length) else {
        return 0;
    };
    let n = bytes.len() as i32;
    read_set(set, 0, |s| {
        let valid: Vec<_> = s
            .strings
            .iter()
            .filter_map(|u| String::from_utf16(u).ok())
            .collect();
        let strings: Vec<_> = valid.iter().map(String::as_bytes).collect();
        span_set(
            s,
            &bytes,
            &strings,
            condition,
            backwards,
            |pos| {
                if backwards {
                    let (cp, start) = iter_utf8_prev(bytes.as_ptr(), pos as i32);
                    (cp, pos - start as usize)
                } else {
                    let (cp, end) = iter_utf8_next(bytes.as_ptr(), pos as i32, n);
                    (cp, end as usize - pos)
                }
            },
            |_| true,
        ) as i32
    })
}

pub unsafe extern "win64" fn uset_spanUTF8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
) -> i32 {
    span_set_utf8(set, text, length, condition, false)
}

pub unsafe extern "win64" fn uset_spanBackUTF8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
) -> i32 {
    span_set_utf8(set, text, length, condition, true)
}

fn compare_sets(
    a: *const c_void,
    b: *const c_void,
    test: impl FnOnce(&SetElements, &SetElements) -> bool,
) -> i8 {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(a), Some(b)) = (sets.get(&(a as usize)), sets.get(&(b as usize))) else {
        return 0;
    };
    test(&a.elements, &b.elements) as i8
}

pub unsafe extern "win64" fn uset_equals(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, |a, b| a == b)
}

pub unsafe extern "win64" fn uset_containsAll(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, SetElements::contains_all)
}

pub unsafe extern "win64" fn uset_containsSome(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, SetElements::intersects)
}

pub unsafe extern "win64" fn uset_containsNone(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, |a, b| !a.intersects(b))
}

pub unsafe extern "win64" fn uset_hasStrings(set: *const c_void) -> i8 {
    read_set(set, false, |s| !s.strings.is_empty()) as i8
}

pub unsafe extern "win64" fn uset_isEmpty(set: *const c_void) -> i8 {
    read_set(set, false, |s| s.strings.is_empty() && s.bounds.is_empty()) as i8
}

pub unsafe extern "win64" fn uset_size(set: *const c_void) -> i32 {
    read_set(set, 0, |s| {
        s.count_points().saturating_add(s.strings.len() as i32)
    })
}

pub unsafe extern "win64" fn uset_getRangeCount(set: *const c_void) -> i32 {
    read_set(set, 0, |s| (s.bounds.len() / 2) as i32)
}

pub unsafe extern "win64" fn uset_getItemCount(set: *const c_void) -> i32 {
    read_set(set, 0, |s| (s.bounds.len() / 2 + s.strings.len()) as i32)
}

pub unsafe extern "win64" fn uset_indexOf(set: *const c_void, cp: i32) -> i32 {
    read_set(set, -1, |s| {
        let mut before = 0;
        for pair in s.bounds.chunks_exact(2) {
            if cp < pair[0] {
                break;
            }
            if cp < pair[1] {
                return before + cp - pair[0];
            }
            before += pair[1] - pair[0];
        }
        -1
    })
}

pub unsafe extern "win64" fn uset_charAt(set: *const c_void, mut index: i32) -> i32 {
    if index < 0 {
        return -1;
    }
    read_set(set, -1, |s| {
        for pair in s.bounds.chunks_exact(2) {
            let width = pair[1] - pair[0];
            if index < width {
                return pair[0] + index;
            }
            index -= width;
        }
        -1
    })
}

pub unsafe extern "win64" fn uset_getItem(
    set: *const c_void,
    index: i32,
    start: *mut i32,
    end: *mut i32,
    string: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get(&(set as usize)).filter(|_| index >= 0) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return -1;
    };
    let s = &entry.elements;
    let index = index as usize;
    let ranges = s.bounds.len() / 2;
    if index < ranges {
        if !text_span(start, 1, true) || !text_span(end, 1, true) {
            write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
            return -1;
        }
        start.write_unaligned(s.bounds[index * 2]);
        end.write_unaligned(s.bounds[index * 2 + 1] - 1);
        return 0;
    }
    let Some(units) = s.strings.iter().nth(index - ranges) else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return -1;
    };
    let n = units.len() as i32;
    if cap < 0 || !text_span(string, cap as usize, true) {
        err = U_ILLEGAL_ARGUMENT_ERROR;
    } else if n > cap {
        err = U_BUFFER_OVERFLOW_ERROR;
    } else {
        for (i, &unit) in units.iter().enumerate() {
            string.add(i).write_unaligned(unit);
        }
        if n == cap {
            err = U_STRING_NOT_TERMINATED_WARNING;
        } else {
            string.add(units.len()).write_unaligned(0);
            if err == U_STRING_NOT_TERMINATED_WARNING {
                err = U_ZERO_ERROR;
            }
        }
    }
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uset_serialize(
    set: *const c_void,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if capacity < 0 || !text_span(dest, capacity as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    // Only code points are serialized. A final end-of-Unicode sentinel is
    // implicit. Supplementary boundaries use high/low words, not surrogates.
    let bounds = &entry.elements.bounds;
    let bounds = bounds.strip_suffix(&[0x110000]).unwrap_or(bounds);
    let bmp = bounds.partition_point(|&b| b < 0x10000);
    let length = bmp + (bounds.len() - bmp) * 2;
    if length > 0x7fff {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return 0;
    }
    let extended = bmp < length;
    let needed = length as i32 + if extended { 2 } else { 1 };
    if capacity < needed {
        write_err(status, U_BUFFER_OVERFLOW_ERROR);
        return needed;
    }
    dest.write_unaligned(length as u16 | if extended { 0x8000 } else { 0 });
    let mut i = 1;
    if extended {
        dest.add(i).write_unaligned(bmp as u16);
        i += 1;
    }
    for &boundary in bounds {
        if boundary > 0xffff {
            dest.add(i).write_unaligned((boundary >> 16) as u16);
            i += 1;
        }
        dest.add(i).write_unaligned(boundary as u16);
        i += 1;
    }
    needed
}

// Patterns, Unicode property data and case closure use the installed ICU
// data engine. Native sets are temporary. Snapshot ranges and strings into
// the same Rust representation as explicitly constructed guest sets.
type CloseUnicodeSet = unsafe extern "C" fn(*mut c_void);

struct TemporaryUnicodeSet {
    raw: *mut c_void,
    close: CloseUnicodeSet,
}

impl Drop for TemporaryUnicodeSet {
    fn drop(&mut self) {
        unsafe { (self.close)(self.raw) }
    }
}

impl TemporaryUnicodeSet {
    unsafe fn empty() -> Result<Self, i32> {
        let close = icu_sym!("uset_close", CloseUnicodeSet).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!("uset_openEmpty", unsafe extern "C" fn() -> *mut c_void)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open();
        if raw.is_null() {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        Ok(Self { raw, close })
    }

    unsafe fn parse(text: &[u16], options: u32, err: &mut i32) -> Result<Self, i32> {
        let close = icu_sym!("uset_close", CloseUnicodeSet).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "uset_openPatternOptions",
            unsafe extern "C" fn(*const u16, i32, u32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open(text.as_ptr(), text.len() as i32, options, err);
        if raw.is_null() {
            return Err(if u_failure(*err) {
                *err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let owned = Self { raw, close };
        if u_failure(*err) {
            return Err(*err);
        }
        Ok(owned)
    }

    unsafe fn from_elements(elements: &SetElements) -> Result<Self, i32> {
        let add_range = icu_sym!("uset_addRange", unsafe extern "C" fn(*mut c_void, i32, i32))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let add_string = icu_sym!(
            "uset_addString",
            unsafe extern "C" fn(*mut c_void, *const u16, i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let host = Self::empty()?;
        for r in elements.bounds.chunks_exact(2) {
            add_range(host.raw, r[0], r[1] - 1);
        }
        for units in &elements.strings {
            add_string(host.raw, units.as_ptr(), units.len() as i32);
        }
        Ok(host)
    }
}

unsafe fn snapshot_unicode_set(raw: *const c_void) -> Result<SetElements, i32> {
    type Count = unsafe extern "C" fn(*const c_void) -> i32;
    let ranges = icu_sym!("uset_getRangeCount", Count).ok_or(U_UNSUPPORTED_ERROR)?(raw);
    let items = icu_sym!("uset_getItemCount", Count).ok_or(U_UNSUPPORTED_ERROR)?(raw);
    let item = icu_sym!(
        "uset_getItem",
        unsafe extern "C" fn(
            *const c_void,
            i32,
            *mut i32,
            *mut i32,
            *mut u16,
            i32,
            *mut i32,
        ) -> i32
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    if !(0..=0x88000).contains(&ranges) || ranges > items {
        return Err(U_INTERNAL_PROGRAM_ERROR);
    }
    let mut out = SetElements::default();
    out.bounds
        .try_reserve_exact(ranges as usize * 2)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    for i in 0..items {
        let (mut lo, mut hi, mut err) = (0, 0, 0);
        let len = item(raw, i, &mut lo, &mut hi, std::ptr::null_mut(), 0, &mut err);
        if i < ranges {
            if u_failure(err) {
                return Err(err);
            }
            if len != 0 || lo < 0 || hi < lo || hi > 0x10ffff {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            out.bounds.extend([lo, hi + 1]);
            continue;
        }
        if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
            return Err(err);
        }
        let cap = len
            .checked_add(1)
            .filter(|&n| n > 0)
            .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
        let mut units = Vec::new();
        units
            .try_reserve_exact(cap as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        units.resize(cap as usize, 0u16);
        err = 0;
        let written = item(raw, i, &mut lo, &mut hi, units.as_mut_ptr(), cap, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        if written != len {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        units.truncate(len as usize);
        out.strings.insert(units);
    }
    Ok(out)
}

pub unsafe extern "win64" fn u_getBinaryPropertySet(which: i32, status: *mut i32) -> *const c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    if !(0..0x1000).contains(&which) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    }
    {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((&key, _)) = sets.iter().find(|(_, entry)| entry.property == Some(which)) {
            return key as *const c_void;
        }
    }
    let Some(property) = icu_sym!(
        "u_getBinaryPropertySet",
        unsafe extern "C" fn(i32, *mut i32) -> *const c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let raw = property(which, &mut err);
    if raw.is_null() || u_failure(err) {
        write_err(
            status,
            if u_failure(err) {
                err
            } else {
                U_MISSING_RESOURCE_ERROR
            },
        );
        return std::ptr::null();
    }
    // Property sets belong to ICU. Do not close this borrowed handle.
    match snapshot_unicode_set(raw) {
        Ok(elements) => {
            write_err(status, err);
            register_unicode_set(elements, true, Some(which))
        }
        Err(code) => {
            write_err(status, code);
            std::ptr::null()
        }
    }
}

pub unsafe extern "win64" fn uset_resemblesPattern(text: *const u16, length: i32, pos: i32) -> i8 {
    if text.is_null() || pos < 0 || length < -1 {
        return 0;
    }
    // Recognizing a prefix needs at most five units from the given offset.
    let pos = pos as usize;
    let len = if length < 0 {
        checked_terminated_len(text, pos + 5)
    } else {
        checked_text_len(text, length)
    };
    let Ok(n) = len else { return 0 };
    if pos + 2 > n {
        return 0;
    }
    match text.add(pos).read_unaligned() {
        0x5b => 1, // '['
        0x5c if pos + 5 <= n => {
            matches!(text.add(pos + 1).read_unaligned(), 0x70 | 0x50 | 0x4e) as i8
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn uset_openPatternOptions(
    pattern: *const u16,
    length: i32,
    options: u32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    let result = (|| {
        let units = checked_wide_input(pattern, length)?;
        let host = TemporaryUnicodeSet::parse(&units, options, &mut err)?;
        let elements = snapshot_unicode_set(host.raw)?;
        Ok((elements, units))
    })();
    match result {
        Ok((elements, units)) => {
            let set = register_unicode_set(elements, false, None);
            let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = sets.get_mut(&(set as usize)) {
                entry.pattern = Some((units, options));
            }
            write_err(status, err);
            set
        }
        Err(code) => {
            write_err(status, code);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn uset_openPattern(
    pattern: *const u16,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    uset_openPatternOptions(pattern, length, 0, status)
}

pub unsafe extern "win64" fn uset_applyPattern(
    set: *mut c_void,
    pattern: *const u16,
    length: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if entry.frozen {
        write_err(status, U_NO_WRITE_PERMISSION);
        return 0;
    }
    let result = (|| {
        let apply = icu_sym!(
            "uset_applyPattern",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, u32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut units = checked_wide_input(pattern, length)?;
        let host = TemporaryUnicodeSet::empty()?;
        let consumed = apply(
            host.raw,
            units.as_ptr(),
            units.len() as i32,
            options,
            &mut err,
        );
        // applyPattern clears the old set and exposes partial parse results
        // on a syntax error. Return the parser's position even in that case.
        entry.elements = snapshot_unicode_set(host.raw)?;
        entry.pattern = if !u_failure(err) && (0..=units.len() as i32).contains(&consumed) {
            units.truncate(consumed as usize);
            Some((units, options))
        } else {
            None
        };
        Ok(consumed)
    })();
    match result {
        Ok(n) => {
            write_err(status, err);
            n
        }
        Err(code) => {
            write_err(status, code);
            0
        }
    }
}

unsafe fn apply_set_property(
    set: *mut c_void,
    status: *mut i32,
    apply: impl FnOnce(*mut c_void, *mut i32) -> Result<(), i32>,
) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    };
    if entry.frozen {
        return;
    }
    let result = (|| {
        let host = TemporaryUnicodeSet::empty()?;
        apply(host.raw, &mut err)?;
        if u_failure(err) {
            return Err(err);
        }
        snapshot_unicode_set(host.raw)
    })();
    match result {
        Ok(elements) => {
            entry.elements = elements;
            entry.pattern = None;
            write_err(status, err);
        }
        Err(code) => write_err(status, code),
    }
}

pub unsafe extern "win64" fn uset_applyIntPropertyValue(
    set: *mut c_void,
    property: i32,
    value: i32,
    status: *mut i32,
) {
    apply_set_property(set, status, |raw, err| {
        let apply = icu_sym!(
            "uset_applyIntPropertyValue",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(raw, property, value, err);
        Ok(())
    });
}

pub unsafe extern "win64" fn uset_applyPropertyAlias(
    set: *mut c_void,
    property: *const u16,
    property_len: i32,
    value: *const u16,
    value_len: i32,
    status: *mut i32,
) {
    apply_set_property(set, status, |raw, err| {
        let apply = icu_sym!(
            "uset_applyPropertyAlias",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let prop = checked_wide_input(property, property_len)?;
        let val = if value.is_null() && value_len == -1 {
            Vec::new()
        } else {
            checked_wide_input(value, value_len)?
        };
        apply(
            raw,
            prop.as_ptr(),
            prop.len() as i32,
            val.as_ptr(),
            val.len() as i32,
            err,
        );
        Ok(())
    });
}

pub unsafe extern "win64" fn uset_closeOver(set: *mut c_void, attributes: i32) {
    let Some(close_over) = icu_sym!("uset_closeOver", unsafe extern "C" fn(*mut c_void, i32))
    else {
        return;
    };
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) else {
        return;
    };
    let Ok(host) = TemporaryUnicodeSet::from_elements(&entry.elements) else {
        return;
    };
    close_over(host.raw, attributes);
    if let Ok(elements) = snapshot_unicode_set(host.raw) {
        entry.elements = elements;
        entry.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_toPattern(
    set: *const c_void,
    result: *mut u16,
    capacity: i32,
    escape: i8,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let Some(format) = icu_sym!(
        "uset_toPattern",
        unsafe extern "C" fn(*const c_void, *mut u16, i32, i8, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let host = {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = sets.get(&(set as usize)) else {
            write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
            return 0;
        };
        // Preserve property expressions and nested patterns until mutation.
        if let Some((text, options)) = &entry.pattern {
            TemporaryUnicodeSet::parse(text, *options, &mut 0)
        } else {
            TemporaryUnicodeSet::from_elements(&entry.elements)
        }
    };
    match host {
        Ok(host) => checked_wide_output(result, capacity, &[], status, 0, |out, cap, err| {
            format(host.raw, out, cap, escape, err)
        }),
        Err(code) => {
            write_err(status, code);
            0
        }
    }
}

// Serialized Unicode sets (Wine 12.0-rc2 include/icu.h, USerializedSet).
// The public record borrows guest memory. Its boundaries alternate between
// inclusive starts and exclusive limits. A missing final limit means 0x110000.
#[repr(C)]
pub struct USerializedSet {
    array: *const u16,
    bmp_length: i32,
    length: i32,
    static_array: [u16; 8],
}

const _: () = assert!(std::mem::size_of::<USerializedSet>() == 32);
const _: () = assert!(std::mem::offset_of!(USerializedSet, static_array) == 16);

unsafe fn set_serialized_header(
    set: *mut USerializedSet,
    array: *const u16,
    bmp: i32,
    length: i32,
) {
    if !array.is_null() {
        std::ptr::addr_of_mut!((*set).array).write_unaligned(array);
    }
    std::ptr::addr_of_mut!((*set).bmp_length).write_unaligned(bmp);
    std::ptr::addr_of_mut!((*set).length).write_unaligned(length);
}

pub unsafe extern "win64" fn uset_getSerializedSet(
    set: *mut USerializedSet,
    src: *const u16,
    src_length: i32,
) -> i8 {
    if !text_span(set, 1, true) {
        return 0;
    }
    if src_length > 0 && text_span(src, src_length as usize, false) {
        let header = src.read_unaligned();
        let len = (header & 0x7fff) as i32;
        let skip = if header & 0x8000 == 0 { 1 } else { 2 };
        if src_length >= len + skip {
            let bmp = if skip == 1 {
                len
            } else {
                src.add(1).read_unaligned() as i32
            };
            // Reject an inconsistent split before allowing either half of a
            // supplementary boundary to be read outside the declared record.
            if bmp <= len && (len - bmp) % 2 == 0 {
                set_serialized_header(set, src.add(skip as usize), bmp, len);
                return 1;
            }
        }
    }
    set_serialized_header(set, std::ptr::null(), 0, 0);
    0
}

pub unsafe extern "win64" fn uset_setSerializedToOne(set: *mut USerializedSet, c: i32) {
    if !text_span(set, 1, true) || !(0..=0x10ffff).contains(&c) {
        return;
    }
    // The embedded storage must point back into the caller's record even
    // when the record is unaligned. Unused slots belong to the caller.
    let array = std::ptr::addr_of_mut!((*set).static_array).cast::<u16>();
    let mut length = 0;
    let mut bmp = 0;
    for boundary in [c, c + 1] {
        if boundary == 0x110000 {
            break;
        }
        if boundary > 0xffff {
            array.add(length).write_unaligned((boundary >> 16) as u16);
            length += 1;
        } else {
            bmp += 1;
        }
        array.add(length).write_unaligned(boundary as u16);
        length += 1;
    }
    set_serialized_header(set, array, bmp, length as i32);
}

struct SerializedBoundaries {
    array: *const u16,
    bmp: usize,
    count: usize,
}

impl SerializedBoundaries {
    unsafe fn from_guest(set: *const USerializedSet) -> Option<Self> {
        if !text_span(set, 1, false) {
            return None;
        }
        // Do not read unused inline slots or an uninitialized array pointer
        // left in a cleared record by uset_getSerializedSet.
        let len = std::ptr::addr_of!((*set).length).read_unaligned();
        let bmp = std::ptr::addr_of!((*set).bmp_length).read_unaligned();
        if !(1..=0x7fff).contains(&len) || !(0..=len).contains(&bmp) || (len - bmp) % 2 != 0 {
            return None;
        }
        let array = std::ptr::addr_of!((*set).array).read_unaligned();
        if !text_span(array, len as usize, false) {
            return None;
        }
        Some(Self {
            array,
            bmp: bmp as usize,
            count: ((len + bmp) / 2) as usize,
        })
    }

    unsafe fn at(&self, i: usize) -> u32 {
        if i >= self.count {
            0x110000
        } else if i < self.bmp {
            self.array.add(i).read_unaligned() as u32
        } else {
            let pair = self.array.add(2 * i - self.bmp);
            ((pair.read_unaligned() as u32) << 16) | pair.add(1).read_unaligned() as u32
        }
    }
}

pub unsafe extern "win64" fn uset_serializedContains(set: *const USerializedSet, c: i32) -> i8 {
    if !(0..=0x10ffff).contains(&c) {
        return 0;
    }
    let Some(bounds) = SerializedBoundaries::from_guest(set) else {
        return 0;
    };
    // Upper bound over *code points*, including ranges crossing U+FFFF.
    let (mut lo, mut hi) = (0, bounds.count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if bounds.at(mid) <= c as u32 {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo & 1) as i8
}

pub unsafe extern "win64" fn uset_getSerializedRangeCount(set: *const USerializedSet) -> i32 {
    SerializedBoundaries::from_guest(set).map_or(0, |bounds| bounds.count.div_ceil(2) as i32)
}

pub unsafe extern "win64" fn uset_getSerializedRange(
    set: *const USerializedSet,
    index: i32,
    start: *mut i32,
    end: *mut i32,
) -> i8 {
    if index < 0 || !text_span(start, 1, true) || !text_span(end, 1, true) {
        return 0;
    }
    let Some(bounds) = SerializedBoundaries::from_guest(set) else {
        return 0;
    };
    let i = 2 * index as usize;
    if i >= bounds.count {
        return 0;
    }
    let (low, limit) = (bounds.at(i), bounds.at(i + 1));
    if low >= limit || limit > 0x110000 {
        return 0;
    }
    start.write_unaligned(low as i32);
    end.write_unaligned(limit as i32 - 1);
    1
}

// Unicode iterator support. Wine's include/icu.h declares UCharIterator as
// opaque. The public provider ABI is defined by ICU unicode/uiter.h, including
// the UTF-8 offset/half-surrogate encoding of the opaque 32-bit state.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UCharIterator {
    context: *const c_void,
    length: i32,
    start: i32,
    index: i32,
    limit: i32,
    reserved: i32,
    padding: u32,
    callbacks: [usize; 10],
}

const _: () = assert!(std::mem::size_of::<UCharIterator>() == 112);
const _: () = assert!(std::mem::offset_of!(UCharIterator, callbacks) == 32);

const ITER_UTF16: u8 = 0;
const ITER_BIG_ENDIAN: u8 = 1;
const ITER_UTF8: u8 = 2;

// Indices into UCharIterator's public table, including the unused reservedFn.
const ITER_MOVE: usize = 1;
const ITER_CURRENT: usize = 4;
const ITER_NEXT: usize = 5;
const ITER_PREVIOUS: usize = 6;
const ITER_GET_STATE: usize = 8;
const ITER_SET_STATE: usize = 9;

unsafe fn iter_utf8_next(s: *const u8, pos: i32, limit: i32) -> (i32, i32) {
    let lead = s.add(pos as usize).read_unaligned();
    if lead < 0x80 {
        return (lead as i32, pos + 1);
    }
    let (cp, width) = decode_utf8_tail(
        lead,
        s.add(pos as usize + 1),
        (limit - pos - 1) as usize,
        false,
    );
    (utf8_result(cp, -3, width), pos + width as i32)
}

unsafe fn iter_utf8_prev(s: *const u8, pos: i32) -> (i32, i32) {
    let last = s.add((pos - 1) as usize).read_unaligned();
    if last < 0x80 {
        return (last as i32, pos - 1);
    }
    let (cp, begin) = utf8_previous(s, 0, pos - 1, last as i32, false);
    (utf8_result(cp, -3, (pos - begin) as usize), begin)
}

unsafe fn iter_utf8_length(s: *const u8, mut at: i32, end: i32) -> i32 {
    let mut length = 0;
    while at < end {
        let (cp, next) = iter_utf8_next(s, at, end);
        length += if cp > 0xffff { 2 } else { 1 };
        at = next;
    }
    length
}

impl UCharIterator {
    fn valid_utf8(&self) -> bool {
        !self.context.is_null()
            && (0..=self.limit).contains(&self.start)
            && (self.reserved == 0
                || (self.start >= 4 && (0x10000..=0x10ffff).contains(&self.reserved)))
    }

    // For UTF-8, start is the current byte offset, limit the byte length.
    // The UTF-16 position and length can be unknown until explicitly requested.
    unsafe fn utf8_index(&mut self, origin: i32) -> i32 {
        if !self.valid_utf8() {
            return 0;
        }
        match origin {
            0 | 3 => return 0,
            1 => {}
            2 | 4 if self.length >= 0 => return self.length,
            2 | 4 => {}
            _ => return -1,
        }
        let s = self.context.cast::<u8>();
        let pending = (self.reserved != 0) as i32;
        if self.index < 0 {
            self.index = iter_utf8_length(s, 0, self.start) - pending;
        }
        if self.length < 0 && (origin != 1 || self.start == self.limit) {
            self.length = self
                .index
                .saturating_add(pending)
                .saturating_add(iter_utf8_length(s, self.start, self.limit));
        }
        if origin == 1 {
            self.index
        } else {
            self.length
        }
    }

    unsafe fn utf8_forward(&mut self, moving: bool) -> i32 {
        if !self.valid_utf8() {
            return -1;
        }
        let was_pending = self.reserved != 0;
        let unit = if was_pending {
            let trail = 0xdc00 | (self.reserved & 0x3ff);
            self.reserved = 0;
            trail
        } else if self.start < self.limit {
            let (cp, end) = iter_utf8_next(self.context.cast(), self.start, self.limit);
            self.start = end;
            if cp <= 0xffff {
                cp
            } else {
                self.reserved = cp;
                0xd7c0 + (cp >> 10)
            }
        } else {
            return -1;
        };
        if self.index >= 0 {
            self.index = self.index.saturating_add(1);
            if self.start == self.limit && self.length < 0 {
                self.length = self.index.saturating_add((self.reserved != 0) as i32);
            }
        } else if !moving && !was_pending && self.start == self.limit && self.length >= 0 {
            self.index = self.length - (self.reserved != 0) as i32;
        }
        unit
    }

    unsafe fn utf8_backward(&mut self, moving: bool) -> i32 {
        if !self.valid_utf8() || self.start == 0 {
            return -1;
        }
        let (unit, begin) = if self.reserved != 0 {
            let lead = 0xd7c0 + (self.reserved >> 10);
            self.reserved = 0;
            self.start -= 4;
            (lead, self.start)
        } else {
            let (cp, pos) = iter_utf8_prev(self.context.cast(), self.start);
            if cp <= 0xffff {
                self.start = pos;
                (cp, pos)
            } else {
                self.reserved = cp;
                (0xdc00 | (cp & 0x3ff), pos)
            }
        };
        if self.index >= 0 {
            self.index -= 1;
        } else if self.start <= 1 {
            self.index = self.start;
        } else if !moving && begin <= 1 {
            self.index = begin + 1;
        }
        unit
    }

    unsafe fn utf8_move(&mut self, delta: i32, origin: i32) -> i32 {
        if !self.valid_utf8() {
            return 0;
        }
        let target = match origin {
            0 | 3 => Some(delta),
            1 if self.index >= 0 => Some(self.index.saturating_add(delta)),
            1 => None,
            2 | 4 if self.length >= 0 => Some(self.length.saturating_add(delta)),
            2 | 4 => {
                self.start = self.limit;
                self.index = -1;
                self.reserved = 0;
                None
            }
            _ => return -1,
        };
        // Choose the nearest known anchor when the target has a UTF-16
        // index. This also pins out-of-range moves without scanning the text.
        let mut delta = delta;
        if let Some(target) = target {
            let target = if self.length < 0 {
                target.max(0)
            } else {
                target.clamp(0, self.length)
            };
            let from_current = target.saturating_sub(self.index).saturating_abs();
            if self.index < 0 || target == 0 || target < from_current {
                self.start = 0;
                self.index = 0;
                self.reserved = 0;
            }
            if self.length >= 0 && self.length - target < (target - self.index).abs() {
                self.start = self.limit;
                self.index = self.length;
                self.reserved = 0;
            }
            delta = target - self.index;
        }
        if delta > 0 && self.index < 0 && self.length >= 0 && delta >= self.limit - self.start {
            self.start = self.limit;
            self.index = self.length;
            self.reserved = 0;
            return self.index;
        }
        let mut moved = 0;
        for _ in 0..delta.unsigned_abs() {
            let c = if delta < 0 {
                self.utf8_backward(true)
            } else {
                self.utf8_forward(true)
            };
            if c < 0 {
                break;
            }
            moved += 1;
        }
        // With a known length but an unresolved post-restore index (-1),
        // ICU adds the traversed units to that index on reaching the limit.
        if delta > 0 && self.start == self.limit && self.index < 0 && self.length >= 0 {
            self.index += moved;
        }
        if self.index < 0 {
            -2
        } else {
            self.index
        }
    }

    unsafe fn utf8_restore(&mut self, state: u32) -> bool {
        let offset = (state >> 1) as i32;
        let half = state & 1 != 0;
        if offset > self.limit || (half && offset < 4) {
            return false;
        }
        if self.start == offset && (self.reserved != 0) == half {
            return true;
        }
        let pending = if half {
            let (cp, _) = iter_utf8_prev(self.context.cast(), offset);
            if cp <= 0xffff {
                return false;
            }
            cp
        } else {
            0
        };
        self.start = offset;
        self.index = if offset <= 1 { offset } else { -1 };
        self.reserved = pending;
        true
    }

    fn wide_index(&self, origin: i32) -> i32 {
        if self.context.is_null() {
            return 0;
        }
        match origin {
            0 => self.start,
            1 => self.index,
            2 => self.limit,
            3 => 0,
            4 => self.length,
            _ => -1,
        }
    }

    unsafe fn wide_step(&mut self, direction: i32, big_endian: bool) -> i32 {
        if self.context.is_null()
            || self.start < 0
            || !(self.start..=self.limit).contains(&self.index)
        {
            return -1;
        }
        if direction < 0 {
            if self.index == self.start {
                return -1;
            }
            self.index -= 1;
        } else if self.index == self.limit {
            return -1;
        }
        let unit = self
            .context
            .cast::<u16>()
            .add(self.index as usize)
            .read_unaligned();
        if direction > 0 {
            self.index += 1;
        }
        if big_endian {
            u16::from_be(unit) as i32
        } else {
            unit as i32
        }
    }
}

unsafe extern "win64" fn iter_index<const MODE: u8>(p: *mut UCharIterator, origin: i32) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        let value = it.utf8_index(origin);
        p.write_unaligned(it);
        value
    } else {
        it.wide_index(origin)
    }
}

unsafe extern "win64" fn iter_move<const MODE: u8>(
    p: *mut UCharIterator,
    delta: i32,
    origin: i32,
) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    let value = if MODE == ITER_UTF8 {
        it.utf8_move(delta, origin)
    } else {
        let base = it.wide_index(origin);
        if base < 0 || it.start < 0 || it.start > it.limit {
            return -1;
        }
        it.index = base.saturating_add(delta).clamp(it.start, it.limit);
        it.index
    };
    p.write_unaligned(it);
    value
}

unsafe extern "win64" fn iter_has_next<const MODE: u8>(p: *mut UCharIterator) -> i8 {
    if p.is_null() {
        return 0;
    }
    let it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        (it.start < it.limit || it.reserved != 0) as i8
    } else {
        (it.index < it.limit) as i8
    }
}

unsafe extern "win64" fn iter_has_previous<const MODE: u8>(p: *mut UCharIterator) -> i8 {
    if p.is_null() {
        return 0;
    }
    let it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        (it.start > 0) as i8
    } else {
        (it.index > it.start) as i8
    }
}

unsafe extern "win64" fn iter_step<const MODE: u8, const DIR: i32>(p: *mut UCharIterator) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    let value = if MODE != ITER_UTF8 {
        it.wide_step(DIR, MODE == ITER_BIG_ENDIAN)
    } else if DIR < 0 {
        it.utf8_backward(false)
    } else {
        it.utf8_forward(false)
    };
    if DIR != 0 {
        p.write_unaligned(it);
    }
    value
}

unsafe extern "win64" fn iter_state<const MODE: u8>(p: *const UCharIterator) -> u32 {
    if p.is_null() {
        return u32::MAX;
    }
    let it = p.read_unaligned();
    if it.context.is_null() {
        u32::MAX
    } else if MODE == ITER_UTF8 {
        ((it.start as u32) << 1) | (it.reserved != 0) as u32
    } else {
        it.index as u32
    }
}

unsafe extern "win64" fn iter_restore<const MODE: u8>(
    p: *mut UCharIterator,
    state: u32,
    status: *mut i32,
) {
    if p.is_null() || status.is_null() || u_failure(read_err(status)) {
        return;
    }
    let mut it = p.read_unaligned();
    if it.context.is_null() {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    }
    let valid = if MODE == ITER_UTF8 {
        it.utf8_restore(state)
    } else if state <= i32::MAX as u32 && (it.start..=it.limit).contains(&(state as i32)) {
        it.index = state as i32;
        true
    } else {
        false
    };
    if valid {
        p.write_unaligned(it);
    } else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
    }
}

unsafe fn init_iterator<const MODE: u8>(p: *mut UCharIterator, s: *const c_void, length: i32) {
    if p.is_null() {
        return;
    }
    let callbacks = [
        iter_index::<MODE> as *const () as usize,
        iter_move::<MODE> as *const () as usize,
        iter_has_next::<MODE> as *const () as usize,
        iter_has_previous::<MODE> as *const () as usize,
        iter_step::<MODE, 0> as *const () as usize,
        iter_step::<MODE, 1> as *const () as usize,
        iter_step::<MODE, -1> as *const () as usize,
        0,
        iter_state::<MODE> as *const () as usize,
        iter_restore::<MODE> as *const () as usize,
    ];
    for addr in callbacks.into_iter().filter(|&addr| addr != 0) {
        crate::register_native_va(addr as u64, addr);
    }
    let count = if s.is_null() || (MODE == ITER_BIG_ENDIAN && length >= 0 && length % 2 != 0) {
        Err(U_ILLEGAL_ARGUMENT_ERROR)
    } else if MODE == ITER_UTF8 {
        checked_text_len(s.cast::<u8>(), length)
    } else {
        let units = if MODE == ITER_BIG_ENDIAN && length >= 0 {
            length / 2
        } else {
            length
        };
        checked_text_len(s.cast::<u16>(), units)
    };
    let valid = count.is_ok();
    let limit = count.unwrap_or_default() as i32;
    p.write_unaligned(UCharIterator {
        context: if valid { s } else { std::ptr::null() },
        length: if MODE == ITER_UTF8 && limit > 1 {
            -1
        } else {
            limit
        },
        start: 0,
        index: 0,
        limit,
        reserved: 0,
        padding: 0,
        callbacks,
    });
}

pub unsafe extern "win64" fn uiter_setString(iter: *mut UCharIterator, s: *const u16, length: i32) {
    init_iterator::<ITER_UTF16>(iter, s.cast(), length);
}

pub unsafe extern "win64" fn uiter_setUTF16BE(
    iter: *mut UCharIterator,
    s: *const c_char,
    length: i32,
) {
    init_iterator::<ITER_BIG_ENDIAN>(iter, s.cast(), length);
}

pub unsafe extern "win64" fn uiter_setUTF8(
    iter: *mut UCharIterator,
    s: *const c_char,
    length: i32,
) {
    init_iterator::<ITER_UTF8>(iter, s.cast(), length);
}

// Consumers must also work with guest-provided iterators. Only access their
// documented callback slots, always using the guest dispatch and EH barrier.
unsafe fn iterator_callback(iter: *const UCharIterator, slot: usize) -> usize {
    if iter.is_null() {
        return 0;
    }
    std::ptr::addr_of!((*iter).callbacks)
        .cast::<usize>()
        .add(slot)
        .read_unaligned()
}

unsafe fn iterator_call(iter: *mut UCharIterator, slot: usize) -> i32 {
    let addr = iterator_callback(iter, slot);
    if addr == 0 {
        return -1;
    }
    let value = crate::call_guest8(addr, iter as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
    if (0..=0xffff).contains(&value) {
        value
    } else {
        -1
    }
}

pub unsafe extern "win64" fn uiter_getState(iter: *const UCharIterator) -> u32 {
    let addr = iterator_callback(iter, ITER_GET_STATE);
    if addr == 0 {
        return u32::MAX;
    }
    crate::call_guest8(addr, iter as u64, 0, 0, 0, 0, 0, 0, 0) as u32
}

pub unsafe extern "win64" fn uiter_setState(
    iter: *mut UCharIterator,
    state: u32,
    status: *mut i32,
) {
    if status.is_null() || u_failure(read_err(status)) {
        return;
    }
    if iter.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    let addr = iterator_callback(iter, ITER_SET_STATE);
    if addr == 0 {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    }
    crate::call_guest8(
        addr,
        iter as u64,
        state as u64,
        status as u64,
        0,
        0,
        0,
        0,
        0,
    );
}

unsafe fn iterator_move_by(iter: *mut UCharIterator, delta: i32, origin: i32) {
    let addr = iterator_callback(iter, ITER_MOVE);
    if addr != 0 {
        crate::call_guest8(
            addr,
            iter as u64,
            delta as u32 as u64,
            origin as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

pub unsafe extern "win64" fn uiter_current32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_CURRENT);
    if (0xd800..=0xdbff).contains(&c) {
        iterator_move_by(iter, 1, 1);
        let trail = iterator_call(iter, ITER_CURRENT);
        iterator_move_by(iter, -1, 1);
        if (0xdc00..=0xdfff).contains(&trail) {
            return join_surrogates(c as u16, trail as u16);
        }
    } else if (0xdc00..=0xdfff).contains(&c) {
        let lead = iterator_call(iter, ITER_PREVIOUS);
        if lead >= 0 {
            iterator_move_by(iter, 1, 1);
            if (0xd800..=0xdbff).contains(&lead) {
                return join_surrogates(lead as u16, c as u16);
            }
        }
    }
    c
}

pub unsafe extern "win64" fn uiter_next32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_NEXT);
    if (0xd800..=0xdbff).contains(&c) {
        let trail = iterator_call(iter, ITER_NEXT);
        if (0xdc00..=0xdfff).contains(&trail) {
            return join_surrogates(c as u16, trail as u16);
        }
        if trail >= 0 {
            iterator_move_by(iter, -1, 1);
        }
    }
    c
}

pub unsafe extern "win64" fn uiter_previous32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_PREVIOUS);
    if (0xdc00..=0xdfff).contains(&c) {
        let lead = iterator_call(iter, ITER_PREVIOUS);
        if (0xd800..=0xdbff).contains(&lead) {
            return join_surrogates(lead as u16, c as u16);
        }
        if lead >= 0 {
            iterator_move_by(iter, 1, 1);
        }
    }
    c
}

unsafe fn iter_order_unit(iter: *mut UCharIterator, unit: i32, previous: i32) -> i32 {
    if ((0xd800..=0xdbff).contains(&unit)
        && (0xdc00..=0xdfff).contains(&iterator_call(iter, ITER_CURRENT)))
        || ((0xdc00..=0xdfff).contains(&unit) && (0xd800..=0xdbff).contains(&previous))
    {
        unit
    } else {
        unit - 0x2800
    }
}

pub unsafe extern "win64" fn u_strCompareIter(
    a: *mut UCharIterator,
    b: *mut UCharIterator,
    code_point_order: i8,
) -> i32 {
    if a == b {
        return 0;
    }
    // UITER_START = 0. A provider is allowed to restrict the iteration range.
    iterator_move_by(a, 0, 0);
    iterator_move_by(b, 0, 0);
    let mut previous = -1;
    loop {
        let x = iterator_call(a, ITER_NEXT);
        let y = iterator_call(b, ITER_NEXT);
        if x != y {
            if code_point_order != 0 && x >= 0xd800 && y >= 0xd800 {
                return iter_order_unit(a, x, previous) - iter_order_unit(b, y, previous);
            }
            return x - y;
        }
        if x < 0 {
            return 0;
        }
        previous = x;
    }
}

// UTF-8 macro support. These entry points receive the byte already fetched
// by the calling macro, with the index just past it (next) or on it (prev).
fn utf8_error(strict: i8, width: usize) -> i32 {
    match strict {
        -3 => 0xfffd,
        ..=-1 => -1,
        _ => match width {
            1 => 0x15,
            2 => 0x9f,
            3 => 0xffff,
            _ => 0x10ffff,
        },
    }
}

fn utf8_result(cp: i32, strict: i8, width: usize) -> i32 {
    let noncharacter = (0xfdd0..=0xfdef).contains(&cp) || (cp & 0xfffe) == 0xfffe;
    if cp < 0 || (strict > 0 && noncharacter) {
        utf8_error(strict, width)
    } else {
        cp
    }
}

pub unsafe extern "win64" fn utf8_nextCharSafeBody(
    s: *const u8,
    index: *mut i32,
    length: i32,
    lead: i32,
    strict: i8,
) -> i32 {
    if s.is_null() || index.is_null() || !(0xc2..=0xf4).contains(&lead) {
        return utf8_error(strict, 1);
    }
    let i = index.read_unaligned();
    let end = if length < 0 { i32::MAX } else { length };
    if i < 0 || i >= end {
        return utf8_error(strict, 1);
    }
    let (cp, width) = decode_utf8_tail(
        lead as u8,
        s.add(i as usize),
        (end - i) as usize,
        strict == -2,
    );
    index.write_unaligned(i + (width - 1) as i32);
    utf8_result(cp, strict, width)
}

// There can be at most three trail bytes. Decode the candidate prefix up to
// the supplied byte, rejecting an extra trail after a complete sequence.
unsafe fn utf8_previous(
    s: *const u8,
    start: i32,
    i: i32,
    trail: i32,
    allow_surrogates: bool,
) -> (i32, i32) {
    if s.is_null() || start < 0 || i <= start || !(0x80..=0xbf).contains(&trail) {
        return (-1, i);
    }
    let mut bytes = [0u8; 4];
    bytes[3] = trail as u8;
    for n in 1..=(i - start).min(3) {
        let candidate = i - n;
        let lead = s.add(candidate as usize).read_unaligned();
        let pos = 3 - n as usize;
        if (0x80..=0xbf).contains(&lead) {
            bytes[pos] = lead;
            continue;
        }
        let (cp, width) = decode_utf8_tail(
            lead,
            bytes.as_ptr().add(pos + 1),
            n as usize,
            allow_surrogates && n == 2,
        );
        if width == n as usize + 1 {
            return (cp, candidate);
        }
        break;
    }
    (-1, i)
}

pub unsafe extern "win64" fn utf8_prevCharSafeBody(
    s: *const u8,
    start: i32,
    index: *mut i32,
    trail: i32,
    strict: i8,
) -> i32 {
    if index.is_null() {
        return utf8_error(strict, 1);
    }
    let i = index.read_unaligned();
    let (cp, pos) = utf8_previous(s, start, i, trail, strict == -2);
    index.write_unaligned(pos);
    utf8_result(cp, strict, (i - pos) as usize + 1)
}

pub unsafe extern "win64" fn utf8_back1SafeBody(s: *const u8, start: i32, i: i32) -> i32 {
    if s.is_null() || start < 0 || i <= start {
        return i;
    }
    let trail = s.add(i as usize).read_unaligned();
    utf8_previous(s, start, i, trail as i32, false).1
}

pub unsafe extern "win64" fn utf8_appendCharSafeBody(
    s: *mut u8,
    i: i32,
    capacity: i32,
    cp: i32,
    is_error: *mut i8,
) -> i32 {
    let available = if !s.is_null() && i >= 0 && i < capacity {
        (capacity - i) as usize
    } else {
        0
    };
    let mut bytes = [0; 4];
    let mut width = if char::from_u32(cp as u32).is_some() {
        encode_multibyte(cp, &mut bytes)
    } else {
        0
    };
    if width == 0 || width > available {
        if !is_error.is_null() {
            is_error.write_unaligned(1);
            return i;
        }
        // The original UTF8_APPEND_CHAR_SAFE macro has no error/status
        // argument. It encodes an error marker that fits in the space left.
        width = match available {
            0 => return i,
            1 => {
                bytes[0] = 0x15;
                1
            }
            2 => encode_multibyte(0x9f, &mut bytes),
            _ => encode_multibyte(0xffff, &mut bytes),
        };
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), s.add(i as usize), width);
    i + width as i32
}

// Invariant-text escapes and callback-backed Unicode escapes share a bounded
// parser. The public offset is committed only once parsing has succeeded.
fn escape_piece(at: &mut impl FnMut(usize) -> Option<u16>, start: usize) -> Option<(i32, usize)> {
    let first = at(start)?;
    let mut i = start + 1;
    let kind = u8::try_from(first).ok();
    let (base, min, max, braced) = match kind {
        Some(b'u') => (16, 4, 4, false),
        Some(b'U') => (16, 8, 8, false),
        Some(b'x') if at(i) == Some(b'{' as u16) => {
            i += 1;
            // ICU's eight-character scan includes the closing brace.
            (16, 1, 7, true)
        }
        Some(b'x') => (16, 1, 2, false),
        Some(b'0'..=b'7') => {
            i -= 1;
            (8, 1, 3, false)
        }
        _ => {
            let cp = match kind {
                Some(b'a') => 7,
                Some(b'b') => 8,
                Some(b't') => 9,
                Some(b'n') => 10,
                Some(b'v') => 11,
                Some(b'f') => 12,
                Some(b'r') => 13,
                Some(b'e') => 27,
                Some(b'c') => {
                    if let Some(unit) = at(i) {
                        i += 1;
                        let mut cp = unit as i32;
                        if is_lead(unit) {
                            if let Some(trail) = at(i).filter(|&u| is_trail(u)) {
                                cp = join_surrogates(unit, trail);
                                i += 1;
                            }
                        }
                        cp & 31
                    } else {
                        first as i32
                    }
                }
                _ => first as i32,
            };
            return Some((cp, i));
        }
    };
    let digits = i;
    let mut cp = 0u32;
    while i - digits < max {
        let Some(unit) = at(i) else { break };
        let Some(digit) = char::from_u32(unit as u32).and_then(|ch| ch.to_digit(base)) else {
            break;
        };
        cp = cp * base + digit;
        i += 1;
    }
    if i - digits < min || cp > 0x10ffff {
        return None;
    }
    if braced {
        if at(i) != Some(b'}' as u16) {
            return None;
        }
        i += 1;
    }
    Some((cp as i32, i))
}

fn unescape_one(mut at: impl FnMut(usize) -> Option<u16>, start: usize) -> Option<(i32, usize)> {
    let (cp, end) = escape_piece(&mut at, start)?;
    if (0xd800..=0xdbff).contains(&cp) {
        // Inspect only one more escape. Recursive lookahead on a long run of
        // lead surrogates is unnecessary and would exhaust the host stack.
        let next = match at(end) {
            Some(u) if u == b'\\' as u16 => escape_piece(&mut at, end + 1),
            Some(u) => Some((u as i32, end + 1)),
            None => None,
        };
        if let Some((trail @ 0xdc00..=0xdfff, after)) = next {
            return Some((join_surrogates(cp as u16, trail as u16), after));
        }
    }
    Some((cp, end))
}

pub unsafe extern "win64" fn u_unescapeAt(
    char_at: usize,
    offset: *mut i32,
    length: i32,
    context: *mut c_void,
) -> i32 {
    if char_at == 0 || offset.is_null() || length <= 0 {
        return -1;
    }
    let start = offset.read_unaligned();
    if start < 0 || start >= length {
        return -1;
    }
    let at = |i: usize| {
        (i < length as usize)
            .then(|| crate::call_guest8(char_at, i as u64, context as u64, 0, 0, 0, 0, 0, 0) as u16)
    };
    if let Some((cp, end)) = unescape_one(at, start as usize) {
        offset.write_unaligned(end as i32);
        cp
    } else {
        -1
    }
}

pub unsafe extern "win64" fn u_unescape(src: *const c_char, dest: *mut u16, dest_cap: i32) -> i32 {
    let cap = if dest.is_null() {
        0
    } else {
        dest_cap.max(0) as usize
    };
    let at = |i: usize| {
        if src.is_null() {
            return None;
        }
        let b = src.add(i).read_unaligned() as u8;
        (b != 0).then_some(b as u16)
    };
    let mut i = 0;
    let mut needed = 0;
    while let Some(u) = at(i) {
        i += 1;
        let cp = if u == b'\\' as u16 {
            let Some((cp, after)) = unescape_one(at, i) else {
                if cap > 0 {
                    dest.write_unaligned(0);
                }
                return 0;
            };
            i = after;
            cp
        } else {
            u as i32
        };
        if cp > 0xffff {
            if needed + 2 <= cap {
                dest.add(needed)
                    .write_unaligned((0xd7c0 + (cp >> 10)) as u16);
                dest.add(needed + 1)
                    .write_unaligned(0xdc00 | (cp as u16 & 0x3ff));
            }
            needed += 2;
        } else {
            if needed < cap {
                dest.add(needed).write_unaligned(cp as u16);
            }
            needed += 1;
        }
    }
    if needed < cap {
        dest.add(needed).write_unaligned(0);
    }
    i32::try_from(needed).unwrap_or(0)
}

// Dotted-decimal version strings. The wire representation is four unsigned
// bytes. Text always includes the major and minor fields.
fn parse_version(at: impl Fn(usize) -> u8) -> [u8; 4] {
    let mut fields = [0; 4];
    let mut i = 0;
    for field in &mut fields {
        while matches!(at(i), b' ' | b'\t'..=b'\r') {
            i += 1;
        }
        let sign = at(i);
        if matches!(sign, b'+' | b'-') {
            i += 1;
        }
        let start = i;
        let mut n = 0u32;
        let mut overflow = false;
        while let byte @ b'0'..=b'9' = at(i) {
            let digit = (byte - b'0') as u32;
            if let Some(v) = n.checked_mul(10).and_then(|v| v.checked_add(digit)) {
                n = v;
            } else {
                overflow = true;
            }
            i += 1;
        }
        if i == start {
            break;
        }
        *field = if overflow {
            u8::MAX
        } else if sign == b'-' {
            n.wrapping_neg() as u8
        } else {
            n as u8
        };
        if at(i) != b'.' {
            break;
        }
        i += 1;
    }
    fields
}

pub unsafe extern "win64" fn u_versionFromString(version: *mut u8, text: *const c_char) {
    if !version.is_null() {
        let fields = if text.is_null() {
            [0; 4]
        } else {
            parse_version(|i| text.add(i).read_unaligned() as u8)
        };
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
}

pub unsafe extern "win64" fn u_versionFromUString(version: *mut u8, text: *const u16) {
    if !version.is_null() {
        // ICU copies at most U_MAX_VERSION_STRING_LENGTH invariant characters.
        let fields = parse_version(|i| {
            if i >= 20 || text.is_null() {
                0
            } else {
                u8::try_from(text.add(i).read_unaligned()).unwrap_or(0)
            }
        });
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
}

pub unsafe extern "win64" fn u_versionToString(version: *const u8, text: *mut c_char) {
    if text.is_null() {
        return;
    }
    if version.is_null() {
        text.write_unaligned(0);
        return;
    }
    let fields = version.cast::<[u8; 4]>().read_unaligned();
    let count = if fields[3] != 0 {
        4
    } else if fields[2] != 0 {
        3
    } else {
        2
    };
    let mut dst = text.cast::<u8>();
    for (i, &value) in fields[..count].iter().enumerate() {
        if i != 0 {
            dst.write_unaligned(b'.');
            dst = dst.add(1);
        }
        if value >= 100 {
            dst.write_unaligned(b'0' + value / 100);
            dst = dst.add(1);
        }
        // ICU tests the remainder after printing hundreds. Thus 101 is
        // rendered as "11", an observable behavior of u_versionToString.
        if value % 100 >= 10 {
            dst.write_unaligned(b'0' + (value / 10) % 10);
            dst = dst.add(1);
        }
        dst.write_unaligned(b'0' + value % 10);
        dst = dst.add(1);
    }
    dst.write_unaligned(0);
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
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    if norm2.is_null()
        || capacity < 0
        || (capacity > 0 && dest.is_null())
        || (!src.is_null() && std::ptr::eq(src, dest))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(normalize) = icu_sym!(
        "unorm2_normalize",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let input = match checked_wide_input(src, length) {
        Ok(units) => units,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        normalize(norm2, input.as_ptr(), input.len() as i32, out, cap, err)
    })
}

pub unsafe extern "win64" fn unorm2_isNormalized(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i8 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if norm2.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_isNormalized",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i8
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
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
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if norm2.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_quickCheck",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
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
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if norm2.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(f) = icu_sym!(
        "unorm2_spanQuickCheckYes",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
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

pub unsafe extern "win64" fn unorm_compare(
    a: *const u16,
    len_a: i32,
    b: *const u16,
    len_b: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if a.is_null() || b.is_null() || len_a < -1 || len_b < -1 {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(compare) = icu_sym!(
        "unorm_compare",
        unsafe extern "C" fn(*const u16, i32, *const u16, i32, u32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let (a, b) = match (checked_wide_input(a, len_a), checked_wide_input(b, len_b)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
    let result = compare(
        a.as_ptr(),
        a.len() as i32,
        b.as_ptr(),
        b.len() as i32,
        options,
        &mut err,
    );
    write_err(status, err);
    result
}

unsafe fn normalization_append(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    normalize_second: bool,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    if norm2.is_null()
        || first_len < -1
        || second_len < -1
        || capacity < 0
        || (first.is_null() && (capacity != 0 || first_len != 0))
        || !text_span(first, capacity as usize, true)
        || (second.is_null() && second_len != 0)
        || (second_len == 0 && first_len > capacity)
        || (!first.is_null() && std::ptr::eq(first, second))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    // ICU binds a writable UnicodeString to first[]. An explicit prefix
    // longer than its capacity cannot be bound for a nonempty append.
    if first_len > capacity {
        if capacity > 0 {
            first.write_unaligned(0);
        }
        write_err(status, U_MEMORY_ALLOCATION_ERROR);
        return 0;
    }
    let first_len = if first_len == -1 {
        match checked_terminated_len(first, capacity as usize) {
            Ok(n) => n as i32,
            Err(err) => {
                write_err(status, err);
                return 0;
            }
        }
    } else {
        first_len
    };
    let (prefix, suffix) = match (
        checked_wide_input(first, first_len),
        checked_wide_input(second, second_len),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
    type Append =
        unsafe extern "C" fn(*const c_void, *mut u16, i32, i32, *const u16, i32, *mut i32) -> i32;
    let append = if normalize_second {
        icu_sym!("unorm2_normalizeSecondAndAppend", Append)
    } else {
        icu_sym!("unorm2_append", Append)
    };
    let Some(append) = append else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    checked_wide_output(first, capacity, &prefix, status, 0, |out, cap, err| {
        append(
            norm2,
            out,
            first_len,
            cap,
            suffix.as_ptr(),
            suffix.len() as i32,
            err,
        )
    })
}

pub unsafe extern "win64" fn unorm2_append(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    status: *mut i32,
) -> i32 {
    normalization_append(
        norm2, first, first_len, capacity, second, second_len, false, status,
    )
}

pub unsafe extern "win64" fn unorm2_normalizeSecondAndAppend(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    status: *mut i32,
) -> i32 {
    normalization_append(
        norm2, first, first_len, capacity, second, second_len, true, status,
    )
}

unsafe fn normalization_decomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    capacity: i32,
    raw: bool,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return -1;
    }
    if norm2.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return -1;
    }
    type Decomposition = unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32;
    let lookup = if raw {
        icu_sym!("unorm2_getRawDecomposition", Decomposition)
    } else {
        icu_sym!("unorm2_getDecomposition", Decomposition)
    };
    let Some(lookup) = lookup else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    checked_wide_output(decomp, capacity, &[], status, -1, |out, cap, err| {
        lookup(norm2, c, out, cap, err)
    })
}

pub unsafe extern "win64" fn unorm2_getRawDecomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    normalization_decomposition(norm2, c, decomp, cap, true, status)
}

pub unsafe extern "win64" fn unorm2_getDecomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    normalization_decomposition(norm2, c, decomp, cap, false, status)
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

// Stateless bidirectional text operations. UAX #9 rule L2 reverses runs at
// each embedding level from the highest down to the lowest odd level.
unsafe fn reorder_bidi_levels(levels: *const u8, length: i32, map: *mut i32, logical: bool) {
    if length <= 0
        || !text_span(levels, length as usize, false)
        || !text_span(map, length as usize, true)
    {
        return;
    }
    let n = length as usize;
    let (mut lowest, mut highest) = (126u8, 0u8);
    for i in 0..n {
        let level = levels.add(i).read_unaligned();
        if level > 126 {
            return; // maximum explicit level 125, plus one implicit level
        }
        lowest = lowest.min(level);
        highest = highest.max(level);
    }
    for i in 0..n {
        map.add(i).write_unaligned(i as i32);
    }
    for level in ((lowest | 1)..=highest).rev() {
        let mut i = 0;
        while i < n {
            if levels.add(i).read_unaligned() < level {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while i < n && levels.add(i).read_unaligned() >= level {
                i += 1;
            }
            if logical {
                // Each stored visual position moves to its reflection in
                // this range. Widen the sum before subtracting the old index.
                let sum = (start + i - 1) as i64;
                for j in start..i {
                    let slot = map.add(j);
                    slot.write_unaligned((sum - slot.read_unaligned() as i64) as i32);
                }
            } else {
                for j in 0..(i - start) / 2 {
                    let (a, b) = (map.add(start + j), map.add(i - 1 - j));
                    let old = a.read_unaligned();
                    a.write_unaligned(b.read_unaligned());
                    b.write_unaligned(old);
                }
            }
        }
    }
}

pub unsafe extern "win64" fn ubidi_reorderLogical(levels: *const u8, length: i32, map: *mut i32) {
    reorder_bidi_levels(levels, length, map, true);
}

pub unsafe extern "win64" fn ubidi_reorderVisual(levels: *const u8, length: i32, map: *mut i32) {
    reorder_bidi_levels(levels, length, map, false);
}

pub unsafe extern "win64" fn ubidi_invertMap(src: *const i32, dest: *mut i32, length: i32) {
    if dest.is_null() || length <= 0 || !text_span(src, length as usize, false) {
        return;
    }
    // The destination has max(src) + 1 elements. Insertions and deletions
    // allow this to differ from the source length in either direction.
    let mut max = -1;
    for i in 0..length as usize {
        let index = src.add(i).read_unaligned();
        if index < -1 || index == i32::MAX {
            return;
        }
        max = max.max(index);
    }
    if !text_span(dest, (max + 1) as usize, true) {
        return;
    }
    for i in 0..(max + 1) as usize {
        dest.add(i).write_unaligned(-1); // UBIDI_MAP_NOWHERE
    }
    for i in (0..length as usize).rev() {
        let index = src.add(i).read_unaligned();
        if (0..=max).contains(&index) {
            dest.add(index as usize).write_unaligned(i as i32);
        }
    }
}

fn bidi_format_control(c: i32) -> bool {
    // ICU's reordering option also removes the join controls. Its set is
    // different from the Unicode Bidi_Control binary property.
    matches!(c, 0x200c..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
}

unsafe fn previous_utf16_point(s: *const u16, end: usize) -> (i32, usize) {
    let last = s.add(end - 1).read_unaligned();
    if end >= 2 && is_trail(last) {
        let lead = s.add(end - 2).read_unaligned();
        if is_lead(lead) {
            return (join_surrogates(lead, last), end - 2);
        }
    }
    (last as i32, end - 1)
}

pub unsafe extern "win64" fn ubidi_writeReverse(
    src: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    options: u16,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if src.is_null() || length < -1 || capacity < 0 || (capacity != 0 && dest.is_null()) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let n = match checked_text_len(src, length) {
        Ok(n) => n,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    if !text_span(dest, capacity as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    if overlapping_wide(src, n, dest, capacity as usize)
        || (std::ptr::eq(src, dest) && (capacity != 0 || length > 0))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let keep_marks = options & 1 != 0;
    let mirror = options & 2 != 0;
    let remove = options & 8 != 0;
    let mut needed = n;
    if remove {
        for i in 0..n {
            if bidi_format_control(src.add(i).read_unaligned() as i32) {
                needed -= 1;
            }
        }
    }
    if needed > capacity as usize {
        write_err(status, U_BUFFER_OVERFLOW_ERROR);
        return needed as i32;
    }
    let category = icu_sym!("u_charType", unsafe extern "C" fn(i32) -> i8);
    let mapping = icu_sym!("u_charMirror", unsafe extern "C" fn(i32) -> i32);
    if (keep_marks && category.is_none()) || (mirror && mapping.is_none()) {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    }
    let mut out = Transcode {
        dest,
        capacity: needed,
        needed: 0,
        subchar: -1,
        substitutions: 0,
    };
    let mut end = n;
    while end > 0 {
        let (mut cp, mut start) = previous_utf16_point(src, end);
        while keep_marks && start > 0 && category.is_some_and(|get| matches!(get(cp), 6..=8)) {
            (cp, start) = previous_utf16_point(src, start);
        }
        if !remove || !bidi_format_control(cp) {
            let marks = start + if cp > 0xffff { 2 } else { 1 };
            out.push_point(if mirror {
                mapping.map_or(cp, |get| get(cp))
            } else {
                cp
            });
            for i in marks..end {
                out.push(src.add(i).read_unaligned());
            }
        }
        end = start;
    }
    if needed == capacity as usize {
        err = U_STRING_NOT_TERMINATED_WARNING;
    } else {
        dest.add(needed).write_unaligned(0);
        if err == U_STRING_NOT_TERMINATED_WARNING {
            err = U_ZERO_ERROR;
        }
    }
    write_err(status, err);
    needed as i32
}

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

    #[repr(align(8))]
    struct OddBuffer([u8; 96]);

    impl OddBuffer {
        // Force odd addresses for the data, length, status and saved pointers.
        unsafe fn put<T: Copy>(&mut self, values: &[T]) -> *mut T {
            assert!(std::mem::size_of_val(values) < self.0.len());
            let ptr = self.0.as_mut_ptr().add(1).cast::<T>();
            assert_eq!(ptr as usize % 2, 1);
            for (i, &value) in values.iter().enumerate() {
                ptr.add(i).write_unaligned(value);
            }
            ptr
        }
    }

    #[test]
    fn icu_code_point_search_distinguishes_pairs_from_lone_surrogates() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let s = buf.put(&[0xd83du16, 0xde3a, 0x41, 0xd83d, 0xde3a, 0, 0xde3a, 0xd83d]);
            assert_eq!(u_strchr32(s, 0x1f63a), s);
            assert_eq!(u_strrchr32(s, 0x1f63a), s.add(3));
            assert_eq!(u_strrchr32(s, 0), s.add(5));
            assert!(u_strchr(s, 0xd83d).is_null());
            assert!(u_strrchr(s, 0xde3a).is_null());
            assert!(u_strchr32(s, 0x110000).is_null());
            assert!(u_strrchr32(s, -1).is_null());
            assert_eq!(u_memchr32(s, 0xd83d, 1), s);
            assert!(u_memchr32(s, 0x1f63a, 1).is_null());
            assert_eq!(u_memchr(s, 0xde3a, 8), s.add(6));
            assert_eq!(u_memrchr32(s, 0xd83d, 8), s.add(7));
            assert_eq!(u_memrchr(s, 0xde3a, 8), s.add(6));
            assert_eq!(u_strFindFirst(s, 8, s.add(1), 1), s.add(6));
            assert_eq!(u_strFindLast(s, 8, s, 1), s.add(7));
            assert!(u_strFindFirst(s, 5, s.add(1), 2).is_null());
            assert!(u_strFindLast(s, 5, s.add(2), 2).is_null());
            assert_eq!(u_strFindLast(s, -1, s.add(5), -1), s);
            assert_eq!(u_strFindFirst(s, -1, s.add(5), 1), s.add(5));
            assert_eq!(u_countChar32(s, -1), 3);
            assert_eq!(u_countChar32(s, 8), 6);
            assert_eq!(u_strHasMoreChar32Than(s, 8, 5), 1);
            assert_eq!(u_strHasMoreChar32Than(s, 8, 6), 0);
            assert_eq!(u_strHasMoreChar32Than(s, -1, 3), 0);
            assert_eq!(u_strHasMoreChar32Than(s, -1, i32::MAX), 0);
            assert_eq!(u_strHasMoreChar32Than(std::ptr::null(), 0, -1), 1);
        }
    }

    #[test]
    fn icu_code_point_order_respects_count_and_terminators() {
        unsafe {
            let mut a = OddBuffer([0xaa; 96]);
            let mut b = OddBuffer([0xbb; 96]);
            let pair = a.put(&[0xd800u16, 0xdc00, 0]);
            let bmp = b.put(&[0xe000u16, 0]);
            assert!(u_strcmp(pair, bmp) < 0);
            assert!(u_strcmpCodePointOrder(pair, bmp) > 0);
            assert!(u_strncmpCodePointOrder(pair, bmp, 1) < 0);
            assert!(u_strncmpCodePointOrder(pair, bmp, 2) > 0);
            assert_eq!(u_strncmpCodePointOrder(pair, pair, i32::MAX), 0);
            assert_eq!(u_strncmpCodePointOrder(std::ptr::null(), bmp, 0), 0);
            assert!(u_strCompare(pair, 1, bmp, 1, 1) < 0);
            assert!(u_memcmpCodePointOrder(pair, bmp, 2) > 0);
            let a = [0u16, 0xd801];
            let b = [0u16, 0xd800];
            assert_eq!(u_strncmpCodePointOrder(a.as_ptr(), b.as_ptr(), 2), 0);
            assert!(u_memcmpCodePointOrder(a.as_ptr(), b.as_ptr(), 2) > 0);
        }
    }

    #[test]
    fn icu_spans_and_reentrant_tokenizer_return_original_guest_addresses() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let mut set = OddBuffer([0xaa; 96]);
            let mut state = OddBuffer([0xaa; 96]);
            let s = buf.put(&[0xd83du16, 0xde3a, 44, 65, 66, 44, 44, 67, 0]);
            let delimiters = set.put(&[44u16, 0xd83d, 0xde3a, 0]);
            let saved = state.put(&[std::ptr::null_mut::<u16>()]);
            assert_eq!(u_strspn(s, delimiters), 3);
            assert_eq!(u_strcspn(s.add(3), delimiters), 2);
            assert_eq!(u_strpbrk(s.add(3), delimiters), s.add(5));
            assert!(u_strpbrk(s, [0xde3au16, 0].as_ptr()).is_null());
            assert_eq!(u_strtok_r(s, delimiters, saved), s.add(3));
            assert_eq!(saved.read_unaligned(), s.add(6));
            assert_eq!(s.add(5).read_unaligned(), 0);
            assert_eq!(
                u_strtok_r(std::ptr::null_mut(), delimiters, saved),
                s.add(7)
            );
            assert!(saved.read_unaligned().is_null());
            assert!(u_strtok_r(std::ptr::null_mut(), delimiters, saved).is_null());
            assert!(u_strtok_r(s, delimiters, std::ptr::null_mut()).is_null());
            let s = buf.put(&[65u16, 0xd83d, 0xde3a, 66, 0]);
            assert_eq!(u_strtok_r(s, delimiters, saved), s);
            assert_eq!(saved.read_unaligned(), s.add(2));
            assert_eq!(s.add(1).read_unaligned(), 0);
            assert_eq!(s.add(2).read_unaligned(), 0xde3a);
        }
    }

    #[test]
    fn icu_utf32_substitution_preflight_and_unaligned_outputs() {
        unsafe {
            let (mut src, mut dst, mut counts) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = src.put(&[65u16, 0xd83d, 0xde3a, 0xd800, 0, 0xdc00]);
            let d = dst.put(&[-1i32; 7]);
            let len = counts.put(&[-9i32, -9, 0]);
            let subs = len.add(1);
            let err = len.add(2);
            assert!(
                u_strToUTF32WithSub(std::ptr::null_mut(), 0, len, s, 6, 0xfffd, subs, err,)
                    .is_null()
            );
            assert_eq!(len.read_unaligned(), 5);
            assert_eq!(subs.read_unaligned(), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            // Incoming failures short-circuit and keep all outputs untouched.
            len.write_unaligned(99);
            assert!(u_strToUTF32WithSub(d, 6, len, s, 6, 0xfffd, subs, err).is_null());
            assert_eq!(len.read_unaligned(), 99);
            assert_eq!(d.read_unaligned(), -1);
            err.write_unaligned(0);
            assert_eq!(u_strToUTF32WithSub(d, 5, len, s, 6, 0xfffd, subs, err), d);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            for (i, cp) in [65, 0x1f63a, 0xfffd, 0, 0xfffd, -1].into_iter().enumerate() {
                assert_eq!(d.add(i).read_unaligned(), cp);
            }
            assert_eq!(u_strToUTF32WithSub(d, 6, len, s, -1, 0xfffd, subs, err), d);
            assert_eq!(err.read_unaligned(), U_ZERO_ERROR);
            assert_eq!(len.read_unaligned(), 3);
            assert_eq!(subs.read_unaligned(), 1);
            assert_eq!(d.add(3).read_unaligned(), 0);
            assert!(u_strToUTF32(d, 6, len, s, 6, err).is_null());
            assert_eq!(err.read_unaligned(), U_INVALID_CHAR_FOUND);
            assert_eq!(len.read_unaligned(), 3);
        }
    }

    #[test]
    fn icu_utf32_rejects_invalid_arguments_and_never_splits_pairs() {
        unsafe {
            let mut buf = OddBuffer([0; 96]);
            let s = buf.put(&[0x1f63ai32, -1, 0xd800, 0x110000]);
            let mut dest = [0xaaaau16; 10];
            let d = dest.as_mut_ptr();
            let (mut n, mut subs, mut err) = (123, 456, U_ZERO_ERROR);
            assert_eq!(
                u_strFromUTF32WithSub(d, 1, &mut n, s, 1, -1, &mut subs, &mut err),
                d
            );
            assert_eq!(
                (err, n, subs, dest[0]),
                (U_BUFFER_OVERFLOW_ERROR, 2, 0, 0xaaaa)
            );
            err = U_USING_DEFAULT_WARNING;
            u_strFromUTF32WithSub(d, 9, &mut n, s, 4, 0x10000, &mut subs, &mut err);
            assert_eq!((err, n, subs), (U_USING_DEFAULT_WARNING, 8, 3));
            assert_eq!(
                dest,
                [0xd83d, 0xde3a, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0, 0xaaaa]
            );
            for (cap, src, len, sub) in [
                (-1, s.cast_const(), 0, 0),
                (3, std::ptr::null(), -1, -1),
                (3, s.cast_const(), -2, -1),
                (3, s.cast_const(), 1, 0xdfff),
                (3, s.cast_const(), 1, 0x110000),
            ] {
                err = 0;
                assert!(
                    u_strFromUTF32WithSub(d, cap, &mut n, src, len, sub, &mut subs, &mut err)
                        .is_null()
                );
                assert_eq!((err, n, subs), (U_ILLEGAL_ARGUMENT_ERROR, 8, 3));
            }
            err = 0;
            assert!(u_strFromUTF32(d, 9, &mut n, s, 4, &mut err).is_null());
            assert_eq!(err, U_INVALID_CHAR_FOUND);
            err = 0;
            assert!(u_strFromUTF32(
                std::ptr::null_mut(),
                0,
                &mut n,
                std::ptr::null(),
                0,
                &mut err
            )
            .is_null());
            assert_eq!((err, n), (U_STRING_NOT_TERMINATED_WARNING, 0));
        }
    }

    #[test]
    fn icu_java_modified_utf8_encodes_code_units_and_embedded_nul() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let input = [65u16, 0, 0xd83d, 0xde3a, 0xd800];
            let s = buf.put(&input);
            let mut bytes = [0xaau8; 16];
            let d = bytes.as_mut_ptr().cast::<c_char>();
            let (mut n, mut subs, mut err) = (0, 0, U_ZERO_ERROR);
            assert_eq!(u_strToJavaModifiedUTF8(d, 5, &mut n, s, 5, &mut err), d);
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 12));
            assert_eq!(&bytes[..6], &[65, 0xc0, 0x80, 0xaa, 0xaa, 0xaa]);
            err = 0;
            u_strToJavaModifiedUTF8(d, 16, &mut n, s, 5, &mut err);
            assert_eq!((err, n), (0, 12));
            assert_eq!(
                &bytes[..13],
                b"A\xc0\x80\xed\xa0\xbd\xed\xb8\xba\xed\xa0\x80\0"
            );
            let out = buf.put(&[0xaaaau16; 7]);
            assert_eq!(
                u_strFromJavaModifiedUTF8WithSub(out, 6, &mut n, d, -1, -1, &mut subs, &mut err),
                out
            );
            assert_eq!((err, n, subs), (0, 5, 0));
            for (i, value) in input.into_iter().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), value);
            }
            assert_eq!(out.add(5).read_unaligned(), 0);
            assert_eq!(out.add(6).read_unaligned(), 0xaaaa);
            let four = b"\xf0\x9f\x98\xba".as_ptr().cast::<c_char>();
            u_strFromJavaModifiedUTF8WithSub(out, 6, &mut n, four, 4, 0xfffd, &mut subs, &mut err);
            assert_eq!((err, n, subs, out.read_unaligned()), (0, 1, 1, 0xfffd));
            u_strFromJavaModifiedUTF8WithSub(out, 0, &mut n, four, 4, 0x10000, &mut subs, &mut err);
            assert_eq!((err, n, subs), (U_BUFFER_OVERFLOW_ERROR, 1, 1));
            err = 0;
            assert!(u_strFromJavaModifiedUTF8WithSub(
                out, 6, &mut n, four, 4, -1, &mut subs, &mut err
            )
            .is_null());
            assert_eq!((err, subs), (U_INVALID_CHAR_FOUND, 0));
        }
    }

    #[test]
    fn icu_utf8_strict_and_lenient_inputs_have_distinct_contracts() {
        unsafe {
            let bytes = [0xc0u8, 0x80, 0xe2, 0x82, 0];
            let src = bytes.as_ptr().cast::<c_char>();
            let mut dest = [0xaaaau16; 5];
            let d = dest.as_mut_ptr();
            let (mut n, mut subs, mut err) = (0, 0, U_ZERO_ERROR);
            u_strFromUTF8WithSub(d, 4, &mut n, src, 4, 0xfffd, &mut subs, &mut err);
            assert_eq!((err, n, subs), (0, 3, 3));
            assert_eq!(dest, [0xfffd, 0xfffd, 0xfffd, 0, 0xaaaa]);
            assert!(u_strFromUTF8Lenient(d, 3, &mut n, src, 4, &mut err).is_null());
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 4));
            err = 0;
            assert_eq!(u_strFromUTF8Lenient(d, 4, &mut n, src, 4, &mut err), d);
            assert_eq!((err, n), (0, 2));
            assert_eq!(&dest[..3], &[0, 0xfffd, 0]);
            let cp = [0xd83du16, 0xde3a];
            let mut output = [0xaau8; 4];
            u_strToUTF8(
                output.as_mut_ptr().cast(),
                3,
                &mut n,
                cp.as_ptr(),
                2,
                &mut err,
            );
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 4));
            assert_eq!(output, [0xaa; 4]);
        }
    }

    #[test]
    fn icu_utf8_iteration_handles_maximal_prefixes_and_legacy_errors() {
        unsafe {
            let mut storage = OddBuffer([0; 96]);
            let i = storage.put(&[1i32]);
            let s = [0xf0u8, 0x9f, 0x98, 0xba, 0];
            assert_eq!(utf8_nextCharSafeBody(s.as_ptr(), i, -1, 0xf0, -1), 0x1f63a);
            assert_eq!(i.read_unaligned(), 4);
            i.write_unaligned(3);
            assert_eq!(utf8_prevCharSafeBody(s.as_ptr(), 0, i, 0xba, -1), 0x1f63a);
            assert_eq!(i.read_unaligned(), 0);
            assert_eq!(utf8_back1SafeBody(s.as_ptr(), 0, 2), 0);
            assert_eq!(utf8_back1SafeBody(s.as_ptr(), 1, 3), 3);
            for (length, strict, expected) in
                [(1, 0, 0x15), (2, 0, 0x9f), (3, 1, 0xffff), (3, -3, 0xfffd)]
            {
                i.write_unaligned(1);
                assert_eq!(
                    utf8_nextCharSafeBody(s.as_ptr(), i, length, 0xf0, strict),
                    expected
                );
                assert_eq!(i.read_unaligned(), length);
            }
            let surrogate = [0xedu8, 0xa0, 0x80];
            i.write_unaligned(1);
            assert_eq!(
                utf8_nextCharSafeBody(surrogate.as_ptr(), i, 3, 0xed, -1),
                -1
            );
            assert_eq!(i.read_unaligned(), 1);
            assert_eq!(
                utf8_nextCharSafeBody(surrogate.as_ptr(), i, 3, 0xed, -2),
                0xd800
            );
            assert_eq!(i.read_unaligned(), 3);
            i.write_unaligned(1);
            assert_eq!(
                utf8_prevCharSafeBody(surrogate.as_ptr(), 0, i, 0xa0, -2),
                -1
            );
            assert_eq!(i.read_unaligned(), 1);
            i.write_unaligned(2);
            assert_eq!(
                utf8_prevCharSafeBody(surrogate.as_ptr(), 0, i, 0x80, -2),
                0xd800
            );
            assert_eq!(i.read_unaligned(), 0);
            let noncharacter = [0xefu8, 0xb7, 0x90];
            i.write_unaligned(1);
            assert_eq!(
                utf8_nextCharSafeBody(noncharacter.as_ptr(), i, 3, 0xef, 1),
                0xffff
            );
            assert_eq!(i.read_unaligned(), 3);
        }
    }

    #[test]
    fn icu_utf8_append_honors_capacity_and_legacy_marker_mode() {
        unsafe {
            let mut bytes = [0xaau8; 6];
            let mut error = 0;
            let s = bytes.as_mut_ptr();
            assert_eq!(utf8_appendCharSafeBody(s, 1, 4, 0x1f63a, &mut error), 1);
            assert_eq!(error, 1);
            assert_eq!(bytes, [0xaa; 6]);
            assert_eq!(utf8_appendCharSafeBody(s, 1, 5, 0x1f63a, &mut error), 5);
            assert_eq!(bytes, [0xaa, 0xf0, 0x9f, 0x98, 0xba, 0xaa]);
            assert_eq!(error, 1);
            assert_eq!(
                utf8_appendCharSafeBody(s, 1, 3, 0xd800, std::ptr::null_mut()),
                3
            );
            assert_eq!(&bytes[..4], &[0xaa, 0xc2, 0x9f, 0x98]);
            error = 0;
            assert_eq!(utf8_appendCharSafeBody(s, -1, 0, 0x110000, &mut error), -1);
            assert_eq!(error, 1);
        }
    }

    unsafe extern "win64" fn icu_test_char_at(offset: i32, context: *mut c_void) -> u16 {
        context.cast::<u16>().add(offset as usize).read_unaligned()
    }

    #[test]
    fn icu_unescape_at_dispatches_callback_and_preserves_offset_on_failure() {
        unsafe {
            let callback = icu_test_char_at as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut text = OddBuffer([0; 96]);
            let mut index = OddBuffer([0; 96]);
            let offset = index.put(&[1i32]);
            let source: Vec<u16> = r"\uD83D\uDE3A\x{110000}".encode_utf16().collect();
            let ctx = text.put(&source).cast::<c_void>();
            let len = source.len() as i32;
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), 0x1f63a);
            assert_eq!(offset.read_unaligned(), 12);
            offset.write_unaligned(13);
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), -1);
            assert_eq!(offset.read_unaligned(), 13);
            offset.write_unaligned(len);
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), -1);
            assert_eq!(offset.read_unaligned(), len);
            assert_eq!(u_unescapeAt(0, offset, len, ctx), -1);
        }
    }

    #[test]
    fn icu_unescape_is_atomic_for_pairs_and_clears_malformed_output() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let dest = buf.put(&[0xaaaau16; 12]);
            let src = b"a\\x{1f63a}\\101\\cB\\e\\n\\x4\\q\0"
                .as_ptr()
                .cast::<c_char>();
            assert_eq!(u_unescape(src, std::ptr::null_mut(), 0), 9);
            assert_eq!(u_unescape(src, dest, 2), 9);
            assert_eq!(dest.read_unaligned(), 97);
            assert_eq!(dest.add(1).read_unaligned(), 0xaaaa);
            assert_eq!(u_unescape(src, dest, 11), 9);
            for (i, u) in [97, 0xd83d, 0xde3a, 65, 2, 27, 10, 4, 113, 0, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(dest.add(i).read_unaligned(), u);
            }
            for invalid in [
                b"a\\u123\0".as_slice(),
                b"\\U00110000\0",
                b"\\x{}\0",
                b"\\\0",
            ] {
                dest.write_unaligned(0xaaaa);
                assert_eq!(u_unescape(invalid.as_ptr().cast(), dest, 11), 0);
                assert_eq!(dest.read_unaligned(), 0);
            }
        }
    }

    #[test]
    fn icu_versions_parse_four_fields_and_format_a_minimum_of_two() {
        unsafe {
            let (mut buf, mut nums) = (OddBuffer([0xaa; 96]), OddBuffer([0; 96]));
            let source: Vec<u16> = " 72.003.0.255.2\0".encode_utf16().collect();
            let v = nums.put(&[0u8; 4]);
            u_versionFromUString(v, buf.put(&source));
            assert_eq!(&nums.0[..6], &[0, 72, 3, 0, 255, 0]);
            let mut text = [0xaau8; 20];
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..11], b"72.3.0.255\0");
            u_versionFromString(v, b"19..5\0".as_ptr().cast());
            assert_eq!(&nums.0[1..5], &[19, 0, 0, 0]);
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..5], b"19.0\0");
            u_versionFromString(v, b"101.256.-1\0".as_ptr().cast());
            assert_eq!(&nums.0[1..5], &[101, 0, 255, 0]);
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..9], b"11.0.255\0");
        }
    }

    #[test]
    fn icu_iterators_support_unaligned_provider_records_and_utf16_boundaries() {
        unsafe {
            let mut storage = [0xaaaa_aaaa_aaaa_aaaau64; 15];
            let base = storage.as_mut_ptr().cast::<u8>();
            let iter = base.add(1).cast::<UCharIterator>();
            let mut buf = OddBuffer([0; 96]);
            let units = [0x41u16, 0xd83d, 0xde3a, 0xd800, 0x42, 0xdc00, 0, 0x43];
            let text = buf.put(&units);
            uiter_setString(iter, text, units.len() as i32);
            let record = iter.read_unaligned();
            assert_eq!(record.context, text.cast());
            assert_eq!(record.limit, 8);
            assert_eq!(record.callbacks[7], 0);
            assert_eq!(base.read_unaligned(), 0xaa);
            assert_eq!(base.add(113).read_unaligned(), 0xaa);
            assert_eq!(uiter_current32(iter), 65);
            assert_eq!(uiter_getState(iter), 0);
            assert_eq!(uiter_next32(iter), 65);
            assert_eq!(uiter_next32(iter), 0x1f63a);
            assert_eq!(uiter_next32(iter), 0xd800);
            assert_eq!(uiter_next32(iter), 66);
            assert_eq!(uiter_next32(iter), 0xdc00);
            assert_eq!(uiter_next32(iter), 0);
            assert_eq!(uiter_next32(iter), 67);
            assert_eq!(uiter_next32(iter), -1);
            let mut err = 0;
            uiter_setState(iter, 2, &mut err);
            assert_eq!(uiter_current32(iter), 0x1f63a);
            assert_eq!(uiter_getState(iter), 2);
            assert_eq!(uiter_previous32(iter), 0xd83d);
            assert_eq!(uiter_previous32(iter), 65);
            assert_eq!(uiter_previous32(iter), -1);
            uiter_setState(iter, 9, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(uiter_getState(iter), 0);
            uiter_setState(iter, 1, &mut err);
            assert_eq!(uiter_getState(iter), 0);
            // A borrowed buffer is read on demand, including the provider's
            // restricted iteration range and subsequent edits to the source.
            text.add(3).write_unaligned(0x43);
            let mut record = iter.read_unaligned();
            record.start = 3;
            record.index = 3;
            record.limit = 5;
            iter.write_unaligned(record);
            assert_eq!(uiter_previous32(iter), -1);
            assert_eq!(uiter_next32(iter), 0x43);
            assert_eq!(uiter_next32(iter), 0x42);
            assert_eq!(uiter_next32(iter), -1);
        }
    }

    #[test]
    fn icu_utf8_iterator_preserves_byte_offsets_and_half_surrogate_state() {
        unsafe {
            let mut storage = [0u64; 15];
            let iter = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<UCharIterator>();
            let bytes = b"A\xf0\x9f\x98\xba\xe2\x82B\0";
            uiter_setUTF8(iter, bytes.as_ptr().cast(), -1);
            let callbacks = iter.read_unaligned().callbacks;
            let invoke = |slot: usize, a: i32, b: i32| {
                crate::call_guest8(
                    callbacks[slot],
                    iter as u64,
                    a as u32 as u64,
                    b as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as i32
            };
            assert_eq!(invoke(2, 0, 0) as i8, 1);
            assert_eq!(invoke(3, 0, 0) as i8, 0);
            assert_eq!(invoke(ITER_MOVE, 0, 2), -2);
            assert_eq!(invoke(0, 1, 0), 5);
            assert_eq!(invoke(ITER_MOVE, 2, 0), 2);
            assert_eq!(uiter_getState(iter), 11);
            assert_eq!(uiter_current32(iter), 0x1f63a);
            assert_eq!(uiter_getState(iter), 11);
            assert_eq!(invoke(ITER_NEXT, 0, 0), 0xde3a);
            assert_eq!(uiter_next32(iter), 0xfffd);
            assert_eq!(uiter_next32(iter), 66);
            assert_eq!(uiter_previous32(iter), 66);
            assert_eq!(uiter_previous32(iter), 0xfffd);
            assert_eq!(uiter_previous32(iter), 0x1f63a);
            let mut errbuf = OddBuffer([0; 96]);
            let err = errbuf.put(&[0i32]);
            uiter_setState(iter, 11, err);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(invoke(0, 1, 0), 2);
            assert_eq!(uiter_previous32(iter), 0xd83d);
            assert_eq!(uiter_getState(iter), 2);
            uiter_setState(iter, 3, err);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(uiter_getState(iter), 2);
            assert_eq!(invoke(ITER_MOVE, i32::MAX, 0), 5);
            assert_eq!(invoke(ITER_MOVE, i32::MIN, 1), 0);
        }
    }

    unsafe extern "win64" fn icu_test_custom_current(_iter: *mut UCharIterator) -> i32 {
        0x2603
    }

    #[test]
    fn icu_iterator_comparison_and_custom_providers_use_registered_slots() {
        unsafe {
            let mut a = std::mem::MaybeUninit::<UCharIterator>::uninit();
            let mut b = std::mem::MaybeUninit::<UCharIterator>::uninit();
            let (a, b) = (a.as_mut_ptr(), b.as_mut_ptr());
            let mut buf = OddBuffer([0; 96]);
            let be = buf.put(&[0u8, 65, 0xd8, 0x3d, 0xde, 0x3a, 0, 0]);
            uiter_setUTF16BE(a, be.cast(), -1);
            uiter_setUTF8(b, b"A\xf0\x9f\x98\xba\0".as_ptr().cast(), -1);
            assert_eq!(uiter_next32(a), 65);
            assert_eq!(u_strCompareIter(a, b, 0), 0);
            let bmp = [65u16, 0xe000];
            uiter_setString(b, bmp.as_ptr(), 2);
            assert!(u_strCompareIter(a, b, 0) < 0);
            assert!(u_strCompareIter(a, b, 1) > 0);
            uiter_setUTF16BE(a, be.cast(), 5);
            assert_eq!(uiter_next32(a), -1);
            assert_eq!(uiter_getState(a), u32::MAX);
            let address = icu_test_custom_current as *const () as usize;
            crate::register_native_va(address as u64, address);
            let mut custom = b.read_unaligned();
            custom.callbacks[ITER_CURRENT] = address;
            custom.callbacks[ITER_GET_STATE] = 0;
            custom.callbacks[ITER_SET_STATE] = 0;
            b.write_unaligned(custom);
            assert_eq!(uiter_current32(b), 0x2603);
            assert_eq!(uiter_getState(b), u32::MAX);
            let mut err = 0;
            uiter_setState(b, 0, &mut err);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            uiter_setState(std::ptr::null_mut(), 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn icu_java_categories_brackets_and_emoji_strings() {
        unsafe {
            assert_eq!(u_isJavaIDStart(0x20ac), 1); // Currency symbol
            assert_eq!(u_isJavaIDStart(0x5f), 1); // Connector punctuation
            assert_eq!(u_isJavaIDStart(0x2162), 0); // Letter number
            assert_eq!(u_isJavaIDPart(0x2162), 1);
            assert_eq!(u_isJavaIDPart(0x0301), 1);
            assert_eq!(u_isJavaIDPart(0x0008), 1);
            assert_eq!(u_isJavaIDPart(0x0009), 0);
            assert_eq!(u_isJavaIDPart(0x200c), 1);
            assert_eq!(u_isJavaSpaceChar(0x00a0), 1);
            assert_eq!(u_isJavaSpaceChar(0x2028), 1);
            assert_eq!(u_isJavaSpaceChar(0x000a), 0);
            assert_eq!(u_getBidiPairedBracket(0x28), 0x29);
            assert_eq!(u_getBidiPairedBracket(0x3c), 0x3c); // Mirrored but not paired
            assert_eq!(ublock_getCode(65), 1); // UBLOCK_BASIC_LATIN
            assert_eq!(ublock_getCode(-1), 0);
            let mut buf = OddBuffer([0xaa; 96]);
            let flag = buf.put(&[0xd83cu16, 0xddfa, 0xd83c, 0xddf8, 0]);
            assert_eq!(u_stringHasBinaryProperty(flag, 2, 57), 1); // UCHAR_EMOJI
            assert_eq!(u_stringHasBinaryProperty(flag, 4, 57), 0);
            assert_eq!(u_stringHasBinaryProperty(flag, -1, 68), 1); // RGI flag sequence
            assert_eq!(u_stringHasBinaryProperty(flag, 0, 68), 0);
            assert_eq!(u_stringHasBinaryProperty(std::ptr::null(), 1, 68), 0);
        }
    }

    unsafe extern "win64" fn icu_test_category(
        context: *mut c_void,
        start: i32,
        limit: i32,
        category: i32,
    ) -> i8 {
        let data = context.cast::<i32>();
        let n = data.read_unaligned() as usize;
        if n >= 2 {
            return 0;
        }
        data.add(1 + n * 3).write_unaligned(start);
        data.add(2 + n * 3).write_unaligned(limit);
        data.add(3 + n * 3).write_unaligned(category);
        data.write_unaligned(n as i32 + 1);
        (n == 0) as i8
    }

    unsafe extern "win64" fn icu_test_name(
        context: *mut c_void,
        cp: i32,
        choice: i32,
        name: *const c_char,
        length: i32,
    ) -> i8 {
        // Reenter the API while enumerating. The result records both the name
        // and the five-argument guest callback ABI without panicking in FFI.
        let data = context.cast::<i32>();
        let n = data.read_unaligned() as usize;
        if n >= 2 {
            return 0;
        }
        let mut err = 0;
        let back = u_charFromName(choice, name, &mut err);
        data.add(1 + n * 3).write_unaligned(cp);
        data.add(2 + n * 3).write_unaligned(back);
        data.add(3 + n * 3).write_unaligned(length);
        data.write_unaligned(n as i32 + 1);
        (n == 0) as i8
    }

    #[test]
    fn icu_category_and_name_enumeration_stop_at_guest_request() {
        unsafe {
            let names = icu_test_name as *const () as usize;
            let categories = icu_test_category as *const () as usize;
            crate::register_native_va(names as u64, names);
            crate::register_native_va(categories as u64, categories);
            let mut buf = OddBuffer([0; 96]);
            let data = buf.put(&[0i32; 8]);
            let err = data.add(7);
            u_enumCharTypes(categories, data.cast());
            for (i, expected) in [2, 0, 32, 15, 32, 33, 12].into_iter().enumerate() {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            data.write_unaligned(0);
            u_enumCharNames(65, 90, names, data.cast(), 0, err);
            for (i, expected) in [2, 65, 65, 22, 66, 66, 22, 0].into_iter().enumerate() {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            u_enumCharNames(65, 66, 0, data.cast(), 0, err);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            assert_eq!(
                u_charFromName(0, b"not a name\0".as_ptr().cast(), err),
                0xffff
            );
            assert_eq!(err.read_unaligned(), U_ILLEGAL_CHAR_FOUND);
            err.write_unaligned(0);
            let mut version = [0xaau8; 6];
            u_getDataVersion(version.as_mut_ptr().add(1), err);
            assert_eq!(err.read_unaligned(), 0);
            assert!(version[1] > 0);
            assert_eq!((version[0], version[5]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn icu_shaping_and_casefold_closure_validate_aliasing_and_short_outputs() {
        unsafe {
            let (mut src, mut dst, mut errbuf) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = src.put(&[49u16, 50, 51, 0]);
            let d = dst.put(&[0xaaaau16; 5]);
            let err = errbuf.put(&[0i32]);
            assert_eq!(u_shapeArabic(s, -1, s.add(1), 3, 0x20, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.add(1).read_unaligned(), 50);
            err.write_unaligned(0);
            assert_eq!(u_shapeArabic(s, -1, d, 2, 0x20, err), 3);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(u_shapeArabic(s, -1, d, 4, 0x20, err), 3);
            assert_eq!(err.read_unaligned(), 0);
            for (i, u) in [0x0661, 0x0662, 0x0663, 0, 0xaaaa].into_iter().enumerate() {
                assert_eq!(d.add(i).read_unaligned(), u);
            }
            assert_eq!(u_getFC_NFKC_Closure(0x2109, d, 1, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0x0661);
            err.write_unaligned(0);
            assert_eq!(u_getFC_NFKC_Closure(0x2109, d, 2, err), 2);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(
                (d.read_unaligned(), d.add(1).read_unaligned()),
                (0xb0, 0x66)
            );
        }
    }

    #[test]
    fn icu_normalization_append_merges_boundaries_and_preserves_short_prefix() {
        unsafe {
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            assert!(!nfc.is_null() && !u_failure(err));
            let (mut a, mut b) = (OddBuffer([0xaa; 96]), OddBuffer([0xbb; 96]));
            let first = a.put(&[0x65u16, 0, 0xaaaa, 0xaaaa]);
            let second = b.put(&[0x301u16, 0x65, 0x301, 0]);
            assert_eq!(unorm2_append(nfc, first, 1, 1, second, 3, &mut err), 3);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(first.read_unaligned(), 0x65);
            err = 0;
            assert_eq!(unorm2_append(nfc, first, 1, 4, second, 3, &mut err), 3);
            assert_eq!(err, 0);
            assert_eq!(first.read_unaligned(), 0xe9);
            assert_eq!(first.add(1).read_unaligned(), 0x65);
            assert_eq!(first.add(2).read_unaligned(), 0x301);
            first.write_unaligned(0x65);
            assert_eq!(
                unorm2_normalizeSecondAndAppend(nfc, first, 1, 4, second, -1, &mut err),
                2
            );
            assert_eq!(err, 0);
            assert_eq!(first.add(1).read_unaligned(), 0xe9);
            assert_eq!(first.add(2).read_unaligned(), 0);
            assert_eq!(unorm_compare(first, 1, second.add(1), -1, 0, &mut err), 0);
            assert_eq!(
                unorm_compare(first, 1, [0xc9u16].as_ptr(), 1, 0x10000, &mut err),
                0
            );
            assert_eq!(unorm2_append(nfc, first, 2, 4, first, 2, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let mut long = [0xaaaau16; 74];
            let suffix = [0x65u16, 0x301].repeat(70);
            assert_eq!(
                unorm2_normalizeSecondAndAppend(
                    nfc,
                    long.as_mut_ptr(),
                    0,
                    73,
                    suffix.as_ptr(),
                    140,
                    &mut err,
                ),
                70
            );
            assert_eq!(err, 0);
            assert!(long[..70].iter().all(|&u| u == 0xe9));
            assert_eq!(&long[70..], &[0, 0xaaaa, 0xaaaa, 0xaaaa]);
        }
    }

    #[test]
    fn icu_raw_decomposition_keeps_intermediate_mappings() {
        unsafe {
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            let mut buf = OddBuffer([0xaa; 96]);
            let dest = buf.put(&[0xaaaau16; 6]);
            assert_eq!(
                unorm2_getRawDecomposition(nfc, 0x01fa, dest, 1, &mut err),
                2
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(dest.read_unaligned(), 0xaaaa);
            err = 0;
            assert_eq!(
                unorm2_getRawDecomposition(nfc, 0x01fa, dest, 3, &mut err),
                2
            );
            assert_eq!(
                (dest.read_unaligned(), dest.add(1).read_unaligned()),
                (0xc5, 0x301)
            );
            assert_eq!(dest.add(2).read_unaligned(), 0);
            assert_eq!(unorm2_getDecomposition(nfc, 0x01fa, dest, 4, &mut err), 3);
            assert_eq!(
                (dest.read_unaligned(), dest.add(1).read_unaligned()),
                (65, 0x30a)
            );
            assert_eq!(unorm2_getRawDecomposition(nfc, 65, dest, 4, &mut err), -1);
            assert_eq!(err, 0);
            assert_eq!(dest.read_unaligned(), 65);
        }
    }

    #[test]
    fn icu_normalization_checks_validate_input_and_stage_only_the_result() {
        unsafe {
            let mut errbuf = OddBuffer([0; 96]);
            let err = errbuf.put(&[0i32]);
            let nfc = unorm2_getNFCInstance(err);
            assert!(!nfc.is_null() && !u_failure(err.read_unaligned()));
            let (mut src, mut dst) = (OddBuffer([0; 96]), OddBuffer([0xaa; 96]));
            let s = src.put(&[0x65u16, 0x301, 0]);
            let d = dst.put(&[0xaaaau16; 4]);
            assert_eq!(unorm2_quickCheck(nfc, s, -1, err), 2); // UNORM_MAYBE
            assert_eq!(unorm2_spanQuickCheckYes(nfc, s, 2, err), 0);
            assert_eq!(unorm2_isNormalized(nfc, s, -1, err), 0);
            assert_eq!(
                unorm2_normalize(nfc, s, -1, std::ptr::null_mut(), 0, err),
                1
            );
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(unorm2_quickCheck(nfc, s, 1, err), 0);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(unorm2_normalize(nfc, s, -1, s, 3, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.read_unaligned(), 0x65);
            err.write_unaligned(0);
            assert_eq!(unorm2_quickCheck(nfc, s, -2, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            assert_eq!(unorm2_isNormalized(nfc, std::ptr::null(), 0, err), 1);
            assert_eq!(unorm2_normalize(nfc, s, 2, d, 4, err), 1);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(d.read_unaligned(), 0xe9);
            assert_eq!(d.add(1).read_unaligned(), 0);
            assert_eq!(d.add(2).read_unaligned(), 0xaaaa);
            assert_eq!(unorm2_isNormalized(nfc, d, -1, err), 1);
            assert_eq!(unorm2_quickCheck(nfc, d, -1, err), 1);
            assert_eq!(unorm2_spanQuickCheckYes(nfc, d, -1, err), 1);
        }
    }

    #[test]
    fn icu_serialized_set_borrows_guest_boundaries_and_spans_bmp_limit() {
        unsafe {
            let mut record = OddBuffer([0xaa; 96]);
            let set = record.0.as_mut_ptr().add(1).cast::<USerializedSet>();
            let mut data = OddBuffer([0; 96]);
            let mut endpoints = OddBuffer([0; 96]);
            let start = endpoints.put(&[-7i32, -7]);
            let end = start.add(1);
            // A..Z, U+FFFF..U+10001, and U+10FFFE..U+10FFFF.
            let words = data.put(&[0x8007u16, 3, 65, 91, 0xffff, 1, 2, 16, 0xfffe]);
            assert_eq!(uset_getSerializedSet(set, words, 9), 1);
            assert_eq!(
                std::ptr::addr_of!((*set).array).read_unaligned(),
                words.add(2)
            );
            assert_eq!(uset_getSerializedRangeCount(set), 3);
            for (i, (lo, hi)) in [(65, 90), (0xffff, 0x10001), (0x10fffe, 0x10ffff)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(uset_getSerializedRange(set, i as i32, start, end), 1);
                assert_eq!((start.read_unaligned(), end.read_unaligned()), (lo, hi));
                assert_eq!(uset_serializedContains(set, lo), 1);
                assert_eq!(uset_serializedContains(set, hi), 1);
                assert_eq!(uset_serializedContains(set, lo - 1), 0);
                assert_eq!(uset_serializedContains(set, hi + 1), 0);
            }
            assert_eq!(uset_getSerializedRange(set, i32::MAX, start, end), 0);
            assert_eq!(
                (start.read_unaligned(), end.read_unaligned()),
                (0x10fffe, 0x10ffff)
            );
            words.add(2).write_unaligned(66);
            assert_eq!(uset_serializedContains(set, 65), 0); // borrowed, not copied
            assert_eq!(uset_getSerializedSet(set, words, 8), 0);
            assert_eq!(uset_getSerializedRangeCount(set), 0);
            assert_eq!(uset_serializedContains(set, 66), 0);
            words.add(1).write_unaligned(4); // dangling high half
            assert_eq!(uset_getSerializedSet(set, words, 9), 0);
            assert_eq!(uset_getSerializedSet(set, std::ptr::null(), 0), 0);
            words.write_unaligned(0);
            assert_eq!(uset_getSerializedSet(set, words, 1), 1);
            assert_eq!(uset_getSerializedRangeCount(set), 0);
            assert_eq!((record.0[0], record.0[33]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn icu_serialized_singletons_use_inline_storage_and_implicit_final_limit() {
        unsafe {
            let mut record = OddBuffer([0xaa; 96]);
            let set = record.0.as_mut_ptr().add(1).cast::<USerializedSet>();
            let mut start = 0;
            let mut end = 0;
            for (cp, bmp, length) in [
                (0, 2, 2),
                (0xfffe, 2, 2),
                (0xffff, 1, 3),
                (0x10000, 0, 4),
                (0x1ffff, 0, 4),
                (0x10ffff, 0, 2),
            ] {
                uset_setSerializedToOne(set, cp);
                let array = std::ptr::addr_of!((*set).array).read_unaligned();
                assert_eq!(array, std::ptr::addr_of!((*set).static_array).cast::<u16>());
                assert_eq!(std::ptr::addr_of!((*set).bmp_length).read_unaligned(), bmp);
                assert_eq!(std::ptr::addr_of!((*set).length).read_unaligned(), length);
                assert_eq!(array.add(4).read_unaligned(), 0xaaaa);
                assert_eq!(uset_getSerializedRangeCount(set), 1);
                assert_eq!(uset_getSerializedRange(set, 0, &mut start, &mut end), 1);
                assert_eq!((start, end), (cp, cp));
                assert_eq!(uset_serializedContains(set, cp - 1), 0);
                assert_eq!(uset_serializedContains(set, cp), 1);
                assert_eq!(uset_serializedContains(set, cp + 1), 0);
            }
            uset_setSerializedToOne(set, -1);
            uset_setSerializedToOne(set, 0x110000);
            assert_eq!(uset_serializedContains(set, 0x10ffff), 1);
        }
    }

    #[test]
    fn icu_bidi_maps_reverse_nested_levels_and_invert_sparse_positions() {
        unsafe {
            let levels = [1u8, 2, 2, 0, 1, 1];
            let (mut a, mut b) = (OddBuffer([0; 96]), OddBuffer([0; 96]));
            let visual = a.put(&[-77i32; 7]);
            let logical = b.put(&[-77i32; 7]);
            ubidi_reorderVisual(levels.as_ptr(), 6, visual);
            ubidi_reorderLogical(levels.as_ptr(), 6, logical);
            for (i, expected) in [1, 2, 0, 3, 5, 4, -77].into_iter().enumerate() {
                assert_eq!(visual.add(i).read_unaligned(), expected);
                if expected >= 0 {
                    assert_eq!(logical.add(expected as usize).read_unaligned(), i as i32);
                }
            }
            assert_eq!(logical.add(6).read_unaligned(), -77);
            ubidi_reorderVisual([1, 127, 2].as_ptr(), 3, visual);
            assert_eq!(visual.read_unaligned(), 1); // invalid levels leave it untouched
            let sparse = a.put(&[0i32, -1, 4, 1]);
            let inverse = b.put(&[-77i32; 6]);
            ubidi_invertMap(sparse, inverse, 4);
            for (i, expected) in [0, 3, -1, -1, 2, -77].into_iter().enumerate() {
                assert_eq!(inverse.add(i).read_unaligned(), expected);
            }
            ubidi_invertMap([-1i32, -1].as_ptr(), inverse, 2);
            assert_eq!(inverse.read_unaligned(), 0);
        }
    }

    #[test]
    fn icu_bidi_reverse_preserves_pairs_marks_and_explicit_nuls() {
        unsafe {
            let (mut a, mut b, mut e) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = a.put(&[0x28u16, 0x301, 0x200f, 0xd83d, 0xde3a, 0, 0xd800]);
            let d = b.put(&[0xaaaau16; 9]);
            let err = e.put(&[0i32]);
            let options = 1 | 2 | 8; // keep combining marks, mirror, remove controls
            assert_eq!(
                ubidi_writeReverse(s, 7, std::ptr::null_mut(), 0, options, err),
                6
            );
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(ubidi_writeReverse(s, 7, d, 5, options, err), 6);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(ubidi_writeReverse(s, 7, d, 6, options, err), 6);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            for (i, expected) in [0xd800, 0, 0xd83d, 0xde3a, 0x29, 0x301, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(d.add(i).read_unaligned(), expected);
            }
            assert_eq!(ubidi_writeReverse(s, -1, d, 8, options, err), 4);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(d.add(4).read_unaligned(), 0);
            assert_eq!(ubidi_writeReverse(s, 7, s.add(1), 6, options, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.add(1).read_unaligned(), 0x301);
        }
    }

    #[test]
    fn icu_property_aliases_match_loosely_and_preserve_mask_values() {
        unsafe {
            let gc = u_getPropertyEnum(b" G_e-neRaL\tCategory\0".as_ptr().cast());
            assert_eq!(gc, 0x1005);
            assert_eq!(u_getIntPropertyMinValue(gc), 0);
            assert_eq!(u_getIntPropertyMaxValue(gc), 29);
            assert_eq!(u_getIntPropertyMaxValue(57), 1);
            assert_eq!(u_getIntPropertyMaxValue(-1), -1);
            assert_eq!(u_getPropertyEnum(std::ptr::null()), -1);
            assert_eq!(u_getPropertyEnum(b"gc\x85\0".as_ptr().cast()), -1);
            let name = u_getPropertyName(gc, 0);
            assert!(!name.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(name).to_bytes(), b"gc");
            assert!(u_getPropertyName(gc, -1).is_null());
            assert_eq!(
                u_getPropertyValueEnum(gc, b"Uppercase Letter\0".as_ptr().cast()),
                1
            );
            assert_eq!(u_getPropertyValueEnum(gc, b"Letter\0".as_ptr().cast()), -1);
            let gcm = u_getPropertyEnum(b"gcm\0".as_ptr().cast());
            let letters = u_getPropertyValueEnum(gcm, b"Letter\0".as_ptr().cast());
            assert_eq!(letters, 0x3e);
            let name = u_getPropertyValueName(gcm, letters, 0);
            assert!(!name.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(name).to_bytes(), b"L");
            assert!(u_getPropertyValueName(gc, -1, 0).is_null());
        }
    }

    unsafe extern "win64" fn icu_test_property_filter(
        context: *const c_void,
        category: u32,
    ) -> u32 {
        let mask = context.cast::<u32>().read_unaligned();
        // Re-enter the map API to check that enumeration holds no locks.
        let mut err = 0;
        let gc = u_getIntPropertyMap(0x1005, &mut err);
        if err != 0 || ucpmap_get(gc, 65) != 1 {
            return u32::MAX;
        }
        mask | (category & 0x1f)
    }

    #[test]
    fn icu_integer_maps_filter_values_and_override_surrogate_ranges() {
        unsafe {
            let mut buf = OddBuffer([0; 96]);
            let data = buf.put(&[0u32, 0x8000_0000, 0xaaaa_aaaa]);
            let err = data.cast::<i32>();
            let output = data.add(2);
            let map = u_getIntPropertyMap(0x1005, err);
            assert!(!map.is_null());
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(ucpmap_get(map, 65), 1);
            assert_eq!(ucpmap_get(map, 0x301), 6);
            let callback = icu_test_property_filter as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let context = data.add(1).cast();
            assert_eq!(
                ucpmap_getRange(map, 65, 0, 0, callback, context, output),
                90
            );
            assert_eq!(output.read_unaligned(), 0x8000_0001);
            assert_eq!(
                ucpmap_getRange(map, 0xd800, 1, 37, callback, context, output),
                0xdbff
            );
            assert_eq!(output.read_unaligned(), 37); // override bypasses the filter
            assert_eq!(
                ucpmap_getRange(map, 0xd800, 2, 41, 0, context, output),
                0xdfff
            );
            assert_eq!(output.read_unaligned(), 41);
            assert_eq!(ucpmap_getRange(map, -1, 0, 0, 0, context, output), -1);
            assert_eq!(output.read_unaligned(), 41);
            assert_eq!(ucpmap_getRange(context, 65, 0, 0, 0, context, output), -1);
            assert!(u_getIntPropertyMap(57, err).is_null()); // a binary property
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert!(u_getIntPropertyMap(0x1005, err).is_null());
        }
    }

    #[test]
    fn icu_unicode_set_algebra_combines_adjacent_ranges_strings_and_aliases() {
        unsafe {
            let a = uset_open(65, 67);
            let b = uset_open(67, 69);
            let mut odd = OddBuffer([0; 96]);
            let token = odd.put(&[65u16, 66, 0]);
            uset_addString(a, token, -1);
            assert_eq!(uset_size(a), 4);
            assert_eq!(uset_containsString(a, token, 2), 1);
            assert_eq!(uset_containsSome(a, b), 1);
            assert_eq!(uset_containsAll(a, b), 0);
            let both = uset_clone(a);
            uset_addAll(both, b);
            assert_eq!(uset_getRangeCount(both), 1);
            assert_eq!(uset_getItemCount(both), 2);
            assert_eq!(uset_containsRange(both, 65, 69), 1);
            assert_eq!(uset_containsAll(both, a), 1);
            assert_eq!(uset_containsAll(both, b), 1);
            uset_removeRange(both, 66, 68);
            assert_eq!(uset_getRangeCount(both), 2);
            assert_eq!(uset_charAt(both, 1), 69);
            assert_eq!(uset_charAt(both, 2), -1);
            assert_eq!(uset_indexOf(both, 69), 1);
            assert_eq!(uset_indexOf(both, 67), -1);
            uset_addRange(both, 66, 68);
            uset_retainAll(both, b);
            assert_eq!(uset_equals(both, b), 1);
            uset_complementAll(both, a);
            assert_eq!(uset_contains(both, 67), 0);
            assert_eq!(uset_getRangeCount(both), 2);
            assert_eq!(uset_hasStrings(both), 1);
            uset_removeAll(both, b);
            assert_eq!(uset_containsNone(both, b), 1);
            uset_removeAllStrings(both);
            uset_compact(both);
            assert_eq!(uset_size(both), 2);
            uset_addAll(both, both);
            assert_eq!(uset_size(both), 2);
            uset_complementAll(both, both);
            assert_eq!(uset_isEmpty(both), 1);
            uset_complement(both);
            assert_eq!(uset_size(both), 0x110000);
            uset_retain(both, 0xffff, 0x10001);
            assert_eq!(uset_size(both), 3);
            uset_remove(both, 0x10000);
            assert_eq!(uset_size(both), 2);
            uset_add(both, 0x10000);
            uset_complementRange(both, 0x10000, 0x10002);
            assert_eq!(uset_charAt(both, 1), 0x10002);
            uset_close(a);
            uset_close(b);
            uset_close(both);
        }
    }

    #[test]
    fn icu_set_code_point_mutations_deduplicate_and_leave_real_strings_separate() {
        unsafe {
            let set = uset_openEmpty();
            let mut odd = OddBuffer([0; 96]);
            let text = odd.put(&[65u16, 65, 0xd83d, 0xde3a, 0, 0xd800]);
            uset_addAllCodePoints(set, text, 6);
            assert_eq!(uset_size(set), 4);
            assert_eq!(uset_containsAllCodePoints(set, text, 6), 1);
            assert_eq!(uset_containsString(set, text, 6), 0);
            assert_eq!(uset_containsString(set, text.add(2), 2), 1);
            uset_complementAllCodePoints(set, text, 2);
            assert_eq!(uset_contains(set, 65), 0);
            uset_addString(set, text, 6);
            assert_eq!(uset_containsString(set, text, 6), 1);
            uset_removeString(set, text, 6);
            assert_eq!(uset_hasStrings(set), 0);
            uset_complementString(set, text, 6);
            uset_retainString(set, text, 6);
            assert_eq!(uset_size(set), 1);
            assert_eq!(uset_hasStrings(set), 1);
            uset_addAllCodePoints(set, text, 6);
            uset_retainAllCodePoints(set, text, 4);
            assert_eq!(uset_hasStrings(set), 0);
            assert_eq!(uset_size(set), 2);
            uset_removeAllCodePoints(set, text, 4);
            assert_eq!(uset_isEmpty(set), 1);
            uset_addString(set, text, 0); // distinct empty string item
            assert_eq!(uset_getItemCount(set), 1);
            assert_eq!(uset_getRangeCount(set), 0);
            assert_eq!(uset_containsString(set, text, 0), 1);
            uset_close(set);
        }
    }

    #[test]
    fn icu_unicode_set_items_and_serialization_preserve_odd_outputs_on_overflow() {
        unsafe {
            let set = uset_open(0xffff, 0x10001);
            uset_add(set, 0x10ffff);
            uset_addString(set, [65u16, 66].as_ptr(), 2);
            let (mut out, mut words) = (OddBuffer([0; 96]), OddBuffer([0xaa; 96]));
            let err = out.put(&[0i32, -7, -7]);
            let (start, end) = (err.add(1), err.add(2));
            let data = words.put(&[0xaaaau16; 12]);
            assert_eq!(uset_getItem(set, 0, start, end, data, 10, err), 0);
            assert_eq!(
                (start.read_unaligned(), end.read_unaligned()),
                (0xffff, 0x10001)
            );
            assert_eq!(data.read_unaligned(), 0xaaaa);
            assert_eq!(uset_getItem(set, 2, start, end, data, 1, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(data.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_getItem(set, 2, start, end, data, 2, err), 2);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(
                (data.read_unaligned(), data.add(1).read_unaligned()),
                (65, 66)
            );
            assert_eq!(data.add(2).read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_getItem(set, 3, start, end, data, 4, err), -1);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            err.write_unaligned(0);
            assert_eq!(uset_serialize(set, data, 6, err), 7);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(data.read_unaligned(), 65);
            err.write_unaligned(0);
            assert_eq!(uset_serialize(set, data, 7, err), 7);
            assert_eq!(err.read_unaligned(), 0);
            for (i, expected) in [0x8005, 1, 0xffff, 1, 2, 16, 0xffff, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            let mut parsed = std::mem::MaybeUninit::<USerializedSet>::uninit();
            assert_eq!(uset_getSerializedSet(parsed.as_mut_ptr(), data, 7), 1);
            assert_eq!(uset_getSerializedRangeCount(parsed.as_ptr()), 2);
            assert_eq!(uset_serializedContains(parsed.as_ptr(), 0x10002), 0);
            assert_eq!(uset_serializedContains(parsed.as_ptr(), 0x10ffff), 1);

            // 16,384 disjoint BMP singletons require 32,768 boundary words.
            // The high bit of the serialized length is a format flag.
            uset_clear(set);
            let points: Vec<u16> = (0..0x8000u16).step_by(2).collect();
            uset_addAllCodePoints(set, points.as_ptr(), points.len() as i32);
            assert_eq!(uset_getRangeCount(set), 0x4000);
            assert_eq!(uset_serialize(set, data, 7, err), 0);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(data.read_unaligned(), 0x8005);
            uset_close(set);
        }
    }

    #[test]
    fn icu_unicode_set_spans_distinguish_greedy_and_complete_segmentations() {
        unsafe {
            let set = uset_open(65, 65);
            uset_addString(set, [65u16, 66].as_ptr(), 2);
            uset_addString(set, [66u16, 67].as_ptr(), 2);
            let mut odd = OddBuffer([0; 96]);
            let abc = odd.put(&[65u16, 66, 67, 0]);
            assert_eq!(uset_span(set, abc, -1, 1), 3); // A + BC
            assert_eq!(uset_span(set, abc, -1, 2), 2); // AB, then stop
            assert_eq!(uset_containsAllCodePoints(set, abc, 3), 1);
            assert_eq!(uset_spanBack(set, abc, 3, 1), 0);
            uset_remove(set, 65);
            uset_add(set, 67);
            assert_eq!(uset_spanBack(set, abc, 3, 2), 1);
            assert_eq!(uset_spanBack(set, abc, 3, 1), 0);
            uset_add(set, 0x1f63a);
            let text = b"!\xf0\x9f\x98\xbaABC\0";
            let p = text.as_ptr().cast::<c_char>();
            assert_eq!(uset_spanUTF8(set, p, -1, 0), 1);
            assert_eq!(uset_spanUTF8(set, p.add(1), -1, 1), 7);
            assert_eq!(uset_spanBackUTF8(set, p, -1, 1), 1);
            uset_add(set, 0xfffd);
            let malformed = [0xe1u8, 0x80, 33];
            assert_eq!(uset_spanUTF8(set, malformed.as_ptr().cast(), 3, 1), 2);
            uset_close(set);
        }
    }

    #[test]
    fn icu_text_inputs_reject_guard_pages_and_overflow_before_copying_or_calling_icu() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                std::ptr::null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            let guard = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let set = uset_open(65, 65);
            let last = guard.sub(1);
            last.write(65);
            assert_eq!(uset_spanUTF8(set, last.cast(), 1, 1), 1);
            assert_eq!(uset_spanUTF8(set, last.cast(), 2, 1), 0);
            assert_eq!(uset_spanBackUTF8(set, last.cast(), i32::MAX, 1), 0);
            assert_eq!(uset_spanUTF8(set, last.cast(), -1, 1), 0);
            let odd = guard.sub(3).cast::<u16>();
            odd.write_unaligned(65);
            assert_eq!(checked_wide_input(odd, 1), Ok(vec![65]));
            for count in [-1, 2, i32::MAX] {
                assert_eq!(
                    checked_wide_input(odd, count),
                    Err(U_ILLEGAL_ARGUMENT_ERROR)
                );
                assert_eq!(uset_span(set, odd, count, 1), 0);
            }
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            let mut dest = [0xaaaau16; 4];
            assert_eq!(
                unorm2_normalize(nfc, odd, 2, dest.as_mut_ptr(), 4, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(dest, [0xaaaa; 4]);
            err = 0;
            assert_eq!(
                unorm2_normalize(nfc, [65u16].as_ptr(), 1, odd, 2, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(odd.read_unaligned(), 65);
            err = 0;
            let mut output_len = -7;
            assert!(u_strFromUTF8(
                dest.as_mut_ptr(),
                4,
                &mut output_len,
                last.cast(),
                2,
                &mut err,
            )
            .is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(output_len, -7);
            let mut provider = std::mem::MaybeUninit::<UCharIterator>::uninit();
            uiter_setString(provider.as_mut_ptr(), odd, 2);
            assert_eq!(uiter_next32(provider.as_mut_ptr()), -1);
            assert_eq!(u_stringHasBinaryProperty(odd, 2, 0), 0);
            let allocation = crate::heap::alloc(2, false).cast::<u16>();
            assert!(!allocation.is_null());
            allocation.write_unaligned(65);
            assert_eq!(checked_wide_input(allocation, 1), Ok(vec![65]));
            assert_eq!(
                checked_wide_input(allocation, 2),
                Err(U_ILLEGAL_ARGUMENT_ERROR)
            );
            assert_eq!(
                checked_wide_input(allocation, -1),
                Err(U_ILLEGAL_ARGUMENT_ERROR)
            );
            assert!(crate::heap::free(allocation.cast()));
            let bad = (usize::MAX - 1) as *const u16;
            assert_eq!(checked_wide_input(bad, 2), Err(U_ILLEGAL_ARGUMENT_ERROR));
            assert_eq!(uset_spanUTF8(set, bad.cast(), 3, 1), 0);
            assert!(!text_span(odd, usize::MAX, false));
            // A NUL terminating in the very last readable byte is valid.
            let tail = guard.sub(4).cast::<u16>();
            tail.write_unaligned(65);
            tail.add(1).write_unaligned(0);
            assert_eq!(checked_wide_input(tail, -1), Ok(vec![65]));
            assert_eq!(uset_spanUTF8(set, tail.cast(), -1, 1), 1);
            uset_close(set);
            assert_eq!(libc::munmap(base, 2 * page), 0);
        }
    }

    #[test]
    fn icu_pattern_sets_parse_format_freeze_and_retain_partial_error_information() {
        unsafe {
            let (mut a, mut b, mut c) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let pattern: Vec<u16> = "[a-z{XY}]".encode_utf16().chain([0]).collect();
            let src = a.put(&pattern);
            let out = b.put(&[0xaaaau16; 32]);
            let err = c.put(&[0i32]);
            assert_eq!(uset_resemblesPattern(src, -1, 0), 1);
            assert_eq!(uset_resemblesPattern(src, 1, 0), 0);
            assert_eq!(uset_resemblesPattern(src, -1, -1), 0);
            let set = uset_openPattern(src, -1, err);
            assert!(!set.is_null());
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(uset_size(set), 27);
            assert_eq!(uset_contains(set, 65), 0);
            assert_eq!(uset_toPattern(set, out, 4, 0, err), 9);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(out.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_toPattern(set, out, 32, 0, err), 9);
            for (i, &unit) in pattern.iter().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), unit);
            }
            let folded = uset_openPatternOptions(src, 9, 2, err);
            assert!(!folded.is_null());
            assert_eq!(uset_contains(folded, 65), 1);
            uset_closeOver(set, 2);
            assert_eq!(uset_equals(set, folded), 1);
            uset_freeze(set);
            let frozen = uset_clone(set);
            let thawed = uset_cloneAsThawed(set);
            assert_eq!(uset_isFrozen(frozen), 1);
            assert_eq!(uset_isFrozen(thawed), 0);
            uset_clear(frozen);
            assert_eq!(uset_equals(frozen, set), 1);
            assert_eq!(uset_applyPattern(frozen, src, 9, 0, err), 0);
            assert_eq!(err.read_unaligned(), U_NO_WRITE_PERMISSION);
            err.write_unaligned(0);
            let malformed = a.put(&[91u16, 97, 98, 125, 0]);
            assert_eq!(uset_applyPattern(thawed, malformed, -1, 0, err), 4);
            assert!(u_failure(err.read_unaligned()));
            assert_eq!(uset_size(thawed), 2);
            err.write_unaligned(0);
            assert!(uset_openPattern(malformed, -1, err).is_null());
            assert!(u_failure(err.read_unaligned()));
            err.write_unaligned(0);
            let trailing = a.put(&[91u16, 65, 93, 88, 0]);
            assert_eq!(uset_applyPattern(thawed, trailing, -1, 0, err), 3);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(uset_size(thawed), 1);
            uset_close(set);
            uset_close(folded);
            uset_close(frozen);
            uset_close(thawed);
        }
    }

    #[test]
    fn icu_property_sets_snapshot_ranges_and_strings_without_lending_mutable_host_data() {
        unsafe {
            let mut err = 0;
            let alpha = u_getBinaryPropertySet(0, &mut err);
            assert!(!alpha.is_null());
            assert_eq!(uset_isFrozen(alpha), 1);
            assert_eq!(uset_contains(alpha, 65), 1);
            assert_eq!(uset_contains(alpha, 48), 0);
            assert_eq!(alpha, u_getBinaryPropertySet(0, &mut err));
            let flags = u_getBinaryPropertySet(68, &mut err);
            assert!(!flags.is_null());
            assert_eq!(uset_hasStrings(flags), 1);
            let flag = [0xd83cu16, 0xddfa, 0xd83c, 0xddf8];
            assert_eq!(uset_containsString(flags, flag.as_ptr(), 4), 1);
            assert_eq!(uset_containsString(flags, flag.as_ptr(), 2), 0);
            let set = uset_cloneAsThawed(alpha);
            uset_applyIntPropertyValue(set, 0x1005, 1, &mut err); // Uppercase letters
            assert_eq!(err, 0);
            assert_eq!(uset_contains(set, 65), 1);
            assert_eq!(uset_contains(set, 97), 0);
            let mut buf = OddBuffer([0; 96]);
            let prop = buf.put(&[103u16, 99, 0, 78, 100, 0]); // gc = Nd
            uset_applyPropertyAlias(set, prop, -1, prop.add(3), 2, &mut err);
            assert_eq!(err, 0);
            assert_eq!(uset_contains(set, 48), 1);
            assert_eq!(uset_contains(set, 65), 0);
            uset_applyIntPropertyValue(set, -1, 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(uset_contains(set, 48), 1);
            err = 0;
            assert!(u_getBinaryPropertySet(0x1005, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            uset_close(set);
        }
    }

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
            "u_charFromName",
            "u_enumCharNames",
            "u_enumCharTypes",
            "u_getBidiPairedBracket",
            "u_getBinaryPropertySet",
            "u_getDataVersion",
            "u_getFC_NFKC_Closure",
            "u_getIntPropertyMap",
            "u_getIntPropertyMaxValue",
            "u_getIntPropertyMinValue",
            "u_getPropertyEnum",
            "u_getPropertyName",
            "u_getPropertyValueEnum",
            "u_getPropertyValueName",
            "u_isJavaIDPart",
            "u_isJavaIDStart",
            "u_isJavaSpaceChar",
            "u_memchr32",
            "u_memrchr32",
            "u_shapeArabic",
            "u_strCompareIter",
            "u_strFromJavaModifiedUTF8WithSub",
            "u_strFromUTF32WithSub",
            "u_strHasMoreChar32Than",
            "u_strToJavaModifiedUTF8",
            "u_strToUTF32WithSub",
            "u_strchr32",
            "u_strcmpCodePointOrder",
            "u_strcspn",
            "u_stringHasBinaryProperty",
            "u_strncmpCodePointOrder",
            "u_strpbrk",
            "u_strrchr32",
            "u_strspn",
            "u_strtok_r",
            "u_unescape",
            "u_unescapeAt",
            "u_versionFromString",
            "u_versionFromUString",
            "u_versionToString",
            "ubidi_invertMap",
            "ubidi_reorderLogical",
            "ubidi_reorderVisual",
            "ubidi_writeReverse",
            "ublock_getCode",
            "ucpmap_get",
            "ucpmap_getRange",
            "uiter_current32",
            "uiter_getState",
            "uiter_next32",
            "uiter_previous32",
            "uiter_setState",
            "uiter_setString",
            "uiter_setUTF16BE",
            "uiter_setUTF8",
            "unorm2_append",
            "unorm2_getRawDecomposition",
            "unorm2_normalizeSecondAndAppend",
            "unorm_compare",
            "uset_add",
            "uset_addAll",
            "uset_addAllCodePoints",
            "uset_addRange",
            "uset_addString",
            "uset_applyIntPropertyValue",
            "uset_applyPattern",
            "uset_applyPropertyAlias",
            "uset_charAt",
            "uset_clear",
            "uset_clone",
            "uset_cloneAsThawed",
            "uset_close",
            "uset_closeOver",
            "uset_compact",
            "uset_complement",
            "uset_complementAll",
            "uset_complementAllCodePoints",
            "uset_complementRange",
            "uset_complementString",
            "uset_contains",
            "uset_containsAll",
            "uset_containsAllCodePoints",
            "uset_containsNone",
            "uset_containsRange",
            "uset_containsSome",
            "uset_containsString",
            "uset_equals",
            "uset_freeze",
            "uset_getItem",
            "uset_getItemCount",
            "uset_getRangeCount",
            "uset_getSerializedRange",
            "uset_getSerializedRangeCount",
            "uset_getSerializedSet",
            "uset_hasStrings",
            "uset_indexOf",
            "uset_isEmpty",
            "uset_isFrozen",
            "uset_open",
            "uset_openEmpty",
            "uset_openPattern",
            "uset_openPatternOptions",
            "uset_remove",
            "uset_removeAll",
            "uset_removeAllCodePoints",
            "uset_removeAllStrings",
            "uset_removeRange",
            "uset_removeString",
            "uset_resemblesPattern",
            "uset_retain",
            "uset_retainAll",
            "uset_retainAllCodePoints",
            "uset_retainString",
            "uset_serialize",
            "uset_serializedContains",
            "uset_set",
            "uset_setSerializedToOne",
            "uset_size",
            "uset_span",
            "uset_spanBack",
            "uset_spanBackUTF8",
            "uset_spanUTF8",
            "uset_toPattern",
            "utf8_appendCharSafeBody",
            "utf8_back1SafeBody",
            "utf8_nextCharSafeBody",
            "utf8_prevCharSafeBody",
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
