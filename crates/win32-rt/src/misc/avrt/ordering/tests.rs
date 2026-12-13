use super::*;
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Barrier};

const INFINITE: *const i64 = usize::MAX as *const i64;

unsafe fn group(period: i64, timeout: *const i64) -> (HANDLE, Id) {
    let mut id = [0u8; 16];
    let mut context = null_mut();
    assert_eq!(
        AvRtCreateThreadOrderingGroup(&mut context, &period, id.as_mut_ptr().cast(), timeout),
        TRUE
    );
    assert_ne!(id, [0; 16]);
    (context, id)
}

#[test]
fn intervals_include_zero_default_and_pointer_infinite() {
    unsafe {
        assert_eq!(interval(-1), Duration::from_micros(500));
        assert_eq!(interval(i64::MAX), interval(MAX_TICKS));
        let p = interval(25_000);
        assert_eq!(budget(p, null()), Ok(Some(p * 6)));
        assert_eq!(budget(p, &0), Ok(Some(p * 6)));
        assert_eq!(budget(p, &1), Ok(Some(Duration::from_millis(3))));
        assert_eq!(budget(p, INFINITE), Ok(None));
    }
}

#[test]
fn groups_validate_identity_and_unaligned_guest_slots() {
    unsafe {
        let mut handles = [0xccu8; 10];
        let mut bytes = [0xfau8; 18];
        bytes[1..17].fill(0);
        let id = bytes.as_mut_ptr().add(1).cast::<GUID>();
        let out = handles.as_mut_ptr().add(1).cast::<HANDLE>();
        let mut numbers = [0u8; 9];
        let period = numbers.as_mut_ptr().add(1).cast::<i64>();
        period.write_unaligned(10000);
        assert_eq!(
            AvRtCreateThreadOrderingGroupExA(out, period, id, null(), b"invalid\0".as_ptr()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_TASK_NAME);
        assert_eq!(handles, [0xcc; 10]);
        assert_eq!(
            AvRtCreateThreadOrderingGroup(out, null(), id, null()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        let task = to_wide_z("Games");
        assert_eq!(
            AvRtCreateThreadOrderingGroupExW(out, period, id, INFINITE, task.as_ptr()),
            TRUE
        );
        let context = out.read_unaligned();
        assert!(!context.is_null());
        assert_eq!(
            (handles[0], handles[9], bytes[0], bytes[17]),
            (0xcc, 0xcc, 0xfa, 0xfa)
        );
        let mut duplicate = 0xabcdusize as HANDLE;
        assert_eq!(
            AvRtCreateThreadOrderingGroup(&mut duplicate, period, id, INFINITE),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_ALREADY_EXISTS);
        assert_eq!(
            AvRtJoinThreadOrderingGroup(&mut duplicate, id, FALSE),
            FALSE
        );
        assert_eq!(duplicate, 0xabcdusize as HANDLE);
        assert_eq!(AvRtLeaveThreadOrderingGroup(context), FALSE);
        let raw = context as usize;
        thread::spawn(move || {
            assert_eq!(AvRtDeleteThreadOrderingGroup(raw as HANDLE), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FUNCTION);
        })
        .join()
        .unwrap();
        assert_eq!(AvRtWaitOnThreadOrderingGroup(context), TRUE);
        assert_eq!(AvRtDeleteThreadOrderingGroup(context), TRUE);
        assert_eq!(AvRtDeleteThreadOrderingGroup(context), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(
            AvRtCreateThreadOrderingGroupExA(out, period, id, INFINITE, b"Capture\0".as_ptr()),
            TRUE
        );
        assert_ne!(out.read_unaligned(), context);
        assert_eq!(AvRtDeleteThreadOrderingGroup(out.read_unaligned()), TRUE);
    }
}

#[test]
fn one_turn_per_period_in_join_order() {
    unsafe {
        let (parent, id) = group(20_000, INFINITE);
        let order = Arc::new(Mutex::new(Vec::new()));
        let ready = Arc::new(Barrier::new(5));
        let mut children = Vec::new();
        for index in [0, 1, 3, 4] {
            let (tx, rx) = mpsc::channel();
            let order = Arc::clone(&order);
            let ready = Arc::clone(&ready);
            let worker = thread::spawn(move || {
                let mut context = null_mut();
                assert_eq!(
                    AvRtJoinThreadOrderingGroup(
                        &mut context,
                        id.as_ptr().cast(),
                        (index < 2) as BOOL
                    ),
                    TRUE
                );
                tx.send(()).unwrap();
                ready.wait();
                for turn in 0..3 {
                    assert_eq!(AvRtWaitOnThreadOrderingGroup(context), TRUE);
                    order.lock().unwrap().push((turn, index));
                }
                assert_eq!(AvRtLeaveThreadOrderingGroup(context), TRUE);
            });
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            children.push(worker);
        }
        ready.wait();
        for turn in 0..3 {
            assert_eq!(AvRtWaitOnThreadOrderingGroup(parent), TRUE);
            order.lock().unwrap().push((turn, 2));
        }
        // A further parent Wait yields the final turn to its successors.
        assert_eq!(AvRtWaitOnThreadOrderingGroup(parent), TRUE);
        for worker in children {
            worker.join().unwrap();
        }
        assert_eq!(AvRtDeleteThreadOrderingGroup(parent), TRUE);
        let expected: Vec<_> = (0..3)
            .flat_map(|turn| (0..5).map(move |idx| (turn, idx)))
            .collect();
        assert_eq!(*order.lock().unwrap(), expected);
    }
}

#[test]
fn timeout_evicts_client_but_expired_parent_closes_group() {
    unsafe {
        let (parent, id) = group(200_000, &800_000);
        let (joined, ready) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut context = null_mut();
            assert_eq!(
                AvRtJoinThreadOrderingGroup(&mut context, id.as_ptr().cast(), TRUE),
                TRUE
            );
            assert_eq!(AvRtWaitOnThreadOrderingGroup(context), TRUE);
            joined.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(AvRtWaitOnThreadOrderingGroup(context), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(AvRtLeaveThreadOrderingGroup(context), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(AvRtWaitOnThreadOrderingGroup(parent), TRUE);
        resume.send(()).unwrap();
        worker.join().unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while find(parent as usize).is_some() && Instant::now() < until {
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(AvRtWaitOnThreadOrderingGroup(parent), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
        assert_eq!(AvRtDeleteThreadOrderingGroup(parent), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn infinite_timeout_releases_waiters_on_parent_exit() {
    unsafe {
        let (tx, rx) = mpsc::channel();
        let (finish, end) = mpsc::channel();
        let creator = thread::spawn(move || {
            let (_, id) = group(10_000, INFINITE);
            tx.send(id).unwrap();
            end.recv_timeout(Duration::from_secs(2)).unwrap();
        });
        let id = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut child = null_mut();
        assert_eq!(
            AvRtJoinThreadOrderingGroup(&mut child, id.as_ptr().cast(), FALSE),
            TRUE
        );
        finish.send(()).unwrap();
        assert_eq!(AvRtWaitOnThreadOrderingGroup(child), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
        creator.join().unwrap();
    }
}
