//! Two independently observed indirect commands. The reference is the
//! same two guest shaders with an explicit alias barrier and a real clear.
use super::*;
use d3d12_metal::metal::{cmdlist::TargetView, resource::allocation_info};
use descriptor::sampler_heap as sam;

#[path = "pair/guards.rs"]
mod guards;
#[path = "pair/returning.rs"]
mod returning;

const WRITE: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/tiled_gather_writeTile.cs.dxil");
const SAMPLE: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/tiled_gather_readTile.cs.dxil");
const SMALL: [u32; 3] = [25, 17, 1];
// Enough space between the incoming end and the last rounded page to
// distinguish a whole predecessor check from a check at the boundary.
const WIDE: [u32; 3] = [65, 257, 1];
const BLACK: ClearValue = ClearValue::Float([0.; 4]);
const SEED: ClearValue = ClearValue::Float([2., 4., 8., 16.]);
const READ_WORDS: [u32; 3] = [0, 1, EDGE];

fn dispatch(code: &[u8], reader: bool) -> Dispatch {
    let mut views = vec![
        range(Class::Srv, 5, 0, 1, 0),
        range(Class::Srv, 0, 0, 1, 1),
        range(Class::Uav, 3, 0, 1, 2),
    ];
    if reader {
        views.extend([range(Class::Srv, 1, 0, 1, 3), range(Class::Uav, 7, 0, 1, 4)]);
    }
    let slots = views.len() as u32;
    let rs = signature(
        vec![
            Param::DescriptorTable(views),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
        ],
        vec![],
    );
    let p = Arc::new(
        ComputePipeline::new_with_all_opts(rs, code, "ordered gathers", true, true).unwrap(),
    );
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    Dispatch {
        p,
        h: heap::new(slots, true, "gather tables").unwrap(),
    }
}

fn list(d: &Dispatch, r: &Resource, words: usize) {
    let view = desc(&[0, 1, 5768, 0, 1, 0, words as u32, 4, 0]);
    unsafe { heap::write_srv(d.addr(0), Some(r), Some(&view)).unwrap() };
}

struct Pair {
    f: Case,
    size: [u32; 3],
    sampler: DescriptorHeap,
    writer: Dispatch,
    reader: Dispatch,
    color: Box<Resource>,
    words: Resource,
    next: Resource,
}

fn clear(l: &mut CommandList, r: &Resource, value: ClearValue) {
    l.clear_uav(r, Some(&desc(&[10, 4])), value, &[]).unwrap();
}

fn initialize(l: &mut CommandList, r: &Resource, state: u32, value: ClearValue) {
    let ClearValue::Float(color) = value else {
        unreachable!()
    };
    l.barrier_list(&[transition(r, state, 4)]);
    unsafe {
        l.clear_rtv(&TargetView::rtv(r, None).unwrap(), color, &[])
            .unwrap()
    };
    l.barrier_list(&[transition(r, 4, 8)]);
}

impl Pair {
    fn new(q: &Queue, size: [u32; 3], history: bool) -> Self {
        Self::with_sizes(q, OLD, size, history)
    }

    fn with_sizes(q: &Queue, prior: [u32; 3], size: [u32; 3], history: bool) -> Self {
        // Both aliases start with independent whole copies. Only the
        // additional UAV clear below qualifies as ordered invalidation.
        let f = Case::with_sizes(q, STAMP, false, None, prior, size, None);
        let bytes = |r: &Resource| allocation_info(&r.desc).unwrap().0;
        if prior == WIDE {
            assert!(bytes(&f.old) > bytes(&f.new))
        } else if size == LARGER {
            assert!(bytes(&f.new) > bytes(&f.old))
        } else {
            assert_eq!(bytes(&f.new), bytes(&f.old))
        }
        let color = placed(image(10, PEER, RT | UAV), None);
        let mut l = begin(&f.a);
        initialize(&mut l, &color, 0, SEED);
        initialize(&mut l, &f.mirror, 8, CLEAR);
        if history {
            l.barrier_list(&[transition(&f.old, 0x40, 8)]);
            clear(&mut l, &f.old, CLEAR);
            l.barrier_list(&[transition(&f.old, 8, 0x40)]);
            // A lost race with commit feedback would select the independent
            // empty checks. Wait for a last clear in this same recording.
            history::with_feedback(q, l);
        } else {
            execute(q, l);
        }
        let sampler = sam::new(1, true, "point clamp").unwrap();
        let point = views::SamplerDesc {
            filter: 0,
            address: [3; 3],
            max_anisotropy: 1,
            max_lod: f32::MAX,
            min_lod: -f32::MAX,
            ..Default::default()
        };
        unsafe { sam::write(sampler.cpu_base, &point).unwrap() };
        let writer = dispatch(WRITE, false);
        let reader = dispatch(SAMPLE, true);
        let words = buffer(&[u32::MAX, READ_WORDS[0], READ_WORDS[1], READ_WORDS[2], 0]);
        list(&writer, &f.list, CAP);
        writer.srv(1, &f.mirror);
        writer.uav(2, &f.new);
        list(&reader, &words, READ_WORDS.len());
        reader.srv(1, &f.new);
        reader.uav(2, &color);
        reader.srv(3, &f.mirror);
        reader.uav(4, &f.peer);
        Self {
            f,
            size,
            sampler,
            writer,
            reader,
            color,
            words,
            next: buffer(&[0, 3, 1, 1]),
        }
    }

