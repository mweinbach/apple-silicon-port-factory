//! Core shell services and the implementations shared with shlwapi and shell32.
//!
//! Adapted from Wine 12.0-rc2, dlls/shcore/main.c and dlls/shcore/shcore.spec.
//! Copyright 2002 Jon Griffiths and 2016 Sebastian Lackner.
//! Adapted portions are LGPL-2.1-or-later.

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable_once, Guid, IID_IUnknown,
};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::strings::{read_ansi_bytes_z, read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use crate::{Export, Ptr};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

mod counters;
pub(super) use counters::SHGlobalCounterGetValue;
mod compatibility;
mod private;
pub(super) use private::IsNotifySuspended;
use private::ScaleRelativePixelsForDevice;
crate::win64_bridge!(fn ScaleRelativePixelsForDevice(i32, f32) -> i32);
mod policies;
pub(crate) use policies::library_policy_enabled;
mod features;
pub use features::{GetFeatureEnabledState, RecordFeatureUsage, SubscribeFeatureStateChangeNotification};
// @exports GetFeatureEnabledState RecordFeatureUsage SubscribeFeatureStateChangeNotification

mod scales;
mod factory137;
pub use factory137::DllGetClassObject;
pub(crate) use factory137::reserve_guest_file_open;
// @exports DllGetClassObject
pub(crate) use scales::display_scales_changed;
pub use scales::{
    GetDpiForShellUIComponent, RegisterScaleChangeEvent, RegisterScaleChangeNotifications,
    RevokeScaleChangeNotifications, UnregisterScaleChangeEvent,
};
// @exports GetDpiForShellUIComponent RegisterScaleChangeEvent RegisterScaleChangeNotifications
// @exports RevokeScaleChangeNotifications UnregisterScaleChangeEvent

mod stream_text;
pub use stream_text::{IStream_ReadStr, IStream_WriteStr};
// @exports IStream_ReadStr IStream_WriteStr

mod files;
pub(super) use files::is_file_stream_table;
pub(super) use files::ModeToCreateFileFlags;
pub use files::{SHCreateStreamOnFileA, SHCreateStreamOnFileEx, SHCreateStreamOnFileW};
// @exports SHCreateStreamOnFileA SHCreateStreamOnFileEx SHCreateStreamOnFileW

mod helpers;

mod registry_policy;
pub use registry_policy::SHRegGetValueFromHKCUHKLM;
// @exports SHRegGetValueFromHKCUHKLM

mod registry;
pub use registry::{
    SHCopyKeyA, SHCopyKeyW, SHDeleteEmptyKeyA, SHDeleteEmptyKeyW, SHDeleteKeyA, SHDeleteKeyW,
    SHDeleteValueA, SHDeleteValueW, SHEnumKeyExA, SHEnumKeyExW, SHEnumValueA, SHEnumValueW,
    SHGetValueA, SHGetValueW, SHOpenRegStream2A, SHOpenRegStream2W, SHOpenRegStreamA,
    SHOpenRegStreamW, SHQueryInfoKeyA, SHQueryInfoKeyW, SHQueryValueExA, SHQueryValueExW,
    SHRegDuplicateHKey, SHRegGetIntW, SHRegGetPathA, SHRegGetPathW, SHRegGetValueA, SHRegGetValueW,
    SHRegSetPathA, SHRegSetPathW, SHSetValueA, SHSetValueW,
};
// @exports SHCopyKeyA SHCopyKeyW SHDeleteEmptyKeyA SHDeleteEmptyKeyW SHDeleteKeyA SHDeleteKeyW
// @exports SHDeleteValueA SHDeleteValueW SHEnumKeyExA SHEnumKeyExW SHEnumValueA SHEnumValueW
// @exports SHGetValueA SHGetValueW SHOpenRegStream2A SHOpenRegStream2W SHOpenRegStreamA
// @exports SHOpenRegStreamW SHQueryInfoKeyA SHQueryInfoKeyW SHQueryValueExA SHQueryValueExW
// @exports SHRegDuplicateHKey SHRegGetIntW SHRegGetPathA SHRegGetPathW SHRegGetValueA
// @exports SHRegGetValueW SHRegSetPathA SHRegSetPathW SHSetValueA SHSetValueW

mod winrt;
pub use winrt::{
    CreateRandomAccessStreamOnFile, CreateRandomAccessStreamOverStream,
    CreateStreamOverRandomAccessStream, DllGetActivationFactory,
};
// @exports CreateRandomAccessStreamOnFile CreateRandomAccessStreamOverStream CreateStreamOverRandomAccessStream DllGetActivationFactory

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "#1"),
    (100, "#100"),
    (101, "#101"),
    (102, "#102"),
    (103, "#103"),
    (104, "#104"),
    (105, "#105"),
    (106, "#106"),
    (107, "#107"),
    (108, "#108"),
    (109, "#109"),
    (110, "#110"),
    (111, "#111"),
    (115, "#115"),
    (116, "#116"),
    (117, "#117"),
    (120, "#120"),
    (121, "#121"),
    (122, "SHRegGetValueFromHKCUHKLM"),
    (123, "#123"),
    (124, "#124"),
    (125, "#125"),
    (126, "#126"),
    (127, "#127"),
    (130, "#130"),
    (131, "#131"),
    (132, "#132"),
    (133, "#133"),
    (140, "#140"),
    (141, "#141"),
    (142, "#142"),
    (143, "#143"),
    (144, "#144"),
    (145, "#145"),
    (150, "#150"),
    (151, "#151"),
    (152, "#152"),
    (153, "#153"),
    (160, "#160"),
    (161, "#161"),
    (162, "#162"),
    (170, "#170"),
    (171, "#171"),
    (172, "#172"),
    (173, "#173"),
    (174, "#174"),
    (175, "#175"),
    (181, "#181"),
    (182, "#182"),
    (183, "#183"),
    (184, "#184"),
    (185, "#185"),
    (186, "#186"),
    (187, "#187"),
    (188, "#188"),
    (189, "#189"),
    (190, "#190"),
    (191, "#191"),
    (192, "#192"),
    (193, "#193"),
    (200, "#200"),
    (220, "#220"),
    (222, "#222"),
    (223, "#223"),
    (224, "#224"),
    (225, "#225"),
    (226, "#226"),
    (227, "#227"),
    (228, "#228"),
    (229, "#229"),
    (230, "#230"),
    (231, "#231"),
    (232, "#232"),
    (233, "#233"),
    (234, "#234"),
    (240, "#240"),
    (241, "#241"),
    (242, "#242"),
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
    (260, "#260"),
    (261, "#261"),
    (270, "#270"),
    (280, "#280"),
    (281, "#281"),
    (282, "#282"),
    (283, "#283"),
    (284, "#284"),
    (290, "#290"),
    (291, "#291"),
    (292, "#292"),
];

