//! Displaced reads on a single writable color image. Observe both the
//! sampled value and the output, including outside the last scissor.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::resource_heap as srv,
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, RasterState},
    types::{HeapDesc, Rect},
};
use objc2_metal::MTLCullMode;

#[path = "draw_feedback/cache.rs"]
mod cache;
#[path = "draw_feedback/order.rs"]
mod order;

const VS: &[u8] = include_bytes!("../fixtures/single_slice.vs.dxil");
const PS: &[u8] = include_bytes!("../fixtures/draw_feedback.ps.dxil");
const RT: u32 = resource_flags::ALLOW_RENDER_TARGET;
const INITIAL: [f32; 8] = [1., 3., 8., 7., 2., 4., 6., 5.];
const OTHER: [f32; 8] = [14., 16., 12., 18., 9., 11., 10., 13.];

fn pipeline(vs: &[u8], ps: &[u8], dsv_format: u32) -> Arc<GraphicsPipeline> {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
            Param::DescriptorTable(vec![range(Class::Srv, 3, 0, 2, 1)]),
        ],
        vec![StaticSampler {
            filter: 0,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs,
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![41, 41],
        dsv_format,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "displaced read").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    p
}

fn fp() -> PlacedFootprint {
    PlacedFootprint {
        format: 41,
        ..footprint(4, 2)
    }
}

fn pixels(data: [f32; 8]) -> [u32; 128] {
    let mut words = [GUARD; 128];
    for (row, src) in words.chunks_exact_mut(64).zip(data.chunks_exact(4)) {
        for (dst, x) in row.iter_mut().zip(src) {
            *dst = x.to_bits();
        }
    }
    words
}

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn reject(q: &Queue, lists: &[&CommandList], expected: &str) {
    let err = q
        .try_submit(&lists.iter().map(|l| &*l.cb).collect::<Vec<_>>())
        .unwrap_err();
    assert!(err.contains(expected), "{err}");
    eprintln!("expected refusal {err}");
}

fn expected(
    mut color: [f32; 8],
    mut observed: [f32; 8],
    disjoint: bool,
    draws: &[(i32, i32, u32)],
) -> [[f32; 8]; 2] {
    for &(left, right, offset) in draws {
        let source = if disjoint { OTHER } else { color };
        for row in [0, 4] {
            for x in left as usize..right as usize {
                let value = source[row + 3 - x];
                observed[row + x] = value;
                color[row + x] = value * 2. + 3. + offset as f32;
            }
        }
    }
    [color, observed]
}

struct Fixture {
    p: Arc<GraphicsPipeline>,
    heap: DescriptorHeap,
    target: Box<Resource>,
    seen: Box<Resource>,
    bias: Box<Resource>,
    other: Box<Resource>,
    readbacks: [Resource; 2],
    initial: [Resource; 4],
    args: Resource,
    count: Resource,
}

impl Fixture {
    fn new(p: &Arc<GraphicsPipeline>, target: Resource) -> Self {
        let f = Self {
            p: p.clone(),
            heap: srv::new(6, true, "offset draw table").unwrap(),
            target: Box::new(target),
            seen: Box::new(texture(41, 1, 1, RT)),
            bias: Box::new(texture(41, 1, 1, 0)),
            other: Box::new(texture(41, 1, 1, 0)),
            readbacks: std::array::from_fn(|_| buffer(&[GUARD; 128])),
            initial: [INITIAL, [-9.; 8], [3.; 8], OTHER].map(|v| buffer(&pixels(v))),
            args: buffer(&[7, 3, 1, 0, 0, 11, 3, 1, 0, 0]),
            count: buffer(&[1]),
        };
        f.set(0, &f.target);
        f.set(1, &f.bias);
        f
    }

    fn addr(&self, i: usize) -> usize {
        self.heap.cpu_base + 24 * (2 + i)
    }

    fn set(&self, i: usize, r: &Resource) {
        unsafe {
            srv::write_srv(self.addr(i), Some(r), None).unwrap();
        }
    }

