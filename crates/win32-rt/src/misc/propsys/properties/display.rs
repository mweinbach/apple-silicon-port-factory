// PROPDESC_FORMAT_FLAGS and IPropertyDescription::FormatForDisplay per
// Microsoft Learn. Filename handling follows Wine 12.0-rc2
// dlls/shell32/shfldr_fs.c, Copyright 1997 Marcus Meissner and
// 1998, 1999, 2002 Juergen Schmied.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::string::{GetDateFormatW, GetLocaleInfoW, GetStringTypeW, GetTimeFormatW};
use crate::kernel32::time::{FileTimeToSystemTime, GetLocalTime, SystemTimeToFileTime};
use schema::{DateStyle, Duration as Precision, Format, TimeStyle};
use std::ptr::{null, null_mut};

const PDFF_PREFIXNAME: i32 = 1;
const PDFF_FILENAME: i32 = 2;
const PDFF_ALWAYSKB: i32 = 4;
const PDFF_SHORTTIME: i32 = 0x10;
const PDFF_LONGTIME: i32 = 0x20;
const PDFF_HIDETIME: i32 = 0x40;
const PDFF_SHORTDATE: i32 = 0x80;
const PDFF_LONGDATE: i32 = 0x100;
const PDFF_HIDEDATE: i32 = 0x200;
const PDFF_RELATIVEDATE: i32 = 0x400;
const PDFF_USEEDITINVITATION: i32 = 0x800;
const PDFF_READONLY: i32 = 0x1000;
const PDFF_NOAUTOREADINGORDER: i32 = 0x2000;
const LOCALE_USER_DEFAULT: u32 = 0x0400;

unsafe fn show_extension(ext: &[u16]) -> bool {
    const SSF_SHOWEXTENSIONS: u32 = 2;
    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    let mut state = SSF_SHOWEXTENSIONS;
    crate::misc::shell32::SHGetSettings((&raw mut state).cast(), SSF_SHOWEXTENSIONS);
    if state & SSF_SHOWEXTENSIONS == 0 {
        return false;
    }
    let mut key = ext.to_vec();
    key.push(0);
    let mut class = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&class) as u32;
    if crate::advapi32::RegGetValueW(
        HKCR,
        key.as_ptr(),
        null(),
        2,
        null_mut(),
        class.as_mut_ptr().cast(),
        &mut bytes,
    ) != 0
        || bytes < 4
        || !class.contains(&0)
    {
        return true;
    }
    let name = strings::to_wide_z("NeverShowExt");
    crate::advapi32::RegGetValueW(
        HKCR,
        class.as_ptr(),
        name.as_ptr(),
        0xffff,
        null_mut(),
        null_mut(),
        &mut bytes,
    ) != 0
}

fn trim_extension(text: &mut Vec<u16>, show: impl FnOnce(&[u16]) -> bool) {
    let leaf = text
        .iter()
        .rposition(|&ch| ch == b'/' as u16 || ch == b'\\' as u16)
        .map_or(0, |i| i + 1);
    let Some(dot) = text[leaf..].iter().rposition(|&ch| ch == b'.' as u16) else {
        return;
    };
    if dot != 0 && text[leaf] != b'.' as u16 && !show(&text[leaf + dot..]) {
        text.truncate(leaf + dot);
    }
}

// Protect the first strong directional run when it differs from the user
// locale. Preserve UTF-16 exactly, including unpaired guest surrogates.
unsafe fn reading_order(text: &mut Vec<u16>) {
    let mut dir = [0u16; 4];
    if GetLocaleInfoW(LOCALE_USER_DEFAULT, 0x70, dir.as_mut_ptr(), 4) < 2 {
        return;
    }
    let rtl = dir[0] == b'1' as u16;
    for chunk in text.chunks(64) {
        let mut classes = [0u16; 64];
        if GetStringTypeW(2, chunk.as_ptr(), chunk.len() as i32, classes.as_mut_ptr()) == FALSE {
            return;
        }
        if let Some(&strong) = classes[..chunk.len()].iter().find(|&&v| v == 1 || v == 2) {
            if (strong == 2) != rtl {
                text.insert(0, if rtl { 0x200e } else { 0x200f });
            }
            return;
        }
    }
}

