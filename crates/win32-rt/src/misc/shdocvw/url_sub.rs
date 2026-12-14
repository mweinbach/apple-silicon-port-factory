//! SHDOCVW URL substitution and standard location helpers (`#138`, `#150`, `#151`, `#165`).
//!
//! Ordinal slots follow Wine 12.0-rc2 `dlls/shdocvw/shdocvw.spec` and ReactOS
//! `dll/win32/shdocvw/shdocvw.spec`. Undocumented ABI contracts, flag bitmasks
//! (`0x01`..`0x80`), substitution tokens (`{SUB_*}`), and `_GetStdLocation`
//! registry precedence follow Geoff Chappell's public `SHDOCVW` studies
//! (`urlsubstitution`, `urlsubloadstring`, `urlsubregquery`, `sub`,
//! `getstdlocation`). All registry and resource lookups stay strictly inside
//! the guest-isolated registry and module space.
//! LGPL-2.1-or-later. See `THIRD_PARTY_NOTICES.md`.

use super::*;
use crate::advapi32::{RegDeleteValueW, RegGetValueW};
use crate::kernel32::module::GetModuleHandleW;
use crate::kernel32::string::{GetSystemDefaultLCID, GetUserDefaultLCID, mb_to_wide, wide_to_mb};
use crate::misc::{mlang, shcore, shell32};
use crate::user32::misc::LoadStringW;
use std::ptr::{null_mut, write_unaligned};

const INTERNET_MAX_URL_LENGTH: usize = 0x0824;

const URLSUB_CLSID: u32 = 0x01;
const URLSUB_PRD: u32 = 0x02;
const URLSUB_PVER: u32 = 0x04;
const URLSUB_OS: u32 = 0x08;
const URLSUB_RFC1766: u32 = 0x10;
const URLSUB_OVER: u32 = 0x20;
const URLSUB_OLCID: u32 = 0x40;
const URLSUB_CLCID: u32 = 0x80;
const URLSUB_ALL: u32 = 0xff;

const STDLOC_START_PAGE: u32 = 0x010e;
const STDLOC_SEARCH_PAGE: u32 = 0x010f;
const STDLOC_FIRST_HOME_PAGE_ONCE: u32 = 0x0110;
const STDLOC_FIRST_HOME_PAGE: u32 = 0x0111;
const STDLOC_LOCAL_PAGE: u32 = 0x0112;
const STDLOC_SEARCH_BAR: u32 = 0x0118;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const KEY_SET_VALUE: u32 = 0x0002;

const OS_NT: u32 = 0x01;
const OS_NT4ORGREATER: u32 = 0x03;
const OS_WIN2000ORGREATER: u32 = 0x04;
const OS_XPORGREATER: u32 = 0x12;

const IE_MAIN_KEY: &str = r"Software\Microsoft\Internet Explorer\Main";
const IE_POLICY_MAIN_KEY: &str = r"Software\Policies\Microsoft\Internet Explorer\Main";
const IE_INTL_KEY: &str = r"Software\Microsoft\Internet Explorer\International";

unsafe fn read_reg_string(root: HANDLE, subkey_w: LPCWSTR, value_w: LPCWSTR) -> Option<String> {
    let mut buf = [0u16; INTERNET_MAX_URL_LENGTH];
    let mut byte_len = (buf.len() * 2) as u32;
    let status = RegGetValueW(
        root,
        subkey_w,
        value_w,
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut byte_len,
    );
    if status != ERROR_SUCCESS || byte_len < 2 || byte_len % 2 != 0 {
        return None;
    }
    let count = ((byte_len / 2) as usize).min(buf.len());
    let end = buf[..count].iter().position(|&u| u == 0).unwrap_or(count);
    Some(String::from_utf16_lossy(&buf[..end]))
}

unsafe fn read_reg_string_str(root: HANDLE, subkey: &str, value: &str) -> Option<String> {
    let key_w = strings::to_wide_z(subkey);
    let val_w = strings::to_wide_z(value);
    read_reg_string(root, key_w.as_ptr(), val_w.as_ptr())
}

