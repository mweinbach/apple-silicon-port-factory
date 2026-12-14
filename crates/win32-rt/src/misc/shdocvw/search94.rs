//! Historical Windows XP SP3 and Windows Server 2003 SP2 `shdocvw.dll`
//! ordinal-only implementations (`#191`, `#213`..`#217`, `#224`, `#227`).
//!
//! Verified via read-only static disassembly (`llvm-objdump`) of authentic
//! historical `shdocvw.dll` binaries and matching OMAP-resolved `shdocvw.pdb`
//! `S_PUB32` records retrieved from the Microsoft Public Symbol Server (MSDL):
//!
//! - Windows XP SP3 x86 (`6.0.2900.5512`, `TimeDateStamp = 0x4802A110`,
//!   `SizeOfImage = 0x171000`, DLL SHA-256
//!   `b113e03877ff2073abac1a7df53a575f15915438c5eb10401ffef7caaea902bc`,
//!   PDB `709A33A5D8EE48BB8A437827FE342C0C2`, PDB SHA-256
//!   `79e4b5934a944fc200a56819e6f45b0afc2563a586b12cae14b74f79f2a7f1d4`)
//! - Windows Server 2003 SP2 x86 (`6.0.3790.3959`, `TimeDateStamp = 0x45D70ABA`,
//!   `SizeOfImage = 0x173000`, DLL SHA-256
//!   `891fb47c41487825c1fefe7411ac74f7264aa47da8ab51c2c52e45ffd8d54f83`,
//!   PDB `85A40D0BFA594E1AB6A9592CD4FDBFA82`, PDB SHA-256
//!   `87f0df1ac338cbe220f11b2102ea9d0f609077ff1d702982ef91cea5efa0baf7`)
//!
//! All eight exports are ordinal-only (`-noname`) in Wine 12
//! `dlls/shdocvw/shdocvw.spec` and were retired to `SHUNIMPL` forwarders on
//! Windows Vista+. Every lookup uses only the actual guest registry, guest VFS,
//! and local `shlwapi` / `url_sub` providers with zero fabricated defaults or
//! network access:
//!
//! - `#191` `SHIsRegisteredClient` (XP `0x0B625D`, Srv03 `0x03B851`, `@4`):
//!   formats `Software\Clients\<pszClient>` into an 80-WCHAR buffer and returns
//!   `TRUE` iff `RegQueryValueW(HKLM, key, NULL, &cb) == ERROR_SUCCESS && (cb as u32) > 2`.
//! - `#213` `UseCustomInternetSearch` (XP `0x0A93C7`, Srv03 `0x0B27F3`, `@0`):
//!   queries `HKCU\Software\Microsoft\Internet Explorer\Main\"Use Custom Search URL"`
//!   (4-byte value) and returns `-1` (`VARIANT_TRUE` in `ax` / `-1` in `eax`)
//!   when present and nonzero, else `0` (`VARIANT_FALSE`).
//! - `#214` `GetSearchAssistantUrlW` (XP `0x0A940B`, Srv03 `0x0B2837`, `@16`):
//!   clears `*pszUrl`, reads `CustomizeSearch` (`fCustomize != 0`) or
//!   `SearchAssistant` (`fCustomize == 0`) from
//!   `HKLM\Software\Microsoft\Internet Explorer\Search`, and when
//!   `fSubstitute != 0` runs `URLSubstitution(..., 0xFFFFFFFF)` into `pszUrl`.
//! - `#215` `GetSearchAssistantUrlA` (XP `0x0A950F`, Srv03 `0x0B293B`, `@16`):
//!   calls `GetSearchAssistantUrlW` into a 2084-WCHAR (`0x824`) scratch buffer,
//!   converts to ANSI into `pszUrl` (`cchUrl` bytes, bounded & NUL-terminated),
//!   and returns the wide call's `BOOL` status.
//! - `#216` `GetDefaultInternetSearchUrlW` (XP `0x0A94B4`, Srv03 `0x0B28E0`, `@12`):
//!   clears `*pszUrl`; if `UseCustomInternetSearch() != 0`, queries
//!   `HKCU\Software\Microsoft\Internet Explorer\Main\"Search Bar"` directly
//!   into `pszUrl`; otherwise (or on failure) falls back to
//!   `GetSearchAssistantUrlW(pszUrl, cchUrl, fSubstitute, FALSE)`.
//! - `#217` `GetDefaultInternetSearchUrlA` (XP `0x0A956A`, Srv03 `0x0B2996`, `@12`):
//!   calls `GetDefaultInternetSearchUrlW` into a 2084-WCHAR (`0x824`) scratch
//!   buffer, converts to ANSI into `pszUrl`, and returns the wide call's `BOOL`.
//! - `#224` `IsResetWebSettingsRequired` (XP proxy `0x044C3B` -> `0x06EFE5`,
//!   Srv03 proxy `0x021ADD` -> `0x021AF0`, `@0`):
//!   reads `[Strings] START_PAGE_URL` from `<WindowsDir>\inf\iereset.inf` via
//!   `SHGetIniStringW` (`shlwapi.#294`) and `Default_Page_URL` from
//!   `HKLM\Software\Microsoft\Internet Explorer\Main`; returns `TRUE` iff both
//!   exist and differ under case-sensitive `StrCmpW` comparison. Evaluated live
//!   against the guest VFS and registry on each call (without a stale one-time
//!   static latch).
//! - `#227` `SHUseClassicToolbarGlyphs` (XP `0x01EEC7`, Srv03 `0x01DB6E`, `@0`):
//!   returns `TRUE` when `SHGetCurColorRes()` (`shlwapi.#193`) `<= 8` or
//!   `GetUIVersion()` (`shlwapi.#542`) `<= 5`, else `FALSE`.