unsafe fn relative_name(value: FILETIME, today: &SYSTEMTIME) -> Option<&'static str> {
    let mut now = FILETIME::default();
    if SystemTimeToFileTime(today, &mut now) == FALSE {
        return None;
    }
    // Both times are local civil dates, so a DST transition does not
    // shorten or lengthen the calendar day used for the comparison.
    const DAY: u64 = 864_000_000_000;
    match (value.to_u64() / DAY) as i64 - (now.to_u64() / DAY) as i64 {
        -1 => Some("Yesterday"),
        0 => Some("Today"),
        1 => Some("Tomorrow"),
        _ => None,
    }
}

unsafe fn date_text(value: *const u8, flags: i32) -> Result<Vec<u16>, HRESULT> {
    let mut local = FILETIME::default();
    let hr = PropVariantToFileTime(value, 1, &mut local);
    if hr < 0 {
        return Err(hr);
    }
    let mut date = SYSTEMTIME::default();
    if FileTimeToSystemTime(&local, &mut date) == FALSE {
        return Err(E_INVALIDARG);
    }
    let mut result = Vec::new();
    let mut buf = [0u16; 256];
    if flags & PDFF_HIDEDATE == 0 {
        let relative = if flags & PDFF_RELATIVEDATE != 0 {
            let mut today = SYSTEMTIME::default();
            GetLocalTime(&mut today);
            relative_name(local, &today)
        } else {
            None
        };
        if let Some(text) = relative {
            result.extend(text.encode_utf16());
        } else {
            let style = if flags & PDFF_LONGDATE != 0 { 2 } else { 1 };
            let n = GetDateFormatW(
                LOCALE_USER_DEFAULT,
                style,
                &date,
                null(),
                buf.as_mut_ptr(),
                buf.len() as i32,
            );
            if n <= 0 {
                return Err(E_FAIL);
            }
            result.extend_from_slice(&buf[..n as usize - 1]);
        }
    }
    if flags & PDFF_HIDETIME == 0 {
        // TIME_NOSECONDS for a short time. A long time uses the user's
        // normal time format including seconds.
        let style = if flags & PDFF_LONGTIME != 0 { 0 } else { 2 };
        let n = GetTimeFormatW(
            LOCALE_USER_DEFAULT,
            style,
            &date,
            null(),
            buf.as_mut_ptr(),
            buf.len() as i32,
        );
        if n <= 0 {
            return Err(E_FAIL);
        }
        if !result.is_empty() && n > 1 {
            result.push(32);
        }
        result.extend_from_slice(&buf[..n as usize - 1]);
    }
    Ok(result)
}

// Microsoft Learn numberFormat and System.Media.Duration. Durations
// use 100 ns units, so hours can exceed 23 and fractional milliseconds
// must be truncated before decomposing the minutes and seconds.
fn duration(ticks: u64, precision: Precision) -> String {
    let ms = ticks / 10_000;
    let total = ms / 1000;
    let hours = total / 3600;
    let minutes = total / 60 % 60;
    let seconds = total % 60;
    match precision {
        Precision::Minutes => format!("{hours:02}:{minutes:02}"),
        Precision::Seconds => format!("{hours:02}:{minutes:02}:{seconds:02}"),
        Precision::Millis => format!("{hours:02}:{minutes:02}:{seconds:02}.{:03}", ms % 1000),
    }
}

fn presentation(desc: Option<&SystemPropDesc>, vt: u16) -> Format {
    if let Some(meta) = desc.and_then(|d| d.meta.as_ref()) {
        return meta.format;
    }
    match desc.map(|d| d.canonical_name.as_ref()) {
        Some("System.Size") => Format::ByteSize,
        Some("System.Media.Duration") => Format::Duration(Precision::Seconds),
        Some("System.Audio.EncodingBitrate") => Format::Bitrate,
        Some("System.Audio.SampleRate") => Format::SampleRate,
        Some("System.Audio.SampleSize") => Format::SampleSize,
        Some("System.Video.FrameRate") => Format::FrameRate,
        Some(
            "System.Video.FrameWidth"
            | "System.Video.FrameHeight"
            | "System.Image.HorizontalSize"
            | "System.Image.VerticalSize",
        ) => Format::Pixels,
        Some("System.PercentFull") => Format::Percentage,
        Some(_) if vt == VT_BOOL => Format::Boolean("Yes", "No"),
        _ => Format::General,
    }
}

