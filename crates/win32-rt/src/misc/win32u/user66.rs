//! Keyboard layout info. Win32kbase 26100.863 RVAs 161530, 1616b8 and 1607e0.
//! - `win32u!NtUserGetInputLocaleInfo(hkl: usize, info: *mut u8) -> BOOL`:
//!   resolves `hkl` (`0` = active thread layout, `1` = `HKL_NEXT`, low-16-bit
//!   `LANGID`, or canonical 32-bit `HKL`) against the live guest keyboard
//!   layout list and populates the 64-byte (`0x40`) `INPUT_LOCALE_INFO`
//!   structure from live layout, NLS code-page/charset, and process image
//!   state.
use crate::kernel32::{memory, module, string as k32_string};
use crate::misc::gdi32;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{e, guest, input, set_error};
use std::ptr::null_mut;

const INPUT_LOCALE_INFO_SIZE: usize = 0x40;
const DEFAULT_US_HKL: usize = 0x0409_0409;
const LOCALE_IDEFAULTANSICODEPAGE: u32 = 0x1004;
const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
const TCI_SRCCODEPAGE: u32 = 2;

fn canonical_hkl(value: usize) -> Option<u32> {
    let raw = value as u32;
    (value == raw as usize || value == raw as i32 as usize).then_some(raw)
}

unsafe fn resolve_hkl(hkl: usize) -> Option<usize> {
    if hkl == 0 {
        let active = input::GetKeyboardLayout(0);
        return (active != 0).then_some(active);
    }

    let saved_err = teb::last_error();
    let count = input::GetKeyboardLayoutList(0, null_mut());
    if count <= 0 {
        set_error(saved_err);
        return None;
    }
    let mut list = vec![0usize; count as usize];
    let got = input::GetKeyboardLayoutList(count, list.as_mut_ptr());
    set_error(saved_err);
    if got <= 0 {
        return None;
    }
    list.truncate(got as usize);

    if hkl == 1 {
        let active = input::GetKeyboardLayout(0);
        let idx = list.iter().position(|&v| v == active).unwrap_or(0);
        return Some(list[(idx + 1) % list.len()]);
    }

    let raw = canonical_hkl(hkl)?;
    if (raw & 0xffff_0000) == 0 {
        let lang = raw as u16;
        list.into_iter().find(|&entry| (entry as u16) == lang)
    } else {
        list.into_iter().find(|&entry| (entry as u32) == raw)
    }
}

unsafe fn query_locale_charset_fields(lang_id: u16) -> (u32, u32, u32) {
    let saved_err = teb::last_error();
    let mut cp_buf = [0u16; 2];
    let cp_n = k32_string::GetLocaleInfoW(
        u32::from(lang_id),
        LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
        cp_buf.as_mut_ptr(),
        2,
    );
    let acp = if cp_n == 2 {
        u32::from(cp_buf[0]) | (u32::from(cp_buf[1]) << 16)
    } else {
        0
    };
    let mut cs_info = [0u32; 8];
    let fields = if acp != 0
        && gdi32::TranslateCharsetInfo(
            acp as usize as *const u32,
            cs_info.as_mut_ptr(),
            TCI_SRCCODEPAGE,
        ) != FALSE
    {
        // Matches win32kbase.sys xxxSafeLoadKeyboardLayoutEx (0x1c0160db0..0x1c0160dc1):
        //   CodePage (+0x48)     <- csInfo.ciACP (+0x04)
        //   dwFontSigs (+0x40)   <- csInfo.fs.fsCsb[1] (+0x1c)
        //   iBaseCharset (+0x44) <- csInfo.ciCharset (+0x00)
        (u32::from(cs_info[1] as u16), cs_info[7], cs_info[0])
    } else {
        // Fallback at win32kbase.sys 0x1c0160dc6..0x1c0160dca:
        //   CodePage = 0, dwFontSigs = 1, iBaseCharset = 0
        (0u32, 1u32, 0u32)
    };
    set_error(saved_err);
    fields
}

unsafe fn current_process_basename_utf16() -> [u16; 16] {
    let mut out = [0u16; 16];
    let mut path_buf = [0u16; 260];
    let saved_err = teb::last_error();
    let len = module::GetModuleFileNameW(null_mut(), path_buf.as_mut_ptr(), path_buf.len() as u32)
        as usize;
    set_error(saved_err);
    if len == 0 {
        return out;
    }
    let slice = &path_buf[..len.min(path_buf.len())];
    let start = slice
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
        .map_or(0, |i| i + 1);
    let base = &slice[start..];
    let copy_len = base.len().min(15);
    out[..copy_len].copy_from_slice(&base[..copy_len]);
    out[copy_len] = 0;
    out
}

