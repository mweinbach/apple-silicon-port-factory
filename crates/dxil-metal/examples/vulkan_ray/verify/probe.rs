//! Authored controls, including real intersection, any-hit and callable stages.
use super::*;
use gpu::*;
use ray::{BufferView as View, Resource as R};

pub fn build(root: &Path, out: &Path, validator: &str, tools: &MetalToolchain) {
    let names = [
        "probe.rgen",
        "probe.rmiss",
        "probe.rchit",
        "probe.rahit",
        "probe.rint",
        "probe.rcall",
        "wrong.rmiss",
        "extra_lane.rchit",
    ];
    let words = names.map(|f| stage_words(&root.join(format!("{f}.spv")), validator));
    let stages: Vec<_> = words
        .iter()
        .enumerate()
        .map(|(i, w)| Stage {
            words: w,
            model: program::entries(w).unwrap()[0].0,
            entry: "main",
            specialization: if i == 0 { &[(5, 13)] } else { &[] },
        })
        .collect();
    let mut bad = stages[..6].to_vec();
    bad[1] = stages[6];
    match ray::translate(&bad) {
        Err(Failure::Invalid(s)) if s.contains("no compatible miss payload") => {}
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("linked wrong miss"),
    }
    bad[1] = stages[1];
    bad[2] = stages[7];
    bad.remove(4);
    assert!(
        matches!(ray::translate(&bad),Err(Failure::Invalid(s)) if s.contains("triangle attribute reads unavailable lane")),
        "triangle accepted attribute.z"
    );
    assert!(
        matches!(ray::translate(&stages[4..5]),Err(Failure::Unsupported(s)) if s.contains("needs other shader records")),
        "report without a hit group"
    );
    save(
        out,
        "probe-box",
        ray::translate(&stages[..6]).unwrap(),
        tools,
    );
    let triangle = [stages[0], stages[1], stages[2], stages[3], stages[5]];
    save(
        out,
        "probe-triangle",
        ray::translate(&triangle).unwrap(),
        tools,
    );
    // The caller selects one triangle record with all shader slots unused.
    // Still require an actual record and preserve every incoming payload word.
    let no_hit_shader = [stages[0], stages[1], stages[5]];
    assert!(ray::translate(&no_hit_shader).is_err());
    let zero = ray::Groups {
        miss: vec![1],
        hit: vec![ray::HitGroup::default()],
        callable: vec![2],
    };
    save(
        out,
        "probe-zero",
        ray::translate_groups(&no_hit_shader, &zero).unwrap(),
        tools,
    );
    let groups = ray::Groups {
        miss: vec![1, 1],
        hit: vec![
            ray::HitGroup {
                closest: Some(2),
                any: Some(3),
                intersection: Some(4)
            };
            2
        ],
        callable: vec![5, 5],
    };
    save(
        out,
        "probe-records",
        ray::translate_groups(&stages[..6], &groups).unwrap(),
        tools,
    );
    let mixed = ray::Groups {
        miss: vec![1, 6],
        hit: vec![
            ray::HitGroup {
                closest: Some(2),
                any: Some(3),
                intersection: None,
            },
            groups.hit[0].clone(),
            groups.hit[1].clone(),
        ],
        callable: vec![5],
    };
    save(
        out,
        "probe-mixed",
        ray::translate_groups(&stages[..7], &mixed).unwrap(),
        tools,
    );
    save(
        out,
        "probe-any",
        ray::translate(&stages[3..4]).unwrap(),
        tools,
    );
    save(
        out,
        "probe-call",
        ray::translate(&stages[5..6]).unwrap(),
        tools,
    );
    let depth = ["depth.rgen.spv", "depth.rcall.spv"].map(|name| root.join(name));
    save(
        out,
        "probe-depth",
        group(&depth, validator, None).unwrap(),
        tools,
    );
}