// The schema date and time styles are defaults. An explicit caller flag
// replaces the corresponding part while leaving the other one in place.
fn date_flags(flags: i32, date: DateStyle, time: TimeStyle) -> i32 {
    let mut effective = flags;
    if flags & (PDFF_SHORTDATE | PDFF_LONGDATE | PDFF_HIDEDATE) == 0 {
        effective |= match date {
            DateStyle::Short => PDFF_SHORTDATE,
            DateStyle::Long => PDFF_LONGDATE,
            DateStyle::Hide => PDFF_HIDEDATE,
            DateStyle::RelativeShort => PDFF_RELATIVEDATE | PDFF_SHORTDATE,
            DateStyle::RelativeLong => PDFF_RELATIVEDATE | PDFF_LONGDATE,
        };
    }
    if flags & (PDFF_SHORTTIME | PDFF_LONGTIME | PDFF_HIDETIME) == 0 {
        effective |= match time {
            TimeStyle::Short => PDFF_SHORTTIME,
            TimeStyle::Long => PDFF_LONGTIME,
            TimeStyle::Hide => PDFF_HIDETIME,
        };
    }
    effective
}

unsafe fn month_text(value: *const u8, include_year: bool) -> Result<Vec<u16>, HRESULT> {
    let mut n = 0;
    let hr = PropVariantToInt32(value, &mut n);
    if hr < 0 {
        return Err(hr);
    }
    let month = if include_year {
        n as u16 as u32
    } else {
        n as u32
    };
    if !(1..=12).contains(&month) {
        return Err(E_INVALIDARG);
    }
    let mut data = [0u16; 128];
    let length = GetLocaleInfoW(
        LOCALE_USER_DEFAULT,
        0x38 + month - 1,
        data.as_mut_ptr(),
        data.len() as i32,
    );
    if length < 2 {
        return Err(E_FAIL);
    }
    let mut text = Vec::new();
    if include_year {
        text.extend(format!("{} - ", (n as u32) >> 16).encode_utf16());
    }
    text.extend_from_slice(&data[..length as usize - 1]);
    Ok(text)
}

unsafe fn number_text(value: *const u8, mode: Format) -> Result<Vec<u16>, HRESULT> {
    let mut n = 0;
    let hr = PropVariantToUInt32(value, &mut n);
    if hr < 0 {
        return Err(hr);
    }
    let thousandths = || {
        if n % 1000 == 0 {
            return (n / 1000).to_string();
        }
        let mut text = format!("{}.{:03}", n / 1000, n % 1000);
        while text.ends_with('0') {
            text.pop();
        }
        text
    };
    let text = match mode {
        Format::Bitrate => format!("{} Kbps", thousandths()),
        Format::SampleRate => format!("{} KHz", thousandths()),
        Format::FrameRate => format!("{} frames/second", thousandths()),
        Format::Percentage => format!("{n}%"),
        Format::SampleSize => format!("{n} bits"),
        Format::Pixels => format!("{n} pixels"),
        Format::Dpi => format!("{n} dpi"),
        _ => return Err(E_INVALIDARG),
    };
    Ok(text.encode_utf16().collect())
}

