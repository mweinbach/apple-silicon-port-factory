//! combase 22621.317 AMD64: InternalCoRegisterSurrogatedObject (1b1db0)
//! and CDllHost::STAWorkerLoop (588e3, 171f7e, 5884a). The intrusive list
//! exposed through ReservedForOle is only a mirror. Never traverse guest links.

use super::{
    current_apartment_id, interface::MethodWatch, ole32, ole_tls, ApartmentId, CO_E_NOTINITIALIZED,
};
use crate::com::{guid, Guid};
use crate::heap::ProcessView;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::types::{E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, HWND, S_OK};
use crate::user32::{window, MSG};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Weak};

const ACTIVE_OBJECT: Guid = guid("00000117-0000-0000-c000-000000000046");
const LIMIT: usize = 128;

struct Registration {
    object: usize,
    methods: MethodWatch<3>,
    node: ProcessView,
    window: RefCell<Option<(usize, Weak<window::Window>)>>,
    retired: Cell<bool>,
}

thread_local! {
    static OBJECTS: RefCell<Vec<Rc<Registration>>> = const { RefCell::new(Vec::new()) };
    static QUERYING: Cell<bool> = const { Cell::new(false) };
}

impl Registration {
    unsafe fn call(&self, slot: usize, arg: usize) -> Option<HRESULT> {
        if self.retired.get() {
            return None;
        }
        let method = self.methods.target(slot).ok()?;
        let hr = crate::call_guest8(method, self.object as u64, arg as u64, 0, 0, 0, 0, 0, 0);
        (!self.retired.get()).then_some(hr as HRESULT)
    }

