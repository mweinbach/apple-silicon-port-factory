//! 2D and array lookups with independently controlled footprints, layers,
//! queried levels and volatile image and sampler descriptors.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::{CopyBox, TargetView},
        descriptor::{resource_heap as srv, sampler_heap as sam},
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
        resource::allocation_info,
        views::SamplerDesc,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::{HeapDesc, Rect},
};
use objc2_metal::MTLCullMode;

#[path = "view_lod/heap.rs"]
mod heap;
#[path = "view_lod/links.rs"]
mod links;

const VS: &[u8] = include_bytes!("../fixtures/single_slice.vs.dxil");
const PS: &[u8] = include_bytes!("../fixtures/view_lod.ps.dxil");
const GATHER: &[u8] = include_bytes!("../fixtures/view_lod.gather_too.dxil");

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

// Float red identifies the mip. On BC1 sRGB only mip four is red.
// Each compressed block chooses its first RGB565 endpoint.
fn image(q: &Queue, layers: u16, bc: bool) -> Box<Resource> {
    let side = if bc { 256u32 } else { 64 };
    let format = if bc { 72 } else { 2 };
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: side as u64,
        Height: side,
        DepthOrArraySize: layers,
        MipLevels: 7,
        SampleCount: 1,
        Format: format,
        Flags: if bc {
            0
        } else {
            resource_flags::ALLOW_RENDER_TARGET
        },
        ..Default::default()
    };
    let mut words = vec![];
    let mut copies = vec![];
    for layer in 0..u32::from(layers) {
        for mip in 0..7 {
            let n = side >> mip;
            let fp = PlacedFootprint {
                offset: words.len() as u64 * 4,
                format,
                row_pitch: (if bc { 2 * n } else { 16 * n }).max(256),
                ..footprint(n, n)
            };
            if bc {
                let endpoint = layer * 0x7e0 | if mip == 4 { 0xf800 } else { 0 };
                for _ in 0..(n / 4) * fp.row_pitch / 8 {
                    words.extend([endpoint, 0]);
                }
            } else {
                let value = [(mip as f32).to_bits(), (layer as f32).to_bits(), 0, 0];
                for _ in 0..n * fp.row_pitch / 16 {
                    words.extend(value);
                }
            }
            words.resize(words.len().next_multiple_of(128), 0);
            copies.push(fp);
        }
    }
    upload_image(q, desc, &words, copies)
}

fn upload_image(
    q: &Queue,
    desc: ResourceDesc,
    words: &[u32],
    copies: Vec<PlacedFootprint>,
) -> Box<Resource> {
    let h = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&desc).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed mip ramp",
        )
        .unwrap(),
    );
    let r = Box::new(Resource::new_placed_default(&h, 0, &desc, "mip ramp").unwrap());
    let upload = buffer(words);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for (i, fp) in copies.into_iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Subresource(&r, i as u32),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

fn pipeline(vs: &[u8], ps: &[u8]) -> Arc<GraphicsPipeline> {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 5, 0, 1, 5)]),
        ],
        vec![],
    );
    with_root(rs, vs, ps)
}

fn with_root(rs: Arc<RootSignature>, vs: &[u8], ps: &[u8]) -> Arc<GraphicsPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs,
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    Arc::new(GraphicsPipeline::new(rs, &desc, "array minimum").unwrap())
}

fn state() -> SamplerDesc {
    SamplerDesc {
        filter: 0x55,
        address: [3, 3, 1],
        mip_lod_bias: -0.5,
        max_anisotropy: 8,
        comparison: 1,
        min_lod: -f32::MAX,
        max_lod: f32::MAX,
        ..Default::default()
    }
}

