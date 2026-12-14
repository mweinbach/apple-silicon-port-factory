//! Common controls (comctl32.dll), version 5.81. The v5 and v6 DLLs share
//! array, image-list, and control state. Window subclasses are shared with
//! uxtheme so callers using either module see the same chain.
//!
//! Based on Wine 12.0-rc2 dlls/comctl32/{comctl32.spec,Makefile.in,commctrl.c},
//! dlls/comctl32_v6/comctl32_v6.spec and libs/winecrt0/dll_version.c.
//! Copyright 1997 Dimitrie O. Paun, 1998 Juergen Schmied, 1998 and 2000 Eric Kohl,
//! 2014-2015 Michael Müller, 2025 Alexandre Julliard. LGPL-2.1-or-later.

use crate::types::{E_INVALIDARG, HRESULT, S_OK};
use std::sync::atomic::{AtomicU16, Ordering};

pub(super) mod bitmap;
pub(super) mod construct;
mod controls;
mod draglist;
pub(super) mod drawing;
pub(super) mod image_stream;
pub(super) mod reader;
mod streams;

pub use super::comctl32_v6::MirrorIcon;
// @exports MirrorIcon

pub use construct::{CreateToolbarEx, CreateUpDownControl, ImageList_DrawEx};

// After Win64 argument eight each value still occupies an eight-byte slot.
// Apple's C ABI packs adjacent 32-bit stack arguments. Both DLLs must enter
// these typed implementations through the same slot adapters.
crate::win64_bridge!(fn CreateToolbarEx(
    crate::types::HWND, u32, u32, i32, crate::types::HINSTANCE, usize, *const u8, i32,
    i32, i32, i32, i32, u32
) -> crate::types::HWND);
crate::win64_bridge!(fn CreateUpDownControl(
    u32, i32, i32, i32, i32, crate::types::HWND, i32, crate::types::HINSTANCE,
    crate::types::HWND, i32, i32, i32
) -> crate::types::HWND);
crate::win64_bridge!(fn ImageList_DrawEx(
    *mut std::ffi::c_void, i32, usize, i32, i32, i32, i32, u32, u32, u32
) -> crate::types::BOOL);
pub(super) const TOOLBAR_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(CreateToolbarEx));
pub(super) const UPDOWN_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(CreateUpDownControl));
pub(super) const DRAW_EX_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(ImageList_DrawEx));

pub use controls::{
    GetEffectiveClientRect, InitCommonControls, InitCommonControlsEx, MenuHelp, RegisterClassNameW,
    SendNotify, SendNotifyEx, SetPathWordBreakProc, ShowHideMenuCtl,
};
// @exports GetEffectiveClientRect InitCommonControls InitCommonControlsEx MenuHelp
// @exports RegisterClassNameW SendNotify SendNotifyEx SetPathWordBreakProc ShowHideMenuCtl

pub use streams::{DPA_LoadStream, DPA_SaveStream};
// @exports DPA_LoadStream DPA_SaveStream
pub use draglist::{DrawInsert, LBItemFromPt, MakeDragList, SmoothScrollWindow};
pub use image_stream::{ImageList_Read, ImageList_Write};

pub use super::uxtheme::{
    _TrackMouseEvent, DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass,
    TaskDialogIndirect,
};
// @exports DefSubclassProc GetWindowSubclass RemoveWindowSubclass SetWindowSubclass
// @exports TaskDialogIndirect _TrackMouseEvent

