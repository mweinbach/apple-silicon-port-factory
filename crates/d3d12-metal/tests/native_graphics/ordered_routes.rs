//! Compare every pixel with a sequential D3D model. Each triangle covers the
//! whole viewport, and all slices update the same 2D ordered texture.
#[path = "ordered_routes/bundle.rs"]
mod bundle;
use super::*;
use d3d12_metal::metal::{
    cmdlist::Barrier,
    descriptor::{heap_kind, DescriptorHeap},
    device::shader_validation_enabled,
    encstats::c::ei_icb,
    pipeline::{self, preflight_native_graphics},
    views,
};
use dxil_metal::{native_dxil, root_signature::flags, DescriptorRange, DescriptorRangeType};
use std::sync::atomic::Ordering;

const D32: u32 = 40;
// Cross the 64-command predication workgroup boundary.
const PRIMITIVES: u32 = 23;
const INSTANCES: u32 = 3;

fn signature() -> Arc<RootSignature> {
    let range = |ty, offset| DescriptorRange {
        range_type: ty,
        num_descriptors: 1,
        base_shader_register: 0,
        register_space: 0,
        flags: flags::DESCRIPTORS_VOLATILE,
        offset_in_descriptors_from_table_start: offset,
    };
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 1,
        parameters: vec![RootParameter {
            visibility: 5,
            kind: RootParameterKind::DescriptorTable(vec![
                range(DescriptorRangeType::Uav, 0),
                range(DescriptorRangeType::Srv, 2),
            ]),
        }],
        static_samplers: vec![],
    })
}

fn stages(both: bool) -> (Vec<u8>, Vec<u8>) {
    if both {
        (
            signed(include_bytes!("../fixtures/ordered_routes_both.vs.dxil")),
            signed(include_bytes!("../fixtures/ordered_routes_both.ps.dxil")),
        )
    } else {
        (
            signed(include_bytes!("../fixtures/ordered_routes_layer.vs.dxil")),
            signed(include_bytes!("../fixtures/ordered_routes_layer.ps.dxil")),
        )
    }
}

fn description<'a>(vs: &'a [u8], ps: &'a [u8], read_only: bool) -> GraphicsDesc<'a> {
    let mut d = desc(vs, ps);
    d.rtv_formats = vec![R32_UINT];
    d.dsv_format = D32;
    d.depth_stencil.depth_compare = if read_only {
        MTLCompareFunction::Less
    } else {
        MTLCompareFunction::Always
    };
    d.depth_stencil.depth_write = !read_only;
    d.input_layout[1].format = R32_UINT;
    d.input_layout[2].semantic_name = "TEXCOORD".into();
    d.input_layout[2].semantic_index = 1;
    d.input_layout[2].format = 17; // R32G32_UINT
    d.input_layout[2].aligned_byte_offset = 8;
    d
}

fn build(both: bool, read_only: bool, check: bool) -> Result<GraphicsPipeline, String> {
    let (vs, ps) = stages(both);
    let mut d = description(&vs, &ps, read_only);
    if check {
        preflight_native_graphics(&d).unwrap();
        let (v, p) = pipeline::portable_graphics_options(&d).unwrap();
        assert!(v.native_ordered_routing && p.native_ordered_routing);
        let mut expected_vs = CompileOptions::default();
        expected_vs.compatibility_flags |= dxil_metal::compat::VERTEX_POSITION_INF_TO_NAN;
        assert_eq!(v.reference_options().unwrap(), expected_vs);
        let request = CompileRequest::new(&ps, None, &p);
        let plain = CompileOptions {
            native_ordered_routing: false,
            ..p.clone()
        };
        let other = CompileRequest::new(&ps, None, &plain);
        assert_ne!(request.cache_key(""), other.cache_key(""));
        assert_eq!(request.cache_key("msc"), other.cache_key("msc"));
        d.sample_count = 4;
        assert!(preflight_native_graphics(&d)
            .unwrap_err()
            .to_string()
            .contains("single-sample"));
        d.sample_count = 1;
        d.sample_mask = 0;
        preflight_native_graphics(&d).unwrap();
        d.sample_mask = !0;
        d.topology_type = topology_type::LINE;
        assert!(preflight_native_graphics(&d)
            .unwrap_err()
            .to_string()
            .contains("triangles"));
        d.topology_type = topology_type::TRIANGLE;
        d.raster.fill = MTLTriangleFillMode::Lines;
        let err =
            GraphicsPipeline::new_with_pso_opts(signature(), &d, "wireframe", true, true, true)
                .err()
                .expect("ordered wireframe must decline");
        assert!(err.contains("filled triangles"), "{err}");
        d.raster.fill = MTLTriangleFillMode::Fill;
    }
    GraphicsPipeline::new_with_pso_opts(signature(), &d, "ordered routing", true, true, true)
}