    fn slots(&self) -> [Entry; 2] {
        std::array::from_fn(|i| unsafe { (self.addr(i) as *const Entry).read_unaligned() })
    }

    fn open() -> CommandList {
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l
    }

    fn begin(&self) -> CommandList {
        let mut l = Self::open();
        for (dst, src) in [&self.target, &self.seen, &self.bias, &self.other]
            .into_iter()
            .zip(&self.initial)
        {
            l.copy_texture_region(
                CopyLoc::Subresource(dst, 0),
                [0; 3],
                CopyLoc::Footprint(src, fp()),
                None,
            )
            .unwrap();
        }
        l.barrier();
        self.bind(&mut l);
        l
    }

    fn bind(&self, l: &mut CommandList) {
        l.set_graphics_pipeline(self.p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(
            [&self.target, &self.seen]
                .into_iter()
                .map(|r| TargetView::rtv(r, None).unwrap())
                .collect(),
            None,
        );
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_descriptor_heaps(self.heap.gpu_base, 0);
        l.gfx_root.set_root_signature(self.p.rs.clone()).unwrap();
        l.gfx_root.set_table(1, self.heap.gpu_base + 24).unwrap();
    }

    fn draw(l: &mut CommandList, (left, right, offset): (i32, i32, u32)) {
        l.set_scissors(vec![Rect {
            left,
            top: 0,
            right,
            bottom: 2,
        }]);
        l.gfx_root.set_constants(0, 0, &[offset]).unwrap();
        l.draw(3, 1, 0, 0).unwrap();
    }

    fn indirect(&self, l: &mut CommandList, max: u32) {
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.gfx_root.set_constants(0, 0, &[99]).unwrap();
        let layout =
            IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DRAW, [0; 3])]).unwrap();
        l.execute_indirect(
            &layout,
            max,
            self.args.gpu_va,
            None,
            Some(self.count.gpu_va),
        )
        .unwrap();
    }

    fn end(&self, mut l: CommandList) -> CommandList {
        l.barrier();
        for (dst, src) in self.readbacks.iter().zip([&self.target, &self.seen]) {
            write(dst, &[GUARD; 128]);
            l.copy_texture_region(
                CopyLoc::Footprint(dst, fp()),
                [0; 3],
                CopyLoc::Subresource(src, 0),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    }

    fn record(&self) -> CommandList {
        let mut l = self.begin();
        Self::draw(&mut l, (0, 4, 5));
        self.end(l)
    }

    fn check(&self, q: &Queue, l: &CommandList, expect: [[f32; 8]; 2]) {
        let slots = self.slots();
        submit(q, l);
        assert_eq!(self.slots(), slots, "guest heap changed");
        self.pixels(expect);
    }

    fn pixels(&self, expect: [[f32; 8]; 2]) {
        for (r, values) in self.readbacks.iter().zip(expect) {
            assert_eq!(read::<128>(r), pixels(values));
        }
    }

    fn untouched(&self) {
        for r in &self.readbacks {
            assert_eq!(read::<128>(r), [GUARD; 128]);
        }
    }
}

fn placed() -> (Resource, Resource) {
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 1 << 20,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "feedback placement",
        )
        .unwrap(),
    );
    let desc = texture(41, 1, 1, RT | resource_flags::ALLOW_UNORDERED_ACCESS).desc;
    let make = || Resource::new_placed_default(&heap, 0, &desc, "same placement").unwrap();
    (make(), make())
}

