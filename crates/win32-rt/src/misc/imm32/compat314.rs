//! Guest-local `imm32.dll!CtfImmGetCompatibleKeyboardLayout` and
//! `imm32.dll!CtfImmAppCompatEnableIMEonProtectedCode` implementations replacing
//! the Wine 12 stubs.
//!
//! # Static ABI & Retail Behavior Verification
//! Verified via read-only `xcrun llvm-objdump` against retail Windows x64
//! `imm32.dll` (`676b997f913bef15fef33edf7dc93ca45649552d2b11df177a6ac5becc72d788`)
//! and `msctf.dll` (`c36731b8f82b34eea648282f9ea2dc5cd6662bb44daa5cecbbfa006ae7f4eee8`):
//!
//! - `void WINAPI CtfImmAppCompatEnableIMEonProtectedCode(void)` (`imm32.dll` ord `#17`,
//!   RVA `0xc7e0`):
//!   `mov rax, gs:[0x30]; bts qword ptr [rax + 0x800], 0xe; ret`.
//!   Sets per-thread bit 14 (`0x4000`) in `TEB + 0x800` (`Win32ClientInfo[0]`, allocated
//!   and unused in `teb::TEB_SIZE = 0x2000`) without modifying any other bits or TLS slots.
//!   Consumed by:
//!   - `ImmGetIMEFileNameW` (RVA `0x9599`, `0x966c..0x96b8`) and `ImmGetIMEFileNameA`
//!     (RVA `0x10acb`, `0x10ad6..0x10b5e`): before normal `IMEINFOEX` lookup, if bit `0x4000`
//!     is set and the full 64-bit `HKL` exactly matches one of the three sign-extended values
//!     `0xFFFF_FFFF_E008_0404`, `0xFFFF_FFFF_E009_0404`, or `0xFFFF_FFFF_E00E_0804`,
//!     returns `"CHxReadingStringIME.dll"` (length `0x17` = 23). Zero-extended 32-bit
//!     forms do not match the 64-bit `cmp reg, imm32` instructions.
//!   - `ImmIsIME` (RVA `0x980e`, `0x9871..0x989d`): when normal lookup fails and bit `0x4000`
//!     is set, truncates `hkl` to 32 bits (`mov ecx, ebx`) and calls
//!     `msctf!TF_MapCompatibleKeyboardTip` (RVA `0x95440` -> `0xb8cb8`), returning `TRUE`
//!     when `(hkl as u32)` matches any of the 10 entries in `msctf.dll` `0x100370`.
//!
//! - `HKL WINAPI CtfImmGetCompatibleKeyboardLayout(HKL hkl)` (`imm32.dll` ord `#22`,
//!   RVA `0xc800`):
//!   Tail-jumps through delay-load IAT `0x180028100` to `msctf!TF_GetCompatibleKeyboardLayout`
//!   (RVA `0x95140`). Uses `langid = (hkl & 0xFFFF) as u16` to find the active enabled
//!   keyboard TIP profile (`TF_PROFILETYPE_INPUTPROCESSOR`, `GUID_TFCAT_TIP_KEYBOARD`,
//!   `clsid != GUID_NULL`). Resolves `SubstituteLayout` first (in-memory profile substitute
//!   HKL or guest registry `HKLM\SOFTWARE\Microsoft\CTF\TIP\{CLSID}\LanguageProfile\0x{langid:08x}\{GUID_PROFILE}`
//!   `"SubstituteLayout"` starting with `"0x"`/`"0X"` parsed as hex `u32` and sign-extended
//!   via `movsxd`, RVA `0x97d60`), then falls back to the 10-entry `(clsid, guidProfile) -> hkl32`
//!   table (`0x100370`, sign-extended via `movsxd`), else returns `0`.
//!
//! # Documented Limits
//! - Strictly guest-local: queries only active registered profiles in the guest
//!   `msctf` profile store and guest registry `HKLM\SOFTWARE\Microsoft\CTF\TIP\...`.
//!   Never fabricates profiles or queries host macOS input sources.
//! - Built-in default `en-US` (`TF_PROFILETYPE_KEYBOARDLAYOUT`) is a plain keyboard
//!   layout, not a TIP, so `CtfImmGetCompatibleKeyboardLayout(0x0409_0409)` returns `0`.

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::com::Guid;
use crate::strings::to_wide_z;
use crate::teb::{current, current_raw, field, last_error, set_field, set_last_error, TEB_SIZE};
use crate::types::HANDLE;
use crate::user32::guest;
use std::ptr;