    fn dispatch(&self, l: &mut CommandList, d: &Dispatch, args: &Resource) {
        l.set_compute_pipeline(d.p.clone());
        l.set_descriptor_heaps(d.h.gpu_base, self.sampler.gpu_base);
        l.compute_root.set_root_signature(d.p.rs.clone()).unwrap();
        l.compute_root.set_table(0, d.h.gpu_base).unwrap();
        l.compute_root.set_table(1, self.sampler.gpu_base).unwrap();
        l.execute_indirect_buffers(
            &plain(),
            1,
            IndirectBuffer::new(args, 4).unwrap(),
            Some(&[0; 12]),
            None,
        )
        .unwrap();
    }

    fn start(&self, l: &mut CommandList, explicit: Option<ClearValue>) {
        self.f.reader(l);
        self.after_reader(l, explicit);
    }

    fn after_reader(&self, l: &mut CommandList, explicit: Option<ClearValue>) {
        let f = &self.f;
        l.barrier_list(&[transition(&f.mirror, 8, 0x40)]);
        f.inputs(l);
        if let Some(value) = explicit {
            l.aliasing_barrier(Some(&f.old), Some(&f.new));
            initialize(l, &f.new, 8, value);
        }
        self.dispatch(l, &self.writer, &f.args);
        l.barrier_list(&[transition(&f.new, 8, 0x40)]);
    }

    fn record(&self, explicit: Option<ClearValue>) -> CommandList {
        let mut l = begin(&self.f.a);
        self.start(&mut l, explicit);
        self.dispatch(&mut l, &self.reader, &self.next);
        l
    }

    fn set(&self, grid: [u32; 3], words: &[u32], next: [u32; 3]) {
        self.f.set(grid, words);
        write(&self.next, &[0, next[0], next[1], next[2]]);
    }

    fn read(&self, q: &Queue, hit: bool) -> Vec<Vec<u8>> {
        // A new Execute reads the known active owner after the checked
        // result. Within the original Execute only the two paths' common
        // permissions may be used.
        let mut l = begin(&self.f.a);
        let active = if hit { &self.f.new } else { &self.f.old };
        let views = [
            snapshot(&mut l, active, 0x40),
            snapshot(&mut l, &self.color, 8),
            snapshot(&mut l, &self.f.peer, 8),
            snapshot(&mut l, &self.f.mirror, 0x40),
        ];
        execute(q, l);
        views.iter().map(Transfer::read).collect()
    }
}

fn check_equal(got: &[u8], want: &[u8]) {
    assert_eq!(got.len(), want.len());
    if let Some(n) = got.iter().zip(want).position(|(a, b)| a != b) {
        panic!("byte {n} was {}, expected {}", got[n], want[n]);
    }
}

fn pixel(v: ClearValue) -> Vec<u8> {
    encode_element(10, v).unwrap()
}

fn pixels([w, h, _]: [u32; 3], mut value: impl FnMut(u32, u32) -> ClearValue) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            out.extend(pixel(value(x, y)));
        }
    }
    out
}

fn positive(
    q: &Queue,
    prior: [u32; 3],
    size: [u32; 3],
    explicit: Option<ClearValue>,
    consume: bool,
) -> Vec<Vec<u8>> {
    let p = Pair::with_sizes(q, prior, size, true);
    // Only the final word of the *executed* prefix is a hit. The
    // independent consumer covers that tile and holes on both sides.
    let mut list = [u32::MAX; CAP];
    list[CAP - 1] = 1;
    let mut l = p.record(explicit);
    l.close().unwrap();
    let before = warnings();
    let gate = Gate::hold(q);
    p.set([0; 3], &[], [0; 3]);
    q.try_submit(&[&l.cb]).unwrap();
    assert_eq!(warnings(), before);
    p.set(
        [CAP as u32, 1, 1],
        &list,
        if consume { [3, 1, 1] } else { [1, 0, 7] },
    );
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), before + usize::from(explicit.is_none()));
    if explicit.is_none() {
        let warnings = WARNINGS.lock().unwrap();
        let msg = &warnings[before];
        for phrase in [
            "Ordered GPU grids [70, 1, 1] (status 1",
            &format!("args {:#x}", p.f.args.gpu_va + 4),
            &format!("args {:#x}", p.next.gpu_va + 4),
            "list[69] = 0x1",
            "Confirmed",
            "transparent black",
        ] {
            assert!(msg.contains(phrase), "{msg}");
        }
    }
    let got = p.read(q, true);
    let fill = explicit.unwrap_or(BLACK);
    let ClearValue::Float(hole) = fill else {
        unreachable!()
    };
    let value = |x: u32, y: u32| {
        if x >= size[0] || y >= size[1] {
            // The reader can load past a smaller source.
            [0.; 4]
        } else if (8..16).contains(&x) && y < 8 {
            [0.25, 0.25, 0.25 + x as f32, 0.25 + y as f32]
        } else {
            hole
        }
    };
    check_equal(
        &got[0],
        &pixels(p.size, |x, y| ClearValue::Float(value(x, y))),
    );
    let touched = |x: u32, y: u32| consume && READ_WORDS.contains(&(x / 8 | ((y / 8) << 16)));
    check_equal(
        &got[1],
        &pixels(PEER, |x, y| {
            if touched(x, y) {
                ClearValue::Float(value(x, y).map(|v| v + 0.5))
            } else {
                SEED
            }
        }),
    );
    let mut peer = peer_bytes();
    for (i, b) in peer.iter_mut().enumerate() {
        let (x, y) = (i as u32 % PEER[0], i as u32 / PEER[0]);
        if touched(x, y) {
            *b = (255. * value(x, y)[0].clamp(0., 1.)).round() as u8;
        }
    }
    check_equal(&got[2], &peer);
    check_equal(&got[3], &pixel(CLEAR).repeat(count(prior)));
    got
}

