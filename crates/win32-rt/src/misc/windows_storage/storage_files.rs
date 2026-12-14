//! Verified `windows.storage.dll` file-operation, directory, known-folder,
//! MS-URI, and volume-rebasing exports:
//! - `STORAGE_SHCreateDirectoryExWWorker` (Win11 `#560`, shared RVA with `SHCreateDirectoryExW` `#409`)
//! - `STORAGE_SHFileOperation` (Win11 `#565`, tail-calls `SHFileOperationWithAdditionalFlags(op, 0, 0)`)
//! - `SHFileOperationWithAdditionalFlags` (Win11 `#437`)
//! - `SHGetKnownFolderIDList_Internal` (Win11 `#466`)
//! - `STORAGE_PathIsEqualOrSubFolderOfKnownFolders` (Win11 `#554` -> `#348`)
//! - `STORAGE_SHGetPathFromMsUri` (Win11 `#569`)
//! - `STORAGE_SHValidateMSUri` (Win11 `#573`)
//! - `RebaseOnDriveLetter` (Win11 `#373`)
//! - `RebaseOnVolumeID` (Win11 `#374`)
//!
//! ABI and semantics verified read-only via `llvm-objdump -p/-d` against the
//! retail Windows x64 `windows.storage.dll` reference and Microsoft public PDB
//! RVA map, backed exclusively by existing guest providers (`shell32`,
//! `kernel32`, `combase`, `ole32`, `shlwapi`, `crate::path`).

use crate::com::{
    com_call_release, com_call_slot, write_null_out, Guid, IID_IShellItem,
    IID_IUriRuntimeClassFactory,
};
use crate::kernel32::file::{GetVolumeNameForVolumeMountPointW, GetVolumePathNamesForVolumeNameW};
use crate::kernel32::process::{GetLastError, GetPackagePathByFullName, SetLastError};
use crate::misc::combase::{
    hstring_to_rust, rust_to_hstring, RoGetActivationFactory, WindowsDeleteString,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32;
use crate::misc::shlwapi::{PathIsValidCharW, UrlUnescapeW};
use crate::strings::{to_wide_z, wlower};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;

const MAX_PATH_CHARS: usize = 260;
const MAX_WIDE_INPUT: usize = 32768;

const ERROR_BAD_PATHNAME: u32 = 161;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;

const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_ERROR_BAD_PATHNAME: HRESULT = 0x8007_00A1u32 as i32;
const HRESULT_ERROR_FILENAME_EXCED_RANGE: HRESULT = 0x8007_00CEu32 as i32;

const FO_MOVE: u32 = 1;
const FO_DELETE: u32 = 3;
const FO_RENAME: u32 = 4;

const FOF_SILENT: u32 = 0x0004;
const FOF_ALLOWUNDO: u32 = 0x0040;
const FOF_NOERRORUI: u32 = 0x0400;
const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
const DE_OPCANCELLED: i32 = 0x75;

const KF_FLAG_DONT_VERIFY: u32 = 0x0000_4000;

const URL_UNESCAPE_INPLACE: u32 = 0x0010_0000;
const PIVC_MS_URI_MASK: u32 = 0x01FC;

const SIGDN_FILESYSPATH: u64 = 0x8005_8000;

const SECURITY_ATTRIBUTES_SIZE: usize = 24;

/// `CLSID_MyComputer` (`{20D04FE0-3AEA-1069-A2D8-08002B30309D}`).
const CLSID_MY_COMPUTER_BYTES: [u8; 16] = [
    0xE0, 0x4F, 0xD0, 0x20, 0xEA, 0x3A, 0x69, 0x10, 0xA2, 0xD8, 0x08, 0x00, 0x2B, 0x30, 0x30, 0x9D,
];
const PT_GUID: u8 = 0x1F;
const PT_DRIVE_VOLUME_GUID: u8 = 0x21;
const PT_DRIVE1: u8 = 0x2F;
const PT_FOLDER: u8 = 0x31;
const PT_VALUE: u8 = 0x32;
const PIDL_BEEF0004: u32 = 0xBEEF_0004;
const FILE_ATTRIBUTE_DIRECTORY: u16 = 0x0010;
const FILE_ATTRIBUTE_ARCHIVE: u16 = 0x0020;

/// Win64 `SHFILEOPSTRUCTW` (exact layout verified at `windows.storage.dll` `0x180111d60`).
#[repr(C)]
struct ShFileOpStructW {
    hwnd: HWND,
    w_func: u32,
    p_from: LPCWSTR,
    p_to: LPCWSTR,
    f_flags: u16,
    f_any_operations_aborted: BOOL,
    h_name_mappings: *mut c_void,
    lpsz_progress_title: LPCWSTR,
}

const _: () = assert!(std::mem::size_of::<ShFileOpStructW>() == 56);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, hwnd) == 0x00);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, w_func) == 0x08);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, p_from) == 0x10);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, p_to) == 0x18);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, f_flags) == 0x20);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, f_any_operations_aborted) == 0x24);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, h_name_mappings) == 0x28);
const _: () = assert!(std::mem::offset_of!(ShFileOpStructW, lpsz_progress_title) == 0x30);

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
unsafe fn hresult_from_last_error() -> HRESULT {
    let code = GetLastError();
    if code == 0 {
        E_FAIL
    } else {
        hresult_from_win32(code)
    }
}

#[inline]
unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let base = ptr.cast::<*const usize>();
    if !shell32::accessible(base, 1, false) {
        return false;
    }
    let vtbl = base.read_unaligned();
    !vtbl.is_null() && shell32::accessible(vtbl, slots, false)
}

unsafe fn alloc_cotask_wide_units(units: &[u16]) -> LPWSTR {
    let Some(bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return null_mut();
    };
    let mem = CoTaskMemAlloc(bytes) as LPWSTR;
    if mem.is_null() {
        return null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        mem.add(i).write_unaligned(u);
    }
    mem.add(units.len()).write_unaligned(0);
    mem
}

unsafe fn alloc_cotask_bytes(data: &[u8]) -> *mut u8 {
    let mem = CoTaskMemAlloc(data.len()) as *mut u8;
    if mem.is_null() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
    mem
}

fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Strip a Windows path to its root prefix (`X:\`, `\\?\Volume{...}\`, or `\\?\X:\`).
fn strip_to_root(path: &str) -> Option<(&str, &str)> {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if is_drive_rooted(rest) {
            return Some((&path[..7], &path[7..]));
        }
        if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case("Volume{") {
            let end_brace = rest.find('}')?;
            let after_brace = end_brace + 1;
            let root_end = if rest.as_bytes().get(after_brace) == Some(&b'\\') {
                4 + after_brace + 1
            } else {
                return None;
            };
            return Some((&path[..root_end], &path[root_end..]));
        }
        return None;
    }
    if is_drive_rooted(path) {
        return Some((&path[..3], &path[3..]));
    }
    None
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    u32::from_str_radix(s, 16).ok()
}

fn parse_hex_u16(s: &str) -> Option<u16> {
    u16::from_str_radix(s, 16).ok()
}

fn parse_hex_u8(s: &str) -> Option<u8> {
    u8::from_str_radix(s, 16).ok()
}

/// Parse `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` inside `\\?\Volume{...}\`.
fn parse_volume_guid(vol_root: &str) -> Option<Guid> {
    let body = vol_root.strip_prefix(r"\\?\")?;
    if body.len() < 45 || !body[..7].eq_ignore_ascii_case("Volume{") {
        return None;
    }
    let inner = &body[7..43];
    if body.as_bytes().get(43) != Some(&b'}') {
        return None;
    }
    let b = inner.as_bytes();
    if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let d1 = parse_hex_u32(&inner[0..8])?;
    let d2 = parse_hex_u16(&inner[9..13])?;
    let d3 = parse_hex_u16(&inner[14..18])?;
    let d4 = [
        parse_hex_u8(&inner[19..21])?,
        parse_hex_u8(&inner[21..23])?,
        parse_hex_u8(&inner[24..26])?,
        parse_hex_u8(&inner[26..28])?,
        parse_hex_u8(&inner[28..30])?,
        parse_hex_u8(&inner[30..32])?,
        parse_hex_u8(&inner[32..34])?,
        parse_hex_u8(&inner[34..36])?,
    ];
    Some(Guid::new(d1, d2, d3, d4))
}

// ---------------------------------------------------------------------------
// 1. STORAGE_SHCreateDirectoryExWWorker
// ---------------------------------------------------------------------------

/// `STORAGE_SHCreateDirectoryExWWorker` (Win11 `#560`, shared RVA `0x346d80`
/// with `SHCreateDirectoryExW` `#409` / `SHCreateDirectoryExWStub` `#410`).
pub unsafe extern "win64" fn STORAGE_SHCreateDirectoryExWWorker(
    hwnd: HWND,
    psz_path: LPCWSTR,
    psa: *const c_void,
) -> i32 {
    if psz_path.is_null() {
        SetLastError(err::ERROR_INVALID_PARAMETER);
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    if !psa.is_null() && !shell32::accessible(psa.cast::<u8>(), SECURITY_ATTRIBUTES_SIZE, false) {
        SetLastError(err::ERROR_NOACCESS);
        return err::ERROR_NOACCESS as i32;
    }
    let units = match shell32::checked_units(psz_path, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(code) => {
            SetLastError(code);
            return code as i32;
        }
    };
    if units.is_empty() {
        SetLastError(ERROR_BAD_PATHNAME);
        return ERROR_BAD_PATHNAME as i32;
    }
    if units.len() >= MAX_WIDE_INPUT {
        SetLastError(ERROR_FILENAME_EXCED_RANGE);
        return ERROR_FILENAME_EXCED_RANGE as i32;
    }
    let path_str = String::from_utf16_lossy(&units);
    let check_part = if let Some(rest) = path_str.strip_prefix(r"\\?\") {
        if !is_drive_rooted(rest) {
            SetLastError(ERROR_BAD_PATHNAME);
            return ERROR_BAD_PATHNAME as i32;
        }
        &rest[2..]
    } else if is_drive_rooted(&path_str) {
        &path_str[2..]
    } else {
        // SHCreateDirectoryExW requires a fully qualified path.
        SetLastError(ERROR_BAD_PATHNAME);
        return ERROR_BAD_PATHNAME as i32;
    };
    for ch in check_part.chars() {
        if (ch as u32) < 0x20 || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*' | ':') {
            SetLastError(err::ERROR_INVALID_NAME);
            return err::ERROR_INVALID_NAME as i32;
        }
    }
    if let Some(host) = crate::path::to_host(&path_str) {
        if crate::path::is_protected_host_write(&host) {
            SetLastError(err::ERROR_ACCESS_DENIED);
            return err::ERROR_ACCESS_DENIED as i32;
        }
    }
    let wide_z = to_wide_z(&path_str);
    let res = shell32::SHCreateDirectoryExW(hwnd, wide_z.as_ptr(), psa.cast_mut());
    if res != 0 {
        SetLastError(res as u32);
    }
    res
}

// ---------------------------------------------------------------------------
// 2 & 3. STORAGE_SHFileOperation & SHFileOperationWithAdditionalFlags
// ---------------------------------------------------------------------------

/// `STORAGE_SHFileOperation` (Win11 `#565`, RVA `0x3348b0`): tail-calls
/// `SHFileOperationWithAdditionalFlags(lp_file_op, 0, 0)`.
pub unsafe extern "win64" fn STORAGE_SHFileOperation(lp_file_op: *mut u8) -> i32 {
    SHFileOperationWithAdditionalFlags(lp_file_op, 0, 0)
}

/// `SHFileOperationWithAdditionalFlags` (Win11 `#437`, RVA `0x111d60`).
///
/// Verified ABI: `(LPSHFILEOPSTRUCTW lpFileOp, DWORD dwAdditionalFlags, DWORD dwOperationFlags2) -> int`.
/// Combines `lpFileOp->fFlags | dwAdditionalFlags` without mutating the guest's
/// `fFlags` field, enforces `FOF_NOERRORUI` when `hwnd == NULL && FOF_SILENT`,
/// aborts recycle-bin deletes cleanly, and validates guest writability before
/// and after notification callbacks.
pub unsafe extern "win64" fn SHFileOperationWithAdditionalFlags(
    lp_file_op: *mut u8,
    additional_flags: u32,
    operation_flags2: u32,
) -> i32 {
    if lp_file_op.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    if !shell32::accessible(lp_file_op, std::mem::size_of::<ShFileOpStructW>(), true) {
        return err::ERROR_NOACCESS as i32;
    }

    let op_ptr = lp_file_op.cast::<ShFileOpStructW>();
    let guest_op = op_ptr.read_unaligned();

    // Retail 0x180111d96: reject NULL pFrom before zeroing output fields.
    if guest_op.p_from.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }

    // Retail 0x180111da5..0x180111da8: always zero fAnyOperationsAborted and hNameMappings.
    std::ptr::addr_of_mut!((*op_ptr).f_any_operations_aborted).write_unaligned(FALSE);
    std::ptr::addr_of_mut!((*op_ptr).h_name_mappings).write_unaligned(null_mut());

    // Retail 0x180111da0..0x180111daf: wFunc must be in FO_MOVE..=FO_RENAME (1..=4).
    if guest_op.w_func < FO_MOVE || guest_op.w_func > FO_RENAME {
        return err::ERROR_INVALID_PARAMETER as i32;
    }

    if operation_flags2 != 0 || additional_flags & !(0xffff | FOFX_RECYCLEONDELETE) != 0 {
        return err::ERROR_NOT_SUPPORTED as i32;
    }
    let mut combined_flags = (guest_op.f_flags as u32) | additional_flags;
    // Retail 0x180111dd9..0x180111de4: headless FOF_SILENT implies FOF_NOERRORUI.
    if guest_op.hwnd.is_null() && (combined_flags & FOF_SILENT) != 0 {
        combined_flags |= FOF_NOERRORUI;
    }

    // Retail FOFX_RECYCLEONDELETE (0x00080000) / FOF_ALLOWUNDO (0x0040) on FO_DELETE:
    // no guest Recycle Bin exists; abort before modifying any files.
    if guest_op.w_func == FO_DELETE
        && (combined_flags & (FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)) != 0
    {
        std::ptr::addr_of_mut!((*op_ptr).f_any_operations_aborted).write_unaligned(TRUE);
        return DE_OPCANCELLED;
    }

    // Execute through a stack copy so combined low-16-bit flags take effect without
    // mutating the guest's `fFlags` field.
    let mut local_op = ShFileOpStructW {
        hwnd: guest_op.hwnd,
        w_func: guest_op.w_func,
        p_from: guest_op.p_from,
        p_to: guest_op.p_to,
        f_flags: (combined_flags & 0xFFFF) as u16,
        f_any_operations_aborted: FALSE,
        h_name_mappings: null_mut(),
        lpsz_progress_title: guest_op.lpsz_progress_title,
    };

    let result = shell32::SHFileOperationW((&mut local_op as *mut ShFileOpStructW).cast::<u8>());

    // Re-validate guest struct writability after synchronous SHChangeNotify callbacks.
    if !shell32::accessible(lp_file_op, std::mem::size_of::<ShFileOpStructW>(), true) {
        if !local_op.h_name_mappings.is_null() {
            shell32::SHFreeNameMappings(local_op.h_name_mappings);
        }
        return err::ERROR_NOACCESS as i32;
    }
    std::ptr::addr_of_mut!((*op_ptr).f_any_operations_aborted)
        .write_unaligned(local_op.f_any_operations_aborted);
    std::ptr::addr_of_mut!((*op_ptr).h_name_mappings).write_unaligned(local_op.h_name_mappings);
    result
}

// ---------------------------------------------------------------------------
// 4. SHGetKnownFolderIDList_Internal
// ---------------------------------------------------------------------------

/// `SHGetKnownFolderIDList_Internal` (Win11 `#466`, RVA `0x141b0`).
///
/// `SHGetKnownFolderIDList` (`0x15820`) rejects `dwFlags & 0xFF000000 != 0` with
/// `E_INVALIDARG` and tail-jumps directly here. The internal entry accepts
/// high-byte internal `KF_FLAG_*` bits while enforcing the same output/GUID
/// validation.
pub unsafe extern "win64" fn SHGetKnownFolderIDList_Internal(
    rfid: *const Guid,
    dw_flags: u32,
    h_token: HANDLE,
    ppidl: *mut *mut u8,
) -> HRESULT {
    // Retail 0x1800141ea -> 0x1800143a7: NULL ppidl returns E_INVALIDARG.
    if ppidl.is_null() {
        return E_INVALIDARG;
    }
    if !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppidl);
    if rfid.is_null() || !shell32::accessible(rfid, 1, false) {
        return E_INVALIDARG;
    }

    let mut out_pidl: *mut u8 = null_mut();
    let hr = shell32::SHGetKnownFolderIDList(rfid.cast::<u8>(), dw_flags, h_token, &mut out_pidl);
    if hr < 0 {
        if !out_pidl.is_null() {
            shell32::ILFree(out_pidl);
        }
        return hr;
    }
    // Re-check writability in case KF_FLAG_CREATE fired guest notifications.
    if !shell32::accessible(ppidl, 1, true) {
        shell32::ILFree(out_pidl);
        return E_POINTER;
    }
    ppidl.write_unaligned(out_pidl);
    S_OK
}

// ---------------------------------------------------------------------------
// 5. STORAGE_PathIsEqualOrSubFolderOfKnownFolders
// ---------------------------------------------------------------------------

/// Match `PathIsEqualOrSubFolder` (`0x1800484c0`): strip at most one trailing
/// backslash from each path, then check ordinal case-insensitive equality or
/// backslash-delimited descendant relationship.
fn path_is_equal_or_subfolder_units(root: &[u16], candidate: &[u16]) -> bool {
    let mut rlen = root.len();
    if rlen > 0 && root[rlen - 1] == b'\\' as u16 {
        rlen -= 1;
    }
    let mut clen = candidate.len();
    if clen > 0 && candidate[clen - 1] == b'\\' as u16 {
        clen -= 1;
    }
    if rlen == 0 || rlen > clen {
        return false;
    }
    if rlen < clen && candidate[rlen] != b'\\' as u16 {
        return false;
    }
    for i in 0..rlen {
        if wlower(root[i]) != wlower(candidate[i]) {
            return false;
        }
    }
    true
}

