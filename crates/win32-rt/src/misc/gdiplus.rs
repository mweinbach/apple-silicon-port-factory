//! `gdiplus.dll`: Windows GDI+ flat C API backed by `gdi32` bitmaps and Apple
//! CoreGraphics + ImageIO codecs (macOS and iOS).
//!
//! Implements lifecycle (`GdiplusStartup` / `GdiplusShutdown` / notification hooks),
//! bitmap creation from `HBITMAP` and caller-owned or GDI+-owned `scan0` buffers
//! (including negative bottom-up strides and live external pixel views), codec
//! enumeration (`GdipGetImageEncoders*` / `GdipGetImageDecoders*` with standard
//! Windows CLSIDs and self-contained flat `ImageCodecInfo` packing), and real
//! PNG / JPEG (with `EncoderQuality`) / BMP / GIF / TIFF file save and load via
//! Apple ImageIO. Stream and multi-frame encoders use the same codec path.
//! Bitmap rendering supports pens, patterned brushes, transforms, clipping,
//! CoreText text layout, and image effects. Vector image loading and EMF+
//! recording operate on owned records separately from bitmap storage.
//!
//! GDI+ path, cap and pen operations follow Wine 12.0-rc2's gdiplus.spec,
//! dlls/gdiplus/{graphicspath,customlinecap,pen,graphics}.c. Adapted portions
//! copyright (C) 2007 Google (Evan Stade) and the Wine authors, LGPL-2.1-or-later.
//! Encoder parameter discovery describes the native ImageIO backend.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::misc::gdi32::guest_buffer;
use crate::types::{BOOL, LPCWSTR};

// The build script scans this file for re-exported integer and
// pointer entry points from leaf modules. Mixed Win64 register/stack calls
// use explicit shims in EXTRA_EXPORTS below.
mod pixels;
mod decoders;
mod hbitmap;
mod sampling;
mod indexed;
use indexed::{decode_image_pixel, encode_image_pixel};
mod blend;
use blend::{blend_colors, Blend};
mod brush;
use brush::{insert_brush, snapshot_brush, GpBrushObj};
mod geometry;
pub use geometry::{
    GdipAddPathBeziers, GdipAddPathBeziersI, GdipAddPathClosedCurve, GdipAddPathClosedCurveI,
    GdipAddPathCurve, GdipAddPathCurveI, GdipAddPathEllipseI, GdipAddPathLine2, GdipAddPathLine2I,
    GdipAddPathLineI, GdipAddPathPath, GdipAddPathPolygon, GdipAddPathPolygonI, GdipAddPathRectangleI,
    GdipAddPathRectangles, GdipAddPathRectanglesI, GdipClearPathMarkers, GdipCloneBrush,
    GdipCloneCustomLineCap, GdipClonePath, GdipClonePen, GdipClosePathFigure, GdipClosePathFigures,
    GdipCreatePath, GdipCreatePath2, GdipCreatePath2I, GdipCreatePathIter, GdipDeleteCustomLineCap,
    GdipDeletePath, GdipDeletePathIter, GdipDrawBeziers, GdipDrawBeziersI, GdipDrawClosedCurve,
    GdipDrawClosedCurveI, GdipDrawCurve, GdipDrawCurveI, GdipDrawEllipseI, GdipDrawLines,
    GdipDrawLinesI, GdipDrawPath, GdipDrawPolygon, GdipDrawPolygonI, GdipDrawRectangleI,
    GdipDrawRectangles, GdipDrawRectanglesI, GdipFillClosedCurve, GdipFillClosedCurveI,
    GdipFillEllipseI, GdipFillPath, GdipFillPolygon, GdipFillPolygon2, GdipFillPolygon2I,
    GdipFillPolygonI, GdipFillRectangles, GdipFillRectanglesI, GdipGetAdjustableArrowCapFillState,
    GdipGetAdjustableArrowCapHeight, GdipGetAdjustableArrowCapMiddleInset,
    GdipGetAdjustableArrowCapWidth, GdipGetBrushType, GdipGetCustomLineCapBaseCap,
    GdipGetCustomLineCapBaseInset, GdipGetCustomLineCapStrokeCaps, GdipGetCustomLineCapStrokeJoin,
    GdipGetCustomLineCapType, GdipGetCustomLineCapWidthScale, GdipGetPathData, GdipGetPathFillMode,
    GdipGetPathLastPoint, GdipGetPathPoints, GdipGetPathPointsI, GdipGetPathTypes,
    GdipGetPathWorldBounds, GdipGetPathWorldBoundsI, GdipGetPenBrushFill, GdipGetPenCompoundArray,
    GdipGetPenCompoundCount, GdipGetPenCustomEndCap, GdipGetPenCustomStartCap, GdipGetPenDashArray,
    GdipGetPenDashCap197819, GdipGetPenDashCount, GdipGetPenDashOffset, GdipGetPenDashStyle,
    GdipGetPenEndCap, GdipGetPenFillType, GdipGetPenLineJoin, GdipGetPenMiterLimit, GdipGetPenMode,
    GdipGetPenStartCap, GdipGetPenTransform, GdipGetPenUnit, GdipGetPointCount,
    GdipIsOutlineVisiblePathPointI, GdipIsVisiblePathPointI, GdipMultiplyPenTransform,
    GdipPathIterCopyData, GdipPathIterEnumerate, GdipPathIterGetCount, GdipPathIterGetSubpathCount,
    GdipPathIterHasCurve, GdipPathIterIsValid, GdipPathIterNextMarker, GdipPathIterNextMarkerPath,
    GdipPathIterNextPathType, GdipPathIterNextSubpath, GdipPathIterNextSubpathPath,
    GdipPathIterRewind, GdipResetPath, GdipResetPenTransform, GdipReversePath,
    GdipSetAdjustableArrowCapFillState, GdipSetCustomLineCapBaseCap, GdipSetCustomLineCapStrokeCaps,
    GdipSetCustomLineCapStrokeJoin, GdipSetPathFillMode, GdipSetPathMarker, GdipSetPenBrushFill,
    GdipSetPenCompoundArray, GdipSetPenCustomEndCap, GdipSetPenCustomStartCap, GdipSetPenDashArray,
    GdipSetPenDashCap197819, GdipSetPenDashStyle, GdipSetPenEndCap, GdipSetPenLineCap197819,
    GdipSetPenLineJoin, GdipSetPenMode, GdipSetPenStartCap, GdipSetPenTransform, GdipSetPenUnit,
    GdipStartPathFigure, GdipTransformPath,
};
use geometry::{
    gdip_add_path_arc, gdip_add_path_arc_i, gdip_add_path_bezier, gdip_add_path_bezier_i,
    gdip_add_path_closed_curve2, gdip_add_path_closed_curve2_i, gdip_add_path_curve2,
    gdip_add_path_curve2_i, gdip_add_path_curve3, gdip_add_path_curve3_i, gdip_add_path_ellipse,
    gdip_add_path_line, gdip_add_path_pie, gdip_add_path_pie_i, gdip_add_path_rectangle,
    gdip_create_adjustable_arrow_cap, gdip_create_custom_line_cap, gdip_create_pen2, gdip_draw_arc,
    gdip_draw_arc_i, gdip_draw_bezier, gdip_draw_bezier_i, gdip_draw_closed_curve2,
    gdip_draw_closed_curve2_i, gdip_draw_curve2, gdip_draw_curve2_i, gdip_draw_curve3,
    gdip_draw_curve3_i, gdip_draw_ellipse, gdip_draw_pie, gdip_draw_pie_i, gdip_draw_rectangle,
    gdip_fill_closed_curve2, gdip_fill_closed_curve2_i, gdip_fill_ellipse, gdip_fill_pie,
    gdip_fill_pie_i, gdip_flatten_path, gdip_is_outline_visible_path_point,
    gdip_is_visible_path_point, gdip_rotate_pen_transform, gdip_scale_pen_transform,
    gdip_set_adjustable_arrow_cap_height, gdip_set_adjustable_arrow_cap_middle_inset,
    gdip_set_adjustable_arrow_cap_width, gdip_set_custom_line_cap_base_inset,
    gdip_set_custom_line_cap_width_scale, gdip_set_pen_dash_offset, gdip_set_pen_miter_limit,
    gdip_translate_pen_transform, gdip_widen_path,
};
// @exports GdipAddPathBeziers GdipAddPathBeziersI GdipAddPathClosedCurve GdipAddPathClosedCurveI
// @exports GdipAddPathCurve GdipAddPathCurveI GdipAddPathEllipseI GdipAddPathLine2 GdipAddPathLine2I
// @exports GdipAddPathLineI GdipAddPathPath GdipAddPathPolygon GdipAddPathPolygonI
// @exports GdipAddPathRectangleI GdipAddPathRectangles GdipAddPathRectanglesI GdipClearPathMarkers
// @exports GdipCloneBrush GdipCloneCustomLineCap GdipClonePath GdipClonePen GdipClosePathFigure
// @exports GdipClosePathFigures GdipCreatePath GdipCreatePath2 GdipCreatePath2I GdipCreatePathIter
// @exports GdipDeleteCustomLineCap GdipDeletePath GdipDeletePathIter GdipDrawBeziers GdipDrawBeziersI
// @exports GdipDrawClosedCurve GdipDrawClosedCurveI GdipDrawCurve GdipDrawCurveI GdipDrawEllipseI
// @exports GdipDrawLines GdipDrawLinesI GdipDrawPath GdipDrawPolygon GdipDrawPolygonI
// @exports GdipDrawRectangleI GdipDrawRectangles GdipDrawRectanglesI GdipFillClosedCurve
// @exports GdipFillClosedCurveI GdipFillEllipseI GdipFillPath GdipFillPolygon GdipFillPolygon2
// @exports GdipFillPolygon2I GdipFillPolygonI GdipFillRectangles GdipFillRectanglesI
// @exports GdipGetAdjustableArrowCapFillState GdipGetAdjustableArrowCapHeight
// @exports GdipGetAdjustableArrowCapMiddleInset GdipGetAdjustableArrowCapWidth GdipGetBrushType
// @exports GdipGetCustomLineCapBaseCap GdipGetCustomLineCapBaseInset GdipGetCustomLineCapStrokeCaps
// @exports GdipGetCustomLineCapStrokeJoin GdipGetCustomLineCapType GdipGetCustomLineCapWidthScale
// @exports GdipGetPathData GdipGetPathFillMode GdipGetPathLastPoint GdipGetPathPoints
// @exports GdipGetPathPointsI GdipGetPathTypes GdipGetPathWorldBounds GdipGetPathWorldBoundsI
// @exports GdipGetPenBrushFill GdipGetPenCompoundArray GdipGetPenCompoundCount GdipGetPenCustomEndCap
// @exports GdipGetPenCustomStartCap GdipGetPenDashArray GdipGetPenDashCap197819 GdipGetPenDashCount
// @exports GdipGetPenDashOffset GdipGetPenDashStyle GdipGetPenEndCap GdipGetPenFillType
// @exports GdipGetPenLineJoin GdipGetPenMiterLimit GdipGetPenMode GdipGetPenStartCap
// @exports GdipGetPenTransform GdipGetPenUnit GdipGetPointCount GdipIsOutlineVisiblePathPointI
// @exports GdipIsVisiblePathPointI GdipMultiplyPenTransform GdipPathIterCopyData
// @exports GdipPathIterEnumerate GdipPathIterGetCount GdipPathIterGetSubpathCount
// @exports GdipPathIterHasCurve GdipPathIterIsValid GdipPathIterNextMarker GdipPathIterNextMarkerPath
// @exports GdipPathIterNextPathType GdipPathIterNextSubpath GdipPathIterNextSubpathPath
// @exports GdipPathIterRewind GdipResetPath GdipResetPenTransform GdipReversePath
// @exports GdipSetAdjustableArrowCapFillState GdipSetCustomLineCapBaseCap
// @exports GdipSetCustomLineCapStrokeCaps GdipSetCustomLineCapStrokeJoin GdipSetPathFillMode
// @exports GdipSetPathMarker GdipSetPenBrushFill GdipSetPenCompoundArray GdipSetPenCustomEndCap
// @exports GdipSetPenCustomStartCap GdipSetPenDashArray GdipSetPenDashCap197819 GdipSetPenDashStyle
// @exports GdipSetPenEndCap GdipSetPenLineCap197819 GdipSetPenLineJoin GdipSetPenMode
// @exports GdipSetPenStartCap GdipSetPenTransform GdipSetPenUnit GdipStartPathFigure
// @exports GdipTransformPath

mod state;
pub use state::{
    GdipBeginContainer, GdipBeginContainer2, GdipBeginContainerI, GdipCreateBitmapFromGraphics,
    GdipCreateFromHDC2, GdipEndContainer, GdipFlush, GdipGetCompositingMode,
    GdipGetCompositingQuality, GdipGetPageScale, GdipGetPageUnit, GdipGetPixelOffsetMode,
    GdipGetRenderingOrigin, GdipGetTextContrast, GdipGetTextRenderingHint, GdipMultiplyWorldTransform,
    GdipRestoreGraphics, GdipSaveGraphics, GdipSetCompositingMode, GdipSetCompositingQuality,
    GdipSetPageUnit, GdipSetPixelOffsetMode, GdipSetRenderingOrigin, GdipSetTextContrast,
    GdipSetTextRenderingHint, GdipTransformPoints, GdipTransformPointsI,
};
use state::{
    gdip_set_page_scale,
};
// @exports GdipBeginContainer GdipBeginContainer2 GdipBeginContainerI GdipCreateBitmapFromGraphics
// @exports GdipCreateFromHDC2 GdipEndContainer GdipFlush GdipGetCompositingMode
// @exports GdipGetCompositingQuality GdipGetPageScale GdipGetPageUnit GdipGetPixelOffsetMode
// @exports GdipGetRenderingOrigin GdipGetTextContrast GdipGetTextRenderingHint
// @exports GdipMultiplyWorldTransform GdipRestoreGraphics GdipSaveGraphics GdipSetCompositingMode
// @exports GdipSetCompositingQuality GdipSetPageUnit GdipSetPixelOffsetMode GdipSetRenderingOrigin
// @exports GdipSetTextContrast GdipSetTextRenderingHint GdipTransformPoints GdipTransformPointsI

mod region;
pub use region::{
    GdipCloneRegion, GdipCombineRegionPath, GdipCombineRegionRect, GdipCombineRegionRectI,
    GdipCombineRegionRegion, GdipCreateRegion, GdipCreateRegionHrgn, GdipCreateRegionPath,
    GdipCreateRegionRect, GdipCreateRegionRectI, GdipCreateRegionRgnData, GdipDeleteRegion,
    GdipFillRegion, GdipGetClip, GdipGetClipBounds, GdipGetClipBoundsI, GdipGetRegionBounds,
    GdipGetRegionBoundsI, GdipGetRegionData, GdipGetRegionDataSize, GdipGetRegionHRgn,
    GdipGetRegionScans, GdipGetRegionScansCount, GdipGetRegionScansI, GdipGetVisibleClipBounds,
    GdipGetVisibleClipBoundsI, GdipIsClipEmpty, GdipIsEmptyRegion, GdipIsEqualRegion,
    GdipIsInfiniteRegion, GdipIsVisibleClipEmpty, GdipIsVisiblePointI, GdipIsVisibleRectI,
    GdipIsVisibleRegionPointI, GdipIsVisibleRegionRectI, GdipResetClip, GdipSetClipGraphics,
    GdipSetClipHrgn, GdipSetClipPath, GdipSetClipRectI, GdipSetClipRegion, GdipSetEmpty,
    GdipSetInfinite, GdipTransformRegion, GdipTranslateClipI, GdipTranslateRegionI,
};
use region::{
    gdip_is_visible_point, gdip_is_visible_rect, gdip_is_visible_region_point,
    gdip_is_visible_region_rect, gdip_set_clip_rect, gdip_translate_clip, gdip_translate_region,
};
// @exports GdipCloneRegion GdipCombineRegionPath GdipCombineRegionRect GdipCombineRegionRectI
// @exports GdipCombineRegionRegion GdipCreateRegion GdipCreateRegionHrgn GdipCreateRegionPath
// @exports GdipCreateRegionRect GdipCreateRegionRectI GdipCreateRegionRgnData GdipDeleteRegion
// @exports GdipFillRegion GdipGetClip GdipGetClipBounds GdipGetClipBoundsI GdipGetRegionBounds
// @exports GdipGetRegionBoundsI GdipGetRegionData GdipGetRegionDataSize GdipGetRegionHRgn
// @exports GdipGetRegionScans GdipGetRegionScansCount GdipGetRegionScansI GdipGetVisibleClipBounds
// @exports GdipGetVisibleClipBoundsI GdipIsClipEmpty GdipIsEmptyRegion GdipIsEqualRegion
// @exports GdipIsInfiniteRegion GdipIsVisibleClipEmpty GdipIsVisiblePointI GdipIsVisibleRectI
// @exports GdipIsVisibleRegionPointI GdipIsVisibleRegionRectI GdipResetClip GdipSetClipGraphics
// @exports GdipSetClipHrgn GdipSetClipPath GdipSetClipRectI GdipSetClipRegion GdipSetEmpty
// @exports GdipSetInfinite GdipTransformRegion GdipTranslateClipI GdipTranslateRegionI

mod attributes;
pub use attributes::{
    GdipCloneImageAttributes, GdipCreateImageAttributes, GdipDisposeImageAttributes,
    GdipGetImageAttributesAdjustedPalette, GdipResetImageAttributes,
    GdipSetImageAttributesColorKeys, GdipSetImageAttributesColorMatrix, GdipSetImageAttributesNoOp,
    GdipSetImageAttributesOutputChannel, GdipSetImageAttributesOutputChannelColorProfile,
    GdipSetImageAttributesRemapTable, GdipSetImageAttributesToIdentity,
    GdipSetImageAttributesWrapMode,
};
use attributes::{gdip_set_image_attributes_gamma, gdip_set_image_attributes_threshold};
// @exports GdipCloneImageAttributes GdipCreateImageAttributes GdipDisposeImageAttributes
// @exports GdipGetImageAttributesAdjustedPalette GdipResetImageAttributes
// @exports GdipSetImageAttributesColorKeys GdipSetImageAttributesColorMatrix
// @exports GdipSetImageAttributesNoOp GdipSetImageAttributesOutputChannel
// @exports GdipSetImageAttributesOutputChannelColorProfile GdipSetImageAttributesRemapTable
// @exports GdipSetImageAttributesToIdentity GdipSetImageAttributesWrapMode

mod image_ops;
pub use image_ops::{
    GdipDrawImagePointRectI, GdipDrawImagePoints, GdipDrawImagePointsI, GdipDrawImagePointsRectI,
};
use image_ops::{gdip_draw_image_point_rect, gdip_draw_image_points_rect};
// @exports GdipDrawImagePointRectI GdipDrawImagePoints GdipDrawImagePointsI
// @exports GdipDrawImagePointsRectI

mod basic;
pub use basic::{GdipAlloc, GdipFree, GdipGetNearestColor, GdipResetPageTransform, GdipTestControl};
// @exports GdipAlloc GdipFree GdipGetNearestColor GdipResetPageTransform GdipTestControl

mod device;
pub use device::{GdipCreateFromHWND, GdipCreateFromHWNDICM, GdipGetDC, GdipReleaseDC};
// @exports GdipCreateFromHWND GdipCreateFromHWNDICM GdipGetDC GdipReleaseDC

mod line;
pub use line::{
    GdipCreateHatchBrush, GdipCreateLineBrush, GdipCreateLineBrushFromRect,
    GdipCreateLineBrushFromRectI, GdipCreateLineBrushI, GdipGetHatchBackgroundColor,
    GdipGetHatchForegroundColor, GdipGetHatchStyle, GdipGetLineBlend, GdipGetLineBlendCount,
    GdipGetLineColors, GdipGetLineGammaCorrection, GdipGetLinePresetBlend,
    GdipGetLinePresetBlendCount, GdipGetLineRect, GdipGetLineRectI, GdipGetLineTransform,
    GdipGetLineWrapMode, GdipMultiplyLineTransform, GdipResetLineTransform, GdipSetLineBlend,
    GdipSetLineColors, GdipSetLineGammaCorrection, GdipSetLinePresetBlend, GdipSetLineTransform,
    GdipSetLineWrapMode,
};
use line::{
    gdip_create_line_brush_from_rect_with_angle, gdip_create_line_brush_from_rect_with_angle_i,
    gdip_rotate_line_transform, gdip_scale_line_transform, gdip_set_line_linear_blend,
    gdip_set_line_sigma_blend, gdip_translate_line_transform,
};
// @exports GdipCreateHatchBrush GdipCreateLineBrush GdipCreateLineBrushFromRect
// @exports GdipCreateLineBrushFromRectI GdipCreateLineBrushI GdipGetHatchBackgroundColor
// @exports GdipGetHatchForegroundColor GdipGetHatchStyle GdipGetLineBlend GdipGetLineBlendCount
// @exports GdipGetLineColors GdipGetLineGammaCorrection GdipGetLinePresetBlend
// @exports GdipGetLinePresetBlendCount GdipGetLineRect GdipGetLineRectI GdipGetLineTransform
// @exports GdipGetLineWrapMode GdipMultiplyLineTransform GdipResetLineTransform GdipSetLineBlend
// @exports GdipSetLineColors GdipSetLineGammaCorrection GdipSetLinePresetBlend GdipSetLineTransform
// @exports GdipSetLineWrapMode

mod gradient;
pub use gradient::{
    GdipCreatePathGradient, GdipCreatePathGradientFromPath, GdipCreatePathGradientI,
    GdipGetPathGradientBlend, GdipGetPathGradientBlendCount, GdipGetPathGradientCenterColor,
    GdipGetPathGradientCenterPoint, GdipGetPathGradientCenterPointI, GdipGetPathGradientFocusScales,
    GdipGetPathGradientGammaCorrection, GdipGetPathGradientPointCount,
    GdipGetPathGradientPresetBlend, GdipGetPathGradientPresetBlendCount, GdipGetPathGradientRect,
    GdipGetPathGradientRectI, GdipGetPathGradientSurroundColorCount,
    GdipGetPathGradientSurroundColorsWithCount, GdipGetPathGradientTransform,
    GdipGetPathGradientWrapMode, GdipMultiplyPathGradientTransform, GdipResetPathGradientTransform,
    GdipSetPathGradientBlend, GdipSetPathGradientCenterColor, GdipSetPathGradientCenterPoint,
    GdipSetPathGradientCenterPointI, GdipSetPathGradientGammaCorrection,
    GdipSetPathGradientPresetBlend, GdipSetPathGradientSurroundColorsWithCount,
    GdipSetPathGradientTransform, GdipSetPathGradientWrapMode,
};
use gradient::{
    gdip_rotate_path_gradient_transform, gdip_scale_path_gradient_transform,
    gdip_set_path_gradient_focus_scales, gdip_set_path_gradient_linear_blend,
    gdip_set_path_gradient_sigma_blend, gdip_translate_path_gradient_transform,
};
// @exports GdipCreatePathGradient GdipCreatePathGradientFromPath GdipCreatePathGradientI
// @exports GdipGetPathGradientBlend GdipGetPathGradientBlendCount GdipGetPathGradientCenterColor
// @exports GdipGetPathGradientCenterPoint GdipGetPathGradientCenterPointI
// @exports GdipGetPathGradientFocusScales GdipGetPathGradientGammaCorrection
// @exports GdipGetPathGradientPointCount GdipGetPathGradientPresetBlend
// @exports GdipGetPathGradientPresetBlendCount GdipGetPathGradientRect GdipGetPathGradientRectI
// @exports GdipGetPathGradientSurroundColorCount GdipGetPathGradientSurroundColorsWithCount
// @exports GdipGetPathGradientTransform GdipGetPathGradientWrapMode
// @exports GdipMultiplyPathGradientTransform GdipResetPathGradientTransform
// @exports GdipSetPathGradientBlend GdipSetPathGradientCenterColor GdipSetPathGradientCenterPoint
// @exports GdipSetPathGradientCenterPointI GdipSetPathGradientGammaCorrection
// @exports GdipSetPathGradientPresetBlend GdipSetPathGradientSurroundColorsWithCount
// @exports GdipSetPathGradientTransform GdipSetPathGradientWrapMode

mod texture;
pub use texture::{
    GdipCreateCachedBitmap, GdipCreateTexture, GdipCreateTexture2I, GdipCreateTextureIAI,
    GdipDeleteCachedBitmap, GdipDrawCachedBitmap, GdipGetImageThumbnail, GdipGetTextureImage,
    GdipGetTextureTransform, GdipGetTextureWrapMode, GdipMultiplyTextureTransform,
    GdipResetTextureTransform, GdipSetTextureTransform, GdipSetTextureWrapMode,
};
use texture::{
    gdip_create_texture2, gdip_create_texture_ia, gdip_rotate_texture_transform,
    gdip_scale_texture_transform, gdip_translate_texture_transform,
};
// @exports GdipCreateCachedBitmap GdipCreateTexture GdipCreateTexture2I GdipCreateTextureIAI
// @exports GdipDeleteCachedBitmap GdipDrawCachedBitmap GdipGetImageThumbnail GdipGetTextureImage
// @exports GdipGetTextureTransform GdipGetTextureWrapMode GdipMultiplyTextureTransform
// @exports GdipResetTextureTransform GdipSetTextureTransform GdipSetTextureWrapMode

mod warp;
use warp::gdip_warp_path;

mod outline;
use outline::gdip_winding_mode_outline;

mod fonts;
pub use fonts::{
    GdipCloneFont, GdipCloneFontFamily, GdipCreateFontFamilyFromName, GdipCreateFontFromDC,
    GdipCreateFontFromLogfontA, GdipCreateFontFromLogfontW, GdipDeleteFont, GdipDeleteFontFamily,
    GdipDeletePrivateFontCollection, GdipGetCellAscent, GdipGetCellDescent, GdipGetEmHeight,
    GdipGetFamily, GdipGetFamilyName, GdipGetFontCollectionFamilyCount,
    GdipGetFontCollectionFamilyList, GdipGetFontHeight, GdipGetFontSize, GdipGetFontStyle,
    GdipGetFontUnit, GdipGetGenericFontFamilyMonospace, GdipGetGenericFontFamilySansSerif,
    GdipGetGenericFontFamilySerif, GdipGetLineSpacing, GdipGetLogFontA, GdipGetLogFontW,
    GdipIsStyleAvailable, GdipNewInstalledFontCollection, GdipNewPrivateFontCollection,
    GdipPrivateAddFontFile, GdipPrivateAddMemoryFont,
};
use fonts::{gdip_create_font, gdip_get_font_height_given_dpi};
// @exports GdipCloneFont GdipCloneFontFamily GdipCreateFontFamilyFromName GdipCreateFontFromDC
// @exports GdipCreateFontFromLogfontA GdipCreateFontFromLogfontW GdipDeleteFont
// @exports GdipDeleteFontFamily GdipDeletePrivateFontCollection GdipGetCellAscent
// @exports GdipGetCellDescent GdipGetEmHeight GdipGetFamily GdipGetFamilyName
// @exports GdipGetFontCollectionFamilyCount GdipGetFontCollectionFamilyList GdipGetFontHeight
// @exports GdipGetFontSize GdipGetFontStyle GdipGetFontUnit GdipGetGenericFontFamilyMonospace
// @exports GdipGetGenericFontFamilySansSerif GdipGetGenericFontFamilySerif GdipGetLineSpacing
// @exports GdipGetLogFontA GdipGetLogFontW GdipIsStyleAvailable GdipNewInstalledFontCollection
// @exports GdipNewPrivateFontCollection GdipPrivateAddFontFile GdipPrivateAddMemoryFont

mod text;
pub use text::{
    GdipCloneStringFormat, GdipCreateStringFormat, GdipDeleteStringFormat, GdipDrawDriverString,
    GdipDrawString, GdipGetStringFormatAlign, GdipGetStringFormatDigitSubstitution,
    GdipGetStringFormatFlags, GdipGetStringFormatHotkeyPrefix, GdipGetStringFormatLineAlign,
    GdipGetStringFormatMeasurableCharacterRangeCount, GdipGetStringFormatTabStopCount,
    GdipGetStringFormatTabStops, GdipGetStringFormatTrimming, GdipMeasureCharacterRanges,
    GdipMeasureDriverString, GdipMeasureString, GdipSetStringFormatAlign,
    GdipSetStringFormatDigitSubstitution, GdipSetStringFormatFlags, GdipSetStringFormatHotkeyPrefix,
    GdipSetStringFormatLineAlign, GdipSetStringFormatMeasurableCharacterRanges,
    GdipSetStringFormatTrimming, GdipStringFormatGetGenericDefault,
    GdipStringFormatGetGenericTypographic,
};
use text::{gdip_add_path_string, gdip_add_path_string_i, gdip_set_string_format_tab_stops};
// @exports GdipCloneStringFormat GdipCreateStringFormat GdipDeleteStringFormat GdipDrawDriverString
// @exports GdipDrawString GdipGetStringFormatAlign GdipGetStringFormatDigitSubstitution
// @exports GdipGetStringFormatFlags GdipGetStringFormatHotkeyPrefix GdipGetStringFormatLineAlign
// @exports GdipGetStringFormatMeasurableCharacterRangeCount GdipGetStringFormatTabStopCount
// @exports GdipGetStringFormatTabStops GdipGetStringFormatTrimming GdipMeasureCharacterRanges
// @exports GdipMeasureDriverString GdipMeasureString GdipSetStringFormatAlign
// @exports GdipSetStringFormatDigitSubstitution GdipSetStringFormatFlags
// @exports GdipSetStringFormatHotkeyPrefix GdipSetStringFormatLineAlign
// @exports GdipSetStringFormatMeasurableCharacterRanges GdipSetStringFormatTrimming
// @exports GdipStringFormatGetGenericDefault GdipStringFormatGetGenericTypographic

mod frames;
pub use frames::{
    GdipImageForceValidation, GdipImageGetFrameCount, GdipImageGetFrameDimensionsCount,
    GdipImageGetFrameDimensionsList, GdipImageSelectActiveFrame,
};
// @exports GdipImageForceValidation GdipImageGetFrameCount GdipImageGetFrameDimensionsCount
// @exports GdipImageGetFrameDimensionsList GdipImageSelectActiveFrame

mod streams;
pub use streams::{
    GdipCreateBitmapFromFileICM, GdipCreateBitmapFromStream, GdipCreateBitmapFromStreamICM,
    GdipCreateStreamOnFile, GdipLoadImageFromFileICM, GdipLoadImageFromStream,
    GdipLoadImageFromStreamICM, GdipSaveImageToStream,
};
// @exports GdipCreateBitmapFromFileICM GdipCreateBitmapFromStream GdipCreateBitmapFromStreamICM
// @exports GdipCreateStreamOnFile GdipLoadImageFromFileICM GdipLoadImageFromStream
// @exports GdipLoadImageFromStreamICM GdipSaveImageToStream

mod save;
pub use save::{GdipSaveAdd, GdipSaveAddImage};
// @exports GdipSaveAdd GdipSaveAddImage

mod properties;
pub use properties::{
    GdipFindFirstImageItem, GdipFindNextImageItem, GdipGetAllPropertyItems, GdipGetImageItemData,
    GdipGetPropertyCount, GdipGetPropertyIdList, GdipGetPropertyItem, GdipGetPropertyItemSize,
    GdipGetPropertySize, GdipRemovePropertyItem, GdipSetPropertyItem,
};
// @exports GdipFindFirstImageItem GdipFindNextImageItem GdipGetAllPropertyItems
// @exports GdipGetImageItemData GdipGetPropertyCount GdipGetPropertyIdList GdipGetPropertyItem
// @exports GdipGetPropertyItemSize GdipGetPropertySize GdipRemovePropertyItem GdipSetPropertyItem

mod palette;
pub use palette::{
    GdipCreateHalftonePalette, GdipGetImagePalette, GdipGetImagePaletteSize, GdipInitializePalette,
    GdipSetImagePalette,
};
// @exports GdipCreateHalftonePalette GdipGetImagePalette GdipGetImagePaletteSize
// @exports GdipInitializePalette GdipSetImagePalette

mod dib;
pub use dib::{
    GdipCreateBitmapFromGdiDib, GdipCreateBitmapFromHICON, GdipCreateBitmapFromResource,
    GdipCreateHICONFromBitmap,
};
// @exports GdipCreateBitmapFromGdiDib GdipCreateBitmapFromHICON GdipCreateBitmapFromResource
// @exports GdipCreateHICONFromBitmap

mod directdraw;
pub use directdraw::GdipCreateBitmapFromDirectDrawSurface;
// @exports GdipCreateBitmapFromDirectDrawSurface

mod effects;
pub use effects::{
    GdipBitmapApplyEffect, GdipBitmapCreateApplyEffect, GdipBitmapGetHistogram,
    GdipBitmapGetHistogramSize, GdipCreateEffect, GdipDeleteEffect, GdipDrawImageFX,
    GdipGetEffectParameterSize, GdipGetEffectParameters, GdipSetEffectParameters,
};
// @exports GdipBitmapApplyEffect GdipBitmapCreateApplyEffect GdipBitmapGetHistogram
// @exports GdipBitmapGetHistogramSize GdipCreateEffect GdipDeleteEffect GdipDrawImageFX
// @exports GdipGetEffectParameterSize GdipGetEffectParameters GdipSetEffectParameters

mod convert;
use convert::gdip_bitmap_convert_format;

mod abort;
pub use abort::{GdipGraphicsSetAbort, GdipImageSetAbort};
// @exports GdipGraphicsSetAbort GdipImageSetAbort

mod metafile;
pub(crate) use metafile::{validated_wmf_len, win_metafile_to_emf};
// @exports GdipEmfToWmfBits
// @exports GdipCreateMetafileFromEmf GdipGetHemfFromMetafile GdipGetMetafileHeaderFromEmf
pub use metafile::{
    GdipEmfToWmfBits,
    GdipCreateMetafileFromEmf, GdipGetHemfFromMetafile, GdipGetMetafileHeaderFromEmf,
    GdipCreateMetafileFromFile, GdipCreateMetafileFromStream, GdipCreateMetafileFromWmf,
    GdipCreateMetafileFromWmfFile, GdipGetMetafileDownLevelRasterizationLimit,
    GdipGetMetafileHeaderFromFile, GdipGetMetafileHeaderFromMetafile,
    GdipGetMetafileHeaderFromStream, GdipGetMetafileHeaderFromWmf,
    GdipSetMetafileDownLevelRasterizationLimit,
};
// @exports GdipCreateMetafileFromFile GdipCreateMetafileFromStream GdipCreateMetafileFromWmf
// @exports GdipCreateMetafileFromWmfFile GdipGetMetafileDownLevelRasterizationLimit
// @exports GdipGetMetafileHeaderFromFile GdipGetMetafileHeaderFromMetafile
// @exports GdipGetMetafileHeaderFromStream GdipGetMetafileHeaderFromWmf
// @exports GdipSetMetafileDownLevelRasterizationLimit

mod recording;
pub use recording::{
    GdipComment, GdipRecordMetafile, GdipRecordMetafileFileName, GdipRecordMetafileFileNameI,
    GdipRecordMetafileI, GdipRecordMetafileStream, GdipRecordMetafileStreamI,
};
// @exports GdipComment GdipRecordMetafile GdipRecordMetafileFileName GdipRecordMetafileFileNameI
// @exports GdipRecordMetafileI GdipRecordMetafileStream GdipRecordMetafileStreamI

mod enumerate;
pub use enumerate::{
    GdipEnumerateMetafileDestPoint, GdipEnumerateMetafileDestPointI,
    GdipEnumerateMetafileDestPoints, GdipEnumerateMetafileDestPointsI,
    GdipEnumerateMetafileDestRect, GdipEnumerateMetafileDestRectI,
    GdipEnumerateMetafileSrcRectDestPoint, GdipEnumerateMetafileSrcRectDestPointI,
    GdipEnumerateMetafileSrcRectDestPoints, GdipEnumerateMetafileSrcRectDestPointsI,
    GdipEnumerateMetafileSrcRectDestRect, GdipEnumerateMetafileSrcRectDestRectI,
};
// @exports GdipEnumerateMetafileDestPoint GdipEnumerateMetafileDestPointI
// @exports GdipEnumerateMetafileDestPoints GdipEnumerateMetafileDestPointsI
// @exports GdipEnumerateMetafileDestRect GdipEnumerateMetafileDestRectI
// @exports GdipEnumerateMetafileSrcRectDestPoint GdipEnumerateMetafileSrcRectDestPointI
// @exports GdipEnumerateMetafileSrcRectDestPoints GdipEnumerateMetafileSrcRectDestPointsI
// @exports GdipEnumerateMetafileSrcRectDestRect GdipEnumerateMetafileSrcRectDestRectI

mod playback;
mod retail;
pub use retail::GdipPlayTSClientRecord;
// @exports GdipPlayTSClientRecord
pub use playback::GdipPlayMetafileRecord;
// @exports GdipPlayMetafileRecord

