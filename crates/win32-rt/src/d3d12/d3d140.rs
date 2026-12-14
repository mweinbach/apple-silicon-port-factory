//! Direct3D 12 layered device registration, sizing, and creation entry points
//! for `d3d12.dll`: `D3D12CoreRegisterLayers`, `D3D12CoreGetLayeredDeviceSize`,
//! and `D3D12CoreCreateLayeredDevice`.
//!
//! Static x64 ABI and dispatch behavior verified against retail Windows 11 x64:
//! - `d3d12.dll` `10.0.22621.1485` (SHA-256
//!   `8ec972374ae369e28f574677943abb08b0a1e1b08c8fc51844753cf703ab8aee`,
//!   `d3d12.pdb` `D573B4A075EFE7D69A1FD91821BD0E961`, SHA-256
//!   `fa97aa77942f951d0e8d325d2c18bb434cb7c417e9941a440a42ac237aa9a0fc`):
//!   - `D3D12CoreCreateLayeredDevice` (ord `104`, RVA `0x109d0`) forwards 5 args
//!     to `d3d12core.dll!D3D12CoreCreateLayeredDevice`
//!   - `D3D12CoreGetLayeredDeviceSize` (ord `105`, RVA `0x10a40`) forwards 2 args
//!     to `d3d12core.dll!D3D12CoreGetLayeredDeviceSize`
//!   - `D3D12CoreRegisterLayers` (ord `106`, RVA `0x10a90`) forwards 2 args to
//!     `d3d12core.dll!D3D12CoreRegisterLayers`
//!   - Built-in outermost registration at RVA `0x15108` (`layer_id = 0x0`,
//!     `NOutermost::CDevice` size `0x80` at RVA `0x10407`; outermost
//!     `D3D12CreateLayeredDevice` at RVA `0x1dd0` rejects non-zero
//!     `layer_memory`/`layer_memory_size` or non-null `pOuter` with
//!     `E_INVALIDARG` at RVAs `0x1e4d..0x1e65`)
//! - `d3d12core.dll` `10.0.22621.608` (SHA-256
//!   `2cdbc895b51157be4114cc0642f564a1d563f006dbef3822c5b9981dc69a81fe`,
//!   `d3d12core.pdb` `2D7ED6C5A6C644693872340E2987D0D41`, SHA-256
//!   `2a90ca5889e0458621552055efc214530b4d6b7e1ac5dcd39edbc812e652322c`):
//!   - `D3D12CoreCreateLayeredDevice` (RVA `0x214f0`),
//!     `D3D12CoreGetLayeredDeviceSize` (RVA `0x21650`),
//!     `D3D12CoreRegisterLayers` (RVA `0x21760`)
//!   - Built-in registrations at RVA `0x149e20`: `NDXGI::CDevice` (`0x40`,
//!     size `0x540` at RVA `0x13379`) and `CDevice` (`0xFFFFFFFF`, base size
//!     `0x1880` aligned to 16 at RVA `0x13340`)
//!   - `D3D12CoreCreateDevice` (RVA `0x20854`, args setup RVAs `0x212da..0x21334`)
//!     verifying 48-byte (`0x30`) `SD3D12LayeredDeviceCreationArgs` and 32-byte
//!     (`0x20`) `TD3D12LayerRegistration`
//! - Cross-checked unchanged ABI on Windows 11 `10.0.26100.1` (`d3d12.dll`
//!   SHA-256 `64050adefd36d4844591b0ec09117af8a75c3662d45d1f9b5533507e70fccb58`
//!   ords `103`/`104`/`105`, `d3d12core.dll` SHA-256
//!   `a5410f950ee2748130c7e5dcd1f026588745878e909188949608e7b9047740ed` RVAs
//!   `0x5c480`/`0x5a330`/`0x5c600`).
//!
//! Built-in D3D12 core layers (`[0x0, 0x40, 0xFFFFFFFF]` at fixed slots
//! `[0, 1, 2]`) create genuine Metal 4–backed `ID3D12Device` objects via
//! `super::device::create_device`. Custom layers registered via
//! `D3D12CoreRegisterLayers` occupy bounded slots `3..3 + MAX_CUSTOM_LAYERS`
//! and may wrap the built-in chain via validated Win64 callbacks.

use super::com::{self, ComClass, DXGI_ERROR_UNSUPPORTED};
use super::{device, register_names};
use crate::com::Guid;
use crate::kernel32::memory::inaccessible;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

/// Required byte size of `SD3D12LayeredDeviceCreationArgs` (`0x30` bytes,
/// verified at `d3d12core.dll` RVAs `0x21538` and `0x21662`).
pub const CREATION_ARGS_SIZE: usize = 0x30;

/// Byte size of `TD3D12LayerRegistration` / `D3D12_LAYER_REGISTRATION` (`0x20`
/// bytes, verified via `shlq $0x5` at `d3d12core.dll` RVAs `0x215a5`,
/// `0x216cc`, and `0x217a5`).
pub const LAYER_REGISTRATION_SIZE: usize = 0x20;

/// Error sentinel returned by `D3D12CoreGetLayeredDeviceSize` on validation or
/// callback failure (`or rax, -1` at `d3d12core.dll` RVA `0x2173b` and
/// `d3d12.dll` RVA `0x1041c`).
pub const LAYERED_SIZE_ERROR: usize = usize::MAX;

/// Built-in layer IDs from retail `d3d12.dll` (`0x15108`) and `d3d12core.dll`
/// (`0x149e20`).
pub const LAYER_ID_OUTERMOST: u32 = 0x0000_0000;
pub const LAYER_ID_DXGI: u32 = 0x0000_0040;
pub const LAYER_ID_CORE: u32 = 0xFFFF_FFFF;

/// Fixed 0-based indices for the 3 built-in core D3D12 layers.
pub const BUILTIN_INDEX_OUTERMOST: u32 = 0;
pub const BUILTIN_INDEX_DXGI: u32 = 1;
pub const BUILTIN_INDEX_CORE: u32 = 2;
const BUILTIN_LAYER_COUNT: usize = 3;

/// Per-layer byte sizes verified in retail `d3d12.dll` (`0x10407`) and
/// `d3d12core.dll` (`0x13379`, `0x13340`):
/// - `NOutermost::CDevice`: `0x80`
/// - `NDXGI::CDevice`: `0x540`
/// - `CDevice` (innermost D3D12 core, 16-byte aligned): `0x1880`
pub const OUTERMOST_LAYER_SIZE: usize = 0x80;
pub const DXGI_LAYER_SIZE: usize = 0x540;
pub const CORE_LAYER_SIZE: usize = 0x1880;

/// Default D3D12 feature level when `LayeredDeviceCreationArgs::feature_level`
/// is zero (`D3D_FEATURE_LEVEL_11_0`).
const D3D_FEATURE_LEVEL_11_0: u32 = 0xB000;

/// Maximum number of unique custom layers accepted by `D3D12CoreRegisterLayers`.
pub const MAX_CUSTOM_LAYERS: usize = 64;

