use super::*;
use crate::misc::mfasfsrcsnk::{MFCreateASFContentInfo, MFCreateASFProfile};
use crate::misc::mfplat::{
    IID_IMFAttributes, MFCreateMFByteStreamOnStream, MFCreateMediaType,
    MFInitMediaTypeFromWaveFormatEx, MFShutdown, MFStartup, MFSTARTUP_LITE, MF_VERSION,
};
use crate::misc::ole32::CreateStreamOnHGlobal;
use crate::types::{E_FAIL, E_NOTIMPL, TRUE};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::SeqCst};

struct Platform;

impl Platform {
    unsafe fn start() -> Self {
        assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_LITE), S_OK);
        Self
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        unsafe { MFShutdown() };
    }
}

unsafe fn content() -> ComPtr {
    receive_com(|out| MFCreateASFContentInfo(out)).unwrap()
}

unsafe fn set_profile(info: &ComPtr) {
    // PCM, 8 kHz mono, sixteen bits per sample. No renderer is opened.
    let wave = [
        1u8, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0, 0, 0,
    ];
    let ty = receive_com(|out| MFCreateMediaType(out)).unwrap();
    assert_eq!(
        MFInitMediaTypeFromWaveFormatEx(ty.as_ptr(), wave.as_ptr(), 18),
        S_OK
    );
    let profile = receive_com(|out| MFCreateASFProfile(out)).unwrap();
    let stream =
        receive_com(|out| com_call_slot(profile.as_ptr(), 38, ty.as_usize() as u64, out as u64, 0))
            .unwrap();
    assert_eq!(com_call_slot(stream.as_ptr(), 35, 1, 0, 0), S_OK);
    assert_eq!(
        com_call_slot(profile.as_ptr(), 36, stream.as_usize() as u64, 0, 0),
        S_OK
    );
    assert_eq!(
        com_call_slot(info.as_ptr(), 7, profile.as_usize() as u64, 0, 0),
        S_OK
    );
}

unsafe fn get(activation: &ComPtr, iid: &Guid) -> Result<ComPtr, HRESULT> {
    receive_com(|out| {
        com_call_slot(
            activation.as_ptr(),
            33,
            (iid as *const Guid) as u64,
            out as u64,
            0,
        )
    })
}

unsafe fn count(sink: &ComPtr) -> Result<u32, HRESULT> {
    let mut n = 0;
    check_hr(com_call_slot(
        sink.as_ptr(),
        6,
        (&mut n as *mut u32) as u64,
        0,
        0,
    ))?;
    Ok(n)
}

unsafe fn finish(activation: &ComPtr, shutdown: bool) -> HRESULT {
    com_call_slot(activation.as_ptr(), if shutdown { 34 } else { 35 }, 0, 0, 0)
}

#[derive(Default)]
struct Calls {
    opens: AtomicU32,
    shutdowns: AtomicU32,
    detaches: AtomicU32,
    refuse_detach: AtomicBool,
    fail: AtomicBool,
    wrong_object: AtomicBool,
    parent: AtomicUsize,
    reentered: AtomicI32,
}

// A caller-supplied IMFActivate backed by a real memory stream. Track the
// calls made by the outer activation rather than inspecting its cache.
#[repr(C)]
struct Factory {
    header: AttrHeader,
    calls: Arc<Calls>,
    stream: Mutex<Option<Arc<ComPtr>>>,
}

unsafe extern "win64" fn open_stream(
    this: *mut Factory,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if read_guid(iid) != Some(IID_IMFByteStream) {
        return E_NOINTERFACE;
    }
    let factory = &*this;
    let calls = &factory.calls;
    calls.opens.fetch_add(1, SeqCst);
    let parent = calls.parent.swap(0, SeqCst);
    if parent != 0 {
        calls
            .reentered
            .store(com_call_slot(parent as Object, 34, 0, 0, 0), SeqCst);
    }
    if calls.fail.swap(false, SeqCst) {
        return E_FAIL;
    }
    if calls.wrong_object.swap(false, SeqCst) {
        return MFCreateASFContentInfo(out);
    }
    let current = factory.stream.lock().unwrap().clone();
    if let Some(stream) = current {
        return com_call_qi(stream.as_ptr(), iid, out);
    }
    let memory = match receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out)) {
        Ok(memory) => memory,
        Err(hr) => return hr,
    };
    let stream = match receive_com(|out| MFCreateMFByteStreamOnStream(memory.as_ptr(), out)) {
        Ok(stream) => Arc::new(stream),
        Err(hr) => return hr,
    };
    *factory.stream.lock().unwrap() = Some(Arc::clone(&stream));
    com_call_qi(stream.as_ptr(), iid, out)
}

