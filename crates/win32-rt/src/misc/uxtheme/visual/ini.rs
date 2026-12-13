//! Visual-style compiler INI enumeration (UXTHEME.11) and its diagnostic
//! (UXTHEME.48). See Wine 12.0-rc2 dlls/uxtheme/{system.c,uxthemedll.h,
//! uxini.c}, Copyright 2003 Kevin Koltzau, and ReactOS sdk/include/reactos/
//! uxundoc.h and modules/rostests/apitests/uxtheme/GetThemeParseErrorInfo.c,
//! Copyright 2025 Katayama Hirofumi MZ. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! This parses the visual style source format, not the shell's .theme files.
//! Never load code, change the selected theme or open paths named by entries.

use super::*;
use crate::kernel32::{file, threads::CloseHandle};
use std::cell::RefCell;
use std::os::unix::fs::FileExt;

const UNKNOWN_PROPERTY: HRESULT = 0x8007_0648u32 as HRESULT;
const NO_DIAGNOSTIC: HRESULT = 0x8007_0716u32 as HRESULT; // ERROR_RESOURCE_NAME_NOT_FOUND
const INFO_BYTES: usize = 8 + (520 + 260 + 260) * 2 + 4;
const MAX_INI_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
struct ParseError {
    description: String,
    file: String,
    line: String,
    number: i32,
}

thread_local! {
    static LAST_PARSE_ERROR: RefCell<Option<ParseError>> = const { RefCell::new(None) };
}

// Keep the per-thread diagnostic bounded even for a single very long line.
fn unknown(file: &str, line: &str, number: i32, key: &str) -> HRESULT {
    let key: String = key.chars().take(520).collect();
    LAST_PARSE_ERROR.with(|cell| {
        cell.replace(Some(ParseError {
            description: format!("Must be Primitive, enum, or type: {key}"),
            file: file.chars().take(260).collect(),
            line: line.chars().take(260).collect(),
            number,
        }));
    });
    UNKNOWN_PROPERTY
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn GetThemeParseErrorInfo(
    out: *mut u8,
) -> HRESULT {
    let Ok(cb) = buffered::input(out.cast::<u32>()) else {
        return E_POINTER;
    };
    if cb as usize != INFO_BYTES {
        return E_INVALIDARG;
    }
    let Some(error) = LAST_PARSE_ERROR.with(|cell| cell.borrow().clone()) else {
        return NO_DIAGNOSTIC;
    };
    if !guest_io_accessible(out as usize, INFO_BYTES, true)
        || crate::heap::size(out.cast()).is_some_and(|size| size < INFO_BYTES)
    {
        return E_POINTER;
    }
    // PARSE_ERROR_INFO uses three fixed arrays. Windows preserves unused
    // characters past each terminator (including szDescription[MAX_PATH]).
    if buffered::output(out.wrapping_add(4).cast(), 160u32)
        && write_string(out.wrapping_add(8).cast(), 520, &error.description) == S_OK
        && write_string(out.wrapping_add(1048).cast(), 260, &error.file) == S_OK
        && write_string(out.wrapping_add(1568).cast(), 260, &error.line) == S_OK
        && buffered::output(out.wrapping_add(2088).cast(), error.number)
    {
        S_OK
    } else {
        E_POINTER
    }
}

fn decode(bytes: &[u8]) -> Result<String, HRESULT> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(b"[\0") {
        return wide_resource(bytes).ok_or(BAD_FORMAT);
    }
    if let Some(utf8) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        return crate::strings::decode_cp(65001, utf8).map_err(|_| BAD_FORMAT);
    }
    crate::strings::decode_cp(1252, bytes).map_err(|_| BAD_FORMAT)
}

