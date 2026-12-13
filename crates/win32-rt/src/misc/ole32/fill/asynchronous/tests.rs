use super::*;
use crate::misc::coml2::CreateILockBytesOnHGlobal;
use crate::strings::to_wide_z;
use std::sync::atomic::{AtomicU32, Ordering};

unsafe fn memory() -> (ComPtr, ComPtr, Arc<Signal>) {
    let mut p = null_mut();
    assert_eq!(CreateILockBytesOnHGlobal(null_mut(), 1, &mut p), S_OK);
    let bytes = ComPtr::from_raw(p).unwrap();
    assert_eq!(
        StgGetIFillLockBytesOnILockBytes(bytes.as_ptr(), &mut p),
        S_OK
    );
    let writer = ComPtr::from_raw(p).unwrap();
    let reader = writer.query_interface(&IID_ILockBytes).unwrap();
    let state = ComObj::<Fill>::inner(p.cast()).progress.clone();
    (writer, reader, state)
}

unsafe fn compound() -> Vec<u8> {
    let (_bytes, root) = ole_stream::new_compound().unwrap();
    let name = to_wide_z("payload");
    let stm = output(root.as_ptr(), 3, &[name.as_ptr() as u64, 0x1012, 0, 0]).unwrap();
    let mut done = 0u32;
    let input = b"test";
    call(
        stm.as_ptr(),
        4,
        &[
            input.as_ptr() as u64,
            4,
            std::ptr::addr_of_mut!(done) as u64,
        ],
    )
    .unwrap();
    assert_eq!(done, 4);
    drop(stm);
    call(root.as_ptr(), 9, &[0]).unwrap();
    ole_stream::serialize(root.as_ptr()).unwrap()
}

struct Sink {
    writer: ComPtr,
    bytes: Vec<u8>,
    calls: AtomicU32,
}

unsafe extern "win64" fn sink_qi(
    this: *mut ComObj<Sink>,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    crate::com::qi_helper(this, iid, out, &[advice::NOTIFY])
}

unsafe extern "win64" fn progress(
    this: *mut ComObj<Sink>,
    current: u32,
    maximum: u32,
    accurate: BOOL,
    owner: BOOL,
) -> HRESULT {
    let sink = ComObj::inner(this);
    if current != 2 || maximum as usize != sink.bytes.len() || accurate != 1 || owner != 1 {
        return E_INVALIDARG;
    }
    match sink.calls.fetch_add(1, Ordering::SeqCst) {
        0 => E_PENDING,
        1 => 0x30202, // STG_S_RETRYNOW
        2 => {
            let writer = sink.writer.as_ptr().cast();
            let hr = append(writer, sink.bytes.as_ptr().add(2), maximum - 2, null_mut());
            if hr < 0 {
                return hr;
            }
            // Complete inside the sink. STG_S_BLOCK must notice that the last
            // byte arrived before the caller could enter its condition wait.
            let hr = terminate(writer, 0);
            if hr < 0 {
                hr
            } else {
                0x30201
            }
        }
        _ => E_FAIL,
    }
}

unsafe fn subscribe(storage: &ComPtr, sink: Sink) -> (ComPtr, ComPtr, u32) {
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let methods = register_vtable_once(&TABLE, || {
        [
            sink_qi as *const () as usize,
            com_add_ref::<Sink> as *const () as usize,
            com_release::<Sink> as *const () as usize,
            progress as *const () as usize,
        ]
    });
    let sink = ComPtr::from_raw(ComObj::new(methods, sink).cast()).unwrap();
    let container = storage
        .query_interface(&IID_IConnectionPointContainer)
        .unwrap();
    let identity = container.query_interface(&IID_IUnknown).unwrap();
    assert_eq!(identity.as_ptr(), storage.as_ptr());
    let notify = advice::NOTIFY;
    let cp = output(container.as_ptr(), 4, &[std::ptr::addr_of!(notify) as u64]).unwrap();
    let mut cookie = [0u8; 6];
    let out = cookie.as_mut_ptr().add(1).cast::<u32>();
    assert_eq!(
        call(cp.as_ptr(), 5, &[sink.as_usize() as u64, out as u64]),
        Ok(S_OK)
    );
    assert_ne!(out.read_unaligned(), 0);
    assert_eq!((cookie[0], cookie[5]), (0, 0));
    (cp, sink, out.read_unaligned())
}

