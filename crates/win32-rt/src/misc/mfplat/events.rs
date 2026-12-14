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
    std::ptr::write_unaligned(pp_event, super::attributes::publish_attribute(obj, media_event_vtable()));
    S_OK
}

// ============================================================================
// IMFMediaEventQueue (slots 0..10)
// ============================================================================

struct PendingSubscriber {
    async_res: usize, // AddRef'd IMFAsyncResult*
    queue_id: u32,
}

enum AsyncSubscription {
    /// Waiting for an event (or `Shutdown`) to be dispatched; owns an AddRef on `async_res`.
    Waiting(PendingSubscriber),
    /// A producer (or immediate `BeginGetEvent`) is currently calling `put_work_item_ex` for
    /// this `IMFAsyncResult*`. Concurrent `QueueEvent` calls wait on `dispatch_cv` until the
    /// dispatch either commits (`Dispatched`) or rolls back (`Waiting`/`None`), preserving the
    /// invariant that `Waiting` never coexists with a non-empty `events` backlog.
    Dispatching(usize),
    /// Event has been dispatched on a work queue; subscription stays active until `EndGetEvent`
    /// completes with this `IMFAsyncResult*` (non-owning identity).
    Dispatched(usize),
}

#[derive(Default)]
struct EventQueueState {
    shutdown: bool,
    events: VecDeque<usize>, // AddRef'd IMFMediaEvent*
    async_sub: Option<AsyncSubscription>,
    sync_waiters: usize,
}

#[repr(C)]
struct EventQueueObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<EventQueueState>,
    cv: Condvar,
    /// Signaled whenever an in-flight `Dispatching` attempt finishes or the queue shuts down.
    dispatch_cv: Condvar,
}