fn restart_pipeline(both: bool, rs: Arc<RootSignature>) -> Arc<GraphicsPipeline> {
    let (vs, ps) = stages(both);
    let mut d = description(&vs, &ps, false);
    d.strip_cut = 1;
    Arc::new(
        GraphicsPipeline::new_with_pso_opts(rs, &d, "active strip restart", true, true, true)
            .unwrap(),
    )
}

#[derive(Clone, Copy, Debug)]
struct Case {
    both: bool,
    layers: u32,
    read_only: bool,
    strip: bool,
    // Restart before this numbered primitive. IDs continue, winding resets.
    cut: Option<u32>,
    draw: Draw,
    // The MSC comparison uses uniform in-range built-ins, with overlap
    // confined to one layer. It is not an oracle for cross-layer ordering.
    uniform: bool,
}

impl Case {
    fn vertex_id(self, vertex: u32) -> u32 {
        match self.draw {
            // With strip cut disabled, all ones is a real vertex. The
            // following overlapping triangles must survive this index.
            Draw::Indexed if self.strip && vertex == 2 => u16::MAX.into(),
            Draw::Indexed | Draw::CountedIndexed => vertex + 3,
            _ => vertex,
        }
    }

    fn indices(self, vertex: u32) -> [u32; 2] {
        if self.uniform {
            return [0, 0];
        }
        // Adjacent vertices disagree. The physical choice and both raw PS
        // inputs must follow the leading vertex. Values 2 and 16 select
        // different viewport behavior with two active viewports.
        let layer = [0, 1, u32::MAX, 2][vertex as usize % 4];
        let view = [0, 0, 1, 2, 16][vertex as usize % 5];
        [layer, view]
    }

    fn expected(self, x: u32) -> (u32, [u32; 4], [f32; 4]) {
        let mut writes = vec![];
        let mut colors = [0; 4];
        let mut depths = [1.; 4];
        for i in 0..INSTANCES {
            for primitive in 0..PRIMITIVES {
                let head = if self.strip { primitive } else { 3 * primitive };
                let [layer, view] = self.indices(head);
                let vp = if self.both && view < 16 { view } else { 0 };
                if vp >= 2 || (vp == 1 && x < N / 2) {
                    continue;
                }
                let slice = 1 + if layer < self.layers {
                    layer as usize
                } else {
                    0
                };
                let id = self.vertex_id(head);
                let start = self.cut.filter(|&n| n <= primitive).unwrap_or(0);
                let front = self.strip && (primitive - start) % 2 == 1;
                let token = id + 43 * i + [3, 11, 19][i as usize];
                let tag = (token + 17 * primitive + u32::from(front) * 41 + 4 + 73)
                    .wrapping_add(31u32.wrapping_mul(layer))
                    .wrapping_add(if self.both { 37 * view } else { 0 });
                writes.push(tag);
                colors[slice] = tag;
                if !self.read_only {
                    depths[slice] = 0.25;
                }
            }
        }
        let hash = |a: u32, v: &u32| a.wrapping_mul(65599).wrapping_add(*v);
        let history = writes.iter().fold(0, hash);
        assert_ne!(history, writes.iter().rev().fold(0, hash));
        (history, colors, depths)
    }

