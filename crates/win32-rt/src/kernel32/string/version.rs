//! NLS version and defined-string contracts from Wine 12.0-rc2
//! dlls/kernelbase/locale.c. Copyright 1995 Martin von Loewis, 1998 David Lee
//! Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov,
//! 2002, 2019 Alexandre Julliard. See also include/winnls.h and the tests in
//! dlls/kernel32/tests/locale.c (2002 YASAR Mehmet, 2003 Dmitry Timoshkov and
//! Jon Griffiths).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const COMPARE_STRING: u32 = 1;
const LEGACY: u32 = 12;
const FULL: u32 = 32;

// The pinned sortdefault.nls table contains 75 consecutive sort GUIDs.
fn sort_guid(id: u32) -> [u8; 16] {
    let mut guid = [
        0, 0, 0, 0, 0xee, 0x57, 0x5c, 0x1e, 0x00, 0xb4, 0xd0, 0x00, 0x0b, 0xb1, 0xe1, 0x1e,
    ];
    guid[..4].copy_from_slice(&id.to_le_bytes());
    guid
}

fn known_guid(guid: [u8; 16]) -> bool {
    let id = u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]);
    guid == [0; 16] || ((1..=75).contains(&id) && guid == sort_guid(id))
}

// Windows uses a global sort-table version, even when the locale-specific
// sort GUIDs differ. Read the actual root collator's version, not the host
// library release number or the version of Wine's unused sortkey tables.
// ICU's data image is immutable for the lifetime of this loaded library.
fn table_version() -> Option<u32> {
    static VERSION: OnceLock<Option<u32>> = OnceLock::new();
    *VERSION.get_or_init(|| unsafe {
        let api = icu::api()?;
        let get = api.ucol_version?;
        let mut status = 0;
        let col = (api.ucol_open)(c"".as_ptr(), &mut status);
        if col.is_null() {
            return None;
        }
        let mut bytes = [0; 4];
        get(col, bytes.as_mut_ptr());
        (api.ucol_close)(col);
        (status <= 0).then_some(u32::from_be_bytes(bytes))
    })
}

fn fail(code: u32) -> BOOL {
    set_err(code);
    FALSE
}

