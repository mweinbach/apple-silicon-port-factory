//! Asynchronous storage progress connection points. Interfaces follow
//! Wine 12.0-rc2 include/ocidl.idl, include/objidl.idl and winerror.h.
//! Copyright 1999 Paul Quinn and Francis Beaudet, 2002 Ove Kaaven,
//! 2003 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{
    ConnectData, IID_IConnectionPoint, IID_IEnumConnectionPoints, IID_IEnumConnections,
};
use std::sync::atomic::{AtomicU32, Ordering};

pub(super) const NOTIFY: Guid = guid("a9d758a0-4617-11cf-95fc-00aa00680db4");
const NO_CONNECTION: HRESULT = 0x8004_0200u32 as i32;
const CANNOT_CONNECT: HRESULT = 0x8004_0202u32 as i32;
const STG_S_BLOCK: HRESULT = 0x30201;
const STG_S_RETRYNOW: HRESULT = 0x30202;
const STG_S_MONITORING: HRESULT = 0x30203;

type Subscription = (u32, Arc<ComPtr>);

#[derive(Default)]
pub(super) struct Advice {
    next: AtomicU32,
    sinks: Mutex<Vec<Subscription>>,
}

impl Advice {
    fn snapshot(&self) -> Vec<Subscription> {
        self.sinks.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    // Take references before invoking any sink. A monitoring sink may pass
    // control to a later registration, including during a reentrant unadvise.
    pub(super) unsafe fn retry(&self, progress: Progress) -> Hr<bool> {
        let current = progress.available;
        let maximum = progress.expected.unwrap_or(0);
        let accurate = maximum != 0 && maximum <= u32::MAX as u64 && current <= maximum;
        let mut decision = STG_S_MONITORING;
        for (_, sink) in self.snapshot() {
            let owner = decision == STG_S_MONITORING;
            let target = interface::method(sink.as_ptr(), 3)?;
            let hr = crate::call_guest8(
                target,
                sink.as_usize() as u64,
                current.min(u32::MAX as u64),
                maximum.min(u32::MAX as u64),
                accurate as u64,
                owner as u64,
                0,
                0,
                0,
            ) as HRESULT;
            if owner {
                decision = hr;
            }
        }
        match decision {
            STG_S_RETRYNOW => Ok(true),
            STG_S_BLOCK | STG_S_MONITORING => Ok(false),
            hr if hr < 0 => Err(hr),
            _ => Ok(false),
        }
    }
}

unsafe fn root_from_container(this: Object) -> Root {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(ComObj<View>, inner) + std::mem::offset_of!(View, container))
        .cast()
}

unsafe fn root_from_point(this: Object) -> Root {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(ComObj<View>, inner) + std::mem::offset_of!(View, point))
        .cast()
}

unsafe extern "win64" fn container_qi(this: Object, iid: *const Guid, out: Output) -> HRESULT {
    view_qi(root_from_container(this), iid, out)
}
unsafe extern "win64" fn container_add(this: Object) -> u32 {
    com_add_ref(root_from_container(this))
}
unsafe extern "win64" fn container_drop(this: Object) -> u32 {
    com_release(root_from_container(this))
}
unsafe extern "win64" fn enumerate_points(this: Object, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let root = root_from_container(this);
    let point = std::ptr::addr_of_mut!((*root).inner.point).cast();
    let Some(point) = ComPtr::retain(point) else {
        return E_UNEXPECTED;
    };
    out.write_unaligned(enumerator(true, Arc::new(vec![(0, Arc::new(point))]), 0));
    S_OK
}
unsafe extern "win64" fn find(this: Object, iid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !valid(iid, false) {
        return E_POINTER;
    }
    if iid.read_unaligned() != NOTIFY {
        return NO_CONNECTION;
    }
    let root = root_from_container(this);
    com_add_ref(root);
    out.write_unaligned(std::ptr::addr_of_mut!((*root).inner.point).cast());
    S_OK
}
unsafe extern "win64" fn point_qi(this: Object, iid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !valid(iid, false) {
        return E_POINTER;
    }
    if !matches!(iid.read_unaligned(), IID_IUnknown | IID_IConnectionPoint) {
        return E_NOINTERFACE;
    }
    point_add(this);
    out.write_unaligned(this);
    S_OK
}
unsafe extern "win64" fn point_add(this: Object) -> u32 {
    com_add_ref(root_from_point(this))
}
unsafe extern "win64" fn point_drop(this: Object) -> u32 {
    com_release(root_from_point(this))
}
unsafe extern "win64" fn interface_id(_this: Object, out: *mut Guid) -> HRESULT {
    if !valid(out, true) {
        return E_POINTER;
    }
    out.write_unaligned(NOTIFY);
    S_OK
}
unsafe extern "win64" fn container(this: Object, out: Output) -> HRESULT {
    view_qi(root_from_point(this), &IID_IConnectionPointContainer, out)
}
unsafe extern "win64" fn advise(this: Object, sink: Object, cookie: *mut u32) -> HRESULT {
    if !valid(cookie, true) || sink.is_null() {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    let advice = Arc::clone(&ComObj::inner(root_from_point(this)).advice);
    if interface::method(sink, 0).is_err() {
        return E_POINTER;
    }
    let mut pointer = null_mut();
    let hr = crate::com::com_call_qi(sink, &NOTIFY, &mut pointer);
    if hr < 0 || pointer.is_null() {
        return CANNOT_CONNECT;
    }
    if interface::method(pointer, 2).is_err() {
        return E_POINTER;
    }
    let Some(sink) = ComPtr::from_raw(pointer) else {
        return CANNOT_CONNECT;
    };
    if interface::method(pointer, 3).is_err() {
        return CANNOT_CONNECT;
    }
    if !valid(cookie, true) {
        return E_POINTER;
    }
    let mut sinks = advice.sinks.lock().unwrap_or_else(|e| e.into_inner());
    let id = loop {
        let next = advice.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if next != 0 && sinks.iter().all(|(id, _)| *id != next) {
            break next;
        }
    };
    sinks.push((id, Arc::new(sink)));
    cookie.write_unaligned(id);
    S_OK
}
unsafe extern "win64" fn unadvise(this: Object, cookie: u32) -> HRESULT {
    let advice = &ComObj::inner(root_from_point(this)).advice;
    let released = {
        let mut sinks = advice.sinks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = sinks.iter().position(|(id, _)| *id == cookie) else {
            return NO_CONNECTION;
        };
        sinks.remove(index)
    };
    drop(released);
    S_OK
}
unsafe extern "win64" fn enumerate_connections(this: Object, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let items = ComObj::inner(root_from_point(this)).advice.snapshot();
    out.write_unaligned(enumerator(false, Arc::new(items), 0));
    S_OK
}

pub(super) fn container_table() -> *const usize {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            container_qi as *const () as usize,
            container_add as *const () as usize,
            container_drop as *const () as usize,
            enumerate_points as *const () as usize,
            find as *const () as usize,
        ]
    })
}

