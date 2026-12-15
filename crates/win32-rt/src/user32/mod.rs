//! user32.dll — windows, message queues, input, cursor, monitors.
//!
//! # Model
//!
//! The Win32 window system is modelled entirely in Rust; AppKit is only a
//! backend (see [`crate::macos`]):
//!
//! * **Windows** ([`window`]): an `HWND` table. Each window belongs to the
//!   thread that created it; its window procedure only ever runs on that
//!   thread (as on Windows). Top-level windows get an `NSWindow` whose
//!   content view is backed by a `CAMetalLayer` ([`crate::macos::metal_layer_for_hwnd`]).
//! * **Message queues** ([`message`]): one per Win32 thread, created on first
//!   use. State lives under the global kernel wait lock
//!   ([`crate::handles::wait_lock`]) so `MsgWaitForMultipleObjectsEx` is just
//!   another waitable. Retrieval order follows Windows: sent messages (always
//!   dispatched inside Get/Peek), posted, input, `WM_QUIT`, `WM_PAINT`,
//!   `WM_TIMER`.
//! * **Native events** arrive on the process main thread (AppKit). They never
//!   call guest code there: input becomes queued input messages for the
//!   owning thread, and window-state changes (resize, activation, close
//!   button, ...) become *internal sent items* — closures executed on the
//!   owner thread the next time it looks at its queue, which then sends the
//!   usual `WM_*` sequence through the normal Win32 code path.
//!
//! # Coordinates (Retina policy)
//!
//! Win32 coordinates are **backing pixels** of the main display: one Win32
//! pixel = one physical pixel at scale `S` = the main display's backing
//! scale factor (2.0 on Retina). Screen origin is the top-left of the main
//! display (CoreGraphics global space × S, y down). DPI is reported as 96
//! everywhere: a Retina panel looks like a 100%-scaled monitor of its pixel
//! size, so every number a per-monitor-aware app sees is consistent and it
//! renders at native resolution (AW2 has its own render scale/DLSS/FSR).
//! `AW2_DPI=<n>` overrides the reported DPI. `AW2_RETINA=0` forces S = 1
//! (points; lower GPU cost, the compositor upscales). Secondary displays
//! with a different scale use the main display's S (documented limitation).

#![allow(clippy::upper_case_acronyms)]

pub mod class;
pub mod controls;
pub mod cursor;
pub mod dde;
pub mod defproc;
pub mod dialog;
pub(crate) mod guest;
pub mod input;
pub mod keymap;
pub mod message;
pub(crate) mod meter;
pub mod misc;
pub mod named_more;
pub mod monitor;
pub(crate) mod resources;
mod u_enum;
mod u_focus;
mod u_scale;
mod iam286;
mod desktop400;
mod prefix406;
mod natural410;
pub mod window;

