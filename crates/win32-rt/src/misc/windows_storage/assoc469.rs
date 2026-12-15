//! Verified `windows.storage.dll` guest-local association, zone/SmartScreen
//! policy, and token-backed storage-query exports:
//! - `CheckSmartScreenWithAltFile` (Win11 `#146`, RVA `0x1b75c0`, Wine 12 named-only;
//!   retail consumer: `shell32.dll` delay-import callsite `0x3f2cba`)
//! - `PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage` (Win11 `#54`,
//!   Wine 12 `#9` + named, RVA `0x29250`)
//! - `QueryStorageAccess_FullTrustCaller_ForToken` (Win11 `#371`, Wine 12 named-only,
//!   RVA `0x338990`)
//!
//! # Retail PE/PDB verification
//! Verified statically via read-only disassembly against retail AMD64
//! `windows.storage.dll` `10.0.26100.863` (ImageBase `0x180000000`) and matching
//! public `Windows.Storage.pdb` (CodeView GUID `{3D78230D-F041-182A-BEE0-3363FBB75385}`),
//! plus retail `shell32.dll` (`{097E6A6C-9A16-D5B2-955E-4DDB47CF9BC4}`):
//!
//! 1. `CheckSmartScreenWithAltFile(IShellItem *psi, LPCWSTR pszAltFile, LPCWSTR pszSource, IUnknown *punkSite, IAssociationElement *pae, BOOL fForcePrompt)`
//!    (`0x1b75c0..0x1b7770`):
//!    - Calls `ShouldInvokeSmartScreen(punkSite, pae)` (`0x1a9008..0x1a90ca`):
//!      - `IUnknown_ServiceExists(punkSite, SID_ExecuteNoZoneChecks)` (`{d9fd6033-72f7-4763-bc7d-c03713d7d1c5}`)
//!        -> returns `S_OK` when present.
//!      - `GetEnvironmentVariableW(L"SEE_MASK_NOZONECHECKS", buf, 16)` equal to `"1"`
//!        (case-insensitive) -> returns `S_OK`.
//!      - `IAssociationElement::QueryExists` (slot 6, `+0x30`) with `AQ_DIRECT`
//!        (`0x010f0000`) and `L"NoSmartScreen"` -> returns `S_OK` when `>= 0`.
//!    - Calls `IsFileOrSymLink(psi)` (`0x1b8a10..0x1b8a75`):
//!      - `IShellItem::GetAttributes(0x60400000, &attrs)` (slot 6, `+0x30`):
//!        requires `SFGAO_FILESYSTEM (0x40000000)` and (`!SFGAO_FOLDER (0x20000000)`
//!        or `SFGAO_STREAM (0x00400000)`), else returns `S_OK`.
//!    - Calls `IShellItem::GetDisplayName(SIGDN_FILESYSPATH = 0x80058000, &pszFile)`
//!      (slot 5, `+0x28`), propagating any negative `HRESULT`.
//!    - Calls `ZoneCheckFile(punkSite, pszFile, pszSource, pae, fForcePrompt ? 1 : 0, &hr)`
//!      (`0x34aeac..0x34b14b`):
//!      - `shlwapi!ZoneCheckUrlExW` (`#231`) with `URLACTION_SHELL_EXECUTE_HIGHRISK`
//!        (`0x1806`) and flags `0x1403`. Masks `policy &= 0xf`.
//!      - `URLPOLICY_ALLOW (0)` -> `TRYRESULT_ALLOW (2)`, `*phr = S_OK`.
//!      - `URLPOLICY_DISALLOW (3)` -> `AssocIsDangerous(PathFindExtensionW(path))`:
//!        dangerous -> `*phr = 0xfffffffe`, `TRYRESULT_NONE (0)`; safe -> `*phr = S_OK`,
//!        `TRYRESULT_PROMPT (1)`.
//!      - `URLPOLICY_QUERY (1)` -> sets flag bit `0x2` (`SAFE_OPEN_FLAG_CHECK_PROMPT`),
//!        and when `AppReputationService` is unregistered (`0x34b019`), resolves parent
//!        `HWND` via `IUnknown_GetParentWindow(punkSite)` (`0x1b533c`) and invokes
//!        `shdocvw!SafeOpenPromptForShellExec` (`#228`), mapping `0`/`120` -> `S_OK`,
//!        `0x4c7` -> `0x800704c7`, `0x11ce` -> `0x800711ce`, other -> `0xfffffffe`.
//!    - When `pszAltFile != NULL` and (`try_result == 2` or (`hr >= 0` and
//!      `IsWindowsLockdownDangerousExtensionValidationOn()`)), runs a second
//!      `ZoneCheckFile` pass on `pszAltFile`.
//!
//! 2. `PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(LPCWSTR pszNtPath, HANDLE hToken, BOOL *pfContained, BOOL *pfOut2)`
//!    (`0x29250..0x29848`):
//!    - Zeroes `*pfContained` and `*pfOut2`.
//!    - Initializes `CapturedCallerContext(hToken)` (`0x02b84c`): verifies current
//!      effective token integrity bucket `>= 2` (`SECURITY_MANDATORY_MEDIUM_RID`,
//!      else `E_ACCESSDENIED`), validates and duplicates `hToken` (`0x02a7e8`).
//!    - Iterates the 11 manifested known folder GUIDs (`0x0296a2..0x029747`):
//!      `PicturesLibrary`, `MusicLibrary`, `VideosLibrary`, `DocumentsLibrary`,
//!      `SkyDrive`, `OEMPublicDataFolder`, `EnterpriseDataFolder`, `Objects3D`,
//!      `AppCaptures`, `RecordedCalls`, `Screenshots`.
//!    - `CKnownFoldersStaticsBrokered::GetKnownShellItem` (`0x061ba4`): permits
//!      tokens with `GetIntegrityLevel() >= 2` (`0x061ce1`); Low-IL/AppContainer
//!      tokens without package capability SIDs receive `E_ACCESSDENIED` and are
//!      skipped (`0x02939e`).
//!    - For each accessible folder (and library backing locations), resolves its
//!      NT device path via `CreateFileW` + `GetFinalPathNameByHandleW(..., VOLUME_NAME_NT=2)`
//!      (`0x2da304`) and tests `StrStrW(pszNtPath, folderNtPath) != NULL` (`0x2da283`).
//!
//! 3. `QueryStorageAccess_FullTrustCaller_ForToken(HANDLE hToken, LPCWSTR pszPath, BOOL *pfHasAccess)`
//!    (`0x338990..0x338ac4`):
//!    - Zeroes `*pfHasAccess`.
//!    - Initializes `CapturedCallerContext(hToken)` (`0x02b84c`) and
//!      `CApplicationPathAccess` (`0x0a77c0`).
//!    - `CApplicationPathAccess::_CheckPathAccess` (`0x220854`): grants access
//!      (`*pfHasAccess = TRUE`, `S_OK`) when target token `GetIntegrityLevel() >= 2`
//!      (`0x2208f5..0x220ba3`, non-AppContainer). For low integrity, check
//!      cached denials and capability-authorized direct folders (see `library`).
//!
//! # Hardening invariants
//! - All caller COM interfaces (`psi`, `punkSite`, `pae`) and callback-returned
//!   interfaces are pinned with [`MethodWatch`] and revalidated before every
//!   callout (including `Release` via `GuardedCom`), with zero host stack or
//!   unvalidated pointers passed across callbacks.
//! - All callback buffers and origin-claim payloads are staged in non-guest-freeable
//!   [`ProcessView`] blocks; caller string inputs are bounded and watched via
//!   [`InputWatch`]; caller `BOOL*` outputs use guarded [`OutputSpan`] publication.
//! - Zone policy checks fail closed on absent, non-DWORD, unsupported, or
//!   malformed policy/path outcomes (never defaulting unwritten policy to allow).
//! - Claimed known folders and `.library-ms` targets require verified guest
//!   directory backing (`checked_host`, `symlink_metadata().is_dir()`,
//!   `FILE_ATTRIBUTE_DIRECTORY`, no reparse point) and anchored NT-path boundary
//!   matching (no substring or `..` traversal spoofing).
//! - Token checks enforce handle rights (`prepare_token_duplicate`), impersonation
//!   level, integrity bucket, non-AppContainer, non-restricted, and non-deny-only
//!   verified `TokenUser` identity.
//!
//! # Intentionally omitted exports (verified no genuine guest-local positive path)
//! - `AssocShouldProcessUseAppToAppLaunching` (`#92`, `0x335f10`): COMDAT-folded with
//!   `GetTrustLevel` (`and dword ptr [rdx], 0; xor eax, eax; ret`); zero callers and
//!   zero positive path in retail `10.0.26100.863`.
//! - `STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandleAndSecondaryStreamName`
//!   (`#548`/`#897`, `0x339440`): unconditionally returns `E_NOTIMPL` (`0x80004001`).
//! - `QueryStorageAccess_FullTrustCaller_ForPackage`, `GrantPathAccess_FullTrustCaller_ForPackage`,
//!   `GrantWorkingDirectoryAccess_FullTrustCaller_ForPackage`, `GetSystemPersistedStorageItemList`,
//!   `STORAGE_GetSystemPersistedStorageItemList`, `GetSystemPersistedStorageItemListForUser`,
//!   `Storage_Internal_GetAccessListForPackage`: require registered MSIX packages
//!   (`FindPackagesByPackageFamily` / non-null `PackageFamilyName` at `0x2200c0`);
//!   zero MSIX packages exist in `win32-rt` and identity is never fabricated.
//! - `BrokerAppSiloShellItemsFor{ApplicationUserModelId,PackageFamilyName}` and
//!   `StateRepoVerbsCache_*`: require `Windows.Internal.StateRepository` / AppSilo tokens.
//! - `Global_WindowsStorage_Untyped_MountPoint`: private C++ state.

mod library;
pub use library::DataAccessCaches_InvalidateForLibrary;
pub(in crate::misc) use library::{is_library_file, LIBRARY_FOLDER};

use crate::advapi32::{
    prepare_token_duplicate, GetTokenInformation, OpenProcessToken, OpenThreadToken,
};
use crate::com::{guid, Guid, IID_IUnknown};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::file::{
    CreateFileW, GetFileInformationByHandle, GetFinalPathNameByHandleW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT,
};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::process::GetEnvironmentVariableW;
use crate::kernel32::threads::CloseHandle;
use crate::misc::combase::interface::{InputWatch, MethodWatch};
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::oleaut32::marshal::check;
use crate::misc::shell32::{checked_host, PathFindExtensionW, SHGetKnownFolderPath};
use crate::misc::shlwapi::AssocIsDangerous;
use crate::misc::wldp::WldpQueryPolicySettingEnabled2;
use crate::strings::to_wide_z;
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_PATH_NOT_FOUND,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT, HWND,
    INVALID_HANDLE_VALUE, LPCWSTR, LPVOID, S_FALSE, S_OK, TRUE,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::io::Read;