pub fn check(gpu: &Gpu, p: &Program, name: &str) {
    match name {
        "probe-depth" => return depth(gpu, p),
        "probe-mixed" => return mixed(gpu, p),
        "probe-any" | "probe-call" => return single(gpu, p, name),
        "probe-zero" | "probe-triangle" | "probe-box" | "probe-records" => {}
        _ => panic!("unknown control {name}"),
    }
    let boxes = name != "probe-triangle" && name != "probe-zero";
    let repeated = name == "probe-records";
    let scene = gpu.scene(boxes, false, 0., 9);
    let opaque = gpu.scene(boxes, true, 0., 9);
    let run = |s: &Scene,
               flags,
               mask,
               offset,
               lo: f32,
               hi: f32,
               early,
               call,
               base,
               expect: Option<[u32; 4]>| {
        let initial = [0xcccc_cccc; 12];
        let result = gpu.buffer(&initial);
        let miss = if repeated { 0x10001 } else { 0 };
        let pc = gpu.buffer(&[
            flags,
            mask,
            offset,
            0,
            lo.to_bits(),
            hi.to_bits(),
            miss,
            call,
        ]);
        let params = gpu.buffer(&[early]);
        let alternate = gpu.buffer(&[1]);
        let bias = gpu.buffer(&[37]);
        let more = gpu.buffer(&[71]);
        let span = |b| Some(View::whole(b));
        let h = if boxes { span(&params) } else { None };
        let records = if repeated {
            vec![
                None,
                None,
                None,
                h,
                span(&alternate),
                span(&bias),
                span(&more),
            ]
        } else {
            vec![None, None, h, span(&bias)]
        };
        let bases = [base];
        let bindings = p
            .plan
            .bindings
            .iter()
            .map(|b| match (b.kind, b.set, b.binding) {
                (ray::Kind::Scene, Some(2), Some(0)) => R::Scene {
                    top: &s.top,
                    bases: &bases,
                    has_boxes: boxes,
                    has_position_data: false,
                },
                (ray::Kind::Storage, Some(2), Some(3)) => R::Buffer(View::whole(&result)),
                (ray::Kind::Push, None, None) => R::Buffer(View::whole(&pc)),
                _ => panic!("unexpected {b:?}"),
            })
            .collect();
        let launch = ray::Launch {
            grid: [2, 1, 1],
            bindings,
            physical: vec![],
            records,
            invocations: None,
        };
        let status = gpu.dispatch(p, Some(s), launch);
        let Some(mut expected) = expect else {
            fault(status, if early > 127 { 16 } else { 2 });
            return;
        };
        status.unwrap();
        let values = read(&result);
        println!("flags={flags:#x} mask={mask:#x} offset={offset} lo={lo} hi={hi} early={early} call={call} base={base} -> {:?}",&values[..4]);
        expected[0] += 13 + if call == 0 { 37 } else { 71 };
        assert_eq!(values[..4], expected);
        expected[3] += 1;
        assert_eq!(values[4..8], expected);
        assert_eq!(values[8..], initial[8..]);
    };
    let miss = [100, 5, 90, 11];
    run(&scene, 0, 1, 0, 0., 9., 0, 0, 0, Some(miss));
    run(&scene, 0, 0x15a, 9, 0., 9., 0, 0, 0, None);
    run(&scene, 0, 0x5a, 0, 0., 9., 0, 9, 0, None);
    if name == "probe-zero" {
        // Two real hits leave (13,5,7,11) intact before the callable adds
        // its record bias and lane index. The masked miss above still runs.
        for s in [&scene, &opaque] {
            run(s, 0, 0x5a, 0, 0., 9., 0, 0, 0, Some([0, 5, 7, 11]));
        }
        return;
    }
    if repeated {
        run(
            &scene,
            0,
            0x5a,
            0x11,
            0.,
            9.,
            0,
            1,
            0,
            Some([7, 19, 160, 24]),
        );
        run(&scene, 0, 0x5a, 0, 0., 9., 0, 0, 1, Some([7, 19, 160, 24]));
    } else if boxes {
        run(&scene, 0, 0x5a, 0, 0., 9., 128, 0, 0, None);
        let ordinary = [6, 18, 128, 25];
        let first = [5, 5, 432, 21];
        run(&scene, 0, 0x15a, 0x10, 0., 9., 0, 0, 0, Some(ordinary));
        run(&scene, 0, 0x5a, 0, 0., 9., 1, 0, 0, Some([7, 19, 160, 24]));
        run(&scene, 4, 0x5a, 0, 0., 9., 0, 0, 0, Some([6, 17, 128, 25]));
        run(&scene, 8, 0x5a, 0, 0., 9., 0, 0, 0, Some([0, 18, 7, 11]));
        run(&scene, 2, 0x5a, 0, 0., 9., 0, 0, 0, Some([100, 8, 90, 11]));
        run(&scene, 1, 0x5a, 0, 0., 9., 0, 0, 0, Some(first));
        run(&opaque, 0, 0x5a, 0, 0., 9., 0, 0, 0, Some(first));
        run(&scene, 0, 0x5a, 0, 2., 2., 0, 0, 0, Some([6, 16, 128, 25]));
    } else {
        // Rotating the +Z ray onto -Z reverses X. The signed Vulkan
        // ray-space area is positive (back) unless FLIP_FACING is set.
        let flipped = gpu.scene_flags(false, false, 0., 9, 2);
        run(
            &flipped,
            16,
            0x5a,
            0,
            0.,
            9.,
            0,
            0,
            0,
            Some([254, 16, 20, 25]),
        );
        run(&flipped, 32, 0x5a, 0, 0., 9., 0, 0, 0, Some(miss));
        run(&scene, 16, 0x5a, 0, 0., 9., 0, 0, 0, Some(miss));
        run(&scene, 0, 0x5a, 0, 0., 9., 0, 0, 0, Some([255, 16, 20, 25]));
        run(&opaque, 0, 0x5a, 0, 0., 9., 0, 0, 0, Some([255, 5, 20, 25]));
        run(&opaque, 2, 0x5a, 0, 0., 9., 0, 0, 0, Some([100, 6, 90, 11]));
        run(&scene, 0, 0x5a, 0, 2., 9., 0, 0, 0, Some(miss));
        run(&scene, 0, 0x5a, 0, 0., 2., 0, 0, 0, Some([100, 5, 20, 11]));
    }
}

