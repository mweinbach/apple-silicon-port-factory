//! MFCreateMFByteStreamWrapper gives a client a private Close boundary.
//! Adapted from Wine 12.0-rc2 dlls/mfplat/main.c (Copyright 2014 Austin
//! English, LGPL-2.1-or-later) and include/{mfidl,mfobjects}.idl.

use super::super::IID_IMFMediaEventGenerator;
use super::{IID_IMFAttributes, IID_IMFByteStream, MF_E_INVALIDREQUEST};
use crate::com::{com_call_slot_raw, guid, read_guid, register_vtable, ComPtr, Guid, IID_IUnknown};
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

const CACHE: Guid = guid("f5042ea4-7a96-4a75-aa7b-2be1ef7f88d5");
const BUFFERING: Guid = guid("6d66d782-1d4f-4db7-8c63-cb8c77f1ef5e");
const TIME_SEEK: Guid = guid("64976bfa-fb61-4041-9069-8c9a5f659beb");
const SAMPLE_OUTPUT: Guid = guid("8feed468-6f7e-440d-869a-49bdd283ad0d");
const PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

struct Wrapper {
    refs: AtomicU32,
    closed: AtomicBool,
    // Once published, interface addresses remain stable until final Release.
    views: Box<[View]>,
}

#[repr(C)]
struct View {
    vtbl: *const usize,
    owner: *mut Wrapper,
    iid: Guid,
    target: ComPtr,
}

