//! Verified `windows.storage.dll` known-folder CSIDL conversion exports:
//! `SHKnownFolderFromCSIDL` and `SHKnownFolderToCSIDL`.
//!
//! ABI and mapping table verified against:
//! - Windows SDK `shobjidl.h` (`IKnownFolderManager::FolderIdFromCsidl`,
//!   `IKnownFolderManager::FolderIdToCsidl`), `shlobj.h` (`CSIDL_*`), and
//!   `knownfolders.h` (`FOLDERID_*`)
//! - Wine 12.0-rc2 `dlls/shell32/shellpath.c` (`CSIDL_Data`, `csidl_from_id`)
//!   and `dlls/windows.storage/windows.storage.spec` (LGPL-2.1-or-later)
//! - Geoff Chappell `SHELL32` 6.0+ ordinals `#832` / `#833`

use crate::com::{guid, read_guid, write_guid, Guid};
use crate::misc::shell32;
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

const CSIDL_FLAG_ALLOWED_MASK: i32 = 0xf800; // CREATE | DONT_VERIFY | DONT_UNEXPAND | NO_ALIAS | PER_USER_INIT
const CSIDL_BASE_MASK: i32 = 0x00ff;

// Ordered by ascending CSIDL so reverse lookup (`SHKnownFolderToCSIDL`) returns
// the canonical primary CSIDL when two CSIDLs share a `FOLDERID` (e.g.
// `CSIDL_DESKTOP` 0x00 before `CSIDL_DESKTOPDIRECTORY` 0x10, and
// `CSIDL_FAVORITES` 0x06 before `CSIDL_COMMON_FAVORITES` 0x1f), matching
// Wine's `csidl_from_id` and Windows `IKnownFolderManager::FolderIdToCsidl`.
const CSIDL_TO_FOLDERID: &[(i32, Guid)] = &[
    (0x00, guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641")), // CSIDL_DESKTOP -> FOLDERID_Desktop
    (0x01, guid("4d9f7874-4e0c-4904-967b-40b0d20c3e4b")), // CSIDL_INTERNET -> FOLDERID_InternetFolder
    (0x02, guid("a77f5d77-2e2b-44c3-a6a2-aba601054a51")), // CSIDL_PROGRAMS -> FOLDERID_Programs
    (0x03, guid("82a74aeb-aeb4-465c-a014-d097ee346d63")), // CSIDL_CONTROLS -> FOLDERID_ControlPanelFolder
    (0x04, guid("76fc4e2d-d6ad-4519-a663-37bd56068185")), // CSIDL_PRINTERS -> FOLDERID_PrintersFolder
    (0x05, guid("fdd39ad0-238f-46af-adb4-6c85480369c7")), // CSIDL_PERSONAL -> FOLDERID_Documents
    (0x06, guid("1777f761-68ad-4d8a-87bd-30b759fa33dd")), // CSIDL_FAVORITES -> FOLDERID_Favorites
    (0x07, guid("b97d20bb-f46a-4c97-ba10-5e3608430854")), // CSIDL_STARTUP -> FOLDERID_Startup
    (0x08, guid("ae50c081-ebd2-438a-8655-8a092e34987a")), // CSIDL_RECENT -> FOLDERID_Recent
    (0x09, guid("8983036c-27c0-404b-8f08-102d10dcfd74")), // CSIDL_SENDTO -> FOLDERID_SendTo
    (0x0a, guid("b7534046-3ecb-4c18-be4e-64cd4cb7d6ac")), // CSIDL_BITBUCKET -> FOLDERID_RecycleBinFolder
    (0x0b, guid("625b53c3-ab48-4ec1-ba1f-a1ef4146fc19")), // CSIDL_STARTMENU -> FOLDERID_StartMenu
    (0x0d, guid("4bd8d571-6d19-48d3-be97-422220080e43")), // CSIDL_MYMUSIC -> FOLDERID_Music
    (0x0e, guid("18989b1d-99b5-455b-841c-ab7c74e4ddfc")), // CSIDL_MYVIDEO -> FOLDERID_Videos
    (0x10, guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641")), // CSIDL_DESKTOPDIRECTORY -> FOLDERID_Desktop
    (0x11, guid("0ac0837c-bbf8-452a-850d-79d08e667ca7")), // CSIDL_DRIVES -> FOLDERID_ComputerFolder
    (0x12, guid("d20beec4-5ca8-4905-ae3b-bf251ea09b53")), // CSIDL_NETWORK -> FOLDERID_NetworkFolder
    (0x13, guid("c5abbf53-e17f-4121-8900-86626fc2c973")), // CSIDL_NETHOOD -> FOLDERID_NetHood
    (0x14, guid("fd228cb7-ae11-4ae3-864c-16f3910ab8fe")), // CSIDL_FONTS -> FOLDERID_Fonts
    (0x15, guid("a63293e8-664e-48db-a079-df759e0509f7")), // CSIDL_TEMPLATES -> FOLDERID_Templates
    (0x16, guid("a4115719-d62e-491d-aa7c-e74b8be3b067")), // CSIDL_COMMON_STARTMENU -> FOLDERID_CommonStartMenu
    (0x17, guid("0139d44e-6afe-49f2-8690-3dafcae6ffb8")), // CSIDL_COMMON_PROGRAMS -> FOLDERID_CommonPrograms
    (0x18, guid("82a5ea35-d9cd-47c5-9629-e15d2f714e6e")), // CSIDL_COMMON_STARTUP -> FOLDERID_CommonStartup
    (0x19, guid("c4aa340d-f20f-4863-afef-f87ef2e6ba25")), // CSIDL_COMMON_DESKTOPDIRECTORY -> FOLDERID_PublicDesktop
    (0x1a, guid("3eb685db-65f9-4cf6-a03a-e3ef65729f3d")), // CSIDL_APPDATA -> FOLDERID_RoamingAppData
    (0x1b, guid("9274bd8d-cfd1-41c3-b35e-b13f55a758f4")), // CSIDL_PRINTHOOD -> FOLDERID_PrintHood
    (0x1c, guid("f1b32785-6fba-4fcf-9d55-7b8e7f157091")), // CSIDL_LOCAL_APPDATA -> FOLDERID_LocalAppData
    (0x1f, guid("1777f761-68ad-4d8a-87bd-30b759fa33dd")), // CSIDL_COMMON_FAVORITES -> FOLDERID_Favorites
    (0x20, guid("352481e8-33be-4251-ba85-6007caedcf9d")), // CSIDL_INTERNET_CACHE -> FOLDERID_InternetCache
    (0x21, guid("2b0f765d-c0e9-4171-908e-08a611b84ff6")), // CSIDL_COOKIES -> FOLDERID_Cookies
    (0x22, guid("d9dc8a3b-b784-432e-a781-5a1130a75963")), // CSIDL_HISTORY -> FOLDERID_History
    (0x23, guid("62ab5d82-fdc1-4dc3-a9dd-070d1d495d97")), // CSIDL_COMMON_APPDATA -> FOLDERID_ProgramData
    (0x24, guid("f38bf404-1d43-42f2-9305-67de0b28fc23")), // CSIDL_WINDOWS -> FOLDERID_Windows
    (0x25, guid("1ac14e77-02e7-4e5d-b744-2eb1ae5198b7")), // CSIDL_SYSTEM -> FOLDERID_System
    (0x26, guid("905e63b6-c1bf-494e-b29c-65b732d3d21a")), // CSIDL_PROGRAM_FILES -> FOLDERID_ProgramFiles
    (0x27, guid("33e28130-4e1e-4676-835a-98395c3bc3bb")), // CSIDL_MYPICTURES -> FOLDERID_Pictures
    (0x28, guid("5e6c858f-0e22-4760-9afe-ea3317b67173")), // CSIDL_PROFILE -> FOLDERID_Profile
    (0x29, guid("d65231b0-b2f1-4857-a4ce-a8e7c6ea7d27")), // CSIDL_SYSTEMX86 -> FOLDERID_SystemX86
    (0x2a, guid("7c5a40ef-a0fb-4bfc-874a-c0f2e0b9fa8e")), // CSIDL_PROGRAM_FILESX86 -> FOLDERID_ProgramFilesX86
    (0x2b, guid("f7f1ed05-9f6d-47a2-aaae-29d317c6f066")), // CSIDL_PROGRAM_FILES_COMMON -> FOLDERID_ProgramFilesCommon
    (0x2c, guid("de974d24-d9c6-4d3e-bf91-f4455120b917")), // CSIDL_PROGRAM_FILES_COMMONX86 -> FOLDERID_ProgramFilesCommonX86
    (0x2d, guid("b94237e7-57ac-4347-9151-b08c6c32d1f7")), // CSIDL_COMMON_TEMPLATES -> FOLDERID_CommonTemplates
    (0x2e, guid("ed4824af-dce4-45a8-81e2-fc7965083634")), // CSIDL_COMMON_DOCUMENTS -> FOLDERID_PublicDocuments
    (0x2f, guid("d0384e7d-bac3-4797-8f14-cba229b392b5")), // CSIDL_COMMON_ADMINTOOLS -> FOLDERID_CommonAdminTools
    (0x30, guid("724ef170-a42d-4fef-9f26-b60e846fba4f")), // CSIDL_ADMINTOOLS -> FOLDERID_AdminTools
    (0x31, guid("6f0cd92b-2e97-45d1-88ff-b0d186b8dedd")), // CSIDL_CONNECTIONS -> FOLDERID_ConnectionsFolder
    (0x35, guid("3214fab5-9757-4298-bb61-92a9deaa44ff")), // CSIDL_COMMON_MUSIC -> FOLDERID_PublicMusic
    (0x36, guid("b6ebfb86-6907-413c-9af7-4fc2abf07cc5")), // CSIDL_COMMON_PICTURES -> FOLDERID_PublicPictures
    (0x37, guid("2400183a-6185-49fb-a2d8-4a392a602ba3")), // CSIDL_COMMON_VIDEO -> FOLDERID_PublicVideos
    (0x38, guid("8ad10c31-2adb-4296-a8f7-e4701232c972")), // CSIDL_RESOURCES -> FOLDERID_ResourceDir
    (0x39, guid("2a00375e-224c-49de-b8d1-440df7ef3ddc")), // CSIDL_RESOURCES_LOCALIZED -> FOLDERID_LocalizedResourcesDir
    (0x3a, guid("c1bae2d0-10df-4334-bedd-7aa20b227a9d")), // CSIDL_COMMON_OEM_LINKS -> FOLDERID_CommonOEMLinks
    (0x3b, guid("9e52ab10-f80d-49df-acb8-4330f5687855")), // CSIDL_CDBURN_AREA -> FOLDERID_CDBurning
];

pub unsafe extern "win64" fn SHKnownFolderFromCSIDL(csidl: i32, pfid: *mut Guid) -> HRESULT {
    if pfid.is_null() || !shell32::accessible(pfid, 1, true) {
        return E_POINTER;
    }
    write_guid(pfid, Guid::ZERO);
    if csidl < 0 || (csidl & !(CSIDL_FLAG_ALLOWED_MASK | CSIDL_BASE_MASK)) != 0 {
        return E_INVALIDARG;
    }
    let base = csidl & CSIDL_BASE_MASK;
    match CSIDL_TO_FOLDERID.iter().find(|&&(id, _)| id == base) {
        Some(&(_, folder_id)) => {
            write_guid(pfid, folder_id);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn SHKnownFolderToCSIDL(rfid: *const Guid, pcsidl: *mut i32) -> HRESULT {
    if pcsidl.is_null() || !shell32::accessible(pcsidl, 1, true) {
        return E_POINTER;
    }
    pcsidl.write_unaligned(-1);
    if rfid.is_null() || !shell32::accessible(rfid, 1, false) {
        return E_INVALIDARG;
    }
    let Some(folder_id) = read_guid(rfid) else {
        return E_INVALIDARG;
    };
    if folder_id == Guid::ZERO {
        return E_INVALIDARG;
    }
    match CSIDL_TO_FOLDERID.iter().find(|&&(_, id)| id == folder_id) {
        Some(&(csidl, _)) => {
            pcsidl.write_unaligned(csidl);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    #[test]
    fn known_folder_csidl_roundtrips_and_unaligned_paths() {
        unsafe {
            // Roundtrip CSIDL_WINDOWS <-> FOLDERID_Windows with unaligned buffers.
            let mut fid_raw = [0x5au8; 18];
            let unaligned_fid = fid_raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(SHKnownFolderFromCSIDL(0x24, unaligned_fid), S_OK);
            assert_eq!((fid_raw[0], fid_raw[17]), (0x5a, 0x5a));
            let expected_win = guid("f38bf404-1d43-42f2-9305-67de0b28fc23");
            assert_eq!(unaligned_fid.read_unaligned(), expected_win);

            let mut csidl_raw = [0xa5u8; 6];
            let unaligned_csidl = csidl_raw.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(SHKnownFolderToCSIDL(unaligned_fid, unaligned_csidl), S_OK);
            assert_eq!((csidl_raw[0], csidl_raw[5]), (0xa5, 0xa5));
            assert_eq!(unaligned_csidl.read_unaligned(), 0x24);

            // CSIDL flag bits (CSIDL_FLAG_CREATE | CSIDL_PERSONAL) map to FOLDERID_Documents.
            let mut docs_fid = Guid::ZERO;
            assert_eq!(SHKnownFolderFromCSIDL(0x8005, &mut docs_fid), S_OK);
            assert_eq!(docs_fid, guid("fdd39ad0-238f-46af-adb4-6c85480369c7"));

            // Alias pair: CSIDL_DESKTOPDIRECTORY (0x10) maps to FOLDERID_Desktop,
            // and reverse lookup returns primary CSIDL_DESKTOP (0x00).
            let mut desk_fid = Guid::ZERO;
            assert_eq!(SHKnownFolderFromCSIDL(0x10, &mut desk_fid), S_OK);
            assert_eq!(desk_fid, guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641"));
            let mut desk_csidl = -1;
            assert_eq!(SHKnownFolderToCSIDL(&desk_fid, &mut desk_csidl), S_OK);
            assert_eq!(desk_csidl, 0x00);

            // Negative checks: null pointers, unknown CSIDL, high invalid bits, CSIDL-less FOLDERID_Downloads.
            assert_eq!(SHKnownFolderFromCSIDL(0x24, null_mut()), E_POINTER);
            assert_eq!(SHKnownFolderToCSIDL(&expected_win, null_mut()), E_POINTER);
            let mut out_csidl = 99;
            assert_eq!(SHKnownFolderToCSIDL(null(), &mut out_csidl), E_INVALIDARG);
            assert_eq!(out_csidl, -1);

            let downloads = guid("374de290-123f-4565-9164-39c4925e467b");
            out_csidl = 99;
            assert_eq!(SHKnownFolderToCSIDL(&downloads, &mut out_csidl), E_INVALIDARG);
            assert_eq!(out_csidl, -1);

            let mut zero_fid = expected_win;
            assert_eq!(SHKnownFolderFromCSIDL(0x00ff, &mut zero_fid), E_INVALIDARG);
            assert_eq!(zero_fid, Guid::ZERO);
            assert_eq!(SHKnownFolderFromCSIDL(-1, &mut zero_fid), E_INVALIDARG);
            assert_eq!(SHKnownFolderFromCSIDL(0x0100 | 0x24, &mut zero_fid), E_INVALIDARG);
        }
    }

    #[test]
    fn storage_sh_forwards_resolve_and_execute_directory_creation() {
        for sym in [
            "SHKnownFolderFromCSIDL",
            "SHKnownFolderToCSIDL",
            "STORAGE_SHAddToRecentDocs",
            "STORAGE_SHCreateDirectory",
            "STORAGE_SHCreateDirectoryExA",
            "STORAGE_SHCreateShellItemArray",
            "STORAGE_SHCreateShellItemArrayFromDataObject",
            "STORAGE_SHCreateShellItemArrayFromIDLists",
            "STORAGE_SHCreateShellItemArrayFromShellItem",
            "STORAGE_SHFileOperationA",
            "STORAGE_SHFreeNameMappings",
            "STORAGE_SHOpenFolderAndSelectItems",
            "STORAGE_SHPathPrepareForWriteA",
            "STORAGE_SHPathPrepareForWriteW",
        ] {
            assert!(
                crate::lookup("windows_storage.dll", sym).is_some(),
                "missing windows_storage.dll!{sym}"
            );
        }

        // Exercise STORAGE_SHCreateDirectory via table lookup on a unique temporary VFS path.
        let fn_ptr = crate::lookup("windows_storage.dll", "STORAGE_SHCreateDirectory").unwrap();
        let create_dir: unsafe extern "win64" fn(crate::types::HWND, crate::types::LPCWSTR) -> i32 =
            unsafe { std::mem::transmute(fn_ptr) };
        let win_path = format!(
            r"C:\windows\temp\ws_storage_sh_dir_{}",
            std::process::id()
        );
        if let Some(host) = crate::path::to_host(&win_path) {
            let _ = std::fs::remove_dir_all(&host);
            let wide = to_wide_z(&win_path);
            assert_eq!(unsafe { create_dir(null_mut(), wide.as_ptr()) }, 0);
            assert!(host.is_dir());
            assert_eq!(
                unsafe { create_dir(null_mut(), wide.as_ptr()) },
                crate::types::err::ERROR_ALREADY_EXISTS as i32
            );
            let _ = std::fs::remove_dir_all(&host);
        }
    }
}
