//! Local Media Foundation resolution and async entry points. Adapted from
//! Wine 12.0-rc2 dlls/mfplat/main.c and dlls/mfreadwrite/reader.c (Copyright
//! 2014 Austin English), dlls/mf/main.c (Copyright 2015 Austin English) and
//! dlls/mf/scheme_handler.c (Copyright 2022 Nikolay Sivov for CodeWeavers).
//! LGPL-2.1-or-later. The supported list reflects the native handlers here.

mod handlers;
mod direct;

pub(crate) use direct::create_handler;

pub use handlers::{MFRegisterLocalByteStreamHandler, MFRegisterLocalSchemeHandler};

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::com::{
    com_add_ref, com_call_qi, com_call_slot, com_release, guid, qi_helper, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid,
};
use crate::misc::mferror::{
    MF_E_OPERATION_CANCELLED, MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::async_extension;
use crate::misc::mfplat::{
    IID_IMFAsyncCallback, MFCreateAsyncResult, MFCreateFile, MFCreatePathFromURL, MFInvokeCallback,
    MFPutWorkItem, E_UNEXPECTED, MFASYNC_CALLBACK_QUEUE_IO,
};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::propsys::InitPropVariantFromStringVector;
use crate::strings::wide_vec_unaligned;
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

use super::{check_hr, receive_com, source_reader, wave_source, IID_IMFMediaSource};

pub(super) const IID_RESOLVER: Guid = guid("fbe5a32d-a497-4b61-bb85-97b1a848a6e3");
const RESOLVE_SOURCE: u32 = 1;
const RESOLVE_STREAM: u32 = 2;
const IGNORE_EXTENSION: u32 = 0x10;
const KEEP_ALIVE: u32 = 0x20;
const WRITE: u32 = 0x20000;
const OBJECT_SOURCE: u32 = 0;
const OBJECT_STREAM: u32 = 1;
const OBJECT_INVALID: u32 = 2;
const MF_SOURCE_READER_MEDIASOURCE_CONFIG: Guid = guid("9085abeb-0354-48f9-abb5-200df838c68e");
const IID_PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const BUILTIN_MIME_TYPES: &[&str] = &[
    "audio/wav",
    "audio/x-wav",
    "audio/mpeg",
    "audio/mp3",
    "audio/aac",
    "audio/aacp",
    "video/x-msvideo",
    "video/x-ms-asf",
    "audio/mp4",
    "video/mp4",
    "audio/3gpp",
    "video/3gpp",
];

pub(super) unsafe fn handler_strings(out: *mut u8, schemes: bool) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let names: &[&str] = if schemes {
        &["file:"]
    } else {
        BUILTIN_MIME_TYPES
    };
    let strings: Vec<Vec<u16>> = names
        .iter()
        .map(|name| name.encode_utf16().chain([0]).collect())
        .collect();
    let ptrs: Vec<_> = strings.iter().map(|name| name.as_ptr()).collect();
    InitPropVariantFromStringVector(ptrs.as_ptr(), ptrs.len() as u32, out)
}

struct Request {
    flags: u32,
    input: Input,
    url: Option<Vec<u16>>,
    props: Option<ComPtr>,
}

enum Input {
    File(Vec<u16>),
    Stream(ComPtr),
    Scheme(ComPtr),
    Direct(ComPtr, direct::Open),
}

enum Prepared {
    BuiltIn(Output),
    Handler(handlers::Operation),
}

struct Output {
    kind: u32,
    object: ComPtr,
}

