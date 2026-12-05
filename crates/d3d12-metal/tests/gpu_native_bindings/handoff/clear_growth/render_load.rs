//! Prove one real write without assuming total coverage. Compare a
//! partially scissored Load with an explicit alias and whole clear.
use super::*;
use d3d12_metal::{
    metal::{
        metalfx,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, RasterState},
    types::Rect,
};
use objc2_metal::{MTLCullMode, MTLDevice, MTLGPUFamily};

#[path = "render_load/order.rs"]
mod order;
#[path = "render_load/writers.rs"]
mod writers;

type Size = [u32; 3];
const RESIZES: [(Size, Size); 2] = [(OLD, NEW), (NEW, OLD)];

fn pipeline(mask: u8) -> Arc<GraphicsPipeline> {
    pipeline_with_pixel(
        mask,
        include_bytes!("../../../fixtures/export_bits.ps.dxil"),
    )
}

fn pipeline_with_pixel(mask: u8, ps: &[u8]) -> Arc<GraphicsPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = mask;
    let d = GraphicsDesc {
        vs: include_bytes!("../../../fixtures/single_slice.vs.dxil"),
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
        rtv_formats: vec![54],
        dsv_format: 0,
        sample_count: 1,
    };
    let rs = signature(vec![root(RootDescriptorKind::Cbv, 0)], vec![]);
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "one red channel").unwrap());
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    p
}

struct Images {
    a: CommandAllocator,
    old: Box<Resource>,
    new: Box<Resource>,
    mirror: Box<Resource>,
    read: Dispatch,
    args: Resource,
    cb: Resource,
    draw: Arc<GraphicsPipeline>,
}

fn clear(l: &mut CommandList, r: &Resource, red: f32) {
    let v = TargetView::rtv(r, None).unwrap();
    unsafe { l.clear_rtv(&v, [red; 4], &[]).unwrap() }
}

impl Images {
    fn new(q: &Queue) -> Self {
        Self::sized(q, OLD, NEW)
    }

    fn sized(q: &Queue, src: Size, dst: Size) -> Self {
        let (a, b) = (image(54, src, RT), image(54, dst, RT));
        let (old, new) = if allocation_info(&a).unwrap().0 > allocation_info(&b).unwrap().0 {
            let old = placed(a, None);
            let new = placed(b, Some(&old));
            (old, new)
        } else {
            let new = placed(b, None);
            (placed(a, Some(&new)), new)
        };
        let mirror = placed(image(10, src, RT | UAV), None);
        let rs = signature(
            vec![Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 1, 0),
                range(Class::Uav, 3, 0, 1, 1),
            ])],
            vec![],
        );
        let read = Dispatch {
            p: Arc::new(
                ComputePipeline::new_with_all_opts(rs, READ, "possible reader", true, true)
                    .unwrap(),
            ),
            h: heap::new(2, true, "volatile reader").unwrap(),
        };
        read.srv(0, &old);
        read.uav(1, &mirror);
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = begin(&a);
        l.aliasing_barrier(None, Some(&new));
        clear(&mut l, &new, 4.);
        execute(q, l);
        let mut l = begin(&a);
        l.aliasing_barrier(Some(&new), Some(&old));
        clear(&mut l, &old, 1.);
        clear(&mut l, &mirror, 2.);
        l.barrier_list(&[transition(&mirror, 4, 8)]);
        execute(q, l);
        Self {
            a,
            old,
            new,
            mirror,
            read,
            args: buffer_with_flags(&src, 0),
            cb: buffer_with_flags(&[0.5f32.to_bits(); 64], 0),
            draw: pipeline(1),
        }
    }

    fn bind_draw(&self, l: &mut CommandList, r: &Resource, view: TargetView, width: u32) {
        let (w, h) = (r.desc.Width as u32, r.desc.Height);
        l.set_graphics_pipeline(self.draw.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![view], None);
        l.set_viewports_raw(&[(0., 0., w as f32, h as f32, 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: h as i32,
        }]);
        l.gfx_root.set_root_signature(self.draw.rs.clone()).unwrap();
        l.gfx_root.set_descriptor(0, self.cb.gpu_va).unwrap();
    }

    fn draw(&self, l: &mut CommandList, r: &Resource, width: u32) {
        self.bind_draw(l, r, TargetView::rtv(r, None).unwrap(), width);
        l.draw(3, 1, 0, 0).unwrap();
    }

    fn writer(&self, q: &Queue, width: u32) {
        let mut l = begin(&self.a);
        self.draw(&mut l, &self.old, width);
        l.barrier_list(&[transition(&self.old, 4, 0x40)]);
        execute(q, l);
    }

    fn reader(&self, l: &mut CommandList) {
        self.read.bind(l);
        let sig = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
        l.execute_indirect_buffers(
            &sig,
            1,
            IndirectBuffer::new(&self.args, 0).unwrap(),
            None,
            None,
        )
        .unwrap();
    }

    fn start(&self) -> CommandList {
        let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
        l.begin(&self.a).unwrap();
        self.reader(&mut l);
        l
    }

    fn returning(&self, fx: &temporal::Temporal, width: u32) -> Return {
        let mut l = self.start();
        let scaled = fx.encode(&mut l, true);
        self.draw(&mut l, &self.new, width);
        let output = snapshot(&mut l, &self.new, 4);
        let mirror = snapshot(&mut l, &self.mirror, 8);
        l.close().unwrap();
        Return {
            l,
            scaled,
            output,
            mirror,
        }
    }

    fn refused(&self, q: &Queue, reason: &str) {
        let fx = temporal::Temporal::new();
        decline(q, &self.returning(&fx, 9).l, reason);
    }
}

struct Return {
    l: CommandList,
    scaled: Transfer,
    output: Transfer,
    mirror: Transfer,
}

