//! Thread-bound advise sinks. ABI from Wine 12.0-rc2 include/mapidefs.h,
//! include/mapiutil.h and dlls/mapi32/mapi32.spec (LGPL-2.1-or-later).
//! Microsoft Learn, "HrThisThreadAdviseSink", "HrDispatchNotifications"
//! and "Forcing a Notification". A message carries no guest addresses.

use super::*;
use crate::com::{com_add_ref, com_release, ComPtr};
use crate::misc::combase::interface::method;
use crate::types::HWND;
use crate::user32::{
    class, defproc, message, misc::RegisterWindowMessageW, register_typed_host_wndproc, window, wm,
    LPARAM, LRESULT, MSG, WPARAM,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem::MaybeUninit;
use std::sync::{Arc, Weak};

const NOT_INITIALIZED: HRESULT = 0x8004_0605u32 as i32;
const USER_CANCEL: HRESULT = 0x8004_0113u32 as i32;
const WM_QUERYENDSESSION: u32 = 0x11;
const WM_ENDSESSION: u32 = 0x16;

// Only the thread that created the hidden window can find its target.
// Weak references avoid invoking guest COM code from TLS destructors.
thread_local! {
    static ROUTES: RefCell<HashMap<usize, Weak<Route>>> = RefCell::new(HashMap::new());
}

// The final MAPIUninitialize can run on a different thread. Invalidate
// every earlier route before its owner next handles a queued notification.
static GENERATION: AtomicUsize = AtomicUsize::new(0);

struct Packet {
    count: ULONG,
    bytes: Vec<MaybeUninit<u8>>,
}

struct Route {
    generation: usize,
    hwnd: usize,
    queue: Weak<message::Queue>,
    wakeup: u32,
    original: ComPtr,
    packets: Mutex<Option<VecDeque<Packet>>>,
}

fn close_unused(hwnd: usize) {
    let retired = ROUTES.with(|routes| {
        routes
            .borrow()
            .get(&hwnd)
            .is_some_and(|r| r.strong_count() == 0)
    });
    if retired && window::exists(hwnd) {
        unsafe { window::DestroyWindow(hwnd as HWND) };
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Release);
        let hwnd = self.hwnd;
        if let Some(owner) = self.queue.upgrade() {
            if owner.tid == crate::teb::thread_id() {
                close_unused(hwnd);
            } else {
                owner.call(move || close_unused(hwnd));
            }
        }
    }
}

impl Route {
    fn pending(&self) -> std::sync::MutexGuard<'_, Option<VecDeque<Packet>>> {
        self.packets.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn post(&self, packet: Packet) -> HRESULT {
        if self.generation != GENERATION.load(Ordering::Acquire) {
            return NOT_INITIALIZED;
        }
        let Some(queue) = self.queue.upgrade() else {
            return NOT_INITIALIZED;
        };
        if !message::queue_of(queue.tid).is_some_and(|q| Arc::ptr_eq(&q, &queue)) {
            return NOT_INITIALIZED;
        }
        let mut pending = self.pending();
        let Some(packets) = pending.as_mut() else {
            return NOT_INITIALIZED;
        };
        if packets.try_reserve(1).is_err() {
            return MAPI_E_NOT_ENOUGH_MEMORY;
        }
        packets.push_back(packet);
        // Queue::post only enqueues. No guest calls under this lock.
        queue.post(MSG {
            hwnd: self.hwnd,
            message: self.wakeup,
            ..Default::default()
        });
        S_OK
    }

    unsafe fn deliver(&self) -> HRESULT {
        if self.generation != GENERATION.load(Ordering::Acquire) {
            *self.pending() = None;
            return NOT_INITIALIZED;
        }
        let packet = self.pending().as_mut().and_then(VecDeque::pop_front);
        let Some(mut packet) = packet else {
            return S_OK;
        };
        // Never retain a TLS borrow or lock while executing the original
        // sink. Its callback may release the wrapper or dispatch again.
        let target = self.original.as_ptr();
        let entry = match method(target, 3) {
            Ok(entry) => entry,
            Err(hr) => return hr,
        };
        crate::call_guest8(
            entry,
            target as u64,
            packet.count as u64,
            packet.bytes.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        );
        S_OK
    }
}

