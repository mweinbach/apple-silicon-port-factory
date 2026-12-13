//! Native locale names, preferred UI languages and Unicode conversions.
//! Behavior adapted from Wine 12.0-rc2 dlls/ntdll/locale.c (Copyright 2004,
//! 2019 Alexandre Julliard), SPDX-License-Identifier: LGPL-2.1-or-later.
//! Use the same ICU locale resolver, normalizer and Punycode implementation
//! as the runtime's kernel32 and normaliz entry points.

use super::{
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS, STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use crate::kernel32::string::{resolve_lcid, resolve_locale_tag, ResolvedLocale};
use crate::misc::normaliz;
use crate::strings::{to_wide_z, wide_vec_unaligned};
use crate::types::{err, LPCWSTR, LPWSTR, NTSTATUS};
use crate::{heap, teb};
use std::cell::RefCell;
use std::sync::RwLock;

const INVALID_1: NTSTATUS = 0xc000_00efu32 as i32;
const INVALID_2: NTSTATUS = 0xc000_00f0u32 as i32;
const INVALID_IDN: NTSTATUS = 0xc000_0716u32 as i32;
const NO_TRANSLATION: NTSTATUS = 0xc000_0717u32 as i32;

fn neutral(loc: &ResolvedLocale) -> bool {
    !loc.invariant
        && !loc.bcp47.split('-').skip(1).any(|part| {
            part.len() == 2 || (part.len() == 3 && part.bytes().all(|u| u.is_ascii_digit()))
        })
}

fn locale_by_id(id: u32) -> Option<ResolvedLocale> {
    match id {
        0 | 0x1000 => None,
        0x1400 => resolve_lcid(0x400),
        // kernel32 maps the English primary language to its default region.
        // The native APIs can explicitly request the neutral language.
        9 => resolve_locale_tag("en"),
        _ if id > 0x000f_ffff => None,
        _ => resolve_lcid(id),
    }
}

fn locale_by_name(name: &[u16]) -> Option<ResolvedLocale> {
    let tag = String::from_utf16(name).ok()?;
    if tag.trim() != tag || tag.starts_with('!') {
        return None;
    }
    resolve_locale_tag(&tag)
}

pub unsafe extern "win64" fn RtlIsValidLocaleName(name: LPCWSTR, flags: u32) -> u8 {
    if name.is_null() {
        return 0;
    }
    locale_by_name(&wide_vec_unaligned(name)).is_some_and(|loc| flags & 2 != 0 || !neutral(&loc))
        as u8
}

pub unsafe extern "win64" fn RtlLocaleNameToLcid(
    name: LPCWSTR,
    id: *mut u32,
    flags: u32,
) -> NTSTATUS {
    if name.is_null() {
        return INVALID_1;
    }
    let Some(loc) = locale_by_name(&wide_vec_unaligned(name)) else {
        return INVALID_1;
    };
    if flags & 2 == 0 && neutral(&loc) {
        return INVALID_1;
    }
    if id.is_null() {
        return INVALID_2;
    }
    id.write_unaligned(loc.lcid);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlLcidToLocaleName(
    id: u32,
    out: *mut UNICODE_STRING,
    flags: u32,
    allocate: u32,
) -> NTSTATUS {
    if out.is_null() {
        return INVALID_2;
    }
    let Some(loc) = locale_by_id(id) else {
        return INVALID_1;
    };
    if flags & 2 == 0 && neutral(&loc) {
        return INVALID_1;
    }
    let name = to_wide_z(&loc.bcp47);
    let needed = (name.len() * 2) as u16;
    let buf = if allocate as u8 != 0 {
        let p = heap::alloc(needed as usize, false).cast::<u16>();
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        std::ptr::addr_of_mut!((*out).buf).write_unaligned(p);
        std::ptr::addr_of_mut!((*out).max).write_unaligned(needed);
        p
    } else {
        if std::ptr::addr_of!((*out).max).read_unaligned() < needed {
            return STATUS_BUFFER_TOO_SMALL;
        }
        let p = std::ptr::addr_of!((*out).buf).read_unaligned();
        if p.is_null() {
            return INVALID_2;
        }
        p
    };
    std::ptr::copy_nonoverlapping(
        name.as_ptr().cast::<u8>(),
        buf.cast::<u8>(),
        needed as usize,
    );
    std::ptr::addr_of_mut!((*out).len).write_unaligned(needed - 2);
    STATUS_SUCCESS
}

fn normalize_status(error: u32) -> NTSTATUS {
    match error {
        0 => STATUS_SUCCESS,
        err::ERROR_INSUFFICIENT_BUFFER => STATUS_BUFFER_TOO_SMALL,
        err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        err::ERROR_NO_UNICODE_TRANSLATION => NO_TRANSLATION,
        err::ERROR_INVALID_NAME => INVALID_IDN,
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn with_last_error(action: impl FnOnce() -> i32) -> (i32, u32) {
    let old = teb::last_error();
    teb::set_last_error(0);
    let result = action();
    let error = teb::last_error();
    teb::set_last_error(old);
    (result, error)
}

fn check_form(form: u32) -> NTSTATUS {
    match form {
        1 | 2 | 5 | 6 => STATUS_SUCCESS,
        0 => STATUS_INVALID_PARAMETER,
        13 => STATUS_NOT_SUPPORTED, // IDNA name preparation uses its own path below.
        _ => STATUS_OBJECT_NAME_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn RtlIsNormalizedString(
    form: u32,
    src: LPCWSTR,
    len: i32,
    result: *mut u8,
) -> NTSTATUS {
    let form_status = check_form(form);
    if form_status != STATUS_SUCCESS {
        return form_status;
    }
    if result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (valid, error) = with_last_error(|| normaliz::IsNormalizedString(form as i32, src, len));
    if error == 0 {
        result.write((valid != 0) as u8);
    }
    normalize_status(error)
}

pub unsafe extern "win64" fn RtlNormalizeString(
    form: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    length: *mut i32,
) -> NTSTATUS {
    let form_status = check_form(form);
    if form_status != STATUS_SUCCESS {
        return form_status;
    }
    if length.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cap = length.read_unaligned();
    if cap < 0 || (cap != 0 && dst.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let (written, error) =
        with_last_error(|| normaliz::NormalizeString(form as i32, src, len, dst, cap));
    let status = normalize_status(error);
    if matches!(
        status,
        STATUS_SUCCESS | STATUS_BUFFER_TOO_SMALL | NO_TRANSLATION
    ) {
        length.write_unaligned(written.saturating_abs());
    }
    status
}

#[derive(Clone, Copy, PartialEq)]
enum IdnOp {
    Ascii,
    Unicode,
    Nameprep,
}

unsafe fn idn(
    op: IdnOp,
    flags: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    length: *mut i32,
) -> NTSTATUS {
    if flags & !3 != 0 || length.is_null() || src.is_null() || len < -1 {
        return STATUS_INVALID_PARAMETER;
    }
    let cap = length.read_unaligned();
    if cap < 0 || (cap > 0 && dst.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    // Wine's nameprep and ASCII output are limited to 256 UTF-16 units.
    // Keep conversion separate from the caller's capacity so probes and
    // STATUS_BUFFER_TOO_SMALL both return the true required size.
    let mut data = [0u16; 256];
    let mut n = 0;
    let mut terminated = false;
    while len == -1 || n < len as usize {
        let ch = src.add(n).read_unaligned();
        if ch == 0 {
            if len != -1 && n + 1 != len as usize {
                return INVALID_IDN;
            }
            terminated = true;
            break;
        }
        if n == data.len() {
            return INVALID_IDN;
        }
        data[n] = ch;
        n += 1;
    }
    if n == 0 || n + usize::from(terminated) > data.len() {
        return INVALID_IDN;
    }
    let mut result = [0u16; 256];
    let convert = match op {
        IdnOp::Ascii => normaliz::IdnToAscii,
        IdnOp::Unicode => normaliz::IdnToUnicode,
        IdnOp::Nameprep => normaliz::IdnToNameprepUnicode,
    };
    let (written, error) = with_last_error(|| {
        convert(
            flags,
            data.as_ptr(),
            n as i32,
            result.as_mut_ptr(),
            result.len() as i32,
        )
    });
    if error != 0 || written <= 0 {
        return INVALID_IDN;
    }
    let needed = written as usize + usize::from(terminated);
    if needed > result.len() {
        return INVALID_IDN;
    }
    // Wine's ASCII fast path validates STD3 but retains the input casing.
    if op != IdnOp::Unicode
        && data[..n].iter().all(|u| (32..127).contains(u))
        && written as usize == n
    {
        result[..n].copy_from_slice(&data[..n]);
    }
    length.write_unaligned(needed as i32);
    if cap == 0 {
        return STATUS_SUCCESS;
    }
    if (cap as usize) < needed {
        return STATUS_BUFFER_TOO_SMALL;
    }
    std::ptr::copy_nonoverlapping(result.as_ptr().cast::<u8>(), dst.cast::<u8>(), needed * 2);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlIdnToAscii(
    flags: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    length: *mut i32,
) -> NTSTATUS {
    idn(IdnOp::Ascii, flags, src, len, dst, length)
}

pub unsafe extern "win64" fn RtlIdnToUnicode(
    flags: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    length: *mut i32,
) -> NTSTATUS {
    idn(IdnOp::Unicode, flags, src, len, dst, length)
}

pub unsafe extern "win64" fn RtlIdnToNameprepUnicode(
    flags: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    length: *mut i32,
) -> NTSTATUS {
    idn(IdnOp::Nameprep, flags, src, len, dst, length)
}

const ID: u32 = 4;
const NAME: u32 = 8;
const THREAD_LANGUAGES: u32 = 0x40;
const MERGE_SYSTEM: u32 = 0x10;
const MERGE_USER: u32 = 0x20;
const MACHINE_SETTINGS: u32 = 0x400;
const MAX_LANGUAGES: usize = 5;

static PROCESS_LANGUAGES: RwLock<Vec<ResolvedLocale>> = RwLock::new(Vec::new());
thread_local! {
    static THREAD_PREFS: RefCell<Vec<ResolvedLocale>> = const { RefCell::new(Vec::new()) };
}

fn append(list: &mut Vec<ResolvedLocale>, loc: ResolvedLocale) {
    if !list
        .iter()
        .any(|v| v.bcp47.eq_ignore_ascii_case(&loc.bcp47))
    {
        list.push(loc);
    }
}

fn merge(list: &mut Vec<ResolvedLocale>, items: &[ResolvedLocale], parents: bool) {
    for locale in items {
        append(list, locale.clone());
        if parents {
            let mut tag = locale.bcp47.as_str();
            while let Some((parent, _)) = tag.rsplit_once('-') {
                if let Some(loc) = resolve_locale_tag(parent) {
                    append(list, loc);
                }
                tag = parent;
            }
        }
    }
}

// Wine 12.0-rc2 dlls/ntdll/locale.c, get_resource_lcids. Explicit
// requests try the selected locale and its parents before neutral. A
// neutral request instead tries neutral before the merged UI preferences.
pub(crate) fn resource_language_order(lcid: u32) -> Vec<u16> {
    let id = lcid as u16;
    let primary = id & 0x03ff;
    let mut merged = Vec::new();
    let mut order = Vec::new();
    if primary != 0 {
        order.push(id);
        if let Some(selected) = locale_by_id(lcid) {
            merge(&mut merged, &[selected], true);
        }
    } else {
        order.push(0);
        THREAD_PREFS.with(|prefs| merge(&mut merged, &prefs.borrow(), true));
        let process = PROCESS_LANGUAGES.read().unwrap().clone();
        merge(&mut merged, &process, true);
        // The runtime's user and system defaults both resolve to en-US.
        let default = if id >> 10 == 2 { 0x800 } else { 0x400 };
        if let Some(locale) = resolve_lcid(default) {
            merge(&mut merged, &[locale], true);
        }
    }
    for locale in merged {
        let lang = locale.lcid as u16;
        if lang != 0 && !order.contains(&lang) {
            order.push(lang);
        }
    }
    if primary != 0 {
        if order.len() == 1 && primary != id {
            order.push(primary);
        }
        order.push(0);
    } else if !order.contains(&0x409) {
        order.push(0x409);
    }
    order
}

unsafe fn set_preferred(thread: bool, flags: u32, buffer: LPCWSTR, count: *mut u32) -> NTSTATUS {
    let mut langs = Vec::new();
    let mut p = buffer;
    if !p.is_null() && p.read_unaligned() != 0 {
        while langs.len() < MAX_LANGUAGES && p.read_unaligned() != 0 {
            let item = wide_vec_unaligned(p);
            p = p.add(item.len() + 1);
            let loc = if flags & ID != 0 {
                String::from_utf16(&item)
                    .ok()
                    .and_then(|s| u32::from_str_radix(s.trim_start(), 16).ok())
                    .and_then(locale_by_id)
            } else {
                locale_by_name(&item)
            };
            if let Some(loc) = loc {
                append(&mut langs, loc);
            }
        }
        if langs.is_empty() {
            return STATUS_UNSUCCESSFUL;
        }
        if !count.is_null() {
            count.write_unaligned(langs.len() as u32);
        }
    }
    if thread {
        THREAD_PREFS.with(|slot| *slot.borrow_mut() = langs);
    } else {
        *PROCESS_LANGUAGES.write().unwrap() = langs;
    }
    STATUS_SUCCESS
}

unsafe fn get_preferred(
    items: &[ResolvedLocale],
    flags: u32,
    count: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> NTSTATUS {
    if size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cap = size.read_unaligned();
    if cap != 0 && buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut data = Vec::<u16>::new();
    for item in items {
        if flags & ID != 0 {
            data.extend(to_wide_z(&format!("{:04X}", item.lcid & 0xffff)));
        } else {
            data.extend(to_wide_z(&item.bcp47));
        }
    }
    if data.is_empty() {
        data.push(0);
    }
    data.push(0);
    size.write_unaligned(data.len() as u32);
    if !buffer.is_null() {
        if (cap as usize) < data.len() {
            return STATUS_BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(
            data.as_ptr().cast::<u8>(),
            buffer.cast::<u8>(),
            data.len() * 2,
        );
    }
    if !count.is_null() {
        count.write_unaligned(items.len() as u32);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlSetProcessPreferredUILanguages(
    flags: u32,
    buffer: LPCWSTR,
    count: *mut u32,
) -> NTSTATUS {
    set_preferred(false, flags, buffer, count)
}

pub unsafe extern "win64" fn RtlSetThreadPreferredUILanguages(
    flags: u32,
    buffer: LPCWSTR,
    count: *mut u32,
) -> NTSTATUS {
    set_preferred(true, flags, buffer, count)
}

pub unsafe extern "win64" fn RtlGetProcessPreferredUILanguages(
    flags: u32,
    count: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> NTSTATUS {
    let items = PROCESS_LANGUAGES.read().unwrap().clone();
    get_preferred(&items, flags, count, buffer, size)
}

pub unsafe extern "win64" fn RtlGetThreadPreferredUILanguages(
    flags: u32,
    count: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> NTSTATUS {
    if flags & (NAME | ID) == (NAME | ID) {
        return STATUS_INVALID_PARAMETER;
    }
    let filter = flags & (MERGE_SYSTEM | MERGE_USER | THREAD_LANGUAGES);
    let mut items = Vec::new();
    let thread = THREAD_PREFS.with(|slot| slot.borrow().clone());
    if filter == THREAD_LANGUAGES {
        return get_preferred(&thread, flags, count, buffer, size);
    }
    if filter & THREAD_LANGUAGES != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let parents = filter & MERGE_SYSTEM != 0;
    merge(&mut items, &thread, parents);
    let process = PROCESS_LANGUAGES.read().unwrap().clone();
    merge(&mut items, &process, parents);
    // The runtime's configured user and system language are both en-US.
    // Use the existing resolver so changes to the default also propagate.
    if let Some(default) = resolve_lcid(0x400) {
        merge(&mut items, &[default], true);
    }
    get_preferred(&items, flags, count, buffer, size)
}

pub unsafe extern "win64" fn RtlGetUserPreferredUILanguages(
    flags: u32,
    _reserved: u32,
    count: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> NTSTATUS {
    if flags & !(NAME | ID) != 0 || flags == NAME | ID {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(default) = resolve_lcid(0x400) else {
        return STATUS_UNSUCCESSFUL;
    };
    get_preferred(&[default], flags, count, buffer, size)
}

pub unsafe extern "win64" fn RtlGetSystemPreferredUILanguages(
    flags: u32,
    _reserved: u32,
    count: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> NTSTATUS {
    if flags & !(NAME | ID | MACHINE_SETTINGS) != 0 || flags & (NAME | ID) == (NAME | ID) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(default) = resolve_lcid(0x800) else {
        return STATUS_UNSUCCESSFUL;
    };
    get_preferred(&[default], flags, count, buffer, size)
}

pub unsafe extern "win64" fn RtlpQueryDefaultUILanguage(out: *mut u16, system: u32) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(default) = resolve_lcid(if system as u8 != 0 { 0x800 } else { 0x400 }) else {
        return STATUS_UNSUCCESSFUL;
    };
    out.write_unaligned(default.lcid as u16);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::string as win32;
    use crate::strings::from_wide;
    use std::ptr::{null, null_mut};

    #[test]
    fn counted_locale_names_probe_before_writing_and_support_guest_allocation() {
        unsafe {
            let mut raw = [0xa5u8; 16];
            let mut descriptor = UNICODE_STRING {
                len: 0x1234,
                max: 10,
                buf: raw.as_mut_ptr().add(1).cast(),
            };
            assert_eq!(
                RtlLcidToLocaleName(0x409, &mut descriptor, 0, 0),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(descriptor.len, 0x1234);
            assert_eq!(raw, [0xa5; 16]);
            descriptor.max = 12;
            assert_eq!(
                RtlLcidToLocaleName(0x409, &mut descriptor, 0, 0),
                STATUS_SUCCESS
            );
            assert_eq!(descriptor.len, 10);
            assert_eq!(from_wide(descriptor.buf), "en-US");
            assert_eq!((raw[0], raw[13]), (0xa5, 0xa5));
            let mut id = 0;
            assert_eq!(
                RtlLocaleNameToLcid(descriptor.buf, &mut id, 0),
                STATUS_SUCCESS
            );
            assert_eq!(id, 0x409);
            assert_eq!(
                RtlLocaleNameToLcid(to_wide_z("bad!tag").as_ptr(), &mut id, 0),
                INVALID_1
            );
            assert_eq!(id, 0x409);
            assert_eq!(
                RtlLcidToLocaleName(0x1000, &mut descriptor, 2, 1),
                INVALID_1
            );
            assert_eq!(
                RtlLcidToLocaleName(0x400, &mut descriptor, 0, 0xfeed_0001),
                STATUS_SUCCESS
            );
            assert_eq!(from_wide(descriptor.buf), "en-US");
            super::super::RtlFreeUnicodeString(&mut descriptor);
        }
    }

    #[test]
    fn resource_languages_distinguish_explicit_and_neutral_requests() {
        assert_eq!(resource_language_order(0x0409), [0x0409, 9, 0]);
        assert_eq!(resource_language_order(0x8000_fee1), [0xfee1, 0x02e1, 0]);
        std::thread::spawn(|| unsafe {
            let preferred = to_wide_z("fr-CA\0");
            assert_eq!(
                RtlSetThreadPreferredUILanguages(NAME, preferred.as_ptr(), null_mut()),
                STATUS_SUCCESS
            );
            let order = resource_language_order(0);
            assert_eq!(&order[..2], &[0, 0x0c0c]);
            assert!(order.contains(&0x409));
            assert_eq!(resource_language_order(0x0409), [0x0409, 9, 0]);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn thread_language_lists_cross_win32_boundary_without_leaking_between_threads() {
        unsafe {
            let input = to_wide_z("en-US\0en-US\0bad!tag\0");
            let mut count = 0;
            assert_ne!(
                win32::SetThreadPreferredUILanguages(NAME, input.as_ptr(), &mut count),
                0
            );
            assert_eq!(count, 1);
            let mut size = 0u32;
            let flags = ID | THREAD_LANGUAGES;
            assert_eq!(
                RtlGetThreadPreferredUILanguages(flags, &mut count, null_mut(), &mut size),
                STATUS_SUCCESS
            );
            assert_eq!((size, count), (6, 1));
            let mut raw = [0xa5u8; 14];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            size = 5;
            count = 88;
            assert_eq!(
                win32::GetThreadPreferredUILanguages(flags, &mut count, out, &mut size),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((size, count), (6, 88));
            assert_eq!(raw, [0xa5; 14]);
            assert_eq!(
                RtlGetThreadPreferredUILanguages(flags, &mut count, out, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(from_wide(out), "0409");
            assert_eq!(out.add(5).read_unaligned(), 0);
            assert_eq!((raw[0], raw[13]), (0xa5, 0xa5));
            std::thread::spawn(move || {
                let mut len = 0;
                let mut num = 99;
                assert_eq!(
                    RtlGetThreadPreferredUILanguages(flags, &mut num, null_mut(), &mut len),
                    STATUS_SUCCESS
                );
                assert_eq!((len, num), (2, 0));
            })
            .join()
            .unwrap();
            assert_eq!(
                RtlSetThreadPreferredUILanguages(0, null(), null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlGetSystemPreferredUILanguages(NAME | ID, 0, &mut count, out, &mut size),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn normalization_distinguishes_false_from_malformed_and_preserves_last_error() {
        unsafe {
            let decomp = to_wide_z("A\u{030a}");
            let mut valid = 99;
            let old = teb::last_error();
            teb::set_last_error(0x42);
            assert_eq!(
                RtlIsNormalizedString(1, decomp.as_ptr(), -1, &mut valid),
                STATUS_SUCCESS
            );
            assert_eq!(valid, 0);
            valid = 99;
            assert_eq!(
                RtlIsNormalizedString(1, [0xd800u16].as_ptr(), 1, &mut valid),
                NO_TRANSLATION
            );
            assert_eq!(valid, 99);
            let mut result = [0xccccu16; 4];
            let mut len = 1i32;
            assert_eq!(
                RtlNormalizeString(1, decomp.as_ptr(), -1, result.as_mut_ptr(), &mut len),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(len, 2);
            assert_eq!(
                RtlNormalizeString(1, decomp.as_ptr(), -1, result.as_mut_ptr(), &mut len),
                STATUS_SUCCESS
            );
            assert_eq!(result, [0xc5, 0, 0xcccc, 0xcccc]);
            assert_eq!(teb::last_error(), 0x42);
            teb::set_last_error(old);
        }
    }

    #[test]
    fn native_punycode_supports_counted_and_terminated_input_and_size_probes() {
        unsafe {
            let input = to_wide_z("bücher.de");
            let mut n = 0;
            let mut out = [0xccccu16; 32];
            assert_eq!(
                RtlIdnToAscii(0, input.as_ptr(), -1, null_mut(), &mut n),
                STATUS_SUCCESS
            );
            assert_eq!(n as usize, "xn--bcher-kva.de".len() + 1);
            n -= 1;
            assert_eq!(
                RtlIdnToAscii(0, input.as_ptr(), -1, out.as_mut_ptr(), &mut n),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(out, [0xcccc; 32]);
            assert_eq!(
                RtlIdnToAscii(0, input.as_ptr(), -1, out.as_mut_ptr(), &mut n),
                STATUS_SUCCESS
            );
            assert_eq!(from_wide(out.as_ptr()), "xn--bcher-kva.de");
            let mut len = 32;
            assert_eq!(
                RtlIdnToUnicode(0, out.as_ptr(), n, out.as_mut_ptr(), &mut len),
                STATUS_SUCCESS
            );
            assert_eq!(&out[..len as usize], input.as_slice());
            assert_eq!(
                RtlIdnToNameprepUnicode(
                    2,
                    to_wide_z("-bad").as_ptr(),
                    -1,
                    out.as_mut_ptr(),
                    &mut len
                ),
                INVALID_IDN
            );
        }
    }
}
