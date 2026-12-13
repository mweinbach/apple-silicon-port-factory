//! Shell32 #203, #204, #209 and #210. The private signatures and field
//! masks are listed in ReactOS undocshell.h. The return convention follows
//! its Vista+ Int64ToString and AddCommas API tests. Locale behavior belongs
//! to the existing GetLocaleInfoW and GetNumberFormatW implementation.
use super::wine_dialog::read_text;
use super::wine_paths::{checked_units, readable, writable};
use crate::kernel32::string::{GetLocaleInfoW, GetNumberFormatW, LOCALE_USER_DEFAULT};
use crate::misc::shlwapi::StrFormatByteSizeW;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::ptr::{null, null_mut};

const INVALID: DWORD = err::ERROR_INVALID_PARAMETER;
const FAULT: DWORD = err::ERROR_NOACCESS;

#[repr(C)]
struct Format {
    digits: u32,
    leading_zero: u32,
    grouping: u32,
    decimal: LPCWSTR,
    thousands: LPCWSTR,
    negative_order: u32,
}
const _: () = assert!(std::mem::size_of::<Format>() == 40);

unsafe fn locale(field: DWORD) -> Result<String, DWORD> {
    let mut buffer = [0u16; 64];
    let count = GetLocaleInfoW(LOCALE_USER_DEFAULT, field, buffer.as_mut_ptr(), 64);
    if count <= 0 {
        return Err(last_error());
    }
    String::from_utf16(&buffer[..count as usize - 1]).map_err(|_| INVALID)
}

// Convert the text form "3;2;0" to NUMBERFMT's repeating group value 32.
// A missing terminal zero instead means stop after the stated groups.
fn groups(text: &str) -> Result<DWORD, DWORD> {
    if matches!(text, "" | "0") {
        return Ok(0);
    }
    let mut result = 0u32;
    let mut fields = text.split(';').peekable();
    while let Some(field) = fields.next() {
        if field == "0" && fields.peek().is_none() {
            return Ok(result);
        }
        let [digit @ b'1'..=b'9'] = field.as_bytes() else {
            return Err(INVALID);
        };
        result = result
            .checked_mul(10)
            .and_then(|n| n.checked_add((digit - b'0') as u32))
            .ok_or(INVALID)?;
    }
    result.checked_mul(10).ok_or(INVALID)
}

unsafe fn number(value: i64, raw: *const u8, flags: DWORD) -> Result<Vec<u16>, DWORD> {
    let flags = if raw.is_null() { 0 } else { flags & 63 };
    if flags != 0 && !readable(raw, 40) {
        return Err(FAULT);
    }
    let field = |bit: u32, offset: usize, id: DWORD| -> Result<DWORD, DWORD> {
        if flags & bit != 0 {
            Ok(raw.add(offset).cast::<u32>().read_unaligned())
        } else {
            locale(id)?.parse().map_err(|_| INVALID)
        }
    };
    let separator = |bit: u32, offset: usize, id: DWORD| -> Result<Vec<u16>, DWORD> {
        let text = if flags & bit != 0 {
            let ptr = raw.add(offset).cast::<LPCWSTR>().read_unaligned();
            read_text(ptr.cast(), true, 4)?
        } else {
            locale(id)?
        };
        Ok(to_wide_z(&text))
    };
    let decimal = separator(8, 16, 0x0e)?;
    let thousands = separator(16, 24, 0x0f)?;
    let format = Format {
        digits: field(1, 0, 0x11)?,
        leading_zero: field(2, 4, 0x12)?,
        grouping: if flags & 4 != 0 {
            raw.add(8).cast::<u32>().read_unaligned()
        } else {
            groups(&locale(0x10)?)?
        },
        decimal: decimal.as_ptr(),
        thousands: thousands.as_ptr(),
        negative_order: field(32, 32, 0x1010)?,
    };
    let input = to_wide_z(&value.to_string());
    let mut output = [0u16; 128];
    let count = GetNumberFormatW(
        LOCALE_USER_DEFAULT,
        0,
        input.as_ptr(),
        (&format as *const Format).cast(),
        output.as_mut_ptr(),
        output.len() as i32,
    );
    if count <= 0 {
        return Err(last_error());
    }
    Ok(output[..count as usize].to_vec())
}

unsafe fn copy(text: &[u16], out: LPWSTR, capacity: usize) -> Result<i32, DWORD> {
    if out.is_null() || capacity == 0 {
        return Err(INVALID);
    }
    if capacity < text.len() {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !writable(out, text.len()) {
        return Err(FAULT);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), out.cast(), text.len() * 2);
    Ok((text.len() - 1) as i32)
}

pub unsafe extern "win64" fn Int64ToString(
    value: i64,
    out: LPWSTR,
    capacity: UINT,
    formatted: BOOL,
    format: *const u8,
    flags: DWORD,
) -> i32 {
    let text = if formatted == FALSE {
        Ok(to_wide_z(&value.to_string()))
    } else {
        number(value, format, flags)
    };
    match text.and_then(|s| copy(&s, out, capacity as usize)) {
        Ok(length) => length,
        Err(code) => {
            set_last_error(code);
            0
        }
    }
}

