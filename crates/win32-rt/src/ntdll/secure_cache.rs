//! phnt/ntrtl.h and WinNT.h PSECURE_MEMORY_CACHE_CALLBACK. Only explicit
//! flushes are supported. Ordinary virtual allocations are not driver-secured
//! pages and must not trigger notifications on free or protection changes.
use super::{
    loader_events::Registration, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::kernel32::threadpool::valid_callback;
use crate::types::{BOOLEAN, NTSTATUS};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

static CALLBACKS: Mutex<Vec<(usize, Arc<Registration>)>> = Mutex::new(Vec::new());

pub unsafe extern "win64" fn RtlRegisterSecureMemoryCacheCallback(callback: usize) -> NTSTATUS {
    if !valid_callback(callback) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut list = CALLBACKS.lock().unwrap();
    if list.try_reserve(1).is_err() {
        return STATUS_NO_MEMORY;
    }
    list.push((callback, Arc::new(Registration::new(0, callback, 0))));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlDeregisterSecureMemoryCacheCallback(callback: usize) -> BOOLEAN {
    let mut list = CALLBACKS.lock().unwrap();
    let Some(index) = list.iter().position(|(addr, _)| *addr == callback) else {
        return 0;
    };
    let (_, registration) = list.remove(index);
    drop(list);
    registration.retire();
    1
}

pub unsafe extern "win64" fn RtlFlushSecureMemoryCache(
    address: *mut c_void,
    length: usize,
) -> BOOLEAN {
    if address.is_null() || (address as usize).checked_add(length).is_none() {
        return 0;
    }
    let saved = crate::teb::last_error();
    let entries = CALLBACKS.lock().unwrap().clone();
    let mut handled = false;
    for (_, entry) in entries {
        entry.dispatch(|callback, _| {
            if valid_callback(callback) {
                handled |=
                    crate::call_guest8(callback, address as u64, length as u64, 0, 0, 0, 0, 0, 0)
                        as BOOLEAN
                        != 0;
            }
        });
    }
    crate::teb::set_last_error(saved);
    handled as BOOLEAN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_ranges_and_unknown_callbacks() {
        unsafe {
            assert_eq!(
                RtlRegisterSecureMemoryCacheCallback(0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlDeregisterSecureMemoryCacheCallback(0), 0);
            assert_eq!(RtlFlushSecureMemoryCache(usize::MAX as *mut c_void, 2), 0);
            assert_eq!(RtlFlushSecureMemoryCache(std::ptr::null_mut(), 0), 0);
        }
    }
}
