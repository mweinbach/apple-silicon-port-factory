//! Run the original layered material pair on controlled, overlapping triangles.
//! The resources and encoder state are generated. Only the shaders, root
//! signature and pipeline recipes are captured.
#[path = "ordered_routing/bundle.rs"]
pub(super) mod bundle;
use super::*;
use d3d12_metal::metal::{
    encstats::c::ei_icb,
    indirect::{arg, IndirectLayout},
};
use std::sync::atomic::Ordering;

pub(super) const KEYS: [u128; 3] = [
    0x467d565b1fd4e0e8b20c2b0e33103af5,
    0x4f6317c93f3d671096388c60ea5868d0,
    0xf6a35f6bc0dbe76a4f59a564e49ab975,
];
const TRIANGLES: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Equal,
    Compare,
    Discard,
}

pub(super) fn check_recipe(key: u128, vs: u128, ps: u128) {
    assert_eq!(vs, 0x1d6c5ed2c0f62a29dce7f65299c76535);
    assert_eq!(
        ps,
        if key == KEYS[2] {
            0x4ae75fab107e4567a54025ef9a00961a
        } else {
            0x3d1ebabc2236246b22fb60ba06261cf7
        }
    );
}

fn constants(h: &DescriptorHeap, layers: u32, mode: Mode, keep: &mut Vec<Box<Resource>>) {
    let (mut viewport, mut world) = projection();
    if mode == Mode::Compare {
        // Clip W equals world Z. Offset clip Z to obtain 1/2 + 1/(4W).
        viewport[4 * 7 + 2] = 0.25f32.to_bits();
    }
    viewport[4 * 28 + 3] = 16384; // enable the ordered state/depth update
    world[4 * 58] = layers; // VS computes triangle number modulo this word
    world[4 * 18 + 3] = ONE;
    let mut material = [0u32; 576];
    material[7] = ONE;
    material[17] = ONE;
    material[19] = ONE; // use the sampled volume for the opacity test
                        // b1.x bit 13 stays clear. Both original PS variants then jump around
                        // the lighting region containing six unspecified PHI inputs. The packed
                        // result below is defined on this path.
    for (reg, src) in [
        (0, &viewport[..]),
        (6, &world[..]),
        (1, &[0; 64]),
        (3, &[0; 64]),
        (11, &[0; 64]),
        (13, &material[..]),
    ] {
        let b = upload(src);
        put(
            h,
            128 + reg,
            views::cbv_entry(b.gpu_va, b.desc.Width as u32),
        );
        keep.push(b);
    }
}

fn buffers(h: &DescriptorHeap, mode: Mode, keep: &mut Vec<Box<Resource>>) {
    for (reg, fmt, stride) in [
        (77, 2, 0),
        (96, 2, 0),
        (94, 4, 0),
        (97, 39, 0),
        (102, 0, 96),
        (101, 0, 64),
        (103, 0, 128),
        (104, 0, 48),
        (78, 2, 0),
        (79, 4, 0),
        (68, 3, 0),
        (61, 0, 128),
        (73, 0, 128),
        (74, 0, 128),
        (76, 0, 16),
        (75, 3, 0),
        (80, 3, 0),
        (105, 3, 0),
    ] {
        let mut a = [0u32; 1536];
        match reg {
            101 => {
                a[1..4].fill(!0);
                a[15] = 0.5f32.to_bits();
            }
            102 => a[0] = 0x3400_3800, // opacity 1/2, threshold 1/4
            103 | 104 => {
                for i in [0, 5, 10] {
                    a[i] = ONE;
                }
                if reg == 103 {
                    a[12..15].fill(ONE);
                    a[16] = 0x3c00;
                }
            }
            97 => {
                // Packed position, tangent frame and UV. All vertices
                // in one primitive have the same tag in UV.x. The VS
                // divides it by 16384, and the PS packs it back into u1.y.
                for i in 0..TRIANGLES {
                    let tag = i + 1;
                    let w = if mode == Mode::Compare && i % 2 == 1 {
                        2
                    } else {
                        1
                    };
                    for (j, (x, y)) in [(-2i32, -2i32), (6, -2), (-2, 6)].into_iter().enumerate() {
                        let at = (3 * i as usize + j) * 4;
                        a[at..at + 4].copy_from_slice(&[
                            (x.wrapping_mul(w) as u32 & 65535) | ((y.wrapping_mul(w) as u32) << 16),
                            (2 * w as u32) | (700 << 16),
                            512 | (512 << 10) | (900 << 20),
                            tag,
                        ]);
                    }
                }
            }
            _ => (),
        }
        let b = upload(&a);
        let size = if stride > 0 {
            stride
        } else if fmt == 39 {
            4
        } else {
            16
        };
        let n = b.desc.Width as u32 / size;
        let view = desc(&[fmt, 1, 0x1688, 0, 0, 0, n, stride, u32::from(fmt == 39)]);
        put(
            h,
            reg - 57,
            views::srv_entry(Some(&b), Some(&view)).unwrap(),
        );
        keep.push(b);
    }
}