mod streams54;
mod placeholder415;
mod scale54;
pub(crate) mod scale157;

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1", ptr: crate::Ptr(streams54::SHCreateReadOnlySharedMemoryStream as *const ()) },
    crate::Export { name: "#100", ptr: crate::Ptr(streams54::SHManagedCreateStreamOnFile as *const ()) },
    crate::Export { name: "#101", ptr: crate::Ptr(streams54::SHManagedCreateFile as *const ()) },
    crate::Export { name: "#105", ptr: crate::Ptr(streams54::CreateTempStreamName as *const ()) },
    crate::Export { name: "#111", ptr: crate::Ptr(streams54::CreateWritableSharedMemoryStream as *const ()) },
    crate::Export { name: "#115", ptr: crate::Ptr(streams54::CreateRandomAccessStreamOnFileWithOptions as *const ()) },
    crate::Export { name: "#116", ptr: crate::Ptr(streams54::RandomAccessStreamCopyAsync as *const ()) },
    crate::Export { name: "#117", ptr: crate::Ptr(placeholder415::CreateRandomAccessStreamOnPlaceholderFile as *const ()) },
    crate::Export { name: "#189", ptr: crate::Ptr(factory137::SHCreateOplockProvider as *const ()) },
    crate::Export { name: "#225", ptr: crate::Ptr(scale157::CanOverrideScaleFactor as *const ()) },
    crate::Export { name: "#226", ptr: crate::Ptr(scale157::GetScalingOverride as *const ()) },
    crate::Export { name: "#227", ptr: crate::Ptr(factory137::RegisterScaleChangeSink as *const ()) },
    crate::Export { name: "#228", ptr: crate::Ptr(scale54::SetDesignModeScaleFactor as *const ()) },
    crate::Export { name: "#240", ptr: crate::Ptr(scale54::RegisterScaleChangeSinkForWindow as *const ()) },
    crate::Export { name: "#245", ptr: crate::Ptr(scale54::RegisterScaleChangeNotificationsForWindow as *const ()) },
    crate::Export { name: "#246", ptr: crate::Ptr(scale54::RevokeScaleChangeNotificationsForWindow as *const ()) },
    crate::Export { name: "#249", ptr: crate::Ptr(scale54::UpdateScalingInfoCache as *const ()) },
    crate::Export { name: "#250", ptr: crate::Ptr(scale54::RegisterCurrentWindowChangeListener as *const ()) },
    crate::Export { name: "#251", ptr: crate::Ptr(scale54::RegisterWindowMonitorChangeListener as *const ()) },
    crate::Export { name: "#252", ptr: crate::Ptr(scale54::UnregisterCurrentWindowChangeListener as *const ()) },
    crate::Export { name: "#253", ptr: crate::Ptr(scale54::UnregisterWindowMonitorChangeListener as *const ()) },
    crate::Export { name: "#254", ptr: crate::Ptr(scale54::AddCurrentWindowCandidate as *const ()) },
    crate::Export { name: "#255", ptr: crate::Ptr(scale54::GetCurrentWindow as *const ()) },
    crate::Export { name: "#270", ptr: crate::Ptr(streams54::SHCreateMemoryStreamOnSharedBuffer as *const ()) },
    Export { name: "#102", ptr: Ptr(super::shlwapi::SHIsEmptyStream as *const ()) },
    Export { name: "#103", ptr: Ptr(super::shlwapi::MapWin32ErrorToSTG as *const ()) },
    Export { name: "#104", ptr: Ptr(files::ModeToCreateFileFlags as *const ()) },
    Export { name: "#106", ptr: Ptr(helpers::StreamCopyTo as *const ()) },
    Export { name: "#107", ptr: Ptr(stream_text::IStream_ReadStrLong as *const ()) },
    Export { name: "#108", ptr: Ptr(stream_text::IStream_WriteStrLong as *const ()) },
    Export { name: "#109", ptr: Ptr(helpers::SHCreateStreamOnModuleResourceW as *const ()) },
    Export { name: "#110", ptr: Ptr(helpers::SHCreateStreamOnDllResourceW as *const ()) },
    Export { name: "#120", ptr: Ptr(super::shlwapi::SHRegGetCLSIDKeyW as *const ()) },
    Export { name: "#121", ptr: Ptr(registry_policy::SHRegSetValue as *const ()) },
    Export { name: "#123", ptr: Ptr(registry_policy::SHRegGetBoolValueFromHKCUHKLM as *const ()) },
    Export { name: "#124", ptr: Ptr(super::shlwapi::SHGetValueGoodBootA as *const ()) },
    Export { name: "#125", ptr: Ptr(super::shlwapi::SHGetValueGoodBootW as *const ()) },
    Export { name: "#126", ptr: Ptr(super::shlwapi::SHLoadRegUIStringW as *const ()) },
    Export { name: "#127", ptr: Ptr(super::shlwapi::QuerySourceCreateFromKeyEx as *const ()) },
    Export { name: "#130", ptr: Ptr(counters::SHGlobalCounterGetValue as *const ()) },
    Export { name: "#131", ptr: Ptr(counters::SHGlobalCounterIncrement as *const ()) },
    Export { name: "#132", ptr: Ptr(counters::SHGlobalCounterDecrement as *const ()) },
    Export { name: "#133", ptr: Ptr(counters::SHGlobalCounterSetValue as *const ()) },
    Export { name: "#140", ptr: Ptr(super::shlwapi::IUnknown_ProfferService as *const ()) },
    Export { name: "#141", ptr: Ptr(helpers::IUnknown_RemoveBackReferences as *const ()) },
    Export { name: "#142", ptr: Ptr(super::shlwapi::IUnknown_GetClassID as *const ()) },
    Export { name: "#143", ptr: Ptr(super::shlwapi::StrRetToStrW as *const ()) },
    Export { name: "#144", ptr: Ptr(super::shlwapi::StrRetToBSTR as *const ()) },
    Export { name: "#145", ptr: Ptr(super::shlwapi::StrRetToBufW as *const ()) },
    Export { name: "#150", ptr: Ptr(super::shlwapi::SHAnsiToUnicodeCP as *const ()) },
    Export { name: "#151", ptr: Ptr(super::shlwapi::SHUnicodeToAnsiCP as *const ()) },
    Export { name: "#152", ptr: Ptr(helpers::SHUnicodeToAnsiCPAlloc as *const ()) },
    Export { name: "#153", ptr: Ptr(helpers::SHAnsiToUnicodeCPAlloc as *const ()) },
    Export { name: "#160", ptr: Ptr(super::shlwapi::SHWaitForSendMessageThread as *const ()) },
    Export { name: "#161", ptr: Ptr(super::shlwapi::SHWaitForThreadWithWakeMask as *const ()) },
    Export { name: "#162", ptr: Ptr(super::shlwapi::SHQueueUserWorkItem as *const ()) },
    Export { name: "#170", ptr: Ptr(super::shlwapi::PathIsNetworkPathW as *const ()) },
    Export { name: "#171", ptr: Ptr(super::shlwapi::PathIsNetworkPathA as *const ()) },
    Export { name: "#172", ptr: Ptr(super::shlwapi::PathBuildRootW as *const ()) },
    Export { name: "#173", ptr: Ptr(super::shlwapi::PathBuildRootA as *const ()) },
    Export { name: "#174", ptr: Ptr(super::shell32::DriveType as *const ()) },
    Export { name: "#175", ptr: Ptr(super::shell32::IsNetDrive as *const ()) },
    Export { name: "#181", ptr: Ptr(super::shlwapi::SHMapHandle as *const ()) },
    Export { name: "#182", ptr: Ptr(super::shlwapi::SHAllocShared as *const ()) },
    Export { name: "#183", ptr: Ptr(super::shlwapi::SHLockSharedEx as *const ()) },
    Export { name: "#184", ptr: Ptr(super::shlwapi::SHLockShared as *const ()) },
    Export { name: "#185", ptr: Ptr(super::shlwapi::SHGetSizeShared as *const ()) },
    Export { name: "#186", ptr: Ptr(super::shlwapi::SHUnlockShared as *const ()) },
    Export { name: "#187", ptr: Ptr(super::shlwapi::SHFreeShared as *const ()) },
    Export { name: "#188", ptr: Ptr(super::shlwapi::SHCreateWorkerWindowW as *const ()) },
    Export { name: "#190", ptr: Ptr(policies::SHWindowsPolicy as *const ()) },
    Export { name: "#191", ptr: Ptr(policies::SHWindowsPolicyGetValue as *const ()) },
    Export { name: "#192", ptr: Ptr(compatibility::IsAppCompatModeEnabled as *const ()) },
    Export { name: "#193", ptr: Ptr(super::shlwapi::SHGetObjectCompatFlags as *const ()) },
    Export { name: "#200", ptr: Ptr(super::shlwapi::GUIDFromStringW as *const ()) },
    Export { name: "#220", ptr: Ptr(private::GetPhysicalDpiForDevice as *const ()) },
    Export { name: "#222", ptr: Ptr(crate::bridge_entry!(ScaleRelativePixelsForDevice)) },
    Export { name: "#223", ptr: Ptr(private::PhysicalRectFromScaledRect as *const ()) },
    Export { name: "#224", ptr: Ptr(private::ScaleAndMapRelativeRectForDevice as *const ()) },
    Export { name: "#229", ptr: Ptr(private::GetProposedScaleFactorForWindow as *const ()) },
    Export { name: "#230", ptr: Ptr(private::SHSetWindowSubclass as *const ()) },
    Export { name: "#231", ptr: Ptr(private::SHGetWindowSubclassData as *const ()) },
    Export { name: "#232", ptr: Ptr(private::SHRemoveWindowSubclass as *const ()) },
    Export { name: "#233", ptr: Ptr(super::uxtheme::DefSubclassProc as *const ()) },
    Export { name: "#234", ptr: Ptr(super::shlwapi::SHRegisterClassW as *const ()) },
    Export { name: "#241", ptr: Ptr(private::ScaleAndMapRelativeRect as *const ()) },
    Export { name: "#242", ptr: Ptr(private::RelativeRectFromPhysicalRectWithScale as *const ()) },
    Export { name: "#244", ptr: Ptr(private::GetScaleFactorForWindow as *const ()) },
    Export { name: "#247", ptr: Ptr(private::GetOverrideScaleFactorForWindow as *const ()) },
    Export { name: "#248", ptr: Ptr(private::GetSystemScaleFactorForWindow as *const ()) },
    Export { name: "#260", ptr: Ptr(private::PhysicalRectFromRelativeRectWithScales as *const ()) },
    Export { name: "#261", ptr: Ptr(private::RelativeRectFromPhysicalRectWithScales as *const ()) },
    Export { name: "#280", ptr: Ptr(compatibility::create_directory_helper as *const ()) },
    Export { name: "#281", ptr: Ptr(super::shell32::Win32CreateDirectory as *const ()) },
    Export { name: "#282", ptr: Ptr(private::SuspendSHNotify as *const ()) },
    Export { name: "#283", ptr: Ptr(private::ResumeSHNotify as *const ()) },
    Export { name: "#284", ptr: Ptr(IsNotifySuspended as *const ()) },
    Export { name: "#290", ptr: Ptr(super::shell32::SHCreateDirectoryExW as *const ()) },
    Export { name: "#291", ptr: Ptr(super::shell32::SHCreateDirectoryExA as *const ()) },
    Export { name: "#292", ptr: Ptr(super::shell32::SHCreateDirectory as *const ()) },
    Export { name: "CommandLineToArgvW", ptr: Ptr(super::shell32::CommandLineToArgvW as *const ()) },
    Export { name: "GetCurrentProcessExplicitAppUserModelID", ptr: Ptr(super::shell32::GetCurrentProcessExplicitAppUserModelID as *const ()) },
    Export { name: "GetDpiForMonitor", ptr: Ptr(crate::user32::misc::GetDpiForMonitor as *const ()) },
    Export { name: "GetProcessDpiAwareness", ptr: Ptr(crate::user32::misc::GetProcessDpiAwareness as *const ()) },
    Export { name: "SetCurrentProcessExplicitAppUserModelID", ptr: Ptr(super::shell32::SetCurrentProcessExplicitAppUserModelID as *const ()) },
    Export { name: "SetProcessDpiAwareness", ptr: Ptr(crate::user32::misc::SetProcessDpiAwareness as *const ()) },
    Export { name: "SHCreateMemStream", ptr: Ptr(super::shlwapi::SHCreateMemStream as *const ()) },
];

