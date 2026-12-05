//! Read the sampled value from each pre-raster stage in a linked pipeline.
use super::*;
use d3d12_metal::{
    mesh::{MeshDesc, MeshPipeline},
    topology::{d3d as topo, topology_type},
};
use dxil_metal::{dxbc, InputElement};

pub(super) const AMPLIFY: &[u8] = include_bytes!("../../../fixtures/image_minimum.amplify.dxil");
pub(super) const MESH: &[u8] = include_bytes!("../../../fixtures/image_minimum.mesh.dxil");

fn blend() -> BlendDesc {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    blend
}

fn raster() -> RasterState {
    RasterState {
        cull: MTLCullMode::None,
        ..Default::default()
    }
}

pub(super) fn mesh_root() -> Arc<RootSignature> {
    let mut r = root().desc().clone();
    for class in [Class::Srv, Class::Sampler] {
        r.parameters.push(RootParameter {
            kind: Param::DescriptorTable(vec![range(class, 0, 0, 1, 0)]),
            visibility: 0,
        });
    }
    RootSignature::new_deferred(r)
}

fn mesh(q: &Queue) {
    let rs = mesh_root();
    let desc = MeshDesc {
        amplification: Some(AMPLIFY),
        mesh: MESH,
        pixel: Some(include_bytes!(
            "../../../fixtures/image_minimum.fragment.dxil"
        )),
        blend: blend(),
        sample_mask: u32::MAX,
        raster: raster(),
        depth_stencil: Default::default(),
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p =
        Arc::new(MeshPipeline::new(rs.clone(), &desc, "amplification and mesh minima").unwrap());
    for s in p
        .amplification
        .iter()
        .chain([&p.mesh])
        .chain(p.pixel.iter())
    {
        assert_eq!(s.producer, ShaderProducer::NativeDxil);
    }
    let d = Draw::new();
    let tex = image(q, 2, false);
    let draw = || {
        write(&d.out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&d.alloc).unwrap();
        l.set_mesh_pipeline(p.clone());
        l.set_render_targets(vec![TargetView::rtv(&d.target, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_descriptor_heaps(d.heap.gpu_base, d.samplers.gpu_base);
        l.gfx_root.set_root_signature(rs.clone()).unwrap();
        let mut w = words(1, SMALL);
        w[0] = 2 << 16;
        l.gfx_root.set_constants(0, 0, &w).unwrap();
        l.gfx_root.set_table(1, d.heap.gpu_base + 24).unwrap();
        l.gfx_root.set_table(2, d.samplers.gpu_base + 24).unwrap();
        l.dispatch_mesh(1, 1, 1).unwrap();
        d.finish(l, &d.target)
    };
    d.sampler(aniso());
    d.sampler_at(1, aniso());
    let mut fixed = array(0.);
    fixed[4..6].copy_from_slice(&[2, 5]);
    d.set(0, &tex, &array(0.));
    d.set(1, &tex, &fixed);
    d.set(2, &tex, &array(0.));
    d.check(q, &draw(), [0., 2., 0., 0.]);
    // The linked entry uses the public heap in amplification and fragment,
    // and a view-relative minimum in a private mesh table.
    let late = draw();
    d.set(0, &tex, &array(3.));
    fixed[9] = 4f32.to_bits();
    d.set(1, &tex, &fixed);
    d.set(2, &tex, &array(2.));
    d.check(q, &late, [3., 4., 2., 0.]);
    for i in [5, 1] {
        d.sampler_at(
            i,
            SamplerDesc {
                max_lod: 1.,
                ..aniso()
            },
        );
        d.refuse(q, &draw(), "exceeds physical sampler MaxLOD");
        d.sampler_at(i, aniso());
    }
}

// The public packed_filter.patch shaders return whether red equals
// 1 - 2^-14, and the patch constant returns green unchanged. Give the
// last level that exact red on a float texture and tag every green.
fn patch_image(q: &Queue) -> Box<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 8,
        Height: 8,
        DepthOrArraySize: 1,
        MipLevels: 4,
        Format: 2,
        SampleCount: 1,
        ..Default::default()
    };
    let mut copies = Vec::new();
    let mut words = Vec::new();
    for m in 0..4 {
        let side = 8 >> m;
        copies.push(PlacedFootprint {
            offset: words.len() as u64 * 4,
            ..footprint(side, side)
        });
        let red = if m == 3 { 1. - 2f32.powi(-14) } else { 0. };
        for _ in 0..side * 16 {
            words.extend([red.to_bits(), (m as f32).to_bits(), 0, 0]);
        }
        words.resize(words.len().next_multiple_of(128), 0);
    }
    upload_image(q, desc, &words, copies)
}

fn patch(q: &Queue) {
    let [vs, hs, ds, gs, ps] = [
        include_bytes!("../../../fixtures/packed_filter.patch.vs.dxil").as_slice(),
        include_bytes!("../../../fixtures/packed_filter.patch.hs.dxil"),
        include_bytes!("../../../fixtures/packed_filter.patch.ds.dxil"),
        include_bytes!("../../../fixtures/packed_filter.patch.gs.dxil"),
        include_bytes!("../../../fixtures/tess_color.ps.dxil"),
    ]
    .map(|b| {
        let mut bytes = b.to_vec();
        dxbc::sign_container(&mut bytes).unwrap();
        bytes
    });
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&hs).unwrap());
    let desc = GraphicsDesc {
        vs: &vs,
        ps: Some(&ps),
        blend: blend(),
        sample_mask: u32::MAX,
        raster: raster(),
        depth_stencil: Default::default(),
        input_layout: ["POSITION", "COLOR"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| InputElement {
                semantic_name: name.into(),
                semantic_index: 0,
                format: 2,
                input_slot: 0,
                aligned_byte_offset: i as u32 * 16,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            })
            .collect(),
        strip_cut: 0,
        topology_type: topology_type::PATCH,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    let d = Draw::new();
    let tex = patch_image(q);
    let verts: Vec<_> = [[-1., -1.], [-1., 3.], [3., -1.]]
        .into_iter()
        .flat_map(|[x, y]| [x, y, 0.5, 1., 0., 0., 0., 0.].map(f32::to_bits))
        .collect();
    let vb = buffer(&verts);
    let view = |minimum: f32| [2, 4, 0x1688, 0, 1, 3, 0, minimum.to_bits()];
    for geometry in [false, true] {
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(
                rs.clone(),
                &desc,
                &hs,
                &ds,
                geometry.then_some(gs.as_slice()),
                "patch minima",
            )
            .unwrap(),
        );
        let emu = p.tess_emu.as_ref().unwrap();
        for s in [&p.vs, &emu.hs, &emu.ds]
            .into_iter()
            .chain(emu.gs.iter())
            .chain(p.ps.iter())
        {
            assert_eq!(s.producer, ShaderProducer::NativeDxil);
        }
        let Some(NativeBindings::Dxil(rows)) = &emu.hs.native_bindings else {
            panic!()
        };
        let mut pairs = Vec::new();
        for a in rows.iter().filter(|a| a.sampled) {
            let [state] = &*a.heap_lod_samplers else {
                panic!()
            };
            pairs.push((a.register, rows[*state as usize].register));
        }
        pairs.sort_unstable();
        assert_eq!(pairs, [(0, 0), (1, 1)]);
        let draw = || {
            let mut l = d.begin(&p, &d.target);
            l.gfx.topology = topo::PATCHLIST_1 + 2;
            l.gfx.vbs[0] = (vb.gpu_va, 96, 32);
            l.gfx_root.set_table(0, d.heap.gpu_base).unwrap();
            l.gfx_root.set_table(1, d.samplers.gpu_base).unwrap();
            l.draw(3, 1, 0, 0).unwrap();
            d.finish(l, &d.target)
        };
        d.sampler_at(0, aniso());
        // Publish the repair sampler before recording the retry.
        d.sampler_at(1, aniso());
        d.sampler_at(
            1,
            SamplerDesc {
                max_lod: 1.,
                ..aniso()
            },
        );
        d.set(0, &tex, &view(0.));
        d.set(1, &tex, &view(0.));
        d.check(q, &draw(), [0., 1., 0., 0.]);
        let late = draw();
        d.set(0, &tex, &view(3.));
        d.set(1, &tex, &view(2.));
        d.check(q, &late, [1., 2., 0., 1.]);
        // Only the patch constant uses s1. Losing its link during
        // rebasing would admit this now unreachable level.
        let retry = draw();
        d.set(1, &tex, &view(3.));
        d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
        d.sampler_at(1, aniso());
        d.check(q, &retry, [1., 3., 1., 1.]);
        d.set(0, &tex, &view(2.));
        d.check(q, &draw(), [0., 3., if geometry { 0. } else { 1. }, 0.]);
    }
}

pub(super) fn run(q: &Queue) {
    mesh(q);
    patch(q);
}

#[test]
#[ignore = "focused linked pre-raster readbacks on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "linked pre-raster minima").unwrap();
    run(&q);
    converters::assert_no_converters();
}