fn textures(
    l: &mut CommandList,
    h: &DescriptorHeap,
    samplers: &DescriptorHeap,
    zero: &Resource,
    volume: &Resource,
    keep: &mut Vec<Box<Resource>>,
) -> Entry {
    let mut sampled = None;
    // Bind the entire static contract, including the lighting resources
    // bypassed by the chosen material flags and both sampler classes.
    for (reg, kind, fmt) in [
        (107, 5, 41),
        (63, 5, 41),
        (70, 9, 41),
        (58, 9, 41),
        (60, 10, 41),
        (69, 4, 41),
        (64, 4, 40),
        (65, 4, 41),
        (121, 8, 41),
        (122, 8, 41),
        (99, 4, 42),
        (71, 5, 42),
        (72, 4, 42),
        (59, 5, 42),
        (62, 4, 42),
    ] {
        let n = match kind {
            5 | 8 => 2,
            9 => 6,
            10 => 12,
            _ => 1,
        };
        let r = tex(
            fmt,
            if fmt == 40 {
                resource_flags::ALLOW_DEPTH_STENCIL
            } else {
                0
            },
            if kind == 8 {
                dim::TEXTURE3D
            } else {
                dim::TEXTURE2D
            },
            n,
        );
        if fmt == 40 {
            let dsv = TargetView::dsv(&r, None).unwrap();
            unsafe {
                l.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap();
            }
            transition(l, &r, 0x10, 0x80);
        } else {
            for slice in 0..if kind == 8 { 1 } else { n as u32 } {
                l.copy_texture_region(
                    CopyLoc::Subresource(&r, slice),
                    [0; 3],
                    CopyLoc::Footprint(
                        if reg == 122 { volume } else { zero },
                        footprint(fmt, if kind == 8 { 2 } else { 1 }),
                    ),
                    None,
                )
                .unwrap();
            }
            transition(l, &r, COPY_DEST, 0x80);
        }
        let len = if matches!(kind, 5 | 10) { 2 } else { 0 };
        let view = desc(&[
            if fmt == 40 { 41 } else { fmt },
            kind,
            0x1688,
            0,
            0,
            1,
            0,
            len,
        ]);
        let entry = views::srv_entry(Some(&r), Some(&view)).unwrap();
        put(h, reg - 57, entry);
        if reg == 122 {
            put(h, 384, entry);
            sampled = Some(entry);
        }
        keep.push(r);
    }
    for (slot, filter) in [(2, 0x15), (4, 0x95)] {
        put(
            samplers,
            slot,
            views::sampler_entry(&views::SamplerDesc {
                filter,
                address: [3; 3],
                mip_lod_bias: 0.,
                max_anisotropy: 1,
                comparison: 4,
                border: [0.; 4],
                min_lod: 0.,
                max_lod: 32.,
            })
            .unwrap(),
        );
    }
    sampled.unwrap()
}

