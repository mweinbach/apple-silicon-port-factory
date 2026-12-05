use super::*;

struct Trio {
    src: Resource,
    copy: Resource,
    replacement: Resource,
}
impl Trio {
    fn new() -> Self {
        let size = allocation_info(&texture_desc(LARGE, 20)).unwrap().0;
        let h = storage(size + 65536);
        Self {
            src: placed(&h, 65536, texture_desc(SMALL, 19)),
            copy: placed(&storage(size), 0, texture_desc(SMALL, 19)),
            replacement: placed(&h, 65536, texture_desc(LARGE, 20)),
        }
    }

    fn producer(&self, a: &CommandAllocator, stencil: Option<u8>) -> CommandList {
        let mut l = list(a);
        initialize(&mut l, &self.src);
        l.copy_resource(&self.copy, &self.src).unwrap();
        whole(&mut l, &self.replacement, 0.625, stencil);
        l.close().unwrap();
        l
    }
}

fn compute(a: &CommandAllocator, reader: &Reader, out: &Resource) -> CommandList {
    let mut l = list(a);
    reader.dispatch(&mut l, out);
    l.close().unwrap();
    l
}

fn check(out: &Resource) {
    assert_eq!(
        read::<10>(out),
        [GUARD, 37, 37, 37, 37, 213, 213, 213, 213, GUARD]
    );
}

fn test_only(a: &CommandAllocator, src: &Resource, color: &Resource) -> CommandList {
    let root = signature(vec![], vec![]);
    let p = pipeline(
        &root,
        include_bytes!("../../../fixtures/placed_stencil.ps.dxil"),
        DepthStencilState {
            depth_compare: MTLCompareFunction::Less,
            depth_write: false,
            ..DepthStencilState::without_depth_stencil()
        },
        20,
        1,
    );
    let mut l = begin(a, 0, &root, TargetView::rtv(color, None).unwrap(), dsv(src));
    l.set_graphics_pipeline(p);
    l.draw(3, 1, 0, 0).unwrap();
    l.close().unwrap();
    l
}

pub(super) fn exercise(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let r = Trio::new();
    let (one, two) = (buffer(&[GUARD; 10]), buffer(&[GUARD; 10]));
    reader.select(&r.copy);
    let first = compute(&a, reader, &one);
    let mut second = compute(&a, reader, &two);
    let color = color_target(r.src.desc);
    let draw = test_only(&a, &r.src, &color);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut second, 0);
    let producer = r.producer(&a, Some(91));
    reader.select(&r.src);
    let hold = Fence::new(0).unwrap();
    let signal = Fence::new(0).unwrap();
    q.wait(&hold, 1);
    let p = q.try_submit(&[&producer.cb]);
    q.signal(&signal, 3);
    let b = q.try_submit(&[&first.cb]);
    let d = q.try_submit(&[&draw.cb]);
    let c = q.try_submit_prepared(batch);
    let pending = signal.completed();
    hold.signal_cpu(1);
    p.unwrap();
    b.unwrap();
    d.unwrap();
    assert_eq!(c.unwrap().submitted_cbs, 1);
    q.wait_idle();
    assert_eq!(pending, 0);
    assert_eq!(signal.completed(), 3);
    assert_eq!(q.take_submission_error(), None);
    check(&one);
    check(&two);
    assert_eq!(warnings().len(), 4);
    let saved = Image::new(&r.copy.desc);
    let final_image = Image::new(&r.replacement.desc);
    let mut inspect = list(&a);
    saved.copy(&mut inspect, &r.copy, 0x400);
    final_image.copy(&mut inspect, &r.replacement, DS_WRITE);
    inspect.close().unwrap();
    q.try_submit(&[&inspect.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    saved.check(|x| if x < 4 { (0.25, 37) } else { (0.75, 213) });
    final_image.check(|_| (0.625, 91));
}
