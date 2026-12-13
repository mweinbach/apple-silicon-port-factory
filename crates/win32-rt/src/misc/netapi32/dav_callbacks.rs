//! WebDAV client callback lifetime. Wine 12.0-rc2 include/davclnt.h
//! (Austin English, 2015, LGPL-2.1-or-later) and Microsoft Learn specify
//! an opaque DWORD on Win64. Version is reserved. Local path conversions
//! never authenticate or invoke these callbacks.
use crate::kernel32::threadpool::valid_callback;
use crate::types::err;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[derive(Default)]
struct Registry {
    next: u32,
    callbacks: HashMap<u32, usize>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));

pub unsafe extern "win64" fn DavRegisterAuthCallback(callback: usize, _version: u32) -> u32 {
    if !valid_callback(callback) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut registry = REGISTRY.lock().unwrap();
    if registry.callbacks.len() >= u32::MAX as usize || registry.callbacks.try_reserve(1).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    loop {
        let id = registry.next.wrapping_add(1).max(1);
        registry.next = id;
        if let std::collections::hash_map::Entry::Vacant(slot) = registry.callbacks.entry(id) {
            slot.insert(callback);
            return id;
        }
    }
}

pub unsafe extern "win64" fn DavUnregisterAuthCallback(handle: u32) {
    REGISTRY.lock().unwrap().callbacks.remove(&handle);
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn callback(
        _server: *const u16,
        _realm: *const u16,
        _schemes: u32,
        _flags: u32,
        _creds: usize,
        _next: usize,
        _free: usize,
    ) -> u32 {
        0
    }

    #[test]
    fn registrations_are_separate_dword_handles_and_do_not_trigger_authentication() {
        unsafe {
            assert_eq!(DavRegisterAuthCallback(0, 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let address = callback as *const () as usize;
            let first = DavRegisterAuthCallback(address, 0);
            let second = DavRegisterAuthCallback(address, 1);
            assert!(first != 0 && second != 0 && first != second);
            DavUnregisterAuthCallback(first);
            DavUnregisterAuthCallback(first);
            {
                let registry = REGISTRY.lock().unwrap();
                assert!(!registry.callbacks.contains_key(&first));
                assert_eq!(registry.callbacks.get(&second), Some(&address));
            }
            DavUnregisterAuthCallback(second);
            assert!(!REGISTRY.lock().unwrap().callbacks.contains_key(&second));
        }
    }
}
