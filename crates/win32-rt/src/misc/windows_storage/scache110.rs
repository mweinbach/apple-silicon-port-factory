//! Verified `windows.storage.dll` known-folder preparation, settings-provider
//! serialization, recent-docs cleanup, file-invoke policy, and historical
//! shell ordinal exports:
//! - Named:
//!   - `SHPrepareKnownFoldersCommon` (Win11 `#508`, RVA `0x4b2e60` -> `0x4b2ca0(3)` -> `0x4ba87c`)
//!   - `SHPrepareKnownFoldersUser` (Win11 `#509`, RVA `0x4b2e70` -> `0x4b2ca0(4)` -> `0x4ba87c`)
//!   - `GatherProviderSettings` (Wine `#7`, Win11 `#14`, RVA `0x4b1c40` -> `0x4b1d30` -> `0x5c8978`)
//!   - `ApplyProviderSettings` (Win11 `#5`, RVA `0x4b1580` -> `0x4b1650` -> `0x5c8814`)
//!   - `_CleanRecentDocs` (Win11 `#625`, RVA `0x506050` -> `0x3459dc` + `0x9d648`)
//!   - `_PredictReasonableImpact` (Win11 `#626`, RVA `0x28e580`)
//! - Ordinal-only (`EXTRA_EXPORTS`):
//!   - `#824` (`SHGetFolderTypeFromCanonicalName`, RVA `0x2a1830` -> `0x2e4070` / table `0x6498e0`)
//!   - `#862` (`SHCompareIDsFull`, RVA `0x12d0d0`)
//!   - `#866` (`SHExtCoCreateInstance`, RVA `0x97840` -> `_SHCoCreateInstance` `0x97d10`)
//!   - `#887` (`SHExtCoCreateInstanceCheckCategory`, RVA `0x597ad0` -> `0x97d10`)
//!   - `#914` (`CreateSortColumnArrayFromListDesc`, RVA `0x1cd9c0`, delegates to `storage_sort`)
//!   - `#1003` (`SHChangeNotifyAutoplayDrive`, RVA `0x55e350` -> `_SCNGetWindow` `0x14e04c`)
//!
//! # Static read-only ABI evidence
//! Verified against retail x64 `windows.storage.dll`
//! (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`, ImageBase
//! `0x180000000`) and matching public `Windows.Storage.pdb`
//! (SHA-256 `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`).
//!
//! # Documented omissions (no guesses, no constant/failure-only providers)
//! - `STORAGE_FillResultWithNullForKeys` (`#550`, RVA `0x339440`): ICF-folded to
//!   `mov eax, 0x80004001; ret` (`E_NOTIMPL`) in retail `windows.storage.dll`; omitted.
//! - `GetFileUndoText` (`#216`, RVA `0x2ce1c0` -> `0x2ce2a8`): formats localized templates loaded via
//!   `LoadStringW(g_hinst, 0x105f/0x105c/0x1044/0x1043/0x1030+uOp/0x1060+uOp)` from
//!   `windows.storage.dll.mui`, which is absent from the read-only reference set.

use crate::advapi32::{
    ConvertSidToStringSidW, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegEnumKeyExW,
    RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::com::{com_call_qi, com_call_release, com_call_slot, guid, Guid};
use crate::kernel32::file::CreateDirectoryW;
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree};
use crate::misc::combase::interface::method as validate_com_slot;
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance, CoTaskMemFree};
use crate::misc::shcore::SHRegGetValueFromHKCUHKLM;
use crate::misc::shell32::{
    self, accessible, checked_units, SHAddToRecentDocs, SHChangeNotify, SHGetDesktopFolder,
    SHGetKnownFolderPath,
};
use crate::misc::shlwapi::{PathGetDriveNumberW, StrCmpICW};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    FALSE, HANDLE, HRESULT, HWND, LPCWSTR, LPWSTR, S_OK, TRUE,
};
use crate::user32::message::PostMessageW;
use crate::user32::misc::AllowSetForegroundWindow;
use crate::user32::window::{GetWindowThreadProcessId, IsWindow};
use crate::user32::WPARAM;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const HKU: HANDLE = 0x8000_0003usize as HANDLE;

const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;

const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const LPTR: u32 = 0x0040;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const CLSCTX_INPROC_AND_LOCAL: u32 = 0x3;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const KF_FLAG_NO_ALIAS: u32 = 0x0000_1000;
const KF_FLAG_DONT_VERIFY: u32 = 0x0000_4000;
const KF_FLAG_CREATE: u32 = 0x0000_8000;

const FO_DELETE: u32 = 3;
/// Exact `SHFILEOPSTRUCTW.fFlags` used by `_CleanRecentDocs` (`0x180506207`):
/// `FOF_SILENT | FOF_NOCONFIRMATION | FOF_FILESONLY | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOF_NORECURSION`.
const CLEAN_RECENT_FOF_FLAGS: u16 = 0x1694;

const SHCNE_UPDATEDIR: i32 = 0x0000_1000;
const SHCNF_PATHW: u32 = 0x0005;
const SHCNF_FLUSH: u32 = 0x1000;

/// `SRRF_RT_REG_DWORD` (`0x18`) passed by `_PredictReasonableImpact` (`0x18028e610`).
const SRRF_RT_REG_DWORD: u32 = 0x0000_0018;
const DEFAULT_MULTIPLE_INVOKE_LIMIT: u32 = 15;
const DEFAULT_LEGACY_PLAYER_LIMIT: u32 = 100;

/// `WM_USER + 8` (`0x0408`) posted by `SHChangeNotifyAutoplayDrive` (`0x18055e3bd`).
const WM_SCN_AUTOPLAY_DRIVE: u32 = 0x0408;

const MAX_WIDE_INPUT: usize = 32_768;
const MAX_PIDL_BYTES: usize = 0x10_0000;
const MAX_SID_SUBAUTH: usize = 15;
const MAX_ENUM_ENTRIES: u32 = 4096;

/// `IContainerSettingsProvider` sole registered provider (`0x1801d7034`).
const KNOWN_FOLDERS_PROVIDER_W: &[u16] = &[
    b'K' as u16,
    b'n' as u16,
    b'o' as u16,
    b'w' as u16,
    b'n' as u16,
    b'F' as u16,
    b'o' as u16,
    b'l' as u16,
    b'd' as u16,
    b'e' as u16,
    b'r' as u16,
    b's' as u16,
    b'S' as u16,
    b'e' as u16,
    b't' as u16,
    b't' as u16,
    b'i' as u16,
    b'n' as u16,
    b'g' as u16,
    b's' as u16,
    b'P' as u16,
    b'r' as u16,
    b'o' as u16,
    b'v' as u16,
    b'i' as u16,
    b'd' as u16,
    b'e' as u16,
    b'r' as u16,
];

/// `RegistryData` fixed header size (`0x28` bytes, verified at `0x1805ce4f2` / `0x1805ce276`).
const REG_DATA_HEADER_BYTES: usize = 0x28;
/// `RegistryDataEntry` fixed header size (`0x2a` bytes, verified at `0x1805ce34e` / `0x1805ce9b0`).
const REG_ENTRY_HEADER_BYTES: usize = 0x2a;

/// `FOLDERTYPEID_Invalid` (`0x1806d7700`).
const FOLDERTYPEID_INVALID: Guid = guid("57807898-8c4f-4462-bb63-71042380b109");
/// `IID_IShellFolder2` (`0x1806b2c18`).
const IID_ISHELL_FOLDER2: Guid = guid("93f2f68c-1d1b-11d3-a30e-00c04f79abd1");

/// `CLSID_AutomaticDestinationList` (`0x1806d3ff8`).
const CLSID_AUTOMATIC_DESTINATION_LIST: Guid = guid("f0ae1542-f497-484b-a175-a20db09144ba");
/// `IID_IAutomaticDestinationList` (`0x1806bcb50`).
const IID_IAUTOMATIC_DESTINATION_LIST: Guid = guid("e9c5ef8d-fd41-4f72-ba87-eb03bad5817c");
/// `IID_IAutomaticDestinationList2` (`0x1806bcb80`).
const IID_IAUTOMATIC_DESTINATION_LIST2: Guid = guid("8dc24a1a-6314-4769-9d68-179786f4ced6");
/// `FOLDERID_Recent` (`0x1806b4b38`).
const FOLDERID_RECENT: Guid = guid("ae50c081-ebd2-438a-8655-8a092e34987a");

/// Exact CRC-64 filename computed by `HashAppID(L"Microsoft.Windows.Explorer_RecentFiles")`
/// (`0x18009dbd0` + `CRC64_LOOKUP_TABLE` at `0x1806bfce0`).
const EXPLORER_RECENT_FILES_APP_ID: &str = "Microsoft.Windows.Explorer_RecentFiles";
const EXPLORER_RECENT_DESTLIST_FILE: &str = "5f7b5f1e01b83767.automaticDestinations-ms";
const QUICK_ACCESS_SHELL_URI: &str = "shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}";

const EXPLORER_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
const SHELL_FOLDERS_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders";
const USER_SHELL_FOLDERS_REL: &str = "User Shell Folders";
const SHELL_FOLDERS_REL: &str = "Shell Folders";
const FOLDER_TYPES_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes";
const SHELL_EXT_BLOCKED_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";

/// Legacy canonical folder-type aliases from retail `.rdata` table `0x1806498e0` (4 entries).
const LEGACY_FOLDERTYPE_ALIASES: [(&str, &str); 4] = [
    ("MusicArtist", "Music"),
    ("MusicAlbum", "Music"),
    ("MusicIcons", "Music"),
    ("NotSpecified", "Generic"),
];

struct KnownFolderPrepEntry {
    id: Guid,
    legacy_name: Option<&'static str>,
    precreate: bool,
}