// The packed frame decodes to a normal near -Z and a tangent near
// (0.862, 0.418, -0.287). The triangle is back-facing. Octahedral
// quantization of the flipped normal and original tangent gives 127, 255,
// 198, 52, with the handedness bit set. Vertex tint is white and the
// unlit zero RGB exports encode as three full inverse-brightness fields.
fn expected(layers: u32, reverse: bool, mode: Mode) -> ([u32; 4], f32, Vec<f32>) {
    let frame = 127 | (255 << 8) | (198 << 16) | (52 << 24) | (1 << 31);
    let mut state = [0; 4];
    let mut z = 0.;
    let mut dsv = vec![1.; layers as usize];
    for step in 0..TRIANGLES {
        let i = if reverse { TRIANGLES - 1 - step } else { step };
        let depth = match mode {
            Mode::Discard => continue,
            Mode::Equal => 0.5,
            Mode::Compare if i % 2 == 0 => 0.75,
            Mode::Compare => 0.625,
        };
        // The selected branch discards only when the previous u2 value is
        // strictly greater, even if that value came from the other slice.
        if z > depth {
            continue;
        }
        state = [frame, i + 1, u32::MAX, u32::MAX];
        z = depth;
        dsv[(i % layers) as usize] = depth;
    }
    (state, z, dsv)
}

#[derive(Clone, Copy, Debug)]
enum Order {
    Forward,
    Reverse,
    IndirectReverse,
    CountedReverse,
}

