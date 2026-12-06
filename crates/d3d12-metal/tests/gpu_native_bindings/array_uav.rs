//! One table, fixed selections, a gap and a device-coherent peer.
//! Group barriers in the public shader order the shared mip explicitly.
use super::*;
use d3d12_metal::{
    metal::{heap::Heap, resource::allocation_info},
    types::HeapDesc,
};
use descriptor::resource_heap as tracked;

#[path = "array_uav/r11.rs"]
mod r11;
#[path = "array_uav/replay.rs"]
mod replay;
#[path = "array_uav/rg8.rs"]
mod rg8;

const SHADER: &[u8] = include_bytes!("../fixtures/array_uav.cs.dxil");
const WORDS: usize = 2 + 3 * 8 * 8;
const ROW: usize = 64;
const IMAGE: usize = 8 * ROW;
const STORAGE: usize = 8 * IMAGE;

// Exercise the same logical mip chain as views of one placed array and
// as whole single-mip parents. Preserve the original subresource order.
enum MipImages {
    Placed(Arc<Heap>, Box<Resource>),
    Whole(Vec<Resource>),
}

impl MipImages {
    fn new(d: &ResourceDesc, whole: bool) -> Self {
        let hp = HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        };
        if whole {
            return Self::Whole(
                (0..d.mip_levels())
                    .map(|mip| {
                        let single = ResourceDesc {
                            Width: (d.Width >> mip).max(1),
                            Height: (d.Height >> mip).max(1),
                            MipLevels: 1,
                            ..*d
                        };
                        Resource::new_committed_default(&single, &hp, "whole array").unwrap()
                    })
                    .collect(),
            );
        }
        let heap = Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: allocation_info(d).unwrap().0,
                    Properties: hp,
                    ..Default::default()
                },
                "array placement",
            )
            .unwrap(),
        );
        let image = Resource::new_placed_default(&heap, 0, d, "array mips").unwrap();
        Self::Placed(heap, Box::new(image))
    }

    fn image(&self, mip: u32) -> &Resource {
        match self {
            Self::Placed(_, r) => r,
            Self::Whole(levels) => &levels[mip as usize],
        }
    }

    fn subresource(&self, sub: u32) -> CopyLoc<'_> {
        match self {
            Self::Placed(_, r) => CopyLoc::Subresource(r, sub),
            Self::Whole(levels) => {
                let mips = levels.len() as u32;
                CopyLoc::Subresource(self.image(sub % mips), sub / mips)
            }
        }
    }
}

fn pixel(layer: usize, mip: usize, x: usize, y: usize) -> [u32; 4] {
    let base = 1 + 400 * layer + 32 * mip + 16 * y + x;
    std::array::from_fn(|c| (base + c * 64) as u32)
}

fn put_pixel(words: &mut [u32], sub: usize, x: usize, y: usize, rgba: [u32; 4]) {
    // Every input, sum and output is a positive integer exactly representable
    // in binary16. Shift the exponent bias and keep the ten fraction bits.
    let [r, g, b, a] = rgba.map(|v| {
        assert!((1..=2048).contains(&v));
        ((v as f32).to_bits() >> 13) - (112 << 10)
    });
    let i = sub * IMAGE + y * ROW + 2 * x;
    words[i..i + 2].copy_from_slice(&[r | g << 16, b | a << 16]);
}

fn oracle(layers: usize, shared: bool, null: bool) -> (Vec<u32>, Vec<u32>, [u32; WORDS]) {
    let mut before = vec![GUARD; STORAGE];
    for sub in 0..4 * layers {
        let mip = sub % 4;
        for y in 0..8 >> mip {
            for x in 0..16 >> mip {
                put_pixel(&mut before, sub, x, y, pixel(sub / 4, mip, x, y));
            }
        }
    }
    let mut after = before.clone();
    let mut report = [GUARD; WORDS];
    for z in 0..3 {
        for y in 0..2 {
            for x in 0..4 {
                let stored = |x| {
                    let v = pixel(z, 0, x, y);
                    std::array::from_fn(|c| v[c] + c as u32 + 1)
                };
                let (input, peer) = if z < layers {
                    let sub = z * 4;
                    let peer = if shared {
                        stored(3 - x)
                    } else {
                        pixel(z, 2, 3 - x, y)
                    };
                    put_pixel(&mut after, sub + 1, x, y, stored(x));
                    put_pixel(
                        &mut after,
                        sub + if shared { 1 } else { 2 },
                        x,
                        y,
                        peer.map(|v| v + 10),
                    );
                    if !null && y == 0 && x < 2 {
                        put_pixel(&mut after, sub + 3, x, y, peer.map(|v| v + 20));
                    }
                    (pixel(z, 0, x, y)[0], peer)
                } else {
                    (0, [0; 4])
                };
                let i = 1 + (8 * z + 4 * y + x) * 8;
                report[i..i + 4].copy_from_slice(&[16, 8, layers as u32, (input as f32).to_bits()]);
                report[i + 4..i + 8].copy_from_slice(&peer.map(|v| (v as f32).to_bits()));
            }
        }
    }
    (before, after, report)
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Matching,
    Projected,
    Discard,
    Hole,
    Failed,
    Untracked,
    ReplaceNull,
    NullGap,
    ReplaceGap,
    HoleGap,
    FailedGap,
}

