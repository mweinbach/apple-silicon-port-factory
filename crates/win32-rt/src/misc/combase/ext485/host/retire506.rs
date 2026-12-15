use super::*;
use crate::com::com_call_release;
use crate::kernel32::threads::WaitForSingleObject;
use crate::misc::combase::{CoUninitialize, InternalIsProcessInitialized};

const COINIT_MULTITHREADED: u32 = 0x0;

unsafe fn dispatch_ftm_class_object(pfn: ValidatedCallback) -> AtMarshalResult {
    match dispatch_to_at_host(AtHostOp::GetClassObject {
        pfn,
        clsid: super::tests::CLSID_REG_FTM_CF,
        iid: IID_IClassFactory,
    }) {
        Ok(AtHostReply::Marshal(Ok(res @ AtMarshalResult::Stream(_)))) => res,
        _ => panic!("expected unmaterialized FTM PendingStream reply"),
    }
}

#[test]
fn unmaterialized_ftm_stream_releases_on_sta_shutdown_without_leak() {
    std::thread::spawn(|| unsafe {
        let pfn_raw =
            super::tests::register_fn(super::tests::reg_dll_get_class_object as *const () as usize);
        let pfn = ValidatedCallback::capture(pfn_raw as usize).unwrap();
        let baseline = super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst);

        assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
        let caller_tid = GetCurrentThreadId();

        // Dispatch real registered FTM GetClassObject calls directly without
        // materializing any PendingStream before host shutdown.
        let stale_after_shutdown = dispatch_ftm_class_object(pfn);
        let stale_next_materialize = dispatch_ftm_class_object(pfn);
        let stale_next_drop = dispatch_ftm_class_object(pfn);

        let old_host = ready_host().unwrap();
        let old_tid = old_host.host_tid.load(Ordering::Acquire);
        assert_ne!(old_tid, 0);
        assert_ne!(old_tid, caller_tid);
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline + 3
        );

        // Shut down COM while all three unmaterialized FTM replies are still held.
        super::tests::LAST_RELEASE_TID.store(0, Ordering::SeqCst);
        CoUninitialize();

        // All unclaimed FTM streams must be released on the retiring STA host thread.
        assert!(ready_host().is_none());
        assert_eq!(InternalIsProcessInitialized(), FALSE);
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline
        );
        assert_eq!(
            super::tests::LAST_RELEASE_TID.load(Ordering::SeqCst),
            old_tid
        );

        // Materializing a stale FTM reply after shutdown must fail cleanly without leaking.
        let mut stale_out: *mut c_void = null_mut();
        let out_span = capture_out_ptr(&mut stale_out).unwrap();
        assert_eq!(
            materialize_at_result(
                stale_after_shutdown,
                &IID_IClassFactory,
                &mut stale_out,
                &out_span,
            ),
            CO_E_NOTINITIALIZED
        );
        assert!(stale_out.is_null());
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline
        );

        // Enter the next COM lifetime with a fresh gATHost generation and live FTM factory.
        assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
        let mut fresh_cf: *mut c_void = null_mut();
        assert_eq!(
            InternalDoATClassCreate(
                pfn_raw,
                &super::tests::CLSID_REG_FTM_CF,
                &IID_IClassFactory,
                &mut fresh_cf,
            ),
            S_OK
        );
        assert!(!fresh_cf.is_null());
        let new_host = ready_host().unwrap();
        assert!(!Arc::ptr_eq(&old_host, &new_host));
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline + 1
        );

        // Materializing or dropping stale replies inside the next COM lifetime must not
        // touch the new host or release the live object.
        super::tests::LAST_RELEASE_TID.store(0, Ordering::SeqCst);
        let mut next_out: *mut c_void = null_mut();
        let next_span = capture_out_ptr(&mut next_out).unwrap();
        assert_eq!(
            materialize_at_result(
                stale_next_materialize,
                &IID_IClassFactory,
                &mut next_out,
                &next_span,
            ),
            CO_E_NOTINITIALIZED
        );
        assert!(next_out.is_null());

        drop(old_host);
        drop(stale_next_drop);

        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline + 1
        );
        assert_eq!(super::tests::LAST_RELEASE_TID.load(Ordering::SeqCst), 0);
        assert!(!new_host.stopping.load(Ordering::Acquire));
        assert!(Arc::ptr_eq(&new_host, &ready_host().unwrap()));

        assert_eq!(com_call_release(fresh_cf), 0);
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline
        );
        CoUninitialize();
        assert!(ready_host().is_none());
        assert_eq!(InternalIsProcessInitialized(), FALSE);
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline
        );
    })
    .join()
    .unwrap();
}

