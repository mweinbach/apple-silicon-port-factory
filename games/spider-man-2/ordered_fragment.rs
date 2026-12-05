#![cfg(target_os = "macos")]
//! Run captured VS, PS, root signatures and original PSO variants on generated
//! inputs. See docs/design/NATIVE_RASTER_ORDER.md for the capture and commands.
//! All offsets below refer to those exact blobs. Keep them out of the renderer.
use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::{Barrier, CommandAllocator, CommandList, CopyLoc, TargetView},
        descriptor::{self, heap_kind, DescriptorHeap},
        pipeline::{self, GraphicsDesc, GraphicsPipeline},
        pso_manifest::{blend_from_portable, prewarm_into_cache},
        queue::{ListType, Queue},
        resource::Resource,
        views::{self, Entry},
    },
    state::{raster, raster_state, DepthStencilState, RasterizerDesc},
    topology::d3d,
    types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc},
};
use dxil_metal::native::NativeBindings;
use dxil_metal::{
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PortablePsoManifest,
        PsoRecipe, RECORDS_FILE,
    },
    BackendKind, ShaderPipeline, ShaderProducer,
};
use std::{env, fs, path::Path, process::Command, sync::Arc};

#[path = "ordered_routing.rs"]
mod routing;

const W: u32 = 16;
const ROW: u32 = 256;
const LAYERS: u32 = 259;
const KEYS: [u128; 2] = [
    0xa690173fb71c71163bbc96a478b0b5a9,
    0xb8b48a8850dbc03b756d018acbe70f2a,
];
const COPY_DEST: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;
const UAV: u32 = 8;
const ONE: u32 = 1f32.to_bits();

fn set(dst: &mut [u32], offset: usize, floats: &[f32]) {
    for (word, value) in dst[offset..offset + floats.len()].iter_mut().zip(floats) {
        *word = value.to_bits();
    }
}

fn resource(d: ResourceDesc, kind: u32) -> Box<Resource> {
    let props = HeapProperties {
        Type: kind,
        ..Default::default()
    };
    // The live registry refers to the stable address until GPU completion.
    let r = Box::new(Resource::new_committed_default(&d, &props, "synthetic").unwrap());
    r.register_ptr();
    r
}