fn array(floor: f32) -> [u32; 10] {
    [2, 5, 0x1688, 0, 0, 7, 0, 2, 0, floor.to_bits()]
}
fn single(floor: f32) -> [u32; 8] {
    [2, 4, 0x1688, 0, 0, 7, 0, floor.to_bits()]
}
const SMALL: f32 = 1. / 64.;
struct Draw {
    heap: DescriptorHeap,
    cpu: DescriptorHeap,
    samplers: DescriptorHeap,
    staged: DescriptorHeap,
    alloc: CommandAllocator,
    target: Box<Resource>,
    out: Box<Resource>,
}
impl Draw {
    fn new() -> Self {
        Self {
            heap: srv::new(3, true, "array").unwrap(),
            cpu: srv::new(1, false, "staging").unwrap(),
            samplers: sam::new(6, true, "sampler with holes").unwrap(),
            staged: sam::new(1, false, "staged sampler").unwrap(),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
            target: Box::new(texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET)),
            out: Box::new(buffer(&[GUARD; 128])),
        }
    }
    fn set(&self, index: usize, r: &Resource, words: &[u32]) {
        unsafe {
            srv::write_srv(self.cpu.cpu_base, Some(r), Some(&desc(words))).unwrap();
            srv::copy(self.heap.cpu_base + 24 * index, self.cpu.cpu_base, 1);
        }
    }
    fn sampler(&self, d: SamplerDesc) {
        self.sampler_at(5, d);
    }
    fn sampler_at(&self, index: usize, d: SamplerDesc) {
        assert!(index < self.samplers.count as usize);
        unsafe {
            sam::write(self.staged.cpu_base, &d).unwrap();
            sam::copy(self.samplers.cpu_base + index * 24, self.staged.cpu_base, 1);
        }
    }
    fn slots(&self) -> [Vec<Entry>; 2] {
        [&self.heap, &self.samplers].map(|h| {
            (0..h.count as usize)
                .map(|i| unsafe { (h.cpu_base as *const Entry).add(i).read_unaligned() })
                .collect()
        })
    }
    fn record(&self, p: &Arc<GraphicsPipeline>, scale: f32, query: u32) -> CommandList {
        self.render(p, scale, query, &self.target, false)
    }
    fn begin(&self, p: &Arc<GraphicsPipeline>, target: &Resource) -> CommandList {
        write(&self.out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![TargetView::rtv(target, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_descriptor_heaps(self.heap.gpu_base, self.samplers.gpu_base);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l
    }
    fn render(
        &self,
        p: &Arc<GraphicsPipeline>,
        scale: f32,
        query: u32,
        target: &Resource,
        split: bool,
    ) -> CommandList {
        let mut l = self.begin(p, target);
        l.gfx_root
            .set_constants(
                0,
                0,
                &[scale.to_bits(), scale.to_bits(), 1f32.to_bits(), query],
            )
            .unwrap();
        l.gfx_root.set_table(2, self.samplers.gpu_base).unwrap();
        let draws = if split { 2 } else { 1 };
        for i in 0..draws {
            l.set_scissors(vec![Rect {
                left: 4 * i / draws,
                top: 0,
                right: 4 * (i + 1) / draws,
                bottom: 2,
            }]);
            l.gfx_root
                .set_table(1, self.heap.gpu_base + i as u64 * 24)
                .unwrap();
            l.draw(3, 1, 0, 0).unwrap();
        }
        self.finish(l, target)
    }
    fn finish(&self, mut l: CommandList, target: &Resource) -> CommandList {
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(&self.out, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(target, 0),
            Some(CopyBox {
                right: 4,
                bottom: 2,
                back: 1,
                ..Default::default()
            }),
        )
        .unwrap();
        l.close().unwrap();
        l
    }
    fn check(&self, q: &Queue, l: &CommandList, expected: [f32; 4]) {
        self.check_pixels(q, l, [expected; 4]);
    }
    fn check_pixels(&self, q: &Queue, l: &CommandList, expected: [[f32; 4]; 4]) {
        let before = self.slots();
        submit(q, l);
        assert_eq!(self.slots(), before);
        verify(&self.out, expected);
    }
    fn refuse(&self, q: &Queue, l: &CommandList, reason: &str) {
        let before = self.slots();
        rejected(q, l, reason);
        assert_eq!(self.slots(), before);
        assert_eq!(read::<128>(&self.out), [GUARD; 128]);
    }
}

fn verify(out: &Resource, expected: [[f32; 4]; 4]) {
    for row in read::<128>(out).chunks_exact(64) {
        for (x, pixel) in row[..16].chunks_exact(4).enumerate() {
            assert_eq!(
                pixel,
                expected[x].map(f32::to_bits),
                "expected {expected:?}"
            );
        }
        assert_eq!(row[16..], [GUARD; 48]);
    }
}

pub(super) fn half_floor(q: &Queue) {
    // The array view starts at mip one. Its absolute floor wins over
    // MaxLOD before min/mag selection. The shader still sees the original
    // dimensions. Poison the other layer and the last level.
    let image = super::packed_filter::upload_bytes(
        q,
        dim::TEXTURE2D,
        [8, 8, 2],
        4,
        0,
        34,
        |layer, mip, _, _, _| {
            match (layer, mip) {
                (1, 0) => 0x3800_3c00,
                (1, 1) => 0x3a00_b800u32,
                (1, 2) => 0x3400_b801,
                _ => 0x7e00_7e00,
            }
            .to_le_bytes()
        },
    );
    let d = Draw::new();
    let p = pipeline(VS, PS);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let view = |floor: f32| [34, 5, 0x1681, 0, 1, 3, 0, 2, 0, floor.to_bits()];
    d.sampler(SamplerDesc {
        filter: 0x10,
        address: [4; 3],
        max_lod: 0.,
        ..state()
    });
    // At the corner even the smallest normal minimum selects linear
    // minification and a quarter of the texel. Zero selects point
    // magnification. Both read mip zero and produce normal outputs.
    let full = |f: f32| [34, 5, 0x1681, 0, 0, 4, 0, 2, 0, f.to_bits()];
    d.set(0, &image, &full(0.));
    d.check(q, &d.record(&p, 0., 1), [0.5, 1., 4., 4.]);
    let retry = d.record(&p, 0., 1);
    d.set(0, &image, &full(f32::MIN_POSITIVE.next_down()));
    d.refuse(q, &retry, "sampled subnormal");
    d.set(0, &image, &full(f32::MIN_POSITIVE));
    d.check(q, &retry, [0.125, 0.25, 4., 4.]);
    d.set(0, &image, &view(0.));
    d.check(q, &d.record(&p, 0., 1), [0.75, -0.5, 2., 3.]);
    let late = d.record(&p, 0., 1);
    d.set(0, &image, &view(2.));
    d.check(q, &late, [0.0625, -0.50048828125 * 0.25, 2., 3.]);
    let late = d.record(&p, 0., 1);
    d.set(0, &image, &view(3.01));
    d.refuse(q, &late, "ResourceMinLODClamp");
    // Point mip selection after the fractional resource limit. Level
    // two still wins over sampler MaxLOD zero. Level three is poison.
    d.set(0, &image, &view(1.5));
    d.check(q, &late, [0.0625, -0.50048828125 * 0.25, 2., 3.]);

    let biased = pipeline(VS, include_bytes!("../fixtures/packed_filter.bias.dxil"));
    assert_eq!(
        biased.ps.as_ref().unwrap().producer,
        ShaderProducer::NativeDxil
    );
    d.sampler(SamplerDesc {
        filter: 0x15,
        mip_lod_bias: -0.25,
        ..state()
    });
    d.set(0, &image, &view(0.));
    d.check(
        q,
        &d.record(&biased, 0.25, 0),
        [0.5, -0.500244140625, 0., 1.],
    );
    let late = d.record(&biased, 0.25, 0);
    d.set(0, &image, &view(2.));
    d.check(q, &late, [0.25, -0.50048828125, 0., 1.]);
}

// Pixel centers repeat at the middle of the view under wrap addressing.
// MaxLOD pins the spatial result until a late absolute resource minimum
// selects the next mip. Retain the original array, mapping and heap bytes.
pub(super) fn decoded_floor(q: &Queue, image: &Resource, fmt: u32, mid: [f32; 4], next: [f32; 4]) {
    let d = Draw::new();
    let p = pipeline(VS, include_bytes!("../fixtures/packed_filter.bias.dxil"));
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let view = |floor: f32| [fmt, 5, 0x1681, 0, 1, 2, 0, 2, 0, floor.to_bits()];
    d.sampler(SamplerDesc {
        filter: 0x15,
        address: [1; 3],
        max_lod: 0.,
        ..state()
    });
    d.set(0, image, &view(0.));
    d.check(q, &d.record(&p, 1., 0), mid);
    let late = d.record(&p, 1., 0);
    d.set(0, image, &view(2.));
    d.check(q, &late, next);
    let late = d.record(&p, 1., 0);
    d.set(0, image, &view(2f32.next_up()));
    d.refuse(q, &late, "ResourceMinLODClamp");
}

pub(super) fn packed_floor(q: &Queue) {
    let image = super::packed_filter::image(
        q,
        dim::TEXTURE2D,
        [8, 8, 2],
        4,
        |layer, mip, _, _, _| match (layer, mip) {
            (1, 1) => 0x4fde_023f,
            (1, 2) => 0x7fc0_03ff,
            _ => u32::MAX,
        },
    );
    let d = Draw::new();
    let p = pipeline(VS, PS);
    // MostDetailedMip is one. The absolute minimum of two must win
    // over MaxLOD, select minification, and preserve the G/R mapping.
    // At (0, 0) only a quarter of the bilinear footprint is in bounds.
    let view = |floor: f32| [26, 5, 0x1681, 0, 1, 3, 0, 2, 0, floor.to_bits()];
    d.sampler(SamplerDesc {
        filter: 0x10,
        address: [4; 3],
        max_lod: 0.,
        ..state()
    });
    d.set(0, &image, &view(0.));
    d.check(q, &d.record(&p, 0., 1), [1., 0.01550293, 2., 3.]);
    let late = d.record(&p, 0., 1);
    d.set(0, &image, &view(2.));
    d.check(q, &late, [0., 1.984375 * 0.25, 2., 3.]);
    let late = d.record(&p, 0., 1);
    d.set(0, &image, &view(3f32.next_up()));
    d.refuse(q, &late, "ResourceMinLODClamp");
    d.set(0, &image, &view(1.5));
    d.check(q, &late, [0., 1.984375 * 0.25, 2., 3.]);

    // One texel per pixel in the shifted view gives LOD zero. The
    // instruction adds 0.75 and the sampler subtracts 0.25. Halfway
    // across the two mapped levels, red and blue retain their low bits.
    let biased = pipeline(VS, include_bytes!("../fixtures/packed_filter.bias.dxil"));
    d.sampler(SamplerDesc {
        filter: 0x15,
        mip_lod_bias: -0.25,
        ..state()
    });
    d.set(0, &image, &view(0.));
    let late = d.record(&biased, 0.25, 0);
    d.check(
        q,
        &late,
        [0.5, 1. - 2f32.powi(-14), 1. - 2f32.powi(-12), 1.],
    );
    let late = d.record(&biased, 0.25, 0);
    d.set(0, &image, &view(2.));
    d.check(q, &late, [0., 1.984375, 1.96875, 1.]);
    heap::packed_floor(q);
}

fn levels(q: &Queue, d: &Draw, p: &Arc<GraphicsPipeline>, two: &Resource, one: &Resource) {
    d.sampler(state());
    d.set(0, two, &array(0.));
    d.check(q, &d.record(p, SMALL, 4), [0., 1., 4., 7.]);
    let late = d.record(p, SMALL, 4);
    d.set(0, two, &array(4.));
    d.check(q, &late, [4., 1., 4., 7.]);
    // LOD 5 plus the sampler bias, above the floor. Both mips contribute.
    d.check(q, &d.record(p, 0.5, 4), [4.5, 1., 4., 7.]);
    // The implementation returns ordinary dimensions below the minimum.
    // D3D also permits an out-of-range size there. The count stays defined.
    d.check(q, &d.record(p, SMALL, 0), [4., 1., 64., 7.]);
    d.check(q, &d.record(p, SMALL, 7), [4., 1., 0., 7.]);
    let retry = d.record(p, SMALL, 2);
    for floor in [-1., 6f32.next_up(), 7., f32::NAN, f32::INFINITY] {
        d.set(0, two, &array(floor));
        d.refuse(q, &retry, "ResourceMinLODClamp");
    }
    // The original first mip and slice remain the base. Test a floor within
    // the view, then one above its most detailed level in resource space.
    let off_grid = 4.037_125f32;
    d.set(
        0,
        two,
        &[2, 5, 0x1688, 0, 2, 4, 1, 1, 0, off_grid.to_bits()],
    );
    d.check(q, &retry, [off_grid, 1., 4., 4.]);
    d.set(0, two, &[2, 5, 0x1688, 0, 2, 4, 1, 1, 0, 1f32.to_bits()]);
    d.check(q, &d.record(p, SMALL, 0), [2., 1., 16., 4.]);
    d.set(0, one, &single(4.));
    d.check(q, &d.record(p, SMALL, 4), [4., 0., 4., 7.]);
    // Swap red and green, preserve the swizzle on the one-layer sibling.
    d.set(0, one, &[2, 4, 0x1681, 0, 0, u32::MAX, 0, 4f32.to_bits()]);
    d.check(q, &d.record(p, SMALL, 4), [0., 4., 4., 7.]);
    let compressed = image(q, 2, true);
    let mut raw = array(0.);
    raw[0] = 72;
    d.set(0, &compressed, &raw);
    d.check(q, &d.record(p, SMALL / 4., 4), [0., 1., 16., 7.]);
    raw[9] = 4f32.to_bits();
    d.set(0, &compressed, &raw);
    d.check(q, &d.record(p, SMALL / 4., 4), [1., 1., 16., 7.]);
    d.check(q, &d.record(p, 0.125, 4), [0.5, 1., 16., 7.]);
}

// Without the operation links the plans are indistinguishable. The gather
// cannot inherit the ordinary sample permission, including on cache replay.
fn check_gather(ordinary: &GraphicsPipeline, gather: &GraphicsPipeline) {
    let bindings = |p: &GraphicsPipeline| {
        let ps = p.ps.as_ref().unwrap();
        assert_eq!(ps.producer, ShaderProducer::NativeDxil);
        let Some(dxil_metal::native::NativeBindings::Dxil(rows)) = &ps.native_bindings else {
            panic!()
        };
        rows.clone()
    };
    let mut rows = bindings(ordinary);
    let sampler = rows.iter().position(|a| a.class == Class::Sampler).unwrap() as u32;
    let image = rows.iter_mut().find(|a| a.sampled).unwrap();
    assert_eq!(image.heap_lod_samplers.as_ref(), &[sampler]);
    image.heap_lod_samplers = Box::default();
    image.fractional_lod = false;
    assert_eq!(rows, bindings(gather));
}

fn image_levels(q: &Queue, d: &Draw, two: &Resource, one: &Resource) {
    let p = pipeline(VS, include_bytes!("../fixtures/view_lod.sample_2d.dxil"));
    let gather = pipeline(VS, include_bytes!("../fixtures/view_lod.gather_2d.dxil"));
    check_gather(&p, &gather);
    d.sampler(SamplerDesc {
        filter: 0x15,
        max_anisotropy: 1,
        ..state()
    });
    d.set(0, one, &single(0.));
    d.check(q, &d.record(&p, SMALL, 0), [0.; 4]);
    d.check(q, &d.record(&gather, SMALL, 0), [0.; 4]);
    let late = d.record(&p, SMALL, 0);
    let mixed = d.record(&gather, SMALL, 0);
    d.set(0, one, &single(3.));
    d.refuse(q, &mixed, "ResourceMinLODClamp");
    d.check(q, &late, [3., 0., 0., 0.]);
    // A 16-texel footprint and bias -0.5 blend mips 3 and 4.
    d.check(q, &d.record(&p, 0.25, 0), [3.5, 0., 0., 0.]);

    // The explicit Texture2D descriptor always selects layer zero. Its
    // parent can be an array, but the published view and shader must
    // agree. Stage through a CPU heap and rebind after recording.
    let bc = image(q, 2, true);
    let layer = d.record(&p, 1. / 256., 0);
    let mut first = single(4.);
    first[0] = 72;
    d.set(0, &bc, &first);
    // In BC1 mip four is red, layer one is green and alpha is opaque.
    d.check(q, &layer, [1., 0., 0., 1.]);
    let layer = d.record(&p, 1. / 256., 0);
    d.set(0, &bc, &[72, 5, 0x1688, 0, 0, 7, 1, 1, 0, 4f32.to_bits()]);
    d.check(q, &layer, [1., 1., 0., 1.]);
    let layer = d.record(&p, 1. / 256., 0);
    let mixed = d.record(&gather, 1. / 256., 0);
    d.set(0, &bc, &first);
    d.refuse(q, &mixed, "ResourceMinLODClamp");
    d.check(q, &layer, [1., 0., 0., 1.]);
    let layer = d.record(&p, SMALL, 0);
    d.set(0, two, &single(4.));
    d.check(q, &layer, [4., 0., 0., 0.]);
    let layer = d.record(&p, SMALL, 0);
    d.set(0, two, &[2, 4, 0x1681, 0, 2, 4, 0, 4.125f32.to_bits()]);
    d.check(q, &layer, [0., 4.125, 0., 0.]);

    // A dimension mismatch has no portable D3D result. Accept only the
    // selected single slice, preserving its mip origin and channel map.
    let retry = d.record(&p, SMALL, 0);
    d.set(0, two, &array(3.));
    d.refuse(q, &retry, "invalid clamped texture source");
    d.set(
        0,
        two,
        &[2, 5, 0x1681, 0, 2, 4, 1, 1, 0, 4.125f32.to_bits()],
    );
    d.check(q, &retry, [1., 4.125, 0., 0.]);
}

fn other_users(q: &Queue, d: &Draw, two: &Resource, ordinary: &GraphicsPipeline) {
    let plain = SamplerDesc {
        filter: 0x15,
        max_anisotropy: 1,
        mip_lod_bias: 0.,
        ..state()
    };
    d.sampler(plain);
    d.set(1, two, &array(0.));
    // Each control runs with the unclamped array. A sample and gather can
    // have the same binding summary as the ordinary sample in the PSO.
    for (vs, ps, expected) in [
        (
            VS,
            include_bytes!("../fixtures/view_lod.load_too.dxil").as_slice(),
            [0., 1., 4., 7.],
        ),
        (VS, GATHER, [0., 1., 4., 7.]),
        (
            VS,
            include_bytes!("../fixtures/view_lod.instruction_min.dxil").as_slice(),
            [1., 1., 0., 0.],
        ),
    ] {
        let p = pipeline(vs, ps);
        if ps == GATHER {
            check_gather(ordinary, &p);
        }
        d.set(0, two, &array(0.));
        d.check(q, &d.record(&p, SMALL, 4), expected);
        let l = d.record(&p, SMALL, 4);
        for minimum in [4., 0.25] {
            d.set(0, two, &array(minimum));
            d.refuse(q, &l, "ResourceMinLODClamp");
        }
    }

    // Two independent minima on the same sampler. Raising that sampler
    // globally would give 8 for red on the second draw.
    let p = pipeline(VS, include_bytes!("../fixtures/view_lod.share.dxil"));
    d.set(0, two, &array(0.));
    d.check(q, &d.record(&p, SMALL, 4), [0., 2., 4., 7.]);
    let l = d.record(&p, SMALL, 4);
    d.set(0, two, &array(4.));
    d.check(q, &l, [4., 2., 4., 7.]);
    d.set(1, two, &array(2.));
    d.check(q, &d.record(&p, SMALL, 4), [6., 2., 4., 7.]);

    // Both stages can share s5, but an older vertex plan without its
    // own positive link cannot inherit the fragment's permission.
    let vs = include_bytes!("../fixtures/view_lod.share_vs.dxil");
    let p = pipeline(vs, PS);
    d.check(q, &d.record(&p, SMALL, 4), [4., 1., 4., 7.]);
    let mut old = pipeline(vs, PS);
    let vertex = Arc::make_mut(&mut Arc::get_mut(&mut old).unwrap().vs);
    let Some(dxil_metal::native::NativeBindings::Dxil(rows)) = &mut vertex.native_bindings else {
        panic!()
    };
    let image = rows.iter_mut().find(|a| a.sampled).unwrap();
    assert_eq!(image.heap_lod_samplers.len(), 1);
    image.heap_lod_samplers = Box::default();
    image.fractional_lod = false;
    let retry = d.record(&old, SMALL, 4);
    d.refuse(q, &retry, "ResourceMinLODClamp");
    d.set(1, two, &array(0.));
    d.check(q, &retry, [4., 1., 4., 7.]);
    d.set(0, two, &array(0.));
    d.check(q, &d.record(&p, SMALL, 4), [0., 1., 4., 7.]);
}

fn sampler_changes(q: &Queue, d: &Draw, p: &Arc<GraphicsPipeline>, two: &Resource) {
    d.set(0, two, &array(4.));
    let high = SamplerDesc {
        min_lod: 5.,
        ..state()
    };
    d.sampler(high); // Publish the ID before the draw.
    d.sampler(state());
    let late = d.record(p, SMALL, 4);
    d.sampler(high);
    d.check(q, &late, [5., 1., 4., 7.]);
    d.sampler(state());
    let late_bias = d.record(p, 0.5, 4);
    d.sampler(SamplerDesc {
        mip_lod_bias: -1.,
        ..state()
    });
    d.check(q, &late_bias, [4., 1., 4., 7.]);
    let retry = d.record(p, SMALL, 4);
    d.sampler(SamplerDesc {
        address: [2, 1, 3],
        min_lod: 4.25,
        max_lod: 5.75,
        ..state()
    });
    d.refuse(q, &retry, "first published after recording");
    d.check(q, &d.record(p, SMALL, 4), [4.25, 1., 4., 7.]);
    for (s, reason) in [
        (
            SamplerDesc {
                max_lod: 3.,
                ..state()
            },
            "exceeds physical sampler MaxLOD",
        ),
        (
            SamplerDesc {
                address: [4, 3, 1],
                ..state()
            },
            "without border addressing",
        ),
        (
            SamplerDesc {
                filter: 0xd5,
                ..state()
            },
            "comparison mode",
        ),
    ] {
        d.sampler(s);
        d.refuse(q, &d.record(p, SMALL, 4), reason);
    }
    d.sampler(SamplerDesc {
        filter: 0,
        max_anisotropy: 1,
        ..state()
    });
    d.check(q, &d.record(p, 0.5, 4), [5., 1., 4., 7.]);
    d.sampler(state());
    // The same s5 slot serves two differing late SRVs in one list.
    d.set(1, two, &array(0.));
    let pair = d.render(p, SMALL, 4, &d.target, true);
    d.set(1, two, &array(5.));
    let before = d.slots();
    submit(q, &pair);
    assert_eq!(d.slots(), before);
    verify(&d.out, [4., 4., 5., 5.].map(|m| [m, 1., 4., 7.]));
}

fn ownership(
    q: &Queue,
    d: Draw,
    p: &Arc<GraphicsPipeline>,
    two: Box<Resource>,
    one: Box<Resource>,
) {
    d.sampler(state());
    d.set(0, &two, &array(4.25));
    let retry = d.record(p, SMALL, 4);
    descriptor::bump_desc_heap_range(d.heap.cpu_base, 24);
    d.refuse(q, &retry, "exact managed texture");
    // Same physical view after the bridge clamps an excessive mip count.
    let mut bad = array(4.);
    bad[5] = 8;
    d.set(0, &two, &bad);
    d.refuse(q, &retry, "mip range was clamped");
    // A 2D view on a larger array cannot request the single-image rule.
    d.set(0, &two, &single(4.));
    d.refuse(q, &retry, "exact readable color view (minimum=4.0, id=");
    d.set(0, &one, &single(4.));
    d.refuse(q, &d.render(p, SMALL, 4, &one, false), "overlap");
    let alias =
        Resource::new_placed_default(one.placed_in.as_ref().unwrap(), 0, &one.desc, "overlap")
            .unwrap();
    d.set(0, &alias, &single(4.));
    d.refuse(
        q,
        &d.render(p, SMALL, 4, &one, false),
        "overlapping placed allocations",
    );
    drop(alias);
    // Publish a private table with both a sibling ID and a relative floor.
    // A later failure must let a retry restore the original root pointer.
    d.set(0, &one, &[2, 4, 0x1688, 0, 2, 4, 0, 4.25f32.to_bits()]);
    assert!(q
        .try_submit(&[&retry.cb, &retry.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<128>(&d.out), [GUARD; 128]);
    d.set(0, &two, &array(0.));
    d.check(q, &retry, [0., 1., 4., 7.]);

    d.set(0, &one, &single(4.25));
    let stale = d.record(p, SMALL, 4);
    let last = d.record(p, SMALL, 4);
    retirement(q, d, [one, two], [stale, last], [4.25, 0., 4., 7.]);
}

// Both paths must keep a submitted allocation alive while rejecting a
// later use of its retired generation. Drop the guest owners before release.
fn retirement(
    q: &Queue,
    d: Draw,
    [one, two]: [Box<Resource>; 2],
    [stale, last]: [CommandList; 2],
    expected: [f32; 4],
) {
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    one.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    let Draw {
        out,
        heap,
        cpu,
        samplers,
        staged,
        alloc,
        target,
    } = d;
    drop((
        last, stale, one, two, heap, cpu, samplers, staged, alloc, target,
    ));
    gate.signal_cpu(1);
    accepted.unwrap();
    let error = retired.unwrap_err();
    assert!(
        error.contains("no matching live view")
            || error.contains("no longer live")
            || error.contains("released"),
        "{error}"
    );
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    verify(&out, [expected; 4]);
}

pub(super) fn run(q: &Queue) {
    let d = Draw::new();
    let p = pipeline(VS, PS);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let two = image(q, 2, false);
    let one = image(q, 1, false);
    levels(q, &d, &p, &two, &one);
    image_levels(q, &d, &two, &one);
    other_users(q, &d, &two, &p);
    sampler_changes(q, &d, &p, &two);
    links::run(q, &d, &one);
    ownership(q, d, &p, two, one);
    heap::run(q);
}

#[test]
#[ignore = "requires Metal 4, the reference converter and PORT_SHADER_COMPILER=prefer-native"]
fn shared_layout() {
    assert_eq!(env::var("PORT_SHADER_COMPILER").unwrap(), "prefer-native");
    let q = Queue::new(ListType::Direct, "shared sampler layout").unwrap();
    let d = Draw::new();
    let p = pipeline(VS, PS);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let two = image(&q, 2, false);
    d.sampler(SamplerDesc {
        filter: 0x15,
        max_anisotropy: 1,
        mip_lod_bias: 0.,
        ..state()
    });
    d.set(0, &two, &array(0.));
    d.check(&q, &d.record(&p, SMALL, 4), [0., 1., 4., 7.]);
    for minimum in [4., 4.25] {
        d.set(0, &two, &array(minimum));
        let before = d.slots();
        assert_eq!(before[1][5][20..24], [0; 4]);
        d.refuse(&q, &d.record(&p, SMALL, 4), "packed sampler limits");
        assert_eq!(d.slots(), before);
    }
    let packed = super::packed_filter::image(&q, dim::TEXTURE2D, [2, 2, 2], 1, |_, _, _, y, _| {
        [0x7fc0_03ff, 0x4fde_023f][y as usize]
    });
    d.set(0, &packed, &[26, 5, 0x1688, 0, 0, 1, 0, 2]);
    assert_eq!(d.slots()[0][0][20..24], [0; 4]);
    d.refuse(
        &q,
        &d.record(&p, SMALL, 0),
        "checked native image and sampler metadata",
    );
    heap::shared_layout(&q);
}

#[test]
#[ignore = "focused cold, loose and sealed resource minimum readbacks on Metal 4"]
fn cache_replay() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        d3d12_metal::metal::device().expect("Metal 4 device");
        return cache_children("view_lod::cache_replay");
    };
    portable::activate();
    let q = Queue::new(ListType::Direct, "resource minimum replay").unwrap();
    run(&q);
    packed_floor(&q);
    half_floor(&q);
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "{:?} conversions {} disk hits {}",
        p.backend(),
        stats.compiles,
        stats.disk_hits
    );
    if p.backend() == dxil_metal::BackendKind::CacheOnly {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
        if let Some(bundle) = dxil_metal::precompiled::active() {
            assert_eq!(p.converter_fingerprint(), bundle.namespace);
        } else {
            heap::cache_miss(p);
        }
    } else {
        assert!(stats.compiles > 0);
        assert_eq!(stats.disk_hits, 0);
        let file = std::path::PathBuf::from(file);
        portable::utility(file.parent().unwrap());
        fs::write(file, p.converter_fingerprint()).unwrap();
    }
    converters::assert_no_converters();
}

#[test]
#[ignore = "focused native draws on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "resource minimum").unwrap();
    run(&q);
    converters::assert_no_converters();
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "namespace {} conversions {} disk hits {}",
        p.converter_fingerprint(),
        stats.compiles,
        stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    }
}
