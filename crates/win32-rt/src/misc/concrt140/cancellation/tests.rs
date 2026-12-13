use super::*;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);

fn native(pointer: *const ()) -> usize {
    let ptr = pointer as usize;
    crate::register_native_va(ptr as u64, ptr);
    ptr
}

unsafe extern "win64" fn count(calls: *const AtomicUsize) {
    (*calls).fetch_add(1, SeqCst);
}

#[test]
fn unaligned_token_closes_the_event_and_drops_pending_callbacks() {
    unsafe {
        let mut storage = [0x95u8; TOKEN_SIZE + 2];
        let token = storage.as_mut_ptr().add(1) as usize;
        assert_eq!(ctor(token), token);
        assert_eq!(ctor(token), 0);
        assert_eq!(read::<i32>(token, 8), 1);
        assert_eq!(read::<u32>(token, 16), 0);
        assert_eq!(read::<u32>(token, 56), 2);
        let calls = AtomicUsize::new(0);
        let callback = native(count as *const ());
        let arg = &calls as *const _ as usize;
        assert_eq!(register_callback(token, 0, arg, 1), 0);
        assert_eq!(register_callback(token, callback, arg, -1), 0);
        let reg = register_callback(token, callback, arg, 1);
        assert_ne!(reg, 0);
        assert_eq!(
            crate::heap::size(reg as *mut c_void),
            Some(REGISTRATION_SIZE)
        );
        assert_eq!(read::<i32>(reg, 8), 2);
        assert_eq!(read::<usize>(reg, 32), token);
        assert_eq!(read::<usize>(reg, 40), reg + 40);
        assert_eq!(read::<usize>(reg, 48), reg + 40);
        assert_eq!(read::<usize>(token, 96), reg + 40);
        deregister(token + 1, reg);
        assert_eq!(read::<i32>(reg, 8), 2);
        dtor(token);
        assert_eq!(read::<usize>(token, 24), 0);
        assert_eq!(read::<i32>(reg, 8), 1);
        assert_eq!(read::<u32>(reg, 16), REMOVED);
        release(reg);
        assert_eq!(register_callback(token, callback, arg, 1), 0);
        assert_eq!(calls.load(SeqCst), 0);
        assert_eq!((storage[0], storage[TOKEN_SIZE + 1]), (0x95, 0x95));
    }
}

struct Batch {
    token: usize,
    first: usize,
    second: usize,
    count: AtomicUsize,
}

unsafe extern "win64" fn skip_next(batch: *const Batch) {
    let batch = &*batch;
    deregister(batch.token, batch.first);
    deregister(batch.token, batch.second);
    cancel(batch.token);
    batch.count.fetch_add(1, SeqCst);
}

#[test]
fn cancellation_runs_in_order_and_handles_reentrant_registration_changes() {
    unsafe {
        let token = new_token();
        assert_ne!(token, 0);
        assert_eq!(crate::heap::size(token as *mut c_void), Some(TOKEN_SIZE));
        let event = (token + 24) as *mut ConcrtEvent;
        assert_eq!(super::super::event_wait(event, 0), usize::MAX);
        let mut batch = Batch {
            token,
            first: 0,
            second: 0,
            count: AtomicUsize::new(0),
        };
        let callback = native(count as *const ());
        let arg = &batch.count as *const _ as usize;
        batch.first = register_callback(
            token,
            native(skip_next as *const ()),
            &batch as *const _ as usize,
            1,
        );
        batch.second = register_callback(token, callback, arg, 1);
        let third = register_callback(token, callback, arg, 1);
        let unused = register_callback(token, callback, arg, 1);
        deregister(token, unused);
        deregister(token, unused);
        assert_eq!(read::<u32>(unused, 16), REMOVED);
        assert_eq!(read::<usize>(token, 96), third + 40);
        assert_eq!(read::<usize>(third, 48), batch.first + 40);
        cancel(token);
        cancel(token);
        assert_eq!(read::<u32>(token, 16), 2);
        assert_eq!(read::<usize>(token, 96), 0);
        assert_eq!(super::super::event_wait(event, 0), 0);
        assert_eq!(read::<u32>(batch.first, 16), COMPLETED);
        assert_eq!(read::<u32>(batch.second, 16), SKIPPED);
        assert_eq!(read::<u32>(third, 16), COMPLETED);
        assert_eq!(batch.count.load(SeqCst), 2);
        let late = register_callback(token, callback, arg, 1);
        assert_eq!(batch.count.load(SeqCst), 3);
        for registration in [batch.first, batch.second, third, unused, late] {
            assert_eq!(read::<i32>(registration, 8), 1);
            release(registration);
        }
        release(token);
        assert!(!registry().tokens.contains_key(&token));
    }
}