    unsafe fn hwnd(&self) -> Option<usize> {
        if let Some((hwnd, owner)) = self.window.borrow().as_ref() {
            return window::get(*hwnd)
                .filter(|live| owner.ptr_eq(&Arc::downgrade(live)))
                .map(|_| *hwnd);
        }
        let out = ProcessView::new(8)?;
        if self.call(3, out.as_ptr() as usize)? != S_OK {
            return None;
        }
        let hwnd = out.as_ptr().cast::<usize>().read_unaligned();
        let live = window::get(hwnd).filter(|w| w.tid == GetCurrentThreadId())?;
        self.window.replace(Some((hwnd, Arc::downgrade(&live))));
        self.node
            .as_ptr()
            .cast::<usize>()
            .add(1)
            .write_unaligned(hwnd);
        Some(hwnd)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // A snapshot held by translate defers Release past a reentrant
        // uninitialization. A late native TLS destructor cannot run guest code.
        if self.retired.get() {
            unsafe {
                if let Ok(release) = self.methods.target(2) {
                    crate::call_guest8(release, self.object as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

pub(super) fn clear() {
    let Ok(mut entries) = OBJECTS.try_with(RefCell::take) else {
        return;
    };
    if entries.is_empty() {
        return;
    }
    ole_tls::set_surrogates(0);
    for entry in &entries {
        entry.retired.set(true);
    }
    while let Some(entry) = entries.pop() {
        drop(entry);
    }
}

pub unsafe extern "win64" fn InternalCoRegisterSurrogatedObject(object: *mut c_void) -> HRESULT {
    let id = current_apartment_id();
    if ole32::thread_state_closing() || QUERYING.replace(true) {
        return super::E_UNEXPECTED;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            QUERYING.set(false);
        }
    }
    let _guard = Guard;
    let Ok(qi) = MethodWatch::capture(object, [0]).and_then(|w| w.target(0)) else {
        return E_POINTER;
    };
    let Some(args) = ProcessView::new(24) else {
        return E_OUTOFMEMORY;
    };
    let iid = args.as_ptr().cast::<Guid>();
    iid.write_unaligned(ACTIVE_OBJECT);
    let out = iid.add(1).cast::<*mut c_void>();
    let hr =
        crate::call_guest8(qi, object as u64, iid as u64, out as u64, 0, 0, 0, 0, 0) as HRESULT;
    if hr != S_OK {
        return if hr == E_NOINTERFACE { S_OK } else { hr };
    }
    let active = out.read_unaligned();
    let Ok(release) = MethodWatch::capture(active, [2]) else {
        return E_POINTER;
    };
    let install = || -> Result<(), HRESULT> {
        let methods = MethodWatch::capture(active, [2, 3, 5])?;
        if !matches!(id, Some(ApartmentId::Sta(_)))
            || current_apartment_id() != id
            || ole32::thread_state_closing()
        {
            return Err(CO_E_NOTINITIALIZED);
        }
        let mut tls = std::ptr::null_mut();
        let hr = ole_tls::InternalTlsAllocData(&mut tls);
        if hr != S_OK {
            return Err(hr);
        }
        let node = ProcessView::new(24).ok_or(E_OUTOFMEMORY)?;
        OBJECTS.with_borrow_mut(|list| {
            if list.len() >= LIMIT || list.try_reserve(1).is_err() {
                return Err(E_OUTOFMEMORY);
            }
            let prev = list.last().map_or(0, |e| e.node.as_ptr() as usize);
            node.as_ptr()
                .cast::<[usize; 3]>()
                .write_unaligned([active as usize, 0, prev]);
            if !ole_tls::set_surrogates(node.as_ptr() as usize) {
                return Err(E_POINTER);
            }
            list.push(Rc::new(Registration {
                object: active as usize,
                methods,
                node,
                window: RefCell::new(None),
                retired: Cell::new(false),
            }));
            Ok(())
        })
    };
    if let Err(hr) = install() {
        if let Ok(target) = release.target(2) {
            crate::call_guest8(target, active as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        return hr;
    }
    S_OK
}

pub(super) unsafe fn translate(msg: &MSG) -> bool {
    if !(0x100..=0x109).contains(&msg.message) {
        return false;
    }
    let Some(target) = window::get(msg.hwnd).filter(|w| w.tid == GetCurrentThreadId()) else {
        return false;
    };
    let registrations = OBJECTS.with_borrow(Clone::clone);
    for entry in registrations.iter().rev() {
        let parent = entry.hwnd();
        if !window::get(msg.hwnd).is_some_and(|w| Arc::ptr_eq(&target, &w)) {
            return true; // GetWindow destroyed or replaced the destination.
        }
        let Some(parent) = parent else { continue };
        if parent != msg.hwnd && window::IsChild(parent as HWND, msg.hwnd as HWND) == 0 {
            continue;
        }
        let Some(copy) = ProcessView::new(size_of::<MSG>()) else {
            return false;
        };
        copy.as_ptr().cast::<MSG>().write_unaligned(*msg);
        return entry.call(5, copy.as_ptr() as usize) == Some(S_OK)
            || !window::get(msg.hwnd).is_some_and(|w| Arc::ptr_eq(&target, &w));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{CoInitializeEx, CoUninitialize};
    use std::ptr::null_mut;

    #[repr(C)]
    struct Active {
        table: *const usize,
        hwnd: usize,
        refs: u32,
        probes: u32,
        keys: Vec<usize>,
    }

    unsafe extern "win64" fn query(
        this: *mut Active,
        iid: *const Guid,
        out: *mut *mut Active,
    ) -> HRESULT {
        if iid.read_unaligned() != ACTIVE_OBJECT {
            return E_NOINTERFACE;
        }
        (*this).refs += 1;
        out.write_unaligned(this);
        S_OK
    }
    unsafe extern "win64" fn release(this: *mut Active) -> u32 {
        (*this).refs -= 1;
        (*this).refs
    }
    unsafe extern "win64" fn get_window(this: *mut Active, out: *mut usize) -> HRESULT {
        (*this).probes += 1;
        out.write_unaligned((*this).hwnd);
        S_OK
    }
    unsafe extern "win64" fn key(this: *mut Active, msg: *const MSG) -> HRESULT {
        let code = msg.read_unaligned().wparam;
        (*this).keys.push(code);
        if code == 65 {
            S_OK
        } else {
            1
        }
    }

    #[test]
    fn accelerator_uses_first_match_and_private_ownership() {
        unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            let class = crate::strings::to_wide_z("Static");
            let create = |style, parent| {
                window::CreateWindowExW(
                    0,
                    class.as_ptr(),
                    std::ptr::null(),
                    style,
                    0,
                    0,
                    8,
                    8,
                    parent,
                    0,
                    null_mut(),
                    null_mut(),
                )
            };
            let parent = create(0, window::HWND_MESSAGE as HWND);
            let child = create(0x4000_0000, parent);
            assert!(!parent.is_null() && !child.is_null());
            static TABLE: std::sync::OnceLock<[usize; 6]> = std::sync::OnceLock::new();
            let table = crate::com::register_vtable_once(&TABLE, || {
                [
                    query as *const () as usize,
                    0,
                    release as *const () as usize,
                    get_window as *const () as usize,
                    0,
                    key as *const () as usize,
                ]
            });
            let active = || Active {
                table,
                hwnd: parent as usize,
                refs: 1,
                probes: 0,
                keys: vec![],
            };
            let mut objects = [active(), active()];
            for obj in &mut objects {
                assert_eq!(
                    InternalCoRegisterSurrogatedObject(std::ptr::from_mut(obj).cast()),
                    S_OK
                );
                assert_eq!(obj.refs, 2);
            }
            let mut tls = null_mut();
            assert_eq!(ole_tls::InternalTlsAllocData(&mut tls), S_OK);
            let head = tls.add(0x148).cast::<*mut usize>().read_unaligned();
            assert_eq!(
                head.read_unaligned(),
                std::ptr::addr_of!(objects[1]) as usize
            );
            head.add(2).write_unaligned(1);
            let mut msg = MSG {
                hwnd: child as usize,
                message: 0x100,
                wparam: 65,
                ..MSG::default()
            };
            assert!(translate(&msg));
            assert_eq!(head.add(1).read_unaligned(), parent as usize);
            msg.wparam = 66;
            assert!(!translate(&msg));
            assert_eq!(objects[1].keys, [65, 66]);
            assert_eq!(objects[1].probes, 1);
            assert_eq!(objects[0].probes, 0);
            assert_ne!(window::DestroyWindow(parent), 0);
            CoUninitialize();
            assert!(objects.iter().all(|o| o.refs == 1));
            assert_eq!(tls.add(0x148).cast::<usize>().read_unaligned(), 0);
            ole_tls::CleanupTlsOleState(tls);
        }
    }
}