pub(super) fn point_table() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            point_qi as *const () as usize,
            point_add as *const () as usize,
            point_drop as *const () as usize,
            interface_id as *const () as usize,
            container as *const () as usize,
            advise as *const () as usize,
            unadvise as *const () as usize,
            enumerate_connections as *const () as usize,
        ]
    })
}

struct Enum {
    points: bool,
    items: Arc<Vec<Subscription>>,
    position: Mutex<usize>,
}
type EnumPtr = *mut ComObj<Enum>;

unsafe extern "win64" fn enum_qi(this: EnumPtr, iid: *const Guid, out: Output) -> HRESULT {
    let id = if ComObj::inner(this).points {
        IID_IEnumConnectionPoints
    } else {
        IID_IEnumConnections
    };
    crate::com::qi_helper(this, iid, out, &[id])
}
unsafe extern "win64" fn next(
    this: EnumPtr,
    count: u32,
    out: *mut u8,
    fetched: *mut u32,
) -> HRESULT {
    if count != 1 && fetched.is_null() || !fetched.is_null() && !valid(fetched, true) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let stride = if inner.points {
        size_of::<Object>()
    } else {
        size_of::<ConnectData>()
    };
    let bytes = count as usize * stride;
    if bytes > 0 && (out.is_null() || inaccessible(out as usize, bytes, true).is_some()) {
        return E_POINTER;
    }
    if !fetched.is_null() {
        fetched.write_unaligned(0);
    }
    let items = {
        let mut pos = inner.position.lock().unwrap_or_else(|e| e.into_inner());
        let end = (*pos + count as usize).min(inner.items.len());
        let batch = inner.items[*pos..end].to_vec();
        *pos = end;
        batch
    };
    let points = inner.points;
    let mut batch = Vec::with_capacity(items.len());
    for (cookie, item) in items {
        if interface::method(item.as_ptr(), 1).is_err() {
            return E_POINTER;
        }
        batch.push((cookie, item.as_ref().clone()));
    }
    if !batch.is_empty() && inaccessible(out as usize, batch.len() * stride, true).is_some()
        || !fetched.is_null() && !valid(fetched, true)
    {
        return E_POINTER;
    }
    let size = batch.len() as u32;
    for (i, (cookie, item)) in batch.into_iter().enumerate() {
        let p = out.add(stride * i);
        if points {
            p.cast::<Object>().write_unaligned(item.into_raw());
        } else {
            p.cast::<ConnectData>().write_unaligned(ConnectData {
                punk: item.into_raw(),
                cookie,
                _pad: 0,
            });
        }
    }
    if !fetched.is_null() {
        fetched.write_unaligned(size);
    }
    if size == count {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn skip(this: EnumPtr, count: u32) -> HRESULT {
    let inner = ComObj::inner(this);
    let mut pos = inner.position.lock().unwrap_or_else(|e| e.into_inner());
    let end = *pos + count as usize;
    *pos = end.min(inner.items.len());
    if *pos == end {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn reset(this: EnumPtr) -> HRESULT {
    *ComObj::inner(this)
        .position
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}
unsafe extern "win64" fn copy(this: EnumPtr, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let inner = ComObj::inner(this);
    let position = *inner.position.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(enumerator(inner.points, inner.items.clone(), position));
    S_OK
}

fn enumerator(points: bool, items: Arc<Vec<Subscription>>, position: usize) -> Object {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Enum> as *const () as usize,
            com_release::<Enum> as *const () as usize,
            next as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            copy as *const () as usize,
        ]
    });
    ComObj::new(
        table,
        Enum {
            points,
            items,
            position: Mutex::new(position),
        },
    )
    .cast()
}
