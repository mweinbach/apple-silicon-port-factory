//! Wine 12.0-rc2 SHLWAPI utility functions and DLL-specific ordinal mapping.
//! Direct forwarding entries follow dlls/shlwapi/shlwapi.spec.
//! Stream behavior follows Wine dlls/shcore/main.c.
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
    PathIsDirectoryEmptyW, PathIsLFNFileSpecA, PathIsLFNFileSpecW, PathIsNetworkPathA,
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
    UrlGetLocationW, UrlGetPartA, UrlGetPartW, UrlHashA, UrlHashW, UrlIsA, UrlIsOpaqueA,
    UrlIsOpaqueW, UrlIsW,
};
// @exports HashData PathCreateFromUrlAlloc PathIsURLA PathIsURLW UrlApplySchemeA UrlApplySchemeW
// @exports UrlCombineA UrlCompareA UrlCompareW UrlCreateFromPathA UrlCreateFromPathW
// @exports UrlGetLocationA UrlGetLocationW UrlGetPartA UrlGetPartW UrlHashA UrlHashW UrlIsA
// @exports UrlIsOpaqueA UrlIsOpaqueW UrlIsW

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

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "ParseURLA"),
    (2, "ParseURLW"),
    (3, "PathFileExistsDefExtA"),
    (4, "PathFileExistsDefExtW"),
    (5, "PathFindOnPathExA"),
    (6, "PathFindOnPathExW"),
    (12, "SHCreateMemStream"),
    (16, "SHCreateThread"),
    (23, "SHStringFromGUIDA"),
    (24, "SHStringFromGUIDW"),
    (25, "IsCharAlphaWrapW"),
    (26, "IsCharUpperWrapW"),
    (27, "IsCharLowerWrapW"),
    (28, "IsCharAlphaNumericWrapW"),
    (36, "AppendMenuWrapW"),
    (37, "CallWindowProcWrapW"),
    (38, "CharLowerWrapW"),
    (39, "CharLowerBuffWrapW"),
    (40, "CharNextWrapW"),
    (41, "CharPrevWrapW"),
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
    (109, "ModifyMenuWrapW"),
    (110, "GetCharWidth32WrapW"),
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
    (145, "SystemParametersInfoWrapW"),
    (146, "TranslateAcceleratorWrapW"),
    (147, "UnregisterClassWrapW"),
    (148, "VkKeyScanWrapW"),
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
    (162, "SHTruncateString"),
    (169, "IUnknown_AtomicRelease"),
    (170, "PathSkipLeadingSlashesA"),
    (174, "IUnknown_SetSite"),
    (176, "IUnknown_QueryService"),
    (184, "IStream_Read"),
    (199, "IUnknown_Set"),
    (203, "SHStripMneumonicA"),
    (212, "IStream_Write"),
    (213, "IStream_Reset"),
    (214, "IStream_Size"),
    (215, "SHAnsiToUnicode"),
    (217, "SHUnicodeToAnsi"),
    (225, "SHStripMneumonicW"),
    (256, "IUnknown_GetSite"),
    (269, "GUIDFromStringA"),
    (270, "GUIDFromStringW"),
    (280, "SHRegGetIntW"),
    (298, "WritePrivateProfileStringWrapW"),
    (299, "ExtTextOutWrapW"),
    (300, "CreateFontWrapW"),
    (301, "DrawTextExWrapW"),
    (302, "GetMenuItemInfoWrapW"),
    (303, "InsertMenuItemWrapW"),
    (305, "CreateMutexWrapW"),
    (306, "ExpandEnvironmentStringsWrapW"),
    (307, "CreateSemaphoreWrapW"),
    (309, "LoadLibraryWrapW"),
    (310, "GetTimeFormatWrapW"),
    (311, "GetDateFormatWrapW"),
    (312, "GetPrivateProfileStringWrapW"),
    (314, "RegisterClassExWrapW"),
    (315, "GetClassInfoExWrapW"),
    (319, "FindWindowExWrapW"),
    (338, "SetFileAttributesWrapW"),
    (339, "GetNumberFormatWrapW"),
    (340, "MessageBoxWrapW"),
    (341, "FindNextFileWrapW"),
    (343, "SHRegGetCLSIDKeyA"),
    (344, "SHRegGetCLSIDKeyW"),
    (345, "SHAnsiToAnsi"),
    (346, "SHUnicodeToUnicode"),
    (347, "RegDeleteValueWrapW"),
    (359, "OpenEventWrapW"),
    (360, "RemoveDirectoryWrapW"),
    (361, "GetShortPathNameWrapW"),
    (362, "GetUserNameWrapW"),
    (366, "RegEnumValueWrapW"),
    (367, "WritePrivateProfileStructWrapW"),
    (368, "GetPrivateProfileStructWrapW"),
    (369, "CreateProcessWrapW"),
    (376, "MLGetUILanguage"),
    (392, "EndDialogWrap"),
    (393, "CreateDialogIndirectParamWrapW"),
    (399, "StrCpyNXA"),
    (400, "StrCpyNXW"),
    (425, "DeleteMenuWrap"),
    (426, "DestroyMenuWrap"),
    (434, "SendMessageTimeoutWrapW"),
    (435, "CLSIDFromProgIDWrap"),
    (436, "CLSIDFromStringWrap"),
    (437, "IsOS"),
    (442, "GetEnvironmentVariableWrapW"),
    (443, "SHGetSystemWindowsDirectoryA"),
    (444, "SHGetSystemWindowsDirectoryW"),
    (445, "PathFileExistsAndAttributesA"),
    (446, "PathFileExistsAndAttributesW"),
    (455, "PathIsValidCharA"),
    (456, "PathIsValidCharW"),
    (457, "GetLongPathNameWrapW"),
    (458, "GetLongPathNameWrapA"),
    (459, "SHExpandEnvironmentStringsA"),
    (460, "SHExpandEnvironmentStringsW"),
    (463, "SHExpandEnvironmentStringsForUserA"),
    (464, "SHExpandEnvironmentStringsForUserW"),
    (480, "UrlCrackW"),
    (489, "GlobalAddAtomWrapW"),
    (490, "GlobalFindAtomWrapW"),
];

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
    fn wine_ordinals_resolve_to_the_expected_functions() {
        for (dll, entries) in [
            ("shlwapi.dll", ORDINALS),
            ("shell32.dll", crate::misc::shell32::ORDINALS),
        ] {
            let mut seen = std::collections::HashSet::new();
            for &(ordinal, name) in entries {
                assert!(seen.insert(ordinal), "duplicate {dll} ordinal {ordinal}");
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
