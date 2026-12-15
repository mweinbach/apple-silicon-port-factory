//! Wine 12.0-rc2 SHLWAPI utility functions and DLL-specific ordinal mapping.
//! Direct forwarding entries follow dlls/shlwapi/shlwapi.spec.
//! Stream behavior follows Wine dlls/shcore/main.c.
//! Delay-load failure dispatch follows Wine 12.0-rc2 dlls/kernelbase/loader.c,
//! Copyright 1993 Robert J. Amstadt, 2006 Mike McCormack,
//! 1995, 2003, 2019 Alexandre Julliard.
//! Copyright 2002 Jon Griffiths, 2016 Sebastian Lackner.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::types::HRESULT;
use crate::{Export, Ptr};
use std::ffi::c_void;

// The runtime previously resolved SHLWAPI through SHELL32. Reuse the
// existing shell functions named by Wine's shlwapi.spec, with SHLWAPI's
// own ordinal assignments.
pub use super::shell32::{
    ParseURLA, ParseURLW, PathAddBackslashA, PathAddBackslashW, PathAppendA, PathAppendW,
    PathCanonicalizeA, PathCanonicalizeW, PathCombineA, PathCombineW, PathCommonPrefixA,
    PathCommonPrefixW, PathCreateFromUrlA, PathCreateFromUrlW, PathFileExistsA, PathFileExistsW,
    PathFindExtensionA, PathFindExtensionW, PathFindFileNameA, PathFindFileNameW,
    PathFindNextComponentA, PathFindNextComponentW, PathIsDirectoryA, PathIsDirectoryW,
    PathIsRelativeA, PathIsRelativeW, PathIsRootA, PathIsRootW, PathIsUNCA, PathIsUNCServerShareA,
    PathIsUNCServerShareW, PathIsUNCW, PathMatchSpecA, PathMatchSpecW, PathRelativePathToA,
    PathRelativePathToW, PathRemoveBackslashA, PathRemoveBackslashW, PathRemoveExtensionA,
    PathRemoveExtensionW, PathRemoveFileSpecA, PathRemoveFileSpecW, PathStripPathA, PathStripPathW,
    PathStripToRootA, PathStripToRootW, StrCmpLogicalW, StrStrIA, StrStrIW, UrlEscapeA, UrlEscapeW,
    UrlUnescapeA, UrlUnescapeW,
};
// @exports ParseURLA ParseURLW PathAddBackslashA PathAddBackslashW PathAppendA PathAppendW
// @exports PathCanonicalizeA PathCanonicalizeW PathCombineA PathCombineW PathCommonPrefixA
// @exports PathCommonPrefixW PathCreateFromUrlA PathCreateFromUrlW PathFileExistsA
// @exports PathFileExistsW PathFindExtensionA PathFindExtensionW PathFindFileNameA
// @exports PathFindFileNameW PathFindNextComponentA PathFindNextComponentW PathIsDirectoryA
// @exports PathIsDirectoryW PathIsRelativeA PathIsRelativeW PathIsRootA PathIsRootW PathIsUNCA
// @exports PathIsUNCServerShareA PathIsUNCServerShareW PathIsUNCW PathMatchSpecA PathMatchSpecW
// @exports PathRelativePathToA PathRelativePathToW PathRemoveBackslashA PathRemoveBackslashW
// @exports PathRemoveExtensionA PathRemoveExtensionW PathRemoveFileSpecA PathRemoveFileSpecW
// @exports PathStripPathA PathStripPathW PathStripToRootA PathStripToRootW StrCmpLogicalW
// @exports StrStrIA StrStrIW UrlEscapeA UrlEscapeW UrlUnescapeA UrlUnescapeW

// Shell helper modules are re-exported here for the DLL export scanner.
mod ui;
pub(super) use ui::SHGetCurColorRes;
mod zones;
pub use ui::{SHIsChildOrSelf, SHSendMessageBroadcastA, SHSendMessageBroadcastW};
// @exports SHIsChildOrSelf SHSendMessageBroadcastA SHSendMessageBroadcastW

pub(super) mod menu;
pub use menu::GetMenuPosFromID;
// @exports GetMenuPosFromID

mod descriptor;
mod system;
pub(super) use system::SHGetIniStringW;
mod stopwatch;
pub(super) use system::write_dll_version;
pub use system::{
    DllGetVersion, MLLoadLibraryA, MLLoadLibraryW, SHDeleteOrphanKeyA, SHDeleteOrphanKeyW,
    SHIsLowMemoryMachine, SHRegisterValidateTemplate, WhichPlatform,
};
// @exports DllGetVersion MLLoadLibraryA MLLoadLibraryW SHDeleteOrphanKeyA SHDeleteOrphanKeyW
// @exports SHIsLowMemoryMachine SHRegisterValidateTemplate WhichPlatform

mod wine_folders;
pub use wine_folders::{
    PathMakeSystemFolderA, PathMakeSystemFolderW, PathUnmakeSystemFolderA, PathUnmakeSystemFolderW,
};
// @exports PathMakeSystemFolderA PathMakeSystemFolderW PathUnmakeSystemFolderA PathUnmakeSystemFolderW

pub(super) mod assoc;
pub use assoc::{
    AssocCreate, AssocIsDangerous, AssocQueryKeyA, AssocQueryKeyW, AssocQueryStringA,
    AssocQueryStringByKeyA, AssocQueryStringByKeyW, AssocQueryStringW,
};
// @exports AssocCreate AssocIsDangerous AssocQueryKeyA AssocQueryKeyW AssocQueryStringA
// @exports AssocQueryStringByKeyA AssocQueryStringByKeyW AssocQueryStringW

mod client;
mod context;
mod description;
mod folder;
pub use client::SHRunIndirectRegClientCommand;
// @exports SHRunIndirectRegClientCommand

mod legacy;
pub(super) use legacy::MapWin32ErrorToSTG;

mod property;
mod wine_bag;
pub use wine_bag::SHGetViewStatePropertyBag;
// @exports SHGetViewStatePropertyBag

mod wine_perceived;
pub use wine_perceived::AssocGetPerceivedType;
// @exports AssocGetPerceivedType

mod wine_palette;
pub use wine_palette::{SHCreateShellPalette, SHGetInverseCMAP};
// @exports SHCreateShellPalette SHGetInverseCMAP

pub(in crate::misc) mod wine_complete;
pub use wine_complete::SHAutoComplete;
// @exports SHAutoComplete

mod wine_msgbox;
pub use wine_msgbox::{SHMessageBoxCheckA, SHMessageBoxCheckW, ShellMessageBoxA, ShellMessageBoxW};
// @exports SHMessageBoxCheckA SHMessageBoxCheckW ShellMessageBoxA ShellMessageBoxW

mod wine_strings;
pub(super) use wine_strings::GetUIVersion;
pub use wine_strings::{
    ColorAdjustLuma, GetAcceptLanguagesA, GetAcceptLanguagesW, IsCharSpaceA, IsCharSpaceW,
    SHFormatDateTimeA, SHFormatDateTimeW, SHLoadIndirectString, UrlFixupW, wnsprintfA, wnsprintfW,
    wvnsprintfA, wvnsprintfW,
};
// @exports ColorAdjustLuma GetAcceptLanguagesA GetAcceptLanguagesW IsCharSpaceA IsCharSpaceW
// @exports SHFormatDateTimeA SHFormatDateTimeW SHLoadIndirectString UrlFixupW wnsprintfA wnsprintfW
// @exports wvnsprintfA wvnsprintfW

mod wine_reg_bag;
mod wine_shell_key;
mod wine_alloc;
mod wine_blocks;
mod wine_com;
mod retail;
pub use wine_com::{
    ConnectToConnectionPoint, IStream_ReadPidl, IStream_WritePidl, IUnknown_GetWindow, QISearch,
    SHAllocShared, SHCreateStreamWrapper,
    SHFreeShared, SHLockShared, SHSkipJunction, SHUnlockShared,
};
// @exports ConnectToConnectionPoint IUnknown_GetWindow QISearch SHAllocShared SHCreateStreamWrapper
// @exports IStream_ReadPidl IStream_WritePidl SHFreeShared SHLockShared SHSkipJunction SHUnlockShared

// Internal names shared with SHCORE. Only their explicit ordinal keys are exported.
pub(super) use assoc::QuerySourceCreateFromKeyEx;
pub(super) use ui::{
    SHCreateWorkerWindowW, SHRegisterClassW, SHWaitForSendMessageThread, SHWaitForThreadWithWakeMask,
};
pub(super) use system::{SHGetValueGoodBootA, SHGetValueGoodBootW};
pub(super) use wine_strings::{SHAnsiToUnicodeCP, SHLoadRegUIStringW, SHUnicodeToAnsiCP};
pub(super) use wine_alloc::SHQueueUserWorkItem;
pub(super) use wine_com::{
    IUnknown_GetClassID, IUnknown_ProfferService, SHGetObjectCompatFlags, SHGetSizeShared,
    SHIsEmptyStream, SHLockSharedEx, SHMapHandle,
};

mod canonical;
pub use canonical::{UrlCanonicalizeA, UrlCanonicalizeW};
// @exports UrlCanonicalizeA UrlCanonicalizeW

mod display;
pub use display::{
    ColorHLSToRGB, ColorRGBToHLS, StrFormatByteSize64A, StrFormatByteSizeA, StrFormatByteSizeEx,
    StrFormatByteSizeW, StrFormatKBSizeA, StrFormatKBSizeW, StrFromTimeIntervalA,
    StrFromTimeIntervalW,
};
// @exports ColorHLSToRGB ColorRGBToHLS StrFormatByteSize64A StrFormatByteSizeA
// @exports StrFormatByteSizeEx StrFormatByteSizeW StrFormatKBSizeA StrFormatKBSizeW
// @exports StrFromTimeIntervalA StrFromTimeIntervalW

mod layout;
pub use layout::{PathCompactPathA, PathCompactPathW, PathSetDlgItemPathA, PathSetDlgItemPathW};
// @exports PathCompactPathA PathCompactPathW PathSetDlgItemPathA PathSetDlgItemPathW

mod paths;
pub use paths::{
    PathAddExtensionA, PathAddExtensionW, PathBuildRootA, PathBuildRootW, PathCompactPathExA,
    PathCompactPathExW, PathFileExistsAndAttributesA, PathFileExistsAndAttributesW,
    PathFindSuffixArrayA, PathFindSuffixArrayW, PathGetArgsA, PathGetArgsW, PathGetCharTypeA,
    PathGetCharTypeW, PathGetDriveNumberA, PathGetDriveNumberW, PathIsDirectoryEmptyA,
    PathIsDirectoryEmptyW, PathIsFileSpecA, PathIsFileSpecW, PathIsLFNFileSpecA, PathIsLFNFileSpecW, PathIsNetworkPathA,
    PathIsNetworkPathW, PathIsPrefixA, PathIsPrefixW, PathIsSameRootA, PathIsSameRootW,
    PathIsSystemFolderA, PathIsSystemFolderW, PathIsUNCServerA, PathIsUNCServerW, PathIsValidCharA,
    PathIsValidCharW, PathMakePrettyA, PathMakePrettyW, PathMatchSpecExA, PathMatchSpecExW,
    PathParseIconLocationA, PathParseIconLocationW, PathQuoteSpacesA, PathQuoteSpacesW,
    PathRemoveArgsA, PathRemoveArgsW, PathRemoveBlanksA, PathRemoveBlanksW, PathRenameExtensionA,
    PathRenameExtensionW, PathSkipLeadingSlashesA, PathSkipRootA, PathSkipRootW,
    PathUnExpandEnvStringsA, PathUnExpandEnvStringsW, PathUndecorateA, PathUndecorateW,
    PathUnquoteSpacesA, PathUnquoteSpacesW,
};
// @exports PathAddExtensionA PathAddExtensionW PathBuildRootA PathBuildRootW PathCompactPathExA
// @exports PathCompactPathExW PathFileExistsAndAttributesA PathFileExistsAndAttributesW
// @exports PathFindSuffixArrayA PathFindSuffixArrayW PathGetArgsA PathGetArgsW PathGetCharTypeA
// @exports PathGetCharTypeW PathGetDriveNumberA PathGetDriveNumberW PathIsDirectoryEmptyA
// @exports PathIsFileSpecA PathIsFileSpecW
// @exports PathIsDirectoryEmptyW PathIsLFNFileSpecA PathIsLFNFileSpecW PathIsNetworkPathA
// @exports PathIsNetworkPathW PathIsPrefixA PathIsPrefixW PathIsSameRootA PathIsSameRootW
// @exports PathIsSystemFolderA PathIsSystemFolderW PathIsUNCServerA PathIsUNCServerW
// @exports PathIsValidCharA PathIsValidCharW PathMakePrettyA PathMakePrettyW PathMatchSpecExA
// @exports PathMatchSpecExW PathParseIconLocationA PathParseIconLocationW PathQuoteSpacesA
// @exports PathQuoteSpacesW PathRemoveArgsA PathRemoveArgsW PathRemoveBlanksA PathRemoveBlanksW
// @exports PathRenameExtensionA PathRenameExtensionW PathSkipLeadingSlashesA PathSkipRootA
// @exports PathSkipRootW PathUnExpandEnvStringsA PathUnExpandEnvStringsW PathUndecorateA
// @exports PathUndecorateW PathUnquoteSpacesA PathUnquoteSpacesW

mod search;
mod shell_raw;
pub use search::{
    PathFileExistsDefExtA, PathFileExistsDefExtW, PathFindOnPathA, PathFindOnPathExA,
    PathFindOnPathExW, PathFindOnPathW, PathIsContentTypeA, PathIsContentTypeW,
    PathSearchAndQualifyA, PathSearchAndQualifyW,
};
// @exports PathFileExistsDefExtA PathFileExistsDefExtW PathFindOnPathA PathFindOnPathExA
// @exports PathFindOnPathExW PathFindOnPathW PathIsContentTypeA PathIsContentTypeW
// @exports PathSearchAndQualifyA PathSearchAndQualifyW