fn fault(result: Result<(), String>, bit: u32) {
    let err = result.unwrap_err();
    assert!(
        err.contains(&format!("ray dispatch faults {bit:#x},")),
        "{err}"
    );
}

fn depth(gpu: &Gpu, p: &Program) {
    let run = |values: &[u32]| {
        let b = gpu.buffer(values);
        let launch = ray::Launch {
            grid: [values.len() as u32, 1, 1],
            bindings: vec![R::Buffer(View::whole(&b))],
            physical: vec![],
            records: vec![],
            invocations: None,
        };
        (gpu.dispatch(p, None, launch), read(&b))
    };
    let (status, actual) = run(&[1, 2, 3]);
    status.unwrap();
    assert_eq!(actual, [2, 8, 28]);
    run(&[ray::MAX_DEPTH]).0.unwrap();
    fault(run(&[ray::MAX_DEPTH + 1]).0, 8);
    let b = gpu.buffer(&[1, 2]);
    let launch = || ray::Launch {
        grid: [2, 1, 1],
        bindings: vec![R::Buffer(View::whole(&b))],
        physical: vec![],
        records: vec![],
        invocations: None,
    };
    // The volume alone cannot distinguish these launch shapes.
    fault(gpu.dispatch_grid(p, None, [1, 2, 1], launch()), 128);
    for grid in [[0, 1, 1], [u32::MAX, 2, 1]] {
        let mut bad = launch();
        bad.grid = grid;
        assert!(gpu
            .dispatch(p, None, bad)
            .unwrap_err()
            .contains("grid volume"));
    }
    let mut short = launch();
    short.bindings[0] = R::Buffer(ray::BufferView {
        buffer: &b,
        offset: 0,
        bytes: 4,
    });
    fault(gpu.dispatch(p, None, short), 1);
    let mut past = launch();
    past.bindings[0] = R::Buffer(ray::BufferView {
        buffer: &b,
        offset: 4,
        bytes: 8,
    });
    assert!(gpu
        .dispatch(p, None, past)
        .unwrap_err()
        .contains("alignment or extent"));
}

