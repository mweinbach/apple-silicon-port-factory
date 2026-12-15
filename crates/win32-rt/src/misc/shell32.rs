//! shell32.dll: known folders, CommandLineToArgvW, `SHFileOperationA/W`,
//! `SHGetFileInfoA/W`, path utilities. `ShellExecute*` safely refuses host
//! process launching.
//!
//! Portions adapted from Wine 12.0-rc2 (LGPL-2.1-or-later):
//! dlls/shell32/{pidl,shellpath,shellitem,shellole,shellord,shlfolder}.c,
//! dlls/shcore/main.c and dlls/kernelbase/path.c.
//! Copyright 1997 Marcus Meissner, 1998–2002 Juergen Schmied, 2004 Juan Lang,
//! 2008 Vincent Povirk for CodeWeavers, 2002 Jon Griffiths, 2016 Sebastian Lackner,
//! 2018 Nikolay Sivov and Zhiyi Zhang, 2021–2023 Zebediah Figura and Wine contributors.

use crate::kernel32::file::{FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY};
use crate::strings::{from_wide, write_wide_trunc};
use crate::types::*;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
mod retail;
mod ico98;
mod shlink124;
mod exec140;
pub(super) use exec140::validate_guest_exe_candidate;
pub use exec140::{RealShellExecuteA, RealShellExecuteExA, RealShellExecuteExW, RealShellExecuteW};
// @exports RealShellExecuteA RealShellExecuteExA RealShellExecuteExW RealShellExecuteW
pub(super) use shlink124::is_class as is_shell_link_class;
pub use shlink124::{ILGetPseudoNameW, Link_AddExtraDataSection, Link_ReadExtraDataSection, Link_RemoveExtraDataSection};
// @exports ILGetPseudoNameW Link_AddExtraDataSection Link_ReadExtraDataSection Link_RemoveExtraDataSection
pub use ico98::*;
// @exports ExtractIconResInfoA ExtractIconResInfoW InternalExtractIconListA InternalExtractIconListW SHGetFileIcon
mod she98;
pub use she98::*;
// @exports RealDriveTypeFlags SheConvertPathW SheFullPathA SheFullPathW SheGetCurDrive
// @exports SheGetDirExW SheGetPathOffsetW SheShortenPathA SheShortenPathW
pub use retail::*;
// @exports DragQueryFileAorW DragQueryInfo SheSetCurDrive Printers_AddPrinterPropPages
// @exports PrintersGetCommand_RunDLL PrintersGetCommand_RunDLLA PrintersGetCommand_RunDLLW

// SHELL32.704 accepts the exact braced GUID grammar. CLSIDFromString
// would also consult the class registry for non-GUID input.
unsafe extern "win64" fn guid_from_string_w(src: LPCWSTR, out: *mut GUID) -> BOOL {
    let mut text = std::mem::MaybeUninit::uninit();
    crate::ntdll::RtlInitUnicodeString(text.as_mut_ptr(), src);
    (crate::ntdll::RtlGUIDFromString(text.as_ptr(), out) == 0) as BOOL
}

