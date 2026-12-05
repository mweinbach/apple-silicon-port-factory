use super::*;
use crate::vulkan_shader::{Descriptor, DriverAbi, PushRange};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../tests/fixtures/vulkan_compute.rs"]
mod fixture;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "vulkan-store-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compute() -> ProgramRequest {
    ProgramRequest {
        driver: DriverAbi {
            version: [1, 4, 0],
            metadata_version: 0,
            flip_y: true,
            argument_buffers: false,
        },
        stages: vec![StageRequest {
            stage: 32,
            words: fixture::COMPUTE.to_vec(),
            entry: "main".into(),
            specialization: vec![(11, 0x8000_0123)],
        }],
        sets: vec![[3, 7]
            .map(|binding| Descriptor {
                binding,
                kind: 7,
                count: 1,
                stages: 32,
            })
            .to_vec()],
        pushes: vec![PushRange {
            stages: 32,
            offset: 0,
            size: 4,
        }],
        graphics: None,
    }
}

#[test]
fn every_request_input_contributes_before_any_translation() {
    let original = compute();
    let id = request_key(&original).unwrap();
    for change in [
        (|r: &mut ProgramRequest| r.driver.version[2] += 1) as fn(&mut ProgramRequest),
        |r| r.driver.metadata_version += 1,
        |r| r.driver.flip_y = false,
        |r| r.driver.argument_buffers = true,
        |r| r.stages[0].words[2] ^= 1,
        |r| r.stages[0].entry.push('_'),
        |r| r.stages[0].specialization[0].1 ^= 1,
        |r| r.stages[0].specialization.clear(),
        |r| r.sets.push(Vec::new()),
        |r| r.sets[0][0].stages |= 1,
        |r| r.sets[0][0].count += 1,
        |r| r.sets[0][0].kind = 6,
        |r| r.pushes[0].size += 4,
    ] {
        let mut other = original.clone();
        change(&mut other);
        assert_ne!(id, request_key(&other).unwrap());
    }
}

#[test]
fn capture_keeps_originals_and_only_complete_recorded_batches() {
    let tmp = Temp::new();
    let root = &tmp.0;
    let a = compute();
    let mut b = a.clone();
    b.stages[0].specialization.clear();
    assert!(Capture::open(root).is_err());
    let ka = record_request(root, &a).unwrap();
    assert_eq!(ka, record_request(root, &a).unwrap());
    assert!(record_linked(root, &[&a, &b]).is_err());
    let kb = record_request(root, &b).unwrap();
    assert_eq!(Capture::open(root).unwrap().unlinked().len(), 2);
    // Unit-test the writer's post-success callback independently of the ICD.
    record_linked(root, &[&b, &a]).unwrap();
    let capture = Capture::open(root).unwrap();
    assert!(capture.unlinked().is_empty());
    assert_eq!(
        capture.batches(),
        &BTreeSet::from([vec![kb.clone(), ka.clone()]])
    );
    assert_eq!(capture.request(&ka).unwrap(), a);
    assert_eq!(capture.request(&kb).unwrap(), b);
    assert_eq!(names(root).unwrap().len(), 4); // One original, two requests, one batch.
    crate::cache::run_cache_only(|| {
        assert!(record_request(root, &a).is_err());
        assert!(record_linked(root, &[&a]).is_err());
        assert_eq!(capture.request(&ka).unwrap(), a);
    });
    fs::remove_file(root.join(format!("{ka}.request-v1.json"))).unwrap();
    assert!(Capture::open(root)
        .unwrap_err()
        .to_string()
        .contains("missing Vulkan group"));
}

#[test]
fn corrupt_changed_or_redirected_inputs_fail() {
    let tmp = Temp::new();
    let a = compute();
    let id = record_request(&tmp.0, &a).unwrap();
    let capture = Capture::open(&tmp.0).unwrap();
    let module = tmp
        .0
        .join(format!("{}.spv", capture.requests()[&id].stages[0].words));
    fs::write(&module, b"torn").unwrap();
    assert!(capture.request(&id).is_err());
    assert!(Capture::open(&tmp.0).is_err());
    assert!(record_request(&tmp.0, &a).is_err());
    #[cfg(unix)]
    {
        fs::remove_file(&module).unwrap();
        std::os::unix::fs::symlink(tmp.0.join(format!("{id}.request-v1.json")), &module).unwrap();
        assert!(Capture::open(&tmp.0).is_err());
        assert!(record_request(&tmp.0, &a).is_err());
    }
}

