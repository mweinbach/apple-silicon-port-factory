//! Verified Windows XP / Server 2003 legacy `kernel32.dll` NLS exports
//! replacing Wine 12 `stub` rows in `db/wine12_exports.tsv`:
//!
//! - `GetDefaultSortkeySize`
//! - `GetLinguistLangSize`
//! - `OpenDataFile`
//! - `ValidateLCType`
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p` / `-d --x86-asm-syntax=intel`
//! and matching Microsoft Symbol Server PDB public symbols (`S_PUB32` + OMAP):
//!
//! 1. **Windows Server 2003 SP2 `kernel32.dll` (`5.2.3790.3959`, Machine `0x014c`)**
//!    - PE MSDL key: `45D70AD8102000`, ImageBase `0x77e40000`,
//!      SHA-256 `219d8329ac14596a15d8a455d3aea723cb9d588b455abe99a098552779715958`
//!    - Matching `kernel32.pdb` MSDL key: `DAE455BF1E4B4E249CA44790CD7673182`,
//!      SHA-256 `fe5709a477fd7347e9348947d07701980472768f5b02e7dd587dd3a620373843`
//! 2. **Windows XP SP3 `kernel32.dll` (`5.1.2600.5512`, Machine `0x014c`)**
//!    - PE MSDL key: `4802A12Cf6000`, ImageBase `0x7c800000`,
//!      SHA-256 `f4ce4ae026c4da40619ec7a846eb65747d84c5ed88a77c425f545fffd53f1973`
//!    - Matching `kernel32.pdb` MSDL key: `34560E80F5C54175B208848EF863C5BD2`,
//!      SHA-256 `be682f68b5d345831df9cebc12849e5ae2c80d2482ad32d415f93e07abbe1d69`
//!
//! ## Verified entry points
//! - `GetDefaultSortkeySize` (Srv03 `#332`, RVA `0x7abdd`; XP `#324`, RVA `0x7ba61`;
//!   PDB `_GetDefaultSortkeySize@4`):
//!   `ULONG WINAPI GetDefaultSortkeySize(PLARGE_INTEGER lpSize)`.
//!   Copies the 64-bit `LARGE_INTEGER` size (`pTblPtrs + 0x190`, populated by
//!   `_GetDefaultSortkeyFileInfo@0` RVA `0x28fbc` via `NtQuerySection(SectionBasicInformation)`
//!   on `\NLS\NlsSectionSortkey` / `sortkey.nls`) into `*lpSize` and returns `0` (`NO_ERROR`).
//!   `_NlsProcessInitialize@0` (RVA `0x28829`) ignores `_GetDefaultSortkeyFileInfo@0`
//!   failure, leaving the zero-initialized `pTblPtrs->DefaultSortkeySize` (`0`) when
//!   no sortkey file is present.
//! - `GetLinguistLangSize` (Srv03 `#371`, RVA `0x7ac07`; XP `#362`, RVA `0x7ba8b`;
//!   PDB `_GetLinguistLangSize@4`):
//!   `ULONG WINAPI GetLinguistLangSize(PLARGE_INTEGER lpSize)`.
//!   Copies the 64-bit `LARGE_INTEGER` mapped view size (`pTblPtrs + 0x120`, populated by
//!   `_GetLanguageFileInfo@16` RVA `0x288cd` via `NtQueryVirtualMemory(MemoryBasicInformation)`
//!   on `PEB->UnicodeCaseTableData`, i.e., `l_intl.nls` / `NtGetNlsSectionPtr(10, 0, ...)`)
//!   into `*lpSize` and returns `0` (`NO_ERROR`).
//! - `OpenDataFile` (Srv03 `#637`, RVA `0x81fc`, helper `_GetNTFileName@8` RVA `0x8285`,
//!   cold path RVA `0x46f5c`; XP `#622`, RVA `0x2ad80`, helper RVA `0x2ae09`, cold path
//!   RVA `0x488e0`; PDB `_OpenDataFile@8`):
//!   `NTSTATUS WINAPI OpenDataFile(PHANDLE phFile, LPCWSTR lpFileName)`.
//!   Builds `<SystemDirectory>\<lpFileName>` inside a 512-WCHAR buffer via
//!   `GetSystemDirectoryW`, converts it to an NT path (`ERROR_FILE_NOT_FOUND = 2` on
//!   name construction failure), opens it read-only via `NtOpenFile` with
//!   `DesiredAccess = FILE_READ_DATA | SYNCHRONIZE (0x00100001)`,
//!   `Attributes = OBJ_CASE_INSENSITIVE (0x40)`, `ShareAccess = FILE_SHARE_READ (1)`,
//!   `OpenOptions = FILE_SYNCHRONOUS_IO_NONALERT (0x20)`, and returns `STATUS_SUCCESS` (`0`)
//!   or the failing `NTSTATUS` / `IoStatusBlock.Status` without modifying `LastError`.
//! - `ValidateLCType` (Srv03 `#891`, RVA `0x7ac31`, jump table RVA `0x7aeef`;
//!   XP `#871`, RVA `0x7bab5`, jump table RVA `0x7bd73`; PDB `_ValidateLCType@16`;
//!   caller `_SetCurrentUserRegValue@12` Srv03 RVA `0x769fd`):
//!   `BOOL WINAPI ValidateLCType(PNLS_USER_INFO pUserInfo, LCTYPE LCType, LPCWSTR *ppRegValueName, LPWSTR *ppField)`.
//!   Maps exactly 27 user-overridable `LCTYPE` constants to their static UTF-16
//!   `Control Panel\International` registry value names and architecture-independent
//!   `NLS_USER_INFO` (`0x1870`-byte struct of 39 `WCHAR[80]` slots of `0xA0` bytes each,
//!   zero pointer fields before `+0x186c`) field pointers `(LPWSTR)((BYTE*)pUserInfo + offset)`,
//!   returning `TRUE` (`1`) on match and `FALSE` (`0`) otherwise without touching `LastError`.
//!
//! ## Withheld Windows 9x-only exports (left unwired)
//! `GetProductName`, `SetDaylightFlag`, and `NotifyNLSUserCache` are absent from both
//! Microsoft Symbol Server `kernel32.dll` builds (`5.2.3790.3959` and `5.1.2600.5512`)
//! and their matching PDBs; public KERNEL32 export histories record them as Windows 9x
//! (`4.0`–`4.90`) only. They remain unwired here.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use crate::handles::CURRENT_PROCESS;
use crate::kernel32::{file, guest, sysinfo, threads};
use crate::ntdll::{
    NtGetNlsSectionPtr, NtOpenFile, NtUnmapViewOfSection, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_PARAMETER, STATUS_OBJECT_NAME_INVALID, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{
    err, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPWSTR, NTSTATUS, TRUE,
};

const NLS_SECTION_SORTKEY: u32 = 9;
const NLS_SECTION_CASE: u32 = 10;
const MAX_NLS_SECTION_BYTES: i64 = 32 * 1024 * 1024;
const MAX_NT_FILENAME_UNITS: usize = 0x200; // 512 WCHARs in _GetNTFileName@8

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_READ_DATA: u32 = 0x0000_0001;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;

const SORTKEY_SYSTEM_PATH: &str = r"C:\Windows\System32\sortkey.nls";

#[repr(C)]
#[allow(dead_code)]
struct ObjectAttributes64 {
    length: u32,
    _pad0: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    _pad1: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

const _: () = assert!(size_of::<ObjectAttributes64>() == 48);

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

macro_rules! wide_z {
    ($s:literal) => {{
        const BYTES: &[u8] = $s.as_bytes();
        const LEN: usize = BYTES.len() + 1;
        static BUF: [u16; LEN] = {
            let mut out = [0u16; LEN];
            let mut i = 0;
            while i < BYTES.len() {
                out[i] = BYTES[i] as u16;
                i += 1;
            }
            out
        };
        &BUF[..]
    }};
}

fn lookup_lc_type(lc_type: u32) -> Option<(&'static [u16], usize)> {
    match lc_type {
        0x000c => Some((wide_z!("sList"), 0x01e0)),
        0x000d => Some((wide_z!("iMeasure"), 0x0280)),
        0x000e => Some((wide_z!("sDecimal"), 0x03c0)),
        0x000f => Some((wide_z!("sThousand"), 0x0460)),
        0x0010 => Some((wide_z!("sGrouping"), 0x0500)),
        0x0011 => Some((wide_z!("iDigits"), 0x05a0)),
        0x0012 => Some((wide_z!("iLZero"), 0x0640)),
        0x0013 => Some((wide_z!("sNativeDigits"), 0x0780)),
        0x0014 => Some((wide_z!("sCurrency"), 0x08c0)),
        0x0016 => Some((wide_z!("sMonDecimalSep"), 0x0960)),
        0x0017 => Some((wide_z!("sMonThousandSep"), 0x0a00)),
        0x0018 => Some((wide_z!("sMonGrouping"), 0x0aa0)),
        0x0019 => Some((wide_z!("iCurrDigits"), 0x0b40)),
        0x001b => Some((wide_z!("iCurrency"), 0x0be0)),
        0x001c => Some((wide_z!("iNegCurr"), 0x0c80)),
        0x0020 => Some((wide_z!("sLongDate"), 0x1540)),
        0x0028 => Some((wide_z!("s1159"), 0x1180)),
        0x0029 => Some((wide_z!("s2359"), 0x1220)),
        0x0050 => Some((wide_z!("sPositiveSign"), 0x0d20)),
        0x0051 => Some((wide_z!("sNegativeSign"), 0x0dc0)),
        0x1006 => Some((wide_z!("sYearMonth"), 0x14a0)),
        0x1009 => Some((wide_z!("iCalendarType"), 0x15e0)),
        0x100a => Some((wide_z!("iPaperSize"), 0x0320)),
        0x100c => Some((wide_z!("iFirstDayOfWeek"), 0x1680)),
        0x100d => Some((wide_z!("iFirstWeekOfYear"), 0x1720)),
        0x1010 => Some((wide_z!("iNegNumber"), 0x06e0)),
        0x1014 => Some((wide_z!("NumShape"), 0x0820)),
        _ => None,
    }
}

unsafe fn query_sortkey_file_size() -> i64 {
    // 1. XP / Server 2003 primary backing file: %SystemRoot%\System32\sortkey.nls
    let path_w = to_wide_z(SORTKEY_SYSTEM_PATH);
    let h = file::CreateFileW(
        path_w.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if h != INVALID_HANDLE_VALUE && !h.is_null() {
        let mut len = 0i64;
        let ok = file::GetFileSizeEx(h, &mut len) != FALSE;
        let _ = threads::CloseHandle(h);
        if ok && (1..=MAX_NLS_SECTION_BYTES).contains(&len) {
            return len;
        }
    }

    // 2. Fallback to NtGetNlsSectionPtr(9, 0, ...) (sortdefault.nls) if installed.
    let mut view: *mut c_void = null_mut();
    let mut view_size: usize = 0;
    if NtGetNlsSectionPtr(NLS_SECTION_SORTKEY, 0, null_mut(), &mut view, &mut view_size)
        == STATUS_SUCCESS
    {
        if !view.is_null() {
            let _ = NtUnmapViewOfSection(CURRENT_PROCESS, view);
        }
        return view_size as i64;
    }

    // 3. No sortkey file installed: matches zero-initialized pTblPtrs->DefaultSortkeySize.
    0
}

/// Verified Windows XP / Server 2003 `kernel32.dll!GetDefaultSortkeySize`
/// (Srv03 `#332` RVA `0x7abdd`; XP `#324` RVA `0x7ba61`; `_GetDefaultSortkeySize@4`).
///
/// Writes the 64-bit `LARGE_INTEGER` byte size of the default sortkey table
/// (`C:\Windows\System32\sortkey.nls` or `NtGetNlsSectionPtr(9, 0, ...)`, or `0`
/// when no sortkey file is installed in the guest VFS) to `lp_size` and returns `0`.
pub unsafe extern "win64" fn GetDefaultSortkeySize(lp_size: *mut i64) -> u32 {
    let _preserve = LastErrorGuard::save();
    if lp_size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !guest::writable(lp_size, size_of::<i64>()) {
        return err::ERROR_NOACCESS;
    }
    let size = query_sortkey_file_size();
    if let Err(code) = guest::write(lp_size, &size.to_le_bytes()) {
        return code;
    }
    err::ERROR_SUCCESS
}

/// Verified Windows XP / Server 2003 `kernel32.dll!GetLinguistLangSize`
/// (Srv03 `#371` RVA `0x7ac07`; XP `#362` RVA `0x7ba8b`; `_GetLinguistLangSize@4`).
///
/// Writes the 64-bit `LARGE_INTEGER` mapped view size of `l_intl.nls`
/// (`NtGetNlsSectionPtr(10, 0, ...)`) to `lp_size` and returns `0`.
pub unsafe extern "win64" fn GetLinguistLangSize(lp_size: *mut i64) -> u32 {
    let _preserve = LastErrorGuard::save();
    if lp_size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !guest::writable(lp_size, size_of::<i64>()) {
        return err::ERROR_NOACCESS;
    }
    let mut view: *mut c_void = null_mut();
    let mut view_size: usize = 0;
    let status = NtGetNlsSectionPtr(NLS_SECTION_CASE, 0, null_mut(), &mut view, &mut view_size);
    if status != STATUS_SUCCESS {
        return status as u32;
    }
    if !view.is_null() {
        let _ = NtUnmapViewOfSection(CURRENT_PROCESS, view);
    }
    let size = view_size as i64;
    if let Err(code) = guest::write(lp_size, &size.to_le_bytes()) {
        return code;
    }
    err::ERROR_SUCCESS
}

/// Verified Windows XP / Server 2003 `kernel32.dll!OpenDataFile`
/// (Srv03 `#637` RVA `0x81fc`; XP `#622` RVA `0x2ad80`; `_OpenDataFile@8`).
///
/// Resolves `<SystemDirectory>\<file_name>` inside the guest VFS and opens it
/// read-only via `NtOpenFile` (`FILE_READ_DATA | SYNCHRONIZE`, `OBJ_CASE_INSENSITIVE`,
/// `FILE_SHARE_READ`, `FILE_SYNCHRONOUS_IO_NONALERT`). Preserves Win32 `LastError`.
pub unsafe extern "win64" fn OpenDataFile(
    file_handle: *mut HANDLE,
    file_name: LPCWSTR,
) -> NTSTATUS {
    let _preserve = LastErrorGuard::save();
    if file_handle.is_null() || file_name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::writable(file_handle, size_of::<HANDLE>()) {
        return STATUS_ACCESS_VIOLATION;
    }
    let name_units = match guest::wide(file_name, MAX_NT_FILENAME_UNITS) {
        Ok(u) => u,
        Err(err::ERROR_NOACCESS) => return STATUS_ACCESS_VIOLATION,
        Err(_) => return err::ERROR_FILE_NOT_FOUND as NTSTATUS,
    };
    if name_units.is_empty() {
        return STATUS_OBJECT_NAME_INVALID;
    }
    // Only a single guest System32 data file, never an NT path or stream.
    let Ok(name) = String::from_utf16(&name_units) else {
        return STATUS_OBJECT_NAME_INVALID;
    };
    if name.contains(['\\', '/', ':']) || name.ends_with(['.', ' '])
        || crate::path::device_name(&name).is_some()
    {
        return STATUS_OBJECT_NAME_INVALID;
    }

    let mut sys_buf = [0u16; MAX_NT_FILENAME_UNITS];
    let sys_len = sysinfo::GetSystemDirectoryW(sys_buf.as_mut_ptr(), MAX_NT_FILENAME_UNITS as u32)
        as usize;
    if sys_len == 0 || sys_len >= MAX_NT_FILENAME_UNITS {
        return err::ERROR_FILE_NOT_FOUND as NTSTATUS;
    }
    let needs_sep = sys_buf[sys_len - 1] != b'\\' as u16;
    let dos_len = match sys_len
        .checked_add(usize::from(needs_sep))
        .and_then(|n| n.checked_add(name_units.len()))
    {
        Some(n) if n < MAX_NT_FILENAME_UNITS => n,
        _ => return err::ERROR_FILE_NOT_FOUND as NTSTATUS,
    };

    // Build "\??\<SystemDirectory>\<file_name>\0" matching RtlDosPathNameToNtPathName_U.
    let mut nt_units = Vec::with_capacity(4 + dos_len + 1);
    nt_units.extend_from_slice(&[b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16]);
    nt_units.extend_from_slice(&sys_buf[..sys_len]);
    if needs_sep {
        nt_units.push(b'\\' as u16);
    }
    nt_units.extend_from_slice(&name_units);
    let byte_len = match nt_units.len().checked_mul(2) {
        Some(n) if n <= usize::from(u16::MAX) - 2 => n as u16,
        _ => return err::ERROR_FILE_NOT_FOUND as NTSTATUS,
    };
    nt_units.push(0);

    let us = UNICODE_STRING {
        len: byte_len,
        max: byte_len + 2,
        buf: nt_units.as_mut_ptr(),
    };
    let oa = ObjectAttributes64 {
        length: size_of::<ObjectAttributes64>() as u32,
        _pad0: 0,
        root_directory: null_mut(),
        object_name: &us,
        attributes: OBJ_CASE_INSENSITIVE,
        _pad1: 0,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };

    let mut opened: HANDLE = null_mut();
    let mut iosb = [0u8; 16];
    let status = NtOpenFile(
        &mut opened,
        FILE_READ_DATA | SYNCHRONIZE,
        (&oa as *const ObjectAttributes64).cast(),
        iosb.as_mut_ptr(),
        FILE_SHARE_READ,
        FILE_SYNCHRONOUS_IO_NONALERT,
    );
    if status < 0 {
        return status;
    }
    let iosb_status = i32::from_le_bytes([iosb[0], iosb[1], iosb[2], iosb[3]]);
    if iosb_status < 0 {
        if !opened.is_null() && opened != INVALID_HANDLE_VALUE {
            let _ = threads::CloseHandle(opened);
        }
        return iosb_status;
    }

    if guest::write(file_handle, &(opened as usize).to_le_bytes()).is_err() {
        if !opened.is_null() && opened != INVALID_HANDLE_VALUE {
            let _ = threads::CloseHandle(opened);
        }
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Verified Windows XP / Server 2003 `kernel32.dll!ValidateLCType`
/// (Srv03 `#891` RVA `0x7ac31`; XP `#871` RVA `0x7bab5`; `_ValidateLCType@16`).
///
/// Validates one of the 27 user-overridable `LCTYPE` values, writing its static
/// `Control Panel\International` UTF-16 registry value name to `*reg_value_name`
/// and the corresponding `NLS_USER_INFO` field pointer (`user_info + offset`) to
/// `*field_out`. Never modifies Win32 `LastError`.
pub unsafe extern "win64" fn ValidateLCType(
    user_info: *mut c_void,
    lc_type: u32,
    reg_value_name: *mut LPCWSTR,
    field_out: *mut LPWSTR,
) -> BOOL {
    let Some((reg_name, field_offset)) = lookup_lc_type(lc_type) else {
        return FALSE;
    };
    if reg_value_name.is_null()
        || field_out.is_null()
        || (reg_value_name as usize).abs_diff(field_out as usize) < size_of::<LPCWSTR>()
        || !guest::writable(reg_value_name, size_of::<LPCWSTR>())
        || !guest::writable(field_out, size_of::<LPWSTR>())
    {
        return FALSE;
    }
    let name_addr = reg_name.as_ptr() as usize;
    let Some(field_addr) = (user_info as usize).checked_add(field_offset) else {
        return FALSE;
    };
    if guest::write(reg_value_name, &name_addr.to_le_bytes()).is_err()
        || guest::write(field_out, &field_addr.to_le_bytes()).is_err()
    {
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::ntdll::STATUS_OBJECT_NAME_NOT_FOUND;
    use std::ptr::null;

    const PAGE_STRIDE: usize = 0x4000;
    const NLS_USER_INFO_SIZE: usize = 0x1870;

    fn read_wide_z(ptr: LPCWSTR) -> String {
        let mut units = Vec::new();
        let mut i = 0usize;
        loop {
            let u = unsafe { ptr.add(i).read_unaligned() };
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16(&units).unwrap()
    }

    struct TempDirGuard(std::path::PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("k32_lang94_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn get_linguist_lang_size_matches_case_section_and_validates_memory() {
        let sys_dir = TempDirGuard::new("ling_sys32");
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);

        unsafe {
            let _: unsafe extern "win64" fn(*mut i64) -> u32 = GetLinguistLangSize;

            // Built-in l_intl.nls case map size matches NtGetNlsSectionPtr(10, 0, ...).
            let mut view: *mut c_void = null_mut();
            let mut expected_len: usize = 0;
            assert_eq!(
                NtGetNlsSectionPtr(NLS_SECTION_CASE, 0, null_mut(), &mut view, &mut expected_len),
                STATUS_SUCCESS
            );
            assert!(!view.is_null() && expected_len > 0 && expected_len % 4096 == 0);
            assert_eq!(NtUnmapViewOfSection(CURRENT_PROCESS, view), STATUS_SUCCESS);

            let mut odd_buf = [0xA5u8; 10];
            let odd_out = odd_buf.as_mut_ptr().add(1).cast::<i64>();
            teb::set_last_error(0x9401);
            assert_eq!(GetLinguistLangSize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(teb::last_error(), 0x9401);
            assert_eq!(odd_buf[0], 0xA5);
            assert_eq!(odd_buf[9], 0xA5);
            assert_eq!(odd_out.read_unaligned(), expected_len as i64);

            // Guest-supplied C:\Windows\System32\l_intl.nls dynamically overrides mapped size.
            let custom_file = sys_dir.0.join("l_intl.nls");
            std::fs::write(&custom_file, vec![0x11u8; 9000]).unwrap();
            assert_eq!(GetLinguistLangSize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(odd_out.read_unaligned(), 12_288);
            std::fs::remove_file(&custom_file).unwrap();

            assert_eq!(GetLinguistLangSize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(odd_out.read_unaligned(), expected_len as i64);

            // Null, PAGE_READONLY, PAGE_NOACCESS, and RW->RO straddling rejection.
            assert_eq!(GetLinguistLangSize(null_mut()), err::ERROR_INVALID_PARAMETER);

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let ro_page = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old), TRUE);
            let straddle = ro_page.sub(4);
            straddle.cast::<u32>().write_unaligned(0xCAFE_BABE);
            assert_eq!(GetLinguistLangSize(ro_page.cast()), err::ERROR_NOACCESS);
            assert_eq!(GetLinguistLangSize(straddle.cast()), err::ERROR_NOACCESS);
            assert_eq!(straddle.cast::<u32>().read_unaligned(), 0xCAFE_BABE);

            assert_eq!(VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(GetLinguistLangSize(ro_page.cast()), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x9401);
        }
    }

    #[test]
    fn get_default_sortkey_size_tracks_sortkey_and_sortdefault_files() {
        let sys_dir = TempDirGuard::new("sort_sys32");
        let sort_dir = TempDirGuard::new("sort_glob");
        let _m1 = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);
        let _m2 = crate::path::tests::scoped_mount_for_test(
            r"C:\Windows\Globalization\Sorting",
            &sort_dir.0,
        );

        unsafe {
            let _: unsafe extern "win64" fn(*mut i64) -> u32 = GetDefaultSortkeySize;

            let mut odd_buf = [0x5Au8; 10];
            let odd_out = odd_buf.as_mut_ptr().add(1).cast::<i64>();
            odd_out.write_unaligned(0x1234_5678);

            // Without sortkey.nls or sortdefault.nls: returns 0 with *lpSize == 0.
            teb::set_last_error(0x9402);
            assert_eq!(GetDefaultSortkeySize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(teb::last_error(), 0x9402);
            assert_eq!(odd_out.read_unaligned(), 0);
            assert_eq!((odd_buf[0], odd_buf[9]), (0x5A, 0x5A));

            // With sortdefault.nls present: matches NtGetNlsSectionPtr(9, 0, ...) size.
            let sortdefault = sort_dir.0.join("sortdefault.nls");
            std::fs::write(&sortdefault, vec![0x22u8; 5000]).unwrap();
            assert_eq!(GetDefaultSortkeySize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(odd_out.read_unaligned(), 8192);

            // With XP/Server 2003 System32\sortkey.nls present: returns exact sortkey.nls size.
            let sortkey = sys_dir.0.join("sortkey.nls");
            std::fs::write(&sortkey, vec![0x33u8; 6144]).unwrap();
            assert_eq!(GetDefaultSortkeySize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(odd_out.read_unaligned(), 6144);

            std::fs::remove_file(&sortkey).unwrap();
            std::fs::remove_file(&sortdefault).unwrap();
            assert_eq!(GetDefaultSortkeySize(odd_out), err::ERROR_SUCCESS);
            assert_eq!(odd_out.read_unaligned(), 0);

            // Null and unwritable pointer checks.
            assert_eq!(GetDefaultSortkeySize(null_mut()), err::ERROR_INVALID_PARAMETER);
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READONLY,
            );
            assert!(!ro.is_null());
            assert_eq!(GetDefaultSortkeySize(ro.cast()), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x9402);
        }
    }

    #[test]
    fn open_data_file_opens_system32_files_readonly_and_guards_memory() {
        let sys_dir = TempDirGuard::new("open_sys32");
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);

        let payload = b"LANG94-NLS-PAYLOAD";
        let data_path = sys_dir.0.join("lang94_unit.nls");
        std::fs::write(&data_path, payload).unwrap();

        unsafe {
            let _: unsafe extern "win64" fn(*mut HANDLE, LPCWSTR) -> NTSTATUS = OpenDataFile;

            // Odd-aligned output HANDLE and odd-aligned UTF-16 filename.
            let name_w = to_wide_z("lang94_unit.nls");
            let mut odd_name = vec![0xAAu8; name_w.len() * 2 + 2];
            for (i, &u) in name_w.iter().enumerate() {
                odd_name[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut odd_h = [0xCCu8; 10];
            let h_ptr = odd_h.as_mut_ptr().add(1).cast::<HANDLE>();

            teb::set_last_error(0x9403);
            assert_eq!(
                OpenDataFile(h_ptr, odd_name.as_ptr().add(1).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x9403);
            assert_eq!((odd_h[0], odd_h[9]), (0xCC, 0xCC));
            assert_eq!((odd_name[0], *odd_name.last().unwrap()), (0xAA, 0xAA));

            let h = h_ptr.read_unaligned();
            assert!(!h.is_null() && h != INVALID_HANDLE_VALUE);

            let mut fsize = 0i64;
            assert_eq!(file::GetFileSizeEx(h, &mut fsize), TRUE);
            assert_eq!(fsize, payload.len() as i64);

            let mut read_buf = [0u8; 32];
            let mut nread = 0u32;
            assert_eq!(
                file::ReadFile(
                    h,
                    read_buf.as_mut_ptr().cast(),
                    read_buf.len() as u32,
                    &mut nread,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(&read_buf[..nread as usize], payload);

            // Opened FILE_READ_DATA | SYNCHRONIZE only: WriteFile must be denied.
            let mut written = 0u32;
            assert_eq!(
                file::WriteFile(h, b"X".as_ptr().cast(), 1, &mut written, null_mut()),
                FALSE
            );
            assert_eq!(threads::CloseHandle(h), TRUE);

            // Case-insensitive lookup (OBJ_CASE_INSENSITIVE).
            let upper_w = to_wide_z("LANG94_UNIT.NLS");
            let mut h2: HANDLE = null_mut();
            assert_eq!(OpenDataFile(&mut h2, upper_w.as_ptr()), STATUS_SUCCESS);
            assert!(!h2.is_null() && h2 != INVALID_HANDLE_VALUE);
            assert_eq!(threads::CloseHandle(h2), TRUE);

            // Negative paths preserve LastError and sentinel output.
            let sentinel = 0x1122_3344usize as HANDLE;
            let mut out_h = sentinel;
            teb::set_last_error(0x9404);
            let missing_w = to_wide_z("lang94_missing.nls");
            assert_eq!(
                OpenDataFile(&mut out_h, missing_w.as_ptr()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(out_h, sentinel);
            assert_eq!(teb::last_error(), 0x9404);

            let empty_w = [0u16];
            assert_eq!(OpenDataFile(&mut out_h, empty_w.as_ptr()), STATUS_OBJECT_NAME_INVALID);
            assert_eq!(OpenDataFile(null_mut(), name_w.as_ptr()), STATUS_INVALID_PARAMETER);
            assert_eq!(OpenDataFile(&mut out_h, null()), STATUS_INVALID_PARAMETER);

            // Oversize filename (> 512 WCHARs) returns ERROR_FILE_NOT_FOUND (2).
            let mut long_w = vec![b'a' as u16; MAX_NT_FILENAME_UNITS + 4];
            long_w.push(0);
            assert_eq!(
                OpenDataFile(&mut out_h, long_w.as_ptr()),
                err::ERROR_FILE_NOT_FOUND as NTSTATUS
            );

            // Protected memory checks (RO / NOACCESS / straddling).
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let guard_page = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                TRUE
            );
            let straddle = guard_page.sub(4);
            straddle.cast::<u32>().write_unaligned(0xDEAD_BEEF);
            assert_eq!(OpenDataFile(guard_page.cast(), name_w.as_ptr()), STATUS_ACCESS_VIOLATION);
            assert_eq!(OpenDataFile(straddle.cast(), name_w.as_ptr()), STATUS_ACCESS_VIOLATION);
            assert_eq!(straddle.cast::<u32>().read_unaligned(), 0xDEAD_BEEF);

            assert_eq!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            assert_eq!(OpenDataFile(guard_page.cast(), name_w.as_ptr()), STATUS_ACCESS_VIOLATION);
            assert_eq!(OpenDataFile(&mut out_h, guard_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x9404);
        }
    }

    #[test]
    fn validate_lc_type_maps_all_27_entries_and_guards_outputs() {
        const ALL_27: &[(u32, &str, usize)] = &[
            (0x000c, "sList", 0x01e0),
            (0x000d, "iMeasure", 0x0280),
            (0x000e, "sDecimal", 0x03c0),
            (0x000f, "sThousand", 0x0460),
            (0x0010, "sGrouping", 0x0500),
            (0x0011, "iDigits", 0x05a0),
            (0x0012, "iLZero", 0x0640),
            (0x0013, "sNativeDigits", 0x0780),
            (0x0014, "sCurrency", 0x08c0),
            (0x0016, "sMonDecimalSep", 0x0960),
            (0x0017, "sMonThousandSep", 0x0a00),
            (0x0018, "sMonGrouping", 0x0aa0),
            (0x0019, "iCurrDigits", 0x0b40),
            (0x001b, "iCurrency", 0x0be0),
            (0x001c, "iNegCurr", 0x0c80),
            (0x0020, "sLongDate", 0x1540),
            (0x0028, "s1159", 0x1180),
            (0x0029, "s2359", 0x1220),
            (0x0050, "sPositiveSign", 0x0d20),
            (0x0051, "sNegativeSign", 0x0dc0),
            (0x1006, "sYearMonth", 0x14a0),
            (0x1009, "iCalendarType", 0x15e0),
            (0x100a, "iPaperSize", 0x0320),
            (0x100c, "iFirstDayOfWeek", 0x1680),
            (0x100d, "iFirstWeekOfYear", 0x1720),
            (0x1010, "iNegNumber", 0x06e0),
            (0x1014, "NumShape", 0x0820),
        ];

        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, u32, *mut LPCWSTR, *mut LPWSTR) -> BOOL =
                ValidateLCType;

            // Odd-aligned NLS_USER_INFO buffer + odd-aligned output pointer slots.
            let mut user_raw = vec![0u8; NLS_USER_INFO_SIZE + 2];
            let user_ptr = user_raw.as_mut_ptr().add(1).cast::<c_void>();
            let mut name_raw = [0x33u8; 10];
            let mut field_raw = [0x44u8; 10];
            let name_slot = name_raw.as_mut_ptr().add(1).cast::<LPCWSTR>();
            let field_slot = field_raw.as_mut_ptr().add(1).cast::<LPWSTR>();

            teb::set_last_error(0x9405);
            for &(lc_type, expected_name, expected_off) in ALL_27 {
                assert_eq!(
                    ValidateLCType(user_ptr, lc_type, name_slot, field_slot),
                    TRUE,
                    "LCTYPE {lc_type:#x}"
                );
                assert_eq!((name_raw[0], name_raw[9]), (0x33, 0x33));
                assert_eq!((field_raw[0], field_raw[9]), (0x44, 0x44));
                let got_name_ptr = name_slot.read_unaligned();
                let got_field_ptr = field_slot.read_unaligned();
                assert!(!got_name_ptr.is_null());
                assert_eq!(read_wide_z(got_name_ptr), expected_name);
                assert_eq!(
                    got_field_ptr as usize,
                    (user_ptr as usize).wrapping_add(expected_off)
                );

                // Pointer identity is stable across repeated calls.
                let mut name_again: LPCWSTR = null();
                let mut field_again: LPWSTR = null_mut();
                assert_eq!(
                    ValidateLCType(user_ptr, lc_type, &mut name_again, &mut field_again),
                    TRUE
                );
                assert_eq!(name_again, got_name_ptr);
                assert_eq!(field_again, got_field_ptr);
            }
            assert_eq!(teb::last_error(), 0x9405);

            // Unsupported LCTYPEs return FALSE without touching outputs or LastError.
            let sentinel_name = 0x1111usize as LPCWSTR;
            let sentinel_field = 0x2222usize as LPWSTR;
            for invalid in [
                0x0000u32, 0x0001, 0x000b, 0x0015, 0x001a, 0x001d, 0x001f, 0x0021, 0x0027,
                0x002a, 0x004f, 0x0052, 0x1005, 0x1007, 0x1008, 0x100b, 0x100e, 0x100f, 0x1011,
                0x1013, 0x1015, 0x8000_000c, u32::MAX,
            ] {
                let mut n = sentinel_name;
                let mut f = sentinel_field;
                assert_eq!(ValidateLCType(user_ptr, invalid, &mut n, &mut f), FALSE);
                assert_eq!((n, f), (sentinel_name, sentinel_field));
                assert_eq!(ValidateLCType(user_ptr, invalid, null_mut(), null_mut()), FALSE);
            }

            // Null or read-only/unmapped output pointers fail atomically with no partial write.
            let mut n = sentinel_name;
            let mut f = sentinel_field;
            assert_eq!(ValidateLCType(user_ptr, 0x000c, null_mut(), &mut f), FALSE);
            assert_eq!(f, sentinel_field);
            assert_eq!(ValidateLCType(user_ptr, 0x000c, &mut n, null_mut()), FALSE);
            assert_eq!(n, sentinel_name);

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let ro_page = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(ValidateLCType(user_ptr, 0x000c, ro_page.cast(), &mut f), FALSE);
            assert_eq!(f, sentinel_field);
            assert_eq!(ValidateLCType(user_ptr, 0x000c, &mut n, ro_page.cast()), FALSE);
            assert_eq!(n, sentinel_name);
            assert_eq!(
                ValidateLCType(user_ptr, 0x000c, ro_page.sub(4).cast(), &mut f),
                FALSE
            );
            assert_eq!(f, sentinel_field);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x9405);
        }
    }

    #[test]
    fn lang94_exports_are_bound_in_kernel32() {
        for name in [
            "GetDefaultSortkeySize",
            "GetLinguistLangSize",
            "OpenDataFile",
            "ValidateLCType",
        ] {
            let ptr = crate::lookup("kernel32.dll", name).expect(name);
            assert!(
                !crate::is_wine_stub(ptr),
                "kernel32.dll!{name} must not be a wine stub"
            );
        }
    }
}
