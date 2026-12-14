//! Direct3D 11 layered device creation and sizing entry points for `d3d11.dll`:
//! `D3D11CoreGetLayeredDeviceSize` and `D3D11CoreCreateLayeredDevice`.
//!
//! Static ABI and dispatch behavior verified against retail Windows 11 x64
//! `d3d11.dll` `10.0.22621.608` (SHA-256
//! `f828a449e23523ead2a703461c21d6665efcf67ac499b51132094b29f58ae1f3`) and its
//! matching public symbol file `d3d11.pdb` (`5F1C576ADFF2C25267A8C6537AC093981`,
//! SHA-256 `0828639c709086d2cf2436142f4dc5ffd831e3bd11ae8111590c839948d34a2e`):
//! - `D3D11CoreGetLayeredDeviceSize` (ord 20, RVA `0x17000`)
//! - `D3D11CoreCreateLayeredDevice` (ord 19, RVA `0x17140`)
//! - `D3D11CoreRegisterLayers` (ord 21, RVA `0x3d470`)
//! - Internal built-in callbacks `D3D11GetLayeredDeviceSize` (RVA `0x41650`),
//!   `D3D11CreateLayeredDevice` (RVA `0x37e20`), and built-in registration
//!   table at RVA `0x1c9a80` (`LayerId` `0x0`, `0x40`, `0xFFFFFFFF`).
//!
//! Built-in D3D11 core layers create genuine Metal 4–backed `ID3D11Device` /
//! `IDXGIDevice` objects through `D3D11CreateDevice`. DXGI's D3D10 layer
//! registration has a different callback ABI and does not populate this table.

use super::{context::ComRef, device, is_supported_feature_level, types, D3D11CreateDevice};
use crate::com::{com_call_qi, com_call_release, Guid};
use crate::kernel32::memory::inaccessible;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

/// Required byte size of `SD3D11LayeredDeviceCreationArgs` (`0x38` bytes,
/// verified at `d3d11.dll` RVAs `0x17027` and `0x17189`).
pub const CREATION_ARGS_SIZE: usize = 0x38;

/// Error sentinel returned by `D3D11CoreGetLayeredDeviceSize` when validation
/// fails or a callback reports an error (`or rax, -1` at RVA `0x17127`).
pub const LAYERED_SIZE_ERROR: usize = usize::MAX;

/// Built-in layer IDs from retail `d3d11.dll` table at RVA `0x1c9a80`.
pub const LAYER_ID_OUTERMOST: u32 = 0x0000_0000;
pub const LAYER_ID_DXGI: u32 = 0x0000_0040;
pub const LAYER_ID_CORE: u32 = 0xFFFF_FFFF;

/// Fixed 0-based indices for the 3 built-in core D3D11 layers.
pub const BUILTIN_INDEX_OUTERMOST: u32 = 0;
pub const BUILTIN_INDEX_DXGI: u32 = 1;
pub const BUILTIN_INDEX_CORE: u32 = 2;

/// Per-layer byte sizes verified in `D3D11GetLayeredDeviceSize` (RVA `0x41650`):
/// - `NOutermost::CDevice`: `0x50` (RVA `0x78132`, `0x37ff1`)
/// - `NDXGI::CDevice`: `0x7b0` (RVA `0x416ba`, `0x37f12`)
/// - `CDevice` (innermost D3D11 core): `0x1240` (RVA `0x4168d`, `0x380fa`)
pub const OUTERMOST_LAYER_SIZE: usize = 0x50;
pub const DXGI_LAYER_SIZE: usize = 0x7b0;
pub const CORE_LAYER_SIZE: usize = 0x1240;

/// 56-byte (`0x38`) `SD3D11LayeredDeviceCreationArgs` passed to
/// `D3D11CoreGetLayeredDeviceSize` and `D3D11CoreCreateLayeredDevice`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LayeredDeviceCreationArgs {
    /// Pre-allocated layer memory block (`0` on initial outermost call).
    pub layer_memory: usize,
    /// Remaining byte length of `layer_memory` (`0` on initial outermost call).
    pub layer_memory_size: usize,
    /// Pointer to `u32` layer ID array (advanced by `+4` per hop).
    pub layer_ids: usize,
    /// Pointer to `u32` registered-layer index array (advanced by `+4` per hop).
    pub layer_indices: usize,
    /// Optional genuine `IDXGIAdapter*` (`0` selects default Metal adapter).
    pub adapter: usize,
    /// `D3D11_CREATE_DEVICE_*` creation flags.
    pub creation_flags: u32,
    /// Requested `D3D_FEATURE_LEVEL` (`0` uses `max_feature_level` or `11_1`).
    pub feature_level: u32,
    /// Optional secondary/max `D3D_FEATURE_LEVEL`.
    pub max_feature_level: u32,
    /// Structure tail padding.
    pub reserved: u32,
}
const _: () = assert!(std::mem::size_of::<LayeredDeviceCreationArgs>() == CREATION_ARGS_SIZE);

