//! Local `MFCreateNetSchemePlugin` (`IMFSchemeHandler` + `IMFNetSchemeHandlerConfig`)
//! implementation for `mf.dll`.
//!
//! Contracts follow Microsoft Media Foundation SDK `mfidl.h`
//! (`MFCreateNetSchemePlugin`, `IMFSchemeHandler`, `IMFNetSchemeHandlerConfig`,
//! `MFNETSOURCE_PROTOCOL_TYPE`) and Wine 12.0-rc2 `dlls/mf/scheme_handler.c`
//! (Copyright 2022 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later).
//!
//! Only guest-local `file:` URLs / local drive paths (`MFNETSOURCE_FILE`) are
//! supported. Remote network protocols (`http:`, `https:`, `rtsp:`, `mms:`,
//! multicast, and UNC/remote `file://host/...` authorities) are not contacted
//! and honestly return `MF_E_UNSUPPORTED_SCHEME`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_slot, com_call_slot_raw, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_OPERATION_CANCELLED, MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::async_extension;
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAsyncCallback, MFASYNC_CALLBACK_QUEUE_IO, MFCreateAsyncResult,
    MFCreateFile, MFCreatePathFromURL, MFInvokeCallback, MFPutWorkItem,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::strings::wide_vec_unaligned;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

use super::{check_hr, receive_com, MFCreateSourceResolver};

// Verified against Windows 10 SDK mfidl.h and Wine 12 include/mfidl.idl.
pub(super) const IID_IMFSchemeHandler: Guid = guid("6d4c7b74-52a0-4bb7-b0db-55f29f47a668");
pub(super) const IID_IMFNetSchemeHandlerConfig: Guid =
    guid("7be19e73-c9bf-468a-ac5a-a5e8653bec87");

// MFNETSOURCE_PROTOCOL_TYPE (mfidl.h:12082)
pub(super) const MFNETSOURCE_FILE: u32 = 0x3;

// Source resolver flags and MF_OBJECT_TYPE values (mfidl.h).
const RESOLVE_SOURCE: u32 = 0x0000_0001;
const RESOLVE_STREAM: u32 = 0x0000_0002;
const IGNORE_EXTENSION: u32 = 0x0000_0010;
const KEEP_ALIVE: u32 = 0x0000_0020;
const WRITE: u32 = 0x0002_0000;

const OBJECT_SOURCE: u32 = 0;
const OBJECT_STREAM: u32 = 1;
const OBJECT_INVALID: u32 = 2;

const REQUESTED: u8 = 0;
const CANCELLED: u8 = 1;
const COMPLETED: u8 = 2;

struct PluginOwner;

#[repr(C)]
struct NetSchemePluginObj {
    vtbl_scheme: *const usize, // offset 0: IMFSchemeHandler / canonical IUnknown
    vtbl_config: *const usize, // offset 8: IMFNetSchemeHandlerConfig
    refs: AtomicU32,
    owner: Arc<PluginOwner>,
}

const OFF_CONFIG: usize = std::mem::offset_of!(NetSchemePluginObj, vtbl_config);

#[inline]
unsafe fn plugin_from_offset<'a>(this: usize, off: usize) -> Option<&'a NetSchemePluginObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 || base % std::mem::align_of::<NetSchemePluginObj>() != 0 {
        return None;
    }
    Some(&*(base as *const NetSchemePluginObj))
}