mod strings;
pub use strings::{
    ChrCmpIA, ChrCmpIW, IntlStrEqWorkerA, IntlStrEqWorkerW, SHStripMneumonicA, SHStripMneumonicW,
    SHTruncateString, StrCSpnA, StrCSpnIA, StrCSpnIW, StrCSpnW, StrCatBuffA, StrCatBuffW,
    StrCatChainW, StrCatW, StrChrA, StrChrIA, StrChrIW, StrChrNW, StrChrW, StrCmpCA, StrCmpCW,
    StrCmpICA, StrCmpICW, StrCmpIW, StrCmpNA, StrCmpNCA, StrCmpNCW, StrCmpNIA, StrCmpNICA,
    StrCmpNICW, StrCmpNIW, StrCmpNW, StrCmpW, StrCpyNW, StrCpyNXA, StrCpyNXW, StrCpyW, StrDupA,
    StrDupW, StrIsIntlEqualA, StrIsIntlEqualW, StrNCatA, StrNCatW, StrPBrkA, StrPBrkW, StrRChrA,
    StrRChrIA, StrRChrIW, StrRChrW, StrRStrIA, StrRStrIW, StrSpnA, StrSpnW, StrStrA, StrStrNIW,
    StrStrNW, StrStrW, StrToInt64ExA, StrToInt64ExW, StrToIntA, StrToIntExA, StrToIntExW,
    StrToIntW, StrTrimA, StrTrimW,
};
// @exports ChrCmpIA ChrCmpIW IntlStrEqWorkerA IntlStrEqWorkerW SHStripMneumonicA
// @exports SHStripMneumonicW SHTruncateString StrCSpnA StrCSpnIA StrCSpnIW StrCSpnW StrCatBuffA
// @exports StrCatBuffW StrCatChainW StrCatW StrChrA StrChrIA StrChrIW StrChrNW StrChrW StrCmpCA
// @exports StrCmpCW StrCmpICA StrCmpICW StrCmpIW StrCmpNA StrCmpNCA StrCmpNCW StrCmpNIA
// @exports StrCmpNICA StrCmpNICW StrCmpNIW StrCmpNW StrCmpW StrCpyNW StrCpyNXA StrCpyNXW StrCpyW
// @exports StrDupA StrDupW StrIsIntlEqualA StrIsIntlEqualW StrNCatA StrNCatW StrPBrkA StrPBrkW
// @exports StrRChrA StrRChrIA StrRChrIW StrRChrW StrRStrIA StrRStrIW StrSpnA StrSpnW StrStrA
// @exports StrStrNIW StrStrNW StrStrW StrToInt64ExA StrToInt64ExW StrToIntA StrToIntExA
// @exports StrToIntExW StrToIntW StrTrimA StrTrimW

mod strret;
pub use strret::{
    CLSIDFromProgIDWrap, CLSIDFromStringWrap, GUIDFromStringA, GUIDFromStringW, SHStringFromGUIDA,
    SHStringFromGUIDW, StrRetToBSTR, StrRetToBufA, StrRetToBufW, StrRetToStrA, StrRetToStrW,
};
// @exports CLSIDFromProgIDWrap CLSIDFromStringWrap GUIDFromStringA GUIDFromStringW
// @exports SHStringFromGUIDA SHStringFromGUIDW StrRetToBSTR StrRetToBufA StrRetToBufW
// @exports StrRetToStrA StrRetToStrW

mod urls;
pub use urls::{
    HashData, PathCreateFromUrlAlloc, PathIsURLA, PathIsURLW, UrlApplySchemeA, UrlApplySchemeW,
    UrlCombineA, UrlCompareA, UrlCompareW, UrlCreateFromPathA, UrlCreateFromPathW, UrlGetLocationA,
    UrlGetLocationW, UrlGetPartA, UrlGetPartW, UrlHashA, UrlHashW, UrlIsA, UrlIsNoHistoryA, UrlIsNoHistoryW, UrlIsOpaqueA,
    UrlIsOpaqueW, UrlIsW,
};
// @exports HashData PathCreateFromUrlAlloc PathIsURLA PathIsURLW UrlApplySchemeA UrlApplySchemeW
// @exports UrlCombineA UrlCompareA UrlCompareW UrlCreateFromPathA UrlCreateFromPathW
// @exports UrlGetLocationA UrlGetLocationW UrlGetPartA UrlGetPartW UrlHashA UrlHashW UrlIsA
// @exports UrlIsNoHistoryA UrlIsNoHistoryW UrlIsOpaqueA UrlIsOpaqueW UrlIsW

mod usregistry;
pub use usregistry::{
    SHRegCloseUSKey, SHRegCreateUSKeyA, SHRegCreateUSKeyW, SHRegDeleteEmptyUSKeyA,
    SHRegDeleteEmptyUSKeyW, SHRegDeleteUSValueA, SHRegDeleteUSValueW, SHRegEnumUSKeyA,
    SHRegEnumUSKeyW, SHRegEnumUSValueA, SHRegEnumUSValueW, SHRegGetBoolUSValueA,
    SHRegGetBoolUSValueW, SHRegGetCLSIDKeyA, SHRegGetCLSIDKeyW, SHRegGetUSValueA, SHRegGetUSValueW,
    SHRegOpenUSKeyA, SHRegOpenUSKeyW, SHRegQueryInfoUSKeyA, SHRegQueryInfoUSKeyW,
    SHRegQueryUSValueA, SHRegQueryUSValueW, SHRegSetUSValueA, SHRegSetUSValueW, SHRegWriteUSValueA,
    SHRegWriteUSValueW,
};
// @exports SHRegCloseUSKey SHRegCreateUSKeyA SHRegCreateUSKeyW SHRegDeleteEmptyUSKeyA
// @exports SHRegDeleteEmptyUSKeyW SHRegDeleteUSValueA SHRegDeleteUSValueW SHRegEnumUSKeyA
// @exports SHRegEnumUSKeyW SHRegEnumUSValueA SHRegEnumUSValueW SHRegGetBoolUSValueA
// @exports SHRegGetBoolUSValueW SHRegGetCLSIDKeyA SHRegGetCLSIDKeyW SHRegGetUSValueA
// @exports SHRegGetUSValueW SHRegOpenUSKeyA SHRegOpenUSKeyW SHRegQueryInfoUSKeyA
// @exports SHRegQueryInfoUSKeyW SHRegQueryUSValueA SHRegQueryUSValueW SHRegSetUSValueA
// @exports SHRegSetUSValueW SHRegWriteUSValueA SHRegWriteUSValueW

