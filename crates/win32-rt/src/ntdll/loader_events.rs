//! Guest DLL lifecycle notifications and unload history. ABI and trace
//! layout from Wine 12.0-rc2 dlls/ntdll/loader.c, tests/{rtl,exception}.c
//! and include/winternl.h, Copyright Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_NO_MORE_ENTRIES, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{kernel32::memory::inaccessible, types::NTSTATUS};
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicU16, AtomicU32, AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::ThreadId,
};

pub unsafe extern "win64" fn LdrFindEntryForAddress(
    address: *const c_void,
    output: *mut *mut c_void,
) -> NTSTATUS {
    let Some(loader) = crate::try_loader() else {
        return STATUS_NO_MORE_ENTRIES;
    };
    let Some(base) = loader.module_from_address(address as usize) else {
        return STATUS_NO_MORE_ENTRIES;
    };
    let Some((_, entry, _)) = loader
        .loaded_module_entries()
        .into_iter()
        .find(|row| row.0 == base)
    else {
        return STATUS_NO_MORE_ENTRIES;
    };
    registry::write(output.cast(), &entry.to_le_bytes())
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

#[repr(C)]
struct Notification {
    flags: u32,
    full_name: *const UNICODE_STRING,
    base_name: *const UNICODE_STRING,
    base: usize,
    size: u32,
}

#[derive(Default)]
struct Activity {
    removed: bool,
    // Normally a single loader thread, possibly in a recursive load.
    active: Vec<ThreadId>,
}

pub(super) struct Registration {
    cookie: usize,
    callback: usize,
    context: usize,
    activity: Mutex<Activity>,
    released: Condvar,
}

impl Registration {
    pub(super) fn new(cookie: usize, callback: usize, context: usize) -> Self {
        Self {
            cookie,
            callback,
            context,
            activity: Mutex::default(),
            released: Condvar::new(),
        }
    }

    pub(super) fn dispatch(&self, call: impl FnOnce(usize, usize)) {
        let mut activity = self.activity.lock().unwrap();
        if activity.removed {
            return;
        }
        let current = std::thread::current().id();
        activity.active.push(current);
        drop(activity);
        call(self.callback, self.context);
        let mut activity = self.activity.lock().unwrap();
        let i = activity
            .active
            .iter()
            .position(|id| *id == current)
            .unwrap();
        activity.active.swap_remove(i);
        self.released.notify_all();
    }

    // Once this returns the guest can retire its context. Recursion and
    // self-unregistration must not wait on the caller's own stack frames.
    pub(super) fn retire(&self) {
        let mut activity = self.activity.lock().unwrap();
        activity.removed = true;
        let current = std::thread::current().id();
        while activity.active.iter().any(|id| *id != current) {
            activity = self.released.wait(activity).unwrap();
        }
    }
}

static CALLBACKS: Mutex<Vec<Arc<Registration>>> = Mutex::new(Vec::new());
static NEXT_COOKIE: AtomicUsize = AtomicUsize::new(1);

pub unsafe extern "win64" fn LdrRegisterDllNotification(
    _flags: u32,
    callback: usize,
    context: *mut c_void,
    cookie: *mut *mut c_void,
) -> NTSTATUS {
    // Reserved flags are ignored as in Wine.
    if cookie.is_null()
        || callback == 0
        || crate::is_unregistered_host_text(callback)
        || inaccessible(callback, 1, false).is_some()
    {
        return STATUS_INVALID_PARAMETER;
    }
    if registry::writable(cookie.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut callbacks = CALLBACKS.lock().unwrap();
    if callbacks.try_reserve(1).is_err() {
        return STATUS_NO_MEMORY;
    }
    let Ok(id) =
        NEXT_COOKIE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
    else {
        return STATUS_NO_MEMORY;
    };
    if registry::write(cookie.cast(), &id.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    callbacks.push(Arc::new(Registration::new(id, callback, context as usize)));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LdrUnregisterDllNotification(cookie: *mut c_void) -> NTSTATUS {
    let mut callbacks = CALLBACKS.lock().unwrap();
    let Some(index) = callbacks.iter().position(|r| r.cookie == cookie as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let removed = callbacks.remove(index);
    drop(callbacks);
    removed.retire();
    STATUS_SUCCESS
}

// The guest holds a stable pointer across events. Records have the pinned
// Win64 96-byte stride, including four bytes of alignment after ImageName.
#[repr(C)]
struct Unload {
    base: AtomicUsize,
    size: AtomicUsize,
    sequence: AtomicU32,
    timestamp: AtomicU32,
    checksum: AtomicU32,
    name: [AtomicU16; 32],
}

const COUNT: usize = 64;
static RECORD_SIZE: u32 = std::mem::size_of::<Unload>() as u32;
static RECORD_COUNT: u32 = COUNT as u32;
static TRACES: [Unload; COUNT] = [const {
    Unload {
        base: AtomicUsize::new(0),
        size: AtomicUsize::new(0),
        sequence: AtomicU32::new(0),
        timestamp: AtomicU32::new(0),
        checksum: AtomicU32::new(0),
        name: [const { AtomicU16::new(0) }; 32],
    }
}; COUNT];
static NEXT: Mutex<usize> = Mutex::new(0);
static TRACE_PTR: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn RtlGetUnloadEventTrace() -> *mut c_void {
    TRACES.as_ptr().cast_mut().cast()
}

pub unsafe extern "win64" fn RtlGetUnloadEventTraceEx(
    size: *mut *const u32,
    count: *mut *const u32,
    trace: *mut *mut c_void,
) {
    for (out, address) in [
        (size.cast::<u8>(), &raw const RECORD_SIZE as usize),
        (count.cast(), &raw const RECORD_COUNT as usize),
        (trace.cast(), &raw const TRACE_PTR as usize),
    ] {
        let _ = registry::write(out, &address.to_le_bytes());
    }
}

fn metadata(base: usize, bytes: usize) -> Option<(u32, u32)> {
    let dword = |offset: usize| -> Option<u32> {
        if offset.checked_add(4)? > bytes {
            return None;
        }
        let mut field = [0; 4];
        crate::crash::safe_read(base.checked_add(offset)? as u64, &mut field)
            .then(|| u32::from_le_bytes(field))
    };
    if dword(0)? as u16 != 0x5a4d {
        return None;
    }
    let nt = dword(0x3c)? as usize;
    if dword(nt)? != 0x4550 {
        return None;
    }
    Some((dword(nt + 8)?, dword(nt + 24 + 64)?))
}

fn trace_unload(base: usize, size: u32, name: &str) {
    let (timestamp, checksum) = metadata(base, size as usize).unwrap_or_default();
    let mut next = NEXT.lock().unwrap();
    let slot = &TRACES[*next];
    slot.base.store(0, Ordering::Release);
    slot.size.store(size as usize, Ordering::Relaxed);
    slot.timestamp.store(timestamp, Ordering::Relaxed);
    slot.checksum.store(checksum, Ordering::Relaxed);
    slot.sequence.store(*next as u32, Ordering::Relaxed);
    let mut text = name.encode_utf16().take(31);
    for dest in &slot.name {
        dest.store(text.next().unwrap_or(0), Ordering::Relaxed);
    }
    slot.base.store(base, Ordering::Release);
    TRACE_PTR.store(TRACES.as_ptr() as usize, Ordering::Release);
    *next = (*next + 1) % COUNT;
}

fn counted(text: &str) -> (Vec<u16>, UNICODE_STRING) {
    let mut words: Vec<_> = text.encode_utf16().take(32766).chain([0]).collect();
    let bytes = (words.len() * 2) as u16;
    let string = UNICODE_STRING {
        len: bytes - 2,
        max: bytes,
        buf: words.as_mut_ptr(),
    };
    (words, string)
}

/// Called by the loader once per logical acquisition or retirement, with
/// its module-list lock released. Nested notifications take a fresh list.
///
/// # Safety
/// The caller must be on a guest-capable thread with an initialized guest
/// dispatcher, and keep the image mapped during synchronous notification.
pub unsafe fn notify_module(loaded: bool, base: usize, size: u32, path: &str) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if loaded {
        // Module acquisition has already succeeded. A failed probe is
        // diagnostic only and leaves this module without an implicit context.
        let _ = super::manifest_prober::probe_module(base, path);
    } else {
        super::manifest_prober::release_module(base);
        super::alternate_resources::release(base);
        trace_unload(base, size, name);
    }
    let listeners = CALLBACKS.lock().unwrap().clone();
    if listeners.is_empty() {
        return;
    }
    let _active = loaded.then(|| super::manifest_prober::activate_module(base));
    let (_full, full_name) = counted(path);
    let (_short, base_name) = counted(name);
    let info = Notification {
        flags: 0,
        full_name: &full_name,
        base_name: &base_name,
        base,
        size,
    };
    let saved = crate::teb::last_error();
    for listener in listeners {
        listener.dispatch(|callback, context| {
            if !crate::is_unregistered_host_text(callback)
                && inaccessible(callback, 1, false).is_none()
            {
                crate::call_guest8(
                    callback,
                    if loaded { 1 } else { 2 },
                    &info as *const _ as u64,
                    context as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        });
    }
    crate::teb::set_last_error(saved);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::atomic::AtomicBool;

    fn registration() -> Registration {
        Registration {
            callback: 7,
            context: 9,
            cookie: 1,
            activity: Mutex::default(),
            released: Condvar::new(),
        }
    }

    #[test]
    fn recursive_dispatch_can_retire_current_and_pending_records() {
        let a = registration();
        let b = registration();
        let mut calls = Vec::new();
        a.dispatch(|cb, user| {
            calls.push((cb, user));
            a.dispatch(|cb, user| {
                calls.push((cb, user));
                a.retire();
                b.retire();
            });
        });
        a.dispatch(|_, _| panic!("retired callback"));
        b.dispatch(|_, _| panic!("retired callback"));
        assert_eq!(calls, [(7, 9), (7, 9)]);
        assert!(a.activity.lock().unwrap().active.is_empty());
    }

    #[test]
    fn synchronous_retirement_preserves_foreign_context_lifetime() {
        let record = registration();
        let retired = AtomicBool::new(false);
        std::thread::scope(|s| {
            record.dispatch(|_, _| {
                s.spawn(|| {
                    record.retire();
                    retired.store(true, Ordering::Release);
                });
                while !record.activity.lock().unwrap().removed {
                    std::thread::yield_now();
                }
                assert!(!retired.load(Ordering::Acquire));
            });
        });
        assert!(retired.load(Ordering::Acquire));
    }

    #[test]
    fn invalid_callback_leaves_cookie_untouched() {
        unsafe {
            let mut cookie = 17usize as *mut c_void;
            assert_eq!(
                LdrRegisterDllNotification(0, 0, null_mut(), &mut cookie),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cookie as usize, 17);
            assert_eq!(
                LdrUnregisterDllNotification(null_mut()),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn trace_has_stable_win64_indirection_and_metadata() {
        let mut image = [0u8; 256];
        image[..2].copy_from_slice(b"MZ");
        image[60] = 80;
        image[80..82].copy_from_slice(b"PE");
        image[88] = 77;
        image[168] = 99;
        let base = image.as_ptr() as usize;
        assert_eq!(metadata(base, 171), None);
        assert_eq!(metadata(base, 172), Some((77, 99)));
        let old = *NEXT.lock().unwrap();
        unsafe {
            let mut size = std::ptr::null();
            let mut count = std::ptr::null();
            let mut head = null_mut();
            RtlGetUnloadEventTraceEx(&mut size, &mut count, &mut head);
            assert_eq!((*size, *count), (96, 64));
            assert_eq!(std::mem::size_of::<Notification>(), 40);
            trace_unload(base, image.len() as u32, "sample.dll");
            assert_eq!(
                head.cast::<AtomicUsize>()
                    .as_ref()
                    .unwrap()
                    .load(Ordering::Acquire),
                RtlGetUnloadEventTrace() as usize
            );
        }
        let slot = &TRACES[old];
        assert_eq!(slot.base.load(Ordering::Acquire), base);
        assert_eq!(slot.timestamp.load(Ordering::Relaxed), 77);
        assert_eq!(slot.name[10].load(Ordering::Relaxed), 0);
    }
}