unsafe fn plugin_qi_common(
    this: usize,
    off: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = plugin_from_offset(this, off) else {
        return E_INVALIDARG;
    };
    let base = this - off;
    let ptr = if iid == IID_IUnknown || iid == IID_IMFSchemeHandler {
        base
    } else if iid == IID_IMFNetSchemeHandlerConfig {
        base + OFF_CONFIG
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe fn plugin_add_ref_common(this: usize, off: usize) -> u32 {
    plugin_from_offset(this, off).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe fn plugin_release_common(this: usize, off: usize) -> u32 {
    let Some(obj) = plugin_from_offset(this, off) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let base = this - off;
        drop(Box::from_raw(base as *mut NetSchemePluginObj));
        0
    } else {
        prev - 1
    }
}

// ============================================================================
// IMFNetSchemeHandlerConfig (slots 0..6)
// ============================================================================

unsafe extern "win64" fn config_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    plugin_qi_common(this, OFF_CONFIG, riid, ppv)
}

unsafe extern "win64" fn config_add_ref(this: usize) -> u32 {
    plugin_add_ref_common(this, OFF_CONFIG)
}

unsafe extern "win64" fn config_release(this: usize) -> u32 {
    plugin_release_common(this, OFF_CONFIG)
}

unsafe extern "win64" fn config_get_number_of_supported_protocols(
    this: usize,
    pc_protocols: *mut u32,
) -> HRESULT {
    if pc_protocols.is_null() {
        return E_POINTER;
    }
    if plugin_from_offset(this, OFF_CONFIG).is_none() {
        return E_INVALIDARG;
    }
    pc_protocols.write_unaligned(1);
    S_OK
}

unsafe extern "win64" fn config_get_supported_protocol_type(
    this: usize,
    n_protocol_index: u32,
    pn_protocol_type: *mut u32,
) -> HRESULT {
    if pn_protocol_type.is_null() {
        return E_POINTER;
    }
    if plugin_from_offset(this, OFF_CONFIG).is_none() {
        return E_INVALIDARG;
    }
    if n_protocol_index == 0 {
        pn_protocol_type.write_unaligned(MFNETSOURCE_FILE);
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn config_reset_protocol_rollover_settings(this: usize) -> HRESULT {
    if plugin_from_offset(this, OFF_CONFIG).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

fn config_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            config_qi as *const () as usize,
            config_add_ref as *const () as usize,
            config_release as *const () as usize,
            config_get_number_of_supported_protocols as *const () as usize,
            config_get_supported_protocol_type as *const () as usize,
            config_reset_protocol_rollover_settings as *const () as usize,
        ]
    })
}

// ============================================================================
// IMFSchemeHandler Async State & Worker
// ============================================================================

struct Progress {
    phase: AtomicU8,
}

struct CancelCookie {
    owner: Weak<PluginOwner>,
    progress: Arc<Progress>,
}

struct Output {
    kind: u32,
    object: ComPtr,
}

struct Completion {
    owner: Arc<PluginOwner>,
    output: Mutex<Option<Result<Output, HRESULT>>>,
}

struct Job {
    owner: Arc<PluginOwner>,
    progress: Arc<Progress>,
    path: Vec<u16>,
    original_url: Vec<u16>,
    flags: u32,
    props: Option<ComPtr>,
    callback: ComPtr,
    state: Option<ComPtr>,
}

unsafe extern "win64" fn cookie_query(
    this: *mut ComObj<CancelCookie>,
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
            com_add_ref::<CancelCookie> as *const () as usize,
            com_release::<CancelCookie> as *const () as usize,
        ]
    })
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
    E_NOTIMPL
}

unsafe fn open_local_target(job: &Job) -> Result<Output, HRESULT> {
    let access = if job.flags & WRITE != 0 { 3 } else { 1 };
    let stream = receive_com(|out| MFCreateFile(access, 0, 0, job.path.as_ptr(), out))?;
    if job.flags & RESOLVE_STREAM != 0 {
        return Ok(Output {
            kind: OBJECT_STREAM,
            object: stream,
        });
    }
    let resolver = receive_com(|out| MFCreateSourceResolver(out))?;
    let mut kind = OBJECT_INVALID;
    let mut obj = null_mut();
    let args = [
        stream.as_ptr() as u64,
        job.original_url.as_ptr() as u64,
        job.flags as u64,
        job.props.as_ref().map_or(null_mut(), ComPtr::as_ptr) as u64,
        (&raw mut kind) as u64,
        (&raw mut obj) as u64,
    ];
    let hr = com_call_slot_raw(resolver.as_ptr(), 4, &args)
        .map_or(E_UNEXPECTED, |v| v as HRESULT);
    check_hr(hr)?;
    let object = ComPtr::from_raw(obj).ok_or(E_UNEXPECTED)?;
    Ok(Output {
        kind: if kind == OBJECT_INVALID {
            OBJECT_SOURCE
        } else {
            kind
        },
        object,
    })
}

