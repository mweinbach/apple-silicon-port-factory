//! Real placed backing, volatile descriptors, repeated reads, and the same
//! requested clear with or without a matching D3D alias barrier.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::{Barrier, TargetView},
        heap::Heap,
        resource::allocation_info,
    },
    types::HeapDesc,
};
use std::sync::atomic::{AtomicUsize, Ordering};

const TEST: &str = "packed_filter::color_order::placed_color_clear";
const SRV: [u32; 6] = [26, 4, ID, 0, 0, 1];
const OLD: [f32; 4] = [4., 1., 2., 1.];
const NEW: [f32; 4] = [1., 2., 4., 1.];
const OTHER: u32 = 0x781e_03c0;
const WORD: u32 = (15 << 6) | (16 << 17) | (17 << 27);
const WIDTH: usize = 29;
const HEIGHT: usize = 19;
const PITCH: usize = 64;
const SIZE: usize = PITCH * HEIGHT + 4;
const OVERLAP: &str = "overlapping placed allocations without a matching aliasing barrier";

struct Warnings;
static WARNINGS: AtomicUsize = AtomicUsize::new(0);
impl log::Log for Warnings {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let text = r.args().to_string();
            eprintln!("{text}");
            if text.contains("compatibility placed color clear") {
                assert!(text.contains("possible SRV read t2 space 0"));
                WARNINGS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    fn flush(&self) {}
}

fn placed(heap: &Arc<Heap>, width: u32, height: u32) -> Box<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: 26,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    assert_eq!(allocation_info(&desc).unwrap().0, 65536);
    Box::new(Resource::new_placed_default(heap, 0, &desc, "ordered packed color").unwrap())
}

fn transition(r: &Resource, from: u32, to: u32) -> Barrier {
    Barrier::Transition(r as *const _ as usize, from, to)
}

fn clear(l: &mut CommandList, r: &Resource, value: [f32; 4]) {
    let v = TargetView::rtv(r, Some(&[26, 4, 0, 0, 0, 0])).unwrap();
    unsafe { l.clear_rtv(&v, value, &[]).unwrap() }
}

fn begin(p: &Probe) -> CommandList {
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&p.alloc).unwrap();
    l.set_compute_pipeline(p.pso.clone());
    l.set_descriptor_heaps(p.images.gpu_base, p.samplers.gpu_base);
    l.compute_root.set_root_signature(p.rs.clone()).unwrap();
    l.compute_root.set_table(1, p.images.gpu_base).unwrap();
    l.compute_root.set_table(2, p.samplers.gpu_base).unwrap();
    l
}

fn sample(l: &mut CommandList, p: &Probe, i: u64) {
    l.compute_root
        .set_descriptor(0, p.output.gpu_va + i * 48)
        .unwrap();
    l.dispatch(1, 1, 1).unwrap();
}

fn copy(l: &mut CommandList, src: &Resource, dst: &Resource) {
    l.barrier_list(&[transition(src, 4, 0x800)]);
    let fp = PlacedFootprint {
        format: 26,
        row_pitch: (4 * PITCH) as u32,
        ..footprint(WIDTH as u32, HEIGHT as u32)
    };
    l.copy_texture_region(
        CopyLoc::Footprint(dst, fp),
        [0; 3],
        CopyLoc::Subresource(src, 0),
        None,
    )
    .unwrap();
    l.barrier_list(&[transition(src, 0x800, 4)]);
}

fn exercise(q: &Queue) {
    assert_eq!(color(WORD), NEW.map(f64::from));
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 65536,
                Flags: 0x84,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "packed color placements",
        )
        .unwrap(),
    );
    let old = placed(&heap, 37, 23);
    let new = placed(&heap, WIDTH as u32, HEIGHT as u32);
    let same = placed(&heap, 37, 23);
    let other = image(q, dim::TEXTURE2D, [2, 1, 1], 1, |_, _, _, _, _| OTHER);
    let p = Probe::new(
        include_bytes!("../../fixtures/packed_filter.pairs.dxil"),
        &[],
        9,
    );
    p.sampler(0, state());
    p.sampler(
        1,
        SamplerDesc {
            filter: 0,
            ..state()
        },
    );
    p.image(2, Some(&old), &SRV);
    p.image(6, Some(&other), &SRV);
    let result = buffer(&[GUARD; SIZE]);

    // Prior use in a different Execute cannot influence a fresh, complete
    // clear. Reinitialize old before every submitted read.
    let mut init = begin(&p);
    clear(&mut init, &new, OLD);
    init.close().unwrap();
    submit(q, &init);
    for explicit in [false, true] {
        let warnings = WARNINGS.load(Ordering::Relaxed);
        write(&p.output, &[GUARD; 37]);
        write(&result, &[GUARD; SIZE]);
        let mut l = begin(&p);
        clear(&mut l, &old, OLD);
        l.barrier_list(&[transition(&old, 4, 0x40)]);
        for i in 0..3 {
            sample(&mut l, &p, i);
        }
        if explicit {
            l.aliasing_barrier(Some(&old), Some(&new));
        }
        clear(&mut l, &new, NEW);
        copy(&mut l, &new, &result);
        l.close().unwrap();
        // Reject a late descriptor naming a third live owner. Retrying
        // the very same recording must recheck the repaired binding.
        p.image(2, Some(&same), &SRV);
        let error = q.try_submit(&[&l.cb]).unwrap_err();
        assert!(error.contains(OVERLAP), "{error}");
        assert_eq!(read::<37>(&p.output), [GUARD; 37]);
        assert_eq!(read::<SIZE>(&result), [GUARD; SIZE]);
        assert_eq!(WARNINGS.load(Ordering::Relaxed), warnings);
        p.image(2, Some(&old), &SRV);
        submit(q, &l);
        assert_eq!(
            WARNINGS.load(Ordering::Relaxed),
            warnings + usize::from(!explicit)
        );
        let got = read::<37>(&p.output);
        for words in got[..36].chunks_exact(12) {
            assert_eq!(&words[..4], &OLD.map(f32::to_bits));
            assert_eq!(&words[4..8], &OLD.map(f32::to_bits));
            assert_eq!(&words[8..], &bits(color(OTHER)));
        }
        assert_eq!(got[36], GUARD);
        for (i, word) in read::<SIZE>(&result).into_iter().enumerate() {
            assert_eq!(
                word,
                if i / PITCH < HEIGHT && i % PITCH < WIDTH {
                    WORD
                } else {
                    GUARD
                },
                "word {i}"
            );
        }
    }
    let mut bad = begin(&p);
    sample(&mut bad, &p, 0);
    clear(&mut bad, &same, NEW);
    bad.close().unwrap();
    let error = q.try_submit(&[&bad.cb]).unwrap_err();
    assert!(error.contains(OVERLAP), "{error}");
    assert_eq!(WARNINGS.load(Ordering::Relaxed), 1);
}

#[test]
fn placed_color_clear() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children(TEST);
    };
    portable::activate();
    log::set_logger(&Warnings).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let q = Queue::new(ListType::Direct, "placed color clear").unwrap();
    exercise(&q);
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "placed color {:?}, {} conversions, {} disk hits",
        env::var("PORT_SHADER_BACKEND").unwrap(),
        stats.compiles,
        stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    } else {
        assert!(stats.compiles > 0);
        let file = std::path::PathBuf::from(file);
        portable::utility(file.parent().unwrap());
        fs::write(file, pipeline.converter_fingerprint()).unwrap();
    }
}