unsafe extern "win64" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd as usize;
    if msg == wm::NCDESTROY {
        let route = ROUTES.with(|routes| routes.borrow_mut().remove(&key));
        if let Some(route) = route.and_then(|r| r.upgrade()) {
            *route.pending() = None;
        }
        return 0;
    }
    let route = ROUTES.with(|routes| routes.borrow().get(&key).and_then(Weak::upgrade));
    if let Some(route) = route.filter(|r| r.wakeup == msg) {
        return route.deliver() as LRESULT;
    }
    defproc::DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn create() -> Result<(usize, u32), HRESULT> {
    static WAKEUP: OnceLock<u32> = OnceLock::new();
    let wakeup = *WAKEUP.get_or_init(|| {
        // szMAPINotificationMsg (mapidefs.h)
        RegisterWindowMessageW(crate::strings::to_wide_z("MAPI Notify window message").as_ptr())
    });
    if wakeup == 0 {
        return Err(E_FAIL);
    }
    let name = "MAPI Notification Window";
    let proc = register_typed_host_wndproc(proc);
    let class_name = class::ClassName::Name(name.into());
    if class::find(&class_name).is_none() {
        class::register(class::ClassDesc {
            name: name.into(),
            style: 0,
            wndproc: proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            icon_sm: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            unicode: true,
        });
    }
    if !class::find(&class_name).is_some_and(|c| c.wndproc.load(Ordering::Acquire) == proc) {
        return Err(E_FAIL);
    }
    let name = crate::strings::to_wide_z(name);
    let hwnd = window::create_window_w(
        0,
        name.as_ptr(),
        name.as_ptr(),
        0x8000_0000,
        0,
        0,
        0,
        0,
        window::HWND_MESSAGE as HWND,
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    if hwnd.is_null() {
        return Err(E_FAIL);
    }
    Ok((hwnd as usize, wakeup))
}

unsafe extern "win64" fn on_notify(
    this: *mut ComObj<Arc<Route>>,
    count: ULONG,
    data: *const u8,
) -> LONG {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let route = Arc::clone(ComObj::inner(this));
    match super::notifications::snapshot(count, data) {
        Ok(bytes) => route.post(Packet { count, bytes }),
        Err(hr) => hr,
    }
}

pub(super) unsafe fn wrap(original: LPVOID, out: *mut LPVOID) -> HRESULT {
    if !super::validation::writable(out as usize, 8) {
        return MAPI_E_INVALID_PARAMETER;
    }
    out.write_unaligned(ptr::null_mut());
    if original.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    for slot in [1, 2, 3] {
        if let Err(hr) = method(original, slot) {
            return hr;
        }
    }
    let Some(original) = ComPtr::retain(original) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    let queue = message::current_queue();
    let (hwnd, wakeup) = match create() {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    let route = Arc::new(Route {
        generation: GENERATION.load(Ordering::Acquire),
        hwnd,
        queue: Arc::downgrade(&queue),
        wakeup,
        original,
        packets: Mutex::new(Some(VecDeque::new())),
    });
    ROUTES.with(|routes| routes.borrow_mut().insert(hwnd, Arc::downgrade(&route)));
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            super::advise::query::<Arc<Route>> as *const () as usize,
            com_add_ref::<Arc<Route>> as *const () as usize,
            com_release::<Arc<Route>> as *const () as usize,
            on_notify as *const () as usize,
        ]
    });
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Release);
    out.write_unaligned(ComObj::new(vt, route).cast());
    S_OK
}

fn posted(hwnd: usize, id: u32, remove: bool) -> bool {
    message::retrieve(
        message::Filter {
            hwnd,
            min: id,
            max: id,
            kinds: message::QS_ALLPOSTMESSAGE,
        },
        remove,
        false,
    )
    .is_some()
}

