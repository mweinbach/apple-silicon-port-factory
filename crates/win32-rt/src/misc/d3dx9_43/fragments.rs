// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/shader.c, include/d3dx9shader.h.
// Copyright 2008 Luis Busquets, 2009 Matteo Bruni, 2011 Travis Athougies,
// 2014 Kai Tietz. See LICENSE-LGPL-2.1.
//! Fragment linker factories were removed in SDK 42. The device and
//! IUnknown lifetimes are independent of the fragment cache. The legacy
//! fragment object format is unsupported, so the linker remains empty.

use super::children::{create, get_device, query, Child, Object, Out};
use super::{checked_range, mesh_object::Interface, D3DERR_INVALIDCALL};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::types::{E_NOTIMPL, HRESULT};
use std::ptr::null;
use std::sync::OnceLock;

struct Linker {
    device: Interface,
    cache_bytes: u32,
    flags: u32,
}

type This = *mut ComObj<Linker>;

impl Child for Linker {
    const IID: Guid = guid("1a2c0cc2-e5b6-4ebc-9e8d-390e057811b6");
    fn device(&self) -> &Interface {
        &self.device
    }

    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 15]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query::<Self> as *const () as usize,
                com_add_ref::<Self> as *const () as usize,
                com_release::<Self> as *const () as usize,
                get_device::<Self> as *const () as usize,
                count as *const () as usize,
                by_index as *const () as usize,
                by_name as *const () as usize,
                desc as *const () as usize,
                add as *const () as usize,
                all as *const () as usize,
                fragment as *const () as usize,
                link as *const () as usize,
                link as *const () as usize,
                link as *const () as usize,
                clear as *const () as usize,
            ]
        })
    }
}

unsafe extern "win64" fn count(_this: This) -> u32 {
    0
}
unsafe extern "win64" fn by_index(_this: This, _index: u32) -> *const u8 {
    null()
}
unsafe extern "win64" fn by_name(_this: This, _name: *const u8) -> *const u8 {
    null()
}

// No handle is valid until at least one fragment has been added.
unsafe extern "win64" fn desc(_this: This, _handle: *const u8, _desc: Object) -> HRESULT {
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn add(this: This, stream: *const u32) -> HRESULT {
    if checked_range(stream, 1, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let linker = ComObj::inner(this);
    log::warn!(
        "ID3DXFragmentLinker::AddFragments unsupported bytecode (flags {:#x}, cache {} bytes)",
        linker.flags,
        linker.cache_bytes
    );
    E_NOTIMPL
}

unsafe extern "win64" fn all(_this: This, out: Out) -> HRESULT {
    if checked_range(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    log::warn!("ID3DXFragmentLinker::GetAllFragments lacks a legacy fragment encoder");
    E_NOTIMPL
}

unsafe extern "win64" fn fragment(_this: This, _handle: *const u8, _out: Out) -> HRESULT {
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn link(
    _this: This,
    _profile: *const u8,
    _flags: u32,
    _handles: *const *const u8,
    _count: u32,
    _out: Out,
    _errors: Out,
) -> HRESULT {
    log::warn!("ID3DXFragmentLinker cannot link a shader without registered fragments");
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn clear(_this: This) -> HRESULT {
    log::warn!("ID3DXFragmentLinker::ClearCache lacks a legacy fragment cache");
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DXCreateFragmentLinkerEx(
    device: Object,
    cache_bytes: u32,
    flags: u32,
    out: Out,
) -> HRESULT {
    create(device, out, |device| {
        Ok(Linker {
            device,
            cache_bytes,
            flags,
        })
    })
}

pub unsafe extern "win64" fn D3DXCreateFragmentLinker(
    device: Object,
    cache_bytes: u32,
    out: Out,
) -> HRESULT {
    D3DXCreateFragmentLinkerEx(device, cache_bytes, 0, out)
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::types::S_OK;
    use std::ptr::null_mut;

    #[test]
    fn fragment_linker_sdk_limits_identity_unaligned_outputs_and_device_lifetime() {
        let mut device = TestDevice::new();
        for sdk in 24..=43 {
            let dll = format!("d3dx9_{sdk}.dll");
            assert_eq!(
                crate::lookup(&dll, "D3DXCreateFragmentLinker").is_some(),
                sdk <= 41
            );
            assert_eq!(
                crate::lookup(&dll, "D3DXCreateFragmentLinkerEx").is_some(),
                (36..=41).contains(&sdk)
            );
        }
        unsafe {
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DXCreateFragmentLinker(null_mut(), 128, out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(bytes, [0xa5; 10]);
            assert_eq!(D3DXCreateFragmentLinkerEx(device.ptr(), 256, 1, out), S_OK);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let linker = out.read_unaligned();
            let mut same = null_mut();
            assert_eq!(com_call_qi(linker, &Linker::IID, &mut same), S_OK);
            assert_eq!(same, linker);
            assert_eq!(com_call_release(same), 1);
            assert_eq!(com_call_slot(linker, 3, 0, 0, 0), D3DERR_INVALIDCALL);
            assert_eq!(com_call_slot(linker, 3, out as u64, 0, 0), S_OK);
            assert_eq!(out.read_unaligned(), device.ptr());
            assert_eq!(device.refs(), 3);
            assert_eq!(com_call_release(device.ptr()), 2);
            assert_eq!(com_call_slot_raw(linker, 4, &[]), Some(0));
            assert_eq!(com_call_slot(linker, 8, 0, 0, 0), D3DERR_INVALIDCALL);
            assert_eq!(com_call_release(linker), 0);
            assert_eq!(device.refs(), 1);
        }
    }
}
