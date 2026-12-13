// Ported from Wine 11.23 dlls/twinapi.appcore/ (LGPL-2.1-or-later)
//! twinapi.appcore.dll: WinRT activation factories for `EasClientDeviceInformation`,
//! `AnalyticsInfo`, `AdvertisingManager`, `ApplicationView`, `CoreApplication`, and
//! `DataTransferManager`, plus all 127 Wine 11.23 `twinapi.appcore.spec` exports.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

const RC_EAS_DEVICE_INFO: &str =
    "Windows.Security.ExchangeActiveSyncProvisioning.EasClientDeviceInformation";
const RC_ANALYTICS_INFO: &str = "Windows.System.Profile.AnalyticsInfo";
const RC_ANALYTICS_VERSION_INFO: &str = "Windows.System.Profile.AnalyticsVersionInfo";
const RC_ADVERTISING_MANAGER: &str = "Windows.System.UserProfile.AdvertisingManager";
const RC_APPLICATION_VIEW: &str = "Windows.UI.ViewManagement.ApplicationView";
const RC_CORE_APPLICATION: &str = "Windows.ApplicationModel.Core.CoreApplication";
const RC_DATA_TRANSFER_MANAGER: &str = "Windows.ApplicationModel.DataTransfer.DataTransferManager";

// Exact WinRT IIDs from Wine 11.23 IDLs
pub(crate) const IID_IEasClientDeviceInformation: Guid =
    guid("54dfd981-1968-4ca3-b958-e595d16505eb");
pub(crate) const IID_IAnalyticsInfoStatics: Guid = guid("1d5ee066-188d-5ba9-4387-acaeb0e7e305");
pub(crate) const IID_IAnalyticsVersionInfo: Guid = guid("926130b8-9955-4c74-bdc1-7cd0decf9b03");
pub(crate) const IID_IAdvertisingManagerStatics: Guid =
    guid("add3468c-a273-48cb-b346-3544522d5581");
pub(crate) const IID_IApplicationViewStatics: Guid = guid("010a6306-c433-44e5-a9f2-bd84d4030a95");
pub(crate) const IID_IApplicationViewStatics2: Guid = guid("af338ae5-cf64-423c-85e5-f3e72448fb23");
pub(crate) const IID_IApplicationView: Guid = guid("d222d519-4361-451e-96c4-60f4f9742db0");
pub(crate) const IID_ICoreApplication: Guid = guid("0aacf7a4-5e1d-49df-8034-fb6a68bc5ed1");
pub(crate) const IID_IDataTransferManagerStatics: Guid =
    guid("a9da01aa-e00e-4cfe-aa44-2dd932dca3d8");
pub(crate) const IID_IDataTransferManagerInterop: Guid =
    guid("3a3dcd6c-3eab-43dc-bcde-45671ce800c8");
pub(crate) const IID_IDataTransferManager: Guid = guid("a5caee9b-8708-49d1-8d36-67d25a8da00c");

// Deterministic non-PII device ID
const DETERMINISTIC_DEVICE_GUID: Guid = guid("7a4f2c91-5e83-4b10-9c2d-41a8e6b305d2");

// Windows 10 22H2 (10.0.19045.0) packed into 4x16-bit big-endian segments per Wine analytics_info.c
const WINDOWS_10_22H2_VERSION: u64 = (10u64 << 48) | (0u64 << 32) | (19045u64 << 16);

extern "win64" fn win32_call_not_implemented() -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

extern "win64" fn validate_system_shutdown_not_impl() -> HRESULT {
    E_NOTIMPL
}