unsafe fn resolve_os() -> &'static str {
    if shcore::IsOS(OS_NT) != 0 {
        if shcore::IsOS(OS_XPORGREATER) != 0 {
            "N6"
        } else if shcore::IsOS(OS_WIN2000ORGREATER) != 0 {
            "N5"
        } else if shcore::IsOS(OS_NT4ORGREATER) != 0 {
            "N4"
        } else {
            ""
        }
    } else {
        ""
    }
}

unsafe fn resolve_over() -> &'static str {
    if shcore::IsOS(OS_NT) != 0 && shcore::IsOS(OS_XPORGREATER) != 0 {
        "5.1"
    } else {
        ""
    }
}

unsafe fn resolve_rfc1766() -> String {
    if let Some(raw) = read_reg_string_str(HKCU, IE_INTL_KEY, "AcceptLanguage") {
        let head = raw
            .split([',', ';'])
            .next()
            .unwrap_or("")
            .trim();
        // MLang abbreviates some default locales (e.g. fr-FR to fr).
        // Preserve the registry spelling after validating the complete tag.
        if !head.is_empty()
            && head.split('-').all(|part| (1..=8).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_alphanumeric()))
            && crate::kernel32::string::resolve_locale_tag(head).is_some()
        {
            return head.to_string();
        }
    }
    let lcid = GetUserDefaultLCID();
    let mut buf = [0u16; 32];
    if mlang::LcidToRfc1766W(lcid, buf.as_mut_ptr(), buf.len() as i32) == S_OK {
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        let tag = String::from_utf16_lossy(&buf[..end]);
        if !tag.is_empty() {
            return tag;
        }
    }
    String::from("en-us")
}

fn truncate_utf16(s: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut byte_end = 0usize;
    for ch in s.chars() {
        let need = ch.len_utf16();
        if units + need > max_units {
            break;
        }
        units += need;
        byte_end += ch.len_utf8();
    }
    s[..byte_end].to_string()
}

unsafe fn substitute_tokens(input: &str, flags: u32) -> String {
    let max_units = INTERNET_MAX_URL_LENGTH - 1;
    let mut out = truncate_utf16(input, max_units);

    if (flags & URLSUB_PRD) != 0 && out.contains("{SUB_PRD}") {
        out = truncate_utf16(&out.replacen("{SUB_PRD}", "ie", 1), max_units);
    }
    if (flags & URLSUB_PVER) != 0 && out.contains("{SUB_PVER}") {
        out = truncate_utf16(&out.replacen("{SUB_PVER}", "6.0", 1), max_units);
    }
    if (flags & URLSUB_OS) != 0 && out.contains("{SUB_OS}") {
        let os = resolve_os();
        out = truncate_utf16(&out.replacen("{SUB_OS}", os, 1), max_units);
    }
    if (flags & URLSUB_OVER) != 0 && out.contains("{SUB_OVER}") {
        let over = resolve_over();
        out = truncate_utf16(&out.replacen("{SUB_OVER}", over, 1), max_units);
    }
    if (flags & URLSUB_RFC1766) != 0 && out.contains("{SUB_RFC1766}") {
        let lang = resolve_rfc1766();
        out = truncate_utf16(&out.replacen("{SUB_RFC1766}", &lang, 1), max_units);
    }
    if (flags & URLSUB_OLCID) != 0 && out.contains("{SUB_OLCID}") {
        let olcid = format!("0x{:04x}", GetSystemDefaultLCID() & 0xffff);
        out = truncate_utf16(&out.replacen("{SUB_OLCID}", &olcid, 1), max_units);
    }
    if (flags & URLSUB_CLCID) != 0 && out.contains("{SUB_CLCID}") {
        let clcid = format!("0x{:04x}", GetUserDefaultLCID() & 0xffff);
        out = truncate_utf16(&out.replacen("{SUB_CLCID}", &clcid, 1), max_units);
    }
    if (flags & (URLSUB_CLSID | URLSUB_CLCID)) != 0 && out.contains("{SUB_CLSID}") {
        let clsid = format!("0x{:04x}", GetUserDefaultLCID() & 0xffff);
        out = truncate_utf16(&out.replacen("{SUB_CLSID}", &clsid, 1), max_units);
    }

    out
}

