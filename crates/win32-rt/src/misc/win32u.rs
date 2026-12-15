//! win32u.dll: Win32k user32 / gdi32 syscall layer (`NtUser*` and `NtGdi*`),
//! forwarding to `crate::user32` and `crate::misc::gdi32`.
//!
//! Ported from Wine 11.23 dlls/win32u/ (LGPL-2.1-or-later).
//!
//! Additional syscall adapters follow Wine 12.0-rc2 include/{ntgdi,ntuser}.h,
//! dlls/win32u/win32u.spec and dlls/win32u/{dc,bitmap,clipping,gdiobj,font,palette}.c.
//! Copyright 1993, 1994 Alexandre Julliard, 1996, 1997 Alex Korobka,
//! 2002, 2003 Shachar Shemesh, 2021 Jacek Caban for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::misc::gdi32::{self, GdiRect, POINT as GdiPoint, SIZE as GdiSize, TEXTMETRICW, XFORM};
use crate::types::*;
use crate::user32::{
    class,
    cursor::{self, CURSORINFO, ICONINFO},
    input::{self, GUITHREADINFO, RAWINPUTDEVICE, RAWINPUTDEVICELIST},
    message,
    misc as u32_misc,
    monitor,
    window::{self, PAINTSTRUCT, WINDOWINFO, WINDOWPLACEMENT},
    LPARAM, LRESULT, MSG, POINT, RECT, WPARAM,
};
use std::ffi::c_void;

mod ndu207;
pub use ndu207::NtUserGetPointerFrameTimes;
// @exports NtUserGetPointerFrameTimes

// win32kfull 26100.863: NtUserRegisterLPK (21a490) replaces the process
// DWORD at +2e8. CALL_LPK (e5c5c) tests its low nibble on ordinary GUI
// threads. The session server and kernel-only threads have no guest peers.
static LPK_FLAGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub unsafe extern "win64" fn NtUserRegisterLPK(flags: u32) -> BOOL {
    LPK_FLAGS.store(flags, std::sync::atomic::Ordering::Release);
    TRUE
}

pub(crate) fn caption_uses_lpk() -> bool {
    LPK_FLAGS.load(std::sync::atomic::Ordering::Acquire) & 15 != 0
}

/// win32kfull 26100.863 RVA 0x161890. USER32!InitDManipHook passes
/// two WCHAR[MAX_PATH] buffers, then converts the second to an export name.
/// Only the privileged _RegisterDManipHook writes the session DLL path
/// (+0xe9cc). Our guest session has no such registration. The entry point
/// name (RVA 0x340d38) is returned even in this state.
pub unsafe extern "win64" fn NtUserGetDManipHookInitFunction(
    module: *mut u16,
    entry: *mut u16,
) -> BOOL {
    for buf in [module, entry] {
        if !buf.is_aligned() || !crate::user32::guest::valid(buf as usize, 260 * 2, true) {
            return FALSE;
        }
    }
    module.write_unaligned(0);
    for (i, unit) in "InitializeDManipHook\0".encode_utf16().enumerate() {
        entry.add(i).write_unaligned(unit);
    }
    TRUE
}

// Wine 12.0-rc2 include/ntgdi.h, dlls/win32u/{path,painting}.c, Copyright
// 1993, 1994, 2011 Alexandre Julliard, 1997 Bertho A. Stultiens, 1997-1998
// Martin Boehme, 1999 Huw D M Davies, 2005 Dmitry Timoshkov (LGPL-2.1-or-later).
// These DC operations use the same Win64 handle, count and POINT arrays.
// @exports NtGdiAbortPath NtGdiBeginPath NtGdiCloseFigure NtGdiEndPath NtGdiGetPath
// @exports NtGdiFlattenPath NtGdiPathToRegion NtGdiSelectClipPath NtGdiPolyDraw
// @exports NtGdiStrokeAndFillPath NtGdiStrokePath NtGdiFillPath NtGdiWidenPath
pub use crate::misc::gdi32::{
    AbortPath as NtGdiAbortPath, BeginPath as NtGdiBeginPath, CloseFigure as NtGdiCloseFigure,
    EndPath as NtGdiEndPath, FillPath as NtGdiFillPath, FlattenPath as NtGdiFlattenPath,
    GetPath as NtGdiGetPath, PathToRegion as NtGdiPathToRegion, PolyDraw as NtGdiPolyDraw,
    SelectClipPath as NtGdiSelectClipPath, StrokeAndFillPath as NtGdiStrokeAndFillPath,
    StrokePath as NtGdiStrokePath, WidenPath as NtGdiWidenPath,
};

mod dconn;
mod dcomp52;
mod gdi66;
mod cursor66;
mod proc68;
mod frame68;
mod min68;
mod user66;
mod mag68;
pub(crate) mod sink68;
mod rim71;
mod touch73;
mod gesture86;
mod kbd86;
pub(crate) mod ccd346;
pub use ccd346::NtUserFunctionalizeDisplayConfig;
// @exports NtUserFunctionalizeDisplayConfig
// @exports NtUserInitAnsiOem
pub(crate) use crate::user32::misc::init_ansi_oem as NtUserInitAnsiOem;
mod target86;
mod visual86;
mod space102;
mod flip110;
mod flip152;
mod wait152;
mod text166;
mod cap171;
pub use crate::misc::gdi32::stats460::NtGdiGetStats;
// @exports NtGdiGetStats
pub use crate::misc::gdi32::sprite410::{
    NtGdiDdCreateFullscreenSprite, NtGdiDdDestroyFullscreenSprite, NtGdiDdNotifyFullscreenSpriteUpdate,
};
// @exports NtGdiDdCreateFullscreenSprite NtGdiDdDestroyFullscreenSprite NtGdiDdNotifyFullscreenSpriteUpdate
pub use cap171::{NtDesktopCaptureBits, NtUserSetDesktopColorTransform, NtVisualCaptureBits};
// @exports NtDesktopCaptureBits NtUserSetDesktopColorTransform NtVisualCaptureBits
// @exports NtGdiWaitForTextReady NtUserLW_LoadFonts
pub use text166::{NtGdiWaitForTextReady, NtUserLW_LoadFonts};
pub use wait152::NtUserSetWaitForQueueAttach;
// @exports NtUserSetWaitForQueueAttach
pub use flip152::NtFlipObjectSetMaximumBackchannelQueueDepth;
// @exports NtFlipObjectSetMaximumBackchannelQueueDepth
mod audio110;
mod tgl110;
mod cross124;
mod batch132;
use dconn::capture668;
pub use capture668::NtDCompositionUpdatePointerCapture;
// @exports NtDCompositionUpdatePointerCapture
mod deleted278;
// @exports NtDCompositionGetDeletedResources
pub use deleted278::NtDCompositionGetDeletedResources;
pub use batch132::{
    NtDCompositionAddCrossDeviceVisualChild, NtDCompositionProcessChannelBatchBuffer,
    NtDCompositionRemoveCrossDeviceVisualChild,
};
// @exports NtDCompositionAddCrossDeviceVisualChild NtDCompositionProcessChannelBatchBuffer NtDCompositionRemoveCrossDeviceVisualChild
pub use cross124::NtDCompositionSynchronize;
// @exports NtDCompositionSynchronize
pub use tgl110::*;
// @exports NtDCompositionTelemetryAnimationScenarioBegin NtDCompositionTelemetryAnimationScenarioReference NtDCompositionTelemetryAnimationScenarioUnreference
// @exports NtDCompositionTelemetrySetApplicationId NtDCompositionTelemetryTouchInteractionBegin NtDCompositionTelemetryTouchInteractionEnd NtDCompositionTelemetryTouchInteractionUpdate
// @exports NtUserDoSoundConnect NtUserDoSoundDisconnect NtUserPlayEventSound
pub use audio110::{NtUserDoSoundConnect, NtUserDoSoundDisconnect, NtUserPlayEventSound};
pub use flip110::*;
// @exports NtTokenManagerCreateFlipObjectTokenHandle NtTokenManagerCreateFlipObjectReturnTokenHandle
// @exports NtFlipObjectConsumerBeginProcessPresent NtFlipObjectConsumerAcquirePresent NtFlipObjectConsumerEndProcessPresent
// @exports NtFlipObjectConsumerQueryBufferInfo NtFlipObjectConsumerAdjustUsageReference
// @exports NtFlipObjectPresentCancel
// @exports NtFlipObjectAddContent NtFlipObjectAddPoolBuffer NtFlipObjectConsumerPostMessage
// @exports NtFlipObjectCreate NtFlipObjectDisconnectEndpoint NtFlipObjectEnablePresentStatisticsType
// @exports NtFlipObjectOpen NtFlipObjectQueryBufferAvailableEvent NtFlipObjectQueryEndpointConnected
// @exports NtFlipObjectQueryLostEvent NtFlipObjectQueryNextMessageToProducer NtFlipObjectReadNextMessageToProducer
// @exports NtFlipObjectRemoveContent NtFlipObjectRemovePoolBuffer NtFlipObjectSetContent
// @exports NtConfigureInputSpace NtInputSpaceRegionFromPoint NtSetCursorInputSpace NtSetPointerDeviceInputSpace NtUserGetPointerDeviceInputSpace
// @exports NtEnableOneCoreTransformMode NtIsOneCoreTransformMode NtUserGetUniformSpaceMapping
pub use space102::*;
// @exports NtUserCreateDCompositionHwndTarget NtUserDestroyDCompositionHwndTarget NtUserGetDCompositionHwndBitmap
// @exports NtUserHwndQueryRedirectionInfo NtUserHwndSetRedirectionInfo
pub use target86::*;
// @exports NtUserAddVisualIdentifier NtUserRemoveVisualIdentifier NtUserMapPointsByVisualIdentifier NtMapVisualRelativePoints
// @exports NtUserCompositionInputSinkLuidFromPoint NtUserCompositionInputSinkViewInstanceIdFromPoint
pub use visual86::*;
// @exports NtUserLoadKeyboardLayoutEx
pub use kbd86::NtUserLoadKeyboardLayoutEx;
// @exports NtUserInjectGesture NtUserReportInertia
pub use gesture86::{NtUserInjectGesture, NtUserReportInertia};
mod menu73;
pub(super) mod surf74;
pub(crate) mod bind309;
// @exports NtBindCompositionSurface NtQueryCompositionSurfaceBinding NtUnBindCompositionSurface
pub use bind309::{NtBindCompositionSurface, NtQueryCompositionSurfaceBinding, NtUnBindCompositionSurface};
// @exports NtQueryCompositionSurfaceStatistics NtSetCompositionSurfaceStatistics
// @exports NtOpenCompositionSurfaceDirtyRegion NtOpenCompositionSurfaceRealizationInfo
// @exports NtSetCompositionSurfaceAnalogExclusive NtSetCompositionSurfaceBufferUsage
pub use bind309::{
    NtOpenCompositionSurfaceDirtyRegion, NtOpenCompositionSurfaceRealizationInfo,
    NtQueryCompositionSurfaceStatistics, NtSetCompositionSurfaceAnalogExclusive,
    NtSetCompositionSurfaceBufferUsage, NtSetCompositionSurfaceStatistics,
};
mod kstats74;
mod display74;
// @exports NtDxgkEnumProcesses NtDxgkGetProcessList NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport
pub use display74::{
    NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport, NtDxgkEnumProcesses, NtDxgkGetProcessList,
};
// @exports NtGdiDdDDICacheHybridQueryValue NtGdiDdDDIGetCachedHybridQueryValue
// @exports NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager NtGdiDdDDIOpenBundleObjectNtHandleFromName
pub use kstats74::{
    NtGdiDdDDICacheHybridQueryValue, NtGdiDdDDIGetCachedHybridQueryValue,
    NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager, NtGdiDdDDIOpenBundleObjectNtHandleFromName,
};
// @exports NtValidateCompositionSurfaceHandle NtQueryCompositionSurfaceFrameRate
pub use surf74::{NtQueryCompositionSurfaceFrameRate, NtValidateCompositionSurfaceHandle};
mod font73;
// @exports NtUserSetCursorIconDataEx
pub use menu73::NtUserSetCursorIconDataEx;
// @exports NtGdiConvertMetafileRect NtGdiEnsureDpiDepDefaultGuiFontForPlateau NtGdiGetAppliedDeviceGammaRamp NtGdiGetGammaRampCapability NtGdiSetPrivateDeviceGammaRamp
pub use font73::{NtGdiConvertMetafileRect, NtGdiEnsureDpiDepDefaultGuiFontForPlateau,
    NtGdiGetAppliedDeviceGammaRamp, NtGdiGetGammaRampCapability, NtGdiSetPrivateDeviceGammaRamp};
pub(crate) use font73::default_gui_font_for_current_thread;
// @exports NtUserCreateSyntheticPointerDevice2 NtUserInitializePointerDeviceInjection NtUserInitializePointerDeviceInjectionEx
pub use touch73::{NtUserCreateSyntheticPointerDevice2, NtUserInitializePointerDeviceInjection, NtUserInitializePointerDeviceInjectionEx};
// @exports NtRIMGetDevicePropertiesLockfree
pub use rim71::NtRIMGetDevicePropertiesLockfree;
// @exports NtUserInitThreadCoreMessagingIocp2 NtUserGetInputLocaleInfo
pub use min68::NtUserInitThreadCoreMessagingIocp2;
pub use user66::NtUserGetInputLocaleInfo;
// @exports NtUserMagControl NtUserMagGetContextInformation NtUserMagSetContextInformation
pub use mag68::{NtUserMagControl, NtUserMagGetContextInformation, NtUserMagSetContextInformation};
pub(crate) use mag68::{retire_magnification_thread, retire_magnification_window};
// @exports NtCloseCompositionInputSink NtCreateCompositionInputSink NtCreateImplicitCompositionInputSink NtDuplicateCompositionInputSink NtCompositionSetDropTarget
// @exports NtQueryCompositionInputIsImplicit NtQueryCompositionInputQueueAndTransform NtQueryCompositionInputSink NtQueryCompositionInputSinkLuid NtQueryCompositionInputSinkViewId NtUpdateInputSinkTransforms
pub use sink68::*;
// @exports NtDCompositionGetFrameIdFromBatchId
pub use frame68::NtDCompositionGetFrameIdFromBatchId;
// @exports NtUserCheckProcessForClipboardAccess
pub use proc68::NtUserCheckProcessForClipboardAccess;
// @exports NtUserGetRequiredCursorSizes NtUserGetHDevName NtUserGetHimetricScaleFactorFromPixelLocation NtUserResolveDesktopForWOW
pub use cursor66::{
    NtUserGetHDevName, NtUserGetHimetricScaleFactorFromPixelLocation,
    NtUserGetRequiredCursorSizes, NtUserResolveDesktopForWOW,
};
// @exports NtGdiGetPhysicalMonitorFromTarget NtGdiGetProcessSessionFonts
pub use gdi66::{NtGdiGetPhysicalMonitorFromTarget, NtGdiGetProcessSessionFonts};
mod dpi63;
pub use dpi63::{
    NtGdiGetCurrentDpiInfo, NtUserGetActiveProcessesDpis,
    NtUserGetCurrentDpiInfoForWindow, NtUserScaleSystemMetricForDPIWithoutCache,
};
pub(crate) use dpi63::get_current_dpi_info_for_window;
// @exports NtGdiGetCurrentDpiInfo NtUserGetActiveProcessesDpis NtUserGetCurrentDpiInfoForWindow NtUserScaleSystemMetricForDPIWithoutCache
pub use dcomp52::{NtDCompositionCommitChannel, NtDCompositionGetBatchId, NtDCompositionReleaseAllResources};
// @exports NtDCompositionCommitChannel NtDCompositionGetBatchId NtDCompositionReleaseAllResources
mod kmt52;
pub use kmt52::NtGdiDdDDIQueryClockCalibration;
pub use kmt::NtGdiDdDDIPresentRedirected;
// @exports NtGdiDdDDIPresentRedirected
pub use kmt::{NtGdiDdDDIDDisplayEnum, NtGdiDdDDIPollDisplayChildren};
// @exports NtGdiDdDDIDDisplayEnum NtGdiDdDDIPollDisplayChildren
pub use kmt::NtGdiDdDDIDispMgrCreate;
// @exports NtDxgkDispMgrOperation
pub use kmt::dispmgr496::NtDxgkDispMgrOperation;
// @exports NtGdiDdDDIDispMgrCreate
// @exports NtGdiDdDDIQueryClockCalibration
mod windows52;
mod iam284;
mod moves294;
mod arrange294;
// @exports NtUserSetWindowArrangement NtUserSetWindowShowState
pub use arrange294::{NtUserSetWindowArrangement, NtUserSetWindowShowState};
// @exports NtUserUpdateWindowTrackingInfo
pub use moves294::NtUserUpdateWindowTrackingInfo;
pub(crate) use moves294::on_begin_size_drag;
mod position294;
mod migrate376;
// @exports NtUserShellMigrateWindow
pub use migrate376::NtUserShellMigrateWindow;
// @exports NtUserRaiseLowerShellWindow NtUserShellSetWindowPos
pub use position294::{NtUserRaiseLowerShellWindow, NtUserShellSetWindowPos};
pub(crate) mod con294;
// @exports NtUserConsoleControl
pub use con294::NtUserConsoleControl;
pub(crate) mod palm294;
pub(crate) mod edgy376;
// @exports NtUserRegisterEdgy
pub use edgy376::NtUserRegisterEdgy;
// @exports NtUserSetUserObjectCapability NtUserSetWindowMessageCapability
pub use crate::user32::misc::{NtUserSetUserObjectCapability, NtUserSetWindowMessageCapability};
pub(crate) mod delegate316;
// @exports NtUserDelegateInput NtUserHandleDelegatedInput NtUserUndelegateInput NtUserDelegateCapturePointers
// @exports NtUserShellHandwritingDelegateInput NtUserShellHandwritingHandleDelegatedInput NtUserShellHandwritingUndelegateInput
pub use delegate316::{
    NtUserDelegateInput, NtUserHandleDelegatedInput, NtUserUndelegateInput, NtUserDelegateCapturePointers,
    NtUserShellHandwritingDelegateInput, NtUserShellHandwritingHandleDelegatedInput,
    NtUserShellHandwritingUndelegateInput,
};
pub(crate) mod visual297;
pub(crate) mod glass297;
mod desktop298;
// @exports NtUserUpdateDefaultDesktopThumbnail
pub use desktop298::NtUserUpdateDefaultDesktopThumbnail;
mod transition301;
// @exports NtUserGetWindowCompositionInfo NtUserSetWindowCompositionTransition
pub use transition301::{NtUserGetWindowCompositionInfo, NtUserSetWindowCompositionTransition};
pub(crate) mod ptp298;
pub(crate) mod container453;
// @exports NtUserRegisterShellPTPListener
pub use container453::NtUserRegisterShellPTPListener;
pub(crate) mod dial319;
mod interaction333;
// @exports NtUserSetProcessInteractionFlags
pub use interaction333::NtUserSetProcessInteractionFlags;
// @exports NtUserAcquireInteractiveControlBackgroundAccess NtUserGetInteractiveControlInfo NtUserGetInteractiveControlDeviceInfo
// @exports NtUserSetInteractiveControlFocus NtUserInteractiveControlQueryUsage NtUserSetInteractiveCtrlRotationAngle
// @exports NtUserGetInteractiveCtrlSupportedWaveforms
pub use dial319::{
    NtUserGetInteractiveCtrlSupportedWaveforms,
    NtUserAcquireInteractiveControlBackgroundAccess, NtUserGetInteractiveControlInfo,
    NtUserGetInteractiveControlDeviceInfo, NtUserSetInteractiveControlFocus,
    NtUserInteractiveControlQueryUsage, NtUserSetInteractiveCtrlRotationAngle,
};
pub(crate) mod prop315;
pub(crate) mod ink323;
// @exports NtUserProcessInkFeedbackCommand
pub use ink323::NtUserProcessInkFeedbackCommand;
// @exports NtUserGetExtendedPointerDeviceProperty
pub use prop315::NtUserGetExtendedPointerDeviceProperty;
// @exports NtUserDownlevelTouchpad NtUserEnableTouchPad NtUserGetPrecisionTouchPadConfiguration NtUserSetPrecisionTouchPadConfiguration
// @exports NtUserSetFeatureReportResponse
pub use ptp298::{
    NtUserDownlevelTouchpad, NtUserEnableTouchPad, NtUserGetPrecisionTouchPadConfiguration,
    NtUserSetPrecisionTouchPadConfiguration, NtUserSetFeatureReportResponse,
};
mod async298;
// @exports NtUserGetWindowTrackInfoAsync NtUserRegisterForCustomDockTargets
pub use async298::{NtUserGetWindowTrackInfoAsync, NtUserRegisterForCustomDockTargets};
pub(crate) use async298::{on_move_drag_motion, validate_custom_dock_drop};
pub(crate) mod focus301;
// @exports NtUserMNDragOver NtUserNotifyOverlayWindow
pub use focus301::{NtUserMNDragOver, NtUserNotifyOverlayWindow};
pub(crate) mod target301;
// @exports NtUserRegisterPointerInputTarget
pub use target301::NtUserRegisterPointerInputTarget;
mod act298;
// @exports NtUserConfigureActivationObject NtUserCreateActivationObject NtUserDestroyActivationObject NtUserQueryActivationObject NtUserSetForegroundRedirectionForActivationObject
pub use act298::{
    NtUserConfigureActivationObject, NtUserCreateActivationObject, NtUserDestroyActivationObject,
    NtUserQueryActivationObject, NtUserSetForegroundRedirectionForActivationObject,
};
// @exports NtUserSetCoreWindow
pub use crate::user32::window::SetCoreWindow as NtUserSetCoreWindow;
// @exports NtUserDWP_GetEnabledPopupOffset NtUserMapDesktopObject
pub use crate::user32::window::{NtUserDWP_GetEnabledPopupOffset, NtUserMapDesktopObject};
// @exports NtUserGetSysMenuOffset
pub use crate::user32::misc::NtUserGetSysMenuOffset;
pub(crate) use act298::{retire_activation_thread, retire_activation_window};
// @exports NtUserShowStartGlass
pub use glass297::NtUserShowStartGlass;
// @exports NtUserHidePointerContactVisualization
pub use visual297::NtUserHidePointerContactVisualization;
// @exports NtUserCreatePalmRejectionDelayZone NtUserDestroyPalmRejectionDelayZone
pub use palm294::{NtUserCreatePalmRejectionDelayZone, NtUserDestroyPalmRejectionDelayZone};
mod policy286;
mod filter292;
mod shell286;
pub(crate) mod suppress293;
pub(crate) mod tsf295;
// @exports NtUserSetTSFEventState
pub use tsf295::NtUserSetTSFEventState;
// @exports NtUserEnableMouseInputForCursorSuppression
pub use suppress293::NtUserEnableMouseInputForCursorSuppression;
// @exports NtUserSetFallbackForeground NtUserShellForegroundBoostProcess NtUserCitSetInfo
pub use shell286::{NtUserCitSetInfo, NtUserSetFallbackForeground, NtUserShellForegroundBoostProcess};
// @exports NtSetShellCursorState
pub use shell286::NtSetShellCursorState;
pub(crate) use shell286::fallback_foreground;
pub(crate) use iam284::has_iam_owner;
// @exports NtUserSetActivationFilter
pub use filter292::NtUserSetActivationFilter;
pub(crate) use filter292::{activate_on_minimize, skip_window_on_monitor};
// @exports NtUserEnableWindowShellWindowManagementBehavior
pub use policy286::NtUserEnableWindowShellWindowManagementBehavior;
pub(crate) use policy286::delegate_move_size_to_shell;
mod groups282;
pub(crate) use iam284::{on_shell_window_set, retire_iam_thread, retire_iam_window};
// @exports NtUserAcquireIAMKey NtUserEnableIAMAccess NtUserRegisterWindowArrangementCallout NtUserEnableShellWindowManagementBehavior
pub use iam284::{
    NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserRegisterWindowArrangementCallout,
    NtUserEnableShellWindowManagementBehavior,
};
// @exports NtUserCreateWindowGroup NtUserDeleteWindowGroup NtUserSetWindowGroup NtUserGetWindowGroupId
pub use groups282::{
    NtUserCreateWindowGroup, NtUserDeleteWindowGroup, NtUserSetWindowGroup, NtUserGetWindowGroupId,
};
pub use windows52::NtUserUpdatePerUserSystemParameters;
// @exports NtUserUpdatePerUserSystemParameters
// @exports NtDCompositionCreateConnection NtDCompositionDestroyConnection NtDCompositionDuplicateSwapchainHandleToDwm
// @exports NtUserCheckProcessSession NtUserGetDesktopID
// @exports NtUserDwmKernelStartup NtUserDwmKernelShutdown
// @exports NtUserEnableSoftwareCursorForScreenCapture
// @exports NtUserSignalRedirectionStartComplete NtUserWaitForRedirectionStartComplete
// @exports NtDCompositionCreateDwmChannel NtDCompositionSubmitDWMBatch NtDCompositionReferenceSharedResourceOnDwmChannel
// @exports NtDCompositionBeginFrame NtDCompositionGetConnectionBatch NtDCompositionConfirmFrame NtDCompositionDiscardFrame
// @exports NtDCompositionRetireFrame NtTokenManagerOpenSectionAndEvents
// @exports NtDCompositionGetFrameLegacyTokens NtDCompositionGetFrameSurfaceUpdates
// @exports NtDCompositionSyncWait NtDCompositionSetBlurredWallpaperSurface NtDCompositionBoostCompositorClock
// @exports NtDCompositionCreateAndBindSharedSection
// @exports NtDCompositionCreateSynchronizationObject NtDCompositionCommitSynchronizationObject
// @exports NtDCompositionSetChannelCommitCompletionEvent NtDCompositionNotifySuperWetInkWork
pub use dconn::*;

