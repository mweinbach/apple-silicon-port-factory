//! Each error describes a pair of validated intervals in one submission.
//! Change only final descriptors between retries of the same command list.
use super::*;

const ARRAY_TARGET: [u32; 10] = [2, 5, 0x1688, 0, 0, 1, 0, 1, 0, 0];

fn conflict(q: &Queue, d: &Draw, list: &CommandList, expected: &[&str]) -> (usize, u64) {
    let before = d.slots();
    let error = q.try_submit(&[&list.cb]).unwrap_err();
    assert_eq!(before, d.slots());
    assert_eq!(read::<128>(&d.out), [GUARD; 128]);
    for part in [
        "native descriptor admission for group containing",
        "incompatible overlapping texture mip 0 slice 0",
        "Attachment(0)",
        "shader execution unconfirmed",
    ]
    .into_iter()
    .chain(expected.iter().copied())
    {
        assert!(error.contains(part), "missing {part:?} in {error}");
    }
    eprintln!("{error}");
    let identity = error
        .split_once("texture owner=0x")
        .unwrap()
        .1
        .split_once(',')
        .unwrap()
        .0;
    let (owner, generation) = identity.split_once(" Generation(").unwrap();
    let owner = usize::from_str_radix(owner, 16).unwrap();
    let generation = generation.strip_suffix(')').unwrap().parse().unwrap();
    assert_ne!(owner, 0);
    assert_ne!(generation, 0);
    (owner, generation)
}

fn point(d: &Draw) {
    d.sampler(SamplerDesc {
        filter: 0,
        mip_lod_bias: 0.,
        max_anisotropy: 1,
        ..state()
    });
}

fn layers(mip: u32) -> [u32; 10] {
    [2, 5, 0x1688, 0, mip, 1, 0, 2, 0, 0]
}

fn fixed(q: &Queue, image: &Resource) -> u64 {
    // The vertex stage reads t1. The fragment reads t0. Both table
    // entries are volatile, and the live target has a separate array view.
    let p = super::super::pipeline(
        include_bytes!("../../../fixtures/view_lod.share_vs.dxil"),
        PS,
    );
    let d = Draw::new();
    point(&d);
    d.set(0, image, &layers(1));
    d.set(1, image, &layers(1));
    let list = d.record(&p, SMALL, 0);
    d.set(0, &d.target, &ARRAY_TARGET);
    let ps = format!(
        "Read Fragment {:032x} Srv0 space 0 Table {{ offset: 16, index: 0 }}",
        p.ps.as_ref().unwrap().key
    );
    let owner = conflict(q, &d, &list, &[&ps, "fixed descriptor"]);
    d.set(0, image, &layers(1));
    d.set(1, &d.target, &ARRAY_TARGET);
    let vs = format!(
        "Read Vertex {:032x} Srv1 space 0 Table {{ offset: 16, index: 1 }}",
        p.vs.key
    );
    assert_eq!(owner, conflict(q, &d, &list, &[&vs, "fixed descriptor"]));
    // A released input fails ordinary validation first. It must never
    // inherit the previous attempt's pair or resource identity.
    let released = texture(2, 2, 1, 0);
    d.set(1, &released, &layers(0));
    released.retire_native_access();
    let error = q.try_submit(&[&list.cb]).unwrap_err();
    assert!(error.contains("released"), "{error}");
    assert!(!error.contains("texture owner="), "{error}");
    assert_eq!(read::<128>(&d.out), [GUARD; 128]);
    d.set(1, image, &layers(1));
    // The next table slot can still name the target. Mip 1 is 32 wide,
    // holds red 1, and has green 1 on the sampled second layer.
    d.set(2, &d.target, &ARRAY_TARGET);
    d.check(q, &list, [1., 1., 32., 1.]);
    owner.1
}