// These names resolve to the same implementations as the corresponding Wine
// shell32.spec forwarders. The known-folder helpers already live in windows_storage.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#5", ptr: crate::Ptr(notify::SHChangeNotifyUpdateEntryList as *const ()) },
    crate::Export { name: "#15", ptr: crate::Ptr(wine_com::ILGetDisplayName as *const ()) },
    crate::Export { name: "#58", ptr: crate::Ptr(wine_paths::ParseField as *const ()) },
    crate::Export { name: "#60", ptr: crate::Ptr(wine_prompts::ExitWindowsDialog as *const ()) },
    crate::Export { name: "#61", ptr: crate::Ptr(wine_prompts::RunFileDlgAW as *const ()) },
    crate::Export { name: "#65", ptr: crate::Ptr(wine_legacy::InvalidateDriveType as *const ()) },
    crate::Export { name: "#69", ptr: crate::Ptr(retail::SHGetNetResource as *const ()) },
    crate::Export { name: "#70", ptr: crate::Ptr(wine_com::SHCreateDefClassObject as *const ()) },
    crate::Export { name: "#78", ptr: crate::Ptr(ole_text::copy_n as *const ()) },
    crate::Export { name: "#79", ptr: crate::Ptr(ole_text::copy_n as *const ()) },
    crate::Export { name: "#86", ptr: crate::Ptr(wine_com::SHRegisterDragDrop as *const ()) },
    crate::Export { name: "#87", ptr: crate::Ptr(wine_com::SHRevokeDragDrop as *const ()) },
    crate::Export { name: "#93", ptr: crate::Ptr(Win32CreateDirectory as *const ()) },
    crate::Export { name: "#94", ptr: crate::Ptr(wine_paths::Win32RemoveDirectory as *const ()) },
    crate::Export { name: "#95", ptr: crate::Ptr(wine_legacy::SHLogILFromFSIL as *const ()) },
    crate::Export { name: "#96", ptr: crate::Ptr(ole_text::strret as *const ()) },
    crate::Export { name: "#97", ptr: crate::Ptr(wine_open::SHWaitForFileToOpen as *const ()) },
    crate::Export { name: "#99", ptr: crate::Ptr(wine_windows::SetAppStartingCursor as *const ()) },
    crate::Export { name: "#104", ptr: crate::Ptr(filemenu::FileMenu_DeleteAllItems as *const ()) },
    crate::Export { name: "#105", ptr: crate::Ptr(filemenu::FileMenu_DrawItem as *const ()) },
    crate::Export { name: "#106", ptr: crate::Ptr(filemenu::FileMenu_FindSubMenuByPidl as *const ()) },
    crate::Export { name: "#107", ptr: crate::Ptr(filemenu::FileMenu_GetLastSelectedItemPidls as *const ()) },
    crate::Export { name: "#108", ptr: crate::Ptr(filemenu::FileMenu_HandleMenuChar as *const ()) },
    crate::Export { name: "#109", ptr: crate::Ptr(filemenu::FileMenu_InitMenuPopup as *const ()) },
    crate::Export { name: "#110", ptr: crate::Ptr(filemenu::FileMenu_InsertUsingPidl as *const ()) },
    crate::Export { name: "#111", ptr: crate::Ptr(filemenu::FileMenu_Invalidate as *const ()) },
    crate::Export { name: "#112", ptr: crate::Ptr(filemenu::FileMenu_MeasureItem as *const ()) },
    crate::Export { name: "#113", ptr: crate::Ptr(filemenu::FileMenu_ReplaceUsingPidl as *const ()) },
    crate::Export { name: "#114", ptr: crate::Ptr(filemenu::FileMenu_Create as *const ()) },
    crate::Export { name: "#115", ptr: crate::Ptr(filemenu::FileMenu_AppendItemAW as *const ()) },
    crate::Export { name: "#116", ptr: crate::Ptr(filemenu::FileMenu_TrackPopupMenuEx as *const ()) },
    crate::Export { name: "#117", ptr: crate::Ptr(filemenu::FileMenu_DeleteItemByCmd as *const ()) },
    crate::Export { name: "#118", ptr: crate::Ptr(filemenu::FileMenu_Destroy as *const ()) },
    crate::Export { name: "#120", ptr: crate::Ptr(filemenu::FileMenu_AbortInitMenu as *const ()) },
    crate::Export { name: "#121", ptr: crate::Ptr(super::ole32::OleFlushClipboard as *const ()) },
    crate::Export { name: "#122", ptr: crate::Ptr(wine_execution::RunDLL_CallEntry16 as *const ()) },
    crate::Export { name: "#123", ptr: crate::Ptr(super::ole32::CoFreeUnusedLibraries as *const ()) },
    crate::Export { name: "#124", ptr: crate::Ptr(filemenu::FileMenu_AppendFilesForPidl as *const ()) },
    crate::Export { name: "#125", ptr: crate::Ptr(filemenu::FileMenu_AddFilesForPidl as *const ()) },
    crate::Export { name: "#126", ptr: crate::Ptr(wine_windows::SHOutOfMemoryMessageBox as *const ()) },
    crate::Export { name: "#127", ptr: crate::Ptr(wine_execution::SHWinHelp as *const ()) },
    crate::Export { name: "#128", ptr: crate::Ptr(DllGetClassObject as *const ()) },
    crate::Export { name: "#130", ptr: crate::Ptr(wine_icons::DAD_DragEnter as *const ()) },
    crate::Export { name: "#140", ptr: crate::Ptr(filemenu::FileMenu_DeleteItemByIndex as *const ()) },
    crate::Export { name: "#141", ptr: crate::Ptr(filemenu::FileMenu_DeleteItemByFirstID as *const ()) },
    crate::Export { name: "#142", ptr: crate::Ptr(filemenu::FileMenu_DeleteSeparator as *const ()) },
    crate::Export { name: "#143", ptr: crate::Ptr(filemenu::FileMenu_EnableItemByCmd as *const ()) },
    crate::Export { name: "#144", ptr: crate::Ptr(filemenu::FileMenu_GetItemExtent as *const ()) },
    crate::Export { name: "#146", ptr: crate::Ptr(wine_execution::RLBuildListOfPaths as *const ()) },
    crate::Export { name: "#148", ptr: crate::Ptr(wine_icons::SHMapIDListToImageListIndexAsync as *const ()) },
    crate::Export { name: "#151", ptr: crate::Ptr(wine_legacy::SHLoadOLE as *const ()) },
    crate::Export { name: "#161", ptr: crate::Ptr(wine_execution::SHRunControlPanel as *const ()) },
    crate::Export { name: "#163", ptr: crate::Ptr(ole_text::copy as *const ()) },
    crate::Export { name: "#166", ptr: crate::Ptr(wine_execution::CallCPLEntry16 as *const ()) },
    crate::Export { name: "#172", ptr: crate::Ptr(wine_link::SHCreateLinks as *const ()) },
    crate::Export { name: "#181", ptr: crate::Ptr(wine_legacy::RegisterShellHook as *const ()) },
    crate::Export { name: "#184", ptr: crate::Ptr(wine_legacy::ArrangeWindows as *const ()) },
    crate::Export { name: "#186", ptr: crate::Ptr(wine_com::ILGetDisplayNameEx as *const ()) },
    crate::Export { name: "#188", ptr: crate::Ptr(wine_dde::ShellDDEInit as *const ()) },
    crate::Export { name: "#194", ptr: crate::Ptr(wine_propsheet::SHCreatePropSheetExtArrayEx as *const ()) },
    crate::Export { name: "#198", ptr: crate::Ptr(wine_legacy::SHAbortInvokeCommand as *const ()) },
    crate::Export { name: "#215", ptr: crate::Ptr(wine_windows::SHStartNetConnectionDialog as *const ()) },
    crate::Export { name: "#243", ptr: crate::Ptr(wine_legacy::shell32_243 as *const ()) },
    crate::Export { name: "#244", ptr: crate::Ptr(wine_settings::SHInitRestricted as *const ()) },
    crate::Export { name: "#258", ptr: crate::Ptr(wine_windows::LinkWindow_RegisterClass as *const ()) },
    crate::Export { name: "#259", ptr: crate::Ptr(wine_windows::LinkWindow_UnregisterClass as *const ()) },
    crate::Export { name: "#520", ptr: crate::Ptr(super::shlwapi::SHAllocShared as *const ()) },
    crate::Export { name: "#521", ptr: crate::Ptr(super::shlwapi::SHLockShared as *const ()) },
    crate::Export { name: "#522", ptr: crate::Ptr(super::shlwapi::SHUnlockShared as *const ()) },
    crate::Export { name: "#523", ptr: crate::Ptr(super::shlwapi::SHFreeShared as *const ()) },
    crate::Export { name: "#640", ptr: crate::Ptr(notify::nt_register as *const ()) },
    crate::Export { name: "#641", ptr: crate::Ptr(SHChangeNotifyDeregister as *const ()) },
    crate::Export { name: "#651", ptr: crate::Ptr(ReadCabinetState as *const ()) },
    crate::Export { name: "#652", ptr: crate::Ptr(wine_settings::WriteCabinetState as *const ()) },
    crate::Export { name: "#653", ptr: crate::Ptr(PathProcessCommand as *const ()) },
    crate::Export { name: "#660", ptr: crate::Ptr(wine_icons::FileIconInit as *const ()) },
    crate::Export { name: "#704", ptr: crate::Ptr(guid_from_string_w as *const ()) },
    crate::Export { name: "#714", ptr: crate::Ptr(wine_legacy::PathIsTemporaryW as *const ()) },
    crate::Export { name: "#730", ptr: crate::Ptr(wine_prompts::RestartDialogEx as *const ()) },
    crate::Export { name: "ShellMessageBoxA", ptr: crate::Ptr(super::shlwapi::ShellMessageBoxA as *const ()) },
    crate::Export { name: "ShellMessageBoxW", ptr: crate::Ptr(super::shlwapi::ShellMessageBoxW as *const ()) },
    crate::Export { name: "Shell_GetCachedImageIndex", ptr: crate::Ptr(Shell_GetCachedImageIndexW as *const ()) },
    // Direct Wine 12.0-rc2 shell32.spec forwards to the corresponding native exports.
    crate::Export { name: "ExtractIconEx", ptr: crate::Ptr(ExtractIconExA as *const ()) },
    crate::Export { name: "SHExtractIconsW", ptr: crate::Ptr(crate::user32::cursor::PrivateExtractIconsW as *const ()) },
    crate::Export { name: "OpenRegStream", ptr: crate::Ptr(super::shcore::SHOpenRegStreamA as *const ()) },
    crate::Export { name: "StrChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrA as *const ()) },
    crate::Export { name: "StrChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIA as *const ()) },
    crate::Export { name: "StrChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIW as *const ()) },
    crate::Export { name: "StrChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrW as *const ()) },
    crate::Export { name: "StrCmpNA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNA as *const ()) },
    crate::Export { name: "StrCmpNIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIA as *const ()) },
    crate::Export { name: "StrCmpNIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIW as *const ()) },
    crate::Export { name: "StrCmpNW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNW as *const ()) },
    crate::Export { name: "StrCpyNA", ptr: crate::Ptr(crate::kernel32::string::lstrcpynA as *const ()) },
    crate::Export { name: "StrCpyNW", ptr: crate::Ptr(crate::misc::shlwapi::StrCpyNW as *const ()) },
    crate::Export { name: "StrNCmpA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNA as *const ()) },
    crate::Export { name: "StrNCmpIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIA as *const ()) },
    crate::Export { name: "StrNCmpIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIW as *const ()) },
    crate::Export { name: "StrNCmpW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNW as *const ()) },
    crate::Export { name: "StrNCpyA", ptr: crate::Ptr(crate::kernel32::string::lstrcpynA as *const ()) },
    crate::Export { name: "StrNCpyW", ptr: crate::Ptr(crate::misc::shlwapi::StrCpyNW as *const ()) },
    crate::Export { name: "StrRChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrA as *const ()) },
    crate::Export { name: "StrRChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIA as *const ()) },
    crate::Export { name: "StrRChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIW as *const ()) },
    crate::Export { name: "StrRChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrW as *const ()) },
    crate::Export { name: "StrRStrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIA as *const ()) },
    crate::Export { name: "StrRStrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIW as *const ()) },
    crate::Export { name: "StrStrA", ptr: crate::Ptr(crate::misc::shlwapi::StrStrA as *const ()) },
    crate::Export { name: "StrStrW", ptr: crate::Ptr(crate::misc::shlwapi::StrStrW as *const ()) },
    crate::Export { name: "PathSetDlgItemPath", ptr: crate::Ptr(super::shlwapi::PathSetDlgItemPathW as *const ()) },
    crate::Export { name: "PathFindOnPath", ptr: crate::Ptr(super::shlwapi::PathFindOnPathW as *const ()) },
    crate::Export { name: "ILGlobalClone", ptr: crate::Ptr(ILClone as *const ()) },
    crate::Export { name: "ILGlobalFree", ptr: crate::Ptr(ILFree as *const ()) },
    crate::Export { name: "IsLFNDrive", ptr: crate::Ptr(IsLFNDriveW as *const ()) },
    crate::Export { name: "PathAddBackslash", ptr: crate::Ptr(PathAddBackslashW as *const ()) },
    crate::Export { name: "PathAppend", ptr: crate::Ptr(PathAppendW as *const ()) },
    crate::Export { name: "PathBuildRoot", ptr: crate::Ptr(super::shlwapi::PathBuildRootW as *const ()) },
    crate::Export { name: "PathCleanupSpec", ptr: crate::Ptr(super::windows_storage::PathCleanupSpec as *const ()) },
    crate::Export { name: "PathCombine", ptr: crate::Ptr(PathCombineW as *const ()) },
    crate::Export { name: "PathFileExists", ptr: crate::Ptr(PathFileExistsW as *const ()) },
    crate::Export { name: "PathFindExtension", ptr: crate::Ptr(PathFindExtensionW as *const ()) },
    crate::Export { name: "PathFindFileName", ptr: crate::Ptr(PathFindFileNameW as *const ()) },
    crate::Export { name: "PathGetArgs", ptr: crate::Ptr(super::shlwapi::PathGetArgsW as *const ()) },
    crate::Export { name: "PathGetDriveNumber", ptr: crate::Ptr(super::shlwapi::PathGetDriveNumberW as *const ()) },
    crate::Export { name: "PathIsDirectory", ptr: crate::Ptr(PathIsDirectoryW as *const ()) },
    crate::Export { name: "PathIsRelative", ptr: crate::Ptr(PathIsRelativeW as *const ()) },
    crate::Export { name: "PathIsRoot", ptr: crate::Ptr(PathIsRootW as *const ()) },
    crate::Export { name: "PathIsSameRoot", ptr: crate::Ptr(super::shlwapi::PathIsSameRootW as *const ()) },
    crate::Export { name: "PathIsUNC", ptr: crate::Ptr(PathIsUNCW as *const ()) },
    crate::Export { name: "PathMakeUniqueName", ptr: crate::Ptr(super::windows_storage::PathMakeUniqueName as *const ()) },
    crate::Export { name: "PathMatchSpec", ptr: crate::Ptr(PathMatchSpecW as *const ()) },
    crate::Export { name: "PathParseIconLocation", ptr: crate::Ptr(super::shlwapi::PathParseIconLocationW as *const ()) },
    crate::Export { name: "PathQuoteSpaces", ptr: crate::Ptr(super::shlwapi::PathQuoteSpacesW as *const ()) },
    crate::Export { name: "PathRemoveArgs", ptr: crate::Ptr(super::shlwapi::PathRemoveArgsW as *const ()) },
    crate::Export { name: "PathRemoveBlanks", ptr: crate::Ptr(super::shlwapi::PathRemoveBlanksW as *const ()) },
    crate::Export { name: "PathRemoveExtension", ptr: crate::Ptr(PathRemoveExtensionW as *const ()) },
    crate::Export { name: "PathRemoveFileSpec", ptr: crate::Ptr(PathRemoveFileSpecW as *const ()) },
    crate::Export { name: "PathStripPath", ptr: crate::Ptr(PathStripPathW as *const ()) },
    crate::Export { name: "PathStripToRoot", ptr: crate::Ptr(PathStripToRootW as *const ()) },
    crate::Export { name: "PathUnquoteSpaces", ptr: crate::Ptr(super::shlwapi::PathUnquoteSpacesW as *const ()) },
    crate::Export { name: "PathYetAnotherMakeUniqueName", ptr: crate::Ptr(super::windows_storage::PathYetAnotherMakeUniqueName as *const ()) },
    crate::Export { name: "SHCLSIDFromString", ptr: crate::Ptr(super::windows_storage::SHCLSIDFromString as *const ()) },
    crate::Export { name: "SHGetInstanceExplorer", ptr: crate::Ptr(super::shcore::GetProcessReference as *const ()) },
    crate::Export { name: "SHGetSpecialFolderPath", ptr: crate::Ptr(SHGetSpecialFolderPathW as *const ()) },
    crate::Export { name: "SHRegCloseKey", ptr: crate::Ptr(crate::advapi32::RegCloseKey as *const ()) },
    crate::Export { name: "SHRegOpenKeyA", ptr: crate::Ptr(crate::advapi32::RegOpenKeyA as *const ()) },
    crate::Export { name: "SHRegOpenKeyW", ptr: crate::Ptr(crate::advapi32::RegOpenKeyW as *const ()) },
    crate::Export { name: "SHRegQueryValueA", ptr: crate::Ptr(crate::advapi32::RegQueryValueA as *const ()) },
    crate::Export { name: "SHRegQueryValueExA", ptr: crate::Ptr(crate::advapi32::RegQueryValueExA as *const ()) },
    crate::Export { name: "SHRegQueryValueExW", ptr: crate::Ptr(crate::advapi32::RegQueryValueExW as *const ()) },
    crate::Export { name: "SHRegQueryValueW", ptr: crate::Ptr(crate::advapi32::RegQueryValueW as *const ()) },
    crate::Export { name: "SHSetInstanceExplorer", ptr: crate::Ptr(super::shcore::SetProcessReference as *const ()) },
    crate::Export { name: "DragQueryFile", ptr: crate::Ptr(DragQueryFileA as *const ()) },
    crate::Export { name: "DoEnvironmentSubst", ptr: crate::Ptr(DoEnvironmentSubstW as *const ()) },
    crate::Export { name: "SHFileOperation", ptr: crate::Ptr(SHFileOperationA as *const ()) },
    crate::Export { name: "SHGetFileInfo", ptr: crate::Ptr(SHGetFileInfoA as *const ()) },
    crate::Export { name: "SHGetNewLinkInfo", ptr: crate::Ptr(SHGetNewLinkInfoA as *const ()) },
    crate::Export { name: "SHGetDiskFreeSpaceA", ptr: crate::Ptr(SHGetDiskFreeSpaceExA as *const ()) },
    crate::Export { name: "SHGetFolderPathEx", ptr: crate::Ptr(super::windows_storage::SHGetFolderPathEx as *const ()) },
    crate::Export { name: "SHGetSpecialFolderLocation", ptr: crate::Ptr(super::windows_storage::SHGetSpecialFolderLocation as *const ()) },
    crate::Export { name: "ShellExecuteEx", ptr: crate::Ptr(ShellExecuteExA as *const ()) },
    crate::Export { name: "SHBrowseForFolder", ptr: crate::Ptr(SHBrowseForFolderA as *const ()) },
    crate::Export { name: "Control_FillCache_RunDLL", ptr: crate::Ptr(wine_execution::Control_FillCache_RunDLLA as *const ()) },
    crate::Export { name: "Control_RunDLL", ptr: crate::Ptr(wine_execution::Control_RunDLLA as *const ()) },
    crate::Export { name: "SHHelpShortcuts_RunDLL", ptr: crate::Ptr(wine_execution::SHHelpShortcuts_RunDLLA as *const ()) },
    crate::Export { name: "ShellExec_RunDLL", ptr: crate::Ptr(wine_execution::ShellExec_RunDLLA as *const ()) },
    crate::Export { name: "OpenAs_RunDLL", ptr: crate::Ptr(wine_prompts::OpenAs_RunDLLA as *const ()) },
    crate::Export { name: "Shell_NotifyIcon", ptr: crate::Ptr(Shell_NotifyIconA as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (2, "SHChangeNotifyRegister"),
    (3, "SHDefExtractIconA"),
    (4, "SHChangeNotifyDeregister"),
    (5, "#5"),
    (6, "SHDefExtractIconW"),
    (9, "PifMgr_OpenProperties"),
    (10, "PifMgr_GetProperties"),
    (11, "PifMgr_SetProperties"),
    (13, "PifMgr_CloseProperties"),
    (15, "#15"),
    (16, "ILFindLastID"),
    (17, "ILRemoveLastID"),
    (18, "ILClone"),
    (19, "ILCloneFirst"),
    (20, "ILGlobalClone"),
    (21, "ILIsEqual"),
    (23, "ILIsParent"),
    (24, "ILFindChild"),
    (25, "ILCombine"),
    (26, "ILLoadFromStream"),
    (27, "ILSaveToStream"),
    (28, "SHILCreateFromPath"),
    (29, "PathIsRoot"),
    (30, "PathBuildRoot"),
    (31, "PathFindExtension"),
    (32, "PathAddBackslash"),
    (33, "PathRemoveBlanks"),
    (34, "PathFindFileName"),
    (35, "PathRemoveFileSpec"),
    (36, "PathAppend"),
    (37, "PathCombine"),
    (38, "PathStripPath"),
    (39, "PathIsUNC"),
    (40, "PathIsRelative"),
    (41, "IsLFNDriveA"),
    (42, "IsLFNDriveW"),
    (43, "PathIsExe"),
    (45, "PathFileExists"),
    (46, "PathMatchSpec"),
    (47, "PathMakeUniqueName"),
    (48, "PathSetDlgItemPath"),
    (49, "PathQualify"),
    (50, "PathStripToRoot"),
    (51, "PathResolve"),
    (52, "PathGetArgs"),
    (53, "DoEnvironmentSubst"),
    (54, "LogoffWindowsDialog"),
    (55, "PathQuoteSpaces"),
    (56, "PathUnquoteSpaces"),
    (57, "PathGetDriveNumber"),
    (58, "#58"),
    (59, "RestartDialog"),
    (60, "#60"),
    (61, "#61"),
    (62, "PickIconDlg"),
    (63, "GetFileNameFromBrowse"),
    (64, "DriveType"),
    (65, "#65"),
    (66, "IsNetDrive"),
    (67, "Shell_MergeMenus"),
    (68, "SHGetSetSettings"),
    (69, "#69"),
    (70, "#70"),
    (71, "Shell_GetImageLists"),
    (72, "Shell_GetCachedImageIndex"),
    (73, "SHShellFolderView_Message"),
    (74, "SHCreateStdEnumFmtEtc"),
    (75, "PathYetAnotherMakeUniqueName"),
    (76, "DragQueryInfo"),
    (77, "SHMapPIDLToSystemImageListIndex"),
    (78, "#78"),
    (79, "#79"),
    (83, "CIDLData_CreateFromIDArray"),
    (84, "SHIsBadInterfacePtr"),
    (85, "OpenRegStream"),
    (86, "#86"),
    (87, "#87"),
    (88, "SHDoDragDrop"),
    (89, "SHCloneSpecialIDList"),
    (90, "SHFindFiles"),
    (91, "SHFindComputer"),
    (92, "PathGetShortPath"),
    (93, "#93"),
    (94, "#94"),
    (95, "#95"),
    (96, "#96"),
    (97, "#97"),
    (98, "SHGetRealIDL"),
    (99, "#99"),
    (100, "SHRestricted"),
    (102, "SHCoCreateInstance"),
    (103, "SignalFileOpen"),
    (104, "#104"),
    (105, "#105"),
    (106, "#106"),
    (107, "#107"),
    (108, "#108"),
    (109, "#109"),
    (110, "#110"),
    (111, "#111"),
    (112, "#112"),
    (113, "#113"),
    (114, "#114"),
    (115, "#115"),
    (116, "#116"),
    (117, "#117"),
    (118, "#118"),
    (119, "IsLFNDrive"),
    (120, "#120"),
    (121, "#121"),
    (122, "#122"),
    (123, "#123"),
    (124, "#124"),
    (125, "#125"),
    (126, "#126"),
    (127, "#127"),
    (128, "#128"),
    (129, "DAD_AutoScroll"),
    (130, "#130"),
    (131, "DAD_DragEnterEx"),
    (132, "DAD_DragLeave"),
    (134, "DAD_DragMove"),
    (136, "DAD_SetDragImage"),
    (137, "DAD_ShowDragImage"),
    (140, "#140"),
    (141, "#141"),
    (142, "#142"),
    (143, "#143"),
    (144, "#144"),
    (145, "PathFindOnPath"),
    (146, "#146"),
    (147, "SHCLSIDFromString"),
    (148, "#148"),
    (149, "SHFind_InitMenuPopup"),
    (151, "#151"),
    (152, "ILGetSize"),
    (153, "ILGetNext"),
    (154, "ILAppendID"),
    (155, "ILFree"),
    (156, "ILGlobalFree"),
    (157, "ILCreateFromPath"),
    (158, "PathGetExtension"),
    (159, "PathIsDirectory"),
    (160, "SHNetConnectionDialog"),
    (161, "#161"),
    (162, "SHSimpleIDListFromPath"),
    (163, "#163"),
    (164, "Win32DeleteFile"),
    (165, "SHCreateDirectory"),
    (166, "#166"),
    (167, "SHAddFromPropSheetExtArray"),
    (168, "SHCreatePropSheetExtArray"),
    (169, "SHDestroyPropSheetExtArray"),
    (170, "SHReplaceFromPropSheetExtArray"),
    (171, "PathCleanupSpec"),
    (172, "#172"),
    (173, "SHValidateUNC"),
    (174, "SHCreateShellFolderViewEx"),
    (175, "SHGetSpecialFolderPath"),
    (176, "SHSetInstanceExplorer"),
    (177, "DAD_SetDragImageFromListView"),
    (178, "SHObjectProperties"),
    (179, "SHGetNewLinkInfoA"),
    (180, "SHGetNewLinkInfoW"),
    (181, "#181"),
    (182, "ShellMessageBoxW"),
    (183, "ShellMessageBoxA"),
    (184, "#184"),
    (186, "#186"),
    (187, "ILGetPseudoNameW"),
    (188, "#188"),
    (189, "ILCreateFromPathA"),
    (190, "ILCreateFromPathW"),
    (191, "SHUpdateImageA"),
    (192, "SHUpdateImageW"),
    (193, "SHHandleUpdateImage"),
    (194, "#194"),
    (195, "SHFree"),
    (196, "SHAlloc"),
    (198, "#198"),
    (199, "SHGetFileIcon"),
    (200, "SHLocalAlloc"),
    (201, "SHLocalFree"),
    (202, "SHLocalReAlloc"),
    (203, "AddCommasW"),
    (204, "ShortSizeFormatW"),
    (205, "Printer_LoadIconsW"),
    (206, "Link_AddExtraDataSection"),
    (207, "Link_ReadExtraDataSection"),
    (208, "Link_RemoveExtraDataSection"),
    (209, "Int64ToString"),
    (210, "LargeIntegerToString"),
    (212, "Printers_AddPrinterPropPages"),
    (213, "Printers_RegisterWindowW"),
    (214, "Printers_UnregisterWindow"),
    (215, "#215"),
    (243, "#243"),
    (244, "#244"),
    (249, "PathParseIconLocation"),
    (250, "PathRemoveExtension"),
    (251, "PathRemoveArgs"),
    (256, "SHCreateShellFolderView"),
    (258, "#258"),
    (259, "#259"),
    (505, "SHRegCloseKey"),
    (506, "SHRegOpenKeyA"),
    (507, "SHRegOpenKeyW"),
    (508, "SHRegQueryValueA"),
    (509, "SHRegQueryValueExA"),
    (510, "SHRegQueryValueW"),
    (511, "SHRegQueryValueExW"),
    (512, "SHRegDeleteKeyW"),
    (520, "#520"),
    (521, "#521"),
    (522, "#522"),
    (523, "#523"),
    (524, "RealDriveType"),
    (525, "RealDriveTypeFlags"),
    (526, "SHFlushSFCache"),
    (640, "#640"),
    (641, "#641"),
    (643, "SHChangeNotifyReceive"),
    (644, "SHChangeNotification_Lock"),
    (645, "SHChangeNotification_Unlock"),
    (646, "SHChangeRegistrationReceive"),
    (648, "SHWaitOp_Operate"),
    (650, "PathIsSameRoot"),
    (651, "#651"),
    (652, "#652"),
    (653, "#653"),
    (654, "ReadCabinetState"),
    (660, "#660"),
    (680, "IsUserAnAdmin"),
    (685, "SHPropStgCreate"),
    (688, "SHPropStgReadMultiple"),
    (689, "SHPropStgWriteMultiple"),
    (701, "CDefFolderMenu_Create2"),
    (704, "#704"),
    (709, "SHGetSetFolderCustomSettings"),
    (714, "#714"),
    (716, "SHMultiFileProperties"),
    (723, "SHCreateSessionKey"),
    (727, "SHGetImageList"),
    (730, "#730"),
    (743, "SHCreateFileExtractIconW"),
    (747, "SHLimitInputEdit"),
];

// Wine 12.0-rc2 dlls/shell32/Makefile.in VER_PRODUCTVERSION
pub unsafe extern "win64" fn DllGetVersion(info: *mut u8) -> HRESULT {
    super::shlwapi::write_dll_version(info, 2900, 6242)
}

fn user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "player".into())
}

/// Windows path for a CSIDL value (resolves via `crate::path` to `~/Translator/*`).
/// Based on Wine 11.23 `dlls/shell32/shellpath.c` (LGPL-2.1-or-later).
fn csidl_path(csidl: i32) -> Option<String> {
    let u = user();
    Some(match csidl & 0xFF {
        0x00 | 0x10 => format!("C:\\users\\{u}\\Desktop"), // CSIDL_DESKTOP / CSIDL_DESKTOPDIRECTORY
        0x02 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs"),
        0x05 => format!("C:\\users\\{u}\\Documents"),
        0x06 => format!("C:\\users\\{u}\\Favorites"),
        0x07 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
        0x08 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Recent"),
        0x09 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\SendTo"),
        0x0B => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu"),
        0x0D => format!("C:\\users\\{u}\\Music"),
        0x0E => format!("C:\\users\\{u}\\Videos"),
        0x14 => "C:\\Windows\\Fonts".into(),
        0x15 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Templates"),
        0x16 => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu".into(),
        0x17 => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs".into(),
        0x18 => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Startup".into(),
        0x19 => "C:\\users\\Public\\Desktop".into(),
        0x1A => format!("C:\\users\\{u}\\AppData\\Roaming"),
        0x1C => format!("C:\\users\\{u}\\AppData\\Local"),
        0x20 => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\INetCache"),
        0x21 => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\INetCookies"),
        0x22 => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\History"),
        0x23 => "C:\\ProgramData".into(),
        0x24 => "C:\\Windows".into(),
        0x25 => "C:\\Windows\\System32".into(),
        0x26 => "C:\\Program Files".into(),
        0x27 => format!("C:\\users\\{u}\\Pictures"),
        0x28 => format!("C:\\users\\{u}"),
        0x29 => "C:\\Windows\\SysWOW64".into(),
        0x2A => "C:\\Program Files (x86)".into(),
        0x2B => "C:\\Program Files\\Common Files".into(),
        0x2C => "C:\\Program Files (x86)\\Common Files".into(),
        0x2D => "C:\\ProgramData\\Microsoft\\Windows\\Templates".into(),
        0x2E => "C:\\users\\Public\\Documents".into(),
        0x2F => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Administrative Tools".into(),
        0x30 => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Administrative Tools"),
        0x35 => "C:\\users\\Public\\Music".into(),
        0x36 => "C:\\users\\Public\\Pictures".into(),
        0x37 => "C:\\users\\Public\\Videos".into(),
        0x38 => "C:\\Windows\\resources".into(),
        0x3B => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\Burn\\Burn"),
        _ => return None,
    })
}

fn known_folder_path(guid: &str) -> Option<String> {
    let u = user();
    Some(match guid {
        // AppData
        "{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}" => format!("C:\\users\\{u}\\AppData\\Local"),
        "{A520A1A4-1780-4FF6-BD18-167343C5AF16}" => format!("C:\\users\\{u}\\AppData\\LocalLow"),
        "{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}" => format!("C:\\users\\{u}\\AppData\\Roaming"),
        // User folders
        "{FDD39AD0-238F-46AF-ADB4-6C85480369C7}" => format!("C:\\users\\{u}\\Documents"),
        "{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}" => format!("C:\\users\\{u}\\Desktop"),
        "{374DE290-123F-4565-9164-39C4925E467B}" => format!("C:\\users\\{u}\\Downloads"),
        "{4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}" => format!("C:\\users\\{u}\\Saved Games"),
        "{33E28130-4E1E-4676-835A-98395C3BC3BB}" => format!("C:\\users\\{u}\\Pictures"),
        "{B7BEDE81-DF94-4682-A7D8-57A52620B86F}" => format!("C:\\users\\{u}\\Pictures\\Screenshots"),
        "{4BD8D571-6D19-48D3-BE97-422220080E43}" => format!("C:\\users\\{u}\\Music"),
        "{18989B1D-99B5-455B-841C-AB7C74E4DDFC}" => format!("C:\\users\\{u}\\Videos"),
        "{EDC0FE71-98D8-4F4A-B920-C8DC133CB165}" => format!("C:\\users\\{u}\\Videos\\Captures"),
        "{5E6C858F-0E22-4760-9AFE-EA3317B67173}" => format!("C:\\users\\{u}"),
        "{1777F761-68AD-4D8A-87BD-30B759FA33DD}" => format!("C:\\users\\{u}\\Favorites"),
        "{56784854-C6CB-462B-8169-88E350ACB882}" => format!("C:\\users\\{u}\\Contacts"),
        "{BFB9D5E0-C6A9-404C-B2B2-AE6DB6AF4968}" => format!("C:\\users\\{u}\\Links"),
        "{7D1D3A04-DEBB-4115-95CF-2F29DA2920DA}" => format!("C:\\users\\{u}\\Searches"),
        "{DE92C1C7-837F-4F69-A3BB-86E631204A23}" => format!("C:\\users\\{u}\\Music\\Playlists"),
        "{A63293E8-664E-48DB-A079-DF759E0509F7}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Templates"),
        "{625B53C3-AB48-4EC1-BA1F-A1EF4146FC19}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu"),
        "{A77F5D77-2E2B-44C3-A6A2-ABA601054A51}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs"),
        "{B97D20BB-F46A-4C97-BA10-5E3608430854}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
        "{AE50C081-EBD2-438A-8655-8A092E34987A}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Recent"),
        "{8983036C-27C0-404B-8F08-102D10DCFD74}" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\SendTo"),
        "{352481E8-33BE-4251-BA85-6007CAEDCF9D}" => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\INetCache"),
        "{2B0F765D-C0E9-4171-908E-08A611B84FF6}" => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\INetCookies"),
        "{D9DC8A3B-B784-432E-A781-5A1130A75963}" => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\History"),
        "{054FAE61-4DD8-4787-80B6-090220C4B700}" => format!("C:\\users\\{u}\\AppData\\Local\\Microsoft\\Windows\\GameExplorer"),
        // Public / Shared folders
        "{62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}" => "C:\\ProgramData".into(),
        "{0762D272-C50A-4BB0-A382-697DCD729B80}" => "C:\\users".into(),
        "{DFDF76A2-C82A-4D63-906A-5644AC457385}" => "C:\\users\\Public".into(),
        "{ED4824AF-DCE4-45A8-81E2-FC7965083634}" => "C:\\users\\Public\\Documents".into(),
        "{C4AA340D-F20F-4863-AFEF-F87EF2E6BA25}" => "C:\\users\\Public\\Desktop".into(),
        "{3D644C9B-1FB8-4F30-9B45-F670235F79C0}" => "C:\\users\\Public\\Downloads".into(),
        "{B6EBFB86-6907-413C-9AF7-4FC2ABF07CC5}" => "C:\\users\\Public\\Pictures".into(),
        "{3214FAB5-9757-4298-BB61-92A9DEAA44FF}" => "C:\\users\\Public\\Music".into(),
        "{2400183A-6185-49FB-A2D8-4A392A602BA3}" => "C:\\users\\Public\\Videos".into(),
        "{DEBF2536-E1A8-4C59-B6A2-414586476AEA}" => "C:\\ProgramData\\Microsoft\\Windows\\GameExplorer".into(),
        "{A4115719-D62E-491D-AA7C-E74B8BE3B067}" => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu".into(),
        "{0139D44E-6AFE-49F2-8690-3DAFCAE6FFB8}" => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs".into(),
        "{82A5EA35-D9CD-47C5-9629-E15D2F714E6E}" => "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Startup".into(),
        "{B94237E7-57AC-4347-9151-B08C6C32D1F7}" => "C:\\ProgramData\\Microsoft\\Windows\\Templates".into(),
        // System & Program Files
        "{F38BF404-1D43-42F2-9305-67DE0B28FC23}" => "C:\\Windows".into(),
        "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}" => "C:\\Windows\\System32".into(),
        "{D65231B0-B2F1-4857-A4CE-A8E7C6EA7D27}" => "C:\\Windows\\SysWOW64".into(),
        "{FD228CB7-AE11-4AE3-864C-16F3910AB8FE}" => "C:\\Windows\\Fonts".into(),
        "{8AD10C31-2ADB-4296-A8F7-E4701232C972}" => "C:\\Windows\\resources".into(),
        "{905E63B6-C1BF-494E-B29C-65B732D3D21A}" | "{6D809377-6AF0-444B-8957-A3773F02200E}" => "C:\\Program Files".into(),
        "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}" => "C:\\Program Files (x86)".into(),
        "{F7F1ED05-9F6D-47A2-AAAE-29D317C6F066}" | "{6365D5A7-0F0D-45E5-87F6-0DA56B6A4F7D}" => "C:\\Program Files\\Common Files".into(),
        "{DE974D24-D9C6-4D3E-BF91-F4455120B917}" => "C:\\Program Files (x86)\\Common Files".into(),
        _ => return None,
    })
}

fn ensure_dir(win: &str) {
    if let Some(h) = crate::path::to_host(win) {
        let _ = std::fs::create_dir_all(h);
    }
}

const CSIDL_FLAG_CREATE: i32 = 0x8000;
const CSIDL_FLAG_DONT_VERIFY: i32 = 0x4000;
const KF_FLAG_NOT_PARENT_RELATIVE: u32 = 0x0000_0200;
const KF_FLAG_DEFAULT_PATH: u32 = 0x0000_0400;
const KF_FLAG_CREATE: u32 = 0x0000_8000;

/// Wine 12.0-rc2 dlls/shell32/shellpath.c, SHGetFolderPathAndSubDirW.
/// The current folder may be redirected in the guest registry. Default
/// and non-current token requests keep the built-in location.
pub unsafe extern "win64" fn SHGetFolderPathAndSubDirW(
    _hwnd: HWND,
    csidl: i32,
    tok: HANDLE,
    flags: u32,
    sub_path: LPCWSTR,
    path: *mut u16,
) -> HRESULT {
    if !path.is_null() {
        if !accessible(path, 1, true) {
            return E_INVALIDARG;
        }
        path.write_unaligned(0);
    }
    if flags > 1 {
        return E_INVALIDARG;
    }
    let sub = if sub_path.is_null() {
        String::new()
    } else {
        match checked_units(sub_path, 260) {
            Ok(units) if units.len() >= 260 => return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE),
            Ok(units) => match String::from_utf16(&units) {
                Ok(s) => s,
                Err(_) => return hresult_from_win32(err::ERROR_INVALID_NAME),
            },
            Err(code) => return hresult_from_win32(code),
        }
    };
    let base = match wine_redirect::csidl(csidl, tok, flags, &sub) {
        Ok(Some(redirected)) => redirected,
        Err(hr) => return hr,
        Ok(None) => {
            let Some(mut base) = csidl_path(csidl) else {
                log::debug!("SHGetFolderPathW: unknown CSIDL 0x{csidl:x}");
                return E_INVALIDARG;
            };
            let trimmed = sub.trim_start_matches(['\\', '/']);
            if !trimmed.is_empty() && csidl & CSIDL_FLAG_CREATE != 0 {
                base = match wine_redirect::create_default(&base, &sub, csidl as DWORD) {
                    Ok(path) => path,
                    Err(hr) => return hr,
                };
            } else if !trimmed.is_empty() {
                if !base.ends_with('\\') {
                    base.push('\\');
                }
                base.push_str(&trimmed.replace('/', "\\"));
            }
            if base.encode_utf16().count() >= 260 {
                return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
            }
            if trimmed.is_empty()
                && csidl & (CSIDL_FLAG_CREATE | CSIDL_FLAG_DONT_VERIFY) == CSIDL_FLAG_CREATE
            {
                ensure_dir(&base);
            }
            base
        }
    };
    if !path.is_null() {
        if !accessible(path, base.encode_utf16().count() + 1, true) {
            return hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
        }
        write_wide_trunc(&base, path, 260);
    }
    S_OK
}

pub unsafe extern "win64" fn SHGetFolderPathAndSubDirA(
    hwnd: HWND,
    csidl: i32,
    tok: HANDLE,
    flags: u32,
    sub_path: LPCSTR,
    path: *mut u8,
) -> HRESULT {
    if !path.is_null() {
        if !accessible(path, 1, true) {
            return E_INVALIDARG;
        }
        path.write_unaligned(0);
    }
    let sub_w = if sub_path.is_null() {
        None
    } else {
        let raw = match checked_units(sub_path, 4 * 260) {
            Ok(bytes) if bytes.len() >= 4 * 260 => return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE),
            Ok(bytes) => bytes,
            Err(code) => return hresult_from_win32(code),
        };
        // Substituting U+FFFD for an invalid filename could create a
        // different directory. Keep the permissive conversion for queries.
        const MB_ERR_INVALID_CHARS: u32 = 0x8;
        let conversion = if csidl & CSIDL_FLAG_CREATE != 0 { MB_ERR_INVALID_CHARS } else { 0 };
        match crate::kernel32::string::mb_to_wide(0, conversion, &raw) {
            Ok(mut s) => {
                s.push(0);
                Some(s)
            }
            Err(code) => return hresult_from_win32(code),
        }
    };
    let mut wide_out = [0u16; 260];
    let hr = SHGetFolderPathAndSubDirW(
        hwnd,
        csidl,
        tok,
        flags,
        sub_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        wide_out.as_mut_ptr(),
    );
    if hr >= 0 && !path.is_null() {
        let Some(end) = wide_out.iter().position(|&u| u == 0) else {
            return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
        };
        match crate::kernel32::string::wide_to_mb(0, 0, &wide_out[..=end], None) {
            Ok((bytes, _)) if bytes.len() <= 260 && accessible(path, bytes.len(), true) => {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), path, bytes.len());
            }
            Ok(_) => return hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER),
            Err(code) => return hresult_from_win32(code),
        }
    }
    hr
}

// Wine's non-subdirectory wrappers translate a missing path to a missing file.
fn folder_result(hr: HRESULT) -> HRESULT {
    if hr == hresult_from_win32(err::ERROR_PATH_NOT_FOUND) {
        hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
    } else {
        hr
    }
}

pub unsafe extern "win64" fn SHGetFolderPathW(
    hwnd: HWND,
    csidl: i32,
    tok: HANDLE,
    flags: u32,
    path: *mut u16,
) -> HRESULT {
    if path.is_null() {
        return E_INVALIDARG;
    }
    folder_result(SHGetFolderPathAndSubDirW(hwnd, csidl, tok, flags, std::ptr::null(), path))
}

pub unsafe extern "win64" fn SHGetFolderPathA(
    hwnd: HWND,
    csidl: i32,
    tok: HANDLE,
    flags: u32,
    path: *mut u8,
) -> HRESULT {
    if path.is_null() {
        return E_INVALIDARG;
    }
    folder_result(SHGetFolderPathAndSubDirA(hwnd, csidl, tok, flags, std::ptr::null(), path))
}

/// Based on Wine 11.23 `dlls/shell32/shellpath.c` (`SHGetKnownFolderPath`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetKnownFolderPath(
    id: *const u8,
    flags: u32,
    tok: HANDLE,
    out: *mut *mut u16,
) -> HRESULT {
    if !accessible(out, 1, true) || !accessible(id, 16, false) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if (flags & (KF_FLAG_DEFAULT_PATH | KF_FLAG_NOT_PARENT_RELATIVE)) == KF_FLAG_NOT_PARENT_RELATIVE {
        return E_INVALIDARG;
    }
    let g = super::guid_string(id);
    let (location, redirected) = match wine_redirect::known(&g, tok, flags) {
        Ok(Some(path)) => (Some(path), true),
        Ok(None) => (known_folder_path(&g), false),
        Err(hr) => return hr,
    };
    match location {
        Some(p) => {
            if !redirected && flags & (KF_FLAG_CREATE | CSIDL_FLAG_DONT_VERIFY as u32) == KF_FLAG_CREATE {
                ensure_dir(&p);
            }
            // Creating a redirected directory can re-enter the guest
            // through SHChangeNotify before this output is published.
            if !accessible(out, 1, true) {
                return E_POINTER;
            }
            let mem = alloc_cotask_wide(&p);
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(out, mem);
            S_OK
        }
        None => {
            log::debug!("SHGetKnownFolderPath: unknown folder {g} -> ERROR_FILE_NOT_FOUND");
            hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
        }
    }
}

/// Parse a Windows command line into UTF-16 argument vectors following Windows `CommandLineToArgvW`
/// rules (executable path first-argument rules + 2n/2n+1 backslash + 3n/3n+1/3n+2 consecutive-quote
/// rules).
/// Based on Wine 11.23 `dlls/shcore/main.c` (`CommandLineToArgvW`, LGPL-2.1-or-later).
fn split_cmdline_w_wine(units: &[u16]) -> Vec<Vec<u16>> {
    let mut args: Vec<Vec<u16>> = Vec::new();
    let len = units.len();
    let mut i = 0usize;

    // 1. First argument (executable path) follows special rules: no backslash escaping.
    let mut arg0 = Vec::new();
    if i < len && units[i] == b'"' as u16 {
        i += 1;
        while i < len {
            let ch = units[i];
            i += 1;
            if ch == b'"' as u16 {
                break;
            }
            arg0.push(ch);
        }
    } else {
        while i < len && units[i] != b' ' as u16 && units[i] != b'\t' as u16 {
            arg0.push(units[i]);
            i += 1;
        }
    }
    arg0.push(0);
    args.push(arg0);

    // Skip whitespace to first parameter.
    while i < len && (units[i] == b' ' as u16 || units[i] == b'\t' as u16) {
        i += 1;
    }
    if i >= len {
        return args;
    }

    // 2. Remaining arguments follow exact backslash + consecutive-quote rules.
    let mut cur = Vec::new();
    let mut qcount = 0usize;
    let mut bcount = 0usize;
    while i < len {
        let ch = units[i];
        if (ch == b' ' as u16 || ch == b'\t' as u16) && qcount == 0 {
            cur.push(0);
            args.push(std::mem::take(&mut cur));
            bcount = 0;
            while i < len && (units[i] == b' ' as u16 || units[i] == b'\t' as u16) {
                i += 1;
            }
        } else if ch == b'\\' as u16 {
            cur.push(ch);
            bcount += 1;
            i += 1;
        } else if ch == b'"' as u16 {
            if (bcount & 1) == 0 {
                // Even number of backslashes: halve them and consume this quote into qcount.
                let new_len = cur.len().saturating_sub(bcount / 2);
                cur.truncate(new_len);
                qcount += 1;
            } else {
                // Odd number of backslashes: halve them and emit a literal quote.
                let new_len = cur.len().saturating_sub(bcount / 2 + 1);
                cur.truncate(new_len);
                cur.push(b'"' as u16);
            }
            i += 1;
            bcount = 0;
            // Consecutive quotes: every 3 quotes emits one literal '"'; remainder 2 closes quote.
            while i < len && units[i] == b'"' as u16 {
                qcount += 1;
                if qcount == 3 {
                    cur.push(b'"' as u16);
                    qcount = 0;
                }
                i += 1;
            }
            if qcount == 2 {
                qcount = 0;
            }
        } else {
            cur.push(ch);
            bcount = 0;
            i += 1;
        }
    }
    cur.push(0);
    args.push(cur);
    args
}

/// Returns a single LocalAlloc block: argv pointers followed by the strings.
/// Based on Wine 11.23 `dlls/shcore/main.c` (`CommandLineToArgvW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn CommandLineToArgvW(cmd: *const u16, argc: *mut i32) -> *mut *mut u16 {
    if argc.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let wides: Vec<Vec<u16>> = if cmd.is_null() || std::ptr::read_unaligned(cmd) == 0 {
        // Windows returns the current module executable path (1 argument) on empty command line.
        let exe = crate::try_loader()
            .and_then(|l| l.module_path(None))
            .or_else(|| crate::process::try_config().map(|c| c.exe_path.clone()))
            .unwrap_or_default();
        vec![crate::strings::to_wide_z(&exe)]
    } else {
        let mut units = Vec::new();
        let mut p = cmd;
        loop {
            let u = std::ptr::read_unaligned(p);
            if u == 0 {
                break;
            }
            units.push(u);
            p = p.add(1);
        }
        split_cmdline_w_wine(&units)
    };
    let ptrs = (wides.len() + 1) * std::mem::size_of::<*mut u16>();
    let total = ptrs + wides.iter().map(|w| w.len() * 2).sum::<usize>();
    let mem = crate::heap::alloc(total, true) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    let arr = mem as *mut *mut u16;
    let mut off = ptrs;
    for (i, w) in wides.iter().enumerate() {
        let dst = mem.add(off) as *mut u16;
        std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, dst as *mut u8, w.len() * 2);
        std::ptr::write_unaligned(arr.add(i), dst);
        off += w.len() * 2;
    }
    std::ptr::write_unaligned(arr.add(wides.len()), std::ptr::null_mut());
    std::ptr::write_unaligned(argc, wides.len() as i32);
    arr
}

const SE_ERR_NOASSOC: usize = 31;
const ERROR_NO_ASSOCIATION: u32 = 1155;

pub unsafe extern "win64" fn ShellExecuteW(
    _h: HWND,
    op: *const u16,
    file: *const u16,
    params: *const u16,
    _dir: *const u16,
    _show: i32,
) -> HINSTANCE {
    log::warn!(
        "ShellExecuteW({:?}, {:?}, {:?}) refused (host process launching disabled)",
        crate::strings::from_wide_opt(op),
        crate::strings::from_wide_opt(file),
        crate::strings::from_wide_opt(params)
    );
    crate::teb::set_last_error(ERROR_NO_ASSOCIATION);
    SE_ERR_NOASSOC as HINSTANCE
}

pub unsafe extern "win64" fn ShellExecuteA(
    _h: HWND,
    op: *const u8,
    file: *const u8,
    params: *const u8,
    _dir: *const u8,
    _show: i32,
) -> HINSTANCE {
    log::warn!(
        "ShellExecuteA({:?}, {:?}, {:?}) refused (host process launching disabled)",
        crate::strings::from_ansi_opt(op),
        crate::strings::from_ansi_opt(file),
        crate::strings::from_ansi_opt(params)
    );
    crate::teb::set_last_error(ERROR_NO_ASSOCIATION);
    SE_ERR_NOASSOC as HINSTANCE
}

pub unsafe extern "win64" fn ShellExecuteExA(exec_info: *mut u8) -> BOOL {
    if !exec_info.is_null() {
        let cb = std::ptr::read_unaligned(exec_info as *const u32);
        if cb >= 64 {
            let verb = std::ptr::read_unaligned(exec_info.add(16) as *const LPCSTR);
            let file = std::ptr::read_unaligned(exec_info.add(24) as *const LPCSTR);
            log::warn!(
                "ShellExecuteExA({:?}, {:?}) refused (host process launching disabled)",
                crate::strings::from_ansi_opt(verb),
                crate::strings::from_ansi_opt(file)
            );
            std::ptr::write_unaligned(exec_info.add(56) as *mut usize, SE_ERR_NOASSOC);
        }
    }
    crate::teb::set_last_error(ERROR_NO_ASSOCIATION);
    FALSE
}

pub unsafe extern "win64" fn ShellExecuteExW(exec_info: *mut u8) -> BOOL {
    if !exec_info.is_null() {
        let cb = std::ptr::read_unaligned(exec_info as *const u32);
        if cb >= 64 {
            let verb = std::ptr::read_unaligned(exec_info.add(16) as *const LPCWSTR);
            let file = std::ptr::read_unaligned(exec_info.add(24) as *const LPCWSTR);
            log::warn!(
                "ShellExecuteExW({:?}, {:?}) refused (host process launching disabled)",
                crate::strings::from_wide_opt(verb),
                crate::strings::from_wide_opt(file)
            );
            std::ptr::write_unaligned(exec_info.add(56) as *mut usize, SE_ERR_NOASSOC);
        }
    }
    crate::teb::set_last_error(ERROR_NO_ASSOCIATION);
    FALSE
}

pub use super::shlwapi::menu::Shell_MergeMenus;
// @exports Shell_MergeMenus

mod wine_settings;
pub use wine_settings::{
    ReadCabinetState, SHEnumerateUnreadMailAccountsW, SHGetSetSettings, SHGetSettings,
    SHRestricted, SHSetUnreadMailCountW,
};
pub(crate) use wine_settings::{SHGetRestriction, SHRestrictionLookup};
// @exports ReadCabinetState SHEnumerateUnreadMailAccountsW SHGetSetSettings SHGetSettings
// @exports SHRestricted SHSetUnreadMailCountW

mod wine_redirect;
pub(in crate::misc) use wine_redirect::prepare_directory;
pub(in crate::misc) mod wine_storage;
mod wine_folders;
pub use wine_folders::{
    SHGetLocalizedName, SHGetSetFolderCustomSettings, SHRemoveLocalizedName, SHSetLocalizedName,
};
// @exports SHGetLocalizedName SHGetSetFolderCustomSettings SHRemoveLocalizedName SHSetLocalizedName

mod wine_propsheet;
pub use wine_propsheet::{
    SHAddFromPropSheetExtArray, SHCreatePropSheetExtArray, SHDestroyPropSheetExtArray,
    SHReplaceFromPropSheetExtArray,
};
// @exports SHAddFromPropSheetExtArray SHCreatePropSheetExtArray SHDestroyPropSheetExtArray
// @exports SHReplaceFromPropSheetExtArray

mod ole_text;

mod wine_number;
pub use wine_number::{AddCommasW, ShortSizeFormatW, Int64ToString, LargeIntegerToString, SheRemoveQuotesA, SheRemoveQuotesW};
// @exports AddCommasW ShortSizeFormatW Int64ToString
// @exports LargeIntegerToString SheRemoveQuotesA SheRemoveQuotesW


mod wine_runas;
pub use wine_runas::SHCreateProcessAsUserW;
// @exports SHCreateProcessAsUserW


mod wine_pif;
pub use wine_pif::{PifMgr_OpenProperties, PifMgr_GetProperties, PifMgr_SetProperties, PifMgr_CloseProperties};
// @exports PifMgr_OpenProperties PifMgr_GetProperties PifMgr_SetProperties
// @exports PifMgr_CloseProperties


mod wine_print;
pub use wine_print::{SHInvokePrinterCommandA, SHInvokePrinterCommandW};
// @exports SHInvokePrinterCommandA SHInvokePrinterCommandW


mod wine_recent;
pub use wine_recent::SHAddToRecentDocs;
// @exports SHAddToRecentDocs


mod wine_volumes;
pub use wine_volumes::{SHFormatDrive, SHIsFileAvailableOffline, SHQueryRecycleBinA, SHQueryRecycleBinW, SHEmptyRecycleBinA, SHEmptyRecycleBinW, SHUpdateRecycleBinIcon};
// @exports SHFormatDrive SHIsFileAvailableOffline SHQueryRecycleBinA
// @exports SHQueryRecycleBinW SHEmptyRecycleBinA SHEmptyRecycleBinW
// @exports SHUpdateRecycleBinIcon


mod wine_address;
pub use wine_address::InitNetworkAddressControl;
// @exports InitNetworkAddressControl


mod wine_tray;
pub use wine_tray::Shell_NotifyIconGetRect;
// @exports Shell_NotifyIconGetRect


mod wine_appbar;
pub use wine_appbar::SHAppBarMessage;
// @exports SHAppBarMessage


mod wine_search;
pub use wine_search::{SHFindComputer, SHFindFiles, SHFind_InitMenuPopup};
// @exports SHFindComputer SHFindFiles SHFind_InitMenuPopup


mod wine_link;


mod wine_inspect;
pub use wine_inspect::{SHObjectProperties, SHMultiFileProperties};
// @exports SHObjectProperties SHMultiFileProperties


mod wine_dde;


mod wine_prompts;
pub use wine_prompts::{LogoffWindowsDialog, RestartDialog, ShellAboutA, ShellAboutW, SHOpenWithDialog, OpenAs_RunDLLA, OpenAs_RunDLLW};
// @exports LogoffWindowsDialog RestartDialog ShellAboutA
// @exports ShellAboutW SHOpenWithDialog OpenAs_RunDLLA
// @exports OpenAs_RunDLLW


mod wine_execution;
pub use wine_icons::FreeIconList;
pub use wine_execution::{RegenerateUserEnvironment, ShellExec_RunDLLW, ShellExec_RunDLLA, WOWShellExecute, Control_FillCache_RunDLLW, Control_FillCache_RunDLLA, Control_RunDLLW, Control_RunDLLA, ExtractVersionResource16W, SHHelpShortcuts_RunDLLW, SHHelpShortcuts_RunDLLA};
// @exports RegenerateUserEnvironment ShellExec_RunDLLW ShellExec_RunDLLA
// @exports WOWShellExecute Control_FillCache_RunDLLW Control_FillCache_RunDLLA
// @exports Control_RunDLLW Control_RunDLLA ExtractVersionResource16W
// @exports FreeIconList SHHelpShortcuts_RunDLLW SHHelpShortcuts_RunDLLA


mod wine_windows;
mod cpl390;
// @exports Control_RunDLLAsUserW SHNetConnectionDialog
pub use cpl390::Control_RunDLLAsUserW;
pub use wine_windows::SHNetConnectionDialog;
pub use wine_windows::{Printers_RegisterWindowW, Printers_UnregisterWindow, ShellHookProc};
// @exports Printers_RegisterWindowW Printers_UnregisterWindow ShellHookProc


mod wine_dialog;


mod wine_browse;
pub use wine_browse::{SHBrowseForFolderA, SHBrowseForFolderW};
// @exports SHBrowseForFolderA SHBrowseForFolderW


mod filemenu;


mod wine_legacy;
pub use wine_legacy::{
    SHFlushSFCache, SHLoadInProc, SHLocalAlloc, SHLocalFree, SHLocalReAlloc, SHRegDeleteKeyW,
};
// @exports SHFlushSFCache SHLoadInProc SHLocalAlloc SHLocalFree SHLocalReAlloc SHRegDeleteKeyW


mod wine_open;
pub use wine_open::{SHWaitOp_Operate, SignalFileOpen};
// @exports SHWaitOp_Operate SignalFileOpen


mod wine_properties;
pub(crate) use wine_properties::get_temporary_property_for_item;
pub(in crate::misc) use wine_properties::version_string;

// USER32 calls this after removing the HWND from its table. Release the
// notification registrations before dropping COM references, which can
// re-enter the window manager.
pub(crate) fn forget_window_properties(hwnd: usize) {
    notify::forget_window(hwnd);
    wine_appbar::forget(hwnd);
    wine_tray::forget(hwnd);
    wine_properties::forget_window_properties(hwnd);
}
pub use wine_properties::{
    SHGetPropertyStoreForWindow, SHPropStgCreate, SHPropStgReadMultiple, SHPropStgWriteMultiple,
    SHSetTemporaryPropertyForItem,
};
// @exports SHGetPropertyStoreForWindow SHPropStgCreate SHPropStgReadMultiple SHPropStgWriteMultiple
// @exports SHSetTemporaryPropertyForItem

pub use super::shlwapi::assoc::{
    SHAssocEnumHandlers, SHAssocEnumHandlersForProtocolByApplication, SHCreateAssociationRegistration,
};
// @exports SHAssocEnumHandlers SHAssocEnumHandlersForProtocolByApplication SHCreateAssociationRegistration

pub use super::comdlg32::wine_file::GetFileNameFromBrowse;
// @exports GetFileNameFromBrowse

mod view_selection;
pub use view_selection::SHOpenFolderAndSelectItems;
// @exports SHOpenFolderAndSelectItems

mod wine_com;
pub(crate) use wine_com::SHIsExpandableFolder;
pub use wine_com::SHIsBadInterfacePtr;
// @exports SHIsBadInterfacePtr
pub use wine_com::{
    CDefFolderMenu_Create2, SHCreateDefaultContextMenu,
    CIDLData_CreateFromIDArray, DllGetClassObject, SHBindToFolderIDListParent, SHBindToObject, SHBindToParent,
    SHCoCreateInstance, SHCreateQueryCancelAutoPlayMoniker, SHCreateShellFolderView,
    SHCreateShellFolderViewEx, SHDoDragDrop, SHGetDataFromIDListA,
    SHGetDataFromIDListW, SHGetDesktopFolder, SHGetRealIDL, SHShellFolderView_Message,
};
// @exports CDefFolderMenu_Create2 SHCreateDefaultContextMenu
// @exports CIDLData_CreateFromIDArray DllGetClassObject SHBindToFolderIDListParent SHBindToObject SHBindToParent
// @exports SHCoCreateInstance SHCreateQueryCancelAutoPlayMoniker SHCreateShellFolderView
// @exports SHCreateShellFolderViewEx SHDoDragDrop SHGetDataFromIDListA
// @exports SHGetDataFromIDListW SHGetDesktopFolder SHGetRealIDL SHShellFolderView_Message

mod wine_icons;
pub(super) use wine_icons::SHMapIDListToImageListIndexAsync;
pub(crate) use wine_icons::{builtin_icon_index, extract_builtin_icons};
pub use wine_icons::{
    DuplicateIcon, ExtractAssociatedIconA, ExtractAssociatedIconExA, ExtractAssociatedIconExW,
    ExtractAssociatedIconW, ExtractIconA, ExtractIconExA, ExtractIconExW, ExtractIconW,
    DAD_AutoScroll, DAD_DragEnterEx, DAD_DragLeave, DAD_DragMove, DAD_SetDragImage,
    DAD_SetDragImageFromListView, DAD_ShowDragImage,
    PickIconDlg, Printer_LoadIconsW, SHCreateFileExtractIconW, SHDefExtractIconA, SHDefExtractIconW,
    SHGetIconOverlayIndexA, SHGetIconOverlayIndexW, SHGetImageList, SHGetStockIconInfo,
    SHHandleUpdateImage, SHLoadNonloadedIconOverlayIdentifiers, SHMapPIDLToSystemImageListIndex,
    SHUpdateImageA, SHUpdateImageW,
    Shell_GetCachedImageIndexA, Shell_GetCachedImageIndexW, Shell_GetImageLists,
};
// @exports PickIconDlg
// @exports DAD_AutoScroll DAD_DragEnterEx DAD_DragLeave DAD_DragMove DAD_SetDragImage DAD_SetDragImageFromListView DAD_ShowDragImage
// @exports SHCreateFileExtractIconW SHGetIconOverlayIndexA SHGetIconOverlayIndexW SHHandleUpdateImage
// @exports SHLoadNonloadedIconOverlayIdentifiers SHMapPIDLToSystemImageListIndex SHUpdateImageA SHUpdateImageW
// @exports DuplicateIcon ExtractAssociatedIconA ExtractAssociatedIconExA ExtractAssociatedIconExW
// @exports ExtractAssociatedIconW ExtractIconA ExtractIconExA ExtractIconExW ExtractIconW
// @exports Printer_LoadIconsW SHDefExtractIconA SHDefExtractIconW SHGetImageList SHGetStockIconInfo
// @exports Shell_GetCachedImageIndexA Shell_GetCachedImageIndexW Shell_GetImageLists

mod wine_edit;
pub use wine_edit::SHLimitInputEdit;
// @exports SHLimitInputEdit

mod wine_mappings;
pub use wine_mappings::SHFreeNameMappings;
// @exports SHFreeNameMappings

mod wine_paths;
pub(in crate::misc) use wine_paths::{PathProcessCommand, Win32CreateDirectory};
pub(crate) use wine_paths::{accessible, checked_units, registry_default, registry_string};
pub(in crate::misc) use wine_paths::checked_host;
pub use wine_paths::{
    FindExecutableA, FindExecutableW, SHEvaluateSystemCommandTemplate,
    CheckEscapesA, CheckEscapesW, DriveType, IsNetDrive, PathGetShortPath, PathQualify, PathResolve,
    RealDriveType, SHValidateUNC,
    SHGetNewLinkInfoA, SHGetNewLinkInfoW, SHPathPrepareForWriteA, SHPathPrepareForWriteW,
    SheChangeDirA, SheChangeDirExA, SheChangeDirExW, SheChangeDirW, SheGetDirA, SheGetDirW,
    Win32DeleteFile,
};
// @exports FindExecutableA FindExecutableW SHEvaluateSystemCommandTemplate
// @exports CheckEscapesA CheckEscapesW DriveType IsNetDrive PathGetShortPath PathQualify PathResolve
// @exports RealDriveType SHValidateUNC
// @exports SHGetNewLinkInfoA SHGetNewLinkInfoW SHPathPrepareForWriteA SHPathPrepareForWriteW
// @exports SheChangeDirA SheChangeDirExA SheChangeDirExW SheChangeDirW SheGetDirA SheGetDirW Win32DeleteFile

mod dataobject;
mod dropfiles;
// @exports SHCreateShellItemArrayFromDataObject SHGetItemFromDataObject SHCreateDataObject
pub use dataobject::{
    SHCreateShellItemArrayFromDataObject,
    SHGetItemFromDataObject,
    SHCreateDataObject,
};
mod items;
// @exports SHCreateItemWithParent SHCreateShellItemArray SHCreateShellItemArrayFromIDLists SHCreateShellItemArrayFromShellItem
pub use items::{
    SHCreateItemWithParent,
    SHCreateShellItemArray,
    SHCreateShellItemArrayFromIDLists,
    SHCreateShellItemArrayFromShellItem,
};

pub unsafe extern "win64" fn DragQueryFileA(h: HANDLE, i: u32, buf: *mut u8, n: u32) -> u32 {
    dropfiles::ansi(h, i, buf, n)
}

pub unsafe extern "win64" fn DragQueryFileW(h: HANDLE, i: u32, buf: *mut u16, n: u32) -> u32 {
    dropfiles::wide(h, i, buf, n)
}

pub unsafe extern "win64" fn DragAcceptFiles(hwnd: HWND, accept: BOOL) {
    use crate::user32::window::{GetWindowLongW, IsWindow, SetWindowLongW};
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_ACCEPTFILES: i32 = 0x10;
    if IsWindow(hwnd) != FALSE {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let updated = if accept != FALSE { style | WS_EX_ACCEPTFILES } else { style & !WS_EX_ACCEPTFILES };
        if style != updated {
            SetWindowLongW(hwnd, GWL_EXSTYLE, updated);
        }
    }
}

pub unsafe extern "win64" fn DragFinish(hdrop: HANDLE) {
    crate::kernel32::memory::GlobalFree(hdrop);
}

pub unsafe extern "win64" fn DragQueryPoint(hdrop: HANDLE, pt: *mut i32) -> BOOL {
    dropfiles::point(hdrop, pt)
}

pub unsafe extern "win64" fn SHGetSpecialFolderPathA(
    hwnd: HWND,
    path: *mut u8,
    csidl: i32,
    create: BOOL,
) -> BOOL {
    let flags = if create != 0 { csidl | 0x8000 } else { csidl };
    (SHGetFolderPathA(hwnd, flags, std::ptr::null_mut(), 0, path) == S_OK) as BOOL
}

// ---------------------------------------------------------------------------
// `SHGetFileInfoA` / `SHGetFileInfoW`
// ---------------------------------------------------------------------------

const SHGFI_PIDL: u32 = 0x0000_0008;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x0000_0010;
const SHGFI_DISPLAYNAME: u32 = 0x0000_0200;
const SHGFI_TYPENAME: u32 = 0x0000_0400;
const SHGFI_ATTRIBUTES: u32 = 0x0000_0800;
const SHGFI_EXETYPE: u32 = 0x0000_2000;
const SHGFI_ICON: u32 = 0x0000_0100;
const SHGFI_ICONLOCATION: u32 = 0x0000_1000;
const SHGFI_SYSICONINDEX: u32 = 0x0000_4000;
const SHGFI_ATTR_SPECIFIED: u32 = 0x0002_0000;

const SFGAO_CANCOPY: u32 = 0x0000_0001;
const SFGAO_CANMOVE: u32 = 0x0000_0002;
const SFGAO_CANLINK: u32 = 0x0000_0004;
const SFGAO_DROPTARGET: u32 = 0x0000_0100;
const SFGAO_CANRENAME: u32 = 0x0000_0010;
const SFGAO_CANDELETE: u32 = 0x0000_0020;
const SFGAO_HASPROPSHEET: u32 = 0x0000_0040;
const SFGAO_READONLY: u32 = 0x0004_0000;
const SFGAO_HIDDEN: u32 = 0x0008_0000;
const SFGAO_FILESYSANCESTOR: u32 = 0x1000_0000;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
const SFGAO_HASSUBFOLDER: u32 = 0x8000_0000;

#[repr(C)]
struct SHFILEINFOA {
    h_icon: usize,
    i_icon: i32,
    dw_attributes: u32,
    sz_display_name: [u8; 260],
    sz_type_name: [u8; 80],
}
const _: () = assert!(std::mem::size_of::<SHFILEINFOA>() == 360);

#[repr(C)]
struct SHFILEINFOW {
    h_icon: usize,
    i_icon: i32,
    dw_attributes: u32,
    sz_display_name: [u16; 260],
    sz_type_name: [u16; 80],
}
const _: () = assert!(std::mem::size_of::<SHFILEINFOW>() == 696);

struct FileInfoResult {
    sfgao: u32,
    display_name: String,
    type_name: String,
    win_attrs: u32,
    ret_val: usize,
}

fn describe_file_type(is_dir: bool, name: &str) -> String {
    if is_dir {
        return "File folder".into();
    }
    if let Some((_, ext)) = name.rsplit_once('.') {
        let up = ext.to_ascii_uppercase();
        return match up.as_str() {
            "EXE" => "Application".into(),
            "DLL" => "Application extension".into(),
            "TXT" => "Text Document".into(),
            "INI" => "Configuration settings".into(),
            "BAT" | "CMD" => "Windows Batch File".into(),
            "LNK" => "Shortcut".into(),
            "" => "File".into(),
            other => format!("{other} File"),
        };
    }
    "File".into()
}

fn display_name_for_win_path(win_path: &str) -> String {
    let trimmed = win_path.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return format!("Local Disk ({})", trimmed.to_ascii_uppercase());
    }
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(win_path)
        .to_string()
}

fn detect_pe_exetype(host_path: &Path) -> usize {
    let Ok(bytes) = std::fs::read(host_path) else {
        return 0;
    };
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return 0;
    }
    let pe_off = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
    if bytes.len() >= pe_off + 4 && &bytes[pe_off..pe_off + 4] == b"PE\0\0" {
        // Low word 'PE' (0x4550); high word 0x0004 for Windows GUI, 0x0000 for console.
        let subsystem = if bytes.len() >= pe_off + 0x5E {
            u16::from_le_bytes(bytes[pe_off + 0x5C..pe_off + 0x5E].try_into().unwrap())
        } else {
            3
        };
        let hi: usize = if subsystem == 2 { 0x0004 } else { 0 };
        (hi << 16) | 0x4550
    } else {
        0
    }
}

// Wine 12 shlfolder.c: drives have their own capability mask. In particular,
// a non-CD drive can be renamed but cannot be copied, moved or deleted.
fn drive_attributes(drive_type: u32) -> u32 {
    let common = SFGAO_HASSUBFOLDER
        | SFGAO_FILESYSTEM
        | SFGAO_FOLDER
        | SFGAO_FILESYSANCESTOR
        | SFGAO_DROPTARGET
        | SFGAO_HASPROPSHEET
        | SFGAO_CANLINK;
    if drive_type == 5 { common } else { common | SFGAO_CANRENAME } // DRIVE_CDROM
}

fn query_file_info(
    win_path: &str,
    file_attrs: u32,
    flags: u32,
    requested_mask: u32,
) -> Option<FileInfoResult> {
    let use_attrs = (flags & SHGFI_USEFILEATTRIBUTES) != 0;
    let display_name = display_name_for_win_path(win_path);

    let (win_attrs, host_path_opt, has_subfolder) = if use_attrs {
        (file_attrs, None, false)
    } else {
        let host = crate::path::to_host(win_path)?;
        let meta = std::fs::metadata(&host).ok()?;
        let fname = host
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_name.clone());
        let attrs = crate::kernel32::file::meta_attrs(&meta, &fname);
        let sub = if meta.is_dir() {
            std::fs::read_dir(&host)
                .ok()
                .map(|rd| {
                    rd.filter_map(|e| e.ok()).any(|e| {
                        !crate::path::is_host_private_keystore_path(&e.path())
                            && e.file_type().is_ok_and(|ft| ft.is_dir())
                    })
                })
                .unwrap_or(false)
        } else {
            false
        };
        (attrs, Some(host), sub)
    };

    let is_dir = (win_attrs & crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY) != 0;
    let is_ro = (win_attrs & crate::kernel32::file::FILE_ATTRIBUTE_READONLY) != 0;
    let is_hidden = (win_attrs & crate::kernel32::file::FILE_ATTRIBUTE_HIDDEN) != 0;

    let mut sfgao = SFGAO_FILESYSTEM
        | SFGAO_CANCOPY
        | SFGAO_CANMOVE
        | SFGAO_CANRENAME
        | SFGAO_CANDELETE
        | SFGAO_HASPROPSHEET;
    if is_dir {
        sfgao |= SFGAO_FOLDER | SFGAO_FILESYSANCESTOR;
        if has_subfolder {
            sfgao |= SFGAO_HASSUBFOLDER;
        }
    }
    if is_ro {
        sfgao |= SFGAO_READONLY;
    }
    if is_hidden {
        sfgao |= SFGAO_HIDDEN;
    }
    if let [drive, b':', b'\\' | b'/'] = win_path.as_bytes() {
        if drive.is_ascii_alphabetic() {
            let root = [*drive as u16, b':' as u16, b'\\' as u16, 0];
            sfgao = drive_attributes(unsafe { crate::kernel32::file::GetDriveTypeW(root.as_ptr()) });
        }
    }
    if (flags & SHGFI_ATTR_SPECIFIED) != 0 {
        sfgao &= requested_mask;
    }

    let type_name = describe_file_type(is_dir, &display_name);
    let ret_val = if (flags & SHGFI_EXETYPE) != 0 {
        host_path_opt.as_deref().map(detect_pe_exetype).unwrap_or(0)
    } else {
        1
    };

    Some(FileInfoResult {
        sfgao,
        display_name,
        type_name,
        win_attrs,
        ret_val,
    })
}

// The forwarded kernel32 functions write through typed pointers. Stage the
// counters locally so a packed guest ULARGE_INTEGER is valid here too.
pub unsafe extern "win64" fn SHGetDiskFreeSpaceExW(
    dir: LPCWSTR,
    available: *mut u64,
    total: *mut u64,
    free: *mut u64,
) -> BOOL {
    let (mut a, mut t, mut f) = (0, 0, 0);
    let result = crate::kernel32::file::GetDiskFreeSpaceExW(dir, &mut a, &mut t, &mut f);
    if result != FALSE {
        for (dst, value) in [(available, a), (total, t), (free, f)] {
            if !dst.is_null() {
                dst.write_unaligned(value);
            }
        }
    }
    result
}

pub unsafe extern "win64" fn SHGetDiskFreeSpaceExA(
    dir: LPCSTR,
    available: *mut u64,
    total: *mut u64,
    free: *mut u64,
) -> BOOL {
    let wide = crate::strings::from_ansi_opt(dir).map(|s| crate::strings::to_wide_z(&s));
    SHGetDiskFreeSpaceExW(wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()), available, total, free)
}

// Validate only the bytes the caller offered and this structure owns.
// dwAttributes is input only for SHGFI_ATTR_SPECIFIED. Other callers can
// supply a completely uninitialized output structure.
unsafe fn clear_file_info<T>(dst: *mut u8, cb: u32, flags: u32) -> Option<u32> {
    let len = (cb as usize).min(std::mem::size_of::<T>());
    if dst.is_null() || len == 0 {
        return Some(0);
    }
    if !accessible(dst, len, true) {
        return None;
    }
    let mask = if len >= 16 && flags & SHGFI_ATTR_SPECIFIED != 0 {
        dst.add(12).cast::<u32>().read_unaligned()
    } else {
        0
    };
    std::ptr::write_bytes(dst, 0, len);
    Some(mask)
}

pub unsafe extern "win64" fn SHGetFileInfoA(
    path: LPCSTR,
    file_attrs: u32,
    sfi: *mut u8,
    cb_file_info: u32,
    flags: u32,
) -> usize {
    let Some(requested_mask) = clear_file_info::<SHFILEINFOA>(sfi, cb_file_info, flags) else {
        return 0;
    };
    if path.is_null() {
        return 0;
    }
    let win_path = if flags & SHGFI_PIDL != 0 {
        let Some(decoded) = read_pidl_bytes(path.cast()).and_then(|b| decode_pidl_bytes_to_path(&b)) else {
            return 0;
        };
        decoded
    } else {
        let Ok(units) = checked_units(path, 32768) else { return 0 };
        if units.len() == 32768 {
            return 0;
        }
        String::from_utf8_lossy(&units).into_owned()
    };
    let Some(info) = query_file_info(&win_path, file_attrs, flags, requested_mask) else {
        return 0;
    };
    if !sfi.is_null() {
        if cb_file_info >= 16 && (flags & SHGFI_ATTRIBUTES) != 0 {
            std::ptr::write_unaligned(sfi.add(12) as *mut u32, info.sfgao);
        }
        if cb_file_info >= 276 && (flags & SHGFI_DISPLAYNAME) != 0 {
            crate::strings::write_ansi_trunc(&info.display_name, sfi.add(16), 260);
        }
        if cb_file_info >= 356 && (flags & SHGFI_TYPENAME) != 0 {
            crate::strings::write_ansi_trunc(&info.type_name, sfi.add(276), 80);
        }
    }
    if flags & (SHGFI_ICON | SHGFI_ICONLOCATION | SHGFI_SYSICONINDEX) != 0 && flags & SHGFI_EXETYPE == 0 {
        return wine_icons::file_info_icons(&win_path, info.win_attrs, flags, sfi, cb_file_info, false);
    }
    info.ret_val
}

pub unsafe extern "win64" fn SHGetFileInfoW(
    path: LPCWSTR,
    file_attrs: u32,
    shfi: *mut u8,
    cb_file_info: u32,
    flags: u32,
) -> usize {
    let Some(requested_mask) = clear_file_info::<SHFILEINFOW>(shfi, cb_file_info, flags) else {
        return 0;
    };
    if path.is_null() {
        return 0;
    }
    let win_path = if flags & SHGFI_PIDL != 0 {
        let Some(decoded) = read_pidl_bytes(path.cast()).and_then(|b| decode_pidl_bytes_to_path(&b)) else {
            return 0;
        };
        decoded
    } else {
        let Ok(units) = checked_units(path, 32768) else { return 0 };
        if units.len() == 32768 {
            return 0;
        }
        String::from_utf16_lossy(&units)
    };
    let Some(info) = query_file_info(&win_path, file_attrs, flags, requested_mask) else {
        return 0;
    };
    if !shfi.is_null() {
        if cb_file_info >= 16 && (flags & SHGFI_ATTRIBUTES) != 0 {
            std::ptr::write_unaligned(shfi.add(12) as *mut u32, info.sfgao);
        }
        if cb_file_info >= 536 && (flags & SHGFI_DISPLAYNAME) != 0 {
            crate::strings::write_wide_z(shfi.add(16).cast(), 260, &info.display_name);
        }
        if cb_file_info >= 696 && (flags & SHGFI_TYPENAME) != 0 {
            crate::strings::write_wide_z(shfi.add(536).cast(), 80, &info.type_name);
        }
    }
    if flags & (SHGFI_ICON | SHGFI_ICONLOCATION | SHGFI_SYSICONINDEX) != 0 && flags & SHGFI_EXETYPE == 0 {
        return wine_icons::file_info_icons(&win_path, info.win_attrs, flags, shfi, cb_file_info, true);
    }
    info.ret_val
}

pub unsafe extern "win64" fn Shell_NotifyIconW(msg: u32, data: *mut u8) -> BOOL {
    wine_tray::notify(msg, data, true)
}

pub unsafe extern "win64" fn Shell_NotifyIconA(msg: u32, data: *mut u8) -> BOOL {
    wine_tray::notify(msg, data, false)
}

pub unsafe extern "win64" fn SHQueryUserNotificationState(state: *mut u32) -> HRESULT {
    if state.is_null() {
        return E_INVALIDARG;
    }
    // QUNS_ACCEPTS_NOTIFICATIONS = 5
    std::ptr::write_unaligned(state, 5);
    S_OK
}

pub unsafe extern "win64" fn SHCreateDirectory(hwnd: HWND, path: LPCWSTR) -> i32 {
    SHCreateDirectoryExW(hwnd, path, std::ptr::null_mut())
}

pub unsafe extern "win64" fn SHCreateDirectoryExW(_hwnd: HWND, path: LPCWSTR, _sec: *mut c_void) -> i32 {
    if path.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    let w = from_wide(path);
    match crate::path::to_host(&w) {
        Some(h) => {
            if h.is_dir() {
                return err::ERROR_ALREADY_EXISTS as i32;
            }
            if h.exists() {
                return 80; // ERROR_FILE_EXISTS
            }
            match std::fs::create_dir_all(&h) {
                Ok(()) => {
                    notify::created(&h, true);
                    0
                }
                Err(_) => err::ERROR_ACCESS_DENIED as i32,
            }
        }
        None => err::ERROR_PATH_NOT_FOUND as i32,
    }
}

pub unsafe extern "win64" fn SHCreateDirectoryExA(_hwnd: HWND, path: LPCSTR, _sec: *mut c_void) -> i32 {
    if path.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    let a = crate::strings::from_ansi(path);
    match crate::path::to_host(&a) {
        Some(h) => {
            if h.is_dir() {
                return err::ERROR_ALREADY_EXISTS as i32;
            }
            if h.exists() {
                return 80; // ERROR_FILE_EXISTS
            }
            match std::fs::create_dir_all(&h) {
                Ok(()) => {
                    notify::created(&h, true);
                    0
                }
                Err(_) => err::ERROR_ACCESS_DENIED as i32,
            }
        }
        None => err::ERROR_PATH_NOT_FOUND as i32,
    }
}

mod notify;
pub(in crate::misc) use notify::WorkerSubscription;
mod shell196;
pub use shell196::{SHChangeNotifyReceive, SHChangeRegistrationReceive};
// @exports SHChangeNotifyReceive SHChangeRegistrationReceive
pub(crate) use notify::deregister_window;
pub use notify::SHChangeNotifySuspendResume;
// @exports SHChangeNotifySuspendResume
pub use notify::{
    SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotify,
    SHChangeNotifyDeregister, SHChangeNotifyRegister,
};
// @exports SHChangeNotification_Lock SHChangeNotification_Unlock SHChangeNotify
// @exports SHChangeNotifyDeregister SHChangeNotifyRegister

// Wine shcore/main.c stores the explicit AppID with process parameters.
// Preserve UTF-16 code units and hand each caller an independent task allocation.
static EXPLICIT_APP_ID: std::sync::Mutex<Option<Vec<u16>>> = std::sync::Mutex::new(None);

pub unsafe extern "win64" fn SetCurrentProcessExplicitAppUserModelID(id: LPCWSTR) -> HRESULT {
    if id.is_null() {
        return E_INVALIDARG;
    }
    const MAX_CHARS: usize = 130 - 3; // APPLICATION_USER_MODEL_ID_MAX_LENGTH - 3
    let value = crate::strings::read_wide_units_z(id, MAX_CHARS + 1);
    if value.len() > MAX_CHARS {
        return E_INVALIDARG;
    }
    *EXPLICIT_APP_ID.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
    S_OK
}

pub unsafe extern "win64" fn GetCurrentProcessExplicitAppUserModelID(out: *mut LPWSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(std::ptr::null_mut());
    let Some(value) = EXPLICIT_APP_ID.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        return E_FAIL;
    };
    let dst = super::ole32::CoTaskMemAlloc((value.len() + 1) * 2).cast::<u16>();
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    write_u16_z(dst, &value, value.len() + 1);
    out.write_unaligned(dst);
    S_OK
}

