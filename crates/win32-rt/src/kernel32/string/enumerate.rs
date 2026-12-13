//! NLS enumeration contracts adapted from Wine 12.0-rc2 dlls/kernel32/locale.c,
//! dlls/kernelbase/locale.c and tools/make_unicode. Copyright 1995 Martin von
//! Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths,
//! 2005 Dmitry Timoshkov, 2000, 2002, 2019 Alexandre Julliard for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::locale_data::LANGUAGE_GROUPS;
use super::*;

const MUI_LANGUAGE_ID: u32 = 4;
const MUI_LANGUAGE_NAME: u32 = 8;

fn invalid(error: u32) -> BOOL {
    set_err(error);
    FALSE
}

// Each callback receives a private writable buffer. The guest can change it
// or reenter NLS without borrowing any part of an enumeration or ICU handle.
enum Text {
    Ansi(Vec<u8>),
    Wide(Vec<u16>),
}

impl Text {
    fn new(s: &str, wide: bool) -> Self {
        if wide {
            Self::Wide(to_wide_z(s))
        } else {
            let mut bytes = s.as_bytes().to_vec();
            bytes.push(0);
            Self::Ansi(bytes)
        }
    }

    unsafe fn local(s: &str, code_page: Option<u32>) -> Result<Self, u32> {
        match code_page {
            Some(cp) => {
                let (mut bytes, _) = wide_to_mb(cp, 0, &to_wide(s), None)?;
                bytes.push(0);
                Ok(Self::Ansi(bytes))
            }
            None => Ok(Self::Wide(to_wide_z(s))),
        }
    }

    fn ptr(&mut self) -> u64 {
        match self {
            Self::Ansi(bytes) => bytes.as_mut_ptr() as u64,
            Self::Wide(units) => units.as_mut_ptr() as u64,
        }
    }
}

// Legacy A/W callbacks receive eight hexadecimal digits and specific LCIDs
// only. Ex callbacks receive locale names, including the invariant locale,
// and an OR-filtered set of flags (not a required/all-bits mask).
pub(super) unsafe fn locales(callback: usize, wanted: u32, wide: bool, param: Option<isize>) -> BOOL {
    const WINDOWS: u32 = 1;
    const ALTERNATE: u32 = 4;
    const NEUTRAL: u32 = 0x10;
    const SPECIFIC: u32 = 0x20;
    if callback == 0 {
        return invalid(err::ERROR_INVALID_PARAMETER);
    }
    let mut seen = std::collections::HashSet::new();
    let mut dispatch = |tag: &str, lcid: u32, flags: u32| {
        let (name, bits, arg) = if let Some(param) = param {
            if wanted != 0 && flags & wanted == 0 {
                return true;
            }
            (tag.to_owned(), flags as u64, param as u64)
        } else {
            let filter = if wanted == 0 { 2 } else { wanted };
            let mask = if lcid & 0xf0000 == 0 { 3 } else { ALTERNATE };
            if filter & mask == 0
                || flags & NEUTRAL != 0
                || matches!(lcid, 0 | LOCALE_INVARIANT | 0x1000)
                || locale_data::specific_lcid(lcid) != lcid
            {
                return true;
            }
            (format!("{lcid:08x}"), 0, 0)
        };
        if !seen.insert(name.clone()) {
            return true;
        }
        let mut text = Text::new(&name, wide);
        crate::call_guest8(callback, text.ptr(), bits, arg, 0, 0, 0, 0, 0) as BOOL != FALSE
    };
    if !dispatch("", LOCALE_INVARIANT, WINDOWS | SPECIFIC) {
        return TRUE;
    }
    for entry in locale_names::entries() {
        let flags = WINDOWS | if entry.specific { SPECIFIC } else { NEUTRAL };
        if !dispatch(&entry.name, entry.id, flags) {
            return TRUE;
        }
    }
    for &(lcid, tag, _) in locale_names::alternate_sorts() {
        if !dispatch(tag, lcid, ALTERNATE) {
            break;
        }
    }
    TRUE
}

