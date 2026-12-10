//! Real DXIL, descriptor heaps and float readbacks. These two legal packed
//! texels distinguish full float interpolation from an intermediate half.
use super::*;
use descriptor::{resource_heap as srv, sampler_heap as sam};
use dxil_metal::{native::NativeBindings, root_signature::flags};
use views::SamplerDesc;

#[path = "packed_filter/color_order.rs"]
mod color_order;
#[path = "packed_filter/decoded.rs"]
mod decoded;
#[path = "packed_filter/edges.rs"]
mod edges;
#[path = "packed_filter/finite.rs"]
mod finite;
#[path = "packed_filter/guards.rs"]
mod guards;
#[path = "packed_filter/half.rs"]
mod half;
#[path = "packed_filter/precision.rs"]
mod precision;

pub(super) use half::routes::plane as half_plane;

const LOW: u32 = 0x7fc0_03ff;
const HIGH: u32 = 0x4fde_023f;
const NAN: u32 = u32::MAX;
const ID: u32 = 0x1688;

fn state() -> SamplerDesc {
    SamplerDesc {
        filter: 0x15,
        address: [3; 3],
        max_anisotropy: 1,
        max_lod: f32::MAX,
        min_lod: -f32::MAX,
        ..Default::default()
    }
}

// Decode from the unsigned E5M6/E5M5 definitions, independently of the
// renderer and its Metal view. The oracle only consumes finite values.
fn color(word: u32) -> [f64; 4] {
    fn channel(v: u32, bits: u32) -> f64 {
        let m = 1 << bits;
        let e = v >> bits;
        assert!(e < 31);
        let sig = (v % m) + if e == 0 { 0 } else { m };
        f64::from(sig) * 2f64.powi(e.max(1) as i32 - 15 - bits as i32)
    }
    [
        channel(word & 2047, 6),
        channel((word >> 11) & 2047, 6),
        channel(word >> 22, 5),
        1.,
    ]
}

fn blend(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    std::array::from_fn(|i| a[i] * (1. - t) + b[i] * t)
}

fn bits(v: [f64; 4]) -> [u32; 4] {
    v.map(|x| (x as f32).to_bits())
}

fn submit(q: &Queue, list: &CommandList) {
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

pub(super) fn image(
    q: &Queue,
    dimension: u32,
    extent: [u32; 3],
    levels: u32,
    value: impl Fn(u32, u32, u32, u32, u32) -> u32,
) -> Box<Resource> {
    upload(q, dimension, extent, levels, 0, value)
}

fn upload(
    q: &Queue,
    dimension: u32,
    extent: [u32; 3],
    levels: u32,
    flags: u32,
    value: impl Fn(u32, u32, u32, u32, u32) -> u32,
) -> Box<Resource> {
    upload_bytes(q, dimension, extent, levels, flags, 26, |l, m, x, y, z| {
        value(l, m, x, y, z).to_le_bytes()
    })
}

pub(super) fn upload_bytes<const N: usize>(
    q: &Queue,
    dimension: u32,
    [width, height, layers]: [u32; 3],
    levels: u32,
    flags: u32,
    format: u32,
    value: impl Fn(u32, u32, u32, u32, u32) -> [u8; N],
) -> Box<Resource> {
    let volume = dimension == dim::TEXTURE3D;
    let tex = Box::new(
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dimension,
                Width: width.into(),
                Height: height,
                DepthOrArraySize: layers as u16,
                MipLevels: levels as u16,
                SampleCount: 1,
                Format: format,
                Flags: flags,
                ..Default::default()
            },
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "packed sample source",
        )
        .unwrap(),
    );
    let mut data = Vec::new();
    let mut copies = Vec::new();
    // The callback supplies one storage block. Footprints still describe
    // texel dimensions, including the sub-block mips of compressed images.
    let info = d3d12_metal::format::info(format);
    assert_eq!(N, info.bytes as usize);
    for layer in 0..if volume { 1 } else { layers } {
        for mip in 0..levels {
            let (w, h) = ((width >> mip).max(1), (height >> mip).max(1));
            let depth = if volume { (layers >> mip).max(1) } else { 1 };
            let columns = w.div_ceil(info.block_w);
            let rows = h.div_ceil(info.block_h);
            let pitch = (columns as usize * N).next_multiple_of(256);
            data.resize(data.len().next_multiple_of(512), 0xef);
            copies.push(PlacedFootprint {
                offset: data.len() as u64,
                format,
                row_pitch: pitch as u32,
                depth,
                ..footprint(w, h)
            });
            for z in 0..depth {
                for y in 0..rows {
                    let end = data.len() + pitch;
                    data.extend((0..columns).flat_map(|x| value(layer, mip, x, y, z)));
                    data.resize(end, 0xef);
                }
            }
        }
    }
    let words = data
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect::<Vec<_>>();
    let src = buffer(&words);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for (i, fp) in copies.into_iter().enumerate() {
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, i as u32),
            [0; 3],
            CopyLoc::Footprint(&src, fp),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    submit(q, &list);
    tex
}

