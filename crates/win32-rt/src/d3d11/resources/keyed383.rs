//! Direct3D 11 keyed-mutex COM interface (`IDXGIKeyedMutex`) and KMT output
//! duplication target resolution (`duplication_target`).
//!
//! Backed by `crate::misc::win32u::keyed_mutex::{NtShare, LocalKey}`:
//! - Each `ResourceCore` created with `D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`
//!   owns an `Arc<NtShare>` with no back-references to `ResourceCore` or COM
//!   wrappers (cycle-free).
//! - Each COM resource open (`Create*`, `OpenSharedResource*`,
//!   `OpenSharedResourceByName`) opens its own distinct `LocalKey` wrapped in
//!   `Arc<KeyedMutexOpen>` so acquiring/releasing survives `IDXGIKeyedMutex`
//!   tear-off release and re-query while isolating distinct opens.
//! - `IDXGIKeyedMutex::ReleaseSync` flushes and waits for immediate-context GPU
//!   completion on the owning `DeviceCore` outside all locks before releasing
//!   the underlying keyed mutex.
//! - `duplication_target(h)` admits only currently live, read+write permissioned
//!   genuine shared NT handles backing single-mip, single-sample, single-slice
//!   `D3D11_USAGE_DEFAULT` `DXGI_FORMAT_B8G8R8A8_UNORM` `Texture2D` resources
//!   with `D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE`.

use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

use crate::d3d12::com::{guid, name_iid, IID_IUnknown};
use crate::handles::KObject;
use crate::misc::win32u::keyed_mutex::{LocalKey, NtShare};
use crate::types::*;

use super::super::com::*;
use super::super::device::DeviceCore;
use super::super::types::*;
use super::{
    D3d11Buffer, D3d11Texture1D, D3d11Texture2D, D3d11Texture3D, ResourceCore, ResourceKind,
    SharedNtResource, gpu_state,
};

/// `IDXGIKeyedMutex` IID (`dxgi.h` / `dxgi.idl`).
pub const IID_IDXGIKeyedMutex: Guid = guid("9d8e1289-d7b3-465f-8126-250e349af85d");

/// Exact Windows x64 `IDXGIKeyedMutex` vtable slot count (0..9):
/// `IUnknown` (0..2), `IDXGIObject` (3..6), `IDXGIDeviceSubObject` (7),
/// `IDXGIKeyedMutex::AcquireSync` (8), `IDXGIKeyedMutex::ReleaseSync` (9).
pub const IDXGI_KEYED_MUTEX_SLOT_COUNT: usize = 10;

pub(super) const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

const WAIT_ABANDONED_HR: HRESULT = WAIT_ABANDONED_0 as HRESULT;
const WAIT_TIMEOUT_HR: HRESULT = WAIT_TIMEOUT as HRESULT;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_ABANDONED_WAIT_0: NTSTATUS = 0x80;
const STATUS_TIMEOUT: NTSTATUS = 0x102;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;
const STATUS_NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;

const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

/// Win64 `SECURITY_ATTRIBUTES` size in bytes (`nLength` at +0, `bInheritHandle` at +16).
pub(super) const SECURITY_ATTRIBUTES_SIZE: usize = 24;

// ---------------------------------------------------------------------------
// Private checked guest span helpers
// ---------------------------------------------------------------------------

/// Validate a guest/host memory span before reading or writing (rejects null,
/// low-page addresses, inaccessible/unmapped pages, heap overruns, and writes
/// to non-writable or executable-only pages).
pub(super) unsafe fn checked_span(address: usize, size: usize, write: bool) -> bool {
    if size == 0 {
        return address > u16::MAX as usize;
    }
    crate::user32::guest::valid(address, size, write)
}

/// Safely read an optional NUL-terminated UTF-16 string from potentially
/// unaligned memory, probing every 4 KiB page before reading.
///
/// Returns `Ok(None)` for NULL, `Ok(Some(s))` for a valid NUL-terminated string,
/// and `Err(E_INVALIDARG)` for an inaccessible or unterminated non-null pointer.
pub(super) unsafe fn checked_read_wide(p: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    let start = p as usize;
    if start <= u16::MAX as usize {
        return Err(E_INVALIDARG);
    }
    let limit = crate::heap::size(p.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut checked = start;
    let mut units = Vec::new();
    for i in 0..32768usize {
        let offset = i.checked_mul(2).ok_or(E_INVALIDARG)?;
        if offset.checked_add(2).ok_or(E_INVALIDARG)? > limit {
            return Err(E_INVALIDARG);
        }
        let addr = start.checked_add(offset).ok_or(E_INVALIDARG)?;
        let end = addr.checked_add(2).ok_or(E_INVALIDARG)?;
        if end > checked {
            let page_rem = (4096 - (addr & 4095)).max(2).min(limit - offset);
            checked = addr.checked_add(page_rem).ok_or(E_INVALIDARG)?;
            if crate::kernel32::memory::inaccessible(addr, page_rem, false).is_some() {
                return Err(E_INVALIDARG);
            }
        }
        let ch = std::ptr::read_unaligned(p.add(i));
        if ch == 0 {
            return Ok(Some(String::from_utf16_lossy(&units)));
        }
        units.push(ch);
    }
    Err(E_INVALIDARG)
}

/// Parse an optional Win64 `SECURITY_ATTRIBUTES` pointer into `handles::insert_with_flags`
/// flags, validating accessibility and `nLength == 24`.
pub(super) unsafe fn parse_security_attributes_flags(attributes: *const c_void) -> Result<u32, HRESULT> {
    if attributes.is_null() {
        return Ok(0);
    }
    if !checked_span(attributes as usize, SECURITY_ATTRIBUTES_SIZE, false) {
        return Err(E_INVALIDARG);
    }
    let n_length = std::ptr::read_unaligned(attributes as *const u32);
    if n_length as usize != SECURITY_ATTRIBUTES_SIZE {
        return Err(E_INVALIDARG);
    }
    if attributes.cast::<u8>().add(8).cast::<usize>().read_unaligned() != 0 {
        return Err(E_INVALIDARG); // Custom NT security descriptors aren't supported.
    }
    let b_inherit = std::ptr::read_unaligned((attributes as *const u8).add(16) as *const BOOL);
    Ok(if b_inherit != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    })
}

// ---------------------------------------------------------------------------
// Sharing flags, access permissions, and NtShare/LocalKey lifecycle
// ---------------------------------------------------------------------------