unsafe extern "win64" fn query(
    this: *mut View,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    let Some(view) = this.as_ref() else {
        return E_INVALIDARG;
    };
    let owner = &*view.owner;
    let requested = if iid == IID_IUnknown {
        IID_IMFByteStream
    } else {
        iid
    };
    let Some(v) = owner.views.iter().find(|v| v.iid == requested) else {
        return E_NOINTERFACE;
    };
    owner.refs.fetch_add(1, Ordering::AcqRel);
    out.write_unaligned(std::ptr::from_ref(v).cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn add_ref(this: *mut View) -> u32 {
    let Some(view) = this.as_ref() else {
        return 0;
    };
    (*view.owner).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release(this: *mut View) -> u32 {
    let Some(view) = this.as_ref() else {
        return 0;
    };
    let owner = view.owner;
    let refs = (*owner).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if refs == 0 {
        drop(Box::from_raw(owner));
    }
    refs
}

unsafe extern "win64" fn close(this: *mut View) -> HRESULT {
    let Some(view) = this.as_ref() else {
        return E_INVALIDARG;
    };
    (*view.owner).closed.store(true, Ordering::Release);
    S_OK
}

// Register exact Win64 prototypes. Each forwarded call uses its own QI-acquired
// interface, so it also works when the guest exposes secondary COM vtables.
macro_rules! forward {
    ($index:literal $(, $arg:ident : $ty:ty)*) => {{
        unsafe extern "win64" fn thunk(this: *mut View, $($arg: $ty),*) -> HRESULT {
            let Some(view) = this.as_ref() else { return E_INVALIDARG; };
            if view.iid == IID_IMFByteStream && (*view.owner).closed.load(Ordering::Acquire) {
                return MF_E_INVALIDREQUEST;
            }
            com_call_slot_raw(view.target.as_ptr(), $index, &[$($arg as u64),*])
                .map_or(E_NOTIMPL, |hr| hr as HRESULT)
        }
        thunk as *const () as usize
    }};
}

macro_rules! table {
    ($n:literal, $($entry:expr),+ $(,)?) => {{
        static TABLE: OnceLock<[usize; $n]> = OnceLock::new();
        TABLE.get_or_init(|| register_vtable([
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            $($entry),+
        ])).as_ptr()
    }};
}

unsafe extern "win64" fn set_double(this: *mut View, key: *const Guid, value: f64) -> HRESULT {
    let Some(view) = this.as_ref() else {
        return E_INVALIDARG;
    };
    let target = view.target.as_ptr();
    let vtbl = target.cast::<*const usize>().read_unaligned();
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = vtbl.add(23).read_unaligned();
    if method == 0 {
        return E_NOTIMPL;
    }
    let bits = value.to_bits();
    crate::call_guest8_xmm(
        method,
        target as u64,
        key as u64,
        bits,
        0,
        0,
        0,
        0,
        0,
        [0, 0, u128::from(bits), 0],
    )
    .0 as HRESULT
}
crate::win64_bridge!(fn set_double(*mut View, *const Guid, f64) -> HRESULT);

fn stream_vtable() -> *const usize {
    table!(
        18,
        forward!(3, flags: *mut u32),
        forward!(4, len: *mut u64),
        forward!(5, len: u64),
        forward!(6, pos: *mut u64),
        forward!(7, pos: u64),
        forward!(8, end: *mut BOOL),
        forward!(9, data: *mut u8, size: u32, count: *mut u32),
        forward!(10, data: *mut u8, size: u32, callback: *mut c_void, state: *mut c_void),
        forward!(11, result: *mut c_void, count: *mut u32),
        forward!(12, data: *const u8, size: u32, count: *mut u32),
        forward!(13, data: *const u8, size: u32, callback: *mut c_void, state: *mut c_void),
        forward!(14, result: *mut c_void, count: *mut u32),
        forward!(15, origin: u32, offset: i64, flags: u32, pos: *mut u64),
        forward!(16),
        close as *const () as usize,
    )
}

fn attr_vtable() -> *const usize {
    table!(
        33,
        forward!(3, key: *const Guid, value: *mut u8),
        forward!(4, key: *const Guid, ty: *mut u32),
        forward!(5, key: *const Guid, val: *const u8, equal: *mut BOOL),
        forward!(6, other: *mut c_void, kind: u32, equal: *mut BOOL),
        forward!(7, key: *const Guid, value: *mut u32),
        forward!(8, key: *const Guid, value: *mut u64),
        forward!(9, key: *const Guid, value: *mut f64),
        forward!(10, key: *const Guid, value: *mut Guid),
        forward!(11, key: *const Guid, len: *mut u32),
        forward!(12, key: *const Guid, data: *mut u16, size: u32, len: *mut u32),
        forward!(13, key: *const Guid, data: *mut *mut u16, len: *mut u32),
        forward!(14, key: *const Guid, len: *mut u32),
        forward!(15, key: *const Guid, data: *mut u8, size: u32, len: *mut u32),
        forward!(16, key: *const Guid, data: *mut *mut u8, len: *mut u32),
        forward!(17, key: *const Guid, iid: *const Guid, out: *mut *mut c_void),
        forward!(18, key: *const Guid, value: *const u8),
        forward!(19, key: *const Guid),
        forward!(20),
        forward!(21, key: *const Guid, value: u32),
        forward!(22, key: *const Guid, value: u64),
        crate::bridge_entry!(set_double) as usize,
        forward!(24, key: *const Guid, value: *const Guid),
        forward!(25, key: *const Guid, value: *const u16),
        forward!(26, key: *const Guid, data: *const u8, size: u32),
        forward!(27, key: *const Guid, value: *mut c_void),
        forward!(28),
        forward!(29),
        forward!(30, count: *mut u32),
        forward!(31, index: u32, key: *mut Guid, value: *mut u8),
        forward!(32, dest: *mut c_void),
    )
}

pub unsafe extern "win64" fn MFCreateMFByteStreamWrapper(
    stream: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(stream) = ComPtr::retain(stream) else {
        return E_POINTER;
    };
    let optional = [
        (CACHE, table!(4, forward!(3))),
        (
            BUFFERING,
            table!(
                6,
                forward!(3, params: *mut c_void),
                forward!(4, enable: BOOL),
                forward!(5)
            ),
        ),
        (
            IID_IMFMediaEventGenerator,
            table!(
                7,
                forward!(3, flags: u32, event: *mut *mut c_void),
                forward!(4, callback: *mut c_void, state: *mut c_void),
                forward!(5, result: *mut c_void, event: *mut *mut c_void),
                forward!(6, kind: u32, ext: *const Guid, status: HRESULT, value: *const u8)
            ),
        ),
        (
            TIME_SEEK,
            table!(
                6,
                forward!(3, supported: *mut BOOL),
                forward!(4, pos: u64),
                forward!(5, start: *mut u64, stop: *mut u64, duration: *mut u64)
            ),
        ),
        (
            SAMPLE_OUTPUT,
            table!(
                6,
                forward!(3, sample: *mut c_void, callback: *mut c_void, state: *mut c_void),
                forward!(4, result: *mut c_void),
                forward!(5)
            ),
        ),
        (
            PROPERTY_STORE,
            table!(
                8,
                forward!(3, count: *mut u32),
                forward!(4, index: u32, key: *mut c_void),
                forward!(5, key: *const c_void, value: *mut u8),
                forward!(6, key: *const c_void, value: *const u8),
                forward!(7)
            ),
        ),
        (IID_IMFAttributes, attr_vtable()),
    ];
    let mut views = vec![View {
        vtbl: stream_vtable(),
        owner: null_mut(),
        iid: IID_IMFByteStream,
        target: stream,
    }];
    for (iid, vtbl) in optional {
        if let Ok(target) = views[0].target.query_interface(&iid) {
            views.push(View {
                vtbl,
                owner: null_mut(),
                iid,
                target,
            });
        }
    }
    let owner = Box::into_raw(Box::new(Wrapper {
        refs: AtomicU32::new(1),
        closed: AtomicBool::new(false),
        views: views.into_boxed_slice(),
    }));
    let views = &mut (*owner).views;
    for view in views.iter_mut() {
        view.owner = owner;
    }
    out.write_unaligned(views.as_mut_ptr().cast());
    S_OK
}
