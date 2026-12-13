// Wine 12.0-rc2 dlls/urlmon/bindprot.c (Copyright 2007-2009 Jacek Caban
// for CodeWeavers) and file.c (Copyright 2005 Jacek Caban). Adapted for
// synchronous read-only bindings to mounted guest files.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::binding::invoke;
use super::callback::{IID_IInternetBindInfo, IID_IServiceProvider};
use super::*;
use crate::com::qi_from_table;
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::atomic::AtomicI32;

const IID_IInternetProtocolRoot: Guid = guid("79eac9e3-baf9-11ce-8c82-00aa004ba90b");
const IID_IInternetProtocol: Guid = guid("79eac9e4-baf9-11ce-8c82-00aa004ba90b");
const IID_IInternetProtocolEx: Guid = guid("c7a98e66-1010-492c-a1c8-c809e1f75905");
const IID_IInternetProtocolSink: Guid = guid("79eac9e5-baf9-11ce-8c82-00aa004ba90b");
const IID_IInternetPriority: Guid = guid("79eac9eb-baf9-11ce-8c82-00aa004ba90b");
const INET_E_DATA_NOT_AVAILABLE: HRESULT = 0x800c_0007u32 as i32;
const BINDF_FROMURLMON: u32 = 0x0010_0000;
const BINDSTATUS_PROTOCOLCLASSID: u32 = 20;
const BINDSTATUS_SENDINGREQUEST: u32 = 11;
const BINDSTATUS_MIMETYPEAVAILABLE: u32 = 13;
const BINDSTATUS_CACHEFILENAMEAVAILABLE: u32 = 14;
const FILE_PROTOCOL_ID: &str = "{79EAC9E7-BAF9-11CE-8C82-00AA004BA90B}";

struct File(usize);

impl Drop for File {
    fn drop(&mut self) {
        crate::handles::close(self.0 as HANDLE);
    }
}

struct Callbacks {
    sink: OwnedComPtr,
    info: OwnedComPtr,
    services: Option<OwnedComPtr>,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    New,
    Active,
    Reported(HRESULT),
    Terminated,
}

#[derive(Default)]
struct State {
    phase: Phase,
    cancelled: Option<HRESULT>,
    callbacks: Option<Arc<Callbacks>>,
    file: Option<Arc<File>>,
    pins: u32,
}

#[repr(C)]
struct Interfaces {
    info: *const usize,
    sink: *const usize,
    services: *const usize,
    priority: *const usize,
    value: AtomicI32,
    state: Mutex<State>,
}

type Protocol = ComObj<Interfaces>;
const INFO: usize = std::mem::offset_of!(Protocol, inner.info);
const SINK: usize = std::mem::offset_of!(Protocol, inner.sink);
const SERVICES: usize = std::mem::offset_of!(Protocol, inner.services);
const PRIORITY: usize = std::mem::offset_of!(Protocol, inner.priority);

unsafe fn owner<const OFFSET: usize>(ptr: *mut c_void) -> *mut Protocol {
    ptr.cast::<u8>().sub(OFFSET).cast()
}

unsafe fn state<'a>(this: *mut Protocol) -> std::sync::MutexGuard<'a, State> {
    Protocol::inner(this).state.lock().unwrap()
}

unsafe extern "win64" fn query<const OFFSET: usize>(
    ptr: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let this = owner::<OFFSET>(ptr);
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_IInternetProtocolRoot, this.cast()),
            (IID_IInternetProtocol, this.cast()),
            (IID_IInternetProtocolEx, this.cast()),
            (
                IID_IInternetBindInfo,
                addr_of_mut!((*this).inner.info).cast(),
            ),
            (
                IID_IInternetProtocolSink,
                addr_of_mut!((*this).inner.sink).cast(),
            ),
            (
                IID_IServiceProvider,
                addr_of_mut!((*this).inner.services).cast(),
            ),
            (
                IID_IInternetPriority,
                addr_of_mut!((*this).inner.priority).cast(),
            ),
        ],
    )
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(ptr: *mut c_void) -> u32 {
    Protocol::add_ref(owner::<OFFSET>(ptr))
}

