//! EFFECTIVE_POWER_MODE notifications (Windows SDK powersetting.h).
//! The guest has a single Balanced scheme. Low Power Mode is its only
//! observable override. Neither a battery nor a foreground game implies one.

use super::{
    notifications, PowerNotification, PowerNotifyKind, PowerNotifyTarget, NEXT_NOTIFY_HANDLE,
};
use crate::types::*;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{atomic::Ordering, Arc, Mutex};

const BATTERY_SAVER: u32 = 0;
const BALANCED: u32 = 2;

#[derive(Debug, Default)]
pub(super) struct State {
    last: Option<bool>,
    delivering: bool,
    pending: VecDeque<bool>,
}

// Foundation posts this notification on its default center. The center
// retains the copied block until removal. Use one process-lifetime observer
// containing no guest state. Per-registration removal is synchronized by
// PowerNotification::cancel_and_wait.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn ensure_observer() -> bool {
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSProcessInfoPowerStateDidChangeNotification,
    };
    use std::ptr::NonNull;
    use std::sync::OnceLock;
    static OBSERVER: OnceLock<bool> = OnceLock::new();
    *OBSERVER.get_or_init(|| unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let change = RcBlock::new(|_: NonNull<NSNotification>| {
            if let Some(saving) = super::query_low_power_mode() {
                super::dispatch_low_power_mode(saving);
            }
        });
        let nil = std::ptr::null_mut::<AnyObject>();
        let observer: *mut AnyObject = objc2::msg_send![
            &*center,
            addObserverForName: NSProcessInfoPowerStateDidChangeNotification,
            object: nil,
            queue: nil,
            usingBlock: &*change
        ];
        !observer.is_null()
    })
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub(super) fn ensure_observer() -> bool {
    false
}

// Serialize callbacks per subscription. The callback may re-enter any power
// API, including unregistering itself or dispatching a fresh transition.
fn enqueue(entry: &Arc<PowerNotification>, saving: bool, initial: bool) -> bool {
    let PowerNotifyKind::EffectiveMode(queue) = &entry.kind else {
        return false;
    };
    let mut state = queue.lock().unwrap();
    // A transition raced the initial query. Never publish an older
    // initial value after that transition.
    if (initial && state.last.is_some()) || state.last == Some(saving) {
        return false;
    }
    state.last = Some(saving);
    state.pending.push_back(saving);
    if state.delivering {
        return false;
    }
    state.delivering = true;
    true
}

