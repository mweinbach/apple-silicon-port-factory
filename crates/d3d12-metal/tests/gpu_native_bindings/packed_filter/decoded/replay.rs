//! Recreate the original views from a real capture, including a signed
//! typeless volume and sub-block mips. Keep the recorded output intact.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::*;
use d3d12_metal::{
    metal::{heap::Heap, resource::allocation_info},
    types::HeapDesc,
};
use dxil_metal::{BackendKind, CompiledShader};
use std::{path::Path, time::Duration};

const INPUT: [[f32; 4]; 4] = [
    [0.4375, 0.5, 0., 0.],
    [0.5, 0.5, 0., 0.],
    [0.46875, 0.5, 0.5, 0.5],
    [0.5625, 0.5, 1., 3.],
];

fn placed(q: &Queue, src: &Resource) -> (Arc<Heap>, Box<Resource>) {
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&src.desc).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed BC6H",
        )
        .unwrap(),
    );
    let dst = Box::new(Resource::new_placed_default(&heap, 0, &src.desc, "placed cube").unwrap());
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    l.copy_resource(&dst, src).unwrap();
    l.close().unwrap();
    submit(q, &l);
    (heap, dst)
}

fn record(q: &Queue) {
    let p = Probe::with_producer(SHAPES, &INPUT, 5 * INPUT.len(), ShaderProducer::Msc);
    let side = |_: u32, m, x, _, _| usize::from(m != 0 || x >= 4);
    // D3D12 relaxed casting permits both float interpretations. The
    // actual SRV determines the decode, even for placed storage.
    let src = upload_bytes(q, dim::TEXTURE2D, [8, 8, 6], 4, 0, 96, |_, m, x, _, _| {
        unsigned_block(usize::from(m != 0 || x != 0))
    });
    let (_heap, cube) = placed(q, &src);
    let cubes = upload_bytes(q, dim::TEXTURE2D, [8, 8, 6], 4, 0, 95, |_, m, x, _, _| {
        signed_block(usize::from(m != 0 || x != 0))
    });
    let plane = ramp(q, 67, dim::TEXTURE2D, [8, 8, 1], 4, side);
    let planes = ramp(q, 95, dim::TEXTURE2D, [8, 8, 2], 4, side);
    let volume = upload_bytes(q, dim::TEXTURE3D, [8, 8, 2], 4, 0, 94, |_, m, x, _, z| {
        signed_block(usize::from(m != 0 || x != z))
    });
    p.image(0, Some(&cube), &[95, 9, ID, 0, 0, 4]);
    p.image(1, Some(&cubes), &[96, 10, ID, 0, 0, 4, 0, 1]);
    p.image(2, Some(&plane), &[67, 4, ID, 0, 0, 4]);
    p.image(3, Some(&planes), &[95, 5, ID, 0, 0, 4, 1, 1]);
    p.image(4, Some(&volume), &[96, 8, ID, 0, 0, 4]);
    p.sampler(0, state());
    p.read(q, &p.record(INPUT.len() as u32));
}

fn texture(s: &mut Snapshot, which: u32) -> &mut Descriptor {
    s.bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table {
                index,
                descriptor: d @ Descriptor::Texture { .. },
            } if *index == which => Some(d),
            _ => None,
        })
        .unwrap()
}