unsafe extern "win64" fn release<const OFFSET: usize>(ptr: *mut c_void) -> u32 {
    Protocol::release(owner::<OFFSET>(ptr))
}

unsafe extern "win64" fn set_priority(ptr: *mut c_void, value: i32) -> HRESULT {
    Protocol::inner(owner::<PRIORITY>(ptr))
        .value
        .store(value, Ordering::Relaxed);
    S_OK
}

unsafe extern "win64" fn get_priority(ptr: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(
        Protocol::inner(owner::<PRIORITY>(ptr))
            .value
            .load(Ordering::Relaxed),
    );
    S_OK
}

unsafe extern "win64" fn query_service(
    ptr: *mut c_void,
    service: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if service.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let snapshot = state(owner::<SERVICES>(ptr)).callbacks.clone();
    let Some(provider) = snapshot.as_ref().and_then(|c| c.services.as_ref()) else {
        return E_NOINTERFACE;
    };
    invoke(provider.0, 3, &[service as u64, iid as u64, out as u64])
}

unsafe extern "win64" fn get_info(ptr: *mut c_void, flags: *mut u32, info: *mut u8) -> HRESULT {
    if flags.is_null() || info.is_null() {
        return E_INVALIDARG;
    }
    let Some(callbacks) = state(owner::<INFO>(ptr)).callbacks.clone() else {
        return E_FAIL;
    };
    let hr = invoke(callbacks.info.0, 3, &[flags as u64, info as u64]);
    if hr >= 0 {
        flags.write_unaligned(flags.read_unaligned() | BINDF_FROMURLMON);
    }
    hr
}

unsafe extern "win64" fn get_string(
    ptr: *mut c_void,
    kind: u32,
    text: *mut LPWSTR,
    count: u32,
    fetched: *mut u32,
) -> HRESULT {
    let Some(callbacks) = state(owner::<INFO>(ptr)).callbacks.clone() else {
        return E_FAIL;
    };
    invoke(
        callbacks.info.0,
        4,
        &[kind as u64, text as u64, count as u64, fetched as u64],
    )
}

// Take one strong snapshot before dispatch. A sink may read the file, abort
// or release the binding during a notification, without a lock inversion.
unsafe fn active(this: *mut Protocol) -> Result<Arc<Callbacks>, HRESULT> {
    let binding = state(this);
    if let Some(reason) = binding.cancelled {
        return Err(reason);
    }
    if binding.phase != Phase::Active {
        return Err(E_FAIL);
    }
    binding.callbacks.clone().ok_or(E_FAIL)
}