fn buffer(n: usize, ty: u32) -> Box<Resource> {
    resource(
        ResourceDesc {
            Dimension: dim::BUFFER,
            Width: (4 * n) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        ty,
    )
}

fn upload(a: &[u32]) -> Box<Resource> {
    let r = buffer(a.len(), heap_type::UPLOAD);
    // Fresh, mapped upload allocation of exactly a.len() words.
    unsafe { std::ptr::copy_nonoverlapping(a.as_ptr(), r.cpu_ptr().unwrap().cast(), a.len()) }
    r
}

fn tex(fmt: u32, flags: u32, dim: u32, n: u16) -> Box<Resource> {
    resource(
        ResourceDesc {
            Dimension: dim,
            Width: W.into(),
            Height: W,
            DepthOrArraySize: n,
            MipLevels: 1,
            Format: fmt,
            SampleCount: 1,
            Flags: flags,
            ..Default::default()
        },
        heap_type::DEFAULT,
    )
}

fn footprint(fmt: u32, depth: u32) -> PlacedFootprint {
    PlacedFootprint {
        offset: 0,
        format: fmt,
        width: W,
        height: W,
        depth,
        row_pitch: ROW,
        _pad: 0,
    }
}

fn transition(l: &mut CommandList, r: &Resource, before: u32, after: u32) {
    l.barrier_list(&[Barrier::Transition(r as *const _ as usize, before, after)]);
}

fn desc(words: &[u32]) -> [u8; 40] {
    let mut out = [0; 40];
    for (d, w) in out.chunks_exact_mut(4).zip(words) {
        d.copy_from_slice(&w.to_le_bytes());
    }
    out
}

fn put(h: &DescriptorHeap, n: usize, v: Entry) {
    assert!(n < h.count as usize);
    // One complete slot of this live CPU descriptor heap, before submission.
    unsafe { (h.cpu_base as *mut Entry).add(n).write_unaligned(v) };
    descriptor::bump_desc_heap_gen();
}

fn clip_w(i: u32, reverse: bool) -> u32 {
    1 << ((if reverse { LAYERS - 1 - i } else { i }) % 3)
}
// All three helpers append the owners named by live descriptors. Each
// resource needs a stable address for the renderer through GPU completion.
fn projection() -> ([u32; 192], [u32; 320]) {
    // Root parameter 3 starts at b0. All matrices are identity except
    // the two projections below. Fix the viewport and disable jitter.
    let mut cb0 = [0u32; 192];
    for base in [0, 4, 8, 12, 19] {
        for j in 0..4 {
            cb0[4 * base + 5 * j] = ONE;
        }
    }
    // Current and previous homogeneous w both equal world z. Offset
    // previous clip xy by (1/4,-1/8), keeping all motion values dyadic.
    set(&mut cb0, 24, &[0., 0., 0.5, 1., 0., 0., 0., 0.]);
    set(&mut cb0, 40, &[0., 0., 0.5, 1., 0.25, -0.125, 0., 0.]);
    cb0[111] = ONE;
    set(
        &mut cb0,
        128,
        &[
            0.,
            0.,
            2.,
            1.,
            16.,
            16.,
            1.,
            0.,
            1. / 16.,
            1. / 16.,
            1.,
            1.,
            0.01,
            100.,
        ],
    );
    let mut cb6 = [0u32; 320];
    cb6[232] = 1;
    cb6[257] = ONE;
    (cb0, cb6)
}

fn bind_constants(h: &DescriptorHeap, keep: &mut Vec<Box<Resource>>) {
    let (cb0, cb6) = projection();
    for (reg, src) in [(0, &cb0[..]), (6, &cb6[..]), (1, &[0; 64])] {
        let b = upload(src);
        put(
            h,
            128 + reg,
            views::cbv_entry(b.gpu_va, b.desc.Width as u32),
        );
        keep.push(b)
    }
}

fn bind_buffers(h: &DescriptorHeap, reverse: bool, keep: &mut Vec<Box<Resource>>) {
    let count = 3 * LAYERS as usize;
    // Table slot zero maps to t57. Supply both packed and expanded
    // position streams, a near -Z normal, identity instance transforms
    // and blend mode 3. Texture contributions vanish on this material path.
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
    ] {
        let mut a = vec![0u32; 8192];
        match reg {
            101 => {
                a[1..4].fill(!0);
                a[15] = 0.5f32.to_bits();
            }
            102 => a[0] = 0x3800, // opacity 1/2, alpha test 0
            103 | 104 => {
                for i in [0, 5, 10] {
                    a[i] = ONE
                }
                if reg == 103 {
                    a[12..15].fill(ONE);
                    a[16] = 0x3c00;
                    a[27] = 3;
                }
            }
            94 | 97 => {
                for i in 0..count {
                    let w = clip_w((i / 3) as u32, reverse) as i32;
                    let (x, y) = [(-2, -2), (6, -2), (-2, 6)][i % 3];
                    let (x, y, z) = ((x * w) as u32, (y * w) as u32, 2 * w as u32);
                    if reg == 97 {
                        a[4 * i..4 * i + 4].copy_from_slice(&[
                            (x & 65535) | (y << 16),
                            z,
                            0x1ff7fdff,
                            0,
                        ])
                    } else {
                        a[8 * i..8 * i + 3].copy_from_slice(&[x, y, z])
                    }
                }
            }
            _ => (),
        }
        let b = upload(&a);
        let n = b.desc.Width as u32
            / if stride > 0 {
                stride
            } else if fmt == 39 {
                4
            } else {
                16
            };
        let view = desc(&[fmt, 1, 0x1688, 0, 0, 0, n, stride, u32::from(fmt == 39)]);
        put(
            h,
            reg - 57,
            views::srv_entry(Some(&b), Some(&view)).unwrap(),
        );
        keep.push(b);
    }
}