// DoEnvironmentSubst packs the length including NUL into the low word and
// success into the high word. Wine accepts an exact fit only for the W form.
pub unsafe extern "win64" fn DoEnvironmentSubstW(buf: LPWSTR, cap: u32) -> u32 {
    use crate::kernel32::process::ExpandEnvironmentStringsW;
    let fail = cap & 0xffff;
    if buf.is_null() || cap == 0 || cap >= i32::MAX as u32 {
        return fail;
    }
    let needed = ExpandEnvironmentStringsW(buf, std::ptr::null_mut(), 0);
    if needed == 0 || needed > cap {
        return fail;
    }
    let mut expanded = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(buf, expanded.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return fail;
    }
    std::ptr::copy_nonoverlapping(expanded.as_ptr().cast::<u8>(), buf.cast(), written as usize * 2);
    0x10000 | (written & 0xffff)
}

pub unsafe extern "win64" fn DoEnvironmentSubstA(buf: LPSTR, cap: u32) -> u32 {
    use crate::kernel32::process::ExpandEnvironmentStringsA;
    let fail = cap & 0xffff;
    if buf.is_null() || cap == 0 {
        return fail;
    }
    // The ANSI sizing call includes one extra byte beyond the NUL. Use
    // the successful call's actual length for Wine's strict fit check.
    let needed = ExpandEnvironmentStringsA(buf, std::ptr::null_mut(), 0);
    if needed == 0 || needed > cap {
        return fail;
    }
    let mut expanded = vec![0u8; needed as usize];
    let written = ExpandEnvironmentStringsA(buf, expanded.as_mut_ptr(), needed);
    if written == 0 || written >= needed {
        return fail;
    }
    std::ptr::copy_nonoverlapping(expanded.as_ptr(), buf, written as usize);
    0x10000 | (written & 0xffff)
}

// ---------------------------------------------------------------------------
// `SHFileOperationA` / `SHFileOperationW`
// ---------------------------------------------------------------------------

const FO_MOVE: u32 = 1;
const FO_COPY: u32 = 2;
const FO_DELETE: u32 = 3;
const FO_RENAME: u32 = 4;

const FOF_MULTIDESTFILES: u16 = 0x0001;
const FOF_ALLOWUNDO: u16 = 0x0040;
const FOF_FILESONLY: u16 = 0x0080;
const DE_OPCANCELLED: i32 = 0x75;
const FOF_NORECURSION: u16 = 0x1000;

#[repr(C)]
struct SHFILEOPSTRUCTW {
    hwnd: HWND,
    w_func: u32,
    p_from: LPCWSTR,
    p_to: LPCWSTR,
    f_flags: u16,
    f_any_operations_aborted: BOOL,
    h_name_mappings: *mut c_void,
    lpsz_progress_title: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<SHFILEOPSTRUCTW>() == 56);

#[repr(C)]
struct SHFILEOPSTRUCTA {
    hwnd: HWND,
    w_func: u32,
    p_from: LPCSTR,
    p_to: LPCSTR,
    f_flags: u16,
    f_any_operations_aborted: BOOL,
    h_name_mappings: *mut c_void,
    lpsz_progress_title: LPCSTR,
}
const _: () = assert!(std::mem::size_of::<SHFILEOPSTRUCTA>() == 56);

fn io_err_win32(e: &std::io::Error) -> i32 {
    e.raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_ACCESS_DENIED) as i32
}

/// Resolve a Windows source spec (supporting `*`/`?` wildcards in the final
/// component) strictly inside `crate::path::to_host`.
fn expand_win_source(win_spec: &str, files_only: bool) -> Result<Vec<PathBuf>, i32> {
    let norm = win_spec.replace('/', "\\");
    let (dir_part, base_part) = match norm.rsplit_once('\\') {
        Some((d, b)) => (d, b),
        None => ("", norm.as_str()),
    };
    if base_part.contains('*') || base_part.contains('?') {
        let dir_win = if dir_part.is_empty() {
            crate::path::cwd()
        } else if dir_part.len() == 2 && dir_part.as_bytes()[1] == b':' {
            format!("{dir_part}\\")
        } else {
            dir_part.to_string()
        };
        let host_dir = crate::path::to_host(&dir_win).ok_or(err::ERROR_PATH_NOT_FOUND as i32)?;
        let rd = std::fs::read_dir(&host_dir).map_err(|e| io_err_win32(&e))?;
        let mut matches = Vec::new();
        for entry in rd.filter_map(|e| e.ok()) {
            let ep = entry.path();
            if crate::path::is_host_private_keystore_path(&ep) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if crate::kernel32::file::wildcard_match(base_part, &name) {
                if files_only && entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    continue;
                }
                matches.push(ep);
            }
        }
        if matches.is_empty() {
            return Err(err::ERROR_FILE_NOT_FOUND as i32);
        }
        Ok(matches)
    } else {
        let host = crate::path::to_host(win_spec).ok_or(err::ERROR_PATH_NOT_FOUND as i32)?;
        if crate::path::is_host_private_keystore_path(&host) {
            return Err(err::ERROR_ACCESS_DENIED as i32);
        }
        if std::fs::symlink_metadata(&host).is_err() {
            return Err(err::ERROR_FILE_NOT_FOUND as i32);
        }
        Ok(vec![host])
    }
}

fn copy_entry(src: &Path, dst: &Path, no_recursion: bool, files_only: bool) -> Result<(), i32> {
    if crate::path::is_host_private_keystore_path(src) || crate::path::is_protected_host_write(dst) {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    let meta = std::fs::symlink_metadata(src).map_err(|e| io_err_win32(&e))?;
    if meta.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    if meta.is_dir() {
        if files_only {
            return Ok(());
        }
        if !no_recursion && crate::path::is_host_private_keystore_ancestor(src) {
            return Err(err::ERROR_ACCESS_DENIED as i32);
        }
        let was_dir = dst.is_dir();
        std::fs::create_dir_all(dst).map_err(|e| io_err_win32(&e))?;
        if !was_dir {
            notify::created(dst, true);
        }
        if !no_recursion {
            for entry in std::fs::read_dir(src).map_err(|e| io_err_win32(&e))? {
                let entry = entry.map_err(|e| io_err_win32(&e))?;
                let sp = entry.path();
                if crate::path::is_host_private_keystore_path(&sp) {
                    return Err(err::ERROR_ACCESS_DENIED as i32);
                }
                let dp = dst.join(entry.file_name());
                copy_entry(&sp, &dp, false, files_only)?;
            }
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_err_win32(&e))?;
        }
        std::fs::copy(src, dst).map_err(|e| io_err_win32(&e))?;
        notify::created(dst, false);
        Ok(())
    }
}

fn delete_entry(src: &Path, no_recursion: bool, files_only: bool) -> Result<(), i32> {
    if crate::path::is_protected_host_remove_or_rename(src) {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    let meta = std::fs::symlink_metadata(src).map_err(|e| io_err_win32(&e))?;
    if meta.is_dir() {
        if files_only {
            return Ok(());
        }
        if no_recursion {
            std::fs::remove_dir(src).map_err(|e| io_err_win32(&e))?;
        } else {
            std::fs::remove_dir_all(src).map_err(|e| io_err_win32(&e))?;
        }
    } else {
        std::fs::remove_file(src).map_err(|e| io_err_win32(&e))?;
    }
    notify::removed(src, meta.is_dir());
    Ok(())
}

fn move_entry(src: &Path, dst: &Path, no_recursion: bool, files_only: bool) -> Result<(), i32> {
    if crate::path::is_protected_host_remove_or_rename(src)
        || crate::path::is_protected_host_remove_or_rename(dst)
    {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    let meta = std::fs::symlink_metadata(src).map_err(|e| io_err_win32(&e))?;
    if meta.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    if meta.is_dir() && files_only {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err_win32(&e))?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => {
            notify::renamed(src, dst, meta.is_dir());
            Ok(())
        }
        Err(_) => {
            copy_entry(src, dst, no_recursion, files_only)?;
            delete_entry(src, no_recursion, files_only)?;
            Ok(())
        }
    }
}

fn execute_file_op(w_func: u32, from_list: &[String], to_list: &[String], flags: u16) -> i32 {
    if from_list.is_empty() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    let multi_dest = (flags & FOF_MULTIDESTFILES) != 0;
    let files_only = (flags & FOF_FILESONLY) != 0;
    let no_recursion = (flags & FOF_NORECURSION) != 0;

    match w_func {
        FO_DELETE if flags & FOF_ALLOWUNDO != 0 => {
            // The Windows contract requests the Recycle Bin. There is
            // no guest recycler. Abort before changing any source.
            log::warn!("SHFileOperation: cannot recycle files on this volume");
            DE_OPCANCELLED
        }
        FO_DELETE => {
            for spec in from_list {
                let sources = match expand_win_source(spec, files_only) {
                    Ok(v) => v,
                    Err(e) => return e,
                };
                for src in sources {
                    if let Err(e) = delete_entry(&src, no_recursion, files_only) {
                        return e;
                    }
                }
            }
            0
        }
        FO_RENAME => {
            if from_list.len() != 1 || to_list.len() != 1 {
                return err::ERROR_INVALID_PARAMETER as i32;
            }
            let Some(src) = crate::path::to_host(&from_list[0]) else {
                return err::ERROR_PATH_NOT_FOUND as i32;
            };
            let Some(dst) = crate::path::to_host(&to_list[0]) else {
                return err::ERROR_PATH_NOT_FOUND as i32;
            };
            if crate::path::is_protected_host_remove_or_rename(&src)
                || crate::path::is_protected_host_remove_or_rename(&dst)
            {
                return err::ERROR_ACCESS_DENIED as i32;
            }
            let Ok(meta) = std::fs::symlink_metadata(&src) else {
                return err::ERROR_FILE_NOT_FOUND as i32;
            };
            if let Some(parent) = dst.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return io_err_win32(&e);
                }
            }
            match std::fs::rename(&src, &dst) {
                Ok(()) => {
                    notify::renamed(&src, &dst, meta.is_dir());
                    0
                }
                Err(e) => io_err_win32(&e),
            }
        }
        FO_COPY | FO_MOVE => {
            if to_list.is_empty() {
                return err::ERROR_INVALID_PARAMETER as i32;
            }
            let mut expanded_sources = Vec::new();
            for spec in from_list {
                match expand_win_source(spec, files_only) {
                    Ok(v) => expanded_sources.extend(v),
                    Err(e) => return e,
                }
            }
            if multi_dest && to_list.len() == expanded_sources.len() {
                for (src, to_win) in expanded_sources.iter().zip(to_list.iter()) {
                    let Some(dst) = crate::path::to_host(to_win) else {
                        return err::ERROR_PATH_NOT_FOUND as i32;
                    };
                    let res = if w_func == FO_COPY {
                        copy_entry(src, &dst, no_recursion, files_only)
                    } else {
                        move_entry(src, &dst, no_recursion, files_only)
                    };
                    if let Err(e) = res {
                        return e;
                    }
                }
                0
            } else {
                let Some(base_dst) = crate::path::to_host(&to_list[0]) else {
                    return err::ERROR_PATH_NOT_FOUND as i32;
                };
                let dst_is_dir = base_dst.is_dir() || expanded_sources.len() > 1;
                if dst_is_dir {
                    if let Err(e) = std::fs::create_dir_all(&base_dst) {
                        return io_err_win32(&e);
                    }
                }
                for src in &expanded_sources {
                    let target = if dst_is_dir {
                        let Some(name) = src.file_name() else {
                            return err::ERROR_INVALID_PARAMETER as i32;
                        };
                        base_dst.join(name)
                    } else {
                        base_dst.clone()
                    };
                    let res = if w_func == FO_COPY {
                        copy_entry(src, &target, no_recursion, files_only)
                    } else {
                        move_entry(src, &target, no_recursion, files_only)
                    };
                    if let Err(e) = res {
                        return e;
                    }
                }
                0
            }
        }
        _ => err::ERROR_INVALID_PARAMETER as i32,
    }
}

unsafe fn shell_file_operation(op: *mut u8, wide: bool) -> i32 {
    if op.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    if let Some(result) = wine_mappings::file_operation(op, wide) {
        return result;
    }
    // Both variants have the same Win64 field offsets. The parser casts
    // the raw pointer back to bytes before any arithmetic for ANSI callers.
    let s = op.cast::<SHFILEOPSTRUCTW>();
    let action = std::ptr::addr_of!((*s).w_func).read_unaligned();
    let flags = std::ptr::addr_of!((*s).f_flags).read_unaligned();
    let from = std::ptr::addr_of!((*s).p_from).read_unaligned();
    let lists = wine_mappings::paths(from, wide).and_then(|from_list| {
        let to_list = if action == FO_DELETE {
            Vec::new()
        } else {
            let to = std::ptr::addr_of!((*s).p_to).read_unaligned();
            wine_mappings::paths(to, wide)?
        };
        Ok((from_list, to_list))
    });
    let (result, aborted) = match lists {
        Ok((from, to)) => {
            let result = execute_file_op(action, &from, &to, flags);
            (result, result == DE_OPCANCELLED)
        }
        Err(code) => (code as i32, true),
    };
    // Notifications can call the guest and invalidate the request.
    let out = std::ptr::addr_of_mut!((*s).f_any_operations_aborted);
    if !accessible(s, 1, false) || !accessible(out, 1, true) {
        return err::ERROR_NOACCESS as i32;
    }
    out.write_unaligned(aborted as BOOL);
    result
}

pub unsafe extern "win64" fn SHFileOperationW(op: *mut u8) -> i32 {
    shell_file_operation(op, true)
}

pub unsafe extern "win64" fn SHFileOperationA(op: *mut u8) -> i32 {
    shell_file_operation(op, false)
}

pub unsafe extern "win64" fn SHGetSpecialFolderPathW(
    hwnd: HWND,
    path: *mut u16,
    csidl: i32,
    create: BOOL,
) -> BOOL {
    let flags = if create != 0 { 0x8000 } else { 0 };
    (SHGetFolderPathW(hwnd, csidl | flags, std::ptr::null_mut(), 0, path) == S_OK) as BOOL
}

pub unsafe extern "win64" fn SHGetPropertyStoreFromParsingName(
    path: LPCWSTR,
    bind_ctx: *mut c_void,
    flags: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    wine_properties::store_from_parsing_name(path, bind_ctx, flags, riid, ppv)
}

pub unsafe extern "win64" fn IsUserAnAdmin() -> BOOL {
    TRUE
}

fn path_root_prefix_len(s: &str) -> usize {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b.get(2) == Some(&b'\\') {
            3
        } else {
            2
        }
    } else if b.starts_with(b"\\\\") {
        2
    } else if b.starts_with(b"\\") {
        1
    } else {
        0
    }
}

fn path_remove_file_spec_str(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let root_len = path_root_prefix_len(s);
    if s.len() <= root_len {
        return None;
    }
    let rest = &s[root_len..];
    let new_len = if let Some(rel_bs) = rest.rfind('\\') {
        let mut cut = root_len + rel_bs;
        // If the character right before a trailing/mid backslash is also a backslash
        // (e.g. `C:\a\\b` -> `C:\a`), collapse one doubled separator without crossing root.
        if cut > root_len && cut < s.len() - 1 && s.as_bytes()[cut - 1] == b'\\' {
            cut -= 1;
        }
        cut.max(root_len)
    } else {
        root_len
    };
    (new_len < s.len()).then_some(new_len)
}

const MAX_PATH_CHARS: usize = 260;

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathIsUNCServerShareW`, LGPL-2.1-or-later).
fn is_unc_server_share_u16(s: &[u16]) -> bool {
    if s.len() < 2 || s[0] != b'\\' as u16 || s[1] != b'\\' as u16 {
        return false;
    }
    let mut seen_slash = false;
    for &ch in &s[2..] {
        if ch == b'\\' as u16 {
            if seen_slash {
                return false;
            }
            seen_slash = true;
        }
    }
    seen_slash
}

fn is_drive_spec_u16(s: &[u16]) -> bool {
    s.len() >= 2 && s[0] < 0x80 && (s[0] as u8).is_ascii_alphabetic() && s[1] == b':' as u16
}

fn is_unc_u16(s: &[u16]) -> bool {
    s.len() >= 2 && s[0] == b'\\' as u16 && s[1] == b'\\' as u16 && s.get(2).copied() != Some(b'?' as u16)
}

fn is_relative_u16(s: &[u16]) -> bool {
    if s.is_empty() {
        return true;
    }
    !(s[0] == b'\\' as u16 || (s.len() >= 2 && s[1] == b':' as u16))
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCanonicalizeW`, LGPL-2.1-or-later).
fn canonicalize_u16(src: &[u16]) -> Option<Vec<u16>> {
    if src.len() >= MAX_PATH_CHARS {
        return None;
    }
    if src.is_empty() {
        return Some(vec![b'\\' as u16]);
    }
    let mut dst: Vec<u16> = Vec::with_capacity(src.len() + 2);
    let mut i = 0usize;

    // Copy path root.
    if src[0] == b'\\' as u16 {
        dst.push(b'\\' as u16);
        i = 1;
    } else if src.len() >= 2 && src[1] == b':' as u16 {
        dst.push(src[0]);
        dst.push(src[1]);
        i = 2;
        if src.get(i) == Some(&(b'\\' as u16)) {
            dst.push(b'\\' as u16);
            i += 1;
        }
    }

    while i < src.len() {
        if src[i] == b'.' as u16 {
            if src.get(i + 1) == Some(&(b'\\' as u16))
                && (i == 0 || src[i - 1] == b'\\' as u16 || src[i - 1] == b':' as u16)
            {
                // Skip `.\`
                i += 2;
                continue;
            } else if src.get(i + 1) == Some(&(b'.' as u16))
                && !dst.is_empty()
                && dst[dst.len() - 1] == b'\\' as u16
            {
                let mut d = dst.len();
                if d > 1 && dst[d - 1] == b'\\' as u16 && (dst[d - 2] != b'\\' as u16 || d > 2) {
                    if dst[d - 2] == b':' as u16 && (d > 3 || dst[d - 3] == b':' as u16) {
                        d -= 2;
                        while d > 0 && dst[d] != b'\\' as u16 {
                            d -= 1;
                        }
                        if dst[d] == b'\\' as u16 {
                            d += 1;
                        } else {
                            d = 0;
                        }
                    } else if dst[d - 2] != b':' as u16 && !is_unc_server_share_u16(&dst) {
                        d -= 2;
                    }
                }
                while d > 0 && (d == dst.len() || dst[d] != b'\\' as u16) {
                    d -= 1;
                }
                dst.truncate(d);
                if d == 0 {
                    dst.push(b'\\' as u16);
                    i += 1;
                }
                i += 2;
                continue;
            }
        }
        dst.push(src[i]);
        i += 1;
    }

    // Append `\` to naked drive specs (`X:` -> `X:\`).
    if dst.len() == 2 && dst[1] == b':' as u16 {
        dst.push(b'\\' as u16);
    }
    if dst.len() >= MAX_PATH_CHARS {
        return None;
    }
    Some(dst)
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathStripToRootW`, LGPL-2.1-or-later).
fn strip_to_root_u16(s: &mut Vec<u16>) -> bool {
    if s.is_empty() {
        return false;
    }
    if is_drive_spec_u16(s) {
        if s.get(2) == Some(&(b'\\' as u16)) {
            s.truncate(3);
            return true;
        }
        return false;
    }
    if is_unc_u16(s) {
        // Keep `\\server\share` (or `\\server\share\`).
        let mut idx = 2usize;
        while idx < s.len() && s[idx] != b'\\' as u16 {
            idx += 1;
        }
        if idx >= s.len() || idx == 2 {
            return false;
        }
        idx += 1; // skip first `\`
        let share_start = idx;
        while idx < s.len() && s[idx] != b'\\' as u16 {
            idx += 1;
        }
        if idx == share_start {
            return false;
        }
        s.truncate(idx);
        return true;
    }
    if s[0] == b'\\' as u16 {
        s.truncate(1);
        return true;
    }
    false
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCombineW`, LGPL-2.1-or-later).
fn combine_u16(dir: Option<&[u16]>, file: Option<&[u16]>) -> Option<Vec<u16>> {
    if dir.is_none() && file.is_none() {
        return None;
    }
    if let Some(d) = dir {
        if d.len() >= MAX_PATH_CHARS {
            return None;
        }
    }
    if let Some(f) = file {
        if f.len() >= MAX_PATH_CHARS {
            return None;
        }
    }
    let dir_empty = dir.map_or(true, |d| d.is_empty());
    let file_empty = file.map_or(true, |f| f.is_empty());

    let mut tmp: Vec<u16>;
    if file_empty && dir.is_some() {
        tmp = dir.unwrap().to_vec();
    } else if dir_empty || !is_relative_u16(file.unwrap()) {
        let f = file.unwrap();
        if dir_empty || f[0] != b'\\' as u16 || is_unc_u16(f) {
            tmp = f.to_vec();
        } else {
            // File starts with single `\` (root-relative): strip dir to root, then append file[1..].
            tmp = dir.unwrap().to_vec();
            let _ = strip_to_root_u16(&mut tmp);
            let f_rest = &f[1..];
            if !tmp.is_empty() && tmp[tmp.len() - 1] != b'\\' as u16 {
                tmp.push(b'\\' as u16);
            }
            if tmp.len() + f_rest.len() >= MAX_PATH_CHARS {
                return None;
            }
            tmp.extend_from_slice(f_rest);
        }
    } else {
        let f = file.unwrap();
        tmp = dir.unwrap().to_vec();
        if !tmp.is_empty() && tmp[tmp.len() - 1] != b'\\' as u16 {
            tmp.push(b'\\' as u16);
        }
        if tmp.len() + f.len() >= MAX_PATH_CHARS {
            return None;
        }
        tmp.extend_from_slice(f);
    }
    canonicalize_u16(&tmp)
}

unsafe fn read_u16_z(p: LPCWSTR) -> Vec<u16> {
    let mut out = Vec::new();
    let mut cur = p;
    loop {
        let ch = std::ptr::read_unaligned(cur);
        if ch == 0 {
            break;
        }
        out.push(ch);
        cur = cur.add(1);
    }
    out
}

