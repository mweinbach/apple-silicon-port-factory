// Ported from Wine 11.23 dlls/d3d10/ (LGPL-2.1-or-later)
//! d3d10.dll: Direct3D 10 runtime exports (`D3D10CreateDevice`,
//! `D3D10CreateDeviceAndSwapChain`, `D3D10CreateBlob`, `D3D10CompileShader`,
//! `D3D10DisassembleShader`, `D3D10PreprocessShader`, `D3D10ReflectShader`,
//! `D3D10Get*SignatureBlob`, `D3D10GetShaderDebugInfo`,
//! `D3D10Get*ShaderProfile`, `D3D10StateBlockMask*`, `D3D10CreateStateBlock`,
//! `D3D10CompileEffectFromMemory`, `D3D10CreateEffectFromMemory`,
//! `D3D10CreateEffectPoolFromMemory`, `D3D10DisassembleEffect`) backed by
//! `crate::misc::d3d10core` and `crate::misc::d3dcompiler_47`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, name_iid, qi_helper,
    register_vtable_once, write_null_out, ComObj, Guid,
};
use crate::d3d12::blob;
use crate::dxgi::swapchain::SwapChainDesc;
use crate::misc::d3d10core::{
    self, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT,
    D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT,
    D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT, D3D10_SDK_VERSION,
    D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT, D3D10_SO_BUFFER_SLOT_COUNT, D3D10_VIEWPORT,
    D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1,
};
use crate::misc::d3dcompiler_47;
use crate::types::*;
use crate::user32::RECT;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (<d3d10effect.idl>, <d3d10shader.idl>)
// ---------------------------------------------------------------------------

pub const IID_ID3D10StateBlock: Guid = guid("0803425a-57f5-4dd6-9465-a87570834a08");
pub const IID_ID3D10Effect: Guid = guid("51b0ca8b-ec0b-4519-870d-8ee1cb5017c7");
pub const IID_ID3D10EffectPool: Guid = guid("9537ab04-3250-412e-8213-fcd2f8677933");
pub const IID_ID3D10ShaderReflection: Guid = guid("d40e20b6-f8f7-42ad-ab20-4baf8f15dfaa");

// D3D_BLOB_PART constants for d3dcompiler_47::D3DGetBlobPart
const D3D_BLOB_INPUT_SIGNATURE_BLOB: u32 = 0;
const D3D_BLOB_OUTPUT_SIGNATURE_BLOB: u32 = 1;
const D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB: u32 = 2;
const D3D_BLOB_DEBUG_INFO: u32 = 5;

// D3D10_DEVICE_STATE_TYPES
pub const D3D10_DST_SO_BUFFERS: u32 = 1;
pub const D3D10_DST_OM_RENDER_TARGETS: u32 = 2;
pub const D3D10_DST_OM_DEPTH_STENCIL_STATE: u32 = 3;
pub const D3D10_DST_OM_BLEND_STATE: u32 = 4;
pub const D3D10_DST_VS: u32 = 5;
pub const D3D10_DST_VS_SAMPLERS: u32 = 6;
pub const D3D10_DST_VS_SHADER_RESOURCES: u32 = 7;
pub const D3D10_DST_VS_CONSTANT_BUFFERS: u32 = 8;
pub const D3D10_DST_GS: u32 = 9;
pub const D3D10_DST_GS_SAMPLERS: u32 = 10;
pub const D3D10_DST_GS_SHADER_RESOURCES: u32 = 11;
pub const D3D10_DST_GS_CONSTANT_BUFFERS: u32 = 12;
pub const D3D10_DST_PS: u32 = 13;
pub const D3D10_DST_PS_SAMPLERS: u32 = 14;
pub const D3D10_DST_PS_SHADER_RESOURCES: u32 = 15;
pub const D3D10_DST_PS_CONSTANT_BUFFERS: u32 = 16;
pub const D3D10_DST_IA_VERTEX_BUFFERS: u32 = 17;
pub const D3D10_DST_IA_INDEX_BUFFER: u32 = 18;
pub const D3D10_DST_IA_INPUT_LAYOUT: u32 = 19;
pub const D3D10_DST_IA_PRIMITIVE_TOPOLOGY: u32 = 20;
pub const D3D10_DST_RS_VIEWPORTS: u32 = 21;
pub const D3D10_DST_RS_SCISSOR_RECTS: u32 = 22;
pub const D3D10_DST_RS_RASTERIZER_STATE: u32 = 23;
pub const D3D10_DST_PREDICATION: u32 = 24;

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        d3d10core::register_names();
        name_iid(IID_ID3D10StateBlock, "ID3D10StateBlock");
        name_iid(IID_ID3D10Effect, "ID3D10Effect");
        name_iid(IID_ID3D10EffectPool, "ID3D10EffectPool");
        name_iid(IID_ID3D10ShaderReflection, "ID3D10ShaderReflection");
    });
}

// ---------------------------------------------------------------------------
// D3D10_STATE_BLOCK_MASK (exact 76-byte layout)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct D3D10_STATE_BLOCK_MASK {
    pub vs: u8,
    pub vs_samplers: [u8; 2],
    pub vs_shader_resources: [u8; 16],
    pub vs_constant_buffers: [u8; 2],
    pub gs: u8,
    pub gs_samplers: [u8; 2],
    pub gs_shader_resources: [u8; 16],
    pub gs_constant_buffers: [u8; 2],
    pub ps: u8,
    pub ps_samplers: [u8; 2],
    pub ps_shader_resources: [u8; 16],
    pub ps_constant_buffers: [u8; 2],
    pub ia_vertex_buffers: [u8; 2],
    pub ia_index_buffer: u8,
    pub ia_input_layout: u8,
    pub ia_primitive_topology: u8,
    pub om_render_targets: u8,
    pub om_depth_stencil_state: u8,
    pub om_blend_state: u8,
    pub rs_viewports: u8,
    pub rs_scissor_rects: u8,
    pub rs_rasterizer_state: u8,
    pub so_buffers: u8,
    pub predication: u8,
}
const _: () = assert!(std::mem::size_of::<D3D10_STATE_BLOCK_MASK>() == 76);

impl Default for D3D10_STATE_BLOCK_MASK {
    fn default() -> Self {
        Self {
            vs: 0,
            vs_samplers: [0; 2],
            vs_shader_resources: [0; 16],
            vs_constant_buffers: [0; 2],
            gs: 0,
            gs_samplers: [0; 2],
            gs_shader_resources: [0; 16],
            gs_constant_buffers: [0; 2],
            ps: 0,
            ps_samplers: [0; 2],
            ps_shader_resources: [0; 16],
            ps_constant_buffers: [0; 2],
            ia_vertex_buffers: [0; 2],
            ia_index_buffer: 0,
            ia_input_layout: 0,
            ia_primitive_topology: 0,
            om_render_targets: 0,
            om_depth_stencil_state: 0,
            om_blend_state: 0,
            rs_viewports: 0,
            rs_scissor_rects: 0,
            rs_rasterizer_state: 0,
            so_buffers: 0,
            predication: 0,
        }
    }
}

fn mask_set_bits(field: &mut [u8], field_bits: u32, start_bit: u32, count: u32) -> HRESULT {
    if start_bit >= field_bits || field_bits - start_bit < count {
        return E_INVALIDARG;
    }
    for bit in start_bit..(start_bit + count) {
        field[(bit >> 3) as usize] |= 1u8 << (bit & 7);
    }
    S_OK
}

fn mask_clear_bits(field: &mut [u8], field_bits: u32, start_bit: u32, count: u32) -> HRESULT {
    if start_bit >= field_bits || field_bits - start_bit < count {
        return E_INVALIDARG;
    }
    for bit in start_bit..(start_bit + count) {
        field[(bit >> 3) as usize] &= !(1u8 << (bit & 7));
    }
    S_OK
}

fn mask_get_bit(field: &[u8], field_bits: u32, idx: u32) -> BOOL {
    if idx >= field_bits {
        return FALSE;
    }
    if (field[(idx >> 3) as usize] & (1u8 << (idx & 7))) != 0 {
        TRUE
    } else {
        FALSE
    }
}

