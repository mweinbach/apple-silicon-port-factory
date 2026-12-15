//! Legacy CLR startup, status and runtime export resolution. See Microsoft
//! Learn's LockClrVersion, CoInitializeEE, GetVersionFromProcess,
//! GetRealProcAddress, CallFunctionShim and GetRequestedRuntimeVersionForCLSID,
//! cor.h (COINITICOR, COINITIEE) and Wine 12.0-rc2 dlls/mscoree/mscoree_main.c
//! (Copyright 2006 Paul Chitescu, LGPL-2.1-or-later).

use super::RUNTIME_STARTED;
use crate::kernel32::{
    guest::OutputBatch,
    memory::{callback_generation, inaccessible, read_terminated_text},
    process::{GetCurrentProcessId, GetProcessId},
    threadpool::valid_callback,
};
use crate::misc::clr;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{atomic::Ordering, Mutex};
use std::thread::{current, ThreadId};

const HOST_E_INVALIDOPERATION: HRESULT = 0x8013_1022u32 as i32;
const HOST_E_NOT_OWNER: HRESULT = 0x8013_1025u32 as i32;
const CLR_E_SHIM_RUNTIMEEXPORT: HRESULT = 0x8013_1701u32 as i32;
const CLASS_NOT_REGISTERED: HRESULT = 0x8004_0154u32 as i32;
const INSUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as i32;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Open,
    Registered(usize, Option<u64>),
    Calling,
    Setup(ThreadId),
    Completed,
    Bound,
    Failed(HRESULT),
}

struct Gate(Mutex<Phase>);

impl Gate {
    const fn new() -> Self {
        Self(Mutex::new(Phase::Open))
    }

    fn register(&self, callback: usize, publish: impl FnOnce() -> bool) -> Result<(), HRESULT> {
        let generation = callback_generation(callback);
        if crate::has_guest_dispatcher() && generation.is_none() {
            return Err(E_INVALIDARG);
        }
        let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *phase != Phase::Open {
            return Err(HOST_E_INVALIDOPERATION);
        }
        if !publish() {
            return Err(E_INVALIDARG);
        }
        *phase = Phase::Registered(callback, generation);
        Ok(())
    }

    fn begin(&self) -> HRESULT {
        let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *phase != Phase::Calling {
            return HOST_E_INVALIDOPERATION;
        }
        *phase = Phase::Setup(current().id());
        S_OK
    }

    fn end(&self) -> HRESULT {
        let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Phase::Setup(owner) = *phase else {
            return HOST_E_INVALIDOPERATION;
        };
        if owner != current().id() {
            return HOST_E_NOT_OWNER;
        }
        *phase = Phase::Completed;
        S_OK
    }

    // A guest may re-enter the binding APIs between its Begin and End
    // callbacks, including from a different thread than the notifier.
    // Never hold the gate lock while executing the host's code.
    fn enter(&self, call: impl FnOnce(usize) -> HRESULT) -> Result<(), HRESULT> {
        let (callback, generation) = {
            let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match *phase {
                Phase::Open => {
                    *phase = Phase::Bound;
                    return Ok(());
                }
                Phase::Bound => return Ok(()),
                Phase::Setup(owner) if owner == current().id() => return Ok(()),
                Phase::Failed(hr) => return Err(hr),
                Phase::Registered(callback, generation) => {
                    *phase = Phase::Calling;
                    (callback, generation)
                }
                _ => return Err(HOST_E_INVALIDOPERATION),
            }
        };
        let hr = if callback_generation(callback) == generation {
            call(callback)
        } else {
            E_INVALIDARG
        };
        let mut phase = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if hr < 0 || *phase != Phase::Completed {
            let failure = if hr < 0 { hr } else { HOST_E_INVALIDOPERATION };
            *phase = Phase::Failed(failure);
            return Err(failure);
        }
        *phase = Phase::Bound;
        Ok(())
    }

    fn bound(&self) -> bool {
        matches!(
            *self.0.lock().unwrap_or_else(|e| e.into_inner()),
            Phase::Bound
        )
    }
}

static HOST: Gate = Gate::new();

unsafe extern "win64" fn begin_setup() -> HRESULT {
    HOST.begin()
}

unsafe extern "win64" fn end_setup() -> HRESULT {
    HOST.end()
}