mod conversion;
pub use conversion::{
    GdipConvertToEmfPlus, GdipConvertToEmfPlusToFile, GdipConvertToEmfPlusToStream,
};
// @exports GdipConvertToEmfPlus GdipConvertToEmfPlusToFile GdipConvertToEmfPlusToStream

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "GdipAddPathArc",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_arc)),
    },
    crate::Export {
        name: "GdipAddPathArcI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_arc_i)),
    },
    crate::Export {
        name: "GdipAddPathBezier",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_bezier)),
    },
    crate::Export {
        name: "GdipAddPathBezierI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_bezier_i)),
    },
    crate::Export {
        name: "GdipAddPathClosedCurve2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_closed_curve2)),
    },
    crate::Export {
        name: "GdipAddPathClosedCurve2I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_closed_curve2_i)),
    },
    crate::Export {
        name: "GdipAddPathCurve2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_curve2)),
    },
    crate::Export {
        name: "GdipAddPathCurve2I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_curve2_i)),
    },
    crate::Export {
        name: "GdipAddPathCurve3",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_curve3)),
    },
    crate::Export {
        name: "GdipAddPathCurve3I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_curve3_i)),
    },
    crate::Export {
        name: "GdipAddPathEllipse",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_ellipse)),
    },
    crate::Export {
        name: "GdipAddPathLine",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_line)),
    },
    crate::Export {
        name: "GdipAddPathPie",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_pie)),
    },
    crate::Export {
        name: "GdipAddPathPieI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_pie_i)),
    },
    crate::Export {
        name: "GdipAddPathRectangle",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_rectangle)),
    },
    crate::Export {
        name: "GdipCreateAdjustableArrowCap",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_adjustable_arrow_cap)),
    },
    crate::Export {
        name: "GdipCreateCustomLineCap",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_custom_line_cap)),
    },
    crate::Export {
        name: "GdipCreatePen2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_pen2)),
    },
    crate::Export {
        name: "GdipDrawArc",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_arc)),
    },
    crate::Export {
        name: "GdipDrawArcI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_arc_i)),
    },
    crate::Export {
        name: "GdipDrawBezier",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_bezier)),
    },
    crate::Export {
        name: "GdipDrawBezierI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_bezier_i)),
    },
    crate::Export {
        name: "GdipDrawClosedCurve2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_closed_curve2)),
    },
    crate::Export {
        name: "GdipDrawClosedCurve2I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_closed_curve2_i)),
    },
    crate::Export {
        name: "GdipDrawCurve2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_curve2)),
    },
    crate::Export {
        name: "GdipDrawCurve2I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_curve2_i)),
    },
    crate::Export {
        name: "GdipDrawCurve3",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_curve3)),
    },
    crate::Export {
        name: "GdipDrawCurve3I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_curve3_i)),
    },
    crate::Export {
        name: "GdipDrawEllipse",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_ellipse)),
    },
    crate::Export {
        name: "GdipDrawPie",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_pie)),
    },
    crate::Export {
        name: "GdipDrawPieI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_pie_i)),
    },
    crate::Export {
        name: "GdipDrawRectangle",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_rectangle)),
    },
    crate::Export {
        name: "GdipFillClosedCurve2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_closed_curve2)),
    },
    crate::Export {
        name: "GdipFillClosedCurve2I",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_closed_curve2_i)),
    },
    crate::Export {
        name: "GdipFillEllipse",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_ellipse)),
    },
    crate::Export {
        name: "GdipFillPie",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_pie)),
    },
    crate::Export {
        name: "GdipFillPieI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_pie_i)),
    },
    crate::Export {
        name: "GdipFlattenPath",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_flatten_path)),
    },
    crate::Export {
        name: "GdipIsOutlineVisiblePathPoint",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_outline_visible_path_point)),
    },
    crate::Export {
        name: "GdipIsVisiblePathPoint",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_visible_path_point)),
    },
    crate::Export {
        name: "GdipRotatePenTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_pen_transform)),
    },
    crate::Export {
        name: "GdipScalePenTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_pen_transform)),
    },
    crate::Export {
        name: "GdipSetAdjustableArrowCapHeight",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_adjustable_arrow_cap_height)),
    },
    crate::Export {
        name: "GdipSetAdjustableArrowCapMiddleInset",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_adjustable_arrow_cap_middle_inset)),
    },
    crate::Export {
        name: "GdipSetAdjustableArrowCapWidth",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_adjustable_arrow_cap_width)),
    },
    crate::Export {
        name: "GdipSetCustomLineCapBaseInset",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_custom_line_cap_base_inset)),
    },
    crate::Export {
        name: "GdipSetCustomLineCapWidthScale",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_custom_line_cap_width_scale)),
    },
    crate::Export {
        name: "GdipSetPenDashOffset",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_pen_dash_offset)),
    },
    crate::Export {
        name: "GdipSetPenMiterLimit",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_pen_miter_limit)),
    },
    crate::Export {
        name: "GdipTranslatePenTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_pen_transform)),
    },
    crate::Export {
        name: "GdipWidenPath",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_widen_path)),
    },
    crate::Export {
        name: "GdipSetPageScale",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_page_scale)),
    },
    crate::Export {
        name: "GdipIsVisiblePoint",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_visible_point)),
    },
    crate::Export {
        name: "GdipIsVisibleRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_visible_rect)),
    },
    crate::Export {
        name: "GdipIsVisibleRegionPoint",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_visible_region_point)),
    },
    crate::Export {
        name: "GdipIsVisibleRegionRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_is_visible_region_rect)),
    },
    crate::Export {
        name: "GdipSetClipRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_clip_rect)),
    },
    crate::Export {
        name: "GdipTranslateClip",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_clip)),
    },
    crate::Export {
        name: "GdipTranslateRegion",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_region)),
    },
    crate::Export {
        name: "GdipSetImageAttributesGamma",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_image_attributes_gamma)),
    },
    crate::Export {
        name: "GdipDrawImagePointRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_point_rect)),
    },
    crate::Export {
        name: "GdipDrawImagePointsRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_points_rect)),
    },
    crate::Export {
        name: "GdipCreateMatrix2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_matrix2_impl)),
    },
    crate::Export {
        name: "GdipSetMatrixElements",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_matrix_elements_impl)),
    },
    crate::Export {
        name: "GdipTranslateMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_matrix_impl)),
    },
    crate::Export {
        name: "GdipScaleMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_matrix_impl)),
    },
    crate::Export {
        name: "GdipRotateMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_matrix_impl)),
    },
    crate::Export {
        name: "GdipShearMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_shear_matrix_impl)),
    },
    crate::Export {
        name: "GdipBitmapSetResolution",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_bitmap_set_resolution_impl)),
    },
    crate::Export {
        name: "GdipCloneBitmapArea",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_clone_bitmap_area_impl)),
    },
    crate::Export {
        name: "GdipTranslateWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_world_transform_impl)),
    },
    crate::Export {
        name: "GdipScaleWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_world_transform_impl)),
    },
    crate::Export {
        name: "GdipRotateWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_world_transform_impl)),
    },
    crate::Export {
        name: "GdipCreatePen1",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_pen1_impl)),
    },
    crate::Export {
        name: "GdipSetPenWidth",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_pen_width_impl)),
    },
    crate::Export {
        name: "GdipFillRectangle",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_rectangle_impl)),
    },
    crate::Export {
        name: "GdipDrawLine",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_line_impl)),
    },
    crate::Export {
        name: "GdipDrawImage",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_impl)),
    },
    crate::Export {
        name: "GdipDrawImageRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_rect_impl)),
    },
    crate::Export {
        name: "GdipDrawImageRectRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_rect_rect_impl)),
    },
    crate::Export {
        name: "GdipDrawImageRectRectI",
        ptr: crate::Ptr(crate::bridge_entry!(GdipDrawImageRectRectI)),
    },
    crate::Export {
        name: "GdipCreateLineBrushFromRectWithAngle",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_line_brush_from_rect_with_angle)),
    },
    crate::Export {
        name: "GdipCreateLineBrushFromRectWithAngleI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_line_brush_from_rect_with_angle_i)),
    },
    crate::Export {
        name: "GdipRotateLineTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_line_transform)),
    },
    crate::Export {
        name: "GdipScaleLineTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_line_transform)),
    },
    crate::Export {
        name: "GdipSetLineLinearBlend",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_line_linear_blend)),
    },
    crate::Export {
        name: "GdipSetLineSigmaBlend",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_line_sigma_blend)),
    },
    crate::Export {
        name: "GdipTranslateLineTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_line_transform)),
    },
    crate::Export {
        name: "GdipRotatePathGradientTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_path_gradient_transform)),
    },
    crate::Export {
        name: "GdipScalePathGradientTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_path_gradient_transform)),
    },
    crate::Export {
        name: "GdipSetPathGradientFocusScales",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_path_gradient_focus_scales)),
    },
    crate::Export {
        name: "GdipSetPathGradientLinearBlend",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_path_gradient_linear_blend)),
    },
    crate::Export {
        name: "GdipSetPathGradientSigmaBlend",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_path_gradient_sigma_blend)),
    },
    crate::Export {
        name: "GdipTranslatePathGradientTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_path_gradient_transform)),
    },
    crate::Export {
        name: "GdipCreateTexture2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_texture2)),
    },
    crate::Export {
        name: "GdipCreateTextureIA",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_texture_ia)),
    },
    crate::Export {
        name: "GdipRotateTextureTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_texture_transform)),
    },
    crate::Export {
        name: "GdipScaleTextureTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_texture_transform)),
    },
    crate::Export {
        name: "GdipTranslateTextureTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_texture_transform)),
    },
    crate::Export {
        name: "GdipWarpPath",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_warp_path)),
    },
    crate::Export {
        name: "GdipCreateFont",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_font)),
    },
    crate::Export {
        name: "GdipGetFontHeightGivenDPI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_get_font_height_given_dpi)),
    },
    crate::Export {
        name: "GdipSetImageAttributesThreshold",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_image_attributes_threshold)),
    },
    crate::Export {
        name: "GdipAddPathString",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_string)),
    },
    crate::Export {
        name: "GdipAddPathStringI",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_add_path_string_i)),
    },
    crate::Export {
        name: "GdipSetStringFormatTabStops",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_string_format_tab_stops)),
    },
    crate::Export {
        name: "GdipBitmapConvertFormat",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_bitmap_convert_format)),
    },
    crate::Export {
        name: "GdipWindingModeOutline",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_winding_mode_outline)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GdipAddPathArc"),
    (2, "GdipAddPathArcI"),
    (3, "GdipAddPathBezier"),
    (4, "GdipAddPathBezierI"),
    (5, "GdipAddPathBeziers"),
    (6, "GdipAddPathBeziersI"),
    (7, "GdipAddPathClosedCurve2"),
    (8, "GdipAddPathClosedCurve2I"),
    (9, "GdipAddPathClosedCurve"),
    (10, "GdipAddPathClosedCurveI"),
    (11, "GdipAddPathCurve2"),
    (12, "GdipAddPathCurve2I"),
    (13, "GdipAddPathCurve3"),
    (14, "GdipAddPathCurve3I"),
    (15, "GdipAddPathCurve"),
    (16, "GdipAddPathCurveI"),
    (17, "GdipAddPathEllipse"),
    (18, "GdipAddPathEllipseI"),
    (19, "GdipAddPathLine2"),
    (20, "GdipAddPathLine2I"),
    (21, "GdipAddPathLine"),
    (22, "GdipAddPathLineI"),
    (23, "GdipAddPathPath"),
    (24, "GdipAddPathPie"),
    (25, "GdipAddPathPieI"),
    (26, "GdipAddPathPolygon"),
    (27, "GdipAddPathPolygonI"),
    (28, "GdipAddPathRectangle"),
    (29, "GdipAddPathRectangleI"),
    (30, "GdipAddPathRectangles"),
    (31, "GdipAddPathRectanglesI"),
    (32, "GdipAddPathString"),
    (33, "GdipAddPathStringI"),
    (34, "GdipAlloc"),
    (35, "GdipBeginContainer2"),
    (36, "GdipBeginContainer"),
    (37, "GdipBeginContainerI"),
    (38, "GdipBitmapGetPixel"),
    (39, "GdipBitmapLockBits"),
    (40, "GdipBitmapSetPixel"),
    (41, "GdipBitmapSetResolution"),
    (42, "GdipBitmapUnlockBits"),
    (43, "GdipClearPathMarkers"),
    (44, "GdipCloneBitmapArea"),
    (45, "GdipCloneBitmapAreaI"),
    (46, "GdipCloneBrush"),
    (47, "GdipCloneCustomLineCap"),
    (48, "GdipCloneFont"),
    (49, "GdipCloneFontFamily"),
    (50, "GdipCloneImage"),
    (51, "GdipCloneImageAttributes"),
    (52, "GdipCloneMatrix"),
    (53, "GdipClonePath"),
    (54, "GdipClonePen"),
    (55, "GdipCloneRegion"),
    (56, "GdipCloneStringFormat"),
    (57, "GdipClosePathFigure"),
    (58, "GdipClosePathFigures"),
    (59, "GdipCombineRegionPath"),
    (60, "GdipCombineRegionRect"),
    (61, "GdipCombineRegionRectI"),
    (62, "GdipCombineRegionRegion"),
    (63, "GdipComment"),
    (64, "GdipCreateAdjustableArrowCap"),
    (65, "GdipCreateBitmapFromDirectDrawSurface"),
    (66, "GdipCreateBitmapFromFile"),
    (67, "GdipCreateBitmapFromFileICM"),
    (68, "GdipCreateBitmapFromGdiDib"),
    (69, "GdipCreateBitmapFromGraphics"),
    (70, "GdipCreateBitmapFromHBITMAP"),
    (71, "GdipCreateBitmapFromHICON"),
    (72, "GdipCreateBitmapFromResource"),
    (73, "GdipCreateBitmapFromScan0"),
    (74, "GdipCreateBitmapFromStream"),
    (75, "GdipCreateBitmapFromStreamICM"),
    (76, "GdipCreateCachedBitmap"),
    (77, "GdipCreateCustomLineCap"),
    (78, "GdipCreateFont"),
    (79, "GdipCreateFontFamilyFromName"),
    (80, "GdipCreateFontFromDC"),
    (81, "GdipCreateFontFromLogfontA"),
    (82, "GdipCreateFontFromLogfontW"),
    (83, "GdipCreateFromHDC2"),
    (84, "GdipCreateFromHDC"),
    (85, "GdipCreateFromHWND"),
    (86, "GdipCreateFromHWNDICM"),
    (87, "GdipCreateHBITMAPFromBitmap"),
    (88, "GdipCreateHICONFromBitmap"),
    (89, "GdipCreateHalftonePalette"),
    (90, "GdipCreateHatchBrush"),
    (91, "GdipCreateImageAttributes"),
    (92, "GdipCreateLineBrush"),
    (93, "GdipCreateLineBrushFromRect"),
    (94, "GdipCreateLineBrushFromRectI"),
    (95, "GdipCreateLineBrushFromRectWithAngle"),
    (96, "GdipCreateLineBrushFromRectWithAngleI"),
    (97, "GdipCreateLineBrushI"),
    (98, "GdipCreateMatrix2"),
    (99, "GdipCreateMatrix3"),
    (100, "GdipCreateMatrix3I"),
    (101, "GdipCreateMatrix"),
    (102, "GdipCreateMetafileFromEmf"),
    (103, "GdipCreateMetafileFromFile"),
    (104, "GdipCreateMetafileFromStream"),
    (105, "GdipCreateMetafileFromWmf"),
    (106, "GdipCreateMetafileFromWmfFile"),
    (107, "GdipCreatePath2"),
    (108, "GdipCreatePath2I"),
    (109, "GdipCreatePath"),
    (110, "GdipCreatePathGradient"),
    (111, "GdipCreatePathGradientFromPath"),
    (112, "GdipCreatePathGradientI"),
    (113, "GdipCreatePathIter"),
    (114, "GdipCreatePen1"),
    (115, "GdipCreatePen2"),
    (116, "GdipCreateRegion"),
    (117, "GdipCreateRegionHrgn"),
    (118, "GdipCreateRegionPath"),
    (119, "GdipCreateRegionRect"),
    (120, "GdipCreateRegionRectI"),
    (121, "GdipCreateRegionRgnData"),
    (122, "GdipCreateSolidFill"),
    (123, "GdipCreateStreamOnFile"),
    (124, "GdipCreateStringFormat"),
    (125, "GdipCreateTexture2"),
    (126, "GdipCreateTexture2I"),
    (127, "GdipCreateTexture"),
    (128, "GdipCreateTextureIA"),
    (129, "GdipCreateTextureIAI"),
    (130, "GdipDeleteBrush"),
    (131, "GdipDeleteCachedBitmap"),
    (132, "GdipDeleteCustomLineCap"),
    (133, "GdipDeleteFont"),
    (134, "GdipDeleteFontFamily"),
    (135, "GdipDeleteGraphics"),
    (136, "GdipDeleteMatrix"),
    (137, "GdipDeletePath"),
    (138, "GdipDeletePathIter"),
    (139, "GdipDeletePen"),
    (140, "GdipDeletePrivateFontCollection"),
    (141, "GdipDeleteRegion"),
    (142, "GdipDeleteStringFormat"),
    (143, "GdipDisposeImage"),
    (144, "GdipDisposeImageAttributes"),
    (145, "GdipDrawArc"),
    (146, "GdipDrawArcI"),
    (147, "GdipDrawBezier"),
    (148, "GdipDrawBezierI"),
    (149, "GdipDrawBeziers"),
    (150, "GdipDrawBeziersI"),
    (151, "GdipDrawCachedBitmap"),
    (152, "GdipDrawClosedCurve2"),
    (153, "GdipDrawClosedCurve2I"),
    (154, "GdipDrawClosedCurve"),
    (155, "GdipDrawClosedCurveI"),
    (156, "GdipDrawCurve2"),
    (157, "GdipDrawCurve2I"),
    (158, "GdipDrawCurve3"),
    (159, "GdipDrawCurve3I"),
    (160, "GdipDrawCurve"),
    (161, "GdipDrawCurveI"),
    (162, "GdipDrawDriverString"),
    (163, "GdipDrawEllipse"),
    (164, "GdipDrawEllipseI"),
    (165, "GdipDrawImage"),
    (166, "GdipDrawImageI"),
    (167, "GdipDrawImagePointRect"),
    (168, "GdipDrawImagePointRectI"),
    (169, "GdipDrawImagePoints"),
    (170, "GdipDrawImagePointsI"),
    (171, "GdipDrawImagePointsRect"),
    (172, "GdipDrawImagePointsRectI"),
    (173, "GdipDrawImageRect"),
    (174, "GdipDrawImageRectI"),
    (175, "GdipDrawImageRectRect"),
    (176, "GdipDrawImageRectRectI"),
    (177, "GdipDrawLine"),
    (178, "GdipDrawLineI"),
    (179, "GdipDrawLines"),
    (180, "GdipDrawLinesI"),
    (181, "GdipDrawPath"),
    (182, "GdipDrawPie"),
    (183, "GdipDrawPieI"),
    (184, "GdipDrawPolygon"),
    (185, "GdipDrawPolygonI"),
    (186, "GdipDrawRectangle"),
    (187, "GdipDrawRectangleI"),
    (188, "GdipDrawRectangles"),
    (189, "GdipDrawRectanglesI"),
    (190, "GdipDrawString"),
    (191, "GdipEmfToWmfBits"),
    (192, "GdipEndContainer"),
    (193, "GdipEnumerateMetafileDestPoint"),
    (194, "GdipEnumerateMetafileDestPointI"),
    (195, "GdipEnumerateMetafileDestPoints"),
    (196, "GdipEnumerateMetafileDestPointsI"),
    (197, "GdipEnumerateMetafileDestRect"),
    (198, "GdipEnumerateMetafileDestRectI"),
    (199, "GdipEnumerateMetafileSrcRectDestPoint"),
    (200, "GdipEnumerateMetafileSrcRectDestPointI"),
    (201, "GdipEnumerateMetafileSrcRectDestPoints"),
    (202, "GdipEnumerateMetafileSrcRectDestPointsI"),
    (203, "GdipEnumerateMetafileSrcRectDestRect"),
    (204, "GdipEnumerateMetafileSrcRectDestRectI"),
    (205, "GdipFillClosedCurve2"),
    (206, "GdipFillClosedCurve2I"),
    (207, "GdipFillClosedCurve"),
    (208, "GdipFillClosedCurveI"),
    (209, "GdipFillEllipse"),
    (210, "GdipFillEllipseI"),
    (211, "GdipFillPath"),
    (212, "GdipFillPie"),
    (213, "GdipFillPieI"),
    (214, "GdipFillPolygon2"),
    (215, "GdipFillPolygon2I"),
    (216, "GdipFillPolygon"),
    (217, "GdipFillPolygonI"),
    (218, "GdipFillRectangle"),
    (219, "GdipFillRectangleI"),
    (220, "GdipFillRectangles"),
    (221, "GdipFillRectanglesI"),
    (222, "GdipFillRegion"),
    (223, "GdipFlattenPath"),
    (224, "GdipFlush"),
    (225, "GdipFree"),
    (226, "GdipGetAdjustableArrowCapFillState"),
    (227, "GdipGetAdjustableArrowCapHeight"),
    (228, "GdipGetAdjustableArrowCapMiddleInset"),
    (229, "GdipGetAdjustableArrowCapWidth"),
    (230, "GdipGetAllPropertyItems"),
    (231, "GdipGetBrushType"),
    (232, "GdipGetCellAscent"),
    (233, "GdipGetCellDescent"),
    (234, "GdipGetClip"),
    (235, "GdipGetClipBounds"),
    (236, "GdipGetClipBoundsI"),
    (237, "GdipGetCompositingMode"),
    (238, "GdipGetCompositingQuality"),
    (239, "GdipGetCustomLineCapBaseCap"),
    (240, "GdipGetCustomLineCapBaseInset"),
    (241, "GdipGetCustomLineCapStrokeCaps"),
    (242, "GdipGetCustomLineCapStrokeJoin"),
    (243, "GdipGetCustomLineCapType"),
    (244, "GdipGetCustomLineCapWidthScale"),
    (245, "GdipGetDC"),
    (246, "GdipGetDpiX"),
    (247, "GdipGetDpiY"),
    (248, "GdipGetEmHeight"),
    (249, "GdipGetEncoderParameterList"),
    (250, "GdipGetEncoderParameterListSize"),
    (251, "GdipGetFamily"),
    (252, "GdipGetFamilyName"),
    (253, "GdipGetFontCollectionFamilyCount"),
    (254, "GdipGetFontCollectionFamilyList"),
    (255, "GdipGetFontHeight"),
    (256, "GdipGetFontHeightGivenDPI"),
    (257, "GdipGetFontSize"),
    (258, "GdipGetFontStyle"),
    (259, "GdipGetFontUnit"),
    (260, "GdipGetGenericFontFamilyMonospace"),
    (261, "GdipGetGenericFontFamilySansSerif"),
    (262, "GdipGetGenericFontFamilySerif"),
    (263, "GdipGetHatchBackgroundColor"),
    (264, "GdipGetHatchForegroundColor"),
    (265, "GdipGetHatchStyle"),
    (266, "GdipGetHemfFromMetafile"),
    (267, "GdipGetImageAttributesAdjustedPalette"),
    (268, "GdipGetImageBounds"),
    (269, "GdipGetImageDecoders"),
    (270, "GdipGetImageDecodersSize"),
    (271, "GdipGetImageDimension"),
    (272, "GdipGetImageEncoders"),
    (273, "GdipGetImageEncodersSize"),
    (274, "GdipGetImageFlags"),
    (275, "GdipGetImageGraphicsContext"),
    (276, "GdipGetImageHeight"),
    (277, "GdipGetImageHorizontalResolution"),
    (278, "GdipGetImagePalette"),
    (279, "GdipGetImagePaletteSize"),
    (280, "GdipGetImagePixelFormat"),
    (281, "GdipGetImageRawFormat"),
    (282, "GdipGetImageThumbnail"),
    (283, "GdipGetImageType"),
    (284, "GdipGetImageVerticalResolution"),
    (285, "GdipGetImageWidth"),
    (286, "GdipGetInterpolationMode"),
    (287, "GdipGetLineBlend"),
    (288, "GdipGetLineBlendCount"),
    (289, "GdipGetLineColors"),
    (290, "GdipGetLineGammaCorrection"),
    (291, "GdipGetLinePresetBlend"),
    (292, "GdipGetLinePresetBlendCount"),
    (293, "GdipGetLineRect"),
    (294, "GdipGetLineRectI"),
    (295, "GdipGetLineSpacing"),
    (296, "GdipGetLineTransform"),
    (297, "GdipGetLineWrapMode"),
    (298, "GdipGetLogFontA"),
    (299, "GdipGetLogFontW"),
    (300, "GdipGetMatrixElements"),
    (301, "GdipGetMetafileDownLevelRasterizationLimit"),
    (302, "GdipGetMetafileHeaderFromEmf"),
    (303, "GdipGetMetafileHeaderFromFile"),
    (304, "GdipGetMetafileHeaderFromMetafile"),
    (305, "GdipGetMetafileHeaderFromStream"),
    (306, "GdipGetMetafileHeaderFromWmf"),
    (307, "GdipGetNearestColor"),
    (308, "GdipGetPageScale"),
    (309, "GdipGetPageUnit"),
    (310, "GdipGetPathData"),
    (311, "GdipGetPathFillMode"),
    (312, "GdipGetPathGradientBlend"),
    (313, "GdipGetPathGradientBlendCount"),
    (314, "GdipGetPathGradientCenterColor"),
    (315, "GdipGetPathGradientCenterPoint"),
    (316, "GdipGetPathGradientCenterPointI"),
    (317, "GdipGetPathGradientFocusScales"),
    (318, "GdipGetPathGradientGammaCorrection"),
    (319, "GdipGetPathGradientPath"),
    (320, "GdipGetPathGradientPointCount"),
    (321, "GdipGetPathGradientPresetBlend"),
    (322, "GdipGetPathGradientPresetBlendCount"),
    (323, "GdipGetPathGradientRect"),
    (324, "GdipGetPathGradientRectI"),
    (325, "GdipGetPathGradientSurroundColorCount"),
    (326, "GdipGetPathGradientSurroundColorsWithCount"),
    (327, "GdipGetPathGradientTransform"),
    (328, "GdipGetPathGradientWrapMode"),
    (329, "GdipGetPathLastPoint"),
    (330, "GdipGetPathPoints"),
    (331, "GdipGetPathPointsI"),
    (332, "GdipGetPathTypes"),
    (333, "GdipGetPathWorldBounds"),
    (334, "GdipGetPathWorldBoundsI"),
    (335, "GdipGetPenBrushFill"),
    (336, "GdipGetPenColor"),
    (337, "GdipGetPenCompoundArray"),
    (338, "GdipGetPenCompoundCount"),
    (339, "GdipGetPenCustomEndCap"),
    (340, "GdipGetPenCustomStartCap"),
    (341, "GdipGetPenDashArray"),
    (342, "GdipGetPenDashCap197819"),
    (343, "GdipGetPenDashCount"),
    (344, "GdipGetPenDashOffset"),
    (345, "GdipGetPenDashStyle"),
    (346, "GdipGetPenEndCap"),
    (347, "GdipGetPenFillType"),
    (348, "GdipGetPenLineJoin"),
    (349, "GdipGetPenMiterLimit"),
    (350, "GdipGetPenMode"),
    (351, "GdipGetPenStartCap"),
    (352, "GdipGetPenTransform"),
    (353, "GdipGetPenUnit"),
    (354, "GdipGetPenWidth"),
    (355, "GdipGetPixelOffsetMode"),
    (356, "GdipGetPointCount"),
    (357, "GdipGetPropertyCount"),
    (358, "GdipGetPropertyIdList"),
    (359, "GdipGetPropertyItem"),
    (360, "GdipGetPropertyItemSize"),
    (361, "GdipGetPropertySize"),
    (362, "GdipGetRegionBounds"),
    (363, "GdipGetRegionBoundsI"),
    (364, "GdipGetRegionData"),
    (365, "GdipGetRegionDataSize"),
    (366, "GdipGetRegionHRgn"),
    (367, "GdipGetRegionScans"),
    (368, "GdipGetRegionScansCount"),
    (369, "GdipGetRegionScansI"),
    (370, "GdipGetRenderingOrigin"),
    (371, "GdipGetSmoothingMode"),
    (372, "GdipGetSolidFillColor"),
    (373, "GdipGetStringFormatAlign"),
    (374, "GdipGetStringFormatDigitSubstitution"),
    (375, "GdipGetStringFormatFlags"),
    (376, "GdipGetStringFormatHotkeyPrefix"),
    (377, "GdipGetStringFormatLineAlign"),
    (378, "GdipGetStringFormatMeasurableCharacterRangeCount"),
    (379, "GdipGetStringFormatTabStopCount"),
    (380, "GdipGetStringFormatTabStops"),
    (381, "GdipGetStringFormatTrimming"),
    (382, "GdipGetTextContrast"),
    (383, "GdipGetTextRenderingHint"),
    (384, "GdipGetTextureImage"),
    (385, "GdipGetTextureTransform"),
    (386, "GdipGetTextureWrapMode"),
    (387, "GdipGetVisibleClipBounds"),
    (388, "GdipGetVisibleClipBoundsI"),
    (389, "GdipGetWorldTransform"),
    (390, "GdipGraphicsClear"),
    (391, "GdipImageForceValidation"),
    (392, "GdipImageGetFrameCount"),
    (393, "GdipImageGetFrameDimensionsCount"),
    (394, "GdipImageGetFrameDimensionsList"),
    (395, "GdipImageRotateFlip"),
    (396, "GdipImageSelectActiveFrame"),
    (397, "GdipInvertMatrix"),
    (398, "GdipIsClipEmpty"),
    (399, "GdipIsEmptyRegion"),
    (400, "GdipIsEqualRegion"),
    (401, "GdipIsInfiniteRegion"),
    (402, "GdipIsMatrixEqual"),
    (403, "GdipIsMatrixIdentity"),
    (404, "GdipIsMatrixInvertible"),
    (405, "GdipIsOutlineVisiblePathPoint"),
    (406, "GdipIsOutlineVisiblePathPointI"),
    (407, "GdipIsStyleAvailable"),
    (408, "GdipIsVisibleClipEmpty"),
    (409, "GdipIsVisiblePathPoint"),
    (410, "GdipIsVisiblePathPointI"),
    (411, "GdipIsVisiblePoint"),
    (412, "GdipIsVisiblePointI"),
    (413, "GdipIsVisibleRect"),
    (414, "GdipIsVisibleRectI"),
    (415, "GdipIsVisibleRegionPoint"),
    (416, "GdipIsVisibleRegionPointI"),
    (417, "GdipIsVisibleRegionRect"),
    (418, "GdipIsVisibleRegionRectI"),
    (419, "GdipLoadImageFromFile"),
    (420, "GdipLoadImageFromFileICM"),
    (421, "GdipLoadImageFromStream"),
    (422, "GdipLoadImageFromStreamICM"),
    (423, "GdipMeasureCharacterRanges"),
    (424, "GdipMeasureDriverString"),
    (425, "GdipMeasureString"),
    (426, "GdipMultiplyLineTransform"),
    (427, "GdipMultiplyMatrix"),
    (428, "GdipMultiplyPathGradientTransform"),
    (429, "GdipMultiplyPenTransform"),
    (430, "GdipMultiplyTextureTransform"),
    (431, "GdipMultiplyWorldTransform"),
    (432, "GdipNewInstalledFontCollection"),
    (433, "GdipNewPrivateFontCollection"),
    (434, "GdipPathIterCopyData"),
    (435, "GdipPathIterEnumerate"),
    (436, "GdipPathIterGetCount"),
    (437, "GdipPathIterGetSubpathCount"),
    (438, "GdipPathIterHasCurve"),
    (439, "GdipPathIterIsValid"),
    (440, "GdipPathIterNextMarker"),
    (441, "GdipPathIterNextMarkerPath"),
    (442, "GdipPathIterNextPathType"),
    (443, "GdipPathIterNextSubpath"),
    (444, "GdipPathIterNextSubpathPath"),
    (445, "GdipPathIterRewind"),
    (446, "GdipPlayMetafileRecord"),
    (447, "GdipPrivateAddFontFile"),
    (448, "GdipPrivateAddMemoryFont"),
    (449, "GdipRecordMetafile"),
    (450, "GdipRecordMetafileFileName"),
    (451, "GdipRecordMetafileFileNameI"),
    (452, "GdipRecordMetafileI"),
    (453, "GdipRecordMetafileStream"),
    (454, "GdipRecordMetafileStreamI"),
    (455, "GdipReleaseDC"),
    (456, "GdipRemovePropertyItem"),
    (457, "GdipResetClip"),
    (458, "GdipResetImageAttributes"),
    (459, "GdipResetLineTransform"),
    (460, "GdipResetPageTransform"),
    (461, "GdipResetPath"),
    (462, "GdipResetPathGradientTransform"),
    (463, "GdipResetPenTransform"),
    (464, "GdipResetTextureTransform"),
    (465, "GdipResetWorldTransform"),
    (466, "GdipRestoreGraphics"),
    (467, "GdipReversePath"),
    (468, "GdipRotateLineTransform"),
    (469, "GdipRotateMatrix"),
    (470, "GdipRotatePathGradientTransform"),
    (471, "GdipRotatePenTransform"),
    (472, "GdipRotateTextureTransform"),
    (473, "GdipRotateWorldTransform"),
    (474, "GdipSaveAdd"),
    (475, "GdipSaveAddImage"),
    (476, "GdipSaveGraphics"),
    (477, "GdipSaveImageToFile"),
    (478, "GdipSaveImageToStream"),
    (479, "GdipScaleLineTransform"),
    (480, "GdipScaleMatrix"),
    (481, "GdipScalePathGradientTransform"),
    (482, "GdipScalePenTransform"),
    (483, "GdipScaleTextureTransform"),
    (484, "GdipScaleWorldTransform"),
    (485, "GdipSetAdjustableArrowCapFillState"),
    (486, "GdipSetAdjustableArrowCapHeight"),
    (487, "GdipSetAdjustableArrowCapMiddleInset"),
    (488, "GdipSetAdjustableArrowCapWidth"),
    (489, "GdipSetClipGraphics"),
    (490, "GdipSetClipHrgn"),
    (491, "GdipSetClipPath"),
    (492, "GdipSetClipRect"),
    (493, "GdipSetClipRectI"),
    (494, "GdipSetClipRegion"),
    (495, "GdipSetCompositingMode"),
    (496, "GdipSetCompositingQuality"),
    (497, "GdipSetCustomLineCapBaseCap"),
    (498, "GdipSetCustomLineCapBaseInset"),
    (499, "GdipSetCustomLineCapStrokeCaps"),
    (500, "GdipSetCustomLineCapStrokeJoin"),
    (501, "GdipSetCustomLineCapWidthScale"),
    (502, "GdipSetEmpty"),
    (503, "GdipSetImageAttributesCachedBackground"),
    (504, "GdipSetImageAttributesColorKeys"),
    (505, "GdipSetImageAttributesColorMatrix"),
    (506, "GdipSetImageAttributesGamma"),
    (507, "GdipSetImageAttributesNoOp"),
    (508, "GdipSetImageAttributesOutputChannel"),
    (509, "GdipSetImageAttributesOutputChannelColorProfile"),
    (510, "GdipSetImageAttributesRemapTable"),
    (511, "GdipSetImageAttributesThreshold"),
    (512, "GdipSetImageAttributesToIdentity"),
    (513, "GdipSetImageAttributesWrapMode"),
    (514, "GdipSetImagePalette"),
    (515, "GdipSetInfinite"),
    (516, "GdipSetInterpolationMode"),
    (517, "GdipSetLineBlend"),
    (518, "GdipSetLineColors"),
    (519, "GdipSetLineGammaCorrection"),
    (520, "GdipSetLineLinearBlend"),
    (521, "GdipSetLinePresetBlend"),
    (522, "GdipSetLineSigmaBlend"),
    (523, "GdipSetLineTransform"),
    (524, "GdipSetLineWrapMode"),
    (525, "GdipSetMatrixElements"),
    (526, "GdipSetMetafileDownLevelRasterizationLimit"),
    (527, "GdipSetPageScale"),
    (528, "GdipSetPageUnit"),
    (529, "GdipSetPathFillMode"),
    (530, "GdipSetPathGradientBlend"),
    (531, "GdipSetPathGradientCenterColor"),
    (532, "GdipSetPathGradientCenterPoint"),
    (533, "GdipSetPathGradientCenterPointI"),
    (534, "GdipSetPathGradientFocusScales"),
    (535, "GdipSetPathGradientGammaCorrection"),
    (536, "GdipSetPathGradientLinearBlend"),
    (537, "GdipSetPathGradientPath"),
    (538, "GdipSetPathGradientPresetBlend"),
    (539, "GdipSetPathGradientSigmaBlend"),
    (540, "GdipSetPathGradientSurroundColorsWithCount"),
    (541, "GdipSetPathGradientTransform"),
    (542, "GdipSetPathGradientWrapMode"),
    (543, "GdipSetPathMarker"),
    (544, "GdipSetPenBrushFill"),
    (545, "GdipSetPenColor"),
    (546, "GdipSetPenCompoundArray"),
    (547, "GdipSetPenCustomEndCap"),
    (548, "GdipSetPenCustomStartCap"),
    (549, "GdipSetPenDashArray"),
    (550, "GdipSetPenDashCap197819"),
    (551, "GdipSetPenDashOffset"),
    (552, "GdipSetPenDashStyle"),
    (553, "GdipSetPenEndCap"),
    (554, "GdipSetPenLineCap197819"),
    (555, "GdipSetPenLineJoin"),
    (556, "GdipSetPenMiterLimit"),
    (557, "GdipSetPenMode"),
    (558, "GdipSetPenStartCap"),
    (559, "GdipSetPenTransform"),
    (560, "GdipSetPenUnit"),
    (561, "GdipSetPenWidth"),
    (562, "GdipSetPixelOffsetMode"),
    (563, "GdipSetPropertyItem"),
    (564, "GdipSetRenderingOrigin"),
    (565, "GdipSetSmoothingMode"),
    (566, "GdipSetSolidFillColor"),
    (567, "GdipSetStringFormatAlign"),
    (568, "GdipSetStringFormatDigitSubstitution"),
    (569, "GdipSetStringFormatFlags"),
    (570, "GdipSetStringFormatHotkeyPrefix"),
    (571, "GdipSetStringFormatLineAlign"),
    (572, "GdipSetStringFormatMeasurableCharacterRanges"),
    (573, "GdipSetStringFormatTabStops"),
    (574, "GdipSetStringFormatTrimming"),
    (575, "GdipSetTextContrast"),
    (576, "GdipSetTextRenderingHint"),
    (577, "GdipSetTextureTransform"),
    (578, "GdipSetTextureWrapMode"),
    (579, "GdipSetWorldTransform"),
    (580, "GdipShearMatrix"),
    (581, "GdipStartPathFigure"),
    (582, "GdipStringFormatGetGenericDefault"),
    (583, "GdipStringFormatGetGenericTypographic"),
    (584, "GdipTestControl"),
    (585, "GdipTransformMatrixPoints"),
    (586, "GdipTransformMatrixPointsI"),
    (587, "GdipTransformPath"),
    (588, "GdipTransformPoints"),
    (589, "GdipTransformPointsI"),
    (590, "GdipTransformRegion"),
    (591, "GdipTranslateClip"),
    (592, "GdipTranslateClipI"),
    (593, "GdipTranslateLineTransform"),
    (594, "GdipTranslateMatrix"),
    (595, "GdipTranslatePathGradientTransform"),
    (596, "GdipTranslatePenTransform"),
    (597, "GdipTranslateRegion"),
    (598, "GdipTranslateRegionI"),
    (599, "GdipTranslateTextureTransform"),
    (600, "GdipTranslateWorldTransform"),
    (601, "GdipVectorTransformMatrixPoints"),
    (602, "GdipVectorTransformMatrixPointsI"),
    (603, "GdipWarpPath"),
    (604, "GdipWidenPath"),
    (605, "GdipWindingModeOutline"),
    (606, "GdiplusNotificationHook"),
    (607, "GdiplusNotificationUnhook"),
    (608, "GdiplusShutdown"),
    (609, "GdiplusStartup"),
    (610, "GdipFindFirstImageItem"),
    (611, "GdipFindNextImageItem"),
    (612, "GdipGetImageItemData"),
    (613, "GdipCreateEffect"),
    (614, "GdipDeleteEffect"),
    (615, "GdipGetEffectParameterSize"),
    (616, "GdipGetEffectParameters"),
    (617, "GdipSetEffectParameters"),
    (618, "GdipInitializePalette"),
    (619, "GdipBitmapCreateApplyEffect"),
    (620, "GdipBitmapApplyEffect"),
    (621, "GdipBitmapGetHistogram"),
    (622, "GdipBitmapGetHistogramSize"),
    (623, "GdipBitmapConvertFormat"),
    (624, "GdipImageSetAbort"),
    (625, "GdipGraphicsSetAbort"),
    (626, "GdipDrawImageFX"),
    (627, "GdipConvertToEmfPlus"),
    (628, "GdipConvertToEmfPlusToFile"),
    (629, "GdipConvertToEmfPlusToStream"),
    (630, "GdipPlayTSClientRecord"),
];