// Feature selectors are defined by shlwapi.h. Query the same advertised
// workstation version, edition and suite as kernel32. Desktop NT version
// checks do not by themselves imply server SKUs, domain or terminal sessions.
pub unsafe extern "win64" fn IsOS(feature: u32) -> i32 {
    use crate::kernel32::sysinfo::{GetProductInfo, GetVersionExW, OSVERSIONINFOEXW};
    let mut os: OSVERSIONINFOEXW = std::mem::zeroed();
    os.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOEXW>() as u32;
    if GetVersionExW(&mut os) == 0 {
        return 0;
    }
    let nt = os.dwPlatformId == 2;
    let version = (os.dwMajorVersion, os.dwMinorVersion);
    let workstation = nt && os.wProductType == 1;
    let server = nt && matches!(os.wProductType, 2 | 3);
    let suite = |mask| os.wSuiteMask & mask != 0;
    let result = match feature {
        0x01 => nt,
        0x03 => nt && version >= (4, 0),
        0x04 | 0x07 => nt && version >= (5, 0),
        0x08 => workstation && version == (5, 0),
        0x09 => server && version == (5, 0),
        0x0a => server && version == (5, 0) && suite(2),
        0x0b => server && version == (5, 0) && suite(0x80),
        0x0c => server && version == (5, 0) && suite(0x10),
        0x0d => suite(0x40),
        0x0e => crate::user32::misc::GetSystemMetrics(0x1000) != 0, // SM_REMOTESESSION
        0x12 => nt && version >= (5, 1),
        0x13 => workstation && suite(0x200), // VER_SUITE_PERSONAL
        0x14 => {
            let mut product = 0;
            workstation
                && GetProductInfo(version.0, version.1, 0, 0, &mut product) != 0
                && product == 0x30 // PRODUCT_PROFESSIONAL
        }
        0x15 => server && suite(0x80),
        0x16 => server && suite(2),
        0x17 | 0x1d => server,
        0x18 => server && suite(0x10),
        0x19 => workstation && suite(0x100),
        0x1e => {
            let mut wow = 0;
            crate::kernel32::process::IsWow64Process(
                crate::kernel32::process::GetCurrentProcess(),
                &mut wow,
            ) != 0
                && wow != 0
        }
        0x1f => server && suite(0x400),
        0x20 => server && suite(0x21),
        0x21 => crate::user32::misc::GetSystemMetrics(86) != 0, // SM_TABLETPC
        0x23 => crate::user32::misc::GetSystemMetrics(87) != 0, // SM_MEDIACENTER
        0x25 => nt && version >= (6, 0),
        _ => false,
    };
    i32::from(result)
}