// Wine 12 user32.spec. Entries keyed by #N are -noname. The syscall
// names belong to WIN32U, outside USER32's PE name pointer table.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1502", ptr: crate::Ptr(input::touch::send_touch_frame as *const ()) },
    crate::Export { name: "#1550", ptr: crate::Ptr(desktop400::dwm_get_redir_surface_update_id as *const ()) },
    crate::Export { name: "#1551", ptr: crate::Ptr(desktop400::dwm_set_redir_surface_present_flags as *const ()) },
    crate::Export { name: "#1552", ptr: crate::Ptr(desktop400::dwm_get_redir_surface_present_flags as *const ()) },
    crate::Export { name: "#2001", ptr: crate::Ptr(desktop400::set_magnification_input_transform as *const ()) },
    crate::Export { name: "#2002", ptr: crate::Ptr(desktop400::get_magnification_input_transform as *const ()) },
    crate::Export { name: "#2506", ptr: crate::Ptr(input::touch::send_gesture as *const ()) },
    crate::Export { name: "#2507", ptr: crate::Ptr(crate::misc::win32u::NtUserSetAutoRotation as *const ()) },
    crate::Export { name: "#2508", ptr: crate::Ptr(crate::misc::win32u::NtUserPromotePointer as *const ()) },
    crate::Export { name: "#2509", ptr: crate::Ptr(iam286::acquire_iam_key as *const ()) },
    crate::Export { name: "#2510", ptr: crate::Ptr(iam286::enable_iam_access as *const ()) },
    crate::Export { name: "#2514", ptr: crate::Ptr(crate::misc::win32u::edgy376::register_edgy as *const ()) },
    crate::Export { name: "#2515", ptr: crate::Ptr(crate::misc::win32u::edgy376::unregister_edgy as *const ()) },
    crate::Export { name: "#2516", ptr: crate::Ptr(crate::misc::win32u::NtUserDelegateCapturePointers as *const ()) },
    crate::Export { name: "#2518", ptr: crate::Ptr(natural410::register_handler as *const ()) },
    crate::Export { name: "#2519", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableMouseInputForCursorSuppression as *const ()) },
    crate::Export { name: "#2520", ptr: crate::Ptr(crate::misc::win32u::NtUserIsMouseInputEnabled as *const ()) },
    crate::Export { name: "#2522", ptr: crate::Ptr(crate::misc::win32u::NtUserSetBrokeredForeground as *const ()) },
    crate::Export { name: "#2523", ptr: crate::Ptr(u_enum::internal_get_window as *const ()) },
    crate::Export { name: "#2524", ptr: crate::Ptr(u_enum::internal_enum_windows as *const ()) },
    crate::Export { name: "#2525", ptr: crate::Ptr(u_enum::internal_enum_child_windows as *const ()) },
    crate::Export { name: "#2526", ptr: crate::Ptr(u_enum::internal_enum_thread_windows as *const ()) },
    crate::Export { name: "#2527", ptr: crate::Ptr(u_enum::internal_enum_desktop_windows as *const ()) },
    crate::Export { name: "#2530", ptr: crate::Ptr(crate::misc::win32u::NtUserWaitAvailableMessageEx as *const ()) },
    crate::Export { name: "#2534", ptr: crate::Ptr(u_enum::internal_clip_cursor as *const ()) },
    crate::Export { name: "#2537", ptr: crate::Ptr(crate::misc::win32u::NtUserSendEventMessage as *const ()) },
    crate::Export { name: "#2538", ptr: crate::Ptr(crate::misc::win32u::NtUserLayoutCompleted as *const ()) },
    crate::Export { name: "#2539", ptr: crate::Ptr(crate::misc::win32u::NtUserHidePointerContactVisualization as *const ()) },
    crate::Export { name: "#2544", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableTouchPad as *const ()) },
    crate::Export { name: "#2545", ptr: crate::Ptr(crate::misc::win32u::NtUserGetPhysicalDeviceRect as *const ()) },
    crate::Export { name: "#2548", ptr: crate::Ptr(crate::misc::win32u::ptp298::get_precision_touchpad_configuration as *const ()) },
    crate::Export { name: "#2549", ptr: crate::Ptr(crate::misc::win32u::ptp298::set_precision_touchpad_configuration as *const ()) },
    crate::Export { name: "#2550", ptr: crate::Ptr(crate::misc::win32u::NtUserCompositionInputSinkLuidFromPoint as *const ()) },
    crate::Export { name: "#2553", ptr: crate::Ptr(u_scale::to_unicode_ex_non_destructive as *const ()) },
    crate::Export { name: "#2555", ptr: crate::Ptr(prefix406::prefix_count as *const ()) },
    crate::Export { name: "#2556", ptr: crate::Ptr(crate::misc::win32u::NtUserSetActivationFilter as *const ()) },
    crate::Export { name: "#2557", ptr: crate::Ptr(u_scale::transform_point as *const ()) },
    crate::Export { name: "#2558", ptr: crate::Ptr(u_scale::transform_rect as *const ()) },
    crate::Export { name: "#2559", ptr: crate::Ptr(crate::misc::win32u::NtUserGetOwnerTransformedMonitorRect as *const ()) },
    crate::Export { name: "#2560", ptr: crate::Ptr(u_scale::get_himetric_scale_factor_from_pixel_location as *const ()) },
    crate::Export { name: "#2564", ptr: crate::Ptr(iam286::register_window_arrangement_callout as *const ()) },
    crate::Export { name: "#2565", ptr: crate::Ptr(u_scale::is_current_process_gdi_scaled_x as *const ()) },
    crate::Export { name: "#2566", ptr: crate::Ptr(crate::misc::win32u::NtUserSetWindowArrangement as *const ()) },
    crate::Export { name: "#2567", ptr: crate::Ptr(iam286::enable_shell_window_management_behavior as *const ()) },
    crate::Export { name: "#2568", ptr: crate::Ptr(crate::misc::win32u::NtUserSetModernAppWindow as *const ()) },
    crate::Export { name: "#2569", ptr: crate::Ptr(crate::misc::win32u::NtUserGetModernAppWindow as *const ()) },
    crate::Export { name: "#2570", ptr: crate::Ptr(u_focus::set_thread_queue_merge_setting as *const ()) },
    crate::Export { name: "#2572", ptr: crate::Ptr(window::is_core_window as *const ()) },
    crate::Export { name: "#2573", ptr: crate::Ptr(u_focus::is_shell_frame_window as *const ()) },
    crate::Export { name: "#2575", ptr: crate::Ptr(u_focus::force_focus_based_mouse_wheel_routing as *const ()) },
    crate::Export { name: "#2579", ptr: crate::Ptr(crate::misc::win32u::NtUserSetWindowShowState as *const ()) },
    crate::Export { name: "#2581", ptr: crate::Ptr(crate::misc::win32u::NtUserGetWindowTrackInfoAsync as *const ()) },
    crate::Export { name: "#2584", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableModernAppWindowKeyboardIntercept as *const ()) },
    crate::Export { name: "#2585", ptr: crate::Ptr(crate::misc::win32u::NtUserUpdateWindowTrackingInfo as *const ()) },
    crate::Export { name: "#2588", ptr: crate::Ptr(crate::misc::win32u::NtUserAcquireInteractiveControlBackgroundAccess as *const ()) },
    crate::Export { name: "#2589", ptr: crate::Ptr(crate::misc::win32u::NtUserGetInteractiveControlInfo as *const ()) },
    crate::Export { name: "#2590", ptr: crate::Ptr(crate::misc::win32u::NtUserGetInteractiveControlDeviceInfo as *const ()) },
    crate::Export { name: "#2592", ptr: crate::Ptr(crate::misc::win32u::NtUserSetInteractiveControlFocus as *const ()) },
    crate::Export { name: "#2593", ptr: crate::Ptr(crate::misc::win32u::NtUserInteractiveControlQueryUsage as *const ()) },
    crate::Export { name: "#2594", ptr: crate::Ptr(crate::misc::win32u::NtUserSetInteractiveCtrlRotationAngle as *const ()) },
    crate::Export { name: "#2595", ptr: crate::Ptr(crate::misc::win32u::NtUserSetProcessInteractionFlags as *const ()) },
    // SetCITInfo, ordinal-only on 26100 (5b860) and 28000 (593b0).
    crate::Export { name: "#2597", ptr: crate::Ptr(crate::misc::win32u::NtUserCitSetInfo as *const ()) },
    crate::Export { name: "#2598", ptr: crate::Ptr(cursor::disable_dpi_cursor_scaling_for_process as *const ()) },
    crate::Export { name: "#2600", ptr: crate::Ptr(crate::misc::win32u::NtUserForceEnableNumpadTranslation as *const ()) },
    crate::Export { name: "#2606", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableSoftwareCursorForScreenCapture as *const ()) },
    crate::Export { name: "#2608", ptr: crate::Ptr(crate::misc::win32u::NtUserProcessInkFeedbackCommand as *const ()) },
    crate::Export { name: "#2609", ptr: crate::Ptr(crate::misc::win32u::NtUserGetInteractiveCtrlSupportedWaveforms as *const ()) },
    crate::Export { name: "#2610", ptr: crate::Ptr(crate::misc::win32u::NtUserCompositionInputSinkViewInstanceIdFromPoint as *const ()) },
    // Ordinal-only tail jump on 26100 (74580) and 28000 (75820).
    crate::Export { name: "#2637", ptr: crate::Ptr(crate::misc::win32u::NtSetShellCursorState as *const ()) },
    crate::Export { name: "#2638", ptr: crate::Ptr(crate::misc::win32u::NtConfigureInputSpace as *const ()) },
    crate::Export { name: "#2639", ptr: crate::Ptr(crate::misc::win32u::NtSetCursorInputSpace as *const ()) },
    crate::Export { name: "#2651", ptr: crate::Ptr(crate::misc::win32u::NtUserDownlevelTouchpad as *const ()) },
    crate::Export { name: "#2652", ptr: crate::Ptr(crate::misc::win32u::NtUserGetUniformSpaceMapping as *const ()) },
    crate::Export { name: "#2612", ptr: crate::Ptr(crate::misc::win32u::NtUserInitThreadCoreMessagingIocp as *const ()) },
    crate::Export { name: "#2613", ptr: crate::Ptr(crate::misc::win32u::NtUserDrainThreadCoreMessagingCompletions as *const ()) },
    crate::Export { name: "#2614", ptr: crate::Ptr(crate::misc::win32u::NtUserGetResizeDCompositionSynchronizationObject as *const ()) },
    crate::Export { name: "#2615", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableResizeLayoutSynchronization as *const ()) },
    crate::Export { name: "#2616", ptr: crate::Ptr(crate::misc::win32u::NtUserBeginLayoutUpdate as *const ()) },
    crate::Export { name: "#2617", ptr: crate::Ptr(crate::misc::win32u::NtUserIsResizeLayoutSynchronizationEnabled as *const ()) },
    crate::Export { name: "#2621", ptr: crate::Ptr(crate::misc::win32u::NtUserConfirmResizeCommit as *const ()) },
    crate::Export { name: "GetClipboardMetadata", ptr: crate::Ptr(crate::misc::win32u::NtUserGetClipboardMetadata as *const ()) },
    crate::Export { name: "ApplyWindowAction", ptr: crate::Ptr(crate::misc::win32u::NtUserApplyWindowAction as *const ()) },
    crate::Export { name: "EnableWindowShellWindowManagementBehavior", ptr: crate::Ptr(crate::misc::win32u::NtUserEnableWindowShellWindowManagementBehavior as *const ()) },
    crate::Export { name: "#2618", ptr: crate::Ptr(crate::misc::win32u::ccd346::set_config2 as *const ()) },
    crate::Export { name: "#2619", ptr: crate::Ptr(crate::misc::win32u::ccd346::query_config2 as *const ()) },
    crate::Export { name: "#2620", ptr: crate::Ptr(crate::misc::win32u::ccd346::functionalize_display_config as *const ()) },
    crate::Export { name: "#2633", ptr: crate::Ptr(crate::misc::win32u::NtUserCreateActivationObject as *const ()) },
    crate::Export { name: "#2634", ptr: crate::Ptr(crate::misc::win32u::NtUserSetTSFEventState as *const ()) },
    crate::Export { name: "#2635", ptr: crate::Ptr(u_scale::is_window_gdi_scaled_x as *const ()) },
    crate::Export { name: "#2636", ptr: crate::Ptr(crate::misc::win32u::get_current_dpi_info_for_window as *const ()) },
    crate::Export { name: "#2640", ptr: crate::Ptr(crate::misc::win32u::palm294::create_palm_rejection_delay_zone as *const ()) },
    crate::Export { name: "#2641", ptr: crate::Ptr(crate::misc::win32u::palm294::create_palm_rejection_delay_zone_with_viewport_clipping as *const ()) },
    crate::Export { name: "#2642", ptr: crate::Ptr(crate::misc::win32u::NtUserForceWindowToDpiForTest as *const ()) },
    crate::Export { name: "#2643", ptr: crate::Ptr(crate::misc::win32u::NtUserRestoreWindowDpiChanges as *const ()) },
    crate::Export { name: "#2644", ptr: crate::Ptr(crate::misc::win32u::NtUserDeferWindowDpiChanges as *const ()) },
    crate::Export { name: "#2645", ptr: crate::Ptr(crate::misc::win32u::palm294::destroy_palm_rejection_delay_zone as *const ()) },
    crate::Export { name: "#2647", ptr: crate::Ptr(crate::misc::win32u::NtUserConfigureActivationObject as *const ()) },
    crate::Export { name: "#2648", ptr: crate::Ptr(crate::misc::win32u::NtUserDestroyActivationObject as *const ()) },
    crate::Export { name: "InitializeGenericHidInjection", ptr: crate::Ptr(input::generic309::NtUserInitializeGenericHidInjection as *const ()) },
    crate::Export { name: "InjectGenericHidInput", ptr: crate::Ptr(input::generic309::NtUserInjectGenericHidInput as *const ()) },
    crate::Export { name: "SetFeatureReportResponse", ptr: crate::Ptr(crate::misc::win32u::NtUserSetFeatureReportResponse as *const ()) },
    crate::Export { name: "RaiseLowerShellWindow", ptr: crate::Ptr(crate::misc::win32u::NtUserRaiseLowerShellWindow as *const ()) },
    crate::Export { name: "ShellMigrateWindow", ptr: crate::Ptr(crate::misc::win32u::NtUserShellMigrateWindow as *const ()) },
    crate::Export { name: "RegisterForCustomDockTargets", ptr: crate::Ptr(crate::misc::win32u::NtUserRegisterForCustomDockTargets as *const ()) },
    crate::Export { name: "RegisterPointerInputTarget", ptr: crate::Ptr(crate::misc::win32u::target301::register_pointer_input_target as *const ()) },
    crate::Export { name: "UnregisterPointerInputTarget", ptr: crate::Ptr(crate::misc::win32u::target301::unregister_pointer_input_target as *const ()) },
    crate::Export { name: "ShowStartGlass", ptr: crate::Ptr(crate::misc::win32u::NtUserShowStartGlass as *const ()) },
    crate::Export { name: "#2649", ptr: crate::Ptr(crate::misc::win32u::NtUserSetForegroundWindowForApplication as *const ()) },
    crate::Export { name: "#2653", ptr: crate::Ptr(crate::misc::win32u::NtUserGetPointerProprietaryId as *const ()) },
    crate::Export { name: "#2657", ptr: crate::Ptr(crate::misc::win32u::NtUserSetProcessMousewheelRoutingMode as *const ()) },
    crate::Export { name: "#2661", ptr: crate::Ptr(crate::misc::win32u::NtUserSetDpiForWindow as *const ()) },
    crate::Export { name: "#2669", ptr: crate::Ptr(crate::misc::win32u::NtUserInitThreadCoreMessagingIocp2 as *const ()) },
    crate::Export { name: "#2670", ptr: crate::Ptr(crate::misc::win32u::NtUserDrainThreadCoreMessagingCompletions2 as *const ()) },
    crate::Export { name: "ShellRegisterHotKey", ptr: crate::Ptr(crate::misc::win32u::NtUserShellRegisterHotKey as *const ()) },
    crate::Export { name: "#2700", ptr: crate::Ptr(u_scale::get_dialog_base_units_96 as *const ()) },
    crate::Export { name: "#2707", ptr: crate::Ptr(u_scale::get_window_dpi as *const ()) },
    crate::Export { name: "#2708", ptr: crate::Ptr(crate::misc::win32u::NtUserBroadcastThemeChangeEvent as *const ()) },
    crate::Export { name: "#2711", ptr: crate::Ptr(crate::misc::win32u::NtUserGetActiveProcessesDpis as *const ()) },
    crate::Export { name: "#2712", ptr: crate::Ptr(u_scale::get_real_window_owner as *const ()) },
    crate::Export { name: "#2713", ptr: crate::Ptr(u_scale::get_dpi_for_session as *const ()) },
    crate::Export { name: "#2714", ptr: crate::Ptr(u_scale::get_oem_checkbox_size as *const ()) },
    crate::Export {
        name: "GetAltTabInfo",
        ptr: crate::Ptr(defproc::GetAltTabInfoA as *const ()),
    },
    crate::Export {
        name: "DragObject",
        ptr: crate::Ptr(crate::misc::win32u::NtUserDragObject as *const ()),
    },
    crate::Export {
        name: "SetAdditionalForegroundBoostProcesses",
        ptr: crate::Ptr(crate::misc::win32u::NtUserSetAdditionalForegroundBoostProcesses as *const ()),
    },
    crate::Export {
        name: "ShellForegroundBoostProcess",
        ptr: crate::Ptr(crate::misc::win32u::NtUserShellForegroundBoostProcess as *const ()),
    },
    crate::Export {
        name: "RegisterPrecisionTouchpadWindow",
        ptr: crate::Ptr(crate::misc::win32u::NtUserRegisterPrecisionTouchpadWindow as *const ()),
    },
    crate::Export {
        name: "#2546",
        ptr: crate::Ptr(crate::misc::win32u::NtUserRegisterTouchPadCapable as *const ()),
    },
    crate::Export {
        name: "SetParent",
        ptr: crate::Ptr(crate::misc::win32u::NtUserSetParent as *const ()),
    },
    crate::Export {
        name: "#2704",
        ptr: crate::Ptr(input::enable_child_window_dpi_message as *const ()),
    },
    crate::Export {
        name: "#2705",
        ptr: crate::Ptr(input::is_child_window_dpi_message_enabled as *const ()),
    },
    crate::Export {
        name: "#2561",
        ptr: crate::Ptr(crate::misc::win32u::NtUserEnableMouseInPointerForThread as *const ()),
    },
    crate::Export {
        name: "#2582",
        ptr: crate::Ptr(crate::misc::win32u::NtUserScheduleDispatchNotification as *const ()),
    },
    crate::Export {
        name: "#2005",
        ptr: crate::Ptr(window::set_child_window_no_activate as *const ()),
    },
    crate::Export {
        name: "#2512",
        ptr: crate::Ptr(misc::get_display_auto_rotation_preferences_by_process_id as *const ()),
    },
    crate::Export {
        name: "#2541",
        ptr: crate::Ptr(message::get_queue_status_readonly as *const ()),
    },
    crate::Export {
        name: "#2656",
        ptr: crate::Ptr(input::enable_mouse_in_pointer_for_window as *const ()),
    },
    crate::Export {
        name: "#2703",
        ptr: crate::Ptr(input::is_non_client_dpi_scaling_enabled as *const ()),
    },
    crate::Export {
        name: "#2706",
        ptr: crate::Ptr(input::is_window_broadcasting_dpi_to_children as *const ()),
    },
    crate::Export {
        name: "#2709",
        ptr: crate::Ptr(input::enable_window_gdi_scaled_dpi_message as *const ()),
    },
    crate::Export {
        name: "#2710",
        ptr: crate::Ptr(input::is_window_gdi_scaled_dpi_message_enabled as *const ()),
    },
    crate::Export {
        name: "#2715",
        ptr: crate::Ptr(window::logical_to_physical_dpi_point_for_window as *const ()),
    },
    crate::Export {
        name: "#2716",
        ptr: crate::Ptr(window::physical_to_logical_dpi_point_for_window as *const ()),
    },
];