impl Drop for EventQueueObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for ev in st.events.drain(..) {
            if ev != 0 {
                unsafe { com_call_release(ev as *mut c_void) };
            }
        }
        if let Some(AsyncSubscription::Waiting(sub)) = st.async_sub.take() {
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
    if st.async_sub.is_some() || st.sync_waiters > 0 {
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

    // Fast-reject before allocating an IMFAsyncResult if already shutdown or subscribed.
    {
        let st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.async_sub.is_some() || st.sync_waiters > 0 {
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
    }

    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, punk_state, &mut async_res);
    if hr < 0 {
        return hr;
    }

    let immediate_ev: Option<usize> = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(async_res);
            return MF_E_SHUTDOWN;
        }
        if st.async_sub.is_some() || st.sync_waiters > 0 {
            drop(st);
            com_call_release(async_res);
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        if let Some(ev) = st.events.pop_front() {
            // Keep the subscription active through dispatch until EndGetEvent completes.
            st.async_sub = Some(AsyncSubscription::Dispatching(async_res as usize));
            Some(ev)
        } else {
            st.async_sub = Some(AsyncSubscription::Waiting(PendingSubscriber {
                async_res: async_res as usize,
                queue_id,
            }));
            None
        }
    };

    if let Some(ev) = immediate_ev {
        let _ = async_result_set_object(async_res, ev as *mut c_void);
        let dispatch_hr = put_work_item_ex(queue_id, async_res);
        if dispatch_hr < 0 {
            // Preserve the popped event and clear the active subscription on dispatch failure.
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(st.async_sub, Some(AsyncSubscription::Dispatching(ar)) if ar == async_res as usize) {
                st.async_sub = None;
            }
            if !st.shutdown {
                st.events.push_front(ev);
                q.dispatch_cv.notify_all();
            } else {
                q.dispatch_cv.notify_all();
                drop(st);
                com_call_release(ev as *mut c_void);
            }
            com_call_release(async_res);
            return dispatch_hr;
        }
        {
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(st.async_sub, Some(AsyncSubscription::Dispatching(ar)) if ar == async_res as usize) {
                st.async_sub = Some(AsyncSubscription::Dispatched(async_res as usize));
            }
            q.dispatch_cv.notify_all();
        }
        // `async_res` holds its own AddRef on `ev`; release the queue's ownership ref.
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
    {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            st.async_sub,
            Some(AsyncSubscription::Dispatched(ar) | AsyncSubscription::Dispatching(ar))
                if ar == p_result as usize
        ) {
            st.async_sub = None;
            q.dispatch_cv.notify_all();
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
        } else if st.shutdown {
            return MF_E_SHUTDOWN;
        } else {
            return E_INVALIDARG;
        }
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

unsafe fn queue_queue_event_with<F>(this: usize, p_event: *mut c_void, dispatcher: F) -> HRESULT
where
    F: FnOnce(u32, *mut c_void) -> HRESULT,
{
    if p_event.is_null() {
        return E_POINTER;
    }
    let Some(q) = queue_ref(this) else {
        return E_INVALIDARG;
    };
    com_call_add_ref(p_event);

    let pending_ar = {
        let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.shutdown {
                drop(st);
                com_call_release(p_event);
                return MF_E_SHUTDOWN;
            }
            match &st.async_sub {
                Some(AsyncSubscription::Dispatching(_)) => {
                    // Wait for the in-flight dispatch to commit (Dispatched) or roll back
                    // (Waiting/None) so a second producer cannot append behind a failed
                    // dispatch and strand its event.
                    st = q.dispatch_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                Some(AsyncSubscription::Waiting(_)) => {
                    let Some(AsyncSubscription::Waiting(sub)) = st.async_sub.take() else {
                        unreachable!();
                    };
                    st.async_sub = Some(AsyncSubscription::Dispatching(sub.async_res));
                    break Some(sub);
                }
                None | Some(AsyncSubscription::Dispatched(_)) => {
                    st.events.push_back(p_event as usize);
                    q.cv.notify_one();
                    break None;
                }
            }
        }
    };

    if let Some(sub) = pending_ar {
        let sub_ar = sub.async_res;
        let _ = async_result_set_object(sub_ar as *mut c_void, p_event);
        let hr = dispatcher(sub.queue_id, sub_ar as *mut c_void);
        if hr < 0 {
            // Dispatch failed: detach the event and restore the waiting subscriber so a
            // concurrent producer, caller retry, or Shutdown can still complete BeginGetEvent.
            let _ = async_result_set_object(sub_ar as *mut c_void, std::ptr::null_mut());
            let mut notify_shutdown = false;
            let mut drop_sub = false;
            {
                let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(st.async_sub, Some(AsyncSubscription::Dispatching(ar)) if ar == sub_ar) {
                    if st.shutdown {
                        st.async_sub = None;
                        notify_shutdown = true;
                    } else {
                        st.async_sub = Some(AsyncSubscription::Waiting(sub));
                    }
                } else {
                    drop_sub = true;
                }
                q.dispatch_cv.notify_all();
            }
            if notify_shutdown {
                let _ = com_call_slot(
                    sub_ar as *mut c_void,
                    5,
                    MF_E_SHUTDOWN as u32 as u64,
                    0,
                    0,
                );
                let _ = put_work_item_ex(
                    super::MFASYNC_CALLBACK_QUEUE_STANDARD,
                    sub_ar as *mut c_void,
                );
                com_call_release(sub_ar as *mut c_void);
            } else if drop_sub {
                com_call_release(sub_ar as *mut c_void);
            }
            com_call_release(p_event);
            return hr;
        }
        {
            let mut st = q.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(st.async_sub, Some(AsyncSubscription::Dispatching(ar)) if ar == sub_ar) {
                st.async_sub = Some(AsyncSubscription::Dispatched(sub_ar));
            }
            q.dispatch_cv.notify_all();
        }
        com_call_release(p_event);
        com_call_release(sub_ar as *mut c_void);
        return S_OK;
    }
    S_OK
}

unsafe extern "win64" fn queue_queue_event(this: usize, p_event: *mut c_void) -> HRESULT {
    queue_queue_event_with(this, p_event, |qid, ar| put_work_item_ex(qid, ar))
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
        let pending = if matches!(st.async_sub, Some(AsyncSubscription::Waiting(_))) {
            match st.async_sub.take() {
                Some(AsyncSubscription::Waiting(sub)) => Some(sub),
                _ => None,
            }
        } else {
            None
        };
        q.cv.notify_all();
        q.dispatch_cv.notify_all();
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
        dispatch_cv: Condvar::new(),
    });
    std::ptr::write_unaligned(pp_queue, Box::into_raw(obj) as *mut c_void);
    S_OK
}

#[cfg(test)]
pub(super) fn test_concurrent_queue_event_during_failed_dispatch(
    queue: usize,
    ev_fail: usize,
    ev_ok: usize,
) -> (HRESULT, HRESULT) {
    use std::sync::Arc;
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let entered1 = Arc::clone(&entered);
    let release1 = Arc::clone(&release);

    let t1 = std::thread::spawn(move || unsafe {
        queue_queue_event_with(queue, ev_fail as *mut c_void, |_qid, _ar| {
            {
                let (m, cv) = &*entered1;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
            {
                let (m, cv) = &*release1;
                let mut g = m.lock().unwrap();
                while !*g {
                    g = cv.wait(g).unwrap();
                }
            }
            crate::types::E_FAIL
        })
    });

    {
        let (m, cv) = &*entered;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait(g).unwrap();
        }
    }

    let t2 = std::thread::spawn(move || unsafe {
        queue_queue_event(queue, ev_ok as *mut c_void)
    });

    // Give t2 time to enter queue_queue_event and block on dispatch_cv before t1 fails.
    std::thread::sleep(std::time::Duration::from_millis(20));
    {
        let (m, cv) = &*release;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    (t1.join().unwrap(), t2.join().unwrap())
}
