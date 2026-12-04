use super::*;
use crate::cache::cache_only_tests::dummy_compiled;
use std::{fs, sync::Barrier};

fn cache(name: &str, memory_limit_bytes: u64) -> ShaderCache {
    let dir = std::env::temp_dir().join(format!(
        "shader-reuse-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir),
            memory_limit_bytes,
        },
        "reuse-test",
    )
}

fn request(
    cache: &ShaderCache,
    exact: u128,
    work: u128,
    build: impl FnOnce() -> Result<CompiledShader, Error>,
) -> Output<CompiledShader> {
    cache.get_or_build(exact, None, || cache.build_shared(exact, work, build))
}

fn fixture() -> Result<CompiledShader, Error> {
    // Cache codec fixture only. No device is given these bytes.
    Ok(dummy_compiled(0, ShaderStage::Vertex, &[5; 256]))
}

#[test]
fn concurrent_materialization_is_exact_and_does_not_block_other_work_or_strict_reads() {
    // No retention. Only a caller actually joining the running job can reuse it.
    let c = cache("concurrent", 0);
    assert!(c
        .reuse
        .set(Reuse {
            probes: Memo::new(0),
            stages: Memo::new(0)
        })
        .is_ok());
    let entered = Barrier::new(2);
    let release = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            request(&c, 1, 77, || {
                entered.wait();
                release.wait();
                fixture()
            })
            .unwrap()
        });
        entered.wait();
        // A second work key can finish while the first is blocked. A strict
        // reader neither joins a build nor manufactures another exact key.
        let other = request(&c, 90, 88, fixture);
        let strict = run_cache_only(|| request(&c, 1, 77, || unreachable!()));
        let missing = run_cache_only(|| request(&c, 91, 88, || unreachable!()));
        std::thread::scope(|joiners| {
            for key in 2..=12 {
                let c = &c;
                joiners.spawn(move || {
                    let s = request(c, key, 77, || panic!("duplicate stage build")).unwrap();
                    assert_eq!(s.key, key);
                });
            }
            // One map reference, the builder and all eleven waiting callers.
            // Release even on timeout so a failed assertion cannot hang the test.
            let start = Instant::now();
            let joined = loop {
                let state = c.reuse().stages.state.lock().unwrap();
                let joined = Arc::strong_count(&state.running[&77]);
                drop(state);
                if joined == 13 || start.elapsed().as_secs() >= 10 {
                    break joined;
                }
                std::thread::yield_now();
            };
            release.wait();
            assert_eq!(joined, 13);
        });
        assert_eq!(other.unwrap().key, 90);
        assert!(matches!(strict, Err(Error::Load(_))));
        assert!(matches!(missing, Err(Error::Load(_))));
    });
    assert!(!c.has_cached_entry(91));
    let stats = c.stats();
    assert_eq!(
        (
            stats.compiles,
            stats.stage_reuses,
            stats.disk_hits,
            stats.memory_hits
        ),
        (2, 11, 0, 0)
    );
    c.clear_memory();
    for key in 1..=12 {
        let read = run_cache_only(|| request(&c, key, 77, || unreachable!())).unwrap();
        assert_eq!(read.key, key);
        assert_eq!(read.metallib, [5; 256]);
    }
    fs::remove_file(c.entry_path(12).unwrap()).unwrap();
    c.clear_memory();
    assert!(run_cache_only(|| request(&c, 12, 77, || unreachable!())).is_err());
    request(&c, 12, 77, fixture).unwrap();
    assert_eq!((c.stats().disk_hits, c.stats().compiles), (12, 3));
    fs::remove_dir_all(c.config.disk_dir.as_ref().unwrap()).unwrap();
}

#[test]
fn clearing_while_building_detaches_old_work() {
    let c = cache("detach", 4096);
    request(&c, 1, 7, || {
        c.clear_memory();
        request(&c, 2, 7, fixture)?;
        fixture()
    })
    .unwrap();
    assert_eq!(c.reuse().stages.ready(7).unwrap().unwrap().0, 2);
    request(&c, 3, 7, || unreachable!()).unwrap();
    assert_eq!((c.stats().compiles, c.stats().stage_reuses), (2, 1));
    fs::remove_dir_all(c.config.disk_dir.as_ref().unwrap()).unwrap();
}

#[test]
fn spills_recheck_the_original_and_repair_only_on_a_build() {
    let c = cache("spill", 0);
    request(&c, 1, 7, fixture).unwrap();
    assert!(c.memory.read().unwrap().is_empty());
    request(&c, 2, 7, || panic!("reuse from primary disk")).unwrap();
    assert_eq!(
        (
            c.stats().compiles,
            c.stats().stage_reuses,
            c.stats().disk_hits
        ),
        (1, 1, 0)
    );
    fs::write(c.entry_path(1).unwrap(), b"damaged").unwrap();
    assert!(run_cache_only(|| request(&c, 3, 7, || unreachable!())).is_err());
    assert_eq!(c.stats().disk_errors, 0);
    request(&c, 3, 7, fixture).unwrap();
    assert_eq!((c.stats().compiles, c.stats().disk_errors), (2, 1));
    request(&c, 4, 7, || panic!("use repaired index")).unwrap();
    fs::remove_dir_all(c.config.disk_dir.as_ref().unwrap()).unwrap();
}