use std::mem::size_of;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::{null, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
const HRESULT_E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const HRESULT_ERROR_CANCELLED: HRESULT = 0x8007_04C7u32 as HRESULT;
const HRESULT_ERROR_CONTENT_BLOCKED: HRESULT = 0x8007_11CEu32 as HRESULT;
const HRESULT_ZONE_BLOCKED: HRESULT = 0xFFFF_FFFEu32 as HRESULT;

const ERROR_NO_TOKEN: u32 = 1008; // 0x3f0
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346; // 0x542
const ERROR_BAD_TOKEN_TYPE: u32 = 1349; // 0x545
const ERROR_CANCELLED: u32 = 0x04C7;
const ERROR_CONTENT_BLOCKED: u32 = 0x11CE;

const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_IMPERSONATE: u32 = 0x0004;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ACCESS_DUP_IMP_QUERY: u32 = TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY;

const TOKEN_USER_CLASS: u32 = 1;
const TOKEN_TYPE_CLASS: u32 = 8;
const TOKEN_IMPERSONATION_LEVEL_CLASS: u32 = 9;
const TOKEN_INTEGRITY_LEVEL_CLASS: u32 = 25;
const TOKEN_IS_APP_CONTAINER_CLASS: u32 = 29;
const TOKEN_IS_RESTRICTED_CLASS: u32 = 40;

const TOKEN_PRIMARY: u32 = 1;
const TOKEN_IMPERSONATION: u32 = 2;
const SECURITY_IMPERSONATION: u32 = 2;

const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x0000_0010;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;

const SECURITY_MANDATORY_LOW_RID: u32 = 0x1000;
const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;
const SECURITY_MANDATORY_HIGH_RID: u32 = 0x3000;
const SECURITY_MANDATORY_SYSTEM_RID: u32 = 0x4000;
const SECURITY_MANDATORY_PROTECTED_PROCESS_RID: u32 = 0x5000;

const SFGAO_STREAM: u32 = 0x0040_0000;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
const SFGAO_FILE_OR_SYMLINK_MASK: u32 = SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

const AQ_DIRECT: u32 = 0x010F_0000;

const URLACTION_SHELL_EXECUTE_HIGHRISK: u32 = 0x1806;
const ZONE_CHECK_FLAGS: u32 = 0x1403;
const URLPOLICY_ALLOW: u32 = 0;
const URLPOLICY_QUERY: u32 = 1;
const URLPOLICY_DISALLOW: u32 = 3;
const URLPOLICY_UNWRITTEN_SENTINEL: u32 = u32::MAX;

const SAFE_OPEN_FLAG_CHECK_PROMPT: u32 = 0x2;
const ORIGIN_CLAIM_FLAG_BASE: u32 = 0x1;
const ORIGIN_CLAIM_FLAG_DANGEROUS_FALLBACK: u32 = 0x4;
const ORIGIN_CLAIM_FLAG_CHECKED: u32 = 0x80;
const PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM: u64 = 0x0002_0011;
const ORIGIN_CLAIM_PATH_CHARS: usize = 260;

const TRYRESULT_NONE: u32 = 0;
const TRYRESULT_PROMPT: u32 = 1;
const TRYRESULT_ALLOW: u32 = 2;

const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_SHARE_ALL: u32 = 0x0007;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const VOLUME_NAME_NT: u32 = 2;

const MAX_WIDE_SCAN: usize = 32_768;
const MAX_SITE_CHAIN: usize = 16;
const MAX_REENTRANCY_DEPTH: u8 = 8;
const MAX_TOKEN_INFO_BYTES: usize = 4096;
const MAX_LIBRARY_XML_BYTES: usize = 64 * 1024;
const MAX_LIBRARY_URLS: usize = 64;

/// Verified retail `SID_ExecuteNoZoneChecks` (`windows.storage.dll` `0x6cbe18`).
const SID_EXECUTE_NO_ZONE_CHECKS: Guid = guid("d9fd6033-72f7-4763-bc7d-c03713d7d1c5");
const IID_ISERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IOLE_WINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
const IID_ISHELL_VIEW: Guid = guid("000214e3-0000-0000-c000-000000000046");
const IID_IINTERNET_SECURITY_MGR_SITE: Guid = guid("79eac9ed-baf9-11ce-8c82-00aa004ba90b");
const IID_PROCESS_CREATION_PROPERTIES: Guid = guid("a8cfdc36-0812-41e8-822a-0b69e430a412");

// Direct manifested known folders from retail `0x0296a2..0x029747`.
const DIRECT_MANIFESTED_FOLDERS: [Guid; 7] = [
    guid("a52bba46-e9e1-435f-b3d9-28daa648c0f6"), // FOLDERID_SkyDrive
    guid("da270baa-3484-479c-a434-04988bdf0853"), // FOLDERID_OEMPublicDataFolder
    guid("746780ae-10fc-488f-89f6-88b750121375"), // FOLDERID_EnterpriseDataFolder
    guid("31c0dd25-9439-4f12-bf41-7ff4eda38722"), // FOLDERID_Objects3D
    guid("edc0fe71-98d8-4f4a-b920-c8dc133cb165"), // FOLDERID_AppCaptures
    guid("2f8b40c2-83ed-48ee-b383-a1f157ec6f9a"), // FOLDERID_RecordedCalls
    guid("b7bede81-df94-4682-a7d8-57a52620b86f"), // FOLDERID_Screenshots
];

// Default user + public backing folders for the 4 manifested libraries in `0x0296a2..0x0296dc`:
// PicturesLibrary, MusicLibrary, VideosLibrary, DocumentsLibrary.
const LIBRARY_BACKING_FOLDERS: [(&str, [Guid; 2]); 4] = [
    (
        "Pictures.library-ms",
        [
            guid("33e28130-4e1e-4676-835a-98395c3bc3bb"), // FOLDERID_Pictures
            guid("b6ebfb86-6907-413c-9af7-4fc2abf07cc5"), // FOLDERID_PublicPictures
        ],
    ),
    (
        "Music.library-ms",
        [
            guid("4bd8d571-6d19-48d3-be97-422220080e43"), // FOLDERID_Music
            guid("3214fab5-9757-4298-bb61-92a9deaa44ff"), // FOLDERID_PublicMusic
        ],
    ),
    (
        "Videos.library-ms",
        [
            guid("18989b1d-99b5-455b-841c-ab7c74e4ddfc"), // FOLDERID_Videos
            guid("2400183a-6185-49fb-a2d8-4a392a602ba3"), // FOLDERID_PublicVideos
        ],
    ),
    (
        "Documents.library-ms",
        [
            guid("fdd39ad0-238f-46af-adb4-6c85480369c7"), // FOLDERID_Documents
            guid("ed4824af-dce4-45a8-81e2-fc7965083634"), // FOLDERID_PublicDocuments
        ],
    ),
];

const FOLDERID_ROAMING_APPDATA: Guid = guid("3eb685db-65f9-4cf6-a03a-e3ef65729f3d");

const ORIGIN_CLAIM_BYTES: usize = size_of::<u32>() + ORIGIN_CLAIM_PATH_CHARS * size_of::<u16>();
const _: () = assert!(ORIGIN_CLAIM_BYTES == 0x20c);

type ZoneCheckUrlExWFn =
    unsafe extern "win64" fn(LPCWSTR, *mut u8, u32, *mut u8, u32, u32, u32, LPVOID) -> HRESULT;
type SafeOpenPromptFn = unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, *mut c_void) -> u32;

thread_local! {
    static REENTRANCY_DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    #[inline]
    fn enter() -> Option<Self> {
        REENTRANCY_DEPTH
            .try_with(|cell| {
                let depth = cell.get();
                if depth >= MAX_REENTRANCY_DEPTH {
                    return None;
                }
                cell.set(depth + 1);
                Some(Self)
            })
            .ok()
            .flatten()
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        let _ = REENTRANCY_DEPTH.try_with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Owned COM interface pinned by [`MethodWatch`] (which must always include
/// slot 2 `IUnknown::Release`). Releases only if the pinned identity and
/// `Release` target remain intact.
struct GuardedCom<const N: usize> {
    ptr: *mut c_void,
    watch: MethodWatch<N>,
}

impl<const N: usize> GuardedCom<N> {
    unsafe fn adopt(ptr: *mut c_void, slots: [usize; N]) -> Result<Self, HRESULT> {
        let watch = MethodWatch::capture(ptr, slots)?;
        Ok(Self { ptr, watch })
    }
}

impl<const N: usize> Drop for GuardedCom<N> {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.watch.target(2) {
                let _ = crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn writable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, true).is_ok())
}

unsafe fn read_wide_watched_inner(
    ptr: LPCWSTR,
    with_nul: bool,
) -> Result<Option<(Vec<u16>, InputWatch)>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let heap_limit = crate::heap::size(ptr.cast_mut().cast()).map(|n| n / 2);
    let max_units = heap_limit.map_or(MAX_WIDE_SCAN, |u| u.min(MAX_WIDE_SCAN));
    if max_units == 0 {
        return Err(E_POINTER);
    }
    match read_terminated_bytes::<2>(ptr as usize, max_units) {
        Ok(bytes) => {
            let total_bytes = bytes.len().checked_add(2).ok_or(E_INVALIDARG)?;
            let watch = InputWatch::capture(ptr as usize, total_bytes)?;
            let mut units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            if with_nul {
                units.push(0);
            }
            Ok(Some((units, watch)))
        }
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            if heap_limit.is_some_and(|u| u < MAX_WIDE_SCAN) {
                Err(E_POINTER)
            } else {
                Err(E_INVALIDARG)
            }
        }
        Err(_) => Err(E_POINTER),
    }
}

unsafe fn read_wide_opt_watched(ptr: LPCWSTR) -> Result<Option<(Vec<u16>, InputWatch)>, HRESULT> {
    read_wide_watched_inner(ptr, true)
}

unsafe fn read_wide_units_no_nul_watched(
    ptr: LPCWSTR,
) -> Result<Option<(Vec<u16>, InputWatch)>, HRESULT> {
    read_wide_watched_inner(ptr, false)
}

unsafe fn guarded_qi<const M: usize, const N: usize>(
    obj: *mut c_void,
    obj_watch: &MethodWatch<M>,
    iid: &Guid,
    out_slots: [usize; N],
) -> Result<Option<GuardedCom<N>>, HRESULT> {
    let qi = obj_watch.target(0)?;
    let Some(stage) = ProcessView::new(size_of::<Guid>() + size_of::<*mut c_void>()) else {
        return Err(E_OUTOFMEMORY);
    };
    let base = stage.as_ptr().cast::<u8>();
    let iid_ptr = base.cast::<Guid>();
    let out_ptr = base.add(size_of::<Guid>()).cast::<*mut c_void>();
    iid_ptr.write_unaligned(*iid);
    out_ptr.write_unaligned(null_mut());
    let hr = crate::call_guest8(
        qi,
        obj as u64,
        iid_ptr as u64,
        out_ptr as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Ok(None);
    }
    let iface = out_ptr.read_unaligned();
    if iface.is_null() {
        return Ok(None);
    }
    GuardedCom::adopt(iface, out_slots).map(Some)
}

// ============================================================================
// Token identity verification
// ============================================================================

struct TokenIdentity {
    integrity_bucket: u32,
    is_app_container: bool,
    is_restricted: bool,
    user_sid: Vec<u8>,
    user_deny_only: bool,
}

