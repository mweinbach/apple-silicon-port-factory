//! CPU known answers. Check the bytes written to the UAV as well as what the
//! shader saw before and after the write. Never infer correctness from a
//! round trip through two conversions which could undo each other's errors.
use super::*;

type Lanes = [u32; 4];
type Sample = (Vec<u8>, Lanes);

fn words<const N: usize>(v: [u32; N]) -> Vec<u8> {
    v.into_iter().flat_map(u32::to_le_bytes).collect()
}
fn halves<const N: usize>(v: [u16; N]) -> Vec<u8> {
    v.into_iter().flat_map(u16::to_le_bytes).collect()
}
fn floats(v: [f32; 4]) -> Lanes {
    v.map(f32::to_bits)
}
fn full(v: Lanes) -> Sample {
    (words(v), v)
}
fn missing(dxgi: u32, float: bool) -> Lanes {
    match dxgi {
        2..=4 | 10..=14 | 24 | 25 | 28 | 30..=32 | 87 => [0; 4],
        _ => [0, 0, 0, if float { 1f32.to_bits() } else { 1 }],
    }
}

struct Cases {
    gpu: Gpu,
    float: bool,
    store_only: bool,
    msc: bool,
    differences: usize,
    software: std::collections::BTreeSet<(bool, u32)>,
}

impl Cases {
    fn new(shader: &[u8], producer: ShaderProducer) -> Self {
        Self {
            gpu: Gpu::new(shader, producer),
            float: [FLOAT, SNORM, UNORM, STORE_FLOAT].contains(&shader),
            store_only: [STORE_UINT, STORE_SINT, STORE_FLOAT].contains(&shader),
            msc: producer == ShaderProducer::Msc,
            differences: 0,
            software: Default::default(),
        }
    }

    fn check_lanes(&self, view: View, lane: usize, actual: &[u32], expected: Lanes) {
        for (&a, b) in actual.iter().zip(expected) {
            if a == b {
                continue;
            }
            if self.float {
                let (x, y) = (f32::from_bits(a), f32::from_bits(b));
                // Normalized reads may differ in the last bits. Signed zero,
                // infinities and integer payloads still require exact bits.
                let normalized = matches!(
                    d3d12_metal::format::info(view.dxgi).num,
                    d3d12_metal::format::Num::Snorm | d3d12_metal::format::Num::Unorm
                );
                if (x.is_nan() && y.is_nan())
                    || (normalized
                        && y.is_normal()
                        && (x - y).abs() <= 2.0 * f32::EPSILON * y.abs())
                {
                    continue;
                }
            }
            panic!("{view:?} lane {lane} got {actual:x?}, expected {expected:x?}");
        }
    }