/// Validate D3D11 resource sharing `MiscFlags` against `Usage` per Windows D3D11 rules.
pub(super) fn validate_sharing_flags(res_usage: u32, misc: u32) -> Result<(), HRESULT> {
    let has_shared = (misc & misc_flag::SHARED) != 0;
    let has_keyed = (misc & misc_flag::SHARED_KEYEDMUTEX) != 0;
    let has_nt = (misc & misc_flag::SHARED_NTHANDLE) != 0;

    if has_shared && has_keyed {
        return Err(d11_failed!(
            E_INVALIDARG,
            "D3D11 resource: SHARED and SHARED_KEYEDMUTEX are mutually exclusive (misc={misc:#x})"
        ));
    }
    if has_nt && !(has_shared || has_keyed) {
        return Err(d11_failed!(
            E_INVALIDARG,
            "D3D11 resource: SHARED_NTHANDLE requires SHARED or SHARED_KEYEDMUTEX (misc={misc:#x})"
        ));
    }
    if (has_shared || has_keyed) && matches!(res_usage, usage::IMMUTABLE | usage::DYNAMIC) {
        return Err(d11_failed!(
            E_INVALIDARG,
            "D3D11 resource: shared resource cannot have Usage={res_usage} (misc={misc:#x})"
        ));
    }
    if has_nt && res_usage == usage::STAGING {
        return Err(d11_failed!(
            E_INVALIDARG,
            "D3D11 resource: SHARED_NTHANDLE cannot be combined with STAGING usage (misc={misc:#x})"
        ));
    }
    Ok(())
}

pub(super) fn ntstatus_to_create_hresult(st: NTSTATUS) -> HRESULT {
    match st {
        STATUS_NO_MEMORY => E_OUTOFMEMORY,
        STATUS_INVALID_PARAMETER => E_INVALIDARG,
        _ => E_FAIL,
    }
}

/// Allocate the `Arc<NtShare>` for a `ResourceCore` if `SHARED_KEYEDMUTEX` is set.
pub(super) fn create_share_for_misc(misc: u32) -> Result<Option<Arc<NtShare>>, HRESULT> {
    if (misc & misc_flag::SHARED_KEYEDMUTEX) == 0 {
        return Ok(None);
    }
    let share = NtShare::create().map_err(|st| {
        d11_failed!(
            ntstatus_to_create_hresult(st),
            "Create keyed mutex NtShare failed: NTSTATUS {st:#010x}"
        )
    })?;
    Ok(Some(Arc::new(share)))
}

/// Per-COM-open keyed mutex state shared across all `IDXGIKeyedMutex` tear-offs
/// of one D3D11 resource COM object. Dropping the last reference closes the
/// underlying `LocalKey` (abandoning the mutex if currently acquired).
pub(crate) type KeyedMutexOpen = LocalKey;

/// Open a distinct `KeyedMutexOpen` for a newly constructed or opened COM
/// resource wrapper if its `ResourceCore` has a keyed mutex.
pub(super) fn open_for_resource(device: &DeviceCore, core: &ResourceCore) -> Result<Option<Arc<KeyedMutexOpen>>, HRESULT> {
    let Some(ref share) = core.keyed_mutex else {
        return Ok(None);
    };
    let local = share.open_local().map_err(|st| {
        d11_failed!(
            ntstatus_to_create_hresult(st),
            "Open keyed mutex LocalKey failed: NTSTATUS {st:#010x}"
        )
    })?;
    let local = Arc::new(local);
    device.track_keyed_open(&local)?;
    Ok(Some(local))
}

pub(super) fn valid_access(access: u32) -> bool {
    const RIGHTS: u32 = dxgi_shared_resource::READ | dxgi_shared_resource::WRITE | GENERIC_ALL | GENERIC_WRITE;
    access != 0 && access & !RIGHTS == 0
}

/// True if `granted` NT shared-handle access rights satisfy `requested` access
/// (used by `OpenSharedResourceByName`).
pub(super) fn access_allows(granted: u32, requested: u32) -> bool {
    if !valid_access(granted) {
        return false;
    }
    if requested == MAXIMUM_ALLOWED {
        return true;
    }
    if !valid_access(requested) {
        return false;
    }
    let granted_read = (granted & (dxgi_shared_resource::READ | GENERIC_ALL)) != 0;
    let granted_write = (granted & (dxgi_shared_resource::WRITE | GENERIC_WRITE | GENERIC_ALL)) != 0;
    let req_read = (requested & (dxgi_shared_resource::READ | GENERIC_ALL)) != 0;
    let req_write = (requested & (dxgi_shared_resource::WRITE | GENERIC_WRITE | GENERIC_ALL)) != 0;
    (!req_read || granted_read) && (!req_write || granted_write)
}

/// True if the NT handle grants both read and write access to the shared surface
/// as required for guest KMT output duplication.
pub(super) fn has_duplication_access(access: u32) -> bool {
    let can_read = (access & (dxgi_shared_resource::READ | GENERIC_ALL)) != 0;
    let can_write = (access & (dxgi_shared_resource::WRITE | GENERIC_WRITE | GENERIC_ALL)) != 0;
    can_read && can_write
}

/// Resolve a currently live, read+write permissioned shared NT handle to a
/// keyed-mutex single-mip, single-sample, single-slice `D3D11_USAGE_DEFAULT`
/// `DXGI_FORMAT_B8G8R8A8_UNORM` `Texture2D` suitable as a guest KMT output
/// duplication target.
///
/// Rejects null/closed/forged/legacy handles, non-keyed resources, read-only or
/// write-only handles, non-`Texture2D` resources, unsupported formats, multi-mip,
/// multisampled, texture-array, non-`DEFAULT`, or removed-device textures.
pub(crate) fn duplication_target(h: HANDLE) -> Option<(Arc<ResourceCore>, Arc<NtShare>)> {
    if h.is_null() {
        return None;
    }
    let entry = crate::handles::get_as::<SharedNtResource>(h)?;
    if !entry.has_open_handles() {
        return None;
    }
    if !has_duplication_access(entry.access) {
        return None;
    }
    let core = &entry.core;
    if core.device.is_removed() {
        return None;
    }
    let ResourceKind::Texture2D(td) = core.kind else {
        return None;
    };
    if td.Width == 0
        || td.Height == 0
        || td.MipLevels != 1
        || td.ArraySize != 1
        || td.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || td.SampleDesc.Count != 1
        || td.SampleDesc.Quality != 0
        || td.Usage != usage::DEFAULT
        || td.CPUAccessFlags != 0
        || (td.MiscFlags & misc_flag::SHARED_KEYEDMUTEX) == 0
        || (td.MiscFlags & misc_flag::SHARED_NTHANDLE) == 0
        || (td.MiscFlags & (misc_flag::SHARED | misc_flag::TEXTURECUBE)) != 0
    {
        return None;
    }
    let share = core.keyed_mutex.as_ref()?.clone();
    Some((core.clone(), share))
}

// ---------------------------------------------------------------------------
// COM tear-off: IDXGIKeyedMutex (10 slots)
// ---------------------------------------------------------------------------