fn cancelled() -> bool {
    message::has_pending_quit()
        || [wm::QUIT, WM_QUERYENDSESSION, WM_ENDSESSION]
            .into_iter()
            .any(|id| posted(0, id, false))
}

fn routes() -> Vec<Arc<Route>> {
    ROUTES.with(|routes| routes.borrow().values().filter_map(Weak::upgrade).collect())
}

pub(super) unsafe fn dispatch(flags: ULONG) -> HRESULT {
    if flags != 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    if MAPI_INIT_COUNT.load(Ordering::Acquire) == 0 {
        return NOT_INITIALIZED;
    }
    if cancelled() {
        return USER_CANCEL;
    }
    for route in routes() {
        if route.generation != GENERATION.load(Ordering::Acquire) {
            window::DestroyWindow(route.hwnd as HWND);
            continue;
        }
        // Bound this call to work queued at entry. A callback can enqueue
        // more work without forcing the outer call into an endless loop.
        let n = route.pending().as_ref().map_or(0, VecDeque::len);
        for _ in 0..n {
            if cancelled() {
                return USER_CANCEL;
            }
            // Remove only our own wakeup, leaving unrelated posted messages
            // and WM_QUIT intact. Deliver even if a caller already peeked it.
            posted(route.hwnd, route.wakeup, true);
            let hr = route.deliver();
            if hr < 0 {
                return hr;
            }
        }
    }
    S_OK
}