    fn draw(self, p: Arc<GraphicsPipeline>, native: bool) {
        let q = Queue::new(ListType::Direct, "ordered routing").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        let color = target(R32_UINT, resource_flags::ALLOW_RENDER_TARGET, 1, 4);
        let depth = target(D32, resource_flags::ALLOW_DEPTH_STENCIL, 1, 4);
        let history = target(R32_UINT, resource_flags::ALLOW_UNORDERED_ACCESS, 1, 1);
        let bias = upload(&[0, 73, 0, 0]);
        let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "routed").unwrap();
        let uav = views::uav_entry(Some(&history), None).unwrap();
        let mut srv = [0u8; 40];
        for (dst, word) in srv
            .chunks_exact_mut(4)
            .zip([R32_UINT, 1, 0x1688, 0, 0, 0, 4])
        {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        let typed = views::srv_entry(Some(&bias), Some(&srv)).unwrap();
        ordered::put(&heap, 0, uav);
        ordered::put(&heap, 2, typed);
        let clear = upload(&vec![0; (PITCH * N / 4) as usize]);
        let footprint = PlacedFootprint {
            offset: 0,
            format: R32_UINT,
            width: N,
            height: N,
            depth: 1,
            row_pitch: PITCH,
            _pad: 0,
        };
        let sub = || CopyLoc::Subresource(&history, 0);
        let transition = |a, b| Barrier::Transition(&history as *const _ as usize, a, b);
        list.copy_texture_region(sub(), [0; 3], CopyLoc::Footprint(&clear, footprint), None)
            .unwrap();
        list.barrier_list(&[transition(0x400, 8)]);
        unsafe {
            list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), [0.; 4], &[])
                .unwrap();
            list.clear_dsv(
                &TargetView::dsv(&depth, None).unwrap(),
                true,
                1.,
                false,
                0,
                &[],
            )
            .unwrap();
        }
        let rtv = TargetView::rtv(&color, Some(&[R32_UINT, 5, 0, 1, self.layers, 0])).unwrap();
        let flags = u32::from(self.read_only); // D3D12_DSV_FLAG_READ_ONLY_DEPTH
        let dsv = TargetView::dsv(&depth, Some(&[D32, 4, flags, 0, 1, self.layers])).unwrap();
        let viewport = MTLViewport {
            originX: 0.,
            originY: 0.,
            width: N.into(),
            height: N.into(),
            znear: 0.,
            zfar: 1.,
        };
        let full = Rect {
            left: 0,
            top: 0,
            right: N as i32,
            bottom: N as i32,
        };
        if self.both {
            list.set_viewports(vec![viewport; 2]);
            list.set_scissors(vec![
                full,
                Rect {
                    left: (N / 2) as i32,
                    ..full
                },
            ]);
        } else {
            list.set_viewports(vec![viewport]);
            list.set_scissors(vec![full]);
        }
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        list.gfx_root.set_table(0, heap.gpu_base).unwrap();
        list.set_graphics_pipeline(p.clone());
        list.gfx.topology = if self.strip {
            d3d::TRIANGLESTRIP
        } else {
            d3d::TRIANGLELIST
        };
        let count = if self.strip {
            PRIMITIVES + 2
        } else {
            3 * PRIMITIVES
        };
        let indexed_draw = matches!(self.draw, Draw::Indexed | Draw::CountedIndexed);
        let mut vertices = vec![];
        for v in 0..count {
            let [x, y] = [[-1f32, -1.], [3., -1.], [-1., 3.]][v as usize % 3];
            let addr = if indexed_draw {
                self.vertex_id(v) - 2
            } else {
                v + 1
            };
            let offset = 4 * addr as usize;
            vertices.resize(vertices.len().max(offset + 4), 0);
            let [layer, view] = self.indices(v);
            vertices[offset..offset + 4].copy_from_slice(&[x.to_bits(), y.to_bits(), layer, view]);
        }
        let vb = upload(&vertices);
        let salts = upload(&[777, 3, 11, 19]);
        list.gfx.vbs[2] = (vb.gpu_va, vertices.len() as u32 * 4, 16);
        list.gfx.vbs[5] = (salts.gpu_va, 16, 4);
        // Skip the first element and use a negative base. The shader still
        // observes the original IA indices. Exercise both index widths.
        let mut indices: Vec<_> = std::iter::once(2)
            .chain((0..count).map(|v| self.vertex_id(v)))
            .collect();
        if let Some(n) = self.cut {
            // Reuse the previous two vertices after the all-ones marker.
            // This keeps each triangle's leading index and coverage intact.
            let at = n as usize + 3;
            indices.splice(
                at..at,
                [u16::MAX.into(), self.vertex_id(n), self.vertex_id(n + 1)],
            );
        }
        let count = u32::try_from(indices.len() - 1).unwrap();
        let ib = if self.strip {
            let words: Vec<_> = indices
                .chunks(2)
                .map(|v| v[0] | v.get(1).copied().unwrap_or(0) << 16)
                .collect();
            upload(&words)
        } else {
            upload(&indices)
        };
        list.gfx.ib = Some((
            ib.gpu_va,
            ib.desc.Width as u32,
            if self.strip { 57 } else { 42 },
        ));
        let args = upload(&[count, INSTANCES, 1, 1]);
        // A second identical command would change every history. The GPU
        // count below must suppress it in both the ICB and fallback paths.
        let indexed = upload(&[count, INSTANCES, 1, (-2i32) as u32, 1].repeat(2));
        let one = upload(&[1, 0]);
        let plain = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
        if native {
            list.set_render_targets(vec![rtv], Some(TargetView::dsv(&depth, None).unwrap()));
            assert!(list
                .draw(count, INSTANCES, 1, 1)
                .unwrap_err()
                .contains("layered"));
        }
        list.set_render_targets(vec![rtv], Some(dsv));
        if native && shader_validation_enabled() && self.both && self.strip && indexed_draw {
            // The same 16-bit all-ones input below is a restart in this PSO.
            // Expanding every window would create triangles across the cut.
            list.set_graphics_pipeline(restart_pipeline(true, p.rs.clone()));
            let e = list.draw_indexed(count, INSTANCES, 1, -2, 1).unwrap_err();
            assert!(e.contains("index restart"), "{e}");
            list.set_graphics_pipeline(p);
        }
        if native && (self.layers > 1 || self.both) {
            let e = list
                .execute_indirect(&plain, 1, args.gpu_va, None, None)
                .unwrap_err();
            assert!(e.contains("per-primitive routing"), "{e}");
        }
        if native && self.both && self.strip {
            // A suppressed draw leaves no history. Enabling the predicate
            // for the actual draw must retain every primitive and instance.
            list.set_predication(Some((clear.gpu_va, 0)));
            list.draw(count, INSTANCES, 1, 1).unwrap();
            list.set_predication(Some((one.gpu_va, 0)));
        }
        match self.draw {
            Draw::Direct => list.draw(count, INSTANCES, 1, 1).unwrap(),
            Draw::Indexed => list.draw_indexed(count, INSTANCES, 1, -2, 1).unwrap(),
            Draw::Indirect => list
                .execute_indirect(&plain, 1, args.gpu_va, None, None)
                .unwrap(),
            Draw::CountedIndexed => {
                let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
                let before = ei_icb.load(Ordering::Relaxed);
                list.execute_indirect(&layout, 2, indexed.gpu_va, None, Some(one.gpu_va))
                    .unwrap();
                assert_eq!(
                    ei_icb.load(Ordering::Relaxed),
                    before + u64::from(!shader_validation_enabled())
                );
            }
        }
        list.set_predication(None);
        list.barrier_list(&[transition(8, 0x800)]);
        let read = buffer(u64::from(PITCH * N), heap_type::READBACK);
        list.copy_texture_region(CopyLoc::Footprint(&read, footprint), [0; 3], sub(), None)
            .unwrap();
        let colors = layered::copy(&mut list, &color);
        let depths = layered::copy(&mut list, &depth);
        list.close().unwrap();
        if native {
            // The typed ordinary sibling must be rechecked even on replay.
            ordered::put(&heap, 2, uav);
            let e = q.try_submit(&[&list.cb]).unwrap_err();
            assert!(
                e.contains("native descriptor") && e.contains("slot 2"),
                "{e}"
            );
            ordered::put(&heap, 2, typed);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        for x in 0..N {
            let (h, c, z) = self.expected(x);
            for y in 0..N {
                let word = |r: &Resource, slice: usize| unsafe {
                    let ptr = r.buffer().unwrap().contents().as_ptr().cast::<u8>();
                    ptr.add((slice * N as usize + y as usize) * PITCH as usize + x as usize * 4)
                        .cast::<u32>()
                        .read_unaligned()
                };
                for slice in 0..4 {
                    assert_eq!(
                        word(&colors, slice),
                        c[slice],
                        "{self:?} color at {x},{y},{slice}"
                    );
                    assert_eq!(
                        f32::from_bits(word(&depths, slice)),
                        z[slice],
                        "{self:?} depth at {x},{y},{slice}"
                    );
                }
                assert_eq!(word(&read, 0), h, "{self:?} history at {x},{y}");
            }
        }
        eprintln!("ordered routing readback {self:?}");
    }
}

