//! gdi32.dll: in-memory 2D DIB rasterizer, GDI object tracking (DCs, DIB/DDB bitmaps,
//! brushes, pens, fonts, regions), `GetObject`, font metrics, and per-DC gamma ramps.

// Device state and bitmap semantics adapted from Wine 12.0-rc2,
// dlls/gdi32/{dc,objects}.c and dlls/win32u/{dc,bitmap,bitblt}.c.
// Copyright 1993, 1994 Alexandre Julliard, 1997 Bertho A. Stultiens,
// 1998, 1999 Huw D M Davies, 2021 Jacek Caban for CodeWeavers.
// Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// Wine 12.0-rc2 dlls/gdi32/gdi32.spec and dlls/usp10/usp10.spec expose
// Uniscribe under both DLL names. Keep one cache owner and one Win64 thunk
// per function, including ScriptPlaceOpenType's 18-argument entry point.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1004", ptr: crate::Ptr(retail::DrvQueryAdapterPopulationUniqueness as *const ()) },
    crate::Export { name: "#1005", ptr: crate::Ptr(local296::DwmQueryCompositionId as *const ()) },
    crate::Export { name: "#1015", ptr: crate::Ptr(retail::DrvQueryPrivateDisplayChangeUniqueness as *const ()) },
    crate::Export { name: "#1016", ptr: crate::Ptr(retail::DrvQueryMonitorUniqueness as *const ()) },
    crate::Export { name: "pfnSelectPalette", ptr: crate::Ptr(std::ptr::addr_of!(palette::exports::SELECT).cast()) },
    crate::Export { name: "pfnRealizePalette", ptr: crate::Ptr(std::ptr::addr_of!(palette::exports::REALIZE).cast()) },
    crate::Export { name: "Arc", ptr: crate::Ptr(crate::bridge_entry!(DrawArc)) },
    crate::Export { name: "ArcTo", ptr: crate::Ptr(crate::bridge_entry!(ArcTo)) },
    crate::Export { name: "Chord", ptr: crate::Ptr(crate::bridge_entry!(Chord)) },
    crate::Export { name: "Pie", ptr: crate::Ptr(crate::bridge_entry!(Pie)) },
    crate::Export { name: "AngleArc", ptr: crate::Ptr(crate::bridge_entry!(AngleArc)) },
    crate::Export { name: "SetMiterLimit", ptr: crate::Ptr(crate::bridge_entry!(SetMiterLimit)) },
    crate::Export { name: "MaskBlt", ptr: crate::Ptr(crate::bridge_entry!(MaskBlt)) },
    crate::Export { name: "PlgBlt", ptr: crate::Ptr(crate::bridge_entry!(PlgBlt)) },
    crate::Export { name: "SetDIBitsToDevice", ptr: crate::Ptr(crate::bridge_entry!(SetDIBitsToDevice)) },
    crate::Export { name: "StretchDIBits", ptr: crate::Ptr(crate::bridge_entry!(StretchDIBits)) },
    crate::Export { name: "GdiTransparentBlt", ptr: crate::Ptr(crate::bridge_entry!(GdiTransparentBlt)) },
    crate::Export { name: "StretchBlt", ptr: crate::Ptr(crate::bridge_entry!(StretchBlt)) },
    crate::Export { name: "GdiAlphaBlend", ptr: crate::Ptr(crate::bridge_entry!(GdiAlphaBlend)) },
    crate::Export { name: "ScriptApplyDigitSubstitution", ptr: crate::Ptr(super::usp10::ScriptApplyDigitSubstitution as *const ()) },
    crate::Export { name: "ScriptApplyLogicalWidth", ptr: crate::Ptr(super::usp10::ScriptApplyLogicalWidth as *const ()) },
    crate::Export { name: "ScriptBreak", ptr: crate::Ptr(super::usp10::ScriptBreak as *const ()) },
    crate::Export { name: "ScriptCPtoX", ptr: crate::Ptr(super::usp10::ScriptCPtoX as *const ()) },
    crate::Export { name: "ScriptCacheGetHeight", ptr: crate::Ptr(super::usp10::ScriptCacheGetHeight as *const ()) },
    crate::Export { name: "ScriptFreeCache", ptr: crate::Ptr(super::usp10::ScriptFreeCache as *const ()) },
    crate::Export { name: "ScriptGetCMap", ptr: crate::Ptr(super::usp10::ScriptGetCMap as *const ()) },
    crate::Export { name: "ScriptGetFontAlternateGlyphs", ptr: crate::Ptr(super::usp10::ScriptGetFontAlternateGlyphs as *const ()) },
    crate::Export { name: "ScriptGetFontFeatureTags", ptr: crate::Ptr(super::usp10::ScriptGetFontFeatureTags as *const ()) },
    crate::Export { name: "ScriptGetFontLanguageTags", ptr: crate::Ptr(super::usp10::ScriptGetFontLanguageTags as *const ()) },
    crate::Export { name: "ScriptGetFontProperties", ptr: crate::Ptr(super::usp10::ScriptGetFontProperties as *const ()) },
    crate::Export { name: "ScriptGetFontScriptTags", ptr: crate::Ptr(super::usp10::ScriptGetFontScriptTags as *const ()) },
    crate::Export { name: "ScriptGetGlyphABCWidth", ptr: crate::Ptr(super::usp10::ScriptGetGlyphABCWidth as *const ()) },
    crate::Export { name: "ScriptGetLogicalWidths", ptr: crate::Ptr(super::usp10::ScriptGetLogicalWidths as *const ()) },
    crate::Export { name: "ScriptGetProperties", ptr: crate::Ptr(super::usp10::ScriptGetProperties as *const ()) },
    crate::Export { name: "ScriptIsComplex", ptr: crate::Ptr(super::usp10::ScriptIsComplex as *const ()) },
    crate::Export { name: "ScriptItemize", ptr: crate::Ptr(super::usp10::ScriptItemize as *const ()) },
    crate::Export { name: "ScriptItemizeOpenType", ptr: crate::Ptr(super::usp10::ScriptItemizeOpenType as *const ()) },
    crate::Export { name: "ScriptJustify", ptr: crate::Ptr(super::usp10::ScriptJustify as *const ()) },
    crate::Export { name: "ScriptLayout", ptr: crate::Ptr(super::usp10::ScriptLayout as *const ()) },
    crate::Export { name: "ScriptPlace", ptr: crate::Ptr(super::usp10::ScriptPlace as *const ()) },
    crate::Export { name: "ScriptPlaceOpenType", ptr: crate::Ptr(super::usp10::ScriptPlaceOpenType as *const ()) },
    crate::Export { name: "ScriptRecordDigitSubstitution", ptr: crate::Ptr(super::usp10::ScriptRecordDigitSubstitution as *const ()) },
    crate::Export { name: "ScriptShape", ptr: crate::Ptr(super::usp10::ScriptShape as *const ()) },
    crate::Export { name: "ScriptShapeOpenType", ptr: crate::Ptr(super::usp10::ScriptShapeOpenType as *const ()) },
    crate::Export { name: "ScriptStringAnalyse", ptr: crate::Ptr(super::usp10::ScriptStringAnalyse as *const ()) },
    crate::Export { name: "ScriptStringCPtoX", ptr: crate::Ptr(super::usp10::ScriptStringCPtoX as *const ()) },
    crate::Export { name: "ScriptStringFree", ptr: crate::Ptr(super::usp10::ScriptStringFree as *const ()) },
    crate::Export { name: "ScriptStringGetLogicalWidths", ptr: crate::Ptr(super::usp10::ScriptStringGetLogicalWidths as *const ()) },
    crate::Export { name: "ScriptStringGetOrder", ptr: crate::Ptr(super::usp10::ScriptStringGetOrder as *const ()) },
    crate::Export { name: "ScriptStringOut", ptr: crate::Ptr(super::usp10::ScriptStringOut as *const ()) },
    crate::Export { name: "ScriptStringValidate", ptr: crate::Ptr(super::usp10::ScriptStringValidate as *const ()) },
    crate::Export { name: "ScriptStringXtoCP", ptr: crate::Ptr(super::usp10::ScriptStringXtoCP as *const ()) },
    crate::Export { name: "ScriptString_pLogAttr", ptr: crate::Ptr(super::usp10::ScriptString_pLogAttr as *const ()) },
    crate::Export { name: "ScriptString_pSize", ptr: crate::Ptr(super::usp10::ScriptString_pSize as *const ()) },
    crate::Export { name: "ScriptString_pcOutChars", ptr: crate::Ptr(super::usp10::ScriptString_pcOutChars as *const ()) },
    crate::Export { name: "ScriptTextOut", ptr: crate::Ptr(super::usp10::ScriptTextOut as *const ()) },
    crate::Export { name: "ScriptXtoCP", ptr: crate::Ptr(super::usp10::ScriptXtoCP as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[(1004, "#1004"), (1005, "#1005"), (1015, "#1015"), (1016, "#1016")];
mod local296;
pub(super) mod sprite410;
pub(super) mod stats460;
pub(crate) use local296::on_composed_frame;
mod retail;

pub(super) unsafe fn display_state_counters() -> [u32; 3] {
    [
        GdiEntry13(),
        retail::DrvQueryMonitorUniqueness(),
        retail::DrvQueryAdapterPopulationUniqueness(),
    ]
}

// USER32 owns the DLL names. The rasterizer needs access to the GDI object lock.
mod icon_draw;
pub use icon_draw::{DrawIcon, DrawIconEx};

mod paint;
// @exports GdiGradientFill CreatePolygonRgn CreatePolyPolygonRgn GetPolyFillMode SetPolyFillMode
// @exports FillRgn PaintRgn InvertRgn LineTo Polyline
// @exports PolylineTo PolyPolyline Polygon PolyPolygon PolyBezier
// @exports PolyBezierTo
pub use paint::{
    GdiGradientFill, CreatePolygonRgn, CreatePolyPolygonRgn, GetPolyFillMode, SetPolyFillMode,
    FillRgn, PaintRgn, InvertRgn, LineTo, Polyline,
    PolylineTo, PolyPolyline, Polygon, PolyPolygon, PolyBezier,
    PolyBezierTo,
};

mod path;
// @exports BeginPath EndPath AbortPath CloseFigure FlattenPath GetPath PathToRegion
// @exports SelectClipPath FillPath StrokePath StrokeAndFillPath PolyDraw WidenPath
pub use path::*;

mod shapes;
// @exports FrameRgn ExtFloodFill FloodFill LineDDA
// @exports Ellipse RoundRect
pub use shapes::*;
use shapes::Arc as DrawArc;
crate::win64_bridge!(fn DrawArc(usize, i32, i32, i32, i32, i32, i32, i32, i32) -> BOOL);
crate::win64_bridge!(fn ArcTo(usize, i32, i32, i32, i32, i32, i32, i32, i32) -> BOOL);
crate::win64_bridge!(fn Chord(usize, i32, i32, i32, i32, i32, i32, i32, i32) -> BOOL);
crate::win64_bridge!(fn Pie(usize, i32, i32, i32, i32, i32, i32, i32, i32) -> BOOL);
crate::win64_bridge!(fn AngleArc(usize, i32, i32, u32, f32, f32) -> BOOL);

mod memory_dc;
mod dx_bitmap;
pub(crate) use dx_bitmap::{begin_dx_rendering, create_dx_bitmap, end_dx_rendering};
// @exports D3DKMTCreateDCFromMemory D3DKMTDestroyDCFromMemory
pub use memory_dc::{D3DKMTCreateDCFromMemory, D3DKMTDestroyDCFromMemory};

mod affine;
pub use affine::{MaskBlt, PlgBlt};
crate::win64_bridge!(fn MaskBlt(
    usize, i32, i32, i32, i32, usize, i32, i32, usize, i32, i32, u32
) -> BOOL);
crate::win64_bridge!(fn PlgBlt(
    usize, *const POINT, usize, i32, i32, i32, i32, usize, i32, i32
) -> BOOL);

mod dib;
// @exports CreateDIBitmap
pub use dib::*;
crate::win64_bridge!(fn SetDIBitsToDevice(
    usize, i32, i32, u32, u32, i32, i32, u32, u32, *const u8, *const u8, u32
) -> i32);
crate::win64_bridge!(fn StretchDIBits(
    usize, i32, i32, i32, i32, i32, i32, i32, i32, *const u8, *const u8, u32, u32
) -> i32);

mod batch;
// @exports GdiFlush GdiGetBatchLimit GdiSetBatchLimit
pub use batch::{GdiFlush, GdiGetBatchLimit, GdiSetBatchLimit};
use batch::objs;
pub(crate) use batch::gui_resource_counts;

mod adjust;
// @exports GetColorAdjustment SetColorAdjustment
pub use adjust::{GetColorAdjustment, SetColorAdjustment};

mod bounds;
// @exports GetBoundsRect SetBoundsRect
pub use bounds::{GetBoundsRect, SetBoundsRect};

mod icm;
// @exports CreateColorSpaceA CreateColorSpaceW GetLogColorSpaceA GetLogColorSpaceW GetColorSpace SetColorSpace DeleteColorSpace
// @exports GetICMProfileA GetICMProfileW SetICMProfileA SetICMProfileW EnumICMProfilesA EnumICMProfilesW SetICMMode CheckColorsInGamut ColorMatchToTarget
pub use icm::*;

mod icm_registry;
// @exports UpdateICMRegKey UpdateICMRegKeyA UpdateICMRegKeyW
pub use icm_registry::*;

// The NtGdi queries copy only the selected values while holding the GDI
// lock. Neither object-map references nor guest DIB pointers can escape.
pub(crate) fn dc_for_bitmap(bitmap: usize) -> Option<usize> {
    let objects = objs().lock().unwrap();
    if !matches!(objects.get(&bitmap), Some(Obj::Bitmap(_))) {
        return None;
    }
    objects.iter().find_map(|(&handle, obj)| {
        matches!(obj, Obj::Dc(dc) if dc.bitmap == bitmap).then_some(handle)
    })
}

pub(crate) fn brush_bitmap(brush: usize) -> Option<(usize, u32)> {
    let objects = objs().lock().unwrap();
    let Obj::Brush(data) = objects.get(&brush)? else { return None };
    let pattern = data.pattern.as_ref()?;
    let bitmap = if data.style == pattern::BS_PATTERN
        && matches!(objects.get(&data.hatch), Some(Obj::Bitmap(_)))
    {
        data.hatch
    } else {
        // Packed DIB brushes and deleted source bitmaps retain only a
        // pixel snapshot. Their original pointer or handle is not live.
        0
    };
    Some((bitmap, pattern.usage))
}

pub(crate) fn font_charset_and_codepage(hdc: usize) -> Option<(u8, u32)> {
    let (font, _) = text::selected_font(hdc)?;
    Some((font.charset, font_extensions::code_page(font.charset)))
}

mod local;
// @exports GdiConvertBitmap GdiConvertBrush GdiConvertDC GdiConvertFont GdiConvertPalette GdiConvertRegion
// @exports GdiGetLocalBrush GdiGetLocalDC GdiGetLocalFont SelectBrushLocal SelectFontLocal
// @exports GdiCleanCacheDC GdiConvertAndCheckDC GdiReleaseLocalDC GdiDeleteLocalDC GdiSetAttrs GdiSetServerAttr
pub use local::*;

mod legacy;
// @exports FixBrushOrgEx SetObjectOwner GdiDllInitialize GdiEntry13 EnableEUDC GdiInitializeLanguagePack
pub use legacy::*;

mod draw_stream;
// @exports GdiDrawStream
pub use draw_stream::GdiDrawStream;

mod print;
// @exports GdiInitSpool GdiGetSpoolMessage
// @exports GdiGetSpoolFileHandle GdiDeleteSpoolFileHandle GdiGetDevmodeForPage
// @exports StartDocW StartDocA EndDoc AbortDoc StartPage EndPage GdiIsMetaPrintDC SetAbortProc CancelDC
// @exports Escape ExtEscape DrawEscape NamedEscape
pub use print::*;
mod printer;
// @exports ResetDCA ResetDCW GdiConvertToDevmodeW
pub use printer::{ResetDCA, ResetDCW, GdiConvertToDevmodeW};
mod dc_ext;
// @exports GetTransform GetMiterLimit SetMapperFlags GetRelAbs SetRelAbs SetVirtualResolution
// @exports GetRandomRgn GetMetaRgn SetMetaRgn MirrorRgn ExtCreateRegion GetLayout SetLayout
pub use dc_ext::*;
crate::win64_bridge!(fn SetMiterLimit(usize, f32, *mut f32) -> BOOL);

mod font_extensions;
// @exports TranslateCharsetInfo GdiGetCodePage GetTextCharset GetTextCharsetInfo GetRasterizerCaps
// @exports CreateFontIndirectExA CreateFontIndirectExW SetTextJustification PolyTextOutA PolyTextOutW
// @exports GetFontData GetFontUnicodeRanges GetCharABCWidthsA GetCharABCWidthsW
// @exports GetCharABCWidthsFloatA GetCharABCWidthsFloatW GetCharABCWidthsI
// @exports GetCharWidthInfo GetKerningPairsW GetKerningPairsA GetKerningPairs GetFontLanguageInfo
// @exports GetOutlineTextMetricsA GetOutlineTextMetricsW
// @exports EnumFontFamiliesExW EnumFontFamiliesExA EnumFontFamiliesW EnumFontFamiliesA EnumFontsW EnumFontsA
// @exports GetGlyphOutlineW GetGlyphOutlineA GetGlyphOutline GetETM GetGlyphOutlineWow
// @exports GetCharacterPlacementA GetCharacterPlacementW
// @exports AddFontResourceTracking RemoveFontResourceTracking UnloadNetworkFonts
// @exports AddFontResourceA AddFontResourceW AddFontResourceExA AddFontResourceExW
// @exports RemoveFontResourceA RemoveFontResourceW RemoveFontResourceExA RemoveFontResourceExW
// @exports GdiRealizationInfo GetFontRealizationInfo GetFontFileInfo GetFontFileData
// @exports FontIsLinked
// @exports CreateScalableFontResourceA CreateScalableFontResourceW
// @exports GetFontResourceInfoW SetFontEnumeration
// @exports GetAspectRatioFilterEx
pub use font_extensions::*;

mod emf;
// @exports GdiConvertEnhMetaFile GdiConvertMetaFilePict GdiCreateLocalEnhMetaFile GdiCreateLocalMetaFilePict
// @exports EnumEnhMetaFile PlayEnhMetaFile PlayEnhMetaFileRecord
// @exports CreateEnhMetaFileA CreateEnhMetaFileW CloseEnhMetaFile GdiComment
// @exports CreateMetaFileA CreateMetaFileW CloseMetaFile
// @exports GetWinMetaFileBits SetWinMetaFileBits
// @exports SetEnhMetaFileBits GetEnhMetaFileBits GetEnhMetaFileHeader DeleteEnhMetaFile
// @exports GetEnhMetaFileDescriptionA GetEnhMetaFileDescriptionW
// @exports GetEnhMetaFilePaletteEntries GetEnhMetaFilePixelFormat
// @exports GetEnhMetaFileA GetEnhMetaFileW CopyEnhMetaFileA CopyEnhMetaFileW
pub use emf::*;

mod wmf;
mod client;
pub(crate) use client::{
    client_entry, create_client_object, delete_client_object, init_cookie, set_dc_transfer, ClientEntry,
};

// The adapter entry points share handles, source identity and ABI with win32u.
// @exports D3DKMTCheckOcclusion D3DKMTCheckVidPnExclusiveOwnership
// @exports D3DKMTCloseAdapter D3DKMTEnumAdapters D3DKMTEnumAdapters2 D3DKMTQueryAdapterInfo
// @exports D3DKMTOpenAdapterFromDeviceName D3DKMTOpenAdapterFromGdiDisplayName
// @exports D3DKMTOpenAdapterFromHdc D3DKMTOpenAdapterFromLuid
// @exports D3DKMTCreateKeyedMutex D3DKMTCreateKeyedMutex2 D3DKMTDestroyKeyedMutex
// @exports D3DKMTOpenKeyedMutex D3DKMTOpenKeyedMutex2
// @exports D3DKMTAcquireKeyedMutex D3DKMTAcquireKeyedMutex2
// @exports D3DKMTReleaseKeyedMutex D3DKMTReleaseKeyedMutex2
// @exports D3DKMTCreateAllocation D3DKMTCreateAllocation2 D3DKMTCreateDevice
// @exports D3DKMTCreateSynchronizationObject D3DKMTCreateSynchronizationObject2
// @exports D3DKMTDestroyAllocation D3DKMTDestroyAllocation2 D3DKMTDestroyDevice
// @exports D3DKMTDestroySynchronizationObject D3DKMTEscape D3DKMTOpenKeyedMutexFromNtHandle
// @exports D3DKMTOpenNtHandleFromName D3DKMTOpenResource D3DKMTOpenResource2
// @exports D3DKMTOpenResourceFromNtHandle D3DKMTOpenSyncObjectFromNtHandle
// @exports D3DKMTOpenSyncObjectFromNtHandle2 D3DKMTOpenSyncObjectNtHandleFromName
// @exports D3DKMTOpenSynchronizationObject D3DKMTQueryResourceInfo
// @exports D3DKMTQueryResourceInfoFromNtHandle D3DKMTQueryStatistics D3DKMTQueryVideoMemoryInfo
// @exports D3DKMTSetQueuedLimit D3DKMTSetVidPnSourceOwner D3DKMTShareObjects
// @exports D3DKMTSignalSynchronizationObjectFromCpu D3DKMTWaitForSynchronizationObjectFromCpu
pub use super::win32u::{
    NtGdiDdDDICreateAllocation as D3DKMTCreateAllocation,
    NtGdiDdDDICreateAllocation2 as D3DKMTCreateAllocation2,
    NtGdiDdDDICreateDevice as D3DKMTCreateDevice,
    NtGdiDdDDICreateSynchronizationObject as D3DKMTCreateSynchronizationObject,
    NtGdiDdDDICreateSynchronizationObject2 as D3DKMTCreateSynchronizationObject2,
    NtGdiDdDDIDestroyAllocation as D3DKMTDestroyAllocation,
    NtGdiDdDDIDestroyAllocation2 as D3DKMTDestroyAllocation2,
    NtGdiDdDDIDestroyDevice as D3DKMTDestroyDevice,
    NtGdiDdDDIDestroySynchronizationObject as D3DKMTDestroySynchronizationObject,
    NtGdiDdDDIEscape as D3DKMTEscape,
    NtGdiDdDDIOpenKeyedMutexFromNtHandle as D3DKMTOpenKeyedMutexFromNtHandle,
    NtGdiDdDDIOpenNtHandleFromName as D3DKMTOpenNtHandleFromName,
    NtGdiDdDDIOpenResource as D3DKMTOpenResource,
    NtGdiDdDDIOpenResource2 as D3DKMTOpenResource2,
    NtGdiDdDDIOpenResourceFromNtHandle as D3DKMTOpenResourceFromNtHandle,
    NtGdiDdDDIOpenSyncObjectFromNtHandle as D3DKMTOpenSyncObjectFromNtHandle,
    NtGdiDdDDIOpenSyncObjectFromNtHandle2 as D3DKMTOpenSyncObjectFromNtHandle2,
    NtGdiDdDDIOpenSyncObjectNtHandleFromName as D3DKMTOpenSyncObjectNtHandleFromName,
    NtGdiDdDDIOpenSynchronizationObject as D3DKMTOpenSynchronizationObject,
    NtGdiDdDDIQueryResourceInfo as D3DKMTQueryResourceInfo,
    NtGdiDdDDIQueryResourceInfoFromNtHandle as D3DKMTQueryResourceInfoFromNtHandle,
    NtGdiDdDDIQueryStatistics as D3DKMTQueryStatistics,
    NtGdiDdDDIQueryVideoMemoryInfo as D3DKMTQueryVideoMemoryInfo,
    NtGdiDdDDISetQueuedLimit as D3DKMTSetQueuedLimit,
    NtGdiDdDDISetVidPnSourceOwner as D3DKMTSetVidPnSourceOwner,
    NtGdiDdDDIShareObjects as D3DKMTShareObjects,
    NtGdiDdDDISignalSynchronizationObjectFromCpu as D3DKMTSignalSynchronizationObjectFromCpu,
    NtGdiDdDDIWaitForSynchronizationObjectFromCpu as D3DKMTWaitForSynchronizationObjectFromCpu,
    NtGdiDdDDICheckOcclusion as D3DKMTCheckOcclusion,
    NtGdiDdDDICheckVidPnExclusiveOwnership as D3DKMTCheckVidPnExclusiveOwnership,
    NtGdiDdDDICloseAdapter as D3DKMTCloseAdapter, NtGdiDdDDIEnumAdapters as D3DKMTEnumAdapters,
    NtGdiDdDDIEnumAdapters2 as D3DKMTEnumAdapters2,
    NtGdiDdDDIOpenAdapterFromDeviceName as D3DKMTOpenAdapterFromDeviceName,
    NtGdiDdDDIOpenAdapterFromHdc as D3DKMTOpenAdapterFromHdc,
    NtGdiDdDDIOpenAdapterFromLuid as D3DKMTOpenAdapterFromLuid,
    NtGdiDdDDIQueryAdapterInfo as D3DKMTQueryAdapterInfo,
    NtGdiDdDDIAcquireKeyedMutex as D3DKMTAcquireKeyedMutex,
    NtGdiDdDDIAcquireKeyedMutex2 as D3DKMTAcquireKeyedMutex2,
    NtGdiDdDDICreateKeyedMutex as D3DKMTCreateKeyedMutex,
    NtGdiDdDDICreateKeyedMutex2 as D3DKMTCreateKeyedMutex2,
    NtGdiDdDDIDestroyKeyedMutex as D3DKMTDestroyKeyedMutex,
    NtGdiDdDDIOpenKeyedMutex as D3DKMTOpenKeyedMutex,
    NtGdiDdDDIOpenKeyedMutex2 as D3DKMTOpenKeyedMutex2,
    NtGdiDdDDIReleaseKeyedMutex as D3DKMTReleaseKeyedMutex,
    NtGdiDdDDIReleaseKeyedMutex2 as D3DKMTReleaseKeyedMutex2,
    adapter::open_adapter_from_gdi_display_name as D3DKMTOpenAdapterFromGdiDisplayName,
};

// @exports GetMetaFileBitsEx SetMetaFileBitsEx DeleteMetaFile GetMetaFileA GetMetaFileW
// @exports CopyMetaFileA CopyMetaFileW EnumMetaFile PlayMetaFile PlayMetaFileRecord
// @exports GdiIsMetaFileDC GdiIsPlayMetafileDC
pub use wmf::{
    GetMetaFileBitsEx, SetMetaFileBitsEx, DeleteMetaFile, GetMetaFileA, GetMetaFileW,
    CopyMetaFileA, CopyMetaFileW, EnumMetaFile, PlayMetaFile, PlayMetaFileRecord,
    GdiIsMetaFileDC, GdiIsPlayMetafileDC,
};
pub(crate) use wmf::metafile_bits;

mod pattern;
// @exports CreatePatternBrush CreateDIBPatternBrush CreateDIBPatternBrushPt
pub use pattern::{CreatePatternBrush, CreateDIBPatternBrush, CreateDIBPatternBrushPt};
pub(crate) use pattern::{create_dib_brush, icm_brush_info};

mod pen;
// @exports ExtCreatePen EnumObjects
pub use pen::{ExtCreatePen, EnumObjects};
pub(crate) use pen::ext_create_pen;

mod palette;
// @exports SetMagicColors UpdateColors
// @exports CreatePalette CreateHalftonePalette SelectPalette RealizePalette UnrealizeObject
// @exports ColorCorrectPalette GetPaletteEntries SetPaletteEntries ResizePalette AnimatePalette GetNearestPaletteIndex
// @exports GetNearestColor GetSystemPaletteEntries GetSystemPaletteUse SetSystemPaletteUse
// @exports GetDIBColorTable SetDIBColorTable
pub use palette::*;

mod text;
pub(super) use text::character_list_widths;
// @exports GetTextCharacterExtra SetTextCharacterExtra GetTextFaceW GetTextFaceA
// @exports GetCharWidth32W GetCharWidth32A GetCharWidthW GetCharWidthA
// @exports GetCharWidthFloatW GetCharWidthFloatA GetTextExtentExPointW GetTextExtentExPointA
// @exports ExtTextOutA ExtTextOutW
// @exports GetGlyphIndicesW GetGlyphIndicesA GetCharWidthI GetTextExtentExPointI GetTextExtentPointI
pub use text::{
    GetTextCharacterExtra, SetTextCharacterExtra, GetTextFaceW, GetTextFaceA,
    GetCharWidth32W, GetCharWidth32A, GetCharWidthW, GetCharWidthA,
    GetCharWidthFloatW, GetCharWidthFloatA, GetTextExtentExPointW, GetTextExtentExPointA,
    ExtTextOutA, ExtTextOutW,
    GetGlyphIndicesW, GetGlyphIndicesA, GetCharWidthI, GetTextExtentExPointI, GetTextExtentPointI,
};

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const CLR_INVALID: u32 = 0xFFFF_FFFF;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

// Stock object indices
const WHITE_BRUSH: u32 = 0;
const LTGRAY_BRUSH: u32 = 1;
const GRAY_BRUSH: u32 = 2;
const DKGRAY_BRUSH: u32 = 3;
const BLACK_BRUSH: u32 = 4;
const NULL_BRUSH: u32 = 5;
const WHITE_PEN: u32 = 6;
const BLACK_PEN: u32 = 7;
const NULL_PEN: u32 = 8;
const OEM_FIXED_FONT: u32 = 10;
const ANSI_FIXED_FONT: u32 = 11;
const ANSI_VAR_FONT: u32 = 12;
const SYSTEM_FONT: u32 = 13;
const DEVICE_DEFAULT_FONT: u32 = 14;
const DEFAULT_PALETTE: u32 = 15;
const SYSTEM_FIXED_FONT: u32 = 16;
const DEFAULT_GUI_FONT: u32 = 17;
const DC_BRUSH: u32 = 18;
const DC_PEN: u32 = 19;
/// Internal sentinel stock handle representing a memory DC's default 1x1 bitmap.
const DEFAULT_STOCK_BITMAP: u32 = 20;

// Brush / Pen styles
const BS_SOLID: u32 = 0;
const BS_NULL: u32 = 1;
const BS_HATCHED: u32 = 2;
const PS_SOLID: u32 = 0;
const PS_NULL: u32 = 5;

const HS_HORIZONTAL: usize = 0;
const HS_VERTICAL: usize = 1;
const HS_FDIAGONAL: usize = 2;
const HS_BDIAGONAL: usize = 3;
const HS_CROSS: usize = 4;
const HS_DIAGCROSS: usize = 5;

const AC_SRC_OVER: u8 = 0x00;
const AC_SRC_ALPHA: u8 = 0x01;

// GDI raster operations (ROPs)
const BLACKNESS: u32 = 0x0000_0042;
const NOTSRCCOPY: u32 = 0x0033_0008;
const DSTINVERT: u32 = 0x0055_0009;
const PATINVERT: u32 = 0x005A_0049;
const SRCINVERT: u32 = 0x0066_0046;
const SRCAND: u32 = 0x0088_00C6;
const SRCCOPY: u32 = 0x00CC_0020;
const SRCPAINT: u32 = 0x00EE_0086;
const PATCOPY: u32 = 0x00F0_0021;
const WHITENESS: u32 = 0x00FF_0062;

// GetObjectType return values
const OBJ_PEN: u32 = 1;
const OBJ_BRUSH: u32 = 2;
const OBJ_DC: u32 = 3;
const OBJ_PAL: u32 = 5;
const OBJ_FONT: u32 = 6;
const OBJ_BITMAP: u32 = 7;
const OBJ_REGION: u32 = 8;
const OBJ_METAFILE: u32 = 9;
const OBJ_MEMDC: u32 = 10;
const OBJ_EXTPEN: u32 = 11;

// Region complexity & combine mode constants (wingdi.h)
const RGN_ERROR: i32 = 0;
const NULLREGION: i32 = 1;
const SIMPLEREGION: i32 = 2;
const COMPLEXREGION: i32 = 3;

const RGN_AND: i32 = 1;
const RGN_OR: i32 = 2;
const RGN_XOR: i32 = 3;
const RGN_DIFF: i32 = 4;
const RGN_COPY: i32 = 5;

// Graphics mode / world transform / mapping mode constants (wingdi.h)
const GM_COMPATIBLE: i32 = 1;
const GM_ADVANCED: i32 = 2;

const MWT_IDENTITY: u32 = 1;
const MWT_LEFTMULTIPLY: u32 = 2;
const MWT_RIGHTMULTIPLY: u32 = 3;
const MWT_SET: u32 = 4;

const MM_TEXT: i32 = 1;
const MM_LOMETRIC: i32 = 2;
const MM_HIMETRIC: i32 = 3;
const MM_LOENGLISH: i32 = 4;
const MM_HIENGLISH: i32 = 5;
const MM_TWIPS: i32 = 6;
const MM_ISOTROPIC: i32 = 7;
const MM_ANISOTROPIC: i32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GdiRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
const _: () = assert!(std::mem::size_of::<GdiRect>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}
const _: () = assert!(std::mem::size_of::<POINT>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XFORM {
    pub eM11: f32,
    pub eM12: f32,
    pub eM21: f32,
    pub eM22: f32,
    pub eDx: f32,
    pub eDy: f32,
}
const _: () = assert!(std::mem::size_of::<XFORM>() == 24);

impl XFORM {
    const fn identity() -> Self {
        Self { eM11: 1.0, eM12: 0.0, eM21: 0.0, eM22: 1.0, eDx: 0.0, eDy: 0.0 }
    }

    fn is_identity(&self) -> bool {
        self.eM11 == 1.0
            && self.eM12 == 0.0
            && self.eM21 == 0.0
            && self.eM22 == 1.0
            && self.eDx == 0.0
            && self.eDy == 0.0
    }

    fn is_finite(&self) -> bool {
        [self.eM11, self.eM12, self.eM21, self.eM22, self.eDx, self.eDy]
            .into_iter()
            .all(f32::is_finite)
    }

    fn combine(lhs: &Self, rhs: &Self) -> Option<Self> {
        let out = Self {
            eM11: lhs.eM11 * rhs.eM11 + lhs.eM12 * rhs.eM21,
            eM12: lhs.eM11 * rhs.eM12 + lhs.eM12 * rhs.eM22,
            eM21: lhs.eM21 * rhs.eM11 + lhs.eM22 * rhs.eM21,
            eM22: lhs.eM21 * rhs.eM12 + lhs.eM22 * rhs.eM22,
            eDx: lhs.eDx * rhs.eM11 + lhs.eDy * rhs.eM21 + rhs.eDx,
            eDy: lhs.eDx * rhs.eM12 + lhs.eDy * rhs.eM22 + rhs.eDy,
        };
        out.is_finite().then_some(out)
    }

    // Based on Wine 11.23 dlls/win32u/dc.c (LGPL-2.1-or-later)
    fn invert(&self) -> Option<Self> {
        let det = (self.eM11 as f64) * (self.eM22 as f64) - (self.eM12 as f64) * (self.eM21 as f64);
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let m11 = (self.eM22 as f64) / det;
        let m12 = -(self.eM12 as f64) / det;
        let m21 = -(self.eM21 as f64) / det;
        let m22 = (self.eM11 as f64) / det;
        let dx = -(self.eDx as f64) * m11 - (self.eDy as f64) * m21;
        let dy = -(self.eDx as f64) * m12 - (self.eDy as f64) * m22;
        let inverse = Self {
            eM11: m11 as f32,
            eM12: m12 as f32,
            eM21: m21 as f32,
            eM22: m22 as f32,
            eDx: dx as f32,
            eDy: dy as f32,
        };
        inverse.is_finite().then_some(inverse)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TEXTMETRICA {
    pub tmHeight: i32,
    pub tmAscent: i32,
    pub tmDescent: i32,
    pub tmInternalLeading: i32,
    pub tmExternalLeading: i32,
    pub tmAveCharWidth: i32,
    pub tmMaxCharWidth: i32,
    pub tmWeight: i32,
    pub tmOverhang: i32,
    pub tmDigitizedAspectX: i32,
    pub tmDigitizedAspectY: i32,
    pub tmFirstChar: u8,
    pub tmLastChar: u8,
    pub tmDefaultChar: u8,
    pub tmBreakChar: u8,
    pub tmItalic: u8,
    pub tmUnderlined: u8,
    pub tmStruckOut: u8,
    pub tmPitchAndFamily: u8,
    pub tmCharSet: u8,
}
const _: () = assert!(std::mem::size_of::<TEXTMETRICA>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TEXTMETRICW {
    pub tmHeight: i32,
    pub tmAscent: i32,
    pub tmDescent: i32,
    pub tmInternalLeading: i32,
    pub tmExternalLeading: i32,
    pub tmAveCharWidth: i32,
    pub tmMaxCharWidth: i32,
    pub tmWeight: i32,
    pub tmOverhang: i32,
    pub tmDigitizedAspectX: i32,
    pub tmDigitizedAspectY: i32,
    pub tmFirstChar: u16,
    pub tmLastChar: u16,
    pub tmDefaultChar: u16,
    pub tmBreakChar: u16,
    pub tmItalic: u8,
    pub tmUnderlined: u8,
    pub tmStruckOut: u8,
    pub tmPitchAndFamily: u8,
    pub tmCharSet: u8,
}
const _: () = assert!(std::mem::size_of::<TEXTMETRICW>() == 60);

/// Y-X-banded GDI region representation (sorted non-overlapping horizontal bands with coalescing).
// Based on Wine 11.23 dlls/win32u/region.c (LGPL-2.1-or-later)
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RegionData {
    pub(crate) rects: Vec<GdiRect>,
    pub(crate) extents: GdiRect,
}

impl RegionData {
    pub(crate) fn empty() -> Self {
        Self { rects: Vec::new(), extents: GdiRect::default() }
    }

    pub(crate) fn from_rect(l: i32, t: i32, r: i32, b: i32) -> Self {
        let (left, right) = if l <= r { (l, r) } else { (r, l) };
        let (top, bottom) = if t <= b { (t, b) } else { (b, t) };
        if left == right || top == bottom {
            return Self::empty();
        }
        let rect = GdiRect { left, top, right, bottom };
        Self { rects: vec![rect], extents: rect }
    }

    fn from_ellipse(l: i32, t: i32, r: i32, b: i32) -> Option<Self> {
        let (left, right) = if l <= r { (l, r) } else { (r, l) };
        let (top, bottom) = if t <= b { (t, b) } else { (b, t) };
        // Windows CreateEllipticRgn excludes the bottom-right pixel row/col like GDI ellipses.
        let w = right.checked_sub(left)?.saturating_sub(1);
        let h = bottom.checked_sub(top)?.saturating_sub(1);
        if w <= 0 || h <= 0 {
            return Some(Self::empty());
        }
        let rx = w as f64 * 0.5;
        let ry = h as f64 * 0.5;
        let cx = left as f64 + rx;
        let cy = top as f64 + ry;
        if h > 1 << 22 { return None; }
        let mut reg = Self::empty();
        let mut prev_band = 0usize;
        for y in top..(top + h) {
            let dy = (y as f64 + 0.5) - cy;
            let norm = 1.0 - (dy * dy) / (ry * ry);
            if norm <= 0.0 {
                continue;
            }
            let dx = rx * norm.sqrt();
            let x0 = (cx - dx).round() as i32;
            let x1 = (cx + dx).round() as i32;
            if x0 < x1 {
                let cur_band = reg.rects.len();
                if cur_band >= Self::MAX_RECTS { return None; }
                reg.rects.try_reserve(1).ok()?;
                reg.rects.push(GdiRect { left: x0, top: y, right: x1, bottom: y + 1 });
                prev_band = Self::coalesce(&mut reg.rects, prev_band, cur_band);
            }
        }
        reg.recompute_extents();
        Some(reg)
    }

    fn from_round_rect(l: i32, t: i32, r: i32, b: i32, cw: i32, ch: i32) -> Option<Self> {
        let (left, right) = if l <= r { (l, r) } else { (r, l) };
        let (top, bottom) = if t <= b { (t, b) } else { (b, t) };
        let w = right.checked_sub(left)?.saturating_sub(1);
        let h = bottom.checked_sub(top)?.saturating_sub(1);
        if w <= 0 || h <= 0 {
            return Some(Self::empty());
        }
        let ew = cw.saturating_abs().min(w);
        let eh = ch.saturating_abs().min(h);
        if ew <= 1 || eh <= 1 {
            return Some(Self::from_rect(left, top, left + w, top + h));
        }
        let rx = ew as f64 * 0.5;
        let ry = eh as f64 * 0.5;
        if h > 1 << 22 { return None; }
        let mut reg = Self::empty();
        let mut prev_band = 0usize;
        for y in top..(top + h) {
            let ym = y as f64 + 0.5;
            let inset = if ym < top as f64 + ry {
                let dy = (top as f64 + ry) - ym;
                let t2 = (1.0 - (dy * dy) / (ry * ry)).max(0.0);
                rx - rx * t2.sqrt()
            } else if ym > (top + h) as f64 - ry {
                let dy = ym - ((top + h) as f64 - ry);
                let t2 = (1.0 - (dy * dy) / (ry * ry)).max(0.0);
                rx - rx * t2.sqrt()
            } else {
                0.0
            };
            let x0 = (left as f64 + inset).round() as i32;
            let x1 = ((left + w) as f64 - inset).round() as i32;
            if x0 < x1 {
                let cur_band = reg.rects.len();
                if cur_band >= Self::MAX_RECTS { return None; }
                reg.rects.try_reserve(1).ok()?;
                reg.rects.push(GdiRect { left: x0, top: y, right: x1, bottom: y + 1 });
                prev_band = Self::coalesce(&mut reg.rects, prev_band, cur_band);
            }
        }
        reg.recompute_extents();
        Some(reg)
    }

    pub(crate) fn complexity(&self) -> i32 {
        match self.rects.len() {
            0 => NULLREGION,
            1 => SIMPLEREGION,
            _ => COMPLEXREGION,
        }
    }

    fn recompute_extents(&mut self) {
        if self.rects.is_empty() {
            self.extents = GdiRect::default();
            return;
        }
        let mut l = i32::MAX;
        let mut r = i32::MIN;
        let t = self.rects[0].top;
        let b = self.rects.last().unwrap().bottom;
        for rc in &self.rects {
            if rc.left < l { l = rc.left; }
            if rc.right > r { r = rc.right; }
        }
        self.extents = GdiRect { left: l, top: t, right: r, bottom: b };
    }

    pub(crate) fn offset(&mut self, dx: i32, dy: i32) {
        if self.rects.is_empty() || (dx == 0 && dy == 0) {
            return;
        }
        for rc in &mut self.rects {
            rc.left = rc.left.wrapping_add(dx);
            rc.right = rc.right.wrapping_add(dx);
            rc.top = rc.top.wrapping_add(dy);
            rc.bottom = rc.bottom.wrapping_add(dy);
        }
        self.extents.left = self.extents.left.wrapping_add(dx);
        self.extents.right = self.extents.right.wrapping_add(dx);
        self.extents.top = self.extents.top.wrapping_add(dy);
        self.extents.bottom = self.extents.bottom.wrapping_add(dy);
    }

    pub(crate) fn pt_in_region(&self, x: i32, y: i32) -> bool {
        if self.rects.is_empty()
            || x < self.extents.left
            || x >= self.extents.right
            || y < self.extents.top
            || y >= self.extents.bottom
        {
            return false;
        }
        // Bands are Y-sorted and non-overlapping. Within each band,
        // right edges increase monotonically with X.
        let index = self.rects.partition_point(|rc| {
            rc.bottom <= y || (rc.top <= y && rc.right <= x)
        });
        self.rects.get(index).is_some_and(|rc| rc.top <= y && rc.left <= x)
    }

    pub(crate) fn rect_in_region(&self, rc: &GdiRect) -> bool {
        let (l, r) = if rc.left <= rc.right { (rc.left, rc.right) } else { (rc.right, rc.left) };
        let (t, b) = if rc.top <= rc.bottom { (rc.top, rc.bottom) } else { (rc.bottom, rc.top) };
        if l >= r || t >= b || self.rects.is_empty() {
            return false;
        }
        if r <= self.extents.left || l >= self.extents.right || b <= self.extents.top || t >= self.extents.bottom {
            return false;
        }
        for band in &self.rects {
            if band.top >= b {
                break;
            }
            if band.bottom > t && band.left < r && band.right > l {
                return true;
            }
        }
        false
    }

    /// Coalesces the band starting at `cur_start` into the previous band at `prev_start` if their
    /// Y boundaries touch and X intervals are identical.
    // Based on Wine 11.23 dlls/win32u/region.c REGION_Coalesce (LGPL-2.1-or-later)
    fn coalesce(rects: &mut Vec<GdiRect>, prev_start: usize, cur_start: usize) -> usize {
        if cur_start <= prev_start || cur_start >= rects.len() {
            return cur_start;
        }
        let prev_len = cur_start - prev_start;
        let band_top = rects[cur_start].top;
        let mut cur_len = 0usize;
        while cur_start + cur_len < rects.len() && rects[cur_start + cur_len].top == band_top {
            cur_len += 1;
        }
        if cur_len == prev_len && cur_len > 0 && rects[prev_start].bottom == rects[cur_start].top {
            let mut same = true;
            for i in 0..prev_len {
                if rects[prev_start + i].left != rects[cur_start + i].left
                    || rects[prev_start + i].right != rects[cur_start + i].right
                {
                    same = false;
                    break;
                }
            }
            if same {
                let new_bot = rects[cur_start].bottom;
                for i in 0..prev_len {
                    rects[prev_start + i].bottom = new_bot;
                }
                rects.drain(cur_start..cur_start + cur_len);
                return prev_start;
            }
        }
        cur_start
    }

    /// Band-sweep boolean operation over two Y-X-banded regions (`REGION_RegionOp`).
    // Based on Wine 11.23 dlls/win32u/region.c (LGPL-2.1-or-later)
    const MAX_RECTS: usize = 1 << 20;

    // A vertical stripe region intersected with horizontal stripes can grow
    // quadratically despite small inputs. Each band emits at most one result
    // interval per input interval. Bound revisits as well as retained storage.
    fn region_op(
        reg1: &Self,
        reg2: &Self,
        overlap_fn: fn(&mut Vec<GdiRect>, &[GdiRect], &[GdiRect], i32, i32),
        non_o1: Option<fn(&mut Vec<GdiRect>, &[GdiRect], i32, i32)>,
        non_o2: Option<fn(&mut Vec<GdiRect>, &[GdiRect], i32, i32)>,
    ) -> Option<Self> {
        let r1 = &reg1.rects;
        let r2 = &reg2.rects;
        let mut out = Vec::new();
        let mut remaining = 1usize << 25;
        let mut prepare = |out: &mut Vec<GdiRect>, n: usize| -> Option<()> {
            remaining = remaining.checked_sub(n)?;
            if out.len() > Self::MAX_RECTS || n > 2 * Self::MAX_RECTS { return None; }
            out.try_reserve(n).ok()
        };
        let mut i1 = 0usize;
        let mut i2 = 0usize;
        let mut ybot = reg1.extents.top.min(reg2.extents.top);
        let mut prev_band = 0usize;

        while i1 < r1.len() && i2 < r2.len() {
            let mut b1_end = i1 + 1;
            while b1_end < r1.len() && r1[b1_end].top == r1[i1].top {
                b1_end += 1;
            }
            let mut b2_end = i2 + 1;
            while b2_end < r2.len() && r2[b2_end].top == r2[i2].top {
                b2_end += 1;
            }

            let cur_band = out.len();
            let ytop = if r1[i1].top < r2[i2].top {
                let top = r1[i1].top.max(ybot);
                let bot = r1[i1].bottom.min(r2[i2].top);
                if top < bot {
                    if let Some(f) = non_o1 {
                        prepare(&mut out, b1_end - i1)?;
                        f(&mut out, &r1[i1..b1_end], top, bot);
                    }
                }
                r2[i2].top
            } else if r2[i2].top < r1[i1].top {
                let top = r2[i2].top.max(ybot);
                let bot = r2[i2].bottom.min(r1[i1].top);
                if top < bot {
                    if let Some(f) = non_o2 {
                        prepare(&mut out, b2_end - i2)?;
                        f(&mut out, &r2[i2..b2_end], top, bot);
                    }
                }
                r1[i1].top
            } else {
                r1[i1].top
            };
            if out.len() != cur_band {
                prev_band = Self::coalesce(&mut out, prev_band, cur_band);
            }

            ybot = r1[i1].bottom.min(r2[i2].bottom);
            let cur_band = out.len();
            if ybot > ytop {
                prepare(&mut out, b1_end - i1 + (b2_end - i2))?;
                overlap_fn(&mut out, &r1[i1..b1_end], &r2[i2..b2_end], ytop, ybot);
            }
            if out.len() != cur_band {
                prev_band = Self::coalesce(&mut out, prev_band, cur_band);
            }

            if r1[i1].bottom == ybot {
                i1 = b1_end;
            }
            if r2[i2].bottom == ybot {
                i2 = b2_end;
            }
        }

        if i1 < r1.len() {
            if let Some(f) = non_o1 {
                while i1 < r1.len() {
                    let mut b1_end = i1 + 1;
                    while b1_end < r1.len() && r1[b1_end].top == r1[i1].top {
                        b1_end += 1;
                    }
                    let cur_band = out.len();
                    let top = r1[i1].top.max(ybot);
                    if top < r1[i1].bottom {
                        prepare(&mut out, b1_end - i1)?;
                        f(&mut out, &r1[i1..b1_end], top, r1[i1].bottom);
                    }
                    if out.len() != cur_band {
                        prev_band = Self::coalesce(&mut out, prev_band, cur_band);
                    }
                    i1 = b1_end;
                }
            }
        } else if i2 < r2.len() {
            if let Some(f) = non_o2 {
                while i2 < r2.len() {
                    let mut b2_end = i2 + 1;
                    while b2_end < r2.len() && r2[b2_end].top == r2[i2].top {
                        b2_end += 1;
                    }
                    let cur_band = out.len();
                    let top = r2[i2].top.max(ybot);
                    if top < r2[i2].bottom {
                        prepare(&mut out, b2_end - i2)?;
                        f(&mut out, &r2[i2..b2_end], top, r2[i2].bottom);
                    }
                    if out.len() != cur_band {
                        prev_band = Self::coalesce(&mut out, prev_band, cur_band);
                    }
                    i2 = b2_end;
                }
            }
        }

        if out.len() > Self::MAX_RECTS { return None; }
        let mut res = Self { rects: out, extents: GdiRect::default() };
        res.recompute_extents();
        Some(res)
    }

    fn copy_band(out: &mut Vec<GdiRect>, band: &[GdiRect], top: i32, bottom: i32) {
        for r in band {
            out.push(GdiRect { left: r.left, top, right: r.right, bottom });
        }
    }

    fn intersect_band(out: &mut Vec<GdiRect>, b1: &[GdiRect], b2: &[GdiRect], top: i32, bottom: i32) {
        let (mut i1, mut i2) = (0usize, 0usize);
        while i1 < b1.len() && i2 < b2.len() {
            let l = b1[i1].left.max(b2[i2].left);
            let r = b1[i1].right.min(b2[i2].right);
            if l < r {
                out.push(GdiRect { left: l, top, right: r, bottom });
            }
            if b1[i1].right < b2[i2].right {
                i1 += 1;
            } else if b2[i2].right < b1[i1].right {
                i2 += 1;
            } else {
                i1 += 1;
                i2 += 1;
            }
        }
    }

    fn union_band(out: &mut Vec<GdiRect>, b1: &[GdiRect], b2: &[GdiRect], top: i32, bottom: i32) {
        let merge = |out: &mut Vec<GdiRect>, r: &GdiRect| {
            if let Some(last) = out.last_mut() {
                if last.top == top && last.bottom == bottom && last.right >= r.left {
                    if last.right < r.right {
                        last.right = r.right;
                    }
                    return;
                }
            }
            out.push(GdiRect { left: r.left, top, right: r.right, bottom });
        };
        let (mut i1, mut i2) = (0usize, 0usize);
        while i1 < b1.len() && i2 < b2.len() {
            if b1[i1].left < b2[i2].left {
                merge(out, &b1[i1]);
                i1 += 1;
            } else {
                merge(out, &b2[i2]);
                i2 += 1;
            }
        }
        while i1 < b1.len() {
            merge(out, &b1[i1]);
            i1 += 1;
        }
        while i2 < b2.len() {
            merge(out, &b2[i2]);
            i2 += 1;
        }
    }

    fn subtract_band(out: &mut Vec<GdiRect>, b1: &[GdiRect], b2: &[GdiRect], top: i32, bottom: i32) {
        if b1.is_empty() {
            return;
        }
        let (mut i1, mut i2) = (0usize, 0usize);
        let mut left = b1[0].left;
        while i1 < b1.len() && i2 < b2.len() {
            if b2[i2].right <= left {
                i2 += 1;
            } else if b2[i2].left <= left {
                left = b2[i2].right;
                if left >= b1[i1].right {
                    i1 += 1;
                    if i1 < b1.len() {
                        left = b1[i1].left;
                    }
                } else {
                    i2 += 1;
                }
            } else if b2[i2].left < b1[i1].right {
                out.push(GdiRect { left, top, right: b2[i2].left, bottom });
                left = b2[i2].right;
                if left >= b1[i1].right {
                    i1 += 1;
                    if i1 < b1.len() {
                        left = b1[i1].left;
                    }
                } else {
                    i2 += 1;
                }
            } else {
                if b1[i1].right > left {
                    out.push(GdiRect { left, top, right: b1[i1].right, bottom });
                }
                i1 += 1;
                if i1 < b1.len() {
                    left = b1[i1].left;
                }
            }
        }
        while i1 < b1.len() {
            if b1[i1].right > left {
                out.push(GdiRect { left, top, right: b1[i1].right, bottom });
            }
            i1 += 1;
            if i1 < b1.len() {
                left = b1[i1].left;
            }
        }
    }

    fn try_clone_bands(&self) -> Option<Self> {
        if self.rects.len() > Self::MAX_RECTS { return None; }
        let mut rects = Vec::new();
        rects.try_reserve_exact(self.rects.len()).ok()?;
        rects.extend_from_slice(&self.rects);
        Some(Self { rects, extents: self.extents })
    }

    pub(crate) fn intersect(a: &Self, b: &Self) -> Option<Self> {
        if a.rects.is_empty()
            || b.rects.is_empty()
            || a.extents.right <= b.extents.left
            || b.extents.right <= a.extents.left
            || a.extents.bottom <= b.extents.top
            || b.extents.bottom <= a.extents.top
        {
            return Some(Self::empty());
        }
        Self::region_op(a, b, Self::intersect_band, None, None)
    }

    pub(crate) fn union(a: &Self, b: &Self) -> Option<Self> {
        if a.rects.is_empty() {
            return b.try_clone_bands();
        }
        if b.rects.is_empty() {
            return a.try_clone_bands();
        }
        Self::region_op(a, b, Self::union_band, Some(Self::copy_band), Some(Self::copy_band))
    }

    pub(crate) fn subtract(a: &Self, b: &Self) -> Option<Self> {
        if a.rects.is_empty() {
            return Some(Self::empty());
        }
        if b.rects.is_empty()
            || a.extents.right <= b.extents.left
            || b.extents.right <= a.extents.left
            || a.extents.bottom <= b.extents.top
            || b.extents.bottom <= a.extents.top
        {
            return a.try_clone_bands();
        }
        Self::region_op(a, b, Self::subtract_band, Some(Self::copy_band), None)
    }

    pub(crate) fn xor(a: &Self, b: &Self) -> Option<Self> {
        let ab = Self::subtract(a, b)?;
        let ba = Self::subtract(b, a)?;
        Self::union(&ab, &ba)
    }
}

// LOGFONT pitch bits
const FIXED_PITCH: u8 = 1;

#[derive(Clone, Debug)]
struct FontData {
    private_face: Option<font_extensions::FontBinding>,
    design: Vec<i32>,
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strike_out: u8,
    charset: u8,
    out_precision: u8,
    clip_precision: u8,
    quality: u8,
    pitch_and_family: u8,
    face: String,
}

impl FontData {
    fn is_monospace(&self) -> bool {
        if (self.pitch_and_family & 0x03) == FIXED_PITCH {
            return true;
        }
        let lower = self.face.to_ascii_lowercase();
        lower.contains("courier")
            || lower.contains("consolas")
            || lower.contains("mono")
            || lower.contains("fixed")
            || lower.contains("terminal")
            || lower.contains("menlo")
    }
}

#[derive(Clone, Debug)]
struct BrushData {
    pattern: Option<Arc<pattern::Pattern>>,
    style: u32,
    color: u32,
    hatch: usize,
}

#[derive(Clone, Debug)]
struct PenData {
    extended: Option<pen::ExtendedPen>,
    style: u32,
    width: i32,
    color: u32,
}

/// Shared backing storage for a GDI bitmap so in-flight draw operations retain
/// ownership even if another thread unselects and deletes the bitmap concurrently
/// or tears down an external DXGI surface while a draw is in flight.
struct BitmapBuffer {
    bits_ptr: usize,
    /// True when `bits_ptr` is externally owned (e.g., a DXGI surface staging buffer)
    /// and must not be freed via `crate::heap::free` on drop.
    external_bits: bool,
    /// Optional owner handle (e.g., `Arc<MtlResource>`) keeping externally managed
    /// pixel memory alive for as long as any `Arc<BitmapBuffer>` clone is held.
    external_owner: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for BitmapBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitmapBuffer")
            .field("bits_ptr", &self.bits_ptr)
            .field("external_bits", &self.external_bits)
            .field("has_external_owner", &self.external_owner.is_some())
            .finish()
    }
}

impl BitmapBuffer {
    fn owned(bits_ptr: usize) -> Arc<Self> {
        Arc::new(Self {
            bits_ptr,
            external_bits: false,
            external_owner: None,
        })
    }

    fn external(
        bits_ptr: usize,
        external_owner: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            bits_ptr,
            external_bits: true,
            external_owner,
        })
    }
}

impl Drop for BitmapBuffer {
    fn drop(&mut self) {
        if self.bits_ptr != 0 && !self.external_bits {
            unsafe {
                crate::heap::free(self.bits_ptr as *mut std::ffi::c_void);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct BitmapData {
    dimension: (i32, i32),
    width: usize,
    height: usize,
    bpp: u16,
    planes: u16,
    top_down: bool,
    is_dib: bool,
    masks: Option<dib::Masks>,
    // Logical RGB values for indexed pixels. DIB sections own a snapshot
    // of their color table independently of the DC's current palette.
    colors: Arc<[u32]>,
    backing: Arc<BitmapBuffer>,
    stride: usize,
    byte_len: usize,
}

/// UXTHEME composited text requires a writable, top-down 32-bit DIB.
/// DIBSECTION always reports a positive height through GetObject.
pub(crate) fn is_top_down_dib32(bitmap: usize) -> bool {
    let objects = objs().lock().unwrap();
    matches!(objects.get(&bitmap), Some(Obj::Bitmap(bm))
        if bm.is_dib && bm.top_down && bm.bpp == 32 && bm.valid_pixels(true))
}

/// Keep the selected bitmap alive and serialize access with ordinary GDI
/// pixel operations. The closure must neither re-enter GDI nor retain bits.
pub(crate) fn with_bitmap_bits<R>(
    bitmap: usize,
    f: impl FnOnce(*mut u8, usize, usize) -> R,
) -> Option<R> {
    let objects = objs().lock().unwrap_or_else(|e| e.into_inner());
    let Obj::Bitmap(bm) = objects.get(&bitmap)? else { return None; };
    let bits = bm.bits_ptr() as *mut u8;
    if bits.is_null() || bm.byte_len == 0 || !bm.valid_pixels(true)
        || (bm.backing.external_bits && !guest_buffer(bits, bm.byte_len, true)) {
        return None;
    }
    Some(f(bits, bm.stride, bm.byte_len))
}

impl BitmapData {
    #[inline]
    fn bits_ptr(&self) -> usize {
        self.backing.bits_ptr
    }

    // Check the complete layout before starting a multi-row operation. The
    // caller holds the object lock (or a backing Arc) for the operation.
    fn valid_storage(&self, row: usize, write: bool) -> bool {
        if row == 0 || row > self.stride || self.height == 0 || self.bits_ptr() == 0 {
            return false;
        }
        let Some(end) = (self.height-1).checked_mul(self.stride).and_then(|n| n.checked_add(row))
            else { return false };
        end <= self.byte_len && (!self.backing.external_bits
            || (dx_bitmap::accessible(self) && guest_buffer(self.bits_ptr() as *const u8, end, write)))
    }

    fn valid_pixels(&self, write: bool) -> bool {
        self.width.checked_mul(self.bpp as usize)
            .is_some_and(|n| self.valid_storage(n.div_ceil(8), write))
    }

    fn overlaps(&self, ptr: *const u8, n: usize) -> bool {
        let a = self.bits_ptr();
        let b = ptr as usize;
        a < b.saturating_add(n) && b < a.saturating_add(self.byte_len)
    }

    fn row_offset(&self, y: usize) -> Option<usize> {
        if y >= self.height || self.bits_ptr() == 0 {
            return None;
        }
        let phys_row = if self.top_down { y } else { self.height - 1 - y };
        let off = phys_row.checked_mul(self.stride)?;
        (off < self.byte_len).then_some(off)
    }

    unsafe fn get_rgba(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        if x < 0 || y < 0 {
            return None;
        }
        let ux = x as usize;
        let uy = y as usize;
        if ux >= self.width || uy >= self.height {
            return None;
        }
        let row = self.row_offset(uy)?;
        let base = self.bits_ptr() as *const u8;
        if let Some(masks) = self.masks {
            let off = row + ux * (self.bpp as usize / 8);
            if off + self.bpp as usize / 8 > self.byte_len { return None; }
            let value = if self.bpp == 16 {
                base.add(off).cast::<u16>().read_unaligned() as u32
            } else {
                base.add(off).cast::<u32>().read_unaligned()
            };
            return Some(masks.unpack(value));
        }
        match self.bpp {
            32 => {
                let off = row + ux * 4;
                if off + 4 > self.byte_len {
                    return None;
                }
                let p = base.add(off);
                let b = p.read_unaligned();
                let g = p.add(1).read_unaligned();
                let r = p.add(2).read_unaligned();
                let a = p.add(3).read_unaligned();
                Some([r, g, b, a])
            }
            24 => {
                let off = row + ux * 3;
                if off + 3 > self.byte_len {
                    return None;
                }
                let p = base.add(off);
                let b = p.read_unaligned();
                let g = p.add(1).read_unaligned();
                let r = p.add(2).read_unaligned();
                Some([r, g, b, 0xFF])
            }
            16 => {
                let off = row + ux * 2;
                if off + 2 > self.byte_len {
                    return None;
                }
                let v = (base.add(off) as *const u16).read_unaligned();
                let r = (((v >> 10) & 0x1F) * 255 / 31) as u8;
                let g = (((v >> 5) & 0x1F) * 255 / 31) as u8;
                let b = ((v & 0x1F) * 255 / 31) as u8;
                Some([r, g, b, 0xFF])
            }
            1 | 4 | 8 => {
                let index = self.index_at(ux, uy)? as usize;
                self.colors.get(index).copied().map(colorref_to_rgba)
            }
            _ => None,
        }
    }

    unsafe fn set_rgba(&self, x: i32, y: i32, rgba: [u8; 4]) -> bool {
        if x < 0 || y < 0 {
            return false;
        }
        let ux = x as usize;
        let uy = y as usize;
        if ux >= self.width || uy >= self.height {
            return false;
        }
        let Some(row) = self.row_offset(uy) else {
            return false;
        };
        let base = self.bits_ptr() as *mut u8;
        if let Some(masks) = self.masks {
            let off = row + ux * (self.bpp as usize / 8);
            if off + self.bpp as usize / 8 > self.byte_len { return false; }
            let value = masks.pack(rgba);
            if self.bpp == 16 {
                base.add(off).cast::<u16>().write_unaligned(value as u16);
            } else {
                base.add(off).cast::<u32>().write_unaligned(value);
            }
            return true;
        }
        match self.bpp {
            32 => {
                let off = row + ux * 4;
                if off + 4 > self.byte_len {
                    return false;
                }
                let p = base.add(off);
                p.write_unaligned(rgba[2]);
                p.add(1).write_unaligned(rgba[1]);
                p.add(2).write_unaligned(rgba[0]);
                p.add(3).write_unaligned(rgba[3]);
                true
            }
            24 => {
                let off = row + ux * 3;
                if off + 3 > self.byte_len {
                    return false;
                }
                let p = base.add(off);
                p.write_unaligned(rgba[2]);
                p.add(1).write_unaligned(rgba[1]);
                p.add(2).write_unaligned(rgba[0]);
                true
            }
            16 => {
                let off = row + ux * 2;
                if off + 2 > self.byte_len {
                    return false;
                }
                let r5 = (rgba[0] as u16) >> 3;
                let g5 = (rgba[1] as u16) >> 3;
                let b5 = (rgba[2] as u16) >> 3;
                let v = (r5 << 10) | (g5 << 5) | b5;
                (base.add(off) as *mut u16).write_unaligned(v);
                true
            }
            1 | 4 | 8 if !self.colors.is_empty() => {
                let index = palette::nearest_index(&self.colors, rgba_to_colorref(rgba));
                self.set_index(ux, uy, index as u8)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
struct DcData {
    window: usize,
    // Transfer preparation belongs to this handle, outside SaveDC/RestoreDC.
    transfer_target: Option<u32>,
    window_peer: Option<dc_ext::WindowPeer>,
    display_source: Option<u32>,
    printer: Option<Arc<printer::Info>>,
    info_dc: bool,
    temp_info_dc: bool,
    meta: Option<Arc<emf::Recorder>>,
    gamma_ramp: Option<Box<[u16; 768]>>,
    private_gamma_ramp: Option<Box<[u16; 768]>>,
    print_queue: Option<Arc<Vec<u16>>>,
    abort_proc: usize,
    print_aborted: bool,
    starting: std::sync::Weak<std::sync::atomic::AtomicBool>,
    playing: std::sync::Weak<std::sync::atomic::AtomicBool>,
    // Preview transforms point to a physical DC. Compatible copies can share
    // its ICC profile, but must not keep the original target alive.
    lifetime: Arc<()>,
    state: DcState,
    saved: Vec<DcState>,
}

// Only logical state belongs to SaveDC. The device, its gamma ramp and the
// history stack itself are never copied into an individual saved level.
#[derive(Clone, Debug)]
struct DcState {
    path: Option<path::PathData>,
    current_pos: POINT,
    brush_org: POINT,
    brush_color: u32,
    pen_color: u32,
    arc_direction: i32,
    rop2: i32,
    poly_fill: i32,
    text_align: u32,
    char_extra: i32,
    break_extra: i32,
    break_rem: i32,
    mapper_flags: u32,
    rel_abs_mode: i32,
    miter_limit: f32,
    font_xform: Option<(f32, f32)>,
    layout: u32,
    layout_width: i32,
    bounds: bounds::Tracker,
    virtual_resolution: Option<(i32, i32, i32, i32)>,
    font: usize,
    bitmap: usize,
    palette: usize,
    icm: icm::State,
    brush: usize,
    pen: usize,
    text_color: u32,
    bk_color: u32,
    bk_mode: i32,
    stretch_blt_mode: i32,
    adjustment: Option<Arc<adjust::Adjustment>>,
    clip_rgn: Option<RegionData>,
    meta_rgn: Option<RegionData>,
    // The effective clip is their intersection while both are present.
    combined_clip: Option<RegionData>,
    drawing_locked: bool,
    drawing_lock_bypass: bool,
    // SYSRGN combines paint and acquisition restrictions. Neither belongs
    // to the application's restorable path or clipping state.
    paint_clip: Option<Arc<RegionData>>,
    acquisition_clip: Option<Arc<RegionData>>,
    visible_clip: Option<Arc<RegionData>>,
    visible_intersection: Option<RegionData>,
    graphics_mode: i32,
    map_mode: i32,
    wnd_org: (i32, i32),
    wnd_ext: (i32, i32),
    vport_org: (i32, i32),
    vport_ext: (i32, i32),
    world_xform: XFORM,
    world_to_vport: XFORM,
    vport_to_world: XFORM,
    vport_to_world_valid: bool,
}

impl std::ops::Deref for DcData {
    type Target = DcState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl std::ops::DerefMut for DcData {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl DcData {
    fn new(window: usize) -> Self {
        Self {
            window,
            transfer_target: None,
            window_peer: None,
            display_source: None,
            printer: None,
            info_dc: false,
            temp_info_dc: false,
            meta: None,
            gamma_ramp: None,
            private_gamma_ramp: None,
            print_queue: None,
            abort_proc: 0,
            print_aborted: false,
            starting: std::sync::Weak::new(),
            playing: std::sync::Weak::new(),
            lifetime: Arc::new(()),
            state: DcState::default(),
            saved: Vec::new(),
        }
    }
}

impl Default for DcState {
    fn default() -> Self {
        Self {
            path: None,
            current_pos: POINT::default(),
            brush_org: POINT::default(),
            brush_color: 0x00ff_ffff,
            pen_color: 0,
            arc_direction: 1, // AD_COUNTERCLOCKWISE
            poly_fill: 1, // ALTERNATE
            rop2: 13, // R2_COPYPEN
            char_extra: 0,
            break_extra: 0,
            break_rem: 0,
            mapper_flags: 0,
            rel_abs_mode: 1, // ABSOLUTE
            miter_limit: 10.0,
            font_xform: None,
            layout: 0,
            layout_width: 1,
            bounds: bounds::Tracker::default(),
            virtual_resolution: None,
            text_align: 0, // TA_LEFT | TA_TOP | TA_NOUPDATECP
            font: stock_handle(SYSTEM_FONT),
            bitmap: stock_handle(DEFAULT_STOCK_BITMAP),
            palette: stock_handle(DEFAULT_PALETTE),
            icm: icm::State::default(),
            brush: stock_handle(WHITE_BRUSH),
            pen: stock_handle(BLACK_PEN),
            text_color: 0x0000_0000,
            bk_color: 0x00FF_FFFF,
            bk_mode: 2, // OPAQUE
            stretch_blt_mode: 1, // BLACKONWHITE
            adjustment: None,
            clip_rgn: None,
            meta_rgn: None,
            combined_clip: None,
            drawing_locked: false,
            drawing_lock_bypass: false,
            paint_clip: None,
            acquisition_clip: None,
            visible_clip: None,
            visible_intersection: None,
            graphics_mode: GM_COMPATIBLE,
            map_mode: MM_TEXT,
            wnd_org: (0, 0),
            wnd_ext: (1, 1),
            vport_org: (0, 0),
            vport_ext: (1, 1),
            world_xform: XFORM::identity(),
            world_to_vport: XFORM::identity(),
            vport_to_world: XFORM::identity(),
            vport_to_world_valid: true,
        }
    }

}

impl DcState {
    fn map_point(xf: XFORM, pt: POINT) -> POINT {
        let (x, y) = (pt.x as f64, pt.y as f64);
        POINT {
            x: gdi_round(x * xf.eM11 as f64 + y * xf.eM21 as f64 + xf.eDx as f64),
            y: gdi_round(x * xf.eM12 as f64 + y * xf.eM22 as f64 + xf.eDy as f64),
        }
    }

    fn device_point(&self, pt: POINT) -> POINT {
        Self::map_point(self.world_to_vport, pt)
    }

    // A blit can mirror and scale independently on both axes, but a rotated
    // or sheared source would require a parallelogram transfer.
    fn device_transfer(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32, i32, i32)> {
        self.device_transfer_rop(x, y, w, h, 0)
    }

    fn device_transfer_rop(&self, x: i32, y: i32, w: i32, h: i32, rop: u32) -> Option<(i32, i32, i32, i32)> {
        let m = self.world_to_vport;
        if m.eM12 != 0.0 || m.eM21 != 0.0 {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return None;
        }
        let pt = self.device_point(POINT { x, y });
        let width = if m.eM11 == 1.0 { w } else {
            let end = gdi_round((x as f64 + w as f64) * m.eM11 as f64 + m.eDx as f64);
            end.saturating_sub(pt.x)
        };
        let height = if m.eM22 == 1.0 { h } else {
            let end = gdi_round((y as f64 + h as f64) * m.eM22 as f64 + m.eDy as f64);
            end.saturating_sub(pt.y)
        };
        if self.rtl() {
            // Point transforms address the rightmost pixel. Blit extents
            // use half-open edges, including when both DCs are mirrored.
            let right = pt.x.checked_add(1)?;
            if self.layout & 8 != 0 || rop & 0x8000_0000 != 0 {
                return Some((right.checked_add(width)?, pt.y, width.checked_neg()?, height));
            }
            return Some((right, pt.y, width, height));
        }
        Some((pt.x, pt.y, width, height))
    }

    fn device_edge(&self, pt: POINT) -> POINT {
        let mut edge = self.device_point(pt);
        if self.rtl() { edge.x = edge.x.saturating_add(1); }
        edge
    }

    fn mapped_clip(&self, l: i32, t: i32, r: i32, b: i32, bounds: GdiRect) -> Option<RegionData> {
        let p = [(l,t),(r,t),(r,b),(l,b)].map(|(x,y)| self.device_edge(POINT { x, y }));
        if self.world_to_vport.eM12 == 0.0 && self.world_to_vport.eM21 == 0.0 {
            Some(RegionData::from_rect(p[0].x, p[0].y, p[2].x, p[2].y))
        } else {
            RegionData::contours(&[p.to_vec()], true, Some(bounds))
        }
    }

    fn logical_bounds(&self, rc: GdiRect) -> Option<GdiRect> {
        if !self.vport_to_world_valid { return None; }
        if rc.left >= rc.right || rc.top >= rc.bottom { return Some(GdiRect::default()); }
        let p = [(rc.left,rc.top),(rc.right,rc.top),(rc.right,rc.bottom),(rc.left,rc.bottom)]
            .map(|(x,y)| Self::map_point(self.vport_to_world, POINT { x: x.saturating_sub(self.rtl() as i32), y }));
        Some(GdiRect {
            left: p.iter().map(|p| p.x).min()?,
            top: p.iter().map(|p| p.y).min()?,
            right: p.iter().map(|p| p.x).max()?,
            bottom: p.iter().map(|p| p.y).max()?,
        })
    }

    fn app_meta_clip(&self) -> Option<&RegionData> {
        self.combined_clip.as_ref().or(self.clip_rgn.as_ref()).or(self.meta_rgn.as_ref())
    }

    fn effective_clip(&self) -> Option<&RegionData> {
        if self.drawing_locked && !self.drawing_lock_bypass {
            static EMPTY: OnceLock<RegionData> = OnceLock::new();
            return Some(EMPTY.get_or_init(RegionData::empty));
        }
        self.visible_intersection.as_ref().or(self.visible_clip.as_deref()).or_else(|| self.app_meta_clip())
    }

    fn replace_visible_clip(
        &mut self, paint: Option<Arc<RegionData>>, acquisition: Option<Arc<RegionData>>,
    ) -> bool {
        let system = match (&paint, &acquisition) {
            (Some(a), Some(b)) => {
                let Some(result) = RegionData::intersect(a, b) else { return false; };
                Some(Arc::new(result))
            }
            _ => paint.clone().or_else(|| acquisition.clone()),
        };
        self.visible_intersection = match (system.as_deref(), self.app_meta_clip()) {
            (Some(visible), Some(clip)) => {
                let Some(result) = RegionData::intersect(visible, clip) else { return false };
                Some(result)
            }
            _ => None,
        };
        self.paint_clip = paint;
        self.acquisition_clip = acquisition;
        self.visible_clip = system;
        true
    }

    // Compute before committing, so a failed region expansion preserves all clip state.
    fn replace_clip(&mut self, next: Option<RegionData>) -> i32 {
        let combined = match (&self.meta_rgn, &next) {
            (Some(meta), Some(clip)) => {
                let Some(rgn) = RegionData::intersect(meta, clip) else { return RGN_ERROR };
                Some(rgn)
            }
            _ => None,
        };
        let app = combined.as_ref().or(next.as_ref()).or(self.meta_rgn.as_ref());
        self.visible_intersection = match (self.visible_clip.as_deref(), app) {
            (Some(paint), Some(clip)) => {
                let Some(result) = RegionData::intersect(paint, clip) else { return RGN_ERROR };
                Some(result)
            }
            _ => None,
        };
        let result = next.as_ref().map_or(SIMPLEREGION, RegionData::complexity);
        self.clip_rgn = next;
        self.combined_clip = combined;
        result
    }

    fn accepts(&self, x: i32, y: i32) -> bool {
        self.effective_clip().is_none_or(|clip| clip.pt_in_region(x, y))
    }

    fn brush(&self, m: &HashMap<usize, Obj>, handle: usize) -> BrushData {
        let mut brush = resolve_brush(m, handle);
        if handle == stock_handle(DC_BRUSH) {
            brush.color = self.brush_color;
        }
        brush.color = self.resolve_color(m, brush.color);
        if let Some(image) = &mut brush.pattern {
            pattern::Pattern::resolve(image, self, m);
        }
        brush
    }

    fn pen(&self, m: &HashMap<usize, Obj>) -> PenData {
        let mut pen = resolve_pen(m, self.pen);
        if self.pen == stock_handle(DC_PEN) {
            pen.color = self.pen_color;
        }
        pen.resolve(self, m);
        pen
    }

    fn hatch_on(&self, hatch: usize, x: i32, y: i32) -> bool {
        hatch_pixel_on(hatch, x.wrapping_sub(self.brush_org.x), y.wrapping_sub(self.brush_org.y))
    }

    // Based on Wine 11.23 dlls/win32u/dc.c DC_UpdateXforms (LGPL-2.1-or-later)
    fn page_to_device(&self) -> XFORM {
        let mut sx = (self.vport_ext.0 as f64) / (self.wnd_ext.0.max(i32::MIN + 1) as f64);
        let sy = (self.vport_ext.1 as f64) / (self.wnd_ext.1.max(i32::MIN + 1) as f64);
        if self.rtl() { sx = -sx; }
        let mut dx = self.vport_org.0 as f64 - sx * self.wnd_org.0 as f64;
        if self.rtl() { dx = self.layout_width as f64 - 1.0 - dx; }
        XFORM {
            eM11: sx as f32,
            eM12: 0.0,
            eM21: 0.0,
            eM22: sy as f32,
            eDx: dx as f32,
            eDy: (self.vport_org.1 as f64 - sy * self.wnd_org.1 as f64) as f32,
        }
    }

    fn update_xforms(&mut self) {
        let wnd_to_vp = self.page_to_device();
        self.world_to_vport = XFORM::combine(&self.world_xform, &wnd_to_vp).unwrap_or(wnd_to_vp);
        if let Some(inv) = self.world_to_vport.invert() {
            self.vport_to_world = inv;
            self.vport_to_world_valid = true;
        } else {
            self.vport_to_world = XFORM::identity();
            self.vport_to_world_valid = false;
        }
    }

    // Based on Wine 11.23 dlls/win32u/mapping.c MAPPING_FixIsotropic (LGPL-2.1-or-later)
    fn fix_isotropic(&mut self, dev_w_px: i32, dev_h_px: i32, dev_w_mm: i32, dev_h_mm: i32) {
        if self.wnd_ext.0 == 0 || self.wnd_ext.1 == 0 || dev_w_px <= 0 || dev_h_px <= 0 {
            return;
        }
        let xdim = ((self.vport_ext.0 as f64) * (dev_w_mm as f64)
            / ((dev_w_px as f64) * (self.wnd_ext.0 as f64)))
        .abs();
        let ydim = ((self.vport_ext.1 as f64) * (dev_h_mm as f64)
            / ((dev_h_px as f64) * (self.wnd_ext.1 as f64)))
        .abs();
        if xdim > ydim && xdim > 0.0 {
            let min_cx = if self.vport_ext.0 >= 0 { 1 } else { -1 };
            let nx = gdi_round(self.vport_ext.0 as f64 * ydim / xdim);
            self.vport_ext.0 = if nx == 0 { min_cx } else { nx };
        } else if ydim > 0.0 {
            let min_cy = if self.vport_ext.1 >= 0 { 1 } else { -1 };
            let ny = gdi_round(self.vport_ext.1 as f64 * xdim / ydim);
            self.vport_ext.1 = if ny == 0 { min_cy } else { ny };
        }
    }
}

#[inline]
fn gdi_round(v: f64) -> i32 {
    (v + 0.5).floor() as i32
}

#[inline]
fn gdi_muldiv(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let (a, c) = if c < 0 { (-(a as i64), -(c as i64)) } else { (a as i64, c as i64) };
    let b = b as i64;
    let prod = a * b;
    let res = if (a < 0 && b < 0) || (a >= 0 && b >= 0) {
        (prod + c / 2) / c
    } else {
        (prod - c / 2) / c
    };
    res.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[derive(Debug)]
enum Obj {
    Dc(DcData),
    Font(FontData),
    Brush(BrushData),
    Pen(PenData),
    Bitmap(BitmapData),
    Region(client::RegionObj),
    Palette(palette::LogicalPalette),
    MetaFile(Arc<[u8]>),
    EnhMetaFile(Arc<Vec<u8>>),
    ServerMetaFile(emf::ServerMetaFile),
    Client(u32),
    ColorSpace(Arc<icm::ColorSpace>),
}

const STOCK_BASE: usize = 0x0090_0000;
const WINDOW_DC_BASE: usize = 0x0300_0000;
static NEXT: AtomicUsize = AtomicUsize::new(0x0400_0000);

/// Keep DDI surfaces and private GDI server objects in the same non-recycling
/// handle namespace as the regular object table.
pub(crate) fn reserve_object_handle() -> usize {
    NEXT.fetch_add(4, Ordering::Relaxed)
}

fn stock_handle(i: u32) -> usize {
    STOCK_BASE + 4 * i as usize
}

fn is_stock(h: usize) -> bool {
    (STOCK_BASE..STOCK_BASE + 4 * 32).contains(&h) && ((h - STOCK_BASE) % 4 == 0)
}

fn stock_index(h: usize) -> Option<u32> {
    is_stock(h).then(|| ((h - STOCK_BASE) / 4) as u32)
}

fn stock_brush(idx: u32) -> Option<BrushData> {
    let (style, color) = match idx {
        WHITE_BRUSH | DC_BRUSH => (BS_SOLID, 0x00FF_FFFF),
        LTGRAY_BRUSH => (BS_SOLID, 0x00C0_C0C0),
        GRAY_BRUSH => (BS_SOLID, 0x0080_8080),
        DKGRAY_BRUSH => (BS_SOLID, 0x0040_4040),
        BLACK_BRUSH => (BS_SOLID, 0x0000_0000),
        NULL_BRUSH => (BS_NULL, 0x0000_0000),
        _ => return None,
    };
    Some(BrushData { pattern: None, style, color, hatch: 0 })
}

fn stock_pen(idx: u32) -> Option<PenData> {
    let (style, width, color) = match idx {
        WHITE_PEN => (PS_SOLID, 1, 0x00FF_FFFF),
        BLACK_PEN | DC_PEN => (PS_SOLID, 1, 0x0000_0000),
        NULL_PEN => (PS_NULL, 0, 0x0000_0000),
        _ => return None,
    };
    Some(PenData { extended: None, style, width, color })
}

fn stock_font(idx: u32) -> Option<FontData> {
    let (height, pitch, face) = match idx {
        OEM_FIXED_FONT => (12, FIXED_PITCH, "Terminal"),
        ANSI_FIXED_FONT => (12, FIXED_PITCH, "Courier"),
        ANSI_VAR_FONT => (12, 2, "MS Sans Serif"),
        SYSTEM_FONT | DEVICE_DEFAULT_FONT => (16, 2, "System"),
        SYSTEM_FIXED_FONT => (16, FIXED_PITCH, "Fixedsys"),
        DEFAULT_GUI_FONT => (12, 2, "Segoe UI"),
        _ => return None,
    };
    Some(FontData {
        private_face: None,
        design: Vec::new(),
        height,
        width: 0,
        escapement: 0,
        orientation: 0,
        weight: 400,
        italic: 0,
        underline: 0,
        strike_out: 0,
        charset: 0,
        out_precision: 0,
        clip_precision: 0,
        quality: 0,
        pitch_and_family: pitch,
        face: face.to_string(),
    })
}

fn resolve_brush(m: &HashMap<usize, Obj>, h: usize) -> BrushData {
    if let Some(idx) = stock_index(h) {
        if let Some(b) = stock_brush(idx) {
            return b;
        }
    }
    match m.get(&h) {
        Some(Obj::Brush(b)) => b.clone(),
        _ => BrushData { pattern: None, style: BS_SOLID, color: 0x00FF_FFFF, hatch: 0 },
    }
}

fn resolve_pen(m: &HashMap<usize, Obj>, h: usize) -> PenData {
    if let Some(idx) = stock_index(h) {
        if let Some(p) = stock_pen(idx) {
            return p;
        }
    }
    match m.get(&h) {
        Some(Obj::Pen(p)) => p.clone(),
        _ => PenData { extended: None, style: PS_SOLID, width: 1, color: 0x0000_0000 },
    }
}

fn resolve_font(m: &HashMap<usize, Obj>, h: usize) -> FontData {
    if let Some(idx) = stock_index(h) {
        if let Some(f) = stock_font(idx) {
            return f;
        }
    }
    match m.get(&h) {
        Some(Obj::Font(f)) => f.clone(),
        _ => stock_font(SYSTEM_FONT).unwrap(),
    }
}

fn colorref_to_rgba(c: u32) -> [u8; 4] {
    [(c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8, 0xFF]
}

fn rgba_to_colorref(rgba: [u8; 4]) -> u32 {
    (rgba[0] as u32) | ((rgba[1] as u32) << 8) | ((rgba[2] as u32) << 16)
}

fn dib_stride(width: usize, bpp: u16) -> usize {
    ((width.saturating_mul(bpp as usize).saturating_add(31)) & !31) / 8
}

/// The DC shared by USER32 GetDC and BeginPaint for the lifetime of a window.
pub fn window_dc(hwnd: usize) -> usize {
    let h = WINDOW_DC_BASE | (hwnd & 0x00FF_FFFC);
    objs().lock().unwrap().entry(h).or_insert_with(|| Obj::Dc(DcData::new(hwnd)));
    h
}

/// Release saved GDI state when USER32 releases the HWND. Check the owner
/// before removing a handle because the shared-DC namespace uses only the
/// low bits of an HWND.
pub(crate) fn forget_window_dc(hwnd: usize) {
    if hwnd == 0 || hwnd == crate::user32::window::DESKTOP_HWND { return; }
    let hdc = WINDOW_DC_BASE | (hwnd & 0x00FF_FFFC);
    let mut m = objs().lock().unwrap();
    if !matches!(m.get(&hdc), Some(Obj::Dc(dc)) if dc.window == hwnd) { return; }
    let Some(Obj::Dc(dc)) = m.remove(&hdc) else { return; };
    let bitmap = m.remove(&dc.bitmap);
    let outer = dc.window_peer.and_then(|peer| {
        if !matches!(m.get(&peer.hdc), Some(Obj::Dc(item)) if item.window == hwnd && item.is_outer()) {
            return None;
        }
        let Some(Obj::Dc(item)) = m.remove(&peer.hdc) else { return None; };
        Some((peer.hdc, m.remove(&item.bitmap)))
    });
    drop(m);
    drop(bitmap);
    if let Some((hdc, backing)) = outer {
        drop(backing);
        super::opengl32::forget_dc_pixel_format(hdc);
    }
    super::opengl32::forget_dc_pixel_format(hdc);
}

/// USER32's paint region is independent of the app clip and does not
/// become part of the restorable DC history.
pub(crate) fn set_paint_clip(hdc: usize, region: Option<RegionData>) -> bool {
    change_dc_attr(hdc, false, |dc| {
        dc.replace_visible_clip(region.map(Arc::new), dc.acquisition_clip.clone())
    })
}

/// A GetDCEx acquisition can outlive a nested BeginPaint and vice versa.
pub(crate) fn set_acquisition_clip(hdc: usize, region: Option<RegionData>) -> bool {
    change_dc_attr(hdc, false, |dc| {
        dc.replace_visible_clip(dc.paint_clip.clone(), region.map(Arc::new))
    })
}

/// DCX_LOCKWINDOWUPDATE applies to this acquisition only, never the client/outer peer.
pub(crate) fn bypass_drawing_lock(hdc: usize, bypass: bool) -> bool {
    change_dc_attr(hdc, false, |dc| {
        dc.drawing_lock_bypass = bypass;
        true
    })
}

/// USER32's LockWindowUpdate suppresses drawing independently of clipping.
pub(crate) fn set_drawing_locked(hdc: usize, locked: bool) -> bool {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else { return false; };
    dc.drawing_locked = locked;
    if let Some(peer) = dc.window_peer {
        if let Some(Obj::Dc(other)) = m.get_mut(&peer.hdc) {
            other.drawing_locked = locked;
        }
    }
    true
}

/// Adapter identity for named display and information DCs. Window DCs
/// resolve through their HWND instead and may move between monitors.
pub(crate) fn display_dc_source(hdc: usize) -> Option<u32> {
    match objs().lock().unwrap().get(&hdc) {
        Some(Obj::Dc(dc)) => dc.display_source,
        _ => None,
    }
}

/// Return the owning window, outer/client selector and effective clip in
/// device coordinates. USER32 resolves window geometry after dropping the
/// GDI lock. Memory and named display DCs already have finite device bounds.
pub(crate) fn monitor_dc_clip(hdc: usize) -> Option<(usize, bool, Option<GdiRect>)> {
    let objects = objs().lock().unwrap();
    let Obj::Dc(dc) = objects.get(&hdc)? else { return None };
    if dc.printer.is_some() {
        return None;
    }
    let clip = dc.effective_clip().map(|region| region.extents);
    if dc.window != 0 || hdc == WINDOW_DC_BASE {
        let hwnd = if dc.window == 0 { crate::user32::window::DESKTOP_HWND } else { dc.window };
        return Some((hwnd, dc.is_outer(), clip));
    }
    let mut bounds = if dc.display_source.is_none() && dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) {
        GdiRect { left: 0, top: 0, right: 1, bottom: 1 }
    } else {
        dc_device_bounds(&objects, dc)
    };
    if let Some(clip) = clip {
        bounds.left = bounds.left.max(clip.left);
        bounds.top = bounds.top.max(clip.top);
        bounds.right = bounds.right.min(clip.right);
        bounds.bottom = bounds.bottom.min(clip.bottom);
    }
    Some((0, false, Some(bounds)))
}

/// Resolve the owning HWND without inspecting the window while holding the GDI lock.
pub(crate) fn dc_window_handle(hdc: usize) -> usize {
    match objs().lock().unwrap().get(&hdc) {
        Some(Obj::Dc(dc)) if hdc == WINDOW_DC_BASE && dc.window == 0 => crate::user32::window::DESKTOP_HWND,
        Some(Obj::Dc(dc)) => dc.window,
        _ => 0,
    }
}

/// Backing presentation surface for a GDI `HDC`, used by `opengl32!wglSwapBuffers`
/// and `gdi32!SwapBuffers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DcPresentTarget {
    /// Window DC associated with `hwnd` and its current Win32 client pixel dimensions.
    Window { hwnd: usize, width: u32, height: u32 },
    /// Memory DC with a selected non-stock `HBITMAP` of dimensions `(width, height)`.
    MemoryBitmap { width: u32, height: u32 },
}

pub(crate) fn dc_present_target(hdc: usize) -> Option<DcPresentTarget> {
    let m = objs().lock().unwrap();
    let Obj::Dc(dc) = m.get(&hdc)? else {
        return None;
    };
    if dc.window != 0 {
        let hwnd = dc.window;
        drop(m);
        let (width, height) = crate::macos::window_shared(hwnd)
            .map(|s| s.client_size())
            .filter(|&(w, h)| w > 0 && h > 0)
            .or_else(|| {
                crate::user32::window::get(hwnd).map(|win| {
                    let wd = win.data();
                    (
                        (wd.client.right - wd.client.left).max(0) as u32,
                        (wd.client.bottom - wd.client.top).max(0) as u32,
                    )
                })
            })
            .unwrap_or((0, 0));
        return Some(DcPresentTarget::Window { hwnd, width, height });
    }
    let Obj::Bitmap(bm) = m.get(&dc.bitmap)? else {
        return None;
    };
    if bm.width == 0 || bm.height == 0 || bm.bits_ptr() == 0 {
        return None;
    }
    Some(DcPresentTarget::MemoryBitmap {
        width: bm.width as u32,
        height: bm.height as u32,
    })
}

/// Blit a top-down `RGBA8` framebuffer (`width * height * 4` bytes) into the
/// `HBITMAP` currently selected in `hdc`.
pub(crate) fn blit_rgba_top_down_to_dc_bitmap(
    hdc: usize,
    width: u32,
    height: u32,
    rgba_top_down: &[u8],
) -> bool {
    let sw = width as usize;
    let sh = height as usize;
    if sw == 0 || sh == 0 {
        return false;
    }
    let Some(needed) = sw.checked_mul(sh).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    if rgba_top_down.len() < needed {
        return false;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return false;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return false;
    };
    if !bm.valid_pixels(true) {
        return false;
    }
    let dw = bm.width;
    let dh = bm.height;
    for dy in 0..dh {
        let sy = if dh == sh { dy } else { dy * sh / dh };
        let src_row = sy * sw * 4;
        for dx in 0..dw {
            let sx = if dw == sw { dx } else { dx * sw / dw };
            let off = src_row + sx * 4;
            let rgba = [
                rgba_top_down[off],
                rgba_top_down[off + 1],
                rgba_top_down[off + 2],
                rgba_top_down[off + 3],
            ];
            unsafe {
                dc.bounds.write_pixel(bm, dx as i32, dy as i32, rgba);
            }
        }
    }
    true
}

/// Snapshot a GDI `HBITMAP` into a top-down 32bpp opaque BGRA pixel buffer
/// (`(width, height, source_bpp, bgra_bytes)`) for `gdiplus::GdipCreateBitmapFromHBITMAP`.
pub(crate) fn copy_bitmap_bgra_opaque(hbm: usize) -> Option<(u32, u32, u16, Vec<u8>)> {
    let (width, height, bpp, mut pixels) = copy_bitmap_bgra(hbm)?;
    if bpp == 32 {
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 0xff;
        }
    }
    Some((width, height, bpp, pixels))
}

/// USER32 layered windows need the original alpha channel of 32-bit DIBs.
pub(crate) fn copy_bitmap_bgra(hbm: usize) -> Option<(u32, u32, u16, Vec<u8>)> {
    let m = objs().lock().unwrap();
    let Obj::Bitmap(bm) = m.get(&hbm)? else {
        return None;
    };
    if bm.width == 0 || bm.height == 0 || bm.width > 32_768 || bm.height > 32_768 || bm.bits_ptr() == 0 {
        return None;
    }
    let w = u32::try_from(bm.width).ok()?;
    let h = u32::try_from(bm.height).ok()?;
    let total = bm.width.checked_mul(bm.height)?.checked_mul(4)?;
    if total > 256 * 1024 * 1024 {
        return None;
    }
    if !bm.valid_pixels(false) { return None; }
    let mut out = Vec::new();
    out.try_reserve_exact(total).ok()?;
    for y in 0..bm.height {
        for x in 0..bm.width {
            let [r, g, b, a] = unsafe { bm.get_rgba(x as i32, y as i32) }?;
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    Some((w, h, bm.bpp, out))
}

pub unsafe extern "win64" fn GetStockObject(i: i32) -> usize {
    batch::barrier();
    if i as u32 == DEFAULT_GUI_FONT {
        if let Some(font) = super::win32u::default_gui_font_for_current_thread() {
            return font;
        }
    }
    // WHITE_BRUSH..DC_PEN (0..=19), 9 is unused.
    if !(0..=19).contains(&i) || i == 9 {
        return 0;
    }
    stock_handle(i as u32)
}

pub unsafe extern "win64" fn CreateCompatibleDC(hdc: usize) -> usize {
    let mut m = objs().lock().unwrap();
    let mut compatible = DcData::new(0);
    if hdc != 0 {
        let Some(Obj::Dc(source)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        if source.icm_enabled() {
            compatible.icm = source.icm.for_compatible_dc();
        }
    }
    client::insert_compatible_dc(&mut m, compatible)
}

pub unsafe extern "win64" fn DeleteDC(hdc: usize) -> BOOL {
    let mut m = objs().lock().unwrap();
    match m.get(&hdc) {
        // GetDC(NULL) also belongs to USER32 even though it has no HWND.
        // ReleaseDC ends its acquisition without destroying the shared DC.
        Some(Obj::Dc(dc))
            if dc.window == 0 && hdc != WINDOW_DC_BASE && !memory_dc::owns_bitmap(&m, hdc, dc)
                && !dx_bitmap::active(m.get(&dc.bitmap)) =>
        {
            let bitmap = dc.bitmap;
            let removed = m.remove(&hdc);
            let sprite_bitmap = sprite410::on_dc_deleted(&mut m, hdc, bitmap);
            drop(m);
            drop(sprite_bitmap);
            drop(removed);
            super::opengl32::forget_dc_pixel_format(hdc);
            TRUE
        }
        _ => FALSE,
    }
}

fn insert_font(mut f: FontData) -> usize {
    f.private_face = font_extensions::bind_font(&f);
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    log::debug!("CreateFont {:?} height {} -> {h:#x}", f.face, f.height);
    objs().lock().unwrap().insert(h, Obj::Font(f));
    h
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn CreateFontA(
    height: i32,
    width: i32,
    esc: i32,
    orient: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike: u32,
    charset: usize,
    out_prec: usize,
    clip_prec: usize,
    quality: usize,
    pitch: usize,
    face: LPCSTR,
) -> usize {
    insert_font(FontData {
        private_face: None,
        design: Vec::new(),
        height,
        width,
        escapement: esc,
        orientation: orient,
        weight,
        italic: (italic != 0) as u8,
        underline: (underline != 0) as u8,
        strike_out: (strike != 0) as u8,
        charset: charset as u8,
        out_precision: out_prec as u8,
        clip_precision: clip_prec as u8,
        quality: quality as u8,
        pitch_and_family: pitch as u8,
        face: crate::strings::from_ansi_opt(face).unwrap_or_default(),
    })
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn CreateFontW(
    height: i32,
    width: i32,
    esc: i32,
    orient: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike: u32,
    charset: usize,
    out_prec: usize,
    clip_prec: usize,
    quality: usize,
    pitch: usize,
    face: LPCWSTR,
) -> usize {
    insert_font(FontData {
        private_face: None,
        design: Vec::new(),
        height,
        width,
        escapement: esc,
        orientation: orient,
        weight,
        italic: (italic != 0) as u8,
        underline: (underline != 0) as u8,
        strike_out: (strike != 0) as u8,
        charset: charset as u8,
        out_precision: out_prec as u8,
        clip_precision: clip_prec as u8,
        quality: quality as u8,
        pitch_and_family: pitch as u8,
        face: crate::strings::from_wide_opt(face).unwrap_or_default(),
    })
}

/// LOGFONTA: fields @0..28, lfFaceName CHAR[32] @28 (60 bytes total).
pub unsafe extern "win64" fn CreateFontIndirectA(lf: *const u8) -> usize {
    if !guest_buffer(lf, 60, false) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut face_buf = [0u8; 32];
    std::ptr::copy_nonoverlapping(lf.add(28), face_buf.as_mut_ptr(), 32);
    let n = face_buf.iter().position(|&c| c == 0).unwrap_or(32);
    insert_font(FontData {
        private_face: None,
        design: Vec::new(),
        height: (lf.add(0) as *const i32).read_unaligned(),
        width: (lf.add(4) as *const i32).read_unaligned(),
        escapement: (lf.add(8) as *const i32).read_unaligned(),
        orientation: (lf.add(12) as *const i32).read_unaligned(),
        weight: (lf.add(16) as *const i32).read_unaligned(),
        italic: lf.add(20).read_unaligned(),
        underline: lf.add(21).read_unaligned(),
        strike_out: lf.add(22).read_unaligned(),
        charset: lf.add(23).read_unaligned(),
        out_precision: lf.add(24).read_unaligned(),
        clip_precision: lf.add(25).read_unaligned(),
        quality: lf.add(26).read_unaligned(),
        pitch_and_family: lf.add(27).read_unaligned(),
        face: String::from_utf8_lossy(&face_buf[..n]).into_owned(),
    })
}

/// LOGFONTW: fields @0..28, lfFaceName WCHAR[32] @28 (92 bytes total).
pub unsafe extern "win64" fn CreateFontIndirectW(lf: *const u8) -> usize {
    if !guest_buffer(lf, 92, false) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut face_u16 = [0u16; 32];
    for i in 0..32usize {
        face_u16[i] = (lf.add(28 + i * 2) as *const u16).read_unaligned();
    }
    let n = face_u16.iter().position(|&c| c == 0).unwrap_or(32);
    insert_font(FontData {
        private_face: None,
        design: Vec::new(),
        height: (lf.add(0) as *const i32).read_unaligned(),
        width: (lf.add(4) as *const i32).read_unaligned(),
        escapement: (lf.add(8) as *const i32).read_unaligned(),
        orientation: (lf.add(12) as *const i32).read_unaligned(),
        weight: (lf.add(16) as *const i32).read_unaligned(),
        italic: lf.add(20).read_unaligned(),
        underline: lf.add(21).read_unaligned(),
        strike_out: lf.add(22).read_unaligned(),
        charset: lf.add(23).read_unaligned(),
        out_precision: lf.add(24).read_unaligned(),
        clip_precision: lf.add(25).read_unaligned(),
        quality: lf.add(26).read_unaligned(),
        pitch_and_family: lf.add(27).read_unaligned(),
        face: String::from_utf16_lossy(&face_u16[..n]),
    })
}

pub unsafe extern "win64" fn CreateSolidBrush(color: u32) -> usize {
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    objs()
        .lock()
        .unwrap()
        .insert(h, Obj::Brush(BrushData { pattern: None, style: BS_SOLID, color, hatch: 0 }));
    h
}

pub unsafe extern "win64" fn CreateHatchBrush(i_hatch: i32, color: u32) -> usize {
    if !(0..=5).contains(&i_hatch) {
        return 0;
    }
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(
        h,
        Obj::Brush(BrushData {
            pattern: None,
            style: BS_HATCHED,
            color,
            hatch: i_hatch as usize,
        }),
    );
    h
}

pub unsafe extern "win64" fn CreatePen(style: i32, width: i32, color: u32) -> usize {
    let style = if (0..=6).contains(&style) { style as u32 } else { PS_SOLID };
    let (width, color) = if style == PS_NULL { (1, 0) } else {
        let Some(width) = width.checked_abs() else { return 0; };
        (width, color)
    };
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    objs()
        .lock()
        .unwrap()
        .insert(h, Obj::Pen(PenData { extended: None, style, width, color }));
    h
}

/// Supports both `BITMAPINFOHEADER` (`biSize >= 40`) and `BITMAPCOREHEADER` (`bcSize == 12`).
pub unsafe extern "win64" fn CreateDIBSection(
    hdc: usize,
    pbmi: *const u8,
    usage: u32,
    ppv_bits: *mut *mut std::ffi::c_void,
    section: HANDLE,
    offset: u32,
) -> usize {
    dib::create_section(hdc, pbmi, usage, ppv_bits, section, offset)
}

/// Create a memory DC backed directly by an externally owned top-down 32bpp BGRA pixel buffer
/// (used by `IDXGISurface1::GetDC`). `owner` is retained in `BitmapBuffer` for the full lifetime
/// of any cloned `BitmapData` so concurrent `ReleaseDC` / texture teardown cannot free `bits_ptr`
/// while an in-flight draw is still writing pixels. Caller must release the handles with
/// [`destroy_external_surface_dc`].
pub(crate) fn create_external_surface_dc(
    width: usize,
    height: usize,
    stride: usize,
    bits_ptr: usize,
    byte_len: usize,
    owner: Arc<dyn std::any::Any + Send + Sync>,
) -> (usize, usize) {
    let hbmp = NEXT.fetch_add(4, Ordering::Relaxed);
    let hdc = NEXT.fetch_add(4, Ordering::Relaxed);
    let mut dc = DcData::new(0);
    dc.bitmap = hbmp;
    let mut m = objs().lock().unwrap();
    m.insert(
        hbmp,
        Obj::Bitmap(BitmapData {
            dimension: (0, 0),
            width,
            height,
            bpp: 32,
            planes: 1,
            top_down: true,
            is_dib: true,
            masks: None,
            colors: Arc::default(),
            backing: BitmapBuffer::external(bits_ptr, Some(owner)),
            stride,
            byte_len,
        }),
    );
    m.insert(hdc, Obj::Dc(dc));
    (hdc, hbmp)
}

/// Destroy a DC and external bitmap previously created by [`create_external_surface_dc`].
pub(crate) fn destroy_external_surface_dc(hdc: usize, hbmp: usize) {
    let removed = {
        let mut m = objs().lock().unwrap();
        let dc = m.remove(&hdc);
        let bm = m.remove(&hbmp);
        (dc, bm)
    };
    // Drop outside the global object-table lock so releasing the final external owner
    // (e.g. a Metal staging resource) never runs teardown while holding `objs()`.
    drop(removed);
    super::opengl32::forget_dc_pixel_format(hdc);
}

fn bitmap_color_spaces() -> &'static Mutex<HashMap<usize, usize>> {
    static MAP: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn set_bitmap_color_space(bitmap: usize, color_space: usize) -> bool {
    let objects = objs().lock().unwrap();
    if !matches!(objects.get(&bitmap), Some(Obj::Bitmap(_))) {
        return false;
    }
    let mut map = bitmap_color_spaces().lock().unwrap();
    if color_space == 0 {
        map.remove(&bitmap);
    } else {
        map.insert(bitmap, color_space);
    }
    true
}

pub(crate) fn bitmap_color_space(bitmap: usize) -> Option<usize> {
    let objects = objs().lock().unwrap();
    if !matches!(objects.get(&bitmap), Some(Obj::Bitmap(_))) && bitmap != stock_handle(DEFAULT_STOCK_BITMAP) {
        return None;
    }
    Some(bitmap_color_spaces().lock().unwrap().get(&bitmap).copied().unwrap_or(0))
}

pub(crate) fn make_info_dc(hdc: usize, set: bool) -> BOOL {
    let mut objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let is_direct = dc.window != 0 || dc.display_source.is_some() || dc.printer.is_some() || hdc == WINDOW_DC_BASE;
    if !is_direct || dc.meta.is_some() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if set {
        if dc.info_dc {
            return FALSE;
        }
        dc.info_dc = true;
        dc.temp_info_dc = true;
        TRUE
    } else {
        if !dc.temp_info_dc {
            return FALSE;
        }
        dc.info_dc = false;
        dc.temp_info_dc = false;
        TRUE
    }
}

// USER32 owns system color brushes and pens. UXTHEME owns direct theme bitmaps.
pub(crate) fn set_system_object(handle: usize, system: bool) {
    objs().lock().unwrap().mark_system(handle, system);
}

pub unsafe extern "win64" fn DeleteObject(h: usize) -> BOOL {
    batch::barrier();
    if is_stock(h) {
        return TRUE; // deleting a stock object is a harmless no-op
    }
    let mut m = objs().lock().unwrap();
    if m.is_system(h) { return TRUE; }
    if sprite410::owns_bitmap(h) { return FALSE; }
    if matches!(m.get(&h), Some(Obj::ColorSpace(_))) {
        drop(m);
        return DeleteColorSpace(h);
    }
    // Selected bitmaps and palettes must stay live, including saved DC levels.
    if m.values().any(|o| matches!(o, Obj::Dc(dc) if dc.bitmap == h || dc.palette == h
        || dc.saved.iter().any(|s| [s.bitmap, s.font, s.pen, s.brush, s.palette].contains(&h))))
    {
        return FALSE;
    }
    match m.remove(&h) {
        Some(Obj::Font(font)) => {
            drop(m);
            font_extensions::release_font(h);
            drop(font);
            TRUE
        }
        Some(Obj::Brush(_) | Obj::Pen(_) | Obj::Palette(_) | Obj::ServerMetaFile(_)) => TRUE,
        Some(Obj::Region(rgn)) => {
            // Drop `rgn` outside the global object-table lock so any guest
            // RGNATTR ProcessView retires without holding `objs()`.
            drop(m);
            drop(rgn);
            TRUE
        }
        Some(Obj::Bitmap(bm)) => {
            // Drop `bm` outside the global object-table lock; `BitmapBuffer::drop` frees
            // owned storage once the last shared reference (including any in-flight draw) ends.
            drop(m);
            bitmap_color_spaces().lock().unwrap().remove(&h);
            drop(bm);
            TRUE
        }
        Some(original @ (Obj::Dc(_) | Obj::MetaFile(_) | Obj::EnhMetaFile(_) | Obj::ColorSpace(_) | Obj::Client(_))) => {
            m.insert(h, original);
            FALSE
        }
        None => FALSE,
    }
}

pub unsafe extern "win64" fn SelectObject(hdc: usize, obj: usize) -> usize {
    let mut m = objs().lock().unwrap();
    let bitmap_locked = match m.get(&hdc) {
        Some(Obj::Dc(dc)) => dc.window != 0 || dc.display_source.is_some() || dc.printer.is_some() || dc.meta.is_some()
            || hdc == WINDOW_DC_BASE || memory_dc::owns_bitmap(&m, hdc, dc),
        _ => {
            drop(m);
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        }
    };
    if obj == stock_handle(icm::DEFAULT_COLORSPACE) || matches!(m.get(&obj), Some(Obj::ColorSpace(_))) {
        drop(m);
        return SetColorSpace(hdc, obj);
    }
    let kind = if let Some(idx) = stock_index(obj) {
        match idx {
            WHITE_BRUSH..=NULL_BRUSH | DC_BRUSH => OBJ_BRUSH,
            WHITE_PEN..=NULL_PEN | DC_PEN => OBJ_PEN,
            OEM_FIXED_FONT..=DEVICE_DEFAULT_FONT | SYSTEM_FIXED_FONT | DEFAULT_GUI_FONT => OBJ_FONT,
            DEFAULT_STOCK_BITMAP => OBJ_BITMAP,
            _ => 0,
        }
    } else {
        match m.get(&obj) {
            Some(Obj::Font(_)) => OBJ_FONT,
            Some(Obj::Brush(_)) => OBJ_BRUSH,
            Some(Obj::Pen(_)) => OBJ_PEN,
            Some(Obj::Bitmap(_)) => OBJ_BITMAP,
            Some(Obj::Region(_)) => OBJ_REGION,
            _ => 0,
        }
    };
    if kind == 0 {
        return 0;
    }
    if kind == OBJ_BITMAP {
        // Bitmaps may only be selected into memory DCs (never display/window DCs),
        // and a non-stock bitmap may only be selected into one memory DC at a time.
        if bitmap_locked || sprite410::owns_bitmap(obj) || matches!(m.get(&hdc), Some(Obj::Dc(dc))
            if sprite410::owns_bitmap(dc.bitmap) || (dc.bitmap != obj && dx_bitmap::active(m.get(&dc.bitmap)))) {
            return 0;
        }
        if !is_stock(obj)
            && m.iter()
                .any(|(&other_hdc, o)| other_hdc != hdc && matches!(o, Obj::Dc(odc) if odc.bitmap == obj || odc.saved.iter().any(|s| s.bitmap == obj)))
        {
            return 0;
        }
    }
    let width = if let Some(Obj::Bitmap(bm)) = m.get(&obj) { bm.width as i32 } else { 1 };
    let (raw_rgn, copied_rgn) = if kind == OBJ_REGION {
        let Some(raw) = (match m.get_mut(&obj) {
            Some(Obj::Region(r)) => r.read().and_then(RegionData::try_clone_bands),
            _ => None,
        }) else {
            return 0;
        };
        let Some(Obj::Dc(dc)) = m.get(&hdc) else { return 0; };
        if dc.meta.is_some() {
            let Some(mut copied) = raw.try_clone_bands() else { return 0; };
            if dc.rtl() && dc_ext::mirror_region(&mut copied, dc.layout_width) == FALSE { return 0; }
            (Some(raw), Some(copied))
        } else {
            let mut copied = raw;
            if dc.rtl() && dc_ext::mirror_region(&mut copied, dc.layout_width) == FALSE { return 0; }
            (None, Some(copied))
        }
    } else {
        (None, None)
    };
    if let Some(Obj::Dc(dc)) = m.get(&hdc) {
        if let Some(rec) = &dc.meta {
            let recorded = match stock_index(obj) {
                _ if kind == OBJ_REGION => raw_rgn.as_ref().is_some_and(|r| rec.clip(r, RGN_COPY)),
                Some(DC_BRUSH) => rec.select_color(DC_BRUSH, dc.brush_color),
                Some(DC_PEN) => rec.select_color(DC_PEN, dc.pen_color),
                _ => rec.select(&m, obj),
            };
            if !recorded { return 0; }
        }
    }
    match m.get_mut(&hdc) {
        Some(Obj::Dc(dc)) => match kind {
            OBJ_FONT => std::mem::replace(&mut dc.font, obj),
            OBJ_BRUSH => std::mem::replace(&mut dc.brush, obj),
            OBJ_PEN => std::mem::replace(&mut dc.pen, obj),
            OBJ_BITMAP => {
                dc.set_layout_width(width);
                std::mem::replace(&mut dc.bitmap, obj)
            }
            OBJ_REGION => {
                if let Some(rgn) = copied_rgn {
                    dc.replace_clip(Some(rgn)) as usize
                } else {
                    0
                }
            }
            _ => 0,
        },
        _ => 0,
    }
}

pub unsafe extern "win64" fn GetObjectType(h: usize) -> u32 {
    batch::barrier();
    if let Some(idx) = stock_index(h) {
        let ty = match idx {
            WHITE_BRUSH..=NULL_BRUSH | DC_BRUSH => OBJ_BRUSH,
            WHITE_PEN..=NULL_PEN | DC_PEN => OBJ_PEN,
            OEM_FIXED_FONT..=DEVICE_DEFAULT_FONT | SYSTEM_FIXED_FONT | DEFAULT_GUI_FONT => OBJ_FONT,
            DEFAULT_PALETTE => OBJ_PAL,
            icm::DEFAULT_COLORSPACE => icm::OBJ_COLORSPACE,
            DEFAULT_STOCK_BITMAP => OBJ_BITMAP,
            _ => 0,
        };
        if ty == 0 {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        }
        return ty;
    }
    let ty = match objs().lock().unwrap().get(&h) {
        Some(Obj::Dc(dc)) if dc.meta.is_some() => dc.meta.as_ref().unwrap().kind,
        Some(Obj::Dc(dc)) if dc.window == 0 && dc.display_source.is_none() && dc.printer.is_none() && h != WINDOW_DC_BASE => OBJ_MEMDC,
        Some(Obj::Dc(_)) => OBJ_DC,
        Some(Obj::Font(_)) => OBJ_FONT,
        Some(Obj::Brush(_)) => OBJ_BRUSH,
        Some(Obj::Pen(p)) if p.extended.is_some() => OBJ_EXTPEN,
        Some(Obj::Pen(_)) => OBJ_PEN,
        Some(Obj::Bitmap(_)) => OBJ_BITMAP,
        Some(Obj::Region(_)) => OBJ_REGION,
        Some(Obj::Palette(_)) => OBJ_PAL,
        Some(Obj::MetaFile(_)) => OBJ_METAFILE,
        Some(Obj::EnhMetaFile(_)) => 13, // OBJ_ENHMETAFILE
        Some(Obj::ServerMetaFile(_)) => 0, // private transport handle
        Some(Obj::Client(kind)) => *kind,
        Some(Obj::ColorSpace(_)) => icm::OBJ_COLORSPACE,
        None => 0,
    };
    if ty == 0 {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
    }
    ty
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SIZE {
    pub cx: i32,
    pub cy: i32,
}

// Validate guest array spans before iterating over counts supplied by the caller.
// The query is a snapshot, like VirtualQuery, and does not pin the pages.
pub(super) fn guest_buffer<T>(p: *const T, count: usize, write: bool) -> bool {
    count == 0 || (!p.is_null() && count.checked_mul(std::mem::size_of::<T>()).is_some_and(|bytes| {
        crate::kernel32::memory::inaccessible(p as usize, bytes, write).is_none()
    }))
}

fn font_height(font: &FontData) -> i32 {
    if font.height == 0 { 16 } else { font.height.saturating_abs() }
}

pub unsafe extern "win64" fn GetTextExtentPoint32W(hdc: usize, s: LPCWSTR, n: i32, out: *mut SIZE) -> BOOL {
    GetTextExtentExPointW(hdc, s, n, -1, std::ptr::null_mut(), std::ptr::null_mut(), out)
}

pub unsafe extern "win64" fn GetTextExtentPointW(hdc: usize, s: LPCWSTR, n: i32, out: *mut SIZE) -> BOOL {
    GetTextExtentPoint32W(hdc, s, n, out)
}

pub unsafe extern "win64" fn GetTextExtentPoint32A(hdc: usize, s: LPCSTR, n: i32, out: *mut SIZE) -> BOOL {
    GetTextExtentExPointA(hdc, s, n, -1, std::ptr::null_mut(), std::ptr::null_mut(), out)
}

pub unsafe extern "win64" fn GetTextExtentPointA(hdc: usize, s: LPCSTR, n: i32, out: *mut SIZE) -> BOOL {
    GetTextExtentPoint32A(hdc, s, n, out)
}

// Wine 12.0-rc2 dlls/gdi32/text.c, GdiGetCharDimensions. Dialog
// units average a mixed-case alphabet, then round half the result upward.
pub unsafe extern "win64" fn GdiGetCharDimensions(
    hdc: usize, metrics: *mut TEXTMETRICW, height: *mut i32,
) -> i32 {
    if !metrics.is_null() && GetTextMetricsW(hdc, metrics) == FALSE { return 0; }
    let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut size = SIZE { cx: 0, cy: 0 };
    if GetTextExtentPoint32A(hdc, alphabet.as_ptr(), alphabet.len() as i32, &mut size) == FALSE {
        return 0;
    }
    if !height.is_null() { height.write_unaligned(size.cy); }
    (size.cx / 26 + 1) / 2
}

pub unsafe extern "win64" fn GetTextMetricsW(hdc: usize, lptm: *mut TEXTMETRICW) -> BOOL {
    if !guest_buffer(lptm, 1, true) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let font = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        resolve_font(&m, dc.font)
    };
    let dpi = GetDeviceCaps(hdc, 88);
    let Some(metrics) = font_extensions::selected_metrics(&font, dpi) else { return FALSE; };
    lptm.write_unaligned(metrics);
    TRUE
}

pub unsafe extern "win64" fn GetTextMetricsA(hdc: usize, lptm: *mut TEXTMETRICA) -> BOOL {
    if !guest_buffer(lptm, 1, true) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut tmw = TEXTMETRICW::default();
    if GetTextMetricsW(hdc, &mut tmw) == FALSE {
        return FALSE;
    }
    lptm.write_unaligned(TEXTMETRICA {
        tmHeight: tmw.tmHeight,
        tmAscent: tmw.tmAscent,
        tmDescent: tmw.tmDescent,
        tmInternalLeading: tmw.tmInternalLeading,
        tmExternalLeading: tmw.tmExternalLeading,
        tmAveCharWidth: tmw.tmAveCharWidth,
        tmMaxCharWidth: tmw.tmMaxCharWidth,
        tmWeight: tmw.tmWeight,
        tmOverhang: tmw.tmOverhang,
        tmDigitizedAspectX: tmw.tmDigitizedAspectX,
        tmDigitizedAspectY: tmw.tmDigitizedAspectY,
        tmFirstChar: tmw.tmFirstChar.min(0xFF) as u8,
        tmLastChar: 0xFF,
        tmDefaultChar: tmw.tmDefaultChar.min(0xFF) as u8,
        tmBreakChar: tmw.tmBreakChar.min(0xFF) as u8,
        tmItalic: tmw.tmItalic,
        tmUnderlined: tmw.tmUnderlined,
        tmStruckOut: tmw.tmStruckOut,
        tmPitchAndFamily: tmw.tmPitchAndFamily,
        tmCharSet: tmw.tmCharSet,
    });
    TRUE
}

pub unsafe extern "win64" fn GetDeviceCaps(hdc: usize, index: i32) -> i32 {
    let source = {
        let m = objs().lock().unwrap();
        match m.get(&hdc) {
            Some(Obj::Dc(dc)) => {
                if dc.meta.as_ref().is_some_and(|rec| rec.kind == 4) {
                    return if index == 2 { 5 } else { 0 }; // DT_METAFILE
                }
                if let Some(printer) = &dc.printer { return printer.caps(index); }
                dc.display_source
            }
            _ => None,
        }
    };
    let displays = crate::macos::display::get();
    let named = source.and_then(|i| displays.monitors.get(i as usize));
    let monitor = named.unwrap_or_else(|| {
        displays.monitors.iter().find(|m| m.primary).unwrap_or(&displays.monitors[0])
    });
    let mon = monitor.rect;
    let dpi = named.map_or_else(crate::user32::window::dpi, |m| m.dpi()).max(1) as i32;
    let refresh = (monitor.refresh_hz as i32).max(1);
    let physical_mm = if monitor.primary { displays.primary_mm } else { None };

    // Per Microsoft Learn GetDeviceCaps: HORZRES/VERTRES/HORZSIZE/VERTSIZE/BITSPIXEL/PLANES
    // describe the display device capabilities (inherited by compatible memory DCs), never
    // the currently selected bitmap object (which is queried via GetObject).
    let (w, h, bpp, planes) = (mon.width(), mon.height(), 32, 1);
    match index {
        0 => 0x4000,                                                 // DRIVERVERSION (4.0)
        2 => 1,                                                      // TECHNOLOGY (DT_RASDISPLAY)
        4 => physical_mm.map_or_else(|| ((w as f64) / (dpi as f64) * 25.4).round() as i32, |mm| mm.0), // HORZSIZE (mm)
        6 => physical_mm.map_or_else(|| ((h as f64) / (dpi as f64) * 25.4).round() as i32, |mm| mm.1), // VERTSIZE (mm)
        8 => w,                                                      // HORZRES
        10 => h,                                                     // VERTRES
        12 => bpp,                                                   // BITSPIXEL
        14 => planes,                                                // PLANES
        16 => -1,                                                    // NUMBRUSHES
        18 => -1,                                                    // NUMPENS
        20 => 0,                                                     // NUMMARKERS
        22 => 0,                                                     // NUMFONTS
        24 => if bpp <= 8 { 1 << bpp } else { -1 },                  // NUMCOLORS
        26 => 0,                                                     // PDEVICESIZE
        28 => 0,                                                     // CURVECAPS (CC_NONE)
        30 => 0,                                                     // LINECAPS (LC_NONE)
        32 => 0x0002,                                                // POLYGONALCAPS (PC_RECTANGLE)
        34 => 0x2000,                                                // TEXTCAPS (TC_RA_ABLE)
        36 => 0,                                                     // CLIPCAPS (CP_NONE)
        // RASTERCAPS: only advertise operations backed by real exports in this module:
        // RC_BITBLT (0x0001) | RC_BITMAP64 (0x0008) | RC_DI_BITMAP (0x0080) | RC_STRETCHBLT (0x0800).
        // RC_DIBTODEV, RC_STRETCHDIB and RC_FLOODFILL require a backed surface.
        38 => {
            let base = 0x0001 | 0x0008 | 0x0080 | 0x0800;
            let m = objs().lock().unwrap();
            match m.get(&hdc) {
                Some(Obj::Dc(dc)) if matches!(m.get(&dc.bitmap), Some(Obj::Bitmap(bm))
                    if matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) && bm.valid_pixels(true)) =>
                    base | 0x0200 | 0x1000 | 0x2000,
                _ => base,
            }
        }
        40 => 36,                                                    // ASPECTX
        42 => 36,                                                    // ASPECTY
        44 => 51,                                                    // ASPECTXY
        88 | 90 => dpi,                                              // LOGPIXELSX / LOGPIXELSY
        104 => 0,                                                    // SIZEPALETTE
        106 => 20,                                                   // NUMRESERVED
        108 => bpp.min(24),                                          // COLORRES
        110..=115 => 0,                                              // PHYSICAL*, SCALINGFACTOR*
        116 => refresh,                                              // VREFRESH
        117 => mon.height(),                                         // DESKTOPVERTRES
        118 => mon.width(),                                          // DESKTOPHORZRES
        119 => 0,                                                    // BLTALIGNMENT
        120 => {
            // SHADEBLENDCAPS: only advertise SB_CONST_ALPHA | SB_PIXEL_ALPHA when this DC
            // has real bitmap pixel backing supported by GdiAlphaBlend; window/display DCs
            // without a pixel surface report SB_NONE (0) honestly.
            let m = objs().lock().unwrap();
            match m.get(&hdc) {
                Some(Obj::Dc(dc)) if matches!(m.get(&dc.bitmap), Some(Obj::Bitmap(_))) => {
                    0x0001 | 0x0002
                }
                _ => 0,
            }
        }
        121 => 0,                                                    // COLORMGMTCAPS (CM_NONE)
        _ => 0,                                                      // Windows returns 0 for unknown indices
    }
}

pub unsafe extern "win64" fn CreateCompatibleBitmap(hdc: usize, cx: i32, cy: i32) -> usize {
    dib::create_compatible_bitmap(hdc, cx, cy)
}

pub unsafe extern "win64" fn CreateICA(
    driver: LPCSTR,
    device: LPCSTR,
    output: LPCSTR,
    init_data: *const u8,
) -> usize {
    printer::create_device_context(driver.cast(), device.cast(), output.cast(), init_data, false, true)
}

pub unsafe extern "win64" fn CreateICW(
    driver: LPCWSTR,
    device: LPCWSTR,
    _output: LPCWSTR,
    _init_data: *const u8,
) -> usize {
    printer::create_device_context(driver.cast(), device.cast(), _output.cast(), _init_data, true, true)
}

pub unsafe extern "win64" fn AddFontMemResourceEx(
    _file_view: *const u8,
    _size: u32,
    _reserved: *const u8,
    num_fonts: *mut u32,
) -> usize {
    font_extensions::add_memory_font(_file_view, _size, _reserved, num_fonts)
}

pub unsafe extern "win64" fn RemoveFontMemResourceEx(_handle: usize) -> BOOL {
    font_extensions::remove_memory_font(_handle)
}

// Saved levels are one-based. A negative RestoreDC argument counts back
// from the newest snapshot and consumes that snapshot and everything newer.
pub unsafe extern "win64" fn SaveDC(hdc: usize) -> i32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if dc.saved.len() >= i32::MAX as usize || dc.saved.try_reserve(1).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    if !dc.emf_attr(33, &[]) { return 0; }
    let mut saved = dc.state.clone();
    saved.paint_clip = None;
    saved.acquisition_clip = None;
    saved.visible_clip = None;
    saved.visible_intersection = None;
    dc.saved.push(saved);
    dc.saved.len() as i32
}

pub unsafe extern "win64" fn RestoreDC(hdc: usize, level: i32) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let depth = dc.saved.len();
    let offset = level.unsigned_abs() as usize;
    if offset == 0 || offset > depth {
        return FALSE;
    }
    let keep = if level > 0 { offset } else { depth - offset + 1 };
    if dc.saved[keep - 1].bitmap != dc.bitmap && dx_bitmap::active(m.get(&dc.bitmap)) {
        return FALSE;
    }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else { unreachable!() };
    let paint = dc.paint_clip.clone();
    let acquisition = dc.acquisition_clip.clone();
    if !dc.saved[keep - 1].replace_visible_clip(paint, acquisition) { return FALSE; }
    dc.saved[keep - 1].bounds = dc.bounds.clone();
    dc.saved[keep - 1].drawing_locked = dc.drawing_locked;
    dc.saved[keep - 1].drawing_lock_bypass = dc.drawing_lock_bypass;
    if !dc.emf_attr(34, &[(keep as i32 - 1 - depth as i32) as u32]) { return FALSE; }
    dc.saved.truncate(keep);
    dc.state = dc.saved.pop().unwrap();
    TRUE
}

pub unsafe extern "win64" fn GetCurrentObject(hdc: usize, kind: u32) -> usize {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    match kind {
        OBJ_FONT => dc.font,
        OBJ_PEN | OBJ_EXTPEN => dc.pen,
        OBJ_BITMAP => dc.bitmap,
        OBJ_BRUSH => dc.brush,
        OBJ_PAL => dc.palette,
        icm::OBJ_COLORSPACE => dc.icm.space,
        _ => 0, // In particular, OBJ_REGION is not a selectable handle here.
    }
}

fn dc_attr<T>(hdc: usize, fail: T, read: impl FnOnce(&DcState) -> T) -> T {
    match objs().lock().unwrap().get(&hdc) {
        Some(Obj::Dc(dc)) => read(&dc.state),
        _ => {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            fail
        }
    }
}

fn change_dc_attr<T>(hdc: usize, fail: T, change: impl FnOnce(&mut DcState) -> T) -> T {
    change_device_attr(hdc, fail, |dc| change(&mut dc.state))
}

fn change_device_attr<T>(hdc: usize, fail: T, change: impl FnOnce(&mut DcData) -> T) -> T {
    match objs().lock().unwrap().get_mut(&hdc) {
        Some(Obj::Dc(dc)) => change(dc),
        _ => {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            fail
        }
    }
}

pub unsafe extern "win64" fn GetBkColor(hdc: usize) -> u32 {
    dc_attr(hdc, CLR_INVALID, |dc| dc.bk_color)
}

pub unsafe extern "win64" fn GetTextColor(hdc: usize) -> u32 {
    dc_attr(hdc, CLR_INVALID, |dc| dc.text_color)
}

pub unsafe extern "win64" fn GetBkMode(hdc: usize) -> i32 {
    dc_attr(hdc, 0, |dc| dc.bk_mode)
}

pub unsafe extern "win64" fn GetStretchBltMode(hdc: usize) -> i32 {
    dc_attr(hdc, 0, |dc| dc.stretch_blt_mode)
}

pub unsafe extern "win64" fn GetDCBrushColor(hdc: usize) -> u32 {
    dc_attr(hdc, CLR_INVALID, |dc| dc.brush_color)
}

pub unsafe extern "win64" fn GetDCPenColor(hdc: usize) -> u32 {
    dc_attr(hdc, CLR_INVALID, |dc| dc.pen_color)
}

pub unsafe extern "win64" fn SetDCBrushColor(hdc: usize, color: u32) -> u32 {
    change_device_attr(hdc, CLR_INVALID, |dc| {
        if dc.brush == stock_handle(DC_BRUSH)
            && dc.meta.as_ref().is_some_and(|rec| !rec.select_color(DC_BRUSH, color))
        {
            return CLR_INVALID;
        }
        std::mem::replace(&mut dc.brush_color, color)
    })
}

pub unsafe extern "win64" fn SetDCPenColor(hdc: usize, color: u32) -> u32 {
    change_device_attr(hdc, CLR_INVALID, |dc| {
        if dc.pen == stock_handle(DC_PEN)
            && dc.meta.as_ref().is_some_and(|rec| !rec.select_color(DC_PEN, color))
        {
            return CLR_INVALID;
        }
        std::mem::replace(&mut dc.pen_color, color)
    })
}

pub unsafe extern "win64" fn GetArcDirection(hdc: usize) -> i32 {
    dc_attr(hdc, 0, |dc| dc.arc_direction)
}

pub unsafe extern "win64" fn SetArcDirection(hdc: usize, direction: i32) -> i32 {
    if !matches!(direction, 1 | 2) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    change_device_attr(hdc, 0, |dc| {
        if !dc.emf_attr(57, &[direction as u32]) { return 0; }
        std::mem::replace(&mut dc.arc_direction, direction)
    })
}

pub unsafe extern "win64" fn GetROP2(hdc: usize) -> i32 {
    dc_attr(hdc, 0, |dc| dc.rop2)
}

pub unsafe extern "win64" fn SetROP2(hdc: usize, mode: i32) -> i32 {
    if !(1..=16).contains(&mode) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    change_device_attr(hdc, 0, |dc| {
        if !dc.emf_attr(20, &[mode as u32]) { return 0; }
        std::mem::replace(&mut dc.rop2, mode)
    })
}

pub unsafe extern "win64" fn GetTextAlign(hdc: usize) -> u32 {
    dc_attr(hdc, u32::MAX, |dc| dc.text_align)
}

pub unsafe extern "win64" fn SetTextAlign(hdc: usize, align: u32) -> u32 {
    change_device_attr(hdc, u32::MAX, |dc| {
        if !dc.emf_attr(22, &[align]) { return u32::MAX; }
        std::mem::replace(&mut dc.text_align, align)
    })
}

pub unsafe extern "win64" fn GetCurrentPositionEx(hdc: usize, out: *mut POINT) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    dc_attr(hdc, FALSE, |dc| {
        out.write_unaligned(dc.current_pos);
        TRUE
    })
}

pub unsafe extern "win64" fn MoveToEx(hdc: usize, x: i32, y: i32, old: *mut POINT) -> BOOL {
    if !old.is_null() && !guest_buffer(old, 1, true) {
        return FALSE;
    }
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.emf_attr(27, &[x as u32, y as u32]) { return FALSE; }
        if !old.is_null() {
            old.write_unaligned(dc.current_pos);
        }
        dc.current_pos = POINT { x, y };
        dc.path_move_to(POINT { x, y });
        TRUE
    })
}

pub unsafe extern "win64" fn GetBrushOrgEx(hdc: usize, out: *mut POINT) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    dc_attr(hdc, FALSE, |dc| {
        out.write_unaligned(dc.brush_org);
        TRUE
    })
}

pub unsafe extern "win64" fn SetBrushOrgEx(hdc: usize, x: i32, y: i32, old: *mut POINT) -> BOOL {
    if !old.is_null() && !guest_buffer(old, 1, true) {
        return FALSE;
    }
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.emf_attr(13, &[x as u32, y as u32]) { return FALSE; }
        if !old.is_null() {
            old.write_unaligned(dc.brush_org);
        }
        dc.brush_org = POINT { x, y };
        TRUE
    })
}

pub unsafe extern "win64" fn GetDCOrgEx(hdc: usize, out: *mut POINT) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let (hwnd, outer, display) = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return FALSE;
        };
        (dc.window, dc.is_outer(), dc.display_source)
    };
    let origin = if let Some(source) = display {
        let displays = crate::macos::display::get();
        let Some(monitor) = displays.monitors.get(source as usize) else { return FALSE; };
        POINT { x: monitor.rect.left, y: monitor.rect.top }
    } else if hwnd == 0 {
        POINT::default()
    } else if outer {
        let mut window = GdiRect::default();
        if crate::user32::window::GetWindowRect(hwnd as _, (&mut window as *mut GdiRect).cast()) == FALSE {
            return FALSE;
        }
        POINT { x: window.left, y: window.top }
    } else {
        let Some(p) = crate::user32::window::client_origin_screen(hwnd) else {
            return FALSE;
        };
        POINT { x: p.x, y: p.y }
    };
    out.write_unaligned(origin);
    TRUE
}

pub unsafe extern "win64" fn SetPixelV(hdc: usize, x: i32, y: i32, color: u32) -> BOOL {
    (batch::enqueue(hdc, x, y, color) || SetPixel(hdc, x, y, color) != CLR_INVALID) as BOOL
}

pub unsafe extern "win64" fn PtVisible(hdc: usize, x: i32, y: i32) -> BOOL {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let pt = dc.device_point(POINT { x, y });
    let bounds = dc_device_bounds(&m, dc);
    (pt.x >= bounds.left
        && pt.x < bounds.right
        && pt.y >= bounds.top
        && pt.y < bounds.bottom
        && dc.accepts(pt.x, pt.y)) as BOOL
}

pub unsafe extern "win64" fn RectVisible(hdc: usize, rect: *const GdiRect) -> BOOL {
    if !guest_buffer(rect, 1, false) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let rc = rect.read_unaligned();
    if dc.world_to_vport.eM12 != 0.0 || dc.world_to_vport.eM21 != 0.0 {
        // RectVisible has distinct rotated return codes (Microsoft Learn,
        // wingdi.h). Test the transformed polygon itself. Its bounding box
        // can contain visible corners which the source rectangle misses.
        let device = dc_device_bounds(&m, dc);
        let Some(shape) = dc.mapped_clip(rc.left, rc.top, rc.right, rc.bottom, device) else {
            return FALSE;
        };
        let visible = if let Some(clip) = dc.effective_clip() {
            let Some(overlap) = RegionData::intersect(&shape, clip) else { return FALSE };
            !overlap.rects.is_empty()
        } else {
            !shape.rects.is_empty()
        };
        return 1 + visible as BOOL;
    }
    let a = dc.device_edge(POINT {
        x: rc.left,
        y: rc.top,
    });
    let b = dc.device_edge(POINT {
        x: rc.right,
        y: rc.bottom,
    });
    let bounds = dc_device_bounds(&m, dc);
    let visible = GdiRect {
        left: a.x.min(b.x).max(bounds.left),
        top: a.y.min(b.y).max(bounds.top),
        right: a.x.max(b.x).min(bounds.right),
        bottom: a.y.max(b.y).min(bounds.bottom),
    };
    (visible.left < visible.right
        && visible.top < visible.bottom
        && dc
            .effective_clip()
            .is_none_or(|clip| clip.rect_in_region(&visible))) as BOOL
}

pub unsafe extern "win64" fn OffsetClipRgn(hdc: usize, dx: i32, dy: i32) -> i32 {
    change_device_attr(hdc, RGN_ERROR, |dc| {
        let Some(clip) = dc.clip_rgn.as_ref() else {
            return NULLREGION;
        };
        let Some(mut clip) = clip.try_clone_bands() else { return RGN_ERROR };
        // NtGdiOffsetClipRgn scales the displacement using the page mapping.
        let x = gdi_muldiv(dx, dc.vport_ext.0, dc.wnd_ext.0);
        let x = if dc.rtl() {
            let Some(x) = x.checked_neg() else { return RGN_ERROR };
            x
        } else {
            x
        };
        let y = gdi_muldiv(dy, dc.vport_ext.1, dc.wnd_ext.1);
        if !dc_ext::offset_checked(&mut clip, x, y) { return RGN_ERROR; }
        if !dc.emf_attr(26, &[dx as u32, dy as u32]) { return RGN_ERROR; }
        dc.replace_clip(Some(clip))
    })
}

pub unsafe extern "win64" fn CreatePenIndirect(pen: *const u8) -> usize {
    if !guest_buffer(pen, 16, false) {
        return 0;
    }
    let style = pen.cast::<i32>().read_unaligned();
    let width = pen.add(4).cast::<i32>().read_unaligned();
    let color = pen.add(12).cast::<u32>().read_unaligned();
    CreatePen(style, width, color)
}

pub unsafe extern "win64" fn CreateBrushIndirect(brush: *const u8) -> usize {
    if !guest_buffer(brush, 16, false) {
        return 0;
    }
    let style = brush.cast::<u32>().read_unaligned();
    let color = brush.add(4).cast::<u32>().read_unaligned();
    let hatch = brush.add(8).cast::<usize>().read_unaligned();
    match style {
        BS_SOLID => CreateSolidBrush(color),
        BS_NULL => stock_handle(NULL_BRUSH),
        BS_HATCHED => CreateHatchBrush(hatch as i32, color),
        pattern::BS_PATTERN | pattern::BS_PATTERN8X8 => CreatePatternBrush(hatch),
        pattern::BS_DIBPATTERN => CreateDIBPatternBrush(hatch as HANDLE, color),
        pattern::BS_DIBPATTERNPT => CreateDIBPatternBrushPt(hatch as *const u8, color),
        _ => {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            0
        }
    }
}

pub unsafe extern "win64" fn CreateBitmapIndirect(bmp: *const u8) -> usize {
    if !guest_buffer(bmp, 32, false) || bmp.cast::<u32>().read_unaligned() != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let width = bmp.add(4).cast::<i32>().read_unaligned();
    let height = bmp.add(8).cast::<i32>().read_unaligned();
    let planes = bmp.add(16).cast::<u16>().read_unaligned();
    let bpp = bmp.add(18).cast::<u16>().read_unaligned();
    let bits = bmp.add(24).cast::<*const u8>().read_unaligned();
    CreateBitmap(width, height, planes.into(), bpp.into(), bits)
}

pub unsafe extern "win64" fn CreateDiscardableBitmap(hdc: usize, width: i32, height: i32) -> usize {
    CreateCompatibleBitmap(hdc, width, height)
}

pub unsafe extern "win64" fn GetBitmapDimensionEx(hbm: usize, out: *mut SIZE) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = m.get(&hbm) else {
        return FALSE;
    };
    out.write_unaligned(SIZE {
        cx: bm.dimension.0,
        cy: bm.dimension.1,
    });
    TRUE
}

pub unsafe extern "win64" fn SetBitmapDimensionEx(
    hbm: usize,
    x: i32,
    y: i32,
    old: *mut SIZE,
) -> BOOL {
    if !old.is_null() && !guest_buffer(old, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = m.get_mut(&hbm) else {
        return FALSE;
    };
    if !old.is_null() {
        old.write_unaligned(SIZE {
            cx: bm.dimension.0,
            cy: bm.dimension.1,
        });
    }
    bm.dimension = (x, y);
    TRUE
}

// GetBitmapBits exposes top-down, WORD-aligned rows even for bottom-up DIB
// sections with DWORD-aligned backing. A short buffer may end inside a row.
pub unsafe extern "win64" fn GetBitmapBits(hbm: usize, count: i32, out: *mut u8) -> i32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = m.get(&hbm) else {
        return 0;
    };
    let Some(stride) = bm
        .width
        .checked_mul(bm.bpp as usize)
        .map(|b| b.div_ceil(16) * 2)
    else {
        return 0;
    };
    let Some(size) = stride
        .checked_mul(bm.height)
        .filter(|&n| n <= i32::MAX as usize)
    else {
        return 0;
    };
    if out.is_null() {
        return size as i32;
    }
    let len = if count < 0 {
        size
    } else {
        size.min(count as usize)
    };
    if len == 0 || !bm.valid_storage(stride, false) || !guest_buffer(out, len, true) {
        return 0;
    }
    // A DIB section can expose its own storage as the destination. Preserve
    // all source rows before reordering them or stripping DWORD padding.
    let mut scratch = Vec::<u8>::new();
    let target = if bm.overlaps(out, len) {
        if scratch.try_reserve_exact(len).is_err() { return 0; }
        scratch.as_mut_ptr()
    } else {
        out
    };
    for start in (0..len).step_by(stride) {
        let Some(offset) = bm.row_offset(start / stride) else { return 0 };
        let bytes = stride.min(len - start);
        std::ptr::copy_nonoverlapping(
            (bm.bits_ptr() as *const u8).add(offset), target.add(start), bytes,
        );
    }
    if target != out {
        std::ptr::copy_nonoverlapping(target, out, len);
    }
    len as i32
}

pub unsafe extern "win64" fn SetTextColor(hdc: usize, color: u32) -> u32 {
    let mut m = objs().lock().unwrap();
    match m.get_mut(&hdc) {
        Some(Obj::Dc(dc)) if dc.emf_attr(24, &[color as u32]) => std::mem::replace(&mut dc.text_color, color),
        _ => CLR_INVALID,
    }
}

pub unsafe extern "win64" fn SetBkColor(hdc: usize, color: u32) -> u32 {
    let mut m = objs().lock().unwrap();
    match m.get_mut(&hdc) {
        Some(Obj::Dc(dc)) if dc.emf_attr(25, &[color as u32]) => std::mem::replace(&mut dc.bk_color, color),
        _ => CLR_INVALID,
    }
}

pub unsafe extern "win64" fn SetBkMode(hdc: usize, mode: i32) -> i32 {
    if !matches!(mode, 1 | 2) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut m = objs().lock().unwrap();
    match m.get_mut(&hdc) {
        Some(Obj::Dc(dc)) if dc.emf_attr(18, &[mode as u32]) => std::mem::replace(&mut dc.bk_mode, mode),
        _ => 0,
    }
}

pub unsafe extern "win64" fn SetStretchBltMode(hdc: usize, mode: i32) -> i32 {
    // BLACKONWHITE (1), WHITEONBLACK (2), COLORONCOLOR (3), HALFTONE (4).
    if !(1..=4).contains(&mode) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut m = objs().lock().unwrap();
    match m.get_mut(&hdc) {
        Some(Obj::Dc(dc)) if dc.emf_attr(21, &[mode as u32]) => std::mem::replace(&mut dc.stretch_blt_mode, mode),
        _ => {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

/// Draws pre-split text lines into a DC's selected bitmap using CoreText/CoreGraphics.
///
/// Respects `dc.text_color`, `dc.bk_color`, `dc.bk_mode` (`OPAQUE = 2`), selected font metrics,
/// horizontal/vertical alignment (`DT_CENTER`, `DT_RIGHT`, `DT_VCENTER`, `DT_BOTTOM`, `DT_SINGLELINE`),
/// and clipping to `(left, top, right, bottom)` unless `DT_NOCLIP` is set.
/// Returns `false` if `hdc` is invalid or rendering fails on a bitmap-backed DC.
pub(crate) unsafe fn draw_text_lines(
    hdc: usize,
    lines: &[(&str, i32, i32)],
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    format: u32,
) -> bool {
    const DT_CENTER: u32 = 0x0001;
    const DT_RIGHT: u32 = 0x0002;
    const DT_VCENTER: u32 = 0x0004;
    const DT_BOTTOM: u32 = 0x0008;
    const DT_SINGLELINE: u32 = 0x0020;
    const DT_NOCLIP: u32 = 0x0100;
    const OPAQUE: i32 = 2;

    let (bm, epoch, font, text_rgba, bk_rgba, opaque_bg, clip, bounds) = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return false;
        };
        let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
            return dc.printer.is_none() && dc.display_source.is_none();
        };
        (
            bm.clone(),
            dx_bitmap::epoch(bm),
            resolve_font(&m, dc.font),
            colorref_to_rgba(dc.icm_color(dc.text_color)),
            colorref_to_rgba(dc.icm_color(dc.bk_color)),
            dc.bk_mode == OPAQUE,
            dc.effective_clip().cloned(),
            dc.bounds.clone(),
        )
    };

    let Ok(_guard) = dx_bitmap::text_guard(hdc, &bm, epoch) else { return false };
    if !bm.valid_pixels(true) {
        return false;
    }

    let (clip_x0, clip_y0, clip_x1, clip_y1) = if (format & DT_NOCLIP) != 0 {
        (0, 0, bm.width as i32, bm.height as i32)
    } else {
        (
            left.max(0).min(bm.width as i32),
            top.max(0).min(bm.height as i32),
            right.max(0).min(bm.width as i32),
            bottom.max(0).min(bm.height as i32),
        )
    };
    if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
        return true;
    }

    let total_h: i32 = lines.iter().fold(0i32, |acc, (_, _, h)| acc.saturating_add(*h));
    let mut cur_y = if (format & DT_SINGLELINE) != 0 {
        if (format & DT_BOTTOM) != 0 {
            bottom.saturating_sub(total_h)
        } else if (format & DT_VCENTER) != 0 {
            top.saturating_add((bottom.saturating_sub(top).saturating_sub(total_h)) / 2)
        } else {
            top
        }
    } else {
        top
    };

    let mut positioned: Vec<(&str, i32, i32, i32, i32)> = Vec::with_capacity(lines.len());
    let mut min_x = clip_x1;
    let mut min_y = clip_y1;
    let mut max_x = clip_x0;
    let mut max_y = clip_y0;

    for &(line, line_w, line_h) in lines {
        let x = if (format & DT_RIGHT) != 0 {
            right.saturating_sub(line_w)
        } else if (format & DT_CENTER) != 0 {
            left.saturating_add((right.saturating_sub(left).saturating_sub(line_w)) / 2)
        } else {
            left
        };
        if opaque_bg && line_w > 0 && line_h > 0 {
            let fx0 = x.max(clip_x0);
            let fy0 = cur_y.max(clip_y0);
            let fx1 = x.saturating_add(line_w).min(clip_x1);
            let fy1 = cur_y.saturating_add(line_h).min(clip_y1);
            for py in fy0..fy1 {
                for px in fx0..fx1 {
                    if clip.as_ref().is_none_or(|r| r.pt_in_region(px, py)) {
                        bounds.write_pixel(&bm, px, py, bk_rgba);
                    }
                }
            }
        }
        if !line.is_empty() && line_h > 0 {
            // CoreText advance can differ slightly from GDI heuristic width; allow full clip width on right.
            let lx0 = x.max(clip_x0);
            let ly0 = cur_y.max(clip_y0);
            let lx1 = clip_x1;
            let ly1 = cur_y.saturating_add(line_h).saturating_add(4).min(clip_y1);
            if lx0 < lx1 && ly0 < ly1 {
                min_x = min_x.min(lx0);
                min_y = min_y.min(ly0);
                max_x = max_x.max(lx1);
                max_y = max_y.max(ly1);
            }
            positioned.push((line, x, cur_y, line_w, line_h));
        }
        cur_y = cur_y.saturating_add(line_h);
    }

    if positioned.is_empty() || min_x >= max_x || min_y >= max_y {
        return true;
    }

    rasterize_text_coretext(&bm, &font, &positioned, min_x, min_y, max_x, max_y, text_rgba, clip.as_ref(), &[], &bounds)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn create_text_font(font: &FontData) -> *const std::ffi::c_void {
    use std::ffi::c_void;
    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFStringCreateWithBytes(alloc: *const c_void, bytes: *const u8, num_bytes: isize,
                                   encoding: u32, is_external: u8) -> *const c_void;
    }
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontCreateWithName(name: *const c_void, size: f64, matrix: *const c_void) -> *const c_void;
    }
    let pt_size = (if font.height != 0 { font.height.unsigned_abs() } else { 16 }).max(4) as f64;
    if let Some(binding) = &font.private_face {
        return font_extensions::finish_text_font(font, font_extensions::resource_text_font(binding, pt_size));
    }
    let font_name = if font.is_monospace() {
        "Courier"
    } else if !font.face.is_empty() {
        font.face.as_str()
    } else {
        "Helvetica"
    };
    let cf_font_name = CFStringCreateWithBytes(
        std::ptr::null(),
        font_name.as_ptr(),
        font_name.len() as isize,
        CF_STRING_ENCODING_UTF8,
        0,
    );
    let ct_font = if !cf_font_name.is_null() {
        let f = CTFontCreateWithName(cf_font_name, pt_size, std::ptr::null());
        CFRelease(cf_font_name);
        f
    } else {
        std::ptr::null()
    };
    font_extensions::finish_text_font(font, ct_font)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn glyph_advances(font: &FontData, glyphs: &[u16]) -> Option<Vec<i32>> {
    use std::ffi::c_void;
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontGetAdvancesForGlyphs(font: *const c_void, orientation: u32, glyphs: *const u16,
                                     advances: *mut [f64; 2], count: isize) -> f64;
        fn CFRelease(cf: *const c_void);
    }
    let ct_font = create_text_font(font);
    if ct_font.is_null() { return None; }
    let mut advances = vec![[0.0; 2]; glyphs.len()];
    CTFontGetAdvancesForGlyphs(ct_font, 1, glyphs.as_ptr(), advances.as_mut_ptr(), glyphs.len() as isize);
    CFRelease(ct_font);
    Some(advances.iter().map(|a| a[0].round() as i32).collect())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
unsafe fn glyph_advances(_font: &FontData, _glyphs: &[u16]) -> Option<Vec<i32>> {
    None
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn rasterize_text_coretext(
    bm: &BitmapData,
    font: &FontData,
    lines: &[(&str, i32, i32, i32, i32)],
    origin_x: i32,
    origin_y: i32,
    end_x: i32,
    end_y: i32,
    text_rgba: [u8; 4],
    clip: Option<&RegionData>,
    glyphs: &[(u16, i32, i32)],
    bounds: &bounds::Tracker,
) -> bool {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanTrue: *const c_void;
        fn CFRelease(cf: *const c_void);
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external: u8,
        ) -> *const c_void;
        fn CFAttributedStringCreateMutable(alloc: *const c_void, max_length: isize) -> *mut c_void;
        fn CFAttributedStringReplaceString(a_str: *mut c_void, range: CFRange, replacement: *const c_void);
        fn CFAttributedStringGetLength(a_str: *const c_void) -> isize;
        fn CFAttributedStringSetAttribute(
            a_str: *mut c_void,
            range: CFRange,
            attr_name: *const c_void,
            value: *const c_void,
        );
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextSetTextPosition(ctx: *mut c_void, x: f64, y: f64);
    }

    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontAttributeName: *const c_void;
        static kCTForegroundColorFromContextAttributeName: *const c_void;
        fn CTFontGetAscent(font: *const c_void) -> f64;
        fn CTLineCreateWithAttributedString(attr_str: *const c_void) -> *const c_void;
        fn CTLineDraw(line: *const c_void, context: *mut c_void);
        fn CTFontDrawGlyphs(font: *const c_void, glyphs: *const u16, positions: *const [f64; 2],
                            count: usize, context: *mut c_void);
    }

    let surf_w = (end_x - origin_x) as usize;
    let surf_h = (end_y - origin_y) as usize;
    let bytes_per_row = surf_w.saturating_mul(4);
    let Some(len) = bytes_per_row.checked_mul(surf_h) else { return false };
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(len).is_err() { return false; }
    pixels.resize(len, 0u8);

    let cs = CGColorSpaceCreateDeviceRGB();
    if cs.is_null() {
        return false;
    }
    let ctx = CGBitmapContextCreate(
        pixels.as_mut_ptr().cast(),
        surf_w,
        surf_h,
        8,
        bytes_per_row,
        cs,
        K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
    );
    CGColorSpaceRelease(cs);
    if ctx.is_null() {
        return false;
    }

    let pt_size = font_height(font).max(4) as f64;
    let ct_font = create_text_font(font);
    if ct_font.is_null() {
        CGContextRelease(ctx);
        return false;
    }

    let ascent = CTFontGetAscent(ct_font).clamp(1.0, pt_size);
    CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);

    for &(line, x, y, _w, line_h) in lines {
        let cf_str = CFStringCreateWithBytes(
            std::ptr::null(),
            line.as_ptr(),
            line.len() as isize,
            CF_STRING_ENCODING_UTF8,
            0,
        );
        if cf_str.is_null() {
            continue;
        }
        let attr = CFAttributedStringCreateMutable(std::ptr::null(), 0);
        if !attr.is_null() {
            CFAttributedStringReplaceString(attr, CFRange { location: 0, length: 0 }, cf_str);
            let utf16_len = CFAttributedStringGetLength(attr);
            let full_range = CFRange { location: 0, length: utf16_len };
            CFAttributedStringSetAttribute(attr, full_range, kCTFontAttributeName, ct_font);
            CFAttributedStringSetAttribute(
                attr,
                full_range,
                kCTForegroundColorFromContextAttributeName,
                kCFBooleanTrue,
            );
            let ct_line = CTLineCreateWithAttributedString(attr);
            if !ct_line.is_null() {
                let cg_x = x as f64 - origin_x as f64;
                let baseline_y = (y as f64) + ascent.min(line_h.max(1) as f64);
                let cg_y = (end_y as f64) - baseline_y;
                CGContextSetTextPosition(ctx, cg_x, cg_y);
                CTLineDraw(ct_line, ctx);
                CFRelease(ct_line);
            }
            CFRelease(attr);
        }
        CFRelease(cf_str);
    }

    if !glyphs.is_empty() {
        let ids: Vec<_> = glyphs.iter().map(|g| g.0).collect();
        let positions: Vec<_> = glyphs.iter().map(|&(_, x, y)| {
            [x as f64 - origin_x as f64, end_y as f64 - y as f64 - ascent]
        }).collect();
        CTFontDrawGlyphs(ct_font, ids.as_ptr(), positions.as_ptr(), ids.len(), ctx);
    }
    CFRelease(ct_font);
    CGContextRelease(ctx);

    for dy in 0..surf_h {
        let py = origin_y + dy as i32;
        let row_off = dy * bytes_per_row;
        for dx in 0..surf_w {
            let alpha = pixels[row_off + dx * 4 + 3];
            if alpha == 0 {
                continue;
            }
            let px = origin_x + dx as i32;
            if clip.is_some_and(|r| !r.pt_in_region(px, py)) { continue; }
            let dst = bm.get_rgba(px, py).unwrap_or([0, 0, 0, 0xFF]);
            let a = alpha as u32;
            let inv = 255 - a;
            let out_r = ((text_rgba[0] as u32 * a + dst[0] as u32 * inv + 127) / 255) as u8;
            let out_g = ((text_rgba[1] as u32 * a + dst[1] as u32 * inv + 127) / 255) as u8;
            let out_b = ((text_rgba[2] as u32 * a + dst[2] as u32 * inv + 127) / 255) as u8;
            let out_a = dst[3].max(alpha);
            bounds.write_pixel(bm, px, py, [out_r, out_g, out_b, out_a]);
        }
    }
    true
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
unsafe fn rasterize_text_coretext(
    _bm: &BitmapData,
    _font: &FontData,
    _lines: &[(&str, i32, i32, i32, i32)],
    _origin_x: i32,
    _origin_y: i32,
    _end_x: i32,
    _end_y: i32,
    _text_rgba: [u8; 4],
    _clip: Option<&RegionData>,
    _glyphs: &[(u16, i32, i32)],
    _bounds: &bounds::Tracker,
) -> bool {
    false
}

/// Renders a standard Windows frame control (`DrawFrameControl`: `DFC_CAPTION`, `DFC_MENU`,
/// `DFC_SCROLL`, `DFC_BUTTON`, `DFC_POPUPMENU`) directly onto the DC's selected bitmap.
///
/// Returns `Ok(adjusted_inset)` on success (where `adjusted_inset` is the border inset for
/// `DFCS_ADJUSTRECT`), or `Err(())` for an invalid DC or unsupported `u_type`/`u_state` combination.
pub(crate) unsafe fn draw_frame_control(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    u_type: u32,
    u_state: u32,
) -> Result<i32, ()> {
    render_frame_control(hdc, left, top, right, bottom, u_type, u_state, false, None)
}

/// RTL captions mirror the question mark, retaining the same raised button bevel.
pub(crate) unsafe fn draw_mirrored_caption_help_state(
    hdc: usize, left: i32, top: i32, right: i32, bottom: i32, state: u32,
) -> Result<i32, ()> {
    render_frame_control(hdc, left, top, right, bottom, 1, (state & !0x1f) | 4, true, None)
}

/// Menu hbmItem pseudo-bitmaps use the caption shapes without button chrome.
pub(crate) unsafe fn draw_caption_glyph(
    hdc: usize, left: i32, top: i32, right: i32, bottom: i32, glyph: u32, color: u32,
) -> Result<i32, ()> {
    if glyph > 4 { return Err(()); }
    render_frame_control(hdc, left, top, right, bottom, 1, glyph, false, Some(color))
}

#[allow(clippy::too_many_arguments)]
unsafe fn render_frame_control(
    hdc: usize, left: i32, top: i32, right: i32, bottom: i32,
    u_type: u32, u_state: u32, mirror_help: bool, caption_color: Option<u32>,
) -> Result<i32, ()> {
    const DFC_CAPTION: u32 = 1;
    const DFC_MENU: u32 = 2;
    const DFC_SCROLL: u32 = 3;
    const DFC_BUTTON: u32 = 4;
    const DFC_POPUPMENU: u32 = 5;

    const DFCS_INACTIVE: u32 = 0x0100;
    const DFCS_PUSHED: u32 = 0x0200;
    const DFCS_CHECKED: u32 = 0x0400;
    const DFCS_FLAT: u32 = 0x4000;
    const DFCS_MONO: u32 = 0x8000;

    // Validate control type & subtype up front (never fake success on unsupported control types).
    let sub = u_state & 0x001F;
    let supported = match u_type {
        DFC_CAPTION => matches!(sub, 0..=4), // CLOSE, MIN, MAX, RESTORE, HELP
        DFC_MENU | DFC_POPUPMENU => matches!(sub, 0 | 1 | 2 | 4), // ARROW, CHECK, BULLET, ARROWRIGHT
        DFC_SCROLL => matches!(sub, 0 | 1 | 2 | 3 | 5 | 8 | 0x10), // UP, DOWN, LEFT, RIGHT, COMBOBOX, SIZEGRIP, SIZEGRIPRIGHT
        DFC_BUTTON => matches!(sub, 0 | 1 | 2 | 4 | 8 | 0x10), // CHECK, RADIOIMAGE, RADIOMASK, RADIO, 3STATE, PUSH
        _ => false,
    };
    if !supported {
        log::warn!("gdi32: DrawFrameControl unsupported u_type={u_type} u_state={u_state:#x}");
        return Err(());
    }

    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else { return Err(()); };
    let inset = if caption_color.is_some() { 0 } else if (u_state & (DFCS_FLAT | DFCS_MONO)) != 0 { 1 } else { 2 };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return if dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) { Ok(inset) } else { Err(()) };
    };
    if !bm.valid_pixels(true) || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32)
        || dc.world_to_vport.eM12 != 0.0 || dc.world_to_vport.eM21 != 0.0
    {
        return Err(());
    }

    let a = dc.device_edge(POINT { x: left, y: top });
    let b = dc.device_edge(POINT { x: right, y: bottom });
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    if x0 == x1 || y0 == y1 || x1 <= 0 || y1 <= 0
        || x0 >= bm.width as i32 || y0 >= bm.height as i32
    {
        return Ok(inset);
    }
    let w = x1.checked_sub(x0).ok_or(())?;
    let h = y1.checked_sub(y0).ok_or(())?;
    if w > 32768 || h > 32768 || w * h > 1 << 26
        || x1 > i32::MAX - 32 || y1 > i32::MAX - 32
    {
        return Err(());
    }

    const FACE: [u8; 4] = [0xD4, 0xD4, 0xD4, 0xFF];
    const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const BLACK: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];
    const SHADOW: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];
    const DARK: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];

    let inactive = (u_state & DFCS_INACTIVE) != 0;
    let pushed = (u_state & DFCS_PUSHED) != 0;
    let checked = (u_state & DFCS_CHECKED) != 0;
    let flat = (u_state & DFCS_FLAT) != 0;
    let mono = (u_state & DFCS_MONO) != 0;

    let fg = match caption_color {
        Some(rgb) => colorref_to_rgba(dc.resolve_color(&m, rgb)),
        None if inactive => SHADOW,
        None => BLACK,
    };
    let shift = if pushed { 1 } else { 0 };

    let fill_rect = |rx0: i32, ry0: i32, rx1: i32, ry1: i32, c: [u8; 4]| {
        let cx0 = rx0.max(x0).max(0).min(bm.width as i32);
        let cy0 = ry0.max(y0).max(0).min(bm.height as i32);
        let cx1 = rx1.min(x1).min(bm.width as i32);
        let cy1 = ry1.min(y1).min(bm.height as i32);
        for py in cy0..cy1 {
            for px in cx0..cx1 {
                if dc.accepts(px, py) { dc.bounds.write_pixel(bm, px, py, c); }
            }
        }
    };
    let set_px = |px: i32, py: i32, c: [u8; 4]| {
        if px >= x0 && px < x1 && py >= y0 && py < y1 && dc.accepts(px, py) {
            dc.bounds.write_pixel(bm, px, py, c);
        }
    };
    let draw_line = |ax: i32, ay: i32, bx: i32, by: i32, c: [u8; 4]| {
        let steps = (bx - ax).abs().max((by - ay).abs()).max(1);
        for s in 0..=steps {
            let px = ax + ((bx - ax) * s + steps / 2) / steps;
            let py = ay + ((by - ay) * s + steps / 2) / steps;
            set_px(px, py, c);
        }
    };
    let draw_bevel = |sunken: bool, bg: [u8; 4]| {
        fill_rect(x0, y0, x1, y1, bg);
        if flat || mono {
            let border = if mono { BLACK } else { DARK };
            fill_rect(x0, y0, x1, y0 + 1, border);
            fill_rect(x0, y1 - 1, x1, y1, border);
            fill_rect(x0, y0, x0 + 1, y1, border);
            fill_rect(x1 - 1, y0, x1, y1, border);
        } else if sunken {
            fill_rect(x0, y0, x1, y0 + 1, SHADOW);
            fill_rect(x0, y0, x0 + 1, y1, SHADOW);
            fill_rect(x0 + 1, y0 + 1, x1 - 1, y0 + 2, DARK);
            fill_rect(x0 + 1, y0 + 1, x0 + 2, y1 - 1, DARK);
            fill_rect(x0, y1 - 1, x1, y1, WHITE);
            fill_rect(x1 - 1, y0, x1, y1, WHITE);
        } else {
            fill_rect(x0, y0, x1, y0 + 1, WHITE);
            fill_rect(x0, y0, x0 + 1, y1, WHITE);
            fill_rect(x0, y1 - 1, x1, y1, DARK);
            fill_rect(x1 - 1, y0, x1, y1, DARK);
            if w > 2 && h > 2 {
                fill_rect(x0 + 1, y1 - 2, x1 - 1, y1 - 1, SHADOW);
                fill_rect(x1 - 2, y0 + 1, x1 - 1, y1 - 1, SHADOW);
            }
        }
    };
    let draw_checkmark = |cx0: i32, cy0: i32, cw: i32, ch: i32, c: [u8; 4]| {
        let p0x = cx0 + cw / 5;
        let p0y = cy0 + ch / 2;
        let p1x = cx0 + (cw * 2) / 5;
        let p1y = cy0 + (ch * 3) / 4;
        let p2x = cx0 + (cw * 4) / 5;
        let p2y = cy0 + ch / 4;
        for dy in 0..=1 {
            draw_line(p0x, p0y + dy, p1x, p1y + dy, c);
            draw_line(p1x, p1y + dy, p2x, p2y + dy, c);
        }
    };
    let draw_triangle = |dir: u32, cx: i32, cy: i32, r: i32, c: [u8; 4]| {
        let rad = r.max(2);
        match dir {
            0 => {
                // Up
                for dy in -rad..=rad {
                    let span = ((dy + rad) * rad) / (2 * rad).max(1);
                    for dx in -span..=span {
                        set_px(cx + dx, cy + dy, c);
                    }
                }
            }
            1 => {
                // Down
                for dy in -rad..=rad {
                    let span = ((rad - dy) * rad) / (2 * rad).max(1);
                    for dx in -span..=span {
                        set_px(cx + dx, cy + dy, c);
                    }
                }
            }
            2 => {
                // Left
                for dx in -rad..=rad {
                    let span = ((dx + rad) * rad) / (2 * rad).max(1);
                    for dy in -span..=span {
                        set_px(cx + dx, cy + dy, c);
                    }
                }
            }
            _ => {
                // Right
                for dx in -rad..=rad {
                    let span = ((rad - dx) * rad) / (2 * rad).max(1);
                    for dy in -span..=span {
                        set_px(cx + dx, cy + dy, c);
                    }
                }
            }
        }
    };

    let cx = x0 + w / 2 + shift;
    let cy = y0 + h / 2 + shift;
    let pad = (w.min(h) / 4).max(2);

    match u_type {
        DFC_BUTTON => match sub {
            0x10 => {
                // DFCS_BUTTONPUSH
                draw_bevel(pushed || checked, if mono { WHITE } else { FACE });
            }
            0 | 8 => {
                // DFCS_BUTTONCHECK / DFCS_BUTTON3STATE
                let bg = if pushed || inactive || (sub == 8 && checked) { FACE } else { WHITE };
                draw_bevel(true, bg);
                if checked {
                    draw_checkmark(x0 + 2, y0 + 2, (w - 4).max(4), (h - 4).max(4), fg);
                }
            }
            1 | 2 | 4 => {
                // DFCS_BUTTONRADIO / RADIOIMAGE / RADIOMASK
                let bg = if pushed || inactive { FACE } else { WHITE };
                let rad = (w.min(h) / 2 - 1).max(2);
                let r_out2 = rad * rad;
                let r_in2 = (rad - 2).max(1) * (rad - 2).max(1);
                let dot_r2 = (rad / 2).max(1) * (rad / 2).max(1);
                let rcx = x0 + w / 2;
                let rcy = y0 + h / 2;
                for py in y0..y1 {
                    for px in x0..x1 {
                        let dx = px - rcx;
                        let dy = py - rcy;
                        let d2 = dx * dx + dy * dy;
                        if d2 <= r_out2 {
                            if d2 >= r_in2 {
                                let edge = if flat || mono { BLACK } else if dx + dy < 0 { DARK } else { WHITE };
                                set_px(px, py, edge);
                            } else if checked && d2 <= dot_r2 {
                                set_px(px, py, fg);
                            } else {
                                set_px(px, py, bg);
                            }
                        }
                    }
                }
            }
            _ => return Err(()),
        },
        DFC_CAPTION => {
            if caption_color.is_none() {
                draw_bevel(pushed, if mono { WHITE } else { FACE });
            }
            let gx0 = x0 + pad + shift;
            let gy0 = y0 + pad + shift;
            let gx1 = (x1 - pad - 1 + shift).max(gx0);
            let gy1 = (y1 - pad - 1 + shift).max(gy0);
            match sub {
                0 => {
                    // DFCS_CAPTIONCLOSE: 'X'
                    draw_line(gx0, gy0, gx1, gy1, fg);
                    draw_line(gx0 + 1, gy0, gx1, gy1 - 1, fg);
                    draw_line(gx0, gy1, gx1, gy0, fg);
                    draw_line(gx0 + 1, gy1, gx1, gy0 + 1, fg);
                }
                1 => {
                    // DFCS_CAPTIONMIN: bottom underscore bar
                    fill_rect(gx0, gy1 - 1, gx1 + 1, gy1 + 1, fg);
                }
                2 => {
                    // DFCS_CAPTIONMAX: hollow box with thick top bar
                    fill_rect(gx0, gy0, gx1 + 1, gy0 + 2, fg);
                    draw_line(gx0, gy0, gx0, gy1, fg);
                    draw_line(gx1, gy0, gx1, gy1, fg);
                    draw_line(gx0, gy1, gx1, gy1, fg);
                }
                3 => {
                    // DFCS_CAPTIONRESTORE: overlapping back + front boxes
                    let mid_x = gx0 + (gx1 - gx0) / 2;
                    let mid_y = gy0 + (gy1 - gy0) / 2;
                    draw_line(mid_x, gy0, gx1, gy0, fg);
                    draw_line(gx1, gy0, gx1, mid_y + 1, fg);
                    fill_rect(gx0, mid_y, mid_x + 2, mid_y + 2, fg);
                    draw_line(gx0, mid_y, gx0, gy1, fg);
                    draw_line(mid_x + 1, mid_y, mid_x + 1, gy1, fg);
                    draw_line(gx0, gy1, mid_x + 1, gy1, fg);
                }
                4 => {
                    // DFCS_CAPTIONHELP: '?' glyph
                    draw_line(gx0 + 1, gy0, gx1 - 1, gy0, fg);
                    let side = if mirror_help { gx0 + 1 } else { gx1 - 1 };
                    let stem = if mirror_help { gx0 + (gx1 - cx) } else { cx };
                    draw_line(side, gy0, side, cy, fg);
                    draw_line(side, cy, stem, cy, fg);
                    draw_line(stem, cy, stem, gy1 - 2, fg);
                    set_px(stem, gy1, fg);
                }
                _ => return Err(()),
            }
        }
        DFC_SCROLL => {
            draw_bevel(pushed, if mono { WHITE } else { FACE });
            let r = (w.min(h) / 4).max(2);
            match sub {
                0 => draw_triangle(0, cx, cy, r, fg), // UP
                1 | 5 => draw_triangle(1, cx, cy, r, fg), // DOWN / COMBOBOX
                2 => draw_triangle(2, cx, cy, r, fg), // LEFT
                3 => draw_triangle(3, cx, cy, r, fg), // RIGHT
                8 | 0x10 => {
                    // SIZEGRIP / SIZEGRIPRIGHT: three diagonal grip stripes
                    for step in [4, 8, 12] {
                        if sub == 8 {
                            draw_line(x1 - step, y1 - 1, x1 - 1, y1 - step, fg);
                        } else {
                            draw_line(x0 + step, y1 - 1, x0 + 1, y1 - step, fg);
                        }
                    }
                }
                _ => return Err(()),
            }
        }
        DFC_MENU | DFC_POPUPMENU => {
            fill_rect(x0, y0, x1, y1, WHITE);
            let r = (w.min(h) / 4).max(2);
            match sub {
                0 => draw_triangle(3, cx, cy, r, fg), // DFCS_MENUARROW (right)
                1 => draw_checkmark(x0 + 2, y0 + 2, (w - 4).max(4), (h - 4).max(4), fg), // DFCS_MENUCHECK
                2 => {
                    // DFCS_MENUBULLET
                    let br2 = r * r;
                    for dy in -r..=r {
                        for dx in -r..=r {
                            if dx * dx + dy * dy <= br2 {
                                set_px(cx + dx, cy + dy, fg);
                            }
                        }
                    }
                }
                4 => draw_triangle(2, cx, cy, r, fg), // DFCS_MENUARROWRIGHT (left)
                _ => return Err(()),
            }
        }
        _ => return Err(()),
    }

    Ok(inset)
}

pub unsafe extern "win64" fn TextOutW(
    hdc: usize,
    x: i32,
    y: i32,
    s: LPCWSTR,
    count: i32,
) -> BOOL {
    ExtTextOutW(hdc, x, y, 0, std::ptr::null(), s, count as u32, std::ptr::null())
}

// The GDI and WGL entry points operate on the same format table and DC.
pub unsafe extern "win64" fn ChoosePixelFormat(hdc: usize, ppfd: *const u8) -> i32 {
    super::opengl32::wglChoosePixelFormat(hdc, ppfd.cast())
}

pub unsafe extern "win64" fn SetPixelFormat(hdc: usize, fmt: i32, ppfd: *const u8) -> BOOL {
    super::opengl32::wglSetPixelFormat(hdc, fmt, ppfd.cast())
}

pub unsafe extern "win64" fn GetPixelFormat(hdc: usize) -> i32 {
    super::opengl32::wglGetPixelFormat(hdc)
}

pub unsafe extern "win64" fn DescribePixelFormat(hdc: usize, fmt: i32, size: u32, desc: *mut u8) -> i32 {
    super::opengl32::wglDescribePixelFormat(hdc, fmt, size, desc.cast())
}

pub unsafe extern "win64" fn GdiDescribePixelFormat(hdc: usize, fmt: i32, size: u32, desc: *mut u8) -> i32 {
    DescribePixelFormat(hdc, fmt, size, desc)
}

pub unsafe extern "win64" fn GdiSetPixelFormat(hdc: usize, fmt: i32, ppfd: *const u8) -> BOOL {
    SetPixelFormat(hdc, fmt, ppfd)
}

pub unsafe extern "win64" fn GdiSwapBuffers(hdc: usize) -> BOOL {
    SwapBuffers(hdc)
}

pub unsafe extern "win64" fn SwapBuffers(hdc: usize) -> BOOL {
    crate::misc::opengl32::wglSwapBuffers(hdc)
}

pub unsafe extern "win64" fn SetPixel(hdc: usize, x: i32, y: i32, color: u32) -> u32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return CLR_INVALID;
    };
    if dc.info_dc {
        return CLR_INVALID;
    }
    if let Some(rec) = &dc.meta {
        let p = dc.device_point(POINT { x, y });
        return if rec.write(15, &[x as u32, y as u32, color], &[], [p.x,p.y,p.x,p.y]) {
            color
        } else { CLR_INVALID };
    }
    let POINT { x, y } = dc.device_point(POINT { x, y });
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return CLR_INVALID;
    };
    if !bm.valid_pixels(true) || !dc.accepts(x, y) { return CLR_INVALID; }
    if color >> 16 == 0x10ff && !bm.colors.is_empty() {
        // DIBINDEX chooses the specified index even for duplicated colors.
        let i = color as u16 as usize;
        let index = if i < bm.colors.len() { i } else { 0 };
        return if bm.set_index(x as usize, y as usize, index as u8) {
            dc.bounds.point(x, y);
            bm.colors[index]
        } else {
            CLR_INVALID
        };
    }
    let rgb = dc.resolve_color(&m, color);
    if !dc.bounds.write_pixel(bm, x, y, colorref_to_rgba(rgb)) { return CLR_INVALID; }
    if bm.bpp <= 16 {
        bm.get_rgba(x, y).map_or(CLR_INVALID, rgba_to_colorref)
    } else {
        rgb
    }
}

pub unsafe extern "win64" fn GetPixel(hdc: usize, x: i32, y: i32) -> u32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return CLR_INVALID;
    };
    let POINT { x, y } = dc.device_point(POINT { x, y });
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return CLR_INVALID;
    };
    if !bm.valid_pixels(false) || !dc.accepts(x, y) {
        return CLR_INVALID;
    }
    bm.get_rgba(x, y).map_or(CLR_INVALID, rgba_to_colorref)
}

pub unsafe extern "win64" fn CreateBitmap(
    cx: i32,
    cy: i32,
    planes: u32,
    bpp: u32,
    init_bits: *const u8,
) -> usize {
    dib::create_bitmap(cx, cy, planes, bpp, init_bits, None)
}

pub unsafe extern "win64" fn CreateDCW(
    driver: LPCWSTR,
    device: LPCWSTR,
    _output: LPCWSTR,
    _init_data: *const u8,
) -> usize {
    printer::create_device_context(driver.cast(), device.cast(), _output.cast(), _init_data, true, false)
}

pub unsafe extern "win64" fn CreateDCA(
    driver: LPCSTR,
    device: LPCSTR,
    _output: LPCSTR,
    _init_data: *const u8,
) -> usize {
    printer::create_device_context(driver.cast(), device.cast(), _output.cast(), _init_data, false, false)
}

fn is_pattern_only_rop(rop: u32) -> bool {
    // A ROP3 is a truth table indexed by (pattern, source, destination).
    let op = (rop >> 16) as u8;
    (op ^ (op >> 2)) & 0x33 == 0
}

fn hatch_pixel_on(hatch: usize, x: i32, y: i32) -> bool {
    let hx = x.rem_euclid(8);
    let hy = y.rem_euclid(8);
    match hatch {
        HS_HORIZONTAL => hy == 4,
        HS_VERTICAL => hx == 4,
        HS_FDIAGONAL => hx == hy,
        HS_BDIAGONAL => hx + hy == 7,
        HS_CROSS => hx == 4 || hy == 4,
        HS_DIAGCROSS => hx == hy || hx + hy == 7,
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn apply_pat_rop(
    bm: &BitmapData,
    brush: &BrushData,
    dc: &DcState,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    rop: u32,
) -> BOOL {
    if !bm.valid_pixels(true) {
        return FALSE;
    }
    if w == 0 || h == 0 {
        return TRUE;
    }
    let (x0, x1) = if w >= 0 { (x, x.saturating_add(w)) } else { (x.saturating_add(w), x) };
    let (y0, y1) = if h >= 0 { (y, y.saturating_add(h)) } else { (y.saturating_add(h), y) };
    let cx0 = x0.max(0).min(bm.width as i32);
    let cx1 = x1.max(0).min(bm.width as i32);
    let cy0 = y0.max(0).min(bm.height as i32);
    let cy1 = y1.max(0).min(bm.height as i32);
    if cx0 >= cx1 || cy0 >= cy1 {
        return TRUE;
    }
    for py in cy0..cy1 {
        for px in cx0..cx1 {
            if !dc.accepts(px, py) { continue; }
            let Some(dst) = bm.get_rgba(px, py) else { continue; };
            if let Some(value) = raster_pixel(dc, brush, px, py, dst, [0; 4], rop) {
                dc.bounds.write_pixel(bm, px, py, value);
            }
        }
    }
    TRUE
}

fn raster_pixel(
    dc: &DcState, brush: &BrushData, x: i32, y: i32, dst: [u8; 4], src: [u8; 4], rop: u32,
) -> Option<[u8; 4]> {
    // Common ROPs preserve the source alpha for copies and destination
    // alpha for logical operations, matching the bitmap blitter.
    let value = match rop {
        BLACKNESS => [0, 0, 0, 0xff],
        WHITENESS => [0xff; 4],
        DSTINVERT => [!dst[0], !dst[1], !dst[2], dst[3]],
        PATCOPY => paint::brush_at(dc, brush, x, y)?,
        PATINVERT => {
            let p = paint::brush_at(dc, brush, x, y)?;
            [dst[0] ^ p[0], dst[1] ^ p[1], dst[2] ^ p[2], dst[3]]
        }
        SRCCOPY => src,
        SRCINVERT => [dst[0] ^ src[0], dst[1] ^ src[1], dst[2] ^ src[2], dst[3]],
        SRCPAINT => [dst[0] | src[0], dst[1] | src[1], dst[2] | src[2], dst[3]],
        SRCAND => [dst[0] & src[0], dst[1] & src[1], dst[2] & src[2], dst[3]],
        NOTSRCCOPY => [!src[0], !src[1], !src[2], src[3]],
        _ => {
            let code = (rop >> 16) as u8;
            let p = if (code ^ (code >> 4)) & 0xf != 0 {
                u32::from_le_bytes(paint::brush_at(dc, brush, x, y)?)
            } else { 0 };
            let s = u32::from_le_bytes(src);
            let d = u32::from_le_bytes(dst);
            let mut result = 0u32;
            for n in 0..8 {
                if code & (1 << n) == 0 { continue; }
                let pattern = if n & 4 == 0 { !p } else { p };
                let source = if n & 2 == 0 { !s } else { s };
                let dest = if n & 1 == 0 { !d } else { d };
                result |= pattern & source & dest;
            }
            let [r, g, b, _] = result.to_le_bytes();
            [r, g, b, dst[3]]
        }
    };
    Some(value)
}

pub unsafe extern "win64" fn BitBlt(
    dst: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    src: usize,
    x1: i32,
    y1: i32,
    rop: u32,
) -> BOOL {
    // Matching source/destination extents share the clipped, overlap-safe
    // transfer path. A zero extent is an empty GDI operation.
    blit::transfer(dst, x, y, cx, cy, src, x1, y1, cx, cy, rop, None, blit::CopyMode::Device)
}

const BLACKONWHITE: i32 = 1;
const WHITEONBLACK: i32 = 2;
const COLORONCOLOR: i32 = 3;
const HALFTONE: i32 = 4;

#[allow(clippy::too_many_arguments)]
unsafe fn sample_stretch_pixel(
    src_bm: &BitmapData,
    sx_start: i32,
    sy_start: i32,
    src_w: i64,
    src_h: i64,
    dst_w: i64,
    dst_h: i64,
    sample_x: i64,
    sample_y: i64,
    mode: i32,
) -> Option<[u8; 4]> {
    sample_stretch_pixel_filtered(src_bm, sx_start, sy_start, src_w, src_h, dst_w,
                                  dst_h, sample_x, sample_y, mode, SampleFilter::default())
}

#[derive(Default)]
struct SampleFilter<'a> {
    adjustment: Option<&'a adjust::Adjustment>,
    color_dc: Option<&'a DcState>,
    coverage: Option<&'a dib::Coverage>,
}

#[allow(clippy::too_many_arguments)]
unsafe fn sample_stretch_pixel_filtered(
    src_bm: &BitmapData,
    sx_start: i32, sy_start: i32, src_w: i64, src_h: i64,
    dst_w: i64, dst_h: i64, sample_x: i64, sample_y: i64, mode: i32,
    filter: SampleFilter<'_>,
) -> Option<[u8; 4]> {
    let sample = |x, y| {
        if filter.coverage.is_some_and(|c| !c.contains(x,y)) { return None; }
        let value = src_bm.get_rgba(x, y)?;
        let value = filter.color_dc.map_or(value, |dc| dc.icm_pixel(value));
        Some(filter.adjustment.map_or(value, |adjust| adjust.apply(value)))
    };
    match mode {
        COLORONCOLOR => {
            let sx = sx_start.saturating_add(((sample_x * src_w) / dst_w) as i32);
            let sy = sy_start.saturating_add(((sample_y * src_h) / dst_h) as i32);
            sample(sx, sy)
        }
        BLACKONWHITE | WHITEONBLACK => {
            let x0 = (sample_x * src_w) / dst_w;
            let x1 = (((sample_x + 1) * src_w) / dst_w).max(x0 + 1).min(src_w);
            let y0 = (sample_y * src_h) / dst_h;
            let y1 = (((sample_y + 1) * src_h) / dst_h).max(y0 + 1).min(src_h);
            let x0 = x0.max(-(sx_start as i64));
            let x1 = x1.min(src_bm.width as i64 - sx_start as i64);
            let y0 = y0.max(-(sy_start as i64));
            let y1 = y1.min(src_bm.height as i64 - sy_start as i64);
            if x0 >= x1 || y0 >= y1 { return None; }
            let mut acc: Option<[u8; 4]> = None;
            for ry in y0..y1 {
                let sy = sy_start.saturating_add(ry as i32);
                for rx in x0..x1 {
                    let sx = sx_start.saturating_add(rx as i32);
                    if let Some(px) = sample(sx, sy) {
                        acc = Some(match acc {
                            None => px,
                            Some(cur) if mode == BLACKONWHITE => [
                                cur[0] & px[0],
                                cur[1] & px[1],
                                cur[2] & px[2],
                                cur[3] & px[3],
                            ],
                            Some(cur) => [
                                cur[0] | px[0],
                                cur[1] | px[1],
                                cur[2] | px[2],
                                cur[3] | px[3],
                            ],
                        });
                    }
                }
            }
            acc
        }
        HALFTONE => {
            // Area-weighted box average when shrinking on either axis; bilinear interpolation
            // when enlarging on both axes (and exact identity when 1:1).
            if src_w > dst_w || src_h > dst_h {
                let u0 = (sample_x as f64) * (src_w as f64) / (dst_w as f64);
                let u1 = ((sample_x + 1) as f64) * (src_w as f64) / (dst_w as f64);
                let v0 = (sample_y as f64) * (src_h as f64) / (dst_h as f64);
                let v1 = ((sample_y + 1) as f64) * (src_h as f64) / (dst_h as f64);
                let ix0 = (u0.floor() as i64).max(0);
                let ix1 = (u1.ceil() as i64).max(ix0 + 1).min(src_w);
                let iy0 = (v0.floor() as i64).max(0);
                let iy1 = (v1.ceil() as i64).max(iy0 + 1).min(src_h);
                let ix0 = ix0.max(-(sx_start as i64));
                let ix1 = ix1.min(src_bm.width as i64 - sx_start as i64);
                let iy0 = iy0.max(-(sy_start as i64));
                let iy1 = iy1.min(src_bm.height as i64 - sy_start as i64);
                if ix0 >= ix1 || iy0 >= iy1 { return None; }
                let mut sum = [0.0f64; 4];
                let mut wsum = 0.0f64;
                for ry in iy0..iy1 {
                    let wy = (v1.min((ry + 1) as f64) - v0.max(ry as f64)).max(0.0);
                    if wy <= 0.0 {
                        continue;
                    }
                    let sy = sy_start.saturating_add(ry as i32);
                    for rx in ix0..ix1 {
                        let wx = (u1.min((rx + 1) as f64) - u0.max(rx as f64)).max(0.0);
                        let w = wx * wy;
                        if w <= 0.0 {
                            continue;
                        }
                        let sx = sx_start.saturating_add(rx as i32);
                        if let Some(px) = sample(sx, sy) {
                            for c in 0..4 {
                                sum[c] += (px[c] as f64) * w;
                            }
                            wsum += w;
                        }
                    }
                }
                if wsum > 0.0 {
                    Some([
                        (sum[0] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[1] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[2] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[3] / wsum).round().clamp(0.0, 255.0) as u8,
                    ])
                } else {
                    None
                }
            } else {
                let fx = ((sample_x as f64 + 0.5) * (src_w as f64 / dst_w as f64) - 0.5)
                    .clamp(0.0, (src_w - 1) as f64);
                let fy = ((sample_y as f64 + 0.5) * (src_h as f64 / dst_h as f64) - 0.5)
                    .clamp(0.0, (src_h - 1) as f64);
                let x0 = fx.floor() as i64;
                let y0 = fy.floor() as i64;
                let x1 = (x0 + 1).min(src_w - 1);
                let y1 = (y0 + 1).min(src_h - 1);
                let tx = fx - (x0 as f64);
                let ty = fy - (y0 as f64);
                let samples = [
                    ((x0, y0), (1.0 - tx) * (1.0 - ty)),
                    ((x1, y0), tx * (1.0 - ty)),
                    ((x0, y1), (1.0 - tx) * ty),
                    ((x1, y1), tx * ty),
                ];
                let mut sum = [0.0f64; 4];
                let mut wsum = 0.0f64;
                for ((rx, ry), w) in samples {
                    if w <= 0.0 {
                        continue;
                    }
                    let sx = sx_start.saturating_add(rx as i32);
                    let sy = sy_start.saturating_add(ry as i32);
                    if let Some(px) = sample(sx, sy) {
                        for c in 0..4 {
                            sum[c] += (px[c] as f64) * w;
                        }
                        wsum += w;
                    }
                }
                if wsum > 0.0 {
                    Some([
                        (sum[0] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[1] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[2] / wsum).round().clamp(0.0, 255.0) as u8,
                        (sum[3] / wsum).round().clamp(0.0, 255.0) as u8,
                    ])
                } else {
                    None
                }
            }
        }
        _ => {
            let sx = sx_start.saturating_add(((sample_x * src_w) / dst_w) as i32);
            let sy = sy_start.saturating_add(((sample_y * src_h) / dst_h) as i32);
            sample(sx, sy)
        }
    }
}

// Darwin packs adjacent 32-bit stack arguments. The Win64 dispatcher
// supplies a separate eight-byte slot for each width, height and operation.
mod blit {
    use super::*;

    #[derive(Clone, Copy)]
    pub(super) enum CopyMode<'a> {
        Device,
        Stretch,
        Dib(Option<&'a dib::Coverage>),
        StretchDib(Option<&'a dib::Coverage>),
    }

    pub unsafe extern "win64" fn StretchBlt(
        dst: usize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        src: usize,
        x1: i32,
        y1: i32,
        w1: i32,
        h1: i32,
        rop: u32,
    ) -> BOOL {
        transfer(dst, x, y, cx, cy, src, x1, y1, w1, h1, rop, None, CopyMode::Stretch)
    }

    pub unsafe extern "win64" fn GdiTransparentBlt(
        dst: usize, x: i32, y: i32, cx: i32, cy: i32, src: usize,
        x1: i32, y1: i32, w1: i32, h1: i32, key: u32,
    ) -> BOOL {
        if cx < 0 || cy < 0 || w1 < 0 || h1 < 0 {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        transfer(dst, x, y, cx, cy, src, x1, y1, w1, h1, SRCCOPY, Some(key & 0x00ff_ffff), CopyMode::Device)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn transfer(
        dst: usize, x: i32, y: i32, cx: i32, cy: i32, src: usize,
        x1: i32, y1: i32, w1: i32, h1: i32, rop: u32, key: Option<u32>, mode: CopyMode<'_>,
    ) -> BOOL {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dst_dc)) = m.get(&dst) else {
            return FALSE;
        };
        if let Some(rec) = &dst_dc.meta {
            if is_pattern_only_rop(rop) { return rec.pat_blt(dst_dc, [x,y,cx,cy], rop) as BOOL; }
            let kind = if key.is_some() { 116 } else if matches!(mode, CopyMode::Device) { 76 } else { 77 };
            return rec.bitmap(dst_dc, &m, src, kind, [x,y,cx,cy], [x1,y1,w1,h1], key.unwrap_or(rop));
        }
        let Some(Obj::Bitmap(dst_bm)) = m.get(&dst_dc.bitmap) else {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };
        let Some((x, y, cx, cy)) = dst_dc.device_transfer_rop(x, y, cx, cy, rop) else { return FALSE };
        if is_pattern_only_rop(rop) {
            let brush = dst_dc.brush(&m, dst_dc.brush);
            return apply_pat_rop(dst_bm, &brush, dst_dc, x, y, cx, cy, rop);
        }
        if cx == 0 || cy == 0 || w1 == 0 || h1 == 0 {
            return TRUE;
        }
        let Some(Obj::Dc(src_dc)) = m.get(&src) else {
            return FALSE;
        };
        let Some(Obj::Bitmap(src_bm)) = m.get(&src_dc.bitmap) else {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };

        let Some((x1, y1, w1, h1)) = src_dc.device_transfer_rop(x1, y1, w1, h1, rop) else { return FALSE };
        if w1 == 0 || h1 == 0 { return TRUE; }

        let brush = dst_dc.brush(&m, dst_dc.brush);
        copy_pixels(dst_dc, dst_bm, (x, y, cx, cy), src_bm, (x1, y1, w1, h1), rop, key, &brush, mode)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn copy_pixels(
        dst_dc: &DcState, dst_bm: &BitmapData, (x, y, cx, cy): (i32, i32, i32, i32),
        src_bm: &BitmapData, (x1, y1, w1, h1): (i32, i32, i32, i32),
        rop: u32, key: Option<u32>, brush: &BrushData, mode: CopyMode<'_>,
    ) -> BOOL {
        if !dst_bm.valid_pixels(true) || !src_bm.valid_pixels(false)
            || !matches!(dst_bm.bpp, 1 | 4 | 8 | 16 | 24 | 32)
            || !matches!(src_bm.bpp, 1 | 4 | 8 | 16 | 24 | 32)
        {
            return FALSE;
        }
        if cx == 0 || cy == 0 || w1 == 0 || h1 == 0 { return TRUE; }
        // Wine's transparent transfer first creates a COLORONCOLOR work bitmap.
        let stretch_mode = if key.is_some() { COLORONCOLOR } else { dst_dc.stretch_blt_mode };
        let dst_w = cx.unsigned_abs() as i64;
        let dst_h = cy.unsigned_abs() as i64;
        let src_w = w1.unsigned_abs() as i64;
        let src_h = h1.unsigned_abs() as i64;
        let flip_x = (cx < 0) != (w1 < 0);
        let flip_y = (cy < 0) != (h1 < 0);
        let dx_start = if cx >= 0 { x } else { x.saturating_add(cx) };
        let dy_start = if cy >= 0 { y } else { y.saturating_add(cy) };
        let sx_start = if w1 >= 0 { x1 } else { x1.saturating_add(w1) };
        let sy_start = if h1 >= 0 { y1 } else { y1.saturating_add(h1) };

        // Crop before reserving storage. Guest extents can span the signed
        // coordinate range while only a few pixels intersect the bitmap.
        let x0 = (-(dx_start as i64)).max(0);
        let x2 = (dst_bm.width as i64 - dx_start as i64).min(dst_w);
        let y0 = (-(dy_start as i64)).max(0);
        let y2 = (dst_bm.height as i64 - dy_start as i64).min(dst_h);
        if x0 >= x2 || y0 >= y2 { return TRUE; }
        let tw = (x2 - x0) as usize;
        let th = (y2 - y0) as usize;
        let Some(total) = tw.checked_mul(th).filter(|&n| n <= 1 << 26) else { return FALSE };
        let mut tmp = Vec::new();
        if tmp.try_reserve_exact(total).is_err() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        // Only StretchBlt and StretchDIBits in HALFTONE mode adjust source
        // values. Do this before averaging to preserve nonlinear gamma.
        let adjustment = match mode {
            CopyMode::Stretch | CopyMode::StretchDib(_) if stretch_mode == HALFTONE => dst_dc.adjustment.as_deref(),
            _ => None,
        };
        // Device-to-device blits have no ICM correction, even if their
        // selected bitmap happens to be a DIB section.
        let (coverage, color_dc) = match mode {
            CopyMode::Dib(mask) | CopyMode::StretchDib(mask) => (mask, dst_dc.icm_enabled().then_some(dst_dc)),
            _ => (None, None),
        };
        // Snapshot the clipped source before writing any overlapping destination.
        for row in y0..y2 {
            let sy = if flip_y { dst_h - 1 - row } else { row };
            for col in x0..x2 {
                let sx = if flip_x { dst_w - 1 - col } else { col };
                tmp.push(sample_stretch_pixel_filtered(src_bm, sx_start, sy_start, src_w, src_h,
                                                       dst_w, dst_h, sx, sy, stretch_mode,
                                                       SampleFilter { adjustment, coverage, color_dc }));
            }
        }
        for (r, pixels) in tmp.chunks_exact(tw).enumerate() {
            let dy = x_add(dy_start, y0 + r as i64);
            for (c, &pixel) in pixels.iter().enumerate() {
                let dx = x_add(dx_start, x0 + c as i64);
                let Some(sp) = pixel else { continue };
                if !dst_dc.accepts(dx, dy) || key == Some(rgba_to_colorref(sp)) { continue; }
                let Some(dp) = dst_bm.get_rgba(dx, dy) else { return FALSE; };
                if let Some(value) = raster_pixel(dst_dc, brush, dx, dy, dp, sp, rop) {
                    dst_dc.bounds.write_pixel(dst_bm, dx, dy, value);
                }
            }
        }
        TRUE
    }

    /// `BOOL GdiAlphaBlend(HDC, int, int, int, int, HDC, int, int, int, int, BLENDFUNCTION)`.
    /// Implements Porter-Duff `AC_SRC_OVER` with `SourceConstantAlpha` and optional premultiplied
    /// per-pixel `AC_SRC_ALPHA`, plus scaling across mismatched source/destination dimensions.
    pub unsafe extern "win64" fn GdiAlphaBlend(
        hdc_dest: usize,
        x_dest: i32,
        y_dest: i32,
        w_dest: i32,
        h_dest: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        ftn: u32,
    ) -> BOOL {
        let blend_op = (ftn & 0xFF) as u8;
        let blend_flags = ((ftn >> 8) & 0xFF) as u8;
        let sca = ((ftn >> 16) & 0xFF) as u32;
        let alpha_fmt = ((ftn >> 24) & 0xFF) as u8;

        if blend_op != AC_SRC_OVER
            || blend_flags != 0
            || (alpha_fmt != 0 && alpha_fmt != AC_SRC_ALPHA)
            || w_dest < 0
            || h_dest < 0
            || w_src < 0
            || h_src < 0
        {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }

        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dst_dc)) = m.get(&hdc_dest) else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(Obj::Dc(src_dc)) = m.get(&hdc_src) else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        if let Some(rec) = &dst_dc.meta {
            return rec.bitmap(dst_dc, &m, hdc_src, 114, [x_dest, y_dest, w_dest, h_dest],
                [x_src, y_src, w_src, h_src], ftn);
        }
        let Some(Obj::Bitmap(dst_bm)) = m.get(&dst_dc.bitmap) else {
            log::warn!(
                "GdiAlphaBlend: destination DC {hdc_dest:#x} lacks bitmap backing (window={:#x}); failing with ERROR_NOT_SUPPORTED",
                dst_dc.window
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };
        let Some(Obj::Bitmap(src_bm)) = m.get(&src_dc.bitmap) else {
            log::warn!(
                "GdiAlphaBlend: source DC {hdc_src:#x} lacks bitmap backing (window={:#x}); failing with ERROR_NOT_SUPPORTED",
                src_dc.window
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };
        let Some((x_dest, y_dest, w_dest, h_dest)) =
            dst_dc.device_transfer(x_dest, y_dest, w_dest, h_dest) else { return FALSE };
        let Some((x_src, y_src, w_src, h_src)) =
            src_dc.device_transfer(x_src, y_src, w_src, h_src) else { return FALSE };
        // Wine win32u/bitblt.c NtGdiAlphaBlend rejects negative logical
        // extents and reflected source coordinates. Destination transforms
        // can still reverse axes, notably on LAYOUT_RTL targets.
        if w_src < 0 || h_src < 0 {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if !dst_bm.valid_pixels(true) || !src_bm.valid_pixels(false) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if w_dest == 0 || h_dest == 0 || w_src == 0 || h_src == 0 {
            return TRUE;
        }

        if x_src < 0
            || y_src < 0
            || (x_src as i64).saturating_add(w_src as i64) > src_bm.width as i64
            || (y_src as i64).saturating_add(h_src as i64) > src_bm.height as i64
        {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if alpha_fmt == AC_SRC_ALPHA && src_bm.bpp != 32 {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }

        let flip_x = w_dest < 0;
        let flip_y = h_dest < 0;
        let (Some(x_dest), Some(y_dest)) = (
            x_dest.checked_add(w_dest.min(0)), y_dest.checked_add(h_dest.min(0)),
        ) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let dst_w = w_dest.unsigned_abs() as i64;
        let dst_h = h_dest.unsigned_abs() as i64;
        let src_w = w_src as i64;
        let src_h = h_src as i64;

        // Per Windows AlphaBlend contract, overlapping source and destination rectangles
        // on the same bitmap must fail without modifying the bitmap.
        if dst_dc.bitmap == src_dc.bitmap {
            let dx0 = x_dest as i64;
            let dx1 = dx0 + dst_w;
            let dy0 = y_dest as i64;
            let dy1 = dy0 + dst_h;
            let sx0 = x_src as i64;
            let sx1 = sx0 + src_w;
            let sy0 = y_src as i64;
            let sy1 = sy0 + src_h;
            if dx0 < sx1 && sx0 < dx1 && dy0 < sy1 && sy0 < dy1 {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }

        // Clip to destination bounds before allocating the snapshot buffer so out-of-bounds
        // destination rects cannot cause unbounded allocations.
        let col_lo = (-(x_dest as i64)).max(0).min(dst_w);
        let col_hi = ((dst_bm.width as i64) - (x_dest as i64)).max(0).min(dst_w);
        let row_lo = (-(y_dest as i64)).max(0).min(dst_h);
        let row_hi = ((dst_bm.height as i64) - (y_dest as i64)).max(0).min(dst_h);
        if col_lo >= col_hi || row_lo >= row_hi {
            return TRUE;
        }

        let tw = (col_hi - col_lo) as usize;
        let th = (row_hi - row_lo) as usize;
        let Some(total) = tw.checked_mul(th).filter(|&n| n <= 1 << 26) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let mut tmp = Vec::new();
        if tmp.try_reserve_exact(total).is_err() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        tmp.resize(total, None);
        for r in 0..th {
            let row = row_lo + r as i64;
            let sample_y = if flip_y { dst_h - row - 1 } else { row };
            for c in 0..tw {
                let col = col_lo + c as i64;
                let sample_x = if flip_x { dst_w - col - 1 } else { col };
                // Per Windows AlphaBlend contract, all stretch modes are converted to COLORONCOLOR.
                tmp[r * tw + c] = sample_stretch_pixel(
                    src_bm,
                    x_src,
                    y_src,
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                    sample_x,
                    sample_y,
                    COLORONCOLOR,
                );
            }
        }

        let per_pixel = alpha_fmt == AC_SRC_ALPHA;
        for r in 0..th {
            let dy = x_add(y_dest, row_lo + r as i64);
            for c in 0..tw {
                let dx = x_add(x_dest, col_lo + c as i64);
                if !dst_dc.accepts(dx, dy) {
                    continue;
                }
                let Some(sp) = tmp[r * tw + c] else {
                    continue;
                };
                let dp = dst_bm.get_rgba(dx, dy).unwrap_or([0, 0, 0, 0xFF]);
                let blended = if per_pixel {
                    // Source RGB is premultiplied by source alpha; scale all 4 channels by SCA.
                    let sr = (sp[0] as u32 * sca + 127) / 255;
                    let sg = (sp[1] as u32 * sca + 127) / 255;
                    let sb = (sp[2] as u32 * sca + 127) / 255;
                    let sa = (sp[3] as u32 * sca + 127) / 255;
                    let inv = 255 - sa;
                    [
                        (sr + (dp[0] as u32 * inv + 127) / 255).min(255) as u8,
                        (sg + (dp[1] as u32 * inv + 127) / 255).min(255) as u8,
                        (sb + (dp[2] as u32 * inv + 127) / 255).min(255) as u8,
                        (sa + (dp[3] as u32 * inv + 127) / 255).min(255) as u8,
                    ]
                } else {
                    let inv = 255 - sca;
                    [
                        ((sp[0] as u32 * sca + dp[0] as u32 * inv + 127) / 255) as u8,
                        ((sp[1] as u32 * sca + dp[1] as u32 * inv + 127) / 255) as u8,
                        ((sp[2] as u32 * sca + dp[2] as u32 * inv + 127) / 255) as u8,
                        ((255 * sca + dp[3] as u32 * inv + 127) / 255) as u8,
                    ]
                };
                dst_dc.bounds.write_pixel(dst_bm, dx, dy, blended);
            }
        }
        TRUE
    }
}
pub use blit::{StretchBlt, GdiAlphaBlend, GdiTransparentBlt};
crate::win64_bridge!(fn GdiTransparentBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);
crate::win64_bridge!(fn StretchBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);
crate::win64_bridge!(fn GdiAlphaBlend(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);

#[inline]
fn x_add(base: i32, delta: i64) -> i32 {
    (base as i64).saturating_add(delta) as i32
}

pub unsafe extern "win64" fn PatBlt(hdc: usize, x: i32, y: i32, w: i32, h: i32, rop: u32) -> BOOL {
    pat_blt_with_brush(hdc, 0, x, y, w, h, rop)
}

// NtGdiPolyPatBlt supplies a brush per rectangle without changing the
// selected object or exposing a transient selection to another thread.
pub(crate) unsafe fn pat_blt_with_brush(
    hdc: usize, brush: usize, x: i32, y: i32, w: i32, h: i32, rop: u32,
) -> BOOL {
    if !is_pattern_only_rop(rop) { return FALSE; }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    if brush != 0 && !matches!(m.get(&brush), Some(Obj::Brush(_)))
        && stock_index(brush).and_then(stock_brush).is_none()
    {
        return FALSE;
    }
    if let Some(rec) = &dc.meta {
        if brush != 0 && brush != dc.brush { return FALSE; }
        return rec.pat_blt(dc, [x, y, w, h], rop) as BOOL;
    }
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        if brush != 0 { return FALSE; }
        return (dc.printer.is_none() && dc.display_source.is_none()) as BOOL;
    };
    let brush = dc.brush(&m, if brush == 0 { dc.brush } else { brush });
    let Some((x, y, w, h)) = dc.device_transfer_rop(x, y, w, h, rop) else { return FALSE };
    apply_pat_rop(bm, &brush, dc, x, y, w, h, rop)
}

pub unsafe extern "win64" fn Rectangle(hdc: usize, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    let mut m = objs().lock().unwrap();
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        if let Some(rec) = &dc.meta {
            let result = rec.shape(dc, 43, &[l, t, r, b]);
            if result == FALSE || !dc.recording() { return result; }
        }
        if dc.recording() {
            return dc.path_box(GdiRect { left: l, top: t, right: r, bottom: b }, Some((0, 0)));
        }
    }
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return (dc.printer.is_none() && dc.display_source.is_none()) as BOOL;
    };
    if !bm.valid_pixels(true) { return FALSE; }
    let a = dc.device_edge(POINT { x: l, y: t });
    let z = dc.device_edge(POINT { x: r, y: b });
    let x0 = a.x.min(z.x);
    let x1 = a.x.max(z.x);
    let y0 = a.y.min(z.y);
    let y1 = a.y.max(z.y);
    if x0 >= x1 || y0 >= y1 {
        return TRUE;
    }

    let brush = dc.brush(&m, dc.brush);
    let pen = dc.pen(&m);

    if pen.geometric() && pen.style & 0xf != 6 {
        // PS_INSIDEFRAME uses the inset band below. All other geometric
        // outlines straddle the box and honor the selected joins and dash.
        let outline = vec![
            POINT { x: x1 - 1, y: y0 },
            POINT { x: x0, y: y0 },
            POINT { x: x0, y: y1 - 1 },
            POINT { x: x1 - 1, y: y1 - 1 },
        ];
        let fill = (brush.style != BS_NULL)
            .then(|| (&brush, RegionData::from_rect(x0, y0, x1, y1)));
        return paint::paint_figures(dc, bm, Some(&pen), &[outline], |_| true, fill);
    }
    // Each pixel receives exactly one ROP, including when a solid brush and
    // an XOR pen meet at the rectangle border.
    if pen.style != PS_NULL || brush.style != BS_NULL {
        let pw = pen.width.max(1);
        let cx0 = x0.max(0).min(bm.width as i32);
        let cx1 = x1.max(0).min(bm.width as i32);
        let cy0 = y0.max(0).min(bm.height as i32);
        let cy1 = y1.max(0).min(bm.height as i32);
        for py in cy0..cy1 {
            let on_y_edge = py < y0.saturating_add(pw) || py >= y1.saturating_sub(pw);
            for px in cx0..cx1 {
                let on_x_edge = px < x0.saturating_add(pw) || px >= x1.saturating_sub(pw);
                if pen.style != PS_NULL && (on_y_edge || on_x_edge) {
                    let (w, h) = (x1 as i64 - x0 as i64 - 1, y1 as i64 - y0 as i64 - 1);
                    let (dx, dy) = (px as i64 - x0 as i64, py as i64 - y0 as i64);
                    let phase = if dy == 0 { dx } else if dx == w { w + dy }
                        else if dy == h { w + h + (w - dx) } else { 2 * (w + h) - dy };
                    if let Some(color) = pen.sample(dc, px, py, pen.ink(phase)) {
                        paint::plot(bm, dc, px, py, color);
                    }
                } else if let Some(color) = paint::brush_at(dc, &brush, px, py) {
                    paint::plot(bm, dc, px, py, color);
                }
            }
        }
    }
    TRUE
}

pub unsafe extern "win64" fn TextOutA(
    hdc: usize,
    x: i32,
    y: i32,
    s: LPCSTR,
    count: i32,
) -> BOOL {
    ExtTextOutA(hdc, x, y, 0, std::ptr::null(), s, count as u32, std::ptr::null())
}

pub unsafe extern "win64" fn GetDIBits(
    hdc: usize,
    hbm: usize,
    start: u32,
    lines: u32,
    bits: *mut u8,
    bmi: *mut u8,
    usage: u32,
) -> i32 {
    dib::get_dibits_internal(hdc, hbm, start, lines, bits, bmi, usage, 0, 0)
}

pub unsafe extern "win64" fn SetDIBits(
    hdc: usize,
    hbm: usize,
    start: u32,
    lines: u32,
    bits: *const u8,
    bmi: *const u8,
    usage: u32,
) -> i32 {
    dib::set_dibits(hdc, hbm, start, lines, bits, bmi, usage)
}

/// `LONG SetBitmapBits(HBITMAP hbm, DWORD cb, const VOID *pvBits)`:
/// Copies top-down WORD-aligned (2-byte padded) raw bitmap rows into `hbm`, returning
/// the number of bytes copied (0 on invalid handle, null pointer, or zero count).
pub unsafe extern "win64" fn SetBitmapBits(hbm: usize, cb: u32, pv_bits: *const u8) -> i32 {
    if pv_bits.is_null() || cb == 0 {
        return 0;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = m.get(&hbm) else {
        return 0;
    };
    let base = bm.bits_ptr() as *mut u8;
    if base.is_null() || bm.width == 0 || bm.height == 0 || bm.bpp == 0 {
        return 0;
    }
    // Windows SetBitmapBits expects WORD-aligned (2-byte) top-down scanlines.
    let Some(row_bits) = bm.width.checked_mul(bm.bpp as usize) else {
        return 0;
    };
    let src_stride = row_bits.div_ceil(16) * 2;
    if src_stride == 0 {
        return 0;
    }
    let Some(total) = src_stride.checked_mul(bm.height) else { return 0 };
    let len = total.min(cb as usize).min(i32::MAX as usize);
    if !bm.valid_storage(src_stride, true) || !guest_buffer(pv_bits, len, false) {
        return 0;
    }
    let mut scratch = Vec::<u8>::new();
    let source = if bm.overlaps(pv_bits, len) {
        if scratch.try_reserve_exact(len).is_err() { return 0; }
        std::ptr::copy_nonoverlapping(pv_bits, scratch.as_mut_ptr(), len);
        scratch.as_ptr()
    } else {
        pv_bits
    };
    for start in (0..len).step_by(src_stride) {
        let Some(dst_off) = bm.row_offset(start / src_stride) else { return 0 };
        std::ptr::copy_nonoverlapping(source.add(start), base.add(dst_off), src_stride.min(len - start));
    }
    len as i32
}

fn serialize_bitmap(bm: &BitmapData, want_dibsection: bool) -> Vec<u8> {
    let len = if want_dibsection && bm.is_dib { 104 } else { 32 };
    let mut out = vec![0u8; len];
    // BITMAP (32 bytes)
    out[0..4].copy_from_slice(&0i32.to_le_bytes()); // bmType
    out[4..8].copy_from_slice(&(bm.width as i32).to_le_bytes()); // bmWidth
    out[8..12].copy_from_slice(&(bm.height as i32).to_le_bytes()); // bmHeight
    let public_stride = if bm.is_dib { dib_stride(bm.width, bm.bpp) } else { bm.stride };
    out[12..16].copy_from_slice(&(public_stride as i32).to_le_bytes()); // bmWidthBytes
    out[16..18].copy_from_slice(&bm.planes.to_le_bytes()); // bmPlanes
    out[18..20].copy_from_slice(&bm.bpp.to_le_bytes()); // bmBitsPixel
    let exposed_bits: usize = if bm.is_dib { bm.bits_ptr() } else { 0 };
    out[24..32].copy_from_slice(&exposed_bits.to_le_bytes()); // bmBits
    if len == 104 {
        // DIBSECTION.dsBmih (BITMAPINFOHEADER @0x20, 40 bytes): Windows always reports positive biHeight.
        out[0x20..0x24].copy_from_slice(&40u32.to_le_bytes()); // biSize
        out[0x24..0x28].copy_from_slice(&(bm.width as i32).to_le_bytes()); // biWidth
        out[0x28..0x2C].copy_from_slice(&(bm.height as i32).to_le_bytes()); // biHeight
        out[0x2C..0x2E].copy_from_slice(&bm.planes.to_le_bytes()); // biPlanes
        out[0x2E..0x30].copy_from_slice(&bm.bpp.to_le_bytes()); // biBitCount
        if let Some(masks) = bm.masks {
            out[0x30..0x34].copy_from_slice(&BI_BITFIELDS.to_le_bytes());
            for (i, mask) in masks.0.iter().enumerate() {
                out[0x48 + 4 * i..0x4c + 4 * i].copy_from_slice(&mask.to_le_bytes());
            }
        }
        if memory_dc::owner(bm).is_some() {
            // D3DKMT keeps biSizeImage zero and reports all palette entries as important.
            out[0x44..0x48].copy_from_slice(&(bm.colors.len() as u32).to_le_bytes());
        } else {
            out[0x34..0x38].copy_from_slice(&((bm.stride * bm.height) as u32).to_le_bytes());
        }
        out[0x40..0x44].copy_from_slice(&(bm.colors.len() as u32).to_le_bytes()); // biClrUsed
        if let Some((section, offset)) = dib::section_info(bm) {
            out[0x58..0x60].copy_from_slice(&section.to_le_bytes());
            out[0x60..0x64].copy_from_slice(&offset.to_le_bytes());
        }
    }
    out
}

fn serialize_brush(b: &BrushData) -> Vec<u8> {
    let mut out = vec![0u8; 16];
    out[0..4].copy_from_slice(&b.style.to_le_bytes());
    out[4..8].copy_from_slice(&b.color.to_le_bytes());
    out[8..16].copy_from_slice(&b.hatch.to_le_bytes());
    out
}

fn serialize_pen(p: &PenData) -> Vec<u8> {
    let mut out = vec![0u8; 16];
    out[0..4].copy_from_slice(&p.style.to_le_bytes());
    out[4..8].copy_from_slice(&p.width.to_le_bytes()); // lopnWidth.x
    out[8..12].copy_from_slice(&0i32.to_le_bytes()); // lopnWidth.y
    out[12..16].copy_from_slice(&p.color.to_le_bytes());
    out
}

fn serialize_logfont(f: &FontData, wide: bool) -> Vec<u8> {
    let len = if wide { 92 } else { 60 };
    let mut out = vec![0u8; len];
    out[0..4].copy_from_slice(&f.height.to_le_bytes());
    out[4..8].copy_from_slice(&f.width.to_le_bytes());
    out[8..12].copy_from_slice(&f.escapement.to_le_bytes());
    out[12..16].copy_from_slice(&f.orientation.to_le_bytes());
    out[16..20].copy_from_slice(&f.weight.to_le_bytes());
    out[20] = f.italic;
    out[21] = f.underline;
    out[22] = f.strike_out;
    out[23] = f.charset;
    out[24] = f.out_precision;
    out[25] = f.clip_precision;
    out[26] = f.quality;
    out[27] = f.pitch_and_family;
    if wide {
        for (i, u) in f.face.encode_utf16().take(31).enumerate() {
            out[28 + i * 2..30 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
    } else {
        let bytes = f.face.as_bytes();
        let n = bytes.len().min(31);
        out[28..28 + n].copy_from_slice(&bytes[..n]);
    }
    out
}

unsafe fn get_object_impl(h: usize, cb: i32, pv: *mut u8, wide: bool) -> i32 {
    let data: Option<Vec<u8>> = if let Some(idx) = stock_index(h) {
        if let Some(b) = stock_brush(idx) {
            Some(serialize_brush(&b))
        } else if let Some(p) = stock_pen(idx) {
            p.serialize(cb, pv.is_null())
        } else if let Some(f) = stock_font(idx) {
            Some(serialize_logfont(&f, wide))
        } else if idx == DEFAULT_PALETTE {
            Some((palette::STOCK.len() as u16).to_le_bytes().to_vec())
        } else if idx == DEFAULT_STOCK_BITMAP {
            let def = BitmapData {
                dimension: (0, 0),
                width: 1,
                height: 1,
                bpp: 1,
                planes: 1,
                top_down: true,
                is_dib: false,
                masks: None,
                colors: palette::default_table(1),
                backing: BitmapBuffer::external(0, None),
                stride: 2,
                byte_len: 2,
            };
            Some(serialize_bitmap(&def, false))
        } else {
            None
        }
    } else {
        let m = objs().lock().unwrap();
        match m.get(&h) {
            Some(Obj::Bitmap(bm)) => Some(serialize_bitmap(bm, cb >= 104)),
            Some(Obj::Brush(b)) => Some(serialize_brush(b)),
            Some(Obj::Pen(p)) => p.serialize(cb, pv.is_null()),
            Some(Obj::Font(f)) => Some(serialize_logfont(f, wide)),
            Some(Obj::Palette(p)) => Some((p.entries.len() as u16).to_le_bytes().to_vec()),
            _ => None,
        }
    };

    let Some(bytes) = data else {
        return 0;
    };
    if pv.is_null() {
        return bytes.len() as i32;
    }
    if cb <= 0 {
        return 0;
    }
    let copy_len = (cb as usize).min(bytes.len());
    if !guest_buffer(pv, copy_len, true) { return 0; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pv, copy_len);
    copy_len as i32
}

pub unsafe extern "win64" fn GetObjectW(h: usize, cb: i32, pv: *mut u8) -> i32 {
    get_object_impl(h, cb, pv, true)
}

pub unsafe extern "win64" fn GetObjectA(h: usize, cb: i32, pv: *mut u8) -> i32 {
    get_object_impl(h, cb, pv, false)
}

pub(crate) fn snapshot_region(handle: usize) -> Option<RegionData> {
    let mut m = objs().lock().unwrap();
    match m.get_mut(&handle) {
        Some(Obj::Region(r)) => r.read().cloned(),
        _ => None,
    }
}

/// Transfer ownership only if this is still a live region handle.
pub(crate) fn take_region(handle: usize) -> Option<RegionData> {
    let mut m = objs().lock().unwrap();
    if !matches!(m.get(&handle), Some(Obj::Region(_))) { return None; }
    let Some(Obj::Region(mut region)) = m.remove(&handle) else { return None; };
    drop(m);
    // DC teardown must retire even a corrupted region. Never transfer stale
    // geometry to a caller when a dirty attribute could not be consumed.
    region.sync_from_guest().then(|| region.into_data())
}

/// Copy a USER32 window or update region into an existing caller-owned HRGN.
pub(crate) fn replace_region(handle: usize, region: RegionData) -> i32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(dst)) = m.get_mut(&handle) else { return RGN_ERROR };
    dst.replace(region).unwrap_or(RGN_ERROR)
}

pub(crate) fn alloc_region(rgn: RegionData) -> usize {
    client::insert_region(rgn)
}

fn dc_device_bounds(m: &HashMap<usize, Obj>, dc: &DcData) -> GdiRect {
    if let Some(printer) = &dc.printer {
        let (right, bottom, _, _) = printer.metrics();
        return GdiRect { left: 0, top: 0, right, bottom };
    }
    if let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) {
        return GdiRect { left: 0, top: 0, right: bm.width as i32, bottom: bm.height as i32 };
    }
    let displays = crate::macos::display::get();
    let mon = dc.display_source.and_then(|i| displays.monitors.get(i as usize))
        .or_else(|| displays.monitors.iter().find(|m| m.primary))
        .unwrap_or(&displays.monitors[0]).rect;
    GdiRect { left: 0, top: 0, right: mon.width().max(1), bottom: mon.height().max(1) }
}

// ============================================================================
// Regions & DC Clipping (Based on Wine 11.23 dlls/win32u/region.c, LGPL-2.1-or-later)
// ============================================================================

pub unsafe extern "win64" fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> usize {
    alloc_region(RegionData::from_rect(l, t, r, b))
}

pub unsafe extern "win64" fn CreateRectRgnIndirect(lprc: *const GdiRect) -> usize {
    if !guest_buffer(lprc, 1, false) {
        return 0;
    }
    let rc = lprc.read_unaligned();
    alloc_region(RegionData::from_rect(rc.left, rc.top, rc.right, rc.bottom))
}

pub unsafe extern "win64" fn SetRectRgn(hrgn: usize, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return FALSE;
    };
    if rgn.replace(RegionData::from_rect(l, t, r, b)).is_none() {
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn CreateEllipticRgn(l: i32, t: i32, r: i32, b: i32) -> usize {
    RegionData::from_ellipse(l, t, r, b).map_or(0, alloc_region)
}

pub unsafe extern "win64" fn CreateEllipticRgnIndirect(lprc: *const GdiRect) -> usize {
    if !guest_buffer(lprc, 1, false) {
        return 0;
    }
    let rc = lprc.read_unaligned();
    RegionData::from_ellipse(rc.left, rc.top, rc.right, rc.bottom).map_or(0, alloc_region)
}

pub unsafe extern "win64" fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> usize {
    RegionData::from_round_rect(l, t, r, b, w, h).map_or(0, alloc_region)
}

pub unsafe extern "win64" fn CombineRgn(dst: usize, s1: usize, s2: usize, mode: i32) -> i32 {
    let mut m = objs().lock().unwrap();
    if !matches!(m.get(&dst), Some(Obj::Region(_))) {
        return RGN_ERROR;
    }
    let Some(r1) = (match m.get_mut(&s1) {
        Some(Obj::Region(r)) => r.read().cloned(),
        _ => None,
    }) else {
        return RGN_ERROR;
    };
    let result = match mode {
        RGN_COPY => Some(r1),
        RGN_AND | RGN_OR | RGN_XOR | RGN_DIFF => {
            let Some(r2) = (match m.get_mut(&s2) {
                Some(Obj::Region(r)) => r.read().cloned(),
                _ => None,
            }) else {
                return RGN_ERROR;
            };
            match mode {
                RGN_AND => RegionData::intersect(&r1, &r2),
                RGN_OR => RegionData::union(&r1, &r2),
                RGN_XOR => RegionData::xor(&r1, &r2),
                RGN_DIFF => RegionData::subtract(&r1, &r2),
                _ => unreachable!(),
            }
        }
        _ => return RGN_ERROR,
    };
    let Some(result) = result else { return RGN_ERROR };
    let Some(Obj::Region(out)) = m.get_mut(&dst) else {
        return RGN_ERROR;
    };
    out.replace(result).unwrap_or(RGN_ERROR)
}

pub unsafe extern "win64" fn GetRgnBox(hrgn: usize, lprc: *mut GdiRect) -> i32 {
    if !guest_buffer(lprc, 1, true) {
        return RGN_ERROR;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return RGN_ERROR;
    };
    let Some(data) = rgn.read() else {
        return RGN_ERROR;
    };
    lprc.write_unaligned(data.extents);
    data.complexity()
}

pub unsafe extern "win64" fn OffsetRgn(hrgn: usize, dx: i32, dy: i32) -> i32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return RGN_ERROR;
    };
    rgn.mutate(|data| dc_ext::offset_checked(data, dx, dy).then(|| data.complexity()))
        .unwrap_or(RGN_ERROR)
}

pub unsafe extern "win64" fn PtInRegion(hrgn: usize, x: i32, y: i32) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return FALSE;
    };
    let Some(data) = rgn.read() else {
        return FALSE;
    };
    if data.pt_in_region(x, y) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn RectInRegion(hrgn: usize, lprc: *const GdiRect) -> BOOL {
    if !guest_buffer(lprc, 1, false) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return FALSE;
    };
    let Some(data) = rgn.read() else {
        return FALSE;
    };
    if data.rect_in_region(&lprc.read_unaligned()) { TRUE } else { FALSE }
}

fn sync_region(obj: Option<&mut Obj>) -> bool {
    let Some(Obj::Region(r)) = obj else { return false };
    r.sync_from_guest()
}

pub unsafe extern "win64" fn EqualRgn(hrgn1: usize, hrgn2: usize) -> BOOL {
    let mut m = objs().lock().unwrap();
    if !sync_region(m.get_mut(&hrgn1)) {
        return FALSE;
    }
    if hrgn1 == hrgn2 {
        return TRUE;
    }
    if !sync_region(m.get_mut(&hrgn2)) {
        return FALSE;
    }
    let (Some(Obj::Region(r1)), Some(Obj::Region(r2))) = (m.get(&hrgn1), m.get(&hrgn2)) else {
        return FALSE;
    };
    if r1.synced_data() == r2.synced_data() { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn GetRegionData(hrgn: usize, count: u32, lp_data: *mut u8) -> u32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(rgn)) = m.get_mut(&hrgn) else {
        return 0;
    };
    let Some(data) = rgn.read() else {
        return 0;
    };
    let n_rects = data.rects.len();
    let rgn_size = n_rects * 16;
    let total = 32 + rgn_size;
    if lp_data.is_null() {
        return total as u32;
    }
    if (count as usize) < total || !guest_buffer(lp_data, total, true) {
        return 0;
    }
    // RGNDATAHEADER (32 bytes): dwSize=32, iType=RDH_RECTANGLES(1), nCount, nRgnSize, rcBound
    let mut hdr = [0u8; 32];
    hdr[0..4].copy_from_slice(&32u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&1u32.to_le_bytes());
    hdr[8..12].copy_from_slice(&(n_rects as u32).to_le_bytes());
    hdr[12..16].copy_from_slice(&(rgn_size as u32).to_le_bytes());
    hdr[16..20].copy_from_slice(&data.extents.left.to_le_bytes());
    hdr[20..24].copy_from_slice(&data.extents.top.to_le_bytes());
    hdr[24..28].copy_from_slice(&data.extents.right.to_le_bytes());
    hdr[28..32].copy_from_slice(&data.extents.bottom.to_le_bytes());
    std::ptr::copy_nonoverlapping(hdr.as_ptr(), lp_data, 32);
    for (i, rc) in data.rects.iter().enumerate() {
        (lp_data.add(32 + i * 16) as *mut GdiRect).write_unaligned(*rc);
    }
    total as u32
}

pub unsafe extern "win64" fn ExtSelectClipRgn(hdc: usize, hrgn: usize, mode: i32) -> i32 {
    ext_select_clip_rgn(hdc, hrgn, mode, false)
}

fn ext_select_clip_rgn(hdc: usize, hrgn: usize, mode: i32, path: bool) -> i32 {
    let mut m = objs().lock().unwrap();
    if !matches!(m.get(&hdc), Some(Obj::Dc(_))) { return RGN_ERROR; }
    if hrgn == 0 {
        let Some(Obj::Dc(dc)) = m.get(&hdc) else { return RGN_ERROR; };
        if mode != RGN_COPY || !dc.emf_attr(75, &[0, mode as u32]) { return RGN_ERROR; }
        let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else { return RGN_ERROR; };
        return dc.replace_clip(None);
    }
    let Some(raw) = (match m.get_mut(&hrgn) {
        Some(Obj::Region(region)) => region.read().and_then(RegionData::try_clone_bands),
        _ => None,
    }) else {
        return RGN_ERROR;
    };
    let Some(Obj::Dc(dc)) = m.get(&hdc) else { return RGN_ERROR; };
    let (rec_src, mut src) = if dc.meta.is_some() && !path {
        let Some(copy) = raw.try_clone_bands() else { return RGN_ERROR; };
        (Some(raw), copy)
    } else {
        (None, raw)
    };
    if dc.rtl() && dc_ext::mirror_region(&mut src, dc.layout_width) == FALSE { return RGN_ERROR; }
    let full;
    let cur = if let Some(clip) = dc.clip_rgn.as_ref() { clip } else {
        let rect = dc_device_bounds(&m, dc);
        full = RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom);
        &full
    };
    let next = match mode {
        RGN_COPY => Some(src),
        RGN_AND => RegionData::intersect(cur, &src),
        RGN_OR => RegionData::union(cur, &src),
        RGN_XOR => RegionData::xor(cur, &src),
        RGN_DIFF => RegionData::subtract(cur, &src),
        _ => return RGN_ERROR,
    };
    let Some(next) = next else { return RGN_ERROR };
    if let Some(rec) = &dc.meta {
        let recorded = if path {
            rec.attr(67, &[mode as u32])
        } else {
            rec_src.as_ref().is_some_and(|r| rec.clip(r, mode))
        };
        if !recorded {
            return RGN_ERROR;
        }
    }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else { return RGN_ERROR };
    dc.replace_clip(Some(next))
}

pub unsafe extern "win64" fn SelectClipRgn(hdc: usize, hrgn: usize) -> i32 {
    ExtSelectClipRgn(hdc, hrgn, RGN_COPY)
}

pub unsafe extern "win64" fn GetClipRgn(hdc: usize, hrgn: usize) -> i32 {
    GetRandomRgn(hdc, hrgn, i32::MIN | 1)
}

pub unsafe extern "win64" fn GetClipBox(hdc: usize, lprc: *mut GdiRect) -> i32 {
    if !guest_buffer(lprc, 1, true) {
        return RGN_ERROR;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return RGN_ERROR;
    };
    let device = dc_device_bounds(&m, dc);
    let (bounds, complexity) = if let Some(clip) = dc.effective_clip() {
        let r = clip.extents;
        if r.left >= device.left && r.top >= device.top
            && r.right <= device.right && r.bottom <= device.bottom
        {
            (r, clip.complexity())
        } else {
            // SelectClipRgn stores the entire application region. Only its
            // visible bands contribute to the box for the selected bitmap.
            let area = RegionData::from_rect(device.left, device.top, device.right, device.bottom);
            let Some(visible) = RegionData::intersect(clip, &area) else { return RGN_ERROR };
            (visible.extents, visible.complexity())
        }
    } else if device.left < device.right && device.top < device.bottom {
        (device, SIMPLEREGION)
    } else {
        (GdiRect::default(), NULLREGION)
    };
    let Some(logical) = dc.logical_bounds(bounds) else { return RGN_ERROR };
    lprc.write_unaligned(logical);
    complexity
}

fn combine_clip_rect(
    hdc: usize, l: i32, t: i32, r: i32, b: i32,
    kind: u32, op: fn(&RegionData, &RegionData) -> Option<RegionData>,
) -> i32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else { return RGN_ERROR };
    let dev = dc_device_bounds(&m, dc);
    let Some(sub) = dc.mapped_clip(l, t, r, b, dev) else { return RGN_ERROR };
    let full;
    let cur = if let Some(clip) = dc.clip_rgn.as_ref() {
        clip
    } else {
        full = RegionData::from_rect(dev.left, dev.top, dev.right, dev.bottom);
        &full
    };
    let Some(next) = op(cur, &sub) else { return RGN_ERROR };
    if !dc.emf_attr(kind, &[l as u32, t as u32, r as u32, b as u32]) { return RGN_ERROR; }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else { return RGN_ERROR };
    dc.replace_clip(Some(next))
}

pub unsafe extern "win64" fn IntersectClipRect(hdc: usize, l: i32, t: i32, r: i32, b: i32) -> i32 {
    combine_clip_rect(hdc, l, t, r, b, 30, RegionData::intersect)
}

pub unsafe extern "win64" fn ExcludeClipRect(hdc: usize, l: i32, t: i32, r: i32, b: i32) -> i32 {
    combine_clip_rect(hdc, l, t, r, b, 29, RegionData::subtract)
}

// ============================================================================
// 2D World & Window/Viewport Mapping Transforms
// Based on Wine 11.23 dlls/win32u/mapping.c & dlls/win32u/dc.c (LGPL-2.1-or-later)
// ============================================================================

impl DcData {
    fn device_metrics(&self) -> (i32, i32, i32, i32) {
        if let Some(metrics) = self.virtual_resolution { return metrics; }
        if let Some(info) = &self.printer { return info.metrics(); }
        let displays = crate::macos::display::get();
        let named = self.display_source.and_then(|i| displays.monitors.get(i as usize));
        let monitor = named.or_else(|| displays.monitors.iter().find(|m| m.primary))
            .unwrap_or(&displays.monitors[0]);
        let dpi = named.map_or_else(crate::user32::window::dpi, |m| m.dpi()).max(1) as i32;
        let w = monitor.rect.width().max(1);
        let h = monitor.rect.height().max(1);
        let mm = if monitor.primary { displays.primary_mm } else { None };
        let w_mm = mm.map_or_else(|| (w as f64 / dpi as f64 * 25.4).round() as i32, |mm| mm.0);
        let h_mm = mm.map_or_else(|| (h as f64 / dpi as f64 * 25.4).round() as i32, |mm| mm.1);
        (w, h, w_mm.max(1), h_mm.max(1))
    }
}

pub unsafe extern "win64" fn SetGraphicsMode(hdc: usize, mode: i32) -> i32 {
    if mode != GM_COMPATIBLE && mode != GM_ADVANCED {
        return 0;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return 0;
    };
    if mode == GM_COMPATIBLE && !dc.world_xform.is_identity() {
        return 0;
    }
    let prev = dc.graphics_mode;
    dc.graphics_mode = mode;
    prev
}

pub unsafe extern "win64" fn GetGraphicsMode(hdc: usize) -> i32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    dc.graphics_mode
}

pub unsafe extern "win64" fn CombineTransform(out: *mut XFORM, x1: *const XFORM, x2: *const XFORM) -> BOOL {
    batch::barrier();
    if !guest_buffer(out, 1, true)
        || !guest_buffer(x1, 1, false)
        || !guest_buffer(x2, 1, false)
    {
        return FALSE;
    }
    let m1 = x1.read_unaligned();
    let m2 = x2.read_unaligned();
    let Some(res) = XFORM::combine(&m1, &m2) else {
        return FALSE;
    };
    out.write_unaligned(res);
    TRUE
}

pub unsafe extern "win64" fn ModifyWorldTransform(hdc: usize, xform: *const XFORM, mode: u32) -> BOOL {
    if mode != MWT_IDENTITY && !guest_buffer(xform, 1, false) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    let next = match mode {
        MWT_IDENTITY => Some(XFORM::identity()),
        _ if dc.graphics_mode != GM_ADVANCED => None,
        MWT_LEFTMULTIPLY => XFORM::combine(&xform.read_unaligned(), &dc.world_xform),
        MWT_RIGHTMULTIPLY => XFORM::combine(&dc.world_xform, &xform.read_unaligned()),
        MWT_SET => {
            let xf = xform.read_unaligned();
            let det = xf.eM11 * xf.eM22 - xf.eM12 * xf.eM21;
            (xf.is_finite() && det.is_finite() && det != 0.0).then_some(xf)
        }
        _ => None,
    };
    let Some(next) = next else { return FALSE };
    // Guard the composed device transform too. A finite translation may
    // overflow when multiplied by the current viewport scale.
    if XFORM::combine(&next, &dc.page_to_device()).is_none() {
        return FALSE;
    }
    let fields = [next.eM11, next.eM12, next.eM21, next.eM22, next.eDx, next.eDy].map(f32::to_bits);
    if !dc.emf_attr(35, &fields) { return FALSE; }
    dc.world_xform = next;
    dc.update_xforms();
    TRUE
}

pub unsafe extern "win64" fn SetWorldTransform(hdc: usize, xform: *const XFORM) -> BOOL {
    ModifyWorldTransform(hdc, xform, MWT_SET)
}

pub unsafe extern "win64" fn GetWorldTransform(hdc: usize, out: *mut XFORM) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    out.write_unaligned(dc.world_xform);
    TRUE
}

pub unsafe extern "win64" fn SetMapMode(hdc: usize, mode: i32) -> i32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return 0;
    };
    let prev = dc.map_mode;
    if mode == prev && (mode == MM_ISOTROPIC || mode == MM_ANISOTROPIC) {
        return prev;
    }
    if !(MM_TEXT..=MM_ANISOTROPIC).contains(&mode) || !dc.emf_attr(17,&[mode as u32]) {
        return 0;
    }
    let metrics = dc.device_metrics();
    if !apply_map_mode(&mut dc.state, mode, metrics) { return 0; }
    prev
}

fn apply_map_mode(dc: &mut DcState, mode:i32, metrics:(i32,i32,i32,i32)) -> bool {
    let (res_x, res_y, mm_x, mm_y) = metrics;
    match mode {
        MM_TEXT => {
            dc.wnd_ext = (1, 1);
            dc.vport_ext = (1, 1);
        }
        MM_LOMETRIC | MM_ISOTROPIC => {
            dc.wnd_ext = (mm_x.wrapping_mul(10), mm_y.wrapping_mul(10));
            dc.vport_ext = (res_x, res_y.wrapping_neg());
        }
        MM_HIMETRIC => {
            dc.wnd_ext = (mm_x.wrapping_mul(100), mm_y.wrapping_mul(100));
            dc.vport_ext = (res_x, res_y.wrapping_neg());
        }
        MM_LOENGLISH => {
            dc.wnd_ext = (gdi_muldiv(1000, mm_x, 254), gdi_muldiv(1000, mm_y, 254));
            dc.vport_ext = (res_x, res_y.wrapping_neg());
        }
        MM_HIENGLISH => {
            dc.wnd_ext = (gdi_muldiv(10000, mm_x, 254), gdi_muldiv(10000, mm_y, 254));
            dc.vport_ext = (res_x, res_y.wrapping_neg());
        }
        MM_TWIPS => {
            dc.wnd_ext = (gdi_muldiv(14400, mm_x, 254), gdi_muldiv(14400, mm_y, 254));
            dc.vport_ext = (res_x, res_y.wrapping_neg());
        }
        MM_ANISOTROPIC => {}
        _ => return false,
    }
    if !dc.rtl() { dc.map_mode = mode; }
    dc.update_xforms();
    true
}

pub unsafe extern "win64" fn GetMapMode(hdc: usize) -> i32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    dc.map_mode
}

pub unsafe extern "win64" fn SetWindowOrgEx(hdc: usize, x: i32, y: i32, prev: *mut POINT) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !dc.emf_attr(10, &[x as u32, y as u32]) { return FALSE; }
    if !prev.is_null() {
        prev.write_unaligned(POINT { x: dc.wnd_org.0, y: dc.wnd_org.1 });
    }
    dc.wnd_org = (x, y);
    dc.update_xforms();
    TRUE
}

pub unsafe extern "win64" fn GetWindowOrgEx(hdc: usize, out: *mut POINT) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    out.write_unaligned(POINT { x: dc.wnd_org.0, y: dc.wnd_org.1 });
    TRUE
}

pub unsafe extern "win64" fn OffsetWindowOrgEx(hdc: usize, dx: i32, dy: i32, prev: *mut POINT) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !dc.emf_attr(10, &[dc.wnd_org.0.wrapping_add(dx) as u32, dc.wnd_org.1.wrapping_add(dy) as u32]) { return FALSE; }
    if !prev.is_null() {
        prev.write_unaligned(POINT { x: dc.wnd_org.0, y: dc.wnd_org.1 });
    }
    dc.wnd_org = (dc.wnd_org.0.wrapping_add(dx), dc.wnd_org.1.wrapping_add(dy));
    dc.update_xforms();
    TRUE
}

pub unsafe extern "win64" fn SetViewportOrgEx(hdc: usize, x: i32, y: i32, prev: *mut POINT) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !dc.emf_attr(12, &[x as u32, y as u32]) { return FALSE; }
    if !prev.is_null() {
        prev.write_unaligned(POINT { x: dc.vport_org.0, y: dc.vport_org.1 });
    }
    dc.vport_org = (x, y);
    dc.update_xforms();
    TRUE
}

pub unsafe extern "win64" fn GetViewportOrgEx(hdc: usize, out: *mut POINT) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    out.write_unaligned(POINT { x: dc.vport_org.0, y: dc.vport_org.1 });
    TRUE
}

pub unsafe extern "win64" fn OffsetViewportOrgEx(hdc: usize, dx: i32, dy: i32, prev: *mut POINT) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !dc.emf_attr(12, &[dc.vport_org.0.wrapping_add(dx) as u32, dc.vport_org.1.wrapping_add(dy) as u32]) { return FALSE; }
    if !prev.is_null() {
        prev.write_unaligned(POINT { x: dc.vport_org.0, y: dc.vport_org.1 });
    }
    dc.vport_org = (dc.vport_org.0.wrapping_add(dx), dc.vport_org.1.wrapping_add(dy));
    dc.update_xforms();
    TRUE
}

pub unsafe extern "win64" fn SetWindowExtEx(hdc: usize, cx: i32, cy: i32, prev: *mut SIZE) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !prev.is_null() {
        prev.write_unaligned(SIZE { cx: dc.wnd_ext.0, cy: dc.wnd_ext.1 });
    }
    if dc.map_mode == MM_ISOTROPIC || dc.map_mode == MM_ANISOTROPIC {
        if cx == 0 || cy == 0 {
            return FALSE;
        }
        if !dc.emf_attr(9, &[cx as u32, cy as u32]) { return FALSE; }
        dc.wnd_ext = (cx, cy);
        if dc.map_mode == MM_ISOTROPIC {
            let (rx, ry, mx, my) = dc.device_metrics();
            dc.fix_isotropic(rx, ry, mx, my);
        }
        dc.update_xforms();
    }
    TRUE
}

pub unsafe extern "win64" fn GetWindowExtEx(hdc: usize, out: *mut SIZE) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    out.write_unaligned(SIZE { cx: dc.wnd_ext.0, cy: dc.wnd_ext.1 });
    TRUE
}

pub unsafe extern "win64" fn ScaleWindowExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    prev: *mut SIZE,
) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !prev.is_null() {
        prev.write_unaligned(SIZE { cx: dc.wnd_ext.0, cy: dc.wnd_ext.1 });
    }
    if dc.map_mode == MM_ISOTROPIC || dc.map_mode == MM_ANISOTROPIC {
        if xn == 0 || xd == 0 || yn == 0 || yd == 0 {
            return FALSE;
        }
        let nx = ((dc.wnd_ext.0 as i64) * (xn as i64) / (xd as i64)) as i32;
        let ny = ((dc.wnd_ext.1 as i64) * (yn as i64) / (yd as i64)) as i32;
        if !dc.emf_attr(32, &[xn as u32, xd as u32, yn as u32, yd as u32]) { return FALSE; }
        dc.wnd_ext = (if nx == 0 { 1 } else { nx }, if ny == 0 { 1 } else { ny });
        if dc.map_mode == MM_ISOTROPIC {
            let (rx, ry, mx, my) = dc.device_metrics();
            dc.fix_isotropic(rx, ry, mx, my);
        }
        dc.update_xforms();
    }
    TRUE
}

pub unsafe extern "win64" fn SetViewportExtEx(hdc: usize, cx: i32, cy: i32, prev: *mut SIZE) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !prev.is_null() {
        prev.write_unaligned(SIZE { cx: dc.vport_ext.0, cy: dc.vport_ext.1 });
    }
    if dc.map_mode == MM_ISOTROPIC || dc.map_mode == MM_ANISOTROPIC {
        if cx == 0 || cy == 0 {
            return FALSE;
        }
        if !dc.emf_attr(11, &[cx as u32, cy as u32]) { return FALSE; }
        dc.vport_ext = (cx, cy);
        if dc.map_mode == MM_ISOTROPIC {
            let (rx, ry, mx, my) = dc.device_metrics();
            dc.fix_isotropic(rx, ry, mx, my);
        }
        dc.update_xforms();
    }
    TRUE
}

pub unsafe extern "win64" fn GetViewportExtEx(hdc: usize, out: *mut SIZE) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    out.write_unaligned(SIZE { cx: dc.vport_ext.0, cy: dc.vport_ext.1 });
    TRUE
}

pub unsafe extern "win64" fn ScaleViewportExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    prev: *mut SIZE,
) -> BOOL {
    if !prev.is_null() && !guest_buffer(prev, 1, true) {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !prev.is_null() {
        prev.write_unaligned(SIZE { cx: dc.vport_ext.0, cy: dc.vport_ext.1 });
    }
    if dc.map_mode == MM_ISOTROPIC || dc.map_mode == MM_ANISOTROPIC {
        if xn == 0 || xd == 0 || yn == 0 || yd == 0 {
            return FALSE;
        }
        let nx = ((dc.vport_ext.0 as i64) * (xn as i64) / (xd as i64)) as i32;
        let ny = ((dc.vport_ext.1 as i64) * (yn as i64) / (yd as i64)) as i32;
        if !dc.emf_attr(31, &[xn as u32, xd as u32, yn as u32, yd as u32]) { return FALSE; }
        dc.vport_ext = (if nx == 0 { 1 } else { nx }, if ny == 0 { 1 } else { ny });
        if dc.map_mode == MM_ISOTROPIC {
            let (rx, ry, mx, my) = dc.device_metrics();
            dc.fix_isotropic(rx, ry, mx, my);
        }
        dc.update_xforms();
    }
    TRUE
}

// The NT entry has distinct input and output arrays. Snapshot one DC
// transform before touching either, and only write after both ranges and
// the requested transform have been validated. The public calls are in-place.
pub(super) unsafe fn transform_points(
    hdc: usize,
    src: *const POINT,
    dst: *mut POINT,
    count: i32,
    inverse: bool,
) -> BOOL {
    if count < 0
        || !guest_buffer(src, count as usize, false)
        || !guest_buffer(dst, count as usize, true)
    {
        return FALSE;
    }
    let xf = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return FALSE;
        };
        if inverse {
            if !dc.vport_to_world_valid {
                return FALSE;
            }
            dc.vport_to_world
        } else {
            dc.world_to_vport
        }
    };
    let count = count as usize;
    let transform = |i| {
        let p = src.add(i).read_unaligned();
        let x = p.x as f64;
        let y = p.y as f64;
        let nx = gdi_round(x * xf.eM11 as f64 + y * xf.eM21 as f64 + xf.eDx as f64);
        let ny = gdi_round(x * xf.eM12 as f64 + y * xf.eM22 as f64 + xf.eDy as f64);
        dst.add(i).write_unaligned(POINT { x: nx, y: ny });
    };
    let offset = (dst as usize).wrapping_sub(src as usize);
    if offset != 0 && offset < count * std::mem::size_of::<POINT>() {
        (0..count).rev().for_each(transform);
    } else {
        (0..count).for_each(transform);
    }
    TRUE
}

pub unsafe extern "win64" fn LPtoDP(hdc: usize, pts: *mut POINT, count: i32) -> BOOL {
    transform_points(hdc, pts, pts, count, false)
}

pub unsafe extern "win64" fn DPtoLP(hdc: usize, pts: *mut POINT, count: i32) -> BOOL {
    transform_points(hdc, pts, pts, count, true)
}

const MAX_DISPLAY_GAMMA_ENTRIES: usize = 64;

fn display_gamma_sink() -> &'static Mutex<HashMap<u32, Arc<[u16; 768]>>> {
    static SINK: OnceLock<Mutex<HashMap<u32, Arc<[u16; 768]>>>> = OnceLock::new();
    SINK.get_or_init(|| Mutex::new(HashMap::new()))
}

fn identity_gamma_ramp() -> [u16; 768] {
    std::array::from_fn(|i| ((i & 0xFF) as u16) << 8)
}

pub(super) fn display_calibration_gamma(source: u32) -> Option<[u16; 768]> {
    let id = crate::macos::display::monitors().get(source as usize)?.id;
    let ramp = {
        let map = display_gamma_sink()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.get(&id).cloned()
    };
    ramp.map(|r| *r)
}

/// Installs or clears the guest-local display calibration gamma ramp for active
/// VidPN `source` (`0`-based monitor index). Never mutates host display hardware.
/// Respects KMT/DXGI exclusive display ownership (`ERROR_ACCESS_DENIED`).
/// Passing `None` or an exact default identity ramp clears the stored entry.
pub(super) fn set_display_calibration_gamma(
    source: u32,
    ramp: Option<[u16; 768]>,
) -> Result<(), u32> {
    let monitors = crate::macos::display::monitors();
    let Some(mon) = monitors.get(source as usize) else {
        return Err(crate::types::err::ERROR_INVALID_PARAMETER);
    };
    let id = mon.id;
    if crate::dxgi::adapter::monitor_exclusively_owned(id) {
        return Err(crate::types::err::ERROR_ACCESS_DENIED);
    }
    let active_ids: Vec<u32> = monitors.iter().map(|m| m.id).collect();
    let mut map = display_gamma_sink()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.retain(|k, _| active_ids.contains(k));
    match ramp {
        None => {
            map.remove(&id);
        }
        Some(table) if table == identity_gamma_ramp() => {
            map.remove(&id);
        }
        Some(table) => {
            if !map.contains_key(&id) && map.len() >= MAX_DISPLAY_GAMMA_ENTRIES {
                return Err(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
            }
            map.insert(id, Arc::new(table));
        }
    }
    Ok(())
}

pub(super) fn set_private_gamma_ramp(hdc: usize, ramp: Option<Box<[u16; 768]>>) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    dc.private_gamma_ramp = ramp;
    TRUE
}

// Per-DC ramps belong to the DC, so deletion (including window teardown)
// drops them together. Shared display calibration ramps persist per active
// guest monitor behind KMT exclusive ramps. Never hold the GDI lock while
// consulting USER32, KMT, or the shared display gamma sink.
pub(super) fn gamma_ramps(hdc: usize) -> Option<([u16; 768], Option<[u16; 768]>)> {
    let (private, public, source, window_hwnd) = {
        let m = objs().lock().unwrap();
        let Obj::Dc(dc) = m.get(&hdc)? else { return None };
        let window_hwnd = if dc.display_source.is_none()
            && dc.printer.is_none()
            && dc.meta.is_none()
            && (dc.window != 0 || hdc == WINDOW_DC_BASE)
        {
            Some(if dc.window == 0 {
                crate::user32::window::DESKTOP_HWND
            } else {
                dc.window
            })
        } else {
            None
        };
        (
            dc.private_gamma_ramp.as_deref().copied(),
            dc.gamma_ramp.as_deref().copied(),
            dc.display_source,
            window_hwnd,
        )
    };
    let effective_source = source.or_else(|| {
        window_hwnd.and_then(|hwnd| {
            crate::user32::monitor::window_display_source(hwnd)
                .or_else(|| crate::user32::monitor::display_source(None))
        })
    });
    let public = public
        .or_else(|| effective_source.and_then(crate::misc::win32u::kmt::gamma_for_dc))
        .or_else(|| effective_source.and_then(display_calibration_gamma))
        .unwrap_or_else(identity_gamma_ramp);
    Some((public, private))
}

pub unsafe extern "win64" fn GetDeviceGammaRamp(hdc: usize, ramp: *mut u16) -> BOOL {
    if !guest_buffer(ramp, 768, true) {
        return FALSE;
    }
    let Some((rgb, _)) = gamma_ramps(hdc) else { return FALSE };
    ramp.cast::<[u16; 768]>().write_unaligned(rgb);
    TRUE
}

pub unsafe extern "win64" fn SetDeviceGammaRamp(hdc: usize, ramp: *const u16) -> BOOL {
    if !guest_buffer(ramp, 768, false) {
        return FALSE;
    }
    let mut table = Box::new([0u16; 768]);
    for i in 0..768usize {
        table[i] = ramp.add(i).read_unaligned();
    }
    // Validate each of the 3 RGB channels (256 entries each) is monotonically non-decreasing.
    for c in 0..3usize {
        let ch = &table[c * 256..(c + 1) * 256];
        if ch.windows(2).any(|w| w[0] > w[1]) {
            return FALSE;
        }
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    dc.gamma_ramp = Some(table);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bmi_header(w: i32, h: i32, bpp: u16) -> [u8; 40] {
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&w.to_le_bytes());
        bmi[8..12].copy_from_slice(&h.to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&bpp.to_le_bytes());
        bmi
    }

    #[test]
    fn wine12_region_expansion_limit_preserves_destination() {
        // 1,025 x 1,025 separated cells exceed the combined band budget.
        let mut vertical = RegionData::empty();
        let mut horizontal = RegionData::empty();
        for i in (0..2050).step_by(2) {
            vertical.rects.push(GdiRect { left: i, top: 0, right: i+1, bottom: 2050 });
            horizontal.rects.push(GdiRect { left: 0, top: i, right: 2050, bottom: i+1 });
        }
        vertical.recompute_extents();
        horizontal.recompute_extents();
        let (a, b) = (alloc_region(vertical), alloc_region(horizontal));
        unsafe {
            let dst = CreateRectRgn(3,4,7,8);
            assert_eq!(CombineRgn(dst, a, b, RGN_AND), RGN_ERROR);
            let mut rc = GdiRect::default();
            assert_eq!(GetRgnBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left:3, top:4, right:7, bottom:8 });
            assert_eq!(CreateEllipticRgn(0, i32::MIN, 99, i32::MAX), 0);
            for h in [a,b,dst] { DeleteObject(h); }
        }
    }

    #[test]
    fn wine12_logical_blits_and_clip_use_independent_dc_origins() {
        unsafe {
            let (src, dst) = (CreateCompatibleDC(0), CreateCompatibleDC(0));
            let info = make_bmi_header(4, -3, 32);
            let mut bits = std::ptr::null_mut();
            let a = CreateDIBSection(src, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let b = CreateDIBSection(dst, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old_a = SelectObject(src, a);
            let old_b = SelectObject(dst, b);
            assert_eq!(SetWindowOrgEx(src, 30, 40, std::ptr::null_mut()), TRUE);
            assert_eq!(SetWindowOrgEx(dst, 10, 20, std::ptr::null_mut()), TRUE);
            let mut rc = GdiRect::default();
            assert_eq!(GetClipBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 10, top: 20, right: 14, bottom: 23 });
            assert_eq!(IntersectClipRect(dst, 11, 21, 14, 23), SIMPLEREGION);
            assert_eq!(GetClipBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 11, top: 21, right: 14, bottom: 23 });
            assert_eq!(SetPixel(src, 31, 41, 0x112233), 0x112233);
            assert_eq!(PatBlt(dst, 10, 20, 4, 3, WHITENESS), TRUE);
            assert_eq!(GetPixel(dst, 11, 21), 0xffffff);
            assert_eq!(BitBlt(dst, 10, 20, 4, 3, src, 30, 40, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dst, 11, 21), 0x112233);
            assert_eq!(GdiAlphaBlend(dst, 12, 21, 1, 1, src, 31, 41, 1, 1, 0x00ff0000), TRUE);
            assert_eq!(GetPixel(dst, 12, 21), 0x112233);
            assert_eq!(ExcludeClipRect(dst, 11, 21, 12, 22), COMPLEXREGION);
            assert_eq!(SetPixel(dst, 11, 21, 0), CLR_INVALID);
            assert_eq!(SelectClipRgn(dst, 0), SIMPLEREGION);
            assert_eq!(SetWindowOrgEx(dst, 0, 0, std::ptr::null_mut()), TRUE);
            assert_eq!(GetPixel(dst, 1, 1), 0x112233);
            assert_eq!(GetPixel(dst, 0, 0), 0);
            SelectObject(src, old_a);
            SelectObject(dst, old_b);
            DeleteObject(a);
            DeleteObject(b);
            DeleteDC(src);
            DeleteDC(dst);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn wine12_blit_exports_unpack_distinct_win64_stack_slots() {
        // Call through the registered address. A typed native Rust call alone
        // uses the host's own stack layout and would mask this regression.
        type Entry = unsafe extern "C" fn(
            u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
            f64, f64, f64, f64,
        ) -> BOOL;
        unsafe {
            let (src, dst) = (CreateCompatibleDC(0), CreateCompatibleDC(0));
            let info = make_bmi_header(2, -3, 32);
            let mut bits = std::ptr::null_mut();
            let a = CreateDIBSection(src, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let b = CreateDIBSection(dst, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old_a = SelectObject(src, a);
            let old_b = SelectObject(dst, b);
            SetPixel(src, 1, 2, 0x00123456);
            for (dll, name, last) in [
                ("gdi32.dll", "StretchBlt", SRCCOPY),
                ("gdi32.dll", "GdiTransparentBlt", 0x00fffffe),
                ("msimg32.dll", "TransparentBlt", 0x00fffffe),
                ("win32u.dll", "NtGdiTransparentBlt", 0x00fffffe),
                ("gdi32.dll", "GdiAlphaBlend", 255 << 16),
                ("msimg32.dll", "AlphaBlend", 255 << 16),
                ("win32u.dll", "NtGdiStretchBlt", SRCCOPY),
                ("win32u.dll", "NtGdiAlphaBlend", 255 << 16),
            ] {
                SetPixel(dst, 1, 2, 0);
                let entry: Entry = std::mem::transmute(crate::lookup(dll, name).unwrap());
                assert_eq!(entry(
                    dst as u64, 0, 0, 2, 3, src as u64, 0, 0,
                    0xface_0000_0000_0002, 0xbeef_0000_0000_0003, 0xabcd_0000_0000_0000 | last as u64,
                    0, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0,
                ), TRUE, "{name}");
                assert_eq!(GetPixel(dst, 1, 2), 0x00123456, "{name}");
            }
            SelectObject(src, old_a);
            SelectObject(dst, old_b);
            DeleteObject(a);
            DeleteObject(b);
            DeleteDC(src);
            DeleteDC(dst);
        }
    }

    #[test]
    fn wine12_dc_save_restore_and_bitmap_roundtrip() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = make_bmi_header(2, 2, 24);
            let mut bits = std::ptr::null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let original = SelectObject(dc, bm);
            let pixels = [1u8,2,3,4,5,6, 11,12,13,14,15,16];
            assert_eq!(SetBitmapBits(bm, 12, pixels.as_ptr()), 12);
            assert_eq!(GetBitmapBits(bm, 0, std::ptr::null_mut()), 12);
            let mut copy = [0xcc_u8; 14];
            assert_eq!(GetBitmapBits(bm, 11, copy.as_mut_ptr().add(1)), 11);
            assert_eq!(&copy[1..12], &pixels[..11]);
            assert_eq!((copy[0], copy[12], copy[13]), (0xcc, 0xcc, 0xcc));
            assert_eq!(GetPixel(dc, 0, 0), 0x00010203);
            assert_eq!(GetPixel(dc, 1, 1), 0x000e0f10);
            let mut dim = [0xdd_u8; 10];
            let out = dim.as_mut_ptr().add(1).cast::<SIZE>();
            assert_eq!(SetBitmapDimensionEx(bm, 123, 456, out), TRUE);
            assert_eq!(GetBitmapDimensionEx(bm, out), TRUE);
            let dim_val = out.read_unaligned();
            assert_eq!((dim_val.cx, dim_val.cy), (123,456));
            assert_eq!((dim[0],dim[9]), (0xdd,0xdd));
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SetDCBrushColor(dc, 0x123456), 0xffffff);
            assert_eq!(SetDCPenColor(dc, 0xabcdef), 0);
            assert_eq!(SetArcDirection(dc, 2), 1);
            assert_eq!(SetROP2(dc, 7), 13);
            assert_eq!(SetTextCharacterExtra(dc, 3), 0);
            assert_eq!(MoveToEx(dc, 7, -5, std::ptr::null_mut()), TRUE);
            assert_eq!(IntersectClipRect(dc, 0, 0, 1, 1), SIMPLEREGION);
            assert_eq!(SaveDC(dc), 2);
            assert_eq!(OffsetClipRgn(dc, 1, 1), SIMPLEREGION);
            assert_eq!(SetDCPenColor(dc, 0), 0xabcdef);
            assert_eq!(RestoreDC(dc, i32::MIN), FALSE);
            assert_eq!(RestoreDC(dc, 3), FALSE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetDCPenColor(dc), 0xabcdef);
            assert_eq!(GetPixel(dc, 0, 0), 0x00010203);
            assert_eq!(GetPixel(dc, 1, 1), CLR_INVALID);
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), bm);
            assert_eq!(SaveDC(dc), 2);
            assert_eq!(RestoreDC(dc, 1), TRUE);
            assert_eq!(RestoreDC(dc, -1), FALSE);
            assert_eq!(GetDCBrushColor(dc), 0xffffff);
            assert_eq!(GetDCPenColor(dc), 0);
            assert_eq!(GetArcDirection(dc), 1);
            assert_eq!(GetROP2(dc), 13);
            assert_eq!(GetTextCharacterExtra(dc), 0);
            let mut pt = POINT { x: -1, y: -1 };
            assert_eq!(GetCurrentPositionEx(dc, &mut pt), TRUE);
            assert_eq!(pt, POINT::default());
            assert_eq!(GetPixel(dc, 1, 1), 0x000e0f10);
            SelectObject(dc, original);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_text_widths_spacing_clipping_and_empty_opaque_output() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = make_bmi_header(48, -32, 32);
            let mut bits = std::ptr::null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let original = SelectObject(dc, bm);
            let null = std::ptr::null();
            let mut raw = [0xcc_u8; 10];
            let widths = raw.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(GetCharWidthW(dc, 87, 88, widths), TRUE);
            assert!(widths.read_unaligned() > widths.add(1).read_unaligned());
            assert_eq!(GetCharWidthW(dc, 90, 88, widths), FALSE);
            assert_eq!(GetCharWidthA(dc, 255, 256, widths), FALSE);
            assert_eq!((raw[0],raw[9]), (0xcc,0xcc));
            let mut sz = SIZE { cx: 0, cy: 0 };
            let mut fit = -1;
            assert_eq!(GetTextExtentExPointA(dc, b"iW".as_ptr(), 2, 5, &mut fit, widths, &mut sz), TRUE);
            assert_eq!(fit, 1);
            assert_eq!(widths.read_unaligned(), 4);
            assert_eq!(widths.add(1).read_unaligned(), sz.cx);
            let old_width = sz.cx;
            assert_eq!(SetTextCharacterExtra(dc, 2), 0);
            assert_eq!(GetTextExtentPoint32A(dc, b"iW".as_ptr(), 2, &mut sz), TRUE);
            assert_eq!(sz.cx, old_width + 4);
            let mut face = [0xffff; 4];
            let mut face_a = [0xff; 4];
            assert_eq!(GetTextFaceW(dc, 0, std::ptr::null_mut()), 7);
            assert_eq!(GetTextFaceW(dc, 4, face.as_mut_ptr()), 4);
            assert_eq!(GetTextFaceA(dc, 4, face_a.as_mut_ptr()), 3);
            assert_eq!(face, [83,121,115,0]);
            assert_eq!(&face_a, b"Sys\0");
            assert_eq!(SetBkMode(dc, 1), 2);
            assert_eq!(SetBkColor(dc, 0x00010203), 0xffffff);
            let rect = GdiRect { left: 4, top: 5, right: 20, bottom: 17 };
            assert_eq!(ExtTextOutW(dc, 0, 0, 2, &rect, null, 0, std::ptr::null()), TRUE);
            assert_eq!(GetPixel(dc, 5, 6), 0x00010203);
            assert_eq!(GetPixel(dc, 20, 10), 0);
            assert_eq!(ExtTextOutW(dc, 0, 0, 0, &rect, null, 1, std::ptr::null()), FALSE);
            assert_eq!(SetTextAlign(dc, 1), 0);
            assert_eq!(MoveToEx(dc, 3, 6, std::ptr::null_mut()), TRUE);
            let deltas = [5, 3, 9, -1];
            let text = [b'A' as u16, b'B' as u16];
            assert_eq!(ExtTextOutW(dc, 100, 200, 0x2004, &rect, text.as_ptr(), 2, deltas.as_ptr()), TRUE);
            let mut pt = POINT::default();
            assert_eq!(GetCurrentPositionEx(dc, &mut pt), TRUE);
            assert_eq!(pt, POINT { x: 21, y: 8 });
            assert_eq!(GetPixel(dc, 3, 6), 0);
            assert_eq!(GetPixel(dc, 21, 10), 0);
            SelectObject(dc, original);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn wine12_glyph_indices_measure_and_draw_with_same_font() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = make_bmi_header(64, -32, 32);
            let mut bits = std::ptr::null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let original = SelectObject(dc, bm);
            let mut raw = [0xcd_u8; 8];
            let glyphs = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetGlyphIndicesA(dc, b"ABC".as_ptr(), 3, glyphs, 1), 3);
            assert_ne!(glyphs.read_unaligned(), 0xffff);
            assert_eq!((raw[0],raw[7]), (0xcd,0xcd));
            let mut widths = [0; 3];
            assert_eq!(GetCharWidthI(dc, 0, 3, glyphs, widths.as_mut_ptr()), TRUE);
            let mut sz = SIZE { cx: 0, cy: 0 };
            assert_eq!(GetTextExtentPointI(dc, glyphs, 3, &mut sz), TRUE);
            assert_eq!(sz.cx, widths.iter().sum::<i32>());
            assert!(sz.cx > 0);
            assert_eq!(SetTextColor(dc, 0x00ffffff), 0);
            assert_eq!(SetBkMode(dc, 1), 2);
            assert_eq!(ExtTextOutW(dc, 2, 2, 0x10, std::ptr::null(), glyphs, 3, std::ptr::null()), TRUE);
            assert!((0..32).any(|y| (0..64).any(|x| GetPixel(dc, x, y) != 0)));
            SelectObject(dc, original);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn wine12_wgl_and_gdi_share_the_dc_pixel_format() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut descriptor = [0xcd_u8; 42];
            let out = descriptor.as_mut_ptr().add(1);
            assert!(GdiDescribePixelFormat(dc, 1, 40, out) >= 1);
            assert_eq!((descriptor[0],descriptor[41]), (0xcd,0xcd));
            let index = ChoosePixelFormat(dc, out);
            assert!(index > 0);
            assert_eq!(GetPixelFormat(dc), 0);
            assert_eq!(GdiSetPixelFormat(dc, index, out), TRUE);
            assert_eq!(crate::misc::opengl32::wglGetPixelFormat(dc), index);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(GetPixelFormat(dc), 0);
        }
    }

    #[test]
    fn wine12_gradient_and_transparency_are_clipped_and_overlap_safe() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = make_bmi_header(12, -8, 32);
            let mut bits = std::ptr::null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let original = SelectObject(dc, bm);
            let mut raw = [0xcc_u8; 50];
            let vertices = raw.as_mut_ptr().add(1);
            for (i,(x,y,color)) in [(0i32,0i32,[0xff00u16,0,0,0xff00]),(8,8,[0,0,0xff00,0xff00]),(8,0,[0,0xff00,0,0xff00])].into_iter().enumerate() {
                let v = vertices.add(16*i);
                v.cast::<i32>().write_unaligned(x);
                v.add(4).cast::<i32>().write_unaligned(y);
                v.add(8).cast::<[u16;4]>().write_unaligned(color);
            }
            let mut indexes = [0xcc_u8; 18];
            let mesh = indexes.as_mut_ptr().add(1).cast::<u32>();
            for (i,n) in [0,1,2,3].into_iter().enumerate() { mesh.add(i).write_unaligned(n); }
            // No partial draw when a later mesh primitive has a bad index.
            assert_eq!(GdiGradientFill(dc, vertices, 3, mesh, 2, 0), FALSE);
            assert_eq!(GetPixel(dc, 0, 0), 0);
            assert_eq!(crate::misc::msimg32::GradientFill(dc, vertices, 3, mesh, 1, 0), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x000000ff);
            assert_eq!(GetPixel(dc, 4, 7), 0x007f007f);
            assert_eq!(GetPixel(dc, 8, 7), 0);
            assert_eq!(GdiGradientFill(dc, vertices, 3, mesh, 1, 1), TRUE);
            assert_eq!(GetPixel(dc, 7, 4), 0x007f007f);
            assert_eq!(crate::misc::win32u::NtGdiGradientFill(dc, vertices, 3, mesh, 1, 2), TRUE);
            assert_eq!(GetPixel(dc, 4, 2), 0x003f3f7f);
            assert_eq!((raw[0], raw[49], indexes[0], indexes[17]), (0xcc,0xcc,0xcc,0xcc));
            for (i,color) in [0x010203,0x110011,0x445566,0x778899,0xabcdef].into_iter().enumerate() {
                SetPixel(dc,i as i32,7,color);
            }
            assert_eq!(crate::misc::msimg32::TransparentBlt(dc,1,7,4,1,dc,0,7,4,1,0x110011), TRUE);
            assert_eq!((GetPixel(dc,1,7), GetPixel(dc,2,7), GetPixel(dc,3,7), GetPixel(dc,4,7)),
                (0x010203,0x445566,0x445566,0x778899));
            assert_eq!(GdiTransparentBlt(dc,1,7,-4,1,dc,0,7,4,1,0x110011), FALSE);
            assert_eq!(IntersectClipRect(dc,0,0,2,2), SIMPLEREGION);
            assert_eq!(StretchBlt(dc,0,0,i32::MAX,i32::MAX,dc,0,7,1,1,SRCCOPY), TRUE);
            assert_eq!(SelectClipRgn(dc,0), SIMPLEREGION);
            assert_eq!(GetPixel(dc,1,1),0x010203);
            assert_ne!(GetPixel(dc,2,1),0x010203);
            assert_eq!(BitBlt(dc, i32::MAX, 0, i32::MAX, i32::MAX, dc, 0, 0, SRCCOPY), TRUE);
            SelectObject(dc,original);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn wine12_line_rop_polygon_region_and_system_owned_brush() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = make_bmi_header(16, -16, 32);
            let mut bits = std::ptr::null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let original = SelectObject(dc, bm);
            let brush = CreateSolidBrush(0x00123456);
            set_system_object(brush,true);
            assert_eq!(DeleteObject(brush),TRUE);
            assert_eq!(GetObjectType(brush),OBJ_BRUSH);
            let old_pen = SelectObject(dc,GetStockObject(DC_PEN as i32));
            SetDCPenColor(dc,0x00010203);
            assert_eq!(MoveToEx(dc,-4,2,std::ptr::null_mut()),TRUE);
            assert_eq!(LineTo(dc,7,2),TRUE);
            assert_eq!(GetPixel(dc,6,2),0x00010203);
            assert_eq!(GetPixel(dc,7,2),0);
            assert_eq!(SetROP2(dc,7),13);
            MoveToEx(dc,0,2,std::ptr::null_mut());
            let mut raw = [0xcc_u8;34];
            let pts = raw.as_mut_ptr().add(1).cast::<POINT>();
            for (i,(x,y)) in [(2,2),(12,2),(12,12),(2,12)].into_iter().enumerate() {
                pts.add(i).write_unaligned(POINT{x,y});
            }
            assert_eq!(PolylineTo(dc,pts,1),TRUE);
            assert_eq!(GetPixel(dc,1,2),0);
            let mut pt=POINT::default();
            assert_eq!(GetCurrentPositionEx(dc,&mut pt),TRUE);
            assert_eq!(pt,POINT{x:2,y:2});
            assert_eq!(SetROP2(dc,13),7);
            assert_eq!(PolyBezier(dc,pts,3),FALSE);
            assert_eq!(PolyBezier(dc,pts,4),TRUE);
            assert_eq!(GetCurrentPositionEx(dc,&mut pt),TRUE);
            assert_eq!(pt,POINT{x:2,y:12});
            let r=CreatePolygonRgn(pts,4,1);
            assert_ne!(r,0);
            assert_eq!(PtInRegion(r,4,4),TRUE);
            assert_eq!(PtInRegion(r,12,4),FALSE);
            assert_eq!(FillRgn(dc,r,brush),TRUE);
            assert_eq!(GetPixel(dc,5,5),0x00123456);
            assert_eq!(InvertRgn(dc,r),TRUE);
            assert_eq!(GetPixel(dc,5,5),0x00edcba9);
            let old_brush=SelectObject(dc,brush);
            let old_dc_pen=SelectObject(dc,GetStockObject(NULL_PEN as i32));
            assert_eq!(Polygon(dc,pts,4),TRUE);
            assert_eq!(GetPixel(dc,5,5),0x00123456);
            assert_eq!(SetPolyFillMode(dc,2),1);
            assert_eq!(GetPolyFillMode(dc),2);
            assert_eq!(PolylineTo(dc,pts,u32::MAX),FALSE);
            assert_eq!(GetCharWidthI(dc,0,u32::MAX,pts.cast(),pts.cast()),FALSE);
            assert_eq!(GetGlyphIndicesA(dc,raw.as_ptr(),i32::MAX,pts.cast(),0),u32::MAX);
            assert_eq!((raw[0],raw[33]),(0xcc,0xcc));
            assert_ne!(old_dc_pen,0);
            SelectObject(dc,old_pen);
            SelectObject(dc,old_brush);
            set_system_object(brush,false);
            assert_eq!(DeleteObject(brush),TRUE);
            assert_eq!(DeleteObject(r),TRUE);
            SelectObject(dc,original);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn dc_font_extent() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let f = CreateFontA(-20, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, c"Arial".as_ptr() as LPCSTR);
            let old = SelectObject(dc, f);
            assert_eq!(old, stock_handle(SYSTEM_FONT));
            let s: Vec<u16> = "abcd".encode_utf16().collect();
            let mut sz = SIZE { cx: 0, cy: 0 };
            assert_eq!(GetTextExtentPoint32W(dc, s.as_ptr(), 4, &mut sz), TRUE);
            // CoreText font substitutions vary by host. GDI extent is the
            // sum of this DC's actual advances at the requested cell height.
            let mut advances = [0i32; 4];
            assert_eq!(GetCharWidth32W(dc, b'a' as u32, b'd' as u32, advances.as_mut_ptr()), TRUE);
            assert!(advances.iter().all(|&width| width > 0));
            assert_eq!((sz.cx, sz.cy), (advances.iter().sum::<i32>(), 20));

            // Proportional width: "iiii" is narrower than "WWWW", and A matches W.
            let mut sz_narrow = SIZE { cx: 0, cy: 0 };
            let mut sz_wide = SIZE { cx: 0, cy: 0 };
            assert_eq!(GetTextExtentPoint32A(dc, b"iiii".as_ptr(), 4, &mut sz_narrow), TRUE);
            assert_eq!(GetTextExtentPoint32A(dc, b"WWWW".as_ptr(), 4, &mut sz_wide), TRUE);
            assert!(sz_narrow.cx < sz_wide.cx);

            // Monospace font gives equal widths for "iiii" and "WWWW".
            let mono = CreateFontA(-20, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, FIXED_PITCH as usize, c"Consolas".as_ptr() as LPCSTR);
            SelectObject(dc, mono);
            assert_eq!(GetTextExtentPoint32A(dc, b"iiii".as_ptr(), 4, &mut sz_narrow), TRUE);
            assert_eq!(GetTextExtentPoint32A(dc, b"WWWW".as_ptr(), 4, &mut sz_wide), TRUE);
            assert_eq!(sz_narrow.cx, sz_wide.cx);

            assert_eq!(SelectObject(dc, old), mono);
            assert_eq!(DeleteObject(mono), TRUE);
            assert_eq!(DeleteObject(f), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(DeleteDC(dc), FALSE);
            assert_eq!(GetStockObject(4), stock_handle(4));
            assert_eq!(GetObjectType(stock_handle(DEFAULT_GUI_FONT)), OBJ_FONT);
            assert_eq!(GetObjectType(stock_handle(BLACK_PEN)), OBJ_PEN);
        }
    }

    #[test]
    fn dib_rasterizer_pixels_patblt_rectangle_bitblt_stretchblt() {
        unsafe {
            let dc1 = CreateCompatibleDC(0);
            let dc2 = CreateCompatibleDC(0);
            let bmi = make_bmi_header(8, -8, 32); // 8x8 top-down 32bpp
            let mut bits1: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut bits2: *mut std::ffi::c_void = std::ptr::null_mut();
            let bm1 = CreateDIBSection(dc1, bmi.as_ptr(), 0, &mut bits1, std::ptr::null_mut(), 0);
            let bm2 = CreateDIBSection(dc2, bmi.as_ptr(), 0, &mut bits2, std::ptr::null_mut(), 0);
            assert_ne!(bm1, 0);
            assert_ne!(bm2, 0);
            assert!(!bits1.is_null() && !bits2.is_null());

            let old1 = SelectObject(dc1, bm1);
            let old2 = SelectObject(dc2, bm2);
            assert_eq!(old1, stock_handle(DEFAULT_STOCK_BITMAP));

            // SetPixel / GetPixel roundtrip (COLORREF 0x00BBGGRR)
            let red = 0x0000_00FF;
            let green = 0x0000_FF00;
            let blue = 0x00FF_0000;
            assert_eq!(SetPixel(dc1, 1, 2, red), red);
            assert_eq!(GetPixel(dc1, 1, 2), red);
            assert_eq!(GetPixel(dc1, 99, 99), CLR_INVALID);

            // PatBlt with custom brush, WHITENESS, BLACKNESS
            let br = CreateSolidBrush(green);
            SelectObject(dc1, br);
            assert_eq!(PatBlt(dc1, 0, 0, 4, 4, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc1, 2, 2), green);
            assert_eq!(PatBlt(dc1, 0, 0, 2, 2, WHITENESS), TRUE);
            assert_eq!(GetPixel(dc1, 0, 0), 0x00FF_FFFF);
            assert_eq!(PatBlt(dc1, 0, 0, 1, 1, BLACKNESS), TRUE);
            assert_eq!(GetPixel(dc1, 0, 0), 0x0000_0000);

            // Rectangle: blue border, green fill
            let pen = CreatePen(PS_SOLID as i32, 1, blue);
            SelectObject(dc1, pen);
            assert_eq!(Rectangle(dc1, 1, 1, 6, 6), TRUE);
            assert_eq!(GetPixel(dc1, 1, 1), blue); // border
            assert_eq!(GetPixel(dc1, 5, 5), blue); // bottom-right border
            assert_eq!(GetPixel(dc1, 3, 3), green); // interior

            // BitBlt SRCCOPY and SRCINVERT
            assert_eq!(BitBlt(dc2, 0, 0, 8, 8, dc1, 0, 0, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dc2, 1, 1), blue);
            assert_eq!(GetPixel(dc2, 3, 3), green);
            assert_eq!(BitBlt(dc2, 0, 0, 8, 8, dc1, 0, 0, SRCINVERT), TRUE);
            assert_eq!(GetPixel(dc2, 3, 3), 0x0000_0000); // XOR with self -> 0

            // StretchBlt 2x nearest-neighbor upscale
            assert_eq!(SetPixel(dc1, 0, 0, red), red);
            assert_eq!(SetPixel(dc1, 1, 0, blue), blue);
            assert_eq!(StretchBlt(dc2, 0, 0, 4, 4, dc1, 0, 0, 2, 2, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dc2, 0, 0), red);
            assert_eq!(GetPixel(dc2, 1, 1), red);
            assert_eq!(GetPixel(dc2, 2, 0), blue);
            assert_eq!(GetPixel(dc2, 3, 1), blue);

            SelectObject(dc1, old1);
            SelectObject(dc2, old2);
            DeleteObject(pen);
            DeleteObject(br);
            DeleteObject(bm1);
            DeleteObject(bm2);
            DeleteDC(dc1);
            DeleteDC(dc2);
        }
    }

    #[test]
    fn get_set_dibits_32_and_24_conversion_and_get_object() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bmi32 = make_bmi_header(2, 2, 32); // bottom-up 2x2 32bpp
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi32.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            assert_ne!(hbm, 0);
            SelectObject(dc, hbm);

            // SetDIBits with 24-bit BGR top-down buffer (2px * 3B = 6B -> padded to 8B stride!)
            let bmi24 = make_bmi_header(2, -2, 24);
            let src24: [u8; 16] = [
                // Row 0 (top): px(0,0)=R(0x11,0x22,0x33 -> BGR 33,22,11), px(1,0)=(44,55,66 -> BGR 66,55,44)
                0x33, 0x22, 0x11, 0x66, 0x55, 0x44, 0x00, 0x00,
                // Row 1 (bottom): px(0,1)=(77,88,99 -> BGR 99,88,77), px(1,1)=(AA,BB,CC -> BGR CC,BB,AA)
                0x99, 0x88, 0x77, 0xCC, 0xBB, 0xAA, 0x00, 0x00,
            ];
            assert_eq!(SetDIBits(dc, hbm, 0, 2, src24.as_ptr(), bmi24.as_ptr(), 0), 2);
            assert_eq!(GetPixel(dc, 0, 0), 0x0033_2211);
            assert_eq!(GetPixel(dc, 1, 0), 0x0066_5544);
            assert_eq!(GetPixel(dc, 0, 1), 0x0099_8877);
            assert_eq!(GetPixel(dc, 1, 1), 0x00CC_BBAA);

            // GetDIBits back out as 24-bit BGR bottom-up
            let mut bmi24_out = make_bmi_header(2, 2, 24);
            let mut dst24 = [0u8; 16];
            assert_eq!(GetDIBits(dc, hbm, 0, 2, dst24.as_mut_ptr(), bmi24_out.as_mut_ptr(), 0), 2);
            // Bottom-up row 0 is logical y=1, row 1 is logical y=0!
            assert_eq!(&dst24[0..6], &[0x99, 0x88, 0x77, 0xCC, 0xBB, 0xAA]);
            assert_eq!(&dst24[8..14], &[0x33, 0x22, 0x11, 0x66, 0x55, 0x44]);

            // GetObject: BITMAP (32B), DIBSECTION (104B), LOGBRUSH (16B), LOGPEN (16B), LOGFONTA/W
            let mut bm_buf = [0u8; 32];
            assert_eq!(GetObjectW(hbm, 32, bm_buf.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm_buf[4..8].try_into().unwrap()), 2);
            assert_eq!(i32::from_le_bytes(bm_buf[8..12].try_into().unwrap()), 2);
            assert_eq!(u16::from_le_bytes(bm_buf[18..20].try_into().unwrap()), 32);
            assert_eq!(usize::from_le_bytes(bm_buf[24..32].try_into().unwrap()), bits as usize);

            let mut ds_buf = [0u8; 104];
            assert_eq!(GetObjectW(hbm, 104, ds_buf.as_mut_ptr()), 104);
            assert_eq!(u32::from_le_bytes(ds_buf[0x20..0x24].try_into().unwrap()), 40);

            let br = CreateSolidBrush(0x0012_3456);
            let mut lb = [0u8; 16];
            assert_eq!(GetObjectA(br, 16, lb.as_mut_ptr()), 16);
            assert_eq!(u32::from_le_bytes(lb[4..8].try_into().unwrap()), 0x0012_3456);

            let pen = CreatePen(PS_SOLID as i32, 3, 0x0065_4321);
            let mut lp = [0u8; 16];
            assert_eq!(GetObjectA(pen, 16, lp.as_mut_ptr()), 16);
            assert_eq!(i32::from_le_bytes(lp[4..8].try_into().unwrap()), 3);
            assert_eq!(u32::from_le_bytes(lp[12..16].try_into().unwrap()), 0x0065_4321);

            let font = CreateFontA(-18, 0, 0, 0, 700, 1, 0, 0, 0, 0, 0, 0, 0, c"Verdana".as_ptr() as LPCSTR);
            let mut lfa = [0u8; 60];
            assert_eq!(GetObjectA(font, 60, lfa.as_mut_ptr()), 60);
            assert_eq!(i32::from_le_bytes(lfa[0..4].try_into().unwrap()), -18);
            assert_eq!(i32::from_le_bytes(lfa[16..20].try_into().unwrap()), 700);
            assert_eq!(&lfa[28..35], b"Verdana");

            DeleteObject(font);
            DeleteObject(pen);
            DeleteObject(br);
            DeleteObject(hbm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn gamma_ramp_per_dc_roundtrip_and_validation() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut got = [0u16; 768];
            assert_eq!(GetDeviceGammaRamp(dc, got.as_mut_ptr()), TRUE);
            assert_eq!(got[0], 0);
            assert_eq!(got[255], 255u16 << 8);

            // Set custom half-brightness monotonic ramp.
            let mut custom = [0u16; 768];
            for c in 0..3usize {
                for i in 0..256usize {
                    custom[c * 256 + i] = (i as u16) * 128;
                }
            }
            assert_eq!(SetDeviceGammaRamp(dc, custom.as_ptr()), TRUE);
            assert_eq!(GetDeviceGammaRamp(dc, got.as_mut_ptr()), TRUE);
            assert_eq!(got, custom);

            // Non-monotonic ramp must be rejected and preserve previous ramp.
            let mut bad = custom;
            bad[10] = 50000;
            bad[11] = 100;
            assert_eq!(SetDeviceGammaRamp(dc, bad.as_ptr()), FALSE);
            assert_eq!(GetDeviceGammaRamp(dc, got.as_mut_ptr()), TRUE);
            assert_eq!(got, custom);

            // Invalid DC returns FALSE.
            assert_eq!(GetDeviceGammaRamp(0, got.as_mut_ptr()), FALSE);
            assert_eq!(SetDeviceGammaRamp(0, custom.as_ptr()), FALSE);

            DeleteDC(dc);
        }
    }

    #[test]
    fn shared_display_gamma_sink_feeds_display_dcs_and_font73_without_affecting_memdc() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let drv: Vec<u16> = "DISPLAY".encode_utf16().chain([0]).collect();
            let dc1 = CreateDCW(drv.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null());
            assert_ne!(dc1, 0);
            let source = display_dc_source(dc1).expect("primary display source");
            assert_eq!(
                set_display_calibration_gamma(u32::MAX, None),
                Err(crate::types::err::ERROR_INVALID_PARAMETER)
            );

            let mut cal = [0u16; 768];
            for c in 0..3usize {
                for i in 0..256usize {
                    let v = ((i * (3 - c)) / 4).min(255) as u16;
                    cal[c * 256 + i] = v << 8;
                }
            }
            assert_eq!(set_display_calibration_gamma(source, Some(cal)), Ok(()));
            assert_eq!(display_calibration_gamma(source), Some(cal));

            // Fresh display DC and screen DC observe the shared calibration sink.
            let dc2 = CreateDCW(drv.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null());
            let screen_dc = crate::user32::window::GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(0);
            let mut got = [0u16; 768];
            assert_eq!(GetDeviceGammaRamp(dc2, got.as_mut_ptr()), TRUE);
            assert_eq!(got, cal);
            assert_eq!(GetDeviceGammaRamp(screen_dc, got.as_mut_ptr()), TRUE);
            assert_eq!(got, cal);
            assert_eq!(
                crate::misc::win32u::NtGdiGetAppliedDeviceGammaRamp(dc2, got.as_mut_ptr()),
                TRUE
            );
            assert_eq!(got, cal);

            // Memory DC stays isolated on identity.
            assert_eq!(GetDeviceGammaRamp(mem_dc, got.as_mut_ptr()), TRUE);
            assert_eq!(got, identity_gamma_ramp());

            // Per-DC SetDeviceGammaRamp overrides only that DC.
            let mut local = [0u16; 768];
            for c in 0..3usize {
                for i in 0..256usize {
                    local[c * 256 + i] = ((i / 2) as u16) << 8;
                }
            }
            assert_eq!(SetDeviceGammaRamp(dc1, local.as_ptr()), TRUE);
            assert_eq!(GetDeviceGammaRamp(dc1, got.as_mut_ptr()), TRUE);
            assert_eq!(got, local);
            assert_eq!(GetDeviceGammaRamp(dc2, got.as_mut_ptr()), TRUE);
            assert_eq!(got, cal);

            // Exact identity ramp clears the stored sink entry cleanly.
            assert_eq!(
                set_display_calibration_gamma(source, Some(identity_gamma_ramp())),
                Ok(())
            );
            assert_eq!(display_calibration_gamma(source), None);
            assert_eq!(GetDeviceGammaRamp(dc2, got.as_mut_ptr()), TRUE);
            assert_eq!(got, identity_gamma_ramp());

            assert_eq!(
                crate::user32::window::ReleaseDC(std::ptr::null_mut(), screen_dc),
                1
            );
            assert_eq!(DeleteDC(mem_dc), TRUE);
            assert_eq!(DeleteDC(dc2), TRUE);
            assert_eq!(DeleteDC(dc1), TRUE);
        }
    }

    #[test]
    fn get_device_caps_display_and_memdc_indices() {
        unsafe {
            assert_eq!(GetDeviceCaps(0, 0), 0x4000); // DRIVERVERSION
            assert_eq!(GetDeviceCaps(0, 2), 1); // TECHNOLOGY == DT_RASDISPLAY
            assert!(GetDeviceCaps(0, 8) > 0); // HORZRES
            assert!(GetDeviceCaps(0, 10) > 0); // VERTRES
            assert_eq!(GetDeviceCaps(0, 12), 32); // BITSPIXEL
            assert_eq!(GetDeviceCaps(0, 14), 1); // PLANES
            assert_eq!(GetDeviceCaps(0, 24), -1); // NUMCOLORS
            assert_eq!(GetDeviceCaps(0, 28), 0); // CURVECAPS == CC_NONE
            assert_eq!(GetDeviceCaps(0, 30), 0); // LINECAPS == LC_NONE
            assert_eq!(GetDeviceCaps(0, 32), 0x0002); // POLYGONALCAPS == PC_RECTANGLE
            assert_eq!(GetDeviceCaps(0, 34), 0x2000); // TEXTCAPS == TC_RA_ABLE
            assert_eq!(GetDeviceCaps(0, 36), 0); // CLIPCAPS == CP_NONE
            let rc = GetDeviceCaps(0, 38); // RASTERCAPS
            assert_eq!(rc, 0x0001 | 0x0008 | 0x0080 | 0x0800);
            assert_eq!(rc & 0x0200, 0, "RC_DIBTODEV must stay clear while SetDIBitsToDevice is unimplemented");
            assert_eq!(rc & 0x2000, 0, "RC_STRETCHDIB must stay clear while StretchDIBits is unimplemented");
            assert_eq!(rc & 0x1000, 0, "RC_FLOODFILL must stay clear while FloodFill is unimplemented");
            assert_eq!(GetDeviceCaps(0, 45), 0); // unused index -> 0
            assert!(GetDeviceCaps(0, 88) >= 96); // LOGPIXELSX
            assert_eq!(GetDeviceCaps(0, 108), 24); // COLORRES
            assert!(GetDeviceCaps(0, 116) >= 30); // VREFRESH
            assert_eq!(GetDeviceCaps(0, 120), 0); // SHADEBLENDCAPS == SB_NONE on display/unbacked DC
            let win_dc = window_dc(0x43210);
            assert_eq!(GetDeviceCaps(win_dc, 120), 0); // SHADEBLENDCAPS == SB_NONE on window DC without bitmap backing
            assert_eq!(GetDeviceCaps(0, 9999), 0); // unknown index -> 0

            // Selecting a 64x32 24bpp DIB into a compatible memory DC must NOT override the
            // display device capabilities reported by GetDeviceCaps (bitmap dimensions come
            // from GetObject instead), while enabling bitmap-backed SHADEBLENDCAPS.
            let screen_w = GetDeviceCaps(0, 8);
            let screen_h = GetDeviceCaps(0, 10);
            let screen_mm_w = GetDeviceCaps(0, 4);
            let screen_mm_h = GetDeviceCaps(0, 6);
            let dc = CreateCompatibleDC(0);
            assert_eq!(GetDeviceCaps(dc, 120), 0); // unbacked memory DC reports SB_NONE
            let bmi = make_bmi_header(64, -32, 24);
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, hbm);
            assert_eq!(GetDeviceCaps(dc, 120), 0x0001 | 0x0002); // SB_CONST_ALPHA | SB_PIXEL_ALPHA once bitmap-backed
            assert_eq!(GetDeviceCaps(dc, 8), screen_w);
            assert_eq!(GetDeviceCaps(dc, 10), screen_h);
            assert_eq!(GetDeviceCaps(dc, 4), screen_mm_w);
            assert_eq!(GetDeviceCaps(dc, 6), screen_mm_h);
            assert_eq!(GetDeviceCaps(dc, 12), 32);
            assert_eq!(GetDeviceCaps(dc, 14), 1);
            assert_eq!(GetDeviceCaps(dc, 108), 24);
            let mut bm_buf = [0u8; 32];
            assert_eq!(GetObjectW(hbm, 32, bm_buf.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm_buf[4..8].try_into().unwrap()), 64);
            assert_eq!(i32::from_le_bytes(bm_buf[8..12].try_into().unwrap()), 32);
            assert_eq!(u16::from_le_bytes(bm_buf[18..20].try_into().unwrap()), 24);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn get_text_extent_point_w_and_set_stretch_blt_mode() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let s: Vec<u16> = "Hello".encode_utf16().collect();
            let mut sz1 = SIZE { cx: 0, cy: 0 };
            let mut sz2 = SIZE { cx: 0, cy: 0 };
            assert_eq!(GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32, &mut sz1), TRUE);
            assert_eq!(GetTextExtentPointW(dc, s.as_ptr(), s.len() as i32, &mut sz2), TRUE);
            assert_eq!((sz1.cx, sz1.cy), (sz2.cx, sz2.cy));

            // Default mode is BLACKONWHITE (1); valid modes 1..=4 return previous mode.
            assert_eq!(SetStretchBltMode(dc, 4 /* HALFTONE */), 1);
            assert_eq!(SetStretchBltMode(dc, 3 /* COLORONCOLOR */), 4);
            assert_eq!(SetStretchBltMode(dc, 0), 0);
            assert_eq!(SetStretchBltMode(dc, 5), 0);
            assert_eq!(SetStretchBltMode(0, 4), 0);

            // DeleteObject must reject deleting a bitmap while it is selected into a DC,
            // and succeed once unselected.
            let bmi = make_bmi_header(16, -16, 32);
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            assert_ne!(hbm, 0);
            let old = SelectObject(dc, hbm);
            assert_eq!(DeleteObject(hbm), FALSE, "must reject DeleteObject on selected bitmap");
            assert_eq!(SelectObject(dc, old), hbm);
            assert_eq!(DeleteObject(hbm), TRUE);

            DeleteDC(dc);
        }
    }

    #[test]
    fn wine12_bitmap_transfer_preflights_backing_and_output_before_touching_rows() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(std::ptr::null_mut(), page * 2, libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
            assert_ne!(base, libc::MAP_FAILED);
            let guard = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let last_row = guard.sub(4);
            last_row.cast::<u32>().write_unaligned(0x12345678);
            let (dc, external) = create_external_surface_dc(1, 2, 4, last_row as usize, 8, Arc::new(()));
            let mut out = [0x55u8;8];
            assert_eq!(GetBitmapBits(external, 0, std::ptr::null_mut()), 8);
            assert_eq!(GetBitmapBits(external, 8, out.as_mut_ptr()), 0);
            assert_eq!(out, [0x55;8]);
            assert!(copy_bitmap_bgra_opaque(external).is_none());
            assert_eq!(SetBitmapBits(external, 8, out.as_ptr()), 0);
            assert_eq!(last_row.cast::<u32>().read_unaligned(), 0x12345678);
            destroy_external_surface_dc(dc, external);
            let owned = CreateBitmap(1, 2, 1, 32, out.as_ptr());
            assert_ne!(owned, 0);
            assert_eq!(GetBitmapBits(owned, 8, last_row), 0);
            assert_eq!(last_row.cast::<u32>().read_unaligned(), 0x12345678);
            assert_eq!(SetBitmapBits(owned, 8, last_row), 0);
            assert_eq!(GetBitmapBits(owned, 4, last_row), 4);
            assert_eq!(last_row.cast::<u32>().read_unaligned(), 0x55555555);
            assert_eq!(DeleteObject(owned), TRUE);
            assert_eq!(libc::munmap(base, page * 2), 0);
        }
    }

    #[test]
    fn wine12_bitmap_bits_can_alias_a_bottom_up_dib() {
        unsafe {
            let info = make_bmi_header(1, 2, 32);
            let mut data = std::ptr::null_mut();
            let bitmap = CreateDIBSection(0, info.as_ptr(), 0, &mut data, std::ptr::null_mut(), 0);
            assert_ne!(bitmap, 0);
            let words = data.cast::<[u32; 2]>();
            words.write_unaligned([0x0000ff00, 0x00112233]);
            assert_eq!(GetBitmapBits(bitmap, 8, data.cast()), 8);
            assert_eq!(words.read_unaligned(), [0x00112233, 0x0000ff00]);
            assert_eq!(SetBitmapBits(bitmap, 8, data.cast()), 8);
            assert_eq!(words.read_unaligned(), [0x0000ff00, 0x00112233]);
            assert_eq!(DeleteObject(bitmap), TRUE);
        }
    }

    #[test]
    fn external_surface_dc_retains_owner_until_inflight_draw_drops() {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        struct TrackedBacking {
            buf: Vec<u8>,
            dropped: Arc<std::sync::atomic::AtomicBool>,
        }
        impl Drop for TrackedBacking {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
            }
        }
        let owner = Arc::new(TrackedBacking {
            buf: vec![0u8; 16 * 16 * 4],
            dropped: Arc::clone(&dropped),
        });
        let ptr = owner.buf.as_ptr() as usize;
        let len = owner.buf.len();
        let (hdc, hbmp) = create_external_surface_dc(
            16,
            16,
            16 * 4,
            ptr,
            len,
            Arc::clone(&owner) as Arc<dyn std::any::Any + Send + Sync>,
        );

        // Simulate an in-flight renderer cloning `BitmapData` and dropping the global lock.
        let inflight_bm = {
            let m = objs().lock().unwrap();
            match m.get(&hbmp) {
                Some(Obj::Bitmap(bm)) => bm.clone(),
                other => panic!("expected external bitmap, got {other:?}"),
            }
        };

        // Simulate concurrent ReleaseDC + texture teardown dropping both the table entry and owner.
        destroy_external_surface_dc(hdc, hbmp);
        drop(owner);
        assert!(
            !dropped.load(Ordering::Acquire),
            "external backing allocation must stay alive while in-flight draw holds BitmapData"
        );

        // Pixel writes remain backed by live memory until the in-flight draw completes.
        unsafe {
            assert!(inflight_bm.set_rgba(3, 4, [0x11, 0x22, 0x33, 0xFF]));
            assert_eq!(inflight_bm.get_rgba(3, 4), Some([0x11, 0x22, 0x33, 0xFF]));
        }

        drop(inflight_bm);
        assert!(
            dropped.load(Ordering::Acquire),
            "external backing allocation must be released once the final in-flight draw drops"
        );
    }

    #[test]
    fn stretch_blt_honors_blackonwhite_whiteonblack_coloroncolor_and_halftone() {
        unsafe {
            let src_dc = CreateCompatibleDC(0);
            let dst_dc = CreateCompatibleDC(0);
            assert_ne!(src_dc, 0);
            assert_ne!(dst_dc, 0);

            // 1. 1bpp monochrome 2x1 [black, white] shrunk to 1x1:
            //    BLACKONWHITE -> black (AND), WHITEONBLACK -> white (OR).
            let mono_src = CreateBitmap(2, 1, 1, 1, std::ptr::null());
            let mono_dst = CreateBitmap(1, 1, 1, 1, std::ptr::null());
            let old_s = SelectObject(src_dc, mono_src);
            let old_d = SelectObject(dst_dc, mono_dst);
            SetPixel(src_dc, 0, 0, 0x0000_0000); // black
            SetPixel(src_dc, 1, 0, 0x00FF_FFFF); // white

            assert_eq!(SetStretchBltMode(dst_dc, WHITEONBLACK), BLACKONWHITE);
            assert_eq!(StretchBlt(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 0), 0x00FF_FFFF, "WHITEONBLACK must preserve white via OR");

            assert_eq!(SetStretchBltMode(dst_dc, BLACKONWHITE), WHITEONBLACK);
            assert_eq!(StretchBlt(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 0), 0x0000_0000, "BLACKONWHITE must preserve black via AND");

            // Reversed [white, black]: BLACKONWHITE still preserves black, while COLORONCOLOR picks pixel 0 (white).
            SetPixel(src_dc, 0, 0, 0x00FF_FFFF);
            SetPixel(src_dc, 1, 0, 0x0000_0000);
            assert_eq!(StretchBlt(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 0), 0x0000_0000, "BLACKONWHITE must AND reversed pair to black");

            assert_eq!(SetStretchBltMode(dst_dc, COLORONCOLOR), BLACKONWHITE);
            assert_eq!(StretchBlt(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 0), 0x00FF_FFFF, "COLORONCOLOR must drop eliminated pixel");

            SelectObject(src_dc, old_s);
            SelectObject(dst_dc, old_d);
            DeleteObject(mono_src);
            DeleteObject(mono_dst);

            // 2. 32bpp color shrink & enlarge with HALFTONE vs COLORONCOLOR.
            let bmi2 = make_bmi_header(2, -1, 32);
            let bmi4 = make_bmi_header(4, -1, 32);
            let mut sb: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut db: *mut std::ffi::c_void = std::ptr::null_mut();
            let color_src = CreateDIBSection(src_dc, bmi2.as_ptr(), 0, &mut sb, std::ptr::null_mut(), 0);
            let color_dst = CreateDIBSection(dst_dc, bmi4.as_ptr(), 0, &mut db, std::ptr::null_mut(), 0);
            let old_s2 = SelectObject(src_dc, color_src);
            let old_d2 = SelectObject(dst_dc, color_dst);

            SetPixel(src_dc, 0, 0, 0x0000_0000); // black
            SetPixel(src_dc, 1, 0, 0x00FF_FFFF); // white

            assert_eq!(SetStretchBltMode(dst_dc, HALFTONE), COLORONCOLOR);
            assert_eq!(StretchBlt(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            let avg = GetPixel(dst_dc, 0, 0);
            assert_eq!(avg, 0x0080_8080, "HALFTONE shrink of black+white must average to mid-gray");

            // HALFTONE 2x1 -> 4x1 upscale produces an interior blended pixel rather than hard nearest-neighbor.
            assert_eq!(StretchBlt(dst_dc, 0, 0, 4, 1, src_dc, 0, 0, 2, 1, SRCCOPY), TRUE);
            let p0 = GetPixel(dst_dc, 0, 0) & 0xFF;
            let p1 = GetPixel(dst_dc, 1, 0) & 0xFF;
            let p2 = GetPixel(dst_dc, 2, 0) & 0xFF;
            let p3 = GetPixel(dst_dc, 3, 0) & 0xFF;
            assert!(p0 < p1 && p1 < p2 && p2 < p3, "HALFTONE upscale must interpolate smoothly: {p0}, {p1}, {p2}, {p3}");

            SelectObject(src_dc, old_s2);
            SelectObject(dst_dc, old_d2);
            DeleteObject(color_src);
            DeleteObject(color_dst);
            DeleteDC(src_dc);
            DeleteDC(dst_dc);
        }
    }

    #[test]
    fn create_hatch_brush_and_set_bitmap_bits() {
        unsafe {
            assert!(crate::lookup("gdi32.dll", "CreateHatchBrush").is_some());
            assert!(crate::lookup("gdi32.dll", "SetBitmapBits").is_some());

            // Invalid hatch style returns NULL.
            assert_eq!(CreateHatchBrush(-1, 0x00FF_0000), 0);
            assert_eq!(CreateHatchBrush(6, 0x00FF_0000), 0);

            // Valid hatch brush reports LOGBRUSH { BS_HATCHED, color, hatch } via GetObjectW
            // and renders its hatch lines in PatBlt.
            let blue = 0x00FF_0000;
            let hb = CreateHatchBrush(HS_HORIZONTAL as i32, blue);
            assert_ne!(hb, 0);
            let mut lb = [0u8; 16];
            assert_eq!(GetObjectW(hb, 16, lb.as_mut_ptr()), 16);
            assert_eq!(u32::from_le_bytes(lb[0..4].try_into().unwrap()), BS_HATCHED);
            assert_eq!(u32::from_le_bytes(lb[4..8].try_into().unwrap()), blue);
            assert_eq!(usize::from_le_bytes(lb[8..16].try_into().unwrap()), HS_HORIZONTAL);

            let dc = CreateCompatibleDC(0);
            let bmi = make_bmi_header(8, 8, 32); // bottom-up 8x8 32bpp DIB
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old_bm = SelectObject(dc, hbm);
            let old_br = SelectObject(dc, hb);
            // Default OPAQUE mode paints non-hatch pixels with DC bk_color (SetBkColor).
            let bg_red = 0x0000_00FF;
            SetBkColor(dc, bg_red);
            assert_eq!(PatBlt(dc, 0, 0, 8, 8, BLACKNESS), TRUE);
            assert_eq!(PatBlt(dc, 0, 0, 8, 8, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 4), blue, "HS_HORIZONTAL line at y=4 must be painted");
            assert_eq!(GetPixel(dc, 0, 0), bg_red, "OPAQUE mode must paint hatch background with bk_color");

            // TRANSPARENT mode preserves existing destination pixels between hatch lines.
            let prev_mode = SetBkMode(dc, 1 /* TRANSPARENT */);
            assert_eq!(prev_mode, 2 /* OPAQUE */);
            assert_eq!(PatBlt(dc, 0, 0, 8, 8, BLACKNESS), TRUE);
            assert_eq!(PatBlt(dc, 0, 0, 8, 8, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 4), blue, "HS_HORIZONTAL line at y=4 must be painted");
            assert_eq!(GetPixel(dc, 0, 0), 0x0000_0000, "TRANSPARENT mode preserves destination pixels");

            // SetBitmapBits writes top-down rows into bottom-up DIB cleanly.
            let mut raw_rows = vec![0u8; 8 * 8 * 4];
            // Top row (y=0), x=0 -> pure red (BGRA = [0, 0, 255, 255]).
            raw_rows[0] = 0;
            raw_rows[1] = 0;
            raw_rows[2] = 0xFF;
            raw_rows[3] = 0xFF;
            // Bottom row (y=7), x=1 -> pure green (BGRA = [0, 255, 0, 255]).
            let idx = (7 * 8 + 1) * 4;
            raw_rows[idx] = 0;
            raw_rows[idx + 1] = 0xFF;
            raw_rows[idx + 2] = 0;
            raw_rows[idx + 3] = 0xFF;
            assert_eq!(SetBitmapBits(hbm, raw_rows.len() as u32, raw_rows.as_ptr()), raw_rows.len() as i32);
            assert_eq!(GetPixel(dc, 0, 0), 0x0000_00FF);
            assert_eq!(GetPixel(dc, 1, 7), 0x0000_FF00);
            assert_eq!(SetBitmapBits(0, 16, raw_rows.as_ptr()), 0);
            assert_eq!(SetBitmapBits(hbm, 16, std::ptr::null()), 0);

            SelectObject(dc, old_br);
            SelectObject(dc, old_bm);
            DeleteObject(hb);
            DeleteObject(hbm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn gdi_object_validation_bitmap_selection_and_dib_rules() {
        unsafe {
            // SelectObject(invalid DC) sets ERROR_INVALID_HANDLE; SelectObject(valid DC, NULL) preserves last error.
            crate::teb::set_last_error(0);
            assert_eq!(SelectObject(0, GetStockObject(BLACK_PEN as i32)), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

            let dc1 = CreateCompatibleDC(0);
            let dc2 = CreateCompatibleDC(0);
            let win_dc = window_dc(0x77770);
            crate::teb::set_last_error(0);
            assert_eq!(SelectObject(dc1, 0), 0);
            assert_eq!(crate::teb::last_error(), 0);

            // GetObjectType sets ERROR_INVALID_HANDLE for NULL and invalid handles.
            crate::teb::set_last_error(0);
            assert_eq!(GetObjectType(0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            crate::teb::set_last_error(0);
            assert_eq!(GetObjectType(0xBAD0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

            // CreateDIBSection: invalid params zero *ppv_bits and fail.
            let mut bits: *mut std::ffi::c_void = 0xDEAD_BEEFusize as *mut std::ffi::c_void;
            assert_eq!(CreateDIBSection(dc1, std::ptr::null(), 0, &mut bits, std::ptr::null_mut(), 0), 0);
            assert!(bits.is_null());

            let neg_w = make_bmi_header(-4, 4, 32);
            assert_eq!(CreateDIBSection(dc1, neg_w.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0), 0);

            let mut rle = make_bmi_header(4, 4, 8);
            rle[16..20].copy_from_slice(&1u32.to_le_bytes()); // BI_RLE8
            assert_eq!(CreateDIBSection(dc1, rle.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0), 0);

            let bad_bpp = make_bmi_header(4, 4, 7);
            assert_eq!(CreateDIBSection(dc1, bad_bpp.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0), 0);

            // BITMAPCOREHEADER (bcSize == 12) is accepted.
            let mut core_hdr = [0u8; 12];
            core_hdr[0..4].copy_from_slice(&12u32.to_le_bytes());
            core_hdr[4..6].copy_from_slice(&4u16.to_le_bytes());
            core_hdr[6..8].copy_from_slice(&6u16.to_le_bytes());
            core_hdr[8..10].copy_from_slice(&1u16.to_le_bytes());
            core_hdr[10..12].copy_from_slice(&24u16.to_le_bytes());
            let core_bm = CreateDIBSection(dc1, core_hdr.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            assert_ne!(core_bm, 0);
            assert!(!bits.is_null());
            assert_eq!(DeleteObject(core_bm), TRUE);

            // Top-down DIB reports positive dsBmih.biHeight in DIBSECTION.
            let top_down = make_bmi_header(4, -6, 32);
            let hbm = CreateDIBSection(dc1, top_down.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            assert_ne!(hbm, 0);
            let mut ds_buf = [0u8; 104];
            assert_eq!(GetObjectW(hbm, 104, ds_buf.as_mut_ptr()), 104);
            assert_eq!(i32::from_le_bytes(ds_buf[0x28..0x2C].try_into().unwrap()), 6);

            // Bitmap cannot be selected into a window DC or two memory DCs simultaneously.
            assert_eq!(SelectObject(win_dc, hbm), 0, "window DC must reject HBITMAP selection");
            let old1 = SelectObject(dc1, hbm);
            assert_eq!(old1, stock_handle(DEFAULT_STOCK_BITMAP));
            assert_eq!(SelectObject(dc1, hbm), hbm, "re-selecting same bitmap into same DC succeeds");
            assert_eq!(SelectObject(dc2, hbm), 0, "bitmap already selected in dc1 must fail in dc2");
            assert_eq!(SelectObject(dc1, old1), hbm);
            let old2 = SelectObject(dc2, hbm);
            assert_eq!(old2, stock_handle(DEFAULT_STOCK_BITMAP));
            assert_eq!(SelectObject(dc2, old2), hbm);

            // GetDIBits / SetDIBits reject negative biWidth.
            let mut px = [0u8; 64];
            let mut bad_w = make_bmi_header(-4, 4, 32);
            assert_eq!(SetDIBits(dc1, hbm, 0, 4, px.as_ptr(), bad_w.as_ptr(), 0), 0);
            assert_eq!(GetDIBits(dc1, hbm, 0, 4, px.as_mut_ptr(), bad_w.as_mut_ptr(), 0), 0);
            assert_eq!(GetDIBits(dc1, hbm, 0, 4, std::ptr::null_mut(), bad_w.as_mut_ptr(), 0), 0);

            assert_eq!(DeleteObject(hbm), TRUE);
            objs().lock().unwrap().remove(&win_dc);
            DeleteDC(dc1);
            DeleteDC(dc2);
        }
    }

    #[test]
    fn gdi32_regions_boolean_combine_hit_test_and_dc_clipping() {
        unsafe {
            // CreateRectRgn normalizes inverted coordinates & empty rects produce NULLREGION.
            let r1 = CreateRectRgn(10, 10, 0, 0); // normalized to (0,0)-(10,10)
            let r2 = CreateRectRgn(5, 0, 15, 10);
            let dst = CreateRectRgn(0, 0, 0, 0);
            let mut rc = GdiRect::default();
            assert_eq!(GetRgnBox(dst, &mut rc), NULLREGION);
            assert_eq!(rc, GdiRect::default());
            assert_eq!(GetRgnBox(r1, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 0, top: 0, right: 10, bottom: 10 });

            // RGN_OR of (0,0,10,10) | (5,0,15,10) coalesces to single SIMPLEREGION (0,0,15,10).
            assert_eq!(CombineRgn(dst, r1, r2, RGN_OR), SIMPLEREGION);
            assert_eq!(GetRgnBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 0, top: 0, right: 15, bottom: 10 });

            // RGN_AND -> (5,0,10,10)
            assert_eq!(CombineRgn(dst, r1, r2, RGN_AND), SIMPLEREGION);
            assert_eq!(GetRgnBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 5, top: 0, right: 10, bottom: 10 });
            assert_eq!(PtInRegion(dst, 5, 5), TRUE);
            assert_eq!(PtInRegion(dst, 10, 5), FALSE); // right edge exclusive

            // RGN_XOR -> two disjoint rects (0,0,5,10) and (10,0,15,10) -> COMPLEXREGION!
            assert_eq!(CombineRgn(dst, r1, r2, RGN_XOR), COMPLEXREGION);
            assert_eq!(PtInRegion(dst, 2, 5), TRUE);
            assert_eq!(PtInRegion(dst, 7, 5), FALSE);
            assert_eq!(PtInRegion(dst, 12, 5), TRUE);
            assert_eq!(RectInRegion(dst, &GdiRect { left: 6, top: 2, right: 9, bottom: 8 }), FALSE);
            assert_eq!(RectInRegion(dst, &GdiRect { left: 4, top: 2, right: 6, bottom: 8 }), TRUE);

            // GetRegionData serializes RGNDATAHEADER + 2 RECTs (32 + 32 = 64 bytes).
            let sz = GetRegionData(dst, 0, std::ptr::null_mut());
            assert_eq!(sz, 64);
            let mut buf = vec![0u8; 64];
            assert_eq!(GetRegionData(dst, 64, buf.as_mut_ptr()), 64);
            assert_eq!(u32::from_le_bytes(buf[8..12].try_into().unwrap()), 2);

            // RGN_DIFF with self == NULLREGION; OffsetRgn + EqualRgn roundtrip.
            let diff = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(CombineRgn(diff, r1, r2, RGN_DIFF), SIMPLEREGION);
            assert_eq!(GetRgnBox(diff, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 0, top: 0, right: 5, bottom: 10 });
            assert_eq!(OffsetRgn(diff, 10, 20), SIMPLEREGION);
            let expected = CreateRectRgnIndirect(&GdiRect { left: 10, top: 20, right: 15, bottom: 30 });
            assert_eq!(EqualRgn(diff, expected), TRUE);

            // Elliptic & RoundRect regions contain center and exclude outer corners.
            let el = CreateEllipticRgn(0, 0, 21, 21);
            assert_eq!(PtInRegion(el, 10, 10), TRUE);
            assert_eq!(PtInRegion(el, 0, 0), FALSE);
            let rr = CreateRoundRectRgn(0, 0, 21, 21, 10, 10);
            assert_eq!(PtInRegion(rr, 10, 10), TRUE);
            assert_eq!(PtInRegion(rr, 0, 0), FALSE);

            // DC clipping integration: SelectClipRgn, GetClipRgn, IntersectClipRect, ExcludeClipRect, GetClipBox.
            let dc = CreateCompatibleDC(0);
            let got = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(GetClipRgn(dc, got), 0); // no clip region initially
            assert_eq!(SelectClipRgn(dc, r1), SIMPLEREGION);
            assert_eq!(GetClipRgn(dc, got), 1);
            assert_eq!(EqualRgn(got, r1), TRUE);
            assert_eq!(IntersectClipRect(dc, 2, 3, 20, 20), SIMPLEREGION);
            assert_eq!(GetClipBox(dc, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 2, top: 3, right: 10, bottom: 10 });
            // Excluding an interior notch creates COMPLEXREGION.
            assert_eq!(ExcludeClipRect(dc, 4, 4, 8, 8), COMPLEXREGION);
            // Reset clip region with SelectClipRgn(dc, 0).
            assert_eq!(SelectClipRgn(dc, 0), SIMPLEREGION);
            assert_eq!(GetClipRgn(dc, got), 0);

            DeleteObject(got);
            DeleteObject(rr);
            DeleteObject(el);
            DeleteObject(expected);
            DeleteObject(diff);
            DeleteObject(dst);
            DeleteObject(r2);
            DeleteObject(r1);
            DeleteDC(dc);
        }
    }

    #[test]
    fn gdi32_world_viewport_transforms_lptodp_and_text_metrics() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(GetGraphicsMode(dc), GM_COMPATIBLE);
            assert_eq!(GetMapMode(dc), MM_TEXT);

            // SetWorldTransform fails in GM_COMPATIBLE, succeeds in GM_ADVANCED; singular matrix rejected.
            let scale2 = XFORM { eM11: 2.0, eM12: 0.0, eM21: 0.0, eM22: 3.0, eDx: 10.0, eDy: -5.0 };
            assert_eq!(SetWorldTransform(dc, &scale2), FALSE);
            assert_eq!(SetGraphicsMode(dc, GM_ADVANCED), GM_COMPATIBLE);
            assert_eq!(SetWorldTransform(dc, &scale2), TRUE);
            // Cannot switch back to GM_COMPATIBLE while world transform is non-identity.
            assert_eq!(SetGraphicsMode(dc, GM_COMPATIBLE), 0);

            let singular = XFORM { eM11: 1.0, eM12: 1.0, eM21: 1.0, eM22: 1.0, eDx: 0.0, eDy: 0.0 };
            assert_eq!(SetWorldTransform(dc, &singular), FALSE);

            // CombineTransform + ModifyWorldTransform (right-multiply translation by (5, 7)).
            let trans = XFORM { eM11: 1.0, eM12: 0.0, eM21: 0.0, eM22: 1.0, eDx: 5.0, eDy: 7.0 };
            let mut combined = XFORM::identity();
            assert_eq!(CombineTransform(&mut combined, &scale2, &trans), TRUE);
            assert_eq!(ModifyWorldTransform(dc, &trans, MWT_RIGHTMULTIPLY), TRUE);
            let mut got_xf = XFORM::identity();
            assert_eq!(GetWorldTransform(dc, &mut got_xf), TRUE);
            assert_eq!(got_xf, combined);

            // Window/viewport origin & anisotropic scale + LPtoDP / DPtoLP roundtrip.
            assert_eq!(SetMapMode(dc, MM_ANISOTROPIC), MM_TEXT);
            assert_eq!(SetWindowOrgEx(dc, 2, 4, std::ptr::null_mut()), TRUE);
            assert_eq!(SetViewportOrgEx(dc, 100, 50, std::ptr::null_mut()), TRUE);
            assert_eq!(SetWindowExtEx(dc, 1, 1, std::ptr::null_mut()), TRUE);
            assert_eq!(SetViewportExtEx(dc, 2, 2, std::ptr::null_mut()), TRUE);

            // For point (3, 4):
            // world_xform = (2*3 + 15, 3*4 + 2) = (21, 14)
            // wnd->vp: (2*(21 - 2) + 100, 2*(14 - 4) + 50) = (138, 70)
            let mut pts = [POINT { x: 3, y: 4 }];
            assert_eq!(LPtoDP(dc, pts.as_mut_ptr(), 1), TRUE);
            assert_eq!(pts[0], POINT { x: 138, y: 70 });
            assert_eq!(DPtoLP(dc, pts.as_mut_ptr(), 1), TRUE);
            assert_eq!(pts[0], POINT { x: 3, y: 4 });

            // Reset to identity allows returning to GM_COMPATIBLE.
            assert_eq!(ModifyWorldTransform(dc, std::ptr::null(), MWT_IDENTITY), TRUE);
            assert_eq!(SetGraphicsMode(dc, GM_COMPATIBLE), GM_ADVANCED);

            // GetTextMetricsA / GetTextMetricsW reflect selected font metrics.
            let font = CreateFontW(
                -24, 0, 0, 0, 700, 1, 1, 0, 0, 0, 0, 0, FIXED_PITCH as usize,
                "Consolas\0".encode_utf16().collect::<Vec<u16>>().as_ptr(),
            );
            let old_f = SelectObject(dc, font);
            let mut tmw = TEXTMETRICW::default();
            let mut tma = TEXTMETRICA::default();
            assert_eq!(GetTextMetricsW(dc, &mut tmw), TRUE);
            assert_eq!(GetTextMetricsA(dc, &mut tma), TRUE);
            assert_eq!(tmw.tmHeight, 24);
            assert_eq!(tmw.tmAscent + tmw.tmDescent, 24);
            assert_eq!(tmw.tmWeight, 700);
            assert_eq!(tmw.tmItalic, 1);
            assert_eq!(tmw.tmUnderlined, 1);
            assert_eq!(tmw.tmPitchAndFamily & 0x01, 0, "fixed pitch must clear TMPF_FIXED_PITCH bit");
            assert_eq!(tma.tmHeight, tmw.tmHeight);
            assert_eq!(tma.tmAveCharWidth, tmw.tmAveCharWidth);

            SelectObject(dc, old_f);
            DeleteObject(font);
            DeleteDC(dc);
        }
    }
}