fn expected(projected: bool) -> Vec<u8> {
    let mut words = Vec::new();
    for [x, _, z, lod] in INPUT {
        let f = f64::from(x) * 8. - 3.5;
        let z = f64::from((z * 2. - 0.5).clamp(0., 1.));
        let sample = |fmt, weight| {
            let [a, b] = endpoints(fmt);
            bits(blend(blend(a, b, weight), b, f64::from(lod).min(1.)))
        };
        let mut row = [
            sample(95, f),
            sample(96, f),
            sample(67, f),
            sample(95, f),
            sample(96, (1. - z) * f + z * (1. - f)),
        ];
        if projected {
            row.swap(0, 1);
            row.swap(2, 3);
        }
        words.extend(row.into_iter().flatten());
    }
    words.push(GUARD);
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

fn check(s: &Snapshot, shader: &CompiledShader, expected: Vec<u8>) -> (usize, Vec<Vec<u8>>) {
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert!(!s.requires_guarded_replay());
    assert_eq!(execute(s, &s.kernel, Layout::Compatible).unwrap(), after);
    let slots = binding_plan(&s.dxil, &s.root_signature).unwrap();
    let i = slots
        .iter()
        .position(|a| a.class == Class::Uav && a.register == 0)
        .unwrap();
    let Binding::Root {
        resource: dst,
        offset: 0,
    } = s.bindings[i]
    else {
        panic!()
    };
    let mut source: Vec<_> = s.resources.iter().map(|r| r.before.clone()).collect();
    source[dst as usize] = expected;
    let got = execute_native(s, shader).unwrap();
    assert_eq!(got, source);
    let diff = got[dst as usize]
        .iter()
        .zip(&after[dst as usize])
        .filter(|(a, b)| a != b)
        .count();
    eprintln!("matched dimensions, native vs recorded differing output bytes {diff}, checked native against source separately");

    (dst as usize, source)
}

fn replay(mut s: Snapshot, shader: &CompiledShader) {
    assert_eq!(s.dxil, SHAPES);
    for (i, storage, typed) in [(0, 96, 95), (1, 95, 96)] {
        let Descriptor::Texture {
            resource,
            origin: Some(ViewDesc::Explicit(w)),
            ..
        } = *texture(&mut s, i)
        else {
            panic!()
        };
        let image = &s.resources[resource as usize];
        assert_eq!(
            (image.desc.Format, w[0], image.placement.is_some()),
            (storage, typed, i == 0)
        );
    }
    let (dst, mut source) = check(&s, shader, expected(false));
    // PFCDSP carries original physical facts. No serialized extension
    // word can grant filtering permission, and no alternate signedness,
    // changed mapping or missing origin may stand in for the recorded view.
    for (mutation, reason) in [
        "invalid or unsupported texture view",
        "recreated D3D view differs",
        "recreated D3D view differs",
        "missing or ambiguous original D3D view",
        "invalid or unsupported texture view",
        "bytes in each image",
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = s.clone();
        let Descriptor::Texture {
            resource,
            metadata,
            origin,
            view,
        } = texture(&mut bad, 4)
        else {
            panic!()
        };
        let r = *resource as usize;
        let Some(ViewDesc::Explicit(w)) = origin else {
            panic!()
        };
        assert_eq!((w[0], *metadata), (96, 0));
        assert_eq!(s.resources[r].desc.Format, 94);
        match mutation {
            0 => *metadata |= 96 << 32,
            1 => w[0] = 95,
            2 => w[2] = 0x1a80,
            3 => *origin = None,
            4 => view.format = d3d12_metal::format::info(98).mtl.0,
            5 => {
                bad.resources[r].before.pop();
            }
            _ => unreachable!(),
        }
        let e = execute_native(&bad, shader).unwrap_err();
        assert!(e.contains(reason), "mutation {mutation} failed with {e}");
    }

    // Only the native guarded interpretation applies to these deliberately
    // mismatched dimensions. The same bytecode and resources are reused.
    for (a, b) in [(0, 1), (2, 3)] {
        let tmp = texture(&mut s, a).clone();
        *texture(&mut s, a) = texture(&mut s, b).clone();
        *texture(&mut s, b) = tmp;
    }
    let s = Snapshot::decode(&s.encode().unwrap()).unwrap();
    assert!(s.requires_guarded_replay());
    assert!(execute(&s, &s.kernel, Layout::Compatible)
        .unwrap_err()
        .contains("guarded native"));
    source[dst] = expected(true);
    assert_eq!(execute_native(&s, shader).unwrap(), source);
}

#[test]
#[ignore = "fresh MSC capture, offline native build, cache-only replay and miss"]
fn snapshot() {
    round_trip("packed_filter::decoded::replay::snapshot", record, replay);
}

#[test]
#[ignore = "fresh 1D and array captures backed by real height-one Metal views"]
fn line_snapshot() {
    round_trip(
        "packed_filter::decoded::replay::line_snapshot",
        |q| storage::lines(q, ShaderProducer::Msc),
        |s, shader| {
            assert_eq!(s.dxil, storage::SWEEP);
            let mut expected = storage::line_expected()
                .into_iter()
                .flatten()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            expected.extend(GUARD.to_le_bytes());
            check(&s, shader, expected);
            // Neither the row count nor the identical Metal resource
            // type proves the logical D3D dimension.
            for i in [0, 1] {
                let mut bad = s.clone();
                let Descriptor::Texture {
                    resource,
                    origin: Some(ViewDesc::Explicit(w)),
                    ..
                } = texture(&mut bad, i)
                else {
                    panic!()
                };
                let resource = *resource as usize;
                assert_eq!(w[1], 2 + i);
                w[1] += 2;
                let err = execute_native(&bad, shader).unwrap_err();
                assert!(
                    err.contains("1D view and resource dimensions disagree"),
                    "{err}"
                );
                let mut bad = s.clone();
                bad.resources[resource].desc.Dimension = dim::TEXTURE2D;
                assert!(bad
                    .validate()
                    .unwrap_err()
                    .contains("invalid or unsupported texture view"));
            }
        },
    );
}

fn round_trip(name: &str, record: fn(&Queue), replay: fn(Snapshot, &CompiledShader)) {
    let file = env::current_dir().unwrap().join("matched.pfd");
    if let Ok(phase) = env::var("PORT_TEST_NATIVE_CHILD") {
        if phase == "record" {
            let q = Queue::new(ListType::Direct, "decoded snapshot").unwrap();
            record(&q);
            assert_eq!(wait_for_capture(Duration::from_secs(30)).unwrap(), file);
            return;
        }
        let s = Snapshot::load(&file).unwrap();
        let compiled = s.compile_native_identified();
        if phase == "miss" {
            let Err(e) = compiled else {
                panic!("accepted an empty cache")
            };
            assert!(e.contains("precompiled shader cache miss"), "{e}");
            eprintln!("{e}");
        } else {
            let (shader, namespace, backend) = compiled.unwrap();
            assert_eq!(
                backend,
                if phase == "cold" {
                    BackendKind::InProcess
                } else {
                    BackendKind::CacheOnly
                }
            );
            if phase == "cold" {
                fs::write("namespace", namespace).unwrap();
            }
            replay(s, &shader);
        }
        converters::assert_no_converters();
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "decoded-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    for phase in ["record", "cold", "cached", "miss"] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            name,
            "--test-threads=1",
            "--nocapture",
        ])
        .current_dir(&dir)
        .env("PORT_TEST_NATIVE_CHILD", phase)
        .env(
            "PORT_SHADER_COMPILER",
            if phase == "record" { "msc" } else { "native" },
        )
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env(
            "PORT_SHADER_CACHE",
            dir.join(if phase == "miss" { "empty" } else { "shaders" }),
        )
        .env("PORT_PSO_CACHE", dir.join("psos"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
        .env_remove("PORT_D3D12_DISPATCH_TRIGGER")
        .env_remove("PORT_D3D12_DISPATCH_GROUPS")
        .env_remove("PORT_D3D12_DISPATCH_RECIPE");
        if phase == "record" {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join("matched.pfd"))
                .env("PORT_D3D12_DISPATCH_INDEX", "0");
        } else {
            cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("missing"));
        }
        if matches!(phase, "cached" | "miss") {
            cmd.env("PORT_SHADER_BACKEND", "cache-only").env(
                "PORT_SHADER_FINGERPRINT",
                fs::read_to_string(dir.join("namespace")).unwrap(),
            );
        }
        assert!(cmd.status().unwrap().success(), "{phase} child failed");
    }
    fs::remove_dir_all(dir).unwrap();
}
