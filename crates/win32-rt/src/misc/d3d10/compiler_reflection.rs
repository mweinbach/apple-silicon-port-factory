//! D3DCompiler 33–39 shader reflection. The two D3D10 interfaces
//! share nine slots. The additional 10.1 getters take output pointers.
//!
//! Adapted from Wine 12.0-rc2 include/d3d10_1shader.idl and
//! libs/vkd3d/libs/vkd3d-utils/reflection.c.
//! Copyright 2009 Henri Verbeet for CodeWeavers, 2010 Rico Schüller.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, com_call_slot_raw};
use crate::kernel32::memory::{IsBadReadPtr, IsBadWritePtr};

const IID_REFLECTION1: Guid = guid("c3457783-a846-47ce-9520-cea6f66e7447");

unsafe fn writable<T>(out: *mut T) -> bool {
    !out.is_null() && IsBadWritePtr(out.cast(), std::mem::size_of::<T>()) == FALSE
}

pub(in crate::misc) unsafe fn reflect(
    sdk: u32,
    data: *const c_void,
    size: usize,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if iid.is_null() || IsBadReadPtr(iid.cast(), 16) != FALSE {
        return E_INVALIDARG;
    }
    let (bytes, level9) = match d3dcompiler_47::compiler_10_input(data, size) {
        Ok(input) => input,
        Err(hr) => return hr,
    };
    let requested = iid.cast::<Guid>().read_unaligned();
    if requested != IID_ID3D10ShaderReflection && requested != IID_REFLECTION1 {
        return E_NOINTERFACE;
    }
    let Some(inner11) = d3dcompiler_47::reflect_for_d3d10(bytes) else {
        return E_FAIL;
    };
    register_names();
    let obj = ComObj::new(
        vtbl(),
        D3d10ShaderReflection {
            inner11,
            sdk,
            level9,
        },
    );
    out.write_unaligned(obj.cast());
    S_OK
}

unsafe extern "win64" fn query(this: PRefl10, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    if iid.is_null() || IsBadReadPtr(iid.cast(), 16) != FALSE {
        write_null_out(out);
        return E_POINTER;
    }
    qi_helper(
        this,
        iid,
        out,
        &[IID_ID3D10ShaderReflection, IID_REFLECTION1],
    )
}

unsafe fn signature(this: PRefl10, slot: usize, index: u32, out: *mut u8) -> HRESULT {
    // D3D10 ends after the two mask bytes. Do not copy D3D11's stream
    // or minimum precision into the caller's padding or following field.
    const END: usize = 26;
    if this.is_null() || out.is_null() || IsBadWritePtr(out.cast(), END) != FALSE {
        return E_INVALIDARG;
    }
    let object = ComObj::inner(this);
    let mut desc = [0u8; 40];
    let hr = com_call_slot(
        object.inner11,
        slot,
        index as u64,
        desc.as_mut_ptr() as u64,
        0,
    );
    if hr == S_OK {
        // Earlier SDKs report D3D_NAME_UNDEFINED for SV_Target and above.
        if object.sdk < 35 && u32::from_le_bytes(desc[16..20].try_into().unwrap()) >= 64 {
            desc[16..20].fill(0);
        }
        std::ptr::copy_nonoverlapping(desc.as_ptr(), out, END);
    }
    hr
}

unsafe extern "win64" fn input(this: PRefl10, index: u32, out: *mut u8) -> HRESULT {
    signature(this, 7, index, out)
}

unsafe extern "win64" fn output(this: PRefl10, index: u32, out: *mut u8) -> HRESULT {
    signature(this, 8, index, out)
}

unsafe extern "win64" fn variable(this: PRefl10, name: LPCSTR) -> *mut c_void {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    com_call_slot_raw(ComObj::inner(this).inner11, 10, &[name as u64]).unwrap_or(0) as *mut c_void
}

unsafe extern "win64" fn binding(this: PRefl10, name: LPCSTR, out: *mut c_void) -> HRESULT {
    // D3D10 and D3D11 use the same 40-byte resource binding descriptor.
    if this.is_null() || !writable(out.cast::<[u8; 40]>()) {
        return E_INVALIDARG;
    }
    com_call_slot(ComObj::inner(this).inner11, 11, name as u64, out as u64, 0)
}

unsafe fn scalar(this: PRefl10, slot: usize, out: *mut u32) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let Some(value) = com_call_slot_raw(ComObj::inner(this).inner11, slot, &[]) else {
        return E_FAIL;
    };
    out.write_unaligned(value as u32);
    S_OK
}

unsafe extern "win64" fn mov(this: PRefl10, out: *mut u32) -> HRESULT {
    scalar(this, 12, out)
}

unsafe extern "win64" fn movc(this: PRefl10, out: *mut u32) -> HRESULT {
    scalar(this, 13, out)
}

unsafe extern "win64" fn conversions(this: PRefl10, out: *mut u32) -> HRESULT {
    scalar(this, 14, out)
}

unsafe extern "win64" fn bitwise(this: PRefl10, out: *mut u32) -> HRESULT {
    scalar(this, 15, out)
}

unsafe extern "win64" fn gs_input(this: PRefl10, out: *mut u32) -> HRESULT {
    scalar(this, 16, out)
}

unsafe extern "win64" fn level9(this: PRefl10, out: *mut BOOL) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(BOOL::from(ComObj::inner(this).level9));
    S_OK
}

unsafe extern "win64" fn sample_frequency(this: PRefl10, out: *mut BOOL) -> HRESULT {
    scalar(this, 17, out.cast())
}

fn vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            com_add_ref::<D3d10ShaderReflection> as *const () as usize,
            com_release::<D3d10ShaderReflection> as *const () as usize,
            refl10_get_desc as *const () as usize,
            refl10_get_cb_by_index as *const () as usize,
            refl10_get_cb_by_name as *const () as usize,
            refl10_get_res_binding as *const () as usize,
            input as *const () as usize,
            output as *const () as usize,
            variable as *const () as usize,
            binding as *const () as usize,
            mov as *const () as usize,
            movc as *const () as usize,
            conversions as *const () as usize,
            bitwise as *const () as usize,
            gs_input as *const () as usize,
            level9 as *const () as usize,
            sample_frequency as *const () as usize,
        ]
    })
}
