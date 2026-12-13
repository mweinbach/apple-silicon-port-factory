//! Task allocator and IMallocSpy pre/post callbacks.
//! Adapted from Wine 12.0-rc2 dlls/combase/malloc.c (Copyright 1997
//! Marcus Meissner), dlls/ole32/tests/compobj.c and include/objidl.idl.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A spy may reserve an extra header and expose an interior pointer. Track
//! both addresses. Never hand an interior pointer to the process heap, or
//! let a failed resize disconnect a live allocation from its spy. The spy
//! reference is held across the entire pre/heap/post sequence, including
//! during reentrant calls. Never invoke a callback under the registry lock.

use super::lifecycle::observer;
use crate::com::{com_call_slot_raw, guid, ComPtr, Guid};
use crate::types::{E_INVALIDARG, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

const IID_MALLOC_SPY: Guid = guid("0000001d-0000-0000-c000-000000000046");
const CO_E_OBJNOTREG: HRESULT = 0x8004_01fbu32 as i32;
const CO_E_OBJISREG: HRESULT = 0x8004_01fcu32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

struct Block {
    raw: usize,
    requested: usize,
}

struct Registration {
    spy: ComPtr,
    blocks: HashMap<usize, Block>,
    active: usize,
    revoke_pending: bool,
}

static REGISTRATION: Mutex<Option<Registration>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(false);

fn registration() -> MutexGuard<'static, Option<Registration>> {
    REGISTRATION.lock().unwrap_or_else(|e| e.into_inner())
}

