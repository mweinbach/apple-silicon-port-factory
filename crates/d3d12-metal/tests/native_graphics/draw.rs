//! Submit linked draws and check every resolved channel against an analytic result.
use super::*;

pub(super) fn buffer(bytes: u64, heap: u32) -> Resource {
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: bytes.max(16),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        ..Default::default()
    };
    Resource::new_committed(
        &desc,
        &HeapProperties { Type: heap, ..Default::default() },
        MTLTextureUsage::empty(),
        "linked-buffer",
    )
    .unwrap()
}

pub(super) fn upload(words: &[u32]) -> Resource {
    let b = buffer(std::mem::size_of_val(words) as u64, heap_type::UPLOAD);
    unsafe {
        std::ptr::copy_nonoverlapping(
            words.as_ptr(),
            b.buffer().unwrap().contents().as_ptr().cast(),
            words.len(),
        );
    }
    b
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Draw {
    Direct,
    Indexed,
    Indirect,
    CountedIndexed,
}

#[derive(Clone, Copy)]
pub(super) enum Vertices {
    Linked,
    Legacy(u32),
    LegacyRgb,
    Samples { clear_depth: f32 },
}

pub(super) fn target(format: u32, flags: u32, samples: u32, slices: u16) -> Resource {
    Resource::new_committed(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: N as u64,
            Height: N,
            DepthOrArraySize: slices,
            MipLevels: 1,
            Format: format,
            SampleCount: samples,
            Flags: flags,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        MTLTextureUsage::empty(),
        "linked-output",
    )
    .unwrap()
}

pub(super) fn admits_strict_native(pso: &GraphicsPipeline) -> bool {
    if !pso.vs.producer.is_native() {
        return false;
    }
    if pso.vs.producer != ShaderProducer::NativeDxil {
        return true;
    }
    let strict_admission = std::env::var("PORT_NATIVE_ADMISSION").is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "on" | "true" | "yes" | "strict"
        )
    });
    strict_admission || !dxil_metal::native_dxil::is_compat_reflection_json(&pso.vs.reflection.json)
}