    // Five source elements, four destination elements. Lanes 4..7
    // include the first invalid index on each side and UINT_MAX. Return
    // actual in-range reports and all destination bytes for comparison.
    fn check(&mut self, s: View, d: View, samples: &[(Sample, Sample)]) -> Vec<u8> {
        assert_eq!((s.count, d.count), (5, 4));
        let so = s.first as usize * s.stride();
        let dest = d.first as usize * d.stride();
        let mut src = buffer(so + 5 * s.stride() + 32);
        let mut dst = buffer(dest + 4 * d.stride() + 32);
        let src_len = src.desc.Width as usize;
        let dst_len = dst.desc.Width as usize;
        bytes(&mut src, 0, src_len).fill(GUARD);
        bytes(&mut dst, 0, dst_len).fill(GUARD);
        let mut expected = vec![GUARD; dst_len];
        for i in 0..5 {
            let ((input, _), (stored, _)) = &samples[i % samples.len()];
            bytes(&mut src, so + i * s.stride(), s.stride()).copy_from_slice(input);
            if i < 4 {
                let p = dest + i * d.stride();
                expected[p..p + d.stride()].copy_from_slice(stored);
            }
        }
        let se = s.entry(&src, false);
        let de = d.entry(&dst, true);
        assert_ne!(se, Entry::NULL);
        assert_ne!(de, Entry::NULL);
        if se.texture_view_id == 0 {
            self.software.insert((false, s.dxgi));
        }
        if de.texture_view_id == 0 {
            self.software.insert((true, d.dxgi));
        }
        let rows = self.gpu.run(se, de, 0);
        let mut compare = vec![];
        for (i, row) in rows.into_iter().enumerate() {
            assert_eq!(row[8..], [5, 4], "dimensions {s:?} -> {d:?}");
            let ((_, loaded), (_, read_back)) = samples[i % samples.len()];
            for (view, entry, got, in_range) in
                [(s, se, &row[..4], loaded), (d, de, &row[4..8], read_back)]
            {
                if self.store_only && view.count == d.count {
                    assert_eq!(got, [0; 4]);
                } else if i < view.count as usize {
                    self.check_lanes(view, i, got, in_range);
                } else {
                    let miss = missing(view.dxgi, self.float);
                    // MSC's software helper returns all zero on misses.
                    // A mapped native texture applies the mapping to defaults.
                    // Accept only these specific reference results. Every
                    // native lane must match the independent CPU expectation.
                    if self.msc && !strict_msc() && got != miss {
                        let legacy = if entry.texture_view_id == 0 {
                            [0; 4]
                        } else {
                            std::array::from_fn(|c| match (view.map >> (3 * c)) & 7 {
                                5 => {
                                    if self.float {
                                        1f32.to_bits()
                                    } else {
                                        1
                                    }
                                }
                                4 => 0,
                                n => miss[n as usize],
                            })
                        };
                        assert_eq!(got, legacy, "unexpected MSC miss {view:?}");
                        self.differences += 1;
                    } else {
                        self.check_lanes(view, i, got, miss);
                    }
                }
            }
            if i < 4 {
                compare.extend(words(row));
            }
        }
        let got = bytes(&mut dst, 0, dst_len);
        assert_eq!(got, expected, "UAV bytes and guards {s:?} -> {d:?}");
        compare.extend_from_slice(got);
        compare
    }

    fn transfer(&mut self, s: u32, d: u32, samples: &[(Sample, Sample)]) -> Vec<u8> {
        self.check(View::new(s, 16, 5), View::new(d, 16, 4), samples)
    }

    fn mappings(&self, mut view: View, sample: &Sample) {
        let off = view.first as usize * view.stride();
        let len = view.count as usize * view.stride();
        let mut src = buffer(off + len + 32);
        bytes(&mut src, 0, off + len + 32).fill(GUARD);
        for texel in bytes(&mut src, off, len).chunks_exact_mut(view.stride()) {
            texel.copy_from_slice(&sample.0);
        }
        // The first five mappings match the Windows defaults probe. Also
        // test packed mapping zero (all R) and reverse order. A miss always
        // bypasses the mapping.
        for map in [
            DEFAULT_SWIZZLE,
            4 << 6,
            5 << 3 | 4 << 9,
            4 * 0x249,
            5 * 0x249,
            0,
            3 | 2 << 3 | 1 << 6,
        ] {
            view.map = map;
            let expected = std::array::from_fn(|c| match (map >> (3 * c)) & 7 {
                4 => 0,
                5 if self.float => 1f32.to_bits(),
                5 => 1,
                i => sample.1[i as usize],
            });
            for (i, row) in self
                .gpu
                .run(view.entry(&src, false), Entry::NULL, 0)
                .iter()
                .enumerate()
            {
                assert_eq!(row[4..], [0, 0, 0, 0, view.count, 0]);
                let want = if i < view.count as usize {
                    expected
                } else {
                    missing(view.dxgi, self.float)
                };
                self.check_lanes(view, i, &row[..4], want);
            }
        }
    }