/// `STORAGE_PathIsEqualOrSubFolderOfKnownFolders` (Win11 `#554`, RVA `0x51ea90`
/// -> `PathIsEqualOrSubFolderOfKnownFolders` `#348`, RVA `0x477c0`).
///
/// Verified ABI: `(LPCWSTR pszPath, HANDLE hToken, const KNOWNFOLDERID *const *rgFolders, UINT cFolders) -> BOOL`.
pub unsafe extern "win64" fn STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
    psz_path: LPCWSTR,
    h_token: HANDLE,
    rg_folders: *const *const Guid,
    c_folders: u32,
) -> BOOL {
    if psz_path.is_null() || rg_folders.is_null() || c_folders == 0 {
        return FALSE;
    }
    let Ok(candidate) = shell32::checked_units(psz_path, MAX_WIDE_INPUT) else {
        return FALSE;
    };
    if candidate.is_empty() {
        return FALSE;
    }

    for i in 0..(c_folders as usize) {
        let slot = rg_folders.wrapping_add(i);
        if !shell32::accessible(slot, 1, false) {
            return FALSE;
        }
        let kf_ptr = slot.read_unaligned();
        if kf_ptr.is_null() || !shell32::accessible(kf_ptr, 1, false) {
            continue;
        }

        let mut folder_raw: LPWSTR = null_mut();
        let hr = shell32::SHGetKnownFolderPath(
            kf_ptr.cast::<u8>(),
            KF_FLAG_DONT_VERIFY,
            h_token,
            &mut folder_raw,
        );
        if hr < 0 || folder_raw.is_null() {
            if !folder_raw.is_null() {
                CoTaskMemFree(folder_raw.cast());
            }
            continue;
        }
        let folder_units = shell32::checked_units(folder_raw, MAX_WIDE_INPUT).ok();
        CoTaskMemFree(folder_raw.cast());

        // Retail 0x180047832: copies resolved known-folder path into a MAX_PATH (260) buffer
        // and skips entries that fail with HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER).
        let Some(root_units) = folder_units.filter(|u| u.len() < MAX_PATH_CHARS) else {
            continue;
        };
        if path_is_equal_or_subfolder_units(&root_units, &candidate) {
            return TRUE;
        }
    }
    FALSE
}

// ---------------------------------------------------------------------------
// 6 & 7. STORAGE_SHValidateMSUri & STORAGE_SHGetPathFromMsUri
// ---------------------------------------------------------------------------

struct ParsedWinRtUri {
    scheme: String,
    host: String,
    path_units: Vec<u16>,
}

/// Parse a URI string via the guest's `Windows.Foundation.Uri` activation factory.
unsafe fn parse_via_winrt_uri(uri_units: &[u16]) -> Result<ParsedWinRtUri, HRESULT> {
    if uri_units.is_empty() {
        return Err(E_INVALIDARG);
    }
    let class_h = rust_to_hstring("Windows.Foundation.Uri")?;
    let mut factory: *mut c_void = null_mut();
    let iid_bytes = IID_IUriRuntimeClassFactory.to_bytes();
    let hr = RoGetActivationFactory(class_h, iid_bytes.as_ptr(), &mut factory);
    WindowsDeleteString(class_h);
    if hr < 0 || factory.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }

    let uri_str = String::from_utf16_lossy(uri_units);
    let uri_h = match rust_to_hstring(&uri_str) {
        Ok(h) => h,
        Err(e) => {
            com_call_release(factory);
            return Err(e);
        }
    };

    // IUriRuntimeClassFactory::CreateUri is vtable slot 6 (+0x30).
    let mut uri_obj: *mut c_void = null_mut();
    let hr = com_call_slot(factory, 6, uri_h as u64, &mut uri_obj as *mut _ as u64, 0);
    WindowsDeleteString(uri_h);
    com_call_release(factory);
    if hr < 0 || uri_obj.is_null() {
        return Err(if hr < 0 { hr } else { E_INVALIDARG });
    }

    // IUriRuntimeClass: get_Host (slot 11 / +0x58), get_Path (slot 13 / +0x68),
    // get_SchemeName (slot 17 / +0x88).
    let mut scheme_h: usize = 0;
    let mut host_h: usize = 0;
    let mut path_h: usize = 0;
    let hr_s = com_call_slot(uri_obj, 17, &mut scheme_h as *mut _ as u64, 0, 0);
    let hr_h = if hr_s >= 0 {
        com_call_slot(uri_obj, 11, &mut host_h as *mut _ as u64, 0, 0)
    } else {
        hr_s
    };
    let hr_p = if hr_h >= 0 {
        com_call_slot(uri_obj, 13, &mut path_h as *mut _ as u64, 0, 0)
    } else {
        hr_h
    };
    com_call_release(uri_obj);

    if hr_p < 0 {
        if scheme_h != 0 {
            WindowsDeleteString(scheme_h);
        }
        if host_h != 0 {
            WindowsDeleteString(host_h);
        }
        if path_h != 0 {
            WindowsDeleteString(path_h);
        }
        return Err(hr_p);
    }

    let scheme = hstring_to_rust(scheme_h);
    let host = hstring_to_rust(host_h);
    let path_str = hstring_to_rust(path_h);
    WindowsDeleteString(scheme_h);
    WindowsDeleteString(host_h);
    WindowsDeleteString(path_h);

    Ok(ParsedWinRtUri {
        scheme,
        host,
        path_units: path_str.encode_utf16().collect(),
    })
}