fn sequences(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let draws = [(0, 4, 1), (1, 4, 3), (0, 2, 5)];
    let mut l = f.begin();
    for params in draws {
        Fixture::draw(&mut l, params);
    }
    let l = f.end(l);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &draws));

    // A queued clear is part of the source, including for samples outside
    // the scissor. Preserve the untouched part of both attachments.
    let mut l = f.begin();
    let v = TargetView::rtv(&f.target, None).unwrap();
    unsafe {
        l.clear_rtv(&v, [7.; 4], &[]).unwrap();
    }
    Fixture::draw(&mut l, (0, 2, 4));
    let l = f.end(l);
    f.check(q, &l, expected([7.; 8], [-9.; 8], false, &[(0, 2, 4)]));

    // Queue an earlier indirect draw with distinct history. Its render
    // pass and root patch must finish before the first copied sample.
    let mut l = f.begin();
    let other_table = f.heap.cpu_base + 4 * 24;
    unsafe {
        srv::write_srv(other_table, Some(&f.other), None).unwrap();
        srv::write_srv(other_table + 24, Some(&f.bias), None).unwrap();
    }
    l.gfx_root.set_table(1, f.heap.gpu_base + 3 * 24).unwrap();
    f.indirect(&mut l, 1);
    l.gfx_root.set_table(1, f.heap.gpu_base + 24).unwrap();
    Fixture::draw(&mut l, (1, 3, 2));
    let [a, b] = expected(INITIAL, [-9.; 8], true, &[(0, 4, 7)]);
    let l = f.end(l);
    f.check(q, &l, expected(a, b, false, &[(1, 3, 2)]));
}

fn retry(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let again = [(0, 4, 5)];
    // Duplicate rejection happens after the first private table has been
    // published. Its replacement must disappear on a disjoint retry.
    let l = f.record();
    reject(q, &[&l, &l], "already submitted");
    f.untouched();
    f.set(0, &f.other);
    f.check(q, &l, expected(INITIAL, [-9.; 8], true, &again));
    // The reverse late transition did not order a copy. Refuse it before
    // any work, then retry the same recording after repairing the slot.
    let l = f.record();
    f.set(0, &f.target);
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    f.set(0, &f.other);
    f.check(q, &l, expected(INITIAL, [-9.; 8], true, &again));
    cache::no_warning_yet();
    // A late raw byte change cannot acquire another managed write's proof.
    f.set(0, &f.target);
    let l = f.record();
    let bytes = f.slots()[0];
    f.set(0, &f.other);
    put(&f.heap, 2, bytes);
    reject(q, &[&l], "disagree with the recorded write");
    f.untouched();
    f.set(0, &f.target);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &again));

    // A second ordinary Load through another slot still sees the output.
    f.set(0, &f.target);
    let l = f.record();
    f.set(1, &f.target);
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    f.set(1, &f.bias);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &again));
    // Distinct placements cannot be folded into the same image.
    let (target, overlap) = placed();
    let f = Fixture::new(p, target);
    let l = f.record();
    f.set(0, &overlap);
    reject(q, &[&l], "overlapping placed");
    f.untouched();
    f.set(0, &f.target);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &again));
    // An indirect group (including a GPU count less than its maximum)
    // cannot use a single pre-group image across its individual draws.
    for max in [1, 2] {
        let mut l = f.begin();
        f.indirect(&mut l, max);
        let l = f.end(l);
        reject(q, &[&l], "incompatible overlapping texture");
        f.untouched();
    }
}

fn lifetime(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let l = f.record();
    f.target.retire_native_access();
    reject(q, &[&l], "no longer live");
    f.untouched();
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let l = f.record();
    f.heap.retire_native_access();
    reject(q, &[&l], "released");
    f.untouched();
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let l = f.record();
    let other = Queue::new(ListType::Direct, "second queue").unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let submitted = q.try_submit(&[&l.cb]);
    let duplicate = other.try_submit(&[&l.cb]);
    f.heap.retire_native_access();
    f.target.retire_native_access();
    let Fixture {
        readbacks,
        initial: _uploads,
        p,
        heap,
        target,
        seen,
        bias,
        other,
        args: _args,
        count: _count,
    } = f;
    drop((p, heap, target, seen, bias, other));
    drop(l);
    gate.signal_cpu(1);
    submitted.unwrap();
    assert!(duplicate.unwrap_err().contains("already submitted"));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (r, values) in readbacks
        .iter()
        .zip(expected(INITIAL, [-9.; 8], false, &[(0, 4, 5)]))
    {
        assert_eq!(read::<128>(r), pixels(values));
    }
}