unsafe extern "win64" fn report_progress(ptr: *mut c_void, status: u32, text: LPCWSTR) -> HRESULT {
    match active(owner::<SINK>(ptr)) {
        Ok(callbacks) => invoke(callbacks.sink.0, 4, &[status as u64, text as u64]),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn report_data(
    ptr: *mut c_void,
    flags: u32,
    current: u32,
    total: u32,
) -> HRESULT {
    match active(owner::<SINK>(ptr)) {
        Ok(callbacks) => invoke(
            callbacks.sink.0,
            5,
            &[flags as u64, current as u64, total as u64],
        ),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn report_result(
    ptr: *mut c_void,
    hr: HRESULT,
    error: u32,
    message: LPCWSTR,
) -> HRESULT {
    let this = owner::<SINK>(ptr);
    let (callbacks, result, discarded) = {
        let mut binding = state(this);
        if binding.phase != Phase::Active || (hr >= 0 && binding.file.is_none()) {
            return E_FAIL;
        }
        let Some(callbacks) = binding.callbacks.clone() else {
            return E_FAIL;
        };
        let result = binding.cancelled.unwrap_or(hr);
        // The result must be visible to Terminate before it can reenter us.
        binding.phase = Phase::Reported(result);
        let discarded = if result < 0 {
            binding.file.take()
        } else {
            None
        };
        (callbacks, result, discarded)
    };
    drop(discarded);
    invoke(
        callbacks.sink.0,
        6,
        &[result as u32 as u64, error as u64, message as u64],
    )
}

unsafe extern "win64" fn abort(this: *mut Protocol, hr: HRESULT, options: u32) -> HRESULT {
    if options != 0 {
        return E_INVALIDARG;
    }
    let mut binding = state(this);
    if binding.phase == Phase::Active {
        binding
            .cancelled
            .get_or_insert(if hr < 0 { hr } else { E_ABORT });
    }
    S_OK
}

unsafe extern "win64" fn terminate(this: *mut Protocol, options: u32) -> HRESULT {
    if options != 0 {
        return E_INVALIDARG;
    }
    let _guard = OwnedComPtr::retain(this.cast());
    let (callbacks, file) = {
        let mut binding = state(this);
        match binding.phase {
            Phase::New | Phase::Active => return E_FAIL,
            Phase::Terminated => return S_OK,
            Phase::Reported(_) => binding.phase = Phase::Terminated,
        }
        let file = if binding.pins == 0 {
            binding.file.take()
        } else {
            None
        };
        (binding.callbacks.take(), file)
    };
    drop((callbacks, file));
    S_OK
}

unsafe extern "win64" fn read(
    this: *mut Protocol,
    buffer: *mut c_void,
    size: u32,
    out: *mut u32,
) -> HRESULT {
    if !out.is_null() {
        out.write_unaligned(0);
    }
    if size == 0 {
        return S_OK;
    }
    if buffer.is_null() {
        return E_POINTER;
    }
    let file = {
        let binding = state(this);
        if let Some(hr) = binding.cancelled {
            return hr;
        }
        binding.file.clone()
    };
    let Some(file) = file else {
        return INET_E_DATA_NOT_AVAILABLE;
    };
    let mut count = 0;
    if ReadFile(file.0 as HANDLE, buffer, size, &mut count, null_mut()) == FALSE {
        return INET_E_DOWNLOAD_FAILURE;
    }
    if !out.is_null() {
        out.write_unaligned(count);
    }
    if count == size {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn lock(this: *mut Protocol, options: u32) -> HRESULT {
    if options != 0 {
        return E_INVALIDARG;
    }
    let mut binding = state(this);
    if binding.file.is_none() || binding.phase == Phase::Terminated || binding.cancelled.is_some() {
        return INET_E_DATA_NOT_AVAILABLE;
    }
    let Some(next) = binding.pins.checked_add(1) else {
        return E_FAIL;
    };
    binding.pins = next;
    S_OK
}

unsafe extern "win64" fn unlock(this: *mut Protocol) -> HRESULT {
    let release = {
        let mut binding = state(this);
        if binding.pins == 0 {
            return E_FAIL;
        }
        binding.pins -= 1;
        if binding.pins == 0 && binding.phase == Phase::Terminated {
            binding.file.take()
        } else {
            None
        }
    };
    drop(release);
    S_OK
}

unsafe extern "win64" fn continue_or_switch(_ptr: *mut c_void, _data: *mut c_void) -> HRESULT {
    log::warn!("URLMON synchronous file protocols do not support asynchronous continuation");
    E_NOTIMPL
}

unsafe extern "win64" fn suspend_or_resume(_this: *mut Protocol) -> HRESULT {
    log::warn!("URLMON synchronous file protocols do not support suspension");
    E_NOTIMPL
}

unsafe extern "win64" fn seek(
    _this: *mut Protocol,
    _offset: i64,
    _origin: u32,
    _position: *mut u64,
) -> HRESULT {
    log::warn!("URLMON file protocol reads are sequential");
    E_NOTIMPL
}

unsafe fn open(this: *mut Protocol, path: &str) -> Result<(), (HRESULT, u32)> {
    let sink = addr_of_mut!((*this).inner.sink).cast();
    let info_ptr = addr_of_mut!((*this).inner.info).cast();
    let progress = |status: u32, message: &str| {
        let hr = report_progress(sink, status, strings::to_wide_z(message).as_ptr());
        active(this).map_err(|hr| (hr, 0))?;
        if hr == E_ABORT {
            Err((hr, 0))
        } else {
            Ok(())
        }
    };
    progress(BINDSTATUS_PROTOCOLCLASSID, FILE_PROTOCOL_ID)?;

    // A Win64 BINDINFO occupies 128 bytes. Release only our own stack
    // allocation, even if a callback increased cbSize or failed.
    let mut info = [0u64; 16];
    info[0] = std::mem::size_of_val(&info) as u64;
    let mut flags = 0;
    let hr = get_info(info_ptr, &mut flags, info.as_mut_ptr().cast());
    let verb = info[5] >> 32;
    info[0] = std::mem::size_of_val(&info) as u64;
    ReleaseBindInfo(info.as_mut_ptr().cast());
    if hr < 0 {
        return Err((hr, 0));
    }
    active(this).map_err(|hr| (hr, 0))?;
    // No execution, installation, submission or security-policy bypass.
    const BINDF_IGNORESECURITYPROBLEM: u32 = 0x100;
    const BINDF_GETCLASSOBJECT: u32 = 0x4000;
    const BINDF_FORMS_SUBMIT: u32 = 0x40000;
    const BINDF_ENFORCERESTRICTED: u32 = 0x800000;
    let unsupported = BINDF_IGNORESECURITYPROBLEM
        | BINDF_GETCLASSOBJECT
        | BINDF_FORMS_SUBMIT
        | BINDF_ENFORCERESTRICTED;
    if verb != 0 || flags & unsupported != 0 {
        log::warn!("URLMON offline file protocol requires ordinary read-only bind information");
        return Err((E_NOTIMPL, 0));
    }
    progress(BINDSTATUS_SENDINGREQUEST, "")?;

    // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL.
    let handle = CreateFileW(
        strings::to_wide_z(path).as_ptr(),
        0x8000_0000,
        1,
        null_mut(),
        3,
        0x80,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return Err((INET_E_RESOURCE_NOT_FOUND, crate::teb::last_error()));
    }
    let file = Arc::new(File(handle as usize));
    let mut bytes = 0;
    if GetFileSizeEx(handle, &mut bytes) == FALSE {
        return Err((INET_E_RESOURCE_NOT_FOUND, crate::teb::last_error()));
    }
    // Wine's file protocol reports the LowPart of GetFileSizeEx.
    let size = bytes as u32;
    {
        let mut binding = state(this);
        if binding.phase != Phase::Active {
            return Err((E_FAIL, 0));
        }
        if let Some(reason) = binding.cancelled {
            return Err((reason, 0));
        }
        binding.file = Some(file);
    }
    progress(BINDSTATUS_CACHEFILENAMEAVAILABLE, path)?;
    if let Some(mime) = sniff_mime_from_url(path) {
        progress(BINDSTATUS_MIMETYPEAVAILABLE, &mime)?;
    }
    // BSCF_FIRSTDATANOTIFICATION | BSCF_LASTDATANOTIFICATION
    let hr = report_data(sink, 1 | 4, size, size);
    active(this).map_err(|hr| (hr, 0))?;
    if hr == E_ABORT {
        Err((hr, 0))
    } else {
        Ok(())
    }
}

unsafe fn bind(
    this: *mut Protocol,
    uri: &ParsedUri,
    sink: *mut c_void,
    info: *mut c_void,
    flags: u32,
    reserved: usize,
) -> HRESULT {
    if sink.is_null()
        || info.is_null()
        || reserved != 0
        || sink == addr_of_mut!((*this).inner.sink).cast()
        || info == addr_of_mut!((*this).inner.info).cast()
    {
        return E_INVALIDARG;
    }
    // PI_DATAPROGRESS | PI_SYNCHRONOUS | PI_APARTMENTTHREADED
    if flags & !(0x40 | 0x80 | 0x100) != 0 {
        log::warn!("URLMON offline file protocol does not support PI flags {flags:#x}");
        return E_NOTIMPL;
    }
    let path = match file_path(uri) {
        Ok(path) => path,
        Err(hr) => return hr,
    };
    let _guard = OwnedComPtr::retain(this.cast());
    {
        let mut binding = state(this);
        if binding.phase != Phase::New {
            return E_FAIL;
        }
        binding.phase = Phase::Active;
    }
    let callbacks = Arc::new(Callbacks {
        sink: OwnedComPtr::retain(sink),
        info: OwnedComPtr::retain(info),
        services: OwnedComPtr::query(sink, &IID_IServiceProvider).ok(),
    });
    if let Some(provider) = &callbacks.services {
        let mut protocol: *mut c_void = null_mut();
        let iid = &IID_IInternetProtocol as *const Guid as u64;
        let hr = invoke(provider.0, 3, &[iid, iid, addr_of_mut!(protocol) as u64]);
        if hr >= 0 && !protocol.is_null() {
            // Never bypass a guest-supplied replacement with a disk open.
            drop(OwnedComPtr(protocol));
            log::warn!("URLMON offline file protocol cannot dispatch a replacement service");
            let mut binding = state(this);
            binding.phase = Phase::New;
            binding.cancelled = None;
            return E_NOTIMPL;
        }
    }
    state(this).callbacks = Some(callbacks);
    let (result, error) = open(this, &path).err().unwrap_or((S_OK, 0));
    let sink = addr_of_mut!((*this).inner.sink).cast();
    report_result(sink, result, error, null());
    let binding = state(this);
    match binding.phase {
        Phase::Reported(hr) => hr,
        _ => binding.cancelled.unwrap_or(result),
    }
}

unsafe extern "win64" fn start(
    this: *mut Protocol,
    url: LPCWSTR,
    sink: *mut c_void,
    info: *mut c_void,
    flags: u32,
    reserved: usize,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    match ParsedUri::parse(&strings::from_wide(url), URI_CREATE_FILE_USE_DOS_PATH) {
        Ok(uri) => bind(this, &uri, sink, info, flags, reserved),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn start_ex(
    this: *mut Protocol,
    uri: *mut c_void,
    sink: *mut c_void,
    info: *mut c_void,
    flags: u32,
    reserved: *mut HANDLE,
) -> HRESULT {
    let Some(parsed) = uri_ops::native(uri) else {
        return E_INVALIDARG;
    };
    // Keep the native IUri alive even if a callback releases the caller's reference.
    let _uri = OwnedComPtr::retain(uri);
    bind(this, parsed, sink, info, flags, reserved as usize)
}

fn file_path(uri: &ParsedUri) -> Result<String, HRESULT> {
    if uri.scheme != URL_SCHEME_FILE {
        log::warn!("URLMON offline protocol binding supports only local file URLs");
        return Err(INET_E_UNKNOWN_PROTOCOL);
    }
    if protocol::registered_factory("file").is_some() {
        log::warn!("URLMON offline binding cannot override a registered file handler");
        return Err(E_NOTIMPL);
    }
    local_file_path(uri)
}

pub(super) unsafe fn create(
    context: *mut c_void,
    url: LPCWSTR,
    outer: *mut c_void,
    unknown: *mut *mut c_void,
    out: *mut *mut c_void,
    options: u32,
) -> HRESULT {
    write_null_out(unknown);
    write_null_out(out);
    if url.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if !context.is_null() || !unknown.is_null() || options != 0 {
        log::warn!(
            "URLMON offline CreateBinding requires a direct protocol request with default options"
        );
        return E_NOTIMPL;
    }
    if let Err(hr) = ParsedUri::parse(&strings::from_wide(url), URI_CREATE_FILE_USE_DOS_PATH)
        .and_then(|uri| file_path(&uri))
    {
        return hr;
    }

    static PROTOCOL_VT: OnceLock<[usize; 14]> = OnceLock::new();
    static INFO_VT: OnceLock<[usize; 5]> = OnceLock::new();
    static SINK_VT: OnceLock<[usize; 7]> = OnceLock::new();
    static SERVICES_VT: OnceLock<[usize; 4]> = OnceLock::new();
    static PRIORITY_VT: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&PROTOCOL_VT, || {
        [
            query::<0> as *const () as usize,
            add_ref::<0> as *const () as usize,
            release::<0> as *const () as usize,
            start as *const () as usize,
            continue_or_switch as *const () as usize,
            abort as *const () as usize,
            terminate as *const () as usize,
            suspend_or_resume as *const () as usize,
            suspend_or_resume as *const () as usize,
            read as *const () as usize,
            seek as *const () as usize,
            lock as *const () as usize,
            unlock as *const () as usize,
            start_ex as *const () as usize,
        ]
    });
    let interfaces = Interfaces {
        info: register_vtable_once(&INFO_VT, || {
            [
                query::<INFO> as *const () as usize,
                add_ref::<INFO> as *const () as usize,
                release::<INFO> as *const () as usize,
                get_info as *const () as usize,
                get_string as *const () as usize,
            ]
        }),
        sink: register_vtable_once(&SINK_VT, || {
            [
                query::<SINK> as *const () as usize,
                add_ref::<SINK> as *const () as usize,
                release::<SINK> as *const () as usize,
                continue_or_switch as *const () as usize,
                report_progress as *const () as usize,
                report_data as *const () as usize,
                report_result as *const () as usize,
            ]
        }),
        services: register_vtable_once(&SERVICES_VT, || {
            [
                query::<SERVICES> as *const () as usize,
                add_ref::<SERVICES> as *const () as usize,
                release::<SERVICES> as *const () as usize,
                query_service as *const () as usize,
            ]
        }),
        priority: register_vtable_once(&PRIORITY_VT, || {
            [
                query::<PRIORITY> as *const () as usize,
                add_ref::<PRIORITY> as *const () as usize,
                release::<PRIORITY> as *const () as usize,
                set_priority as *const () as usize,
                get_priority as *const () as usize,
            ]
        }),
        value: AtomicI32::new(0),
        state: Mutex::new(State::default()),
    };
    out.write_unaligned(Protocol::new(vt, interfaces).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::stream::tests::{Files, SAMPLE, URL};
    use super::*;

    struct Events {
        protocol: *mut c_void,
        abort: bool,
        progress: Mutex<Vec<(u32, String)>>,
        data: Mutex<Vec<u8>>,
        result: Mutex<Vec<(HRESULT, u32)>>,
    }
    type Sink = ComObj<Events>;

    unsafe extern "win64" fn sink_qi(
        this: *mut Sink,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IInternetProtocolSink])
    }

    unsafe extern "win64" fn progress(this: *mut Sink, status: u32, text: LPCWSTR) -> HRESULT {
        let events = Sink::inner(this);
        events
            .progress
            .lock()
            .unwrap()
            .push((status, strings::from_wide(text)));
        if events.abort && status == BINDSTATUS_SENDINGREQUEST {
            return invoke(events.protocol, 5, &[E_ABORT as u32 as u64, 0]);
        }
        S_OK
    }

    unsafe extern "win64" fn data(this: *mut Sink, flags: u32, bytes: u32, total: u32) -> HRESULT {
        let events = Sink::inner(this);
        if flags != 5 || total != bytes || bytes as usize != SAMPLE.len() {
            return E_ABORT;
        }
        // Reentrant read while the owning protocol is still starting.
        let mut result = [0u8; 5];
        let mut count = 0u32;
        let hr = invoke(
            events.protocol,
            9,
            &[result.as_mut_ptr() as u64, 5, addr_of_mut!(count) as u64],
        );
        if hr != S_OK || count != 5 {
            return E_ABORT;
        }
        events.data.lock().unwrap().extend(result);
        S_OK
    }

    unsafe extern "win64" fn result(
        this: *mut Sink,
        hr: HRESULT,
        error: u32,
        _message: LPCWSTR,
    ) -> HRESULT {
        let events = Sink::inner(this);
        events.result.lock().unwrap().push((hr, error));
        S_OK
    }

    unsafe extern "win64" fn info(
        this: *mut ComObj<u32>,
        flags: *mut u32,
        data: *mut u8,
    ) -> HRESULT {
        if data.cast::<u32>().read_unaligned() != 128 {
            return E_INVALIDARG;
        }
        flags.write_unaligned(8);
        data.add(44)
            .cast::<u32>()
            .write_unaligned(*ComObj::inner(this));
        S_OK
    }

    unsafe fn session() -> OwnedComPtr {
        let mut raw = null_mut();
        assert_eq!(CoInternetGetSession(0, &mut raw, 0), S_OK);
        OwnedComPtr(raw)
    }

    unsafe fn binding(
        url: LPCWSTR,
        abort: bool,
        verb: u32,
    ) -> (OwnedComPtr, OwnedComPtr, OwnedComPtr) {
        static SINK: OnceLock<[usize; 7]> = OnceLock::new();
        static INFO: OnceLock<[usize; 5]> = OnceLock::new();
        let session = session();
        let mut packed = [0x89u8; 10];
        let out = packed.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            invoke(session.0, 7, &[0, url as u64, 0, 0, out as u64, 0]),
            S_OK
        );
        assert_eq!((packed[0], packed[9]), (0x89, 0x89));
        let protocol = OwnedComPtr(out.read_unaligned());
        let sink = Sink::new(
            register_vtable_once(&SINK, || {
                [
                    sink_qi as *const () as usize,
                    com_add_ref::<Events> as *const () as usize,
                    com_release::<Events> as *const () as usize,
                    0,
                    progress as *const () as usize,
                    data as *const () as usize,
                    result as *const () as usize,
                ]
            }),
            Events {
                protocol: protocol.0,
                abort,
                progress: Mutex::default(),
                data: Mutex::default(),
                result: Mutex::default(),
            },
        );
        let info = ComObj::new(
            register_vtable_once(&INFO, || {
                [
                    0,
                    com_add_ref::<u32> as *const () as usize,
                    com_release::<u32> as *const () as usize,
                    info as *const () as usize,
                    0,
                ]
            }),
            verb,
        );
        (protocol, OwnedComPtr(sink.cast()), OwnedComPtr(info.cast()))
    }

    #[test]
    fn synchronous_file_protocol_reports_data_and_honors_request_pins() {
        let _files = Files::new();
        let url = strings::to_wide_z(URL);
        unsafe {
            for extended in [false, true] {
                let (protocol, sink, info) = binding(url.as_ptr(), false, 0);
                let events = Sink::inner(sink.0.cast());
                for iid in [
                    IID_IInternetProtocolRoot,
                    IID_IInternetProtocol,
                    IID_IInternetProtocolEx,
                    IID_IInternetProtocolSink,
                    IID_IInternetBindInfo,
                    IID_IServiceProvider,
                    IID_IInternetPriority,
                ] {
                    let iface = OwnedComPtr::query(protocol.0, &iid).unwrap();
                    assert_eq!(
                        OwnedComPtr::query(iface.0, &IID_IUnknown).unwrap().0,
                        protocol.0
                    );
                }
                let priority = OwnedComPtr::query(protocol.0, &IID_IInternetPriority).unwrap();
                let mut raw = [0x81u8; 6];
                let number = raw.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(invoke(priority.0, 4, &[number as u64]), S_OK);
                assert_eq!(number.read_unaligned(), 0);
                assert_eq!(invoke(priority.0, 3, &[(-29i32) as u32 as u64]), S_OK);
                assert_eq!(invoke(priority.0, 4, &[number as u64]), S_OK);
                assert_eq!(number.read_unaligned() as i32, -29);
                assert_eq!(invoke(protocol.0, 6, &[0]), E_FAIL);
                let mut data = [0x83u8; 42];
                let args = [data.as_mut_ptr() as u64, data.len() as u64, number as u64];
                assert_eq!(invoke(protocol.0, 9, &args), INET_E_DATA_NOT_AVAILABLE);
                assert_eq!(number.read_unaligned(), 0);
                let mut start = [url.as_ptr() as u64, sink.0 as u64, info.0 as u64, 0x80, 0];
                if extended {
                    let mut uri = null_mut();
                    assert_eq!(CreateUri(url.as_ptr(), 0, 0, &mut uri), S_OK);
                    let uri = OwnedComPtr(uri);
                    start[0] = uri.0 as u64;
                    assert_eq!(invoke(protocol.0, 13, &start), S_OK);
                } else {
                    assert_eq!(invoke(protocol.0, 3, &start), S_OK);
                }
                let statuses = events.progress.lock().unwrap();
                assert_eq!(
                    statuses.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
                    [20, 11, 14, 13]
                );
                assert_eq!(statuses[0].1, FILE_PROTOCOL_ID);
                assert_eq!(statuses[2].1, r"Y:\UrlMonStream\report notes.txt");
                assert_eq!(statuses[3].1, "text/plain");
                drop(statuses);
                assert_eq!(*events.data.lock().unwrap(), &SAMPLE[..5]);
                assert_eq!(*events.result.lock().unwrap(), [(S_OK, 0)]);
                let proxy = OwnedComPtr::query(protocol.0, &IID_IInternetBindInfo).unwrap();
                let mut bindinfo = [0u64; 16];
                bindinfo[0] = 128;
                assert_eq!(
                    invoke(proxy.0, 3, &[number as u64, bindinfo.as_mut_ptr() as u64]),
                    S_OK
                );
                assert_eq!(number.read_unaligned(), 8 | BINDF_FROMURLMON);
                assert_eq!(invoke(protocol.0, 11, &[0]), S_OK);
                assert_eq!(invoke(protocol.0, 6, &[0]), S_OK);
                assert_eq!((*sink.0.cast::<Sink>()).refs.load(Ordering::Acquire), 1);
                assert_eq!(invoke(protocol.0, 9, &args), S_FALSE);
                assert_eq!(number.read_unaligned() as usize, SAMPLE.len() - 5);
                assert_eq!(&data[..SAMPLE.len() - 5], &SAMPLE[5..]);
                assert_eq!(invoke(protocol.0, 9, &args), S_FALSE);
                assert_eq!(number.read_unaligned(), 0);
                assert_eq!(invoke(protocol.0, 12, &[]), S_OK);
                assert_eq!(invoke(protocol.0, 9, &args), INET_E_DATA_NOT_AVAILABLE);
                assert_eq!((raw[0], raw[5]), (0x81, 0x81));
            }
        }
    }

    #[test]
    fn file_protocol_rejects_remote_urls_and_cancels_before_read() {
        let _files = Files::new();
        let url = strings::to_wide_z(URL);
        let remote = strings::to_wide_z("https://offline.invalid/absent");
        unsafe {
            let session = session();
            for (text, hr) in [
                ("file://server/share", INET_E_INVALID_URL),
                ("https://offline.invalid/", INET_E_UNKNOWN_PROTOCOL),
            ] {
                let name = strings::to_wide_z(text);
                let mut out = session.0;
                assert_eq!(
                    invoke(
                        session.0,
                        7,
                        &[0, name.as_ptr() as u64, 0, 0, addr_of_mut!(out) as u64, 0]
                    ),
                    hr
                );
                assert!(out.is_null());
            }
            for (abort, verb, expected) in [
                (true, 0, E_ABORT),
                (false, 1, E_NOTIMPL),
                (false, 0, INET_E_RESOURCE_NOT_FOUND),
            ] {
                let (protocol, sink, info) = binding(url.as_ptr(), abort, verb);
                let events = Sink::inner(sink.0.cast());
                let mut start = [url.as_ptr() as u64, sink.0 as u64, info.0 as u64, 4, 0];
                assert_eq!(invoke(protocol.0, 3, &start), E_NOTIMPL);
                start[3] = 0;
                start[0] = remote.as_ptr() as u64;
                assert_eq!(invoke(protocol.0, 3, &start), INET_E_UNKNOWN_PROTOCOL);
                assert_eq!(
                    invoke(
                        protocol.0,
                        3,
                        &[url.as_ptr() as u64, 0, info.0 as u64, 0, 0]
                    ),
                    E_INVALIDARG
                );
                assert!(events.progress.lock().unwrap().is_empty());
                let missing = strings::to_wide_z(&format!("{URL}.absent"));
                start[0] = if expected == INET_E_RESOURCE_NOT_FOUND {
                    missing.as_ptr()
                } else {
                    url.as_ptr()
                } as u64;
                assert_eq!(invoke(protocol.0, 3, &start), expected);
                assert!(events.data.lock().unwrap().is_empty());
                let results = events.result.lock().unwrap();
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].0, expected);
                assert_eq!(results[0].1 != 0, expected == INET_E_RESOURCE_NOT_FOUND);
                drop(results);
                assert_eq!(invoke(protocol.0, 6, &[0]), S_OK);
                assert_eq!((*sink.0.cast::<Sink>()).refs.load(Ordering::Acquire), 1);
            }
        }
    }
}