pub(super) fn render(pso: Arc<GraphicsPipeline>, draw: Draw, vertices: Vertices) {
    let format = pso.rtv_formats[0];
    let samples = pso.sample_count;
    let rt = target(format, resource_flags::ALLOW_RENDER_TARGET, samples, 1);
    let resolved = (samples > 1).then(|| target(format, resource_flags::ALLOW_RENDER_TARGET, 1, 1));
    let depth = (pso.dsv_format != 0)
        .then(|| target(pso.dsv_format, resource_flags::ALLOW_DEPTH_STENCIL, samples, 1));
    let rb = buffer((PITCH * N) as u64, heap_type::READBACK);
    // Nonzero vertex/instance starts skip both sentinel records in the IA. Shader IDs
    // still begin at zero. The blue gradient and alpha expose missing base subtraction.
    let (vb, stride, second, second_stride) = match vertices {
        Vertices::Legacy(n) => legacy::buffers(n),
        Vertices::LegacyRgb => legacy::buffers(2),
        Vertices::Linked | Vertices::Samples { .. } => {
            let mut vertices = vec![0; 3];
            for [x, y] in [[-1f32, -1.], [3., -1.], [-1., 3.]] {
                vertices.extend([x.to_bits(), y.to_bits(), 0xff00ffff]);
            }
            let vb = upload(&vertices);
            let instance = upload(&[10f32, 10., 0., 0.].map(f32::to_bits));
            (vb, 12, instance, 8)
        }
    };
    let ib = upload(&[99, 0, 1, 2]);
    let args = upload(&[3, 1, 1, 1]);
    let mut patched = TINT.map(f32::to_bits).to_vec();
    patched.extend([3, 1, 1, 1, 1]);
    let indexed = upload(&patched);
    let count = upload(&[1]);

    let q = Queue::new(ListType::Direct, "linked-queue").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let rtv = TargetView::rtv(&rt, None).unwrap();
    let clear = if matches!(vertices, Vertices::LegacyRgb) { 0.875 } else { 0. };
    unsafe { list.clear_rtv(&rtv, [clear; 4], &[]).unwrap() };
    let dsv = depth.as_ref().map(|r| TargetView::dsv(r, None).unwrap());
    if let Some(dsv) = dsv {
        let Vertices::Samples { clear_depth: clear } = vertices else { unreachable!() };
        unsafe { list.clear_dsv(&dsv, true, clear, false, 0, &[]).unwrap() };
    }
    list.set_render_targets(vec![rtv], dsv);
    list.set_viewports(vec![MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N as f64,
        height: N as f64,
        znear: 0.,
        zfar: 1.,
    }]);
    list.set_scissors(vec![Rect { left: 0, top: 0, right: N as i32, bottom: N as i32 }]);
    list.gfx_root.set_root_signature(pso.rs.clone()).unwrap();
    list.set_graphics_pipeline(pso.clone());
    list.gfx.topology = d3d::TRIANGLELIST;
    list.gfx_root.set_constants(0, 0, &TINT.map(f32::to_bits)).unwrap();
    if pso.vs.producer.is_native() {
        if admits_strict_native(&pso) {
            assert!(list.draw(3, 1, 1, 1).unwrap_err().contains("slot 2"));
        }
        let views =
            IndirectLayout::new(32, &[(arg::VERTEX_BUFFER_VIEW, [2, 0, 0]), (arg::DRAW, [0; 3])])
                .unwrap();
        assert!(list
            .execute_indirect(&views, 1, args.gpu_va, None, None)
            .unwrap_err()
            .contains("per-command"));
    }
    list.gfx.vbs[2] = (vb.gpu_va, vb.desc.Width as u32, stride);
    list.gfx.vbs[5] = (second.gpu_va, second.desc.Width as u32, second_stride);
    list.gfx.ib = Some((ib.gpu_va, 16, 42)); // R32_UINT
    if pso.vs.producer.is_native() {
        if let Some(dst) = &resolved {
            if admits_strict_native(&pso) {
                list.set_render_targets(vec![TargetView::rtv(dst, None).unwrap()], dsv);
                assert!(list.draw(3, 1, 1, 1).unwrap_err().contains("sample count"));
                list.set_render_targets(vec![rtv], dsv);
            }
        }
        list.gfx.topology = d3d::TRIANGLESTRIP;
        if admits_strict_native(&pso) {
            assert!(list.draw_indexed(3, 1, 1, 1, 1).unwrap_err().contains("strip cut"));
        }
        let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
        assert!(list
            .execute_indirect(&layout, 1, indexed.gpu_va, None, None)
            .unwrap_err()
            .contains("strip cut"));
        list.gfx.topology = d3d::TRIANGLELIST;
    }
    match draw {
        Draw::Direct => list.draw(3, 1, 1, 1).unwrap(),
        Draw::Indexed => list.draw_indexed(3, 1, 1, 1, 1).unwrap(),
        Draw::Indirect => {
            let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
            list.execute_indirect(&layout, 1, args.gpu_va, None, None).unwrap();
        }
        Draw::CountedIndexed => {
            use d3d12_metal::metal::{
                device::shader_validation_enabled,
                encstats::c::{ei_draws, ei_icb},
            };
            use std::sync::atomic::Ordering;

            // Both encodings must apply the GPU root patch to both stages.
            list.gfx_root.set_constants(0, 0, &[0; 4]).unwrap();
            let layout =
                IndirectLayout::new(36, &[(arg::CONSTANT, [0, 0, 4]), (arg::DRAW_INDEXED, [0; 3])])
                    .unwrap();
            let icbs = ei_icb.load(Ordering::Relaxed);
            let draws = ei_draws.load(Ordering::Relaxed);
            list.execute_indirect(&layout, 1, indexed.gpu_va, None, Some(count.gpu_va)).unwrap();
            let expanded = shader_validation_enabled();
            assert_eq!(ei_icb.load(Ordering::Relaxed), icbs + u64::from(!expanded));
            assert_eq!(ei_draws.load(Ordering::Relaxed), draws + u64::from(expanded));
            if expanded && !pso.vs.producer.is_native() {
                // A count forces ICB expansion even for a VB-only override.
                // An ordinary draw cannot trust a CPU copy of either view.
                for view in [(arg::VERTEX_BUFFER_VIEW, [2, 0, 0]), (arg::INDEX_BUFFER_VIEW, [0; 3])] {
                    let layout = IndirectLayout::new(36, &[view, (arg::DRAW_INDEXED, [0; 3])]).unwrap();
                    let err = list
                        .execute_indirect(&layout, 1, indexed.gpu_va, None, Some(count.gpu_va))
                        .unwrap_err();
                    assert!(err.contains("Shader Validation") && err.contains("per-command"), "{err}");
                }
            }
        }
    }
    if let Some(dst) = &resolved {
        list.resolve_subresource(dst, 0, &rt, 0, format).unwrap();
    }
    list.copy_texture_region(
        CopyLoc::Footprint(
            &rb,
            PlacedFootprint {
                offset: 0,
                format,
                width: N,
                height: N,
                depth: 1,
                row_pitch: PITCH,
                _pad: 0,
            },
        ),
        [0; 3],
        CopyLoc::Subresource(resolved.as_ref().unwrap_or(&rt), 0),
        None,
    )
    .unwrap();
    list.close().unwrap();
    q.try_submit(&[&list.cb]).expect("admit graphics bindings");
    q.wait_idle();
    let pixels = rb.buffer().unwrap().contents().as_ptr().cast::<u8>();
    for y in 0..N {
        for x in 0..N {
            if format == R32_UINT {
                let bits = unsafe {
                    pixels.add((y * PITCH + 4 * x) as usize).cast::<u32>().read_unaligned()
                };
                assert_eq!(bits, 0.5f32.to_bits(), "R32_UINT ({x},{y}) = {bits:#010x}");
                continue;
            }
            let pixel = unsafe {
                pixels.add((y * PITCH + 16 * x) as usize).cast::<[f32; 4]>().read_unaligned()
            };
            let blue = ((x as f32 + 0.5) + 2. * (N as f32 - y as f32 - 0.5)) / (8 * N) as f32;
            let expected = if matches!(vertices, Vertices::Samples { .. }) {
                // Samples 0 and 2 survive SV_Coverage. The green channel sums
                // their SV_SampleIndex values, divided by four in the resolve.
                [0.5, 0.5, 0.25, 0.5]
            } else if matches!(vertices, Vertices::LegacyRgb) {
                [0.5, 0.25, blue, 0.875]
            } else {
                [0.5, 0.25, blue, 0.5]
            };
            assert_eq!(
                pixel.map(f32::to_bits),
                expected.map(f32::to_bits),
                "{draw:?} ({x},{y}) got {pixel:?}, expected {expected:?}"
            );
        }
    }
    eprintln!("{draw:?}: all {} {} pixels agree bitwise", N * N, d3d12_metal::format::name(format));
}