fn empty(q: &Queue, prior: [u32; 3], size: [u32; 3], history: bool) {
    let p = Pair::with_sizes(q, prior, size, history);
    p.set([23, 0, 1], &[0], [65535, 7, 0]);
    let before = warnings();
    execute(q, p.record(None));
    let msgs = WARNINGS.lock().unwrap()[before..].to_vec();
    assert_eq!(msgs.len(), if history { 1 } else { 2 });
    assert_eq!(msgs[0].contains("Ordered GPU grids"), history);
    for msg in msgs {
        assert!(
            msg.contains("No shader access, initialization or alias transfer"),
            "{msg}"
        );
        assert!(!msg.contains("Confirmed"));
    }
    let got = p.read(q, false);
    let old = if history {
        pixel(CLEAR).repeat(count(prior))
    } else {
        vec![0x34; 8 * count(prior)]
    };
    check_equal(&got[0], &old);
    check_equal(&got[1], &pixel(SEED).repeat(count(PEER)));
    check_equal(&got[2], &peer_bytes());
    check_equal(&got[3], &old);
}

fn fault(grid: [u32; 3], words: &[u32], next: [u32; 3], expected: &str) {
    let q = Queue::new(ListType::Direct, "ordered gather denial").unwrap();
    let p = Pair::new(&q, LARGER, true);
    p.set(grid, words, next);
    let mut l = p.record(None);
    // The consumer's ordinary outputs can be read in either history.
    let color = snapshot(&mut l, &p.color, 8);
    let peer = snapshot(&mut l, &p.f.peer, 8);
    l.close().unwrap();
    let before = warnings();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let e = q.take_submission_error().expect("ordered error");
    eprintln!("expected denial {e}");
    for part in [
        &format!("Ordered GPU grids {grid:?}"),
        &format!("args {:#x}) then {next:?}", p.f.args.gpu_va + 4),
        &format!("args {:#x}", p.next.gpu_va + 4),
        "failed ordered GPU tile check",
        expected,
        "launch [0, 0, 0]",
    ] {
        assert!(e.contains(part), "{e}");
    }
    assert_eq!(warnings(), before);
    check_equal(&color.read(), &pixel(SEED).repeat(count(PEER)));
    check_equal(&peer.read(), &peer_bytes());
    let other = Queue::new(ListType::Direct, "after failed ordered gather").unwrap();
    let mut touch = begin(&p.f.a);
    touch.aliasing_barrier(None, Some(&p.f.new));
    touch.close().unwrap();
    decline(&other, &touch, "failed protected placement");
}

#[test]
fn gather_pair_submission() {
    cached_images("handoff::tiles::pair::gather_pair_submission", |q| {
        guards::run(q);
        returning::run(q);
        fault([1; 3], &[u32::MAX, 0], [1; 3], "status 3");
        fault([0, 1, 1], &[0], [1; 3], "predecessor permits work false");
        fault([1; 3], &[0], [4, 1, 1], "capacity 3");
        fault([1; 3], &[0], [0, 65536, 1], "status 2");
        fault([1; 3], &[0], [1, 1, 2], "status 2");
        fault([1, 2, 1], &[0], [1; 3], "status 2");
        fault([CAP as u32 + 1, 1, 1], &[0], [1; 3], "status 2");
        fault([65536, 0, 1], &[0], [0; 3], "status 2");
        for (prior, size) in [(OLD, SMALL), (OLD, LARGER), (OLD, NEW), (WIDE, NEW)] {
            empty(q, prior, size, true);
            empty(q, prior, size, false);
            let legal = positive(q, prior, size, Some(BLACK), true);
            assert!(positive(q, prior, size, None, true) == legal);
            let changed = positive(q, prior, size, Some(SEED), true);
            assert_ne!(changed[1][..8], legal[1][..8]);
            positive(q, prior, size, None, false);
        }
    });
}
