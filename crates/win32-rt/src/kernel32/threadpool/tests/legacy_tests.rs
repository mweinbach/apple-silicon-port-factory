use super::super::*;
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
use crate::teb::last_error;
use std::ptr::{null, null_mut};

unsafe extern "win64" fn event_worker(context: HANDLE) -> u32 {
    SetEvent(context) as u32
}

unsafe extern "win64" fn unused(_: HANDLE, _: u8) {}

#[test]
fn queued_callback_rechecks_target_and_retires_even_if_the_image_is_gone() {
    unsafe extern "win64" fn finish(instance: HANDLE, event: HANDLE) {
        SetEventWhenCallbackReturns(instance, event);
    }
    unsafe {
        let event = CreateEventW(null_mut(), TRUE, FALSE, null());
        assert!(!event.is_null());
        let stale = usize::MAX;
        assert!(!valid_callback(stale));
        let mut membership = Membership::default();
        membership.finalizer = finish as *const () as usize;
        // Construct the state after admission directly. No executable
        // mappings, real module unloads or modifications to guest code.
        let work = publish_work(WorkerCallback::Guest(stale), event, membership);
        SubmitThreadpoolWork(work);
        assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
        WaitForThreadpoolWorkCallbacks(work, FALSE);
        CloseThreadpoolWork(work);
        assert!(pin_work(work).is_none());
        assert_eq!(CloseHandle(event), TRUE);
    }
}