#[test]
fn unbalanced_thread_exit_initiates_host_shutdown() {
    let pfn_raw =
        super::tests::register_fn(super::tests::reg_dll_get_class_object as *const () as usize)
            as usize;
    let baseline = super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst);
    let spawns_before = AT_HOST_SPAWN_COUNT.load(Ordering::Acquire);
    let mut last_host: Option<Arc<AtHostState>> = None;

    for (idx, model) in [COINIT_MULTITHREADED, COINIT_APARTMENTTHREADED]
        .into_iter()
        .enumerate()
    {
        let (old_host, old_tid, cf_usize, stale_ftm) = std::thread::spawn(move || unsafe {
            assert_eq!(CoInitializeEx(null_mut(), model), S_OK);
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(
                    pfn_raw as *const c_void,
                    &super::tests::CLSID_REG_HOST_CF,
                    &IID_IClassFactory,
                    &mut cf,
                ),
                S_OK
            );
            assert!(!cf.is_null());

            let pfn = ValidatedCallback::capture(pfn_raw).unwrap();
            let stale_ftm = dispatch_ftm_class_object(pfn);
            let host = ready_host().unwrap();
            let host_tid = host.host_tid.load(Ordering::Acquire);
            assert_ne!(host_tid, 0);
            assert_ne!(host_tid, GetCurrentThreadId());
            assert_eq!(
                super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
                baseline + 2
            );
            super::tests::LAST_RELEASE_TID.store(0, Ordering::SeqCst);

            // Exit without CoUninitialize so ProxyApartment::drop triggers request_host_shutdown.
            (host, host_tid, cf as usize, stale_ftm)
        })
        .join()
        .unwrap();

        if let Some(prev) = last_host.as_ref() {
            assert!(!Arc::ptr_eq(prev, &old_host));
        }

        unsafe {
            assert!(old_host.stopping.load(Ordering::Acquire));
            assert_eq!(WaitForSingleObject(old_host.stopped.raw(), 5000), 0);
            assert!(ready_host().is_none());
            assert_eq!(InternalIsProcessInitialized(), FALSE);
            assert_eq!(
                super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
                baseline
            );
            assert_eq!(
                super::tests::LAST_RELEASE_TID.load(Ordering::SeqCst),
                old_tid
            );
            assert_eq!(
                AT_HOST_SPAWN_COUNT.load(Ordering::Acquire),
                spawns_before + idx as u32 + 1
            );

            // Detached proxy handle and unmaterialized reply clean up without touching any host.
            assert_eq!(com_call_release(cf_usize as *mut c_void), 0);
            drop(stale_ftm);
            assert_eq!(
                super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
                baseline
            );
        }
        last_host = Some(old_host);
    }

    // Verify a normal COM lifetime starts a clean new host after unbalanced thread exits.
    std::thread::spawn(move || unsafe {
        assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
        let mut fresh_cf: *mut c_void = null_mut();
        assert_eq!(
            InternalDoATClassCreate(
                pfn_raw as *const c_void,
                &super::tests::CLSID_REG_HOST_CF,
                &IID_IClassFactory,
                &mut fresh_cf,
            ),
            S_OK
        );
        assert!(!fresh_cf.is_null());
        let new_host = ready_host().unwrap();
        assert!(!Arc::ptr_eq(last_host.as_ref().unwrap(), &new_host));
        assert_eq!(
            AT_HOST_SPAWN_COUNT.load(Ordering::Acquire),
            spawns_before + 3
        );
        assert_eq!(com_call_release(fresh_cf), 0);
        CoUninitialize();
        assert!(ready_host().is_none());
        assert_eq!(InternalIsProcessInitialized(), FALSE);
        assert_eq!(
            super::tests::LIVE_HOST_OBJS.load(Ordering::SeqCst),
            baseline
        );
    })
    .join()
    .unwrap();
}