pub unsafe extern "win64" fn CoRegisterMallocSpy(object: *mut c_void) -> HRESULT {
    if object.is_null() {
        return E_INVALIDARG;
    }
    if ENABLED.load(Ordering::Acquire) {
        return CO_E_OBJISREG;
    }
    let Ok(spy) = observer(object, &IID_MALLOC_SPY, 14) else {
        return E_INVALIDARG;
    };
    // QI above is external code and can itself register a spy.
    let mut state = registration();
    if state.is_some() {
        return CO_E_OBJISREG;
    }
    *state = Some(Registration {
        spy,
        blocks: HashMap::new(),
        active: 0,
        revoke_pending: false,
    });
    ENABLED.store(true, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn CoRevokeMallocSpy() -> HRESULT {
    let old = {
        let mut state = registration();
        let Some(entry) = state.as_mut() else {
            return CO_E_OBJNOTREG;
        };
        if entry.active != 0 || !entry.blocks.is_empty() {
            entry.revoke_pending = true;
            return E_ACCESSDENIED;
        }
        ENABLED.store(false, Ordering::Release);
        state.take()
    };
    drop(old);
    S_OK
}

struct Operation {
    spy: *mut c_void,
    request: *mut c_void,
    raw: Option<usize>,
}

impl Operation {
    fn begin(request: *mut c_void) -> Option<Self> {
        // The normal heap path needs only the atomic test. A forked shadow
        // must neither acquire process locks nor dispatch a guest callback.
        if !ENABLED.load(Ordering::Acquire) || crate::shadow::heap_on() {
            return None;
        }
        let mut state = registration();
        let entry = state.as_mut()?;
        entry.active += 1;
        Some(Self {
            spy: entry.spy.as_ptr(),
            request,
            raw: entry.blocks.get(&(request as usize)).map(|block| block.raw),
        })
    }

    fn tracked(&self) -> u64 {
        self.raw.is_some() as u64
    }

    fn actual(&self) -> *mut c_void {
        self.raw.unwrap_or(self.request as usize) as *mut c_void
    }

    unsafe fn invoke(&self, slot: usize, args: &[u64]) -> u64 {
        com_call_slot_raw(self.spy, slot, args).unwrap_or(0)
    }

    unsafe fn pre_pointer(&self, slot: usize) -> *mut c_void {
        self.invoke(slot, &[self.request as u64, self.tracked()]) as *mut c_void
    }

    fn forget(&self) {
        if self.raw.is_some() {
            if let Some(state) = registration().as_mut() {
                state.blocks.remove(&(self.request as usize));
            }
        }
    }

    // PostAlloc/PostRealloc may prefix the visible allocation. Check that
    // the full requested extent still fits inside the native block.
    unsafe fn publish(
        &self,
        raw: *mut c_void,
        size: usize,
        visible: *mut c_void,
        requested: usize,
    ) -> *mut c_void {
        if raw.is_null() {
            return null_mut();
        }
        if !visible.is_null()
            && (visible as usize)
                .checked_sub(raw as usize)
                .and_then(|offset| offset.checked_add(requested))
                .is_some_and(|end| end <= size)
        {
            if let Some(entry) = registration().as_mut() {
                entry.blocks.insert(
                    visible as usize,
                    Block {
                        raw: raw as usize,
                        requested,
                    },
                );
                return visible;
            }
        }
        crate::heap::free(raw);
        null_mut()
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        let retired = {
            let mut state = registration();
            let Some(entry) = state.as_mut() else {
                return;
            };
            entry.active -= 1;
            if entry.active == 0 && entry.revoke_pending && entry.blocks.is_empty() {
                ENABLED.store(false, Ordering::Release);
                state.take()
            } else {
                None
            }
        };
        drop(retired);
    }
}

pub(in crate::misc) unsafe fn owns(p: *mut c_void) -> bool {
    extent(p).is_some()
}

// Wire validation must never call an untrusted IMallocSpy::GetSize.
pub(in crate::misc) unsafe fn extent(p: *mut c_void) -> Option<usize> {
    if ENABLED.load(Ordering::Acquire) && !crate::shadow::heap_on() {
        if let Some(block) = registration()
            .as_ref()
            .and_then(|entry| entry.blocks.get(&(p as usize)))
        {
            return Some(block.requested);
        }
    }
    crate::heap::size(p)
}

pub(in crate::misc) unsafe fn alloc(requested: usize) -> *mut c_void {
    let Some(op) = Operation::begin(null_mut()) else {
        return crate::heap::alloc(requested, false);
    };
    let size = op.invoke(3, &[requested as u64]) as usize;
    if size < requested {
        return null_mut();
    }
    let raw = crate::heap::alloc(size, false);
    let visible = op.invoke(4, &[raw as u64]) as *mut c_void;
    op.publish(raw, size, visible, requested)
}

pub(in crate::misc) unsafe fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let Some(op) = Operation::begin(p) else {
        crate::heap::free(p);
        return;
    };
    let actual = op.pre_pointer(5);
    if actual == op.actual() && crate::heap::free(actual) {
        op.forget();
    }
    op.invoke(6, &[op.tracked()]);
}

unsafe fn resize(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        crate::heap::alloc(size, false)
    } else if size == 0 {
        crate::heap::free(p);
        null_mut()
    } else {
        crate::heap::realloc(p, size, false, false)
    }
}

pub(in crate::misc) unsafe fn realloc(p: *mut c_void, requested: usize) -> *mut c_void {
    let Some(op) = Operation::begin(p) else {
        return resize(p, requested);
    };
    let mut actual = p;
    let size = op.invoke(
        7,
        &[
            p as u64,
            requested as u64,
            (&mut actual as *mut *mut c_void) as u64,
            op.tracked(),
        ],
    ) as usize;
    if actual != op.actual() || size < requested {
        return null_mut();
    }
    if requested == 0 && !actual.is_null() {
        if crate::heap::free(actual) {
            op.forget();
        }
        op.invoke(8, &[0, op.tracked()]);
        return null_mut();
    }
    let raw = resize(actual, size);
    if !raw.is_null() {
        op.forget();
    }
    let visible = op.invoke(8, &[raw as u64, op.tracked()]) as *mut c_void;
    op.publish(raw, size, visible, requested)
}

pub(in crate::misc) unsafe fn get_size(p: *mut c_void) -> usize {
    if p.is_null() {
        return usize::MAX;
    }
    let Some(op) = Operation::begin(p) else {
        return crate::heap::size(p).unwrap_or(usize::MAX);
    };
    let actual = op.pre_pointer(9);
    let size = if actual == op.actual() {
        crate::heap::size(actual).unwrap_or(usize::MAX)
    } else {
        usize::MAX
    };
    op.invoke(10, &[size as u64, op.tracked()]) as usize
}

