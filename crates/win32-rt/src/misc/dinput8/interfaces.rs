//! DirectInput 8 class factory and shared ANSI / Unicode COM identity.
//! Adapted from Wine 12.0-rc2 dlls/dinput/dinput.c and device.c
//! (LGPL-2.1-or-later). Copyright 1998 Marcus Meissner, 1998–1999 Lionel
//! Ulmer, 2000–2002 TransGaming Technologies Inc. and 2007 Vitaliy Margolen.

use super::{Guid, CLSID_DIRECTINPUT8, E_NOINTERFACE, E_POINTER, HRESULT, IID_IUNKNOWN, S_OK};
use crate::com::{self, ComObj, IID_IClassFactory};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

struct LiveGuard;

impl LiveGuard {
    fn new() -> Self {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

// Two stable interface addresses, one reference count and one state. The
// Unicode interface is also the canonical IUnknown for both views.
#[repr(C)]
pub(super) struct View<V, T> {
    pub(super) vtbl: *const V,
    pub(super) wide: bool,
    owner: *mut Object<V, T>,
}

struct Object<V, T> {
    unicode: View<V, T>,
    ansi: View<V, T>,
    refs: AtomicU32,
    state: T,
    _live: LiveGuard,
}

impl<V, T> View<V, T> {
    pub(super) fn create(vtbl: &'static V, wide: bool, state: T) -> *mut c_void {
        let view = |wide| Self {
            vtbl,
            wide,
            owner: std::ptr::null_mut(),
        };
        let owner = Box::into_raw(Box::new(Object {
            unicode: view(true),
            ansi: view(false),
            refs: AtomicU32::new(1),
            state,
            _live: LiveGuard::new(),
        }));
        // Establish back pointers only after the allocation is stable, before
        // handing out the first reference. The views never move independently.
        unsafe {
            (*owner).unicode.owner = owner;
            (*owner).ansi.owner = owner;
            Self::address(owner, wide)
        }
    }

    unsafe fn address(owner: *mut Object<V, T>, wide: bool) -> *mut c_void {
        let view = if wide {
            std::ptr::addr_of_mut!((*owner).unicode)
        } else {
            std::ptr::addr_of_mut!((*owner).ansi)
        };
        view.cast()
    }

    pub(super) fn state(&self) -> &T {
        unsafe { &(*self.owner).state }
    }

    pub(super) unsafe fn query(
        &self,
        iid: *const Guid,
        out: *mut *mut c_void,
        unicode: Guid,
        ansi: Guid,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(std::ptr::null_mut());
        if iid.is_null() {
            return E_POINTER;
        }
        let id = iid.read_unaligned();
        if id != IID_IUNKNOWN && id != unicode && id != ansi {
            return E_NOINTERFACE;
        }
        self.add_ref();
        out.write_unaligned(Self::address(self.owner, id != ansi));
        S_OK
    }

    pub(super) fn add_ref(&self) -> u32 {
        unsafe { (*self.owner).refs.fetch_add(1, Ordering::AcqRel) + 1 }
    }

    pub(super) unsafe fn release(this: *mut Self) -> u32 {
        let owner = (*this).owner;
        let refs = (*owner).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if refs == 0 {
            drop(Box::from_raw(owner));
        }
        refs
    }
}

type Factory = *mut ComObj<LiveGuard>;

unsafe extern "win64" fn query(
    this: Factory,
    iid: *const com::Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    com::qi_helper(this, iid, out, &[IID_IClassFactory])
}

unsafe extern "win64" fn create(
    _this: Factory,
    outer: *mut c_void,
    iid: *const com::Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    super::create_instance(CLSID_DIRECTINPUT8.as_ptr(), iid.cast(), outer, out)
        .unwrap_or(E_NOINTERFACE)
}

unsafe extern "win64" fn lock_server(_this: Factory, lock: i32) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ =
            SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
    }
    S_OK
}

pub(super) unsafe fn class_object(
    clsid: *const com::Guid,
    iid: *const com::Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
    if out.is_null() {
        return E_POINTER;
    }
    com::write_null_out(out);
    let Some(id) = com::read_guid(clsid) else {
        return E_POINTER;
    };
    if id.to_bytes() != CLSID_DIRECTINPUT8 {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    let vtbl = com::register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            com::com_add_ref::<LiveGuard> as *const () as usize,
            com::com_release::<LiveGuard> as *const () as usize,
            create as *const () as usize,
            lock_server as *const () as usize,
        ]
    });
    let factory = ComObj::new(vtbl, LiveGuard::new());
    let result = query(factory, iid, out);
    com::com_release(factory);
    result
}

pub(super) fn can_unload() -> bool {
    LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0
}