pub(super) unsafe fn bind() -> Result<(), HRESULT> {
    HOST.enter(|callback| {
        if !valid_callback(callback) {
            return E_INVALIDARG;
        }
        crate::call_guest8(callback, 0, 0, 0, 0, 0, 0, 0, 0) as HRESULT
    })
}

// AMD64 mscoree 14393.0 (PDB EE1AD4AFAC144C7691F55E1B9B8BE0C61):
// GetRealDll(fLoad=1) at 0x247ec calls
// RequestRuntimeDll -> FindVersionedRuntime -> LoadVersionedRuntime.
// The latter invokes the LockClrVersion callback at 0x25032 *before*
// resolving the optional export. A successful bind is visible through
// GetVersionFromProcess even when the lookup fails. The checked CLR2 and
// CLR4 images start at ordinal 22 and neither exports GetCompileInfo.
unsafe fn optional_runtime_call(proc: crate::ProcName<'_>) -> usize {
    if bind().is_err() {
        return 0;
    }
    let entry = match proc {
        crate::ProcName::Ordinal(n) => crate::lookup_ordinal("mscorwks.dll", n),
        crate::ProcName::Name(name) => crate::lookup("mscorwks.dll", name),
    };
    let Some(entry) = entry.filter(|&p| !p.is_null() && !crate::is_wine_stub(p)) else {
        crate::teb::set_last_error(err::ERROR_PROC_NOT_FOUND);
        return 0;
    };
    let addr = entry as usize;
    crate::register_native_va(addr as u64, addr);
    crate::call_guest8(addr, 0, 0, 0, 0, 0, 0, 0, 0) as usize
}

// ?InitSSAutoEnterThread@@YAPEAJXZ, RVA 0x24ea0; mscoreei 0x28b70.
pub unsafe extern "win64" fn InitSSAutoEnterThread() -> *mut i32 {
    optional_runtime_call(crate::ProcName::Ordinal(19)) as *mut i32
}

// ?UpdateError@@YAXXZ, RVA 0x26b3c; mscoreei 0x28bd0.
pub unsafe extern "win64" fn UpdateError() {
    optional_runtime_call(crate::ProcName::Ordinal(20));
}

// ICorCompileInfo *GetCompileInfo(void), RVA 0x289c8; mscoreei 0x29210.
pub unsafe extern "win64" fn GetCompileInfo() -> *mut c_void {
    optional_runtime_call(crate::ProcName::Name("GetCompileInfo")) as *mut c_void
}

// AMD64 mscoree!ShellShim_GetProcessExecutableHeap (0x37f0) delegates to
// mscoreei (0x2c30) or the local implementation (0x2c724). Both cache a
// growable HeapCreate(HEAP_CREATE_ENABLE_EXECUTE, 0, 0) independently of
// runtime binding. The heap registry serializes first use and allows retry.
pub unsafe extern "win64" fn GetProcessExecutableHeap() -> HANDLE {
    crate::heap::process_code_heap()
}

// Win64 mscoree!InitErrors (#17, local RVA 0x24e40) and mscoreei
// (0x28a20) set the optional DWORD *before* GetRealDll(fLoad=1).
// Neither x64 runtime has the old ordinal 17 (exports start at 22).
pub unsafe extern "win64" fn InitErrors(initialized: *mut u32) {
    if !initialized.is_null()
        && crate::kernel32::guest::write(initialized, &u32::MAX.to_le_bytes()).is_err()
    {
        return;
    }
    // The callback may free the caller's output, even on a failed bind.
    let _ = bind();
}

