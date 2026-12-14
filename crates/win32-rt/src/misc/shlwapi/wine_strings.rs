//! Shell string helpers adapted from Wine 12.0-rc2.
//! dlls/kernelbase/main.c — Copyright 2016 Michael Müller, 2017 Andrey Gusev.
//! dlls/kernelbase/string.c — Copyright 2019 Nikolay Sivov for CodeWeavers.
//! dlls/kernelbase/locale.c — Copyright 1995 Martin von Loewis, 1998 David Lee
//! Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov,
//! 2002, 2019 Alexandre Julliard.
//! dlls/shlwapi/ordinal.c and shlwapi_main.c — Copyright 1997-1998 Marcus
//! Meissner, 1998 Jürgen Schmied, 2001-2003 Jon Griffiths.
//! dlls/shlwapi/tests/ordinal.c and string.c — Copyright 2003-2004 Jon Griffiths.
//! dlls/shlwapi/string.c — Copyright 1998 Juergen Schmied, 2002 Jon Griffiths.
//! dlls/shlwapi/path.c — Copyright 1999-2000 Juergen Schmied, 2001-2002 Jon Griffiths.
//! dlls/shlwapi/url.c — Copyright 2000 Huw D M Davies for CodeWeavers.
//! dlls/shlwapi/reg.c — Copyright 1998 Juergen Schmied, 2001 Guy Albertelli.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::{module, string as nls, time};
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::{read_wide_units_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use crate::va::{win64_varargs_thunk, VaList};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as HRESULT;

pub unsafe extern "win64" fn IsCharSpaceW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_SPACE != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharSpaceA(ch: u8) -> BOOL {
    if ch.is_ascii() {
        return IsCharSpaceW(ch.into());
    }
    match nls::mb_to_wide(0, 0, &[ch]) {
        Ok(units) if units.len() == 1 => IsCharSpaceW(units[0]),
        _ => FALSE,
    }
}

// A full snapshot reached the limit with no terminator. Validate a
// guest heap block as well as page permissions, including odd WCHARs.
unsafe fn input_z<T: Copy + Default + Eq>(src: *const T, limit: usize) -> Option<Vec<T>> {
    checked_units(src, limit).ok().filter(|v| v.len() < limit)
}

fn valid_output<T>(dst: *mut T, cap: usize) -> bool {
    cap != 0 && cap <= i32::MAX as usize && accessible(dst, cap, true)
}

// All input slices are local snapshots, including when the caller requested
// an in-place conversion. A destination WCHAR can start on an odd byte.
unsafe fn write_z<T: Copy + Default>(dst: *mut T, text: &[T]) {
    std::ptr::copy_nonoverlapping(
        text.as_ptr().cast::<u8>(),
        dst.cast::<u8>(),
        std::mem::size_of_val(text),
    );
    dst.add(text.len()).write_unaligned(T::default());
}

unsafe fn ansi(text: Vec<u16>) -> Option<Vec<u8>> {
    nls::wide_to_mb(0, 0, &text, None)
        .ok()
        .map(|(bytes, _)| bytes)
}

// The registry holds the user's language list verbatim, including ordering
// and quality factors. Size the temporary from the value, never the guest cap.
unsafe fn configured_languages() -> Option<Vec<u16>> {
    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    let key = to_wide_z(r"Software\Microsoft\Internet Explorer\International");
    registry_string(HKCU, &key, "AcceptLanguage")
}

unsafe fn registry_string(root: HANDLE, key: &[u16], name: &str) -> Option<Vec<u16>> {
    const RRF_RT_REG_SZ: u32 = 2;
    let name = to_wide_z(name);
    let query = |out, bytes| {
        crate::advapi32::RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            out,
            bytes,
        )
    };
    let mut bytes = 0u32;
    if query(null_mut(), &mut bytes) != 0 || bytes % 2 != 0 {
        return None;
    }
    let mut value = Vec::<u16>::new();
    value.try_reserve_exact(bytes as usize / 2).ok()?;
    value.resize(bytes as usize / 2, 0);
    if query(value.as_mut_ptr().cast(), &mut bytes) != 0 || bytes % 2 != 0 {
        return None;
    }
    value.truncate(bytes as usize / 2);
    if let Some(end) = value.iter().position(|&ch| ch == 0) {
        value.truncate(end);
    }
    Some(value)
}

unsafe fn language_tag(lcid: u32) -> Option<Vec<u16>> {
    const LOCALE_SISO639LANGNAME: u32 = 0x59;
    const LOCALE_SISO3166CTRYNAME: u32 = 0x5a;
    let field = |kind| {
        let mut buf = [0u16; 8];
        let n = nls::GetLocaleInfoW(lcid, kind, buf.as_mut_ptr(), buf.len() as i32);
        (n > 1).then(|| buf[..n as usize - 1].to_vec())
    };
    let mut tag = field(LOCALE_SISO639LANGNAME)?;
    // Wine's lcid_to_rfc1766 keeps the default region for Arabic, Chinese
    // and English, and includes a region for non-default sublanguages.
    let sub = (lcid >> 10) & 0x3f;
    if sub > 1 || (sub == 1 && matches!(lcid & 0x3ff, 1 | 4 | 9)) {
        if let Some(region) = field(LOCALE_SISO3166CTRYNAME) {
            tag.push(b'-' as u16);
            tag.extend(region);
        }
    }
    for ch in &mut tag {
        if *ch < 128 {
            *ch = (*ch as u8).to_ascii_lowercase() as u16;
        }
    }
    Some(tag)
}

unsafe fn accept_languages<T: Copy + Default>(
    out: *mut T,
    len: *mut u32,
    encode: impl Fn(Vec<u16>) -> Option<Vec<T>>,
) -> HRESULT {
    if !accessible(len, 1, true) || (!out.is_null() && !accessible(len, 1, false)) {
        return E_FAIL;
    }
    // The documented NULL-buffer size query excludes the terminator.
    // Wine's tests allow this newer Windows behavior as well as E_FAIL.
    let cap = if out.is_null() {
        usize::MAX
    } else {
        len.read_unaligned() as usize
    };
    if !out.is_null() && !valid_output(out, cap) {
        return E_FAIL;
    }
    let preferred = configured_languages().and_then(&encode);
    let Some(text) = preferred
        .filter(|v| v.len() < cap)
        .or_else(|| language_tag(nls::GetUserDefaultLCID()).and_then(encode))
    else {
        return E_FAIL;
    };
    let Ok(count) = u32::try_from(text.len()) else {
        return E_OUTOFMEMORY;
    };
    if text.len() >= cap {
        // An undersized buffer receives a prefix of the locale fallback,
        // with no terminator. The reported count is zero on this failure.
        std::ptr::copy_nonoverlapping(
            text.as_ptr().cast::<u8>(),
            out.cast::<u8>(),
            std::mem::size_of_val(&text[..cap]),
        );
        len.write_unaligned(0);
        return E_NOT_SUFFICIENT_BUFFER;
    }
    if !out.is_null() {
        write_z(out, &text);
    }
    len.write_unaligned(count);
    S_OK
}

pub unsafe extern "win64" fn GetAcceptLanguagesA(out: LPSTR, len: *mut u32) -> HRESULT {
    accept_languages(out, len, |units| ansi(units))
}

pub unsafe extern "win64" fn GetAcceptLanguagesW(out: LPWSTR, len: *mut u32) -> HRESULT {
    accept_languages(out, len, Some)
}

const FDTF_SHORTTIME: u32 = 0x01;
const FDTF_SHORTDATE: u32 = 0x02;
const FDTF_LONGDATE: u32 = 0x04;
const FDTF_LONGTIME: u32 = 0x08;
const FDTF_RELATIVE: u32 = 0x10;
const FDTF_LTRDATE: u32 = 0x100;
const FDTF_RTLDATE: u32 = 0x200;

fn relative_day(local: &SYSTEMTIME, today: &SYSTEMTIME) -> Option<&'static str> {
    let day =
        |st: &SYSTEMTIME| time::days_from_civil(st.wYear.into(), st.wMonth.into(), st.wDay.into());
    match day(today) - day(local) {
        0 => Some("Today"),
        1 => Some("Yesterday"),
        _ => None,
    }
}

unsafe fn shell_date_time(ft: *const FILETIME, flags: u32) -> Option<(Vec<u16>, u32)> {
    const DATE_SHORTDATE: u32 = 1;
    const DATE_LONGDATE: u32 = 2;
    const TIME_NOSECONDS: u32 = 2;
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    if time::FileTimeToSystemTime(ft, &mut utc) == FALSE
        || time::SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == FALSE
    {
        return None;
    }

    // As in Wine, the long form wins if both lengths are requested.
    // The current English NLS backend does not insert bidi reading marks.
    if flags & (FDTF_LTRDATE | FDTF_RTLDATE) != 0 {
        log::warn!("SHFormatDateTime does not insert explicit reading-order marks");
    }
    let mut result = Vec::new();
    let mut used = 0;
    let mut buf = [0u16; 128];
    if flags & (FDTF_SHORTDATE | FDTF_LONGDATE) != 0 {
        let long = flags & FDTF_LONGDATE != 0;
        let which = if long { DATE_LONGDATE } else { DATE_SHORTDATE };
        let n = nls::GetDateFormatW(
            nls::LOCALE_USER_DEFAULT,
            which,
            &local,
            null(),
            buf.as_mut_ptr(),
            buf.len() as i32,
        );
        if n <= 0 {
            return None;
        }
        result.extend_from_slice(&buf[..n as usize - 1]);
        used |= if long { FDTF_LONGDATE } else { FDTF_SHORTDATE };
        // The en-US long date starts with the weekday, followed by a comma.
        if long && flags & FDTF_RELATIVE != 0 {
            let mut today = SYSTEMTIME::default();
            time::GetLocalTime(&mut today);
            if let (Some(label), Some(comma)) = (
                relative_day(&local, &today),
                result.iter().position(|&ch| ch == b',' as u16),
            ) {
                result.splice(..comma, label.encode_utf16());
                used |= FDTF_RELATIVE;
            }
        }
    }
    if flags & (FDTF_SHORTTIME | FDTF_LONGTIME) != 0 {
        let long = flags & FDTF_LONGTIME != 0;
        let which = if long { 0 } else { TIME_NOSECONDS };
        let n = nls::GetTimeFormatW(
            nls::LOCALE_USER_DEFAULT,
            which,
            &local,
            null(),
            buf.as_mut_ptr(),
            buf.len() as i32,
        );
        if n <= 0 {
            return None;
        }
        if !result.is_empty() {
            if used & FDTF_LONGDATE != 0 {
                result.push(b',' as u16);
            }
            result.push(b' ' as u16);
        }
        result.extend_from_slice(&buf[..n as usize - 1]);
        used |= if long { FDTF_LONGTIME } else { FDTF_SHORTTIME };
    }
    (used != 0).then_some((result, used))
}

