//! Verified guest-local Win64 `win32u.dll` keyboard layout loading syscall
//! (`win32u::kbd86`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserLoadKeyboardLayoutEx(hfile: HANDLE, off_table: u32, off_nls_table: u32, kbd_tables_ex: *const u8, hkl: usize, klid_name: *const UnicodeString, dw_klid: u32, flags: u32) -> usize`:
//!   validates the Win11 `KLF_*` forbidden-flags mask (`0x1f00_fc60` ->
//!   `ERROR_INVALID_FLAGS`), probes and captures the caller `UNICODE_STRING`
//!   KLID name (2-byte aligned buffer, even `Length <= MaximumLength`, readable
//!   `Length + 2` span, `<= 8` UTF-16 code units via `RtlStringCchCopyNW`),
//!   probes the optional `0x318`-byte extended layout table descriptor
//!   (`uCount < 8` -> else `ERROR_INVALID_PARAMETER`), validates `hfile` as a
//!   live readable disk `FileObj` handle without closing it, enforces
//!   `dw_klid != 0` and existing-`hkl` resolution against live
//!   `user32::input::layout` state, and loads/activates/reorders/replaces via
//!   `user32::input::{LoadKeyboardLayoutW, GetKeyboardLayoutList, UnloadKeyboardLayout}`.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//! (`pexk4xyk`, ImageBase `0x1c0000000`), `win32kfull.sys` (`qnt2bcs5`,
//! ImageBase `0x1c0000000`), `user32.dll` (`ke1f8san`, ImageBase
//! `0x180000000`), `win32u.dll` (`7l7jm0tw`, ImageBase `0x180000000`),
//! Windows 10 `win32kbase.sys` (`s4f3gs9n`) and `win32kfull.sys` (`yz0rg4hr`),
//! plus `db/wine12_exports.tsv`:
//! - `win32kbase.sys!NtUserLoadKeyboardLayoutEx` (`pexk4xyk` RVA
//!   `0x1d55f0..0x1d5919`, SEH scopes `0x1d56d3..0x1d5867` /
//!   `0x1d58aa..0x1d58e6` filter `0x2558d2 -> 0x1024c4` -> target `0x1d58e6`;
//!   corroborated by `s4f3gs9n` RVA `0x74eb0`, `user32.dll` `0x4ad98..0x4af50`
//!   call at `0x4af04`, `0x4b9ec..0x4b9f9`, and `win32u.dll` RVA `0xa930`
//!   syscall `0x14b6`):
//!   - 8 Win64 arguments:
//!     `(HANDLE hFile, ULONG offTable, ULONG offNlsTable, PVOID pKbdTablesEx, HKL hkl, PUNICODE_STRING pwszKLID, DWORD dwKLID, UINT Flags) -> HKL`.
//!   - Flag mask (`0x1d56b4..0x1d56c6`): `(flags & 0x1f00_fc60) != 0` sets
//!     `ERROR_INVALID_FLAGS` (`0x3ec` / `1004`) and returns `0`.
//!   - `pwszKLID` (`0x1d56d3..0x1d576e`): probes 16-byte `UNICODE_STRING`,
//!     enforces 2-byte aligned `Buffer`, `Length <= MaximumLength`, even
//!     `Length`, readable `[Buffer, Buffer + Length + 2)`, and copies up to 8
//!     UTF-16 code units via `RtlStringCchCopyNW` (`0x1618e4..0x161957`). SEH
//!     faults translate via `RtlNtStatusToDosError` (`ERROR_NOACCESS = 998`);
//!     overflow returns `0` preserving `LastError`.
//!   - Optional `pKbdTablesEx` (`0x1d576f..0x1d5866`,
//!     `xxxSafeLoadKeyboardLayoutEx` `0x1607e0..0x160977`): probes `0x318`
//!     bytes; `uCount >= 8` (`0x1608aa`, `0x16095e`) sets
//!     `ERROR_INVALID_PARAMETER` (`0x57`) and returns `0`.
//!   - `hFile` (`0x16080b`, helper `0x160fa8..0x161140`): validates a live
//!     readable file handle via `ObReferenceObjectByHandle(hFile, FILE_READ_DATA,
//!     IoFileObjectType, UserMode)` without closing the caller's handle; on
//!     failure (`0x160941..0x160959`) clears `LastError` to `0` unless
//!     `(flags & 0x4000_0200) != 0` and returns `0`.
//!   - `xxxLoadKeyboardLayoutEx` (`0x160978..0x160fa7`): rejects `dwKLID == 0`
//!     (`0x1609eb`); if `hkl != 0`, resolves it in the live layout list
//!     (`0x160a0b..0x160a21`) and fast-path returns it when `(u32)hkl == dwKLID`
//!     (`0x160a27..0x160a2f`); rejects privileged `KLF_RESET` (`0x4000_0000`,
//!     `0x160a3d..0x160a78`) with `ERROR_INVALID_FLAGS`; otherwise loads,
//!     optionally replaces `hkl` (`0x160e52..0x160ebf`), reorders (`KLF_REORDER`
//!     `0x160ec1`), and activates (`KLF_ACTIVATE` `0x160eff`).
//!
//! # Audited remaining keyboard/IMM/wait exceptions intentionally omitted
//! - `NtUserPostKeyboardInputMessage` (`win32kbase.sys` `pexk4xyk` RVA
//!   `0x1d5d20..0x1d5f08`, `win32u.dll` RVA `0xad70` syscall `0x14d8`): 3-arg
//!   `(u32, *const u8 /* 0x14 B */, usize) -> NTSTATUS`, DWM-gated at
//!   `0x1d5e05..0x1d5e1a` via `UserUnsafeIsCurrentProcessDwm` (`0x125a8`) ->
//!   `STATUS_ACCESS_DENIED` (`0xC0000022`) for every non-DWM process, and its
//!   callout `win32kfull!EditionPostKeyboardInputMessage` /
//!   `IsEditionPostKeyboardInputMessageSupported` is an unconditional
//!   `STATUS_NOT_SUPPORTED` (`0xC00000BB`) across all desktop `win32kfull.sys`
//!   images (`qnt2bcs5` RVA `0x20dd00`, `43bds43r` RVA `0x1cc400`, `zp91opoo`
//!   RVA `0x1f8070`). Omitted as failure-only/DWM-gated without desktop support.
//! - `NtUserUpdatePerUserImmEnabling` (`win32kfull.sys` `qnt2bcs5` RVA
//!   `0x252400..0x252489`, `43bds43r` RVA `0x20ee20`, `zp91opoo` RVA
//!   `0x240d70`; `win32kbase!IsIMMEnabledSystem` `pexk4xyk` RVA
//!   `0x71c10..0x71c70` + `0x1bf600..0x1bf6b0`; `user32.dll` `0x72858..0x72885`):
//!   0-arg `() -> BOOL` that only checks `NoInteractiveServices` in the service
//!   session (always `1` in interactive desktop sessions), toggles bit `0x4`
//!   (`SRVIF_IME`) in kernel `gpsi->dwSRVIFlags`, and unconditionally returns
//!   `TRUE` (`1` at `0x252480`). `win32-rt` has no `gpsi` shared-info page and
//!   `GetSystemMetrics(SM_IMMENABLED)` is constant `1`; omitted to avoid a
//!   constant/no-op body.
//! - `NtUserWaitForMsgAndEvent` (`win32u.dll` `7l7jm0tw` RVA `0x1010` aliases
//!   the fail-fast stub `RaiseFailFastException(0, 0, 0); return 0`; Win10
//!   `win32kfull.sys` `yz0rg4hr` RVA `0x21e310..0x21e32d` reads zero args and
//!   returns constant `0`; absent in Win11 `qnt2bcs5`/`43bds43r`/`zp91opoo`
//!   and `win32kbase.sys`; ReactOS `ntstubs.c` marks `DWORD Unknown0`; Wine 12
//!   `win32u.spec:1531` marks `@ stub -syscall` arity 0). Omitted because its
//!   historical wait ABI is uncorroborated and retail Win10/11 is retired/no-op.
//!
//! # Documented limits
//! - Admits the built-in US layout (`00000409` / `0x0409_0409`) and registered
//!   guest IME layouts via `user32::input::LoadKeyboardLayoutW` (matching
//!   `user32::input::layout`), honoring `HKCU\Keyboard Layout\Substitutes` when
//!   `KLF_SUBSTITUTE_OK` is set. Does not map or execute arbitrary layout DLLs
//!   from `hfile`/`off_table`, and rejects unsupported lock-key flag
//!   `KLF_SHIFTLOCK` (`0x2000_0000`) with `ERROR_NOT_SUPPORTED`. Zero host OS
//!   keyboard preference mutations.