use super::url_sub;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegQueryValueW};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::string::wide_to_mb;
use crate::kernel32::sysinfo::GetWindowsDirectoryW;
use crate::misc::shcore;
use crate::misc::shlwapi::{
    GetUIVersion as shlwapi_get_ui_version, SHGetCurColorRes as sh_get_cur_color_res,
    SHGetIniStringW as sh_get_ini_string_w,
};
use crate::strings;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{BOOL, FALSE, HANDLE, LPCWSTR, LPSTR, LPWSTR, TRUE};
use crate::user32::guest;
use std::ptr::{null_mut, write_unaligned};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;

const CLIENT_KEY_CCH: usize = 0x50; // 80 WCHARs (wnsprintfW(szKey, 0x50, ...))
const MAX_PATH_CCH: usize = 0x104; // 260 WCHARs
const INTERNET_MAX_URL_LENGTH: usize = 0x0824; // 2084 WCHARs
const MAX_WIDE_SCAN: usize = 32768;
const MAX_RAW_URL_BYTES: u32 = 65536 * 2;
const URLSUB_ALL_FLAGS: u32 = 0xFFFF_FFFF;

const VARIANT_TRUE_I32: i32 = -1;
const VARIANT_FALSE_I32: i32 = 0;

const CLIENTS_PREFIX: &str = r"Software\Clients\";
const IE_MAIN_KEY: &str = r"Software\Microsoft\Internet Explorer\Main";
const IE_SEARCH_KEY: &str = r"Software\Microsoft\Internet Explorer\Search";

/// Read a NUL-terminated UTF-16 guest string with bounded page checks at any alignment.
unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).ok()?;
    Some(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect(),
    )
}

/// Read a wide string value via `SHGetValueW` into a checked, arbitrarily aligned
/// guest UTF-16 buffer of `cch_url` WCHARs. Leaves `*psz_url` unchanged on failure.
unsafe fn sh_get_value_w_into_guest(
    root: HANDLE,
    subkey: &str,
    value_name: &str,
    psz_url: LPWSTR,
    cch_url: i32,
) -> BOOL {
    if psz_url.is_null() || cch_url <= 0 {
        return FALSE;
    }
    let max_bytes = (cch_url as u64).saturating_mul(2);
    let sub_w = strings::to_wide_z(subkey);
    let val_w = strings::to_wide_z(value_name);

    let mut needed: u32 = 0;
    let probe = shcore::SHGetValueW(
        root,
        sub_w.as_ptr(),
        val_w.as_ptr(),
        null_mut(),
        null_mut(),
        &mut needed,
    );
    if probe != ERROR_SUCCESS || u64::from(needed) > max_bytes || needed > MAX_RAW_URL_BYTES {
        return FALSE;
    }
    if needed < 2 || needed % 2 != 0 {
        return FALSE;
    }

    let mut raw = vec![0u8; needed as usize];
    let mut actual = needed;
    let mut ty = 0;
    let status = shcore::SHGetValueW(
        root,
        sub_w.as_ptr(),
        val_w.as_ptr(),
        &mut ty,
        raw.as_mut_ptr().cast(),
        &mut actual,
    );
    if status != ERROR_SUCCESS || !matches!(ty, 1 | 2) || actual > needed
        || actual < 2 || actual % 2 != 0 || !raw[..actual as usize].ends_with(&[0, 0]) {
        return FALSE;
    }

    let write_len = (actual as usize).min(raw.len());
    if write_len > 0 {
        if !guest::valid(psz_url as usize, write_len, true) {
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(raw.as_ptr(), psz_url.cast::<u8>(), write_len);
    }
    TRUE
}

/// Convert a NUL-terminated UTF-16 scratch buffer into a checked guest ANSI buffer
/// (matching `SHUnicodeToAnsi` truncation + NUL-termination semantics).
/// Returns `false` only when the destination buffer is invalid/unwritable.
unsafe fn write_wide_as_ansi_guest(wide: &[u16], psz_dst: LPSTR, cch_dst: i32) -> bool {
    if psz_dst.is_null() || cch_dst <= 0 || !guest::valid(psz_dst as usize, 1, true) {
        return false;
    }
    let end = wide.iter().position(|&u| u == 0).unwrap_or(wide.len());
    let ansi = match wide_to_mb(0, 0, &wide[..end], None) {
        Ok((bytes, _)) => bytes,
        Err(_) => {
            write_unaligned(psz_dst, 0u8);
            return true;
        }
    };
    let max_chars = (cch_dst as usize).saturating_sub(1);
    let copy_len = ansi.len().min(max_chars);
    if !guest::valid(psz_dst as usize, copy_len + 1, true) {
        write_unaligned(psz_dst, 0u8);
        return false;
    }
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(ansi.as_ptr(), psz_dst, copy_len);
    }
    write_unaligned(psz_dst.add(copy_len), 0u8);
    true
}