unsafe fn format_date_time<T: Copy + Default>(
    ft: *const FILETIME,
    flags: *mut u32,
    dst: *mut T,
    cap: u32,
    encode: impl FnOnce(Vec<u16>) -> Option<Vec<T>>,
) -> i32 {
    if !accessible(ft, 1, false)
        || !valid_output(dst, cap as usize)
        || (!flags.is_null() && (!accessible(flags, 1, false) || !accessible(flags, 1, true)))
    {
        return 0;
    }
    let requested = if flags.is_null() {
        FDTF_SHORTDATE | FDTF_SHORTTIME
    } else {
        flags.read_unaligned()
    };
    let Some((units, used)) = shell_date_time(ft, requested) else {
        return 0;
    };
    let Some(text) = encode(units) else {
        return 0;
    };
    if text.len() >= cap as usize {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    write_z(dst, &text);
    if !flags.is_null() {
        flags.write_unaligned(used);
    }
    (text.len() + 1) as i32
}

pub unsafe extern "win64" fn SHFormatDateTimeA(
    ft: *const FILETIME,
    flags: *mut u32,
    dst: LPSTR,
    cap: u32,
) -> i32 {
    format_date_time(ft, flags, dst, cap, |units| ansi(units))
}

pub unsafe extern "win64" fn SHFormatDateTimeW(
    ft: *const FILETIME,
    flags: *mut u32,
    dst: LPWSTR,
    cap: u32,
) -> i32 {
    format_date_time(ft, flags, dst, cap, Some)
}

fn indirect_resource(text: &[u16]) -> Option<(String, u32)> {
    let source = String::from_utf16(text).ok()?;
    let (module, locator) = source.strip_prefix('@')?.rsplit_once(',')?;
    if module.is_empty() || module.starts_with('{') {
        return None;
    }
    // A version suffix distinguishes MUI cache entries. The runtime reads
    // the resource afresh, so the resource ID itself stays unchanged.
    let number = match locator.split_once(';') {
        Some((number, suffix)) => {
            suffix.strip_prefix('v')?.parse::<u32>().ok()?;
            number
        }
        None => locator,
    };
    let index = number.trim().parse::<i32>().ok()?;
    if index >= 0 {
        log::warn!("SHLoadIndirectString does not resolve nonnegative string indexes");
        return None;
    }
    Some((
        crate::kernel32::process::expand_env(module),
        index.unsigned_abs(),
    ))
}

pub unsafe extern "win64" fn SHLoadIndirectString(
    src: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
    _reserved: *mut *mut c_void,
) -> HRESULT {
    if !valid_output(dst, cap as usize) {
        return E_INVALIDARG;
    }
    let Some(text) = input_z(src, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    if text.first() != Some(&(b'@' as u16)) {
        if !std::ptr::eq(src, dst) {
            write_z(dst, &text[..text.len().min(cap as usize - 1)]);
        }
        return S_OK;
    }
    dst.write_unaligned(0);
    let Some((name, id)) = indirect_resource(&text) else {
        return E_FAIL;
    };
    if crate::try_loader().is_none() {
        return E_FAIL;
    }
    // Only the string table is needed. A resource mapping avoids executing
    // the module's TLS callbacks and DllMain on a string lookup.
    let handle = module::load_library(&name, module::LOAD_LIBRARY_AS_DATAFILE);
    if handle.is_null() {
        return E_FAIL;
    }
    let copied = crate::user32::misc::LoadStringW(handle, id, dst, cap.min(i32::MAX as u32) as i32);
    module::FreeLibrary(handle);
    if copied > 0 {
        S_OK
    } else {
        E_FAIL
    }
}

// Wine's UrlFixupW only copies the input. Implement the bounded protocol
// correction described by Microsoft Learn (shlwapi/nf-shlwapi-urlfixupw).
// Exact schemes always win. A single insertion, deletion or substitution
// following the first letter can repair a web scheme. Prefer HTTP on ties.
// Never synthesize a script or file scheme.
fn near_protocol(a: &[u8], b: &[u8]) -> bool {
    if a.first() != b.first() || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let common = long.iter().zip(short).take_while(|(x, y)| x == y).count();
    if common == short.len() {
        return true;
    }
    let skip = usize::from(long.len() == short.len());
    long[common + 1..] == short[common + skip..]
}

fn repair_scheme(name: &[u8]) -> Option<(&'static str, bool)> {
    // The documented "htps" alias means HTTP even though it is closer
    // to HTTPS by edit distance. A recognized HTTPS scheme never enters here.
    if name == b"mail" {
        Some(("mailto", false))
    } else if name == b"htps" || near_protocol(name, b"http") {
        Some(("http", true))
    } else if near_protocol(name, b"https") {
        Some(("https", true))
    } else {
        None
    }
}

fn corrected_url(input: &[u16]) -> Option<Vec<u16>> {
    use crate::misc::shell32::{
        parse_shell_scheme, URL_SCHEME_FTP, URL_SCHEME_HTTP, URL_SCHEME_HTTPS, URL_SCHEME_UNKNOWN,
    };
    let (colon, scheme) = parse_shell_scheme(input)?;
    let mut suffix = &input[colon + 1..];
    let mut result = Vec::with_capacity(input.len() + 4);
    let add_slashes = if scheme != URL_SCHEME_UNKNOWN {
        result.extend_from_slice(&input[..colon]);
        matches!(scheme, URL_SCHEME_FTP | URL_SCHEME_HTTP | URL_SCHEME_HTTPS)
    } else {
        // parse_shell_scheme already restricted this prefix to ASCII.
        let name: Vec<u8> = input[..colon]
            .iter()
            .map(|&u| (u as u8).to_ascii_lowercase())
            .collect();
        let (replacement, slashes) = repair_scheme(&name)?;
        result.extend(replacement.encode_utf16());
        slashes
    };
    result.push(b':' as u16);
    if add_slashes {
        // Only replace the authority delimiter. Preserve all subsequent
        // UTF-16 code units, including path separators, escapes and queries.
        for _ in 0..2 {
            if matches!(suffix.first(), Some(47 | 92)) {
                suffix = &suffix[1..];
            }
        }
        result.extend([b'/' as u16; 2]);
    }
    result.extend_from_slice(suffix);
    Some(result)
}

pub unsafe extern "win64" fn UrlFixupW(src: LPCWSTR, dst: LPWSTR, cap: u32) -> HRESULT {
    const INTERNET_MAX_PATH_LENGTH: usize = 2048;
    if src.is_null() {
        return E_FAIL;
    }
    if !valid_output(dst, cap as usize) {
        return E_INVALIDARG;
    }
    let Some(input) = input_z(src, INTERNET_MAX_PATH_LENGTH) else {
        return E_INVALIDARG;
    };
    let Some(url) = corrected_url(&input) else {
        return S_FALSE;
    };
    if url.len() >= cap as usize {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_z(dst, &url);
    S_OK
}

// Microsoft Learn (shlwapi/nf-shlwapi-coloradjustluma) defines n in
// thousandths of the HLS range. Wine's ordinal.c ignores the adjustment.
pub unsafe extern "win64" fn ColorAdjustLuma(rgb: u32, n: i32, scale: BOOL) -> u32 {
    if scale != FALSE && n == 0 {
        return rgb;
    }
    let (mut hue, mut lum, mut sat) = (0, 0, 0);
    super::ColorRGBToHLS(rgb, &mut hue, &mut lum, &mut sat);
    let base = if scale != FALSE { i32::from(lum) } else { 0 };
    let adjustment = (n.clamp(-1000, 1000) * 240 + n.signum() * 500) / 1000;
    super::ColorHLSToRGB(hue, (base + adjustment).clamp(0, 240) as u16, sat)
}

// A null va_list is sufficient for a literal (including escaped percent
// signs), but must never reach a formatter which would fetch an argument.
fn literal_format<T: Copy + Into<u16>>(fmt: &[T]) -> bool {
    let mut chars = fmt.iter().copied().map(Into::<u16>::into);
    while let Some(ch) = chars.next() {
        if ch == 37 && chars.next() != Some(37) {
            return false;
        }
    }
    true
}

// The legacy CRT owns conversion parsing, including dynamic field widths.
// As for _vsnprintf, the caller must supply a full Win64 argument list and
// valid pointers for its format string. Checking the first slot catches a
// missing list without making the shell layer guess the CRT's consumption.
unsafe fn shell_printf<T: Copy + Default + Eq + Into<u16>>(
    dst: *mut T,
    cap: i32,
    fmt: *const T,
    args: *const u8,
    print: impl FnOnce(usize) -> i32,
) -> i32 {
    if cap == 0 || !valid_output(dst, cap.max(1) as usize) {
        return -1;
    }
    if cap < 0
        || input_z(fmt, DEFAULT_MAX_STR_LEN).is_none_or(|format| {
            !literal_format(&format) && !accessible(args.cast::<u64>(), 1, false)
        })
    {
        dst.write_unaligned(T::default());
        return -1;
    }
    // Both legacy formatters leave an exact fit unterminated. SHLWAPI
    // replaces the final unit with NUL only on overflow (return value -1).
    let ret = print(cap as usize);
    if ret == -1 {
        dst.add(cap as usize - 1).write_unaligned(T::default());
    }
    ret
}

pub unsafe extern "win64" fn wvnsprintfA(
    dst: LPSTR,
    cap: i32,
    fmt: LPCSTR,
    args: *const u8,
) -> i32 {
    shell_printf(dst, cap, fmt, args, |n| {
        crate::msvcrt::_vsnprintf(dst, n, fmt, args)
    })
}

pub unsafe extern "win64" fn wvnsprintfW(
    dst: LPWSTR,
    cap: i32,
    fmt: LPCWSTR,
    args: *const u8,
) -> i32 {
    shell_printf(dst, cap, fmt, args, |n| {
        crate::msvcrt::_vsnwprintf(dst, n, fmt, args)
    })
}

unsafe extern "win64" fn wnsprintf_a_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args.cast());
    let dst = va.next_ptr::<u8>();
    let cap = va.next_i32();
    let fmt = va.next_ptr::<u8>();
    wvnsprintfA(dst, cap, fmt, va.as_ptr())
}

unsafe extern "win64" fn wnsprintf_w_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args.cast());
    let dst = va.next_ptr::<u16>();
    let cap = va.next_i32();
    let fmt = va.next_ptr::<u16>();
    wvnsprintfW(dst, cap, fmt, va.as_ptr())
}

