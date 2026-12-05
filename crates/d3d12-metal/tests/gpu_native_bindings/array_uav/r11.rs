//! RGB11/11/10 array loads, narrowing, synchronized sharing and explicit
//! null stores. Keep every mip and slice observable, including neighbors.
use super::super::packed::{pack, vectors, verified};
use super::*;
use d3d12_metal::layout::copyable_footprints;

const SHADER: &[u8] = include_bytes!("../../fixtures/packed_array.cs.dxil");
const FORMAT: u32 = 26;
const REPORT: usize = 2 + 8 * 4 * 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    All,
    Whole,
    Range,
    Single,
    Projected,
    NullExchange,
    Edges,
}

fn inputs(z: u32, case: Case) -> [(u32, u32, [f32; 6]); 4] {
    if case == Case::Edges && z % 2 == 1 {
        return vectors(true);
    }
    let mut v = vectors(false);
    // Distinguish each physical slice, including the first visible slice
    // of a subrange. The other lanes check clamping and discarded bits.
    let pow = |r, g, b| pack((15 + r) << 6, (15 + g) << 6, (15 + b) << 5);
    let x = (1 << z) as f32;
    v[0] = (
        pow(z, z + 1, z + 2),
        pow(z + 2, z + 1, z),
        [x, 2. * x, 4. * x, 4. * x, 2. * x, x],
    );
    v
}

