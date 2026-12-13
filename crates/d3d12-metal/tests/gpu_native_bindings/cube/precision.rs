//! Source oracles for packed float and BC6H cube sampling. No converter is
//! the expected-value provider. Every comparison includes output guard words.
use super::*;
use descriptor::sampler_heap;
use dxil_metal::native::NativeBindings;

#[path = "precision/corners.rs"]
mod corners;
#[path = "precision/draw.rs"]
mod draw;
#[path = "precision/lattice.rs"]
mod lattice;
#[path = "precision/monotone.rs"]
mod monotone;

const SINGLE: &[u32] = &[26, 9, 0x1688, 0, 1, 2];
const ONE: &[u32] = &[26, 10, 0x1688, 0, 1, 2, 0, 1];
const TWO: &[u32] = &[26, 10, 0x1688, 0, 1, 2, 0, 2];
const SECOND_BGR: &[u32] = &[26, 10, 0x1a0a, 0, 1, 2, 6, 1];
const LEFT: [f32; 4] = [1.984375, 0., 1.96875, 1.];
const RIGHT: [f32; 4] = [127. / 8192., 1., 63. / 2048., 1.];
const HALF: [f32; 4] = [1. - 1. / 16384., 0.5, 1. - 1. / 4096., 1.];
const LAST: [f32; 4] = [0.25, 0.5, 0.75, 1.];
const COUNT: usize = 320;
const WORDS: usize = 2 + 8 * COUNT;

fn state(filter: u32) -> views::SamplerDesc {
    views::SamplerDesc {
        filter,
        address: [3; 3],
        max_anisotropy: 4,
        comparison: 1,
        max_lod: f32::MAX,
        ..Default::default()
    }
}

// Every labeled value is a representable multiple of three, so the
// incident-face means at all eight corners are also exact in binary32.
fn label(layer: u32, face: u32, mip: u32, x: u32, y: u32) -> [f32; 4] {
    [
        3. * (1 + face + x + 2 * y + 4 * layer + 5 * mip) as f32,
        3. * (6 - face + 2 * x + y + 3 * layer + mip) as f32,
        3. * (1 + x + 2 * y + layer + 2 * mip) as f32,
        1.,
    ]
}

fn packed([r, g, b, _]: [f32; 4]) -> u32 {
    let code = |x: f32, bits: u32| {
        if x == 0. {
            return 0;
        }
        assert!(x.is_normal() && x > 0.);
        let lost = 23 - bits;
        assert_eq!(x.to_bits() & ((1 << lost) - 1), 0);
        (x.to_bits() - (112 << 23)) >> lost
    };
    code(r, 6) | code(g, 6) << 11 | code(b, 5) << 22
}

fn upload(q: &Queue, labels: bool) -> Resource {
    upload_with(q, |layer, face, mip, x, y| match mip {
        0 => packed([2.; 4]),
        _ if labels => packed(label(layer, face, mip - 1, x, y)),
        1 => [0x7fc0_03ff, 0x4fde_023f][x as usize],
        _ => packed(LAST),
    })
}

