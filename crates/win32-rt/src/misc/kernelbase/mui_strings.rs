//! KernelBase MUI language info and localized string resource entry points.
//!
//! Prototypes and semantics follow Microsoft Learn `winnls.h`
//! (`GetUILanguageInfo`, `LoadStringByReference`) and Windows Vista+ /
//! ReactOS `kernelbase.dll` (`LoadStringBaseExW`).

use crate::kernel32::{file, guest, module, process, string};
use crate::strings::to_wide_z;
use crate::types::{err, BOOL, FALSE, HINSTANCE, LPCWSTR, LPWSTR, TRUE};

const MUI_LANGUAGE_ID: u32 = 0x04;
const MUI_LANGUAGE_NAME: u32 = 0x08;
const MUI_FULL_LANGUAGE: u32 = 0x01;
const MUI_LANGUAGE_INSTALLED: u32 = 0x20;
const MUI_LANGUAGE_LICENSED: u32 = 0x40;

const MUI_FORMAT_REG_COMPAT: u32 = 0x0001;
const MUI_FORMAT_INF_COMPAT: u32 = 0x0002;
const MUI_VERIFY_FILE_EXISTS: u32 = 0x0004;
const MUI_SKIP_STRING_CACHE: u32 = 0x0008;
const MUI_IMMUTABLE_LOOKUP: u32 = 0x0010;
const LOAD_REF_VALID_FLAGS: u32 = MUI_FORMAT_REG_COMPAT
    | MUI_FORMAT_INF_COMPAT
    | MUI_VERIFY_FILE_EXISTS
    | MUI_SKIP_STRING_CACHE
    | MUI_IMMUTABLE_LOOKUP;

const RT_STRING: usize = 6;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