unsafe fn write_u16_z(dst: LPWSTR, units: &[u16], max_cch: usize) {
    if dst.is_null() || max_cch == 0 {
        return;
    }
    let n = units.len().min(max_cch - 1);
    for (i, &u) in units[..n].iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(dst.add(n), 0);
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCanonicalizeW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn PathCanonicalizeW(dst: LPWSTR, src: LPCWSTR) -> BOOL {
    if !dst.is_null() {
        std::ptr::write_unaligned(dst, 0);
    }
    if dst.is_null() || src.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let units = read_u16_z(src);
    match canonicalize_u16(&units) {
        Some(canon) => {
            write_u16_z(dst, &canon, MAX_PATH_CHARS);
            TRUE
        }
        None => {
            crate::teb::set_last_error(ERROR_FILENAME_EXCED_RANGE);
            FALSE
        }
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCanonicalizeA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn PathCanonicalizeA(dst: LPSTR, src: LPCSTR) -> BOOL {
    if !dst.is_null() {
        std::ptr::write_unaligned(dst, 0);
    }
    if dst.is_null() || src.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = crate::strings::from_ansi(src);
    let units: Vec<u16> = s.encode_utf16().collect();
    match canonicalize_u16(&units) {
        Some(canon) => {
            let out = String::from_utf16_lossy(&canon);
            if out.len() >= MAX_PATH_CHARS {
                crate::teb::set_last_error(ERROR_FILENAME_EXCED_RANGE);
                return FALSE;
            }
            crate::strings::write_ansi_trunc(&out, dst, MAX_PATH_CHARS);
            TRUE
        }
        None => {
            crate::teb::set_last_error(ERROR_FILENAME_EXCED_RANGE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn PathStripPathW(path: LPWSTR) {
    if path.is_null() {
        return;
    }
    let fname = PathFindFileNameW(path);
    if fname.is_null() || fname == path {
        return;
    }
    let len = crate::strings::wcslen(fname) + 1;
    std::ptr::copy(fname as *const u8, path as *mut u8, len * 2);
}

pub unsafe extern "win64" fn PathRemoveFileSpecW(path: LPWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let s = from_wide(path);
    if let Some(new_byte_len) = path_remove_file_spec_str(&s) {
        let new_units = s[..new_byte_len].encode_utf16().count();
        std::ptr::write_unaligned(path.add(new_units), 0);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn PathStripPathA(path: LPSTR) {
    if path.is_null() {
        return;
    }
    let fname = PathFindFileNameA(path);
    if fname.is_null() || fname == path {
        return;
    }
    let len = crate::strings::strlen(fname) + 1;
    std::ptr::copy(fname, path, len);
}

pub unsafe extern "win64" fn PathCombineA(dest: LPSTR, dir: LPCSTR, file: LPCSTR) -> LPSTR {
    if dest.is_null() {
        return std::ptr::null_mut();
    }
    let d: Option<Vec<u16>> = crate::strings::from_ansi_opt(dir).map(|s| s.encode_utf16().collect());
    let f: Option<Vec<u16>> = crate::strings::from_ansi_opt(file).map(|s| s.encode_utf16().collect());
    let Some(combined) = combine_u16(d.as_deref(), f.as_deref()) else {
        std::ptr::write_unaligned(dest, 0);
        return std::ptr::null_mut();
    };
    let out = String::from_utf16_lossy(&combined);
    if out.len() >= MAX_PATH_CHARS {
        std::ptr::write_unaligned(dest, 0);
        return std::ptr::null_mut();
    }
    crate::strings::write_ansi_trunc(&out, dest, MAX_PATH_CHARS);
    dest
}

pub unsafe extern "win64" fn PathCombineW(dest: LPWSTR, dir: LPCWSTR, file: LPCWSTR) -> LPWSTR {
    if dest.is_null() {
        return std::ptr::null_mut();
    }
    let d = if dir.is_null() { None } else { Some(read_u16_z(dir)) };
    let f = if file.is_null() { None } else { Some(read_u16_z(file)) };
    let Some(combined) = combine_u16(d.as_deref(), f.as_deref()) else {
        std::ptr::write_unaligned(dest, 0);
        return std::ptr::null_mut();
    };
    write_u16_z(dest, &combined, MAX_PATH_CHARS);
    dest
}

pub unsafe extern "win64" fn PathFindFileNameW(path: LPCWSTR) -> LPWSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut last = path;
    let mut p = path;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == 0 {
            break;
        }
        let next = std::ptr::read_unaligned(p.add(1));
        if (ch == b'\\' as u16 || ch == b'/' as u16 || ch == b':' as u16)
            && next != 0
            && next != b'\\' as u16
            && next != b'/' as u16
        {
            last = p.add(1);
        }
        p = p.add(1);
    }
    last as LPWSTR
}

pub unsafe extern "win64" fn PathFindFileNameA(path: LPCSTR) -> LPSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut last = path;
    let mut p = path;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == 0 {
            break;
        }
        let next = std::ptr::read_unaligned(p.add(1));
        if (ch == b'\\' || ch == b'/' || ch == b':')
            && next != 0
            && next != b'\\'
            && next != b'/'
        {
            last = p.add(1);
        }
        p = p.add(1);
    }
    last as LPSTR
}

pub unsafe extern "win64" fn PathFindExtensionW(path: LPCWSTR) -> LPWSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut dot: LPCWSTR = std::ptr::null();
    let mut p = path;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == 0 {
            break;
        }
        if ch == b'.' as u16 {
            dot = p;
        } else if ch == b'\\' as u16 || ch == b'/' as u16 || ch == b' ' as u16 {
            dot = std::ptr::null();
        }
        p = p.add(1);
    }
    (if dot.is_null() { p } else { dot }) as LPWSTR
}

pub unsafe extern "win64" fn PathFindExtensionA(path: LPCSTR) -> LPSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut dot: LPCSTR = std::ptr::null();
    let mut p = path;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == 0 {
            break;
        }
        if ch == b'.' {
            dot = p;
        } else if ch == b'\\' || ch == b'/' || ch == b' ' {
            dot = std::ptr::null();
        }
        p = p.add(1);
    }
    (if dot.is_null() { p } else { dot }) as LPSTR
}

pub unsafe extern "win64" fn PathRemoveExtensionW(path: LPWSTR) {
    if path.is_null() {
        return;
    }
    let ext = PathFindExtensionW(path);
    if !ext.is_null() {
        std::ptr::write_unaligned(ext, 0);
    }
}

pub unsafe extern "win64" fn PathRemoveExtensionA(path: LPSTR) {
    if path.is_null() {
        return;
    }
    let ext = PathFindExtensionA(path);
    if !ext.is_null() {
        std::ptr::write_unaligned(ext, 0);
    }
}

pub unsafe extern "win64" fn PathRemoveFileSpecA(path: LPSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let s = crate::strings::from_ansi(path);
    if let Some(new_len) = path_remove_file_spec_str(&s) {
        std::ptr::write_unaligned(path.add(new_len), 0);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn PathAppendW(path: LPWSTR, more: LPCWSTR) -> BOOL {
    if path.is_null() || more.is_null() {
        return FALSE;
    }
    let cur = read_u16_z(path);
    let add = read_u16_z(more);
    let trimmed = if is_unc_u16(&add) {
        add.as_slice()
    } else {
        let mut start = 0usize;
        while start < add.len() && add[start] == b'\\' as u16 {
            start += 1;
        }
        &add[start..]
    };
    let Some(combined) = combine_u16(Some(&cur), Some(trimmed)) else {
        std::ptr::write_unaligned(path, 0);
        return FALSE;
    };
    write_u16_z(path, &combined, MAX_PATH_CHARS);
    TRUE
}

pub unsafe extern "win64" fn PathAppendA(path: LPSTR, more: LPCSTR) -> BOOL {
    if path.is_null() || more.is_null() {
        return FALSE;
    }
    let cur: Vec<u16> = crate::strings::from_ansi(path).encode_utf16().collect();
    let add: Vec<u16> = crate::strings::from_ansi(more).encode_utf16().collect();
    let trimmed = if is_unc_u16(&add) {
        add.as_slice()
    } else {
        let mut start = 0usize;
        while start < add.len() && add[start] == b'\\' as u16 {
            start += 1;
        }
        &add[start..]
    };
    let Some(combined) = combine_u16(Some(&cur), Some(trimmed)) else {
        std::ptr::write_unaligned(path, 0);
        return FALSE;
    };
    let out = String::from_utf16_lossy(&combined);
    if out.len() >= MAX_PATH_CHARS {
        std::ptr::write_unaligned(path, 0);
        return FALSE;
    }
    crate::strings::write_ansi_trunc(&out, path, MAX_PATH_CHARS);
    TRUE
}

pub unsafe extern "win64" fn PathFileExistsW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let a = crate::kernel32::file::GetFileAttributesW(path);
    (a != u32::MAX) as BOOL
}

pub unsafe extern "win64" fn PathFileExistsA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let a = crate::kernel32::file::GetFileAttributesA(path);
    (a != u32::MAX) as BOOL
}

pub unsafe extern "win64" fn PathIsDirectoryW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let a = crate::kernel32::file::GetFileAttributesW(path);
    (a != u32::MAX && (a & 0x10) != 0) as BOOL
}

pub unsafe extern "win64" fn PathIsDirectoryA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let a = crate::kernel32::file::GetFileAttributesA(path);
    (a != u32::MAX && (a & 0x10) != 0) as BOOL
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathIsRelativeW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn PathIsRelativeW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return TRUE;
    }
    let c0 = std::ptr::read_unaligned(path);
    if c0 == 0 {
        return TRUE;
    }
    let c1 = std::ptr::read_unaligned(path.add(1));
    (!(c0 == b'\\' as u16 || c1 == b':' as u16)) as BOOL
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathIsRelativeA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn PathIsRelativeA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return TRUE;
    }
    let c0 = std::ptr::read_unaligned(path);
    if c0 == 0 {
        return TRUE;
    }
    let c1 = std::ptr::read_unaligned(path.add(1));
    (!(c0 == b'\\' || c1 == b':')) as BOOL
}

pub unsafe extern "win64" fn PathIsUNCA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let s = crate::strings::from_ansi(path);
    let b = s.as_bytes();
    (b.len() >= 2 && b[0] == b'\\' && b[1] == b'\\' && b.get(2).copied() != Some(b'?')) as BOOL
}

pub unsafe extern "win64" fn PathIsUNCW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let units = read_u16_z(path);
    is_unc_u16(&units) as BOOL
}

pub unsafe extern "win64" fn PathIsUNCServerShareW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let units = read_u16_z(path);
    is_unc_server_share_u16(&units) as BOOL
}

pub unsafe extern "win64" fn PathIsUNCServerShareA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let units: Vec<u16> = crate::strings::from_ansi(path).encode_utf16().collect();
    is_unc_server_share_u16(&units) as BOOL
}

pub unsafe extern "win64" fn PathIsRootW(path: LPCWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let s = read_u16_z(path);
    let is_root = (s.len() == 1 && s[0] == b'\\' as u16)
        || (s.len() == 3 && is_drive_spec_u16(&s) && s[2] == b'\\' as u16)
        || (is_unc_u16(&s) && {
            let after = &s[2..];
            let slashes = after.iter().filter(|&&c| c == b'\\' as u16).count();
            slashes == 0 || (slashes == 1 && after.last() != Some(&(b'\\' as u16)))
        });
    is_root as BOOL
}

pub unsafe extern "win64" fn PathIsRootA(path: LPCSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let w = crate::strings::to_wide_z(&crate::strings::from_ansi(path));
    PathIsRootW(w.as_ptr())
}

