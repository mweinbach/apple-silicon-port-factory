//! inetcomm.dll AMD64 class table entry 18 (0xf9350). The class is
//! nonaggregating even for IID_IUnknown (0x1b4fe).
use super::super::CLASS_E_NOAGGREGATION;
use super::{ras629, ModuleLease, MAX_LIVE_TRANSPORTS};
use crate::com::{
    guid, private::PrivateComTable, register_vtable_once, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::kernel32::guest::{self, OutputBatch};
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, LPVOID, S_OK};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, LazyLock, OnceLock,
};

pub(in crate::misc::inetcomm) const CLSID: Guid = guid("fd853ce9-7f86-11d0-8252-00c04fd85ab4");
static FACTORIES: LazyLock<PrivateComTable<ModuleLease>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_TRANSPORTS));
static LOCKS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn locked() -> bool {
    LOCKS.load(Ordering::Acquire) != 0
}

pub(super) fn overlaps(addr: usize, len: usize) -> bool {
    FACTORIES.overlaps_any(addr, len)
}

fn output(out: *mut LPVOID) -> Option<OutputBatch<1>> {
    if super::overlaps_own_com_header(out as usize, 8) {
        return None;
    }
    OutputBatch::capture([(out as usize, 8)])
}

unsafe fn interface(existing: Option<LPVOID>, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    let Some(slot) = output(out) else {
        return E_POINTER;
    };
    let requested = guest::read(iid.cast()).map(Guid::from_bytes);
    if !slot.publish([&[0; 8]]) {
        return E_POINTER;
    }
    let Ok(iid) = requested else { return E_POINTER };
    if iid != IID_IClassFactory && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let (ptr, state) = if let Some(this) = existing {
        let Some(state) = FACTORIES.pin(this) else {
            return E_INVALIDARG;
        };
        if FACTORIES.add_ref_pinned(this, &state) == 0 {
            return E_FAIL;
        }
        (this, state)
    } else {
        static VT: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VT, || {
            [
                query as *const () as usize,
                retain as *const () as usize,
                release as *const () as usize,
                create as *const () as usize,
                lock as *const () as usize,
            ]
        });
        let state = Arc::new(ModuleLease::new());
        match FACTORIES.alloc(vtbl, state.clone()) {
            Err(hr) => return hr,
            Ok(ptr) => (ptr, state),
        }
    };
    if !slot.publish([&(ptr as usize).to_le_bytes()]) {
        FACTORIES.release_pinned(ptr, &state);
        return E_POINTER;
    }
    S_OK
}

pub(in crate::misc::inetcomm) unsafe fn get(iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    interface(None, iid, out)
}

unsafe extern "win64" fn query(this: LPVOID, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    interface(Some(this), iid, out)
}
unsafe extern "win64" fn retain(this: LPVOID) -> u32 {
    FACTORIES.add_ref(this)
}
unsafe extern "win64" fn release(this: LPVOID) -> u32 {
    FACTORIES.release(this).0
}

unsafe extern "win64" fn create(
    this: LPVOID,
    outer: LPVOID,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    let Some(_state) = FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    if !outer.is_null() {
        return if output(out).is_some_and(|slot| slot.publish([&[0; 8]])) {
            CLASS_E_NOAGGREGATION
        } else {
            E_POINTER
        };
    }
    ras629::create(iid, out)
}

unsafe extern "win64" fn lock(this: LPVOID, enable: BOOL) -> HRESULT {
    let Some(_state) = FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    match LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        if enable != 0 {
            n.checked_add(1)
        } else {
            n.checked_sub(1)
        }
    }) {
        Ok(_) => S_OK,
        Err(_) => E_FAIL,
    }
}