unsafe fn write_wide_out(dst: LPWSTR, cap: u32, text: &str) -> HRESULT {
    if dst.is_null() || cap == 0 {
        return E_INVALIDARG;
    }
    let limit = ((cap as usize) - 1).min(INTERNET_MAX_URL_LENGTH - 1);
    let units: Vec<u16> = text.encode_utf16().take(limit).collect();
    if !shell32::accessible(dst, units.len() + 1, true) {
        return E_POINTER;
    }
    for (i, &u) in units.iter().enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(units.len()), 0u16);
    S_OK
}

/// `SHDOCVW.#165` (`URLSubstitution`): resolve enabled `{SUB_*}` placeholders
/// in `lp_url` into `lp_buffer` (supporting overlapping input/output buffers).
pub(super) unsafe extern "win64" fn url_substitution(
    lp_url: LPCWSTR,
    lp_buffer: LPWSTR,
    cch_buffer: u32,
    dw_flags: u32,
) -> HRESULT {
    if lp_url.is_null() || lp_buffer.is_null() || cch_buffer == 0 {
        return E_INVALIDARG;
    }
    if !shell32::accessible(lp_buffer, 1, true) {
        return E_POINTER;
    }
    let raw = match shell32::checked_units(lp_url, INTERNET_MAX_URL_LENGTH) {
        Ok(units) => units,
        Err(_) => return E_POINTER,
    };
    let input = String::from_utf16_lossy(&raw);
    let result = substitute_tokens(&input, dw_flags);
    write_wide_out(lp_buffer, cch_buffer, &result)
}

/// `SHDOCVW.#138` (`URLSubLoadString`): load a Unicode string resource from
/// `h_instance` (or `shdocvw.dll` when NULL) and resolve enabled `{SUB_*}`
/// substitutions into `lp_buffer`.
pub(super) unsafe extern "win64" fn url_sub_load_string(
    h_instance: HINSTANCE,
    u_id: u32,
    lp_buffer: LPWSTR,
    cch_buffer: u32,
    dw_flags: u32,
) -> HRESULT {
    if lp_buffer.is_null() || cch_buffer == 0 {
        return E_INVALIDARG;
    }
    if !shell32::accessible(lp_buffer, 1, true) {
        return E_POINTER;
    }
    let inst = if h_instance.is_null() {
        let name = strings::to_wide_z("shdocvw.dll");
        let h = GetModuleHandleW(name.as_ptr());
        if h.is_null() {
            return E_FAIL;
        }
        h
    } else {
        h_instance
    };
    let mut scratch = [0u16; INTERNET_MAX_URL_LENGTH];
    let loaded = LoadStringW(inst, u_id, scratch.as_mut_ptr(), scratch.len() as i32);
    if loaded <= 0 {
        return E_FAIL;
    }
    let len = (loaded as usize).min(scratch.len().saturating_sub(1));
    let input = String::from_utf16_lossy(&scratch[..len]);
    let result = substitute_tokens(&input, dw_flags);
    write_wide_out(lp_buffer, cch_buffer, &result)
}