/// Queries live input-locale metadata for `hkl` into the 64-byte (`0x40`)
/// caller-initialized `INPUT_LOCALE_INFO` buffer
/// (`win32kbase.sys` `0x1c0161530`).
pub unsafe extern "win64" fn NtUserGetInputLocaleInfo(hkl: usize, info: *mut u8) -> BOOL {
    let Some(resolved_hkl) = resolve_hkl(hkl) else {
        set_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };

    if info.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(info as usize, INPUT_LOCALE_INFO_SIZE, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }

    let mut hdr = [0u8; 4];
    if memory::read_guest_io_bytes(info, &mut hdr).is_err() {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if u32::from_le_bytes(hdr) != INPUT_LOCALE_INFO_SIZE as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }

    let dw_klid = if resolved_hkl == DEFAULT_US_HKL {
        0x0409u32
    } else {
        resolved_hkl as u32
    };
    let (code_page, font_sigs, base_charset) = query_locale_charset_fields(resolved_hkl as u16);
    let proc_name = current_process_basename_utf16();

    let mut buf = [0u8; INPUT_LOCALE_INFO_SIZE];
    buf[0x00..0x04].copy_from_slice(&(INPUT_LOCALE_INFO_SIZE as u32).to_le_bytes());
    buf[0x04..0x08].copy_from_slice(&0u32.to_le_bytes());
    buf[0x08..0x10].copy_from_slice(&(resolved_hkl as u64).to_le_bytes());
    buf[0x10..0x14].copy_from_slice(&dw_klid.to_le_bytes());
    buf[0x14..0x18].copy_from_slice(&code_page.to_le_bytes());
    buf[0x18..0x1c].copy_from_slice(&font_sigs.to_le_bytes());
    buf[0x1c..0x20].copy_from_slice(&base_charset.to_le_bytes());
    for (i, ch) in proc_name.iter().enumerate() {
        let off = 0x20 + i * 2;
        buf[off..off + 2].copy_from_slice(&ch.to_le_bytes());
    }

    match memory::write_guest_io_bytes(info, &buf) {
        Ok(()) => TRUE,
        Err(_) => {
            set_error(e::NOACCESS);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    fn rd_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn rd_u64(buf: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    fn wr_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    #[test]
    fn get_input_locale_info_resolves_hkls_fills_64b_struct_and_validates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let active = input::GetKeyboardLayout(0);
            assert_eq!(active, DEFAULT_US_HKL);

            let mut raw = [0x5au8; INPUT_LOCALE_INFO_SIZE + 2];
            for &query_hkl in &[0usize, 1usize, 0x0409usize, DEFAULT_US_HKL] {
                raw.fill(0x5a);
                wr_u32(&mut raw, 1, INPUT_LOCALE_INFO_SIZE as u32);
                set_error(0x1357);
                assert_eq!(
                    NtUserGetInputLocaleInfo(query_hkl, raw.as_mut_ptr().add(1)),
                    TRUE,
                    "hkl={query_hkl:#x}"
                );
                assert_eq!(teb::last_error(), 0x1357);
                assert_eq!((raw[0], raw[INPUT_LOCALE_INFO_SIZE + 1]), (0x5a, 0x5a));
                let s = &raw[1..1 + INPUT_LOCALE_INFO_SIZE];
                assert_eq!(rd_u32(s, 0x00), INPUT_LOCALE_INFO_SIZE as u32);
                assert_eq!(rd_u32(s, 0x04), 0);
                assert_eq!(rd_u64(s, 0x08), DEFAULT_US_HKL as u64);
                assert_eq!(rd_u32(s, 0x10), 0x0409);
                assert_eq!(rd_u32(s, 0x14), 1252);
                assert_eq!(rd_u32(s, 0x18), 0);
                assert_eq!(rd_u32(s, 0x1c), 0);
                // Guaranteed NUL terminator inside the 16-WCHAR loader-name field.
                assert_eq!(u16::from_le_bytes([s[0x3e], s[0x3f]]), 0);
            }

            // Unknown / non-canonical HKLs fail with ERROR_INVALID_HANDLE (6) without
            // mutating the output buffer.
            for &bad_hkl in &[0x1234_5678usize, 0x0407usize, 0x0001_0000_0409_0409usize] {
                raw.fill(0x5a);
                wr_u32(&mut raw, 1, INPUT_LOCALE_INFO_SIZE as u32);
                set_error(0);
                assert_eq!(
                    NtUserGetInputLocaleInfo(bad_hkl, raw.as_mut_ptr().add(1)),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(raw[5], 0x5a);
            }

            // Null pointer and mismatched cbSize fail with ERROR_INVALID_PARAMETER (87).
            set_error(0);
            assert_eq!(NtUserGetInputLocaleInfo(0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            for &bad_sz in &[0u32, 0x38, 0x44] {
                raw.fill(0x5a);
                wr_u32(&mut raw, 1, bad_sz);
                set_error(0);
                assert_eq!(NtUserGetInputLocaleInfo(0, raw.as_mut_ptr().add(1)), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
                assert_eq!(raw[5], 0x5a);
            }

            // Read-only guest page fails with ERROR_NOACCESS (998).
            let page =
                memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            page.cast::<u32>()
                .write_unaligned(INPUT_LOCALE_INFO_SIZE as u32);
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            set_error(0);
            assert_eq!(NtUserGetInputLocaleInfo(0, page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        }
    }
}
