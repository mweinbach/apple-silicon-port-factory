//! Guest-local `imm32.dll!CtfImmSetDefaultRemoteKeyboardLayout` implementation
//! replacing the Wine 12 stub (`imm32::client469`).
//!
//! # Implemented export (1 `imm32.dll` export)
//! - `imm32!CtfImmSetDefaultRemoteKeyboardLayout(dw_hkl: u32, hkey: HANDLE) -> BOOL`:
//!   In retail Windows x64 `imm32.dll`, this export is an unconditional tail-jump
//!   to `msctf.dll!TF_SetDefaultRemoteKeyboardLayout`.
//!   1. When `dw_hkl != 0`:
//!      - If `(dw_hkl & 0x00FF_0000) < 0x0020_0000`, reads the guest's primary
//!        preloaded layout from `HKCU\Keyboard Layout\Preload` value `"1"` and
//!        optional `HKCU\Keyboard Layout\Substitutes\<val>` (base-16 `wcstoul`,
//!        effective layout = `if subst != 0 { subst } else { preload }`). If
//!        `(dw_hkl as u16) == (effective as u16)`, returns `FALSE` immediately
//!        without creating or modifying `Software\Microsoft\CTF\RemoteSession`.
//!      - Maps `dw_hkl` via the 10-entry retail `MapHKLtoInBoxTip` table to an
//!        inbox CJK TIP `(CLSID, Profile)` pair.
//!   2. Creates or opens `Software\Microsoft\CTF\RemoteSession` under `hkey`
//!      with `KEY_READ | KEY_WRITE` (`0x2001F`). Returns `FALSE` on failure.
//!   3. Writes `CLSID` (`REG_SZ`), `Profile` (`REG_SZ`), and `KeyboardLayout`
//!      (`REG_DWORD`, `MAKELONG(langid, langid)` when mapped, else `0`; empty
//!      strings `""` when unmapped or `dw_hkl == 0`), closes the subkey, preserves
//!      thread `LastError`, and returns `TRUE`.
//!
//! # Primary factual ABI & consumer evidence (static retail AMD64 PE/PDB inspection)
//! Verified across retail AMD64 `imm32.dll` builds `10.0.10240.16384`
//! (`cc7ae51d7d116d2867fc9398ae962e8faf4d7684d28e88094c11144e150712a4`, PDB
//! `3EEA6D1B658740068F9084E34D5A99C81`, ord `#23` RVA `0x5280`), `10.0.14393.0`
//! (`59c87761ad509bd096c2f35257c2370fb94b95160cb63fb9e66dfd8210ab002a`, ord `#23`
//! RVA `0x5320`), `10.0.19041.1` (`1f214250...`, ord `#23` RVA `0x5990`),
//! `10.0.26100.1150` (`676b997f913bef15fef33edf7dc93ca45649552d2b11df177a6ac5becc72d788`,
//! PDB `25CADF3461984B627EDDA4DCD483EFFA1`, ord `#39` RVA `0xb7b0`), and
//! `10.0.28000.3614` (`39461bd9...`, PDB `70C692ACE345DDBDF70BD6F1784466B71`,
//! ord `#39` RVA `0xb920`):
//! - Every build tail-jumps directly to `msctf.dll!TF_SetDefaultRemoteKeyboardLayout`
//!   (`10.0.10240.16384` ord `#68` RVA `0x3d0f0`, `MapHKLtoInBoxTip` `0x5acc8`,
//!   table `0xef9e0`; `10.0.26100.863` PDB `58392545FF01604611B51A4DF33453861`,
//!   ord `#73` RVA `0x95580`, `CPreloadList::Init` `0x94814`, `MapHKLtoInBoxTip`
//!   `0xb8cb8`, 10-entry table `0x100370`, `CLSIDToStringW` `0x4e8e0`).
//! - Retail caller: `user32.dll!GetRemoteKeyboardLayout` (`10.0.26100.712`,
//!   `0x4a264` with `dw_hkl = 0` to clear, `0x4a2e4` with `dw_hkl = layout`).
//! - Retail consumer: `msctf.dll!CInputProfilesMasterList::Load` (`0xba7a3`)
//!   reads `Software\Microsoft\CTF\RemoteSession` (`CLSID`, `Profile`,
//!   `KeyboardLayout`).
//!
//! # Audited candidates intentionally withheld
//! - `imm32!ImmRegisterClient` (`10240`/`14393`/`19041` ord `#105`, `26100`/`28000`
//!   ord `#9`, `?ImmRegisterClient@@YAHPEAUtagSHAREDINFO@@PEAUHINSTANCE__@@@Z`):
//!   blindly copies private `tagSHAREDINFO` (`0x238` bytes in Win10 10240–19041 vs
//!   `0x240` bytes in Win11 26100–28000) into `imm32!gSharedInfo` and updates
//!   private `gpsi`/`ghInst`/`g_systemCallFilterId`. `user32!gSharedInfo` is not
//!   exported or backed by a guest-mapped win32k handle table in `win32-rt`, so no
//!   genuine guest-positive producer-consumer path exists.
//! - `imm32!ImmPenAuxInput`: absent from all retail AMD64 `imm32.dll` builds
//!   (`10240`, `14393`, `19041`, `26100`, `28000`; NT 5.1 x86 legacy export only).
//!
//! # Documented limits
//! - Strictly guest-local virtual registry state only (`HKCU` respects guest
//!   `RegOverridePredefKey` in this single-user-SID runtime); no host OS or RDP
//!   session state is touched.

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::ptr::null_mut;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_READ_WRITE: u32 = 0x0002_001F;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const PRELOAD_QUERY_CCH: usize = 16;