pub unsafe extern "win64" fn PathStripToRootW(path: LPWSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let mut s = read_u16_z(path);
    if strip_to_root_u16(&mut s) {
        write_u16_z(path, &s, MAX_PATH_CHARS);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn PathStripToRootA(path: LPSTR) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let mut s: Vec<u16> = crate::strings::from_ansi(path).encode_utf16().collect();
    if strip_to_root_u16(&mut s) {
        let out = String::from_utf16_lossy(&s);
        crate::strings::write_ansi_trunc(&out, path, MAX_PATH_CHARS);
        TRUE
    } else {
        FALSE
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCommonPrefixW`, LGPL-2.1-or-later).
fn common_prefix_len_u16(a: &[u16], b: &[u16]) -> usize {
    let a_unc = is_unc_u16(a);
    let b_unc = is_unc_u16(b);
    if a_unc != b_unc {
        return 0;
    }
    let mut i = if a_unc { 2 } else { 0 };
    let mut len = 0usize;
    loop {
        let ca = a.get(i).copied().unwrap_or(0);
        let cb = b.get(i).copied().unwrap_or(0);
        if (ca == 0 || ca == b'\\' as u16) && (cb == 0 || cb == b'\\' as u16) {
            len = i;
        }
        if ca == 0 || cb == 0 {
            break;
        }
        let ua = char::from_u32(ca as u32)
            .map(|c| c.to_ascii_uppercase() as u32)
            .unwrap_or(ca as u32);
        let ub = char::from_u32(cb as u32)
            .map(|c| c.to_ascii_uppercase() as u32)
            .unwrap_or(cb as u32);
        if ua != ub {
            break;
        }
        i += 1;
    }
    if len == 2 && a.get(2) == Some(&(b'\\' as u16)) {
        len = 3; // Win32 includes trailing backslash for `X:\`
    }
    len
}

pub unsafe extern "win64" fn PathCommonPrefixW(file1: LPCWSTR, file2: LPCWSTR, out: LPWSTR) -> i32 {
    if !out.is_null() {
        std::ptr::write_unaligned(out, 0);
    }
    if file1.is_null() || file2.is_null() {
        return 0;
    }
    let a = read_u16_z(file1);
    let b = read_u16_z(file2);
    let len = common_prefix_len_u16(&a, &b);
    if len > 0 && !out.is_null() {
        write_u16_z(out, &a[..len], MAX_PATH_CHARS);
    }
    len as i32
}

pub unsafe extern "win64" fn PathCommonPrefixA(file1: LPCSTR, file2: LPCSTR, out: LPSTR) -> i32 {
    if !out.is_null() {
        std::ptr::write_unaligned(out, 0);
    }
    if file1.is_null() || file2.is_null() {
        return 0;
    }
    let a_str = crate::strings::from_ansi(file1);
    let b_str = crate::strings::from_ansi(file2);
    let a: Vec<u16> = a_str.encode_utf16().collect();
    let b: Vec<u16> = b_str.encode_utf16().collect();
    let len = common_prefix_len_u16(&a, &b);
    if len > 0 && !out.is_null() {
        let prefix = String::from_utf16_lossy(&a[..len]);
        crate::strings::write_ansi_trunc(&prefix, out, MAX_PATH_CHARS);
    }
    len as i32
}

pub unsafe extern "win64" fn PathFindNextComponentW(path: LPCWSTR) -> LPWSTR {
    if path.is_null() || std::ptr::read_unaligned(path) == 0 {
        return std::ptr::null_mut();
    }
    let mut p = path;
    while std::ptr::read_unaligned(p) != 0 && std::ptr::read_unaligned(p) != b'\\' as u16 {
        p = p.add(1);
    }
    if std::ptr::read_unaligned(p) == b'\\' as u16 {
        if std::ptr::read_unaligned(p.add(1)) == b'\\' as u16 {
            p = p.add(2);
        } else {
            p = p.add(1);
        }
    }
    p as LPWSTR
}

pub unsafe extern "win64" fn PathFindNextComponentA(path: LPCSTR) -> LPSTR {
    if path.is_null() || std::ptr::read_unaligned(path) == 0 {
        return std::ptr::null_mut();
    }
    let mut p = path;
    while std::ptr::read_unaligned(p) != 0 && std::ptr::read_unaligned(p) != b'\\' {
        p = p.add(1);
    }
    if std::ptr::read_unaligned(p) == b'\\' {
        if std::ptr::read_unaligned(p.add(1)) == b'\\' {
            p = p.add(2);
        } else {
            p = p.add(1);
        }
    }
    p as LPSTR
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathRelativePathToW`, LGPL-2.1-or-later).
fn relative_path_to_u16(from_raw: &[u16], attr_from: u32, to_raw: &[u16], attr_to: u32) -> Option<Vec<u16>> {
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let mut from_s = String::from_utf16_lossy(&from_raw[..from_raw.len().min(MAX_PATH_CHARS - 1)]);
    let mut to_s = String::from_utf16_lossy(&to_raw[..to_raw.len().min(MAX_PATH_CHARS - 1)]);

    if (attr_from & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        if let Some(new_len) = path_remove_file_spec_str(&from_s) {
            from_s.truncate(new_len);
        }
    }
    if (attr_to & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        if let Some(new_len) = path_remove_file_spec_str(&to_s) {
            to_s.truncate(new_len);
        }
    }

    let from_w: Vec<u16> = from_s.encode_utf16().collect();
    let to_w: Vec<u16> = to_s.encode_utf16().collect();
    let prefix_len = common_prefix_len_u16(&from_w, &to_w);
    if prefix_len == 0 {
        return None;
    }

    let mut out: Vec<u16> = Vec::new();
    let mut f_idx = prefix_len;
    if f_idx >= from_w.len() {
        out.push(b'.' as u16);
    } else {
        if from_w[f_idx] == b'\\' as u16 {
            f_idx += 1;
        }
        let mut first = true;
        while f_idx < from_w.len() {
            while f_idx < from_w.len() && from_w[f_idx] != b'\\' as u16 {
                f_idx += 1;
            }
            if f_idx < from_w.len() && from_w[f_idx] == b'\\' as u16 {
                f_idx += 1;
            }
            if !first {
                out.push(b'\\' as u16);
            }
            first = false;
            out.push(b'.' as u16);
            out.push(b'.' as u16);
        }
        if first {
            out.push(b'.' as u16);
        }
    }

    // Append remainder of `to_raw` (preserving trailing filename if `to` was a file!).
    let mut t_idx = prefix_len;
    if t_idx < to_raw.len() {
        if to_raw[t_idx] != b'\\' as u16 && t_idx > 0 && to_raw[t_idx - 1] == b'\\' as u16 {
            t_idx -= 1;
        } else if to_raw[t_idx] != b'\\' as u16 && !out.ends_with(&[b'\\' as u16]) {
            out.push(b'\\' as u16);
        }
        let tail = &to_raw[t_idx..];
        if out.len() + tail.len() >= MAX_PATH_CHARS {
            return None;
        }
        out.extend_from_slice(tail);
    }

    if out.len() >= MAX_PATH_CHARS {
        return None;
    }
    Some(out)
}

pub unsafe extern "win64" fn PathRelativePathToW(
    out: LPWSTR,
    from: LPCWSTR,
    attr_from: u32,
    to: LPCWSTR,
    attr_to: u32,
) -> BOOL {
    if out.is_null() || from.is_null() || to.is_null() {
        return FALSE;
    }
    std::ptr::write_unaligned(out, 0);
    let from_w = read_u16_z(from);
    let to_w = read_u16_z(to);
    match relative_path_to_u16(&from_w, attr_from, &to_w, attr_to) {
        Some(rel) => {
            write_u16_z(out, &rel, MAX_PATH_CHARS);
            TRUE
        }
        None => FALSE,
    }
}

pub unsafe extern "win64" fn PathRelativePathToA(
    out: LPSTR,
    from: LPCSTR,
    attr_from: u32,
    to: LPCSTR,
    attr_to: u32,
) -> BOOL {
    if out.is_null() || from.is_null() || to.is_null() {
        return FALSE;
    }
    std::ptr::write_unaligned(out, 0);
    let from_w: Vec<u16> = crate::strings::from_ansi(from).encode_utf16().collect();
    let to_w: Vec<u16> = crate::strings::from_ansi(to).encode_utf16().collect();
    match relative_path_to_u16(&from_w, attr_from, &to_w, attr_to) {
        Some(rel) => {
            let s = String::from_utf16_lossy(&rel);
            if s.len() >= MAX_PATH_CHARS {
                return FALSE;
            }
            crate::strings::write_ansi_trunc(&s, out, MAX_PATH_CHARS);
            TRUE
        }
        None => FALSE,
    }
}

// ---------------------------------------------------------------------------
// Shlwapi URL helpers (`ParseURL*`, `UrlUnescape*`, `UrlEscape*`, `PathCreateFromUrl*`)
// Based on Wine 11.23 `dlls/kernelbase/path.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

const URL_E_INVALID_SYNTAX: HRESULT = 0x8004_1001u32 as i32;

pub(super) const URL_SCHEME_INVALID: u32 = u32::MAX;
pub(super) const URL_SCHEME_UNKNOWN: u32 = 0;
pub(super) const URL_SCHEME_FTP: u32 = 1;
pub(super) const URL_SCHEME_HTTP: u32 = 2;
pub(super) const URL_SCHEME_GOPHER: u32 = 3;
pub(super) const URL_SCHEME_MAILTO: u32 = 4;
pub(super) const URL_SCHEME_NEWS: u32 = 5;
pub(super) const URL_SCHEME_NNTP: u32 = 6;
pub(super) const URL_SCHEME_TELNET: u32 = 7;
pub(super) const URL_SCHEME_WAIS: u32 = 8;
pub(super) const URL_SCHEME_FILE: u32 = 9;
pub(super) const URL_SCHEME_MK: u32 = 10;
pub(super) const URL_SCHEME_HTTPS: u32 = 11;
pub(super) const URL_SCHEME_SHELL: u32 = 12;
pub(super) const URL_SCHEME_SNEWS: u32 = 13;
pub(super) const URL_SCHEME_LOCAL: u32 = 14;
pub(super) const URL_SCHEME_JAVASCRIPT: u32 = 15;
pub(super) const URL_SCHEME_VBSCRIPT: u32 = 16;
pub(super) const URL_SCHEME_ABOUT: u32 = 17;
pub(super) const URL_SCHEME_RES: u32 = 18;

const URL_DONT_ESCAPE_EXTRA_INFO: u32 = 0x0200_0000;
const URL_DONT_UNESCAPE_EXTRA_INFO: u32 = URL_DONT_ESCAPE_EXTRA_INFO;
const URL_ESCAPE_SPACES_ONLY: u32 = 0x0400_0000;
const URL_ESCAPE_PERCENT: u32 = 0x0000_1000;
const URL_ESCAPE_SEGMENT_ONLY: u32 = 0x0000_2000;
const URL_ESCAPE_AS_UTF8: u32 = 0x0004_0000;
const URL_UNESCAPE_AS_UTF8: u32 = URL_ESCAPE_AS_UTF8;
const URL_UNESCAPE_INPLACE: u32 = 0x0010_0000;

fn url_scheme_code(scheme: &str) -> u32 {
    match scheme.to_ascii_lowercase().as_str() {
        "ftp" => URL_SCHEME_FTP,
        "http" => URL_SCHEME_HTTP,
        "gopher" => URL_SCHEME_GOPHER,
        "mailto" => URL_SCHEME_MAILTO,
        "news" => URL_SCHEME_NEWS,
        "nntp" => URL_SCHEME_NNTP,
        "telnet" => URL_SCHEME_TELNET,
        "wais" => URL_SCHEME_WAIS,
        "file" => URL_SCHEME_FILE,
        "mk" => URL_SCHEME_MK,
        "https" => URL_SCHEME_HTTPS,
        "shell" => URL_SCHEME_SHELL,
        "snews" => URL_SCHEME_SNEWS,
        "local" => URL_SCHEME_LOCAL,
        "javascript" => URL_SCHEME_JAVASCRIPT,
        "vbscript" => URL_SCHEME_VBSCRIPT,
        "about" => URL_SCHEME_ABOUT,
        "res" => URL_SCHEME_RES,
        _ => URL_SCHEME_UNKNOWN,
    }
}

fn hex_val_u16(ch: u16) -> Option<u8> {
    if ch <= 0x7F {
        match ch as u8 {
            b'0'..=b'9' => Some(ch as u8 - b'0'),
            b'a'..=b'f' => Some(ch as u8 - b'a' + 10),
            b'A'..=b'F' => Some(ch as u8 - b'A' + 10),
            _ => None,
        }
    } else {
        None
    }
}

// Both URL entry points must count code units in the caller's original
// buffer. Decoding the ANSI suffix first would change malformed byte offsets.
pub(super) fn parse_shell_scheme<T: Copy + Into<u16>>(units: &[T]) -> Option<(usize, u32)> {
    let mut i = 0usize;
    while i < units.len() {
        let ch = units[i].into();
        if ch >= 0x80 || !((ch as u8).is_ascii_alphanumeric() || matches!(ch as u8, b'-' | b'+' | b'.')) {
            break;
        }
        i += 1;
    }
    if i <= 1 || units.get(i).copied().map(Into::into) != Some(b':' as u16) {
        return None;
    }
    let scheme: String = units[..i].iter().map(|&ch| (ch.into() as u8) as char).collect();
    Some((i, url_scheme_code(&scheme)))
}

#[repr(C)]
struct PARSEDURLW {
    cb_size: u32,
    _pad0: u32,
    psz_protocol: LPCWSTR,
    cch_protocol: u32,
    _pad1: u32,
    psz_suffix: LPCWSTR,
    cch_suffix: u32,
    n_scheme: u32,
}
const _: () = assert!(std::mem::size_of::<PARSEDURLW>() == 40);

#[repr(C)]
struct PARSEDURLA {
    cb_size: u32,
    _pad0: u32,
    psz_protocol: LPCSTR,
    cch_protocol: u32,
    _pad1: u32,
    psz_suffix: LPCSTR,
    cch_suffix: u32,
    n_scheme: u32,
}
const _: () = assert!(std::mem::size_of::<PARSEDURLA>() == 40);

pub unsafe extern "win64" fn ParseURLW(url: LPCWSTR, result: *mut u8) -> HRESULT {
    if url.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let cb_size = std::ptr::read_unaligned(result as *const u32);
    if cb_size != std::mem::size_of::<PARSEDURLW>() as u32 {
        return E_INVALIDARG;
    }
    let units = read_u16_z(url);
    let Some((proto_len, scheme)) = parse_shell_scheme(&units) else {
        std::ptr::write_unaligned(result.add(8) as *mut LPCWSTR, std::ptr::null());
        return URL_E_INVALID_SYNTAX;
    };
    let parsed = PARSEDURLW {
        cb_size,
        _pad0: 0,
        psz_protocol: url,
        cch_protocol: proto_len as u32,
        _pad1: 0,
        psz_suffix: url.add(proto_len + 1),
        cch_suffix: (units.len() - proto_len - 1) as u32,
        n_scheme: scheme,
    };
    std::ptr::write_unaligned(result as *mut PARSEDURLW, parsed);
    S_OK
}

pub unsafe extern "win64" fn ParseURLA(url: LPCSTR, result: *mut u8) -> HRESULT {
    if url.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let cb_size = std::ptr::read_unaligned(result as *const u32);
    if cb_size != std::mem::size_of::<PARSEDURLA>() as u32 {
        return E_INVALIDARG;
    }
    let b = crate::strings::cstr_slice(url);
    let Some((i, scheme)) = parse_shell_scheme(b) else {
        std::ptr::write_unaligned(result.add(8) as *mut LPCSTR, std::ptr::null());
        return URL_E_INVALID_SYNTAX;
    };
    let parsed = PARSEDURLA {
        cb_size,
        _pad0: 0,
        psz_protocol: url,
        cch_protocol: i as u32,
        _pad1: 0,
        psz_suffix: url.add(i + 1),
        cch_suffix: (b.len() - i - 1) as u32,
        n_scheme: scheme,
    };
    std::ptr::write_unaligned(result as *mut PARSEDURLA, parsed);
    S_OK
}

fn utf8_seq_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if (lead & 0xE0) == 0xC0 {
        2
    } else if (lead & 0xF0) == 0xE0 {
        3
    } else if (lead & 0xF8) == 0xF0 {
        4
    } else {
        0
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`UrlUnescapeW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn UrlUnescapeW(
    url: LPWSTR,
    unescaped: LPWSTR,
    unescaped_len: *mut u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let inplace = (flags & URL_UNESCAPE_INPLACE) != 0;
    if !inplace && (unescaped.is_null() || unescaped_len.is_null()) {
        return E_INVALIDARG;
    }
    let src = read_u16_z(url);
    let mut out: Vec<u16> = Vec::with_capacity(src.len());
    let mut stop_unescaping = false;
    let mut i = 0usize;
    while i < src.len() {
        let ch = src[i];
        if (flags & URL_DONT_UNESCAPE_EXTRA_INFO) != 0 && (ch == b'#' as u16 || ch == b'?' as u16) {
            stop_unescaping = true;
            out.push(ch);
            i += 1;
        } else if !stop_unescaping
            && ch == b'%' as u16
            && i + 2 < src.len()
            && hex_val_u16(src[i + 1]).is_some()
            && hex_val_u16(src[i + 2]).is_some()
        {
            let b0 = (hex_val_u16(src[i + 1]).unwrap() << 4) | hex_val_u16(src[i + 2]).unwrap();
            i += 3;
            if (flags & URL_UNESCAPE_AS_UTF8) != 0 {
                let mut utf8_buf = [0u8; 4];
                utf8_buf[0] = b0;
                let expect = utf8_seq_len(b0);
                let mut n = 1usize;
                while n < expect && i + 2 < src.len() && src[i] == b'%' as u16 {
                    if let (Some(h), Some(l)) = (hex_val_u16(src[i + 1]), hex_val_u16(src[i + 2])) {
                        let bx = (h << 4) | l;
                        if (bx & 0xC0) == 0x80 {
                            utf8_buf[n] = bx;
                            n += 1;
                            i += 3;
                            continue;
                        }
                    }
                    break;
                }
                if expect > 0 && n == expect {
                    if let Ok(s) = std::str::from_utf8(&utf8_buf[..n]) {
                        out.extend(s.encode_utf16());
                    } else {
                        out.push(0xFFFD);
                    }
                } else {
                    out.push(0xFFFD);
                }
            } else {
                out.push(b0 as u16);
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }

    if inplace {
        for (idx, &u) in out.iter().enumerate() {
            std::ptr::write_unaligned(url.add(idx), u);
        }
        std::ptr::write_unaligned(url.add(out.len()), 0);
        S_OK
    } else {
        let cap = std::ptr::read_unaligned(unescaped_len) as usize;
        if out.len() < cap {
            for (idx, &u) in out.iter().enumerate() {
                std::ptr::write_unaligned(unescaped.add(idx), u);
            }
            std::ptr::write_unaligned(unescaped.add(out.len()), 0);
            std::ptr::write_unaligned(unescaped_len, out.len() as u32);
            S_OK
        } else {
            std::ptr::write_unaligned(unescaped_len, (out.len() + 1) as u32);
            E_POINTER
        }
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`UrlUnescapeA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn UrlUnescapeA(
    url: LPSTR,
    unescaped: LPSTR,
    unescaped_len: *mut u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let inplace = (flags & URL_UNESCAPE_INPLACE) != 0;
    if !inplace && (unescaped.is_null() || unescaped_len.is_null()) {
        return E_INVALIDARG;
    }
    let mut src = Vec::new();
    let mut p = url as *const u8;
    loop {
        let b = std::ptr::read_unaligned(p);
        if b == 0 {
            break;
        }
        src.push(b);
        p = p.add(1);
    }
    let mut out = Vec::with_capacity(src.len());
    let mut stop_unescaping = false;
    let mut i = 0usize;
    while i < src.len() {
        let ch = src[i];
        if (flags & URL_DONT_UNESCAPE_EXTRA_INFO) != 0 && (ch == b'#' || ch == b'?') {
            stop_unescaping = true;
            out.push(ch);
            i += 1;
        } else if !stop_unescaping
            && ch == b'%'
            && i + 2 < src.len()
            && hex_val_u16(src[i + 1] as u16).is_some()
            && hex_val_u16(src[i + 2] as u16).is_some()
        {
            let b0 = (hex_val_u16(src[i + 1] as u16).unwrap() << 4)
                | hex_val_u16(src[i + 2] as u16).unwrap();
            out.push(b0);
            i += 3;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    if inplace {
        for (idx, &b) in out.iter().enumerate() {
            std::ptr::write_unaligned(url.add(idx), b);
        }
        std::ptr::write_unaligned(url.add(out.len()), 0);
        S_OK
    } else {
        let cap = std::ptr::read_unaligned(unescaped_len) as usize;
        if out.len() < cap {
            for (idx, &b) in out.iter().enumerate() {
                std::ptr::write_unaligned(unescaped.add(idx), b);
            }
            std::ptr::write_unaligned(unescaped.add(out.len()), 0);
            std::ptr::write_unaligned(unescaped_len, out.len() as u32);
            S_OK
        } else {
            std::ptr::write_unaligned(unescaped_len, (out.len() + 1) as u32);
            E_POINTER
        }
    }
}

fn url_needs_escape(ch: u16, flags: u32, int_flags: u32) -> bool {
    const WINE_URL_ESCAPE_SLASH: u32 = 0x04;
    const WINE_URL_ESCAPE_HASH: u32 = 0x08;
    const WINE_URL_ESCAPE_QUESTION: u32 = 0x10;

    if (flags & URL_ESCAPE_SPACES_ONLY) != 0 {
        return ch == b' ' as u16;
    }
    if (flags & URL_ESCAPE_PERCENT) != 0 && ch == b'%' as u16 {
        return true;
    }
    if (flags & URL_ESCAPE_AS_UTF8) != 0 && ch >= 0x80 {
        return true;
    }
    if ch <= 31 || (127..=255).contains(&ch) {
        return true;
    }
    if ch < 0x80 && (ch as u8).is_ascii_alphanumeric() {
        return false;
    }
    if ch >= 0x80 && char::from_u32(ch as u32).is_some_and(|c| c.is_alphanumeric()) {
        return false;
    }
    match ch as u32 {
        0x20 | 0x3C | 0x3E | 0x22 | 0x7B | 0x7D | 0x7C | 0x5C | 0x5E | 0x5D | 0x5B | 0x60 | 0x26 => true,
        0x2F => (int_flags & WINE_URL_ESCAPE_SLASH) != 0,
        0x3F => (int_flags & WINE_URL_ESCAPE_QUESTION) != 0,
        0x23 => (int_flags & WINE_URL_ESCAPE_HASH) != 0,
        _ => false,
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`UrlEscapeW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn UrlEscapeW(
    url: LPCWSTR,
    escaped: LPWSTR,
    escaped_len: *mut u32,
    mut flags: u32,
) -> HRESULT {
    const WINE_URL_BASH_AS_SLASH: u32 = 0x01;
    const WINE_URL_COLLAPSE_SLASHES: u32 = 0x02;
    const WINE_URL_ESCAPE_SLASH: u32 = 0x04;
    const WINE_URL_ESCAPE_HASH: u32 = 0x08;
    const WINE_URL_ESCAPE_QUESTION: u32 = 0x10;
    const WINE_URL_STOP_ON_HASH: u32 = 0x20;
    const WINE_URL_STOP_ON_QUESTION: u32 = 0x40;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    if url.is_null() || escaped.is_null() || escaped_len.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(escaped_len) as usize;
    if cap == 0 {
        return E_INVALIDARG;
    }

    if (flags & URL_ESCAPE_SPACES_ONLY) != 0 {
        flags &= !(URL_DONT_ESCAPE_EXTRA_INFO | URL_ESCAPE_PERCENT | URL_ESCAPE_SEGMENT_ONLY);
    } else {
        flags |= URL_DONT_ESCAPE_EXTRA_INFO;
    }

    let src = read_u16_z(url);
    let mut proto_len = 0usize;
    let mut int_flags = 0u32;
    if (flags & URL_ESCAPE_SEGMENT_ONLY) != 0 {
        int_flags = WINE_URL_ESCAPE_QUESTION | WINE_URL_ESCAPE_HASH | WINE_URL_ESCAPE_SLASH;
    } else {
        let (plen, scheme) = parse_shell_scheme(&src).unwrap_or((0, URL_SCHEME_INVALID));
        proto_len = plen;
        let suffix_first = src.get(plen + 1).copied().unwrap_or(0);
        if (flags & URL_DONT_ESCAPE_EXTRA_INFO) != 0 {
            int_flags = WINE_URL_STOP_ON_HASH | WINE_URL_STOP_ON_QUESTION;
        }
        match scheme {
            URL_SCHEME_FILE => {
                int_flags |= WINE_URL_BASH_AS_SLASH | WINE_URL_COLLAPSE_SLASHES | WINE_URL_ESCAPE_HASH;
                int_flags &= !WINE_URL_STOP_ON_HASH;
            }
            URL_SCHEME_HTTP | URL_SCHEME_HTTPS => {
                int_flags |= WINE_URL_BASH_AS_SLASH;
                if suffix_first != b'/' as u16 && suffix_first != b'\\' as u16 {
                    int_flags |= WINE_URL_ESCAPE_SLASH;
                }
            }
            URL_SCHEME_MAILTO => {
                int_flags |= WINE_URL_ESCAPE_SLASH | WINE_URL_ESCAPE_QUESTION | WINE_URL_ESCAPE_HASH;
                int_flags &= !(WINE_URL_STOP_ON_QUESTION | WINE_URL_STOP_ON_HASH);
            }
            URL_SCHEME_INVALID => {}
            _ => {
                if suffix_first != b'/' as u16 {
                    int_flags |= WINE_URL_ESCAPE_SLASH;
                }
            }
        }
    }

    let mut out: Vec<u16> = Vec::with_capacity(src.len() + 16);
    let mut stop_escaping = false;
    let mut i = 0usize;
    while i < src.len() {
        if (int_flags & WINE_URL_COLLAPSE_SLASHES) != 0 && i == proto_len + 1 {
            // Handle this boundary once even when file: is followed by
            // a relative path, in which case consuming zero slashes leaves i unchanged.
            int_flags &= !WINE_URL_COLLAPSE_SLASHES;
            let mut slashes = 0usize;
            while i < src.len() && (src[i] == b'/' as u16 || src[i] == b'\\' as u16) {
                slashes += 1;
                i += 1;
            }
            if slashes == 2 && i + 9 <= src.len() {
                let maybe_lh = String::from_utf16_lossy(&src[i..i + 9]);
                if maybe_lh.eq_ignore_ascii_case("localhost") {
                    if src.get(i + 9) == Some(&(b'/' as u16)) || src.get(i + 9) == Some(&(b'\\' as u16)) {
                        i += 10;
                    }
                    slashes = 3;
                }
            }
            match slashes {
                0 => {}
                1 | 3 => out.extend_from_slice(&[b'/' as u16, b'/' as u16, b'/' as u16]),
                _ => out.extend_from_slice(&[b'/' as u16, b'/' as u16]),
            }
            continue;
        }
        let mut cur = src[i];
        if cur == b'#' as u16 && (int_flags & WINE_URL_STOP_ON_HASH) != 0 {
            stop_escaping = true;
        }
        if cur == b'?' as u16 && (int_flags & WINE_URL_STOP_ON_QUESTION) != 0 {
            stop_escaping = true;
        }
        if cur == b'\\' as u16 && (int_flags & WINE_URL_BASH_AS_SLASH) != 0 && !stop_escaping {
            cur = b'/' as u16;
        }
        if !stop_escaping && url_needs_escape(cur, flags, int_flags) {
            if (flags & URL_ESCAPE_AS_UTF8) != 0 {
                let ch = if (0xD800..=0xDBFF).contains(&cur)
                    && i + 1 < src.len()
                    && (0xDC00..=0xDFFF).contains(&src[i + 1])
                {
                    let hi = (cur as u32) - 0xD800;
                    let lo = (src[i + 1] as u32) - 0xDC00;
                    i += 1;
                    char::from_u32(0x10000 + ((hi << 10) | lo)).unwrap_or('\u{FFFD}')
                } else {
                    char::from_u32(cur as u32).unwrap_or('\u{FFFD}')
                };
                let mut utf8 = [0u8; 4];
                let bytes = ch.encode_utf8(&mut utf8).as_bytes();
                for &b in bytes {
                    out.push(b'%' as u16);
                    out.push(HEX[(b >> 4) as usize] as u16);
                    out.push(HEX[(b & 0x0F) as usize] as u16);
                }
            } else {
                out.push(b'%' as u16);
                out.push(HEX[((cur >> 4) & 0x0F) as usize] as u16);
                out.push(HEX[(cur & 0x0F) as usize] as u16);
            }
        } else {
            out.push(cur);
        }
        i += 1;
    }

    if out.len() < cap {
        for (idx, &u) in out.iter().enumerate() {
            std::ptr::write_unaligned(escaped.add(idx), u);
        }
        std::ptr::write_unaligned(escaped.add(out.len()), 0);
        std::ptr::write_unaligned(escaped_len, out.len() as u32);
        S_OK
    } else {
        std::ptr::write_unaligned(escaped_len, (out.len() + 1) as u32);
        E_POINTER
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`UrlEscapeA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn UrlEscapeA(
    url: LPCSTR,
    escaped: LPSTR,
    escaped_len: *mut u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() || escaped.is_null() || escaped_len.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(escaped_len) as usize;
    if cap == 0 {
        return E_INVALIDARG;
    }
    if (flags & URL_ESCAPE_AS_UTF8) != 0 {
        return E_NOTIMPL;
    }
    let url_w = crate::strings::to_wide_z(&crate::strings::from_ansi(url));
    let mut wlen: u32 = 2084;
    let mut wbuf = vec![0u16; wlen as usize];
    let mut hr = UrlEscapeW(url_w.as_ptr(), wbuf.as_mut_ptr(), &mut wlen, flags);
    if hr == E_POINTER {
        wbuf.resize(wlen as usize, 0);
        hr = UrlEscapeW(url_w.as_ptr(), wbuf.as_mut_ptr(), &mut wlen, flags);
    }
    if hr != S_OK {
        return hr;
    }
    let s = String::from_utf16_lossy(&wbuf[..wlen as usize]);
    if s.len() < cap {
        crate::strings::write_ansi_trunc(&s, escaped, cap);
        std::ptr::write_unaligned(escaped_len, s.len() as u32);
        S_OK
    } else {
        std::ptr::write_unaligned(escaped_len, (s.len() + 1) as u32);
        E_POINTER
    }
}

fn is_escaped_drive_spec_u16(s: &[u16]) -> bool {
    s.len() >= 2
        && s[0] < 0x80
        && (s[0] as u8).is_ascii_alphabetic()
        && (s[1] == b':' as u16 || s[1] == b'|' as u16)
}

/// Based on Wine 11.23 `dlls/kernelbase/path.c` (`PathCreateFromUrlW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn PathCreateFromUrlW(
    url: LPCWSTR,
    path: LPWSTR,
    pcch_path: *mut u32,
    _reserved: u32,
) -> HRESULT {
    if url.is_null() || path.is_null() || pcch_path.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(pcch_path) as usize;
    if cap == 0 {
        return E_INVALIDARG;
    }
    let raw = read_u16_z(url);
    if raw.len() < 5 || !String::from_utf16_lossy(&raw[..5]).eq_ignore_ascii_case("file:") {
        return E_INVALIDARG;
    }
    let after_scheme = &raw[5..];
    let mut nslashes = 0usize;
    while nslashes < after_scheme.len()
        && (after_scheme[nslashes] == b'/' as u16 || after_scheme[nslashes] == b'\\' as u16)
    {
        nslashes += 1;
    }
    let mut src_idx = nslashes;
    let mut unescape = true;
    let mut built: Vec<u16> = Vec::with_capacity(after_scheme.len() + 2);
    match nslashes {
        0 => {}
        1 | 3 => {
            if !is_escaped_drive_spec_u16(&after_scheme[src_idx..]) {
                src_idx -= 1;
            }
        }
        2 => {
            if after_scheme.len() >= src_idx + 10
                && String::from_utf16_lossy(&after_scheme[src_idx..src_idx + 9])
                    .eq_ignore_ascii_case("localhost")
                && (after_scheme[src_idx + 9] == b'/' as u16 || after_scheme[src_idx + 9] == b'\\' as u16)
            {
                src_idx += 10;
            } else if is_escaped_drive_spec_u16(&after_scheme[src_idx..]) {
                unescape = false;
            } else {
                while src_idx < after_scheme.len()
                    && after_scheme[src_idx] != b'/' as u16
                    && after_scheme[src_idx] != b'\\' as u16
                {
                    src_idx += 1;
                }
                built.extend_from_slice(&after_scheme[..src_idx]);
                if src_idx < after_scheme.len() && is_escaped_drive_spec_u16(&after_scheme[src_idx + 1..]) {
                    src_idx += 1;
                }
            }
        }
        4 => {
            unescape = false;
            if !is_escaped_drive_spec_u16(&after_scheme[src_idx..]) {
                src_idx -= 2;
            }
        }
        _ => {
            src_idx -= 2;
        }
    }
    built.extend_from_slice(&after_scheme[src_idx..]);
    for ch in &mut built {
        if *ch == b'/' as u16 {
            *ch = b'\\' as u16;
        }
    }
    if is_escaped_drive_spec_u16(&built) {
        built[1] = b':' as u16;
    }
    if unescape {
        built.push(0);
        let mut dummy = 0u32;
        let _ = UrlUnescapeW(built.as_mut_ptr(), std::ptr::null_mut(), &mut dummy, URL_UNESCAPE_INPLACE);
        let new_len = built.iter().position(|&c| c == 0).unwrap_or(built.len());
        built.truncate(new_len);
    }
    if built.len() < cap {
        write_u16_z(path, &built, cap);
        std::ptr::write_unaligned(pcch_path, built.len() as u32);
        S_OK
    } else {
        std::ptr::write_unaligned(pcch_path, (built.len() + 1) as u32);
        E_POINTER
    }
}

pub unsafe extern "win64" fn PathCreateFromUrlA(
    url: LPCSTR,
    path: LPSTR,
    pcch_path: *mut u32,
    reserved: u32,
) -> HRESULT {
    if url.is_null() || path.is_null() || pcch_path.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(pcch_path) as usize;
    if cap == 0 {
        return E_INVALIDARG;
    }
    let url_w = crate::strings::to_wide_z(&crate::strings::from_ansi(url));
    let mut wlen: u32 = MAX_PATH_CHARS as u32;
    let mut wbuf = vec![0u16; wlen as usize];
    let mut hr = PathCreateFromUrlW(url_w.as_ptr(), wbuf.as_mut_ptr(), &mut wlen, reserved);
    if hr == E_POINTER {
        wbuf.resize(wlen as usize, 0);
        hr = PathCreateFromUrlW(url_w.as_ptr(), wbuf.as_mut_ptr(), &mut wlen, reserved);
    }
    if hr != S_OK {
        return hr;
    }
    let s = String::from_utf16_lossy(&wbuf[..wlen as usize]);
    if s.len() < cap {
        crate::strings::write_ansi_trunc(&s, path, cap);
        std::ptr::write_unaligned(pcch_path, s.len() as u32);
        S_OK
    } else {
        std::ptr::write_unaligned(pcch_path, (s.len() + 1) as u32);
        E_POINTER
    }
}

pub unsafe extern "win64" fn PathAddBackslashW(path: LPWSTR) -> LPWSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    while std::ptr::read_unaligned(path.add(len)) != 0 {
        len += 1;
        if len >= MAX_PATH_CHARS {
            return std::ptr::null_mut();
        }
    }
    let mut p = path.add(len);
    if len > 0 && std::ptr::read_unaligned(p.sub(1)) != b'\\' as u16 {
        if len + 1 >= MAX_PATH_CHARS {
            return std::ptr::null_mut();
        }
        std::ptr::write_unaligned(p, b'\\' as u16);
        std::ptr::write_unaligned(p.add(1), 0);
        p = p.add(1);
    }
    p
}

pub unsafe extern "win64" fn PathAddBackslashA(path: LPSTR) -> LPSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    while std::ptr::read_unaligned(path.add(len)) != 0 {
        len += 1;
        if len >= MAX_PATH_CHARS {
            return std::ptr::null_mut();
        }
    }
    let mut p = path.add(len);
    if len > 0 && std::ptr::read_unaligned(p.sub(1)) != b'\\' {
        if len + 1 >= MAX_PATH_CHARS {
            return std::ptr::null_mut();
        }
        std::ptr::write_unaligned(p, b'\\');
        std::ptr::write_unaligned(p.add(1), 0);
        p = p.add(1);
    }
    p
}

pub unsafe extern "win64" fn PathRemoveBackslashW(path: LPWSTR) -> LPWSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    while std::ptr::read_unaligned(path.add(len)) != 0 {
        len += 1;
    }
    if len == 0 {
        return path;
    }
    let last = path.add(len - 1);
    let is_root = (len == 1 && std::ptr::read_unaligned(path) == b'\\' as u16)
        || (len == 3
            && (std::ptr::read_unaligned(path) as u8).is_ascii_alphabetic()
            && std::ptr::read_unaligned(path) < 0x80
            && std::ptr::read_unaligned(path.add(1)) == b':' as u16
            && std::ptr::read_unaligned(path.add(2)) == b'\\' as u16);
    if !is_root && std::ptr::read_unaligned(last) == b'\\' as u16 {
        std::ptr::write_unaligned(last, 0);
    }
    last
}

pub unsafe extern "win64" fn PathRemoveBackslashA(path: LPSTR) -> LPSTR {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    while std::ptr::read_unaligned(path.add(len)) != 0 {
        len += 1;
    }
    if len == 0 {
        return path;
    }
    let last = path.add(len - 1);
    let is_root = (len == 1 && std::ptr::read_unaligned(path) == b'\\')
        || (len == 3
            && std::ptr::read_unaligned(path).is_ascii_alphabetic()
            && std::ptr::read_unaligned(path.add(1)) == b':'
            && std::ptr::read_unaligned(path.add(2)) == b'\\');
    if !is_root && std::ptr::read_unaligned(last) == b'\\' {
        std::ptr::write_unaligned(last, 0);
    }
    last
}

pub unsafe extern "win64" fn PathMatchSpecW(file: LPCWSTR, spec: LPCWSTR) -> BOOL {
    if file.is_null() || spec.is_null() {
        return FALSE;
    }
    let f = from_wide(file);
    let sp = from_wide(spec);
    if sp == "*.*" {
        return TRUE;
    }
    sp.split(';')
        .any(|pat| crate::kernel32::file::wildcard_match(pat.trim(), &f)) as BOOL
}

pub unsafe extern "win64" fn PathMatchSpecA(file: LPCSTR, spec: LPCSTR) -> BOOL {
    if file.is_null() || spec.is_null() {
        return FALSE;
    }
    let f = crate::strings::from_ansi(file);
    let sp = crate::strings::from_ansi(spec);
    if sp == "*.*" {
        return TRUE;
    }
    sp.split(';')
        .any(|pat| crate::kernel32::file::wildcard_match(pat.trim(), &f)) as BOOL
}

pub unsafe extern "win64" fn StrStrIW(first: LPCWSTR, srch: LPCWSTR) -> LPWSTR {
    if first.is_null() || srch.is_null() {
        return std::ptr::null_mut();
    }
    let hay = from_wide(first);
    let ndl = from_wide(srch);
    if ndl.is_empty() {
        return std::ptr::null_mut();
    }
    let h_lo = hay.to_ascii_lowercase();
    let n_lo = ndl.to_ascii_lowercase();
    if let Some(byte_idx) = h_lo.find(&n_lo) {
        let utf16_idx = hay[..byte_idx].encode_utf16().count();
        first.add(utf16_idx) as LPWSTR
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn StrStrIA(first: LPCSTR, srch: LPCSTR) -> LPSTR {
    if first.is_null() || srch.is_null() {
        return std::ptr::null_mut();
    }
    let hay = crate::strings::from_ansi(first);
    let ndl = crate::strings::from_ansi(srch);
    if ndl.is_empty() {
        return std::ptr::null_mut();
    }
    let h_lo = hay.to_ascii_lowercase();
    let n_lo = ndl.to_ascii_lowercase();
    if let Some(idx) = h_lo.find(&n_lo) {
        first.add(idx) as LPSTR
    } else {
        std::ptr::null_mut()
    }
}

// ---------------------------------------------------------------------------
// `StrCmpLogicalW` (exact Windows / Wine 11.23 `SORT_DIGITSASNUMBERS` behavior)
// Based on Wine 11.23 `dlls/kernelbase/string.c` and `dlls/kernelbase/locale.c`
// (`get_digit_zero_char` / `append_digit_weights`, LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

fn get_digit_zero_char(ch: u16) -> u16 {
    const ZEROES: [u16; 28] = [
        0x0030, 0x0660, 0x06F0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66,
        0x0CE6, 0x0D66, 0x0E50, 0x0ED0, 0x0F20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946,
        0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xAA50, 0xFF10,
    ];
    let mut lo = 0isize;
    let mut hi = (ZEROES.len() - 1) as isize;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let z = ZEROES[mid as usize];
        if ch >= z && ch <= z + 9 {
            return z;
        }
        if z < ch {
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    0
}

fn build_logical_sortkey(units: &[u16]) -> (Vec<u32>, Vec<u16>) {
    // Primary weight buckets matching Windows `sortdefault.nls`:
    //   0x0001_xxxx : BMP punctuation & symbols (before digits)
    //   0x0002_xxxx : Digit runs (`SORT_DIGITSASNUMBERS`, 19-digit groups, leading-zero tie-break)
    //   0x0003_xxxx : BMP letters (case-insensitive)
    //   0x0004_xxxx : Supplementary-plane characters / unmatched surrogates (after BMP letters)
    let mut primary: Vec<u32> = Vec::with_capacity(units.len() * 2);
    let mut secondary: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        let zero = get_digit_zero_char(u);
        if zero != 0 {
            let mut vals = [0u8; 19];
            vals[0] = (u - zero) as u8;
            let mut len = 1usize;
            while len < 19 && i + len < units.len() {
                let c = units[i + len];
                if c < zero || c > zero + 9 {
                    break;
                }
                vals[len] = (c - zero) as u8;
                len += 1;
            }
            let mut lzero = 0usize;
            while lzero < len && vals[lzero] == 0 {
                lzero += 1;
            }
            // Emit Wine's `append_digit_weights` key structure inside bucket 0x0002:
            //   [0x0002_0002, 0x0002_0002 + (len - lzero), packed significant digits..., 0x0002_00FE - lzero]
            primary.push(0x0002_0002);
            primary.push(0x0002_0002 + (len - lzero) as u32);
            let mut carry: u8 = 2;
            for k in lzero..len {
                if (len - k) % 2 == 1 {
                    primary.push(0x0002_0000 | (((carry as u32) << 4) + vals[k] as u32 + 2));
                } else {
                    carry = vals[k] + 2;
                }
            }
            primary.push(0x0002_00FE - lzero as u32);
            // Secondary weight breaks fullwidth/script ties (`"123" < "１２３"`).
            secondary.push(if zero == 0x0030 { 0 } else { zero });
            i += len;
            continue;
        }

        // Decode surrogate pair if present.
        if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            let cp = 0x10000 + (((u as u32 - 0xD800) << 10) | (units[i + 1] as u32 - 0xDC00));
            primary.push(0x0004_0000 | (cp & 0x001F_FFFF));
            secondary.push(0);
            i += 2;
            continue;
        }

        if let Some(ch) = char::from_u32(u as u32) {
            if ch.is_alphabetic() {
                // Fullwidth Latin letters fold to ASCII primary with fullwidth secondary weight.
                let (base_cp, width_w) = if (0xFF21..=0xFF3A).contains(&u) {
                    ((u - 0xFF21 + b'a' as u16) as u32, 1u16)
                } else if (0xFF41..=0xFF5A).contains(&u) {
                    ((u - 0xFF41 + b'a' as u16) as u32, 1u16)
                } else {
                    let folded = ch.to_lowercase().next().unwrap_or(ch) as u32;
                    (folded, 0u16)
                };
                primary.push(0x0003_0000 | base_cp);
                secondary.push(width_w);
            } else {
                // Punctuation, whitespace, and BMP symbols sort before digits.
                primary.push(0x0001_0000 | (u as u32));
                secondary.push(0);
            }
        } else {
            primary.push(0x0004_0000 | (u as u32));
            secondary.push(0);
        }
        i += 1;
    }
    (primary, secondary)
}

fn cmp_logical_u16(a: &[u16], b: &[u16]) -> i32 {
    let (pa, sa) = build_logical_sortkey(a);
    let (pb, sb) = build_logical_sortkey(b);
    match pa.cmp(&pb).then_with(|| sa.cmp(&sb)) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// Based on Wine 11.23 `dlls/kernelbase/string.c` (`StrCmpLogicalW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn StrCmpLogicalW(str1: LPCWSTR, str2: LPCWSTR) -> i32 {
    // Matches `CompareStringW(..., NULL, ...) - CSTR_EQUAL == 0 - 2 == -2` on Windows/Wine.
    if str1.is_null() || str2.is_null() {
        return -2;
    }
    let a = read_u16_z(str1);
    let b = read_u16_z(str2);
    cmp_logical_u16(&a, &b)
}

// ---------------------------------------------------------------------------
// `SHCreateItemFromParsingName` & `IShellItem` (filesystem items)
// ---------------------------------------------------------------------------

const SIGDN_NORMALDISPLAY: u32 = 0x0000_0000;
const SIGDN_PARENTRELATIVEPARSING: u32 = 0x8001_8001;
const SIGDN_DESKTOPABSOLUTEPARSING: u32 = 0x8002_8000;
const SIGDN_PARENTRELATIVEEDITING: u32 = 0x8003_1001;
const SIGDN_DESKTOPABSOLUTEEDITING: u32 = 0x8004_C000;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const SIGDN_URL: u32 = 0x8006_8000;
const SIGDN_PARENTRELATIVEFORADDRESSBAR: u32 = 0x8007_C001;
const SIGDN_PARENTRELATIVE: u32 = 0x8008_0001;
const SIGDN_PARENTRELATIVEFORUI: u32 = 0x8009_4001;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        ((code & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

fn percent_decode_utf8(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn known_folder_name_path(name: &str) -> Option<String> {
    let u = user();
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "desktop" => format!("C:\\users\\{u}\\Desktop"),
        "personal" | "my documents" | "documents" => format!("C:\\users\\{u}\\Documents"),
        "local appdata" | "localappdata" => format!("C:\\users\\{u}\\AppData\\Local"),
        "localappdatalow" | "locallow" => format!("C:\\users\\{u}\\AppData\\LocalLow"),
        "appdata" | "roamingappdata" | "roaming appdata" => format!("C:\\users\\{u}\\AppData\\Roaming"),
        "savedgames" | "saved games" => format!("C:\\users\\{u}\\Saved Games"),
        "downloads" => format!("C:\\users\\{u}\\Downloads"),
        "profile" | "userprofile" => format!("C:\\users\\{u}"),
        "pictures" | "my pictures" => format!("C:\\users\\{u}\\Pictures"),
        "music" | "my music" => format!("C:\\users\\{u}\\Music"),
        "videos" | "my video" | "my videos" => format!("C:\\users\\{u}\\Videos"),
        "favorites" => format!("C:\\users\\{u}\\Favorites"),
        "common appdata" | "programdata" => "C:\\ProgramData".into(),
        "public" => "C:\\users\\Public".into(),
        "common documents" | "publicdocuments" => "C:\\users\\Public\\Documents".into(),
        "common desktop" | "publicdesktop" => "C:\\users\\Public\\Desktop".into(),
        "windows" => "C:\\Windows".into(),
        "system" | "system32" => "C:\\Windows\\System32".into(),
        "systemx86" | "syswow64" => "C:\\Windows\\SysWOW64".into(),
        "fonts" => "C:\\Windows\\Fonts".into(),
        "programfiles" | "program files" => "C:\\Program Files".into(),
        "programfilesx86" | "program files (x86)" => "C:\\Program Files (x86)".into(),
        "startup" => format!("C:\\users\\{u}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
        _ => return None,
    })
}

/// Resolve supported `file:///` URLs, `shell:<KnownFolderName>`, and filesystem-backed
/// `::{<FOLDERID>}` / `shell:::{<FOLDERID>}` parsing names into `(win_path, is_known_folder_root)`.
fn resolve_filesystem_parsing_name(raw: &str) -> Option<(String, bool)> {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("file:///")
        .or_else(|| lower.strip_prefix("file://localhost/"))
    {
        let start = s.len() - rest.len();
        let decoded = percent_decode_utf8(&s[start..]).replace('/', "\\");
        if decoded.len() >= 2 && decoded.as_bytes()[1] == b':' {
            return Some((decoded, false));
        }
        return None;
    }

    // `::{<FOLDERID>}[\\subpath]` or `shell:::{<FOLDERID>}[\\subpath]`
    let guid_body = if let Some(r) = lower.strip_prefix("shell:::") {
        Some(&s[s.len() - r.len()..])
    } else if let Some(r) = s.strip_prefix("::") {
        Some(r)
    } else {
        None
    };
    if let Some(body) = guid_body {
        if body.starts_with('{') {
            if let Some(end) = body.find('}') {
                let guid = body[..=end].to_ascii_uppercase();
                let mapped = wine_redirect::known(&guid, std::ptr::null_mut(), 0).ok()?;
                let is_default = mapped.is_none();
                if let Some(base) = mapped.or_else(|| known_folder_path(&guid)) {
                    let tail = body[end + 1..].trim_start_matches(['\\', '/']);
                    return Some(if tail.is_empty() {
                        (base, is_default)
                    } else {
                        (format!("{base}\\{}", tail.replace('/', "\\")), false)
                    });
                }
            }
        }
        return None;
    }

    // `shell:<KnownFolderName>[\\subpath]`
    if let Some(r) = lower.strip_prefix("shell:") {
        let body = &s[s.len() - r.len()..];
        let (head, tail) = match body.find(['\\', '/']) {
            Some(pos) => (&body[..pos], body[pos + 1..].trim_start_matches(['\\', '/'])),
            None => (body, ""),
        };
        let mapped = wine_redirect::named(head).ok()?;
        let is_default = mapped.is_none();
        if let Some(base) = mapped.or_else(|| known_folder_name_path(head)) {
            return Some(if tail.is_empty() {
                (base, is_default)
            } else {
                (format!("{base}\\{}", tail.replace('/', "\\")), false)
            });
        }
    }
    None
}

/// Reject virtual shell namespaces, CLSID parsing paths, URI schemes, and UNC network shares
/// before falling through to the local Windows VFS.
fn is_unsupported_shell_namespace(raw: &str) -> bool {
    let s = raw.trim_start();
    if s.starts_with("::{") || s.starts_with(":::{") {
        return true;
    }
    if s.starts_with("\\\\") || s.starts_with("//") {
        // Allow extended-length local/device prefixes handled by `crate::path::normalize`.
        let up = s.replace('/', "\\").to_ascii_uppercase();
        if !(up.starts_with("\\\\?\\") || up.starts_with("\\\\.\\")) {
            return true;
        }
    }
    if s.contains("://") {
        return true;
    }
    if let Some(colon) = s.find(':') {
        // A single ASCII letter before ':' is a Windows drive spec (e.g. `C:\...`);
        // multi-character prefixes before ':' (e.g. `shell:`, `ms-settings:`, `knownfolder:`)
        // are namespace/URI schemes we do not implement.
        if colon >= 2 {
            let scheme = &s[..colon];
            if !scheme.contains('\\')
                && !scheme.contains('/')
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            {
                return true;
            }
        }
    }
    false
}

fn shell_item_leaf_name(win_path: &str) -> String {
    let trimmed = win_path.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return format!("{}\\", trimmed.to_ascii_uppercase());
    }
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(win_path)
        .to_string()
}

fn shell_item_parent_win_path(win_path: &str) -> Option<String> {
    let trimmed = win_path.trim_end_matches('\\');
    // Drive root (`C:` / `C:\`) has no filesystem parent (its parent is virtual "This PC").
    if trimmed.len() <= 2 && trimmed.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let pos = trimmed.rfind('\\')?;
    let parent = &trimmed[..pos];
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        Some(format!("{parent}\\"))
    } else if parent.is_empty() {
        None
    } else {
        Some(parent.to_string())
    }
}

fn format_file_url(win_path: &str) -> String {
    let mut out = String::from("file:///");
    for ch in win_path.chars() {
        match ch {
            '\\' => out.push('/'),
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            c => out.push(c),
        }
    }
    out
}

unsafe fn alloc_cotask_wide(s: &str) -> *mut u16 {
    let wide = crate::strings::to_wide_z(s);
    let bytes = wide.len().saturating_mul(2);
    let p = crate::misc::ole32::CoTaskMemAlloc(bytes) as *mut u16;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
    p
}

// ---------------------------------------------------------------------------
// PIDL (`ITEMIDLIST`) helpers
// Based on Wine 11.23 `dlls/shell32/pidl.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

const PT_GUID: u8 = 0x1F;
const PT_DRIVE1: u8 = 0x2F;
const PT_FOLDER: u8 = 0x31;
const PT_VALUE: u8 = 0x32;
const PT_UNICODE_FLAG: u8 = 0x04;
const PIDL_BEEF0004: u32 = 0xBEEF_0004;

/// `CLSID_MyComputer` (`{20D04FE0-3AEA-1069-A2D8-08002B30309D}`) used as the root GUID item
/// for absolute filesystem PIDLs.
const CLSID_MY_COMPUTER_BYTES: [u8; 16] = [
    0xE0, 0x4F, 0xD0, 0x20, 0xEA, 0x3A, 0x69, 0x10, 0xA2, 0xD8, 0x08, 0x00, 0x2B, 0x30, 0x30, 0x9D,
];

fn append_pidl_guid_item(buf: &mut Vec<u8>, guid_bytes: &[u8; 16]) {
    let cb: u16 = 20;
    buf.extend_from_slice(&cb.to_le_bytes());
    buf.push(PT_GUID);
    buf.push(0); // dummy
    buf.extend_from_slice(guid_bytes);
}

fn append_pidl_drive_item(buf: &mut Vec<u8>, drive_letter: u8) {
    // 25-byte `SHITEMID`: cb(2) + type(1) + "X:\\\0"(4) + 18 zero padding bytes.
    let cb: u16 = 25;
    buf.extend_from_slice(&cb.to_le_bytes());
    buf.push(PT_DRIVE1);
    buf.push(drive_letter.to_ascii_uppercase());
    buf.push(b':');
    buf.push(b'\\');
    buf.push(0);
    buf.resize(buf.len() + 18, 0);
}

fn append_pidl_fs_item(buf: &mut Vec<u8>, name: &str, is_dir: bool, file_size: u32, attrs: u16) {
    let start = buf.len();
    buf.extend_from_slice(&0u16.to_le_bytes()); // cb placeholder
    buf.push(if is_dir { PT_FOLDER } else { PT_VALUE });
    buf.push(0); // dummy
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // file date
    buf.extend_from_slice(&0u16.to_le_bytes()); // file time
    buf.extend_from_slice(&attrs.to_le_bytes());

    // Short/ANSI name (ASCII fallback for non-ASCII chars), NUL-terminated and even-padded.
    for ch in name.chars() {
        buf.push(if ch.is_ascii() && ch != '\0' { ch as u8 } else { b'_' });
    }
    buf.push(0);
    if (buf.len() - start) % 2 != 0 {
        buf.push(0);
    }

    // `FileStructW` (0xBEEF0004) UTF-16LE extension block matching Windows/Wine layout.
    let ext_offset = (buf.len() - start) as u16;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let ext_len = (20 + wide.len() * 2 + 2) as u16;
    buf.extend_from_slice(&ext_len.to_le_bytes());
    buf.extend_from_slice(&0x0003u16.to_le_bytes()); // version
    buf.extend_from_slice(&PIDL_BEEF0004.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // create date
    buf.extend_from_slice(&0u16.to_le_bytes()); // create time
    buf.extend_from_slice(&0u16.to_le_bytes()); // access date
    buf.extend_from_slice(&0u16.to_le_bytes()); // access time
    buf.extend_from_slice(&0x002Au16.to_le_bytes()); // unknown
    buf.extend_from_slice(&0u16.to_le_bytes()); // unknown2
    for u in &wide {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&ext_offset.to_le_bytes());

    let total_cb = (buf.len() - start) as u16;
    buf[start..start + 2].copy_from_slice(&total_cb.to_le_bytes());
}

fn build_pidl_bytes_for_path(win_path: &str, leaf_is_dir: bool, leaf_size: u32, leaf_attrs: u16) -> Option<Vec<u8>> {
    let norm = crate::path::normalize(win_path);
    let b = norm.as_bytes();
    if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return None;
    }
    let mut out = Vec::with_capacity(64 + norm.len() * 3);
    append_pidl_guid_item(&mut out, &CLSID_MY_COMPUTER_BYTES);
    append_pidl_drive_item(&mut out, b[0]);

    let rest = norm[2..].trim_matches('\\');
    if !rest.is_empty() {
        let parts: Vec<&str> = rest.split('\\').filter(|p| !p.is_empty()).collect();
        for (idx, part) in parts.iter().enumerate() {
            let is_last = idx + 1 == parts.len();
            let (is_dir, sz, at) = if is_last {
                (leaf_is_dir, leaf_size, leaf_attrs)
            } else {
                (true, 0, FILE_ATTRIBUTE_DIRECTORY as u16)
            };
            append_pidl_fs_item(&mut out, part, is_dir, sz, at);
        }
    }
    out.extend_from_slice(&0u16.to_le_bytes()); // terminator
    Some(out)
}

// Individual lists are capped at the same 1 MiB used by the shell parser.
// Repeated child pointers and repeated large parents must not expand a small
// guest pointer array into unbounded host-side selections.
const MAX_SELECTION_BYTES: usize = 64 * 1024 * 1024;
const MAX_SELECTION_ITEMS: usize = MAX_SELECTION_BYTES / 256;

unsafe fn pidl_byte_len(pidl: *const u8) -> usize {
    use crate::kernel32::memory::inaccessible;
    if pidl.is_null() {
        return 0;
    }
    // An allocator-owned PIDL can end mid-page. Check the exact extent
    // as well as page permissions before fetching each nested length.
    let extent = crate::heap::size(pidl.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut off = 0usize;
    loop {
        if off + 2 > extent {
            return 0;
        }
        let field = pidl.wrapping_add(off);
        if inaccessible(field as usize, 2, false).is_some() {
            return 0;
        }
        let cb = field.cast::<u16>().read_unaligned() as usize;
        if cb == 0 {
            // Headers alone do not establish that all intervening bytes are
            // readable. The complete span is subsequently copied by ILClone.
            return if inaccessible(pidl as usize, off + 2, false).is_none() { off + 2 } else { 0 };
        }
        if cb < 2 || off + cb > 0x10_0000 {
            return 0;
        }
        off += cb;
    }
}

unsafe fn read_pidl_bytes(pidl: *const u8) -> Option<Vec<u8>> {
    let len = pidl_byte_len(pidl);
    if len < 2 {
        return None;
    }
    let mut v = Vec::<u8>::new();
    v.try_reserve_exact(len).ok()?;
    std::ptr::copy_nonoverlapping(pidl, v.as_mut_ptr(), len);
    v.set_len(len);
    Some(v)
}

unsafe fn alloc_cotask_bytes(data: &[u8]) -> *mut u8 {
    let p = crate::misc::ole32::CoTaskMemAlloc(data.len()) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    p
}

fn decode_pidl_item_fs_name(item: &[u8]) -> Option<String> {
    if item.len() < 15 {
        return None;
    }
    let ty = item[2];
    // Try trailing `FileStructW` (0xBEEF0004) extension first.
    if item.len() >= 22 {
        let ext_off = u16::from_le_bytes([item[item.len() - 2], item[item.len() - 1]]) as usize;
        if ext_off >= 14 && ext_off + 20 <= item.len() - 2 {
            let sig = u32::from_le_bytes([
                item[ext_off + 4],
                item[ext_off + 5],
                item[ext_off + 6],
                item[ext_off + 7],
            ]);
            if sig == PIDL_BEEF0004 {
                let mut units = Vec::new();
                let mut pos = ext_off + 20;
                while pos + 1 < item.len() - 2 {
                    let u = u16::from_le_bytes([item[pos], item[pos + 1]]);
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                    pos += 2;
                }
                if !units.is_empty() {
                    return Some(String::from_utf16_lossy(&units));
                }
            }
        }
    }
    // Fallback: inline UTF-16 (`PT_UNICODE_FLAG`) or ANSI string at offset 14.
    if (ty & PT_UNICODE_FLAG) != 0 {
        let mut units = Vec::new();
        let mut pos = 14;
        while pos + 1 < item.len() {
            let u = u16::from_le_bytes([item[pos], item[pos + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
            pos += 2;
        }
        (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
    } else {
        let end = item[14..].iter().position(|&b| b == 0).unwrap_or(item.len() - 14);
        if end == 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&item[14..14 + end]).into_owned())
    }
}

fn decode_pidl_bytes_to_path(bytes: &[u8]) -> Option<String> {
    let mut off = 0usize;
    let mut base: Option<String> = None;
    let mut parts: Vec<String> = Vec::new();

    while off + 2 <= bytes.len() {
        let cb = u16::from_le_bytes([bytes[off], bytes[off + 1]]) as usize;
        if cb == 0 {
            break;
        }
        if cb < 3 || off + cb > bytes.len() {
            return None;
        }
        let item = &bytes[off..off + cb];
        let ty = item[2];
        match ty {
            PT_GUID => {
                if item.len() >= 20 {
                    let guid_slice = &item[4..20];
                    if guid_slice == CLSID_MY_COMPUTER_BYTES {
                        // Virtual "This PC" prefix before drive item.
                    } else if let Some(g) = crate::com::Guid::from_bytes(guid_slice.try_into().ok()?)
                        .to_string_braced_opt()
                    {
                        let mapped = wine_redirect::known(&g, std::ptr::null_mut(), 0).ok()?;
                        if let Some(kf) = mapped.or_else(|| known_folder_path(&g)) {
                            base = Some(kf);
                        } else {
                            return None;
                        }
                    }
                }
            }
            0x21 if cb == 0x29 && base.is_none() && parts.is_empty() => {
                let guid = crate::com::Guid::from_bytes(item[0x19..].try_into().ok()?);
                let root = format!(r"\\?\Volume{}\", guid.to_string_braced_opt()?);
                base = Some(crate::kernel32::file::drive_for_volume(&root)?);
            }
            0x23 | 0x25 | 0x29 | 0x2E | PT_DRIVE1 => {
                let raw = &item[3..];
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let drv = String::from_utf8_lossy(&raw[..end]).into_owned();
                if drv.len() >= 2 && drv.as_bytes()[1] == b':' {
                    base = Some(drv);
                } else {
                    return None;
                }
            }
            PT_FOLDER | PT_VALUE | 0x35 | 0x36 => {
                let name = decode_pidl_item_fs_name(item)?;
                parts.push(name);
            }
            _ => return None,
        }
        off += cb;
    }

    let mut path = base?;
    if parts.is_empty() {
        if path.len() == 2 && path.as_bytes()[1] == b':' {
            path.push('\\');
        }
        return Some(path);
    }
    let mut trimmed = path.trim_end_matches('\\').to_string();
    for p in parts {
        trimmed.push('\\');
        trimmed.push_str(&p);
    }
    Some(trimmed)
}

trait GuidBracedExt {
    fn to_string_braced_opt(&self) -> Option<String>;
}

impl GuidBracedExt for crate::com::Guid {
    fn to_string_braced_opt(&self) -> Option<String> {
        Some(format!(
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.d1, self.d2, self.d3,
            self.d4[0], self.d4[1],
            self.d4[2], self.d4[3], self.d4[4], self.d4[5], self.d4[6], self.d4[7]
        ))
    }
}

// Wine's legacy unsuffixed shell exports use UTF-16 on NT.
pub unsafe extern "win64" fn PathGetExtension(path: LPCWSTR, _reserved1: u32, _reserved2: u32) -> LPWSTR {
    let dot = PathFindExtensionW(path);
    if dot.is_null() || dot.read_unaligned() == 0 {
        dot
    } else {
        dot.add(1)
    }
}

pub unsafe extern "win64" fn PathIsExe(path: LPCWSTR) -> BOOL {
    let ext = PathGetExtension(path, 0, 0);
    if ext.is_null() {
        return FALSE;
    }
    let units = crate::strings::read_wide_units_z(ext, 4);
    if units.len() != 3 || units.iter().any(|&c| c > 0x7f) {
        return FALSE;
    }
    let suffix = [units[0] as u8, units[1] as u8, units[2] as u8];
    [b"exe", b"com", b"pif", b"cmd", b"bat", b"scf", b"scr"]
        .iter()
        .any(|ext| suffix.eq_ignore_ascii_case(*ext)) as BOOL
}

pub unsafe extern "win64" fn IsLFNDriveW(path: LPCWSTR) -> BOOL {
    use std::ptr::null_mut;
    let mut component = 0;
    let ok = crate::kernel32::file::GetVolumeInformationW(
        path, null_mut(), 0, null_mut(), &mut component, null_mut(), null_mut(), 0,
    );
    (ok != FALSE && component > 12) as BOOL
}

pub unsafe extern "win64" fn IsLFNDriveA(path: LPCSTR) -> BOOL {
    use std::ptr::null_mut;
    let mut component = 0;
    let ok = crate::kernel32::file::GetVolumeInformationA(
        path, null_mut(), 0, null_mut(), &mut component, null_mut(), null_mut(), 0,
    );
    (ok != FALSE && component > 12) as BOOL
}

// Wine 12.0-rc2 dlls/shell32/shellreg.c (Copyright 2000 Juergen Schmied,
// LGPL-2.1-or-later). The session key belongs to the guest registry.
pub unsafe extern "win64" fn SHCreateSessionKey(access: u32, out: *mut HANDLE) -> HRESULT {
    use crate::kernel32::process::{GetCurrentProcessId, ProcessIdToSessionId};
    use std::ptr::null_mut;
    if !out.is_null() {
        out.write_unaligned(null_mut());
    }
    if access == 0 {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    let mut session = 0;
    if out.is_null() || ProcessIdToSessionId(GetCurrentProcessId(), &mut session) == FALSE {
        return E_INVALIDARG;
    }
    let key = crate::strings::to_wide_z(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}"
    ));
    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const REG_OPTION_VOLATILE: u32 = 1;
    hresult_from_win32(crate::advapi32::RegCreateKeyExW(
        HKCU, key.as_ptr(), 0, null_mut(), REG_OPTION_VOLATILE, access, null_mut(), out, null_mut(),
    ))
}

pub unsafe extern "win64" fn SHCreateStdEnumFmtEtc(
    count: u32,
    formats: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    super::urlmon::create_format_enum(count, formats.cast(), out, true)
}

// Shell PIDL streams contain a little-endian WORD size followed by that
// many bytes, including the terminating zero SHITEMID. A null list has size 0.
fn valid_stream_pidl(bytes: &[u8]) -> bool {
    let mut remaining = bytes;
    while remaining.len() >= 2 {
        let item = u16::from_le_bytes([remaining[0], remaining[1]]) as usize;
        if item == 0 {
            return remaining.len() == 2;
        }
        if item < 2 || item > remaining.len() {
            return false;
        }
        remaining = &remaining[item..];
    }
    false
}

pub unsafe extern "win64" fn ILSaveToStream(stream: *mut c_void, pidl: *const u8) -> HRESULT {
    use super::shcore::IStream_Write;
    if stream.is_null() {
        return E_INVALIDARG;
    }
    let data = if pidl.is_null() {
        Vec::new()
    } else {
        let Some(data) = read_pidl_bytes(pidl) else { return E_INVALIDARG };
        data
    };
    let Ok(size) = u16::try_from(data.len()) else { return E_INVALIDARG };
    crate::com::com_call_add_ref(stream);
    let mut hr = IStream_Write(stream, size.to_le_bytes().as_ptr().cast(), 2);
    if hr >= 0 && size != 0 {
        hr = IStream_Write(stream, data.as_ptr().cast(), size as u32);
    }
    crate::com::com_call_release(stream);
    if hr < 0 { E_FAIL } else { S_OK }
}

pub unsafe extern "win64" fn ILLoadFromStream(stream: *mut c_void, out: *mut *mut u8) -> HRESULT {
    use super::shcore::IStream_Read;
    if stream.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let previous = out.read_unaligned();
    out.write_unaligned(std::ptr::null_mut());
    ILFree(previous);
    crate::com::com_call_add_ref(stream);
    let mut header = [0u8; 2];
    let mut hr = IStream_Read(stream, header.as_mut_ptr().cast(), 2);
    let size = u16::from_le_bytes(header);
    let mut data = Vec::new();
    if hr >= 0 && size != 0 {
        data.resize(size as usize, 0u8);
        hr = IStream_Read(stream, data.as_mut_ptr().cast(), size as u32);
    }
    crate::com::com_call_release(stream);
    if hr < 0 || (size != 0 && !valid_stream_pidl(&data)) {
        return E_FAIL;
    }
    if size != 0 {
        let pidl = alloc_cotask_bytes(&data);
        if pidl.is_null() {
            return E_OUTOFMEMORY;
        }
        out.write_unaligned(pidl);
    }
    S_OK
}

pub unsafe extern "win64" fn SHAlloc(size: u32) -> *mut c_void {
    super::ole32::CoTaskMemAlloc(size as usize)
}

pub unsafe extern "win64" fn SHFree(block: *mut c_void) {
    super::ole32::CoTaskMemFree(block)
}

pub unsafe extern "win64" fn SHGetMalloc(out: *mut *mut c_void) -> HRESULT {
    super::ole32::CoGetMalloc(1, out)
}

/// Returns the total ID list size including the two-byte terminator.
pub unsafe extern "win64" fn ILGetSize(pidl: *const u8) -> u32 {
    pidl_byte_len(pidl) as u32
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILGetNext`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILGetNext(pidl: *const u8) -> *mut u8 {
    if pidl.is_null() {
        return std::ptr::null_mut();
    }
    let cb = std::ptr::read_unaligned(pidl as *const u16) as usize;
    if cb == 0 {
        return std::ptr::null_mut();
    }
    pidl.add(cb) as *mut u8
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILFree`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILFree(pidl: *mut u8) {
    if !pidl.is_null() {
        crate::misc::ole32::CoTaskMemFree(pidl as *mut c_void);
    }
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILClone`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILClone(pidl: *const u8) -> *mut u8 {
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return std::ptr::null_mut();
    };
    alloc_cotask_bytes(&bytes)
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILCloneFirst`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILCloneFirst(pidl: *const u8) -> *mut u8 {
    if pidl.is_null() {
        return std::ptr::null_mut();
    }
    let cb = std::ptr::read_unaligned(pidl as *const u16) as usize;
    if cb == 0 {
        return alloc_cotask_bytes(&[0u8, 0u8]);
    }
    let mut out = vec![0u8; cb + 2];
    std::ptr::copy_nonoverlapping(pidl, out.as_mut_ptr(), cb);
    alloc_cotask_bytes(&out)
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILCombine`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILCombine(pidl1: *const u8, pidl2: *const u8) -> *mut u8 {
    if pidl1.is_null() && pidl2.is_null() {
        return std::ptr::null_mut();
    }
    if pidl1.is_null() {
        return ILClone(pidl2);
    }
    if pidl2.is_null() {
        return ILClone(pidl1);
    }
    let len1 = pidl_byte_len(pidl1);
    let len2 = pidl_byte_len(pidl2);
    if len1 < 2 || len2 < 2 {
        return std::ptr::null_mut();
    }
    let body1 = len1 - 2;
    let total = body1 + len2;
    let out = crate::misc::ole32::CoTaskMemAlloc(total) as *mut u8;
    if out.is_null() {
        return std::ptr::null_mut();
    }
    if body1 > 0 {
        std::ptr::copy_nonoverlapping(pidl1, out, body1);
    }
    std::ptr::copy_nonoverlapping(pidl2, out.add(body1), len2);
    out
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILFindLastID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILFindLastID(pidl: *const u8) -> *mut u8 {
    if pidl.is_null() {
        return std::ptr::null_mut();
    }
    let mut last = pidl;
    let mut cur = pidl;
    loop {
        let cb = std::ptr::read_unaligned(cur as *const u16) as usize;
        if cb == 0 {
            break;
        }
        last = cur;
        cur = cur.add(cb);
    }
    last as *mut u8
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILRemoveLastID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILRemoveLastID(pidl: *mut u8) -> BOOL {
    if pidl.is_null() {
        return FALSE;
    }
    let first_cb = std::ptr::read_unaligned(pidl as *const u16);
    if first_cb == 0 {
        return FALSE;
    }
    let last = ILFindLastID(pidl);
    std::ptr::write_unaligned(last as *mut u16, 0);
    TRUE
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILIsEqual`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILIsEqual(pidl1: *const u8, pidl2: *const u8) -> BOOL {
    if pidl1.is_null() && pidl2.is_null() {
        return TRUE;
    }
    if pidl1.is_null() || pidl2.is_null() {
        return FALSE;
    }
    let (Some(b1), Some(b2)) = (read_pidl_bytes(pidl1), read_pidl_bytes(pidl2)) else {
        return FALSE;
    };
    if b1 == b2 {
        return TRUE;
    }
    if let (Some(p1), Some(p2)) = (decode_pidl_bytes_to_path(&b1), decode_pidl_bytes_to_path(&b2)) {
        return p1.eq_ignore_ascii_case(&p2) as BOOL;
    }
    FALSE
}

// Compare individual IDs, not serialized byte prefixes. The file size,
// attributes and timestamps in two snapshots of a path may be different.
fn same_shell_id(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    match (a.get(2).copied(), b.get(2).copied()) {
        (Some(PT_FOLDER | PT_VALUE | 0x35 | 0x36), Some(PT_FOLDER | PT_VALUE | 0x35 | 0x36)) => {
            match (decode_pidl_item_fs_name(a), decode_pidl_item_fs_name(b)) {
                (Some(x), Some(y)) => x.to_lowercase() == y.to_lowercase(),
                _ => false,
            }
        }
        (Some(0x23 | 0x25 | 0x29 | 0x2e | PT_DRIVE1), Some(0x23 | 0x25 | 0x29 | 0x2e | PT_DRIVE1)) => {
            a.len() >= 5 && b.len() >= 5 && a[3..5].eq_ignore_ascii_case(&b[3..5])
        }
        (Some(PT_GUID), Some(PT_GUID)) => a.len() >= 20 && b.len() >= 20 && a[4..20] == b[4..20],
        _ => false,
    }
}

/// The returned ID belongs to the child list. Equal lists yield its terminator.
pub unsafe extern "win64" fn ILFindChild(parent: *const u8, child: *const u8) -> *mut u8 {
    let (Some(p), Some(c)) = (read_pidl_bytes(parent), read_pidl_bytes(child)) else {
        return std::ptr::null_mut();
    };
    let (mut i, mut j) = (0, 0);
    while i < p.len() - 2 {
        let a = u16::from_le_bytes([p[i], p[i + 1]]) as usize;
        let b = u16::from_le_bytes([c[j], c[j + 1]]) as usize;
        if b == 0 || !same_shell_id(&p[i..i + a], &c[j..j + b]) {
            return std::ptr::null_mut();
        }
        i += a;
        j += b;
    }
    child.add(j).cast_mut()
}

pub unsafe extern "win64" fn ILIsParent(parent: *const u8, child: *const u8, immediate: BOOL) -> BOOL {
    let rest = ILFindChild(parent, child);
    if rest.is_null() {
        return FALSE;
    }
    if immediate == FALSE {
        return TRUE;
    }
    let next = ILGetNext(rest);
    (!next.is_null() && next.cast::<u16>().read_unaligned() == 0) as BOOL
}

/// The second argument is one SHITEMID and need not have an ID-list terminator.
/// Copy it before freeing the original PIDL, as it can point inside that list.
pub unsafe extern "win64" fn ILAppendID(pidl: *mut u8, item: *const u8, end: BOOL) -> *mut u8 {
    if item.is_null() {
        return pidl;
    }
    let cb = item.cast::<u16>().read_unaligned() as usize;
    if cb < 2 {
        return pidl;
    }
    let mut single = vec![0u8; cb + 2];
    std::ptr::copy_nonoverlapping(item, single.as_mut_ptr(), cb);
    let combined = if end != FALSE {
        ILCombine(pidl, single.as_ptr())
    } else {
        ILCombine(single.as_ptr(), pidl)
    };
    ILFree(pidl);
    combined
}

pub unsafe extern "win64" fn SHILCreateFromPath(
    path: LPCWSTR,
    out: *mut *mut u8,
    attributes: *mut u32,
) -> HRESULT {
    let mask = if attributes.is_null() { 0 } else { attributes.read_unaligned() };
    SHParseDisplayName(path, std::ptr::null_mut(), out, mask, attributes)
}

pub unsafe extern "win64" fn SHCloneSpecialIDList(hwnd: HWND, folder: u32, create: BOOL) -> *mut u8 {
    let mut pidl = std::ptr::null_mut();
    let csidl = folder as i32 | if create != FALSE { CSIDL_FLAG_CREATE } else { 0 };
    SHGetFolderLocation(hwnd, csidl, std::ptr::null_mut(), 0, &mut pidl);
    pidl
}

/// Internal parsing helper shared by SHParseDisplayName, ILCreateFromPath*,
/// and `SHCreateItemFromParsingName`.
unsafe fn parse_display_name_internal(
    raw: &str,
    require_exists: bool,
) -> Result<(String, Vec<u8>, u32), HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    let resolved_path = if let Some((mapped, is_known_root)) = resolve_filesystem_parsing_name(raw) {
        if is_known_root {
            ensure_dir(&mapped);
        }
        mapped
    } else if is_unsupported_shell_namespace(raw) {
        log::debug!("shell32: unsupported shell namespace {raw:?}");
        return Err(E_NOTIMPL);
    } else {
        raw.to_string()
    };

    let win_path = crate::path::absolute(&resolved_path);
    let host_path = crate::path::to_host(&win_path);
    let (is_dir, file_size, win_attrs, sfgao) = match host_path.as_ref().map(std::fs::metadata) {
        Some(Ok(meta)) => {
            let is_dir = meta.is_dir();
            let sz = meta.len().min(u32::MAX as u64) as u32;
            let attrs = if is_dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_ARCHIVE
            };
            let sfgao = query_file_info(&win_path, 0, SHGFI_ATTRIBUTES, 0)
                .map(|i| i.sfgao)
                .unwrap_or(if is_dir {
                    SFGAO_FILESYSTEM | SFGAO_FOLDER
                } else {
                    SFGAO_FILESYSTEM
                });
            (is_dir, sz, attrs as u16, sfgao)
        }
        Some(Err(e)) => {
            if require_exists {
                return Err(if e.kind() == std::io::ErrorKind::NotFound {
                    hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
                } else {
                    hresult_from_win32(io_err_win32(&e) as u32)
                });
            }
            let is_dir = win_path.ends_with('\\');
            (
                is_dir,
                0,
                if is_dir { FILE_ATTRIBUTE_DIRECTORY as u16 } else { FILE_ATTRIBUTE_ARCHIVE as u16 },
                if is_dir { SFGAO_FILESYSTEM | SFGAO_FOLDER } else { SFGAO_FILESYSTEM },
            )
        }
        None => {
            if require_exists {
                return Err(hresult_from_win32(err::ERROR_PATH_NOT_FOUND));
            }
            (false, 0, FILE_ATTRIBUTE_ARCHIVE as u16, SFGAO_FILESYSTEM)
        }
    };

    let pidl = build_pidl_bytes_for_path(&win_path, is_dir, file_size, win_attrs)
        .ok_or(E_INVALIDARG)?;
    Ok((win_path, pidl, sfgao))
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHParseDisplayName`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHParseDisplayName(
    psz_name: LPCWSTR,
    _pbc: *mut c_void,
    ppidl: *mut *mut u8,
    sfgao_in: u32,
    psfgao_out: *mut u32,
) -> HRESULT {
    if ppidl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppidl, std::ptr::null_mut());
    if !psfgao_out.is_null() {
        std::ptr::write_unaligned(psfgao_out, 0);
    }
    if psz_name.is_null() {
        return E_INVALIDARG;
    }
    let raw = from_wide(psz_name);
    let (_win_path, pidl_bytes, sfgao) = match parse_display_name_internal(&raw, true) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let ptr = alloc_cotask_bytes(&pidl_bytes);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppidl, ptr);
    if !psfgao_out.is_null() {
        std::ptr::write_unaligned(psfgao_out, sfgao & sfgao_in);
    }
    S_OK
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILCreateFromPathW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILCreateFromPathW(path: LPCWSTR) -> *mut u8 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut pidl: *mut u8 = std::ptr::null_mut();
    if SHParseDisplayName(path, std::ptr::null_mut(), &mut pidl, 0, std::ptr::null_mut()) == S_OK {
        pidl
    } else {
        std::ptr::null_mut()
    }
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILCreateFromPathA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILCreateFromPathA(path: LPCSTR) -> *mut u8 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let w = crate::strings::to_wide_z(&crate::strings::from_ansi(path));
    ILCreateFromPathW(w.as_ptr())
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`ILCreateFromPath`, ordinal 157, LGPL-2.1-or-later).
pub unsafe extern "win64" fn ILCreateFromPath(path: LPCWSTR) -> *mut u8 {
    ILCreateFromPathW(path)
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHSimpleIDListFromPath`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHSimpleIDListFromPath(path: LPCWSTR) -> *mut u8 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let raw = from_wide(path);
    match parse_display_name_internal(&raw, false) {
        Ok((_win_path, pidl_bytes, _)) => alloc_cotask_bytes(&pidl_bytes),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHGetPathFromIDListEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetPathFromIDListEx(
    pidl: *const u8,
    psz_path: LPWSTR,
    cch_path: u32,
    _u_opts: u32,
) -> BOOL {
    if psz_path.is_null() || cch_path == 0 {
        return FALSE;
    }
    std::ptr::write_unaligned(psz_path, 0);
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return FALSE;
    };
    let Some(win_path) = decode_pidl_bytes_to_path(&bytes) else {
        return FALSE;
    };
    let wide: Vec<u16> = win_path.encode_utf16().collect();
    if wide.len() >= cch_path as usize {
        return FALSE;
    }
    write_u16_z(psz_path, &wide, cch_path as usize);
    TRUE
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHGetPathFromIDListW`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetPathFromIDListW(pidl: *const u8, psz_path: LPWSTR) -> BOOL {
    SHGetPathFromIDListEx(pidl, psz_path, MAX_PATH_CHARS as u32, 0)
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHGetPathFromIDListA`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetPathFromIDListA(pidl: *const u8, psz_path: LPSTR) -> BOOL {
    if psz_path.is_null() {
        return FALSE;
    }
    std::ptr::write_unaligned(psz_path, 0);
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return FALSE;
    };
    let Some(win_path) = decode_pidl_bytes_to_path(&bytes) else {
        return FALSE;
    };
    if win_path.len() >= MAX_PATH_CHARS {
        return FALSE;
    }
    crate::strings::write_ansi_trunc(&win_path, psz_path, MAX_PATH_CHARS);
    TRUE
}

pub unsafe extern "win64" fn SHGetPathFromIDList(pidl: *const u8, psz_path: LPSTR) -> BOOL {
    SHGetPathFromIDListA(pidl, psz_path)
}

fn format_sigdn_name(win_path: &str, sigdn_name: u32) -> Option<String> {
    Some(match sigdn_name {
        SIGDN_FILESYSPATH | SIGDN_DESKTOPABSOLUTEPARSING | SIGDN_DESKTOPABSOLUTEEDITING => {
            win_path.to_string()
        }
        SIGDN_NORMALDISPLAY => wine_folders::localized_display_name(win_path)
            .unwrap_or_else(|| shell_item_leaf_name(win_path)),
        SIGDN_PARENTRELATIVEPARSING
        | SIGDN_PARENTRELATIVEEDITING
        | SIGDN_PARENTRELATIVEFORADDRESSBAR
        | SIGDN_PARENTRELATIVE
        | SIGDN_PARENTRELATIVEFORUI => shell_item_leaf_name(win_path),
        SIGDN_URL => format_file_url(win_path),
        _ => return None,
    })
}

/// Based on Wine 11.23 `dlls/shell32/pidl.c` (`SHGetNameFromIDList`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetNameFromIDList(
    pidl: *const u8,
    sigdn_name: u32,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if ppsz_name.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppsz_name, std::ptr::null_mut());
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return E_INVALIDARG;
    };
    let Some(win_path) = decode_pidl_bytes_to_path(&bytes) else {
        return E_INVALIDARG;
    };
    let Some(text) = format_sigdn_name(&win_path, sigdn_name) else {
        return E_INVALIDARG;
    };
    let ptr = alloc_cotask_wide(&text);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_name, ptr);
    S_OK
}

const IID_PERSIST_FOLDER2: crate::com::Guid = crate::com::guid("1ac3d9f0-175c-11d1-95be-00609797ea4f");

unsafe fn get_persisted_pidl(obj: *mut c_void, iid: &crate::com::Guid, out: *mut *mut u8) -> HRESULT {
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    let mut persist = std::ptr::null_mut();
    let hr = com_call_qi(obj, iid, &mut persist);
    if hr < 0 || persist.is_null() {
        return if hr < 0 { hr } else { E_NOINTERFACE };
    }
    // Both IPersistIDList::GetIDList and IPersistFolder2::GetCurFolder
    // occupy slot 5 and return an owned absolute PIDL.
    let result = com_call_slot(persist, 5, out as u64, 0, 0);
    com_call_release(persist);
    result
}

/// Wine 12.0-rc2 dlls/shell32/pidl.c tries persistence interfaces,
/// a single selection from IDataObject and finally the current folder view.
pub unsafe extern "win64" fn SHGetIDListFromObject(
    punk: *mut c_void,
    ppidl: *mut *mut u8,
) -> HRESULT {
    use crate::com::{com_call_qi, com_call_release, com_call_slot, guid, Guid, IID_IPersistIDList, IID_IShellItem};
    const IID_FOLDER_VIEW: Guid = guid("cde725b0-ccc9-4519-917e-325d72fab4ce");
    const IID_SHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
    if ppidl.is_null() {
        return E_POINTER;
    }
    ppidl.write_unaligned(std::ptr::null_mut());
    if punk.is_null() {
        return E_NOINTERFACE;
    }
    for iid in [&IID_IPersistIDList, &IID_PERSIST_FOLDER2] {
        let hr = get_persisted_pidl(punk, iid, ppidl);
        if hr >= 0 {
            return hr;
        }
    }
    let mut data = std::ptr::null_mut();
    if com_call_qi(punk, &dataobject::IID_DATA_OBJECT, &mut data) >= 0 && !data.is_null() {
        let mut item = std::ptr::null_mut();
        let hr = SHGetItemFromDataObject(data, 8, IID_IShellItem.to_bytes().as_ptr(), &mut item);
        com_call_release(data);
        if hr >= 0 && !item.is_null() {
            let result = get_persisted_pidl(item, &IID_IPersistIDList, ppidl);
            com_call_release(item);
            if result >= 0 {
                return result;
            }
        }
    }
    let mut view = std::ptr::null_mut();
    let hr = com_call_qi(punk, &IID_FOLDER_VIEW, &mut view);
    if hr < 0 || view.is_null() {
        return if hr < 0 { hr } else { E_NOINTERFACE };
    }
    let mut folder: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(view, 5, &IID_SHELL_FOLDER as *const _ as u64, &mut folder as *mut _ as u64, 0);
    com_call_release(view);
    if hr < 0 || folder.is_null() {
        return if hr < 0 { hr } else { E_NOINTERFACE };
    }
    // A folder may expose the same view. Only query its persistence
    // interfaces to avoid recursing through circular COM references.
    let mut result = get_persisted_pidl(folder, &IID_IPersistIDList, ppidl);
    if result < 0 {
        result = get_persisted_pidl(folder, &IID_PERSIST_FOLDER2, ppidl);
    }
    com_call_release(folder);
    result
}

/// Based on Wine 11.23 `dlls/shell32/shellpath.c` (`SHGetKnownFolderIDList`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetKnownFolderIDList(
    rfid: *const u8,
    flags: u32,
    tok: HANDLE,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if ppidl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppidl, std::ptr::null_mut());
    let mut path_ptr: LPWSTR = std::ptr::null_mut();
    let hr = SHGetKnownFolderPath(rfid, flags, tok, &mut path_ptr);
    if hr < 0 || path_ptr.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let pidl = SHSimpleIDListFromPath(path_ptr);
    crate::misc::ole32::CoTaskMemFree(path_ptr as *mut c_void);
    if pidl.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppidl, pidl);
    S_OK
}

/// Based on Wine 11.23 `dlls/shell32/shellpath.c` (`SHGetFolderLocation`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHGetFolderLocation(
    hwnd: HWND,
    csidl: i32,
    tok: HANDLE,
    reserved: u32,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if ppidl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppidl, std::ptr::null_mut());
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let mut wbuf = [0u16; MAX_PATH_CHARS];
    let hr = SHGetFolderPathW(hwnd, csidl, tok, 0, wbuf.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let pidl = SHSimpleIDListFromPath(wbuf.as_ptr());
    if pidl.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppidl, pidl);
    S_OK
}

