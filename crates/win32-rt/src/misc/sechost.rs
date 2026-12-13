//! Guest-local Sechost entry points unique to this DLL.
//! Notification filter layout and callback ABI follow Wine 12.0-rc2
//! include/wine/plugplay.idl and dlls/sechost/service.c.
//! Copyright 1995 Sven Verdoolaege, 2005 Mike McCormack, 2007 Rolf Kalbermatter.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::{memory, threadpool};
use crate::Export;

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
}