fn single(gpu: &Gpu, p: &Program, name: &str) {
    let stride = ray::INVOCATION_WORDS as usize;
    let call = name == "probe-call";
    let bias = gpu.buffer(&[17]);
    let mut input = vec![0; stride * 3];
    let mut expected = input.clone();
    for (i, kind) in [5, 6, 7].into_iter().enumerate() {
        let start = i * stride;
        input[start + 20] = kind;
        expected[start + 20] = kind;
        if call {
            expected[start + 65] = 17;
            expected[start + 68] = i as u32;
        } else {
            expected[start + 21] = i as u32;
            expected[start + 66] = if kind == 6 { 11 } else { 1 };
        }
    }
    let frames = gpu.buffer(&input);
    let launch = ray::Launch {
        grid: [3, 1, 1],
        bindings: vec![],
        physical: vec![],
        records: if call {
            vec![Some(View::whole(&bias))]
        } else {
            vec![]
        },
        invocations: Some(View::whole(&frames)),
    };
    if call {
        let bad = ray::Launch {
            grid: launch.grid,
            bindings: vec![],
            physical: vec![],
            records: vec![None],
            invocations: launch.invocations,
        };
        assert!(gpu
            .dispatch(p, None, bad)
            .unwrap_err()
            .contains("missing record data"));
    }
    let bad = ray::Launch {
        grid: [4, 1, 1],
        bindings: vec![],
        physical: vec![],
        records: launch.records.clone(),
        invocations: launch.invocations,
    };
    assert!(gpu
        .dispatch(p, None, bad)
        .unwrap_err()
        .contains("alignment or extent"));
    gpu.dispatch(p, None, launch).unwrap();
    assert_eq!(read(&frames), expected);
}

fn mixed(gpu: &Gpu, p: &Program) {
    let scene = gpu.mixed();
    let result = gpu.buffer(&[0; 4]);
    let ordinary = gpu.buffer(&[0]);
    let terminate = gpu.buffer(&[1]);
    let bias = gpu.buffer(&[37]);
    let run = |flags, mask, stride, miss| {
        let pc = gpu.buffer(&[flags, mask, 0, stride, 0, 9f32.to_bits(), miss, 0]);
        let bindings = p
            .plan
            .bindings
            .iter()
            .map(|b| match b.kind {
                ray::Kind::Scene => R::Scene {
                    top: &scene.top,
                    bases: &[0, 1],
                    has_boxes: true,
                    has_position_data: false,
                },
                ray::Kind::Storage => R::Buffer(View::whole(&result)),
                ray::Kind::Push => R::Buffer(View::whole(&pc)),
                _ => unreachable!(),
            })
            .collect();
        let records = vec![
            None,
            None,
            None,
            None,
            Some(View::whole(&ordinary)),
            Some(View::whole(&terminate)),
            Some(View::whole(&bias)),
        ];
        let launch = ray::Launch {
            grid: [1; 3],
            bindings,
            physical: vec![],
            records,
            invocations: None,
        };
        gpu.dispatch(p, Some(&scene), launch).map(|_| read(&result))
    };
    assert_eq!(run(0, 1, 0, 0).unwrap(), [305, 16, 20, 25]);
    assert_eq!(run(0, 2, 0, 0).unwrap(), [56, 18, 128, 363]);
    assert_eq!(run(0, 2, 17, 0).unwrap(), [57, 19, 160, 362]);
    // Our permitted traversal order visits triangles first. The closer box
    // wins and the nonopaque case also retains the earlier triangle effects.
    assert_eq!(run(1, 3, 0, 0).unwrap(), [55, 5, 432, 359]);
    assert_eq!(run(0, 3, 1, 0).unwrap(), [57, 30, 160, 362]);
    // A dynamic miss index must match at invocation, including shape, even
    // though the two layouts have the same word count.
    fault(run(0, 0, 0, 1).map(drop), 4);
    fault(run(3, 1, 0, 0).map(drop), 16);
}