// ---------------------------------------------------------------------------
// `IShellItem` / `IShellItem2` / `IPersistIDList` (`CLSID_ShellItem`)
// Based on Wine 11.23 `dlls/shell32/shellitem.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

const SICHINT_TEST_FILESYSPATH_IF_NOT_EQUAL: u32 = 0x2000_0000;
const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802Bu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

// Standard Windows `PROPERTYKEY` definitions (Wine 11.23 `include/propkey.h`, LGPL-2.1-or-later).
const FMTID_STORAGE: crate::com::Guid =
    crate::com::Guid::new(0xb725f130, 0x47ef, 0x101a, [0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac]);
const FMTID_FILE_NAME: crate::com::Guid =
    crate::com::Guid::new(0x41cf5ae0, 0xf75a, 0x4806, [0xbd, 0x87, 0x59, 0xc7, 0xd9, 0x24, 0x8e, 0xb9]);
const FMTID_ITEM_PATH_DISPLAY: crate::com::Guid =
    crate::com::Guid::new(0xe3e0584c, 0xb788, 0x4a5a, [0xbb, 0x20, 0x7f, 0x5a, 0x44, 0xc9, 0xac, 0xdd]);
const FMTID_PARSING_NAME: crate::com::Guid =
    crate::com::Guid::new(0x28636aa6, 0x953d, 0x11d2, [0xb5, 0xd6, 0x00, 0xc0, 0x4f, 0xd9, 0x18, 0xd0]);
const FMTID_FILE_EXTENSION: crate::com::Guid =
    crate::com::Guid::new(0xe4f10a3c, 0x49e6, 0x405d, [0x82, 0x88, 0xa2, 0x3b, 0xd4, 0xee, 0xaa, 0x6c]);

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: [u8; 16],
    pid: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KnownProperty {
    ItemNameDisplay,
    Size,
    FileAttributes,
    DateModified,
    DateCreated,
    DateAccessed,
    FileName,
    ItemPathDisplay,
    ParsingName,
    FileExtension,
    Version(&'static str),
}

unsafe fn match_property_key(key: *const u8) -> Option<KnownProperty> {
    if key.is_null() {
        return None;
    }
    let pk = std::ptr::read_unaligned(key as *const PropertyKey);
    let g = crate::com::Guid::from_bytes(pk.fmtid);
    if g == FMTID_STORAGE {
        match pk.pid {
            10 => Some(KnownProperty::ItemNameDisplay),
            12 => Some(KnownProperty::Size),
            13 => Some(KnownProperty::FileAttributes),
            14 => Some(KnownProperty::DateModified),
            15 => Some(KnownProperty::DateCreated),
            16 => Some(KnownProperty::DateAccessed),
            _ => None,
        }
    } else if g == FMTID_FILE_NAME && pk.pid == 100 {
        Some(KnownProperty::FileName)
    } else if g == FMTID_ITEM_PATH_DISPLAY && pk.pid == 7 {
        Some(KnownProperty::ItemPathDisplay)
    } else if g == FMTID_PARSING_NAME && pk.pid == 24 {
        Some(KnownProperty::ParsingName)
    } else if g == FMTID_FILE_EXTENSION && pk.pid == 100 {
        Some(KnownProperty::FileExtension)
    } else {
        wine_properties::version_field(g, pk.pid).map(KnownProperty::Version)
    }
}

fn system_time_to_filetime(t: std::time::SystemTime) -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => EPOCH_DIFF_100NS
            .saturating_add(d.as_secs().saturating_mul(10_000_000))
            .saturating_add((d.subsec_nanos() / 100) as u64),
        Err(e) => {
            let d = e.duration();
            EPOCH_DIFF_100NS.saturating_sub(
                d.as_secs()
                    .saturating_mul(10_000_000)
                    .saturating_add((d.subsec_nanos() / 100) as u64),
            )
        }
    }
}

struct ShellItemState {
    pidl: Vec<u8>,
    win_path: String,
}

#[repr(C)]
struct ShellItemObj {
    vtbl_item: *const usize,    // Primary vtable: IUnknown / IShellItem / IShellItem2 (21 slots)
    vtbl_persist: *const usize, // Secondary vtable: IPersist / IPersistIDList (6 slots)
    refcount: std::sync::atomic::AtomicU32,
    state: std::sync::Mutex<ShellItemState>,
    temporary_store: std::sync::OnceLock<crate::com::ComPtr>,
}

impl ShellItemObj {
    fn new_raw(pidl: Vec<u8>, win_path: String) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl_item: shell_item_vtbl(),
            vtbl_persist: shell_item_persist_vtbl(),
            refcount: std::sync::atomic::AtomicU32::new(1),
            state: std::sync::Mutex::new(ShellItemState { pidl, win_path }),
            temporary_store: std::sync::OnceLock::new(),
        }))
    }

    unsafe fn from_persist_iface(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(ShellItemObj, vtbl_persist);
        (iface as *mut u8).sub(off) as *mut Self
    }

    unsafe fn persist_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(ShellItemObj, vtbl_persist);
        (this as *mut u8).add(off) as *mut c_void
    }

    fn snapshot_path(&self) -> Option<String> {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (!g.win_path.is_empty()).then(|| g.win_path.clone())
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        crate::com::write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = crate::com::read_guid_from_bytes(riid) else {
            return E_POINTER;
        };
        if iid == crate::com::IID_IUnknown
            || iid == crate::com::IID_IShellItem
            || iid == crate::com::IID_IShellItem2
        {
            (*this).refcount.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == crate::com::IID_IPersist || iid == crate::com::IID_IPersistIDList {
            (*this).refcount.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::ptr::write_unaligned(ppv, Self::persist_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refcount.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refcount.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn shell_item_qi(
    this: *mut ShellItemObj,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellItemObj::qi_impl(this, riid, ppv)
}

unsafe extern "win64" fn shell_item_add_ref(this: *mut ShellItemObj) -> u32 {
    ShellItemObj::add_ref_impl(this)
}

unsafe extern "win64" fn shell_item_release(this: *mut ShellItemObj) -> u32 {
    ShellItemObj::release_impl(this)
}

unsafe extern "win64" fn shell_item_bind_to_handler(
    this: *mut ShellItemObj,
    _pbc: *mut c_void,
    bhid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (Some(req_bhid), Some(req_iid)) = (
        crate::com::read_guid_from_bytes(bhid),
        crate::com::read_guid_from_bytes(riid),
    ) else {
        return E_POINTER;
    };
    if req_bhid == crate::com::BHID_Stream
        && (req_iid == crate::com::IID_IStream
            || req_iid == crate::com::IID_ISequentialStream
            || req_iid == crate::com::IID_IUnknown)
    {
        let Some(win_path) = (*this).snapshot_path() else {
            return E_FAIL;
        };
        let Some(host_path) = crate::path::to_host(&win_path) else {
            return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
        };
        let data = match std::fs::read(&host_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                return if e.kind() == std::io::ErrorKind::NotFound {
                    hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
                } else {
                    hresult_from_win32(io_err_win32(&e) as u32)
                };
            }
        };
        // GMEM_MOVEABLE | GMEM_ZEROINIT = 0x0042.
        let hglobal = crate::kernel32::memory::GlobalAlloc(0x0042, data.len());
        if hglobal.is_null() {
            return E_OUTOFMEMORY;
        }
        if !data.is_empty() {
            let locked = crate::kernel32::memory::GlobalLock(hglobal) as *mut u8;
            if locked.is_null() {
                crate::kernel32::memory::GlobalFree(hglobal);
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), locked, data.len());
            crate::kernel32::memory::GlobalUnlock(hglobal);
        }
        let hr = crate::misc::ole32::CreateStreamOnHGlobal(hglobal, TRUE, ppv);
        if hr < 0 {
            crate::kernel32::memory::GlobalFree(hglobal);
        }
        return hr;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn shell_item_get_parent(
    this: *mut ShellItemObj,
    ppsi: *mut *mut c_void,
) -> HRESULT {
    if ppsi.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppsi);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(parent_win) = shell_item_parent_win_path(&win_path) else {
        return E_NOTIMPL;
    };
    let Some(parent_host) = crate::path::to_host(&parent_win) else {
        return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
    };
    if std::fs::metadata(&parent_host).is_err() {
        return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
    }
    let parent_pidl = build_pidl_bytes_for_path(
        &parent_win,
        true,
        0,
        FILE_ATTRIBUTE_DIRECTORY as u16,
    )
    .unwrap_or_default();
    let parent = ShellItemObj::new_raw(parent_pidl, parent_win);
    std::ptr::write_unaligned(ppsi, parent as *mut c_void);
    S_OK
}

unsafe extern "win64" fn shell_item_get_display_name(
    this: *mut ShellItemObj,
    sigdn_name: u32,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if ppsz_name.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppsz_name, std::ptr::null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(text) = format_sigdn_name(&win_path, sigdn_name) else {
        return E_INVALIDARG;
    };
    let ptr = alloc_cotask_wide(&text);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_name, ptr);
    S_OK
}

unsafe extern "win64" fn shell_item_get_attributes(
    this: *mut ShellItemObj,
    sfgao_mask: u32,
    psfgao_attribs: *mut u32,
) -> HRESULT {
    if psfgao_attribs.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(psfgao_attribs, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(info) = query_file_info(&win_path, 0, SHGFI_ATTRIBUTES, 0) else {
        return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
    };
    let matched = info.sfgao & sfgao_mask;
    std::ptr::write_unaligned(psfgao_attribs, matched);
    if matched == sfgao_mask { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn shell_item_compare(
    this: *mut ShellItemObj,
    psi: *mut c_void,
    hint: u32,
    pi_order: *mut i32,
) -> HRESULT {
    if pi_order.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pi_order, 0);
    if this.is_null() || psi.is_null() {
        return E_INVALIDARG;
    }
    if psi == this as *mut c_void {
        return S_OK;
    }
    let Some(my_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let other_vtbl = std::ptr::read_unaligned(psi as *const *const usize);
    let other_path = if other_vtbl == shell_item_vtbl() {
        match (*(psi as *mut ShellItemObj)).snapshot_path() {
            Some(p) => p,
            None => return E_FAIL,
        }
    } else {
        let mut name_ptr: LPWSTR = std::ptr::null_mut();
        let sigdn = if (hint & SICHINT_TEST_FILESYSPATH_IF_NOT_EQUAL) != 0 {
            SIGDN_FILESYSPATH
        } else {
            SIGDN_DESKTOPABSOLUTEEDITING
        };
        let mut hr = crate::com::com_call_slot(
            psi,
            5,
            sigdn as u64,
            &mut name_ptr as *mut LPWSTR as u64,
            0,
        );
        if (hr < 0 || name_ptr.is_null()) && sigdn != SIGDN_FILESYSPATH {
            hr = crate::com::com_call_slot(
                psi,
                5,
                SIGDN_FILESYSPATH as u64,
                &mut name_ptr as *mut LPWSTR as u64,
                0,
            );
        }
        if hr < 0 || name_ptr.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        let s = crate::path::normalize(&from_wide(name_ptr));
        crate::misc::ole32::CoTaskMemFree(name_ptr as *mut c_void);
        s
    };
    let a = my_path.to_ascii_lowercase();
    let b = other_path.to_ascii_lowercase();
    match a.cmp(&b) {
        std::cmp::Ordering::Equal => {
            std::ptr::write_unaligned(pi_order, 0);
            S_OK
        }
        std::cmp::Ordering::Less => {
            std::ptr::write_unaligned(pi_order, -1);
            S_FALSE
        }
        std::cmp::Ordering::Greater => {
            std::ptr::write_unaligned(pi_order, 1);
            S_FALSE
        }
    }
}

// --- IShellItem2 methods (slots 8..=20) ---

use wine_properties::{
    shell_item2_get_property_description_list, shell_item2_get_property_store,
    shell_item2_get_property_store_for_keys, shell_item2_get_property_store_with_create_object,
};

unsafe extern "win64" fn shell_item2_update(
    this: *mut ShellItemObj,
    _pbc: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn query_item_metadata(win_path: &str) -> Result<std::fs::Metadata, HRESULT> {
    let Some(host_path) = crate::path::to_host(win_path) else {
        return Err(hresult_from_win32(err::ERROR_PATH_NOT_FOUND));
    };
    std::fs::metadata(&host_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
        } else {
            hresult_from_win32(io_err_win32(&e) as u32)
        }
    })
}

fn query_item_string_prop(win_path: &str, prop: KnownProperty) -> Option<String> {
    match prop {
        KnownProperty::ItemNameDisplay | KnownProperty::FileName => {
            Some(shell_item_leaf_name(win_path))
        }
        KnownProperty::ItemPathDisplay | KnownProperty::ParsingName => Some(win_path.to_string()),
        KnownProperty::Version(field) => version_string(win_path, field),
        KnownProperty::FileExtension => {
            let leaf = shell_item_leaf_name(win_path);
            let ext = match leaf.rfind('.') {
                Some(pos) if pos > 0 => leaf[pos..].to_string(),
                _ => String::new(),
            };
            Some(ext)
        }
        _ => None,
    }
}

unsafe extern "win64" fn shell_item2_get_property(
    this: *mut ShellItemObj,
    key: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    std::ptr::write_bytes(ppropvar, 0, 24);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(prop) = match_property_key(key) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    match prop {
        KnownProperty::Size => {
            let meta = match query_item_metadata(&win_path) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            std::ptr::write_unaligned(ppropvar as *mut u16, 21u16); // VT_UI8
            std::ptr::write_unaligned(ppropvar.add(8) as *mut u64, meta.len());
            S_OK
        }
        KnownProperty::FileAttributes => {
            let meta = match query_item_metadata(&win_path) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            let attrs = if meta.is_dir() {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_ARCHIVE
            };
            std::ptr::write_unaligned(ppropvar as *mut u16, 19u16); // VT_UI4
            std::ptr::write_unaligned(ppropvar.add(8) as *mut u32, attrs);
            S_OK
        }
        KnownProperty::DateModified | KnownProperty::DateCreated | KnownProperty::DateAccessed => {
            let meta = match query_item_metadata(&win_path) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            let st = match prop {
                KnownProperty::DateModified => meta.modified(),
                KnownProperty::DateCreated => meta.created().or_else(|_| meta.modified()),
                KnownProperty::DateAccessed => meta.accessed().or_else(|_| meta.modified()),
                _ => unreachable!(),
            };
            let ft = st.map(system_time_to_filetime).unwrap_or(0);
            std::ptr::write_unaligned(ppropvar as *mut u16, 64u16); // VT_FILETIME
            std::ptr::write_unaligned(ppropvar.add(8) as *mut u64, ft);
            S_OK
        }
        KnownProperty::ItemNameDisplay
        | KnownProperty::FileName
        | KnownProperty::ItemPathDisplay
        | KnownProperty::ParsingName
        | KnownProperty::FileExtension
        | KnownProperty::Version(_) => {
            let Some(text) = query_item_string_prop(&win_path, prop) else {
                return TYPE_E_ELEMENTNOTFOUND;
            };
            let ptr = alloc_cotask_wide(&text);
            if ptr.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(ppropvar as *mut u16, 31u16); // VT_LPWSTR
            std::ptr::write_unaligned(ppropvar.add(8) as *mut usize, ptr as usize);
            S_OK
        }
    }
}

unsafe extern "win64" fn shell_item2_get_clsid(
    this: *mut ShellItemObj,
    key: *const u8,
    pclsid: *mut u8,
) -> HRESULT {
    let Some(output) = crate::heap::OutputSpan::capture(pclsid as usize, 16, |addr, size| {
        addr != 0 && crate::kernel32::memory::guest_io_accessible(addr, size, true)
    }) else {
        return E_POINTER;
    };
    let mut value = [0u8; 16];
    let status = if this.is_null() || key.is_null() {
        E_INVALIDARG
    } else if !crate::kernel32::memory::guest_io_accessible(key as usize, 20, false) {
        E_POINTER
    } else {
        let property = key.cast::<PropertyKey>().read_unaligned();
        if property.pid == 6 && property.fmtid == FMTID_PARSING_NAME.to_bytes()
            && (*this).snapshot_path().is_some_and(|path| {
                crate::misc::windows_storage::is_library_file(&path)
            })
        {
            value = crate::misc::windows_storage::LIBRARY_FOLDER.to_bytes();
            S_OK
        } else {
            TYPE_E_ELEMENTNOTFOUND
        }
    };
    if !output.publish(None, || pclsid.cast::<[u8; 16]>().write_unaligned(value)) {
        return E_POINTER;
    }
    status
}

unsafe extern "win64" fn shell_item2_get_file_time(
    this: *mut ShellItemObj,
    key: *const u8,
    pft: *mut u64,
) -> HRESULT {
    if pft.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pft, 0);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let prop = match match_property_key(key) {
        Some(p @ (KnownProperty::DateModified | KnownProperty::DateCreated | KnownProperty::DateAccessed)) => p,
        _ => return TYPE_E_ELEMENTNOTFOUND,
    };
    let meta = match query_item_metadata(&win_path) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let st = match prop {
        KnownProperty::DateModified => meta.modified(),
        KnownProperty::DateCreated => meta.created().or_else(|_| meta.modified()),
        KnownProperty::DateAccessed => meta.accessed().or_else(|_| meta.modified()),
        _ => unreachable!(),
    };
    std::ptr::write_unaligned(pft, st.map(system_time_to_filetime).unwrap_or(0));
    S_OK
}

unsafe extern "win64" fn shell_item2_get_int32(
    this: *mut ShellItemObj,
    key: *const u8,
    pi: *mut i32,
) -> HRESULT {
    if pi.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pi, 0);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let mut u: u64 = 0;
    let hr = shell_item2_get_uint64(this, key, &mut u);
    if hr < 0 {
        return hr;
    }
    if u > i32::MAX as u64 {
        return 0x8002_000Au32 as i32; // DISP_E_OVERFLOW
    }
    std::ptr::write_unaligned(pi, u as i32);
    S_OK
}

unsafe extern "win64" fn shell_item2_get_string(
    this: *mut ShellItemObj,
    key: *const u8,
    ppsz: *mut LPWSTR,
) -> HRESULT {
    if ppsz.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppsz, std::ptr::null_mut());
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(prop) = match_property_key(key) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let Some(text) = query_item_string_prop(&win_path, prop) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let ptr = alloc_cotask_wide(&text);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz, ptr);
    S_OK
}

