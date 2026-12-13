//! Guest-local feature state. API signatures and state enums follow Wine 12
//! include/featurestagingapi.h (Copyright 2021 Alex Henrie) and the SDK.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::handles::{self, KObject};
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const DEFAULT: u32 = 0;
const READ: u32 = 0;
const REBOOT: u32 = 3;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;

struct Subscription {
    callback: usize,
    context: usize,
}

impl KObject for Subscription {
    fn type_name(&self) -> &'static str {
        "FeatureStateChangeSubscription"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Default)]
struct State {
    sampled: HashMap<(u32, u32), u32>,
    usage: HashMap<(u32, u32, Vec<u8>), u64>,
    subscriptions: Vec<Weak<Subscription>>,
}

fn state() -> MutexGuard<'static, State> {
    static SHARED: OnceLock<Mutex<State>> = OnceLock::new();
    SHARED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// FeatureManagement registry names store a 32-bit ID in reversed byte
// order with one cyclic bit shift and a fixed XOR offset. No host registry
// or service is consulted. Unknown entries retain FEATURE_ENABLED_STATE_DEFAULT.
fn registry_id(feature: u32) -> u32 {
    feature.swap_bytes().rotate_left(1) ^ 0x006e_fe88
}

unsafe fn dword(root: HANDLE, path: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4;
    let hr = crate::advapi32::RegGetValueW(
        root,
        to_wide_z(path).as_ptr(),
        to_wide_z(name).as_ptr(),
        0x10,
        null_mut(),
        (&raw mut value).cast(),
        &mut size,
    );
    (hr == 0 && size == 4).then_some(value)
}

fn configured(feature: u32, mut read: impl FnMut(&str, &str) -> Option<u32>) -> u32 {
    // RTL_FEATURE_CONFIGURATION_PRIORITY uses a 4-bit priority, with
    // UserPolicy (10) kept in a separate registry value instead of a subkey.
    let name = registry_id(feature).to_string();
    for priority in (0..=15).rev() {
        let value = if priority == 10 {
            read(
                r"SYSTEM\CurrentControlSet\Policies\Microsoft\FeatureManagement\Overrides",
                &name,
            )
        } else {
            let path = format!(
                r"SYSTEM\CurrentControlSet\Control\FeatureManagement\Overrides\{priority}\{name}"
            );
            read(&path, "EnabledState")
        };
        if let Some(value @ 1..=2) = value {
            return value;
        }
    }
    DEFAULT
}

fn valid_callback(target: usize) -> bool {
    crate::has_guest_dispatcher() && crate::user32::is_validated_guest_wndproc_target(target)
}

impl State {
    fn update(&mut self, key: (u32, u32), value: u32) -> Vec<Weak<Subscription>> {
        // A read establishes a baseline. Don't call subscribers on the
        // first query, or for a state that was unchanged.
        if key.1 == READ
            && self
                .sampled
                .insert(key, value)
                .is_some_and(|old| old != value)
        {
            self.subscriptions.retain(|s| s.strong_count() != 0);
            return self.subscriptions.clone();
        }
        self.sampled.entry(key).or_insert(value);
        Vec::new()
    }
}

pub unsafe extern "win64" fn GetFeatureEnabledState(feature: u32, change_time: u32) -> u32 {
    if change_time > REBOOT {
        return DEFAULT;
    }
    // Module/session/reboot snapshots live for the guest process. There is
    // no server-side feature store. Recheck the live policy on READ calls.
    let key = (feature, change_time);
    if change_time != READ {
        if let Some(&value) = state().sampled.get(&key) {
            return value;
        }
    }
    let saved = crate::teb::last_error();
    let value = configured(feature, |path, name| dword(HKLM, path, name));
    let (value, notify) = {
        let mut state = state();
        let notify = state.update(key, value);
        (state.sampled[&key], notify)
    };
    if crate::user32::misc::can_invoke_guest_hooks_on_this_thread() {
        for weak in notify {
            if let Some(sub) = weak.upgrade() {
                if valid_callback(sub.callback) {
                    crate::call_guest8(sub.callback, sub.context as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
    crate::teb::set_last_error(saved);
    value
}

pub unsafe extern "win64" fn SubscribeFeatureStateChangeNotification(
    out: *mut HANDLE,
    callback: usize,
    context: LPVOID,
) {
    if !accessible(out, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return;
    }
    out.write_unaligned(null_mut());
    if !valid_callback(callback) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return;
    }
    // The feature subscription is opaque. Keep only a weak reference in
    // the delivery list, so closing the last guest handle cancels delivery.
    let sub = Arc::new(Subscription {
        callback,
        context: context as usize,
    });
    let handle = handles::insert(sub.clone());
    if handle.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return;
    }
    let mut state = state();
    state.subscriptions.retain(|old| old.strong_count() != 0);
    state.subscriptions.push(Arc::downgrade(&sub));
    out.write_unaligned(handle);
}

pub unsafe extern "win64" fn RecordFeatureUsage(
    feature: u32,
    kind: u32,
    addend: u32,
    origin: LPCSTR,
) {
    // Only maintain local totals. Never transmit or log guest origin names.
    let name = if origin.is_null() {
        Vec::new()
    } else {
        match checked_units(origin, 32768) {
            Ok(name) if name.len() < 32768 => name,
            _ => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return;
            }
        }
    };
    let mut state = state();
    let total = state.usage.entry((feature, kind, name)).or_default();
    *total = total.saturating_add(u64::from(addend));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_overrides_follow_priority_and_ignore_invalid_states() {
        assert_eq!(registry_id(0x12345678), 4039284396);
        for (higher, effective) in [(None, 1), (Some(3), 1), (Some(2), 2)] {
            let result = configured(0x12345678, |path, name| {
                if path.ends_with(r"Overrides\12\4039284396") && name == "EnabledState" {
                    higher
                } else if path.ends_with(r"FeatureManagement\Overrides") && name == "4039284396" {
                    Some(1)
                } else {
                    None
                }
            });
            assert_eq!(result, effective);
        }
    }

    #[test]
    fn state_sampling_has_no_repeated_callbacks_or_stale_subscriptions() {
        let mut state = State::default();
        let sub = Arc::new(Subscription {
            callback: 0,
            context: 17,
        });
        state.subscriptions.push(Arc::downgrade(&sub));
        assert!(state.update((7, READ), 1).is_empty());
        assert!(state.update((7, READ), 1).is_empty());
        assert_eq!(state.update((7, READ), 2).len(), 1);
        assert!(state.update((7, REBOOT), 1).is_empty());
        assert!(state.update((7, REBOOT), 2).is_empty());
        assert_eq!(state.sampled[&(7, REBOOT)], 1);
        drop(sub);
        assert!(state.update((7, READ), 1).is_empty());
    }

    #[test]
    fn usage_is_guest_local_and_does_not_enable_features() {
        unsafe {
            let key = (0xeae1ca57, 9, b"example".to_vec());
            let origin = c"example".as_ptr().cast();
            let before = state().usage.get(&key).copied().unwrap_or_default();
            RecordFeatureUsage(key.0, key.1, u32::MAX, origin);
            RecordFeatureUsage(key.0, key.1, 3, origin);
            assert_eq!(state().usage[&key], before + u64::from(u32::MAX) + 3);
            assert_eq!(GetFeatureEnabledState(key.0, u32::MAX), DEFAULT);
            let mut out = 17usize as HANDLE;
            SubscribeFeatureStateChangeNotification(&mut out, 0, null_mut());
            assert!(out.is_null());
        }
    }
}
