//! Preserve real writes in a stock reference capture. Only its exact recorded
//! kernel or its checked native build may use the conditional relocations.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::{
    execute, execute_native, wait_for_capture, Binding, Descriptor, Layout, Snapshot, TimedReplay,
    ViewDesc,
};
use std::{path::Path, time::Duration};

#[test]
#[ignore = "requires Metal 4, MSC and the offline Metal compiler"]
fn original_writes() {
    if let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") {
        let file = Path::new(&file);
        if env::var_os("PORT_D3D12_DISPATCH_CAPTURE").is_some() {
            record(file);
        } else {
            replay(file);
        }
        return;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "axis-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir_all(&root).unwrap();
    for case in ["zero", "null", "numeric", "changed", "failed"] {
        let file = root.join(case);
        for run in ["msc", "native", "hit", "miss"] {
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                "axis::replay::original_writes",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("PORT_TEST_NATIVE_CHILD", &file)
            .env(
                "PORT_SHADER_CACHE",
                root.join(if run == "miss" { "empty" } else { "shaders" }),
            )
            .env("PORT_PSO_CACHE", root.join("psos"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_MANIFEST", "0")
            .env("PORT_SHADER_MANIFEST", "0")
            .env("PORT_SHADER_BACKEND", "inprocess")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
            .env_remove("PORT_D3D12_DISPATCH_TRIGGER")
            .env_remove("PORT_D3D12_DISPATCH_TEXTURE_SUBSET")
            .env_remove("PORT_D3D12_DISPATCH_RECIPE")
            .env("PORT_D3D12_DISPATCH_GROUPS", "1,1,1")
            .env("PORT_D3D12_DISPATCH_INDEX", "0");
            if run == "msc" {
                cmd.env("PORT_SHADER_COMPILER", "msc")
                    .env("PORT_D3D12_DISPATCH_CAPTURE", &file);
            } else {
                cmd.env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"));
                if run == "native" {
                    cmd.env("PORT_SHADER_COMPILER", "native");
                } else {
                    cmd.env_remove("PORT_SHADER_COMPILER")
                        .env("PORT_SHADER_BACKEND", "cache-only")
                        .env(
                            "PORT_SHADER_FINGERPRINT",
                            fs::read_to_string(root.join("namespace")).unwrap(),
                        );
                }
            }
            assert!(cmd.status().unwrap().success(), "{case} {run}");
            if matches!(case, "changed" | "failed") {
                assert!(!file.exists());
                break;
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

fn record(file: &Path) {
    let q = Queue::new(ListType::Direct, "record fixed SRVs").unwrap();
    let f = Fixture::new();
    let null = || unsafe {
        heap::write_srv(f.addr(1), None, Some(&desc(&[42, 1, 0x1688, 0, 0, 0, 16]))).unwrap();
    };
    if file.ends_with("null") {
        null();
        unsafe {
            heap::write_srv(
                f.addr(4),
                None,
                Some(&desc(&[42, 5, 0x1688, 0, 0, 1, 0, 1])),
            )
            .unwrap();
        }
    } else if file.ends_with("numeric") {
        unsafe {
            heap::write_srv(f.addr(1), None, Some(&desc(&[41, 4, 0x1688, 0, 0, 1]))).unwrap();
            heap::write_srv(f.addr(4), None, Some(&desc(&[42, 4, 0x1688, 0, 0, 1]))).unwrap();
        }
    } else if file.ends_with("failed") {
        let staging = heap::new(1, false, "failed staging").unwrap();
        unsafe {
            heap::write_srv(staging.cpu_base, Some(&f.typed), None).unwrap_err();
            heap::copy(f.addr(1), staging.cpu_base, 1);
        }
    } else {
        // A raw zero overwrite has no known D3D type and the destination
        // is no longer untouched. The other slot is still fresh.
        put(&f.h, 1, [0; 24]);
        descriptor::bump_desc_heap_range(f.addr(1), 24);
    }
    let l = f.record(1, 3);
    let changed = file.ends_with("changed");
    if changed {
        // The bytes do not change. Submission must still reject the file.
        null();
    }
    f.expect(&q, &l, &[419, 433, 430, 444]);
    let result = wait_for_capture(Duration::from_secs(30));
    if changed {
        let e = result.unwrap_err();
        assert!(e.contains("description changed"), "{e}");
    } else if file.ends_with("failed") {
        let e = result.unwrap_err();
        assert!(e.contains("descriptor creation failed"), "{e}");
    } else {
        assert_eq!(result.unwrap(), file);
    }
}

fn at(s: &mut Snapshot, n: u32) -> &mut Descriptor {
    s.bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table { index, descriptor } if *index == n => Some(descriptor),
            _ => None,
        })
        .unwrap()
}

fn replay(file: &Path) {
    let mut s = Snapshot::load(file).unwrap();
    assert_eq!(s.dxil, DXIL);
    assert_eq!(s.groups, [1, 1, 1]);
    assert_eq!(Snapshot::decode(&s.encode().unwrap()).unwrap(), s);
    if file.ends_with("zero") {
        assert_eq!(
            *at(&mut s, 1),
            Descriptor::ZeroFixedSrv { untouched: false }
        );
        assert_eq!(*at(&mut s, 4), Descriptor::ZeroFixedSrv { untouched: true });
    } else if file.ends_with("numeric") {
        assert!(matches!(
            at(&mut s, 1),
            Descriptor::NullOtherSrv([41, 4, ..])
        ));
        assert!(matches!(
            at(&mut s, 4),
            Descriptor::NullFixedTextureSrv([42, 4, ..])
        ));
    } else {
        assert!(matches!(
            at(&mut s, 1),
            Descriptor::NullBufferSrv([42, 1, ..])
        ));
        assert!(matches!(
            at(&mut s, 4),
            Descriptor::NullOtherSrv([42, 5, ..])
        ));
    }
    let Descriptor::Buffer {
        resource,
        texture: Some(_),
        origin: Some(ViewDesc::Explicit([42, 1, ..])),
        ..
    } = *at(&mut s, 2)
    else {
        panic!("missing original typed buffer");
    };
    let before = &s.resources[resource as usize].before;
    assert_eq!(before, &53u32.to_le_bytes().repeat(16));
    let native = s.compile_native_identified();
    if Path::new(&env::var_os("PORT_SHADER_CACHE").unwrap()).ends_with("empty") {
        let e = native.unwrap_err();
        assert!(e.contains("precompiled shader cache miss for key"), "{e}");
        eprintln!("expected {e}");
        converters::assert_no_converters();
        return;
    }
    let (shader, namespace, backend) = native.unwrap();
    eprintln!("fixed replay {backend:?}");
    if backend == dxil_metal::BackendKind::InProcess {
        fs::write(file.parent().unwrap().join("namespace"), namespace).unwrap();
    } else {
        assert_eq!(backend, dxil_metal::BackendKind::CacheOnly);
    }
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert!(s.resources.iter().any(|r| r.before != r.after));
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    let mut timed = TimedReplay::new(&s).unwrap();
    assert!(timed
        .prepare_linear(&shader)
        .unwrap_err()
        .contains("conditional"));
    let index = timed.prepare_native(shader.clone()).unwrap();
    for i in [index, TimedReplay::RECORDED, index] {
        assert_eq!(timed.sample(i).unwrap().1, after);
    }
    let mut other = s.kernel.clone();
    other.entry.push('_');
    assert!(execute(&s, &other, Layout::Compatible)
        .unwrap_err()
        .contains("conditional"));
    assert!(execute(&s, &s.kernel, Layout::Linear(&[]))
        .unwrap_err()
        .contains("conditional"));
    let mut altered = (*shader).clone();
    altered.metallib.push(0);
    assert!(execute_native(&s, &altered)
        .unwrap_err()
        .contains("exact native artifact"));
    let bad = |change: fn(&mut Snapshot)| {
        let mut copy = s.clone();
        change(&mut copy);
        assert!(copy.encode().is_err());
        assert!(execute(&copy, &copy.kernel, Layout::Compatible).is_err());
        assert!(execute_native(&copy, &shader).is_err());
        assert!(TimedReplay::new(&copy).is_err());
    };
    bad(|s| s.groups[2] = 2);
    bad(|s| s.kernel.threads[2] = 1);
    bad(|s| *at(s, 0) = at(s, 1).clone());
    bad(|s| *at(s, 3) = at(s, 2).clone());
    bad(|s| {
        if let Descriptor::Buffer { metadata, .. } = at(s, 2) {
            *metadata ^= 1
        }
    });
    bad(|s| {
        if let Descriptor::Buffer { origin, .. } = at(s, 2) {
            *origin = None
        }
    });
    bad(|s| {
        if let Descriptor::Buffer {
            origin: Some(ViewDesc::Explicit(w)),
            ..
        } = at(s, 2)
        {
            w[6] -= 1
        }
    });
    bad(|s| {
        if let Descriptor::Buffer {
            texture: Some(t), ..
        } = at(s, 2)
        {
            t.view.swizzle ^= 1
        }
    });
    bad(|s| {
        if let Descriptor::Buffer { resource, .. } = *at(s, 2) {
            s.resources[resource as usize].after[0] ^= 1
        }
    });
    bad(|s| {
        let Descriptor::Buffer { resource, .. } = *at(s, 2) else {
            unreachable!()
        };
        if let Descriptor::Buffer { resource: uav, .. } = at(s, 5) {
            *uav = resource;
        }
    });
    converters::assert_no_converters();
}