/// Maximum nested layer-dispatch recursion depth per thread.
const MAX_LAYER_DEPTH: usize = 16;

/// 32-byte (`0x20`) `TD3D12LayerRegistration` / `D3D12_LAYER_REGISTRATION`
/// passed to `D3D12CoreRegisterLayers`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3d12LayerRegistration {
    /// Layer identifier (sorted ascending in retail; `0x0`, `0x40`, `0xFFFFFFFF`
    /// are reserved for built-in core layers).
    pub layer_id: u32,
    /// Alignment padding (participates in 32-byte equality deduplication).
    pub reserved: u32,
    /// `HRESULT (WINAPI *)(UINT layer_id, SIZE_T *num_layers, UINT *layers)`.
    pub pfn_get_dependent_layers: usize,
    /// `SIZE_T (WINAPI *)(UINT layer_id, const void *args, SIZE_T size)`.
    pub pfn_get_layered_device_size: usize,
    /// `HRESULT (WINAPI *)(UINT layer_id, const void *args, SIZE_T size,
    /// ID3D12LayeredDevice *outer, REFIID riid, void **out_device)`.
    pub pfn_create_layered_device: usize,
}
const _: () = assert!(std::mem::size_of::<D3d12LayerRegistration>() == LAYER_REGISTRATION_SIZE);

/// 48-byte (`0x30`) `SD3D12LayeredDeviceCreationArgs` passed to
/// `D3D12CoreGetLayeredDeviceSize` and `D3D12CoreCreateLayeredDevice`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LayeredDeviceCreationArgs {
    /// Pre-allocated layer memory block (`0` on outermost entry).
    pub layer_memory: usize,
    /// Remaining byte length of `layer_memory` (`0` on outermost entry).
    pub layer_memory_size: usize,
    /// Pointer to `u32` layer ID array (advanced by `+4` per hop).
    pub layer_ids: usize,
    /// Pointer to `u32` registered-layer index array (advanced by `+4` per hop).
    pub layer_indices: usize,
    /// Packed D3D12 DDI interface and build version (`(Interface << 32) | Build`).
    pub ddi_version: u64,
    /// Requested `D3D_FEATURE_LEVEL` (`0` defaults to `D3D_FEATURE_LEVEL_11_0`).
    pub feature_level: u32,
    /// Structure tail padding.
    pub reserved: u32,
}
const _: () = assert!(std::mem::size_of::<LayeredDeviceCreationArgs>() == CREATION_ARGS_SIZE);

#[derive(Clone, Copy)]
enum LayerEntry {
    BuiltinOutermost,
    BuiltinDxgi,
    BuiltinCore,
    Custom(D3d12LayerRegistration),
}

struct LayerRegistry {
    custom: Vec<D3d12LayerRegistration>,
}

static REGISTRY: Mutex<LayerRegistry> = Mutex::new(LayerRegistry { custom: Vec::new() });

thread_local! {
    static DISPATCH_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    fn enter() -> Option<Self> {
        DISPATCH_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_LAYER_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(DepthGuard)
            }
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        DISPATCH_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

#[inline]
fn is_builtin_layer_id(id: u32) -> bool {
    matches!(id, LAYER_ID_OUTERMOST | LAYER_ID_DXGI | LAYER_ID_CORE)
}

#[inline]
fn resolve_feature_level(raw: u32) -> Result<u32, HRESULT> {
    match raw {
        0 => Ok(D3D_FEATURE_LEVEL_11_0),
        0xB000 | 0xB100 | 0xC000 | 0xC100 => Ok(raw),
        0x9100 | 0x9200 | 0x9300 | 0xA000 | 0xA100 | 0xC200 => Err(DXGI_ERROR_UNSUPPORTED),
        _ => Err(E_INVALIDARG),
    }
}

#[inline]
unsafe fn read_u32_checked(addr: usize) -> Option<u32> {
    if addr == 0 || inaccessible(addr, std::mem::size_of::<u32>(), false).is_some() {
        return None;
    }
    Some((addr as *const u32).read_unaligned())
}

#[inline]
fn is_readable_code_ptr(addr: usize) -> bool {
    crate::kernel32::threadpool::valid_callback(addr)
}

unsafe fn read_args_step(
    p: *const c_void,
    size: usize,
) -> Option<(LayeredDeviceCreationArgs, u32, u32, LayeredDeviceCreationArgs)> {
    if size != CREATION_ARGS_SIZE
        || p.is_null()
        || inaccessible(p as usize, CREATION_ARGS_SIZE, false).is_some()
    {
        return None;
    }
    let args = p.cast::<LayeredDeviceCreationArgs>().read_unaligned();
    let layer_id = read_u32_checked(args.layer_ids)?;
    let layer_index = read_u32_checked(args.layer_indices)?;
    let next_ids = args.layer_ids.checked_add(std::mem::size_of::<u32>())?;
    let next_indices = args.layer_indices.checked_add(std::mem::size_of::<u32>())?;
    let next_args = LayeredDeviceCreationArgs {
        layer_ids: next_ids,
        layer_indices: next_indices,
        ..args
    };
    Some((args, layer_id, layer_index, next_args))
}

fn lookup_layer(index: u32) -> Option<LayerEntry> {
    match index {
        BUILTIN_INDEX_OUTERMOST => Some(LayerEntry::BuiltinOutermost),
        BUILTIN_INDEX_DXGI => Some(LayerEntry::BuiltinDxgi),
        BUILTIN_INDEX_CORE => Some(LayerEntry::BuiltinCore),
        n => {
            let slot = (n as usize).checked_sub(BUILTIN_LAYER_COUNT)?;
            let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
            reg.custom.get(slot).copied().map(LayerEntry::Custom)
        }
    }
}

unsafe fn validate_builtin_inner_chain(next_args: &LayeredDeviceCreationArgs) -> bool {
    let Some(dxgi_id) = read_u32_checked(next_args.layer_ids) else {
        return false;
    };
    let Some(dxgi_idx) = read_u32_checked(next_args.layer_indices) else {
        return false;
    };
    if dxgi_id != LAYER_ID_DXGI || dxgi_idx != BUILTIN_INDEX_DXGI {
        return false;
    }
    let Some(core_ids_ptr) = next_args.layer_ids.checked_add(std::mem::size_of::<u32>()) else {
        return false;
    };
    let Some(core_idx_ptr) = next_args.layer_indices.checked_add(std::mem::size_of::<u32>())
    else {
        return false;
    };
    let Some(core_id) = read_u32_checked(core_ids_ptr) else {
        return false;
    };
    let Some(core_idx) = read_u32_checked(core_idx_ptr) else {
        return false;
    };
    core_id == LAYER_ID_CORE && core_idx == BUILTIN_INDEX_CORE
}

/// Release `obj` directly if and only if pointer identity matches our live
/// runtime-owned `Obj<device::Device>` singleton pinned under `CREATE_LOCK`.
///
/// Never reads guest memory or trusts a caller-supplied vtable, so forged
/// guest objects with a copied `Device` vtable are guaranteed to return `false`.
unsafe fn try_release_runtime_device(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return true;
    }
    let live = device::acquire_device();
    if live.is_null() {
        return false;
    }
    if live.cast::<c_void>() == obj {
        // Release the temporary pin acquired above, then release the reference
        // owned by `obj` through our direct host release path.
        com::release::<device::Device>(live);
        com::release::<device::Device>(live);
        return true;
    }
    com::release::<device::Device>(live);
    false
}