win64_varargs_thunk!(wnsprintfA => wnsprintf_a_impl);
win64_varargs_thunk!(wnsprintfW => wnsprintf_w_impl);

// These functions are SHLWAPI ordinal-only exports. Keep them out of the
// named export scanner, even where Wine has an internal C symbol.
const MAX_PATH: usize = 260;

pub(super) unsafe extern "win64" fn GetStringType3ExW(
    src: LPCWSTR,
    count: i32,
    types: *mut u16,
) -> BOOL {
    const CT_CTYPE3: u32 = 4;
    let length = if count == -1 {
        input_z(src, DEFAULT_MAX_STR_LEN).map(|v| v.len() + 1)
    } else {
        usize::try_from(count)
            .ok()
            .filter(|&n| accessible(src, n, false))
    };
    let Some(length) = length.filter(|&n| accessible(types, n, true)) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    nls::GetStringTypeW(CT_CTYPE3, src, length as i32, types)
}

// SHLWAPI #160–161. Wine ordinal.c reads the default value of the owner,
// organization and help subkeys, and named values for IE version data.
// Its per-field limits are bytes, even for the Unicode implementation.
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const WIN_NT: &str = r"Software\Microsoft\Windows NT\CurrentVersion";
const WIN_9X: &str = r"Software\Microsoft\Windows\CurrentVersion";
const IE: &str = r"Software\Microsoft\Internet Explorer";
const IE_REG: &str = r"Software\Microsoft\Internet Explorer\Registration";