fn drain(entry: &Arc<PowerNotification>) {
    let PowerNotifyKind::EffectiveMode(queue) = &entry.kind else {
        return;
    };
    let PowerNotifyTarget::Callback { func, context } = entry.target else {
        return;
    };
    loop {
        let mode = {
            let mut state = queue.lock().unwrap();
            match state.pending.pop_front() {
                Some(true) => BATTERY_SAVER,
                Some(false) => BALANCED,
                None => {
                    state.delivering = false;
                    return;
                }
            }
        };
        let Some(_guard) = entry.try_begin_delivery() else {
            return;
        };
        let _ = crate::teb::current();
        unsafe {
            crate::call_guest8(func, mode as u64, context as u64, 0, 0, 0, 0, 0, 0);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(super) fn changed(saving: bool) {
    // Enqueue this transition for *every* listener before invoking any
    // callback. Reentrant or concurrent changes then follow it in each
    // queue, even for a listener that has not begun its first callback.
    let entries: Vec<_> = notifications()
        .lock()
        .unwrap()
        .values()
        .filter(|entry| enqueue(entry, saving, false))
        .cloned()
        .collect();
    for entry in entries {
        drain(&entry);
    }
}

pub(super) unsafe fn register(
    version: u32,
    callback: usize,
    context: *const c_void,
    handle: *mut HANDLE,
    subscribe: impl FnOnce() -> Option<fn() -> bool>,
) -> HRESULT {
    if !matches!(version, 1 | 2) || callback == 0 || !super::accessible(handle, true) {
        return E_INVALIDARG;
    }
    let Some(read_mode) = subscribe() else {
        log::warn!("PowerRegisterForEffectivePowerModeNotifications: no system power-mode observer for version {version}");
        return E_NOTIMPL;
    };
    let entry = PowerNotification::new(
        PowerNotifyKind::EffectiveMode(Mutex::new(State::default())),
        PowerNotifyTarget::Callback {
            func: callback,
            context: context as usize,
        },
    );
    let id = NEXT_NOTIFY_HANDLE.fetch_add(4, Ordering::Relaxed);
    {
        // Publish the handle before an observer can invoke the callback.
        let mut registrations = notifications().lock().unwrap();
        handle.write_unaligned(id as HANDLE);
        registrations.insert(id, Arc::clone(&entry));
    }
    if enqueue(&entry, read_mode(), true) {
        drain(&entry);
    }
    S_OK
}

pub(super) fn unregister(handle: HANDLE) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    let id = handle as usize;
    let removed = {
        let mut registrations = notifications().lock().unwrap();
        if !matches!(
            registrations.get(&id).map(|entry| &entry.kind),
            Some(PowerNotifyKind::EffectiveMode(_))
        ) {
            return E_INVALIDARG;
        }
        registrations.remove(&id)
    };
    if let Some(entry) = removed {
        entry.cancel_and_wait();
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    struct Probe {
        modes: Mutex<Vec<u32>>,
        handle: *mut HANDLE,
        cancelled: Mutex<Option<HRESULT>>,
    }

    unsafe extern "win64" fn callback(mode: u32, context: *mut Probe) {
        let probe = &*context;
        probe.modes.lock().unwrap().push(mode);
        if mode == BATTERY_SAVER {
            *probe.cancelled.lock().unwrap() = Some(
                PowerUnregisterFromEffectivePowerModeNotifications(probe.handle.read_unaligned()),
            );
        }
    }

    #[test]
    fn nested_low_power_changes_keep_settings_and_effective_modes_in_sync() {
        type Events = Mutex<Vec<(u32, u32)>>;
        unsafe extern "win64" fn mode(mode: u32, ctx: *const Events) {
            (*ctx).lock().unwrap().push((0, mode));
            if mode == BATTERY_SAVER {
                dispatch_low_power_mode(false);
            }
        }
        unsafe extern "win64" fn status(ctx: *const Events, kind: u32, packet: *const u8) -> u32 {
            if !packet.is_null()
                && packet.cast::<[u8; 16]>().read_unaligned() == GUID_POWER_SAVING_STATUS
                && packet.add(16).cast::<u32>().read_unaligned() == 4
            {
                let saving = packet.add(20).cast::<u32>().read_unaligned();
                (*ctx).lock().unwrap().push((kind, saving));
            }
            0
        }
        struct Cleanup {
            setting: HANDLE,
            mode: HANDLE,
            previous: u8,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe { PowerSettingUnregisterNotification(self.setting) };
                unregister(self.mode);
                LAST_LOW_POWER_MODE.store(self.previous, Ordering::Release);
            }
        }
        let events = Events::default();
        let context = std::ptr::from_ref(&events);
        let func = status as *const () as usize;
        let cb = mode as *const () as usize;
        crate::com::register_vtable_ptrs(&[func, cb]);
        let id = NEXT_NOTIFY_HANDLE.fetch_add(4, Ordering::Relaxed);
        let mut registrations = Cleanup {
            setting: id as HANDLE,
            mode: NULL,
            previous: LAST_LOW_POWER_MODE.swap(0, Ordering::AcqRel),
        };
        // Supply an isolated initial state. Do not observe the host in this test.
        notifications().lock().unwrap().insert(
            id,
            PowerNotification::new(
                PowerNotifyKind::Setting(GUID_POWER_SAVING_STATUS),
                PowerNotifyTarget::Callback {
                    func,
                    context: context as usize,
                },
            ),
        );
        assert_eq!(
            unsafe {
                register(2, cb, context.cast(), &mut registrations.mode, || {
                    Some(|| false)
                })
            },
            S_OK
        );
        dispatch_low_power_mode(true);
        dispatch_low_power_mode(false);
        assert_eq!(LAST_LOW_POWER_MODE.load(Ordering::Acquire), 0);
        assert_eq!(
            *events.lock().unwrap(),
            [
                (0, BALANCED),
                (0, BATTERY_SAVER),
                (PBT_POWERSETTINGCHANGE, 1),
                (0, BALANCED),
                (PBT_POWERSETTINGCHANGE, 0)
            ]
        );
    }

    #[test]
    fn reentrant_changes_reach_all_subscribers_in_order() {
        use std::sync::atomic::AtomicBool;
        struct Listener<'a> {
            reentered: &'a AtomicBool,
            modes: Mutex<Vec<u32>>,
        }
        unsafe extern "win64" fn nested(mode: u32, context: *const Listener<'_>) {
            let listener = &*context;
            listener.modes.lock().unwrap().push(mode);
            if mode == BATTERY_SAVER && !listener.reentered.swap(true, Ordering::SeqCst) {
                changed(false);
            }
        }
        let reentered = AtomicBool::new(false);
        let listeners = [1, 2].map(|_| Listener {
            reentered: &reentered,
            modes: Mutex::default(),
        });
        let mut handles = [NULL; 2];
        let cb = nested as *const () as usize;
        crate::com::register_vtable_ptrs(&[cb]);
        for (i, listener) in listeners.iter().enumerate() {
            let ctx = std::ptr::from_ref(listener).cast();
            assert_eq!(
                unsafe { register(i as u32 + 1, cb, ctx, &mut handles[i], || Some(|| false)) },
                S_OK
            );
        }
        changed(true);
        for handle in handles {
            assert_eq!(unregister(handle), S_OK);
        }
        for listener in listeners {
            assert_eq!(
                *listener.modes.lock().unwrap(),
                [BALANCED, BATTERY_SAVER, BALANCED]
            );
        }
    }

    #[test]
    fn effective_mode_callback_order_cookie_isolation_and_reentrant_removal() {
        unsafe {
            let mut raw = [0xabu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let probe = Probe {
                modes: Mutex::default(),
                handle: out,
                cancelled: Mutex::default(),
            };
            let cb = callback as *const () as usize;
            crate::com::register_vtable_ptrs(&[cb]);
            let ctx = std::ptr::from_ref(&probe).cast();
            assert_eq!(
                PowerRegisterForEffectivePowerModeNotifications(0, cb, ctx, out),
                E_INVALIDARG
            );
            assert_eq!(
                PowerRegisterForEffectivePowerModeNotifications(1, 0, ctx, out),
                E_INVALIDARG
            );
            assert_eq!(
                PowerRegisterForEffectivePowerModeNotifications(2, cb, ctx, std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(register(1, cb, ctx, out, || None), E_NOTIMPL);
            assert_eq!(raw, [0xab; 10]);
            assert_eq!(register(2, cb, ctx, out, || Some(|| false)), S_OK);
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
            let handle = out.read_unaligned();
            assert_eq!(
                PowerSettingUnregisterNotification(handle),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                PowerUnregisterSuspendResumeNotification(handle),
                err::ERROR_INVALID_HANDLE
            );
            changed(false);
            changed(true);
            changed(false);
            assert_eq!(*probe.modes.lock().unwrap(), [BALANCED, BATTERY_SAVER]);
            assert_eq!(*probe.cancelled.lock().unwrap(), Some(S_OK));
            assert_eq!(
                PowerUnregisterFromEffectivePowerModeNotifications(handle),
                E_INVALIDARG
            );
            assert_eq!(
                PowerUnregisterFromEffectivePowerModeNotifications(NULL),
                E_INVALIDARG
            );
        }
        assert_eq!(
            crate::lookup(
                "powrprof.dll",
                "PowerRegisterForEffectivePowerModeNotifications"
            ),
            Some(PowerRegisterForEffectivePowerModeNotifications as *const ())
        );
        assert_eq!(
            crate::lookup(
                "powrprof.dll",
                "PowerUnregisterFromEffectivePowerModeNotifications"
            ),
            Some(PowerUnregisterFromEffectivePowerModeNotifications as *const ())
        );
    }
}