/// `SHDOCVW.#191` (`SHIsRegisteredClient`, XP `0x0B625D`, Srv03 `0x03B851`).
pub(super) unsafe extern "win64" fn sh_is_registered_client(psz_client: LPCWSTR) -> BOOL {
    let Some(client_units) = read_wide_checked(psz_client, MAX_WIDE_SCAN) else {
        return FALSE;
    };
    let mut key_units: Vec<u16> = CLIENTS_PREFIX.encode_utf16().collect();
    let avail = (CLIENT_KEY_CCH - 1).saturating_sub(key_units.len());
    let take = client_units.len().min(avail);
    key_units.extend_from_slice(&client_units[..take]);
    key_units.push(0);

    let mut cb: i32 = 0;
    let status = RegQueryValueW(HKLM, key_units.as_ptr(), null_mut(), &mut cb);
    if status == ERROR_SUCCESS && (cb as u32) > 2 {
        TRUE
    } else {
        FALSE
    }
}

/// `SHDOCVW.#213` (`UseCustomInternetSearch`, XP `0x0A93C7`, Srv03 `0x0B27F3`).
///
/// Returns `-1` (`VARIANT_TRUE` in `ax` and `-1` in `eax`) when
/// `HKCU\Software\Microsoft\Internet Explorer\Main\"Use Custom Search URL"` is
/// present as a 4-byte value and nonzero; otherwise returns `0`.
pub(super) unsafe extern "win64" fn use_custom_internet_search() -> i32 {
    let sub_w = strings::to_wide_z(IE_MAIN_KEY);
    let val_w = strings::to_wide_z("Use Custom Search URL");
    let mut dw_val: u32 = 0;
    let mut ty = 0;
    let mut cb: u32 = 4;
    let status = shcore::SHGetValueW(
        HKCU,
        sub_w.as_ptr(),
        val_w.as_ptr(),
        &mut ty,
        (&raw mut dw_val).cast(),
        &mut cb,
    );
    if status == ERROR_SUCCESS && ty == 4 && cb == 4 && dw_val != 0 {
        VARIANT_TRUE_I32
    } else {
        VARIANT_FALSE_I32
    }
}

/// `SHDOCVW.#214` (`GetSearchAssistantUrlW`, XP `0x0A940B`, Srv03 `0x0B2837`).
pub(super) unsafe extern "win64" fn get_search_assistant_url_w(
    psz_url: LPWSTR,
    cch_url: i32,
    f_substitute: BOOL,
    f_customize: BOOL,
) -> BOOL {
    if psz_url.is_null() || cch_url <= 0 || !guest::valid(psz_url as usize, 2, true) {
        return FALSE;
    }
    write_unaligned(psz_url, 0u16);

    let val_name = if f_customize != FALSE {
        "CustomizeSearch"
    } else {
        "SearchAssistant"
    };

    if f_substitute == FALSE {
        return sh_get_value_w_into_guest(HKLM, IE_SEARCH_KEY, val_name, psz_url, cch_url);
    }

    let mut scratch = vec![0u16; INTERNET_MAX_URL_LENGTH];
    if sh_get_value_w_into_guest(
        HKLM, IE_SEARCH_KEY, val_name, scratch.as_mut_ptr(), INTERNET_MAX_URL_LENGTH as i32,
    ) == FALSE {
        return FALSE;
    }

    let hr = url_sub::url_substitution(
        scratch.as_ptr(),
        psz_url,
        cch_url as u32,
        URLSUB_ALL_FLAGS,
    );
    BOOL::from(hr >= 0)
}

