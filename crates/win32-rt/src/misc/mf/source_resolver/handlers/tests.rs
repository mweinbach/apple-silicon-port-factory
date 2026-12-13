//! Local activation, callback and cancellation integration tests.

use super::super::tests::{byte_stream, make_callback, wave};
use super::*;
use crate::misc::mf::MFCreateSourceResolver;
use crate::misc::mfplat::mft_enum::create_activate_with_attrs_factory;
use crate::strings::to_wide_z;
use crate::types::{E_FAIL, E_NOINTERFACE};
use std::sync::atomic::AtomicU32;
use std::time::Duration;

type TestHandler = ComObj<Arc<State>>;

#[derive(Default)]
struct State {
    finished: AtomicU32,
    props: Mutex<Option<usize>>,
    pending: Mutex<Option<ComPtr>>,
    begun: Option<mpsc::Sender<()>>,
}

unsafe extern "win64" fn test_qi(
    this: *mut TestHandler,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_SCHEME_HANDLER, IID_IMFByteStreamHandler],
    )
}

unsafe fn notify(
    this: *mut TestHandler,
    object: &ComPtr,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let obj = TestHandler::inner(this);
    *obj.props.lock().unwrap() = Some(props as usize);
    let result = match receive_com(|p| MFCreateAsyncResult(object.as_ptr(), callback, state, p)) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if let Some(begun) = &obj.begun {
        if cookie.is_null() {
            return E_POINTER;
        }
        cookie.write_unaligned(object.clone().into_raw());
        *obj.pending.lock().unwrap() = Some(result);
        return begun.send(()).map_or(E_FAIL, |_| S_OK);
    }
    let hr = com_call_slot(callback, 4, result.as_ptr() as u64, 0, 0);
    if !cookie.is_null() {
        // This cookie becomes available only after an inline completion.
        // It must never replace the next handler's pending cookie.
        cookie.write_unaligned(object.clone().into_raw());
    }
    hr
}

unsafe extern "win64" fn begin_scheme(
    this: *mut TestHandler,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    if url.is_null() || flags & (RESOLVE_STREAM | RESOLVE_SOURCE) == 0 {
        return E_INVALIDARG;
    }
    let stream = byte_stream(&wave());
    notify(this, &stream, props, cookie, callback, state)
}