fn bind_textures(
    l: &mut CommandList,
    h: &DescriptorHeap,
    sampler: &DescriptorHeap,
    zero: &Resource,
    keep: &mut Vec<Box<Resource>>,
) {
    for (reg, kind, n) in [(107, 5, 2), (70, 9, 6), (122, 8, 2)] {
        let r = tex(
            41,
            0,
            if kind == 8 {
                dim::TEXTURE3D
            } else {
                dim::TEXTURE2D
            },
            n,
        );
        for slice in 0..if kind == 8 { 1 } else { n as u32 } {
            l.copy_texture_region(
                CopyLoc::Subresource(&r, slice),
                [0; 3],
                CopyLoc::Footprint(zero, footprint(41, if kind == 8 { 2 } else { 1 })),
                None,
            )
            .unwrap();
        }
        transition(l, &r, COPY_DEST, 0x80); // pixel shader resource
        let view = desc(&[41, kind, 0x1688, 0, 0, 1, 0, if kind == 5 { 2 } else { 0 }]);
        put(
            h,
            reg - 57,
            views::srv_entry(Some(&r), Some(&view)).unwrap(),
        );
        keep.push(r);
    }
    put(
        sampler,
        2,
        views::sampler_entry(&views::SamplerDesc {
            filter: 0x15,
            address: [3; 3],
            mip_lod_bias: 0.,
            max_anisotropy: 1,
            comparison: 1,
            border: [0.; 4],
            min_lod: 0.,
            max_lod: 32.,
        })
        .unwrap(),
    );
}

fn draw(p: Arc<GraphicsPipeline>, reverse: bool) {
    let q = Queue::new(ListType::Direct, "overlap").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let h = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 512, true, "views").unwrap();
    let sampler = DescriptorHeap::new(heap_kind::SAMPLER, 32, true, "samplers").unwrap();
    let pitch = (W * ROW / 4) as usize;
    let zero = upload(&vec![0; 2 * pitch]);
    let ones = upload(&vec![ONE; pitch]);
    let mut keep = vec![];
    bind_constants(&h, &mut keep);
    bind_buffers(&h, reverse, &mut keep);
    bind_textures(&mut l, &h, &sampler, &zero, &mut keep);

    // u1 is depth, u2 is motion, u3..u5 hold packed surface data.
    // Use nonzero initial floats, and preserve both channels on readback.
    let mut planes = vec![];
    for (i, fmt) in [41, 16, 17, 17, 17].into_iter().enumerate() {
        let r = tex(
            fmt,
            resource_flags::ALLOW_UNORDERED_ACCESS,
            dim::TEXTURE2D,
            1,
        );
        l.copy_texture_region(
            CopyLoc::Subresource(&r, 0),
            [0; 3],
            CopyLoc::Footprint(if i < 2 { &ones } else { &zero }, footprint(fmt, 1)),
            None,
        )
        .unwrap();
        transition(&mut l, &r, COPY_DEST, UAV);
        put(
            &h,
            257 + i,
            views::uav_entry(Some(&r), Some(&desc(&[fmt, 4]))).unwrap(),
        );
        planes.push((r, buffer(pitch, heap_type::READBACK)));
    }
    let depth = tex(20, resource_flags::ALLOW_DEPTH_STENCIL, dim::TEXTURE2D, 1);
    let dsv = TargetView::dsv(&depth, None).unwrap();
    // The DSV references the boxed depth resource through wait_idle.
    unsafe { l.clear_dsv(&dsv, true, 1., true, 0, &[]).unwrap() }
    l.set_render_targets(vec![], Some(dsv));
    l.set_viewports_raw(&[(0., 0., W as f32, W as f32, 0., 1.)]);
    l.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: W as i32,
        bottom: W as i32,
    }]);
    l.gfx.topology = d3d::TRIANGLELIST;
    l.set_descriptor_heaps(h.gpu_base, sampler.gpu_base);
    l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    l.gfx_root.set_constants(0, 0, &[0; 24]).unwrap();
    let stride = std::mem::size_of::<Entry>() as u64;
    for (n, address) in [
        (1, h.gpu_base),
        (2, h.gpu_base),
        (3, h.gpu_base + 128 * stride),
        (4, h.gpu_base + 256 * stride),
        (5, sampler.gpu_base),
    ] {
        l.gfx_root.set_table(n, address).unwrap()
    }
    l.set_graphics_pipeline(p);
    l.draw(3 * LAYERS, 1, 0, 0).unwrap();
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
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    check_pixels(&planes, reverse);
}

