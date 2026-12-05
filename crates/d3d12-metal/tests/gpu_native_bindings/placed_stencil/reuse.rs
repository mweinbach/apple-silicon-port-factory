//! Whole depth copies, late reads and overlapping DSV clears. Read every
//! texel of the copy and the newly initialized placement, including stencil.
use super::*;

#[path = "reuse/recovery.rs"]
mod recovery;
use d3d12_metal::{
    layout::{copyable_footprints, SubresourceLayout},
    metal::resource::allocation_info,
};

const SOURCE: u32 = READ | 0x800;
const SMALL: (u64, u32) = (68, 45);
const LARGE: (u64, u32) = (292, 159);

struct Warnings;
static WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

impl log::Log for Warnings {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.target() == "d3d" && m.level() == log::Level::Warn
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            let s = r.args().to_string();
            if s.contains("missing D3D12 aliasing barrier after whole depth copy")
                || s.contains("temporarily restored")
                || s.contains("Temporarily restored")
            {
                eprintln!("{s}");
                WARNINGS.lock().unwrap().push(s);
            }
        }
    }
    fn flush(&self) {}
}

fn warnings() -> Vec<String> {
    std::mem::take(&mut *WARNINGS.lock().unwrap())
}

fn texture_desc((width, height): (u64, u32), format: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: width,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_DEPTH_STENCIL,
        ..Default::default()
    }
}

fn storage(size: u64) -> Arc<Heap> {
    Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: size,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                Flags: 0x84, // RT/DS textures only
                ..Default::default()
            },
            "depth placements",
        )
        .unwrap(),
    )
}

fn placed(h: &Arc<Heap>, offset: u64, d: ResourceDesc) -> Resource {
    Resource::new_placed_default(h, offset, &d, "depth placement").unwrap()
}

fn dsv(r: &Resource) -> TargetView {
    TargetView::dsv(r, Some(&[20, 3, 0, 0, 0, 0])).unwrap()
}

fn whole(l: &mut CommandList, r: &Resource, depth: f32, stencil: Option<u8>) {
    unsafe {
        l.clear_dsv(
            &dsv(r),
            true,
            depth,
            stencil.is_some(),
            stencil.unwrap_or(237),
            &[],
        )
        .unwrap()
    }
}

fn list(a: &CommandAllocator) -> CommandList {
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(a).unwrap();
    l
}

struct Image {
    buffer: Resource,
    planes: Vec<SubresourceLayout>,
}

impl Image {
    fn new(d: &ResourceDesc) -> Self {
        let (planes, bytes) = copyable_footprints(d, 0, 2, 512).unwrap();
        let size = bytes.next_multiple_of(512) + 1024;
        let buffer = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &HeapProperties {
                Type: heap_type::READBACK,
                ..Default::default()
            },
            "guarded planes",
        )
        .unwrap();
        unsafe { buffer.cpu_ptr().unwrap().write_bytes(0xa7, size as usize) };
        Self { buffer, planes }
    }

    fn copy(&self, l: &mut CommandList, r: &Resource, state: u32) {
        l.barrier_list(&[transition(r, state, 0x800)]);
        for (i, p) in self.planes.iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Footprint(&self.buffer, p.footprint),
                [0; 3],
                CopyLoc::Subresource(r, i as u32),
                None,
            )
            .unwrap();
        }
    }

    fn check(&self, texel: impl Fn(u32) -> (f32, u8)) {
        let actual = unsafe {
            std::slice::from_raw_parts(
                self.buffer.cpu_ptr().unwrap(),
                self.buffer.desc.Width as usize,
            )
        };
        let mut expected = vec![0xa7; actual.len()];
        for (i, p) in self.planes.iter().enumerate() {
            let f = p.footprint;
            for y in 0..f.height {
                let row = f.offset as usize + (y * f.row_pitch) as usize;
                for x in 0..f.width {
                    let (depth, stencil) = texel(x);
                    if i == 0 {
                        let k = row + 4 * x as usize;
                        expected[k..k + 4].copy_from_slice(&depth.to_le_bytes());
                    } else {
                        expected[row + x as usize] = stencil;
                    }
                }
            }
        }
        if let Some(k) = actual.iter().zip(&expected).position(|(a, b)| a != b) {
            panic!(
                "plane or padding byte {k}, got {}, expected {}",
                actual[k], expected[k]
            );
        }
    }
}

