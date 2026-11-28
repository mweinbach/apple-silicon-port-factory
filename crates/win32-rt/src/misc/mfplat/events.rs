//! `IMFMediaEvent` and `IMFMediaEventQueue` COM implementations for `mfplat.dll`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::async_work::{
    async_result_set_object, callback_preferred_queue, create_async_result, put_work_item_ex,
};
use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use super::{
    IID_IMFMediaEvent, IID_IMFMediaEventQueue, MF_EVENT_FLAG_NO_WAIT, MF_E_MULTIPLE_SUBSCRIBERS,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_SHUTDOWN,
};

const VT_UNKNOWN: u16 = 13;

// ============================================================================
// IMFMediaEvent (inherits IMFAttributes, slots 33..37)
// ============================================================================

#[repr(C)]
struct MediaEventObj {
    hdr: AttrHeader,
    event_type: u32,
    extended_type: Guid,
    status: HRESULT,
    /// Immutable 24-byte Win64 `PROPVARIANT` deep-copied on creation, cleared in `Drop`.
    value: [u8; 24],
}

impl Drop for MediaEventObj {
    fn drop(&mut self) {
        unsafe {
            let _ = PropVariantClear(self.value.as_mut_ptr());
        }
    }
}

#[inline]
unsafe fn event_ref<'a>(this: usize) -> Option<&'a MediaEventObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const MediaEventObj))
    }
}

unsafe extern "win64" fn media_event_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFMediaEvent))
}

unsafe extern "win64" fn media_event_get_type(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(ev) = event_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, ev.event_type);
    S_OK
}

unsafe extern "win64" fn media_event_get_extended_type(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(ev) = event_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, ev.extended_type);
    S_OK
}

unsafe extern "win64" fn media_event_get_status(this: usize, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(ev) = event_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, ev.status);
    S_OK
}

unsafe extern "win64" fn media_event_get_value(this: usize, pv_out: *mut u8) -> HRESULT {
    if pv_out.is_null() {
        return E_POINTER;
    }
    let Some(ev) = event_ref(this) else {
        return E_INVALIDARG;
    };
    PropVariantCopy(pv_out, ev.value.as_ptr())
}

pub(super) fn media_event_vtable() -> &'static [usize; 37] {
    static VTBL: OnceLock<[usize; 37]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<MediaEventObj>(media_event_qi as *const () as usize);
        let mut full = [0usize; 37];
        full[..33].copy_from_slice(&base);
        full[33] = media_event_get_type as *const () as usize;
        full[34] = media_event_get_extended_type as *const () as usize;
        full[35] = media_event_get_status as *const () as usize;
        full[36] = media_event_get_value as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_media_event(
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(ext_guid) = read_guid(guid_extended_type) else {
        return E_POINTER;
    };
    let mut stored_pv = [0u8; 24];
    if !pv_value.is_null() {
        let hr = PropVariantCopy(stored_pv.as_mut_ptr(), pv_value);
        if hr < 0 {
            return hr;
        }
    }
    let obj = Box::new(MediaEventObj {
        hdr: AttrHeader {
            vtbl: media_event_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        event_type: met,
        extended_type: ext_guid,
        status: hr_status,
        value: stored_pv,
    });
    std::ptr::write_unaligned(pp_event, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IMFMediaEventQueue (slots 0..10)
// ============================================================================

struct PendingSubscriber {
    async_res: usize, // AddRef'd IMFAsyncResult*
    queue_id: u32,
}

#[derive(Default)]
struct EventQueueState {
    shutdown: bool,
    events: VecDeque<usize>,                 // AddRef'd IMFMediaEvent*
    pending_async: Option<PendingSubscriber>,
    sync_waiters: usize,
}

#[repr(C)]
struct EventQueueObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<EventQueueState>,
    cv: Condvar,
}

impl Drop for EventQueueObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for ev in st.events.drain(..) {
            if ev != 0 {
                unsafe { com_call_release(ev as *mut c_void) };
            }
        }
        if let Some(sub) = st.pending_async.take() {
            if sub.async_res != 0 {
                unsafe { com_call_release(sub.async_res as *mut c_void) };
            }
        }
    }
}

#[inline]
unsafe fn queue_ref<'a>(this: usize) -> Option<&'a EventQueueObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const EventQueueObj))
    }
}