const REMOTE_SESSION_SUBKEY_W: &[u16] = &[
    b'S' as u16,
    b'o' as u16,
    b'f' as u16,
    b't' as u16,
    b'w' as u16,
    b'a' as u16,
    b'r' as u16,
    b'e' as u16,
    b'\\' as u16,
    b'M' as u16,
    b'i' as u16,
    b'c' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b'o' as u16,
    b'f' as u16,
    b't' as u16,
    b'\\' as u16,
    b'C' as u16,
    b'T' as u16,
    b'F' as u16,
    b'\\' as u16,
    b'R' as u16,
    b'e' as u16,
    b'm' as u16,
    b'o' as u16,
    b't' as u16,
    b'e' as u16,
    b'S' as u16,
    b'e' as u16,
    b's' as u16,
    b's' as u16,
    b'i' as u16,
    b'o' as u16,
    b'n' as u16,
    0,
];

const PRELOAD_SUBKEY_W: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'y' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b' ' as u16,
    b'L' as u16,
    b'a' as u16,
    b'y' as u16,
    b'o' as u16,
    b'u' as u16,
    b't' as u16,
    b'\\' as u16,
    b'P' as u16,
    b'r' as u16,
    b'e' as u16,
    b'l' as u16,
    b'o' as u16,
    b'a' as u16,
    b'd' as u16,
    0,
];

const SUBSTITUTES_SUBKEY_W: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'y' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b' ' as u16,
    b'L' as u16,
    b'a' as u16,
    b'y' as u16,
    b'o' as u16,
    b'u' as u16,
    b't' as u16,
    b'\\' as u16,
    b'S' as u16,
    b'u' as u16,
    b'b' as u16,
    b's' as u16,
    b't' as u16,
    b'i' as u16,
    b't' as u16,
    b'u' as u16,
    b't' as u16,
    b'e' as u16,
    b's' as u16,
    0,
];

const VALUE_ONE_W: &[u16] = &[b'1' as u16, 0];
const VALUE_CLSID_W: &[u16] = &[
    b'C' as u16,
    b'L' as u16,
    b'S' as u16,
    b'I' as u16,
    b'D' as u16,
    0,
];
const VALUE_PROFILE_W: &[u16] = &[
    b'P' as u16,
    b'r' as u16,
    b'o' as u16,
    b'f' as u16,
    b'i' as u16,
    b'l' as u16,
    b'e' as u16,
    0,
];
const VALUE_KEYBOARD_LAYOUT_W: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'y' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b'L' as u16,
    b'a' as u16,
    b'y' as u16,
    b'o' as u16,
    b'u' as u16,
    b't' as u16,
    0,
];

