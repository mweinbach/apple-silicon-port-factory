//! A single passive worker for local network change observations. It runs
//! only while subscriptions exist. A poll can miss transitions that reverse
//! between samples, so clients must take a fresh snapshot on notification.

use crate::misc::iphlpapi::network_location_adapters;
use crate::types::err;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

struct Action {
    active: AtomicBool,
    poll: Box<dyn Fn() + Send + Sync>,
}

struct Registry {
    running: bool,
    actions: Vec<Weak<Action>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    running: false,
    actions: Vec::new(),
});

pub(crate) struct Subscription(Arc<Action>);

impl Drop for Subscription {
    fn drop(&mut self) {
        // The consumer may hold its own registry lock. Never join the worker
        // or acquire its lock here. A previously started poll owns an Arc.
        self.0.active.store(false, Ordering::Release);
    }
}

fn run() {
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let mut actions = Vec::new();
        {
            let mut state = REGISTRY.lock().unwrap();
            state.actions.retain(|weak| {
                let Some(action) = weak.upgrade() else {
                    return false;
                };
                if !action.active.load(Ordering::Acquire) {
                    return false;
                }
                actions.push(action);
                true
            });
            if actions.is_empty() {
                state.running = false;
                return;
            }
        }
        // No registry lock is held across host calls or client callbacks.
        for action in actions {
            if action.active.load(Ordering::Acquire) {
                (action.poll)();
            }
        }
    }
}

pub(in crate::misc) fn subscribe(
    poll: impl Fn() + Send + Sync + 'static,
) -> Result<Subscription, u32> {
    let action = Arc::new(Action {
        active: AtomicBool::new(true),
        poll: Box::new(poll),
    });
    let mut state = REGISTRY.lock().unwrap();
    if !state.running {
        std::thread::Builder::new()
            .name("win32-nsi-monitor".into())
            .spawn(run)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        state.running = true;
    }
    state.actions.push(Arc::downgrade(&action));
    Ok(Subscription(action))
}

// Retain only a process-keyed digest between samples, never a history of
// host addresses, route destinations or adapter identifiers.
pub(super) fn fingerprint<T: Hash>(snapshot: &T) -> u64 {
    static SEED: OnceLock<RandomState> = OnceLock::new();
    SEED.get_or_init(RandomState::new).hash_one(snapshot)
}

pub(crate) type NetworkLocationWatch = Subscription;

pub(crate) fn watch_network_locations(callback: fn()) -> Result<NetworkLocationWatch, u32> {
    let last = AtomicU64::new(fingerprint(&network_location_adapters()?));
    subscribe(move || {
        // Report only known changes. A transient read error cannot establish
        // that every interface has disappeared.
        if let Ok(adapters) = network_location_adapters() {
            let current = fingerprint(&adapters);
            if last.swap(current, Ordering::AcqRel) != current {
                callback();
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_may_register_and_drop_another_watch_in_callback() {
        let (send, receive) = std::sync::mpsc::channel();
        let token = subscribe(move || {
            let other = subscribe(|| {}).unwrap();
            drop(other);
            let _ = send.send(());
        })
        .unwrap();
        receive.recv_timeout(Duration::from_secs(10)).unwrap();
        let state = Arc::clone(&token.0);
        drop(token);
        assert!(!state.active.load(Ordering::Acquire));
    }
}