unsafe fn read_multi_wide(src: LPCWSTR, max_units: usize) -> Result<Vec<String>, u32> {
    if src.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut entries = Vec::new();
    let mut cur = Vec::new();
    let mut offset = 0usize;
    while offset < max_units {
        let bytes = guest::read::<2>(src.cast::<u8>().wrapping_add(offset * 2))?;
        let unit = u16::from_le_bytes(bytes);
        offset += 1;
        if unit == 0 {
            if cur.is_empty() {
                if entries.is_empty() {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                return Ok(entries);
            }
            let text = String::from_utf16(&cur).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
            entries.push(text);
            cur.clear();
        } else {
            cur.push(unit);
        }
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

fn resolve_ui_entry(entry: &str, use_id: bool) -> Option<string::ResolvedLocale> {
    if use_id {
        if entry.is_empty() || entry.len() > 4 || !entry.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let langid = u16::from_str_radix(entry, 16).ok()?;
        if langid == 0 {
            return None;
        }
        string::resolve_lcid(u32::from(langid))
    } else {
        string::resolve_locale_tag(entry)
    }
}

pub unsafe extern "win64" fn GetUILanguageInfo(
    flags: u32,
    language: LPCWSTR,
    fallback_languages: LPWSTR,
    fallback_len: *mut u32,
    attributes: *mut u32,
) -> BOOL {
    let mode = flags & (MUI_LANGUAGE_ID | MUI_LANGUAGE_NAME);
    if flags & !(MUI_LANGUAGE_ID | MUI_LANGUAGE_NAME) != 0
        || mode == (MUI_LANGUAGE_ID | MUI_LANGUAGE_NAME)
    {
        return guest::fail(err::ERROR_INVALID_FLAGS);
    }
    if language.is_null() || attributes.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(attributes, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    if !fallback_languages.is_null() && fallback_len.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let cap = if !fallback_len.is_null() {
        let cap = match guest::read::<4>(fallback_len.cast()) {
            Ok(bytes) => u32::from_le_bytes(bytes),
            Err(code) => return guest::fail(code),
        };
        if !guest::writable(fallback_len, 4) {
            return guest::fail(err::ERROR_NOACCESS);
        }
        if cap > 0 && fallback_languages.is_null() {
            return guest::fail(err::ERROR_INVALID_PARAMETER);
        }
        if cap > 0 {
            let Some(bytes) = (cap as usize).checked_mul(2) else {
                return guest::fail(err::ERROR_INVALID_PARAMETER);
            };
            if !guest::writable(fallback_languages, bytes) {
                return guest::fail(err::ERROR_NOACCESS);
            }
        }
        Some(cap)
    } else {
        None
    };

    let entries = match read_multi_wide(language, 4096) {
        Ok(entries) => entries,
        Err(code) => return guest::fail(code),
    };
    let use_id = mode == MUI_LANGUAGE_ID;
    let Some(primary) = resolve_ui_entry(&entries[0], use_id) else {
        return guest::fail(err::ERROR_FILE_NOT_FOUND);
    };
    let installed = string::installed_ui_languages()
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&primary.bcp47));
    if !installed {
        return guest::fail(err::ERROR_FILE_NOT_FOUND);
    }
    // Every installed locale in this runtime is exposed as a fully localized
    // language with no fallback chain. Extra fallback entries on a full
    // language fail with ERROR_FILE_NOT_FOUND (STATUS_OBJECT_NAME_NOT_FOUND).
    if entries.len() > 1 {
        return guest::fail(err::ERROR_FILE_NOT_FOUND);
    }

    let attrs = MUI_FULL_LANGUAGE | MUI_LANGUAGE_INSTALLED | MUI_LANGUAGE_LICENSED;
    if let Some(cap) = cap {
        const EMPTY_MULTI_SZ_LEN: u32 = 2;
        if fallback_languages.is_null() {
            if let Err(code) = guest::write(fallback_len, &EMPTY_MULTI_SZ_LEN.to_le_bytes())
                .and_then(|_| guest::write(attributes, &attrs.to_le_bytes()))
            {
                return guest::fail(code);
            }
            return TRUE;
        }
        if cap < EMPTY_MULTI_SZ_LEN {
            let _ = guest::write(fallback_len, &EMPTY_MULTI_SZ_LEN.to_le_bytes());
            return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if let Err(code) = guest::write(fallback_languages, &[0u8; 4])
            .and_then(|_| guest::write(fallback_len, &EMPTY_MULTI_SZ_LEN.to_le_bytes()))
            .and_then(|_| guest::write(attributes, &attrs.to_le_bytes()))
        {
            return guest::fail(code);
        }
        return TRUE;
    }

    if let Err(code) = guest::write(attributes, &attrs.to_le_bytes()) {
        return guest::fail(code);
    }
    TRUE
}

unsafe fn find_string_entry(
    hinstance: HINSTANCE,
    u_id: u32,
    w_language: u16,
) -> Result<(*const u16, usize), u32> {
    let block_id = ((u_id >> 4) as usize).wrapping_add(1);
    let index = (u_id & 0x0f) as usize;
    if block_id == 0 || block_id > 0xffff {
        return Err(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    if hinstance.is_null() && crate::try_loader().is_none() {
        return Err(err::ERROR_RESOURCE_TYPE_NOT_FOUND);
    }
    let hres = module::FindResourceExW(
        hinstance,
        RT_STRING as LPCWSTR,
        block_id as LPCWSTR,
        w_language,
    );
    if hres.is_null() {
        return Err(crate::teb::last_error());
    }
    let byte_size = module::SizeofResource(hinstance, hres) as usize;
    let hglob = module::LoadResource(hinstance, hres);
    if hglob.is_null() {
        return Err(err::ERROR_RESOURCE_DATA_NOT_FOUND);
    }
    let ptr = module::LockResource(hglob) as *const u8;
    if ptr.is_null() || byte_size < 2 {
        return Err(err::ERROR_RESOURCE_DATA_NOT_FOUND);
    }

    let mut off = 0usize;
    let mut str_ptr: *const u16 = std::ptr::null();
    let mut str_len = 0usize;
    for i in 0..=index {
        let after_len = off.checked_add(2).ok_or(err::ERROR_INVALID_DATA)?;
        if after_len > byte_size {
            return Err(err::ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        let len_bytes = guest::read::<2>(ptr.wrapping_add(off))?;
        let entry_len = u16::from_le_bytes(len_bytes) as usize;
        off = after_len;
        let entry_bytes = entry_len.checked_mul(2).ok_or(err::ERROR_INVALID_DATA)?;
        let after_str = off.checked_add(entry_bytes).ok_or(err::ERROR_INVALID_DATA)?;
        if after_str > byte_size {
            return Err(err::ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        if i == index {
            str_ptr = ptr.wrapping_add(off).cast::<u16>();
            str_len = entry_len;
        }
        off = after_str;
    }
    Ok((str_ptr, str_len))
}

unsafe fn clear_load_string_output(lp_buffer: LPWSTR, cch_buffer_max: i32) {
    if cch_buffer_max > 0 {
        let _ = guest::write(lp_buffer, &[0u8; 2]);
    } else {
        let _ = guest::write(lp_buffer, &0usize.to_le_bytes());
    }
}

pub unsafe extern "win64" fn LoadStringBaseExW(
    hinstance: HINSTANCE,
    u_id: u32,
    lp_buffer: LPWSTR,
    cch_buffer_max: i32,
    w_language: u16,
) -> i32 {
    if lp_buffer.is_null() || cch_buffer_max < 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let out_bytes = if cch_buffer_max == 0 {
        std::mem::size_of::<usize>()
    } else {
        match (cch_buffer_max as usize).checked_mul(2) {
            Some(n) => n,
            None => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return 0;
            }
        }
    };
    if !guest::writable(lp_buffer, out_bytes) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }

    let (str_ptr, str_len) = match find_string_entry(hinstance, u_id, w_language) {
        Ok(entry) => entry,
        Err(code) => {
            clear_load_string_output(lp_buffer, cch_buffer_max);
            crate::teb::set_last_error(code);
            return 0;
        }
    };

    if cch_buffer_max == 0 {
        if str_len == 0 {
            clear_load_string_output(lp_buffer, 0);
            crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
            return 0;
        }
        let addr = str_ptr as usize;
        if let Err(code) = guest::write(lp_buffer, &addr.to_le_bytes()) {
            crate::teb::set_last_error(code);
            return 0;
        }
        return str_len.min(i32::MAX as usize) as i32;
    }

    if str_len == 0 {
        clear_load_string_output(lp_buffer, cch_buffer_max);
        crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    }
    let copy_len = str_len.min((cch_buffer_max - 1) as usize);
    let mut out = Vec::with_capacity((copy_len + 1) * 2);
    for i in 0..copy_len {
        let bytes = match guest::read::<2>(str_ptr.cast::<u8>().wrapping_add(i * 2)) {
            Ok(b) => b,
            Err(code) => {
                clear_load_string_output(lp_buffer, cch_buffer_max);
                crate::teb::set_last_error(code);
                return 0;
            }
        };
        out.extend_from_slice(&bytes);
    }
    out.extend_from_slice(&[0, 0]);
    if let Err(code) = guest::write(lp_buffer, &out) {
        crate::teb::set_last_error(code);
        return 0;
    }
    copy_len as i32
}

fn parse_indirect_reference(source: &str) -> Option<(String, u32)> {
    let (raw_module, locator) = source.strip_prefix('@')?.rsplit_once(',')?;
    if raw_module.is_empty() || raw_module.starts_with('{') {
        return None;
    }
    let number = match locator.split_once(';') {
        Some((number, suffix)) => {
            suffix.strip_prefix('v')?.parse::<u32>().ok()?;
            number
        }
        None => locator,
    };
    let index = number.trim().parse::<i32>().ok()?;
    if index >= 0 {
        return None;
    }
    let id = index.unsigned_abs();
    if id > 0xffff {
        return None;
    }
    Some((process::expand_env(raw_module), id))
}

fn is_absolute_win_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.first().is_some_and(|&b| b == b'\\' || b == b'/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

pub unsafe extern "win64" fn LoadStringByReference(
    flags: u32,
    language: LPCWSTR,
    source_string: LPCWSTR,
    buffer: LPWSTR,
    cch_buffer: u32,
    directory: LPCWSTR,
    cch_out: *mut u32,
) -> BOOL {
    if flags & !LOAD_REF_VALID_FLAGS != 0
        || (flags & (MUI_FORMAT_REG_COMPAT | MUI_FORMAT_INF_COMPAT))
            == (MUI_FORMAT_REG_COMPAT | MUI_FORMAT_INF_COMPAT)
    {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if source_string.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if buffer.is_null() && (cch_buffer > 0 || cch_out.is_null()) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !cch_out.is_null() && !guest::writable(cch_out, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    if !buffer.is_null() && cch_buffer > 0 {
        let Some(bytes) = (cch_buffer as usize).checked_mul(2) else {
            return guest::fail(err::ERROR_INVALID_PARAMETER);
        };
        if !guest::writable(buffer, bytes) {
            return guest::fail(err::ERROR_NOACCESS);
        }
    }

    let source_units = match guest::wide(source_string, 32768) {
        Ok(units) => units,
        Err(code) => return guest::fail(code),
    };
    let Ok(source) = String::from_utf16(&source_units) else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };

    let lang_id = if !language.is_null() {
        let lang_units = match guest::wide(language, 256) {
            Ok(units) => units,
            Err(code) => return guest::fail(code),
        };
        if lang_units.is_empty() {
            0u16
        } else {
            let Ok(tag) = String::from_utf16(&lang_units) else {
                return guest::fail(err::ERROR_INVALID_PARAMETER);
            };
            let Some(resolved) = string::resolve_locale_tag(&tag) else {
                return guest::fail(err::ERROR_INVALID_PARAMETER);
            };
            resolved.lcid as u16
        }
    } else {
        0u16
    };

    let dir_str = if !directory.is_null() {
        let dir_units = match guest::wide(directory, 32768) {
            Ok(units) => units,
            Err(code) => return guest::fail(code),
        };
        let Ok(text) = String::from_utf16(&dir_units) else {
            return guest::fail(err::ERROR_INVALID_PARAMETER);
        };
        Some(text)
    } else {
        None
    };

    let Some((mut module_path, id)) = parse_indirect_reference(&source) else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    if let Some(dir) = dir_str.filter(|d| !d.is_empty()) {
        if !is_absolute_win_path(&module_path) {
            let trimmed = dir.trim_end_matches(['\\', '/']);
            module_path = format!("{trimmed}\\{module_path}");
        }
    }

    if flags & MUI_VERIFY_FILE_EXISTS != 0 {
        let wide_path = to_wide_z(&module_path);
        if file::GetFileAttributesW(wide_path.as_ptr()) == INVALID_FILE_ATTRIBUTES {
            return guest::fail(err::ERROR_FILE_NOT_FOUND);
        }
    }
    if crate::try_loader().is_none() {
        return guest::fail(err::ERROR_MOD_NOT_FOUND);
    }

    let handle = module::load_library(&module_path, module::LOAD_LIBRARY_AS_DATAFILE);
    if handle.is_null() {
        return FALSE;
    }

    let entry = find_string_entry(handle, id, lang_id).or_else(|e| {
        if lang_id != 0 {
            find_string_entry(handle, id, 0)
        } else {
            Err(e)
        }
    });
    let units = match entry {
        Ok((str_ptr, str_len)) if str_len > 0 => {
            let mut buf = Vec::with_capacity((str_len + 1) * 2);
            let mut read_err = None;
            for i in 0..str_len {
                match guest::read::<2>(str_ptr.cast::<u8>().wrapping_add(i * 2)) {
                    Ok(b) => buf.extend_from_slice(&b),
                    Err(code) => {
                        read_err = Some(code);
                        break;
                    }
                }
            }
            module::FreeLibrary(handle);
            if let Some(code) = read_err {
                return guest::fail(code);
            }
            buf.extend_from_slice(&[0, 0]);
            buf
        }
        Ok(_) => {
            module::FreeLibrary(handle);
            return guest::fail(err::ERROR_RESOURCE_NAME_NOT_FOUND);
        }
        Err(code) => {
            module::FreeLibrary(handle);
            return guest::fail(code);
        }
    };

    let needed = (units.len() / 2) as u32;
    if !cch_out.is_null() {
        if let Err(code) = guest::write(cch_out, &needed.to_le_bytes()) {
            return guest::fail(code);
        }
    }
    if buffer.is_null() {
        return TRUE;
    }
    if cch_buffer < needed {
        return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if let Err(code) = guest::write(buffer, &units) {
        return guest::fail(code);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use std::ptr::{null, null_mut};

    fn multi_wide(items: &[&str]) -> Vec<u16> {
        let mut out = Vec::new();
        for item in items {
            out.extend(item.encode_utf16());
            out.push(0);
        }
        out.push(0);
        out
    }

    fn build_string_block(slot: usize, text: &str) -> Vec<u8> {
        let mut block = Vec::new();
        for i in 0..16 {
            if i == slot {
                let units: Vec<u16> = text.encode_utf16().collect();
                block.extend_from_slice(&(units.len() as u16).to_le_bytes());
                for u in units {
                    block.extend_from_slice(&u.to_le_bytes());
                }
            } else {
                block.extend_from_slice(&0u16.to_le_bytes());
            }
        }
        block
    }

    // Minimal in-memory PE32+ image with one .rsrc section containing RT_STRING
    // block 2 (string IDs 16..31) in two languages: 0x0409 ("Hello") and 0x040c ("Bonjour").
    fn build_two_lang_pe() -> Vec<u8> {
        let mut img = vec![0u8; 0x3000];
        let put16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        img[0] = b'M';
        img[1] = b'Z';
        put32(&mut img, 60, 64);
        img[64] = b'P';
        img[65] = b'E';
        put16(&mut img, 68, 0x8664); // Machine = AMD64
        put16(&mut img, 70, 1); // NumberOfSections = 1
        put16(&mut img, 84, 240); // SizeOfOptionalHeader
        put16(&mut img, 86, 0x2002); // DLL | EXECUTABLE
        put16(&mut img, 88, 0x20b); // PE32+
        put32(&mut img, 144, 0x3000); // SizeOfImage
        put32(&mut img, 148, 0x1000); // SizeOfHeaders
        put32(&mut img, 196, 16); // NumberOfRvaAndSizes
        // DataDirectory[2] = Resource table at RVA 0x1000, size 0x1000
        put32(&mut img, 216, 0x1000);
        put32(&mut img, 220, 0x1000);
        // Section header #0 at 64 + 24 + 240 = 328
        img[328..333].copy_from_slice(b".rsrc");
        put32(&mut img, 336, 0x1000); // VirtualSize
        put32(&mut img, 340, 0x1000); // VirtualAddress
        put32(&mut img, 344, 0x1000); // SizeOfRawData
        put32(&mut img, 348, 0x1000); // PointerToRawData
        put32(&mut img, 364, 0x4000_0040);

        let r = 0x1000usize;
        // Root dir at r+0 (1 ID entry: type RT_STRING = 6 -> subdir at 0x18)
        put16(&mut img, r + 14, 1);
        put32(&mut img, r + 16, RT_STRING as u32);
        put32(&mut img, r + 20, 0x8000_0018);

        // Name dir at r+0x18 (1 ID entry: block_id = 2 -> subdir at 0x30)
        put16(&mut img, r + 0x18 + 14, 1);
        put32(&mut img, r + 0x18 + 16, 2);
        put32(&mut img, r + 0x18 + 20, 0x8000_0030);

        // Lang dir at r+0x30 (2 ID entries: 0x0409 -> data_entry 0x58, 0x040c -> data_entry 0x68)
        put16(&mut img, r + 0x30 + 14, 2);
        put32(&mut img, r + 0x30 + 16, 0x0409);
        put32(&mut img, r + 0x30 + 20, 0x58);
        put32(&mut img, r + 0x30 + 24, 0x040c);
        put32(&mut img, r + 0x30 + 28, 0x68);

        let en_block = build_string_block(1, "Hello"); // ID 17 = (block 2 - 1)*16 + 1
        let fr_block = build_string_block(1, "Bonjour");
        let en_off = 0x100usize;
        let fr_off = 0x200usize;
        img[r + en_off..r + en_off + en_block.len()].copy_from_slice(&en_block);
        img[r + fr_off..r + fr_off + fr_block.len()].copy_from_slice(&fr_block);

        // Data entry for 0x0409 at r+0x58
        put32(&mut img, r + 0x58, (0x1000 + en_off) as u32);
        put32(&mut img, r + 0x5c, en_block.len() as u32);
        // Data entry for 0x040c at r+0x68
        put32(&mut img, r + 0x68, (0x1000 + fr_off) as u32);
        put32(&mut img, r + 0x6c, fr_block.len() as u32);

        img
    }

    #[test]
    fn ui_language_info_handles_names_ids_fallbacks_and_errors() {
        let en_name = multi_wide(&["en-US"]);
        let en_id = multi_wide(&["0409"]);
        let bogus = multi_wide(&["xx-ZZ"]);
        let extra = multi_wide(&["en-US", "fr-FR"]);
        let mut attrs_box = [0xabu8; 6];
        let mut len_box = [0xcdu8; 6];
        let mut fb_box = [0xeeu8; 10];
        let attrs = attrs_box.as_mut_ptr().wrapping_add(1).cast::<u32>();
        let fb_len = len_box.as_mut_ptr().wrapping_add(1).cast::<u32>();
        let fb = fb_box.as_mut_ptr().wrapping_add(1).cast::<u16>();

        unsafe {
            assert_eq!(
                GetUILanguageInfo(MUI_LANGUAGE_ID | MUI_LANGUAGE_NAME, en_name.as_ptr(), null_mut(), null_mut(), attrs),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            assert_eq!(
                GetUILanguageInfo(MUI_LANGUAGE_NAME, bogus.as_ptr(), null_mut(), null_mut(), attrs),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            assert_eq!(
                GetUILanguageInfo(MUI_LANGUAGE_NAME, extra.as_ptr(), null_mut(), null_mut(), attrs),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // Size query: NULL fallback buffer with *fallback_len == 0 succeeds.
            fb_len.write_unaligned(0);
            assert_eq!(
                GetUILanguageInfo(0, en_name.as_ptr(), null_mut(), fb_len, attrs),
                TRUE
            );
            assert_eq!(fb_len.read_unaligned(), 2);
            assert_eq!(attrs.read_unaligned(), 0x61);

            // Too-small fallback buffer fails with ERROR_INSUFFICIENT_BUFFER.
            fb_len.write_unaligned(1);
            assert_eq!(
                GetUILanguageInfo(MUI_LANGUAGE_ID, en_id.as_ptr(), fb, fb_len, attrs),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(fb_len.read_unaligned(), 2);

            // Sufficient fallback buffer writes double-NUL empty list.
            fb_len.write_unaligned(4);
            assert_eq!(
                GetUILanguageInfo(MUI_LANGUAGE_ID, en_id.as_ptr(), fb, fb_len, attrs),
                TRUE
            );
            assert_eq!(fb_len.read_unaligned(), 2);
            assert_eq!((fb.read_unaligned(), fb.add(1).read_unaligned()), (0, 0));
            assert_eq!(attrs.read_unaligned(), 0x61);
            assert_eq!((attrs_box[0], attrs_box[5], len_box[0], len_box[5]), (0xab, 0xab, 0xcd, 0xcd));
        }
    }

    #[test]
    fn load_string_base_ex_selects_language_and_supports_zero_cap_pointer_mode() {
        let pe = build_two_lang_pe();
        let hmod = pe.as_ptr() as HINSTANCE;
        let mut raw = [0xabu8; 40];
        let dst = raw.as_mut_ptr().wrapping_add(1).cast::<u16>();

        unsafe {
            assert_eq!(LoadStringBaseExW(hmod, 17, null_mut(), 8, 0x0409), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let en_n = LoadStringBaseExW(hmod, 17, dst, 16, 0x0409);
            assert_eq!(en_n, 5);
            let en: Vec<u16> = (0..6).map(|i| dst.add(i).read_unaligned()).collect();
            assert_eq!(en, to_wide_z("Hello"));

            let fr_n = LoadStringBaseExW(hmod, 17, dst, 16, 0x040c);
            assert_eq!(fr_n, 7);
            let fr: Vec<u16> = (0..8).map(|i| dst.add(i).read_unaligned()).collect();
            assert_eq!(fr, to_wide_z("Bonjour"));

            // Truncation copies cchBufferMax - 1 units plus trailing NUL.
            let trunc = LoadStringBaseExW(hmod, 17, dst, 4, 0x040c);
            assert_eq!(trunc, 3);
            let got: Vec<u16> = (0..4).map(|i| dst.add(i).read_unaligned()).collect();
            assert_eq!(got, to_wide_z("Bon"));

            // cchBufferMax == 0 writes read-only resource pointer and returns exact length.
            let mut ptr_box = [0xeeu8; 10];
            let ptr_slot = ptr_box.as_mut_ptr().wrapping_add(1).cast::<LPWSTR>();
            let raw_len = LoadStringBaseExW(hmod, 17, ptr_slot.cast(), 0, 0x040c);
            assert_eq!(raw_len, 7);
            let res_ptr = ptr_slot.cast::<*const u16>().read_unaligned();
            assert!(!res_ptr.is_null());
            let direct: Vec<u16> = (0..7).map(|i| res_ptr.add(i).read_unaligned()).collect();
            assert_eq!(String::from_utf16(&direct).unwrap(), "Bonjour");
            assert_eq!((ptr_box[0], ptr_box[9], raw[0]), (0xee, 0xee, 0xab));

            // Missing language fails cleanly.
            assert_eq!(LoadStringBaseExW(hmod, 17, dst, 16, 0x0407), 0);
            assert_eq!(dst.read_unaligned(), 0);
        }
    }

    #[test]
    fn load_string_by_reference_validates_flags_syntax_and_verify_exists() {
        let bad_literal = to_wide_z("plain text");
        let missing = to_wide_z(r"@Q:\nonexistent-mui\missing.dll,-17");
        let mut out_len = 0u32;
        let mut buf = [0u16; 32];
        unsafe {
            assert_eq!(
                LoadStringByReference(
                    MUI_FORMAT_REG_COMPAT | MUI_FORMAT_INF_COMPAT,
                    null(),
                    missing.as_ptr(),
                    buf.as_mut_ptr(),
                    32,
                    null(),
                    &mut out_len,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                LoadStringByReference(
                    0,
                    null(),
                    bad_literal.as_ptr(),
                    buf.as_mut_ptr(),
                    32,
                    null(),
                    &mut out_len,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                LoadStringByReference(
                    MUI_VERIFY_FILE_EXISTS,
                    null(),
                    missing.as_ptr(),
                    buf.as_mut_ptr(),
                    32,
                    null(),
                    &mut out_len,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }
}