fn expected_pixels(reverse: bool) -> [u32; 9] {
    // Independent reduction of this material branch. Opacity 1/2 mixes
    // reciprocal depth (D3D SV_Position.w is w), and screen-space motion.
    // The previous clip offsets times half the viewport with Y inverted
    // give current minus previous = (-2/w, -1/w). Only round at the end.

    let mut inv = 1f64;
    let (mut x, mut y) = (1f64, 1f64);
    for i in 0..LAYERS {
        let w = clip_w(i, reverse) as f64;
        inv = (inv + 1. / w) * 0.5;
        x = (x - 2. / w) * 0.5;
        y = (y - 1. / w) * 0.5;
    }
    // The remaining three uint2 planes are invariant after the first
    // layer. The near -Z normal maps each axis just below 2047.5 and
    // sets the negative hemisphere bit. The selected material sets bit 25.
    // In the next word the zero branch sets bit 31 and starts its UNORM8
    // field at one. Subsequent layers unpack and re-pack that same value.
    // Color and all remaining fields stay zero.
    let normal = (1 << 24) | (2047 << 12) | 2047;
    [
        ((1. / inv) as f32).to_bits(),
        (x as f32).to_bits(),
        (y as f32).to_bits(),
        normal,
        1 << 25,
        (1 << 31) | (255 << 23),
        0,
        0,
        0,
    ]
}

fn check_pixels(planes: &[(Box<Resource>, Box<Resource>)], reverse: bool) {
    let expected = expected_pixels(reverse);
    assert_ne!(expected, expected_pixels(!reverse));
    let mut errors = 0;
    let mut max = [0f32; 3];
    for py in 0..W {
        for px in 0..W {
            let mut got = Vec::with_capacity(9);
            for (i, (_, b)) in planes.iter().enumerate() {
                let n = if i == 0 { 1 } else { 2 };
                // Submission completed. Each row fits one R32 or RG32 row in ROW bytes.
                for c in 0..n {
                    got.push(unsafe {
                        b.cpu_ptr()
                            .unwrap()
                            .cast::<u32>()
                            .add((py * ROW / 4 + px * n + c) as usize)
                            .read_unaligned()
                    })
                }
            }
            for i in 0..9 {
                let ok = if i < 3 {
                    let err = (f32::from_bits(got[i]) - f32::from_bits(expected[i])).abs();
                    max[i] = max[i].max(err);
                    err <= 0.000002
                } else {
                    got[i] == expected[i]
                };
                if !ok {
                    if errors < 3 {
                        eprintln!(
                            "mismatch {px},{py}[{i}] {:#x} vs {:#x}",
                            got[i], expected[i]
                        )
                    }
                    errors += 1
                }
            }
        }
    }
    eprintln!("reverse {reverse} {} pixels {LAYERS} layers, max absolute depth/velocity errors {max:?}, {errors} mismatches",W*W);
    assert_eq!(errors, 0);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Fixed,
    Routed,
    // Request an extra lazy variant at draw time. No such demand is recorded
    // in the three routed recipes. Account for it separately.
    Counted,
}

impl Selection {
    fn keys(self) -> &'static [u128] {
        match self {
            Self::Fixed => &KEYS,
            Self::Routed | Self::Counted => &routing::KEYS,
        }
    }

    fn libraries(self) -> usize {
        match self {
            Self::Fixed => 2,                  // one VS and one PS
            Self::Routed | Self::Counted => 3, // one VS and two PS
        }
    }
}

// Start with only the original recipes. This makes the archive consumed by
// the live draw come from the offline prewarmer, which has no draw state.
fn prewarm(m: &PortablePsoManifest, dir: &Path, selection: Selection) {
    let keys = selection.keys();
    let subset = dir.join("recipes");
    let mut records = Vec::new();
    for entry in m.entries.iter().filter(|e| keys.contains(&e.key)) {
        for hash in entry.recipe.blob_hashes() {
            write_atomic_once(&blob_path(&subset, hash), &m.read_blob(hash).unwrap()).unwrap();
        }
        records.extend(encode_framed_payload(&encode_recipe(&entry.recipe)));
    }
    fs::write(subset.join(RECORDS_FILE), records).unwrap();
    let report = prewarm_into_cache(pipeline::pso_cache().unwrap(), &[subset], 1).unwrap();
    assert_eq!(report.tier1_failed + report.pso_failed, 0);
    assert_eq!(report.tier1_new_compiles, selection.libraries());
    assert_eq!(report.pso_new_compiles, keys.len());
}

struct Captured<'a> {
    root: Vec<u8>,
    desc: GraphicsDesc<'a>,
    lazy_icb: bool,
    immutable: bool,
    opt_v2: bool,
}

