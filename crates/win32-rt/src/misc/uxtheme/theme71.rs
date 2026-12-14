//! Historical retail Windows `uxtheme.dll` ordinal-only (`-noname`) guest-local
//! replacements for Wine 12 `uxtheme.spec` stubs `#18`, `#19`, `#31`, `#32`,
//! `#36`, and `#63`.
//!
//! # Retail ABI verification
//! Verified via read-only disassembly and exact CodeView PDB symbol/OMAP maps
//! against retail Microsoft binaries from Microsoft's symbol server:
//! - Windows XP SP3 `uxtheme.dll` (`4802A11E38000`, `uxtheme.pdb`
//!   `E99E16308F094767B1F07FB5C3E5E2462`)
//! - Windows Vista SP1/SP2 `uxtheme.dll` (`4791A77A3f000`, `UxTheme.pdb`
//!   `D6B5A4E899AF4946BA6E4611D58409C02`)
//! - Windows 7 RTM `uxtheme.dll` (`4A5BDB3C80000`, `wuxtheme.pdb`)
//! - Windows 10/11 `uxtheme.dll` (`reference-ymfwijpk/uxtheme.dll`) and
//!   `shunimpl.dll` (`212FDE31a000`, `shunimpl.pdb`)
//!
//! ## Implemented ordinals (all ordinal-only `-noname`)
//! - `#18` `GetThemeSysSize96(HTHEME, int) -> int`:
//!   XP `_GetThemeSysSize96@8` (RVA `0x2d238`), `GetThemeSizeId` (RVA `0x2df19`);
//!   retired to `SHUNIMPL.#189` (`RETIRED_GetThemeSysSize96`) in Vista+.
//!   Clears `LastError`, requires a valid open visual-style `HTHEME` (unlike
//!   `GetThemeSysSize`, `NULL`/invalid handles fail with `SetLastError(E_HANDLE)`
//!   and return `0`), validates `iSizeId` against the 10 `SM_*` -> `TMT_*` size
//!   metrics (`E_INVALIDARG` otherwise), and returns the unscaled 96-DPI size.
//! - `#19` `GetThemeSysFont96(HTHEME, int, LOGFONTW *) -> HRESULT`:
//!   XP `_GetThemeSysFont96@12` (RVA `0x2c8dc`); retired to `SHUNIMPL.#188`
//!   (`RETIRED_GetThemeSysFont96`) in Vista+. Validates `hTheme` first
//!   (`E_HANDLE`), then writable 92-byte `LOGFONTW` output (`E_POINTER`), then
//!   `iFontId` in `801..=806` (`E_INVALIDARG`), and writes the 96-DPI font.
//! - `#31` `InitUserTheme(BOOL fPolicyCheckOnly) -> HRESULT`:
//!   XP `_InitUserTheme@4` (RVA `0xc7a9`), Vista `_Remote_InitUserTheme@4`
//!   (RVA `0x12ceb`), Win7 RTM (RVA `0x3ae12`); retired to `SHUNIMPL.#431` in
//!   Win10+. Evaluates `SM_REMOTESESSION`, `SPI_GETHIGHCONTRAST`, guest
//!   `HKCU\...\Policies\System\SetVisualStyle`, and `HKCU\...\ThemeManager`
//!   (`ThemeActive`, `DllName`, `ColorName`, `SizeName`), applying or clearing
//!   the active guest visual style when `!fPolicyCheckOnly` or policy changed.
//! - `#32` `InitUserRegistry() -> HRESULT`:
//!   XP `_InitUserRegistry@0` (RVA `0x16e11`) and Vista `_Remote_InitUserRegistry@0`
//!   (RVA `0x1901b`); retired to `SHUNIMPL.#406` in Win7+. Synchronizes guest
//!   `HKLM\...\ThemeManager` (`LMVersion`, `LMOverRide`, string values with
//!   `DllName` as `REG_EXPAND_SZ`, and `LoadedBefore` reset) into guest
//!   `HKCU\...\ThemeManager`, returning `S_OK` when the HKLM key is absent.
//! - `#36` `RefreshThemeForTS() -> HRESULT`:
//!   XP `_RefreshThemeForTS@0` (RVA `0x2ce94`) and Vista `_RefreshThemeForTS@0`
//!   (RVA `0x30e56`), both calling `InitUserTheme(FALSE)`.
//! - `#63` `MarkSection(HANDLE, DWORD, DWORD)` (listed in Wine 12 `uxtheme.spec`
//!   as `MarkSelection`, a typo for retail `MarkSection`):
//!   Identical in XP `_MarkSection@12` (RVA `0x2bd9e`) and Vista
//!   `_Service_MarkSection@12` (RVA `0x2fb71`); `RETIRED_Service_MarkSection` in
//!   `SHUNIMPL.#404`. Maps the section writable, checks the `BEGINTHM` header and
//!   version `0x10006`, and clears `SECTION_HASSTOCKOBJECTS` (`0x4`) at `+0x0c`
//!   when `dwRemoveFlags == 4`.
//!
//! ## Withheld / unsupported ordinals (remain unwired)
//! - `#20..#28`, `#30`: Private `shsvcs.dll` Themes-service `CThemeServer` entry
//!   points (`SessionAllocate`, `SessionFree`, `ThemeHooksOn`, `ThemeHooksOff`,
//!   `AreThemeHooksActive`, `GetCurrentChangeNumber`, `GetNewChangeNumber`,
//!   `SetGlobalTheme`, `GetGlobalTheme`, `LoadTheme`/`Service_CopyTheme`). `#20`
//!   changed from 7 args in XP (`@28`) to 8 args in Vista (`@32`), `#30` changed
//!   from 7-arg `LoadTheme` (`@28`) to 9-arg `Service_CopyTheme` (`@36`), and all
//!   depend on cross-process `winlogon.exe` thread injection (`InjectClientSessionThread`)
//!   and packed binary `BEGINTHM` v6 theme sections (`CThemeSection`).
//! - `#33` (`ReestablishServerConnection`): sends LPC `0x3ed` / ALPC `0x3ef` to
//!   the out-of-process Windows Themes service (`\ThemeApiPort`) and returns
//!   `S_FALSE` when disconnected; no guest-local Themes ALPC server exists.
//! - `#62` (`ServerClearStockObjects` / `Remote_ClearStockObjects`): XP injected
//!   remote-thread entry point that terminates its thread via `ExitThread`; Vista
//!   requires LocalSystem (`IsSystemProcessContext`) and destroys GDI objects from
//!   binary `BEGINTHM` stock tables synchronized via `Global\ClearStockGlobal*`.
//!
//! # Limitations
//! - `#31` (`InitUserTheme`) enforces `Policies\System\SetVisualStyle` and
//!   `SPI_GETHIGHCONTRAST`, using the guest `visual` resource-only theme loader
//!   rather than cross-process Themes-service `BEGINTHM` shared sections.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{buffered, visual, E_HANDLE};
use crate::advapi32 as reg;
use crate::kernel32::file;
use crate::kernel32::memory::{self, guest_io_accessible, MemoryBasicInformation};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::*;
use crate::user32::misc;
use std::ptr::{null, null_mut};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const THEME_MANAGER: &str = r"Software\Microsoft\Windows\CurrentVersion\ThemeManager";
const POLICIES_SYSTEM: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\System";

