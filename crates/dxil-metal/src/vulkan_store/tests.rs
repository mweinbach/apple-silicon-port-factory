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