fn rejected_shapes(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    for d in [
        [41, 4, 65536, 0, 0, 0],
        [41, 4, 0, 65536, 0, 0],
        [41, 5, 0, 0, 1, 0],
    ] {
        let mut l = f.begin();
        l.set_render_targets(
            vec![
                TargetView::rtv(&f.target, Some(&d)).unwrap(),
                TargetView::rtv(&f.seen, None).unwrap(),
            ],
            None,
        );
        Fixture::draw(&mut l, (0, 4, 5));
        let l = f.end(l);
        reject(q, &[&l], "incompatible overlapping texture");
        f.untouched();
    }
    for attachment in [&f.target, &f.seen] {
        let mut l = f.begin();
        l.discard_resource(attachment, None);
        Fixture::draw(&mut l, (0, 4, 5));
        let l = f.end(l);
        reject(q, &[&l], "incompatible overlapping texture");
        f.untouched();
    }
    // A conditional draw cannot assume the predicate value at submission.
    let predicate = buffer(&[0, 0]);
    let mut l = f.begin();
    l.set_predication(Some((predicate.gpu_va, 0)));
    Fixture::draw(&mut l, (0, 4, 5));
    l.set_predication(None);
    let l = f.end(l);
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    // A late swizzle would change the sampled value. Never overwrite it
    // with a default identity view of private storage.
    let l = f.record();
    let v = desc(&[41, 4, 0x168c, 0, 0, 1]);
    unsafe {
        srv::write_srv(f.addr(0), Some(&f.target), Some(&v)).unwrap();
    }
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    for (words, message) in [
        ([41, 4, 0x1688, 0, 0, 1, 1], "unsupported SRV plane"),
        ([41, 4, 0x1688, 0, 0, 2, 0], "mip range was clamped"),
    ] {
        let v = desc(&words);
        unsafe { srv::write_srv(f.addr(0), Some(&f.target), Some(&v)).unwrap() };
        reject(q, &[&l], message);
        f.untouched();
    }
    f.set(0, &f.target);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &[(0, 4, 5)]));
}

fn consumers(q: &Queue) {
    // Both slots are fixed fragment samples. Sharing the output across
    // them fails. Either one alone may use the copy, even if the final
    // choice changed after recording.
    let both = pipeline(VS, include_bytes!("../fixtures/draw_feedback.both.dxil"), 0);
    let f = Fixture::new(&both, texture(41, 1, 1, RT));
    let draw = [(0, 4, 5)];
    let l = f.record();
    f.set(1, &f.target);
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    f.set(0, &f.other);
    // The new sampled bias is INITIAL[0] = 1, two below the usual bias.
    f.check(q, &l, expected(INITIAL, [-9.; 8], true, &[(0, 4, 3)]));
    let l = f.record();
    f.set(0, &f.target);
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    f.set(1, &f.bias);
    f.check(q, &l, expected(INITIAL, [-9.; 8], false, &draw));

    // A vertex reader of the same physical table entry prevents the
    // entire projection. The original conflict remains diagnosable.
    let shared = pipeline(
        include_bytes!("../fixtures/draw_feedback.reader.dxil"),
        PS,
        0,
    );
    let f = Fixture::new(&shared, texture(41, 1, 1, RT));
    let l = f.record();
    reject(q, &[&l], "incompatible overlapping texture");
    f.untouched();
    f.set(0, &f.other);
    f.check(q, &l, expected(INITIAL, [-9.; 8], true, &draw));
}

fn run() {
    let q = Queue::new(ListType::Direct, "draw input order").unwrap();
    let p = pipeline(VS, PS, 0);
    retry(&q, &p);
    sequences(&q, &p);
    lifetime(&q, &p);
    rejected_shapes(&q, &p);
    consumers(&q);
    order::placement(&q, &p);
    order::depth(&q);
    order::queues(&q, &p);
    converters::assert_no_converters();
}

#[test]
#[ignore = "focused native draw feedback on Metal 4"]
fn physical() {
    run();
}