mod hot71;
mod links75;
mod pool75;
mod ord102;
mod ord285;
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "ParseURLA"),
    (2, "ParseURLW"),
    (3, "PathFileExistsDefExtA"),
    (4, "PathFileExistsDefExtW"),
    (5, "PathFindOnPathExA"),
    (6, "PathFindOnPathExW"),
    (7, "SHAllocShared"),
    (8, "SHLockShared"),
    (9, "SHUnlockShared"),
    (10, "SHFreeShared"),
    (11, "#11"),
    (12, "SHCreateMemStream"),
    (13, "#13"),
    (14, "GetAcceptLanguagesA"),
    (15, "GetAcceptLanguagesW"),
    (16, "SHCreateThread"),
    (17, "#17"),
    (18, "#18"),
    (19, "#19"),
    (20, "#20"),
    (21, "#21"),
    (22, "#22"),
    (23, "SHStringFromGUIDA"),
    (24, "SHStringFromGUIDW"),
    (25, "IsCharAlphaWrapW"),
    (26, "IsCharUpperWrapW"),
    (27, "IsCharLowerWrapW"),
    (28, "IsCharAlphaNumericWrapW"),
    (29, "IsCharSpaceW"),
    (30, "#30"),
    (31, "#31"),
    (32, "#32"),
    (33, "#33"),
    (34, "#34"),
    (35, "#35"),
    (36, "AppendMenuWrapW"),
    (37, "CallWindowProcWrapW"),
    (38, "CharLowerWrapW"),
    (39, "CharLowerBuffWrapW"),
    (40, "CharNextWrapW"),
    (41, "CharPrevWrapW"),
    (42, "#42"),
    (43, "CharUpperWrapW"),
    (44, "CharUpperBuffWrapW"),
    (45, "CompareStringWrapW"),
    (46, "CopyAcceleratorTableWrapW"),
    (47, "CreateAcceleratorTableWrapW"),
    (48, "CreateDCWrapW"),
    (49, "CreateDialogParamWrapW"),
    (50, "CreateDirectoryWrapW"),
    (51, "CreateEventWrapW"),
    (52, "CreateFileWrapW"),
    (53, "CreateFontIndirectWrapW"),
    (54, "CreateICWrapW"),
    (55, "CreateWindowExWrapW"),
    (56, "DefWindowProcWrapW"),
    (57, "DeleteFileWrapW"),
    (58, "DialogBoxIndirectParamWrapW"),
    (59, "DialogBoxParamWrapW"),
    (60, "DispatchMessageWrapW"),
    (61, "DrawTextWrapW"),
    (62, "#62"),
    (63, "#63"),
    (64, "EnumResourceNamesWrapW"),
    (65, "FindFirstFileWrapW"),
    (66, "FindResourceWrapW"),
    (67, "FindWindowWrapW"),
    (68, "FormatMessageWrapW"),
    (69, "GetClassInfoWrapW"),
    (70, "GetClassLongWrapW"),
    (71, "GetClassNameWrapW"),
    (72, "GetClipboardFormatNameWrapW"),
    (73, "GetCurrentDirectoryWrapW"),
    (74, "GetDlgItemTextWrapW"),
    (75, "GetFileAttributesWrapW"),
    (76, "GetFullPathNameWrapW"),
    (77, "GetLocaleInfoWrapW"),
    (78, "GetMenuStringWrapW"),
    (79, "GetMessageWrapW"),
    (80, "GetModuleFileNameWrapW"),
    (81, "GetSystemDirectoryWrapW"),
    (82, "SearchPathWrapW"),
    (83, "GetModuleHandleWrapW"),
    (84, "GetObjectWrapW"),
    (85, "GetPrivateProfileIntWrapW"),
    (86, "GetProfileStringWrapW"),
    (87, "GetPropWrapW"),
    (88, "GetStringTypeExWrapW"),
    (89, "GetTempFileNameWrapW"),
    (90, "GetTempPathWrapW"),
    (91, "GetTextExtentPoint32WrapW"),
    (92, "GetTextFaceWrapW"),
    (93, "GetTextMetricsWrapW"),
    (94, "GetWindowLongWrapW"),
    (95, "GetWindowTextWrapW"),
    (96, "GetWindowTextLengthWrapW"),
    (97, "GetWindowsDirectoryWrapW"),
    (98, "InsertMenuWrapW"),
    (99, "IsDialogMessageWrapW"),
    (100, "LoadAcceleratorsWrapW"),
    (101, "LoadBitmapWrapW"),
    (102, "LoadCursorWrapW"),
    (103, "LoadIconWrapW"),
    (104, "LoadImageWrapW"),
    (105, "LoadLibraryExWrapW"),
    (106, "LoadMenuWrapW"),
    (107, "LoadStringWrapW"),
    (108, "#108"),
    (109, "ModifyMenuWrapW"),
    (110, "GetCharWidth32WrapW"),
    (111, "#111"),
    (112, "CopyFileWrapW"),
    (113, "MoveFileWrapW"),
    (114, "OemToCharWrapW"),
    (115, "OutputDebugStringWrapW"),
    (116, "PeekMessageWrapW"),
    (117, "PostMessageWrapW"),
    (118, "PostThreadMessageWrapW"),
    (119, "RegCreateKeyWrapW"),
    (120, "RegCreateKeyExWrapW"),
    (121, "RegDeleteKeyWrapW"),
    (122, "RegEnumKeyWrapW"),
    (123, "RegEnumKeyExWrapW"),
    (124, "RegOpenKeyWrapW"),
    (125, "RegOpenKeyExWrapW"),
    (126, "RegQueryInfoKeyWrapW"),
    (127, "RegQueryValueWrapW"),
    (128, "RegQueryValueExWrapW"),
    (129, "RegSetValueWrapW"),
    (130, "RegSetValueExWrapW"),
    (131, "RegisterClassWrapW"),
    (132, "RegisterClipboardFormatWrapW"),
    (133, "RegisterWindowMessageWrapW"),
    (134, "RemovePropWrapW"),
    (135, "SendDlgItemMessageWrapW"),
    (136, "SendMessageWrapW"),
    (137, "SetCurrentDirectoryWrapW"),
    (138, "SetDlgItemTextWrapW"),
    (139, "SetMenuItemInfoWrapW"),
    (140, "SetPropWrapW"),
    (141, "SetWindowLongWrapW"),
    (142, "SetWindowsHookExWrapW"),
    (143, "SetWindowTextWrapW"),
    (144, "#144"),
    (145, "SystemParametersInfoWrapW"),
    (146, "TranslateAcceleratorWrapW"),
    (147, "UnregisterClassWrapW"),
    (148, "VkKeyScanWrapW"),
    (149, "#149"),
    (150, "wvsprintfWrapW"),
    (151, "StrCmpNCA"),
    (152, "StrCmpNCW"),
    (153, "StrCmpNICA"),
    (154, "StrCmpNICW"),
    (155, "StrCmpCA"),
    (156, "StrCmpCW"),
    (157, "StrCmpICA"),
    (158, "StrCmpICW"),
    (159, "CompareStringAltW"),
    (160, "#160"),
    (161, "#161"),
    (162, "SHTruncateString"),
    (163, "#163"),
    (164, "#164"),
    (165, "#165"),
    (166, "#166"),
    (167, "#167"),
    (168, "ConnectToConnectionPoint"),
    (169, "IUnknown_AtomicRelease"),
    (170, "PathSkipLeadingSlashesA"),
    (171, "#171"),
    (172, "IUnknown_GetWindow"),
    (173, "#173"),
    (174, "IUnknown_SetSite"),
    (175, "#175"),
    (176, "IUnknown_QueryService"),
    (177, "#177"),
    (178, "#178"),
    (179, "#179"),
    (180, "#180"),
    (181, "#181"),
    (182, "#182"),
    (183, "#183"),
    (184, "IStream_Read"),
    (185, "SHMessageBoxCheckA"),
    (186, "#186"),
    (187, "#187"),
    (188, "#188"),
    (189, "#189"),
    (190, "#190"),
    (191, "SHMessageBoxCheckW"),
    (192, "#192"),
    (193, "#193"),
    (194, "#194"),
    (195, "#195"),
    (196, "#196"),
    (197, "#197"),
    (198, "#198"),
    (199, "IUnknown_Set"),
    (200, "#200"),
    (201, "#201"),
    (202, "#202"),
    (203, "SHStripMneumonicA"),
    (204, "SHIsChildOrSelf"),
    (205, "#205"),
    (206, "#206"),
    (207, "#207"),
    (208, "#208"),
    (209, "#209"),
    (210, "#210"),
    (211, "#211"),
    (212, "IStream_Write"),
    (213, "IStream_Reset"),
    (214, "IStream_Size"),
    (215, "SHAnsiToUnicode"),
    (216, "#216"),
    (217, "SHUnicodeToAnsi"),
    (218, "#218"),
    (219, "QISearch"),
    (220, "#220"),
    (221, "#221"),
    (222, "#222"),
    (223, "#223"),
    (224, "#224"),
    (225, "SHStripMneumonicW"),
    (226, "#226"),
    (227, "#227"),
    (228, "#228"),
    (229, "#229"),
    (230, "#230"),
    (231, "#231"),
    (232, "#232"),
    (233, "#233"),
    (234, "#234"),
    (235, "#235"),
    (236, "#236"),
    (237, "#237"),
    (238, "#238"),
    (239, "#239"),
    (240, "#240"),
    (241, "#241"),
    (242, "#242"),
    (243, "#243"),
    (244, "#244"),
    (245, "#245"),
    (246, "#246"),
    (247, "#247"),
    (248, "#248"),
    (249, "#249"),
    (250, "#250"),
    (251, "#251"),
    (252, "#252"),
    (253, "#253"),
    (254, "#254"),
    (255, "#255"),
    (256, "IUnknown_GetSite"),
    (257, "#257"),
    (258, "#258"),
    (259, "#259"),
    (260, "#260"),
    (261, "#261"),
    (262, "#262"),
    (263, "#263"),
    (264, "#264"),
    (265, "#265"),
    (266, "#266"),
    (267, "#267"),
    (268, "#268"),
    (269, "GUIDFromStringA"),
    (270, "GUIDFromStringW"),
    (271, "#271"),
    (273, "#273"),
    (274, "#274"),
    (275, "#275"),
    (276, "WhichPlatform"),
    (277, "#277"),
    (278, "#278"),
    (279, "#279"),
    (280, "SHRegGetIntW"),
    (281, "#281"),
    (282, "#282"),
    (283, "#283"),
    (284, "#284"),
    (285, "#285"),
    (286, "#286"),
    (287, "#287"),
    (288, "#288"),
    (289, "#289"),
    (290, "#290"),
    (291, "#291"),
    (292, "#292"),
    (294, "#294"),
    (295, "#295"),
    (296, "#296"),
    (297, "#297"),
    (298, "WritePrivateProfileStringWrapW"),
    (299, "ExtTextOutWrapW"),
    (300, "CreateFontWrapW"),
    (301, "DrawTextExWrapW"),
    (302, "GetMenuItemInfoWrapW"),
    (303, "InsertMenuItemWrapW"),
    (304, "#304"),
    (305, "CreateMutexWrapW"),
    (306, "ExpandEnvironmentStringsWrapW"),
    (307, "CreateSemaphoreWrapW"),
    (308, "#308"),
    (309, "LoadLibraryWrapW"),
    (310, "GetTimeFormatWrapW"),
    (311, "GetDateFormatWrapW"),
    (312, "GetPrivateProfileStringWrapW"),
    (313, "#313"),
    (314, "RegisterClassExWrapW"),
    (315, "GetClassInfoExWrapW"),
    (316, "#316"),
    (317, "#317"),
    (318, "#318"),
    (319, "FindWindowExWrapW"),
    (320, "#320"),
    (321, "#321"),
    (322, "#322"),
    (323, "#323"),
    (324, "#324"),
    (325, "#325"),
    (326, "#326"),
    (327, "#327"),
    (328, "#328"),
    (329, "#329"),
    (330, "#330"),
    (331, "#331"),
    (332, "#332"),
    (333, "#333"),
    (334, "#334"),
    (335, "#335"),
    (336, "#336"),
    (337, "#337"),
    (338, "SetFileAttributesWrapW"),
    (339, "GetNumberFormatWrapW"),
    (340, "MessageBoxWrapW"),
    (341, "FindNextFileWrapW"),
    (342, "#342"),
    (343, "SHRegGetCLSIDKeyA"),
    (344, "SHRegGetCLSIDKeyW"),
    (345, "SHAnsiToAnsi"),
    (346, "SHUnicodeToUnicode"),
    (347, "RegDeleteValueWrapW"),
    (348, "#348"),
    (349, "#349"),
    (350, "#350"),
    (351, "#351"),
    (352, "#352"),
    (353, "SHFormatDateTimeA"),
    (354, "SHFormatDateTimeW"),
    (355, "#355"),
    (356, "#356"),
    (357, "#357"),
    (358, "#358"),
    (359, "OpenEventWrapW"),
    (360, "RemoveDirectoryWrapW"),
    (361, "GetShortPathNameWrapW"),
    (362, "GetUserNameWrapW"),
    (363, "#363"),
    (364, "#364"),
    (365, "#365"),
    (366, "RegEnumValueWrapW"),
    (367, "WritePrivateProfileStructWrapW"),
    (368, "GetPrivateProfileStructWrapW"),
    (369, "CreateProcessWrapW"),
    (370, "#370"),
    (371, "#371"),
    (372, "#372"),
    (373, "#373"),
    (374, "#374"),
    (375, "#375"),
    (376, "MLGetUILanguage"),
    (377, "MLLoadLibraryA"),
    (378, "MLLoadLibraryW"),
    (379, "#379"),
    (380, "#380"),
    (381, "#381"),
    (382, "#382"),
    (383, "#383"),
    (384, "#384"),
    (385, "#385"),
    (386, "#386"),
    (387, "#387"),
    (388, "ShellMessageBoxW"),
    (389, "#389"),
    (390, "#390"),
    (391, "#391"),
    (392, "EndDialogWrap"),
    (393, "CreateDialogIndirectParamWrapW"),
    (394, "#394"),
    (395, "#395"),
    (396, "#396"),
    (397, "#397"),
    (398, "#398"),
    (399, "StrCpyNXA"),
    (400, "StrCpyNXW"),
    (401, "#401"),
    (402, "#402"),
    (403, "#403"),
    (404, "#404"),
    (405, "#405"),
    (406, "#406"),
    (407, "#407"),
    (408, "#408"),
    (409, "#409"),
    (410, "#410"),
    (411, "#411"),
    (412, "#412"),
    (413, "#413"),
    (414, "#414"),
    (415, "#415"),
    (416, "#416"),
    (417, "#417"),
    (418, "MLFreeLibrary"),
    (419, "#419"),
    (421, "#421"),
    (422, "#422"),
    (423, "#423"),
    (424, "#424"),
    (425, "DeleteMenuWrap"),
    (426, "DestroyMenuWrap"),
    (427, "#427"),
    (428, "#428"),
    (429, "#429"),
    (430, "#430"),
    (431, "#431"),
    (432, "SHSendMessageBroadcastA"),
    (433, "SHSendMessageBroadcastW"),
    (434, "SendMessageTimeoutWrapW"),
    (435, "CLSIDFromProgIDWrap"),
    (436, "CLSIDFromStringWrap"),
    (437, "IsOS"),
    (438, "#438"),
    (439, "#439"),
    (440, "#440"),
    (441, "#441"),
    (442, "GetEnvironmentVariableWrapW"),
    (443, "SHGetSystemWindowsDirectoryA"),
    (444, "SHGetSystemWindowsDirectoryW"),
    (445, "PathFileExistsAndAttributesA"),
    (446, "PathFileExistsAndAttributesW"),
    (447, "#447"),
    (448, "#448"),
    (449, "#449"),
    (450, "#450"),
    (451, "#451"),
    (452, "#452"),
    (453, "#453"),
    (454, "#454"),
    (455, "PathIsValidCharA"),
    (456, "PathIsValidCharW"),
    (457, "GetLongPathNameWrapW"),
    (458, "GetLongPathNameWrapA"),
    (459, "SHExpandEnvironmentStringsA"),
    (460, "SHExpandEnvironmentStringsW"),
    (461, "#461"),
    (462, "UrlFixupW"),
    (463, "SHExpandEnvironmentStringsForUserA"),
    (464, "SHExpandEnvironmentStringsForUserW"),
    (465, "#465"),
    (466, "#466"),
    (467, "SHRunIndirectRegClientCommand"),
    (468, "#468"),
    (469, "#469"),
    (470, "#470"),
    (471, "#471"),
    (472, "#472"),
    (473, "#473"),
    (474, "#474"),
    (475, "#475"),
    (476, "#476"),
    (477, "#477"),
    (478, "#478"),
    (479, "#479"),
    (480, "UrlCrackW"),
    (481, "#481"),
    (482, "#482"),
    (483, "#483"),
    (484, "#484"),
    (485, "#485"),
    (486, "#486"),
    (487, "SHLoadIndirectString"),
    (488, "#488"),
    (489, "GlobalAddAtomWrapW"),
    (490, "GlobalFindAtomWrapW"),
    (491, "#491"),
    (492, "#492"),
    (493, "#493"),
    (494, "#494"),
    (495, "#495"),
    (496, "#496"),
    (497, "#497"),
    (498, "#498"),
    (499, "#499"),
    (505, "#505"),
    (506, "#506"),
    (507, "#507"),
    (508, "#508"),
    (509, "#509"),
    (510, "#510"),
    (511, "#511"),
    (512, "IStream_ReadPidl"),
    (513, "IStream_WritePidl"),
    (514, "#514"),
    (515, "SHGetViewStatePropertyBag"),
    (516, "#516"),
    (517, "#517"),
    (518, "#518"),
    (519, "#519"),
    (520, "#520"),
    (521, "#521"),
    (522, "#522"),
    (523, "#523"),
    (524, "#524"),
    (525, "#525"),
    (526, "#526"),
    (527, "#527"),
    (528, "#528"),
    (529, "#529"),
    (530, "#530"),
    (531, "#531"),
    (532, "#532"),
    (533, "#533"),
    (534, "#534"),
    (535, "#535"),
    (536, "#536"),
    (537, "#537"),
    (538, "#538"),
    (539, "#539"),
    (540, "#540"),
    (541, "#541"),
    (542, "#542"),
    (543, "#543"),
    (544, "#544"),
    (545, "#545"),
    (546, "#546"),
    (548, "#548"),
    (549, "#549"),
    (550, "#550"),
    (551, "#551"),
];

// Wine 12.0-rc2 dlls/shlwapi/ordinal.c uses DWORD and WORD return
// values in these two wrappers. Their underlying Win64 functions
// return DWORD_PTR and BOOL respectively.
unsafe extern "win64" fn SHGetFileInfoWrapW(
    path: *const u16, attrs: u32, info: *mut u8, size: u32, flags: u32,
) -> u32 {
    super::shell32::SHGetFileInfoW(path, attrs, info, size, flags) as u32
}

unsafe extern "win64" fn VerQueryValueWrapW(
    data: *const u8, query: *const u16, out: *mut *mut u8, len: *mut u32,
) -> u16 {
    super::version::VerQueryValueW(data, query, out, len) as u16
}

/// Wine shlwapi.spec forwards to kernel32, then kernelbase. Keep the
/// original addresses in the exception record, including MAKEINTRESOURCE
/// ordinal imports. Neither argument needs to be dereferenced here.
pub unsafe extern "win64" fn DelayLoadFailureHook(module: *const u8, proc: *const u8) -> *const c_void {
    const EXCEPTION_WINE_STUB: u32 = 0x8000_0100;
    crate::unwind::raise_export_exception_with_flags(
        DelayLoadFailureHook as *const () as usize,
        "shlwapi.dll",
        "DelayLoadFailureHook",
        EXCEPTION_WINE_STUB,
        crate::unwind::EXCEPTION_NONCONTINUABLE,
        &[module as u64, proc as u64],
    );
    std::ptr::null()
}

// Wine 12.0-rc2 dlls/kernelbase/path.c handles combination and
// canonicalization together, including URL flags and size probes.
pub unsafe extern "win64" fn UrlCombineW(
    base: *const u16,
    relative: *const u16,
    output: *mut u16,
    length: *mut u32,
    flags: u32,
) -> HRESULT {
    canonical::combine(base, relative, output, length, flags)
}