// Both GraphicsPath methods are reserved in GDI+ 1.0. In particular,
// dlls/gdiplus/tests/brush.c test_pathgradientpath in Wine 12 checks for
// NotImplemented even with a null argument. No caller-owned object may be
// read or mutated. See Microsoft Learn, PathGradientBrush Functions.
pub unsafe extern "win64" fn GdipGetPathGradientPath(
    _gradient: *mut c_void,
    _path: *mut c_void,
) -> GpStatus {
    log::warn!("GdipGetPathGradientPath: reserved GDI+ path accessor");
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn GdipSetPathGradientPath(
    _gradient: *mut c_void,
    _path: *const c_void,
) -> GpStatus {
    log::warn!("GdipSetPathGradientPath: reserved GDI+ path accessor");
    STATUS_NOT_IMPLEMENTED
}

// Wine 12 dlls/gdiplus/imageattributes.c. The image renderer has no
// destination background cache, even when an attributes object is valid.
pub unsafe extern "win64" fn GdipSetImageAttributesCachedBackground(
    _attributes: *mut c_void,
    _enable: BOOL,
) -> GpStatus {
    log::warn!("GdipSetImageAttributesCachedBackground: no destination background cache");
    STATUS_NOT_IMPLEMENTED
}

// ============================================================================
// GDI+ Status Codes & Geometry/Imaging ABI Types (gdiplustypes.h / gdiplusimaging.h)
// ============================================================================

pub type GpStatus = u32;

const STATUS_OK: GpStatus = 0;
const STATUS_GENERIC_ERROR: GpStatus = 1;
const STATUS_INVALID_PARAMETER: GpStatus = 2;
const STATUS_OUT_OF_MEMORY: GpStatus = 3;
const STATUS_OBJECT_BUSY: GpStatus = 4;
const STATUS_INSUFFICIENT_BUFFER: GpStatus = 5;
const STATUS_NOT_IMPLEMENTED: GpStatus = 6;
const STATUS_WRONG_STATE: GpStatus = 8;
const STATUS_FILE_NOT_FOUND: GpStatus = 10;
const STATUS_ACCESS_DENIED: GpStatus = 12;
const STATUS_UNKNOWN_IMAGE_FORMAT: GpStatus = 13;
const STATUS_UNSUPPORTED_GDIPLUS_VERSION: GpStatus = 17;
const STATUS_GDIPLUS_NOT_INITIALIZED: GpStatus = 18;

const MATRIX_ORDER_PREPEND: u32 = 0;
const MATRIX_ORDER_APPEND: u32 = 1;

const IMAGE_LOCK_MODE_READ: u32 = 0x0001;
const IMAGE_LOCK_MODE_WRITE: u32 = 0x0002;
const IMAGE_LOCK_MODE_USER_INPUT_BUF: u32 = 0x0004;

const IMAGE_TYPE_BITMAP: u32 = 1;
const IMAGE_TYPE_METAFILE: u32 = 2;
const UNIT_PIXEL: u32 = 2;

const IMAGE_FLAGS_HAS_ALPHA: u32 = 0x0002;
const IMAGE_FLAGS_COLOR_SPACE_RGB: u32 = 0x0010;
const IMAGE_FLAGS_COLOR_SPACE_GRAY: u32 = 0x0040;
const IMAGE_FLAGS_HAS_REAL_DPI: u32 = 0x1000;
const IMAGE_FLAGS_HAS_REAL_PIXEL_SIZE: u32 = 0x2000;
const IMAGE_FLAGS_READ_ONLY: u32 = 0x1_0000;

const INTERPOLATION_MODE_NEAREST_NEIGHBOR: i32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpPointF {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpPoint {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpRectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Win64 `BitmapData` layout (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BitmapData {
    pub width: u32,
    pub height: u32,
    pub stride: i32,
    pub pixel_format: PixelFormat,
    pub scan0: *mut u8,
    pub reserved: usize,
}

const _: () = assert!(std::mem::size_of::<BitmapData>() == 32);

// ============================================================================
// GDI+ PixelFormat Constants (gdipluspixelformats.h)
// ============================================================================

pub type PixelFormat = i32;

const PIXEL_FORMAT_DONT_CARE: PixelFormat = 0;
const PIXEL_FORMAT_1BPP_INDEXED: PixelFormat = 0x0003_0101;
const PIXEL_FORMAT_4BPP_INDEXED: PixelFormat = 0x0003_0402;
const PIXEL_FORMAT_8BPP_INDEXED: PixelFormat = 0x0003_0803;
const PIXEL_FORMAT_16BPP_GRAYSCALE: PixelFormat = 0x0010_1004;
const PIXEL_FORMAT_16BPP_RGB555: PixelFormat = 0x0002_1005;
const PIXEL_FORMAT_16BPP_RGB565: PixelFormat = 0x0002_1006;
const PIXEL_FORMAT_16BPP_ARGB1555: PixelFormat = 0x0006_1007;
const PIXEL_FORMAT_24BPP_RGB: PixelFormat = 0x0002_1808;
const PIXEL_FORMAT_32BPP_RGB: PixelFormat = 0x0002_2009;
const PIXEL_FORMAT_32BPP_ARGB: PixelFormat = 0x0026_200A;
const PIXEL_FORMAT_32BPP_PARGB: PixelFormat = 0x000E_200B;
const PIXEL_FORMAT_48BPP_RGB: PixelFormat = 0x0010_300C;
const PIXEL_FORMAT_64BPP_ARGB: PixelFormat = 0x0034_400D;
const PIXEL_FORMAT_64BPP_PARGB: PixelFormat = 0x001C_400E;
const PIXEL_FORMAT_32BPP_CMYK: PixelFormat = 0x0000_200F;

const MAX_IMAGE_DIM: u32 = 32_768;
const MAX_OWNED_BYTES: usize = 256 * 1024 * 1024;
const MAX_ENCODER_PARAMS: u32 = 64;

fn pixel_format_bpp(fmt: PixelFormat) -> Option<u32> {
    match fmt {
        PIXEL_FORMAT_1BPP_INDEXED => Some(1),
        PIXEL_FORMAT_4BPP_INDEXED => Some(4),
        PIXEL_FORMAT_8BPP_INDEXED => Some(8),
        PIXEL_FORMAT_16BPP_GRAYSCALE | PIXEL_FORMAT_16BPP_RGB555
        | PIXEL_FORMAT_16BPP_RGB565 | PIXEL_FORMAT_16BPP_ARGB1555 => Some(16),
        PIXEL_FORMAT_24BPP_RGB => Some(24),
        PIXEL_FORMAT_32BPP_RGB | PIXEL_FORMAT_32BPP_ARGB
        | PIXEL_FORMAT_32BPP_PARGB | PIXEL_FORMAT_32BPP_CMYK => Some(32),
        PIXEL_FORMAT_48BPP_RGB => Some(48),
        PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => Some(64),
        _ => None,
    }
}

fn min_row_bytes(width: u32, bpp: u32) -> Option<usize> {
    let bits = (width as u64).checked_mul(bpp as u64)?;
    let bytes = bits.checked_add(7)? / 8;
    usize::try_from(bytes).ok()
}

fn aligned_stride(width: u32, bpp: u32) -> Option<usize> {
    let min = min_row_bytes(width, bpp)?;
    min.checked_add(3).map(|n| n & !3)
}

// ============================================================================
// Standard GDI+ GUIDs & Built-in Image Codecs (gdiplusimaging.h)
// ============================================================================

const fn guid_le(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let b1 = d1.to_le_bytes();
    let b2 = d2.to_le_bytes();
    let b3 = d3.to_le_bytes();
    [
        b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], d4[0], d4[1], d4[2], d4[3],
        d4[4], d4[5], d4[6], d4[7],
    ]
}

// Built-in encoder/decoder CLSIDs (Windows GDI+).
const CLSID_BMP_CODEC: [u8; 16] =
    guid_le(0x557C_F400, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_JPEG_CODEC: [u8; 16] =
    guid_le(0x557C_F401, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_GIF_CODEC: [u8; 16] =
    guid_le(0x557C_F402, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_TIFF_CODEC: [u8; 16] =
    guid_le(0x557C_F405, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_PNG_CODEC: [u8; 16] =
    guid_le(0x557C_F406, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);

// Standard ImageFormat GUIDs.
const IMAGE_FORMAT_MEMORY_BMP: [u8; 16] =
    guid_le(0xB96B_3CAA, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_BMP: [u8; 16] =
    guid_le(0xB96B_3CAB, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_JPEG: [u8; 16] =
    guid_le(0xB96B_3CAE, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_PNG: [u8; 16] =
    guid_le(0xB96B_3CAF, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_GIF: [u8; 16] =
    guid_le(0xB96B_3CB0, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_TIFF: [u8; 16] =
    guid_le(0xB96B_3CB1, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);

// EncoderQuality parameter GUID: {1D5BE4B5-FA4A-452D-9CDD-5DB35105E7EB}
const ENCODER_QUALITY_GUID: [u8; 16] =
    guid_le(0x1D5B_E4B5, 0xFA4A, 0x452D, [0x9C, 0xDD, 0x5D, 0xB3, 0x51, 0x05, 0xE7, 0xEB]);
const ENCODER_PARAM_VALUE_TYPE_LONG: u32 = 4;

// ImageCodecFlags: Encoder (1) | Decoder (2) | SupportBitmap (4) | Builtin (0x10000)
const CODEC_FLAGS_BUILTIN_RW: u32 = 0x0001_0007;

#[derive(Clone, Copy)]
struct CodecDesc {
    clsid: [u8; 16],
    format_id: [u8; 16],
    codec_name: &'static str,
    format_desc: &'static str,
    extensions: &'static str,
    mime_type: &'static str,
    encoder_uti: Option<&'static std::ffi::CStr>,
    supports_alpha: bool,
    sig_count: u32,
    sig_size: u32,
    sig_pattern: &'static [u8],
    sig_mask: &'static [u8],
}

const BUILTIN_CODECS: &[CodecDesc] = &[
    CodecDesc {
        clsid: CLSID_BMP_CODEC,
        format_id: IMAGE_FORMAT_BMP,
        codec_name: "Built-in BMP Codec",
        format_desc: "BMP",
        extensions: "*.BMP;*.DIB;*.RLE",
        mime_type: "image/bmp",
        encoder_uti: Some(c"com.microsoft.bmp"),
        supports_alpha: false,
        sig_count: 1,
        sig_size: 2,
        sig_pattern: b"BM",
        sig_mask: &[0xFF, 0xFF],
    },
    CodecDesc {
        clsid: CLSID_JPEG_CODEC,
        format_id: IMAGE_FORMAT_JPEG,
        codec_name: "Built-in JPEG Codec",
        format_desc: "JPEG",
        extensions: "*.JPG;*.JPEG;*.JPE;*.JFIF",
        mime_type: "image/jpeg",
        encoder_uti: Some(c"public.jpeg"),
        supports_alpha: false,
        sig_count: 1,
        sig_size: 2,
        sig_pattern: &[0xFF, 0xD8],
        sig_mask: &[0xFF, 0xFF],
    },
    CodecDesc {
        clsid: CLSID_GIF_CODEC,
        format_id: IMAGE_FORMAT_GIF,
        codec_name: "Built-in GIF Codec",
        format_desc: "GIF",
        extensions: "*.GIF",
        mime_type: "image/gif",
        encoder_uti: Some(c"com.compuserve.gif"),
        supports_alpha: true,
        sig_count: 2,
        sig_size: 6,
        sig_pattern: b"GIF87aGIF89a",
        sig_mask: &[0xFF; 12],
    },
    CodecDesc {
        clsid: CLSID_TIFF_CODEC,
        format_id: IMAGE_FORMAT_TIFF,
        codec_name: "Built-in TIFF Codec",
        format_desc: "TIFF",
        extensions: "*.TIF;*.TIFF",
        mime_type: "image/tiff",
        encoder_uti: Some(c"public.tiff"),
        supports_alpha: true,
        sig_count: 2,
        sig_size: 4,
        sig_pattern: b"II*\0MM\0*",
        sig_mask: &[0xFF; 8],
    },
    CodecDesc {
        clsid: CLSID_PNG_CODEC,
        format_id: IMAGE_FORMAT_PNG,
        codec_name: "Built-in PNG Codec",
        format_desc: "PNG",
        extensions: "*.PNG",
        mime_type: "image/png",
        encoder_uti: Some(c"public.png"),
        supports_alpha: true,
        sig_count: 1,
        sig_size: 8,
        sig_pattern: &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        sig_mask: &[0xFF; 8],
    },
];

/// Win64 `ImageCodecInfo` layout (104 bytes).
#[repr(C)]
struct ImageCodecInfo {
    clsid: [u8; 16],
    format_id: [u8; 16],
    codec_name: *const u16,
    dll_name: *const u16,
    format_description: *const u16,
    filename_extension: *const u16,
    mime_type: *const u16,
    flags: u32,
    version: u32,
    sig_count: u32,
    sig_size: u32,
    sig_pattern: *const u8,
    sig_mask: *const u8,
}

const _: () = assert!(std::mem::size_of::<ImageCodecInfo>() == 104);

unsafe fn codec_list_size(codecs: &[CodecDesc], count: *mut u32, size: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(count, 1, true) || !guest_buffer(size, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    count.write_unaligned(codecs.len() as u32);
    size.write_unaligned(codec_list_buffer_size(codecs) as u32);
    STATUS_OK
}

fn codec_list_buffer_size(codecs: &[CodecDesc]) -> usize {
    let mut total = std::mem::size_of::<ImageCodecInfo>() * codecs.len();
    for c in codecs {
        // UTF-16LE NUL-terminated strings (2-byte aligned).
        for s in [c.codec_name, c.format_desc, c.extensions, c.mime_type] {
            total = (total + 1) & !1;
            total += (s.encode_utf16().count() + 1) * 2;
        }
        total += c.sig_pattern.len();
        total += c.sig_mask.len();
    }
    total
}

unsafe fn push_wide_into(base: *mut u8, tail: &mut usize, s: &str) -> *const u16 {
    *tail = (*tail + 1) & !1;
    let ptr = base.add(*tail) as *mut u16;
    let mut idx = 0usize;
    for u in s.encode_utf16().chain(std::iter::once(0u16)) {
        ptr.add(idx).write_unaligned(u);
        idx += 1;
    }
    *tail += idx * 2;
    ptr as *const u16
}

unsafe fn push_bytes_into(base: *mut u8, tail: &mut usize, bytes: &[u8]) -> *const u8 {
    let ptr = base.add(*tail);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    *tail += bytes.len();
    ptr as *const u8
}

unsafe fn write_codec_list(
    codecs: &[CodecDesc],
    num: u32,
    size: u32,
    buf: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let count = codecs.len();
    if (num as usize) != count {
        return STATUS_INVALID_PARAMETER;
    }
    let needed = codec_list_buffer_size(codecs);
    if (size as usize) < needed {
        return STATUS_INSUFFICIENT_BUFFER;
    }

    let base = buf as *mut u8;
    if !guest_buffer(base, needed, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut tail = count * std::mem::size_of::<ImageCodecInfo>();

    for (i, c) in codecs.iter().enumerate() {
        let codec_name = push_wide_into(base, &mut tail, c.codec_name);
        let format_description = push_wide_into(base, &mut tail, c.format_desc);
        let filename_extension = push_wide_into(base, &mut tail, c.extensions);
        let mime_type = push_wide_into(base, &mut tail, c.mime_type);
        let sig_pattern = push_bytes_into(base, &mut tail, c.sig_pattern);
        let sig_mask = push_bytes_into(base, &mut tail, c.sig_mask);

        let info = ImageCodecInfo {
            clsid: c.clsid,
            format_id: c.format_id,
            codec_name,
            dll_name: std::ptr::null(),
            format_description,
            filename_extension,
            mime_type,
            flags: match c.format_id {
                metafile::FORMAT_EMF | metafile::FORMAT_WMF => 0x0001_000a, // vector decoder
                frames::ICON => 0x0001_0006, // bitmap decoder
                _ => CODEC_FLAGS_BUILTIN_RW,
            },
            version: 1,
            sig_count: c.sig_count,
            sig_size: c.sig_size,
            sig_pattern,
            sig_mask,
        };
        let slot = (base as *mut ImageCodecInfo).add(i);
        slot.write_unaligned(info);
    }
    debug_assert_eq!(tail, needed);

    STATUS_OK
}

// ============================================================================
// Global State: Startup Tokens & GpImage Table
// ============================================================================

static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(0x4750_0001);
static NEXT_HOOK_TOKEN: AtomicUsize = AtomicUsize::new(0x4750_8001);
static NEXT_IMAGE: AtomicUsize = AtomicUsize::new(0x4751_0000);
static NEXT_MATRIX: AtomicUsize = AtomicUsize::new(0x4752_0000);
static NEXT_BRUSH: AtomicUsize = AtomicUsize::new(0x4753_0000);
static NEXT_PEN: AtomicUsize = AtomicUsize::new(0x4754_0000);
static NEXT_GRAPHICS: AtomicUsize = AtomicUsize::new(0x4755_0000);

fn startup_tokens() -> &'static Mutex<HashSet<usize>> {
    static TOKENS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    TOKENS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_initialized() -> bool {
    !startup_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

fn default_image_flags(fmt: PixelFormat) -> u32 {
    // Raw scan0 bitmaps carry format flags only. Decoder-supplied images
    // additionally identify a color space and real dimensions.
    let mut f = 0;
    if indexed::is_indexed(fmt) || matches!(
        fmt,
        PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB | PIXEL_FORMAT_16BPP_ARGB1555
            | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB
    ) {
        f |= IMAGE_FLAGS_HAS_ALPHA;
    }
    f
}

#[derive(Clone)]
enum PixelBacking {
    /// GDI+-owned top-down pixel buffer in native `pixel_format` with 4-byte-aligned `stride`.
    Owned { bytes: Vec<u8>, stride: usize },
    /// Live caller-owned `scan0` buffer (`stride` may be negative for bottom-up scanlines).
    /// Read via `crate::crash::safe_read` so invalid/freed pointers fail honestly instead of faulting.
    External { scan0: usize, stride: isize },
}

struct BitmapLockState {
    mode: u32,
    rect: GpRect,
    /// Owned staging buffer kept alive at a stable address until `GdipBitmapUnlockBits`.
    staging: Option<Box<[u8]>>,
    direct: bool,
}

struct GpImageObj {
    width: u32,
    height: u32,
    format: PixelFormat,
    raw_format: [u8; 16],
    xres: f32,
    yres: f32,
    flags: u32,
    backing: PixelBacking,
    palette: palette::Palette,
    frames: frames::Frames,
    properties: properties::Properties,
    lock_state: Option<BitmapLockState>,
}

impl GpImageObj {
    fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        raw_format: [u8; 16],
        backing: PixelBacking,
    ) -> Self {
        Self {
            width,
            height,
            format,
            raw_format,
            xres: 96.0,
            yres: 96.0,
            flags: default_image_flags(format),
            backing,
            palette: palette::Palette::for_format(format),
            frames: frames::Frames::default(),
            properties: properties::Properties::default(),
            lock_state: None,
        }
    }

    fn clone_unlocked(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            format: self.format,
            raw_format: self.raw_format,
            xres: self.xres,
            yres: self.yres,
            flags: self.flags,
            backing: self.backing.clone(),
            palette: self.palette.clone(),
            frames: self.frames.clone(),
            properties: self.properties.clone(),
            lock_state: None,
        }
    }
}

fn images() -> &'static Mutex<HashMap<usize, Arc<Mutex<GpImageObj>>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Arc<Mutex<GpImageObj>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_image(img: GpImageObj) -> usize {
    let h = NEXT_IMAGE.fetch_add(8, Ordering::Relaxed);
    images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, Arc::new(Mutex::new(img)));
    h
}

fn get_image(handle: *mut c_void) -> Option<Arc<Mutex<GpImageObj>>> {
    if handle.is_null() {
        return None;
    }
    images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
}

// Bitmap accessors must not accept a vector image. Metadata access is shared
// instead, and takes a snapshot before returning pointers to guest code.
// Wine 12.0-rc2 dlls/gdiplus/image.c (C) 2007 Google (Evan Stade) and the
// Wine authors, LGPL-2.1-or-later.
struct ImageInfo {
    kind: u32,
    format: PixelFormat,
    raw_format: [u8; 16],
    flags: u32,
    xres: f32,
    yres: f32,
    width: u32,
    height: u32,
    bounds: GpRectF,
    recording: bool,
    frames: u32,
}

fn image_info(handle: *mut c_void) -> Option<ImageInfo> {
    if let Some(entry) = get_image(handle) {
        let img = entry.lock().unwrap_or_else(|e| e.into_inner());
        Some(ImageInfo {
            kind: IMAGE_TYPE_BITMAP,
            format: img.format,
            raw_format: img.raw_format,
            flags: img.flags,
            xres: img.xres,
            yres: img.yres,
            width: img.width,
            height: img.height,
            bounds: GpRectF {
                x: 0.0,
                y: 0.0,
                width: img.width as f32,
                height: img.height as f32,
            },
            recording: false,
            frames: img.frames.count,
        })
    } else {
        let img = metafile::get(handle)?;
        Some(ImageInfo {
            kind: IMAGE_TYPE_METAFILE,
            format: PIXEL_FORMAT_24BPP_RGB,
            raw_format: img.raw_format,
            flags: 0,
            xres: img.xres,
            yres: img.yres,
            width: img.bounds.width as u32,
            height: img.bounds.height as u32,
            bounds: img.bounds,
            recording: img.recorder.is_some(),
            frames: 1,
        })
    }
}

unsafe fn image_property<T: Copy>(
    image: *mut c_void,
    out: *mut T,
    read: impl FnOnce(ImageInfo) -> Option<T>,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(value) = image_info(image).and_then(read) else {
        return STATUS_INVALID_PARAMETER;
    };
    out.write_unaligned(value);
    STATUS_OK
}

// GdipCreateBitmapFrom* shares the decoder with GdipLoadImageFrom*, but
// disposes a decoded metafile and clears the output for this bitmap-only API.
unsafe fn require_bitmap(status: GpStatus, out: *mut *mut c_void) -> GpStatus {
    if status != STATUS_OK {
        return status;
    }
    let image = out.read_unaligned();
    if metafile::dispose(image).is_some() {
        out.write_unaligned(std::ptr::null_mut());
        return STATUS_GENERIC_ERROR;
    }
    STATUS_OK
}

fn matrices() -> &'static Mutex<HashMap<usize, [f32; 6]>> {
    static MAP: OnceLock<Mutex<HashMap<usize, [f32; 6]>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_matrix(m: [f32; 6]) -> usize {
    let h = NEXT_MATRIX.fetch_add(8, Ordering::Relaxed);
    matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, m);
    h
}

fn brushes() -> &'static Mutex<HashMap<usize, GpBrushObj>> {
    static MAP: OnceLock<Mutex<HashMap<usize, GpBrushObj>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
struct GpPenObj {
    brush: GpBrushObj,
    width: f32,
    unit: u32,
    line_caps: [u32; 2],
    custom: [Option<geometry::LineCap>; 2],
    miter: f32,
    join: u32,
    alignment: u32,
    dash_style: u32,
    dash_cap: u32,
    dash_offset: f32,
    dashes: Vec<f32>,
    compound: Vec<f32>,
    transform: [f32; 6],
}

fn pens() -> &'static Mutex<HashMap<usize, GpPenObj>> {
    static MAP: OnceLock<Mutex<HashMap<usize, GpPenObj>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
enum GraphicsTarget {
    Image(Arc<Mutex<GpImageObj>>),
    Hdc(usize),
    Recording(Arc<Mutex<recording::Recorder>>),
}

// Only surfaces can be rasterized directly. A recording target must
// receive the drawing command before sampling or clipping in device space.
enum RasterTarget<'a> {
    Image(&'a Arc<Mutex<GpImageObj>>),
    Hdc(&'a usize),
}

impl GraphicsTarget {
    fn raster(&self) -> Option<RasterTarget<'_>> {
        match self {
            Self::Image(image) => Some(RasterTarget::Image(image)),
            Self::Hdc(hdc) => Some(RasterTarget::Hdc(hdc)),
            Self::Recording(_) => None,
        }
    }
}

struct GpGraphicsObj {
    target: GraphicsTarget,
    window: Option<usize>,
    dc: Option<device::Lease>,
    state: state::GraphicsState,
    saved: Vec<(bool, state::GraphicsState)>,
    dpi_x: f32,
    dpi_y: f32,
}

fn graphics_table() -> &'static Mutex<HashMap<usize, Arc<Mutex<GpGraphicsObj>>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Arc<Mutex<GpGraphicsObj>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_graphics(g: GpGraphicsObj) -> usize {
    let h = NEXT_GRAPHICS.fetch_add(8, Ordering::Relaxed);
    graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, Arc::new(Mutex::new(g)));
    h
}

fn get_graphics(handle: *mut c_void) -> Option<Arc<Mutex<GpGraphicsObj>>> {
    if handle.is_null() {
        return None;
    }
    graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
}

// ============================================================================
// Pixel Decoding / Encoding Helpers
// ============================================================================

/// Read a single scanline `y` (`0 <= y < height`) into `out` (`row_bytes` bytes).
fn read_scanline(img: &GpImageObj, y: u32, row_bytes: usize, out: &mut [u8]) -> bool {
    if y >= img.height || out.len() < row_bytes {
        return false;
    }
    match &img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let Some(off) = (y as usize).checked_mul(*stride) else {
                return false;
            };
            let Some(end) = off.checked_add(row_bytes) else {
                return false;
            };
            if end > bytes.len() {
                return false;
            }
            out[..row_bytes].copy_from_slice(&bytes[off..end]);
            true
        }
        PixelBacking::External { scan0, stride } => {
            let delta = (y as i128) * (*stride as i128);
            let addr_i128 = (*scan0 as i128) + delta;
            let Ok(addr) = u64::try_from(addr_i128) else {
                return false;
            };
            crate::crash::safe_read(addr, &mut out[..row_bytes])
        }
    }
}

/// Convert one scanline in `format` into top-down `[R, G, B, A]` pixels.
fn decode_scanline_to_rgba(img: &GpImageObj, row: &[u8], dst: &mut [u8]) -> bool {
    let fmt = img.format;
    let w = img.width as usize;
    if dst.len() < w * 4 {
        return false;
    }
    match fmt {
        PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB => {
            if row.len() < w * 4 {
                return false;
            }
            for x in 0..w {
                let s = x * 4;
                dst[s] = row[s + 2]; // R
                dst[s + 1] = row[s + 1]; // G
                dst[s + 2] = row[s]; // B
                dst[s + 3] = row[s + 3]; // A
            }
            true
        }
        PIXEL_FORMAT_32BPP_RGB => {
            if row.len() < w * 4 {
                return false;
            }
            for x in 0..w {
                let s = x * 4;
                dst[s] = row[s + 2]; // R
                dst[s + 1] = row[s + 1]; // G
                dst[s + 2] = row[s]; // B
                dst[s + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_24BPP_RGB => {
            if row.len() < w * 3 {
                return false;
            }
            for x in 0..w {
                let s = x * 3;
                let d = x * 4;
                dst[d] = row[s + 2]; // R
                dst[d + 1] = row[s + 1]; // G
                dst[d + 2] = row[s]; // B
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 11) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x3F) * 255 + 31) / 63) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = if (v & 0x8000) != 0 { 0xFF } else { 0 };
            }
            true
        }
        PIXEL_FORMAT_1BPP_INDEXED | PIXEL_FORMAT_4BPP_INDEXED | PIXEL_FORMAT_8BPP_INDEXED
        | PIXEL_FORMAT_16BPP_GRAYSCALE | PIXEL_FORMAT_32BPP_CMYK
        | PIXEL_FORMAT_48BPP_RGB | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => {
            for x in 0..w {
                let Some(color) = decode_image_pixel(img, row, x) else {
                    return false;
                };
                let [a, r, g, b] = color.to_be_bytes();
                dst[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, a]);
            }
            true
        }
        _ => false,
    }
}

/// Convert `img` into a contiguous top-down RGBA8 buffer for Apple CoreGraphics/ImageIO.
fn materialize_rgba(img: &GpImageObj) -> Option<Vec<u8>> {
    let bpp = pixel_format_bpp(img.format)?;
    let row_bytes = min_row_bytes(img.width, bpp)?;
    let rgba_stride = (img.width as usize).checked_mul(4)?;
    let total = rgba_stride.checked_mul(img.height as usize)?;
    if total > MAX_OWNED_BYTES {
        return None;
    }
    let mut out = vec![0u8; total];
    let mut src_row = vec![0u8; row_bytes];
    for y in 0..img.height {
        if !read_scanline(img, y, row_bytes, &mut src_row) {
            return None;
        }
        let dst_off = (y as usize) * rgba_stride;
        if !decode_scanline_to_rgba(
            img,
            &src_row,
            &mut out[dst_off..dst_off + rgba_stride],
        ) {
            return None;
        }
    }
    Some(out)
}

/// Read a single pixel at `(x, y)` in O(1) with zero heap allocations and convert
/// `PixelFormat32bppPARGB` from premultiplied storage back to straight `ARGB`.
fn read_pixel_argb(img: &GpImageObj, x: u32, y: u32) -> Option<u32> {
    if x >= img.width || y >= img.height {
        return None;
    }
    let ux = x as usize;
    let bpp = pixel_format_bpp(img.format)? as usize;
    let byte_off = ux.checked_mul(bpp)? / 8;
    let byte_len = bpp.div_ceil(8);
    let mut raw = [0u8; 8];
    match &img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let off = (y as usize).checked_mul(*stride)?.checked_add(byte_off)?;
            let end = off.checked_add(byte_len)?;
            if end > bytes.len() {
                return None;
            }
            raw[..byte_len].copy_from_slice(&bytes[off..end]);
        }
        PixelBacking::External { scan0, stride } => {
            let delta = (y as i128) * (*stride as i128) + (byte_off as i128);
            let addr = u64::try_from((*scan0 as i128) + delta).ok()?;
            if !crate::crash::safe_read(addr, &mut raw[..byte_len]) {
                return None;
            }
        }
    }

    // Only the addressed byte was copied for sub-byte indices.
    let sub_x = match img.format {
        PIXEL_FORMAT_1BPP_INDEXED => ux % 8,
        PIXEL_FORMAT_4BPP_INDEXED => ux % 2,
        _ => 0,
    };
    decode_image_pixel(img, &raw[..byte_len], sub_x)
}

fn write_pixel_argb(img: &mut GpImageObj, x: u32, y: u32, argb: u32) -> bool {
    if x >= img.width || y >= img.height {
        return false;
    }
    if indexed::is_indexed(img.format) {
        if img.palette.entries.is_empty() {
            return false;
        }
        let index = img.palette.nearest(argb);
        return indexed::write_index(img, x as usize, y as usize, index as u8);
    }
    match &mut img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let Some(off) = (y as usize).checked_mul(*stride) else {
                return false;
            };
            let Some(end) = off.checked_add(*stride) else {
                return false;
            };
            if end > bytes.len() {
                return false;
            }
            encode_image_pixel(img.format, &img.palette, &mut bytes[off..end], x as usize, argb)
        }
        PixelBacking::External { .. } => {
            let Some(bpp) = pixel_format_bpp(img.format) else {
                return false;
            };
            let px_bytes = (bpp / 8) as usize;
            let mut pixel = [0u8; 8];
            let Some(bytes) = pixel.get_mut(..px_bytes) else { return false };
            encode_pixel_to_row(img.format, bytes, 0, argb)
                && pixels::write_span(img, y, x as usize * px_bytes, bytes)
        }
    }
}

// ============================================================================
// Apple CoreGraphics + ImageIO Codec Backend (macOS & iOS)
// ============================================================================

struct EncodingFrame {
    width: u32,
    height: u32,
    format: PixelFormat,
    rgba: Vec<u8>,
    xres: f32,
    yres: f32,
    properties: properties::Properties,
}

/// Encode a tightly packed, straight RGBA8 surface from another runtime
/// module. No GDI+ handle, startup token, or filesystem access is involved.
pub(super) fn encode_rgba8(width: u32, height: u32, rgba: Vec<u8>, gif: bool) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return None;
    }
    let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if len != rgba.len() || len > MAX_OWNED_BYTES {
        return None;
    }
    let id = if gif { CLSID_GIF_CODEC } else { CLSID_TIFF_CODEC };
    let codec = BUILTIN_CODECS.iter().find(|codec| codec.clsid == id)?;
    let frame = EncodingFrame {
        width,
        height,
        format: PIXEL_FORMAT_32BPP_ARGB,
        rgba,
        xres: 96.0,
        yres: 96.0,
        properties: properties::Properties::default(),
    };
    save::encode(&[frame], codec, None).ok()
}

