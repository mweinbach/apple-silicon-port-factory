//! Guest-local Sechost entry points unique to this DLL.
//! Notification filter layout and callback ABI follow Wine 12.0-rc2
//! include/wine/plugplay.idl and dlls/sechost/service.c.
//! Copyright 1995 Sven Verdoolaege, 2005 Mike McCormack, 2007 Rolf Kalbermatter.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::{memory, threadpool};
use crate::Export;
use std::ffi::c_void;

// @exports WaitServiceState NotifyServiceStatusChange I_QueryTagInformation
pub use crate::advapi32::{I_QueryTagInformation, NotifyServiceStatusChange, WaitServiceState};
// @exports I_ScSetServiceBitsA I_ScSetServiceBitsW
pub use crate::advapi32::{I_ScSetServiceBitsA, I_ScSetServiceBitsW};
// @exports CredProtectA CredProtectW CredUnprotectA CredUnprotectW CredIsProtectedA CredIsProtectedW
pub use crate::advapi32::{
    CredProtectA, CredProtectW, CredUnprotectA, CredUnprotectW, CredIsProtectedA, CredIsProtectedW,
};
// @exports CredWriteDomainCredentialsA CredWriteDomainCredentialsW
pub use crate::advapi32::{CredWriteDomainCredentialsA, CredWriteDomainCredentialsW};
// @exports CredFindBestCredentialA CredFindBestCredentialW CredGetTargetInfoA CredGetTargetInfoW
pub use crate::advapi32::{
    CredFindBestCredentialA, CredFindBestCredentialW, CredGetTargetInfoA, CredGetTargetInfoW,
};

pub(crate) mod audit_catalog;
// @exports AuditEnumerateCategories AuditEnumerateSubCategories AuditFree
// @exports AuditLookupCategoryNameW AuditLookupSubCategoryNameW
pub use self::audit_catalog::{
    AuditEnumerateCategories, AuditEnumerateSubCategories, AuditFree, AuditLookupCategoryNameW,
    AuditLookupSubCategoryNameW,
};

pub(crate) mod audit_policy;
// @exports AuditComputeEffectivePolicyBySid AuditEnumeratePerUserPolicy AuditQueryGlobalSaclW
// @exports AuditQueryPerUserPolicy AuditQuerySecurity AuditQuerySystemPolicy
// @exports AuditSetGlobalSaclW AuditSetPerUserPolicy AuditSetSecurity AuditSetSystemPolicy
pub use self::audit_policy::{
    AuditComputeEffectivePolicyBySid, AuditEnumeratePerUserPolicy, AuditQueryGlobalSaclW,
    AuditQueryPerUserPolicy, AuditQuerySecurity, AuditQuerySystemPolicy, AuditSetGlobalSaclW,
    AuditSetPerUserPolicy, AuditSetSecurity, AuditSetSystemPolicy,
};