unsafe extern "win64" fn release_stream<const SHUTDOWN: bool>(this: *mut Factory) -> HRESULT {
    let factory = &*this;
    if SHUTDOWN {
        factory.calls.shutdowns.fetch_add(1, SeqCst);
    } else {
        factory.calls.detaches.fetch_add(1, SeqCst);
        if factory.calls.refuse_detach.load(SeqCst) {
            return E_NOTIMPL;
        }
    }
    let active = factory.stream.lock().unwrap().take();
    drop(active);
    S_OK
}

unsafe fn byte_stream_factory(calls: &Arc<Calls>, initial: Option<ComPtr>) -> ComPtr {
    static TABLE: OnceLock<[usize; 36]> = OnceLock::new();
    let vtbl = register_vtable_once(&TABLE, || {
        let mut slots = [0; 36];
        slots[..33].copy_from_slice(&fill_attr_slots::<Factory>(query as *const () as usize));
        slots[33] = open_stream as *const () as usize;
        slots[34] = release_stream::<true> as *const () as usize;
        slots[35] = release_stream::<false> as *const () as usize;
        slots
    });
    let factory = Box::new(Factory {
        header: AttrHeader {
            vtbl,
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(0),
        },
        calls: Arc::clone(calls),
        stream: Mutex::new(initial.map(Arc::new)),
    });
    ComPtr::from_raw(Box::into_raw(factory).cast()).unwrap()
}