pub unsafe extern "win64" fn LockClrVersion(
    callback: usize,
    begin: *mut usize,
    end: *mut usize,
) -> HRESULT {
    if !valid_callback(callback) {
        return E_INVALIDARG;
    }
    let Some(outputs) = OutputBatch::capture([(begin as usize, 8), (end as usize, 8)]) else {
        return E_INVALIDARG;
    };
    let start = begin_setup as *const () as usize;
    let finish = end_setup as *const () as usize;
    crate::register_native_va(start as u64, start);
    crate::register_native_va(finish as u64, finish);
    // Publish both function pointers while the gate still excludes binders.
    HOST.register(callback, || {
        outputs.publish([&start.to_le_bytes(), &finish.to_le_bytes()])
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

pub(super) unsafe fn start() -> Result<bool, HRESULT> {
    bind()?;
    if clr::mono_jit_init("DefaultDomain").is_null() {
        return Err(E_FAIL);
    }
    Ok(RUNTIME_STARTED.swap(true, Ordering::AcqRel))
}

pub unsafe extern "win64" fn CoInitializeCor(flags: u32) -> HRESULT {
    if flags != 0 {
        return E_INVALIDARG;
    }
    start().map_or_else(|hr| hr, |_| S_OK)
}

pub unsafe extern "win64" fn CoInitializeEE(flags: u32) -> HRESULT {
    if flags > 2 {
        return E_INVALIDARG;
    }
    match start() {
        Ok(false) => S_OK,
        Ok(true) => S_FALSE,
        Err(hr) => hr,
    }
}

// The obsolete CoUninitialize entries do not unload the process CLR.
// CorMarkThreadInThreadPool ceased having any effect in Framework 2.0.
pub unsafe extern "win64" fn CoUninitializeEE(_flags: BOOL) {}
pub unsafe extern "win64" fn CoUninitializeCor() {}
pub unsafe extern "win64" fn CorMarkThreadInThreadPool() {}

pub unsafe extern "win64" fn GetVersionFromProcess(
    process: HANDLE,
    version: LPWSTR,
    capacity: u32,
    count: *mut u32,
) -> HRESULT {
    if version.is_null() != (capacity == 0) || process.is_null() {
        return E_INVALIDARG;
    }
    let last_error = crate::teb::last_error();
    let pid = GetProcessId(process);
    crate::teb::set_last_error(last_error);
    if pid != GetCurrentProcessId() || !(HOST.bound() || RUNTIME_STARTED.load(Ordering::Acquire)) {
        return E_INVALIDARG;
    }
    if count.is_null() || inaccessible(count as usize, 4, true).is_some() {
        return E_POINTER;
    }
    let (_, version_text) = clr::embedded_runtime_dir_and_version();
    let words = to_wide_z(&version_text);
    count.write_unaligned(words.len() as u32);
    if (capacity as usize) < words.len() {
        return INSUFFICIENT_BUFFER;
    }
    let bytes = words.len() * 2;
    if inaccessible(version as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), version.cast(), bytes);
    S_OK
}

pub unsafe extern "win64" fn GetRealProcAddress(name: LPCSTR, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    let Ok(name) = read_terminated_text(name as usize, false, 32768) else {
        return E_INVALIDARG;
    };
    if name.is_empty() || name.starts_with('#') {
        return CLR_E_SHIM_RUNTIMEEXPORT;
    }
    // Keep the guest ABI. Native libcoreclr.dylib symbols use a different
    // calling convention and the shim itself exports extra bootstrap APIs.
    let Some(entry) =
        crate::lookup("mscorwks.dll", &name).or_else(|| crate::lookup("coreclr.dll", &name))
    else {
        return CLR_E_SHIM_RUNTIMEEXPORT;
    };
    crate::register_native_va(entry as u64, entry as usize);
    out.write_unaligned(entry as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CallFunctionShim(
    library: LPCWSTR,
    function: LPCSTR,
    first: *mut c_void,
    second: *mut c_void,
    version: LPCWSTR,
    reserved: *mut c_void,
) -> HRESULT {
    if !reserved.is_null() {
        return E_INVALIDARG;
    }
    if library.is_null() || function.is_null() {
        return E_POINTER;
    }
    let Ok(function) = read_terminated_text(function as usize, false, 32768) else {
        return E_INVALIDARG;
    };
    if function.is_empty() || function.starts_with('#') {
        return E_INVALIDARG;
    }
    let mut module = null_mut();
    let hr = super::LoadLibraryShim(library, version, reserved, &mut module);
    if hr != S_OK {
        return hr;
    }
    // LoadLibraryShim acquires a reference to a verified mounted Framework
    // module. Only call a guest code export while that reference is held.
    let Some(loader) = crate::try_loader() else {
        return E_FAIL;
    };
    let entry = loader.get_proc_address(module as usize, crate::ProcName::Name(&function));
    let hr = match entry.filter(|&addr| loader.is_guest_pe_code(addr)) {
        Some(addr) => {
            crate::call_guest8(addr, first as u64, second as u64, 0, 0, 0, 0, 0, 0) as HRESULT
        }
        None => super::runtime::file_error(err::ERROR_PROC_NOT_FOUND),
    };
    loader.free_library(module as usize);
    hr
}

// These two APIs return byte lengths. GetCORRequiredVersion also takes
// capacity in bytes, while GetRequestedRuntimeVersionForCLSID takes WCHARs.
unsafe fn version_bytes(
    text: &str,
    buffer: LPWSTR,
    capacity_chars: u32,
    bytes: *mut u32,
) -> HRESULT {
    if bytes.is_null() || inaccessible(bytes as usize, 4, true).is_some() {
        return E_POINTER;
    }
    let words = to_wide_z(text);
    let len = words.len() * 2;
    bytes.write_unaligned(len as u32);
    if (capacity_chars as usize) < words.len() {
        return INSUFFICIENT_BUFFER;
    }
    if buffer.is_null() || inaccessible(buffer as usize, len, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), buffer.cast(), len);
    S_OK
}

pub unsafe extern "win64" fn GetCORRequiredVersion(
    buffer: LPWSTR,
    capacity_bytes: u32,
    bytes: *mut u32,
) -> HRESULT {
    let (_, version) = clr::embedded_runtime_dir_and_version();
    version_bytes(&version, buffer, capacity_bytes / 2, bytes)
}

pub unsafe extern "win64" fn GetRequestedRuntimeVersionForCLSID(
    clsid: *const crate::com::Guid,
    buffer: LPWSTR,
    capacity_chars: u32,
    bytes: *mut u32,
    flags: i32,
) -> HRESULT {
    if bytes.is_null() || inaccessible(bytes as usize, 4, true).is_some() {
        return E_POINTER;
    }
    if !matches!(flags, 0 | 1)
        || clsid.is_null()
        || inaccessible(clsid as usize, 16, false).is_some()
    {
        return E_INVALIDARG;
    }
    let class = clsid.read_unaligned();
    let key = to_wide_z(&format!(r"CLSID\{class:?}\InprocServer32"));
    let mut words = [0u16; 128];
    let mut size = std::mem::size_of_val(&words) as u32;
    let status = crate::advapi32::RegGetValueW(
        0x8000_0000usize as HANDLE,
        key.as_ptr(),
        to_wide_z("RuntimeVersion").as_ptr(),
        2,
        null_mut(),
        words.as_mut_ptr().cast(),
        &mut size,
    );
    if status != 0 {
        return if matches!(status, 2 | 3) {
            CLASS_NOT_REGISTERED
        } else {
            super::runtime::file_error(status)
        };
    }
    let Some(len) = words.iter().position(|&v| v == 0) else {
        return E_INVALIDARG;
    };
    let Ok(text) = String::from_utf16(&words[..len]) else {
        return E_INVALIDARG;
    };
    if super::runtime::parse_version(&text).is_none() {
        return E_INVALIDARG;
    }
    version_bytes(&text, buffer, capacity_chars, bytes)
}

// The CLR 2 compatibility branch (Windows x64 mscoree 10.0.26100.3624)
// compares the requested version with GetRequestedRuntimeInfo's upgraded
// version. The first pointer is a UTF-16 string, the second a Win32 BOOL.
pub unsafe extern "win64" fn CorIsLatestSvc(requested: LPCWSTR, latest: *mut BOOL) -> HRESULT {
    if latest.is_null() || inaccessible(latest as usize, 4, true).is_some() {
        return E_POINTER;
    }
    latest.write_unaligned(FALSE);
    if requested.is_null() {
        return E_POINTER;
    }
    let Ok(text) = read_terminated_text(requested as usize, true, 32768) else {
        return E_INVALIDARG;
    };
    let mut version = [0u16; 260];
    let mut directory = [0u16; 260];
    let mut chars = 0;
    let hr = super::GetRequestedRuntimeInfo(
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        1,
        directory.as_mut_ptr(),
        directory.len() as u32,
        null_mut(),
        version.as_mut_ptr(),
        version.len() as u32,
        &mut chars,
    );
    if hr < 0 {
        return hr;
    }
    let selected = String::from_utf16_lossy(&version[..chars.saturating_sub(1) as usize]);
    latest.write_unaligned(BOOL::from(text.eq_ignore_ascii_case(&selected)));
    S_OK
}

// CorGetSvc transfers a reference to a live guest implementation. Keep
// one module reference per provider so the returned vtables survive. The
// shim must not search the working directory for a service implementation.
pub unsafe extern "win64" fn CorGetSvc(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    let Some(loader) = crate::try_loader() else {
        return CLR_E_SHIM_RUNTIMEEXPORT;
    };
    let Ok(module) = super::runtime::load_framework_library("mscorsvc.dll", None) else {
        return CLR_E_SHIM_RUNTIMEEXPORT;
    };
    let Some(entry) = loader
        .get_proc_address(module, crate::ProcName::Name("CorGetSvc"))
        .filter(|&addr| loader.is_guest_pe_code(addr))
    else {
        loader.free_library(module);
        return CLR_E_SHIM_RUNTIMEEXPORT;
    };
    let mut obj: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        entry,
        std::ptr::addr_of_mut!(obj) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || obj.is_null() {
        loader.free_library(module);
        return if hr < 0 { hr } else { E_NOINTERFACE };
    }
    static PROVIDERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let mut pinned = PROVIDERS.lock().unwrap_or_else(|e| e.into_inner());
    if !pinned.contains(&module) {
        pinned.push(module);
    } else {
        drop(pinned);
        loader.free_library(module);
    }
    out.write_unaligned(obj);
    hr
}

// Private optimization service interfaces used by the legacy CLR shim.
// The service returns the worker interface in slot 3. Its revision exposed
// by IID_WORKER supports a wake request with no additional flags in slot 5.
const IID_SERVICE: crate::com::Guid = crate::com::guid("3eef5ff0-3680-4f20-8a8f-9051aca66b22");
const IID_WORKER: crate::com::Guid = crate::com::guid("8f416a48-d663-4a7e-9732-fbca3fc46ea8");

unsafe fn tickle(service: crate::com::ComPtr) -> Result<HRESULT, HRESULT> {
    use crate::com::{com_call_slot_raw, ComPtr};
    use crate::misc::combase::interface::method;
    method(service.as_ptr(), 0)?;
    let factory = service.query_interface(&IID_SERVICE)?;
    method(factory.as_ptr(), 3)?;
    let mut worker: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        factory.as_ptr(),
        3,
        &[std::ptr::addr_of_mut!(worker) as u64],
    )
    .ok_or(E_NOINTERFACE)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let worker = ComPtr::from_raw(worker).ok_or(E_NOINTERFACE)?;
    method(worker.as_ptr(), 0)?;
    let queue = worker.query_interface(&IID_WORKER)?;
    method(queue.as_ptr(), 5)?;
    Ok(com_call_slot_raw(queue.as_ptr(), 5, &[0]).ok_or(E_NOINTERFACE)? as HRESULT)
}

pub unsafe extern "win64" fn CorTickleSvc() -> HRESULT {
    let mut service = null_mut();
    let hr = CorGetSvc(&mut service);
    if hr < 0 {
        return hr;
    }
    let Some(service) = crate::com::ComPtr::from_raw(service) else {
        return E_NOINTERFACE;
    };
    tickle(service).unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_errors_writes_only_the_optional_dword() {
        let mut slot = [0x31u8; 6];
        unsafe {
            InitErrors(slot.as_mut_ptr().add(1).cast());
            InitErrors(null_mut());
            InitErrors(1usize as *mut u32);
        }
        assert_eq!(slot, [0x31, 255, 255, 255, 255, 0x31]);
        assert_eq!(
            crate::lookup_ordinal("mscoree.dll", 17),
            crate::lookup("mscoree.dll", "InitErrors")
        );
    }

    #[test]
    fn service_revision_and_worker_reference_lifetime() {
        use crate::com::{
            com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, ComPtr, Guid,
        };
        use std::sync::OnceLock;
        unsafe extern "win64" fn query(
            this: *mut ComObj<()>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_SERVICE, IID_WORKER])
        }
        unsafe extern "win64" fn worker(this: *mut ComObj<()>, out: *mut *mut c_void) -> HRESULT {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        }
        unsafe extern "win64" fn wake(_: *mut ComObj<()>, flags: u32) -> HRESULT {
            if flags == 0 {
                S_FALSE
            } else {
                E_INVALIDARG
            }
        }
        static V: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&V, || {
            [
                query as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
                worker as *const () as usize,
                0,
                wake as *const () as usize,
            ]
        });
        unsafe {
            let (_, selected) = clr::embedded_runtime_dir_and_version();
            let mut bytes = [0x55u8; 6];
            let result = bytes.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(
                CorIsLatestSvc(to_wide_z(&selected.to_ascii_uppercase()).as_ptr(), result),
                S_OK
            );
            assert_eq!(result.read_unaligned(), TRUE);
            assert_eq!(CorIsLatestSvc(to_wide_z("v99.0.1").as_ptr(), result), S_OK);
            assert_eq!(result.read_unaligned(), FALSE);
            assert_eq!([bytes[0], bytes[5]], [0x55; 2]);
            assert_eq!(CorGetSvc(null_mut()), E_POINTER);
            let obj = ComObj::new(table, ());
            assert_eq!(tickle(ComPtr::retain(obj.cast()).unwrap()), Ok(S_FALSE));
            assert_eq!(com_release(obj), 0);
        }
    }

    #[test]
    fn setup_is_reentrant_only_inside_the_host_callbacks() {
        let gate = Gate::new();
        assert_eq!(gate.end(), HOST_E_INVALIDOPERATION);
        assert_eq!(gate.register(42, || false), Err(E_INVALIDARG));
        gate.register(42, || true).unwrap();
        assert_eq!(
            gate.register(43, || unreachable!()),
            Err(HOST_E_INVALIDOPERATION)
        );
        let status = gate.enter(|id| {
            assert_eq!(id, 42);
            assert_eq!(gate.enter(|_| unreachable!()), Err(HOST_E_INVALIDOPERATION));
            assert_eq!(gate.begin(), S_OK);
            assert_eq!(gate.begin(), HOST_E_INVALIDOPERATION);
            assert_eq!(gate.enter(|_| unreachable!()), Ok(()));
            std::thread::scope(|scope| {
                let other = scope.spawn(|| gate.end());
                assert_eq!(other.join().unwrap(), HOST_E_NOT_OWNER);
            });
            gate.end()
        });
        assert_eq!(status, Ok(()));
        assert!(gate.bound());
        assert_eq!(gate.enter(|_| unreachable!()), Ok(()));
        let failed = Gate::new();
        failed.register(7, || true).unwrap();
        assert_eq!(failed.enter(|_| E_FAIL), Err(E_FAIL));
        assert_eq!(failed.enter(|_| unreachable!()), Err(E_FAIL));
    }

    #[test]
    fn legacy_process_and_procedure_outputs_are_checked_before_writes() {
        unsafe {
            let mut n = 0xcccc_cccc;
            let mut output = [0x5555; 32];
            assert_eq!(
                GetVersionFromProcess(null_mut(), null_mut(), 0, &mut n),
                E_INVALIDARG
            );
            assert_eq!(n, 0xcccc_cccc);
            assert_eq!(
                GetCORRequiredVersion(output.as_mut_ptr(), 2, &mut n),
                INSUFFICIENT_BUFFER
            );
            assert_eq!(output, [0x5555; 32]);
            assert!(n > 2 && n <= 64 && n % 2 == 0);
            assert_eq!(GetCORRequiredVersion(output.as_mut_ptr(), n, &mut n), S_OK);
            assert_eq!(output[n as usize / 2 - 1], 0);
            assert_eq!(output[n as usize / 2], 0x5555);
            let mut address = 0x7654usize as *mut c_void;
            assert_eq!(
                GetRealProcAddress(b"MissingProc\0".as_ptr(), &mut address),
                CLR_E_SHIM_RUNTIMEEXPORT
            );
            assert_eq!(address as usize, 0x7654);
            assert_eq!(
                GetRealProcAddress(b"LoadStringRC\0".as_ptr(), &mut address),
                S_OK
            );
            assert_eq!(
                address as usize,
                super::super::LoadStringRC as *const () as usize
            );
            assert_eq!(
                GetRealProcAddress(b"LoadStringRC\0".as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(CoInitializeEE(3), E_INVALIDARG);
            assert_eq!(CoInitializeCor(1), E_INVALIDARG);
            assert_eq!(CorIsLatestSvc(null_mut(), null_mut()), E_POINTER);
            let mut sentinel = 13usize;
            assert_eq!(LockClrVersion(0, &mut sentinel, null_mut()), E_INVALIDARG);
            assert_eq!(sentinel, 13);
        }
    }
}