mod retail50;
mod account543;
// @exports LsaLookupUserAccountType
pub use account543::LsaLookupUserAccountType;
mod parse514;
// @exports CredParseUserNameWithType
pub use parse514::CredParseUserNameWithType;
mod convert515;
// @exports CredpConvertTargetInfo CredpConvertCredential CredpConvertOneCredentialSize
pub use convert515::{CredpConvertCredential, CredpConvertOneCredentialSize, CredpConvertTargetInfo};
mod caps376;
// @exports CapabilityCheck CapabilityCheckForSingleSessionSku
pub use caps376::{CapabilityCheck, CapabilityCheckForSingleSessionSku};
mod sc54;
mod id71;
mod svc110;
mod event124;
pub(crate) use event124::should_forward_low_resources;
pub use event124::{EtwQueryRealtimeConsumer, I_RegisterSvchostNotificationCallback, I_ScPnPGetServiceName};
// @exports EtwQueryRealtimeConsumer I_RegisterSvchostNotificationCallback I_ScPnPGetServiceName
pub use svc110::*;
// @exports I_ScBroadcastServiceControlMessage I_ScQueryServiceConfig I_ScRegisterPreshutdownRestart
// @exports I_ScReparseServiceDatabase I_ScSendPnPMessage I_ScSendTSMessage I_ScValidatePnPService
pub use id71::*;
// @exports EnumerateIdentityProviders GetDefaultIdentityProvider GetIdentityProviderInfoByGUID GetIdentityProviderInfoByName ReleaseIdentityProviderEnumContext
pub use sc54::*;
// @exports CreateServiceEx I_ScRpcBindA I_ScRpcBindW QueryLocalUserServiceName QueryUserServiceName QueryUserServiceNameForContext
pub use retail50::*;
// @exports FreeTransientObjectSecurityDescriptor QueryTransientObjectSecurityDescriptor
// @exports BuildSecurityDescriptorForSharingAccess BuildSecurityDescriptorForSharingAccessEx
// @exports LocalGetConditionForString LocalGetReferencedTokenTypesForCondition LocalGetStringForCondition
mod etw_security;
// @exports EventAccessControl EventAccessQuery EventAccessRemove
pub use self::etw_security::{EventAccessControl, EventAccessQuery, EventAccessRemove};

mod luid187;
// @exports LsaICLookupNames LsaICLookupSids
pub use luid187::{LsaICLookupNames, LsaICLookupSids};
// @exports LsaCreateSecret LsaDelete LsaOpenSecret LsaQuerySecret
pub use crate::advapi32::{LsaCreateSecret, LsaDelete, LsaOpenSecret, LsaQuerySecret};

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
use crate::types::{err::*, BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, NTSTATUS, TRUE};
use std::collections::{BTreeMap, VecDeque};
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

pub unsafe extern "win64" fn LookupAccountNameLocalA(
    account: LPCSTR,
    sid: *mut u8,
    bytes: *mut u32,
    domain: LPSTR,
    chars: *mut u32,
    usage: *mut u32,
) -> BOOL {
    crate::advapi32::LookupAccountNameA(null(), account, sid, bytes, domain, chars, usage)
}

pub unsafe extern "win64" fn LookupAccountNameLocalW(
    account: LPCWSTR,
    sid: *mut u8,
    bytes: *mut u32,
    domain: LPWSTR,
    chars: *mut u32,
    usage: *mut u32,
) -> BOOL {
    crate::advapi32::LookupAccountNameW(null(), account, sid, bytes, domain, chars, usage)
}

pub unsafe extern "win64" fn LsaLookupSids2(
    policy: HANDLE,
    options: u32,
    count: u32,
    sids: *const *const u8,
    domains: *mut *mut u8,
    names: *mut *mut u8,
) -> NTSTATUS {
    if options != 0 {
        // Only the local, zero-option contract maps to LsaLookupSids.
        log::warn!("LsaLookupSids2: rejecting nonlocal lookup options {options:#x}");
        return crate::ntdll::STATUS_NOT_SUPPORTED;
    }
    crate::advapi32::LsaLookupSids(policy, count, sids, domains, names)
}

const HID: [u8; 16] = [
    0xb2, 0x55, 0x1e, 0x4d, 0x6f, 0xf1, 0xcf, 0x11, 0x88, 0xcb, 0, 0x11, 0x11, 0, 0, 0x30,
];
const INTERFACE: u32 = 5;

#[derive(Clone, Copy)]
struct Listener {
    context: usize,
    callback: usize,
    class: Option<[u8; 16]>,
}

#[derive(Default)]
struct DeviceChanges {
    next: usize,
    registrations: BTreeMap<usize, Listener>,
    events: VecDeque<(bool, Vec<usize>)>,
    running: bool,
}

static CHANGES: LazyLock<Mutex<DeviceChanges>> = LazyLock::new(Mutex::default);