unsafe fn fill(function: u32, info: *mut u8, loc: impl FnOnce() -> Option<ResolvedLocale>) -> BOOL {
    if function != COMPARE_STRING {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    if info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let size = info.cast::<u32>().read_unaligned();
    if size != LEGACY && size < FULL {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let Some(loc) = loc() else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let Some(version) = table_version() else {
        return fail(err::ERROR_NOT_SUPPORTED);
    };
    info.add(4).cast::<u32>().write_unaligned(version);
    info.add(8).cast::<u32>().write_unaligned(version);
    if size >= FULL {
        let id = locale_names::id_for_name(&loc.bcp47, false).unwrap_or_else(|| locale_data::specific_lcid(loc.lcid));
        info.add(12).cast::<u32>().write_unaligned(id);
        let guid = sort_guid(locale_data::sort_id(&loc.bcp47));
        info.add(16).cast::<[u8; 16]>().write_unaligned(guid);
    }
    TRUE
}

pub(super) unsafe fn for_lcid(function: u32, lcid: u32, info: *mut u8) -> BOOL {
    // GetNLSVersion validates the old header size before resolving the
    // LCID and invoking the extended API.
    if info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if info.cast::<u32>().read_unaligned() < LEGACY {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let Some(loc) = locale_names::sort_by_id(lcid) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    fill(function, info, || Some(loc))
}

pub(super) unsafe fn for_name(function: u32, name: LPCWSTR, info: *mut u8) -> BOOL {
    fill(function, info, || resolve_locale_name_w(name))
}

pub(super) unsafe fn valid(function: u32, name: LPCWSTR, info: *const u8) -> u32 {
    if function != COMPARE_STRING || info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER) as u32;
    }
    let size = info.cast::<u32>().read_unaligned();
    if (size != LEGACY && size < FULL) || resolve_locale_name_w(name).is_none() {
        return fail(err::ERROR_INVALID_PARAMETER) as u32;
    }
    let Some(version) = table_version() else {
        return fail(err::ERROR_NOT_SUPPORTED) as u32;
    };
    let saved = info.add(4).cast::<u32>().read_unaligned();
    if (saved ^ version) & !0xff != 0 || (size >= FULL && !known_guid(info.add(16).cast::<[u8; 16]>().read_unaligned())) {
        // An obsolete version or GUID is a successful query with a negative
        // result. Malformed arguments above instead report an error.
        return fail(0) as u32;
    }
    1
}

pub(super) unsafe fn defined(function: u32, info: *const u8, src: LPCWSTR, n: i32) -> BOOL {
    if function != COMPARE_STRING {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    if !info.is_null() && !matches!(info.cast::<u32>().read_unaligned(), LEGACY | FULL) {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if src.is_null() && n != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if icu::api().is_none() {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let n = if n < 0 { wcslen(src) + 1 } else { n as usize };
    let mut index = 0;
    while index < n {
        let unit = src.add(index).read_unaligned();
        index += 1;
        match unit {
            // Wine treats all well-formed surrogate pairs as defined.
            0xd800..=0xdbff => {
                if index == n || !matches!(src.add(index).read_unaligned(), 0xdc00..=0xdfff) {
                    return FALSE;
                }
                index += 1;
            }
            0xdc00..=0xf8ff => return FALSE, // lone low surrogate or private-use BMP
            _ if ctype1(unit) & C1_DEFINED == 0 => return FALSE,
            _ => {}
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn nls_version_effective_ids_and_guid_compatibility() {
        macro_rules! registered {
            ($($name:ident),+) => {
                $(assert_eq!(crate::lookup("kernel32.dll", stringify!($name)), Some($name as *const ()));)+
            }
        }
        registered!(GetNLSVersion, GetNLSVersionEx, IsValidNLSVersion, IsNLSDefinedString);
        #[repr(align(8))]
        struct Buffer([u8; 34]);
        let mut bytes = Buffer([0xcc; 34]);
        unsafe {
            let info = bytes.0.as_mut_ptr().add(1);
            let size = info.cast::<u32>();
            size.write_unaligned(FULL);
            let version = info.add(4).cast::<u32>();
            let defined = info.add(8).cast::<u32>();
            let id = info.add(12).cast::<u32>();
            let guid = info.add(16).cast::<[u8; 16]>();
            assert_eq!(GetNLSVersion(1, 0xc0c, info), TRUE);
            assert_eq!(id.read_unaligned(), 0xc0c);
            assert_eq!(guid.read_unaligned(), sort_guid(3));
            let current = version.read_unaligned();
            assert_ne!(current, 0);
            assert_eq!(current, defined.read_unaligned());
            let ja = to_wide_z("ja-JP");
            set_err(1234);
            assert_eq!(IsValidNLSVersion(1, ja.as_ptr(), info), 1);
            assert_eq!(teb::last_error(), 1234);
            for (tag, expected_id, sort) in [
                ("fr", 0x40c, 3),
                ("ja-JP", 0x411, 0x46),
                ("", 0x7f, 1),
                ("de-DE_phoneb", 0x10407, 0x3f),
                ("ja-JP-u-co-unihan", 0x40411, 0x36),
                ("zh-Hant-TW-u-co-unihan", 0x40404, 0x3b),
                ("zh-TW_pronun", 0x30404, 0x38),
                ("zh-MO_stroke", 0x21404, 0x37),
                ("zh-SG_stroke", 0x21004, 0x39),
                ("dz", 0x0c51, 1),
            ] {
                let name = to_wide_z(tag);
                assert_eq!(GetNLSVersionEx(1, name.as_ptr(), info), TRUE);
                assert_eq!(version.read_unaligned(), current);
                assert_eq!(id.read_unaligned(), expected_id);
                assert_eq!(LocaleNameToLCID(name.as_ptr(), 0), expected_id);
                assert_eq!(guid.read_unaligned(), sort_guid(sort));
            }
            version.write_unaligned(current ^ 0xff);
            defined.write_unaligned(0xdeadbeef);
            id.write_unaligned(0);
            assert_eq!(IsValidNLSVersion(1, null(), info), 1);
            version.write_unaligned(current ^ 0x100);
            assert_eq!(IsValidNLSVersion(1, null(), info), 0);
            assert_eq!(teb::last_error(), 0);
            version.write_unaligned(current);
            let mut damaged = sort_guid(3);
            damaged[8] ^= 1;
            for invalid in [sort_guid(0x123), damaged] {
                guid.write_unaligned(invalid);
                set_err(1234);
                assert_eq!(IsValidNLSVersion(1, null(), info), 0);
                assert_eq!(teb::last_error(), 0);
            }
            guid.write_unaligned([0; 16]);
            assert_eq!(IsValidNLSVersion(1, null(), info), 1);
            assert_eq!((bytes.0[0], bytes.0[33]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn nls_version_legacy_size_and_bad_parameters() {
        let mut info = [0xccu8; 32];
        unsafe {
            let p = info.as_mut_ptr();
            let size = p.cast::<u32>();
            size.write_unaligned(12);
            assert_eq!(GetNLSVersion(1, 0x409, p), TRUE);
            assert_eq!(&info[12..], &[0xccu8; 20]);
            assert_eq!(IsValidNLSVersion(1, null(), p), 1);
            assert_eq!(GetNLSVersion(1, 0xdeadbeef, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNLSVersionEx(2, null(), p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(GetNLSVersionEx(1, to_wide_z("foobar").as_ptr(), p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            size.write_unaligned(31);
            let before = info;
            assert_eq!(GetNLSVersionEx(1, null(), p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(IsValidNLSVersion(1, null(), p), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNLSVersion(1, 0x409, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(info, before);
            let en = to_wide_z("en");
            assert_eq!(LocaleNameToLCID(en.as_ptr(), LOCALE_ALLOW_NEUTRAL_NAMES), 9);
            assert_eq!(LocaleNameToLCID(en.as_ptr(), 0), 0x409);
            assert_eq!(LCIDToLocaleName(9, p.cast(), 15, LOCALE_ALLOW_NEUTRAL_NAMES), 3);
            assert_eq!(from_wide(p.cast()), "en");
            assert_eq!(LCIDToLocaleName(9, p.cast(), 15, 0), 6);
            assert_eq!(from_wide(p.cast()), "en-US");
        }
    }

    #[test]
    fn nls_defined_rejects_undefined_bmp_private_use_and_unpaired_surrogates() {
        unsafe {
            let value = to_wide_z("Aa🦀");
            set_err(1234);
            assert_eq!(IsNLSDefinedString(1, 0, null(), value.as_ptr(), -10), TRUE);
            assert_eq!(IsNLSDefinedString(1, 0, null(), value.as_ptr(), 3), FALSE);
            assert_eq!(IsNLSDefinedString(1, 0, null(), null(), 0), TRUE);
            assert_eq!(IsNLSDefinedString(1, 0, null(), &0x20c2, 1), TRUE);
            for unit in [0xdc00, 0xd800, 0xe000, 0xf8ff, 0x378, 0xffff] {
                let s = [unit, 0];
                assert_eq!(IsNLSDefinedString(1, 0, null(), s.as_ptr(), -1), FALSE, "{unit:04x}");
            }
            assert_eq!(teb::last_error(), 1234);
            assert_eq!(IsNLSDefinedString(2, 0, null(), value.as_ptr(), -1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            let size = 33u32.to_le_bytes();
            assert_eq!(IsNLSDefinedString(1, 0, size.as_ptr(), value.as_ptr(), -1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        }
    }
}