fn named(a: &CommandAllocator, r: &Resource) -> CommandList {
    let mut l = begin(a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

fn stripes([w, h, _]: Size, width: u32, right: u16, mirror: bool) -> Vec<u8> {
    let mut bytes = vec![];
    for _ in 0..h {
        for x in 0..w {
            bytes.extend(if x < width { 0x3800u16 } else { right }.to_le_bytes());
            if mirror {
                bytes.extend([0, 0, 0, 0, 0, 0x3c]);
            }
        }
    }
    bytes
}

fn compare(q: &Queue, src: Size, dst: Size, explicit: bool) -> (Vec<u8>, Vec<u8>) {
    let f = Images::sized(q, src, dst);
    f.writer(q, 7);
    let mut l = f.start();
    let depth = temporal::Depth::new();
    depth.encode_replacement(&mut l, explicit);
    let fx = temporal::Temporal::new();
    let scaled = fx.encode(&mut l, true);
    if explicit {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
        clear(&mut l, &f.new, 0.);
    }
    f.draw(&mut l, &f.new, 9);
    let output = snapshot(&mut l, &f.new, 4);
    let earlier = snapshot(&mut l, &f.mirror, 8);
    let planes = depth.read(&mut l);
    l.close().unwrap();
    let warnings = WARNINGS.lock().unwrap().len();
    after_feedback(|| q.try_submit(&[&l.cb]));
    drop(l);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    depth.check(planes);
    temporal::Temporal::check(scaled);
    let result = (earlier.read(), output.read());
    assert!(result.0 == stripes(src, 7, 0x3c00, true));
    assert!(result.1 == stripes(dst, 9, 0, false));
    let messages = WARNINGS.lock().unwrap();
    assert_eq!(messages.len() - warnings, if explicit { 0 } else { 2 });
    if !explicit {
        assert!(messages[warnings..]
            .iter()
            .any(|w| w.contains("R16_FLOAT Load")));
        assert!(messages[warnings..]
            .iter()
            .any(|w| w.contains("witnessed render write to red")));
    }
    result
}

fn empty_dispatch_and_draw(q: &Queue, src: Size, dst: Size) {
    let f = Images::sized(q, src, dst);
    f.writer(q, 1);
    write(&f.args, &[0, 1, 1]);
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 0);
    let warnings = WARNINGS.lock().unwrap().len();
    after_feedback(|| q.try_submit(&[&r.l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(WARNINGS.lock().unwrap().len() - warnings, 2);
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == fill(&f.mirror, ClearValue::Float([2.; 4])));
    assert!(r.output.read() == stripes(dst, 0, 0, false));
}

fn supported() -> bool {
    let Some(d) = d3d12_metal::metal::device() else {
        return false;
    };
    if !d.dev.supportsFamily(MTLGPUFamily::Apple9)
        || d.dev.supportsFamily(MTLGPUFamily::Apple10)
        || !metalfx::is_temporal_enabled()
    {
        eprintln!("skipping ordered Load (classic temporal split unavailable)");
        return false;
    }
    true
}

// Exercise the same Execute, including the classic temporal split and
// both sides of the R16 Load, with unrelated work between two transfers.
// Admission diagnostics survive an ordered failure. They confer no write
// credit on the failed submission.
pub(in crate::handoff) fn with_ordered_neighbors(
    q: &Queue,
    encode: impl FnOnce(&mut CommandList),
    fault: bool,
) {
    if !supported() {
        return;
    }
    let color = Case::new(q, 10);
    let f = Images::new(q);
    f.writer(q, 7);
    let fx = temporal::Temporal::new();
    let mut l = f.start();
    color.reader(&mut l);
    let (state, value) = color.clear(&mut l);
    encode(&mut l);
    let scaled = fx.encode(&mut l, true);
    f.draw(&mut l, &f.new, 9);
    let cleared = snapshot(&mut l, &color.new, state);
    let output = snapshot(&mut l, &f.new, 4);
    let mirror = snapshot(&mut l, &f.mirror, 8);
    l.close().unwrap();
    publish(&color.gpu, &color.new);
    let before = WARNINGS.lock().unwrap().len();
    let gate = Gate::hold(q);
    after_feedback(|| q.try_submit(&[&l.cb]));
    {
        let messages = WARNINGS.lock().unwrap();
        let admission = &messages[before..];
        for needle in [
            "requested whole ClearUnorderedAccessViewUint",
            "R16_FLOAT Load",
            "witnessed render write to red",
        ] {
            assert!(
                admission.iter().any(|s| s.contains(needle)),
                "{admission:?}"
            );
        }
        assert!(admission.iter().all(|s| !s.contains("Ordered GPU grids")));
    }
    drop(gate);
    q.wait_idle();
    let err = q.take_submission_error();
    if fault {
        assert!(err.unwrap().contains("failed ordered GPU tile check"));
    } else {
        assert_eq!(err, None);
    }
    temporal::Temporal::check(scaled);
    assert!(cleared.read() == fill(&color.new, value));
    assert!(mirror.read() == stripes(OLD, 7, 0x3c00, true));
    assert!(output.read() == stripes(NEW, 9, 0, false));
    let messages = WARNINGS.lock().unwrap();
    let pairs = messages[before..]
        .iter()
        .filter(|s| s.contains("Ordered GPU grids"))
        .count();
    assert_eq!(pairs, usize::from(!fault));
}

#[test]
fn ordered_render_load() {
    if !supported() {
        return;
    }
    cached_images(
        "handoff::clear_growth::render_load::ordered_render_load",
        |q| {
            for (src, dst) in RESIZES {
                empty_dispatch_and_draw(q, src, dst);
                assert!(compare(q, src, dst, true) == compare(q, src, dst, false));
            }
        },
    );
}
