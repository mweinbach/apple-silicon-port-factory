//! Wine 12 dlls/wined3d/shader.c object and local constant contracts.
//! The native translators validate stage linkage and lower the supplied
//! bytes. NO3D executes checked SM4/SM5 compute shaders on CPU; graphics
//! draws remain fixed-function.
use super::*;
use dxil_metal::{native_dxbc, native_sm13, CompileOptions, CompileRequest, ShaderStage};

pub(super) struct Shader {
    pub device: usize,
    pub kind: u32,
    parent: Parent,
    pub code: Vec<u8>,
    pub inputs: Vec<u32>,
    _source: String,
    local: Vec<Option<[u32; 4]>>,
}
const STAGES: [ShaderStage; 6] = [
    ShaderStage::Fragment,
    ShaderStage::Vertex,
    ShaderStage::Geometry,
    ShaderStage::Hull,
    ShaderStage::Domain,
    ShaderStage::Compute,
];
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct StreamOutputElement {
    pub stream_idx: u32,
    pub semantic_name: usize,
    pub semantic_idx: u32,
    pub component_idx: u8,
    pub component_count: u8,
    pub output_slot: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct StreamOutputDesc {
    pub elements: usize,
    pub element_count: u32,
    pub buffer_strides: [u32; 4],
    pub buffer_stride_count: u32,
    pub rasterizer_stream_idx: u32,
}

const _: () = assert!(
    std::mem::size_of::<StreamOutputElement>() == 24
        && std::mem::offset_of!(StreamOutputElement, semantic_name) == 8
        && std::mem::offset_of!(StreamOutputElement, semantic_idx) == 16
        && std::mem::size_of::<StreamOutputDesc>() == 40
        && std::mem::offset_of!(StreamOutputDesc, element_count) == 8
        && std::mem::offset_of!(StreamOutputDesc, buffer_stride_count) == 28
        && std::mem::offset_of!(StreamOutputDesc, rasterizer_stream_idx) == 32
);

fn legacy_error(expected: ShaderStage, e: native_sm13::Error) -> i32 {
    if e.kind == native_sm13::ErrorKind::Unsupported {
        log::warn!("wined3d_shader_create: unsupported legacy {expected:?} shader bytecode: {e}");
        NOT_AVAILABLE
    } else {
        INVALID
    }
}

unsafe fn shader_create(
    device: usize,
    kind: u32,
    desc: usize,
    so: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    if !is::<Device>(device) || !output::<usize>(dst) {
        return INVALID;
    }
    let Some([address, size]) = read::<[usize; 2]>(desc) else {
        return INVALID;
    };
    let expected = STAGES[kind as usize];
    if so != 0 {
        let Some(so_desc) = read::<StreamOutputDesc>(so) else {
            return INVALID;
        };
        if so_desc.buffer_stride_count > 4
            || so_desc.element_count > 128
            || (so_desc.rasterizer_stream_idx >= 4 && so_desc.rasterizer_stream_idx != u32::MAX)
            || so_desc.buffer_strides[..so_desc.buffer_stride_count as usize]
                .iter()
                .any(|&s| s % 4 != 0 || s > 2048)
        {
            return INVALID;
        }
        if so_desc.element_count != 0 {
            let Some(elems) =
                array::<StreamOutputElement>(so_desc.elements, so_desc.element_count, 128)
            else {
                return INVALID;
            };
            for e in elems {
                let _ = e.semantic_idx;
                if e.stream_idx >= 4
                    || e.output_slot >= 4
                    || e.component_count == 0
                    || e.component_count > 4
                    || e.component_idx.saturating_add(e.component_count) > 4
                    || (e.semantic_name != 0 && !valid(e.semantic_name, 1, false))
                {
                    return INVALID;
                }
            }
        }
        if so_desc.element_count != 0
            || so_desc.buffer_stride_count != 0
            || so_desc.rasterizer_stream_idx != 0
        {
            log::warn!(
                "wined3d_shader_create_gs: rejecting stream output (elements={}, strides={}, raster_stream={:#x}); NO3D feature level 5 has no stream output",
                so_desc.element_count,
                so_desc.buffer_stride_count,
                so_desc.rasterizer_stream_idx
            );
            return NOT_AVAILABLE;
        }
    }
    let (code, inputs, source, limit) = if size == usize::MAX {
        let words = match native_sm13::collect_tokens(|i| {
            read::<u32>(address.checked_add(i.checked_mul(4)?)?)
        }) {
            Ok(w) => w,
            Err(e) => return legacy_error(expected, e),
        };
        let shader = match native_sm13::translate_words(&words) {
            Ok(t) if t.version.stage == expected => t,
            Ok(_) => return INVALID,
            Err(e) => return legacy_error(expected, e),
        };
        let limit = match (kind, shader.version.major) {
            (1, _) => 256,
            (0, 1) => 8,
            (0, 2) => 32,
            (0, 3) => 224,
            _ => 0,
        };
        let inputs = shader
            .inputs
            .iter()
            .filter_map(|v| match v.register {
                native_sm13::Register::Input(i) => Some(u32::from(i)),
                _ => None,
            })
            .collect();
        (
            words.into_iter().flat_map(u32::to_le_bytes).collect(),
            inputs,
            shader.msl,
            limit,
        )
    } else {
        if !(32..=64 * 1024 * 1024).contains(&size) || !valid(address, size, false) {
            return INVALID;
        }
        let code = std::slice::from_raw_parts(address as *const u8, size).to_vec();
        let options = CompileOptions::default();
        let request = CompileRequest::new(&code, None, &options).stage(expected);
        let shader = match native_dxbc::translate(&request) {
            Ok(t) => t,
            Err(e) if e.is_unsupported() => {
                log::warn!("wined3d_shader_create: unsupported native DXBC ({expected:?}): {e}");
                return NOT_AVAILABLE;
            }
            Err(_) => return INVALID,
        };
        let inputs = shader.inputs.iter().map(|v| v.register).collect();
        (code, inputs, shader.msl, 0)
    };
    let Some(parent) = Parent::new(parent, ops) else {
        return INVALID;
    };
    write(
        dst,
        create(Shader {
            device,
            kind,
            parent,
            code,
            inputs,
            _source: source,
            local: vec![None; limit],
        }),
    );
    S_OK
}
macro_rules! shader_stage {
    ($new:ident, $kind:literal) => {
        pub unsafe extern "win64" fn $new(
            device: usize,
            desc: usize,
            parent: usize,
            ops: usize,
            dst: usize,
        ) -> i32 {
            shader_create(device, $kind, desc, 0, parent, ops, dst)
        }
    };
}
// names: wined3d_shader_create_ps wined3d_shader_create_vs wined3d_shader_create_hs wined3d_shader_create_ds wined3d_shader_create_cs
shader_stage!(wined3d_shader_create_ps, 0);
shader_stage!(wined3d_shader_create_vs, 1);
shader_stage!(wined3d_shader_create_hs, 3);
shader_stage!(wined3d_shader_create_ds, 4);
shader_stage!(wined3d_shader_create_cs, 5);
pub unsafe extern "win64" fn wined3d_shader_create_gs(
    device: usize,
    desc: usize,
    so: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    shader_create(device, 2, desc, so, parent, ops, dst)
}
// names: wined3d_shader_incref wined3d_shader_decref
ref_pair!(Shader, wined3d_shader_incref, wined3d_shader_decref);
pub unsafe extern "win64" fn wined3d_shader_get_parent(shader: usize) -> usize {
    access::<Shader, _>(shader, |s| s.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_shader_get_byte_code(
    shader: usize,
    code: usize,
    size: usize,
) -> i32 {
    access::<Shader, _>(shader, |s| {
        let required = s.code.len() as u32;
        if code == 0 {
            if !output::<u32>(size) {
                return INVALID;
            }
            write(size, required);
        } else {
            if read::<u32>(size).is_none_or(|n| n < required) || !valid(code, s.code.len(), true) {
                return INVALID;
            }
            std::ptr::copy(s.code.as_ptr(), code as *mut u8, s.code.len());
        }
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_shader_set_local_constants_float(
    shader: usize,
    start: u32,
    src: usize,
    count: u32,
) -> i32 {
    access::<Shader, _>(shader, |s| {
        let count = count.min((s.local.len() as u32).saturating_sub(start));
        let Some(values) = array::<[u32; 4]>(src, count, 256) else {
            return INVALID;
        };
        for (dst, value) in s.local.iter_mut().skip(start as usize).zip(values) {
            *dst = Some(value);
        }
        S_OK
    })
    .unwrap_or(INVALID)
}
