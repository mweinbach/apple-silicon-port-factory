//! Notification tests use a private virtual SCM record and the guest scheme
//! personality. There is no service installation, execution or host query.

use super::*;
use crate::advapi32::{test_power_service, SetServiceStatus, SERVICE_STATUS};
use std::ptr;

struct Events {
    status: AtomicUsize,
    calls: Mutex<Vec<(u32, u32, Option<[u8; 36]>, BOOL)>>,
}

unsafe extern "win64" fn handler(
    control: u32,
    event_type: u32,
    data: *const u8,
    context: *const Events,
) -> u32 {
    let events = &*context;
    let packet = if !data.is_null() && data.add(16).cast::<u32>().read_unaligned() == 16 {
        Some(data.cast::<[u8; 36]>().read_unaligned())
    } else {
        None
    };
    // Re-enter the SCM. A lookup that still held the service lock here
    // would deadlock, or incorrectly deliver another event while paused.
    let updated = SetServiceStatus(
        events.status.load(Ordering::Acquire) as HANDLE,
        &status(4, 0),
    );
    events
        .calls
        .lock()
        .unwrap()
        .push((control, event_type, packet, updated));
    0
}

fn status(state: u32, controls: u32) -> SERVICE_STATUS {
    SERVICE_STATUS {
        dwServiceType: 0x10,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        ..SERVICE_STATUS::default()
    }
}

struct Registration(HANDLE);

impl Drop for Registration {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { PowerSettingUnregisterNotification(self.0) };
        }
    }
}

#[test]
fn power_handler_ex_receives_only_accepted_events_for_the_live_service() {
    let events = Events {
        status: AtomicUsize::new(0),
        calls: Mutex::new(Vec::new()),
    };
    let callback = handler as *const () as usize;
    crate::com::register_vtable_ptrs(&[callback]);
    let (service, report, service_guard) =
        test_power_service(callback, ptr::addr_of!(events) as usize);
    events.status.store(report as usize, Ordering::Release);
    let guid = GUID_POWERSCHEME_PERSONALITY;
    let setting = guid.as_ptr().cast();
    let mut storage = [0xabu8; 10];
    let out = unsafe { storage.as_mut_ptr().add(1).cast::<HANDLE>() };
    let flag = DEVICE_NOTIFY_SERVICE_HANDLE;
    let notify = || dispatch_power_setting_change(guid, &GUID_TYPICAL_POWER_SAVINGS);
    unsafe {
        // The power-setting API expects the SCM service handle. The status
        // handle used in RegisterPowerSettingNotification is a different type.
        assert_eq!(
            PowerSettingRegisterNotification(setting, flag, report, out),
            err::ERROR_INVALID_HANDLE
        );
        assert_eq!(
            PowerRegisterSuspendResumeNotification(flag, service, out),
            err::ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            PowerSettingRegisterNotification(usize::MAX as *const _, flag, service, out),
            err::ERROR_NOACCESS
        );
        assert_eq!(
            PowerSettingRegisterNotification(setting, flag, service, usize::MAX as *mut _),
            err::ERROR_NOACCESS
        );
        assert_eq!(storage, [0xab; 10]);
        assert_eq!(
            PowerSettingRegisterNotification(setting, flag, service, out),
            0
        );
        let mut registration = Registration(out.read_unaligned());
        assert_eq!((storage[0], storage[9]), (0xab, 0xab));
        let mut bytes = [0u8; 36];
        bytes[..16].copy_from_slice(&guid);
        bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
        bytes[20..].copy_from_slice(&GUID_TYPICAL_POWER_SAVINGS);
        let event = (0x0d, PBT_POWERSETTINGCHANGE, Some(bytes), TRUE);
        assert_eq!(*events.calls.lock().unwrap(), [event]);
        notify(); // The callback cleared SERVICE_ACCEPT_POWEREVENT.
        assert_eq!(SetServiceStatus(report, &status(1, 0x40)), TRUE);
        notify(); // A stopped service cannot receive this event.
        assert_eq!(*events.calls.lock().unwrap(), [event]);
        assert_eq!(SetServiceStatus(report, &status(4, 0x40)), TRUE);
        notify();
        assert_eq!(*events.calls.lock().unwrap(), [event; 2]);
        assert_eq!(SetServiceStatus(report, &status(4, 0x40)), TRUE);
        drop(service_guard); // Do not retain a stale guest callback.
        notify();
        assert_eq!(*events.calls.lock().unwrap(), [event; 2]);
        assert_eq!(PowerSettingUnregisterNotification(registration.0), 0);
        registration.0 = ptr::null_mut();
    }
}