// DEVICE_SCALE_FACTOR is a discrete enum. Resolve intermediate monitor DPI to
// the nearest value without rounding the DPI-derived percentage twice.
fn scale_for_dpi(dpi: u32) -> i32 {
    const SCALES: [i32; 16] = [
        100, 120, 125, 140, 150, 160, 175, 180, 200, 225, 250, 300, 350, 400, 450, 500,
    ];
    SCALES
        .into_iter()
        .min_by_key(|&factor| (factor as i64 * 96 - dpi as i64 * 100).abs())
        .unwrap()
}

pub unsafe extern "win64" fn GetScaleFactorForDevice(_device_type: i32) -> i32 {
    // Both desktop and immersive presentations use the same primary display.
    scale_for_dpi(crate::user32::monitor::primary_dpi())
}

pub unsafe extern "win64" fn GetScaleFactorForMonitor(monitor: usize, scale: *mut i32) -> HRESULT {
    if scale.is_null() {
        return E_POINTER;
    }
    // The Windows contract requires a usable scale even on monitor failure.
    if let Some(dpi) = crate::user32::monitor::dpi_for_monitor(monitor) {
        scale.write_unaligned(scale_for_dpi(dpi));
        S_OK
    } else {
        scale.write_unaligned(GetScaleFactorForDevice(0));
        E_INVALIDARG
    }
}