fn encoding_frame(image: *mut c_void) -> Result<EncodingFrame, GpStatus> {
    let Some(entry) = get_image(image) else {
        return image_ops::rasterize(image);
    };
    let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if obj.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let rgba = materialize_rgba(&obj).ok_or(STATUS_GENERIC_ERROR)?;
    Ok(EncodingFrame {
        width: obj.width,
        height: obj.height,
        format: obj.format,
        rgba,
        xres: obj.xres,
        yres: obj.yres,
        properties: obj.properties.clone(),
    })
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_imageio {
    use super::*;

    struct CfGuard(*const c_void);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct CgColorSpaceGuard(*mut c_void);
    impl Drop for CgColorSpaceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGColorSpaceRelease(self.0) };
            }
        }
    }

    struct CgDataProviderGuard(*mut c_void);
    impl Drop for CgDataProviderGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGDataProviderRelease(self.0) };
            }
        }
    }

    struct CgImageGuard(*mut c_void);
    impl Drop for CgImageGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGImageRelease(self.0) };
            }
        }
    }

    struct CgContextGuard(*mut c_void);
    impl Drop for CgContextGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGContextRelease(self.0) };
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        fn CFRelease(cf: *const c_void);
        fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
        fn CFDataCreateMutable(alloc: *const c_void, cap: isize) -> *mut c_void;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const std::ffi::c_char,
            enc: u32,
        ) -> *const c_void;
        fn CFStringGetCString(
            s: *const c_void,
            buf: *mut u8,
            buf_size: isize,
            enc: u32,
        ) -> u8;
        fn CFGetTypeID(object: *const c_void) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: *const c_void, ty: isize, value: *mut c_void) -> u8;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFNumberCreate(
            alloc: *const c_void,
            ty: isize,
            value_ptr: *const c_void,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            alloc: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> *const c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceCreateDeviceGray() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGDataProviderCreateWithCFData(data: *const c_void) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
            provider: *mut c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> *mut c_void;
        fn CGImageGetWidth(img: *mut c_void) -> usize;
        fn CGImageGetHeight(img: *mut c_void) -> usize;
        fn CGImageGetAlphaInfo(img: *mut c_void) -> u32;
        fn CGImageGetColorSpace(img: *mut c_void) -> *const c_void;
        fn CGColorSpaceGetModel(space: *const c_void) -> i32;
        fn CGImageRelease(img: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: *mut c_void);
        fn CGContextRelease(c: *mut c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageDestinationLossyCompressionQuality: *const c_void;
        static kCGImagePropertyDPIWidth: *const c_void;
        static kCGImagePropertyDPIHeight: *const c_void;
        static kCGImagePropertyTIFFDictionary: *const c_void;
        static kCGImagePropertyTIFFCompression: *const c_void;
        fn CGImageSourceCopyPropertiesAtIndex(
            source: *mut c_void, index: usize, opts: *const c_void,
        ) -> *const c_void;
        fn CGImageDestinationAddImage(dest: *mut c_void, img: *mut c_void, props: *const c_void);
        fn CGImageDestinationFinalize(dest: *mut c_void) -> bool;
        fn CGImageSourceCreateWithData(data: *const c_void, opts: *const c_void) -> *mut c_void;
        fn CGImageSourceGetType(isrc: *mut c_void) -> *const c_void;
        fn CGImageSourceGetCount(isrc: *mut c_void) -> usize;
        fn CGImageDestinationCreateWithData(
            data: *mut c_void,
            ty: *const c_void,
            count: usize,
            opts: *const c_void,
        ) -> *mut c_void;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *mut c_void,
            index: usize,
            opts: *const c_void,
        ) -> *mut c_void;
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

    // CGImageAlphaInfo values.
    const K_CG_IMAGE_ALPHA_NONE: u32 = 0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
    const K_CG_IMAGE_ALPHA_LAST: u32 = 3;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;
    const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;

    fn cg_frame(frame: &EncodingFrame, codec: &CodecDesc, fax: bool) -> Option<CgImageGuard> {
        let (width, height, rgba, src_format) = (frame.width, frame.height, &frame.rgba, frame.format);
        let Some(row_bytes) = (width as usize).checked_mul(4) else {
            return None;
        };
        let Some(expected) = row_bytes.checked_mul(height as usize) else {
            return None;
        };
        if rgba.len() < expected {
            return None;
        }
        // Choose the exact CGImageAlphaInfo matching the source pixel format and target codec.
        // When dropping alpha for non-alpha codecs (BMP/JPEG), unpremultiply PARGB so
        // equivalent ARGB and PARGB bitmaps produce identical RGB output.
        let normalized_buf;
        let (pixel_slice, alpha_info) = if fax {
            let packed = (width as usize).div_ceil(8);
            let mut data = vec![0u8; packed * height as usize];
            for (src, dst) in rgba.chunks_exact(row_bytes).zip(data.chunks_exact_mut(packed)) {
                for (x, pixel) in src.chunks_exact(4).enumerate() {
                    if pixel[0] != 0 { dst[x / 8] |= 0x80 >> (x % 8); }
                }
            }
            normalized_buf = data;
            (normalized_buf.as_slice(), K_CG_IMAGE_ALPHA_NONE)
        } else if !codec.supports_alpha {
            if src_format == PIXEL_FORMAT_32BPP_PARGB {
                let mut unpremul = rgba[..expected].to_vec();
                for px in unpremul.chunks_exact_mut(4) {
                    let a = px[3] as u32;
                    if a == 0 {
                        px[0] = 0;
                        px[1] = 0;
                        px[2] = 0;
                    } else if a < 255 {
                        px[0] = (((px[0] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[1] = (((px[1] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[2] = (((px[2] as u32) * 255 + a / 2) / a).min(255) as u8;
                    }
                    px[3] = 0xFF;
                }
                normalized_buf = unpremul;
                (normalized_buf.as_slice(), K_CG_IMAGE_ALPHA_NONE_SKIP_LAST)
            } else {
                (&rgba[..expected], K_CG_IMAGE_ALPHA_NONE_SKIP_LAST)
            }
        } else {
            let info = match src_format {
                PIXEL_FORMAT_32BPP_PARGB => K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
                PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_16BPP_ARGB1555 | PIXEL_FORMAT_1BPP_INDEXED
                | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB
                | PIXEL_FORMAT_4BPP_INDEXED | PIXEL_FORMAT_8BPP_INDEXED => K_CG_IMAGE_ALPHA_LAST,
                _ => K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
            };
            (&rgba[..expected], info)
        };

        unsafe {
            let cf_data = CfGuard(CFDataCreate(
                std::ptr::null(),
                pixel_slice.as_ptr(),
                pixel_slice.len() as isize,
            ));
            if cf_data.0.is_null() {
                return None;
            }
            let provider = CgDataProviderGuard(CGDataProviderCreateWithCFData(cf_data.0));
            if provider.0.is_null() {
                return None;
            }
            let cs = CgColorSpaceGuard(if fax { CGColorSpaceCreateDeviceGray() } else { CGColorSpaceCreateDeviceRGB() });
            if cs.0.is_null() {
                return None;
            }
            let cg_img = CgImageGuard(CGImageCreate(
                width as usize,
                height as usize,
                if fax { 1 } else { 8 },
                if fax { 1 } else { 32 },
                if fax { (width as usize).div_ceil(8) } else { row_bytes },
                cs.0,
                alpha_info,
                provider.0,
                std::ptr::null(),
                false,
                0,
            ));
            if cg_img.0.is_null() {
                return None;
            }
            Some(cg_img)
        }
    }

    unsafe fn image_properties(frame: &EncodingFrame, setting: Option<save::Setting>) -> Option<CfGuard> {
        let number = |n: f64| {
            let data = CFNumberCreate(
                std::ptr::null(), K_CF_NUMBER_FLOAT64_TYPE, (&n as *const f64).cast(),
            );
            (!data.is_null()).then_some(CfGuard(data))
        };
        let x = number(f64::from(frame.xres))?;
        let y = number(f64::from(frame.yres))?;
        let (option_key, option) = match setting {
            Some(save::Setting::Quality(value)) => (
                kCGImageDestinationLossyCompressionQuality, Some(number(value)?)
            ),
            Some(save::Setting::Tiff(value)) => {
                let value = i32::from(value);
                let compression = CfGuard(CFNumberCreate(
                    std::ptr::null(), 3, (&value as *const i32).cast(), // kCFNumberSInt32Type
                ));
                if compression.0.is_null() { return None; }
                let key = kCGImagePropertyTIFFCompression;
                let tiff = CfGuard(CFDictionaryCreate(
                    std::ptr::null(), &key, &compression.0, 1,
                    &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks,
                ));
                if tiff.0.is_null() { return None; }
                (kCGImagePropertyTIFFDictionary, Some(tiff))
            }
            None => (std::ptr::null(), None),
        };
        let keys = [kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight, option_key];
        let values = [x.0, y.0, option.as_ref().map_or(std::ptr::null(), |v| v.0)];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            if option.is_some() { 3 } else { 2 },
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        (!dict.is_null()).then_some(CfGuard(dict))
    }

    unsafe fn image_dpi(source: *mut c_void, index: usize) -> [f32; 2] {
        let dict = CfGuard(CGImageSourceCopyPropertiesAtIndex(source, index, std::ptr::null()));
        if dict.0.is_null() {
            return [96.0; 2];
        }
        [kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight].map(|key| {
            let value = CFDictionaryGetValue(dict.0, key);
            let mut number = 0.0f64;
            if !value.is_null()
                && CFGetTypeID(value) == CFNumberGetTypeID()
                && CFNumberGetValue(value, K_CF_NUMBER_FLOAT64_TYPE, (&mut number as *mut f64).cast()) != 0
            {
                let dpi = number as f32;
                if dpi.is_finite() && dpi > 0.0 {
                    return dpi;
                }
            }
            96.0
        })
    }

    pub(super) fn encode_frames(
        out: &mut Vec<u8>,
        frames: &[EncodingFrame],
        codec: &CodecDesc,
        setting: Option<save::Setting>,
    ) -> bool {
        let Some(uti) = codec.encoder_uti else { return false };
        if frames.is_empty() {
            return false;
        }
        unsafe {
            let destination = CfGuard(CFDataCreateMutable(std::ptr::null(), 0).cast_const());
            if destination.0.is_null() {
                return false;
            }
            let ty = CfGuard(CFStringCreateWithCString(
                std::ptr::null(),
                uti.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ));
            if ty.0.is_null() {
                return false;
            }
            let dest = CfGuard(CGImageDestinationCreateWithData(
                destination.0.cast_mut(), ty.0, frames.len(), std::ptr::null(),
            ).cast_const());
            if dest.0.is_null() {
                return false;
            }

            for frame in frames {
                let fax = matches!(setting, Some(save::Setting::Tiff(3 | 4)));
                let Some(cg_img) = cg_frame(frame, codec, fax) else { return false };
                let Some(props) = image_properties(frame, setting) else { return false };
                CGImageDestinationAddImage(dest.0.cast_mut(), cg_img.0, props.0);
            }
            if !CGImageDestinationFinalize(dest.0.cast_mut()) {
                return false;
            }
            let Ok(len) = usize::try_from(CFDataGetLength(destination.0)) else { return false };
            let ptr = CFDataGetBytePtr(destination.0);
            if len == 0 || len > MAX_OWNED_BYTES || ptr.is_null() || out.try_reserve_exact(len).is_err() {
                return false;
            }
            out.extend_from_slice(std::slice::from_raw_parts(ptr, len));
            true
        }
    }

    pub(super) struct DecodedFrame {
        pub(super) width: u32,
        pub(super) height: u32,
        pub(super) format: PixelFormat,
        pub(super) raw_format: [u8; 16],
        pub(super) pixels: Vec<u8>,
        pub(super) count: u32,
        pub(super) dpi: [f32; 2],
        pub(super) grayscale: bool,
        pub(super) indices: Option<Vec<u8>>,
    }

    pub(super) fn decode_frame(bytes: &[u8], index: u32) -> Option<DecodedFrame> {
        if bytes.is_empty() {
            return None;
        }
        unsafe {
            let cf_data = CfGuard(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
            ));
            if cf_data.0.is_null() {
                return None;
            }
            let src = CfGuard(CGImageSourceCreateWithData(cf_data.0, std::ptr::null()) as *const c_void);
            if src.0.is_null() {
                return None;
            }

            // Detect container ImageFormat GUID from ImageIO UTI.
            let mut raw_format = IMAGE_FORMAT_MEMORY_BMP;
            let uti_ref = CGImageSourceGetType(src.0 as *mut c_void);
            if !uti_ref.is_null() {
                let mut uti_buf = [0u8; 64];
                if CFStringGetCString(
                    uti_ref,
                    uti_buf.as_mut_ptr(),
                    uti_buf.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                ) != 0
                {
                    let end = uti_buf.iter().position(|&b| b == 0).unwrap_or(uti_buf.len());
                    if let Ok(uti_str) = std::str::from_utf8(&uti_buf[..end]) {
                        raw_format = match uti_str {
                            "public.png" => IMAGE_FORMAT_PNG,
                            "public.jpeg" => IMAGE_FORMAT_JPEG,
                            "com.microsoft.bmp" => IMAGE_FORMAT_BMP,
                            "com.compuserve.gif" => IMAGE_FORMAT_GIF,
                            "public.tiff" => IMAGE_FORMAT_TIFF,
                            "com.microsoft.ico" => frames::ICON,
                            _ => IMAGE_FORMAT_MEMORY_BMP,
                        };
                    }
                }
            }

            let count = u32::try_from(CGImageSourceGetCount(src.0.cast_mut())).ok()?;
            if index >= count {
                return None;
            }
            let cg_img = CgImageGuard(CGImageSourceCreateImageAtIndex(
                src.0.cast_mut(),
                index as usize,
                std::ptr::null(),
            ));
            if cg_img.0.is_null() {
                return None;
            }
            let w_sz = CGImageGetWidth(cg_img.0);
            let h_sz = CGImageGetHeight(cg_img.0);
            if w_sz == 0 || h_sz == 0 || w_sz > MAX_IMAGE_DIM as usize || h_sz > MAX_IMAGE_DIM as usize {
                return None;
            }
            let width = w_sz as u32;
            let height = h_sz as u32;
            let stride = w_sz.checked_mul(4)?;
            let total = stride.checked_mul(h_sz)?;
            if total > MAX_OWNED_BYTES {
                return None;
            }

            let alpha_info = CGImageGetAlphaInfo(cg_img.0);
            let has_alpha = !matches!(
                alpha_info,
                K_CG_IMAGE_ALPHA_NONE
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_LAST
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST
            );

            // Render into BGRA32 premultiplied buffer (matches Windows BGRA channel order).
            let mut bgra = vec![0u8; total];
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return None;
            }
            let ctx = CgContextGuard(CGBitmapContextCreate(
                bgra.as_mut_ptr() as *mut c_void,
                w_sz,
                h_sz,
                8,
                stride,
                cs.0,
                K_CG_BITMAP_BYTE_ORDER_32_LITTLE | K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST,
            ));
            if ctx.0.is_null() {
                return None;
            }
            CGContextDrawImage(
                ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w_sz as f64,
                        height: h_sz as f64,
                    },
                },
                cg_img.0,
            );

            let fmt = if has_alpha {
                // Unpremultiply BGRA -> straight PixelFormat32bppARGB.
                for px in bgra.chunks_exact_mut(4) {
                    let a = px[3] as u32;
                    if a == 0 {
                        px[0] = 0;
                        px[1] = 0;
                        px[2] = 0;
                    } else if a < 255 {
                        px[0] = (((px[0] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[1] = (((px[1] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[2] = (((px[2] as u32) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
                PIXEL_FORMAT_32BPP_ARGB
            } else {
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 0xFF;
                }
                PIXEL_FORMAT_32BPP_RGB
            };

            let space = CGImageGetColorSpace(cg_img.0);
            Some(DecodedFrame {
                width,
                height,
                format: fmt,
                raw_format,
                pixels: bgra,
                count,
                dpi: image_dpi(src.0.cast_mut(), index as usize),
                grayscale: !space.is_null() && CGColorSpaceGetModel(space) == 0,
                indices: if raw_format == IMAGE_FORMAT_TIFF {
                    palette::tiff_indices(cg_img.0, w_sz, h_sz)
                } else {
                    None
                },
            })
        }
    }
}

// ============================================================================
// Exported GDI+ Flat API (`gdiplus.dll`)
// ============================================================================

/// `GpStatus GdiplusNotificationHook(ULONG_PTR *token)`.
pub unsafe extern "win64" fn GdiplusNotificationHook(token: *mut usize) -> GpStatus {
    if !guest_buffer(token, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let id = NEXT_HOOK_TOKEN.fetch_add(1, Ordering::Relaxed);
    token.write_unaligned(id);
    STATUS_OK
}

/// `void GdiplusNotificationUnhook(ULONG_PTR token)`.
pub unsafe extern "win64" fn GdiplusNotificationUnhook(_token: usize) {}

/// `GpStatus GdiplusStartup(ULONG_PTR *token, const GdiplusStartupInput *input, GdiplusStartupOutput *output)`.
pub unsafe extern "win64" fn GdiplusStartup(
    token: *mut usize,
    input: *const c_void,
    output: *mut c_void,
) -> GpStatus {
    let inp = input.cast::<u8>();
    if !guest_buffer(token, 1, true) || !guest_buffer(inp.cast::<u32>(), 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let version = inp.cast::<u32>().read_unaligned();
    if version != 1 && version != 2 {
        return STATUS_UNSUPPORTED_GDIPLUS_VERSION;
    }
    if !guest_buffer(inp, 20, false)
        || (!output.is_null() && !guest_buffer(output.cast::<usize>(), 2, true))
    {
        return STATUS_INVALID_PARAMETER;
    }
    let suppress_bg: BOOL = inp.add(16).cast::<BOOL>().read_unaligned();
    if suppress_bg != 0 {
        if output.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        // Populate guest-callable NotificationHook / NotificationUnhook pointers when
        // running under the loader, falling back to direct function addresses in unit tests.
        let (hook_addr, unhook_addr) = crate::try_loader()
            .and_then(|l| {
                let h = l.get_module_handle(Some("gdiplus.dll"))?;
                let hook = l.get_proc_address(h, crate::ProcName::Name("GdiplusNotificationHook"))?;
                let unhook =
                    l.get_proc_address(h, crate::ProcName::Name("GdiplusNotificationUnhook"))?;
                Some((hook, unhook))
            })
            .unwrap_or((
                GdiplusNotificationHook as *const () as usize,
                GdiplusNotificationUnhook as *const () as usize,
            ));
        let out_ptr = output as *mut usize;
        out_ptr.write_unaligned(hook_addr);
        out_ptr.add(1).write_unaligned(unhook_addr);
    } else if !output.is_null() {
        let out_ptr = output as *mut usize;
        out_ptr.write_unaligned(0);
        out_ptr.add(1).write_unaligned(0);
    }

    let id = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    startup_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id);
    token.write_unaligned(id);
    STATUS_OK
}

/// `void GdiplusShutdown(ULONG_PTR token)`.
pub unsafe extern "win64" fn GdiplusShutdown(token: usize) {
    if token == 0 {
        return;
    }
    let now_empty = {
        let mut tokens = startup_tokens().lock().unwrap_or_else(|e| e.into_inner());
        tokens.remove(&token) && tokens.is_empty()
    };
    if now_empty {
        retail::clear();
        images().lock().unwrap_or_else(|e| e.into_inner()).clear();
        matrices().lock().unwrap_or_else(|e| e.into_inner()).clear();
        brushes().lock().unwrap_or_else(|e| e.into_inner()).clear();
        pens().lock().unwrap_or_else(|e| e.into_inner()).clear();
        geometry::clear_geometry();
        region::clear();
        abort::clear();
        attributes::clear();
        text::clear();
        fonts::clear();
        effects::clear();
        texture::clear();
        let graphics = std::mem::take(
            &mut *graphics_table().lock().unwrap_or_else(|e| e.into_inner()),
        );
        drop(graphics);
        metafile::clear();
        save::clear();
        directdraw::clear();
    }
}

/// `GpStatus GdipCreateBitmapFromHBITMAP(HBITMAP hbm, HPALETTE hpal, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromHBITMAP(
    hbm: usize,
    _hpal: usize,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(bitmap, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    bitmap.write_unaligned(std::ptr::null_mut());
    let image = match hbitmap::snapshot(hbm) {
        Ok(image) => image,
        Err(status) => return status,
    };
    bitmap.write_unaligned(insert_image(image) as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateBitmapFromScan0(INT width, INT height, INT stride, PixelFormat format, BYTE *scan0, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromScan0(
    width: i32,
    height: i32,
    stride: i32,
    format: PixelFormat,
    scan0: *mut u8,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(bitmap, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    bitmap.write_unaligned(std::ptr::null_mut());
    if width <= 0 || height <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let w = width as u32;
    let h = height as u32;
    if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return STATUS_OUT_OF_MEMORY;
    }
    let Some(bpp) = pixel_format_bpp(format) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(min_row) = min_row_bytes(w, bpp) else {
        return STATUS_INVALID_PARAMETER;
    };

    let backing = if scan0.is_null() {
        let Some(owned_stride) = aligned_stride(w, bpp) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let Some(total) = owned_stride.checked_mul(h as usize) else {
            return STATUS_OUT_OF_MEMORY;
        };
        if total > MAX_OWNED_BYTES {
            return STATUS_OUT_OF_MEMORY;
        }
        PixelBacking::Owned {
            bytes: vec![0u8; total],
            stride: owned_stride,
        }
    } else {
        // A live Gray16 view may alias adjacent rows. Wine 12.0-rc2
        // tests/graphics.c covers both signs of a 12-byte pitch at width 10.
        if stride == 0 || (stride % 4) != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        if (format != PIXEL_FORMAT_16BPP_GRAYSCALE && (stride.unsigned_abs() as usize) < min_row)
            || pixels::bounds(scan0 as usize, stride as isize, h, min_row).is_none()
        {
            return STATUS_INVALID_PARAMETER;
        }
        PixelBacking::External {
            scan0: scan0 as usize,
            stride: stride as isize,
        }
    };

    let handle = insert_image(GpImageObj::new(
        w,
        h,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        backing,
    ));
    bitmap.write_unaligned(handle as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipLoadImageFromFile(GDIPCONST WCHAR *filename, GpImage **image)`.
pub unsafe extern "win64" fn GdipLoadImageFromFile(
    filename: LPCWSTR,
    image: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(image, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    image.write_unaligned(std::ptr::null_mut());
    let Some(name) = streams::filename(filename) else {
        return STATUS_INVALID_PARAMETER;
    };
    let win_path = String::from_utf16_lossy(&name[..name.len() - 1]);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return STATUS_FILE_NOT_FOUND;
    };
    if crate::path::is_host_private_keystore_path(&host_path) {
        return STATUS_ACCESS_DENIED;
    }
    let file = match std::fs::File::open(&host_path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return STATUS_FILE_NOT_FOUND,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return STATUS_ACCESS_DENIED,
        Err(_) => return STATUS_GENERIC_ERROR,
    };

    use std::io::Read;
    let mut bytes = Vec::new();
    if file.take(MAX_OWNED_BYTES as u64 + 1).read_to_end(&mut bytes).is_err() {
        return STATUS_GENERIC_ERROR;
    }
    frames::load(bytes, image)
}

/// `GpStatus GdipCreateBitmapFromFile(GDIPCONST WCHAR *filename, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromFile(
    filename: LPCWSTR,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    require_bitmap(GdipLoadImageFromFile(filename, bitmap), bitmap)
}

/// `GpStatus GdipCloneImage(GpImage *image, GpImage **cloneImage)`.
pub unsafe extern "win64" fn GdipCloneImage(
    image: *mut c_void,
    clone_image: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(clone_image, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    clone_image.write_unaligned(std::ptr::null_mut());
    if image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return metafile::clone_image(image, clone_image);
    };
    // Clone always produces an owned snapshot so disposing or freeing an external scan0 cannot dangle it.
    let owned_obj = {
        let src = entry.lock().unwrap_or_else(|e| e.into_inner());
        match &src.backing {
            PixelBacking::Owned { .. } => src.clone_unlocked(),
            PixelBacking::External { .. } => {
                let Some(bpp) = pixel_format_bpp(src.format) else {
                    return STATUS_INVALID_PARAMETER;
                };
                let Some(row_bytes) = min_row_bytes(src.width, bpp) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                let Some(owned_stride) = aligned_stride(src.width, bpp) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                let Some(total) = owned_stride.checked_mul(src.height as usize) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                if total > MAX_OWNED_BYTES {
                    return STATUS_OUT_OF_MEMORY;
                }
                let mut copy = vec![0u8; total];
                for y in 0..src.height {
                    let off = (y as usize) * owned_stride;
                    if !read_scanline(&src, y, row_bytes, &mut copy[off..off + row_bytes]) {
                        return STATUS_GENERIC_ERROR;
                    }
                }
                let mut cloned = GpImageObj::new(
                    src.width,
                    src.height,
                    src.format,
                    src.raw_format,
                    PixelBacking::Owned {
                        bytes: copy,
                        stride: owned_stride,
                    },
                );
                cloned.xres = src.xres;
                cloned.yres = src.yres;
                cloned.flags = src.flags;
                cloned.palette = src.palette.clone();
                cloned.frames = src.frames.clone();
                cloned.properties = src.properties.clone();
                cloned
            }
        }
    };
    let h = insert_image(owned_obj);
    clone_image.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDisposeImage(GpImage *image)`.
pub unsafe extern "win64" fn GdipDisposeImage(image: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if abort::busy_image(image) {
        return STATUS_OBJECT_BUSY;
    }
    let removed = images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(image as usize))
        .is_some();
    if removed {
        abort::dispose_image(image);
        save::dispose(image);
        directdraw::dispose(image);
        STATUS_OK
    } else {
        let status = metafile::dispose(image).unwrap_or(STATUS_INVALID_PARAMETER);
        if status == STATUS_OK {
            abort::dispose_image(image);
        }
        status
    }
}

/// `GpStatus GdipGetImageWidth(GpImage *image, UINT *width)`.
pub unsafe extern "win64" fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> GpStatus {
    image_property(image, width, |i| (!i.recording).then_some(i.width))
}

/// `GpStatus GdipGetImageHeight(GpImage *image, UINT *height)`.
pub unsafe extern "win64" fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> GpStatus {
    image_property(image, height, |i| (!i.recording).then_some(i.height))
}

/// `GpStatus GdipGetImagePixelFormat(GpImage *image, PixelFormat *format)`.
pub unsafe extern "win64" fn GdipGetImagePixelFormat(
    image: *mut c_void,
    format: *mut PixelFormat,
) -> GpStatus {
    image_property(image, format, |i| Some(i.format))
}

/// `GpStatus GdipGetImageRawFormat(GpImage *image, GUID *format)`.
pub unsafe extern "win64" fn GdipGetImageRawFormat(
    image: *mut c_void,
    format: *mut [u8; 16],
) -> GpStatus {
    image_property(image, format, |i| Some(i.raw_format))
}

/// `GpStatus GdipBitmapGetPixel(GpBitmap *bitmap, INT x, INT y, ARGB *color)`.
pub unsafe extern "win64" fn GdipBitmapGetPixel(
    bitmap: *mut c_void,
    x: i32,
    y: i32,
    color: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || !guest_buffer(color, 1, true) || x < 0 || y < 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let argb = {
        let img = entry.lock().unwrap_or_else(|e| e.into_inner());
        read_pixel_argb(&img, x as u32, y as u32)
    };
    let Some(argb) = argb else {
        return STATUS_INVALID_PARAMETER;
    };
    color.write_unaligned(argb);
    STATUS_OK
}

/// `GpStatus GdipBitmapSetPixel(GpBitmap *bitmap, INT x, INT y, ARGB color)`.
pub unsafe extern "win64" fn GdipBitmapSetPixel(
    bitmap: *mut c_void,
    x: i32,
    y: i32,
    color: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || x < 0 || y < 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let ok = {
        let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
        write_pixel_argb(&mut obj, x as u32, y as u32, color)
    };
    if ok {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGetImageEncodersSize(UINT *numEncoders, UINT *size)`.
pub unsafe extern "win64" fn GdipGetImageEncodersSize(
    num_encoders: *mut u32,
    size: *mut u32,
) -> GpStatus {
    codec_list_size(BUILTIN_CODECS, num_encoders, size)
}

/// `GpStatus GdipGetImageEncoders(UINT numEncoders, UINT size, ImageCodecInfo *encoders)`.
pub unsafe extern "win64" fn GdipGetImageEncoders(
    num_encoders: u32,
    size: u32,
    encoders: *mut c_void,
) -> GpStatus {
    write_codec_list(BUILTIN_CODECS, num_encoders, size, encoders)
}

// Win64 EncoderParameters has an eight-byte header followed by 32-byte
// records, with inline payloads following the last pointer-bearing record.
// Advertise only parameters honored by these encoders.
const ENCODER_LIST_BYTES: u32 = 8 + 32 + 8;
const TIFF_LIST_BYTES: u32 = 8 + 2 * 32 + 4 * (save::TIFF_VALUES.len() as u32 + 1);

unsafe fn encoder_list_bytes(
    image: *mut c_void,
    encoder: *const [u8; 16],
) -> Result<u32, GpStatus> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    if !guest_buffer(encoder, 1, false) || get_image(image).is_none() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let id = encoder.read_unaligned();
    if id == CLSID_JPEG_CODEC {
        Ok(ENCODER_LIST_BYTES)
    } else if id == CLSID_TIFF_CODEC {
        Ok(TIFF_LIST_BYTES)
    } else if BUILTIN_CODECS.iter().any(|codec| codec.clsid == id) {
        Ok(0)
    } else {
        Err(STATUS_UNKNOWN_IMAGE_FORMAT)
    }
}

pub unsafe extern "win64" fn GdipGetEncoderParameterListSize(
    image: *mut c_void,
    encoder: *const [u8; 16],
    size: *mut u32,
) -> GpStatus {
    if !guest_buffer(size, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    match encoder_list_bytes(image, encoder) {
        Ok(bytes) => {
            size.write_unaligned(bytes);
            STATUS_OK
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipGetEncoderParameterList(
    image: *mut c_void,
    encoder: *const [u8; 16],
    size: u32,
    params: *mut c_void,
) -> GpStatus {
    let bytes = match encoder_list_bytes(image, encoder) {
        Ok(n) => n,
        Err(status) => return status,
    };
    if params.is_null() || bytes == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if size < bytes {
        return STATUS_INSUFFICIENT_BUFFER;
    }
    let base = params.cast::<u8>();
    if !guest_buffer(base, bytes as usize, true) {
        return STATUS_INVALID_PARAMETER;
    }
    if bytes == TIFF_LIST_BYTES {
        base.cast::<u64>().write_unaligned(2);
        let mut payload = base.add(72).cast::<u32>();
        for (index, (guid, values)) in [
            (save::COMPRESSION, save::TIFF_VALUES.as_slice()),
            (save::SAVE_FLAG, &[save::MULTI_FRAME][..]),
        ].into_iter().enumerate() {
            let field = base.add(8 + index * 32);
            field.cast::<[u8;16]>().write_unaligned(guid);
            field.add(16).cast::<u32>().write_unaligned(values.len() as u32);
            field.add(20).cast::<u32>().write_unaligned(ENCODER_PARAM_VALUE_TYPE_LONG);
            field.add(24).cast::<*mut u32>().write_unaligned(payload);
            for &value in values {
                payload.write_unaligned(value);
                payload = payload.add(1);
            }
        }
        return STATUS_OK;
    }
    base.cast::<u32>().write_unaligned(1);
    base.add(4).cast::<u32>().write_unaligned(0);
    base.add(8).cast::<[u8; 16]>().write_unaligned(ENCODER_QUALITY_GUID);
    base.add(24).cast::<u32>().write_unaligned(1);
    base.add(28).cast::<u32>().write_unaligned(6); // EncoderParameterValueTypeLongRange
    base.add(32).cast::<*mut u8>().write_unaligned(base.add(40));
    base.add(40).cast::<[u32; 2]>().write_unaligned([0, 100]);
    STATUS_OK
}

/// `GpStatus GdipGetImageDecodersSize(UINT *numDecoders, UINT *size)`.
pub unsafe extern "win64" fn GdipGetImageDecodersSize(
    num_decoders: *mut u32,
    size: *mut u32,
) -> GpStatus {
    codec_list_size(decoders::ALL, num_decoders, size)
}

/// `GpStatus GdipGetImageDecoders(UINT numDecoders, UINT size, ImageCodecInfo *decoders)`.
pub unsafe extern "win64" fn GdipGetImageDecoders(
    num_decoders: u32,
    size: u32,
    decoders: *mut c_void,
) -> GpStatus {
    write_codec_list(decoders::ALL, num_decoders, size, decoders)
}

/// `GpStatus GdipSaveImageToFile(GpImage *image, GDIPCONST WCHAR *filename, GDIPCONST CLSID *clsidEncoder, GDIPCONST EncoderParameters *encoderParams)`.
pub unsafe extern "win64" fn GdipSaveImageToFile(
    image: *mut c_void,
    filename: LPCWSTR,
    clsid_encoder: *const [u8; 16],
    encoder_params: *const c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || !guest_buffer(clsid_encoder, 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let clsid = clsid_encoder.read_unaligned();
    let Some(codec) = BUILTIN_CODECS.iter().find(|c| c.clsid == clsid) else {
        return STATUS_UNKNOWN_IMAGE_FORMAT;
    };
    let Some(name) = streams::filename(filename) else {
        return STATUS_INVALID_PARAMETER;
    };
    let win_path = String::from_utf16_lossy(&name[..name.len() - 1]);
    if win_path.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return STATUS_GENERIC_ERROR;
    };
    if crate::path::is_protected_host_write(&host_path)
        || crate::path::is_host_private_keystore_path(&host_path)
    {
        return STATUS_ACCESS_DENIED;
    }
    if host_path.is_dir() {
        return STATUS_GENERIC_ERROR;
    }
    if let Some(parent) = host_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return STATUS_GENERIC_ERROR;
        }
    }

    save::begin(image, save::Destination::File(&host_path), codec, encoder_params)
        .map_or_else(|s| s, |_| STATUS_OK)
}

// ============================================================================
// GpMatrix Math & Exports (Based on Wine 11.23 dlls/gdiplus/matrix.c)
// ============================================================================

const MATRIX_IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
#[inline]
fn matrix_multiply(left: &[f32; 6], right: &[f32; 6]) -> [f32; 6] {
    [
        left[0] * right[0] + left[1] * right[2],
        left[0] * right[1] + left[1] * right[3],
        left[2] * right[0] + left[3] * right[2],
        left[2] * right[1] + left[3] * right[3],
        left[4] * right[0] + left[5] * right[2] + right[4],
        left[4] * right[1] + left[5] * right[3] + right[5],
    ]
}

#[inline]
fn matrix_det(m: &[f32; 6]) -> f32 {
    m[0] * m[3] - m[1] * m[2]
}

#[inline]
fn matrix_is_invertible_arr(m: &[f32; 6]) -> bool {
    if m[1] == 0.0 && m[2] == 0.0 {
        m[0] != 0.0 && m[3] != 0.0
    } else {
        matrix_det(m).abs() >= 1e-5
    }
}

// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
fn matrix_invert_arr(m: &mut [f32; 6]) -> bool {
    if m[1] == 0.0 && m[2] == 0.0 {
        if m[0] != 0.0 && m[3] != 0.0 {
            m[4] = -m[4] / m[0];
            m[5] = -m[5] / m[3];
            m[0] = 1.0 / m[0];
            m[3] = 1.0 / m[3];
            return true;
        }
        return false;
    }
    let det = matrix_det(m);
    if !(det.abs() >= 1e-5) {
        return false;
    }
    let inv = 1.0 / det;
    let c = *m;
    m[0] = c[3] * inv;
    m[1] = -c[1] * inv;
    m[2] = -c[2] * inv;
    m[3] = c[0] * inv;
    m[4] = (c[2] * c[5] - c[3] * c[4]) * inv;
    m[5] = -(c[0] * c[5] - c[1] * c[4]) * inv;
    true
}

#[inline]
fn matrix_apply_order(cur: &mut [f32; 6], op: &[f32; 6], order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            *cur = matrix_multiply(cur, op);
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            *cur = matrix_multiply(op, cur);
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_translate_arr(m: &mut [f32; 6], dx: f32, dy: f32, order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            m[4] += dx;
            m[5] += dy;
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            m[4] = dx * m[0] + dy * m[2] + m[4];
            m[5] = dx * m[1] + dy * m[3] + m[5];
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_scale_arr(m: &mut [f32; 6], sx: f32, sy: f32, order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            m[0] *= sx;
            m[1] *= sy;
            m[2] *= sx;
            m[3] *= sy;
            m[4] *= sx;
            m[5] *= sy;
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            m[0] *= sx;
            m[1] *= sx;
            m[2] *= sy;
            m[3] *= sy;
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_rotate_arr(m: &mut [f32; 6], angle_deg: f32, order: u32) -> GpStatus {
    let rad = (angle_deg as f64).to_radians();
    let (s, c) = (rad.sin() as f32, rad.cos() as f32);
    let rot = [c, s, -s, c, 0.0, 0.0];
    matrix_apply_order(m, &rot, order)
}

fn matrix_shear_arr(m: &mut [f32; 6], sx: f32, sy: f32, order: u32) -> GpStatus {
    let shear = [1.0, sy, sx, 1.0, 0.0, 0.0];
    matrix_apply_order(m, &shear, order)
}

#[inline]
fn matrix_transform_pt(m: &[f32; 6], x: f32, y: f32) -> (f32, f32) {
    (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
}

/// `GpStatus GdipCreateMatrix(GpMatrix **matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateMatrix(matrix: *mut *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(matrix, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_matrix(MATRIX_IDENTITY);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

unsafe extern "win64" fn gdip_create_matrix2_impl(
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(matrix, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_matrix([m11, m12, m21, m22, dx, dy]);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_create_matrix2_impl(f32, f32, f32, f32, f32, f32, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCreateMatrix2(
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
    matrix: *mut *mut c_void,
) -> GpStatus {
    gdip_create_matrix2_impl(m11, m12, m21, m22, dx, dy, matrix)
}

/// `GpStatus GdipCreateMatrix3(const GpRectF *rect, const GpPointF *dstplg, GpMatrix **matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateMatrix3(
    rect: *const GpRectF,
    dstplg: *const GpPointF,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(rect, 1, false)
        || !guest_buffer(dstplg, 3, false)
        || !guest_buffer(matrix, 1, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let r = rect.read_unaligned();
    if r.width == 0.0 || r.height == 0.0 {
        return STATUS_INVALID_PARAMETER;
    }
    let p0 = dstplg.read_unaligned();
    let p1 = dstplg.add(1).read_unaligned();
    let p2 = dstplg.add(2).read_unaligned();
    let m11 = (p1.x - p0.x) / r.width;
    let m21 = (p2.x - p0.x) / r.height;
    let dx = p0.x - m11 * r.x - m21 * r.y;
    let m12 = (p1.y - p0.y) / r.width;
    let m22 = (p2.y - p0.y) / r.height;
    let dy = p0.y - m12 * r.x - m22 * r.y;
    let h = insert_matrix([m11, m12, m21, m22, dx, dy]);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateMatrix3I(const GpRect *rect, const GpPoint *dstplg, GpMatrix **matrix)`.
pub unsafe extern "win64" fn GdipCreateMatrix3I(
    rect: *const GpRect,
    dstplg: *const GpPoint,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(rect, 1, false)
        || !guest_buffer(dstplg, 3, false)
        || !guest_buffer(matrix, 1, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let r = rect.read_unaligned();
    let rf = GpRectF {
        x: r.x as f32,
        y: r.y as f32,
        width: r.width as f32,
        height: r.height as f32,
    };
    let mut pts = [GpPointF::default(); 3];
    for (i, out_p) in pts.iter_mut().enumerate() {
        let p = dstplg.add(i).read_unaligned();
        out_p.x = p.x as f32;
        out_p.y = p.y as f32;
    }
    GdipCreateMatrix3(&rf, pts.as_ptr(), matrix)
}

/// `GpStatus GdipCloneMatrix(GpMatrix *matrix, GpMatrix **cloneMatrix)`.
pub unsafe extern "win64" fn GdipCloneMatrix(
    matrix: *mut c_void,
    clone_matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || !guest_buffer(clone_matrix, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let h = insert_matrix(m);
    clone_matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDeleteMatrix(GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipDeleteMatrix(matrix: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(matrix as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGetMatrixElements(const GpMatrix *matrix, REAL *matrixOut)`.
pub unsafe extern "win64" fn GdipGetMatrixElements(
    matrix: *const c_void,
    matrix_out: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || !guest_buffer(matrix_out, 6, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for (i, v) in m.iter().enumerate() {
        matrix_out.add(i).write_unaligned(*v);
    }
    STATUS_OK
}

unsafe extern "win64" fn gdip_set_matrix_elements_impl(
    matrix: *mut c_void,
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *m = [m11, m12, m21, m22, dx, dy];
    STATUS_OK
}
crate::win64_bridge!(fn gdip_set_matrix_elements_impl(*mut c_void, f32, f32, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipSetMatrixElements(
    matrix: *mut c_void,
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
) -> GpStatus {
    gdip_set_matrix_elements_impl(matrix, m11, m12, m21, m22, dx, dy)
}

/// `GpStatus GdipMultiplyMatrix(GpMatrix *matrix, const GpMatrix *matrix2, GpMatrixOrder order)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipMultiplyMatrix(
    matrix: *mut c_void,
    matrix2: *const c_void,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || matrix2.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m2) = map.get(&(matrix2 as usize)).copied() else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(m1) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_apply_order(m1, &m2, order)
}

/// `GpStatus GdipInvertMatrix(GpMatrix *matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipInvertMatrix(matrix: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if matrix_invert_arr(m) {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipIsMatrixInvertible(const GpMatrix *matrix, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixInvertible(
    matrix: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || !guest_buffer(result, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if matrix_is_invertible_arr(&m) { 1 } else { 0 });
    STATUS_OK
}

/// `GpStatus GdipIsMatrixEqual(const GpMatrix *matrix, const GpMatrix *matrix2, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixEqual(
    matrix: *const c_void,
    matrix2: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || matrix2.is_null() || !guest_buffer(result, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(m1), Some(m2)) = (map.get(&(matrix as usize)), map.get(&(matrix2 as usize))) else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if m1 == m2 { 1 } else { 0 });
    STATUS_OK
}

/// `GpStatus GdipIsMatrixIdentity(const GpMatrix *matrix, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixIdentity(
    matrix: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || !guest_buffer(result, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if m == MATRIX_IDENTITY { 1 } else { 0 });
    STATUS_OK
}

unsafe extern "win64" fn gdip_translate_matrix_impl(
    matrix: *mut c_void,
    offset_x: f32,
    offset_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_translate_arr(m, offset_x, offset_y, order)
}
crate::win64_bridge!(fn gdip_translate_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipTranslateMatrix(
    matrix: *mut c_void,
    offset_x: f32,
    offset_y: f32,
    order: u32,
) -> GpStatus {
    gdip_translate_matrix_impl(matrix, offset_x, offset_y, order)
}

unsafe extern "win64" fn gdip_scale_matrix_impl(
    matrix: *mut c_void,
    scale_x: f32,
    scale_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_scale_arr(m, scale_x, scale_y, order)
}
crate::win64_bridge!(fn gdip_scale_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipScaleMatrix(
    matrix: *mut c_void,
    scale_x: f32,
    scale_y: f32,
    order: u32,
) -> GpStatus {
    gdip_scale_matrix_impl(matrix, scale_x, scale_y, order)
}

unsafe extern "win64" fn gdip_rotate_matrix_impl(
    matrix: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_rotate_arr(m, angle, order)
}
crate::win64_bridge!(fn gdip_rotate_matrix_impl(*mut c_void, f32, u32) -> GpStatus);

pub unsafe fn GdipRotateMatrix(matrix: *mut c_void, angle: f32, order: u32) -> GpStatus {
    gdip_rotate_matrix_impl(matrix, angle, order)
}

unsafe extern "win64" fn gdip_shear_matrix_impl(
    matrix: *mut c_void,
    shear_x: f32,
    shear_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_shear_arr(m, shear_x, shear_y, order)
}
crate::win64_bridge!(fn gdip_shear_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipShearMatrix(
    matrix: *mut c_void,
    shear_x: f32,
    shear_y: f32,
    order: u32,
) -> GpStatus {
    gdip_shear_matrix_impl(matrix, shear_x, shear_y, order)
}

/// `GpStatus GdipTransformMatrixPoints(GpMatrix *matrix, GpPointF *pts, INT count)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipTransformMatrixPoints(
    matrix: *mut c_void,
    pts: *mut GpPointF,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null()
        || count <= 0
        || !guest_buffer(pts, count as usize, false)
        || !guest_buffer(pts, count as usize, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let (nx, ny) = matrix_transform_pt(&m, p.x, p.y);
        pts.add(i).write_unaligned(GpPointF { x: nx, y: ny });
    }
    STATUS_OK
}

/// `GpStatus GdipTransformMatrixPointsI(GpMatrix *matrix, GpPoint *pts, INT count)`.
pub unsafe extern "win64" fn GdipTransformMatrixPointsI(
    matrix: *mut c_void,
    pts: *mut GpPoint,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null()
        || count <= 0
        || !guest_buffer(pts, count as usize, false)
        || !guest_buffer(pts, count as usize, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let (nx, ny) = matrix_transform_pt(&m, p.x as f32, p.y as f32);
        pts.add(i).write_unaligned(GpPoint {
            x: nx.round() as i32,
            y: ny.round() as i32,
        });
    }
    STATUS_OK
}

/// `GpStatus GdipVectorTransformMatrixPoints(GpMatrix *matrix, GpPointF *pts, INT count)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipVectorTransformMatrixPoints(
    matrix: *mut c_void,
    pts: *mut GpPointF,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null()
        || count <= 0
        || !guest_buffer(pts, count as usize, false)
        || !guest_buffer(pts, count as usize, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        pts.add(i).write_unaligned(GpPointF {
            x: p.x * m[0] + p.y * m[2],
            y: p.x * m[1] + p.y * m[3],
        });
    }
    STATUS_OK
}

/// `GpStatus GdipVectorTransformMatrixPointsI(GpMatrix *matrix, GpPoint *pts, INT count)`.
pub unsafe extern "win64" fn GdipVectorTransformMatrixPointsI(
    matrix: *mut c_void,
    pts: *mut GpPoint,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null()
        || count <= 0
        || !guest_buffer(pts, count as usize, false)
        || !guest_buffer(pts, count as usize, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let x = p.x as f32;
        let y = p.y as f32;
        pts.add(i).write_unaligned(GpPoint {
            x: (x * m[0] + y * m[2]).round() as i32,
            y: (x * m[1] + y * m[3]).round() as i32,
        });
    }
    STATUS_OK
}

// ============================================================================
// Image / Bitmap Queries, LockBits, CreateHBITMAP, RotateFlip, CloneBitmapArea
// (Based on Wine 11.23 dlls/gdiplus/image.c, LGPL-2.1-or-later)
// ============================================================================

fn format_is_writable(fmt: PixelFormat) -> bool {
    matches!(
        fmt,
        PIXEL_FORMAT_32BPP_ARGB
            | PIXEL_FORMAT_32BPP_PARGB
            | PIXEL_FORMAT_48BPP_RGB
            | PIXEL_FORMAT_64BPP_ARGB
            | PIXEL_FORMAT_64BPP_PARGB
            | PIXEL_FORMAT_32BPP_RGB
            | PIXEL_FORMAT_24BPP_RGB
            | PIXEL_FORMAT_16BPP_RGB555
            | PIXEL_FORMAT_16BPP_RGB565
            | PIXEL_FORMAT_16BPP_ARGB1555
            | PIXEL_FORMAT_16BPP_GRAYSCALE
            | PIXEL_FORMAT_32BPP_CMYK
    )
}

fn decode_pixel_from_row(fmt: PixelFormat, row: &[u8], x: usize) -> Option<u32> {
    let (r, g, b, a) = match fmt {
        PIXEL_FORMAT_16BPP_GRAYSCALE => {
            let gray = *row.get(x.checked_mul(2)?.checked_add(1)?)?;
            (gray, gray, gray, 255)
        }
        PIXEL_FORMAT_32BPP_CMYK => {
            let [c, m, y, k] = *row.get(x.checked_mul(4)?..)?.first_chunk::<4>()?;
            // Device CMYK uses the same process-ink model as WIC. K is
            // black coverage, not an alpha sample.
            let value = |ink: u8| ((u32::from(255 - ink) * u32::from(255 - k) + 127) / 255) as u8;
            (value(c), value(m), value(y), 255)
        }
        PIXEL_FORMAT_48BPP_RGB | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => {
            // GDI+ exposes the high byte of each straight 16-bit sample.
            // Undo premultiplication at full precision before narrowing.
            let [b, g, r, a] = convert::read_wide(fmt, row, x)?.map(|v| (v >> 8) as u8);
            (r, g, b, a)
        }
        PIXEL_FORMAT_32BPP_ARGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], row[o + 3])
        }
        PIXEL_FORMAT_32BPP_PARGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            let a = row[o + 3];
            if a == 0 {
                (0, 0, 0, 0)
            } else if a == 255 {
                (row[o + 2], row[o + 1], row[o], 255)
            } else {
                let a32 = a as u32;
                (
                    (((row[o + 2] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    (((row[o + 1] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    (((row[o] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    a,
                )
            }
        }
        PIXEL_FORMAT_32BPP_RGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], 0xFF)
        }
        PIXEL_FORMAT_24BPP_RGB => {
            let o = x.checked_mul(3)?;
            if o + 3 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], 0xFF)
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 11) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x3F) * 255 + 31) / 63) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                if (v & 0x8000) != 0 { 0xFF } else { 0 },
            )
        }
        _ => return None,
    };
    Some(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

fn encode_pixel_to_row(fmt: PixelFormat, row: &mut [u8], x: usize, argb: u32) -> bool {
    let a = ((argb >> 24) & 0xFF) as u8;
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    match fmt {
        PIXEL_FORMAT_16BPP_GRAYSCALE => {
            let Some(pixel) = x.checked_mul(2)
                .and_then(|o| row.get_mut(o..))
                .and_then(|bytes| bytes.first_chunk_mut::<2>()) else { return false };
            // Wine 12.0-rc2 image.c setpixel_16bppGrayScale converts the
            // unweighted RGB sum at 85 units per intensity level.
            *pixel = ((u16::from(r) + u16::from(g) + u16::from(b)) * 85).to_le_bytes();
            true
        }
        PIXEL_FORMAT_32BPP_CMYK => {
            let Some(pixel) = x.checked_mul(4)
                .and_then(|o| row.get_mut(o..))
                .and_then(|bytes| bytes.first_chunk_mut::<4>()) else { return false };
            *pixel = pixels::device_cmyk(r, g, b);
            true
        }
        PIXEL_FORMAT_48BPP_RGB | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => {
            convert::write_wide(fmt, row, x, [b, g, r, a].map(|v| u16::from(v) * 257))
        }
        PIXEL_FORMAT_32BPP_ARGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            row[o + 3] = a;
            true
        }
        PIXEL_FORMAT_32BPP_PARGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            let a32 = a as u32;
            row[o] = ((b as u32 * a32 + 127) / 255) as u8;
            row[o + 1] = ((g as u32 * a32 + 127) / 255) as u8;
            row[o + 2] = ((r as u32 * a32 + 127) / 255) as u8;
            row[o + 3] = a;
            true
        }
        PIXEL_FORMAT_32BPP_RGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            row[o + 3] = 0xFF;
            true
        }
        PIXEL_FORMAT_24BPP_RGB => {
            let Some(o) = x.checked_mul(3) else {
                return false;
            };
            if o + 3 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            true
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let v = (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let v = (((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let a1 = if a >= 128 { 0x8000u16 } else { 0 };
            let v = a1 | (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        _ => false,
    }
}

/// Based on Wine 11.23 dlls/gdiplus/image.c `blend_argb_no_bkgnd_alpha` (LGPL-2.1-or-later).
#[inline]
fn blend_argb_no_bkgnd_alpha(premul_src: u32, bkgnd: u32) -> u32 {
    let b = premul_src & 0xFF;
    let g = (premul_src >> 8) & 0xFF;
    let r = (premul_src >> 16) & 0xFF;
    let alpha = (premul_src >> 24) & 0xFF;
    let inv = 255 - alpha;
    let ob = (b + ((bkgnd & 0xFF) * inv + 127) / 255).min(255);
    let og = (g + (((bkgnd >> 8) & 0xFF) * inv + 127) / 255).min(255);
    let or = (r + (((bkgnd >> 16) & 0xFF) * inv + 127) / 255).min(255);
    (alpha << 24) | (or << 16) | (og << 8) | ob
}

fn copy_image_rect_to_raw_buf(
    img: &GpImageObj,
    rect: GpRect,
    dst_fmt: PixelFormat,
    dst_scan0: usize,
    dst_stride: isize,
    use_guest_io: bool,
) -> bool {
    let Some(dst_bpp) = pixel_format_bpp(dst_fmt) else {
        return false;
    };
    let Some(dst_row_bytes) = min_row_bytes(rect.width as u32, dst_bpp) else {
        return false;
    };
    let Some(src_bpp) = pixel_format_bpp(img.format) else {
        return false;
    };
    let Some(src_full_row_bytes) = min_row_bytes(img.width, src_bpp) else {
        return false;
    };
    let mut src_row = vec![0u8; src_full_row_bytes];
    let mut dst_row = vec![0u8; dst_row_bytes];
    let palette = indexed::transfer_palette(img, dst_fmt);

    for ry in 0..rect.height as u32 {
        let sy = (rect.y as u32) + ry;
        if !read_scanline(img, sy, src_full_row_bytes, &mut src_row) {
            return false;
        }
        // A full packed scanline includes its trailing partial byte.
        // Subrectangles beginning within a byte still need bit extraction.
        if img.format == dst_fmt && (src_bpp >= 8 || rect.width as u32 == img.width) {
            let src_off = rect.x as usize * src_bpp as usize / 8;
            dst_row.copy_from_slice(&src_row[src_off..src_off + dst_row_bytes]);
        } else if src_bpp >= 48 && dst_bpp >= 48 {
            if !pixels::convert_wide_row(img.format, &src_row, rect.x as usize,
                dst_fmt, &mut dst_row, rect.width as usize)
            {
                return false;
            }
        } else {
            for rx in 0..rect.width as usize {
                let sx = (rect.x as usize) + rx;
                if img.format == dst_fmt {
                    let Some(index) = indexed::get(img.format, &src_row, sx) else { return false };
                    if !indexed::put(dst_fmt, &mut dst_row, rx, index) { return false; }
                    continue;
                }
                let Some(argb) = decode_image_pixel(img, &src_row, sx) else {
                    return false;
                };
                if !encode_image_pixel(dst_fmt, &palette, &mut dst_row, rx, argb) {
                    return false;
                }
            }
        }
        let delta = (ry as i128) * (dst_stride as i128);
        let Ok(addr) = u64::try_from((dst_scan0 as i128) + delta) else {
            return false;
        };
        if use_guest_io {
            if unsafe {
                crate::kernel32::memory::write_guest_io_bytes(addr as usize as *mut u8, &dst_row)
            }
            .is_err()
            {
                return false;
            }
        } else {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    dst_row.as_ptr(),
                    addr as usize as *mut u8,
                    dst_row_bytes,
                );
            }
        }
    }
    true
}

fn copy_raw_buf_to_image_rect(
    img: &mut GpImageObj,
    rect: GpRect,
    src_fmt: PixelFormat,
    src_scan0: usize,
    src_stride: isize,
) -> bool {
    let Some(src_bpp) = pixel_format_bpp(src_fmt) else {
        return false;
    };
    let Some(src_row_bytes) = min_row_bytes(rect.width as u32, src_bpp) else {
        return false;
    };
    let Some(dst_bpp) = pixel_format_bpp(img.format) else { return false };
    let mut wide = if src_fmt != img.format && src_bpp >= 48 && dst_bpp >= 48 {
        vec![0u8; rect.width as usize * (dst_bpp / 8) as usize]
    } else {
        Vec::new()
    };
    let mut src_row = vec![0u8; src_row_bytes];
    let palette = indexed::transfer_palette(img, src_fmt);
    for ry in 0..rect.height as u32 {
        let delta = (ry as i128) * (src_stride as i128);
        let Ok(addr) = u64::try_from((src_scan0 as i128) + delta) else {
            return false;
        };
        if !crate::crash::safe_read(addr, &mut src_row) {
            return false;
        }
        let dy = (rect.y as u32) + ry;
        let offset = rect.x as usize * (dst_bpp / 8) as usize;
        if src_fmt == img.format && (src_bpp >= 8 || rect.width as u32 == img.width) {
            // Preserve exact indices, premultiplication and low channel bytes.
            if !pixels::write_span(img, dy, offset, &src_row) { return false; }
            continue;
        }
        if !wide.is_empty() {
            if !pixels::convert_wide_row(src_fmt, &src_row, 0, img.format, &mut wide, rect.width as usize)
                || !pixels::write_span(img, dy, offset, &wide)
            {
                return false;
            }
            continue;
        }
        for rx in 0..rect.width as u32 {
            if img.format == src_fmt && indexed::is_indexed(src_fmt) {
                let Some(index) = indexed::get(src_fmt, &src_row, rx as usize) else { return false };
                if !indexed::write_index(img, rect.x as usize + rx as usize, dy as usize, index) {
                    return false;
                }
                continue;
            }
            let argb = if indexed::is_indexed(src_fmt) {
                let Some(index) = indexed::get(src_fmt, &src_row, rx as usize) else { return false };
                // Wine image.c convert_pixels maps absent palette entries
                // to transparent black, without indexing past the table.
                palette.entries.get(index as usize).copied().unwrap_or(0)
            } else {
                let Some(color) = decode_pixel_from_row(src_fmt, &src_row, rx as usize) else {
                    return false;
                };
                color
            };
            if !write_pixel_argb(img, (rect.x as u32) + rx, dy, argb) {
                return false;
            }
        }
    }
    true
}

/// `GpStatus GdipGetImageDimension(GpImage *image, REAL *width, REAL *height)`.
pub unsafe extern "win64" fn GdipGetImageDimension(
    image: *mut c_void,
    width: *mut f32,
    height: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(width, 1, true)
        || !guest_buffer(height, 1, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(info) = image_info(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    width.write_unaligned(info.bounds.width);
    height.write_unaligned(info.bounds.height);
    STATUS_OK
}

/// `GpStatus GdipGetImageType(GpImage *image, ImageType *type)`.
pub unsafe extern "win64" fn GdipGetImageType(image: *mut c_void, ty: *mut u32) -> GpStatus {
    image_property(image, ty, |i| Some(i.kind))
}

/// `GpStatus GdipGetImageHorizontalResolution(GpImage *image, REAL *resolution)`.
pub unsafe extern "win64" fn GdipGetImageHorizontalResolution(
    image: *mut c_void,
    resolution: *mut f32,
) -> GpStatus {
    image_property(image, resolution, |i| (!i.recording).then_some(i.xres))
}

/// `GpStatus GdipGetImageVerticalResolution(GpImage *image, REAL *resolution)`.
pub unsafe extern "win64" fn GdipGetImageVerticalResolution(
    image: *mut c_void,
    resolution: *mut f32,
) -> GpStatus {
    image_property(image, resolution, |i| (!i.recording).then_some(i.yres))
}

unsafe extern "win64" fn gdip_bitmap_set_resolution_impl(
    bitmap: *mut c_void,
    xdpi: f32,
    ydpi: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || xdpi <= 0.0 || ydpi <= 0.0 || !xdpi.is_finite() || !ydpi.is_finite() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    obj.xres = xdpi;
    obj.yres = ydpi;
    STATUS_OK
}
crate::win64_bridge!(fn gdip_bitmap_set_resolution_impl(*mut c_void, f32, f32) -> GpStatus);

pub unsafe fn GdipBitmapSetResolution(bitmap: *mut c_void, xdpi: f32, ydpi: f32) -> GpStatus {
    gdip_bitmap_set_resolution_impl(bitmap, xdpi, ydpi)
}

/// `GpStatus GdipGetImageBounds(GpImage *image, GpRectF *srcRect, GpUnit *srcUnit)`.
pub unsafe extern "win64" fn GdipGetImageBounds(
    image: *mut c_void,
    src_rect: *mut GpRectF,
    src_unit: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(src_rect, 1, true)
        || !guest_buffer(src_unit, 1, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(info) = image_info(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    src_rect.write_unaligned(info.bounds);
    src_unit.write_unaligned(UNIT_PIXEL);
    STATUS_OK
}

/// `GpStatus GdipGetImageFlags(GpImage *image, UINT *flags)`.
pub unsafe extern "win64" fn GdipGetImageFlags(image: *mut c_void, flags: *mut u32) -> GpStatus {
    image_property(image, flags, |i| Some(i.flags))
}

/// `GpStatus GdipBitmapLockBits(GpBitmap *bitmap, const GpRect *rect, UINT flags, PixelFormat format, BitmapData *lockedBitmapData)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipBitmapLockBits(
    bitmap: *mut c_void,
    rect: *const GpRect,
    flags: u32,
    format: PixelFormat,
    locked_data: *mut BitmapData,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null()
        || !guest_buffer(locked_data, 1, true)
        || (!rect.is_null() && !guest_buffer(rect, 1, false))
        || (flags & IMAGE_LOCK_MODE_USER_INPUT_BUF != 0
            && !guest_buffer(locked_data, 1, false))
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(bpp) = pixel_format_bpp(format) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if obj.lock_state.is_some() {
        return STATUS_WRONG_STATE;
    }
    // Native GDI+ rejects implicit PARGB locks for grayscale and ink
    // channels (Wine 12.0-rc2 tests/image.c test_image_format).
    if format == PIXEL_FORMAT_32BPP_PARGB
        && matches!(obj.format, PIXEL_FORMAT_16BPP_GRAYSCALE | PIXEL_FORMAT_32BPP_CMYK)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let act_rect = if !rect.is_null() {
        let r = rect.read_unaligned();
        if r.x < 0
            || r.y < 0
            || r.width <= 0
            || r.height <= 0
            || (r.x as u64) + (r.width as u64) > obj.width as u64
            || (r.y as u64) + (r.height as u64) > obj.height as u64
        {
            return STATUS_INVALID_PARAMETER;
        }
        r
    } else {
        GpRect {
            x: 0,
            y: 0,
            width: obj.width as i32,
            height: obj.height as i32,
        }
    };

    let user_buf = (flags & IMAGE_LOCK_MODE_USER_INPUT_BUF) != 0;

    // Matching external formats can expose their live signed stride. A
    // packed subrectangle needs staging unless it is the whole image.
    if !user_buf && obj.format == format
        && (bpp >= 8 || (act_rect.width as u32 == obj.width && act_rect.height as u32 == obj.height))
    {
        if let PixelBacking::External { scan0, stride } = &obj.backing {
            let first = *scan0 as i128 + act_rect.y as i128 * *stride as i128
                + (act_rect.x as i128 * i128::from(bpp)) / 8;
            let Ok(addr) = usize::try_from(first) else { return STATUS_INVALID_PARAMETER };
            let Some(row) = min_row_bytes(act_rect.width as u32, bpp) else { return STATUS_INVALID_PARAMETER };
            if !pixels::external_rows(addr, *stride, act_rect.height as u32, row, flags & IMAGE_LOCK_MODE_WRITE != 0) {
                return STATUS_INVALID_PARAMETER;
            }
            locked_data.write_unaligned(BitmapData {
                width: act_rect.width as u32, height: act_rect.height as u32, stride: *stride as i32,
                pixel_format: format, scan0: addr as *mut u8, reserved: flags as usize,
            });
            obj.lock_state = Some(BitmapLockState {
                mode: flags | IMAGE_LOCK_MODE_READ, rect: act_rect, staging: None, direct: true,
            });
            return STATUS_OK;
        }
    }

    // Whole packed rows can also be exposed directly, including padding
    // bits in the last byte. Never expose unrelated bits of a cropped row.
    if !user_buf && obj.format == format && (bpp >= 8 || act_rect.width as u32 == obj.width) {
        if let PixelBacking::Owned {
            ref mut bytes,
            stride,
        } = obj.backing
        {
            let bpx = (bpp / 8) as usize;
            let off = (act_rect.y as usize) * stride + (act_rect.x as usize) * bpx;
            let scan0 = bytes.as_mut_ptr().add(off);
            locked_data.write_unaligned(BitmapData {
                width: act_rect.width as u32,
                height: act_rect.height as u32,
                stride: stride as i32,
                pixel_format: format,
                scan0,
                reserved: flags as usize,
            });
            obj.lock_state = Some(BitmapLockState {
                mode: flags | IMAGE_LOCK_MODE_READ,
                rect: act_rect,
                staging: None,
                direct: true,
            });
            return STATUS_OK;
        }
    }

    let Some(min_row) = min_row_bytes(act_rect.width as u32, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };

    if user_buf {
        let caller = locked_data.read_unaligned();
        if !pixels::rows(caller.scan0 as usize, caller.stride as isize,
            act_rect.height as u32, min_row, flags & IMAGE_LOCK_MODE_READ != 0)
        {
            return STATUS_INVALID_PARAMETER;
        }
        if (flags & IMAGE_LOCK_MODE_READ) != 0
            && !copy_image_rect_to_raw_buf(
                &obj,
                act_rect,
                format,
                caller.scan0 as usize,
                caller.stride as isize,
                true,
            )
        {
            return STATUS_GENERIC_ERROR;
        }
        locked_data.write_unaligned(BitmapData {
            width: act_rect.width as u32,
            height: act_rect.height as u32,
            stride: caller.stride,
            pixel_format: format,
            scan0: caller.scan0,
            reserved: flags as usize,
        });
        obj.lock_state = Some(BitmapLockState {
            mode: flags | IMAGE_LOCK_MODE_READ,
            rect: act_rect,
            staging: None,
            direct: false,
        });
        return STATUS_OK;
    }

    let Some(lock_stride) = aligned_stride(act_rect.width as u32, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(total) = lock_stride.checked_mul(act_rect.height as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if total > MAX_OWNED_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }
    let mut staging = vec![0u8; total].into_boxed_slice();
    let scan0 = staging.as_mut_ptr();

    if (flags & IMAGE_LOCK_MODE_READ) != 0
        && !copy_image_rect_to_raw_buf(
            &obj,
            act_rect,
            format,
            scan0 as usize,
            lock_stride as isize,
            false,
        )
    {
        return STATUS_GENERIC_ERROR;
    }

    locked_data.write_unaligned(BitmapData {
        width: act_rect.width as u32,
        height: act_rect.height as u32,
        stride: lock_stride as i32,
        pixel_format: format,
        scan0,
        reserved: flags as usize,
    });
    obj.lock_state = Some(BitmapLockState {
        mode: flags | IMAGE_LOCK_MODE_READ,
        rect: act_rect,
        staging: Some(staging),
        direct: false,
    });
    STATUS_OK
}

/// `GpStatus GdipBitmapUnlockBits(GpBitmap *bitmap, BitmapData *lockedBitmapData)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipBitmapUnlockBits(
    bitmap: *mut c_void,
    locked_data: *mut BitmapData,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || !guest_buffer(locked_data, 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lock_state) = obj.lock_state.take() else {
        return STATUS_WRONG_STATE;
    };
    let data = locked_data.read_unaligned();
    let write_back =
        ((data.reserved as u32) & IMAGE_LOCK_MODE_WRITE) != 0 || (lock_state.mode & IMAGE_LOCK_MODE_WRITE) != 0;
    if !write_back || lock_state.direct {
        return STATUS_OK;
    }
    let Some(row) = pixel_format_bpp(data.pixel_format)
        .and_then(|bits| min_row_bytes(lock_state.rect.width as u32, bits))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    if !pixels::rows(data.scan0 as usize, data.stride as isize,
        lock_state.rect.height as u32, row, false)
        || !pixels::writable_rect(&obj, lock_state.rect)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let ok = copy_raw_buf_to_image_rect(
        &mut obj,
        lock_state.rect,
        data.pixel_format,
        data.scan0 as usize,
        data.stride as isize,
    );
    drop(lock_state.staging);
    if ok {
        STATUS_OK
    } else {
        STATUS_GENERIC_ERROR
    }
}

/// `GpStatus GdipCreateHBITMAPFromBitmap(GpBitmap *bitmap, HBITMAP *hbmReturn, ARGB background)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateHBITMAPFromBitmap(
    bitmap: *mut c_void,
    hbm_return: *mut usize,
    background: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || !guest_buffer(hbm_return, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    hbm_return.write_unaligned(0);
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(obj.format, PIXEL_FORMAT_16BPP_GRAYSCALE | PIXEL_FORMAT_32BPP_CMYK) {
        return STATUS_INVALID_PARAMETER;
    }
    let (w, h) = (obj.width, obj.height);
    if w == 0 || h == 0 {
        return STATUS_GENERIC_ERROR;
    }

    let mut bih = [0u8; 40];
    bih[0..4].copy_from_slice(&40u32.to_le_bytes());
    bih[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    bih[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // bottom-up 32bpp DIB
    bih[12..14].copy_from_slice(&1u16.to_le_bytes());
    bih[14..16].copy_from_slice(&32u16.to_le_bytes());

    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm = crate::misc::gdi32::CreateDIBSection(
        0,
        bih.as_ptr(),
        0,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if hbm == 0 || bits.is_null() {
        return STATUS_GENERIC_ERROR;
    }

    let dst_bytes = bits as *mut u8;
    let row_bytes = (w as usize) * 4;
    let blend_bg = (background & 0x00FF_FFFF) != 0;
    for y in 0..h {
        let dst_row = dst_bytes.add(((h - 1 - y) as usize) * row_bytes);
        for x in 0..w {
            let Some(argb) = read_pixel_argb(&obj, x, y) else {
                crate::misc::gdi32::DeleteObject(hbm);
                return STATUS_GENERIC_ERROR;
            };
            let a = (argb >> 24) & 0xFF;
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
            let rp = (r * a + 127) / 255;
            let gp = (g * a + 127) / 255;
            let bp = (b * a + 127) / 255;
            let mut px = (a << 24) | (rp << 16) | (gp << 8) | bp;
            if blend_bg && a < 255 {
                px = blend_argb_no_bkgnd_alpha(px, background);
            }
            (dst_row.add((x as usize) * 4) as *mut u32).write_unaligned(px);
        }
    }

    hbm_return.write_unaligned(hbm);
    STATUS_OK
}

/// `GpStatus GdipImageRotateFlip(GpImage *image, RotateFlipType rfType)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipImageRotateFlip(image: *mut c_void, rf_type: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || rf_type > 7 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if obj.lock_state.is_some() {
        return STATUS_WRONG_STATE;
    }
    let rotated = match pixels::rotated(&obj, rf_type) {
        Ok(rotated) => rotated,
        Err(status) => return status,
    };
    *obj = rotated;
    drop(obj);
    // Wine 12 image.c move_bitmap terminates the previous encoder. Release
    // image locks before a deferred commit can call into a guest IStream.
    save::dispose(image);
    STATUS_OK
}

unsafe extern "win64" fn gdip_clone_bitmap_area_impl(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(dst_bitmap, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    dst_bitmap.write_unaligned(std::ptr::null_mut());
    if src_bitmap.is_null()
        || !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(src_bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let src = entry.lock().unwrap_or_else(|e| e.into_inner());
    if x < 0.0
        || y < 0.0
        || width <= 0.0
        || height <= 0.0
        || x + width > src.width as f32
        || y + height > src.height as f32
    {
        return STATUS_INVALID_PARAMETER;
    }
    let ax = x.round() as i32;
    let ay = y.round() as i32;
    let aw = width.round() as i32;
    let ah = height.round() as i32;
    if aw <= 0
        || ah <= 0
        || ax < 0
        || ay < 0
        || (ax as u32) + (aw as u32) > src.width
        || (ay as u32) + (ah as u32) > src.height
    {
        return STATUS_INVALID_PARAMETER;
    }
    let dst_fmt = if format == PIXEL_FORMAT_DONT_CARE {
        src.format
    } else {
        format
    };
    let Some(dst_bpp) = pixel_format_bpp(dst_fmt) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(dst_stride) = aligned_stride(aw as u32, dst_bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(total) = dst_stride.checked_mul(ah as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if total > MAX_OWNED_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }
    let mut dst_bytes = vec![0u8; total];
    let rect = GpRect {
        x: ax,
        y: ay,
        width: aw,
        height: ah,
    };
    if !copy_image_rect_to_raw_buf(
        &src,
        rect,
        dst_fmt,
        dst_bytes.as_mut_ptr() as usize,
        dst_stride as isize,
        false,
    ) {
        return STATUS_GENERIC_ERROR;
    }
    let mut cloned = GpImageObj::new(
        aw as u32,
        ah as u32,
        dst_fmt,
        src.raw_format,
        PixelBacking::Owned {
            bytes: dst_bytes,
            stride: dst_stride,
        },
    );
    cloned.xres = src.xres;
    cloned.yres = src.yres;
    cloned.palette = indexed::transfer_palette(&src, dst_fmt);
    drop(src);
    let h = insert_image(cloned);
    dst_bitmap.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_clone_bitmap_area_impl(f32, f32, f32, f32, PixelFormat, *mut c_void, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCloneBitmapArea(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    gdip_clone_bitmap_area_impl(x, y, width, height, format, src_bitmap, dst_bitmap)
}

/// `GpStatus GdipCloneBitmapAreaI(INT x, INT y, INT width, INT height, PixelFormat format, GpBitmap *srcBitmap, GpBitmap **dstBitmap)`.
pub unsafe extern "win64" fn GdipCloneBitmapAreaI(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    gdip_clone_bitmap_area_impl(
        x as f32,
        y as f32,
        width as f32,
        height as f32,
        format,
        src_bitmap,
        dst_bitmap,
    )
}

// ============================================================================
// Graphics, SolidBrush, Pen & 2D Software Rasterizer
// (Based on Wine 11.23 dlls/gdiplus/{graphics.c,brush.c,pen.c}, LGPL-2.1-or-later)
// ============================================================================

#[inline]
fn alpha_blend_argb(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        return 0;
    }
    let denom = out_a * 255;
    let half = denom / 2;
    let or = ((sr * sa * 255 + dr * da * inv_sa + half) / denom).min(255);
    let og = ((sg * sa * 255 + dg * da * inv_sa + half) / denom).min(255);
    let ob = ((sb * sa * 255 + db * da * inv_sa + half) / denom).min(255);
    (out_a << 24) | (or << 16) | (og << 8) | ob
}

fn target_bounds(target: &GraphicsTarget) -> (i32, i32, i32, i32) {
    match target {
        GraphicsTarget::Recording(recorder) => recording::bounds(recorder),
        GraphicsTarget::Image(entry) => {
            let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
            (0, 0, obj.width as i32, obj.height as i32)
        }
        GraphicsTarget::Hdc(hdc) => {
            let mut rc = crate::misc::gdi32::GdiRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let res = unsafe { crate::misc::gdi32::GetClipBox(*hdc, &mut rc) };
            if res > 0 {
                (rc.left, rc.top, rc.right, rc.bottom)
            } else {
                (0, 0, 0, 0)
            }
        }
    }
}

#[inline]
fn argb_to_colorref(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (b << 16) | (g << 8) | r
}

#[inline]
fn colorref_to_opaque_argb(cref: u32) -> u32 {
    let r = cref & 0xFF;
    let g = (cref >> 8) & 0xFF;
    let b = (cref >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn plot_hdc_pixel(hdc: usize, x: i32, y: i32, src: u32, replace: bool) {
    let out = if replace || ((src >> 24) & 0xFF) == 255 {
        src
    } else {
        let existing = unsafe { crate::misc::gdi32::GetPixel(hdc, x, y) };
        let dst = if existing == 0xFFFF_FFFF {
            0xFF00_0000
        } else {
            colorref_to_opaque_argb(existing)
        };
        alpha_blend_argb(dst, src)
    };
    unsafe {
        crate::misc::gdi32::SetPixel(hdc, x, y, argb_to_colorref(out));
    }
}

fn fill_rect_on_graphics(
    g: &GpGraphicsObj,
    brush: &GpBrushObj,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> GpStatus {
    let replace = g.compositing_mode == 1;
    if ![x, y, w, h, x + w, y + h].iter().all(|v| v.is_finite()) {
        return STATUS_INVALID_PARAMETER;
    }
    if w <= 0.0 || h <= 0.0 || (!replace && matches!(brush, GpBrushObj::Solid(c) if c >> 24 == 0)) {
        return STATUS_OK;
    }
    let Some(target) = g.target.raster() else {
        return recording::fill_rect(g, brush, GpRectF { x, y, width: w, height: h });
    };
    let sampler = match brush.sampler(g) {
        Ok(sampler) => sampler,
        Err(status) => return status,
    };
    let (bl, bt, br, bb) = target_bounds(&g.target);
    if bl >= br || bt >= bb {
        return STATUS_OK;
    }
    let m = g.device_transform();
    let corners = [
        matrix_transform_pt(&m, x, y),
        matrix_transform_pt(&m, x + w, y),
        matrix_transform_pt(&m, x + w, y + h),
        matrix_transform_pt(&m, x, y + h),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32;
    let x0 = min_x.max(bl);
    let y0 = min_y.max(bt);
    let x1 = max_x.min(br);
    let y1 = max_y.min(bb);
    if x0 >= x1 || y0 >= y1 {
        return STATUS_OK;
    }
    let mut inv = m;
    if !matrix_invert_arr(&mut inv) {
        return STATUS_OK;
    }
    let axis_aligned = m[1] == 0.0 && m[2] == 0.0;

    match target {
        RasterTarget::Image(entry) => {
            let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
            if img.lock_state.is_some() { return STATUS_OBJECT_BUSY; }
            for py in y0..y1 {
                for px in x0..x1 {
                    if !g.accepts(px, py) { continue; }
                    let inside = if axis_aligned {
                        true
                    } else {
                        let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                        lx >= x && lx < x + w && ly >= y && ly < y + h
                    };
                    if inside {
                        let color = sampler.at(px, py);
                        let out = if replace || ((color >> 24) & 0xFF) == 255 {
                            color
                        } else {
                            let dst = read_pixel_argb(&img, px as u32, py as u32).unwrap_or(0);
                            alpha_blend_argb(dst, color)
                        };
                        if !write_pixel_argb(&mut img, px as u32, py as u32, out) {
                            return STATUS_GENERIC_ERROR;
                        }
                    }
                }
            }
        }
        RasterTarget::Hdc(hdc) => {
            for py in y0..y1 {
                for px in x0..x1 {
                    if !g.accepts(px, py) { continue; }
                    let inside = if axis_aligned {
                        true
                    } else {
                        let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                        lx >= x && lx < x + w && ly >= y && ly < y + h
                    };
                    if inside {
                        plot_hdc_pixel(*hdc, px, py, sampler.at(px, py), replace);
                    }
                }
            }
        }
    }
    STATUS_OK
}

fn sample_argb_snapshot(
    pixels: &[u32],
    sw: u32,
    sh: u32,
    sx: f32,
    sy: f32,
    nearest: bool,
    effects: Option<&attributes::Effects>,
) -> u32 {
    let max_x = (sw - 1) as i32;
    let max_y = (sh - 1) as i32;
    let at = |ix: i32, iy: i32| -> u32 {
        if let Some(effects) = effects {
            return effects.sample(pixels, sw, sh, ix, iy);
        }
        let cx = ix.clamp(0, max_x) as usize;
        let cy = iy.clamp(0, max_y) as usize;
        pixels[cy * (sw as usize) + cx]
    };
    if nearest {
        return at(sx.floor() as i32, sy.floor() as i32);
    }
    let fx = sx - 0.5;
    let fy = sy - 0.5;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = (fx - x0 as f32).clamp(0.0, 1.0);
    let ty = (fy - y0 as f32).clamp(0.0, 1.0);
    let c00 = at(x0, y0);
    let c10 = at(x0.saturating_add(1), y0);
    let c01 = at(x0, y0.saturating_add(1));
    let c11 = at(x0.saturating_add(1), y0.saturating_add(1));
    // Accumulate premultiplied color so transparent neighbours cannot leak
    // their RGB into the filtered sample. The surface stores straight ARGB.
    let pixels = [c00, c10, c01, c11];
    let weights = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];
    let mut alpha = 0.0;
    let mut rgb = [0.0; 3];
    for (pixel, weight) in pixels.into_iter().zip(weights) {
        let [a, r, g, b] = pixel.to_be_bytes();
        let aw = f32::from(a) * weight;
        alpha += aw;
        for (v, channel) in rgb.iter_mut().zip([r, g, b]) {
            *v += f32::from(channel) * aw;
        }
    }
    if alpha < 0.5 {
        return 0;
    }
    let [r, g, b] = rgb.map(|v| (v / alpha).round() as u8);
    u32::from_be_bytes([alpha.round() as u8, r, g, b])
}

#[allow(clippy::too_many_arguments)]
fn draw_image_rect_rect_on_graphics(
    g: &GpGraphicsObj,
    src_entry: &Arc<Mutex<GpImageObj>>,
    dstx: f32,
    dsty: f32,
    dstw: f32,
    dsth: f32,
    srcx: f32,
    srcy: f32,
    srcw: f32,
    srch: f32,
    effects: Option<&attributes::Effects>,
    poll: &mut abort::Poll,
) -> GpStatus {
    if dstw == 0.0 || dsth == 0.0 || srcw == 0.0 || srch == 0.0 {
        return STATUS_OK;
    }
    // Snapshot source pixels first so drawing an image onto itself never deadlocks.
    let (sw, sh, src_pixels) = {
        let mut src = src_entry.lock().unwrap_or_else(|e| e.into_inner());
        let (sw, sh) = (src.width, src.height);
        if sw == 0 || sh == 0 {
            return STATUS_OK;
        }
        if src.lock_state.is_some() { return STATUS_OBJECT_BUSY; }
        let Some(len) = (sw as usize).checked_mul(sh as usize).filter(|&n| n <= MAX_OWNED_BYTES / 4) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let mut px = Vec::new();
        if px.try_reserve_exact(len).is_err() { return STATUS_OUT_OF_MEMORY; }
        for y in 0..sh {
            if y != 0 && poll.due(sw as usize) {
                drop(src);
                if let Err(status) = poll.check() {
                    return status;
                }
                src = src_entry.lock().unwrap_or_else(|e| e.into_inner());
                if src.lock_state.is_some() {
                    return STATUS_OBJECT_BUSY;
                }
                if (src.width, src.height) != (sw, sh) {
                    return STATUS_WRONG_STATE;
                }
            }
            for x in 0..sw {
                let Some(argb) = read_pixel_argb(&src, x, y) else {
                    return STATUS_GENERIC_ERROR;
                };
                px.push(effects.map_or(argb, |e| e.apply(argb)));
            }
        }
        (sw, sh, px)
    };
    draw_argb_snapshot_checked(
        g, sw, sh, &src_pixels, dstx, dsty, dstw, dsth, srcx, srcy, srcw, srch, effects, poll,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_argb_snapshot_on_graphics(
    g: &GpGraphicsObj,
    sw: u32,
    sh: u32,
    src_pixels: &[u32],
    dstx: f32,
    dsty: f32,
    dstw: f32,
    dsth: f32,
    srcx: f32,
    srcy: f32,
    srcw: f32,
    srch: f32,
    effects: Option<&attributes::Effects>,
) -> GpStatus {
    draw_argb_snapshot_checked(
        g, sw, sh, src_pixels, dstx, dsty, dstw, dsth, srcx, srcy, srcw, srch, effects,
        &mut abort::Poll::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_argb_snapshot_checked(
    g: &GpGraphicsObj,
    sw: u32,
    sh: u32,
    src_pixels: &[u32],
    dstx: f32,
    dsty: f32,
    dstw: f32,
    dsth: f32,
    srcx: f32,
    srcy: f32,
    srcw: f32,
    srch: f32,
    effects: Option<&attributes::Effects>,
    poll: &mut abort::Poll,
) -> GpStatus {
    if sw == 0 || sh == 0 || (sw as usize).checked_mul(sh as usize) != Some(src_pixels.len())
        || ![dstx, dsty, dstw, dsth, srcx, srcy, srcw, srch].iter().all(|v| v.is_finite())
    {
        return STATUS_INVALID_PARAMETER;
    }
    if dstw == 0.0 || dsth == 0.0 || srcw == 0.0 || srch == 0.0 {
        return STATUS_OK;
    }
    let Some(target) = g.target.raster() else {
        return recording::draw_image(
            g, sw, sh, src_pixels, dstx, dsty, dstw, dsth, srcx, srcy, srcw, srch, effects,
        );
    };
    let (bl, bt, br, bb) = target_bounds(&g.target);
    if bl >= br || bt >= bb {
        return STATUS_OK;
    }
    let m = g.device_transform();
    let corners = [
        matrix_transform_pt(&m, dstx, dsty),
        matrix_transform_pt(&m, dstx + dstw, dsty),
        matrix_transform_pt(&m, dstx + dstw, dsty + dsth),
        matrix_transform_pt(&m, dstx, dsty + dsth),
    ];
    let x0 = (corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32)
        .max(bl);
    let x1 = (corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32)
        .min(br);
    let y0 = (corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32)
        .max(bt);
    let y1 = (corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32)
        .min(bb);
    if x0 >= x1 || y0 >= y1 {
        return STATUS_OK;
    }
    let mut inv = m;
    if !matrix_invert_arr(&mut inv) {
        return STATUS_OK;
    }
    let filter = match sampling::Filter::new(
        src_pixels,
        sw,
        sh,
        g.interpolation_mode,
        effects,
        Some(GpRectF { x: srcx, y: srcy, width: srcw, height: srch }),
        sampling::footprint(&inv, srcw / dstw, srch / dsth),
        poll,
    ) {
        Ok(filter) => filter,
        Err(status) => return status,
    };

    match target {
        RasterTarget::Image(entry) => {
            let mut dst = entry.lock().unwrap_or_else(|e| e.into_inner());
            if dst.lock_state.is_some() { return STATUS_OBJECT_BUSY; }
            for py in y0..y1 {
                if poll.due((x1 - x0) as usize) {
                    drop(dst);
                    if let Err(status) = poll.check() {
                        return status;
                    }
                    dst = entry.lock().unwrap_or_else(|e| e.into_inner());
                    if dst.lock_state.is_some() {
                        return STATUS_OBJECT_BUSY;
                    }
                    if (dst.width as i32) < x1 || (dst.height as i32) < y1 {
                        return STATUS_WRONG_STATE;
                    }
                }
                for px in x0..x1 {
                    if !g.accepts(px, py) { continue; }
                    let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                    let u = (lx - dstx) / dstw;
                    let v = (ly - dsty) / dsth;
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let sx = srcx + u * srcw;
                        let sy = srcy + v * srch;
                        if effects.is_some() || (sx >= 0.0 && sy >= 0.0 && sx < sw as f32 && sy < sh as f32) {
                            let sample = filter.at(sx, sy);
                            let out = if g.compositing_mode == 1 || ((sample >> 24) & 0xFF) == 255 {
                                sample
                            } else {
                                let cur =
                                    read_pixel_argb(&dst, px as u32, py as u32).unwrap_or(0);
                                alpha_blend_argb(cur, sample)
                            };
                            if !write_pixel_argb(&mut dst, px as u32, py as u32, out) {
                                return STATUS_GENERIC_ERROR;
                            }
                        }
                    }
                }
            }
        }
        RasterTarget::Hdc(hdc) => {
            for py in y0..y1 {
                if poll.due((x1 as i64 - x0 as i64) as usize) {
                    if let Err(status) = poll.check() {
                        return status;
                    }
                }
                for px in x0..x1 {
                    if !g.accepts(px, py) { continue; }
                    let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                    let u = (lx - dstx) / dstw;
                    let v = (ly - dsty) / dsth;
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let sx = srcx + u * srcw;
                        let sy = srcy + v * srch;
                        if effects.is_some() || (sx >= 0.0 && sy >= 0.0 && sx < sw as f32 && sy < sh as f32) {
                            let sample = filter.at(sx, sy);
                            plot_hdc_pixel(*hdc, px, py, sample, g.compositing_mode == 1);
                        }
                    }
                }
            }
        }
    }
    STATUS_OK
}

/// `GpStatus GdipGetImageGraphicsContext(GpImage *image, GpGraphics **graphics)`.
pub unsafe extern "win64" fn GdipGetImageGraphicsContext(
    image: *mut c_void,
    graphics: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || !guest_buffer(graphics, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    graphics.write_unaligned(std::ptr::null_mut());
    let Some(entry) = get_image(image) else {
        let g = match recording::graphics(image) {
            Ok(g) => g,
            Err(status) => return status,
        };
        graphics.write_unaligned(insert_graphics(g) as *mut c_void);
        return STATUS_OK;
    };
    let (dpi_x, dpi_y) = {
        let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
        if obj.format == PIXEL_FORMAT_16BPP_GRAYSCALE {
            return STATUS_OUT_OF_MEMORY;
        }
        (obj.xres, obj.yres)
    };
    let h = insert_graphics(GpGraphicsObj {
        target: GraphicsTarget::Image(entry),
        window: None,
        dc: None,
        state: state::GraphicsState::default(),
        saved: Vec::new(),
        dpi_x,
        dpi_y,
    });
    graphics.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateFromHDC(HDC hdc, GpGraphics **graphics)`.
pub unsafe extern "win64" fn GdipCreateFromHDC(
    hdc: usize,
    graphics: *mut *mut c_void,
) -> GpStatus {
    device::from_dc(hdc, None, graphics)
}

/// `GpStatus GdipDeleteGraphics(GpGraphics *graphics)`.
pub unsafe extern "win64" fn GdipDeleteGraphics(graphics: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = entry.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() || abort::busy_graphics(graphics) {
        return STATUS_OBJECT_BUSY;
    }
    let removed = graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(graphics as usize));
    if removed.is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    abort::dispose_graphics(graphics);
    if let GraphicsTarget::Recording(recorder) = &g.target {
        let recorder = Arc::clone(recorder);
        drop(g);
        // Finalization can invoke IStream::Write and Release. The graphics
        // handle is already invalid, and no locks are held during callbacks.
        return recording::finish(&recorder);
    }
    STATUS_OK
}

/// `GpStatus GdipGraphicsClear(GpGraphics *graphics, ARGB color)`.
pub unsafe extern "win64" fn GdipGraphicsClear(graphics: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = entry.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    let (bl, bt, br, bb) = target_bounds(&g.target);
    match &g.target {
        GraphicsTarget::Recording(_) => return recording::clear(&g, color),
        GraphicsTarget::Image(img_entry) => {
            let mut img = img_entry.lock().unwrap_or_else(|e| e.into_inner());
            if img.lock_state.is_some() { return STATUS_OBJECT_BUSY; }
            for y in 0..img.height {
                for x in 0..img.width {
                    if g.accepts(x as i32, y as i32) && !write_pixel_argb(&mut img, x, y, color) {
                        return STATUS_GENERIC_ERROR;
                    }
                }
            }
        }
        GraphicsTarget::Hdc(hdc) => {
            for y in bt..bb {
                for x in bl..br {
                    if g.accepts(x, y) { plot_hdc_pixel(*hdc, x, y, color, true); }
                }
            }
        }
    }
    STATUS_OK
}

/// `GpStatus GdipSetSmoothingMode(GpGraphics *graphics, SmoothingMode smoothingMode)`.
pub unsafe extern "win64" fn GdipSetSmoothingMode(
    graphics: *mut c_void,
    mode: i32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        if !(-1..=5).contains(&mode) {
            return STATUS_INVALID_PARAMETER;
        }
        g.smoothing_mode = mode;
        STATUS_OK
    })
}

/// `GpStatus GdipGetSmoothingMode(GpGraphics *graphics, SmoothingMode *smoothingMode)`.
pub unsafe extern "win64" fn GdipGetSmoothingMode(
    graphics: *mut c_void,
    mode: *mut i32,
) -> GpStatus {
    state::read_property(graphics, mode, |g| g.smoothing_mode)
}

/// `GpStatus GdipSetInterpolationMode(GpGraphics *graphics, InterpolationMode interpolationMode)`.
pub unsafe extern "win64" fn GdipSetInterpolationMode(
    graphics: *mut c_void,
    mode: i32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        if !(0..=7).contains(&mode) {
            return STATUS_INVALID_PARAMETER;
        }
        g.interpolation_mode = match mode { 0 | 1 => 3, 2 => 7, _ => mode };
        STATUS_OK
    })
}

/// `GpStatus GdipGetInterpolationMode(GpGraphics *graphics, InterpolationMode *interpolationMode)`.
pub unsafe extern "win64" fn GdipGetInterpolationMode(
    graphics: *mut c_void,
    mode: *mut i32,
) -> GpStatus {
    state::read_property(graphics, mode, |g| g.interpolation_mode)
}

/// `GpStatus GdipSetWorldTransform(GpGraphics *graphics, GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipSetWorldTransform(
    graphics: *mut c_void,
    matrix: *mut c_void,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        let Some(m) = matrices()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(matrix as usize))
            .copied()
        else {
            return STATUS_INVALID_PARAMETER;
        };
        if !matrix_is_invertible_arr(&m) {
            return STATUS_INVALID_PARAMETER;
        }
        g.world_transform = m;
        STATUS_OK
    })
}

/// `GpStatus GdipGetWorldTransform(GpGraphics *graphics, GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipGetWorldTransform(
    graphics: *mut c_void,
    matrix: *mut c_void,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
        let Some(dst) = map.get_mut(&(matrix as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        *dst = g.world_transform;
        STATUS_OK
    })
}

/// `GpStatus GdipResetWorldTransform(GpGraphics *graphics)`.
pub unsafe extern "win64" fn GdipResetWorldTransform(graphics: *mut c_void) -> GpStatus {
    state::with_graphics(graphics, |g| {
        g.world_transform = MATRIX_IDENTITY;
        STATUS_OK
    })
}

unsafe extern "win64" fn gdip_translate_world_transform_impl(
    graphics: *mut c_void,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        matrix_translate_arr(&mut g.world_transform, dx, dy, order)
    })
}
crate::win64_bridge!(fn gdip_translate_world_transform_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipTranslateWorldTransform(
    graphics: *mut c_void,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    gdip_translate_world_transform_impl(graphics, dx, dy, order)
}

unsafe extern "win64" fn gdip_scale_world_transform_impl(
    graphics: *mut c_void,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        if sx == 0.0 || sy == 0.0 {
            return STATUS_INVALID_PARAMETER;
        }
        matrix_scale_arr(&mut g.world_transform, sx, sy, order)
    })
}
crate::win64_bridge!(fn gdip_scale_world_transform_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipScaleWorldTransform(
    graphics: *mut c_void,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    gdip_scale_world_transform_impl(graphics, sx, sy, order)
}

unsafe extern "win64" fn gdip_rotate_world_transform_impl(
    graphics: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        matrix_rotate_arr(&mut g.world_transform, angle, order)
    })
}
crate::win64_bridge!(fn gdip_rotate_world_transform_impl(*mut c_void, f32, u32) -> GpStatus);

pub unsafe fn GdipRotateWorldTransform(
    graphics: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    gdip_rotate_world_transform_impl(graphics, angle, order)
}

/// `GpStatus GdipGetDpiX(GpGraphics *graphics, REAL *dpi)`.
pub unsafe extern "win64" fn GdipGetDpiX(graphics: *mut c_void, dpi: *mut f32) -> GpStatus {
    state::read_property(graphics, dpi, |g| g.dpi_x)
}

/// `GpStatus GdipGetDpiY(GpGraphics *graphics, REAL *dpi)`.
pub unsafe extern "win64" fn GdipGetDpiY(graphics: *mut c_void, dpi: *mut f32) -> GpStatus {
    state::read_property(graphics, dpi, |g| g.dpi_y)
}

/// `GpStatus GdipCreateSolidFill(ARGB color, GpSolidFill **brush)`.
pub unsafe extern "win64" fn GdipCreateSolidFill(
    color: u32,
    brush: *mut *mut c_void,
) -> GpStatus {
    insert_brush(GpBrushObj::Solid(color), brush)
}

/// `GpStatus GdipDeleteBrush(GpBrush *brush)`.
pub unsafe extern "win64" fn GdipDeleteBrush(brush: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(brush as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipSetSolidFillColor(GpSolidFill *brush, ARGB color)`.
pub unsafe extern "win64" fn GdipSetSolidFillColor(brush: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(GpBrushObj::Solid(value)) = map.get_mut(&(brush as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *value = color;
    STATUS_OK
}

/// `GpStatus GdipGetSolidFillColor(GpSolidFill *brush, ARGB *color)`.
pub unsafe extern "win64" fn GdipGetSolidFillColor(
    brush: *mut c_void,
    color: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(color, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(GpBrushObj::Solid(value)) = snapshot_brush(brush) else {
        return STATUS_INVALID_PARAMETER;
    };
    color.write_unaligned(value);
    STATUS_OK
}

unsafe extern "win64" fn gdip_create_pen1_impl(
    color: u32,
    width: f32,
    unit: u32,
    pen: *mut *mut c_void,
) -> GpStatus {
    create_pen(GpBrushObj::Solid(color), width, unit, pen)
}

unsafe fn create_pen(
    brush: GpBrushObj,
    width: f32,
    unit: u32,
    pen: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(pen, 1, true) || !width.is_finite() {
        return STATUS_INVALID_PARAMETER;
    }
    if !matches!(unit, 0 | 2..=6) {
        return STATUS_INVALID_PARAMETER;
    }
    let h = NEXT_PEN.fetch_add(8, Ordering::Relaxed);
    pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, GpPenObj {
            brush,
            width,
            unit,
            line_caps: [0; 2],
            custom: [None, None],
            miter: 10.0,
            join: 0,
            alignment: 0,
            dash_style: 0,
            dash_cap: 0,
            dash_offset: 0.0,
            dashes: Vec::new(),
            compound: Vec::new(),
            transform: MATRIX_IDENTITY,
        });
    pen.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_create_pen1_impl(u32, f32, u32, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCreatePen1(
    color: u32,
    width: f32,
    unit: u32,
    pen: *mut *mut c_void,
) -> GpStatus {
    gdip_create_pen1_impl(color, width, unit, pen)
}

/// `GpStatus GdipDeletePen(GpPen *pen)`.
pub unsafe extern "win64" fn GdipDeletePen(pen: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(pen as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipSetPenColor(GpPen *pen, ARGB color)`.
pub unsafe extern "win64" fn GdipSetPenColor(pen: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = pens().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = map.get_mut(&(pen as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    let GpBrushObj::Solid(value) = &mut p.brush else {
        return STATUS_NOT_IMPLEMENTED;
    };
    *value = color;
    STATUS_OK
}

/// `GpStatus GdipGetPenColor(GpPen *pen, ARGB *color)`.
pub unsafe extern "win64" fn GdipGetPenColor(pen: *mut c_void, color: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() || !guest_buffer(color, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(p) = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pen as usize))
        .cloned()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let GpBrushObj::Solid(value) = p.brush else {
        return STATUS_NOT_IMPLEMENTED;
    };
    color.write_unaligned(value);
    STATUS_OK
}

unsafe extern "win64" fn gdip_set_pen_width_impl(pen: *mut c_void, width: f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() || !width.is_finite() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = pens().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = map.get_mut(&(pen as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    p.width = width;
    STATUS_OK
}
crate::win64_bridge!(fn gdip_set_pen_width_impl(*mut c_void, f32) -> GpStatus);

pub unsafe fn GdipSetPenWidth(pen: *mut c_void, width: f32) -> GpStatus {
    gdip_set_pen_width_impl(pen, width)
}

/// `GpStatus GdipGetPenWidth(GpPen *pen, REAL *width)`.
pub unsafe extern "win64" fn GdipGetPenWidth(pen: *mut c_void, width: *mut f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() || !guest_buffer(width, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(p) = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pen as usize))
        .cloned()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    width.write_unaligned(p.width);
    STATUS_OK
}

unsafe extern "win64" fn gdip_fill_rectangle_impl(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        let b = match snapshot_brush(brush) {
            Ok(brush) => brush,
            Err(status) => return status,
        };
        fill_rect_on_graphics(g, &b, x, y, width, height)
    })
}
crate::win64_bridge!(fn gdip_fill_rectangle_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipFillRectangle(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    gdip_fill_rectangle_impl(graphics, brush, x, y, width, height)
}

/// `GpStatus GdipFillRectangleI(GpGraphics *graphics, GpBrush *brush, INT x, INT y, INT width, INT height)`.
pub unsafe extern "win64" fn GdipFillRectangleI(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    gdip_fill_rectangle_impl(
        graphics,
        brush,
        x as f32,
        y as f32,
        width as f32,
        height as f32,
    )
}

unsafe extern "win64" fn gdip_draw_line_impl(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> GpStatus {
    let points = [GpPointF { x: x1, y: y1 }, GpPointF { x: x2, y: y2 }];
    GdipDrawLines(graphics, pen, points.as_ptr(), 2)
}
crate::win64_bridge!(fn gdip_draw_line_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipDrawLine(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> GpStatus {
    gdip_draw_line_impl(graphics, pen, x1, y1, x2, y2)
}

/// `GpStatus GdipDrawLineI(GpGraphics *graphics, GpPen *pen, INT x1, INT y1, INT x2, INT y2)`.
pub unsafe extern "win64" fn GdipDrawLineI(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
) -> GpStatus {
    gdip_draw_line_impl(graphics, pen, x1 as f32, y1 as f32, x2 as f32, y2 as f32)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn gdip_draw_image_rect_rect_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    dstx: f32,
    dsty: f32,
    dstwidth: f32,
    dstheight: f32,
    srcx: f32,
    srcy: f32,
    srcwidth: f32,
    srcheight: f32,
    src_unit: u32,
    image_attributes: *const c_void,
    callback: *const c_void,
    callback_data: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    image_ops::draw_with_abort(graphics, image, [
        GpPointF { x: dstx, y: dsty },
        GpPointF { x: dstx + dstwidth, y: dsty },
        GpPointF { x: dstx, y: dsty + dstheight },
    ], GpRectF { x: srcx, y: srcy, width: srcwidth, height: srcheight },
        src_unit, image_attributes, callback, callback_data)
}
crate::win64_bridge!(fn gdip_draw_image_rect_rect_impl(*mut c_void, *mut c_void, f32, f32, f32, f32, f32, f32, f32, f32, u32, *const c_void, *const c_void, *mut c_void) -> GpStatus);

// On Darwin's ARM64 ABI consecutive 32-bit arguments on the stack are
// packed. Win64 still gives srcwidth, srcheight and src_unit a full slot each.
// Keep the Rust function public while routing guest calls through a bridge.
mod integer_blit {
    use super::*;

    /// `GpStatus GdipDrawImageRectRectI(...)`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe extern "win64" fn GdipDrawImageRectRectI(
        graphics: *mut c_void,
        image: *mut c_void,
        dstx: i32,
        dsty: i32,
        dstwidth: i32,
        dstheight: i32,
        srcx: i32,
        srcy: i32,
        srcwidth: i32,
        srcheight: i32,
        src_unit: u32,
        image_attributes: *const c_void,
        callback: *const c_void,
        callback_data: *mut c_void,
    ) -> GpStatus {
        gdip_draw_image_rect_rect_impl(
            graphics,
            image,
            dstx as f32,
            dsty as f32,
            dstwidth as f32,
            dstheight as f32,
            srcx as f32,
            srcy as f32,
            srcwidth as f32,
            srcheight as f32,
            src_unit,
            image_attributes,
            callback,
            callback_data,
        )
    }
}
pub use integer_blit::GdipDrawImageRectRectI;
crate::win64_bridge!(fn GdipDrawImageRectRectI(
    *mut c_void, *mut c_void, i32, i32, i32, i32, i32, i32, i32, i32, u32,
    *const c_void, *const c_void, *mut c_void
) -> GpStatus);

unsafe extern "win64" fn gdip_draw_image_rect_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(info) = image_info(image).filter(|i| !i.recording) else {
        return STATUS_INVALID_PARAMETER;
    };
    let src = info.bounds;
    gdip_draw_image_rect_rect_impl(
        graphics,
        image,
        x,
        y,
        width,
        height,
        src.x,
        src.y,
        src.width,
        src.height,
        UNIT_PIXEL,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}
crate::win64_bridge!(fn gdip_draw_image_rect_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

/// `GpStatus GdipDrawImageRectI(GpGraphics *graphics, GpImage *image, INT x, INT y, INT width, INT height)`.
pub unsafe extern "win64" fn GdipDrawImageRectI(
    graphics: *mut c_void,
    image: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    gdip_draw_image_rect_impl(graphics, image, x as f32, y as f32, width as f32, height as f32)
}

unsafe extern "win64" fn gdip_draw_image_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    x: f32,
    y: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(info) = image_info(image).filter(|i| !i.recording) else {
        return STATUS_INVALID_PARAMETER;
    };
    let src = info.bounds;
    image_ops::gdip_draw_image_point_rect(
        graphics, image, x, y, src.x, src.y, src.width, src.height, UNIT_PIXEL,
    )
}
crate::win64_bridge!(fn gdip_draw_image_impl(*mut c_void, *mut c_void, f32, f32) -> GpStatus);

/// `GpStatus GdipDrawImageI(GpGraphics *graphics, GpImage *image, INT x, INT y)`.
pub unsafe extern "win64" fn GdipDrawImageI(
    graphics: *mut c_void,
    image: *mut c_void,
    x: i32,
    y: i32,
) -> GpStatus {
    gdip_draw_image_impl(graphics, image, x as f32, y as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, SetPixel,
    };

    #[repr(C)]
    struct StartupInput {
        version: u32,
        _pad: u32,
        debug_cb: usize,
        suppress_bg: BOOL,
        suppress_ext: BOOL,
    }

    #[repr(C)]
    struct StartupOutput {
        hook: usize,
        unhook: usize,
    }

    fn make_bmi32(w: i32, h: i32) -> [u8; 40] {
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&w.to_le_bytes());
        bmi[8..12].copy_from_slice(&h.to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        bmi
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn wine12_integer_blit_uses_qword_stack_slots() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut src, mut dst, mut gfx) = (null, null, null);
            for out in [&mut src, &mut dst] {
                assert_eq!(GdipCreateBitmapFromScan0(2, 3, 0, PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(), out), STATUS_OK);
            }
            assert_eq!(GdipBitmapSetPixel(src, 1, 2, 0xff012345), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut gfx), STATUS_OK);
            assert_eq!(GdipSetInterpolationMode(gfx, INTERPOLATION_MODE_NEAREST_NEIGHBOR), STATUS_OK);
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", 176),
                Some(GdipDrawImageRectRectI::bridge as *const ()));
            let status = GdipDrawImageRectRectI::bridge(
                gfx as u64, src as u64, 0, 0, 2, 3, 0, 0,
                0xdead_beef_0000_0002, 0xcafe_babe_0000_0003, UNIT_PIXEL as u64, 0, 0, 0, 0, 0,
                0.0, 0.0, 0.0, 0.0,
            );
            assert_eq!(status, STATUS_OK);
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(dst, 1, 2, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xff012345);
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_image_adjustment_fallback_and_unaligned_palette() {
        unsafe {
            let token = start_gdiplus();
            let (mut attr, mut clone) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
            let map = [[0xff102030, 0xff4080ff], [0xff102030, 0xffff0000]];
            assert_eq!(GdipSetImageAttributesRemapTable(attr, 0, 1, 2, map.as_ptr()), STATUS_OK);
            assert_eq!(GdipSetImageAttributesColorKeys(attr, 1, 1, 0xaabbcc, 0xaabbcc), STATUS_OK);
            assert_eq!(gdip_set_image_attributes_gamma(attr, 0, 1, 0.0), STATUS_INVALID_PARAMETER);
            assert_eq!(gdip_set_image_attributes_gamma(attr, 0, 1, 2.0), STATUS_OK);
            assert_eq!(GdipCloneImageAttributes(attr, &mut clone), STATUS_OK);
            assert_eq!(GdipResetImageAttributes(attr, 0), STATUS_OK);
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);

            let mut raw = [0xa5u8;18];
            let palette = raw.as_mut_ptr().add(1).cast::<u32>();
            palette.cast::<[u32;4]>().write_unaligned([0,2,0xff102030,0x20aabbcc]);
            assert_eq!(GdipGetImageAttributesAdjustedPalette(clone, palette, 0), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetImageAttributesAdjustedPalette(clone, palette, 1), STATUS_OK);
            assert_eq!(palette.cast::<[u32;4]>().read_unaligned(), [0,2,0xff1040ff,0]);
            assert_eq!((raw[0], raw[17]), (0xa5,0xa5));
            assert_eq!(GdipSetImageAttributesNoOp(clone, 0, 1), STATUS_OK);
            palette.add(2).write_unaligned(0xff102030);
            assert_eq!(GdipGetImageAttributesAdjustedPalette(clone, palette, 1), STATUS_OK);
            assert_eq!(palette.add(2).read_unaligned(), 0xff102030);
            assert_eq!(GdipSetImageAttributesNoOp(clone, 1, 0), STATUS_OK);
            assert_eq!(GdipGetImageAttributesAdjustedPalette(clone, palette, 1), STATUS_OK);
            assert_eq!(palette.add(2).read_unaligned(), 0xff1040ff);
            assert_eq!(GdipDisposeImageAttributes(clone), STATUS_OK);
            assert_eq!(GdipDisposeImageAttributes(clone), STATUS_INVALID_PARAMETER);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_affine_draw_uses_source_units_color_matrix_and_wrap() {
        unsafe {
            let token = start_gdiplus();
            let null: *mut c_void = std::ptr::null_mut();
            let (mut src, mut dst, mut gfx, mut attr) = (null, null, null, null);
            assert_eq!(GdipCreateBitmapFromScan0(2, 1, 0, PIXEL_FORMAT_32BPP_ARGB, null.cast(), &mut src), STATUS_OK);
            assert_eq!(GdipCreateBitmapFromScan0(4, 4, 0, PIXEL_FORMAT_32BPP_ARGB, null.cast(), &mut dst), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, 0xffff0000), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 1, 0, 0xff00ff00), STATUS_OK);
            assert_eq!(GdipBitmapSetResolution(src, 144.0, 72.0), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut gfx), STATUS_OK);
            assert_eq!(GdipSetInterpolationMode(gfx, INTERPOLATION_MODE_NEAREST_NEIGHBOR), STATUS_OK);
            assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
            let mut swap = [[0.0;5];5];
            for i in 0..5 { swap[i][i] = 1.0; }
            swap.swap(0,2);
            assert_eq!(GdipSetImageAttributesColorMatrix(attr, 1, 1, &swap, std::ptr::null(), 2), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSetImageAttributesColorMatrix(attr, 1, 1, &swap, std::ptr::null(), 0), STATUS_OK);
            let pts = [GpPoint{x:2,y:0},GpPoint{x:2,y:2},GpPoint{x:1,y:0}];
            assert_eq!(GdipDrawImagePointsRectI(gfx, src, pts.as_ptr(), 3, 0, 0, 1, 1, 3, attr, null, null), STATUS_OK);
            let pixel = |x, y| {
                let mut c = 0;
                assert_eq!(GdipBitmapGetPixel(dst, x, y, &mut c), STATUS_OK);
                c
            };
            assert_eq!(pixel(1,0), 0xff0000ff);
            assert_eq!(pixel(1,1), 0xff00ff00);
            assert_eq!(pixel(0,0), 0);
            assert_eq!(GdipDrawImagePointsI(gfx, src, pts.as_ptr(), 2), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSetImageAttributesWrapMode(attr, 1, 0, 0), STATUS_OK);
            assert_eq!(GdipDrawImageRectRectI(gfx,src,0,3,4,1,0,0,4,1,UNIT_PIXEL,attr,null,null), STATUS_OK);
            assert_eq!([pixel(0,3),pixel(1,3),pixel(2,3),pixel(3,3)],
                [0xff0000ff,0xff00ff00,0xff00ff00,0xff0000ff]);
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn rgba8_surface_encoder_is_bounded_and_preserves_color_order() {
        let input = vec![255, 0, 0, 255, 0, 0, 255, 255];
        for gif in [false, true] {
            assert!(encode_rgba8(0, 1, vec![], gif).is_none());
            assert!(encode_rgba8(1, u32::MAX, vec![], gif).is_none());
            assert!(encode_rgba8(1, 1, input.clone(), gif).is_none());
            assert!(encode_rgba8(2, 2, input.clone(), gif).is_none());
            let bytes = encode_rgba8(2, 1, input.clone(), gif).unwrap();
            let frame = apple_imageio::decode_frame(&bytes, 0).unwrap();
            assert_eq!(frame.raw_format, if gif { IMAGE_FORMAT_GIF } else { IMAGE_FORMAT_TIFF });
            assert_eq!((frame.width, frame.height, frame.count), (2, 1, 1));
            assert_eq!(frame.pixels, [0, 0, 255, 255, 255, 0, 0, 255]);
        }
    }

    #[test]
    fn raw_gray_and_ink_channels_report_native_rendering_limits() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut::<c_void>();
            for format in [PIXEL_FORMAT_16BPP_GRAYSCALE, PIXEL_FORMAT_32BPP_CMYK] {
                let mut image = null;
                assert_eq!(GdipCreateBitmapFromScan0(2, 1, 0, format, null.cast(), &mut image), STATUS_OK);
                let mut value = 0;
                assert_eq!(GdipGetImagePixelFormat(image, &mut value), STATUS_OK);
                assert_eq!(value, format);
                let mut flags = u32::MAX;
                assert_eq!(GdipGetImageFlags(image, &mut flags), STATUS_OK);
                assert_eq!(flags, 0);
                let mut hbitmap = 1;
                assert_eq!(GdipCreateHBITMAPFromBitmap(image, &mut hbitmap, 0), STATUS_INVALID_PARAMETER);
                assert_eq!(hbitmap, 0);
                let mut other = image;
                assert_eq!(GdipGetImageThumbnail(image, 0, 0, &mut other, null, null), STATUS_OUT_OF_MEMORY);
                assert!(other.is_null());
                if format == PIXEL_FORMAT_16BPP_GRAYSCALE {
                    assert_eq!(GdipGetImageGraphicsContext(image, &mut other), STATUS_OUT_OF_MEMORY);
                    assert!(other.is_null());
                }
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_encoder_list_is_bounded_and_self_contained() {
        unsafe {
            let token = start_gdiplus();
            let mut image = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut image),
                STATUS_OK
            );
            let mut bytes = 99;
            assert_eq!(
                GdipGetEncoderParameterListSize(image, &CLSID_PNG_CODEC, &mut bytes),
                STATUS_OK
            );
            assert_eq!(bytes, 0);
            assert_eq!(
                GdipGetEncoderParameterListSize(image, &[0; 16], &mut bytes),
                STATUS_UNKNOWN_IMAGE_FORMAT
            );
            assert_eq!(
                GdipGetEncoderParameterListSize(image, std::ptr::null(), &mut bytes),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetEncoderParameterListSize(image, &CLSID_JPEG_CODEC, &mut bytes),
                STATUS_OK
            );
            assert_eq!(bytes, 48);
            let mut raw = [0xcd_u8; 50];
            let buf = raw.as_mut_ptr().add(1);
            assert_eq!(
                GdipGetEncoderParameterList(image, &CLSID_JPEG_CODEC, 47, buf.cast()),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(raw, [0xcd; 50]);
            assert_eq!(
                GdipGetEncoderParameterList(image, &CLSID_JPEG_CODEC, bytes, buf.cast()),
                STATUS_OK
            );
            assert_eq!(buf.cast::<u32>().read_unaligned(), 1);
            assert_eq!(
                buf.add(8).cast::<[u8; 16]>().read_unaligned(),
                ENCODER_QUALITY_GUID
            );
            assert_eq!(buf.add(24).cast::<[u32; 2]>().read_unaligned(), [1, 6]);
            assert_eq!(buf.add(32).cast::<*mut u8>().read_unaligned(), buf.add(40));
            assert_eq!(buf.add(40).cast::<[u32; 2]>().read_unaligned(), [0, 100]);
            assert_eq!((raw[0], raw[49]), (0xcd, 0xcd));
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(
                GdipGetEncoderParameterListSize(image, &CLSID_JPEG_CODEC, &mut bytes),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_pen_units_and_solid_brush_copies_are_independent() {
        unsafe {
            let token = start_gdiplus();
            let mut pen = std::ptr::null_mut();
            let mut brush = std::ptr::null_mut();
            assert_eq!(GdipCreateSolidFill(0xff123456, &mut brush), STATUS_OK);
            assert_eq!(gdip_create_pen2(brush, 2.0, 0, &mut pen), STATUS_OK);
            assert_eq!(GdipSetSolidFillColor(brush, 0xff654321), STATUS_OK);
            let mut color = 0;
            assert_eq!(GdipGetPenColor(pen, &mut color), STATUS_OK);
            assert_eq!(color, 0xff123456);
            let mut copy = std::ptr::null_mut();
            assert_eq!(GdipClonePen(pen, &mut copy), STATUS_OK);
            assert_eq!(GdipSetPenBrushFill(copy, brush), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipGetPenColor(copy, &mut color), STATUS_OK);
            assert_eq!(color, 0xff654321);
            let mut raw = [0xcd_u8; 6];
            let unit = raw.as_mut_ptr().add(1).cast::<u32>();
            for value in [0, 2, 3, 4, 5, 6] {
                assert_eq!(GdipSetPenUnit(pen, value), STATUS_OK);
                assert_eq!(GdipGetPenUnit(pen, unit), STATUS_OK);
                assert_eq!(unit.read_unaligned(), value);
            }
            for value in [1, 7, u32::MAX] {
                assert_eq!(GdipSetPenUnit(pen, value), STATUS_INVALID_PARAMETER);
            }
            assert_eq!(GdipGetPenUnit(pen, unit), STATUS_OK);
            assert_eq!(unit.read_unaligned(), 6);
            assert_eq!(GdipGetPenUnit(copy, unit), STATUS_OK);
            assert_eq!(unit.read_unaligned(), 0);
            assert_eq!((raw[0], raw[5]), (0xcd, 0xcd));
            assert_eq!(GdipDeletePen(copy), STATUS_OK);
            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipSetPenUnit(pen, 0), STATUS_INVALID_PARAMETER);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_custom_line_cap_roundtrip_and_bridge() {
        unsafe {
            let tok = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut path, mut cap, mut copy, mut pen) = (null, null, null, null);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, -1, -2, 2, 2), STATUS_OK);
            assert_eq!(
                gdip_create_custom_line_cap(null, null, 0, 0.0, &mut cap),
                STATUS_INVALID_PARAMETER
            );
            #[cfg(target_arch = "aarch64")]
            assert_eq!(
                gdip_create_custom_line_cap::bridge(
                    0,
                    path as u64,
                    0,
                    0,
                    &mut cap as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.0,
                    0.0,
                    0.0,
                    f64::from_bits(0.75_f32.to_bits() as u64)
                ),
                STATUS_OK
            );
            #[cfg(not(target_arch = "aarch64"))]
            assert_eq!(
                gdip_create_custom_line_cap(null, path, 0, 0.75, &mut cap),
                STATUS_OK
            );
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            let mut inset = 0.0;
            assert_eq!(GdipGetCustomLineCapBaseInset(cap, &mut inset), STATUS_OK);
            assert_eq!(inset, 0.75);
            let mut storage = [0xcc_u8; 10];
            let start = storage.as_mut_ptr().add(1).cast::<u32>();
            let end = storage.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(
                GdipGetCustomLineCapStrokeCaps(null, start, end),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetCustomLineCapStrokeCaps(cap, start, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, [0xcc; 10]);
            assert_eq!(GdipGetCustomLineCapStrokeCaps(cap, start, end), STATUS_OK);
            assert_eq!((start.read_unaligned(), end.read_unaligned()), (0, 0));
            assert_eq!(GdipSetCustomLineCapStrokeCaps(cap, 1, 2), STATUS_OK);
            assert_eq!(
                GdipSetCustomLineCapStrokeCaps(cap, 0x11, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipSetCustomLineCapStrokeCaps(cap, 0, 0x11),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipCreatePen1(0xff223344, 1.0, 0, &mut pen), STATUS_OK);
            assert_eq!(GdipSetPenCustomEndCap(pen, cap), STATUS_OK);
            assert_eq!(GdipSetCustomLineCapStrokeCaps(cap, 3, 3), STATUS_OK);
            assert_eq!(GdipDeleteCustomLineCap(cap), STATUS_OK);
            assert_eq!(GdipGetPenCustomEndCap(pen, &mut copy), STATUS_OK);
            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipGetCustomLineCapStrokeCaps(copy, start, end), STATUS_OK);
            assert_eq!((start.read_unaligned(), end.read_unaligned()), (1, 2));
            assert_eq!((storage[0], storage[9]), (0xcc, 0xcc));
            assert_eq!(
                GdipGetAdjustableArrowCapWidth(copy, &mut inset),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteCustomLineCap(copy), STATUS_OK);
            assert_eq!(gdip_create_adjustable_arrow_cap(4.0, 2.0, 1, &mut cap), STATUS_OK);
            assert_eq!(GdipGetCustomLineCapBaseInset(cap, &mut inset), STATUS_OK);
            assert_eq!(inset, 2.0);
            assert_eq!(gdip_set_adjustable_arrow_cap_width(cap, 0.0), STATUS_OK);
            assert_eq!(GdipGetCustomLineCapBaseInset(cap, &mut inset), STATUS_OK);
            assert_eq!(inset, 0.0);
            assert_eq!(GdipDeleteCustomLineCap(cap), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn wine12_path_data_transform_and_copy_boundaries() {
        unsafe {
            let tok = start_gdiplus();
            let (mut path, mut copy, mut matrix) =
                (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(GdipCreatePath(1, &mut path), STATUS_OK);
            assert_eq!(GdipAddPathLineI(path, 1, 2, 3, 4), STATUS_OK);
            assert_eq!(GdipAddPathLineI(path, 3, 4, 5, 6), STATUS_OK);
            assert_eq!(GdipSetPathMarker(path), STATUS_OK);
            assert_eq!(GdipClosePathFigure(path), STATUS_OK);
            assert_eq!(GdipClonePath(path, &mut copy), STATUS_OK);
            assert_eq!(GdipResetPath(path), STATUS_OK);
            let mut count = -1;
            assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
            assert_eq!(count, 0);
            assert_eq!(GdipGetPointCount(copy, &mut count), STATUS_OK);
            assert_eq!(count, 3);
            assert_eq!(GdipCreateMatrix(&mut matrix), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(matrix, 2.0, -1.0, 0), STATUS_OK);
            assert_eq!(GdipTransformPath(copy, matrix), STATUS_OK);
            let mut rect = GpRect::default();
            assert_eq!(
                GdipGetPathWorldBoundsI(copy, &mut rect, std::ptr::null_mut(), std::ptr::null_mut()),
                STATUS_OK
            );
            assert_eq!(
                rect,
                GpRect {
                    x: 3,
                    y: 1,
                    width: 4,
                    height: 4
                }
            );
            let mut pointbuf = [0xcd_u8; 26];
            let points = pointbuf.as_mut_ptr().add(1).cast::<GpPointF>();
            let mut types = [0xcc_u8; 4];
            let mut data = [0xaa_u8; 25];
            let ptr = data.as_mut_ptr().add(1);
            ptr.cast::<i32>().write_unaligned(2);
            ptr.add(8).cast::<*mut GpPointF>().write_unaligned(points);
            ptr.add(16).cast::<*mut u8>().write_unaligned(types.as_mut_ptr());
            assert_eq!(GdipGetPathData(copy, ptr), STATUS_OUT_OF_MEMORY);
            assert_eq!(GdipGetPathPoints(copy, points, 2), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(pointbuf, [0xcd; 26]);
            ptr.cast::<i32>().write_unaligned(4);
            assert_eq!(GdipGetPathData(copy, ptr), STATUS_OK);
            assert_eq!(ptr.cast::<i32>().read_unaligned(), 3);
            assert_eq!(types, [0, 1, 0xa1, 0xcc]);
            assert_eq!(points.add(2).read_unaligned(), GpPointF { x: 7.0, y: 5.0 });
            assert_eq!((pointbuf[0], pointbuf[25]), (0xcd, 0xcd));
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeletePath(copy), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn wine12_path_winding_and_coverage_match_bitmap_pixels() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut bitmap, mut g, mut brush, mut path) = (null, null, null, null);
            assert_eq!(GdipCreateBitmapFromScan0(32, 24, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut bitmap), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(bitmap, &mut g), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff801122, &mut brush), STATUS_OK);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            let rects = [GpRect { x: 2, y: 2, width: 20, height: 16 }, GpRect { x: 6, y: 6, width: 10, height: 8 }];
            assert_eq!(GdipAddPathRectanglesI(path, rects.as_ptr(), 2), STATUS_OK);
            let pixel = |x, y| {
                let mut v = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut v), STATUS_OK);
                v
            };
            let mut hit = -1;
            assert_eq!(GdipIsVisiblePathPointI(path, 8, 8, null, &mut hit), STATUS_OK);
            assert_eq!(hit, 0);
            assert_eq!(GdipFillPath(g, brush, path), STATUS_OK);
            assert_eq!(pixel(8, 8), 0);
            assert_eq!(pixel(3, 3), 0xff801122);
            assert_eq!(GdipSetPathFillMode(path, 1), STATUS_OK);
            assert_eq!(GdipIsVisiblePathPointI(path, 8, 8, null, &mut hit), STATUS_OK);
            assert_eq!(hit, 1);
            assert_eq!(GdipGraphicsClear(g, 0), STATUS_OK);
            assert_eq!(GdipTranslateWorldTransform(g, 4.0, 1.0, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipFillPath(g, brush, path), STATUS_OK);
            assert_eq!(pixel(12, 9), 0xff801122);
            assert_eq!(pixel(3, 3), 0);
            assert_eq!(GdipResetWorldTransform(g), STATUS_OK);
            for mode in [4, 5] {
                assert_eq!(GdipGraphicsClear(g, 0), STATUS_OK);
                assert_eq!(GdipSetSmoothingMode(g, mode), STATUS_OK);
                assert_eq!(GdipFillEllipseI(g, brush, 2, 2, 20, 16), STATUS_OK);
                assert_eq!(pixel(12, 10), 0xff801122);
                assert_eq!(pixel(2, 2), 0);
                assert!((1..255).contains(&(pixel(12, 2) >> 24)));
            }
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_ellipse_bezier_and_curve_paths_are_drawable() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut bitmap, mut g, mut pen, mut path) = (null, null, null, null);
            assert_eq!(GdipCreateBitmapFromScan0(32, 24, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut bitmap), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(bitmap, &mut g), STATUS_OK);
            assert_eq!(GdipCreatePen1(0xffffffff, 2.0, UNIT_PIXEL, &mut pen), STATUS_OK);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(gdip_add_path_arc_i(path, 0, 0, 0, 10, 0.0, 90.0), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipAddPathEllipseI(path, 2, 3, 24, 16), STATUS_OK);
            let mut count = -1;
            assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
            assert_eq!(count, 13);
            let mut types = [0; 13];
            assert_eq!(GdipGetPathTypes(path, types.as_mut_ptr(), 13), STATUS_OK);
            assert_eq!((types[0], types[1], types[12]), (0, 3, 0x83));
            assert_eq!(gdip_flatten_path(path, null, 0.25), STATUS_OK);
            assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
            assert!(count > 13);
            assert_eq!(GdipReversePath(path), STATUS_OK);
            assert_eq!(GdipDrawPath(g, pen, path), STATUS_OK);
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(bitmap, 14, 3, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xffffffff);
            let mut raw = [0xfe_u8; 34];
            let vertices = raw.as_mut_ptr().add(1).cast::<GpPoint>();
            for (i,(x,y)) in [(1,8),(5,6),(10,12),(16,9)].into_iter().enumerate() {
                vertices.add(i).write_unaligned(GpPoint{x,y});
            }
            assert_eq!(gdip_draw_curve3_i(g, pen, vertices, 4, 2, 2, 0.5), STATUS_INVALID_PARAMETER);
            assert_eq!(gdip_draw_curve3_i(g, pen, vertices, 4, 1, 2, 0.5), STATUS_OK);
            assert_eq!((raw[0], raw[33]), (0xfe, 0xfe));
            #[cfg(target_arch = "aarch64")]
            {
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", 148), Some(gdip_draw_bezier_i::bridge as *const ()));
                assert_eq!(gdip_draw_bezier_i::bridge(g as u64, pen as u64, 2, 20, 7, 20, 12, 20,
                        0x8888_0000_0000_001a, 0x9999_0000_0000_0014, 0, 0, 0, 0, 0, 0,
                        0.0, 0.0, 0.0, 0.0), STATUS_OK);
                assert_eq!(GdipBitmapGetPixel(bitmap, 23, 20, &mut pixel), STATUS_OK);
                assert_eq!(pixel, 0xffffffff);
            }
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_strokes_honor_unit_dash_compound_and_custom_cap() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut bitmap, mut g, mut pen, mut path, mut cap) = (null, null, null, null, null);
            assert_eq!(GdipCreateBitmapFromScan0(32, 24, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut bitmap), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(bitmap, &mut g), STATUS_OK);
            assert_eq!(GdipSetSmoothingMode(g, 3), STATUS_OK);
            assert_eq!(GdipCreatePen1(0xffff0000, 2.0, 0, &mut pen), STATUS_OK);
            let pixel = |x, y| {
                let mut v = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut v), STATUS_OK);
                v
            };
            assert_eq!(GdipScaleWorldTransform(g, 2.0, 2.0, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipDrawLineI(g, pen, 1, 4, 14, 4), STATUS_OK);
            assert_eq!(pixel(8, 6), 0xffff0000);
            assert_eq!(GdipSetPenUnit(pen, UNIT_PIXEL), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g, 0), STATUS_OK);
            assert_eq!(GdipDrawLineI(g, pen, 1, 4, 14, 4), STATUS_OK);
            assert_eq!(pixel(8, 6), 0);
            assert_eq!(pixel(8, 7), 0xffff0000);
            assert_eq!(GdipResetWorldTransform(g), STATUS_OK);
            assert_eq!(GdipSetPenWidth(pen, 1.0), STATUS_OK);
            assert_eq!(gdip_create_adjustable_arrow_cap(6.0, 6.0, 1, &mut cap), STATUS_OK);
            assert_eq!(GdipSetPenCustomEndCap(pen, cap), STATUS_OK);
            assert_eq!(GdipDeleteCustomLineCap(cap), STATUS_OK);
            assert_eq!(GdipDrawLineI(g, pen, 2, 10, 22, 10), STATUS_OK);
            assert_eq!(pixel(17, 12), 0xffff0000);
            assert_eq!(pixel(20, 12), 0);
            assert_eq!(GdipSetPenEndCap(pen, 0), STATUS_OK);
            assert_eq!(GdipSetPenDashArray(pen, [2.0, 2.0].as_ptr(), 2), STATUS_OK);
            assert_eq!(GdipSetPenDashArray(pen, [0.0, 2.0].as_ptr(), 2), STATUS_INVALID_PARAMETER);
            let mut raw = [0xfe_u8; 10];
            let dashes = raw.as_mut_ptr().add(1).cast::<f32>();
            assert_eq!(GdipGetPenDashArray(pen, dashes, 2), STATUS_OK);
            assert_eq!((dashes.read_unaligned(), dashes.add(1).read_unaligned()), (2.0,2.0));
            assert_eq!((raw[0],raw[9]), (0xfe,0xfe));
            assert_eq!(GdipDrawLineI(g, pen, 2, 16, 22, 16), STATUS_OK);
            assert_eq!((pixel(3, 16), pixel(4, 16), pixel(7, 16)), (0xffff0000, 0, 0xffff0000));
            assert_eq!(GdipSetPenDashStyle(pen, 0), STATUS_OK);
            assert_eq!(GdipSetPenWidth(pen, 4.0), STATUS_OK);
            assert_eq!(GdipSetPenCompoundArray(pen, [0.0,0.25,0.75,1.0].as_ptr(), 4), STATUS_OK);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(GdipAddPathLineI(path, 2, 20, 22, 20), STATUS_OK);
            let mut hit = -1;
            assert_eq!(GdipIsOutlineVisiblePathPointI(path, 10, 20, pen, g, &mut hit), STATUS_OK);
            assert_eq!(hit, 0);
            assert_eq!(GdipIsOutlineVisiblePathPointI(path, 10, 21, pen, g, &mut hit), STATUS_OK);
            assert_eq!(hit, 1);
            assert_eq!(gdip_widen_path(path, pen, null, 0.25), STATUS_OK);
            assert_eq!(GdipIsVisiblePathPointI(path, 10, 21, null, &mut hit), STATUS_OK);
            assert_eq!(hit, 1);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_path_iterators_own_snapshots_and_independent_cursors() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut path, mut iter, mut dst) = (null, null, null);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(GdipCreatePath(1, &mut dst), STATUS_OK);
            assert_eq!(GdipAddPathLineI(path, 1, 2, 3, 4), STATUS_OK);
            assert_eq!(GdipSetPathMarker(path), STATUS_OK);
            assert_eq!(GdipAddPathEllipseI(path, 4, 5, 10, 20), STATUS_OK);
            assert_eq!(GdipCreatePathIter(&mut iter, path), STATUS_OK);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            let (mut n,mut start,mut end,mut closed) = (-1,-1,-1,-1);
            let mut ty = 0xff;
            assert_eq!(GdipPathIterGetCount(iter, &mut n), STATUS_OK);
            assert_eq!(n, 15);
            assert_eq!(GdipPathIterGetSubpathCount(iter, &mut n), STATUS_OK);
            assert_eq!(n, 2);
            assert_eq!(GdipPathIterHasCurve(iter, &mut n), STATUS_OK);
            assert_eq!(n, 1);
            assert_eq!(GdipPathIterNextPathType(iter, &mut n, &mut ty, &mut start, &mut end), STATUS_OK);
            assert_eq!(n, 0);
            assert_eq!(GdipPathIterNextSubpath(iter, &mut n, &mut start, &mut end, &mut closed), STATUS_OK);
            assert_eq!((n,start,end,closed), (2,0,1,0));
            assert_eq!(GdipPathIterNextPathType(iter, &mut n, &mut ty, &mut start, &mut end), STATUS_OK);
            assert_eq!((n,ty,start,end), (2,1,0,1));
            assert_eq!(GdipPathIterNextMarkerPath(iter, &mut n, dst), STATUS_OK);
            assert_eq!(n,2);
            assert_eq!(GdipPathIterNextSubpathPath(iter, &mut n, dst, &mut closed), STATUS_OK);
            assert_eq!((n,closed),(13,1));
            assert_eq!(GdipGetPointCount(dst,&mut n), STATUS_OK);
            assert_eq!(n,13);
            assert_eq!(GdipPathIterNextMarker(iter,&mut n,&mut start,&mut end), STATUS_OK);
            assert_eq!((n,start,end),(13,2,14));
            assert_eq!(GdipPathIterNextSubpath(iter,&mut n,&mut start,&mut end,&mut closed), STATUS_OK);
            assert_eq!((n,start,end,closed),(0,0,0,1));
            assert_eq!(GdipPathIterRewind(iter), STATUS_OK);
            let mut raw = [0xcc_u8;18];
            let pts = raw.as_mut_ptr().add(1).cast::<GpPointF>();
            let mut types = [0x7f_u8;3];
            assert_eq!(GdipPathIterCopyData(iter,&mut n,pts,types.as_mut_ptr(),1,15), STATUS_OK);
            assert_eq!(n,0);
            assert_eq!(raw,[0xcc;18]);
            assert_eq!(GdipPathIterEnumerate(iter,&mut n,pts,types.as_mut_ptr(),2), STATUS_OK);
            assert_eq!((n,types),(2,[0,0x21,0x7f]));
            assert_eq!(pts.add(1).read_unaligned(),GpPointF{x:3.0,y:4.0});
            assert_eq!((raw[0],raw[17]),(0xcc,0xcc));
            assert_eq!(GdipDeletePathIter(iter), STATUS_OK);
            assert_eq!(GdipPathIterRewind(iter), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipDeletePath(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_page_container_and_source_copy_affect_pixels() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut bitmap,mut g,mut brush,mut derived) = (null,null,null,null);
            assert_eq!(GdipCreateBitmapFromScan0(32,24,0,PIXEL_FORMAT_32BPP_ARGB,std::ptr::null_mut(),&mut bitmap), STATUS_OK);
            assert_eq!(GdipBitmapSetResolution(bitmap,144.0,96.0), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(bitmap,&mut g), STATUS_OK);
            assert_eq!(GdipCreateBitmapFromGraphics(3,5,g,&mut derived), STATUS_OK);
            let mut dpi = 0.0;
            assert_eq!(GdipGetImageHorizontalResolution(derived,&mut dpi), STATUS_OK);
            assert_eq!(dpi,144.0);
            assert_eq!(GdipDisposeImage(derived), STATUS_OK);
            let (mut saved,mut container)=(0,0);
            assert_eq!(GdipSaveGraphics(g,&mut saved), STATUS_OK);
            assert_eq!(GdipSetPageUnit(g,0), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSetPageUnit(g,3), STATUS_OK);
            assert_eq!(gdip_set_page_scale(g,0.0), STATUS_INVALID_PARAMETER);
            assert_eq!(gdip_set_page_scale(g,1.5), STATUS_OK);
            assert_eq!(GdipTranslateWorldTransform(g,1.0,2.0,MATRIX_ORDER_APPEND), STATUS_OK);
            let mut pt = GpPoint{x:2,y:3};
            assert_eq!(GdipTransformPointsI(g,2,0,&mut pt,1), STATUS_OK);
            assert_eq!(pt,GpPoint{x:9,y:10});
            assert_eq!(GdipTransformPointsI(g,0,2,&mut pt,1), STATUS_OK);
            assert_eq!(pt,GpPoint{x:2,y:3});
            assert_eq!(GdipTransformPointsI(g,3,2,&mut pt,1), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipBeginContainer2(g,&mut container), STATUS_OK);
            assert_ne!(saved,container);
            assert_eq!(GdipSetRenderingOrigin(g,-9,8), STATUS_OK);
            assert_eq!(GdipSetTextContrast(g,9), STATUS_OK);
            assert_eq!(GdipSetTextRenderingHint(g,4), STATUS_OK);
            assert_eq!(GdipSetTextRenderingHint(g,6), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipEndContainer(g,container), STATUS_OK);
            let mut contrast=0;
            assert_eq!(GdipGetTextContrast(g,&mut contrast), STATUS_OK);
            assert_eq!(contrast,4);
            assert_eq!(GdipGraphicsClear(g,0xff123456), STATUS_OK);
            assert_eq!(GdipSetCompositingMode(g,1), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0x80112233,&mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g,brush,2,3,2,2), STATUS_OK);
            let mut px=0;
            assert_eq!(GdipBitmapGetPixel(bitmap,9,10,&mut px), STATUS_OK);
            assert_eq!(px,0x80112233);
            assert_eq!(GdipBitmapGetPixel(bitmap,2,3,&mut px), STATUS_OK);
            assert_eq!(px,0xff123456);
            assert_eq!(GdipRestoreGraphics(g,saved), STATUS_OK);
            assert_eq!(GdipTransformPointsI(g,2,0,&mut pt,1), STATUS_OK);
            assert_eq!(pt,GpPoint{x:2,y:3});
            assert_eq!(GdipGetCompositingMode(g,&mut contrast), STATUS_OK);
            assert_eq!(contrast,0);
            assert_eq!(GdipFlush(g,1), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_region_data_prefix_and_unaligned_roundtrip() {
        unsafe {
            let token=start_gdiplus();
            let (mut r,mut other,mut parsed)=(std::ptr::null_mut(),std::ptr::null_mut(),std::ptr::null_mut());
            let mut raw=[0xeeu8;180];
            let dst=raw.as_mut_ptr().add(1);
            let word=|i:usize| dst.cast::<u32>().add(i).read_unaligned();
            let mut needed=0;
            assert_eq!(GdipCreateRegion(&mut r),STATUS_OK);
            assert_eq!(GdipGetRegionDataSize(r,&mut needed),STATUS_OK);
            assert_eq!(needed,20);
            assert_eq!(GdipGetRegionData(r,dst,0,&mut needed),STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetRegionData(r,dst,4,&mut needed),STATUS_INSUFFICIENT_BUFFER);
            assert_eq!((needed,word(0)),(4,0xeeeeeeee));
            assert_eq!(GdipGetRegionData(r,dst,20,&mut needed),STATUS_OK);
            assert_eq!([0,1,2,3,4].map(word),[12,0,0xdbc01002,0,0x10000003]);
            assert_eq!(GdipSetEmpty(r),STATUS_OK);
            assert_eq!(GdipGetRegionData(r,dst,20,std::ptr::null_mut()),STATUS_OK);
            assert_eq!(word(4),0x10000002);

            let rect=|x,y,width,height| GpRect{x,y,width,height};
            assert_eq!(GdipCombineRegionRectI(r,&rect(10,20,100,200),0),STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(r,&rect(50,30,10,20),1),STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(r,&rect(100,300,30,50),3),STATUS_OK);
            assert_eq!(GdipCreateRegionRectI(&rect(200,100,133,266),&mut other),STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(other,&rect(20,10,40,66),2),STATUS_OK);
            assert_eq!(GdipCombineRegionRegion(r,other,5),STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(r,&rect(400,500,22,55),4),STATUS_OK);
            assert_eq!(GdipDeleteRegion(other),STATUS_OK);
            assert_eq!(GdipGetRegionDataSize(r,&mut needed),STATUS_OK);
            assert_eq!(needed,156);
            assert_eq!(GdipGetRegionData(r,dst,170,&mut needed),STATUS_OK);
            assert_eq!([0,1,2,3,4,5,6,7,8].map(word),[148,0,0xdbc01002,10,4,5,3,1,0x10000000]);
            assert_eq!(word(23),2);
            assert_eq!(word(38),55f32.to_bits());
            assert_eq!((raw[0],raw[157]),(0xee,0xee));
            assert_eq!(GdipCreateRegionRgnData(dst,155,&mut parsed),STATUS_INVALID_PARAMETER);
            assert!(parsed.is_null());
            assert_eq!(GdipCreateRegionRgnData(dst,156,&mut parsed),STATUS_OK);
            let mut again=[0u8;156];
            assert_eq!(GdipGetRegionData(parsed,again.as_mut_ptr(),156,&mut needed),STATUS_OK);
            assert_eq!(again.as_slice(),&raw[1..157]);
            assert_eq!(GdipTranslateRegionI(parsed,-1,2),STATUS_OK);
            assert_eq!(GdipGetRegionData(parsed,dst,156,&mut needed),STATUS_OK);
            assert_eq!((word(9),word(10)),(9f32.to_bits(),22f32.to_bits()));
            assert_eq!(GdipDeleteRegion(parsed),STATUS_OK);
            assert_eq!(GdipDeleteRegion(r),STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_region_data_preserves_path_records_and_rejects_truncation() {
        unsafe {
            let token=start_gdiplus();
            let (mut p,mut r,mut other)=(std::ptr::null_mut(),std::ptr::null_mut(),std::ptr::null_mut());
            let mut words=[0xeeeeeeeeu32;24];
            let bytes=words.as_mut_ptr().cast::<u8>();
            let mut n=0;
            assert_eq!(GdipCreatePath(0,&mut p),STATUS_OK);
            assert_eq!(GdipCreateRegionPath(p,&mut r),STATUS_OK);
            assert_eq!(GdipGetRegionData(r,bytes,96,&mut n),STATUS_OK);
            assert_eq!(n,36);
            assert_eq!(GdipCreateRegionRgnData(bytes,36,&mut other),STATUS_GENERIC_ERROR);
            assert_eq!(GdipDeleteRegion(r),STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(p,-2,3,10,20),STATUS_OK);
            assert_eq!(GdipCreateRegionPath(p,&mut r),STATUS_OK);
            assert_eq!(GdipDeletePath(p),STATUS_OK);
            assert_eq!(GdipGetRegionData(r,bytes,96,&mut n),STATUS_OK);
            assert_eq!(n,56);
            assert_eq!(&words[4..9],&[0x10000001,32,0xdbc01002,4,0x4000]);
            assert_eq!(words[9],0x0003fffe);
            assert_eq!(words[13],0x81010100);
            assert_eq!(GdipCreateRegionRgnData(bytes,n as i32,&mut other),STATUS_OK);
            assert_eq!(gdip_translate_region(other,0.5,0.25),STATUS_OK);
            assert_eq!(GdipGetRegionData(other,bytes,96,&mut n),STATUS_OK);
            assert_eq!(n,72);
            assert_eq!(&words[4..9],&[0x10000001,48,0xdbc01002,4,0]);
            assert_eq!(words[9],(-1.5f32).to_bits());
            assert_eq!(words[17],0x81010100);
            assert_eq!(GdipDeleteRegion(other),STATUS_OK);
            assert_eq!(GdipDeleteRegion(r),STATUS_OK);
            words[7]=1000;
            assert_eq!(GdipCreateRegionRgnData(words.as_ptr().cast(),72,&mut r),STATUS_INVALID_PARAMETER);
            assert!(r.is_null());
            // A prefix containing only a combine operator has no children.
            let malformed=[12u32,0,0xdbc01001,2,1];
            assert_eq!(GdipCreateRegionRgnData(malformed.as_ptr().cast(),20,&mut r),STATUS_INVALID_PARAMETER);
            assert!(r.is_null());
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_region_boolean_scans_hrgn_and_clip_roundtrip() {
        unsafe {
            let token = start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut bitmap,mut g,mut brush,mut region,mut clone,mut matrix,mut path)=(null,null,null,null,null,null,null);
            assert_eq!(GdipCreateBitmapFromScan0(20,16,0,PIXEL_FORMAT_32BPP_ARGB,std::ptr::null_mut(),&mut bitmap), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(bitmap,&mut g), STATUS_OK);
            let outer=GpRect{x:2,y:2,width:12,height:10};
            let hole=GpRect{x:6,y:4,width:4,height:5};
            assert_eq!(GdipCreateRegionRectI(&outer,&mut region), STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(region,&hole,4), STATUS_OK);
            assert_eq!(GdipCombineRegionRectI(region,&hole,6), STATUS_INVALID_PARAMETER);
            let mut hit=-1;
            assert_eq!(GdipIsVisibleRegionPointI(region,7,5,null,&mut hit), STATUS_OK);
            assert_eq!(hit,0);
            assert_eq!(GdipIsVisibleRegionPointI(region,5,5,g,&mut hit), STATUS_OK);
            assert_eq!(hit,1);
            assert_eq!(GdipCreateMatrix(&mut matrix), STATUS_OK);
            let mut count=0;
            assert_eq!(GdipGetRegionScansCount(region,&mut count,matrix),STATUS_OK);
            assert_eq!(count,4);
            let mut raw=[0xab_u8;66];
            let scans=raw.as_mut_ptr().add(1).cast::<GpRect>();
            let mut n=-1;
            assert_eq!(GdipGetRegionScansI(region,scans,&mut n,matrix),STATUS_OK);
            assert_eq!(n,4);
            assert_eq!((raw[0],raw[65]), (0xab,0xab));
            let mut hrgn=0;
            assert_eq!(GdipGetRegionHRgn(region,g,&mut hrgn),STATUS_OK);
            assert_ne!(hrgn,0);
            assert_eq!(GdipCreateRegionHrgn(hrgn,&mut clone),STATUS_OK);
            assert_eq!(GdipIsEqualRegion(region,clone,g,&mut hit),STATUS_OK);
            assert_eq!(hit,1);
            assert_eq!(GdipSetClipHrgn(g,hrgn,0), STATUS_OK);
            assert_eq!(crate::misc::gdi32::DeleteObject(hrgn),1);
            assert_eq!(GdipGraphicsClear(g,0xff123456),STATUS_OK);
            let pixel=|x,y| {
                let mut px=0;
                assert_eq!(GdipBitmapGetPixel(bitmap,x,y,&mut px),STATUS_OK);
                px
            };
            assert_eq!((pixel(1,1),pixel(3,3),pixel(7,5)), (0,0xff123456,0));
            let mut saved=0;
            assert_eq!(GdipSaveGraphics(g,&mut saved),STATUS_OK);
            assert_eq!(GdipTranslateClipI(g,5,2), STATUS_OK);
            assert_eq!(GdipIsVisiblePointI(g,3,3,&mut hit),STATUS_OK);
            assert_eq!(hit,0);
            assert_eq!(GdipRestoreGraphics(g,saved), STATUS_OK);
            assert_eq!(GdipIsVisiblePointI(g,3,3,&mut hit),STATUS_OK);
            assert_eq!(hit,1);
            assert_eq!(GdipSetClipRectI(g,8,0,12,16,1), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff00aa44,&mut brush), STATUS_OK);
            assert_eq!(GdipFillRegion(g,brush,region), STATUS_OK);
            assert_eq!((pixel(3,3),pixel(11,5)), (0xff123456,0xff00aa44));
            assert_eq!(GdipResetClip(g), STATUS_OK);
            assert_eq!(GdipCreatePath(0,&mut path), STATUS_OK);
            assert_eq!(GdipAddPathEllipseI(path,2,2,12,10), STATUS_OK);
            assert_eq!(GdipSetClipPath(g,path,0), STATUS_OK);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g,0xff0000ff), STATUS_OK);
            assert_eq!(pixel(8,7),0xff0000ff);
            assert_eq!(pixel(2,2),0xff123456);
            assert_eq!(GdipSetEmpty(region), STATUS_OK);
            assert_eq!(GdipIsEmptyRegion(region,g,&mut hit), STATUS_OK);
            assert_eq!(hit,1);
            assert_eq!(GdipSetInfinite(region), STATUS_OK);
            assert_eq!(GdipGetRegionHRgn(region,null,&mut hrgn), STATUS_OK);
            assert_eq!(hrgn,0);
            assert_eq!(GdipDeleteRegion(region), STATUS_OK);
            assert_eq!(GdipDeleteRegion(clone), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn reserved_path_and_cached_background_calls_leave_live_objects_untouched() {
        unsafe {
            let startup = [1usize, 0, 0];
            let mut token = 0;
            let null = std::ptr::null_mut();
            assert_eq!(GdiplusStartup(&mut token, startup.as_ptr().cast(), null), STATUS_OK);
            let (mut gradient, mut path, mut attributes) = (null, null, null);
            let points = [GpPoint { x: 1, y: 2 }, GpPoint { x: 3, y: 4 }];
            assert_eq!(GdipCreatePathGradientI(points.as_ptr(), 2, 4, &mut gradient), STATUS_OK);
            assert_eq!(GdipCreatePath(1, &mut path), STATUS_OK);
            assert_eq!(GdipCreateImageAttributes(&mut attributes), STATUS_OK);
            assert_eq!(GdipGetPathGradientPath(null, path), STATUS_NOT_IMPLEMENTED);
            assert_eq!(GdipGetPathGradientPath(gradient, null), STATUS_NOT_IMPLEMENTED);
            assert_eq!(GdipGetPathGradientPath(gradient, path), STATUS_NOT_IMPLEMENTED);
            assert_eq!(GdipSetPathGradientPath(gradient, path), STATUS_NOT_IMPLEMENTED);
            assert_eq!(GdipSetImageAttributesCachedBackground(attributes, 1), STATUS_NOT_IMPLEMENTED);
            let mut count = -1;
            assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
            assert_eq!(count, 0);
            assert_eq!(GdipGetPathGradientPointCount(gradient, &mut count), STATUS_OK);
            assert_eq!(count, 2);
            assert_eq!(GdipDisposeImageAttributes(attributes), STATUS_OK);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeleteBrush(gradient), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wine12_gdiplus_exports_and_ordinals_agree() {
        let mut names = HashSet::new();
        let mut previous = 0;
        for &(ordinal, name) in ORDINALS {
            assert!(previous < ordinal, "duplicate or unsorted ordinal {ordinal}");
            assert!(names.insert(name), "duplicate name {name}");
            previous = ordinal;
            let by_name = crate::lookup("gdiplus.dll", name);
            assert!(by_name.is_some(), "missing {name}");
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", ordinal), by_name, "{name}");
        }
        for (ordinal, name) in [
            (241, "GdipGetCustomLineCapStrokeCaps"),
            (249, "GdipGetEncoderParameterList"),
            (560, "GdipSetPenUnit"),
        ] {
            assert!(ORDINALS.contains(&(ordinal, name)));
        }
    }

    #[test]
    fn gdiplus_startup_encoders_hbitmap_scan0_and_save_roundtrip() {
        unsafe {
            assert!(crate::lookup("gdiplus.dll", "GdiplusStartup").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdiplusShutdown").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipCreateBitmapFromHBITMAP").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipCreateBitmapFromScan0").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipDisposeImage").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipGetImageEncodersSize").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipGetImageEncoders").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipSaveImageToFile").is_some());

            // Clear any leftover tokens to verify GdiplusNotInitialized enforcement.
            startup_tokens().lock().unwrap().clear();
            let mut num = 0u32;
            let mut size = 0u32;
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_GDIPLUS_NOT_INITIALIZED);

            // Reject unsupported version and missing StartupOutput when suppress_bg=TRUE.
            let bad_ver = StartupInput { version: 99, _pad: 0, debug_cb: 0, suppress_bg: 0, suppress_ext: 0 };
            let mut tok = 0usize;
            assert_eq!(
                GdiplusStartup(&mut tok, &bad_ver as *const _ as *const c_void, std::ptr::null_mut()),
                STATUS_UNSUPPORTED_GDIPLUS_VERSION
            );
            let sup_in = StartupInput { version: 1, _pad: 0, debug_cb: 0, suppress_bg: 1, suppress_ext: 0 };
            assert_eq!(
                GdiplusStartup(&mut tok, &sup_in as *const _ as *const c_void, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut out = StartupOutput { hook: 0, unhook: 0 };
            assert_eq!(
                GdiplusStartup(
                    &mut tok,
                    &sup_in as *const _ as *const c_void,
                    &mut out as *mut _ as *mut c_void,
                ),
                STATUS_OK
            );
            assert_ne!(tok, 0);
            assert_ne!(out.hook, 0);
            assert_ne!(out.unhook, 0);

            // Enumerate encoders into an unaligned caller buffer (offset +1) and verify MIME/CLSIDs.
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_OK);
            assert_eq!(num, 5);
            assert!(size as usize >= 5 * std::mem::size_of::<ImageCodecInfo>());
            let mut raw_buf = vec![0u8; (size as usize) + 1];
            let unaligned = raw_buf.as_mut_ptr().add(1) as *mut c_void;
            assert_eq!(GdipGetImageEncoders(num, size - 1, unaligned), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(GdipGetImageEncoders(num + 1, size, unaligned), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetImageEncoders(num, size, unaligned), STATUS_OK);

            let mut png_clsid = [0u8; 16];
            let mut jpg_clsid = [0u8; 16];
            let mut bmp_clsid = [0u8; 16];
            for i in 0..num as usize {
                let info = (unaligned as *const ImageCodecInfo).add(i).read_unaligned();
                let mime = crate::strings::from_wide(info.mime_type);
                match mime.as_str() {
                    "image/png" => png_clsid = info.clsid,
                    "image/jpeg" => jpg_clsid = info.clsid,
                    "image/bmp" => bmp_clsid = info.clsid,
                    _ => {}
                }
            }
            assert_eq!(png_clsid, CLSID_PNG_CODEC);
            assert_eq!(jpg_clsid, CLSID_JPEG_CODEC);
            assert_eq!(bmp_clsid, CLSID_BMP_CODEC);

            // Mount a temp directory as G:\ for Windows-path save/load round-trips.
            let uniq = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let tmp_dir = std::env::temp_dir().join(format!("pf_gdiplus_test_{uniq}"));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            crate::path::add_mount("G:\\", &tmp_dir);

            // 1. HBITMAP (bottom-up 32bpp DIB with zeroed alpha byte) -> GdipCreateBitmapFromHBITMAP
            //    must ignore the HBITMAP alpha byte (opaque) and save valid PNG + BMP.
            let dc = CreateCompatibleDC(0);
            let bmi = make_bmi32(4, 3); // positive height = bottom-up DIB
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, hbm);
            SetPixel(dc, 0, 0, 0x0010_20F0); // R=0xF0, G=0x20, B=0x10
            SetPixel(dc, 3, 2, 0x00AA_BBCC); // R=0xCC, G=0xBB, B=0xAA
            // Explicitly zero the alpha byte on pixel (0, 0) in raw DIB memory to confirm opaque handling.
            let top_row = (bits as *mut u8).add(2 * 4 * 4);
            top_row.add(3).write_unaligned(0);

            let mut gp_hbm: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromHBITMAP(hbm, 0, &mut gp_hbm), STATUS_OK);
            assert!(!gp_hbm.is_null());
            let mut w = 0u32;
            let mut h = 0u32;
            let mut fmt = 0i32;
            assert_eq!(GdipGetImageWidth(gp_hbm, &mut w), STATUS_OK);
            assert_eq!(GdipGetImageHeight(gp_hbm, &mut h), STATUS_OK);
            assert_eq!(GdipGetImagePixelFormat(gp_hbm, &mut fmt), STATUS_OK);
            assert_eq!((w, h, fmt), (4, 3, PIXEL_FORMAT_32BPP_RGB));

            let png_w = crate::strings::to_wide_z("G:\\hbm.png");
            assert_eq!(GdipSaveImageToFile(gp_hbm, png_w.as_ptr(), &png_clsid, std::ptr::null()), STATUS_OK);
            let png_bytes = std::fs::read(tmp_dir.join("hbm.png")).unwrap();
            assert_eq!(&png_bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

            // Reload PNG via GdipCreateBitmapFromFile and verify exact top-left and bottom-right pixels.
            let mut reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(png_w.as_ptr(), &mut reloaded), STATUS_OK);
            let mut raw_fmt = [0u8; 16];
            assert_eq!(GdipGetImageRawFormat(reloaded, &mut raw_fmt), STATUS_OK);
            assert_eq!(raw_fmt, IMAGE_FORMAT_PNG);
            let mut px00 = 0u32;
            let mut px32 = 0u32;
            assert_eq!(GdipBitmapGetPixel(reloaded, 0, 0, &mut px00), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(reloaded, 3, 2, &mut px32), STATUS_OK);
            assert_eq!(px00, 0xFFF0_2010, "top-left pixel must survive PNG round-trip opaque");
            assert_eq!(px32, 0xFFCC_BBAA, "bottom-right pixel must survive PNG round-trip");
            assert_eq!(GdipDisposeImage(reloaded), STATUS_OK);
            assert_eq!(GdipDisposeImage(reloaded), STATUS_INVALID_PARAMETER); // double dispose rejected

            // Save BMP too and verify magic "BM".
            let bmp_w = crate::strings::to_wide_z("G:\\hbm.bmp");
            assert_eq!(GdipSaveImageToFile(gp_hbm, bmp_w.as_ptr(), &bmp_clsid, std::ptr::null()), STATUS_OK);
            let bmp_bytes = std::fs::read(tmp_dir.join("hbm.bmp")).unwrap();
            assert_eq!(&bmp_bytes[0..2], b"BM");

            assert_eq!(GdipDisposeImage(gp_hbm), STATUS_OK);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            // 2. GdipCreateBitmapFromScan0 with caller-owned negative stride (bottom-up) and live
            //    post-creation pixel mutation before saving JPEG with EncoderQuality parameter.
            let mut scan_buf = vec![0u8; 2 * 8]; // 2x2 BGRA, stride = -8
            let mut gp_scan: *mut c_void = std::ptr::null_mut();
            // Non-multiple-of-4 stride must fail honestly.
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 6, PIXEL_FORMAT_24BPP_RGB, scan_buf.as_mut_ptr(), &mut gp_scan),
                STATUS_INVALID_PARAMETER
            );
            let scan0_bottom = scan_buf.as_mut_ptr().add(8); // row 0 lives at offset 8, row 1 at offset 0
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, -8, PIXEL_FORMAT_32BPP_ARGB, scan0_bottom, &mut gp_scan),
                STATUS_OK
            );
            // Write pixel (0, 0) (blue=10, green=200, red=50, alpha=180) AFTER creating the bitmap
            // to prove live external scan0 view semantics.
            scan_buf[8..12].copy_from_slice(&[10, 200, 50, 180]);
            scan_buf[0..4].copy_from_slice(&[250, 20, 10, 255]); // pixel (0, 1)
            let mut c00 = 0u32;
            let mut c01 = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_scan, 0, 0, &mut c00), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(gp_scan, 0, 1, &mut c01), STATUS_OK);
            assert_eq!(c00, 0xB432_C80A);
            assert_eq!(c01, 0xFF0A_14FA);

            // Save straight-alpha ARGB scan0 to PNG and verify alpha survives round-trip.
            let alpha_png = crate::strings::to_wide_z("G:\\alpha.png");
            assert_eq!(
                GdipSaveImageToFile(gp_scan, alpha_png.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut alpha_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(alpha_png.as_ptr(), &mut alpha_reloaded), STATUS_OK);
            let mut afmt = 0i32;
            assert_eq!(GdipGetImagePixelFormat(alpha_reloaded, &mut afmt), STATUS_OK);
            assert_eq!(afmt, PIXEL_FORMAT_32BPP_ARGB);
            let mut ac00 = 0u32;
            assert_eq!(GdipBitmapGetPixel(alpha_reloaded, 0, 0, &mut ac00), STATUS_OK);
            assert_eq!((ac00 >> 24) & 0xFF, 180);
            assert_eq!(GdipDisposeImage(alpha_reloaded), STATUS_OK);

            // Save JPEG with EncoderQuality=90 and verify JPEG SOI marker.
            #[repr(C)]
            struct EncParam {
                guid: [u8; 16],
                num_values: u32,
                ty: u32,
                value: *const u32,
            }
            #[repr(C)]
            struct EncParams {
                count: u32,
                _pad: u32,
                param: EncParam,
            }
            let q: u32 = 90;
            let params = EncParams {
                count: 1,
                _pad: 0,
                param: EncParam {
                    guid: ENCODER_QUALITY_GUID,
                    num_values: 1,
                    ty: ENCODER_PARAM_VALUE_TYPE_LONG,
                    value: &q,
                },
            };
            let jpg_w = crate::strings::to_wide_z("G:\\out.jpg");
            assert_eq!(
                GdipSaveImageToFile(
                    gp_scan,
                    jpg_w.as_ptr(),
                    &jpg_clsid,
                    &params as *const _ as *const c_void,
                ),
                STATUS_OK
            );
            let jpg_bytes = std::fs::read(tmp_dir.join("out.jpg")).unwrap();
            assert_eq!(&jpg_bytes[0..2], &[0xFF, 0xD8]);

            // Save GIF and TIFF too and verify headers + GdipCreateBitmapFromFile reload.
            let gif_w = crate::strings::to_wide_z("G:\\out.gif");
            assert_eq!(GdipSaveImageToFile(gp_scan, gif_w.as_ptr(), &CLSID_GIF_CODEC, std::ptr::null()), STATUS_OK);
            let gif_bytes = std::fs::read(tmp_dir.join("out.gif")).unwrap();
            assert!(gif_bytes.starts_with(b"GIF87a") || gif_bytes.starts_with(b"GIF89a"));
            let tif_w = crate::strings::to_wide_z("G:\\out.tif");
            assert_eq!(GdipSaveImageToFile(gp_scan, tif_w.as_ptr(), &CLSID_TIFF_CODEC, std::ptr::null()), STATUS_OK);
            let tif_bytes = std::fs::read(tmp_dir.join("out.tif")).unwrap();
            assert!(tif_bytes.starts_with(b"II*\0") || tif_bytes.starts_with(b"MM\0*"));

            // Three additional decoders cover EMF, WMF and ICO.
            let mut dec_num = 0u32;
            let mut dec_sz = 0u32;
            assert_eq!(GdipGetImageDecodersSize(&mut dec_num, &mut dec_sz), STATUS_OK);
            assert_eq!(dec_num, num + 3);
            assert!(dec_sz as usize > size as usize + 3 * std::mem::size_of::<ImageCodecInfo>());
            let mut decoders = vec![0u8; dec_sz as usize];
            assert_eq!(GdipGetImageDecoders(dec_num, dec_sz, decoders.as_mut_ptr().cast()), STATUS_OK);
            // Every encoder still has a matching decoder with the same format and MIME type.
            let mut paired = 0;
            for i in 0..dec_num as usize {
                let decoder = decoders.as_ptr().cast::<ImageCodecInfo>().add(i).read_unaligned();
                if decoder.flags & 1 != 0 {
                    assert!(paired < num as usize);
                    let encoder = unaligned.cast::<ImageCodecInfo>().add(paired).read_unaligned();
                    assert_eq!(decoder.clsid, encoder.clsid);
                    assert_eq!(decoder.format_id, encoder.format_id);
                    assert_eq!(decoder.flags, encoder.flags);
                    assert_eq!(crate::strings::from_wide(decoder.mime_type),
                               crate::strings::from_wide(encoder.mime_type));
                    paired += 1;
                }
            }
            assert_eq!(paired, num as usize);

            // Fault-safe external scan0: unreadable PROT_NONE guard page fails cleanly without crashing.
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let guard = libc::mmap(
                std::ptr::null_mut(),
                page,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(guard, libc::MAP_FAILED);
            let mut gp_bad: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 8, PIXEL_FORMAT_32BPP_ARGB, guard as *mut u8, &mut gp_bad),
                STATUS_OK
            );
            let mut dummy_px = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_bad, 0, 0, &mut dummy_px), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipBitmapSetPixel(gp_bad, 0, 0, 0xFFFF_FFFF), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipSaveImageToFile(gp_bad, jpg_w.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(GdipDisposeImage(gp_bad), STATUS_OK);
            assert_eq!(libc::munmap(guard, page), 0);

            // Unknown encoder CLSID must fail with UnknownImageFormat.
            let bad_clsid = [0xAAu8; 16];
            assert_eq!(
                GdipSaveImageToFile(gp_scan, jpg_w.as_ptr(), &bad_clsid, std::ptr::null()),
                STATUS_UNKNOWN_IMAGE_FORMAT
            );

            // Clone external scan0 -> independent owned bitmap.
            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneImage(gp_scan, &mut cloned), STATUS_OK);
            scan_buf[8..12].copy_from_slice(&[0, 0, 0, 0]);
            let mut cc00 = 0u32;
            assert_eq!(GdipBitmapGetPixel(cloned, 0, 0, &mut cc00), STATUS_OK);
            assert_eq!(cc00, 0xB432_C80A, "cloned bitmap must be an independent owned snapshot");
            assert_eq!(GdipDisposeImage(cloned), STATUS_OK);
            assert_eq!(GdipDisposeImage(gp_scan), STATUS_OK);

            // Owned NULL scan0 allocation + SetPixel/GetPixel.
            let mut gp_owned: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut gp_owned),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(gp_owned, 2, 1, 0x8012_3456), STATUS_OK);
            let mut got = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_owned, 2, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x8012_3456);
            assert_eq!(GdipDisposeImage(gp_owned), STATUS_OK);

            // PixelFormat32bppPARGB: SetPixel premultiplies into backing storage, GetPixel
            // unpremultiplies back to straight ARGB, and PNG save preserves premultiplied color
            // without over-brightening.
            let mut pargb_buf = [0u8; 8]; // 2x1 PARGB, stride=8
            // Pixel (0, 0): caller-supplied premultiplied red (R_p=64, G_p=0, B_p=0, A=128) -> straight R~128
            pargb_buf[0..4].copy_from_slice(&[0, 0, 64, 128]);
            let mut gp_pargb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    8,
                    PIXEL_FORMAT_32BPP_PARGB,
                    pargb_buf.as_mut_ptr(),
                    &mut gp_pargb,
                ),
                STATUS_OK
            );
            let mut p0 = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_pargb, 0, 0, &mut p0), STATUS_OK);
            assert_eq!((p0 >> 24) & 0xFF, 128);
            assert!((127..=129).contains(&((p0 >> 16) & 0xFF)), "unpremultiplied R~128, got {p0:#x}");
            assert_eq!(p0 & 0xFFFF, 0);

            // SetPixel(1, 0, 0x80800000) must store premultiplied red (~64) in backing bytes.
            assert_eq!(GdipBitmapSetPixel(gp_pargb, 1, 0, 0x8080_0000), STATUS_OK);
            assert_eq!(pargb_buf[4], 0);
            assert_eq!(pargb_buf[5], 0);
            assert!((63..=65).contains(&pargb_buf[6]), "stored PARGB red must be premultiplied ~64, got {}", pargb_buf[6]);
            assert_eq!(pargb_buf[7], 128);

            // Round-trip PARGB bitmap through PNG and verify straight R~128, A=128 (not over-brightened ~255).
            let pargb_png = crate::strings::to_wide_z("G:\\pargb.png");
            assert_eq!(
                GdipSaveImageToFile(gp_pargb, pargb_png.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut pargb_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(pargb_png.as_ptr(), &mut pargb_reloaded), STATUS_OK);
            let mut pr1 = 0u32;
            assert_eq!(GdipBitmapGetPixel(pargb_reloaded, 1, 0, &mut pr1), STATUS_OK);
            assert_eq!((pr1 >> 24) & 0xFF, 128);
            assert!((125..=131).contains(&((pr1 >> 16) & 0xFF)), "saved PARGB PNG must round-trip to straight R~128, got {pr1:#x}");
            assert_eq!(GdipDisposeImage(pargb_reloaded), STATUS_OK);

            // Saving PARGB to a non-alpha codec (BMP) must unpremultiply RGB before dropping alpha
            // so output matches straight ARGB (R~128, not darkened ~64).
            let pargb_bmp = crate::strings::to_wide_z("G:\\pargb.bmp");
            assert_eq!(
                GdipSaveImageToFile(gp_pargb, pargb_bmp.as_ptr(), &bmp_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut pargb_bmp_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(pargb_bmp.as_ptr(), &mut pargb_bmp_reloaded), STATUS_OK);
            let mut bmp_p1 = 0u32;
            assert_eq!(GdipBitmapGetPixel(pargb_bmp_reloaded, 1, 0, &mut bmp_p1), STATUS_OK);
            assert_eq!((bmp_p1 >> 24) & 0xFF, 0xFF);
            assert!(
                (126..=130).contains(&((bmp_p1 >> 16) & 0xFF)),
                "PARGB saved to BMP must unpremultiply to straight R~128, got {bmp_p1:#x}"
            );
            assert_eq!(GdipDisposeImage(pargb_bmp_reloaded), STATUS_OK);

            // Zero-alpha SetPixel/GetPixel on PARGB must not divide by zero.
            assert_eq!(GdipBitmapSetPixel(gp_pargb, 1, 0, 0x00FF_8040), STATUS_OK);
            assert_eq!(&pargb_buf[4..8], &[0, 0, 0, 0]);
            let mut pz = 1u32;
            assert_eq!(GdipBitmapGetPixel(gp_pargb, 1, 0, &mut pz), STATUS_OK);
            assert_eq!(pz, 0);
            assert_eq!(GdipDisposeImage(gp_pargb), STATUS_OK);

            GdiplusShutdown(tok);
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_GDIPLUS_NOT_INITIALIZED);
            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }

    pub(super) unsafe fn start_gdiplus() -> usize {
        let inp = StartupInput {
            version: 1,
            _pad: 0,
            debug_cb: 0,
            suppress_bg: 0,
            suppress_ext: 0,
        };
        let mut tok = 0usize;
        assert_eq!(
            GdiplusStartup(&mut tok, &inp as *const _ as *const c_void, std::ptr::null_mut()),
            STATUS_OK
        );
        tok
    }

    #[test]
    fn partial_guest_ranges_fail_before_publication_or_in_place_transforms() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                std::ptr::null_mut(),
                page * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            let edge = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(edge.cast(), page, libc::PROT_NONE), 0);
            let input = [1usize, 0, 1];
            let mut token = 0x1234;
            let first = edge.sub(8).cast::<usize>();
            first.write_unaligned(1);
            assert_eq!(
                GdiplusStartup(&mut token, first.cast(), std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdiplusStartup(&mut token, input.as_ptr().cast(), first.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(token, 0x1234);
            assert_eq!(first.read_unaligned(), 1);
            assert_eq!(GdiplusNotificationHook(edge.sub(7).cast()), STATUS_INVALID_PARAMETER);

            let token = start_gdiplus();
            let null: *mut c_void = std::ptr::null_mut();
            let mut matrix = null;
            assert_eq!(GdipCreateMatrix(edge.cast()), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipCreateMatrix2(2., 0., 0., 2., 4., 5., &mut matrix), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(matrix, edge.sub(23).cast()), STATUS_INVALID_PARAMETER);
            assert_eq!(first.read_unaligned(), 1);
            let points = edge.sub(9).cast::<GpPoint>();
            points.write_unaligned(GpPoint { x: 12, y: -3 });
            assert_eq!(GdipTransformMatrixPointsI(matrix, points, 2), STATUS_INVALID_PARAMETER);
            let p = points.read_unaligned();
            assert_eq!((p.x, p.y), (12, -3));
            assert_eq!(GdipTransformMatrixPointsI(matrix, points, 1), STATUS_OK);
            let p = points.read_unaligned();
            assert_eq!((p.x, p.y), (28, -1));
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);

            let mut image = null;
            assert_eq!(
                GdipCreateBitmapFromScan0(1, 1, 0, PIXEL_FORMAT_32BPP_ARGB, null.cast(), &mut image),
                STATUS_OK
            );
            let mut count = 0xa5a5_a5a5;
            assert_eq!(GdipGetImageEncodersSize(&mut count, edge.sub(3).cast()), STATUS_INVALID_PARAMETER);
            assert_eq!(count, 0xa5a5_a5a5);
            assert_eq!(
                GdipGetEncoderParameterListSize(image, edge.sub(15).cast(), &mut count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(count, 0xa5a5_a5a5);
            let params = edge.sub(ENCODER_LIST_BYTES as usize - 1);
            params.write(0x57);
            assert_eq!(
                GdipGetEncoderParameterList(image, &CLSID_JPEG_CODEC, ENCODER_LIST_BYTES, params.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(params.read(), 0x57);
            assert_eq!(GdipCreateHBITMAPFromBitmap(image, edge.sub(7).cast(), 0), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipCloneBitmapAreaI(0, 0, 1, 1, PIXEL_FORMAT_32BPP_ARGB, image, edge.sub(7).cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            let mut pen = null;
            assert_eq!(GdipCreatePen1(0xff112233, 2.5, 2, &mut pen), STATUS_OK);
            assert_eq!(GdipSetPenWidth(pen, f32::NAN), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetPenColor(pen, edge.sub(2).cast()), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetPenWidth(pen, edge.sub(3).cast()), STATUS_INVALID_PARAMETER);
            let mut width = 0.0;
            assert_eq!(GdipGetPenWidth(pen, &mut width), STATUS_OK);
            assert_eq!(width, 2.5);
            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            GdiplusShutdown(token);
            assert_eq!(libc::munmap(base, page * 2), 0);
        }
    }

    #[test]
    fn gdiplus_matrix_wine1123_transforms_inversion_and_points() {
        unsafe {
            for sym in [
                "GdipCreateMatrix",
                "GdipCreateMatrix2",
                "GdipCreateMatrix3",
                "GdipCreateMatrix3I",
                "GdipCloneMatrix",
                "GdipDeleteMatrix",
                "GdipGetMatrixElements",
                "GdipSetMatrixElements",
                "GdipMultiplyMatrix",
                "GdipInvertMatrix",
                "GdipIsMatrixInvertible",
                "GdipIsMatrixIdentity",
                "GdipIsMatrixEqual",
                "GdipTranslateMatrix",
                "GdipScaleMatrix",
                "GdipRotateMatrix",
                "GdipShearMatrix",
                "GdipTransformMatrixPoints",
                "GdipTransformMatrixPointsI",
                "GdipVectorTransformMatrixPoints",
                "GdipVectorTransformMatrixPointsI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // Identity matrix & clone/equal checks.
            let mut m: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            let mut is_id: BOOL = 0;
            assert_eq!(GdipIsMatrixIdentity(m, &mut is_id), STATUS_OK);
            assert_eq!(is_id, 1);

            // Prepend vs Append order: scale(2, 3) then translate(10, 20)
            // Append: (x, y) -> (2x, 3y) -> (2x + 10, 3y + 20)
            assert_eq!(GdipScaleMatrix(m, 2.0, 3.0, MATRIX_ORDER_PREPEND), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(m, 10.0, 20.0, MATRIX_ORDER_APPEND), STATUS_OK);
            let mut el = [0.0f32; 6];
            assert_eq!(GdipGetMatrixElements(m, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [2.0, 0.0, 0.0, 3.0, 10.0, 20.0]);

            // Prepend translate(5, 6) into scale(2, 3)+trans(10, 20): dx = 5*2+10=20, dy = 6*3+20=38.
            let mut m_pre: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m, &mut m_pre), STATUS_OK);
            let mut eq: BOOL = 0;
            assert_eq!(GdipIsMatrixEqual(m, m_pre, &mut eq), STATUS_OK);
            assert_eq!(eq, 1);
            assert_eq!(GdipTranslateMatrix(m_pre, 5.0, 6.0, MATRIX_ORDER_PREPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_pre, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [2.0, 0.0, 0.0, 3.0, 20.0, 38.0]);

            // Points vs Vector transform (vectors ignore dx, dy).
            let mut pts = [GpPointF { x: 1.0, y: 2.0 }];
            assert_eq!(GdipTransformMatrixPoints(m, pts.as_mut_ptr(), 1), STATUS_OK);
            assert!((pts[0].x - 12.0).abs() < 1e-4 && (pts[0].y - 26.0).abs() < 1e-4);

            let mut vecs = [GpPointF { x: 1.0, y: 2.0 }];
            assert_eq!(GdipVectorTransformMatrixPoints(m, vecs.as_mut_ptr(), 1), STATUS_OK);
            assert!((vecs[0].x - 2.0).abs() < 1e-4 && (vecs[0].y - 6.0).abs() < 1e-4);

            let mut ipt = [GpPoint { x: 1, y: 2 }];
            assert_eq!(GdipTransformMatrixPointsI(m, ipt.as_mut_ptr(), 1), STATUS_OK);
            assert_eq!(ipt[0], GpPoint { x: 12, y: 26 });
            let mut ivec = [GpPoint { x: 1, y: 2 }];
            assert_eq!(GdipVectorTransformMatrixPointsI(m, ivec.as_mut_ptr(), 1), STATUS_OK);
            assert_eq!(ivec[0], GpPoint { x: 2, y: 6 });

            // Diagonal inversion round-trip.
            let mut m_inv: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m, &mut m_inv), STATUS_OK);
            assert_eq!(GdipInvertMatrix(m_inv), STATUS_OK);
            assert_eq!(GdipMultiplyMatrix(m_inv, m, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_inv, el.as_mut_ptr()), STATUS_OK);
            assert!((el[0] - 1.0).abs() < 1e-5 && (el[3] - 1.0).abs() < 1e-5);
            assert!(el[4].abs() < 1e-5 && el[5].abs() < 1e-5);

            // Non-diagonal (rotate + shear + translate) inversion round-trip.
            let mut m_rot: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix2(1.0, 0.0, 0.0, 1.0, 5.0, -3.0, &mut m_rot), STATUS_OK);
            assert_eq!(GdipRotateMatrix(m_rot, 90.0, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipShearMatrix(m_rot, 0.5, 0.25, MATRIX_ORDER_PREPEND), STATUS_OK);
            let mut m_rot_copy: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m_rot, &mut m_rot_copy), STATUS_OK);
            let mut inv_ok: BOOL = 0;
            assert_eq!(GdipIsMatrixInvertible(m_rot, &mut inv_ok), STATUS_OK);
            assert_eq!(inv_ok, 1);
            assert_eq!(GdipInvertMatrix(m_rot), STATUS_OK);
            assert_eq!(GdipMultiplyMatrix(m_rot, m_rot_copy, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_rot, el.as_mut_ptr()), STATUS_OK);
            assert!((el[0] - 1.0).abs() < 1e-4 && el[1].abs() < 1e-4);
            assert!(el[2].abs() < 1e-4 && (el[3] - 1.0).abs() < 1e-4);
            assert!(el[4].abs() < 1e-4 && el[5].abs() < 1e-4);

            // Singular matrix must not be invertible.
            assert_eq!(GdipSetMatrixElements(m_rot, 1.0, 2.0, 2.0, 4.0, 0.0, 0.0), STATUS_OK);
            assert_eq!(GdipIsMatrixInvertible(m_rot, &mut inv_ok), STATUS_OK);
            assert_eq!(inv_ok, 0);
            assert_eq!(GdipInvertMatrix(m_rot), STATUS_INVALID_PARAMETER);

            // CreateMatrix3I parallelogram mapping: rect(10, 20, 10, 20) -> (100,50), (120,50), (100,110).
            let src_r = GpRect { x: 10, y: 20, width: 10, height: 20 };
            let plg = [
                GpPoint { x: 100, y: 50 },
                GpPoint { x: 120, y: 50 },
                GpPoint { x: 100, y: 110 },
            ];
            let mut m3: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix3I(&src_r, plg.as_ptr(), &mut m3), STATUS_OK);
            let mut corner = [GpPointF { x: 20.0, y: 40.0 }]; // bottom-right of src_r -> (120, 110)
            assert_eq!(GdipTransformMatrixPoints(m3, corner.as_mut_ptr(), 1), STATUS_OK);
            assert!((corner[0].x - 120.0).abs() < 1e-4 && (corner[0].y - 110.0).abs() < 1e-4);

            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_pre), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_inv), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_rot), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_rot_copy), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m3), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn gdiplus_lockbits_hbitmap_rotateflip_clonearea_and_metadata() {
        unsafe {
            for sym in [
                "GdipGetImageDimension",
                "GdipGetImageType",
                "GdipGetImageHorizontalResolution",
                "GdipGetImageVerticalResolution",
                "GdipBitmapSetResolution",
                "GdipGetImageBounds",
                "GdipGetImageFlags",
                "GdipBitmapLockBits",
                "GdipBitmapUnlockBits",
                "GdipCreateHBITMAPFromBitmap",
                "GdipImageRotateFlip",
                "GdipCloneBitmapArea",
                "GdipCloneBitmapAreaI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // 1. Metadata queries + resolution update.
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(4, 3, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut bmp),
                STATUS_OK
            );
            let (mut dw, mut dh) = (0.0f32, 0.0f32);
            assert_eq!(GdipGetImageDimension(bmp, &mut dw, &mut dh), STATUS_OK);
            assert_eq!((dw, dh), (4.0, 3.0));
            let mut ty = 0u32;
            assert_eq!(GdipGetImageType(bmp, &mut ty), STATUS_OK);
            assert_eq!(ty, IMAGE_TYPE_BITMAP);
            let mut bounds = GpRectF::default();
            let mut unit = 0u32;
            assert_eq!(GdipGetImageBounds(bmp, &mut bounds, &mut unit), STATUS_OK);
            assert_eq!(bounds, GpRectF { x: 0.0, y: 0.0, width: 4.0, height: 3.0 });
            assert_eq!(unit, UNIT_PIXEL);
            let mut flags = 0u32;
            assert_eq!(GdipGetImageFlags(bmp, &mut flags), STATUS_OK);
            assert_ne!(flags & IMAGE_FLAGS_HAS_ALPHA, 0);
            assert_eq!(GdipBitmapSetResolution(bmp, 144.0, 120.0), STATUS_OK);
            let (mut xres, mut yres) = (0.0f32, 0.0f32);
            assert_eq!(GdipGetImageHorizontalResolution(bmp, &mut xres), STATUS_OK);
            assert_eq!(GdipGetImageVerticalResolution(bmp, &mut yres), STATUS_OK);
            assert_eq!((xres, yres), (144.0, 120.0));

            // 2. Direct LockBits + double-lock WrongState + write + UnlockBits.
            assert_eq!(GdipBitmapSetPixel(bmp, 0, 0, 0xFF11_2233), STATUS_OK);
            let mut bd = BitmapData {
                width: 0,
                height: 0,
                stride: 0,
                pixel_format: 0,
                scan0: std::ptr::null_mut(),
                reserved: 0,
            };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    std::ptr::null(),
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE,
                    PIXEL_FORMAT_32BPP_ARGB,
                    &mut bd,
                ),
                STATUS_OK
            );
            assert_eq!((bd.width, bd.height, bd.stride), (4, 3, 16));
            // Second concurrent lock fails with WrongState.
            let mut bd2 = bd;
            assert_eq!(
                GdipBitmapLockBits(bmp, std::ptr::null(), IMAGE_LOCK_MODE_READ, PIXEL_FORMAT_32BPP_ARGB, &mut bd2),
                STATUS_WRONG_STATE
            );
            // Direct edit pixel (1, 1) -> ARGB 0x80FF0000 (BGRA [0, 0, 0xFF, 0x80]).
            let p11 = bd.scan0.add(bd.stride as usize + 4);
            std::ptr::copy_nonoverlapping([0u8, 0, 0xFF, 0x80].as_ptr(), p11, 4);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut bd), STATUS_OK);
            let mut got = 0u32;
            assert_eq!(GdipBitmapGetPixel(bmp, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x80FF_0000);

            // 3. Converting LockBits on sub-rect (2x2 at (1,1)) as 24bppRGB read+write.
            let sub = GpRect { x: 1, y: 1, width: 2, height: 2 };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    &sub,
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE,
                    PIXEL_FORMAT_24BPP_RGB,
                    &mut bd,
                ),
                STATUS_OK
            );
            assert_eq!((bd.width, bd.height, bd.stride), (2, 2, 8)); // 2*3=6 -> 4-byte aligned 8
            // Pixel (0,0) in locked sub-rect came from (1,1): R=0xFF, G=0, B=0 -> BGR [0, 0, 0xFF].
            assert_eq!(*bd.scan0, 0);
            assert_eq!(*bd.scan0.add(1), 0);
            assert_eq!(*bd.scan0.add(2), 0xFF);
            // Mutate (1, 1) in locked sub-rect (image coords (2, 2)) to BGR [0x44, 0x55, 0x66].
            let dst22 = bd.scan0.add(bd.stride as usize + 3);
            std::ptr::copy_nonoverlapping([0x44u8, 0x55, 0x66].as_ptr(), dst22, 3);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut bd), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(bmp, 2, 2, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF66_5544);
            // Pixel outside sub-rect untouched.
            assert_eq!(GdipBitmapGetPixel(bmp, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF11_2233);

            // 4. UserInputBuf LockBits with negative (bottom-up) stride.
            let mut user_mem = vec![0u8; 2 * 8];
            let mut ubd = BitmapData {
                width: 2,
                height: 2,
                stride: -8,
                pixel_format: PIXEL_FORMAT_32BPP_ARGB,
                scan0: user_mem.as_mut_ptr().add(8),
                reserved: 0,
            };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    &sub,
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE | IMAGE_LOCK_MODE_USER_INPUT_BUF,
                    PIXEL_FORMAT_32BPP_ARGB,
                    &mut ubd,
                ),
                STATUS_OK
            );
            // Row 1 (image y=2, x=2 -> sub (1,1)) lives at user_mem[4..8] because stride=-8.
            assert_eq!(&user_mem[4..8], &[0x44, 0x55, 0x66, 0xFF]);
            // Modify row 0, col 0 (image (1,1)) in user_mem[8..12] to semi-transparent red 0x80FF0000.
            user_mem[8..12].copy_from_slice(&[0x00, 0x00, 0xFF, 0x80]);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut ubd), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(bmp, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x80FF_0000);

            // 5. CreateHBITMAPFromBitmap blends semi-transparent pixel (1,1) over blue background.
            let mut hbm: usize = 0;
            assert_eq!(GdipCreateHBITMAPFromBitmap(bmp, &mut hbm, 0xFF00_00FF), STATUS_OK);
            assert_ne!(hbm, 0);
            let dc = CreateCompatibleDC(0);
            let old = SelectObject(dc, hbm);
            let c11 = crate::misc::gdi32::GetPixel(dc, 1, 1); // COLORREF 0x00BBGGRR
            let r11 = c11 & 0xFF;
            let g11 = (c11 >> 8) & 0xFF;
            let b11 = (c11 >> 16) & 0xFF;
            assert!((126..=130).contains(&r11) && g11 == 0 && (125..=129).contains(&b11), "got rgb=({r11},{g11},{b11})");
            let c00 = crate::misc::gdi32::GetPixel(dc, 0, 0);
            assert_eq!(c00, 0x0033_2211);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            // 6. CloneBitmapAreaI sub-rect with format conversion (32bppARGB -> 24bppRGB).
            let mut area: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCloneBitmapAreaI(1, 1, 2, 2, PIXEL_FORMAT_24BPP_RGB, bmp, &mut area),
                STATUS_OK
            );
            let mut afmt = 0i32;
            assert_eq!(GdipGetImagePixelFormat(area, &mut afmt), STATUS_OK);
            assert_eq!(afmt, PIXEL_FORMAT_24BPP_RGB);
            assert_eq!(GdipBitmapGetPixel(area, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF66_5544);
            assert_eq!(GdipDisposeImage(area), STATUS_OK);
            assert_eq!(GdipDisposeImage(bmp), STATUS_OK);

            // 7. ImageRotateFlip on 3x2 external scan0 (verifying all key transforms & immutability of caller scan0).
            let orig_bits: [u8; 24] = [
                0, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0, 0, 0, 0,
                0xFF, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0xFF, 0, 0, 0,
            ];
            let mut ext_bits = orig_bits;
            let mut rf_img: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 12, PIXEL_FORMAT_24BPP_RGB, ext_bits.as_mut_ptr(), &mut rf_img),
                STATUS_OK
            );
            assert_eq!(GdipImageRotateFlip(rf_img, 1), STATUS_OK); // Rotate90FlipNone
            let (mut rw, mut rh) = (0u32, 0u32);
            assert_eq!(GdipGetImageWidth(rf_img, &mut rw), STATUS_OK);
            assert_eq!(GdipGetImageHeight(rf_img, &mut rh), STATUS_OK);
            assert_eq!((rw, rh), (2, 3));
            // (0,0) gets old (0,1) = cyan 0xFF00FFFF; (1,0) gets old (0,0) = red 0xFFFF0000.
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_FFFF);
            assert_eq!(GdipBitmapGetPixel(rf_img, 1, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFFFF_0000);
            // Caller scan0 was not mutated.
            assert_eq!(ext_bits, orig_bits);
            assert_eq!(GdipDisposeImage(rf_img), STATUS_OK);

            // Rotate90FlipX (5): 90 deg CW then FlipX => transpose (sx=dy, sy=dx).
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 12, PIXEL_FORMAT_24BPP_RGB, ext_bits.as_mut_ptr(), &mut rf_img),
                STATUS_OK
            );
            assert_eq!(GdipImageRotateFlip(rf_img, 5), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFFFF_0000); // old (0,0)
            assert_eq!(GdipBitmapGetPixel(rf_img, 1, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_FFFF); // old (0,1)
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 2, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_00FF); // old (2,0)
            assert_eq!(GdipDisposeImage(rf_img), STATUS_OK);

            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn gdiplus_graphics_clear_rect_line_image_and_world_transform() {
        unsafe {
            for sym in [
                "GdipGetImageGraphicsContext",
                "GdipCreateFromHDC",
                "GdipDeleteGraphics",
                "GdipGraphicsClear",
                "GdipSetSmoothingMode",
                "GdipGetSmoothingMode",
                "GdipSetInterpolationMode",
                "GdipGetInterpolationMode",
                "GdipSetWorldTransform",
                "GdipGetWorldTransform",
                "GdipResetWorldTransform",
                "GdipTranslateWorldTransform",
                "GdipScaleWorldTransform",
                "GdipRotateWorldTransform",
                "GdipGetDpiX",
                "GdipGetDpiY",
                "GdipCreateSolidFill",
                "GdipDeleteBrush",
                "GdipSetSolidFillColor",
                "GdipGetSolidFillColor",
                "GdipCreatePen1",
                "GdipDeletePen",
                "GdipSetPenColor",
                "GdipGetPenColor",
                "GdipSetPenWidth",
                "GdipGetPenWidth",
                "GdipFillRectangle",
                "GdipFillRectangleI",
                "GdipDrawLine",
                "GdipDrawLineI",
                "GdipDrawImage",
                "GdipDrawImageI",
                "GdipDrawImageRect",
                "GdipDrawImageRectI",
                "GdipDrawImageRectRect",
                "GdipDrawImageRectRectI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // 1. Graphics on 8x8 ARGB bitmap: Clear, FillRectangle with alpha, world transform, DrawLine.
            let mut canvas: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(8, 8, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut canvas),
                STATUS_OK
            );
            let mut gfx: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipGetImageGraphicsContext(canvas, &mut gfx), STATUS_OK);

            assert_eq!(GdipSetSmoothingMode(gfx, 4), STATUS_OK);
            let mut sm = 0i32;
            assert_eq!(GdipGetSmoothingMode(gfx, &mut sm), STATUS_OK);
            assert_eq!(sm, 4);
            assert_eq!(GdipSetInterpolationMode(gfx, INTERPOLATION_MODE_NEAREST_NEIGHBOR), STATUS_OK);
            let mut im = 0i32;
            assert_eq!(GdipGetInterpolationMode(gfx, &mut im), STATUS_OK);
            assert_eq!(im, INTERPOLATION_MODE_NEAREST_NEIGHBOR);

            // Clear to opaque blue.
            assert_eq!(GdipGraphicsClear(gfx, 0xFF00_00FF), STATUS_OK);
            let mut px = 0u32;
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_00FF);

            // Semi-transparent red fill over blue at (2, 2, 2, 2) -> purple (~128, 0, ~127).
            let mut brush: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateSolidFill(0x80FF_0000, &mut brush), STATUS_OK);
            let mut bc = 0u32;
            assert_eq!(GdipGetSolidFillColor(brush, &mut bc), STATUS_OK);
            assert_eq!(bc, 0x80FF_0000);
            assert_eq!(GdipFillRectangleI(gfx, brush, 2, 2, 2, 2), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 2, 2, &mut px), STATUS_OK);
            let r = (px >> 16) & 0xFF;
            let b = px & 0xFF;
            assert!((126..=130).contains(&r) && (125..=129).contains(&b), "blended pixel={px:#x}");

            // Translate world transform (+4, +4) and fill opaque green rect (0,0,2,2) -> lands at (4,4)..(5,5).
            assert_eq!(GdipTranslateWorldTransform(gfx, 4.0, 4.0, MATRIX_ORDER_APPEND), STATUS_OK);
            let mut m: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            assert_eq!(GdipGetWorldTransform(gfx, m), STATUS_OK);
            let mut el = [0.0f32; 6];
            assert_eq!(GdipGetMatrixElements(m, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [1.0, 0.0, 0.0, 1.0, 4.0, 4.0]);
            assert_eq!(GdipSetSolidFillColor(brush, 0xFF00_FF00), STATUS_OK);
            assert_eq!(GdipFillRectangle(gfx, brush, 0.0, 0.0, 2.0, 2.0), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 5, 5, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_FF00);
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_00FF);

            assert_eq!(GdipResetWorldTransform(gfx), STATUS_OK);

            // Draw white 1px horizontal line across y=7.
            let mut pen: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreatePen1(0xFFFF_FFFF, 1.0, UNIT_PIXEL, &mut pen), STATUS_OK);
            let mut pw = 0.0f32;
            assert_eq!(GdipGetPenWidth(pen, &mut pw), STATUS_OK);
            assert_eq!(pw, 1.0);
            assert_eq!(GdipDrawLineI(gfx, pen, 0, 7, 7, 7), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 3, 7, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_FFFF);

            // Draw a 2x2 sprite scaled 2x onto (0, 0, 4, 4).
            let mut sprite: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut sprite),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(sprite, 0, 0, 0xFFFF_AA00), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(sprite, 1, 1, 0xFF00_AAFF), STATUS_OK);
            assert_eq!(GdipDrawImageRectI(gfx, sprite, 0, 0, 4, 4), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_AA00);
            assert_eq!(GdipBitmapGetPixel(canvas, 3, 3, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_AAFF);

            // Self-blit must not deadlock.
            assert_eq!(
                GdipDrawImageRectRectI(
                    gfx,
                    canvas,
                    4,
                    0,
                    2,
                    2,
                    0,
                    0,
                    2,
                    2,
                    UNIT_PIXEL,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                STATUS_OK
            );
            assert_eq!(GdipBitmapGetPixel(canvas, 4, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_AA00);

            // 2. GdipCreateFromHDC onto a 32bpp GDI DIB section.
            let dc = CreateCompatibleDC(0);
            let bmi = make_bmi32(4, 4);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, hbm);
            let mut hdc_gfx: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateFromHDC(dc, &mut hdc_gfx), STATUS_OK);
            assert_eq!(GdipGraphicsClear(hdc_gfx, 0xFF10_2030), STATUS_OK);
            assert_eq!(GdipFillRectangleI(hdc_gfx, brush, 1, 1, 2, 2), STATUS_OK);
            assert_eq!(crate::misc::gdi32::GetPixel(dc, 0, 0), 0x0030_2010);
            assert_eq!(crate::misc::gdi32::GetPixel(dc, 2, 2), 0x0000_FF00);
            assert_eq!(GdipDeleteGraphics(hdc_gfx), STATUS_OK);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(sprite), STATUS_OK);
            assert_eq!(GdipDisposeImage(canvas), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }
}