/// `SHDOCVW.#151` (`URLSubRegQueryA`): read a string value from `HKCU` then
/// `HKLM` (when `f_use_hkcu != 0`) or `HKLM` only, resolve `{SUB_*}`
/// substitutions, and write an ANSI string into `lp_buffer`.
pub(super) unsafe extern "win64" fn url_sub_reg_query_a(
    psz_key: LPCSTR,
    psz_value: LPCSTR,
    f_use_hkcu: BOOL,
    lp_buffer: LPSTR,
    n_buffer_max: u32,
    dw_flags: u32,
) -> HRESULT {
    if psz_key.is_null() || lp_buffer.is_null() || n_buffer_max == 0 {
        return E_INVALIDARG;
    }
    if !shell32::accessible(lp_buffer, 1, true) {
        return E_POINTER;
    }
    let key_bytes = match shell32::checked_units(psz_key, INTERNET_MAX_URL_LENGTH) {
        Ok(b) if b.len() < INTERNET_MAX_URL_LENGTH => b,
        Ok(_) => return E_INVALIDARG,
        Err(_) => return E_POINTER,
    };
    let Ok(mut key_w) = mb_to_wide(0, 0, &key_bytes) else {
        return E_INVALIDARG;
    };
    key_w.push(0);

    let val_w = if psz_value.is_null() {
        vec![0u16]
    } else {
        let val_bytes = match shell32::checked_units(psz_value, INTERNET_MAX_URL_LENGTH) {
            Ok(b) if b.len() < INTERNET_MAX_URL_LENGTH => b,
            Ok(_) => return E_INVALIDARG,
            Err(_) => return E_POINTER,
        };
        let Ok(mut w) = mb_to_wide(0, 0, &val_bytes) else {
            return E_INVALIDARG;
        };
        w.push(0);
        w
    };

    let raw = if f_use_hkcu != FALSE {
        read_reg_string(HKCU, key_w.as_ptr(), val_w.as_ptr())
            .or_else(|| read_reg_string(HKLM, key_w.as_ptr(), val_w.as_ptr()))
    } else {
        read_reg_string(HKLM, key_w.as_ptr(), val_w.as_ptr())
    };
    let Some(raw) = raw else {
        return E_FAIL;
    };

    let substituted = substitute_tokens(&raw, dw_flags);
    let wide_units: Vec<u16> = substituted.encode_utf16().collect();
    let ansi = wide_to_mb(0, 0, &wide_units, None)
        .map(|(b, _)| b)
        .unwrap_or_else(|_| substituted.as_bytes().to_vec());
    let copy_len = ansi
        .len()
        .min(((n_buffer_max as usize) - 1).min(INTERNET_MAX_URL_LENGTH - 1));
    if !shell32::accessible(lp_buffer, copy_len + 1, true) {
        return E_POINTER;
    }
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(ansi.as_ptr(), lp_buffer, copy_len);
    }
    write_unaligned(lp_buffer.add(copy_len), 0u8);
    S_OK
}

unsafe fn query_start_page() -> Option<String> {
    for &(root, key) in &[
        (HKLM, IE_POLICY_MAIN_KEY),
        (HKCU, IE_POLICY_MAIN_KEY),
        (HKCU, IE_MAIN_KEY),
        (HKLM, IE_MAIN_KEY),
    ] {
        if let Some(s) = read_reg_string_str(root, key, "Start Page") {
            return Some(s);
        }
    }
    None
}

unsafe fn query_main_value(name: &str) -> Option<(HANDLE, String)> {
    for &root in &[HKCU, HKLM] {
        if let Some(s) = read_reg_string_str(root, IE_MAIN_KEY, name) {
            return Some((root, s));
        }
    }
    None
}