unsafe fn stream_transfer(
    stream: *mut c_void,
    slot: usize,
    buf: *const c_void,
    size: u32,
) -> HRESULT {
    if size != 0 && buf.is_null() {
        return E_POINTER;
    }
    let mut done = 0u32;
    let hr = com_call_slot(
        stream,
        slot,
        buf as u64,
        size as u64,
        &mut done as *mut u32 as u64,
    );
    if hr >= 0 && done != size {
        E_FAIL
    } else {
        hr
    }
}

/// Microsoft SDK shlwapi.h IStream_Copy. Wine 12 shcore.spec has the
/// name only. Delegate to IStream::CopyTo so the stream can handle a clone
/// or overlapping cursors. Retrying on failure could duplicate data because
/// neither cursor has a defined position after a failed CopyTo.
pub unsafe extern "win64" fn IStream_Copy(
    source: *mut c_void,
    target: *mut c_void,
    bytes: u32,
) -> HRESULT {
    use super::shell32::accessible;
    for (object, slot) in [(source, 7), (target, 4)] {
        let table = object.cast::<*const usize>();
        if !accessible(table, 1, false) {
            return E_POINTER;
        }
        let methods = table.read_unaligned();
        if !accessible(methods, slot + 1, false) {
            return E_POINTER;
        }
        if methods.add(slot).read_unaligned() == 0 {
            return crate::types::E_NOTIMPL;
        }
    }
    let mut read = 0u64;
    let mut written = 0u64;
    let want = u64::from(bytes);
    let hr = crate::com::com_call_slot_raw(
        source,
        7,
        &[
            target as u64,
            want,
            &mut read as *mut u64 as u64,
            &mut written as *mut u64 as u64,
        ],
    )
    .unwrap_or(crate::types::E_NOTIMPL as u64) as HRESULT;
    // As for IStream_Read and IStream_Write, do not turn a short
    // successful transfer into success for the caller's requested count.
    if hr < 0 {
        hr
    } else if read != want || written != want {
        E_FAIL
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn IStream_Read(
    stream: *mut c_void,
    dst: *mut c_void,
    size: u32,
) -> HRESULT {
    stream_transfer(stream, 3, dst, size)
}

pub unsafe extern "win64" fn IStream_Write(
    stream: *mut c_void,
    src: *const c_void,
    size: u32,
) -> HRESULT {
    stream_transfer(stream, 4, src, size)
}

pub unsafe extern "win64" fn IStream_Reset(stream: *mut c_void) -> HRESULT {
    com_call_slot(stream, 5, 0, 0, 0) // Seek(0, STREAM_SEEK_SET, NULL)
}

pub unsafe extern "win64" fn IStream_Size(stream: *mut c_void, size: *mut u64) -> HRESULT {
    // Win64 STATSTG is 80 bytes. STATFLAG_NONAME avoids allocating a name.
    let mut stat = [0u64; 10];
    let hr = com_call_slot(stream, 12, stat.as_mut_ptr() as u64, 1, 0);
    if hr >= 0 && !size.is_null() {
        size.write_unaligned(stat[2]);
    }
    hr
}

const SERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const OBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const INTERNET_SECURITY_MANAGER: Guid = guid("79eac9ee-baf9-11ce-8c82-00aa004ba90b");

unsafe fn interface(obj: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let mut iface = null_mut();
    let hr = com_call_qi(obj, iid, &mut iface);
    if hr < 0 {
        Err(hr)
    } else if iface.is_null() {
        Err(E_NOINTERFACE)
    } else {
        Ok(iface)
    }
}

pub unsafe extern "win64" fn IUnknown_GetSite(
    obj: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() || iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    match interface(obj, &OBJECT_WITH_SITE) {
        Err(hr) => hr,
        Ok(iface) => {
            let hr = com_call_slot(iface, 4, iid as u64, out as u64, 0);
            com_call_release(iface);
            hr
        }
    }
}

pub unsafe extern "win64" fn IUnknown_SetSite(obj: *mut c_void, site: *mut c_void) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    // IObjectWithSite::SetSite and IInternetSecurityManager::SetSecuritySite
    // both take the supplied interface in slot 3.
    match interface(obj, &OBJECT_WITH_SITE).or_else(|_| interface(obj, &INTERNET_SECURITY_MANAGER))
    {
        Err(hr) => hr,
        Ok(iface) => {
            let hr = com_call_slot(iface, 3, site as u64, 0, 0);
            com_call_release(iface);
            hr
        }
    }
}

pub unsafe extern "win64" fn IUnknown_QueryService(
    obj: *mut c_void,
    sid: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_FAIL;
    }
    out.write_unaligned(null_mut());
    if obj.is_null() {
        return E_FAIL;
    }
    match interface(obj, &SERVICE_PROVIDER) {
        Err(hr) => hr,
        Ok(provider) => {
            let hr = com_call_slot(provider, 3, sid as u64, iid as u64, out as u64);
            com_call_release(provider);
            hr
        }
    }
}