#[test]
fn incomplete_capture_and_read_only_build_never_publish() {
    let tmp = Temp::new();
    let root = tmp.0.join("in");
    let out = tmp.0.join("out");
    let target = crate::spirv_metal::MetalTarget::macos(26, 0);
    let a = compute();
    record_request(&root, &a).unwrap();
    let pending = Capture::open(&root).unwrap();
    assert!(rebuild(&pending, &out, target)
        .unwrap_err()
        .to_string()
        .contains("unlinked"));
    record_linked(&root, &[&a]).unwrap();
    let capture = Capture::open(&root).unwrap();
    crate::cache::run_cache_only(|| {
        assert!(rebuild(&capture, &out, target)
            .unwrap_err()
            .to_string()
            .contains("requires source"));
    });
    assert!(rebuild(&capture, &root.join("nested"), target).is_err());
    assert!(!out.exists());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Xcode Metal and the macOS, iOS and Simulator SDKs"]
fn real_offline_libraries_reopen_without_compilation_and_reject_mismatches() {
    use crate::spirv_metal::MetalTarget;
    use crate::vulkan_shader::{compile_program, MSL_COMPILED};

    let tmp = Temp::new();
    let root = tmp.0.join("in");
    let a = compute();
    let mut b = a.clone();
    b.stages[0].specialization.clear();
    let key = record_request(&root, &a).unwrap();
    record_request(&root, &b).unwrap();
    // Exercise the post-link writer. Only the separate Windows tests assert
    // actual driver links and GPU output.
    record_linked(&root, &[&a, &b]).unwrap();
    let capture = Capture::open(&root).unwrap();
    let direct = compile_program(&a).unwrap();
    let mut previous = None;
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let output = tmp.0.join(target.platform.sdk());
        let built = rebuild(&capture, &output, target).unwrap();
        built.verify_rebuild(&capture).unwrap();
        assert!(rebuild(&capture, &output, target).is_err());
        let report = built.link_report(&[&a, &b]).unwrap();
        assert!(built
            .verify_links(built.link_report(&[&a]).unwrap().as_bytes())
            .is_err());
        assert!(built.verify_links(b"".as_slice()).is_err());
        if let Some(old) = previous.replace(report.clone()) {
            assert!(built.verify_links(old.as_bytes()).is_err());
        }
        let original_index = read(&output, INDEX).unwrap();
        let artifact = &built.inventory().groups[&key].stages[0];
        let file = output.join(format!("{}.metallib", artifact.metallib_sha256));
        let original_lib = fs::read(&file).unwrap();
        crate::cache::run_cache_only(|| {
            let store = Store::open(&output).unwrap();
            assert_eq!(store.id(), built.id());
            store.verify_links(report.as_bytes()).unwrap();
            store.verify_capture(&capture).unwrap();
            assert!(store.verify_rebuild(&capture).is_err());
            store.require_target(target).unwrap();
            assert!(store.require_target(MetalTarget::macos(27, 0)).is_err());
            let mut loaded = store.load(&a).unwrap().remove(0);
            assert_eq!(loaded.info, direct[0].info);
            assert_eq!(loaded.words[0], MSL_COMPILED);
            let size = loaded.code_size().unwrap();
            let encoded = bytes(&loaded.words);
            assert_eq!(&encoded[4..size], original_lib);
            assert!(encoded[size..].iter().all(|&b| b == 0));
            loaded.words[5] ^= 4;
            assert!(loaded.code_size().is_err());
            let mut other = a.clone();
            other.sets.push(vec![]);
            assert!(store.load(&other).is_err());
            other = a.clone();
            other.driver.flip_y = !other.driver.flip_y;
            assert!(store.load(&other).is_err());
            other = a.clone();
            other.stages[0].words[2] ^= 1;
            assert!(store.load(&other).is_err());

            let archive = output.join("device.mtl4a");
            fs::write(&archive, []).unwrap();
            assert!(Store::open(&output).is_err());
            fs::remove_file(archive).unwrap();
            fs::remove_file(&file).unwrap();
            assert!(Store::open(&output).is_err());
            assert!(store.load(&a).is_err());
            let mut corrupt = original_lib.clone();
            *corrupt.last_mut().unwrap() ^= 1;
            fs::write(&file, corrupt).unwrap();
            assert!(Store::open(&output).is_err());
            assert!(store.load(&a).is_err());
            fs::write(&file, &original_lib).unwrap();
        });

        // A checksum is not a signature. Deliberately exchange two legal
        // same-entry artifacts in a test copy and recalculate its checksum.
        // The trusted build host can detect this by reproducing the originals.
        let mut changed = parse::<playback::Index>(&original_index).unwrap();
        let mut groups = changed.inventory.groups.values_mut();
        let first = groups.next().unwrap();
        let second = groups.next().unwrap();
        assert_ne!(
            first.stages[0].metallib_sha256,
            second.stages[0].metallib_sha256
        );
        std::mem::swap(&mut first.stages, &mut second.stages);
        changed.sha256 = digest(&json(&changed.inventory).unwrap());
        fs::write(output.join(INDEX), json(&changed).unwrap()).unwrap();
        let inconsistent = Store::open(&output).unwrap();
        assert!(inconsistent.verify_links(report.as_bytes()).is_err());
        assert!(inconsistent.verify_rebuild(&capture).is_err());

        // Even with a fresh outer checksum, inconsistent typed metadata must fail.
        for change in [
            (|i: &mut Inventory| i.compiler.clear()) as fn(&mut Inventory),
            |i| i.source_batches.clear(),
            |i| {
                i.groups.pop_first();
            },
            |i| i.groups.values_mut().next().unwrap().stages.clear(),
            |i| i.groups.values_mut().next().unwrap().request.driver.flip_y = false,
            |i| {
                i.groups.values_mut().next().unwrap().stages[0]
                    .info
                    .workgroup = None
            },
            |i| {
                i.groups.values_mut().next().unwrap().stages[0]
                    .info
                    .workgroup = Some([1024, 2, 1])
            },
            |i| {
                i.groups.values_mut().next().unwrap().stages[0]
                    .info
                    .metal_entry
                    .push('_')
            },
            |i| {
                i.groups.values_mut().next().unwrap().stages[0]
                    .info
                    .used_bindings
                    .push((9, 99))
            },
            |i| i.toolchain = i.toolchain.replace("-fno-fast-math", "-ffast-math"),
            |i| i.toolchain.push_str(" -ffast-math"),
        ] {
            let mut index = parse::<playback::Index>(&original_index).unwrap();
            change(&mut index.inventory);
            index.sha256 = digest(&json(&index.inventory).unwrap());
            fs::write(output.join(INDEX), json(&index).unwrap()).unwrap();
            assert!(Store::open(&output).is_err());
        }
        fs::write(
            output.join(INDEX),
            &original_index[..original_index.len() / 2],
        )
        .unwrap();
        assert!(Store::open(&output).is_err());
        fs::write(output.join(INDEX), original_index).unwrap();
        Store::open(&output).unwrap();
    }

    // A valid first group must not be published if a later request fails.
    // Construct this malformed historical batch at the file API boundary.
    let mut bad = a.clone();
    bad.stages[0].entry = "missing".into();
    assert!(request_key(&bad).unwrap() > key);
    record_request(&root, &bad).unwrap();
    record_linked(&root, &[&a, &bad]).unwrap();
    let changed = Capture::open(&root).unwrap();
    assert!(Store::open(&tmp.0.join("macosx"))
        .unwrap()
        .verify_capture(&changed)
        .is_err());
    let before: BTreeSet<_> = fs::read_dir(&tmp.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let error = rebuild(&changed, &tmp.0.join("partial"), MetalTarget::macos(26, 0)).unwrap_err();
    assert!(error.to_string().contains(&request_key(&bad).unwrap()));
    let after: BTreeSet<_> = fs::read_dir(&tmp.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(before, after);
}