pub use super::comctl32_v6::{
    AddMRUData, AddMRUStringA, AddMRUStringW, Alloc, CreateMRUListA, CreateMRUListLazyA,
    CreateMRUListLazyW, CreateMRUListW, CreateMappedBitmap, CreatePropertySheetPageA,
    CreatePropertySheetPageW, CreateStatusWindowA, CreateStatusWindowW, CreateToolbar, DPA_Clone,
    DPA_Create, DPA_CreateEx, DPA_DeleteAllPtrs, DPA_DeletePtr, DPA_Destroy, DPA_DestroyCallback,
    DPA_EnumCallback, DPA_GetPtr, DPA_GetPtrIndex, DPA_Grow, DPA_InsertPtr, DPA_Merge, DPA_Search,
    DPA_SetPtr, DPA_Sort, DSA_Create, DSA_DeleteAllItems, DSA_DeleteItem, DSA_Destroy,
    DSA_DestroyCallback, DSA_EnumCallback, DSA_GetItem, DSA_GetItemPtr, DSA_InsertItem,
    DSA_SetItem, DelMRUString, DestroyPropertySheetPage, DrawStatusTextA,
    DrawStatusTextW, EnumMRUListA, EnumMRUListW, FindMRUData, FindMRUStringA, FindMRUStringW,
    FlatSB_EnableScrollBar, FlatSB_GetScrollInfo, FlatSB_GetScrollPos, FlatSB_GetScrollProp,
    FlatSB_GetScrollRange, FlatSB_SetScrollInfo, FlatSB_SetScrollPos, FlatSB_SetScrollProp,
    FlatSB_SetScrollRange, FlatSB_ShowScrollBar, Free, FreeMRUList, GetSize,
    HIMAGELIST_QueryInterface, ImageList_Add, ImageList_AddIcon, ImageList_AddMasked,
    ImageList_BeginDrag, ImageList_Copy, ImageList_Create, ImageList_Destroy, ImageList_DragEnter,
    ImageList_DragLeave, ImageList_DragMove, ImageList_DragShowNolock, ImageList_Draw,
    ImageList_DrawIndirect, ImageList_Duplicate, ImageList_EndDrag, ImageList_GetBkColor,
    ImageList_GetDragImage, ImageList_GetFlags, ImageList_GetIcon, ImageList_GetIconSize,
    ImageList_GetImageCount, ImageList_GetImageInfo, ImageList_GetImageRect, ImageList_LoadImageA,
    ImageList_LoadImageW, ImageList_Merge, ImageList_Remove, ImageList_Replace,
    ImageList_ReplaceIcon, ImageList_SetBkColor, ImageList_SetColorTable,
    ImageList_SetDragCursorImage, ImageList_SetFilter, ImageList_SetFlags, ImageList_SetIconSize,
    ImageList_SetImageCount, ImageList_SetOverlayImage, InitializeFlatSB,
    IntlStrEqWorkerA, IntlStrEqWorkerW, PropertySheetA, PropertySheetW,
    ReAlloc, Str_GetPtrA, Str_GetPtrW, Str_SetPtrA, Str_SetPtrW, TaskDialog,
    UninitializeFlatSB,
};
// @exports AddMRUData AddMRUStringA AddMRUStringW Alloc CreateMRUListA CreateMRUListLazyA
// @exports CreateMRUListLazyW CreateMRUListW CreateMappedBitmap CreatePropertySheetPageA
// @exports CreatePropertySheetPageW CreateStatusWindowA CreateStatusWindowW CreateToolbar
// @exports DPA_Clone DPA_Create DPA_CreateEx
// @exports DPA_DeleteAllPtrs DPA_DeletePtr DPA_Destroy DPA_DestroyCallback DPA_EnumCallback
// @exports DPA_GetPtr DPA_GetPtrIndex DPA_Grow DPA_InsertPtr DPA_Merge DPA_Search DPA_SetPtr
// @exports DPA_Sort DSA_Create DSA_DeleteAllItems DSA_DeleteItem DSA_Destroy DSA_DestroyCallback
// @exports DSA_EnumCallback DSA_GetItem DSA_GetItemPtr DSA_InsertItem DSA_SetItem DelMRUString
// @exports DestroyPropertySheetPage DrawInsert DrawStatusTextA DrawStatusTextW EnumMRUListA
// @exports EnumMRUListW FindMRUData FindMRUStringA FindMRUStringW FlatSB_EnableScrollBar
// @exports FlatSB_GetScrollInfo FlatSB_GetScrollPos FlatSB_GetScrollProp FlatSB_GetScrollRange
// @exports FlatSB_SetScrollInfo FlatSB_SetScrollPos FlatSB_SetScrollProp FlatSB_SetScrollRange
// @exports FlatSB_ShowScrollBar Free FreeMRUList GetSize HIMAGELIST_QueryInterface ImageList_Add
// @exports ImageList_AddIcon ImageList_AddMasked ImageList_BeginDrag ImageList_Copy
// @exports ImageList_Create ImageList_Destroy ImageList_DragEnter ImageList_DragLeave
// @exports ImageList_DragMove ImageList_DragShowNolock ImageList_Draw
// @exports ImageList_DrawIndirect ImageList_Duplicate ImageList_EndDrag ImageList_GetBkColor
// @exports ImageList_GetDragImage ImageList_GetFlags ImageList_GetIcon ImageList_GetIconSize
// @exports ImageList_GetImageCount ImageList_GetImageInfo ImageList_GetImageRect
// @exports ImageList_LoadImageA ImageList_LoadImageW ImageList_Merge ImageList_Read
// @exports ImageList_Remove ImageList_Replace ImageList_ReplaceIcon ImageList_SetBkColor
// @exports ImageList_SetColorTable ImageList_SetDragCursorImage ImageList_SetFilter
// @exports ImageList_SetFlags ImageList_SetIconSize ImageList_SetImageCount
// @exports ImageList_SetOverlayImage ImageList_Write InitializeFlatSB IntlStrEqWorkerA
// @exports IntlStrEqWorkerW LBItemFromPt MakeDragList PropertySheetA PropertySheetW ReAlloc
// @exports SmoothScrollWindow Str_GetPtrA Str_GetPtrW Str_SetPtrA Str_SetPtrW TaskDialog
// @exports UninitializeFlatSB

