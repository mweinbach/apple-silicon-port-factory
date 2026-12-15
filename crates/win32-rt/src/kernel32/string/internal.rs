//! Wine 12.0-rc2 dlls/kernelbase/locale.c and include/winternl.h.
//! Copyright 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2019 Alexandre
//! Julliard for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Internal enumeration accepts Wine's numeric NLS_LOCALE_DATA tokens
//! and live Win11 named nodes. Neither is an LCID.
use super::*;
use crate::kernel32::guest;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub(crate) mod named511;

#[repr(C, align(4))]
struct Record([u8; 0x148]);

impl Record {
    fn new(locale: &ResolvedLocale) -> Self {
        let mut data = [0u8; 0x148];
        let id = locale.lcid;
        let mut put = |offset: usize, value: u16| {
            data[offset..offset + 2].copy_from_slice(&value.to_le_bytes())
        };
        let number =
            |field| locale_info_for(locale, field).and_then(|text| text.parse::<u16>().ok());
        put(8, id as u16);
        let neutral =
            locale_data::specific_lcid(id) != id || locale_data::specific_name(id).is_some();
        put(0x18, u16::from(!neutral));
        put(0x6c, id as u16);
        for (offset, field) in [
            (0xc, 0x11),
            (0xe, 0x1010),
            (0x10, 0x19),
            (0x12, 0x1b),
            (0x14, 0x1c),
            (0x16, 0x12),
            (0x1a, 0x100c),
            (0x1c, 0x100d),
            (0x1e, 5),
            (0x20, 0xd),
            (0x22, 0x1014),
            (0x6e, 0x1004),
            (0x70, 11),
            (0x72, 0x1011),
            (0x74, 0x1012),
            (0xe2, 0x70),
        ] {
            if let Some(n) = number(field) {
                put(offset, n);
            }
        }
        Self(data)
    }
}

type Locales = BTreeMap<(u32, String), (Box<Record>, ResolvedLocale)>;
static LOCALES: Mutex<Locales> = Mutex::new(BTreeMap::new());

// locale.nls must not inherit guest edits to a previously exposed token.
pub(crate) fn numeric_record(id: u32) -> Option<[u8; 0x148]> {
    Some(Record::new(&locale_names::sort_by_id(id)?).0)
}

pub(crate) fn lookup(token: *const u8) -> Option<ResolvedLocale> {
    let wine = crate::thread::defer_lock(&LOCALES)
        .values()
        .find(|(data, _)| data.0.as_ptr() == token)
        .map(|(_, locale)| locale.clone());
    wine.or_else(|| named511::lookup(token).map(|(locale, _)| locale))
}

pub unsafe extern "win64" fn NlsValidateLocale(id: *mut u32, flags: u32) -> *const u8 {
    let Ok(bytes) = guest::read::<4>(id.cast()) else {
        return std::ptr::null();
    };
    let original = u32::from_le_bytes(bytes);
    let value = match original {
        LOCALE_SYSTEM_DEFAULT => GetSystemDefaultLCID(),
        0 | LOCALE_USER_DEFAULT | LOCALE_CUSTOM_DEFAULT | 0x1000 => GetUserDefaultLCID(),
        0x1400 => u32::from(GetUserDefaultUILanguage()),
        other => other,
    };
    let locale = if flags & LOCALE_ALLOW_NEUTRAL_NAMES != 0 {
        locale_names::sort_by_id(value)
    } else {
        locale_names::specific_by_id(value)
    };
    let Some(locale) = locale else {
        return std::ptr::null();
    };
    if original != value && guest::write(id, &value.to_le_bytes()).is_err() {
        return std::ptr::null();
    }
    let key = (locale.lcid, locale.bcp47.clone());
    let mut locales = crate::thread::defer_lock(&LOCALES);
    if let Some((data, _)) = locales.get(&key) {
        return data.0.as_ptr();
    }
    drop(locales);
    let data = Box::new(Record::new(&locale));
    locales = crate::thread::defer_lock(&LOCALES);
    locales.entry(key).or_insert((data, locale)).0 .0.as_ptr()
}

pub unsafe extern "win64" fn Internal_EnumCalendarInfo(
    callback: usize,
    locale: *const u8,
    cal: u32,
    ty: u32,
    wide: BOOL,
    ex: BOOL,
    exex: BOOL,
    param: isize,
) -> BOOL {
    if !crate::kernel32::threadpool::valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    use enumerate::Calendar;
    let format = if exex != 0 {
        Calendar::ExEx(param)
    } else if ex != 0 {
        Calendar::Ex
    } else {
        Calendar::Basic
    };
    enumerate::calendars(
        callback,
        lookup(locale),
        cal,
        ty,
        wide != 0 || exex != 0,
        format,
    )
}

pub unsafe extern "win64" fn Internal_EnumDateFormats(
    callback: usize,
    locale: *const u8,
    flags: u32,
    wide: BOOL,
    ex: BOOL,
    exex: BOOL,
    param: isize,
) -> BOOL {
    if !crate::kernel32::threadpool::valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    use enumerate::Format;
    let format = if exex != 0 {
        Format::DateExEx(param)
    } else if ex != 0 {
        Format::DateEx
    } else {
        Format::Date
    };
    enumerate::formats(
        callback,
        lookup(locale),
        flags,
        wide != 0 || exex != 0,
        format,
    )
}

pub unsafe extern "win64" fn Internal_EnumTimeFormats(
    callback: usize,
    locale: *const u8,
    flags: u32,
    wide: BOOL,
    ex: BOOL,
    param: isize,
) -> BOOL {
    if !crate::kernel32::threadpool::valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    use enumerate::Format;
    let format = if ex != 0 {
        Format::TimeEx(param)
    } else {
        Format::Time
    };
    enumerate::formats(
        callback,
        lookup(locale),
        flags,
        wide != 0 || ex != 0,
        format,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_default_lifetime_and_unknown_tokens() {
        unsafe {
            let mut bytes = [0xabu8, 0, 4, 0, 0, 0xab];
            let id = bytes.as_mut_ptr().add(1).cast::<u32>();
            let loc = NlsValidateLocale(id, 0);
            assert!(!loc.is_null());
            assert_eq!(id.read_unaligned(), GetUserDefaultLCID());
            assert_eq!(NlsValidateLocale(id, 0), loc);
            assert_eq!(
                loc.add(8).cast::<u16>().read_unaligned(),
                id.read_unaligned() as u16
            );
            assert_eq!((bytes[0], bytes[5]), (0xab, 0xab));
            let mut bad = 0xffff_ffff;
            assert!(NlsValidateLocale(&mut bad, 0).is_null());
            assert_eq!(bad, 0xffff_ffff);
            assert_eq!(Internal_EnumDateFormats(0, loc, 0, 1, 0, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(lookup(loc.wrapping_add(1)).is_none());
        }
    }
}
