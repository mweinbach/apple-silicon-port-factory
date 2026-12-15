//! Guest-local Win64 `win32u.dll` per-user IMM enabling syscall and
//! `gpsi->dwSRVIFlags` `SRVIF_IME` (`0x4`) state (`win32u::imm463`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserUpdatePerUserImmEnabling() -> BOOL`:
//!   Evaluates `IsIMMEnabledSystem()` against the live guest session ID
//!   (`PEB.SessionId` at `+0x2C0`, compared to service session `0`) and, when
//!   in the service session, guest virtual registry
//!   `HKLM\SYSTEM\CurrentControlSet\Control\Windows\NoInteractiveServices`
//!   (`REG_DWORD`, default `0`). Atomically sets or clears bit `0x4`
//!   (`SRVIF_IME`) in the guest-local `gpsi->dwSRVIFlags` mirror, preserves
//!   thread `LastError`, and unconditionally returns `TRUE` (`1`).
//!
//! # Primary factual ABI & consumer evidence (static retail AMD64 PE/PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32u.dll`
//! (`7l7jm0tw`, PDB `D6780218E958FD900CE953D6372E2FA3`), `win32kfull.sys`
//! (`qnt2bcs5`, PDB `AD4A432B6CF0B6268BFD5143A39F4EFA`), `win32kbase.sys`
//! (`pexk4xyk`, PDB `6D76500C9E5AA59812CC93815DB95EA2`), `user32.dll`
//! (`ke1f8san`, PDB `20E5AE406791F46E08CB670A76AD4B7B`), `imm32.dll`
//! (`0qe6nrdg`), plus Win10 `10.0.19041.329` (`win32kfull.sys` PDB
//! `EEB95C9DABEA359AD2AAC0227B24AF70`, `win32kbase.sys` `s4f3gs9n`) and Win11
//! `10.0.22000.194` (`win32kfull.sys` PDB `0E4E8B01F7167A60959DC0F32707024D`):
//! - `win32u.dll!NtUserUpdatePerUserImmEnabling` (`0xc810`, SSN `0x15ad`,
//!   0 args `() -> BOOL`) -> `win32kfull!NtUserUpdatePerUserImmEnabling`
//!   (`26100` `0x252400..0x252432`, `22000` `0x1165b0..0x1165fd`) ->
//!   `win32kfull!UpdatePerUserImmEnabling` (`26100` `0x25243c..0x252489`,
//!   `19041` `0x1293f0..0x129422`):
//!   - Calls `win32kbase!IsIMMEnabledSystem` (`26100` `0x71c10`, `s4f3gs9n`
//!     `0x85bc0`, `u59c6c1f` `0x89610`): non-service sessions return `1`
//!     unconditionally; service session (`W32GetCurrentWin32kSessionId() ==
//!     RtlGetCurrentServiceSessionId()`) queries `RTL_REGISTRY_CONTROL`
//!     `L"Windows"` / `L"NoInteractiveServices"` (`REG_DWORD`, default `0`) at
//!     `0x1bf600..0x1bf6b0` and returns `1` iff `NoInteractiveServices == 0`.
//!   - Updates `gpsi->dwSRVIFlags` via `lock or dword ptr [gpsi], 4` /
//!     `lock and dword ptr [gpsi], 0xfffffffb`, preserves `LastError`, and
//!     unconditionally returns `1`.
//!   - Initialized identically at session boot in `win32kbase!Win32UserInitialize`
//!     (`0x2f50de..0x2f5107`).
//! - True retail consumers of `gpsi->dwSRVIFlags & SRVIF_IME` (`0x4`):
//!   - `user32!RealGetSystemMetrics` (`0x32400`, case `82` `SM_IMMENABLED` at
//!     `0x32811..0x32820`): `(gpsi->dwSRVIFlags >> 2) & 1`.
//!     `user32!RealGetSystemMetricsForDpi` (`0x301a0`, `0x302e5`) tail-jumps to
//!     `RealGetSystemMetrics` for index `82`.
//!   - `user32!UpdatePerUserSystemParameters` (`0x49f60 -> 0x49fba`) calls
//!     `user32!UpdatePerUserImmEnabling` (`0x72858`) -> `NtUserUpdatePerUserImmEnabling`.
//!   - `win32kfull` IMM syscalls fail with `ERROR_CALL_NOT_IMPLEMENTED (120 / 0x78)`
//!     when `(gpsi->dwSRVIFlags & 4) == 0`:
//!     `NtUserCreateInputContext` (`0x1ff0a2 -> 0x1ff0d8`, returns `0`),
//!     `NtUserDestroyInputContext` (`0x29d8d8 -> 0x29d8dc`, returns `0`),
//!     `NtUserUpdateInputContext` (`0x21ab57 -> 0x21abb4`, returns `0`),
//!     `NtUserQueryInputContext` (`0x2291a1 -> 0x229217`, returns `0`),
//!     `NtUserAssociateInputContext` (`0x212138 -> 0x212155` after `ValidateHwnd`, returns `2`),
//!     `NtUserBuildHimcList` (`0x251d0b -> 0x251d0f`, returns `STATUS_UNSUCCESSFUL`),
//!     `NtUserDisableThreadIme` (`0x244b56 -> 0x244b5a`, returns `0`),
//!     `NtUserGetImeInfoEx` (`0x1d34e3 -> 0x1d367d`, returns `0`),
//!     `NtUserSetImeInfoEx` (`0x2a5ff1 -> 0x2a5ff5`, returns `0`),
//!     `NtUserSetImeOwnerWindow` (`0x22a6b8 -> 0x22a7a7` after `ValidateHwnd`, returns `0`),
//!     `NtUserNotifyIMEStatus` (`0x20a62e -> 0x20a654` after `ValidateHwnd`).
//!     (`NtUserSetImeHotKey` `0x1ead00` and `NtUserGetImeHotKey` `0x1eab50` do
//!     not check `SRVIF_IME`.)
//!   - `imm32.dll` (`0qe6nrdg`): `ImmDisableIME` (`0xa060`) tail-jumps to
//!     `NtUserDisableThreadIme`; `ImmGetContext` (`0x4486 -> 0x45c6`),
//!     `ImmCreateContext` (`0x8da8 -> 0x8def`), and `ImmDestroyContext`
//!     (`0xcbb9 -> 0xcc00`) return `0` / `FALSE` without setting `LastError`
//!     when `(gpsi->dwSRVIFlags & 4) == 0`.
//!
//! # Documented limits
//! - Isolated guest-local state only: reads guest `PEB.SessionId` and guest
//!   virtual `HKLM\SYSTEM\CurrentControlSet\Control\Windows\NoInteractiveServices`
//!   with zero host OS mutations. Re-reads guest registry on each
//!   `NtUserUpdatePerUserImmEnabling()` call in service session `0` (whereas
//!   retail `win32kbase!0x1bf600` caches `NoInteractiveServices` once per
//!   session boot) so guest tests can verify both enabled and disabled
//!   service-session transitions cleanly within one process.

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::teb;
use crate::types::{err, BOOL, HANDLE, TRUE};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_DWORD: u32 = 4;
const SERVICE_SESSION_ID: u32 = 0;