const KEY_READ_WRITE: u32 = 0x0002_001F;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;

const SM_REMOTESESSION: i32 = 0x1000;
const SPI_GETICONTITLELOGFONT: u32 = 0x001F;
const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
const SPI_GETHIGHCONTRAST: u32 = 0x0042;
const HCF_HIGHCONTRASTON: u32 = 0x0001;

const FILE_MAP_WRITE: u32 = 0x0002;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
const THEMEDATA_SIGNATURE: &[u8; 8] = b"BEGINTHM";
const THEMEDATA_VERSION: u32 = 0x0001_0006;
const SECTION_HASSTOCKOBJECTS: u32 = 0x0004;

const LOGFONTW_BYTES: usize = 92;

fn win32_hr(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else {
        (0x8007_0000 | (code & 0xffff)) as HRESULT
    }
}

/// Checks whether `theme` is a live visual-style `HTHEME` handle (excluding null,
/// closed, bogus, and object-backed `#60` handles).
unsafe fn is_visual_theme(theme: usize) -> bool {
    if theme == 0 {
        return false;
    }
    let mut origin = 0i32;
    visual::GetThemePropertyOrigin(theme, 0, 0, 0, &mut origin) == S_OK
}

/// Maps `SM_*` size IDs to `TMT_*` system-metric IDs, matching retail XP
/// `GetThemeSizeId` (RVA `0x2df19`).
const fn theme_size_metric(id: i32) -> Option<i32> {
    match id {
        2 => Some(1202),       // SM_CXVSCROLL -> TMT_SCROLLBARWIDTH
        3 => Some(1203),       // SM_CYHSCROLL -> TMT_SCROLLBARHEIGHT
        30 => Some(1204),      // SM_CXSIZE -> TMT_CAPTIONBARWIDTH
        31 => Some(1205),      // SM_CYSIZE -> TMT_CAPTIONBARHEIGHT
        32 | 33 => Some(1201), // SM_CXFRAME / SM_CYFRAME -> TMT_SIZINGBORDERWIDTH
        52 => Some(1206),      // SM_CXSMSIZE -> TMT_SMCAPTIONBARWIDTH
        53 => Some(1207),      // SM_CYSMSIZE -> TMT_SMCAPTIONBARHEIGHT
        54 => Some(1208),      // SM_CXMENUSIZE -> TMT_MENUBARWIDTH
        55 => Some(1209),      // SM_CYMENUSIZE -> TMT_MENUBARHEIGHT
        _ => None,
    }
}

/// Ordinal `#18` (`-noname`): `int WINAPI GetThemeSysSize96(HTHEME, int)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn GetThemeSysSize96(
    theme: usize,
    id: i32,
) -> i32 {
    teb::set_last_error(0);
    if !is_visual_theme(theme) {
        teb::set_last_error(E_HANDLE as u32);
        return 0;
    }
    let Some(metric) = theme_size_metric(id) else {
        teb::set_last_error(E_INVALIDARG as u32);
        return 0;
    };
    if let Some(value) = visual::system_number(theme, metric) {
        return value;
    }
    let value = misc::GetSystemMetricsForDpi(id, 96);
    teb::set_last_error(0);
    value
}

/// Ordinal `#19` (`-noname`): `HRESULT WINAPI GetThemeSysFont96(HTHEME, int, LOGFONTW *)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn GetThemeSysFont96(
    theme: usize,
    id: i32,
    out: *mut u8,
) -> HRESULT {
    if !is_visual_theme(theme) {
        return E_HANDLE;
    }
    if out.is_null() || !guest_io_accessible(out as usize, LOGFONTW_BYTES, true) {
        return E_POINTER;
    }
    if !(801..=806).contains(&id) {
        return E_INVALIDARG;
    }
    if let Some(font) = visual::system_font_96(theme, id) {
        return if buffered::output(out.cast::<[u8; LOGFONTW_BYTES]>(), font) {
            S_OK
        } else {
            E_POINTER
        };
    }
    if id == 806 {
        let mut font = [0u8; LOGFONTW_BYTES];
        if misc::SystemParametersInfoForDpi(
            SPI_GETICONTITLELOGFONT,
            LOGFONTW_BYTES as u32,
            font.as_mut_ptr(),
            0,
            96,
        ) == FALSE
        {
            return win32_hr(teb::last_error());
        }
        return if buffered::output(out.cast::<[u8; LOGFONTW_BYTES]>(), font) {
            S_OK
        } else {
            E_POINTER
        };
    }
    let offset = match id {
        801 => 24,
        802 => 124,
        803 => 224,
        804 => 316,
        805 => 408,
        _ => return E_INVALIDARG,
    };
    let mut ncm = [0u8; 504];
    ncm[..4].copy_from_slice(&504u32.to_le_bytes());
    if misc::SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, 504, ncm.as_mut_ptr(), 0, 96)
        == FALSE
    {
        return win32_hr(teb::last_error());
    }
    let mut font = [0u8; LOGFONTW_BYTES];
    font.copy_from_slice(&ncm[offset..offset + LOGFONTW_BYTES]);
    if buffered::output(out.cast::<[u8; LOGFONTW_BYTES]>(), font) {
        S_OK
    } else {
        E_POINTER
    }
}

