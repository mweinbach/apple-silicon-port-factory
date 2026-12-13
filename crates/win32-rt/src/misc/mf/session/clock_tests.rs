//! Exercise IUnknown reentry on the presentation clock installed by a writer.

use super::*;
use crate::com::{qi_helper, register_vtable_once, ComObj};
use crate::misc::mf::{receive_com, tests::TestPlatform};
use crate::misc::mfmp4srcsnk::MFCreateMP3MediaSink;
use crate::misc::mfplat::MFCreateMFByteStreamOnStream;
use crate::misc::mfreadwrite::MFCreateSinkWriterFromMediaSink;
use crate::misc::ole32::memory_stream;
use std::ptr::null_mut;

struct Listener {
    clock: ComPtr,
    blocked: AtomicU32,
    queries: AtomicU32,
    stopped: AtomicU32,
}

type Object = ComObj<Listener>;

unsafe extern "win64" fn query(
    this: *mut Object,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFClockStateSink])
}

unsafe fn inspect(this: *mut Object) -> bool {
    let listener = Object::inner(this);
    let clock = clock_ref(listener.clock.as_usize()).unwrap();
    // A blocking GetState on a non-reentrant lock would hang the test
    // against the original implementation. Detect that condition first.
    if clock.state.try_lock().is_err() {
        listener.blocked.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let mut state = 0u32;
    if com_call_slot(
        listener.clock.as_ptr(),
        6,
        0,
        &mut state as *mut u32 as u64,
        0,
    ) == S_OK
    {
        listener.queries.fetch_add(1, Ordering::Relaxed);
    }
    true
}

unsafe extern "win64" fn add(this: *mut Object) -> u32 {
    let count = Object::add_ref(this);
    inspect(this);
    count
}

unsafe extern "win64" fn release(this: *mut Object) -> u32 {
    inspect(this);
    Object::release(this)
}

unsafe extern "win64" fn start(_: *mut Object, _: i64, _: i64) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stop(this: *mut Object, _: i64) -> HRESULT {
    if !inspect(this) {
        return E_FAIL;
    }
    let listener = Object::inner(this);
    listener.stopped.fetch_add(1, Ordering::Relaxed);
    com_call_slot(listener.clock.as_ptr(), 12, this as u64, 0, 0)
}

unsafe extern "win64" fn notify(_: *mut Object, _: i64) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn rate(_: *mut c_void, _: i64, _: f32) -> HRESULT {
    S_OK
}

crate::win64_bridge!(fn rate(*mut c_void, i64, f32) -> HRESULT);

#[test]
fn writer_clock_reference_methods_can_query_state_and_stop_can_unregister() {
    let _platform = TestPlatform::start();
    unsafe {
        static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                add as *const () as usize,
                release as *const () as usize,
                start as *const () as usize,
                stop as *const () as usize,
                notify as *const () as usize,
                notify as *const () as usize,
                crate::bridge_entry!(rate) as usize,
            ]
        });
        let inner = ComPtr::from_raw(memory_stream(&[])).unwrap();
        let bs = receive_com(|p| MFCreateMFByteStreamOnStream(inner.as_ptr(), p)).unwrap();
        let sink = receive_com(|p| MFCreateMP3MediaSink(bs.as_ptr(), p)).unwrap();
        let writer =
            receive_com(|p| MFCreateSinkWriterFromMediaSink(sink.as_ptr(), null_mut(), p)).unwrap();
        assert_eq!(com_call_slot(writer.as_ptr(), 5, 0, 0, 0), S_OK);
        let clock = receive_com(|p| com_call_slot(sink.as_ptr(), 10, p as u64, 0, 0)).unwrap();
        let listener = Object::new(
            table,
            Listener {
                clock: clock.clone(),
                blocked: AtomicU32::new(0),
                queries: AtomicU32::new(0),
                stopped: AtomicU32::new(0),
            },
        );
        let held = ComPtr::from_raw(listener.cast()).unwrap();
        assert_eq!(
            com_call_slot(clock.as_ptr(), 11, listener as u64, 0, 0),
            S_OK
        );
        assert_eq!(com_call_slot(writer.as_ptr(), 11, 0, 0, 0), S_OK);
        let probe = Object::inner(listener);
        assert_eq!(probe.blocked.load(Ordering::Acquire), 0);
        assert_eq!(probe.stopped.load(Ordering::Acquire), 1);
        assert!(probe.queries.load(Ordering::Acquire) >= 3);
        drop(held);
        drop(writer);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
    }
}