/// Retail `tagSERVERINFO::dwSRVIFlags` bit 2 (`SRVIF_IME`).
pub(crate) const SRVIF_IME: u32 = 0x0000_0004;

/// Guest-local mirror of `gpsi->dwSRVIFlags` (`SRVIF_IME` defaults enabled,
/// matching `win32kbase!Win32UserInitialize` in interactive session `1`).
static SRVI_FLAGS: AtomicU32 = AtomicU32::new(SRVIF_IME);

const CONTROL_WINDOWS_SUBKEY_W: &[u16] = &[
    b'S' as u16, b'Y' as u16, b'S' as u16, b'T' as u16, b'E' as u16, b'M' as u16, b'\\' as u16,
    b'C' as u16, b'u' as u16, b'r' as u16, b'r' as u16, b'e' as u16, b'n' as u16, b't' as u16,
    b'C' as u16, b'o' as u16, b'n' as u16, b't' as u16, b'r' as u16, b'o' as u16, b'l' as u16,
    b'S' as u16, b'e' as u16, b't' as u16, b'\\' as u16, b'C' as u16, b'o' as u16, b'n' as u16,
    b't' as u16, b'r' as u16, b'o' as u16, b'l' as u16, b'\\' as u16, b'W' as u16, b'i' as u16,
    b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16, b's' as u16, 0,
];

