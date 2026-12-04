//! A D3D10 guest always sees its own objects and vtables. Each wrapper owns
//! one private D3D11 object. Only those private objects reach the shared
//! immediate context, including during Map, CopyResource and Present.

use super::*;
use crate::d3d11::state::D3d11InputLayout;
use crate::dxgi::swapchain::{FullscreenDesc, SwapChainDesc1};
use d3d12_metal::metal::queue::{ListType, Queue};
use std::sync::Arc;

pub(super) struct Renderer {
    device: ComRef,
    // Borrowed for the lifetime of the primary D3D11 device, which owns it.
    pub ctx: ctx11::PCtx,
}

impl Renderer {
    pub unsafe fn new(level: u32, flags: u32) -> Result<Self, HRESULT> {
        // PORT_D3D11 controls guest D3D11 entry points. This is a private
        // renderer for a D3D10 device, even when an app opts out of D3D11.
        t11::register_names();
        let mtl = d3d12_metal::metal::device().ok_or_else(|| {
            log::warn!(target: "d3d", "D3D10 requires a Metal 4 device");
            DXGI_ERROR_UNSUPPORTED
        })?;
        let queue = Queue::new(ListType::Direct, "D3D10 Direct queue").ok_or(E_OUTOFMEMORY)?;
        let (dev, ctx) = dev11::D3d11Device::create_pair(mtl, Arc::new(queue), level, flags)?;
        Ok(Self {
            device: ComRef(dev as usize),
            ctx,
        })
    }

    pub fn dev(&self) -> dev11::PDev {
        self.device.as_ptr().cast()
    }
}