    // A legal store-only view can replace a null slot after recording.
    // Reject the read/write program even when the software decoder could
    // read the bytes. The D3D format does not advertise typed UAV loads.
    fn reject_load(&self, view: View) {
        let len = (view.first + view.count) as usize * view.stride() + 32;
        let mut dst = buffer(len);
        bytes(&mut dst, 0, len).fill(GUARD);
        let entry = view.entry(&dst, true);
        assert_ne!(entry, Entry::NULL);
        self.gpu.write(2, Entry::NULL);
        self.gpu.write(5, Entry::NULL);
        let err = self
            .gpu
            .submit(0, REPORT_BYTES, || self.gpu.write(5, entry))
            .unwrap_err();
        assert!(
            err.contains("native descriptor admission")
                && (err.contains("typed UAV access") || err.contains("read_write")),
            "{view:?} {err}"
        );
        assert!(bytes(&mut dst, 0, len).iter().all(|&b| b == GUARD));
    }

    fn nulls(&self) {
        let mut dst = buffer(128);
        let de = View::new(3, 1, 4).entry(&dst, true);
        bytes(&mut dst, 0, 128).fill(GUARD);
        for row in self.gpu.run(Entry::NULL, de, 0) {
            assert_eq!(row, [0, 0, 0, 0, 0, 0, 0, 0, 0, 4]);
        }
        assert_eq!(bytes(&mut dst, 0, 16), [GUARD; 16]);
        assert_eq!(bytes(&mut dst, 16, 64), [0; 64]);
        assert_eq!(bytes(&mut dst, 80, 48), [GUARD; 48]);
        assert_eq!(self.gpu.run(Entry::NULL, Entry::NULL, 0), [[0; 10]; 8]);
    }
}

// With no private cases this is the process's first view allocation. Both
// texture IDs must be visible to a list that was closed with null descriptors.
fn late_views(gpu: &Gpu) {
    let mut src = buffer(32);
    let mut dst = buffer(32);
    for lane in 0..5 {
        bytes(&mut src, lane * 4, 4).copy_from_slice(&[11 + lane as u8, 22, 33, 44]);
    }
    bytes(&mut dst, 0, 32).fill(GUARD);
    gpu.write(2, Entry::NULL);
    gpu.write(5, Entry::NULL);
    let report = gpu
        .submit(0, REPORT_BYTES, || {
            let mapped = View {
                map: 2 | 5 << 3 | 4 << 9, // B, one, R, zero
                ..View::new(30, 0, 5)
            };
            let read = mapped.entry(&src, false);
            let write = View::new(30, 0, 4).entry(&dst, true);
            assert_ne!(read.texture_view_id, 0);
            assert_ne!(write.texture_view_id, 0);
            gpu.write(2, read);
            gpu.write(5, write);
        })
        .unwrap();
    for (lane, row) in report.chunks_exact(10).enumerate() {
        let v = [33, 1, 11 + lane as u32, 0];
        assert_eq!(row[..4], if lane < 5 { v } else { [0; 4] });
        assert_eq!(row[4..8], if lane < 4 { v } else { [0; 4] });
        assert_eq!(row[8..], [5, 4]);
        if lane < 4 {
            assert_eq!(bytes(&mut dst, lane * 4, 4), v.map(|x| x as u8));
        }
    }
    assert_eq!(bytes(&mut dst, 16, 16), &[GUARD; 16]);
}

