use super::super::*;
use crate::kernel32::file::{
    handle_has_completion_sink, register_external_io_handle, unregister_external_io_handle,
};
use std::ptr::null_mut;
use std::sync::mpsc;

type Record = (bool, usize, u32, usize, usize);

unsafe extern "win64" fn native_callback(
    instance: HANDLE,
    user: HANDLE,
    context: HANDLE,
    status: *const usize,
    io: *mut TpIo,
) {
    let tx = &*user.cast::<mpsc::Sender<Record>>();
    let _ = tx.send((
        !instance.is_null(),
        context as usize,
        status.read_unaligned() as u32,
        status.add(1).read_unaligned(),
        io as usize,
    ));
}

#[test]
fn native_io_skips_canceled_starts_without_swallowing_subsequent_requests() {
    unsafe {
        let mut slot = 0;
        let file = std::ptr::addr_of_mut!(slot).cast::<c_void>();
        register_external_io_handle(file);
        let (tx, rx) = mpsc::channel::<Record>();
        let user = std::ptr::addr_of!(tx).cast_mut().cast();
        assert!(create_native_io(
            crate::kernel32::file::lookup_io_completion_binding(file).unwrap(),
            usize::MAX,
            user,
            null_mut()
        )
        .is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(!handle_has_completion_sink(file));

        let io = create_native_io(
            crate::kernel32::file::lookup_io_completion_binding(file).unwrap(),
            native_callback as *const () as usize,
            user,
            null_mut(),
        );
        let object = pin_io(io).unwrap();
        StartThreadpoolIo(io);
        StartThreadpoolIo(io);
        WaitForThreadpoolIoCallbacks(io, TRUE);
        assert_eq!(object.state.lock().unwrap().skipped_io, 2);
        StartThreadpoolIo(io);
        let context = 0x1_2345_6789;
        let transferred = 0x2_3456_7890;
        let status = 0xc000_0011;
        assert!(object.dispatch_completion_status(context, status, transferred));
        WaitForThreadpoolIoCallbacks(io, FALSE);
        assert_eq!(
            rx.try_recv().unwrap(),
            (true, context, status as u32, transferred, io as usize)
        );
        CloseThreadpoolIo(io);
        assert!(pin_io(io).is_none());
        assert!(handle_has_completion_sink(file));
        assert!(object.dispatch_completion_status(2, 0, 1));
        assert!(handle_has_completion_sink(file));
        assert!(object.dispatch_completion_status(3, 0, 1));
        assert!(!handle_has_completion_sink(file));
        assert!(!object.dispatch_completion_status(4, 0, 1));
        assert!(rx.try_recv().is_err());
        unregister_external_io_handle(file);
    }
}

#[test]
fn native_release_keeps_a_pending_completion_alive_after_public_close() {
    unsafe {
        let mut slot = 0;
        let file = std::ptr::addr_of_mut!(slot).cast::<c_void>();
        register_external_io_handle(file);
        let (tx, rx) = mpsc::channel::<Record>();
        let io = create_native_io(
            crate::kernel32::file::lookup_io_completion_binding(file).unwrap(),
            native_callback as *const () as usize,
            std::ptr::addr_of!(tx).cast_mut().cast(),
            null_mut(),
        );
        let object = pin_io(io).unwrap();
        StartThreadpoolIo(io);
        CloseThreadpoolIo(io);
        assert!(pin_io(io).is_none());
        assert!(handle_has_completion_sink(file));
        assert!(object.dispatch_completion_status(0x123, 0, 2));
        wait_for_io(&object, false, false);
        assert_eq!(rx.try_recv().unwrap(), (true, 0x123, 0, 2, io as usize));
        assert!(!handle_has_completion_sink(file));
        unregister_external_io_handle(file);
    }
}

#[test]
fn io_cancellation_removes_queued_jobs_before_the_single_worker_is_free() {
    struct Gate {
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    unsafe extern "win64" fn hold(_: HANDLE, context: HANDLE, _: HANDLE) {
        let gate = &*context.cast::<Gate>();
        let _ = gate.started.send(());
        let _ = gate
            .release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5));
    }
    unsafe {
        let pool = CreateThreadpool(null_mut());
        SetThreadpoolThreadMaximum(pool, 1);
        let mut env = [0u8; 64];
        let ptr = env.as_mut_ptr();
        ptr.cast::<u32>().write_unaligned(1);
        ptr.add(8).cast::<HANDLE>().write_unaligned(pool);
        let (started, ready) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let gate = Gate {
            started,
            release: Mutex::new(release),
        };
        let work =
            CreateThreadpoolWork(hold, std::ptr::addr_of!(gate).cast_mut().cast(), ptr.cast());
        assert!(!work.is_null());
        SubmitThreadpoolWork(work);
        ready.recv_timeout(Duration::from_secs(5)).unwrap();

        let mut slot = 0;
        let file = std::ptr::addr_of_mut!(slot).cast::<c_void>();
        register_external_io_handle(file);
        let (tx, rx) = mpsc::channel::<Record>();
        let io = create_native_io(
            crate::kernel32::file::lookup_io_completion_binding(file).unwrap(),
            native_callback as *const () as usize,
            std::ptr::addr_of!(tx).cast_mut().cast(),
            ptr.cast(),
        );
        let object = pin_io(io).unwrap();
        let weak = Arc::downgrade(&object);
        StartThreadpoolIo(io);
        assert!(object.dispatch_completion_status(0xdead, 0, 1));
        assert_eq!(object.state.lock().unwrap().queued_callbacks, 1);
        WaitForThreadpoolIoCallbacks(io, TRUE);
        CloseThreadpoolIo(io);
        drop(object);
        let released = weak.upgrade().is_none();
        let _ = resume.send(());
        WaitForThreadpoolWorkCallbacks(work, FALSE);
        CloseThreadpoolWork(work);
        CloseThreadpool(pool);
        assert!(released);
        assert!(rx.try_recv().is_err());
        assert!(!handle_has_completion_sink(file));
        unregister_external_io_handle(file);
    }
}

#[test]
fn closing_the_original_file_does_not_strand_the_sink_on_its_duplicate() {
    use crate::kernel32::{file::CreatePipe, threads::CloseHandle};
    unsafe {
        let (mut read, mut write) = (null_mut(), null_mut());
        assert_eq!(CreatePipe(&mut read, &mut write, null_mut(), 0), TRUE);
        let duplicate = handles::duplicate(read).unwrap();
        let io = CreateThreadpoolIo(
            read,
            native_callback as *const c_void,
            null_mut(),
            null_mut(),
        );
        assert!(!io.is_null());
        assert_eq!(CloseHandle(read), TRUE);
        assert!(handle_has_completion_sink(duplicate));
        CloseThreadpoolIo(io);
        assert!(!handle_has_completion_sink(duplicate));
        assert_eq!(CloseHandle(duplicate), TRUE);
        assert_eq!(CloseHandle(write), TRUE);
    }
}