use super::UnicodeString;
use crate::kernel32::file::{self, FileKind, INVALID_HANDLE_VALUE};
use crate::kernel32::memory;
use crate::teb;
use crate::types::HANDLE;
use crate::user32::{e, guest, input, set_error};
use std::ptr::null_mut;

const DEFAULT_US_HKL: usize = 0x0409_0409;
const ERROR_INVALID_KEYBOARD_HANDLE: u32 = 1457;

const KLF_ACTIVATE: u32 = 0x0000_0001;
const KLF_SUBSTITUTE_OK: u32 = 0x0000_0002;
const KLF_UNLOADPREVIOUS: u32 = 0x0000_0004;
const KLF_REORDER: u32 = 0x0000_0008;
const KLF_NOTELLSHELL: u32 = 0x0000_0080;
const KLF_SETFORPROCESS: u32 = 0x0000_0100;
const KLF_FAILSAFE_ERR_MASK: u32 = 0x4000_0200;
const KLF_SHIFTLOCK: u32 = 0x2000_0000;
const KLF_RESET: u32 = 0x4000_0000;
const KLF_FORBIDDEN_MASK: u32 = 0x1f00_fc60;
const KLF_CORE_LOAD_MASK: u32 =
    KLF_ACTIVATE | KLF_SUBSTITUTE_OK | KLF_REORDER | KLF_NOTELLSHELL | KLF_SETFORPROCESS;