// Wine 12.0-rc2 dlls/shcore/main.c, shstream_create and SHCreateMemStream.
// SHCore and SHLWAPI ordinal 12 share a stream that owns an independent
// copy at position zero. A null initializer denotes an empty stream.
pub unsafe extern "win64" fn SHCreateMemStream(initial: *const u8, count: u32) -> *mut c_void {
    if initial.is_null() || count == 0 {
        return super::ole32::memory_stream(&[]);
    }
    let size = count as usize;
    if crate::kernel32::memory::inaccessible(initial as usize, size, false).is_some() {
        return std::ptr::null_mut();
    }
    super::ole32::memory_stream(std::slice::from_raw_parts(initial, size))
}

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#288", ptr: crate::Ptr(retail::IUnknown_CPContainerInvokeIndirect as *const ()) },
    crate::Export { name: "#407", ptr: crate::Ptr(retail::AssocMakeProgid as *const ()) },
    crate::Export { name: "#409", ptr: crate::Ptr(retail::AssocMakeApplicationByKeyW as *const ()) },
    crate::Export { name: "#410", ptr: crate::Ptr(retail::AssocMakeApplicationByKeyA as *const ()) },
    crate::Export { name: "#546", ptr: crate::Ptr(retail::IUnknown_DoContextMenuPopup as *const ()) },
    Export { name: "#11", ptr: Ptr(wine_com::SHMapHandle as *const ()) },
    Export { name: "#13", ptr: Ptr(wine_com::RegisterDefaultAcceptHeaders as *const ()) },
    Export { name: "#17", ptr: Ptr(wine_blocks::SHWriteDataBlockList as *const ()) },
    Export { name: "#18", ptr: Ptr(wine_blocks::SHReadDataBlockList as *const ()) },
    Export { name: "#19", ptr: Ptr(wine_blocks::SHFreeDataBlockList as *const ()) },
    Export { name: "#20", ptr: Ptr(wine_blocks::SHAddDataBlock as *const ()) },
    Export { name: "#21", ptr: Ptr(wine_blocks::SHRemoveDataBlock as *const ()) },
    Export { name: "#22", ptr: Ptr(wine_blocks::SHFindDataBlock as *const ()) },
    Export { name: "#30", ptr: Ptr(super::kernelbase::IsCharBlankW as *const ()) },
    Export { name: "#31", ptr: Ptr(super::kernelbase::IsCharPunctW as *const ()) },
    Export { name: "#32", ptr: Ptr(super::kernelbase::IsCharCntrlW as *const ()) },
    Export { name: "#33", ptr: Ptr(super::kernelbase::IsCharDigitW as *const ()) },
    Export { name: "#34", ptr: Ptr(super::kernelbase::IsCharXDigitW as *const ()) },
    Export { name: "#35", ptr: Ptr(wine_strings::GetStringType3ExW as *const ()) },
    // Wine 12 shlwapi.spec lists only the source, but winebuild/parser.c
    // and spec32.c emit a PE forward string without any argument wrapper.
    // The destination CharToOemW(LPCWSTR, LPSTR) receives both RCX and RDX.
    Export { name: "#42", ptr: Ptr(crate::user32::misc::CharToOemW as *const ()) },
    Export { name: "#62", ptr: Ptr(super::gdi32::EnumFontFamiliesW as *const ()) },
    Export { name: "#63", ptr: Ptr(super::gdi32::EnumFontFamiliesExW as *const ()) },
    Export { name: "#108", ptr: Ptr(crate::user32::misc::MessageBoxIndirectW as *const ()) },
    Export { name: "#111", ptr: Ptr(super::gdi32::GetCharacterPlacementW as *const ()) },
    Export { name: "#144", ptr: Ptr(super::gdi32::StartDocW as *const ()) },
    Export { name: "#149", ptr: Ptr(crate::user32::misc::WinHelpW as *const ()) },
    Export { name: "#160", ptr: Ptr(wine_strings::SHAboutInfoA as *const ()) },
    Export { name: "#161", ptr: Ptr(wine_strings::SHAboutInfoW as *const ()) },
    Export { name: "#163", ptr: Ptr(wine_com::IUnknown_QueryStatus as *const ()) },
    Export { name: "#164", ptr: Ptr(wine_com::IUnknown_Exec as *const ()) },
    Export { name: "#165", ptr: Ptr(ui::SHSetWindowBits as *const ()) },
    Export { name: "#166", ptr: Ptr(wine_com::SHIsEmptyStream as *const ()) },
    Export { name: "#167", ptr: Ptr(ui::SHSetParentHwnd as *const ()) },
    Export { name: "#171", ptr: Ptr(wine_com::SHIsSameObject as *const ()) },
    Export { name: "#173", ptr: Ptr(wine_com::IUnknown_SetOwner as *const ()) },
    Export { name: "#175", ptr: Ptr(wine_com::IUnknown_GetClassID as *const ()) },
    Export { name: "#177", ptr: Ptr(ui::SHLoadMenuPopup as *const ()) },
    Export { name: "#178", ptr: Ptr(ui::SHPropagateMessage as *const ()) },
    Export { name: "#179", ptr: Ptr(GetMenuPosFromID as *const ()) },
    Export { name: "#180", ptr: Ptr(menu::SHRemoveAllSubMenus as *const ()) },
    Export { name: "#181", ptr: Ptr(menu::SHEnableMenuItem as *const ()) },
    Export { name: "#182", ptr: Ptr(menu::SHCheckMenuItem as *const ()) },
    Export { name: "#183", ptr: Ptr(ui::SHRegisterClassA as *const ()) },
    Export { name: "#186", ptr: Ptr(wine_com::SHSimulateDrop as *const ()) },
    Export { name: "#187", ptr: Ptr(wine_com::SHLoadFromPropertyBag as *const ()) },
    Export { name: "#188", ptr: Ptr(wine_com::IUnknown_TranslateAcceleratorOCS as *const ()) },
    Export { name: "#189", ptr: Ptr(wine_com::IUnknown_OnFocusOCS as *const ()) },
    Export { name: "#190", ptr: Ptr(wine_com::IUnknown_HandleIRestrict as *const ()) },
    Export { name: "#192", ptr: Ptr(menu::SHGetMenuFromID as *const ()) },
    Export { name: "#193", ptr: Ptr(ui::SHGetCurColorRes as *const ()) },
    Export { name: "#194", ptr: Ptr(ui::SHWaitForSendMessageThread as *const ()) },
    Export { name: "#195", ptr: Ptr(super::shell32::SHIsExpandableFolder as *const ()) },
    Export { name: "#196", ptr: Ptr(assoc::SHVerbExistsNA as *const ()) },
    Export { name: "#197", ptr: Ptr(ui::SHFillRectClr as *const ()) },
    Export { name: "#198", ptr: Ptr(ui::SHSearchMapInt as *const ()) },
    Export { name: "#200", ptr: Ptr(wine_com::MayQSForward as *const ()) },
    Export { name: "#201", ptr: Ptr(wine_com::MayExecForward as *const ()) },
    Export { name: "#202", ptr: Ptr(wine_com::IsQSForward as *const ()) },
    Export { name: "#205", ptr: Ptr(system::SHGetValueGoodBootA as *const ()) },
    Export { name: "#206", ptr: Ptr(system::SHGetValueGoodBootW as *const ()) },
    Export { name: "#207", ptr: Ptr(context::IContextMenu_Invoke as *const ()) },
    Export { name: "#208", ptr: Ptr(wine_alloc::FDSA_Initialize as *const ()) },
    Export { name: "#209", ptr: Ptr(wine_alloc::FDSA_Destroy as *const ()) },
    Export { name: "#210", ptr: Ptr(wine_alloc::FDSA_InsertItem as *const ()) },
    Export { name: "#211", ptr: Ptr(wine_alloc::FDSA_DeleteItem as *const ()) },
    Export { name: "#216", ptr: Ptr(wine_strings::SHAnsiToUnicodeCP as *const ()) },
    Export { name: "#218", ptr: Ptr(wine_strings::SHUnicodeToAnsiCP as *const ()) },
    Export { name: "#220", ptr: Ptr(ui::SHSetDefaultDialogFont as *const ()) },
    Export { name: "#221", ptr: Ptr(ui::SHRemoveDefaultDialogFont as *const ()) },
    Export { name: "#222", ptr: Ptr(wine_alloc::SHGlobalCounterCreate as *const ()) },
    Export { name: "#223", ptr: Ptr(wine_alloc::SHGlobalCounterGetValue as *const ()) },
    Export { name: "#224", ptr: Ptr(wine_alloc::SHGlobalCounterIncrement as *const ()) },
    Export { name: "#226", ptr: Ptr(zones::ZoneCheckPathA as *const ()) },
    Export { name: "#227", ptr: Ptr(zones::ZoneCheckPathW as *const ()) },
    Export { name: "#228", ptr: Ptr(zones::ZoneCheckUrlA as *const ()) },
    Export { name: "#229", ptr: Ptr(zones::ZoneCheckUrlW as *const ()) },
    Export { name: "#230", ptr: Ptr(zones::ZoneCheckUrlExA as *const ()) },
    Export { name: "#231", ptr: Ptr(zones::ZoneCheckUrlExW as *const ()) },
    Export { name: "#232", ptr: Ptr(zones::ZoneCheckUrlExCacheA as *const ()) },
    Export { name: "#233", ptr: Ptr(zones::ZoneCheckUrlExCacheW as *const ()) },
    Export { name: "#234", ptr: Ptr(zones::ZoneCheckHost as *const ()) },
    Export { name: "#235", ptr: Ptr(zones::ZoneCheckHostEx as *const ()) },
    Export { name: "#236", ptr: Ptr(assoc::SHPinDllOfCLSID as *const ()) },
    Export { name: "#237", ptr: Ptr(ui::SHRegisterClassW as *const ()) },
    Export { name: "#238", ptr: Ptr(ui::SHUnregisterClassesA as *const ()) },
    Export { name: "#239", ptr: Ptr(ui::SHUnregisterClassesW as *const ()) },
    Export { name: "#240", ptr: Ptr(ui::SHDefWindowProc as *const ()) },
    Export { name: "#241", ptr: Ptr(stopwatch::StopWatchMode as *const ()) },
    Export { name: "#242", ptr: Ptr(stopwatch::StopWatchFlush as *const ()) },
    Export { name: "#243", ptr: Ptr(stopwatch::StopWatchA as *const ()) },
    Export { name: "#244", ptr: Ptr(stopwatch::StopWatchW as *const ()) },
    Export { name: "#245", ptr: Ptr(stopwatch::StopWatch_TimerHandler as *const ()) },
    Export { name: "#246", ptr: Ptr(ord102::StopWatch_CheckMsg as *const ()) },
    Export { name: "#248", ptr: Ptr(ord102::StopWatch_MarkSameFrameStart as *const ()) },
    Export { name: "#251", ptr: Ptr(ord102::StopWatch_DispatchTime as *const ()) },
    Export { name: "#253", ptr: Ptr(ord102::StopWatchExA as *const ()) },
    Export { name: "#254", ptr: Ptr(ord102::StopWatchExW as *const ()) },
    Export { name: "#255", ptr: Ptr(ord102::EventTraceHandler as *const ()) },
    Export { name: "#247", ptr: Ptr(stopwatch::StopWatch_MarkFrameStart as *const ()) },
    Export { name: "#249", ptr: Ptr(stopwatch::StopWatch_MarkJavaStop as *const ()) },
    Export { name: "#250", ptr: Ptr(wine_alloc::GetPerfTime as *const ()) },
    Export { name: "#252", ptr: Ptr(stopwatch::StopWatch_SetMsgLastLocation as *const ()) },
    Export { name: "#257", ptr: Ptr(ui::SHCreateWorkerWindowA as *const ()) },
    Export { name: "#258", ptr: Ptr(pool75::SHRegisterWaitForSingleObject as *const ()) },
    Export { name: "#259", ptr: Ptr(pool75::SHUnregisterWait as *const ()) },
    Export { name: "#260", ptr: Ptr(wine_alloc::SHQueueUserWorkItem as *const ()) },
    Export { name: "#261", ptr: Ptr(wine_alloc::SHCreateTimerQueue as *const ()) },
    Export { name: "#262", ptr: Ptr(wine_alloc::SHDeleteTimerQueue as *const ()) },
    Export { name: "#263", ptr: Ptr(wine_alloc::SHSetTimerQueueTimer as *const ()) },
    Export { name: "#264", ptr: Ptr(wine_alloc::SHChangeTimerQueueTimer as *const ()) },
    Export { name: "#265", ptr: Ptr(wine_alloc::SHCancelTimerQueueTimer as *const ()) },
    Export { name: "#266", ptr: Ptr(super::shell32::SHRestrictionLookup as *const ()) },
    Export { name: "#267", ptr: Ptr(wine_com::SHWeakQueryInterface as *const ()) },
    Export { name: "#268", ptr: Ptr(wine_com::SHWeakReleaseInterface as *const ()) },
    Export { name: "#271", ptr: Ptr(super::shell32::SHGetRestriction as *const ()) },
    Export { name: "#273", ptr: Ptr(pool75::SHTerminateThreadPool as *const ()) },
    Export { name: "#274", ptr: Ptr(hot71::RegisterGlobalHotkeyW as *const ()) },
    Export { name: "#275", ptr: Ptr(hot71::RegisterGlobalHotkeyA as *const ()) },
    Export { name: "#277", ptr: Ptr(wine_msgbox::SHDialogBox as *const ()) },
    Export { name: "#278", ptr: Ptr(ui::SHCreateWorkerWindowW as *const ()) },
    Export { name: "#279", ptr: Ptr(wine_com::SHInvokeDefaultCommand as *const ()) },
    Export { name: "#281", ptr: Ptr(wine_com::SHPackDispParamsV as *const ()) },
    Export { name: "#282", ptr: Ptr(wine_com::SHPackDispParams as *const ()) },
    Export { name: "#283", ptr: Ptr(wine_com::IConnectionPoint_InvokeWithCancel as *const ()) },
    Export { name: "#284", ptr: Ptr(wine_com::IConnectionPoint_SimpleInvoke as *const ()) },
    Export { name: "#285", ptr: Ptr(wine_com::IConnectionPoint_OnChanged as *const ()) },
    Export { name: "#286", ptr: Ptr(wine_com::IUnknown_CPContainerInvokeParam as *const ()) },
    Export { name: "#287", ptr: Ptr(wine_com::IUnknown_CPContainerOnChanged as *const ()) },
    Export { name: "#289", ptr: Ptr(super::winmm::PlaySoundW as *const ()) },
    Export { name: "#290", ptr: Ptr(hot71::SHMirrorIcon as *const ()) },
    Export { name: "#291", ptr: Ptr(wine_msgbox::SHMessageBoxCheckExA as *const ()) },
    Export { name: "#292", ptr: Ptr(wine_msgbox::SHMessageBoxCheckExW as *const ()) },
    Export { name: "#294", ptr: Ptr(system::SHGetIniStringW as *const ()) },
    Export { name: "#295", ptr: Ptr(crate::kernel32::profile::WritePrivateProfileStringW as *const ()) },
    Export { name: "#296", ptr: Ptr(links75::CreateURLFileContentsW as *const ()) },
    Export { name: "#297", ptr: Ptr(links75::CreateURLFileContentsA as *const ()) },
    Export { name: "#304", ptr: Ptr(super::gdi32::CreateMetaFileW as *const ()) },
    Export { name: "#308", ptr: Ptr(crate::kernel32::memory::IsBadStringPtrW as *const ()) },
    Export { name: "#313", ptr: Ptr(SHGetFileInfoWrapW as *const ()) },
    Export { name: "#316", ptr: Ptr(folder::IShellFolder_GetDisplayNameOf as *const ()) },
    Export { name: "#317", ptr: Ptr(folder::IShellFolder_ParseDisplayName as *const ()) },
    Export { name: "#318", ptr: Ptr(super::shell32::DragQueryFileW as *const ()) },
    Export { name: "#320", ptr: Ptr(wine_strings::RegisterMIMETypeForExtensionA as *const ()) },
    Export { name: "#321", ptr: Ptr(wine_strings::RegisterMIMETypeForExtensionW as *const ()) },
    Export { name: "#322", ptr: Ptr(wine_strings::UnregisterMIMETypeForExtensionA as *const ()) },
    Export { name: "#323", ptr: Ptr(wine_strings::UnregisterMIMETypeForExtensionW as *const ()) },
    Export { name: "#324", ptr: Ptr(wine_strings::RegisterExtensionForMIMETypeA as *const ()) },
    Export { name: "#325", ptr: Ptr(wine_strings::RegisterExtensionForMIMETypeW as *const ()) },
    Export { name: "#326", ptr: Ptr(wine_strings::UnregisterExtensionForMIMETypeA as *const ()) },
    Export { name: "#327", ptr: Ptr(wine_strings::UnregisterExtensionForMIMETypeW as *const ()) },
    Export { name: "#328", ptr: Ptr(wine_strings::GetMIMETypeSubKeyA as *const ()) },
    Export { name: "#329", ptr: Ptr(wine_strings::GetMIMETypeSubKeyW as *const ()) },
    Export { name: "#330", ptr: Ptr(wine_strings::MIME_GetExtensionA as *const ()) },
    Export { name: "#331", ptr: Ptr(wine_strings::MIME_GetExtensionW as *const ()) },
    Export { name: "#332", ptr: Ptr(crate::user32::misc::CallMsgFilterW as *const ()) },
    Export { name: "#333", ptr: Ptr(super::shell32::SHBrowseForFolderW as *const ()) },
    Export { name: "#334", ptr: Ptr(super::shell32::SHGetPathFromIDListW as *const ()) },
    Export { name: "#335", ptr: Ptr(super::shell32::ShellExecuteExW as *const ()) },
    Export { name: "#336", ptr: Ptr(super::shell32::SHFileOperationW as *const ()) },
    Export { name: "#337", ptr: Ptr(crate::user32::cursor::PrivateExtractIconExW as *const ()) },
    Export { name: "#342", ptr: Ptr(wine_alloc::SHInterlockedCompareExchange as *const ()) },
    Export { name: "#348", ptr: Ptr(description::SHGetFileDescriptionW as *const ()) },
    Export { name: "#349", ptr: Ptr(description::SHGetFileDescriptionA as *const ()) },
    Export { name: "#350", ptr: Ptr(super::version::GetFileVersionInfoSizeW as *const ()) },
    Export { name: "#351", ptr: Ptr(super::version::GetFileVersionInfoW as *const ()) },
    Export { name: "#352", ptr: Ptr(VerQueryValueWrapW as *const ()) },
    Export { name: "#355", ptr: Ptr(wine_com::IUnknown_EnableModeless as *const ()) },
    Export { name: "#356", ptr: Ptr(wine_alloc::CreateAllAccessSecurityAttributes as *const ()) },
    Export { name: "#357", ptr: Ptr(super::shell32::SHGetNewLinkInfoW as *const ()) },
    Export { name: "#358", ptr: Ptr(super::shell32::SHDefExtractIconW as *const ()) },
    Export { name: "#363", ptr: Ptr(wine_com::SHInvokeCommand as *const ()) },
    Export { name: "#364", ptr: Ptr(wine_strings::DoesStringRoundTripA as *const ()) },
    Export { name: "#365", ptr: Ptr(wine_strings::DoesStringRoundTripW as *const ()) },
    Export { name: "#370", ptr: Ptr(super::shell32::ExtractIconW as *const ()) },
    Export { name: "#371", ptr: Ptr(crate::user32::dde::DdeInitializeW as *const ()) },
    Export { name: "#372", ptr: Ptr(crate::user32::dde::DdeCreateStringHandleW as *const ()) },
    Export { name: "#373", ptr: Ptr(crate::user32::dde::DdeQueryStringW as *const ()) },
    Export { name: "#374", ptr: Ptr(links75::SHCheckDiskForMediaA as *const ()) },
    Export { name: "#375", ptr: Ptr(links75::SHCheckDiskForMediaW as *const ()) },
    Export { name: "#379", ptr: Ptr(super::shell32::Shell_GetCachedImageIndexW as *const ()) },
    Export { name: "#380", ptr: Ptr(super::shell32::Shell_GetCachedImageIndexA as *const ()) },
    Export { name: "#381", ptr: Ptr(assoc::verbs::AssocCopyVerbs as *const ()) },
    Export { name: "#382", ptr: Ptr(ui::ZoneComputePaneSize as *const ()) },
    Export { name: "#383", ptr: Ptr(ord285::ZoneConfigureW as *const ()) },
    Export { name: "#384", ptr: Ptr(wine_msgbox::SHRestrictedMessageBox as *const ()) },
    Export { name: "#385", ptr: Ptr(hot71::SHLoadRawAccelerators as *const ()) },
    Export { name: "#386", ptr: Ptr(hot71::SHQueryRawAccelerator as *const ()) },
    Export { name: "#387", ptr: Ptr(hot71::SHQueryRawAcceleratorMsg as *const ()) },
    Export { name: "#389", ptr: Ptr(super::comdlg32::GetSaveFileNameW as *const ()) },
    Export { name: "#390", ptr: Ptr(super::mpr::WNetRestoreConnectionW as *const ()) },
    Export { name: "#391", ptr: Ptr(super::mpr::WNetGetLastErrorW as *const ()) },
    Export { name: "#394", ptr: Ptr(super::shell32::SHChangeNotify as *const ()) },
    Export { name: "#395", ptr: Ptr(shell_raw::MLWinHelpA as *const ()) },
    Export { name: "#396", ptr: Ptr(ord102::MLHtmlHelpA as *const ()) },
    Export { name: "#398", ptr: Ptr(ord102::MLHtmlHelpW as *const ()) },
    Export { name: "#397", ptr: Ptr(shell_raw::MLWinHelpW as *const ()) },
    Export { name: "#401", ptr: Ptr(super::comdlg32::PageSetupDlgW as *const ()) },
    Export { name: "#402", ptr: Ptr(super::comdlg32::PrintDlgW as *const ()) },
    Export { name: "#403", ptr: Ptr(super::comdlg32::GetOpenFileNameW as *const ()) },
    Export { name: "#404", ptr: Ptr(wine_com::IShellFolder_EnumObjects as *const ()) },
    Export { name: "#405", ptr: Ptr(wine_strings::MLBuildResURLA as *const ()) },
    Export { name: "#406", ptr: Ptr(wine_strings::MLBuildResURLW as *const ()) },
    Export { name: "#408", ptr: Ptr(assoc::verbs::AssocMakeShell as *const ()) },
    Export { name: "#413", ptr: Ptr(wine_strings::SHGetMachineInfo as *const ()) },
    Export { name: "#416", ptr: Ptr(ui::SHWinHelpOnDemandW as *const ()) },
    Export { name: "#417", ptr: Ptr(ui::SHWinHelpOnDemandA as *const ()) },
    Export { name: "#411", ptr: Ptr(links75::AssocMakeFileExtsToApplicationW as *const ()) },
    Export { name: "#414", ptr: Ptr(ord102::SHHtmlHelpOnDemandW as *const ()) },
    Export { name: "#415", ptr: Ptr(ord102::SHHtmlHelpOnDemandA as *const ()) },
    Export { name: "#488", ptr: Ptr(ord102::SHConvertGraphicsFile as *const ()) },
    Export { name: "#412", ptr: Ptr(links75::AssocMakeFileExtsToApplicationA as *const ()) },
    Export { name: "#419", ptr: Ptr(ui::SHFlushSFCacheWrap as *const ()) },
    Export { name: "#421", ptr: Ptr(links75::SHLoadPersistedDataObject as *const ()) },
    Export { name: "#422", ptr: Ptr(wine_alloc::SHGlobalCounterCreateNamedA as *const ()) },
    Export { name: "#423", ptr: Ptr(wine_alloc::SHGlobalCounterCreateNamedW as *const ()) },
    Export { name: "#424", ptr: Ptr(wine_alloc::SHGlobalCounterDecrement as *const ()) },
    Export { name: "#427", ptr: Ptr(crate::user32::misc::TrackPopupMenu as *const ()) },
    Export { name: "#428", ptr: Ptr(crate::user32::misc::TrackPopupMenuEx as *const ()) },
    Export { name: "#429", ptr: Ptr(system::MLIsMLHInstance as *const ()) },
    Export { name: "#430", ptr: Ptr(system::MLSetMLHInstance as *const ()) },
    Export { name: "#431", ptr: Ptr(system::MLClearMLHInstance as *const ()) },
    Export { name: "#438", ptr: Ptr(legacy::SHLoadRegUIStringA as *const ()) },
    Export { name: "#439", ptr: Ptr(wine_strings::SHLoadRegUIStringW as *const ()) },
    Export { name: "#440", ptr: Ptr(wine_strings::SHGetWebFolderFilePathA as *const ()) },
    Export { name: "#441", ptr: Ptr(wine_strings::SHGetWebFolderFilePathW as *const ()) },
    Export { name: "#447", ptr: Ptr(legacy::FixSlashesAndColonA as *const ()) },
    Export { name: "#448", ptr: Ptr(wine_strings::FixSlashesAndColonW as *const ()) },
    Export { name: "#449", ptr: Ptr(legacy::NextPathA as *const ()) },
    Export { name: "#450", ptr: Ptr(legacy::NextPathW as *const ()) },
    Export { name: "#451", ptr: Ptr(legacy::CharUpperNoDBCSA as *const ()) },
    Export { name: "#452", ptr: Ptr(legacy::CharUpperNoDBCSW as *const ()) },
    Export { name: "#453", ptr: Ptr(legacy::CharLowerNoDBCSA as *const ()) },
    Export { name: "#454", ptr: Ptr(legacy::CharLowerNoDBCSW as *const ()) },
    Export { name: "#461", ptr: Ptr(assoc::compat::SHGetAppCompatFlags as *const ()) },
    Export { name: "#465", ptr: Ptr(legacy::PathUnExpandEnvStringsForUserA as *const ()) },
    Export { name: "#466", ptr: Ptr(legacy::PathUnExpandEnvStringsForUserW as *const ()) },
    Export { name: "#468", ptr: Ptr(client::RunIndirectRegCommand as *const ()) },
    Export { name: "#469", ptr: Ptr(client::RunRegCommand as *const ()) },
    Export { name: "#470", ptr: Ptr(links75::IUnknown_ProfferServiceOld as *const ()) },
    Export { name: "#471", ptr: Ptr(wine_reg_bag::SHCreatePropertyBagOnRegKey as *const ()) },
    Export { name: "#472", ptr: Ptr(property::SHCreatePropertyBagOnProfileSection as *const ()) },
    Export { name: "#473", ptr: Ptr(property::SHGetIniStringUTF7W as *const ()) },
    Export { name: "#474", ptr: Ptr(property::SHSetIniStringUTF7W as *const ()) },
    Export { name: "#475", ptr: Ptr(descriptor::GetShellSecurityDescriptor as *const ()) },
    Export { name: "#476", ptr: Ptr(wine_com::SHGetObjectCompatFlags as *const ()) },
    Export { name: "#477", ptr: Ptr(property::SHCreatePropertyBagOnMemory as *const ()) },
    Export { name: "#478", ptr: Ptr(wine_com::IUnknown_TranslateAcceleratorIO as *const ()) },
    Export { name: "#479", ptr: Ptr(wine_com::IUnknown_UIActivateIO as *const ()) },
    Export { name: "#481", ptr: Ptr(wine_com::IUnknown_HasFocusIO as *const ()) },
    Export { name: "#482", ptr: Ptr(ord102::SHMessageBoxHelpA as *const ()) },
    Export { name: "#483", ptr: Ptr(ord102::SHMessageBoxHelpW as *const ()) },
    Export { name: "#484", ptr: Ptr(wine_com::IUnknown_QueryServiceExec as *const ()) },
    Export { name: "#485", ptr: Ptr(legacy::MapWin32ErrorToSTG as *const ()) },
    Export { name: "#486", ptr: Ptr(super::shcore::ModeToCreateFileFlags as *const ()) },
    Export { name: "#491", ptr: Ptr(wine_shell_key::SHGetShellKey as *const ()) },
    Export { name: "#492", ptr: Ptr(description::PrettifyFileDescriptionW as *const ()) },
    Export { name: "#493", ptr: Ptr(property::SHPropertyBag_ReadType as *const ()) },
    Export { name: "#494", ptr: Ptr(property::SHPropertyBag_ReadStr as *const ()) },
    Export { name: "#495", ptr: Ptr(property::SHPropertyBag_WriteStr as *const ()) },
    Export { name: "#496", ptr: Ptr(wine_com::SHPropertyBag_ReadLONG as *const ()) },
    Export { name: "#497", ptr: Ptr(property::SHPropertyBag_WriteLONG as *const ()) },
    Export { name: "#498", ptr: Ptr(property::SHPropertyBag_ReadBOOLOld as *const ()) },
    Export { name: "#499", ptr: Ptr(property::SHPropertyBag_WriteBOOL as *const ()) },
    Export { name: "#505", ptr: Ptr(property::SHPropertyBag_ReadGUID as *const ()) },
    Export { name: "#506", ptr: Ptr(property::SHPropertyBag_WriteGUID as *const ()) },
    Export { name: "#507", ptr: Ptr(property::SHPropertyBag_ReadDWORD as *const ()) },
    Export { name: "#508", ptr: Ptr(property::SHPropertyBag_WriteDWORD as *const ()) },
    Export { name: "#509", ptr: Ptr(wine_com::IUnknown_OnFocusChangeIS as *const ()) },
    Export { name: "#510", ptr: Ptr(wine_com::SHLockSharedEx as *const ()) },
    Export { name: "#511", ptr: Ptr(legacy::PathFileExistsDefExtAndAttributesW as *const ()) },
    Export { name: "#514", ptr: Ptr(wine_com::IUnknown_ProfferService as *const ()) },
    Export { name: "#516", ptr: Ptr(wine_shell_key::SKGetValueW as *const ()) },
    Export { name: "#517", ptr: Ptr(wine_shell_key::SKSetValueW as *const ()) },
    Export { name: "#518", ptr: Ptr(wine_shell_key::SKDeleteValueW as *const ()) },
    Export { name: "#519", ptr: Ptr(wine_shell_key::SKAllocValueW as *const ()) },
    Export { name: "#520", ptr: Ptr(property::SHPropertyBag_ReadBSTR as *const ()) },
    Export { name: "#521", ptr: Ptr(property::SHPropertyBag_ReadPOINTL as *const ()) },
    Export { name: "#522", ptr: Ptr(property::SHPropertyBag_WritePOINTL as *const ()) },
    Export { name: "#523", ptr: Ptr(property::SHPropertyBag_ReadRECTL as *const ()) },
    Export { name: "#524", ptr: Ptr(property::SHPropertyBag_WriteRECTL as *const ()) },
    Export { name: "#525", ptr: Ptr(property::SHPropertyBag_ReadPOINTS as *const ()) },
    Export { name: "#526", ptr: Ptr(property::SHPropertyBag_WritePOINTS as *const ()) },
    Export { name: "#527", ptr: Ptr(property::SHPropertyBag_ReadSHORT as *const ()) },
    Export { name: "#528", ptr: Ptr(property::SHPropertyBag_WriteSHORT as *const ()) },
    Export { name: "#529", ptr: Ptr(wine_com::SHPropertyBag_ReadLONG as *const ()) },
    Export { name: "#530", ptr: Ptr(property::SHPropertyBag_WriteLONG as *const ()) },
    Export { name: "#531", ptr: Ptr(property::SHPropertyBag_ReadStream as *const ()) },
    Export { name: "#532", ptr: Ptr(property::SHPropertyBag_WriteStream as *const ()) },
    Export { name: "#533", ptr: Ptr(property::SHGetPerScreenResName as *const ()) },
    Export { name: "#534", ptr: Ptr(property::SHPropertyBag_ReadBOOL as *const ()) },
    Export { name: "#535", ptr: Ptr(property::SHPropertyBag_Delete as *const ()) },
    Export { name: "#536", ptr: Ptr(property::IUnknown_QueryServicePropertyBag as *const ()) },
    Export { name: "#537", ptr: Ptr(legacy::SHBoolSystemParametersInfo as *const ()) },
    Export { name: "#538", ptr: Ptr(wine_com::IUnknown_QueryServiceForWebBrowserApp as *const ()) },
    Export { name: "#539", ptr: Ptr(property::IUnknown_ShowBrowserBar as *const ()) },
    Export { name: "#540", ptr: Ptr(context::SHInvokeCommandOnContextMenu as *const ()) },
    Export { name: "#541", ptr: Ptr(context::SHInvokeCommandsOnContextMenu as *const ()) },
    Export { name: "#542", ptr: Ptr(wine_strings::GetUIVersion as *const ()) },
    Export { name: "#543", ptr: Ptr(super::gdi32::CreateColorSpaceW as *const ()) },
    Export { name: "#544", ptr: Ptr(assoc::source::QuerySourceCreateFromKey as *const ()) },
    Export { name: "#545", ptr: Ptr(context::SHForwardContextMenuMsg as *const ()) },
    Export { name: "#548", ptr: Ptr(wine_palette::SHAreIconsEqual as *const ()) },
    Export { name: "#549", ptr: Ptr(super::ole32::CoCreateInstance as *const ()) },
    Export { name: "#550", ptr: Ptr(links75::GetTemplateInfoFromHandle as *const ()) },
    Export { name: "#551", ptr: Ptr(folder::IShellFolder_CompareIDs as *const ()) },
    Export { name: "IsInternetESCEnabled", ptr: Ptr(super::urlmon::IsInternetESCEnabledLocal as *const ()) },
    Export { name: "MLFreeLibrary", ptr: Ptr(system::MLFreeLibrary as *const ()) },
    Export { name: "_SHGetInstanceExplorer", ptr: Ptr(super::shcore::GetProcessReference as *const ()) },
    // Direct Wine 12.0-rc2 shlwapi.spec forwards to the corresponding native exports.
    Export { name: "IsCharAlphaWrapW", ptr: Ptr(crate::user32::misc::IsCharAlphaW as *const ()) },
    Export { name: "IsCharUpperWrapW", ptr: Ptr(crate::user32::misc::IsCharUpperW as *const ()) },
    Export { name: "IsCharLowerWrapW", ptr: Ptr(crate::user32::misc::IsCharLowerW as *const ()) },
    Export { name: "IsCharAlphaNumericWrapW", ptr: Ptr(crate::user32::misc::IsCharAlphaNumericW as *const ()) },
    Export { name: "AppendMenuWrapW", ptr: Ptr(crate::user32::misc::AppendMenuW as *const ()) },
    Export { name: "CallWindowProcWrapW", ptr: Ptr(crate::user32::message::CallWindowProcW as *const ()) },
    Export { name: "CharLowerWrapW", ptr: Ptr(crate::user32::misc::CharLowerW as *const ()) },
    Export { name: "CharLowerBuffWrapW", ptr: Ptr(crate::user32::misc::CharLowerBuffW as *const ()) },
    Export { name: "CharNextWrapW", ptr: Ptr(crate::user32::misc::CharNextW as *const ()) },
    Export { name: "CharPrevWrapW", ptr: Ptr(crate::user32::misc::CharPrevW as *const ()) },
    Export { name: "CharUpperWrapW", ptr: Ptr(crate::user32::misc::CharUpperW as *const ()) },
    Export { name: "CharUpperBuffWrapW", ptr: Ptr(crate::user32::misc::CharUpperBuffW as *const ()) },
    Export { name: "CompareStringWrapW", ptr: Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    Export { name: "CopyAcceleratorTableWrapW", ptr: Ptr(crate::user32::misc::CopyAcceleratorTableW as *const ()) },
    Export { name: "CreateAcceleratorTableWrapW", ptr: Ptr(crate::user32::misc::CreateAcceleratorTableW as *const ()) },
    Export { name: "CreateDCWrapW", ptr: Ptr(crate::misc::gdi32::CreateDCW as *const ()) },
    Export { name: "CreateDialogParamWrapW", ptr: Ptr(crate::user32::dialog::CreateDialogParamW as *const ()) },
    Export { name: "CreateDirectoryWrapW", ptr: Ptr(crate::kernel32::file::CreateDirectoryW as *const ()) },
    Export { name: "CreateEventWrapW", ptr: Ptr(crate::kernel32::threads::CreateEventW as *const ()) },
    Export { name: "CreateFileWrapW", ptr: Ptr(crate::kernel32::file::CreateFileW as *const ()) },
    Export { name: "CreateFontIndirectWrapW", ptr: Ptr(crate::misc::gdi32::CreateFontIndirectW as *const ()) },
    Export { name: "CreateICWrapW", ptr: Ptr(crate::misc::gdi32::CreateICW as *const ()) },
    Export { name: "CreateWindowExWrapW", ptr: Ptr(crate::user32::window::CreateWindowExW as *const ()) },
    Export { name: "DefWindowProcWrapW", ptr: Ptr(crate::user32::defproc::DefWindowProcW as *const ()) },
    Export { name: "DeleteFileWrapW", ptr: Ptr(crate::kernel32::file::DeleteFileW as *const ()) },
    Export { name: "DialogBoxIndirectParamWrapW", ptr: Ptr(crate::user32::dialog::DialogBoxIndirectParamW as *const ()) },
    Export { name: "DialogBoxParamWrapW", ptr: Ptr(crate::user32::dialog::DialogBoxParamW as *const ()) },
    Export { name: "DispatchMessageWrapW", ptr: Ptr(crate::user32::message::DispatchMessageW as *const ()) },
    Export { name: "DrawTextWrapW", ptr: Ptr(crate::user32::misc::DrawTextW as *const ()) },
    Export { name: "FindFirstFileWrapW", ptr: Ptr(crate::kernel32::file::FindFirstFileW as *const ()) },
    Export { name: "FindResourceWrapW", ptr: Ptr(crate::kernel32::module::FindResourceW as *const ()) },
    Export { name: "FindWindowWrapW", ptr: Ptr(crate::user32::window::FindWindowW as *const ()) },
    Export { name: "FormatMessageWrapW", ptr: Ptr(crate::kernel32::process::FormatMessageW as *const ()) },
    Export { name: "GetClassInfoWrapW", ptr: Ptr(crate::user32::class::GetClassInfoW as *const ()) },
    Export { name: "GetClassLongWrapW", ptr: Ptr(crate::user32::window::GetClassLongW as *const ()) },
    Export { name: "GetClassNameWrapW", ptr: Ptr(crate::user32::window::GetClassNameW as *const ()) },
    Export { name: "GetClipboardFormatNameWrapW", ptr: Ptr(crate::user32::misc::GetClipboardFormatNameW as *const ()) },
    Export { name: "GetCurrentDirectoryWrapW", ptr: Ptr(crate::kernel32::file::GetCurrentDirectoryW as *const ()) },
    Export { name: "GetDlgItemTextWrapW", ptr: Ptr(crate::user32::dialog::GetDlgItemTextW as *const ()) },
    Export { name: "GetFileAttributesWrapW", ptr: Ptr(crate::kernel32::file::GetFileAttributesW as *const ()) },
    Export { name: "GetFullPathNameWrapW", ptr: Ptr(crate::kernel32::file::GetFullPathNameW as *const ()) },
    Export { name: "GetLocaleInfoWrapW", ptr: Ptr(crate::kernel32::string::GetLocaleInfoW as *const ()) },
    Export { name: "EnumResourceNamesWrapW", ptr: Ptr(crate::kernel32::module::EnumResourceNamesW as *const ()) },
    Export { name: "GetMenuStringWrapW", ptr: Ptr(crate::user32::misc::GetMenuStringW as *const ()) },
    Export { name: "GetMessageWrapW", ptr: Ptr(crate::user32::message::GetMessageW as *const ()) },
    Export { name: "GetModuleFileNameWrapW", ptr: Ptr(crate::kernel32::module::GetModuleFileNameW as *const ()) },
    Export { name: "GetSystemDirectoryWrapW", ptr: Ptr(crate::kernel32::sysinfo::GetSystemDirectoryW as *const ()) },
    Export { name: "SearchPathWrapW", ptr: Ptr(crate::kernel32::file::SearchPathW as *const ()) },
    Export { name: "GetModuleHandleWrapW", ptr: Ptr(crate::kernel32::module::GetModuleHandleW as *const ()) },
    Export { name: "GetObjectWrapW", ptr: Ptr(crate::misc::gdi32::GetObjectW as *const ()) },
    Export { name: "GetPrivateProfileIntWrapW", ptr: Ptr(crate::kernel32::profile::GetPrivateProfileIntW as *const ()) },
    Export { name: "GetProfileStringWrapW", ptr: Ptr(crate::kernel32::profile::GetProfileStringW as *const ()) },
    Export { name: "GetPropWrapW", ptr: Ptr(crate::user32::window::GetPropW as *const ()) },
    Export { name: "GetStringTypeExWrapW", ptr: Ptr(crate::kernel32::string::GetStringTypeExW as *const ()) },
    Export { name: "GetTempFileNameWrapW", ptr: Ptr(crate::kernel32::file::GetTempFileNameW as *const ()) },
    Export { name: "GetTempPathWrapW", ptr: Ptr(crate::kernel32::file::GetTempPathW as *const ()) },
    Export { name: "GetTextExtentPoint32WrapW", ptr: Ptr(crate::misc::gdi32::GetTextExtentPoint32W as *const ()) },
    Export { name: "GetTextFaceWrapW", ptr: Ptr(crate::misc::gdi32::GetTextFaceW as *const ()) },
    Export { name: "GetTextMetricsWrapW", ptr: Ptr(crate::misc::gdi32::GetTextMetricsW as *const ()) },
    Export { name: "GetWindowLongWrapW", ptr: Ptr(crate::user32::window::GetWindowLongW as *const ()) },
    Export { name: "GetWindowTextWrapW", ptr: Ptr(crate::user32::window::GetWindowTextW as *const ()) },
    Export { name: "GetWindowTextLengthWrapW", ptr: Ptr(crate::user32::window::GetWindowTextLengthW as *const ()) },
    Export { name: "GetWindowsDirectoryWrapW", ptr: Ptr(crate::kernel32::sysinfo::GetWindowsDirectoryW as *const ()) },
    Export { name: "InsertMenuWrapW", ptr: Ptr(crate::user32::misc::InsertMenuW as *const ()) },
    Export { name: "IsDialogMessageWrapW", ptr: Ptr(crate::user32::dialog::IsDialogMessageW as *const ()) },
    Export { name: "LoadAcceleratorsWrapW", ptr: Ptr(crate::user32::misc::LoadAcceleratorsW as *const ()) },
    Export { name: "LoadBitmapWrapW", ptr: Ptr(crate::user32::cursor::LoadBitmapW as *const ()) },
    Export { name: "LoadCursorWrapW", ptr: Ptr(crate::user32::cursor::LoadCursorW as *const ()) },
    Export { name: "LoadIconWrapW", ptr: Ptr(crate::user32::cursor::LoadIconW as *const ()) },
    Export { name: "LoadImageWrapW", ptr: Ptr(crate::user32::cursor::LoadImageW as *const ()) },
    Export { name: "LoadLibraryExWrapW", ptr: Ptr(crate::kernel32::module::LoadLibraryExW as *const ()) },
    Export { name: "LoadMenuWrapW", ptr: Ptr(crate::user32::misc::LoadMenuW as *const ()) },
    Export { name: "LoadStringWrapW", ptr: Ptr(crate::user32::misc::LoadStringW as *const ()) },
    Export { name: "ModifyMenuWrapW", ptr: Ptr(crate::user32::misc::ModifyMenuW as *const ()) },
    Export { name: "GetCharWidth32WrapW", ptr: Ptr(crate::misc::gdi32::GetCharWidth32W as *const ()) },
    Export { name: "CopyFileWrapW", ptr: Ptr(crate::kernel32::file::CopyFileW as *const ()) },
    Export { name: "MoveFileWrapW", ptr: Ptr(crate::kernel32::file::MoveFileW as *const ()) },
    Export { name: "OemToCharWrapW", ptr: Ptr(crate::user32::misc::OemToCharW as *const ()) },
    Export { name: "OutputDebugStringWrapW", ptr: Ptr(crate::kernel32::process::OutputDebugStringW as *const ()) },
    Export { name: "PeekMessageWrapW", ptr: Ptr(crate::user32::message::PeekMessageW as *const ()) },
    Export { name: "PostMessageWrapW", ptr: Ptr(crate::user32::message::PostMessageW as *const ()) },
    Export { name: "PostThreadMessageWrapW", ptr: Ptr(crate::user32::message::PostThreadMessageW as *const ()) },
    Export { name: "RegCreateKeyWrapW", ptr: Ptr(crate::advapi32::RegCreateKeyW as *const ()) },
    Export { name: "RegCreateKeyExWrapW", ptr: Ptr(crate::advapi32::RegCreateKeyExW as *const ()) },
    Export { name: "RegDeleteKeyWrapW", ptr: Ptr(crate::advapi32::RegDeleteKeyW as *const ()) },
    Export { name: "RegEnumKeyWrapW", ptr: Ptr(crate::advapi32::RegEnumKeyW as *const ()) },
    Export { name: "RegEnumKeyExWrapW", ptr: Ptr(crate::advapi32::RegEnumKeyExW as *const ()) },
    Export { name: "RegOpenKeyWrapW", ptr: Ptr(crate::advapi32::RegOpenKeyW as *const ()) },
    Export { name: "RegOpenKeyExWrapW", ptr: Ptr(crate::advapi32::RegOpenKeyExW as *const ()) },
    Export { name: "RegQueryInfoKeyWrapW", ptr: Ptr(crate::advapi32::RegQueryInfoKeyW as *const ()) },
    Export { name: "RegQueryValueWrapW", ptr: Ptr(crate::advapi32::RegQueryValueW as *const ()) },
    Export { name: "RegQueryValueExWrapW", ptr: Ptr(crate::advapi32::RegQueryValueExW as *const ()) },
    Export { name: "RegSetValueWrapW", ptr: Ptr(crate::advapi32::RegSetValueW as *const ()) },
    Export { name: "RegSetValueExWrapW", ptr: Ptr(crate::advapi32::RegSetValueExW as *const ()) },
    Export { name: "RegisterClassWrapW", ptr: Ptr(crate::user32::class::RegisterClassW as *const ()) },
    Export { name: "RegisterClipboardFormatWrapW", ptr: Ptr(crate::user32::misc::RegisterClipboardFormatW as *const ()) },
    Export { name: "RegisterWindowMessageWrapW", ptr: Ptr(crate::user32::misc::RegisterWindowMessageW as *const ()) },
    Export { name: "RemovePropWrapW", ptr: Ptr(crate::user32::window::RemovePropW as *const ()) },
    Export { name: "SendDlgItemMessageWrapW", ptr: Ptr(crate::user32::dialog::SendDlgItemMessageW as *const ()) },
    Export { name: "SendMessageWrapW", ptr: Ptr(crate::user32::message::SendMessageW as *const ()) },
    Export { name: "SetCurrentDirectoryWrapW", ptr: Ptr(crate::kernel32::file::SetCurrentDirectoryW as *const ()) },
    Export { name: "SetDlgItemTextWrapW", ptr: Ptr(crate::user32::dialog::SetDlgItemTextW as *const ()) },
    Export { name: "SetMenuItemInfoWrapW", ptr: Ptr(crate::user32::misc::SetMenuItemInfoW as *const ()) },
    Export { name: "SetPropWrapW", ptr: Ptr(crate::user32::window::SetPropW as *const ()) },
    Export { name: "SetWindowLongWrapW", ptr: Ptr(crate::user32::window::SetWindowLongW as *const ()) },
    Export { name: "SetWindowsHookExWrapW", ptr: Ptr(crate::user32::misc::SetWindowsHookExW as *const ()) },
    Export { name: "SetWindowTextWrapW", ptr: Ptr(crate::user32::window::SetWindowTextW as *const ()) },
    Export { name: "SystemParametersInfoWrapW", ptr: Ptr(crate::user32::misc::SystemParametersInfoW as *const ()) },
    Export { name: "TranslateAcceleratorWrapW", ptr: Ptr(crate::user32::misc::TranslateAcceleratorW as *const ()) },
    Export { name: "UnregisterClassWrapW", ptr: Ptr(crate::user32::class::UnregisterClassW as *const ()) },
    Export { name: "VkKeyScanWrapW", ptr: Ptr(crate::user32::input::VkKeyScanW as *const ()) },
    Export { name: "wvsprintfWrapW", ptr: Ptr(crate::user32::misc::wvsprintfW as *const ()) },
    Export { name: "CompareStringAltW", ptr: Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    Export { name: "WritePrivateProfileStringWrapW", ptr: Ptr(crate::kernel32::profile::WritePrivateProfileStringW as *const ()) },
    Export { name: "ExtTextOutWrapW", ptr: Ptr(crate::misc::gdi32::ExtTextOutW as *const ()) },
    Export { name: "CreateFontWrapW", ptr: Ptr(crate::misc::gdi32::CreateFontW as *const ()) },
    Export { name: "DrawTextExWrapW", ptr: Ptr(crate::user32::misc::DrawTextExW as *const ()) },
    Export { name: "GetMenuItemInfoWrapW", ptr: Ptr(crate::user32::misc::GetMenuItemInfoW as *const ()) },
    Export { name: "InsertMenuItemWrapW", ptr: Ptr(crate::user32::misc::InsertMenuItemW as *const ()) },
    Export { name: "CreateMutexWrapW", ptr: Ptr(crate::kernel32::threads::CreateMutexW as *const ()) },
    Export { name: "ExpandEnvironmentStringsWrapW", ptr: Ptr(crate::kernel32::process::ExpandEnvironmentStringsW as *const ()) },
    Export { name: "CreateSemaphoreWrapW", ptr: Ptr(crate::kernel32::threads::CreateSemaphoreW as *const ()) },
    Export { name: "LoadLibraryWrapW", ptr: Ptr(crate::kernel32::module::LoadLibraryW as *const ()) },
    Export { name: "GetTimeFormatWrapW", ptr: Ptr(crate::kernel32::string::GetTimeFormatW as *const ()) },
    Export { name: "GetDateFormatWrapW", ptr: Ptr(crate::kernel32::string::GetDateFormatW as *const ()) },
    Export { name: "GetPrivateProfileStringWrapW", ptr: Ptr(crate::kernel32::profile::GetPrivateProfileStringW as *const ()) },
    Export { name: "RegisterClassExWrapW", ptr: Ptr(crate::user32::class::RegisterClassExW as *const ()) },
    Export { name: "GetClassInfoExWrapW", ptr: Ptr(crate::user32::class::GetClassInfoExW as *const ()) },
    Export { name: "FindWindowExWrapW", ptr: Ptr(crate::user32::window::FindWindowExW as *const ()) },
    Export { name: "SetFileAttributesWrapW", ptr: Ptr(crate::kernel32::file::SetFileAttributesW as *const ()) },
    Export { name: "GetNumberFormatWrapW", ptr: Ptr(crate::kernel32::string::GetNumberFormatW as *const ()) },
    Export { name: "MessageBoxWrapW", ptr: Ptr(crate::user32::misc::MessageBoxW as *const ()) },
    Export { name: "FindNextFileWrapW", ptr: Ptr(crate::kernel32::file::FindNextFileW as *const ()) },
    Export { name: "RegDeleteValueWrapW", ptr: Ptr(crate::advapi32::RegDeleteValueW as *const ()) },
    Export { name: "OpenEventWrapW", ptr: Ptr(crate::kernel32::threads::OpenEventW as *const ()) },
    Export { name: "RemoveDirectoryWrapW", ptr: Ptr(crate::kernel32::file::RemoveDirectoryW as *const ()) },
    Export { name: "GetShortPathNameWrapW", ptr: Ptr(crate::kernel32::file::GetShortPathNameW as *const ()) },
    Export { name: "GetUserNameWrapW", ptr: Ptr(crate::advapi32::GetUserNameW as *const ()) },
    Export { name: "RegEnumValueWrapW", ptr: Ptr(crate::advapi32::RegEnumValueW as *const ()) },
    Export { name: "WritePrivateProfileStructWrapW", ptr: Ptr(crate::kernel32::profile::WritePrivateProfileStructW as *const ()) },
    Export { name: "GetPrivateProfileStructWrapW", ptr: Ptr(crate::kernel32::profile::GetPrivateProfileStructW as *const ()) },
    Export { name: "CreateProcessWrapW", ptr: Ptr(crate::kernel32::process::CreateProcessW as *const ()) },
    Export { name: "MLGetUILanguage", ptr: Ptr(crate::kernel32::string::GetUserDefaultUILanguage as *const ()) },
    Export { name: "EndDialogWrap", ptr: Ptr(crate::user32::dialog::EndDialog as *const ()) },
    Export { name: "CreateDialogIndirectParamWrapW", ptr: Ptr(crate::user32::dialog::CreateDialogIndirectParamW as *const ()) },
    Export { name: "DeleteMenuWrap", ptr: Ptr(crate::user32::misc::DeleteMenu as *const ()) },
    Export { name: "DestroyMenuWrap", ptr: Ptr(crate::user32::misc::DestroyMenu as *const ()) },
    Export { name: "SendMessageTimeoutWrapW", ptr: Ptr(crate::user32::message::SendMessageTimeoutW as *const ()) },
    Export { name: "GetEnvironmentVariableWrapW", ptr: Ptr(crate::kernel32::process::GetEnvironmentVariableW as *const ()) },
    Export { name: "SHGetSystemWindowsDirectoryA", ptr: Ptr(crate::kernel32::sysinfo::GetSystemWindowsDirectoryA as *const ()) },
    Export { name: "SHGetSystemWindowsDirectoryW", ptr: Ptr(crate::kernel32::sysinfo::GetSystemWindowsDirectoryW as *const ()) },
    Export { name: "GetLongPathNameWrapA", ptr: Ptr(crate::kernel32::file::GetLongPathNameA as *const ()) },
    Export { name: "GetLongPathNameWrapW", ptr: Ptr(crate::kernel32::file::GetLongPathNameW as *const ()) },
    Export { name: "SHExpandEnvironmentStringsA", ptr: Ptr(crate::kernel32::process::ExpandEnvironmentStringsA as *const ()) },
    Export { name: "SHExpandEnvironmentStringsW", ptr: Ptr(crate::kernel32::process::ExpandEnvironmentStringsW as *const ()) },
    Export { name: "SHExpandEnvironmentStringsForUserA", ptr: Ptr(crate::misc::userenv::ExpandEnvironmentStringsForUserA as *const ()) },
    Export { name: "SHExpandEnvironmentStringsForUserW", ptr: Ptr(crate::misc::userenv::ExpandEnvironmentStringsForUserW as *const ()) },
    Export { name: "UrlCrackW", ptr: Ptr(crate::misc::wininet::InternetCrackUrlW as *const ()) },
    Export { name: "GlobalAddAtomWrapW", ptr: Ptr(crate::kernel32::process::GlobalAddAtomW as *const ()) },
    Export { name: "GlobalFindAtomWrapW", ptr: Ptr(crate::kernel32::process::GlobalFindAtomW as *const ()) },
    Export { name: "IsOS", ptr: Ptr(super::shcore::IsOS as *const ()) },
    Export { name: "SHCopyKeyA", ptr: Ptr(super::shcore::SHCopyKeyA as *const ()) },
    Export { name: "SHCopyKeyW", ptr: Ptr(super::shcore::SHCopyKeyW as *const ()) },
    Export { name: "SHDeleteEmptyKeyA", ptr: Ptr(super::shcore::SHDeleteEmptyKeyA as *const ()) },
    Export { name: "SHDeleteEmptyKeyW", ptr: Ptr(super::shcore::SHDeleteEmptyKeyW as *const ()) },
    Export { name: "SHDeleteKeyA", ptr: Ptr(super::shcore::SHDeleteKeyA as *const ()) },
    Export { name: "SHDeleteKeyW", ptr: Ptr(super::shcore::SHDeleteKeyW as *const ()) },
    Export { name: "SHDeleteValueA", ptr: Ptr(super::shcore::SHDeleteValueA as *const ()) },
    Export { name: "SHDeleteValueW", ptr: Ptr(super::shcore::SHDeleteValueW as *const ()) },
    Export { name: "SHEnumKeyExA", ptr: Ptr(super::shcore::SHEnumKeyExA as *const ()) },
    Export { name: "SHEnumKeyExW", ptr: Ptr(super::shcore::SHEnumKeyExW as *const ()) },
    Export { name: "SHEnumValueA", ptr: Ptr(super::shcore::SHEnumValueA as *const ()) },
    Export { name: "SHEnumValueW", ptr: Ptr(super::shcore::SHEnumValueW as *const ()) },
    Export { name: "SHGetValueA", ptr: Ptr(super::shcore::SHGetValueA as *const ()) },
    Export { name: "SHGetValueW", ptr: Ptr(super::shcore::SHGetValueW as *const ()) },
    Export { name: "SHOpenRegStream2A", ptr: Ptr(super::shcore::SHOpenRegStream2A as *const ()) },
    Export { name: "SHOpenRegStream2W", ptr: Ptr(super::shcore::SHOpenRegStream2W as *const ()) },
    Export { name: "SHOpenRegStreamA", ptr: Ptr(super::shcore::SHOpenRegStreamA as *const ()) },
    Export { name: "SHOpenRegStreamW", ptr: Ptr(super::shcore::SHOpenRegStreamW as *const ()) },
    Export { name: "SHQueryInfoKeyA", ptr: Ptr(super::shcore::SHQueryInfoKeyA as *const ()) },
    Export { name: "SHQueryInfoKeyW", ptr: Ptr(super::shcore::SHQueryInfoKeyW as *const ()) },
    Export { name: "SHQueryValueExA", ptr: Ptr(super::shcore::SHQueryValueExA as *const ()) },
    Export { name: "SHQueryValueExW", ptr: Ptr(super::shcore::SHQueryValueExW as *const ()) },
    Export { name: "SHRegDuplicateHKey", ptr: Ptr(super::shcore::SHRegDuplicateHKey as *const ()) },
    Export { name: "SHRegGetIntW", ptr: Ptr(super::shcore::SHRegGetIntW as *const ()) },
    Export { name: "SHRegGetPathA", ptr: Ptr(super::shcore::SHRegGetPathA as *const ()) },
    Export { name: "SHRegGetPathW", ptr: Ptr(super::shcore::SHRegGetPathW as *const ()) },
    Export { name: "SHRegGetValueA", ptr: Ptr(super::shcore::SHRegGetValueA as *const ()) },
    Export { name: "SHRegGetValueW", ptr: Ptr(super::shcore::SHRegGetValueW as *const ()) },
    Export { name: "SHRegSetPathA", ptr: Ptr(super::shcore::SHRegSetPathA as *const ()) },
    Export { name: "SHRegSetPathW", ptr: Ptr(super::shcore::SHRegSetPathW as *const ()) },
    Export { name: "SHSetValueA", ptr: Ptr(super::shcore::SHSetValueA as *const ()) },
    Export { name: "SHSetValueW", ptr: Ptr(super::shcore::SHSetValueW as *const ()) },
    Export { name: "IStream_Read", ptr: Ptr(super::shcore::IStream_Read as *const ()) },
    Export { name: "IStream_Reset", ptr: Ptr(super::shcore::IStream_Reset as *const ()) },
    Export { name: "IStream_Size", ptr: Ptr(super::shcore::IStream_Size as *const ()) },
    Export { name: "IStream_Write", ptr: Ptr(super::shcore::IStream_Write as *const ()) },
    Export { name: "IUnknown_AtomicRelease", ptr: Ptr(super::shcore::IUnknown_AtomicRelease as *const ()) },
    Export { name: "IUnknown_GetSite", ptr: Ptr(super::shcore::IUnknown_GetSite as *const ()) },
    Export { name: "IUnknown_QueryService", ptr: Ptr(super::shcore::IUnknown_QueryService as *const ()) },
    Export { name: "IUnknown_Set", ptr: Ptr(super::shcore::IUnknown_Set as *const ()) },
    Export { name: "IUnknown_SetSite", ptr: Ptr(super::shcore::IUnknown_SetSite as *const ()) },
    Export { name: "SHAnsiToAnsi", ptr: Ptr(super::shcore::SHAnsiToAnsi as *const ()) },
    Export { name: "SHAnsiToUnicode", ptr: Ptr(super::shcore::SHAnsiToUnicode as *const ()) },
    Export { name: "SHCreateStreamOnFileA", ptr: Ptr(super::shcore::SHCreateStreamOnFileA as *const ()) },
    Export { name: "SHCreateStreamOnFileEx", ptr: Ptr(super::shcore::SHCreateStreamOnFileEx as *const ()) },
    Export { name: "SHCreateStreamOnFileW", ptr: Ptr(super::shcore::SHCreateStreamOnFileW as *const ()) },
    Export { name: "SHCreateThread", ptr: Ptr(super::shcore::SHCreateThread as *const ()) },
    Export { name: "SHCreateThreadRef", ptr: Ptr(super::shcore::SHCreateThreadRef as *const ()) },
    Export { name: "SHGetThreadRef", ptr: Ptr(super::shcore::SHGetThreadRef as *const ()) },
    Export { name: "SHReleaseThreadRef", ptr: Ptr(super::shcore::SHReleaseThreadRef as *const ()) },
    Export { name: "SHSetThreadRef", ptr: Ptr(super::shcore::SHSetThreadRef as *const ()) },
    Export { name: "SHStrDupA", ptr: Ptr(super::shcore::SHStrDupA as *const ()) },
    Export { name: "SHStrDupW", ptr: Ptr(super::shcore::SHStrDupW as *const ()) },
    Export { name: "SHUnicodeToAnsi", ptr: Ptr(super::shcore::SHUnicodeToAnsi as *const ()) },
    Export { name: "SHUnicodeToUnicode", ptr: Ptr(super::shcore::SHUnicodeToUnicode as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::S_OK;

    #[test]
    fn delay_load_failure_has_no_replacement_for_a_native_caller() {
        assert_eq!(
            crate::lookup("shlwapi.dll", "DelayLoadFailureHook"),
            Some(DelayLoadFailureHook as *const ())
        );
        let module = b"missing.dll\0".as_ptr();
        for proc in [b"MissingExport\0".as_ptr(), 0xefff as *const u8, std::ptr::null()] {
            assert!(unsafe { DelayLoadFailureHook(module, proc) }.is_null());
        }
    }

    #[test]
    fn wine_ordinals_resolve_to_the_expected_functions() {
        for (dll, entries) in [
            ("shlwapi.dll", ORDINALS),
            ("shell32.dll", crate::misc::shell32::ORDINALS),
        ] {
            let mut seen = std::collections::HashSet::new();
            for &(ordinal, name) in entries {
                assert!(seen.insert(ordinal), "duplicate {dll} ordinal {ordinal}");
                if name.starts_with('#') {
                    assert_eq!(name, format!("#{ordinal}"));
                    assert!(crate::lookup(dll, name).is_none(), "leaked private {dll}!{name}");
                    assert!(crate::lookup_ordinal(dll, ordinal).is_some(), "missing {dll}!{name}");
                    continue;
                }
                let expected =
                    crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"));
                assert_eq!(
                    crate::lookup_ordinal(dll, ordinal),
                    Some(expected),
                    "{dll}!{name}"
                );
            }
        }
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 480),
            crate::lookup("wininet.dll", "InternetCrackUrlW")
        );
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 85),
            crate::lookup("shcore.dll", "SHOpenRegStreamA")
        );
        assert_eq!(
            crate::lookup("shell32.dll", "StrNCmpIW"),
            Some(StrCmpNIW as *const ())
        );
    }

    #[test]
    fn anonymous_color_space_forward_uses_gdi_handles_and_wide_layout() {
        use crate::misc::gdi32;
        let create: unsafe extern "win64" fn(*const u8) -> usize = gdi32::CreateColorSpaceW;
        assert_eq!(crate::lookup_ordinal("shlwapi", 543), Some(create as *const ()));
        assert_eq!(crate::lookup("gdi32", "CreateColorSpaceW"), Some(create as *const ()));
        for name in ["#543", "CreateColorSpaceWrapW", "CreateColorSpaceW"] {
            assert!(crate::lookup("shlwapi", name).is_none());
        }
        unsafe {
            let mut input = [0u8; 590];
            let p = input.as_mut_ptr().add(1);
            assert_eq!(create(p), 0);
            // Win64 LOGCOLORSPACEW: PSOC, version, size, sRGB, LCS_GM_IMAGES.
            p.cast::<[u32; 5]>().write_unaligned([
                u32::from_be_bytes(*b"PSOC"), 0x400, 588, u32::from_be_bytes(*b"sRGB"), 4,
            ]);
            let handle = create(p);
            assert_ne!(handle, 0);
            let mut result = [0xcc; 590];
            assert_ne!(gdi32::GetLogColorSpaceW(handle, result.as_mut_ptr().add(1), 588), 0);
            assert_eq!(&result[1..589], &input[1..589]);
            assert_eq!((result[0], result[589]), (0xcc, 0xcc));
            assert_ne!(gdi32::DeleteColorSpace(handle), 0);
            assert_eq!(gdi32::DeleteColorSpace(handle), 0);
        }
    }

    #[test]
    fn wine_forwarders_use_the_original_dll_implementations() {
        for (ordinal, dll, name) in [
            (64, "kernel32.dll", "EnumResourceNamesW"),
            (444, "kernel32.dll", "GetSystemWindowsDirectoryW"),
            (458, "kernel32.dll", "GetLongPathNameA"),
            (464, "userenv.dll", "ExpandEnvironmentStringsForUserW"),
        ] {
            let address = crate::lookup(dll, name).unwrap();
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ordinal), Some(address));
        }
        for name in ["StrCpyNA", "StrNCpyA"] {
            let address = crate::lookup("shell32.dll", name).unwrap();
            assert_eq!(address, crate::kernel32::string::lstrcpynA as *const ());
            let mut buf = [0xcc_u8; 5];
            let dst = buf.as_mut_ptr() as u64;
            let src = b"abcd\0".as_ptr() as u64;
            unsafe {
                assert_eq!(
                    crate::call_guest8(address as usize, dst, src, 4, 0, 0, 0, 0, 0),
                    dst
                );
            }
            assert_eq!(buf, [b'a', b'b', b'c', 0, 0xcc]);
        }
    }

    #[test]
    fn private_user_and_gdi_forwarders_follow_destination_abis() {
        let entry = |slot, dll, name| {
            let addr = crate::lookup_ordinal("shlwapi.dll", slot).unwrap();
            assert_eq!(crate::lookup(dll, name), Some(addr));
            addr
        };
        unsafe {
            let oem: unsafe extern "win64" fn(*const u16, *mut u8) -> i32 =
                std::mem::transmute(entry(42, "user32.dll", "CharToOemW"));
            let prompt: unsafe extern "win64" fn(*const u8) -> i32 =
                std::mem::transmute(entry(108, "user32.dll", "MessageBoxIndirectW"));
            let place: unsafe extern "win64" fn(usize, *const u16, i32, i32, *mut u8, u32) -> u32 =
                std::mem::transmute(entry(111, "gdi32.dll", "GetCharacterPlacementW"));
            let text = to_wide_z("AB");
            let mut dest = [0xa5u8; 5];
            assert_eq!(oem(text.as_ptr(), std::ptr::null_mut()), 0);
            assert_ne!(oem(text.as_ptr(), dest.as_mut_ptr().add(1)), 0);
            assert_eq!(dest, [0xa5, b'A', b'B', 0, 0xa5]);
            assert_eq!(prompt(std::ptr::null()), 0);
            let dc = crate::misc::gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut raw = [0u8; 66];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(64);
            let mut order = [u32::MAX; 3];
            p.add(16).cast::<*mut u32>().write_unaligned(order.as_mut_ptr());
            p.add(56).cast::<u32>().write_unaligned(2);
            let extent = place(dc, text.as_ptr(), 2, 0, p, 0);
            assert_ne!(extent, 0);
            assert_eq!(order, [0, 1, u32::MAX]);
            assert_eq!(p.add(56).cast::<[u32; 2]>().read_unaligned(), [2, 2]);
            assert_eq!((raw[0], raw[65]), (0, 0));
            assert_ne!(crate::misc::gdi32::DeleteDC(dc), 0);
        }
        for name in ["CharToOemWrapW", "MessageBoxIndirectWrapW", "GetCharacterPlacementWrapW"] {
            assert!(crate::lookup("shlwapi.dll", name).is_none());
        }
    }

    #[test]
    fn private_dde_ordinals_share_the_user32_instance_and_string_table() {
        use crate::user32::dde;
        let _serial = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe extern "win64" fn idle(
            _ty: u32, _fmt: u32, _conv: usize, _one: usize, _two: usize, _data: usize,
            _first: usize, _second: usize,
        ) -> usize {
            0
        }
        let dll = "shlwapi.dll";
        let entry = |slot, name| {
            let addr = crate::lookup_ordinal(dll, slot).unwrap();
            assert_eq!(Some(addr), crate::lookup("user32.dll", name));
            addr
        };
        unsafe {
            let init: unsafe extern "win64" fn(*mut u32, usize, u32, u32) -> u32 =
                std::mem::transmute(entry(371, "DdeInitializeW"));
            let make: unsafe extern "win64" fn(u32, *const u16, i32) -> usize =
                std::mem::transmute(entry(372, "DdeCreateStringHandleW"));
            let query: unsafe extern "win64" fn(u32, usize, *mut u16, u32, i32) -> u32 =
                std::mem::transmute(entry(373, "DdeQueryStringW"));
            let mut id = 0;
            assert_eq!(init(&mut id, idle as *const () as usize, 0x10, 0), 0);
            let atom = make(id, to_wide_z("Shell.Test").as_ptr(), 0);
            assert_ne!(atom, 0);
            let mut packed = [0x8au8; 24];
            let dst = packed.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(query(id, atom, dst, 11, 1200), 10);
            assert_eq!(crate::strings::from_wide(dst), "Shell.Test");
            assert_eq!((packed[0], packed[23]), (0x8a, 0x8a));
            assert_ne!(dde::DdeFreeStringHandle(id, atom), 0);
            assert_ne!(dde::DdeUninitialize(id), 0);
        }
        let enabled = crate::lookup(dll, "IsInternetESCEnabled").unwrap();
        assert_eq!(crate::lookup_ordinal("urlmon.dll", 108), Some(enabled));
        assert_eq!(crate::lookup("urlmon.dll", "#108"), None);
        assert_eq!(enabled, crate::misc::urlmon::IsInternetESCEnabledLocal as *const ());
    }

    #[test]
    fn menu_ordinals_share_user32_menu_state() {
        let addr = |n| crate::lookup_ordinal("shlwapi.dll", n).unwrap() as usize;
        unsafe {
            let menu = crate::user32::misc::CreateMenu();
            assert_ne!(menu, 0);
            let h = menu as u64;
            let text = to_wide_z("Example");
            let mut out = [0xcccc_u16; 16];
            let ptr = out.as_mut_ptr() as u64;
            assert_ne!(
                crate::call_guest8(addr(36), h, 0, 29, text.as_ptr() as u64, 0, 0, 0, 0) as u32,
                0
            );
            assert_eq!(crate::user32::misc::GetMenuItemCount(menu), 1);
            assert_eq!(
                crate::call_guest8(addr(78), h, 29, ptr, 16, 0, 0, 0, 0) as u32,
                7
            );
            assert_eq!(&out[..text.len()], text.as_slice());
            assert_ne!(
                crate::call_guest8(addr(425), h, 29, 0, 0, 0, 0, 0, 0) as u32,
                0
            );
            assert_eq!(crate::user32::misc::GetMenuItemCount(menu), 0);
            assert_ne!(
                crate::call_guest8(addr(426), h, 0, 0, 0, 0, 0, 0, 0) as u32,
                0
            );
        }
    }

    #[test]
    fn memory_stream_ordinal_shares_an_owned_copy_with_shcore() {
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 12),
            Some(SHCreateMemStream as *const ())
        );
        assert_eq!(
            crate::lookup("shcore.dll", "SHCreateMemStream"),
            Some(SHCreateMemStream as *const ())
        );
        unsafe {
            let mut input = [4u8, 6, 8];
            let stream = SHCreateMemStream(input.as_ptr(), input.len() as u32);
            assert!(!stream.is_null());
            input.fill(0);
            let mut output = [0xcc_u8; 4];
            assert_eq!(
                crate::misc::shcore::IStream_Read(stream, output.as_mut_ptr().cast(), 3),
                S_OK
            );
            assert_eq!(output, [4, 6, 8, 0xcc]);
            assert_eq!(crate::com::com_call_release(stream), 0);
            assert!(SHCreateMemStream(std::ptr::dangling::<u8>(), 3).is_null());
        }
    }
}
