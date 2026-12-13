// Wine 12.0-rc2 dlls/imm32/imm.c, Copyright 1998 Patrik Stridvall,
// 2002, 2003, 2007 CodeWeavers, Aric Stewart. LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1.

use crate::strings;
use crate::types::HANDLE;
use crate::user32::input;

// LOGFONTA and LOGFONTW only differ in the fixed-width lfFaceName field.
// The guest ACP is UTF-8. Never split a multibyte character at the NUL.
fn ansi_prefix(text: &str, maximum: usize) -> &str {
    let mut end = text.len().min(maximum);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(super) fn font_to_wide(ansi: [u8; 60]) -> [u8; 92] {
    let mut wide = [0; 92];
    wide[..28].copy_from_slice(&ansi[..28]);
    let name = ansi[28..].split(|&b| b == 0).next().unwrap_or_default();
    let text = String::from_utf8_lossy(name);
    unsafe { strings::write_wide_z(wide.as_mut_ptr().add(28).cast(), 32, &text) };
    wide
}

pub(super) fn font_to_ansi(wide: &[u8; 92]) -> [u8; 60] {
    let mut ansi = [0; 60];
    ansi[..28].copy_from_slice(&wide[..28]);
    let text = unsafe { strings::read_wide_z(wide.as_ptr().add(28).cast(), 32) };
    let name = ansi_prefix(&text, 31);
    ansi[28..28 + name.len()].copy_from_slice(name.as_bytes());
    ansi
}

unsafe fn layout_id(hkl: usize) -> Option<u32> {
    if hkl == 0 {
        return None;
    }
    // An active HKL (e.g. 04090409) is not the registry KLID (00000409).
    // Preserve full identifiers, including 0xe... IME keys, for other layouts.
    if hkl == input::GetKeyboardLayout(0) {
        let mut name = [0u8; 9];
        if input::GetKeyboardLayoutNameA(name.as_mut_ptr()) == 0 {
            return None;
        }
        return u32::from_str_radix(std::str::from_utf8(&name[..8]).ok()?, 16).ok();
    }
    Some(hkl as u32)
}

pub(super) unsafe fn value(hkl: usize, field: &str) -> Option<String> {
    const HKLM: usize = 0x8000_0002;
    const RRF_RT_REG_SZ: u32 = 2;
    let id = layout_id(hkl)?;
    let key = strings::to_wide_z(&format!(
        r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{id:08x}"
    ));
    let name = strings::to_wide_z(field);
    let mut buf = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let status = crate::advapi32::RegGetValueW(
        HKLM as HANDLE,
        key.as_ptr(),
        name.as_ptr(),
        RRF_RT_REG_SZ,
        std::ptr::null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if status != 0 || bytes as usize > std::mem::size_of_val(&buf) || bytes & 1 != 0 {
        return None;
    }
    Some(strings::read_wide_z(buf.as_ptr(), bytes as usize / 2))
}

pub(super) unsafe fn query(
    hkl: usize,
    field: &str,
    buf: *mut u8,
    capacity: u32,
    wide: bool,
) -> u32 {
    let Some(text) = value(hkl, field) else {
        return 0;
    };
    if capacity == 0 || buf.is_null() {
        return if wide {
            text.encode_utf16().count()
        } else {
            text.len()
        } as u32;
    }
    if wide {
        let count = (text.encode_utf16().count() + 1).min(capacity as usize);
        if !super::blocks::accessible(buf, count * 2, true) {
            return 0;
        }
        strings::write_wide_z(buf.cast(), count, &text) as u32
    } else {
        let name = ansi_prefix(&text, capacity as usize - 1);
        if !super::blocks::accessible(buf, name.len() + 1, true) {
            return 0;
        }
        strings::write_ansi_z(buf, capacity as usize, name) as u32
    }
}