pub static ORDINALS: &[(u16, &str)] = &[];

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "ValidateSystemShutdown",
        ptr: crate::Ptr(validate_system_shutdown_not_impl as *const ()),
    },
    crate::Export { name: "BiActivateWorkItemForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeApplicationStateForPackageName", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeApplicationStateForPackageNameForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeApplicationStateForPsmKey", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeApplicationStateForPsmKeyForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeSessionState", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiChangeUserState", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiEnumerateWorkItemsForPackageNameAndUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiGetActiveBackgroundTasksEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiGetActiveBackgroundTasksEventForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiGetCancellationTimeoutInMs", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiIsApplicationTerminateSensitive", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiIsApplicationTerminateSensitiveForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiNotifyNewSession", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiNotifyNewSessionComplete", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiNotifyNewUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPlmFreeMemory", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtActivateDeferredWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtActivateInBackground", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtActivateInBackgroundEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtActivateWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtAssociateActivationProxy", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtAssociateApplicationEntryPoint", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtAssociateApplicationExtensionClass", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtCancelWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtCancelWorkItemEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtCreateEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtCreateEventForApp", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtCreateEventForPackageName", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtDeleteEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtDisableWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtDisassociateWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtDisassociateWorkItemEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtEnableWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtEnumerateBrokeredEvents", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtEnumerateBrokeredEventsEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtEnumerateWorkItemsForPackageName", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtEnumerateWorkItemsForPackageNameEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtFreeMemory", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtGetStatusStateNameFromBrokerEventId", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQueryBrokerEventId", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQueryBrokeredEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQuerySystemStateBroadcastChannels", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQueryWorkItem", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQueryWorkItemEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtQueryWorkItemStatusStateName", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtSignalEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtSignalEventEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtSignalMultipleEvents", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtSignalTriggerEvent", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiPtSignalTriggerEventEx", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiQueryWorkItemForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiResetActiveSessionForPackage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiResetActiveUserForPackage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiSetActiveSessionForPackage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiSetActiveUserForPackage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiTerminateApplicationHost", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiTerminateApplicationHost2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiTerminateApplicationHostForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiUpdateBackgroundAccessApplicationsForUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "BiUpdateLockScreenApplications", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmApplyTaskCompletion", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmBlockAppStateChangeCompletion", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmDisconnect", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmGetSessionInfo", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmInitializeExtension", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmIsProcessInApplication", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmIsProcessInApplication2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationInformation", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationInformation2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationInterferenceCount", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationInterferenceCount2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationList", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationList2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationProperties", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationProperties2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationProperties3", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationPropertiesByUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationResourceUsage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationResourceUsage2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryApplicationResourceUsageForTimer", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryCurrentAppState", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryMaxMemoryUsage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryMaxMemoryUsage2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryMemoryUsage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryMemoryUsage2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryMemoryUsageByUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryProcessList", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryProcessList2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQuerySharedCommitByUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryTaskCompletionInformation", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmQueryTaskCompletionInformation2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterAppPriorityNotification", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterAppStateChangeNotification", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterApplicationNotification", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterApplicationNotification2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterDynamicProcess", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterKeyNotification", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmRegisterManagerType", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmResetMaxMemoryUsage", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmResetMaxMemoryUsage2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmResetMaxMemoryUsageByUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationPriority", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationPriority2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationProperties", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationProperties2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationProperties3", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationPropertiesByUser", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationState", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmSetApplicationState2", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmShutdownApplication", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmTimerCleanup", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmTimerElapsedResourceTimeGet", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmTimerInitialize", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmTimerRemainingResourceTimeGet", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmTimerStart", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmUnblockAppStateChangeCompletion", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmUnregisterAppStateChangeNotification", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
    crate::Export { name: "PsmWaitForAppResume", ptr: crate::Ptr(win32_call_not_implemented as *const ()) },
];

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

struct EventRegistry {
    next_token: AtomicI64,
    handlers: Mutex<HashMap<i64, usize>>,
}

impl EventRegistry {
    fn new() -> Self {
        Self { next_token: AtomicI64::new(1), handlers: Mutex::new(HashMap::new()) }
    }
    unsafe fn add(&self, handler: *mut c_void, out_token: *mut i64) -> HRESULT {
        if out_token.is_null() {
            return E_POINTER;
        }
        if handler.is_null() {
            return E_INVALIDARG;
        }
        com_call_add_ref(handler);
        let tok = self.next_token.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self.handlers.lock().unwrap();
            guard.insert(tok, handler as usize);
        }
        std::ptr::write_unaligned(out_token, tok);
        S_OK
    }
    unsafe fn remove(&self, token: i64) -> HRESULT {
        let removed = {
            let mut guard = self.handlers.lock().unwrap();
            guard.remove(&token)
        };
        if let Some(p) = removed {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
        S_OK
    }
}

impl Drop for EventRegistry {
    fn drop(&mut self) {
        let mut to_release = Vec::new();
        if let Ok(mut guard) = self.handlers.lock() {
            for (_, v) in guard.drain() {
                if v != 0 {
                    to_release.push(v as *mut c_void);
                }
            }
        }
        for p in to_release {
            unsafe { com_call_release(p) };
        }
    }
}

// ============================================================================
// 1. EasClientDeviceInformation
// ============================================================================

struct EasInfoData;
static EAS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
static EAS_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static EAS_FAC_SINGLETON: OnceLock<usize> = OnceLock::new();