fn draw(p: Arc<GraphicsPipeline>, layers: u32, order: Order, mode: Mode) {
    let reverse = !matches!(order, Order::Forward);
    let native = p.vs.producer.is_native();
    let q = Queue::new(ListType::Direct, "routed material").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let h = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 512, true, "views").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 32, true, "samplers").unwrap();
    let words = (W * ROW / 4) as usize;
    let zero = upload(&vec![0; 2 * words]);
    let mut keep = vec![];
    constants(&h, layers, mode, &mut keep);
    buffers(&h, mode, &mut keep);
    let volume = upload(&vec![
        if mode == Mode::Discard { 0 } else { ONE };
        2 * words
    ]);
    let sampled = textures(&mut l, &h, &samplers, &zero, &volume, &mut keep);
    let mut planes = vec![];
    for (i, fmt) in [3, 41].into_iter().enumerate() {
        let r = tex(
            fmt,
            resource_flags::ALLOW_UNORDERED_ACCESS,
            dim::TEXTURE2D,
            1,
        );
        l.copy_texture_region(
            CopyLoc::Subresource(&r, 0),
            [0; 3],
            CopyLoc::Footprint(&zero, footprint(fmt, 1)),
            None,
        )
        .unwrap();
        transition(&mut l, &r, COPY_DEST, UAV);
        put(
            &h,
            257 + i,
            views::uav_entry(Some(&r), Some(&desc(&[fmt, 4]))).unwrap(),
        );
        planes.push((r, buffer(words, heap_type::READBACK)));
    }
    let depth = tex(
        40,
        resource_flags::ALLOW_DEPTH_STENCIL,
        dim::TEXTURE2D,
        layers as u16,
    );
    let dsv = TargetView::dsv(&depth, None).unwrap();
    unsafe {
        l.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap();
    }
    l.set_render_targets(vec![], Some(dsv));
    l.set_viewports_raw(&[(0., 0., W as f32, W as f32, 0., 1.)]);
    l.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: W as i32,
        bottom: W as i32,
    }]);
    l.gfx.topology = d3d::TRIANGLELIST;
    l.set_descriptor_heaps(h.gpu_base, samplers.gpu_base);
    l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    let mut inline = [0; 24];
    // The two PS variants unpack different halves of b15. Both select
    // the same live Texture3D and sampler. No other direct slot is needed.
    inline[0] = 384;
    inline[1] = 384 << 16;
    inline[18] = 2 << 16;
    inline[20] = 2;
    l.gfx_root.set_constants(0, 0, &inline).unwrap();
    let stride = std::mem::size_of::<Entry>() as u64;
    for (slot, address) in [
        (1, h.gpu_base),
        (2, h.gpu_base),
        (3, h.gpu_base + 128 * stride),
        (4, h.gpu_base + 256 * stride),
        (5, samplers.gpu_base),
    ] {
        l.gfx_root.set_table(slot, address).unwrap();
    }
    l.set_graphics_pipeline(p);
    // Reverse whole triples via IA. This preserves the VS vertex IDs,
    // hence both the UV tag and the selected slice of each triangle.
    let indices: Vec<_> = (0..TRIANGLES)
        .rev()
        .flat_map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
        .collect();
    let ib = upload(&indices);
    let args = upload(&[3 * TRIANGLES, 1, 0, 0, 0]);
    let count = upload(&[1, 0]);
    if reverse {
        l.gfx.ib = Some((ib.gpu_va, ib.desc.Width as u32, 42));
    }
    match order {
        Order::Forward => l.draw(3 * TRIANGLES, 1, 0, 0).unwrap(),
        Order::Reverse => l.draw_indexed(3 * TRIANGLES, 1, 0, 0, 0).unwrap(),
        Order::IndirectReverse | Order::CountedReverse => {
            let sig = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
            let counted = matches!(order, Order::CountedReverse);
            let before = ei_icb.load(Ordering::Relaxed);
            l.execute_indirect(&sig, 1, args.gpu_va, None, counted.then_some(count.gpu_va))
                .unwrap();
            assert_eq!(ei_icb.load(Ordering::Relaxed), before + u64::from(counted));
        }
    }
    for (r, b) in &planes {
        transition(&mut l, r, UAV, COPY_SOURCE);
        l.copy_texture_region(
            CopyLoc::Footprint(b, footprint(r.desc.Format, 1)),
            [0; 3],
            CopyLoc::Subresource(r, 0),
            None,
        )
        .unwrap();
    }
    transition(&mut l, &depth, 0x10, COPY_SOURCE);
    let depth_read: Vec<_> = (0..layers)
        .map(|slice| {
            let b = buffer(words, heap_type::READBACK);
            l.copy_texture_region(
                CopyLoc::Footprint(&b, footprint(40, 1)),
                [0; 3],
                CopyLoc::Subresource(&depth, slice),
                None,
            )
            .unwrap();
            b
        })
        .collect();
    l.close().unwrap();
    if native {
        // Mutate the selected heap entry after close. Even a sealed PSO must
        // reject the wrong view, then observe the restored descriptor.
        put(
            &h,
            384,
            views::uav_entry(Some(&planes[0].0), Some(&desc(&[3, 4]))).unwrap(),
        );
        let e = q.try_submit(&[&l.cb]).unwrap_err();
        assert!(
            e.contains("native descriptor") && e.contains("slot 384"),
            "{e}"
        );
        put(&h, 384, sampled);
    }
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let (packed, depth, slices) = expected(layers, reverse, mode);
    for y in 0..W {
        for x in 0..W {
            let read = |b: &Resource, lanes: u32, c: u32| unsafe {
                let ptr = b.cpu_ptr().unwrap().cast::<u32>();
                ptr.add((y * ROW / 4 + x * lanes + c) as usize)
                    .read_unaligned()
            };
            let state = [0, 1, 2, 3].map(|c| read(&planes[0].1, 4, c));
            let z = f32::from_bits(read(&planes[1].1, 1, 0));
            assert_eq!(state, packed, "packed state at {x},{y}");
            assert_eq!(z, depth, "ordered depth at {x},{y}");
            for (slice, b) in depth_read.iter().enumerate() {
                assert_eq!(
                    f32::from_bits(read(b, 1, 0)),
                    slices[slice],
                    "DSV at {x},{y},{slice}"
                );
            }
        }
    }
    eprintln!("verified all pixels, layers={layers} order={order:?} mode={mode:?}");
}