pub(super) fn run(dir: &Path, replay: bool, mode: &str) {
    match mode {
        "ordered-routes-prepare" => return bundle::prepare(dir),
        "ordered-routes-legacy" | "ordered-routes-partial" => {
            return bundle::compatibility(dir, mode.ends_with("-legacy"))
        }
        _ if replay => bundle::activate(dir),
        _ => (),
    }
    let native = mode != "ordered-routes-reference";
    let cache = pipeline::pso_cache().unwrap();
    let draws = || {
        let p = Arc::new(build(false, false, native).unwrap());
        let producer = if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        };
        assert_eq!(p.vs.producer, producer);
        assert_eq!(p.ps.as_ref().unwrap().producer, producer);
        let base = Case {
            both: false,
            layers: 1,
            read_only: false,
            strip: false,
            cut: None,
            draw: Draw::Direct,
            uniform: true,
        };
        base.draw(p.clone(), native);
        if !native {
            return;
        }
        assert_eq!(p.vs.function_name, native_dxil::ORDERED_VERTEX_ENTRY);
        assert_eq!(
            p.ps.as_ref().unwrap().function_name,
            native_dxil::ORDERED_FRAGMENT_ENTRY
        );
        if !replay {
            std::fs::write(dir.join("routed-vs"), p.vs.key.to_le_bytes()).unwrap();
        }
        for draw in [
            Draw::Direct,
            Draw::Indexed,
            Draw::Indirect,
            Draw::CountedIndexed,
        ] {
            Case {
                draw,
                uniform: false,
                ..base
            }
            .draw(p.clone(), true);
        }
        Case {
            strip: true,
            uniform: false,
            ..base
        }
        .draw(p.clone(), true);
        // Every reopened encoder needs the original read-only depth, and
        // its contents must still be available for the all-slice readback.
        Case {
            layers: 2,
            read_only: true,
            uniform: false,
            ..base
        }
        .draw(Arc::new(build(false, true, true).unwrap()), true);
        let restart = restart_pipeline(false, p.rs.clone());
        Case {
            strip: true,
            cut: Some(5),
            draw: Draw::CountedIndexed,
            uniform: false,
            ..base
        }
        .draw(restart, true);
        let both = Arc::new(build(true, false, true).unwrap());
        Case {
            both: true,
            uniform: false,
            ..base
        }
        .draw(both.clone(), true);
        for (pair, route) in [(p, false), (both, true)] {
            for strip in [false, true] {
                for draw in [Draw::Direct, Draw::Indexed] {
                    Case {
                        both: route,
                        layers: 2,
                        strip,
                        cut: None,
                        draw,
                        uniform: false,
                        read_only: false,
                    }
                    .draw(pair.clone(), true);
                }
            }
        }
    };
    if replay {
        let utilities = dxil_metal::pso_cache::run_archive_only(|| {
            draws();
            // Two primary PSOs, the demanded lazy ICB variant, predicate
            // expansion and the counted draw expander all hit before the
            // explicit check of the remaining utility descriptors.
            assert_eq!(cache.stats().archive_hits, 5);
            bundle::utilities()
        });
        assert_eq!(cache.stats().compiles, 0);
        assert_eq!(cache.stats().archive_hits, utilities + 3);
    } else {
        draws();
        if mode == "ordered-routes" {
            cache.flush().unwrap().expect("persist routed archive");
        }
    }
    eprintln!(
        "ordered routing on {} {:?}",
        cache.device_identity_str(),
        cache.stats()
    );
}