unsafe fn read_filter(filter: *const u8) -> Result<Option<[u8; 16]>, u32> {
    if filter.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(filter as usize, 12, false) {
        return Err(ERROR_NOACCESS);
    }
    let mut header = [0; 12];
    memory::read_guest_io_bytes(filter, &mut header).map_err(|_| ERROR_NOACCESS)?;
    let size = u32::from_le_bytes(header[..4].try_into().unwrap());
    let kind = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if size > 65536 || !memory::guest_io_accessible(filter as usize, size.max(12) as usize, false) {
        return Err(ERROR_INVALID_DATA);
    }
    match (kind, size) {
        (0, 0 | 12..) | (INTERFACE, 12) => Ok(None),
        (INTERFACE, 28..) => {
            let mut guid = [0; 16];
            memory::read_guest_io_bytes(filter.wrapping_add(12), &mut guid)
                .map_err(|_| ERROR_NOACCESS)?;
            Ok(Some(guid))
        }
        (6, 52..) => {
            // A device handle filter must never become a wildcard subscription.
            log::warn!("I_ScRegisterDeviceNotification: only interface events are available");
            Err(ERROR_NOT_SUPPORTED)
        }
        _ => Err(ERROR_INVALID_DATA),
    }
}

pub unsafe extern "win64" fn I_ScRegisterDeviceNotification(
    context: HANDLE,
    filter: *const u8,
    callback: usize,
) -> HANDLE {
    if !threadpool::valid_callback(callback) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let class = match read_filter(filter) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return null_mut();
        }
    };
    let mut state = CHANGES.lock().unwrap();
    if state.registrations.len() >= 4096 {
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    let Some(id) = state.next.checked_add(1) else {
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    };
    state.next = id;
    let key = 0x444e_0000_0000usize | id;
    state.registrations.insert(
        key,
        Listener {
            context: context as usize,
            callback,
            class,
        },
    );
    key as HANDLE
}