struct Probe {
    rs: Arc<RootSignature>,
    pso: Arc<ComputePipeline>,
    images: DescriptorHeap,
    samplers: DescriptorHeap,
    inputs: Box<Resource>,
    output: Box<Resource>,
    alloc: CommandAllocator,
    direct: bool,
}

impl Probe {
    fn new(code: &[u8], inputs: &[[f32; 4]], results: usize) -> Self {
        Self::with_producer(code, inputs, results, ShaderProducer::NativeDxil)
    }

    fn with_producer(
        code: &[u8],
        inputs: &[[f32; 4]],
        results: usize,
        producer: ShaderProducer,
    ) -> Self {
        let direct = code == include_bytes!("../fixtures/packed_filter.direct.dxil");
        let rs = if direct {
            let rs = signature(vec![root(RootDescriptorKind::Uav, 0)], vec![]);
            let mut d = rs.desc().clone();
            d.flags |=
                flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
            RootSignature::new_deferred(d)
        } else {
            Self::table_root()
        };
        let pso = Arc::new(ComputePipeline::new(rs.clone(), code, "packed samples").unwrap());
        assert_eq!(pso.shader.producer, producer);
        Self::with_pipeline(rs, pso, direct, inputs, results)
    }

    fn table_root() -> Arc<RootSignature> {
        signature(
            vec![
                root(RootDescriptorKind::Uav, 0),
                Param::DescriptorTable(vec![
                    range(Class::Srv, 0, 0, 5, 0),
                    range(Class::Uav, 1, 0, 1, 5),
                    range(Class::Srv, 6, 0, 1, 6),
                ]),
                Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 2, 0)]),
                root(RootDescriptorKind::Srv, 5),
            ],
            vec![],
        )
    }

    fn with_pipeline(
        rs: Arc<RootSignature>,
        pso: Arc<ComputePipeline>,
        direct: bool,
        inputs: &[[f32; 4]],
        results: usize,
    ) -> Self {
        let mut words: Vec<_> = inputs.iter().flatten().map(|x| x.to_bits()).collect();
        words.push(GUARD);
        Self {
            rs,
            pso,
            direct,
            images: srv::new(7, true, "packed views").unwrap(),
            samplers: sam::new(3, true, "packed sampler states").unwrap(),
            inputs: Box::new(buffer(&words)),
            output: Box::new(buffer(&vec![GUARD; results * 4 + 1])),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
        }
    }

    fn image(&self, i: usize, r: Option<&Resource>, words: &[u32]) {
        assert!(i < 7);
        unsafe { srv::write_srv(self.images.cpu_base + 24 * i, r, Some(&desc(words))).unwrap() }
    }

    fn sampler(&self, i: usize, d: SamplerDesc) {
        assert!(i < 2);
        unsafe { sam::write(self.samplers.cpu_base + 24 * i, &d).unwrap() }
    }

    fn record(&self, n: u32) -> CommandList {
        self.dispatch(n, None)
    }

    fn dispatch(&self, n: u32, indirect: Option<&Resource>) -> CommandList {
        self.dispatch_at(n, indirect, 0)
    }

    fn dispatch_at(&self, n: u32, indirect: Option<&Resource>, sampler: u64) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.set_compute_pipeline(self.pso.clone());
        l.set_descriptor_heaps(self.images.gpu_base, self.samplers.gpu_base);
        l.compute_root.set_root_signature(self.rs.clone()).unwrap();
        l.compute_root
            .set_descriptor(0, self.output.gpu_va)
            .unwrap();
        if !self.direct {
            l.compute_root.set_table(1, self.images.gpu_base).unwrap();
            l.compute_root
                .set_table(2, self.samplers.gpu_base + 24 * sampler)
                .unwrap();
            l.compute_root
                .set_descriptor(3, self.inputs.gpu_va)
                .unwrap();
        }
        if let Some(args) = indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(n, 1, 1).unwrap();
        }
        l.close().unwrap();
        l
    }

    fn read(&self, q: &Queue, list: &CommandList) -> Vec<[u32; 4]> {
        let words = self.output.desc.Width as usize / 4;
        write(&self.output, &vec![GUARD; words]);
        submit(q, list);
        let ptr = self.output.cpu_ptr().unwrap().cast::<u32>();
        unsafe {
            assert_eq!(ptr.add(words - 1).read_unaligned(), GUARD);
            (0..words / 4)
                .map(|i| ptr.add(4 * i).cast::<[u32; 4]>().read_unaligned())
                .collect()
        }
    }

    fn reject(&self, q: &Queue, list: &CommandList, reason: &str) {
        write(&self.output, &[GUARD; 4]);
        rejected(q, list, reason);
        assert_eq!(read::<4>(&self.output), [GUARD; 4]);
    }
}

