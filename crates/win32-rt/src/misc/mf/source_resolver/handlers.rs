//! Process-local source resolver handlers and IMFAsyncCallback bridge.
//! Adapted from Wine 12.0-rc2 dlls/mfplat/main.c,
//! Copyright 2014 Austin English, LGPL-2.1-or-later.

use super::*;
use crate::com::com_call_slot_raw;
use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
use crate::misc::mfplat::IID_IMFAttributes;
use std::ptr::null;
use std::sync::mpsc;

const IID_SCHEME_HANDLER: Guid = guid("6d4c7b74-52a0-4bb7-b0db-55f29f47a668");
const CONTENT_TYPE: Guid = guid("fc358289-3cb6-460c-a424-b6681260375a");
const ORIGIN_NAME: Guid = guid("fc358288-3cb6-460c-a424-b6681260375a");
const DISABLE_LOCAL_PLUGINS: u32 = 0x40;

struct Entry {
    scheme: Option<String>,
    extension: Option<String>,
    mime: Option<String>,
    activate: Arc<ComPtr>,
}

// The registration APIs are process-wide, with no corresponding unregister.
static HANDLERS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

unsafe fn string(value: *const u16) -> Option<String> {
    (!value.is_null()).then(|| String::from_utf16_lossy(&wide_vec_unaligned(value)))
}

pub unsafe extern "win64" fn MFRegisterLocalSchemeHandler(
    scheme: *const u16,
    activate: *mut c_void,
) -> HRESULT {
    if scheme.is_null() || activate.is_null() {
        return E_INVALIDARG;
    }
    let entry = Entry {
        scheme: string(scheme),
        extension: None,
        mime: None,
        activate: Arc::new(ComPtr::retain(activate).unwrap()),
    };
    HANDLERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(entry);
    S_OK
}

pub unsafe extern "win64" fn MFRegisterLocalByteStreamHandler(
    extension: *const u16,
    mime: *const u16,
    activate: *mut c_void,
) -> HRESULT {
    if (extension.is_null() && mime.is_null()) || activate.is_null() {
        return E_INVALIDARG;
    }
    let entry = Entry {
        scheme: None,
        extension: string(extension),
        mime: string(mime),
        activate: Arc::new(ComPtr::retain(activate).unwrap()),
    };
    HANDLERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(entry);
    S_OK
}

fn same(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
}

unsafe fn activate(iid: &Guid, matches: impl Fn(&Entry) -> bool) -> Option<ComPtr> {
    // Newest first. Release the lock before any guest code, including AddRef.
    let candidates: Vec<_> = HANDLERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .filter(|entry| matches(entry))
        .map(|entry| entry.activate.clone())
        .collect();
    candidates.iter().find_map(|candidate| {
        receive_com(|p| {
            com_call_slot(
                candidate.as_ptr(),
                33,
                iid as *const Guid as u64,
                p as u64,
                0,
            )
        })
        .ok()
    })
}

pub(super) unsafe fn scheme(name: &str, flags: u32) -> Option<ComPtr> {
    if flags & DISABLE_LOCAL_PLUGINS != 0 {
        return None;
    }
    let scheme = name.get(..=name.find(':')?)?;
    activate(&IID_SCHEME_HANDLER, |entry| {
        same(entry.scheme.as_deref(), Some(scheme))
    })
}

unsafe fn get_string(attrs: &ComPtr, key: &Guid) -> Option<String> {
    let mut value: *mut u16 = null_mut();
    let mut len = 0u32;
    let hr = com_call_slot(
        attrs.as_ptr(),
        13,
        key as *const Guid as u64,
        &mut value as *mut _ as u64,
        &mut len as *mut u32 as u64,
    );
    if hr < 0 || value.is_null() {
        return None;
    }
    let result = string(value);
    CoTaskMemFree(value.cast());
    result
}