/// `SHDOCVW.#215` (`GetSearchAssistantUrlA`, XP `0x0A950F`, Srv03 `0x0B293B`).
pub(super) unsafe extern "win64" fn get_search_assistant_url_a(
    psz_url: LPSTR,
    cch_url: i32,
    f_substitute: BOOL,
    f_customize: BOOL,
) -> BOOL {
    if psz_url.is_null() || cch_url <= 0 || !guest::valid(psz_url as usize, 1, true) {
        return FALSE;
    }
    let mut wide = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let ok = get_search_assistant_url_w(
        wide.as_mut_ptr(),
        INTERNET_MAX_URL_LENGTH as i32,
        f_substitute,
        f_customize,
    );
    if !write_wide_as_ansi_guest(&wide, psz_url, cch_url) {
        return FALSE;
    }
    ok
}

/// `SHDOCVW.#216` (`GetDefaultInternetSearchUrlW`, XP `0x0A94B4`, Srv03 `0x0B28E0`).
pub(super) unsafe extern "win64" fn get_default_internet_search_url_w(
    psz_url: LPWSTR,
    cch_url: i32,
    f_substitute: BOOL,
) -> BOOL {
    if psz_url.is_null() || cch_url <= 0 || !guest::valid(psz_url as usize, 2, true) {
        return FALSE;
    }
    write_unaligned(psz_url, 0u16);

    if (use_custom_internet_search() as i16) != 0
        && sh_get_value_w_into_guest(HKCU, IE_MAIN_KEY, "Search Bar", psz_url, cch_url) != FALSE
    {
        return TRUE;
    }

    get_search_assistant_url_w(psz_url, cch_url, f_substitute, FALSE)
}

/// `SHDOCVW.#217` (`GetDefaultInternetSearchUrlA`, XP `0x0A956A`, Srv03 `0x0B2996`).
pub(super) unsafe extern "win64" fn get_default_internet_search_url_a(
    psz_url: LPSTR,
    cch_url: i32,
    f_substitute: BOOL,
) -> BOOL {
    if psz_url.is_null() || cch_url <= 0 || !guest::valid(psz_url as usize, 1, true) {
        return FALSE;
    }
    let mut wide = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let ok = get_default_internet_search_url_w(
        wide.as_mut_ptr(),
        INTERNET_MAX_URL_LENGTH as i32,
        f_substitute,
    );
    if !write_wide_as_ansi_guest(&wide, psz_url, cch_url) {
        return FALSE;
    }
    ok
}

/// Build `<WindowsDir>\inf\iereset.inf` truncated to `MAX_PATH` (`0x104`) WCHARs,
/// matching `GetIEResetInfFileName` (XP `0x06EEA2`, Srv03 `0x021C0A`).
unsafe fn get_ie_reset_inf_file_name() -> Option<Vec<u16>> {
    let mut win_dir = [0u16; MAX_PATH_CCH];
    let len = GetWindowsDirectoryW(win_dir.as_mut_ptr(), MAX_PATH_CCH as u32) as usize;
    if len == 0 || len >= MAX_PATH_CCH {
        return None;
    }
    let mut out = Vec::with_capacity(MAX_PATH_CCH);
    out.extend_from_slice(&win_dir[..len]);
    for u in r"\inf\iereset.inf".encode_utf16() {
        if out.len() >= MAX_PATH_CCH - 1 {
            break;
        }
        out.push(u);
    }
    out.push(0);
    Some(out)
}