unsafe fn about_field(root: HANDLE, sub: &str, name: &str, mut bytes: u32) -> Option<Vec<u16>> {
    const RRF_RT_REG_SZ: u32 = 2;
    let mut buf = [0u16; 1024];
    if bytes as usize > std::mem::size_of_val(&buf)
        || crate::advapi32::RegGetValueW(
            root,
            to_wide_z(sub).as_ptr(),
            to_wide_z(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        ) != 0
        || bytes % 2 != 0
    {
        return None;
    }
    let data = buf.get(..bytes as usize / 2)?;
    Some(data.iter().copied().take_while(|&ch| ch != 0).collect())
}

unsafe fn about_line(root: HANDLE) -> Option<Vec<u16>> {
    let mut system = null_mut();
    if ![WIN_NT, WIN_9X].iter().any(|key| {
        crate::advapi32::RegOpenKeyExW(root, to_wide_z(key).as_ptr(), 0, 0x20019, &mut system) == 0
    }) {
        return None;
    }
    let mut line = Vec::new();
    if let Some(version) = about_field(root, IE, "Version", 30) {
        line = version;
        let available = 30 - line.len() as u32;
        if let Some(custom) = about_field(root, IE, "CustomizedVersion", available) {
            line.extend(custom);
        }
    }
    // The fourth field is a literal zero in Wine's serialized format.
    for value in [
        about_field(system, "RegisteredOwner", "", 256),
        about_field(system, "RegisteredOrganization", "", 256),
        Some(vec![b'0' as u16]),
        about_field(root, IE_REG, "ProductId", 256),
        about_field(root, WIN_9X, "IEAKUpdateUrl", 2048),
        about_field(system, "IEAKHelpString", "", 256),
    ] {
        line.push(b'~' as u16);
        if let Some(text) = value {
            line.extend(text);
        }
    }
    crate::advapi32::RegCloseKey(system);
    Some(line)
}

pub(super) unsafe extern "win64" fn SHAboutInfoW(dst: LPWSTR, cap: u32) -> BOOL {
    if !valid_output(dst, cap as usize) {
        return FALSE;
    }
    dst.write_unaligned(0);
    let Some(line) = about_line(HKLM) else {
        return FALSE;
    };
    let count = line.len().min(cap as usize - 1);
    write_z(dst, &line[..count]);
    TRUE
}

pub(super) unsafe extern "win64" fn SHAboutInfoA(dst: LPSTR, cap: u32) -> BOOL {
    if !valid_output(dst, cap as usize) {
        return FALSE;
    }
    let mut line = [0u16; 2084];
    if SHAboutInfoW(line.as_mut_ptr(), cap.min(line.len() as u32)) == FALSE {
        return FALSE;
    }
    // Never report a successful conversion if multibyte expansion exceeds
    // the actual ANSI destination, even when the WCHAR version fit.
    let length = nls::WideCharToMultiByte(
        0,
        0,
        line.as_ptr(),
        -1,
        dst,
        cap.min(i32::MAX as u32) as i32,
        null(),
        null_mut(),
    );
    (length > 0) as BOOL
}

fn dock_state(info: u32) -> u32 {
    // DOCKINFO_UNDOCKED and DOCKINFO_DOCKED are mutually exclusive.
    match info & 3 {
        single @ (1 | 2) => single,
        _ => 0,
    }
}

pub(super) unsafe extern "win64" fn SHGetMachineInfo(_flags: DWORD) -> DWORD {
    // HW_PROFILE_INFOA is one DWORD and 39 + 80 ANSI characters, padded
    // to DWORD alignment. The optional USER_SUPPLIED bit is not returned.
    let mut profile = [0u8; 124];
    if crate::advapi32::GetCurrentHwProfileA(profile.as_mut_ptr()) == FALSE {
        return 0;
    }
    dock_state(profile.as_ptr().cast::<u32>().read_unaligned())
}

pub(super) unsafe extern "win64" fn FixSlashesAndColonW(text: LPWSTR) {
    let Some(units) = input_z(text, DEFAULT_MAX_STR_LEN) else {
        return;
    };
    if !accessible(text, units.len(), true) {
        return;
    }
    for (i, unit) in units.into_iter().enumerate() {
        if unit == b'/' as u16 {
            text.add(i).write_unaligned(b'\\' as u16);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn SHAnsiToUnicodeCP(
    cp: u32,
    src: LPCSTR,
    dst: LPWSTR,
    cap: i32,
) -> u32 {
    if cap < 0 || (cap != 0 && !valid_output(dst, cap as usize)) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(mut bytes) = input_z(src, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    bytes.push(0);
    nls::MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, dst, cap) as u32
}

pub(in crate::misc) unsafe extern "win64" fn SHUnicodeToAnsiCP(
    cp: u32,
    src: LPCWSTR,
    dst: LPSTR,
    cap: i32,
) -> u32 {
    if cap <= 0 || !valid_output(dst, cap as usize) {
        return 0;
    }
    const CP_WINUNICODE: u32 = 1200;
    let cp = if cp == CP_WINUNICODE {
        nls::CP_UTF8
    } else {
        cp
    };
    let units = if src.is_null() {
        Vec::new()
    } else if let Some(units) = input_z(src, DEFAULT_MAX_STR_LEN) {
        units
    } else {
        dst.write(0);
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    dst.write(0);
    let bytes = match nls::wide_to_mb(cp, 0, &units, None) {
        Ok((bytes, _)) => bytes,
        Err(error) => {
            crate::teb::set_last_error(error);
            return 0;
        }
    };
    if bytes.len() < cap as usize {
        write_z(dst, &bytes);
        return bytes.len() as u32 + 1;
    }
    crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
    let limit = cap as usize - 1;
    if matches!(cp, nls::CP_UTF7 | nls::CP_UTF8 | 0xc350) {
        // The Internet converter reserves a terminator slot but does not
        // terminate the partial output on overflow.
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, limit);
        return 0;
    }
    // An implicit UTF-8 ACP still follows the classic terminated-prefix
    // contract. Avoid splitting a multi-byte character at the byte limit.
    if nls::resolve_cp(cp) == nls::CP_UTF8 {
        let mut n = limit;
        while n > 0 && bytes[n] & 0xc0 == 0x80 {
            n -= 1;
        }
        write_z(dst, &bytes[..n]);
        return n as u32 + 1;
    }
    // The classic code-page path returns a terminated prefix. Walk using
    // the selected code page so a DBCS lead byte cannot be left dangling.
    let mut n = 0;
    while n < limit {
        let size = if nls::IsDBCSLeadByteEx(cp, bytes[n]) != FALSE {
            2
        } else {
            1
        };
        if n + size > limit {
            break;
        }
        n += size;
    }
    write_z(dst, &bytes[..n]);
    n as u32 + 1
}

pub(super) unsafe extern "win64" fn DoesStringRoundTripA(
    src: LPCSTR,
    dst: LPSTR,
    cap: i32,
) -> BOOL {
    if cap <= 0 || !valid_output(dst, cap as usize) {
        return FALSE;
    }
    // Wine treats ANSI input as already representable, even on truncation.
    let Ok(bytes) = checked_units(src, cap as usize - 1) else {
        return FALSE;
    };
    write_z(dst, &bytes);
    TRUE
}

pub(super) unsafe extern "win64" fn DoesStringRoundTripW(
    src: LPCWSTR,
    dst: LPSTR,
    cap: i32,
) -> BOOL {
    if cap <= 0 || !valid_output(dst, cap as usize) {
        return FALSE;
    }
    let Some(mut input) = input_z(src, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    input.push(0);
    if SHUnicodeToAnsiCP(0, input.as_ptr(), dst, cap) == 0 {
        return FALSE;
    }
    let mut back = [0u16; MAX_PATH];
    let n = SHAnsiToUnicodeCP(0, dst, back.as_mut_ptr(), MAX_PATH as i32) as usize;
    (n == input.len() && back[..n] == input) as BOOL
}

unsafe fn ansi_argument(src: LPCSTR) -> Option<Vec<u16>> {
    let bytes = input_z(src, DEFAULT_MAX_STR_LEN)?;
    let mut result = nls::mb_to_wide(0, 0, &bytes).ok()?;
    result.push(0);
    Some(result)
}

pub(super) unsafe extern "win64" fn MLBuildResURLA(
    library: LPCSTR,
    caller: HMODULE,
    flags: u32,
    resource: LPCSTR,
    dst: LPSTR,
    cap: u32,
) -> HRESULT {
    if dst.is_null()
        || (cap != 0 && !valid_output(dst, cap as usize))
        || caller.is_null()
        || caller == INVALID_HANDLE_VALUE
        || !matches!(flags, 0 | 2)
    {
        return E_INVALIDARG;
    }
    let (Some(lib), Some(res)) = (ansi_argument(library), ansi_argument(resource)) else {
        return E_INVALIDARG;
    };
    if lib.len() > MAX_PATH || res.len() > MAX_PATH {
        return E_FAIL;
    }
    let cap = cap.min(MAX_PATH as u32);
    let mut buf = [0u16; MAX_PATH];
    let hr = MLBuildResURLW(
        lib.as_ptr(),
        caller,
        flags,
        res.as_ptr(),
        buf.as_mut_ptr(),
        cap,
    );
    if hr != S_OK {
        return hr;
    }
    let Some(bytes) = ansi(read_wide_units_z(buf.as_ptr(), MAX_PATH)) else {
        return E_FAIL;
    };
    if bytes.len() >= cap as usize {
        return E_FAIL;
    }
    write_z(dst, &bytes);
    S_OK
}

pub(super) unsafe extern "win64" fn MLBuildResURLW(
    library: LPCWSTR,
    caller: HMODULE,
    flags: u32,
    resource: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
) -> HRESULT {
    if library.is_null()
        || caller.is_null()
        || caller == INVALID_HANDLE_VALUE
        || !matches!(flags, 0 | 2)
        || resource.is_null()
        || dst.is_null()
    {
        return E_INVALIDARG;
    }
    let mut url = "res://".encode_utf16().collect::<Vec<_>>();
    if cap as usize <= url.len() {
        return E_FAIL;
    }
    if !valid_output(dst, cap as usize) {
        return E_INVALIDARG;
    }
    let (Some(res), Some(mut name)) = (
        input_z(resource, DEFAULT_MAX_STR_LEN),
        input_z(library, DEFAULT_MAX_STR_LEN),
    ) else {
        return E_INVALIDARG;
    };
    name.push(0);
    write_z(dst, &url);
    if crate::try_loader().is_none() {
        return E_FAIL;
    }
    let handle = super::MLLoadLibraryW(name.as_ptr(), caller, flags);
    if handle.is_null() {
        return E_FAIL;
    }
    let mut file = [0u16; MAX_PATH];
    let n = module::GetModuleFileNameW(handle, file.as_mut_ptr(), MAX_PATH as u32) as usize;
    module::FreeLibrary(handle);
    // Wine budgets the NUL at each concatenation step, and leaves the
    // successfully written prefix behind if the next component won't fit.
    if n == 0 || n >= MAX_PATH || url.len() + n + 2 > cap as usize {
        return E_FAIL;
    }
    url.extend_from_slice(&file[..n]);
    if url.len() + res.len() + 4 > cap as usize {
        write_z(dst, &url);
        return E_FAIL;
    }
    url.push(b'/' as u16);
    url.extend_from_slice(&res);
    write_z(dst, &url);
    S_OK
}

// The MIME type of an extension and the preferred extension of a type
// live under independent HKCR keys. Share the emulated registry with
// PathIsContentType and the other shell registry entry points.
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const MIME_PREFIX: &[u8] = b"MIME\\Database\\Content Type\\";

unsafe fn mime_path<T: Copy + From<u8> + Default + Eq>(
    mime: *const T,
    dst: *mut T,
    cap: u32,
) -> BOOL {
    if cap as usize <= MIME_PREFIX.len() || !valid_output(dst, cap as usize) {
        return FALSE;
    }
    let limit = (cap as usize - MIME_PREFIX.len()).min(DEFAULT_MAX_STR_LEN);
    let Some(suffix) = input_z(mime, limit) else {
        return FALSE;
    };
    let mut path: Vec<T> = MIME_PREFIX.iter().copied().map(T::from).collect();
    path.extend(suffix);
    write_z(dst, &path);
    TRUE
}

pub(super) unsafe extern "win64" fn GetMIMETypeSubKeyA(mime: LPCSTR, dst: LPSTR, cap: u32) -> BOOL {
    mime_path(mime, dst, cap)
}

pub(super) unsafe extern "win64" fn GetMIMETypeSubKeyW(
    mime: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
) -> BOOL {
    mime_path(mime, dst, cap)
}

unsafe fn mime_key(mime: LPCWSTR) -> Option<[u16; MAX_PATH]> {
    let mut key = [0u16; MAX_PATH];
    if GetMIMETypeSubKeyW(mime, key.as_mut_ptr(), MAX_PATH as u32) == FALSE
        || key[MIME_PREFIX.len()] == 0
    {
        return None;
    }
    Some(key)
}

unsafe fn set_mime_value(key: LPCWSTR, name: &str, value: LPCWSTR) -> BOOL {
    let Some(mut key) = input_z(key, DEFAULT_MAX_STR_LEN).filter(|v| !v.is_empty()) else {
        return FALSE;
    };
    let Some(mut data) = input_z(value, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    key.push(0);
    data.push(0);
    // Win32 receives REG_SZ byte counts including the terminator.
    const REG_SZ: u32 = 1;
    (crate::misc::shcore::SHSetValueW(
        HKCR,
        key.as_ptr(),
        to_wide_z(name).as_ptr(),
        REG_SZ,
        data.as_ptr().cast(),
        std::mem::size_of_val(&data[..]) as u32,
    ) == 0) as BOOL
}

pub(super) unsafe extern "win64" fn RegisterMIMETypeForExtensionW(
    ext: LPCWSTR,
    mime: LPCWSTR,
) -> BOOL {
    set_mime_value(ext, "Content Type", mime)
}

pub(super) unsafe extern "win64" fn RegisterMIMETypeForExtensionA(
    ext: LPCSTR,
    mime: LPCSTR,
) -> BOOL {
    let (Some(ext), Some(mime)) = (ansi_argument(ext), ansi_argument(mime)) else {
        return FALSE;
    };
    RegisterMIMETypeForExtensionW(ext.as_ptr(), mime.as_ptr())
}

pub(super) unsafe extern "win64" fn UnregisterMIMETypeForExtensionW(ext: LPCWSTR) -> BOOL {
    let Some(mut ext) = input_z(ext, DEFAULT_MAX_STR_LEN).filter(|v| !v.is_empty()) else {
        return FALSE;
    };
    ext.push(0);
    (crate::misc::shcore::SHDeleteValueW(HKCR, ext.as_ptr(), to_wide_z("Content Type").as_ptr())
        == 0) as BOOL
}

pub(super) unsafe extern "win64" fn UnregisterMIMETypeForExtensionA(ext: LPCSTR) -> BOOL {
    let Some(ext) = ansi_argument(ext) else {
        return FALSE;
    };
    UnregisterMIMETypeForExtensionW(ext.as_ptr())
}

pub(super) unsafe extern "win64" fn RegisterExtensionForMIMETypeW(
    ext: LPCWSTR,
    mime: LPCWSTR,
) -> BOOL {
    let Some(key) = mime_key(mime) else {
        return FALSE;
    };
    set_mime_value(key.as_ptr(), "Extension", ext)
}

pub(super) unsafe extern "win64" fn RegisterExtensionForMIMETypeA(
    ext: LPCSTR,
    mime: LPCSTR,
) -> BOOL {
    let (Some(ext), Some(mime)) = (ansi_argument(ext), ansi_argument(mime)) else {
        return FALSE;
    };
    RegisterExtensionForMIMETypeW(ext.as_ptr(), mime.as_ptr())
}

pub(super) unsafe extern "win64" fn UnregisterExtensionForMIMETypeW(mime: LPCWSTR) -> BOOL {
    let Some(key) = mime_key(mime) else {
        return FALSE;
    };
    // Both shell deletion helpers return ERROR_SUCCESS (zero). Preserve
    // unrelated values and only remove an orphan after deleting Extension.
    if crate::misc::shcore::SHDeleteValueW(HKCR, key.as_ptr(), to_wide_z("Extension").as_ptr()) != 0
    {
        return FALSE;
    }
    (super::SHDeleteOrphanKeyW(HKCR, key.as_ptr()) == 0) as BOOL
}

pub(super) unsafe extern "win64" fn UnregisterExtensionForMIMETypeA(mime: LPCSTR) -> BOOL {
    let Some(mime) = ansi_argument(mime) else {
        return FALSE;
    };
    UnregisterExtensionForMIMETypeW(mime.as_ptr())
}

unsafe fn registered_extension(mime: LPCWSTR) -> Option<Vec<u16>> {
    let key = mime_key(mime)?;
    let mut text = registry_string(HKCR, &key, "Extension")?;
    if text.is_empty() {
        return None;
    }
    if text[0] != b'.' as u16 {
        text.insert(0, b'.' as u16);
    }
    Some(text)
}

unsafe fn emit_extension<T: Copy + Default>(
    dst: *mut T,
    cap: i32,
    lookup: impl FnOnce() -> Option<Vec<T>>,
) -> BOOL {
    if cap <= 0 || !valid_output(dst, cap as usize) {
        return FALSE;
    }
    if cap > 2 {
        if let Some(text) = lookup().filter(|v| v.len() < cap as usize) {
            write_z(dst, &text);
            return TRUE;
        }
    }
    dst.write_unaligned(T::default());
    FALSE
}

pub(super) unsafe extern "win64" fn MIME_GetExtensionW(
    mime: LPCWSTR,
    dst: LPWSTR,
    cap: i32,
) -> BOOL {
    emit_extension(dst, cap, || registered_extension(mime))
}

pub(super) unsafe extern "win64" fn MIME_GetExtensionA(mime: LPCSTR, dst: LPSTR, cap: i32) -> BOOL {
    emit_extension(dst, cap, || {
        let mime = ansi_argument(mime)?;
        ansi(registered_extension(mime.as_ptr())?)
    })
}

// SHLWAPI #439 reads the raw value into the caller's buffer, then resolves
// it in place. In particular this is not RegLoadMUIStringW, whose capacity
// is in bytes and which requires an indirect resource instead of a literal.
pub(in crate::misc) unsafe extern "win64" fn SHLoadRegUIStringW(
    key: HANDLE,
    name: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
) -> HRESULT {
    if dst.is_null() {
        return E_INVALIDARG;
    }
    let Some(mut bytes) = cap.checked_mul(2) else {
        return E_FAIL;
    };
    let owned;
    let name = if name.is_null() {
        null()
    } else if let Some(mut value) = input_z(name, DEFAULT_MAX_STR_LEN) {
        value.push(0);
        owned = value;
        owned.as_ptr()
    } else {
        return E_INVALIDARG;
    };
    if !valid_output(dst, cap as usize)
        || crate::advapi32::RegQueryValueExW(
            key,
            name,
            null_mut(),
            null_mut(),
            dst.cast(),
            &mut bytes,
        ) != 0
        || bytes % 2 != 0
    {
        return E_FAIL;
    }
    // The SDK permits RegQueryValueExW to return an unterminated value.
    // Never let the resolver scan beyond the received bytes or guest capacity.
    let count = (bytes / 2) as usize;
    if !(0..count).any(|i| dst.add(i).read_unaligned() == 0) {
        if count >= cap as usize {
            return E_FAIL;
        }
        dst.add(count).write_unaligned(0);
    }
    SHLoadIndirectString(dst, dst, cap, null_mut())
}

// SHLWAPI #440/441. Only the system Windows directory is searched, with a
// user-specific MUI subdirectory taking priority over the installed default.
fn web_candidates(
    base: &[u16],
    file: &[u16],
    system: u16,
    user: u16,
) -> impl Iterator<Item = Vec<u16>> {
    let mut path = base.to_vec();
    if path.last() != Some(&92) {
        path.push(92);
    }
    path.extend("Web\\".encode_utf16());
    let localized = (user != system).then(|| {
        let mut local = path.clone();
        local.extend(format!("mui\\{user:04x}\\").encode_utf16());
        local.extend_from_slice(file);
        local
    });
    path.extend_from_slice(file);
    localized.into_iter().chain(std::iter::once(path))
}

unsafe fn web_content<T: Copy + Default>(
    file: LPCWSTR,
    dst: *mut T,
    cap: u32,
    encode: impl Fn(Vec<u16>) -> Option<Vec<T>>,
) -> HRESULT {
    if !valid_output(dst, cap as usize) {
        return E_FAIL;
    }
    let Some(file) = input_z(file, DEFAULT_MAX_STR_LEN) else {
        return E_FAIL;
    };
    let mut windows = [0u16; MAX_PATH];
    let n = crate::kernel32::sysinfo::GetSystemWindowsDirectoryW(
        windows.as_mut_ptr(),
        windows.len() as u32,
    ) as usize;
    if n == 0 || n >= windows.len() {
        return E_FAIL;
    }
    let system = nls::GetSystemDefaultUILanguage();
    let user = nls::GetUserDefaultUILanguage();
    for mut candidate in web_candidates(&windows[..n], &file, system, user) {
        let Some(encoded) = encode(candidate.clone()) else {
            continue;
        };
        if encoded.len() >= cap as usize {
            continue;
        }
        write_z(dst, &encoded);
        candidate.push(0);
        if crate::misc::shell32::PathFileExistsW(candidate.as_ptr()) != FALSE {
            return S_OK;
        }
    }
    E_FAIL
}

pub(super) unsafe extern "win64" fn SHGetWebFolderFilePathW(
    file: LPCWSTR,
    dst: LPWSTR,
    cap: u32,
) -> HRESULT {
    web_content(file, dst, cap, Some)
}

pub(super) unsafe extern "win64" fn SHGetWebFolderFilePathA(
    file: LPCSTR,
    dst: LPSTR,
    cap: u32,
) -> HRESULT {
    let Some(file) = ansi_argument(file) else {
        return E_FAIL;
    };
    web_content(file.as_ptr(), dst, cap, |units| ansi(units))
}

// Wine's .spec assigns GetUIVersion to #542, despite an older C comment.
// This runtime binds the builtin shell32 directly. Query its DLLVERSIONINFO
// instead of loading a second copy or guessing the shell's version.
pub(in crate::misc) unsafe extern "win64" fn GetUIVersion() -> u32 {
    let mut version = [20u32, 0, 0, 0, 0];
    if crate::misc::shell32::DllGetVersion(version.as_mut_ptr().cast()) == S_OK && version[1] != 0 {
        version[1]
    } else {
        3 // Wine's fallback for old shells without version information.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_slice;

    #[test]
    fn shell_binding_addresses_match_the_named_and_fixed_exports() {
        for (name, ordinal, addr) in [
            ("GetAcceptLanguagesA", 14, GetAcceptLanguagesA as *const ()),
            ("GetAcceptLanguagesW", 15, GetAcceptLanguagesW as *const ()),
            ("IsCharSpaceW", 29, IsCharSpaceW as *const ()),
            ("SHFormatDateTimeA", 353, SHFormatDateTimeA as *const ()),
            ("SHFormatDateTimeW", 354, SHFormatDateTimeW as *const ()),
            ("UrlFixupW", 462, UrlFixupW as *const ()),
            (
                "SHLoadIndirectString",
                487,
                SHLoadIndirectString as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(addr), "{name}");
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", ordinal),
                Some(addr),
                "{name}"
            );
        }
        for (name, addr) in [
            ("IsCharSpaceA", IsCharSpaceA as *const ()),
            ("ColorAdjustLuma", ColorAdjustLuma as *const ()),
            ("wnsprintfA", wnsprintfA as *const ()),
            ("wnsprintfW", wnsprintfW as *const ()),
            ("wvnsprintfA", wvnsprintfA as *const ()),
            ("wvnsprintfW", wvnsprintfW as *const ()),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(addr), "{name}");
        }
        unsafe {
            let space: unsafe extern "win64" fn(u16) -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 29).unwrap());
            assert_eq!(space(0x3000), TRUE);
            assert_eq!(space(0xd800), FALSE);
            assert_eq!(IsCharSpaceA(b'\t'), TRUE);
            assert_eq!(IsCharSpaceA(b'x'), FALSE);
            assert_eq!(IsCharSpaceA(0xff), FALSE);
        }
    }

    #[test]
    fn string_wrappers_reject_invalid_or_short_mappings_before_publishing() {
        unsafe {
            let bad = 1usize as LPWSTR;
            let mut dst = [0xddddu16; 48];
            let valid = to_wide_z("text/plain");
            let out = dst.as_mut_ptr();
            let mut cap = 48;
            assert_eq!(GetAcceptLanguagesW(bad, &mut cap), E_FAIL);
            assert_eq!(GetAcceptLanguagesW(out, bad.cast()), E_FAIL);
            assert_eq!(cap, 48);
            assert_eq!(SHFormatDateTimeW(bad.cast(), null_mut(), out, 48), 0);
            assert_eq!(SHLoadIndirectString(bad, out, 48, null_mut()), E_INVALIDARG);
            assert_eq!(
                SHLoadIndirectString(valid.as_ptr(), bad, 48, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(UrlFixupW(bad, out, 48), E_INVALIDARG);
            assert_eq!(GetStringType3ExW(bad, -1, out), FALSE);
            assert_eq!(GetStringType3ExW(valid.as_ptr(), 1, bad), FALSE);
            assert_eq!(SHAnsiToUnicodeCP(1252, bad.cast(), out, 48), 0);
            assert_eq!(SHUnicodeToAnsiCP(1252, valid.as_ptr(), bad.cast(), 48), 0);
            assert_eq!(DoesStringRoundTripW(bad, out.cast(), 48), FALSE);
            assert_eq!(DoesStringRoundTripA(bad.cast(), out.cast(), 48), FALSE);
            assert_eq!(GetMIMETypeSubKeyW(bad, out, 48), FALSE);
            assert_eq!(GetMIMETypeSubKeyW(valid.as_ptr(), bad, 48), FALSE);
            assert_eq!(SHGetWebFolderFilePathW(bad, out, 48), E_FAIL);
            assert_eq!(wvnsprintfW(bad, 48, valid.as_ptr(), null()), -1);
            FixSlashesAndColonW(bad);
            assert_eq!(dst, [0xdddd; 48]);

            let tiny = crate::heap::alloc(4, false).cast::<u16>();
            assert!(!tiny.is_null());
            tiny.write_unaligned(b'/' as u16);
            tiny.add(1).write_unaligned(b'a' as u16);
            FixSlashesAndColonW(tiny);
            assert_eq!(tiny.read_unaligned(), b'/' as u16);
            assert_eq!(UrlFixupW(tiny, out, 48), E_INVALIDARG);
            assert_eq!(
                SHLoadIndirectString(valid.as_ptr(), tiny, 48, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(GetMIMETypeSubKeyW(tiny, out, 48), FALSE);
            assert_eq!(GetMIMETypeSubKeyW(valid.as_ptr(), tiny, 48), FALSE);
            assert_eq!(wvnsprintfW(tiny, 48, valid.as_ptr(), null()), -1);
            assert_eq!(read_wide_slice(tiny, 2), [b'/' as u16, b'a' as u16]);
            assert!(crate::heap::free(tiny.cast()));
            assert_eq!(dst, [0xdddd; 48]);

            let number = to_wide_z("%d");
            assert_eq!(wvnsprintfW(out, 48, number.as_ptr(), bad.cast()), -1);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xdddd);
        }
    }

    #[test]
    fn accept_languages_length_excludes_nul_and_short_output_gets_a_prefix() {
        unsafe {
            let mut n = [0xccu8; 6];
            let len = n.as_mut_ptr().add(1).cast::<u32>();
            let mut bytes = [0xeeu8; 14];
            let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetAcceptLanguagesW(null_mut(), len), S_OK);
            assert_eq!(len.read_unaligned(), 5);
            len.write_unaligned(6);
            assert_eq!(GetAcceptLanguagesW(wide, len), S_OK);
            assert_eq!(read_wide_slice(wide, 6), to_wide_z("en-us"));
            assert_eq!(len.read_unaligned(), 5);
            assert_eq!((bytes[0], bytes[13]), (0xee, 0xee));
            bytes.fill(0xee);
            len.write_unaligned(2);
            assert_eq!(
                GetAcceptLanguagesA(bytes.as_mut_ptr(), len),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(len.read_unaligned(), 0);
            assert_eq!(&bytes[..3], &[b'e', b'n', 0xee]);
            assert_eq!(GetAcceptLanguagesA(bytes.as_mut_ptr(), len), E_FAIL);
            assert_eq!(GetAcceptLanguagesW(wide, null_mut()), E_FAIL);
            assert_eq!((n[0], n[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn shell_format_date_converts_utc_to_local_and_counts_the_terminator() {
        unsafe {
            let local = SYSTEMTIME {
                wYear: 2024,
                wMonth: 2,
                wDay: 29,
                wHour: 13,
                wMinute: 5,
                wSecond: 9,
                ..SYSTEMTIME::default()
            };
            let mut utc = SYSTEMTIME::default();
            let mut raw = [0xccu8; 16];
            let ft = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            let flags = raw.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(
                time::TzSpecificLocalTimeToSystemTime(null(), &local, &mut utc),
                TRUE
            );
            assert_eq!(time::SystemTimeToFileTime(&utc, ft), TRUE);
            let mut bytes = [0xccu8; 128];
            let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
            let expected = to_wide_z("Thursday, February 29, 2024, 1:05:09 PM");
            flags.write_unaligned(0x40f);
            let len = SHFormatDateTimeW(ft, flags, dst, expected.len() as u32);
            assert_eq!(len as usize, expected.len());
            assert_eq!(read_wide_slice(dst, expected.len()), expected);
            assert_eq!(flags.read_unaligned(), FDTF_LONGDATE | FDTF_LONGTIME);
            assert_eq!((bytes[0], bytes[1 + expected.len() * 2]), (0xcc, 0xcc));
            let narrow = b"2/29/2024 1:05 PM\0";
            bytes.fill(0xaa);
            assert_eq!(
                SHFormatDateTimeA(ft, null_mut(), bytes.as_mut_ptr(), 64),
                narrow.len() as i32
            );
            assert_eq!(&bytes[..narrow.len()], narrow);
            assert_eq!(bytes[narrow.len()], 0xaa);
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0xabcdef);
            bytes.fill(0xaa);
            assert_eq!(SHFormatDateTimeW(ft, null_mut(), dst, 0), 0);
            assert_eq!(crate::teb::last_error(), 0xabcdef);
            assert_eq!(SHFormatDateTimeW(ft, null_mut(), dst, 2), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(bytes, [0xaa; 128]);
            assert_eq!(
                SHFormatDateTimeA(null(), null_mut(), bytes.as_mut_ptr(), 64),
                0
            );
            crate::teb::set_last_error(saved);
            let tomorrow = SYSTEMTIME {
                wMonth: 3,
                wDay: 1,
                ..local
            };
            assert_eq!(relative_day(&local, &tomorrow), Some("Yesterday"));
            assert_eq!(relative_day(&local, &local), Some("Today"));
            assert_eq!(relative_day(&tomorrow, &local), None);
        }
    }

    #[test]
    fn indirect_strings_keep_literal_units_and_fail_closed_on_bad_references() {
        unsafe {
            let mut bytes = [0xccu8; 48];
            let p = bytes.as_mut_ptr().add(1).cast::<u16>();
            let s = [0xd800, 0x62, 0x63, 0];
            assert_eq!(SHLoadIndirectString(s.as_ptr(), p, 3, null_mut()), S_OK);
            assert_eq!(read_wide_slice(p, 3), [0xd800, 0x62, 0]);
            assert_eq!((bytes[0], bytes[7]), (0xcc, 0xcc));
            assert_eq!(SHLoadIndirectString(p, p, 3, null_mut()), S_OK);
            assert_eq!(read_wide_slice(p, 3), [0xd800, 0x62, 0]);
            write_z(p, &"@badref".encode_utf16().collect::<Vec<_>>());
            assert_eq!(SHLoadIndirectString(p, p, 12, null_mut()), E_FAIL);
            assert_eq!(p.read_unaligned(), 0);
            assert_eq!(SHLoadIndirectString(null(), p, 4, null_mut()), E_INVALIDARG);
            assert_eq!(
                SHLoadIndirectString(s.as_ptr(), p, 0, null_mut()),
                E_INVALIDARG
            );
        }
        let parse = |s: &str| indirect_resource(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            parse("@a,b.dll,-123;v2"),
            Some(("a,b.dll".to_string(), 123))
        );
        assert_eq!(parse("@file,-9999999999"), None);
        assert_eq!(parse("@file,-11;bogus"), None);
        assert_eq!(parse("@file,2"), None);
    }

    #[test]
    fn url_fixup_repairs_web_schemes_in_place_and_rejects_ambiguous_inputs() {
        unsafe {
            let mut bytes = [0xccu8; 130];
            let p = bytes.as_mut_ptr().add(1).cast::<u16>();
            for (source, expected) in [
                ("http:example.test", "http://example.test"),
                ("htttp://example.test", "http://example.test"),
                ("htp:example.test", "http://example.test"),
                ("htpp:example.test", "http://example.test"),
                (r"htps:\\example.test", "http://example.test"),
                ("https://example.test/é?x", "https://example.test/é?x"),
                ("mail:user@example.test", "mailto:user@example.test"),
                ("about:blank", "about:blank"),
            ] {
                write_z(p, &source.encode_utf16().collect::<Vec<_>>());
                let result = to_wide_z(expected);
                assert_eq!(UrlFixupW(p, p, result.len() as u32), S_OK);
                assert_eq!(read_wide_slice(p, result.len()), result, "{source}");
            }
            bytes.fill(0xcc);
            for source in ["abc:def", "no-scheme", "user@example.test"] {
                assert_eq!(UrlFixupW(to_wide_z(source).as_ptr(), p, 64), S_FALSE);
            }
            assert_eq!(UrlFixupW(null(), p, 64), E_FAIL);
            assert_eq!(
                UrlFixupW(to_wide_z("htp:x").as_ptr(), p, 5),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(UrlFixupW([0x61; 2048].as_ptr(), p, 64), E_INVALIDARG);
            assert_eq!(bytes, [0xcc; 130]);
        }
    }

    #[test]
    fn color_adjustment_scales_thousandths_and_preserves_hue() {
        unsafe {
            assert_eq!(ColorAdjustLuma(0x332211, 0, TRUE), 0x332211);
            assert_eq!(ColorAdjustLuma(0x0000ff, 250, TRUE), 0x8080ff);
            assert_eq!(ColorAdjustLuma(0x0000ff, 250, FALSE), 0x000080);
            assert_eq!(ColorAdjustLuma(0xffffff, 0, FALSE), 0);
            assert_eq!(ColorAdjustLuma(0x00ff00, i32::MIN, TRUE), 0);
            assert_eq!(ColorAdjustLuma(0xff0000, i32::MAX, FALSE), 0xffffff);
        }
    }

    #[test]
    fn bounded_printf_preserves_legacy_exact_fit_and_handles_bad_sizes() {
        unsafe {
            let mut dst = [0xccu8; 6];
            let p = dst.as_mut_ptr().add(1);
            let literal = b"abcd\0".as_ptr();
            assert_eq!(wvnsprintfA(p, 4, literal, null()), 4);
            assert_eq!(&dst[1..5], b"abcd");
            assert_eq!((dst[0], dst[5]), (0xcc, 0xcc));
            assert_eq!(wvnsprintfA(p, 3, literal, null()), -1);
            assert_eq!(&dst[1..5], b"ab\0d");
            assert_eq!(wvnsprintfA(p, 0, literal, null()), -1);
            assert_eq!(dst[1], b'a');
            assert_eq!(wvnsprintfA(p, -1, literal, null()), -1);
            assert_eq!(dst[1], 0);
            assert_eq!(wvnsprintfA(p, 1, b"\0".as_ptr(), null()), 0);
            assert_eq!(wvnsprintfA(p, 2, b"%d\0".as_ptr(), null()), -1);
            assert_eq!(wvnsprintfW(null_mut(), 1, null(), null()), -1);
        }
    }

    #[test]
    fn bounded_printf_reads_win64_slots_and_wide_units_unaligned() {
        unsafe {
            let mut bytes = [0xccu8; 48];
            let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut raw = [0xffu8; 56];
            let slots = raw.as_mut_ptr().add(1).cast::<u64>();
            let fmt = to_wide_z("%s:%S:%d");
            let wide = to_wide_z("東京");
            for (i, value) in [
                dst as u64,
                0xffff_ffff_0000_0014,
                fmt.as_ptr() as u64,
                wide.as_ptr() as u64,
                b"id\0".as_ptr() as u64,
                (-7i32) as u64,
            ]
            .into_iter()
            .enumerate()
            {
                slots.add(i).write_unaligned(value);
            }
            assert_eq!(wnsprintf_w_impl(slots), 8);
            assert_eq!(read_wide_slice(dst, 9), to_wide_z("東京:id:-7"));
            assert_eq!((bytes[0], bytes[19]), (0xcc, 0xcc));
            let args = slots.add(3).cast::<u8>();
            assert_eq!(wvnsprintfW(dst, 5, fmt.as_ptr(), args), -1);
            assert_eq!(read_wide_slice(dst, 5), to_wide_z("東京:i"));
            slots.write_unaligned(bytes.as_mut_ptr() as u64);
            slots.add(2).write_unaligned(b"%d:%I64x\0".as_ptr() as u64);
            slots.add(3).write_unaligned(17);
            slots.add(4).write_unaligned(0x1_0000_0001);
            assert_eq!(wnsprintf_a_impl(slots), 12);
            assert_eq!(&bytes[..13], b"17:100000001\0");
        }
    }

    #[test]
    fn shlwapi_private_labels_resolve_only_by_ordinal() {
        macro_rules! slots {
            ($($slot:literal => $name:ident),* $(,)?) => {
                $(
                    assert_eq!(crate::lookup_ordinal("shlwapi.dll", $slot),
                        Some($name as *const ()), stringify!($name));
                    assert_eq!(crate::lookup("shlwapi.dll", stringify!($name)), None);
                )*
            };
        }
        slots!(
            35 => GetStringType3ExW,
            160 => SHAboutInfoA,
            161 => SHAboutInfoW,
            216 => SHAnsiToUnicodeCP,
            218 => SHUnicodeToAnsiCP,
            320 => RegisterMIMETypeForExtensionA,
            321 => RegisterMIMETypeForExtensionW,
            322 => UnregisterMIMETypeForExtensionA,
            323 => UnregisterMIMETypeForExtensionW,
            324 => RegisterExtensionForMIMETypeA,
            325 => RegisterExtensionForMIMETypeW,
            326 => UnregisterExtensionForMIMETypeA,
            327 => UnregisterExtensionForMIMETypeW,
            328 => GetMIMETypeSubKeyA,
            329 => GetMIMETypeSubKeyW,
            330 => MIME_GetExtensionA,
            331 => MIME_GetExtensionW,
            364 => DoesStringRoundTripA,
            365 => DoesStringRoundTripW,
            405 => MLBuildResURLA,
            406 => MLBuildResURLW,
            413 => SHGetMachineInfo,
            439 => SHLoadRegUIStringW,
            440 => SHGetWebFolderFilePathA,
            441 => SHGetWebFolderFilePathW,
            448 => FixSlashesAndColonW,
            542 => GetUIVersion,
        );
        unsafe {
            let fix: unsafe extern "win64" fn(LPWSTR) =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 448).unwrap());
            let mut bytes = [0xaau8; 16];
            let src = bytes.as_mut_ptr().add(1).cast::<u16>();
            write_z(src, &[65, 58, 47, 66, 47, 0xd800]);
            fix(src);
            assert_eq!(read_wide_slice(src, 7), [65, 58, 92, 66, 92, 0xd800, 0]);
            assert_eq!((bytes[0], bytes[15]), (0xaa, 0xaa));
            let mut kinds = [0xccu8; 16];
            let dst = kinds.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetStringType3ExW(src, -1, dst), TRUE);
            assert_ne!(dst.read_unaligned() & 0x8000, 0);
            assert_eq!(dst.add(6).read_unaligned(), 0);
            assert_eq!((kinds[0], kinds[15]), (0xcc, 0xcc));
            assert_eq!(GetStringType3ExW(null(), 1, dst), FALSE);
        }
    }

    #[test]
    fn code_page_ordinals_distinguish_unterminated_utf8_and_classic_truncation() {
        unsafe {
            let mut backing = [0xccu8; 10];
            let dst = backing.as_mut_ptr().add(1).cast::<u16>();
            let src = b"A\x80\0".as_ptr();
            assert_eq!(SHAnsiToUnicodeCP(1252, src, null_mut(), 0), 3);
            assert_eq!(SHAnsiToUnicodeCP(1252, src, dst, 3), 3);
            assert_eq!(read_wide_slice(dst, 3), [65, 0x20ac, 0]);
            assert_eq!((backing[0], backing[7]), (0xcc, 0xcc));
            let mut output = [0xeeu8; 8];
            let out = output.as_mut_ptr();
            assert_eq!(SHUnicodeToAnsiCP(1200, dst, out, 5), 5);
            assert_eq!(&output[..6], b"A\xe2\x82\xac\0\xee");
            output.fill(0xee);
            assert_eq!(SHUnicodeToAnsiCP(65001, dst, out, 2), 0);
            assert_eq!(&output[..3], b"A\xee\xee");
            assert_eq!(SHUnicodeToAnsiCP(1252, dst, out, 2), 2);
            assert_eq!(&output[..3], b"A\0\xee");
            assert_eq!(SHUnicodeToAnsiCP(1252, dst, out, 3), 3);
            assert_eq!(&output[..4], b"A\x80\0\xee");
            assert_eq!(SHUnicodeToAnsiCP(1252, null(), out, 1), 1);
            assert_eq!(out.read(), 0);
            assert_eq!(SHUnicodeToAnsiCP(u32::MAX, dst, out, 8), 0);
            assert_eq!(out.read(), 0);
            assert_eq!(SHAnsiToUnicodeCP(65001, b"abc\0".as_ptr(), dst, 2), 0);
            assert_eq!(read_wide_slice(dst, 2), [97, 98]);
        }
    }

    #[test]
    fn round_trip_compares_the_actual_ansi_output_and_returns_it_on_failure() {
        unsafe {
            let mut buf = [0xeeu8; 10];
            let dst = buf.as_mut_ptr();
            assert_eq!(DoesStringRoundTripA(b"abcdef\0".as_ptr(), dst, 4), TRUE);
            assert_eq!(&buf[..5], b"abc\0\xee");
            let units = to_wide_z("café");
            assert_eq!(DoesStringRoundTripW(units.as_ptr(), dst, 10), TRUE);
            assert_eq!(&buf[..6], "café\0".as_bytes());
            assert_eq!(DoesStringRoundTripW(units.as_ptr(), dst, 4), FALSE);
            assert_eq!(&buf[..4], b"caf\0");
            assert_eq!(DoesStringRoundTripW(units.as_ptr(), dst, 5), FALSE);
            assert_eq!(&buf[..4], b"caf\0");
            assert_eq!(DoesStringRoundTripW([0xd800, 0].as_ptr(), dst, 10), FALSE);
            assert_eq!(DoesStringRoundTripW(null(), dst, 5), FALSE);
        }
    }

    #[test]
    fn mime_paths_use_character_limits_and_support_unaligned_in_place_wide_output() {
        unsafe {
            let mut bytes = [0xccu8; 102];
            let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
            let expected = to_wide_z(r"MIME\Database\Content Type\text/plain");
            write_z(dst, &"text/plain".encode_utf16().collect::<Vec<_>>());
            assert_eq!(
                GetMIMETypeSubKeyW(dst, dst, expected.len() as u32 - 1),
                FALSE
            );
            assert_eq!(GetMIMETypeSubKeyW(dst, dst, expected.len() as u32), TRUE);
            assert_eq!(read_wide_slice(dst, expected.len()), expected);
            assert_eq!((bytes[0], bytes[1 + expected.len() * 2]), (0xcc, 0xcc));
            let mut narrow = [0xccu8; 64];
            let n = narrow.as_mut_ptr();
            assert_eq!(GetMIMETypeSubKeyA(b"text/plain\0".as_ptr(), n, 64), TRUE);
            assert_eq!(
                &narrow[..expected.len()],
                b"MIME\\Database\\Content Type\\text/plain\0"
            );
            assert_eq!(GetMIMETypeSubKeyA(null(), n, 64), FALSE);
            assert_eq!(MIME_GetExtensionA(null(), n, 0), FALSE);
            assert_eq!(narrow[0], b'M');
            assert_eq!(MIME_GetExtensionA(null(), n, 64), FALSE);
            assert_eq!(narrow[0], 0);
        }
    }

    #[test]
    fn mime_associations_are_bidirectional_and_do_not_remove_unrelated_values() {
        unsafe {
            let mime = b"application/x-shlwapi-test-320\0";
            let ext = b".shlwapi-test-320\0";
            let mime_w = to_wide_z("application/x-shlwapi-test-320");
            let ext_w = to_wide_z(".shlwapi-test-320");
            let file = to_wide_z("test.shlwapi-test-320");
            let sub = mime_key(mime_w.as_ptr()).unwrap();
            assert_eq!(
                RegisterMIMETypeForExtensionA(ext.as_ptr(), mime.as_ptr()),
                TRUE
            );
            assert_eq!(
                super::super::PathIsContentTypeW(file.as_ptr(), mime_w.as_ptr()),
                TRUE
            );
            assert_eq!(
                RegisterExtensionForMIMETypeW(ext_w.as_ptr().add(1), mime_w.as_ptr()),
                TRUE
            );
            let mut ansi = [0xccu8; 64];
            assert_eq!(
                MIME_GetExtensionA(mime.as_ptr(), ansi.as_mut_ptr(), ext.len() as i32),
                TRUE
            );
            assert_eq!(&ansi[..ext.len()], ext);
            assert_eq!(
                MIME_GetExtensionA(mime.as_ptr(), ansi.as_mut_ptr(), ext.len() as i32 - 1),
                FALSE
            );
            assert_eq!(ansi[0], 0);
            // Replacing the extension with a dotted value must not double the dot.
            assert_eq!(
                RegisterExtensionForMIMETypeA(ext.as_ptr(), mime.as_ptr()),
                TRUE
            );
            let mut wide = [0xccu16; 64];
            assert_eq!(
                MIME_GetExtensionW(mime_w.as_ptr(), wide.as_mut_ptr(), 64),
                TRUE
            );
            assert_eq!(&wide[..ext_w.len()], ext_w);
            assert_eq!(set_mime_value(sub.as_ptr(), "Other", ext_w.as_ptr()), TRUE);
            assert_eq!(UnregisterExtensionForMIMETypeW(mime_w.as_ptr()), TRUE);
            assert_eq!(
                MIME_GetExtensionW(mime_w.as_ptr(), wide.as_mut_ptr(), 64),
                FALSE
            );
            assert_eq!(wide[0], 0);
            assert_eq!(
                registry_string(HKCR, &sub, "Other").unwrap(),
                ext_w[..ext_w.len() - 1]
            );
            assert_eq!(
                crate::misc::shcore::SHDeleteValueW(
                    HKCR,
                    sub.as_ptr(),
                    to_wide_z("Other").as_ptr()
                ),
                0
            );
            assert_eq!(
                RegisterExtensionForMIMETypeW(ext_w.as_ptr(), mime_w.as_ptr()),
                TRUE
            );
            assert_eq!(UnregisterExtensionForMIMETypeA(mime.as_ptr()), TRUE);
            assert_eq!(UnregisterExtensionForMIMETypeA(mime.as_ptr()), FALSE);
            assert_eq!(UnregisterMIMETypeForExtensionW(ext_w.as_ptr()), TRUE);
            assert_eq!(
                super::super::PathIsContentTypeW(file.as_ptr(), mime_w.as_ptr()),
                FALSE
            );
            assert_eq!(
                RegisterMIMETypeForExtensionW(ext_w.as_ptr(), mime_w.as_ptr()),
                TRUE
            );
            assert_eq!(UnregisterMIMETypeForExtensionA(ext.as_ptr()), TRUE);
            assert_eq!(super::super::SHDeleteOrphanKeyW(HKCR, ext_w.as_ptr()), 0);
        }
    }

    #[test]
    fn resource_urls_reject_invalid_shapes_before_loading_any_library() {
        unsafe {
            let lib = to_wide_z("library.dll");
            let resource = to_wide_z("HTML");
            let mut out = [0xccu16; 8];
            let base = 1usize as HMODULE;
            for (handle, flags, expected) in [
                (null_mut(), 0, E_INVALIDARG),
                (INVALID_HANDLE_VALUE, 2, E_INVALIDARG),
                (base, 1, E_INVALIDARG),
                (base, 0, E_FAIL),
            ] {
                assert_eq!(
                    MLBuildResURLW(
                        lib.as_ptr(),
                        handle,
                        flags,
                        resource.as_ptr(),
                        out.as_mut_ptr(),
                        6
                    ),
                    expected
                );
            }
            assert_eq!(out, [0xcc; 8]);
            let mut ansi = [0xccu8; 24];
            assert_eq!(
                MLBuildResURLA(null(), base, 0, b"HTML\0".as_ptr(), ansi.as_mut_ptr(), 24),
                E_INVALIDARG
            );
            assert_eq!(ansi, [0xcc; 24]);
        }
    }

    #[test]
    fn about_fields_read_named_values_and_default_subkeys_with_legacy_fallback() {
        use crate::advapi32 as reg;

        unsafe {
            let hkcu = 0x8000_0001usize as HANDLE;
            let branch = to_wide_z(r"Software\{6b802481-918f-4d92-ac47-a8e5be4932ce}");
            let create = |base, sub: &[u16]| {
                let mut key = null_mut();
                assert_eq!(
                    reg::RegCreateKeyExW(
                        base,
                        sub.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        0xf003f,
                        null_mut(),
                        &mut key,
                        null_mut()
                    ),
                    0
                );
                key
            };
            let root = create(hkcu, &branch);
            assert_eq!(about_line(root), None);
            let put = |sub: &str, name: &str, value: &str| {
                let key = create(root, &to_wide_z(sub));
                let data = to_wide_z(value);
                assert_eq!(
                    reg::RegSetValueExW(
                        key,
                        to_wide_z(name).as_ptr(),
                        0,
                        1,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32
                    ),
                    0
                );
                assert_eq!(reg::RegCloseKey(key), 0);
            };
            let value = || String::from_utf16(&about_line(root).unwrap()).unwrap();
            put(&format!(r"{WIN_9X}\RegisteredOwner"), "", "Legacy");
            assert_eq!(value(), "~Legacy~~0~~~");
            put(&format!(r"{WIN_NT}\RegisteredOwner"), "", "Guest");
            put(&format!(r"{WIN_NT}\RegisteredOrganization"), "", "Atelier");
            put(&format!(r"{WIN_NT}\IEAKHelpString"), "", "Réglages");
            put(IE, "Version", "1.2");
            put(IE, "CustomizedVersion", "-test");
            put(IE_REG, "ProductId", "Unit");
            put(WIN_9X, "IEAKUpdateUrl", "update");
            assert_eq!(value(), "1.2-test~Guest~Atelier~0~Unit~update~Réglages");
            put(IE, "Version", "abcdefghijklmno"); // 32 bytes including NUL
            assert_eq!(value(), "~Guest~Atelier~0~Unit~update~Réglages");
            assert_eq!(reg::RegCloseKey(root), 0);
            assert_eq!(reg::RegDeleteTreeW(hkcu, branch.as_ptr()), 0);
            let narrow: unsafe extern "win64" fn(LPSTR, u32) -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 160).unwrap());
            let wide: unsafe extern "win64" fn(LPWSTR, u32) -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 161).unwrap());
            let mut data = [0xcau8; 8];
            assert_eq!(narrow(null_mut(), 8), FALSE);
            assert_eq!(wide(null_mut(), 8), FALSE);
            assert_eq!(wide(data.as_mut_ptr().add(1).cast(), 0), FALSE);
            assert_eq!(wide(data.as_mut_ptr().add(1).cast(), u32::MAX), FALSE);
            assert_eq!(narrow(data.as_mut_ptr(), u32::MAX), FALSE);
            assert_eq!(wide(1usize as LPWSTR, 9), FALSE);
            assert_eq!(narrow(1usize as LPSTR, 9), FALSE);
            assert_eq!(data, [0xca; 8]);
        }
    }

    #[test]
    fn machine_info_returns_single_dock_bit_from_the_live_guest_profile() {
        for (value, expected) in [0, 1, 2, 0, 0, 1, 2, 0].into_iter().enumerate() {
            assert_eq!(dock_state(value as u32), expected);
        }
        unsafe {
            let mut profile = [0u8; 124];
            let expected = if crate::advapi32::GetCurrentHwProfileA(profile.as_mut_ptr()) == FALSE {
                0
            } else {
                dock_state(profile.as_ptr().cast::<u32>().read_unaligned())
            };
            let get: unsafe extern "win64" fn(u32) -> u32 =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 413).unwrap());
            for flags in [0, 1, 2, u32::MAX] {
                assert_eq!(get(flags), expected);
            }
        }
    }

    #[test]
    fn registry_ui_strings_are_queried_in_bytes_and_resolved_in_place() {
        use crate::advapi32 as reg;
        unsafe {
            let hkcu = 0x8000_0001usize as HANDLE;
            let sub = to_wide_z(r"Software\{624703bd-2fa6-49ad-af4c-d8e58dfe1638}");
            let mut key = null_mut();
            assert_eq!(
                reg::RegCreateKeyExW(
                    hkcu,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    3,
                    null_mut(),
                    &mut key,
                    null_mut()
                ),
                0
            );
            let read: unsafe extern "win64" fn(HANDLE, LPCWSTR, LPWSTR, u32) -> HRESULT =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 439).unwrap());
            let mut storage = [0xceu8; 40];
            let output = storage.as_mut_ptr().add(1).cast::<u16>();
            let set = |units: &[u16]| {
                assert_eq!(
                    reg::RegSetValueExW(
                        key,
                        null(),
                        0,
                        1,
                        units.as_ptr().cast(),
                        std::mem::size_of_val(units) as u32
                    ),
                    0
                );
            };
            let literal = to_wide_z("Écran");
            set(&literal);
            assert_eq!(read(key, null(), output, 5), E_FAIL);
            assert_eq!(read(key, null(), output, 6), S_OK);
            assert_eq!(read_wide_slice(output, 6), literal);
            assert_eq!((storage[0], storage[13]), (0xce, 0xce));

            // Unterminated raw registry values may use the caller's extra
            // slot, but must never rely on a NUL outside the buffer.
            set(&literal[..5]);
            output.add(5).write_unaligned(0x7777);
            assert_eq!(read(key, null(), output, 5), E_FAIL);
            assert_eq!(output.add(5).read_unaligned(), 0x7777);
            assert_eq!(read(key, null(), output, 6), S_OK);
            assert_eq!(read_wide_slice(output, 6), literal);

            set(&to_wide_z("@broken"));
            assert_eq!(read(key, null(), output, 12), E_FAIL);
            assert_eq!(output.read_unaligned(), 0);
            assert_eq!(read(key, null(), output, u32::MAX), E_FAIL);
            assert_eq!(reg::RegDeleteValueW(key, null()), 0);
            assert_eq!(read(key, null(), output, 6), E_FAIL);
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!(reg::RegDeleteKeyW(hkcu, sub.as_ptr()), 0);
        }
    }

    #[test]
    fn web_folder_candidates_prefer_mui_and_report_missing_content_and_short_buffers() {
        let base: Vec<u16> = r"C:\Windows\".encode_utf16().collect();
        let file: Vec<u16> = "index.htm".encode_utf16().collect();
        let paths = |user| {
            web_candidates(&base, &file, 0x0409, user)
                .map(|path| String::from_utf16_lossy(&path))
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(0x0409), [r"C:\Windows\Web\index.htm"]);
        assert_eq!(
            paths(0x040a),
            [
                r"C:\Windows\Web\mui\040a\index.htm",
                r"C:\Windows\Web\index.htm"
            ]
        );
        unsafe {
            let missing = "shlwapi-test-c5c4335d-ea7b-4039-b910-bc23ba1d8f6b.htm";
            let candidate = format!("{}\\Web\\{missing}", crate::kernel32::sysinfo::WINDOWS_DIR);
            let mut a = [0xccu8; 128];
            let mut narrow = missing.as_bytes().to_vec();
            narrow.push(0);
            assert_eq!(
                SHGetWebFolderFilePathA(narrow.as_ptr(), a.as_mut_ptr(), 128),
                E_FAIL
            );
            assert_eq!(&a[..candidate.len()], candidate.as_bytes());
            assert_eq!((a[candidate.len()], a[candidate.len() + 1]), (0, 0xcc));
            let mut storage = [0xccu8; 258];
            let w = storage.as_mut_ptr().add(1).cast::<u16>();
            let name = to_wide_z(missing);
            assert_eq!(SHGetWebFolderFilePathW(name.as_ptr(), w, 1), E_FAIL);
            assert_eq!(storage[3], 0xcc);
            assert_eq!(SHGetWebFolderFilePathW(name.as_ptr(), w, 128), E_FAIL);
            assert_eq!(
                read_wide_units_z(w, 128),
                candidate.encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!((storage[0], storage[257]), (0xcc, 0xcc));

            let mut version = [20u32, 0, 0, 0, 0];
            assert_eq!(
                crate::misc::shell32::DllGetVersion(version.as_mut_ptr().cast()),
                S_OK
            );
            assert_eq!(GetUIVersion(), version[1]);
        }
    }
}