unsafe fn query_token_u32(token: HANDLE, class: u32) -> Result<u32, HRESULT> {
    let mut val: u32 = 0;
    let mut ret_len: u32 = 0;
    if GetTokenInformation(
        token,
        class,
        (&mut val as *mut u32).cast::<u8>(),
        4,
        &mut ret_len,
    ) == FALSE
    {
        let err = crate::teb::last_error();
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    if ret_len != 4 {
        return Err(E_FAIL);
    }
    Ok(val)
}

unsafe fn query_token_var(token: HANDLE, class: u32, min_bytes: usize) -> Result<Vec<u8>, HRESULT> {
    let mut needed: u32 = 0;
    let ok = GetTokenInformation(token, class, null_mut(), 0, &mut needed);
    let err = crate::teb::last_error();
    if ok != FALSE
        || err != ERROR_INSUFFICIENT_BUFFER
        || (needed as usize) < min_bytes
        || (needed as usize) > MAX_TOKEN_INFO_BYTES
    {
        return Err(if err != 0 && err != ERROR_INSUFFICIENT_BUFFER {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned: u32 = 0;
    if GetTokenInformation(token, class, buf.as_mut_ptr(), needed, &mut returned) == FALSE {
        let err = crate::teb::last_error();
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    if (returned as usize) < min_bytes || (returned as usize) > buf.len() {
        return Err(E_FAIL);
    }
    buf.truncate(returned as usize);
    Ok(buf)
}

unsafe fn extract_sid_and_attrs(buf: &[u8]) -> Result<(&[u8], u32), HRESULT> {
    if buf.len() < 24 {
        return Err(E_FAIL);
    }
    let sid_ptr = buf.as_ptr().cast::<*const u8>().read_unaligned();
    let attrs = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let base = buf.as_ptr() as usize;
    let end = base.checked_add(buf.len()).ok_or(E_FAIL)?;
    let sid_addr = sid_ptr as usize;
    if sid_ptr.is_null() || sid_addr < base || sid_addr.saturating_add(12) > end {
        return Err(E_FAIL);
    }
    let sid = &buf[sid_addr - base..];
    let rev = sid[0];
    let sub_count = sid[1] as usize;
    if rev != 1 || sub_count == 0 || sub_count > 15 {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    let sid_len = 8 + sub_count * 4;
    if sid.len() < sid_len {
        return Err(E_FAIL);
    }
    Ok((&sid[..sid_len], attrs))
}

/// Retail `windows.storage.dll` integrity bucket (`0x02bb44` -> `0x02bc04`):
/// 0 = Untrusted (<0x1000), 1 = Low (0x1000..0x1fff), 2 = Medium (0x2000..0x2fff),
/// 3 = High (0x3000..0x3fff), 4 = System (0x4000..0x4fff), 5 = Protected (>=0x5000).
unsafe fn token_integrity_bucket(token: HANDLE) -> Result<u32, HRESULT> {
    let buf = query_token_var(token, TOKEN_INTEGRITY_LEVEL_CLASS, 28)?;
    let (sid, attrs) = extract_sid_and_attrs(&buf)?;
    if (attrs & SE_GROUP_INTEGRITY) == 0
        || sid[1] != 1
        || sid.len() < 12
        || sid[2..8] != [0, 0, 0, 0, 0, 16]
    {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    let rid = u32::from_le_bytes([sid[8], sid[9], sid[10], sid[11]]);
    let level = if rid < SECURITY_MANDATORY_LOW_RID {
        0
    } else if rid < SECURITY_MANDATORY_MEDIUM_RID {
        1
    } else if rid < SECURITY_MANDATORY_HIGH_RID {
        2
    } else if rid < SECURITY_MANDATORY_SYSTEM_RID {
        3
    } else if rid < SECURITY_MANDATORY_PROTECTED_PROCESS_RID {
        4
    } else {
        5
    };
    Ok(level)
}

unsafe fn query_token_user(token: HANDLE) -> Result<(Vec<u8>, bool), HRESULT> {
    let buf = query_token_var(token, TOKEN_USER_CLASS, 28)?;
    let (sid, attrs) = extract_sid_and_attrs(&buf)?;
    Ok((sid.to_vec(), (attrs & SE_GROUP_USE_FOR_DENY_ONLY) != 0))
}

unsafe fn inspect_token_identity(token: HANDLE) -> Result<TokenIdentity, HRESULT> {
    let integrity_bucket = token_integrity_bucket(token)?;
    let is_app_container = query_token_u32(token, TOKEN_IS_APP_CONTAINER_CLASS)? != 0;
    let is_restricted = query_token_u32(token, TOKEN_IS_RESTRICTED_CLASS)? != 0;
    let (user_sid, user_deny_only) = query_token_user(token)?;
    Ok(TokenIdentity {
        integrity_bucket,
        is_app_container,
        is_restricted,
        user_sid,
        user_deny_only,
    })
}

/// Open caller's effective access token (thread impersonation first, fallback to
/// process token on `ERROR_NO_TOKEN`), matching retail `0x02acfc`.
unsafe fn open_caller_effective_token() -> Result<OwnedHandle, HRESULT> {
    let mut tok: HANDLE = null_mut();
    if OpenThreadToken(
        crate::handles::CURRENT_THREAD,
        TOKEN_ACCESS_DUP_IMP_QUERY,
        TRUE,
        &mut tok,
    ) != FALSE
    {
        return Ok(OwnedHandle(tok));
    }
    let err = crate::teb::last_error();
    if err != ERROR_NO_TOKEN {
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    if OpenProcessToken(
        crate::handles::CURRENT_PROCESS,
        TOKEN_ACCESS_DUP_IMP_QUERY,
        &mut tok,
    ) == FALSE
    {
        let perr = crate::teb::last_error();
        return Err(if perr != 0 {
            hresult_from_win32(perr)
        } else {
            E_FAIL
        });
    }
    Ok(OwnedHandle(tok))
}

/// Retail `CapturedCallerContext::DupeAsImpersonationToken` (`0x02a7e8`).
/// Uses `prepare_token_duplicate` so handle access rights (`TOKEN_DUPLICATE`,
/// `TOKEN_QUERY`, plus `TOKEN_IMPERSONATE` on impersonation tokens), token
/// type, and impersonation level are strictly enforced without widening.
unsafe fn dupe_as_impersonation_token(h_token: HANDLE) -> Result<OwnedHandle, HRESULT> {
    if h_token.is_null() {
        return Err(hresult_from_win32(ERROR_INVALID_HANDLE));
    }
    let tok_type = query_token_u32(h_token, TOKEN_TYPE_CLASS)?;
    let required_access = match tok_type {
        TOKEN_IMPERSONATION => {
            let imp_level = query_token_u32(h_token, TOKEN_IMPERSONATION_LEVEL_CLASS)?;
            if imp_level < SECURITY_IMPERSONATION {
                return Err(hresult_from_win32(ERROR_BAD_IMPERSONATION_LEVEL));
            }
            TOKEN_ACCESS_DUP_IMP_QUERY
        }
        TOKEN_PRIMARY => TOKEN_DUPLICATE | TOKEN_QUERY,
        _ => return Err(hresult_from_win32(ERROR_BAD_TOKEN_TYPE)),
    };
    let commit = prepare_token_duplicate(
        h_token,
        required_access,
        Some(SECURITY_IMPERSONATION),
        false,
        TOKEN_IMPERSONATION,
    )
    .map_err(hresult_from_win32)?;
    Ok(OwnedHandle(commit()))
}

enum StorageTarget {
    FullTrust,
    Low(OwnedHandle),
    Denied,
}

/// Retail `CapturedCallerContext::RuntimeClassInitialize(HANDLE)` (`0x02b84c`):
/// enforces full-trust caller identity (Medium+ IL, non-AppContainer, non-restricted,
/// non-deny-only user SID), validates and duplicates target `h_token`, and returns
/// the checked duplicate for any subsequent low-integrity capability checks.
unsafe fn capture_full_trust_token_context(h_token: HANDLE) -> Result<StorageTarget, HRESULT> {
    let caller_tok = open_caller_effective_token()?;
    let caller_dup = dupe_as_impersonation_token(caller_tok.0)?;
    let caller_id = inspect_token_identity(caller_dup.0)?;
    if caller_id.integrity_bucket < 2
        || caller_id.is_app_container
        || caller_id.is_restricted
        || caller_id.user_deny_only
    {
        return Err(HRESULT_E_ACCESSDENIED);
    }

    let target_dup = dupe_as_impersonation_token(h_token)?;
    let target_id = inspect_token_identity(target_dup.0)?;
    if target_id.is_app_container || target_id.is_restricted
        || target_id.user_deny_only || target_id.user_sid != caller_id.user_sid
    {
        return Ok(StorageTarget::Denied);
    }
    Ok(match target_id.integrity_bucket {
        0 => StorageTarget::Denied,
        1 => StorageTarget::Low(target_dup),
        _ => StorageTarget::FullTrust,
    })
}

// ============================================================================
// 1. CheckSmartScreenWithAltFile (Win11 #146, RVA 0x1b75c0)
// ============================================================================

unsafe fn is_lockdown_policy_enabled(setting_name: &str) -> bool {
    let wide = to_wide_z(setting_name);
    let mut enabled: BOOL = FALSE;
    WldpQueryPolicySettingEnabled2(wide.as_ptr(), &mut enabled) >= 0 && enabled != FALSE
}

unsafe fn should_invoke_smart_screen(
    punk_site: *mut c_void,
    site_watch: Option<&MethodWatch<1>>,
    pae: *mut c_void,
    pae_watch: Option<&MethodWatch<1>>,
) -> Result<bool, HRESULT> {
    // 1. Check SID_ExecuteNoZoneChecks via guarded IServiceProvider::QueryService on punk_site.
    if let Some(site_w) = site_watch {
        if let Some(provider) = guarded_qi(punk_site, site_w, &IID_ISERVICE_PROVIDER, [2, 3])? {
            let Some(stage) = ProcessView::new(size_of::<Guid>() * 2 + size_of::<*mut c_void>())
            else {
                return Err(E_OUTOFMEMORY);
            };
            let base = stage.as_ptr().cast::<u8>();
            let sid_ptr = base.cast::<Guid>();
            let iid_ptr = base.add(size_of::<Guid>()).cast::<Guid>();
            let out_ptr = base.add(size_of::<Guid>() * 2).cast::<*mut c_void>();
            sid_ptr.write_unaligned(SID_EXECUTE_NO_ZONE_CHECKS);
            iid_ptr.write_unaligned(IID_IUnknown);
            out_ptr.write_unaligned(null_mut());
            let query_service = provider.watch.target(3)?;
            let hr = crate::call_guest8(
                query_service,
                provider.ptr as u64,
                sid_ptr as u64,
                iid_ptr as u64,
                out_ptr as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            let svc = out_ptr.read_unaligned();
            drop(provider);
            if hr >= 0 && !svc.is_null() {
                let _svc_guard = GuardedCom::adopt(svc, [2])?;
                return Ok(false);
            }
        }
    }

    // 2. Check environment variable SEE_MASK_NOZONECHECKS == "1".
    let env_name = to_wide_z("SEE_MASK_NOZONECHECKS");
    let mut env_buf = [0u16; 16];
    let env_len = GetEnvironmentVariableW(
        env_name.as_ptr(),
        env_buf.as_mut_ptr(),
        env_buf.len() as u32,
    ) as usize;
    if env_len == 1 && env_buf[0] == b'1' as u16 {
        return Ok(false);
    }

    // 3. Check IAssociationElement::QueryExists(AQ_DIRECT, L"NoSmartScreen") (slot 6).
    if let Some(pae_w) = pae_watch {
        let query_exists = pae_w.target(6)?;
        let extra: Vec<u16> = "NoSmartScreen".encode_utf16().collect();
        let Some(stage) = ProcessView::wide(&extra) else {
            return Err(E_OUTOFMEMORY);
        };
        let hr = crate::call_guest8(
            query_exists,
            pae as u64,
            AQ_DIRECT as u64,
            stage.as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 {
            return Ok(false);
        }
    }

    Ok(true)
}

enum SiteNode<'a> {
    Borrowed(*mut c_void, &'a MethodWatch<1>),
    Owned(&'a GuardedCom<2>),
}

impl<'a> SiteNode<'a> {
    fn ptr(&self) -> *mut c_void {
        match *self {
            Self::Borrowed(p, _) => p,
            Self::Owned(g) => g.ptr,
        }
    }

    unsafe fn qi<const N: usize>(
        &self,
        iid: &Guid,
        out_slots: [usize; N],
    ) -> Result<Option<GuardedCom<N>>, HRESULT> {
        match *self {
            Self::Borrowed(p, w) => guarded_qi(p, w, iid, out_slots),
            Self::Owned(g) => guarded_qi(g.ptr, &g.watch, iid, out_slots),
        }
    }
}

unsafe fn iunknown_get_parent_window(
    punk_site: *mut c_void,
    site_watch: Option<&MethodWatch<1>>,
) -> Result<HWND, HRESULT> {
    if punk_site.is_null() {
        return Ok(null_mut());
    }
    let Some(root_watch) = site_watch else {
        return Err(E_POINTER);
    };
    let Some(stage) =
        ProcessView::new(size_of::<HWND>() + size_of::<Guid>() + size_of::<*mut c_void>())
    else {
        return Err(E_OUTOFMEMORY);
    };
    let base = stage.as_ptr().cast::<u8>();
    let hwnd_ptr = base.cast::<HWND>();
    let iid_ptr = base.add(size_of::<HWND>()).cast::<Guid>();
    let next_ptr = base
        .add(size_of::<HWND>() + size_of::<Guid>())
        .cast::<*mut c_void>();

    let mut owned_cur: Option<GuardedCom<2>> = None;
    let mut visited = [0usize; MAX_SITE_CHAIN];
    let mut visited_len = 0usize;

    for _ in 0..MAX_SITE_CHAIN {
        let node = match owned_cur.as_ref() {
            Some(g) => SiteNode::Owned(g),
            None => SiteNode::Borrowed(punk_site, root_watch),
        };
        let cur_addr = node.ptr() as usize;
        if visited[..visited_len].contains(&cur_addr) {
            break;
        }
        visited[visited_len] = cur_addr;
        visited_len += 1;

        for win_iid in [IID_IOLE_WINDOW, IID_ISHELL_VIEW, IID_IINTERNET_SECURITY_MGR_SITE] {
            if let Some(win_iface) = node.qi(&win_iid, [2, 3])? {
                let get_window = win_iface.watch.target(3)?;
                hwnd_ptr.write_unaligned(null_mut());
                let hr = crate::call_guest8(
                    get_window,
                    win_iface.ptr as u64,
                    hwnd_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                drop(win_iface);
                if hr >= 0 {
                    return Ok(hwnd_ptr.read_unaligned());
                }
            }
        }

        let Some(ows) = node.qi(&IID_IOBJECT_WITH_SITE, [2, 4])? else {
            break;
        };
        let get_site = ows.watch.target(4)?;
        iid_ptr.write_unaligned(IID_IUnknown);
        next_ptr.write_unaligned(null_mut());
        let hr = crate::call_guest8(
            get_site,
            ows.ptr as u64,
            iid_ptr as u64,
            next_ptr as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        let next = next_ptr.read_unaligned();
        drop(ows);
        if hr < 0 || next.is_null() {
            break;
        }
        let next_guard = GuardedCom::adopt(next, [0, 2])?;
        owned_cur = Some(next_guard);
    }

    Ok(null_mut())
}

unsafe fn deliver_origin_claim(
    punk_site: *mut c_void,
    site_watch: Option<&MethodWatch<1>>,
    dw_flags: u32,
    path_z: &[u16],
) -> Result<(), HRESULT> {
    if punk_site.is_null() {
        return Ok(());
    }
    let Some(site_w) = site_watch else {
        return Err(E_POINTER);
    };
    let Some(p_attr) = guarded_qi(punk_site, site_w, &IID_PROCESS_CREATION_PROPERTIES, [2, 10])?
    else {
        return Ok(());
    };

    let mut claim_flags = ORIGIN_CLAIM_FLAG_BASE;
    if (dw_flags & SAFE_OPEN_FLAG_CHECK_PROMPT) != 0 {
        let ext = PathFindExtensionW(path_z.as_ptr());
        if !ext.is_null() && ext.read_unaligned() != 0 && AssocIsDangerous(ext) != FALSE {
            claim_flags |= ORIGIN_CLAIM_FLAG_DANGEROUS_FALLBACK;
        }
        claim_flags |= ORIGIN_CLAIM_FLAG_CHECKED;
    }

    let Some(claim_view) = ProcessView::new(ORIGIN_CLAIM_BYTES) else {
        return Err(E_OUTOFMEMORY);
    };
    let claim_base = claim_view.as_ptr().cast::<u8>();
    claim_base.cast::<u32>().write_unaligned(claim_flags);
    let path_units = path_z.strip_suffix(&[0]).unwrap_or(path_z);
    let copy_len = path_units.len().min(ORIGIN_CLAIM_PATH_CHARS - 1);
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(
            path_units.as_ptr(),
            claim_base.add(4).cast::<u16>(),
            copy_len,
        );
    }

    let update_attr = p_attr.watch.target(10)?;
    let _ = crate::call_guest8(
        update_attr,
        p_attr.ptr as u64,
        PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM,
        claim_view.as_ptr() as u64,
        ORIGIN_CLAIM_BYTES as u64,
        0,
        0,
        0,
        0,
    );
    drop(p_attr);
    Ok(())
}

unsafe fn invoke_zone_check_url_ex_w(path_z: &[u16]) -> Result<u32, HRESULT> {
    if path_z.len() <= 1 {
        return Err(E_INVALIDARG);
    }
    let Some(raw_fn) = crate::lookup_ordinal("shlwapi.dll", 231) else {
        return Err(E_FAIL);
    };
    let zone_check: ZoneCheckUrlExWFn = std::mem::transmute(raw_fn);
    let path_bytes = path_z
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or(E_INVALIDARG)?;
    let total = 16usize.checked_add(path_bytes).ok_or(E_INVALIDARG)?;
    let Some(stage) = ProcessView::new(total) else {
        return Err(E_OUTOFMEMORY);
    };
    let base = stage.as_ptr().cast::<u8>();
    let policy_ptr = base.cast::<u32>();
    let context_ptr = base.add(8).cast::<u32>();
    let url_ptr = base.add(16).cast::<u16>();
    policy_ptr.write_unaligned(URLPOLICY_UNWRITTEN_SENTINEL);
    context_ptr.write_unaligned(0);
    std::ptr::copy_nonoverlapping(path_z.as_ptr(), url_ptr, path_z.len());
    let hr = zone_check(
        url_ptr,
        policy_ptr.cast::<u8>(),
        4,
        context_ptr.cast::<u8>(),
        4,
        URLACTION_SHELL_EXECUTE_HIGHRISK,
        ZONE_CHECK_FLAGS,
        null_mut(),
    );
    let raw_policy = policy_ptr.read_unaligned();
    if raw_policy == URLPOLICY_UNWRITTEN_SENTINEL {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    match raw_policy {
        URLPOLICY_ALLOW if hr == S_OK => Ok(URLPOLICY_ALLOW),
        URLPOLICY_DISALLOW if hr == S_FALSE || hr == S_OK => Ok(URLPOLICY_DISALLOW),
        URLPOLICY_QUERY if hr == E_FAIL || hr >= 0 => Ok(URLPOLICY_QUERY),
        _ => Err(if hr < 0 { hr } else { E_FAIL }),
    }
}

unsafe fn invoke_safe_open_prompt(
    hwnd: HWND,
    path_z: &[u16],
    source_z: Option<&[u16]>,
    dw_flags: u32,
) -> Result<u32, HRESULT> {
    let Some(raw_fn) = crate::lookup_ordinal("shdocvw.dll", 228) else {
        return Err(E_FAIL);
    };
    let safe_open: SafeOpenPromptFn = std::mem::transmute(raw_fn);
    let path_bytes = path_z
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or(E_INVALIDARG)?;
    let src_bytes = match source_z {
        Some(s) => s.len().checked_mul(size_of::<u16>()).ok_or(E_INVALIDARG)?,
        None => 0,
    };
    let total = path_bytes.checked_add(src_bytes).ok_or(E_INVALIDARG)?.max(2);
    let Some(stage) = ProcessView::new(total) else {
        return Err(E_OUTOFMEMORY);
    };
    let base = stage.as_ptr().cast::<u8>();
    let path_ptr = base.cast::<u16>();
    std::ptr::copy_nonoverlapping(path_z.as_ptr(), path_ptr, path_z.len());
    let src_ptr = if let Some(src) = source_z {
        let p = base.add(path_bytes).cast::<u16>();
        std::ptr::copy_nonoverlapping(src.as_ptr(), p, src.len());
        p as LPCWSTR
    } else {
        null()
    };
    // Pass NULL for punkSite so shdocvw!#228 performs only pure file/extension
    // evaluation; caller-site origin-claim delivery runs via our MethodWatch +
    // ProcessView path below.
    Ok(safe_open(hwnd, path_ptr, src_ptr, dw_flags, null_mut()))
}

unsafe fn zone_check_file(
    punk_site: *mut c_void,
    site_watch: Option<&MethodWatch<1>>,
    path_z: &[u16],
    source_z: Option<&[u16]>,
    mut dw_flags: u32,
) -> Result<(u32, HRESULT), HRESULT> {
    let mut policy = invoke_zone_check_url_ex_w(path_z)?;
    if policy == URLPOLICY_QUERY {
        dw_flags |= SAFE_OPEN_FLAG_CHECK_PROMPT;
    } else if is_lockdown_policy_enabled("WindowsLockdownDangerousExtensionValidation") {
        policy = URLPOLICY_QUERY;
    }

    match policy {
        URLPOLICY_ALLOW => Ok((TRYRESULT_ALLOW, S_OK)),
        URLPOLICY_DISALLOW => {
            let ext = PathFindExtensionW(path_z.as_ptr());
            if !ext.is_null() && AssocIsDangerous(ext) != FALSE {
                Ok((TRYRESULT_NONE, HRESULT_ZONE_BLOCKED))
            } else {
                Ok((TRYRESULT_PROMPT, S_OK))
            }
        }
        URLPOLICY_QUERY => {
            let hwnd = iunknown_get_parent_window(punk_site, site_watch)?;
            let win_err = invoke_safe_open_prompt(hwnd, path_z, source_z, dw_flags)?;
            match win_err {
                0 => {
                    deliver_origin_claim(punk_site, site_watch, dw_flags, path_z)?;
                    Ok((TRYRESULT_PROMPT, S_OK))
                }
                ERROR_CANCELLED => Ok((TRYRESULT_NONE, HRESULT_ERROR_CANCELLED)),
                ERROR_CONTENT_BLOCKED => Ok((TRYRESULT_NONE, HRESULT_ERROR_CONTENT_BLOCKED)),
                _ => Ok((TRYRESULT_NONE, HRESULT_ZONE_BLOCKED)),
            }
        }
        _ => Err(E_FAIL),
    }
}

/// `HRESULT WINAPI CheckSmartScreenWithAltFile(IShellItem *psi, LPCWSTR pszAltFile,
/// LPCWSTR pszSource, IUnknown *punkSite, IAssociationElement *pae, BOOL fForcePrompt)`
/// (`windows.storage.dll` Win11 `#146`, RVA `0x1b75c0`).
pub unsafe extern "win64" fn CheckSmartScreenWithAltFile(
    psi: *mut c_void,
    psz_alt_file: LPCWSTR,
    psz_source: LPCWSTR,
    punk_site: *mut c_void,
    pae: *mut c_void,
    f_force_prompt: BOOL,
) -> HRESULT {
    let Some(_depth) = DepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    let alt_file = match read_wide_opt_watched(psz_alt_file) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let source = match read_wide_opt_watched(psz_source) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Pin all supplied caller COM interfaces before any guest callback runs.
    let site_watch = if punk_site.is_null() {
        None
    } else {
        match MethodWatch::capture(punk_site, [0]) {
            Ok(w) => Some(w),
            Err(hr) => return hr,
        }
    };
    let pae_watch = if pae.is_null() {
        None
    } else {
        match MethodWatch::capture(pae, [6]) {
            Ok(w) => Some(w),
            Err(hr) => return hr,
        }
    };
    let psi_watch = if psi.is_null() {
        None
    } else {
        match MethodWatch::capture(psi, [5, 6]) {
            Ok(w) => Some(w),
            Err(hr) => return hr,
        }
    };

    match should_invoke_smart_screen(punk_site, site_watch.as_ref(), pae, pae_watch.as_ref()) {
        Ok(false) => return S_OK,
        Ok(true) => {}
        Err(hr) => return hr,
    }

    let Some(ref psi_watch) = psi_watch else {
        return E_POINTER;
    };
    let Some(stage) = ProcessView::new(16) else {
        return E_OUTOFMEMORY;
    };
    let base = stage.as_ptr().cast::<u8>();
    let attrs_ptr = base.cast::<u32>();
    let name_out_ptr = base.add(8).cast::<*mut u16>();

    // IsFileOrSymLink(psi): GetAttributes(0x60400000, &attrs) (slot 6).
    let get_attrs = match psi_watch.target(6) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    attrs_ptr.write_unaligned(0);
    let attrs_hr = crate::call_guest8(
        get_attrs,
        psi as u64,
        SFGAO_FILE_OR_SYMLINK_MASK as u64,
        attrs_ptr as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if attrs_hr < 0 {
        return S_OK;
    }
    let attrs = attrs_ptr.read_unaligned();
    if (attrs & SFGAO_FILESYSTEM) == 0
        || ((attrs & SFGAO_FOLDER) != 0 && (attrs & SFGAO_STREAM) == 0)
    {
        return S_OK;
    }

    // IShellItem::GetDisplayName(SIGDN_FILESYSPATH = 0x80058000, &pszFile) (slot 5).
    let get_name = match psi_watch.target(5) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    name_out_ptr.write_unaligned(null_mut());
    let name_hr = crate::call_guest8(
        get_name,
        psi as u64,
        SIGDN_FILESYSPATH as u64,
        name_out_ptr as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if name_hr < 0 {
        return name_hr;
    }
    let raw_file = name_out_ptr.read_unaligned();
    if raw_file.is_null() {
        return E_POINTER;
    }
    let file_z = match read_wide_opt_watched(raw_file) {
        Ok(Some((v, watch))) => {
            drop(watch);
            CoTaskMemFree(raw_file.cast());
            v
        }
        Ok(None) => return E_POINTER,
        Err(hr) => return hr,
    };
    if file_z.len() <= 1 {
        return E_INVALIDARG;
    }

    // Verify borrowed caller string inputs were not revoked during callbacks.
    if let Some((_, ref sw)) = source {
        if !sw.live() {
            return E_POINTER;
        }
    }
    if let Some((_, ref aw)) = alt_file {
        if !aw.live() {
            return E_POINTER;
        }
    }

    let source_slice = source.as_ref().map(|(s, _)| s.as_slice());
    let base_flags = if f_force_prompt != FALSE { 1u32 } else { 0u32 };
    let (try_result, mut hr) = match zone_check_file(
        punk_site,
        site_watch.as_ref(),
        &file_z,
        source_slice,
        base_flags,
    ) {
        Ok(pair) => pair,
        Err(e) => return e,
    };

    // Second pass on pszAltFile when supplied and primary file allowed (or lockdown validation on).
    if let Some((ref az, ref aw)) = alt_file {
        if !aw.live() {
            return E_POINTER;
        }
        if let Some((_, ref sw)) = source {
            if !sw.live() {
                return E_POINTER;
            }
        }
        let validation_on =
            is_lockdown_policy_enabled("WindowsLockdownDangerousExtensionValidation");
        if try_result == TRYRESULT_ALLOW || (hr >= 0 && validation_on) {
            let mut alt_flags = base_flags;
            if is_lockdown_policy_enabled("WindowsLockdownDangerousExtensionEnforcement") {
                let ext = PathFindExtensionW(az.as_ptr());
                if !ext.is_null() && AssocIsDangerous(ext) != FALSE {
                    alt_flags |= 4;
                }
            }
            match zone_check_file(punk_site, site_watch.as_ref(), az, source_slice, alt_flags) {
                Ok((_, alt_hr)) => hr = alt_hr,
                Err(e) => return e,
            }
        }
    }

    hr
}

// ============================================================================
// 2. PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage
//    (Win11 #54, Wine #9 + named, RVA 0x29250)
// ============================================================================

fn is_clean_local_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return false;
    }
    if path.chars().any(|c| {
        c.is_control()
            || matches!(c, '/' | '%' | '?' | '*' | '"' | '<' | '>' | '|')
    }) {
        return false;
    }
    let rest = &path[3..];
    if rest.contains(':') {
        return false;
    }
    let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
    if trimmed.is_empty() {
        return false;
    }
    for part in trimmed.split('\\') {
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
    }
    true
}

fn parse_braced_guid(s: &str) -> Option<Guid> {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return None;
    }
    let inner = &b[1..37];
    if inner[8] != b'-' || inner[13] != b'-' || inner[18] != b'-' || inner[23] != b'-' {
        return None;
    }
    let hex = |start: usize, len: usize| -> Option<u64> {
        let mut val = 0u64;
        for &c in &inner[start..start + len] {
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u64,
                b'a'..=b'f' => (c - b'a' + 10) as u64,
                b'A'..=b'F' => (c - b'A' + 10) as u64,
                _ => return None,
            };
            val = (val << 4) | d;
        }
        Some(val)
    };
    let d1 = hex(0, 8)? as u32;
    let d2 = hex(9, 4)? as u16;
    let d3 = hex(14, 4)? as u16;
    let mut d4 = [0u8; 8];
    d4[0] = hex(19, 2)? as u8;
    d4[1] = hex(21, 2)? as u8;
    for i in 0..6 {
        d4[2 + i] = hex(24 + 2 * i, 2)? as u8;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

fn parse_nt_device_segments(units: &[u16]) -> Option<Vec<String>> {
    let text = String::from_utf16(units).ok()?;
    if text.is_empty() || text.chars().any(|c| c.is_control() || c == '/') {
        return None;
    }
    let rest = text.strip_prefix('\\')?;
    let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
    if trimmed.is_empty() {
        return None;
    }
    let mut segs = Vec::new();
    for part in trimmed.split('\\') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        segs.push(part.to_lowercase());
    }
    if segs.len() < 2 || segs[0] != "device" {
        return None;
    }
    Some(segs)
}

fn nt_path_within_folder(query_segs: &[String], folder_segs: &[String]) -> bool {
    // Require at least \Device\<volume>\<folder> (never match bare volume root).
    folder_segs.len() >= 3
        && query_segs.len() >= folder_segs.len()
        && query_segs[..folder_segs.len()]
            .iter()
            .zip(folder_segs.iter())
            .all(|(q, f)| q == f)
}

unsafe fn resolve_known_folder_dos_string(folder_id: &Guid) -> Option<String> {
    let mut raw: *mut u16 = null_mut();
    let hr = SHGetKnownFolderPath(folder_id as *const Guid as *const u8, 0, null_mut(), &mut raw);
    if hr < 0 || raw.is_null() {
        return None;
    }
    let units = match read_wide_units_no_nul_watched(raw) {
        Ok(Some((u, watch))) => {
            drop(watch);
            CoTaskMemFree(raw.cast());
            u
        }
        Ok(None) => return None,
        Err(_) => {
            CoTaskMemFree(raw.cast());
            return None;
        }
    };
    String::from_utf16(&units).ok()
}

/// Retail `GetNtPathFromPath` (`0x2da304`), hardened to require real guest
/// directory backing (guest mount, no symlink components, `is_dir()`,
/// `FILE_ATTRIBUTE_DIRECTORY` set and `FILE_ATTRIBUTE_REPARSE_POINT` clear).
unsafe fn verified_folder_nt_segments(dos_path: &str) -> Option<Vec<String>> {
    if !is_clean_local_drive_path(dos_path) {
        return None;
    }
    let host_path = checked_host(dos_path, false).ok()?;
    let meta = host_path.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }

    let dos_z = to_wide_z(dos_path);
    let h = CreateFileW(
        dos_z.as_ptr(),
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_ALL,
        null_mut(),
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        null_mut(),
    );
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    let _owned = OwnedHandle(h);
    let mut info = [0u8; 52];
    if GetFileInformationByHandle(h, info.as_mut_ptr()) == FALSE {
        return None;
    }
    let attrs = u32::from_le_bytes([info[0], info[1], info[2], info[3]]);
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return None;
    }

    let needed = GetFinalPathNameByHandleW(h, null_mut(), 0, VOLUME_NAME_NT);
    if needed == 0 || needed as usize > MAX_WIDE_SCAN {
        return None;
    }
    let mut buf = vec![0u16; needed as usize + 1];
    let written = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_NT);
    if written == 0 || written as usize >= buf.len() {
        return None;
    }
    buf.truncate(written as usize);
    let segs = parse_nt_device_segments(&buf)?;
    (segs.len() >= 3).then_some(segs)
}

enum LibrarySpec {
    Absent,
    Invalid,
    Urls(Vec<String>),
}

fn strip_xml_comments(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        if rest[..start].contains("-->") {
            return None;
        }
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        let end = after.find("-->")?;
        rest = &after[end + 3..];
    }
    if rest.contains("-->") {
        return None;
    }
    out.push_str(rest);
    Some(out)
}

/// Parse `<url>` entries inside `<simpleLocation>` of a genuine guest
/// `.library-ms` `<libraryDescription>` XML document.
unsafe fn parse_library_ms_urls(lib_filename: &str) -> LibrarySpec {
    let Some(roaming) = resolve_known_folder_dos_string(&FOLDERID_ROAMING_APPDATA) else {
        return LibrarySpec::Absent;
    };
    if !is_clean_local_drive_path(&roaming) {
        return LibrarySpec::Absent;
    }
    let win_lib_path = format!(r"{roaming}\Microsoft\Windows\Libraries\{lib_filename}");
    let host_path = match checked_host(&win_lib_path, false) {
        Ok(p) => p,
        Err(ERROR_PATH_NOT_FOUND | ERROR_FILE_NOT_FOUND) => return LibrarySpec::Absent,
        Err(_) => return LibrarySpec::Invalid,
    };
    match host_path.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LIBRARY_XML_BYTES as u64 {
                return LibrarySpec::Invalid;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LibrarySpec::Absent,
        Err(_) => return LibrarySpec::Invalid,
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let Ok(file) = opts.open(&host_path) else {
        return LibrarySpec::Invalid;
    };
    let Ok(meta) = file.metadata() else {
        return LibrarySpec::Invalid;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LIBRARY_XML_BYTES as u64 {
        return LibrarySpec::Invalid;
    }
    let mut bytes = Vec::new();
    if file
        .take((MAX_LIBRARY_XML_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.is_empty()
        || bytes.len() > MAX_LIBRARY_XML_BYTES
    {
        return LibrarySpec::Invalid;
    }

    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        if bytes.len() < 4 || (bytes.len() & 1) != 0 {
            return LibrarySpec::Invalid;
        }
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let Ok(s) = String::from_utf16(&units) else {
            return LibrarySpec::Invalid;
        };
        s
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let Ok(s) = std::str::from_utf8(&bytes[3..]) else {
            return LibrarySpec::Invalid;
        };
        s.to_string()
    } else {
        let Ok(s) = std::str::from_utf8(&bytes) else {
            return LibrarySpec::Invalid;
        };
        s.to_string()
    };

    if text.contains('\0') || text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return LibrarySpec::Invalid;
    }
    let Some(cleaned) = strip_xml_comments(&text) else {
        return LibrarySpec::Invalid;
    };
    let Some(open_pos) = cleaned.find("<libraryDescription") else {
        return LibrarySpec::Invalid;
    };
    let after_name = open_pos + "<libraryDescription".len();
    let Some(&next_ch) = cleaned.as_bytes().get(after_name) else {
        return LibrarySpec::Invalid;
    };
    if !matches!(next_ch, b' ' | b'\t' | b'\r' | b'\n' | b'>') {
        return LibrarySpec::Invalid;
    }
    let Some(rel_open_end) = cleaned[after_name..].find('>') else {
        return LibrarySpec::Invalid;
    };
    let open_end = after_name + rel_open_end;
    if cleaned[open_pos..open_end].trim_end().ends_with('/') {
        return LibrarySpec::Invalid;
    }
    let close_tag = "</libraryDescription>";
    let Some(rel_close) = cleaned[open_end + 1..].find(close_tag) else {
        return LibrarySpec::Invalid;
    };
    let close_pos = open_end + 1 + rel_close;
    let body = &cleaned[open_end + 1..close_pos];
    if body.contains("<libraryDescription") {
        return LibrarySpec::Invalid;
    }

    let mut out = Vec::new();
    let mut rest = body;
    while let Some(loc_start) = rest.find("<simpleLocation") {
        if out.len() >= MAX_LIBRARY_URLS {
            break;
        }
        let after_loc = loc_start + "<simpleLocation".len();
        let Some(&ch) = rest.as_bytes().get(after_loc) else {
            return LibrarySpec::Invalid;
        };
        if !matches!(ch, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
            rest = &rest[after_loc..];
            continue;
        }
        let Some(rel_gt) = rest[after_loc..].find('>') else {
            return LibrarySpec::Invalid;
        };
        let loc_open_end = after_loc + rel_gt;
        if rest[loc_start..loc_open_end].trim_end().ends_with('/') {
            rest = &rest[loc_open_end + 1..];
            continue;
        }
        let loc_after = &rest[loc_open_end + 1..];
        let Some(loc_close) = loc_after.find("</simpleLocation>") else {
            return LibrarySpec::Invalid;
        };
        let loc_body = &loc_after[..loc_close];
        if let Some(url_start) = loc_body.find("<url>") {
            let after_url = &loc_body[url_start + 5..];
            let Some(url_end) = after_url.find("</url>") else {
                return LibrarySpec::Invalid;
            };
            let raw_url = after_url[..url_end].trim();
            if raw_url.contains('<') || raw_url.contains('>') {
                return LibrarySpec::Invalid;
            }
            if raw_url.get(.."knownfolder:".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("knownfolder:"))
            {
                let guid_part = &raw_url["knownfolder:".len()..];
                if let Some(kf_guid) = parse_braced_guid(guid_part) {
                    if let Some(dos) = resolve_known_folder_dos_string(&kf_guid) {
                        out.push(dos);
                    }
                }
            } else if is_clean_local_drive_path(raw_url) {
                out.push(raw_url.to_string());
            }
        }
        rest = &loc_after[loc_close + "</simpleLocation>".len()..];
    }

    LibrarySpec::Urls(out)
}

/// `HRESULT WINAPI PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
/// LPCWSTR pszNtPath, HANDLE hToken, BOOL *pfContained, BOOL *pfOut2)`
/// (`windows.storage.dll` Win11 `#54`, Wine `#9` + named, RVA `0x29250`).
pub unsafe extern "win64" fn PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
    psz_nt_path: LPCWSTR,
    h_token: HANDLE,
    pf_contained: *mut BOOL,
    pf_out2: *mut BOOL,
) -> HRESULT {
    let Some(_depth) = DepthGuard::enter() else {
        return E_UNEXPECTED;
    };
    let Some(contained_out) =
        OutputSpan::capture(pf_contained as usize, size_of::<BOOL>(), writable_range)
    else {
        return E_POINTER;
    };
    let Some(out2_out) = OutputSpan::capture(pf_out2 as usize, size_of::<BOOL>(), writable_range)
    else {
        return E_POINTER;
    };
    if !contained_out.publish(Some(&out2_out), || {
        pf_contained.write_unaligned(FALSE);
        pf_out2.write_unaligned(FALSE);
    }) {
        return E_POINTER;
    }

    let query_watched = match read_wide_units_no_nul_watched(psz_nt_path) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let target_has_access = match capture_full_trust_token_context(h_token) {
        Ok(ok) => ok,
        Err(hr) => return hr,
    };

    // This NT-path query supports only full-trust targets.
    if !matches!(target_has_access, StorageTarget::FullTrust) {
        return S_OK;
    }

    let Some((ref query_units, ref query_watch)) = query_watched else {
        return S_OK;
    };
    let Some(query_segs) = parse_nt_device_segments(query_units) else {
        return S_OK;
    };

    let publish_match = || -> HRESULT {
        if !query_watch.live() {
            return E_POINTER;
        }
        if contained_out.publish(Some(&out2_out), || {
            if pf_contained != pf_out2 {
                pf_out2.write_unaligned(FALSE);
            }
            pf_contained.write_unaligned(TRUE);
        }) {
            S_OK
        } else {
            E_POINTER
        }
    };

    // Check the 4 manifested libraries (verified .library-ms URLs when present,
    // or default user + public backing folders with real guest directory backing).
    for (lib_file, backing_guids) in &LIBRARY_BACKING_FOLDERS {
        match parse_library_ms_urls(lib_file) {
            LibrarySpec::Absent => {
                for guid in backing_guids {
                    if let Some(dos) = resolve_known_folder_dos_string(guid) {
                        if let Some(folder_segs) = verified_folder_nt_segments(&dos) {
                            if nt_path_within_folder(&query_segs, &folder_segs) {
                                return publish_match();
                            }
                        }
                    }
                }
            }
            LibrarySpec::Invalid => {}
            LibrarySpec::Urls(urls) => {
                for dos in urls {
                    if let Some(folder_segs) = verified_folder_nt_segments(&dos) {
                        if nt_path_within_folder(&query_segs, &folder_segs) {
                            return publish_match();
                        }
                    }
                }
            }
        }
    }

    // Check the 7 direct manifested known folders with real guest directory backing.
    for guid in &DIRECT_MANIFESTED_FOLDERS {
        if let Some(dos) = resolve_known_folder_dos_string(guid) {
            if let Some(folder_segs) = verified_folder_nt_segments(&dos) {
                if nt_path_within_folder(&query_segs, &folder_segs) {
                    return publish_match();
                }
            }
        }
    }

    if !query_watch.live() {
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// 3. QueryStorageAccess_FullTrustCaller_ForToken (Win11 #371, RVA 0x338990)
// ============================================================================

/// `HRESULT WINAPI QueryStorageAccess_FullTrustCaller_ForToken(
/// HANDLE hToken, LPCWSTR pszPath, BOOL *pfHasAccess)`
/// (`windows.storage.dll` Win11 `#371`, named-only in Wine 12, RVA `0x338990`).
pub unsafe extern "win64" fn QueryStorageAccess_FullTrustCaller_ForToken(
    h_token: HANDLE,
    psz_path: LPCWSTR,
    pf_has_access: *mut BOOL,
) -> HRESULT {
    let Some(access_out) =
        OutputSpan::capture(pf_has_access as usize, size_of::<BOOL>(), writable_range)
    else {
        return E_POINTER;
    };
    if !access_out.publish(None, || pf_has_access.write_unaligned(FALSE)) {
        return E_POINTER;
    }

    let path_watched = match read_wide_units_no_nul_watched(psz_path) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let target_has_access = match capture_full_trust_token_context(h_token) {
        Ok(StorageTarget::FullTrust) => true,
        Ok(StorageTarget::Low(token)) => path_watched.as_ref().is_some_and(|(units, _)| {
            library::check_direct_folder(token.0, units)
        }),
        Ok(StorageTarget::Denied) => false,
        Err(hr) => return hr,
    };

    if let Some((_, ref pw)) = path_watched {
        if !pw.live() {
            return E_POINTER;
        }
    }

    if !access_out.publish(None, || pf_has_access.write_unaligned(target_has_access as BOOL)) {
        return E_POINTER;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CreateRestrictedToken, DuplicateTokenEx, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
        RegSetValueExW, RevertToSelf, SetThreadToken, SetTokenInformation,
    };
    use crate::com::{com_call_release, register_vtable_once, IID_IShellItem};
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree, HeapSize};
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::kernel32::threads::CreateEventW;
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::misc::shell32::SHCreateItemFromParsingName;
    use crate::types::E_NOINTERFACE;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const SECURITY_IDENTIFICATION: u32 = 1;

    struct ZonePolicyGuard {
        subkey: String,
    }

    impl ZonePolicyGuard {
        unsafe fn set(zone: u32, policy: u32) -> Self {
            Self::set_raw(zone, REG_DWORD, &policy.to_le_bytes())
        }

        unsafe fn set_raw(zone: u32, reg_type: u32, data: &[u8]) -> Self {
            let subkey = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones\{zone}"
            );
            let subkey_w = to_wide_z(&subkey);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(rc, 0, "RegCreateKeyExW failed");
            let val_name = to_wide_z("1806");
            let rc = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                reg_type,
                data.as_ptr(),
                data.len() as u32,
            );
            assert_eq!(rc, 0, "RegSetValueExW failed");
            let _ = RegCloseKey(hkey);
            Self { subkey }
        }

        unsafe fn ensure_absent(zone: u32) {
            let subkey = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones\{zone}"
            );
            let subkey_w = to_wide_z(&subkey);
            let mut hkey: HANDLE = null_mut();
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            ) == 0
            {
                let val_name = to_wide_z("1806");
                let _ = RegDeleteValueW(hkey, val_name.as_ptr());
                let _ = RegCloseKey(hkey);
            }
        }
    }

    impl Drop for ZonePolicyGuard {
        fn drop(&mut self) {
            unsafe {
                let subkey_w = to_wide_z(&self.subkey);
                let mut hkey: HANDLE = null_mut();
                if RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ) == 0
                {
                    let val_name = to_wide_z("1806");
                    let _ = RegDeleteValueW(hkey, val_name.as_ptr());
                    let _ = RegCloseKey(hkey);
                }
            }
        }
    }

    struct EnvGuard {
        name: Vec<u16>,
    }

    impl EnvGuard {
        unsafe fn set(name: &str, val: &str) -> Self {
            let n = to_wide_z(name);
            let v = to_wide_z(val);
            assert_ne!(SetEnvironmentVariableW(n.as_ptr(), v.as_ptr()), FALSE);
            Self { name: n }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SetEnvironmentVariableW(self.name.as_ptr(), null());
            }
        }
    }

    struct RevertGuard;
    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RevertToSelf();
            }
        }
    }

    unsafe fn nt_path_units_for_dir(dos_path: &str) -> Vec<u16> {
        let dos_z = to_wide_z(dos_path);
        let h = CreateFileW(
            dos_z.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        );
        assert!(!h.is_null() && h != INVALID_HANDLE_VALUE);
        let _owned = OwnedHandle(h);
        let needed = GetFinalPathNameByHandleW(h, null_mut(), 0, VOLUME_NAME_NT);
        assert!(needed > 0);
        let mut buf = vec![0u16; needed as usize + 1];
        let written =
            GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_NT);
        // The size probe includes the NUL, the successful copy excludes it.
        assert_eq!(written + 1, needed);
        buf.truncate(written as usize);
        buf
    }

    unsafe fn make_token_with_il(rid: u32, imp_level: u32) -> OwnedHandle {
        let mut proc_tok: HANDLE = null_mut();
        assert_ne!(
            OpenProcessToken(crate::handles::CURRENT_PROCESS, 0x000F_01FF, &mut proc_tok),
            FALSE
        );
        let mut dup: HANDLE = null_mut();
        assert_ne!(
            DuplicateTokenEx(
                proc_tok,
                0x000F_01FF,
                null_mut(),
                imp_level,
                TOKEN_IMPERSONATION,
                &mut dup,
            ),
            FALSE
        );
        let _ = CloseHandle(proc_tok);
        let mut sid = [0u8; 12];
        sid[0] = 1;
        sid[1] = 1;
        sid[7] = 16;
        sid[8..12].copy_from_slice(&rid.to_le_bytes());
        let mut label = [0u8; 16];
        label[0..8].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
        label[8..12].copy_from_slice(&0x0000_0020u32.to_le_bytes());
        assert_ne!(
            SetTokenInformation(dup, TOKEN_INTEGRITY_LEVEL_CLASS, label.as_ptr(), 16),
            FALSE
        );
        OwnedHandle(dup)
    }

    unsafe fn make_restricted_token(
        base: HANDLE,
        disable_user: bool,
        add_restricting_sid: bool,
    ) -> OwnedHandle {
        let user_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 0xE8, 0x03, 0, 0]; // S-1-5-1000
        let rest_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0]; // S-1-5-12
        let mut disable_entry = [0u8; 16];
        disable_entry[0..8].copy_from_slice(&(user_sid.as_ptr() as usize).to_le_bytes());
        let mut rest_entry = [0u8; 16];
        rest_entry[0..8].copy_from_slice(&(rest_sid.as_ptr() as usize).to_le_bytes());
        let mut out: HANDLE = null_mut();
        assert_ne!(
            CreateRestrictedToken(
                base,
                0,
                if disable_user { 1 } else { 0 },
                if disable_user {
                    disable_entry.as_ptr()
                } else {
                    null()
                },
                0,
                null(),
                if add_restricting_sid { 1 } else { 0 },
                if add_restricting_sid {
                    rest_entry.as_ptr()
                } else {
                    null()
                },
                &mut out,
            ),
            FALSE
        );
        OwnedHandle(out)
    }

    // ---- Mock IShellItem ----
    #[repr(C)]
    struct MockShellItem {
        vtbl: *const usize,
        attrs: u32,
        attrs_hr: HRESULT,
        name_hr: HRESULT,
        path_z: Vec<u16>,
        get_name_calls: AtomicU32,
        return_null_name: bool,
        swap_vtbl_on_attrs: bool,
        free_ptr_on_get_name: AtomicUsize,
        reallocate_freed_size: usize,
    }

    impl MockShellItem {
        fn new(attrs: u32, path: &str) -> Self {
            Self {
                vtbl: mock_shell_item_vtbl(),
                attrs,
                attrs_hr: S_OK,
                name_hr: S_OK,
                path_z: to_wide_z(path),
                get_name_calls: AtomicU32::new(0),
                return_null_name: false,
                swap_vtbl_on_attrs: false,
                free_ptr_on_get_name: AtomicUsize::new(0),
                reallocate_freed_size: 0,
            }
        }
    }

    unsafe extern "win64" fn msi_qi(
        _this: *mut c_void,
        _iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn msi_ref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn msi_stub(_this: *mut c_void) -> HRESULT {
        E_FAIL
    }
    unsafe extern "win64" fn msi_get_display_name(
        this: *mut c_void,
        _sigdn: u32,
        out: *mut *mut u16,
    ) -> HRESULT {
        let obj = &*(this as *const MockShellItem);
        obj.get_name_calls.fetch_add(1, Ordering::SeqCst);
        let to_free = obj.free_ptr_on_get_name.swap(0, Ordering::SeqCst);
        if to_free != 0 {
            let heap = GetProcessHeap();
            let _ = HeapFree(heap, 0, to_free as *mut c_void);
            if obj.reallocate_freed_size != 0 {
                let aba = HeapAlloc(heap, 0, obj.reallocate_freed_size);
                if !aba.is_null() {
                    std::ptr::write_bytes(aba, 0xCC, obj.reallocate_freed_size);
                }
            }
        }
        if obj.name_hr < 0 {
            return obj.name_hr;
        }
        if obj.return_null_name {
            out.write_unaligned(null_mut());
            return S_OK;
        }
        let bytes = obj.path_z.len() * size_of::<u16>();
        let buf = CoTaskMemAlloc(bytes).cast::<u16>();
        assert!(!buf.is_null());
        std::ptr::copy_nonoverlapping(obj.path_z.as_ptr(), buf, obj.path_z.len());
        out.write_unaligned(buf);
        S_OK
    }
    unsafe extern "win64" fn msi_get_attributes(
        this: *mut c_void,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        let obj = &mut *(this as *mut MockShellItem);
        if obj.swap_vtbl_on_attrs {
            obj.vtbl = mock_shell_item_alt_vtbl();
        }
        if obj.attrs_hr < 0 {
            return obj.attrs_hr;
        }
        out.write_unaligned(obj.attrs & mask);
        S_OK
    }

    fn mock_shell_item_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                msi_qi as *const () as usize,
                msi_ref as *const () as usize,
                msi_ref as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_get_display_name as *const () as usize,
                msi_get_attributes as *const () as usize,
                msi_stub as *const () as usize,
            ]
        })
    }

    fn mock_shell_item_alt_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                msi_qi as *const () as usize,
                msi_ref as *const () as usize,
                msi_ref as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_get_display_name as *const () as usize,
                msi_get_attributes as *const () as usize,
                msi_stub as *const () as usize,
            ]
        })
    }

    // ---- Mock IAssociationElement ----
    #[repr(C)]
    struct MockAssocElem {
        vtbl: *const usize,
        has_no_smart_screen: bool,
        query_exists_calls: AtomicU32,
        saw_process_view: AtomicBool,
        free_rejected: AtomicBool,
        free_ptr_on_query: AtomicUsize,
        recurse_psi: AtomicUsize,
        saw_unexpected_reentry: AtomicBool,
    }

    impl MockAssocElem {
        fn new(has_no_smart_screen: bool) -> Self {
            Self {
                vtbl: mock_assoc_elem_vtbl(),
                has_no_smart_screen,
                query_exists_calls: AtomicU32::new(0),
                saw_process_view: AtomicBool::new(false),
                free_rejected: AtomicBool::new(false),
                free_ptr_on_query: AtomicUsize::new(0),
                recurse_psi: AtomicUsize::new(0),
                saw_unexpected_reentry: AtomicBool::new(false),
            }
        }
    }

    unsafe extern "win64" fn mae_query_exists(
        this: *mut c_void,
        aq: u32,
        extra: LPCWSTR,
    ) -> HRESULT {
        let obj = &*(this as *const MockAssocElem);
        obj.query_exists_calls.fetch_add(1, Ordering::SeqCst);
        if !extra.is_null() {
            let heap = GetProcessHeap();
            let sz = HeapSize(heap, 0, extra.cast());
            let expected = ("NoSmartScreen".len() + 1) * size_of::<u16>();
            if sz == expected {
                obj.saw_process_view.store(true, Ordering::SeqCst);
            }
            if HeapFree(heap, 0, extra.cast_mut().cast()) == FALSE {
                obj.free_rejected.store(true, Ordering::SeqCst);
            }
        }
        let to_free = obj.free_ptr_on_query.swap(0, Ordering::SeqCst);
        if to_free != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, to_free as *mut c_void);
        }
        let rec_psi = obj.recurse_psi.load(Ordering::SeqCst);
        if rec_psi != 0 {
            let hr = CheckSmartScreenWithAltFile(
                rec_psi as *mut c_void,
                null(),
                null(),
                null_mut(),
                this,
                FALSE,
            );
            if hr == E_UNEXPECTED {
                obj.saw_unexpected_reentry.store(true, Ordering::SeqCst);
            }
            return 0x8007_0483u32 as HRESULT;
        }
        if aq == AQ_DIRECT && !extra.is_null() {
            if let Ok(Some((units, _))) = read_wide_units_no_nul_watched(extra) {
                if String::from_utf16_lossy(&units) == "NoSmartScreen" && obj.has_no_smart_screen {
                    return S_OK;
                }
            }
        }
        0x8007_0483u32 as HRESULT
    }

    fn mock_assoc_elem_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                msi_qi as *const () as usize,
                msi_ref as *const () as usize,
                msi_ref as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                mae_query_exists as *const () as usize,
            ]
        })
    }

    // ---- Mock Site (IServiceProvider + IOleWindow + IObjectWithSite + IProcessCreationProperties) ----
    #[repr(C)]
    struct MockSite {
        vtbl: *const usize,
        grant_no_zone_checks: bool,
        return_bad_sp: bool,
        return_bad_pcp: bool,
        hwnd: usize,
        parent_site: usize,
        free_ptr_on_qs: AtomicUsize,
        free_self_on_update: bool,
        claim_calls: AtomicU32,
        last_claim_attr: AtomicU32,
        claim_view_ok: AtomicBool,
        claim_free_rejected: AtomicBool,
        release_calls: AtomicU32,
        get_window_calls: AtomicU32,
    }

    impl MockSite {
        fn new(grant_no_zone_checks: bool) -> Self {
            Self {
                vtbl: mock_site_vtbl(),
                grant_no_zone_checks,
                return_bad_sp: false,
                return_bad_pcp: false,
                hwnd: 0,
                parent_site: 0,
                free_ptr_on_qs: AtomicUsize::new(0),
                free_self_on_update: false,
                claim_calls: AtomicU32::new(0),
                last_claim_attr: AtomicU32::new(0),
                claim_view_ok: AtomicBool::new(false),
                claim_free_rejected: AtomicBool::new(false),
                release_calls: AtomicU32::new(0),
                get_window_calls: AtomicU32::new(0),
            }
        }
    }

    unsafe extern "win64" fn ms_qi(
        this: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const MockSite);
        let g = iid.read_unaligned();
        if g == IID_ISERVICE_PROVIDER && obj.return_bad_sp {
            out.write_unaligned(0x1000usize as *mut c_void);
            return S_OK;
        }
        if g == IID_PROCESS_CREATION_PROPERTIES && obj.return_bad_pcp {
            out.write_unaligned(0x1000usize as *mut c_void);
            return S_OK;
        }
        if g == IID_IUnknown
            || g == IID_ISERVICE_PROVIDER
            || g == IID_PROCESS_CREATION_PROPERTIES
            || (g == IID_IOLE_WINDOW && obj.hwnd != 0)
            || (g == IID_IOBJECT_WITH_SITE && obj.parent_site != 0)
        {
            out.write_unaligned(this);
            return S_OK;
        }
        out.write_unaligned(null_mut());
        E_NOINTERFACE
    }
    unsafe extern "win64" fn ms_release(this: *mut c_void) -> u32 {
        let obj = &*(this as *const MockSite);
        obj.release_calls.fetch_add(1, Ordering::SeqCst);
        1
    }
    unsafe extern "win64" fn ms_slot3(
        this: *mut c_void,
        a1: *const c_void,
        a2: *const Guid,
        a3: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const MockSite);
        // Slot 3 serves IOleWindow::GetWindow(HWND*) when a2/a3 are null, and
        // IServiceProvider::QueryService(sid, iid, ppv) otherwise.
        if a2.is_null() && a3.is_null() && !a1.is_null() {
            obj.get_window_calls.fetch_add(1, Ordering::SeqCst);
            a1.cast_mut().cast::<HWND>().write_unaligned(obj.hwnd as HWND);
            return S_OK;
        }
        let to_free = obj.free_ptr_on_qs.swap(0, Ordering::SeqCst);
        if to_free != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, to_free as *mut c_void);
        }
        let sid = a1.cast::<Guid>();
        if obj.grant_no_zone_checks && sid.read_unaligned() == SID_EXECUTE_NO_ZONE_CHECKS {
            a3.write_unaligned(this);
            return S_OK;
        }
        a3.write_unaligned(null_mut());
        E_NOINTERFACE
    }
    unsafe extern "win64" fn ms_get_site(
        this: *mut c_void,
        _iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const MockSite);
        if obj.parent_site != 0 {
            out.write_unaligned(obj.parent_site as *mut c_void);
            return S_OK;
        }
        out.write_unaligned(null_mut());
        E_FAIL
    }
    unsafe extern "win64" fn ms_update_attr(
        this: *mut c_void,
        attr: u64,
        buf: *const c_void,
        size: usize,
    ) -> HRESULT {
        let obj = &*(this as *const MockSite);
        if attr == PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM && size == 0x20c {
            obj.claim_calls.fetch_add(1, Ordering::SeqCst);
            obj.last_claim_attr.store(attr as u32, Ordering::SeqCst);
            let heap = GetProcessHeap();
            if HeapSize(heap, 0, buf) == 0x20c {
                obj.claim_view_ok.store(true, Ordering::SeqCst);
            }
            if HeapFree(heap, 0, buf.cast_mut()) == FALSE {
                obj.claim_free_rejected.store(true, Ordering::SeqCst);
            }
        }
        if obj.free_self_on_update {
            let _ = HeapFree(GetProcessHeap(), 0, this);
        }
        S_OK
    }

    fn mock_site_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                ms_qi as *const () as usize,
                msi_ref as *const () as usize,
                ms_release as *const () as usize,
                ms_slot3 as *const () as usize,
                ms_get_site as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                msi_stub as *const () as usize,
                ms_update_attr as *const () as usize,
            ]
        })
    }

    #[test]
    fn check_smart_screen_policy_bypasses_and_alt_file() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _temp = crate::path::tests::temp_mount(r"C:\Temp");
        unsafe {
            let pid = std::process::id();
            let exe_win = format!(r"C:\Temp\assoc469_native_{pid}.exe");
            let txt_win = format!(r"C:\Temp\assoc469_native_{pid}.txt");
            std::fs::write(crate::path::to_host(&exe_win).unwrap(), b"MZ").unwrap();
            std::fs::write(crate::path::to_host(&txt_win).unwrap(), b"ok").unwrap();

            let mut item_exe = MockShellItem::new(SFGAO_FILESYSTEM, &exe_win);
            let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
            let mut pae_default = MockAssocElem::new(false);

            // 0. Real IShellItem created via SHCreateItemFromParsingName + zone 0 DISALLOW.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_DISALLOW);
                let exe_w = to_wide_z(&exe_win);
                let mut real_psi: *mut c_void = null_mut();
                assert_eq!(
                    SHCreateItemFromParsingName(
                        exe_w.as_ptr(),
                        null_mut(),
                        &IID_IShellItem as *const Guid as *const u8,
                        &mut real_psi,
                    ),
                    S_OK
                );
                assert!(!real_psi.is_null());
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        real_psi,
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    HRESULT_ZONE_BLOCKED
                );
                assert!(pae_default.saw_process_view.load(Ordering::SeqCst));
                assert!(pae_default.free_rejected.load(Ordering::SeqCst));
                let _ = com_call_release(real_psi);
            }

            // 1. Zone 0 URLPOLICY_DISALLOW: dangerous .exe -> 0xFFFFFFFE, safe .txt -> S_OK.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_DISALLOW);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_exe as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    HRESULT_ZONE_BLOCKED
                );
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    S_OK
                );
            }

            // 2. Zone 0 URLPOLICY_QUERY: existing dangerous .exe -> HRESULT_ERROR_CANCELLED;
            //    safe .txt -> S_OK and delivers ProcessView-backed origin claim to punkSite.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_QUERY);
                let mut site = MockSite::new(false);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_exe as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut site as *mut MockSite).cast(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    HRESULT_ERROR_CANCELLED
                );
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut site as *mut MockSite).cast(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    S_OK
                );
                assert_eq!(site.claim_calls.load(Ordering::SeqCst), 1);
                assert_eq!(
                    site.last_claim_attr.load(Ordering::SeqCst),
                    PROC_THREAD_ATTRIBUTE_SAFE_OPEN_PROMPT_ORIGIN_CLAIM as u32
                );
                assert!(site.claim_view_ok.load(Ordering::SeqCst));
                assert!(site.claim_free_rejected.load(Ordering::SeqCst));
            }

            // 3. Alt-file second pass: zone 0 ALLOW on psi, zone 3 DISALLOW on UNC .exe alt-file.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let _z3 = ZonePolicyGuard::set(3, URLPOLICY_DISALLOW);
                let alt_unc = to_wide_z(r"\\untrusted.invalid\share\run.exe");
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        alt_unc.as_ptr(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    HRESULT_ZONE_BLOCKED
                );
            }

            // 4. Bypasses: SEE_MASK_NOZONECHECKS=1, SID_ExecuteNoZoneChecks, NoSmartScreen, non-file folder.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_DISALLOW);
                {
                    let _env = EnvGuard::set("SEE_MASK_NOZONECHECKS", "1");
                    assert_eq!(
                        CheckSmartScreenWithAltFile(
                            (&mut item_exe as *mut MockShellItem).cast(),
                            null(),
                            null(),
                            null_mut(),
                            (&mut pae_default as *mut MockAssocElem).cast(),
                            FALSE,
                        ),
                        S_OK
                    );
                }
                let mut site_bypass = MockSite::new(true);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_exe as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut site_bypass as *mut MockSite).cast(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    S_OK
                );
                let mut pae_bypass = MockAssocElem::new(true);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_exe as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_bypass as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    S_OK
                );
                let mut item_folder =
                    MockShellItem::new(SFGAO_FILESYSTEM | SFGAO_FOLDER, &exe_win);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_folder as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    S_OK
                );
                assert_eq!(item_folder.get_name_calls.load(Ordering::SeqCst), 0);

                // DisplayName failure propagates.
                let mut item_fail = MockShellItem::new(SFGAO_FILESYSTEM, &exe_win);
                item_fail.name_hr = E_FAIL;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_fail as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae_default as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    E_FAIL
                );
            }

            // 5. Negative pointer checks.
            assert_eq!(
                CheckSmartScreenWithAltFile(
                    null_mut(),
                    null(),
                    null(),
                    null_mut(),
                    null_mut(),
                    FALSE
                ),
                E_POINTER
            );
            assert_eq!(
                CheckSmartScreenWithAltFile(
                    (&mut item_txt as *mut MockShellItem).cast(),
                    1usize as LPCWSTR,
                    null(),
                    null_mut(),
                    null_mut(),
                    FALSE,
                ),
                E_POINTER
            );
        }
    }

    #[test]
    fn check_smart_screen_callback_revocation_input_watch_and_zone_fail_closed() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _temp = crate::path::tests::temp_mount(r"C:\Temp");
        unsafe {
            let pid = std::process::id();
            let txt_win = format!(r"C:\Temp\assoc469_hard_{pid}.txt");
            std::fs::write(crate::path::to_host(&txt_win).unwrap(), b"ok").unwrap();
            let heap = GetProcessHeap();

            // 1. Fail closed when zone policy 1806 is absent, wrong reg type, or unsupported value.
            {
                let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                ZonePolicyGuard::ensure_absent(0);
                assert!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ) < 0
                );

                // Wrong type: REG_SZ "0".
                {
                    let bad_sz = to_wide_z("0");
                    let bad_bytes = std::slice::from_raw_parts(
                        bad_sz.as_ptr().cast::<u8>(),
                        bad_sz.len() * 2,
                    );
                    let _z0 = ZonePolicyGuard::set_raw(0, REG_SZ, bad_bytes);
                    assert_eq!(
                        CheckSmartScreenWithAltFile(
                            (&mut item_txt as *mut MockShellItem).cast(),
                            null(),
                            null(),
                            null_mut(),
                            null_mut(),
                            FALSE,
                        ),
                        E_FAIL
                    );
                }

                // Unsupported DWORD values (including high bits whose low nibble is 0).
                for bad_policy in [2u32, 4u32, 0x0000_0010u32, 0xFFFF_FFF0u32] {
                    let _z0 = ZonePolicyGuard::set(0, bad_policy);
                    assert_eq!(
                        CheckSmartScreenWithAltFile(
                            (&mut item_txt as *mut MockShellItem).cast(),
                            null(),
                            null(),
                            null_mut(),
                            null_mut(),
                            FALSE,
                        ),
                        E_FAIL,
                        "policy {bad_policy:#x} must fail closed"
                    );
                }

                // Malformed path/URL with control chars or empty display name fails closed.
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let mut item_ctrl =
                    MockShellItem::new(SFGAO_FILESYSTEM, "C:\\Temp\\bad\x01.txt");
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_ctrl as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_INVALIDARG
                );
                let mut item_null_name = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                item_null_name.return_null_name = true;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_null_name as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );
                let mut item_empty_name = MockShellItem::new(SFGAO_FILESYSTEM, "");
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_empty_name as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_INVALIDARG
                );
            }

            // 2. MethodWatch: punk_site::QueryService frees heap-allocated pae -> E_POINTER.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                let heap_pae = HeapAlloc(heap, 0, size_of::<MockAssocElem>()).cast::<MockAssocElem>();
                assert!(!heap_pae.is_null());
                heap_pae.write(MockAssocElem::new(false));
                let mut site = MockSite::new(false);
                site.free_ptr_on_qs
                    .store(heap_pae as usize, Ordering::SeqCst);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut site as *mut MockSite).cast(),
                        heap_pae.cast(),
                        FALSE,
                    ),
                    E_POINTER
                );
            }

            // 3. MethodWatch: pae::QueryExists frees heap-allocated psi -> E_POINTER.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let heap_psi = HeapAlloc(heap, 0, size_of::<MockShellItem>()).cast::<MockShellItem>();
                assert!(!heap_psi.is_null());
                heap_psi.write(MockShellItem::new(SFGAO_FILESYSTEM, &txt_win));
                let mut pae = MockAssocElem::new(false);
                pae.free_ptr_on_query
                    .store(heap_psi as usize, Ordering::SeqCst);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        heap_psi.cast(),
                        null(),
                        null(),
                        null_mut(),
                        (&mut pae as *mut MockAssocElem).cast(),
                        FALSE,
                    ),
                    E_POINTER
                );
            }

            // 4. MethodWatch: psi::GetAttributes swaps vtable -> E_POINTER before GetDisplayName.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let mut item_swap = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                item_swap.swap_vtbl_on_attrs = true;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_swap as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );
                assert_eq!(item_swap.get_name_calls.load(Ordering::SeqCst), 0);
            }

            // 5. MethodWatch: psi::GetDisplayName frees heap-allocated punk_site (+ ABA reuse)
            //    under URLPOLICY_QUERY -> caught before parent-window/origin-claim -> E_POINTER.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_QUERY);
                let heap_site = HeapAlloc(heap, 0, size_of::<MockSite>()).cast::<MockSite>();
                assert!(!heap_site.is_null());
                heap_site.write(MockSite::new(false));
                let mut item_kill_site = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                item_kill_site
                    .free_ptr_on_get_name
                    .store(heap_site as usize, Ordering::SeqCst);
                item_kill_site.reallocate_freed_size = size_of::<MockSite>();
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_kill_site as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        heap_site.cast(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );
            }

            // 6. InputWatch: psi::GetDisplayName frees heap-allocated psz_alt_file -> E_POINTER;
            //    short heap block without NUL inside extent -> E_POINTER.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let alt_w = to_wide_z(&txt_win);
                let alt_bytes = alt_w.len() * size_of::<u16>();
                let heap_alt = HeapAlloc(heap, 0, alt_bytes).cast::<u16>();
                assert!(!heap_alt.is_null());
                std::ptr::copy_nonoverlapping(alt_w.as_ptr(), heap_alt, alt_w.len());
                let mut item_kill_alt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                item_kill_alt
                    .free_ptr_on_get_name
                    .store(heap_alt as usize, Ordering::SeqCst);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_kill_alt as *mut MockShellItem).cast(),
                        heap_alt,
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );

                // Short 4-byte heap block containing two non-NUL WCHARs (no NUL inside block).
                let short_str = HeapAlloc(heap, 0, 4).cast::<u16>();
                assert!(!short_str.is_null());
                short_str.write_unaligned(b'C' as u16);
                short_str.add(1).write_unaligned(b':' as u16);
                let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        short_str,
                        null(),
                        null_mut(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );
                let _ = HeapFree(heap, 0, short_str.cast());
            }

            // 7. Malformed COM return from QI (bad IServiceProvider / bad IProcessCreationProperties)
            //    fails closed with E_POINTER, and UpdateAttribute self-free skips Release.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_QUERY);
                let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                let mut bad_sp = MockSite::new(false);
                bad_sp.return_bad_sp = true;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut bad_sp as *mut MockSite).cast(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );

                let mut bad_pcp = MockSite::new(false);
                bad_pcp.return_bad_pcp = true;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut bad_pcp as *mut MockSite).cast(),
                        null_mut(),
                        FALSE,
                    ),
                    E_POINTER
                );

                // Cyclic IObjectWithSite chain terminates cleanly; 2-hop parent IOleWindow resolves.
                let mut cyc_a = MockSite::new(false);
                let mut cyc_b = MockSite::new(false);
                cyc_b.parent_site = (&mut cyc_a as *mut MockSite) as usize;
                cyc_a.parent_site = (&mut cyc_b as *mut MockSite) as usize;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut cyc_a as *mut MockSite).cast(),
                        null_mut(),
                        FALSE,
                    ),
                    S_OK
                );

                let mut parent_win = MockSite::new(false);
                parent_win.hwnd = 0x1234;
                let mut child_site = MockSite::new(false);
                child_site.parent_site = (&mut parent_win as *mut MockSite) as usize;
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        (&mut child_site as *mut MockSite).cast(),
                        null_mut(),
                        FALSE,
                    ),
                    S_OK
                );
                assert_eq!(parent_win.get_window_calls.load(Ordering::SeqCst), 1);
                assert!(parent_win.release_calls.load(Ordering::SeqCst) >= 2);

                // UpdateAttribute frees heap-allocated site -> GuardedCom skips Release.
                let heap_self = HeapAlloc(heap, 0, size_of::<MockSite>()).cast::<MockSite>();
                assert!(!heap_self.is_null());
                let mut self_site = MockSite::new(false);
                self_site.free_self_on_update = true;
                heap_self.write(self_site);
                assert_eq!(
                    CheckSmartScreenWithAltFile(
                        (&mut item_txt as *mut MockShellItem).cast(),
                        null(),
                        null(),
                        heap_self.cast(),
                        null_mut(),
                        FALSE,
                    ),
                    S_OK
                );
            }

            // 8. Reentrancy depth cap returns E_UNEXPECTED.
            {
                let _z0 = ZonePolicyGuard::set(0, URLPOLICY_ALLOW);
                let mut item_txt = MockShellItem::new(SFGAO_FILESYSTEM, &txt_win);
                let mut pae_rec = MockAssocElem::new(false);
                pae_rec
                    .recurse_psi
                    .store((&mut item_txt as *mut MockShellItem) as usize, Ordering::SeqCst);
                let _ = CheckSmartScreenWithAltFile(
                    (&mut item_txt as *mut MockShellItem).cast(),
                    null(),
                    null(),
                    null_mut(),
                    (&mut pae_rec as *mut MockAssocElem).cast(),
                    FALSE,
                );
                assert!(pae_rec.saw_unexpected_reentry.load(Ordering::SeqCst));
            }
        }
    }

    #[test]
    fn path_contained_by_manifested_known_folder_token_contracts() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _profile = crate::path::tests::temp_mount(r"C:\Users");
        let _temp = crate::path::tests::temp_mount(r"C:\Temp");
        unsafe {
            // Ensure Screenshots known folder exists on the guest filesystem.
            let shots_guid = guid("b7bede81-df94-4682-a7d8-57a52620b86f");
            let mut raw_shots: *mut u16 = null_mut();
            assert_eq!(
                SHGetKnownFolderPath(
                    &shots_guid as *const Guid as *const u8,
                    0x8000, // KF_FLAG_CREATE
                    null_mut(),
                    &mut raw_shots,
                ),
                S_OK
            );
            let shots_dos_units = read_wide_units_no_nul_watched(raw_shots)
                .unwrap()
                .unwrap()
                .0;
            CoTaskMemFree(raw_shots.cast());
            let shots_dos = String::from_utf16(&shots_dos_units).unwrap();
            let shots_nt_units = nt_path_units_for_dir(&shots_dos);
            let shots_nt_str = String::from_utf16(&shots_nt_units).unwrap();

            let inside_nt = to_wide_z(&format!(r"{shots_nt_str}\capture.png"));
            let inside_upper_nt = to_wide_z(&format!(r"{}\CAPTURE.PNG", shots_nt_str.to_uppercase()));
            // A sibling of Screenshots is still inside the Pictures library.
            let pictures = shots_nt_str.rsplit_once('\\').unwrap().0;
            let sibling_nt = to_wide_z(&format!(r"{pictures}Evil\capture.png"));
            let embedded_nt = to_wide_z(&format!(r"\Device\HarddiskVolume2\Fake{shots_nt_str}\a.png"));
            let traversal_nt = to_wide_z(&format!(r"{shots_nt_str}\..\..\Windows\System32\cmd.exe"));
            let dos_style_query = to_wide_z(&format!(r"{shots_dos}\capture.png"));
            let outside_nt = to_wide_z(r"\Device\HarddiskVolume1\Windows\System32\notepad.exe");

            let med_tok = make_token_with_il(SECURITY_MANDATORY_MEDIUM_RID, SECURITY_IMPERSONATION);
            let low_tok = make_token_with_il(SECURITY_MANDATORY_LOW_RID, SECURITY_IMPERSONATION);
            let id_tok = make_token_with_il(SECURITY_MANDATORY_MEDIUM_RID, SECURITY_IDENTIFICATION);

            let mut contained: BOOL = -1;
            let mut out2: BOOL = -1;
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    med_tok.0,
                    &mut contained,
                    &mut out2,
                ),
                S_OK
            );
            assert_eq!(contained, TRUE);
            assert_eq!(out2, FALSE);

            // Case-insensitive NT path match succeeds.
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_upper_nt.as_ptr(),
                    med_tok.0,
                    &mut contained,
                    &mut out2,
                ),
                S_OK
            );
            assert_eq!(contained, TRUE);

            // Boundary/traversal/spoofing/non-NT paths must all return FALSE.
            for bad_path in [
                outside_nt.as_ptr(),
                sibling_nt.as_ptr(),
                embedded_nt.as_ptr(),
                traversal_nt.as_ptr(),
                dos_style_query.as_ptr(),
            ] {
                assert_eq!(
                    PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                        bad_path,
                        med_tok.0,
                        &mut contained,
                        &mut out2,
                    ),
                    S_OK
                );
                assert_eq!(contained, FALSE);
                assert_eq!(out2, FALSE);
            }

            // Library XML with real guest directory backing vs regular file / missing / corrupt XML.
            {
                let roaming = resolve_known_folder_dos_string(&FOLDERID_ROAMING_APPDATA).unwrap();
                let lib_dir = format!(r"{roaming}\Microsoft\Windows\Libraries");
                let lib_host_dir = crate::path::to_host(&lib_dir).unwrap();
                std::fs::create_dir_all(&lib_host_dir).unwrap();
                let pic_lib_host = lib_host_dir.join("Pictures.library-ms");

                let real_dir = r"C:\Temp\assoc469_lib_real";
                let fake_file = r"C:\Temp\assoc469_lib_file.txt";
                std::fs::create_dir_all(crate::path::to_host(real_dir).unwrap()).unwrap();
                std::fs::write(crate::path::to_host(fake_file).unwrap(), b"not-a-dir").unwrap();

                let real_nt = String::from_utf16(&nt_path_units_for_dir(real_dir)).unwrap();
                let real_query = to_wide_z(&format!(r"{real_nt}\photo.jpg"));
                let file_query =
                    to_wide_z(r"\Device\HarddiskVolume1\Temp\assoc469_lib_file.txt\child");
                let root_query = to_wide_z(r"\Device\HarddiskVolume1\Windows\win.ini");

                let xml = format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<libraryDescription xmlns="http://schemas.microsoft.com/windows/2009/library">
  <searchConnectorDescriptionList>
    <searchConnectorDescription>
      <simpleLocation><url>{real_dir}</url></simpleLocation>
    </searchConnectorDescription>
    <searchConnectorDescription>
      <simpleLocation><url>{fake_file}</url></simpleLocation>
    </searchConnectorDescription>
    <searchConnectorDescription>
      <simpleLocation><url>C:\Temp\assoc469_lib_missing</url></simpleLocation>
    </searchConnectorDescription>
    <searchConnectorDescription>
      <simpleLocation><url>C:\</url></simpleLocation>
    </searchConnectorDescription>
  </searchConnectorDescriptionList>
</libraryDescription>"#
                );
                std::fs::write(&pic_lib_host, xml.as_bytes()).unwrap();

                assert_eq!(
                    PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                        real_query.as_ptr(),
                        med_tok.0,
                        &mut contained,
                        &mut out2,
                    ),
                    S_OK
                );
                assert_eq!(contained, TRUE);

                // Regular file, missing folder, and bare drive root must NOT be accepted.
                for rejected in [file_query.as_ptr(), root_query.as_ptr()] {
                    assert_eq!(
                        PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                            rejected,
                            med_tok.0,
                            &mut contained,
                            &mut out2,
                        ),
                        S_OK
                    );
                    assert_eq!(contained, FALSE);
                }

                // Corrupt / comment-injected / DOCTYPE XML must fail closed.
                let bad_xml = format!(
                    "<!DOCTYPE foo><libraryDescription><!-- <simpleLocation><url>{real_dir}</url></simpleLocation> --></libraryDescription>"
                );
                std::fs::write(&pic_lib_host, bad_xml.as_bytes()).unwrap();
                assert_eq!(
                    PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                        real_query.as_ptr(),
                        med_tok.0,
                        &mut contained,
                        &mut out2,
                    ),
                    S_OK
                );
                assert_eq!(contained, FALSE);

                // Symlinked folder target in .library-ms must NOT be accepted.
                #[cfg(unix)]
                {
                    let sym_dir = r"C:\Temp\assoc469_lib_sym";
                    let sym_host = crate::path::to_host(sym_dir).unwrap();
                    let _ = std::fs::remove_file(&sym_host);
                    let real_host = crate::path::to_host(real_dir).unwrap();
                    std::os::unix::fs::symlink(&real_host, &sym_host).unwrap();
                    let sym_xml = format!(
                        r#"<?xml version="1.0" encoding="UTF-8"?>
<libraryDescription xmlns="http://schemas.microsoft.com/windows/2009/library">
  <searchConnectorDescriptionList>
    <searchConnectorDescription>
      <simpleLocation><url>{sym_dir}</url></simpleLocation>
    </searchConnectorDescription>
  </searchConnectorDescriptionList>
</libraryDescription>"#
                    );
                    std::fs::write(&pic_lib_host, sym_xml.as_bytes()).unwrap();
                    let sym_query =
                        to_wide_z(r"\Device\HarddiskVolume1\Temp\assoc469_lib_sym\photo.jpg");
                    assert_eq!(
                        PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                            sym_query.as_ptr(),
                            med_tok.0,
                            &mut contained,
                            &mut out2,
                        ),
                        S_OK
                    );
                    assert_eq!(contained, FALSE);
                    let _ = std::fs::remove_file(&sym_host);
                }
                let _ = std::fs::remove_file(&pic_lib_host);
            }

            // Low-IL target token cannot access manifested known folders without package capabilities.
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    low_tok.0,
                    &mut contained,
                    &mut out2,
                ),
                S_OK
            );
            assert_eq!(contained, FALSE);
            assert_eq!(out2, FALSE);

            // Invalid token handle and insufficient impersonation level fail cleanly.
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    null_mut(),
                    &mut contained,
                    &mut out2,
                ),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    id_tok.0,
                    &mut contained,
                    &mut out2,
                ),
                hresult_from_win32(ERROR_BAD_IMPERSONATION_LEVEL)
            );

            // Low-IL caller thread rejected with E_ACCESSDENIED.
            {
                assert_ne!(SetThreadToken(null(), low_tok.0), FALSE);
                let _rev = RevertGuard;
                assert_eq!(
                    PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                        inside_nt.as_ptr(),
                        med_tok.0,
                        &mut contained,
                        &mut out2,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
            }

            // Null and short-heap output pointers rejected with E_POINTER via OutputSpan.
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    med_tok.0,
                    null_mut(),
                    &mut out2,
                ),
                E_POINTER
            );
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    med_tok.0,
                    &mut contained,
                    null_mut(),
                ),
                E_POINTER
            );
            let heap = GetProcessHeap();
            let tiny_out = HeapAlloc(heap, 0, 2).cast::<BOOL>();
            assert!(!tiny_out.is_null());
            assert_eq!(
                PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage(
                    inside_nt.as_ptr(),
                    med_tok.0,
                    tiny_out,
                    &mut out2,
                ),
                E_POINTER
            );
            let _ = HeapFree(heap, 0, tiny_out.cast());
        }
    }

    #[test]
    fn library_item_invalidates_denied_paths_after_folder_creation() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _profile = crate::path::tests::temp_mount(r"C:\Users");
        unsafe {
            let token = make_token_with_il(SECURITY_MANDATORY_LOW_RID, SECURITY_IMPERSONATION);
            let local_low = guid("a520a1a4-1780-4ff6-bd18-167343c5af16");
            let folder = resolve_known_folder_dos_string(&local_low).unwrap();
            let host = crate::path::to_host(&folder).unwrap();
            std::fs::create_dir_all(host.parent().unwrap()).unwrap();
            let query = |path: &str| {
                let mut result = -1;
                assert_eq!(
                    QueryStorageAccess_FullTrustCaller_ForToken(token.0, to_wide_z(path).as_ptr(), &mut result),
                    S_OK
                );
                result
            };
            assert_eq!(query(&folder), FALSE);
            std::fs::create_dir(&host).unwrap();
            assert_eq!(query(&folder), FALSE);
            assert_eq!(query(&format!(r"{folder}\shot.png")), TRUE);
            assert_eq!(query(&format!(r"{folder}\..\other.png")), FALSE);
            assert_eq!(query(&format!(r"{folder}Copy")), FALSE);
            let shots = resolve_known_folder_dos_string(&DIRECT_MANIFESTED_FOLDERS[6]).unwrap();
            std::fs::create_dir_all(crate::path::to_host(&shots).unwrap()).unwrap();
            assert_eq!(query(&shots), FALSE);

            let roaming = resolve_known_folder_dos_string(&FOLDERID_ROAMING_APPDATA).unwrap();
            let file = format!(r"{roaming}\Microsoft\Windows\Libraries\Pictures.library-ms");
            let descriptor = crate::path::to_host(&file).unwrap();
            std::fs::create_dir_all(descriptor.parent().unwrap()).unwrap();
            std::fs::write(&descriptor, b"not a library").unwrap();
            let mut item = null_mut();
            assert_eq!(SHCreateItemFromParsingName(
                to_wide_z(&file).as_ptr(), null_mut(), IID_IShellItem.to_bytes().as_ptr(), &mut item,
            ), S_OK);
            DataAccessCaches_InvalidateForLibrary(item);
            assert_eq!(query(&folder), FALSE);
            let xml = format!(
                r#"<libraryDescription xmlns="http://schemas.microsoft.com/windows/2009/library"><searchConnectorDescriptionList><searchConnectorDescription><simpleLocation><url>{folder}</url></simpleLocation></searchConnectorDescription></searchConnectorDescriptionList></libraryDescription>"#
            );
            std::fs::write(&descriptor, xml).unwrap();
            DataAccessCaches_InvalidateForLibrary(item);
            com_call_release(item);
            assert_eq!(query(&folder), TRUE);
        }
    }

    #[test]
    fn query_storage_access_for_token_integrity_and_identity_contracts() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let path = to_wide_z(r"C:\Temp\sample.txt");
            let med_tok = make_token_with_il(SECURITY_MANDATORY_MEDIUM_RID, SECURITY_IMPERSONATION);
            let low_tok = make_token_with_il(SECURITY_MANDATORY_LOW_RID, SECURITY_IMPERSONATION);
            let id_tok = make_token_with_il(SECURITY_MANDATORY_MEDIUM_RID, SECURITY_IDENTIFICATION);

            let mut has_access: BOOL = -1;
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    med_tok.0,
                    path.as_ptr(),
                    &mut has_access
                ),
                S_OK
            );
            assert_eq!(has_access, TRUE);

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(med_tok.0, null(), &mut has_access),
                S_OK
            );
            assert_eq!(has_access, TRUE);

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    low_tok.0,
                    path.as_ptr(),
                    &mut has_access
                ),
                S_OK
            );
            assert_eq!(has_access, FALSE);

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    null_mut(),
                    path.as_ptr(),
                    &mut has_access
                ),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(has_access, FALSE);

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    id_tok.0,
                    path.as_ptr(),
                    &mut has_access
                ),
                hresult_from_win32(ERROR_BAD_IMPERSONATION_LEVEL)
            );
            assert_eq!(has_access, FALSE);

            // Query-only primary & impersonation tokens, impersonation token missing
            // TOKEN_IMPERSONATE, pseudo-tokens, and non-token handles must be rejected.
            let mut query_only_primary: HANDLE = null_mut();
            assert_ne!(
                OpenProcessToken(
                    crate::handles::CURRENT_PROCESS,
                    TOKEN_QUERY,
                    &mut query_only_primary,
                ),
                FALSE
            );
            let query_only_primary = OwnedHandle(query_only_primary);
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    query_only_primary.0,
                    path.as_ptr(),
                    &mut has_access,
                ),
                HRESULT_E_ACCESSDENIED
            );

            let mut query_only_imp: HANDLE = null_mut();
            assert_ne!(
                DuplicateTokenEx(
                    med_tok.0,
                    TOKEN_QUERY,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    TOKEN_IMPERSONATION,
                    &mut query_only_imp,
                ),
                FALSE
            );
            let query_only_imp = OwnedHandle(query_only_imp);
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    query_only_imp.0,
                    path.as_ptr(),
                    &mut has_access,
                ),
                HRESULT_E_ACCESSDENIED
            );

            let mut no_imp_right: HANDLE = null_mut();
            assert_ne!(
                DuplicateTokenEx(
                    med_tok.0,
                    TOKEN_QUERY | TOKEN_DUPLICATE,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    TOKEN_IMPERSONATION,
                    &mut no_imp_right,
                ),
                FALSE
            );
            let no_imp_right = OwnedHandle(no_imp_right);
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    no_imp_right.0,
                    path.as_ptr(),
                    &mut has_access,
                ),
                HRESULT_E_ACCESSDENIED
            );

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    -4isize as HANDLE,
                    path.as_ptr(),
                    &mut has_access,
                ),
                HRESULT_E_ACCESSDENIED
            );
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    -6isize as HANDLE,
                    path.as_ptr(),
                    &mut has_access,
                ),
                HRESULT_E_ACCESSDENIED
            );

            let ev = OwnedHandle(CreateEventW(null_mut(), TRUE, FALSE, null()));
            assert!(!ev.0.is_null());
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(ev.0, path.as_ptr(), &mut has_access),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );

            // Restricted Medium-IL target tokens (restricting SID or deny-only user SID)
            // must be denied storage access, and restricted callers must get E_ACCESSDENIED.
            let rest_sid_tok = make_restricted_token(med_tok.0, false, true);
            let deny_user_tok = make_restricted_token(med_tok.0, true, false);
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    rest_sid_tok.0,
                    path.as_ptr(),
                    &mut has_access,
                ),
                S_OK
            );
            assert_eq!(has_access, FALSE);
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    deny_user_tok.0,
                    path.as_ptr(),
                    &mut has_access,
                ),
                S_OK
            );
            assert_eq!(has_access, FALSE);

            {
                assert_ne!(SetThreadToken(null(), rest_sid_tok.0), FALSE);
                let _rev = RevertGuard;
                assert_eq!(
                    QueryStorageAccess_FullTrustCaller_ForToken(
                        med_tok.0,
                        path.as_ptr(),
                        &mut has_access,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
            }

            {
                assert_ne!(SetThreadToken(null(), low_tok.0), FALSE);
                let _rev = RevertGuard;
                assert_eq!(
                    QueryStorageAccess_FullTrustCaller_ForToken(
                        med_tok.0,
                        path.as_ptr(),
                        &mut has_access,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
            }

            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(med_tok.0, path.as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(
                    med_tok.0,
                    1usize as LPCWSTR,
                    &mut has_access,
                ),
                E_POINTER
            );
            let heap = GetProcessHeap();
            let tiny_out = HeapAlloc(heap, 0, 2).cast::<BOOL>();
            assert!(!tiny_out.is_null());
            assert_eq!(
                QueryStorageAccess_FullTrustCaller_ForToken(med_tok.0, path.as_ptr(), tiny_out),
                E_POINTER
            );
            let _ = HeapFree(heap, 0, tiny_out.cast());
        }
    }
}