// Host atomics require alignment. Serialize unaligned guest slots only across
// the read/modify/write itself, releasing the lock before any COM callback.
pub(in crate::misc) static UNALIGNED: Mutex<()> = Mutex::new(());

unsafe fn exchange_object(dest: *mut *mut c_void, src: *mut c_void) -> *mut c_void {
    if dest.cast::<AtomicPtr<c_void>>().is_aligned() {
        AtomicPtr::from_ptr(dest).swap(src, Ordering::SeqCst)
    } else {
        let _guard = UNALIGNED.lock().unwrap_or_else(|e| e.into_inner());
        let old = dest.read_unaligned();
        dest.write_unaligned(src);
        old
    }
}

pub unsafe extern "win64" fn IUnknown_AtomicRelease(obj: *mut *mut c_void) {
    if !obj.is_null() {
        let old = exchange_object(obj, null_mut());
        if !old.is_null() {
            com_call_release(old);
        }
    }
}

pub unsafe extern "win64" fn IUnknown_Set(dest: *mut *mut c_void, src: *mut c_void) {
    if dest.is_null() {
        return;
    }
    // Acquire first so assigning the last live reference to itself is safe.
    if !src.is_null() {
        com_call_add_ref(src);
    }
    let old = exchange_object(dest, src);
    if !old.is_null() {
        com_call_release(old);
    }
}

#[repr(C)]
struct ThreadRef {
    vtable: *const usize,
    counter: *mut i32,
}

unsafe fn adjust_count(this: *mut ThreadRef, delta: i32) -> u32 {
    let count = (*this).counter;
    let new = if count.cast::<AtomicI32>().is_aligned() {
        AtomicI32::from_ptr(count)
            .fetch_add(delta, Ordering::SeqCst)
            .wrapping_add(delta)
    } else {
        let _guard = UNALIGNED.lock().unwrap_or_else(|e| e.into_inner());
        let result = count.read_unaligned().wrapping_add(delta);
        count.write_unaligned(result);
        result
    };
    new as u32
}

unsafe extern "win64" fn thread_ref_add(this: *mut ThreadRef) -> u32 {
    adjust_count(this, 1)
}

unsafe extern "win64" fn thread_ref_release(this: *mut ThreadRef) -> u32 {
    let refs = adjust_count(this, -1);
    if refs == 0 {
        drop(Box::from_raw(this));
    }
    refs
}

unsafe extern "win64" fn thread_ref_qi(
    this: *mut ThreadRef,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if read_guid(iid) == Some(IID_IUnknown) {
        thread_ref_add(this);
        out.write_unaligned(this.cast());
        S_OK
    } else {
        out.write_unaligned(null_mut());
        E_NOINTERFACE
    }
}