unsafe extern "win64" fn eas_qi(
    this: *mut ComObj<EasInfoData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IInspectable, IID_IAgileObject, IID_IEasClientDeviceInformation],
    )
}
unsafe extern "win64" fn eas_iids(
    _this: *mut ComObj<EasInfoData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IEasClientDeviceInformation])
}
unsafe extern "win64" fn eas_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_EAS_DEVICE_INFO)
}
unsafe extern "win64" fn eas_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn eas_get_id(_this: *mut ComObj<EasInfoData>, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, DETERMINISTIC_DEVICE_GUID);
    S_OK
}
unsafe extern "win64" fn eas_get_os(_this: *mut ComObj<EasInfoData>, out: *mut usize) -> HRESULT {
    write_hstring(out, "WINDOWS")
}
unsafe extern "win64" fn eas_get_friendly_name(
    _this: *mut ComObj<EasInfoData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "AppleSiliconPC")
}
unsafe extern "win64" fn eas_get_manufacturer(
    _this: *mut ComObj<EasInfoData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Apple")
}
unsafe extern "win64" fn eas_get_product_name(
    _this: *mut ComObj<EasInfoData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Apple Silicon")
}
unsafe extern "win64" fn eas_get_sku(_this: *mut ComObj<EasInfoData>, out: *mut usize) -> HRESULT {
    write_hstring(out, "APPLESILICON0001")
}

unsafe fn create_eas_device_info() -> *mut c_void {
    let vtbl = register_vtable_once(&EAS_VTBL, || {
        [
            eas_qi as *const () as usize,
            com_add_ref::<EasInfoData> as *const () as usize,
            com_release::<EasInfoData> as *const () as usize,
            eas_iids as *const () as usize,
            eas_name as *const () as usize,
            eas_trust as *const () as usize,
            eas_get_id as *const () as usize,
            eas_get_os as *const () as usize,
            eas_get_friendly_name as *const () as usize,
            eas_get_manufacturer as *const () as usize,
            eas_get_product_name as *const () as usize,
            eas_get_sku as *const () as usize,
        ]
    });
    ComObj::new(vtbl, EasInfoData) as *mut c_void
}

struct EasFacData;
unsafe extern "win64" fn eas_fac_qi(
    this: *mut ComObj<EasFacData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IActivationFactory])
}
unsafe extern "win64" fn eas_fac_rel(this: *mut ComObj<EasFacData>) -> u32 {
    (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1).max(1)
}
unsafe extern "win64" fn eas_fac_iids(
    _this: *mut ComObj<EasFacData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory])
}
unsafe extern "win64" fn eas_fac_activate(
    _this: *mut ComObj<EasFacData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_eas_device_info());
    S_OK
}

fn eas_factory() -> *mut c_void {
    *EAS_FAC_SINGLETON.get_or_init(|| {
        let v = register_vtable_once(&EAS_FAC_VTBL, || {
            [
                eas_fac_qi as *const () as usize,
                com_add_ref::<EasFacData> as *const () as usize,
                eas_fac_rel as *const () as usize,
                eas_fac_iids as *const () as usize,
                eas_name as *const () as usize,
                eas_trust as *const () as usize,
                eas_fac_activate as *const () as usize,
            ]
        });
        ComObj::new(v, EasFacData) as usize
    }) as *mut c_void
}

// ============================================================================
// 2. AnalyticsInfo (IAnalyticsInfoStatics + IAnalyticsVersionInfo)
// ============================================================================

struct AnalyticsVerData;
static ANALYTICS_VER_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn avi_qi(
    this: *mut ComObj<AnalyticsVerData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IAnalyticsVersionInfo])
}
unsafe extern "win64" fn avi_iids(
    _this: *mut ComObj<AnalyticsVerData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IAnalyticsVersionInfo])
}
unsafe extern "win64" fn avi_name(_this: *mut ComObj<AnalyticsVerData>, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_ANALYTICS_VERSION_INFO)
}
unsafe extern "win64" fn avi_get_device_family(
    _this: *mut ComObj<AnalyticsVerData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Windows.Desktop")
}
unsafe extern "win64" fn avi_get_device_family_version(
    _this: *mut ComObj<AnalyticsVerData>,
    out: *mut usize,
) -> HRESULT {
    let ver = WINDOWS_10_22H2_VERSION.to_string();
    write_hstring(out, &ver)
}

unsafe fn create_analytics_version_info() -> *mut c_void {
    let vtbl = register_vtable_once(&ANALYTICS_VER_VTBL, || {
        [
            avi_qi as *const () as usize,
            com_add_ref::<AnalyticsVerData> as *const () as usize,
            com_release::<AnalyticsVerData> as *const () as usize,
            avi_iids as *const () as usize,
            avi_name as *const () as usize,
            eas_trust as *const () as usize,
            avi_get_device_family as *const () as usize,
            avi_get_device_family_version as *const () as usize,
        ]
    });
    ComObj::new(vtbl, AnalyticsVerData) as *mut c_void
}