fn decode_wide_z(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn parse_registry_int_str(s: &str) -> i32 {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars().peekable();
    let negative = match chars.peek().copied() {
        Some('-') => {
            chars.next();
            true
        }
        Some('+') => {
            chars.next();
            false
        }
        _ => false,
    };
    let mut acc: i64 = 0;
    for ch in chars {
        let Some(d) = ch.to_digit(10) else {
            break;
        };
        acc = acc.saturating_mul(10).saturating_add(i64::from(d));
    }
    let signed = if negative { -acc } else { acc };
    signed.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

unsafe fn reg_query_raw(key: HANDLE, name: &str) -> Option<(u32, Vec<u8>)> {
    let wname = to_wide_z(name);
    let mut ty = 0u32;
    let mut buf = vec![0u8; 520];
    let mut len = buf.len() as u32;
    let mut rc = reg::RegQueryValueExW(
        key,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    if rc == err::ERROR_MORE_DATA && len > 0 && (len as usize) <= 1024 * 1024 {
        buf.resize(len as usize, 0);
        rc = reg::RegQueryValueExW(
            key,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        );
    }
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    buf.truncate((len as usize).min(buf.len()));
    Some((ty, buf))
}

unsafe fn reg_read_int(key: HANDLE, name: &str) -> Option<i32> {
    let (ty, bytes) = reg_query_raw(key, name)?;
    match ty {
        REG_DWORD if bytes.len() >= 4 => {
            Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        REG_SZ | REG_EXPAND_SZ => Some(parse_registry_int_str(&decode_wide_z(&bytes))),
        _ => None,
    }
}

unsafe fn reg_read_string(key: HANDLE, name: &str) -> Option<String> {
    let (ty, bytes) = reg_query_raw(key, name)?;
    if matches!(ty, REG_SZ | REG_EXPAND_SZ) {
        Some(decode_wide_z(&bytes))
    } else {
        None
    }
}

unsafe fn reg_write_string(key: HANDLE, name: &str, ty: u32, value: &str) -> HRESULT {
    let wname = to_wide_z(name);
    let wval = to_wide_z(value);
    let rc = reg::RegSetValueExW(
        key,
        wname.as_ptr(),
        0,
        ty,
        wval.as_ptr().cast(),
        (wval.len() * 2) as u32,
    );
    if rc == err::ERROR_SUCCESS {
        S_OK
    } else {
        win32_hr(rc)
    }
}

unsafe fn reg_write_int(key: HANDLE, name: &str, value: i32) -> HRESULT {
    reg_write_string(key, name, REG_SZ, &value.to_string())
}

unsafe fn reg_get_expanded_string(root: HANDLE, subkey: &str, name: &str) -> Option<String> {
    let wsub = to_wide_z(subkey);
    let wname = to_wide_z(name);
    let mut buf = vec![0u16; 520];
    let mut bytes = (buf.len() * 2) as u32;
    let mut rc = reg::RegGetValueW(
        root,
        wsub.as_ptr(),
        wname.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if rc == err::ERROR_MORE_DATA && bytes > 0 && (bytes as usize) <= 1024 * 1024 {
        buf.resize((bytes as usize).div_ceil(2), 0);
        bytes = (buf.len() * 2) as u32;
        rc = reg::RegGetValueW(
            root,
            wsub.as_ptr(),
            wname.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        );
    }
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    let used = ((bytes as usize) / 2).min(buf.len());
    let len = buf[..used].iter().position(|&c| c == 0).unwrap_or(used);
    String::from_utf16(&buf[..len]).ok()
}

unsafe fn enum_string_values(key: HANDLE) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut name_buf = vec![0u16; 260];
    let mut data_buf = vec![0u8; 1024];
    let mut idx = 0u32;
    loop {
        let mut cch = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut cb = data_buf.len() as u32;
        let rc = reg::RegEnumValueW(
            key,
            idx,
            name_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            &mut ty,
            data_buf.as_mut_ptr(),
            &mut cb,
        );
        if rc == err::ERROR_MORE_DATA {
            if (cb as usize) > data_buf.len() && (cb as usize) <= 1024 * 1024 {
                data_buf.resize(cb as usize, 0);
                continue;
            }
            if name_buf.len() < 32768 {
                name_buf.resize(name_buf.len() * 2, 0);
                continue;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if rc != err::ERROR_SUCCESS {
            break;
        }
        idx = idx.saturating_add(1);
        if !matches!(ty, REG_SZ | REG_EXPAND_SZ) {
            continue;
        }
        let nlen = (cch as usize).min(name_buf.len());
        let name = String::from_utf16_lossy(&name_buf[..nlen]);
        let dlen = (cb as usize).min(data_buf.len());
        let value = decode_wide_z(&data_buf[..dlen]);
        out.push((name, value));
    }
    out
}

/// Ordinal `#32` (`-noname`): `HRESULT WINAPI InitUserRegistry(void)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn InitUserRegistry() -> HRESULT {
    let subkey = to_wide_z(THEME_MANAGER);
    let mut hklm = null_mut();
    if reg::RegOpenKeyExW(HKLM, subkey.as_ptr(), 0, KEY_READ_WRITE, &mut hklm) != err::ERROR_SUCCESS
    {
        return S_OK;
    }
    let mut hkcu = null_mut();
    let rc = reg::RegCreateKeyExW(
        HKCU,
        subkey.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE,
        null_mut(),
        &mut hkcu,
        null_mut(),
    );
    if rc != err::ERROR_SUCCESS {
        reg::RegCloseKey(hklm);
        return win32_hr(rc);
    }

    let mut hr = S_OK;
    if let Some(lm_ver) = reg_read_int(hklm, "LMVersion") {
        let cu_ver = reg_read_int(hkcu, "LMVersion").unwrap_or(0);
        if lm_ver != cu_ver {
            hr = reg_write_int(hkcu, "LMVersion", lm_ver);
            let lm_override = if hr >= 0 {
                reg_read_int(hklm, "LMOverRide").unwrap_or(0)
            } else {
                0
            };
            let cu_dll_empty = reg_read_string(hkcu, "DllName").map_or(true, |s| s.is_empty());
            if lm_override != 0 || cu_dll_empty {
                for (name, value) in enum_string_values(hklm) {
                    if name.eq_ignore_ascii_case("LMOverRide") {
                        continue;
                    }
                    let ty = if name.eq_ignore_ascii_case("DllName") {
                        REG_EXPAND_SZ
                    } else {
                        REG_SZ
                    };
                    hr = reg_write_string(hkcu, &name, ty, &value);
                    if hr < 0 {
                        break;
                    }
                }
                let _ = reg::RegDeleteValueW(hkcu, to_wide_z("ColorName").as_ptr());
                let _ = reg::RegDeleteValueW(hkcu, to_wide_z("SizeName").as_ptr());
            }
        }
    }

    if reg_read_int(hklm, "LoadedBefore").unwrap_or(1) == 0 {
        let _ = reg_write_int(hkcu, "LoadedBefore", 0);
        let _ = reg_write_int(hklm, "LoadedBefore", 1);
    }

    reg::RegCloseKey(hkcu);
    reg::RegCloseKey(hklm);
    hr
}

unsafe fn read_hkcu_theme_int(name: &str) -> Option<i32> {
    let mut key = null_mut();
    if reg::RegOpenKeyExW(
        HKCU,
        to_wide_z(THEME_MANAGER).as_ptr(),
        0,
        KEY_READ,
        &mut key,
    ) != err::ERROR_SUCCESS
    {
        return None;
    }
    let val = reg_read_int(key, name);
    reg::RegCloseKey(key);
    val
}

unsafe fn write_hkcu_theme_policy_state(active: bool, dll_path: Option<&str>) -> HRESULT {
    let mut key = null_mut();
    let rc = reg::RegCreateKeyExW(
        HKCU,
        to_wide_z(THEME_MANAGER).as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if rc != err::ERROR_SUCCESS {
        return win32_hr(rc);
    }
    let mut hr = reg_write_int(key, "ThemeActive", i32::from(active));
    if hr >= 0 {
        if let Some(path) = dll_path {
            let mut full = [0u16; 260];
            let n = file::GetFullPathNameW(
                to_wide_z(path).as_ptr(),
                full.len() as u32,
                full.as_mut_ptr(),
                null_mut(),
            ) as usize;
            let resolved = if n > 0 && n < full.len() {
                String::from_utf16_lossy(&full[..n])
            } else {
                path.to_owned()
            };
            hr = reg_write_string(key, "DllName", REG_EXPAND_SZ, &resolved);
            let _ = reg::RegDeleteValueW(key, to_wide_z("ColorName").as_ptr());
            let _ = reg::RegDeleteValueW(key, to_wide_z("SizeName").as_ptr());
        } else {
            let _ = reg::RegDeleteValueW(key, to_wide_z("ColorName").as_ptr());
            let _ = reg::RegDeleteValueW(key, to_wide_z("SizeName").as_ptr());
        }
    }
    reg::RegCloseKey(key);
    hr
}

/// Evaluates `HKCU\Software\Microsoft\Windows\CurrentVersion\Policies\System`
/// `"SetVisualStyle"`, matching retail XP `ThemeEnforcedByPolicy` (RVA `0xc6c1`,
/// cold block `0x21b72`). Returns `true` when policy updated the user theme state.
unsafe fn apply_visual_style_policy(currently_active: bool) -> bool {
    let Some(policy_style) = reg_get_expanded_string(HKCU, POLICIES_SYSTEM, "SetVisualStyle")
    else {
        return false;
    };
    if policy_style.is_empty() {
        if !currently_active {
            return false;
        }
        let _ = write_hkcu_theme_policy_state(false, None);
        return true;
    }
    let attrs = file::GetFileAttributesW(to_wide_z(&policy_style).as_ptr());
    if attrs == u32::MAX || (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return false;
    }
    let hr = write_hkcu_theme_policy_state(true, Some(&policy_style));
    !currently_active || hr == S_OK
}

unsafe fn ensure_hkcu_theme_inactive() {
    let mut key = null_mut();
    if reg::RegOpenKeyExW(
        HKCU,
        to_wide_z(THEME_MANAGER).as_ptr(),
        0,
        KEY_READ_WRITE,
        &mut key,
    ) == err::ERROR_SUCCESS
    {
        if reg_read_int(key, "ThemeActive").unwrap_or(0) != 0 {
            let _ = reg_write_int(key, "ThemeActive", 0);
        }
        reg::RegCloseKey(key);
    }
}

/// Ordinal `#31` (`-noname`): `HRESULT WINAPI InitUserTheme(BOOL fPolicyCheckOnly)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn InitUserTheme(
    policy_check_only: BOOL,
) -> HRESULT {
    let remote_disabled = misc::GetSystemMetrics(SM_REMOTESESSION) != 0;
    let mut hc = [0u8; 16];
    hc[..4].copy_from_slice(&16u32.to_le_bytes());
    let high_contrast = misc::SystemParametersInfoW(SPI_GETHIGHCONTRAST, 16, hc.as_mut_ptr(), 0)
        != FALSE
        && (u32::from_le_bytes([hc[4], hc[5], hc[6], hc[7]]) & HCF_HIGHCONTRASTON) != 0;

    let mut theme_active = false;
    let mut policy_changed = false;
    if !remote_disabled && !high_contrast {
        theme_active = read_hkcu_theme_int("ThemeActive").unwrap_or(0) != 0;
        policy_changed = apply_visual_style_policy(theme_active);
        if policy_changed {
            theme_active = read_hkcu_theme_int("ThemeActive").unwrap_or(0) != 0;
        }
    }

    if policy_check_only != FALSE && !policy_changed {
        return S_OK;
    }

    if theme_active {
        let dll = reg_get_expanded_string(HKCU, THEME_MANAGER, "DllName").unwrap_or_default();
        if !dll.is_empty() {
            let color =
                reg_get_expanded_string(HKCU, THEME_MANAGER, "ColorName").unwrap_or_default();
            let size = reg_get_expanded_string(HKCU, THEME_MANAGER, "SizeName").unwrap_or_default();
            let dll_w = to_wide_z(&dll);
            let color_w = (!color.is_empty()).then(|| to_wide_z(&color));
            let size_w = (!size.is_empty()).then(|| to_wide_z(&size));
            let mut hfile = 0usize;
            let open_hr = visual::files::OpenThemeFile(
                dll_w.as_ptr(),
                color_w.as_ref().map_or(null(), |v| v.as_ptr()),
                size_w.as_ref().map_or(null(), |v| v.as_ptr()),
                &mut hfile,
                0,
            );
            if open_hr == S_OK && hfile != 0 {
                let apply_hr = visual::files::ApplyTheme(hfile, null(), null_mut());
                let _ = visual::files::CloseThemeFile(hfile);
                if apply_hr == S_OK {
                    return S_OK;
                }
            }
        }
    }

    let _ = visual::EnableTheming(FALSE);
    ensure_hkcu_theme_inactive();
    S_OK
}

/// Ordinal `#36` (`-noname`): `HRESULT WINAPI RefreshThemeForTS(void)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn RefreshThemeForTS() -> HRESULT {
    InitUserTheme(FALSE)
}

/// Ordinal `#63` (`-noname`, listed as `MarkSelection` in Wine 12 `uxtheme.spec`):
/// `void WINAPI MarkSection(HANDLE hSection, DWORD dwAddFlags, DWORD dwRemoveFlags)`.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn MarkSection(
    section: HANDLE,
    _add_flags: u32,
    remove_flags: u32,
) {
    if section.is_null() || section == INVALID_HANDLE_VALUE {
        return;
    }
    let view = file::MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 0);
    if view.is_null() {
        return;
    }
    let mut mbi = std::mem::zeroed::<MemoryBasicInformation>();
    let queried = memory::VirtualQuery(
        view,
        &mut mbi,
        std::mem::size_of::<MemoryBasicInformation>(),
    );
    let writable = matches!(mbi.protect & 0xff, 0x04 | 0x08);
    if queried >= std::mem::size_of::<MemoryBasicInformation>()
        && mbi.region_size >= 16
        && writable
        && guest_io_accessible(view as usize, 16, true)
    {
        let mut hdr = [0u8; 16];
        if memory::read_guest_io_bytes(view.cast(), &mut hdr).is_ok()
            && &hdr[0..8] == THEMEDATA_SIGNATURE
            && u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) == THEMEDATA_VERSION
            && remove_flags == SECTION_HASSTOCKOBJECTS
        {
            let flags =
                u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) & !SECTION_HASSTOCKOBJECTS;
            let _ = memory::write_guest_io_bytes((view as *mut u8).add(12), &flags.to_le_bytes());
        }
    }
    let _ = file::UnmapViewOfFile(view);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::CloseHandle;

    fn build_msstyles_image(color_list: &str, size_list: &str, ini: &str) -> Vec<u8> {
        let mut img = vec![0u8; 0x2000];
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        let put16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };

        // Minimal PE64 header with a single .rsrc section at RVA/Raw 0x1000.
        img[0] = b'M';
        img[1] = b'Z';
        put32(&mut img, 0x3c, 0x80);
        img[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut img, 0x84, 0x8664); // AMD64
        put16(&mut img, 0x86, 1); // NumberOfSections
        put16(&mut img, 0x94, 0xf0); // SizeOfOptionalHeader
        put16(&mut img, 0x96, 0x2022); // EXECUTABLE | DLL | LARGE_ADDRESS_AWARE
        put16(&mut img, 0x98, 0x020b); // PE32+
        put32(&mut img, 0xb8, 0x1000); // SectionAlignment
        put32(&mut img, 0xbc, 0x200); // FileAlignment
        put16(&mut img, 0xc0, 6); // MajorOS
        put16(&mut img, 0xc8, 6); // MajorSubsystem
        put32(&mut img, 0xd0, 0x2000); // SizeOfImage
        put32(&mut img, 0xd4, 0x200); // SizeOfHeaders
        put16(&mut img, 0xdc, 2); // WINDOWS_GUI
        put32(&mut img, 0x104, 16); // NumberOfRvaAndSizes
        put32(&mut img, 0x118, 0x1000); // Resource Dir RVA
        put32(&mut img, 0x11c, 0x1000); // Resource Dir Size

        let sec = 0x188;
        img[sec..sec + 5].copy_from_slice(b".rsrc");
        put32(&mut img, sec + 8, 0x1000);
        put32(&mut img, sec + 12, 0x1000);
        put32(&mut img, sec + 16, 0x1000);
        put32(&mut img, sec + 20, 0x1000);
        put32(&mut img, sec + 36, 0x4000_0040);

        let dir = &mut img[0x1000..0x2000];
        let mut cursor = 16usize + 5 * 8;
        let add_name = |dir: &mut [u8], cursor: &mut usize, text: &str| -> u32 {
            let start = *cursor;
            let units: Vec<u16> = text.encode_utf16().collect();
            dir[start..start + 2].copy_from_slice(&(units.len() as u16).to_le_bytes());
            for (i, u) in units.iter().enumerate() {
                dir[start + 2 + i * 2..start + 4 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            *cursor = (start + 2 + units.len() * 2 + 3) & !3;
            (start as u32) | 0x8000_0000
        };
        let add_res = |dir: &mut [u8],
                       cursor: &mut usize,
                       idx: usize,
                       kind: &str,
                       entry: Option<&str>,
                       payload: &[u8]| {
            let type_id = add_name(dir, cursor, kind);
            let name_id = match entry {
                Some(s) => add_name(dir, cursor, s),
                None => 1u32,
            };
            let node = *cursor;
            let lang = node + 24;
            dir[16 + idx * 8..20 + idx * 8].copy_from_slice(&type_id.to_le_bytes());
            dir[20 + idx * 8..24 + idx * 8]
                .copy_from_slice(&((node as u32) | 0x8000_0000).to_le_bytes());
            dir[node + 12..node + 16]
                .copy_from_slice(&(if entry.is_some() { 1u32 } else { 0x10000u32 }).to_le_bytes());
            dir[node + 16..node + 20].copy_from_slice(&name_id.to_le_bytes());
            dir[node + 20..node + 24].copy_from_slice(&((lang as u32) | 0x8000_0000).to_le_bytes());
            dir[lang + 12..lang + 16].copy_from_slice(&0x10000u32.to_le_bytes());
            dir[lang + 20..lang + 24].copy_from_slice(&((lang + 24) as u32).to_le_bytes());
            dir[lang + 24..lang + 28]
                .copy_from_slice(&(0x1000u32 + (lang + 40) as u32).to_le_bytes());
            dir[lang + 28..lang + 32].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            dir[lang + 40..lang + 40 + payload.len()].copy_from_slice(payload);
            *cursor = lang + 40 + ((payload.len() + 3) & !3);
        };

        let utf16_bytes =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let colors = utf16_bytes(color_list);
        let sizes = utf16_bytes(size_list);
        let res_names = utf16_bytes("STYLE_INI\0\0");
        let ini_bytes = utf16_bytes(&format!("{ini}\0"));
        dir[12..16].copy_from_slice(&5u32.to_le_bytes());
        add_res(dir, &mut cursor, 0, "COLORNAMES", None, &colors);
        add_res(dir, &mut cursor, 1, "FILERESNAMES", None, &res_names);
        add_res(
            dir,
            &mut cursor,
            2,
            "PACKTHEM_VERSION",
            None,
            &3u16.to_le_bytes(),
        );
        add_res(dir, &mut cursor, 3, "SIZENAMES", None, &sizes);
        add_res(
            dir,
            &mut cursor,
            4,
            "TEXTFILE",
            Some("STYLE_INI"),
            &ini_bytes,
        );
        assert!(cursor <= 0x1000);
        img
    }

    unsafe fn write_temp_style(tag: &str, color: &str, size: &str, ini: &str) -> String {
        let path = format!(r"C:\Theme71\{tag}.msstyles");
        let bytes = build_msstyles_image(&format!("{color}\0\0"), &format!("{size}\0\0"), ini);
        let wpath = to_wide_z(&path);
        let h = file::CreateFileW(
            wpath.as_ptr(),
            0x4000_0000, // GENERIC_WRITE
            0,
            null_mut(),
            2, // CREATE_ALWAYS
            0x80,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_ne!(
            file::WriteFile(
                h,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                &mut written,
                null_mut()
            ),
            FALSE
        );
        assert_eq!(written as usize, bytes.len());
        assert_ne!(CloseHandle(h), FALSE);
        path
    }

    unsafe fn delete_reg_values(root: HANDLE, subkey: &str, names: &[&str]) {
        let mut key = null_mut();
        if reg::RegOpenKeyExW(
            root,
            to_wide_z(subkey).as_ptr(),
            0,
            KEY_READ_WRITE,
            &mut key,
        ) == err::ERROR_SUCCESS
        {
            for name in names {
                let _ = reg::RegDeleteValueW(key, to_wide_z(name).as_ptr());
            }
            reg::RegCloseKey(key);
        }
    }

    #[test]
    fn theme71_ordinals_resolve_anonymously_and_withheld_stay_unwired() {
        type Size96 = unsafe extern "win64" fn(usize, i32) -> i32;
        type Font96 = unsafe extern "win64" fn(usize, i32, *mut u8) -> HRESULT;
        type InitTheme = unsafe extern "win64" fn(BOOL) -> HRESULT;
        type InitReg = unsafe extern "win64" fn() -> HRESULT;
        type RefreshTs = unsafe extern "win64" fn() -> HRESULT;
        type MarkSec = unsafe extern "win64" fn(HANDLE, u32, u32);
        let wired: [(u16, &str, *const ()); 6] = [
            (
                18,
                "GetThemeSysSize96",
                GetThemeSysSize96 as Size96 as *const (),
            ),
            (
                19,
                "GetThemeSysFont96",
                GetThemeSysFont96 as Font96 as *const (),
            ),
            (31, "InitUserTheme", InitUserTheme as InitTheme as *const ()),
            (
                32,
                "InitUserRegistry",
                InitUserRegistry as InitReg as *const (),
            ),
            (
                36,
                "RefreshThemeForTS",
                RefreshThemeForTS as RefreshTs as *const (),
            ),
            (63, "MarkSelection", MarkSection as MarkSec as *const ()),
        ];
        for (ord, name, ptr) in wired {
            assert_eq!(
                crate::lookup_ordinal("uxtheme.dll", ord),
                Some(ptr),
                "ord #{ord}"
            );
            assert_eq!(crate::lookup("uxtheme.dll", name), None);
            assert_eq!(crate::lookup("uxtheme.dll", &format!("#{ord}")), None);
        }
        assert_eq!(crate::lookup("uxtheme.dll", "MarkSection"), None);
    }

    #[test]
    fn sys_size_96_and_sys_font_96_validate_and_return_unscaled_metrics() {
        let _mount = crate::path::tests::temp_mount(r"C:\Theme71");
        unsafe {
            let ini = "[SysMetrics]\r\n\
                SizingBorderWidth=4\r\n\
                ScrollbarWidth=19\r\n\
                CaptionBarHeight=27\r\n\
                CaptionFont=Segoe UI, 12, Bold\r\n\
                IconTitleFont=Tahoma, 9, Italic\r\n\
                [Window.Caption]\r\nBgType=BorderFill\r\nFillColor=10 20 30\r\n";
            let style_path = write_temp_style("dpi96", "Sky", "Normal", ini);
            let wpath = to_wide_z(&style_path);

            let mut hfile = 0usize;
            assert_eq!(
                visual::files::OpenThemeFile(wpath.as_ptr(), null(), null(), &mut hfile, 0),
                S_OK
            );
            assert_eq!(visual::files::ApplyTheme(hfile, null(), null_mut()), S_OK);
            assert_eq!(visual::files::CloseThemeFile(hfile), S_OK);

            // Negative checks on #18: NULL and invalid handle -> 0 + E_HANDLE.
            assert_eq!(GetThemeSysSize96(0, 31), 0);
            assert_eq!(teb::last_error(), E_HANDLE as u32);
            assert_eq!(GetThemeSysSize96(0xdead_beef, 31), 0);
            assert_eq!(teb::last_error(), E_HANDLE as u32);

            let cls = to_wide_z("Window");
            let h192 = visual::OpenThemeDataForDpi(null_mut(), cls.as_ptr(), 192);
            assert_ne!(h192, 0);

            // #18 valid and invalid SM_* IDs.
            assert_eq!(GetThemeSysSize96(h192, 32), 4);
            assert_eq!(teb::last_error(), 0);
            assert_eq!(GetThemeSysSize96(h192, 33), 4);
            assert_eq!(GetThemeSysSize96(h192, 2), 19);
            assert_eq!(GetThemeSysSize96(h192, 31), 27);
            assert_eq!(GetThemeSysSize96(h192, 999), 0);
            assert_eq!(teb::last_error(), E_INVALIDARG as u32);

            // #19 negative validation order: E_HANDLE before E_POINTER before E_INVALIDARG.
            let mut lf_raw = [0x5au8; LOGFONTW_BYTES + 2];
            assert_eq!(GetThemeSysFont96(0, 801, null_mut()), E_HANDLE);
            assert_eq!(GetThemeSysFont96(h192, 801, null_mut()), E_POINTER);
            assert_eq!(
                GetThemeSysFont96(h192, 801, 0x1000usize as *mut u8),
                E_POINTER
            );
            assert_eq!(
                GetThemeSysFont96(h192, 800, lf_raw.as_mut_ptr().add(1)),
                E_INVALIDARG
            );
            assert_eq!(
                GetThemeSysFont96(h192, 807, lf_raw.as_mut_ptr().add(1)),
                E_INVALIDARG
            );

            // #19 at unaligned (+1) output returns 96-DPI height (-16) even on 192-DPI handle (-32).
            let mut lf192 = [0u8; LOGFONTW_BYTES];
            assert_eq!(
                super::super::GetThemeSysFont(h192, 801, lf192.as_mut_ptr()),
                S_OK
            );
            assert_eq!(i32::from_le_bytes(lf192[0..4].try_into().unwrap()), -32);

            assert_eq!(
                GetThemeSysFont96(h192, 801, lf_raw.as_mut_ptr().add(1)),
                S_OK
            );
            assert_eq!((lf_raw[0], lf_raw[LOGFONTW_BYTES + 1]), (0x5a, 0x5a));
            let lf96 = &lf_raw[1..1 + LOGFONTW_BYTES];
            assert_eq!(i32::from_le_bytes(lf96[0..4].try_into().unwrap()), -16);
            assert_eq!(i32::from_le_bytes(lf96[16..20].try_into().unwrap()), 700);
            assert_eq!(decode_wide_z(&lf96[28..92]), "Segoe UI");

            // Fallback to 96-DPI system font when [SysMetrics] omits TMT_MENUFONT (803).
            let mut lf_menu = [0u8; LOGFONTW_BYTES];
            assert_eq!(GetThemeSysFont96(h192, 803, lf_menu.as_mut_ptr()), S_OK);
            assert_ne!(i32::from_le_bytes(lf_menu[0..4].try_into().unwrap()), 0);

            assert_eq!(visual::CloseThemeData(h192), S_OK);
            assert_eq!(GetThemeSysSize96(h192, 31), 0);
            assert_eq!(teb::last_error(), E_HANDLE as u32);
            assert_eq!(GetThemeSysFont96(h192, 801, lf_menu.as_mut_ptr()), E_HANDLE);

            assert_eq!(visual::files::ApplyTheme(0, null(), null_mut()), S_OK);
            file::DeleteFileW(wpath.as_ptr());
        }
    }

    #[test]
    fn init_user_registry_and_theme_and_refresh_synchronize_guest_state() {
        let _mount = crate::path::tests::temp_mount(r"C:\Theme71");
        unsafe {
            let ini_a = "[Window.Caption]\r\nBgType=BorderFill\r\nFillColor=1 2 3\r\n";
            let ini_b = "[Window.Caption]\r\nBgType=BorderFill\r\nFillColor=4 5 6\r\n";
            let style_a = write_temp_style("reg_a", "Ocean", "Normal", ini_a);
            let style_b = write_temp_style("reg_b", "Amber", "Large", ini_b);

            let tm_vals = [
                "LMVersion",
                "LMOverRide",
                "DllName",
                "ColorName",
                "SizeName",
                "ThemeActive",
                "LoadedBefore",
            ];
            delete_reg_values(HKLM, THEME_MANAGER, &tm_vals);
            delete_reg_values(HKCU, THEME_MANAGER, &tm_vals);
            delete_reg_values(HKCU, POLICIES_SYSTEM, &["SetVisualStyle"]);
            let _ = visual::files::ApplyTheme(0, null(), null_mut());

            // #32 with HKLM ThemeManager populated and LMOverRide=1 copies to HKCU.
            let mut hklm = null_mut();
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKLM,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hklm,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_write_int(hklm, "LMVersion", 103), S_OK);
            assert_eq!(reg_write_int(hklm, "LMOverRide", 1), S_OK);
            assert_eq!(reg_write_string(hklm, "DllName", REG_SZ, &style_a), S_OK);
            assert_eq!(reg_write_int(hklm, "ThemeActive", 1), S_OK);
            assert_eq!(reg_write_int(hklm, "LoadedBefore", 0), S_OK);
            reg::RegCloseKey(hklm);

            let mut hkcu = null_mut();
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hkcu,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_write_int(hkcu, "LMVersion", 100), S_OK);
            assert_eq!(reg_write_string(hkcu, "ColorName", REG_SZ, "Stale"), S_OK);
            assert_eq!(reg_write_string(hkcu, "SizeName", REG_SZ, "Stale"), S_OK);
            reg::RegCloseKey(hkcu);

            assert_eq!(InitUserRegistry(), S_OK);

            // Verify HKCU updated, DllName written as REG_EXPAND_SZ, LMOverRide skipped,
            // ColorName/SizeName deleted, and HKLM LoadedBefore flipped 0 -> 1.
            let mut check_cu = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ,
                    &mut check_cu
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_read_int(check_cu, "LMVersion"), Some(103));
            assert_eq!(reg_read_int(check_cu, "LMOverRide"), None);
            assert_eq!(reg_read_int(check_cu, "LoadedBefore"), Some(0));
            let (dll_ty, dll_raw) = reg_query_raw(check_cu, "DllName").unwrap();
            assert_eq!(dll_ty, REG_EXPAND_SZ);
            assert_eq!(decode_wide_z(&dll_raw), style_a);
            assert_eq!(reg_read_string(check_cu, "ColorName"), None);
            assert_eq!(reg_read_string(check_cu, "SizeName"), None);
            reg::RegCloseKey(check_cu);

            let mut check_lm = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKLM,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ,
                    &mut check_lm
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_read_int(check_lm, "LoadedBefore"), Some(1));
            reg::RegCloseKey(check_lm);

            // #31 InitUserTheme(TRUE) with no policy does not run ApplyTheme or rewrite LoadedBefore.
            assert_eq!(InitUserTheme(TRUE), S_OK);
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ,
                    &mut check_cu
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_read_int(check_cu, "LoadedBefore"), Some(0));
            assert_eq!(reg_read_string(check_cu, "ColorName"), None);
            reg::RegCloseKey(check_cu);

            // #31 InitUserTheme(FALSE) applies style_a and updates ColorName/SizeName/LoadedBefore.
            assert_eq!(InitUserTheme(FALSE), S_OK);
            assert_eq!(visual::IsThemeActive(), TRUE);
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ,
                    &mut check_cu
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_read_int(check_cu, "LoadedBefore"), Some(1));
            assert_eq!(
                reg_read_string(check_cu, "ColorName").as_deref(),
                Some("Ocean")
            );
            reg::RegCloseKey(check_cu);
            let mut name = [0u16; 260];
            let mut color = [0u16; 64];
            let mut size = [0u16; 64];
            assert_eq!(
                visual::GetCurrentThemeName(
                    name.as_mut_ptr(),
                    260,
                    color.as_mut_ptr(),
                    64,
                    size.as_mut_ptr(),
                    64,
                ),
                S_OK
            );
            assert_eq!(String::from_utf16_lossy(&color[..5]), "Ocean");

            // #32 with bumped LMVersion and LMOverRide=0 preserves existing HKCU DllName/ColorName.
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKLM,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ_WRITE,
                    &mut hklm
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_write_int(hklm, "LMVersion", 104), S_OK);
            assert_eq!(reg_write_int(hklm, "LMOverRide", 0), S_OK);
            assert_eq!(reg_write_string(hklm, "DllName", REG_SZ, &style_b), S_OK);
            reg::RegCloseKey(hklm);
            assert_eq!(InitUserRegistry(), S_OK);
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    KEY_READ,
                    &mut check_cu
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_read_int(check_cu, "LMVersion"), Some(104));
            assert!(reg_read_string(check_cu, "DllName")
                .as_deref()
                .map_or(false, |s| s.eq_ignore_ascii_case(&style_a)));
            assert_eq!(
                reg_read_string(check_cu, "ColorName").as_deref(),
                Some("Ocean")
            );
            reg::RegCloseKey(check_cu);

            // Policy SetVisualStyle forces style_b even when fPolicyCheckOnly=TRUE.
            let mut pol = null_mut();
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    to_wide_z(POLICIES_SYSTEM).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut pol,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                reg_write_string(pol, "SetVisualStyle", REG_SZ, &style_b),
                S_OK
            );
            reg::RegCloseKey(pol);

            assert_eq!(InitUserTheme(TRUE), S_OK);
            assert_eq!(visual::IsThemeActive(), TRUE);
            assert_eq!(
                visual::GetCurrentThemeName(
                    name.as_mut_ptr(),
                    260,
                    color.as_mut_ptr(),
                    64,
                    size.as_mut_ptr(),
                    64,
                ),
                S_OK
            );
            assert_eq!(String::from_utf16_lossy(&color[..5]), "Amber");

            // Empty SetVisualStyle policy disables theming via RefreshThemeForTS (#36).
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU,
                    to_wide_z(POLICIES_SYSTEM).as_ptr(),
                    0,
                    KEY_READ_WRITE,
                    &mut pol,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(reg_write_string(pol, "SetVisualStyle", REG_SZ, ""), S_OK);
            reg::RegCloseKey(pol);
            assert_eq!(RefreshThemeForTS(), S_OK);
            assert_eq!(visual::IsThemeActive(), FALSE);

            // Clean up registry and temp files.
            delete_reg_values(HKCU, POLICIES_SYSTEM, &["SetVisualStyle"]);
            delete_reg_values(HKLM, THEME_MANAGER, &tm_vals);
            delete_reg_values(HKCU, THEME_MANAGER, &tm_vals);
            let _ = visual::files::ApplyTheme(0, null(), null_mut());
            file::DeleteFileW(to_wide_z(&style_a).as_ptr());
            file::DeleteFileW(to_wide_z(&style_b).as_ptr());
        }
    }

    #[test]
    fn mark_section_clears_stock_object_bit_only_on_valid_beginthm_v6_header() {
        unsafe {
            // Null / invalid handles are safe no-ops.
            MarkSection(null_mut(), 0, SECTION_HASSTOCKOBJECTS);
            MarkSection(INVALID_HANDLE_VALUE, 0, SECTION_HASSTOCKOBJECTS);

            let hmap = file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                0x04, // PAGE_READWRITE
                0,
                4096,
                null(),
            );
            assert!(!hmap.is_null());
            let view = file::MapViewOfFile(hmap, FILE_MAP_WRITE, 0, 0, 0).cast::<u8>();
            assert!(!view.is_null());

            // 1. Valid BEGINTHM + version 0x10006 + flags 0x7: remove_flags != 4 leaves unchanged.
            std::ptr::copy_nonoverlapping(THEMEDATA_SIGNATURE.as_ptr(), view, 8);
            (view.add(8) as *mut u32).write_unaligned(THEMEDATA_VERSION);
            (view.add(12) as *mut u32).write_unaligned(0x7);

            MarkSection(hmap, 0, 1);
            assert_eq!((view.add(12) as *const u32).read_unaligned(), 0x7);
            MarkSection(hmap, 0, 0);
            assert_eq!((view.add(12) as *const u32).read_unaligned(), 0x7);

            // 2. remove_flags == 4 clears bit 2 (0x7 -> 0x3) preserving other bits.
            MarkSection(hmap, 0, SECTION_HASSTOCKOBJECTS);
            assert_eq!((view.add(12) as *const u32).read_unaligned(), 0x3);

            // 3. Wrong version leaves flags untouched.
            (view.add(8) as *mut u32).write_unaligned(0x10005);
            (view.add(12) as *mut u32).write_unaligned(0x7);
            MarkSection(hmap, 0, SECTION_HASSTOCKOBJECTS);
            assert_eq!((view.add(12) as *const u32).read_unaligned(), 0x7);

            // 4. Wrong signature leaves flags untouched.
            std::ptr::copy_nonoverlapping(b"NOTTHEME".as_ptr(), view, 8);
            (view.add(8) as *mut u32).write_unaligned(THEMEDATA_VERSION);
            (view.add(12) as *mut u32).write_unaligned(0x7);
            MarkSection(hmap, 0, SECTION_HASSTOCKOBJECTS);
            assert_eq!((view.add(12) as *const u32).read_unaligned(), 0x7);

            assert_ne!(file::UnmapViewOfFile(view.cast()), FALSE);
            assert_ne!(CloseHandle(hmap), FALSE);
        }
    }
}