pub(super) unsafe fn code_pages(callback: usize, flags: u32, wide: bool) -> BOOL {
    if callback == 0 {
        return invalid(err::ERROR_INVALID_PARAMETER);
    }
    // All converters known to this runtime are local. There is no separate
    // optional download list for CP_SUPPORTED.
    if !matches!(flags, 0..=2) {
        return invalid(err::ERROR_INVALID_FLAGS);
    }
    for &cp in CODE_PAGES {
        if !codepages::installed(cp) {
            continue;
        }
        let mut name = Text::new(&cp.to_string(), wide);
        if crate::call_guest8(callback, name.ptr(), 0, 0, 0, 0, 0, 0, 0) as BOOL == FALSE {
            break;
        }
    }
    TRUE
}

pub(super) unsafe fn language_groups(callback: usize, flags: u32, param: isize, wide: bool) -> BOOL {
    if callback == 0 {
        return invalid(err::ERROR_INVALID_PARAMETER);
    }
    let flags = match flags {
        0 | 1 => 1, // LGRPID_INSTALLED
        2 => 2,     // LGRPID_SUPPORTED
        _ => return invalid(err::ERROR_INVALID_FLAGS),
    };
    for (index, (name, _)) in LANGUAGE_GROUPS.iter().enumerate() {
        let group = (index + 1) as u64;
        let mut number = Text::new(&format!("{group:x}"), wide);
        let mut description = Text::new(name, wide);
        let keep_going = crate::call_guest8(callback, group, number.ptr(), description.ptr(), flags, param as u64, 0, 0, 0);
        if keep_going as BOOL == FALSE {
            break;
        }
    }
    TRUE
}

pub(super) unsafe fn group_locales(callback: usize, group: u32, flags: u32, param: isize, wide: bool) -> BOOL {
    if callback == 0 || group == 0 || group as usize > LANGUAGE_GROUPS.len() {
        return invalid(err::ERROR_INVALID_PARAMETER);
    }
    if flags != 0 {
        // reserved
        return invalid(err::ERROR_INVALID_FLAGS);
    }
    for &lcid in LANGUAGE_GROUPS[(group - 1) as usize].1 {
        let mut name = Text::new(&format!("{lcid:08x}"), wide);
        let keep_going = crate::call_guest8(callback, group as u64, lcid as u64, name.ptr(), param as u64, 0, 0, 0, 0);
        if keep_going as BOOL == FALSE {
            break;
        }
    }
    TRUE
}