impl Request {
    unsafe fn new(
        stream: Option<*mut c_void>,
        url: *const u16,
        flags: u32,
        props: *mut c_void,
    ) -> Result<Self, HRESULT> {
        if stream.is_some_and(|s| s.is_null()) || (stream.is_none() && url.is_null()) {
            return Err(E_POINTER);
        }
        if flags & (IGNORE_EXTENSION | KEEP_ALIVE) == (IGNORE_EXTENSION | KEEP_ALIVE)
            || flags & (RESOLVE_SOURCE | RESOLVE_STREAM) == (RESOLVE_SOURCE | RESOLVE_STREAM)
        {
            return Err(MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS);
        }
        if flags & (RESOLVE_SOURCE | RESOLVE_STREAM) == 0 {
            return Err(E_INVALIDARG);
        }

        let mut units = wide_vec_unaligned(url);
        let name = String::from_utf16_lossy(&units);
        let original = (!url.is_null()).then(|| {
            let mut value = units.clone();
            value.push(0);
            value
        });
        if stream.is_none() {
            if name.is_empty() {
                return Err(E_INVALIDARG);
            }
            let file_url = name
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("file:"));
            let drive =
                name.as_bytes().get(1) == Some(&b':') && name.as_bytes()[0].is_ascii_alphabetic();
            if !drive {
                if let Some(handler) = handlers::scheme(&name, flags) {
                    return Ok(Self {
                        flags,
                        input: Input::Scheme(handler),
                        url: original,
                        props: ComPtr::retain(props),
                    });
                }
            }
            if !drive
                && !file_url
                && name
                    .split(['/', '\\'])
                    .next()
                    .is_some_and(|p| p.contains(':'))
            {
                log::warn!(target: "mf", "IMFSourceResolver has no local handler for the URL scheme (flags {flags:#x})");
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
            // The local handler never reaches out to a remote file server.
            let local = if file_url { &name[5..] } else { &name };
            if (local.starts_with("//") && !local.starts_with("///")) || local.starts_with("\\\\") {
                log::warn!(target: "mf", "IMFSourceResolver local file handler rejects remote authorities");
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
            units.push(0);
            if file_url {
                let mut path = null_mut();
                check_hr(MFCreatePathFromURL(units.as_ptr(), &mut path))?;
                if path.is_null() {
                    return Err(E_UNEXPECTED);
                }
                units = wide_vec_unaligned(path);
                CoTaskMemFree(path.cast());
                units.push(0);
            }
        }
        let input = match stream {
            Some(s) => Input::Stream(receive_com(|out| com_call_qi(s, &IID_IMFByteStream, out))?),
            None => Input::File(units),
        };
        Ok(Self {
            flags,
            input,
            url: original,
            props: ComPtr::retain(props),
        })
    }

    unsafe fn prepare(&self) -> Result<Prepared, HRESULT> {
        let stream = match &self.input {
            Input::Direct(stream, open) => {
                return Ok(Prepared::BuiltIn(Output {
                    kind: OBJECT_SOURCE,
                    object: open(stream.as_ptr())?,
                }));
            }
            Input::Scheme(handler) => {
                return Ok(Prepared::Handler(handlers::Operation {
                    handler: handler.clone(),
                    stream: None,
                }))
            }
            Input::File(units) => {
                // MF_ACCESSMODE_READ[WRITE], MF_OPENMODE_FAIL_IF_NOT_EXIST.
                let access = if self.flags & WRITE != 0 { 3 } else { 1 };
                receive_com(|out| MFCreateFile(access, 0, 0, units.as_ptr(), out))?
            }
            Input::Stream(stream) => stream.clone(),
        };
        if self.flags & RESOLVE_STREAM != 0 {
            return Ok(Prepared::BuiltIn(Output {
                kind: OBJECT_STREAM,
                object: stream,
            }));
        }
        let url = self.url.as_ref().map_or(std::ptr::null(), |u| u.as_ptr());
        if let Some(handler) = handlers::byte_stream(&stream, url, self.flags)? {
            return Ok(Prepared::Handler(handlers::Operation {
                handler,
                stream: Some(stream),
            }));
        }
        let object = wave_source::open(&stream).inspect_err(|hr| {
            if *hr == MF_E_UNSUPPORTED_BYTESTREAM_TYPE {
                log::warn!(target: "mf", "IMFSourceResolver found no compatible byte stream handler (flags {:#x})", self.flags);
            }
        })?;
        Ok(Prepared::BuiltIn(Output {
            kind: OBJECT_SOURCE,
            object,
        }))
    }

    unsafe fn resolve(&self) -> Result<Output, HRESULT> {
        match self.prepare()? {
            Prepared::BuiltIn(output) => Ok(output),
            Prepared::Handler(operation) => operation.sync(self),
        }
    }
}

pub(crate) unsafe fn create_reader(
    stream: Option<*mut c_void>,
    url: *const u16,
    attributes: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if let Some(object) = stream {
        if object.is_null() {
            return E_POINTER;
        }
        // Wine's CreateSourceReaderFromByteStream first checks for a dual
        // IMFMediaSource / IMFByteStream and preserves its ownership policy.
        if let Ok(source) = receive_com(|p| com_call_qi(object, &IID_IMFMediaSource, p)) {
            return source_reader::create_source_reader_from_media_source(
                source.as_ptr(),
                attributes,
                out,
            );
        }
    }
    let flags = RESOLVE_SOURCE
        | if stream.is_some() {
            IGNORE_EXTENSION
        } else {
            0
        };
    // GetUnknown is optional here, as in Wine's source-reader factories.
    // The property store belongs to the resolver and any handler chain
    // for the lifetime of the request, not only the initial URL lookup.
    let props = if attributes.is_null() {
        None
    } else {
        receive_com(|p| {
            com_call_slot(
                attributes,
                17,
                &MF_SOURCE_READER_MEDIASOURCE_CONFIG as *const _ as u64,
                &IID_PROPERTY_STORE as *const _ as u64,
                p as u64,
            )
        })
        .ok()
    };
    let result = Request::new(
        stream,
        url,
        flags,
        props.as_ref().map_or(null_mut(), ComPtr::as_ptr),
    )
    .and_then(|r| r.resolve());
    let source = match result {
        Ok(value) => value.object,
        Err(hr) => return hr,
    };
    // This source was created by the reader. The disconnect attribute only
    // applies to an externally supplied IMFMediaSource.
    let hr = source_reader::create_reader_from_resolved_source(source.as_ptr(), attributes, out);
    if hr < 0 {
        let _ = com_call_slot(source.as_ptr(), 12, 0, 0, 0);
    }
    hr
}

unsafe fn publish(
    result: Result<Output, HRESULT>,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    match result {
        Ok(value) => {
            kind.write_unaligned(value.kind);
            out.write_unaligned(value.object.into_raw());
            S_OK
        }
        Err(hr) => {
            kind.write_unaligned(OBJECT_INVALID);
            write_null_out(out);
            hr
        }
    }
}

// A result owns its pending value. The resolver never stores a result, which
// would create a cycle when the callback state is the resolver itself.
struct Completion {
    owner: Arc<Identity>,
    from_stream: bool,
    output: Mutex<Option<Result<Output, HRESULT>>>,
}

struct Identity {
    direct: Option<(direct::Open, u64)>,
}
type Resolver = ComObj<Arc<Identity>>;

unsafe extern "win64" fn query(
    this: *mut Resolver,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_RESOLVER])
}