struct Reader {
    root: Arc<RootSignature>,
    pipeline: Arc<ComputePipeline>,
    slots: DescriptorHeap,
}

impl Reader {
    fn new() -> Self {
        let root = signature(
            vec![
                Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
                super::root(RootDescriptorKind::Uav, 0),
            ],
            vec![],
        );
        let pipeline = Arc::new(
            ComputePipeline::new(
                root.clone(),
                include_bytes!("../../fixtures/placed_stencil.cs.dxil"),
                "late stencil",
            )
            .unwrap(),
        );
        assert_eq!(pipeline.shader.producer, ShaderProducer::NativeDxil);
        Self {
            root,
            pipeline,
            slots: tracked::new(1, true, "late stencil").unwrap(),
        }
    }

    fn select(&self, r: &Resource) {
        let srv = desc(&[22, 4, 0x1688, 0, 0, 1, 1, 0]);
        unsafe { tracked::write_srv(self.slots.cpu_base, Some(r), Some(&srv)).unwrap() }
    }

    fn dispatch(&self, l: &mut CommandList, out: &Resource) {
        l.set_compute_pipeline(self.pipeline.clone());
        l.set_descriptor_heaps(self.slots.gpu_base, 0);
        l.compute_root
            .set_root_signature(self.root.clone())
            .unwrap();
        l.compute_root.set_table(0, self.slots.gpu_base).unwrap();
        l.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        l.dispatch(1, 1, 1).unwrap();
    }
}

fn initialize(l: &mut CommandList, src: &Resource) {
    l.aliasing_barrier(None, Some(src));
    whole(l, src, 0.25, Some(37));
    let right = Rect {
        left: 4,
        top: 0,
        right: src.desc.Width as i32,
        bottom: src.desc.Height as i32,
    };
    unsafe {
        l.clear_dsv(&dsv(src), true, 0.75, true, 213, &[right])
            .unwrap()
    };
    l.barrier_list(&[transition(src, DS_WRITE, SOURCE)]);
}

fn explicit(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let h = storage(allocation_info(&texture_desc(LARGE, 20)).unwrap().0);
    let src = placed(&h, 0, texture_desc(SMALL, 19));
    let dst = placed(&storage(allocation_info(&src.desc).unwrap().0), 0, src.desc);
    let next = placed(&h, 0, texture_desc(LARGE, 20));
    let saved = Image::new(&dst.desc);
    let initialized = Image::new(&next.desc);
    let final_image = Image::new(&next.desc);
    let output = buffer(&[GUARD; 10]);
    let mut l = list(&a);
    initialize(&mut l, &src);
    l.copy_resource(&dst, &src).unwrap();
    reader.dispatch(&mut l, &output);
    l.aliasing_barrier(Some(&src), Some(&next));
    whole(&mut l, &next, 0.125, Some(91));
    // Force a store and a new pass. An ordinary depth-only clear on the
    // activated, initialized owner must load the previously defined stencil.
    initialized.copy(&mut l, &next, DS_WRITE);
    l.barrier_list(&[transition(&next, 0x800, DS_WRITE)]);
    whole(&mut l, &next, 0.625, None);
    saved.copy(&mut l, &dst, 0x400);
    final_image.copy(&mut l, &next, DS_WRITE);
    l.close().unwrap();
    reader.select(&src);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(
        read::<10>(&output),
        [GUARD, 37, 37, 37, 37, 213, 213, 213, 213, GUARD]
    );
    saved.check(|x| if x < 4 { (0.25, 37) } else { (0.75, 213) });
    initialized.check(|_| (0.125, 91));
    final_image.check(|_| (0.625, 91));
    assert!(warnings().is_empty());
}