pub(super) unsafe fn shutdown() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    for route in routes() {
        window::DestroyWindow(route.hwnd as HWND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::user32::message::{DispatchMessageW, PeekMessageW, PostQuitMessage, PM_REMOVE};

    type Events = Mutex<Vec<(u32, [u8; 4])>>;

    unsafe extern "win64" fn receive(context: *mut Events, count: ULONG, data: *const u8) -> LONG {
        if count != 1 || data.is_null() || data.cast::<u32>().read_unaligned() != 0x8000_0000 {
            return E_INVALIDARG;
        }
        let payload = data.add(16).cast::<*const [u8; 4]>().read_unaligned();
        if !payload.is_null() {
            (*context)
                .lock()
                .unwrap()
                .push((crate::teb::thread_id(), payload.read_unaligned()));
        }
        S_OK
    }

    unsafe fn submit(sink: LPVOID, mut bytes: [u8; 4]) -> HRESULT {
        let mut odd = [0u8; 89];
        let data = odd.as_mut_ptr().add(1);
        data.cast::<u32>().write_unaligned(0x8000_0000);
        data.add(12).cast::<u32>().write_unaligned(4);
        data.add(16)
            .cast::<usize>()
            .write_unaligned(bytes.as_ptr() as usize);
        let hr = com_call_slot(sink, 3, 1, data as u64, 0);
        bytes.fill(0xdd);
        std::hint::black_box(bytes);
        hr
    }

    unsafe fn wrapped(events: &mut Events) -> LPVOID {
        let f = receive as *const () as usize;
        crate::register_native_va(f as u64, f);
        let mut original = ptr::null_mut();
        let mut wrapped = ptr::null_mut();
        assert_eq!(
            HrAllocAdviseSink(f as _, ptr::from_mut(events).cast(), &mut original),
            S_OK
        );
        assert_eq!(HrThisThreadAdviseSink(original, &mut wrapped), S_OK);
        assert_ne!(original, wrapped);
        assert_eq!(com_call_release(original), 1);
        wrapped
    }

    #[test]
    fn creator_thread_dispatch_owns_payloads_and_preserves_other_messages() {
        type Wrap = unsafe extern "win64" fn(LPVOID, *mut LPVOID) -> HRESULT;
        type Dispatch = unsafe extern "win64" fn(ULONG) -> HRESULT;
        for dll in ["mapi32.dll", "mapistub.dll"] {
            for (name, ordinal, target) in [
                (
                    "HrThisThreadAdviseSink@8",
                    42,
                    HrThisThreadAdviseSink as Wrap as *const (),
                ),
                (
                    "HrDispatchNotifications@4",
                    239,
                    HrDispatchNotifications as Dispatch as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(dll, name), Some(target));
                assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(target));
            }
        }
        unsafe {
            let owner = crate::teb::thread_id();
            let mut events = Events::default();
            assert_eq!(HrDispatchNotifications(1), E_INVALIDARG);
            if MAPI_INIT_COUNT.load(Ordering::Acquire) == 0 {
                assert_eq!(HrDispatchNotifications(0), NOT_INITIALIZED);
            }
            assert_eq!(MAPIInitialize(ptr::null_mut()), S_OK);
            let wrapped = wrapped(&mut events);
            let (hwnd, id) = {
                let route = ComObj::inner(wrapped.cast::<ComObj<Arc<Route>>>());
                (route.hwnd, route.wakeup)
            };
            let raw = wrapped as usize;
            std::thread::spawn(move || {
                assert_eq!(submit(raw as LPVOID, [1, 3, 5, 7]), S_OK);
                assert_eq!(submit(raw as LPVOID, [2, 4, 6, 8]), S_OK);
                assert_eq!(HrDispatchNotifications(0), S_OK);
            })
            .join()
            .unwrap();
            assert!(events.lock().unwrap().is_empty());
            let mut msg = MSG::default();
            assert_eq!(
                PeekMessageW(&mut msg, hwnd as HWND, id, id, PM_REMOVE),
                TRUE
            );
            DispatchMessageW(&msg);
            assert_eq!(events.lock().unwrap().as_slice(), &[(owner, [1, 3, 5, 7])]);
            assert_eq!(message::post_message(0, 0x8066, 42, 0), TRUE);
            PostQuitMessage(73);
            assert_eq!(HrDispatchNotifications(0), USER_CANCEL);
            assert_eq!(
                PeekMessageW(&mut msg, ptr::null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.wparam, 73);
            assert_eq!(HrDispatchNotifications(0), S_OK);
            assert_eq!(
                events.lock().unwrap().as_slice(),
                &[(owner, [1, 3, 5, 7]), (owner, [2, 4, 6, 8])]
            );
            assert_eq!(
                PeekMessageW(&mut msg, ptr::null_mut(), 0x8066, 0x8066, PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.wparam, 42);
            assert_eq!(com_call_slot(wrapped, 3, 1, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_release(wrapped), 0);
            assert!(!window::exists(hwnd));
            MAPIUninitialize();
        }
    }

    #[test]
    fn shutdown_invalidates_an_older_subscription_before_reinitialization() {
        unsafe {
            let mut events = Events::default();
            assert_eq!(MAPIInitialize(ptr::null_mut()), S_OK);
            let sink = wrapped(&mut events);
            assert_eq!(submit(sink, [1; 4]), S_OK);
            MAPIUninitialize();
            assert_eq!(MAPIInitialize(ptr::null_mut()), S_OK);
            assert_eq!(submit(sink, [2; 4]), NOT_INITIALIZED);
            assert_eq!(HrDispatchNotifications(0), S_OK);
            assert!(events.lock().unwrap().is_empty());
            assert_eq!(com_call_release(sink), 0);
            MAPIUninitialize();
        }
    }

    #[test]
    fn worker_release_closes_the_hidden_window_on_its_owner() {
        unsafe {
            let mut events = Events::default();
            let queue = message::current_queue();
            assert_eq!(MAPIInitialize(ptr::null_mut()), S_OK);
            let sink = wrapped(&mut events) as usize;
            let hwnd = ComObj::inner(sink as *mut ComObj<Arc<Route>>).hwnd;
            std::thread::spawn(move || {
                assert_eq!(com_call_release(sink as LPVOID), 0);
            })
            .join()
            .unwrap();
            message::process_sent(&queue);
            assert!(!window::exists(hwnd));
            MAPIUninitialize();
        }
    }
}