#[test]
fn file_only_registration_flags_and_invalid_compounds() {
    unsafe {
        let open: unsafe extern "win64" fn(Object, u32, u32, Output) -> HRESULT =
            StgOpenAsyncDocfileOnIFillLockBytes;
        assert_eq!(
            crate::lookup("ole32.dll", "StgOpenAsyncDocfileOnIFillLockBytes"),
            Some(open as *const ())
        );
        let (writer, reader, state) = memory();
        let w = writer.as_ptr();
        let mut out = 1usize as Object;
        assert_eq!(open(w, 0, 0, null_mut()), E_POINTER);
        for (mode, flags, hr) in [
            (0, 0, E_INVALIDARG),
            (0, 2, E_INVALIDARG),
            (2, 0, STG_E_ACCESSDENIED),
            (0x40000, 0, STG_E_INVALIDFLAG),
        ] {
            assert_eq!(open(w, mode, flags, &mut out), hr);
            assert!(out.is_null());
        }
        assert_eq!(append(w.cast(), b"abc".as_ptr(), 3, null_mut()), S_OK);
        assert_eq!(terminate(w.cast(), 0), S_OK);
        assert_eq!(
            open_reader(state, reader, 0x10, true),
            Err(STG_E_INVALIDHEADER)
        );
    }
}

#[test]
fn pending_retry_reentrant_completion_and_read_only_tree_copy() {
    unsafe {
        let (writer, reader, state) = memory();
        let bytes = compound();
        let w = writer.as_ptr().cast();
        assert_eq!(expected(w, bytes.len() as u64), S_OK);
        assert_eq!(append(w, bytes.as_ptr(), 2, null_mut()), S_OK);
        let root = ComPtr::from_raw(open_reader(state, reader, 0x10, true).unwrap()).unwrap();
        let sink = Sink {
            writer,
            bytes,
            calls: AtomicU32::new(0),
        };
        let (point, sink, cookie) = subscribe(&root, sink);
        let name = to_wide_z("payload");
        let args = [name.as_ptr() as u64, 0, 0x10, 0];
        assert_eq!(output(root.as_ptr(), 4, &args).unwrap_err(), E_PENDING);
        let stream = output(root.as_ptr(), 4, &args).unwrap();
        assert_eq!(
            ComObj::<Sink>::inner(sink.as_ptr().cast())
                .calls
                .load(Ordering::SeqCst),
            3
        );
        assert_eq!(call(point.as_ptr(), 6, &[cookie as u64]), Ok(S_OK));
        assert!(call(point.as_ptr(), 6, &[cookie as u64]).is_err());
        assert_eq!(
            call(stream.as_ptr(), 4, &[0, 0, 0]),
            Err(STG_E_ACCESSDENIED)
        );
        let (_bytes, copy) = ole_stream::new_compound().unwrap();
        assert_eq!(
            call(root.as_ptr(), 7, &[1, 0, 0, copy.as_usize() as u64]),
            Err(STG_E_INVALIDPARAMETER)
        );
        assert_eq!(
            call(root.as_ptr(), 7, &[0, 0, 0, copy.as_usize() as u64]),
            Ok(S_OK)
        );
        let second = output(copy.as_ptr(), 4, &args).unwrap();
        for stm in [&stream, &second] {
            let mut bytes = [0xabu8; 6];
            assert_eq!(
                call(stm.as_ptr(), 3, &[bytes.as_mut_ptr().add(1) as u64, 4, 0]),
                Ok(S_OK)
            );
            assert_eq!(&bytes, b"\xabtest\xab");
        }
    }
}

#[test]
fn no_sink_waiter_wakes_on_cancellation() {
    unsafe {
        let (writer, reader, state) = memory();
        let root = ComPtr::from_raw(open_reader(state, reader, 0x10, false).unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut stat = STATSTG::default();
            tx.send(view_stat(root.as_ptr().cast(), &mut stat, STATFLAG_NONAME))
                .unwrap();
        });
        assert_eq!(terminate(writer.as_ptr().cast(), 1), S_OK);
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(3)),
            Ok(STG_E_TERMINATED)
        );
        thread.join().unwrap();
    }
}