pub(super) fn exercise(p: Arc<GraphicsPipeline>, native: bool) {
    if native {
        assert_eq!(
            p.vs.function_name,
            dxil_metal::native_dxil::ORDERED_VERTEX_ENTRY
        );
        assert_eq!(
            p.ps.as_ref().unwrap().function_name,
            dxil_metal::native_dxil::ORDERED_FRAGMENT_ENTRY
        );
    }
    draw(p.clone(), 1, Order::Forward, Mode::Discard);
    draw(p.clone(), 1, Order::IndirectReverse, Mode::Compare);
    for order in [Order::Forward, Order::Reverse] {
        for mode in [Mode::Equal, Mode::Compare] {
            draw(p.clone(), 1, order, mode);
            if native {
                draw(p.clone(), 2, order, mode);
            }
        }
    }
}

#[test]
#[ignore = "requires the original portable graphics inventory and physical Metal"]
fn original_routed_draw() {
    isolated(
        "routing::original_routed_draw",
        "native",
        false,
        Selection::Routed,
    );
}

#[test]
#[ignore = "requires the original portable graphics inventory and Metal Shader Validation"]
fn original_routed_validation() {
    isolated(
        "routing::original_routed_validation",
        "native",
        true,
        Selection::Routed,
    );
}

#[test]
#[ignore = "requires the original portable graphics inventory and MSC"]
fn original_routed_reference() {
    isolated(
        "routing::original_routed_reference",
        "msc",
        false,
        Selection::Routed,
    );
}

pub(super) fn counted(p: Arc<GraphicsPipeline>) {
    draw(p, 1, Order::CountedReverse, Mode::Compare);
}

#[test]
#[ignore = "requires the original v1 in-app inventory and physical Metal"]
fn original_routed_v1() {
    bundle::legacy();
}

#[test]
#[ignore = "requires the original inventory and all three offline Metal toolchains"]
fn original_routed_offline() {
    use dxil_metal::{
        native::translate_native,
        native_dxil::translate_strict,
        spirv_metal::{compile_msl_to_metallib_for_target, MetalTarget},
        CompileRequest, RootSignature, RootSignatureDesc,
    };
    let m = PortablePsoManifest::load(env::var_os("PORT_TEST_GRAPHICS_MANIFEST").unwrap()).unwrap();
    assert!(m.clean_tail);
    let mut built = std::collections::HashSet::new();
    with_recipes(&m, Selection::Routed, |c| {
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&c.root).unwrap());
        let (v, p) = pipeline::portable_graphics_options(&c.desc).unwrap();
        for (bytes, options, edges) in [(c.desc.vs, v, 0), (c.desc.ps.unwrap(), p, 6)] {
            assert!(options.native_ordered_routing);
            let request = CompileRequest::new(bytes, Some(&rs), &options);
            if !built.insert(request.cache_key("offline-test")) {
                continue;
            }
            let stage = translate_native(&request).unwrap();
            let notes = stage.source_notes();
            assert_eq!(
                notes.iter().filter(|n| n.kind() == "undef_phi").count(),
                edges
            );
            if edges == 0 {
                translate_strict(&request).unwrap();
            } else {
                let err = translate_strict(&request)
                    .err()
                    .expect("unspecified PHI inputs");
                assert!(err.to_string().contains("undef"), "{err}");
            }
            for target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                let lib = compile_msl_to_metallib_for_target(&stage.msl, target).unwrap();
                assert!(lib.starts_with(b"MTLB"));
                eprintln!(
                    "{} {target:?}, {edges} unspecified PHI inputs",
                    stage.source_entry
                );
            }
        }
    });
    assert_eq!(built.len(), Selection::Routed.libraries());
}