/// Fixed Wine 12 `user32.dll` ordinal slots for implemented exports (existing +
/// desktop pass). Parent wires `ordinals: user32::ORDINALS` in `src/lib.rs`.
pub static ORDINALS: &[(u16, &str)] = &[
    (1502, "#1502"),
    (1550, "#1550"),
    (1551, "#1551"),
    (1552, "#1552"),
    (2001, "#2001"),
    (2002, "#2002"),
    (2005, "#2005"),
    (2503, "DelegateInput"),
    (2504, "UndelegateInput"),
    (2505, "HandleDelegatedInput"),
    (2506, "#2506"),
    (2507, "#2507"),
    (2508, "#2508"),
    (2509, "#2509"),
    (2510, "#2510"),
    (2512, "#2512"),
    (2514, "#2514"),
    (2515, "#2515"),
    (2516, "#2516"),
    (2518, "#2518"),
    (2519, "#2519"),
    (2520, "#2520"),
    (2521, "GetProcessUIContextInformation"),
    (2522, "#2522"),
    (2523, "#2523"),
    (2524, "#2524"),
    (2525, "#2525"),
    (2526, "#2526"),
    (2527, "#2527"),
    (2528, "IsThreadMessageQueueAttached"),
    (2530, "#2530"),
    (2534, "#2534"),
    (2537, "#2537"),
    (2538, "#2538"),
    (2539, "#2539"),
    (2541, "#2541"),
    (2544, "#2544"),
    (2545, "#2545"),
    (2546, "#2546"),
    (2548, "#2548"),
    (2549, "#2549"),
    (2550, "#2550"),
    (2553, "#2553"),
    (2555, "#2555"),
    (2556, "#2556"),
    (2557, "#2557"),
    (2558, "#2558"),
    (2559, "#2559"),
    (2560, "#2560"),
    (2561, "#2561"),
    (2564, "#2564"),
    (2565, "#2565"),
    (2566, "#2566"),
    (2567, "#2567"),
    (2568, "#2568"),
    (2569, "#2569"),
    (2570, "#2570"),
    (2571, "SetCoreWindow"),
    (2572, "#2572"),
    (2573, "#2573"),
    (2575, "#2575"),
    (2579, "#2579"),
    (2581, "#2581"),
    (2582, "#2582"),
    (2584, "#2584"),
    (2585, "#2585"),
    (2588, "#2588"),
    (2589, "#2589"),
    (2590, "#2590"),
    (2592, "#2592"),
    (2593, "#2593"),
    (2594, "#2594"),
    (2595, "#2595"),
    (2597, "#2597"),
    (2598, "#2598"),
    (2600, "#2600"),
    (2606, "#2606"),
    (2608, "#2608"),
    (2609, "#2609"),
    (2610, "#2610"),
    (2637, "#2637"),
    (2638, "#2638"),
    (2639, "#2639"),
    (2651, "#2651"),
    (2652, "#2652"),
    (2612, "#2612"),
    (2613, "#2613"),
    (2614, "#2614"),
    (2615, "#2615"),
    (2616, "#2616"),
    (2617, "#2617"),
    (2621, "#2621"),
    (2618, "#2618"),
    (2619, "#2619"),
    (2620, "#2620"),
    (2633, "#2633"),
    (2634, "#2634"),
    (2635, "#2635"),
    (2636, "#2636"),
    (2640, "#2640"),
    (2641, "#2641"),
    (2642, "#2642"),
    (2643, "#2643"),
    (2644, "#2644"),
    (2645, "#2645"),
    (2647, "#2647"),
    (2648, "#2648"),
    (2649, "#2649"),
    (2653, "#2653"),
    (2656, "#2656"),
    (2657, "#2657"),
    (2661, "#2661"),
    (2664, "ShellMigrateWindow"),
    (2665, "SetAdditionalForegroundBoostProcesses"),
    (2666, "RegisterForTooltipDismissNotification"),
    (2667, "RegisterForCustomDockTargets"),
    (2668, "GetClipboardMetadata"),
    (2669, "#2669"),
    (2670, "#2670"),
    (2671, "ShellRegisterHotKey"),
    (2672, "SetUserObjectCapability"),
    (2673, "SetWindowMessageCapability"),
    (2674, "ShellForegroundBoostProcess"),
    (2681, "ApplyWindowAction"),
    (2682, "RegisterCloakedNotification"),
    (2684, "SuppressWindowDisplayChange"),
    (2685, "IsWindowDisplayChangeSuppressed"),
    (2687, "RaiseLowerShellWindow"),
    (2689, "RegisterPrecisionTouchpadWindow"),
    (2700, "#2700"),
    (2703, "#2703"),
    (2704, "#2704"),
    (2705, "#2705"),
    (2706, "#2706"),
    (2707, "#2707"),
    (2708, "#2708"),
    (2709, "#2709"),
    (2710, "#2710"),
    (2711, "#2711"),
    (2712, "#2712"),
    (2713, "#2713"),
    (2714, "#2714"),
    (2715, "#2715"),
    (2716, "#2716"),
    (2800, "ShellHandwritingDelegateInput"),
    (2801, "ShellHandwritingUndelegateInput"),
    (2802, "ShellHandwritingHandleDelegatedInput"),
    (2804, "EnableWindowShellWindowManagementBehavior"),
];
const AUTO_EXPORTS: &[crate::Export] = include!(concat!(env!("OUT_DIR"), "/user32_exports.rs"));
pub static EXPORTS: &[crate::Export] =
    &crate::combine_exports::<{ AUTO_EXPORTS.len() + EXTRA_EXPORTS.len() }>(AUTO_EXPORTS, EXTRA_EXPORTS);