pub(super) fn exercise(producer: ShaderProducer) -> Vec<u8> {
    eprintln!(
        "{producer:?} on {}",
        d3d12_metal::metal::device().unwrap().dev.name()
    );
    let mut u = Cases::new(UINT, producer);
    if producer == ShaderProducer::NativeDxil {
        late_views(&u.gpu);
    }
    let mut i = Cases::new(SINT, producer);
    let mut f = Cases::new(FLOAT, producer);
    let mut out = vec![];

    let x = full([0x87654321, 0xdeadbeef, 0xffffffff, 0x80000000]);
    let y = full([1, 2, 3, 4]);
    out.extend(u.transfer(3, 3, &[(x.clone(), x), (y.clone(), y)]));
    // Nonzero offset, reordered channels, forced 0 and 1. Try an exact
    // hardware origin and an offset which selects software on Apple9.
    for first in [16, 3] {
        let s = View {
            map: 1 | 5 << 3 | 4 << 6,
            ..View::new(50, first, 5)
        };
        let a = [17, 1, 0, 11];
        let b = [255, 1, 0, 203];
        out.extend(u.check(
            s,
            View::new(30, first, 4),
            &[
                ((vec![11, 17], a), (vec![17, 1, 0, 11], a)),
                ((vec![203, 255], b), (vec![255, 1, 0, 203], b)),
            ],
        ));
    }
    // RGB32 is SRV-only. Its 12-byte texels have scalar alignment.
    let rgb = [0xffff0102, 0x80000000, 19];
    let rgba = [rgb[0], rgb[1], rgb[2], 1];
    out.extend(u.check(
        View::new(7, 1, 5),
        View::new(3, 16, 4),
        &[((words(rgb), rgba), full(rgba))],
    ));
    out.extend(i.transfer(
        4,
        64,
        &[
            (
                full([0x80000000, 1, 2, 3]),
                (vec![128], [(-128i32) as u32, 0, 0, 1]),
            ),
            (full([0x7fffffff, 1, 2, 3]), (vec![127], [127, 0, 0, 1])),
        ],
    ));
    let half = (
        halves([0x3c00, 0xc000, 0x8000, 0x3800]),
        floats([1., -2., -0., 0.5]),
    );
    out.extend(f.transfer(2, 10, &[(full(floats([1.0009, -2., -0., 0.5])), half)]));
    for (shader, format, raw) in [
        (UNORM, 28, vec![255, 0, 255, 0]),
        (SNORM, 31, vec![127, 0, 127, 0]),
    ] {
        let mut normalized = Cases::new(shader, producer);
        let v = (raw, floats([1., 0., 1., 0.]));
        out.extend(normalized.transfer(format, format, &[(v.clone(), v)]));
    }
    if producer == ShaderProducer::NativeDxil {
        u.nulls();
        formats(&mut u, &mut i, &mut f);
        conversions(&mut u, &mut i, &mut f);
    }
    if producer == ShaderProducer::Msc {
        eprintln!(
            "MSC differed from format defaults in {} out-of-range loads",
            u.differences + i.differences + f.differences
        );
    }
    out
}