fn heap_cases(q: &Queue, image: &Resource, previous: u64) {
    // The low and high halves of root word 0 index the array heap. Root
    // word 2 selects an independent 2D view just beyond that range.
    const N: usize = 1 << 16;
    let p = Arc::new(pipeline(VS, SAMPLES));
    let mut d = Draw::new();
    d.heap = srv::new((N + 1) as u32, true, "indirect selector range").unwrap();
    point(&d);
    let one = super::super::image(q, 1, false);
    for i in 0..N {
        d.set(i, image, &layers(1));
    }
    d.set(1, image, &layers(2));
    d.set(N, &one, &[2, 4, 0x1688, 0, 3, 1, 0, 0]);
    let mut constants = words(5, SMALL);
    constants[2] = N as u32;
    let ib = buffer(&[0, 1, 2]);
    let direct = d.heap_draw(&p, &ib, constants, &d.target);
    d.set(1, &d.target, &ARRAY_TARGET);
    let stage = format!("Read Fragment {:032x} Srv Heap", p.ps.as_ref().unwrap().key);
    let owner = conflict(
        q,
        &d,
        &direct,
        &[&stage, "index: 1 }", "root-selected descriptor"],
    );
    assert_ne!(previous, owner.1);
    d.set(1, image, &layers(2));
    d.set(N - 1, &d.target, &ARRAY_TARGET);
    let expected = [1., 2., 3., 1.];
    d.check(q, &direct, expected);

    // The actual argument buffer selects the same pair as the direct
    // draw. Its GPU patch removes the proof at admission. Two different
    // unselected slots must be reported as candidates on successive tries.
    let args = buffer(&[constants[0], 3, 1, 0, 0]);
    let count = buffer(&[1]);
    let layout =
        IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DRAW, [0; 3])]).unwrap();
    let mut list = d.begin(&p, &d.target);
    list.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 2,
    }]);
    list.gfx_root.set_constants(0, 0, &constants).unwrap();
    list.execute_indirect(&layout, 1, args.gpu_va, None, Some(count.gpu_va))
        .unwrap();
    let list = d.finish(list, &d.target);
    for slot in [N - 1, 511] {
        d.set(slot, &d.target, &ARRAY_TARGET);
        let binding = format!("{stage} {{ index: {slot} }}");
        assert_eq!(
            owner,
            conflict(
                q,
                &d,
                &list,
                &[&binding, "candidate in descriptor range [0, 65536)"]
            )
        );
        d.set(slot, image, &layers(1));
    }
    d.check(q, &list, expected);
}

fn run() {
    let q = Queue::new(ListType::Direct, "texture overlap diagnostics").unwrap();
    let image = image(&q, 2, false);
    let owner = fixed(&q, &image);
    heap_cases(&q, &image, owner);
    converters::assert_no_converters();
}

#[test]
#[ignore = "focused native overlap diagnostics and draw readbacks on Metal 4"]
fn physical() {
    run();
}

#[test]
#[ignore = "cold, loose and sealed native overlap diagnostics on Metal 4"]
fn cache_replay() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        d3d12_metal::metal::device().expect("Metal 4 device");
        return cache_children("view_lod::heap::overlap::cache_replay");
    };
    portable::activate();
    run();
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "{:?} conversions {} disk hits {}",
        p.backend(),
        stats.compiles,
        stats.disk_hits
    );
    if p.backend() == dxil_metal::BackendKind::CacheOnly {
        assert_eq!(stats.compiles, 0);
        assert_eq!(stats.disk_hits, 4);
        if let Some(bundle) = dxil_metal::precompiled::active() {
            assert_eq!(p.converter_fingerprint(), bundle.namespace);
        }
        let rs = root();
        let opts = CompileOptions::default();
        let request = CompileRequest::new(GATHER_TOO, Some(&rs), &opts)
            .stage(dxil_metal::ShaderStage::Fragment);
        let Err(e) = p.compile(&request) else {
            panic!("unseen shader succeeded")
        };
        assert!(e.to_string().contains("cache miss for key"), "{e}");
        assert_eq!(p.stats().compiles, 0);
        eprintln!("expected miss {e}");
    } else {
        assert_eq!(stats.compiles, 4);
        assert_eq!(stats.disk_hits, 0);
        let file = std::path::PathBuf::from(file);
        portable::utility(file.parent().unwrap());
        fs::write(file, p.converter_fingerprint()).unwrap();
    }
    converters::assert_no_converters();
}