const NO_INTERACTIVE_SERVICES_W: &[u16] = &[
    b'N' as u16, b'o' as u16, b'I' as u16, b'n' as u16, b't' as u16, b'e' as u16, b'r' as u16,
    b'a' as u16, b'c' as u16, b't' as u16, b'i' as u16, b'v' as u16, b'e' as u16, b'S' as u16,
    b'e' as u16, b'r' as u16, b'v' as u16, b'i' as u16, b'c' as u16, b'e' as u16, b's' as u16,
    0,
];

/// Returns whether `SRVIF_IME` (`0x4`) is currently latched in the guest
/// `gpsi->dwSRVIFlags` mirror (read by `GetSystemMetrics(SM_IMMENABLED)` and
/// IMM syscalls).
#[inline]
pub(crate) fn is_imm_enabled() -> bool {
    (SRVI_FLAGS.load(Ordering::Acquire) & SRVIF_IME) != 0
}

/// Kernel entry points report a disabled session; IMM32 context accessors
/// instead test the flag directly and preserve the caller's last error.
pub(crate) fn require_imm() -> bool {
    if is_imm_enabled() {
        return true;
    }
    teb::set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
    false
}

unsafe fn query_no_interactive_services() -> u32 {
    let mut hkey: HANDLE = null_mut();
    let open_rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        CONTROL_WINDOWS_SUBKEY_W.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    );
    if open_rc != err::ERROR_SUCCESS || hkey.is_null() {
        return 0;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut len = buf.len() as u32;
    let rc = RegQueryValueExW(
        hkey,
        NO_INTERACTIVE_SERVICES_W.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    let _ = RegCloseKey(hkey);
    if rc == err::ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        u32::from_le_bytes(buf)
    } else {
        0
    }
}

/// Retail `win32kbase!IsIMMEnabledSystem`: always `true` outside service
/// session `0`; inside session `0`, `true` iff `NoInteractiveServices == 0`.
unsafe fn is_imm_enabled_system() -> bool {
    let peb = teb::peb();
    let session_id: u32 = if peb.is_null() {
        1
    } else {
        teb::field(peb, teb::peb_off::SESSION_ID)
    };
    if session_id != SERVICE_SESSION_ID {
        return true;
    }
    query_no_interactive_services() == 0
}