/// Safely invoke `IUnknown::Release` on a potentially guest-supplied COM
/// pointer when the caller's output slot is no longer writable.
///
/// Runtime-owned Metal 4 `ID3D12Device` instances are verified by private
/// singleton identity and released directly without touching any vtable.
/// Guest-owned COM objects must pass readable-header, readable-vtable, and
/// validated-executable-callback checks, dispatching the validated target
/// directly with no TOCTOU re-read and no guessed vtable calls.
unsafe fn safe_release_com(obj: *mut c_void) {
    if try_release_runtime_device(obj) {
        return;
    }
    if inaccessible(obj as usize, std::mem::size_of::<usize>(), false).is_some() {
        return;
    }
    let vtbl = (obj as *const usize).read_unaligned();
    let device_vtbl = <device::Device as ComClass>::class().vtbl as usize;
    if vtbl == 0
        || vtbl == device_vtbl
        || inaccessible(vtbl, 3 * std::mem::size_of::<usize>(), false).is_some()
    {
        return;
    }
    let Some(release_slot) = vtbl.checked_add(2 * std::mem::size_of::<usize>()) else {
        return;
    };
    let release_fn = (release_slot as *const usize).read_unaligned();
    let device_release = com::release::<device::Device> as *const () as usize;
    if release_fn == device_release || !is_readable_code_ptr(release_fn) {
        return;
    }
    let _ = crate::call_guest8(release_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
}

/// Register one or more `D3D12_LAYER_REGISTRATION` entries atomically.
///
/// Matches retail `d3d12core.dll!D3D12CoreRegisterLayers`:
/// - `num_layers == 0` succeeds immediately without dereferencing `p_layers`.
/// - `p_layers == NULL` (with `num_layers > 0`) or inaccessible input returns
///   `E_INVALIDARG`.
/// - Exact 32-byte duplicates are deduplicated idempotently.
/// - Exceeding `MAX_CUSTOM_LAYERS` returns `E_OUTOFMEMORY`.
/// - Attempting to register a built-in core layer ID (`0x0`, `0x40`,
///   `0xFFFFFFFF`) fails atomically with `E_NOTIMPL`.
pub unsafe extern "win64" fn D3D12CoreRegisterLayers(
    p_layers: *const c_void,
    num_layers: usize,
) -> HRESULT {
    if num_layers == 0 {
        return S_OK;
    }
    if p_layers.is_null() {
        return E_INVALIDARG;
    }
    let Some(byte_len) = num_layers.checked_mul(LAYER_REGISTRATION_SIZE) else {
        return E_OUTOFMEMORY;
    };
    if num_layers > MAX_CUSTOM_LAYERS {
        return E_OUTOFMEMORY;
    }
    if inaccessible(p_layers as usize, byte_len, false).is_some() {
        return E_INVALIDARG;
    }

    // Validate the entire unaligned batch before taking the registry lock so
    // any invalid entry leaves global state untouched.
    let ptr = p_layers.cast::<D3d12LayerRegistration>();
    let mut batch = Vec::with_capacity(num_layers);
    for i in 0..num_layers {
        let entry = ptr.add(i).read_unaligned();
        if ![
            entry.pfn_get_dependent_layers,
            entry.pfn_get_layered_device_size,
            entry.pfn_create_layered_device,
        ]
        .into_iter()
        .all(is_readable_code_ptr)
        {
            return E_INVALIDARG;
        }
        if is_builtin_layer_id(entry.layer_id) {
            return E_NOTIMPL;
        }
        if !batch.contains(&entry) {
            batch.push(entry);
        }
    }

    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let new_unique = batch
        .iter()
        .filter(|entry| !reg.custom.contains(entry))
        .count();
    if reg.custom.len().saturating_add(new_unique) > MAX_CUSTOM_LAYERS {
        return E_OUTOFMEMORY;
    }
    for entry in batch {
        if !reg.custom.contains(&entry) {
            reg.custom.push(entry);
        }
    }
    S_OK
}

/// Query cumulative layered-device allocation size along the layer chain.
pub unsafe extern "win64" fn D3D12CoreGetLayeredDeviceSize(
    p_args: *const c_void,
    size: usize,
) -> usize {
    let Some((_args, layer_id, layer_index, next_args)) = read_args_step(p_args, size) else {
        return LAYERED_SIZE_ERROR;
    };
    let Some(entry) = lookup_layer(layer_index) else {
        return LAYERED_SIZE_ERROR;
    };
    let Some(_depth) = DepthGuard::enter() else {
        return LAYERED_SIZE_ERROR;
    };

    match entry {
        LayerEntry::BuiltinOutermost => {
            if layer_id != LAYER_ID_OUTERMOST {
                return LAYERED_SIZE_ERROR;
            }
            let inner = D3D12CoreGetLayeredDeviceSize(
                (&next_args as *const LayeredDeviceCreationArgs).cast(),
                CREATION_ARGS_SIZE,
            );
            if inner == LAYERED_SIZE_ERROR {
                return LAYERED_SIZE_ERROR;
            }
            OUTERMOST_LAYER_SIZE
                .checked_add(inner)
                .unwrap_or(LAYERED_SIZE_ERROR)
        }
        LayerEntry::BuiltinDxgi => {
            if layer_id != LAYER_ID_DXGI {
                return LAYERED_SIZE_ERROR;
            }
            let inner = D3D12CoreGetLayeredDeviceSize(
                (&next_args as *const LayeredDeviceCreationArgs).cast(),
                CREATION_ARGS_SIZE,
            );
            if inner == LAYERED_SIZE_ERROR {
                return LAYERED_SIZE_ERROR;
            }
            DXGI_LAYER_SIZE
                .checked_add(inner)
                .unwrap_or(LAYERED_SIZE_ERROR)
        }
        LayerEntry::BuiltinCore => {
            if layer_id != LAYER_ID_CORE {
                return LAYERED_SIZE_ERROR;
            }
            CORE_LAYER_SIZE
        }
        LayerEntry::Custom(reg) => {
            if layer_id != reg.layer_id {
                return LAYERED_SIZE_ERROR;
            }
            // Revalidate callback address strictly outside the registry lock.
            if !is_readable_code_ptr(reg.pfn_get_layered_device_size) {
                return LAYERED_SIZE_ERROR;
            }
            crate::call_guest8(
                reg.pfn_get_layered_device_size,
                layer_id as u64,
                &next_args as *const LayeredDeviceCreationArgs as u64,
                CREATION_ARGS_SIZE as u64,
                0,
                0,
                0,
                0,
                0,
            ) as usize
        }
    }
}

/// Create a layered D3D12 device backed by the real runtime Metal 4 D3D12
/// device (`super::device::create_device`).
pub unsafe extern "win64" fn D3D12CoreCreateLayeredDevice(
    p_args: *const c_void,
    size: usize,
    p_outer: *mut c_void,
    riid: *const Guid,
    out_device: *mut *mut c_void,
) -> HRESULT {
    if out_device.is_null()
        || inaccessible(out_device as usize, std::mem::size_of::<*mut c_void>(), true).is_some()
    {
        return E_UNEXPECTED;
    }
    out_device.write_unaligned(null_mut());

    let Some((args, layer_id, layer_index, next_args)) = read_args_step(p_args, size) else {
        return E_INVALIDARG;
    };
    if riid.is_null()
        || inaccessible(riid as usize, std::mem::size_of::<Guid>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let iid = riid.read_unaligned();

    let Some(entry) = lookup_layer(layer_index) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = DepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    match entry {
        LayerEntry::BuiltinOutermost => {
            if layer_id != LAYER_ID_OUTERMOST {
                return E_INVALIDARG;
            }
            // Retail d3d12.dll RVA 0x1e4d..0x1e65: outermost requires zeroed
            // layer_memory/layer_memory_size and NULL pOuter.
            if args.layer_memory != 0 || args.layer_memory_size != 0 || !p_outer.is_null() {
                return E_INVALIDARG;
            }
            // Only the built-in [0x0, 0x40, 0xFFFFFFFF] chain can construct
            // our internal Metal 4 device without external COM aggregation.
            if !validate_builtin_inner_chain(&next_args) {
                return E_UNEXPECTED;
            }
            let level = match resolve_feature_level(args.feature_level) {
                Ok(fl) => fl,
                Err(hr) => return hr,
            };

            register_names();
            let mut created = null_mut();
            let hr = device::create_device(null_mut(), level, &iid, &mut created);
            if hr < 0 {
                return hr;
            }
            if created.is_null() {
                return E_FAIL;
            }
            if inaccessible(out_device as usize, std::mem::size_of::<*mut c_void>(), true).is_some()
            {
                // The built-in device is runtime-owned (`Obj<device::Device>`).
                safe_release_com(created);
                return E_UNEXPECTED;
            }
            out_device.write_unaligned(created);
            S_OK
        }
        LayerEntry::BuiltinDxgi => {
            if layer_id != LAYER_ID_DXGI {
                return E_INVALIDARG;
            }
            // No caller-allocated or externally aggregated inner layers.
            E_UNEXPECTED
        }
        LayerEntry::BuiltinCore => {
            if layer_id != LAYER_ID_CORE {
                return E_INVALIDARG;
            }
            // No caller-allocated or externally aggregated inner layers.
            E_UNEXPECTED
        }
        LayerEntry::Custom(reg) => {
            if layer_id != reg.layer_id {
                return E_INVALIDARG;
            }
            // Revalidate callback pointer outside the registry lock.
            if !is_readable_code_ptr(reg.pfn_create_layered_device) {
                return E_INVALIDARG;
            }
            let iid_copy = iid;
            let mut tmp_out: *mut c_void = null_mut();
            let hr = crate::call_guest8(
                reg.pfn_create_layered_device,
                layer_id as u64,
                &next_args as *const LayeredDeviceCreationArgs as u64,
                CREATION_ARGS_SIZE as u64,
                p_outer as u64,
                &iid_copy as *const Guid as u64,
                &mut tmp_out as *mut *mut c_void as u64,
                0,
                0,
            ) as HRESULT;

            if hr < 0 {
                if inaccessible(out_device as usize, std::mem::size_of::<*mut c_void>(), true)
                    .is_none()
                {
                    out_device.write_unaligned(null_mut());
                }
                return hr;
            }
            // Revalidate guest output pointer after callback execution.
            if inaccessible(out_device as usize, std::mem::size_of::<*mut c_void>(), true).is_some()
            {
                safe_release_com(tmp_out);
                return E_UNEXPECTED;
            }
            out_device.write_unaligned(tmp_out);
            hr
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, guid, IID_IUnknown};
    use crate::d3d12::vtables::{
        IID_ID3D12Device, IID_ID3D12Device1, IID_ID3D12Device14, IID_ID3D12Fence,
    };
    use crate::types::E_NOINTERFACE;
    use std::ptr::null;

    fn reset_custom_layers() {
        REGISTRY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .custom
            .clear();
    }

    unsafe extern "win64" fn stub_get_deps(
        _layer_id: u32,
        num_layers: *mut usize,
        _layers: *mut u32,
    ) -> HRESULT {
        if !num_layers.is_null() {
            num_layers.write_unaligned(0);
        }
        S_OK
    }

    unsafe extern "win64" fn wrap_get_size(
        layer_id: u32,
        p_args: *const c_void,
        size: usize,
    ) -> usize {
        if layer_id != 0x20 || size != CREATION_ARGS_SIZE {
            return LAYERED_SIZE_ERROR;
        }
        let inner = D3D12CoreGetLayeredDeviceSize(p_args, size);
        if inner == LAYERED_SIZE_ERROR {
            return LAYERED_SIZE_ERROR;
        }
        inner.checked_add(0x100).unwrap_or(LAYERED_SIZE_ERROR)
    }

    unsafe extern "win64" fn wrap_create_device(
        layer_id: u32,
        p_args: *const c_void,
        size: usize,
        p_outer: *mut c_void,
        riid: *const Guid,
        out_device: *mut *mut c_void,
    ) -> HRESULT {
        if layer_id != 0x20 {
            return E_INVALIDARG;
        }
        D3D12CoreCreateLayeredDevice(p_args, size, p_outer, riid, out_device)
    }

    unsafe extern "win64" fn recursive_get_size(
        _layer_id: u32,
        p_args: *const c_void,
        size: usize,
    ) -> usize {
        // Re-enter with the same self-pointing custom index (slot 3).
        let ids = [0x21u32];
        let indices = [3u32];
        let loop_args = LayeredDeviceCreationArgs {
            layer_ids: ids.as_ptr() as usize,
            layer_indices: indices.as_ptr() as usize,
            ..Default::default()
        };
        let _ = (p_args, size);
        D3D12CoreGetLayeredDeviceSize(
            (&loop_args as *const LayeredDeviceCreationArgs).cast(),
            CREATION_ARGS_SIZE,
        )
    }

    unsafe extern "win64" fn fail_create_device(
        _layer_id: u32,
        _p_args: *const c_void,
        _size: usize,
        _p_outer: *mut c_void,
        _riid: *const Guid,
        _out_device: *mut *mut c_void,
    ) -> HRESULT {
        E_FAIL
    }

    #[test]
    fn register_layers_validates_dedups_and_bounds() {
        reset_custom_layers();
        unsafe {
            assert_eq!(D3D12CoreRegisterLayers(null(), 0), S_OK);
            assert_eq!(D3D12CoreRegisterLayers(null(), 1), E_INVALIDARG);
            assert_eq!(
                D3D12CoreRegisterLayers(0x1000 as *const c_void, usize::MAX),
                E_OUTOFMEMORY
            );

            let valid = D3d12LayerRegistration {
                layer_id: 0x20,
                reserved: 0,
                pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                pfn_get_layered_device_size: wrap_get_size as *const () as usize,
                pfn_create_layered_device: wrap_create_device as *const () as usize,
            };

            // Atomic batch rejection on built-in ID collision.
            let mut batch_collision = [valid; 2];
            batch_collision[1].layer_id = LAYER_ID_CORE;
            assert_eq!(
                D3D12CoreRegisterLayers(batch_collision.as_ptr().cast(), 2),
                E_NOTIMPL
            );
            assert_eq!(REGISTRY.lock().unwrap().custom.len(), 0);

            // Atomic batch rejection on null callback.
            let mut batch_null_cb = [valid; 2];
            batch_null_cb[1].layer_id = 0x22;
            batch_null_cb[1].pfn_create_layered_device = 0;
            assert_eq!(
                D3D12CoreRegisterLayers(batch_null_cb.as_ptr().cast(), 2),
                E_INVALIDARG
            );
            assert_eq!(REGISTRY.lock().unwrap().custom.len(), 0);

            // Unaligned +1 byte registration and idempotent deduplication.
            let mut raw = [0xAAu8; LAYER_REGISTRATION_SIZE + 2];
            let unaligned = raw.as_mut_ptr().add(1).cast::<D3d12LayerRegistration>();
            unaligned.write_unaligned(valid);
            assert_eq!(D3D12CoreRegisterLayers(unaligned.cast(), 1), S_OK);
            assert_eq!(D3D12CoreRegisterLayers(unaligned.cast(), 1), S_OK);
            assert_eq!(REGISTRY.lock().unwrap().custom.len(), 1);
            assert_eq!((raw[0], raw[LAYER_REGISTRATION_SIZE + 1]), (0xAA, 0xAA));

            // Fill remaining slots up to MAX_CUSTOM_LAYERS.
            for i in 1..MAX_CUSTOM_LAYERS {
                let entry = D3d12LayerRegistration {
                    layer_id: 0x100 + i as u32,
                    ..valid
                };
                assert_eq!(
                    D3D12CoreRegisterLayers((&entry as *const D3d12LayerRegistration).cast(), 1),
                    S_OK
                );
            }
            assert_eq!(REGISTRY.lock().unwrap().custom.len(), MAX_CUSTOM_LAYERS);

            // Duplicate of existing entry still succeeds at capacity; new unique fails.
            assert_eq!(D3D12CoreRegisterLayers(unaligned.cast(), 1), S_OK);
            let overflow = D3d12LayerRegistration {
                layer_id: 0x9999,
                ..valid
            };
            assert_eq!(
                D3D12CoreRegisterLayers((&overflow as *const D3d12LayerRegistration).cast(), 1),
                E_OUTOFMEMORY
            );
        }
        reset_custom_layers();
    }

    #[test]
    fn get_layered_device_size_builtin_and_custom_layers() {
        reset_custom_layers();
        unsafe {
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(null(), CREATION_ARGS_SIZE),
                LAYERED_SIZE_ERROR
            );
            let ids = [LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
            let indices = [
                BUILTIN_INDEX_OUTERMOST,
                BUILTIN_INDEX_DXGI,
                BUILTIN_INDEX_CORE,
            ];
            let valid = LayeredDeviceCreationArgs {
                layer_ids: ids.as_ptr() as usize,
                layer_indices: indices.as_ptr() as usize,
                ..Default::default()
            };

            // Wrong sizes and invalid pointers rejected.
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&valid as *const LayeredDeviceCreationArgs).cast(),
                    0x2C
                ),
                LAYERED_SIZE_ERROR
            );
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&valid as *const LayeredDeviceCreationArgs).cast(),
                    0x34
                ),
                LAYERED_SIZE_ERROR
            );
            let no_ids = LayeredDeviceCreationArgs { layer_ids: 0, ..valid };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&no_ids as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );
            let bad_idx = [999u32];
            let oob = LayeredDeviceCreationArgs {
                layer_indices: bad_idx.as_ptr() as usize,
                ..valid
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&oob as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );

            // Unaligned +1 byte full built-in chain [0x0, 0x40, 0xFFFFFFFF].
            let mut raw = [0x5Au8; CREATION_ARGS_SIZE + 2];
            let unaligned = raw.as_mut_ptr().add(1).cast::<LayeredDeviceCreationArgs>();
            unaligned.write_unaligned(valid);
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(unaligned.cast(), CREATION_ARGS_SIZE),
                OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );
            assert_eq!((raw[0], raw[CREATION_ARGS_SIZE + 1]), (0x5A, 0x5A));

            // Inner [0x40, 0xFFFFFFFF] and leaf [0xFFFFFFFF].
            let dxgi_args = LayeredDeviceCreationArgs {
                layer_ids: ids[1..].as_ptr() as usize,
                layer_indices: indices[1..].as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&dxgi_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );
            let core_args = LayeredDeviceCreationArgs {
                layer_ids: ids[2..].as_ptr() as usize,
                layer_indices: indices[2..].as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&core_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                CORE_LAYER_SIZE
            );

            // Register custom layer (slot 3) wrapping built-in chain.
            let custom = D3d12LayerRegistration {
                layer_id: 0x20,
                reserved: 0,
                pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                pfn_get_layered_device_size: wrap_get_size as *const () as usize,
                pfn_create_layered_device: wrap_create_device as *const () as usize,
            };
            assert_eq!(
                D3D12CoreRegisterLayers((&custom as *const D3d12LayerRegistration).cast(), 1),
                S_OK
            );
            let wrap_ids = [0x20u32, LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
            let wrap_idx = [
                3u32,
                BUILTIN_INDEX_OUTERMOST,
                BUILTIN_INDEX_DXGI,
                BUILTIN_INDEX_CORE,
            ];
            let wrap_args = LayeredDeviceCreationArgs {
                layer_ids: wrap_ids.as_ptr() as usize,
                layer_indices: wrap_idx.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&wrap_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                0x100 + OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );

            // Custom layer placed between 0x0 and 0x40 also sums accurately.
            let mid_ids = [LAYER_ID_OUTERMOST, 0x20u32, LAYER_ID_DXGI, LAYER_ID_CORE];
            let mid_idx = [
                BUILTIN_INDEX_OUTERMOST,
                3u32,
                BUILTIN_INDEX_DXGI,
                BUILTIN_INDEX_CORE,
            ];
            let mid_args = LayeredDeviceCreationArgs {
                layer_ids: mid_ids.as_ptr() as usize,
                layer_indices: mid_idx.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&mid_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                OUTERMOST_LAYER_SIZE + 0x100 + DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );

            // Self-recursive layer hits recursion limit cleanly.
            reset_custom_layers();
            let rec = D3d12LayerRegistration {
                layer_id: 0x21,
                reserved: 0,
                pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                pfn_get_layered_device_size: recursive_get_size as *const () as usize,
                pfn_create_layered_device: fail_create_device as *const () as usize,
            };
            assert_eq!(
                D3D12CoreRegisterLayers((&rec as *const D3d12LayerRegistration).cast(), 1),
                S_OK
            );
            let rec_ids = [0x21u32];
            let rec_idx = [3u32];
            let rec_args = LayeredDeviceCreationArgs {
                layer_ids: rec_ids.as_ptr() as usize,
                layer_indices: rec_idx.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&rec_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );
        }
        reset_custom_layers();
    }

    #[test]
    fn create_layered_device_validation_and_genuine_metal_device() {
        reset_custom_layers();
        unsafe {
            let ids = [LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
            let indices = [
                BUILTIN_INDEX_OUTERMOST,
                BUILTIN_INDEX_DXGI,
                BUILTIN_INDEX_CORE,
            ];
            let base = LayeredDeviceCreationArgs {
                layer_ids: ids.as_ptr() as usize,
                layer_indices: indices.as_ptr() as usize,
                ddi_version: 0x000C_000A_0000_0000,
                feature_level: D3D_FEATURE_LEVEL_11_0,
                ..Default::default()
            };

            // NULL out_device -> E_UNEXPECTED.
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&base as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    null_mut(),
                ),
                E_UNEXPECTED
            );

            // Unaligned output slot is zeroed on E_INVALIDARG.
            let mut out_raw = [0xCDu8; 10];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    null(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    out_ptr,
                ),
                E_INVALIDARG
            );
            assert!(out_ptr.read_unaligned().is_null());
            assert_eq!((out_raw[0], out_raw[9]), (0xCD, 0xCD));

            // Outermost rejects non-null p_outer and non-zero layer_memory.
            let mut dummy_outer = 0u64;
            let mut dev: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&base as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    (&mut dummy_outer as *mut u64).cast(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );
            assert!(dev.is_null());

            let bad_mem = LayeredDeviceCreationArgs {
                layer_memory: &mut dummy_outer as *mut u64 as usize,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&bad_mem as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );

            // Direct inner DXGI / Core calls rejected with E_UNEXPECTED.
            let inner_only = LayeredDeviceCreationArgs {
                layer_ids: ids[1..].as_ptr() as usize,
                layer_indices: indices[1..].as_ptr() as usize,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&inner_only as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_UNEXPECTED
            );

            // Feature level validation: invalid enum -> E_INVALIDARG, unsupported -> DXGI_ERROR_UNSUPPORTED.
            let bad_fl = LayeredDeviceCreationArgs {
                feature_level: 0xDEAD_BEEF,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&bad_fl as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );
            let fl_12_2 = LayeredDeviceCreationArgs {
                feature_level: 0xC200,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&fl_12_2 as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                DXGI_ERROR_UNSUPPORTED
            );

            // Register custom wrapper layer (slot 3) and failing layer (slot 4).
            let custom = D3d12LayerRegistration {
                layer_id: 0x20,
                reserved: 0,
                pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                pfn_get_layered_device_size: wrap_get_size as *const () as usize,
                pfn_create_layered_device: wrap_create_device as *const () as usize,
            };
            let failing = D3d12LayerRegistration {
                layer_id: 0x22,
                reserved: 0,
                pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                pfn_get_layered_device_size: wrap_get_size as *const () as usize,
                pfn_create_layered_device: fail_create_device as *const () as usize,
            };
            assert_eq!(
                D3D12CoreRegisterLayers((&custom as *const D3d12LayerRegistration).cast(), 1),
                S_OK
            );
            assert_eq!(
                D3D12CoreRegisterLayers((&failing as *const D3d12LayerRegistration).cast(), 1),
                S_OK
            );
            let fail_ids = [0x22u32];
            let fail_idx = [4u32];
            let fail_args = LayeredDeviceCreationArgs {
                layer_ids: fail_ids.as_ptr() as usize,
                layer_indices: fail_idx.as_ptr() as usize,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&fail_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_FAIL
            );
            assert!(dev.is_null());

            // Custom layer placed below built-in outermost rejected honestly.
            let mid_ids = [LAYER_ID_OUTERMOST, 0x20u32, LAYER_ID_DXGI, LAYER_ID_CORE];
            let mid_idx = [
                BUILTIN_INDEX_OUTERMOST,
                3u32,
                BUILTIN_INDEX_DXGI,
                BUILTIN_INDEX_CORE,
            ];
            let mid_args = LayeredDeviceCreationArgs {
                layer_ids: mid_ids.as_ptr() as usize,
                layer_indices: mid_idx.as_ptr() as usize,
                ..base
            };
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&mid_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_UNEXPECTED
            );

            if d3d12_metal::metal::device().is_some() {
                // Unknown IID -> E_NOINTERFACE.
                let bogus_iid = guid("11111111-2222-3333-4444-555555555555");
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&base as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &bogus_iid,
                        &mut dev,
                    ),
                    E_NOINTERFACE
                );
                assert!(dev.is_null());

                // Genuine Metal 4 ID3D12Device via unaligned args and output.
                let mut args_raw = [0x55u8; CREATION_ARGS_SIZE + 2];
                let unaligned_args = args_raw
                    .as_mut_ptr()
                    .add(1)
                    .cast::<LayeredDeviceCreationArgs>();
                unaligned_args.write_unaligned(base);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        unaligned_args.cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_ptr,
                    ),
                    S_OK
                );
                let created = out_ptr.read_unaligned();
                assert!(!created.is_null());
                // GetNodeCount (slot 7) == 1, GetDeviceRemovedReason (slot 37) == S_OK.
                assert_eq!(com_call_slot(created, 7, 0, 0, 0), 1);
                assert_eq!(com_call_slot(created, 37, 0, 0, 0), S_OK);

                // QueryInterface to ID3D12Device1, ID3D12Device14, IUnknown.
                let mut d1 = null_mut();
                assert_eq!(com_call_qi(created, &IID_ID3D12Device1, &mut d1), S_OK);
                assert!(!d1.is_null());
                com_call_release(d1);

                let mut d14 = null_mut();
                assert_eq!(com_call_qi(created, &IID_ID3D12Device14, &mut d14), S_OK);
                assert!(!d14.is_null());
                com_call_release(d14);

                let mut unk = null_mut();
                assert_eq!(com_call_qi(created, &IID_IUnknown, &mut unk), S_OK);
                com_call_release(unk);

                // Create a real MTLSharedEvent-backed ID3D12Fence (slot 36).
                let mut fence: *mut c_void = null_mut();
                let vtbl = (created as *const *const usize).read_unaligned();
                let create_fence: unsafe extern "win64" fn(
                    *mut c_void,
                    u64,
                    u32,
                    *const Guid,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(*vtbl.add(36));
                assert_eq!(create_fence(created, 7, 0, &IID_ID3D12Fence, &mut fence), S_OK);
                assert!(!fence.is_null());
                assert_eq!(com_call_release(fence), 0);

                // Custom wrapper layer [0x20, 0x0, 0x40, 0xFFFFFFFF] chains into real device.
                let wrap_ids = [0x20u32, LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
                let wrap_idx = [
                    3u32,
                    BUILTIN_INDEX_OUTERMOST,
                    BUILTIN_INDEX_DXGI,
                    BUILTIN_INDEX_CORE,
                ];
                let wrap_args = LayeredDeviceCreationArgs {
                    layer_ids: wrap_ids.as_ptr() as usize,
                    layer_indices: wrap_idx.as_ptr() as usize,
                    feature_level: 0, // default FL_11_0
                    ..base
                };
                let mut wrapped = null_mut();
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&wrap_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        &mut wrapped,
                    ),
                    S_OK
                );
                assert_eq!(wrapped, created);
                let rc_after_wrap = com_call_release(wrapped);
                assert!(rc_after_wrap >= 1);
                assert_eq!(com_call_release(created), rc_after_wrap - 1);
            }
        }
        reset_custom_layers();
    }

    #[test]
    fn callback_revalidation_and_guard_page_safety() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_EXECUTE_READ, PAGE_NOACCESS, PAGE_READWRITE,
        };
        use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

        const PAGE_STRIDE: usize = 0x4000;
        static TARGET_OUT_PAGE: AtomicUsize = AtomicUsize::new(0);
        static REVAL_MODE: AtomicUsize = AtomicUsize::new(0);
        static REVAL_OVERRIDE_OBJ: AtomicUsize = AtomicUsize::new(0);
        static GUEST_WRAPPER_RELEASES: AtomicUsize = AtomicUsize::new(0);

        #[repr(C)]
        struct TestWrapper {
            _vtbl: *const [usize; 3],
            refs: AtomicU32,
            inner: *mut c_void,
        }

        #[repr(C)]
        struct ForgedDevice {
            _vtbl: usize,
            fake_refs: u64,
            _pad: [u64; 7],
        }

        #[repr(C)]
        struct RawComObj {
            _vtbl: *const [usize; 3],
        }

        unsafe extern "win64" fn test_wrapper_qi(
            _this: *mut c_void,
            _riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if !out.is_null() {
                out.write_unaligned(null_mut());
            }
            E_NOINTERFACE
        }

        unsafe extern "win64" fn test_wrapper_add_ref(this: *mut c_void) -> u32 {
            let obj = this as *const TestWrapper;
            (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
        }

        unsafe extern "win64" fn test_wrapper_release(this: *mut c_void) -> u32 {
            GUEST_WRAPPER_RELEASES.fetch_add(1, Ordering::AcqRel);
            let obj = this as *mut TestWrapper;
            let rem = (*obj).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if rem == 0 {
                let inner = std::ptr::replace(std::ptr::addr_of_mut!((*obj).inner), null_mut());
                if !inner.is_null() {
                    com_call_release(inner);
                }
            }
            rem
        }

        unsafe extern "win64" fn protect_out_create_cb(
            layer_id: u32,
            p_args: *const c_void,
            size: usize,
            p_outer: *mut c_void,
            riid: *const Guid,
            out_device: *mut *mut c_void,
        ) -> HRESULT {
            if layer_id != 0x24 {
                return E_INVALIDARG;
            }
            let hr = match REVAL_MODE.load(Ordering::Acquire) {
                0 => D3D12CoreCreateLayeredDevice(p_args, size, p_outer, riid, out_device),
                1 => {
                    let mut inner = null_mut();
                    let hr = D3D12CoreCreateLayeredDevice(p_args, size, p_outer, riid, &mut inner);
                    if hr == S_OK {
                        let wrapper = REVAL_OVERRIDE_OBJ.load(Ordering::Acquire) as *mut TestWrapper;
                        (*wrapper).refs.store(1, Ordering::Release);
                        (*wrapper).inner = inner;
                        out_device.write_unaligned(wrapper.cast());
                    }
                    hr
                }
                _ => {
                    out_device
                        .write_unaligned(REVAL_OVERRIDE_OBJ.load(Ordering::Acquire) as *mut c_void);
                    S_OK
                }
            };
            let page = TARGET_OUT_PAGE.load(Ordering::Acquire);
            if page != 0 {
                let mut old = 0u32;
                let _ = VirtualProtect(page as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old);
            }
            hr
        }

        reset_custom_layers();
        REVAL_MODE.store(0, Ordering::Release);
        REVAL_OVERRIDE_OBJ.store(0, Ordering::Release);
        GUEST_WRAPPER_RELEASES.store(0, Ordering::Release);
        unsafe {
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 4,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let rw_page = region;
            let code_page = region.add(PAGE_STRIDE);
            let guard_page = region.add(PAGE_STRIDE * 2);
            let out_page = region.add(PAGE_STRIDE * 3);
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );

            // Straddling pLayers across guard page -> E_INVALIDARG.
            assert_eq!(
                D3D12CoreRegisterLayers(guard_page.sub(LAYER_REGISTRATION_SIZE - 1).cast(), 1),
                E_INVALIDARG
            );

            // Register layer whose callbacks live in `code_page`, then revoke access.
            let volatile_reg = D3d12LayerRegistration {
                layer_id: 0x23,
                reserved: 0,
                pfn_get_dependent_layers: code_page as usize,
                pfn_get_layered_device_size: code_page as usize,
                pfn_create_layered_device: code_page as usize,
            };
            assert_eq!(
                D3D12CoreRegisterLayers(std::ptr::from_ref(&volatile_reg).cast(), 1),
                E_INVALIDARG
            );
            assert_ne!(
                VirtualProtect(code_page.cast(), PAGE_STRIDE, PAGE_EXECUTE_READ, &mut old),
                0
            );
            assert_eq!(
                D3D12CoreRegisterLayers(
                    (&volatile_reg as *const D3d12LayerRegistration).cast(),
                    1
                ),
                S_OK
            );
            assert_ne!(
                VirtualProtect(code_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );
            let vol_ids = [0x23u32];
            let vol_idx = [3u32];
            let vol_args = LayeredDeviceCreationArgs {
                layer_ids: vol_ids.as_ptr() as usize,
                layer_indices: vol_idx.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D12CoreGetLayeredDeviceSize(
                    (&vol_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );
            let mut dev = 0x1234usize as *mut c_void;
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    (&vol_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &IID_ID3D12Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );
            assert!(dev.is_null());

            // Output-slot revalidation after callback revokes output page to PAGE_NOACCESS.
            if d3d12_metal::metal::device().is_some() {
                let mut baseline: *mut c_void = null_mut();
                let base_ids = [LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
                let base_idx = [
                    BUILTIN_INDEX_OUTERMOST,
                    BUILTIN_INDEX_DXGI,
                    BUILTIN_INDEX_CORE,
                ];
                let base_args = LayeredDeviceCreationArgs {
                    layer_ids: base_ids.as_ptr() as usize,
                    layer_indices: base_idx.as_ptr() as usize,
                    ..Default::default()
                };
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&base_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        &mut baseline,
                    ),
                    S_OK
                );
                assert!(!baseline.is_null());
                let before_rc = crate::com::com_call_add_ref(baseline);
                com_call_release(baseline);

                let reval_reg = D3d12LayerRegistration {
                    layer_id: 0x24,
                    reserved: 0,
                    pfn_get_dependent_layers: stub_get_deps as *const () as usize,
                    pfn_get_layered_device_size: wrap_get_size as *const () as usize,
                    pfn_create_layered_device: protect_out_create_cb as *const () as usize,
                };
                assert_eq!(
                    D3D12CoreRegisterLayers(
                        (&reval_reg as *const D3d12LayerRegistration).cast(),
                        1
                    ),
                    S_OK
                );
                let out_slot = out_page.cast::<*mut c_void>();
                let reval_ids = [0x24u32, LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE];
                let reval_idx = [
                    4u32,
                    BUILTIN_INDEX_OUTERMOST,
                    BUILTIN_INDEX_DXGI,
                    BUILTIN_INDEX_CORE,
                ];
                let reval_args = LayeredDeviceCreationArgs {
                    layer_ids: reval_ids.as_ptr() as usize,
                    layer_indices: reval_idx.as_ptr() as usize,
                    ..Default::default()
                };

                // Mode 0: nested callback returns runtime-owned Metal ID3D12Device.
                REVAL_MODE.store(0, Ordering::Release);
                TARGET_OUT_PAGE.store(out_page as usize, Ordering::Release);
                out_slot.write_unaligned(0xCAFEusize as *mut c_void);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&reval_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_slot,
                    ),
                    E_UNEXPECTED
                );
                TARGET_OUT_PAGE.store(0, Ordering::Release);
                assert_ne!(
                    VirtualProtect(out_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                    0
                );
                assert!(out_slot.read_unaligned().is_null());
                let after_rc = crate::com::com_call_add_ref(baseline);
                com_call_release(baseline);
                assert_eq!(after_rc, before_rc);

                // Mode 1: nested callback returns custom COM wrapper holding inner Metal device.
                let wrapper_vtbl: [usize; 3] = [
                    test_wrapper_qi as *const () as usize,
                    test_wrapper_add_ref as *const () as usize,
                    test_wrapper_release as *const () as usize,
                ];
                let mut wrapper = TestWrapper {
                    _vtbl: &wrapper_vtbl,
                    refs: AtomicU32::new(0),
                    inner: null_mut(),
                };
                REVAL_MODE.store(1, Ordering::Release);
                REVAL_OVERRIDE_OBJ.store(
                    std::ptr::addr_of_mut!(wrapper) as usize,
                    Ordering::Release,
                );
                TARGET_OUT_PAGE.store(out_page as usize, Ordering::Release);
                out_slot.write_unaligned(0xCAFEusize as *mut c_void);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&reval_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_slot,
                    ),
                    E_UNEXPECTED
                );
                TARGET_OUT_PAGE.store(0, Ordering::Release);
                assert_ne!(
                    VirtualProtect(out_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                    0
                );
                assert!(out_slot.read_unaligned().is_null());
                assert_eq!(GUEST_WRAPPER_RELEASES.load(Ordering::Acquire), 1);
                assert_eq!(wrapper.refs.load(Ordering::Acquire), 0);
                assert!(wrapper.inner.is_null());
                let after_wrap_rc = crate::com::com_call_add_ref(baseline);
                com_call_release(baseline);
                assert_eq!(after_wrap_rc, before_rc);

                // Mode 2a: forged object copying runtime Device vtable is rejected safely.
                let mut forged = ForgedDevice {
                    _vtbl: (baseline as *const usize).read_unaligned(),
                    fake_refs: 1,
                    _pad: [0; 7],
                };
                assert!(!try_release_runtime_device(
                    std::ptr::addr_of_mut!(forged).cast()
                ));
                REVAL_MODE.store(2, Ordering::Release);
                REVAL_OVERRIDE_OBJ.store(
                    std::ptr::addr_of_mut!(forged) as usize,
                    Ordering::Release,
                );
                TARGET_OUT_PAGE.store(out_page as usize, Ordering::Release);
                out_slot.write_unaligned(0xCAFEusize as *mut c_void);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&reval_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_slot,
                    ),
                    E_UNEXPECTED
                );
                TARGET_OUT_PAGE.store(0, Ordering::Release);
                assert_ne!(
                    VirtualProtect(out_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                    0
                );
                assert!(out_slot.read_unaligned().is_null());
                assert_eq!(forged.fake_refs, 1);

                // Mode 2b: non-executable (RW) and NOACCESS guard vtable Release targets rejected.
                rw_page.write_unaligned(0xCC);
                let nonexec_vtbl: [usize; 3] = [rw_page as usize; 3];
                let mut nonexec_obj = RawComObj {
                    _vtbl: &nonexec_vtbl,
                };
                REVAL_OVERRIDE_OBJ.store(
                    std::ptr::addr_of_mut!(nonexec_obj) as usize,
                    Ordering::Release,
                );
                TARGET_OUT_PAGE.store(out_page as usize, Ordering::Release);
                out_slot.write_unaligned(0xCAFEusize as *mut c_void);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&reval_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_slot,
                    ),
                    E_UNEXPECTED
                );
                TARGET_OUT_PAGE.store(0, Ordering::Release);
                assert_ne!(
                    VirtualProtect(out_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                    0
                );
                assert!(out_slot.read_unaligned().is_null());

                let guard_vtbl: [usize; 3] = [guard_page as usize; 3];
                let mut guard_obj = RawComObj { _vtbl: &guard_vtbl };
                REVAL_OVERRIDE_OBJ.store(
                    std::ptr::addr_of_mut!(guard_obj) as usize,
                    Ordering::Release,
                );
                TARGET_OUT_PAGE.store(out_page as usize, Ordering::Release);
                out_slot.write_unaligned(0xCAFEusize as *mut c_void);
                assert_eq!(
                    D3D12CoreCreateLayeredDevice(
                        (&reval_args as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &IID_ID3D12Device,
                        out_slot,
                    ),
                    E_UNEXPECTED
                );
                TARGET_OUT_PAGE.store(0, Ordering::Release);
                assert_ne!(
                    VirtualProtect(out_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                    0
                );
                assert!(out_slot.read_unaligned().is_null());

                let final_rc = crate::com::com_call_add_ref(baseline);
                com_call_release(baseline);
                assert_eq!(final_rc, before_rc);
                com_call_release(baseline);
            }

            REVAL_MODE.store(0, Ordering::Release);
            REVAL_OVERRIDE_OBJ.store(0, Ordering::Release);
            GUEST_WRAPPER_RELEASES.store(0, Ordering::Release);

            assert_ne!(
                VirtualProtect(code_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                0
            );
            assert_ne!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                0
            );
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), 0);
        }
        reset_custom_layers();
    }

    #[test]
    fn d3d12_exports_layered_device_without_wine_stub() {
        for name in [
            "D3D12CoreRegisterLayers",
            "D3D12CoreGetLayeredDeviceSize",
            "D3D12CoreCreateLayeredDevice",
        ] {
            let ptr = crate::lookup("d3d12.dll", name);
            assert!(ptr.is_some(), "d3d12.dll missing export {name}");
            assert!(
                !crate::is_wine_stub(ptr.unwrap()),
                "d3d12.dll!{name} still wired as wine stub"
            );
        }
    }
}
