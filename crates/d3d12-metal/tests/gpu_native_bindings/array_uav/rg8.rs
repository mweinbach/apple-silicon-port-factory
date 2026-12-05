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
    Adjacent,
    Null,
}

impl Peer {
    fn view(self, shape: Shape) -> (u32, u32, u32) {
        let (_, first, count) = shape.layers();
        match self {
            Self::Shared => (1, first, count),
            Self::Separate | Self::Null => (2, first, count),
            Self::Adjacent => {
                assert_eq!(shape, Shape::Subrange);
                (1, first + count, 1)
            }
        }
    }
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
    let (other_mip, other_first, other_count) = peer.view(shape);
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
                    if peer != Peer::Null && layer < other_count as usize {
                        let slice = other_first as usize + layer;
                        let mip = other_mip as usize;
                        other = if peer == Peer::Shared {
                            stored(3 - x)
                        } else {
                            code(slice, mip, 3 - x, y)
                        };
                        reload = [other[1], if y == 1 { 255 } else { other[0] }];
                        put(&mut after, slice, mip, x, y, reload);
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

struct Table {
    gpu: DescriptorHeap,
    cpu: DescriptorHeap,
}

impl Table {
    fn slot(&self, i: usize) -> usize {
        self.gpu.cpu_base + (1 + i) * size_of::<Entry>()
    }

    fn set(&self, i: usize, r: Option<&Resource>, words: Option<&[u32]>) {
        unsafe {
            tracked::write_uav(self.cpu.cpu_base, r, None, words.map(desc).as_ref()).unwrap();
            tracked::copy(self.slot(i), self.cpu.cpu_base, 1);
        }
    }

    fn reject_edits(&self, q: &Queue, l: &CommandList, image: &Resource, heap: &Arc<Heap>) {
        let (_, first, count) = Shape::Subrange.layers();
        let d = image.desc;
        let saved = tracked::new(6, false, "valid array descriptors").unwrap();
        unsafe { tracked::copy(saved.cpu_base, self.slot(0), 6) };
        let restore = || unsafe { tracked::copy(self.slot(0), saved.cpu_base, 6) };
        // Keep the command list closed throughout. Rejected writes,
        // including copies of failed creations, must be repairable.
        let reject = |i, r: Option<&Resource>, words: &[u32], reason: &str| {
            self.set(i, r, Some(words));
            rejected(q, l, reason);
            restore();
        };
        let mip = [RG8, 5, 1, first, count];
        let source = Some(image);
        // Partial overlap, then a third ordinary load on the exact ID.
        reject(3, source, &[RG8, 5, 1, 2, 2], "overlapping texture mip");
        reject(0, source, &mip, "overlapping texture mip");
        // Simulate a direct byte edit that leaves the tracked write stale.
        // The copied entry itself is live and valid. Its provenance differs.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.slot(3) as *const Entry,
                self.slot(0) as *mut Entry,
                1,
            );
        }
        rejected(q, l, "bytes disagree with the recorded write");
        restore();
        descriptor::bump_desc_heap_range(self.slot(0), size_of::<Entry>());
        rejected(q, l, "unverified R8G8_UNORM");
        restore();
        reject(
            2,
            source,
            &[RG8, 5, 1, first, count, 1],
            "unsupported UAV plane",
        );
        reject(2, source, &[0, 5, 1, first, count], "unverified R8G8_UNORM");
        for words in [
            [RG8, 5, 4, 0, 1],
            [RG8, 5, 1, 0, 0],
            [RG8, 5, 1, 3, 2],
            [RG8, 5, 1, u32::MAX, 2],
        ] {
            unsafe {
                let e = tracked::write_uav(self.cpu.cpu_base, source, None, Some(&desc(&words)))
                    .unwrap_err();
                assert!(e.contains("outside the resource"), "{e}");
                tracked::copy(self.slot(3), self.cpu.cpu_base, 1);
            }
            rejected(q, l, "descriptor creation failed");
            restore();
        }
        for words in [
            [RG8, 4, 0, 0, 0, 0],
            [50, 5, 0, 0, 1, 0],
            [RG8, 5, 0, 0, 1, 1],
        ] {
            reject(3, None, &words, "incompatible array UAV null");
        }
        self.set(3, None, Some(&mip));
        descriptor::bump_desc_heap_range(self.slot(3), size_of::<Entry>());
        rejected(q, l, "missing explicit array UAV null");
        restore();

        for (storage, view, flags, reason) in [
            (48, RG8, d.Flags, "unverified R8G8_UNORM"),
            (50, 50, d.Flags, "incompatible numeric format"),
            (35, 35, d.Flags, "unverified R16G16_UNORM"),
            (RG8, RG8, 0, "not a writable single-mip UAV"),
        ] {
            let other = Resource::new_committed_default(
                &ResourceDesc {
                    Format: storage,
                    Flags: flags,
                    ..d
                },
                &heap.desc.Properties,
                "ineligible array",
            )
            .unwrap();
            reject(0, Some(&other), &[view, 5, 0, first, count], reason);
        }
        let other = Resource::new_placed_default(heap, 0, &d, "overlapping owner").unwrap();
        self.set(0, Some(&other), Some(&[RG8, 5, 0, first, count]));
        rejected(q, l, "overlapping placed allocations");
        other.retire_native_access();
        rejected(q, l, "released before submission");
        drop(other);
        restore();
    }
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
    // A single-mip default view can be the parent itself. Exercise this
    // for every access, including the shared writable view.
    let whole = shape == Shape::Whole;
    let images: Vec<_> = if whole {
        (0..4)
            .map(|mip| {
                let single = ResourceDesc {
                    Width: d.Width >> mip,
                    Height: d.Height >> mip,
                    MipLevels: 1,
                    ..d
                };
                Resource::new_committed_default(&single, &hp, "whole array").unwrap()
            })
            .collect()
    } else {
        vec![Resource::new_placed_default(&heap, 0, &d, "RG8 mips").unwrap()]
    };
    let image = |mip: u32| &images[if whole { mip as usize } else { 0 }];
    let subresource =
        |sub: u32| CopyLoc::Subresource(image(sub % 4), if whole { sub / 4 } else { sub });
    let (before, after, expected) = oracle(shape, peer, null_store);
    let upload = buffer(&before);
    let down = buffer(&[GUARD; MAX_WORDS]);
    let report = buffer(&[GUARD; REPORT]);
    let table = Table {
        gpu: tracked::new(7, true, "volatile array views").unwrap(),
        cpu: tracked::new(1, false, "late array staging").unwrap(),
    };
    let bind = |project| {
        let (exchange, peer_first, peer_count) = peer.view(shape);
        for (i, mip) in [0, exchange, 1, exchange, 3].into_iter().enumerate() {
            let null = i == 4 && null_store || i == 3 && peer == Peer::Null;
            let r = (!null).then(|| image(mip));
            if (whole && !null) || (i == 0 && project) {
                table.set(i, r, None);
            } else if project && !(null && i == 3) {
                table.set(i, r, Some(&[RG8, 4, mip, 0]));
            } else if i == 3 {
                table.set(i, r, Some(&[RG8, 5, mip, peer_first, peer_count, 0]));
            } else {
                table.set(i, r, Some(&[RG8, 5, mip, first, count, 0]));
            }
        }
    };
    bind(false);
    table.set(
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
            subresource(sub),
            [0; 3],
            CopyLoc::Footprint(&upload, fp(sub)),
            None,
        )
        .unwrap();
    }
    l.barrier();
    l.set_compute_pipeline(p.clone());
    l.set_descriptor_heaps(table.gpu.gpu_base, 0);
    l.compute_root.set_root_signature(rs.clone()).unwrap();
    l.compute_root.set_table(0, table.gpu.gpu_base).unwrap();
    l.dispatch(1, 1, 4).unwrap();
    l.barrier();
    for sub in 0..d.subresource_count() {
        l.copy_texture_region(
            CopyLoc::Footprint(&down, fp(sub)),
            [0; 3],
            subresource(sub),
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
        if project && peer == Peer::Shared {
            // A matching array at the same mip and a projected sibling
            // are distinct publications even though they alias one owner.
            table.set(3, Some(image(1)), Some(&[RG8, 5, 1, 0, 1]));
            rejected(q, &l, "overlapping texture mip");
            bind(project);
        }
        if shape == Shape::Subrange && peer == Peer::Shared {
            table.reject_edits(q, &l, image(1), &heap);
            // Matching array dimensions alone do not qualify ExecuteIndirect.
            let args = buffer(&[1, 1, 4]);
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            let mut indirect = CommandList::new(ListType::Direct).unwrap();
            indirect.begin(&alloc).unwrap();
            indirect.set_compute_pipeline(p);
            indirect.set_descriptor_heaps(table.gpu.gpu_base, 0);
            indirect.compute_root.set_root_signature(rs).unwrap();
            indirect
                .compute_root
                .set_table(0, table.gpu.gpu_base)
                .unwrap();
            indirect
                .execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
            indirect.close().unwrap();
            rejected(q, &indirect, "unverified R8G8_UNORM");
            assert_eq!(read::<REPORT>(&report), [GUARD; REPORT]);
            assert_eq!(read::<MAX_WORDS>(&down), [GUARD; MAX_WORDS]);
        }
        let entries = || unsafe { (table.slot(0) as *const [Entry; 6]).read_unaligned() };
        let original = entries();
        let gate = Fence::new(0).unwrap();
        q.wait(&gate, 1);
        let accepted = q.try_submit(&[&l.cb]);
        q.flush_timeline();
        let unchanged = entries() == original;
        drop((l, table, images, heap));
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
    assert!(
        native || super::super::packed::verified(),
        "RG8 reference dispatch requires the qualified device"
    );
    for shader in [FLOAT, UNORM] {
        exercise(q, native, shader, Shape::Subrange, Peer::Adjacent, false);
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

pub(super) const CAPTURES: [&str; 4] = ["rg8-single", "rg8-range", "rg8-null", "rg8-whole"];

pub(super) fn capture(q: &Queue, name: &str) {
    match name {
        "rg8-single" => exercise(q, false, FLOAT, Shape::Single, Peer::Shared, true),
        "rg8-range" => exercise(q, false, UNORM, Shape::Subrange, Peer::Shared, true),
        "rg8-null" => exercise(q, false, UNORM, Shape::Subrange, Peer::Null, false),
        "rg8-whole" => exercise(q, false, FLOAT, Shape::Whole, Peer::Shared, false),
        _ => panic!("unknown RG8 capture"),
    }
}

#[test]
#[ignore = "focused RG8 array check with native or reference Metal libraries"]
fn physical() {
    let q = Queue::new(ListType::Direct, "RG8 array checks").unwrap();
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    if !native {
        return run(&q, false);
    }
    let cache = d3d12_metal::metal::pipeline::pso_cache().unwrap();
    let cached = env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only");
    // Instrumented PSOs cannot supply a reusable Metal archive.
    let instrumented = env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1");
    if cached && !instrumented {
        dxil_metal::pso_cache::run_archive_only(|| run(&q, true));
        assert_eq!(cache.stats().compiles, 0);
        assert!(cache.stats().archive_hits >= 2);
    } else {
        run(&q, true);
        if !instrumented {
            cache.flush().unwrap();
        }
    }
    if cached {
        let stats = ShaderPipeline::global().unwrap().stats();
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= 2);
        eprintln!("{} shader disk hits, zero conversions", stats.disk_hits);
    }
    eprintln!("{:?}", cache.stats());
    converters::assert_no_converters();
}