struct Gate {
    started: mpsc::Sender<()>,
    resume: Mutex<mpsc::Receiver<()>>,
    finished: AtomicUsize,
}

unsafe extern "win64" fn pause(arg: *const Gate) {
    let gate = &*arg;
    let _ = gate.started.send(());
    if gate.resume.lock().unwrap().recv_timeout(TIMEOUT).is_ok() {
        gate.finished.store(1, SeqCst);
    }
}

#[test]
fn deregistration_waits_for_a_running_callback_on_another_thread() {
    unsafe {
        let token = new_token();
        let (started, ready) = mpsc::channel();
        let (resume, listener) = mpsc::channel();
        let gate = Gate {
            started,
            resume: Mutex::new(listener),
            finished: AtomicUsize::new(0),
        };
        let reg = register_callback(
            token,
            native(pause as *const ()),
            &gate as *const _ as usize,
            1,
        );
        std::thread::scope(|scope| {
            let canceler = scope.spawn(move || cancel(token));
            ready.recv_timeout(TIMEOUT).unwrap();
            let waiter = scope.spawn(move || deregister(token, reg));
            let deadline = Instant::now() + TIMEOUT;
            while Instant::now() < deadline {
                let guard = registry();
                if read::<u32>(reg, 16) == REMOVED {
                    break;
                }
                drop(guard);
                std::thread::yield_now();
            }
            assert!(!waiter.is_finished());
            resume.send(()).unwrap();
            waiter.join().unwrap();
            assert_eq!(gate.finished.load(SeqCst), 1);
            canceler.join().unwrap();
        });
        assert_eq!(read::<u32>(reg, 16), REMOVED);
        assert_eq!(read::<i32>(reg, 8), 1);
        release(reg);
        release(token);
    }
}

#[test]
fn token_cancels_live_collections_and_survives_reusable_waits() {
    unsafe {
        let token = new_token();
        let mut a = [0x71u8; 58];
        let mut b = [0x4fu8; 234];
        let structured = a.as_mut_ptr().add(1).cast::<tasks::Collection>();
        let group = b.as_mut_ptr().add(1).cast::<tasks::TaskCollection>();
        tasks::m120_stc_ctor(structured, token as *mut c_void);
        let tag = read::<usize>(structured as usize, 16);
        assert_eq!(tag & 1, 1);
        assert_eq!(read::<usize>(tag & !1, 32), token);
        assert_eq!(tasks::tc_ctor_token(group, token as *mut c_void), group);
        assert_eq!(
            tasks::tc_ctor_token(group, token as *mut c_void),
            null_mut()
        );
        assert_eq!(read::<i32>(token, 8), 3);
        assert_eq!(tasks::m120_stc_is_canceling(structured), 0);
        assert_eq!(tasks::tc_run_and_wait(group, null_mut()), 1);
        cancel(token);
        assert_eq!(tasks::m120_stc_is_canceling(structured), 1);
        assert_eq!(tasks::m120_stc_run_and_wait(structured, null_mut()), 2);
        tasks::m120_stc_dtor(structured);
        assert_eq!(read::<i32>(token, 8), 2);
        for _ in 0..2 {
            assert_eq!(tasks::tc_is_canceling(group), 1);
            assert_eq!(tasks::tc_run_and_wait(group, null_mut()), 2);
        }
        tasks::tc_dtor(group);
        assert_eq!(read::<i32>(token, 8), 1);
        tasks::m120_stc_ctor(structured, token as *mut c_void);
        assert_eq!(tasks::m120_stc_is_canceling(structured), 1);
        cleanup(structured);
        assert_eq!(read::<i32>(token, 8), 1);
        assert_eq!((a[0], a[57], b[0], b[233]), (0x71, 0x71, 0x4f, 0x4f));
        release(token);
    }
}

#[test]
fn inline_destruction_unsubscribes_before_stack_reuse() {
    unsafe {
        let token = new_token();
        let mut storage = [0x3fu8; 56];
        let group = storage.as_mut_ptr().cast::<tasks::Collection>();
        tasks::m120_stc_ctor(group, token as *mut c_void);
        assert_ne!(read::<usize>(token, 96), 0);
        cleanup(group);
        assert_eq!(read::<usize>(token, 96), 0);
        assert_eq!(read::<i32>(token, 8), 1);
        storage.fill(0xad);
        cancel(token);
        assert_eq!(storage, [0xad; 56]);
        release(token);
    }
}