fn read_ini(name: &str) -> Result<String, HRESULT> {
    let handle = file::create_file(name, 0x8000_0000, 3, file::FILE_ATTRIBUTE_NORMAL)
        .map_err(win32_error)?;
    let object = file::get_file(handle);
    // The Arc holds the descriptor through the read. Release it too before
    // making any guest call, including callbacks which reopen this file.
    unsafe { CloseHandle(handle) };
    let object = object
        .filter(|f| f.kind == file::FileKind::Disk)
        .ok_or_else(|| win32_error(err::ERROR_NOT_SUPPORTED))?;
    let f = object.file();
    let meta = f.metadata().map_err(|_| win32_error(30))?;
    if !meta.is_file() {
        return Err(win32_error(err::ERROR_NOT_SUPPORTED));
    }
    if meta.len() > MAX_INI_BYTES {
        return Err(win32_error(223)); // ERROR_FILE_TOO_LARGE
    }
    let mut bytes = vec![0u8; meta.len() as usize];
    f.read_exact_at(&mut bytes, 0)
        .map_err(|_| win32_error(30))?; // ERROR_READ_FAULT
    decode(&bytes)
}

// THEMECALLBACK discriminants as recorded in
// https://gist.github.com/razielanarki/6d707ffdcf49709904feaec8210cb1cf
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    ThemeName = 0,
    ColorScheme = 1,
    SizeName = 2,
    Filename = 6,
    DocProperty = 7,
    MinColorDepth = 9,
    Font = 10,
    MirrorImage = 11,
}

struct Entry<'a> {
    event: Event,
    value: &'a str,
    key: &'a str,
    section: &'a str,
    number: u32,
}

impl Entry<'_> {
    // Wine specifies a six-slot ABI but leaves the event-specific payloads
    // undocumented. Expose decoded strings as value, key and section with
    // the numeric scalar for depth and mirror flags. Give each callback its
    // own writable copies, valid only until it returns.
    unsafe fn notify(self, callback: usize, data: usize) -> bool {
        let mut value = to_wide_z(self.value);
        let mut name = to_wide_z(self.key);
        let mut group = to_wide_z(self.section);
        crate::call_guest8(
            callback,
            self.event as u64,
            value.as_mut_ptr() as u64,
            name.as_mut_ptr() as u64,
            group.as_mut_ptr() as u64,
            self.number as u64,
            data as u64,
            0,
            0,
        ) as BOOL
            != FALSE
    }
}