// Both offsets use the actual view selector so every slot has renderer
// provenance. An element offset of one also exercises software fallback
// where the device's native alignment is greater than the element size.
fn formats(u: &mut Cases, i: &mut Cases, f: &mut Cases) {
    use d3d12_metal::format::{self, support1, support2};
    use std::collections::BTreeSet;
    let producer = ShaderProducer::NativeDxil;
    let mut uint = Cases::new(STORE_UINT, producer);
    let mut sint = Cases::new(STORE_SINT, producer);
    let mut float = Cases::new(STORE_FLOAT, producer);
    let mut tested = BTreeSet::new();
    let mut stores = 0;
    let mut loads = 0;
    let mut case = |gpu: &mut Cases, dxgi: u32, sample: Sample| {
        assert!(tested.insert(dxgi));
        let support = format::support(dxgi).1;
        let writable = support & support2::UAV_TYPED_STORE != 0;
        let readable = support & support2::UAV_TYPED_LOAD != 0;
        assert!(!readable || writable);
        loads += usize::from(readable);
        let (target, converted) = if writable {
            stores += 1;
            (dxgi, sample.clone())
        } else {
            (
                if gpu.float {
                    2
                } else if dxgi == 8 {
                    4
                } else {
                    3
                },
                full(sample.1),
            )
        };
        let pair = [(sample, converted)];
        for first in [16, 1] {
            let src = View::new(dxgi, first, 5);
            let dst = View::new(target, first, 4);
            gpu.check(src, dst, &pair);
            gpu.mappings(src, &pair[0].0);
            if writable {
                let rw = match format::info(dxgi).num {
                    format::Num::Uint => &mut *u,
                    format::Num::Sint => &mut *i,
                    _ => &mut *f,
                };
                if readable {
                    rw.check(src, dst, &pair);
                } else {
                    rw.reject_load(dst);
                }
            }
        }
    };
    // A known encoded vector and its independently specified 32-bit result.
    // Take prefixes to test narrower formats, including missing-channel fill.
    for (gpu, formats, raw, lanes) in [
        (
            &mut uint,
            vec![42, 17, 7, 3],
            words([u32::MAX, 8, 91, 0x80000000]),
            [u32::MAX, 8, 91, 0x80000000],
        ),
        (
            &mut sint,
            vec![43, 18, 8, 4],
            words([0x80000000, 12, 42, u32::MAX]),
            [0x80000000, 12, 42, u32::MAX],
        ),
        (
            &mut float,
            vec![41, 16, 6, 2],
            words(floats([-0., 1.5, -2., 0.25])),
            floats([-0., 1.5, -2., 0.25]),
        ),
    ] {
        for (n, dxgi) in formats.into_iter().enumerate() {
            let mut expected = missing(dxgi, gpu.float);
            expected[..=n].copy_from_slice(&lanes[..=n]);
            case(gpu, dxgi, (raw[..4 * (n + 1)].to_vec(), expected));
        }
    }
    let mut narrow = |gpu: &mut Cases, formats: [u32; 3], raw: Vec<u8>, lanes: Lanes| {
        for (dxgi, n) in formats.into_iter().zip([1, 2, 4]) {
            let mut expected = missing(dxgi, gpu.float);
            expected[..n].copy_from_slice(&lanes[..n]);
            case(gpu, dxgi, (raw[..raw.len() / 4 * n].to_vec(), expected));
        }
    };
    narrow(
        &mut uint,
        [62, 50, 30],
        vec![255, 17, 0, 128],
        [255, 17, 0, 128],
    );
    narrow(
        &mut uint,
        [57, 36, 12],
        halves([65535, 42, 0, 32768]),
        [65535, 42, 0, 32768],
    );
    narrow(
        &mut sint,
        [64, 52, 32],
        vec![128, 127, 0, 255],
        [-128, 127, 0, -1i32].map(|v| v as u32),
    );
    narrow(
        &mut sint,
        [59, 38, 14],
        halves([32768, 32767, 0, 65535]),
        [-32768, 32767, 0, -1i32].map(|v| v as u32),
    );
    narrow(
        &mut float,
        [54, 34, 10],
        halves([0x3c00, 0x8000, 1, 0xfbff]),
        floats([1., -0., 2f32.powi(-24), -65504.]),
    );
    narrow(
        &mut float,
        [61, 49, 28],
        vec![35, 255, 0, 191],
        floats([35. / 255., 1., 0., 191. / 255.]),
    );
    narrow(
        &mut float,
        [56, 35, 11],
        halves([256, 65535, 0, 7]),
        floats([256. / 65535., 1., 0., 7. / 65535.]),
    );
    narrow(
        &mut float,
        [63, 51, 31],
        vec![129, 127, 0, 255],
        floats([-1., 1., 0., -1. / 127.]),
    );
    narrow(
        &mut float,
        [58, 37, 13],
        halves([32769, 32767, 0, 65535]),
        floats([-1., 1., 0., -1. / 32767.]),
    );
    let packed = words([31 | (1023 << 10) | (80 << 20) | (2 << 30)]);
    case(&mut uint, 25, (packed.clone(), [31, 1023, 80, 2]));
    case(
        &mut float,
        24,
        (packed, floats([31. / 1023., 1., 80. / 1023., 2. / 3.])),
    );
    case(
        &mut float,
        26,
        (
            words([960 | (1024 << 11) | (448 << 22)]),
            floats([1., 2., 0.5, 1.]),
        ),
    );
    case(
        &mut float,
        87,
        (vec![0, 255, 255, 0], floats([1., 1., 0., 0.])),
    );
    case(
        &mut float,
        88,
        (vec![0, 255, 255, 0], floats([1., 1., 0., 1.])),
    );
    let advertised = format::TABLE
        .iter()
        .map(|f| f.dxgi)
        .filter(|&d| {
            let required = support1::BUFFER | support1::SHADER_LOAD;
            format::support(d).0 & required == required
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(tested, advertised);
    // Packed destinations allow stores here. Check their exact bytes without
    // requiring a typed load from the same format. For unsigned floats the
    // red/green mantissa is six bits, blue is five and there is no sign bit.
    for first in [16, 1] {
        let src = |dxgi| View::new(dxgi, first, 5);
        let dst = |dxgi| View::new(dxgi, first, 4);
        let packed = |bits| (words([bits]), [0; 4]);
        uint.check(
            src(3),
            dst(25),
            &[(full([u32::MAX, 1024, 5, 4]), packed(0xc05fffff))],
        );
        float.check(
            src(2),
            dst(24),
            &[(full(floats([f32::NAN, -1., 1.5, 0.67])), packed(0xbff00000))],
        );
        float.check(
            src(2),
            dst(26),
            &[
                (
                    full(floats([1.015, -0.5, 1.03, 42.])),
                    packed(960 | (480 << 22)),
                ),
                (
                    full(floats([70000., f32::INFINITY, -1., 0.])),
                    packed(1983 | (1984 << 11)),
                ),
                (
                    full(floats([2f32.powi(-20), 2f32.powi(-21), 2f32.powi(-19), 0.])),
                    packed(1 | (1 << 22)),
                ),
            ],
        );
    }
    let sw = uint
        .software
        .into_iter()
        .chain(sint.software)
        .chain(float.software)
        .collect::<BTreeSet<_>>();
    let reads = sw.iter().filter(|(write, _)| !write).count();
    eprintln!(
        "Verified {} SRV formats with seven mappings, {stores} UAV stores and {loads} UAV loads. Renderer selected software for {reads} SRV and {} UAV formats.",
        tested.len(), sw.len() - reads
    );
}

fn conversions(u: &mut Cases, i: &mut Cases, f: &mut Cases) {
    // The narrowest negative signed normalized value and its immediate
    // neighbor both decode to -1. Saturating integer writes must not wrap.
    for first in [16, 1] {
        let src = |dxgi| View::new(dxgi, first, 5);
        let dst = |dxgi| View::new(dxgi, first, 4);
        let v = floats([-1., -1., 1., 0.]);
        f.check(src(31), dst(2), &[((vec![128, 129, 127, 0], v), full(v))]);
        f.check(
            src(2),
            dst(28),
            &[(
                full(floats([f32::NAN, -1., 2., 0.25])),
                (vec![0, 0, 255, 64], floats([0., 0., 1., 64. / 255.])),
            )],
        );
        i.check(
            src(4),
            dst(14),
            &[(
                full([0x80000000, 0x7fffffff, 0, 0xffffffff]),
                (
                    halves([32768, 32767, 0, 65535]),
                    [0xffff8000, 32767, 0, u32::MAX],
                ),
            )],
        );
        u.check(
            src(3),
            dst(30),
            &[(
                full([u32::MAX, 256, 255, 1]),
                (vec![255, 255, 255, 1], [255, 255, 255, 1]),
            )],
        );
        let w = [0x80000000, 0x00000001, 0x7f800000, 0xff800000];
        f.check(src(2), dst(2), &[(full(w), full(w))]);
        f.check(
            src(2),
            dst(10),
            &[
                (
                    full(floats([1.0009, -1.0009, 70000., -0.])),
                    (
                        halves([0x3c00, 0xbc00, 0x7bff, 0x8000]),
                        floats([1., -1., 65504., -0.]),
                    ),
                ),
                (
                    full(floats([
                        2f32.powi(-24),
                        2f32.powi(-25),
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                    ])),
                    (
                        halves([1, 0, 0x7c00, 0xfc00]),
                        floats([2f32.powi(-24), 0., f32::INFINITY, f32::NEG_INFINITY]),
                    ),
                ),
            ],
        );
    }
}