// Only accept suffixes of the retail built-in chain. Bound both input
// arrays independently and do not reread them after calling into DXGI.
unsafe fn checked_chain(
    p: *const c_void,
    size: usize,
) -> Option<(LayeredDeviceCreationArgs, usize)> {
    if size != CREATION_ARGS_SIZE || p.is_null() || inaccessible(p as usize, size, false).is_some()
    {
        return None;
    }
    let args = p.cast::<LayeredDeviceCreationArgs>().read_unaligned();
    let layers = [
        (
            BUILTIN_INDEX_OUTERMOST,
            LAYER_ID_OUTERMOST,
            OUTERMOST_LAYER_SIZE,
        ),
        (BUILTIN_INDEX_DXGI, LAYER_ID_DXGI, DXGI_LAYER_SIZE),
        (BUILTIN_INDEX_CORE, LAYER_ID_CORE, CORE_LAYER_SIZE),
    ];
    let read = |base: usize, offset: usize| -> Option<u32> {
        let addr = base.checked_add(offset)?;
        if base == 0 || inaccessible(addr, 4, false).is_some() {
            return None;
        }
        Some((addr as *const u32).read_unaligned())
    };
    let start = read(args.layer_indices, 0)? as usize;
    let mut bytes = 0;
    for (i, &(index, id, len)) in layers.get(start..)?.iter().enumerate() {
        if read(args.layer_ids, i * 4)? != id || read(args.layer_indices, i * 4)? != index {
            return None;
        }
        bytes += len;
    }
    (bytes != 0).then_some((args, bytes))
}

pub unsafe extern "win64" fn D3D11CoreGetLayeredDeviceSize(p: *const c_void, size: usize) -> usize {
    checked_chain(p, size).map_or(LAYERED_SIZE_ERROR, |(_, size)| size)
}

