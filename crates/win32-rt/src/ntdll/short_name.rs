//! DOS 8.3 candidates for callers that track collisions in GENERATE_NAME_CONTEXT.
//! This API does not look up, reserve, or publish a name in the virtual filesystem.
//!
//! Wine 12.0-rc2 dlls/ntdll/ntdll.spec lists RtlGenerate8dot3Name as a stub.
//! The contract and layout come from Microsoft WDK ntifs.h (Vista SP1 and
//! later) and Microsoft Learn, RtlGenerate8dot3Name. The checksum follows the
//! Windows 8 x64 observations in Tom Galvin's "A Tale of Two File Names".
//! https://tomgalvin.uk/blog/gen/2015/06/09/filenames/

use super::{
    output_unicode, upcase_unit, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
    UNICODE_STRING,
};
use crate::strings::read_wide_slice;
use crate::types::NTSTATUS;
use std::mem::{offset_of, size_of};

const STATUS_FILE_SYSTEM_LIMITATION: NTSTATUS = 0xc000_0427u32 as i32;
const DOT: u16 = b'.' as u16;

// ntifs.h measures these lengths in WCHARs. ExtensionLength counts the
// leading dot. Read the BOOLEAN as a byte, including at odd guest addresses.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GenerateNameContext {
    checksum: u16,
    checksum_inserted: u8,
    name_length: u8,
    name: [u16; 8],
    extension_length: u32,
    extension: [u16; 4],
    last_index: u32,
}

const _: () = {
    assert!(size_of::<GenerateNameContext>() == 36);
    assert!(offset_of!(GenerateNameContext, checksum_inserted) == 2);
    assert!(offset_of!(GenerateNameContext, name_length) == 3);
    assert!(offset_of!(GenerateNameContext, name) == 4);
    assert!(offset_of!(GenerateNameContext, extension_length) == 20);
    assert!(offset_of!(GenerateNameContext, extension) == 24);
    assert!(offset_of!(GenerateNameContext, last_index) == 32);
    assert!(crate::strings::ACP == 65001);
};

// RtlIsNameLegalDOS8Dot3 measures the 8 and 3 limits after OEM conversion.
// The runtime's OEM code page is UTF-8. Keep complete characters only.
fn component(src: &[u16], out: &mut [u16], extended: bool) -> usize {
    let mut remaining = out.len();
    let mut n = 0;
    for ch in char::decode_utf16(src.iter().copied()).flatten() {
        let ch = match ch {
            '\0'..=' ' | '.' | '"' | '*' | '/' | '<' | '>' | '?' | '\\' | '|' => continue,
            ':' | ';' | ',' | '+' | '=' | '[' | ']' => '_',
            _ if !extended && !ch.is_ascii() => continue,
            _ if ch.len_utf16() == 1 => {
                char::from_u32(u32::from(upcase_unit(ch as u16))).unwrap_or(ch)
            }
            _ => ch,
        };
        let mut utf8 = [0u8; 4];
        let bytes = ch.encode_utf8(&mut utf8).as_bytes();
        if bytes[0] == 0xe5 {
            continue; // reserved by DOS and rejected by RtlIsNameLegalDOS8Dot3
        }
        if bytes.len() > remaining {
            break;
        }
        remaining -= bytes.len();
        n += ch.encode_utf16(&mut out[n..]).len();
        if remaining == 0 {
            break;
        }
    }
    n
}

fn checksum(input: &[u16]) -> u16 {
    // Hash the original case-sensitive UTF-16 name, including the extension.
    let hash = input
        .iter()
        .fold(0u16, |h, &c| h.wrapping_mul(37).wrapping_add(c));
    let product = i32::from(hash).wrapping_mul(314_159_269);
    (product.unsigned_abs() % 1_000_000_007) as u16
}

impl GenerateNameContext {
    fn initialize(&mut self, input: &[u16], extended: bool) {
        let start = input.iter().position(|&c| c != DOT).unwrap_or(input.len());
        let name = &input[start..];
        let dot = name.iter().rposition(|&c| c == DOT).unwrap_or(name.len());
        self.name_length = component(&name[..dot], &mut self.name[..6], extended) as u8;
        if dot < name.len() {
            let n = component(&name[dot + 1..], &mut self.extension[1..], extended);
            if n != 0 {
                self.extension[0] = DOT;
                self.extension_length = (n + 1) as u32;
            }
        }
    }

    fn insert_checksum(&mut self, input: &[u16]) {
        let mut stem = [0; 8];
        let n = component(
            &self.name[..self.name_length as usize],
            &mut stem[..2],
            true,
        );
        self.checksum = checksum(input);
        // Windows writes the least significant hexadecimal digit first.
        for i in 0..4 {
            let digit = (self.checksum >> (4 * i)) & 15;
            stem[n + i] = u16::from(b"0123456789ABCDEF"[digit as usize]);
        }
        self.name = stem;
        self.name_length = (n + 4) as u8;
        self.checksum_inserted = 1;
        self.last_index = 0;
    }