pub(in crate::misc) unsafe fn did_alloc(p: *mut c_void) -> i32 {
    if p.is_null() {
        return -1;
    }
    let Some(op) = Operation::begin(p) else {
        return crate::heap::is_ours(p) as i32;
    };
    let actual = op.pre_pointer(11);
    let allocated = actual == op.actual() && crate::heap::is_ours(actual);
    op.invoke(12, &[actual as u64, op.tracked(), allocated as u64]) as i32
}

pub(in crate::misc) unsafe fn heap_minimize() {
    if let Some(op) = Operation::begin(null_mut()) {
        op.invoke(13, &[]);
        op.invoke(14, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_release, qi_helper, register_vtable_once, ComObj,
    };
    use crate::misc::{combase, ole32};
    use std::sync::{
        atomic::{AtomicI32, AtomicU32},
        OnceLock,
    };

    #[derive(Default)]
    struct Spy {
        calls: AtomicU32,
        revoke: AtomicI32,
    }

    type Object = *mut ComObj<Spy>;
    type Pointer = *mut c_void;
    const PREFIX: usize = 16;

    unsafe fn note(this: Object, slot: u32) {
        ComObj::inner(this)
            .calls
            .fetch_or(1 << slot, Ordering::Relaxed);
    }

    unsafe extern "win64" fn qi(this: Object, iid: *const Guid, out: *mut Pointer) -> HRESULT {
        qi_helper(this, iid, out, &[IID_MALLOC_SPY])
    }

    unsafe extern "win64" fn before_alloc(this: Object, n: usize) -> usize {
        note(this, 3);
        if n == 13 {
            0
        } else {
            n.checked_add(PREFIX).unwrap_or(0)
        }
    }

    unsafe fn adjusted(p: Pointer) -> Pointer {
        if p.is_null() {
            null_mut()
        } else {
            p.cast::<u8>().add(PREFIX).cast()
        }
    }

    unsafe fn original(p: Pointer, tracked: i32) -> Pointer {
        if tracked == 0 {
            p
        } else {
            p.cast::<u8>().sub(PREFIX).cast()
        }
    }

    unsafe extern "win64" fn after_alloc(this: Object, p: Pointer) -> Pointer {
        note(this, 4);
        adjusted(p)
    }

    unsafe extern "win64" fn before_free(this: Object, p: Pointer, tracked: i32) -> Pointer {
        note(this, 5);
        if tracked != 0 {
            // Revocation while a pre/post sequence is in flight must not
            // release this object from underneath its own vtable call.
            ComObj::inner(this)
                .revoke
                .store(CoRevokeMallocSpy(), Ordering::Release);
        }
        original(p, tracked)
    }

    unsafe extern "win64" fn after_free(this: Object, tracked: i32) {
        note(this, 6);
        if tracked == 0 {
            note(this, 15);
        }
    }

    unsafe extern "win64" fn before_resize(
        this: Object,
        p: Pointer,
        n: usize,
        out: *mut Pointer,
        tracked: i32,
    ) -> usize {
        note(this, 7);
        out.write_unaligned(original(p, tracked));
        if n == 13 {
            0
        } else {
            n.checked_add(PREFIX).unwrap_or(0)
        }
    }

    unsafe extern "win64" fn after_resize(this: Object, p: Pointer, tracked: i32) -> Pointer {
        if tracked != 0 {
            note(this, 8);
        }
        adjusted(p)
    }

    unsafe extern "win64" fn before_size(this: Object, p: Pointer, tracked: i32) -> Pointer {
        note(this, 9);
        original(p, tracked)
    }

    unsafe extern "win64" fn after_size(this: Object, n: usize, tracked: i32) -> usize {
        note(this, 10);
        if tracked == 0 {
            n
        } else {
            n.saturating_sub(PREFIX)
        }
    }

    unsafe extern "win64" fn before_did(this: Object, p: Pointer, tracked: i32) -> Pointer {
        note(this, 11);
        original(p, tracked)
    }

    unsafe extern "win64" fn after_did(
        this: Object,
        _p: Pointer,
        _tracked: i32,
        actual: i32,
    ) -> i32 {
        note(this, 12);
        actual
    }

    unsafe extern "win64" fn before_min(this: Object) {
        note(this, 13);
    }

    unsafe extern "win64" fn after_min(this: Object) {
        note(this, 14);
    }

    fn new_spy() -> Object {
        static VT: OnceLock<[usize; 15]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                qi as *const () as usize,
                com_add_ref::<Spy> as *const () as usize,
                com_release::<Spy> as *const () as usize,
                before_alloc as *const () as usize,
                after_alloc as *const () as usize,
                before_free as *const () as usize,
                after_free as *const () as usize,
                before_resize as *const () as usize,
                after_resize as *const () as usize,
                before_size as *const () as usize,
                after_size as *const () as usize,
                before_did as *const () as usize,
                after_did as *const () as usize,
                before_min as *const () as usize,
                after_min as *const () as usize,
            ]
        });
        ComObj::new(table, Spy::default())
    }

    #[test]
    fn task_allocator_preserves_adjusted_blocks_and_delays_reentrant_revoke() {
        unsafe {
            let register: unsafe extern "win64" fn(Pointer) -> HRESULT = CoRegisterMallocSpy;
            let revoke: unsafe extern "win64" fn() -> HRESULT = CoRevokeMallocSpy;
            let object = new_spy();
            assert_eq!(revoke(), CO_E_OBJNOTREG);
            assert_eq!(register(null_mut()), E_INVALIDARG);
            let old = ole32::CoTaskMemAlloc(7);
            assert!(!old.is_null());
            assert_eq!(register(object.cast()), S_OK);
            assert_eq!(register(object.cast()), CO_E_OBJISREG);
            assert_eq!(ComObj::ref_count(object), 2);
            let mut heap = null_mut();
            assert_eq!(ole32::CoGetMalloc(1, &mut heap), S_OK);
            let call = |slot, args: &[u64]| com_call_slot_raw(heap, slot, args).unwrap();
            combase::CoTaskMemFree(null_mut());
            assert_eq!(call(6, &[0]), usize::MAX as u64);
            assert_eq!(call(7, &[0]) as i32, -1);
            assert_eq!(ComObj::inner(object).calls.load(Ordering::Acquire), 0);
            assert_eq!(call(6, &[old as u64]), 7);
            ole32::CoTaskMemFree(old);
            assert!(ole32::CoTaskMemAlloc(13).is_null());
            let p = combase::CoTaskMemAlloc(24);
            assert!(!p.is_null());
            p.cast::<u32>().write_unaligned(0xabcd_0123);
            assert_eq!(extent(p), Some(24));
            assert_eq!(call(6, &[p as u64]), 24);
            assert_eq!(call(7, &[p as u64]) as i32, 1);
            assert!(ole32::CoTaskMemRealloc(p, 13).is_null());
            assert_eq!(extent(p), Some(24));
            assert_eq!(revoke(), E_ACCESSDENIED);
            let grown = call(4, &[p as u64, 64]) as Pointer;
            assert!(!grown.is_null());
            assert_eq!(extent(grown), Some(64));
            assert_eq!(grown.cast::<u32>().read_unaligned(), 0xabcd_0123);
            call(8, &[]);
            call(5, &[grown as u64]);
            assert_eq!(ComObj::inner(object).calls.load(Ordering::Acquire), 0xfff8);
            assert_eq!(
                ComObj::inner(object).revoke.load(Ordering::Acquire),
                E_ACCESSDENIED
            );
            assert_eq!(ComObj::ref_count(object), 1);
            assert_eq!(revoke(), CO_E_OBJNOTREG);
            assert_eq!(register(object.cast()), S_OK);
            let zero = call(3, &[0]) as Pointer;
            assert!(!zero.is_null());
            assert_eq!(extent(zero), Some(0));
            assert!(combase::CoTaskMemRealloc(zero, 0).is_null());
            assert_eq!(revoke(), S_OK);
            assert_eq!(ComObj::release(object), 0);
            com_call_release(heap);
        }
    }
}