fn deferred(q: &Queue, reader: &Reader, grow: bool, stencil: Option<u8>) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let (from, to) = if grow { (SMALL, LARGE) } else { (LARGE, SMALL) };
    let large = allocation_info(&texture_desc(LARGE, 20)).unwrap().0;
    let small = allocation_info(&texture_desc(SMALL, 19)).unwrap().0;
    assert!(large > small);
    let offset = if stencil.is_some() { 65536 } else { 0 };
    let h = storage(offset + large);
    let src = placed(&h, offset, texture_desc(from, 19));
    let dst = placed(&storage(large), 0, src.desc);
    let next = placed(&h, offset, texture_desc(to, if grow { 20 } else { 19 }));
    let wrong = placed(&h, offset, texture_desc(to, 19));
    // This is a reused owner. Verify a real prior value before activating
    // the source in another Execute. Its opaque layout cannot survive that
    // overlapping use, even outside the intersection on growth.
    let prior = Image::new(&next.desc);
    let mut seed = list(&a);
    whole(&mut seed, &next, 0.125, Some(177));
    prior.copy(&mut seed, &next, DS_WRITE);
    seed.barrier_list(&[transition(&next, 0x800, DS_WRITE)]);
    seed.close().unwrap();
    q.try_submit(&[&seed.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    prior.check(|_| (0.125, 177));
    drop(seed);

    // On growth the copy is the first placement work in its submission.
    // The proof must work without seeing the old producer in this list.
    if grow {
        let mut init = list(&a);
        initialize(&mut init, &src);
        init.close().unwrap();
        q.try_submit(&[&init.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
    }

    let saved = Image::new(&dst.desc);
    let final_image = Image::new(&next.desc);
    let output = buffer(&[GUARD; 10]);
    let rs = signature(vec![], vec![]);
    let p = pipeline(
        &rs,
        include_bytes!("../../fixtures/placed_stencil.ps.dxil"),
        DepthStencilState::without_depth_stencil(),
        20,
        1,
    );
    let color = color_target(next.desc);
    let mut l = begin(
        &a,
        reader.slots.gpu_base,
        &rs,
        TargetView::rtv(&color, None).unwrap(),
        dsv(&next),
    );
    if !grow {
        initialize(&mut l, &src);
    }
    l.copy_resource(&dst, &src).unwrap();
    whole(&mut l, &next, 0.625, stencil);
    l.set_graphics_pipeline(p);
    l.draw(3, 1, 0, 0).unwrap();
    reader.dispatch(&mut l, &output);
    saved.copy(&mut l, &dst, 0x400);
    l.close().unwrap();

    // Admission still resolves the actual volatile plane. A rejected batch
    // changes no pixels and publishes no inference. Retry the same commands.
    reader.select(&wrong);
    rejected(q, &l, "without a matching aliasing barrier");
    if next.desc.Format == 19 {
        // The actual target cannot be read while its clear is pending.
        reader.select(&next);
        rejected(q, &l, "without a matching aliasing barrier");
    }
    assert_eq!(read::<10>(&output), [GUARD; 10]);
    assert!(warnings().is_empty());
    reader.select(&src);

    // The source is no longer active after the physical clear. A late
    // failure must roll back the entire batch, including the warning.
    let mut stale = list(&a);
    reader.dispatch(&mut stale, &output);
    stale.close().unwrap();
    let e = q.try_submit(&[&l.cb, &stale.cb]).unwrap_err();
    assert!(e.contains("without a matching aliasing barrier"), "{e}");
    assert_eq!(read::<10>(&output), [GUARD; 10]);
    assert!(warnings().is_empty());

    let mut read_next = list(&a);
    final_image.copy(&mut read_next, &next, DS_WRITE);
    read_next.close().unwrap();
    let mut released = list(&a);
    released.copy_resource(&dst, &src).unwrap();
    whole(&mut released, &next, 0.25, Some(19));
    released.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&l.cb, &read_next.cb]);
    next.retire_native_access();
    let retired = q.try_submit(&[&released.cb]);
    let heap = Arc::downgrade(&h);
    drop((l, stale, read_next, released, next, src, dst, wrong, h));
    let pinned = heap.upgrade().is_some();
    gate.signal_cpu(1);
    accepted.unwrap();
    q.wait_idle();
    assert!(pinned && heap.upgrade().is_none());
    let e = retired.unwrap_err();
    assert!(e.contains("no longer live"), "{e}");
    assert_eq!(q.take_submission_error(), None);
    let messages = warnings();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].contains("unspecified stencil"),
        stencil.is_none()
    );
    assert_eq!(
        read::<10>(&output),
        [GUARD, 37, 37, 37, 37, 213, 213, 213, 213, GUARD]
    );
    saved.check(|x| if x < 4 { (0.25, 37) } else { (0.75, 213) });
    final_image.check(|_| (0.625, stencil.unwrap_or(0)));
}

