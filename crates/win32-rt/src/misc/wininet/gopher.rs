//! Offline Gopher locator creation and inspection. The WinINet API treats
//! locators as opaque. We implement individual ASCII RFC 1436 DirEntity
//! records with an optional Gopher+ marker, without any transport, lookup
//! or assumption that arbitrary private locator formats are equivalent.
//!
//! ABI and constants from Wine 12.0-rc2 dlls/wininet/{wininet.spec,gopher.c}
//! and include/wininet.h, Copyright 2000 Ulrich Czekalla and 2003 Kirill
//! Smelkov, LGPL-2.1-or-later. Wine's Gopher handlers are stubs.
//! Microsoft Learn GopherCreateLocator and GopherGetLocatorType describe
//! the arguments. The record grammar and type codes follow RFC 1436 §3.8
//! and Appendix, plus the University of Minnesota Gopher+ protocol (July
//! 1993) §§2.2, 2.8 and 2.9. The WinInet.h MAX_GOPHER_LOCATOR_LENGTH expression
//! includes space for the optional tab and marker and the final CRLF.
//! https://www.rfc-editor.org/rfc/rfc1436.txt
//! https://archives.somnolescent.net/web/gopherinfo/documentation/gopherplus.html

use super::fail;
use crate::strings;
use crate::types::{err, BOOL, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};

const MAX_DISPLAY: usize = 128;
const MAX_SELECTOR: usize = 256;
const MAX_HOST: usize = 256;
const MAX_LOCATOR: usize = 1 + MAX_DISPLAY + 1 + MAX_SELECTOR + 1 + MAX_HOST + 1 + 5 + 2 + 2;
const INVALID_LOCATOR: u32 = 12134;
const INCORRECT_TYPE: u32 = 12135;
const UNKNOWN_LOCATOR: u32 = 12138;

// Index is the bit position of the corresponding GOPHER_TYPE_* value.
// A leading '+' denotes a redundant item. It is independent of the optional
// trailing '+' that denotes the Gopher+ protocol.
// Gopher+ §2.9 defines ':', ';' and '<' for bitmap, movie and
// sound respectively. These identify media types only. No +VIEWS
// attribute or file format can be inferred from a locator.
const TYPES: &[u8] = b"0123456789+TgI:;<";
const DIRECTORY: u32 = 2;
const ASK: u32 = 0x4000_0000;
const PLUS: u32 = 0x8000_0000;
const INTERACTIVE: u32 = PLUS | ASK;

unsafe fn ascii(text: *const u8, wide: bool, max: usize) -> Result<String, u32> {
    let value = if wide {
        String::from_utf16(&strings::read_wide_units_z(text.cast(), max + 1))
            .map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?
    } else {
        String::from_utf8(strings::read_ansi_bytes_z(text, max + 1))
            .map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?
    };
    if !value.is_ascii() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if value.len() > max {
        return Err(INVALID_LOCATOR);
    }
    Ok(value)
}

fn valid_fields(display: &str, selector: &str, host: &str) -> bool {
    display.len() <= MAX_DISPLAY
        && selector.len() <= MAX_SELECTOR
        && !display.contains(['\r', '\n', '\t'])
        && !selector.contains(['\r', '\n', '\t'])
        && host.len() <= MAX_HOST
        && host
            .strip_suffix('.')
            .unwrap_or(host)
            .split('.')
            .all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
}

fn record(host: &str, port: u16, display: &str, selector: &str, kind: u32) -> Result<String, u32> {
    if !valid_fields(display, selector, host) {
        return Err(INVALID_LOCATOR);
    }
    let port = if port == 0 { 70 } else { port };
    let base = if kind == 0 {
        DIRECTORY
    } else {
        kind & !INTERACTIVE
    };
    if !base.is_power_of_two() {
        return Err(INCORRECT_TYPE);
    }
    let marker = char::from(
        *TYPES
            .get(base.trailing_zeros() as usize)
            .ok_or(err::ERROR_NOT_SUPPORTED)?,
    );
    let suffix = match kind & INTERACTIVE {
        0 => "",
        PLUS => "\t+",
        INTERACTIVE => "\t?",
        _ => return Err(INCORRECT_TYPE),
    };
    Ok(format!(
        "{marker}{display}\t{selector}\t{host}\t{port}{suffix}\r\n"
    ))
}

pub(in crate::misc) fn parse(record: &str) -> Result<u32, u32> {
    let mut fields = record
        .strip_suffix("\r\n")
        .ok_or(INVALID_LOCATOR)?
        .split('\t');
    let first = fields.next().ok_or(INVALID_LOCATOR)?;
    let marker = first.as_bytes().first().ok_or(INVALID_LOCATOR)?;
    let index = TYPES
        .iter()
        .position(|t| t == marker)
        .ok_or(UNKNOWN_LOCATOR)?;
    let selector = fields.next().ok_or(INVALID_LOCATOR)?;
    let host = fields.next().ok_or(INVALID_LOCATOR)?;
    let port = fields.next().ok_or(INVALID_LOCATOR)?;
    if !valid_fields(&first[1..], selector, host)
        || port.len() > 5
        || !port.bytes().all(|b| b.is_ascii_digit())
        || port.parse::<u16>().is_err()
    {
        return Err(INVALID_LOCATOR);
    }
    let attributes = match fields.next() {
        None => 0,
        Some("+") => PLUS,
        Some("?") => INTERACTIVE,
        Some(_) => return Err(err::ERROR_NOT_SUPPORTED),
    };
    if fields.next().is_some() {
        return Err(INVALID_LOCATOR);
    }
    Ok((1 << index) | attributes)
}