mod composition;
pub(crate) mod share286;
// @exports NtDCompositionCreateSharedResourceHandle
pub use share286::NtDCompositionCreateSharedResourceHandle;
mod material544;
// @exports NtDCompositionGetMaterialProperty NtDCompositionSetMaterialProperty
pub use material544::{NtDCompositionGetMaterialProperty, NtDCompositionSetMaterialProperty};
pub(crate) mod shared296;
// @exports NtDCompositionRegisterThumbnailVisual NtDCompositionRegisterVirtualDesktopVisual NtDCompositionSetChildRootVisual
pub use shared296::{
    NtDCompositionRegisterThumbnailVisual, NtDCompositionRegisterVirtualDesktopVisual,
    NtDCompositionSetChildRootVisual,
};
// phnt ntuser.h: the station and cloak syscalls share USER32's Win64 ABI.
// @exports NtUserLockWindowStation NtUserUnlockWindowStation NtUserRegisterCloakedNotification
pub use crate::user32::named_more::{
    LockWindowStation as NtUserLockWindowStation,
    UnlockWindowStation as NtUserUnlockWindowStation,
    RegisterCloakedNotification as NtUserRegisterCloakedNotification,
};
// @exports NtCreateCompositionSurfaceHandle NtDCompositionDuplicateHandleToProcess
// @exports NtDCompositionWaitForCompositorClock NtDCompositionWaitForChannel
// @exports NtDCompositionCreateChannel NtDCompositionDestroyChannel NtDCompositionSetChannelConnectionId
// @exports NtDCompositionGetFrameId NtDCompositionGetFrameStatistics NtDCompositionGetStatistics NtDCompositionGetTargetStatistics
pub use composition::*;

mod gdi_ext;
// @exports NtGdiDeleteColorSpace NtGdiDrawEscape NtGdiGetCharacterPlacementW NtGdiGetETM
// @exports NtGdiGetDCforBitmap NtGdiGetObjectBitmapHandle NtGdiGetCharSet
// @exports NtGdiGetTextExtent NtGdiGetGlyphIndicesWInternal NtGdiPolyTextOutW
// @exports NtGdiCreateColorSpace NtGdiSetColorSpace NtGdiGetFontResourceInfoInternalW
// @exports NtGdiCreateServerMetaFile NtGdiGetServerMetaFileBits NtGdiEngCreateDeviceSurface
// @exports NtGdiEngCreateDeviceBitmap NtGdiEngCreateBitmap NtGdiEngLockSurface NtGdiEngUnlockSurface
// @exports NtGdiEngDeleteSurface NtGdiEngEraseSurface NtGdiXLATEOBJ_iXlate NtGdiEngCopyBits
// @exports NtGdiEngBitBlt NtGdiEngStretchBlt NtGdiEngStretchBltROP NtGdiEngTransparentBlt
// @exports NtGdiEngAlphaBlend NtGdiEngPaint
// @exports NtGdiEngCreateClip NtGdiEngDeleteClip NtGdiCLIPOBJ_cEnumStart NtGdiCLIPOBJ_bEnum
// @exports NtGdiCLIPOBJ_ppoGetPath NtGdiPATHOBJ_bEnum NtGdiPATHOBJ_vEnumStart NtGdiPATHOBJ_vGetBounds
// @exports NtGdiEngDeletePath NtGdiEngLineTo NtGdiEngFillPath NtGdiEngStrokePath
// @exports NtGdiPolyPatBlt NtGdiEngCreatePalette NtGdiEngDeletePalette NtGdiSetIcmMode
// @exports NtGdiEngAssociateSurface NtGdiEngCheckAbort
pub use gdi_ext::*;

mod drawing;
// @exports NtGdiAngleArc NtGdiEllipse NtGdiRoundRect NtGdiFrameRgn NtGdiExtFloodFill
pub use crate::misc::gdi32::{
    Ellipse as NtGdiEllipse, ExtFloodFill as NtGdiExtFloodFill,
    FrameRgn as NtGdiFrameRgn, RoundRect as NtGdiRoundRect,
};
pub use drawing::{NtGdiAngleArc, NtGdiArcInternal, NtGdiExtCreatePen, NtGdiMaskBlt, NtGdiPlgBlt};

mod classes;
// @exports NtMITInitMinuserThread NtMITUninitMinuserThread NtMITMinuserWindowCreated NtMITMinuserWindowDestroyed
// @exports NtUserCreateBaseWindow NtUserGetMinuserIdForBaseWindow
pub use crate::user32::message::minuser585::{
    NtMITInitMinuserThread, NtMITUninitMinuserThread, NtMITMinuserWindowCreated, NtMITMinuserWindowDestroyed,
    NtUserCreateBaseWindow, NtUserGetMinuserIdForBaseWindow,
};
// @exports NtUserGetWOWClass NtUserWOWModuleUnload NtUserWOWCleanup
pub use classes::{NtUserGetWOWClass, NtUserWOWModuleUnload, NtUserWOWCleanup};
// @exports NtUserRegisterClassExWOW NtUserGetClassInfoEx NtUserCreateWindowEx
// @exports NtUserInitializeClientPfnArrays NtUserSetWindowFNID
pub use classes::{NtUserInitializeClientPfnArrays, NtUserSetWindowFNID};
pub use classes::{NtUserCreateWindowEx, NtUserGetClassInfoEx, NtUserRegisterClassExWOW};

mod messages;
// @exports NtUserMessageCall
pub use messages::NtUserMessageCall;

mod clipmeta;
// @exports NtUserGetClipboardMetadata
pub use clipmeta::NtUserGetClipboardMetadata;

mod queue_port;
// @exports NtUserInitThreadCoreMessagingIocp NtUserGetQueueIocp NtUserRemoveQueueCompletion
// @exports NtUserCancelQueueEventCompletionPacket NtUserReassociateQueueEventCompletionPacket
// @exports NtUserDrainThreadCoreMessagingCompletions NtUserDrainThreadCoreMessagingCompletions2
pub use queue_port::*;

mod corelayout;
// @exports NtUserEnableResizeLayoutSynchronization NtUserIsResizeLayoutSynchronizationEnabled
// @exports NtUserBeginLayoutUpdate NtUserLayoutCompleted NtUserConfirmResizeCommit
// @exports NtUserGetResizeDCompositionSynchronizationObject
pub use corelayout::*;

mod clipboard;
// @exports NtUserGetClipboardData NtUserSetClipboardData
pub use clipboard::{NtUserGetClipboardData, NtUserSetClipboardData};

mod icons;
// @exports NtUserSetCursorIconData NtUserFindExistingCursorIcon NtUserSetSystemCursor
pub use icons::{NtUserFindExistingCursorIcon, NtUserSetCursorIconData};
pub use crate::user32::cursor::SetSystemCursor as NtUserSetSystemCursor;
pub(crate) use icons::{animated_frame, icon_step, release_cursor};

mod objects;
// @exports NtUserBuildHwndList NtUserBuildNameList NtUserOpenDesktop
// @exports NtUserCreateDesktopEx NtUserCreateWindowStation NtUserOpenWindowStation
// @exports NtUserSetObjectInformation NtUserSetProcessWindowStation NtUserSwitchDesktop
pub use objects::{
    NtUserBuildHwndList, NtUserBuildNameList, NtUserCreateDesktopEx, NtUserCreateWindowStation,
    NtUserOpenDesktop, NtUserOpenWindowStation, ObjectAttributes,
};
pub use crate::user32::misc::{
    SetProcessWindowStation as NtUserSetProcessWindowStation,
    SetUserObjectInformationW as NtUserSetObjectInformation, SwitchDesktop as NtUserSwitchDesktop,
};

mod ime;
pub(crate) mod imm463;
// @exports NtUserUpdatePerUserImmEnabling
pub use imm463::NtUserUpdatePerUserImmEnabling;
// @exports NtUserAssociateInputContext NtUserBuildHimcList NtUserCreateInputContext
// @exports NtUserDestroyInputContext NtUserDisableThreadIme NtUserQueryInputContext
// @exports NtUserNotifyIMEStatus NtUserUpdateInputContext
// @exports NtUserGetImeHotKey NtUserSetImeHotKey
pub use crate::misc::imm32::ImmDisableIME as NtUserDisableThreadIme;
pub use crate::misc::imm32::ImmGetHotKey as NtUserGetImeHotKey;
pub use ime::{
    NtUserAssociateInputContext, NtUserBuildHimcList, NtUserCreateInputContext,
    NtUserDestroyInputContext, NtUserNotifyIMEStatus, NtUserQueryInputContext,
    NtUserSetImeHotKey, NtUserUpdateInputContext,
};

// @exports NtUserDrawCaptionTemp NtUserMessageBeep NtUserEndMenu
pub use crate::user32::misc::{
    DrawCaptionTempW as NtUserDrawCaptionTemp, EndMenu as NtUserEndMenu, MessageBeep as NtUserMessageBeep,
};

// @exports NtUserGetMouseMovePointsEx NtUserGetPointerDeviceRects NtUserGetPointerType
// @exports NtUserEnableMouseInPointer NtUserIsMouseInPointerEnabled NtUserInitializeTouchInjection
pub use crate::user32::input::{
    EnableMouseInPointer as NtUserEnableMouseInPointer, GetMouseMovePointsEx as NtUserGetMouseMovePointsEx,
    GetPointerDeviceRects as NtUserGetPointerDeviceRects, GetPointerType as NtUserGetPointerType,
    InitializeTouchInjection as NtUserInitializeTouchInjection,
    IsMouseInPointerEnabled as NtUserIsMouseInPointerEnabled,
};

pub unsafe extern "win64" fn NtUserModifyUserStartupInfoFlags(mask: u32, flags: u32) -> BOOL {
    window::modify_startup_info_flags(mask, flags)
}

pub unsafe extern "win64" fn NtUserDragDetect(hwnd: HWND, x: i32, y: i32) -> BOOL {
    input::DragDetect(hwnd, x as u32 as u64 | ((y as u32 as u64) << 32))
}

// @exports NtUserAttachThreadInput NtUserBlockInput NtUserIsChildWindowDpiMessageEnabled
// @exports NtUserEnableChildWindowDpiMessage
pub use crate::user32::input::{
    enable_child_window_dpi_message as NtUserEnableChildWindowDpiMessage,
    is_child_window_dpi_message_enabled as NtUserIsChildWindowDpiMessageEnabled,
    AttachThreadInput as NtUserAttachThreadInput, BlockInput as NtUserBlockInput,
};

mod interactive;
// @exports NtUserDragObject NtUserRegisterTouchPadCapable NtUserRegisterPrecisionTouchpadWindow
// @exports NtUserSetAdditionalForegroundBoostProcesses
pub use interactive::{
    NtUserDragObject, NtUserRegisterPrecisionTouchpadWindow, NtUserRegisterTouchPadCapable,
    NtUserSetAdditionalForegroundBoostProcesses,
};
pub(crate) use interactive::touchpad_thread;

pub unsafe extern "win64" fn NtUserEnableMouseInPointerForThread() -> BOOL {
    input::enable_mouse_in_pointer_for_thread()
}

pub unsafe extern "win64" fn NtUserGetPointerInfoList(
    id: u32, kind: u32, first: usize, second: usize, size: usize, entries: *mut u32,
    pointers: *mut u32, out: *mut u8,
) -> BOOL {
    input::pointer_info_list(id, kind, first, second, size, entries, pointers, out)
}

mod state;
// @exports NtUserGetWindowDC NtUserGetSystemDpiForProcess NtUserGetThreadState NtUserQueryWindow
// @exports NtUserGetCursorFrameInfo NtUserGetIconSize NtUserChildWindowFromPointEx
// @exports NtUserRealChildWindowFromPoint NtUserEndDeferWindowPosEx NtUserAlterWindowStyle
pub use state::{
    NtUserAlterWindowStyle, NtUserChildWindowFromPointEx, NtUserDeferWindowPosAndBand,
    NtUserEndDeferWindowPosEx,
    NtUserGetCursorFrameInfo, NtUserGetIconSize, NtUserGetSystemDpiForProcess, NtUserGetThreadState,
    NtUserGetWindowDC, NtUserQueryWindow, NtUserRealChildWindowFromPoint,
};

// Wine 12.0-rc2 include/ntuser.h and dlls/win32u/{scroll,window}.c.
// These use the same scalar arguments and owner-thread dispatch as USER32.
// @exports NtUserEnableScrollBar NtUserGetScrollBarInfo NtUserSetScrollInfo NtUserShowScrollBar
// @exports NtUserBeginDeferWindowPos NtUserLogicalToPerMonitorDPIPhysicalPoint
// @exports NtUserPerMonitorDPIPhysicalToLogicalPoint NtUserGetInternalWindowPos
// @exports NtUserSetInternalWindowPos NtUserGetTitleBarInfo NtUserInternalGetWindowIcon
// @exports NtUserInternalGetWindowText NtUserShowOwnedPopups NtUserArrangeIconicWindows
// @exports NtUserGetCurrentInputMessageSource NtUserLockWindowUpdate NtUserPrintWindow
// @exports NtUserScrollDC NtUserScrollWindowEx NtUserGetWindowDisplayAffinity
pub use crate::user32::message::GetCurrentInputMessageSource as NtUserGetCurrentInputMessageSource;
pub use crate::user32::controls::{
    EnableScrollBar as NtUserEnableScrollBar, GetScrollBarInfo as NtUserGetScrollBarInfo,
    SetScrollInfo as NtUserSetScrollInfo, ShowScrollBar as NtUserShowScrollBar,
};
pub use crate::user32::window::{
    ArrangeIconicWindows as NtUserArrangeIconicWindows, BeginDeferWindowPos as NtUserBeginDeferWindowPos,
    GetWindowDisplayAffinity as NtUserGetWindowDisplayAffinity,
    GetInternalWindowPos as NtUserGetInternalWindowPos, GetTitleBarInfo as NtUserGetTitleBarInfo,
    InternalGetWindowIcon as NtUserInternalGetWindowIcon,
    InternalGetWindowText as NtUserInternalGetWindowText,
    LockWindowUpdate as NtUserLockWindowUpdate, PrintWindow as NtUserPrintWindow,
    ScrollDC as NtUserScrollDC, ScrollWindowEx as NtUserScrollWindowEx,
    SetInternalWindowPos as NtUserSetInternalWindowPos, ShowOwnedPopups as NtUserShowOwnedPopups,
    LogicalToPhysicalPointForPerMonitorDPI as NtUserLogicalToPerMonitorDPIPhysicalPoint,
    PhysicalToLogicalPointForPerMonitorDPI as NtUserPerMonitorDPIPhysicalToLogicalPoint,
};

// Additional verified syscall providers.
mod ntcomp;
// @exports NtDCompositionEnableMMCSS
pub use ntcomp::*;

mod window_more;
// @exports NtUserTestForInteractiveUser NtUserGetWinStationInfo NtUserDwmValidateWindow
// @exports NtUserCallHwndLock NtUserCallHwndLockSafe NtUserCallHwndOpt
// @exports NtUserCallHwndParamLock NtUserCallHwndParamLockSafe NtUserCallHwndSafe
// @exports NtUserCheckAccessForIntegrityLevel NtUserClearWindowState NtUserGetModernAppWindow
// @exports NtUserRegisterSiblingFrostWindow NtUserSetModernAppWindow NtUserSetWindowState
pub use window_more::*;

mod user_more;
// @exports NtUserAllowForegroundActivation NtUserAutoPromoteMouseInPointer NtUserBitBltSysBmp
// @exports NtUserBroadcastImeShowStatusChange NtUserBroadcastThemeChangeEvent NtUserCheckImeShowStatusInThread
// @exports NtUserCheckWindowThreadDesktop NtUserCsDdeUninitialize NtUserDdeInitialize
// @exports NtUserEvent NtUserUpdateInstance
// @exports NtUserDeferWindowDpiChanges NtUserDoInitMessagePumpHook NtUserDoUninitMessagePumpHook
// @exports NtUserEnablePerMonitorMenuScaling NtUserEnsureDpiDepSysMetCacheForPlateau NtUserForceEnableNumpadTranslation
// @exports NtUserForceWindowToDpiForTest NtUserGetClipboardAccessToken NtUserGetIMEShowStatus
// @exports NtUserGetOemBitmapSize NtUserGetWindowFeedbackSetting NtUserHideCursorNoCapture
// @exports NtUserIsQueueAttached NtUserLinkDpiCursor NtUserLockCursor
// @exports NtUserMNDragLeave NtUserMinMaximize NtUserNlsKbdSendIMENotification
// @exports NtUserPaintMonitor NtUserPromoteMouseInPointer NtUserQueryBSDRWindow
// @exports NtUserQueryInformationThread NtUserRegisterBSDRWindow NtUserRestoreWindowDpiChanges
// @exports NtUserSendEventMessage NtUserSetAutoRotation NtUserSetDialogControlDpiChangeBehavior
// @exports NtUserSetDialogPointer NtUserSetDpiForWindow NtUserSetForegroundWindowForApplication
// @exports NtUserSetInformationThread NtUserSetMsgBox NtUserSetThreadLayoutHandles
// @exports NtUserSetThreadState NtUserSetWindowBand NtUserSetWindowFeedbackSetting
// @exports NtUserShowSystemCursor NtUserValidateHandleSecure NtUserValidateTimerCallback
pub use user_more::*;

mod ntgdi;
// @exports NtGdiBRUSHOBJ_DeleteRbrush NtGdiBRUSHOBJ_pvAllocRbrush NtGdiBRUSHOBJ_pvGetRbrush
// @exports NtGdiBRUSHOBJ_ulGetBrushColor NtGdiCheckBitmapBits NtGdiClearBitmapAttributes
// @exports NtGdiClearBrushAttributes NtGdiCreateColorTransform NtGdiDDCCIGetCapabilitiesString
// @exports NtGdiDDCCIGetCapabilitiesStringLength NtGdiDDCCIGetTimingReport NtGdiDDCCIGetVCPFeature
// @exports NtGdiDDCCISetVCPFeature NtGdiDdQueryVisRgnUniqueness NtGdiDeleteColorTransform
// @exports NtGdiEngComputeGlyphSet NtGdiEngGradientFill NtGdiEngPlgBlt NtGdiEnumObjects
// @exports NtGdiGetDeviceCapsAll NtGdiGetDeviceWidth NtGdiGetNumberOfPhysicalMonitors
// @exports NtGdiGetPhysicalMonitorDescription NtGdiGetPhysicalMonitors NtGdiHT_Get8BPPFormatPalette
// @exports NtGdiHT_Get8BPPMaskPalette NtGdiInit NtGdiMirrorWindowOrg NtGdiMonoBitmap
// @exports NtGdiPATHOBJ_bEnumClipLines NtGdiPATHOBJ_vEnumStartClipLines NtGdiSTROBJ_bEnum
// @exports NtGdiSTROBJ_bEnumPositionsOnly NtGdiSTROBJ_bGetAdvanceWidths NtGdiSTROBJ_dwGetCodePage
// @exports NtGdiSTROBJ_vEnumStart NtGdiSetBitmapAttributes NtGdiSetBrushAttributes NtGdiSetSizeDevice
// @exports NtGdiUpdateTransform NtGdiXLATEOBJ_cGetPalette
// @exports NtGdiFONTOBJ_cGetAllGlyphHandles NtGdiFONTOBJ_pfdg NtGdiFONTOBJ_pvTrueTypeFontFile
// @exports NtGdiFONTOBJ_pxoGetXform NtGdiFONTOBJ_vGetInfo NtGdiXFORMOBJ_bApplyXform
// @exports NtGdiXFORMOBJ_iGetXform
// @exports NtGdiFONTOBJ_pifi NtGdiFONTOBJ_pQueryGlyphAttrs NtGdiFONTOBJ_cGetGlyphs
// @exports NtGdiGetStringBitmapW NtGdiSetFontEnumeration NtGdiGetPublicFontTableChangeCookie NtGdiAddInitialFonts
// @exports NtGdiEnableEudc NtGdiEudcLoadUnloadLink NtGdiGetEudcTimeStampEx NtGdiQueryFontAssocInfo
// @exports NtGdiGetEmbUFI NtGdiAddEmbFontToDC NtGdiGetEmbedFonts NtGdiChangeGhostFont
// @exports NtGdiGetMonitorID NtGdiSetPUMPDOBJ
pub use ntgdi::*;

mod gdi_objects;
// @exports NtGdiAddRemoteFontToDC NtGdiAddRemoteMMInstanceToDC NtGdiAnyLinkedFonts NtGdiColorCorrectPalette NtGdiDoBanding
// @exports NtGdiEngMarkBandingSurface NtGdiEngTextOut NtGdiForceUFIMapping NtGdiGetColorSpaceforBitmap
// @exports NtGdiGetLinkedUFIs NtGdiGetPerBandInfo NtGdiGetUFI NtGdiGetUFIPathname NtGdiGetWidthTable
// @exports NtGdiMakeInfoDC NtGdiQueryFonts NtGdiRemoveMergeFont NtGdiSetLinkedUFIs NtGdiUnmapMemFont
pub use gdi_objects::*;

mod ntgpu;
// @exports NtDxgkEnumAdapters3 NtGdiDdDDICheckExclusiveOwnership
pub use ntgpu::*;