/// Call `shlwapi.#294` (`SHGetIniStringW`).
/// Core `CheckWebSettings` comparison against an explicit `iereset.inf` guest path.
/// Returns `TRUE` iff `[Strings] START_PAGE_URL` is non-empty,
/// `HKLM\Software\Microsoft\Internet Explorer\Main\Default_Page_URL` is readable
/// within 260 WCHARs (`0x208` bytes), and the two strings differ (case-sensitive).
unsafe fn check_web_settings_at(inf_path_z: &[u16]) -> BOOL {
    let sec_w = strings::to_wide_z("Strings");
    let key_w = strings::to_wide_z("START_PAGE_URL");
    let mut inf_url = [0u16; MAX_PATH_CCH];
    let inf_len = sh_get_ini_string_w(
        sec_w.as_ptr(),
        key_w.as_ptr(),
        inf_url.as_mut_ptr(),
        MAX_PATH_CCH as u32,
        inf_path_z.as_ptr(),
    );
    if (inf_len as i32) <= 0 {
        return FALSE;
    }

    let main_w = strings::to_wide_z(IE_MAIN_KEY);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKLM, main_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return FALSE;
    }

    let def_w = strings::to_wide_z("Default_Page_URL");
    let mut dw_type: u32 = 0;
    let mut reg_url = [0u16; MAX_PATH_CCH];
    let mut cb = (MAX_PATH_CCH * 2) as u32;
    let status = RegQueryValueExW(
        hkey,
        def_w.as_ptr(),
        null_mut(),
        &mut dw_type,
        reg_url.as_mut_ptr().cast(),
        &mut cb,
    );
    RegCloseKey(hkey);
    if status != ERROR_SUCCESS || !matches!(dw_type, 1 | 2) || cb % 2 != 0 {
        return FALSE;
    }

    let reg_term = ((cb as usize) / 2).min(MAX_PATH_CCH - 1);
    reg_url[reg_term] = 0;

    let inf_end = inf_url
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(inf_url.len());
    let reg_end = reg_url
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(reg_url.len());
    BOOL::from(reg_url[..reg_end] != inf_url[..inf_end])
}

/// `SHDOCVW.#224` (`IsResetWebSettingsRequired`, XP `0x044C3B`/`0x06EFE5`,
/// Srv03 `0x021ADD`/`0x021AF0`).
pub(super) unsafe extern "win64" fn is_reset_web_settings_required() -> BOOL {
    let Some(inf_path) = get_ie_reset_inf_file_name() else {
        return FALSE;
    };
    check_web_settings_at(&inf_path)
}

#[inline]
fn classic_toolbar_glyphs_from_metrics(color_res: u32, ui_version: u32) -> BOOL {
    BOOL::from(color_res <= 8 || ui_version <= 5)
}