fn exercise(q: &Queue, layers: usize, shared: bool, null: bool, case: Case) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 6, 1)])],
        vec![],
    );
    let pso = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "array UAVs").unwrap());
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 8,
        DepthOrArraySize: layers as u16,
        MipLevels: 4,
        SampleCount: 1,
        Format: 10,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "array storage",
        )
        .unwrap(),
    );
    let texture = Resource::new_placed_default(&heap, 0, &d, "mip chain").unwrap();
    let (before, after, expected) = oracle(layers, shared, null);
    let upload = buffer(&before);
    let down = buffer(&[GUARD; STORAGE]);
    let out = buffer(&[GUARD; WORDS]);
    let gpu = tracked::new(7, true, "volatile UAVs").unwrap();
    let cpu = tracked::new(1, false, "staging").unwrap();
    let slot = |i: usize| gpu.cpu_base + (1 + i) * size_of::<Entry>();
    let set = |i, r: Option<&Resource>, words: Option<&[u32]>| unsafe {
        tracked::write_uav(cpu.cpu_base, r, None, words.map(desc).as_ref()).unwrap();
        tracked::copy(slot(i), cpu.cpu_base, 1);
    };
    let exchange = if shared { 1 } else { 2 };
    let bind = |array| {
        for (i, mip) in [0, exchange, 1, exchange, 3].into_iter().enumerate() {
            if i == 4 && case == Case::Hole || i == 1 && case == Case::HoleGap {
                continue;
            }
            let gap = i == 1 && matches!(case, Case::NullGap | Case::ReplaceGap);
            let r = (!gap && (i != 4 || !null)).then_some(&texture);
            let fmt = if r.is_some() { 10 } else { 28 };
            if array {
                set(i, r, Some(&[fmt, 5, mip, 0, layers as u32, 0]));
            } else if i == 0 {
                set(i, r, None);
            } else {
                set(i, r, Some(&[fmt, 4, if r.is_some() { mip } else { 0 }, 0]));
            }
        }
    };
    bind(!matches!(
        case,
        Case::Discard | Case::Hole | Case::Failed | Case::Untracked
    ));
    if matches!(case, Case::Failed | Case::FailedGap) {
        let i = if case == Case::Failed { 4 } else { 1 };
        let bad = desc(&[28, 4]);
        assert!(unsafe { tracked::write_uav(slot(i), None, Some((&out, 0)), Some(&bad)) }.is_err());
    }
    if case == Case::Untracked {
        descriptor::bump_desc_heap_range(slot(1), 24);
    }
    set(
        5,
        Some(&out),
        Some(&[39, 1, 1, 0, (WORDS - 2) as u32, 0, 0, 0, 1]),
    );
    let fp = |sub: u32| PlacedFootprint {
        offset: u64::from(sub) * (4 * IMAGE) as u64,
        format: 10,
        ..footprint(16 >> (sub % 4), 8 >> (sub % 4))
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |indirect: Option<&Resource>| {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        for sub in 0..d.subresource_count() {
            l.copy_texture_region(
                CopyLoc::Subresource(&texture, sub),
                [0; 3],
                CopyLoc::Footprint(&upload, fp(sub)),
                None,
            )
            .unwrap();
        }
        l.barrier();
        l.set_compute_pipeline(pso.clone());
        l.set_descriptor_heaps(gpu.gpu_base, 0);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_table(0, gpu.gpu_base).unwrap();
        if let Some(args) = indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 1, 3).unwrap();
        }
        l.barrier();
        for sub in 0..d.subresource_count() {
            l.copy_texture_region(
                CopyLoc::Footprint(&down, fp(sub)),
                [0; 3],
                CopyLoc::Subresource(&texture, sub),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    };
    let verify = || {
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(read::<WORDS>(&out), expected);
        let got = read::<STORAGE>(&down);
        for sub in 0..4 * layers {
            for y in 0..8 >> (sub % 4) {
                let start = sub * IMAGE + y * ROW;
                let row = start..start + (32 >> (sub % 4));
                assert_eq!(got[row.clone()], after[row], "subresource {sub}, row {y}");
            }
        }
    };
    let mut l = record(None);
    if matches!(
        case,
        Case::Discard
            | Case::Hole
            | Case::Failed
            | Case::Untracked
            | Case::HoleGap
            | Case::FailedGap
    ) {
        // Exercise capture planning. Never submit the mismatched reference.
        l.begin(&alloc).unwrap();
        l.close().unwrap();
        return;
    }
    if case == Case::ReplaceNull {
        // Same zero entry, different original D3D description. The live
        // matching dispatch remains valid but the recording must fail.
        set(4, None, Some(&[10, 5, 0, 0, 1, 0]));
    }
    if case == Case::ReplaceGap {
        set(1, None, Some(&[10, 5, 0, 0, 1, 0]));
    }
    if matches!(
        case,
        Case::Matching | Case::ReplaceNull | Case::NullGap | Case::ReplaceGap
    ) {
        q.try_submit(&[&l.cb]).unwrap();
        verify();
        return;
    }
    assert_eq!(pso.shader.producer, ShaderProducer::NativeDxil);
    assert_eq!(layers, 1);
    bind(false); // change every texture shape after Close
    if shared && null {
        // A third (ordinary load) use disqualifies mixed scopes even on
        // the very same ID. A distinct array view also conflicts.
        set(0, Some(&texture), Some(&[10, 4, 1]));
        rejected(q, &l, "overlapping texture mip");
        bind(false);
        set(3, Some(&texture), Some(&[10, 5, 1, 0, 1]));
        rejected(q, &l, "overlapping texture mip");
        set(3, Some(&texture), Some(&[10, 4, 1, 1]));
        rejected(q, &l, "unsupported UAV plane");
        bind(false);
        descriptor::bump_desc_heap_range(slot(0), 24);
        rejected(q, &l, "incompatible live view");
        bind(false);
        set(4, None, Some(&[42, 4]));
        rejected(q, &l, "incompatible array UAV null");
        bind(false);
        descriptor::bump_desc_heap_range(slot(4), 24);
        rejected(q, &l, "missing explicit array UAV null");
        bind(false);
        let other = Resource::new_placed_default(&heap, 0, &d, "overlapping placement").unwrap();
        set(2, Some(&other), Some(&[10, 4, 1]));
        rejected(q, &l, "overlap");
        other.retire_native_access();
        rejected(q, &l, "released before submission");
        drop(other);
        bind(false);
        assert!(q
            .try_submit(&[&l.cb, &l.cb])
            .unwrap_err()
            .contains("repeated"));
        assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);
        assert_eq!(read::<STORAGE>(&down), [GUARD; STORAGE]);
        // Restore an ordinary table on retry, even after private publication.
        bind(true);
        q.try_submit(&[&l.cb]).unwrap();
        verify();
        write(&out, &[GUARD; WORDS]);
        write(&down, &[GUARD; STORAGE]);
        let args = buffer(&[1, 1, 3]);
        let indirect = record(Some(&args));
        bind(false);
        rejected(q, &indirect, "incompatible live view");
        l = record(None);
    }
    let entries = || unsafe { (slot(0) as *const [Entry; 6]).read_unaligned() };
    let original = entries();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&l.cb]);
    q.flush_timeline();
    let unchanged = entries() == original;
    drop((l, gpu, cpu, texture, heap));
    gate.signal_cpu(1);
    accepted.unwrap();
    assert!(unchanged);
    verify();
}