const TEB_WIN32_CLIENT_INFO_OFF: usize = 0x800;
const CI_APPCOMPAT_PROTECTED_IME: u64 = 1u64 << 0x0e; // 0x4000

const _: () =
    assert!(TEB_WIN32_CLIENT_INFO_OFF + std::mem::size_of::<u64>() <= TEB_SIZE);

const STRSAFE_MAX_CCH: u32 = 0x7FFF_FFFF;
const PROTECTED_IME_FILE_BYTES: &[u8] = b"CHxReadingStringIME.dll";
const PROTECTED_IME_FILE_LEN: usize = PROTECTED_IME_FILE_BYTES.len(); // 23 (0x17)

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

#[inline]
const fn sign_extend_hkl(hkl32: u32) -> usize {
    (hkl32 as i32) as isize as usize
}

const PROTECTED_FILENAME_HKLS: [usize; 3] = [
    sign_extend_hkl(0xE008_0404), // 0xFFFF_FFFF_E008_0404 (Bopomofo)
    sign_extend_hkl(0xE009_0404), // 0xFFFF_FFFF_E009_0404 (Quick)
    sign_extend_hkl(0xE00E_0804), // 0xFFFF_FFFF_E00E_0804 (Pinyin)
];

const _: () = {
    assert!(PROTECTED_IME_FILE_LEN == 0x17);
    assert!(sign_extend_hkl(0xE008_0404) == 0xFFFF_FFFF_E008_0404usize);
    assert!(sign_extend_hkl(0xE009_0404) == 0xFFFF_FFFF_E009_0404usize);
    assert!(sign_extend_hkl(0xE00E_0804) == 0xFFFF_FFFF_E00E_0804usize);
    assert!(sign_extend_hkl(0x0409_0409) == 0x0000_0000_0409_0409usize);
};

struct CompatTipEntry {
    clsid: Guid,
    guid_profile: Guid,
    hkl32: u32,
}

/// Retail 10-entry compatible keyboard TIP table (`msctf.dll` RVA `0x100370`).
const COMPAT_TIP_TABLE: [CompatTipEntry; 10] = [
    CompatTipEntry {
        clsid: crate::com::guid("b115690a-ea02-48d5-a231-e3578d2fdf80"),
        guid_profile: crate::com::guid("b2f9c502-1742-11d4-9790-0080c882687e"),
        hkl32: 0xE008_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("531fdebf-9b4c-4a43-a2aa-960e8fcdc732"),
        guid_profile: crate::com::guid("761309de-317a-11d4-9b5d-0080c882687e"),
        hkl32: 0xE001_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("531fdebf-9b4c-4a43-a2aa-960e8fcdc732"),
        guid_profile: crate::com::guid("f3ba907a-6c7e-11d4-97fa-0080c882687e"),
        hkl32: 0xE009_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("531fdebf-9b4c-4a43-a2aa-960e8fcdc732"),
        guid_profile: crate::com::guid("4bdf9f03-c7d3-11d4-b2ab-0080c882687e"),
        hkl32: 0xE002_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("531fdebf-9b4c-4a43-a2aa-960e8fcdc732"),
        guid_profile: crate::com::guid("6024b45f-5c54-11d4-b921-0080c882687e"),
        hkl32: 0xE003_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("81d4e9c9-1d3b-41bc-9e6c-4b40bf79e35e"),
        guid_profile: crate::com::guid("f3ba9077-6c7e-11d4-97fa-0080c882687e"),
        hkl32: 0xE00E_0804,
    },
    CompatTipEntry {
        clsid: crate::com::guid("e429b25a-e5d3-4d1f-9be3-0c608477e3a1"),
        guid_profile: crate::com::guid("037b2c25-480c-4d7f-b027-d6ca6b69788a"),
        hkl32: 0xE006_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("e429b25a-e5d3-4d1f-9be3-0c608477e3a1"),
        guid_profile: crate::com::guid("d38eff65-aa46-4fd5-91a7-67845fb02f5b"),
        hkl32: 0xE005_0404,
    },
    CompatTipEntry {
        clsid: crate::com::guid("03b5835f-f03c-411b-9ce2-aa23e1171e36"),
        guid_profile: crate::com::guid("a76c93d9-5523-4e90-aafa-4db112f9ac76"),
        hkl32: 0xE001_0411,
    },
    CompatTipEntry {
        clsid: crate::com::guid("a028ae76-01b1-46c2-99c4-acd9858ae02f"),
        guid_profile: crate::com::guid("b5fe1f02-d5f2-4445-9c03-c568f23c99a1"),
        hkl32: 0xE001_0412,
    },
];

