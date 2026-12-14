//! User overrides from Wine 12.0-rc2 dlls/kernelbase/locale.c and
//! dlls/kernel32/locale.c. Copyright 1995 Martin von Loewis, 1998 David Lee
//! Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov,
//! 2002, 2019 Alexandre Julliard for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

const KEY: &str = r"Control Panel\International";
const WORLD: &str = r"Control Panel\International\🌎🌏🌍";
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const LIMIT: usize = 80; // Wine registry_entry, including the terminating NUL

// The guest registry is process-local. As in Wine, missing
// entries are cached just like values: an external RegSetValueExW write is
// observed on the next refresh, while SetLocaleInfo updates immediately.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Setting {
    Locale(u32),
    Calendar(u32),
}

type Cache = BTreeMap<Setting, Option<String>>;
static CACHE: Mutex<Cache> = Mutex::new(BTreeMap::new());

fn entry(ty: u32) -> Option<(&'static str, &'static str)> {
    let name = match ty {
        0x0c => "sList",
        0x0d => "iMeasure",
        0x0e => "sDecimal",
        0x0f => "sThousand",
        0x10 => "sGrouping",
        0x11 => "iDigits",
        0x12 => "iLZero",
        0x13 => "sNativeDigits",
        0x14 => "sCurrency",
        0x15 => return Some((WORLD, "Currencies")),
        0x16 => "sMonDecimalSep",
        0x17 => "sMonThousandSep",
        0x18 => "sMonGrouping",
        0x19 => "iCurrDigits",
        0x1b => "iCurrency",
        0x1c => "iNegCurr",
        0x1f => "sShortDate",
        0x20 => "sLongDate",
        0x28 => "s1159",
        0x29 => "s2359",
        0x50 => "sPositiveSign",
        0x51 => "sNegativeSign",
        0x79 => "sShortTime",
        0x1003 => "sTimeFormat",
        0x1006 => "sYearMonth",
        0x1009 => "iCalendarType",
        0x100a => "iPaperSize",
        0x100c => "iFirstDayOfWeek",
        0x100d => "iFirstWeekOfYear",
        0x1010 => "iNegNumber",
        0x1014 => "NumShape",
        _ => return None,
    };
    Some((KEY, name))
}

fn read(key: &str, name: &str) -> Option<String> {
    let mut units = [0u16; LIMIT];
    let mut bytes = std::mem::size_of_val(&units) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            HKCU,
            to_wide_z(key).as_ptr(),
            to_wide_z(name).as_ptr(),
            2, // RRF_RT_REG_SZ
            std::ptr::null_mut(),
            units.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes % 2 != 0 {
        return None;
    }
    let len = units.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&units[..len]).ok()
}