unsafe extern "win64" fn work_invoke(this: *mut ComObj<Job>, _result: *mut c_void) -> HRESULT {
    let job = ComObj::inner(this);
    let mut output = if job.progress.phase.load(Ordering::Acquire) == CANCELLED {
        Err(MF_E_OPERATION_CANCELLED)
    } else {
        open_local_target(job)
    };
    match job.progress.phase.swap(COMPLETED, Ordering::AcqRel) {
        CANCELLED => output = Err(MF_E_OPERATION_CANCELLED),
        COMPLETED => return E_UNEXPECTED,
        _ => {}
    }
    let object = output.as_ref().map_or(null_mut(), |o| o.object.as_ptr());
    let state = job.state.as_ref().map_or(null_mut(), ComPtr::as_ptr);
    let result = match receive_com(|p| MFCreateAsyncResult(object, job.callback.as_ptr(), state, p))
    {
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
        owner: job.owner.clone(),
        output: Mutex::new(Some(output)),
    };
    if extension.set(Box::new(entry)).is_err() {
        return E_UNEXPECTED;
    }
    MFInvokeCallback(result.as_ptr())
}

fn work_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            work_query as *const () as usize,
            com_add_ref::<Job> as *const () as usize,
            com_release::<Job> as *const () as usize,
            work_parameters as *const () as usize,
            work_invoke as *const () as usize,
        ]
    })
}

unsafe fn parse_local_url(url: *const u16) -> Result<(Vec<u16>, Vec<u16>), HRESULT> {
    if url.is_null() {
        return Err(E_POINTER);
    }
    let mut units = wide_vec_unaligned(url);
    let name = String::from_utf16_lossy(&units);
    if name.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut original = units.clone();
    original.push(0);

    let file_url = name
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"));
    let drive =
        name.as_bytes().get(1) == Some(&b':') && name.as_bytes()[0].is_ascii_alphabetic();

    if !drive && !file_url {
        // Remote network schemes (http:, https:, rtsp:, mms:, etc.) and unknown
        // schemes are not supported in guest-local execution.
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }

    let local = if file_url { &name[5..] } else { &name };
    if (local.starts_with("//") && !local.starts_with("///")) || local.starts_with("\\\\") {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }

    units.push(0);
    if file_url {
        let mut path_ptr = null_mut();
        check_hr(MFCreatePathFromURL(units.as_ptr(), &mut path_ptr))?;
        if path_ptr.is_null() {
            return Err(E_UNEXPECTED);
        }
        units = wide_vec_unaligned(path_ptr);
        CoTaskMemFree(path_ptr.cast());
        units.push(0);
    }
    Ok((units, original))
}

// ============================================================================
// IMFSchemeHandler (slots 0..6)
// ============================================================================

unsafe extern "win64" fn scheme_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    plugin_qi_common(this, 0, riid, ppv)
}

unsafe extern "win64" fn scheme_add_ref(this: usize) -> u32 {
    plugin_add_ref_common(this, 0)
}

unsafe extern "win64" fn scheme_release(this: usize) -> u32 {
    plugin_release_common(this, 0)
}

unsafe extern "win64" fn scheme_begin_create_object(
    this: usize,
    url: *const u16,
    flags: u32,
    props: *mut c_void,
    cancel_cookie: *mut *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    write_null_out(cancel_cookie);
    let Some(plugin) = plugin_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if url.is_null() || callback.is_null() {
        return E_POINTER;
    }
    if flags & (IGNORE_EXTENSION | KEEP_ALIVE) == (IGNORE_EXTENSION | KEEP_ALIVE)
        || flags & (RESOLVE_SOURCE | RESOLVE_STREAM) == (RESOLVE_SOURCE | RESOLVE_STREAM)
    {
        return MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS;
    }
    if flags & (RESOLVE_SOURCE | RESOLVE_STREAM) == 0 {
        return E_INVALIDARG;
    }
    let (path, original_url) = match parse_local_url(url) {
        Ok(parsed) => parsed,
        Err(hr) => return hr,
    };
    let Some(callback) = ComPtr::retain(callback) else {
        return E_POINTER;
    };
    let owner = plugin.owner.clone();
    let progress = Arc::new(Progress {
        phase: AtomicU8::new(REQUESTED),
    });
    let cancel = CancelCookie {
        owner: Arc::downgrade(&owner),
        progress: progress.clone(),
    };
    let job = Job {
        owner,
        progress,
        path,
        original_url,
        flags,
        props: ComPtr::retain(props),
        callback,
        state: ComPtr::retain(state),
    };
    let worker = ComObj::new(work_vtable(), job);
    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker.cast(), null_mut());
    ComObj::release(worker);
    if hr >= 0 && !cancel_cookie.is_null() {
        cancel_cookie.write_unaligned(ComObj::new(cookie_vtable(), cancel).cast());
    }
    hr
}