/// Adopt the creation reference. Forward validation-only calls with a null
/// output, including the API's S_FALSE return, without making a guest object.
pub(super) fn create(
    validate_only: bool,
    f: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> Result<ComRef, HRESULT> {
    let mut p = std::ptr::null_mut();
    let hr = f(if validate_only {
        std::ptr::null_mut()
    } else {
        &mut p
    });
    if hr != S_OK {
        return Err(hr);
    }
    if p.is_null() {
        return Err(E_FAIL);
    }
    Ok(ComRef(p as usize))
}

pub(super) unsafe fn wrap_resource(device: PDevice, native: ComRef) -> Result<PRes, HRESULT> {
    let res = res11::resource_from_ptr(native.as_ptr()).ok_or(E_FAIL)?;
    // The texture descriptors share their complete repr(C) layout. Only the
    // common misc flags are accepted at creation. Use the resolved mip count
    // and dimensions, including those of an auto-sized swap-chain buffer.
    let (vt, kind) = match res.kind {
        res11::ResourceKind::Buffer(d) => (
            buffer_vtbl(),
            ResourceKind::Buffer(D3D10_BUFFER_DESC {
                byte_width: d.ByteWidth,
                usage: d.Usage,
                bind_flags: d.BindFlags,
                cpu_access_flags: d.CPUAccessFlags,
                misc_flags: d.MiscFlags,
            }),
        ),
        res11::ResourceKind::Texture1D(d) => {
            (tex1d_vtbl(), ResourceKind::Tex1D(std::mem::transmute(d)))
        }
        res11::ResourceKind::Texture2D(d) => {
            (tex2d_vtbl(), ResourceKind::Tex2D(std::mem::transmute(d)))
        }
        res11::ResourceKind::Texture3D(d) => {
            (tex3d_vtbl(), ResourceKind::Tex3D(std::mem::transmute(d)))
        }
    };
    ComObj::add_ref(device);
    Ok(ComObj::new(
        vt,
        D3d10Resource {
            device,
            kind,
            native,
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
        },
    ))
}

pub(super) unsafe fn create_resource(
    device: PDevice,
    kind: ResourceKind,
    initial: *const D3D10_SUBRESOURCE_DATA,
    out: *mut *mut c_void,
) -> HRESULT {
    use t11::{bind_flag as bind, cpu_access, usage};
    let (usage, flags, cpu, misc, layers, mips) = match kind {
        ResourceKind::Buffer(d) => (
            d.usage,
            d.bind_flags,
            d.cpu_access_flags,
            d.misc_flags,
            1,
            1,
        ),
        ResourceKind::Tex1D(d) => (
            d.usage,
            d.bind_flags,
            d.cpu_access_flags,
            d.misc_flags,
            d.array_size,
            d.mip_levels,
        ),
        ResourceKind::Tex2D(d) => (
            d.usage,
            d.bind_flags,
            d.cpu_access_flags,
            d.misc_flags,
            d.array_size,
            d.mip_levels,
        ),
        ResourceKind::Tex3D(d) => (
            d.usage,
            d.bind_flags,
            d.cpu_access_flags,
            d.misc_flags,
            d.depth,
            d.mip_levels,
        ),
    };
    // D3D10 keyed mutex and GDI flags alias unrelated D3D11 buffer flags.
    if misc & !(t11::misc_flag::GENERATE_MIPS | t11::misc_flag::TEXTURECUBE) != 0 {
        log::warn!(target: "d3d", "D3D10 resource misc flags {misc:#x} are unavailable on this device");
        return DXGI_ERROR_UNSUPPORTED;
    }
    if layers > u16::MAX as u32
        || mips > u16::MAX as u32
        || flags & !0x7f != 0
        || (flags & bind::CONSTANT_BUFFER != 0 && flags != bind::CONSTANT_BUFFER)
        || cpu & !(cpu_access::READ | cpu_access::WRITE) != 0
        || (!initial.is_null() && std::ptr::read_unaligned(initial).sys_mem.is_null())
    {
        return E_INVALIDARG;
    }
    let valid = match usage {
        usage::DEFAULT => cpu == 0,
        usage::IMMUTABLE => cpu == 0 && !initial.is_null(),
        usage::DYNAMIC => cpu == cpu_access::WRITE,
        usage::STAGING => flags == 0,
        _ => false,
    };
    if !valid {
        return E_INVALIDARG;
    }

    let dev = ComObj::inner(device).renderer.dev();
    let data = initial.cast();
    let result = create(out.is_null(), |dst| match kind {
        ResourceKind::Buffer(d) => {
            let desc = t11::D3D11_BUFFER_DESC {
                ByteWidth: d.byte_width,
                Usage: d.usage,
                BindFlags: d.bind_flags,
                CPUAccessFlags: d.cpu_access_flags,
                MiscFlags: d.misc_flags,
                StructureByteStride: 0,
            };
            dev11::create_buffer(dev, &desc, data, dst)
        }
        ResourceKind::Tex1D(d) => dev11::create_texture1d(dev, &std::mem::transmute(d), data, dst),
        ResourceKind::Tex2D(d) => dev11::create_texture2d(dev, &std::mem::transmute(d), data, dst),
        ResourceKind::Tex3D(d) => dev11::create_texture3d(dev, &std::mem::transmute(d), data, dst),
    });
    match result.and_then(|obj| wrap_resource(device, obj)) {
        Ok(p) => {
            std::ptr::write_unaligned(out, p.cast());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe fn map(
    this: PRes,
    sub: u32,
    mode: u32,
    flags: u32,
) -> Result<t11::D3D11_MAPPED_SUBRESOURCE, HRESULT> {
    if this.is_null() {
        return Err(E_INVALIDARG);
    }
    // The shared Map waits for completion, including for staging readback.
    if flags & !0x10_0000 != 0 {
        return Err(E_INVALIDARG);
    }
    if flags != 0 {
        log::warn!(target: "d3d", "D3D10 Map cannot honor DO_NOT_WAIT on the blocking readback path");
        return Err(DXGI_ERROR_UNSUPPORTED);
    }
    let r = ComObj::inner(this);
    let res = res11::resource_from_ptr(r.native.as_ptr()).ok_or(E_INVALIDARG)?;
    if res
        .mapped
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&sub)
    {
        return Err(DXGI_ERROR_INVALID_CALL);
    }
    if mode == t11::map_type::WRITE_NO_OVERWRITE
        && res.kind.bind_flags() & (t11::bind_flag::VERTEX_BUFFER | t11::bind_flag::INDEX_BUFFER)
            == 0
    {
        return Err(E_INVALIDARG);
    }
    let ctx = ComObj::inner(r.device).renderer.ctx;
    let mut mapped = t11::D3D11_MAPPED_SUBRESOURCE {
        pData: std::ptr::null_mut(),
        RowPitch: 0,
        DepthPitch: 0,
    };
    let hr = ctx11::map(ctx, r.native.as_ptr(), sub, mode, flags, &mut mapped);
    if hr == S_OK {
        Ok(mapped)
    } else {
        Err(hr)
    }
}

pub(super) unsafe fn unmap(this: PRes, sub: u32) {
    if !this.is_null() {
        let r = ComObj::inner(this);
        ctx11::unmap(ComObj::inner(r.device).renderer.ctx, r.native.as_ptr(), sub);
    }
}

pub(super) unsafe fn resource(device: PDevice, p: *mut c_void) -> Option<*mut c_void> {
    if let Some(r) = resource_from_ptr(p).filter(|r| r.inner.device == device) {
        return Some(r.inner.native.as_ptr());
    }
    log::warn!(target: "d3d", "D3D10 rejected null or foreign resource {p:?}");
    None
}

pub(super) unsafe fn create_view(
    device: PDevice,
    resource: *mut c_void,
    bind: u32,
    out: *mut *mut c_void,
    f: impl FnOnce(*mut c_void, *mut *mut c_void) -> HRESULT,
) -> HRESULT {
    write_null_out(out);
    let Some(p) = self::resource(device, resource) else {
        return E_INVALIDARG;
    };
    if !res11::resource_from_ptr(p).is_some_and(|r| r.kind.bind_flags() & bind != 0) {
        return E_INVALIDARG;
    }
    let native = match create(out.is_null(), |dst| f(p, dst)) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    // GetDesc reports the actual view, even when the guest supplied NULL.
    let p = native.as_ptr();
    let (vt, kind) = match bind {
        t11::bind_flag::SHADER_RESOURCE => {
            let d = Obj::<res11::D3d11Srv>::get(p.cast()).inner.desc;
            (
                srv_vtbl(),
                ViewKind::Srv(D3D10_SHADER_RESOURCE_VIEW_DESC {
                    format: d.Format,
                    view_dimension: d.ViewDimension,
                    union_words: d.u,
                }),
            )
        }
        t11::bind_flag::RENDER_TARGET => {
            let d = Obj::<res11::D3d11Rtv>::get(p.cast()).inner.desc;
            (
                rtv_vtbl(),
                ViewKind::Rtv(D3D10_RENDER_TARGET_VIEW_DESC {
                    format: d.Format,
                    view_dimension: d.ViewDimension,
                    union_words: d.u,
                }),
            )
        }
        t11::bind_flag::DEPTH_STENCIL => {
            let d = Obj::<res11::D3d11Dsv>::get(p.cast()).inner.desc;
            (
                dsv_vtbl(),
                ViewKind::Dsv(D3D10_DEPTH_STENCIL_VIEW_DESC {
                    format: d.Format,
                    view_dimension: d.ViewDimension,
                    union_words: d.u,
                }),
            )
        }
        _ => return E_INVALIDARG,
    };
    ComObj::add_ref(device);
    com_call_add_ref(resource);
    let view = ComObj::new(
        vt,
        D3d10View {
            device,
            resource,
            kind,
            native,
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, view.cast());
    S_OK
}

pub(super) unsafe fn create_child(
    device: PDevice,
    kind: ChildKind,
    out: *mut *mut c_void,
    f: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> HRESULT {
    let native = match create(out.is_null(), f) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let vt = match kind {
        ChildKind::InputLayout
        | ChildKind::VertexShader(_)
        | ChildKind::GeometryShader
        | ChildKind::PixelShader => plain_child_vtbl(),
        ChildKind::BlendState(..) => blend_state_vtbl(),
        _ => state_child_vtbl(),
    };
    ComObj::add_ref(device);
    let child = ComObj::new(
        vt,
        D3d10Child {
            device,
            kind,
            native,
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, child.cast());
    S_OK
}

pub(super) unsafe fn swapchain(device: PDevice, d: SwapChainDesc) -> Result<ComRef, HRESULT> {
    if d.sample_count > 1 || d.sample_quality != 0 {
        log::warn!(target: "d3d", "D3D10 multisampled swap-chain buffers require a separate resolve");
        return Err(DXGI_ERROR_UNSUPPORTED);
    }
    let core = Obj::get(ComObj::inner(device).renderer.dev()).core.clone();
    let desc = SwapChainDesc1 {
        width: d.width,
        height: d.height,
        format: d.format,
        sample_count: 1,
        buffer_usage: d.buffer_usage,
        buffer_count: d.buffer_count,
        swap_effect: d.swap_effect,
        flags: d.flags,
        ..Default::default()
    };
    let fs = FullscreenDesc {
        refresh_num: d.refresh_num,
        refresh_den: d.refresh_den,
        scanline_ordering: d.scanline_ordering,
        scaling: d.scaling,
        windowed: d.windowed,
    };
    create(false, |out| {
        sc11::create_for_d3d11(
            core,
            std::ptr::null_mut(),
            d.output_window,
            desc,
            Some(fs),
            out,
        )
    })
}

pub(super) unsafe fn draw(
    device: PDevice,
    indexed: bool,
    count: Option<u32>,
    instances: u32,
    start: u32,
    base_vertex: i32,
    start_instance: u32,
) {
    if device.is_null() || count == Some(0) || instances == 0 {
        return;
    }
    let dev = ComObj::inner(device);
    let mut st = dev.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.predicate.is_null() {
        log::warn!(target: "d3d", "D3D10 skipped a predicated draw because the query has no GPU result");
        return;
    }
    if st.vs.is_null() || !matches!(st.ia_topology, 1..=5 | 10..=13) {
        log::warn!(target: "d3d", "D3D10 draw requires a vertex shader and a valid primitive topology");
        return;
    }
    if indexed && (st.ia_ib.is_null() || !matches!(st.ia_ib_format, 42 | 57)) {
        log::warn!(target: "d3d", "D3D10 indexed draw requires a R16_UINT or R32_UINT index buffer");
        return;
    }
    if count.is_none()
        && (st.ia_vbs[0].is_null()
            || st.ia_vb_strides[0] == 0
            || st.ia_vbs[1..].iter().any(|p| !p.is_null())
            || Binding::Buffer(t11::bind_flag::STREAM_OUTPUT)
                .native(device, st.ia_vbs[0])
                .is_none())
    {
        log::warn!(target: "d3d", "D3D10 DrawAuto requires one stream-output vertex buffer at slot zero");
        return;
    }
    // D3D10's initial empty viewport covers no pixels. Stream output runs
    // before rasterization and must still capture when no target is visible.
    let mut rasterize = (!st.om_dsv.is_null() || st.om_rtvs.iter().any(|p| !p.is_null()))
        && st
            .rs_viewports
            .iter()
            .any(|v| v.width != 0 && v.height != 0);
    if !st.rs_state.is_null() && st.rs_scissors.is_empty() {
        if let ChildKind::RasterizerState(rs) = ComObj::<D3d10Child>::inner(st.rs_state.cast()).kind
        {
            if rs.scissor_enable != FALSE {
                rasterize = false;
            }
        }
    }
    if !rasterize && st.so_targets.iter().all(|p| p.is_null()) {
        return;
    }
    // A layout can be created against one signature and drawn with another.
    // Catch missing semantics before the common PSO code can synthesize an
    // attribute. Check only when either side of the binding changes.
    if !st.layout_checked {
        let ChildKind::VertexShader(inputs) = &ComObj::<D3d10Child>::inner(st.vs.cast()).kind
        else {
            return;
        };
        let elements = if st.ia_il.is_null() {
            &[][..]
        } else {
            let layout = ComObj::<D3d10Child>::inner(st.ia_il.cast()).native.as_ptr();
            &Obj::<D3d11InputLayout>::get(layout.cast()).inner.elements[..]
        };
        if let Err(e) = shaders::check_inputs(inputs, |name, index| {
            elements
                .iter()
                .any(|e| e.semantic_index == index && e.semantic_name.eq_ignore_ascii_case(name))
        }) {
            log::warn!(target: "d3d", "D3D10 draw rejected input layout: {e}");
            return;
        }
        st.layout_checked = true;
    }
    let ctx = Obj::get(dev.renderer.ctx);
    if let Err(e) = ctx11::draw_immediate(
        ctx,
        indexed.then_some(start),
        count,
        instances,
        if indexed { 0 } else { start },
        base_vertex,
        start_instance,
        rasterize,
    ) {
        // Draw is void. Preserve compiler/cache diagnostics and leave the
        // target alone on PSO failure. This is not a device-removal event.
        log::warn!(target: "d3d", "D3D10 draw failed (indexed={indexed}, count={count:?}, instances={instances}): {e}");
    }
}