fn with_recipes(m: &PortablePsoManifest, selection: Selection, mut test: impl FnMut(Captured<'_>)) {
    let keys = selection.keys();
    let routed = selection != Selection::Fixed;
    for &key in keys {
        let e = m
            .entries
            .iter()
            .find(|e| e.key == key)
            .expect("original recipe");
        let PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash: Some(ps_hash),
            blend,
            sample_mask,
            ref input_layout,
            strip_cut,
            topology_type,
            ref rtv_formats,
            dsv_format,
            sample_count,
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } = e.recipe
        else {
            panic!()
        };
        assert!(!with_icb);
        if routed {
            routing::check_recipe(key, vs_hash, ps_hash);
            assert!(lazy_icb && immut_opt && input_layout.is_empty());
            assert_eq!((topology_type, strip_cut, sample_mask), (3, 0, u32::MAX));
            assert!(rtv_formats.is_empty() && dsv_format == 40 && sample_count == 1);
        } else {
            assert_eq!(vs_hash, 0xc6449e92628e7bbdeaa2279ffa72ba8e);
            assert_eq!(ps_hash, 0xdd20f86c2aa8fe661ea9bfce18356440);
        }
        assert_eq!(pso_opt_v2, key == keys[0]);
        let (vs, ps) = (m.read_blob(vs_hash).unwrap(), m.read_blob(ps_hash).unwrap());
        // Fill, cull and depth-test state are live inputs absent from the recipe.
        let d = GraphicsDesc {
            vs: &vs,
            ps: Some(&ps),
            blend: blend_from_portable(blend),
            sample_mask,
            input_layout: input_layout.clone(),
            strip_cut,
            topology_type,
            rtv_formats: rtv_formats.clone(),
            dsv_format,
            sample_count,
            raster: raster_state(&RasterizerDesc {
                FillMode: raster::FILL_SOLID,
                CullMode: raster::CULL_NONE,
                DepthClipEnable: 1,
                ..Default::default()
            }),
            depth_stencil: if routed {
                DepthStencilState {
                    depth_write: true,
                    ..DepthStencilState::without_depth_stencil()
                }
            } else {
                DepthStencilState {
                    depth_write: false,
                    ..Default::default()
                }
            },
        };
        eprintln!("recipe {key:032x} VS {vs_hash:032x} PS {ps_hash:032x}");
        test(Captured {
            root: m.read_blob(rs_hash).unwrap(),
            desc: d,
            lazy_icb,
            immutable: immut_opt,
            opt_v2: pso_opt_v2,
        });
    }
}

fn run(m: &PortablePsoManifest, selection: Selection) {
    with_recipes(m, selection, |c| {
        let rs = ShaderPipeline::global()
            .unwrap()
            .root_signature(&c.root)
            .unwrap();
        let p = Arc::new(
            GraphicsPipeline::new_with_pso_opts(
                rs,
                &c.desc,
                "original",
                c.lazy_icb,
                c.immutable,
                c.opt_v2,
            )
            .unwrap(),
        );
        eprintln!("{:?} MSC slot {}", p.vs.producer, p.ps_uses_rov);
        let native = env::var("PORT_SHADER_COMPILER").unwrap() == "native";
        let producer = if native {
            ShaderProducer::NativeDxil
        } else if dxil_metal::precompiled::active().is_some() {
            // These original v1 entries predate producer tags. Keep their
            // provenance distinct from the fresh reference conversion.
            ShaderProducer::Unrecorded
        } else {
            ShaderProducer::Msc
        };
        assert_eq!(p.vs.producer, producer);
        assert_eq!(p.ps.as_ref().unwrap().producer, producer);
        assert!(p.ps_writes_uav);
        assert_eq!(p.ps_uses_rov, !native, "only MSC binds uniform_frag");
        if native {
            let Some(NativeBindings::Dxil(rows)) = &p.ps.as_ref().unwrap().native_bindings else {
                panic!("missing DXIL resource contract")
            };
            assert_eq!(
                rows.iter().filter(|a| a.raster_ordered).count(),
                if selection == Selection::Fixed { 5 } else { 2 }
            );
        }
        match selection {
            Selection::Routed => routing::exercise(p, native),
            Selection::Counted => routing::counted(p),
            Selection::Fixed => {
                draw(p.clone(), false);
                draw(p, true);
            }
        }
    });
}