/// Tear-off `IDXGIKeyedMutex` for any D3D11 resource created with
/// `D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`.
///
/// Owns one COM reference to its parent resource (`res_com`) and clones the
/// parent open's `Arc<KeyedMutexOpen>` so acquiring/releasing survives tear-off
/// release/re-query while preserving canonical `IUnknown` COM identity.
pub struct DxgiKeyedMutex {
    res_com: usize,
    device: Arc<DeviceCore>,
    core: Arc<ResourceCore>,
    open: Arc<KeyedMutexOpen>,
}

impl Drop for DxgiKeyedMutex {
    fn drop(&mut self) {
        unsafe { com_release(self.res_com as *mut c_void) };
    }
}

pub(super) fn new_keyed_mutex_com(
    res_com: usize,
    device: Arc<DeviceCore>,
    core: Arc<ResourceCore>,
    open: Arc<KeyedMutexOpen>,
) -> *mut c_void {
    Obj::new(DxgiKeyedMutex {
        res_com,
        device,
        core,
        open,
    }) as *mut c_void
}

static KEYED_MUTEX_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for DxgiKeyedMutex {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        class_once(&KEYED_MUTEX_CLASS, || {
            name_iid(IID_IDXGIKeyedMutex, "IDXGIKeyedMutex");
            let s = vec![
                ("QueryInterface", Some(km_qi as *const ())),
                ("AddRef", Some(add_ref::<DxgiKeyedMutex> as *const ())),
                ("Release", Some(release::<DxgiKeyedMutex> as *const ())),
                ("SetPrivateData", Some(km_set_private_data as *const ())),
                (
                    "SetPrivateDataInterface",
                    Some(km_set_private_data_interface as *const ()),
                ),
                ("GetPrivateData", Some(km_get_private_data as *const ())),
                ("GetParent", Some(km_get_parent as *const ())),
                ("GetDevice", Some(km_get_device as *const ())),
                ("AcquireSync", Some(km_acquire_sync as *const ())),
                ("ReleaseSync", Some(km_release_sync as *const ())),
            ];
            debug_assert_eq!(s.len(), IDXGI_KEYED_MUTEX_SLOT_COUNT);
            Class {
                name: "IDXGIKeyedMutex",
                vtbl: build_vtable("IDXGIKeyedMutex", &s),
                iids: &[
                    crate::dxgi::IID_IDXGIObject,
                    crate::dxgi::swapchain::IID_IDXGIDeviceSubObject,
                    IID_IDXGIKeyedMutex,
                ],
            }
        })
    }
}