pub unsafe extern "win64" fn D3D11CoreCreateLayeredDevice(
    p: *const c_void,
    size: usize,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_UNEXPECTED;
    }
    out.write_unaligned(null_mut());
    let Some((args, bytes)) = checked_chain(p, size) else {
        return E_INVALIDARG;
    };
    if iid.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_INVALIDARG;
    }
    let iid = iid.read_unaligned();
    if bytes != OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE {
        // No external aggregation or caller-allocated inner objects.
        return E_UNEXPECTED;
    }
    if args.layer_memory != 0 || args.layer_memory_size != 0 || !outer.is_null() {
        return E_INVALIDARG;
    }
    let level = match (args.feature_level, args.max_feature_level) {
        (0, 0) => types::D3D_FEATURE_LEVEL_11_1,
        (0, max) => max,
        (requested, _) => requested,
    };
    if !is_supported_feature_level(level) {
        return E_INVALIDARG;
    }
    let adapter = args.adapter as *mut c_void;
    let retained = if adapter.is_null() {
        None
    } else if crate::dxgi::adapter::retain_live_adapter(adapter) {
        Some(ComRef(args.adapter))
    } else {
        return E_NOINTERFACE;
    };
    let driver = if retained.is_some() {
        types::driver_type::UNKNOWN
    } else {
        types::driver_type::HARDWARE
    };
    let mut device = null_mut();
    let hr = D3D11CreateDevice(
        adapter,
        driver,
        null_mut(),
        args.creation_flags,
        &level,
        1,
        types::D3D11_SDK_VERSION,
        &mut device,
        null_mut(),
        null_mut(),
    );
    if hr < 0 {
        return hr;
    }
    let Some(device) = crate::com::ComPtr::from_raw(device) else {
        return E_FAIL;
    };
    if let Some(retained) = retained {
        let Some(core) = device::device_core_from_ptr(device.as_ptr()) else {
            return E_FAIL;
        };
        if core.core_adapter.set(retained).is_err() {
            return E_FAIL;
        }
    }
    let mut queried = null_mut();
    let hr = com_call_qi(device.as_ptr(), &iid, &mut queried);
    if hr < 0 {
        return hr;
    }
    if queried.is_null() {
        return E_FAIL;
    }
    if inaccessible(out as usize, 8, true).is_some() {
        com_call_release(queried);
        return E_UNEXPECTED;
    }
    out.write_unaligned(queried);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::com::{com_call_slot, IID_IUnknown};
    use crate::dxgi::{adapter::new_adapter, CreateDXGIFactory, IID_IDXGIFactory};
    use std::ptr::null;

    #[test]
    fn get_layered_device_size_validates_and_sums_builtin_layers() {
        unsafe {
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(null(), CREATION_ARGS_SIZE),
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
            // Wrong struct size rejected.
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&valid as *const LayeredDeviceCreationArgs).cast(),
                    0x34
                ),
                LAYERED_SIZE_ERROR
            );
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&valid as *const LayeredDeviceCreationArgs).cast(),
                    0x3c
                ),
                LAYERED_SIZE_ERROR
            );
            // Null layer_ids / layer_indices rejected.
            let no_ids = LayeredDeviceCreationArgs {
                layer_ids: 0,
                layer_indices: indices.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&no_ids as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );
            let no_idx = LayeredDeviceCreationArgs {
                layer_ids: ids.as_ptr() as usize,
                layer_indices: 0,
                ..Default::default()
            };
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&no_idx as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );
            // Out-of-range layer index rejected.
            let bad_idx = [999_999u32];
            let oob = LayeredDeviceCreationArgs {
                layer_ids: ids.as_ptr() as usize,
                layer_indices: bad_idx.as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&oob as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                LAYERED_SIZE_ERROR
            );

            // Unaligned 56-byte args buffer: full [0x0, 0x40, 0xFFFFFFFF] stack.
            let mut raw = [0xAAu8; CREATION_ARGS_SIZE + 2];
            let unaligned = raw.as_mut_ptr().add(1).cast::<LayeredDeviceCreationArgs>();
            unaligned.write_unaligned(valid);
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(unaligned.cast(), CREATION_ARGS_SIZE),
                OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );
            assert_eq!((raw[0], raw[CREATION_ARGS_SIZE + 1]), (0xAA, 0xAA));

            // Inner DXGI + Core stack: [0x40, 0xFFFFFFFF].
            let dxgi_args = LayeredDeviceCreationArgs {
                layer_ids: ids[1..].as_ptr() as usize,
                layer_indices: indices[1..].as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&dxgi_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                DXGI_LAYER_SIZE + CORE_LAYER_SIZE
            );

            // Leaf Core layer: [0xFFFFFFFF].
            let core_args = LayeredDeviceCreationArgs {
                layer_ids: ids[2..].as_ptr() as usize,
                layer_indices: indices[2..].as_ptr() as usize,
                ..Default::default()
            };
            assert_eq!(
                D3D11CoreGetLayeredDeviceSize(
                    (&core_args as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE
                ),
                CORE_LAYER_SIZE
            );
        }
    }

    #[test]
    fn create_layered_device_validation_and_genuine_metal_device() {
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
                creation_flags: 0x20, // D3D11_CREATE_DEVICE_BGRA_SUPPORT
                feature_level: types::D3D_FEATURE_LEVEL_10_1,
                ..Default::default()
            };

            // NULL ppDevice -> E_UNEXPECTED.
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    (&base as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &types::IID_ID3D11Device,
                    null_mut(),
                ),
                E_UNEXPECTED
            );

            // Unaligned output slot is zeroed on E_INVALIDARG.
            let mut out_raw = [0xCDu8; 10];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    null(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &types::IID_ID3D11Device,
                    out_ptr,
                ),
                E_INVALIDARG
            );
            assert!(out_ptr.read_unaligned().is_null());
            assert_eq!((out_raw[0], out_raw[9]), (0xCD, 0xCD));

            // Direct inner DXGI/Core call without layer memory or outer -> E_UNEXPECTED.
            let inner_only = LayeredDeviceCreationArgs {
                layer_ids: ids[2..].as_ptr() as usize,
                layer_indices: indices[2..].as_ptr() as usize,
                ..Default::default()
            };
            let mut dev = 0x1234usize as *mut c_void;
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    (&inner_only as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &types::IID_ID3D11Device,
                    &mut dev,
                ),
                E_UNEXPECTED
            );
            assert!(dev.is_null());

            // Outermost with non-null outer -> E_INVALIDARG.
            let mut dummy_outer = 0u64;
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    (&base as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    (&mut dummy_outer as *mut u64).cast(),
                    &types::IID_ID3D11Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );

            // Unsupported feature level -> E_INVALIDARG.
            let bad_fl = LayeredDeviceCreationArgs {
                feature_level: 0xDEAD_BEEF,
                ..base
            };
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    (&bad_fl as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &types::IID_ID3D11Device,
                    &mut dev,
                ),
                E_INVALIDARG
            );

            // Non-genuine adapter pointer -> E_NOINTERFACE.
            let mut fake_adapter = [0u64; 8];
            let bad_adapter = LayeredDeviceCreationArgs {
                adapter: fake_adapter.as_mut_ptr() as usize,
                ..base
            };
            assert_eq!(
                D3D11CoreCreateLayeredDevice(
                    (&bad_adapter as *const LayeredDeviceCreationArgs).cast(),
                    CREATION_ARGS_SIZE,
                    null_mut(),
                    &types::IID_ID3D11Device,
                    &mut dev,
                ),
                E_NOINTERFACE
            );

            if d3d12_metal::metal::device().is_some()
                && std::env::var("PORT_D3D11").as_deref() != Ok("0")
            {
                let mut factory: *mut c_void = null_mut();
                assert_eq!(CreateDXGIFactory(&IID_IDXGIFactory, &mut factory), S_OK);
                let adapter = new_adapter(factory.cast()).cast::<c_void>();

                // A copied COM header cannot confer ownership of the adapter.
                fake_adapter[0] = adapter.cast::<u64>().read_unaligned();
                assert_eq!(
                    D3D11CoreCreateLayeredDevice(
                        (&bad_adapter as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &types::IID_ID3D11Device,
                        &mut dev
                    ),
                    E_NOINTERFACE
                );
                std::hint::black_box(fake_adapter);
                let with_adapter = LayeredDeviceCreationArgs {
                    adapter: adapter as usize,
                    ..base
                };

                // Unknown IID returns E_NOINTERFACE and null out pointer.
                let bogus_iid = guid("11111111-2222-3333-4444-555555555555");
                assert_eq!(
                    D3D11CoreCreateLayeredDevice(
                        (&with_adapter as *const LayeredDeviceCreationArgs).cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &bogus_iid,
                        &mut dev,
                    ),
                    E_NOINTERFACE
                );
                assert!(dev.is_null());

                // Genuine ID3D11Device creation via unaligned args and output.
                let mut args_raw = [0x55u8; CREATION_ARGS_SIZE + 2];
                let unaligned_args = args_raw
                    .as_mut_ptr()
                    .add(1)
                    .cast::<LayeredDeviceCreationArgs>();
                unaligned_args.write_unaligned(with_adapter);

                assert_eq!(
                    D3D11CoreCreateLayeredDevice(
                        unaligned_args.cast(),
                        CREATION_ARGS_SIZE,
                        null_mut(),
                        &types::IID_ID3D11Device,
                        out_ptr,
                    ),
                    S_OK
                );
                let created = out_ptr.read_unaligned();
                assert!(!created.is_null());
                let core = device::device_core_from_ptr(created).expect("genuine DeviceCore");
                assert_eq!(core.feature_level, types::D3D_FEATURE_LEVEL_10_1);
                assert_eq!(core.creation_flags, 0x20);
                drop(core); // Release the test's Arc before checking COM lifetimes.

                // Query IDXGIDevice and verify preserved adapter identity.
                let mut dxgi_dev: *mut c_void = null_mut();
                assert_eq!(
                    com_call_qi(created, &types::IID_IDXGIDevice, &mut dxgi_dev),
                    S_OK
                );
                let mut queried_adapter: *mut c_void = null_mut();
                assert_eq!(
                    com_call_slot(
                        dxgi_dev,
                        7,
                        std::ptr::addr_of_mut!(queried_adapter) as u64,
                        0,
                        0,
                    ),
                    S_OK
                );
                assert_eq!(queried_adapter, adapter);
                com_call_release(queried_adapter);
                com_call_release(dxgi_dev);

                // Query IUnknown succeeds.
                let mut unk: *mut c_void = null_mut();
                assert_eq!(com_call_qi(created, &IID_IUnknown, &mut unk), S_OK);
                com_call_release(unk);
                com_call_release(created);

                assert_eq!(com_call_release(adapter), 0);
                assert_eq!(com_call_release(factory), 0);
            }
        }
    }

    #[test]
    fn d3d11_exports_layered_device_without_wine_stub() {
        for name in [
            "D3D11CoreGetLayeredDeviceSize",
            "D3D11CoreCreateLayeredDevice",
        ] {
            let ptr = crate::lookup("d3d11.dll", name);
            assert!(ptr.is_some(), "d3d11.dll missing export {name}");
            assert!(
                !crate::is_wine_stub(ptr.unwrap()),
                "d3d11.dll!{name} still wired as wine stub"
            );
        }
    }
}