/// `SHDOCVW.#227` (`SHUseClassicToolbarGlyphs`, XP `0x01EEC7`, Srv03 `0x01DB6E`).
pub(super) unsafe extern "win64" fn sh_use_classic_toolbar_glyphs() -> BOOL {
    let color_res = sh_get_cur_color_res();
    if color_res <= 8 {
        return TRUE;
    }
    let ui_version = shlwapi_get_ui_version();
    classic_toolbar_glyphs_from_metrics(color_res, ui_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use std::ffi::CStr;
    use std::ptr::null;

    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, name: Option<&str>, value: &str) {
        let sub_w = strings::to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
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
        let name_w = name.map(strings::to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let val_w = strings::to_wide_z(value);
        assert_eq!(
            RegSetValueExW(
                hkey,
                name_ptr,
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn set_reg_dword(root: HANDLE, subkey: &str, name: &str, value: u32) {
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        let mut hkey: HANDLE = null_mut();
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

    unsafe fn del_reg_value(root: HANDLE, subkey: &str, name: Option<&str>) {
        let sub_w = strings::to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == ERROR_SUCCESS {
            let name_w = name.map(strings::to_wide_z);
            let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
            let _ = RegDeleteValueW(hkey, name_ptr);
            RegCloseKey(hkey);
        }
    }

    unsafe fn del_reg_key(root: HANDLE, subkey: &str) {
        let sub_w = strings::to_wide_z(subkey);
        let _ = RegDeleteKeyW(root, sub_w.as_ptr());
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    #[test]
    fn ordinal_only_registration_matches_wine12_spec() {
        for (ord, ptr, hidden_name) in [
            (191u16, sh_is_registered_client as *const (), "SHIsRegisteredClient"),
            (213, use_custom_internet_search as *const (), "UseCustomInternetSearch"),
            (214, get_search_assistant_url_w as *const (), "GetSearchAssistantUrlW"),
            (215, get_search_assistant_url_a as *const (), "GetSearchAssistantUrlA"),
            (216, get_default_internet_search_url_w as *const (), "GetDefaultInternetSearchUrlW"),
            (217, get_default_internet_search_url_a as *const (), "GetDefaultInternetSearchUrlA"),
            (224, is_reset_web_settings_required as *const (), "IsResetWebSettingsRequired"),
            (227, sh_use_classic_toolbar_glyphs as *const (), "SHUseClassicToolbarGlyphs"),
        ] {
            assert_eq!(crate::lookup_ordinal("shdocvw.dll", ord), Some(ptr));
            assert!(crate::lookup("shdocvw.dll", hidden_name).is_none());
        }
    }

    #[test]
    fn sh_is_registered_client_checks_hklm_clients_default_value_and_bounds() {
        unsafe {
            assert_eq!(sh_is_registered_client(null()), FALSE);
            assert_eq!(sh_is_registered_client(0x1234usize as LPCWSTR), FALSE);

            let client = "Search94TestMail";
            let key = format!(r"Software\Clients\{client}");
            let client_w = strings::to_wide_z(client);

            del_reg_key(HKLM, &key);
            del_reg_key(HKCU, &key);
            assert_eq!(sh_is_registered_client(client_w.as_ptr()), FALSE);

            // HKCU alone must not satisfy HKLM-only lookup.
            set_reg_sz(HKCU, &key, None, "UserOnlyMail");
            assert_eq!(sh_is_registered_client(client_w.as_ptr()), FALSE);
            del_reg_key(HKCU, &key);

            // Empty default value (cb == 2) must return FALSE.
            set_reg_sz(HKLM, &key, None, "");
            assert_eq!(sh_is_registered_client(client_w.as_ptr()), FALSE);

            // Non-empty default value (cb > 2) returns TRUE, including unaligned input.
            set_reg_sz(HKLM, &key, None, "X");
            assert_eq!(sh_is_registered_client(client_w.as_ptr()), TRUE);

            let mut raw = vec![0x5Au8; client_w.len() * 2 + 2];
            for (i, &u) in client_w.iter().enumerate() {
                write_unaligned(raw.as_mut_ptr().add(1 + i * 2).cast::<u16>(), u);
            }
            assert_eq!(sh_is_registered_client(raw.as_ptr().add(1).cast()), TRUE);
            assert_eq!(raw[0], 0x5A);
            assert_eq!(raw[1 + client_w.len() * 2], 0x5A);

            del_reg_key(HKLM, &key);
            assert_eq!(sh_is_registered_client(client_w.as_ptr()), FALSE);
        }
    }

    #[test]
    fn search_settings_read_actual_guest_registry_and_handle_substitution_and_ansi() {
        unsafe {
            del_reg_value(HKCU, IE_MAIN_KEY, Some("Use Custom Search URL"));
            del_reg_value(HKLM, IE_MAIN_KEY, Some("Use Custom Search URL"));
            del_reg_value(HKCU, IE_MAIN_KEY, Some("Search Bar"));
            del_reg_value(HKLM, IE_SEARCH_KEY, Some("SearchAssistant"));
            del_reg_value(HKLM, IE_SEARCH_KEY, Some("CustomizeSearch"));

            // #213 absent -> 0; HKLM alone -> 0; HKCU 0 -> 0; HKCU nonzero -> -1.
            assert_eq!(use_custom_internet_search(), 0);
            set_reg_dword(HKLM, IE_MAIN_KEY, "Use Custom Search URL", 1);
            assert_eq!(use_custom_internet_search(), 0);
            del_reg_value(HKLM, IE_MAIN_KEY, Some("Use Custom Search URL"));
            set_reg_dword(HKCU, IE_MAIN_KEY, "Use Custom Search URL", 0);
            assert_eq!(use_custom_internet_search(), 0);
            set_reg_dword(HKCU, IE_MAIN_KEY, "Use Custom Search URL", 1);
            assert_eq!(use_custom_internet_search(), -1);
            assert_eq!(use_custom_internet_search() as i16, -1i16);

            // Absent URLs return FALSE with empty output (no fabricated defaults).
            let mut wbuf = [0x5555u16; 128];
            let mut abuf = [0x55u8; 128];
            assert_eq!(get_search_assistant_url_w(null_mut(), 128, FALSE, FALSE), FALSE);
            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 0, FALSE, FALSE), FALSE);
            assert_eq!(get_search_assistant_url_w(0x1234usize as LPWSTR, 16, FALSE, FALSE), FALSE);
            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 128, FALSE, FALSE), FALSE);
            assert_eq!(wbuf[0], 0);
            assert_eq!(get_search_assistant_url_a(abuf.as_mut_ptr(), 128, FALSE, FALSE), FALSE);
            assert_eq!(abuf[0], 0);
            assert_eq!(get_default_internet_search_url_w(wbuf.as_mut_ptr(), 128, FALSE), FALSE);
            assert_eq!(wbuf[0], 0);

            // #214/#215 SearchAssistant & CustomizeSearch with raw vs substituted tokens.
            set_reg_sz(
                HKLM,
                IE_SEARCH_KEY,
                Some("SearchAssistant"),
                "https://search.example.invalid/?os={SUB_OS}",
            );
            set_reg_sz(
                HKLM,
                IE_SEARCH_KEY,
                Some("CustomizeSearch"),
                "https://custom.example.invalid/?os={SUB_OS}",
            );

            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 128, FALSE, FALSE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://search.example.invalid/?os={SUB_OS}");

            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 128, TRUE, FALSE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://search.example.invalid/?os=N6");

            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 128, FALSE, TRUE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://custom.example.invalid/?os={SUB_OS}");

            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 128, TRUE, TRUE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://custom.example.invalid/?os=N6");

            // Too-small raw buffer returns FALSE and preserves NUL at [0].
            wbuf[0] = 0x5555;
            assert_eq!(get_search_assistant_url_w(wbuf.as_mut_ptr(), 8, FALSE, FALSE), FALSE);
            assert_eq!(wbuf[0], 0);

            // ANSI wrapper #215 + truncation check.
            assert_eq!(get_search_assistant_url_a(abuf.as_mut_ptr(), 128, TRUE, TRUE), TRUE);
            assert_eq!(
                CStr::from_ptr(abuf.as_ptr().cast()).to_str().unwrap(),
                "https://custom.example.invalid/?os=N6"
            );
            assert_eq!(get_search_assistant_url_a(abuf.as_mut_ptr(), 9, TRUE, TRUE), TRUE);
            assert_eq!(CStr::from_ptr(abuf.as_ptr().cast()).to_str().unwrap(), "https://");

            // #216/#217: Use Custom Search URL = 1, Search Bar absent -> falls back to SearchAssistant.
            assert_eq!(get_default_internet_search_url_w(wbuf.as_mut_ptr(), 128, TRUE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://search.example.invalid/?os=N6");

            // Search Bar present with Use Custom Search URL = 1 -> returned verbatim (no substitution).
            set_reg_sz(
                HKCU,
                IE_MAIN_KEY,
                Some("Search Bar"),
                "https://bar.example.invalid/?raw={SUB_OS}",
            );
            assert_eq!(get_default_internet_search_url_w(wbuf.as_mut_ptr(), 128, TRUE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://bar.example.invalid/?raw={SUB_OS}");
            assert_eq!(get_default_internet_search_url_a(abuf.as_mut_ptr(), 128, TRUE), TRUE);
            assert_eq!(
                CStr::from_ptr(abuf.as_ptr().cast()).to_str().unwrap(),
                "https://bar.example.invalid/?raw={SUB_OS}"
            );

            // Use Custom Search URL = 0 -> ignores Search Bar and uses SearchAssistant.
            set_reg_dword(HKCU, IE_MAIN_KEY, "Use Custom Search URL", 0);
            assert_eq!(get_default_internet_search_url_w(wbuf.as_mut_ptr(), 128, TRUE), TRUE);
            assert_eq!(wide_to_string(&wbuf), "https://search.example.invalid/?os=N6");

            // Odd-byte unaligned LPWSTR output preserves guard bytes on both raw and substituted paths.
            let mut unaligned = [0xA5u8; 260];
            let unaligned_w = unaligned.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(get_search_assistant_url_w(unaligned_w, 128, FALSE, FALSE), TRUE);
            assert_eq!(unaligned[0], 0xA5);
            assert_eq!(unaligned[259], 0xA5);
            let mut decoded = [0u16; 128];
            std::ptr::copy_nonoverlapping(unaligned.as_ptr().add(1), decoded.as_mut_ptr().cast(), 256);
            assert_eq!(wide_to_string(&decoded), "https://search.example.invalid/?os={SUB_OS}");

            assert_eq!(get_default_internet_search_url_w(unaligned_w, 128, TRUE), TRUE);
            assert_eq!(unaligned[0], 0xA5);
            assert_eq!(unaligned[259], 0xA5);
            std::ptr::copy_nonoverlapping(unaligned.as_ptr().add(1), decoded.as_mut_ptr().cast(), 256);
            assert_eq!(wide_to_string(&decoded), "https://search.example.invalid/?os=N6");

            // Clean up all test registry values.
            del_reg_value(HKCU, IE_MAIN_KEY, Some("Use Custom Search URL"));
            del_reg_value(HKCU, IE_MAIN_KEY, Some("Search Bar"));
            del_reg_value(HKLM, IE_SEARCH_KEY, Some("SearchAssistant"));
            del_reg_value(HKLM, IE_SEARCH_KEY, Some("CustomizeSearch"));
        }
    }

    #[test]
    fn reset_web_settings_and_classic_toolbar_glyphs_match_verified_predicates() {
        unsafe {
            // #227 boundary matrix and live runtime consistency.
            assert_eq!(classic_toolbar_glyphs_from_metrics(0, 6), TRUE);
            assert_eq!(classic_toolbar_glyphs_from_metrics(8, 6), TRUE);
            assert_eq!(classic_toolbar_glyphs_from_metrics(9, 5), TRUE);
            assert_eq!(classic_toolbar_glyphs_from_metrics(32, 5), TRUE);
            assert_eq!(classic_toolbar_glyphs_from_metrics(9, 6), FALSE);
            assert_eq!(classic_toolbar_glyphs_from_metrics(32, 6), FALSE);
            let expected =
                classic_toolbar_glyphs_from_metrics(sh_get_cur_color_res(), shlwapi_get_ui_version());
            assert_eq!(sh_use_classic_toolbar_glyphs(), expected);

            // #224 path builder produces <WinDir>\inf\iereset.inf.
            let inf_default = get_ie_reset_inf_file_name().expect("windows directory available");
            assert!(wide_to_string(&inf_default)
                .to_ascii_lowercase()
                .ends_with(r"\inf\iereset.inf"));

            // With Default_Page_URL absent, live IsResetWebSettingsRequired returns FALSE.
            del_reg_value(HKLM, IE_MAIN_KEY, Some("Default_Page_URL"));
            assert_eq!(is_reset_web_settings_required(), FALSE);

            let _mount = crate::path::tests::temp_mount(r"C:\");
            let inf_w = strings::to_wide_z(r"C:\search94_iereset_test.inf");

            let _ = crate::kernel32::file::DeleteFileW(inf_w.as_ptr());
            del_reg_value(HKLM, IE_MAIN_KEY, Some("Default_Page_URL"));

            // Absent INI -> FALSE.
            assert_eq!(check_web_settings_at(&inf_w), FALSE);

            // Write INI via guest VFS CreateFileW/WriteFile.
            let ini_bytes = b"[Strings]\r\nSTART_PAGE_URL=\"http://home.example.invalid/\"\r\n";
            let hfile = crate::kernel32::file::CreateFileW(
                inf_w.as_ptr(),
                0x4000_0000, // GENERIC_WRITE
                0,
                null_mut(),
                2, // CREATE_ALWAYS
                0x80, // FILE_ATTRIBUTE_NORMAL
                null_mut(),
            );
            assert_ne!(hfile, crate::kernel32::file::INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_eq!(
                crate::kernel32::file::WriteFile(
                    hfile,
                    ini_bytes.as_ptr().cast(),
                    ini_bytes.len() as u32,
                    &mut written,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(written as usize, ini_bytes.len());
            crate::kernel32::threads::CloseHandle(hfile);

            // Absent Default_Page_URL -> FALSE.
            assert_eq!(check_web_settings_at(&inf_w), FALSE);

            // Matching Default_Page_URL -> FALSE.
            set_reg_sz(
                HKLM,
                IE_MAIN_KEY,
                Some("Default_Page_URL"),
                "http://home.example.invalid/",
            );
            assert_eq!(check_web_settings_at(&inf_w), FALSE);

            // Clobbered or case-differing Default_Page_URL -> TRUE.
            set_reg_sz(
                HKLM,
                IE_MAIN_KEY,
                Some("Default_Page_URL"),
                "http://hijacked.example.invalid/",
            );
            assert_eq!(check_web_settings_at(&inf_w), TRUE);

            set_reg_sz(
                HKLM,
                IE_MAIN_KEY,
                Some("Default_Page_URL"),
                "HTTP://home.example.invalid/",
            );
            assert_eq!(check_web_settings_at(&inf_w), TRUE);

            // Restored -> FALSE.
            set_reg_sz(
                HKLM,
                IE_MAIN_KEY,
                Some("Default_Page_URL"),
                "http://home.example.invalid/",
            );
            assert_eq!(check_web_settings_at(&inf_w), FALSE);

            // Cleanup.
            del_reg_value(HKLM, IE_MAIN_KEY, Some("Default_Page_URL"));
            let _ = crate::kernel32::file::DeleteFileW(inf_w.as_ptr());
        }
    }
}
