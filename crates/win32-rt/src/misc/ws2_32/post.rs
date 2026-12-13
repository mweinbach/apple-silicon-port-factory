//! WSApSetPostRoutine and LPWPUPOSTMESSAGE ABI from Wine 12.0-rc2
//! dlls/ws2_32/{async.c,ws2_32.spec} and include/ws2spi.h.
//! Copyright (C) 1993-1997 John Brezak, Erik Bos, Alex Korobka,
//! 1999 Marcus Meissner, 2001 Patrik Stridvall, 2009 Alexandre Julliard.
//! LGPL-2.1-or-later.
use super::*;
use std::collections::VecDeque;

struct Message {
    hwnd: usize,
    tid: u32,
    msg: u32,
    wparam: usize,
    lparam: isize,
}

impl Message {
    fn post(self) {
        if self.hwnd == 0 {
            // PostMessage(NULL) targets the initiating thread's queue,
            // never the resolver thread or the callback pool.
            unsafe {
                crate::user32::message::PostThreadMessageW(
                    self.tid,
                    self.msg,
                    self.wparam,
                    self.lparam,
                )
            };
        } else {
            crate::user32::message::post_message(self.hwnd, self.msg, self.wparam, self.lparam);
        }
    }
}

struct State {
    routine: usize,
    draining: bool,
    queue: VecDeque<Message>,
}

static STATE: Mutex<State> = Mutex::new(State {
    routine: 0,
    draining: false,
    queue: VecDeque::new(),
});

pub(super) fn set(routine: usize) -> i32 {
    let mut state = STATE.lock().unwrap();
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return err(WSANOTINITIALISED, SOCKET_ERROR);
    }
    state.routine = routine;
    0
}

pub(super) fn cleanup() {
    let mut state = STATE.lock().unwrap();
    state.routine = 0;
    state.queue.clear();
}

/// Native poll and lookup threads have no guest TLS. Drain callbacks in
/// post order on a guest-capable pool thread. Resolve the routine at dequeue
/// time so a queued message cannot retain an uninstalled callback address.
fn drain() {
    loop {
        let (routine, msg) = {
            let mut state = STATE.lock().unwrap();
            let Some(msg) = state.queue.pop_front() else {
                state.draining = false;
                return;
            };
            (state.routine, msg)
        };
        if routine == 0 {
            msg.post();
        } else {
            unsafe {
                crate::call_guest8(
                    routine,
                    msg.hwnd as u64,
                    msg.msg as u64,
                    msg.wparam as u64,
                    msg.lparam as u64,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

pub(super) fn send(hwnd: usize, tid: u32, msg: u32, wparam: usize, lparam: isize) {
    let message = Message {
        hwnd,
        tid,
        msg,
        wparam,
        lparam,
    };
    let mut state = STATE.lock().unwrap();
    if state.routine == 0 && !state.draining {
        drop(state);
        return message.post();
    }
    state.queue.push_back(message);
    if !state.draining {
        state.draining = true;
        drop(state);
        crate::kernel32::threadpool::submit(Box::new(drain));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    type Observed = (u64, u64, u64, u64, i32);
    static OBSERVED: Mutex<Option<mpsc::Sender<Observed>>> = Mutex::new(None);

    unsafe extern "win64" fn receive(
        hwnd: u64,
        msg: u64,
        wparam: u64,
        lparam: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        // Exercise reentrancy on the callback thread. No pending message
        // or registry lock may be held across guest dispatch.
        let result = if msg == 0x8023 {
            WSApSetPostRoutine(0)
        } else {
            0
        };
        if let Some(sender) = OBSERVED.lock().unwrap().as_ref() {
            let _ = sender.send((hwnd, msg, wparam, lparam, result));
        }
        1
    }

    #[test]
    fn post_routine_preserves_fifo_pointer_width_and_reentrant_unregistration() {
        unsafe {
            let _: unsafe extern "win64" fn(usize) -> i32 = WSApSetPostRoutine;
            assert_eq!(WSAStartup(0x0202, [0u8; 408].as_mut_ptr()), 0);
            let (tx, rx) = mpsc::channel();
            *OBSERVED.lock().unwrap() = Some(tx);
            assert_eq!(WSApSetPostRoutine(receive as *const () as usize), 0);
            let hwnd = 0x1_2345_6789usize;
            let wparam = 0x2_3456_789ausize;
            send(hwnd, 0, 0x8022, wparam, -123);
            send(hwnd, 0, 0x8023, wparam, 0x3_0000_0000);
            let timeout = Duration::from_secs(3);
            assert_eq!(
                rx.recv_timeout(timeout).unwrap(),
                (hwnd as u64, 0x8022, wparam as u64, (-123i64) as u64, 0)
            );
            assert_eq!(
                rx.recv_timeout(timeout).unwrap(),
                (hwnd as u64, 0x8023, wparam as u64, 0x3_0000_0000, 0)
            );
            assert_eq!(STATE.lock().unwrap().routine, 0);
            OBSERVED.lock().unwrap().take();
            assert_eq!(WSACleanup(), 0);
        }
    }
}