unsafe extern "win64" fn shell_item2_get_uint32(
    this: *mut ShellItemObj,
    key: *const u8,
    pui: *mut u32,
) -> HRESULT {
    if pui.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pui, 0);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let mut u: u64 = 0;
    let hr = shell_item2_get_uint64(this, key, &mut u);
    if hr < 0 {
        return hr;
    }
    if u > u32::MAX as u64 {
        return 0x8002_000Au32 as i32; // DISP_E_OVERFLOW
    }
    std::ptr::write_unaligned(pui, u as u32);
    S_OK
}

unsafe extern "win64" fn shell_item2_get_uint64(
    this: *mut ShellItemObj,
    key: *const u8,
    pull: *mut u64,
) -> HRESULT {
    if pull.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pull, 0);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    match match_property_key(key) {
        Some(KnownProperty::Size) => {
            let meta = match query_item_metadata(&win_path) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            std::ptr::write_unaligned(pull, meta.len());
            S_OK
        }
        Some(KnownProperty::FileAttributes) => {
            let meta = match query_item_metadata(&win_path) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            let attrs = if meta.is_dir() {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_ARCHIVE
            };
            std::ptr::write_unaligned(pull, attrs as u64);
            S_OK
        }
        _ => TYPE_E_ELEMENTNOTFOUND,
    }
}

unsafe extern "win64" fn shell_item2_get_bool(
    this: *mut ShellItemObj,
    key: *const u8,
    pf: *mut BOOL,
) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf, FALSE);
    if this.is_null() || key.is_null() {
        return E_INVALIDARG;
    }
    TYPE_E_ELEMENTNOTFOUND
}

// --- IPersist / IPersistIDList methods (secondary vtable, slots 0..=5) ---

unsafe extern "win64" fn persist_idlist_qi(
    iface: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        if !ppv.is_null() {
            crate::com::write_null_out(ppv);
        }
        return E_INVALIDARG;
    }
    ShellItemObj::qi_impl(ShellItemObj::from_persist_iface(iface), riid, ppv)
}

unsafe extern "win64" fn persist_idlist_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ShellItemObj::add_ref_impl(ShellItemObj::from_persist_iface(iface))
}

unsafe extern "win64" fn persist_idlist_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ShellItemObj::release_impl(ShellItemObj::from_persist_iface(iface))
}

unsafe extern "win64" fn persist_idlist_get_class_id(
    iface: *mut c_void,
    p_class_id: *mut u8,
) -> HRESULT {
    if p_class_id.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let bytes = crate::com::CLSID_ShellItem.to_bytes();
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_class_id, 16);
    S_OK
}

unsafe extern "win64" fn persist_idlist_set_id_list(
    iface: *mut c_void,
    pidl: *const u8,
) -> HRESULT {
    if iface.is_null() || pidl.is_null() {
        return E_INVALIDARG;
    }
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return E_INVALIDARG;
    };
    let Some(win_path) = decode_pidl_bytes_to_path(&bytes) else {
        return E_INVALIDARG;
    };
    let obj = ShellItemObj::from_persist_iface(iface);
    let mut g = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    g.pidl = bytes;
    g.win_path = win_path;
    S_OK
}

unsafe extern "win64" fn persist_idlist_get_id_list(
    iface: *mut c_void,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if ppidl.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppidl, std::ptr::null_mut());
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let obj = ShellItemObj::from_persist_iface(iface);
    let bytes = {
        let g = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.pidl.is_empty() {
            return E_FAIL;
        }
        g.pidl.clone()
    };
    let ptr = alloc_cotask_bytes(&bytes);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppidl, ptr);
    S_OK
}

fn shell_item_vtbl() -> *const usize {
    static VTBL: std::sync::OnceLock<[usize; 21]> = std::sync::OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        [
            shell_item_qi as *const () as usize,
            shell_item_add_ref as *const () as usize,
            shell_item_release as *const () as usize,
            shell_item_bind_to_handler as *const () as usize,
            shell_item_get_parent as *const () as usize,
            shell_item_get_display_name as *const () as usize,
            shell_item_get_attributes as *const () as usize,
            shell_item_compare as *const () as usize,
            shell_item2_get_property_store as *const () as usize,
            shell_item2_get_property_store_with_create_object as *const () as usize,
            shell_item2_get_property_store_for_keys as *const () as usize,
            shell_item2_get_property_description_list as *const () as usize,
            shell_item2_update as *const () as usize,
            shell_item2_get_property as *const () as usize,
            shell_item2_get_clsid as *const () as usize,
            shell_item2_get_file_time as *const () as usize,
            shell_item2_get_int32 as *const () as usize,
            shell_item2_get_string as *const () as usize,
            shell_item2_get_uint32 as *const () as usize,
            shell_item2_get_uint64 as *const () as usize,
            shell_item2_get_bool as *const () as usize,
        ]
    });
    static REG: std::sync::Once = std::sync::Once::new();
    REG.call_once(|| unsafe {
        crate::com::register_host_vtable(crate::com::IID_IShellItem, vtbl.as_ptr(), 8);
        crate::com::register_host_vtable(crate::com::IID_IShellItem2, vtbl.as_ptr(), vtbl.len());
    });
    vtbl.as_ptr()
}

fn shell_item_persist_vtbl() -> *const usize {
    static VTBL: std::sync::OnceLock<[usize; 6]> = std::sync::OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        [
            persist_idlist_qi as *const () as usize,
            persist_idlist_add_ref as *const () as usize,
            persist_idlist_release as *const () as usize,
            persist_idlist_get_class_id as *const () as usize,
            persist_idlist_set_id_list as *const () as usize,
            persist_idlist_get_id_list as *const () as usize,
        ]
    });
    static REG: std::sync::Once = std::sync::Once::new();
    REG.call_once(|| unsafe {
        crate::com::register_host_vtable(crate::com::IID_IPersist, vtbl.as_ptr(), 4);
        crate::com::register_host_vtable(crate::com::IID_IPersistIDList, vtbl.as_ptr(), vtbl.len());
    });
    vtbl.as_ptr()
}

unsafe fn create_shell_item_for_pidl(
    pidl_bytes: Vec<u8>,
    win_path: String,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ShellItemObj::new_raw(pidl_bytes, win_path);
    let hr = ShellItemObj::qi_impl(obj, riid, ppv);
    ShellItemObj::release_impl(obj);
    hr
}

/// COM class factory entrypoint wired into `ole32!CoCreateInstance` for `CLSID_ShellItem`.
/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`ShellItem_Constructor`, LGPL-2.1-or-later).
pub(crate) unsafe fn create_instance(
    clsid: &crate::com::Guid,
    iid: &crate::com::Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if let Some(hr) = shlink124::create_instance(clsid, iid, outer, out) {
        return Some(hr);
    }
    if *clsid != crate::com::CLSID_ShellItem {
        if let Some(hr) = super::shlwapi::assoc::create_instance(clsid, iid, outer, out) {
            return Some(hr);
        }
        return wine_com::create_folder_instance(clsid, iid, outer, out);
    }
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    let iid_bytes = iid.to_bytes();
    let obj = ShellItemObj::new_raw(Vec::new(), String::new());
    let hr = ShellItemObj::qi_impl(obj, iid_bytes.as_ptr(), out);
    ShellItemObj::release_impl(obj);
    Some(hr)
}

/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`SHCreateItemFromParsingName`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHCreateItemFromParsingName(
    psz_path: LPCWSTR,
    _pbc: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    if psz_path.is_null() {
        return E_INVALIDARG;
    }
    if crate::com::read_guid_from_bytes(riid).is_none() {
        return E_POINTER;
    }
    let raw = from_wide(psz_path);
    let (win_path, pidl_bytes, _sfgao) = match parse_display_name_internal(&raw, true) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    create_shell_item_for_pidl(pidl_bytes, win_path, riid, ppv)
}

/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`SHCreateItemFromIDList`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHCreateItemFromIDList(
    pidl: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    if pidl.is_null() {
        return E_INVALIDARG;
    }
    if crate::com::read_guid_from_bytes(riid).is_none() {
        return E_POINTER;
    }
    let Some(bytes) = read_pidl_bytes(pidl) else {
        return E_INVALIDARG;
    };
    let Some(win_path) = decode_pidl_bytes_to_path(&bytes) else {
        return E_INVALIDARG;
    };
    create_shell_item_for_pidl(bytes, win_path, riid, ppv)
}

pub unsafe extern "win64" fn SHGetKnownFolderItem(
    folder: *const u8,
    flags: u32,
    token: HANDLE,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    let mut pidl = std::ptr::null_mut();
    let hr = SHGetKnownFolderIDList(folder, flags, token, &mut pidl);
    if hr < 0 {
        return hr;
    }
    let result = SHCreateItemFromIDList(pidl, iid, out);
    ILFree(pidl);
    result
}

pub unsafe extern "win64" fn SHGetItemFromObject(
    obj: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    let mut pidl = std::ptr::null_mut();
    let hr = SHGetIDListFromObject(obj, &mut pidl);
    if hr < 0 {
        return hr;
    }
    let result = SHCreateItemFromIDList(pidl, iid, out);
    ILFree(pidl);
    result
}

/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`SHCreateShellItem`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHCreateShellItem(
    pidl_parent: *const u8,
    psf_parent: *mut c_void,
    pidl: *const u8,
    ppsi: *mut *mut c_void,
) -> HRESULT {
    if ppsi.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppsi);
    if pidl.is_null() {
        return E_INVALIDARG;
    }
    let full = if !pidl_parent.is_null() {
        ILCombine(pidl_parent, pidl)
    } else if !psf_parent.is_null() {
        let mut parent_pidl: *mut u8 = std::ptr::null_mut();
        if get_persisted_pidl(psf_parent, &IID_PERSIST_FOLDER2, &mut parent_pidl) < 0 || parent_pidl.is_null() {
            return E_NOINTERFACE;
        }
        let combined = ILCombine(parent_pidl, pidl);
        ILFree(parent_pidl);
        combined
    } else {
        ILClone(pidl)
    };
    if full.is_null() {
        return E_OUTOFMEMORY;
    }
    let iid_item = crate::com::IID_IShellItem.to_bytes();
    let hr = SHCreateItemFromIDList(full, iid_item.as_ptr(), ppsi);
    ILFree(full);
    hr
}

/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`SHCreateItemFromRelativeName`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHCreateItemFromRelativeName(
    psi_parent: *mut c_void,
    psz_name: LPCWSTR,
    pbc: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    if psi_parent.is_null() || psz_name.is_null() {
        return E_INVALIDARG;
    }
    let mut parent_name: LPWSTR = std::ptr::null_mut();
    let hr = crate::com::com_call_slot(
        psi_parent,
        5, // IShellItem::GetDisplayName
        SIGDN_FILESYSPATH as u64,
        &mut parent_name as *mut LPWSTR as u64,
        0,
    );
    if hr < 0 || parent_name.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let parent_str = from_wide(parent_name);
    crate::misc::ole32::CoTaskMemFree(parent_name as *mut c_void);
    let rel = from_wide(psz_name);
    if rel.is_empty() {
        return E_INVALIDARG;
    }
    let combined = format!("{}\\{}", parent_str.trim_end_matches('\\'), rel.trim_start_matches(['\\', '/']));
    let wide = crate::strings::to_wide_z(&combined);
    SHCreateItemFromParsingName(wide.as_ptr(), pbc, riid, ppv)
}

