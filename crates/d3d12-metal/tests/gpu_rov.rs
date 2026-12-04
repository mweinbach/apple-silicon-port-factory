//! GPU test: D3D12 Rasterizer Order Views (`RasterizerOrderedTexture2D<uint>`) through Apple's
//! Metal Shader Converter (`struct.UniformFramentStruct { bufROG }`) and Metal 4 fragment
//! argument-table isolation (`CommandList::sync_fragment_rov_table`), verified on readback under
//! `MTL_DEBUG_LAYER=1`.
//!
//! Fixture: `tests/fixtures/rov.hlsl` (clean-room SM 6.0).
//! 1. Verifies `D3D12_FEATURE_D3D12_OPTIONS::ROVsSupported == 1` on Apple Silicon Metal 4.
//! 2. Verifies `GraphicsPipeline::ps_uses_rov` is `true` for `PS_Rov` and `false` for `PS_Plain`.
//! 3. Draws 4 overlapping fullscreen triangles (`DrawInstanced(3, 4, 0, 0)`) accumulating
//!    `acc = acc * 3 + (instance_id + 1)` into `RasterizerOrderedTexture2D<uint>`, proving strict
//!    raster-order execution (`(((0*3+1)*3+2)*3+3)*3+4 = 58` at every pixel).
//! 4. Immediately draws a non-ROV pipeline (`PS_Plain`) in the same render pass, proving clean
//!    fragment argument-table restoration back to the shared command-list table.

use std::sync::Arc;

use d3d12_metal::caps;
use d3d12_metal::layout::PlacedFootprint;
use d3d12_metal::metal::cmdlist::{Barrier, CommandAllocator, CommandList, CopyLoc, TargetView};
use d3d12_metal::metal::descriptor::{heap_kind, DescriptorHeap};
use d3d12_metal::metal::pipeline::{GraphicsDesc, GraphicsPipeline};
use d3d12_metal::metal::queue::{ListType, Queue};
use d3d12_metal::metal::resource::Resource;
use d3d12_metal::metal::views;
use d3d12_metal::state::{BlendDesc, DepthStencilState, RasterState};
use d3d12_metal::topology::{d3d as topo, topology_type};
use d3d12_metal::types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc};
use dxil_metal::dxbc;
use dxil_metal::root_signature::{
    DescriptorRange, DescriptorRangeType, RootParameter, RootParameterKind, RootSignature,
    RootSignatureDesc, RootSignatureVersion,
};
use objc2_metal::*;

const VS: &[u8] = include_bytes!("fixtures/rov.vs.dxil");
const PS_ROV: &[u8] = include_bytes!("fixtures/rov.ps.dxil");
const PS_PLAIN: &[u8] = include_bytes!("fixtures/rov_plain.ps.dxil");

const SIZE: u32 = 32;
const ROW_PITCH: u32 = 256;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R32_UINT: u32 = 42;

fn signed(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    dxbc::sign_container(&mut v).unwrap();
    v
}

fn ready() -> bool {
    if !dxil_metal::converter_available() {
        eprintln!("skipping: metal shader converter not available");
        return false;
    }
    if d3d12_metal::metal::device().is_none() {
        eprintln!("skipping: no Metal 4 device");
        return false;
    }
    true
}

fn root_signature() -> Arc<RootSignature> {
    let desc = RootSignatureDesc {
        version: RootSignatureVersion::V1_0,
        flags: 0,
        parameters: vec![RootParameter {
            visibility: 0, // ALL
            kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                range_type: DescriptorRangeType::Uav,
                num_descriptors: 1,
                base_shader_register: 0,
                register_space: 0,
                flags: 0,
                offset_in_descriptors_from_table_start: 0,
            }]),
        }],
        static_samplers: vec![],
    };
    RootSignature::new(desc).expect("ROV root signature")
}

fn make_pipeline(rs: &Arc<RootSignature>, vs: &[u8], ps: &[u8], label: &str) -> Arc<GraphicsPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 0xf;
    let d = GraphicsDesc {
        vs,
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState { cull: MTLCullMode::None, ..Default::default() },
        depth_stencil: DepthStencilState::without_depth_stencil(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: topology_type::TRIANGLE,
        rtv_formats: vec![DXGI_FORMAT_R8G8B8A8_UNORM],
        dsv_format: 0,
        sample_count: 1,
    };
    Arc::new(GraphicsPipeline::new(rs.clone(), &d, label).expect("create graphics PSO"))
}

