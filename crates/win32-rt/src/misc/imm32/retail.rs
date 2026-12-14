//! CtfImmGetIMEFileName, x64 RVA 0xc840 in imm32.dll (SHA-256
//! 676b997f913bef15fef33edf7dc93ca45649552d2b11df177a6ac5becc72d788).

use super::system::ImmGetImeInfoEx;
use crate::types::FALSE;
use crate::user32::guest;

const IMEINFOEX_SIZE: usize = 352;
const IMEINFOEX_FILE_OFF: usize = 0x0BC;
const IMEINFOEX_FILE_CHARS: usize = 80;
const IME_INFO_EX_KEYBOARD_LAYOUT: u32 = 0;
const DEFAULT_CTF_HKL: usize = 0x0409_0409;
const STRSAFE_MAX_CCH: u32 = 0x7FFF_FFFF;

/// Queries the Cicero/TSF IME file name registered for the default `0x04090409`
/// layout in the guest `win32u` `IMEINFOEX` table (`imm32.dll` ord `#25`, RVA `0xc840`).
pub unsafe extern "win64" fn CtfImmGetIMEFileName(lpsz_file_name: *mut u16, cch: u32) -> u32 {
    let mut ime_info_ex = [0u8; IMEINFOEX_SIZE];
    let hkl = DEFAULT_CTF_HKL;
    if ImmGetImeInfoEx(
        ime_info_ex.as_mut_ptr(),
        IME_INFO_EX_KEYBOARD_LAYOUT,
        (&hkl as *const usize).cast(),
    ) == FALSE
    {
        return 0;
    }

    let file_bytes =
        &ime_info_ex[IMEINFOEX_FILE_OFF..IMEINFOEX_FILE_OFF + IMEINFOEX_FILE_CHARS * 2];
    let mut units = [0u16; IMEINFOEX_FILE_CHARS];
    let mut len = 0usize;
    for chunk in file_bytes.chunks_exact(2) {
        let ch = u16::from_le_bytes([chunk[0], chunk[1]]);
        if ch == 0 {
            break;
        }
        units[len] = ch;
        len += 1;
    }

    if cch == 0 {
        return len as u32;
    }
    if lpsz_file_name.is_null() {
        return 0;
    }
    if cch > STRSAFE_MAX_CCH {
        if !guest::valid(lpsz_file_name as usize, std::mem::size_of::<u16>(), true) {
            return 0;
        }
        lpsz_file_name.write_unaligned(0);
        return 0;
    }

    let copy_len = len.min((cch as usize) - 1);
    let Some(write_bytes) = (copy_len + 1).checked_mul(std::mem::size_of::<u16>()) else {
        return 0;
    };
    if !guest::valid(lpsz_file_name as usize, write_bytes, true) {
        return 0;
    }

    for (i, &unit) in units[..copy_len].iter().enumerate() {
        lpsz_file_name.add(i).write_unaligned(unit);
    }
    lpsz_file_name.add(copy_len).write_unaligned(0);
    copy_len as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::imm32::legacy::{CtfImmIsCiceroEnabled, ImmDisableTextFrameService};
    use crate::misc::imm32::system::ImmLoadLayout;
    use crate::misc::win32u::{NtUserGetImeInfoEx, NtUserSetImeInfoEx};
    use crate::strings::{read_wide_z, to_wide_z};
    use crate::types::{HANDLE, TRUE};
    use std::ptr;

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 2;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const IMM_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\IMM";

    fn make_ime_info_ex(hkl: usize, file_name: &str) -> [u8; IMEINFOEX_SIZE] {
        let mut rec = [0u8; IMEINFOEX_SIZE];
        rec[0..8].copy_from_slice(&hkl.to_le_bytes());
        let units: Vec<u16> = file_name.encode_utf16().collect();
        let copy_len = units.len().min(IMEINFOEX_FILE_CHARS - 1);
        for (i, &u) in units[..copy_len].iter().enumerate() {
            let off = IMEINFOEX_FILE_OFF + i * 2;
            rec[off..off + 2].copy_from_slice(&u.to_le_bytes());
        }
        rec
    }

    #[test]
    fn retail_imm32_export_binds_and_withheld_stay_wine_stubs() {
        let ptr = crate::lookup("imm32.dll", "CtfImmGetIMEFileName")
            .expect("CtfImmGetIMEFileName export");
        assert_eq!(ptr, CtfImmGetIMEFileName as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "CtfImmGetIMEFileName must not be wine stub"
        );

        for withheld in [
            "CtfImmAppCompatEnableIMEonProtectedCode",
            "CtfImmGetCompatibleKeyboardLayout",
            "CtfImmGetTMAEFlags",
            "CtfImmNotify",
            "CtfImmSetDefaultRemoteKeyboardLayout",
            "ImmPenAuxInput",
            "ImmRegisterClient",
            "ImmSendMessageToActiveDefImeWndW",
        ] {
            let stub_ptr = crate::lookup("imm32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(stub_ptr),
                "{withheld} must remain wine stub"
            );
        }
    }

    #[test]
    fn ctf_get_ime_file_name_round_trips_and_validates_bounds() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _sys32 = crate::path::tests::temp_mount(r"C:\Windows\System32");

        unsafe {
            // Preserve any prior 0x04090409 IMEINFOEX record and IMM registry value.
            let mut prev_info = [0u8; IMEINFOEX_SIZE];
            prev_info[0..8].copy_from_slice(&DEFAULT_CTF_HKL.to_le_bytes());
            let had_prev_info =
                NtUserGetImeInfoEx(prev_info.as_mut_ptr(), IME_INFO_EX_KEYBOARD_LAYOUT) != FALSE;

            let subkey_w = to_wide_z(IMM_SUBKEY);
            let value_w = to_wide_z("IME File");
            let mut prev_reg_buf = [0u16; 260];
            let mut prev_reg_bytes = std::mem::size_of_val(&prev_reg_buf) as u32;
            let had_prev_reg = RegGetValueW(
                HKLM,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                prev_reg_buf.as_mut_ptr().cast(),
                &mut prev_reg_bytes,
            ) == 0;

            if !had_prev_info {
                assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 0);
                let mut untouched = [0xAAu8; 32];
                assert_eq!(
                    CtfImmGetIMEFileName(untouched.as_mut_ptr().add(1).cast(), 12),
                    0
                );
                assert!(untouched.iter().all(|&b| b == 0xAA));
            }

            // Populate via ImmLoadLayout(0x04090409) + NtUserSetImeInfoEx.
            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    subkey_w.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_WRITE,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                0
            );
            let ime_file = to_wide_z("ctf_retail_test.ime");
            assert_eq!(
                RegSetValueExW(
                    key,
                    value_w.as_ptr(),
                    0,
                    REG_SZ,
                    ime_file.as_ptr().cast(),
                    (ime_file.len() * 2) as u32,
                ),
                0
            );

            let mut loaded = [0u8; IMEINFOEX_SIZE];
            assert_eq!(ImmLoadLayout(DEFAULT_CTF_HKL, loaded.as_mut_ptr()), TRUE);
            assert_eq!(NtUserSetImeInfoEx(loaded.as_ptr()), TRUE);

            // Length queries (cch == 0) never touch destination memory.
            assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 19);
            let mut raw = [0xCCu8; 128];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(CtfImmGetIMEFileName(unaligned, 0), 19);
            assert!(raw.iter().all(|&b| b == 0xCC));

            // Truncation edge cases with odd-aligned destination buffers.
            assert_eq!(CtfImmGetIMEFileName(unaligned, 1), 0);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(unaligned.read_unaligned(), 0);
            assert_eq!(raw[3], 0xCC);

            raw.fill(0xCC);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 6), 5);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(read_wide_z(unaligned, 6), "ctf_r");
            assert_eq!(raw[1 + 6 * 2], 0xCC);

            raw.fill(0xCC);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 19), 18);
            assert_eq!(read_wide_z(unaligned, 19), "ctf_retail_test.im");
            assert_eq!(raw[1 + 19 * 2], 0xCC);

            // Full copy with exact fit and oversized buffer.
            raw.fill(0xCC);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 20), 19);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(read_wide_z(unaligned, 20), "ctf_retail_test.ime");
            assert_eq!(raw[1 + 20 * 2], 0xCC);

            raw.fill(0xDD);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 60), 19);
            assert_eq!(raw[0], 0xDD);
            assert_eq!(read_wide_z(unaligned, 20), "ctf_retail_test.ime");
            assert_eq!(raw[1 + 20 * 2], 0xDD);

            // STRSAFE_MAX_CCH overflow writes NUL at [0] and returns 0.
            raw.fill(0xEE);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 0x8000_0000), 0);
            assert_eq!(raw[0], 0xEE);
            assert_eq!(unaligned.read_unaligned(), 0);
            assert_eq!(raw[3], 0xEE);

            // Negative pointer checks: null, unmapped low address, read-only page.
            assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 16), 0);
            assert_eq!(CtfImmGetIMEFileName(0x1000usize as *mut u16, 16), 0);
            let ro_page = VirtualAlloc(ptr::null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(CtfImmGetIMEFileName(ro_page.cast(), 16), 0);
            assert_eq!(CtfImmGetIMEFileName(ro_page.cast(), 0x8000_0000), 0);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Empty wszImeFile returns 0 and NUL-terminates non-zero buffers.
            let empty_rec = make_ime_info_ex(DEFAULT_CTF_HKL, "");
            assert_eq!(NtUserSetImeInfoEx(empty_rec.as_ptr()), TRUE);
            assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 0);
            raw.fill(0xAB);
            assert_eq!(CtfImmGetIMEFileName(unaligned, 8), 0);
            assert_eq!(raw[0], 0xAB);
            assert_eq!(unaligned.read_unaligned(), 0);
            assert_eq!(raw[3], 0xAB);

            // Re-register non-empty name and verify per-thread TSF disable gates lookup.
            let alt_rec = make_ime_info_ex(DEFAULT_CTF_HKL, "alt_ctf.ime");
            assert_eq!(NtUserSetImeInfoEx(alt_rec.as_ptr()), TRUE);
            assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 11);

            std::thread::spawn(|| {
                assert_eq!(ImmDisableTextFrameService(0), TRUE);
                assert_eq!(CtfImmIsCiceroEnabled(), FALSE);
                assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 0);
                let mut tbuf = [0x77u8; 32];
                assert_eq!(CtfImmGetIMEFileName(tbuf.as_mut_ptr().add(1).cast(), 12), 0);
                assert!(tbuf.iter().all(|&b| b == 0x77));
            })
            .join()
            .unwrap();

            // Main thread remains enabled.
            assert_eq!(CtfImmGetIMEFileName(ptr::null_mut(), 0), 11);

            // Restore prior registry value and IMEINFOEX state.
            if had_prev_reg {
                let _ = RegSetValueExW(
                    key,
                    value_w.as_ptr(),
                    0,
                    REG_SZ,
                    prev_reg_buf.as_ptr().cast(),
                    prev_reg_bytes,
                );
            } else {
                let _ = RegDeleteValueW(key, value_w.as_ptr());
            }
            let _ = RegCloseKey(key);
            if had_prev_info {
                let _ = NtUserSetImeInfoEx(prev_info.as_ptr());
            } else {
                let clear_rec = make_ime_info_ex(DEFAULT_CTF_HKL, "");
                let _ = NtUserSetImeInfoEx(clear_rec.as_ptr());
            }
        }
    }
}