pub unsafe extern "win64" fn SHCreateThreadRef(
    counter: *mut i32,
    out: *mut *mut c_void,
) -> HRESULT {
    static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
    if counter.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let vtable = register_vtable_once(&VTABLE, || {
        [
            thread_ref_qi as *const () as usize,
            thread_ref_add as *const () as usize,
            thread_ref_release as *const () as usize,
        ]
    });
    let obj = Box::new(ThreadRef { vtable, counter });
    counter.write_unaligned(1);
    out.write_unaligned(Box::into_raw(obj).cast());
    S_OK
}

// Both setters publish borrowed pointers. As in Windows the publisher keeps
// the reference alive while registered, and each successful get owns a ref.
thread_local! { static THREAD_REF: Cell<*mut c_void> = const { Cell::new(null_mut()) }; }
static PROCESS_REF: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

unsafe fn get_ref(obj: *mut c_void, out: *mut *mut c_void, empty: HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(obj);
    if obj.is_null() {
        return empty;
    }
    com_call_add_ref(obj);
    S_OK
}

pub unsafe extern "win64" fn SHSetThreadRef(obj: *mut c_void) -> HRESULT {
    THREAD_REF.set(obj);
    S_OK
}

pub unsafe extern "win64" fn SHGetThreadRef(out: *mut *mut c_void) -> HRESULT {
    get_ref(THREAD_REF.get(), out, E_NOINTERFACE)
}

pub unsafe extern "win64" fn SetProcessReference(obj: *mut c_void) {
    PROCESS_REF.store(obj, Ordering::Release);
}

pub unsafe extern "win64" fn GetProcessReference(out: *mut *mut c_void) -> HRESULT {
    get_ref(PROCESS_REF.load(Ordering::Acquire), out, E_FAIL)
}

// A worker can drop its inherited reference early with SHReleaseThreadRef.
// This is distinct from the borrowed pointer it publishes for its children.
thread_local! {
    static INHERITED_REF: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    static INHERITED_PROCESS_REF: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    static WORKER_COM_INIT: Cell<bool> = const { Cell::new(false) };
}

// ExitThread bypasses Rust stack destructors, including in a startup callback.
// Both the return path and the pre-detach hook can run this cleanup.
pub(crate) unsafe fn clear_thread_state() {
    SHReleaseThreadRef();
    let process = INHERITED_PROCESS_REF.replace(null_mut());
    if !process.is_null() {
        com_call_release(process);
    }
    if WORKER_COM_INIT.replace(false) {
        super::ole32::CoUninitialize();
    }
}

pub unsafe extern "win64" fn SHReleaseThreadRef() -> HRESULT {
    let inherited = INHERITED_REF.replace(null_mut());
    if inherited.is_null() {
        return E_NOINTERFACE;
    }
    com_call_release(inherited);
    S_OK
}

pub unsafe extern "win64" fn SHCreateThread(
    proc: usize,
    data: *mut c_void,
    flags: u32,
    callback: usize,
) -> i32 {
    SHCreateThreadWithHandle(proc, data, flags, callback, null_mut())
}