mod ntuser_a;
// @exports NtUserCalculatePopupWindowPosition NtUserConvertMemHandle NtUserCreateEmptyCursorObject
// @exports NtUserCreateLocalMemHandle NtUserDefSetText NtUserDiscardPointerFrameMessages
// @exports NtUserFillWindow NtUserGetCIMSSM NtUserGetClassIcoCur NtUserGetControlBrush
// @exports NtUserGetControlColor NtUserGetDisplayAutoRotationPreferencesByProcessId
// @exports NtUserGetDpiForCurrentProcess NtUserGetGestureExtArgs NtUserGetInputDesktop
// @exports NtUserGetMenuIndex NtUserGetPhysicalDeviceRect NtUserGetPointerCursorId
// @exports NtUserGetPointerDevice NtUserGetPointerDeviceCursors NtUserGetPointerDeviceOrientation
// @exports NtUserGetPointerInputTransform NtUserGetProp2 NtUserGetSystemContentRects
// @exports NtUserSetSystemContentRects
// @exports NtUserSetProcessUIAccessZorder NtUserDisableProcessWindowFiltering
// @exports NtUserGetTopLevelWindow NtUserGetUnpredictedMessagePos NtUserGetWindowBand
// @exports NtUserGetWindowCompositionAttribute NtUserGetWindowMinimizeRect NtUserGetWindowProcessHandle
// @exports NtUserGhostWindowFromHungWindow
pub use ntuser_a::*;

mod ntuser_b;
// @exports NtUserHungWindowFromGhostWindow NtUserInheritWindowMonitor NtUserInjectKeyboardInput
// @exports NtUserInjectMouseInput NtUserInjectPointerInput NtUserIsMouseInputEnabled
// @exports NtUserIsNonClientDpiScalingEnabled NtUserIsTopLevelWindow
// @exports NtUserIsWindowBroadcastingDpiToChildren NtUserIsWindowDisplayChangeSuppressed
// @exports NtUserIsWindowGDIScaledDpiMessageEnabled NtUserLogicalToPhysicalDpiPointForWindow
// @exports NtUserModifyWindowTouchCapability NtUserOpenThreadDesktop NtUserPaintMenuBar
// @exports NtUserPhysicalToLogicalDpiPointForWindow NtUserQuerySendMessage NtUserRealInternalGetMessage
// @exports NtUserRealWaitMessageEx NtUserRedrawFrame NtUserRedrawFrameAndHook NtUserRedrawTitle
// @exports NtUserRegisterForTooltipDismissNotification NtUserRegisterGhostWindow
// @exports NtUserRegisterSystemThread NtUserRemoteConnectState NtUserRemoveInjectionDevice
// @exports NtUserSBGetParms NtUserSetChildWindowNoActivate NtUserSetDialogSystemMenu
// @exports NtUserSetImeOwnerWindow NtUserSetMenuFlagRtoL NtUserSetProp2 NtUserSetSysMenu
// @exports NtUserSetThreadQueueMergeSetting NtUserSetVisible NtUserSetWindowRgnEx
// @exports NtUserSetWindowsHookAW NtUserShutdownBlockReasonCreate NtUserShutdownReasonDestroy
// @exports NtUserSuppressWindowDisplayChange NtUserSwitchToThisWindow NtUserThreadMessageQueueAttached
// @exports NtUserTransformPoint NtUserTransformRect NtUserUpdateClientRect NtUserUpdateWindows
// @exports NtUserWaitAvailableMessageEx NtUserYieldTask NtUserZapActiveAndFocus
pub use ntuser_b::*;

mod wndactions;
// @exports NtUserApplyWindowAction
pub use wndactions::NtUserApplyWindowAction;

mod wndops;
// @exports NtUserAllowSetForegroundWindow NtUserClearWakeMask NtUserDisableProcessWindowsGhosting
// @exports NtUserEnableMouseInPointerForWindow NtUserEnableWindowGDIScaledDpiMessage
// @exports NtUserGetAppImeLevel NtUserGetCPD NtUserGetImeInfoEx NtUserGetInputEvent
// @exports NtUserGetQueueStatusReadonly NtUserGetSendMessageReceiver NtUserResetDblClk
// @exports NtUserSetAppImeLevel NtUserSetCursorContents NtUserSetImeInfoEx
// @exports NtUserSetProcessMousewheelRoutingMode NtUserSetThreadInputBlocked NtUserSoundSentry
pub use wndops::*;

mod verified;
// @exports NtGdiDestroyPhysicalMonitor NtUserGetAltTabInfo NtUserIsTouchWindow NtUserRegisterTasklist
// @exports NtUserGetComboBoxInfo NtUserGetListBoxInfo NtUserImpersonateDdeClientWindow
// @exports NtUserGetGestureConfig NtUserGetGestureInfo NtUserGetKeyboardType
// @exports NtUserGetPointerDeviceProperties NtUserGetPointerDevices NtUserGetRawPointerDeviceData
// @exports NtUserGetTouchInputInfo NtUserInjectTouchInput NtUserLockSetForegroundWindow
// @exports NtUserRegisterPointerDeviceNotifications NtUserRegisterTouchHitTestingWindow
// @exports NtUserSetGestureConfig NtUserUnloadKeyboardLayout NtUserGetGuiResources
// @exports NtUserCalcMenuBar NtUserChangeWindowMessageFilter NtUserChangeWindowMessageFilterEx
// @exports NtUserDrawCaption NtUserEnableNonClientDpiScaling NtUserGetAutoRotationState
// @exports NtUserGetDisplayAutoRotationPreferences NtUserLockWorkStation NtUserRegisterServicesProcess
// @exports NtUserSetDisplayAutoRotationPreferences NtUserSetDoubleClickTime NtUserShutdownBlockReasonQuery
// @exports NtUserSwapMouseButton NtUserUserHandleGrantAccess NtUserDeregisterShellHookWindow
// @exports NtUserDrawAnimatedRects NtUserLogicalToPhysicalPoint NtUserPaintDesktop
// @exports NtUserPhysicalToLogicalPoint NtUserRegisterShellHookWindow NtUserSetWindowCompositionAttribute
// @exports NtUserSetWindowDisplayAffinity NtUserUpdateWindow NtUserWindowFromPhysicalPoint
pub use verified::*;

// The ninth and tenth Win64 parameters occupy two eight-byte stack slots.
crate::win64_bridge!(fn NtUserDeferWindowPosAndBand(
    HANDLE, HWND, HWND, i32, i32, i32, i32, u32, u32, u32
) -> HANDLE);

// MIX and fill flags occupy separate Win64 stack slots, even though
// Darwin would pack both 32-bit values into a single eight-byte slot.
crate::win64_bridge!(fn NtGdiEngStrokeAndFillPath(
    *mut u8, *const u8, *const u8, *const u8, *const u8,
    *const u8, *const u8, *const u8, u32, u32
) -> BOOL);

crate::win64_bridge!(fn NtGdiArcInternal(
    u32, usize, i32, i32, i32, i32, i32, i32, i32, i32
) -> BOOL);

mod display_more;
// @exports NtUserGetOwnerTransformedMonitorRect NtUserSetMonitorWorkArea
// @exports NtUserSetDisplayConfig NtUserDisplayConfigSetDeviceInfo NtGdiDDCCISaveCurrentSettings
// @exports NtGdiGetDCDpiScaleValue NtGdiGetBitmapDpiScaleValue NtGdiScaleRgn NtGdiScaleValues
pub use display_more::*;

mod gdi_more;
// @exports NtGdiSetFontXform
pub use gdi_more::NtGdiSetFontXform;

mod rimquery;
// @exports NtRIMAreSiblingDevices NtRIMGetDevicePreparsedDataLockfree NtRIMQueryDevicePath
pub use rimquery::{NtRIMAreSiblingDevices, NtRIMGetDevicePreparsedDataLockfree, NtRIMQueryDevicePath};

mod input_more;
// @exports NtUserInitializeGenericHidInjection NtUserInjectGenericHidInput
pub use crate::user32::input::generic309::{NtUserInitializeGenericHidInjection, NtUserInjectGenericHidInput};
// @exports NtUserInitializeInputDeviceInjection NtUserInjectDeviceInput NtUserMarkWindowForRawMouse
// @exports NtUserShellRegisterHotKey NtUserEnableModernAppWindowKeyboardIntercept
// @exports NtUserPromotePointer NtUserGetPointerProprietaryId NtUserSetBrokeredForeground
pub use input_more::*;

pub(crate) mod kmt;
// @exports NtGdiDdDDISetStereoEnabled
pub use kmt::NtGdiDdDDISetStereoEnabled;
// @exports NtGdiDdDDIGetDWMVerticalBlankEvent NtGdiDdDDISetSyncRefreshCountWaitTarget
pub use kmt::vblank675::{NtGdiDdDDIGetDWMVerticalBlankEvent, NtGdiDdDDISetSyncRefreshCountWaitTarget};
// @exports NtHWCursorUpdatePointer
pub use kmt::dupl384::NtHWCursorUpdatePointer;
// @exports NtGdiDdDDICreateOutputDupl NtGdiDdDDIDestroyOutputDupl NtGdiDdDDIOutputDuplGetFrameInfo
// @exports NtGdiDdDDIOutputDuplGetMetaData NtGdiDdDDIOutputDuplReleaseFrame NtGdiDdDDIOutputDuplGetPointerShapeData
pub use kmt::dupl384::{
    NtGdiDdDDICreateOutputDupl, NtGdiDdDDIDestroyOutputDupl, NtGdiDdDDIOutputDuplGetFrameInfo,
    NtGdiDdDDIOutputDuplGetMetaData, NtGdiDdDDIOutputDuplReleaseFrame, NtGdiDdDDIOutputDuplGetPointerShapeData,
};
mod kmtpresent;
// @exports NtGdiDdDDICheckMonitorPowerState NtGdiDdDDIGetMultiPlaneOverlayCaps NtGdiDdDDIGetScanLine
// @exports NtGdiDdDDIGetPostCompositionCaps NtGdiDdDDICheckMultiPlaneOverlaySupport
// @exports NtGdiDdDDICheckMultiPlaneOverlaySupport2 NtGdiDdDDICheckMultiPlaneOverlaySupport3
// @exports NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName
pub use kmtpresent::*;

mod kmtswap;
// @exports NtGdiDdDDIAbandonSwapChain NtGdiDdDDIAcquireSwapChain
// @exports NtGdiDdDDIAddSurfaceToSwapChain NtGdiDdDDICreateSwapChain
// @exports NtGdiDdDDIGetSetSwapChainMetadata NtGdiDdDDIOpenSwapChain
// @exports NtGdiDdDDIReleaseSwapChain NtGdiDdDDIRemoveSurfaceFromSwapChain
// @exports NtGdiDdDDIUnOrderedPresentSwapChain
pub use kmtswap::*;

mod kmt_va;
// @exports NtGdiDdDDIReserveGpuVirtualAddress NtGdiDdDDIMapGpuVirtualAddress
// @exports NtGdiDdDDIFreeGpuVirtualAddress NtGdiDdDDIUpdateGpuVirtualAddress
// @exports NtGdiDdDDIUpdateAllocationProperty NtGdiDdDDIFlushHeapTransitions
// @exports NtGdiDdDDITrimProcessCommitment NtGdiDdDDISubmitCommand
// @exports NtGdiDdDDISubmitCommandToHwQueue
pub use kmt_va::*;
// @exports NtGdiDdDDICreateHwContext NtGdiDdDDIDestroyHwContext
// @exports NtGdiDdDDICreateHwQueue NtGdiDdDDIDestroyHwQueue
// @exports NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue NtGdiDdDDISubmitSignalSyncObjectsToHwQueue
// @exports NtGdiDdDDIQueryProcessOfferInfo NtGdiDdDDIInvalidateCache
// @exports NtGdiDdDDISharedPrimaryLockNotification NtGdiDdDDISharedPrimaryUnLockNotification
// @exports NtGdiDdDDIChangeVideoMemoryReservation NtGdiDdDDICheckSharedResourceAccess
// @exports NtGdiDdDDIConfigureSharedResource NtGdiDdDDICreateAllocation
// @exports NtGdiDdDDICreateAllocation2 NtGdiDdDDICreateContext NtGdiDdDDICreateContextVirtual
// @exports NtGdiDdDDICreateDevice NtGdiDdDDICreatePagingQueue
// @exports NtGdiDdDDICreateSynchronizationObject NtGdiDdDDICreateSynchronizationObject2
// @exports NtGdiDdDDIDestroyAllocation NtGdiDdDDIDestroyAllocation2 NtGdiDdDDIDestroyContext
// @exports NtGdiDdDDIDestroyDevice NtGdiDdDDIDestroyPagingQueue
// @exports NtGdiDdDDIDestroySynchronizationObject NtGdiDdDDIEscape NtGdiDdDDIEvict
// @exports NtGdiDdDDIGetAllocationPriority NtGdiDdDDIGetContextInProcessSchedulingPriority
// @exports NtGdiDdDDIGetContextSchedulingPriority NtGdiDdDDIGetDeviceState
// @exports NtGdiDdDDIGetDisplayModeList NtGdiDdDDIGetMultisampleMethodList
// @exports NtGdiDdDDIGetProcessDeviceRemovalSupport NtGdiDdDDIGetProcessSchedulingPriorityClass
// @exports NtGdiDdDDIGetRuntimeData NtGdiDdDDIGetSharedPrimaryHandle
// @exports NtGdiDdDDIGetSharedResourceAdapterLuid NtGdiDdDDILock NtGdiDdDDILock2
// @exports NtGdiDdDDIMakeResident NtGdiDdDDIMarkDeviceAsError NtGdiDdDDIOfferAllocations
// @exports NtGdiDdDDIOpenKeyedMutexFromNtHandle NtGdiDdDDIOpenNtHandleFromName
// @exports NtGdiDdDDIOpenResource NtGdiDdDDIOpenResource2 NtGdiDdDDIOpenResourceFromNtHandle
// @exports NtGdiDdDDIOpenSyncObjectFromNtHandle NtGdiDdDDIOpenSyncObjectFromNtHandle2
// @exports NtGdiDdDDIOpenSyncObjectNtHandleFromName NtGdiDdDDIOpenSynchronizationObject
// @exports NtGdiDdDDIPresent NtGdiDdDDIQueryAllocationResidency NtGdiDdDDIQueryResourceInfo
// @exports NtGdiDdDDIQueryResourceInfoFromNtHandle NtGdiDdDDIQueryStatistics
// @exports NtGdiDdDDIQueryVidPnExclusiveOwnership NtGdiDdDDIQueryVideoMemoryInfo
// @exports NtGdiDdDDIReclaimAllocations NtGdiDdDDIReclaimAllocations2
// @exports NtGdiDdDDIReleaseProcessVidPnSourceOwners NtGdiDdDDIRender
// @exports NtGdiDdDDISetAllocationPriority NtGdiDdDDISetContextInProcessSchedulingPriority
// @exports NtGdiDdDDISetContextSchedulingPriority NtGdiDdDDISetDisplayMode
// @exports NtGdiDdDDISetGammaRamp NtGdiDdDDISetMonitorColorSpaceTransform NtGdiDdDDISetProcessSchedulingPriorityClass
// @exports NtGdiDdDDISetProcessDeviceRemovalSupport NtDxgkSubmitPresentBltToHwQueue NtDxgkSubmitPresentToHwQueue
// @exports NtGdiDdDDISetQueuedLimit NtGdiDdDDISetVidPnSourceOwner NtGdiDdDDIShareObjects
// @exports NtGdiDdDDISignalSynchronizationObject NtGdiDdDDISignalSynchronizationObjectFromCpu
// @exports NtGdiDdDDISignalSynchronizationObjectFromGpu
// @exports NtGdiDdDDISignalSynchronizationObjectFromGpu2 NtGdiDdDDIUnlock NtGdiDdDDIUnlock2
// @exports NtGdiDdDDIWaitForIdle NtGdiDdDDIWaitForSynchronizationObject
// @exports NtGdiDdDDIWaitForSynchronizationObjectFromCpu
// @exports NtGdiDdDDIWaitForSynchronizationObjectFromGpu NtGdiDdDDIWaitForVerticalBlankEvent
// @exports NtGdiDdDDIWaitForVerticalBlankEvent2
// @exports NtGdiDdDDICreateBundleObject NtGdiDdDDIExtractBundleObject
// @exports NtGdiDdDDIGetResourcePresentPrivateDriverData NtGdiDdDDIQueryFSEBlock NtGdiDdDDISetFSEBlock
// @exports NtDxgkIsFeatureEnabled NtGdiDdDDIAdjustFullscreenGamma
// @exports NtDxgkGetProperties NtDxgkSetProperties
// @exports NtGdiBeginGdiRendering NtGdiEndGdiRendering NtGdiCreateBitmapFromDxSurface NtGdiCreateBitmapFromDxSurface2
pub use kmt::{
    NtGdiBeginGdiRendering, NtGdiEndGdiRendering, NtGdiCreateBitmapFromDxSurface, NtGdiCreateBitmapFromDxSurface2,
    NtDxgkGetProperties, NtDxgkSetProperties,
    NtDxgkIsFeatureEnabled, NtGdiDdDDIAdjustFullscreenGamma,
    NtGdiDdDDISetProcessDeviceRemovalSupport, NtDxgkSubmitPresentBltToHwQueue, NtDxgkSubmitPresentToHwQueue,
    NtGdiDdDDICreateBundleObject, NtGdiDdDDIExtractBundleObject,
    NtGdiDdDDIGetResourcePresentPrivateDriverData, NtGdiDdDDIQueryFSEBlock, NtGdiDdDDISetFSEBlock,
    NtGdiDdDDICreateHwContext, NtGdiDdDDIDestroyHwContext,
    NtGdiDdDDICreateHwQueue, NtGdiDdDDIDestroyHwQueue,
    NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue, NtGdiDdDDISubmitSignalSyncObjectsToHwQueue,
    NtGdiDdDDIQueryProcessOfferInfo, NtGdiDdDDIInvalidateCache,
    NtGdiDdDDISharedPrimaryLockNotification, NtGdiDdDDISharedPrimaryUnLockNotification,
    NtGdiDdDDIChangeVideoMemoryReservation, NtGdiDdDDICheckSharedResourceAccess,
    NtGdiDdDDIConfigureSharedResource, NtGdiDdDDICreateAllocation, NtGdiDdDDICreateAllocation2,
    NtGdiDdDDICreateContext, NtGdiDdDDICreateContextVirtual, NtGdiDdDDICreateDevice,
    NtGdiDdDDICreatePagingQueue, NtGdiDdDDICreateSynchronizationObject,
    NtGdiDdDDICreateSynchronizationObject2, NtGdiDdDDIDestroyAllocation,
    NtGdiDdDDIDestroyAllocation2, NtGdiDdDDIDestroyContext, NtGdiDdDDIDestroyDevice,
    NtGdiDdDDIDestroyPagingQueue, NtGdiDdDDIDestroySynchronizationObject, NtGdiDdDDIEscape,
    NtGdiDdDDIEvict, NtGdiDdDDIGetAllocationPriority,
    NtGdiDdDDIGetContextInProcessSchedulingPriority, NtGdiDdDDIGetContextSchedulingPriority,
    NtGdiDdDDIGetDeviceState, NtGdiDdDDIGetDisplayModeList, NtGdiDdDDIGetMultisampleMethodList,
    NtGdiDdDDIGetProcessDeviceRemovalSupport, NtGdiDdDDIGetProcessSchedulingPriorityClass,
    NtGdiDdDDIGetRuntimeData, NtGdiDdDDIGetSharedPrimaryHandle,
    NtGdiDdDDIGetSharedResourceAdapterLuid, NtGdiDdDDILock, NtGdiDdDDILock2,
    NtGdiDdDDIMakeResident, NtGdiDdDDIMarkDeviceAsError, NtGdiDdDDIOfferAllocations,
    NtGdiDdDDIOpenKeyedMutexFromNtHandle, NtGdiDdDDIOpenNtHandleFromName, NtGdiDdDDIOpenResource,
    NtGdiDdDDIOpenResource2, NtGdiDdDDIOpenResourceFromNtHandle,
    NtGdiDdDDIOpenSyncObjectFromNtHandle, NtGdiDdDDIOpenSyncObjectFromNtHandle2,
    NtGdiDdDDIOpenSyncObjectNtHandleFromName, NtGdiDdDDIOpenSynchronizationObject,
    NtGdiDdDDIPresent, NtGdiDdDDIQueryAllocationResidency, NtGdiDdDDIQueryResourceInfo,
    NtGdiDdDDIQueryResourceInfoFromNtHandle, NtGdiDdDDIQueryStatistics,
    NtGdiDdDDIQueryVidPnExclusiveOwnership, NtGdiDdDDIQueryVideoMemoryInfo,
    NtGdiDdDDIReclaimAllocations, NtGdiDdDDIReclaimAllocations2,
    NtGdiDdDDIReleaseProcessVidPnSourceOwners, NtGdiDdDDIRender, NtGdiDdDDISetAllocationPriority,
    NtGdiDdDDISetContextInProcessSchedulingPriority, NtGdiDdDDISetContextSchedulingPriority,
    NtGdiDdDDISetDisplayMode, NtGdiDdDDISetGammaRamp, NtGdiDdDDISetMonitorColorSpaceTransform,
    NtGdiDdDDISetProcessSchedulingPriorityClass,
    NtGdiDdDDISetQueuedLimit, NtGdiDdDDISetVidPnSourceOwner, NtGdiDdDDIShareObjects,
    NtGdiDdDDISignalSynchronizationObject, NtGdiDdDDISignalSynchronizationObjectFromCpu,
    NtGdiDdDDISignalSynchronizationObjectFromGpu, NtGdiDdDDISignalSynchronizationObjectFromGpu2,
    NtGdiDdDDIUnlock, NtGdiDdDDIUnlock2, NtGdiDdDDIWaitForIdle,
    NtGdiDdDDIWaitForSynchronizationObject, NtGdiDdDDIWaitForSynchronizationObjectFromCpu,
    NtGdiDdDDIWaitForSynchronizationObjectFromGpu, NtGdiDdDDIWaitForVerticalBlankEvent,
    NtGdiDdDDIWaitForVerticalBlankEvent2,
};

pub(crate) mod keyed_mutex;
// @exports NtGdiDdDDICreateKeyedMutex NtGdiDdDDICreateKeyedMutex2 NtGdiDdDDIDestroyKeyedMutex
// @exports NtGdiDdDDIOpenKeyedMutex NtGdiDdDDIOpenKeyedMutex2
// @exports NtGdiDdDDIAcquireKeyedMutex NtGdiDdDDIAcquireKeyedMutex2
// @exports NtGdiDdDDIReleaseKeyedMutex NtGdiDdDDIReleaseKeyedMutex2
pub use keyed_mutex::{
    NtGdiDdDDIAcquireKeyedMutex, NtGdiDdDDIAcquireKeyedMutex2,
    NtGdiDdDDICreateKeyedMutex, NtGdiDdDDICreateKeyedMutex2,
    NtGdiDdDDIDestroyKeyedMutex, NtGdiDdDDIOpenKeyedMutex, NtGdiDdDDIOpenKeyedMutex2,
    NtGdiDdDDIReleaseKeyedMutex, NtGdiDdDDIReleaseKeyedMutex2,
};

pub(crate) mod adapter;
// @exports NtGdiDdDDIEnumAdapters NtGdiDdDDIEnumAdapters2 NtGdiDdDDICloseAdapter
// @exports NtGdiDdDDIOpenAdapterFromDeviceName NtGdiDdDDIOpenAdapterFromHdc NtGdiDdDDIQueryAdapterInfo
// @exports NtGdiDdDDICheckOcclusion NtGdiDdDDICheckVidPnExclusiveOwnership
pub use adapter::{
    NtGdiDdDDICheckOcclusion, NtGdiDdDDICheckVidPnExclusiveOwnership,
    NtGdiDdDDICloseAdapter, NtGdiDdDDIEnumAdapters, NtGdiDdDDIEnumAdapters2,
    NtGdiDdDDIOpenAdapterFromDeviceName, NtGdiDdDDIOpenAdapterFromHdc,
    NtGdiDdDDIQueryAdapterInfo,
};