const UNICODE_STRING_SIZE: usize = 16;
const MAX_KLID_CHARS: usize = 8;
const KBD_TABLES_EX_SIZE: usize = 0x318;
const MAX_AUX_LAYOUT_COUNT: u32 = 8;

const FILE_READ_DATA: u32 = 0x0000_0001;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const READ_ACCESS_MASK: u32 = FILE_READ_DATA | MAXIMUM_ALLOWED | GENERIC_ALL | GENERIC_READ;

fn canonical_hkl(value: usize) -> Option<u32> {
    let raw = value as u32;
    (value == raw as usize || value == raw as i32 as usize).then_some(raw)
}

unsafe fn loaded_layouts() -> Vec<usize> {
    let saved_err = teb::last_error();
    let count = input::GetKeyboardLayoutList(0, null_mut());
    if count <= 0 {
        set_error(saved_err);
        return Vec::new();
    }
    let mut list = vec![0usize; count as usize];
    let got = input::GetKeyboardLayoutList(count, list.as_mut_ptr());
    set_error(saved_err);
    if got <= 0 {
        return Vec::new();
    }
    list.truncate(got as usize);
    list
}

/// Probes and captures the `UNICODE_STRING` KLID name matching
/// `win32kbase.sys` `0x1d56d3..0x1d576e` and `RtlStringCchCopyNW`
/// (`0x1618e4..0x161957`).
///
/// Returns `Err(Some(ERROR_NOACCESS))` on probe/alignment/length faults and
/// `Err(None)` on `STATUS_BUFFER_OVERFLOW` (`> 8` non-NUL UTF-16 units),
/// matching `0x1d5761..0x1d576a` where `LastError` is preserved.
unsafe fn capture_klid_name(klid_name: *const UnicodeString) -> Result<Vec<u16>, Option<u32>> {
    let us_addr = klid_name as usize;
    if klid_name.is_null() || !guest::valid(us_addr, UNICODE_STRING_SIZE, false) {
        return Err(Some(e::NOACCESS));
    }
    let mut hdr = [0u8; UNICODE_STRING_SIZE];
    if memory::read_guest_io_bytes(klid_name.cast(), &mut hdr).is_err() {
        return Err(Some(e::NOACCESS));
    }
    let len_bytes = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
    let max_bytes = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
    let buf_addr = usize::from_le_bytes(hdr[8..16].try_into().unwrap());

    // 0x1d56ff: Buffer must be 2-byte aligned (ExRaiseDatatypeMisalignment -> ERROR_NOACCESS).
    if buf_addr == 0 || (buf_addr & 1) != 0 {
        return Err(Some(e::NOACCESS));
    }
    // 0x1d5714..0x1d5742: Length <= MaximumLength, even Length, readable [Buffer, Buffer + Length + 2).
    let Some(probe_len) = len_bytes.checked_add(2) else {
        return Err(Some(e::NOACCESS));
    };
    if buf_addr.checked_add(probe_len).is_none()
        || !guest::valid(buf_addr, probe_len, false)
        || len_bytes > max_bytes
        || (len_bytes & 1) != 0
    {
        return Err(Some(e::NOACCESS));
    }

    let mut raw = vec![0u8; probe_len];
    if memory::read_guest_io_bytes(buf_addr as *const u8, &mut raw).is_err() {
        return Err(Some(e::NOACCESS));
    }

    // RtlStringCchCopyNW(dst, 9, Buffer, Length / 2): accepts up to 8 non-NUL
    // UTF-16 code units before a NUL or end of Length.
    let cch = len_bytes / 2;
    let mut out = Vec::with_capacity(MAX_KLID_CHARS + 1);
    for i in 0..cch {
        let ch = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        if ch == 0 {
            break;
        }
        if out.len() == MAX_KLID_CHARS {
            return Err(None);
        }
        out.push(ch);
    }
    out.push(0);
    Ok(out)
}