pub(super) fn reject(mode: &str) {
    let reason = if mode.ends_with("-stale") {
        "incompatible native raster-order routing entries"
    } else {
        "precompiled shader cache miss"
    };
    let e = dxil_metal::pso_cache::run_archive_only(|| build(false, false, false))
        .err()
        .expect(reason);
    assert!(e.contains(reason), "{e}");
    eprintln!("rejected as expected {e}");
}

fn exercise(instrumented: bool) {
    if BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || d3d12_metal::metal::device().is_none()
        || !dxil_metal::spirv_metal::metal_toolchain_supports_4_0()
    {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 and compiler"
        );
        eprintln!("skipping ordered routes (need Metal 4 device and compiler)");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "pf-ordered-routes-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    if instrumented {
        child(&dir, "ordered-routes-instrumented", "native", None);
    } else {
        child(&dir, "ordered-routes", "native", None);
        let ns = std::fs::read_to_string(dir.join("namespace")).unwrap();
        bundle::exercise(&dir, &ns);
        let key = u128::from_le_bytes(
            std::fs::read(dir.join("routed-vs"))
                .unwrap()
                .try_into()
                .unwrap(),
        );
        let cache = || {
            ShaderCache::new(
                CacheConfig {
                    disk_dir: Some(dir.join("shaders")),
                    memory_limit_bytes: 0,
                },
                &ns,
            )
        };
        let file = cache().entry_path(key).unwrap();
        let mut vs = (*cache()
            .get_or_compile(key, || panic!("missing vertex entry"))
            .unwrap())
        .clone();
        vs.function_name = "port_vertex".into();
        vs.reflection.function_name = vs.function_name.clone();
        std::fs::remove_file(&file).unwrap();
        cache().get_or_compile(key, || Ok(vs)).unwrap();
        child(&dir, "ordered-routes-stale", "native", Some(&ns));
        std::fs::remove_file(file).unwrap();
        child(&dir, "ordered-routes-miss", "native", Some(&ns));
        if CompilerPolicy::from_env().unwrap() != CompilerPolicy::Native
            && dxil_metal::converter_available()
        {
            std::fs::create_dir_all(dir.join("reference")).unwrap();
            child(
                &dir.join("reference"),
                "ordered-routes-reference",
                "msc",
                None,
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ordered_routing_and_sealed_replay() {
    exercise(false)
}

#[test]
fn ordered_routing_requires_an_ordered_pixel_shader() {
    let pixel = signed(include_bytes!("../fixtures/linked.ps.dxil"));
    let options = CompileOptions {
        native_ordered_routing: true,
        ..Default::default()
    };
    let err = native_dxil::translate(&CompileRequest::new(&pixel, None, &options))
        .err()
        .expect("ordinary pixel shader cannot select the ordered ABI");
    assert!(
        err.to_string()
            .contains("requires a raster-ordered pixel shader"),
        "{err}"
    );
}

#[test]
#[ignore = "requires macOS, iOS and iOS Simulator offline Metal toolchains"]
fn ordered_routing_offline() {
    use dxil_metal::spirv_metal::{compile_msl_to_metallib_for_target, MetalTarget};
    let rs = signature();
    let mut sources = vec![];
    for both in [false, true] {
        let (vs, ps) = stages(both);
        let d = description(&vs, &ps, false);
        let (v, p) = pipeline::portable_graphics_options(&d).unwrap();
        for (bytes, options) in [(&vs, v), (&ps, p)] {
            let t =
                native_dxil::translate(&CompileRequest::new(bytes, Some(&rs), &options)).unwrap();
            sources.push(t.msl);
        }
    }
    let utilities = d3d12_metal::metal::clear::bundled_source();
    for mut target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        for source in &sources {
            let lib = compile_msl_to_metallib_for_target(source, target).unwrap();
            assert!(lib.starts_with(b"MTLB"));
        }
        eprintln!("compiled four routed stages for {target:?}");
        target.min_os = (27, 0);
        target.msl.std_version = "metal4.1";
        let lib = compile_msl_to_metallib_for_target(&utilities, target).unwrap();
        assert!(lib.starts_with(b"MTLB"));
        eprintln!("compiled combined utility library for {target:?}");
    }
}

#[test]
#[ignore = "requires Metal Shader Validation on a physical device"]
fn ordered_routing_instrumented() {
    exercise(true)
}