/// `KF_CATEGORY_COMMON` (`3`) entries prepared by `SHPrepareKnownFoldersCommon`
/// (`0x1804b2e60` -> `0x1804ba87c`). Includes `FOLDERID_ProgramData` legacy reset
/// (`0x1804baa28`) and the 4 fixed common roots (`0x1804baa37..0x1804baa6e`).
const COMMON_PREP_FOLDERS: &[KnownFolderPrepEntry] = &[
    KnownFolderPrepEntry {
        id: guid("0762d272-c50a-4bb0-a382-697dcd729b80"), // FOLDERID_UserProfiles
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("dfdf76a2-c82a-4d63-906a-5644ac457385"), // FOLDERID_Public
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("905e63b6-c1bf-494e-b29c-65b732d3d21a"), // FOLDERID_ProgramFiles
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("7c5a40ef-a0fb-4bfc-874a-c0f2e0b9fa8e"), // FOLDERID_ProgramFilesX86
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("62ab5d82-fdc1-4dc3-a9dd-070d1d495d97"), // FOLDERID_ProgramData
        legacy_name: Some("Common AppData"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("a4115719-d62e-491d-aa7c-e74b8be3b067"), // FOLDERID_CommonStartMenu
        legacy_name: Some("Common Start Menu"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("0139d44e-6afe-49f2-8690-3dafcae6ffb8"), // FOLDERID_CommonPrograms
        legacy_name: Some("Common Programs"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("82a5ea35-d9cd-47c5-9629-e15d2f714e6e"), // FOLDERID_CommonStartup
        legacy_name: Some("Common Startup"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("c4aa340d-f20f-4863-afef-f87ef2e6ba25"), // FOLDERID_PublicDesktop
        legacy_name: Some("Common Desktop"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("b94237e7-57ac-4347-9151-b08c6c32d1f7"), // FOLDERID_CommonTemplates
        legacy_name: Some("Common Templates"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("ed4824af-dce4-45a8-81e2-fc7965083634"), // FOLDERID_PublicDocuments
        legacy_name: Some("Common Documents"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("d0384e7d-bac3-4797-8f14-cba229b392b5"), // FOLDERID_CommonAdminTools
        legacy_name: Some("Common Administrative Tools"),
        precreate: false,
    },
    KnownFolderPrepEntry {
        id: guid("3214fab5-9757-4298-bb61-92a9deaa44ff"), // FOLDERID_PublicMusic
        legacy_name: Some("CommonMusic"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("b6ebfb86-6907-413c-9af7-4fc2abf07cc5"), // FOLDERID_PublicPictures
        legacy_name: Some("CommonPictures"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("2400183a-6185-49fb-a2d8-4a392a602ba3"), // FOLDERID_PublicVideos
        legacy_name: Some("CommonVideo"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("3d644c9b-1fb8-4f30-9b45-f670235f79c0"), // FOLDERID_PublicDownloads
        legacy_name: None,
        precreate: true,
    },
];

/// `KF_CATEGORY_PERUSER` (`4`) entries prepared by `SHPrepareKnownFoldersUser`
/// (`0x1804b2e70` -> `0x1804ba87c`), plus explicit `FOLDERID_Fonts` legacy reset (`0x1804baac4`).
/// Modern `{GUID}`-keyed folders are precreated without writing `{GUID}` entries to
/// `Shell Folders`, matching `SetLegacyPath` (`0x1804bb9df`).
const USER_PREP_FOLDERS: &[KnownFolderPrepEntry] = &[
    KnownFolderPrepEntry {
        id: guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641"), // FOLDERID_Desktop
        legacy_name: Some("Desktop"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("fdd39ad0-238f-46af-adb4-6c85480369c7"), // FOLDERID_Documents
        legacy_name: Some("Personal"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("1777f761-68ad-4d8a-87bd-30b759fa33dd"), // FOLDERID_Favorites
        legacy_name: Some("Favorites"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("625b53c3-ab48-4ec1-ba1f-a1ef4146fc19"), // FOLDERID_StartMenu
        legacy_name: Some("Start Menu"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("a77f5d77-2e2b-44c3-a6a2-aba601054a51"), // FOLDERID_Programs
        legacy_name: Some("Programs"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("b97d20bb-f46a-4c97-ba10-5e3608430854"), // FOLDERID_Startup
        legacy_name: Some("Startup"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("ae50c081-ebd2-438a-8655-8a092e34987a"), // FOLDERID_Recent
        legacy_name: Some("Recent"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("8983036c-27c0-404b-8f08-102d10dcfd74"), // FOLDERID_SendTo
        legacy_name: Some("SendTo"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("a63293e8-664e-48db-a079-df759e0509f7"), // FOLDERID_Templates
        legacy_name: Some("Templates"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("4bd8d571-6d19-48d3-be97-422220080e43"), // FOLDERID_Music
        legacy_name: Some("My Music"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("33e28130-4e1e-4676-835a-98395c3bc3bb"), // FOLDERID_Pictures
        legacy_name: Some("My Pictures"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("18989b1d-99b5-455b-841c-ab7c74e4ddfc"), // FOLDERID_Videos
        legacy_name: Some("My Video"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("3eb685db-65f9-4cf6-a03a-e3ef65729f3d"), // FOLDERID_RoamingAppData
        legacy_name: Some("AppData"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("f1b32785-6fba-4fcf-9d55-7b8e7f157091"), // FOLDERID_LocalAppData
        legacy_name: Some("Local AppData"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("352481e8-33be-4251-ba85-6007caedcf9d"), // FOLDERID_InternetCache
        legacy_name: Some("Cache"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("2b0f765d-c0e9-4171-908e-08a611b84ff6"), // FOLDERID_Cookies
        legacy_name: Some("Cookies"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("d9dc8a3b-b784-432e-a781-5a1130a75963"), // FOLDERID_History
        legacy_name: Some("History"),
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("724ef170-a42d-4fef-9f26-b60e846fba4f"), // FOLDERID_AdminTools
        legacy_name: Some("Administrative Tools"),
        precreate: false,
    },
    KnownFolderPrepEntry {
        id: guid("9e52ab10-f80d-49df-acb8-4330f5687855"), // FOLDERID_CDBurning
        legacy_name: Some("CD Burning"),
        precreate: false,
    },
    KnownFolderPrepEntry {
        id: guid("fd228cb7-ae11-4ae3-864c-16f3910ab8fe"), // FOLDERID_Fonts
        legacy_name: Some("Fonts"),
        precreate: false,
    },
    KnownFolderPrepEntry {
        id: guid("374de290-123f-4565-9164-39c4925e467b"), // FOLDERID_Downloads
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("a520a1a4-1780-4ff6-bd18-167343c5af16"), // FOLDERID_LocalAppDataLow
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("4c5c32ff-bb9d-43b0-b5b4-2d72e54eaaa4"), // FOLDERID_SavedGames
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("56784854-c6cb-462b-8169-88e350acb882"), // FOLDERID_Contacts
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("bfb9d5e0-c6a9-404c-b2b2-ae6db6af4968"), // FOLDERID_Links
        legacy_name: None,
        precreate: true,
    },
    KnownFolderPrepEntry {
        id: guid("7d1d3a04-debb-4115-95cf-2f29da2920da"), // FOLDERID_SavedSearches
        legacy_name: None,
        precreate: true,
    },
];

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

// ---------------------------------------------------------------------------
// Shared checked-memory, GUID, and registry helpers
// ---------------------------------------------------------------------------

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn format_braced_guid(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

unsafe fn read_guid_bytes_checked(ptr: *const u8) -> Result<[u8; 16], HRESULT> {
    if ptr.is_null() || !accessible(ptr, 16, false) {
        return Err(E_POINTER);
    }
    let mut bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), 16);
    Ok(bytes)
}

unsafe fn prepare_out_ptr<T>(out: *mut *mut T) -> Result<(), HRESULT> {
    if out.is_null() || !accessible(out, 1, true) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn read_wide_z_from_ptr(ptr: *const u16, limit: usize) -> Result<Vec<u16>, HRESULT> {
    let Ok(units) = checked_units::<u16>(ptr, limit) else {
        return Err(E_INVALIDARG);
    };
    if units.len() == limit {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

unsafe fn match_known_folders_provider(provider_name: LPCWSTR) -> Result<(), HRESULT> {
    if provider_name.is_null() {
        return Err(E_INVALIDARG);
    }
    let units = read_wide_z_from_ptr(provider_name, MAX_WIDE_INPUT)?;
    if units.as_slice() == KNOWN_FOLDERS_PROVIDER_W {
        Ok(())
    } else {
        Err(E_NOINTERFACE)
    }
}

/// Safely validates a guest `PSID` buffer against guard pages and converts it
/// to its canonical `S-1-...` UTF-16 string via `ConvertSidToStringSidW`.
unsafe fn sid_ptr_to_wide_string(user_sid: *const c_void) -> Result<Vec<u16>, HRESULT> {
    if user_sid.is_null() {
        return Err(E_INVALIDARG);
    }
    let raw = user_sid.cast::<u8>();
    if inaccessible(raw as usize, 8, false).is_some() {
        return Err(E_POINTER);
    }
    let sub_auth_count = raw.add(1).read_unaligned() as usize;
    if sub_auth_count > MAX_SID_SUBAUTH {
        return Err(hresult_from_win32(err::ERROR_INVALID_PARAMETER));
    }
    let total_bytes = 8 + sub_auth_count * 4;
    if inaccessible(raw as usize, total_bytes, false).is_some() {
        return Err(E_POINTER);
    }
    let mut sid_copy = [0u8; 8 + MAX_SID_SUBAUTH * 4];
    std::ptr::copy_nonoverlapping(raw, sid_copy.as_mut_ptr(), total_bytes);

    let mut sid_str: LPWSTR = null_mut();
    if ConvertSidToStringSidW(sid_copy.as_ptr(), &mut sid_str) == FALSE || sid_str.is_null() {
        let code = last_error();
        return Err(if code != 0 {
            hresult_from_win32(code)
        } else {
            E_INVALIDARG
        });
    }
    let units = checked_units::<u16>(sid_str, 512).unwrap_or_default();
    let _ = LocalFree(sid_str.cast());
    if units.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

// ---------------------------------------------------------------------------
// 1 & 2. SHPrepareKnownFoldersCommon / SHPrepareKnownFoldersUser
// ---------------------------------------------------------------------------

unsafe fn prepare_known_folders(
    root_hive: HANDLE,
    entries: &[KnownFolderPrepEntry],
    is_user: bool,
) {
    if is_user {
        // Retail `MigrateLocalKnownFoldersIfNeeded` (`0x1804ba7dc`):
        // check `HKCU\...\Explorer\LocalKnownFoldersMigrated`; if absent/0, mark `1`.
        let exp_w = to_wide_z(EXPLORER_SUBKEY);
        let val_w = to_wide_z("LocalKnownFoldersMigrated");
        let mut h_exp: HANDLE = null_mut();
        if RegCreateKeyExW(
            HKCU,
            exp_w.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_READ | KEY_WRITE,
            null_mut(),
            &mut h_exp,
            null_mut(),
        ) == err::ERROR_SUCCESS
        {
            let mut reg_ty: u32 = 0;
            let mut migrated: u32 = 0;
            let mut cb: u32 = 4;
            let rc = RegQueryValueExW(
                h_exp,
                val_w.as_ptr(),
                null_mut(),
                &mut reg_ty,
                (&mut migrated as *mut u32).cast::<u8>(),
                &mut cb,
            );
            if rc != err::ERROR_SUCCESS || reg_ty != REG_DWORD || migrated == 0 {
                let one: u32 = 1;
                let _ = RegSetValueExW(
                    h_exp,
                    val_w.as_ptr(),
                    0,
                    REG_DWORD,
                    (&one as *const u32).cast::<u8>(),
                    4,
                );
            }
            let _ = RegCloseKey(h_exp);
        }
    }

    let sf_subkey_w = to_wide_z(SHELL_FOLDERS_SUBKEY);
    let mut h_shell_folders: HANDLE = null_mut();
    let has_sf_key = RegCreateKeyExW(
        root_hive,
        sf_subkey_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null_mut(),
        &mut h_shell_folders,
        null_mut(),
    ) == err::ERROR_SUCCESS;

    for entry in entries {
        let id_bytes = entry.id.to_bytes();

        // `ResetKnownFolderLegacyPath` (`0x1804baba0` -> `SetLegacyPath` `0x1804bb914`):
        // resolve path with `KF_FLAG_DONT_VERIFY` and publish its `REG_SZ` entry into
        // `Shell Folders` (never writing `{GUID}`-named modern folders).
        if has_sf_key {
            if let Some(legacy_name) = entry.legacy_name {
                let mut resolved_ptr: *mut u16 = null_mut();
                if SHGetKnownFolderPath(
                    id_bytes.as_ptr(),
                    KF_FLAG_DONT_VERIFY,
                    null_mut(),
                    &mut resolved_ptr,
                ) >= 0
                    && !resolved_ptr.is_null()
                {
                    if let Ok(mut path_units) = checked_units::<u16>(resolved_ptr, 1024) {
                        path_units.push(0);
                        let val_name_w = to_wide_z(legacy_name);
                        let byte_len = (path_units.len() * 2) as u32;
                        let _ = RegSetValueExW(
                            h_shell_folders,
                            val_name_w.as_ptr(),
                            0,
                            REG_SZ,
                            path_units.as_ptr().cast::<u8>(),
                            byte_len,
                        );
                    }
                    CoTaskMemFree(resolved_ptr.cast());
                }
            }
        }

        // Precreate folders marked with `KF_DEFINITION_FLAG_PRECREATE` (`0x1804ba9c8`)
        // or the explicit common fixed folders (`0x1804baa37..0x1804baa6e`).
        if entry.precreate {
            let mut created_ptr: *mut u16 = null_mut();
            let hr = SHGetKnownFolderPath(
                id_bytes.as_ptr(),
                KF_FLAG_CREATE,
                null_mut(),
                &mut created_ptr,
            );
            if hr >= 0 && !created_ptr.is_null() {
                CoTaskMemFree(created_ptr.cast());
            }
        }
    }

    if has_sf_key {
        let _ = RegCloseKey(h_shell_folders);
    }
}

/// `void WINAPI SHPrepareKnownFoldersCommon(void)`
/// (`windows.storage.dll` Win11 `#508`, RVA `0x4b2e60` -> `SHPrepareKnownFolders(KF_CATEGORY_COMMON)`).
pub unsafe extern "win64" fn SHPrepareKnownFoldersCommon() {
    prepare_known_folders(HKLM, COMMON_PREP_FOLDERS, false);
}

/// `void WINAPI SHPrepareKnownFoldersUser(void)`
/// (`windows.storage.dll` Win11 `#509`, RVA `0x4b2e70` -> `SHPrepareKnownFolders(KF_CATEGORY_PERUSER)`).
pub unsafe extern "win64" fn SHPrepareKnownFoldersUser() {
    prepare_known_folders(HKCU, USER_PREP_FOLDERS, true);
}

// ---------------------------------------------------------------------------
// 3 & 4. GatherProviderSettings / ApplyProviderSettings (KnownFoldersSettingsProvider)
// ---------------------------------------------------------------------------

struct GatheredRegEntry {
    reg_type: u32,
    subkey_w: Vec<u16>,
    value_name_w: Vec<u16>,
    data: Vec<u8>,
}

fn push_utf16z_bytes(out: &mut Vec<u8>, units_no_nul: &[u16]) {
    for &u in units_no_nul {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
}

fn decode_utf16z_bytes(bytes: &[u8]) -> Result<Vec<u16>, HRESULT> {
    if bytes.is_empty() || (bytes.len() & 1) != 0 {
        return Err(E_INVALIDARG);
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    if *units.last().unwrap_or(&1) != 0 {
        return Err(E_INVALIDARG);
    }
    units.pop();
    if units.contains(&0) {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

unsafe fn gather_subkey_values(
    user_root: HANDLE,
    default_path_w: &[u16],
    rel_subkey: &str,
    out_entries: &mut Vec<GatheredRegEntry>,
    remaining: &mut usize,
) -> Result<(), HRESULT> {
    let rel_w: Vec<u16> = rel_subkey.encode_utf16().collect();
    let full_sub = combine_reg_path(default_path_w, &rel_w);
    let mut hkey: HANDLE = null_mut();
    match RegOpenKeyExW(user_root, full_sub.as_ptr(), 0, KEY_READ, &mut hkey) {
        err::ERROR_FILE_NOT_FOUND => return Ok(()),
        err::ERROR_SUCCESS => (),
        rc => return Err(hresult_from_win32(rc)),
    }
    let _key = RegistryKey(hkey);
    for idx in 0..=MAX_ENUM_ENTRIES {
        let mut name_buf = [0u16; 512];
        let mut name_cch: u32 = name_buf.len() as u32;
        let mut reg_type: u32 = 0;
        let mut data_cb: u32 = 0;

        let probe_rc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_cch,
            null_mut(),
            &mut reg_type,
            null_mut(),
            &mut data_cb,
        );
        if probe_rc == err::ERROR_NO_MORE_ITEMS {
            return Ok(());
        }
        if probe_rc != err::ERROR_SUCCESS && probe_rc != err::ERROR_MORE_DATA {
            return Err(hresult_from_win32(probe_rc));
        }
        if out_entries.len() >= MAX_ENUM_ENTRIES as usize || name_cch as usize >= name_buf.len() {
            return Err(hresult_from_win32(err::ERROR_MORE_DATA));
        }
        let needed =
            REG_ENTRY_HEADER_BYTES + (rel_w.len() + 2 + name_cch as usize) * 2 + data_cb as usize;
        *remaining = remaining.checked_sub(needed).ok_or(E_OUTOFMEMORY)?;
        let mut data = vec![0u8; data_cb as usize];
        let mut name_cch2: u32 = name_buf.len() as u32;
        let mut data_cb2: u32 = data_cb;
        let rc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_cch2,
            null_mut(),
            &mut reg_type,
            if data.is_empty() {
                null_mut()
            } else {
                data.as_mut_ptr()
            },
            &mut data_cb2,
        );
        if rc != err::ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        if data_cb2 > data_cb || name_cch2 > name_cch {
            return Err(hresult_from_win32(err::ERROR_MORE_DATA));
        }
        data.truncate(data_cb2 as usize);
        out_entries.push(GatheredRegEntry {
            reg_type,
            subkey_w: rel_w.clone(),
            value_name_w: name_buf[..name_cch2 as usize].to_vec(),
            data,
        });
    }
    Err(hresult_from_win32(err::ERROR_MORE_DATA))
}

struct RegistryKey(HANDLE);
impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

const MAX_SETTINGS_BYTES: usize = 16 * 1024 * 1024;

fn serialize_known_folders_blob(entries: &[GatheredRegEntry]) -> Vec<u8> {
    let id_w: Vec<u16> = "UserShellFolders".encode_utf16().collect();
    let default_path_w: Vec<u16> = EXPLORER_SUBKEY.encode_utf16().collect();

    let id_bytes = ((id_w.len() + 1) * 2) as u64;
    let target_sub_bytes = 0u64;
    let default_path_bytes = ((default_path_w.len() + 1) * 2) as u64;

    let mut blob = Vec::new();
    // Leading `u64` block count (`0x1805c8ba1: mov qword ptr [rax], 1`).
    blob.extend_from_slice(&1u64.to_le_bytes());

    // 40-byte (`0x28`) `RegistryData` header (`0x1805ce478`).
    blob.extend_from_slice(&id_bytes.to_le_bytes()); // +0x00
    blob.extend_from_slice(&target_sub_bytes.to_le_bytes()); // +0x08
    blob.extend_from_slice(&default_path_bytes.to_le_bytes()); // +0x10
    blob.extend_from_slice(&0u32.to_le_bytes()); // +0x18: state_location_type
    blob.extend_from_slice(&2u32.to_le_bytes()); // +0x1c: root_key (2 = HKU\<SID>)
    blob.extend_from_slice(&(entries.len() as u64).to_le_bytes()); // +0x20: entry_count
    push_utf16z_bytes(&mut blob, &id_w);
    push_utf16z_bytes(&mut blob, &default_path_w);

    // 42-byte (`0x2a`) `RegistryDataEntry` headers + payloads (`0x1805ce9a8` / `0x1805d0570`).
    for entry in entries {
        let sub_bytes = ((entry.subkey_w.len() + 1) * 2) as u64;
        let val_bytes = ((entry.value_name_w.len() + 1) * 2) as u64;
        let data_bytes = entry.data.len() as u64;

        blob.extend_from_slice(&entry.reg_type.to_le_bytes()); // +0x00
        blob.extend_from_slice(&0u32.to_le_bytes()); // +0x04
        blob.extend_from_slice(&sub_bytes.to_le_bytes()); // +0x08
        blob.extend_from_slice(&val_bytes.to_le_bytes()); // +0x10
        blob.extend_from_slice(&1u32.to_le_bytes()); // +0x18: op_kind (1 = set)
        blob.extend_from_slice(&0u32.to_le_bytes()); // +0x1c
        blob.extend_from_slice(&data_bytes.to_le_bytes()); // +0x20
        blob.push(0u8); // +0x28: is_delete_key
        blob.push(0u8); // +0x29: is_user_sid_value
        push_utf16z_bytes(&mut blob, &entry.subkey_w);
        push_utf16z_bytes(&mut blob, &entry.value_name_w);
        blob.extend_from_slice(&entry.data);
    }

    blob
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, HRESULT> {
    let slice = buf.get(off..off + 4).ok_or(E_INVALIDARG)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Result<u64, HRESULT> {
    let slice = buf.get(off..off + 8).ok_or(E_INVALIDARG)?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn combine_reg_path(base_w: &[u16], sub_w: &[u16]) -> Vec<u16> {
    if sub_w.is_empty() {
        let mut out = base_w.to_vec();
        out.push(0);
        return out;
    }
    if base_w.is_empty() {
        let mut out = sub_w.to_vec();
        out.push(0);
        return out;
    }
    let mut out = Vec::with_capacity(base_w.len() + 1 + sub_w.len() + 1);
    out.extend_from_slice(base_w);
    if *base_w.last().unwrap_or(&0) != b'\\' as u16 {
        out.push(b'\\' as u16);
    }
    out.extend_from_slice(sub_w);
    out.push(0);
    out
}

/// `HRESULT WINAPI GatherProviderSettings(LPCWSTR pszProviderName, PSID pUserSid, DWORD cbIn,
/// BYTE *pbIn, DWORD *pdwVersion, DWORD *pcbOut, BYTE **ppbOut)`
/// (`windows.storage.dll` Wine `#7`, Win11 `#14`, RVA `0x4b1c40` -> `0x4b1d30` -> `0x5c8978`).
pub unsafe extern "win64" fn GatherProviderSettings(
    provider_name: LPCWSTR,
    user_sid: *mut c_void,
    _cb_in: DWORD,
    _pb_in: *mut u8,
    pdw_version: *mut DWORD,
    pcb_out: *mut DWORD,
    ppb_out: *mut *mut u8,
) -> HRESULT {
    if let Err(hr) = match_known_folders_provider(provider_name) {
        return hr;
    }
    if pdw_version.is_null()
        || !accessible(pdw_version, 1, true)
        || pcb_out.is_null()
        || !accessible(pcb_out, 1, true)
        || ppb_out.is_null()
        || !accessible(ppb_out, 1, true)
    {
        return E_POINTER;
    }
    let (a, b, c) = (pdw_version as usize, pcb_out as usize, ppb_out as usize);
    if a.abs_diff(b) < 4
        || [a, b]
            .iter()
            .any(|&v| v < c + size_of::<usize>() && c < v + 4)
    {
        return E_INVALIDARG;
    }
    pdw_version.write_unaligned(0);
    pcb_out.write_unaligned(0);
    ppb_out.write_unaligned(null_mut());

    let sid_units = match sid_ptr_to_wide_string(user_sid) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let mut sid_z = sid_units.clone();
    sid_z.push(0);

    // Retail `OpenHKUWithUserSidForHKCU` (`0x1805cf810`): opens `HKU\<SID>`.
    let mut user_root: HANDLE = null_mut();
    let open_rc = RegOpenKeyExW(HKU, sid_z.as_ptr(), 0, KEY_READ, &mut user_root);
    if open_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(open_rc);
    }

    let explorer_w: Vec<u16> = EXPLORER_SUBKEY.encode_utf16().collect();
    let mut entries = Vec::new();
    // Exact 2 subkeys in `g_knownFolderDefinitions` (`0x1807a65d0` -> `0x1807a6590`).
    let _key = RegistryKey(user_root);
    let mut remaining = MAX_SETTINGS_BYTES - serialize_known_folders_blob(&[]).len();
    for folder in [USER_SHELL_FOLDERS_REL, SHELL_FOLDERS_REL] {
        if let Err(hr) =
            gather_subkey_values(user_root, &explorer_w, folder, &mut entries, &mut remaining)
        {
            return hr;
        }
    }

    if entries.is_empty() {
        pdw_version.write_unaligned(1);
        return S_OK;
    }

    let blob = serialize_known_folders_blob(&entries);
    if blob.len() > u32::MAX as usize {
        return E_OUTOFMEMORY;
    }
    let out_mem = LocalAlloc(LPTR, blob.len());
    if out_mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), out_mem.cast::<u8>(), blob.len());

    pdw_version.write_unaligned(1);
    pcb_out.write_unaligned(blob.len() as DWORD);
    ppb_out.write_unaligned(out_mem.cast::<u8>());
    S_OK
}

// Only the UserShellFolders block emitted by GatherProviderSettings is
// supported. In particular, a wire root selector is never a hive capability.
fn parse_settings(mut blob: &[u8]) -> Result<Vec<GatheredRegEntry>, HRESULT> {
    fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8], HRESULT> {
        let (data, rest) = input.split_at_checked(n).ok_or(E_INVALIDARG)?;
        *input = rest;
        Ok(data)
    }
    if read_u64_le(take(&mut blob, 8)?, 0)? != 1 {
        return Err(E_INVALIDARG);
    }
    let header = take(&mut blob, REG_DATA_HEADER_BYTES)?;
    let count = read_u64_le(header, 32)?;
    if read_u64_le(header, 8)? != 0
        || read_u32_le(header, 24)? != 0
        || read_u32_le(header, 28)? != 2
        || count == 0
        || count > MAX_ENUM_ENTRIES as u64
    {
        return Err(E_INVALIDARG);
    }
    for (offset, expected) in [(0, "UserShellFolders"), (16, EXPLORER_SUBKEY)] {
        let bytes = take(&mut blob, read_u64_le(header, offset)? as usize)?;
        if !decode_utf16z_bytes(bytes)?
            .into_iter()
            .eq(expected.encode_utf16())
        {
            return Err(E_INVALIDARG);
        }
    }
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let h = take(&mut blob, REG_ENTRY_HEADER_BYTES)?;
        if read_u32_le(h, 4)? != 0
            || read_u32_le(h, 24)? != 1
            || read_u32_le(h, 28)? != 0
            || h[40] != 0
            || h[41] != 0
        {
            return Err(E_INVALIDARG);
        }
        let subkey_w = decode_utf16z_bytes(take(&mut blob, read_u64_le(h, 8)? as usize)?)?;
        if ![USER_SHELL_FOLDERS_REL, SHELL_FOLDERS_REL]
            .iter()
            .any(|k| subkey_w.iter().copied().eq(k.encode_utf16()))
        {
            return Err(E_INVALIDARG);
        }
        let value_name_w = decode_utf16z_bytes(take(&mut blob, read_u64_le(h, 16)? as usize)?)?;
        if value_name_w.len() >= 512 {
            return Err(E_INVALIDARG);
        }
        let data = take(&mut blob, read_u64_le(h, 32)? as usize)?.to_vec();
        entries.push(GatheredRegEntry {
            reg_type: read_u32_le(h, 0)?,
            subkey_w,
            value_name_w,
            data,
        });
    }
    if !blob.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(entries)
}

/// `HRESULT WINAPI ApplyProviderSettings(LPCWSTR pszProviderName, PSID pUserSid,
/// DWORD dwVersion, DWORD cbData, BYTE *pbData)`
/// (`windows.storage.dll` Win11 `#5`, RVA `0x4b1580` -> `0x4b1650` -> `0x5c8814`).
pub unsafe extern "win64" fn ApplyProviderSettings(
    provider_name: LPCWSTR,
    user_sid: *mut c_void,
    dw_version: DWORD,
    cb_data: DWORD,
    pb_data: *mut u8,
) -> HRESULT {
    if let Err(hr) = match_known_folders_provider(provider_name) {
        return hr;
    }
    // Retail `KnownFoldersSettingsProvider::ApplySettings` (`0x1804b1681`).
    if dw_version != 1 {
        return E_NOTIMPL;
    }
    // Retail `0x1804b169d..0x1804b16cb` and `ApplyRegistrySettings` `0x1805c884c`.
    if cb_data < 8 || cb_data as usize > MAX_SETTINGS_BYTES || pb_data.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(pb_data as usize, cb_data as usize, false).is_some() {
        return E_POINTER;
    }

    let sid_units = match sid_ptr_to_wide_string(user_sid) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let mut sid_z = sid_units.clone();
    sid_z.push(0);

    let mut blob = vec![0u8; cb_data as usize];
    std::ptr::copy_nonoverlapping(pb_data, blob.as_mut_ptr(), cb_data as usize);

    // Decode and validate the entire snapshot before opening any writable key.
    let entries = match parse_settings(&blob) {
        Ok(entries) => entries,
        Err(hr) => return hr,
    };
    let mut root = null_mut();
    let rc = RegOpenKeyExW(HKU, sid_z.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut root);
    if rc != err::ERROR_SUCCESS {
        return hresult_from_win32(rc);
    }
    let _root = RegistryKey(root);
    let explorer: Vec<u16> = EXPLORER_SUBKEY.encode_utf16().collect();
    for entry in entries {
        let path = combine_reg_path(&explorer, &entry.subkey_w);
        let mut target = null_mut();
        let rc = RegCreateKeyExW(
            root,
            path.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_WRITE,
            null_mut(),
            &mut target,
            null_mut(),
        );
        if rc != err::ERROR_SUCCESS {
            return hresult_from_win32(rc);
        }
        let _target = RegistryKey(target);
        let mut name = entry.value_name_w;
        name.push(0);
        let rc = RegSetValueExW(
            target,
            name.as_ptr(),
            0,
            entry.reg_type,
            entry.data.as_ptr(),
            entry.data.len() as u32,
        );
        if rc != err::ERROR_SUCCESS {
            return hresult_from_win32(rc);
        }
    }

    // Retail `0x1804b175d..0x1804b1802`: verify `<SID>\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders` opens.
    let mut usf_path = Vec::new();
    usf_path.extend_from_slice(&sid_units);
    usf_path.push(b'\\' as u16);
    usf_path.extend(EXPLORER_SUBKEY.encode_utf16());
    usf_path.push(b'\\' as u16);
    usf_path.extend(USER_SHELL_FOLDERS_REL.encode_utf16());
    usf_path.push(0);

    let mut h_usf: HANDLE = null_mut();
    let usf_rc = RegOpenKeyExW(HKU, usf_path.as_ptr(), 0, KEY_READ, &mut h_usf);
    if usf_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(usf_rc);
    }
    let _ = RegCloseKey(h_usf);

    S_OK
}

// ---------------------------------------------------------------------------
// 5. _CleanRecentDocs
// ---------------------------------------------------------------------------

unsafe fn checked_call(obj: *mut c_void, slot: usize, a: u64, b: u64, c: u64) -> HRESULT {
    match validate_com_slot(obj, slot) {
        Ok(f) => crate::call_guest8(f, obj as u64, a, b, c, 0, 0, 0, 0) as HRESULT,
        Err(hr) => hr,
    }
}

/// `HRESULT WINAPI _CleanRecentDocs(void)`
/// (`windows.storage.dll` Win11 `#625`, RVA `0x506050`).
///
/// Faithfully mirrors retail `recdocs.cpp` + `HomeFolderSettings::ClearList(1, false, false)`
/// (`0x1803459dc`) + `GetDestListFileName` (`0x18009d648`):
/// 1. Clears `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs` via `RegDeleteTreeW`.
/// 2. Deletes `<FOLDERID_Recent>\*.lnk` via `SHFileOperationWithAdditionalFlags(FO_DELETE, ..., 0x1694)`.
/// 3. Clears guest-local RecentDocs MRU state (`SHAddToRecentDocs(0, NULL)`).
/// 4. Activates `CLSID_AutomaticDestinationList` (`IID_IAutomaticDestinationList`) via
///    `CoCreateInstance`, calls `Initialize(L"Microsoft.Windows.Explorer_RecentFiles", NULL,
///    "<Recent>\\AutomaticDestinations\\5f7b5f1e01b83767.automaticDestinations-ms")` (slot 3),
///    `ClearList(0)` (slot 13), and optional `IAutomaticDestinationList2` slot 16.
/// 5. Broadcasts `SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, "shell:::{679f85cb-...}")`
///    and `SHChangeNotify(0, SHCNF_FLUSH, NULL, NULL)`.
pub unsafe extern "win64" fn _CleanRecentDocs() -> HRESULT {
    let rec_subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs");
    let mut h_recent: HANDLE = null_mut();
    let create_rc = RegCreateKeyExW(
        HKCU,
        rec_subkey.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_ALL_ACCESS,
        null_mut(),
        &mut h_recent,
        null_mut(),
    );
    if create_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(create_rc);
    }
    let del_tree_rc = RegDeleteTreeW(h_recent, null());
    let _ = RegCloseKey(h_recent);
    if del_tree_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(del_tree_rc);
    }

    let recent_guid_bytes = FOLDERID_RECENT.to_bytes();
    let mut recent_dir_ptr: *mut u16 = null_mut();
    let hr = SHGetKnownFolderPath(
        recent_guid_bytes.as_ptr(),
        KF_FLAG_NO_ALIAS,
        null_mut(),
        &mut recent_dir_ptr,
    );
    if hr < 0 {
        return hr;
    }
    if recent_dir_ptr.is_null() {
        return E_FAIL;
    }
    let recent_units = checked_units::<u16>(recent_dir_ptr, 260).unwrap_or_default();
    CoTaskMemFree(recent_dir_ptr.cast());
    if recent_units.is_empty() {
        return E_FAIL;
    }

    let mut pattern = recent_units.clone();
    if *pattern.last().unwrap_or(&0) != b'\\' as u16 {
        pattern.push(b'\\' as u16);
    }
    pattern.extend("*.lnk".encode_utf16());
    if pattern.len() + 2 > 0x105 {
        return hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
    }
    // Double-NUL terminated `pFrom` buffer (`0x1805061e4`).
    pattern.push(0);
    pattern.push(0);

    let mut op = ShFileOpStructW {
        hwnd: null_mut(),
        w_func: FO_DELETE,
        p_from: pattern.as_ptr(),
        p_to: null(),
        f_flags: CLEAN_RECENT_FOF_FLAGS,
        f_any_operations_aborted: FALSE,
        h_name_mappings: null_mut(),
        lpsz_progress_title: null(),
    };
    let op_rc = super::storage_files::SHFileOperationWithAdditionalFlags(
        (&mut op as *mut ShFileOpStructW).cast::<u8>(),
        0,
        0,
    );
    if op_rc != 0
        && op_rc != err::ERROR_FILE_NOT_FOUND as i32
        && op_rc != err::ERROR_PATH_NOT_FOUND as i32
    {
        return E_FAIL;
    }

    // Clear guest-local recent docs MRU (`FreeRecentDocsData` equivalent).
    SHAddToRecentDocs(0, null());

    // `HomeFolderSettings::ClearList(HomeFolderItemType::RecentFiles = 1, false, false)` (`0x1803459dc`).
    let clsid_bytes = CLSID_AUTOMATIC_DESTINATION_LIST.to_bytes();
    let iid_bytes = IID_IAUTOMATIC_DESTINATION_LIST.to_bytes();
    let mut dest_list: *mut c_void = null_mut();
    let co_hr = CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_AND_LOCAL,
        iid_bytes.as_ptr(),
        &mut dest_list,
    );
    if co_hr < 0 {
        return co_hr;
    }
    if dest_list.is_null() {
        return E_FAIL;
    }

    let mut auto_dir = recent_units;
    if *auto_dir.last().unwrap_or(&0) != b'\\' as u16 {
        auto_dir.push(b'\\' as u16);
    }
    auto_dir.extend("AutomaticDestinations".encode_utf16());
    let mut auto_dir_z = auto_dir.clone();
    auto_dir_z.push(0);
    let _ = CreateDirectoryW(auto_dir_z.as_ptr(), null_mut());

    let mut dest_file = auto_dir;
    dest_file.push(b'\\' as u16);
    dest_file.extend(EXPLORER_RECENT_DESTLIST_FILE.encode_utf16());
    dest_file.push(0);

    let app_id_w = to_wide_z(EXPLORER_RECENT_FILES_APP_ID);

    let clear_hr = (|| -> HRESULT {
        let init_hr = checked_call(
            dest_list,
            3,
            app_id_w.as_ptr() as u64,
            0,
            dest_file.as_ptr() as u64,
        );
        if init_hr < 0 {
            return init_hr;
        }
        let clr_hr = checked_call(dest_list, 13, 0, 0, 0);
        if clr_hr < 0 {
            return clr_hr;
        }
        let mut dest_list2: *mut c_void = null_mut();
        if checked_call(
            dest_list,
            0,
            &IID_IAUTOMATIC_DESTINATION_LIST2 as *const Guid as u64,
            (&raw mut dest_list2) as u64,
            0,
        ) >= 0
            && !dest_list2.is_null()
        {
            let hr2 = checked_call(dest_list2, 16, 0, 0, 0);
            checked_call(dest_list2, 2, 0, 0, 0);
            if hr2 < 0 {
                return hr2;
            }
        }
        S_OK
    })();
    checked_call(dest_list, 2, 0, 0, 0);
    if clear_hr < 0 {
        return clear_hr;
    }

    let quick_access_w = to_wide_z(QUICK_ACCESS_SHELL_URI);
    SHChangeNotify(
        SHCNE_UPDATEDIR,
        SHCNF_PATHW,
        quick_access_w.as_ptr().cast::<c_void>(),
        null(),
    );
    SHChangeNotify(0, SHCNF_FLUSH, null(), null());
    S_OK
}

// ---------------------------------------------------------------------------
// 6. _PredictReasonableImpact
// ---------------------------------------------------------------------------

/// `BOOL WINAPI _PredictReasonableImpact(UINT cItems, int nInvokeType, BOOL fForce)`
/// (`windows.storage.dll` Win11 `#626`, RVA `0x28e580`).
pub unsafe extern "win64" fn _PredictReasonableImpact(
    count: u32,
    invoke_type: i32,
    force: BOOL,
) -> BOOL {
    if invoke_type == 2 && force == TRUE {
        return TRUE;
    }
    let subkey = to_wide_z(EXPLORER_SUBKEY);
    let value_name = if invoke_type == 1 {
        to_wide_z("MultipleInvokePromptMinimum")
    } else {
        to_wide_z("LegacyPlayerInvokeLimit")
    };
    let mut val: u32 = 0;
    let mut cb: u32 = 4;
    let rc = SHRegGetValueFromHKCUHKLM(
        subkey.as_ptr(),
        value_name.as_ptr(),
        SRRF_RT_REG_DWORD,
        null_mut(),
        (&mut val as *mut u32).cast::<c_void>(),
        &mut cb,
    );
    let limit = if rc == err::ERROR_SUCCESS {
        val
    } else if invoke_type == 1 {
        DEFAULT_MULTIPLE_INVOKE_LIMIT
    } else {
        DEFAULT_LEGACY_PLAYER_LIMIT
    };
    if count <= limit {
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// 7. #824 SHGetFolderTypeFromCanonicalName
// ---------------------------------------------------------------------------

unsafe fn lookup_folder_type_canonical_in_registry(target_w: &[u16]) -> Option<Guid> {
    let root_w = to_wide_z(FOLDER_TYPES_SUBKEY);
    let mut h_root: HANDLE = null_mut();
    if RegOpenKeyExW(HKLM, root_w.as_ptr(), 0, KEY_READ, &mut h_root) != err::ERROR_SUCCESS {
        return None;
    }

    let val_name_w = to_wide_z("CanonicalName");
    let mut found: Option<Guid> = None;
    let mut idx: u32 = 0;

    while idx < MAX_ENUM_ENTRIES {
        let mut sub_buf = [0u16; 64];
        let mut sub_cch: u32 = sub_buf.len() as u32;
        let rc = RegEnumKeyExW(
            h_root,
            idx,
            sub_buf.as_mut_ptr(),
            &mut sub_cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc != err::ERROR_SUCCESS {
            break;
        }
        idx += 1;

        let len = (sub_cch as usize).min(sub_buf.len() - 1);
        sub_buf[len] = 0;
        if len != 38 || sub_buf[0] != b'{' as u16 || sub_buf[37] != b'}' as u16 {
            continue;
        }
        let mut guid_bytes = [0u8; 16];
        if CLSIDFromString(sub_buf.as_ptr(), guid_bytes.as_mut_ptr()) < 0 {
            continue;
        }

        let mut h_sub: HANDLE = null_mut();
        if RegOpenKeyExW(h_root, sub_buf.as_ptr(), 0, KEY_READ, &mut h_sub) != err::ERROR_SUCCESS {
            continue;
        }
        let mut reg_ty: u32 = 0;
        let mut cname_buf = [0u16; 260];
        let mut cname_cb: u32 = (cname_buf.len() * 2) as u32;
        let q_rc = RegQueryValueExW(
            h_sub,
            val_name_w.as_ptr(),
            null_mut(),
            &mut reg_ty,
            cname_buf.as_mut_ptr().cast::<u8>(),
            &mut cname_cb,
        );
        let _ = RegCloseKey(h_sub);

        if q_rc == err::ERROR_SUCCESS && reg_ty == REG_SZ && cname_cb >= 2 {
            let max_units = ((cname_cb as usize) / 2).min(cname_buf.len() - 1);
            cname_buf[max_units] = 0;
            if StrCmpICW(cname_buf.as_ptr(), target_w.as_ptr()) == 0 {
                found = Some(Guid::from_bytes(guid_bytes));
                break;
            }
        }
    }

    let _ = RegCloseKey(h_root);
    found
}

/// `HRESULT WINAPI SHGetFolderTypeFromCanonicalName(LPCWSTR pszCanonicalName, FOLDERTYPEID *pftid)`
/// (`windows.storage.dll` Wine/Win11 `#824`, RVA `0x2a1830`).
pub(super) unsafe extern "win64" fn sh_get_folder_type_from_canonical_name(
    canonical_name: LPCWSTR,
    pftid: *mut Guid,
) -> HRESULT {
    if pftid.is_null() || !accessible(pftid, 1, true) {
        return E_POINTER;
    }
    pftid.write_unaligned(FOLDERTYPEID_INVALID);

    if canonical_name.is_null() {
        return E_INVALIDARG;
    }
    let mut name_units = match read_wide_z_from_ptr(canonical_name, 260) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    if name_units.is_empty() {
        return E_FAIL;
    }
    name_units.push(0);

    if let Some(ftid) = lookup_folder_type_canonical_in_registry(&name_units) {
        pftid.write_unaligned(ftid);
        return S_OK;
    }

    // Retail fallback alias table at `0x1806498e0` (4 entries).
    for (alias, replacement) in LEGACY_FOLDERTYPE_ALIASES {
        let alias_w = to_wide_z(alias);
        if StrCmpICW(alias_w.as_ptr(), name_units.as_ptr()) == 0 {
            let repl_w = to_wide_z(replacement);
            if let Some(ftid) = lookup_folder_type_canonical_in_registry(&repl_w) {
                pftid.write_unaligned(ftid);
                return S_OK;
            }
            return E_FAIL;
        }
    }

    E_FAIL
}

// ---------------------------------------------------------------------------
// 8. #862 SHCompareIDsFull
// ---------------------------------------------------------------------------

/// Safely walks a guest PIDL chain and returns `(item_count, total_byte_len)`.
/// A `NULL` PIDL returns `Ok((0, 0))` (matching retail `0x18012d12f`).
unsafe fn inspect_pidl_checked(pidl: *const u8) -> Result<(usize, usize), HRESULT> {
    if pidl.is_null() {
        return Ok((0, 0));
    }
    let mut off: usize = 0;
    let mut count: usize = 0;
    loop {
        if off + 2 > MAX_PIDL_BYTES {
            return Err(E_INVALIDARG);
        }
        let cur = pidl.add(off);
        if !accessible(cur, 2, false) {
            return Err(E_POINTER);
        }
        let cb = u16::from_le_bytes([cur.read_unaligned(), cur.add(1).read_unaligned()]) as usize;
        if cb == 0 {
            return Ok((count, off + 2));
        }
        if cb < 2 || off + cb + 2 > MAX_PIDL_BYTES {
            return Err(E_INVALIDARG);
        }
        if !accessible(cur, cb, false) {
            return Err(E_POINTER);
        }
        off += cb;
        count += 1;
    }
}

/// `HRESULT WINAPI SHCompareIDsFull(LPARAM lParam, PCIDLIST_ABSOLUTE pidl1,
/// PCIDLIST_ABSOLUTE pidl2, int *piOrder)`
/// (`windows.storage.dll` Wine/Win11 `#862`, RVA `0x12d0d0`).
pub(super) unsafe extern "win64" fn sh_compare_ids_full(
    lparam: isize,
    pidl1: *const u8,
    pidl2: *const u8,
    pi_order: *mut i32,
) -> HRESULT {
    if !pi_order.is_null() && !accessible(pi_order, 1, true) {
        return E_POINTER;
    }

    let (count1, size1) = match inspect_pidl_checked(pidl1) {
        Ok(v) => v,
        Err(hr) => {
            if !pi_order.is_null() {
                pi_order.write_unaligned(-1);
            }
            return hr;
        }
    };
    let (count2, size2) = match inspect_pidl_checked(pidl2) {
        Ok(v) => v,
        Err(hr) => {
            if !pi_order.is_null() {
                pi_order.write_unaligned(-1);
            }
            return hr;
        }
    };

    let mut desktop: *mut c_void = null_mut();
    let hr = SHGetDesktopFolder(&mut desktop);
    if hr < 0 {
        return hr;
    }
    if desktop.is_null() {
        return E_FAIL;
    }

    let result_hr = if pidl1 == pidl2 {
        S_OK
    } else if count1 == count2
        && size1 == size2
        && size1 > 0
        && std::slice::from_raw_parts(pidl1, size1) == std::slice::from_raw_parts(pidl2, size2)
    {
        S_OK
    } else {
        let mut eff_lparam = lparam;
        if (eff_lparam as usize & 0xFFFF_0000) != 0 {
            let mut sf2: *mut c_void = null_mut();
            if com_call_qi(desktop, &IID_ISHELL_FOLDER2, &mut sf2) >= 0 && !sf2.is_null() {
                com_call_release(sf2);
            } else {
                eff_lparam = (eff_lparam as u16) as isize;
            }
        }
        com_call_slot(desktop, 7, eff_lparam as u64, pidl1 as u64, pidl2 as u64)
    };

    if !pi_order.is_null() {
        let order = if result_hr >= 0 {
            (result_hr as u16 as i16) as i32
        } else {
            -1
        };
        pi_order.write_unaligned(order);
    }

    com_call_release(desktop);
    result_hr
}

// ---------------------------------------------------------------------------
// 9 & 10. #866 SHExtCoCreateInstance / #887 SHExtCoCreateInstanceCheckCategory
// ---------------------------------------------------------------------------

unsafe fn is_shell_extension_blocked(clsid_braced: &str) -> bool {
    let sub_w = to_wide_z(SHELL_EXT_BLOCKED_SUBKEY);
    let val_w = to_wide_z(clsid_braced);
    for hive in [HKLM, HKCU] {
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) == err::ERROR_SUCCESS {
            let mut cb: u32 = 0;
            let rc = RegQueryValueExW(
                hkey,
                val_w.as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut cb,
            );
            let _ = RegCloseKey(hkey);
            if rc == err::ERROR_SUCCESS || rc == err::ERROR_MORE_DATA {
                return true;
            }
        }
    }
    false
}

unsafe fn sh_ext_co_create_impl(
    rclsid: *const u8,
    punk_outer: *mut c_void,
    dw_cls_context: DWORD,
    dw_flags: DWORD,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let clsid_bytes = match read_guid_bytes_checked(rclsid) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let iid_bytes = match read_guid_bytes_checked(riid) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if !punk_outer.is_null() {
        for slot in 0..=2 {
            if let Err(hr) = validate_com_slot(punk_outer, slot) {
                return hr;
            }
        }
    }

    let clsid = Guid::from_bytes(clsid_bytes);
    let iid = Guid::from_bytes(iid_bytes);

    // Retail `_ShouldLoadShellExt` -> `_FindPolicyEntry` (`0x180147e10`):
    // honor `Shell Extensions\Blocked` under HKLM and HKCU.
    let clsid_str = format_braced_guid(&clsid);
    if is_shell_extension_blocked(&clsid_str) {
        return E_ACCESSDENIED;
    }

    let mut out_obj: *mut c_void = null_mut();
    let hr = if (dw_cls_context & CLSCTX_INPROC_SERVER) != 0 && (dw_flags & 1) == 0 {
        if let Some(local_hr) = shell32::create_instance(&clsid, &iid, punk_outer, &mut out_obj) {
            local_hr
        } else {
            CoCreateInstance(
                clsid_bytes.as_ptr(),
                punk_outer,
                dw_cls_context,
                iid_bytes.as_ptr(),
                &mut out_obj,
            )
        }
    } else {
        CoCreateInstance(
            clsid_bytes.as_ptr(),
            punk_outer,
            dw_cls_context,
            iid_bytes.as_ptr(),
            &mut out_obj,
        )
    };

    if hr >= 0 {
        if out_obj.is_null() {
            return E_FAIL;
        }
        if !accessible(ppv, 1, true) {
            checked_call(out_obj, 2, 0, 0, 0);
            return E_POINTER;
        }
        ppv.write_unaligned(out_obj);
    }
    hr
}

/// `HRESULT WINAPI SHExtCoCreateInstance(REFCLSID rclsid, IUnknown *punkOuter,
/// DWORD dwClsContext, EXTCOCREATEFLAGS dwFlags, REFIID riid, void **ppv)`
/// (`windows.storage.dll` Wine/Win11 `#866`, RVA `0x97840` -> `_SHCoCreateInstance` `0x97d10`).
pub(super) unsafe extern "win64" fn sh_ext_co_create_instance(
    rclsid: *const u8,
    punk_outer: *mut c_void,
    dw_cls_context: DWORD,
    dw_flags: DWORD,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sh_ext_co_create_impl(rclsid, punk_outer, dw_cls_context, dw_flags, riid, ppv)
}

/// `HRESULT WINAPI SHExtCoCreateInstanceCheckCategory(REFCLSID rclsid, REFCATID rcatid,
/// IUnknown *punkOuter, DWORD dwClsContext, EXTCOCREATEFLAGS dwFlags, REFIID riid, void **ppv)`
/// (`windows.storage.dll` Wine/Win11 `#887`, RVA `0x597ad0`).
pub(super) unsafe extern "win64" fn sh_ext_co_create_instance_check_category(
    rclsid: *const u8,
    rcatid: *const u8,
    punk_outer: *mut c_void,
    dw_cls_context: DWORD,
    dw_flags: DWORD,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let clsid_bytes = match read_guid_bytes_checked(rclsid) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let catid_bytes = match read_guid_bytes_checked(rcatid) {
        Ok(b) => b,
        Err(hr) => return hr,
    };

    let clsid_str = format_braced_guid(&Guid::from_bytes(clsid_bytes));
    let catid_str = format_braced_guid(&Guid::from_bytes(catid_bytes));
    let key_path = to_wide_z(&format!(
        "CLSID\\{clsid_str}\\Implemented Categories\\{catid_str}"
    ));

    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKCR, key_path.as_ptr(), 0, KEY_READ, &mut hkey) != err::ERROR_SUCCESS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let _ = RegCloseKey(hkey);

    sh_ext_co_create_impl(rclsid, punk_outer, dw_cls_context, dw_flags | 2, riid, ppv)
}

// ---------------------------------------------------------------------------
// 11. #914 CreateSortColumnArrayFromListDesc
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI CreateSortColumnArrayFromListDesc(IListDescription *pld, ISortColumnArray **ppsca)`
/// (`windows.storage.dll` Wine/Win11 `#914`, RVA `0x1cd9c0`).
///
/// Identical retail target to `STORAGE_CreateSortColumnArrayFromListDesc` (`0x51ea10` -> `0x1cd9c0`).
pub(super) unsafe extern "win64" fn create_sort_column_array_from_list_desc(
    pld: *mut c_void,
    ppsca: *mut *mut c_void,
) -> HRESULT {
    super::storage_sort::STORAGE_CreateSortColumnArrayFromListDesc(pld, ppsca)
}

// ---------------------------------------------------------------------------
// 12. #1003 SHChangeNotifyAutoplayDrive
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI SHChangeNotifyAutoplayDrive(LPCWSTR pszPath)`
/// (`windows.storage.dll` Wine/Win11 `#1003`, RVA `0x55e350`).
pub(super) unsafe extern "win64" fn sh_change_notify_autoplay_drive(psz_path: LPCWSTR) -> HRESULT {
    let hwnd_raw = (*super::globals::Global_WindowsStorage_hwndSCN()) as usize;
    let hwnd = hwnd_raw as HWND;
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return E_FAIL;
    }

    let drive = if psz_path.is_null() {
        -1i32
    } else {
        let mut units = match read_wide_z_from_ptr(psz_path, MAX_WIDE_INPUT) {
            Ok(u) => u,
            Err(_) => return E_POINTER,
        };
        units.push(0);
        PathGetDriveNumberW(units.as_ptr())
    };

    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != 0 {
        let _ = AllowSetForegroundWindow(pid);
    }
    let _ = PostMessageW(hwnd, WM_SCN_AUTOPLAY_DRIVE, (drive as isize) as WPARAM, 0);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::ConvertStringSidToSidW;
    use crate::advapi32::RegDeleteValueW;
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IUnknown,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::misc::shell32::wine_storage::SHSetKnownFolderPath;
    use crate::misc::shell32::{ILFree, SHParseDisplayName};
    use crate::user32::message::PeekMessageW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow};
    use crate::user32::MSG;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;
    const PM_REMOVE: u32 = 0x0001;
    const REGCLS_MULTIPLEUSE: u32 = 1;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    struct TestHive(HANDLE, Vec<u16>);
    impl TestHive {
        unsafe fn new(hive: HANDLE) -> Self {
            let path = to_wide_z(&format!(r"Software\StorageTests\{}-{:x}", std::process::id(), hive as usize));
            let mut key = null_mut();
            assert_eq!(RegCreateKeyExW(HKU, path.as_ptr(), 0, null_mut(), 0,
                KEY_ALL_ACCESS, null_mut(), &mut key, null_mut()), 0);
            assert_eq!(crate::advapi32::RegOverridePredefKey(hive, key), 0);
            RegCloseKey(key);
            Self(hive, path)
        }
    }
    impl Drop for TestHive {
        fn drop(&mut self) {
            unsafe {
                crate::advapi32::RegOverridePredefKey(self.0, null_mut());
                RegDeleteTreeW(HKU, self.1.as_ptr());
            }
        }
    }

    unsafe fn alloc_guarded_region() -> (*mut u8, *mut u8) {
        let base = VirtualAlloc(
            null_mut(),
            GUARD_STRIDE * 2,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        ) as *mut u8;
        assert!(!base.is_null());
        let guard = base.add(GUARD_STRIDE);
        let mut old: u32 = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old),
            TRUE
        );
        // Seed a non-NUL UTF-16 unit before the guard boundary so wide-string probes
        // genuinely straddle into the NOACCESS page instead of stopping at a zeroed NUL.
        guard.sub(2).cast::<u16>().write_unaligned(b'A' as u16);
        (base, guard)
    }

    unsafe fn query_reg_sz(hive: HANDLE, subkey: &str, name: &str) -> Option<String> {
        let sub_w = to_wide_z(subkey);
        let val_w = to_wide_z(name);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != err::ERROR_SUCCESS {
            return None;
        }
        let mut ty: u32 = 0;
        let mut buf = [0u16; 512];
        let mut cb: u32 = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr().cast::<u8>(),
            &mut cb,
        );
        let _ = RegCloseKey(hkey);
        if rc != err::ERROR_SUCCESS || ty != REG_SZ {
            return None;
        }
        let n = (cb as usize / 2).min(buf.len());
        let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    #[test]
    fn prepare_known_folders_common_and_user_populate_registry_and_vfs() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _drive = crate::path::tests::temp_mount("C:");
        unsafe {
            let _machine = TestHive::new(HKLM);
            let _user = TestHive::new(HKCU);
            // Delete legacy values so we prove SHPrepareKnownFolders* actually writes them.
            let sf_w = to_wide_z(SHELL_FOLDERS_SUBKEY);
            let mut h_lm: HANDLE = null_mut();
            if RegOpenKeyExW(HKLM, sf_w.as_ptr(), 0, KEY_WRITE, &mut h_lm) == err::ERROR_SUCCESS {
                let _ = RegDeleteValueW(h_lm, to_wide_z("Common AppData").as_ptr());
                let _ = RegDeleteValueW(h_lm, to_wide_z("Common Desktop").as_ptr());
                let _ = RegCloseKey(h_lm);
            }
            let mut h_cu: HANDLE = null_mut();
            if RegOpenKeyExW(HKCU, sf_w.as_ptr(), 0, KEY_WRITE, &mut h_cu) == err::ERROR_SUCCESS {
                let _ = RegDeleteValueW(h_cu, to_wide_z("Desktop").as_ptr());
                let _ = RegDeleteValueW(h_cu, to_wide_z("Fonts").as_ptr());
                let _ = RegCloseKey(h_cu);
            }

            SHPrepareKnownFoldersCommon();
            let prog_data = query_reg_sz(HKLM, SHELL_FOLDERS_SUBKEY, "Common AppData")
                .expect("Common AppData written");
            assert!(prog_data.eq_ignore_ascii_case(r"C:\ProgramData"));
            let common_desk = query_reg_sz(HKLM, SHELL_FOLDERS_SUBKEY, "Common Desktop")
                .expect("Common Desktop written");
            assert!(common_desk.eq_ignore_ascii_case(r"C:\users\Public\Desktop"));

            SHPrepareKnownFoldersUser();
            let desk =
                query_reg_sz(HKCU, SHELL_FOLDERS_SUBKEY, "Desktop").expect("Desktop written");
            assert!(desk.to_ascii_lowercase().ends_with(r"\desktop"));
            let fonts = query_reg_sz(HKCU, SHELL_FOLDERS_SUBKEY, "Fonts").expect("Fonts written");
            assert!(fonts.eq_ignore_ascii_case(r"C:\Windows\Fonts"));
            // Modern GUID-keyed folders must NOT be written into legacy Shell Folders.
            assert!(query_reg_sz(
                HKCU,
                SHELL_FOLDERS_SUBKEY,
                "{374DE290-123F-4565-9164-39C4925E467B}"
            )
            .is_none());

            // Verify LocalKnownFoldersMigrated DWORD was set to 1.
            let exp_w = to_wide_z(EXPLORER_SUBKEY);
            let mut h_exp: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(HKCU, exp_w.as_ptr(), 0, KEY_READ, &mut h_exp),
                err::ERROR_SUCCESS
            );
            let mut ty = 0u32;
            let mut migrated = 0u32;
            let mut cb = 4u32;
            assert_eq!(
                RegQueryValueExW(
                    h_exp,
                    to_wide_z("LocalKnownFoldersMigrated").as_ptr(),
                    null_mut(),
                    &mut ty,
                    (&mut migrated as *mut u32).cast::<u8>(),
                    &mut cb,
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(h_exp);
            assert_eq!(ty, REG_DWORD);
            assert_eq!(migrated, 1);
        }
    }

    #[test]
    fn gather_and_apply_provider_settings_roundtrip_and_guards() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let sid_text = "S-1-5-21-111111111-222222222-333333333-1109";
            let sid_w = to_wide_z(sid_text);
            let mut sid_ptr: *mut c_void = null_mut();
            assert_eq!(ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid_ptr), TRUE);
            assert!(!sid_ptr.is_null());

            let usf_full = format!(
                r"{sid_text}\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"
            );
            let mut h_usf: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKU,
                    to_wide_z(&usf_full).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_usf,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let sample_val = to_wide_z(r"C:\Temp\SCache110Docs");
            assert_eq!(
                RegSetValueExW(
                    h_usf,
                    to_wide_z("SCache110Val").as_ptr(),
                    0,
                    REG_SZ,
                    sample_val.as_ptr().cast::<u8>(),
                    (sample_val.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(h_usf);

            let provider_w = to_wide_z("KnownFoldersSettingsProvider");
            let bogus_w = to_wide_z("UnknownProvider");

            // Negative provider/version/buffer checks.
            let mut ver: DWORD = 0xDEAD;
            let mut cb: DWORD = 0xDEAD;
            let mut pb: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(
                GatherProviderSettings(
                    bogus_w.as_ptr(),
                    sid_ptr,
                    0,
                    null_mut(),
                    &mut ver,
                    &mut cb,
                    &mut pb
                ),
                E_NOINTERFACE
            );
            assert_eq!(
                GatherProviderSettings(
                    provider_w.as_ptr(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut ver,
                    &mut cb,
                    &mut pb
                ),
                E_INVALIDARG
            );
            assert_eq!(
                GatherProviderSettings(
                    provider_w.as_ptr(),
                    sid_ptr,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut cb,
                    &mut pb
                ),
                E_POINTER
            );

            // Positive Gather using unaligned out buffers.
            let mut raw_out = [0u8; 32];
            let unaligned_ver = raw_out.as_mut_ptr().add(1).cast::<DWORD>();
            let unaligned_cb = raw_out.as_mut_ptr().add(7).cast::<DWORD>();
            let unaligned_pb = raw_out.as_mut_ptr().add(13).cast::<*mut u8>();
            assert_eq!(
                GatherProviderSettings(
                    provider_w.as_ptr(),
                    sid_ptr,
                    0,
                    null_mut(),
                    unaligned_ver,
                    unaligned_cb,
                    unaligned_pb,
                ),
                S_OK
            );
            let got_ver = unaligned_ver.read_unaligned();
            let got_cb = unaligned_cb.read_unaligned();
            let got_pb = unaligned_pb.read_unaligned();
            assert_eq!(got_ver, 1);
            assert!(got_cb > (8 + REG_DATA_HEADER_BYTES + REG_ENTRY_HEADER_BYTES) as u32);
            assert!(!got_pb.is_null());

            // Delete the value, then restore it with ApplyProviderSettings.
            let mut h_usf2: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKU,
                    to_wide_z(&usf_full).as_ptr(),
                    0,
                    KEY_WRITE,
                    &mut h_usf2
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegDeleteValueW(h_usf2, to_wide_z("SCache110Val").as_ptr()),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(h_usf2);
            assert!(query_reg_sz(HKU, &usf_full, "SCache110Val").is_none());

            // Negative Apply checks (bad version, truncated blob, guard page).
            assert_eq!(
                ApplyProviderSettings(provider_w.as_ptr(), sid_ptr, 2, got_cb, got_pb),
                E_NOTIMPL
            );
            assert_eq!(
                ApplyProviderSettings(provider_w.as_ptr(), sid_ptr, 1, 4, got_pb),
                E_INVALIDARG
            );
            assert_eq!(
                ApplyProviderSettings(provider_w.as_ptr(), sid_ptr, 1, 16, got_pb),
                E_INVALIDARG
            );

            let (region, guard) = alloc_guarded_region();
            assert_eq!(
                ApplyProviderSettings(provider_w.as_ptr(), sid_ptr, 1, got_cb, guard.sub(4)),
                E_POINTER
            );
            assert_eq!(
                GatherProviderSettings(
                    guard.sub(2).cast(),
                    sid_ptr,
                    0,
                    null_mut(),
                    &mut ver,
                    &mut cb,
                    &mut pb
                ),
                E_INVALIDARG
            );
            assert_eq!(
                GatherProviderSettings(
                    provider_w.as_ptr(),
                    guard.sub(4).cast(),
                    0,
                    null_mut(),
                    &mut ver,
                    &mut cb,
                    &mut pb
                ),
                E_POINTER
            );
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);

            // A forged root, key deletion, or trailing invalid entry cannot
            // write even the first otherwise valid value.
            let mut forged = std::slice::from_raw_parts(got_pb, got_cb as usize).to_vec();
            let first = serialize_known_folders_blob(&[]).len();
            for (idx, value) in [(8 + 28, 0), (first + 40, 1), (8 + 32, 2)] {
                let old = forged[idx];
                forged[idx] = value;
                assert_eq!(
                    ApplyProviderSettings(
                        provider_w.as_ptr(),
                        sid_ptr,
                        1,
                        got_cb,
                        forged.as_mut_ptr()
                    ),
                    E_INVALIDARG
                );
                assert!(query_reg_sz(HKU, &usf_full, "SCache110Val").is_none());
                forged[idx] = old;
            }
            // Positive Apply from unaligned copy restores value byte-for-byte.
            let mut unaligned_blob = vec![0u8; got_cb as usize + 3];
            std::ptr::copy_nonoverlapping(
                got_pb,
                unaligned_blob.as_mut_ptr().add(1),
                got_cb as usize,
            );
            assert_eq!(
                ApplyProviderSettings(
                    provider_w.as_ptr(),
                    sid_ptr,
                    1,
                    got_cb,
                    unaligned_blob.as_mut_ptr().add(1),
                ),
                S_OK
            );
            assert_eq!(
                query_reg_sz(HKU, &usf_full, "SCache110Val").as_deref(),
                Some(r"C:\Temp\SCache110Docs")
            );

            let _ = LocalFree(got_pb.cast());
            let _ = LocalFree(sid_ptr);
            let _ = RegDeleteTreeW(HKU, sid_w.as_ptr());
        }
    }

    #[test]
    fn predict_reasonable_impact_defaults_and_registry_override() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _user = TestHive::new(HKCU);
            let _machine = TestHive::new(HKLM);
            let exp_w = to_wide_z(EXPLORER_SUBKEY);
            let mut h_exp: HANDLE = null_mut();
            let _ = RegCreateKeyExW(
                HKCU,
                exp_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h_exp,
                null_mut(),
            );
            let _ = RegDeleteValueW(h_exp, to_wide_z("MultipleInvokePromptMinimum").as_ptr());
            let _ = RegDeleteValueW(h_exp, to_wide_z("LegacyPlayerInvokeLimit").as_ptr());

            // Force bypass when invoke_type == 2 && force == TRUE.
            assert_eq!(_PredictReasonableImpact(9999, 2, TRUE), TRUE);
            // Defaults: 15 for invoke_type == 1, 100 otherwise.
            assert_eq!(_PredictReasonableImpact(15, 1, FALSE), TRUE);
            assert_eq!(_PredictReasonableImpact(16, 1, FALSE), FALSE);
            assert_eq!(_PredictReasonableImpact(100, 2, FALSE), TRUE);
            assert_eq!(_PredictReasonableImpact(101, 2, FALSE), FALSE);

            // Registry override via HKCU.
            let custom: u32 = 4;
            assert_eq!(
                RegSetValueExW(
                    h_exp,
                    to_wide_z("MultipleInvokePromptMinimum").as_ptr(),
                    0,
                    REG_DWORD,
                    (&custom as *const u32).cast::<u8>(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(_PredictReasonableImpact(4, 1, FALSE), TRUE);
            assert_eq!(_PredictReasonableImpact(5, 1, FALSE), FALSE);

            let _ = RegDeleteValueW(h_exp, to_wide_z("MultipleInvokePromptMinimum").as_ptr());
            let _ = RegCloseKey(h_exp);
        }
    }

    #[test]
    fn folder_type_canonical_name_lookup_aliases_and_guards() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let music_guid = guid("94d6ddcc-4a68-4175-a374-bd584a510b78");
            let sub = format!(r"{FOLDER_TYPES_SUBKEY}\{}", format_braced_guid(&music_guid));
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    to_wide_z(&sub).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let cname = to_wide_z("Music");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    to_wide_z("CanonicalName").as_ptr(),
                    0,
                    REG_SZ,
                    cname.as_ptr().cast::<u8>(),
                    (cname.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(hkey);

            // Unaligned out GUID + direct match + legacy alias match.
            let mut raw = [0u8; 24];
            let unaligned_out = raw.as_mut_ptr().add(3).cast::<Guid>();
            assert_eq!(
                sh_get_folder_type_from_canonical_name(to_wide_z("music").as_ptr(), unaligned_out),
                S_OK
            );
            assert_eq!(unaligned_out.read_unaligned(), music_guid);

            assert_eq!(
                sh_get_folder_type_from_canonical_name(
                    to_wide_z("MusicAlbum").as_ptr(),
                    unaligned_out
                ),
                S_OK
            );
            assert_eq!(unaligned_out.read_unaligned(), music_guid);

            // Unknown name resets output to FOLDERTYPEID_Invalid and returns E_FAIL.
            assert_eq!(
                sh_get_folder_type_from_canonical_name(
                    to_wide_z("NoSuchFolderType110").as_ptr(),
                    unaligned_out
                ),
                E_FAIL
            );
            assert_eq!(unaligned_out.read_unaligned(), FOLDERTYPEID_INVALID);

            // Guard page and NULL checks.
            let (region, guard) = alloc_guarded_region();
            assert_eq!(
                sh_get_folder_type_from_canonical_name(to_wide_z("Music").as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                sh_get_folder_type_from_canonical_name(
                    to_wide_z("Music").as_ptr(),
                    guard.sub(8).cast()
                ),
                E_POINTER
            );
            assert_eq!(
                sh_get_folder_type_from_canonical_name(guard.sub(2).cast(), unaligned_out),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
            let _ = RegDeleteTreeW(HKLM, to_wide_z(&sub).as_ptr());
        }
    }

    #[test]
    fn compare_ids_full_and_autoplay_drive_and_sort_alias() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _windows = crate::path::tests::temp_mount(r"C:\Windows");
        let _data = crate::path::tests::temp_mount(r"C:\ProgramData");
        unsafe {
            let mut pidl_a: *mut u8 = null_mut();
            let mut pidl_b: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(
                    to_wide_z(r"C:\Windows").as_ptr(),
                    null_mut(),
                    &mut pidl_a,
                    0,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                SHParseDisplayName(
                    to_wide_z(r"C:\ProgramData").as_ptr(),
                    null_mut(),
                    &mut pidl_b,
                    0,
                    null_mut()
                ),
                S_OK
            );

            let mut order_raw = [0u8; 8];
            let unaligned_order = order_raw.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                sh_compare_ids_full(0, pidl_a, pidl_a, unaligned_order),
                S_OK
            );
            assert_eq!(unaligned_order.read_unaligned(), 0);

            let hr_diff = sh_compare_ids_full(0x1000_0000, pidl_a, pidl_b, unaligned_order);
            assert!(hr_diff >= 0);
            assert_ne!(unaligned_order.read_unaligned(), 0);

            let (region, guard) = alloc_guarded_region();
            assert_eq!(
                sh_compare_ids_full(0, pidl_a, pidl_b, guard.sub(2).cast()),
                E_POINTER
            );
            assert_eq!(
                sh_compare_ids_full(0, guard.sub(1), pidl_b, unaligned_order),
                E_POINTER
            );
            assert_eq!(unaligned_order.read_unaligned(), -1);

            ILFree(pidl_a);
            ILFree(pidl_b);

            // #914 invalid-arg / guard check.
            assert_eq!(
                create_sort_column_array_from_list_desc(null_mut(), null_mut()),
                E_POINTER
            );
            let mut out_sca: *mut c_void = null_mut();
            assert_eq!(
                create_sort_column_array_from_list_desc(null_mut(), &mut out_sca),
                E_INVALIDARG
            );

            // #1003 SHChangeNotifyAutoplayDrive: no window -> E_FAIL; valid hwndSCN -> posts 0x408.
            let hwnd_slot = super::super::globals::Global_WindowsStorage_hwndSCN();
            let saved_hwnd = *hwnd_slot;
            *hwnd_slot = 0;
            assert_eq!(
                sh_change_notify_autoplay_drive(to_wide_z(r"D:\").as_ptr()),
                E_FAIL
            );

            let hwnd = CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                to_wide_z("SCache110SCN").as_ptr(),
                0,
                0,
                0,
                1,
                1,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            *hwnd_slot = hwnd as usize;

            assert_eq!(
                sh_change_notify_autoplay_drive(guard.sub(2).cast()),
                E_POINTER
            );
            assert_eq!(
                sh_change_notify_autoplay_drive(to_wide_z(r"D:\media").as_ptr()),
                S_OK
            );
            let mut msg: MSG = std::mem::zeroed();
            assert_eq!(
                PeekMessageW(
                    &mut msg,
                    hwnd,
                    WM_SCN_AUTOPLAY_DRIVE,
                    WM_SCN_AUTOPLAY_DRIVE,
                    PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(msg.message, WM_SCN_AUTOPLAY_DRIVE);
            assert_eq!(msg.wparam, 3); // 'D' - 'A' == 3

            *hwnd_slot = saved_hwnd;
            assert_eq!(DestroyWindow(hwnd), TRUE);
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
        }
    }

    struct MockDestListState {
        init_calls: AtomicU32,
        clear_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_dl_qi(
        this: *mut ComObj<MockDestListState>,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper::<MockDestListState>(
            this,
            riid,
            out,
            &[IID_IUnknown, IID_IAUTOMATIC_DESTINATION_LIST],
        )
    }

    unsafe extern "win64" fn mock_dl_init(
        this: *mut c_void,
        app_id: LPCWSTR,
        _proc_name: LPCWSTR,
        dest_file: LPCWSTR,
    ) -> HRESULT {
        let obj = &*(this as *const ComObj<MockDestListState>);
        let app_s =
            String::from_utf16_lossy(&checked_units::<u16>(app_id, 260).unwrap_or_default());
        let file_s =
            String::from_utf16_lossy(&checked_units::<u16>(dest_file, 260).unwrap_or_default());
        if app_s == EXPLORER_RECENT_FILES_APP_ID && file_s.ends_with(EXPLORER_RECENT_DESTLIST_FILE)
        {
            obj.inner.init_calls.fetch_add(1, Ordering::Relaxed);
            S_OK
        } else {
            E_INVALIDARG
        }
    }

    unsafe extern "win64" fn mock_dl_unused(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_dl_clear(this: *mut c_void, _flags: u32) -> HRESULT {
        let obj = &*(this as *const ComObj<MockDestListState>);
        obj.inner.clear_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    struct MockFactoryState {
        target: *mut c_void,
    }

    unsafe extern "win64" fn mock_cf_qi(
        this: *mut ComObj<MockFactoryState>,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper::<MockFactoryState>(
            this,
            riid,
            out,
            &[IID_IUnknown, crate::com::IID_IClassFactory],
        )
    }

    unsafe extern "win64" fn mock_cf_create(
        this: *mut c_void,
        _outer: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const ComObj<MockFactoryState>);
        com_call_qi(obj.inner.target, riid, out)
    }

    unsafe extern "win64" fn mock_cf_lock(_this: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    #[test]
    fn clean_recent_docs_and_ext_cocreate_category_and_blocklist() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _temp = crate::path::tests::temp_mount(r"C:\Temp");
        let _profile = crate::path::tests::temp_mount(r"C:\users");
        unsafe {
            let _user = TestHive::new(HKCU);
            let _classes = TestHive::new(HKCR);
            static DL_VTBL: OnceLock<[usize; 14]> = OnceLock::new();
            let dl_vtbl = register_vtable_once(&DL_VTBL, || {
                [
                    mock_dl_qi as *const () as usize,
                    com_add_ref::<MockDestListState> as *const () as usize,
                    com_release::<MockDestListState> as *const () as usize,
                    mock_dl_init as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_unused as *const () as usize,
                    mock_dl_clear as *const () as usize,
                ]
            });

            static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let cf_vtbl = register_vtable_once(&CF_VTBL, || {
                [
                    mock_cf_qi as *const () as usize,
                    com_add_ref::<MockFactoryState> as *const () as usize,
                    com_release::<MockFactoryState> as *const () as usize,
                    mock_cf_create as *const () as usize,
                    mock_cf_lock as *const () as usize,
                ]
            });

            let dl_obj = ComObj::new(
                dl_vtbl,
                MockDestListState {
                    init_calls: AtomicU32::new(0),
                    clear_calls: AtomicU32::new(0),
                },
            );
            let cf_obj = ComObj::new(
                cf_vtbl,
                MockFactoryState {
                    target: dl_obj.cast(),
                },
            );

            // Redirect FOLDERID_Recent to an isolated temp directory before cleaning.
            let temp_dir = r"C:\Temp\SCache110Recent";
            let host_dir = crate::path::to_host(temp_dir).unwrap();
            std::fs::create_dir_all(&host_dir).unwrap();
            std::fs::write(host_dir.join("probe.lnk"), b"lnk").unwrap();
            std::fs::write(host_dir.join("keep.txt"), b"keep").unwrap();
            assert_eq!(SHSetKnownFolderPath(
                &FOLDERID_RECENT,
                0x2000,
                null_mut(),
                to_wide_z(temp_dir).as_ptr(),
            ), S_OK);

            // Without CLSID_AutomaticDestinationList registered, _CleanRecentDocs returns REGDB_E_CLASSNOTREG.
            let hr_unreg = _CleanRecentDocs();
            assert_eq!(hr_unreg, 0x8004_0154u32 as i32);
            assert!(!host_dir.join("probe.lnk").exists());
            assert_eq!(std::fs::read(host_dir.join("keep.txt")).unwrap(), b"keep");

            // Register mock AutomaticDestinationList class and test positive path.
            let mut cookie: u32 = 0;
            let clsid_bytes = CLSID_AUTOMATIC_DESTINATION_LIST.to_bytes();
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    cf_obj.cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );

            // Re-seed RecentDocs key and probe.lnk.
            let rec_key =
                to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs");
            let mut h_rec: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    rec_key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_rec,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let dummy = to_wide_z("entry.txt");
            let _ = RegSetValueExW(
                h_rec,
                to_wide_z("0").as_ptr(),
                0,
                REG_SZ,
                dummy.as_ptr().cast::<u8>(),
                (dummy.len() * 2) as u32,
            );
            let _ = RegCloseKey(h_rec);
            std::fs::write(host_dir.join("probe2.lnk"), b"lnk").unwrap();

            assert_eq!(_CleanRecentDocs(), S_OK);
            assert_eq!((*dl_obj).inner.init_calls.load(Ordering::Relaxed), 1);
            assert_eq!((*dl_obj).inner.clear_calls.load(Ordering::Relaxed), 1);
            assert!(query_reg_sz(
                HKCU,
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs",
                "0"
            )
            .is_none());
            assert!(!host_dir.join("probe2.lnk").exists());
            assert_eq!(std::fs::read(host_dir.join("keep.txt")).unwrap(), b"keep");

            // #866 SHExtCoCreateInstance and #887 SHExtCoCreateInstanceCheckCategory.
            let iid_bytes = IID_IAUTOMATIC_DESTINATION_LIST.to_bytes();
            let cat_guid = guid("11011011-2222-3333-4444-555566667777");
            let cat_bytes = cat_guid.to_bytes();
            let mut out_iface: *mut c_void = null_mut();

            assert_eq!(
                sh_ext_co_create_instance(
                    clsid_bytes.as_ptr(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                S_OK
            );
            assert!(!out_iface.is_null());
            com_call_release(out_iface);

            // Missing category -> CLASS_E_CLASSNOTAVAILABLE.
            assert_eq!(
                sh_ext_co_create_instance_check_category(
                    clsid_bytes.as_ptr(),
                    cat_bytes.as_ptr(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                CLASS_E_CLASSNOTAVAILABLE
            );

            // Add category key -> succeeds.
            let cat_reg = format!(
                "CLSID\\{}\\Implemented Categories\\{}",
                format_braced_guid(&CLSID_AUTOMATIC_DESTINATION_LIST),
                format_braced_guid(&cat_guid)
            );
            let mut h_cat: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCR,
                    to_wide_z(&cat_reg).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_cat,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(h_cat);

            assert_eq!(
                sh_ext_co_create_instance_check_category(
                    clsid_bytes.as_ptr(),
                    cat_bytes.as_ptr(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                S_OK
            );
            com_call_release(out_iface);

            // Unaligned GUIDs/output and guard-page checks for #866 and #887.
            let mut unaligned_buf = [0u8; 64];
            std::ptr::copy_nonoverlapping(
                clsid_bytes.as_ptr(),
                unaligned_buf.as_mut_ptr().add(1),
                16,
            );
            std::ptr::copy_nonoverlapping(
                cat_bytes.as_ptr(),
                unaligned_buf.as_mut_ptr().add(19),
                16,
            );
            std::ptr::copy_nonoverlapping(
                iid_bytes.as_ptr(),
                unaligned_buf.as_mut_ptr().add(37),
                16,
            );
            let unaligned_ppv = unaligned_buf.as_mut_ptr().add(55).cast::<*mut c_void>();
            assert_eq!(
                sh_ext_co_create_instance_check_category(
                    unaligned_buf.as_ptr().add(1),
                    unaligned_buf.as_ptr().add(19),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    unaligned_buf.as_ptr().add(37),
                    unaligned_ppv,
                ),
                S_OK
            );
            let unaligned_iface = unaligned_ppv.read_unaligned();
            assert!(!unaligned_iface.is_null());
            com_call_release(unaligned_iface);

            let (region, guard) = alloc_guarded_region();
            assert_eq!(
                sh_ext_co_create_instance(
                    guard.sub(8),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                E_POINTER
            );
            assert_eq!(
                sh_ext_co_create_instance_check_category(
                    clsid_bytes.as_ptr(),
                    guard.sub(8),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                E_POINTER
            );
            assert_eq!(
                sh_ext_co_create_instance(
                    clsid_bytes.as_ptr(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    guard.sub(4).cast(),
                ),
                E_POINTER
            );
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);

            // Block CLSID in Shell Extensions\Blocked -> E_ACCESSDENIED.
            let mut h_blk: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    to_wide_z(SHELL_EXT_BLOCKED_SUBKEY).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_blk,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let clsid_braced = format_braced_guid(&CLSID_AUTOMATIC_DESTINATION_LIST);
            let empty_w = to_wide_z("");
            assert_eq!(
                RegSetValueExW(
                    h_blk,
                    to_wide_z(&clsid_braced).as_ptr(),
                    0,
                    REG_SZ,
                    empty_w.as_ptr().cast::<u8>(),
                    2,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                sh_ext_co_create_instance(
                    clsid_bytes.as_ptr(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    0,
                    iid_bytes.as_ptr(),
                    &mut out_iface,
                ),
                E_ACCESSDENIED
            );
            let _ = RegDeleteValueW(h_blk, to_wide_z(&clsid_braced).as_ptr());
            let _ = RegCloseKey(h_blk);

            let _ = RegDeleteTreeW(
                HKCR,
                to_wide_z(&format!(
                    "CLSID\\{}",
                    format_braced_guid(&CLSID_AUTOMATIC_DESTINATION_LIST)
                ))
                .as_ptr(),
            );
            let _ = CoRevokeClassObject(cookie);
            com_release::<MockFactoryState>(cf_obj);
            com_release::<MockDestListState>(dl_obj);
            let mut h_usf_clean: HANDLE = null_mut();
            if RegOpenKeyExW(
                HKCU,
                to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders")
                    .as_ptr(),
                0,
                KEY_WRITE,
                &mut h_usf_clean,
            ) == err::ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(h_usf_clean, to_wide_z("Recent").as_ptr());
                let _ = RegCloseKey(h_usf_clean);
            }
        }
    }
}