fn exercise(dir: &Path, sealed: bool, instrumented: bool, selection: Selection) {
    let keys = selection.keys();
    let m = PortablePsoManifest::load(env::var_os("PORT_TEST_GRAPHICS_MANIFEST").unwrap()).unwrap();
    assert!(m.clean_tail);
    let shaders = ShaderPipeline::global().unwrap();
    let cache = pipeline::pso_cache().unwrap();
    assert_eq!(shaders.backend() == BackendKind::CacheOnly, sealed);
    if sealed {
        dxil_metal::pso_cache::run_archive_only(|| run(&m, selection));
        assert_eq!(shaders.stats().compiles, 0);
        assert_eq!(shaders.stats().disk_hits as usize, selection.libraries());
        assert_eq!(cache.stats().compiles, 0);
        assert_eq!(cache.stats().archive_hits as usize, keys.len());
    } else {
        if !instrumented && env::var("PORT_SHADER_COMPILER").unwrap() == "native" {
            prewarm(&m, dir, selection);
        }
        run(&m, selection);
        assert_eq!(shaders.stats().compiles as usize, selection.libraries());
        if !instrumented {
            assert_eq!(cache.stats().compiles as usize, keys.len());
            cache.flush().unwrap();
        }
        fs::write(dir.join("namespace"), shaders.converter_fingerprint()).unwrap();
    }
    eprintln!(
        "{} shader disk hits, {} shader compiles, {:?}",
        shaders.stats().disk_hits,
        shaders.stats().compiles,
        cache.stats()
    );
}

// Shader and archive policy are process globals. Always open the sealed
// cache in a fresh process so in-memory hits cannot satisfy the replay.
fn isolated(name: &str, policy: &str, instrumented: bool, selection: Selection) {
    const CHILD: &str = "PF_ORIGINAL_DRAW_DIR";
    if let Some(dir) = env::var_os(CHILD) {
        if routing::bundle::player(Path::new(&dir)) {
            return;
        }
        exercise(
            Path::new(&dir),
            env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only",
            instrumented,
            selection,
        );
        return;
    }
    env::var_os("PORT_TEST_GRAPHICS_MANIFEST")
        .expect("set PORT_TEST_GRAPHICS_MANIFEST to the original manifest directory");
    let dir = env::temp_dir().join(format!(
        "pf-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let absent = dir.join("absent");
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args([
        "--exact",
        name,
        "--ignored",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(CHILD, &dir)
    .env("MTL_DEBUG_LAYER", "1")
    .env_remove("MTL_SHADER_VALIDATION")
    .env("PORT_SHADER_COMPILER", policy)
    .env("PORT_SHADER_BACKEND", "inprocess")
    .env("PORT_SHADER_CACHE", dir.join("shaders"))
    .env("PORT_PSO_CACHE", dir.join("pso"))
    .env("PORT_SHADER_MANIFEST", "off")
    .env("PORT_PSO_MANIFEST", "off")
    .env("PORT_SHADER_CACHE_FALLBACK", "0")
    .env("PORT_PSO_CACHE_FALLBACK", "0")
    .env_remove("PORT_SHADER_FINGERPRINT")
    .env_remove("AW2_SHADER_FINGERPRINT")
    .env_remove("PORT_SHADER_SELECTION");
    if policy == "native" {
        cmd.env("METAL_IRCONVERTER_DYLIB", &absent)
            .env("AW2_DXILCONV", &absent);
    }
    if instrumented {
        cmd.env("MTL_SHADER_VALIDATION", "1")
            .env("PORT_PSO_CACHE", "off");
    }
    assert!(cmd.status().unwrap().success());
    if policy == "native" && !instrumented {
        let ns = fs::read_to_string(dir.join("namespace")).unwrap();
        cmd.env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", ns)
            .env("PATH", &absent)
            .env("PORT_SHADERD", &absent);
        assert!(cmd.status().unwrap().success());
        if selection == Selection::Routed {
            routing::bundle::demand(&dir, &mut cmd);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires the original capture and a qualified two-channel ROV device"]
fn original_ordered_draw() {
    isolated("original_ordered_draw", "native", false, Selection::Fixed)
}

#[test]
#[ignore = "requires the capture and Metal Shader Validation on a qualified device"]
fn original_ordered_validation() {
    isolated(
        "original_ordered_validation",
        "native",
        true,
        Selection::Fixed,
    )
}

#[test]
#[ignore = "independent comparison requiring the original capture and Metal Shader Converter"]
fn original_ordered_reference() {
    isolated("original_ordered_reference", "msc", false, Selection::Fixed)
}