unsafe fn as_text(
    desc: Option<&SystemPropDesc>,
    value: *const u8,
    flags: i32,
) -> Result<Vec<u16>, HRESULT> {
    let vt = pv_vt(value);
    if vt == VT_EMPTY {
        return Ok(Vec::new());
    }
    // A multi-valued enumeration maps each item to its own label.
    // Keep the order and the same separator as PropVariantToString.
    if vt & !VT_TYPEMASK == VT_VECTOR
        && desc.is_some_and(|d| d.vt == vt && d.enumeration().is_some())
    {
        let mut text = Vec::new();
        for index in 0..PropVariantGetElementCount(value) {
            let mut item = OwnedPropVariant { raw: [0; 24] };
            let hr = InitPropVariantFromPropVariantVectorElem(value, index, item.raw.as_mut_ptr());
            if hr < 0 {
                return Err(hr);
            }
            if index != 0 {
                text.extend([59, 32]);
            }
            text.extend(as_text(desc, item.raw.as_ptr(), flags)?);
        }
        return Ok(text);
    }
    let mode = presentation(desc, vt);
    match mode {
        Format::ByteSize | Format::KBSize => {
            let mut bytes = 0i64;
            let hr = PropVariantToInt64(value, &mut bytes);
            if hr < 0 {
                return Err(hr);
            }
            let mut buf = [0u16; 64];
            let len = buf.len() as u32;
            let text = if mode == Format::KBSize || flags & PDFF_ALWAYSKB != 0 {
                crate::misc::shlwapi::StrFormatKBSizeW(bytes, buf.as_mut_ptr(), len)
            } else {
                crate::misc::shlwapi::StrFormatByteSizeW(bytes, buf.as_mut_ptr(), len)
            };
            if text.is_null() {
                return Err(E_FAIL);
            }
            return Ok(buf[..strings::wcslen(text)].to_vec());
        }
        Format::Duration(precision) => {
            let mut ticks = 0;
            let hr = PropVariantToUInt64(value, &mut ticks);
            if hr < 0 {
                return Err(hr);
            }
            return Ok(duration(ticks, precision).encode_utf16().collect());
        }
        Format::Boolean(yes, no) => {
            let mut flag = 0;
            let hr = PropVariantToBoolean(value, &mut flag);
            if hr < 0 {
                return Err(hr);
            }
            return Ok(if flag != 0 { yes } else { no }.encode_utf16().collect());
        }
        Format::DateTime(date, time) => return date_text(value, date_flags(flags, date, time)),
        Format::Month | Format::YearMonth => return month_text(value, mode == Format::YearMonth),
        Format::General | Format::File | Format::Year => {}
        _ => return number_text(value, mode),
    }
    if desc.is_some_and(|d| d.canonical_name == "System.FileAttributes") {
        let mut attrs = 0;
        let hr = PropVariantToUInt32(value, &mut attrs);
        if hr < 0 {
            return Err(hr);
        }
        let letters = [
            (1, b'R'),
            (4, b'S'),
            (0x20, b'A'),
            (0x800, b'C'),
            (0x4000, b'E'),
            (0x1000, b'O'),
            (0x2000, b'I'),
        ];
        return Ok(letters
            .into_iter()
            .filter_map(|(mask, ch)| (attrs & mask != 0).then_some(ch as u16))
            .collect());
    }
    if let Some(rules) = desc.and_then(SystemPropDesc::enumeration) {
        if let Some(text) = rules.display(value)? {
            return Ok(text.encode_utf16().collect());
        }
    }
    if matches!(vt, VT_FILETIME | VT_DATE) {
        return date_text(value, flags);
    }
    let mut raw = null_mut();
    let hr = PropVariantToStringAlloc(value, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let mut text = strings::wide_vec_unaligned(raw);
    CoTaskMemFree(raw.cast());
    if (flags & PDFF_FILENAME != 0 || mode == Format::File)
        && matches!(vt, VT_LPSTR | VT_LPWSTR | VT_BSTR)
    {
        trim_extension(&mut text, |s| show_extension(s));
    }
    Ok(text)
}

pub(in crate::misc::propsys) unsafe fn format_alloc(
    desc: Option<&SystemPropDesc>,
    value: *const u8,
    flags: i32,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    const TIME: i32 = PDFF_SHORTTIME | PDFF_LONGTIME | PDFF_HIDETIME;
    const DATE: i32 = PDFF_SHORTDATE | PDFF_LONGDATE | PDFF_HIDEDATE;
    if value.is_null()
        || flags & !0x3ff7 != 0
        || (flags & TIME).count_ones() > 1
        || (flags & DATE).count_ones() > 1
        || flags & PDFF_READONLY != 0 && flags & PDFF_USEEDITINVITATION == 0
    {
        return E_INVALIDARG;
    }
    let text = as_text(desc, value, flags);
    let mut hr = if pv_vt(value) == VT_EMPTY {
        S_FALSE
    } else {
        S_OK
    };
    let mut text = if flags & PDFF_USEEDITINVITATION != 0
        && (matches!(
            text,
            Err(DISP_E_TYPEMISMATCH | E_INVALIDARG | HRESULT_ARITHMETIC_OVERFLOW)
        ) || text.as_ref().is_ok_and(Vec::is_empty))
    {
        hr = S_OK;
        if flags & PDFF_READONLY != 0 {
            "Unknown".encode_utf16().collect()
        } else if let Some(s) = desc.and_then(|d| d.meta.as_ref()?.invitation.as_deref()) {
            s.encode_utf16().collect()
        } else {
            log::warn!(
                "PSFormatForDisplay: no edit invitation in the active schema for flags {flags:#x}"
            );
            return E_NOTIMPL;
        }
    } else {
        match text {
            Ok(s) => s,
            Err(hr) => return hr,
        }
    };
    if !text.is_empty() {
        if flags & PDFF_NOAUTOREADINGORDER == 0 {
            reading_order(&mut text);
        }
        if flags & PDFF_PREFIXNAME != 0 && !desc.is_some_and(|d| d.view_flags() & 0x200 != 0) {
            if let Some(name) = desc.and_then(column_label) {
                let mut prefixed = Vec::with_capacity(name.len() + 2 + text.len());
                prefixed.extend(name.encode_utf16());
                prefixed.extend(": ".encode_utf16());
                prefixed.extend_from_slice(&text);
                text = prefixed;
            }
        }
    }
    let mem = alloc_cotask_wide_units(&text);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(mem);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn formatted(name: &str, pv: *const u8, flags: i32) -> Result<String, HRESULT> {
        let mut raw = [0xa5u8; 9];
        let out = raw.as_mut_ptr().add(1).cast::<*mut u16>();
        let desc = find_system_prop_by_name(name).unwrap();
        let hr = format_alloc(Some(&desc), pv, flags | PDFF_NOAUTOREADINGORDER, out);
        let ptr = out.read_unaligned();
        assert_eq!(raw[0], 0xa5);
        if hr < 0 {
            assert!(ptr.is_null());
            return Err(hr);
        }
        assert!(!ptr.is_null());
        let text = strings::from_wide(ptr);
        CoTaskMemFree(ptr.cast());
        Ok(text)
    }

    #[test]
    fn canonical_media_keys_use_sdk_guids_and_preserve_units_and_subsecond_values() {
        unsafe {
            let audio = guid("64440490-4c8b-11d1-8b70-080036b11a03");
            for (name, id) in [
                ("System.Audio.SampleRate", 5),
                ("System.Audio.SampleSize", 6),
            ] {
                let mut raw = [0xccu8; 21];
                let ptr = raw.as_mut_ptr().add(1);
                assert_eq!(
                    PSGetPropertyKeyFromName(strings::to_wide_z(name).as_ptr(), ptr),
                    S_OK
                );
                let key = read_pkey(ptr).unwrap();
                assert_eq!(key.fmtid, audio);
                assert_eq!(key.pid, id);
                let mut text = null_mut();
                assert_eq!(PSGetNameFromPropertyKey(ptr, &mut text), S_OK);
                assert_eq!(strings::from_wide(text), name);
                CoTaskMemFree(text.cast());
            }
            for (name, vt, n, expected) in [
                (
                    "System.Media.Duration",
                    VT_UI8,
                    973_230_049_999u64,
                    "27:02:03",
                ),
                ("System.Audio.EncodingBitrate", VT_UI4, 320_000, "320 Kbps"),
                ("System.Audio.SampleRate", VT_UI4, 44_100, "44.1 KHz"),
                ("System.Audio.SampleSize", VT_UI4, 24, "24 bits"),
                (
                    "System.Video.FrameRate",
                    VT_UI4,
                    29_970,
                    "29.97 frames/second",
                ),
                ("System.Video.FrameWidth", VT_UI4, 1_920, "1920 pixels"),
                ("System.PercentFull", VT_UI4, 53, "53%"),
            ] {
                let pv = [vt as u64, n, 0];
                assert_eq!(
                    formatted(name, pv.as_ptr().cast(), 0).unwrap(),
                    expected,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn schema_date_options_are_overridden_independently() {
        assert_eq!(
            date_flags(0, DateStyle::Hide, TimeStyle::Long),
            PDFF_HIDEDATE | PDFF_LONGTIME
        );
        assert_eq!(
            date_flags(PDFF_SHORTTIME, DateStyle::RelativeLong, TimeStyle::Hide),
            PDFF_LONGDATE | PDFF_RELATIVEDATE | PDFF_SHORTTIME
        );
        assert_eq!(
            date_flags(PDFF_HIDEDATE, DateStyle::RelativeShort, TimeStyle::Long),
            PDFF_HIDEDATE | PDFF_LONGTIME
        );
        unsafe {
            let pv = [VT_I4 as u64, (2024 << 16) | 11, 0];
            let formatted = month_text(pv.as_ptr().cast(), true).unwrap();
            let month = [VT_I4 as u64, 11, 0];
            let name = month_text(month.as_ptr().cast(), false).unwrap();
            assert_eq!(
                String::from_utf16(&formatted).unwrap(),
                format!("2024 - {}", String::from_utf16(&name).unwrap())
            );
            let invalid = [VT_I4 as u64, 13, 0];
            assert_eq!(
                month_text(invalid.as_ptr().cast(), false),
                Err(E_INVALIDARG)
            );
        }
    }

    #[test]
    fn file_attributes_use_documented_order_and_unknown_flags_leave_null() {
        unsafe {
            let pv = [VT_UI4 as u64, 0x1801, 0];
            assert_eq!(
                formatted("System.FileAttributes", pv.as_ptr().cast(), PDFF_PREFIXNAME).unwrap(),
                "Attributes: RCO"
            );
            let all = [VT_UI4 as u64, 0xffff, 0];
            assert_eq!(
                formatted("System.FileAttributes", all.as_ptr().cast(), 0).unwrap(),
                "RSACEOI"
            );
            let empty = [0u8; 24];
            assert_eq!(
                formatted("System.Title", empty.as_ptr(), PDFF_USEEDITINVITATION),
                Err(E_NOTIMPL)
            );
            assert_eq!(
                formatted(
                    "System.Title",
                    empty.as_ptr(),
                    PDFF_USEEDITINVITATION | PDFF_READONLY
                )
                .unwrap(),
                "Unknown"
            );
            for bad in [
                8,
                0x4000,
                PDFF_SHORTDATE | PDFF_LONGDATE,
                PDFF_HIDETIME | PDFF_SHORTTIME,
                PDFF_READONLY,
            ] {
                assert_eq!(
                    formatted("System.Title", empty.as_ptr(), bad),
                    Err(E_INVALIDARG)
                );
            }
        }
    }

    #[test]
    fn filename_policy_preserves_directory_dots_and_utf16() {
        for (original, expected) in [
            (r"c:\a.b\normal.c", r"c:\a.b\normal"),
            (r"c:\a.b\noext", r"c:\a.b\noext"),
            (".hidden", ".hidden"),
            ("archive.tar.gz", "archive.tar"),
        ] {
            let mut s = original.encode_utf16().collect();
            trim_extension(&mut s, |_| false);
            assert_eq!(String::from_utf16(&s).unwrap(), expected);
        }
        let mut raw = vec![0xd801u16, 46, 97];
        trim_extension(&mut raw, |_| true);
        assert_eq!(raw, [0xd801, 46, 97]);
        trim_extension(&mut raw, |_| false);
        assert_eq!(raw, [0xd801]);
    }

    #[test]
    fn date_and_time_flags_use_locale_and_compare_local_calendar_days() {
        unsafe {
            let day = SYSTEMTIME {
                wYear: 2024,
                wMonth: 3,
                wDay: 1,
                wHour: 14,
                wMinute: 35,
                wSecond: 19,
                ..SYSTEMTIME::default()
            };
            let mut local = FILETIME::default();
            assert_eq!(SystemTimeToFileTime(&day, &mut local), TRUE);
            let mut utc = FILETIME::default();
            assert_eq!(
                crate::kernel32::time::LocalFileTimeToFileTime(&local, &mut utc),
                TRUE
            );
            let pv = [VT_FILETIME as u64, utc.to_u64(), 0];
            let mut buf = [0u16; 256];
            for (flags, style) in [(PDFF_SHORTDATE, 1), (PDFF_LONGDATE, 2)] {
                let n = GetDateFormatW(
                    LOCALE_USER_DEFAULT,
                    style,
                    &day,
                    null(),
                    buf.as_mut_ptr(),
                    256,
                );
                assert!(n > 1);
                assert_eq!(
                    formatted(
                        "System.DateModified",
                        pv.as_ptr().cast(),
                        flags | PDFF_HIDETIME
                    )
                    .unwrap(),
                    strings::from_wide(buf.as_ptr())
                );
            }
            let n = GetTimeFormatW(LOCALE_USER_DEFAULT, 0, &day, null(), buf.as_mut_ptr(), 256);
            assert!(n > 1);
            assert_eq!(
                formatted(
                    "System.DateModified",
                    pv.as_ptr().cast(),
                    PDFF_HIDEDATE | PDFF_LONGTIME
                )
                .unwrap(),
                strings::from_wide(buf.as_ptr())
            );
            assert_eq!(relative_name(local, &day), Some("Today"));
            let delta = 864_000_000_000;
            let yesterday = FILETIME::from_u64(local.to_u64() - delta);
            assert_eq!(relative_name(yesterday, &day), Some("Yesterday"));
            let next_week = FILETIME::from_u64(local.to_u64() + 7 * delta);
            assert_eq!(relative_name(next_week, &day), None);
        }
    }
}