unsafe extern "win64" fn scheme_end_create_object(
    this: usize,
    result: *mut c_void,
    object_type: *mut u32,
    out_object: *mut *mut c_void,
) -> HRESULT {
    if !object_type.is_null() {
        object_type.write_unaligned(OBJECT_INVALID);
    }
    write_null_out(out_object);
    let Some(plugin) = plugin_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if result.is_null() || object_type.is_null() || out_object.is_null() {
        return E_POINTER;
    }
    let Some(done) = async_extension(result)
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<Completion>())
    else {
        return E_UNEXPECTED;
    };
    if !Arc::ptr_eq(&done.owner, &plugin.owner) {
        return E_UNEXPECTED;
    }
    let entry = done.output.lock().unwrap_or_else(|e| e.into_inner()).take();
    match entry {
        Some(Ok(output)) => {
            object_type.write_unaligned(output.kind);
            com_call_add_ref(output.object.as_ptr());
            out_object.write_unaligned(output.object.as_ptr());
            S_OK
        }
        Some(Err(hr)) => hr,
        None => E_UNEXPECTED,
    }
}

unsafe extern "win64" fn scheme_cancel_object_creation(
    this: usize,
    cookie: *mut c_void,
) -> HRESULT {
    let Some(plugin) = plugin_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if cookie.is_null() || !cookie.cast::<ComObj<CancelCookie>>().is_aligned() {
        return E_UNEXPECTED;
    }
    let Some(cookie) = ComObj::<CancelCookie>::from_iface(cookie, cookie_vtable()) else {
        return E_UNEXPECTED;
    };
    if !cookie.inner.owner.ptr_eq(&Arc::downgrade(&plugin.owner)) {
        return E_UNEXPECTED;
    }
    match cookie.inner.progress.phase.compare_exchange(
        REQUESTED,
        CANCELLED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => S_OK,
        Err(_) => MF_E_UNEXPECTED,
    }
}

fn scheme_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            scheme_qi as *const () as usize,
            scheme_add_ref as *const () as usize,
            scheme_release as *const () as usize,
            scheme_begin_create_object as *const () as usize,
            scheme_end_create_object as *const () as usize,
            scheme_cancel_object_creation as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Export (`mf.dll`)
// ============================================================================

