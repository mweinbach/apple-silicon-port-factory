//! Clear, in-process subset of mf!MFCreatePMPHost. AMD64 mfcore 22621.382:
//! CPMPHost::CreateInstance 748c8, Initialize 724e4, OpenEventQueue 75adc,
//! QueryInterface 52b40, GetService 1fe6d0, vtables 31c458 and 31c568.
//! The caller supplies the server lock and an already initialized named
//! queue. This host cannot establish a remote session or handle protected media.

mod queue;

use crate::com::private::PrivateComTable;
use crate::com::{com_call_release, guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::OutputSpan;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::{InputWatch, MethodWatch};
use crate::misc::mfplat::{IID_IMFActivate, IID_IMFGetService, MF_E_SHUTDOWN};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

type Object = *mut c_void;
type Out = *mut Object;
const HOST: Guid = guid("f70ca1a9-fdc7-4782-b994-adffb1c98606");
const INTERNAL: Guid = guid("f2b256ec-b3c7-4c9a-b20c-af31bdc375fd");
const SERVICE: Guid = guid("2f00c90c-d2cf-4278-8b6a-d077fac3a25f");
const SOURCE_RESOLVER: Guid = guid("90eab60f-e43a-4188-bcc4-e47fdf04868c");
const AUDIO_ACTIVATE: Guid = guid("d23e6476-b104-4707-81cb-e1ca19a07016");

struct ServerLock {
    ptr: usize,
    methods: MethodWatch<4>,
}

impl ServerLock {
    unsafe fn call(&self, slot: usize) -> Result<u32, HRESULT> {
        let target = self.methods.target(slot)?;
        Ok(crate::call_guest8(target, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
    }
}

impl Drop for ServerLock {
    fn drop(&mut self) {
        unsafe {
            let _ = self.call(2);
        }
    }
}

// Shutdown closes the shared memory and detaches the server lock. A call
// already in progress pins that lock; sync objects live until final Release.
struct Host {
    lock: Mutex<Option<Arc<ServerLock>>>,
    queue: queue::Queue,
}
static HOSTS: LazyLock<PrivateComTable<Host, 2>> = LazyLock::new(|| PrivateComTable::new(64));

fn writable(addr: usize, len: usize) -> bool {
    addr != 0 && !HOSTS.overlaps_any(addr, len) && inaccessible(addr, len, true).is_none()
}

unsafe fn output(out: Out) -> Result<OutputSpan, HRESULT> {
    OutputSpan::capture(out as usize, size_of::<Object>(), writable).ok_or(E_POINTER)
}

unsafe fn identifier(ptr: *const Guid) -> Result<Guid, HRESULT> {
    let _input = InputWatch::capture(ptr as usize, size_of::<Guid>())?;
    Ok(ptr.read_unaligned())
}

// The service interface starts at offset 0; the canonical IUnknown and
// both host interfaces are the second slot, just as in CPMPHost::QI.
fn base(host: Object) -> Object {
    host.wrapping_byte_sub(size_of::<usize>())
}

unsafe extern "win64" fn service_qi(this: Object, iid: *const Guid, out: Out) -> HRESULT {
    let Ok(span) = output(out) else {
        return E_POINTER;
    };
    let Ok(id) = identifier(iid) else {
        return E_POINTER;
    };
    let Some(state) = HOSTS.pin(this) else {
        return E_INVALIDARG;
    };
    let ptr = if id == IID_IUnknown || id == HOST || id == INTERNAL {
        this.wrapping_byte_add(size_of::<usize>())
    } else if id == IID_IMFGetService {
        this
    } else {
        return if span.publish(None, || out.write_unaligned(null_mut())) {
            E_NOINTERFACE
        } else {
            E_POINTER
        };
    };
    if HOSTS.add_ref_pinned(this, &state) == 0 {
        return E_OUTOFMEMORY;
    }
    if !span.publish(None, || out.write_unaligned(ptr)) {
        HOSTS.release_pinned(this, &state);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn service_add(this: Object) -> u32 {
    HOSTS.add_ref(this)
}

unsafe extern "win64" fn service_release(this: Object) -> u32 {
    HOSTS.release(this).0
}

unsafe extern "win64" fn get_service(
    this: Object,
    service: *const Guid,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    let Ok(span) = output(out) else {
        return E_POINTER;
    };
    match identifier(service) {
        Ok(id) if id == SERVICE => service_qi(this, iid, out),
        Ok(_) if span.publish(None, || out.write_unaligned(null_mut())) => E_NOINTERFACE,
        Ok(_) => E_POINTER,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn host_qi(this: Object, iid: *const Guid, out: Out) -> HRESULT {
    service_qi(base(this), iid, out)
}

unsafe extern "win64" fn host_add(this: Object) -> u32 {
    service_add(base(this))
}

unsafe extern "win64" fn host_release(this: Object) -> u32 {
    service_release(base(this))
}

unsafe fn server_lock(this: Object) -> Result<Arc<ServerLock>, HRESULT> {
    let host = HOSTS.pin(base(this)).ok_or(E_INVALIDARG)?;
    let guard = host.lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.clone().ok_or(MF_E_SHUTDOWN)
}

// LockProcess (bff30) and UnlockProcess (1ff890) delegate to the caller's
// slots 3 and 4. The return register of the delegated call is ignored.
unsafe fn delegate(this: Object, slot: usize) -> HRESULT {
    match server_lock(this).and_then(|r| r.call(slot)) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn lock(this: Object) -> HRESULT {
    delegate(this, 3)
}

unsafe extern "win64" fn unlock(this: Object) -> HRESULT {
    delegate(this, 4)
}

// 718d0 -> 167dda -> CPMPComponentCreator::CreateObject: the clear
// activation cases at d3408 and d3962 use the ordinary MF factories.
unsafe extern "win64" fn create_object(
    this: Object,
    class: *const Guid,
    stream: Object,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    let Ok(span) = output(out) else {
        return E_POINTER;
    };
    let (Ok(class), Ok(iid)) = (identifier(class), identifier(iid)) else {
        return E_POINTER;
    };
    let _lease = match server_lock(this) {
        Ok(lease) => lease,
        Err(hr) => return hr,
    };
    let mut result = null_mut();
    let hr = if class == SOURCE_RESOLVER {
        if !stream.is_null() || (iid != IID_IUnknown && iid != super::source_resolver::IID_RESOLVER)
        {
            return E_NOINTERFACE;
        }
        super::MFCreateSourceResolver(&mut result)
    } else if class == AUDIO_ACTIVATE {
        if !stream.is_null() {
            return E_NOTIMPL;
        }
        if iid != IID_IUnknown
            && iid != IID_IMFActivate
            && iid != crate::misc::mfplat::IID_IMFAttributes
        {
            return E_NOINTERFACE;
        }
        super::MFCreateAudioRendererActivate(&mut result)
    } else {
        return E_NOTIMPL;
    };
    if hr < 0 {
        return hr;
    }
    if !span.publish(None, || out.write_unaligned(result)) {
        com_call_release(result);
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn shutdown(this: Object) -> HRESULT {
    let Some(host) = HOSTS.pin(base(this)) else {
        return E_INVALIDARG;
    };
    let old = host.lock.lock().unwrap_or_else(|e| e.into_inner()).take();
    host.queue.close_memory();
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_session(this: Object, out: Out) -> HRESULT {
    // 1fea5d / 1feabf: no session has been created, leave output untouched.
    if out.is_null() || HOSTS.pin(base(this)).is_none() {
        E_INVALIDARG
    } else {
        E_POINTER
    }
}

// No IPC, serialized descriptors, or protected components. These Win64
// methods all return HRESULT and have no floating-point or by-value structs.
unsafe extern "win64" fn unsupported(_this: Object) -> HRESULT {
    E_NOTIMPL
}

fn vtables() -> [*const usize; 2] {
    static GET_SERVICE: OnceLock<[usize; 4]> = OnceLock::new();
    static PMP_HOST: OnceLock<[usize; 17]> = OnceLock::new();
    let service = register_vtable_once(&GET_SERVICE, || {
        [
            service_qi as *const () as usize,
            service_add as *const () as usize,
            service_release as *const () as usize,
            get_service as *const () as usize,
        ]
    });
    let host = register_vtable_once(&PMP_HOST, || {
        let mut table = [unsupported as *const () as usize; 17];
        table[..7].copy_from_slice(&[
            host_qi as *const () as usize,
            host_add as *const () as usize,
            host_release as *const () as usize,
            lock as *const () as usize,
            unlock as *const () as usize,
            create_object as *const () as usize,
            shutdown as *const () as usize,
        ]);
        table[8] = get_session as *const () as usize;
        table
    });
    [service, host]
}

unsafe fn create(server: Object, name: *const u16, out: Out) -> Result<(), HRESULT> {
    let span = output(out)?;
    if name.is_null() || server.is_null() || HOSTS.overlaps_any(server as usize, 8) {
        return Err(E_INVALIDARG);
    }
    let raw = read_terminated_bytes::<2>(name as usize, 232).map_err(|_| E_INVALIDARG)?;
    let prefix: Vec<_> = raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if prefix.is_empty() || String::from_utf16(&prefix).is_err() {
        return Err(E_INVALIDARG);
    }
    let methods = MethodWatch::capture(server, [1, 2, 3, 4])?;
    if methods.overlaps(out as usize..(out as usize).saturating_add(8)) {
        return Err(E_INVALIDARG);
    }
    let add = methods.target(1)?;
    if crate::call_guest8(add, server as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
        return Err(E_POINTER);
    }
    let lock = ServerLock {
        ptr: server as usize,
        methods,
    };
    for slot in 2..=4 {
        lock.methods.target(slot)?;
    }
    let queue = queue::open(&prefix)?;
    let host = Arc::new(Host {
        lock: Mutex::new(Some(Arc::new(lock))),
        queue,
    });
    let ptr = HOSTS.alloc_interfaces(vtables(), host.clone())?;
    let result = ptr.wrapping_byte_add(size_of::<usize>());
    if !span.publish(None, || out.write_unaligned(result)) {
        HOSTS.release_pinned(ptr, &host);
        return Err(E_POINTER);
    }
    Ok(())
}

pub unsafe extern "win64" fn MFCreatePMPHost(
    server: Object,
    name: *const u16,
    out: Out,
) -> HRESULT {
    create(server, name, out).err().unwrap_or(S_OK)
}

#[cfg(test)]
mod tests;