#[test]
fn handle_returning_legacy_timer_shares_queue_membership() {
    let set: unsafe extern "win64" fn(
        HANDLE,
        Option<WaitOrTimerCb>,
        HANDLE,
        u32,
        u32,
        BOOL,
    ) -> HANDLE = SetTimerQueueTimer;
    assert!(crate::lookup("kernel32.dll", "SetTimerQueueTimer").is_some());
    unsafe extern "win64" fn pulse(context: HANDLE, timed_out: u8) {
        if timed_out == 1 {
            SetEvent(context);
        }
    }
    unsafe {
        let queue = CreateTimerQueue();
        assert!(!queue.is_null());
        let event = CreateEventW(null_mut(), FALSE, FALSE, null());
        assert!(!event.is_null());
        assert!(set(queue, None, event, 0, 0, FALSE).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        // Noncanonical TRUE must not be interpreted as WT_* bits.
        let timer = set(queue, Some(pulse), event, 0, 0, -1);
        assert!(!timer.is_null());
        assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
        assert_eq!(
            DeleteTimerQueueTimer(queue, timer, INVALID_HANDLE_VALUE),
            TRUE
        );
        assert_eq!(DeleteTimerQueueEx(queue, INVALID_HANDLE_VALUE), TRUE);
        assert!(set(queue, Some(pulse), event, 0, 0, FALSE).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(CloseHandle(event), TRUE);
    }
}

#[test]
fn legacy_scheduling_accepts_long_and_retired_io_hints_but_rejects_token_transfer() {
    unsafe {
        let event = CreateEventW(null_mut(), FALSE, FALSE, null());
        assert!(!event.is_null());
        for (flags, expected) in [
            (0x80, err::ERROR_NOT_SUPPORTED),
            (0x100, err::ERROR_NOT_SUPPORTED),
            (0x200, err::ERROR_INVALID_PARAMETER),
            (WT_EXECUTEONLYONCE, err::ERROR_INVALID_PARAMETER),
        ] {
            assert_eq!(QueueUserWorkItem(event_worker, event, flags), FALSE);
            assert_eq!(last_error(), expected);
        }
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        for flags in [1, WT_EXECUTELONGFUNCTION, 1 | WT_EXECUTELONGFUNCTION] {
            assert_eq!(QueueUserWorkItem(event_worker, event, flags), TRUE);
            assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
        }
        let mut handle = INVALID_HANDLE_VALUE;
        assert_eq!(
            CreateTimerQueueTimer(
                &mut handle,
                null_mut(),
                Some(unused),
                null_mut(),
                INFINITE,
                1,
                WT_EXECUTEONLYONCE,
            ),
            FALSE
        );
        assert!(handle.is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(
            CreateTimerQueueTimer(
                &mut handle,
                null_mut(),
                Some(unused),
                null_mut(),
                INFINITE,
                0,
                0x20,
            ),
            FALSE
        );
        assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        assert!(handle.is_null());
        assert_eq!(
            RegisterWaitForSingleObject(&mut handle, event, Some(unused), null_mut(), INFINITE, 4,),
            FALSE
        );
        assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        assert!(handle.is_null());
        assert_eq!(CloseHandle(event), TRUE);
    }
}

#[test]
fn internal_work_and_timer_use_the_same_public_lifetime_and_instance() {
    unsafe extern "win64" fn pulse(instance: HANDLE, context: HANDLE, object: HANDLE) {
        if !instance.is_null() && !object.is_null() {
            SetEventWhenCallbackReturns(instance, context);
        }
    }
    unsafe {
        let event = CreateEventW(null_mut(), FALSE, FALSE, null());
        assert!(!event.is_null());
        let work = create_host_work(pulse, event);
        assert!(!work.is_null());
        SubmitThreadpoolWork(work);
        WaitForThreadpoolWorkCallbacks(work, FALSE);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
        CloseThreadpoolWork(work);
        assert!(pin_work(work).is_none());

        let timer = create_host_timer(pulse, event);
        assert!(!timer.is_null());
        SetThreadpoolTimer(timer, &FILETIME::from_u64(0), 0, 0);
        WaitForThreadpoolTimerCallbacks(timer, FALSE);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
        CloseThreadpoolTimer(timer);
        assert!(pin_timer(timer).is_none());
        assert_eq!(CloseHandle(event), TRUE);
    }
}

#[test]
fn protected_sibling_preserves_legacy_handles_deadlines_and_stack_limits() {
    use memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    unsafe {
        let page =
            VirtualAlloc(null_mut(), 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).cast::<u8>();
        assert!(!page.is_null());
        std::ptr::write_bytes(page, 0xbd, 0x4000);
        let limit = page.add(4096);
        let input = page.add(1).cast::<usize>();
        let output = page.add(21).cast::<usize>();
        let timer = page.add(41).cast::<HANDLE>();
        let wait = page.add(57).cast::<HANDLE>();
        let crossed = limit.sub(4);
        input.write_unaligned(0x200000);
        input.add(1).write_unaligned(0x1000);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(limit.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );

        let pool = CreateThreadpool(null_mut());
        assert!(!pool.is_null());
        assert_eq!(SetThreadpoolStackInformation(pool, input), TRUE);
        assert_eq!(SetThreadpoolStackInformation(pool, crossed.cast()), FALSE);
        assert_eq!(QueryThreadpoolStackInformation(pool, output), TRUE);
        assert_eq!(QueryThreadpoolStackInformation(pool, crossed.cast()), FALSE);
        CloseThreadpool(pool);
        assert_eq!(
            read_deadline(input.cast()).unwrap().unwrap().to_u64(),
            0x200000
        );
        assert!(read_deadline(crossed.cast()).is_err());
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        let count = || {
            let registry = crate::thread::defer_lock(&LEGACY);
            (registry.timers.len(), registry.waits.len())
        };
        let initial = count();
        let event = CreateEventW(null_mut(), TRUE, FALSE, null());
        assert!(!event.is_null());
        for (t, w, ok) in [(crossed.cast(), crossed.cast(), FALSE), (timer, wait, TRUE)] {
            let flags = 1 | WT_EXECUTELONGFUNCTION | WT_EXECUTEONLYONCE;
            assert_eq!(
                CreateTimerQueueTimer(t, null_mut(), Some(unused), null_mut(), INFINITE, 0, flags),
                ok
            );
            if ok == FALSE {
                assert_eq!(last_error(), err::ERROR_NOACCESS);
            }
            assert_eq!(
                RegisterWaitForSingleObject(w, event, Some(unused), null_mut(), INFINITE, flags),
                ok
            );
            if ok == FALSE {
                assert_eq!(last_error(), err::ERROR_NOACCESS);
                assert_eq!(count(), initial);
            }
        }
        assert_eq!(
            VirtualProtect(limit.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        assert_eq!(old, PAGE_NOACCESS);
        assert_eq!(
            crossed.cast::<u64>().read_unaligned(),
            0xbdbd_bdbd_bdbd_bdbd
        );
        assert_eq!(output.read_unaligned(), 0x200000);
        assert_eq!(output.add(1).read_unaligned(), 0x1000);
        for i in [0, 17, 20, 37, 40, 49, 56, 65] {
            assert_eq!(page.add(i).read(), 0xbd);
        }
        let timer = timer.read_unaligned();
        let wait = wait.read_unaligned();
        {
            let registry = crate::thread::defer_lock(&LEGACY);
            assert!(registry.timers[&(timer as usize)].membership.long_function);
            assert!(registry.waits[&(wait as usize)].membership.long_function);
        }
        assert_eq!(UnregisterWaitEx(wait, INVALID_HANDLE_VALUE), TRUE);
        assert_eq!(
            DeleteTimerQueueTimer(null_mut(), timer, INVALID_HANDLE_VALUE),
            TRUE
        );
        assert_eq!(count(), initial);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
    }
}