fn make_buf(ty: u32, size: u64, label: &str) -> Resource {
    let rd = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        ..Default::default()
    };
    let hp = HeapProperties { Type: ty, ..Default::default() };
    Resource::new_committed(&rd, &hp, MTLTextureUsage::empty(), label).unwrap()
}

fn make_tex2d(format: u32, flags: u32, label: &str) -> Resource {
    let rd = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: SIZE as u64,
        Height: SIZE,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleCount: 1,
        Flags: flags,
        ..Default::default()
    };
    let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
    Resource::new_committed(&rd, &hp, MTLTextureUsage::empty(), label).unwrap()
}

fn copy_back(l: &mut CommandList, rb: &Resource, src: &Resource, dxgi_format: u32) {
    let fp = PlacedFootprint {
        offset: 0,
        format: dxgi_format,
        width: SIZE,
        height: SIZE,
        depth: 1,
        row_pitch: ROW_PITCH,
        _pad: 0,
    };
    l.copy_texture_region(CopyLoc::Footprint(rb, fp), [0, 0, 0], CopyLoc::Subresource(src, 0), None)
        .unwrap();
}

#[test]
fn rov_raster_order_and_table_restore() {
    if !ready() {
        return;
    }

    // 1. Verify D3D12_FEATURE_D3D12_OPTIONS reports ROVsSupported == 1 on Apple Silicon.
    let dev = d3d12_metal::metal::device().unwrap();
    assert!(dev.supports_raster_order_groups(), "Apple Silicon Metal 4 device must support ROGs");
    let mut opts = [0u8; 60];
    unsafe { caps::check_feature_support(0, &mut opts) }.expect("CheckFeatureSupport(D3D12_OPTIONS)");
    let rovs_supported = u32::from_le_bytes(opts[0x1C..0x20].try_into().unwrap());
    assert_eq!(rovs_supported, 1, "ROVsSupported must be TRUE on hardware supporting ROGs");

    // 2. Compile ROV and plain pipelines and verify ROV detection.
    let rs = root_signature();
    let vs = signed(VS);
    let ps_rov = signed(PS_ROV);
    let ps_plain = signed(PS_PLAIN);
    let pso_rov = make_pipeline(&rs, &vs, &ps_rov, "rov_pso");
    let pso_plain = make_pipeline(&rs, &vs, &ps_plain, "plain_pso");
    assert!(pso_rov.ps_uses_rov, "PS_Rov must be detected as using MSC ROV uniform buffer");
    assert!(pso_rov.ps_writes_uav, "PS_Rov must be marked as writing UAV");
    assert!(!pso_plain.ps_uses_rov, "PS_Plain must not be marked as using ROV");

    // 3. Allocate RTV (RGBA8_UNORM), ROV UAV texture (R32_UINT), zero upload, and readbacks.
    let rtv = make_tex2d(DXGI_FORMAT_R8G8B8A8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "rov_rtv");
    let rov_tex = make_tex2d(DXGI_FORMAT_R32_UINT, resource_flags::ALLOW_UNORDERED_ACCESS, "rov_uav");
    let zero_up = make_buf(heap_type::UPLOAD, (ROW_PITCH * SIZE) as u64, "rov_zero_up");
    unsafe {
        std::ptr::write_bytes(
            zero_up.buffer().unwrap().contents().as_ptr() as *mut u8,
            0,
            (ROW_PITCH * SIZE) as usize,
        );
    }
    let rb_rov = make_buf(heap_type::READBACK, (ROW_PITCH * SIZE) as u64, "rov_rb");
    let rb_rtv = make_buf(heap_type::READBACK, (ROW_PITCH * SIZE) as u64, "rtv_rb");

    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "rov_heap").expect("heap");
    let mut uav_d = [0u8; 40];
    uav_d[0..4].copy_from_slice(&DXGI_FORMAT_R32_UINT.to_le_bytes());
    uav_d[4..8].copy_from_slice(&4u32.to_le_bytes()); // D3D12_UAV_DIMENSION_TEXTURE2D
    let entry = views::uav_entry(Some(&rov_tex), Some(&uav_d)).expect("uav_entry");
    unsafe {
        std::ptr::copy_nonoverlapping(entry.as_ptr(), heap.cpu_base as *mut u8, entry.len());
    }

    let q = Queue::new(ListType::Direct, "gpu_rov_q").expect("queue");
    let alloc = CommandAllocator::new(ListType::Direct).expect("alloc");
    let mut cl = CommandList::new(ListType::Direct).expect("cl");
    cl.begin(&alloc).expect("begin");

    // Upload zero into `rov_tex` and transition to UNORDERED_ACCESS.
    let fp_u32 = PlacedFootprint {
        offset: 0,
        format: DXGI_FORMAT_R32_UINT,
        width: SIZE,
        height: SIZE,
        depth: 1,
        row_pitch: ROW_PITCH,
        _pad: 0,
    };
    cl.copy_texture_region(
        CopyLoc::Subresource(&rov_tex, 0),
        [0, 0, 0],
        CopyLoc::Footprint(&zero_up, fp_u32),
        None,
    )
    .expect("upload zero");
    cl.barrier_list(&[Barrier::Transition(&rov_tex as *const Resource as usize, 0x400, 0x8)]);

    let rtv_view = TargetView::rtv(&rtv, None).expect("rtv view");
    unsafe { cl.clear_rtv(&rtv_view, [0.0, 0.0, 0.0, 1.0], &[]).expect("clear_rtv") };
    cl.set_render_targets(vec![rtv_view], None);
    cl.set_viewports(vec![MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: SIZE as f64,
        height: SIZE as f64,
        znear: 0.0,
        zfar: 1.0,
    }]);
    cl.set_scissors(vec![Rect { left: 0, top: 0, right: SIZE as i32, bottom: SIZE as i32 }]);
    cl.gfx.topology = topo::TRIANGLELIST;
    cl.set_descriptor_heaps(heap.gpu_base, 0);
    cl.gfx_root.set_root_signature(rs.clone()).unwrap();
    cl.gfx_root.set_table(0, heap.gpu_base).unwrap();

    // Draw 1: ROV pipeline, 4 overlapping fullscreen triangles (instances 0..4).
    cl.set_graphics_pipeline(pso_rov);
    cl.draw(3, 4, 0, 0).expect("ROV draw");

    // Draw 2: Non-ROV pipeline in the SAME render pass, restoring shared fragment table.
    cl.set_graphics_pipeline(pso_plain);
    cl.draw(3, 1, 0, 0).expect("plain follow-up draw");

    cl.barrier_list(&[
        Barrier::Transition(&rov_tex as *const Resource as usize, 0x8, 0x800),
        Barrier::Transition(&rtv as *const Resource as usize, 0x4, 0x800),
    ]);
    copy_back(&mut cl, &rb_rov, &rov_tex, DXGI_FORMAT_R32_UINT);
    copy_back(&mut cl, &rb_rtv, &rtv, DXGI_FORMAT_R8G8B8A8_UNORM);
    cl.close().expect("close");
    q.submit(&[&cl.cb]);
    q.wait_idle();

    // Verify every pixel of `rov_tex` == (((0*3+1)*3+2)*3+3)*3+4 = 58.
    let rov_ptr = rb_rov.buffer().unwrap().contents().as_ptr() as *const u8;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let off = (y * ROW_PITCH + x * 4) as usize;
            let v = unsafe { std::ptr::read_unaligned(rov_ptr.add(off) as *const u32) };
            assert_eq!(
                v, 58,
                "pixel ({x}, {y}) expected strict raster-order value 58, got {v}"
            );
        }
    }

    // Verify follow-up non-ROV draw produced expected color (~64, 191, 255, 255).
    let rtv_ptr = rb_rtv.buffer().unwrap().contents().as_ptr() as *const u8;
    let px0 = unsafe { [rtv_ptr.read(), rtv_ptr.add(1).read(), rtv_ptr.add(2).read(), rtv_ptr.add(3).read()] };
    assert!(
        (px0[0] as i32 - 64).abs() <= 1
            && (px0[1] as i32 - 191).abs() <= 1
            && px0[2] == 255
            && px0[3] == 255,
        "unexpected plain follow-up RTV pixel: {px0:?}"
    );
}