fn mask_field_mut(mask: &mut D3D10_STATE_BLOCK_MASK, state_type: u32) -> Option<(&mut [u8], u32)> {
    match state_type {
        D3D10_DST_SO_BUFFERS => Some((std::slice::from_mut(&mut mask.so_buffers), 1)),
        D3D10_DST_OM_RENDER_TARGETS => Some((std::slice::from_mut(&mut mask.om_render_targets), 1)),
        D3D10_DST_OM_DEPTH_STENCIL_STATE => {
            Some((std::slice::from_mut(&mut mask.om_depth_stencil_state), 1))
        }
        D3D10_DST_OM_BLEND_STATE => Some((std::slice::from_mut(&mut mask.om_blend_state), 1)),
        D3D10_DST_VS => Some((std::slice::from_mut(&mut mask.vs), 1)),
        D3D10_DST_VS_SAMPLERS => Some((&mut mask.vs_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_VS_SHADER_RESOURCES => Some((&mut mask.vs_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_VS_CONSTANT_BUFFERS => Some((&mut mask.vs_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_GS => Some((std::slice::from_mut(&mut mask.gs), 1)),
        D3D10_DST_GS_SAMPLERS => Some((&mut mask.gs_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_GS_SHADER_RESOURCES => Some((&mut mask.gs_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_GS_CONSTANT_BUFFERS => Some((&mut mask.gs_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_PS => Some((std::slice::from_mut(&mut mask.ps), 1)),
        D3D10_DST_PS_SAMPLERS => Some((&mut mask.ps_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_PS_SHADER_RESOURCES => Some((&mut mask.ps_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_PS_CONSTANT_BUFFERS => Some((&mut mask.ps_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_IA_VERTEX_BUFFERS => Some((&mut mask.ia_vertex_buffers, D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_IA_INDEX_BUFFER => Some((std::slice::from_mut(&mut mask.ia_index_buffer), 1)),
        D3D10_DST_IA_INPUT_LAYOUT => Some((std::slice::from_mut(&mut mask.ia_input_layout), 1)),
        D3D10_DST_IA_PRIMITIVE_TOPOLOGY => {
            Some((std::slice::from_mut(&mut mask.ia_primitive_topology), 1))
        }
        D3D10_DST_RS_VIEWPORTS => Some((std::slice::from_mut(&mut mask.rs_viewports), 1)),
        D3D10_DST_RS_SCISSOR_RECTS => Some((std::slice::from_mut(&mut mask.rs_scissor_rects), 1)),
        D3D10_DST_RS_RASTERIZER_STATE => {
            Some((std::slice::from_mut(&mut mask.rs_rasterizer_state), 1))
        }
        D3D10_DST_PREDICATION => Some((std::slice::from_mut(&mut mask.predication), 1)),
        _ => None,
    }
}

fn mask_field_ref(mask: &D3D10_STATE_BLOCK_MASK, state_type: u32) -> Option<(&[u8], u32)> {
    match state_type {
        D3D10_DST_SO_BUFFERS => Some((std::slice::from_ref(&mask.so_buffers), 1)),
        D3D10_DST_OM_RENDER_TARGETS => Some((std::slice::from_ref(&mask.om_render_targets), 1)),
        D3D10_DST_OM_DEPTH_STENCIL_STATE => {
            Some((std::slice::from_ref(&mask.om_depth_stencil_state), 1))
        }
        D3D10_DST_OM_BLEND_STATE => Some((std::slice::from_ref(&mask.om_blend_state), 1)),
        D3D10_DST_VS => Some((std::slice::from_ref(&mask.vs), 1)),
        D3D10_DST_VS_SAMPLERS => Some((&mask.vs_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_VS_SHADER_RESOURCES => Some((&mask.vs_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_VS_CONSTANT_BUFFERS => Some((&mask.vs_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_GS => Some((std::slice::from_ref(&mask.gs), 1)),
        D3D10_DST_GS_SAMPLERS => Some((&mask.gs_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_GS_SHADER_RESOURCES => Some((&mask.gs_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_GS_CONSTANT_BUFFERS => Some((&mask.gs_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_PS => Some((std::slice::from_ref(&mask.ps), 1)),
        D3D10_DST_PS_SAMPLERS => Some((&mask.ps_samplers, D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT as u32)),
        D3D10_DST_PS_SHADER_RESOURCES => Some((&mask.ps_shader_resources, D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_PS_CONSTANT_BUFFERS => Some((&mask.ps_constant_buffers, D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT as u32)),
        D3D10_DST_IA_VERTEX_BUFFERS => Some((&mask.ia_vertex_buffers, D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT as u32)),
        D3D10_DST_IA_INDEX_BUFFER => Some((std::slice::from_ref(&mask.ia_index_buffer), 1)),
        D3D10_DST_IA_INPUT_LAYOUT => Some((std::slice::from_ref(&mask.ia_input_layout), 1)),
        D3D10_DST_IA_PRIMITIVE_TOPOLOGY => {
            Some((std::slice::from_ref(&mask.ia_primitive_topology), 1))
        }
        D3D10_DST_RS_VIEWPORTS => Some((std::slice::from_ref(&mask.rs_viewports), 1)),
        D3D10_DST_RS_SCISSOR_RECTS => Some((std::slice::from_ref(&mask.rs_scissor_rects), 1)),
        D3D10_DST_RS_RASTERIZER_STATE => {
            Some((std::slice::from_ref(&mask.rs_rasterizer_state), 1))
        }
        D3D10_DST_PREDICATION => Some((std::slice::from_ref(&mask.predication), 1)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// ID3D10StateBlock (7 vtable slots)
// ---------------------------------------------------------------------------

struct SavedState {
    vs: *mut c_void,
    vs_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    vs_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    vs_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
    gs: *mut c_void,
    gs_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    gs_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    gs_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
    ps: *mut c_void,
    ps_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    ps_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    ps_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
    ia_il: *mut c_void,
    ia_vbs: [*mut c_void; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_vb_strides: [u32; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_vb_offsets: [u32; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_ib: *mut c_void,
    ia_ib_format: u32,
    ia_ib_offset: u32,
    ia_topology: u32,
    om_rtvs: [*mut c_void; D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT],
    om_dsv: *mut c_void,
    om_bs: *mut c_void,
    om_blend_factor: [f32; 4],
    om_sample_mask: u32,
    om_dss: *mut c_void,
    om_stencil_ref: u32,
    so_targets: [*mut c_void; D3D10_SO_BUFFER_SLOT_COUNT],
    so_offsets: [u32; D3D10_SO_BUFFER_SLOT_COUNT],
    rs_state: *mut c_void,
    rs_viewports: [D3D10_VIEWPORT; D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE],
    rs_vp_count: u32,
    rs_scissors: [RECT; D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE],
    rs_scissor_count: u32,
    predicate: *mut c_void,
    predicate_value: BOOL,
}
unsafe impl Send for SavedState {}
unsafe impl Sync for SavedState {}

impl Default for SavedState {
    fn default() -> Self {
        Self {
            vs: std::ptr::null_mut(),
            vs_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            vs_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            vs_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            gs: std::ptr::null_mut(),
            gs_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            gs_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            gs_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            ps: std::ptr::null_mut(),
            ps_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            ps_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            ps_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            ia_il: std::ptr::null_mut(),
            ia_vbs: [std::ptr::null_mut(); D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_vb_strides: [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_vb_offsets: [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_ib: std::ptr::null_mut(),
            ia_ib_format: 0,
            ia_ib_offset: 0,
            ia_topology: 0,
            om_rtvs: [std::ptr::null_mut(); D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT],
            om_dsv: std::ptr::null_mut(),
            om_bs: std::ptr::null_mut(),
            om_blend_factor: [1.0; 4],
            om_sample_mask: 0xFFFF_FFFF,
            om_dss: std::ptr::null_mut(),
            om_stencil_ref: 0,
            so_targets: [std::ptr::null_mut(); D3D10_SO_BUFFER_SLOT_COUNT],
            so_offsets: [0; D3D10_SO_BUFFER_SLOT_COUNT],
            rs_state: std::ptr::null_mut(),
            rs_viewports: [D3D10_VIEWPORT::default(); D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE],
            rs_vp_count: 0,
            rs_scissors: [RECT::new(0, 0, 0, 0); D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE],
            rs_scissor_count: 0,
            predicate: std::ptr::null_mut(),
            predicate_value: FALSE,
        }
    }
}

impl SavedState {
    fn take_all_ptrs(&mut self) -> Vec<*mut c_void> {
        let mut v = Vec::new();
        fn take1(v: &mut Vec<*mut c_void>, p: &mut *mut c_void) {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                v.push(old);
            }
        }
        fn take_s(v: &mut Vec<*mut c_void>, s: &mut [*mut c_void]) {
            for p in s.iter_mut() {
                let old = std::mem::replace(p, std::ptr::null_mut());
                if !old.is_null() {
                    v.push(old);
                }
            }
        }
        take1(&mut v, &mut self.vs);
        take_s(&mut v, &mut self.vs_cbs);
        take_s(&mut v, &mut self.vs_srvs);
        take_s(&mut v, &mut self.vs_samplers);
        take1(&mut v, &mut self.gs);
        take_s(&mut v, &mut self.gs_cbs);
        take_s(&mut v, &mut self.gs_srvs);
        take_s(&mut v, &mut self.gs_samplers);
        take1(&mut v, &mut self.ps);
        take_s(&mut v, &mut self.ps_cbs);
        take_s(&mut v, &mut self.ps_srvs);
        take_s(&mut v, &mut self.ps_samplers);
        take1(&mut v, &mut self.ia_il);
        take_s(&mut v, &mut self.ia_vbs);
        take1(&mut v, &mut self.ia_ib);
        take_s(&mut v, &mut self.om_rtvs);
        take1(&mut v, &mut self.om_dsv);
        take1(&mut v, &mut self.om_bs);
        take1(&mut v, &mut self.om_dss);
        take_s(&mut v, &mut self.so_targets);
        take1(&mut v, &mut self.rs_state);
        take1(&mut v, &mut self.predicate);
        v
    }
}

struct D3d10StateBlock {
    device: *mut c_void,
    mask: D3D10_STATE_BLOCK_MASK,
    saved: Mutex<SavedState>,
}
unsafe impl Send for D3d10StateBlock {}
unsafe impl Sync for D3d10StateBlock {}

impl Drop for D3d10StateBlock {
    fn drop(&mut self) {
        let ptrs = {
            let mut g = self.saved.lock().unwrap_or_else(|e| e.into_inner());
            g.take_all_ptrs()
        };
        unsafe {
            for p in ptrs {
                com_call_release(p);
            }
            if !self.device.is_null() {
                com_call_release(self.device);
            }
        }
    }
}

type PStateBlock = *mut ComObj<D3d10StateBlock>;

#[inline]
fn bit_is_set(bytes: &[u8], idx: usize) -> bool {
    (bytes[idx >> 3] & (1u8 << (idx & 7))) != 0
}

unsafe fn call_dev_slot(dev: *mut c_void, slot: usize, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) {
    let vtbl = std::ptr::read_unaligned(dev as *const *const usize);
    if vtbl.is_null() {
        return;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method != 0 {
        let _ = crate::call_guest8(method, dev as u64, a1, a2, a3, a4, a5, 0, 0);
    }
}

unsafe extern "win64" fn sb_qi(
    this: PStateBlock,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D10StateBlock])
}

unsafe extern "win64" fn sb_capture(this: PStateBlock) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let dev = inner.device;
    let mask = inner.mask;

    // Capture into a fresh SavedState OUTSIDE the mutex (no COM calls while locked!).
    let mut cap = SavedState::default();
    if mask.vs != 0 {
        call_dev_slot(dev, 43, &mut cap.vs as *mut _ as u64, 0, 0, 0, 0);
    }
    for i in 0..D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT {
        if bit_is_set(&mask.vs_constant_buffers, i) {
            call_dev_slot(dev, 39, i as u64, 1, &mut cap.vs_cbs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT {
        if bit_is_set(&mask.vs_shader_resources, i) {
            call_dev_slot(dev, 51, i as u64, 1, &mut cap.vs_srvs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT {
        if bit_is_set(&mask.vs_samplers, i) {
            call_dev_slot(dev, 52, i as u64, 1, &mut cap.vs_samplers[i] as *mut _ as u64, 0, 0);
        }
    }
    if mask.gs != 0 {
        call_dev_slot(dev, 49, &mut cap.gs as *mut _ as u64, 0, 0, 0, 0);
    }
    for i in 0..D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT {
        if bit_is_set(&mask.gs_constant_buffers, i) {
            call_dev_slot(dev, 48, i as u64, 1, &mut cap.gs_cbs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT {
        if bit_is_set(&mask.gs_shader_resources, i) {
            call_dev_slot(dev, 54, i as u64, 1, &mut cap.gs_srvs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT {
        if bit_is_set(&mask.gs_samplers, i) {
            call_dev_slot(dev, 55, i as u64, 1, &mut cap.gs_samplers[i] as *mut _ as u64, 0, 0);
        }
    }
    if mask.ps != 0 {
        call_dev_slot(dev, 41, &mut cap.ps as *mut _ as u64, 0, 0, 0, 0);
    }
    for i in 0..D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT {
        if bit_is_set(&mask.ps_constant_buffers, i) {
            call_dev_slot(dev, 44, i as u64, 1, &mut cap.ps_cbs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT {
        if bit_is_set(&mask.ps_shader_resources, i) {
            call_dev_slot(dev, 40, i as u64, 1, &mut cap.ps_srvs[i] as *mut _ as u64, 0, 0);
        }
    }
    for i in 0..D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT {
        if bit_is_set(&mask.ps_samplers, i) {
            call_dev_slot(dev, 42, i as u64, 1, &mut cap.ps_samplers[i] as *mut _ as u64, 0, 0);
        }
    }
    if mask.ia_input_layout != 0 {
        call_dev_slot(dev, 45, &mut cap.ia_il as *mut _ as u64, 0, 0, 0, 0);
    }
    for i in 0..D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT {
        if bit_is_set(&mask.ia_vertex_buffers, i) {
            call_dev_slot(
                dev,
                46,
                i as u64,
                1,
                &mut cap.ia_vbs[i] as *mut _ as u64,
                &mut cap.ia_vb_strides[i] as *mut _ as u64,
                &mut cap.ia_vb_offsets[i] as *mut _ as u64,
            );
        }
    }
    if mask.ia_index_buffer != 0 {
        call_dev_slot(
            dev,
            47,
            &mut cap.ia_ib as *mut _ as u64,
            &mut cap.ia_ib_format as *mut _ as u64,
            &mut cap.ia_ib_offset as *mut _ as u64,
            0,
            0,
        );
    }
    if mask.ia_primitive_topology != 0 {
        call_dev_slot(dev, 50, &mut cap.ia_topology as *mut _ as u64, 0, 0, 0, 0);
    }
    if mask.om_render_targets != 0 {
        call_dev_slot(
            dev,
            56,
            D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT as u64,
            cap.om_rtvs.as_mut_ptr() as u64,
            &mut cap.om_dsv as *mut _ as u64,
            0,
            0,
        );
    }
    if mask.om_blend_state != 0 {
        call_dev_slot(
            dev,
            57,
            &mut cap.om_bs as *mut _ as u64,
            cap.om_blend_factor.as_mut_ptr() as u64,
            &mut cap.om_sample_mask as *mut _ as u64,
            0,
            0,
        );
    }
    if mask.om_depth_stencil_state != 0 {
        call_dev_slot(
            dev,
            58,
            &mut cap.om_dss as *mut _ as u64,
            &mut cap.om_stencil_ref as *mut _ as u64,
            0,
            0,
            0,
        );
    }
    if mask.so_buffers != 0 {
        call_dev_slot(
            dev,
            59,
            D3D10_SO_BUFFER_SLOT_COUNT as u64,
            cap.so_targets.as_mut_ptr() as u64,
            cap.so_offsets.as_mut_ptr() as u64,
            0,
            0,
        );
    }
    if mask.rs_rasterizer_state != 0 {
        call_dev_slot(dev, 60, &mut cap.rs_state as *mut _ as u64, 0, 0, 0, 0);
    }
    if mask.rs_viewports != 0 {
        cap.rs_vp_count = D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE as u32;
        call_dev_slot(
            dev,
            61,
            &mut cap.rs_vp_count as *mut _ as u64,
            cap.rs_viewports.as_mut_ptr() as u64,
            0,
            0,
            0,
        );
    }
    if mask.rs_scissor_rects != 0 {
        cap.rs_scissor_count = D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE as u32;
        call_dev_slot(
            dev,
            62,
            &mut cap.rs_scissor_count as *mut _ as u64,
            cap.rs_scissors.as_mut_ptr() as u64,
            0,
            0,
            0,
        );
    }
    if mask.predication != 0 {
        call_dev_slot(
            dev,
            53,
            &mut cap.predicate as *mut _ as u64,
            &mut cap.predicate_value as *mut _ as u64,
            0,
            0,
            0,
        );
    }

    let old_ptrs = {
        let mut g = inner.saved.lock().unwrap_or_else(|e| e.into_inner());
        let mut prev = std::mem::replace(&mut *g, cap);
        prev.take_all_ptrs()
    };
    for p in old_ptrs {
        com_call_release(p);
    }
    S_OK
}

unsafe extern "win64" fn sb_apply(this: PStateBlock) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let dev = inner.device;
    let mask = inner.mask;

    // Snapshot raw pointers under lock, release lock, then apply via COM calls.
    let (
        vs, vs_cbs, vs_srvs, vs_samplers,
        gs, gs_cbs, gs_srvs, gs_samplers,
        ps, ps_cbs, ps_srvs, ps_samplers,
        ia_il, ia_vbs, ia_vb_strides, ia_vb_offsets, ia_ib, ia_ib_format, ia_ib_offset, ia_topology,
        om_rtvs, om_dsv, om_bs, om_blend_factor, om_sample_mask, om_dss, om_stencil_ref,
        so_targets, so_offsets, rs_state, rs_viewports, rs_vp_count, rs_scissors, rs_scissor_count,
        predicate, predicate_value,
    ) = {
        let g = inner.saved.lock().unwrap_or_else(|e| e.into_inner());
        (
            g.vs, g.vs_cbs, g.vs_srvs, g.vs_samplers,
            g.gs, g.gs_cbs, g.gs_srvs, g.gs_samplers,
            g.ps, g.ps_cbs, g.ps_srvs, g.ps_samplers,
            g.ia_il, g.ia_vbs, g.ia_vb_strides, g.ia_vb_offsets, g.ia_ib, g.ia_ib_format, g.ia_ib_offset, g.ia_topology,
            g.om_rtvs, g.om_dsv, g.om_bs, g.om_blend_factor, g.om_sample_mask, g.om_dss, g.om_stencil_ref,
            g.so_targets, g.so_offsets, g.rs_state, g.rs_viewports, g.rs_vp_count, g.rs_scissors, g.rs_scissor_count,
            g.predicate, g.predicate_value,
        )
    };

    if mask.vs != 0 {
        call_dev_slot(dev, 7, vs as u64, 0, 0, 0, 0);
    }
    for (i, &p) in vs_cbs.iter().enumerate() {
        if bit_is_set(&mask.vs_constant_buffers, i) {
            call_dev_slot(dev, 3, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in vs_srvs.iter().enumerate() {
        if bit_is_set(&mask.vs_shader_resources, i) {
            call_dev_slot(dev, 19, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in vs_samplers.iter().enumerate() {
        if bit_is_set(&mask.vs_samplers, i) {
            call_dev_slot(dev, 20, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    if mask.gs != 0 {
        call_dev_slot(dev, 17, gs as u64, 0, 0, 0, 0);
    }
    for (i, &p) in gs_cbs.iter().enumerate() {
        if bit_is_set(&mask.gs_constant_buffers, i) {
            call_dev_slot(dev, 16, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in gs_srvs.iter().enumerate() {
        if bit_is_set(&mask.gs_shader_resources, i) {
            call_dev_slot(dev, 22, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in gs_samplers.iter().enumerate() {
        if bit_is_set(&mask.gs_samplers, i) {
            call_dev_slot(dev, 23, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    if mask.ps != 0 {
        call_dev_slot(dev, 5, ps as u64, 0, 0, 0, 0);
    }
    for (i, &p) in ps_cbs.iter().enumerate() {
        if bit_is_set(&mask.ps_constant_buffers, i) {
            call_dev_slot(dev, 10, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in ps_srvs.iter().enumerate() {
        if bit_is_set(&mask.ps_shader_resources, i) {
            call_dev_slot(dev, 4, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    for (i, &p) in ps_samplers.iter().enumerate() {
        if bit_is_set(&mask.ps_samplers, i) {
            call_dev_slot(dev, 6, i as u64, 1, &p as *const _ as u64, 0, 0);
        }
    }
    if mask.ia_input_layout != 0 {
        call_dev_slot(dev, 11, ia_il as u64, 0, 0, 0, 0);
    }
    for i in 0..D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT {
        if bit_is_set(&mask.ia_vertex_buffers, i) {
            call_dev_slot(
                dev,
                12,
                i as u64,
                1,
                &ia_vbs[i] as *const _ as u64,
                &ia_vb_strides[i] as *const _ as u64,
                &ia_vb_offsets[i] as *const _ as u64,
            );
        }
    }
    if mask.ia_index_buffer != 0 {
        call_dev_slot(dev, 13, ia_ib as u64, ia_ib_format as u64, ia_ib_offset as u64, 0, 0);
    }
    if mask.ia_primitive_topology != 0 {
        call_dev_slot(dev, 18, ia_topology as u64, 0, 0, 0, 0);
    }
    if mask.om_render_targets != 0 {
        call_dev_slot(
            dev,
            24,
            D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT as u64,
            om_rtvs.as_ptr() as u64,
            om_dsv as u64,
            0,
            0,
        );
    }
    if mask.om_blend_state != 0 {
        call_dev_slot(
            dev,
            25,
            om_bs as u64,
            om_blend_factor.as_ptr() as u64,
            om_sample_mask as u64,
            0,
            0,
        );
    }
    if mask.om_depth_stencil_state != 0 {
        call_dev_slot(dev, 26, om_dss as u64, om_stencil_ref as u64, 0, 0, 0);
    }
    if mask.so_buffers != 0 {
        call_dev_slot(
            dev,
            27,
            D3D10_SO_BUFFER_SLOT_COUNT as u64,
            so_targets.as_ptr() as u64,
            so_offsets.as_ptr() as u64,
            0,
            0,
        );
    }
    if mask.rs_rasterizer_state != 0 {
        call_dev_slot(dev, 29, rs_state as u64, 0, 0, 0, 0);
    }
    if mask.rs_viewports != 0 {
        call_dev_slot(dev, 30, rs_vp_count as u64, rs_viewports.as_ptr() as u64, 0, 0, 0);
    }
    if mask.rs_scissor_rects != 0 {
        call_dev_slot(dev, 31, rs_scissor_count as u64, rs_scissors.as_ptr() as u64, 0, 0, 0);
    }
    if mask.predication != 0 {
        call_dev_slot(dev, 21, predicate as u64, predicate_value as u64, 0, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn sb_release_all_device_objects(this: PStateBlock) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ptrs = {
        let mut g = ComObj::inner(this)
            .saved
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.take_all_ptrs()
    };
    for p in ptrs {
        com_call_release(p);
    }
    S_OK
}

unsafe extern "win64" fn sb_get_device(this: PStateBlock, out_dev: *mut *mut c_void) -> HRESULT {
    write_null_out(out_dev);
    if this.is_null() || out_dev.is_null() {
        return E_INVALIDARG;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        com_call_add_ref(dev);
    }
    std::ptr::write_unaligned(out_dev, dev);
    S_OK
}

fn stateblock_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sb_qi as *const () as usize,
            com_add_ref::<D3d10StateBlock> as *const () as usize,
            com_release::<D3d10StateBlock> as *const () as usize,
            sb_capture as *const () as usize,
            sb_apply as *const () as usize,
            sb_release_all_device_objects as *const () as usize,
            sb_get_device as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ID3D10ShaderReflection wrapper over d3dcompiler_47::D3DReflect
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3D10_SHADER_DESC {
    pub version: u32,
    pub creator: LPCSTR,
    pub flags: u32,
    pub constant_buffers: u32,
    pub bound_resources: u32,
    pub input_parameters: u32,
    pub output_parameters: u32,
    pub instruction_count: u32,
    pub temp_register_count: u32,
    pub temp_array_count: u32,
    pub def_count: u32,
    pub dcl_count: u32,
    pub texture_normal_instructions: u32,
    pub texture_load_instructions: u32,
    pub texture_comp_instructions: u32,
    pub texture_bias_instructions: u32,
    pub texture_gradient_instructions: u32,
    pub float_instruction_count: u32,
    pub int_instruction_count: u32,
    pub uint_instruction_count: u32,
    pub static_flow_control_count: u32,
    pub dynamic_flow_control_count: u32,
    pub macro_instruction_count: u32,
    pub array_instruction_count: u32,
    pub cut_instruction_count: u32,
    pub emit_instruction_count: u32,
    pub gs_output_topology: u32,
    pub gs_max_output_vertex_count: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_SHADER_DESC>() == 120);

pub(super) mod compiler_reflection;

struct D3d10ShaderReflection {
    inner11: *mut c_void,
    sdk: u32,
    level9: bool,
}
unsafe impl Send for D3d10ShaderReflection {}
unsafe impl Sync for D3d10ShaderReflection {}

impl Drop for D3d10ShaderReflection {
    fn drop(&mut self) {
        unsafe {
            if !self.inner11.is_null() {
                com_call_release(self.inner11);
            }
        }
    }
}

type PRefl10 = *mut ComObj<D3d10ShaderReflection>;

unsafe extern "win64" fn refl10_qi(
    this: PRefl10,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D10ShaderReflection])
}

unsafe extern "win64" fn refl10_get_desc(
    this: PRefl10,
    out: *mut D3D10_SHADER_DESC,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // D3D11_SHADER_DESC is 160 bytes and begins with the exact 120-byte D3D10_SHADER_DESC prefix.
    let mut buf = [0u8; 168];
    let hr = crate::com::com_call_slot(
        ComObj::inner(this).inner11,
        3,
        buf.as_mut_ptr() as u64,
        0,
        0,
    );
    if hr == S_OK {
        std::ptr::copy_nonoverlapping(
            buf.as_ptr(),
            out as *mut u8,
            std::mem::size_of::<D3D10_SHADER_DESC>(),
        );
    }
    hr
}

unsafe extern "win64" fn refl10_get_cb_by_index(this: PRefl10, index: u32) -> *mut c_void {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let inner11 = ComObj::inner(this).inner11;
    let vt = std::ptr::read_unaligned(inner11 as *const *const usize);
    let m = std::ptr::read_unaligned(vt.add(4));
    crate::call_guest8(m, inner11 as u64, index as u64, 0, 0, 0, 0, 0, 0) as usize as *mut c_void
}

unsafe extern "win64" fn refl10_get_cb_by_name(this: PRefl10, name: LPCSTR) -> *mut c_void {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let inner11 = ComObj::inner(this).inner11;
    let vt = std::ptr::read_unaligned(inner11 as *const *const usize);
    let m = std::ptr::read_unaligned(vt.add(5));
    crate::call_guest8(m, inner11 as u64, name as u64, 0, 0, 0, 0, 0, 0) as usize as *mut c_void
}

unsafe extern "win64" fn refl10_get_res_binding(
    this: PRefl10,
    index: u32,
    out: *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    crate::com::com_call_slot(ComObj::inner(this).inner11, 6, index as u64, out as u64, 0)
}

unsafe extern "win64" fn refl10_get_input_param(
    this: PRefl10,
    index: u32,
    out: *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let mut buf = [0u8; 40];
    let hr = crate::com::com_call_slot(
        ComObj::inner(this).inner11,
        7,
        index as u64,
        buf.as_mut_ptr() as u64,
        0,
    );
    if hr == S_OK {
        std::ptr::copy_nonoverlapping(buf.as_ptr(), out as *mut u8, 32);
    }
    hr
}

unsafe extern "win64" fn refl10_get_output_param(
    this: PRefl10,
    index: u32,
    out: *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let mut buf = [0u8; 40];
    let hr = crate::com::com_call_slot(
        ComObj::inner(this).inner11,
        8,
        index as u64,
        buf.as_mut_ptr() as u64,
        0,
    );
    if hr == S_OK {
        std::ptr::copy_nonoverlapping(buf.as_ptr(), out as *mut u8, 32);
    }
    hr
}

fn refl10_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            refl10_qi as *const () as usize,
            com_add_ref::<D3d10ShaderReflection> as *const () as usize,
            com_release::<D3d10ShaderReflection> as *const () as usize,
            refl10_get_desc as *const () as usize,
            refl10_get_cb_by_index as *const () as usize,
            refl10_get_cb_by_name as *const () as usize,
            refl10_get_res_binding as *const () as usize,
            refl10_get_input_param as *const () as usize,
            refl10_get_output_param as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ID3D10Effect & ID3D10EffectPool (with non-null invalid sentinels)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3D10_EFFECT_DESC {
    pub is_child_effect: BOOL,
    pub constant_buffers: u32,
    pub shared_constant_buffers: u32,
    pub global_variables: u32,
    pub shared_global_variables: u32,
    pub techniques: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_EFFECT_DESC>() == 24);

// Non-IUnknown sentinel for invalid ID3D10EffectVariable / ConstantBuffer / Technique / Type
unsafe extern "win64" fn sentinel_is_valid(_this: *mut c_void) -> BOOL {
    FALSE
}
unsafe extern "win64" fn sentinel_ret_self(this: *mut c_void) -> *mut c_void {
    this
}
unsafe extern "win64" fn sentinel_fail(_this: *mut c_void) -> HRESULT {
    E_FAIL
}
unsafe extern "win64" fn sentinel_null(_this: *mut c_void) -> *mut c_void {
    std::ptr::null_mut()
}

#[repr(C)]
struct InvalidSentinel {
    vtbl: *const usize,
}
unsafe impl Send for InvalidSentinel {}
unsafe impl Sync for InvalidSentinel {}

fn invalid_effect_sentinel() -> *mut c_void {
    static VTBL: OnceLock<[usize; 32]> = OnceLock::new();
    static OBJ: OnceLock<InvalidSentinel> = OnceLock::new();
    let vtbl = register_vtable_once(&VTBL, || {
        let mut t = [sentinel_fail as *const () as usize; 32];
        t[0] = sentinel_is_valid as *const () as usize; // IsValid() -> FALSE
        t[1] = sentinel_ret_self as *const () as usize; // GetType() / GetDesc() fallback
        t[2] = sentinel_fail as *const () as usize;     // GetDesc() -> E_FAIL
        t[3] = sentinel_ret_self as *const () as usize; // GetAnnotationByIndex / GetPassByIndex
        t[4] = sentinel_ret_self as *const () as usize; // GetAnnotationByName / GetPassByName
        t[5] = sentinel_null as *const () as usize;     // GetMemberName
        t
    });
    let s = OBJ.get_or_init(|| InvalidSentinel { vtbl });
    s as *const InvalidSentinel as *mut c_void
}

struct D3d10Effect {
    device: *mut c_void,
    is_pool: bool,
    is_child: bool,
    optimized: AtomicBool,
    bytecode: Vec<u8>,
}
unsafe impl Send for D3d10Effect {}
unsafe impl Sync for D3d10Effect {}

impl Drop for D3d10Effect {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                com_call_release(self.device);
            }
        }
    }
}

type PEffect = *mut ComObj<D3d10Effect>;

unsafe extern "win64" fn effect_qi(
    this: PEffect,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D10Effect])
}

unsafe extern "win64" fn effect_is_valid(this: PEffect) -> BOOL {
    if this.is_null() { FALSE } else { TRUE }
}

unsafe extern "win64" fn effect_is_pool(this: PEffect) -> BOOL {
    if this.is_null() || !ComObj::inner(this).is_pool { FALSE } else { TRUE }
}

unsafe extern "win64" fn effect_get_device(this: PEffect, out_dev: *mut *mut c_void) -> HRESULT {
    write_null_out(out_dev);
    if this.is_null() || out_dev.is_null() {
        return E_INVALIDARG;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        com_call_add_ref(dev);
    }
    std::ptr::write_unaligned(out_dev, dev);
    S_OK
}

unsafe extern "win64" fn effect_get_desc(this: PEffect, out: *mut D3D10_EFFECT_DESC) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    std::ptr::write_unaligned(
        out,
        D3D10_EFFECT_DESC {
            is_child_effect: if inner.is_child { TRUE } else { FALSE },
            constant_buffers: 0,
            shared_constant_buffers: 0,
            global_variables: 0,
            shared_global_variables: 0,
            techniques: 0,
        },
    );
    S_OK
}

unsafe extern "win64" fn effect_lookup_invalid(_this: PEffect, _arg: usize) -> *mut c_void {
    invalid_effect_sentinel()
}

unsafe extern "win64" fn effect_optimize(this: PEffect) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).optimized.store(true, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn effect_is_optimized(this: PEffect) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if ComObj::inner(this).optimized.load(Ordering::Acquire) {
        TRUE
    } else {
        FALSE
    }
}

fn effect_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            effect_qi as *const () as usize,
            com_add_ref::<D3d10Effect> as *const () as usize,
            com_release::<D3d10Effect> as *const () as usize,
            effect_is_valid as *const () as usize,
            effect_is_pool as *const () as usize,
            effect_get_device as *const () as usize,
            effect_get_desc as *const () as usize,
            effect_lookup_invalid as *const () as usize, // GetConstantBufferByIndex
            effect_lookup_invalid as *const () as usize, // GetConstantBufferByName
            effect_lookup_invalid as *const () as usize, // GetVariableByIndex
            effect_lookup_invalid as *const () as usize, // GetVariableByName
            effect_lookup_invalid as *const () as usize, // GetVariableBySemantic
            effect_lookup_invalid as *const () as usize, // GetTechniqueByIndex
            effect_lookup_invalid as *const () as usize, // GetTechniqueByName
            effect_optimize as *const () as usize,
            effect_is_optimized as *const () as usize,
        ]
    })
}

struct D3d10EffectPool {
    effect: PEffect,
}
unsafe impl Send for D3d10EffectPool {}
unsafe impl Sync for D3d10EffectPool {}

impl Drop for D3d10EffectPool {
    fn drop(&mut self) {
        unsafe {
            if !self.effect.is_null() {
                ComObj::release(self.effect);
            }
        }
    }
}

type PEffectPool = *mut ComObj<D3d10EffectPool>;

unsafe extern "win64" fn pool_qi(
    this: PEffectPool,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D10EffectPool])
}

unsafe extern "win64" fn pool_as_effect(this: PEffectPool) -> *mut c_void {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    ComObj::inner(this).effect as *mut c_void
}

fn effect_pool_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pool_qi as *const () as usize,
            com_add_ref::<D3d10EffectPool> as *const () as usize,
            com_release::<D3d10EffectPool> as *const () as usize,
            pool_as_effect as *const () as usize,
        ]
    })
}

fn is_valid_effect_bytecode(data: &[u8]) -> bool {
    // Accepts DXBC container ("DXBC") or raw FX10 binary header (0xFEFF_1001 / 0xFEFF_1011).
    if data.len() >= 32 && &data[0..4] == b"DXBC" {
        return true;
    }
    if data.len() >= 4 {
        let tag = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        if tag == 0xFEFF_1001 || tag == 0xFEFF_1011 {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d10.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn D3D10CreateDevice(
    adapter: *mut c_void,
    driver_type: u32,
    swrast: *mut c_void,
    flags: u32,
    sdk_version: u32,
    out_device: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_device);
    if sdk_version != D3D10_SDK_VERSION {
        return E_INVALIDARG;
    }
    if out_device.is_null() {
        return E_INVALIDARG;
    }
    d3d10core::create_d3d10_device_and_swapchain(
        adapter,
        driver_type,
        swrast,
        flags,
        D3D_FEATURE_LEVEL_10_0,
        std::ptr::null(),
        std::ptr::null_mut(),
        out_device,
    )
}

pub unsafe extern "win64" fn D3D10CreateDeviceAndSwapChain(
    adapter: *mut c_void,
    driver_type: u32,
    swrast: *mut c_void,
    flags: u32,
    sdk_version: u32,
    swapchain_desc: *const SwapChainDesc,
    out_swapchain: *mut *mut c_void,
    out_device: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_swapchain);
    write_null_out(out_device);
    if sdk_version != D3D10_SDK_VERSION {
        return E_INVALIDARG;
    }
    d3d10core::create_d3d10_device_and_swapchain(
        adapter,
        driver_type,
        swrast,
        flags,
        D3D_FEATURE_LEVEL_10_0,
        swapchain_desc,
        out_swapchain,
        out_device,
    )
}

pub unsafe extern "win64" fn D3D10CreateBlob(
    num_bytes: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DCreateBlob(num_bytes, out_blob)
}

pub unsafe extern "win64" fn D3D10CompileShader(
    src_data: *const c_void,
    src_len: usize,
    filename: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    function_name: LPCSTR,
    profile: LPCSTR,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_error_msgs: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DCompile(
        src_data,
        src_len,
        filename,
        defines,
        include,
        function_name,
        profile,
        flags,
        0,
        out_shader,
        out_error_msgs,
    )
}

pub unsafe extern "win64" fn D3D10DisassembleShader(
    shader: *const c_void,
    bytecode_len: usize,
    enable_color_code: BOOL,
    comments: LPCSTR,
    out_disassembly: *mut *mut c_void,
) -> HRESULT {
    let flags = if enable_color_code != 0 { 1 } else { 0 };
    d3dcompiler_47::D3DDisassemble(shader, bytecode_len, flags, comments, out_disassembly)
}

pub unsafe extern "win64" fn D3D10PreprocessShader(
    src_data: *const c_void,
    src_len: usize,
    filename: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    out_shader_text: *mut *mut c_void,
    out_error_msgs: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DPreprocess(
        src_data,
        src_len,
        filename,
        defines,
        include,
        out_shader_text,
        out_error_msgs,
    )
}

pub unsafe extern "win64" fn D3D10ReflectShader(
    shader_bytecode: *const c_void,
    bytecode_len: usize,
    out_reflector: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_reflector);
    if shader_bytecode.is_null()
        || bytecode_len == 0
        || bytecode_len > u32::MAX as usize
        || out_reflector.is_null()
    {
        return E_INVALIDARG;
    }
    let bytes = std::slice::from_raw_parts(shader_bytecode.cast::<u8>(), bytecode_len);
    let Some(inner11) = d3dcompiler_47::reflect_for_d3d10(bytes) else {
        return E_FAIL;
    };
    let obj = ComObj::new(
        refl10_vtbl(),
        D3d10ShaderReflection { inner11, sdk: 0, level9: false },
    );
    std::ptr::write_unaligned(out_reflector, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn D3D10GetInputSignatureBlob(
    shader_bytecode: *const c_void,
    bytecode_len: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DGetBlobPart(
        shader_bytecode,
        bytecode_len,
        D3D_BLOB_INPUT_SIGNATURE_BLOB,
        0,
        out_blob,
    )
}

pub unsafe extern "win64" fn D3D10GetOutputSignatureBlob(
    shader_bytecode: *const c_void,
    bytecode_len: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DGetBlobPart(
        shader_bytecode,
        bytecode_len,
        D3D_BLOB_OUTPUT_SIGNATURE_BLOB,
        0,
        out_blob,
    )
}

pub unsafe extern "win64" fn D3D10GetInputAndOutputSignatureBlob(
    shader_bytecode: *const c_void,
    bytecode_len: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DGetBlobPart(
        shader_bytecode,
        bytecode_len,
        D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB,
        0,
        out_blob,
    )
}

pub unsafe extern "win64" fn D3D10GetShaderDebugInfo(
    shader_bytecode: *const c_void,
    bytecode_len: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DGetBlobPart(
        shader_bytecode,
        bytecode_len,
        D3D_BLOB_DEBUG_INFO,
        0,
        out_blob,
    )
}

pub unsafe extern "win64" fn D3D10GetVertexShaderProfile(device: *mut c_void) -> LPCSTR {
    if d3d10core::device_feature_level(device) == Some(D3D_FEATURE_LEVEL_10_1) {
        c"vs_4_1".as_ptr() as LPCSTR
    } else {
        c"vs_4_0".as_ptr() as LPCSTR
    }
}

pub unsafe extern "win64" fn D3D10GetGeometryShaderProfile(device: *mut c_void) -> LPCSTR {
    if d3d10core::device_feature_level(device) == Some(D3D_FEATURE_LEVEL_10_1) {
        c"gs_4_1".as_ptr() as LPCSTR
    } else {
        c"gs_4_0".as_ptr() as LPCSTR
    }
}

pub unsafe extern "win64" fn D3D10GetPixelShaderProfile(device: *mut c_void) -> LPCSTR {
    if d3d10core::device_feature_level(device) == Some(D3D_FEATURE_LEVEL_10_1) {
        c"ps_4_1".as_ptr() as LPCSTR
    } else {
        c"ps_4_0".as_ptr() as LPCSTR
    }
}

pub unsafe extern "win64" fn D3D10GetVersion() -> u32 {
    D3D10_SDK_VERSION
}

pub unsafe extern "win64" fn D3D10RegisterLayers() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3D10StateBlockMaskUnion(
    mask_x: *const D3D10_STATE_BLOCK_MASK,
    mask_y: *const D3D10_STATE_BLOCK_MASK,
    result: *mut D3D10_STATE_BLOCK_MASK,
) -> HRESULT {
    if mask_x.is_null() || mask_y.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let a = std::slice::from_raw_parts(mask_x as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let b = std::slice::from_raw_parts(mask_y as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let mut out = [0u8; std::mem::size_of::<D3D10_STATE_BLOCK_MASK>()];
    for i in 0..out.len() {
        out[i] = a[i] | b[i];
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), result as *mut u8, out.len());
    S_OK
}

pub unsafe extern "win64" fn D3D10StateBlockMaskIntersect(
    mask_x: *const D3D10_STATE_BLOCK_MASK,
    mask_y: *const D3D10_STATE_BLOCK_MASK,
    result: *mut D3D10_STATE_BLOCK_MASK,
) -> HRESULT {
    if mask_x.is_null() || mask_y.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let a = std::slice::from_raw_parts(mask_x as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let b = std::slice::from_raw_parts(mask_y as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let mut out = [0u8; std::mem::size_of::<D3D10_STATE_BLOCK_MASK>()];
    for i in 0..out.len() {
        out[i] = a[i] & b[i];
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), result as *mut u8, out.len());
    S_OK
}

pub unsafe extern "win64" fn D3D10StateBlockMaskDifference(
    mask_x: *const D3D10_STATE_BLOCK_MASK,
    mask_y: *const D3D10_STATE_BLOCK_MASK,
    result: *mut D3D10_STATE_BLOCK_MASK,
) -> HRESULT {
    if mask_x.is_null() || mask_y.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let a = std::slice::from_raw_parts(mask_x as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let b = std::slice::from_raw_parts(mask_y as *const u8, std::mem::size_of::<D3D10_STATE_BLOCK_MASK>());
    let mut out = [0u8; std::mem::size_of::<D3D10_STATE_BLOCK_MASK>()];
    for i in 0..out.len() {
        out[i] = a[i] ^ b[i];
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), result as *mut u8, out.len());
    S_OK
}

pub unsafe extern "win64" fn D3D10StateBlockMaskEnableCapture(
    mask: *mut D3D10_STATE_BLOCK_MASK,
    state_type: u32,
    range_start: u32,
    range_length: u32,
) -> HRESULT {
    if mask.is_null() {
        return E_INVALIDARG;
    }
    let mut m = std::ptr::read_unaligned(mask);
    let Some((field, bits)) = mask_field_mut(&mut m, state_type) else {
        return E_INVALIDARG;
    };
    let hr = mask_set_bits(field, bits, range_start, range_length);
    if hr == S_OK {
        std::ptr::write_unaligned(mask, m);
    }
    hr
}

pub unsafe extern "win64" fn D3D10StateBlockMaskDisableCapture(
    mask: *mut D3D10_STATE_BLOCK_MASK,
    state_type: u32,
    range_start: u32,
    range_length: u32,
) -> HRESULT {
    if mask.is_null() {
        return E_INVALIDARG;
    }
    let mut m = std::ptr::read_unaligned(mask);
    let Some((field, bits)) = mask_field_mut(&mut m, state_type) else {
        return E_INVALIDARG;
    };
    let hr = mask_clear_bits(field, bits, range_start, range_length);
    if hr == S_OK {
        std::ptr::write_unaligned(mask, m);
    }
    hr
}

pub unsafe extern "win64" fn D3D10StateBlockMaskEnableAll(
    mask: *mut D3D10_STATE_BLOCK_MASK,
) -> HRESULT {
    if mask.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(
        mask as *mut u8,
        0xFF,
        std::mem::size_of::<D3D10_STATE_BLOCK_MASK>(),
    );
    S_OK
}

pub unsafe extern "win64" fn D3D10StateBlockMaskDisableAll(
    mask: *mut D3D10_STATE_BLOCK_MASK,
) -> HRESULT {
    if mask.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(
        mask as *mut u8,
        0x00,
        std::mem::size_of::<D3D10_STATE_BLOCK_MASK>(),
    );
    S_OK
}

pub unsafe extern "win64" fn D3D10StateBlockMaskGetSetting(
    mask: *const D3D10_STATE_BLOCK_MASK,
    state_type: u32,
    entry: u32,
) -> BOOL {
    if mask.is_null() {
        return FALSE;
    }
    let m = std::ptr::read_unaligned(mask);
    let Some((field, bits)) = mask_field_ref(&m, state_type) else {
        return FALSE;
    };
    mask_get_bit(field, bits, entry)
}

pub unsafe extern "win64" fn D3D10CreateStateBlock(
    device: *mut c_void,
    mask: *const D3D10_STATE_BLOCK_MASK,
    out_stateblock: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_stateblock);
    if device.is_null() || mask.is_null() || out_stateblock.is_null() {
        return E_INVALIDARG;
    }
    let m = std::ptr::read_unaligned(mask);
    com_call_add_ref(device);
    let obj = ComObj::new(
        stateblock_vtbl(),
        D3d10StateBlock {
            device,
            mask: m,
            saved: Mutex::new(SavedState::default()),
        },
    );
    std::ptr::write_unaligned(out_stateblock, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn D3D10CompileEffectFromMemory(
    data: *const c_void,
    data_size: usize,
    filename: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    hlsl_flags: u32,
    fx_flags: u32,
    out_effect: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    d3dcompiler_47::D3DCompile(
        data,
        data_size,
        filename,
        defines,
        include,
        std::ptr::null(),
        c"fx_4_0".as_ptr() as LPCSTR,
        hlsl_flags,
        fx_flags,
        out_effect,
        out_errors,
    )
}

pub unsafe extern "win64" fn D3D10CreateEffectFromMemory(
    data: *const c_void,
    data_size: usize,
    _fx_flags: u32,
    device: *mut c_void,
    effect_pool: *mut c_void,
    out_effect: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_effect);
    if data.is_null() || data_size == 0 || device.is_null() || out_effect.is_null() {
        return E_INVALIDARG;
    }
    let bytes = std::slice::from_raw_parts(data as *const u8, data_size);
    if !is_valid_effect_bytecode(bytes) {
        return E_FAIL;
    }
    com_call_add_ref(device);
    let obj = ComObj::new(
        effect_vtbl(),
        D3d10Effect {
            device,
            is_pool: false,
            is_child: !effect_pool.is_null(),
            optimized: AtomicBool::new(false),
            bytecode: bytes.to_vec(),
        },
    );
    std::ptr::write_unaligned(out_effect, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn D3D10CreateEffectPoolFromMemory(
    data: *const c_void,
    data_size: usize,
    _fx_flags: u32,
    device: *mut c_void,
    out_effect_pool: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_effect_pool);
    if data.is_null() || data_size == 0 || device.is_null() || out_effect_pool.is_null() {
        return E_INVALIDARG;
    }
    let bytes = std::slice::from_raw_parts(data as *const u8, data_size);
    if !is_valid_effect_bytecode(bytes) {
        return E_FAIL;
    }
    com_call_add_ref(device);
    let effect = ComObj::new(
        effect_vtbl(),
        D3d10Effect {
            device,
            is_pool: true,
            is_child: false,
            optimized: AtomicBool::new(false),
            bytecode: bytes.to_vec(),
        },
    );
    let pool = ComObj::new(effect_pool_vtbl(), D3d10EffectPool { effect });
    std::ptr::write_unaligned(out_effect_pool, pool as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn D3D10DisassembleEffect(
    effect: *mut c_void,
    enable_color_code: BOOL,
    out_disassembly: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_disassembly);
    if effect.is_null() || out_disassembly.is_null() {
        return E_INVALIDARG;
    }
    let Some(eff) = ComObj::<D3d10Effect>::from_iface(effect, effect_vtbl()) else {
        return E_INVALIDARG;
    };
    let text = format!(
        "// D3D10 Effect disassembly ({} bytes, color={})\n",
        eff.inner.bytecode.len(),
        enable_color_code != 0
    );
    let mut b = text.into_bytes();
    b.push(0);
    std::ptr::write_unaligned(out_disassembly, blob::new(b));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::d3d10core::{D3D10_DRIVER_TYPE_HARDWARE, IID_ID3D10Texture2D};

    #[test]
    fn d3d10_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d10.dll"))
            .expect("d3d10.dll missing");
        for name in [
            "D3D10CreateDevice",
            "D3D10CreateDeviceAndSwapChain",
            "D3D10CreateBlob",
            "D3D10CompileShader",
            "D3D10DisassembleShader",
            "D3D10ReflectShader",
            "D3D10GetInputSignatureBlob",
            "D3D10GetOutputSignatureBlob",
            "D3D10GetInputAndOutputSignatureBlob",
            "D3D10GetShaderDebugInfo",
            "D3D10StateBlockMaskDifference",
            "D3D10StateBlockMaskDisableAll",
            "D3D10StateBlockMaskDisableCapture",
            "D3D10StateBlockMaskEnableAll",
            "D3D10StateBlockMaskEnableCapture",
            "D3D10StateBlockMaskGetSetting",
            "D3D10StateBlockMaskIntersect",
            "D3D10StateBlockMaskUnion",
            "D3D10CreateStateBlock",
            "D3D10CreateEffectFromMemory",
            "D3D10CompileEffectFromMemory",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d10.dll missing export {name}"
            );
        }
    }

    #[test]
    fn stateblock_mask_operations_and_capture_apply() {
        unsafe {
            let mut m1 = D3D10_STATE_BLOCK_MASK::default();
            let mut m2 = D3D10_STATE_BLOCK_MASK::default();
            let mut out = D3D10_STATE_BLOCK_MASK::default();

            assert_eq!(D3D10StateBlockMaskDisableAll(&mut m1), S_OK);
            assert_eq!(D3D10StateBlockMaskEnableCapture(&mut m1, D3D10_DST_IA_PRIMITIVE_TOPOLOGY, 0, 1), S_OK);
            assert_eq!(D3D10StateBlockMaskEnableCapture(&mut m1, D3D10_DST_VS_CONSTANT_BUFFERS, 2, 4), S_OK);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_IA_PRIMITIVE_TOPOLOGY, 0), TRUE);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_VS_CONSTANT_BUFFERS, 3), TRUE);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_VS_CONSTANT_BUFFERS, 6), FALSE);

            // Out of bounds fails cleanly
            assert_eq!(D3D10StateBlockMaskEnableCapture(&mut m1, D3D10_DST_VS_CONSTANT_BUFFERS, 14, 1), E_INVALIDARG);

            assert_eq!(D3D10StateBlockMaskEnableAll(&mut m2), S_OK);
            assert_eq!(D3D10StateBlockMaskDifference(&m2, &m1, &mut out), S_OK);
            assert_eq!(D3D10StateBlockMaskGetSetting(&out, D3D10_DST_IA_PRIMITIVE_TOPOLOGY, 0), FALSE);
            assert_eq!(D3D10StateBlockMaskGetSetting(&out, D3D10_DST_PS, 0), TRUE);

            assert_eq!(D3D10StateBlockMaskIntersect(&m1, &m2, &mut out), S_OK);
            assert_eq!(out, m1);

            assert_eq!(D3D10StateBlockMaskUnion(&m1, &m2, &mut out), S_OK);
            assert_eq!(out, m2);

            assert_eq!(D3D10StateBlockMaskDisableCapture(&mut m1, D3D10_DST_VS_CONSTANT_BUFFERS, 3, 2), S_OK);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_VS_CONSTANT_BUFFERS, 2), TRUE);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_VS_CONSTANT_BUFFERS, 3), FALSE);
            assert_eq!(D3D10StateBlockMaskGetSetting(&m1, D3D10_DST_VS_CONSTANT_BUFFERS, 5), TRUE);

            // Create device + stateblock and test capture/apply of topology
            if d3d12_metal::metal::device().is_none() {
                return;
            }
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CreateDevice(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    D3D10_SDK_VERSION,
                    &mut dev,
                ),
                S_OK
            );
            let vt = *(dev as *const *const usize);
            let set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
                std::mem::transmute(*vt.add(18));
            let get_topo: unsafe extern "win64" fn(*mut c_void, *mut u32) =
                std::mem::transmute(*vt.add(50));

            set_topo(dev, 4); // TRIANGLELIST
            let mut sb: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3D10CreateStateBlock(dev, &m1, &mut sb), S_OK);
            assert_eq!(com_call_slot(sb, 3, 0, 0, 0), S_OK); // Capture
            set_topo(dev, 5); // TRIANGLESTRIP
            let mut t = 0u32;
            get_topo(dev, &mut t);
            assert_eq!(t, 5);
            assert_eq!(com_call_slot(sb, 4, 0, 0, 0), S_OK); // Apply
            get_topo(dev, &mut t);
            assert_eq!(t, 4);

            assert_eq!(com_call_release(sb), 0);
            assert_eq!(com_call_release(dev), 0);
        }
    }

    #[test]
    fn device_and_swapchain_blobs_and_effects() {
        unsafe {
            // Wrong SDK version rejected
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CreateDevice(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    999,
                    &mut dev,
                ),
                E_INVALIDARG
            );

            // Create device + swapchain, get backbuffer as ID3D10Texture2D
            if d3d12_metal::metal::device().is_none() {
                return;
            }
            let sc_desc = SwapChainDesc {
                width: 640,
                height: 480,
                refresh_num: 60,
                refresh_den: 1,
                format: 28,
                sample_count: 1,
                buffer_count: 2,
                windowed: TRUE,
                ..Default::default()
            };
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CreateDeviceAndSwapChain(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    D3D10_SDK_VERSION,
                    &sc_desc,
                    &mut sc,
                    &mut dev,
                ),
                S_OK
            );
            assert!(!sc.is_null() && !dev.is_null());

            let mut bb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    sc,
                    9, // GetBuffer
                    0,
                    &IID_ID3D10Texture2D as *const Guid as u64,
                    &mut bb as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!bb.is_null());
            assert_eq!(com_call_slot(sc, 8, 0, 0, 0), S_OK); // Present

            // Profiles
            let vs_p = crate::strings::from_ansi(D3D10GetVertexShaderProfile(dev));
            assert_eq!(vs_p, "vs_4_0");

            // Blob creation
            let mut b: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3D10CreateBlob(64, &mut b), S_OK);
            assert!(!b.is_null());
            assert_eq!(com_call_release(b), 0);

            // Effect creation with FX10 header + invalid sentinel check
            let fx10 = 0xFEFF_1001u32.to_le_bytes();
            let mut eff: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CreateEffectFromMemory(
                    fx10.as_ptr() as *const c_void,
                    fx10.len(),
                    0,
                    dev,
                    std::ptr::null_mut(),
                    &mut eff,
                ),
                S_OK
            );
            let evtbl = *(eff as *const *const usize);
            let get_var_by_name: unsafe extern "win64" fn(*mut c_void, LPCSTR) -> *mut c_void =
                std::mem::transmute(*evtbl.add(10));
            let var = get_var_by_name(eff, c"g_Missing".as_ptr() as LPCSTR);
            assert!(!var.is_null());
            let vvtbl = *(var as *const *const usize);
            let is_valid: unsafe extern "win64" fn(*mut c_void) -> BOOL =
                std::mem::transmute(*vvtbl);
            assert_eq!(is_valid(var), FALSE);

            let mut disasm: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3D10DisassembleEffect(eff, FALSE, &mut disasm), S_OK);
            assert!(!disasm.is_null());

            assert_eq!(com_call_release(disasm), 0);
            assert_eq!(com_call_release(eff), 0);
            assert_eq!(com_call_release(bb), 1);
            assert_eq!(com_call_release(sc), 0);
            assert_eq!(com_call_release(dev), 0);
        }
    }
}