/// Tests that touch process-wide window-system state (activation, focus,
/// raw-input registrations, the cursor) hold this lock.
#[cfg(test)]
pub(crate) static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type ATOM = u16;
pub type WNDPROC = unsafe extern "win64" fn(usize, u32, WPARAM, LPARAM) -> LRESULT;
/// Strongly-typed internal host window procedure signature.
pub type TypedWndProc = unsafe extern "win64" fn(crate::types::HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// Opaque Windows-style high-word (`0xFFFFxxxx`) proc handles for built-in internal host
/// window procedures. Never expose raw host code addresses via `Get/SetWindowLongPtr(GWLP_WNDPROC)`
/// or `GetClassInfoEx`.
pub const WNDPROC_HANDLE_DEF_WINDOW_W: usize = 0xFFFF_0001;
pub const WNDPROC_HANDLE_DEF_WINDOW_A: usize = 0xFFFF_0002;
pub const WNDPROC_HANDLE_DEF_DLG_W: usize = 0xFFFF_0003;
pub const WNDPROC_HANDLE_DEF_DLG_A: usize = 0xFFFF_0004;
pub const WNDPROC_HANDLE_BUTTON: usize = 0xFFFF_0005;
pub const WNDPROC_HANDLE_EDIT: usize = 0xFFFF_0006;
pub const WNDPROC_HANDLE_DEFAULT_CTRL: usize = 0xFFFF_0007;
pub const WNDPROC_HANDLE_STATIC: usize = 0xFFFF_0008;
const WNDPROC_HANDLE_DYNAMIC_BASE: usize = 0xFFFF_0100;

static TYPED_HOST_WNDPROCS: std::sync::Mutex<Vec<TypedWndProc>> = std::sync::Mutex::new(Vec::new());

/// Explicitly register an internal Rust `TypedWndProc` under an opaque `0xFFFFxxxx` proc handle
/// so it can be invoked via `CallWindowProcW/A` and `window::call_window_proc` without exposing
/// raw host pointers or widening general native dispatch.
pub fn register_typed_host_wndproc(proc_: TypedWndProc) -> usize {
    let mut reg = TYPED_HOST_WNDPROCS.lock().unwrap_or_else(|e| e.into_inner());
    let target = proc_ as *const () as usize;
    if let Some(idx) = reg.iter().position(|&f| (f as *const () as usize) == target) {
        return WNDPROC_HANDLE_DYNAMIC_BASE + idx;
    }
    let idx = reg.len();
    reg.push(proc_);
    WNDPROC_HANDLE_DYNAMIC_BASE + idx
}

/// Resolve the synthetic `user32.dll` export thunk VAs for the 4 built-in Windows default
/// window procedures (`DefWindowProcW/A`, `DefDlgProcW/A`), cached once `user32.dll` is loaded.
fn user32_defproc_thunks() -> Option<[(usize, TypedWndProc); 4]> {
    static CACHE: std::sync::OnceLock<[(usize, TypedWndProc); 4]> = std::sync::OnceLock::new();
    if let Some(cached) = CACHE.get() {
        return Some(*cached);
    }
    let l = crate::try_loader()?;
    let hmod = l.get_module_handle(Some("user32.dll"))?;
    let def_w = l.get_proc_address(hmod, crate::ProcName::Name("DefWindowProcW")).unwrap_or(0);
    let def_a = l.get_proc_address(hmod, crate::ProcName::Name("DefWindowProcA")).unwrap_or(0);
    let dlg_w = l.get_proc_address(hmod, crate::ProcName::Name("DefDlgProcW")).unwrap_or(0);
    let dlg_a = l.get_proc_address(hmod, crate::ProcName::Name("DefDlgProcA")).unwrap_or(0);
    let table: [(usize, TypedWndProc); 4] = [
        (def_w, defproc::DefWindowProcW),
        (def_a, defproc::DefWindowProcA),
        (dlg_w, dialog::DefDlgProcW),
        (dlg_a, dialog::DefDlgProcA),
    ];
    let _ = CACHE.set(table);
    Some(table)
}

/// Resolve `p` strictly as an explicitly authorized typed internal `WNDPROC`:
/// - opaque built-in `0xFFFF_0001..=0xFFFF_0008` handles,
/// - the exact WNDPROC routes published by ntdll's RtlRetrieveNtUserPfn,
/// - Rust-registered typed handles (`0xFFFF_0100..`), or
/// - the built-in `DefWindowProcW/A`, `DefDlgProcW/A` and `SelectTransDlg` thunks.
///
/// Arbitrary raw host addresses and unrelated `VA_DISPATCH` entries NEVER match.
pub(crate) fn resolve_typed_wndproc(p: usize) -> Option<TypedWndProc> {
    match p {
        WNDPROC_HANDLE_DEF_WINDOW_W => return Some(defproc::DefWindowProcW),
        WNDPROC_HANDLE_DEF_WINDOW_A => return Some(defproc::DefWindowProcA),
        WNDPROC_HANDLE_DEF_DLG_W => return Some(dialog::DefDlgProcW),
        WNDPROC_HANDLE_DEF_DLG_A => return Some(dialog::DefDlgProcA),
        WNDPROC_HANDLE_BUTTON => return Some(controls::button_wndproc),
        WNDPROC_HANDLE_EDIT => return Some(controls::edit_wndproc),
        WNDPROC_HANDLE_DEFAULT_CTRL => return Some(controls::default_control_wndproc),
        WNDPROC_HANDLE_STATIC => return Some(controls::static_wndproc),
        _ => {}
    }
    if p >= WNDPROC_HANDLE_DYNAMIC_BASE && (p >> 16) == 0xFFFF {
        let idx = p - WNDPROC_HANDLE_DYNAMIC_BASE;
        let reg = TYPED_HOST_WNDPROCS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&f) = reg.get(idx) {
            return Some(f);
        }
        return None;
    }
    if let Some(f) = crate::ntdll::native_user::typed_client_proc(p) {
        return Some(f);
    }
    if let Some(thunks) = user32_defproc_thunks() {
        for (va, f) in thunks {
            if va != 0 && va == p {
                return Some(f);
            }
        }
    }
    // Only the synthetic installer DLL's typed DLGPROC qualifies. Real
    // guest DLL exports go through normal guest code validation.
    if p != 0 && !is_validated_guest_wndproc_target(p) {
        let loader = crate::try_loader()?;
        let module = loader.get_module_handle(Some("odbccp32.dll"))?;
        if loader.is_builtin_module(module)
            && loader.get_proc_address(module, crate::ProcName::Name("SelectTransDlg")) == Some(p)
        {
            return Some(crate::misc::odbccp32::SelectTransDlg);
        }
    }
    None
}