pub(super) fn run(q: &Queue, native: bool) {
    for shared in [false, true] {
        for null in [false, true] {
            exercise(q, 1, shared, null, Case::Matching);
            if native {
                exercise(q, 1, shared, null, Case::Projected);
            }
        }
    }
    exercise(q, 2, false, false, Case::Matching);
    if native || super::packed::verified() {
        rg8::run(q, native);
        r11::run(q, native);
    } else {
        eprintln!("Skipping additional array reference dispatches on an unqualified device");
    }
}

// Keep the residency proof independent of the reference converter's
// treatment of typed null writes. Every descriptor here names a real
// placed texture, including the cases with repeated mip bindings.
#[test]
#[ignore = "placed texture readback with a native or reference Metal 4 pipeline"]
fn placed_nonnull() {
    let q = Queue::new(ListType::Direct, "placed array UAVs").unwrap();
    for layers in [1, 2] {
        for shared in [false, true] {
            exercise(&q, layers, shared, false, Case::Matching);
        }
    }
}

#[test]
#[ignore = "focused physical check with the native or reference compiler"]
fn physical() {
    let q = Queue::new(ListType::Direct, "array UAV checks").unwrap();
    run(&q, env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc"));
}

fn qualified_physical(label: &str, libraries: u64, run: fn(&Queue, bool)) {
    let q = Queue::new(ListType::Direct, label).unwrap();
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    if !native {
        assert!(
            super::packed::verified(),
            "reference dispatch requires the qualified device"
        );
        return run(&q, false);
    }
    let cache = d3d12_metal::metal::pipeline::pso_cache().unwrap();
    let cached = env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only");
    // Instrumented PSOs cannot supply a reusable Metal archive.
    let instrumented = env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1");
    if cached && !instrumented {
        dxil_metal::pso_cache::run_archive_only(|| run(&q, true));
        assert_eq!(cache.stats().compiles, 0);
        assert!(cache.stats().archive_hits >= libraries);
    } else {
        run(&q, true);
        if !instrumented {
            cache.flush().unwrap();
        }
    }
    if cached {
        let stats = ShaderPipeline::global().unwrap().stats();
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= libraries);
        eprintln!("{} shader disk hits, zero conversions", stats.disk_hits);
    }
    eprintln!("{:?}", cache.stats());
    converters::assert_no_converters();
}
