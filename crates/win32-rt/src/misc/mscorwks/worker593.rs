//! CLR 2 workstation AMD64 (06e118566b348194...), NGenCreateNGenWorker
//! RVA 27fa3c, CCorSvcWorker constructor 27fd54, SetPriority 2af1a0.
//! The lifetime interface has two methods and no IUnknown prefix.
use super::zap573;
use crate::{
    com::{guid, private::PrivateComTable, register_vtable_once, Guid, IID_IUnknown},
    kernel32::{
        guest::{self, OutputBatch},
        process,
    },
    misc::combase::interface::MethodWatch,
    types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK},
};
use std::{
    ffi::c_void,
    sync::{Arc, LazyLock, OnceLock},
};

const WORKER: Guid = guid("d1047bc2-67c0-400c-a94c-e64446a67fbe");
type Ptr = *mut c_void;

struct Worker {
    lifetime: usize,
    methods: MethodWatch<2>,
    zapper: OnceLock<Arc<zap573::Zapper>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.zapper.take());
        unsafe {
            if let Ok(unlock) = self.methods.target(1) {
                crate::call_guest8(unlock, self.lifetime as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

// The original server uses one global lifetime pointer. Keep each
// reference paired with the exact object that received the lock call.
static LIVE: LazyLock<PrivateComTable<Worker>> = LazyLock::new(|| PrivateComTable::new(128));

fn output(out: *mut Ptr) -> Option<OutputBatch<1>> {
    if LIVE.overlaps_any(out as usize, 8) {
        return None;
    }
    OutputBatch::capture([(out as usize, 8)])
}

unsafe extern "win64" fn query(this: Ptr, iid: *const Guid, out: *mut Ptr) -> HRESULT {
    let Some(worker) = LIVE.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(dst) = output(out) else {
        return E_POINTER;
    };
    if worker.methods.overlaps(out as usize..out as usize + 8) {
        return E_POINTER;
    }
    let iid = guest::read::<16>(iid.cast()).map(Guid::from_bytes);
    if !matches!(iid, Ok(id) if id == IID_IUnknown || id == WORKER) {
        return if !dst.publish([&[0; 8]]) || iid.is_err() {
            E_POINTER
        } else {
            E_NOINTERFACE
        };
    }
    if LIVE.add_ref_pinned(this, &worker) == 0 {
        return E_INVALIDARG;
    }
    if !dst.publish([&(this as usize).to_le_bytes()]) {
        LIVE.release_pinned(this, &worker);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn add_ref(this: Ptr) -> u32 {
    LIVE.add_ref(this)
}

unsafe extern "win64" fn release(this: Ptr) -> u32 {
    let (refs, retired) = LIVE.release(this);
    drop(retired);
    refs
}

unsafe extern "win64" fn priority(this: Ptr, class: u32) -> HRESULT {
    let Some(_worker) = LIVE.pin(this) else {
        return E_INVALIDARG;
    };
    if matches!(class, 0x100000 | 0x200000) {
        return E_NOTIMPL;
    }
    if process::SetPriorityClass(crate::handles::CURRENT_PROCESS, class) == 0 {
        let code = crate::teb::last_error();
        return if code as i32 > 0 {
            (0x80070000 | (code & 0xffff)) as i32
        } else {
            code as i32
        };
    }
    S_OK
}

unsafe extern "win64" fn optimize(
    _: Ptr,
    _: Ptr,
    _: Ptr,
    _: u32,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    _: *mut Ptr,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn delete(_: Ptr, _: Ptr, _: Ptr) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn display(this: Ptr, name: *const u16) -> HRESULT {
    let Some(worker) = LIVE.pin(this) else {
        return E_INVALIDARG;
    };
    // Initialize outside the OnceLock. Failure must leave it retryable.
    if worker.zapper.get().is_none() {
        match zap573::default_zapper() {
            Ok(zapper) => {
                let _ = worker.zapper.set(zapper);
            }
            Err(hr) => return hr,
        }
    }
    zap573::display(worker.zapper.get().unwrap(), name)
}
unsafe extern "win64" fn dependencies(_: Ptr, _: Ptr, _: u32, _: *mut Ptr) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn stop(this: Ptr) -> HRESULT {
    // CLR2 Stop (4ff510) does not release the server lock. Only the
    // last Release retires a worker. There is no active compilation here.
    if LIVE.pin(this).is_none() {
        E_INVALIDARG
    } else {
        S_OK
    }
}

fn vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            priority as *const () as usize,
            optimize as *const () as usize,
            delete as *const () as usize,
            display as *const () as usize,
            dependencies as *const () as usize,
            stop as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn NGenCreateNGenWorker(
    out: *mut Ptr,
    lifetime: Ptr,
    logger: Ptr,
) -> HRESULT {
    let Some(dst) = output(out) else {
        return E_POINTER;
    };
    if !logger.is_null() {
        return E_NOTIMPL;
    }
    let Ok(methods) = MethodWatch::capture(lifetime, [0, 1]) else {
        return E_POINTER;
    };
    if methods.overlaps(out as usize..out as usize + 8) {
        return E_POINTER;
    }
    let Ok(lock) = methods.target(0) else {
        return E_POINTER;
    };
    crate::call_guest8(lock, lifetime as u64, 0, 0, 0, 0, 0, 0, 0);
    let state = Arc::new(Worker {
        lifetime: lifetime as usize,
        methods,
        zapper: OnceLock::new(),
    });
    if state.methods.target(1).is_err() {
        return E_POINTER;
    }
    let worker = match LIVE.alloc(vtable(), state.clone()) {
        Ok(worker) => worker,
        Err(hr) => return hr,
    };
    if LIVE.overlaps_any(out as usize, 8) || !dst.publish([&(worker as usize).to_le_bytes()]) {
        LIVE.release_pinned(worker, &state);
        return E_POINTER;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[repr(C)]
    struct Lifetime {
        vt: *const usize,
        balance: i32,
        invalidate: Ptr,
    }

    unsafe extern "win64" fn lock(this: *mut Lifetime) {
        (*this).balance += 1;
        let stale = std::mem::replace(&mut (*this).invalidate, null_mut());
        if !stale.is_null() {
            crate::heap::free(stale);
        }
    }

    unsafe extern "win64" fn unlock(this: *mut Lifetime) {
        (*this).balance -= 1;
    }

    #[test]
    fn lifetime_lock_rolls_back_on_output_retirement_and_rejects_changed_callbacks() {
        static VT: OnceLock<[usize; 2]> = OnceLock::new();
        unsafe {
            let mut life = Lifetime {
                vt: register_vtable_once(&VT, || {
                    [lock as *const () as usize, unlock as *const () as usize]
                }),
                balance: 0,
                invalidate: crate::heap::alloc(8, true).cast(),
            };
            let ptr = (&raw mut life).cast();
            assert!(!life.invalidate.is_null());
            assert_eq!(
                NGenCreateNGenWorker(life.invalidate.cast(), ptr, null_mut()),
                E_POINTER
            );
            assert_eq!(life.balance, 0);
            let mut worker = null_mut();
            assert_eq!(NGenCreateNGenWorker(&mut worker, ptr, null_mut()), S_OK);
            assert_eq!(life.balance, 1);
            assert_eq!(query(worker, &WORKER, worker.cast()), E_POINTER);
            assert_eq!(query(worker, &IID_IUnknown, ptr.cast()), E_POINTER);
            assert_eq!(priority(worker, 0xdead), E_INVALIDARG);
            assert_eq!(release(worker), 0);
            assert_eq!(life.balance, 0);
            assert_eq!(NGenCreateNGenWorker(&mut worker, ptr, null_mut()), S_OK);
            let tampered = [lock as *const () as usize; 2];
            life.vt = tampered.as_ptr();
            assert_eq!(release(worker), 0);
            assert_eq!(life.balance, 1);
            assert_eq!(add_ref(worker), 0);
        }
    }
}
