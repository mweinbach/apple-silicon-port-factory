//! A possible indirect read followed by an actual whole clear. Initialize
//! both generations, consume a staging view, then finalize the visible slot.
use super::*;
use d3d12_metal::metal::{
    clear::{encode_element, ClearValue},
    cmdlist::{IndirectBuffer, TargetView},
    resource::allocation_info,
};

#[path = "clear_growth/fragment.rs"]
mod fragment;
#[path = "clear_growth/guards.rs"]
mod guards;
#[path = "clear_growth/lifetime.rs"]
mod lifetime;
#[path = "clear_growth/render_load.rs"]
mod render_load;
pub(super) use render_load::with_ordered_neighbors;
#[path = "clear_growth/temporal.rs"]
mod temporal;

const READ: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_readBack.cs.dxil");
const OLD: [u32; 3] = [31, 19, 1];
const NEW: [u32; 3] = [185, 131, 1];
const UINT: ClearValue = ClearValue::Uint([0xbeef_3c00, 0xc000, 0x3800, 0x4000]);
const COLOR: [f32; 4] = [0.5, 2., 4., 1.];

struct Case {
    a: CommandAllocator,
    old: Box<Resource>,
    new: Box<Resource>,
    mirror: Box<Resource>,
    read: Dispatch,
    args: Resource,
    gpu: DescriptorHeap,
}

fn fill(r: &Resource, v: ClearValue) -> Vec<u8> {
    encode_element(r.desc.Format, v)
        .unwrap()
        .repeat(r.desc.Width as usize * r.desc.Height as usize)
}

fn input(r: &Resource) -> Vec<u8> {
    fill(r, ClearValue::Float([4., 1., 0.25, 2.]))
}

fn publish(h: &DescriptorHeap, r: &Resource) {
    unsafe { heap::write_uav(h.cpu_base, Some(r), None, Some(&desc(&[r.desc.Format, 4]))).unwrap() }
}

impl Case {
    fn new(q: &Queue, fmt: u32) -> Self {
        let f = Self::sized(q, fmt, OLD, NEW);
        assert!(allocation_info(&f.old.desc).unwrap().0 < allocation_info(&f.new.desc).unwrap().0);
        f
    }

    fn sized(q: &Queue, fmt: u32, src: [u32; 3], dst: [u32; 3]) -> Self {
        let (a, b) = (image(fmt, src, RT | UAV), image(fmt, dst, RT | UAV));
        let (old, new) = if allocation_info(&a).unwrap().0 > allocation_info(&b).unwrap().0 {
            let old = placed(a, None);
            let new = placed(b, Some(&old));
            (old, new)
        } else {
            let new = placed(b, None);
            (placed(a, Some(&new)), new)
        };
        Self::on(q, old, new)
    }

    fn on(q: &Queue, old: Box<Resource>, new: Box<Resource>) -> Self {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let fmt = new.desc.Format;
        let args = buffer_with_flags(&[old.desc.Width as u32, old.desc.Height, 1], 0);
        let mirror = placed(old.desc, None);
        let rs = signature(
            vec![Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 1, 0),
                range(Class::Uav, 3, 0, 1, 1),
            ])],
            vec![],
        );
        let read = Dispatch {
            p: Arc::new(
                ComputePipeline::new_with_all_opts(rs, READ, "indirect reader", true, true)
                    .unwrap(),
            ),
            h: heap::new(2, true, "reader").unwrap(),
        };
        assert_eq!(read.p.shader.producer, ShaderProducer::NativeDxil);
        read.srv(0, &old);
        read.uav(1, &mirror);
        let mut l = begin(&a);
        l.aliasing_barrier(None, Some(&new));
        let _prior = Transfer::upload(&mut l, &new, &fill(&new, ClearValue::Float([1.; 4])));
        l.barrier_list(&[transition(&new, 0x400, if fmt == 10 { 8 } else { 4 })]);
        execute(q, l);
        let mut l = begin(&a);
        l.aliasing_barrier(Some(&new), Some(&old));
        let _upload = Transfer::upload(&mut l, &old, &input(&old));
        let _guard = Transfer::upload(&mut l, &mirror, &fill(&mirror, ClearValue::Float([0.; 4])));
        l.barrier_list(&[transition(&old, 0x400, 0x40), transition(&mirror, 0x400, 8)]);
        execute(q, l);
        Self {
            a,
            old,
            new,
            mirror,
            read,
            args,
            gpu: heap::new(1, true, "visible").unwrap(),
        }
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

    fn view(&self) -> heap::ResolvedClear {
        let cpu = heap::new(1, false, "staging").unwrap();
        publish(&cpu, &self.new);
        let view = heap::ResolvedClear::capture(cpu.cpu_base, self.gpu.gpu_base, &self.new, "test")
            .unwrap();
        publish(&cpu, &self.old);
        view
    }

    fn clear(&self, l: &mut CommandList) -> (u32, ClearValue) {
        if self.new.desc.Format == 10 {
            l.set_descriptor_heaps(self.gpu.gpu_base, 0);
            l.clear_uav_resolved(&self.new, self.view(), UINT, &[])
                .unwrap();
            (8, UINT)
        } else {
            let v = TargetView::rtv(&self.new, None).unwrap();
            unsafe { l.clear_rtv(&v, COLOR, &[]).unwrap() };
            (4, ClearValue::Float(COLOR))
        }
    }

    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.reader(&mut l);
        self.clear(&mut l);
        l
    }
}

fn reject_batch(q: &Queue, a: &CommandList, b: &CommandList, reason: &str) {
    let before = q.last_submitted();
    let warnings = WARNINGS.lock().unwrap().len();
    let e = q.try_submit(&[&a.cb, &b.cb]).unwrap_err();
    assert!(e.contains(reason), "{e}");
    assert_eq!(q.last_submitted(), before);
    assert_eq!(WARNINGS.lock().unwrap().len(), warnings);
    assert_eq!(q.take_submission_error(), None);
}

fn ordered(q: &Queue, fmt: u32, explicit: bool) {
    let f = Case::new(q, fmt);
    let mut l = begin(&f.a);
    f.reader(&mut l);
    if explicit {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
    }
    let (state, value) = f.clear(&mut l);
    let image = snapshot(&mut l, &f.new, state);
    let mirror = snapshot(&mut l, &f.mirror, 8);
    l.close().unwrap();
    let before = WARNINGS.lock().unwrap().len();
    if fmt == 10 {
        if !explicit {
            publish(&f.gpu, &f.old);
            decline(q, &l, "matching final handles");
        }
        publish(&f.gpu, &f.new);
    }
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert!(mirror.read() == input(&f.old));
    assert!(image.read() == fill(&f.new, value));
    let warnings = WARNINGS.lock().unwrap();
    assert_eq!(warnings.len() - before, usize::from(!explicit));
    if !explicit {
        assert!(warnings[before].contains("possible indirect SRV read t0 space 0"));
    }
}

#[test]
fn whole_clear_growth() {
    cached_images("handoff::clear_growth::whole_clear_growth", |q| {
        for fmt in [10, 26] {
            ordered(q, fmt, true);
            ordered(q, fmt, false);
        }
        temporal::run(q);
        guards::run(q);
        lifetime::run(q);
    });
}
