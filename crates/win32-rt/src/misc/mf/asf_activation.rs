//! Lazy ASF file and streaming sink activation, Windows SDK wmcontainer.h.
//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-mfcreateasfmediasinkactivate
//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-mfcreateasfstreamingmediasinkactivate
//! Wine 12.0-rc2 dlls/mf/mf.spec lists both names without implementations.

use std::ffi::c_void;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_slot, read_guid, register_vtable_once, write_null_out, ComPtr, Guid,
    IID_IUnknown,
};
use crate::misc::mfasfsrcsnk::{
    create_configured_sink, validate_sink_profile, IID_IMFASFContentInfo,
    IID_IMFFinalizableMediaSink,
};
use crate::misc::mfplat::{
    attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore},
    IID_IMFActivate, IID_IMFMediaEventGenerator, MFCreateFile, MF_E_INVALIDREQUEST, MF_E_SHUTDOWN,
};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::strings::to_wide_z;
use crate::types::{err, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::{check_hr, receive_com, IID_IMFClockStateSink, IID_IMFMediaSink};

type Object = *mut c_void;
const INVALID_NAME: HRESULT = (0x8007_0000 | err::ERROR_INVALID_NAME) as HRESULT;
const FILE_EXISTS: HRESULT = (0x8007_0000 | err::ERROR_FILE_EXISTS) as HRESULT;

enum Destination {
    File(Vec<u16>),
    Stream(ComPtr),
}

// Capture unaligned WCHARs once. A malformed name must never select a
// replacement-character path or be interpreted as a URL or device.
fn capture_name(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    let bytes = crate::kernel32::memory::read_terminated_bytes::<2>(ptr as usize, 32_768).map_err(
        |error| match error {
            err::ERROR_INSUFFICIENT_BUFFER => INVALID_NAME,
            err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
            _ => E_POINTER,
        },
    )?;
    let name = char::decode_utf16(
        bytes
            .chunks_exact(2)
            .map(|u| u16::from_le_bytes([u[0], u[1]])),
    )
    .collect::<Result<String, _>>()
    .map_err(|_| INVALID_NAME)?
    .replace('/', "\\");
    if name.is_empty() || name.ends_with('\\') {
        return Err(E_INVALIDARG);
    }
    let local = |s: &str| {
        let tail = match s.as_bytes() {
            [drive, b':', ..] if drive.is_ascii_alphabetic() => &s[2..],
            _ => s,
        };
        !tail.is_empty()
            && !tail.starts_with(r"\\")
            && !tail.starts_with(r"\??\")
            && !tail
                .chars()
                .any(|c| matches!(c, '\0'..='\u{1f}' | '"' | '*' | ':' | '<' | '>' | '?' | '|'))
            && !tail.ends_with(['.', ' ', '\\'])
    };
    if !local(&name) {
        log::warn!(target: "mf", "MFCreateASFMediaSinkActivate requires a local output file name");
        return Err(INVALID_NAME);
    }
    let absolute = crate::path::absolute(&name);
    if !local(&absolute) || crate::path::is_unc_path(&absolute) {
        log::warn!(target: "mf", "MFCreateASFMediaSinkActivate refuses a nonlocal output path");
        return Err(INVALID_NAME);
    }
    let wide = to_wide_z(&absolute);
    // A DOS device name is still reserved when followed by an extension,
    // including names like COM1.asf. The snapshot owns its terminator.
    if unsafe { crate::ntdll::RtlIsDosDeviceName_U(wide.as_ptr()) } != 0 {
        log::warn!(target: "mf", "MFCreateASFMediaSinkActivate refuses DOS device names");
        return Err(INVALID_NAME);
    }
    Ok(wide)
}

impl Destination {
    unsafe fn open(&self) -> Result<ComPtr, HRESULT> {
        match self {
            Self::File(name) => {
                // MF_ACCESSMODE_WRITE, MF_OPENMODE_FAIL_IF_EXIST. The VFS
                // arbitrates creation, including races with another writer.
                let result = receive_com(|out| MFCreateFile(2, 1, 0, name.as_ptr(), out));
                if matches!(result, Err(FILE_EXISTS)) {
                    log::warn!(target: "mf", "MFCreateASFMediaSinkActivate refuses to replace an existing file");
                }
                result
            }
            Self::Stream(factory) => {
                let created = receive_com(|out| {
                    com_call_slot(
                        factory.as_ptr(),
                        33,
                        (&IID_IMFByteStream as *const Guid) as u64,
                        out as u64,
                        0,
                    )
                })?;
                // The implementation is external. Check the interface before
                // the sink can call any non-IUnknown methods on it.
                let stream = created.query_interface(&IID_IMFByteStream);
                if stream.is_err() {
                    self.release_stream(true);
                }
                stream
            }
        }
    }

    unsafe fn release_stream(&self, shutdown: bool) -> HRESULT {
        match self {
            Self::File(_) => S_OK,
            Self::Stream(factory) => {
                let method = if shutdown { 34 } else { 35 };
                com_call_slot(factory.as_ptr(), method, 0, 0, 0)
            }
        }
    }
}

enum State {
    Idle,
    Busy,
    Active(Arc<ComPtr>),
}

// The first 33 slots, reference count and attribute store belong to the
// shared IMFAttributes implementation. A final Release drops the cache
// without shutting down sinks that the client still owns.
#[repr(C)]
struct Activation {
    header: AttrHeader,
    state: Mutex<State>,
    info: ComPtr,
    destination: Destination,
}

impl Activation {
    unsafe fn from_this<'a>(this: usize) -> Option<&'a Self> {
        let ptr = this as *const Self;
        if ptr.is_null() || !ptr.is_aligned() {
            None
        } else {
            Some(&*ptr)
        }
    }

    unsafe fn create_sink(&self) -> Result<ComPtr, HRESULT> {
        // Reject invalid or unsupported profiles before creating a file
        // or calling a guest's byte-stream factory.
        check_hr(validate_sink_profile(self.info.as_ptr()))?;
        let stream = self.destination.open()?;
        let streaming = matches!(self.destination, Destination::Stream(_));
        let result = receive_com(|out| {
            create_configured_sink(stream.as_ptr(), self.info.as_ptr(), streaming, out)
        });
        if result.is_err() {
            if streaming {
                // An activated child must not keep a failed stream cached.
                self.destination.release_stream(true);
            } else {
                // The path might have been renamed or rebound by another
                // opener. Never delete by name after a late setup failure.
                log::warn!(target: "mf", "MFCreateASFMediaSinkActivate sink configuration failed after creating a file");
            }
        }
        result
    }

    unsafe fn instance(&self) -> Result<Arc<ComPtr>, HRESULT> {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match &*state {
                State::Active(sink) => return Ok(Arc::clone(sink)),
                State::Busy => return Err(MF_E_INVALIDREQUEST),
                State::Idle => *state = State::Busy,
            }
        }
        // Guest callbacks may re-enter this object. Mark creation busy
        // without holding any mutex across COM calls, including Release.
        let result = self.create_sink().map(Arc::new);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = match &result {
            Ok(sink) => State::Active(Arc::clone(sink)),
            Err(_) => State::Idle,
        };
        result
    }

    unsafe fn release_instance(&self, shutdown: bool) -> HRESULT {
        let sink = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match &*state {
                State::Idle => return S_OK,
                State::Busy => return MF_E_INVALIDREQUEST,
                State::Active(sink) => {
                    let owned = Arc::clone(sink);
                    *state = State::Busy;
                    owned
                }
            }
        };
        let hr = if shutdown {
            com_call_slot(sink.as_ptr(), 11, 0, 0, 0) // IMFMediaSink::Shutdown
        } else {
            S_OK
        };
        let child = self.destination.release_stream(shutdown);
        // IMFActivate::DetachObject is optional. If the child declines,
        // retain the original pair so the caller can still shut it down.
        let next = if !shutdown && child < 0 {
            State::Active(sink)
        } else {
            drop(sink);
            State::Idle
        };
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = next;
        if hr < 0 && hr != MF_E_SHUTDOWN {
            hr
        } else {
            child
        }
    }
}