// The GDI32 and Win32k DC-from-memory contracts use the same caller-owned
// D3DKMT descriptors. Keep handle-pair validation and lifetime in GDI32.
// @exports NtGdiDdDDICreateDCFromMemory NtGdiDdDDIDestroyDCFromMemory
pub use crate::misc::gdi32::{
    D3DKMTCreateDCFromMemory as NtGdiDdDDICreateDCFromMemory,
    D3DKMTDestroyDCFromMemory as NtGdiDdDDIDestroyDCFromMemory,
};

mod dib;
// @exports NtGdiCreateDIBBrush NtGdiCreatePatternBrushInternal NtGdiIcmBrushInfo
pub use dib::{
    NtGdiCreateDIBBrush, NtGdiCreateDIBitmapInternal, NtGdiCreatePatternBrushInternal,
    NtGdiIcmBrushInfo, NtGdiSetDIBitsToDeviceInternal, NtGdiStretchDIBitsInternal,
};

// Preserve Win64's eight-byte slots for the adjacent scan counts, sizes,
// flags and transforms above the AAPCS64 register argument boundary.
crate::win64_bridge!(fn NtGdiCreateDIBitmapInternal(
    usize, i32, i32, u32, *const u8, *const u8, u32, u32, u32, u32, HANDLE
) -> usize);
crate::win64_bridge!(fn NtGdiSetDIBitsToDeviceInternal(
    usize, i32, i32, u32, u32, i32, i32, u32, u32, *const u8, *const u8, u32, u32, u32, BOOL, HANDLE
) -> i32);
crate::win64_bridge!(fn NtGdiStretchDIBitsInternal(
    usize, i32, i32, i32, i32, i32, i32, i32, i32, *const u8, *const u8, u32, u32, u32, u32, HANDLE
) -> i32);