/// Retail 10-entry `msctf!MapHKLtoInBoxTip` table (`10.0.10240.16384` RVA `0xef9e0`,
/// `10.0.26100.863` RVA `0x100370`): `(dwHkl, CLSID, Profile)`.
const INBOX_TIP_MAP: &[(u32, &str, &str)] = &[
    (
        0xE008_0404,
        "{B115690A-EA02-48D5-A231-E3578D2FDF80}",
        "{B2F9C502-1742-11D4-9790-0080C882687E}",
    ),
    (
        0xE001_0404,
        "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
        "{761309DE-317A-11D4-9B5D-0080C882687E}",
    ),
    (
        0xE009_0404,
        "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
        "{F3BA907A-6C7E-11D4-97FA-0080C882687E}",
    ),
    (
        0xE002_0404,
        "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
        "{4BDF9F03-C7D3-11D4-B2AB-0080C882687E}",
    ),
    (
        0xE003_0404,
        "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
        "{6024B45F-5C54-11D4-B921-0080C882687E}",
    ),
    (
        0xE00E_0804,
        "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}",
        "{F3BA9077-6C7E-11D4-97FA-0080C882687E}",
    ),
    (
        0xE006_0404,
        "{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}",
        "{037B2C25-480C-4D7F-B027-D6CA6B69788A}",
    ),
    (
        0xE005_0404,
        "{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}",
        "{D38EFF65-AA46-4FD5-91A7-67845FB02F5B}",
    ),
    (
        0xE001_0411,
        "{03B5835F-F03C-411B-9CE2-AA23E1171E36}",
        "{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}",
    ),
    (
        0xE001_0412,
        "{A028AE76-01B1-46C2-99C4-ACD9858AE02F}",
        "{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}",
    ),
];

const _: () = {
    assert!(INBOX_TIP_MAP.len() == 10);
    let mut i = 0;
    while i < INBOX_TIP_MAP.len() {
        let (_, clsid, profile) = INBOX_TIP_MAP[i];
        assert!(clsid.len() == 38);
        assert!(profile.len() == 38);
        i += 1;
    }
};

fn map_hkl_to_inbox_tip(dw_hkl: u32) -> Option<(&'static str, &'static str)> {
    INBOX_TIP_MAP
        .iter()
        .find(|&&(hkl, _, _)| hkl == dw_hkl)
        .map(|&(_, clsid, profile)| (clsid, profile))
}

/// Parses a NUL-terminated UTF-16 string with base-16 `wcstoul` semantics.
fn parse_hex_u32(units: &[u16]) -> u32 {
    let mut i = 0usize;
    while i < units.len() {
        let c = units[i];
        if c == 0 {
            return 0;
        }
        if matches!(c, 0x09..=0x0D | 0x20) {
            i += 1;
        } else {
            break;
        }
    }
    let mut neg = false;
    if i < units.len() {
        if units[i] == b'-' as u16 {
            neg = true;
            i += 1;
        } else if units[i] == b'+' as u16 {
            i += 1;
        }
    }
    if i + 1 < units.len()
        && units[i] == b'0' as u16
        && (units[i + 1] == b'x' as u16 || units[i + 1] == b'X' as u16)
    {
        if i + 2 < units.len() && hex_digit(units[i + 2]).is_some() {
            i += 2;
        }
    }
    let mut acc: u32 = 0;
    let mut any = false;
    let mut overflow = false;
    while i < units.len() {
        let Some(d) = hex_digit(units[i]) else {
            break;
        };
        any = true;
        if let Some(next) = acc.checked_mul(16).and_then(|v| v.checked_add(d)) {
            acc = next;
        } else {
            overflow = true;
            acc = u32::MAX;
        }
        i += 1;
    }
    if !any {
        0
    } else if overflow {
        u32::MAX
    } else if neg {
        acc.wrapping_neg()
    } else {
        acc
    }
}