fn sweep(q: &Queue) {
    let a = image(q, dim::TEXTURE1D, [2, 1, 1], 2, |_, m, x, _, _| {
        if m + x == 0 {
            LOW
        } else {
            HIGH
        }
    });
    let b = image(q, dim::TEXTURE1D, [2, 1, 4], 1, |l, _, x, _, _| match l {
        1 => [LOW, HIGH][x as usize],
        3 => HIGH,
        _ => NAN,
    });
    let c = image(q, dim::TEXTURE2D, [2, 2, 1], 2, |_, m, x, y, _| {
        match (m, x + y) {
            (0, 0) => LOW,
            (0, 1) => HIGH,
            _ => NAN,
        }
    });
    let d = image(q, dim::TEXTURE2D, [2, 2, 4], 1, |l, _, _, y, _| {
        if l == 3 {
            [LOW, HIGH][y as usize]
        } else {
            NAN
        }
    });
    let e = image(q, dim::TEXTURE3D, [2, 2, 2], 1, |_, _, x, y, z| {
        if x + y == 0 {
            [LOW, HIGH][z as usize]
        } else {
            NAN
        }
    });
    let p = Probe::new(
        include_bytes!("../fixtures/packed_filter.sweep.dxil"),
        &[],
        257 * 8,
    );
    p.image(0, Some(&a), &[26, 2, ID, 0, 0, 2]);
    p.image(1, Some(&b), &[26, 3, ID, 0, 0, 1, 1, 3]);
    p.image(2, Some(&c), &[26, 4, ID, 0, 0, 2]);
    p.image(3, Some(&d), &[26, 5, ID, 0, 0, 1, 1, 3]);
    p.image(4, Some(&e), &[26, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    let values = p.read(q, &p.record(257));
    assert_eq!(
        values[128 * 8],
        [1. - 2f32.powi(-14), 0.5, 1. - 2f32.powi(-12), 1.].map(f32::to_bits)
    );
    for (i, row) in values.chunks_exact(8).enumerate() {
        let expected = bits(blend(color(LOW), color(HIGH), i as f64 / 256.));
        assert_eq!(row[..7], [expected; 7], "weight {i}/256");
        assert_eq!(row[7], bits(color(HIGH)));
    }
}

fn gradient(q: &Queue) {
    // Four taps across the base level. Three see LOW, the last HIGH.
    // An explicit level has no footprint and sees LOW at the center.
    let source = image(q, dim::TEXTURE2D, [4, 4, 1], 3, |_, m, x, _, _| match m {
        0 if x < 3 => LOW,
        0 | 1 => HIGH,
        _ => NAN,
    });
    let hi = 0.9f32;
    let data = [0., 0.5, hi, hi.next_up(), 4.].map(|minimum| [0.5, 0.5, minimum, 0.]);
    let p = Probe::new(
        include_bytes!("../fixtures/packed_filter.gradient.dxil"),
        &data,
        2 * data.len(),
    );
    p.image(2, Some(&source), &[26, 4, ID, 0, 0, 3]);
    p.sampler(
        0,
        SamplerDesc {
            filter: 0x55,
            max_anisotropy: 4,
            mip_lod_bias: 0.25,
            max_lod: hi,
            ..state()
        },
    );
    let values = p.read(q, &p.record(data.len() as u32));
    let line = blend(color(LOW), color(HIGH), 0.25);
    for (v, pair) in data.iter().zip(values.chunks_exact(2)) {
        let expected = if v[2] > hi {
            [0., 0., 0., 1.]
        } else {
            blend(line, color(HIGH), f64::from(v[2].max(0.25)))
        };
        for (got, expected) in pair[0].into_iter().zip(bits(expected)) {
            assert!(
                got.abs_diff(expected) <= 2,
                "{v:?}, got {got:#x}, expected {expected:#x}"
            );
        }
        assert_eq!(pair[1], bits(line));
    }
}

fn corrupt(p: &Probe, q: &Queue, l: &CommandList, h: &DescriptorHeap, i: usize, byte: usize) {
    let slot = unsafe { (h.cpu_base as *const Entry).add(i).read_unaligned() };
    let mut bad = slot;
    bad[byte] ^= 1;
    put(h, i, bad);
    p.reject(
        q,
        l,
        &format!("slot {i}: live descriptor bytes disagree with the recorded write"),
    );
    put(h, i, slot);
}

fn reject_reduction(p: &Probe, q: &Queue, l: &CommandList, failed_write: &str) {
    for filter in [0x115, 0x195] {
        let desc = SamplerDesc { filter, ..state() };
        let write = unsafe { sam::write(p.samplers.cpu_base, &desc) };
        if d3d12_metal::metal::device().unwrap().apple10 {
            write.unwrap();
            p.reject(q, l, "unsupported sampler filter");
        } else {
            assert!(write.unwrap_err().contains("reduction requires Apple10"));
            let slot = unsafe { (p.samplers.cpu_base as *const Entry).read_unaligned() };
            assert_eq!(slot, [0; 24]);
            p.reject(q, l, failed_write);
        }
    }
}

fn pairs(q: &Queue) {
    let source = image(q, dim::TEXTURE2D, [2, 1, 1], 1, |_, _, x, _, _| {
        [LOW, HIGH][x as usize]
    });
    let other = colors_resource(q, [11., 22.]);
    let packed = [26, 4, ID, 0, 0, 1];
    let ordinary = [2, 4, ID, 0, 1, 1];
    let half = bits(blend(color(LOW), color(HIGH), 0.5));
    let mixed = SamplerDesc {
        filter: 0x10,
        mip_lod_bias: 0.25,
        ..state()
    };
    let args = buffer(&[1, 1, 1]);
    for direct in [false, true] {
        let code: &[u8] = if direct {
            include_bytes!("../fixtures/packed_filter.direct.dxil")
        } else {
            include_bytes!("../fixtures/packed_filter.pairs.dxil")
        };
        let mut p = Probe::new(code, &[], if direct { 1 } else { 3 });
        p.image(2, Some(&source), &packed);
        p.image(6, Some(&other), &ordinary);
        p.sampler(0, mixed);
        p.sampler(
            1,
            SamplerDesc {
                filter: 0,
                ..state()
            },
        );
        p.sampler(0, state());
        for indirect in [false, true] {
            let l = p.dispatch(1, indirect.then_some(&args));
            corrupt(&p, q, &l, &p.images, 2, 20);
            corrupt(&p, q, &l, &p.samplers, 0, 8);
            // Invalid descriptions can normalize to the same hardware
            // state as legal ones. Admission must follow each late write.
            p.sampler(
                0,
                SamplerDesc {
                    address: [4; 3],
                    border: [0.125, 0., 0., 0.],
                    ..state()
                },
            );
            p.reject(q, &l, "sampler border color");
            p.sampler(
                0,
                SamplerDesc {
                    filter: 0x55,
                    max_anisotropy: 3,
                    ..state()
                },
            );
            p.reject(q, &l, "MaxAnisotropy");
            reject_reduction(&p, q, &l, "slot 0");
            p.sampler(0, mixed);
            let got = p.read(q, &l);
            assert_eq!(got[0], half);
            if !direct {
                assert_eq!(got[1], bits(color(HIGH)));
                assert_eq!(got[2], bits([22., 0., 0., 1.]));
            }
            // Rebind the image reached by the biased mixed sampler.
            // It can use exact bounds only when it reads packed texels.
            let l = p.dispatch(1, indirect.then_some(&args));
            p.image(2, Some(&other), &ordinary);
            p.reject(q, &l, "native sampler limits");
            p.image(2, None, &packed);
            let null = p.read(q, &l);
            assert_eq!(null[0], [0; 4]);
            if !direct {
                assert_eq!(null[1], [0; 4]);
                assert_eq!(null[2], got[2]);
            }
            let l = p.dispatch(1, indirect.then_some(&args));
            p.image(2, Some(&source), &packed);
            p.sampler(
                0,
                SamplerDesc {
                    address: [4; 3],
                    ..state()
                },
            );
            assert_eq!(p.read(q, &l), got);
        }

        // Older compute libraries lack both spatial links and image
        // minima. Keeping just the minima would fail plan validation
        // before the live packed view reaches its compatibility check.
        let mut legacy = ComputePipeline::new(p.rs.clone(), code, "older sample plan").unwrap();
        let shader = Arc::make_mut(&mut legacy.shader);
        let Some(NativeBindings::Dxil(rows)) = &mut shader.native_bindings else {
            panic!()
        };
        for row in rows {
            row.packed_samplers = None;
            row.float16_filter = false;
            row.fractional_lod = false;
            row.heap_lod_samplers = Box::default();
        }
        p.pso = Arc::new(legacy);
        p.reject(q, &p.record(1), "rebuilt native DXIL library");
    }
}

// Use identical input DXIL, texels and coordinates on both producers.
// Compare to the mathematical oracle. A reference implementation or
// device may gain precision, so its error count is a measurement.
fn compare(q: &Queue, producer: ShaderProducer) {
    let plane = image(q, dim::TEXTURE2D, [2, 2, 1], 1, |_, _, _, y, _| {
        [LOW, HIGH][y as usize]
    });
    let volume = image(q, dim::TEXTURE3D, [2, 2, 2], 1, |_, _, _, _, z| {
        [LOW, HIGH][z as usize]
    });
    let inputs: Vec<_> = (0..=256)
        .map(|i| {
            let u = 0.25 + i as f32 / 512.;
            [0.25, u, u, 0.]
        })
        .collect();
    let p = Probe::with_producer(
        include_bytes!("../fixtures/packed_filter.edges.dxil"),
        &inputs,
        4 * inputs.len(),
        producer,
    );
    p.image(2, Some(&plane), &[26, 4, ID, 0, 0, 1]);
    p.image(4, Some(&volume), &[26, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    let values = p.read(q, &p.record(inputs.len() as u32));
    for (axis, col) in [("2D y", 0), ("3D z", 2)] {
        let mut differences = 0;
        for (i, row) in values.chunks_exact(4).enumerate() {
            let expected = bits(blend(color(LOW), color(HIGH), i as f64 / 256.));
            differences += usize::from(row[col] != expected);
            if matches!(i, 0 | 256) || producer == ShaderProducer::NativeDxil {
                assert_eq!(row[col], expected, "{axis}, weight {i}/256");
            }
        }
        let midpoint = values[4 * 128 + col].map(f32::from_bits);
        eprintln!("{producer:?}, {axis}, {differences}/257 differ, midpoint {midpoint:?}");
    }
}

#[test]
#[ignore = "measure the same DXIL with MSC on a physical device"]
fn reference() {
    let q = Queue::new(ListType::Direct, "packed filter reference").unwrap();
    compare(&q, ShaderProducer::Msc);
}

pub(super) fn run(q: &Queue) {
    half::run(q);
    compare(q, ShaderProducer::NativeDxil);
    sweep(q);
    precision::run(q);
    finite::run(q);
    pairs(q);
    edges::run(q);
    gradient(q);
    super::view_lod::packed_floor(q);
    guards::run(q);
}

#[test]
#[ignore = "physical Metal 4 native build or fresh cache-only replay"]
fn physical() {
    let q = Queue::new(ListType::Direct, "packed filtering").unwrap();
    run(&q);
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "{} compiles, {} disk hits, {}",
        stats.compiles,
        stats.disk_hits,
        pipeline.converter_fingerprint()
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= 5);
    }
}