unsafe extern "win64" fn query(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_attr_common(this, iid, out, Some(IID_IMFActivate))
}

unsafe extern "win64" fn activate(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(object) = Activation::from_this(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    // A failed interface request must not create the destination.
    if !matches!(
        iid,
        IID_IUnknown
            | IID_IMFMediaSink
            | IID_IMFFinalizableMediaSink
            | IID_IMFClockStateSink
            | IID_IMFMediaEventGenerator
            | IID_IMFASFContentInfo
    ) {
        return E_NOINTERFACE;
    }
    match object.instance() {
        Ok(sink) => com_call_qi(sink.as_ptr(), &iid, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn release_instance<const SHUTDOWN: bool>(this: usize) -> HRESULT {
    match Activation::from_this(this) {
        Some(object) => object.release_instance(SHUTDOWN),
        None => E_INVALIDARG,
    }
}

unsafe fn create(destination: Destination, info: Object, out: *mut Object) -> HRESULT {
    let info = match receive_com(|ptr| com_call_qi(info, &IID_IMFASFContentInfo, ptr)) {
        Ok(info) => info,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 36]> = OnceLock::new();
    let vtbl = register_vtable_once(&TABLE, || {
        let mut slots = [0; 36];
        slots[..33].copy_from_slice(&fill_attr_slots::<Activation>(query as *const () as usize));
        slots[33] = activate as *const () as usize;
        slots[34] = release_instance::<true> as *const () as usize;
        slots[35] = release_instance::<false> as *const () as usize;
        slots
    });
    let object = Box::new(Activation {
        header: AttrHeader {
            vtbl,
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        state: Mutex::new(State::Idle),
        info,
        destination,
    });
    out.write_unaligned(Box::into_raw(object).cast());
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFMediaSinkActivate(
    name: *const u16,
    info: Object,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if name.is_null() || info.is_null() {
        return E_POINTER;
    }
    match capture_name(name) {
        Ok(name) => create(Destination::File(name), info, out),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MFCreateASFStreamingMediaSinkActivate(
    stream_activation: Object,
    info: Object,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if stream_activation.is_null() || info.is_null() {
        return E_POINTER;
    }
    match receive_com(|ptr| com_call_qi(stream_activation, &IID_IMFActivate, ptr)) {
        Ok(activate) => create(Destination::Stream(activate), info, out),
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests;