/// Canonicalize a backslash-separated MS-URI path matching `PathAllocCanonicalize`
/// (`PATHCCH_ALLOW_LONG_PATHS`) as checked at `windows.storage.dll` `0x180060594`.
fn canonicalize_ms_uri_backslash_path(units: &[u16]) -> Vec<u16> {
    let leading_slash = units.first() == Some(&(b'\\' as u16));
    let mut segments: Vec<&[u16]> = Vec::new();
    let mut i = if leading_slash { 1 } else { 0 };
    let mut trailing_slash = false;

    while i <= units.len() {
        let start = i;
        while i < units.len() && units[i] != b'\\' as u16 {
            i += 1;
        }
        let seg = &units[start..i];
        let at_end = i == units.len();
        if seg.is_empty() {
            if at_end && units.len() > 1 {
                trailing_slash = true;
            } else if !at_end {
                segments.push(seg);
            }
        } else if seg == [b'.' as u16] {
            // Skip "."
        } else if seg == [b'.' as u16, b'.' as u16] {
            segments.pop();
        } else {
            // Windows PathCchCanonicalizeEx strips trailing dots from non-dot segments.
            let trimmed = match seg.iter().rposition(|&c| c != b'.' as u16) {
                Some(last) => &seg[..=last],
                None => &[],
            };
            if !trimmed.is_empty() {
                segments.push(trimmed);
            }
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(units.len() + 1);
    if leading_slash {
        out.push(b'\\' as u16);
    }
    for (idx, seg) in segments.iter().enumerate() {
        if idx > 0 {
            out.push(b'\\' as u16);
        }
        out.extend_from_slice(seg);
    }
    if trailing_slash && out.last() != Some(&(b'\\' as u16)) {
        out.push(b'\\' as u16);
    }
    out
}

/// Validate the path component of an `ms-appx` / `ms-appdata` URI matching
/// `windows.storage.dll` `0x180060338(path, 3)`.
unsafe fn validate_ms_uri_path(path_units: &[u16]) -> Result<Vec<u16>, HRESULT> {
    if path_units.is_empty() || path_units.contains(&0) {
        return Err(E_INVALIDARG);
    }
    if path_units.len() >= MAX_PATH_CHARS {
        return Err(HRESULT_ERROR_FILENAME_EXCED_RANGE);
    }
    let mut normalized = Vec::with_capacity(path_units.len());
    for &ch in path_units {
        if ch == b'/' as u16 {
            normalized.push(b'\\' as u16);
        } else {
            if PathIsValidCharW(ch, PIVC_MS_URI_MASK) == FALSE {
                return Err(HRESULT_ERROR_BAD_PATHNAME);
            }
            normalized.push(ch);
        }
    }
    let canon = canonicalize_ms_uri_backslash_path(&normalized);
    if canon.len() != normalized.len()
        || !canon
            .iter()
            .zip(normalized.iter())
            .all(|(&a, &b)| wlower(a) == wlower(b))
    {
        return Err(E_INVALIDARG);
    }
    Ok(normalized)
}

/// `STORAGE_SHValidateMSUri` (Win11 `#573`, RVA `0x51ebf0` -> `0x3de06c` -> `0x2ecf8c(uri, NULL, 2)`).
///
/// Verified ABI: `(LPCWSTR pszUri) -> HRESULT`.
pub unsafe extern "win64" fn STORAGE_SHValidateMSUri(psz_uri: LPCWSTR) -> HRESULT {
    if psz_uri.is_null() {
        return E_INVALIDARG;
    }
    let uri_units = match shell32::checked_units(psz_uri, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        Err(_) => return E_INVALIDARG,
    };
    let parsed = match parse_via_winrt_uri(&uri_units) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if parsed.scheme != "ms-appx" && parsed.scheme != "ms-appdata" {
        return E_INVALIDARG;
    }
    validate_ms_uri_path(&parsed.path_units)
        .map(|_| S_OK)
        .unwrap_or_else(|hr| hr)
}

/// Convert a `file://` URI into a local or UNC Windows filesystem path matching
/// `AppUriResolver` (`0x18053af7c` -> `0x18015ce28`).
unsafe fn file_uri_to_windows_path(parsed: &ParsedWinRtUri) -> Result<Vec<u16>, HRESULT> {
    if parsed.path_units.first() != Some(&(b'/' as u16)) {
        return Err(E_INVALIDARG);
    }
    // Strip leading '/' and unescape in place via UrlUnescapeW(URL_UNESCAPE_INPLACE).
    let mut buf: Vec<u16> = parsed.path_units[1..].to_vec();
    buf.push(0);
    if buf.len() > 1 {
        let hr = UrlUnescapeW(
            buf.as_mut_ptr(),
            null_mut(),
            null_mut(),
            URL_UNESCAPE_INPLACE,
        );
        if hr < 0 {
            return Err(hr);
        }
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    for ch in &mut buf {
        if *ch == b'/' as u16 {
            *ch = b'\\' as u16;
        }
    }

    let is_local_host = parsed.host.is_empty() || parsed.host.eq_ignore_ascii_case("localhost");
    if is_local_host {
        if buf.is_empty() {
            return Err(E_INVALIDARG);
        }
        return Ok(buf);
    }

    // Non-local host -> UNC `\\<host>\<unescaped-path>`.
    let mut unc: Vec<u16> = Vec::with_capacity(parsed.host.len() + buf.len() + 3);
    unc.push(b'\\' as u16);
    unc.push(b'\\' as u16);
    unc.extend(parsed.host.encode_utf16());
    if buf.first() != Some(&(b'\\' as u16)) {
        unc.push(b'\\' as u16);
    }
    unc.extend_from_slice(&buf);
    Ok(unc)
}

/// `STORAGE_SHGetPathFromMsUri` (Win11 `#569`, RVA `0x51eb40` -> `0x3ddf38` ->
/// `AppUriResolver` slot 5 `0x53ae70`).
///
/// Verified ABI: `(LPCWSTR pszUri, LPCWSTR pszPackageFullName, LPWSTR *ppszPath) -> HRESULT`.
/// Supports `file://` URIs (local and UNC, `pszPackageFullName` optional) and
/// validates/resolves `ms-appx://` / `ms-appdata://` against the guest package
/// provider (`GetPackagePathByFullName`).
pub unsafe extern "win64" fn STORAGE_SHGetPathFromMsUri(
    psz_uri: LPCWSTR,
    psz_package_full_name: LPCWSTR,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if ppsz_path.is_null() || !shell32::accessible(ppsz_path, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppsz_path);
    if psz_uri.is_null() {
        return E_INVALIDARG;
    }
    let uri_units = match shell32::checked_units(psz_uri, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        Err(_) => return E_INVALIDARG,
    };
    let parsed = match parse_via_winrt_uri(&uri_units) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let out_units = match parsed.scheme.as_str() {
        "file" => match file_uri_to_windows_path(&parsed) {
            Ok(u) => u,
            Err(hr) => return hr,
        },
        "ms-appx" | "ms-appdata" => {
            // Retail 0x18053af05: non-NULL package full name required for ms-appx/ms-appdata.
            if psz_package_full_name.is_null() {
                return E_INVALIDARG;
            }
            let pkg_units = match shell32::checked_units(psz_package_full_name, MAX_WIDE_INPUT) {
                Ok(u) => u,
                Err(err::ERROR_NOACCESS) => return E_POINTER,
                Err(_) => return E_INVALIDARG,
            };
            if pkg_units.is_empty() {
                return E_INVALIDARG;
            }
            let rel_path = match validate_ms_uri_path(&parsed.path_units) {
                Ok(p) => p,
                Err(hr) => return hr,
            };

            let mut pkg_z = pkg_units;
            pkg_z.push(0);
            let mut need: u32 = 0;
            let status = GetPackagePathByFullName(pkg_z.as_ptr(), &mut need, null_mut()) as u32;
            if status != err::ERROR_INSUFFICIENT_BUFFER || need == 0 {
                let code = if status == 0 {
                    APPMODEL_ERROR_NO_PACKAGE
                } else {
                    status
                };
                return hresult_from_win32(code);
            }
            let mut root_buf = vec![0u16; need as usize];
            let status2 =
                GetPackagePathByFullName(pkg_z.as_ptr(), &mut need, root_buf.as_mut_ptr()) as u32;
            if status2 != 0 {
                return hresult_from_win32(status2);
            }
            let root_len = root_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(root_buf.len());
            root_buf.truncate(root_len);
            while root_buf.last() == Some(&(b'\\' as u16)) {
                root_buf.pop();
            }
            if parsed.scheme == "ms-appx" {
                root_buf.extend_from_slice(&rel_path);
                root_buf
            } else {
                // No AppX state repository exists in guest to locate per-package AppData roots.
                return hresult_from_win32(APPMODEL_ERROR_NO_PACKAGE);
            }
        }
        _ => return E_INVALIDARG,
    };

    if !shell32::accessible(ppsz_path, 1, true) {
        return E_POINTER;
    }
    let mem = alloc_cotask_wide_units(&out_units);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ppsz_path.write_unaligned(mem);
    S_OK
}

// ---------------------------------------------------------------------------
// 8 & 9. RebaseOnDriveLetter & RebaseOnVolumeID
// ---------------------------------------------------------------------------

/// Resolve a `\\?\Volume{...}\` root to a mounted drive root via
/// `GetVolumePathNamesForVolumeNameW`, matching `GetVolumeMountPath` (`0x1802ee710`).
unsafe fn resolve_volume_mount_path(vol_root: &str) -> Result<String, HRESULT> {
    let vol_w = to_wide_z(vol_root);
    let mut need: u32 = 0;
    let ok = GetVolumePathNamesForVolumeNameW(vol_w.as_ptr(), null_mut(), 0, &mut need);
    if ok == FALSE {
        let code = GetLastError();
        if code != err::ERROR_MORE_DATA {
            return Err(hresult_from_win32(if code == 0 {
                err::ERROR_FILE_NOT_FOUND
            } else {
                code
            }));
        }
    }
    if need <= 2 {
        return Err(HRESULT_ERROR_FILE_NOT_FOUND);
    }
    let mut multi = vec![0u16; need as usize];
    let ok2 = GetVolumePathNamesForVolumeNameW(vol_w.as_ptr(), multi.as_mut_ptr(), need, &mut need);
    if ok2 == FALSE {
        return Err(hresult_from_last_error());
    }

    // Retail 0x1802ee7be..0x1802ee7e7: scan NUL-terminated multi-sz for the first
    // entry where PathIsRootW returns TRUE; fall back to the first non-empty entry.
    let mut first_entry: Option<String> = None;
    let mut pos = 0usize;
    while pos < multi.len() && multi[pos] != 0 {
        let end = multi[pos..]
            .iter()
            .position(|&c| c == 0)
            .map_or(multi.len(), |n| pos + n);
        let entry_slice = &multi[pos..end];
        if first_entry.is_none() {
            first_entry = Some(String::from_utf16_lossy(entry_slice));
        }
        if shell32::PathIsRootW(multi.as_ptr().add(pos)) != FALSE {
            return Ok(String::from_utf16_lossy(entry_slice));
        }
        pos = end + 1;
    }
    first_entry.ok_or(HRESULT_ERROR_FILE_NOT_FOUND)
}

/// `RebaseOnDriveLetter` (Win11 `#373`, RVA `0x69fe0`).
///
/// Verified ABI: `(IShellItem *psi, PIDLIST_ABSOLUTE *ppidl) -> HRESULT`.
/// If `psi`'s `SIGDN_FILESYSPATH` begins with `\\?\Volume`, resolves the volume
/// to its mounted drive root via `GetVolumePathNamesForVolumeNameW` and parses
/// the rebased path into a new absolute PIDL; otherwise falls back to
/// `SHGetIDListFromObject(psi, ppidl)`.
pub unsafe extern "win64" fn RebaseOnDriveLetter(psi: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
    if ppidl.is_null() || !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppidl);
    if psi.is_null() {
        return E_INVALIDARG;
    }
    if !readable_iface(psi, 6) {
        return E_POINTER;
    }

    // IShellItem::GetDisplayName(SIGDN_FILESYSPATH, &raw_path) is vtable slot 5 (+0x28).
    let mut raw_path: LPWSTR = null_mut();
    let hr_name = com_call_slot(psi, 5, SIGDN_FILESYSPATH, &mut raw_path as *mut _ as u64, 0);

    let path_str = if hr_name >= 0 && !raw_path.is_null() {
        let res = shell32::checked_units(raw_path, MAX_WIDE_INPUT)
            .ok()
            .map(|u| String::from_utf16_lossy(&u));
        CoTaskMemFree(raw_path.cast());
        res
    } else {
        if !raw_path.is_null() {
            CoTaskMemFree(raw_path.cast());
        }
        None
    };

    // Retail 0x18006a04b: StrCmpNICW(pszPath, L"\\?\Volume", 10) == 0.
    let Some(full_path) = path_str
        .filter(|p| p.len() >= 10 && p.as_bytes()[..10].eq_ignore_ascii_case(br"\\?\Volume"))
    else {
        if !shell32::accessible(ppidl, 1, true) {
            return E_POINTER;
        }
        return shell32::SHGetIDListFromObject(psi, ppidl);
    };

    if full_path.encode_utf16().count() >= MAX_PATH_CHARS {
        return HRESULT_ERROR_INSUFFICIENT_BUFFER;
    }
    let Some((vol_root, remainder)) = strip_to_root(&full_path) else {
        return hresult_from_win32(err::ERROR_INVALID_NAME);
    };
    let mount_root = match resolve_volume_mount_path(vol_root) {
        Ok(m) => m,
        Err(hr) => return hr,
    };

    let mut rebased = mount_root;
    let rel = remainder.trim_start_matches('\\');
    if !rel.is_empty() {
        if !rebased.ends_with('\\') {
            rebased.push('\\');
        }
        rebased.push_str(rel);
    }
    if rebased.encode_utf16().count() >= MAX_PATH_CHARS {
        return HRESULT_ERROR_INSUFFICIENT_BUFFER;
    }

    let rebased_w = to_wide_z(&rebased);
    let mut out_pidl: *mut u8 = null_mut();
    let hr =
        shell32::SHParseDisplayName(rebased_w.as_ptr(), null_mut(), &mut out_pidl, 0, null_mut());
    if hr < 0 {
        if !out_pidl.is_null() {
            shell32::ILFree(out_pidl);
        }
        return hr;
    }
    if !shell32::accessible(ppidl, 1, true) {
        shell32::ILFree(out_pidl);
        return E_POINTER;
    }
    ppidl.write_unaligned(out_pidl);
    S_OK
}

fn append_pidl_guid_item(buf: &mut Vec<u8>, guid_bytes: &[u8; 16]) {
    let cb: u16 = 20;
    buf.extend_from_slice(&cb.to_le_bytes());
    buf.push(PT_GUID);
    buf.push(0);
    buf.extend_from_slice(guid_bytes);
}

/// Encode the Windows `CDrivesFolder` volume-GUID `IDDRIVE` `SHITEMID`
/// (`cb = 0x29`, `bFlags = 0x21`, 16-byte volume `GUID` at offset `+0x19`),
/// verified at `windows.storage.dll` `0x1800735f9` / `0x18007372d`.
fn append_pidl_volume_guid_item(buf: &mut Vec<u8>, vol_guid: Guid) {
    let cb: u16 = 0x29;
    buf.extend_from_slice(&cb.to_le_bytes());
    buf.push(PT_DRIVE_VOLUME_GUID);
    buf.resize(buf.len() + 22, 0); // offsets 0x03..0x19
    buf.extend_from_slice(&vol_guid.to_bytes()); // offsets 0x19..0x29
}

fn append_pidl_fs_item(buf: &mut Vec<u8>, name: &str, is_dir: bool, file_size: u32, attrs: u16) {
    let start = buf.len();
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.push(if is_dir { PT_FOLDER } else { PT_VALUE });
    buf.push(0);
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&attrs.to_le_bytes());

    for ch in name.chars() {
        buf.push(if ch.is_ascii() && ch != '\0' {
            ch as u8
        } else {
            b'_'
        });
    }
    buf.push(0);
    if (buf.len() - start) % 2 != 0 {
        buf.push(0);
    }

    let ext_offset = (buf.len() - start) as u16;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let ext_len = (20 + wide.len() * 2 + 2) as u16;
    buf.extend_from_slice(&ext_len.to_le_bytes());
    buf.extend_from_slice(&0x0003u16.to_le_bytes());
    buf.extend_from_slice(&PIDL_BEEF0004.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0x002Au16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in &wide {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&ext_offset.to_le_bytes());

    let total_cb = (buf.len() - start) as u16;
    buf[start..start + 2].copy_from_slice(&total_cb.to_le_bytes());
}

/// Extract raw child `SHITEMID` bytes following `[MyComputer, DriveItem]` from a
/// validated drive-rooted PIDL, if present.
unsafe fn extract_drive_pidl_children(pidl: *const u8, total_len: usize) -> Option<Vec<u8>> {
    if total_len < 4 {
        return None;
    }
    let mut bytes = vec![0u8; total_len];
    std::ptr::copy_nonoverlapping(pidl, bytes.as_mut_ptr(), total_len);
    let mut off = 0usize;
    let mut saw_drive = false;
    while off + 2 <= bytes.len() {
        let cb = u16::from_le_bytes([bytes[off], bytes[off + 1]]) as usize;
        if cb == 0 {
            break;
        }
        if cb < 3 || off + cb > bytes.len() {
            return None;
        }
        let ty = bytes[off + 2];
        if ty == PT_GUID
            && cb >= 20
            && bytes[off + 4..off + 20] == CLSID_MY_COMPUTER_BYTES
            && !saw_drive
        {
            off += cb;
            continue;
        }
        if matches!(ty, 0x21 | 0x23 | 0x25 | 0x29 | 0x2E | PT_DRIVE1) && !saw_drive {
            saw_drive = true;
            off += cb;
            break;
        }
        return None;
    }
    if !saw_drive || off > bytes.len().saturating_sub(2) {
        return None;
    }
    Some(bytes[off..bytes.len() - 2].to_vec())
}

/// `RebaseOnVolumeID` (Win11 `#374`, RVA `0x191f40`).
///
/// Verified ABI: `(PCIDLIST_ABSOLUTE pidl, PIDLIST_ABSOLUTE *ppidl) -> HRESULT`.
/// Resolves `pidl` via `SHCreateItemFromIDList` -> `IShellItem::GetDisplayName(SIGDN_FILESYSPATH)`,
/// queries `GetVolumeNameForVolumeMountPointW` for its root volume GUID, and
/// produces a CoTaskMem-owned `ITEMIDLIST` rooted on the verified `CDrivesFolder`
/// volume-GUID `IDDRIVE` (`bFlags = 0x21`, `cb = 0x29`, GUID at `+0x19`) item.
pub unsafe extern "win64" fn RebaseOnVolumeID(pidl: *const u8, ppidl: *mut *mut u8) -> HRESULT {
    if ppidl.is_null() || !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppidl);
    if pidl.is_null() {
        return E_INVALIDARG;
    }
    let pidl_len = shell32::ILGetSize(pidl) as usize;
    if pidl_len < 2 {
        return E_INVALIDARG;
    }

    let mut psi: *mut c_void = null_mut();
    let iid_bytes = IID_IShellItem.to_bytes();
    let hr = shell32::SHCreateItemFromIDList(pidl, iid_bytes.as_ptr(), &mut psi);
    if hr < 0 || psi.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }

    let mut raw_path: LPWSTR = null_mut();
    let hr_name = com_call_slot(psi, 5, SIGDN_FILESYSPATH, &mut raw_path as *mut _ as u64, 0);
    com_call_release(psi);
    if hr_name < 0 || raw_path.is_null() {
        if !raw_path.is_null() {
            CoTaskMemFree(raw_path.cast());
        }
        return if hr_name < 0 { hr_name } else { E_FAIL };
    }

    let path_units = shell32::checked_units(raw_path, MAX_WIDE_INPUT);
    CoTaskMemFree(raw_path.cast());
    let Ok(units) = path_units else {
        return E_FAIL;
    };
    // Retail 0x18019202e: copies into MAX_PATH (260) stack buffer.
    if units.len() >= MAX_PATH_CHARS {
        return HRESULT_ERROR_INSUFFICIENT_BUFFER;
    }
    let full_path = String::from_utf16_lossy(&units);
    let Some((root, remainder)) = strip_to_root(&full_path) else {
        return hresult_from_win32(err::ERROR_INVALID_NAME);
    };

    let root_w = to_wide_z(root);
    let mut vol_buf = [0u16; MAX_PATH_CHARS];
    if GetVolumeNameForVolumeMountPointW(
        root_w.as_ptr(),
        vol_buf.as_mut_ptr(),
        MAX_PATH_CHARS as u32,
    ) == FALSE
    {
        return hresult_from_last_error();
    }
    let vol_len = vol_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(vol_buf.len());
    let vol_str = String::from_utf16_lossy(&vol_buf[..vol_len]);
    let rel = remainder.trim_start_matches('\\');
    if vol_str.encode_utf16().count() + rel.encode_utf16().count() >= MAX_PATH_CHARS {
        return HRESULT_ERROR_INSUFFICIENT_BUFFER;
    }

    let Some(vol_guid) = parse_volume_guid(&vol_str) else {
        return hresult_from_win32(err::ERROR_INVALID_NAME);
    };

    let mut out_bytes = Vec::with_capacity(64 + pidl_len);
    append_pidl_guid_item(&mut out_bytes, &CLSID_MY_COMPUTER_BYTES);
    append_pidl_volume_guid_item(&mut out_bytes, vol_guid);

    if let Some(children) = extract_drive_pidl_children(pidl, pidl_len) {
        out_bytes.extend_from_slice(&children);
    } else if !rel.is_empty() {
        let (leaf_is_dir, leaf_size, leaf_attrs) =
            match crate::path::to_host(&full_path).and_then(|h| std::fs::metadata(h).ok()) {
                Some(meta) => {
                    let is_dir = meta.is_dir();
                    let sz = meta.len().min(u32::MAX as u64) as u32;
                    let attrs = if is_dir {
                        FILE_ATTRIBUTE_DIRECTORY
                    } else {
                        FILE_ATTRIBUTE_ARCHIVE
                    };
                    (is_dir, sz, attrs)
                }
                None => {
                    let is_dir = full_path.ends_with('\\');
                    (
                        is_dir,
                        0,
                        if is_dir {
                            FILE_ATTRIBUTE_DIRECTORY
                        } else {
                            FILE_ATTRIBUTE_ARCHIVE
                        },
                    )
                }
            };
        let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
        for (idx, part) in parts.iter().enumerate() {
            let is_last = idx + 1 == parts.len();
            let (is_dir, sz, attrs) = if is_last {
                (leaf_is_dir, leaf_size, leaf_attrs)
            } else {
                (true, 0, FILE_ATTRIBUTE_DIRECTORY)
            };
            append_pidl_fs_item(&mut out_bytes, part, is_dir, sz, attrs);
        }
    }
    out_bytes.extend_from_slice(&0u16.to_le_bytes());

    if !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    let mem = alloc_cotask_bytes(&out_bytes);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ppidl.write_unaligned(mem);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{guid, register_vtable_once};
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    const FO_COPY: u32 = 2;

    const FOLDERID_WINDOWS: Guid = guid("f38bf404-1d43-42f2-9305-67de0b28fc23");
    const FOLDERID_SYSTEM: Guid = guid("1ac14e77-02e7-4e5d-b744-2eb1ae5198b7");
    const FOLDERID_UNKNOWN: Guid = guid("deadbeef-1111-2222-3333-444455556666");
    const VOLUME_GUID_ONE: Guid = guid("00000000-0000-0000-0000-000000000001");

    static TEST_COUNTER: AtomicU32 = AtomicU32::new(1);

    struct TestVfsDir {
        win_path: String,
        host_dir: std::path::PathBuf,
        _guard: crate::path::tests::ScopedMountGuard,
    }

    impl TestVfsDir {
        fn new(tag: &str) -> Self {
            let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let win_path = format!(r"C:\windows\temp\ws_files_{tag}_{}_{n}", std::process::id());
            let host_dir = std::env::temp_dir().join(format!(
                "pf_ws_files_{tag}_{}_{n}_{nonce}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&host_dir);
            std::fs::create_dir_all(&host_dir).expect("create disposable test dir");
            let guard = crate::path::tests::scoped_mount_for_test(&win_path, &host_dir);
            Self {
                win_path,
                host_dir,
                _guard: guard,
            }
        }
    }

    impl Drop for TestVfsDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.host_dir);
        }
    }

    fn wide_double_z(items: &[&str]) -> Vec<u16> {
        let mut out = Vec::new();
        for s in items {
            out.extend(s.encode_utf16());
            out.push(0);
        }
        out.push(0);
        out
    }

    #[repr(C)]
    struct MockShellItem {
        vtbl: *const usize,
        refs: AtomicU32,
        display_path: String,
    }

    static MOCK_SHELL_ITEM_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn mock_qi(
        _this: *mut MockShellItem,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_addref(this: *mut MockShellItem) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut MockShellItem) -> u32 {
        (*this)
            .refs
            .fetch_sub(1, Ordering::Relaxed)
            .saturating_sub(1)
    }

    unsafe extern "win64" fn mock_unimpl(_this: *mut MockShellItem) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_get_display_name(
        this: *mut MockShellItem,
        sigdn: u32,
        ppsz_name: *mut LPWSTR,
    ) -> HRESULT {
        if ppsz_name.is_null() {
            return E_POINTER;
        }
        write_null_out(ppsz_name);
        if sigdn as u64 != SIGDN_FILESYSPATH {
            return E_INVALIDARG;
        }
        let units: Vec<u16> = (*this).display_path.encode_utf16().collect();
        let mem = alloc_cotask_wide_units(&units);
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        ppsz_name.write_unaligned(mem);
        S_OK
    }

    fn mock_shell_item_vtbl() -> *const usize {
        register_vtable_once(&MOCK_SHELL_ITEM_VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_addref as *const () as usize,
                mock_release as *const () as usize,
                mock_unimpl as *const () as usize,
                mock_unimpl as *const () as usize,
                mock_get_display_name as *const () as usize,
                mock_unimpl as *const () as usize,
                mock_unimpl as *const () as usize,
            ]
        })
    }

    #[test]
    fn create_directory_ex_w_worker_validates_and_creates_nested() {
        unsafe {
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), null(), null()),
                err::ERROR_INVALID_PARAMETER as i32
            );
            let empty = to_wide_z("");
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), empty.as_ptr(), null()),
                ERROR_BAD_PATHNAME as i32
            );
            let rel = to_wide_z(r"relative\nested");
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), rel.as_ptr(), null()),
                ERROR_BAD_PATHNAME as i32
            );
            let bad = to_wide_z(r"C:\windows\temp\bad*name");
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), bad.as_ptr(), null()),
                err::ERROR_INVALID_NAME as i32
            );

            let vfs = TestVfsDir::new("mkdir");
            let nested = format!(r"{}\sub1\sub2", vfs.win_path);

            // Unreadable security attributes pointer -> ERROR_NOACCESS.
            let nested_w = to_wide_z(&nested);
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(
                    null_mut(),
                    nested_w.as_ptr(),
                    0x10usize as *const c_void,
                ),
                err::ERROR_NOACCESS as i32
            );

            // Unaligned wide path buffer succeeds and creates intermediate folders.
            let mut raw = vec![0x5Au8; nested_w.len() * 2 + 2];
            for (i, &u) in nested_w.iter().enumerate() {
                raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let unaligned_ptr = raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), unaligned_ptr, null()),
                0
            );
            let host_nested = crate::path::to_host(&nested).unwrap();
            assert!(host_nested.is_dir());

            // Second call on existing dir -> ERROR_ALREADY_EXISTS.
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), nested_w.as_ptr(), null()),
                err::ERROR_ALREADY_EXISTS as i32
            );

            // Existing regular file -> ERROR_FILE_EXISTS.
            let file_win = format!(r"{nested}\block.txt");
            let host_file = crate::path::to_host(&file_win).unwrap();
            std::fs::write(&host_file, b"hi").unwrap();
            let file_w = to_wide_z(&file_win);
            assert_eq!(
                STORAGE_SHCreateDirectoryExWWorker(null_mut(), file_w.as_ptr(), null()),
                err::ERROR_FILE_EXISTS as i32
            );
        }
    }

    #[test]
    fn file_operation_and_additional_flags_execute_and_validate() {
        unsafe {
            assert_eq!(
                STORAGE_SHFileOperation(null_mut()),
                err::ERROR_INVALID_PARAMETER as i32
            );
            assert_eq!(
                SHFileOperationWithAdditionalFlags(0x10usize as *mut u8, 0, 0),
                err::ERROR_NOACCESS as i32
            );

            // NULL pFrom returns ERROR_INVALID_PARAMETER before clearing output fields.
            let mut op_null_from = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_COPY,
                p_from: null(),
                p_to: null(),
                f_flags: 0,
                f_any_operations_aborted: 77,
                h_name_mappings: 0x1234usize as *mut c_void,
                lpsz_progress_title: null(),
            };
            assert_eq!(
                STORAGE_SHFileOperation((&mut op_null_from as *mut ShFileOpStructW).cast()),
                err::ERROR_INVALID_PARAMETER as i32
            );
            assert_eq!(op_null_from.f_any_operations_aborted, 77);

            // Invalid wFunc zeroes output fields and returns ERROR_INVALID_PARAMETER.
            let dummy_from = wide_double_z(&[r"C:\windows\temp\dummy.txt"]);
            let mut op_bad_func = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: 99,
                p_from: dummy_from.as_ptr(),
                p_to: null(),
                f_flags: 0,
                f_any_operations_aborted: 77,
                h_name_mappings: 0x1234usize as *mut c_void,
                lpsz_progress_title: null(),
            };
            assert_eq!(
                SHFileOperationWithAdditionalFlags(
                    (&mut op_bad_func as *mut ShFileOpStructW).cast(),
                    0,
                    0,
                ),
                err::ERROR_INVALID_PARAMETER as i32
            );
            assert_eq!(op_bad_func.f_any_operations_aborted, FALSE);
            assert!(op_bad_func.h_name_mappings.is_null());

            let vfs = TestVfsDir::new("fileop");
            let base = &vfs.win_path;

            let src_win = format!(r"{base}\src.txt");
            let dst_win = format!(r"{base}\dst.txt");
            let ren_win = format!(r"{base}\renamed.txt");
            std::fs::write(crate::path::to_host(&src_win).unwrap(), b"payload-1").unwrap();

            // Copy via STORAGE_SHFileOperation using an unaligned SHFILEOPSTRUCTW buffer.
            let from_copy = wide_double_z(&[&src_win]);
            let to_copy = wide_double_z(&[&dst_win]);
            let mut raw = [0xA5u8; std::mem::size_of::<ShFileOpStructW>() + 2];
            let unaligned_op = raw.as_mut_ptr().add(1).cast::<ShFileOpStructW>();
            unaligned_op.write_unaligned(ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_COPY,
                p_from: from_copy.as_ptr(),
                p_to: to_copy.as_ptr(),
                f_flags: 0x0014, // FOF_SILENT | FOF_NOCONFIRMATION
                f_any_operations_aborted: TRUE,
                h_name_mappings: null_mut(),
                lpsz_progress_title: null(),
            });
            assert_eq!(STORAGE_SHFileOperation(unaligned_op.cast()), 0);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xA5, 0xA5));
            let after_copy = unaligned_op.read_unaligned();
            assert_eq!(after_copy.f_any_operations_aborted, FALSE);
            assert_eq!(
                std::fs::read(crate::path::to_host(&dst_win).unwrap()).unwrap(),
                b"payload-1"
            );

            // Collision copy via SHFileOperationWithAdditionalFlags passing
            // FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE in `additional_flags`
            // while keeping guest `fFlags` untouched.
            let mut op_coll = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_COPY,
                p_from: from_copy.as_ptr(),
                p_to: to_copy.as_ptr(),
                f_flags: 0x0014,
                f_any_operations_aborted: FALSE,
                h_name_mappings: null_mut(),
                lpsz_progress_title: null(),
            };
            assert_eq!(
                SHFileOperationWithAdditionalFlags(
                    (&mut op_coll as *mut ShFileOpStructW).cast(),
                    0x0028, // FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE
                    0,
                ),
                0
            );
            assert_eq!(op_coll.f_flags, 0x0014);
            assert_eq!(op_coll.f_any_operations_aborted, FALSE);
            assert!(!op_coll.h_name_mappings.is_null());
            shell32::SHFreeNameMappings(op_coll.h_name_mappings);

            // Recycle delete via FOFX_RECYCLEONDELETE in additional_flags aborts cleanly.
            let from_del = wide_double_z(&[&dst_win]);
            let mut op_recycle = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_DELETE,
                p_from: from_del.as_ptr(),
                p_to: null(),
                f_flags: 0x0014,
                f_any_operations_aborted: FALSE,
                h_name_mappings: null_mut(),
                lpsz_progress_title: null(),
            };
            assert_eq!(
                SHFileOperationWithAdditionalFlags(
                    (&mut op_recycle as *mut ShFileOpStructW).cast(),
                    FOFX_RECYCLEONDELETE,
                    0,
                ),
                DE_OPCANCELLED
            );
            assert_eq!(op_recycle.f_any_operations_aborted, TRUE);
            assert!(crate::path::to_host(&dst_win).unwrap().exists());

            // Rename + permanent delete via STORAGE_SHFileOperation.
            let to_ren = wide_double_z(&[&ren_win]);
            let mut op_ren = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_RENAME,
                p_from: from_del.as_ptr(),
                p_to: to_ren.as_ptr(),
                f_flags: 0x0014,
                f_any_operations_aborted: FALSE,
                h_name_mappings: null_mut(),
                lpsz_progress_title: null(),
            };
            assert_eq!(
                STORAGE_SHFileOperation((&mut op_ren as *mut ShFileOpStructW).cast()),
                0
            );
            assert!(crate::path::to_host(&ren_win).unwrap().exists());

            let from_ren = wide_double_z(&[&ren_win]);
            let mut op_del = ShFileOpStructW {
                hwnd: null_mut(),
                w_func: FO_DELETE,
                p_from: from_ren.as_ptr(),
                p_to: null(),
                f_flags: 0x0014,
                f_any_operations_aborted: FALSE,
                h_name_mappings: null_mut(),
                lpsz_progress_title: null(),
            };
            assert_eq!(
                STORAGE_SHFileOperation((&mut op_del as *mut ShFileOpStructW).cast()),
                0
            );
            assert!(!crate::path::to_host(&ren_win).unwrap().exists());
        }
    }

    #[test]
    fn known_folder_idlist_internal_and_subfolder_check() {
        unsafe {
            assert_eq!(
                SHGetKnownFolderIDList_Internal(&FOLDERID_WINDOWS, 0, null_mut(), null_mut()),
                E_INVALIDARG
            );
            let mut pidl: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(
                SHGetKnownFolderIDList_Internal(null(), 0, null_mut(), &mut pidl),
                E_INVALIDARG
            );
            assert!(pidl.is_null());

            assert_eq!(
                SHGetKnownFolderIDList_Internal(&FOLDERID_UNKNOWN, 0, null_mut(), &mut pidl),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert!(pidl.is_null());

            // KF_FLAG_NOT_PARENT_RELATIVE (0x200) without KF_FLAG_DEFAULT_PATH -> E_INVALIDARG.
            assert_eq!(
                SHGetKnownFolderIDList_Internal(&FOLDERID_WINDOWS, 0x200, null_mut(), &mut pidl),
                E_INVALIDARG
            );
            assert!(pidl.is_null());

            // Unaligned GUID + unaligned output slot + high-byte internal flag (0x2000_4000).
            let mut guid_raw = [0x33u8; 18];
            guid_raw[1..17].copy_from_slice(&FOLDERID_WINDOWS.to_bytes());
            let unaligned_guid = guid_raw.as_ptr().add(1).cast::<Guid>();

            let mut out_raw = [0xCCu8; std::mem::size_of::<*mut u8>() + 2];
            let unaligned_out = out_raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                SHGetKnownFolderIDList_Internal(
                    unaligned_guid,
                    0x2000_0000 | KF_FLAG_DONT_VERIFY,
                    null_mut(),
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((out_raw[0], out_raw[out_raw.len() - 1]), (0xCC, 0xCC));
            let resolved_pidl = unaligned_out.read_unaligned();
            assert!(!resolved_pidl.is_null());

            let mut path_buf = [0u16; MAX_PATH_CHARS];
            assert_ne!(
                shell32::SHGetPathFromIDListW(resolved_pidl, path_buf.as_mut_ptr()),
                FALSE
            );
            shell32::ILFree(resolved_pidl);

            let win_len = path_buf.iter().position(|&c| c == 0).unwrap();
            let win_dir = String::from_utf16_lossy(&path_buf[..win_len]);

            // STORAGE_PathIsEqualOrSubFolderOfKnownFolders positive + negative checks.
            let folders: [*const Guid; 3] = [null(), &FOLDERID_UNKNOWN, &FOLDERID_WINDOWS];
            let exact_w = to_wide_z(&win_dir);
            let trail_w = to_wide_z(&format!(r"{win_dir}\"));
            let child_w = to_wide_z(&format!(r"{win_dir}\System32\kernel32.dll"));
            let lower_w = to_wide_z(&format!(r"{}\temp", win_dir.to_ascii_lowercase()));
            let sibling_w = to_wide_z(&format!(r"{win_dir}2\sub"));
            let parent_w = to_wide_z(r"C:\");

            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    exact_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                TRUE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    trail_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                TRUE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    child_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                TRUE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    lower_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                TRUE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    sibling_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                FALSE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    parent_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    3,
                ),
                FALSE
            );
            let only_sys: [*const Guid; 1] = [&FOLDERID_SYSTEM];
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    exact_w.as_ptr(),
                    null_mut(),
                    only_sys.as_ptr(),
                    1,
                ),
                FALSE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    exact_w.as_ptr(),
                    null_mut(),
                    folders.as_ptr(),
                    0,
                ),
                FALSE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    null(),
                    null_mut(),
                    folders.as_ptr(),
                    3
                ),
                FALSE
            );
            assert_eq!(
                STORAGE_PathIsEqualOrSubFolderOfKnownFolders(
                    exact_w.as_ptr(),
                    null_mut(),
                    null(),
                    1
                ),
                FALSE
            );
        }
    }

    #[test]
    fn ms_uri_validate_and_get_path() {
        unsafe {
            assert_eq!(STORAGE_SHValidateMSUri(null()), E_INVALIDARG);
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("ms-appx:///Assets/Logo.png").as_ptr()),
                S_OK
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("MS-APPDATA:///local/save/slot1.dat").as_ptr()),
                S_OK
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("http://example.com/a").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("file:///C:/Windows/win.ini").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("ms-appx:///Assets/../secret.txt").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("ms-appx:///Assets/./logo.png").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z("ms-appx:///Assets/bad*name.png").as_ptr()),
                HRESULT_ERROR_BAD_PATHNAME
            );
            let long_uri = format!("ms-appx:///{}", "a".repeat(265));
            assert_eq!(
                STORAGE_SHValidateMSUri(to_wide_z(&long_uri).as_ptr()),
                HRESULT_ERROR_FILENAME_EXCED_RANGE
            );

            // STORAGE_SHGetPathFromMsUri: file:// local, localhost, UNC, and errors.
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("file:///C:/Windows/Temp/a.txt").as_ptr(),
                    null(),
                    null_mut(),
                ),
                E_POINTER
            );
            let mut raw_out = [0x44u8; std::mem::size_of::<LPWSTR>() + 2];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("file:///C:/Windows/Temp/hello%20world.txt").as_ptr(),
                    null(),
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[raw_out.len() - 1]), (0x44, 0x44));
            let p1 = unaligned_out.read_unaligned();
            assert!(!p1.is_null());
            let s1 = String::from_utf16_lossy(&shell32::checked_units(p1, MAX_WIDE_INPUT).unwrap());
            assert_eq!(s1, r"C:\Windows\Temp\hello world.txt");
            CoTaskMemFree(p1.cast());

            let mut p2: LPWSTR = null_mut();
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("file://localhost/C:/Windows/Temp/local.dat").as_ptr(),
                    null(),
                    &mut p2,
                ),
                S_OK
            );
            let s2 = String::from_utf16_lossy(&shell32::checked_units(p2, MAX_WIDE_INPUT).unwrap());
            assert_eq!(s2, r"C:\Windows\Temp\local.dat");
            CoTaskMemFree(p2.cast());

            let mut p3: LPWSTR = null_mut();
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("file://filesrv/share/sub/my%20file.bin").as_ptr(),
                    null(),
                    &mut p3,
                ),
                S_OK
            );
            let s3 = String::from_utf16_lossy(&shell32::checked_units(p3, MAX_WIDE_INPUT).unwrap());
            assert_eq!(s3, r"\\filesrv\share\sub\my file.bin");
            CoTaskMemFree(p3.cast());

            let mut p_err: LPWSTR = 0x1usize as LPWSTR;
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("http://example.com/a").as_ptr(),
                    null(),
                    &mut p_err,
                ),
                E_INVALIDARG
            );
            assert!(p_err.is_null());

            p_err = 0x1usize as LPWSTR;
            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("ms-appx:///Assets/Logo.png").as_ptr(),
                    null(),
                    &mut p_err,
                ),
                E_INVALIDARG
            );
            assert!(p_err.is_null());

            assert_eq!(
                STORAGE_SHGetPathFromMsUri(
                    to_wide_z("ms-appx:///Assets/Logo.png").as_ptr(),
                    to_wide_z("Contoso.App_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr(),
                    &mut p_err,
                ),
                hresult_from_win32(APPMODEL_ERROR_NO_PACKAGE)
            );
            assert!(p_err.is_null());
        }
    }

    #[test]
    fn rebase_on_volume_id_and_drive_letter_roundtrip_and_errors() {
        unsafe {
            assert_eq!(RebaseOnVolumeID(null(), null_mut()), E_POINTER);
            assert_eq!(RebaseOnDriveLetter(null_mut(), null_mut()), E_POINTER);

            let mut out: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(RebaseOnVolumeID(null(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            out = 0x1usize as *mut u8;
            assert_eq!(RebaseOnDriveLetter(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());

            let vfs = TestVfsDir::new("rebase");
            let base = &vfs.win_path;
            let file_win = format!(r"{base}\target.txt");
            std::fs::write(crate::path::to_host(&file_win).unwrap(), b"rebase").unwrap();

            let file_w = to_wide_z(&file_win);
            let mut src_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHParseDisplayName(
                    file_w.as_ptr(),
                    null_mut(),
                    &mut src_pidl,
                    0,
                    null_mut()
                ),
                S_OK
            );
            assert!(!src_pidl.is_null());

            // 1. RebaseOnVolumeID on real C:\ PIDL -> produces verified bFlags=0x21 volume PIDL.
            let mut vol_out_raw = [0x66u8; std::mem::size_of::<*mut u8>() + 2];
            let unaligned_vol_out = vol_out_raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(RebaseOnVolumeID(src_pidl, unaligned_vol_out), S_OK);
            assert_eq!(
                (vol_out_raw[0], vol_out_raw[vol_out_raw.len() - 1]),
                (0x66, 0x66)
            );
            let vol_pidl = unaligned_vol_out.read_unaligned();
            assert!(!vol_pidl.is_null());
            assert!(shell32::ILGetSize(vol_pidl) >= 20 + 0x29 + 2);
            // Item 0 is CLSID_MyComputer (cb = 20, type = 0x1F).
            assert_eq!(vol_pidl.cast::<u16>().read_unaligned(), 20);
            assert_eq!(*vol_pidl.add(2), PT_GUID);
            // Item 1 is volume-GUID IDDRIVE (cb = 0x29, type = 0x21, GUID at +0x19).
            let item1 = shell32::ILGetNext(vol_pidl);
            assert_eq!(item1.cast::<u16>().read_unaligned(), 0x29);
            assert_eq!(*item1.add(2), PT_DRIVE_VOLUME_GUID);
            let mut guid_bytes = [0u8; 16];
            std::ptr::copy_nonoverlapping(item1.add(0x19), guid_bytes.as_mut_ptr(), 16);
            assert_eq!(Guid::from_bytes(guid_bytes), VOLUME_GUID_ONE);
            shell32::ILFree(vol_pidl);

            // Unmounted drive PIDL fails with ERROR_FILE_NOT_FOUND.
            let mask = crate::kernel32::file::GetLogicalDrives();
            let unmounted_letter = (b'D'..=b'Y')
                .find(|&c| (mask & (1u32 << (c - b'A'))) == 0)
                .expect("at least one unmounted drive letter")
                as char;
            let missing_drive_path = format!(r"{unmounted_letter}:\missing.txt");
            let q_pidl = shell32::SHSimpleIDListFromPath(to_wide_z(&missing_drive_path).as_ptr());
            assert!(!q_pidl.is_null());
            let mut bad_vol: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(
                RebaseOnVolumeID(q_pidl, &mut bad_vol),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert!(bad_vol.is_null());
            shell32::ILFree(q_pidl);

            // 2. RebaseOnDriveLetter on native C:\ IShellItem falls back to SHGetIDListFromObject.
            let mut item: *mut c_void = null_mut();
            let iid_bytes = IID_IShellItem.to_bytes();
            assert_eq!(
                shell32::SHCreateItemFromIDList(src_pidl, iid_bytes.as_ptr(), &mut item),
                S_OK
            );
            let mut same_pidl: *mut u8 = null_mut();
            assert_eq!(RebaseOnDriveLetter(item, &mut same_pidl), S_OK);
            assert!(!same_pidl.is_null());
            let mut path_buf = [0u16; MAX_PATH_CHARS];
            assert_ne!(
                shell32::SHGetPathFromIDListW(same_pidl, path_buf.as_mut_ptr()),
                FALSE
            );
            let same_len = path_buf.iter().position(|&c| c == 0).unwrap();
            assert!(String::from_utf16_lossy(&path_buf[..same_len]).eq_ignore_ascii_case(&file_win));
            shell32::ILFree(same_pidl);
            com_call_release(item);

            // 3. RebaseOnDriveLetter on volume-GUID IShellItem rebases to C:\ PIDL.
            let vol_display = format!(
                r"\\?\Volume{{00000000-0000-0000-0000-000000000001}}\{}",
                &file_win[3..]
            );
            let mut mock_ok = MockShellItem {
                vtbl: mock_shell_item_vtbl(),
                refs: AtomicU32::new(1),
                display_path: vol_display,
            };
            let mut drv_out_raw = [0x99u8; std::mem::size_of::<*mut u8>() + 2];
            let unaligned_drv_out = drv_out_raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                RebaseOnDriveLetter(
                    (&mut mock_ok as *mut MockShellItem).cast(),
                    unaligned_drv_out
                ),
                S_OK
            );
            assert_eq!(
                (drv_out_raw[0], drv_out_raw[drv_out_raw.len() - 1]),
                (0x99, 0x99)
            );
            let drv_pidl = unaligned_drv_out.read_unaligned();
            assert!(!drv_pidl.is_null());
            let mut drv_buf = [0u16; MAX_PATH_CHARS];
            assert_ne!(
                shell32::SHGetPathFromIDListW(drv_pidl, drv_buf.as_mut_ptr()),
                FALSE
            );
            let drv_len = drv_buf.iter().position(|&c| c == 0).unwrap();
            assert!(String::from_utf16_lossy(&drv_buf[..drv_len]).eq_ignore_ascii_case(&file_win));
            shell32::ILFree(drv_pidl);

            // 4. Unknown volume GUID in RebaseOnDriveLetter -> ERROR_FILE_NOT_FOUND.
            let mut mock_bad = MockShellItem {
                vtbl: mock_shell_item_vtbl(),
                refs: AtomicU32::new(1),
                display_path: r"\\?\Volume{11111111-2222-3333-4444-555555555555}\foo.txt".into(),
            };
            let mut bad_drv: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(
                RebaseOnDriveLetter((&mut mock_bad as *mut MockShellItem).cast(), &mut bad_drv),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert!(bad_drv.is_null());

            shell32::ILFree(src_pidl);
        }
    }
}