fn enumerate(file: &str, text: &str, mut visit: impl FnMut(Entry<'_>) -> bool) -> HRESULT {
    LAST_PARSE_ERROR.with(|cell| cell.replace(None));
    let mut group = "";
    let source = text
        .trim_start_matches('\u{feff}')
        .split('\0')
        .next()
        .unwrap_or_default();
    for (i, raw) in source.lines().enumerate() {
        let line = raw.split(';').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return BAD_FORMAT;
            };
            group = name.trim();
            if group.is_empty() {
                return BAD_FORMAT;
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return BAD_FORMAT;
        };
        let key = key.trim();
        let value = value.trim();
        if group.is_empty() || key.is_empty() {
            return BAD_FORMAT;
        }
        let send = |event, item, number| Entry {
            event,
            value: item,
            key,
            section: group,
            number,
        };
        if key.eq_ignore_ascii_case("ThemeName") {
            if !visit(send(Event::ThemeName, value, 0)) {
                return UNKNOWN_PROPERTY;
            }
            continue;
        }
        let Some((id, kind)) = schema::property(&key.to_ascii_uppercase()) else {
            return unknown(file, raw, (i + 1) as i32, key);
        };
        if id == 401 || id == 402 {
            let event = if id == 401 {
                Event::ColorScheme
            } else {
                Event::SizeName
            };
            for name in value.split(',').map(str::trim) {
                if name.is_empty() {
                    return BAD_FORMAT;
                }
                if !visit(send(event, name, 0)) {
                    return UNKNOWN_PROPERTY;
                }
            }
            continue;
        }
        // Simple class drawing properties have no standalone THEMECALLBACK.
        // Validate their values against the same schema as open style data.
        let prop = Property {
            kind,
            raw: value.to_owned(),
        };
        let event = match (id, kind) {
            (601..=608, _) => send(Event::DocProperty, value, 0),
            (1301, _) => match value.parse::<u32>() {
                Ok(depth) => send(Event::MinColorDepth, value, depth),
                Err(_) => return BAD_FORMAT,
            },
            (2209, _) => match prop.number(id) {
                Some(flag) => send(Event::MirrorImage, value, flag as u32),
                None => return BAD_FORMAT,
            },
            (_, Kind::FileName) if !value.is_empty() => send(Event::Filename, value, 0),
            (_, Kind::Font) if prop.font(96).is_some() => send(Event::Font, value, 0),
            (_, Kind::String) => continue,
            (_, Kind::Stream | Kind::DiskStream) if !value.is_empty() => continue,
            (_, Kind::Rect | Kind::Margins) => {
                if prop.coordinates::<4>().is_none() {
                    return BAD_FORMAT;
                }
                continue;
            }
            (_, Kind::Position) => {
                if prop.coordinates::<2>().is_none() {
                    return BAD_FORMAT;
                }
                continue;
            }
            _ if prop.number(id).is_some() => continue,
            _ => return BAD_FORMAT,
        };
        if !visit(event) {
            return UNKNOWN_PROPERTY;
        }
    }
    S_OK
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn ParseThemeIniFile(
    file: LPCWSTR,
    reserved: LPWSTR,
    callback: usize,
    data: usize,
) -> HRESULT {
    // The second pointer is mandatory, even for an empty string. Callers
    // also pass a scratch WCHAR buffer with no initialized string in it.
    if reserved.is_null()
        || !guest_io_accessible(reserved as usize, 2, false)
        || callback <= u16::MAX as usize
        || crate::audit_guest_callable(callback, "ParseThemeIniFile").is_err()
    {
        return E_POINTER;
    }
    let name = match read_string(file, 32768) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let text = match read_ini(&name) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    enumerate(&name, &text, |entry| entry.notify(callback, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_enumerates_style_metadata_and_validates_properties() {
        let ini = "\u{feff}[documentation]\r\nDisplayName = Blue Sky ; tip\r\n\
                   [Globals]\r\nColorSchemes=Blue, Green\r\nSizes=Normal\r\nMinColorDepth=16\r\n\
                   [Button.Pushbutton]\nBgType=ImageFile\nImageFile=box.bmp\n\
                   MirrorImage=True\nFont=Tahoma,8,Bold\n";
        for bytes in [
            ini.as_bytes().to_vec(),
            ini.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ] {
            let mut seen = Vec::new();
            assert_eq!(
                enumerate("demo.ini", &decode(&bytes).unwrap(), |item| {
                    seen.push((item.event, item.value.to_owned(), item.number));
                    true
                }),
                S_OK
            );
            assert_eq!(
                seen,
                [
                    (Event::DocProperty, "Blue Sky".into(), 0),
                    (Event::ColorScheme, "Blue".into(), 0),
                    (Event::ColorScheme, "Green".into(), 0),
                    (Event::SizeName, "Normal".into(), 0),
                    (Event::MinColorDepth, "16".into(), 16),
                    (Event::Filename, "box.bmp".into(), 0),
                    (Event::MirrorImage, "True".into(), 1),
                    (Event::Font, "Tahoma,8,Bold".into(), 0),
                ]
            );
        }
        assert_eq!(decode(b"Euro \x80").unwrap(), "Euro \u{20ac}");
        assert_eq!(decode(b"\xff\xfe\x00"), Err(BAD_FORMAT));
        assert_eq!(enumerate("x", "; comment\n", |_| unreachable!()), S_OK);
        for bad in [
            "Field=1",
            "[]",
            "[Button",
            "[Button]\nBgType=Missing",
            "[Button]\nMirrorImage=5",
            "[Button]\nTextColor=300 20 0",
        ] {
            assert_eq!(enumerate("x", bad, |_| unreachable!()), BAD_FORMAT);
        }
    }

    #[test]
    fn cancellation_propagates_all_six_callback_slots_without_reusing_guest_strings() {
        unsafe extern "win64" fn stop(
            event: u64,
            value: u64,
            key: u64,
            group: u64,
            number: u64,
            param: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let valid = event == Event::MinColorDepth as u64
                && read_string(value as LPCWSTR, 32).as_deref() == Ok("16")
                && read_string(key as LPCWSTR, 32).as_deref() == Ok("MinColorDepth")
                && read_string(group as LPCWSTR, 32).as_deref() == Ok("Globals")
                && number == 16;
            (param as *mut bool).write_unaligned(valid);
            (value as LPWSTR).write_unaligned(0);
            0
        }
        let mut called = false;
        let mut count = 0;
        let cb = stop as *const () as usize;
        unsafe {
            let mut empty = 0u16;
            assert_eq!(
                ParseThemeIniFile(std::ptr::null(), &mut empty, cb, 0),
                E_POINTER
            );
            assert_eq!(ParseThemeIniFile(&empty, null_mut(), cb, 0), E_POINTER);
            assert_eq!(ParseThemeIniFile(&empty, &mut empty, 0, 0), E_POINTER);
            assert_eq!(
                enumerate(
                    "x",
                    "[Globals]\nMinColorDepth=16\nMinColorDepth=24",
                    |item| {
                        count += 1;
                        item.notify(cb, std::ptr::addr_of_mut!(called) as usize)
                    }
                ),
                UNKNOWN_PROPERTY
            );
        }
        assert!(called);
        assert_eq!(count, 1);
    }

    #[test]
    fn diagnostics_have_windows_offsets_and_thread_lifetime() {
        assert_eq!(INFO_BYTES, 2092);
        for (slot, name, ptr) in [
            (11, "ParseThemeIniFile", ParseThemeIniFile as *const ()),
            (
                48,
                "GetThemeParseErrorInfo",
                GetThemeParseErrorInfo as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("uxtheme.dll", slot), Some(ptr));
            assert_eq!(crate::lookup("uxtheme.dll", name), None);
        }
        let mut bytes = [0x40u8; INFO_BYTES + 2];
        let out = bytes.as_mut_ptr().wrapping_add(1);
        unsafe {
            assert_eq!(GetThemeParseErrorInfo(null_mut()), E_POINTER);
            assert_eq!(GetThemeParseErrorInfo(out), E_INVALIDARG);
            assert!(bytes.iter().all(|v| *v == 0x40));
            out.cast::<u32>().write_unaligned(INFO_BYTES as u32);
            LAST_PARSE_ERROR.with(|cell| cell.replace(None));
            let old = bytes;
            assert_eq!(GetThemeParseErrorInfo(out), NO_DIAGNOSTIC);
            assert_eq!(old, bytes);
            assert_eq!(
                enumerate(
                    "invalid.ini",
                    "[InvalidKey]\nInvalidValueName=InvalidValue\n",
                    |_| false
                ),
                UNKNOWN_PROPERTY
            );
            assert!(
                std::thread::spawn(|| LAST_PARSE_ERROR.with(|cell| cell.borrow().is_none()))
                    .join()
                    .unwrap()
            );
            assert_eq!(GetThemeParseErrorInfo(out), S_OK);
            assert_eq!(out.add(4).cast::<u32>().read_unaligned(), 160);
            assert!(read_string(out.add(8).cast(), 520)
                .unwrap()
                .contains("InvalidValueName"));
            assert_eq!(out.add(8 + 520).cast::<u16>().read_unaligned(), 0x4040);
            assert_eq!(
                read_string(out.add(1048).cast(), 260).as_deref(),
                Ok("invalid.ini")
            );
            assert_eq!(
                read_string(out.add(1568).cast(), 260).as_deref(),
                Ok("InvalidValueName=InvalidValue")
            );
            assert_eq!(out.add(2088).cast::<u32>().read_unaligned(), 2);
            assert_eq!((bytes[0], bytes[INFO_BYTES + 1]), (0x40, 0x40));
        }
    }
}