pub(super) fn multisample(vs: &[u8]) {
    for (bytes, compare, clear_depth) in [
        (&include_bytes!("../fixtures/samples.ps.dxil")[..], MTLCompareFunction::Greater, 0.5),
        (&include_bytes!("../fixtures/samples_less.ps.dxil")[..], MTLCompareFunction::Less, 0.1875),
    ] {
        let ps = signed(bytes);
        let mut d = desc(vs, &ps);
        d.dsv_format = 40;
        d.sample_count = 4;
        d.depth_stencil.depth_compare = compare;
        let p =
            GraphicsPipeline::new_with_pso_opts(root(), &d, "sample coverage", true, true, false)
                .unwrap();
        assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
        render(Arc::new(p), Draw::Direct, Vertices::Samples { clear_depth });
        eprintln!("4x resolve matched sample ID, coverage and {compare:?} depth");
    }
}

pub(super) fn exercise(d: &GraphicsDesc<'_>, expected: ShaderProducer, vertices: Vertices) {
    let pso = Arc::new(
        GraphicsPipeline::new_with_pso_opts(root(), d, "linked", true, true, false).unwrap(),
    );
    assert_eq!(pso.vs.producer, expected);
    assert_eq!(pso.ps.as_ref().unwrap().producer, expected);
    assert_eq!(pso.vertex_slots, (1 << 2) | (1 << 5));
    if expected.is_native() {
        for shader in [&pso.vs, pso.ps.as_ref().unwrap()] {
            assert!(shader.native_bindings.is_some());
        }
        // The SM4/5 control has only IA reads and b0. Its complete register
        // declarations allow precise tracking. Strict/admitted DXIL uses
        // conservative access; bypassed `compat` DXIL uses precise PSV0 tracking.
        let opaque = expected == ShaderProducer::NativeDxil && admits_strict_native(&pso);
        assert_eq!(pso.vs_access.heap_indexed_or_unknown, opaque);
        assert_eq!(pso.ps_access.as_ref().unwrap().heap_indexed_or_unknown, opaque);
        assert_eq!(pso.writes_uav, opaque);
        assert!(!pso.sm66_narrowed);
    }
    for draw in [Draw::Direct, Draw::Indexed, Draw::Indirect, Draw::CountedIndexed] {
        render(pso.clone(), draw, vertices);
    }
}