#[repr(C)]
struct AnalyticsFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static AI_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static AI_STAT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static AI_SINGLETON: OnceLock<usize> = OnceLock::new();

impl AnalyticsFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IAnalyticsInfoStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn aif_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AnalyticsFactoryObj::qi_impl(AnalyticsFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn aif_fac_ar(this: *mut c_void) -> u32 {
    (*AnalyticsFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn aif_fac_rel(this: *mut c_void) -> u32 {
    (*AnalyticsFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn aif_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AnalyticsFactoryObj::qi_impl(AnalyticsFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn aif_stat_ar(this: *mut c_void) -> u32 {
    (*AnalyticsFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn aif_stat_rel(this: *mut c_void) -> u32 {
    (*AnalyticsFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn aif_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IAnalyticsInfoStatics])
}
unsafe extern "win64" fn aif_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_ANALYTICS_INFO)
}
unsafe extern "win64" fn aif_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn aif_get_version_info(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_analytics_version_info());
    S_OK
}
unsafe extern "win64" fn aif_get_device_form(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Desktop")
}

fn analytics_factory() -> *mut c_void {
    *AI_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&AI_FAC_VTBL, || {
            [
                aif_fac_qi as *const () as usize,
                aif_fac_ar as *const () as usize,
                aif_fac_rel as *const () as usize,
                aif_iids as *const () as usize,
                aif_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&AI_STAT_VTBL, || {
            [
                aif_stat_qi as *const () as usize,
                aif_stat_ar as *const () as usize,
                aif_stat_rel as *const () as usize,
                aif_iids as *const () as usize,
                aif_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_get_version_info as *const () as usize,
                aif_get_device_form as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AnalyticsFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// 3. AdvertisingManager (IAdvertisingManagerStatics)
// ============================================================================

#[repr(C)]
struct AdvFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static ADV_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static ADV_STAT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static ADV_SINGLETON: OnceLock<usize> = OnceLock::new();

impl AdvFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IAdvertisingManagerStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn adv_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AdvFactoryObj::qi_impl(AdvFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn adv_fac_ar(this: *mut c_void) -> u32 {
    (*AdvFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn adv_fac_rel(this: *mut c_void) -> u32 {
    (*AdvFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn adv_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AdvFactoryObj::qi_impl(AdvFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn adv_stat_ar(this: *mut c_void) -> u32 {
    (*AdvFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn adv_stat_rel(this: *mut c_void) -> u32 {
    (*AdvFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn adv_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IAdvertisingManagerStatics])
}
unsafe extern "win64" fn adv_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_ADVERTISING_MANAGER)
}
unsafe extern "win64" fn adv_get_id(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "")
}

fn advertising_factory() -> *mut c_void {
    *ADV_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&ADV_FAC_VTBL, || {
            [
                adv_fac_qi as *const () as usize,
                adv_fac_ar as *const () as usize,
                adv_fac_rel as *const () as usize,
                adv_iids as *const () as usize,
                adv_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&ADV_STAT_VTBL, || {
            [
                adv_stat_qi as *const () as usize,
                adv_stat_ar as *const () as usize,
                adv_stat_rel as *const () as usize,
                adv_iids as *const () as usize,
                adv_name as *const () as usize,
                eas_trust as *const () as usize,
                adv_get_id as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AdvFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// 4. ApplicationView (IApplicationView + Statics + Statics2)
// ============================================================================

struct AppViewData {
    title: Mutex<String>,
    screen_capture_enabled: AtomicBool,
    events: EventRegistry,
}

static APP_VIEW_VTBL: OnceLock<[usize; 18]> = OnceLock::new();

unsafe extern "win64" fn av_qi(
    this: *mut ComObj<AppViewData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IApplicationView])
}
unsafe extern "win64" fn av_iids(
    _this: *mut ComObj<AppViewData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IApplicationView])
}
unsafe extern "win64" fn av_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_APPLICATION_VIEW)
}
unsafe extern "win64" fn av_get_orientation(
    _this: *mut ComObj<AppViewData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn av_bool_false(_this: *mut ComObj<AppViewData>, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn av_get_capture(this: *mut ComObj<AppViewData>, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        u8::from(ComObj::inner(this).screen_capture_enabled.load(Ordering::Relaxed)),
    );
    S_OK
}
unsafe extern "win64" fn av_put_capture(this: *mut ComObj<AppViewData>, val: u8) -> HRESULT {
    ComObj::inner(this).screen_capture_enabled.store(val != 0, Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn av_put_title(this: *mut ComObj<AppViewData>, val: usize) -> HRESULT {
    *ComObj::inner(this).title.lock().unwrap() = hstring_to_rust(val);
    S_OK
}
unsafe extern "win64" fn av_get_title(
    this: *mut ComObj<AppViewData>,
    out: *mut usize,
) -> HRESULT {
    let title = ComObj::inner(this).title.lock().unwrap().clone();
    write_hstring(out, &title)
}
unsafe extern "win64" fn av_get_id(_this: *mut ComObj<AppViewData>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn av_add_consolidated(
    this: *mut ComObj<AppViewData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn av_remove_consolidated(
    this: *mut ComObj<AppViewData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}

unsafe fn create_application_view() -> *mut c_void {
    let vtbl = register_vtable_once(&APP_VIEW_VTBL, || {
        [
            av_qi as *const () as usize,
            com_add_ref::<AppViewData> as *const () as usize,
            com_release::<AppViewData> as *const () as usize,
            av_iids as *const () as usize,
            av_name as *const () as usize,
            eas_trust as *const () as usize,
            av_get_orientation as *const () as usize,
            av_bool_false as *const () as usize,
            av_bool_false as *const () as usize,
            av_bool_false as *const () as usize,
            av_bool_false as *const () as usize,
            av_get_capture as *const () as usize,
            av_put_capture as *const () as usize,
            av_put_title as *const () as usize,
            av_get_title as *const () as usize,
            av_get_id as *const () as usize,
            av_add_consolidated as *const () as usize,
            av_remove_consolidated as *const () as usize,
        ]
    });
    ComObj::new(
        vtbl,
        AppViewData {
            title: Mutex::new(String::new()),
            screen_capture_enabled: AtomicBool::new(true),
            events: EventRegistry::new(),
        },
    ) as *mut c_void
}

#[repr(C)]
struct AppViewFactoryObj {
    vtbl_fac: *const usize,
    vtbl_s1: *const usize,
    vtbl_s2: *const usize,
    refcount: AtomicU32,
    terminate_on_close: AtomicBool,
}

static AVF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static AVF_S1_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static AVF_S2_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static AVF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl AppViewFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IApplicationViewStatics {
            std::ptr::addr_of_mut!((*this).vtbl_s1) as *mut c_void
        } else if iid == IID_IApplicationViewStatics2 {
            std::ptr::addr_of_mut!((*this).vtbl_s2) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! avf_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            AppViewFactoryObj::qi_impl(AppViewFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*AppViewFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed)
                + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*AppViewFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
avf_iunk!(0, avf_fac_qi, avf_fac_ar, avf_fac_rel);
avf_iunk!(1, avf_s1_qi, avf_s1_ar, avf_s1_rel);
avf_iunk!(2, avf_s2_qi, avf_s2_ar, avf_s2_rel);

unsafe extern "win64" fn avf_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_IApplicationViewStatics, IID_IApplicationViewStatics2],
    )
}
unsafe extern "win64" fn avf_get_value(_this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn avf_try_unsnap(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn avf_get_for_current_view(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_application_view());
    S_OK
}
unsafe extern "win64" fn avf_get_terminate(this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let val = (*AppViewFactoryObj::from_slot(this, 2)).terminate_on_close.load(Ordering::Relaxed);
    std::ptr::write_unaligned(out, u8::from(val));
    S_OK
}
unsafe extern "win64" fn avf_put_terminate(this: *mut c_void, val: u8) -> HRESULT {
    (*AppViewFactoryObj::from_slot(this, 2))
        .terminate_on_close
        .store(val != 0, Ordering::Relaxed);
    S_OK
}

fn app_view_factory() -> *mut c_void {
    *AVF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&AVF_FAC_VTBL, || {
            [
                avf_fac_qi as *const () as usize,
                avf_fac_ar as *const () as usize,
                avf_fac_rel as *const () as usize,
                avf_iids as *const () as usize,
                av_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_activate as *const () as usize,
            ]
        });
        let vs1 = register_vtable_once(&AVF_S1_VTBL, || {
            [
                avf_s1_qi as *const () as usize,
                avf_s1_ar as *const () as usize,
                avf_s1_rel as *const () as usize,
                avf_iids as *const () as usize,
                av_name as *const () as usize,
                eas_trust as *const () as usize,
                avf_get_value as *const () as usize,
                avf_try_unsnap as *const () as usize,
            ]
        });
        let vs2 = register_vtable_once(&AVF_S2_VTBL, || {
            [
                avf_s2_qi as *const () as usize,
                avf_s2_ar as *const () as usize,
                avf_s2_rel as *const () as usize,
                avf_iids as *const () as usize,
                av_name as *const () as usize,
                eas_trust as *const () as usize,
                avf_get_for_current_view as *const () as usize,
                avf_get_terminate as *const () as usize,
                avf_put_terminate as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AppViewFactoryObj {
            vtbl_fac: vf,
            vtbl_s1: vs1,
            vtbl_s2: vs2,
            refcount: AtomicU32::new(1),
            terminate_on_close: AtomicBool::new(true),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// 5. CoreApplication (ICoreApplication)
// ============================================================================

pub(super) mod unhandled;

#[repr(C)]
struct CoreAppFactoryObj {
    vtbl_fac: *const usize,
    vtbl_app: *const usize,
    vtbl_errors: *const usize,
    refcount: AtomicU32,
    events: EventRegistry,
}

static CA_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CA_APP_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static CA_SINGLETON: OnceLock<usize> = OnceLock::new();

impl CoreAppFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == unhandled::IID_EVENTS {
            std::ptr::addr_of_mut!((*this).vtbl_errors) as *mut c_void
        } else if iid == IID_ICoreApplication {
            std::ptr::addr_of_mut!((*this).vtbl_app) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn ca_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CoreAppFactoryObj::qi_impl(CoreAppFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn ca_fac_ar(this: *mut c_void) -> u32 {
    (*CoreAppFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ca_fac_rel(this: *mut c_void) -> u32 {
    (*CoreAppFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn ca_app_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CoreAppFactoryObj::qi_impl(CoreAppFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn ca_app_ar(this: *mut c_void) -> u32 {
    (*CoreAppFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ca_app_rel(this: *mut c_void) -> u32 {
    (*CoreAppFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn ca_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_ICoreApplication, unhandled::IID_EVENTS])
}
unsafe extern "win64" fn ca_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_CORE_APPLICATION)
}
unsafe extern "win64" fn ca_get_id(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "App")
}
unsafe extern "win64" fn ca_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*CoreAppFactoryObj::from_slot(this, 1)).events.add(handler, token)
}
unsafe extern "win64" fn ca_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*CoreAppFactoryObj::from_slot(this, 1)).events.remove(token)
}
unsafe extern "win64" fn ca_not_impl_out(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ca_not_impl_arg(_this: *mut c_void, _arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn core_application_factory() -> *mut c_void {
    *CA_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&CA_FAC_VTBL, || {
            [
                ca_fac_qi as *const () as usize,
                ca_fac_ar as *const () as usize,
                ca_fac_rel as *const () as usize,
                ca_iids as *const () as usize,
                ca_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_activate as *const () as usize,
            ]
        });
        let va = register_vtable_once(&CA_APP_VTBL, || {
            [
                ca_app_qi as *const () as usize,
                ca_app_ar as *const () as usize,
                ca_app_rel as *const () as usize,
                ca_iids as *const () as usize,
                ca_name as *const () as usize,
                eas_trust as *const () as usize,
                ca_get_id as *const () as usize,
                ca_add_event as *const () as usize,
                ca_remove_event as *const () as usize,
                ca_add_event as *const () as usize,
                ca_remove_event as *const () as usize,
                ca_not_impl_out as *const () as usize,
                ca_not_impl_out as *const () as usize,
                ca_not_impl_arg as *const () as usize,
                ca_not_impl_arg as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(CoreAppFactoryObj {
            vtbl_fac: vf,
            vtbl_app: va,
            vtbl_errors: unhandled::vtable(),
            refcount: AtomicU32::new(1),
            events: EventRegistry::new(),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// 6. DataTransferManager (IDataTransferManager + Statics + Interop : IUnknown)
// ============================================================================

struct DataTransferData {
    events: EventRegistry,
}

static DTM_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn dtm_qi(
    this: *mut ComObj<DataTransferData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IDataTransferManager])
}
unsafe extern "win64" fn dtm_iids(
    _this: *mut ComObj<DataTransferData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IDataTransferManager])
}
unsafe extern "win64" fn dtm_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_DATA_TRANSFER_MANAGER)
}
unsafe extern "win64" fn dtm_add_event(
    this: *mut ComObj<DataTransferData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn dtm_remove_event(
    this: *mut ComObj<DataTransferData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}

unsafe fn create_data_transfer_manager() -> *mut c_void {
    let vtbl = register_vtable_once(&DTM_VTBL, || {
        [
            dtm_qi as *const () as usize,
            com_add_ref::<DataTransferData> as *const () as usize,
            com_release::<DataTransferData> as *const () as usize,
            dtm_iids as *const () as usize,
            dtm_name as *const () as usize,
            eas_trust as *const () as usize,
            dtm_add_event as *const () as usize,
            dtm_remove_event as *const () as usize,
            dtm_add_event as *const () as usize,
            dtm_remove_event as *const () as usize,
        ]
    });
    ComObj::new(vtbl, DataTransferData { events: EventRegistry::new() }) as *mut c_void
}

#[repr(C)]
struct DtmFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    vtbl_interop: *const usize, // inherits IUnknown (NOT IInspectable!)
    refcount: AtomicU32,
}

static DTMF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DTMF_STAT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static DTMF_INT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static DTMF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl DtmFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IDataTransferManagerStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else if iid == IID_IDataTransferManagerInterop {
            std::ptr::addr_of_mut!((*this).vtbl_interop) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! dtmf_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            DtmFactoryObj::qi_impl(DtmFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*DtmFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*DtmFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
dtmf_iunk!(0, dtmf_fac_qi, dtmf_fac_ar, dtmf_fac_rel);
dtmf_iunk!(1, dtmf_stat_qi, dtmf_stat_ar, dtmf_stat_rel);
dtmf_iunk!(2, dtmf_int_qi, dtmf_int_ar, dtmf_int_rel);

unsafe extern "win64" fn dtmf_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_IDataTransferManagerStatics, IID_IDataTransferManagerInterop],
    )
}
unsafe extern "win64" fn dtmf_show_share_ui(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn dtmf_get_for_current_view(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_data_transfer_manager());
    S_OK
}
unsafe extern "win64" fn dtmf_get_for_window(
    _this: *mut c_void,
    _hwnd: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let mgr = create_data_transfer_manager();
    let hr = com_call_qi(mgr, &iid, ppv);
    com_call_release(mgr);
    hr
}
unsafe extern "win64" fn dtmf_show_share_ui_for_window(_this: *mut c_void, _hwnd: usize) -> HRESULT {
    E_NOTIMPL
}

fn data_transfer_factory() -> *mut c_void {
    *DTMF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&DTMF_FAC_VTBL, || {
            [
                dtmf_fac_qi as *const () as usize,
                dtmf_fac_ar as *const () as usize,
                dtmf_fac_rel as *const () as usize,
                dtmf_iids as *const () as usize,
                dtm_name as *const () as usize,
                eas_trust as *const () as usize,
                aif_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&DTMF_STAT_VTBL, || {
            [
                dtmf_stat_qi as *const () as usize,
                dtmf_stat_ar as *const () as usize,
                dtmf_stat_rel as *const () as usize,
                dtmf_iids as *const () as usize,
                dtm_name as *const () as usize,
                eas_trust as *const () as usize,
                dtmf_show_share_ui as *const () as usize,
                dtmf_get_for_current_view as *const () as usize,
            ]
        });
        // IDataTransferManagerInterop inherits directly from IUnknown (slots 3 and 4)
        let vi = register_vtable_once(&DTMF_INT_VTBL, || {
            [
                dtmf_int_qi as *const () as usize,
                dtmf_int_ar as *const () as usize,
                dtmf_int_rel as *const () as usize,
                dtmf_get_for_window as *const () as usize,
                dtmf_show_share_ui_for_window as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(DtmFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            vtbl_interop: vi,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_EAS_DEVICE_INFO => Some(com_call_qi(eas_factory(), riid, ppv)),
        RC_ANALYTICS_INFO => Some(com_call_qi(analytics_factory(), riid, ppv)),
        RC_ADVERTISING_MANAGER => Some(com_call_qi(advertising_factory(), riid, ppv)),
        RC_APPLICATION_VIEW => Some(com_call_qi(app_view_factory(), riid, ppv)),
        RC_CORE_APPLICATION => Some(com_call_qi(core_application_factory(), riid, ppv)),
        RC_DATA_TRANSFER_MANAGER => Some(com_call_qi(data_transfer_factory(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 twinapi.appcore.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn RegisterAppConstrainedChangeNotification(
    _routine: *mut c_void,
    _context: *mut c_void,
    reg: *mut *mut c_void,
) -> u32 {
    write_null_out(reg);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn RegisterAppStateChangeNotification(
    _routine: *mut c_void,
    _context: *mut c_void,
    reg: *mut *mut c_void,
) -> u32 {
    write_null_out(reg);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn UnregisterAppConstrainedChangeNotification(_reg: *mut c_void) {}

pub unsafe extern "win64" fn UnregisterAppStateChangeNotification(_reg: *mut c_void) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn analytics_info_and_eas_device_info() {
        unsafe {
            let cls = rust_to_hstring(RC_ANALYTICS_INFO).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);
            let mut stat = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IAnalyticsInfoStatics, &mut stat), S_OK);
            let mut vi = std::ptr::null_mut();
            assert_eq!(com_call_slot(stat, 6, &mut vi as *mut _ as u64, 0, 0), S_OK);

            let mut family = 0usize;
            assert_eq!(com_call_slot(vi, 6, &mut family as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(family), "Windows.Desktop");
            WindowsDeleteString(family);

            let mut ver = 0usize;
            assert_eq!(com_call_slot(vi, 7, &mut ver as *mut _ as u64, 0, 0), S_OK);
            let ver_num: u64 = hstring_to_rust(ver).parse().unwrap();
            assert_eq!(ver_num, WINDOWS_10_22H2_VERSION);
            WindowsDeleteString(ver);

            com_call_release(vi);
            com_call_release(stat);
            com_call_release(fac);

            let ecls = rust_to_hstring(RC_EAS_DEVICE_INFO).unwrap();
            let mut efac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(ecls, &mut efac), S_OK);
            WindowsDeleteString(ecls);
            let mut info = std::ptr::null_mut();
            assert_eq!(com_call_slot(efac, 6, &mut info as *mut _ as u64, 0, 0), S_OK);

            let mut id = Guid::ZERO;
            assert_eq!(com_call_slot(info, 6, &mut id as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(id, DETERMINISTIC_DEVICE_GUID);

            let mut os = 0usize;
            assert_eq!(com_call_slot(info, 7, &mut os as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(os), "WINDOWS");
            WindowsDeleteString(os);

            com_call_release(info);
            com_call_release(efac);
        }
    }

    #[test]
    fn application_view_title_and_data_transfer_interop() {
        unsafe {
            let cls = rust_to_hstring(RC_APPLICATION_VIEW).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);
            let mut s2 = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IApplicationViewStatics2, &mut s2), S_OK);
            let mut view = std::ptr::null_mut();
            assert_eq!(com_call_slot(s2, 6, &mut view as *mut _ as u64, 0, 0), S_OK);

            let t = rust_to_hstring("Game Window").unwrap();
            assert_eq!(com_call_slot(view, 13, t as u64, 0, 0), S_OK);
            WindowsDeleteString(t);
            let mut got = 0usize;
            assert_eq!(com_call_slot(view, 14, &mut got as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(got), "Game Window");
            WindowsDeleteString(got);

            com_call_release(view);
            com_call_release(s2);
            com_call_release(fac);

            let dcls = rust_to_hstring(RC_DATA_TRANSFER_MANAGER).unwrap();
            let mut dfac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(dcls, &mut dfac), S_OK);
            WindowsDeleteString(dcls);
            let mut interop = std::ptr::null_mut();
            assert_eq!(com_call_qi(dfac, &IID_IDataTransferManagerInterop, &mut interop), S_OK);
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    interop,
                    3,
                    0x2000,
                    &IID_IDataTransferManager as *const Guid as u64,
                    &mut mgr as *mut _ as u64,
                ),
                S_OK
            );
            assert!(!mgr.is_null());
            com_call_release(mgr);
            com_call_release(interop);
            com_call_release(dfac);
        }
    }

    #[test]
    fn advertising_core_app_and_exports_table() {
        unsafe {
            let acls = rust_to_hstring(RC_ADVERTISING_MANAGER).unwrap();
            let mut afac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(acls, &mut afac), S_OK);
            WindowsDeleteString(acls);
            let mut astat = std::ptr::null_mut();
            assert_eq!(com_call_qi(afac, &IID_IAdvertisingManagerStatics, &mut astat), S_OK);
            let mut aid = 0usize;
            assert_eq!(com_call_slot(astat, 6, &mut aid as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(aid), "");
            WindowsDeleteString(aid);
            com_call_release(astat);
            com_call_release(afac);

            let mut reg = 1usize as *mut c_void;
            assert_eq!(
                RegisterAppStateChangeNotification(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut reg
                ),
                ERROR_CALL_NOT_IMPLEMENTED
            );
            assert!(reg.is_null());
        }

        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "twinapi_appcore.dll")
            .expect("twinapi_appcore.dll missing");
        assert_eq!(dll.exports.len(), 127);
        for sym in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "RegisterAppConstrainedChangeNotification",
            "RegisterAppStateChangeNotification",
            "UnregisterAppConstrainedChangeNotification",
            "UnregisterAppStateChangeNotification",
            "ValidateSystemShutdown",
            "BiActivateWorkItemForUser",
            "PsmWaitForAppResume",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