/// Refreshes the guest `gpsi->dwSRVIFlags` `SRVIF_IME` (`0x4`) bit from
/// `IsIMMEnabledSystem()`, preserving `LastError` and returning `TRUE` (`1`).
pub unsafe extern "win64" fn NtUserUpdatePerUserImmEnabling() -> BOOL {
    let saved = teb::last_error();
    let enabled = is_imm_enabled_system();
    if enabled {
        SRVI_FLAGS.fetch_or(SRVIF_IME, Ordering::AcqRel);
    } else {
        SRVI_FLAGS.fetch_and(!SRVIF_IME, Ordering::AcqRel);
    }
    teb::set_last_error(saved);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey, RegSetValueExW,
    };

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ImmTestGuard {
        orig_session: u32,
        iso_root: HANDLE,
        iso_subkey: Vec<u16>,
    }

    impl ImmTestGuard {
        unsafe fn new(tag: &str) -> Self {
            let peb = teb::peb();
            let orig_session: u32 = teb::field(peb, teb::peb_off::SESSION_ID);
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
                RegOverridePredefKey(HKEY_LOCAL_MACHINE, iso_root),
                err::ERROR_SUCCESS
            );
            Self {
                orig_session,
                iso_root,
                iso_subkey,
            }
        }

        unsafe fn set_session(&self, sid: u32) {
            teb::set_field(teb::peb(), teb::peb_off::SESSION_ID, sid);
        }

        unsafe fn write_no_interactive_raw(&self, ty: u32, data: &[u8]) {
            let mut hwin: HANDLE = null_mut();
            let mut disp = 0u32;
            let rc = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                CONTROL_WINDOWS_SUBKEY_W.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hwin,
                &mut disp,
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let rc = RegSetValueExW(
                hwin,
                NO_INTERACTIVE_SERVICES_W.as_ptr(),
                0,
                ty,
                data.as_ptr(),
                data.len() as u32,
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let _ = RegCloseKey(hwin);
        }

        unsafe fn delete_no_interactive(&self) {
            let mut hwin: HANDLE = null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                CONTROL_WINDOWS_SUBKEY_W.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut hwin,
            ) == err::ERROR_SUCCESS
                && !hwin.is_null()
            {
                let _ = RegDeleteValueW(hwin, NO_INTERACTIVE_SERVICES_W.as_ptr());
                let _ = RegCloseKey(hwin);
            }
        }
    }

    impl Drop for ImmTestGuard {
        fn drop(&mut self) {
            unsafe {
                teb::set_field(teb::peb(), teb::peb_off::SESSION_ID, self.orig_session);
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut());
                if !self.iso_root.is_null() {
                    let _ = RegCloseKey(self.iso_root);
                }
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, self.iso_subkey.as_ptr());
                let _ = NtUserUpdatePerUserImmEnabling();
            }
        }
    }

    #[test]
    fn update_per_user_imm_enabling_tracks_service_session_and_registry() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = ImmTestGuard::new("Imm463Unit");

            // Interactive session (1) ignores NoInteractiveServices=1.
            guard.set_session(1);
            guard.write_no_interactive_raw(REG_DWORD, &1u32.to_le_bytes());
            teb::set_last_error(0x4630_0001);
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert_eq!(teb::last_error(), 0x4630_0001);
            assert!(is_imm_enabled());

            // Switching PEB.SessionId to service session (0) alone does not mutate latched SRVIF_IME.
            guard.set_session(0);
            assert!(is_imm_enabled());

            // Calling NtUserUpdatePerUserImmEnabling in session 0 with NoInteractiveServices=1 clears SRVIF_IME.
            teb::set_last_error(0x4630_0002);
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert_eq!(teb::last_error(), 0x4630_0002);
            assert!(!is_imm_enabled());

            // Any non-zero DWORD keeps SRVIF_IME cleared.
            guard.write_no_interactive_raw(REG_DWORD, &7u32.to_le_bytes());
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(!is_imm_enabled());

            // Non-DWORD value falls back to default 0 -> re-enables SRVIF_IME.
            let one_sz = wide_z("1");
            let one_bytes: Vec<u8> = one_sz.iter().flat_map(|u| u.to_le_bytes()).collect();
            guard.write_no_interactive_raw(REG_SZ, &one_bytes);
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(is_imm_enabled());

            // Disable again, then verify NoInteractiveServices=0 re-enables.
            guard.write_no_interactive_raw(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(!is_imm_enabled());

            guard.write_no_interactive_raw(REG_DWORD, &0u32.to_le_bytes());
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(is_imm_enabled());

            // Disable again, then verify deleting the value re-enables.
            guard.write_no_interactive_raw(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(!is_imm_enabled());

            guard.delete_no_interactive();
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(is_imm_enabled());

            // Disable in session 0, then return to interactive session 1 -> re-enables despite NoInteractiveServices=1.
            guard.write_no_interactive_raw(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert!(!is_imm_enabled());

            guard.set_session(1);
            assert!(!is_imm_enabled());
            teb::set_last_error(0x4630_0003);
            assert_eq!(NtUserUpdatePerUserImmEnabling(), TRUE);
            assert_eq!(teb::last_error(), 0x4630_0003);
            assert!(is_imm_enabled());
        }
    }
}