/// `STDAPI MFCreateNetSchemePlugin(REFIID riid, LPVOID *ppvHandler);` (`mfidl.h`).
pub unsafe extern "win64" fn MFCreateNetSchemePlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_handler);
    if riid.is_null() {
        return E_POINTER;
    }
    let obj = Box::new(NetSchemePluginObj {
        vtbl_scheme: scheme_vtable(),
        vtbl_config: config_vtable(),
        refs: AtomicU32::new(1),
        owner: Arc::new(PluginOwner),
    });
    let raw = Box::into_raw(obj) as usize;
    let hr = scheme_qi(raw, riid, ppv_handler);
    scheme_release(raw);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::mf::IID_IMFMediaSource;
    use crate::misc::mfplat::IID_IMFAttributes;
    use crate::misc::mfreadwrite::IID_IMFByteStream;
    use std::ptr::null;
    use std::sync::mpsc;
    use std::time::Duration;

    type TestCallback = ComObj<mpsc::Sender<ComPtr>>;

    unsafe extern "win64" fn cb_qi(
        this: *mut TestCallback,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn cb_params(
        _this: *mut TestCallback,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn cb_invoke(this: *mut TestCallback, result: *mut c_void) -> HRESULT {
        let Some(result) = ComPtr::retain(result) else {
            return E_POINTER;
        };
        TestCallback::inner(this)
            .send(result)
            .map_or(E_UNEXPECTED, |_| S_OK)
    }

    fn test_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                cb_qi as *const () as usize,
                com_add_ref::<mpsc::Sender<ComPtr>> as *const () as usize,
                com_release::<mpsc::Sender<ComPtr>> as *const () as usize,
                cb_params as *const () as usize,
                cb_invoke as *const () as usize,
            ]
        })
    }

    fn synth_wave() -> Vec<u8> {
        let mut bytes = b"RIFF\x36\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0".to_vec();
        bytes.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
        bytes.extend_from_slice(b"data\x08\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08");
        assert_eq!(bytes.len(), 62);
        bytes
    }

    fn utf16_unaligned(s: &str) -> Vec<u8> {
        let mut buf = vec![0x5Au8];
        for unit in s.encode_utf16().chain([0]) {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        buf
    }

    #[test]
    fn factory_qi_identity_and_protocol_config() {
        unsafe {
            assert_eq!(MFCreateNetSchemePlugin(&IID_IMFSchemeHandler, null_mut()), E_POINTER);
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(MFCreateNetSchemePlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());

            out = 1usize as *mut c_void;
            assert_eq!(MFCreateNetSchemePlugin(&IID_IMFAttributes, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            // Unaligned output slot + unaligned IID bytes.
            let mut iid_raw = [0xAAu8; 18];
            iid_raw[1..17].copy_from_slice(&IID_IMFSchemeHandler.to_bytes());
            let mut ptr_raw = [0xCCu8; 10];
            let ptr_out = ptr_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateNetSchemePlugin(iid_raw.as_ptr().add(1).cast::<Guid>(), ptr_out),
                S_OK
            );
            assert_eq!((ptr_raw[0], ptr_raw[9]), (0xCC, 0xCC));
            let handler = ptr_out.read_unaligned();
            assert!(!handler.is_null());

            // Dual-interface QI round-trip and canonical IUnknown identity.
            let mut cfg: *mut c_void = null_mut();
            assert_eq!(com_call_qi(handler, &IID_IMFNetSchemeHandlerConfig, &mut cfg), S_OK);
            assert!(!cfg.is_null() && cfg != handler);

            let mut unk_from_handler: *mut c_void = null_mut();
            let mut unk_from_cfg: *mut c_void = null_mut();
            assert_eq!(com_call_qi(handler, &IID_IUnknown, &mut unk_from_handler), S_OK);
            assert_eq!(com_call_qi(cfg, &IID_IUnknown, &mut unk_from_cfg), S_OK);
            assert_eq!(unk_from_handler, unk_from_cfg);
            com_call_release(unk_from_handler);
            com_call_release(unk_from_cfg);

            // IMFNetSchemeHandlerConfig positive & negative checks (including unaligned outputs).
            assert_eq!(com_call_slot(cfg, 3, 0, 0, 0), E_POINTER);
            let mut cnt_raw = [0x77u8; 6];
            assert_eq!(com_call_slot(cfg, 3, cnt_raw.as_mut_ptr().add(1) as u64, 0, 0), S_OK);
            assert_eq!((cnt_raw[0], cnt_raw[5]), (0x77, 0x77));
            assert_eq!(u32::from_le_bytes(cnt_raw[1..5].try_into().unwrap()), 1);

            assert_eq!(com_call_slot(cfg, 4, 0, 0, 0), E_POINTER);
            let mut proto_raw = [0x33u8; 6];
            assert_eq!(
                com_call_slot(cfg, 4, 0, proto_raw.as_mut_ptr().add(1) as u64, 0),
                S_OK
            );
            assert_eq!(u32::from_le_bytes(proto_raw[1..5].try_into().unwrap()), MFNETSOURCE_FILE);
            assert_eq!(
                com_call_slot(cfg, 4, 1, proto_raw.as_mut_ptr().add(1) as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(cfg, 5, 0, 0, 0), S_OK);

            com_call_release(cfg);
            assert_eq!(com_call_release(handler), 0);
        }
    }

    #[test]
    fn scheme_handler_resolves_local_file_url_and_rejects_remote_schemes() {
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let tmp = std::env::temp_dir();
        let unique = format!(
            "mf-netscheme-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = tmp.join(&unique);
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("clip.wav"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let wave = synth_wave();
        std::fs::write(root.join("clip.wav"), &wave).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(&format!("W:\\{unique}"), &root);

        unsafe {
            let handler =
                receive_com(|out| MFCreateNetSchemePlugin(&IID_IMFSchemeHandler, out)).unwrap();
            let other =
                receive_com(|out| MFCreateNetSchemePlugin(&IID_IMFSchemeHandler, out)).unwrap();
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(test_cb_vtable(), tx).cast()).unwrap();

            // Negative checks: null URL/callback, mutually exclusive flags, remote schemes.
            let local_url = utf16_unaligned(&format!("file:///W:/{unique}/clip.wav"));
            let url_ptr = local_url.as_ptr().add(1) as u64;
            let mut cookie: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[0, RESOLVE_STREAM as u64, 0, (&raw mut cookie) as u64, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            assert!(cookie.is_null());
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[url_ptr, RESOLVE_STREAM as u64, 0, 0, 0, 0],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[url_ptr, (RESOLVE_SOURCE | RESOLVE_STREAM) as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
            );
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &[url_ptr, 0, 0, 0, cb.as_ptr() as u64, 0])
                    .unwrap() as HRESULT,
                E_INVALIDARG
            );
            for remote in [
                "http://example.invalid/clip.wav",
                "https://example.invalid/clip.wav",
                "rtsp://example.invalid/clip.wav",
                "mms://example.invalid/clip.wav",
                "file://remote.invalid/share/clip.wav",
            ] {
                let u = utf16_unaligned(remote);
                assert_eq!(
                    com_call_slot_raw(
                        handler.as_ptr(),
                        3,
                        &[u.as_ptr().add(1) as u64, RESOLVE_STREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                    )
                    .unwrap() as HRESULT,
                    MF_E_UNSUPPORTED_SCHEME
                );
            }
            assert_eq!(com_call_slot(handler.as_ptr(), 5, 0, 0, 0), E_UNEXPECTED);

            // Positive #1: resolve file:/// URL to IMFByteStream.
            let mut cookie_ptr: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                handler.as_ptr(),
                3,
                &[
                    url_ptr,
                    RESOLVE_STREAM as u64,
                    0,
                    (&raw mut cookie_ptr) as u64,
                    cb.as_ptr() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let cookie_obj = ComPtr::from_raw(cookie_ptr).unwrap();
            let async_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();

            // Cross-instance EndCreateObject / CancelObjectCreation rejected.
            let mut kind = OBJECT_INVALID;
            let mut obj: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    other.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind) as u64,
                    (&raw mut obj) as u64,
                ),
                E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(other.as_ptr(), 5, cookie_obj.as_ptr() as u64, 0, 0),
                E_UNEXPECTED
            );
            // Cancel after completion returns MF_E_UNEXPECTED.
            assert_eq!(
                com_call_slot(handler.as_ptr(), 5, cookie_obj.as_ptr() as u64, 0, 0),
                MF_E_UNEXPECTED
            );

            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind) as u64,
                    (&raw mut obj) as u64,
                ),
                S_OK
            );
            assert_eq!(kind, OBJECT_STREAM);
            let bs = ComPtr::from_raw(obj).unwrap();
            assert!(bs.query_interface(&IID_IMFByteStream).is_ok());
            let mut len = 0u64;
            assert_eq!(com_call_slot(bs.as_ptr(), 4, (&raw mut len) as u64, 0, 0), S_OK);
            assert_eq!(len, wave.len() as u64);

            // Second EndCreateObject on the same result fails with E_UNEXPECTED.
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind) as u64,
                    (&raw mut obj) as u64,
                ),
                E_UNEXPECTED
            );

            // Positive #2: resolve file:/// URL to IMFMediaSource.
            let hr = com_call_slot_raw(
                handler.as_ptr(),
                3,
                &[url_ptr, RESOLVE_SOURCE as u64, 0, 0, cb.as_ptr() as u64, 0],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let async_res2 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind2 = OBJECT_INVALID;
            let mut src_ptr: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    async_res2.as_ptr() as u64,
                    (&raw mut kind2) as u64,
                    (&raw mut src_ptr) as u64,
                ),
                S_OK
            );
            assert_eq!(kind2, OBJECT_SOURCE);
            let src = ComPtr::from_raw(src_ptr).unwrap();
            assert!(src.query_interface(&IID_IMFMediaSource).is_ok());
        }
    }
}