fn upload_with(q: &Queue, texel: impl Fn(u32, u32, u32, u32, u32) -> u32) -> Resource {
    // The SRV begins at resource mip one. Leave the larger mip distinct
    // so an absolute integer read cannot accidentally pass.
    let r = placed(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 12,
            MipLevels: 3,
            SampleCount: 1,
            Format: 26,
            ..Default::default()
        },
        "packed cube precision",
    );
    let mut words = vec![0; 36 * 256];
    for sub in 0..36u32 {
        let mip = sub % 3;
        for y in 0..(4 >> mip) {
            for x in 0..(4 >> mip) {
                words[(sub * 256 + y * 64 + x) as usize] = texel(sub / 18, sub / 3 % 6, mip, x, y);
            }
        }
    }
    let src = buffer(&words);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for sub in 0..36u32 {
        let n = 4 >> (sub % 3);
        let fp = PlacedFootprint {
            offset: u64::from(sub) * 1024,
            format: 26,
            ..footprint(n, n)
        };
        l.copy_texture_region(
            CopyLoc::Subresource(&r, sub),
            [0; 3],
            CopyLoc::Footprint(&src, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| (1. - t) * a[i] + t * b[i])
}

// Independent constructions at the tested rays. For 2x2 project onto
// every incident face and average the contributing centers. No neighbor
// permutation or major-axis tie break is needed.
fn incident([x, y, z, _, _]: [f32; 5], layer: u32, mip: u32) -> [f32; 4] {
    if mip == 1 {
        // A 1x1 face spills even for a minor coordinate of +/-0.5. Use
        // the three signed axes directly. Each minor axis transfers half
        // its magnitude to its neighbor, sharing the overlap by thirds.
        let d = [x, y, z];
        let primary = d.iter().position(|v| v.abs() == 1.).unwrap();
        let a = (primary + 1) % 3;
        let b = (primary + 2) % 3;
        let color = |i: usize| label(layer, 2 * i as u32 + u32::from(d[i] < 0.), 1, 0, 0);
        let (f, u, v) = (color(primary), color(a), color(b));
        let (s, t) = (0.5 * d[a].abs(), 0.5 * d[b].abs());
        return std::array::from_fn(|i| {
            f[i] * (1. - s) * (1. - t)
                + u[i] * s * (1. - t)
                + v[i] * (1. - s) * t
                + (f[i] + u[i] + v[i]) / 3. * s * t
        });
    }
    let mut sum = [0.; 4];
    let mut count = 0.;
    for (face, (major, u, v)) in [
        (x, -z, -y),
        (-x, z, -y),
        (y, x, z),
        (-y, x, -z),
        (z, x, -y),
        (-z, -x, -y),
    ]
    .into_iter()
    .enumerate()
    {
        if major != 1. {
            continue;
        }
        // At -1, -1/2, 0, 1/2, 1 each 2x2 axis selects the
        // near center or averages both.
        for j in 0..2 {
            for i in 0..2 {
                let contributes = |u: f32, i| u == 0. || i == u32::from(u > 0.);
                if contributes(u, i) && contributes(v, j) {
                    let value = label(layer, face as u32, mip, i, j);
                    for k in 0..4 {
                        sum[k] += value[k];
                    }
                    count += 1.;
                }
            }
        }
    }
    assert!(count > 0.);
    sum.map(|v| v / count)
}

fn entry(heap: &DescriptorHeap, index: usize) -> Entry {
    assert!(index < heap.count as usize);
    unsafe { (heap.cpu_base as *const Entry).add(index).read_unaligned() }
}

fn tables(q: &Queue, halves: &Resource) {
    let labels = upload(q, true);
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)]),
            root(RootDescriptorKind::Srv, 2),
            root(RootDescriptorKind::Uav, 0),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
        ],
        vec![StaticSampler {
            shader_register: 1,
            filter: 0x15,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            max_lod: f32::MAX,
            ..Default::default()
        }],
    );
    let shader = include_bytes!("../../fixtures/cube_precision.cs.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "packed cube taps").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = tracked::new(2, true, "two cube tables").unwrap();
    let states = sampler_heap::new(1, true, "late sampler").unwrap();
    let cpu = sampler_heap::new(1, false, "sampler source").unwrap();
    let set_sampler = |d: &views::SamplerDesc| unsafe {
        sampler_heap::write(cpu.cpu_base, d).unwrap();
        sampler_heap::copy(states.cpu_base, cpu.cpu_base, 1);
        descriptor::bump_desc_heap_gen();
    };
    let set = |i: usize, r: Option<&Resource>, w: &[u32]| unsafe {
        tracked::write_srv(heap.cpu_base + i * 24, r, Some(&desc(w))).unwrap();
        descriptor::bump_desc_heap_gen();
    };
    let src = buffer(&[GUARD; 5 * COUNT]);
    let dst = buffer(&[GUARD; WORDS]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |rays: &[[f32; 5]], same: bool| {
        assert!(rays.len() <= COUNT);
        let words: Vec<_> = rays.as_flattened().iter().map(|x| x.to_bits()).collect();
        write(&src, &words);
        write(&dst, &[GUARD; WORDS]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, states.gpu_base);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_table(0, heap.gpu_base).unwrap();
        l.compute_root
            .set_table(1, heap.gpu_base + if same { 0 } else { 24 })
            .unwrap();
        l.compute_root.set_descriptor(2, src.gpu_va).unwrap();
        l.compute_root.set_descriptor(3, dst.gpu_va).unwrap();
        l.compute_root.set_table(4, states.gpu_base).unwrap();
        l.dispatch(rays.len() as u32, 1, 1).unwrap();
        l.close().unwrap();
        l
    };
    let check = |l: &CommandList, want: &[[f32; 4]]| {
        let before = [entry(&heap, 0), entry(&heap, 1), entry(&states, 0)];
        submit(q, l);
        assert_eq!(
            before,
            [entry(&heap, 0), entry(&heap, 1), entry(&states, 0)]
        );
        let got = read::<WORDS>(&dst);
        assert_eq!(got[0], GUARD);
        for (i, pixel) in want.iter().enumerate() {
            assert_eq!(
                got[1 + 4 * i..5 + 4 * i],
                pixel.map(f32::to_bits),
                "sample {i}"
            );
        }
        assert!(got[1 + 4 * want.len()..].iter().all(|&x| x == GUARD));
    };

    let rays = [0.5, 0., -0.5].map(|z| [1., 0., z, 0., 0.]);
    set(0, Some(halves), SINGLE);
    set(1, Some(halves), TWO);
    // Metal requires the sampler IDs to be published when recording.
    // The actual descriptor selection remains volatile until submission.
    for filter in [0x14, 1, 0x15, 0x55, 0x11] {
        views::sampler_entry(&state(filter)).unwrap();
    }
    set_sampler(&state(0));
    for filter in [0x14, 1, 0x15, 0, 0x55] {
        let l = record(&rays, false);
        set_sampler(&state(filter));
        let middle = if filter <= 1 { RIGHT } else { HALF };
        check(&l, &[LEFT, LEFT, middle, HALF, RIGHT, RIGHT]);
    }

    // One spatial subtexel, and a biased mip midpoint that must round
    // upward for the late nearest-mip sampler. The fixed sampler is linear.
    let mut nearest = state(0x14);
    nearest.mip_lod_bias = 0.25;
    set_sampler(&nearest);
    let edge = mix(LEFT, RIGHT, 1. / 256.);
    let l = record(
        &[[1., 0., 127. / 256., 0., 0.], [1., 0., 0., 0., 0.25]],
        false,
    );
    check(&l, &[edge, edge, LAST, mix(HALF, LAST, 0.25)]);
    set_sampler(&state(0x15));

    // Changing the common exponent must leave the direction unchanged.
    let scaled = [f32::MAX, f32::MIN_POSITIVE * 4.].map(|k| [k, 0., k * 0.25, 0., 0.]);
    let quarter = mix(LEFT, RIGHT, 0.25);
    check(&record(&scaled, false), &[quarter; 4]);

    // The identical heap slot is exact in one root and projected in the
    // other. Reverse the roles. Preserve the original ID and precision tag.
    for view in [SINGLE, ONE] {
        let l = record(&rays, true);
        set(0, Some(halves), view);
        check(&l, &[LEFT, LEFT, HALF, HALF, RIGHT, RIGHT]);
    }

    let l = record(&rays, false);
    set_sampler(&state(0x11));
    rejected(q, &l, "equal spatial filters");
    // s0 is irrelevant to the packed array read through s1.
    set(0, None, SINGLE);
    check(&l, &[[0.; 4], LEFT, [0.; 4], HALF, [0.; 4], RIGHT]);

    let l = record(&rays, false);
    set(0, Some(halves), SINGLE);
    set_sampler(&state(0x15));
    for (h, byte) in [(&heap, 20), (&states, 8)] {
        let original = entry(h, 0);
        let mut erased = original;
        assert_ne!(erased[byte], 0);
        erased[byte] = 0;
        put(h, 0, erased);
        rejected(q, &l, "bytes disagree with the recorded write");
        put(h, 0, original);
    }
    check(&l, &[LEFT, LEFT, HALF, HALF, RIGHT, RIGHT]);

    // All faces, along-edge reversals, corners, ties, odd/even array
    // rounding, a one-texel last mip and a fractional trilinear sample.
    let mut rays = vec![];
    let axis = [-1f32, -0.5, 0., 0.5, 1.];
    for x in axis {
        for y in axis {
            for z in axis {
                if x.abs().max(y.abs()).max(z.abs()) == 1. {
                    for lod in [0., 0.25, 1.] {
                        let layer = [-2., 0.5, 0.75, 3.][rays.len() % 4];
                        rays.push([x, y, z, layer, lod]);
                    }
                }
            }
        }
    }
    assert_eq!(rays.len(), 294);
    for (view, shifted) in [(SINGLE, false), (SECOND_BGR, true)] {
        let l = record(&rays, false);
        set(0, Some(&labels), view);
        set(1, Some(&labels), TWO);
        let mut want = vec![];
        for &r in &rays {
            let sample = |layer| mix(incident(r, layer, 0), incident(r, layer, 1), r[4]);
            let mut a = sample(u32::from(shifted));
            if shifted {
                a.swap(0, 2);
            }
            want.extend([a, sample(u32::from(r[3] > 0.5))]);
        }
        check(&l, &want);
    }

    // A cube projected to one array element and the reverse projection
    // must preserve both the requested direction and fractional mip.
    // Red is the upper mip weight. Green is its complement. The blue
    // labels at the positive corner average to (3 + 9 + 15) / 3.
    let ramp = upload_with(q, |_, face, mip, _, _| {
        let blue = 3. * (face + 1) as f32;
        packed(match mip {
            1 => [0., 1., blue, 1.],
            2 => [1., 0., blue, 1.],
            _ => [2.; 4],
        })
    });
    for (direction, blue) in [([1., 0., 0.], 3.), ([1., 1., 1.], 9.)] {
        let [x, y, z] = direction;
        let mut queries = vec![];
        let mut want = vec![];
        let half = 0.5_f32;
        let ramp_lods = (0..=256).map(|i| i as f32 / 256.);
        for lod in ramp_lods.chain([half.next_down(), half.next_up(), -1., 2.]) {
            queries.push([x, y, z, 0., lod]);
            let f = lod.clamp(0., 1.);
            want.extend([[f, 1. - f, blue, 1.]; 2]);
        }
        for view in [SINGLE, ONE] {
            set(0, Some(&ramp), view);
            check(&record(&queries, true), &want);
        }
    }

    // Switch the same slot to BC6H. At mip 3 each face is 4x4 and
    // constant. The last ray lies 1/256 texel inside the +X/+Z seam
    // on +X, so +Z contributes 127/256. These weighted sums of decoded
    // half values are exact in f32 and the seam result needs those bits.
    let bc = super::image(q);
    let face = |f: u32| super::expected(6 * f + 3, false).map(f32::from_bits);
    let [x, y, z] = [0, 2, 4].map(face);
    let corner = std::array::from_fn(|i| (x[i] + y[i] + z[i]) / 3.);
    let seam = mix(x, z, 127. / 256.);
    let rays = [
        [1., 0., 0., 0., 3.],
        [0., 0., 1., 0., 3.],
        [1., 1., 1., 0., 3.],
        [1., 0., 1. - 1. / 512., 0., 3.],
    ];
    for view in [CUBE, ARRAY] {
        set(0, Some(&bc), view);
        check(
            &record(&rays, true),
            &[x, x, z, z, corner, corner, seam, seam],
        );
    }

    let verify = |texture: &Resource, rays: &[[f32; 5]], want: &[[f32; 4]]| {
        set(0, Some(texture), SINGLE);
        set(1, Some(texture), TWO);
        check(&record(rays, false), want);
    };
    monotone::run(q, verify);
    corners::run(q, verify);
    lattice::run(q, verify);
}

#[test]
#[ignore = "physical packed cube filter oracle with strict native or its cache-only player"]
fn physical() {
    let q = Queue::new(ListType::Direct, "packed cube precision").unwrap();
    let halves = upload(&q, false);
    tables(&q, &halves);
    draw::run(&q, &halves);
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
