//! Matching RG8 arrays and the one-layer interpretation use the same
//! public kernel. Compare decoded channel bits and every stored texel.
use super::*;

const FLOAT: &[u8] = include_bytes!("../../fixtures/rg8_array_float.cs.dxil");
const UNORM: &[u8] = include_bytes!("../../fixtures/rg8_array_unorm.cs.dxil");
const RG8: u32 = 49;
const MAX_WORDS: usize = 4 * 4 * IMAGE;
const REPORT: usize = 2 + 4 * 2 * 4 * 16;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Single,
    Projected,
    Whole,
    Subrange,
}

impl Shape {
    fn layers(self) -> (u32, u32, u32) {
        // Allocation, first selected slice, visible slice count.
        match self {
            Self::Single | Self::Projected => (1, 0, 1),
            Self::Whole => (2, 0, 2),
            Self::Subrange => (4, 1, 2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Peer {
    Shared,
    Separate,
    Null,
}

fn code(z: usize, mip: usize, x: usize, y: usize) -> [u8; 2] {
    let i = (57 * z + 21 * mip + 16 * y + x) as u8;
    [i, 255 - i.rotate_left(3)]
}

fn put(dst: &mut [u32], z: usize, mip: usize, x: usize, y: usize, v: [u8; 2]) {
    let i = (z * 4 + mip) * IMAGE + y * ROW + x / 2;
    let shift = (x % 2) * 16;
    dst[i] = (dst[i] & !(0xffff << shift)) | (u32::from(u16::from_le_bytes(v)) << shift);
}

fn oracle(shape: Shape, peer: Peer, null_store: bool) -> (Vec<u32>, Vec<u32>, [u32; REPORT]) {
    let (layers, first, count) = shape.layers();
    let mut before = vec![GUARD; MAX_WORDS];
    for z in 0..layers as usize {
        for mip in 0..4 {
            for y in 0..8 >> mip {
                for x in 0..16 >> mip {
                    put(&mut before, z, mip, x, y, code(z, mip, x, y));
                }
            }
        }
    }
    let mut after = before.clone();
    let mut report = [GUARD; REPORT];
    let decoded = |[r, g]: [u8; 2]| [r as f32 / 255., g as f32 / 255., 0., 1.].map(f32::to_bits);
    for layer in 0..4 {
        let z = first as usize + layer;
        for y in 0..2 {
            for x in 0..4 {
                let stored = |x| [code(z, 0, x, y)[1], if x & 1 == 0 { 64 } else { 0 }];
                let (mut input, mut other, mut reload) = ([0; 2], [0; 2], [0; 2]);
                if layer < count as usize {
                    input = code(z, 0, x, y);
                    put(&mut after, z, 1, x, y, stored(x));
                    if peer != Peer::Null {
                        let mip = if peer == Peer::Shared { 1 } else { 2 };
                        other = if mip == 1 {
                            stored(3 - x)
                        } else {
                            code(z, mip, 3 - x, y)
                        };
                        reload = [other[1], if y == 1 { 255 } else { other[0] }];
                        put(&mut after, z, mip, x, y, reload);
                    }
                    if !null_store && y == 0 && x < 2 {
                        put(&mut after, z, 3, x, y, [reload[1], input[0]]);
                    }
                }
                let i = 1 + 16 * (8 * layer + 4 * y + x);
                report[i..i + 4].copy_from_slice(&[16, 8, count, 1f32.to_bits()]);
                report[i + 4..i + 8].copy_from_slice(&decoded(input));
                // Out-of-range RG8 loads retain the missing alpha default.
                // A null descriptor returns zero even in that channel.
                let load = |v| {
                    if peer == Peer::Null {
                        [0; 4]
                    } else {
                        decoded(v)
                    }
                };
                report[i + 8..i + 12].copy_from_slice(&load(other));
                report[i + 12..i + 16].copy_from_slice(&load(reload));
            }
        }
    }
    (before, after, report)
}

fn exercise(q: &Queue, native: bool, shader: &[u8], shape: Shape, peer: Peer, null_store: bool) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 6, 1)])],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "RG8 array").unwrap());
    assert_eq!(
        p.shader.producer,
        if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        }
    );
    let (layers, first, count) = shape.layers();
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 8,
        DepthOrArraySize: layers as u16,
        MipLevels: 4,
        SampleCount: 1,
        Format: RG8,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let hp = HeapProperties {
        Type: heap_type::DEFAULT,
        ..Default::default()
    };
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: hp,
                ..Default::default()
            },
            "array placement",
        )
        .unwrap(),
    );
    let image = if shape == Shape::Whole {
        Resource::new_committed_default(&d, &hp, "whole array").unwrap()
    } else {
        Resource::new_placed_default(&heap, 0, &d, "RG8 mips").unwrap()
    };
    let (before, after, expected) = oracle(shape, peer, null_store);
    let upload = buffer(&before);
    let down = buffer(&[GUARD; MAX_WORDS]);
    let report = buffer(&[GUARD; REPORT]);
    let gpu = tracked::new(7, true, "volatile array views").unwrap();
    let cpu = tracked::new(1, false, "late array staging").unwrap();
    let slot = |i: usize| gpu.cpu_base + (1 + i) * size_of::<Entry>();
    let set = |i, r: Option<&Resource>, words: Option<&[u32]>| unsafe {
        tracked::write_uav(cpu.cpu_base, r, None, words.map(desc).as_ref()).unwrap();
        tracked::copy(slot(i), cpu.cpu_base, 1);
    };
    let bind = |project| {
        let exchange = if peer == Peer::Shared { 1 } else { 2 };
        for (i, mip) in [0, exchange, 1, exchange, 3].into_iter().enumerate() {
            let null = i == 4 && null_store || i == 3 && peer == Peer::Null;
            let r = (!null).then_some(&image);
            if i == 0 && (project || shape == Shape::Whole) {
                set(i, r, None);
            } else if project && !(null && i == 3) {
                set(i, r, Some(&[RG8, 4, mip, 0]));
            } else {
                set(i, r, Some(&[RG8, 5, mip, first, count, 0]));
            }
        }
    };
    bind(false);
    set(
        5,
        Some(&report),
        Some(&[39, 1, 1, 0, (REPORT - 2) as u32, 0, 0, 0, 1]),
    );
    let fp = |sub: u32| PlacedFootprint {
        offset: u64::from(sub) * (4 * IMAGE) as u64,
        format: RG8,
        ..footprint(16 >> (sub % 4), 8 >> (sub % 4))
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for sub in 0..d.subresource_count() {
        l.copy_texture_region(
            CopyLoc::Subresource(&image, sub),
            [0; 3],
            CopyLoc::Footprint(&upload, fp(sub)),
            None,
        )
        .unwrap();
    }
    l.barrier();
    l.set_compute_pipeline(p);
    l.set_descriptor_heaps(gpu.gpu_base, 0);
    l.compute_root.set_root_signature(rs).unwrap();
    l.compute_root.set_table(0, gpu.gpu_base).unwrap();
    l.dispatch(1, 1, 4).unwrap();
    l.barrier();
    for sub in 0..d.subresource_count() {
        l.copy_texture_region(
            CopyLoc::Footprint(&down, fp(sub)),
            [0; 3],
            CopyLoc::Subresource(&image, sub),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    let project = shape == Shape::Projected;
    if native {
        bind(project);
        if !super::super::packed::verified() {
            rejected(q, &l, "read_write device");
            return;
        }
        if shape == Shape::Subrange && peer == Peer::Shared {
            // Half the selected slices overlap, but the view is different.
            set(3, Some(&image), Some(&[RG8, 5, 1, 2, 2]));
            rejected(q, &l, "overlapping texture mip");
            bind(project);
            descriptor::bump_desc_heap_range(slot(0), 24);
            rejected(q, &l, "unverified R8G8_UNORM");
            bind(project);
            set(2, Some(&image), Some(&[RG8, 5, 1, first, count, 1]));
            rejected(q, &l, "unsupported UAV plane");
            bind(project);
            assert_eq!(read::<REPORT>(&report), [GUARD; REPORT]);
            assert_eq!(read::<MAX_WORDS>(&down), [GUARD; MAX_WORDS]);
        }
    }
    if native {
        let entries = || unsafe { (slot(0) as *const [Entry; 6]).read_unaligned() };
        let original = entries();
        let gate = Fence::new(0).unwrap();
        q.wait(&gate, 1);
        let accepted = q.try_submit(&[&l.cb]);
        q.flush_timeline();
        let unchanged = entries() == original;
        drop((l, gpu, cpu, image, heap));
        gate.signal_cpu(1);
        accepted.unwrap();
        assert!(unchanged);
    } else {
        q.try_submit(&[&l.cb]).unwrap();
    }
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (i, (got, want)) in read::<REPORT>(&report)
        .into_iter()
        .zip(expected)
        .enumerate()
    {
        assert_eq!(got, want, "{shape:?} {peer:?} report word {i}");
    }
    let got = read::<MAX_WORDS>(&down);
    for sub in 0..4 * layers as usize {
        for y in 0..8 >> (sub % 4) {
            let start = sub * IMAGE + y * ROW;
            let row = start..start + (8 >> (sub % 4));
            assert_eq!(
                got[row.clone()],
                after[row],
                "{shape:?} {peer:?} subresource {sub}, row {y}"
            );
        }
    }
    eprintln!(
        "RG8 {} {shape:?} {peer:?} null_store={null_store} passed",
        if shader == FLOAT { "float" } else { "unorm" }
    );
}

pub(super) fn run(q: &Queue, native: bool) {
    for shader in [FLOAT, UNORM] {
        for shape in [
            Shape::Single,
            Shape::Whole,
            Shape::Subrange,
            Shape::Projected,
        ] {
            if !native && shape == Shape::Projected {
                continue;
            }
            exercise(q, native, shader, shape, Peer::Shared, false);
            exercise(q, native, shader, shape, Peer::Separate, true);
            exercise(q, native, shader, shape, Peer::Null, false);
        }
    }
}

#[test]
#[ignore = "focused RG8 array check with native or reference Metal libraries"]
fn physical() {
    let q = Queue::new(ListType::Direct, "RG8 array checks").unwrap();
    run(&q, env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc"));
}