#[test]
fn exported_activations_validate_arguments_and_file_names() {
    unsafe {
        let _platform = Platform::start();
        type FileActivation = unsafe extern "win64" fn(*const u16, Object, *mut Object) -> HRESULT;
        type StreamActivation = unsafe extern "win64" fn(Object, Object, *mut Object) -> HRESULT;
        let file: FileActivation =
            std::mem::transmute(crate::lookup("mf.dll", "MFCreateASFMediaSinkActivate").unwrap());
        let stream: StreamActivation = std::mem::transmute(
            crate::lookup("mf.dll", "MFCreateASFStreamingMediaSinkActivate").unwrap(),
        );
        let info = content();
        let calls = Arc::new(Calls::default());
        let factory = byte_stream_factory(&calls, None);
        let mut out = info.as_ptr();
        assert_eq!(file(null(), null_mut(), null_mut()), E_POINTER);
        assert_eq!(stream(null_mut(), null_mut(), null_mut()), E_POINTER);
        assert_eq!(file(null(), info.as_ptr(), &mut out), E_POINTER);
        assert!(out.is_null());
        let name = to_wide_z("new.asf");
        assert_eq!(file(name.as_ptr(), null_mut(), &mut out), E_POINTER);
        assert_eq!(
            file(name.as_ptr(), factory.as_ptr(), &mut out),
            E_NOINTERFACE
        );
        assert_eq!(stream(null_mut(), info.as_ptr(), &mut out), E_POINTER);
        assert_eq!(stream(factory.as_ptr(), null_mut(), &mut out), E_POINTER);
        assert_eq!(
            stream(info.as_ptr(), info.as_ptr(), &mut out),
            E_NOINTERFACE
        );
        assert_eq!(
            stream(factory.as_ptr(), factory.as_ptr(), &mut out),
            E_NOINTERFACE
        );
        assert!(out.is_null());
        for (name, error) in [
            ("", E_INVALIDARG),
            (r"Q:\folder\", E_INVALIDARG),
            (r"\\host\share\file.asf", INVALID_NAME),
            (r"\\.\pipe\capture", INVALID_NAME),
            ("https://invalid.example/out.asf", INVALID_NAME),
            ("NUL", INVALID_NAME),
            (r"Q:\out\com2.asf", INVALID_NAME),
            ("PRN.asf", INVALID_NAME),
            ("file:alternate", INVALID_NAME),
        ] {
            out = info.as_ptr();
            assert_eq!(
                file(to_wide_z(name).as_ptr(), info.as_ptr(), &mut out),
                error
            );
            assert!(out.is_null());
        }
        assert_eq!(
            file([0xd800u16, 0].as_ptr(), info.as_ptr(), &mut out),
            INVALID_NAME
        );
        let unterminated = vec![b'a' as u16; 32_768];
        assert_eq!(
            file(unterminated.as_ptr(), info.as_ptr(), &mut out),
            INVALID_NAME
        );
        assert_eq!(calls.opens.load(SeqCst), 0);
        drop(factory);
        assert_eq!(Arc::strong_count(&calls), 1);
    }
}

#[test]
fn streaming_activation_owns_inputs_retries_and_obeys_nested_lifetimes() {
    unsafe {
        let _platform = Platform::start();
        let info = content();
        let calls = Arc::new(Calls::default());
        let factory = byte_stream_factory(&calls, None);
        let activation = receive_com(|out| {
            MFCreateASFStreamingMediaSinkActivate(factory.as_ptr(), info.as_ptr(), out)
        })
        .unwrap();
        drop(factory);
        assert_eq!(calls.opens.load(SeqCst), 0);
        for iid in [IID_IUnknown, IID_IMFAttributes, IID_IMFActivate] {
            assert_eq!(
                activation.query_interface(&iid).unwrap().as_ptr(),
                activation.as_ptr()
            );
        }
        let key = (&IID_IMFByteStream as *const Guid) as u64;
        assert_eq!(com_call_slot(activation.as_ptr(), 21, key, 1234, 0), S_OK);
        assert_eq!(finish(&activation, true), S_OK);
        assert_eq!(finish(&activation, false), S_OK);
        assert!(get(&activation, &IID_IMFMediaSink).is_err());
        assert_eq!(calls.opens.load(SeqCst), 0);
        set_profile(&info);
        drop(info);
        assert_eq!(
            get(&activation, &IID_IMFByteStream).err(),
            Some(E_NOINTERFACE)
        );
        assert_eq!(calls.opens.load(SeqCst), 0);

        calls.fail.store(true, SeqCst);
        calls.parent.store(activation.as_usize(), SeqCst);
        assert_eq!(get(&activation, &IID_IMFMediaSink).err(), Some(E_FAIL));
        assert_eq!(calls.reentered.load(SeqCst), MF_E_INVALIDREQUEST);
        assert_eq!(calls.shutdowns.load(SeqCst), 0);
        calls.wrong_object.store(true, SeqCst);
        assert_eq!(
            get(&activation, &IID_IMFMediaSink).err(),
            Some(E_NOINTERFACE)
        );
        assert_eq!(calls.shutdowns.load(SeqCst), 1);
        let first = get(&activation, &IID_IMFMediaSink).unwrap();
        assert_eq!(count(&first), Ok(1));
        // REFIID and void** are caller memory. Exercise both at odd
        // offsets, including output cleanup on a failed lookup.
        let mut guest = [0xa5u8; 26];
        let base = guest.as_mut_ptr();
        let iid = base.add(1).cast::<Guid>();
        let out = base.add(17).cast::<Object>();
        assert_eq!(
            com_call_slot(activation.as_ptr(), 33, 0, out as u64, 0),
            E_POINTER
        );
        assert!(out.read_unaligned().is_null());
        iid.write_unaligned(IID_IMFMediaSink);
        assert_eq!(
            com_call_slot(activation.as_ptr(), 33, iid as u64, 0, 0),
            E_POINTER
        );
        assert_eq!(
            com_call_slot(activation.as_ptr(), 33, iid as u64, out as u64, 0),
            S_OK
        );
        let cached = ComPtr::from_raw(out.read_unaligned()).unwrap();
        assert_eq!(cached.as_ptr(), first.as_ptr());
        drop(cached);
        assert_eq!((guest[0], guest[25]), (0xa5, 0xa5));
        for iid in [
            IID_IUnknown,
            IID_IMFFinalizableMediaSink,
            IID_IMFClockStateSink,
            IID_IMFMediaEventGenerator,
            IID_IMFASFContentInfo,
        ] {
            let view = get(&activation, &iid).unwrap();
            assert_eq!(
                view.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                first.as_ptr()
            );
        }
        assert_eq!(calls.opens.load(SeqCst), 3);
        calls.refuse_detach.store(true, SeqCst);
        assert_eq!(finish(&activation, false), E_NOTIMPL);
        assert_eq!(
            get(&activation, &IID_IMFMediaSink).unwrap().as_ptr(),
            first.as_ptr()
        );
        calls.refuse_detach.store(false, SeqCst);
        assert_eq!(finish(&activation, false), S_OK);
        assert_eq!(calls.detaches.load(SeqCst), 2);
        assert_eq!(count(&first), Ok(1));
        let second = get(&activation, &IID_IMFMediaSink).unwrap();
        assert_ne!(first.as_ptr(), second.as_ptr());
        assert_eq!(com_call_slot(first.as_ptr(), 11, 0, 0, 0), S_OK);
        assert_eq!(finish(&activation, true), S_OK);
        assert_eq!(count(&second), Err(MF_E_SHUTDOWN));
        assert_eq!(finish(&activation, true), S_OK);
        assert_eq!(calls.shutdowns.load(SeqCst), 2);
        let third = get(&activation, &IID_IMFMediaSink).unwrap();
        assert_ne!(second.as_ptr(), third.as_ptr());
        assert_eq!(calls.opens.load(SeqCst), 5);
        let mut value = 0u32;
        assert_eq!(
            com_call_slot(
                activation.as_ptr(),
                7,
                key,
                (&mut value as *mut u32) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(value, 1234);
        drop(activation);
        assert_eq!(Arc::strong_count(&calls), 1);
        assert_eq!(count(&third), Ok(1));
        assert_eq!(com_call_slot(third.as_ptr(), 11, 0, 0, 0), S_OK);
    }
}

struct PrivateDirectory(std::path::PathBuf);

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("created.asf"));
        let _ = std::fs::remove_file(self.0.join("keep.asf"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[test]
fn file_activation_copies_unaligned_name_and_never_truncates_a_destination() {
    unsafe {
        let _platform = Platform::start();
        let host = std::env::temp_dir().join(format!(
            "mf-asf-{}-{}",
            std::process::id(),
            libc::arc4random()
        ));
        std::fs::create_dir(&host).unwrap();
        let dir = PrivateDirectory(host);
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\MFAsfActivation", &dir.0);
        let target = dir.0.join("created.asf");
        let info = content();
        let mut input = vec![0xa5u8];
        for unit in to_wide_z(r"Q:\MFAsfActivation\created.asf") {
            input.extend_from_slice(&unit.to_le_bytes());
        }
        let mut storage = [0xa5u8; 10];
        let out = storage.as_mut_ptr().add(1).cast::<Object>();
        assert_eq!(
            MFCreateASFMediaSinkActivate(input.as_ptr().add(1).cast(), info.as_ptr(), out),
            S_OK
        );
        let activation = ComPtr::from_raw(out.read_unaligned()).unwrap();
        assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
        input.fill(0);
        assert!(!target.exists());
        assert!(get(&activation, &IID_IMFMediaSink).is_err());
        assert!(!target.exists());
        set_profile(&info);
        assert_eq!(
            get(&activation, &IID_IMFByteStream).err(),
            Some(E_NOINTERFACE)
        );
        assert!(!target.exists());
        let sink = get(&activation, &IID_IMFMediaSink).unwrap();
        assert!(target.is_file());
        assert_eq!(count(&sink), Ok(1));
        assert_eq!(
            get(&activation, &IID_IMFMediaSink).unwrap().as_ptr(),
            sink.as_ptr()
        );
        assert_eq!(finish(&activation, true), S_OK);
        drop(sink);

        let existing = dir.0.join("keep.asf");
        use std::io::Write;
        let mut file = std::fs::File::create_new(&existing).unwrap();
        file.write_all(b"keep this file").unwrap();
        drop(file);
        let name = to_wide_z(r"Q:\MFAsfActivation\keep.asf");
        let protected =
            receive_com(|out| MFCreateASFMediaSinkActivate(name.as_ptr(), info.as_ptr(), out))
                .unwrap();
        assert_eq!(get(&protected, &IID_IMFMediaSink).err(), Some(FILE_EXISTS));

        // The caller can return a valid IMFByteStream without write
        // access. Roll back that child activation on sink creation failure
        // so a retry can supply a new writable stream.
        let read_only = receive_com(|out| MFCreateFile(1, 0, 0, name.as_ptr(), out)).unwrap();
        let calls = Arc::new(Calls::default());
        let factory = byte_stream_factory(&calls, Some(read_only));
        let retry = receive_com(|out| {
            MFCreateASFStreamingMediaSinkActivate(factory.as_ptr(), info.as_ptr(), out)
        })
        .unwrap();
        assert_eq!(get(&retry, &IID_IMFMediaSink).err(), Some(E_INVALIDARG));
        assert_eq!(calls.shutdowns.load(SeqCst), 1);
        let recovered = get(&retry, &IID_IMFMediaSink).unwrap();
        assert_eq!(count(&recovered), Ok(1));
        assert_eq!(finish(&retry, true), S_OK);
        assert_eq!(calls.shutdowns.load(SeqCst), 2);
        assert_eq!(std::fs::read(existing).unwrap(), b"keep this file");
    }
}