/// True strictly if `p` points to validated executable guest code (an executable section of
/// a real mapped guest PE image, or committed executable guest `VirtualAlloc`/`MapViewOfFile`
/// memory — excluding synthetic builtins, host `__TEXT`, and non-executable pages).
#[inline]
pub(crate) fn is_validated_guest_wndproc_target(p: usize) -> bool {
    if p == 0 {
        return false;
    }
    crate::try_loader().is_some_and(|l| l.is_guest_pe_code(p))
        || crate::kernel32::memory::is_guest_exec_vm_addr(p)
}

/// Dispatch a `WNDPROC` target for `CallWindowProcW/A` and `window::call_window_proc`.
///
/// Enforces strict separation between typed internal host `WNDPROC`s and validated guest code:
/// 1. Explicitly authorized typed internal `WNDPROC` (opaque `0xFFFFxxxx` handle or `user32.dll`
///    `DefWindowProcW/A` / `DefDlgProcW/A` thunk) -> invoked directly with typed `WNDPROC` ABI.
/// 2. Validated executable guest code target when a guest translator dispatcher is active ->
///    invoked via `crate::call_guest8`.
/// 3. Anything else (arbitrary host `__TEXT`, raw host fn pointers, non-`WNDPROC` Win32/COM
///    thunks, non-executable guest memory, or guest code without a guest dispatcher) -> rejected
///    BEFORE invocation with `ERROR_INVALID_PARAMETER`.
pub(crate) unsafe fn dispatch_wndproc(
    p: usize,
    hwnd: crate::types::HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if p == 0 {
        return 0;
    }
    if let Some(value) = controls::wow::control(p, hwnd, msg, wparam, lparam) {
        return value;
    }
    if let Some(f) = resolve_typed_wndproc(p) {
        return f(hwnd, msg, wparam, lparam);
    }
    if crate::has_guest_dispatcher() && is_validated_guest_wndproc_target(p) {
        return crate::call_guest8(
            p,
            hwnd as u64,
            msg as u64,
            wparam as u64,
            lparam as u64,
            0,
            0,
            0,
            0,
        ) as LRESULT;
    }
    log::warn!("user32: CallWindowProc rejected unauthorized target {p:#x}");
    set_error(e::INVALID_PARAMETER);
    0
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RECT {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn offset(&self, dx: i32, dy: i32) -> RECT {
        RECT::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }
    pub fn intersect(&self, o: &RECT) -> Option<RECT> {
        let r = RECT::new(self.left.max(o.left), self.top.max(o.top), self.right.min(o.right), self.bottom.min(o.bottom));
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

/// `MSG` (48 bytes on x64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MSG {
    pub hwnd: usize,
    pub message: u32,
    pub wparam: WPARAM,
    pub lparam: LPARAM,
    pub time: u32,
    pub pt: POINT,
    pub l_private: u32,
}
const _: () = assert!(std::mem::size_of::<MSG>() == 48);

pub fn make_long(lo: i32, hi: i32) -> isize {
    ((lo as u32 & 0xFFFF) | ((hi as u32 & 0xFFFF) << 16)) as i32 as isize
}

/// Window messages used by the implementation.
pub mod wm {
    pub const NULL: u32 = 0x0000;
    pub const CREATE: u32 = 0x0001;
    pub const DESTROY: u32 = 0x0002;
    pub const MOVE: u32 = 0x0003;
    pub const SIZE: u32 = 0x0005;
    pub const ACTIVATE: u32 = 0x0006;
    pub const SETFOCUS: u32 = 0x0007;
    pub const KILLFOCUS: u32 = 0x0008;
    pub const ENABLE: u32 = 0x000A;
    pub const SETTEXT: u32 = 0x000C;
    pub const GETTEXT: u32 = 0x000D;
    pub const GETTEXTLENGTH: u32 = 0x000E;
    pub const PAINT: u32 = 0x000F;
    pub const CLOSE: u32 = 0x0010;
    pub const QUIT: u32 = 0x0012;
    pub const ERASEBKGND: u32 = 0x0014;
    pub const SHOWWINDOW: u32 = 0x0018;
    pub const ACTIVATEAPP: u32 = 0x001C;
    pub const SETCURSOR: u32 = 0x0020;
    pub const MOUSEACTIVATE: u32 = 0x0021;
    pub const GETMINMAXINFO: u32 = 0x0024;
    pub const NEXTDLGCTL: u32 = 0x0028;
    pub const VKEYTOITEM: u32 = 0x002E;
    pub const CHARTOITEM: u32 = 0x002F;
    pub const SETFONT: u32 = 0x0030;
    pub const GETFONT: u32 = 0x0031;
    pub const QUERYDRAGICON: u32 = 0x0037;
    pub const COMPAREITEM: u32 = 0x0039;
    pub const WINDOWPOSCHANGING: u32 = 0x0046;
    pub const WINDOWPOSCHANGED: u32 = 0x0047;
    pub const DISPLAYCHANGE: u32 = 0x007E;
    pub const GETICON: u32 = 0x007F;
    pub const SETICON: u32 = 0x0080;
    pub const NCCREATE: u32 = 0x0081;
    pub const NCDESTROY: u32 = 0x0082;
    pub const NCCALCSIZE: u32 = 0x0083;
    pub const NCHITTEST: u32 = 0x0084;
    pub const NCPAINT: u32 = 0x0085;
    pub const NCACTIVATE: u32 = 0x0086;
    pub const GETDLGCODE: u32 = 0x0087;
    pub const EM_GETSEL: u32 = 0x00B0;
    pub const EM_SETSEL: u32 = 0x00B1;
    pub const EM_SCROLLCARET: u32 = 0x00B7;
    pub const EM_GETMODIFY: u32 = 0x00B8;
    pub const EM_SETMODIFY: u32 = 0x00B9;
    pub const EM_GETLINECOUNT: u32 = 0x00BA;
    pub const EM_LINEINDEX: u32 = 0x00BB;
    pub const EM_LINELENGTH: u32 = 0x00C1;
    pub const EM_REPLACESEL: u32 = 0x00C2;
    pub const EM_GETLINE: u32 = 0x00C4;
    pub const EM_LIMITTEXT: u32 = 0x00C5;
    pub const EM_SETPASSWORDCHAR: u32 = 0x00CC;
    pub const EM_SETREADONLY: u32 = 0x00CF;
    pub const EM_GETPASSWORDCHAR: u32 = 0x00D2;
    pub const EM_GETLIMITTEXT: u32 = 0x00D5;
    pub const BM_GETCHECK: u32 = 0x00F0;
    pub const BM_SETCHECK: u32 = 0x00F1;
    pub const BM_GETSTATE: u32 = 0x00F2;
    pub const BM_SETSTATE: u32 = 0x00F3;
    pub const BM_SETSTYLE: u32 = 0x00F4;
    pub const BM_CLICK: u32 = 0x00F5;
    pub const BM_GETIMAGE: u32 = 0x00F6;
    pub const BM_SETIMAGE: u32 = 0x00F7;
    pub const INPUT_DEVICE_CHANGE: u32 = 0x00FE;
    pub const INPUT: u32 = 0x00FF;
    pub const KEYDOWN: u32 = 0x0100;
    pub const KEYUP: u32 = 0x0101;
    pub const CHAR: u32 = 0x0102;
    pub const DEADCHAR: u32 = 0x0103;
    pub const SYSKEYDOWN: u32 = 0x0104;
    pub const SYSKEYUP: u32 = 0x0105;
    pub const SYSCHAR: u32 = 0x0106;
    pub const INITDIALOG: u32 = 0x0110;
    pub const COMMAND: u32 = 0x0111;
    pub const SYSCOMMAND: u32 = 0x0112;
    pub const TIMER: u32 = 0x0113;
    pub const CTLCOLORMSGBOX: u32 = 0x0132;
    pub const CTLCOLORSTATIC: u32 = 0x0138;
    pub const STM_SETICON: u32 = 0x0170;
    pub const STM_GETICON: u32 = 0x0171;
    pub const STM_SETIMAGE: u32 = 0x0172;
    pub const STM_GETIMAGE: u32 = 0x0173;
    pub const MOUSEMOVE: u32 = 0x0200;
    pub const LBUTTONDOWN: u32 = 0x0201;
    pub const LBUTTONUP: u32 = 0x0202;
    pub const LBUTTONDBLCLK: u32 = 0x0203;
    pub const RBUTTONDOWN: u32 = 0x0204;
    pub const RBUTTONUP: u32 = 0x0205;
    pub const RBUTTONDBLCLK: u32 = 0x0206;
    pub const MBUTTONDOWN: u32 = 0x0207;
    pub const MBUTTONUP: u32 = 0x0208;
    pub const MBUTTONDBLCLK: u32 = 0x0209;
    pub const MOUSEWHEEL: u32 = 0x020A;
    pub const XBUTTONDOWN: u32 = 0x020B;
    pub const XBUTTONUP: u32 = 0x020C;
    pub const XBUTTONDBLCLK: u32 = 0x020D;
    pub const MOUSEHWHEEL: u32 = 0x020E;
    pub const MOUSEFIRST: u32 = 0x0200;
    pub const MOUSELAST: u32 = 0x020E;
    pub const KEYFIRST: u32 = 0x0100;
    pub const KEYLAST: u32 = 0x0109;
    pub const CAPTURECHANGED: u32 = 0x0215;
    pub const POWERBROADCAST: u32 = 0x0218;
    pub const DEVICECHANGE: u32 = 0x0219;
    pub const ENTERSIZEMOVE: u32 = 0x0231;
    pub const EXITSIZEMOVE: u32 = 0x0232;
    pub const DPICHANGED: u32 = 0x02E0;
    pub const HOTKEY: u32 = 0x0312;
    pub const TOOLTIPDISMISS: u32 = 0x0345;
    pub const USER: u32 = 0x0400;
    pub const APP: u32 = 0x8000;
}

/// Window styles.
pub mod ws {
    pub const POPUP: u32 = 0x8000_0000;
    pub const CHILD: u32 = 0x4000_0000;
    pub const MINIMIZE: u32 = 0x2000_0000;
    pub const VISIBLE: u32 = 0x1000_0000;
    pub const DISABLED: u32 = 0x0800_0000;
    pub const MAXIMIZE: u32 = 0x0100_0000;
    pub const CAPTION: u32 = 0x00C0_0000;
    pub const BORDER: u32 = 0x0080_0000;
    pub const DLGFRAME: u32 = 0x0040_0000;
    pub const VSCROLL: u32 = 0x0020_0000;
    pub const HSCROLL: u32 = 0x0010_0000;
    pub const SYSMENU: u32 = 0x0008_0000;
    pub const THICKFRAME: u32 = 0x0004_0000;
    pub const MINIMIZEBOX: u32 = 0x0002_0000;
    pub const MAXIMIZEBOX: u32 = 0x0001_0000;
    pub const GROUP: u32 = 0x0002_0000;
    pub const TABSTOP: u32 = 0x0001_0000;
    pub const EX_DLGMODALFRAME: u32 = 0x0000_0001;
    pub const EX_TOPMOST: u32 = 0x0000_0008;
    pub const EX_TOOLWINDOW: u32 = 0x0000_0080;
    pub const EX_CLIENTEDGE: u32 = 0x0000_0200;
    pub const EX_STATICEDGE: u32 = 0x0002_0000;
    pub const EX_NOACTIVATE: u32 = 0x0800_0000;
}

/// Errors used by user32.
pub mod e {
    pub const INVALID_DATA: u32 = 13;
    pub const NOACCESS: u32 = 998;
    pub const INVALID_FLAGS: u32 = 1004;
    pub const INVALID_WINDOW_HANDLE: u32 = 1400;
    pub const CANNOT_FIND_WND_CLASS: u32 = 1407;
    pub const CLASS_ALREADY_EXISTS: u32 = 1410;
    pub const CLASS_DOES_NOT_EXIST: u32 = 1411;
    pub const CLASS_HAS_WINDOWS: u32 = 1412;
    pub const CONTROL_ID_NOT_FOUND: u32 = 1421;
    pub const INVALID_THREAD_ID: u32 = 1444;
    pub const WINDOW_OF_OTHER_THREAD: u32 = 1408;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const INVALID_INDEX: u32 = 1413;
    pub const INVALID_MONITOR_HANDLE: u32 = 1461;
    pub const NOT_SUPPORTED: u32 = 50;
    pub const CALL_NOT_IMPLEMENTED: u32 = 120;
    pub const RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
    pub const RESOURCE_NAME_NOT_FOUND: u32 = 1814;
    pub const TIMEOUT: u32 = 1460;
    pub const INVALID_CURSOR_HANDLE: u32 = 1402;
    pub const HOTKEY_ALREADY_REGISTERED: u32 = 1409;
    pub const HOTKEY_NOT_REGISTERED: u32 = 1419;
    pub const REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;
}

pub(crate) fn set_error(code: u32) {
    // The AppKit main thread has no TEB (touching it would adopt the thread
    // and write the gs slots).
    if crate::macos::is_main_thread() {
        return;
    }
    crate::teb::set_last_error(code);
}

/// Milliseconds since boot, as `GetTickCount` / `MSG::time`. Safe to call on
/// the AppKit main thread (no TEB access).
pub fn tick_ms() -> u32 {
    (crate::kernel32::time::interrupt_time_100ns() / 10_000) as u32
}

/// `IS_INTRESOURCE`.
pub fn is_int_resource(p: *const u16) -> bool {
    (p as usize) >> 16 == 0
}