#[inline]
fn hex_digit(ch: u16) -> Option<u32> {
    match ch {
        0x30..=0x39 => Some((ch - 0x30) as u32),
        0x41..=0x46 => Some((ch - 0x41 + 10) as u32),
        0x61..=0x66 => Some((ch - 0x61 + 10) as u32),
        _ => None,
    }
}

/// Queries up to 16 UTF-16 code units (matching `CMyRegKey::QueryValueCch(..., 16)`).
unsafe fn query_reg_cch16(key: HANDLE, value_name: *const u16) -> Option<[u16; PRELOAD_QUERY_CCH]> {
    let mut buf = [0u16; PRELOAD_QUERY_CCH];
    let mut ty = 0u32;
    let mut bytes = (PRELOAD_QUERY_CCH * 2) as u32;
    let rc = RegQueryValueExW(
        key,
        value_name,
        null_mut(),
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if rc != err::ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let count = ((bytes as usize) / 2).min(PRELOAD_QUERY_CCH - 1);
    buf[count] = 0;
    buf[PRELOAD_QUERY_CCH - 1] = 0;
    Some(buf)
}

/// Resolves the primary preloaded layout (`CPreloadList::Init` + `Substitutes`)
/// from guest `HKCU\Keyboard Layout\{Preload,Substitutes}`.
unsafe fn primary_preload_layout() -> u32 {
    let mut h_preload: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PRELOAD_SUBKEY_W.as_ptr(),
        0,
        KEY_READ,
        &mut h_preload,
    ) != err::ERROR_SUCCESS
        || h_preload.is_null()
    {
        return 0;
    }
    let raw_primary = query_reg_cch16(h_preload, VALUE_ONE_W.as_ptr());
    let _ = RegCloseKey(h_preload);
    let Some(primary_units) = raw_primary else {
        return 0;
    };
    let preload_id = parse_hex_u32(&primary_units);

    let mut subst_id = 0u32;
    let mut h_subst: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        SUBSTITUTES_SUBKEY_W.as_ptr(),
        0,
        KEY_READ,
        &mut h_subst,
    ) == err::ERROR_SUCCESS
        && !h_subst.is_null()
    {
        if let Some(subst_units) = query_reg_cch16(h_subst, primary_units.as_ptr()) {
            subst_id = parse_hex_u32(&subst_units);
        }
        let _ = RegCloseKey(h_subst);
    }

    if subst_id != 0 {
        subst_id
    } else {
        preload_id
    }
}

unsafe fn set_reg_sz_ascii(key: HANDLE, value_name: *const u16, value: &str) -> bool {
    let mut wide = [0u16; 64];
    let bytes = value.as_bytes();
    let len = bytes.len().min(wide.len() - 1);
    for i in 0..len {
        wide[i] = bytes[i] as u16;
    }
    wide[len] = 0;
    let byte_len = ((len + 1) * 2) as u32;
    RegSetValueExW(key, value_name, 0, REG_SZ, wide.as_ptr().cast(), byte_len) == err::ERROR_SUCCESS
}