fn denied(q: &Queue, mut l: CommandList, reason: &str) {
    if let Err(e) = l.close() {
        assert!(e.contains(reason), "{e}");
    }
    let e = q.try_submit(&[&l.cb]).unwrap_err();
    assert!(e.contains(reason), "{e}");
    assert!(warnings().is_empty());
}

fn negatives(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let large = allocation_info(&texture_desc(LARGE, 20)).unwrap().0;
    let h = storage(large * 2);
    let src = placed(&h, 0, texture_desc(SMALL, 19));
    let dst = placed(&storage(large), 0, src.desc);
    let next = placed(&h, 0, texture_desc(LARGE, 20));
    let missing = "without a matching aliasing barrier";
    let blocked = "cannot defer a placed depth clear";
    let copy = || {
        let mut l = list(&a);
        l.copy_resource(&dst, &src).unwrap();
        l
    };

    // Recreating the same description and offset before Close cannot
    // replace the missing registration of the recorded clear.
    let mut l = copy();
    let gone = placed(&h, 0, next.desc);
    whole(&mut l, &gone, 0.5, Some(23));
    drop(gone);
    let replacement = placed(&h, 0, next.desc);
    denied(q, l, "no longer live");
    drop(replacement);

    // Single-plane and predicated copies are outside the proof.
    let mut l = list(&a);
    l.copy_texture_region(
        CopyLoc::Subresource(&dst, 0),
        [0; 3],
        CopyLoc::Subresource(&src, 0),
        None,
    )
    .unwrap();
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);
    let predicate = buffer(&[0; 2]);
    let mut l = list(&a);
    l.set_predication(Some((predicate.gpu_va, 0)));
    l.copy_resource(&dst, &src).unwrap();
    l.set_predication(None);
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);

    // A disjoint destination on the source heap is outside the proof too.
    let neighbor = placed(&h, large, src.desc);
    let mut l = list(&a);
    l.copy_resource(&neighbor, &src).unwrap();
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);

    let mut l = copy();
    l.set_predication(Some((predicate.gpu_va, 0)));
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);
    let mut l = copy();
    unsafe {
        l.clear_dsv(&dsv(&next), true, 0.5, true, 23, &[scissor(1)])
            .unwrap()
    };
    denied(q, l, missing);
    let mut l = copy();
    unsafe { l.clear_dsv(&dsv(&next), false, 0.5, true, 23, &[]).unwrap() };
    denied(q, l, missing);
    let mut l = copy();
    whole(&mut l, &next, f32::from_bits(1), None);
    denied(q, l, missing);
    let mut l = copy();
    let mut v = dsv(&next);
    v.invalidate_depth_clear_proof();
    unsafe { l.clear_dsv(&v, true, 0.5, true, 23, &[]).unwrap() };
    denied(q, l, missing);
    for words in [[20, 3, 2, 0, 0, 0], [20, 3, 0, 65536, 0, 0]] {
        let mut l = copy();
        let v = TargetView::dsv(&next, Some(&words)).unwrap();
        unsafe { l.clear_dsv(&v, true, 0.5, true, 23, &[]).unwrap() };
        denied(q, l, missing);
    }
    for d in [
        texture_desc(SMALL, 20),
        ResourceDesc {
            MipLevels: 2,
            ..next.desc
        },
        ResourceDesc {
            DepthOrArraySize: 2,
            ..next.desc
        },
    ] {
        let other = placed(&h, 0, d);
        let mut l = copy();
        let v = if d.DepthOrArraySize == 2 {
            TargetView::dsv(&other, Some(&[20, 4, 0, 0, 0, 1])).unwrap()
        } else {
            dsv(&other)
        };
        unsafe { l.clear_dsv(&v, true, 0.5, true, 23, &[]).unwrap() };
        denied(q, l, missing);
    }
    // A scoped barrier cannot be silently broadened to the wrong heap.
    let mut l = copy();
    l.aliasing_barrier(Some(&dst), Some(&next));
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);

    // A valid explicit transfer immediately activates the new owner.
    // A following shader read cannot go back to the old one.
    let mut l = copy();
    l.aliasing_barrier(Some(&src), Some(&next));
    whole(&mut l, &next, 0.5, Some(23));
    let output = buffer(&[GUARD; 10]);
    reader.select(&src);
    reader.dispatch(&mut l, &output);
    denied(q, l, missing);
    assert_eq!(read::<10>(&output), [GUARD; 10]);

    // A growing clear also intersects the live tail. A shrinking clear
    // with a displaced origin is outside the supported case.
    let tail = placed(&h, large - 65536, src.desc);
    let mut l = list(&a);
    whole(&mut l, &tail, 0.5, Some(61));
    l.copy_resource(&dst, &src).unwrap();
    whole(&mut l, &next, 0.5, Some(23));
    denied(q, l, missing);
    let wide = placed(&h, 0, texture_desc(LARGE, 19));
    let independent = placed(&storage(large), 0, wide.desc);
    let mut l = list(&a);
    l.copy_resource(&independent, &wide).unwrap();
    whole(&mut l, &tail, 0.5, Some(23));
    denied(q, l, missing);

    // Do not move a clear across another storage write or an alias grant.
    for use_src in [true, false] {
        let mut l = copy();
        whole(&mut l, &next, 0.5, Some(23));
        if use_src {
            whole(&mut l, &src, 0.75, Some(88))
        } else {
            l.aliasing_barrier(Some(&next), Some(&src))
        }
        denied(q, l, blocked);
    }

    // Effective depth testing needs real storage, even when no shader
    // names the DSV. The memoryless case in deferred() is the control.
    let rs = signature(vec![], vec![]);
    let p = pipeline(
        &rs,
        include_bytes!("../../fixtures/placed_stencil.ps.dxil"),
        DepthStencilState {
            depth_compare: MTLCompareFunction::Less,
            depth_write: false,
            ..DepthStencilState::without_depth_stencil()
        },
        20,
        1,
    );
    let color = color_target(next.desc);
    let mut l = begin(
        &a,
        0,
        &rs,
        TargetView::rtv(&color, None).unwrap(),
        dsv(&next),
    );
    l.copy_resource(&dst, &src).unwrap();
    whole(&mut l, &next, 0.5, Some(23));
    l.set_graphics_pipeline(p);
    l.draw(3, 1, 0, 0).unwrap();
    denied(q, l, blocked);
}

#[test]
fn depth_copy_order() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children("resource_heap::placed_stencil::reuse::depth_copy_order");
    };
    log::set_logger(&Warnings).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    portable::activate();
    let q = Queue::new(ListType::Direct, "depth copy order").unwrap();
    let reader = Reader::new();
    explicit(&q, &reader);
    deferred(&q, &reader, true, None);
    deferred(&q, &reader, false, None);
    deferred(&q, &reader, true, Some(91));
    negatives(&q, &reader);
    recovery::exercise(&q, &reader);
    recovery::controls(&q, &reader);
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "depth copy compiles={} disk_hits={}",
        stats.compiles, stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    } else {
        assert!(stats.compiles > 0);
        let file = std::path::Path::new(&file);
        portable::utility(file.parent().unwrap());
        fs::write(file, pipeline.converter_fingerprint()).unwrap();
    }
}