pub unsafe extern "win64" fn I_ScUnregisterDeviceNotification(handle: HANDLE) -> BOOL {
    if CHANGES
        .lock()
        .unwrap()
        .registrations
        .remove(&(handle as usize))
        .is_none()
    {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

impl DeviceChanges {
    fn listeners(&self) -> Vec<usize> {
        self.registrations
            .iter()
            .filter_map(|(&id, listener)| {
                listener.class.is_none_or(|guid| guid == HID).then_some(id)
            })
            .collect()
    }
}

fn interface_event() -> [u8; 32] {
    let mut header = [0; 32];
    header[0..4].copy_from_slice(&32u32.to_le_bytes());
    header[4..8].copy_from_slice(&INTERFACE.to_le_bytes());
    header[12..28].copy_from_slice(&HID);
    header
}

// Invoked on the same input changes as User32's HID broadcasts. These may be
// reported on a platform thread with no guest TEB. Use one ordered work queue
// and recheck each registration before entering guest code on a pool worker.
pub(crate) fn notify_device_change(arrived: bool) {
    let mut state = CHANGES.lock().unwrap();
    let listeners = state.listeners();
    if listeners.is_empty() {
        return;
    }
    if state.events.len() >= 256 {
        log::warn!("Sechost device change queue full");
        return;
    }
    state.events.push_back((arrived, listeners));
    if state.running {
        return;
    }
    state.running = true;
    drop(state);

    struct Worker(bool);
    impl Drop for Worker {
        fn drop(&mut self) {
            // A pool submission can fail if the guest is shutting down.
            if self.0 {
                CHANGES.lock().unwrap().running = false;
            }
        }
    }
    let mut worker = Worker(true);
    threadpool::submit(Box::new(move || loop {
        let event = {
            let mut state = CHANGES.lock().unwrap();
            if let Some(event) = state.events.pop_front() {
                event
            } else {
                state.running = false;
                worker.0 = false;
                drop(worker);
                return;
            }
        };
        let code = if event.0 { 0x8000 } else { 0x8004 };
        for id in event.1 {
            let Some(listener) = CHANGES.lock().unwrap().registrations.get(&id).copied() else {
                continue;
            };
            if threadpool::valid_callback(listener.callback) {
                let mut header = interface_event();
                unsafe {
                    crate::call_guest8(
                        listener.callback,
                        listener.context as u64,
                        code,
                        header.as_mut_ptr() as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
    }));
}

// For a service handle the notification buffer never contains names.
// The A/W layouts are identical. Manager name lists are rejected by
// the donor before a callback or application buffer is retained.
pub unsafe extern "win64" fn NotifyServiceStatusChangeA(
    handle: HANDLE,
    mask: u32,
    buffer: *mut u8,
) -> u32 {
    crate::advapi32::NotifyServiceStatusChangeW(handle, mask, buffer)
}

pub unsafe extern "win64" fn ControlServiceExA(
    service: HANDLE,
    control: u32,
    info_level: u32,
    params: *mut u8,
) -> BOOL {
    crate::advapi32::control_service_ex(service, control, info_level, params, false)
}

pub unsafe extern "win64" fn ControlServiceExW(
    service: HANDLE,
    control: u32,
    info_level: u32,
    params: *mut u8,
) -> BOOL {
    crate::advapi32::control_service_ex(service, control, info_level, params, true)
}

pub unsafe extern "win64" fn QueryServiceDynamicInformation(
    status_handle: HANDLE,
    info_level: u32,
    dynamic_info: *mut *mut c_void,
) -> BOOL {
    crate::advapi32::query_service_dynamic_information(status_handle, info_level, dynamic_info)
}

pub unsafe extern "win64" fn GetServiceDirectory(
    status_handle: HANDLE,
    dir_type: u32,
    path_buffer: *mut u16,
    path_buffer_len: u32,
    required_len: *mut u32,
) -> u32 {
    crate::advapi32::get_service_directory(
        status_handle,
        dir_type,
        path_buffer,
        path_buffer_len,
        required_len,
    )
}

pub unsafe extern "win64" fn GetServiceRegistryStateKey(
    status_handle: HANDLE,
    state_type: u32,
    access_mask: u32,
    out_key: *mut HANDLE,
) -> u32 {
    crate::advapi32::get_service_registry_state_key(status_handle, state_type, access_mask, out_key)
}

pub unsafe extern "win64" fn SubscribeServiceChangeNotifications(
    service: HANDLE,
    event_type: u32,
    callback: usize,
    context: usize,
    subscription: *mut HANDLE,
) -> u32 {
    crate::advapi32::subscribe_service_change_notifications(
        service,
        event_type,
        callback,
        context,
        subscription,
    )
}

pub unsafe extern "win64" fn UnsubscribeServiceChangeNotifications(subscription: HANDLE) {
    crate::advapi32::unsubscribe_service_change_notifications(subscription);
}

pub unsafe extern "win64" fn TraceQueryInformation(
    session_handle: u64,
    info_class: u32,
    trace_info: *mut u8,
    info_len: u32,
    return_len: *mut u32,
) -> u32 {
    crate::advapi32::trace_query_information(
        session_handle,
        info_class,
        trace_info,
        info_len,
        return_len,
    )
}

pub unsafe extern "win64" fn QueryTraceProcessingHandle(
    processing_handle: u64,
    info_class: u32,
    in_buf: *const u8,
    in_len: u32,
    out_buf: *mut u8,
    out_len: u32,
    return_len: *mut u32,
) -> u32 {
    crate::advapi32::query_trace_processing_handle(
        processing_handle,
        info_class,
        in_buf,
        in_len,
        out_buf,
        out_len,
        return_len,
    )
}

// @exports ConvertSDToStringSDRootDomainW ConvertStringSDToSDDomainA
// @exports ConvertStringSDToSDDomainW ConvertStringSDToSDRootDomainW
pub use crate::advapi32::{
    ConvertSDToStringSDRootDomainW, ConvertStringSDToSDDomainA, ConvertStringSDToSDDomainW,
    ConvertStringSDToSDRootDomainW,
};

// @exports LsaLookupManageSidNameMapping
pub use crate::advapi32::LsaLookupManageSidNameMapping;

pub unsafe extern "win64" fn LsaLookupOpenLocalPolicy(
    object_attributes: *const u8,
    access_mask: u32,
    policy_handle: *mut HANDLE,
) -> NTSTATUS {
    crate::advapi32::LsaOpenPolicy(null(), object_attributes, access_mask, policy_handle)
}

pub unsafe extern "win64" fn LsaLookupClose(object_handle: HANDLE) -> NTSTATUS {
    crate::advapi32::LsaClose(object_handle)
}

pub unsafe extern "win64" fn LsaLookupFreeMemory(buffer: *mut u8) -> NTSTATUS {
    crate::advapi32::LsaFreeMemory(buffer)
}

pub unsafe extern "win64" fn LsaLookupGetDomainInfo(
    policy_handle: HANDLE,
    domain_info_class: u32,
    domain_info: *mut *mut u8,
) -> NTSTATUS {
    // lsalookup.h LSA_LOOKUP_DOMAIN_INFO_CLASS defines only AccountDomainInformation (5)
    // and DnsDomainInformation (12).
    if domain_info.is_null() || memory::inaccessible(domain_info as usize, 8, true).is_some() {
        return crate::ntdll::STATUS_INVALID_PARAMETER;
    }
    if !matches!(domain_info_class, 5 | 12) {
        domain_info.write_unaligned(null_mut());
        return crate::ntdll::STATUS_INVALID_PARAMETER;
    }
    crate::advapi32::LsaQueryInformationPolicy(policy_handle, domain_info_class, domain_info)
}

pub unsafe extern "win64" fn LsaLookupTranslateNames(
    policy_handle: HANDLE,
    flags: u32,
    count: u32,
    names: *const u8,
    referenced_domains: *mut *mut u8,
    sids: *mut *mut u8,
) -> NTSTATUS {
    crate::advapi32::LsaLookupNames2(
        policy_handle,
        flags,
        count,
        names,
        referenced_domains,
        sids,
    )
}

pub unsafe extern "win64" fn LsaLookupTranslateSids(
    policy_handle: HANDLE,
    count: u32,
    sids: *const *const u8,
    referenced_domains: *mut *mut u8,
    names: *mut *mut u8,
) -> NTSTATUS {
    crate::advapi32::LsaLookupSids(policy_handle, count, sids, referenced_domains, names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    type Report = (usize, u32, [u8; 32]);
    static REPORT: Mutex<Option<mpsc::Sender<Report>>> = Mutex::new(None);

    unsafe extern "win64" fn record(context: usize, code: u32, data: *const u8) -> u32 {
        if let Some(sender) = REPORT.lock().unwrap().as_ref() {
            let _ = sender.send((context, code, data.cast::<[u8; 32]>().read_unaligned()));
        }
        0
    }

    #[test]
    fn device_interface_snapshot_filter_order_and_lifetime() {
        unsafe {
            let mut filter = [0u8; 33];
            filter[1..].copy_from_slice(&interface_event());
            let p = filter.as_ptr().add(1);
            let cb = record as *const () as usize;
            let (tx, rx) = mpsc::channel();
            *REPORT.lock().unwrap() = Some(tx);
            let yes = I_ScRegisterDeviceNotification(41usize as HANDLE, p, cb);
            assert!(!yes.is_null());
            filter[13] ^= 1;
            let no = I_ScRegisterDeviceNotification(99usize as HANDLE, p, cb);
            assert!(!no.is_null());
            notify_device_change(true);
            notify_device_change(false);
            for code in [0x8000, 0x8004] {
                let msg = rx.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(msg, (41, code, interface_event()));
            }
            assert_eq!(I_ScUnregisterDeviceNotification(yes), TRUE);
            assert_eq!(I_ScUnregisterDeviceNotification(yes), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(I_ScUnregisterDeviceNotification(no), TRUE);
            *REPORT.lock().unwrap() = None;
            filter[1] = 16;
            let p = filter.as_ptr().add(1);
            assert!(I_ScRegisterDeviceNotification(null_mut(), p, cb).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
            assert!(I_ScRegisterDeviceNotification(null_mut(), p, 0).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn unsupported_directory_and_device_filters_do_not_broaden_the_request() {
        unsafe {
            let mut domains = 1usize as *mut u8;
            let mut names = 2usize as *mut u8;
            assert_eq!(
                LsaLookupSids2(null_mut(), 1, 0, null(), &mut domains, &mut names),
                crate::ntdll::STATUS_NOT_SUPPORTED
            );
            assert_eq!((domains as usize, names as usize), (1, 2));
            let mut filter = [0u8; 53];
            filter[1] = 52;
            filter[5] = 6; // DBT_DEVTYP_HANDLE
            assert_eq!(read_filter(filter.as_ptr().add(1)), Err(ERROR_NOT_SUPPORTED));
            filter[1] = 51;
            assert_eq!(read_filter(filter.as_ptr().add(1)), Err(ERROR_INVALID_DATA));
        }
    }

    #[test]
    fn local_account_sid_lookup_obeys_two_independent_lengths() {
        unsafe {
            let mut sid_bytes = 0;
            let mut domain_chars = 0;
            let mut usage = u32::MAX;
            let name = b"BUILTIN\\Users\0";
            assert_eq!(
                LookupAccountNameLocalA(
                    name.as_ptr(),
                    null_mut(),
                    &mut sid_bytes,
                    null_mut(),
                    &mut domain_chars,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((sid_bytes, domain_chars), (16, 8));
            let mut sid = [0u8; 16];
            let mut domain = [0u8; 8];
            assert_eq!(
                LookupAccountNameLocalA(
                    name.as_ptr(),
                    sid.as_mut_ptr(),
                    &mut sid_bytes,
                    domain.as_mut_ptr(),
                    &mut domain_chars,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(&domain, b"BUILTIN\0");
            assert_eq!(u32::from_le_bytes(sid[12..].try_into().unwrap()), 545);
        }
    }

    #[test]
    fn audit_catalog_enumerates_and_looks_up_names() {
        unsafe {
            let mut cats: *mut u8 = null_mut();
            let mut count = 0u32;
            assert_eq!(AuditEnumerateCategories(&mut cats, &mut count), 1);
            assert_eq!(count, 9);
            assert!(!cats.is_null());

            let mut name: *mut u16 = null_mut();
            assert_eq!(AuditLookupCategoryNameW(cats, &mut name), 1);
            assert_eq!(crate::strings::from_wide(name), "System");
            AuditFree(name.cast());

            let mut subs: *mut u8 = null_mut();
            let mut sub_count = 0u32;
            assert_eq!(AuditEnumerateSubCategories(cats, 0, &mut subs, &mut sub_count), 1);
            assert_eq!(sub_count, 5);
            let mut sub_name: *mut u16 = null_mut();
            assert_eq!(AuditLookupSubCategoryNameW(subs, &mut sub_name), 1);
            assert_eq!(crate::strings::from_wide(sub_name), "Security State Change");
            AuditFree(sub_name.cast());
            AuditFree(subs.cast());

            let mut all_subs: *mut u8 = null_mut();
            let mut all_count = 0u32;
            assert_eq!(
                AuditEnumerateSubCategories(null(), 1, &mut all_subs, &mut all_count),
                1
            );
            assert_eq!(all_count, 59);
            AuditFree(all_subs.cast());
            AuditFree(cats.cast());
            AuditFree(null_mut());

            let unknown = [0xffu8; 16];
            assert_eq!(AuditLookupCategoryNameW(unknown.as_ptr(), &mut name), 0);
            assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn event_access_control_query_and_remove_round_trip() {
        unsafe {
            let guid = crate::misc::new_guid();
            let mut size = 0u32;
            assert_eq!(EventAccessQuery(guid.as_ptr(), null_mut(), &mut size), ERROR_MORE_DATA);
            assert!(size >= 20);
            let mut buf = vec![0u8; size as usize + 1];
            let mut cap = size;
            assert_eq!(
                EventAccessQuery(guid.as_ptr(), buf.as_mut_ptr().add(1), &mut cap),
                ERROR_SUCCESS
            );
            assert_eq!(crate::advapi32::IsValidSecurityDescriptor(buf.as_ptr().add(1)), TRUE);

            let everyone = crate::advapi32::build_well_known_sid(1, &[0]);
            assert_eq!(
                EventAccessControl(guid.as_ptr(), 0, everyone.as_ptr(), 0x0800, 1),
                ERROR_SUCCESS
            );
            assert_eq!(
                EventAccessControl(guid.as_ptr(), 2, everyone.as_ptr(), 0x0001, 0),
                ERROR_SUCCESS
            );
            let mut custom_size = 0u32;
            assert_eq!(
                EventAccessQuery(guid.as_ptr(), null_mut(), &mut custom_size),
                ERROR_MORE_DATA
            );
            let mut custom = vec![0u8; custom_size as usize];
            assert_eq!(
                EventAccessQuery(guid.as_ptr(), custom.as_mut_ptr(), &mut custom_size),
                ERROR_SUCCESS
            );
            assert_eq!(crate::advapi32::IsValidSecurityDescriptor(custom.as_ptr()), TRUE);
            assert_eq!(EventAccessRemove(guid.as_ptr()), ERROR_SUCCESS);
            assert_eq!(EventAccessControl(guid.as_ptr(), 9, everyone.as_ptr(), 1, 1), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn lsa_lookup_local_policy_domain_and_sid_translation() {
        unsafe {
            let attrs = [0u8; 48];
            let mut policy: HANDLE = null_mut();
            // POLICY_VIEW_LOCAL_INFORMATION (1) | POLICY_LOOKUP_NAMES (0x800)
            assert_eq!(LsaLookupOpenLocalPolicy(attrs.as_ptr(), 0x801, &mut policy), 0);
            assert!(!policy.is_null());

            let mut info: *mut u8 = null_mut();
            assert_eq!(LsaLookupGetDomainInfo(policy, 5, &mut info), 0);
            assert!(!info.is_null());
            assert_eq!(LsaLookupFreeMemory(info), 0);

            let mut bad_info: *mut u8 = 1usize as *mut u8;
            assert_eq!(
                LsaLookupGetDomainInfo(policy, 99, &mut bad_info),
                crate::ntdll::STATUS_INVALID_PARAMETER
            );
            assert!(bad_info.is_null());

            let everyone = crate::advapi32::build_well_known_sid(1, &[0]);
            let sids = [everyone.as_ptr()];
            let mut domains: *mut u8 = null_mut();
            let mut names: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupTranslateSids(policy, 1, sids.as_ptr(), &mut domains, &mut names),
                0
            );
            assert!(!domains.is_null() && !names.is_null());
            assert_eq!(LsaLookupFreeMemory(domains), 0);
            assert_eq!(LsaLookupFreeMemory(names), 0);
            assert_eq!(LsaLookupClose(policy), 0);
        }
    }

    #[test]
    fn service_ex_dynamic_info_state_and_subscriptions() {
        let _mount = crate::path::tests::temp_mount(r"C:\ProgramData\Services");
        use std::sync::atomic::{AtomicU32, Ordering};
        static LAST_NOTIFY: AtomicU32 = AtomicU32::new(0);
        static LAST_CTRL: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn ctrl_handler(ctrl: u32, _ev: u32, _data: usize, _ctx: usize) -> u32 {
            LAST_CTRL.store(ctrl, Ordering::SeqCst);
            0
        }
        unsafe extern "win64" fn sub_cb(notify: u32, _ctx: usize) {
            LAST_NOTIFY.fetch_or(notify, Ordering::SeqCst);
        }

        unsafe {
            let scm = crate::advapi32::OpenSCManagerA(null(), null(), 0xF003F);
            assert!(!scm.is_null());
            let name = b"SechostUnitSvc\0";
            let svc = crate::advapi32::CreateServiceA(
                scm,
                name.as_ptr(),
                name.as_ptr(),
                0xF01FF,
                0x10,
                2, // SERVICE_AUTO_START
                1,
                b"C:\\Local\\svc.exe\0".as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!svc.is_null());
            let sh = crate::advapi32::RegisterServiceCtrlHandlerExA(
                name.as_ptr(),
                ctrl_handler as *const () as *const c_void,
                null_mut(),
            );
            assert!(!sh.is_null());

            // Subscribe to status changes.
            LAST_NOTIFY.store(0, Ordering::SeqCst);
            let mut sub: HANDLE = null_mut();
            assert_eq!(
                SubscribeServiceChangeNotifications(
                    svc,
                    2, // SC_EVENT_STATUS_CHANGE
                    sub_cb as *const () as usize,
                    0,
                    &mut sub,
                ),
                ERROR_SUCCESS
            );
            assert!(!sub.is_null());

            let running = crate::advapi32::SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: 4, // SERVICE_RUNNING
                dwControlsAccepted: 1, // SERVICE_ACCEPT_STOP
                ..Default::default()
            };
            assert_eq!(crate::advapi32::SetServiceStatus(sh, &running), TRUE);

            // ControlServiceExA with stop reason + comment.
            let mut params = [0u8; 57];
            let p = params.as_mut_ptr().add(1);
            let comment = b"planned test\0";
            p.add(8).cast::<usize>().write_unaligned(comment.as_ptr() as usize);
            assert_eq!(ControlServiceExA(svc, 1, 1, p), TRUE);
            assert_eq!(LAST_CTRL.load(Ordering::SeqCst), 1);
            assert_eq!(p.add(16 + 4).cast::<u32>().read_unaligned(), 4);

            // QueryServiceDynamicInformation returns SERVICE_START_REASON_AUTO (2).
            let mut dyn_ptr: *mut c_void = null_mut();
            assert_eq!(QueryServiceDynamicInformation(sh, 1, &mut dyn_ptr), TRUE);
            assert!(!dyn_ptr.is_null());
            assert_eq!(dyn_ptr.cast::<u32>().read_unaligned(), 2);
            assert!(crate::kernel32::memory::LocalFree(dyn_ptr).is_null());

            // GetServiceDirectory & GetServiceRegistryStateKey.
            let mut req = 0u32;
            assert_eq!(GetServiceDirectory(sh, 0, null_mut(), 0, &mut req), ERROR_INSUFFICIENT_BUFFER);
            assert!(req > 10);
            let mut dir_buf = vec![0u16; req as usize];
            assert_eq!(GetServiceDirectory(sh, 0, dir_buf.as_mut_ptr(), req, &mut req), ERROR_SUCCESS);
            assert!(crate::strings::from_wide(dir_buf.as_ptr()).contains("SechostUnitSvc"));

            let mut key: HANDLE = null_mut();
            assert_eq!(GetServiceRegistryStateKey(sh, 1, 0x2001F, &mut key), ERROR_SUCCESS);
            assert!(!key.is_null());
            assert_eq!(crate::advapi32::RegCloseKey(key), ERROR_SUCCESS);

            UnsubscribeServiceChangeNotifications(sub);
            assert_eq!(crate::advapi32::DeleteService(svc), TRUE);
            assert_eq!(crate::advapi32::CloseServiceHandle(svc), TRUE);
            assert_eq!(crate::advapi32::CloseServiceHandle(scm), TRUE);
        }
    }
}