#[inline]
unsafe fn protected_code_ime_enabled() -> bool {
    let teb = current_raw();
    !teb.is_null() && (field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME) != 0
}

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7],
    )
}

fn parse_substitute_layout_units(units: &[u16]) -> Option<usize> {
    if units.len() < 3 || units[0] != b'0' as u16 || !matches!(units[1], 0x58 | 0x78) {
        return None;
    }
    let mut acc: u32 = 0;
    let mut digits = 0usize;
    let mut overflow = false;
    for &u in &units[2..] {
        let d = match u {
            0x30..=0x39 => (u - 0x30) as u32,
            0x41..=0x46 => (u - 0x41 + 10) as u32,
            0x61..=0x66 => (u - 0x61 + 10) as u32,
            _ => break,
        };
        digits += 1;
        if !overflow {
            match acc.checked_mul(16).and_then(|v| v.checked_add(d)) {
                Some(v) => acc = v,
                None => {
                    acc = u32::MAX;
                    overflow = true;
                }
            }
        }
    }
    if digits == 0 || acc == 0 {
        return None;
    }
    Some(sign_extend_hkl(acc))
}

unsafe fn query_registry_substitute_layout(
    clsid: &Guid,
    langid: u16,
    guid_profile: &Guid,
) -> Option<usize> {
    let subkey = to_wide_z(&format!(
        r"SOFTWARE\Microsoft\CTF\TIP\{}\LanguageProfile\0x{:08x}\{}",
        format_guid_braced(clsid),
        langid as u32,
        format_guid_braced(guid_profile),
    ));
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != 0
        || hkey.is_null()
    {
        return None;
    }
    let value_name = to_wide_z("SubstituteLayout");
    let mut reg_type: u32 = 0;
    let mut buf = [0u16; 256];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let status = RegQueryValueExW(
        hkey,
        value_name.as_ptr(),
        ptr::null_mut(),
        &mut reg_type,
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    let _ = RegCloseKey(hkey);
    if status != 0 || reg_type != REG_SZ || bytes < 2 || (bytes & 1) != 0 {
        return None;
    }
    let max_units = ((bytes as usize) / 2).min(buf.len());
    let len = buf[..max_units]
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(max_units);
    parse_substitute_layout_units(&buf[..len])
}

/// Sets per-thread `TEB + 0x800` bit `0x4000` (`1 << 0xe`) enabling protected-code
/// IME compatibility reporting (`imm32.dll` ord `#17`, RVA `0xc7e0`).
pub unsafe extern "win64" fn CtfImmAppCompatEnableIMEonProtectedCode() {
    let teb = current();
    if !teb.is_null() {
        let flags: u64 = field(teb, TEB_WIN32_CLIENT_INFO_OFF);
        set_field(teb, TEB_WIN32_CLIENT_INFO_OFF, flags | CI_APPCOMPAT_PROTECTED_IME);
    }
}

/// Resolves the legacy compatible `HKL` for the active registered keyboard TIP
/// matching `LOWORD(hkl)` (`imm32.dll` ord `#22`, RVA `0xc800` ->
/// `msctf!TF_GetCompatibleKeyboardLayout` RVA `0x95140`).
pub unsafe extern "win64" fn CtfImmGetCompatibleKeyboardLayout(hkl: usize) -> usize {
    let saved_err = last_error();
    let result = resolve_compatible_keyboard_layout(hkl);
    set_last_error(saved_err);
    result
}

unsafe fn resolve_compatible_keyboard_layout(hkl: usize) -> usize {
    let langid = (hkl & 0xFFFF) as u16;
    let Some((clsid, profile, substitute)) = crate::misc::msctf::active_keyboard_tip(langid) else {
        return 0;
    };

    let subst32 = substitute as u32;
    if subst32 != 0 {
        return sign_extend_hkl(subst32);
    }

    if let Some(reg_hkl) =
        query_registry_substitute_layout(&clsid, langid, &profile)
    {
        return reg_hkl;
    }

    for entry in &COMPAT_TIP_TABLE {
        if entry.clsid == clsid && entry.guid_profile == profile {
            return sign_extend_hkl(entry.hkl32);
        }
    }

    0
}

/// Retail `ImmGetIMEFileNameW` (`0x9599`, `0x966c..0x96b8`) consumer hook for
/// `TEB + 0x800` bit `0x4000`.
pub(super) unsafe fn protected_code_ime_file_name_w(
    hkl: usize,
    buf: *mut u16,
    len: u32,
) -> Option<u32> {
    if !protected_code_ime_enabled() || !PROTECTED_FILENAME_HKLS.contains(&hkl) {
        return None;
    }
    if len == 0 {
        return Some(PROTECTED_IME_FILE_LEN as u32);
    }
    if buf.is_null() {
        return Some(0);
    }
    if len > STRSAFE_MAX_CCH {
        if guest::valid(buf as usize, std::mem::size_of::<u16>(), true) {
            buf.write_unaligned(0);
        }
        return Some(0);
    }
    let copy_len = PROTECTED_IME_FILE_LEN.min((len as usize) - 1);
    let Some(write_bytes) = (copy_len + 1).checked_mul(std::mem::size_of::<u16>()) else {
        return Some(0);
    };
    if !guest::valid(buf as usize, write_bytes, true) {
        return Some(0);
    }
    for (i, &b) in PROTECTED_IME_FILE_BYTES[..copy_len].iter().enumerate() {
        buf.add(i).write_unaligned(b as u16);
    }
    buf.add(copy_len).write_unaligned(0);
    Some(copy_len as u32)
}

/// Retail `ImmGetIMEFileNameA` (`0x10acb`, `0x10ad6..0x10b5e`) consumer hook for
/// `TEB + 0x800` bit `0x4000`.
pub(super) unsafe fn protected_code_ime_file_name_a(
    hkl: usize,
    buf: *mut u8,
    len: u32,
) -> Option<u32> {
    if !protected_code_ime_enabled() || !PROTECTED_FILENAME_HKLS.contains(&hkl) {
        return None;
    }
    if len == 0 {
        return Some(PROTECTED_IME_FILE_LEN as u32);
    }
    if buf.is_null() {
        return Some(0);
    }
    if len > STRSAFE_MAX_CCH {
        if guest::valid(buf as usize, 1, true) {
            buf.write_unaligned(0);
        }
        return Some(0);
    }
    let copy_len = PROTECTED_IME_FILE_LEN.min((len as usize) - 1);
    let write_bytes = copy_len + 1;
    if !guest::valid(buf as usize, write_bytes, true) {
        return Some(0);
    }
    for (i, &b) in PROTECTED_IME_FILE_BYTES[..copy_len].iter().enumerate() {
        buf.add(i).write_unaligned(b);
    }
    buf.add(copy_len).write_unaligned(0);
    Some(copy_len as u32)
}

/// Retail `ImmIsIME` (`0x980e`, `0x9871..0x989d`) fallback hook for `TEB + 0x800`
/// bit `0x4000`, matching `msctf!TF_MapCompatibleKeyboardTip` (`0xb8cb8`).
pub(super) unsafe fn protected_code_is_ime(hkl: usize) -> bool {
    if !protected_code_ime_enabled() {
        return false;
    }
    let hkl32 = hkl as u32;
    COMPAT_TIP_TABLE.iter().any(|entry| entry.hkl32 == hkl32)
}

#[cfg(test)]
mod tests {
    use crate::misc::msctf::TF_CreateInputProcessorProfiles;
    use crate::types::{HRESULT, S_OK};
    use std::ffi::c_void;
    const TF_PROFILETYPE_INPUTPROCESSOR: u32 = 1;
    const IID_ITFINPUTPROCESSORPROFILEMGR: Guid =
        crate::com::guid("71c6e74c-0f28-11d8-a82a-00065b84435c");
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::{TlsAlloc, TlsFree, TlsGetValue, TlsSetValue};
    use crate::strings::read_wide_z;
    use crate::types::{BOOL, FALSE, TRUE};

    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_DWORD: u32 = 4;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[repr(C)]
    struct TestIppVtbl {
        query_interface:
            unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        _add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        _register: unsafe extern "win64" fn(*mut c_void, *const u8) -> HRESULT,
        unregister: unsafe extern "win64" fn(*mut c_void, *const u8) -> HRESULT,
        _add_lang_profile: usize,
        _remove_lang_profile: usize,
        _enum_info: usize,
        _get_default: usize,
        _set_default: usize,
        activate_language_profile:
            unsafe extern "win64" fn(*mut c_void, *const u8, u16, *const u8) -> HRESULT,
        _get_active: usize,
        _get_desc: usize,
        get_current_lang: unsafe extern "win64" fn(*mut c_void, *mut u16) -> HRESULT,
        change_current_lang: unsafe extern "win64" fn(*mut c_void, u16) -> HRESULT,
        _get_lang_list: usize,
        _enum_lang_profiles: usize,
        enable_language_profile:
            unsafe extern "win64" fn(*mut c_void, *const u8, u16, *const u8, BOOL) -> HRESULT,
        _is_enabled: usize,
        _enable_by_default: usize,
        substitute_keyboard_layout:
            unsafe extern "win64" fn(*mut c_void, *const u8, u16, *const u8, usize) -> HRESULT,
    }
    const _: () =
        assert!(std::mem::size_of::<TestIppVtbl>() == 21 * std::mem::size_of::<usize>());

    #[repr(C)]
    struct TestIppmVtbl {
        _query_interface:
            unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        _add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        _activate_profile: usize,
        deactivate_profile: unsafe extern "win64" fn(
            *mut c_void,
            u32,
            u16,
            *const u8,
            *const u8,
            usize,
            u32,
        ) -> HRESULT,
        _get_profile: usize,
        _enum_profiles: usize,
        _release_input_processor: usize,
        register_profile: unsafe extern "win64" fn(
            *mut c_void,
            *const u8,
            u16,
            *const u8,
            *const u16,
            u32,
            *const u16,
            u32,
            u32,
            usize,
            usize,
            usize,
            usize,
        ) -> HRESULT,
        unregister_profile:
            unsafe extern "win64" fn(*mut c_void, *const u8, u16, *const u8, u32) -> HRESULT,
        _get_active_profile: usize,
    }
    const _: () =
        assert!(std::mem::size_of::<TestIppmVtbl>() == 11 * std::mem::size_of::<usize>());

    #[test]
    fn compat314_exports_bind_and_are_not_wine_stubs() {
        for (name, expected) in [
            (
                "CtfImmGetCompatibleKeyboardLayout",
                CtfImmGetCompatibleKeyboardLayout as *const (),
            ),
            (
                "CtfImmAppCompatEnableIMEonProtectedCode",
                CtfImmAppCompatEnableIMEonProtectedCode as *const (),
            ),
        ] {
            let ptr = crate::lookup("imm32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn compatible_keyboard_layout_uses_active_tip_substitute_and_retail_table() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            set_last_error(0x2468_1357);
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0), 0);
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0409_0409), 0);
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), 0);
            assert_eq!(last_error(), 0x2468_1357);

            let mut ipp: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateInputProcessorProfiles(&mut ipp), S_OK);
            let ipp_vt = &*(*(ipp as *const *const TestIppVtbl));
            let mut original_lang = 0;
            assert_eq!((ipp_vt.get_current_lang)(ipp, &mut original_lang), S_OK);
            let mut mgr: *mut c_void = ptr::null_mut();
            assert_eq!(
                (ipp_vt.query_interface)(
                    ipp,
                    (&IID_ITFINPUTPROCESSORPROFILEMGR as *const Guid).cast(),
                    &mut mgr,
                ),
                S_OK
            );
            let mgr_vt = &*(*(mgr as *const *const TestIppmVtbl));

            let bopo_clsid = COMPAT_TIP_TABLE[0].clsid;
            let bopo_prof = COMPAT_TIP_TABLE[0].guid_profile;
            let desc = to_wide_z("Bopomofo Test TIP");
            assert_eq!(
                (mgr_vt.register_profile)(
                    mgr,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    desc.as_ptr(),
                    (desc.len() - 1) as u32,
                    ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    TRUE as usize,
                    0,
                ),
                S_OK
            );

            // Inactive profile returns 0.
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), 0);

            // Active enabled retail table profile returns sign-extended 64-bit HKL.
            assert_eq!(
                (ipp_vt.activate_language_profile)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                ),
                S_OK
            );
            let expected_bopo = sign_extend_hkl(0xE008_0404);
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), expected_bopo);
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0000_0404), expected_bopo);
            assert_eq!(last_error(), 0x2468_1357);

            // Disabled profile returns 0; re-enabled restores table match.
            assert_eq!(
                (ipp_vt.enable_language_profile)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    FALSE,
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), 0);
            assert_eq!(
                (ipp_vt.enable_language_profile)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    TRUE,
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), expected_bopo);

            // In-memory SubstituteKeyboardLayout overrides table and sign-extends u32.
            assert_eq!(
                (ipp_vt.substitute_keyboard_layout)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    0x0000_0000_E009_0404usize,
                ),
                S_OK
            );
            assert_eq!(
                CtfImmGetCompatibleKeyboardLayout(0x0404_0404),
                sign_extend_hkl(0xE009_0404)
            );
            assert_eq!(
                (ipp_vt.substitute_keyboard_layout)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    0x0409_0409usize,
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), 0x0409_0409);
            assert_eq!(
                (ipp_vt.substitute_keyboard_layout)(
                    ipp,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    0,
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), expected_bopo);

            // Deactivate returns 0; clean up Bopomofo test profile.
            assert_eq!(
                (mgr_vt.deactivate_profile)(
                    mgr,
                    TF_PROFILETYPE_INPUTPROCESSOR,
                    0x0404,
                    (&bopo_clsid as *const Guid).cast(),
                    (&bopo_prof as *const Guid).cast(),
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x0404_0404), 0);
            assert_eq!(
                (mgr_vt.unregister_profile)(
                    mgr,
                    (&bopo_clsid as *const Guid).cast(),
                    0x0404,
                    (&bopo_prof as *const Guid).cast(),
                    0,
                ),
                S_OK
            );
            assert_eq!((ipp_vt.unregister)(ipp, (&bopo_clsid as *const Guid).cast()), S_OK);

            // Registry SubstituteLayout (retail msctf 0x97d60) for a non-table TIP.
            let custom_clsid = crate::com::guid("31400001-1111-2222-3333-444455556666");
            let custom_prof = crate::com::guid("31400002-1111-2222-3333-444455556666");
            let custom_lang: u16 = 0x040C;
            assert_eq!(
                (mgr_vt.register_profile)(
                    mgr,
                    (&custom_clsid as *const Guid).cast(),
                    custom_lang,
                    (&custom_prof as *const Guid).cast(),
                    desc.as_ptr(),
                    (desc.len() - 1) as u32,
                    ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    TRUE as usize,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                (ipp_vt.activate_language_profile)(
                    ipp,
                    (&custom_clsid as *const Guid).cast(),
                    custom_lang,
                    (&custom_prof as *const Guid).cast(),
                ),
                S_OK
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x040C_040C), 0);

            let subkey_str = format!(
                r"SOFTWARE\Microsoft\CTF\TIP\{}\LanguageProfile\0x{:08x}\{}",
                format_guid_braced(&custom_clsid),
                custom_lang as u32,
                format_guid_braced(&custom_prof),
            );
            let subkey = to_wide_z(&subkey_str);
            let val_name = to_wide_z("SubstituteLayout");
            let mut hk: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_WRITE,
                    ptr::null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                0
            );

            // Missing 0x prefix, zero value, and non-REG_SZ are rejected.
            let bad_prefix = to_wide_z("E00E0804");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    bad_prefix.as_ptr().cast(),
                    (bad_prefix.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x040C_040C), 0);

            let zero_val = to_wide_z("0x00000000");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    zero_val.as_ptr().cast(),
                    (zero_val.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x040C_040C), 0);

            let dword_val = 0xE00E_0804u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_name.as_ptr(),
                    0,
                    REG_DWORD,
                    dword_val.as_ptr(),
                    4,
                ),
                0
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x040C_040C), 0);

            // Valid negative and positive hex strings sign-extend via movsxd.
            let neg_val = to_wide_z("0xE00E0804");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    neg_val.as_ptr().cast(),
                    (neg_val.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(
                CtfImmGetCompatibleKeyboardLayout(0x040C_040C),
                sign_extend_hkl(0xE00E_0804)
            );

            let pos_val = to_wide_z("0X040C040C");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    pos_val.as_ptr().cast(),
                    (pos_val.len() * 2) as u32,
                ),
                0
            );
            assert_eq!(CtfImmGetCompatibleKeyboardLayout(0x040C_040C), 0x040C_040C);
            assert_eq!(last_error(), 0x2468_1357);

            // Clean up registry and custom TIP state.
            let _ = RegDeleteValueW(hk, val_name.as_ptr());
            let _ = RegCloseKey(hk);
            let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey.as_ptr());
            let _ = (mgr_vt.unregister_profile)(
                mgr,
                (&custom_clsid as *const Guid).cast(),
                custom_lang,
                (&custom_prof as *const Guid).cast(),
                0,
            );
            let _ = (ipp_vt.unregister)(ipp, (&custom_clsid as *const Guid).cast());
            assert_eq!((ipp_vt.change_current_lang)(ipp, original_lang), S_OK);
            (mgr_vt.release)(mgr);
            (ipp_vt.release)(ipp);
        }
    }

    #[test]
    fn protected_code_bit_isolation_teb_safety_and_imm_consumers() {
        let hkl_bopo = sign_extend_hkl(0xE008_0404);
        let hkl_quick = sign_extend_hkl(0xE009_0404);
        let hkl_pinyin = sign_extend_hkl(0xE00E_0804);
        let hkl_jpn = sign_extend_hkl(0xE001_0411);

        // Isolated worker thread enables bit 0x4000 and verifies TEB/TLS safety + consumers.
        std::thread::spawn(move || unsafe {
            let teb = current();
            assert!(!teb.is_null());
            assert_eq!(field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME, 0);
            assert_eq!(super::super::ImmIsIME(hkl_bopo), FALSE);
            assert_eq!(super::super::ImmIsIME(hkl_jpn), FALSE);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 0), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 0), 0);

            // Preserve unrelated bits at TEB+0x800, unrelated TLS slot, and LastError.
            const SENTINEL_BIT: u64 = 1u64 << 40;
            let before_ci: u64 = field(teb, TEB_WIN32_CLIENT_INFO_OFF);
            set_field(teb, TEB_WIN32_CLIENT_INFO_OFF, before_ci | SENTINEL_BIT);
            let tls_slot = TlsAlloc();
            assert_ne!(tls_slot, u32::MAX);
            let tls_marker = 0xCAFE_BABEusize as *mut c_void;
            assert_eq!(TlsSetValue(tls_slot, tls_marker), TRUE);
            set_last_error(0x5A5A_4321);

            CtfImmAppCompatEnableIMEonProtectedCode();

            let after_ci: u64 = field(teb, TEB_WIN32_CLIENT_INFO_OFF);
            assert_eq!(after_ci, before_ci | SENTINEL_BIT | CI_APPCOMPAT_PROTECTED_IME);
            assert_eq!(last_error(), 0x5A5A_4321);
            assert_eq!(TlsGetValue(tls_slot), tls_marker);
            assert_eq!(TlsFree(tls_slot), TRUE);
            set_field(teb, TEB_WIN32_CLIENT_INFO_OFF, after_ci & !SENTINEL_BIT);

            // ImmIsIME returns TRUE for all 10 retail compatible HKLs and FALSE for non-table HKLs.
            for entry in &COMPAT_TIP_TABLE {
                assert_eq!(
                    super::super::ImmIsIME(sign_extend_hkl(entry.hkl32)),
                    TRUE,
                    "ImmIsIME expected TRUE for 0x{:08x}",
                    entry.hkl32
                );
            }
            assert_eq!(super::super::ImmIsIME(0), FALSE);
            assert_eq!(super::super::ImmIsIME(0x0409_0409), FALSE);
            assert_eq!(super::super::ImmIsIME(sign_extend_hkl(0xE099_0404)), FALSE);

            // ImmGetIMEFileNameW/A match ONLY the 3 exact 64-bit sign-extended HKLs.
            for &hkl in &[hkl_bopo, hkl_quick, hkl_pinyin] {
                assert_eq!(super::super::ImmGetIMEFileNameW(hkl, ptr::null_mut(), 0), 23);
                assert_eq!(super::super::ImmGetIMEFileNameA(hkl, ptr::null_mut(), 0), 23);
            }
            // Zero-extended 32-bit values and non-3-HKL table entries must NOT match.
            for &non_match in &[
                0x0000_0000_E008_0404usize,
                0x0000_0000_E009_0404usize,
                0x0000_0000_E00E_0804usize,
                hkl_jpn,
                0x0409_0409usize,
            ] {
                assert_eq!(super::super::ImmGetIMEFileNameW(non_match, ptr::null_mut(), 0), 0);
                assert_eq!(super::super::ImmGetIMEFileNameA(non_match, ptr::null_mut(), 0), 0);
            }

            // Unaligned buffers, truncation, exact fit, STRSAFE_MAX_CCH overflow, and RO memory.
            let mut raw = [0xCCu8; 96];
            let unaligned_w = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, unaligned_w, 0), 23);
            assert!(raw.iter().all(|&b| b == 0xCC));

            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, unaligned_w, 1), 0);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(unaligned_w.read_unaligned(), 0);
            assert_eq!(raw[3], 0xCC);

            raw.fill(0xCC);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, unaligned_w, 6), 5);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(read_wide_z(unaligned_w, 6), "CHxRe");
            assert_eq!(raw[1 + 6 * 2], 0xCC);

            raw.fill(0xCC);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_pinyin, unaligned_w, 24), 23);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(read_wide_z(unaligned_w, 24), "CHxReadingStringIME.dll");
            assert_eq!(raw[1 + 24 * 2], 0xCC);

            raw.fill(0xEE);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_quick, unaligned_w, 0x8000_0000), 0);
            assert_eq!(raw[0], 0xEE);
            assert_eq!(unaligned_w.read_unaligned(), 0);
            assert_eq!(raw[3], 0xEE);

            // ANSI path: unaligned, truncation, exact fit, overflow.
            raw.fill(0xBB);
            let unaligned_a = raw.as_mut_ptr().add(1);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, unaligned_a, 0), 23);
            assert!(raw.iter().all(|&b| b == 0xBB));

            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, unaligned_a, 1), 0);
            assert_eq!((raw[0], raw[1], raw[2]), (0xBB, 0, 0xBB));

            raw.fill(0xBB);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_quick, unaligned_a, 6), 5);
            assert_eq!(&raw[1..7], b"CHxRe\0");
            assert_eq!((raw[0], raw[7]), (0xBB, 0xBB));

            raw.fill(0xBB);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_pinyin, unaligned_a, 24), 23);
            assert_eq!(&raw[1..25], b"CHxReadingStringIME.dll\0");
            assert_eq!((raw[0], raw[25]), (0xBB, 0xBB));

            raw.fill(0xDD);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, unaligned_a, 0x8000_0000), 0);
            assert_eq!((raw[0], raw[1], raw[2]), (0xDD, 0, 0xDD));

            // Null, low unmapped, and read-only pages fail safely without faulting.
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 16), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 16), 0);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, 0x1000usize as *mut u16, 16), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, 0x1000usize as *mut u8, 16), 0);

            let ro_page = VirtualAlloc(ptr::null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, ro_page.cast(), 16), 0);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, ro_page.cast(), 0x8000_0000), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, ro_page.cast(), 16), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, ro_page.cast(), 0x8000_0000), 0);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
        })
        .join()
        .unwrap();

        // Sibling thread stays completely unaffected (strict per-thread isolation).
        std::thread::spawn(move || unsafe {
            let teb = current();
            assert_eq!(field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME, 0);
            assert_eq!(super::super::ImmIsIME(hkl_bopo), FALSE);
            assert_eq!(super::super::ImmIsIME(hkl_jpn), FALSE);
            assert_eq!(super::super::ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 0), 0);
            assert_eq!(super::super::ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 0), 0);
        })
        .join()
        .unwrap();
    }
}