unsafe extern "win64" fn begin_stream(
    this: *mut TestHandler,
    stream: *mut c_void,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    if (url.is_null() && flags & IGNORE_EXTENSION == 0) || flags & RESOLVE_SOURCE == 0 {
        return E_INVALIDARG;
    }
    let Some(stream) = ComPtr::retain(stream) else {
        return E_POINTER;
    };
    match wave_source::open(&stream) {
        Ok(source) => notify(this, &source, props, cookie, callback, state),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn end<const KIND: u32>(
    this: *mut TestHandler,
    result: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    TestHandler::inner(this)
        .finished
        .fetch_add(1, Ordering::AcqRel);
    let hr = com_call_slot(result, 4, 0, 0, 0);
    if hr < 0 {
        return hr;
    }
    kind.write_unaligned(KIND);
    com_call_slot(result, 6, out as u64, 0, 0)
}

unsafe extern "win64" fn test_cancel(this: *mut TestHandler, cookie: *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_POINTER;
    }
    let pending = TestHandler::inner(this).pending.lock().unwrap().take();
    let Some(result) = pending else {
        return E_UNEXPECTED;
    };
    let _ = com_call_slot(
        result.as_ptr(),
        5,
        MF_E_OPERATION_CANCELLED as u32 as u64,
        0,
        0,
    );
    MFInvokeCallback(result.as_ptr())
}

unsafe extern "win64" fn max_bytes(_this: *mut TestHandler, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(12);
    S_OK
}

unsafe fn activation(state: Arc<State>, scheme: bool) -> ComPtr {
    static SCHEME: OnceLock<[usize; 6]> = OnceLock::new();
    static STREAM: OnceLock<[usize; 7]> = OnceLock::new();
    ComPtr::from_raw(create_activate_with_attrs_factory(Arc::new(
        move |_, iid, out| {
            let table = if scheme && *iid == IID_SCHEME_HANDLER {
                register_vtable_once(&SCHEME, || {
                    [
                        test_qi as *const () as usize,
                        com_add_ref::<Arc<State>> as *const () as usize,
                        com_release::<Arc<State>> as *const () as usize,
                        begin_scheme as *const () as usize,
                        end::<OBJECT_STREAM> as *const () as usize,
                        test_cancel as *const () as usize,
                    ]
                })
            } else if !scheme && *iid == IID_IMFByteStreamHandler {
                register_vtable_once(&STREAM, || {
                    [
                        test_qi as *const () as usize,
                        com_add_ref::<Arc<State>> as *const () as usize,
                        com_release::<Arc<State>> as *const () as usize,
                        begin_stream as *const () as usize,
                        end::<OBJECT_SOURCE> as *const () as usize,
                        test_cancel as *const () as usize,
                        max_bytes as *const () as usize,
                    ]
                })
            } else {
                return E_NOINTERFACE;
            };
            out.write_unaligned(TestHandler::new(table, state.clone()).cast());
            S_OK
        },
    )))
    .unwrap()
}

struct Registered(Vec<ComPtr>);

impl Drop for Registered {
    fn drop(&mut self) {
        // All registrations still have a reference in self. Keep final
        // releases out of the registry critical section.
        let mut entries = HANDLERS.lock().unwrap();
        entries.retain(|e| !self.0.iter().any(|v| v.as_ptr() == e.activate.as_ptr()));
    }
}

#[test]
fn registrations_match_newest_first_and_respect_disable_local_plugins() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        assert_eq!(
            crate::lookup("mfplat.dll", "MFRegisterLocalSchemeHandler"),
            Some(MFRegisterLocalSchemeHandler as *const ())
        );
        assert_eq!(
            crate::lookup("mfplat.dll", "MFRegisterLocalByteStreamHandler"),
            Some(MFRegisterLocalByteStreamHandler as *const ())
        );
        let first = Arc::new(State::default());
        let next = Arc::new(State::default());
        let stream = Arc::new(State::default());
        let held = Registered(vec![
            activation(first.clone(), true),
            activation(next.clone(), true),
            activation(stream.clone(), false),
        ]);
        let mut units = vec![0xfau8];
        for unit in to_wide_z("mf-test-inline:") {
            units.extend_from_slice(&unit.to_le_bytes());
        }
        let scheme = units.as_ptr().add(1).cast::<u16>();
        let url = to_wide_z("MF-TEST-inline:item.demo-audio");
        let extension = to_wide_z(".DEMO-AUDIO");
        let mime = to_wide_z("audio/x-demo");
        assert_eq!(
            MFRegisterLocalSchemeHandler(null(), held.0[0].as_ptr()),
            E_INVALIDARG
        );
        assert_eq!(
            MFRegisterLocalSchemeHandler(scheme, null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            MFRegisterLocalByteStreamHandler(null(), null(), held.0[2].as_ptr()),
            E_INVALIDARG
        );
        for activation in &held.0[..2] {
            assert_eq!(
                MFRegisterLocalSchemeHandler(scheme, activation.as_ptr()),
                S_OK
            );
        }
        assert_eq!(
            MFRegisterLocalByteStreamHandler(extension.as_ptr(), mime.as_ptr(), held.0[2].as_ptr()),
            S_OK
        );
        let resolver = receive_com(|p| MFCreateSourceResolver(p)).unwrap();
        let props = resolver.as_ptr();
        let mut kind = OBJECT_INVALID;
        let mut out = null_mut::<c_void>();
        for extra in [DISABLE_LOCAL_PLUGINS, 0] {
            let hr = com_call_slot_raw(
                resolver.as_ptr(),
                3,
                &[
                    url.as_ptr() as u64,
                    (RESOLVE_STREAM | extra) as u64,
                    props as u64,
                    &mut kind as *mut u32 as u64,
                    &mut out as *mut _ as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(
                hr,
                if extra == 0 {
                    S_OK
                } else {
                    MF_E_UNSUPPORTED_SCHEME
                }
            );
        }
        let bs = ComPtr::from_raw(out).unwrap();
        assert_eq!(kind, OBJECT_STREAM);
        assert_eq!(first.finished.load(Ordering::Acquire), 0);
        assert_eq!(next.finished.load(Ordering::Acquire), 1);
        assert_eq!(*next.props.lock().unwrap(), Some(props as usize));
        for extra in [DISABLE_LOCAL_PLUGINS, 0] {
            let hr = com_call_slot_raw(
                resolver.as_ptr(),
                4,
                &[
                    bs.as_ptr() as u64,
                    url.as_ptr() as u64,
                    (RESOLVE_SOURCE | extra) as u64,
                    props as u64,
                    &mut kind as *mut u32 as u64,
                    &mut out as *mut _ as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(
                hr,
                if extra == 0 {
                    S_OK
                } else {
                    MF_E_UNSUPPORTED_BYTESTREAM_TYPE
                }
            );
        }
        let source = ComPtr::from_raw(out).unwrap();
        assert_eq!(kind, OBJECT_SOURCE);
        assert_eq!(stream.finished.load(Ordering::Acquire), 1);
        assert_eq!(*stream.props.lock().unwrap(), Some(props as usize));
        assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), S_OK);
    }
}

#[test]
fn reader_forwards_configuration_through_scheme_stream_and_direct_mime_resolution() {
    use crate::misc::mfplat::MFCreateAttributes;
    use crate::misc::mfreadwrite::{
        MFCreateSourceReaderFromByteStream, MFCreateSourceReaderFromURL,
    };
    use crate::misc::propsys::create_memory_property_store;

    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let scheme = Arc::new(State::default());
        let stream = Arc::new(State::default());
        let held = Registered(vec![
            activation(scheme.clone(), true),
            activation(stream.clone(), false),
        ]);
        let name = to_wide_z("mf-reader-config:");
        let extension = to_wide_z(".config-audio");
        let mime = to_wide_z("audio/x-config");
        assert_eq!(
            MFRegisterLocalSchemeHandler(name.as_ptr(), held.0[0].as_ptr()),
            S_OK
        );
        assert_eq!(
            MFRegisterLocalByteStreamHandler(extension.as_ptr(), mime.as_ptr(), held.0[1].as_ptr()),
            S_OK
        );
        let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
        let props = receive_com(|p| create_memory_property_store(&IID_PROPERTY_STORE, p)).unwrap();
        assert_eq!(
            com_call_slot(
                attrs.as_ptr(),
                27,
                &MF_SOURCE_READER_MEDIASOURCE_CONFIG as *const _ as u64,
                props.as_usize() as u64,
                0,
            ),
            S_OK
        );
        let url = to_wide_z("mf-reader-config:item.config-audio");
        let reader =
            receive_com(|p| MFCreateSourceReaderFromURL(url.as_ptr(), attrs.as_ptr(), p)).unwrap();
        assert_eq!(scheme.finished.load(Ordering::Acquire), 1);
        assert_eq!(stream.finished.load(Ordering::Acquire), 1);
        assert_eq!(*scheme.props.lock().unwrap(), Some(props.as_usize()));
        assert_eq!(stream.props.lock().unwrap().take(), Some(props.as_usize()));
        drop(reader);

        let bs = byte_stream(&wave());
        let metadata = bs.query_interface(&IID_IMFAttributes).unwrap();
        assert_eq!(
            com_call_slot(
                metadata.as_ptr(),
                25,
                &CONTENT_TYPE as *const _ as u64,
                mime.as_ptr() as u64,
                0,
            ),
            S_OK
        );
        let _reader =
            receive_com(|p| MFCreateSourceReaderFromByteStream(bs.as_ptr(), attrs.as_ptr(), p))
                .unwrap();
        assert_eq!(scheme.finished.load(Ordering::Acquire), 1);
        assert_eq!(stream.finished.load(Ordering::Acquire), 2);
        assert_eq!(*stream.props.lock().unwrap(), Some(props.as_usize()));
    }
}

#[test]
fn async_plugin_cancel_forwards_cookie_and_consumes_completion_once() {
    check_async_cancel(false);
}

#[test]
fn async_cancel_reaches_deferred_stream_after_inline_scheme_callback() {
    check_async_cancel(true);
}

fn check_async_cancel(chained: bool) {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let (sender, receiver) = mpsc::channel();
        let state = Arc::new(State {
            begun: Some(sender),
            ..State::default()
        });
        let inline = Arc::new(State::default());
        let held = Registered(if chained {
            vec![
                activation(inline.clone(), true),
                activation(state.clone(), false),
            ]
        } else {
            vec![activation(state.clone(), true)]
        });
        let name = to_wide_z("mf-test-defer:");
        assert_eq!(
            MFRegisterLocalSchemeHandler(name.as_ptr(), held.0[0].as_ptr()),
            S_OK
        );
        if chained {
            let extension = to_wide_z(".deferred-audio");
            assert_eq!(
                MFRegisterLocalByteStreamHandler(extension.as_ptr(), null(), held.0[1].as_ptr()),
                S_OK
            );
        }
        let url = to_wide_z("mf-test-defer:item.deferred-audio");
        let resolver = receive_com(|p| MFCreateSourceResolver(p)).unwrap();
        let (callback, results) = make_callback();
        let mut cookie = null_mut::<c_void>();
        assert_eq!(
            com_call_slot_raw(
                resolver.as_ptr(),
                5,
                &[
                    url.as_ptr() as u64,
                    if chained {
                        RESOLVE_SOURCE as u64
                    } else {
                        RESOLVE_STREAM as u64
                    },
                    0,
                    &mut cookie as *mut _ as u64,
                    callback.as_ptr() as u64,
                    0,
                ]
            )
            .unwrap() as HRESULT,
            S_OK
        );
        let cookie = ComPtr::from_raw(cookie).unwrap();
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            com_call_slot(resolver.as_ptr(), 9, cookie.as_ptr() as u64, 0, 0),
            S_OK
        );
        let result = results.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            com_call_slot(result.as_ptr(), 4, 0, 0, 0),
            MF_E_OPERATION_CANCELLED
        );
        let mut kind = OBJECT_STREAM;
        let mut out = 1usize as *mut c_void;
        assert_eq!(
            com_call_slot(
                resolver.as_ptr(),
                6,
                result.as_ptr() as u64,
                &mut kind as *mut u32 as u64,
                &mut out as *mut _ as u64
            ),
            MF_E_OPERATION_CANCELLED
        );
        assert!(out.is_null());
        assert_eq!(kind, OBJECT_INVALID);
        assert_eq!(state.finished.load(Ordering::Acquire), 1);
        assert_eq!(inline.finished.load(Ordering::Acquire), u32::from(chained));
        assert_eq!(
            com_call_slot(resolver.as_ptr(), 9, cookie.as_ptr() as u64, 0, 0),
            MF_E_UNEXPECTED
        );
    }
}