pub unsafe extern "win64" fn SHCreateThreadWithHandle(
    proc: usize,
    data: *mut c_void,
    flags: u32,
    callback: usize,
    handle: *mut crate::types::HANDLE,
) -> i32 {
    use crate::types::err;
    const INSIST: u32 = 1;
    const THREAD: u32 = 2;
    const PROCESS: u32 = 4;
    const STA: u32 = 8;
    const MTA: u32 = 0x1000;
    if !handle.is_null() {
        handle.write_unaligned(null_mut());
    }
    if proc == 0 || flags & (STA | MTA) == STA | MTA {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & !(INSIST | THREAD | PROCESS | STA | MTA) != 0 {
        log::warn!("SHCreateThread: unsupported flags {flags:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForMultipleObjects};
    use crate::types::HANDLE;
    use std::sync::{atomic::AtomicBool, Arc};

    let ready = CreateEventW(null_mut(), 1, 0, std::ptr::null());
    let insist = flags & INSIST != 0 && callback == 0;
    if ready.is_null() {
        if insist {
            crate::call_guest8(proc, data as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        return insist as i32;
    }
    let mut thread_ref = null_mut();
    let mut process_ref = null_mut();
    if flags & THREAD != 0 {
        SHGetThreadRef(&mut thread_ref);
    }
    if flags & PROCESS != 0 {
        GetProcessReference(&mut process_ref);
    }
    let (thread_ref, process_ref, data) = (thread_ref as usize, process_ref as usize, data as u64);
    let release_unclaimed = || {
        if thread_ref != 0 {
            com_call_release(thread_ref as *mut c_void);
        }
        if process_ref != 0 {
            com_call_release(process_ref as *mut c_void);
        }
    };
    // DLL_THREAD_ATTACH may exit the thread before its body takes ownership.
    let claimed = Arc::new(AtomicBool::new(false));
    let claim = Arc::clone(&claimed);
    let signal = ready as usize;
    let body = Box::new(move || {
        INHERITED_REF.set(thread_ref as *mut c_void);
        INHERITED_PROCESS_REF.set(process_ref as *mut c_void);
        claim.store(true, Ordering::Release);
        drop(claim);
        WORKER_COM_INIT.set(
            flags & (STA | MTA) != 0
                && super::ole32::CoInitializeEx(null_mut(), if flags & STA != 0 { 6 } else { 4 })
                    >= 0,
        );
        if callback != 0 {
            crate::call_guest8(callback, data, 0, 0, 0, 0, 0, 0, 0);
        }
        SetEvent(signal as HANDLE);
        let result = crate::call_guest8(proc, data, 0, 0, 0, 0, 0, 0, 0) as u32;
        clear_thread_state();
        result
    });
    let stack = crate::thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed);
    match crate::thread::spawn_with_start_address(body, stack, false, false, proc) {
        Ok(thread) => {
            // ExitThread in the startup callback never returns to signal ready.
            // Wait on both objects, preferring readiness when both are signaled.
            let worker = crate::handles::insert(thread);
            let status = WaitForMultipleObjects(2, [ready, worker].as_ptr(), 0, u32::MAX);
            CloseHandle(ready);
            if status != 0 {
                CloseHandle(worker);
                if status == 1 && !claimed.load(Ordering::Acquire) {
                    release_unclaimed();
                }
                crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
                return 0;
            }
            if handle.is_null() {
                CloseHandle(worker);
            } else {
                handle.write_unaligned(worker);
            }
            1
        }
        Err(_) => {
            CloseHandle(ready);
            if insist {
                crate::call_guest8(proc, data, 0, 0, 0, 0, 0, 0, 0);
            }
            release_unclaimed();
            if !insist {
                crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            insist as i32
        }
    }
}

unsafe fn duplicate_wide(units: &[u16], out: *mut *mut u16) -> HRESULT {
    let dst = super::ole32::CoTaskMemAlloc((units.len() + 1) * 2).cast::<u16>();
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast(), units.len() * 2);
    dst.add(units.len()).write_unaligned(0);
    out.write_unaligned(dst);
    S_OK
}

pub unsafe extern "win64" fn SHStrDupW(src: *const u16, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if src.is_null() {
        return E_INVALIDARG;
    }
    let units = read_wide_units_z(src, DEFAULT_MAX_STR_LEN);
    if units.len() == DEFAULT_MAX_STR_LEN {
        return E_INVALIDARG;
    }
    duplicate_wide(&units, out)
}

pub unsafe extern "win64" fn SHStrDupA(src: *const u8, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if src.is_null() {
        return E_INVALIDARG;
    }
    let bytes = read_ansi_bytes_z(src, DEFAULT_MAX_STR_LEN);
    if bytes.len() == DEFAULT_MAX_STR_LEN {
        return E_INVALIDARG;
    }
    match mb_to_wide(0, 0, &bytes) {
        Ok(units) => duplicate_wide(&units, out),
        Err(_) => E_INVALIDARG,
    }
}

// Lengths include the terminator. A truncated same-encoding copy returns 0,
// while ACP conversion returns the buffer capacity and sets last error.
unsafe fn bounded_copy<T: Copy + Default>(
    input: &[T],
    dst: *mut T,
    capacity: i32,
    converted: bool,
) -> u32 {
    let n = input.len().min(capacity as usize - 1);
    copy_nonoverlapping(
        input.as_ptr().cast::<u8>(),
        dst.cast(),
        n * std::mem::size_of::<T>(),
    );
    dst.add(n).write_unaligned(T::default());
    if n == input.len() {
        (n + 1) as u32
    } else if converted {
        crate::teb::set_last_error(crate::types::err::ERROR_INSUFFICIENT_BUFFER);
        capacity as u32
    } else {
        0
    }
}

pub unsafe extern "win64" fn SHAnsiToAnsi(src: *const u8, dst: *mut u8, capacity: i32) -> u32 {
    if src.is_null() || dst.is_null() || capacity <= 0 {
        return 0;
    }
    let bytes = read_ansi_bytes_z(src, capacity as usize);
    bounded_copy(&bytes, dst, capacity, false)
}

pub unsafe extern "win64" fn SHUnicodeToUnicode(
    src: *const u16,
    dst: *mut u16,
    capacity: i32,
) -> u32 {
    if src.is_null() || dst.is_null() || capacity <= 0 {
        return 0;
    }
    let units = read_wide_units_z(src, capacity as usize);
    bounded_copy(&units, dst, capacity, false)
}

pub unsafe extern "win64" fn SHAnsiToUnicode(src: *const u8, dst: *mut u16, capacity: i32) -> u32 {
    if dst.is_null() || capacity <= 0 {
        return 0;
    }
    let bytes = read_ansi_bytes_z(src, DEFAULT_MAX_STR_LEN);
    match mb_to_wide(0, 0, &bytes) {
        Ok(units) if bytes.len() < DEFAULT_MAX_STR_LEN => bounded_copy(&units, dst, capacity, true),
        _ => {
            dst.write_unaligned(0);
            0
        }
    }
}

pub unsafe extern "win64" fn SHUnicodeToAnsi(src: *const u16, dst: *mut u8, capacity: i32) -> u32 {
    if dst.is_null() || capacity <= 0 {
        return 0;
    }
    let units = read_wide_units_z(src, DEFAULT_MAX_STR_LEN);
    match wide_to_mb(0, 0, &units, None) {
        Ok((bytes, _)) if units.len() < DEFAULT_MAX_STR_LEN => {
            bounded_copy(&bytes, dst, capacity, true)
        }
        _ => {
            dst.write_unaligned(0);
            0
        }
    }
}

#[cfg(test)]
mod tests;
