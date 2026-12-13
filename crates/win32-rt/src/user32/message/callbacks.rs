//! SENDASYNCPROC dispatch. Wine 12 dlls/win32u/message.c
//! send_message_callback, dlls/user32/tests/msg.c test_InSendMessage.
//! A weak reference identifies the exact sending queue, even if its
//! thread exits and another thread later gets the same numeric TID.

use super::*;
use std::sync::Weak;

type Handler = Arc<dyn Fn(usize, u32, LRESULT) + Send + Sync>;

pub(super) struct Completion {
    queue: Weak<Queue>,
    hwnd: usize,
    msg: u32,
    handler: Option<Handler>,
}

impl Completion {
    pub(super) fn enqueue(&self, result: LRESULT) {
        let Some(handler) = self.handler.clone() else {
            return;
        };
        let Some(q) = self.queue.upgrade() else {
            return;
        };
        if !q.owner_attached.load(Ordering::Acquire) {
            return;
        }
        let (h, msg) = (self.hwnd, self.msg);
        q.call(move || {
            let _source = SourceScope::enter([0, 0]);
            handler(h, msg, result);
        });
    }
}

fn send(hwnd: usize, msg: u32, wp: WPARAM, lp: LPARAM, handler: Option<Handler>) -> BOOL {
    if delivery::broadcast_handle(hwnd) {
        return each_broadcast(msg, lp, |h, param| {
            send(h, msg, wp, param, handler.clone());
        });
    }
    let Some(w) = window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let Some(lp) = forward_lparam(hwnd, w.tid, msg, lp) else {
        return FALSE;
    };
    if w.tid == crate::teb::thread_id() {
        let _source = SourceScope::enter([0, 0]);
        misc::dispatch_callwndproc_hook(hwnd, msg, wp, lp, true);
        let result = window::call_window_proc(hwnd, msg, wp, lp);
        if let Some(handler) = handler {
            handler(hwnd, msg, result);
        }
        return TRUE;
    }
    let Some(target) = queue_of(w.tid).filter(|q| q.owner_attached.load(Ordering::Acquire)) else {
        if msg == touch::WM_TOUCH {
            touch::retract_touch(w.tid, lp);
        }
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let sender = Arc::downgrade(&current_queue());
    let reply = Arc::new(Reply {
        callback: Some(Completion {
            queue: sender,
            hwnd,
            msg,
            handler,
        }),
        result: Guarded::new(None),
        obj_id: crate::wait_trace::next_object_id(),
        last_signal: crate::wait_trace::LastSignalStamp::new(),
    });
    target.send_item(Sent::Msg {
        hwnd,
        msg,
        wparam: wp,
        lparam: lp,
        text: None,
        reply: Some(reply),
    });
    TRUE
}

fn valid_target(addr: usize) -> bool {
    crate::has_guest_dispatcher() && crate::user32::is_validated_guest_wndproc_target(addr)
}

pub unsafe extern "win64" fn SendMessageCallbackW(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    callback: usize,
    data: usize,
) -> BOOL {
    if delivery::pointer_message(msg, wp) {
        set_error(delivery::ERROR_MESSAGE_SYNC_ONLY);
        return FALSE;
    }
    if callback == 0 {
        return send(hwnd as usize, msg, wp, lp, None);
    }
    if !valid_target(callback) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let handler: Handler = Arc::new(move |h, message, result| {
        // A module containing the callback may have been unloaded meanwhile.
        if valid_target(callback) {
            crate::call_guest8(
                callback,
                h as u64,
                message as u64,
                data as u64,
                result as u64,
                0,
                0,
                0,
                0,
            );
        }
    });
    send(hwnd as usize, msg, wp, lp, Some(handler))
}

pub unsafe extern "win64" fn SendMessageCallbackA(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    callback: usize,
    data: usize,
) -> BOOL {
    SendMessageCallbackW(
        hwnd,
        msg,
        delivery::ansi_wparam(msg, wp),
        lp,
        callback,
        data,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::mpsc;

    unsafe extern "win64" fn receive(_h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == wm::USER + 42 {
            let mode = InSendMessageEx(null_mut());
            if mode == ISMEX_CALLBACK {
                ReplyMessage(lp);
                return (wp as u32 == ISMEX_CALLBACK) as LRESULT;
            }
            return wp as LRESULT;
        }
        0
    }

    #[test]
    fn callbacks_run_synchronously_for_the_local_queue_and_reject_pointer_messages() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let id = crate::user32::register_typed_host_wndproc(receive);
            let h = window::create_virtual_dialog_hwnd("rt_callback", "", 0, id);
            let (tx, rx) = mpsc::channel();
            assert_eq!(
                send(
                    h,
                    wm::USER + 42,
                    0xfedcba9876543210,
                    0,
                    Some(Arc::new(move |h, msg, result| {
                        tx.send((h, msg, result as usize)).unwrap();
                    }))
                ),
                TRUE
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                (h, wm::USER + 42, 0xfedcba9876543210)
            );
            assert_eq!(
                SendMessageCallbackA(h as HWND, wm::SETTEXT, 0, 1, 0, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), delivery::ERROR_MESSAGE_SYNC_ONLY);
            assert_eq!(SendMessageCallbackW(h as HWND, wm::USER, 0, 0, 0, 1), TRUE);
            assert_eq!(SendMessageCallbackW(h as HWND, wm::USER, 0, 0, 1, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(window::DestroyWindow(h as HWND), TRUE);
        }
    }

    #[test]
    fn early_reply_is_delivered_once_on_the_original_queue() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || unsafe {
            let id = crate::user32::register_typed_host_wndproc(receive);
            let h = window::create_virtual_dialog_hwnd("rt_callback", "", 0, id);
            tx.send(h).unwrap();
            wait.recv().unwrap();
            process_sent(&current_queue());
            window::DestroyWindow(h as HWND);
        });
        let h = rx.recv().unwrap();
        let (tx, rx) = mpsc::channel();
        let mine = current_queue();
        assert_eq!(
            send(
                h,
                wm::USER + 42,
                ISMEX_CALLBACK as usize,
                -336,
                Some(Arc::new(move |h, msg, result| {
                    tx.send((crate::teb::thread_id(), h, msg, result)).unwrap();
                }))
            ),
            TRUE
        );
        go.send(()).unwrap();
        worker.join().unwrap();
        assert!(rx.try_recv().is_err());
        process_sent(&mine);
        assert_eq!(rx.try_recv().unwrap(), (mine.tid, h, wm::USER + 42, -336));
        assert!(rx.try_recv().is_err());
    }
}