crate::win64_bridge!(fn NtGdiExtCreatePen(
    u32, u32, u32, u32, usize, usize, u32, *const u32, u32, BOOL, usize
) -> usize);
crate::win64_bridge!(fn NtGdiMaskBlt(
    usize, i32, i32, i32, i32, usize, i32, i32, usize, i32, i32, u32, u32
) -> BOOL);
crate::win64_bridge!(fn NtGdiPlgBlt(
    usize, *const GdiPoint, usize, i32, i32, i32, i32, usize, i32, i32, u32
) -> BOOL);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "NtGdiExtCreatePen", ptr: crate::Ptr(crate::bridge_entry!(NtGdiExtCreatePen)) },
    crate::Export { name: "NtGdiMaskBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiMaskBlt)) },
    crate::Export { name: "NtGdiPlgBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiPlgBlt)) },
    crate::Export { name: "NtGdiCreateDIBitmapInternal", ptr: crate::Ptr(crate::bridge_entry!(NtGdiCreateDIBitmapInternal)) },
    crate::Export { name: "NtGdiSetDIBitsToDeviceInternal", ptr: crate::Ptr(crate::bridge_entry!(NtGdiSetDIBitsToDeviceInternal)) },
    crate::Export { name: "NtGdiStretchDIBitsInternal", ptr: crate::Ptr(crate::bridge_entry!(NtGdiStretchDIBitsInternal)) },
    crate::Export { name: "NtGdiEngStrokeAndFillPath", ptr: crate::Ptr(crate::bridge_entry!(NtGdiEngStrokeAndFillPath)) },
    crate::Export { name: "NtGdiArcInternal", ptr: crate::Ptr(crate::bridge_entry!(NtGdiArcInternal)) },
    crate::Export { name: "NtUserDeferWindowPosAndBand", ptr: crate::Ptr(crate::bridge_entry!(NtUserDeferWindowPosAndBand)) },
    crate::Export { name: "NtGdiBitBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiBitBlt)) },
    crate::Export { name: "NtGdiTransparentBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiTransparentBlt)) },
    crate::Export { name: "NtGdiStretchBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiStretchBlt)) },
    crate::Export { name: "NtGdiAlphaBlend", ptr: crate::Ptr(crate::bridge_entry!(NtGdiAlphaBlend)) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (2521, "GetProcessUIContextInformation"),
];

// Win32 / NtUser PROCESS_UICONTEXT & PROCESS_UI_FLAGS (ext-ms-win-ntuser-uicontext-ext-l1-1-0 #2521)
pub const PROCESS_UICONTEXT_DESKTOP: u32 = 0;
pub const PROCESS_UICONTEXT_IMMERSIVE: u32 = 1;
pub const PROCESS_UICONTEXT_IMMERSIVE_BROKER: u32 = 2;
pub const PROCESS_UICONTEXT_IMMERSIVE_BROWSER: u32 = 3;

pub const PROCESS_UIF_NONE: u32 = 0;
pub const PROCESS_UIF_AUTHORING_MODE: u32 = 1;
pub const PROCESS_UIF_RESTRICTIONS_DISABLED: u32 = 2;

/// Win32/NtUser `PROCESS_UICONTEXT_INFORMATION` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessUiContextInformation {
    pub process_ui_context: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<ProcessUiContextInformation>() == 8);

// ---------------------------------------------------------------------------
// Wine 12.0-rc2 NtUserCall* dispatch codes (include/ntuser.h,
// dlls/win32u/window.c, server/window.c and dlls/win32u/scroll.c).
// ---------------------------------------------------------------------------

const NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW: u32 = 0;
const NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS: u32 = 1;
const NTUSER_CALL_NO_PARAM_GET_LAST_INPUT_TIME: u32 = 2;
const NTUSER_CALL_NO_PARAM_GET_PROGMAN_WINDOW: u32 = 3;
const NTUSER_CALL_NO_PARAM_GET_SHELL_WINDOW: u32 = 4;
const NTUSER_CALL_NO_PARAM_GET_TASKMAN_WINDOW: u32 = 5;
const NTUSER_CALL_NO_PARAM_DISPLAY_MODE_CHANGED: u32 = 6;

const NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON: u32 = 0;
const NTUSER_CALL_ONE_PARAM_ENABLE_DC: u32 = 1;
const NTUSER_CALL_ONE_PARAM_GET_MENU_ITEM_COUNT: u32 = 4;
const NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT: u32 = 5;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR: u32 = 6;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_BRUSH: u32 = 7;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_PEN: u32 = 8;
const NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS: u32 = 9;
const NTUSER_CALL_ONE_PARAM_GET_VIRTUAL_SCREEN_RECT: u32 = 10;
const NTUSER_CALL_ONE_PARAM_SET_THREAD_DPI_AWARENESS_CONTEXT: u32 = 12;
const NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE: u32 = 14;

const NTUSER_CALL_TWO_PARAM_GET_MENU_INFO: u32 = 1;
const NTUSER_CALL_TWO_PARAM_GET_MONITOR_INFO: u32 = 2;
const NTUSER_CALL_TWO_PARAM_GET_SYSTEM_METRICS_FOR_DPI: u32 = 3;
const NTUSER_CALL_TWO_PARAM_MONITOR_FROM_RECT: u32 = 4;
const NTUSER_CALL_TWO_PARAM_ADJUST_WINDOW_RECT: u32 = 7;
const NTUSER_CALL_TWO_PARAM_GET_VIRTUAL_SCREEN_RECT: u32 = 8;

const NTUSER_CALL_HWND_GET_DPI_FOR_WINDOW: u32 = 2;
const NTUSER_CALL_HWND_GET_LAST_ACTIVE_POPUP: u32 = 3;
const NTUSER_CALL_HWND_GET_PARENT: u32 = 5;
const NTUSER_CALL_HWND_GET_WINDOW_DPI_AWARENESS_CONTEXT: u32 = 6;
const NTUSER_CALL_HWND_GET_WINDOW_INPUT_CONTEXT: u32 = 7;
const NTUSER_CALL_HWND_GET_WINDOW_SYS_SUB_MENU: u32 = 8;
const NTUSER_CALL_HWND_GET_WINDOW_TEXT_LENGTH: u32 = 9;
const NTUSER_CALL_HWND_IS_WINDOW: u32 = 10;
const NTUSER_CALL_HWND_IS_WINDOW_ENABLED: u32 = 11;
const NTUSER_CALL_HWND_IS_WINDOW_UNICODE: u32 = 12;
const NTUSER_CALL_HWND_IS_WINDOW_VISIBLE: u32 = 13;
const NTUSER_CALL_HWND_SET_FOREGROUND_WINDOW_INTERNAL: u32 = 14;

const NTUSER_CALL_HWND_PARAM_CLIENT_TO_SCREEN: u32 = 0;
const NTUSER_CALL_HWND_PARAM_GET_CHILD_RECT: u32 = 1;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A: u32 = 2;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W: u32 = 3;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_A: u32 = 4;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_W: u32 = 5;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_WORD: u32 = 6;
const NTUSER_CALL_HWND_PARAM_GET_SCROLL_INFO: u32 = 7;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_INFO: u32 = 8;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A: u32 = 9;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_W: u32 = 10;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_A: u32 = 11;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_W: u32 = 12;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT: u32 = 13;
const NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT: u32 = 14;
const NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT: u32 = 15;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_RELATIVE: u32 = 16;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_THREAD: u32 = 17;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_WORD: u32 = 18;
const NTUSER_CALL_HWND_PARAM_IS_CHILD: u32 = 19;
const NTUSER_CALL_HWND_PARAM_MAP_WINDOW_POINTS: u32 = 20;
const NTUSER_CALL_HWND_PARAM_MIRROR_RGN: u32 = 21;
const NTUSER_CALL_HWND_PARAM_MONITOR_FROM_WINDOW: u32 = 22;
const NTUSER_CALL_HWND_PARAM_SCREEN_TO_CLIENT: u32 = 23;
const NTUSER_CALL_HWND_PARAM_GET_WIN_MONITOR_DPI: u32 = 28;

// Wine 12.0-rc2 include/ntgdi.h, DC dispatch codes.
const NTGDI_LP_TO_DP: u32 = 0;
const NTGDI_DP_TO_LP: u32 = 1;
const NTGDI_LP_TO_DP_RAW: u32 = 2;

const NTGDI_SET_MAP_MODE: u32 = 8;
const NTGDI_SET_BK_COLOR: u32 = 100;
const NTGDI_SET_BK_MODE: u32 = 101;
const NTGDI_SET_TEXT_COLOR: u32 = 102;
const NTGDI_SET_DC_BRUSH_COLOR: u32 = 103;
const NTGDI_SET_DC_PEN_COLOR: u32 = 104;
const NTGDI_SET_GRAPHICS_MODE: u32 = 105;
const NTGDI_SET_ROP2: u32 = 106;
const NTGDI_SET_TEXT_ALIGN: u32 = 107;

const NTGDI_GET_ARC_DIRECTION: u32 = 0;
const NTGDI_GET_BK_COLOR: u32 = 1;
const NTGDI_GET_BK_MODE: u32 = 2;
const NTGDI_GET_DC_BRUSH_COLOR: u32 = 3;
const NTGDI_GET_DC_PEN_COLOR: u32 = 4;
const NTGDI_GET_GRAPHICS_MODE: u32 = 5;
const NTGDI_GET_LAYOUT: u32 = 6;
const NTGDI_GET_POLY_FILL_MODE: u32 = 7;
const NTGDI_GET_ROP2: u32 = 8;
const NTGDI_GET_TEXT_COLOR: u32 = 9;
const NTGDI_GET_IS_MEM_DC: u32 = 10;
const NTGDI_HAS_OPENGL: u32 = 11;

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xC000_0005u32 as i32;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;

/// Win64 `UNICODE_STRING` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub _pad: u32,
    pub buffer: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdjustWindowRectParams {
    style: u32,
    ex_style: u32,
    menu: BOOL,
    dpi: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GetWindowRectsParams {
    rect: *mut RECT,
    dpi: u32,
}

#[repr(C)]
struct GetScrollInfoParams {
    bar: i32,
    info: *mut u8,
}

#[repr(C)]
struct MapWindowPointsParams {
    to: HWND,
    points: *mut POINT,
    count: u32,
    dpi: u32,
}

const _: () = {
    assert!(std::mem::size_of::<GetScrollInfoParams>() == 16);
    assert!(std::mem::size_of::<MapWindowPointsParams>() == 24);
};

/// A null descriptor means no filter. A malformed counted name must
/// never become a wildcard, the default display, or a different name
/// truncated at an embedded NUL.
unsafe fn read_unicode_string(us: *const UnicodeString) -> Result<Option<Vec<u16>>, ()> {
    if us.is_null() {
        return Ok(None);
    }
    if !crate::user32::guest::valid(us as usize, std::mem::size_of::<UnicodeString>(), false) {
        return Err(());
    }
    let length = std::ptr::addr_of!((*us).length).read_unaligned() as usize;
    let capacity = std::ptr::addr_of!((*us).maximum_length).read_unaligned() as usize;
    let buffer = std::ptr::addr_of!((*us).buffer).read_unaligned();
    if length == 0 {
        return Ok(Some(vec![0]));
    }
    if length % 2 != 0 || length > capacity || !crate::user32::guest::valid(buffer as usize, length, false) {
        return Err(());
    }
    let mut out = crate::strings::read_wide_slice(buffer, length / 2);
    if out.last().copied() == Some(0) {
        out.pop();
    }
    if out.contains(&0) {
        return Err(());
    }
    out.push(0);
    Ok(Some(out))
}

// ===========================================================================
// NtUser* — DC, Painting & Window Regions
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetDC(hwnd: HWND) -> usize {
    window::GetDC(hwnd)
}

pub unsafe extern "win64" fn NtUserGetDCEx(hwnd: HWND, clip_rgn: usize, flags: u32) -> usize {
    window::GetDCEx(hwnd, clip_rgn, flags)
}

pub unsafe extern "win64" fn NtUserReleaseDC(hwnd: HWND, hdc: usize) -> i32 {
    window::ReleaseDC(hwnd, hdc)
}

pub unsafe extern "win64" fn NtUserBeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> usize {
    window::BeginPaint(hwnd, ps)
}

pub unsafe extern "win64" fn NtUserEndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL {
    window::EndPaint(hwnd, ps)
}

pub unsafe extern "win64" fn NtUserInvalidateRect(
    hwnd: HWND,
    rect: *const RECT,
    erase: BOOL,
) -> BOOL {
    window::InvalidateRect(hwnd, rect, erase)
}

pub unsafe extern "win64" fn NtUserValidateRect(hwnd: HWND, rect: *const RECT) -> BOOL {
    window::ValidateRect(hwnd, rect)
}

// @exports NtUserGetUpdateRgn NtUserExcludeUpdateRgn NtUserInvalidateRgn NtUserValidateRgn
pub use crate::user32::window::{
    ExcludeUpdateRgn as NtUserExcludeUpdateRgn, GetUpdateRgn as NtUserGetUpdateRgn,
    InvalidateRgn as NtUserInvalidateRgn, ValidateRgn as NtUserValidateRgn,
};

pub unsafe extern "win64" fn NtUserGetWindowRgnEx(hwnd: HWND, hrgn: usize, flags: u32) -> i32 {
    // USER32 passes zero. No extended query flags are defined in ntuser.h.
    if flags != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    window::GetWindowRgn(hwnd, hrgn)
}

pub unsafe extern "win64" fn NtUserRedrawWindow(
    hwnd: HWND,
    rect: *const RECT,
    rgn: usize,
    flags: u32,
) -> BOOL {
    window::RedrawWindow(hwnd, rect, rgn, flags)
}

pub unsafe extern "win64" fn NtUserGetUpdateRect(
    hwnd: HWND,
    rect: *mut RECT,
    erase: BOOL,
) -> BOOL {
    window::GetUpdateRect(hwnd, rect, erase)
}

pub unsafe extern "win64" fn NtUserSetWindowRgn(hwnd: HWND, hrgn: usize, redraw: BOOL) -> i32 {
    window::SetWindowRgn(hwnd, hrgn, redraw)
}

pub unsafe extern "win64" fn NtUserWindowFromDC(hdc: usize) -> HWND {
    u32_misc::WindowFromDC(hdc)
}

// ===========================================================================
// NtUser* — Messages & Timers
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetMessage(
    msg: *mut MSG,
    hwnd: HWND,
    first: u32,
    last: u32,
) -> BOOL {
    message::GetMessageW(msg, hwnd, first, last)
}

pub unsafe extern "win64" fn NtUserPeekMessage(
    msg: *mut MSG,
    hwnd: HWND,
    first: u32,
    last: u32,
    flags: u32,
) -> BOOL {
    message::PeekMessageW(msg, hwnd, first, last, flags)
}

pub unsafe extern "win64" fn NtUserDispatchMessage(msg: *const MSG) -> LRESULT {
    message::DispatchMessageW(msg)
}

pub unsafe extern "win64" fn NtUserTranslateMessage(msg: *const MSG, _flags: u32) -> BOOL {
    message::TranslateMessage(msg)
}

pub unsafe extern "win64" fn NtUserWaitMessage() -> BOOL {
    message::WaitMessage()
}

pub unsafe extern "win64" fn NtUserGetMessagePos() -> u32 {
    message::GetMessagePos()
}

pub unsafe extern "win64" fn NtUserReplyMessage(result: LRESULT) -> BOOL {
    message::ReplyMessage(result)
}

pub unsafe extern "win64" fn NtUserPostMessage(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> BOOL {
    message::PostMessageW(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserPostThreadMessage(
    tid: u32,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> BOOL {
    message::PostThreadMessageW(tid, msg, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserSetTimer(
    hwnd: HWND,
    id: usize,
    timeout: u32,
    proc_: usize,
    tolerance: u32,
) -> usize {
    message::SetCoalescableTimer(hwnd, id, timeout, proc_, tolerance)
}

pub unsafe extern "win64" fn NtUserSetSystemTimer(hwnd: HWND, id: usize, timeout: u32) -> usize {
    message::SetSystemTimer(hwnd, id, timeout, 0)
}

pub unsafe extern "win64" fn NtUserKillSystemTimer(hwnd: HWND, id: usize) -> BOOL {
    message::KillSystemTimer(hwnd, id)
}

pub unsafe extern "win64" fn NtUserGetQueueStatus(flags: u32) -> u32 {
    message::GetQueueStatus(flags)
}

pub unsafe extern "win64" fn NtUserSetMessageExtraInfo(value: LPARAM) -> LPARAM {
    message::SetMessageExtraInfo(value)
}

pub unsafe extern "win64" fn NtUserPostQuitMessage(code: i32) -> BOOL {
    message::PostQuitMessage(code);
    TRUE
}

pub unsafe extern "win64" fn NtUserNotifyWinEvent(event: u32, hwnd: HWND, object: i32, child: i32) {
    u32_misc::NotifyWinEvent(event, hwnd, object, child);
}

pub unsafe extern "win64" fn NtUserKillTimer(hwnd: HWND, id: usize) -> BOOL {
    message::KillTimer(hwnd, id)
}

pub unsafe extern "win64" fn NtUserMsgWaitForMultipleObjectsEx(
    count: u32,
    handles: *const HANDLE,
    timeout: u32,
    mask: u32,
    flags: u32,
) -> u32 {
    message::MsgWaitForMultipleObjectsEx(count, handles, timeout, mask, flags)
}

pub unsafe extern "win64" fn NtUserRegisterWindowMessage(name: *const UnicodeString) -> u32 {
    match read_unicode_string(name) {
        Ok(Some(w)) => u32_misc::RegisterWindowMessageW(w.as_ptr()),
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

// ===========================================================================
// NtUser* — Window Lifecycle, Geometry, Style & Properties
// ===========================================================================

pub unsafe extern "win64" fn NtUserDestroyWindow(hwnd: HWND) -> BOOL {
    window::DestroyWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserShowWindow(hwnd: HWND, cmd: i32) -> BOOL {
    window::ShowWindow(hwnd, cmd)
}

pub unsafe extern "win64" fn NtUserShowWindowAsync(hwnd: HWND, cmd: i32) -> BOOL {
    window::ShowWindowAsync(hwnd, cmd)
}

pub unsafe extern "win64" fn NtUserMoveWindow(
    hwnd: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    repaint: BOOL,
) -> BOOL {
    window::MoveWindow(hwnd, x, y, cx, cy, repaint)
}

pub unsafe extern "win64" fn NtUserSetWindowPos(
    hwnd: HWND,
    after: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> BOOL {
    window::SetWindowPos(hwnd, after, x, y, cx, cy, flags)
}

pub unsafe extern "win64" fn NtUserEnableWindow(hwnd: HWND, enable: BOOL) -> BOOL {
    window::EnableWindow(hwnd, enable)
}

pub unsafe extern "win64" fn NtUserSetWindowLong(
    hwnd: HWND,
    offset: i32,
    newval: i32,
    ansi: BOOL,
) -> i32 {
    // Wine's win32u/window.c passes sizeof(LONG) straight to the window
    // implementation. The Win64 index guard belongs to USER32 only.
    if offset == window::GWLP_WNDPROC {
        return NtUserSetWindowLongPtr(hwnd, offset, newval as isize, ansi) as i32;
    }
    window::set_long(hwnd as usize, offset, newval as isize, 4) as i32
}

pub unsafe extern "win64" fn NtUserSetWindowLongPtr(
    hwnd: HWND,
    offset: i32,
    newval: isize,
    ansi: BOOL,
) -> isize {
    if ansi != 0 {
        window::SetWindowLongPtrA(hwnd, offset, newval)
    } else {
        window::SetWindowLongPtrW(hwnd, offset, newval)
    }
}

pub unsafe extern "win64" fn NtUserSetSysColors(count: i32, indices: *const i32, values: *const u32) -> BOOL {
    u32_misc::SetSysColors(count, indices, values)
}

pub unsafe extern "win64" fn NtUserGetWindowContextHelpId(hwnd: HWND) -> u32 {
    window::GetWindowContextHelpId(hwnd)
}

pub unsafe extern "win64" fn NtUserSetWindowContextHelpId(hwnd: HWND, id: u32) -> BOOL {
    window::SetWindowContextHelpId(hwnd, id)
}

pub unsafe extern "win64" fn NtUserSetWindowWord(hwnd: HWND, offset: i32, value: u16) -> u16 {
    window::SetWindowWord(hwnd, offset, value)
}

pub unsafe extern "win64" fn NtUserSetClassWord(hwnd: HWND, offset: i32, value: u16) -> u16 {
    window::SetClassWord(hwnd, offset, value)
}

pub unsafe extern "win64" fn NtUserSetClassLong(
    hwnd: HWND,
    offset: i32,
    newval: i32,
    _ansi: BOOL,
) -> u32 {
    window::SetClassLongW(hwnd, offset, newval)
}

pub unsafe extern "win64" fn NtUserSetClassLongPtr(
    hwnd: HWND,
    offset: i32,
    newval: isize,
    _ansi: BOOL,
) -> usize {
    window::SetClassLongPtrW(hwnd, offset, newval as usize)
}

pub unsafe extern "win64" fn NtUserGetWindowPlacement(
    hwnd: HWND,
    wpl: *mut WINDOWPLACEMENT,
) -> BOOL {
    window::GetWindowPlacement(hwnd, wpl)
}

pub unsafe extern "win64" fn NtUserSetWindowPlacement(
    hwnd: HWND,
    wpl: *const WINDOWPLACEMENT,
) -> BOOL {
    window::SetWindowPlacement(hwnd, wpl)
}

pub unsafe extern "win64" fn NtUserUpdateLayeredWindow(
    hwnd: HWND, dst_dc: usize, dst: *const POINT, size: *const GdiSize,
    src_dc: usize, src: *const POINT, key: u32, blend: *const u32,
    flags: u32, dirty: *const RECT,
) -> BOOL {
    window::update_layered_window(hwnd, dst_dc, dst, size, src_dc, src, key, blend, flags, dirty)
}

pub unsafe extern "win64" fn NtUserGetLayeredWindowAttributes(
    hwnd: HWND,
    key: *mut u32,
    alpha: *mut u8,
    flags: *mut u32,
) -> BOOL {
    window::GetLayeredWindowAttributes(hwnd, key, alpha, flags)
}

pub unsafe extern "win64" fn NtUserSetLayeredWindowAttributes(
    hwnd: HWND,
    key: u32,
    alpha: u8,
    flags: u32,
) -> BOOL {
    window::SetLayeredWindowAttributes(hwnd, key, alpha, flags)
}

pub unsafe extern "win64" fn NtUserSetParent(hwnd: HWND, parent: HWND) -> HWND {
    window::set_parent(hwnd, parent)
}

pub unsafe extern "win64" fn NtUserGetAncestor(hwnd: HWND, flags: u32) -> HWND {
    window::GetAncestor(hwnd, flags)
}

pub unsafe extern "win64" fn NtUserFindWindowEx(
    parent: HWND,
    child: HWND,
    class_us: *const UnicodeString,
    title_us: *const UnicodeString,
    _unk: u32,
) -> HWND {
    let (Ok(cls_w), Ok(title_w)) = (read_unicode_string(class_us), read_unicode_string(title_us)) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let cls_ptr = match cls_w.as_deref() {
        None => std::ptr::null(),
        Some([0]) => {
            // A zero-length descriptor may instead name a USER class atom.
            let atom = std::ptr::addr_of!((*class_us).buffer).read_unaligned() as usize;
            if atom > u16::MAX as usize {
                return std::ptr::null_mut();
            }
            atom as *const u16
        }
        Some(name) => name.as_ptr(),
    };
    let title_ptr = title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    window::FindWindowExW(parent, child, cls_ptr, title_ptr)
}

pub unsafe extern "win64" fn NtUserFlashWindowEx(info: *const u8) -> BOOL {
    window::FlashWindowEx(info)
}

pub unsafe extern "win64" fn NtUserWindowFromPoint(x: i32, y: i32) -> HWND {
    window::WindowFromPoint(POINT { x, y })
}

pub unsafe extern "win64" fn NtUserGetProp(hwnd: HWND, name: LPCWSTR) -> usize {
    window::GetPropW(hwnd, name)
}

pub unsafe extern "win64" fn NtUserBuildPropList(
    hwnd: HWND, count: u32, buffer: *mut u8, total: *mut u32,
) -> NTSTATUS {
    if buffer.is_null() || total.is_null() { return 0xc000_000du32 as NTSTATUS; }
    let Some(props) = window::property_snapshot(hwnd as usize) else {
        return 0xc000_0008u32 as NTSTATUS;
    };
    // struct ntuser_property_list, Wine 12.0-rc2 include/ntuser.h.
    let copied = props.len().min(count as usize);
    if !crate::user32::guest::valid(total as usize, 4, true)
        || (copied != 0 && !crate::user32::guest::valid(buffer as usize, copied * 16, true))
    {
        return STATUS_ACCESS_VIOLATION;
    }
    for (i, prop) in props.iter().take(count as usize).enumerate() {
        let p = buffer.add(i * 16);
        p.cast::<u64>().write_unaligned(prop.data as u64);
        p.add(8).cast::<u16>().write_unaligned(prop.atom);
        p.add(10).write(prop.string as u8);
    }
    total.write_unaligned(props.len() as u32);
    if props.len() > count as usize { 0xc000_0023u32 as NTSTATUS } else { STATUS_SUCCESS }
}

pub unsafe extern "win64" fn NtUserGetAtomName(atom: u16, name: *mut UnicodeString) -> u32 {
    if !gdi32::guest_buffer(name, 1, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let dst = std::ptr::addr_of!((*name).buffer).read_unaligned();
    let cap = usize::from(std::ptr::addr_of!((*name).maximum_length).read_unaligned()) / 2;
    if cap == 0 || dst.is_null() {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    // Window classes belong to the USER atom namespace (Wine server/class.c).
    // Property and registered-message strings use the runtime global fallback.
    let mut tmp = [0u16; 256];
    let len = if let Some(c) = class::find(&class::ClassName::Atom(atom)) {
        crate::strings::write_wide_z(tmp.as_mut_ptr(), tmp.len(), &c.name)
    } else {
        crate::kernel32::process::GlobalGetAtomNameW(atom, tmp.as_mut_ptr(), 256) as usize
    };
    if len == 0 { return 0; }
    let n = len.min(cap - 1);
    if !gdi32::guest_buffer(dst, n + 1, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr().cast::<u8>(), dst.cast::<u8>(), n * 2);
    dst.add(n).write_unaligned(0);
    n as u32
}

pub unsafe extern "win64" fn NtUserSetProp(hwnd: HWND, str_w: LPCWSTR, handle: usize) -> BOOL {
    window::SetPropW(hwnd, str_w, handle)
}

pub unsafe extern "win64" fn NtUserRemoveProp(hwnd: HWND, str_w: LPCWSTR) -> usize {
    window::RemovePropW(hwnd, str_w)
}

pub unsafe extern "win64" fn NtUserGetWindowThread(hwnd: HWND, pid: *mut u32) -> u32 {
    window::GetWindowThreadProcessId(hwnd, pid)
}

pub unsafe extern "win64" fn NtUserGetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32 {
    // 26100 UserGetWindowThreadProcessId validates type 0x17. Ordinary
    // HWNDs are handled separately by user32!GetWindowThreadProcessId.
    crate::user32::message::minuser585::thread_id(hwnd as usize, pid)
}

// Wine 12.0-rc2 dlls/win32u/class.c and dlls/win32u/tests/win32u.c:
// MaximumLength counts bytes including the terminator. The caller's
// UNICODE_STRING header, notably its input Length, is never modified.
pub unsafe extern "win64" fn NtUserGetClassName(
    hwnd: HWND,
    real: BOOL,
    out: *mut UnicodeString,
) -> i32 {
    if !crate::user32::guest::valid(out as usize, std::mem::size_of::<UnicodeString>(), false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let capacity = usize::from(std::ptr::addr_of!((*out).maximum_length).read_unaligned()) / 2;
    let buffer = std::ptr::addr_of!((*out).buffer).read_unaligned();
    if capacity <= 1 {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !crate::user32::guest::valid(buffer as usize, capacity * 2, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    if real != FALSE {
        window::RealGetWindowClassW(hwnd, buffer, capacity as u32) as i32
    } else {
        window::GetClassNameW(hwnd, buffer, capacity as i32)
    }
}

pub unsafe extern "win64" fn NtUserUnregisterClass(
    name: *const UnicodeString,
    instance: HINSTANCE,
    menu_name: *mut *mut c_void,
) -> BOOL {
    classes::unregister(name, instance, menu_name)
}

// @exports NtUserSetShellWindowEx NtUserSetProgmanWindow NtUserSetTaskmanWindow
// @exports NtUserSetShellChangeNotifyHWND
pub use crate::user32::window::{
    SetShellChangeNotifyWindow as NtUserSetShellChangeNotifyHWND,
    SetProgmanWindow as NtUserSetProgmanWindow, SetShellWindowEx as NtUserSetShellWindowEx,
    SetTaskmanWindow as NtUserSetTaskmanWindow,
};

// ===========================================================================
// NtUser* — Input, Focus, Keyboard, Cursor & RawInput
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetKeyState(vkey: i32) -> i16 {
    input::GetKeyState(vkey)
}

pub unsafe extern "win64" fn NtUserGetAsyncKeyState(key: i32) -> i16 {
    input::GetAsyncKeyState(key)
}

/// Wine 12 dlls/user32/tests/input.c establishes 0 for NULL and 2 for
/// a live HWND. Follow win32u/input.c for invalid handles as well. The
/// return value is an INT. No synthetic message is posted.
pub unsafe extern "win64" fn NtUserScheduleDispatchNotification(hwnd: HWND) -> i32 {
    let Some(target) = window::get(hwnd as usize) else { return 0 };
    // The local dispatcher shares the queue's kernel wait key. Never
    // create a new queue for an owner which may already have detached.
    if let Some(queue) = message::queue_of(target.tid) {
        queue.notify_dispatch();
    }
    2
}

pub unsafe extern "win64" fn NtUserGetKeyboardState(state: *mut u8) -> BOOL {
    input::GetKeyboardState(state)
}

pub unsafe extern "win64" fn NtUserSetKeyboardState(state: *const u8) -> BOOL {
    input::SetKeyboardState(state)
}

pub unsafe extern "win64" fn NtUserGetCursorPos(pt: *mut POINT) -> BOOL {
    cursor::GetCursorPos(pt)
}

pub unsafe extern "win64" fn NtUserSetCursorPos(x: i32, y: i32) -> BOOL {
    cursor::SetCursorPos(x, y)
}

pub unsafe extern "win64" fn NtUserClipCursor(rect: *const RECT) -> BOOL {
    cursor::ClipCursor(rect)
}

pub unsafe extern "win64" fn NtUserGetClipCursor(rect: *mut RECT) -> BOOL {
    cursor::GetClipCursor(rect)
}

pub unsafe extern "win64" fn NtUserGetCursor() -> usize {
    cursor::GetCursor()
}

pub unsafe extern "win64" fn NtUserSetCursor(hcursor: usize) -> usize {
    cursor::SetCursor(hcursor)
}

pub unsafe extern "win64" fn NtUserShowCursor(show: BOOL) -> i32 {
    cursor::ShowCursor(show)
}

pub unsafe extern "win64" fn NtUserGetCursorInfo(info: *mut CURSORINFO) -> BOOL {
    cursor::GetCursorInfo(info)
}

pub unsafe extern "win64" fn NtUserDestroyCursor(hcursor: usize, _arg: u32) -> BOOL {
    cursor::DestroyCursor(hcursor)
}

/// Wine 12 include/ntuser.h and win32u.spec both declare nine arguments.
pub unsafe extern "win64" fn NtUserDrawIconEx(
    hdc: usize, x: i32, y: i32, icon: usize, width: i32, height: i32,
    step: u32, brush: usize, flags: u32,
) -> BOOL {
    gdi32::DrawIconEx(hdc, x, y, icon, width, height, step, brush, flags)
}

pub unsafe extern "win64" fn NtUserGetIconInfo(
    icon: usize,
    info: *mut ICONINFO,
    module: *mut UnicodeString,
    res_name: *mut UnicodeString,
    _bpp: *mut u32,
    _unk: i32,
) -> BOOL {
    icons::info(icon, info, module, res_name)
}

pub unsafe extern "win64" fn NtUserGetForegroundWindow() -> HWND {
    input::GetForegroundWindow()
}

pub unsafe extern "win64" fn NtUserSetForegroundWindow(hwnd: HWND) -> BOOL {
    input::SetForegroundWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserSetActiveWindow(hwnd: HWND) -> HWND {
    input::SetActiveWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserSetFocus(hwnd: HWND) -> HWND {
    input::SetFocus(hwnd)
}

pub unsafe extern "win64" fn NtUserSetCapture(hwnd: HWND) -> HWND {
    input::SetCapture(hwnd)
}

pub unsafe extern "win64" fn NtUserReleaseCapture() -> BOOL {
    input::ReleaseCapture()
}

pub unsafe extern "win64" fn NtUserGetGUIThreadInfo(id: u32, info: *mut GUITHREADINFO) -> BOOL {
    input::GetGUIThreadInfo(id, info)
}

pub unsafe extern "win64" fn NtUserMapVirtualKeyEx(code: u32, maptype: u32, layout: usize) -> u32 {
    input::MapVirtualKeyExW(code, maptype, layout)
}

pub unsafe extern "win64" fn NtUserToUnicodeEx(
    virt: u32,
    scan: u32,
    state: *const u8,
    buf: *mut u16,
    size: i32,
    flags: u32,
    layout: usize,
) -> i32 {
    input::ToUnicodeEx(virt, scan, state, buf, size, flags, layout)
}

pub unsafe extern "win64" fn NtUserVkKeyScanEx(chr: u16, layout: usize) -> u16 {
    input::VkKeyScanExW(chr, layout) as u16
}

pub unsafe extern "win64" fn NtUserGetKeyNameText(lparam: i32, buf: *mut u16, size: i32) -> i32 {
    input::GetKeyNameTextW(lparam, buf, size)
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayout(tid: u32) -> usize {
    input::GetKeyboardLayout(tid)
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayoutList(size: i32, list: *mut usize) -> u32 {
    input::GetKeyboardLayoutList(size, list) as u32
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayoutName(name: *mut u16) -> BOOL {
    input::GetKeyboardLayoutNameW(name)
}

pub unsafe extern "win64" fn NtUserActivateKeyboardLayout(layout: usize, flags: u32) -> usize {
    input::ActivateKeyboardLayout(layout, flags)
}

pub unsafe extern "win64" fn NtUserSendInput(count: u32, inputs: *const u8, size: i32) -> u32 {
    u32_misc::SendInput(count, inputs, size)
}

pub unsafe extern "win64" fn NtUserTrackMouseEvent(info: *mut u8) -> BOOL {
    window::TrackMouseEvent(info)
}

pub unsafe extern "win64" fn NtUserRegisterRawInputDevices(
    devices: *const RAWINPUTDEVICE,
    count: u32,
    size: u32,
) -> BOOL {
    input::RegisterRawInputDevices(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRegisteredRawInputDevices(
    devices: *mut RAWINPUTDEVICE,
    count: *mut u32,
    size: u32,
) -> u32 {
    input::GetRegisteredRawInputDevices(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputData(
    rawinput: usize,
    command: u32,
    data: *mut u8,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    input::GetRawInputData(rawinput, command, data, size, header_size)
}

pub unsafe extern "win64" fn NtUserGetRawInputDeviceList(
    devices: *mut RAWINPUTDEVICELIST,
    count: *mut u32,
    size: u32,
) -> u32 {
    input::GetRawInputDeviceList(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputDeviceInfo(
    handle: usize,
    command: u32,
    data: *mut u8,
    size: *mut u32,
) -> u32 {
    input::GetRawInputDeviceInfoW(handle, command, data, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputBuffer(
    data: *mut *mut u8,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    input::GetRawInputBuffer(data as *mut u8, size, header_size)
}

pub unsafe extern "win64" fn NtUserGetDoubleClickTime() -> u32 {
    window::GetDoubleClickTime()
}

pub unsafe extern "win64" fn NtUserRegisterHotKey(
    hwnd: HWND,
    id: i32,
    modifiers: u32,
    vk: u32,
) -> BOOL {
    u32_misc::RegisterHotKey(hwnd, id, modifiers, vk)
}

pub unsafe extern "win64" fn NtUserUnregisterHotKey(hwnd: HWND, id: i32) -> BOOL {
    u32_misc::UnregisterHotKey(hwnd, id)
}

// USER32 and NT calls share per-thread ownership and visibility nesting.
// @exports NtUserCreateCaret NtUserDestroyCaret NtUserGetCaretPos NtUserSetCaretPos
// @exports NtUserGetCaretBlinkTime NtUserSetCaretBlinkTime NtUserShowCaret NtUserHideCaret
pub use crate::user32::controls::{
    CreateCaret as NtUserCreateCaret, DestroyCaret as NtUserDestroyCaret,
    GetCaretBlinkTime as NtUserGetCaretBlinkTime, GetCaretPos as NtUserGetCaretPos,
    HideCaret as NtUserHideCaret, SetCaretBlinkTime as NtUserSetCaretBlinkTime,
    SetCaretPos as NtUserSetCaretPos, ShowCaret as NtUserShowCaret,
};

// ===========================================================================
// NtUser* — Metrics, SystemParametersInfo, Monitors, DPI, Clipboard, Menus
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetSystemMetrics(index: i32) -> i32 {
    u32_misc::GetSystemMetrics(index)
}

pub unsafe extern "win64" fn NtUserGetSystemMetricsForDpi(index: i32, dpi: u32) -> i32 {
    u32_misc::GetSystemMetricsForDpi(index, dpi)
}

pub unsafe extern "win64" fn NtUserSystemParametersInfo(
    action: u32,
    val: u32,
    ptr: *mut u8,
    winini: u32,
) -> BOOL {
    u32_misc::SystemParametersInfoW(action, val, ptr, winini)
}

pub unsafe extern "win64" fn NtUserSystemParametersInfoForDpi(
    action: u32,
    val: u32,
    ptr: *mut u8,
    winini: u32,
    dpi: u32,
) -> BOOL {
    u32_misc::SystemParametersInfoForDpi(action, val, ptr, winini, dpi)
}

pub unsafe extern "win64" fn NtUserGetDpiForMonitor(
    hmonitor: usize,
    dpi_type: u32,
    x: *mut u32,
    y: *mut u32,
) -> BOOL {
    u32_misc::GetDpiForMonitorInternal(hmonitor, dpi_type as i32, x, y)
}

pub unsafe extern "win64" fn NtUserGetProcessDpiAwarenessContext(process: HANDLE) -> u32 {
    u32_misc::GetDpiAwarenessContextForProcess(process) as u32
}

pub unsafe extern "win64" fn NtUserSetProcessDpiAwarenessContext(
    awareness: u32,
    _unknown: u32,
) -> BOOL {
    u32_misc::SetProcessDpiAwarenessContext(awareness as i32 as isize)
}

pub unsafe extern "win64" fn NtUserEnumDisplayMonitors(
    hdc: usize,
    rect: *const RECT,
    proc_: Option<unsafe extern "win64" fn(usize, usize, *mut RECT, LPARAM) -> BOOL>,
    lp: LPARAM,
) -> BOOL {
    monitor::EnumDisplayMonitors(hdc, rect, proc_, lp)
}

pub unsafe extern "win64" fn NtUserEnumDisplayDevices(
    device: *const UnicodeString,
    index: u32,
    info: *mut u8,
    flags: u32,
) -> NTSTATUS {
    let Ok(dev_w) = read_unicode_string(device) else {
        return 0xc000_000du32 as NTSTATUS;
    };
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    if monitor::EnumDisplayDevicesW(ptr, index, info, flags) != 0 {
        STATUS_SUCCESS
    } else {
        0xC000_0001u32 as i32 // STATUS_UNSUCCESSFUL
    }
}

pub unsafe extern "win64" fn NtUserEnumDisplaySettings(
    device: *const UnicodeString,
    mode: u32,
    dm: *mut u8,
    flags: u32,
) -> BOOL {
    let Ok(dev_w) = read_unicode_string(device) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    monitor::EnumDisplaySettingsExW(ptr, mode, dm, flags)
}

pub unsafe extern "win64" fn NtUserChangeDisplaySettings(
    device: *const UnicodeString,
    dm: *const u8,
    hwnd: HWND,
    flags: u32,
    lparam: *mut c_void,
) -> i32 {
    let Ok(dev_w) = read_unicode_string(device) else {
        return -5; // DISP_CHANGE_BADPARAM
    };
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    monitor::ChangeDisplaySettingsExW(ptr, dm, hwnd, flags, lparam)
}

// The raw query exposes the process layout before USER32 applies its
// executable-resource fallback. The setter updates the same process state.
// @exports NtUserGetProcessDefaultLayout NtUserSetProcessDefaultLayout
pub use crate::user32::misc::nt_get_process_default_layout as NtUserGetProcessDefaultLayout;
pub use crate::user32::misc::SetProcessDefaultLayout as NtUserSetProcessDefaultLayout;

// @exports NtUserQueryDisplayConfig
pub use crate::user32::monitor::QueryDisplayConfig as NtUserQueryDisplayConfig;

pub unsafe extern "win64" fn NtUserGetDisplayConfigBufferSizes(
    flags: u32,
    num_paths: *mut u32,
    num_modes: *mut u32,
) -> i32 {
    monitor::GetDisplayConfigBufferSizes(flags, num_paths, num_modes)
}

pub unsafe extern "win64" fn NtUserDisplayConfigGetDeviceInfo(packet: *mut u8) -> NTSTATUS {
    monitor::nt_display_config_get_device_info(packet)
}

pub unsafe extern "win64" fn NtUserOpenClipboard(hwnd: HWND, _unk: u32) -> BOOL {
    u32_misc::OpenClipboard(hwnd)
}

pub unsafe extern "win64" fn NtUserCloseClipboard() -> BOOL {
    u32_misc::CloseClipboard()
}

pub unsafe extern "win64" fn NtUserEmptyClipboard() -> BOOL {
    u32_misc::EmptyClipboard()
}

pub unsafe extern "win64" fn NtUserCountClipboardFormats() -> i32 {
    u32_misc::CountClipboardFormats()
}

pub unsafe extern "win64" fn NtUserEnumClipboardFormats(format: u32) -> u32 {
    u32_misc::EnumClipboardFormats(format)
}

pub unsafe extern "win64" fn NtUserIsClipboardFormatAvailable(format: u32) -> BOOL {
    u32_misc::IsClipboardFormatAvailable(format)
}

pub unsafe extern "win64" fn NtUserGetClipboardSequenceNumber() -> u32 {
    u32_misc::GetClipboardSequenceNumber()
}

pub unsafe extern "win64" fn NtUserGetPriorityClipboardFormat(formats: *const u32, count: i32) -> i32 {
    u32_misc::GetPriorityClipboardFormat(formats, count)
}

pub unsafe extern "win64" fn NtUserGetUpdatedClipboardFormats(formats: *mut u32, count: u32, out: *mut u32) -> BOOL {
    u32_misc::GetUpdatedClipboardFormats(formats, count, out)
}

pub unsafe extern "win64" fn NtUserGetClipboardOwner() -> HWND {
    u32_misc::GetClipboardOwner()
}

pub unsafe extern "win64" fn NtUserGetOpenClipboardWindow() -> HWND {
    u32_misc::GetOpenClipboardWindow()
}

pub unsafe extern "win64" fn NtUserGetClipboardViewer() -> HWND {
    u32_misc::GetClipboardViewer()
}

pub unsafe extern "win64" fn NtUserSetClipboardViewer(hwnd: HWND) -> HWND {
    u32_misc::SetClipboardViewer(hwnd)
}

pub unsafe extern "win64" fn NtUserChangeClipboardChain(hwnd: HWND, next: HWND) -> BOOL {
    u32_misc::ChangeClipboardChain(hwnd, next)
}

pub unsafe extern "win64" fn NtUserAddClipboardFormatListener(hwnd: HWND) -> BOOL {
    u32_misc::AddClipboardFormatListener(hwnd)
}

pub unsafe extern "win64" fn NtUserRemoveClipboardFormatListener(hwnd: HWND) -> BOOL {
    u32_misc::RemoveClipboardFormatListener(hwnd)
}

pub unsafe extern "win64" fn NtUserGetClipboardFormatName(
    format: u32,
    buf: LPWSTR,
    maxlen: i32,
) -> i32 {
    u32_misc::GetClipboardFormatNameW(format, buf, maxlen)
}

pub unsafe extern "win64" fn NtUserCreateAcceleratorTable(table: *const u8, count: i32) -> usize {
    u32_misc::CreateAcceleratorTableW(table, count)
}

pub unsafe extern "win64" fn NtUserCopyAcceleratorTable(h: usize, table: *mut u8, count: i32) -> i32 {
    u32_misc::CopyAcceleratorTableW(h, table, count)
}

pub unsafe extern "win64" fn NtUserDestroyAcceleratorTable(h: usize) -> BOOL {
    u32_misc::DestroyAcceleratorTable(h)
}

pub unsafe extern "win64" fn NtUserTranslateAccelerator(hwnd: HWND, h: usize, msg: *const MSG) -> i32 {
    u32_misc::TranslateAcceleratorW(hwnd, h, msg)
}

// Wine 12.0-rc2 include/ntuser.h and dlls/win32u/menu.c, Copyright
// 1993 Robert J. Amstadt, 1995, 2009 Alexandre Julliard (LGPL-2.1-or-later).
// @exports NtUserDrawMenuBarTemp NtUserGetMenuBarInfo NtUserGetMenuItemRect
// @exports NtUserHiliteMenuItem NtUserSetSystemMenu
pub use crate::user32::misc::{
    DrawMenuBarTemp as NtUserDrawMenuBarTemp, GetMenuBarInfo as NtUserGetMenuBarInfo,
    GetMenuItemRect as NtUserGetMenuItemRect, HiliteMenuItem as NtUserHiliteMenuItem,
    SetSystemMenu as NtUserSetSystemMenu,
};

pub unsafe extern "win64" fn NtUserMenuItemFromPoint(hwnd: HWND, menu: usize, x: i32, y: i32) -> i32 {
    // USER32 takes a POINT by value. The syscall receives separate coordinates.
    let point = u64::from(x as u32) | (u64::from(y as u32) << 32);
    u32_misc::MenuItemFromPoint(hwnd, menu, point)
}

pub unsafe extern "win64" fn NtUserCreateMenu() -> usize {
    u32_misc::CreateMenu()
}

pub unsafe extern "win64" fn NtUserCreatePopupMenu() -> usize {
    u32_misc::CreatePopupMenu()
}

pub unsafe extern "win64" fn NtUserDestroyMenu(hmenu: usize) -> BOOL {
    u32_misc::DestroyMenu(hmenu)
}

pub unsafe extern "win64" fn NtUserSetMenu(hwnd: HWND, hmenu: usize) -> BOOL {
    u32_misc::SetMenu(hwnd, hmenu)
}

pub unsafe extern "win64" fn NtUserDrawMenuBar(hwnd: HWND) -> BOOL {
    u32_misc::DrawMenuBar(hwnd)
}

pub unsafe extern "win64" fn NtUserDeleteMenu(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::DeleteMenu(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserRemoveMenu(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::RemoveMenu(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserEnableMenuItem(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::EnableMenuItem(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserCheckMenuItem(hmenu: usize, id: u32, flags: u32) -> u32 {
    u32_misc::CheckMenuItem(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserGetSystemMenu(hwnd: HWND, revert: BOOL) -> usize {
    u32_misc::GetSystemMenu(hwnd, revert)
}

pub unsafe extern "win64" fn NtUserSetMenuContextHelpId(menu: usize, help: u32) -> BOOL {
    u32_misc::SetMenuContextHelpId(menu, help)
}

pub unsafe extern "win64" fn NtUserSetMenuDefaultItem(menu: usize, id: u32, by_pos: u32) -> BOOL {
    u32_misc::SetMenuDefaultItem(menu, id, by_pos)
}

pub unsafe extern "win64" fn NtUserThunkedMenuInfo(menu: usize, info: *const u8) -> BOOL {
    if info.is_null() {
        crate::teb::set_last_error(998); // ERROR_NOACCESS
        return FALSE;
    }
    u32_misc::SetMenuInfo(menu, info)
}

// Wine 12.0-rc2 include/ntuser.h, NtUserThunkedMenuItemInfo dispatch codes.
// Methods 2–8 are Wine extensions to the native insertion/update call.
pub unsafe extern "win64" fn NtUserThunkedMenuItemInfo(
    menu: usize, pos: u32, flags: u32, method: u32, info: *mut u8, _text: *const UnicodeString,
) -> u32 {
    let by_pos = (flags & 0x400 != 0) as BOOL;
    if matches!(method, 0 | 1 | 5 | 6) {
        if !info.is_null() && !valid_param::<u32>(info as usize, false) {
            return 0;
        }
        // The syscall requires a full MENUITEMINFO. USER32 also accepts
        // the pre-hbmpItem layout and validates the nested caption buffer.
        if info.is_null() || info.cast::<u32>().read_unaligned() != 80 {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    }
    match method {
        0 => u32_misc::SetMenuItemInfoW(menu, pos, by_pos, info) as u32,
        1 => u32_misc::InsertMenuItemW(menu, pos, by_pos, info) as u32,
        2 if valid_param::<[u8; 68]>(info as usize, false) => {
            let last = info.add(64).cast::<u32>().read_unaligned();
            let check = info.add(4).cast::<u32>().read_unaligned();
            u32_misc::CheckMenuRadioItem(menu, pos, last, check, flags) as u32
        }
        3 => u32_misc::GetMenuDefaultItem(menu, pos, flags),
        4 => u32_misc::GetMenuItemID(menu, pos as i32),
        5 => u32_misc::GetMenuItemInfoA(menu, pos, by_pos, info) as u32,
        6 => u32_misc::GetMenuItemInfoW(menu, pos, by_pos, info) as u32,
        7 => u32_misc::GetMenuState(menu, pos, flags),
        8 => u32_misc::GetSubMenu(menu, pos as i32) as u32,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserTrackPopupMenuEx(
    hmenu: usize,
    flags: u32,
    x: i32,
    y: i32,
    hwnd: HWND,
    params: *const u8,
) -> BOOL {
    u32_misc::TrackPopupMenuEx(hmenu, flags, x, y, hwnd, params)
}

pub unsafe extern "win64" fn NtUserSetWindowsHookEx(
    inst: HINSTANCE,
    _module: *const UnicodeString,
    tid: u32,
    id: i32,
    proc_: usize,
    ansi: BOOL,
) -> usize {
    if ansi != 0 {
        u32_misc::SetWindowsHookExA(id, proc_, inst, tid)
    } else {
        u32_misc::SetWindowsHookExW(id, proc_, inst, tid)
    }
}

// Wine 12.0-rc2 dlls/win32u/hook.c uses the wide message layout and
// reports an unmatched (id, proc) differently from USER32.
// @exports NtUserCallMsgFilter
pub use crate::user32::misc::CallMsgFilterW as NtUserCallMsgFilter;

pub unsafe extern "win64" fn NtUserUnhookWindowsHook(id: i32, proc_: usize) -> BOOL {
    let result = u32_misc::UnhookWindowsHook(id, proc_);
    if result == FALSE {
        crate::teb::set_last_error(1404); // ERROR_INVALID_HOOK_HANDLE
    }
    result
}

pub unsafe extern "win64" fn NtUserUnhookWindowsHookEx(handle: usize) -> BOOL {
    u32_misc::UnhookWindowsHookEx(handle)
}

pub unsafe extern "win64" fn NtUserCallNextHookEx(
    hhook: usize,
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    u32_misc::CallNextHookEx(hhook, code, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserSetWinEventHook(
    event_min: u32,
    event_max: u32,
    inst: HINSTANCE,
    _module: *const UnicodeString,
    proc_: usize,
    pid: u32,
    tid: u32,
    flags: u32,
) -> usize {
    u32_misc::SetWinEventHook(event_min, event_max, inst, proc_, pid, tid, flags)
}

pub unsafe extern "win64" fn NtUserUnhookWinEvent(handle: usize) -> BOOL {
    u32_misc::UnhookWinEvent(handle)
}

pub unsafe extern "win64" fn NtUserGetProcessWindowStation() -> usize {
    u32_misc::GetProcessWindowStation()
}

pub unsafe extern "win64" fn NtUserCloseWindowStation(handle: usize) -> BOOL {
    u32_misc::CloseWindowStation(handle)
}

pub unsafe extern "win64" fn NtUserGetThreadDesktop(tid: u32) -> usize {
    u32_misc::GetThreadDesktop(tid)
}

pub unsafe extern "win64" fn NtUserSetThreadDesktop(handle: usize) -> BOOL {
    u32_misc::SetThreadDesktop(handle)
}

pub unsafe extern "win64" fn NtUserCloseDesktop(handle: usize) -> BOOL {
    u32_misc::CloseDesktop(handle)
}

pub unsafe extern "win64" fn NtUserOpenInputDesktop(
    flags: u32,
    inherit: BOOL,
    access: u32,
) -> usize {
    u32_misc::OpenInputDesktop(flags, inherit, access)
}

pub unsafe extern "win64" fn NtUserGetObjectInformation(
    handle: usize,
    index: i32,
    info: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    u32_misc::GetUserObjectInformationW(handle, index, info, len, needed)
}

pub unsafe extern "win64" fn NtUserWaitForInputIdle(
    process: HANDLE,
    timeout: u32,
    wow: BOOL,
) -> u32 {
    message::wait_for_input_idle(process, timeout, wow)
}

// ===========================================================================
// NtUserCallNoParam / OneParam / TwoParam / Hwnd / HwndParam
// ===========================================================================

pub unsafe extern "win64" fn NtUserCallNoParam(code: u32) -> usize {
    match code {
        NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW => window::GetDesktopWindow() as usize,
        NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS => crate::user32::dialog::GetDialogBaseUnits() as usize,
        NTUSER_CALL_NO_PARAM_GET_LAST_INPUT_TIME => {
            let mut lii = [0u8; 8];
            lii[0..4].copy_from_slice(&8u32.to_le_bytes());
            if input::GetLastInputInfo(lii.as_mut_ptr()) != 0 {
                u32::from_le_bytes([lii[4], lii[5], lii[6], lii[7]]) as usize
            } else {
                0
            }
        }
        NTUSER_CALL_NO_PARAM_GET_PROGMAN_WINDOW => window::GetProgmanWindow() as usize,
        NTUSER_CALL_NO_PARAM_GET_SHELL_WINDOW => window::GetShellWindow() as usize,
        NTUSER_CALL_NO_PARAM_GET_TASKMAN_WINDOW => window::GetTaskmanWindow() as usize,
        NTUSER_CALL_NO_PARAM_DISPLAY_MODE_CHANGED => 0,
        _ => 0,
    }
}

// Probe indirect arguments before dispatch. The legacy Wine selectors
// sometimes put a pointer to a parameter block inside a pointer-sized slot.
unsafe fn valid_param<T>(address: usize, output: bool) -> bool {
    let ok = crate::user32::guest::valid(address, std::mem::size_of::<T>(), output);
    if !ok {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
    }
    ok
}

unsafe fn store_rect(address: usize, rect: RECT) -> usize {
    if !valid_param::<RECT>(address, true) {
        return 0;
    }
    (address as *mut RECT).write_unaligned(rect);
    1
}

pub unsafe extern "win64" fn NtUserCallOneParam(arg: usize, code: u32) -> usize {
    match code {
        83 /* SFI_SETSHELLCHANGENOTIFYHWND */ => NtUserSetShellChangeNotifyHWND(arg as HWND) as usize,
        NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON => icons::reserve(arg as BOOL != FALSE),
        NTUSER_CALL_ONE_PARAM_ENABLE_DC => {
            // Wine set_dce_flags(DCHF_ENABLEDC) returns the previous disabled
            // bit. Our DCs stay enabled across ReleaseDC, even when clipped.
            if !matches!(gdi32::GetObjectType(arg), OBJ_DC | OBJ_MEMDC) {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            }
            0
        }
        NTUSER_CALL_ONE_PARAM_GET_MENU_ITEM_COUNT => u32_misc::GetMenuItemCount(arg) as usize,
        NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT => store_rect(arg, monitor::primary_rect()),
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR => u32_misc::GetSysColor(arg as i32) as usize,
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_BRUSH => u32_misc::GetSysColorBrush(arg as i32),
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_PEN => u32_misc::paint::sys_color_pen(arg as i32),
        NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS => {
            u32_misc::GetSystemMetrics(arg as i32) as isize as usize
        }
        NTUSER_CALL_ONE_PARAM_GET_VIRTUAL_SCREEN_RECT => store_rect(arg, u32_misc::virtual_screen()),
        NTUSER_CALL_ONE_PARAM_SET_THREAD_DPI_AWARENESS_CONTEXT => {
            u32_misc::set_thread_dpi_context(arg as isize) as usize
        }
        NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE => {
            input::get_async_keyboard_state(arg as *mut u8) as usize
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallTwoParam(arg1: usize, arg2: usize, code: u32) -> usize {
    match code {
        NTUSER_CALL_TWO_PARAM_GET_MENU_INFO => u32_misc::GetMenuInfo(arg1, arg2 as *mut u8) as usize,
        NTUSER_CALL_TWO_PARAM_GET_MONITOR_INFO => {
            monitor::GetMonitorInfoW(arg1, arg2 as *mut u8) as usize
        }
        NTUSER_CALL_TWO_PARAM_GET_SYSTEM_METRICS_FOR_DPI => {
            u32_misc::GetSystemMetricsForDpi(arg1 as i32, arg2 as u32) as isize as usize
        }
        NTUSER_CALL_TWO_PARAM_MONITOR_FROM_RECT => {
            monitor::MonitorFromRect(arg1 as *const RECT, arg2 as u32)
        }
        NTUSER_CALL_TWO_PARAM_ADJUST_WINDOW_RECT => {
            if !valid_param::<RECT>(arg1, true) || !valid_param::<AdjustWindowRectParams>(arg2, false) {
                return 0;
            }
            let p = std::ptr::read_unaligned(arg2 as *const AdjustWindowRectParams);
            window::AdjustWindowRectExForDpi(
                arg1 as *mut RECT,
                p.style,
                p.menu,
                p.ex_style,
                p.dpi,
            ) as usize
        }
        NTUSER_CALL_TWO_PARAM_GET_VIRTUAL_SCREEN_RECT => store_rect(arg1, u32_misc::virtual_screen()),
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallHwnd(hwnd: HWND, code: u32) -> usize {
    match code {
        NTUSER_CALL_HWND_GET_DPI_FOR_WINDOW => window::GetDpiForWindow(hwnd) as usize,
        NTUSER_CALL_HWND_GET_LAST_ACTIVE_POPUP => u32_misc::GetLastActivePopup(hwnd) as usize,
        NTUSER_CALL_HWND_GET_PARENT => window::GetParent(hwnd) as usize,
        NTUSER_CALL_HWND_GET_WINDOW_DPI_AWARENESS_CONTEXT => {
            u32_misc::GetWindowDpiAwarenessContext(hwnd) as usize
        }
        NTUSER_CALL_HWND_GET_WINDOW_INPUT_CONTEXT => crate::misc::imm32::window_input_context(hwnd),
        NTUSER_CALL_HWND_GET_WINDOW_SYS_SUB_MENU => u32_misc::existing_system_menu(hwnd),
        NTUSER_CALL_HWND_GET_WINDOW_TEXT_LENGTH => {
            // A server text lookup must not dispatch WM_GETTEXTLENGTH.
            if hwnd as usize == window::DESKTOP_HWND {
                return 0;
            }
            let Some(w) = window::get(hwnd as usize) else {
                crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            };
            let length = w.data().text.len();
            length
        }
        NTUSER_CALL_HWND_IS_WINDOW => window::IsWindow(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_ENABLED => window::IsWindowEnabled(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_UNICODE => window::IsWindowUnicode(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_VISIBLE => window::IsWindowVisible(hwnd) as usize,
        NTUSER_CALL_HWND_SET_FOREGROUND_WINDOW_INTERNAL => {
            input::SetForegroundWindow(hwnd) as usize
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallHwndParam(hwnd: HWND, param: usize, code: u32) -> usize {
    if param as i32 == -24 { // GCLP_WNDPROC
        let ansi = matches!(code, NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A | NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_A);
        let wide = matches!(code, NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W | NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_W);
        if ansi || wide {
            if let Some(proc) = classes::class_proc_for_window(hwnd, ansi) {
                return if matches!(code, NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A | NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W) {
                    proc as u32 as usize
                } else {
                    proc
                };
            }
        }
    }
    match code {
        NTUSER_CALL_HWND_PARAM_CLIENT_TO_SCREEN | NTUSER_CALL_HWND_PARAM_SCREEN_TO_CLIENT => {
            if !valid_param::<POINT>(param, true) {
                return 0;
            }
            if code == NTUSER_CALL_HWND_PARAM_CLIENT_TO_SCREEN {
                window::ClientToScreen(hwnd, param as *mut POINT) as usize
            } else {
                window::ScreenToClient(hwnd, param as *mut POINT) as usize
            }
        }
        NTUSER_CALL_HWND_PARAM_GET_CHILD_RECT => {
            if !valid_param::<RECT>(param, true) {
                return 0;
            }
            if hwnd as usize == window::DESKTOP_HWND {
                return store_rect(param, monitor::primary_rect());
            }
            let Some(w) = window::get(hwnd as usize) else {
                crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            };
            // WinData retains logical parent-client placement, including
            // children of RTL parents. Never hold it over a DPI lookup.
            let rect = w.data().rect;
            let Some(mapped) = window::map_window_rect_dpi(hwnd, rect, None) else {
                return 0;
            };
            (param as *mut RECT).write_unaligned(mapped);
            1
        }
        NTUSER_CALL_HWND_PARAM_GET_SCROLL_INFO => {
            if !valid_param::<GetScrollInfoParams>(param, false) {
                return 0;
            }
            let p = (param as *const GetScrollInfoParams).read_unaligned();
            crate::user32::controls::nt_get_scroll_info(hwnd, p.bar, p.info) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A => window::GetClassLongA(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W => window::GetClassLongW(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_A => window::GetClassLongPtrA(hwnd, param as i32),
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_W => window::GetClassLongPtrW(hwnd, param as i32),
        NTUSER_CALL_HWND_PARAM_GET_CLASS_WORD => window::GetClassWord(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_WORD => window::GetWindowWord(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_INFO => {
            window::GetWindowInfo(hwnd, param as *mut WINDOWINFO) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A | NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_W => {
            let offset = param as i32;
            let value = if offset != window::GWLP_WNDPROC {
                window::get_long(hwnd as usize, offset, 4)
            } else if code == NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A {
                window::GetWindowLongPtrA(hwnd, offset)
            } else {
                window::GetWindowLongPtrW(hwnd, offset)
            };
            value as u32 as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_A => {
            window::GetWindowLongPtrA(hwnd, param as i32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_W => {
            window::GetWindowLongPtrW(hwnd, param as i32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT
        | NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT
        | NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT => {
            if !valid_param::<GetWindowRectsParams>(param, false) {
                return 0;
            }
            let p = (param as *const GetWindowRectsParams).read_unaligned();
            if !valid_param::<RECT>(p.rect as usize, true) {
                return 0;
            }
            if code == NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT {
                // The guest has no Wine presentation override. An unset
                // present_rect is empty, distinct from the client bounds.
                if window::get(hwnd as usize).is_some() {
                    p.rect.write_unaligned(RECT::default());
                }
                return 0;
            }
            let mut rect = RECT::default();
            let ok = if hwnd as usize == window::DESKTOP_HWND {
                rect = monitor::primary_rect();
                TRUE
            } else if code == NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT {
                window::GetWindowRect(hwnd, &mut rect)
            } else {
                window::GetClientRect(hwnd, &mut rect)
            };
            if ok == FALSE {
                return 0;
            }
            let Some(mapped) = window::map_window_rect_dpi(hwnd, rect, Some(p.dpi)) else {
                return 0;
            };
            p.rect.write_unaligned(mapped);
            1
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_RELATIVE => {
            window::GetWindow(hwnd, param as u32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_THREAD => {
            if param != 0 && !valid_param::<u32>(param, true) {
                return 0;
            }
            window::GetWindowThreadProcessId(hwnd, param as *mut u32) as usize
        }
        NTUSER_CALL_HWND_PARAM_IS_CHILD => window::IsChild(hwnd, param as HWND) as usize,
        NTUSER_CALL_HWND_PARAM_MAP_WINDOW_POINTS => {
            if !valid_param::<MapWindowPointsParams>(param, false) {
                return 0;
            }
            let p = (param as *const MapWindowPointsParams).read_unaligned();
            if p.count != 0 && !crate::user32::guest::valid(
                p.points as usize, p.count as usize * std::mem::size_of::<POINT>(), false,
            ) {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            window::map_points_dpi(hwnd, p.to, p.points, p.count, Some(p.dpi)).unwrap_or(0) as usize
        }
        NTUSER_CALL_HWND_PARAM_MIRROR_RGN => {
            gdi32::MirrorRgn(hwnd as usize, param as u32 as usize) as usize
        }
        NTUSER_CALL_HWND_PARAM_MONITOR_FROM_WINDOW => {
            monitor::MonitorFromWindow(hwnd, param as u32)
        }
        NTUSER_CALL_HWND_PARAM_GET_WIN_MONITOR_DPI => {
            if hwnd as usize != window::DESKTOP_HWND && !window::exists(hwnd as usize) {
                crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            }
            if param == 0 {
                monitor::dpi_for_window(hwnd as usize) as usize
            } else {
                (monitor::scale_for_window(hwnd as usize) * 96.).round() as usize
            }
        }
        _ => 0,
    }
}

// ===========================================================================
// NtGdi* — DC, Bitmaps, Brushes, Pens, Fonts, Blitting & Drawing
// ===========================================================================

// These syscalls share the GDI32 implementation and have identical Win64
// signatures. Keep the same object table, including saved levels and clips.
// @exports NtGdiGetBoundsRect NtGdiSetBoundsRect
// @exports NtGdiSaveDC NtGdiRestoreDC NtGdiGetBitmapBits NtGdiOffsetClipRgn NtGdiPtVisible
// @exports NtGdiExtCreateRegion NtGdiGetMiterLimit NtGdiGetTransform NtGdiSetMetaRgn NtGdiSetVirtualResolution
// @exports NtGdiGetFontData NtGdiGetFontUnicodeRanges NtGdiGetRasterizerCaps
// @exports NtGdiGetRealizationInfo NtGdiGetFontFileInfo NtGdiFontIsLinked
// @exports NtGdiGetTextCharsetInfo NtGdiSetTextJustification NtGdiGetKerningPairs NtGdiGetCharWidthInfo
pub use crate::misc::gdi32::{
    ExtCreateRegion as NtGdiExtCreateRegion, GetBitmapBits as NtGdiGetBitmapBits,
    GetBoundsRect as NtGdiGetBoundsRect, SetBoundsRect as NtGdiSetBoundsRect,
    GetCharWidthInfo as NtGdiGetCharWidthInfo, GetKerningPairsW as NtGdiGetKerningPairs,
    GetFontRealizationInfo as NtGdiGetRealizationInfo, GetFontFileInfo as NtGdiGetFontFileInfo,
    FontIsLinked as NtGdiFontIsLinked,
    GetFontData as NtGdiGetFontData, GetFontUnicodeRanges as NtGdiGetFontUnicodeRanges,
    GetMiterLimit as NtGdiGetMiterLimit, GetRasterizerCaps as NtGdiGetRasterizerCaps,
    GetTextCharsetInfo as NtGdiGetTextCharsetInfo, GetTransform as NtGdiGetTransform,
    OffsetClipRgn as NtGdiOffsetClipRgn, SetMetaRgn as NtGdiSetMetaRgn,
    SetTextJustification as NtGdiSetTextJustification, SetVirtualResolution as NtGdiSetVirtualResolution,
    PtVisible as NtGdiPtVisible, RestoreDC as NtGdiRestoreDC, SaveDC as NtGdiSaveDC,
};

// @exports NtGdiGetColorAdjustment NtGdiSetColorAdjustment
pub use crate::misc::gdi32::{
    GetColorAdjustment as NtGdiGetColorAdjustment, SetColorAdjustment as NtGdiSetColorAdjustment,
};

// @exports NtGdiCreateHalftonePalette NtGdiGetNearestColor NtGdiGetNearestPaletteIndex
// @exports NtGdiGetSystemPaletteUse NtGdiSetSystemPaletteUse NtGdiResizePalette
// @exports NtGdiUnrealizeObject NtUserRealizePalette
pub use crate::misc::gdi32::{
    CreateHalftonePalette as NtGdiCreateHalftonePalette, GetNearestColor as NtGdiGetNearestColor,
    GetNearestPaletteIndex as NtGdiGetNearestPaletteIndex, GetSystemPaletteUse as NtGdiGetSystemPaletteUse,
    RealizePalette as NtUserRealizePalette, ResizePalette as NtGdiResizePalette,
    SetSystemPaletteUse as NtGdiSetSystemPaletteUse, UnrealizeObject as NtGdiUnrealizeObject,
};

pub unsafe extern "win64" fn NtUserSelectPalette(hdc: usize, palette: usize, background: u16) -> usize {
    gdi32::SelectPalette(hdc, palette, background as BOOL)
}

pub unsafe extern "win64" fn NtGdiCreatePaletteInternal(palette: *const u8, count: u32) -> usize {
    gdi32::create_palette_internal(palette, count)
}

pub unsafe extern "win64" fn NtGdiDoPalette(
    handle: usize, start: u16, count: u16, entries: *mut u8, func: u32, _inbound: BOOL,
) -> i32 {
    // include/ntgdi.h specifies WORD ranges. The selector determines both
    // direction and handle type, including HDC for DIB color tables.
    let (start, count) = (start as u32, count as u32);
    match func {
        0 => gdi32::AnimatePalette(handle, start, count, entries),
        1 => gdi32::SetPaletteEntries(handle, start, count, entries) as i32,
        2 => gdi32::GetPaletteEntries(handle, start, count, entries) as i32,
        // All supported displays are true-color. Only the GDI32 wrapper
        // synthesizes reserved entries when the physical palette is absent.
        3 => 0,
        4 => gdi32::GetDIBColorTable(handle, start, count, entries) as i32,
        5 => gdi32::SetDIBColorTable(handle, start, count, entries) as i32,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtGdiMakeFontDir(
    embed: u32, buffer: *mut u8, size: u32, path: LPCWSTR, len: u32,
) -> u32 {
    // len includes the terminating WCHAR and, unlike NtGdiAddFontResourceW,
    // is measured in bytes.
    gdi32::make_font_dir(embed, buffer, size, path, len)
}

pub unsafe extern "win64" fn NtGdiGetFontFileData(
    instance: u32, index: u32, offset: *const u64, out: *mut u8, size: usize,
) -> BOOL {
    // The user API takes the offset by value, the syscall takes its address.
    if !gdi32::guest_buffer(offset, 1, false)
        || crate::heap::size(offset.cast_mut().cast()).is_some_and(|n| n < 8)
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    gdi32::GetFontFileData(instance, index, offset.read_unaligned(), out, size)
}

pub unsafe extern "win64" fn NtGdiGetGlyphOutline(
    hdc: usize, code: u32, format: u32, metrics: *mut u8, size: u32, buffer: *mut u8,
    matrix: *const i32, ignore_rotation: BOOL,
) -> u32 {
    // As in win32u/font.c, pass the low WORD of both Unicode and glyph IDs.
    gdi32::glyph_outline_w(hdc, code & 0xffff, format, metrics, size, buffer, matrix, ignore_rotation != FALSE)
}

pub unsafe extern "win64" fn NtGdiEnumFonts(
    hdc: usize, _kind: u32, _compat: u32, name_len: u32, name: *const u16, charset: u32,
    size: *mut u32, records: *mut u8,
) -> BOOL {
    // The syscall returns whole records with a required byte count. USER32
    // and GDI32 callbacks are dispatched by clients after enumeration.
    gdi32::enum_font_records(hdc, name_len, name, charset, size, records)
}

pub unsafe extern "win64" fn NtGdiGetOutlineTextMetricsInternalW(
    hdc: usize, size: u32, out: *mut u8, _opts: u32,
) -> u32 {
    // As in win32u/font.c, the reserved options do not affect measurement.
    gdi32::GetOutlineTextMetricsW(hdc, size, out)
}

pub unsafe extern "win64" fn NtGdiSetLayout(hdc: usize, _wox: i32, layout: u32) -> u32 {
    // Wine 12.0-rc2 dlls/{gdi32,win32u}/dc.c passes -1 for the unused
    // second slot. The DC computes its mirroring width from its surface.
    gdi32::SetLayout(hdc, layout)
}

pub unsafe extern "win64" fn NtGdiSetMiterLimit(hdc: usize, bits: u32, old: *mut f32) -> BOOL {
    // The NT entry takes DWORD bits in RDX. SetMiterLimit's float would
    // instead be in XMM1 and its public validation does not apply here.
    gdi32::set_miter_limit_bits(hdc, bits, old)
}

pub unsafe extern "win64" fn NtGdiGetCharABCWidthsW(
    hdc: usize, first: u32, last: u32, chars: *const u16, flags: u32, out: *mut u8,
) -> BOOL {
    gdi32::char_abc_widths(hdc, first, last, chars, flags, out)
}

pub unsafe extern "win64" fn NtGdiGetDCObject(hdc: usize, kind: u32) -> usize {
    // NTGDI_OBJ_* are shifted handle types, not the OBJ_* values accepted
    // by GetCurrentObject. Both kinds of pen query the same selected pen.
    let object = match kind {
        0x050000 => 7,            // SURF -> BITMAP
        0x080000 => 5,            // PAL
        0x0a0000 => 6,            // FONT
        0x100000 => 2,            // BRUSH
        0x300000 | 0x500000 => 1, // PEN / EXTPEN
        _ => return 0,
    };
    gdi32::GetCurrentObject(hdc, object)
}

pub unsafe extern "win64" fn NtGdiGetBitmapDimension(bitmap: usize, out: *mut GdiSize) -> BOOL {
    if !gdi32::guest_buffer(out, 1, true) {
        return FALSE;
    }
    gdi32::GetBitmapDimensionEx(bitmap, out)
}

pub unsafe extern "win64" fn NtGdiSetBitmapDimension(
    bitmap: usize,
    x: i32,
    y: i32,
    prev: *mut GdiSize,
) -> BOOL {
    if !prev.is_null() && !gdi32::guest_buffer(prev, 1, true) {
        return FALSE;
    }
    gdi32::SetBitmapDimensionEx(bitmap, x, y, prev)
}

pub unsafe extern "win64" fn NtGdiSetBrushOrg(
    hdc: usize,
    x: i32,
    y: i32,
    prev: *mut GdiPoint,
) -> BOOL {
    if !prev.is_null() && !gdi32::guest_buffer(prev, 1, true) {
        return FALSE;
    }
    gdi32::SetBrushOrgEx(hdc, x, y, prev)
}

pub unsafe extern "win64" fn NtGdiRectVisible(hdc: usize, rect: *const GdiRect) -> BOOL {
    if !gdi32::guest_buffer(rect, 1, false) {
        return FALSE;
    }
    gdi32::RectVisible(hdc, rect)
}

pub unsafe extern "win64" fn NtGdiCreateCompatibleDC(hdc: usize) -> usize {
    gdi32::CreateCompatibleDC(hdc)
}

// win32kfull 26100.863, RVAs 0x119f10 and 0x11a020. Only typed
// compatible DCs expose transfer preparation in our guest handle table.
pub unsafe extern "win64" fn NtGdiMakeObjectXferable(handle: usize, target: u32) -> BOOL {
    gdi32::set_dc_transfer(handle, Some(target))
}

pub unsafe extern "win64" fn NtGdiMakeObjectUnXferable(handle: usize) -> BOOL {
    gdi32::set_dc_transfer(handle, None)
}

pub unsafe extern "win64" fn NtGdiCreateClientObj(kind: u32) -> usize {
    gdi32::create_client_object(kind)
}

// win32kbase 26100.863, RVA 0x56020. The same process cookie encodes
// the shared region attributes returned by NtGdiGetEntry.
pub unsafe extern "win64" fn NtGdiInit2() -> u64 {
    if NtGdiInit() == FALSE {
        return 0;
    }
    gdi32::init_cookie()
}

// win32kbase 26100.863, RVAs 0x58dc0 and 0x59a8c: accept the low slot
// or generation-qualified index, then copy exactly one unaligned _ENTRY.
pub unsafe extern "win64" fn NtGdiGetEntry(index: u32, out: *mut u8) -> NTSTATUS {
    const UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as NTSTATUS;
    let dest = out.cast::<gdi32::ClientEntry>();
    if !gdi32::guest_buffer(dest, 1, true) {
        return UNSUCCESSFUL;
    }
    let Some(entry) = gdi32::client_entry(index) else {
        return UNSUCCESSFUL;
    };
    dest.write_unaligned(entry);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDeleteClientObj(obj: usize) -> BOOL {
    gdi32::delete_client_object(obj)
}

pub unsafe extern "win64" fn NtGdiDeleteObjectApp(obj: usize) -> BOOL {
    if obj == 0 {
        return FALSE;
    }
    let ty = gdi32::GetObjectType(obj);
    if ty == OBJ_DC || ty == OBJ_MEMDC {
        gdi32::DeleteDC(obj)
    } else {
        gdi32::DeleteObject(obj)
    }
}

pub unsafe extern "win64" fn NtGdiCreateCompatibleBitmap(
    hdc: usize,
    width: i32,
    height: i32,
) -> usize {
    // The zero-size stock-object fallback belongs to GDI32 only.
    if width == 0 || height == 0 {
        return 0;
    }
    gdi32::CreateCompatibleBitmap(hdc, width, height)
}

pub unsafe extern "win64" fn NtGdiCreateBitmap(
    width: i32,
    height: i32,
    planes: u32,
    bpp: u32,
    bits: *const u8,
) -> usize {
    // The zero-size stock-object fallback belongs to GDI32 only.
    if width == 0 || height == 0 {
        return 0;
    }
    gdi32::CreateBitmap(width, height, planes, bpp, bits)
}

pub unsafe extern "win64" fn NtGdiCreateDIBSection(
    hdc: usize,
    section: HANDLE,
    offset: u32,
    bmi: *const u8,
    usage: u32,
    header_size: u32,
    flags: u32,
    color_space: usize,
    bits: *mut *mut c_void,
) -> usize {
    if !bits.is_null() {
        if !gdi32::guest_buffer(bits, 1, true) { return 0; }
        bits.write_unaligned(std::ptr::null_mut());
    }
    // GDI32 retains a real mapped view for a supplied section.
    if flags != 0 {
        log::warn!("NtGdiCreateDIBSection: unsupported flags {flags:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if header_size != 0 && !gdi32::dib_transfer_range(bmi, usage, header_size, 0, None) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let hbmp = gdi32::CreateDIBSection(hdc, bmi, usage, bits, section, offset);
    if hbmp != 0 && color_space != 0 {
        gdi32::set_bitmap_color_space(hbmp, color_space);
    }
    hbmp
}

// Wine 12.0-rc2 include/ntgdi.h and dlls/win32u/painting.c.
pub unsafe extern "win64" fn NtGdiFillRgn(hdc: usize, rgn: usize, brush: usize) -> BOOL {
    gdi32::FillRgn(hdc, rgn, brush)
}

pub unsafe extern "win64" fn NtGdiInvertRgn(hdc: usize, rgn: usize) -> BOOL {
    gdi32::InvertRgn(hdc, rgn)
}

pub unsafe extern "win64" fn NtGdiMoveTo(hdc: usize, x: i32, y: i32, old: *mut GdiPoint) -> BOOL {
    gdi32::MoveToEx(hdc, x, y, old)
}

pub unsafe extern "win64" fn NtGdiLineTo(hdc: usize, x: i32, y: i32) -> BOOL {
    gdi32::LineTo(hdc, x, y)
}

pub unsafe extern "win64" fn NtGdiPolyPolyDraw(
    hdc: usize, points: *const GdiPoint, counts: *const u32, count: u32, function: u32,
) -> u32 {
    if count == 0 || counts.is_null()
        || crate::kernel32::memory::inaccessible(counts as usize, count as usize * 4, false).is_some() {
        return 0;
    }
    match function {
        1 => gdi32::PolyPolygon(hdc, points, counts.cast(), count as i32) as u32,
        2 => gdi32::PolyPolyline(hdc, points, counts, count) as u32,
        3 if count == 1 => gdi32::PolyBezier(hdc, points, counts.read_unaligned()) as u32,
        4 if count == 1 => gdi32::PolyBezierTo(hdc, points, counts.read_unaligned()) as u32,
        5 if count == 1 => gdi32::PolylineTo(hdc, points, counts.read_unaligned()) as u32,
        // For NtGdiPolyPolygonRgn the nominal HDC carries the fill mode.
        6 => gdi32::CreatePolyPolygonRgn(points, counts.cast(), count as i32, hdc as i32) as u32,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtGdiGetCharWidthW(
    hdc: usize, first: u32, last: u32, chars: *const u16, flags: u32, out: *mut i32,
) -> BOOL {
    if flags & 8 != 0 { return gdi32::GetCharWidthI(hdc, first, last, chars, out); }
    if chars.is_null() {
        return if flags & 2 != 0 { gdi32::GetCharWidthW(hdc, first, last, out) }
            else { gdi32::GetCharWidthFloatW(hdc, first, last, out.cast()) };
    }
    gdi32::character_list_widths(hdc, chars, last, flags & 2 == 0, out)
}

pub unsafe extern "win64" fn NtGdiGradientFill(
    hdc: usize, vertices: *const u8, vertex_count: u32,
    mesh: *const u32, primitive_count: u32, mode: u32,
) -> BOOL {
    crate::misc::gdi32::GdiGradientFill(hdc, vertices, vertex_count, mesh, primitive_count, mode)
}

// Darwin packs adjacent 32-bit stack arguments. The Win64 dispatcher
// supplies a separate eight-byte slot for each width, height and operation.
mod blit {
    use super::*;

    pub unsafe extern "win64" fn NtGdiBitBlt(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        width: i32,
        height: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        rop: u32,
        _bk_color: u32,
        _fl: u32,
    ) -> BOOL {
        gdi32::BitBlt(hdc_dst, x_dst, y_dst, width, height, hdc_src, x_src, y_src, rop)
    }

    pub unsafe extern "win64" fn NtGdiTransparentBlt(
        dst: usize, x: i32, y: i32, cx: i32, cy: i32, src: usize,
        x1: i32, y1: i32, w1: i32, h1: i32, key: u32,
    ) -> BOOL {
        crate::misc::gdi32::GdiTransparentBlt(dst, x, y, cx, cy, src, x1, y1, w1, h1, key)
    }

    pub unsafe extern "win64" fn NtGdiStretchBlt(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        w_dst: i32,
        h_dst: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        rop: u32,
        _bk_color: u32,
    ) -> BOOL {
        gdi32::StretchBlt(
            hdc_dst, x_dst, y_dst, w_dst, h_dst, hdc_src, x_src, y_src, w_src, h_src, rop,
        )
    }

    pub unsafe extern "win64" fn NtGdiAlphaBlend(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        w_dst: i32,
        h_dst: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        blend_fn: u32,
        _xform: HANDLE,
    ) -> BOOL {
        gdi32::GdiAlphaBlend(
            hdc_dst, x_dst, y_dst, w_dst, h_dst, hdc_src, x_src, y_src, w_src, h_src, blend_fn,
        )
    }
}
pub use blit::{NtGdiBitBlt, NtGdiTransparentBlt};
crate::win64_bridge!(fn NtGdiBitBlt(usize, i32, i32, i32, i32, usize, i32, i32, u32, u32, u32) -> BOOL);
crate::win64_bridge!(fn NtGdiTransparentBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);
pub use blit::{NtGdiStretchBlt, NtGdiAlphaBlend};
crate::win64_bridge!(fn NtGdiStretchBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32, u32) -> BOOL);
crate::win64_bridge!(fn NtGdiAlphaBlend(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32, HANDLE) -> BOOL);

pub unsafe extern "win64" fn NtGdiPatBlt(
    hdc: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    rop: u32,
) -> BOOL {
    gdi32::PatBlt(hdc, left, top, width, height, rop)
}

pub unsafe extern "win64" fn NtGdiRectangle(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> BOOL {
    gdi32::Rectangle(hdc, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiGetDeviceCaps(hdc: usize, cap: i32) -> i32 {
    gdi32::GetDeviceCaps(hdc, cap)
}

pub unsafe extern "win64" fn NtGdiSelectBitmap(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectBrush(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectFont(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectPen(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiExtTextOutW(
    hdc: usize,
    x: i32,
    y: i32,
    flags: u32,
    rect: *const RECT,
    str_w: LPCWSTR,
    count: u32,
    dx: *const i32,
    _cp: u32,
) -> BOOL {
    gdi32::ExtTextOutW(hdc, x, y, flags, rect.cast(), str_w, count, dx)
}

pub unsafe extern "win64" fn NtGdiGetTextExtentExW(
    hdc: usize,
    str_w: LPCWSTR,
    count: i32,
    max_ext: i32,
    nfit: *mut i32,
    dxs: *mut i32,
    size: *mut GdiSize,
    flags: u32,
) -> BOOL {
    if flags != 0 {
        gdi32::GetTextExtentExPointI(hdc, str_w, count, max_ext, nfit, dxs, size)
    } else {
        gdi32::GetTextExtentExPointW(hdc, str_w, count, max_ext, nfit, dxs, size)
    }
}

pub unsafe extern "win64" fn NtGdiGetGlyphIndicesW(
    hdc: usize, text: LPCWSTR, count: i32, glyphs: *mut u16, flags: u32,
) -> u32 {
    gdi32::GetGlyphIndicesW(hdc, text, count, glyphs, flags)
}

pub unsafe extern "win64" fn NtGdiGetTextFaceW(
    hdc: usize, count: i32, name: *mut u16, _alias: BOOL,
) -> i32 {
    gdi32::GetTextFaceW(hdc, count, name)
}

pub unsafe extern "win64" fn NtGdiGetTextMetricsW(
    hdc: usize,
    metrics: *mut TEXTMETRICW,
    _flags: u32,
) -> BOOL {
    gdi32::GetTextMetricsW(hdc, metrics)
}

pub unsafe extern "win64" fn NtGdiCreateSolidBrush(color: u32, _brush: usize) -> usize {
    gdi32::CreateSolidBrush(color)
}

pub unsafe extern "win64" fn NtGdiCreateHatchBrushInternal(
    style: i32,
    color: u32,
    _pen: BOOL,
) -> usize {
    gdi32::CreateHatchBrush(style, color)
}

pub unsafe extern "win64" fn NtGdiCreatePen(
    style: i32,
    width: i32,
    color: u32,
    _brush: usize,
) -> usize {
    gdi32::CreatePen(style, width, color)
}

pub unsafe extern "win64" fn NtGdiHfontCreate(
    logfont: *const u8,
    _unk2: u32,
    _unk3: u32,
    _unk4: u32,
    _data: *mut c_void,
) -> usize {
    gdi32::CreateFontIndirectW(logfont)
}

pub unsafe extern "win64" fn NtGdiGetStockObject(index: i32) -> usize {
    gdi32::GetStockObject(index)
}

pub unsafe extern "win64" fn NtGdiSetPixel(hdc: usize, x: i32, y: i32, color: u32) -> u32 {
    gdi32::SetPixel(hdc, x, y, color)
}

pub unsafe extern "win64" fn NtGdiGetPixel(hdc: usize, x: i32, y: i32) -> u32 {
    gdi32::GetPixel(hdc, x, y)
}

pub unsafe extern "win64" fn NtGdiGetDIBitsInternal(
    hdc: usize,
    hbm: usize,
    startscan: u32,
    lines: u32,
    bits: *mut u8,
    bmi: *mut u8,
    usage: u32,
    max_bits: u32,
    max_info: u32,
) -> i32 {
    gdi32::get_dibits_internal(hdc, hbm, startscan, lines, bits, bmi, usage, max_bits, max_info)
}

pub unsafe extern "win64" fn NtGdiSetBitmapBits(hbm: usize, count: i32, bits: *const u8) -> i32 {
    if count < 0 {
        return 0;
    }
    gdi32::SetBitmapBits(hbm, count as u32, bits)
}

pub unsafe extern "win64" fn NtGdiExtGetObjectW(handle: usize, count: i32, buf: *mut u8) -> i32 {
    gdi32::GetObjectW(handle, count, buf)
}

pub unsafe extern "win64" fn NtGdiAddFontResourceW(
    name: LPCWSTR, len: u32, files: u32, flags: u32, tid: u32, reserved: *const u8,
) -> i32 {
    gdi32::font_resource_w(name, len, files, flags, tid, reserved, true)
}

pub unsafe extern "win64" fn NtGdiRemoveFontResourceW(
    name: LPCWSTR, len: u32, files: u32, flags: u32, tid: u32, reserved: *const u8,
) -> BOOL {
    gdi32::font_resource_w(name, len, files, flags, tid, reserved, false)
}

pub unsafe extern "win64" fn NtGdiAddFontMemResourceEx(
    ptr: *const u8,
    size: u32,
    dv: *const u8,
    _dv_size: u32,
    count: *mut u32,
) -> usize {
    gdi32::AddFontMemResourceEx(ptr, size, dv, count)
}

pub unsafe extern "win64" fn NtGdiRemoveFontMemResourceEx(handle: usize) -> BOOL {
    gdi32::RemoveFontMemResourceEx(handle)
}

// ===========================================================================
// NtGdi* — Regions & Clipping
// ===========================================================================

pub unsafe extern "win64" fn NtGdiCreateRectRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> usize {
    gdi32::CreateRectRgn(left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCreateEllipticRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> usize {
    gdi32::CreateEllipticRgn(left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCreateRoundRectRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    width: i32,
    height: i32,
) -> usize {
    gdi32::CreateRoundRectRgn(left, top, right, bottom, width, height)
}

pub unsafe extern "win64" fn NtGdiSetRectRgn(
    hrgn: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> BOOL {
    gdi32::SetRectRgn(hrgn, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCombineRgn(
    dest: usize,
    src1: usize,
    src2: usize,
    mode: i32,
) -> i32 {
    gdi32::CombineRgn(dest, src1, src2, mode)
}

pub unsafe extern "win64" fn NtGdiEqualRgn(hrgn1: usize, hrgn2: usize) -> BOOL {
    gdi32::EqualRgn(hrgn1, hrgn2)
}

pub unsafe extern "win64" fn NtGdiOffsetRgn(hrgn: usize, dx: i32, dy: i32) -> i32 {
    gdi32::OffsetRgn(hrgn, dx, dy)
}

pub unsafe extern "win64" fn NtGdiPtInRegion(hrgn: usize, x: i32, y: i32) -> BOOL {
    gdi32::PtInRegion(hrgn, x, y)
}

pub unsafe extern "win64" fn NtGdiRectInRegion(hrgn: usize, rect: *const GdiRect) -> BOOL {
    gdi32::RectInRegion(hrgn, rect)
}

pub unsafe extern "win64" fn NtGdiGetRgnBox(hrgn: usize, rect: *mut GdiRect) -> i32 {
    gdi32::GetRgnBox(hrgn, rect)
}

pub unsafe extern "win64" fn NtGdiGetRegionData(
    hrgn: usize,
    count: u32,
    data: *mut u8,
) -> u32 {
    gdi32::GetRegionData(hrgn, count, data)
}

pub unsafe extern "win64" fn NtGdiExtSelectClipRgn(hdc: usize, hrgn: usize, mode: i32) -> i32 {
    gdi32::ExtSelectClipRgn(hdc, hrgn, mode)
}

pub unsafe extern "win64" fn NtGdiGetRandomRgn(hdc: usize, hrgn: usize, code: i32) -> i32 {
    gdi32::GetRandomRgn(hdc, hrgn, code)
}

pub unsafe extern "win64" fn NtGdiGetAppClipBox(hdc: usize, rect: *mut GdiRect) -> i32 {
    gdi32::GetClipBox(hdc, rect)
}

pub unsafe extern "win64" fn NtGdiIntersectClipRect(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> i32 {
    gdi32::IntersectClipRect(hdc, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiExcludeClipRect(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> i32 {
    gdi32::ExcludeClipRect(hdc, left, top, right, bottom)
}

// ===========================================================================
// NtGdi* — Transforms, Mapping Modes, DC Properties, Gamma & Pixel Format
// ===========================================================================

pub unsafe extern "win64" fn NtGdiModifyWorldTransform(
    hdc: usize,
    xform: *const XFORM,
    mode: u32,
) -> BOOL {
    gdi32::ModifyWorldTransform(hdc, xform, mode)
}

pub unsafe extern "win64" fn NtGdiCombineTransform(
    out: *mut XFORM,
    x1: *const XFORM,
    x2: *const XFORM,
) -> BOOL {
    gdi32::CombineTransform(out, x1, x2)
}

pub unsafe extern "win64" fn NtGdiTransformPoints(
    hdc: usize,
    points_in: *const GdiPoint,
    points_out: *mut GdiPoint,
    count: i32,
    mode: u32,
) -> BOOL {
    // Wine 12.0-rc2 dlls/win32u/mapping.c. DC coordinates in this
    // runtime are already in device pixels for the raw variant.
    let inverse = match mode {
        NTGDI_LP_TO_DP | NTGDI_LP_TO_DP_RAW => false,
        NTGDI_DP_TO_LP => true,
        _ => return FALSE,
    };
    gdi32::transform_points(hdc, points_in, points_out, count, inverse)
}

pub unsafe extern "win64" fn NtGdiGetAndSetDCDword(
    hdc: usize,
    method: u32,
    value: u32,
    result: *mut u32,
) -> BOOL {
    if !matches!(gdi32::GetObjectType(hdc), OBJ_DC | OBJ_MEMDC)
        || (!result.is_null() && !gdi32::guest_buffer(result, 1, true))
    {
        return FALSE;
    }
    let prev = match method {
        NTGDI_SET_MAP_MODE => gdi32::SetMapMode(hdc, value as i32) as u32,
        NTGDI_SET_BK_COLOR => gdi32::SetBkColor(hdc, value),
        NTGDI_SET_BK_MODE => gdi32::SetBkMode(hdc, value as i32) as u32,
        NTGDI_SET_TEXT_COLOR => gdi32::SetTextColor(hdc, value),
        NTGDI_SET_DC_BRUSH_COLOR => gdi32::SetDCBrushColor(hdc, value),
        NTGDI_SET_DC_PEN_COLOR => gdi32::SetDCPenColor(hdc, value),
        NTGDI_SET_GRAPHICS_MODE => gdi32::SetGraphicsMode(hdc, value as i32) as u32,
        NTGDI_SET_ROP2 => gdi32::SetROP2(hdc, value as i32) as u32,
        NTGDI_SET_TEXT_ALIGN => gdi32::SetTextAlign(hdc, value),
        _ => return FALSE,
    };
    // In Wine the setter runs even when prev_value is NULL, then returns
    // FALSE. Zero is valid for colors and alignment, but never for a mode.
    if result.is_null()
        || (prev == 0 && matches!(method,
            NTGDI_SET_MAP_MODE | NTGDI_SET_BK_MODE | NTGDI_SET_GRAPHICS_MODE | NTGDI_SET_ROP2))
    {
        return FALSE;
    }
    result.write_unaligned(prev);
    TRUE
}

pub unsafe extern "win64" fn NtGdiGetDCDword(hdc: usize, method: u32, result: *mut u32) -> BOOL {
    let kind = gdi32::GetObjectType(hdc);
    if !matches!(kind, OBJ_DC | OBJ_MEMDC) || !gdi32::guest_buffer(result, 1, true) {
        return FALSE;
    }
    let val = match method {
        NTGDI_GET_ARC_DIRECTION => gdi32::GetArcDirection(hdc) as u32,
        NTGDI_GET_BK_COLOR => gdi32::GetBkColor(hdc),
        NTGDI_GET_BK_MODE => gdi32::GetBkMode(hdc) as u32,
        NTGDI_GET_DC_BRUSH_COLOR => gdi32::GetDCBrushColor(hdc),
        NTGDI_GET_DC_PEN_COLOR => gdi32::GetDCPenColor(hdc),
        NTGDI_GET_GRAPHICS_MODE => gdi32::GetGraphicsMode(hdc) as u32,
        NTGDI_GET_LAYOUT => gdi32::GetLayout(hdc),
        NTGDI_GET_POLY_FILL_MODE => gdi32::GetPolyFillMode(hdc) as u32,
        NTGDI_GET_ROP2 => gdi32::GetROP2(hdc) as u32,
        NTGDI_GET_TEXT_COLOR => gdi32::GetTextColor(hdc),
        NTGDI_GET_IS_MEM_DC => (kind == OBJ_MEMDC) as u32,
        // Wine's NtGdiHasOpenGL tests whether the DC is a memory or
        // display DC, independent of a WGL pixel format or live context.
        NTGDI_HAS_OPENGL => (kind == OBJ_MEMDC || gdi32::GetDeviceCaps(hdc, 2) == 1) as u32,
        _ => return FALSE,
    };
    result.write_unaligned(val);
    TRUE
}

pub unsafe extern "win64" fn NtGdiGetDCPoint(
    hdc: usize,
    method: u32,
    result: *mut GdiPoint,
) -> BOOL {
    if !gdi32::guest_buffer(result, 1, true) {
        return FALSE;
    }
    match method {
        0 => gdi32::GetBrushOrgEx(hdc, result),
        1 => gdi32::GetCurrentPositionEx(hdc, result),
        2 => gdi32::GetDCOrgEx(hdc, result),
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn NtGdiScaleWindowExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    size: *mut GdiSize,
) -> BOOL {
    gdi32::ScaleWindowExtEx(hdc, xn, xd, yn, yd, size)
}

pub unsafe extern "win64" fn NtGdiScaleViewportExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    size: *mut GdiSize,
) -> BOOL {
    gdi32::ScaleViewportExtEx(hdc, xn, xd, yn, yd, size)
}

pub unsafe extern "win64" fn NtGdiComputeXformCoefficients(hdc: usize) -> BOOL {
    (gdi32::GetMapMode(hdc) != 0) as BOOL
}

pub unsafe extern "win64" fn NtGdiGetDeviceGammaRamp(hdc: usize, ptr: *mut u16) -> BOOL {
    gdi32::GetDeviceGammaRamp(hdc, ptr)
}

pub unsafe extern "win64" fn NtGdiSetDeviceGammaRamp(hdc: usize, ptr: *const u16) -> BOOL {
    gdi32::SetDeviceGammaRamp(hdc, ptr)
}

// @exports NtGdiFlush
pub use crate::misc::gdi32::GdiFlush as NtGdiFlush;

// Wine 12.0-rc2 dlls/win32u/{printdrv,driver,emfdrv}.c and include/ntgdi.h.
// The syscall layer and GDI32 must see the same EMF recorder, active job,
// page and cancellation state. Only the guest's virtual spooler is used.
// @exports NtGdiAbortDoc NtGdiEndDoc NtGdiEndPage NtGdiStartPage
// @exports NtGdiDrawStream NtGdiGetSpoolMessage NtGdiInitSpool NtGdiSetMagicColors NtGdiUpdateColors
pub use crate::misc::gdi32::{
    AbortDoc as NtGdiAbortDoc, EndDoc as NtGdiEndDoc, EndPage as NtGdiEndPage,
    GdiDrawStream as NtGdiDrawStream, GdiGetSpoolMessage as NtGdiGetSpoolMessage,
    GdiInitSpool as NtGdiInitSpool, SetMagicColors as NtGdiSetMagicColors, UpdateColors as NtGdiUpdateColors,
    StartPage as NtGdiStartPage,
};

pub unsafe extern "win64" fn NtGdiStartDoc(
    hdc: usize, doc: *const u8, _banding: *mut BOOL, _job: i32,
) -> i32 {
    // Wine passes DOCINFOW to the DC driver and leaves banding untouched.
    gdi32::StartDocW(hdc, doc)
}

pub unsafe extern "win64" fn NtGdiExtEscape(
    hdc: usize, driver: LPCWSTR, _driver_id: i32, escape: i32,
    input_size: i32, input: *const u8, output_size: i32, output: *mut u8,
) -> i32 {
    gdi32::NamedEscape(hdc, driver, escape, input_size, input, output_size, output)
}

pub unsafe extern "win64" fn NtGdiCreateMetafileDC(reference: usize) -> usize {
    gdi32::CreateEnhMetaFileW(reference, std::ptr::null(), std::ptr::null(), std::ptr::null())
}

pub unsafe extern "win64" fn NtGdiCancelDC(hdc: usize) -> BOOL {
    gdi32::CancelDC(hdc)
}

pub unsafe extern "win64" fn NtGdiSwapBuffers(hdc: usize) -> BOOL {
    gdi32::SwapBuffers(hdc)
}

pub unsafe extern "win64" fn NtGdiSetPixelFormat(hdc: usize, format: i32) -> BOOL {
    gdi32::SetPixelFormat(hdc, format, std::ptr::null())
}

pub unsafe extern "win64" fn NtGdiDescribePixelFormat(
    hdc: usize,
    _format: i32,
    _size: u32,
    pfd: *const u8,
) -> i32 {
    gdi32::ChoosePixelFormat(hdc, pfd)
}

pub unsafe extern "win64" fn NtGdiResetDC(
    hdc: usize, devmode: *const u8, banding: *mut BOOL, driver_info: *mut c_void, device: *mut c_void,
) -> BOOL {
    // Wine 12.0-rc2 dlls/gdi32/dc.c passes three null trailing slots.
    // The guest printer information context has no driver or band output.
    if !banding.is_null() || !driver_info.is_null() || !device.is_null() {
        log::warn!("NtGdiResetDC: printer banding and driver callbacks are unavailable");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    (gdi32::ResetDCW(hdc, devmode) != 0) as BOOL
}

pub unsafe extern "win64" fn NtGdiOpenDCW(
    device: *const UnicodeString,
    devmode: *const u8,
    output: *const UnicodeString,
    kind: u32,
    is_display: BOOL,
    spool: HANDLE,
    driver_info: *mut c_void,
    pdev: *mut c_void,
) -> usize {
    // Wine 12.0-rc2 dlls/gdi32/dc.c and dlls/win32u/dc.c. The display
    // path accepts an omitted device. Never turn a print driver request
    // into an unrelated memory DC or call a guest-supplied driver table.
    if is_display == FALSE || kind != 0 || !spool.is_null() || !driver_info.is_null() || !pdev.is_null() {
        log::warn!("NtGdiOpenDCW: unsupported driver request (kind {kind}, display {is_display})");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let (Ok(dev_w), Ok(port_w)) = (read_unicode_string(device), read_unicode_string(output)) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let driver = crate::strings::to_wide_z("DISPLAY");
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let port = port_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    gdi32::CreateDCW(driver.as_ptr(), ptr, port, devmode)
}

// win32kfull 26100.863 RVAs 24dce0/24dd1c: no arguments. The event is
// filtered by the session subscriptions, not by the caller's DPI value.
pub unsafe extern "win64" fn NtUserTraceLoggingSendMixedModeTelemetry() -> BOOL {
    crate::advapi32::trace_mixed_dpi();
    TRUE
}

// win32kfull 26100.863 RVA 2a6630 copies bit 0 to W32PROCESS+328 bit 8.
// This is guest UI context state only. It grants no token or handle rights.
static UI_EXEMPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub unsafe extern "win64" fn NtUserSetProcessRestrictionExemption(enable: BOOL) -> BOOL {
    if !crate::advapi32::guest_developer_mode() {
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    UI_EXEMPT.store(enable & 1 != 0, std::sync::atomic::Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetProcessUIContextInformation(
    process: HANDLE,
    info: *mut ProcessUiContextInformation,
) -> BOOL {
    if info.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let current = crate::kernel32::process::is_self(process);
    let valid_process = current
        || crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(process).is_some();
    if !valid_process {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    // bb41f/bb4e0: the exemption belongs to the queried process.
    let flags = if current && UI_EXEMPT.load(std::sync::atomic::Ordering::Acquire) {
        PROCESS_UIF_RESTRICTIONS_DISABLED
    } else {
        PROCESS_UIF_NONE
    };
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&PROCESS_UICONTEXT_DESKTOP.to_le_bytes());
    bytes[4..].copy_from_slice(&flags.to_le_bytes());
    if !crate::kernel32::guest::OutputBatch::capture([(info as usize, bytes.len())])
        .is_some_and(|out| out.publish([&bytes]))
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetProcessUIContextInformation(
    process: HANDLE,
    info: *mut ProcessUiContextInformation,
) -> BOOL {
    NtUserGetProcessUIContextInformation(process, info)
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenAdapterFromLuid(params: *mut c_void) -> NTSTATUS {
    adapter::open_from_luid(params.cast())
}

#[cfg(test)]
mod tests {
    use super::*;

    mod syscall;
    mod verified;

    #[test]
    fn unregistered_manipulation_hook_returns_resolvable_entry_only() {
        let mut module = [0xccccu16; 260];
        let mut entry = [0xddddu16; 260];
        unsafe {
            assert_eq!(NtUserGetDManipHookInitFunction(module.as_mut_ptr(), std::ptr::null_mut()), FALSE);
            assert_eq!(module[0], 0xcccc);
            assert_eq!(NtUserGetDManipHookInitFunction(module.as_mut_ptr(), entry.as_mut_ptr()), TRUE);
        }
        assert_eq!(&module[..2], &[0, 0xcccc]);
        let end = entry.iter().position(|&u| u == 0).unwrap();
        let name = String::from_utf16(&entry[..end]).unwrap();
        assert_eq!(entry[end + 1], 0xdddd);
        assert_eq!(name, "InitializeDManipHook");
        assert!(crate::lookup("directmanipulation.dll", &name).is_some());
    }

    // Creating, activating and retiring a window can synchronously send
    // messages back to the test's owner thread. Keep that queue responsive.
    pub(super) fn pump_until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
        use std::time::{Duration, Instant};
        let q = crate::user32::message::current_queue();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            crate::user32::message::process_sent(&q);
            if let Some(value) = poll() { return value; }
            assert!(Instant::now() < deadline, "window worker timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;

    #[test]
    fn dispatch_notification_checks_the_lifetime_of_the_window() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtUserScheduleDispatchNotification(std::ptr::null_mut()), 0);
            let hwnd = syscall::message_window();
            assert_eq!(NtUserScheduleDispatchNotification(hwnd), 2);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(NtUserScheduleDispatchNotification(hwnd), 0);
        }
    }

    #[test]
    fn ntuser_quit_reports_success_and_posts_exit_code() {
        // Use a fresh Win32 queue and avoid consuming another test's messages.
        std::thread::spawn(|| unsafe {
            let mut msg = MSG::default();
            assert_eq!(NtUserPostQuitMessage(0x1234), TRUE);
            assert_eq!(NtUserPeekMessage(&mut msg, std::ptr::null_mut(), 0, 0, message::PM_REMOVE), TRUE);
            assert_eq!(msg.message, crate::user32::wm::QUIT);
            assert_eq!(msg.wparam, 0x1234);
            assert!(!message::has_pending_quit());
        }).join().unwrap();
    }

    #[test]
    fn win32u_gdi_dc_bitmap_bitblt_and_region_roundtrip() {
        unsafe {
            let dc1 = NtGdiCreateCompatibleDC(0);
            let dc2 = NtGdiCreateCompatibleDC(0);
            assert_ne!(dc1, 0);
            assert_ne!(dc2, 0);

            let bmp1 = NtGdiCreateCompatibleBitmap(dc1, 8, 8);
            let bmp2 = NtGdiCreateCompatibleBitmap(dc2, 8, 8);
            assert_ne!(bmp1, 0);
            assert_ne!(bmp2, 0);
            let old1 = NtGdiSelectBitmap(dc1, bmp1);
            let old2 = NtGdiSelectBitmap(dc2, bmp2);
            assert_ne!(old1, 0);
            assert_ne!(old2, 0);

            let color = 0x0011_2233u32;
            NtGdiSetPixel(dc1, 2, 3, color);
            assert_eq!(NtGdiGetPixel(dc1, 2, 3), color);
            assert_eq!(
                NtGdiBitBlt(dc2, 0, 0, 8, 8, dc1, 0, 0, 0x00CC_0020, 0, 0),
                TRUE
            );
            assert_eq!(NtGdiGetPixel(dc2, 2, 3), color);

            // Regions & CombineRgn
            let r1 = NtGdiCreateRectRgn(0, 0, 10, 10);
            let r2 = NtGdiCreateRectRgn(5, 5, 15, 15);
            let dst = NtGdiCreateRectRgn(0, 0, 0, 0);
            assert_ne!(r1, 0);
            assert_ne!(r2, 0);
            assert_ne!(dst, 0);
            assert_ne!(NtGdiCombineRgn(dst, r1, r2, 1), 0); // RGN_AND
            let mut box_rc = GdiRect::default();
            assert_ne!(NtGdiGetRgnBox(dst, &mut box_rc), 0);
            assert_eq!(box_rc, GdiRect { left: 5, top: 5, right: 10, bottom: 10 });
            assert_eq!(NtGdiPtInRegion(dst, 7, 7), TRUE);
            assert_eq!(NtGdiPtInRegion(dst, 2, 2), FALSE);

            // Brush, Pen, DeviceCaps, ExtTextOutW
            let br = NtGdiCreateSolidBrush(0x00FF_0000, 0);
            let pen = NtGdiCreatePen(0, 1, 0x0000_FF00, 0);
            assert_ne!(br, 0);
            assert_ne!(pen, 0);
            assert!(NtGdiGetDeviceCaps(dc1, 88) > 0); // LOGPIXELSX
            let hello = crate::strings::to_wide_z("Hi");
            assert_eq!(
                NtGdiExtTextOutW(dc1, 0, 0, 0, std::ptr::null(), hello.as_ptr(), 2, std::ptr::null(), 0),
                TRUE
            );

            assert_eq!(NtGdiSelectBitmap(dc1, old1), bmp1);
            assert_eq!(NtGdiSelectBitmap(dc2, old2), bmp2);
            assert_eq!(NtGdiDeleteObjectApp(br), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(pen), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(r1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(r2), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dst), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(bmp1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(bmp2), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dc1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dc2), TRUE);
        }
    }

    #[test]
    fn win32u_ntuser_metrics_calls_and_keyboard() {
        unsafe {
            let cx = NtUserGetSystemMetrics(SM_CXSCREEN);
            let cy = NtUserGetSystemMetrics(SM_CYSCREEN);
            assert!(cx > 0 && cy > 0);
            assert_eq!(
                NtUserCallOneParam(SM_CXSCREEN as usize, NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS) as i32,
                cx
            );
            let mut primary = RECT::default();
            assert_eq!(
                NtUserCallOneParam(
                    &mut primary as *mut RECT as usize,
                    NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT
                ),
                1
            );
            assert_eq!(primary.right, cx);
            assert_eq!(primary.bottom, cy);

            assert_ne!(NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW), 0);
            assert_ne!(NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS), 0);

            let mut kbd = [0u8; 256];
            assert_eq!(NtUserGetKeyboardState(kbd.as_mut_ptr()), TRUE);
            let _ = NtUserGetKeyState(0x41);
            let _ = NtUserGetAsyncKeyState(0x41);

            let mut pt = POINT::default();
            assert_eq!(NtUserGetCursorPos(&mut pt), TRUE);

            let dc = NtUserGetDC(std::ptr::null_mut());
            assert_ne!(dc, 0);
            assert_eq!(NtUserReleaseDC(std::ptr::null_mut(), dc), 1);

            // Caret pos roundtrip (unaligned buffer check). A caret belongs
            // to the creating thread and starts hidden.
            let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let hwnd = syscall::message_window();
            assert_eq!(NtUserCreateCaret(hwnd, 0, 1, 12), TRUE);
            assert_eq!(NtUserSetCaretPos(17, 29), TRUE);
            let mut raw = [0u8; 16];
            let unaligned_pt = raw.as_mut_ptr().add(1) as *mut POINT;
            assert_eq!(NtUserGetCaretPos(unaligned_pt), TRUE);
            assert_eq!(std::ptr::read_unaligned(unaligned_pt), POINT { x: 17, y: 29 });
            assert_eq!(crate::user32::controls::DestroyCaret(), TRUE);
            assert_eq!(NtUserSetCaretPos(2, 3), FALSE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn exports_present_in_win32u_table() {
        for sym in [
            "NtUserGetDC",
            "NtUserReleaseDC",
            "NtUserGetMessage",
            "NtUserPeekMessage",
            "NtUserDestroyWindow",
            "NtUserShowWindow",
            "NtUserMoveWindow",
            "NtUserGetKeyState",
            "NtUserGetAsyncKeyState",
            "NtUserGetKeyboardState",
            "NtUserGetCursorPos",
            "NtUserSetCursorPos",
            "NtUserGetForegroundWindow",
            "NtUserGetWindowThread",
            "NtUserGetSystemMetrics",
            "NtUserSystemParametersInfo",
            "NtUserCallNoParam",
            "NtUserCallOneParam",
            "NtGdiCreateCompatibleDC",
            "NtGdiDeleteObjectApp",
            "NtGdiCreateCompatibleBitmap",
            "NtGdiCreateDIBSection",
            "NtGdiBitBlt",
            "NtGdiGetDeviceCaps",
            "NtGdiSelectBitmap",
            "NtGdiExtTextOutW",
            "NtGdiCreateSolidBrush",
            "NtGdiCreatePen",
            "NtGdiCreateRectRgn",
            "NtGdiCombineRgn",
            "NtUserGetProcessUIContextInformation",
            "GetProcessUIContextInformation",
        ] {
            assert!(crate::lookup("win32u.dll", sym).is_some(), "missing win32u!{sym}");
        }
        assert!(
            crate::lookup("user32.dll", "GetProcessUIContextInformation").is_some(),
            "missing user32!GetProcessUIContextInformation"
        );
        assert!(
            crate::lookup_ordinal("win32u.dll", 2521).is_some(),
            "missing win32u ordinal #2521"
        );
        assert!(
            crate::lookup_ordinal("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll", 2521).is_some(),
            "missing ext-ms-win-ntuser-uicontext-ext-l1-1-0!#2521"
        );
    }

    #[test]
    fn process_ui_context_information_desktop_and_validation() {
        unsafe {
            let cur = crate::kernel32::process::GetCurrentProcess();

            // Null info -> FALSE + ERROR_INVALID_PARAMETER
            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(cur, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid/null process handle -> FALSE + ERROR_INVALID_HANDLE
            let mut info = ProcessUiContextInformation {
                process_ui_context: 99,
                flags: 99,
            };
            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(std::ptr::null_mut(), &mut info), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(info.process_ui_context, 99);

            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(0x1234usize as HANDLE, &mut info), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Current process -> TRUE, desktop UI context, no restrictions
            assert_eq!(GetProcessUIContextInformation(cur, &mut info), TRUE);
            assert_eq!(
                info,
                ProcessUiContextInformation {
                    process_ui_context: PROCESS_UICONTEXT_DESKTOP,
                    flags: PROCESS_UIF_NONE,
                }
            );

            // Unaligned guest output buffer works safely via ordinal thunk pointer
            let fn_ptr = crate::lookup_ordinal("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll", 2521)
                .expect("ordinal #2521 must resolve");
            let ord_fn: unsafe extern "win64" fn(HANDLE, *mut ProcessUiContextInformation) -> BOOL =
                std::mem::transmute(fn_ptr);
            let mut raw = [0xAAu8; 16];
            let unaligned = raw.as_mut_ptr().add(1) as *mut ProcessUiContextInformation;
            assert_eq!(ord_fn(cur, unaligned), TRUE);
            assert_eq!(
                std::ptr::read_unaligned(unaligned),
                ProcessUiContextInformation {
                    process_ui_context: PROCESS_UICONTEXT_DESKTOP,
                    flags: PROCESS_UIF_NONE,
                }
            );
        }
    }
}