unsafe fn validate_kbd_tables_ex(kbd_tables_ex: *const u8) -> Result<(), u32> {
    if kbd_tables_ex.is_null() {
        return Ok(());
    }
    if !guest::valid(kbd_tables_ex as usize, KBD_TABLES_EX_SIZE, false) {
        return Err(e::NOACCESS);
    }
    let mut buf = [0u8; KBD_TABLES_EX_SIZE];
    if memory::read_guest_io_bytes(kbd_tables_ex, &mut buf).is_err() {
        return Err(e::NOACCESS);
    }
    // xxxSafeLoadKeyboardLayoutEx (0x1608a8..0x1608ad, 0x16095e):
    // uCount >= 8 fails with ERROR_INVALID_PARAMETER (0x57).
    let aux_count = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    if aux_count >= MAX_AUX_LAYOUT_COUNT {
        return Err(e::INVALID_PARAMETER);
    }
    Ok(())
}

fn is_readable_layout_file(hfile: HANDLE) -> bool {
    if hfile.is_null() || hfile == INVALID_HANDLE_VALUE {
        return false;
    }
    let Some(f) = file::get_file(hfile) else {
        return false;
    };
    f.kind == FileKind::Disk && (f.access & READ_ACCESS_MASK) != 0
}

fn normalize_target_hkl(dw_klid: u32, loaded: &[usize]) -> Option<usize> {
    match dw_klid {
        0x0409 | 0x0409_0409 => Some(DEFAULT_US_HKL),
        v if (v >> 28) == 0xe && (v as u16) != 0 => Some(v as usize),
        v => loaded.iter().copied().find(|&entry| entry as u32 == v),
    }
}