unsafe extern "win64" fn queue_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(g) = read_guid(riid) else {
        return E_POINTER;
    };
    if g == IID_IUnknown || g == IID_IMFMediaEventQueue {
        q.refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    warn_qi_failed_once("IMFMediaEventQueue", &g);
    E_NOINTERFACE
}

unsafe extern "win64" fn queue_add_ref(this: usize) -> u32 {
    let Some(q) = queue_ref(this) else {
        return 0;
    };
    q.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn queue_release(this: usize) -> u32 {
    let Some(q) = queue_ref(this) else {
        return 0;
    };
    let prev = q.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut EventQueueObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn queue_get_event(
    this: usize,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if st.pending_async.is_some() {
        return MF_E_MULTIPLE_SUBSCRIBERS;
    }
    if let Some(ev) = st.events.pop_front() {
        std::ptr::write_unaligned(pp_event, ev as *mut c_void);
        return S_OK;
    }
    if (dw_flags & MF_EVENT_FLAG_NO_WAIT) != 0 {
        return MF_E_NO_EVENTS_AVAILABLE;
    }
    st.sync_waiters += 1;
    let res = loop {
        if st.shutdown {
            break Err(MF_E_SHUTDOWN);
        }
        if let Some(ev) = st.events.pop_front() {
            break Ok(ev);
        }
        st = q.cv.wait(st).unwrap_or_else(|e| e.into_inner());
    };
    st.sync_waiters -= 1;
    match res {
        Ok(ev) => {
            std::ptr::write_unaligned(pp_event, ev as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn queue_begin_get_event(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };

    let queue_id = callback_preferred_queue(p_callback);

    // Fast-check under lock before allocating the async result.
    let immediate_ev: Option<usize> = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.pending_async.is_some() || st.sync_waiters > 0 {
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        st.events.pop_front()
    };

    if let Some(ev) = immediate_ev {
        let mut async_res: *mut c_void = std::ptr::null_mut();
        let hr = create_async_result(ev as *mut c_void, p_callback, punk_state, &mut async_res);
        if hr < 0 {
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown {
                st.events.push_front(ev);
            } else {
                drop(st);
                com_call_release(ev as *mut c_void);
            }
            return hr;
        }
        let dispatch_hr = put_work_item_ex(queue_id, async_res);
        if dispatch_hr < 0 {
            // Preserve the popped event at the front of the queue on dispatch failure.
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown {
                st.events.push_front(ev);
            } else {
                drop(st);
                com_call_release(ev as *mut c_void);
            }
            com_call_release(async_res);
            return dispatch_hr;
        }
        // `async_res` holds its own AddRef on `ev`; release the queue's ownership ref.
        com_call_release(ev as *mut c_void);
        com_call_release(async_res);
        return S_OK;
    }

    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, punk_state, &mut async_res);
    if hr < 0 {
        return hr;
    }

    let raced_ev: Option<usize> = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(async_res);
            return MF_E_SHUTDOWN;
        }
        if st.pending_async.is_some() || st.sync_waiters > 0 {
            drop(st);
            com_call_release(async_res);
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        if let Some(ev) = st.events.pop_front() {
            Some(ev)
        } else {
            st.pending_async = Some(PendingSubscriber {
                async_res: async_res as usize,
                queue_id,
            });
            None
        }
    };

    if let Some(ev) = raced_ev {
        let _ = async_result_set_object(async_res, ev as *mut c_void);
        let dispatch_hr = put_work_item_ex(queue_id, async_res);
        if dispatch_hr < 0 {
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown {
                st.events.push_front(ev);
            } else {
                drop(st);
                com_call_release(ev as *mut c_void);
            }
            com_call_release(async_res);
            return dispatch_hr;
        }
        com_call_release(ev as *mut c_void);
        com_call_release(async_res);
    }
    S_OK
}

unsafe extern "win64" fn queue_end_get_event(
    this: usize,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    if p_result.is_null() {
        return E_POINTER;
    }
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    if q.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    // IMFAsyncResult::GetStatus (slot 4)
    let status_hr = com_call_slot(p_result, 4, 0, 0, 0);
    if status_hr < 0 {
        return status_hr;
    }
    // IMFAsyncResult::GetObject (slot 6)
    let mut ev: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(p_result, 6, (&mut ev as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(pp_event, ev);
    S_OK
}

unsafe extern "win64" fn queue_queue_event(this: usize, p_event: *mut c_void) -> HRESULT {
    if p_event.is_null() {
        return E_POINTER;
    }
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    com_call_add_ref(p_event);

    let pending_ar = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(p_event);
            return MF_E_SHUTDOWN;
        }
        if let Some(ar) = st.pending_async.take() {
            Some(ar)
        } else {
            st.events.push_back(p_event as usize);
            q.cv.notify_one();
            None
        }
    };

    if let Some(sub) = pending_ar {
        let _ = async_result_set_object(sub.async_res as *mut c_void, p_event);
        let hr = put_work_item_ex(sub.queue_id, sub.async_res as *mut c_void);
        if hr < 0 {
            // Dispatch failed: detach the event and restore the pending subscriber so a
            // caller retry or subsequent Shutdown can still complete BeginGetEvent.
            let sub_ar = sub.async_res;
            let _ = async_result_set_object(sub_ar as *mut c_void, std::ptr::null_mut());
            let mut drop_sub = false;
            {
                let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.shutdown || st.pending_async.is_some() {
                    drop_sub = true;
                } else {
                    st.pending_async = Some(sub);
                }
            }
            if drop_sub {
                com_call_release(sub_ar as *mut c_void);
            }
            com_call_release(p_event);
            return hr;
        }
        com_call_release(p_event);
        com_call_release(sub.async_res as *mut c_void);
        return S_OK;
    }
    S_OK
}

unsafe extern "win64" fn queue_queue_event_param_var(
    this: usize,
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let mut ev: *mut c_void = std::ptr::null_mut();
    let hr = create_media_event(met, guid_extended_type, hr_status, pv_value, &mut ev);
    if hr < 0 {
        return hr;
    }
    let qhr = queue_queue_event(this, ev);
    com_call_release(ev);
    qhr
}

unsafe extern "win64" fn queue_queue_event_param_unk(
    this: usize,
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    p_unk: *mut c_void,
) -> HRESULT {
    if p_unk.is_null() {
        return queue_queue_event_param_var(
            this,
            met,
            guid_extended_type,
            hr_status,
            std::ptr::null(),
        );
    }
    let mut pv = [0u8; 24];
    std::ptr::write_unaligned(pv.as_mut_ptr() as *mut u16, VT_UNKNOWN);
    std::ptr::write_unaligned(pv.as_mut_ptr().add(8) as *mut usize, p_unk as usize);
    queue_queue_event_param_var(this, met, guid_extended_type, hr_status, pv.as_ptr())
}

unsafe extern "win64" fn queue_shutdown(this: usize) -> HRESULT {
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    let (dropped_events, pending_ar) = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
        let drained: Vec<usize> = st.events.drain(..).collect();
        let pending = st.pending_async.take();
        q.cv.notify_all();
        (drained, pending)
    };
    for ev in dropped_events {
        if ev != 0 {
            com_call_release(ev as *mut c_void);
        }
    }
    if let Some(sub) = pending_ar {
        // IMFAsyncResult::SetStatus (slot 5) = MF_E_SHUTDOWN, then notify subscriber.
        let _ = com_call_slot(
            sub.async_res as *mut c_void,
            5,
            MF_E_SHUTDOWN as u32 as u64,
            0,
            0,
        );
        if put_work_item_ex(sub.queue_id, sub.async_res as *mut c_void) < 0 {
            let _ = put_work_item_ex(
                super::MFASYNC_CALLBACK_QUEUE_STANDARD,
                sub.async_res as *mut c_void,
            );
        }
        com_call_release(sub.async_res as *mut c_void);
    }
    S_OK
}

fn event_queue_vtable() -> &'static [usize; 10] {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            queue_qi as *const () as usize,
            queue_add_ref as *const () as usize,
            queue_release as *const () as usize,
            queue_get_event as *const () as usize,
            queue_begin_get_event as *const () as usize,
            queue_end_get_event as *const () as usize,
            queue_queue_event as *const () as usize,
            queue_queue_event_param_var as *const () as usize,
            queue_queue_event_param_unk as *const () as usize,
            queue_shutdown as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_event_queue(pp_queue: *mut *mut c_void) -> HRESULT {
    if pp_queue.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_queue);
    let obj = Box::new(EventQueueObj {
        vtbl: event_queue_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(EventQueueState::default()),
        cv: Condvar::new(),
    });
    std::ptr::write_unaligned(pp_queue, Box::into_raw(obj) as *mut c_void);
    S_OK
}