pub(super) unsafe fn byte_stream(
    stream: &ComPtr,
    supplied_url: *const u16,
    flags: u32,
) -> Result<Option<ComPtr>, HRESULT> {
    let attrs = stream.query_interface(&IID_IMFAttributes).ok();
    let mime = attrs.as_ref().and_then(|a| get_string(a, &CONTENT_TYPE));
    let url =
        string(supplied_url).or_else(|| attrs.as_ref().and_then(|a| get_string(a, &ORIGIN_NAME)));
    let extension = url.as_deref().and_then(|name| {
        let file = name.split(['?', '#']).next()?.rsplit(['/', '\\']).next()?;
        file.get(file.rfind('.')?..)
    });
    if flags & DISABLE_LOCAL_PLUGINS == 0 {
        if let Some(handler) = activate(&IID_IMFByteStreamHandler, |entry| {
            same(entry.mime.as_deref(), mime.as_deref())
                || same(entry.extension.as_deref(), extension)
        }) {
            return Ok(Some(handler));
        }
    }
    let known_mime = mime.as_deref().is_some_and(|s| {
        BUILTIN_MIME_TYPES
            .iter()
            .any(|name| s.eq_ignore_ascii_case(name))
    });
    let extensions = [
        ".wav", ".mp3", ".aac", ".adts", ".avi", ".asf", ".wma", ".wmv", ".mp4", ".m4a", ".m4v",
        ".mp4v", ".3gp", ".3gpp", ".mov",
    ];
    if flags & IGNORE_EXTENSION == 0
        && !known_mime
        && extension
            .is_some_and(|e| e != "." && !extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
    {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    Ok(None)
}

pub(super) struct Operation {
    pub handler: ComPtr,
    pub stream: Option<ComPtr>,
}

pub(super) struct Pending {
    handler: ComPtr,
    cookie: ComPtr,
}

impl Pending {
    pub(super) unsafe fn cancel(&self) -> HRESULT {
        com_call_slot(self.handler.as_ptr(), 5, self.cookie.as_ptr() as u64, 0, 0)
    }
}

enum Reply {
    Sync(mpsc::Sender<Result<Output, HRESULT>>),
    Async(Arc<Delivery>),
}

impl Reply {
    unsafe fn complete(self, output: Result<Output, HRESULT>) -> HRESULT {
        match self {
            Self::Sync(sender) => sender.send(output).map_or(E_UNEXPECTED, |_| S_OK),
            Self::Async(delivery) => delivery.complete(output),
        }
    }

    // An IMFSchemeHandler may return an IMFByteStream even for a source
    // request. Continue directly on the handler's callback queue without
    // blocking that queue waiting for the next handler's callback.
    unsafe fn resolve_stream(self, request: Request) -> HRESULT {
        if let Self::Async(delivery) = &self {
            if delivery.progress.phase.load(Ordering::Acquire) == CANCELLED {
                return self.complete(Err(MF_E_OPERATION_CANCELLED));
            }
        }
        match request.prepare() {
            Ok(Prepared::BuiltIn(output)) => self.complete(Ok(output)),
            Ok(Prepared::Handler(handler)) => handler.dispatch(&request, self),
            Err(hr) => self.complete(Err(hr)),
        }
    }
}

type ReplySlot = Arc<Mutex<Option<Reply>>>;

struct StreamConfig {
    flags: u32,
    url: Option<Vec<u16>>,
    props: Option<ComPtr>,
}

struct HandlerCallback {
    handler: ComPtr,
    expected: u32,
    follow: Option<StreamConfig>,
    reply: ReplySlot,
}

type Callback = ComObj<HandlerCallback>;

unsafe extern "win64" fn query(
    this: *mut Callback,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn params(
    _this: *mut Callback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn invoke(this: *mut Callback, result: *mut c_void) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    let callback = Callback::inner(this);
    let reply = callback
        .reply
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(reply) = reply else {
        return E_UNEXPECTED;
    };
    if let Reply::Async(delivery) = &reply {
        // Once this handler invokes its callback its cookie no longer
        // identifies an outstanding operation. Release it outside the lock.
        let old = delivery
            .progress
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(old);
    }
    let mut kind = OBJECT_INVALID;
    let output = receive_com(|p| {
        com_call_slot(
            callback.handler.as_ptr(),
            4,
            result as u64,
            &mut kind as *mut u32 as u64,
            p as u64,
        )
    })
    .and_then(|object| {
        if kind != callback.expected && !(kind == OBJECT_STREAM && callback.follow.is_some()) {
            return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
        }
        let iid = if kind == OBJECT_SOURCE {
            IID_IMFMediaSource
        } else {
            IID_IMFByteStream
        };
        Ok(Output {
            kind,
            object: object.query_interface(&iid)?,
        })
    });
    match (output, &callback.follow) {
        (
            Ok(Output {
                kind: OBJECT_STREAM,
                object,
            }),
            Some(config),
        ) => reply.resolve_stream(Request {
            flags: config.flags,
            input: Input::Stream(object),
            url: config.url.clone(),
            props: config.props.clone(),
        }),
        (output, _) => reply.complete(output),
    }
}

impl Operation {
    unsafe fn begin(
        &self,
        request: &Request,
        reply: ReplySlot,
        cookie: *mut *mut c_void,
    ) -> HRESULT {
        static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let vtable = register_vtable_once(&VTABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<HandlerCallback> as *const () as usize,
                com_release::<HandlerCallback> as *const () as usize,
                params as *const () as usize,
                invoke as *const () as usize,
            ]
        });
        let callback = Callback::new(
            vtable,
            HandlerCallback {
                handler: self.handler.clone(),
                expected: if request.flags & RESOLVE_SOURCE != 0 {
                    OBJECT_SOURCE
                } else {
                    OBJECT_STREAM
                },
                follow: (self.stream.is_none() && request.flags & RESOLVE_SOURCE != 0).then(|| {
                    StreamConfig {
                        flags: request.flags,
                        url: request.url.clone(),
                        props: request.props.clone(),
                    }
                }),
                reply,
            },
        );
        let args = [
            self.stream.as_ref().map_or(null_mut(), ComPtr::as_ptr) as u64,
            request.url.as_ref().map_or(null(), |u| u.as_ptr()) as u64,
            request.flags as u64,
            request.props.as_ref().map_or(null_mut(), ComPtr::as_ptr) as u64,
            cookie as u64,
            callback as u64,
            self.handler.as_ptr() as u64,
        ];
        let offset = usize::from(self.stream.is_none());
        let hr = com_call_slot_raw(self.handler.as_ptr(), 3, &args[offset..])
            .map_or(E_NOTIMPL, |hr| hr as HRESULT);
        Callback::release(callback);
        hr
    }

    pub(super) unsafe fn sync(self, request: &Request) -> Result<Output, HRESULT> {
        let (sender, receiver) = mpsc::channel();
        check_hr(self.dispatch(request, Reply::Sync(sender)))?;
        receiver.recv().unwrap_or(Err(E_UNEXPECTED))
    }

    pub(super) unsafe fn start(self, request: &Request, delivery: &Arc<Delivery>) -> HRESULT {
        self.dispatch(request, Reply::Async(delivery.clone()))
    }

    unsafe fn dispatch(self, request: &Request, reply: Reply) -> HRESULT {
        let delivery = match &reply {
            Reply::Sync(_) => None,
            Reply::Async(delivery) => Some(delivery.clone()),
        };
        let mut cookie = null_mut();
        let out = if delivery.is_some() {
            &mut cookie as *mut _
        } else {
            null_mut()
        };
        let slot = Arc::new(Mutex::new(Some(reply)));
        let hr = self.begin(request, slot.clone(), out);
        let cookie = ComPtr::from_raw(cookie);
        if hr < 0 {
            let reply = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            return reply.map_or(S_OK, |reply| reply.complete(Err(hr)));
        }
        if let (Some(cookie), Some(delivery)) = (cookie, delivery) {
            let pending = Arc::new(Pending {
                handler: self.handler,
                cookie,
            });
            let mut current = delivery
                .progress
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // An inline first-stage callback may have installed a new
            // handler and cookie before the first BeginCreateObject returns.
            if slot.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                return S_OK;
            }
            match delivery.progress.phase.load(Ordering::Acquire) {
                REQUESTED => *current = Some(pending),
                CANCELLED => {
                    drop(current);
                    let _ = pending.cancel();
                }
                _ => (),
            }
        }
        S_OK
    }
}

#[cfg(test)]
mod tests;