    fn candidate(&self, out: &mut [u16; 12]) -> usize {
        // Form the suffix at the end of the 8-byte stem, then copy it after
        // the longest prefix that fits. More decimal digits displace letters.
        let mut i = 8;
        let mut index = self.last_index;
        while index != 0 {
            i -= 1;
            out[i] = u16::from(b'0') + (index % 10) as u16;
            index /= 10;
        }
        i -= 1;
        out[i] = u16::from(b'~');
        let n = component(&self.name[..self.name_length as usize], &mut out[..i], true);
        out.copy_within(i..8, n);
        let len = n + (8 - i);
        let ext = &self.extension[..self.extension_length as usize];
        out[len..len + ext.len()].copy_from_slice(ext);
        len + ext.len()
    }
}

pub unsafe extern "win64" fn RtlGenerate8dot3Name(
    name: *const UNICODE_STRING,
    allow_extended: u8,
    context: *mut GenerateNameContext,
    name_8dot3: *mut UNICODE_STRING,
) -> NTSTATUS {
    if name.is_null() || context.is_null() || name_8dot3.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let input = name.read_unaligned();
    let output = output_unicode(name_8dot3);
    if input.buf.is_null()
        || input.len == 0
        || input.len % 2 != 0
        || input.len > input.max
        || output.buf.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }
    if output.max < 24 {
        return STATUS_BUFFER_TOO_SMALL;
    }
    let mut ctx = context.read_unaligned();
    if ctx.name_length > 8 || ctx.extension_length > 4 {
        return STATUS_INVALID_PARAMETER;
    }
    // The millionth retry would leave no room for a single prefix byte.
    if ctx.last_index >= 999_999 {
        return STATUS_FILE_SYSTEM_LIMITATION;
    }
    if ctx.name_length == 0 || (ctx.checksum_inserted == 0 && ctx.last_index >= 4) {
        let units = read_wide_slice(input.buf, usize::from(input.len / 2));
        if ctx.name_length == 0 {
            ctx.initialize(&units, allow_extended != 0);
        }
        if ctx.name_length <= 2 || ctx.last_index >= 4 {
            ctx.insert_checksum(&units);
        }
    }
    ctx.last_index += 1;
    let mut result = [0u16; 12];
    let len = ctx.candidate(&mut result);
    for (i, &unit) in result[..len].iter().enumerate() {
        output.buf.add(i).write_unaligned(unit);
    }
    // A counted name fills all 12 WCHARs when necessary. No trailing NUL.
    std::ptr::addr_of_mut!((*name_8dot3).len).write_unaligned((len * 2) as u16);
    context.write_unaligned(ctx);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn descriptor(units: &[u16]) -> UNICODE_STRING {
        let len = (2 * units.len()) as u16;
        UNICODE_STRING {
            len,
            max: len,
            buf: units.as_ptr().cast_mut(),
        }
    }

    fn next(name: &str, extended: u8, ctx: &mut GenerateNameContext) -> String {
        let src: Vec<u16> = name.encode_utf16().collect();
        let mut buf = [0xccccu16; 13];
        let mut out = UNICODE_STRING {
            len: 0xffff,
            max: 24,
            buf: buf.as_mut_ptr(),
        };
        unsafe {
            assert_eq!(
                RtlGenerate8dot3Name(&descriptor(&src), extended, ctx, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(
                super::super::RtlIsNameLegalDOS8Dot3(&out, null_mut(), null_mut()),
                1
            );
        }
        let n = usize::from(out.len / 2);
        assert!(buf[n..].iter().all(|&u| u == 0xcccc));
        String::from_utf16(&buf[..n]).unwrap()
    }

    #[test]
    fn collision_context_restarts_at_one_then_shortens_the_prefix() {
        let mut ctx = GenerateNameContext::default();
        let name = "Alpha Beta.txt";
        for i in 1..=4 {
            assert_eq!(next(name, 0, &mut ctx), format!("ALPHAB~{i}.TXT"));
            assert_eq!((ctx.name_length, ctx.extension_length), (6, 4));
            assert_eq!((ctx.checksum_inserted, ctx.last_index), (0, i));
        }
        assert_eq!(next(name, 0, &mut ctx), "AL96F8~1.TXT");
        assert_eq!(
            (ctx.checksum, ctx.checksum_inserted, ctx.last_index),
            (0x8f69, 1, 1)
        );
        for i in 2..=9 {
            assert_eq!(next(name, 0, &mut ctx), format!("AL96F8~{i}.TXT"));
        }
        assert_eq!(next(name, 0, &mut ctx), "AL96F~10.TXT");
        ctx.last_index = 999_998;
        assert_eq!(next(name, 0, &mut ctx), "A~999999.TXT");
        let saved = ctx;
        let src: Vec<u16> = name.encode_utf16().collect();
        let mut buf = [0xccccu16; 12];
        let mut out = UNICODE_STRING {
            len: 6,
            max: 24,
            buf: buf.as_mut_ptr(),
        };
        unsafe {
            assert_eq!(
                RtlGenerate8dot3Name(&descriptor(&src), 0, &mut ctx, &mut out),
                STATUS_FILE_SYSTEM_LIMITATION
            );
        }
        assert_eq!((ctx, out.len, buf), (saved, 6, [0xcccc; 12]));
    }

    #[test]
    fn short_stem_checksum_substitutions_and_oem_limits() {
        for (name, extended, expected) in [
            ("a.txt7", 0, "AB720~1.TXT"),
            ("...config", 0, "CONFIG~1"),
            ("a.b c.d.e.f.bin", 0, "ABCDEF~1.BIN"),
            ("a:b;c,=.[x]", 0, "A_B_C_~1._X_"),
            ("A+B=C.foo.bar", 0, "A_B_CF~1.BAR"),
            ("résumé.md", 0, "RSUM~1.MD"),
            ("résumé.md", 0xff, "RÉSUM~1.MD"),
            ("abçde.éxtra", 1, "ABÇDE~1.ÉX"),
        ] {
            assert_eq!(
                next(name, extended, &mut GenerateNameContext::default()),
                expected
            );
        }
    }

    #[test]
    fn short_name_registration_and_misaligned_descriptors() {
        let f: unsafe extern "win64" fn(
            *const UNICODE_STRING,
            u8,
            *mut GenerateNameContext,
            *mut UNICODE_STRING,
        ) -> NTSTATUS = RtlGenerate8dot3Name;
        let name = "RtlGenerate8dot3Name";
        let direct = crate::ntdll::EXPORTS
            .iter()
            .find(|e| e.name == name)
            .unwrap();
        assert_eq!(direct.ptr.0, f as *const ());
        assert_eq!(crate::lookup("ntdll.dll", name), Some(f as *const ()));
        unsafe {
            let mut raw = [0xaau8; 126];
            let src = raw.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            let dst = raw.as_mut_ptr().add(17).cast::<UNICODE_STRING>();
            let ctx = raw.as_mut_ptr().add(33).cast::<GenerateNameContext>();
            let input = raw.as_mut_ptr().add(69).cast::<u16>();
            let output = raw.as_mut_ptr().add(101).cast::<u16>();
            for (i, c) in "Alpha Beta.txt".encode_utf16().enumerate() {
                input.add(i).write_unaligned(c);
            }
            src.write_unaligned(UNICODE_STRING {
                len: 28,
                max: 28,
                buf: input,
            });
            dst.write_unaligned(UNICODE_STRING {
                len: 0,
                max: 24,
                buf: output,
            });
            ctx.write_unaligned(GenerateNameContext::default());
            assert_eq!(f(src, 0, ctx, dst), STATUS_SUCCESS);
            assert_eq!(dst.read_unaligned().len, 24);
            assert_eq!(ctx.read_unaligned().last_index, 1);
            for (i, c) in "ALPHAB~1.TXT".encode_utf16().enumerate() {
                assert_eq!(output.add(i).read_unaligned(), c);
            }
            assert_eq!(
                (raw[0], raw[97], raw[100], raw[125]),
                (0xaa, 0xaa, 0xaa, 0xaa)
            );
        }
    }

    #[test]
    fn failed_calls_do_not_consume_an_index_or_write_output() {
        let src: Vec<u16> = "Unmodified".encode_utf16().collect();
        let mut input = descriptor(&src);
        let mut buf = [0x55aau16; 12];
        let mut ctx = GenerateNameContext::default();
        let mut dst = UNICODE_STRING {
            len: 2,
            max: 23,
            buf: buf.as_mut_ptr(),
        };
        let f = RtlGenerate8dot3Name;
        unsafe {
            assert_eq!(f(&input, 0, &mut ctx, &mut dst), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(ctx, GenerateNameContext::default());
            dst.max = 24;
            assert_eq!(f(null(), 0, &mut ctx, &mut dst), STATUS_INVALID_PARAMETER);
            assert_eq!(f(&input, 0, null_mut(), &mut dst), STATUS_INVALID_PARAMETER);
            assert_eq!(f(&input, 0, &mut ctx, null_mut()), STATUS_INVALID_PARAMETER);
            input.len -= 1;
            assert_eq!(f(&input, 0, &mut ctx, &mut dst), STATUS_INVALID_PARAMETER);
            input.len += 1;
            ctx.name_length = 9;
            assert_eq!(f(&input, 0, &mut ctx, &mut dst), STATUS_INVALID_PARAMETER);
            ctx.name_length = 0;
            ctx.extension_length = u32::MAX;
            assert_eq!(f(&input, 0, &mut ctx, &mut dst), STATUS_INVALID_PARAMETER);
        }
        assert_eq!((ctx.last_index, dst.len, buf), (0, 2, [0x55aa; 12]));
    }
}