fn exercise(q: &Queue, native: bool, case: Case) {
    let (layers, first, count) = match case {
        Case::Single | Case::Projected => (1, 0, 1),
        Case::Range => (6, 1, 4),
        _ => (6, 0, 6),
    };
    let null_store = !matches!(case, Case::All | Case::Whole | Case::NullExchange);
    let null_exchange = case == Case::NullExchange;
    let project = case == Case::Projected;
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 5, 1)])],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "packed array").unwrap());
    assert_eq!(
        p.shader.producer,
        if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        }
    );
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: layers,
        MipLevels: 6,
        SampleCount: 1,
        Format: FORMAT,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let images = MipImages::new(&d, case == Case::Whole);
    let (rows, bytes) = copyable_footprints(&d, 0, d.subresource_count(), 0).unwrap();
    let pixel = |z: u32, mip: u32, lane: usize| {
        let fp = rows[(6 * z + mip) as usize].footprint;
        (fp.offset as usize + fp.row_pitch as usize) / 4 + 1 + lane
    };
    let mut before = vec![pack(0x400, 0x440, 0x220); bytes as usize / 4];
    for z in 0..d.array_size() {
        for (lane, (v, _, _)) in inputs(z, case).into_iter().enumerate() {
            before[pixel(z, 0, lane)] = v;
        }
    }
    let mut after = before.clone();
    let mut expected = [GUARD; REPORT];
    let mut nan_green = Vec::new();
    for layer in 0..8 {
        let z = first + layer;
        for lane in 0..4 {
            let i = 1 + 16 * (4 * layer as usize + lane);
            expected[i..i + 4].copy_from_slice(&[256, 256, count, 1f32.to_bits()]);
            let (src, peer) = if layer < count {
                let v = inputs(z, case);
                let (word, stored, [r, g, b, ..]) = v[lane];
                let (_, other, [_, _, _, x, y, w]) = v[lane ^ 1];
                let dst = pixel(z, 5, lane);
                after[dst] = if null_exchange { stored } else { other };
                if y.is_nan() {
                    nan_green.push(dst);
                }
                if !null_store {
                    after[pixel(z, 3, lane)] = word;
                }
                ([r, g, b, 1.], [x, y, w, 1.])
            } else {
                ([0., 0., 0., 1.], [0., 0., 0., 1.])
            };
            let peer = if null_exchange { [0.; 4] } else { peer };
            for (j, v) in [src, peer, peer].into_iter().enumerate() {
                let start = i + 4 + 4 * j;
                expected[start..start + 4].copy_from_slice(&v.map(f32::to_bits));
            }
        }
    }
    let up = buffer(&before);
    let down = buffer(&vec![GUARD; after.len()]);
    let report = buffer(&[GUARD; REPORT]);
    let gpu = tracked::new(6, true, "packed array table").unwrap();
    let slot = |i: usize| gpu.cpu_base + (i + 1) * size_of::<Entry>();
    let bind = |project| unsafe {
        for (i, mip) in [0, 5, 3, 5].into_iter().enumerate() {
            let r = (!(null_store && i == 2 || null_exchange && i == 3)).then(|| images.image(mip));
            let w = if project {
                desc(&[FORMAT, 4, mip, 0])
            } else {
                desc(&[FORMAT, 5, mip, first, count, 0])
            };
            let default = case == Case::Whole || i == 0 && null_exchange;
            tracked::write_uav(slot(i), r, None, (!default).then_some(&w)).unwrap();
        }
    };
    bind(false);
    unsafe {
        tracked::write_uav(
            slot(4),
            Some(&report),
            None,
            Some(&desc(&[39, 1, 1, 0, (REPORT - 2) as u32, 0, 0, 0, 1])),
        )
        .unwrap()
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for (sub, row) in rows.iter().enumerate() {
        l.copy_texture_region(
            images.subresource(sub as u32),
            [0; 3],
            CopyLoc::Footprint(&up, row.footprint),
            None,
        )
        .unwrap();
    }
    l.barrier();
    l.set_compute_pipeline(p);
    l.set_descriptor_heaps(gpu.gpu_base, 0);
    l.compute_root.set_root_signature(rs).unwrap();
    l.compute_root.set_table(0, gpu.gpu_base).unwrap();
    l.dispatch(1, 1, 8).unwrap();
    l.barrier();
    for (sub, row) in rows.iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Footprint(&down, row.footprint),
            [0; 3],
            images.subresource(sub as u32),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    if native {
        bind(project);
        if !verified() {
            rejected(q, &l, "read_write device");
            return;
        }
        if case == Case::Range {
            unsafe {
                tracked::write_uav(
                    slot(3),
                    Some(images.image(5)),
                    None,
                    Some(&desc(&[FORMAT, 5, 5, 2, count])),
                )
                .unwrap()
            };
            rejected(q, &l, "overlapping texture mip");
            bind(false);
            descriptor::bump_desc_heap_range(slot(0), size_of::<Entry>());
            rejected(q, &l, "unverified R11G11B10_FLOAT");
            bind(false);
            let MipImages::Placed(heap, _) = &images else {
                unreachable!()
            };
            let other = Resource::new_placed_default(heap, 0, &d, "overlapping owner").unwrap();
            unsafe {
                tracked::write_uav(
                    slot(2),
                    Some(&other),
                    None,
                    Some(&desc(&[FORMAT, 5, 3, first, count])),
                )
                .unwrap()
            };
            rejected(q, &l, "overlapping placed allocations");
            bind(false);
        }
        if null_exchange {
            for words in [[FORMAT, 4, 0, 0, 0, 0], [50, 5, 0, 0, 6, 0]] {
                unsafe { tracked::write_uav(slot(3), None, None, Some(&desc(&words))).unwrap() }
                rejected(q, &l, "incompatible array UAV null");
            }
            bind(false);
        }
    }
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (i, (got, want)) in read::<REPORT>(&report)
        .into_iter()
        .zip(expected)
        .enumerate()
    {
        if f32::from_bits(want).is_nan() {
            assert!(f32::from_bits(got).is_nan(), "report {i}");
        } else {
            assert_eq!(got, want, "report {i}");
        }
    }
    let actual =
        unsafe { std::slice::from_raw_parts(down.cpu_ptr().unwrap().cast::<u32>(), after.len()) };
    // The public edge vectors allow the NaN payload to change on
    // conversion. Check its class and retain the other 21 packed bits.
    for i in nan_green {
        let green = (actual[i] >> 11) & 0x7ff;
        assert!(green > 0x7c0, "expected green NaN at word {i}");
        after[i] = (after[i] & !(0x7ff << 11)) | (green << 11);
    }
    for (sub, row) in rows.iter().enumerate() {
        for y in 0..row.num_rows {
            let a =
                (row.footprint.offset as usize + y as usize * row.footprint.row_pitch as usize) / 4;
            let b = a + row.row_size as usize / 4;
            assert_eq!(&actual[a..b], &after[a..b], "subresource {sub}, row {y}");
        }
    }
    eprintln!("R11G11B10 {case:?} first={first} count={count} passed");
}

pub(super) fn run(q: &Queue, native: bool) {
    for case in [
        Case::All,
        Case::Whole,
        Case::Range,
        Case::Single,
        Case::NullExchange,
        Case::Edges,
    ] {
        exercise(q, native, case);
    }
    if native {
        exercise(q, true, Case::Projected);
    }
}

pub(super) const CAPTURES: [&str; 5] = [
    "r11-all",
    "r11-whole",
    "r11-range",
    "r11-single",
    "r11-null",
];

pub(super) fn capture(q: &Queue, name: &str) {
    let case = match name {
        "r11-all" => Case::All,
        "r11-whole" => Case::Whole,
        "r11-range" => Case::Range,
        "r11-single" => Case::Single,
        "r11-null" => Case::NullExchange,
        _ => panic!("unknown packed capture"),
    };
    exercise(q, false, case);
}

#[test]
#[ignore = "physical packed array checks"]
fn physical() {
    qualified_physical("packed array checks", 1, run);
}