unsafe extern "win64" fn from_url(
    _this: *mut Resolver,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if url.is_null() || kind.is_null() || out.is_null() {
        return E_POINTER;
    }
    publish(
        Request::new(None, url, flags, props).and_then(|r| r.resolve()),
        kind,
        out,
    )
}

unsafe extern "win64" fn from_stream(
    _this: *mut Resolver,
    stream: *mut c_void,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if stream.is_null() || kind.is_null() || out.is_null() {
        return E_POINTER;
    }
    publish(
        Request::new(Some(stream), url, flags, props).and_then(|r| r.resolve()),
        kind,
        out,
    )
}

const REQUESTED: u8 = 0;
const CANCELLED: u8 = 1;
const COMPLETED: u8 = 2;

struct Cancel {
    owner: Weak<Identity>,
    progress: Arc<Progress>,
}

struct Progress {
    phase: AtomicU8,
    pending: Mutex<Option<Arc<handlers::Pending>>>,
}

unsafe extern "win64" fn cookie_query(
    this: *mut ComObj<Cancel>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[])
}

fn cookie_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cookie_query as *const () as usize,
            com_add_ref::<Cancel> as *const () as usize,
            com_release::<Cancel> as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cancel(this: *mut Resolver, cookie: *mut c_void) -> HRESULT {
    if !cookie.cast::<ComObj<Cancel>>().is_aligned() {
        return E_UNEXPECTED;
    }
    let Some(cookie) = ComObj::<Cancel>::from_iface(cookie, cookie_vtable()) else {
        return E_UNEXPECTED;
    };
    if !cookie
        .inner
        .owner
        .ptr_eq(&Arc::downgrade(Resolver::inner(this)))
    {
        return E_UNEXPECTED;
    }
    let progress = &cookie.inner.progress;
    match progress
        .phase
        .compare_exchange(REQUESTED, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
    {
        Ok(_) => {
            let pending = progress
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            pending.map_or(S_OK, |operation| operation.cancel())
        }
        Err(_) => MF_E_UNEXPECTED,
    }
}

struct Job {
    request: Request,
    delivery: Arc<Delivery>,
}

struct Delivery {
    owner: Arc<Identity>,
    progress: Arc<Progress>,
    from_stream: bool,
    callback: ComPtr,
    state: Option<ComPtr>,
}

unsafe extern "win64" fn work_query(
    this: *mut ComObj<Job>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn work_parameters(
    _this: *mut ComObj<Job>,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    // IMFAsyncCallback::GetParameters uses E_NOTIMPL for the default queue.
    E_NOTIMPL
}

unsafe extern "win64" fn work_invoke(this: *mut ComObj<Job>, _result: *mut c_void) -> HRESULT {
    let job = ComObj::inner(this);
    if job.delivery.progress.phase.load(Ordering::Acquire) == CANCELLED {
        return job.delivery.complete(Err(MF_E_OPERATION_CANCELLED));
    }
    match job.request.prepare() {
        Ok(Prepared::Handler(handler)) => handler.start(&job.request, &job.delivery),
        Ok(Prepared::BuiltIn(output)) => job.delivery.complete(Ok(output)),
        Err(hr) => job.delivery.complete(Err(hr)),
    }
}

impl Delivery {
    unsafe fn complete(&self, mut output: Result<Output, HRESULT>) -> HRESULT {
        match self.progress.phase.swap(COMPLETED, Ordering::AcqRel) {
            CANCELLED => output = Err(MF_E_OPERATION_CANCELLED),
            COMPLETED => return E_UNEXPECTED,
            _ => (),
        }
        let pending = self
            .progress
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(pending);
        let object = output.as_ref().map_or(null_mut(), |o| o.object.as_ptr());
        let state = self.state.as_ref().map_or(null_mut(), ComPtr::as_ptr);
        let result =
            match receive_com(|p| MFCreateAsyncResult(object, self.callback.as_ptr(), state, p)) {
                Ok(result) => result,
                Err(hr) => return hr,
            };
        if let Err(hr) = &output {
            let _ = com_call_slot(result.as_ptr(), 5, *hr as u32 as u64, 0, 0);
        }
        let Some(extension) = async_extension(result.as_ptr()) else {
            return E_UNEXPECTED;
        };
        let entry = Completion {
            owner: self.owner.clone(),
            from_stream: self.from_stream,
            output: Mutex::new(Some(output)),
        };
        if extension.set(Box::new(entry)).is_err() {
            return E_UNEXPECTED;
        }
        MFInvokeCallback(result.as_ptr())
    }
}

unsafe fn begin(
    this: *mut Resolver,
    input: Option<*mut c_void>,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    write_null_out(cookie);
    let Some(callback) = ComPtr::retain(callback) else {
        return E_POINTER;
    };
    let owner = Resolver::inner(this).clone();
    let request = match owner.direct {
        Some((open, _)) => direct::request(input, flags, props, open),
        None => Request::new(input, url, flags, props),
    };
    let request = match request {
        Ok(request) => request,
        Err(hr) => return hr,
    };
    let progress = Arc::new(Progress {
        phase: AtomicU8::new(REQUESTED),
        pending: Mutex::new(None),
    });
    let cancel = Cancel {
        owner: Arc::downgrade(&owner),
        progress: progress.clone(),
    };
    let job = Job {
        request,
        delivery: Arc::new(Delivery {
            owner,
            progress,
            from_stream: input.is_some(),
            callback,
            state: ComPtr::retain(state),
        }),
    };
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            work_query as *const () as usize,
            com_add_ref::<Job> as *const () as usize,
            com_release::<Job> as *const () as usize,
            work_parameters as *const () as usize,
            work_invoke as *const () as usize,
        ]
    });
    let worker = ComObj::new(vtable, job);
    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker.cast(), null_mut());
    ComObj::release(worker);
    if hr >= 0 && !cookie.is_null() {
        cookie.write_unaligned(ComObj::new(cookie_vtable(), cancel).cast());
    }
    hr
}