unsafe extern "win64" fn km_qi(
    this: *mut Obj<DxgiKeyedMutex>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !checked_span(out as usize, std::mem::size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if !checked_span(riid as usize, std::mem::size_of::<Guid>(), false) {
        return E_POINTER;
    }
    let iid = std::ptr::read_unaligned(riid);
    let km = Obj::get(this);
    if iid == IID_IUnknown {
        let p = km.res_com as *mut c_void;
        com_add_ref(p);
        std::ptr::write_unaligned(out, p);
        return S_OK;
    }
    if DxgiKeyedMutex::class().iids.contains(&iid) {
        Obj::add_ref(this);
        std::ptr::write_unaligned(out, this as *mut c_void);
        return S_OK;
    }
    com_query(km.res_com as *mut c_void, &iid, out)
}

unsafe extern "win64" fn km_set_private_data(
    this: *mut Obj<DxgiKeyedMutex>,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if !checked_span(g as usize, std::mem::size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    if !data.is_null() && size != 0 && !checked_span(data as usize, size as usize, false) {
        return E_INVALIDARG;
    }
    let res = Obj::get(this).res_com as *mut c_void;
    if let Some(o) = Obj::<D3d11Texture2D>::from_iface(res) {
        return set_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Buffer>::from_iface(res) {
        return set_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Texture1D>::from_iface(res) {
        return set_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Texture3D>::from_iface(res) {
        return set_private_data(o, g, size, data);
    }
    set_private_data(this, g, size, data)
}

unsafe extern "win64" fn km_set_private_data_interface(
    this: *mut Obj<DxgiKeyedMutex>,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if !checked_span(g as usize, std::mem::size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let res = Obj::get(this).res_com as *mut c_void;
    if let Some(o) = Obj::<D3d11Texture2D>::from_iface(res) {
        return set_private_data_interface(o, g, p);
    }
    if let Some(o) = Obj::<D3d11Buffer>::from_iface(res) {
        return set_private_data_interface(o, g, p);
    }
    if let Some(o) = Obj::<D3d11Texture1D>::from_iface(res) {
        return set_private_data_interface(o, g, p);
    }
    if let Some(o) = Obj::<D3d11Texture3D>::from_iface(res) {
        return set_private_data_interface(o, g, p);
    }
    set_private_data_interface(this, g, p)
}

unsafe extern "win64" fn km_get_private_data(
    this: *mut Obj<DxgiKeyedMutex>,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if !checked_span(g as usize, std::mem::size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    if !checked_span(size as usize, std::mem::size_of::<u32>(), true) {
        return E_INVALIDARG;
    }
    if !data.is_null() {
        let avail = std::ptr::read_unaligned(size) as usize;
        if avail != 0 && !checked_span(data as usize, avail, true) {
            return E_INVALIDARG;
        }
    }
    let res = Obj::get(this).res_com as *mut c_void;
    if let Some(o) = Obj::<D3d11Texture2D>::from_iface(res) {
        return get_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Buffer>::from_iface(res) {
        return get_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Texture1D>::from_iface(res) {
        return get_private_data(o, g, size, data);
    }
    if let Some(o) = Obj::<D3d11Texture3D>::from_iface(res) {
        return get_private_data(o, g, size, data);
    }
    get_private_data(this, g, size, data)
}

unsafe extern "win64" fn km_get_parent(
    this: *mut Obj<DxgiKeyedMutex>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    km_get_device(this, riid, out)
}

unsafe extern "win64" fn km_get_device(
    this: *mut Obj<DxgiKeyedMutex>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !checked_span(out as usize, std::mem::size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if !checked_span(riid as usize, std::mem::size_of::<Guid>(), false) {
        return E_POINTER;
    }
    let dev = super::super::device::D3d11Device::get_or_wrap(&Obj::get(this).device);
    let hr = query_out(dev as *mut c_void, riid, out);
    Obj::release(dev);
    hr
}

unsafe extern "win64" fn km_acquire_sync(
    this: *mut Obj<DxgiKeyedMutex>,
    key: u64,
    timeout_ms: u32,
) -> HRESULT {
    let km = Obj::get(this);
    if km.device.is_removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if km.open.owned_by_caller() {
        return d11_failed!(
            DXGI_ERROR_INVALID_CALL,
            "IDXGIKeyedMutex::AcquireSync({key}, {timeout_ms}): already acquired on this open"
        );
    }
    let st = km.open.acquire(key, timeout_ms);
    if km.device.is_removed() {
        km.open.revoke();
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    match st {
        STATUS_SUCCESS => {
            // Another device or KMT output duplication may have written the backing
            // resource while unowned; reset cached state so subsequent D3D11 work
            // emits a barrier.
            km.core
                .last_gpu_state
                .store(gpu_state::COMMON, std::sync::atomic::Ordering::Release);
            S_OK
        }
        STATUS_ABANDONED_WAIT_0 => WAIT_ABANDONED_HR,
        STATUS_TIMEOUT => WAIT_TIMEOUT_HR,
        STATUS_INVALID_PARAMETER => d11_failed!(
            DXGI_ERROR_INVALID_CALL,
            "IDXGIKeyedMutex::AcquireSync({key}, {timeout_ms}): invalid state"
        ),
        STATUS_NO_MEMORY => E_OUTOFMEMORY,
        other => d11_failed!(
            E_FAIL,
            "IDXGIKeyedMutex::AcquireSync({key}, {timeout_ms}): unexpected NTSTATUS {other:#010x}"
        ),
    }
}

unsafe extern "win64" fn km_release_sync(this: *mut Obj<DxgiKeyedMutex>, key: u64) -> HRESULT {
    let km = Obj::get(this);
    if km.device.is_removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if !km.open.owned_by_caller() {
        return d11_failed!(
            DXGI_ERROR_INVALID_CALL,
            "IDXGIKeyedMutex::ReleaseSync({key}): not currently acquired by this open/thread"
        );
    }
    // Real GPU flush and idle wait outside all keyed-mutex/resource locks so
    // the next acquirer (another D3D11 device or KMT output duplication) observes
    // completed writes.
    km.device.flush_and_wait_idle();
    if km.device.is_removed() {
        km.open.revoke();
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    let st = km.open.release(key);
    match st {
        STATUS_SUCCESS => {
            if km.device.is_removed() {
                DXGI_ERROR_DEVICE_REMOVED
            } else {
                S_OK
            }
        }
        STATUS_ABANDONED_WAIT_0 => {
            d11_failed!(
                DXGI_ERROR_INVALID_CALL,
                "IDXGIKeyedMutex::ReleaseSync({key}): mutex abandoned"
            )
        }
        STATUS_INVALID_PARAMETER => d11_failed!(
            DXGI_ERROR_INVALID_CALL,
            "IDXGIKeyedMutex::ReleaseSync({key}): invalid release state"
        ),
        other => d11_failed!(
            E_FAIL,
            "IDXGIKeyedMutex::ReleaseSync({key}): unexpected NTSTATUS {other:#010x}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d11::D3D11CreateDevice;
    use crate::d3d12::com::thunk_name;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::time::Duration;

    unsafe fn vtbl_slot(obj: *mut c_void, slot: usize) -> usize {
        let vt = std::ptr::read_unaligned(obj as *const *const usize);
        std::ptr::read_unaligned(vt.add(slot))
    }

    #[test]
    fn keyed_mutex_vtable_abi_flags_and_permissions() {
        assert_eq!(IDXGI_KEYED_MUTEX_SLOT_COUNT, 10);
        let vt = DxgiKeyedMutex::class().vtbl;
        unsafe {
            assert_eq!(thunk_name(*vt.add(0)).as_deref(), Some("IDXGIKeyedMutex::QueryInterface"));
            assert_eq!(thunk_name(*vt.add(1)).as_deref(), Some("IDXGIKeyedMutex::AddRef"));
            assert_eq!(thunk_name(*vt.add(2)).as_deref(), Some("IDXGIKeyedMutex::Release"));
            assert_eq!(thunk_name(*vt.add(3)).as_deref(), Some("IDXGIKeyedMutex::SetPrivateData"));
            assert_eq!(
                thunk_name(*vt.add(4)).as_deref(),
                Some("IDXGIKeyedMutex::SetPrivateDataInterface")
            );
            assert_eq!(thunk_name(*vt.add(5)).as_deref(), Some("IDXGIKeyedMutex::GetPrivateData"));
            assert_eq!(thunk_name(*vt.add(6)).as_deref(), Some("IDXGIKeyedMutex::GetParent"));
            assert_eq!(thunk_name(*vt.add(7)).as_deref(), Some("IDXGIKeyedMutex::GetDevice"));
            assert_eq!(thunk_name(*vt.add(8)).as_deref(), Some("IDXGIKeyedMutex::AcquireSync"));
            assert_eq!(thunk_name(*vt.add(9)).as_deref(), Some("IDXGIKeyedMutex::ReleaseSync"));
        }

        // Sharing flag combinations per D3D11 SDK rules.
        assert_eq!(validate_sharing_flags(usage::DEFAULT, 0), Ok(()));
        assert_eq!(validate_sharing_flags(usage::DEFAULT, misc_flag::SHARED), Ok(()));
        assert_eq!(
            validate_sharing_flags(usage::DEFAULT, misc_flag::SHARED | misc_flag::SHARED_NTHANDLE),
            Ok(())
        );
        assert_eq!(
            validate_sharing_flags(usage::DEFAULT, misc_flag::SHARED_KEYEDMUTEX),
            Ok(())
        );
        assert_eq!(
            validate_sharing_flags(
                usage::DEFAULT,
                misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE
            ),
            Ok(())
        );
        assert_eq!(
            validate_sharing_flags(usage::DEFAULT, misc_flag::SHARED_NTHANDLE),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(
                usage::DEFAULT,
                misc_flag::SHARED | misc_flag::SHARED_KEYEDMUTEX
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(
                usage::DEFAULT,
                misc_flag::SHARED | misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(
                usage::IMMUTABLE,
                misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(
                usage::DYNAMIC,
                misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(
                usage::STAGING,
                misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_sharing_flags(usage::STAGING, misc_flag::SHARED_KEYEDMUTEX),
            Ok(())
        );

        // Permission gates for duplication targets and named opens.
        assert!(has_duplication_access(
            dxgi_shared_resource::READ | dxgi_shared_resource::WRITE
        ));
        assert!(has_duplication_access(GENERIC_ALL));
        assert!(has_duplication_access(dxgi_shared_resource::READ | GENERIC_WRITE));
        assert!(!has_duplication_access(dxgi_shared_resource::READ));
        assert!(!has_duplication_access(dxgi_shared_resource::WRITE));
        assert!(!has_duplication_access(0x0010_0000)); // SYNCHRONIZE only
        assert!(!has_duplication_access(0));

        assert!(access_allows(
            dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
            dxgi_shared_resource::READ
        ));
        assert!(!access_allows(
            dxgi_shared_resource::READ,
            dxgi_shared_resource::READ | dxgi_shared_resource::WRITE
        ));
        assert!(access_allows(GENERIC_ALL, dxgi_shared_resource::WRITE));
        assert!(!access_allows(GENERIC_ALL, 2));
        assert!(!access_allows(GENERIC_ALL, dxgi_shared_resource::READ | 2));
        assert!(!access_allows(2, MAXIMUM_ALLOWED));

        // Bogus / non-SharedNtResource handles must never resolve.
        assert!(duplication_target(null_mut()).is_none());
        assert!(duplication_target(0x4000_0004usize as HANDLE).is_none());
        assert!(duplication_target(0x1234_5678usize as HANDLE).is_none());
        let ev = crate::handles::insert(Arc::new(crate::handles::Event::new(false, false, None)));
        assert!(duplication_target(ev).is_none());
        assert!(crate::handles::close(ev));

        // Direct NtShare / LocalKey lifecycle works without GPU: acquire, handoff,
        // timeout, and abandonment when an owning LocalKey drops.
        let share = NtShare::create().expect("NtShare::create");
        let l1 = share.open_local().expect("open_local 1");
        let l2 = share.open_local().expect("open_local 2");
        assert_eq!(l1.acquire(1, 0), STATUS_TIMEOUT);
        assert_eq!(l1.acquire(0, 0), STATUS_SUCCESS);
        assert_eq!(l2.acquire(0, 0), STATUS_TIMEOUT);
        assert_eq!(l1.release(42), STATUS_SUCCESS);
        assert_eq!(l2.acquire(42, 0), STATUS_SUCCESS);
        drop(l2);
        assert_eq!(l1.acquire(42, 0), STATUS_ABANDONED_WAIT_0);
        drop(l1);
        drop(share);
    }

    #[test]
    fn keyed_nt_bgra_producer_duplication_target_sync_flush_and_lifetime() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let (mut dev_a, mut ctx_a, mut dev_b, mut ctx_b) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(
                D3D11CreateDevice(
                    null_mut(),
                    driver_type::HARDWARE,
                    null_mut(),
                    0,
                    levels.as_ptr(),
                    levels.len() as u32,
                    D3D11_SDK_VERSION,
                    &mut dev_a,
                    null_mut(),
                    &mut ctx_a,
                ),
                S_OK
            );
            assert_eq!(
                D3D11CreateDevice(
                    null_mut(),
                    driver_type::HARDWARE,
                    null_mut(),
                    0,
                    levels.as_ptr(),
                    levels.len() as u32,
                    D3D11_SDK_VERSION,
                    &mut dev_b,
                    null_mut(),
                    &mut ctx_b,
                ),
                S_OK
            );

            let create_buf_a: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D11_BUFFER_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_a, 3));
            let create_tex1d_a: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D11_TEXTURE1D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_a, 4));
            let create_tex2d_a: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D11_TEXTURE2D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_a, 5));
            let create_tex3d_a: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D11_TEXTURE3D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_a, 6));
            let create_rtv_a: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_a, 9));
            let create_tex2d_b: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D11_TEXTURE2D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_b, 5));
            let open_shared_b: unsafe extern "win64" fn(
                *mut c_void,
                HANDLE,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_b, 28));
            let open_shared1_b: unsafe extern "win64" fn(
                *mut c_void,
                HANDLE,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_b, 48));
            let open_shared_name_b: unsafe extern "win64" fn(
                *mut c_void,
                LPCWSTR,
                u32,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev_b, 49));
            let clear_rtv_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
                std::mem::transmute(vtbl_slot(ctx_a, 50));
            let copy_res_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
                std::mem::transmute(vtbl_slot(ctx_b, 47));
            let map_b: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                u32,
                u32,
                u32,
                *mut D3D11_MAPPED_SUBRESOURCE,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(ctx_b, 14));
            let unmap_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(vtbl_slot(ctx_b, 15));

            let bgra_keyed_nt = D3D11_TEXTURE2D_DESC {
                Width: 4,
                Height: 4,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: usage::DEFAULT,
                BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
                CPUAccessFlags: 0,
                MiscFlags: misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE,
            };

            // Invalid flag combination rejected at creation.
            let bad_td = D3D11_TEXTURE2D_DESC {
                MiscFlags: misc_flag::SHARED | misc_flag::SHARED_KEYEDMUTEX,
                ..bgra_keyed_nt
            };
            let mut bad_tex = null_mut();
            assert_eq!(create_tex2d_a(dev_a, &bad_td, null(), &mut bad_tex), E_INVALIDARG);
            assert!(bad_tex.is_null());

            // Create valid keyed NT BGRA Texture2D.
            let mut tex_a = null_mut();
            assert_eq!(create_tex2d_a(dev_a, &bgra_keyed_nt, null(), &mut tex_a), S_OK);
            let core_a = super::super::resource_from_ptr(tex_a).unwrap();
            let weak_core = Arc::downgrade(&core_a);
            drop(core_a);

            // COM identity across tex_a, IDXGIKeyedMutex, IDXGIResource1, IDXGISurface2.
            let (mut km_a, mut res1_a, mut surf_a) = (null_mut(), null_mut(), null_mut());
            assert_eq!(com_query(tex_a, &IID_IDXGIKeyedMutex, &mut km_a), S_OK);
            assert_eq!(com_query(tex_a, &IID_IDXGIResource1, &mut res1_a), S_OK);
            assert_eq!(com_query(tex_a, &IID_IDXGISurface2, &mut surf_a), S_OK);

            let (mut unk_tex, mut unk_km, mut unk_res, mut unk_surf) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(com_query(tex_a, &IID_IUnknown, &mut unk_tex), S_OK);
            assert_eq!(com_query(km_a, &IID_IUnknown, &mut unk_km), S_OK);
            assert_eq!(com_query(res1_a, &IID_IUnknown, &mut unk_res), S_OK);
            assert_eq!(com_query(surf_a, &IID_IUnknown, &mut unk_surf), S_OK);
            assert_eq!(unk_tex, tex_a);
            assert_eq!(unk_km, unk_tex);
            assert_eq!(unk_res, unk_tex);
            assert_eq!(unk_surf, unk_tex);
            com_release(unk_tex);
            com_release(unk_km);
            com_release(unk_res);
            com_release(unk_surf);

            // Symmetrical QI from IDXGISurface2 and IDXGIResource1 to IDXGIKeyedMutex.
            let (mut km_from_surf, mut km_from_res, mut tex_from_km) =
                (null_mut(), null_mut(), null_mut());
            assert_eq!(com_query(surf_a, &IID_IDXGIKeyedMutex, &mut km_from_surf), S_OK);
            assert_eq!(com_query(res1_a, &IID_IDXGIKeyedMutex, &mut km_from_res), S_OK);
            assert_eq!(com_query(km_a, &IID_ID3D11Texture2D, &mut tex_from_km), S_OK);
            assert_eq!(tex_from_km, tex_a);
            com_release(km_from_surf);
            com_release(km_from_res);
            com_release(tex_from_km);
            com_release(surf_a);

            // Private data shared across tex_a and km_a; invalid pointers rejected.
            let set_pd_km: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                u32,
                *const c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(km_a, 3));
            let get_pd_km: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut u32,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(km_a, 5));
            let pd_guid = guid("12345678-1234-1234-1234-123456789abc");
            let pd_val = 0x55aa_1122u32;
            assert_eq!(
                set_pd_km(km_a, &pd_guid, 4, (&pd_val as *const u32).cast()),
                S_OK
            );
            let mut pd_out = 0u32;
            let mut pd_sz = 4u32;
            assert_eq!(
                get_pd_km(km_a, &pd_guid, &mut pd_sz, (&mut pd_out as *mut u32).cast()),
                S_OK
            );
            assert_eq!((pd_sz, pd_out), (4, pd_val));
            assert_eq!(set_pd_km(km_a, null(), 4, (&pd_val as *const u32).cast()), E_INVALIDARG);
            assert_eq!(get_pd_km(km_a, &pd_guid, null_mut(), null_mut()), E_INVALIDARG);

            // IDXGIKeyedMutex::GetDevice returns dev_a.
            let km_get_dev: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(km_a, 7));
            let mut got_dev = null_mut();
            assert_eq!(km_get_dev(km_a, &IID_ID3D11Device, &mut got_dev), S_OK);
            assert_eq!(got_dev, dev_a);
            com_release(got_dev);

            // Checked spans reject executable-page output pointers without writing.
            let qi_km: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(km_a, 0));
            let exec_ptr = km_qi as *const () as usize;
            assert_eq!(
                qi_km(km_a, &IID_IUnknown, exec_ptr as *mut *mut c_void),
                E_POINTER
            );

            // CreateSharedHandle: legacy GetSharedHandle rejected; named NT handle works.
            let get_shared_h: unsafe extern "win64" fn(*mut c_void, *mut HANDLE) -> HRESULT =
                std::mem::transmute(vtbl_slot(res1_a, 8));
            let create_shared_h: unsafe extern "win64" fn(
                *mut c_void,
                *const c_void,
                u32,
                LPCWSTR,
                *mut HANDLE,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(res1_a, 13));
            assert_eq!(
                create_shared_h(
                    res1_a,
                    null(),
                    GENERIC_ALL,
                    null(),
                    exec_ptr as *mut HANDLE,
                ),
                E_INVALIDARG
            );
            let mut bad_h: HANDLE = null_mut();
            assert_eq!(get_shared_h(res1_a, &mut bad_h), E_INVALIDARG);
            // Invalid SECURITY_ATTRIBUTES (wrong nLength) rejected.
            let bad_sa = [16u32, 0, 0, 0, 1, 0];
            assert_eq!(
                create_shared_h(
                    res1_a,
                    bad_sa.as_ptr().cast(),
                    dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                    null(),
                    &mut bad_h,
                ),
                E_INVALIDARG
            );

            let valid_sa = [24u32, 0, 0, 0, 1, 0]; // nLength=24, bInheritHandle=TRUE
            let name_w = crate::strings::to_wide_z("Global\\Keyed383_Dupl_Target");
            let name_lower_w = crate::strings::to_wide_z("global\\keyed383_dupl_target");
            let mut h_nt: HANDLE = null_mut();
            assert_eq!(
                create_shared_h(
                    res1_a,
                    valid_sa.as_ptr().cast(),
                    dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                    name_w.as_ptr(),
                    &mut h_nt,
                ),
                S_OK
            );
            assert!(!h_nt.is_null());
            assert_eq!(
                crate::handles::get_flags(h_nt),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            // Duplicate live name rejected with DXGI_ERROR_NAME_ALREADY_EXISTS.
            assert_eq!(
                create_shared_h(
                    res1_a,
                    null(),
                    dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                    name_lower_w.as_ptr(),
                    &mut bad_h,
                ),
                DXGI_ERROR_NAME_ALREADY_EXISTS
            );

            // duplication_target resolves valid handle and survives DuplicateHandle.
            let (dt_core, dt_share) = duplication_target(h_nt).expect("valid duplication target");
            assert!(Arc::ptr_eq(&dt_core, &weak_core.upgrade().unwrap()));
            let h_dup = crate::handles::duplicate(h_nt).expect("duplicate NT handle");
            let (dup_core, dup_share) =
                duplication_target(h_dup).expect("duplicated target must remain valid");
            assert!(Arc::ptr_eq(&dt_core, &dup_core));
            assert!(Arc::ptr_eq(&dt_share, &dup_share));
            drop(dup_core);
            drop(dup_share);

            // Read-only and write-only NT handles on the same keyed BGRA texture are rejected.
            let (mut h_ro, mut h_wo): (HANDLE, HANDLE) = (null_mut(), null_mut());
            assert_eq!(
                create_shared_h(res1_a, null(), dxgi_shared_resource::READ, null(), &mut h_ro),
                S_OK
            );
            assert_eq!(
                create_shared_h(res1_a, null(), dxgi_shared_resource::WRITE, null(), &mut h_wo),
                S_OK
            );
            assert!(duplication_target(h_ro).is_none());
            assert!(duplication_target(h_wo).is_none());
            assert!(crate::handles::close(h_ro));
            assert!(crate::handles::close(h_wo));

            // Named read-only handle denies READ|WRITE open with E_ACCESSDENIED.
            let ro_name = crate::strings::to_wide_z("Global\\Keyed383_RO_Only");
            let mut h_ro_named: HANDLE = null_mut();
            assert_eq!(
                create_shared_h(
                    res1_a,
                    null(),
                    dxgi_shared_resource::READ,
                    ro_name.as_ptr(),
                    &mut h_ro_named,
                ),
                S_OK
            );
            let mut denied_out = null_mut();
            assert_eq!(
                open_shared_name_b(
                    dev_b,
                    ro_name.as_ptr(),
                    dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                    &IID_ID3D11Texture2D,
                    &mut denied_out,
                ),
                E_ACCESSDENIED
            );
            assert!(crate::handles::close(h_ro_named));

            // Negative duplication_target matrix: non-keyed, legacy keyed, bad formats,
            // multi-mip, array, MSAA, non-Texture2D.
            let check_rejected_tex2d = |td: D3D11_TEXTURE2D_DESC, nt_handle: bool| {
                let mut t = null_mut();
                assert_eq!(create_tex2d_a(dev_a, &td, null(), &mut t), S_OK);
                let mut r1 = null_mut();
                assert_eq!(com_query(t, &IID_IDXGIResource1, &mut r1), S_OK);
                let mut h: HANDLE = null_mut();
                if nt_handle {
                    assert_eq!(
                        create_shared_h(
                            r1,
                            null(),
                            dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                            null(),
                            &mut h,
                        ),
                        S_OK
                    );
                    assert!(duplication_target(h).is_none());
                    assert!(crate::handles::close(h));
                } else {
                    assert_eq!(get_shared_h(r1, &mut h), S_OK);
                    assert!(duplication_target(h).is_none());
                }
                com_release(r1);
                com_release(t);
            };
            // Non-keyed SHARED|SHARED_NTHANDLE BGRA: QI(IDXGIKeyedMutex) == E_NOINTERFACE & rejected as target.
            {
                let non_keyed_td = D3D11_TEXTURE2D_DESC {
                    MiscFlags: misc_flag::SHARED | misc_flag::SHARED_NTHANDLE,
                    ..bgra_keyed_nt
                };
                let mut nk = null_mut();
                assert_eq!(create_tex2d_a(dev_a, &non_keyed_td, null(), &mut nk), S_OK);
                let mut no_km = null_mut();
                assert_eq!(com_query(nk, &IID_IDXGIKeyedMutex, &mut no_km), E_NOINTERFACE);
                com_release(nk);
                check_rejected_tex2d(non_keyed_td, true);
            }
            // Legacy keyed (no SHARED_NTHANDLE).
            check_rejected_tex2d(
                D3D11_TEXTURE2D_DESC {
                    MiscFlags: misc_flag::SHARED_KEYEDMUTEX,
                    ..bgra_keyed_nt
                },
                false,
            );
            // Unsupported formats: RGBA8 (28), BGRX8 (88), BGRA8_TYPELESS (90), BGRA8_SRGB (91), RGBA16F (10).
            for fmt in [28u32, 88, 90, 91, 10] {
                check_rejected_tex2d(
                    D3D11_TEXTURE2D_DESC {
                        Format: fmt,
                        ..bgra_keyed_nt
                    },
                    true,
                );
            }
            // Multi-mip, texture array, multisampled.
            check_rejected_tex2d(
                D3D11_TEXTURE2D_DESC {
                    MipLevels: 2,
                    ..bgra_keyed_nt
                },
                true,
            );
            check_rejected_tex2d(
                D3D11_TEXTURE2D_DESC {
                    ArraySize: 2,
                    ..bgra_keyed_nt
                },
                true,
            );
            check_rejected_tex2d(
                D3D11_TEXTURE2D_DESC {
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 4, Quality: 0 },
                    ..bgra_keyed_nt
                },
                true,
            );
            // Keyed NT Buffer, Texture1D, Texture3D must also be rejected.
            {
                let bdesc = D3D11_BUFFER_DESC {
                    ByteWidth: 64,
                    Usage: usage::DEFAULT,
                    BindFlags: bind_flag::SHADER_RESOURCE,
                    CPUAccessFlags: 0,
                    MiscFlags: misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE,
                    StructureByteStride: 0,
                };
                let mut b = null_mut();
                assert_eq!(create_buf_a(dev_a, &bdesc, null(), &mut b), S_OK);
                let mut r1 = null_mut();
                assert_eq!(com_query(b, &IID_IDXGIResource1, &mut r1), S_OK);
                let mut hb = null_mut();
                assert_eq!(create_shared_h(r1, null(), GENERIC_ALL, null(), &mut hb), S_OK);
                assert!(duplication_target(hb).is_none());
                assert!(crate::handles::close(hb));
                com_release(r1);
                com_release(b);

                let t1desc = D3D11_TEXTURE1D_DESC {
                    Width: 4,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    Usage: usage::DEFAULT,
                    BindFlags: bind_flag::SHADER_RESOURCE,
                    CPUAccessFlags: 0,
                    MiscFlags: misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE,
                };
                let mut t1 = null_mut();
                assert_eq!(create_tex1d_a(dev_a, &t1desc, null(), &mut t1), S_OK);
                let mut r1 = null_mut();
                assert_eq!(com_query(t1, &IID_IDXGIResource1, &mut r1), S_OK);
                let mut h1 = null_mut();
                assert_eq!(create_shared_h(r1, null(), GENERIC_ALL, null(), &mut h1), S_OK);
                assert!(duplication_target(h1).is_none());
                assert!(crate::handles::close(h1));
                com_release(r1);
                com_release(t1);

                let t3desc = D3D11_TEXTURE3D_DESC {
                    Width: 4,
                    Height: 4,
                    Depth: 2,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    Usage: usage::DEFAULT,
                    BindFlags: bind_flag::SHADER_RESOURCE,
                    CPUAccessFlags: 0,
                    MiscFlags: misc_flag::SHARED_KEYEDMUTEX | misc_flag::SHARED_NTHANDLE,
                };
                let mut t3 = null_mut();
                assert_eq!(create_tex3d_a(dev_a, &t3desc, null(), &mut t3), S_OK);
                let mut r1 = null_mut();
                assert_eq!(com_query(t3, &IID_IDXGIResource1, &mut r1), S_OK);
                let mut h3 = null_mut();
                assert_eq!(create_shared_h(r1, null(), GENERIC_ALL, null(), &mut h3), S_OK);
                assert!(duplication_target(h3).is_none());
                assert!(crate::handles::close(h3));
                com_release(r1);
                com_release(t3);
            }

            // --- Real IDXGIKeyedMutex acquire/release, tear-off survival, GPU flush & KMT handoff ---
            let acquire_fn: unsafe extern "win64" fn(*mut c_void, u64, u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(km_a, 8));
            let release_fn: unsafe extern "win64" fn(*mut c_void, u64) -> HRESULT =
                std::mem::transmute(vtbl_slot(km_a, 9));

            // Open a distinct COM wrapper on dev_b via OpenSharedResource1.
            let mut tex_b = null_mut();
            assert_eq!(open_shared1_b(dev_b, h_nt, &IID_ID3D11Texture2D, &mut tex_b), S_OK);
            let mut km_b = null_mut();
            assert_eq!(com_query(tex_b, &IID_IDXGIKeyedMutex, &mut km_b), S_OK);

            // Reject legacy open on NT handle.
            let mut wrong_open = null_mut();
            assert_eq!(open_shared_b(dev_b, h_nt, &IID_ID3D11Texture2D, &mut wrong_open), E_HANDLE);

            // Unacquired ReleaseSync -> DXGI_ERROR_INVALID_CALL; wrong key -> WAIT_TIMEOUT.
            assert_eq!(release_fn(km_a, 0), DXGI_ERROR_INVALID_CALL);
            assert_eq!(acquire_fn(km_a, 1, 0), WAIT_TIMEOUT_HR);
            assert_eq!(acquire_fn(km_a, 0, 0), S_OK);
            // Re-entrant acquire on same COM open -> DXGI_ERROR_INVALID_CALL.
            assert_eq!(acquire_fn(km_a, 0, 0), DXGI_ERROR_INVALID_CALL);

            // Drop tear-off km_a and re-query from tex_a: same local open must survive!
            com_release(km_a);
            km_a = null_mut();
            assert_eq!(com_query(tex_a, &IID_IDXGIKeyedMutex, &mut km_a), S_OK);
            assert_eq!(acquire_fn(km_a, 0, 0), DXGI_ERROR_INVALID_CALL);

            // Distinct COM open on the same thread cannot acquire or steal ReleaseSync.
            assert_eq!(acquire_fn(km_b, 0, 0), WAIT_TIMEOUT_HR);
            assert_eq!(release_fn(km_b, 0), DXGI_ERROR_INVALID_CALL);

            // Clear BGRA RTV on dev_a WITHOUT explicit Context::Flush; ReleaseSync must flush GPU.
            let mut rtv_a = null_mut();
            assert_eq!(create_rtv_a(dev_a, tex_a, null(), &mut rtv_a), S_OK);
            // RGBA=(1.0, 0.0, 0.0, 1.0) in B8G8R8A8_UNORM => bytes [B=0, G=0, R=0xFF, A=0xFF] => 0xFFFF_0000.
            let red = [1.0f32, 0.0, 0.0, 1.0];
            clear_rtv_a(ctx_a, rtv_a, &red);
            assert_eq!(release_fn(km_a, 1), S_OK);

            // Guest KMT consumer opens its own LocalKey from dt_share and hands off 1 -> 2.
            let kmt_local = dt_share.open_local().expect("KMT consumer local key");
            assert_eq!(kmt_local.acquire(1, 0), STATUS_SUCCESS);
            assert_eq!(acquire_fn(km_b, 1, 0), WAIT_TIMEOUT_HR);
            assert_eq!(kmt_local.release(2), STATUS_SUCCESS);
            drop(kmt_local);

            // Cross-thread acquire on km_b waiting for key 5 woken by km_a releasing 5.
            assert_eq!(acquire_fn(km_a, 2, 0), S_OK);
            let km_b_addr = km_b as usize;
            let (tx, rx) = mpsc::channel();
            let waiter = std::thread::spawn(move || {
                tx.send(()).unwrap();
                let hr = acquire_fn(km_b_addr as *mut c_void, 5, 5_000);
                let rel = if hr == S_OK {
                    release_fn(km_b_addr as *mut c_void, 6)
                } else {
                    hr
                };
                (hr, rel)
            });
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(release_fn(km_a, 5), S_OK);
            assert_eq!(waiter.join().unwrap(), (S_OK, S_OK));

            // Read back flushed BGRA pixels on dev_b via staging texture.
            assert_eq!(acquire_fn(km_b, 6, 0), S_OK);
            let stg_td = D3D11_TEXTURE2D_DESC {
                Usage: usage::STAGING,
                BindFlags: 0,
                CPUAccessFlags: cpu_access::READ,
                MiscFlags: 0,
                ..bgra_keyed_nt
            };
            let mut stg_b = null_mut();
            assert_eq!(create_tex2d_b(dev_b, &stg_td, null(), &mut stg_b), S_OK);
            copy_res_b(ctx_b, stg_b, tex_b);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE {
                pData: null_mut(),
                RowPitch: 0,
                DepthPitch: 0,
            };
            assert_eq!(map_b(ctx_b, stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
            assert_eq!(
                std::ptr::read_unaligned(mapped.pData as *const u32),
                0xFFFF_0000,
                "dev_b must see flushed BGRA red pixel from dev_a"
            );
            unmap_b(ctx_b, stg_b, 0);
            assert_eq!(release_fn(km_b, 7), S_OK);
            com_release(stg_b);

            // Direct OpenSharedResource1(&IID_IDXGIKeyedMutex): dropping while holding abandons mutex.
            let mut km_c = null_mut();
            assert_eq!(open_shared1_b(dev_b, h_nt, &IID_IDXGIKeyedMutex, &mut km_c), S_OK);
            assert_eq!(acquire_fn(km_c, 7, 0), S_OK);
            com_release(km_c);
            assert_eq!(acquire_fn(km_b, 7, 0), WAIT_ABANDONED_HR);
            assert_eq!(release_fn(km_b, 8), DXGI_ERROR_INVALID_CALL);

            // Close original handle: h_dup stays valid; closing h_dup invalidates target and name.
            drop(dt_core);
            drop(dt_share);
            assert!(crate::handles::close(h_nt));
            assert!(duplication_target(h_nt).is_none());
            assert!(duplication_target(h_dup).is_some());
            assert!(crate::handles::close(h_dup));
            assert!(duplication_target(h_dup).is_none());

            // Recreating the same name succeeds after all previous handles closed.
            let mut h_recreated: HANDLE = null_mut();
            assert_eq!(
                create_shared_h(
                    res1_a,
                    null(),
                    GENERIC_ALL,
                    name_w.as_ptr(),
                    &mut h_recreated,
                ),
                S_OK
            );
            assert!(duplication_target(h_recreated).is_some());

            // Device removal invalidates duplication_target and keyed mutex calls.
            if let Some(c) = weak_core.upgrade() {
                let share = NtShare::create().unwrap();
                let held = Arc::new(share.open_local().unwrap());
                c.device.track_keyed_open(&held).unwrap();
                let peer = share.open_local().unwrap();
                assert_eq!(held.acquire(0, 0), STATUS_SUCCESS);
                c.device.mark_removed(DXGI_ERROR_DEVICE_REMOVED);
                assert_eq!(peer.acquire(0, 0), STATUS_ABANDONED_WAIT_0);
            }
            assert!(duplication_target(h_recreated).is_none());
            assert_eq!(acquire_fn(km_a, 0, 0), DXGI_ERROR_DEVICE_REMOVED);
            assert_eq!(release_fn(km_a, 0), DXGI_ERROR_DEVICE_REMOVED);

            assert!(crate::handles::close(h_recreated));
            assert!(duplication_target(h_recreated).is_none());

            // Release all COM objects and verify ResourceCore drops cleanly (no cycles).
            com_release(rtv_a);
            com_release(km_a);
            com_release(res1_a);
            com_release(tex_a);
            com_release(km_b);
            com_release(tex_b);
            assert!(weak_core.upgrade().is_none(), "ResourceCore leaked / reference cycle detected");

            com_release(ctx_a);
            com_release(dev_a);
            com_release(ctx_b);
            com_release(dev_b);
        }
    }
}