pub(super) unsafe fn ui_languages(callback: usize, flags: u32, param: isize, wide: bool) -> BOOL {
    if callback == 0 {
        return invalid(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !(MUI_LANGUAGE_ID | MUI_LANGUAGE_NAME) != 0 {
        return invalid(err::ERROR_INVALID_FLAGS);
    }
    let names = flags & MUI_LANGUAGE_NAME != 0;
    for entry in locale_names::entries().filter(|row| row.specific) {
        let mut text = if names {
            Text::new(&entry.name, wide)
        } else {
            if entry.id == 0x1000 {
                continue;
            }
            Text::new(&format!("{:04x}", entry.id), wide)
        };
        if crate::call_guest8(callback, text.ptr(), param as u64, 0, 0, 0, 0, 0, 0) as BOOL == FALSE {
            break;
        }
    }
    TRUE
}

// MUI file discovery uses the same ordered set as EnumUILanguages.
pub(crate) fn installed_ui_languages() -> Vec<String> {
    locale_names::entries()
        .filter(|row| row.specific)
        .map(|row| row.name.clone())
        .collect()
}

// Follow Wine's Gregorian format sources. Start with the same value a caller
// gets from GetLocaleInfo, then ask ICU for the locale's alternate pattern.
// No ICU object is kept alive across a guest callback.
unsafe fn patterns(loc: &ResolvedLocale, field: u32) -> Option<Vec<String>> {
    let first = locale_info_for(loc, field)?;
    let mut result = vec![first];
    if loc.invariant {
        let others: &[&str] = match field {
            0x1f => &["yyyy-MM-dd"],
            0x79 => &["hh:mm tt", "H:mm", "h:mm tt"],
            _ => &[],
        };
        result.extend(others.iter().map(|s| (*s).to_owned()));
        return Some(result);
    }
    let skeleton = match field {
        0x1f => "yMMMd",
        0x20 => "yMMMMd",
        0x1003 => "Hms",
        0x79 => "Hm",
        _ => return Some(result),
    };
    if let Some(pattern) = best_calendar_pattern(&icu::c_str(&gregorian_icu_id(&loc.icu_id)), skeleton) {
        if !pattern.is_empty() && pattern != result[0] {
            result.push(pattern);
        }
    }
    Some(result)
}

// These represent the callback signatures in winnls.h. The LPARAM is
// pointer sized even where an older Wine .spec describes it as "long".
#[derive(Clone, Copy)]
pub(super) enum Format {
    Date,
    DateEx,
    DateExEx(isize),
    Time,
    TimeEx(isize),
}

pub(super) unsafe fn formats(callback: usize, loc: Option<ResolvedLocale>, flags: u32, wide: bool, format: Format) -> BOOL {
    if !wide && matches!(format, Format::Time) && flags & !LOCALE_USE_CP_ACP != 0 {
        return invalid(err::ERROR_INVALID_FLAGS);
    }
    let Some(loc) = loc.filter(|_| callback != 0) else {
        return invalid(err::ERROR_INVALID_PARAMETER);
    };
    let field = match (format, flags & !LOCALE_USE_CP_ACP) {
        (Format::Time | Format::TimeEx(_), 0) => 0x1003,
        (Format::Time | Format::TimeEx(_), TIME_NOSECONDS) => 0x79,
        (Format::Time | Format::TimeEx(_), _) => return invalid(err::ERROR_INVALID_PARAMETER),
        (_, 0 | 1) => 0x1f,
        (_, DATE_LONGDATE) => 0x20,
        (_, DATE_YEARMONTH) => 0x1006,
        _ => return invalid(err::ERROR_INVALID_PARAMETER),
    };
    let Some(values) = patterns(&loc, field) else {
        return invalid(err::ERROR_INVALID_FLAGS);
    };
    let cp = (!wide).then(|| locale_ansi_code_page(&loc, flags));
    let (arg2, arg3) = match format {
        Format::Date | Format::Time => (0, 0),
        Format::DateEx => (1, 0),
        Format::DateExEx(param) => (1, param as u64),
        Format::TimeEx(param) => (param as u64, 0),
    };
    for pattern in values {
        let mut text = match Text::local(&pattern, cp) {
            Ok(text) => text,
            Err(e) => return invalid(e),
        };
        if crate::call_guest8(callback, text.ptr(), arg2, arg3, 0, 0, 0, 0, 0) as BOOL == FALSE {
            break;
        }
    }
    TRUE
}

#[derive(Clone, Copy)]
pub(super) enum Calendar {
    Basic,
    Ex,
    ExEx(isize),
}

pub(super) unsafe fn calendars(
    callback: usize,
    loc: Option<ResolvedLocale>,
    id: u32,
    ty: u32,
    wide: bool,
    kind: Calendar,
) -> BOOL {
    let Some(loc) = loc.filter(|_| callback != 0) else {
        return invalid(err::ERROR_INVALID_PARAMETER);
    };
    // The runtime exposes Gregorian as the locale's installed calendar.
    // Explicit CAL_GREGORIAN_US requests use the same path as GetCalendarInfoW.
    let id = if id == u32::MAX { 1 } else { id };
    let name = to_wide_z(&loc.bcp47);
    let mut buffer = [0u16; 256];
    let len = GetCalendarInfoEx(
        name.as_ptr(),
        id,
        std::ptr::null(),
        ty & !CAL_RETURN_NUMBER,
        buffer.as_mut_ptr(),
        buffer.len() as i32,
        std::ptr::null_mut(),
    );
    if len == 0 {
        return FALSE;
    }
    let cp = (!wide).then(|| locale_ansi_code_page(&loc, ty));
    let mut text = match Text::local(&String::from_utf16_lossy(&buffer[..len as usize - 1]), cp) {
        Ok(text) => text,
        Err(e) => return invalid(e),
    };
    let arg2 = if matches!(kind, Calendar::Basic) { 0 } else { id as u64 };
    let arg4 = if let Calendar::ExEx(param) = kind { param as u64 } else { 0 };
    // The third argument to CALINFO_ENUMPROCEXEX is reserved and must be NULL.
    crate::call_guest8(callback, text.ptr(), arg2, 0, arg4, 0, 0, 0, 0);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PARAM: isize = 0x1234_5678_9876_5432;
    const STOP: u64 = 0xcccc_dddd_0000_0000;

    #[derive(Debug, PartialEq)]
    struct Item(String, u64, u64, u64);

    thread_local! {
        static ITEMS: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
    }

    fn take() -> Vec<Item> {
        ITEMS.with(|items| std::mem::take(&mut *items.borrow_mut()))
    }

    unsafe extern "win64" fn capture_wide(text: u64, b: u64, c: u64, d: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let text = from_wide(text as LPCWSTR);
        ITEMS.with(|items| items.borrow_mut().push(Item(text, b, c, d)));
        STOP
    }

    unsafe extern "win64" fn capture_ansi(text: u64, b: u64, c: u64, d: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
        let text = from_ansi(text as LPCSTR);
        ITEMS.with(|items| items.borrow_mut().push(Item(text, b, c, d)));
        STOP
    }

    #[test]
    fn nls_enumeration_exports_and_neutral_lcids() {
        macro_rules! registered {
            ($($name:ident),+ $(,)?) => {
                $(assert_eq!(crate::lookup("kernel32.dll", stringify!($name)), Some($name as *const ()), stringify!($name));)+
            }
        }
        registered!(
            ConvertDefaultLocale,
            GetCPInfoExA,
            GetCalendarInfoA,
            EnumCalendarInfoA,
            EnumCalendarInfoW,
            EnumCalendarInfoExA,
            EnumCalendarInfoExW,
            EnumCalendarInfoExEx,
            EnumDateFormatsA,
            EnumDateFormatsW,
            EnumDateFormatsExA,
            EnumDateFormatsExW,
            EnumDateFormatsExEx,
            EnumTimeFormatsA,
            EnumTimeFormatsW,
            EnumTimeFormatsEx,
            EnumUILanguagesA,
            EnumUILanguagesW,
            EnumSystemCodePagesA,
            EnumSystemCodePagesW,
            EnumLanguageGroupLocalesA,
            EnumLanguageGroupLocalesW,
            EnumSystemLanguageGroupsA,
            EnumSystemLanguageGroupsW,
            IsValidLanguageGroup,
        );
        unsafe {
            for id in [0, 0x400, 0x800, 0xc00, 0x1000, 0x1400] {
                assert_eq!(ConvertDefaultLocale(id), LCID_EN_US);
            }
            for (id, resolved) in [
                (0x09, 0x409),
                (0x11, 0x411),
                (4, 0x804),
                (10, 0xc0a),
                (0x7c04, 0xc04),
                (0x7c1a, 0x241a),
                (0x7f, 0x7f),
                (0x10411, 0x10411),
                (0x10009, 0x10009),
                (u32::MAX, u32::MAX),
            ] {
                assert_eq!(ConvertDefaultLocale(id), resolved, "{id:#x}");
            }
        }
    }

    #[test]
    fn locale_filters_include_callback_flags_and_reserved_validation() {
        unsafe extern "win64" fn capture(tag: LPWSTR, flags: u32, param: isize) -> BOOL {
            ITEMS.with(|items| items.borrow_mut().push(Item(from_wide(tag), flags as u64, param as u64, 0)));
            FALSE
        }
        unsafe extern "win64" fn legacy(tag: LPSTR) -> BOOL {
            ITEMS.with(|items| items.borrow_mut().push(Item(from_ansi(tag), 0, 0, 0)));
            FALSE
        }
        take();
        unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(EnumSystemLocalesEx(None, 0, PARAM, null), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumSystemLocalesEx(Some(capture), 0, PARAM, 1usize as *mut c_void), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumSystemLocalesEx(Some(capture), 2, PARAM, null), TRUE);
            assert!(take().is_empty());
            assert_eq!(EnumSystemLocalesEx(Some(capture), 0x10, PARAM, null), TRUE);
            let neutral = take();
            assert_eq!(neutral.len(), 1);
            assert_eq!((neutral[0].1, neutral[0].2), (0x11, PARAM as u64));
            assert!(!neutral[0].0.is_empty());
            assert_eq!(EnumSystemLocalesEx(Some(capture), 0x20, PARAM, null), TRUE);
            assert_eq!(take(), [Item(String::new(), 0x21, PARAM as u64, 0)]);
            assert_eq!(EnumSystemLocalesEx(Some(capture), 4, PARAM, null), TRUE);
            assert_eq!(take(), [Item("de-DE_phoneb".into(), 4, PARAM as u64, 0)]);
            assert_eq!(EnumSystemLocalesA(Some(legacy), 4), TRUE);
            assert_eq!(take(), [Item("00010407".into(), 0, 0, 0)]);
            assert_eq!(LocaleNameToLCID(to_wide_z("de-DE_phoneb").as_ptr(), 0), 0x10407);
            let mut out = [0; 30];
            assert_eq!(LCIDToLocaleName(0x10407, out.as_mut_ptr(), 30, 0), 13);
            assert_eq!(from_wide(out.as_ptr()), "de-DE_phoneb");
        }
    }

    #[test]
    fn mui_and_ui_language_enumeration_share_all_specific_tags_in_order() {
        unsafe extern "win64" fn collect(tag: LPCWSTR, _: isize) -> BOOL {
            ITEMS.with(|items| items.borrow_mut().push(Item(from_wide(tag), 0, 0, 0)));
            TRUE
        }
        take();
        unsafe {
            assert_eq!(EnumUILanguagesW(collect as *const () as usize, MUI_LANGUAGE_NAME, 0), TRUE);
        }
        let reported: Vec<_> = take().into_iter().map(|item| item.0).collect();
        assert_eq!(reported, super::super::installed_ui_languages());
        assert!(reported.iter().any(|tag| tag == "en-US"));
        assert!(!reported.iter().any(|tag| tag == "en" || tag.is_empty()));
    }

    #[test]
    fn code_pages_ui_languages_and_ansi_cpinfo() {
        let wide = capture_wide as *const () as usize;
        let ansi = capture_ansi as *const () as usize;
        take();
        unsafe {
            assert_eq!(EnumSystemCodePagesA(ansi, 1), TRUE);
            let first = take();
            assert_eq!(first, [Item("37".into(), 0, 0, 0)]);
            assert_eq!(EnumSystemCodePagesW(wide, 2), TRUE);
            assert_eq!(take(), first);
            assert_eq!(EnumSystemCodePagesW(0, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumSystemCodePagesA(ansi, 0xdead), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            let mut raw = [0xab; 286];
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(GetCPInfoExA(932, 0, p), TRUE);
            assert_eq!(p.cast::<u32>().read_unaligned(), 2);
            assert_eq!(&raw[7..11], &[0x81, 0x9f, 0xe0, 0xfc]);
            assert_eq!(p.add(20).cast::<u32>().read_unaligned(), 932);
            assert!(from_ansi(p.add(24)).contains("Japanese"));
            assert_eq!(GetCPInfoExA(CP_ACP, 0, p), TRUE);
            assert_eq!(p.add(18).cast::<u16>().read_unaligned(), 0xfffd);
            assert_eq!(p.add(20).cast::<u32>().read_unaligned(), ACP);
            assert_eq!(from_ansi(p.add(24)), "65001 (UTF-8)");
            assert_eq!((raw[0], raw[285]), (0xab, 0xab));
            let before = raw;
            assert_eq!(GetCPInfoExA(u32::MAX, 0, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(raw, before);
            assert_eq!(GetCPInfoExA(932, 0, std::ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(EnumUILanguagesA(ansi, 0, PARAM), TRUE);
            let ids = take();
            assert_eq!(ids.len(), 1);
            assert_eq!(ids[0].0.len(), 4);
            assert!(u16::from_str_radix(&ids[0].0, 16).is_ok());
            assert_eq!(ids[0].1, PARAM as u64);
            assert_eq!(EnumUILanguagesW(wide, MUI_LANGUAGE_NAME, PARAM), TRUE);
            let names = take();
            assert_eq!(names.len(), 1);
            assert!(names[0].0.contains('-'));
            assert_eq!(names[0].1, PARAM as u64);
            assert_eq!(EnumUILanguagesW(0, 0x8000, PARAM), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumUILanguagesW(wide, 0x8000, PARAM), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert!(take().is_empty());
        }
    }

    #[test]
    fn date_time_and_calendar_callback_arguments_and_errors() {
        let wide = capture_wide as *const () as usize;
        let ansi = capture_ansi as *const () as usize;
        let inv = [0u16];
        take();
        unsafe {
            assert_eq!(EnumDateFormatsA(ansi, LOCALE_INVARIANT, 1), TRUE);
            assert_eq!(take(), [Item("MM/dd/yyyy".into(), 0, 0, 0)]);
            assert_eq!(EnumDateFormatsExA(ansi, LOCALE_INVARIANT, DATE_LONGDATE), TRUE);
            assert_eq!(take(), [Item("dddd, dd MMMM yyyy".into(), 1, 0, 0)]);
            assert_eq!(EnumDateFormatsExEx(wide, inv.as_ptr(), 0, PARAM), TRUE);
            assert_eq!(take(), [Item("MM/dd/yyyy".into(), 1, PARAM as u64, 0)]);
            assert_eq!(EnumTimeFormatsEx(wide, inv.as_ptr(), TIME_NOSECONDS, PARAM), TRUE);
            assert_eq!(take(), [Item("HH:mm".into(), PARAM as u64, 0, 0)]);
            assert_eq!(EnumCalendarInfoExA(ansi, 0x409, u32::MAX, CAL_RETURN_NUMBER | 1), TRUE);
            assert_eq!(take(), [Item("1".into(), 1, 0, 0)]);
            assert_eq!(
                EnumCalendarInfoExEx(wide, inv.as_ptr(), 1, std::ptr::null(), 0x15, PARAM),
                TRUE
            );
            assert_eq!(take(), [Item("January".into(), 1, 0, PARAM as u64)]);
            assert_eq!(EnumDateFormatsW(wide, 0x409, 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumTimeFormatsA(0, 0x409, TIME_NOSECONDS), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(EnumCalendarInfoW(wide, 0x409, 24, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(take().is_empty());
        }
    }

    #[test]
    fn calendar_ansi_numbers_sizes_and_wide_odd_outputs() {
        let mut raw = [0xabu8; 20];
        unsafe {
            let dst = raw.as_mut_ptr().add(1);
            let num = dst.cast::<u32>();
            let ty = CAL_RETURN_NUMBER | 0x30;
            assert_eq!(GetCalendarInfoA(0x409, 1, ty, std::ptr::null_mut(), 0, num), 4);
            assert_eq!(num.read_unaligned(), 2049);
            assert_eq!(GetCalendarInfoA(0x409, 1, ty, dst, 4, num), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetCalendarInfoW(0x409, 1, CAL_RETURN_NUMBER | 0x15, std::ptr::null_mut(), 0, num),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(num.read_unaligned(), 2049);
            let null = std::ptr::null_mut();
            assert_eq!(GetCalendarInfoA(LOCALE_INVARIANT, 1, 0x15, std::ptr::null_mut(), 0, null), 8);
            assert_eq!(GetCalendarInfoA(LOCALE_INVARIANT, 1, 0x15, dst, 7, null), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(GetCalendarInfoA(LOCALE_INVARIANT, 1, 0x15, dst, 8, null), 8);
            assert_eq!(&raw[1..9], b"January\0");
            assert_eq!(GetCalendarInfoW(LOCALE_INVARIANT, 1, 0x15, dst.cast(), 8, null), 8);
            assert_eq!(from_wide(dst.cast()), "January");
            assert_eq!((raw[0], raw[17]), (0xab, 0xab));
        }
    }

    #[test]
    fn language_group_callbacks_expose_real_lcids_and_allow_reentry() {
        unsafe extern "win64" fn locale(
            group: u64,
            lcid: u64,
            name: u64,
            param: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let name = from_ansi(name as LPCSTR);
            ITEMS.with(|items| items.borrow_mut().push(Item(name, group, lcid, param)));
            STOP
        }
        unsafe extern "win64" fn group(
            group: u64,
            name: u64,
            description: u64,
            flags: u64,
            param: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let name = from_wide(name as LPCWSTR);
            let description = from_wide(description as LPCWSTR);
            ITEMS.with(|items| {
                items
                    .borrow_mut()
                    .push(Item(format!("{name} {description}"), group, flags, param))
            });
            EnumLanguageGroupLocalesA(locale as *const () as usize, group as u32, 0, param as isize);
            STOP
        }
        take();
        unsafe {
            let cb = group as *const () as usize;
            assert_eq!(EnumSystemLanguageGroupsW(cb, 0, PARAM), TRUE);
            assert_eq!(
                take(),
                [
                    Item("1 Western Europe and United States".into(), 1, 1, PARAM as u64),
                    Item("00000403".into(), 1, 0x0403, PARAM as u64),
                ]
            );
            assert_eq!(IsValidLanguageGroup(17, 2), TRUE);
            assert_eq!(IsValidLanguageGroup(18, 1), FALSE);
            assert_eq!(EnumSystemLanguageGroupsW(cb, 3, PARAM), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(EnumLanguageGroupLocalesA(locale as *const () as usize, 0, 0, PARAM), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(take().is_empty());
        }
    }
}