pub unsafe extern "win64" fn LargeIntegerToString(
    value: *const i64,
    out: LPWSTR,
    capacity: UINT,
    formatted: BOOL,
    format: *const u8,
    flags: DWORD,
) -> i32 {
    if !readable(value, 1) {
        set_last_error(if value.is_null() { INVALID } else { FAULT });
        return 0;
    }
    Int64ToString(
        value.read_unaligned(),
        out,
        capacity,
        formatted,
        format,
        flags,
    )
}

pub unsafe extern "win64" fn AddCommasW(value: DWORD, out: LPWSTR) -> LPWSTR {
    let integer = Format {
        digits: 0,
        leading_zero: 1,
        grouping: 0,
        decimal: null(),
        thousands: null(),
        negative_order: 0,
    };
    if Int64ToString(
        value as i64,
        out,
        128,
        TRUE,
        (&integer as *const Format).cast(),
        3,
    ) == 0
    {
        return null_mut();
    }
    out
}

pub unsafe extern "win64" fn ShortSizeFormatW(value: DWORD, out: LPWSTR) -> LPWSTR {
    let mut temp = [0u16; 64];
    if StrFormatByteSizeW(value as i64, temp.as_mut_ptr(), 64).is_null() {
        return null_mut();
    }
    let Some(end) = temp.iter().position(|&unit| unit == 0) else {
        return null_mut();
    };
    match copy(&temp[..=end], out, temp.len()) {
        Ok(_) => out,
        Err(code) => {
            set_last_error(code);
            null_mut()
        }
    }
}

// The She helpers consume a quoted first token, dropping the argument
// suffix. Leave unquoted or unterminated input intact.
unsafe fn unquote<T: Copy + Default + Eq + From<u8>>(value: *mut T) -> *mut T {
    let text = match checked_units(value, 32768) {
        Ok(text) if text.len() < 32768 => text,
        Ok(_) => {
            set_last_error(super::ERROR_FILENAME_EXCED_RANGE);
            return null_mut();
        }
        Err(e) => {
            set_last_error(e);
            return null_mut();
        }
    };
    let quote = T::from(b'"');
    if text.first() != Some(&quote) {
        return value;
    }
    let Some(length) = text[1..].iter().position(|&c| c == quote) else {
        return value;
    };
    if !writable(value, length + 1) {
        set_last_error(FAULT);
        return null_mut();
    }
    for (i, unit) in text[1..1 + length].iter().copied().enumerate() {
        value.add(i).write_unaligned(unit);
    }
    value.add(length).write_unaligned(T::default());
    value
}
pub unsafe extern "win64" fn SheRemoveQuotesA(value: LPSTR) -> LPSTR {
    unquote(value)
}
pub unsafe extern "win64" fn SheRemoveQuotesW(value: LPWSTR) -> LPWSTR {
    unquote(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;

    #[test]
    fn signed_packed_values_and_legacy_display_helpers() {
        unsafe {
            let mut bytes = [0xabu8; 130];
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut packed = [0u8; 9];
            let qword = packed.as_mut_ptr().add(1).cast::<i64>();
            qword.write_unaligned(i64::MIN);
            assert_eq!(LargeIntegerToString(qword, out, 20, FALSE, null(), 0), 0);
            assert_eq!(bytes, [0xab; 130]);
            assert_eq!(LargeIntegerToString(qword, out, 21, FALSE, null(), 0), 20);
            assert_eq!(from_wide(out), i64::MIN.to_string());
            let decimal = to_wide_z("<>");
            let thousands = to_wide_z(":");
            let spec = Format {
                digits: 2,
                leading_zero: 1,
                grouping: 3,
                decimal: decimal.as_ptr(),
                thousands: thousands.as_ptr(),
                negative_order: 0,
            };
            let result = "(1:234:567<>00)";
            assert_eq!(
                Int64ToString(
                    -1234567,
                    out,
                    64,
                    TRUE,
                    (&spec as *const Format).cast(),
                    u32::MAX
                ),
                result.len() as i32
            );
            assert_eq!(from_wide(out), result);
            assert_eq!(AddCommasW(0, out), out);
            assert_eq!(from_wide(out), "0");
            assert_eq!(ShortSizeFormatW(1024, out), out);
            assert!(from_wide(out).ends_with("KB"));
            copy(&to_wide_z("\"a b\" extra"), out, 64).unwrap();
            assert_eq!(SheRemoveQuotesW(out), out);
            assert_eq!(from_wide(out), "a b");
            let mut text = *b"\"ab\" ignore\0";
            assert_eq!(SheRemoveQuotesA(text.as_mut_ptr()), text.as_mut_ptr());
            assert_eq!(&text[..3], b"ab\0");
            assert_eq!(groups("3;2;0"), Ok(32));
            assert_eq!(groups("3;2"), Ok(320));
        }
    }
}