#[test]
fn failures_are_scoped_to_the_work_and_persist_only_at_exact_keys() {
    let c = cache("errors", 8192);
    let decline = Error::Unsupported("feature".into());
    let transient = Error::Helper("restart".into());
    assert_eq!(
        request(&c, 1, 7, || Err(decline.clone())).unwrap_err(),
        decline
    );
    assert_eq!(request(&c, 2, 7, || unreachable!()).unwrap_err(), decline);
    for key in [1, 2] {
        let file = c.entry_path(key).unwrap().with_extension("aw2e");
        assert_eq!(
            decode_failure(&fs::read(file).unwrap(), key).unwrap(),
            decline
        );
    }
    assert_eq!(
        (
            c.stats().compiles,
            c.stats().compile_failures,
            c.stats().negative_hits
        ),
        (1, 1, 1)
    );
    // A different producer can build. A temporary failure gets the existing
    // one retry per exact key, and never disables other recipes or persists.
    for _ in 0..2 {
        assert_eq!(
            request(&c, 3, 8, || Err(transient.clone())).unwrap_err(),
            transient
        );
    }
    request(&c, 4, 8, fixture).unwrap();
    assert_eq!(request(&c, 3, 8, || unreachable!()).unwrap_err(), transient);
    assert!(!c.entry_path(3).unwrap().with_extension("aw2e").exists());
    assert!(matches!(
        run_cache_only(|| request(&c, 2, 7, || unreachable!())),
        Err(Error::Load(_))
    ));
    assert_eq!(
        (
            c.stats().compiles,
            c.stats().compile_failures,
            c.stats().negative_hits
        ),
        (4, 3, 2)
    );
    c.clear_memory();
    assert_eq!(request(&c, 2, 7, || unreachable!()).unwrap_err(), decline);
    request(&c, 3, 8, fixture).unwrap();
    fs::remove_dir_all(c.config.disk_dir.as_ref().unwrap()).unwrap();
}

#[test]
fn retention_is_bounded_and_never_remembers_transient_failures() {
    let read = |memo: &Memo<u128, Arc<u128>>, key, cost| {
        memo.get(key, Some, |v| (v.clone(), cost), || Ok(Arc::new(key)))
            .1
    };
    let no_retention = Memo::new(0);
    assert!(!read(&no_retention, 1, 0));
    assert!(!read(&no_retention, 1, 0));
    let small = Memo::new(10);
    assert!(!read(&small, 1, 6));
    assert!(read(&small, 1, 6));
    assert!(!read(&small, 2, 5));
    assert!(!read(&small, 1, 6));
    assert!(!read(&small, 3, 11));
    assert!(!read(&small, 3, 11));
    assert!(read(&small, 1, 6));
    for key in 10..=10 + MAX_ENTRIES as u128 {
        assert!(!read(&small, key, 0));
    }
    assert_eq!(small.state.lock().unwrap().ready.len(), MAX_ENTRIES);
    assert!(!read(&small, 10, 0));
    let (error, hit) = small.get(
        4,
        Some,
        |_| unreachable!(),
        || Err(Error::Io("busy".into())),
    );
    assert!(error.is_err() && !hit);
    assert!(!read(&small, 4, 1));
}

#[test]
fn request_identity_preserves_options_and_probe_expectations() {
    let ns = "pf2-mixed-00000000000000000000000000000001";
    let opts = CompileOptions::default();
    let req = CompileRequest::new(b"input", None, &opts);
    let key = request_key(&req, ns);
    assert_ne!(key, request_key(&req, "different compiler"));
    assert_ne!(key, request_key(&req.entry_point("export"), ns));
    assert_eq!(key, request_key(&req.stage(ShaderStage::Vertex), ns));
    assert_ne!(
        probe_key(&req, ns),
        probe_key(&req.stage(ShaderStage::Vertex), ns)
    );
    assert_ne!(probe_key(&req, ns), probe_key(&req.entry_point(""), ns));
    for options in [
        CompileOptions {
            min_macos: Some("26.0".into()),
            ..opts.clone()
        },
        CompileOptions {
            min_gpu_family: crate::GpuFamily::Apple7,
            ..opts.clone()
        },
        CompileOptions {
            metal_function_name: Some("other".into()),
            ..opts.clone()
        },
        CompileOptions {
            function_constant_space: Some(u32::MAX),
            ..opts.clone()
        },
    ] {
        assert_ne!(
            key,
            request_key(
                &CompileRequest {
                    options: &options,
                    ..req
                },
                ns
            )
        );
    }
}