fn write(key: &str, name: &str, value: &str) -> Result<(), u32> {
    let units = to_wide_z(value);
    if units.len() > LIMIT {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    let status = unsafe {
        crate::advapi32::RegSetKeyValueW(
            HKCU,
            to_wide_z(key).as_ptr(),
            to_wide_z(name).as_ptr(),
            1, // REG_SZ
            units.as_ptr().cast(),
            (units.len() * 2) as u32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

// Character positions below are byte offsets into valid UTF-8. All format
// letters are ASCII. Like Wine's find_format, skip quoted literals and
// weekday names (ddd and dddd) when deriving order and separators.
fn fields(picture: &str, allowed: &str) -> Vec<std::ops::Range<usize>> {
    let mut fields = Vec::new();
    let mut chars = picture.char_indices().peekable();
    let mut quoted = false;
    while let Some((start, letter)) = chars.next() {
        if letter == '\'' {
            quoted = !quoted;
            continue;
        }
        if quoted || !allowed.contains(letter) {
            continue;
        }
        let mut end = start + 1;
        while chars.next_if(|&(_, next)| next == letter).is_some() {
            end += 1;
        }
        if letter != 'd' || end - start < 3 {
            fields.push(start..end);
        }
    }
    fields
}

fn replace_separator(picture: &str, separator: &str) -> String {
    let parts = fields(picture, "dMyHhms");
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return picture.to_owned();
    };
    let mut out = picture[..first.start].to_owned();
    for (i, part) in parts.iter().enumerate() {
        if i != 0 {
            out.push_str(separator);
        }
        out.push_str(&picture[part.clone()]);
    }
    out.push_str(&picture[last.end..]);
    out
}

pub(super) fn from_picture(ty: u32, pic: &str) -> Option<String> {
    let first = |allowed| fields(pic, allowed).into_iter().next();
    let value = match ty {
        0x1d | 0x1e => {
            let parts = fields(pic, if ty == 0x1d { "dMy" } else { "Hhms" });
            return Some(pic[parts.first()?.end..parts.get(1)?.start].to_owned());
        }
        0x21 | 0x22 => {
            let mut order = 0;
            for part in fields(pic, "dMy") {
                order = match pic.as_bytes()[part.start] {
                    b'M' => break,
                    b'y' => 2,
                    _ => 1,
                };
            }
            return Some(order.to_string());
        }
        0x23 => pic.as_bytes()[first("Hh")?.start] == b'H',
        0x24 => first("y")?.len() >= 4,
        0x25 => first("Hh")?.len() >= 2,
        0x26 => first("d")?.len() >= 2,
        0x27 => first("M")?.len() >= 2,
        0x1005 => pic.as_bytes()[first("Hhmst")?.start] == b't',
        _ => return None,
    };
    Some(u8::from(value).to_string())
}

pub(super) fn from_currency(ty: u32, order: usize) -> Option<String> {
    let n = match ty {
        0x52 => *[3u8, 3, 4, 2, 1, 1, 3, 4, 1, 3, 4, 2, 4, 3, 3, 1].get(order)?,
        0x53 => *[0, 3, 4, 2, 0, 1, 3, 4, 1, 3, 4, 2, 4, 3, 0, 0].get(order)?,
        0x54 => u8::from(order & 1 == 0),
        0x55 => u8::from(order & 2 != 0),
        0x56 => *[1, 1, 1, 1, 0, 0, 0, 0, 0, 1, 0, 1, 1, 0, 1, 0].get(order)?,
        0x57 => u8::from(order >= 8),
        _ => return None,
    };
    Some(n.to_string())
}

fn cached(cache: &mut Cache, ty: u32) -> Option<&str> {
    let (key, name) = entry(ty)?;
    cache.entry(Setting::Locale(ty)).or_insert_with(|| read(key, name)).as_deref()
}

// Malformed dependent fields must fail instead of silently substituting a
// locale default. A missing entry simply falls through to the ICU path.
pub(super) fn query(ty: u32) -> Result<Option<String>, ()> {
    let parent = match ty {
        0x1d | 0x21 | 0x24 | 0x26 | 0x27 => 0x1f, // sShortDate
        0x22 => 0x20,                             // sLongDate
        0x1e | 0x23 | 0x25 | 0x1005 => 0x1003,    // sTimeFormat
        0x52 | 0x53 | 0x56 | 0x57 => 0x1c,        // iNegCurr
        0x54 | 0x55 => 0x1b,                      // iCurrency
        _ if entry(ty).is_some() => ty,
        _ => return Ok(None),
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(value) = cached(&mut cache, parent) else {
        return Ok(None);
    };
    if parent == ty {
        return Ok(Some(value.to_owned()));
    }
    let derived = if matches!(parent, 0x1b | 0x1c) {
        from_currency(ty, value.parse().map_err(|_| ())?)
    } else {
        from_picture(ty, value)
    };
    derived.map(Some).ok_or(())
}

fn store(cache: &mut Cache, ty: u32, value: String) -> Result<(), u32> {
    let (key, name) = entry(ty).ok_or(err::ERROR_INVALID_FLAGS)?;
    write(key, name, &value)?;
    cache.insert(Setting::Locale(ty), Some(value));
    Ok(())
}

fn defaults(ty: u32) -> Option<String> {
    locale_info_for(&ResolvedLocale::en_us(), ty | LOCALE_NOUSEROVERRIDE)
}

fn set(ty: u32, data: String) -> Result<(), u32> {
    if data.encode_utf16().count() >= LIMIT {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (ty, data) = match ty {
        0x1d | 0x1e | 0x23 => {
            let field = if ty == 0x1d { 0x1f } else { 0x1003 };
            let mut picture = cached(&mut cache, field)
                .map(str::to_owned)
                .or_else(|| defaults(field))
                .ok_or(err::ERROR_INVALID_FLAGS)?;
            if ty == 0x23 {
                let hours = fields(&picture, "Hh").into_iter().next().ok_or(err::ERROR_INVALID_FLAGS)?;
                let ch = if data.starts_with('0') { "h" } else { "H" };
                picture.replace_range(hours.clone(), &ch.repeat(hours.len()));
            } else {
                picture = replace_separator(&picture, &data);
            }
            (field, picture)
        }
        0x15 => {
            // Restoring the default ISO currency code also restores the
            // locale's normal currency symbol.
            let symbol = match defaults(0x15) {
                Some(code) if code.eq_ignore_ascii_case(&data) => defaults(0x14).ok_or(err::ERROR_INVALID_FLAGS)?,
                _ => data.clone(),
            };
            store(&mut cache, 0x15, data)?;
            return store(&mut cache, 0x14, symbol);
        }
        _ => (ty, data),
    };
    let derived: &[(u32, &str)] = match ty {
        0x1f => &[(0x21, "iDate"), (0x1d, "sDate")],
        0x1003 => &[(0x23, "iTime"), (0x1005, "iTimePrefix"), (0x25, "iTLZero"), (0x1e, "sTime")],
        _ => &[],
    };
    store(&mut cache, ty, data.clone())?;
    for &(field, name) in derived {
        if let Some(value) = from_picture(field, &data) {
            write(KEY, name, &value)?;
        }
    }
    Ok(())
}

fn result(value: Result<(), u32>) -> BOOL {
    match value {
        Ok(()) => {
            crate::kernel32::nls_more::bump_cache_update_count();
            TRUE
        }
        Err(error) => {
            set_err(error);
            FALSE
        }
    }
}

unsafe fn text(data: *const u8, codepage: Option<u32>) -> Result<String, u32> {
    if data.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if let Some(cp) = codepage {
        let len = (0..LIMIT * 4)
            .find(|i| data.add(*i).read_unaligned() == 0)
            .ok_or(err::ERROR_INVALID_FLAGS)?;
        let units = mb_to_wide(cp, 0, std::slice::from_raw_parts(data, len))?;
        Ok(String::from_utf16_lossy(&units))
    } else {
        let p = data.cast::<u16>();
        let len = (0..LIMIT)
            .find(|i| p.add(*i).read_unaligned() == 0)
            .ok_or(err::ERROR_INVALID_FLAGS)?;
        String::from_utf16(&wide_units(p, len)).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
    }
}

pub(super) unsafe fn wide(ty: u32, data: LPCWSTR) -> BOOL {
    result(text(data.cast(), None).and_then(|s| set(ty & 0xffff, s)))
}

pub(super) unsafe fn ansi(lcid: u32, ty: u32, data: LPCSTR) -> BOOL {
    let cp = locale_names::specific_by_id(lcid).map_or(ACP, |loc| locale_ansi_code_page(&loc, ty));
    result(text(data, Some(cp)).and_then(|s| set(ty & 0xffff, s)))
}

// Wine's SetCalendarInfoW is a stub. Microsoft Learn's SetCalendarInfoW
// and GetCalendarInfoW document one writable field, indexed by calendar
// even where the locale does not otherwise support it. The guest key is
// the per-user REG_SZ calendar setting described in Microsoft KB 244664.
const YEARS: &str = r"Control Panel\International\Calendars\TwoDigitYearMax";

fn default_year(cal: u32) -> Option<u32> {
    // Wine 12.0-rc2 tools/make_unicode, @calendars and the offset-adjusted
    // CAL_ITWODIGITYEARMAX column in nls/locale.nls.
    Some(match cal {
        1 | 2 | 9..=13 => 2049,
        3 | 4 | 14..=21 => 99,
        5 => 4382,
        6 | 23 => 1451,
        7 => 2592,
        8 => 5810,
        22 => 1429,
        _ => return None,
    })
}

fn parse_year(value: &str) -> Option<u32> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok().filter(|year| (99..=9999).contains(year))
}

pub(super) fn year(cal: u32, ty: u32) -> Option<u32> {
    let fallback = default_year(cal)?;
    if ty & LOCALE_NOUSEROVERRIDE != 0 {
        return Some(fallback);
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let saved = cache
        .entry(Setting::Calendar(cal))
        .or_insert_with(|| read(YEARS, &cal.to_string()));
    Some(saved.as_deref().and_then(parse_year).unwrap_or(fallback))
}

pub(super) unsafe fn set_year(lcid: u32, cal: u32, ty: u32, data: *const u8, wide: bool) -> BOOL {
    let Some(loc) = locale_names::specific_by_id(lcid).filter(|_| default_year(cal).is_some() && !data.is_null()) else {
        return result(Err(err::ERROR_INVALID_PARAMETER));
    };
    if ty & !LOCALE_USE_CP_ACP != CAL_ITWODIGITYEARMAX {
        return result(Err(err::ERROR_INVALID_FLAGS));
    }
    let cp = (!wide).then(|| locale_ansi_code_page(&loc, ty));
    let Some(year) = text(data, cp).ok().and_then(|s| parse_year(&s)) else {
        return result(Err(err::ERROR_INVALID_PARAMETER));
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let value = year.to_string();
    let status = write(YEARS, &cal.to_string(), &value);
    if status.is_ok() {
        cache.insert(Setting::Calendar(cal), Some(value));
    }
    result(status)
}

// Invalidate only cached, mutable HKCU values. The ICU data image stays
// loaded, and existing overrides remain present in the guest registry.
pub(super) fn invalidate() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::kernel32::nls_more::bump_cache_update_count();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey};
    use std::ptr::{null, null_mut};

    // Serial Win32 tests use a private, new guest hive. Even on a failed
    // assertion, restore the predefined root and invalidate the NLS cache
    // before discarding only the test-created tree.
    struct UserHive {
        name: Vec<u16>,
        handle: HANDLE,
    }

    impl UserHive {
        unsafe fn new() -> Self {
            let name = to_wide_z("TestNlsUserOverrides");
            let mut handle = null_mut();
            let mut disposition = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x000f003f,
                    null_mut(),
                    &mut handle,
                    &mut disposition
                ),
                0
            );
            if disposition != 1 {
                RegCloseKey(handle);
                panic!("private NLS test key already exists");
            }
            let hive = Self { name, handle };
            assert_eq!(RegOverridePredefKey(HKCU, handle), 0);
            assert_eq!(InvalidateNLSCache(), TRUE);
            hive
        }
    }

    impl Drop for UserHive {
        fn drop(&mut self) {
            unsafe {
                let reset = RegOverridePredefKey(HKCU, null_mut());
                invalidate();
                let close = RegCloseKey(self.handle);
                let delete = if reset == 0 {
                    RegDeleteTreeW(HKCU, self.name.as_ptr())
                } else {
                    reset
                };
                if !std::thread::panicking() {
                    assert_eq!((reset, close, delete), (0, 0, 0));
                }
            }
        }
    }

    unsafe fn get(ty: u32) -> String {
        let mut out = [0; LIMIT];
        let n = GetLocaleInfoW(LOCALE_USER_DEFAULT, ty, out.as_mut_ptr(), LIMIT as i32);
        assert!(n > 0, "querying {ty:#x}");
        from_wide(out.as_ptr())
    }

    unsafe fn put(ty: u32, text: &str) {
        assert_eq!(SetLocaleInfoW(LOCALE_USER_DEFAULT, ty, to_wide_z(text).as_ptr()), TRUE);
    }

    #[test]
    fn calendar_cutoff_override_readback_and_invalid_settings() {
        assert_eq!(
            crate::lookup("kernel32.dll", "SetCalendarInfoA"),
            Some(SetCalendarInfoA as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "SetCalendarInfoW"),
            Some(SetCalendarInfoW as *const ())
        );
        unsafe {
            let _hive = UserHive::new();
            let ty = CAL_ITWODIGITYEARMAX;
            let mut out = [0u8; 32];
            let mut value = 0;
            for cal in 1..=23 {
                assert_eq!(
                    GetCalendarInfoW(0x409, cal, ty | CAL_RETURN_NUMBER, null_mut(), 0, &mut value),
                    2
                );
                assert_eq!(value, default_year(cal).unwrap());
            }
            let odd = out.as_mut_ptr().add(1).cast::<u16>();
            for (i, unit) in "2075\0".encode_utf16().enumerate() {
                odd.add(i).write_unaligned(unit);
            }
            assert_eq!(SetCalendarInfoW(0x409, 1, ty, odd), TRUE);
            assert_eq!(read(YEARS, "1").as_deref(), Some("2075"));
            assert_eq!(GetCalendarInfoA(0x407, 1, ty, out.as_mut_ptr(), 32, null_mut()), 5);
            assert_eq!(&out[..5], b"2075\0");
            assert_eq!(
                GetCalendarInfoEx(
                    null(),
                    1,
                    null(),
                    ty | CAL_RETURN_NUMBER | LOCALE_NOUSEROVERRIDE,
                    null_mut(),
                    0,
                    &mut value
                ),
                2
            );
            assert_eq!(value, 2049);
            assert_eq!(
                SetCalendarInfoA(0x409, 6, ty | LOCALE_USE_CP_ACP, c"1470".as_ptr().cast()),
                TRUE
            );
            assert_eq!(InvalidateNLSCache(), TRUE);
            assert_eq!(
                GetCalendarInfoA(0x409, 6, ty | CAL_RETURN_NUMBER, null_mut(), 0, &mut value),
                4
            );
            assert_eq!(value, 1470);
            assert_eq!(
                GetCalendarInfoW(0x409, 1, ty | CAL_RETURN_NUMBER, null_mut(), 0, &mut value),
                2
            );
            assert_eq!(value, 2075);
            for bad in ["", "-1", "ab", "98", "2000x", "10000"] {
                assert_eq!(SetCalendarInfoW(0x409, 1, ty, to_wide_z(bad).as_ptr()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(SetCalendarInfoW(0x409, 1, 0x05, to_wide_z("2029").as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(SetCalendarInfoW(0x409, 0, ty, to_wide_z("2029").as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetCalendarInfoA(0x409, 1, ty, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(read(YEARS, "1").as_deref(), Some("2075"));
        }
    }

    #[test]
    fn registry_overrides_cache_update_invalidation_and_formatting() {
        assert_eq!(
            crate::lookup("kernel32.dll", "SetLocaleInfoA"),
            Some(SetLocaleInfoA as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "SetLocaleInfoW"),
            Some(SetLocaleInfoW as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "InvalidateNLSCache"),
            Some(InvalidateNLSCache as *const ())
        );
        unsafe {
            let _hive = UserHive::new();
            let mut out = [0u16; LIMIT];
            let en = to_wide_z("en-US");
            // Both a cached miss and a cached value survive a raw registry
            // write until invalidation. SetLocaleInfo writes through.
            assert_eq!(get(0x0e), ".");
            write(KEY, "sDecimal", "^").unwrap();
            assert_eq!(get(0x0e), ".");
            assert_eq!(InvalidateNLSCache(), TRUE);
            assert_eq!(get(0x0e), "^");
            write(KEY, "sDecimal", "~").unwrap();
            assert_eq!(get(0x0e), "^");
            assert_eq!(InvalidateNLSCache(), TRUE);
            assert_eq!(get(0x0e), "~");
            assert_eq!(SetLocaleInfoA(0x407, 0x0e, c":".as_ptr().cast()), TRUE);
            assert_eq!(read(KEY, "sDecimal").as_deref(), Some(":"));
            assert_eq!(get(0x0e | LOCALE_NOUSEROVERRIDE), ".");
            assert_eq!(GetLocaleInfoEx(en.as_ptr(), 0x0e, out.as_mut_ptr(), 80), 2);
            assert_eq!(from_wide(out.as_ptr()), ":");
            assert_eq!(GetLocaleInfoW(0x407, 0x0e, out.as_mut_ptr(), 80), 2);
            assert_eq!(from_wide(out.as_ptr()), ",");
            put(0x11, "3");
            put(0x1010, "3");
            let value = to_wide_z("-12.5");
            assert_eq!(GetNumberFormatW(0x409, 0, value.as_ptr(), null(), out.as_mut_ptr(), 80), 8);
            assert_eq!(from_wide(out.as_ptr()), "12:500-");
            assert_eq!(
                GetNumberFormatW(0x409, LOCALE_NOUSEROVERRIDE, value.as_ptr(), null(), out.as_mut_ptr(), 80),
                7
            );
            assert_eq!(from_wide(out.as_ptr()), "-12.50");
            put(0x11, "4294967295");
            assert_eq!(GetNumberFormatW(0x409, 0, value.as_ptr(), null(), out.as_mut_ptr(), 80), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            put(0x11, "xyz");
            assert_eq!(GetLocaleInfoW(0x409, LOCALE_RETURN_NUMBER | 0x11, out.as_mut_ptr(), 2), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
        }
    }

    #[test]
    fn registry_overrides_derive_date_time_and_currency_fields() {
        unsafe {
            let _hive = UserHive::new();
            put(0x1f, "yyyy/MM/dd");
            put(0x1d, "·");
            assert_eq!(get(0x1f), "yyyy·MM·dd");
            assert_eq!(get(0x1d), "·");
            assert_eq!(get(0x21), "2");
            assert_eq!(get(0x24), "1");
            assert_eq!(read(KEY, "sDate").as_deref(), Some("·"));
            assert_eq!(read(KEY, "iDate").as_deref(), Some("2"));
            put(0x20, "dddd 'My day' d MMMM yyyy");
            assert_eq!(get(0x22), "1");
            put(0x1003, "tt hh:mm:ss");
            put(0x1e, ".");
            put(0x23, "1");
            assert_eq!(get(0x1003), "tt HH.mm.ss");
            assert_eq!(read(KEY, "iTimePrefix").as_deref(), Some("1"));
            assert_eq!(read(KEY, "iTime").as_deref(), Some("1"));
            assert_eq!(read(KEY, "iTLZero").as_deref(), Some("1"));
            assert_eq!(read(KEY, "sTime").as_deref(), Some("."));
            let mut st = SYSTEMTIME::default();
            st.wYear = 2024;
            st.wMonth = 2;
            st.wDay = 29;
            st.wHour = 16;
            st.wMinute = 30;
            let mut out = [0; LIMIT];
            assert_eq!(GetDateFormatW(0x409, 0, &st, null(), out.as_mut_ptr(), 80), 11);
            assert_eq!(from_wide(out.as_ptr()), "2024·02·29");
            assert_eq!(GetTimeFormatW(0x409, 0, &st, null(), out.as_mut_ptr(), 80), 12);
            assert_eq!(from_wide(out.as_ptr()), "PM 16.30.00");
            assert_eq!(SetLocaleInfoA(0x407, 0x14, b"\x80\0".as_ptr()), TRUE);
            assert_eq!(get(0x14), "€");
            put(0x15, "EUR");
            assert_eq!(read(WORLD, "Currencies").as_deref(), Some("EUR"));
            assert_eq!(get(0x14), "EUR");
            put(0x15, "USD");
            assert_eq!(get(0x14), "$");
            put(0x1c, "8");
            assert_eq!(get(0x56), "0");
            assert_eq!(get(0x57), "1");
        }
    }

    #[test]
    fn registry_override_errors_and_odd_wide_input() {
        unsafe {
            let _hive = UserHive::new();
            assert_eq!(SetLocaleInfoW(0x409, 0x2a, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetLocaleInfoA(0x409, 0x1f, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetLocaleInfoW(0x409, 0x2a, to_wide_z("Day").as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            let mut raw = [0xcdu8; 164];
            let p = raw.as_mut_ptr().add(1).cast::<u16>();
            for i in 0..80 {
                p.add(i).write_unaligned(65);
            }
            p.add(80).write_unaligned(0);
            assert_eq!(SetLocaleInfoW(0x409, 0x28, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            p.add(79).write_unaligned(0);
            assert_eq!(SetLocaleInfoW(0x409, 0x28, p), TRUE);
            assert_eq!(get(0x28), "A".repeat(79));
            assert_eq!(GetLocaleInfoW(0x409, LOCALE_RETURN_NUMBER | 0x28, p, 2), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(raw[0], 0xcd);
        }
    }

    #[test]
    fn binary_locale_signature_and_numeric_pattern_fields() {
        unsafe {
            let mut signature = [0u16; 16];
            let mut raw = [0xcdu8; 36];
            assert_eq!(GetLocaleInfoW(0x409, LOCALE_FONTSIGNATURE, signature.as_mut_ptr(), 16), 16);
            assert_eq!(GetLocaleInfoA(0x409, LOCALE_FONTSIGNATURE, null_mut(), 0), 32);
            assert_eq!(GetLocaleInfoA(0x409, LOCALE_FONTSIGNATURE, raw.as_mut_ptr().add(1), 32), 32);
            assert_eq!(read_wide_slice(raw.as_ptr().add(1).cast(), 16), signature);
            assert_eq!((raw[0], raw[33]), (0xcd, 0xcd));
            for (id, field, expected) in [(0x409, 0x74, 1), (0x407, 0x75, 0), (0x409, 0x100a, 1), (0x407, 0x100a, 9)] {
                let n = raw.as_mut_ptr().add(1);
                assert_eq!(
                    GetLocaleInfoA(id, field | LOCALE_NOUSEROVERRIDE | LOCALE_RETURN_NUMBER, n, 4),
                    4
                );
                assert_eq!(n.cast::<u32>().read_unaligned(), expected);
            }
        }
    }
}