unsafe extern "win64" fn begin_url(
    this: *mut Resolver,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    begin(this, None, url, flags, props, cookie, callback, state)
}

unsafe extern "win64" fn begin_stream(
    this: *mut Resolver,
    stream: *mut c_void,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    begin(
        this,
        Some(stream),
        url,
        flags,
        props,
        cookie,
        callback,
        state,
    )
}

unsafe fn finish(
    this: *mut Resolver,
    result: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
    from_stream: bool,
) -> HRESULT {
    if result.is_null() || kind.is_null() || out.is_null() {
        return E_POINTER;
    }
    let Some(done) = async_extension(result)
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<Completion>())
    else {
        return E_UNEXPECTED;
    };
    if done.from_stream != from_stream || !Arc::ptr_eq(&done.owner, Resolver::inner(this)) {
        return E_UNEXPECTED;
    }
    let entry = done.output.lock().unwrap_or_else(|e| e.into_inner()).take();
    match entry {
        Some(output) => publish(output, kind, out),
        None => E_UNEXPECTED,
    }
}

unsafe extern "win64" fn end_url(
    this: *mut Resolver,
    result: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    finish(this, result, kind, out, false)
}

unsafe extern "win64" fn end_stream(
    this: *mut Resolver,
    result: *mut c_void,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    finish(this, result, kind, out, true)
}

pub(super) unsafe fn create(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Arc<Identity>> as *const () as usize,
            com_release::<Arc<Identity>> as *const () as usize,
            from_url as *const () as usize,
            from_stream as *const () as usize,
            begin_url as *const () as usize,
            end_url as *const () as usize,
            begin_stream as *const () as usize,
            end_stream as *const () as usize,
            cancel as *const () as usize,
        ]
    });
    out.write_unaligned(Resolver::new(vtable, Arc::new(Identity { direct: None })).cast());
    S_OK
}

#[cfg(test)]
mod tests;