/// Loads, activates, reorders, or replaces a guest keyboard layout handle
/// (`win32kbase.sys` `NtUserLoadKeyboardLayoutEx`, RVA `0x1d55f0..0x1d5919`).
pub unsafe extern "win64" fn NtUserLoadKeyboardLayoutEx(
    hfile: HANDLE,
    _off_table: u32,
    _off_nls_table: u32,
    kbd_tables_ex: *const u8,
    hkl: usize,
    klid_name: *const UnicodeString,
    dw_klid: u32,
    flags: u32,
) -> usize {
    // 0x1d56b4..0x1d56c6: reject forbidden KLF bits before probing user memory.
    if (flags & KLF_FORBIDDEN_MASK) != 0 {
        set_error(e::INVALID_FLAGS);
        return 0;
    }

    let klid_wstr = match capture_klid_name(klid_name) {
        Ok(s) => s,
        Err(Some(code)) => {
            set_error(code);
            return 0;
        }
        Err(None) => return 0,
    };

    if let Err(code) = validate_kbd_tables_ex(kbd_tables_ex) {
        set_error(code);
        return 0;
    }

    // 0x16080b..0x160816, 0x160941..0x160959, 0x160fa8..0x161072:
    // validate caller's open readable file handle without closing it.
    if !is_readable_layout_file(hfile) {
        if (flags & KLF_FAILSAFE_ERR_MASK) == 0 {
            set_error(0);
        }
        return 0;
    }

    // 0x1609eb: dwKLID == 0 fails immediately.
    if dw_klid == 0 {
        return 0;
    }

    let current_layouts = loaded_layouts();
    let resolved_old = if hkl != 0 {
        let Some(raw_old) = canonical_hkl(hkl) else {
            return 0;
        };
        let Some(existing) = current_layouts
            .iter()
            .copied()
            .find(|&entry| entry as u32 == raw_old)
        else {
            return 0;
        };
        // 0x160a27..0x160a2f: if replacing an existing layout with the same
        // dwKLID/HKL, return that loaded HKL immediately.
        if raw_old == dw_klid || (existing == DEFAULT_US_HKL && dw_klid == 0x0409) {
            return existing;
        }
        Some(existing)
    } else {
        None
    };

    // 0x160a3d..0x160a78: KLF_RESET requires the session reset process.
    if (flags & KLF_RESET) != 0 {
        set_error(e::INVALID_FLAGS);
        return 0;
    }
    if (flags & KLF_SHIFTLOCK) != 0 {
        set_error(e::NOT_SUPPORTED);
        return 0;
    }

    let Some(expected_hkl) = normalize_target_hkl(dw_klid, &current_layouts) else {
        set_error(ERROR_INVALID_KEYBOARD_HANDLE);
        return 0;
    };

    let saved_err = teb::last_error();
    let prev_active = input::GetKeyboardLayout(0);
    let loaded = input::load_checked(
        klid_wstr.as_ptr().cast(), false, flags & KLF_CORE_LOAD_MASK, Some(expected_hkl),
    );
    if loaded == 0 {
        return 0;
    }

    if let Some(old_hkl) = resolved_old {
        if old_hkl != loaded {
            let _ = input::UnloadKeyboardLayout(old_hkl);
        }
    } else if (flags & KLF_UNLOADPREVIOUS) != 0
        && (flags & KLF_ACTIVATE) != 0
        && prev_active != 0
        && prev_active != loaded
    {
        let _ = input::UnloadKeyboardLayout(prev_active);
    }

    set_error(saved_err);
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW};
    use crate::types::{err, FALSE, TRUE};
    use std::ptr::null;

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn make_us(buf: &mut [u16]) -> UnicodeString {
        let len_units = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        UnicodeString {
            length: (len_units * 2) as u16,
            maximum_length: (buf.len() * 2) as u16,
            _pad: 0,
            buffer: buf.as_mut_ptr(),
        }
    }

    struct TempDiskFile {
        path: Vec<u16>,
        handle: HANDLE,
    }

    impl TempDiskFile {
        unsafe fn create(tag: &str, access: u32) -> Self {
            let name = format!(r"C:\kbd86\{tag}.tmp");
            let path = wide_z(&name);

            let creator = file::CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert!(!creator.is_null() && creator != INVALID_HANDLE_VALUE);
            assert_eq!(CloseHandle(creator), TRUE);

            let handle = file::CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert!(!handle.is_null() && handle != INVALID_HANDLE_VALUE);
            Self { path, handle }
        }
    }

    impl Drop for TempDiskFile {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
                let _ = file::DeleteFileW(self.path.as_ptr());
            }
        }
    }

    struct SavedRegSz {
        hkey: HANDLE,
        name: Vec<u16>,
        prev: Option<(u32, Vec<u8>)>,
    }

    impl SavedRegSz {
        unsafe fn set(subkey: &str, value_name: &str, value: &str) -> Self {
            let sub = wide_z(subkey);
            let name = wide_z(value_name);
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let mut ty = 0u32;
            let mut len = 0u32;
            let prev = if RegQueryValueExW(
                hkey,
                name.as_ptr(),
                null_mut(),
                &mut ty,
                null_mut(),
                &mut len,
            ) == err::ERROR_SUCCESS
            {
                let mut buf = vec![0u8; len as usize];
                let mut cap = len;
                if RegQueryValueExW(
                    hkey,
                    name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut cap,
                ) == err::ERROR_SUCCESS
                {
                    buf.truncate(cap as usize);
                    Some((ty, buf))
                } else {
                    None
                }
            } else {
                None
            };
            let wide = wide_z(value);
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    (wide.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            Self { hkey, name, prev }
        }
    }

    impl Drop for SavedRegSz {
        fn drop(&mut self) {
            unsafe {
                if let Some((ty, ref data)) = self.prev {
                    let _ = RegSetValueExW(
                        self.hkey,
                        self.name.as_ptr(),
                        0,
                        ty,
                        data.as_ptr(),
                        data.len() as u32,
                    );
                } else {
                    let _ = RegDeleteValueW(self.hkey, self.name.as_ptr());
                }
                let _ = RegCloseKey(self.hkey);
            }
        }
    }

    #[test]
    fn load_keyboard_layout_ex_loads_substitutes_and_validates_abi() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _mount = crate::path::tests::temp_mount(r"C:\kbd86");
        unsafe {
            let disk = TempDiskFile::create("ok", GENERIC_READ);
            let wo = TempDiskFile::create("wo", GENERIC_WRITE);
            let ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null());

            let mut us_buf = wide_z("00000409");
            let us = make_us(&mut us_buf);

            // 1. Positive: load/activate US layout with valid disk file handle;
            //    LastError is preserved and caller's hfile remains open.
            set_error(0x1357);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    &us,
                    DEFAULT_US_HKL as u32,
                    KLF_ACTIVATE | KLF_REORDER,
                ),
                DEFAULT_US_HKL
            );
            assert_eq!(teb::last_error(), 0x1357);
            assert!(file::get_file(disk.handle).is_some());
            assert_eq!(input::GetKeyboardLayout(0), DEFAULT_US_HKL);

            // 2. Positive: optional 0x318-byte kbd_tables_ex (unaligned) with
            //    uCount < 8 and unaligned UNICODE_STRING, plus existing-HKL fast path.
            let mut tables_raw = [0x5au8; KBD_TABLES_EX_SIZE + 2];
            tables_raw[1..1 + KBD_TABLES_EX_SIZE].fill(0);
            tables_raw[1..5].copy_from_slice(&1u32.to_le_bytes());
            tables_raw[1 + 0x288..1 + 0x290].copy_from_slice(&(disk.handle as u64).to_le_bytes());
            let mut us_raw = [0x3cu8; UNICODE_STRING_SIZE + 2];
            us_raw[1..3].copy_from_slice(&us.length.to_le_bytes());
            us_raw[3..5].copy_from_slice(&us.maximum_length.to_le_bytes());
            us_raw[5..9].copy_from_slice(&0u32.to_le_bytes());
            us_raw[9..17].copy_from_slice(&(us.buffer as usize).to_le_bytes());
            set_error(0x2468);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0x40,
                    0,
                    tables_raw.as_ptr().add(1),
                    DEFAULT_US_HKL,
                    us_raw.as_ptr().add(1).cast(),
                    0x0409,
                    0,
                ),
                DEFAULT_US_HKL
            );
            assert_eq!(teb::last_error(), 0x2468);
            assert_eq!((tables_raw[0], tables_raw[KBD_TABLES_EX_SIZE + 1]), (0x5a, 0x5a));
            assert_eq!((us_raw[0], us_raw[UNICODE_STRING_SIZE + 1]), (0x3c, 0x3c));
            assert!(file::get_file(disk.handle).is_some());

            // 3. Positive: KLF_SUBSTITUTE_OK honors HKCU\Keyboard Layout\Substitutes.
            {
                let _sub =
                    SavedRegSz::set(r"Keyboard Layout\Substitutes", "00000407", "00000409");
                let mut sub_buf = wide_z("00000407");
                let sub_us = make_us(&mut sub_buf);
                set_error(0x3579);
                assert_eq!(
                    NtUserLoadKeyboardLayoutEx(
                        disk.handle,
                        0,
                        0,
                        null(),
                        0,
                        &sub_us,
                        DEFAULT_US_HKL as u32,
                        KLF_SUBSTITUTE_OK | KLF_ACTIVATE,
                    ),
                    DEFAULT_US_HKL
                );
                assert_eq!(teb::last_error(), 0x3579);

                // Without KLF_SUBSTITUTE_OK, 00000407 is rejected.
                set_error(0);
                assert_eq!(
                    NtUserLoadKeyboardLayoutEx(
                        disk.handle,
                        0,
                        0,
                        null(),
                        0,
                        &sub_us,
                        DEFAULT_US_HKL as u32,
                        KLF_ACTIVATE,
                    ),
                    0
                );
                assert_eq!(teb::last_error(), ERROR_INVALID_KEYBOARD_HANDLE);
            }

            // 4. Negative: forbidden KLF bits and privileged KLF_RESET -> ERROR_INVALID_FLAGS.
            for &bad_flags in &[0x20u32, 0x40u32, 0x400u32, 0x0100_0000u32, KLF_RESET] {
                set_error(0);
                assert_eq!(
                    NtUserLoadKeyboardLayoutEx(
                        disk.handle,
                        0,
                        0,
                        null(),
                        0,
                        &us,
                        DEFAULT_US_HKL as u32,
                        bad_flags,
                    ),
                    0,
                    "bad_flags={bad_flags:#x}"
                );
                assert_eq!(teb::last_error(), e::INVALID_FLAGS);
            }

            // 5. Negative: unsupported KLF_SHIFTLOCK -> ERROR_NOT_SUPPORTED.
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    &us,
                    DEFAULT_US_HKL as u32,
                    KLF_SHIFTLOCK,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::NOT_SUPPORTED);

            // 6. Negative: bad UNICODE_STRING probes (null, odd buffer, len > max, odd len,
            //    PAGE_NOACCESS) -> ERROR_NOACCESS; >8 WCHARs preserves LastError.
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            let odd_us = UnicodeString {
                length: 16,
                maximum_length: 18,
                _pad: 0,
                buffer: (us_buf.as_ptr() as usize + 1) as *mut u16,
            };
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    &odd_us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            let bad_len_us = UnicodeString {
                length: 18,
                maximum_length: 16,
                _pad: 0,
                buffer: us_buf.as_mut_ptr(),
            };
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    &bad_len_us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            let mut long_buf = wide_z("000004091");
            let long_us = make_us(&mut long_buf);
            set_error(0x4242);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0,
                    &long_us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), 0x4242);

            // 7. Negative: kbd_tables_ex with uCount >= 8 -> ERROR_INVALID_PARAMETER,
            //    and PAGE_NOACCESS -> ERROR_NOACCESS.
            tables_raw[1..5].copy_from_slice(&8u32.to_le_bytes());
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    tables_raw.as_ptr().add(1),
                    0,
                    &us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let noacc =
                memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!noacc.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(noacc, 4096, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    noacc.cast(),
                    0,
                    &us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(memory::VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            // 8. Negative: invalid/non-file/write-only hfile -> returns 0 and clears
            //    LastError (or preserves it when flag 0x200 is set).
            for &bad_h in &[null_mut(), INVALID_HANDLE_VALUE, ev, wo.handle] {
                set_error(0x7777);
                assert_eq!(
                    NtUserLoadKeyboardLayoutEx(
                        bad_h,
                        0,
                        0,
                        null(),
                        0,
                        &us,
                        DEFAULT_US_HKL as u32,
                        0,
                    ),
                    0
                );
                assert_eq!(teb::last_error(), 0);
            }
            set_error(0x7777);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    null_mut(),
                    0,
                    0,
                    null(),
                    0,
                    &us,
                    DEFAULT_US_HKL as u32,
                    0x200,
                ),
                0
            );
            assert_eq!(teb::last_error(), 0x7777);

            // 9. Negative: dw_klid == 0, unknown hkl, and unsupported dw_klid.
            set_error(0x5151);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(disk.handle, 0, 0, null(), 0, &us, 0, 0),
                0
            );
            assert_eq!(teb::last_error(), 0x5151);

            set_error(0x5252);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(
                    disk.handle,
                    0,
                    0,
                    null(),
                    0x1234_5678,
                    &us,
                    DEFAULT_US_HKL as u32,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), 0x5252);

            set_error(0);
            assert_eq!(
                NtUserLoadKeyboardLayoutEx(disk.handle, 0, 0, null(), 0, &us, 0x0407_0407, 0),
                0
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_KEYBOARD_HANDLE);

            assert_eq!(CloseHandle(ev), TRUE);
        }
    }
}