// Spell out the forwarded names for both the runtime and the static export catalog.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "CreateToolbarEx", ptr: TOOLBAR_ENTRY },
    crate::Export { name: "CreateUpDownControl", ptr: UPDOWN_ENTRY },
    crate::Export { name: "ImageList_DrawEx", ptr: DRAW_EX_ENTRY },
    crate::Export { name: "StrChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrA as *const ()) },
    crate::Export { name: "StrRChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrA as *const ()) },
    crate::Export { name: "StrCmpNA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNA as *const ()) },
    crate::Export { name: "StrCmpNIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIA as *const ()) },
    crate::Export { name: "StrStrA", ptr: crate::Ptr(crate::misc::shlwapi::StrStrA as *const ()) },
    crate::Export { name: "StrStrIA", ptr: crate::Ptr(crate::misc::shell32::StrStrIA as *const ()) },
    crate::Export { name: "StrCSpnA", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnA as *const ()) },
    crate::Export { name: "StrToIntA", ptr: crate::Ptr(crate::misc::shlwapi::StrToIntA as *const ()) },
    crate::Export { name: "StrChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrW as *const ()) },
    crate::Export { name: "StrRChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrW as *const ()) },
    crate::Export { name: "StrCmpNW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNW as *const ()) },
    crate::Export { name: "StrCmpNIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIW as *const ()) },
    crate::Export { name: "StrStrW", ptr: crate::Ptr(crate::misc::shlwapi::StrStrW as *const ()) },
    crate::Export { name: "StrStrIW", ptr: crate::Ptr(crate::misc::shell32::StrStrIW as *const ()) },
    crate::Export { name: "StrCSpnW", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnW as *const ()) },
    crate::Export { name: "StrToIntW", ptr: crate::Ptr(crate::misc::shlwapi::StrToIntW as *const ()) },
    crate::Export { name: "StrChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIA as *const ()) },
    crate::Export { name: "StrChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIW as *const ()) },
    crate::Export { name: "StrRChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIA as *const ()) },
    crate::Export { name: "StrRChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIW as *const ()) },
    crate::Export { name: "StrRStrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIA as *const ()) },
    crate::Export { name: "StrRStrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIW as *const ()) },
    crate::Export { name: "StrCSpnIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnIA as *const ()) },
    crate::Export { name: "StrCSpnIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnIW as *const ()) },
    crate::Export { name: "DrawTextWrap", ptr: crate::Ptr(crate::user32::misc::DrawTextW as *const ()) },
    crate::Export { name: "DrawTextExPrivWrap", ptr: crate::Ptr(crate::user32::misc::DrawTextExW as *const ()) },
    crate::Export { name: "ExtTextOutWrap", ptr: crate::Ptr(crate::misc::gdi32::ExtTextOutW as *const ()) },
    crate::Export { name: "GetCharWidthWrap", ptr: crate::Ptr(crate::misc::gdi32::GetCharWidthW as *const ()) },
    crate::Export { name: "GetTextExtentPointWrap", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPointW as *const ()) },
    crate::Export { name: "GetTextExtentPoint32Wrap", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPoint32W as *const ()) },
    crate::Export { name: "TextOutWrap", ptr: crate::Ptr(crate::misc::gdi32::TextOutW as *const ()) },
    crate::Export { name: "CreatePropertySheetPage", ptr: crate::Ptr(CreatePropertySheetPageA as *const ()) },
    crate::Export { name: "CreateStatusWindow", ptr: crate::Ptr(CreateStatusWindowA as *const ()) },
    crate::Export { name: "DrawStatusText", ptr: crate::Ptr(DrawStatusTextA as *const ()) },
    crate::Export { name: "ImageList_LoadImage", ptr: crate::Ptr(ImageList_LoadImageA as *const ()) },
    crate::Export { name: "PropertySheet", ptr: crate::Ptr(PropertySheetA as *const ()) },
    crate::Export { name: "#383", ptr: crate::Ptr(reader::do_reader_mode as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (2, "MenuHelp"),
    (3, "ShowHideMenuCtl"),
    (4, "GetEffectiveClientRect"),
    (5, "DrawStatusTextA"),
    (6, "CreateStatusWindowA"),
    (7, "CreateToolbar"),
    (8, "CreateMappedBitmap"),
    (9, "DPA_LoadStream"),
    (10, "DPA_SaveStream"),
    (11, "DPA_Merge"),
    (13, "MakeDragList"),
    (14, "LBItemFromPt"),
    (15, "DrawInsert"),
    (16, "CreateUpDownControl"),
    (17, "InitCommonControls"),
    (71, "Alloc"),
    (72, "ReAlloc"),
    (73, "Free"),
    (74, "GetSize"),
    (151, "CreateMRUListA"),
    (152, "FreeMRUList"),
    (153, "AddMRUStringA"),
    (154, "EnumMRUListA"),
    (155, "FindMRUStringA"),
    (156, "DelMRUString"),
    (157, "CreateMRUListLazyA"),
    (167, "AddMRUData"),
    (169, "FindMRUData"),
    (233, "Str_GetPtrA"),
    (234, "Str_SetPtrA"),
    (235, "Str_GetPtrW"),
    (236, "Str_SetPtrW"),
    (320, "DSA_Create"),
    (321, "DSA_Destroy"),
    (322, "DSA_GetItem"),
    (323, "DSA_GetItemPtr"),
    (324, "DSA_InsertItem"),
    (325, "DSA_SetItem"),
    (326, "DSA_DeleteItem"),
    (327, "DSA_DeleteAllItems"),
    (328, "DPA_Create"),
    (329, "DPA_Destroy"),
    (330, "DPA_Grow"),
    (331, "DPA_Clone"),
    (332, "DPA_GetPtr"),
    (333, "DPA_GetPtrIndex"),
    (334, "DPA_InsertPtr"),
    (335, "DPA_SetPtr"),
    (336, "DPA_DeletePtr"),
    (337, "DPA_DeleteAllPtrs"),
    (338, "DPA_Sort"),
    (339, "DPA_Search"),
    (340, "DPA_CreateEx"),
    (341, "SendNotify"),
    (342, "SendNotifyEx"),
    // Keep the runtime task-dialog entry points at their v6 ordinals.
    (344, "TaskDialog"),
    (345, "TaskDialogIndirect"),
    (350, "StrChrA"),
    (351, "StrRChrA"),
    (352, "StrCmpNA"),
    (353, "StrCmpNIA"),
    (354, "StrStrA"),
    (355, "StrStrIA"),
    (356, "StrCSpnA"),
    (357, "StrToIntA"),
    (358, "StrChrW"),
    (359, "StrRChrW"),
    (360, "StrCmpNW"),
    (361, "StrCmpNIW"),
    (362, "StrStrW"),
    (363, "StrStrIW"),
    (364, "StrCSpnW"),
    (365, "StrToIntW"),
    (366, "StrChrIA"),
    (367, "StrChrIW"),
    (368, "StrRChrIA"),
    (369, "StrRChrIW"),
    (372, "StrRStrIA"),
    (373, "StrRStrIW"),
    (374, "StrCSpnIA"),
    (375, "StrCSpnIW"),
    (376, "IntlStrEqWorkerA"),
    (377, "IntlStrEqWorkerW"),
    (382, "SmoothScrollWindow"),
    (383, "#383"),
    (384, "SetPathWordBreakProc"),
    (385, "DPA_EnumCallback"),
    (386, "DPA_DestroyCallback"),
    (387, "DSA_EnumCallback"),
    (388, "DSA_DestroyCallback"),
    (390, "ImageList_SetColorTable"),
    (400, "CreateMRUListW"),
    (401, "AddMRUStringW"),
    (402, "FindMRUStringW"),
    (403, "EnumMRUListW"),
    (404, "CreateMRUListLazyW"),
    (410, "SetWindowSubclass"),
    (411, "GetWindowSubclass"),
    (412, "RemoveWindowSubclass"),
    (413, "DefSubclassProc"),
    (414, "MirrorIcon"),
    (415, "DrawTextWrap"),
    (416, "DrawTextExPrivWrap"),
    (417, "ExtTextOutWrap"),
    (418, "GetCharWidthWrap"),
    (419, "GetTextExtentPointWrap"),
    (420, "GetTextExtentPoint32Wrap"),
    (421, "TextOutWrap"),
];

// Wine builds the resource consumed by DllGetVersion from VER_PRODUCTVERSION.
// This built-in's synthesized PE has no VS_VERSION_INFO resource.
pub unsafe extern "win64" fn DllGetVersion(info: *mut u8) -> HRESULT {
    const DLLVER_PLATFORM_NT: u32 = 2;
    const VERSION: u64 = (5u64 << 48) | (81 << 32) | (4704 << 16) | 1100;
    if info.is_null() {
        return E_INVALIDARG;
    }
    let size = info.cast::<u32>().read_unaligned();
    if size != 20 && size != 32 {
        return E_INVALIDARG;
    }
    info.add(4)
        .cast::<[u32; 4]>()
        .write_unaligned([5, 81, 4704, DLLVER_PLATFORM_NT]);
    if size == 32 {
        info.add(20).cast::<u32>().write_unaligned(0);
        info.add(24).cast::<u64>().write_unaligned(VERSION);
    }
    S_OK
}

// A separate module language, initially LANG_NEUTRAL / SUBLANG_NEUTRAL.
static MUI_LANGUAGE: AtomicU16 = AtomicU16::new(0);

pub unsafe extern "win64" fn InitMUILanguage(lang: u16) {
    MUI_LANGUAGE.store(lang, Ordering::Relaxed);
}

pub unsafe extern "win64" fn GetMUILanguage() -> u16 {
    MUI_LANGUAGE.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests;