unsafe fn create(
    host: *const u8,
    port: u16,
    display: *const u8,
    selector: *const u8,
    kind: u32,
    output: *mut u8,
    length: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if host.is_null() || length.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // A null display requests the default directory. Do not silently
    // turn a conflicting document or selector request into a root item.
    let name = ascii(host, wide, MAX_HOST)?;
    let selection = ascii(selector, wide, MAX_SELECTOR)?;
    if display.is_null() && (!selection.is_empty() || !matches!(kind & !INTERACTIVE, 0 | DIRECTORY))
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let display = ascii(display, wide, MAX_DISPLAY)?;
    let value = record(&name, port, &display, &selection, kind)?;
    let required = value.len() as u32 + 1;
    if output.is_null() {
        length.write_unaligned(required);
        return Ok(());
    }
    let capacity = length.read_unaligned();
    if capacity < required {
        length.write_unaligned(required);
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if wide {
        strings::write_wide_buf(&value, output.cast(), capacity as usize);
    } else {
        strings::write_ansi_buf(&value, output, capacity as usize);
    }
    length.write_unaligned(required - 1);
    Ok(())
}

pub unsafe extern "win64" fn GopherCreateLocatorA(
    host: LPCSTR,
    port: u16,
    display: LPCSTR,
    selector: LPCSTR,
    kind: u32,
    output: LPSTR,
    length: *mut u32,
) -> BOOL {
    create(host, port, display, selector, kind, output, length, false).map_or_else(fail, |()| TRUE)
}

pub unsafe extern "win64" fn GopherCreateLocatorW(
    host: LPCWSTR,
    port: u16,
    display: LPCWSTR,
    selector: LPCWSTR,
    kind: u32,
    output: LPWSTR,
    length: *mut u32,
) -> BOOL {
    create(
        host.cast(),
        port,
        display.cast(),
        selector.cast(),
        kind,
        output.cast(),
        length,
        true,
    )
    .map_or_else(fail, |()| TRUE)
}

unsafe fn get_type(locator: *const u8, kind: *mut u32, wide: bool) -> BOOL {
    if locator.is_null() || kind.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match ascii(locator, wide, MAX_LOCATOR).and_then(|value| parse(&value)) {
        Ok(value) => {
            kind.write_unaligned(value);
            TRUE
        }
        Err(e) => fail(e),
    }
}

pub unsafe extern "win64" fn GopherGetLocatorTypeA(locator: LPCSTR, kind: *mut u32) -> BOOL {
    get_type(locator, kind, false)
}

pub unsafe extern "win64" fn GopherGetLocatorTypeW(locator: LPCWSTR, kind: *mut u32) -> BOOL {
    get_type(locator.cast(), kind, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FALSE;
    use std::ptr::{null, null_mut};

    #[test]
    fn independent_rfc_1436_page_4_menu_entry_and_character_counts() {
        // The RFC's "F" denotes TAB. The server terminates each line with CRLF.
        const MENU: &[u8] =
            b"0About internet Gopher\tStuff:About us\trawBits.micro.umn.edu\t70\r\n\0";
        unsafe {
            let host = b"rawBits.micro.umn.edu\0".as_ptr();
            let display = b"About internet Gopher\0".as_ptr();
            let selector = b"Stuff:About us\0".as_ptr();
            let mut slot = [0xa7u8; 6];
            let length = slot.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GopherCreateLocatorA(host, 0, display, selector, 1, null_mut(), length),
                TRUE
            );
            assert_eq!(length.read_unaligned() as usize, MENU.len());
            let mut out = [0x55u8; MENU.len() + 1];
            length.write_unaligned(MENU.len() as u32 - 1);
            assert_eq!(
                GopherCreateLocatorA(host, 0, display, selector, 1, out.as_mut_ptr(), length),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(length.read_unaligned() as usize, MENU.len());
            assert_eq!(out, [0x55u8; MENU.len() + 1]);
            assert_eq!(
                GopherCreateLocatorA(host, 0, display, selector, 1, out.as_mut_ptr(), length),
                TRUE
            );
            assert_eq!(length.read_unaligned() as usize, MENU.len() - 1);
            assert_eq!(&out[..MENU.len()], MENU);
            assert_eq!(out[MENU.len()], 0x55);
            // Parse the external record directly, independent of create().
            assert_eq!(GopherGetLocatorTypeA(MENU.as_ptr(), length), TRUE);
            assert_eq!(length.read_unaligned(), 1);
            assert_eq!((slot[0], slot[5]), (0xa7, 0xa7));
        }
    }

    #[test]
    fn unaligned_wide_default_directory_and_attribute_fields() {
        unsafe {
            let host = strings::to_wide_z("test.invalid");
            let expected = "1\t\ttest.invalid\t70\r\n";
            let mut buf = [0xcdu8; 64];
            let out = buf.as_mut_ptr().add(1).cast::<u16>();
            let mut size = expected.len() as u32 + 1;
            assert_eq!(
                GopherCreateLocatorW(host.as_ptr(), 0, null(), null(), 0, out, &mut size),
                TRUE
            );
            assert_eq!(size as usize, expected.len());
            assert_eq!(strings::read_wide_z(out, 31), expected);
            assert_eq!((buf[0], buf[1 + (expected.len() + 1) * 2]), (0xcd, 0xcd));
            let mut ty = 0;
            assert_eq!(GopherGetLocatorTypeW(out, &mut ty), TRUE);
            assert_eq!(ty, DIRECTORY);
            for (item, mask) in [
                ("+Mirror\tfoo\thost\t70\r\n", 0x400),
                ("0Text\tfile\thost\t70\t+\r\n", PLUS | 1),
                ("1Form\tform\thost\t65535\t?\r\n", INTERACTIVE | DIRECTORY),
                ("gImage\timg\thost\t70\r\n", 0x1000),
            ] {
                let input = strings::to_wide_z(item);
                assert_eq!(GopherGetLocatorTypeW(input.as_ptr(), &mut ty), TRUE);
                assert_eq!(ty, mask);
            }
            assert_eq!(
                record("host", 65535, "Form", "form", INTERACTIVE | DIRECTORY).unwrap(),
                "1Form\tform\thost\t65535\t?\r\n"
            );
        }
    }

    #[test]
    fn gopher_plus_media_types_follow_the_section_2_9_character_table() {
        unsafe {
            for (kind, expected) in [
                (0x4000, b":Item\tfile\thost\t70\t+\r\n\0"),
                (0x8000, b";Item\tfile\thost\t70\t+\r\n\0"),
                (0x10000, b"<Item\tfile\thost\t70\t+\r\n\0"),
            ] {
                let mut decoded = 0;
                assert_eq!(GopherGetLocatorTypeA(expected.as_ptr(), &mut decoded), TRUE);
                assert_eq!(decoded, PLUS | kind);
                let mut buffer = [0x7bu8; 64];
                let mut len = buffer.len() as u32;
                assert_eq!(
                    GopherCreateLocatorA(
                        c"host".as_ptr().cast(),
                        70,
                        c"Item".as_ptr().cast(),
                        c"file".as_ptr().cast(),
                        PLUS | kind,
                        buffer.as_mut_ptr(),
                        &mut len,
                    ),
                    TRUE
                );
                assert_eq!(len as usize + 1, expected.len());
                assert_eq!(&buffer[..expected.len()], expected);
                assert_eq!(buffer[expected.len()], 0x7b);
            }
        }
    }

    #[test]
    fn malformed_records_and_unsupported_attributes_do_not_write_outputs() {
        unsafe {
            let mut ty = 42;
            for bad in [
                b"1Short\tmissing\r\n\0".as_slice(),
                b"1Directory\t\thost\t65536\r\n\0",
                b"1Directory\t\thost\t+70\r\n\0",
                b"1Bad\nName\t\thost\t70\r\n\0",
                b"0Text\t\t.invalid\t70\r\n\0",
                b"1Directory\t\thost\t70\t+\t?\r\n\0",
            ] {
                assert_eq!(GopherGetLocatorTypeA(bad.as_ptr(), &mut ty), FALSE);
                assert_eq!(crate::teb::last_error(), INVALID_LOCATOR);
                assert_eq!(ty, 42);
            }
            assert_eq!(
                GopherGetLocatorTypeA(b"xUnknown\t\thost\t70\r\n\0".as_ptr(), &mut ty),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), UNKNOWN_LOCATOR);
            assert_eq!(GopherGetLocatorTypeA(null(), &mut ty), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let host = b"host\0".as_ptr();
            let mut out = [0x55u8; 64];
            let mut size = out.len() as u32;
            for (kind, expected) in [
                (3, INCORRECT_TYPE),
                (ASK | 1, INCORRECT_TYPE),
                (0x20000, err::ERROR_NOT_SUPPORTED),
            ] {
                assert_eq!(
                    GopherCreateLocatorA(host, 0, host, null(), kind, out.as_mut_ptr(), &mut size),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), expected);
            }
            let oversized = [b'a'; MAX_DISPLAY + 1];
            for bad in [oversized.as_ptr(), b"line\tfield\0".as_ptr()] {
                assert_eq!(
                    GopherCreateLocatorA(
                        host,
                        0,
                        bad,
                        null(),
                        DIRECTORY,
                        out.as_mut_ptr(),
                        &mut size
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), INVALID_LOCATOR);
            }
            assert_eq!(out, [0x55u8; 64]);
            assert_eq!(size, 64);
        }
    }
}