/// Configures or clears `Software\Microsoft\CTF\RemoteSession` (`CLSID`, `Profile`,
/// `KeyboardLayout`) under `hkey` for a remote session default layout, mirroring
/// retail `imm32!CtfImmSetDefaultRemoteKeyboardLayout` ->
/// `msctf!TF_SetDefaultRemoteKeyboardLayout`.
pub unsafe extern "win64" fn CtfImmSetDefaultRemoteKeyboardLayout(
    dw_hkl: u32,
    hkey: HANDLE,
) -> BOOL {
    let saved = teb::last_error();

    let mut mapped: Option<(&'static str, &'static str)> = None;
    if dw_hkl != 0 {
        if (dw_hkl & 0x00FF_0000) < 0x0020_0000 {
            let effective_preload = primary_preload_layout();
            if (dw_hkl as u16) == (effective_preload as u16) {
                teb::set_last_error(saved);
                return FALSE;
            }
        }
        mapped = map_hkl_to_inbox_tip(dw_hkl);
    }

    let mut subkey: HANDLE = null_mut();
    let mut disp = 0u32;
    let rc = RegCreateKeyExW(
        hkey,
        REMOTE_SESSION_SUBKEY_W.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE,
        null_mut(),
        &mut subkey,
        &mut disp,
    );
    if rc != err::ERROR_SUCCESS || subkey.is_null() {
        teb::set_last_error(saved);
        return FALSE;
    }

    let (clsid, profile, kb_layout) = match mapped {
        Some((clsid, profile)) => {
            let lang = (dw_hkl & 0xFFFF) as u32;
            (clsid, profile, (lang << 16) | lang)
        }
        None => ("", "", 0u32),
    };

    let kb_bytes = kb_layout.to_le_bytes();
    let written = set_reg_sz_ascii(subkey, VALUE_CLSID_W.as_ptr(), clsid)
        && set_reg_sz_ascii(subkey, VALUE_PROFILE_W.as_ptr(), profile)
        && RegSetValueExW(
            subkey,
            VALUE_KEYBOARD_LAYOUT_W.as_ptr(),
            0,
            REG_DWORD,
            kb_bytes.as_ptr(),
            kb_bytes.len() as u32,
        ) == err::ERROR_SUCCESS;
    let _ = RegCloseKey(subkey);

    teb::set_last_error(saved);
    if written {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey};

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const HKCU_SIGN_EXT: HANDLE = 0xFFFF_FFFF_8000_0001usize as HANDLE;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct HkcuIsoGuard {
        iso_root: HANDLE,
        iso_subkey: Vec<u16>,
    }

    impl HkcuIsoGuard {
        unsafe fn new(tag: &str) -> Self {
            let iso_subkey = wide_z(&format!("Software\\PortFactoryTest\\{tag}"));
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, iso_subkey.as_ptr());
            let mut iso_root: HANDLE = null_mut();
            let mut disp = 0u32;
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                iso_subkey.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut iso_root,
                &mut disp,
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            assert_eq!(
                RegOverridePredefKey(HKEY_CURRENT_USER, iso_root),
                err::ERROR_SUCCESS
            );
            Self {
                iso_root,
                iso_subkey,
            }
        }

        unsafe fn set_sz(&self, subkey: &str, name: &str, val: &str) {
            let sub_w = wide_z(subkey);
            let name_w = wide_z(name);
            let val_w = wide_z(val);
            let mut hk: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hk,
                    name_w.as_ptr(),
                    0,
                    REG_SZ,
                    val_w.as_ptr().cast(),
                    (val_w.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hk), err::ERROR_SUCCESS);
        }

        unsafe fn delete_val(&self, subkey: &str, name: &str) {
            let sub_w = wide_z(subkey);
            let name_w = wide_z(name);
            let mut hk: HANDLE = null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut hk,
            ) == err::ERROR_SUCCESS
                && !hk.is_null()
            {
                let _ = RegDeleteValueW(hk, name_w.as_ptr());
                let _ = RegCloseKey(hk);
            }
        }

        unsafe fn create_target(&self, rel: &str) -> HANDLE {
            let sub_w = wide_z(rel);
            let mut hk: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            hk
        }
    }

    impl Drop for HkcuIsoGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_CURRENT_USER, null_mut());
                if !self.iso_root.is_null() {
                    let _ = RegCloseKey(self.iso_root);
                }
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, self.iso_subkey.as_ptr());
            }
        }
    }

    unsafe fn read_remote_session(parent: HANDLE) -> Option<(String, u32, String, u32, u32)> {
        let mut hk: HANDLE = null_mut();
        if RegOpenKeyExW(
            parent,
            REMOTE_SESSION_SUBKEY_W.as_ptr(),
            0,
            KEY_READ,
            &mut hk,
        ) != err::ERROR_SUCCESS
            || hk.is_null()
        {
            return None;
        }

        let mut clsid_buf = [0u16; 64];
        let mut clsid_ty = 0u32;
        let mut clsid_bytes = (clsid_buf.len() * 2) as u32;
        assert_eq!(
            RegQueryValueExW(
                hk,
                VALUE_CLSID_W.as_ptr(),
                null_mut(),
                &mut clsid_ty,
                clsid_buf.as_mut_ptr().cast(),
                &mut clsid_bytes,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(clsid_ty, REG_SZ);
        let clsid_len = clsid_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(clsid_buf.len());
        let clsid = String::from_utf16_lossy(&clsid_buf[..clsid_len]);

        let mut prof_buf = [0u16; 64];
        let mut prof_ty = 0u32;
        let mut prof_bytes = (prof_buf.len() * 2) as u32;
        assert_eq!(
            RegQueryValueExW(
                hk,
                VALUE_PROFILE_W.as_ptr(),
                null_mut(),
                &mut prof_ty,
                prof_buf.as_mut_ptr().cast(),
                &mut prof_bytes,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(prof_ty, REG_SZ);
        let prof_len = prof_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(prof_buf.len());
        let profile = String::from_utf16_lossy(&prof_buf[..prof_len]);

        let mut kb_raw = [0u8; 4];
        let mut kb_ty = 0u32;
        let mut kb_bytes = 4u32;
        assert_eq!(
            RegQueryValueExW(
                hk,
                VALUE_KEYBOARD_LAYOUT_W.as_ptr(),
                null_mut(),
                &mut kb_ty,
                kb_raw.as_mut_ptr(),
                &mut kb_bytes,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(kb_ty, REG_DWORD);
        assert_eq!(kb_bytes, 4);
        assert_eq!(RegCloseKey(hk), err::ERROR_SUCCESS);

        Some((
            clsid,
            clsid_bytes,
            profile,
            prof_bytes,
            u32::from_le_bytes(kb_raw),
        ))
    }

    #[test]
    fn parse_hex_u32_matches_wcstoul_base16() {
        assert_eq!(parse_hex_u32(&wide_z("00000409")), 0x0000_0409);
        assert_eq!(parse_hex_u32(&wide_z("  0xE0010411")), 0xE001_0411);
        assert_eq!(parse_hex_u32(&wide_z("d0010409xyz")), 0xD001_0409);
        assert_eq!(parse_hex_u32(&wide_z("0x")), 0);
        assert_eq!(parse_hex_u32(&wide_z("")), 0);
        assert_eq!(parse_hex_u32(&wide_z("FFFFFFFFF")), u32::MAX);
    }

    #[test]
    fn export_binds_and_withheld_imm32_exports_stay_wine_stubs() {
        let ptr = crate::lookup("imm32.dll", "CtfImmSetDefaultRemoteKeyboardLayout")
            .expect("CtfImmSetDefaultRemoteKeyboardLayout export");
        assert_eq!(ptr, CtfImmSetDefaultRemoteKeyboardLayout as *const ());
        assert!(!crate::is_wine_stub(ptr));

        for withheld in ["ImmPenAuxInput", "ImmRegisterClient"] {
            let stub_ptr = crate::lookup("imm32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(stub_ptr),
                "{withheld} must remain wine stub"
            );
        }
    }

    #[test]
    fn remote_keyboard_layout_maps_all_inbox_tips_respects_preload_and_clears() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = HkcuIsoGuard::new("Client469Unit");
            guard.set_sz(r"Keyboard Layout\Preload", "1", "00000409");

            let target = guard.create_target("TargetA");

            // All 10 retail inbox CJK TIPs write exact CLSID, Profile, and MAKELONG(lang, lang).
            for &(hkl, exp_clsid, exp_prof) in INBOX_TIP_MAP {
                teb::set_last_error(0x4690_0001);
                assert_eq!(CtfImmSetDefaultRemoteKeyboardLayout(hkl, target), TRUE);
                assert_eq!(teb::last_error(), 0x4690_0001);
                let (clsid, clsid_b, prof, prof_b, kb) =
                    read_remote_session(target).expect("RemoteSession key");
                let lang = hkl & 0xFFFF;
                assert_eq!(clsid, exp_clsid);
                assert_eq!(clsid_b, 78);
                assert_eq!(prof, exp_prof);
                assert_eq!(prof_b, 78);
                assert_eq!(kb, (lang << 16) | lang);
            }

            // dw_hkl == 0 clears CLSID, Profile, and KeyboardLayout.
            teb::set_last_error(0x4690_0002);
            assert_eq!(CtfImmSetDefaultRemoteKeyboardLayout(0, target), TRUE);
            assert_eq!(teb::last_error(), 0x4690_0002);
            let (clsid, clsid_b, prof, prof_b, kb) =
                read_remote_session(target).expect("cleared RemoteSession");
            assert_eq!(
                (clsid.as_str(), clsid_b, prof.as_str(), prof_b, kb),
                ("", 2, "", 2, 0)
            );

            // Non-inbox HKL whose LANGID differs from Preload "1" also clears values and returns TRUE.
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0411, target),
                TRUE
            );
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0x0407_0407, target),
                TRUE
            );
            let (clsid, clsid_b, prof, prof_b, kb) =
                read_remote_session(target).expect("non-inbox cleared");
            assert_eq!(
                (clsid.as_str(), clsid_b, prof.as_str(), prof_b, kb),
                ("", 2, "", 2, 0)
            );

            // Matching Preload "1" LANGID short-circuits with FALSE without creating RemoteSession.
            guard.set_sz(r"Keyboard Layout\Preload", "1", "00000411");
            let fresh_jp = guard.create_target("TargetJp");
            teb::set_last_error(0x4690_0003);
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0411, fresh_jp),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x4690_0003);
            assert!(read_remote_session(fresh_jp).is_none());

            // High-byte >= 0x20 bypasses Preload LANGID match and clears RemoteSession.
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0x0020_0411, fresh_jp),
                TRUE
            );
            let (clsid, clsid_b, prof, prof_b, kb) =
                read_remote_session(fresh_jp).expect("bypass created RemoteSession");
            assert_eq!(
                (clsid.as_str(), clsid_b, prof.as_str(), prof_b, kb),
                ("", 2, "", 2, 0)
            );

            // Substitutes overrides Preload "1" effective LANGID (0x0409 -> 0x0412).
            guard.set_sz(r"Keyboard Layout\Preload", "1", "00000409");
            guard.set_sz(r"Keyboard Layout\Substitutes", "00000409", "00000412");
            let fresh_kr = guard.create_target("TargetKr");
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0412, fresh_kr),
                FALSE
            );
            assert!(read_remote_session(fresh_kr).is_none());
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0411, fresh_kr),
                TRUE
            );
            let (clsid, _, prof, _, kb) =
                read_remote_session(fresh_kr).expect("JP after KR substitute");
            assert_eq!(clsid, "{03B5835F-F03C-411B-9CE2-AA23E1171E36}");
            assert_eq!(prof, "{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}");
            assert_eq!(kb, 0x0411_0411);

            // Deleting Substitute restores Preload "1" = 0x0409, allowing 0xE001_0412 on HKCU.
            guard.delete_val(r"Keyboard Layout\Substitutes", "00000409");
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0412, HKCU_SIGN_EXT),
                TRUE
            );
            let (clsid, _, prof, _, kb) =
                read_remote_session(HKEY_CURRENT_USER).expect("HKCU RemoteSession");
            assert_eq!(clsid, "{A028AE76-01B1-46C2-99C4-ACD9858AE02F}");
            assert_eq!(prof, "{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}");
            assert_eq!(kb, 0x0412_0412);

            // Invalid/null/closed HKEY returns FALSE safely.
            assert_eq!(CtfImmSetDefaultRemoteKeyboardLayout(0, null_mut()), FALSE);
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0411, 0x1234usize as HANDLE),
                FALSE
            );
            let closed = guard.create_target("TargetClosed");
            assert_eq!(RegCloseKey(closed), err::ERROR_SUCCESS);
            assert_eq!(
                CtfImmSetDefaultRemoteKeyboardLayout(0xE001_0411, closed),
                FALSE
            );

            assert_eq!(RegCloseKey(fresh_kr), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(fresh_jp), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(target), err::ERROR_SUCCESS);
        }
    }
}