/// Based on Wine 11.23 `dlls/shell32/shellitem.c` (`SHCreateItemInKnownFolder`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SHCreateItemInKnownFolder(
    kfid: *const u8,
    dw_kfflags: u32,
    psz_item: LPCWSTR,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    if kfid.is_null() {
        return E_INVALIDARG;
    }
    let mut folder_path: LPWSTR = std::ptr::null_mut();
    let hr = SHGetKnownFolderPath(kfid, dw_kfflags, std::ptr::null_mut(), &mut folder_path);
    if hr < 0 || folder_path.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let base = from_wide(folder_path);
    crate::misc::ole32::CoTaskMemFree(folder_path as *mut c_void);
    let full = if psz_item.is_null() {
        base
    } else {
        let sub = from_wide(psz_item);
        if sub.is_empty() {
            base
        } else {
            format!("{}\\{}", base.trim_end_matches('\\'), sub.trim_start_matches(['\\', '/']))
        }
    };
    let wide = crate::strings::to_wide_z(&full);
    SHCreateItemFromParsingName(wide.as_ptr(), std::ptr::null_mut(), riid, ppv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinal_704_parses_a_braced_guid_without_registry_fallback() {
        let parse: unsafe extern "win64" fn(LPCWSTR, *mut GUID) -> BOOL = guid_from_string_w;
        assert_eq!(crate::lookup_ordinal("shell32.dll", 704), Some(parse as *const ()));
        assert!(crate::lookup("shell32.dll", "GUIDFromStringW").is_none());
        let mut dst = [0xa5u8; 18];
        let out = unsafe { dst.as_mut_ptr().add(1).cast::<GUID>() };
        let text = crate::strings::to_wide_z("{00112233-4455-6677-8899-AABBCCDDEEFF}");
        unsafe {
            assert_eq!(parse(std::ptr::null(), out), FALSE);
            assert_eq!(parse(text.as_ptr().add(1), out), FALSE);
            assert_eq!(dst, [0xa5; 18]);
            assert_eq!(parse(text.as_ptr(), out), TRUE);
        }
        assert_eq!(dst, [
            0xa5, 0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66,
            0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0xa5,
        ]);
    }

    #[test]
    fn pidl_lengths_stop_at_heap_boundary_before_reading_past_header() {
        unsafe {
            for data in [&[0u8][..], &[2, 0], &[3, 0, 8, 0], &[255, 255, 0, 0]] {
                let item = alloc_cotask_bytes(data);
                assert!(!item.is_null());
                assert_eq!(ILGetSize(item), 0);
                assert!(ILClone(item).is_null());
                ILFree(item);
            }
            let complete = alloc_cotask_bytes(&[3, 0, 8, 0, 0]);
            assert_eq!(ILGetSize(complete), 5);
            ILFree(complete);
        }
    }

    #[test]
    fn file_info_checks_output_span_and_only_reads_explicit_mask() {
        unsafe {
            let flags = SHGFI_ATTRIBUTES | SHGFI_USEFILEATTRIBUTES;
            let name = crate::strings::to_wide_z("attribute-check");
            let mut bytes = [0xa5u8; 18];
            let dst = bytes.as_mut_ptr().add(1);
            let attr = dst.add(12).cast::<u32>();
            attr.write_unaligned(0);
            assert_ne!(SHGetFileInfoW(name.as_ptr(), 0x80, dst, 16, flags), 0);
            assert_ne!(attr.read_unaligned() & SFGAO_FILESYSTEM, 0);
            attr.write_unaligned(SFGAO_FILESYSTEM);
            assert_ne!(SHGetFileInfoA(
                b"attribute-check\0".as_ptr(), 0x80, dst, 16, flags | SHGFI_ATTR_SPECIFIED,
            ), 0);
            assert_eq!(attr.read_unaligned(), SFGAO_FILESYSTEM);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            let short = alloc_cotask_bytes(&[0x7a; 15]);
            assert_eq!(SHGetFileInfoW(name.as_ptr(), 0x80, short, 16, flags), 0);
            assert_eq!(std::slice::from_raw_parts(short, 15), &[0x7a; 15]);
            ILFree(short);
            assert_eq!(SHGetFileInfoW(name.as_ptr(), 0x80, 1usize as *mut u8, 16, flags), 0);
            assert_eq!(SHGetFileInfoA(1usize as *const u8, 0x80, dst, 16, flags), 0);
        }
    }

    #[test]
    fn pidl_stream_roundtrip_and_malformed_extent() {
        use crate::com::com_call_release;
        use crate::misc::{shcore::IStream_Reset, shlwapi::SHCreateMemStream};
        unsafe {
            let path = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let stream = SHCreateMemStream(std::ptr::null(), 0);
            assert!(!stream.is_null());
            assert_eq!(ILSaveToStream(stream, path.as_ptr()), S_OK);
            assert_eq!(ILSaveToStream(stream, std::ptr::null()), S_OK);
            assert_eq!(IStream_Reset(stream), S_OK);
            let mut item = std::ptr::null_mut();
            assert_eq!(ILLoadFromStream(stream, &mut item), S_OK);
            assert_eq!(ILIsEqual(item, path.as_ptr()), TRUE);
            assert_eq!(ILLoadFromStream(stream, &mut item), S_OK);
            assert!(item.is_null());
            assert_eq!(ILLoadFromStream(stream, &mut item), E_FAIL);
            com_call_release(stream);
            let malformed = [4, 0, 8, 0, 0, 0];
            let stream = SHCreateMemStream(malformed.as_ptr(), malformed.len() as u32);
            assert_eq!(ILLoadFromStream(stream, &mut item), E_FAIL);
            assert!(item.is_null());
            com_call_release(stream);
        }
    }

    #[test]
    fn shell_enumerator_skip_preserves_cursor_at_end_and_session_validates_access() {
        use crate::com::{com_call_release, com_call_slot};
        unsafe {
            let mut formats = [0u8; 64];
            formats[0] = 3;
            formats[32] = 15;
            let mut out = std::ptr::null_mut();
            assert_eq!(SHCreateStdEnumFmtEtc(2, formats.as_ptr().cast(), &mut out), S_OK);
            assert_eq!(com_call_slot(out, 4, 2, 0, 0), S_FALSE);
            let mut desc = [0u8; 32];
            assert_eq!(com_call_slot(out, 3, 1, desc.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(desc[0], 3);
            com_call_release(out);
            assert_eq!(SHCreateSessionKey(0, &mut out), hresult_from_win32(err::ERROR_ACCESS_DENIED));
            assert!(out.is_null());
        }
    }

    #[test]
    fn pidl_child_is_borrowed_and_append_copies_one_item() {
        unsafe {
            let parent = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let child = build_pidl_bytes_for_path(r"C:\alpha\beta", true, 0, 0x10).unwrap();
            let leaf = build_pidl_bytes_for_path(r"C:\alpha\beta\notes.txt", false, 42, 0x20).unwrap();
            let p = parent.as_ptr();
            let c = child.as_ptr();
            let g = leaf.as_ptr();
            assert_eq!(ILIsParent(p, p, TRUE), FALSE);
            assert_eq!(ILIsParent(p, p, FALSE), TRUE);
            assert_eq!(ILIsParent(p, c, TRUE), TRUE);
            assert_eq!(ILIsParent(p, g, TRUE), FALSE);
            assert_eq!(ILIsParent(p, g, FALSE), TRUE);
            assert!(ILFindChild(c, p).is_null());
            let next = ILFindChild(p, g);
            assert_eq!(next, g.add(parent.len() - 2).cast_mut());
            assert_eq!(ILGetNext(next), ILFindChild(c, g));
            let combined = ILAppendID(ILClone(p), next, TRUE);
            assert_eq!(ILIsEqual(combined, c), TRUE);
            ILFree(combined);
            let empty = [0u8; 2];
            assert_eq!(ILFindChild(empty.as_ptr(), c), c.cast_mut());
            let malformed = [1u8, 0, 0, 0];
            assert!(ILFindChild(malformed.as_ptr(), c).is_null());
        }
    }

    #[test]
    fn process_app_id_is_copied_and_failed_set_preserves_it() {
        unsafe {
            let previous = EXPLICIT_APP_ID.lock().unwrap_or_else(|e| e.into_inner()).take();
            let mut copies = [std::ptr::null_mut::<u16>(); 2];
            assert_eq!(GetCurrentProcessExplicitAppUserModelID(&mut copies[0]), E_FAIL);
            assert!(copies[0].is_null());
            let mut id = crate::strings::to_wide_z("Company.Product.5");
            assert_eq!(SetCurrentProcessExplicitAppUserModelID(id.as_ptr()), S_OK);
            id[0] = b'X' as u16;
            assert_eq!(SetCurrentProcessExplicitAppUserModelID([b'x' as u16; 128].as_ptr()), E_INVALIDARG);
            assert_eq!(SetCurrentProcessExplicitAppUserModelID(std::ptr::null()), E_INVALIDARG);
            for out in &mut copies {
                assert_eq!(GetCurrentProcessExplicitAppUserModelID(out), S_OK);
                assert_eq!(crate::strings::from_wide(*out), "Company.Product.5");
            }
            assert_ne!(copies[0], copies[1]);
            for result in copies {
                crate::misc::ole32::CoTaskMemFree(result.cast());
            }
            *EXPLICIT_APP_ID.lock().unwrap_or_else(|e| e.into_inner()) = previous;
        }
    }

    #[test]
    fn shell_environment_reports_packed_lengths_and_exact_fit() {
        unsafe {
            let mut wide = crate::strings::to_wide_z("abc");
            assert_eq!(DoEnvironmentSubstW(wide.as_mut_ptr(), 3), 3);
            assert_eq!(DoEnvironmentSubstW(wide.as_mut_ptr(), 4), 0x10004);
            let mut bytes = *b"abc\0!";
            assert_eq!(DoEnvironmentSubstA(bytes.as_mut_ptr(), 4), 4);
            assert_eq!(DoEnvironmentSubstA(bytes.as_mut_ptr(), 5), 0x10004);
            assert_eq!(&bytes, b"abc\0!");
            assert_eq!(DoEnvironmentSubstW(std::ptr::null_mut(), 13), 13);
        }
    }

    #[test]
    fn file_escape_without_authority_and_drive_capabilities() {
        unsafe {
            let input = crate::strings::to_wide_z("file:foo bar");
            let mut out = [0_u16; 32];
            let mut cap = out.len() as u32;
            assert_eq!(UrlEscapeW(input.as_ptr(), out.as_mut_ptr(), &mut cap, 0), S_OK);
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "file:foo%20bar");
            assert_eq!(cap, 14);
        }
        let fixed = drive_attributes(3);
        let cdrom = drive_attributes(5);
        assert_eq!(fixed ^ cdrom, SFGAO_CANRENAME);
        assert_eq!(cdrom & SFGAO_CANRENAME, 0);
        assert_eq!(fixed & (SFGAO_CANMOVE | SFGAO_CANDELETE | SFGAO_CANCOPY), 0);
    }

    fn to_zz_w(items: &[&str]) -> Vec<u16> {
        let mut out = Vec::new();
        for s in items {
            out.extend(s.encode_utf16());
            out.push(0);
        }
        out.push(0);
        out
    }

    fn to_zz_a(items: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for s in items {
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        out.push(0);
        out
    }

    #[test]
    fn sh_file_operation_copy_move_rename_delete() {
        let root = std::env::temp_dir().join(format!("win32_shell32_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src_dir")).unwrap();
        std::fs::write(root.join("src_dir/hello.txt"), b"shell32 payload").unwrap();
        crate::path::add_mount("S:\\ShellTest", &root);

        unsafe {
            // 1) FO_COPY via SHFileOperationW (recursive directory copy)
            let from_w = to_zz_w(&["S:\\ShellTest\\src_dir"]);
            let to_w = to_zz_w(&["S:\\ShellTest\\copied_dir"]);
            let mut op_w = SHFILEOPSTRUCTW {
                hwnd: std::ptr::null_mut(),
                w_func: FO_COPY,
                p_from: from_w.as_ptr(),
                p_to: to_w.as_ptr(),
                f_flags: 0x0014, // FOF_SILENT | FOF_NOCONFIRMATION
                f_any_operations_aborted: 1,
                h_name_mappings: std::ptr::null_mut(),
                lpsz_progress_title: std::ptr::null(),
            };
            assert_eq!(SHFileOperationW(&mut op_w as *mut _ as *mut u8), 0);
            assert_eq!(op_w.f_any_operations_aborted, FALSE);
            assert_eq!(
                std::fs::read(root.join("copied_dir/hello.txt")).unwrap(),
                b"shell32 payload"
            );

            // 2) FO_RENAME via SHFileOperationA
            let from_a = to_zz_a(&["S:\\ShellTest\\copied_dir\\hello.txt"]);
            let to_a = to_zz_a(&["S:\\ShellTest\\copied_dir\\renamed.txt"]);
            let mut op_a = SHFILEOPSTRUCTA {
                hwnd: std::ptr::null_mut(),
                w_func: FO_RENAME,
                p_from: from_a.as_ptr(),
                p_to: to_a.as_ptr(),
                f_flags: 0,
                f_any_operations_aborted: 0,
                h_name_mappings: std::ptr::null_mut(),
                lpsz_progress_title: std::ptr::null(),
            };
            assert_eq!(SHFileOperationA(&mut op_a as *mut _ as *mut u8), 0);
            assert!(!root.join("copied_dir/hello.txt").exists());
            assert!(root.join("copied_dir/renamed.txt").exists());

            // 3) FO_MOVE via SHFileOperationW
            let from_mv = to_zz_w(&["S:\\ShellTest\\copied_dir\\renamed.txt"]);
            let to_mv = to_zz_w(&["S:\\ShellTest\\moved.txt"]);
            op_w.w_func = FO_MOVE;
            op_w.p_from = from_mv.as_ptr();
            op_w.p_to = to_mv.as_ptr();
            assert_eq!(SHFileOperationW(&mut op_w as *mut _ as *mut u8), 0);
            assert!(!root.join("copied_dir/renamed.txt").exists());
            assert_eq!(std::fs::read(root.join("moved.txt")).unwrap(), b"shell32 payload");

            // 4) FO_DELETE via SHFileOperationA (multiple entries)
            let from_del = to_zz_a(&["S:\\ShellTest\\moved.txt", "S:\\ShellTest\\copied_dir"]);
            op_a.w_func = FO_DELETE;
            op_a.p_from = from_del.as_ptr();
            // The unused destination is not a string for FO_DELETE.
            op_a.p_to = std::ptr::dangling();
            op_a.f_flags = FOF_ALLOWUNDO;
            assert_eq!(SHFileOperationA(&mut op_a as *mut _ as *mut u8), DE_OPCANCELLED);
            assert_eq!(op_a.f_any_operations_aborted, TRUE);
            assert_eq!(std::fs::read(root.join("moved.txt")).unwrap(), b"shell32 payload");
            assert!(root.join("copied_dir").exists());
            op_a.f_flags = 0;
            op_a.p_to = std::ptr::null();
            assert_eq!(SHFileOperationA(&mut op_a as *mut _ as *mut u8), 0);
            assert!(!root.join("moved.txt").exists());
            assert!(!root.join("copied_dir").exists());

            // 4b) Wildcard FO_DELETE via SHFileOperationW
            std::fs::write(root.join("a.tmp"), b"1").unwrap();
            std::fs::write(root.join("b.tmp"), b"2").unwrap();
            std::fs::write(root.join("keep.dat"), b"3").unwrap();
            let wild_del = to_zz_w(&["S:\\ShellTest\\*.tmp"]);
            op_w.w_func = FO_DELETE;
            op_w.p_from = wild_del.as_ptr();
            op_w.p_to = std::ptr::null();
            assert_eq!(SHFileOperationW(&mut op_w as *mut _ as *mut u8), 0);
            assert!(!root.join("a.tmp").exists());
            assert!(!root.join("b.tmp").exists());
            assert!(root.join("keep.dat").exists());

            // 5) Unmounted drive fails cleanly
            let bad = to_zz_w(&["X:\\NotMounted\\nope.txt"]);
            op_w.w_func = FO_DELETE;
            op_w.p_from = bad.as_ptr();
            assert_ne!(SHFileOperationW(&mut op_w as *mut _ as *mut u8), 0);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sh_get_file_info_and_safe_shell_execute() {
        let root = std::env::temp_dir().join(format!("win32_shell32_info_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("notes.txt"), b"abc").unwrap();
        crate::path::add_mount("S:\\InfoTest", &root);

        unsafe {
            // SHGetFileInfoA on real file
            let mut sfi_a: SHFILEINFOA = std::mem::zeroed();
            let ret_a = SHGetFileInfoA(
                b"S:\\InfoTest\\notes.txt\0".as_ptr(),
                0,
                &mut sfi_a as *mut _ as *mut u8,
                std::mem::size_of::<SHFILEINFOA>() as u32,
                SHGFI_DISPLAYNAME | SHGFI_TYPENAME | SHGFI_ATTRIBUTES,
            );
            assert_ne!(ret_a, 0);
            assert_eq!(crate::strings::from_ansi(sfi_a.sz_display_name.as_ptr()), "notes.txt");
            assert_eq!(crate::strings::from_ansi(sfi_a.sz_type_name.as_ptr()), "Text Document");
            assert_ne!(sfi_a.dw_attributes & SFGAO_FILESYSTEM, 0);
            assert_eq!(sfi_a.dw_attributes & SFGAO_FOLDER, 0);

            // SHGetFileInfoW on real directory with subfolder
            let mut sfi_w: SHFILEINFOW = std::mem::zeroed();
            let dir_w = crate::strings::to_wide_z("S:\\InfoTest");
            let ret_w = SHGetFileInfoW(
                dir_w.as_ptr(),
                0,
                &mut sfi_w as *mut _ as *mut u8,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_DISPLAYNAME | SHGFI_TYPENAME | SHGFI_ATTRIBUTES,
            );
            assert_ne!(ret_w, 0);
            assert_eq!(from_wide(sfi_w.sz_display_name.as_ptr()), "InfoTest");
            assert_eq!(from_wide(sfi_w.sz_type_name.as_ptr()), "File folder");
            assert_ne!(sfi_w.dw_attributes & SFGAO_FOLDER, 0);
            assert_ne!(sfi_w.dw_attributes & SFGAO_HASSUBFOLDER, 0);

            // Missing file returns 0 without SHGFI_USEFILEATTRIBUTES
            let missing_w = crate::strings::to_wide_z("S:\\InfoTest\\does_not_exist.bin");
            assert_eq!(
                SHGetFileInfoW(
                    missing_w.as_ptr(),
                    0,
                    &mut sfi_w as *mut _ as *mut u8,
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_TYPENAME,
                ),
                0
            );
            // With SHGFI_USEFILEATTRIBUTES it succeeds synthetically
            assert_ne!(
                SHGetFileInfoW(
                    missing_w.as_ptr(),
                    0x80,
                    &mut sfi_w as *mut _ as *mut u8,
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_USEFILEATTRIBUTES | SHGFI_TYPENAME,
                ),
                0
            );
            assert_eq!(from_wide(sfi_w.sz_type_name.as_ptr()), "BIN File");

            // ShellExecute* refuses host process execution safely
            assert_eq!(
                ShellExecuteA(
                    std::ptr::null_mut(),
                    b"open\0".as_ptr(),
                    b"cmd.exe\0".as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1
                ) as usize,
                SE_ERR_NOASSOC
            );
            let mut sei = [0u8; 112];
            std::ptr::write_unaligned(sei.as_mut_ptr() as *mut u32, 112u32);
            assert_eq!(ShellExecuteExA(sei.as_mut_ptr()), FALSE);
            assert_eq!(std::ptr::read_unaligned(sei.as_ptr().add(56) as *const usize), SE_ERR_NOASSOC);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sh_create_item_from_parsing_name_and_ishellitem() {
        let root = std::env::temp_dir().join(format!("win32_shellitem_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub/nested")).unwrap();
        std::fs::write(root.join("sub/report.txt"), b"shell item contents").unwrap();
        crate::path::add_mount("S:\\ItemTest", &root);

        unsafe {
            let iid_item = crate::com::IID_IShellItem.to_bytes();
            let iid_unk = crate::com::IID_IUnknown.to_bytes();
            let iid_bogus = crate::com::guid("11111111-2222-3333-4444-555555555555").to_bytes();

            // 1. Existing file item via translated VFS path (forward slashes + extended prefix normalize cleanly).
            let file_w = crate::strings::to_wide_z("S:/ItemTest/sub/report.txt");
            let mut item_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    file_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut item_ptr
                ),
                S_OK
            );
            assert!(!item_ptr.is_null());

            // Interface & host vtable registration check in `crate::com`.
            let desc = crate::com::lookup_interface(&crate::com::IID_IShellItem)
                .expect("IShellItem registered in COM interface registry");
            assert_eq!(desc.name, "IShellItem");
            assert!(desc.host_vtbl.is_some());

            // 2. Identity & refcounting via IUnknown / IShellItem QI.
            let mut unk_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_qi(item_ptr, &crate::com::IID_IUnknown, &mut unk_ptr),
                S_OK
            );
            assert_eq!(unk_ptr, item_ptr);
            let mut item_ptr2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_qi(unk_ptr, &crate::com::IID_IShellItem, &mut item_ptr2),
                S_OK
            );
            assert_eq!(item_ptr2, item_ptr);
            let mut bogus_ptr: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                crate::com::com_call_qi_bytes(item_ptr, iid_bogus.as_ptr(), &mut bogus_ptr),
                E_NOINTERFACE
            );
            assert!(bogus_ptr.is_null());
            assert_eq!(crate::com::com_call_release(item_ptr2), 2);
            assert_eq!(crate::com::com_call_release(unk_ptr), 1);

            // 3. GetDisplayName ownership (CoTaskMemAlloc -> CoTaskMemFree) across SIGDN variants.
            let read_and_free_name = |obj: *mut c_void, sigdn: u32| -> String {
                let mut name_ptr: LPWSTR = std::ptr::null_mut();
                let hr = crate::com::com_call_slot(
                    obj,
                    5,
                    sigdn as u64,
                    &mut name_ptr as *mut LPWSTR as u64,
                    0,
                );
                assert_eq!(hr, S_OK);
                assert!(!name_ptr.is_null());
                let s = from_wide(name_ptr);
                crate::misc::ole32::CoTaskMemFree(name_ptr as *mut c_void);
                s
            };
            assert_eq!(read_and_free_name(item_ptr, SIGDN_FILESYSPATH), "S:\\ItemTest\\sub\\report.txt");
            assert_eq!(read_and_free_name(item_ptr, SIGDN_DESKTOPABSOLUTEPARSING), "S:\\ItemTest\\sub\\report.txt");
            assert_eq!(read_and_free_name(item_ptr, SIGDN_NORMALDISPLAY), "report.txt");
            assert_eq!(read_and_free_name(item_ptr, SIGDN_PARENTRELATIVEPARSING), "report.txt");
            assert_eq!(read_and_free_name(item_ptr, SIGDN_URL), "file:///S:/ItemTest/sub/report.txt");

            // 3b. file:/// URL (with percent-encoding), shell:<KnownFolderName>, and ::{<FOLDERID>} parsing names.
            std::fs::write(root.join("sub/my file.txt"), b"space test").unwrap();
            let url_w = crate::strings::to_wide_z("file:///S:/ItemTest/sub/my%20file.txt");
            let mut url_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(url_w.as_ptr(), std::ptr::null_mut(), iid_item.as_ptr(), &mut url_item),
                S_OK
            );
            assert_eq!(read_and_free_name(url_item, SIGDN_FILESYSPATH), "S:\\ItemTest\\sub\\my file.txt");
            assert_eq!(crate::com::com_call_release(url_item), 0);

            let missing_url_w = crate::strings::to_wide_z("file:///S:/ItemTest/sub/does_not_exist.txt");
            let mut missing_url_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    missing_url_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut missing_url_item
                ),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(missing_url_item.is_null());

            let docs_win = known_folder_name_path("Documents").unwrap();
            if crate::path::to_host(&docs_win).is_none() {
                std::fs::create_dir_all(root.join("docs")).unwrap();
                crate::path::add_mount(&docs_win, &root.join("docs"));
            }
            let shell_docs_w = crate::strings::to_wide_z("shell:Documents");
            let mut docs_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    shell_docs_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut docs_item
                ),
                S_OK
            );
            assert!(read_and_free_name(docs_item, SIGDN_FILESYSPATH).ends_with("\\Documents"));
            assert_eq!(crate::com::com_call_release(docs_item), 0);

            let guid_docs_w = crate::strings::to_wide_z("::{FDD39AD0-238F-46AF-ADB4-6C85480369C7}");
            let mut guid_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    guid_docs_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut guid_item
                ),
                S_OK
            );
            assert!(read_and_free_name(guid_item, SIGDN_FILESYSPATH).ends_with("\\Documents"));
            assert_eq!(crate::com::com_call_release(guid_item), 0);

            // Unaligned (odd-address) Unicode parsing-name buffer through SHCreateItemFromParsingName.
            std::fs::write(root.join("sub/odd-\u{1F680}.txt"), b"odd unicode").unwrap();
            let odd_path = "S:\\ItemTest\\sub\\odd-\u{1F680}.txt";
            let odd_units = odd_path.encode_utf16().count() + 1;
            let mut odd_backing = vec![0u16; odd_units + 2];
            let odd_ptr = (odd_backing.as_mut_ptr() as *mut u8).add(1) as *mut u16;
            assert!(!odd_ptr.is_aligned());
            assert_eq!(crate::strings::write_wide_z(odd_ptr, odd_units, odd_path), odd_units - 1);
            let mut odd_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    odd_ptr,
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut odd_item,
                ),
                S_OK
            );
            assert!(!odd_item.is_null());
            assert_eq!(read_and_free_name(odd_item, SIGDN_FILESYSPATH), odd_path);
            assert_eq!(crate::com::com_call_release(odd_item), 0);

            let mut bad_name: LPWSTR = 0x1usize as LPWSTR;
            assert_eq!(
                crate::com::com_call_slot(
                    item_ptr,
                    5,
                    0xDEAD_BEEFu64,
                    &mut bad_name as *mut LPWSTR as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(bad_name.is_null());

            // 4. GetAttributes on file vs folder.
            let mut file_attrs: u32 = 0;
            assert_eq!(
                crate::com::com_call_slot(
                    item_ptr,
                    6,
                    (SFGAO_FILESYSTEM | SFGAO_FOLDER) as u64,
                    &mut file_attrs as *mut u32 as u64,
                    0,
                ),
                S_FALSE
            );
            assert_eq!(file_attrs, SFGAO_FILESYSTEM);

            let mut fs_only: u32 = 0;
            assert_eq!(
                crate::com::com_call_slot(
                    item_ptr,
                    6,
                    SFGAO_FILESYSTEM as u64,
                    &mut fs_only as *mut u32 as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(fs_only, SFGAO_FILESYSTEM);

            // 5. GetParent + Compare against a directly created directory item (case-insensitive).
            let mut parent_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot(item_ptr, 4, &mut parent_ptr as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!parent_ptr.is_null());
            assert_eq!(read_and_free_name(parent_ptr, SIGDN_FILESYSPATH), "S:\\ItemTest\\sub");
            assert_eq!(read_and_free_name(parent_ptr, SIGDN_NORMALDISPLAY), "sub");

            let mut dir_attrs: u32 = 0;
            assert_eq!(
                crate::com::com_call_slot(
                    parent_ptr,
                    6,
                    (SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_HASSUBFOLDER) as u64,
                    &mut dir_attrs as *mut u32 as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(dir_attrs, SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_HASSUBFOLDER);

            let dir_w = crate::strings::to_wide_z("\\\\?\\s:\\itemtest\\SUB");
            let mut direct_dir_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    dir_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_unk.as_ptr(),
                    &mut direct_dir_ptr
                ),
                S_OK
            );
            let mut order: i32 = 99;
            assert_eq!(
                crate::com::com_call_slot(
                    parent_ptr,
                    7,
                    direct_dir_ptr as u64,
                    0,
                    &mut order as *mut i32 as u64,
                ),
                S_OK
            );
            assert_eq!(order, 0);

            assert_eq!(
                crate::com::com_call_slot(
                    parent_ptr,
                    7,
                    item_ptr as u64,
                    0,
                    &mut order as *mut i32 as u64,
                ),
                S_FALSE
            );
            assert_ne!(order, 0);

            // 6. BindToHandler returns honest E_NOINTERFACE.
            let mut bound: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                crate::com::com_call_slot_raw(
                    item_ptr,
                    3,
                    &[
                        0,
                        iid_bogus.as_ptr() as u64,
                        iid_bogus.as_ptr() as u64,
                        &mut bound as *mut *mut c_void as u64
                    ]
                )
                .unwrap() as HRESULT,
                E_NOINTERFACE
            );
            assert!(bound.is_null());

            assert_eq!(crate::com::com_call_release(direct_dir_ptr), 0);
            assert_eq!(crate::com::com_call_release(parent_ptr), 0);
            assert_eq!(crate::com::com_call_release(item_ptr), 0);

            // 7. Missing filesystem items, unmounted drives, unsupported IIDs, and unsupported namespaces fail honestly.
            let missing_w = crate::strings::to_wide_z("S:\\ItemTest\\sub\\missing.txt");
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                SHCreateItemFromParsingName(
                    missing_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut out
                ),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(out.is_null());

            let unmounted_w = crate::strings::to_wide_z("Q:\\NoSuchDrive\\file.txt");
            assert_eq!(
                SHCreateItemFromParsingName(
                    unmounted_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_item.as_ptr(),
                    &mut out
                ),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert!(out.is_null());

            assert_eq!(
                SHCreateItemFromParsingName(
                    file_w.as_ptr(),
                    std::ptr::null_mut(),
                    iid_bogus.as_ptr(),
                    &mut out
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            for unsupported in [
                "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
                "::{645FF040-5081-101B-9F08-00AA002F954E}",
                "http://example.com/file.txt",
                "ms-settings:display",
                "\\\\server\\share\\file.txt",
            ] {
                let w = crate::strings::to_wide_z(unsupported);
                out = 0x1usize as *mut c_void;
                assert_eq!(
                    SHCreateItemFromParsingName(
                        w.as_ptr(),
                        std::ptr::null_mut(),
                        iid_item.as_ptr(),
                        &mut out
                    ),
                    E_NOTIMPL,
                    "expected E_NOTIMPL for unsupported namespace {unsupported}"
                );
                assert!(out.is_null());
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sh_file_operation_and_find_block_private_capi_keystore() {
        let root = std::env::temp_dir().join(format!("pf_shell_ks_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ks = root.join(".capi-keystore");
        let dst = root.join("exfil");
        std::fs::create_dir_all(&ks).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(ks.join("user_test.key"), [0xAAu8; 32]).unwrap();
        std::fs::write(ks.join("user_test_containers.bin"), b"PFCAPIE1secret").unwrap();

        let prev_home = std::env::var_os("TRANSLATOR_HOME");
        let prev_drive = std::env::var_os("AW2_DRIVE_C");
        std::env::set_var("TRANSLATOR_HOME", &root);
        std::env::remove_var("AW2_DRIVE_C");
        crate::path::add_mount("V:\\", &root);

        // 1. Wildcard SHFileOperationW(FO_COPY) on V:\.capi-* must not match or copy .capi-keystore
        let rc_wild = execute_file_op(
            FO_COPY,
            &["V:\\.capi-*".to_string()],
            &["V:\\exfil".to_string()],
            0,
        );
        assert_eq!(rc_wild, err::ERROR_FILE_NOT_FOUND as i32);
        assert!(!dst.join(".capi-keystore").exists());

        // 2. Recursive SHFileOperationW(FO_COPY) on parent V:\ must be rejected before copying .capi-keystore
        let rc_rec = execute_file_op(
            FO_COPY,
            &["V:\\".to_string()],
            &["V:\\exfil\\copy".to_string()],
            0,
        );
        assert_eq!(rc_rec, err::ERROR_ACCESS_DENIED as i32);
        assert!(!dst.join("copy").join(".capi-keystore").exists());

        // 3. FindFirstFileW wildcard must not reveal .capi-keystore
        unsafe {
            let pat = crate::strings::to_wide_z("V:\\.capi-*");
            let mut fdata = [0u8; 592];
            let h = crate::kernel32::file::FindFirstFileW(pat.as_ptr(), fdata.as_mut_ptr());
            assert_eq!(h, INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }

        match prev_home {
            Some(v) => std::env::set_var("TRANSLATOR_HOME", v),
            None => std::env::remove_var("TRANSLATOR_HOME"),
        }
        match prev_drive {
            Some(v) => std::env::set_var("AW2_DRIVE_C", v),
            None => std::env::remove_var("AW2_DRIVE_C"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sh_create_directory_ordinal_and_path_is_unc_a() {
        let root = std::env::temp_dir().join(format!("pf_sh_createdir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        crate::path::add_mount("U:\\", &root);

        unsafe {
            let target_w = crate::strings::to_wide_z("U:\\nested\\dir\\leaf");
            assert_eq!(SHCreateDirectory(std::ptr::null_mut(), target_w.as_ptr()), 0);
            assert!(root.join("nested").join("dir").join("leaf").is_dir());
            assert_eq!(
                SHCreateDirectory(std::ptr::null_mut(), target_w.as_ptr()),
                err::ERROR_ALREADY_EXISTS as i32
            );
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 165),
                Some(SHCreateDirectory as *const ())
            );

            assert_eq!(PathIsUNCA(std::ptr::null()), FALSE);
            assert_eq!(PathIsUNCA(b"\\\\server\\share\\file.txt\0".as_ptr()), TRUE);
            assert_eq!(PathIsUNCA(b"\\\\?\\C:\\file.txt\0".as_ptr()), FALSE);
            assert_eq!(PathIsUNCA(b"C:\\Windows\\System32\0".as_ptr()), FALSE);
            assert_eq!(
                crate::lookup("shlwapi.dll", "PathIsUNCA"),
                Some(PathIsUNCA as *const ())
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shlwapi_path_and_strstri_conformance() {
        unsafe {
            // 1. PathRemoveFileSpecA/W preserves drive/root backslashes and strips bare filenames.
            let cases: &[(&str, BOOL, &str)] = &[
                ("C:\\", FALSE, "C:\\"),
                ("C:", FALSE, "C:"),
                ("\\", FALSE, "\\"),
                ("\\\\", FALSE, "\\\\"),
                ("", FALSE, ""),
                ("C:\\file.exe", TRUE, "C:\\"),
                ("C:\\dir\\file.exe", TRUE, "C:\\dir"),
                ("C:\\dir\\sub\\", TRUE, "C:\\dir\\sub"),
                ("\\a", TRUE, "\\"),
                ("\\a\\b", TRUE, "\\a"),
                ("\\\\server\\share\\file", TRUE, "\\\\server\\share"),
                ("bare", TRUE, ""),
            ];
            for &(inp, expect_ret, expect_out) in cases {
                let mut a = inp.as_bytes().to_vec();
                a.push(0);
                assert_eq!(PathRemoveFileSpecA(a.as_mut_ptr()), expect_ret, "A inp={inp:?}");
                assert_eq!(crate::strings::from_ansi(a.as_ptr()), expect_out, "A inp={inp:?}");

                let mut w = crate::strings::to_wide_z(inp);
                assert_eq!(PathRemoveFileSpecW(w.as_mut_ptr()), expect_ret, "W inp={inp:?}");
                assert_eq!(from_wide(w.as_ptr()), expect_out, "W inp={inp:?}");
            }

            // 2. PathRemoveBackslashA/W preserves root backslashes and returns last-char / NUL pointer.
            let mut root_a = b"C:\\\0".to_vec();
            let p_root = PathRemoveBackslashA(root_a.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(root_a.as_ptr()), "C:\\");
            assert_eq!(p_root, root_a.as_mut_ptr().add(2));

            let mut dir_a = b"C:\\foo\\\0".to_vec();
            let p_dir = PathRemoveBackslashA(dir_a.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(dir_a.as_ptr()), "C:\\foo");
            assert_eq!(p_dir, dir_a.as_mut_ptr().add(6));
            assert_eq!(*p_dir, 0);

            let mut no_bs = b"C:\\foo\0".to_vec();
            let p_nobs = PathRemoveBackslashA(no_bs.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(no_bs.as_ptr()), "C:\\foo");
            assert_eq!(p_nobs, no_bs.as_mut_ptr().add(5));
            assert_eq!(*p_nobs, b'o');

            let mut root_w = crate::strings::to_wide_z("C:\\");
            let pw_root = PathRemoveBackslashW(root_w.as_mut_ptr());
            assert_eq!(from_wide(root_w.as_ptr()), "C:\\");
            assert_eq!(pw_root, root_w.as_mut_ptr().add(2));

            // 3. PathStripPath preserves trailing-backslash directory name and skips writes on bare names.
            let mut sp = b"C:\\dir\\\0".to_vec();
            PathStripPathA(sp.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(sp.as_ptr()), "dir\\");
            let mut sp_root = b"C:\\\0".to_vec();
            PathStripPathA(sp_root.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(sp_root.as_ptr()), "C:\\");

            // 4. PathCombineA/W & PathAppendA/W handle NULL/empty, absolute file, root-relative, and "..".
            let mut dst = [b'X'; 260];
            assert!(PathCombineA(dst.as_mut_ptr(), std::ptr::null(), std::ptr::null()).is_null());
            assert_eq!(dst[0], 0);

            assert_eq!(PathCombineA(dst.as_mut_ptr(), b"\0".as_ptr(), b"\0".as_ptr()), dst.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(dst.as_ptr()), "\\");

            assert_eq!(
                PathCombineA(dst.as_mut_ptr(), b"C:\\a\\b\0".as_ptr(), b"..\\c\\.\\d\0".as_ptr()),
                dst.as_mut_ptr()
            );
            assert_eq!(crate::strings::from_ansi(dst.as_ptr()), "C:\\a\\c\\d");

            assert_eq!(
                PathCombineA(dst.as_mut_ptr(), b"C:\\\0".as_ptr(), b"..\0".as_ptr()),
                dst.as_mut_ptr()
            );
            assert_eq!(crate::strings::from_ansi(dst.as_ptr()), "C:\\");

            assert_eq!(
                PathCombineA(dst.as_mut_ptr(), b"C:\\a\\b\0".as_ptr(), b"\\rootrel\0".as_ptr()),
                dst.as_mut_ptr()
            );
            assert_eq!(crate::strings::from_ansi(dst.as_ptr()), "C:\\rootrel");

            assert_eq!(
                PathCombineA(dst.as_mut_ptr(), b"C:\\a\\b\0".as_ptr(), b"D:\\abs\\x\0".as_ptr()),
                dst.as_mut_ptr()
            );
            assert_eq!(crate::strings::from_ansi(dst.as_ptr()), "D:\\abs\\x");

            let too_long = vec![b'a'; 265];
            let mut too_long_z = too_long;
            too_long_z.push(0);
            assert!(PathCombineA(dst.as_mut_ptr(), b"C:\\\0".as_ptr(), too_long_z.as_ptr()).is_null());
            assert_eq!(dst[0], 0);

            let mut app = [0u8; 260];
            assert_eq!(PathAppendA(app.as_mut_ptr(), b"foo\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(app.as_ptr()), "foo");
            assert_eq!(PathAppendA(app.as_mut_ptr(), b"bar\\..\\baz\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(app.as_ptr()), "foo\\baz");

            // 5. StrStrIA/W returns NULL for empty search string (Windows shlwapi contract).
            assert!(StrStrIA(b"Hello\0".as_ptr(), b"\0".as_ptr()).is_null());
            assert!(StrStrIA(b"\0".as_ptr(), b"\0".as_ptr()).is_null());
            let hay_w = crate::strings::to_wide_z("HelloWorld");
            let empty_w = [0u16];
            let ndl_w = crate::strings::to_wide_z("world");
            assert!(StrStrIW(hay_w.as_ptr(), empty_w.as_ptr()).is_null());
            assert_eq!(StrStrIW(hay_w.as_ptr(), ndl_w.as_ptr()), hay_w.as_ptr().add(5) as LPWSTR);
        }
    }

    #[test]
    fn wine_11_23_str_cmp_logical_w_matrix() {
        // Exact 39-string natural ordering matrix from Wine 11.23 `dlls/shlwapi/tests/string.c`.
        let strs = [
            "",
            "$",
            "@",
            "|",
            "\u{2603}", // snowman
            "001",
            "1",
            "02",
            "02a",
            "2",
            "2a",
            "2B",
            "2c",
            "10",
            "11",
            "123",
            "\u{FF11}\u{FF12}\u{FF13}",
            "124",
            "\u{FF11}\u{FF12}\u{FF14}",
            "1234",
            "\u{FF11}\u{FF12}\u{FF13}\u{FF14}",
            "1000000000000000000",
            "10000000000000000000",
            "10000000000000000001",
            "10000000000000000001000000000000000000",
            "100000000000000000010000000000000000000",
            "100000000000000000010000000000000000001",
            "10000000000000000001000000000000000001",
            "100000000000000000010000000000000000010",
            "100000000000000000010000000000000000011",
            "10000000000000000001000000000000000010",
            "10000000000000000001000000000000000011",
            "1000000000000000001",
            "10000000000000000010",
            "10000000000000000011",
            "1000000000000000010",
            "1000000000000000011",
            "a",
            "\u{1F9AD}", // seal
        ];
        let wide: Vec<Vec<u16>> = strs.iter().map(|s| crate::strings::to_wide_z(s)).collect();
        unsafe {
            assert_eq!(StrCmpLogicalW(std::ptr::null(), wide[0].as_ptr()), -2);
            assert_eq!(StrCmpLogicalW(wide[0].as_ptr(), std::ptr::null()), -2);
            assert_eq!(StrCmpLogicalW(std::ptr::null(), std::ptr::null()), -2);
            for a in 0..wide.len() {
                for b in 0..wide.len() {
                    let res = StrCmpLogicalW(wide[a].as_ptr(), wide[b].as_ptr());
                    if a < b {
                        assert!(res < 0, "expected {:?} < {:?}, got {res}", strs[a], strs[b]);
                    } else if a == b {
                        assert_eq!(res, 0, "expected {:?} == {:?}, got {res}", strs[a], strs[b]);
                    } else {
                        assert!(res > 0, "expected {:?} > {:?}, got {res}", strs[a], strs[b]);
                    }
                }
            }
        }
    }

    #[test]
    fn wine_11_23_ishellitem2_persist_idlist_bhid_stream_and_pidl_apis() {
        let root = std::env::temp_dir().join(format!("win32_shell32_deep_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let payload = b"hello stream payload";
        std::fs::write(root.join("sub/payload.txt"), payload).unwrap();
        crate::path::add_mount("S:\\DeepItem", &root);

        unsafe {
            // 1. PIDL creation, parsing, manipulation, and path round-trips.
            let full_w = crate::strings::to_wide_z("S:\\DeepItem\\sub\\payload.txt");
            let mut pidl: *mut u8 = std::ptr::null_mut();
            let mut sfgao_out: u32 = 0;
            assert_eq!(
                SHParseDisplayName(
                    full_w.as_ptr(),
                    std::ptr::null_mut(),
                    &mut pidl,
                    SFGAO_FILESYSTEM | SFGAO_FOLDER,
                    &mut sfgao_out,
                ),
                S_OK
            );
            assert!(!pidl.is_null());
            assert_eq!(sfgao_out, SFGAO_FILESYSTEM);
            assert!(ILGetSize(pidl) > 2);
            assert!(!ILGetNext(pidl).is_null());

            let mut path_w = [0u16; MAX_PATH_CHARS];
            assert_eq!(SHGetPathFromIDListW(pidl, path_w.as_mut_ptr()), TRUE);
            assert_eq!(from_wide(path_w.as_ptr()), "S:\\DeepItem\\sub\\payload.txt");

            let mut path_a = [0u8; MAX_PATH_CHARS];
            assert_eq!(SHGetPathFromIDListA(pidl, path_a.as_mut_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(path_a.as_ptr()), "S:\\DeepItem\\sub\\payload.txt");

            // SHGetNameFromIDList
            let mut name_ptr: LPWSTR = std::ptr::null_mut();
            assert_eq!(SHGetNameFromIDList(pidl, SIGDN_NORMALDISPLAY, &mut name_ptr), S_OK);
            assert_eq!(from_wide(name_ptr), "payload.txt");
            crate::misc::ole32::CoTaskMemFree(name_ptr as *mut c_void);

            // ILClone, ILIsEqual (case-insensitive), ILRemoveLastID, ILFindLastID, ILCombine
            let cloned = ILClone(pidl);
            assert_eq!(ILIsEqual(pidl, cloned), TRUE);
            let upper_pidl = ILCreateFromPathA(b"s:\\deepitem\\SUB\\PAYLOAD.TXT\0".as_ptr());
            assert!(!upper_pidl.is_null());
            assert_eq!(ILIsEqual(pidl, upper_pidl), TRUE);
            ILFree(upper_pidl);

            let last_id = ILFindLastID(cloned);
            assert!(!last_id.is_null());
            let first_only = ILCloneFirst(pidl);
            assert!(!first_only.is_null());
            assert!(ILGetSize(first_only) < ILGetSize(pidl));
            ILFree(first_only);

            assert_eq!(ILRemoveLastID(cloned), TRUE);
            assert_eq!(SHGetPathFromIDListW(cloned, path_w.as_mut_ptr()), TRUE);
            assert_eq!(from_wide(path_w.as_ptr()), "S:\\DeepItem\\sub");

            let last_copy = ILClone(ILFindLastID(pidl));
            let recombined = ILCombine(cloned, last_copy);
            assert_eq!(ILIsEqual(recombined, pidl), TRUE);
            ILFree(last_copy);
            ILFree(recombined);

            // SHSimpleIDListFromPath succeeds even for a non-existent path.
            let synth_w = crate::strings::to_wide_z("S:\\DeepItem\\not_yet_created.bin");
            let synth_pidl = SHSimpleIDListFromPath(synth_w.as_ptr());
            assert!(!synth_pidl.is_null());
            assert_eq!(SHGetPathFromIDListEx(synth_pidl, path_w.as_mut_ptr(), MAX_PATH_CHARS as u32, 0), TRUE);
            assert_eq!(from_wide(path_w.as_ptr()), "S:\\DeepItem\\not_yet_created.bin");
            ILFree(synth_pidl);

            // 2. IShellItem2 + BHID_Stream + IPersistIDList.
            let iid_item2 = crate::com::IID_IShellItem2.to_bytes();
            let mut item2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(full_w.as_ptr(), std::ptr::null_mut(), iid_item2.as_ptr(), &mut item2),
                S_OK
            );
            assert!(!item2.is_null());

            // BindToHandler(BHID_Stream, IID_IStream) -> read actual payload bytes.
            let bhid_stream = crate::com::BHID_Stream.to_bytes();
            let iid_stream = crate::com::IID_IStream.to_bytes();
            let mut stm: *mut c_void = std::ptr::null_mut();
            let hr_bind = crate::com::com_call_slot_raw(
                item2,
                3,
                &[0, bhid_stream.as_ptr() as u64, iid_stream.as_ptr() as u64, &mut stm as *mut *mut c_void as u64],
            ).unwrap() as HRESULT;
            assert_eq!(hr_bind, S_OK);
            assert!(!stm.is_null());
            let mut rbuf = [0u8; 32];
            let mut nread: u32 = 0;
            let hr_rd = crate::com::com_call_slot(
                stm,
                3, // ISequentialStream::Read
                rbuf.as_mut_ptr() as u64,
                payload.len() as u64,
                &mut nread as *mut u32 as u64,
            );
            assert_eq!(hr_rd, S_OK);
            assert_eq!(nread as usize, payload.len());
            assert_eq!(&rbuf[..payload.len()], payload);
            assert_eq!(crate::com::com_call_release(stm), 0);

            // IShellItem2 property getters: Size, Attributes, FileTime, FileName, Extension, PropVariant.
            let mk_pkey = |g: crate::com::Guid, pid: u32| PropertyKey { fmtid: g.to_bytes(), pid };
            let pk_size = mk_pkey(FMTID_STORAGE, 12);
            let pk_attr = mk_pkey(FMTID_STORAGE, 13);
            let pk_mtime = mk_pkey(FMTID_STORAGE, 14);
            let pk_fname = mk_pkey(FMTID_FILE_NAME, 100);
            let pk_ext = mk_pkey(FMTID_FILE_EXTENSION, 100);
            let pk_unknown = mk_pkey(FMTID_STORAGE, 9999);

            assert_eq!(crate::com::com_call_slot(item2, 12, 0, 0, 0), S_OK); // Update
            let mut sz_u64: u64 = 0;
            assert_eq!(
                crate::com::com_call_slot(item2, 19, &pk_size as *const _ as u64, &mut sz_u64 as *mut u64 as u64, 0),
                S_OK
            );
            assert_eq!(sz_u64, payload.len() as u64);

            let mut attr_u32: u32 = 0;
            assert_eq!(
                crate::com::com_call_slot(item2, 18, &pk_attr as *const _ as u64, &mut attr_u32 as *mut u32 as u64, 0),
                S_OK
            );
            assert_eq!(attr_u32, FILE_ATTRIBUTE_ARCHIVE);

            let mut ft: u64 = 0;
            assert_eq!(
                crate::com::com_call_slot(item2, 15, &pk_mtime as *const _ as u64, &mut ft as *mut u64 as u64, 0),
                S_OK
            );
            assert!(ft > 116_444_736_000_000_000);

            let mut sptr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot(item2, 17, &pk_fname as *const _ as u64, &mut sptr as *mut LPWSTR as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(sptr), "payload.txt");
            crate::misc::ole32::CoTaskMemFree(sptr as *mut c_void);

            assert_eq!(
                crate::com::com_call_slot(item2, 17, &pk_ext as *const _ as u64, &mut sptr as *mut LPWSTR as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(sptr), ".txt");
            crate::misc::ole32::CoTaskMemFree(sptr as *mut c_void);

            let mut pv = [0u8; 24];
            assert_eq!(
                crate::com::com_call_slot(item2, 13, &pk_size as *const _ as u64, pv.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(std::ptr::read_unaligned(pv.as_ptr() as *const u16), 21); // VT_UI8
            assert_eq!(std::ptr::read_unaligned(pv.as_ptr().add(8) as *const u64), payload.len() as u64);
            assert_eq!(
                crate::com::com_call_slot(item2, 13, &pk_unknown as *const _ as u64, pv.as_mut_ptr() as u64, 0),
                TYPE_E_ELEMENTNOTFOUND
            );

            // IPersistIDList + SHGetIDListFromObject
            let mut persist: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::com::com_call_qi(item2, &crate::com::IID_IPersistIDList, &mut persist), S_OK);
            let mut clsid_out = [0u8; 16];
            assert_eq!(crate::com::com_call_slot(persist, 3, clsid_out.as_mut_ptr() as u64, 0, 0), S_OK);
            assert_eq!(crate::com::Guid::from_bytes(clsid_out), crate::com::CLSID_ShellItem);
            assert_eq!(crate::com::com_call_release(persist), 1);

            let mut obj_pidl: *mut u8 = std::ptr::null_mut();
            assert_eq!(SHGetIDListFromObject(item2, &mut obj_pidl), S_OK);
            assert_eq!(ILIsEqual(obj_pidl, pidl), TRUE);
            ILFree(obj_pidl);

            // SHCreateItemFromIDList & SHCreateItemFromRelativeName & SHCreateShellItem
            let mut from_id: *mut c_void = std::ptr::null_mut();
            assert_eq!(SHCreateItemFromIDList(pidl, iid_item2.as_ptr(), &mut from_id), S_OK);
            let mut order: i32 = 99;
            assert_eq!(
                crate::com::com_call_slot(item2, 7, from_id as u64, 0, &mut order as *mut i32 as u64),
                S_OK
            );
            assert_eq!(order, 0);
            assert_eq!(crate::com::com_call_release(from_id), 0);

            let mut parent_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(SHCreateShellItem(std::ptr::null(), std::ptr::null_mut(), cloned, &mut parent_item), S_OK);
            let rel_w = crate::strings::to_wide_z("payload.txt");
            let mut rel_item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromRelativeName(parent_item, rel_w.as_ptr(), std::ptr::null_mut(), iid_item2.as_ptr(), &mut rel_item),
                S_OK
            );
            assert_eq!(crate::com::com_call_slot(item2, 7, rel_item as u64, 0, &mut order as *mut i32 as u64), S_OK);
            assert_eq!(crate::com::com_call_release(rel_item), 0);
            assert_eq!(crate::com::com_call_release(parent_item), 0);

            // CoCreateInstance(&CLSID_ShellItem) + IPersistIDList::SetIDList
            let clsid_si = crate::com::CLSID_ShellItem.to_bytes();
            let iid_pil = crate::com::IID_IPersistIDList.to_bytes();
            let mut empty_pil: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::ole32::CoCreateInstance(
                    clsid_si.as_ptr(),
                    std::ptr::null_mut(),
                    1,
                    iid_pil.as_ptr(),
                    &mut empty_pil,
                ),
                S_OK
            );
            assert_eq!(crate::com::com_call_slot(empty_pil, 4, pidl as u64, 0, 0), S_OK); // SetIDList
            let mut from_co: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::com::com_call_qi(empty_pil, &crate::com::IID_IShellItem, &mut from_co), S_OK);
            let mut disp: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot(from_co, 5, SIGDN_FILESYSPATH as u64, &mut disp as *mut LPWSTR as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(disp), "S:\\DeepItem\\sub\\payload.txt");
            crate::misc::ole32::CoTaskMemFree(disp as *mut c_void);
            assert_eq!(crate::com::com_call_release(from_co), 1);
            assert_eq!(crate::com::com_call_release(empty_pil), 0);

            assert_eq!(crate::com::com_call_release(item2), 0);
            ILFree(cloned);
            ILFree(pidl);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_subfolder_cannot_create_a_replacement_character_directory() {
        unsafe {
            if crate::kernel32::string::GetACP() != 65001 {
                return;
            }
            let mut out = [0xcc; 260];
            // The invalid CSIDL also ensures no directory could be created if
            // conversion ever regresses to replacement-character substitution.
            assert_eq!(
                SHGetFolderPathAndSubDirA(
                    std::ptr::null_mut(), CSIDL_FLAG_CREATE | 0xff, std::ptr::null_mut(), 0,
                    [0xf9, 0].as_ptr(), out.as_mut_ptr(),
                ),
                hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION)
            );
            assert_eq!(&out[..2], &[0, 0xcc]);
        }
    }

    #[test]
    fn wine_11_23_shlwapi_paths_urls_cmdline_and_known_folders() {
        unsafe {
            // 1. PathCanonicalizeA/W
            let mut out_a = [0u8; 260];
            assert_eq!(PathCanonicalizeA(out_a.as_mut_ptr(), b"C:\\a\\.\\b\\..\\c\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "C:\\a\\c");
            assert_eq!(PathCanonicalizeA(out_a.as_mut_ptr(), b"\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "\\");
            assert_eq!(PathCanonicalizeA(out_a.as_mut_ptr(), b"C:\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "C:\\");
            assert_eq!(PathCanonicalizeA(out_a.as_mut_ptr(), b"\\\\srv\\share\\a\\..\\b\0".as_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "\\\\srv\\share\\b");

            // 2. PathIsRelativeA/W (Wine/Windows treats `/foo` as relative!)
            assert_eq!(PathIsRelativeA(b"foo\\bar\0".as_ptr()), TRUE);
            assert_eq!(PathIsRelativeA(b"/unix/style\0".as_ptr()), TRUE);
            assert_eq!(PathIsRelativeA(b"\\rooted\0".as_ptr()), FALSE);
            assert_eq!(PathIsRelativeA(b"C:\\abs\0".as_ptr()), FALSE);
            assert_eq!(PathIsRelativeA(b"C:rel\0".as_ptr()), FALSE);

            // 3. PathRelativePathToA/W & PathCommonPrefixA & PathStripToRootA
            assert_eq!(
                PathRelativePathToA(
                    out_a.as_mut_ptr(),
                    b"C:\\a\\b\\path\0".as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                    b"C:\\a\\x\\y\\file\0".as_ptr(),
                    0,
                ),
                TRUE
            );
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "..\\..\\x\\y\\file");
            assert_eq!(
                PathRelativePathToA(
                    out_a.as_mut_ptr(),
                    b"C:\\a\\b\0".as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                    b"C:\\a\\b\\c.txt\0".as_ptr(),
                    0,
                ),
                TRUE
            );
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), ".\\c.txt");
            assert_eq!(
                PathRelativePathToA(
                    out_a.as_mut_ptr(),
                    b"C:\\a\0".as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                    b"D:\\a\0".as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                ),
                FALSE
            );
            assert_eq!(PathCommonPrefixA(b"C:\\a\\b\\c\0".as_ptr(), b"C:\\a\\b\\d\0".as_ptr(), out_a.as_mut_ptr()), 6);
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), "C:\\a\\b");

            let mut root_buf = *b"C:\\foo\\bar\0";
            assert_eq!(PathStripToRootA(root_buf.as_mut_ptr()), TRUE);
            assert_eq!(crate::strings::from_ansi(root_buf.as_ptr()), "C:\\");
            assert_eq!(PathIsRootA(root_buf.as_ptr()), TRUE);
            assert_eq!(PathIsUNCServerShareA(b"\\\\srv\\share\0".as_ptr()), TRUE);
            assert_eq!(PathIsUNCServerShareA(b"\\\\srv\\share\\sub\0".as_ptr()), FALSE);

            // 4. UrlEscapeA/W, UrlUnescapeA/W, PathCreateFromUrlW/A
            let mut esc_buf = [0u8; 128];
            let mut esc_len: u32 = esc_buf.len() as u32;
            assert_eq!(
                UrlEscapeA(b"http://example.com/a b#c?d\0".as_ptr(), esc_buf.as_mut_ptr(), &mut esc_len, URL_DONT_ESCAPE_EXTRA_INFO),
                S_OK
            );
            assert_eq!(crate::strings::from_ansi(esc_buf.as_ptr()), "http://example.com/a%20b#c?d");

            let mut unesc = *b"http://example.com/a%20b%21#keep%20me\0";
            let mut ulen = unesc.len() as u32;
            assert_eq!(
                UrlUnescapeA(
                    unesc.as_mut_ptr(),
                    std::ptr::null_mut(),
                    &mut ulen,
                    URL_UNESCAPE_INPLACE | URL_DONT_UNESCAPE_EXTRA_INFO,
                ),
                S_OK
            );
            assert_eq!(crate::strings::from_ansi(unesc.as_ptr()), "http://example.com/a b!#keep%20me");

            let mut pbuf = [0u16; 128];
            let mut plen: u32 = pbuf.len() as u32;
            let u_w = crate::strings::to_wide_z("file:///C:/Program%20Files/Game/app.exe");
            assert_eq!(PathCreateFromUrlW(u_w.as_ptr(), pbuf.as_mut_ptr(), &mut plen, 0), S_OK);
            assert_eq!(from_wide(pbuf.as_ptr()), "C:\\Program Files\\Game\\app.exe");

            // 5. CommandLineToArgvW (Wine 11.23 exact argv[0], backslash, 3n-quote, null-argc checks)
            let cmd = crate::strings::to_wide_z("\"C:\\My App\\game.exe\" \"a\\\"b\" c\\\\\"d\" \"x\"\"\"y\"");
            let mut argc = 0i32;
            assert!(CommandLineToArgvW(cmd.as_ptr(), std::ptr::null_mut()).is_null());
            let argv = CommandLineToArgvW(cmd.as_ptr(), &mut argc);
            assert!(!argv.is_null());
            assert_eq!(argc, 4);
            assert_eq!(from_wide(std::ptr::read_unaligned(argv.add(0) as *const LPCWSTR)), "C:\\My App\\game.exe");
            assert_eq!(from_wide(std::ptr::read_unaligned(argv.add(1) as *const LPCWSTR)), "a\"b");
            assert_eq!(from_wide(std::ptr::read_unaligned(argv.add(2) as *const LPCWSTR)), "c\\d");
            assert_eq!(from_wide(std::ptr::read_unaligned(argv.add(3) as *const LPCWSTR)), "x\"y");
            crate::kernel32::memory::LocalFree(argv as *mut c_void);

            // Empty command line yields 1 argument (process exe path).
            let empty_cmd = [0u16];
            let argv_empty = CommandLineToArgvW(empty_cmd.as_ptr(), &mut argc);
            assert!(!argv_empty.is_null());
            assert_eq!(argc, 1);
            crate::kernel32::memory::LocalFree(argv_empty as *mut c_void);

            // 6. SHGetKnownFolderPath invalid flag check & SHGetFolderPathAndSubDirW
            let docs_guid = crate::com::Guid::new(0xFDD39AD0, 0x238F, 0x46AF, [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7]).to_bytes();
            let mut kf_out: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                SHGetKnownFolderPath(docs_guid.as_ptr(), KF_FLAG_NOT_PARENT_RELATIVE, std::ptr::null_mut(), &mut kf_out),
                E_INVALIDARG
            );
            let mut sub_out = [0u16; MAX_PATH_CHARS];
            let sub_w = crate::strings::to_wide_z("MySaves");
            assert_eq!(
                SHGetFolderPathAndSubDirW(std::ptr::null_mut(), 0x05, std::ptr::null_mut(), 0, sub_w.as_ptr(), sub_out.as_mut_ptr()),
                S_OK
            );
            assert!(from_wide(sub_out.as_ptr()).ends_with("\\Documents\\MySaves"));
        }
    }
}