/// `SHDOCVW.#150` (`_GetStdLocation`): query a standard Internet Explorer
/// location (`Start Page`, `Search Page`, `First Home Page`, `Local Page`, or
/// `Search Bar`) from the guest registry, resolve `{SUB_*}` tokens, guard
/// `about:home`, canonicalize, and consume `First Home Page` on `0x0110`.
pub(super) unsafe extern "win64" fn get_std_location(
    psz_buffer: LPWSTR,
    cch_buffer: u32,
    dw_location: u32,
) -> HRESULT {
    if psz_buffer.is_null() || cch_buffer == 0 {
        return E_INVALIDARG;
    }
    if !shell32::accessible(psz_buffer, 1, true) {
        return E_POINTER;
    }

    let found: Option<(String, bool, Option<HANDLE>)> = match dw_location {
        STDLOC_SEARCH_PAGE => query_main_value("Search Page").map(|(_, s)| (s, false, None)),
        STDLOC_LOCAL_PAGE => query_main_value("Local Page").map(|(_, s)| (s, false, None)),
        STDLOC_SEARCH_BAR => query_main_value("Search Bar").map(|(_, s)| (s, false, None)),
        STDLOC_FIRST_HOME_PAGE_ONCE => match query_main_value("First Home Page") {
            Some((root, s)) => Some((s, false, Some(root))),
            None => query_start_page().map(|s| (s, true, None)),
        },
        STDLOC_FIRST_HOME_PAGE => match query_main_value("First Home Page") {
            Some((_, s)) => Some((s, false, None)),
            None => query_start_page().map(|s| (s, true, None)),
        },
        STDLOC_START_PAGE => query_start_page().map(|s| (s, true, None)),
        _ => query_start_page().map(|s| (s, true, None)),
    };
    let Some((raw, is_start_page, delete_first_home_root)) = found else {
        return E_FAIL;
    };

    let mut resolved = substitute_tokens(&raw, URLSUB_ALL);
    if is_start_page && resolved.trim().eq_ignore_ascii_case("about:home") {
        resolved = String::from("about:blank");
    }

    let in_w = strings::to_wide_z(&resolved);
    let mut scratch = [0u16; INTERNET_MAX_URL_LENGTH];
    let mut cap = scratch.len() as u32;
    if ParseURLFromOutsideSourceW(in_w.as_ptr(), scratch.as_mut_ptr(), &mut cap, null_mut())
        == FALSE
    {
        return E_FAIL;
    }
    let canon_len = (cap as usize).min(scratch.len().saturating_sub(1));
    if (cch_buffer as usize) <= canon_len {
        return E_FAIL;
    }
    if !shell32::accessible(psz_buffer, canon_len + 1, true) {
        return E_POINTER;
    }
    for (i, &u) in scratch[..canon_len].iter().enumerate() {
        write_unaligned(psz_buffer.add(i), u);
    }
    write_unaligned(psz_buffer.add(canon_len), 0u16);

    if let Some(root) = delete_first_home_root {
        let mut hkey: HANDLE = null_mut();
        let main_w = strings::to_wide_z(IE_MAIN_KEY);
        if RegOpenKeyExW(root, main_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) == ERROR_SUCCESS {
            let val_w = strings::to_wide_z("First Home Page");
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegSetValueExW};
    use std::ptr::{null, read_unaligned};

    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, name: &str, value: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let wide = strings::to_wide_z(value);
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn set_reg_dword(root: HANDLE, subkey: &str, name: &str, value: u32) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let bytes = value.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_value(root: HANDLE, subkey: &str, name: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, name_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    fn build_pe_with_string_block(block_id: u16, entries: [&str; 16]) -> Vec<u8> {
        const NT_OFF: usize = 0x80;
        const RSRC_RVA: usize = 0x1000;
        let mut img = vec![0u8; 0x3000];
        let wr16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let wr32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        wr16(&mut img, 0, 0x5a4d);
        wr32(&mut img, 0x3c, NT_OFF as u32);
        wr32(&mut img, NT_OFF, 0x0000_4550);
        wr16(&mut img, NT_OFF + 4, 0x8664);
        wr16(&mut img, NT_OFF + 6, 1);
        wr16(&mut img, NT_OFF + 20, 240);
        wr16(&mut img, NT_OFF + 22, 0x2022);
        let opt = NT_OFF + 0x18;
        wr16(&mut img, opt, 0x020b);
        wr32(&mut img, opt + 32, 0x1000);
        wr32(&mut img, opt + 36, 0x0200);
        wr32(&mut img, opt + 60, 0x0200);
        let image_size = img.len();
        wr32(&mut img, opt + 56, image_size as u32);
        wr32(&mut img, opt + 108, 16);
        wr32(&mut img, opt + 112 + 2 * 8, RSRC_RVA as u32);
        wr32(&mut img, opt + 112 + 2 * 8 + 4, 0x2000);

        let sec = opt + 240;
        img[sec..sec + 5].copy_from_slice(b".rsrc");
        wr32(&mut img, sec + 8, (image_size - RSRC_RVA) as u32);
        wr32(&mut img, sec + 12, RSRC_RVA as u32);
        wr32(&mut img, sec + 16, 0x2000);
        wr32(&mut img, sec + 20, 0x0200);
        wr32(&mut img, sec + 36, 0x4000_0040);

        // Root dir -> type dir (RT_STRING = 6) -> lang dir (0x0409) -> data entry.
        wr16(&mut img, RSRC_RVA + 14, 1);
        wr32(&mut img, RSRC_RVA + 16, 6);
        wr32(&mut img, RSRC_RVA + 20, 0x8000_0020);
        wr16(&mut img, RSRC_RVA + 0x20 + 14, 1);
        wr32(&mut img, RSRC_RVA + 0x20 + 16, block_id as u32);
        wr32(&mut img, RSRC_RVA + 0x20 + 20, 0x8000_0040);
        wr16(&mut img, RSRC_RVA + 0x40 + 14, 1);
        wr32(&mut img, RSRC_RVA + 0x40 + 16, 0x0409);
        wr32(&mut img, RSRC_RVA + 0x40 + 20, 0x60);

        let mut payload = Vec::new();
        for s in entries {
            let units: Vec<u16> = s.encode_utf16().collect();
            payload.extend_from_slice(&(units.len() as u16).to_le_bytes());
            for u in units {
                payload.extend_from_slice(&u.to_le_bytes());
            }
        }
        let data_rva = RSRC_RVA + 0x80;
        img[data_rva..data_rva + payload.len()].copy_from_slice(&payload);
        wr32(&mut img, RSRC_RVA + 0x60, data_rva as u32);
        wr32(&mut img, RSRC_RVA + 0x64, payload.len() as u32);
        img
    }

    #[test]
    fn url_substitution_flags_overlap_unaligned_and_negative_checks() {
        unsafe {
            // Ordinal-only registration check for #138, #150, #151, #165, #189, #190.
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 138),
                Some(url_sub_load_string as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "URLSubLoadString").is_none());
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 150),
                Some(get_std_location as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "_GetStdLocation").is_none());
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 151),
                Some(url_sub_reg_query_a as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "URLSubRegQueryA").is_none());
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 165),
                Some(url_substitution as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "URLSubstitution").is_none());
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 189),
                crate::lookup_ordinal("shdocvw.dll", 148)
            );
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 190),
                Some(crate::misc::shlwapi::SHRunIndirectRegClientCommand as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "SHRunIndirectRegClientCommandForward").is_none());

            // Negative argument checks.
            let mut out = [0xbeefu16; 64];
            let tmpl = strings::to_wide_z("https://example.invalid/{SUB_PRD}");
            assert_eq!(url_substitution(null(), out.as_mut_ptr(), 64, URLSUB_ALL), E_INVALIDARG);
            assert_eq!(url_substitution(tmpl.as_ptr(), null_mut(), 64, URLSUB_ALL), E_INVALIDARG);
            assert_eq!(url_substitution(tmpl.as_ptr(), out.as_mut_ptr(), 0, URLSUB_ALL), E_INVALIDARG);
            assert_eq!(out[0], 0xbeef);

            // Selective flags + first-occurrence-only replacement.
            let dup = strings::to_wide_z(
                "https://example.invalid/?a={SUB_PRD}&b={SUB_PRD}&v={SUB_PVER}&os={SUB_OS}&ov={SUB_OVER}",
            );
            assert_eq!(
                url_substitution(dup.as_ptr(), out.as_mut_ptr(), 64, URLSUB_PRD | URLSUB_OS),
                S_OK
            );
            // Truncation to 63 chars + NUL when output buffer is 64 chars.
            let got = strings::from_wide(out.as_ptr());
            assert!(got.starts_with("https://example.invalid/?a=ie&b={SUB_PRD}&v={SUB_PVER}&os=N6"));

            // Full substitution with AcceptLanguage RFC1766 override and unaligned buffer.
            set_reg_sz(HKCU, IE_INTL_KEY, "AcceptLanguage", "fr-FR,en-US;q=0.5");
            let full = strings::to_wide_z(
                "https://example.invalid/?p={SUB_PRD}&v={SUB_PVER}&os={SUB_OS}&ov={SUB_OVER}&l={SUB_RFC1766}&c={SUB_CLCID}&o={SUB_OLCID}&s={SUB_CLSID}",
            );
            let mut raw = [0x5au8; 512];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(url_substitution(full.as_ptr(), unaligned, 240, URLSUB_ALL), S_OK);
            let expected_u = format!("0x{:04x}", GetUserDefaultLCID() & 0xffff);
            let expected_s = format!("0x{:04x}", GetSystemDefaultLCID() & 0xffff);
            let expected = format!(
                "https://example.invalid/?p=ie&v=6.0&os=N6&ov=5.1&l=fr-FR&c={expected_u}&o={expected_s}&s={expected_u}"
            );
            assert_eq!(strings::from_wide(unaligned), expected);
            assert_eq!(raw[0], 0x5a);
            assert_eq!(read_unaligned(unaligned.add(expected.len())), 0);
            del_reg_value(HKCU, IE_INTL_KEY, "AcceptLanguage");

            // In-place overlapping buffer (lp_url == lp_buffer).
            let mut inplace = [0u16; 64];
            let src = strings::to_wide_z("https://example.invalid/{SUB_PRD}/{SUB_PVER}");
            inplace[..src.len()].copy_from_slice(&src);
            assert_eq!(
                url_substitution(inplace.as_ptr(), inplace.as_mut_ptr(), 64, URLSUB_PRD | URLSUB_PVER),
                S_OK
            );
            assert_eq!(
                strings::from_wide(inplace.as_ptr()),
                "https://example.invalid/ie/6.0"
            );
        }
    }

    #[test]
    fn url_sub_reg_query_a_and_get_std_location_roundtrip() {
        unsafe {
            let subkey = r"Software\PortFactoryTest\ShdocvwUrlSub";
            let key_a = b"Software\\PortFactoryTest\\ShdocvwUrlSub\0";
            let val_a = b"Template\0";
            let bad_val_a = b"NotAString\0";
            del_reg_value(HKCU, subkey, "Template");
            del_reg_value(HKLM, subkey, "Template");
            del_reg_value(HKCU, subkey, "NotAString");

            // Negative checks.
            let mut abuf = [0x33u8; 128];
            assert_eq!(
                url_sub_reg_query_a(null(), val_a.as_ptr(), TRUE, abuf.as_mut_ptr(), 128, URLSUB_ALL),
                E_INVALIDARG
            );
            assert_eq!(
                url_sub_reg_query_a(key_a.as_ptr(), val_a.as_ptr(), TRUE, null_mut(), 128, URLSUB_ALL),
                E_INVALIDARG
            );
            assert_eq!(
                url_sub_reg_query_a(key_a.as_ptr(), val_a.as_ptr(), TRUE, abuf.as_mut_ptr(), 0, URLSUB_ALL),
                E_INVALIDARG
            );
            assert_eq!(
                url_sub_reg_query_a(key_a.as_ptr(), val_a.as_ptr(), TRUE, abuf.as_mut_ptr(), 128, URLSUB_ALL),
                E_FAIL
            );
            assert_eq!(abuf[0], 0x33);

            // Non-string registry value fails cleanly.
            set_reg_dword(HKCU, subkey, "NotAString", 42);
            assert_eq!(
                url_sub_reg_query_a(key_a.as_ptr(), bad_val_a.as_ptr(), TRUE, abuf.as_mut_ptr(), 128, URLSUB_ALL),
                E_FAIL
            );
            del_reg_value(HKCU, subkey, "NotAString");

            // HKCU vs HKLM precedence controlled by fUseHKCU.
            set_reg_sz(HKLM, subkey, "Template", "https://hklm.invalid/{SUB_PRD}/{SUB_PVER}");
            set_reg_sz(HKCU, subkey, "Template", "https://hkcu.invalid/{SUB_PRD}/{SUB_OS}");
            assert_eq!(
                url_sub_reg_query_a(
                    key_a.as_ptr(),
                    val_a.as_ptr(),
                    TRUE,
                    abuf.as_mut_ptr().add(1),
                    120,
                    URLSUB_PRD | URLSUB_OS,
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(abuf.as_ptr().add(1)), "https://hkcu.invalid/ie/N6");
            assert_eq!(abuf[0], 0x33);

            assert_eq!(
                url_sub_reg_query_a(
                    key_a.as_ptr(),
                    val_a.as_ptr(),
                    FALSE,
                    abuf.as_mut_ptr(),
                    128,
                    URLSUB_PRD | URLSUB_PVER,
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(abuf.as_ptr()), "https://hklm.invalid/ie/6.0");
            del_reg_value(HKCU, subkey, "Template");
            del_reg_value(HKLM, subkey, "Template");

            // _GetStdLocation (#150): Start Page precedence, about:home guard, First Home Page once.
            for &root in &[HKLM, HKCU] {
                del_reg_value(root, IE_POLICY_MAIN_KEY, "Start Page");
                del_reg_value(root, IE_MAIN_KEY, "Start Page");
                del_reg_value(root, IE_MAIN_KEY, "First Home Page");
                del_reg_value(root, IE_MAIN_KEY, "Search Page");
            }
            let mut wbuf = [0x4444u16; 128];
            assert_eq!(get_std_location(null_mut(), 128, STDLOC_START_PAGE), E_INVALIDARG);
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 0, STDLOC_START_PAGE), E_INVALIDARG);
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_START_PAGE), E_FAIL);
            assert_eq!(wbuf[0], 0x4444);

            // Start Page circular guard: about:home -> about:blank.
            set_reg_sz(HKCU, IE_MAIN_KEY, "Start Page", "about:home");
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_START_PAGE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "about:blank");

            // Short buffer fails cleanly.
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 4, STDLOC_START_PAGE), E_FAIL);

            // Policy Start Page overrides Main Start Page and resolves substitutions.
            set_reg_sz(
                HKLM,
                IE_POLICY_MAIN_KEY,
                "Start Page",
                "policy.invalid/{SUB_PRD}/{SUB_PVER}",
            );
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_START_PAGE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "http://policy.invalid/ie/6.0");

            // First Home Page once (0x0110) consumes HKCU first, then HKLM, then falls back.
            set_reg_sz(HKCU, IE_MAIN_KEY, "First Home Page", "https://first-hkcu.invalid/{SUB_OS}");
            set_reg_sz(HKLM, IE_MAIN_KEY, "First Home Page", "https://first-hklm.invalid/{SUB_OVER}");
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_FIRST_HOME_PAGE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "https://first-hkcu.invalid/N6");
            // 0x0111 did not delete it; 0x0110 deletes HKCU entry only.
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_FIRST_HOME_PAGE_ONCE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "https://first-hkcu.invalid/N6");
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_FIRST_HOME_PAGE_ONCE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "https://first-hklm.invalid/5.1");
            // Both consumed -> falls back to Start Page.
            assert_eq!(get_std_location(wbuf.as_mut_ptr(), 128, STDLOC_FIRST_HOME_PAGE_ONCE), S_OK);
            assert_eq!(strings::from_wide(wbuf.as_ptr()), "http://policy.invalid/ie/6.0");

            for &root in &[HKLM, HKCU] {
                del_reg_value(root, IE_POLICY_MAIN_KEY, "Start Page");
                del_reg_value(root, IE_MAIN_KEY, "Start Page");
                del_reg_value(root, IE_MAIN_KEY, "First Home Page");
            }
        }
    }

    #[test]
    fn url_sub_load_string_loads_resource_and_substitutes() {
        let mut blk = [""; 16];
        blk[1] = "https://res.invalid/{SUB_PRD}/{SUB_OS}";
        let img = build_pe_with_string_block(2, blk);

        unsafe {
            let hmod = img.as_ptr() as HINSTANCE;
            let mut wbuf = [0x7777u16; 128];
            assert_eq!(url_sub_load_string(hmod, 17, null_mut(), 128, URLSUB_ALL), E_INVALIDARG);
            assert_eq!(url_sub_load_string(hmod, 17, wbuf.as_mut_ptr(), 0, URLSUB_ALL), E_INVALIDARG);
            assert_eq!(url_sub_load_string(null_mut(), 17, wbuf.as_mut_ptr(), 128, URLSUB_ALL), E_FAIL);
            assert_eq!(wbuf[0], 0x7777);

            // uID 17 -> block 2, slot 1.
            let mut raw = [0x66u8; 260];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                url_sub_load_string(hmod, 17, unaligned, 120, URLSUB_PRD | URLSUB_OS),
                S_OK
            );
            assert_eq!(strings::from_wide(unaligned), "https://res.invalid/ie/N6");
            assert_eq!(raw[0], 0x66);

            // Empty slot and missing block return E_FAIL without corrupting output.
            assert_eq!(url_sub_load_string(hmod, 18, wbuf.as_mut_ptr(), 128, URLSUB_ALL), E_FAIL);
            assert_eq!(url_sub_load_string(hmod, 999, wbuf.as_mut_ptr(), 128, URLSUB_ALL), E_FAIL);
            assert_eq!(wbuf[0], 0x7777);
        }
    }
}
