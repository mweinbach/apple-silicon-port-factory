//! Metal 4 PSO cache: compile through the cache's MTL4Compiler, then flush. On reopen, the
//! pipelines come back as archive hits with no compilation. Also covers in-memory dedup,
//! incremental session archives, and compaction. Skips without a Metal device or the converter.
#![cfg(all(target_os = "macos", feature = "metal"))]

use std::path::{Path, PathBuf};

use dxil_metal::pso_cache::{PipelineCache, PipelineCacheConfig};
use dxil_metal::*;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSString, NSURL};
use objc2_metal::*;

const FIXTURE: &[u8] = include_bytes!("fixtures/static_samplers.cs.dxil");

fn fixture_dxil() -> Vec<u8> {
    let mut b = FIXTURE.to_vec();
    let size = u32::from_le_bytes(b[24..28].try_into().unwrap()) as usize;
    let sum = hash::dxbc_checksum(&b[20..size]);
    b[4..20].copy_from_slice(&sum);
    b
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dxil-metal-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn range(range_type: DescriptorRangeType, reg: u32, n: u32) -> DescriptorRange {
    DescriptorRange {
        range_type,
        num_descriptors: n,
        base_shader_register: reg,
        register_space: 0,
        flags: 0,
        offset_in_descriptors_from_table_start: root_signature::flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
    }
}

/// Two root-signature layouts give two different metallibs for the same fixture. (Static
/// samplers vs a sampler table at the same offset would not: the converter emits identical code.)
fn root_signature(swap: bool) -> std::sync::Arc<RootSignature> {
    let mut parameters = vec![
        RootParameter { kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Srv, 0, 1)]), visibility: 0 },
        RootParameter {
            kind: RootParameterKind::Descriptor(RootDescriptorKind::Uav, RootDescriptor { shader_register: 0, register_space: 0, flags: 0 }),
            visibility: 0,
        },
    ];
    if swap {
        parameters.swap(0, 1);
    }
    parameters.push(RootParameter {
        kind: RootParameterKind::DescriptorTable(vec![range(DescriptorRangeType::Sampler, 0, 2)]),
        visibility: 0,
    });
    RootSignature::new(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters,
        static_samplers: vec![],
        flags: 0,
    })
    .unwrap()
}

fn load_library(device: &ProtocolObject<dyn MTLDevice>, dir: &Path, shader: &CompiledShader) -> Retained<ProtocolObject<dyn MTLLibrary>> {
    let path = dir.join(format!("{:032x}.metallib", shader.key));
    std::fs::write(&path, &shader.metallib).unwrap();
    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
    device.newLibraryWithURL_error(&url).expect("newLibraryWithURL")
}

fn descriptor(lib: &ProtocolObject<dyn MTLLibrary>, name: &str) -> Retained<MTL4ComputePipelineDescriptor> {
    let f = MTL4LibraryFunctionDescriptor::new();
    f.setName(Some(&NSString::from_str(name)));
    f.setLibrary(Some(lib));
    let d = MTL4ComputePipelineDescriptor::new();
    d.setComputeFunctionDescriptor(Some(&f));
    d
}

fn archives(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "mtl4a"))
        .collect();
    v.sort();
    v
}

#[test]
fn pipelines_round_trip_through_archives() {
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    if !converter_available() {
        eprintln!("skipping: metal shader converter not available");
        return;
    }
    let root = tmpdir("pso");
    let libdir = root.join("libs");
    std::fs::create_dir_all(&libdir).unwrap();
    let dxil = fixture_dxil();
    let opts = CompileOptions::default();
    let shaders: Vec<CompiledShader> = [false, true]
        .into_iter()
        .map(|s| {
            let rs = root_signature(s);
            compile_uncached(&CompileRequest::new(&dxil, Some(&rs), &opts).stage(ShaderStage::Compute)).unwrap()
        })
        .collect();
    assert_ne!(shaders[0].metallib, shaders[1].metallib);
    let libs: Vec<_> = shaders.iter().map(|s| load_library(&device, &libdir, s)).collect();
    let descs: Vec<_> = libs.iter().zip(&shaders).map(|(l, s)| descriptor(l, &s.function_name)).collect();

    let cfg = |max_archives| PipelineCacheConfig { dir: Some(root.join("pso")), max_archives, flush_on_drop: false };
    let check = |p: &ProtocolObject<dyn MTLComputePipelineState>| {
        assert!(p.maxTotalThreadsPerThreadgroup() >= 16 && p.threadExecutionWidth() > 0);
    };

    // Session 1: a cold compile of A. Dedup by key; one archive written; the second flush is a no-op.
    let c = PipelineCache::open(&device, &cfg(16)).unwrap();
    assert!(c.is_cold_device(), "brand-new device cache directory must report is_cold_device=true");
    assert!(!c.device_identity_str().is_empty());
    let dir = c.dir().unwrap().to_path_buf();
    assert!(dir.join("device.txt").exists());
    let a1 = c.compute_pipeline(Some(1), &descs[0]).unwrap();
    let a2 = c.compute_pipeline(Some(1), &descs[0]).unwrap();
    check(&a1);
    assert!(std::ptr::eq(&*a1, &*a2), "keyed requests must share one pipeline object");
    let s = c.stats();
    assert_eq!((s.compiles, s.memory_hits, s.archive_hits, s.archives_loaded), (1, 1, 0, 0));
    let cold = s.compile_nanos;
    assert!(c.flush().unwrap().is_some());
    assert_eq!(c.flush().unwrap(), None);
    drop(c);
    assert_eq!(archives(&dir).len(), 1);

    // Session 2: A is an archive hit (even unkeyed). B is a miss and goes into a second indexed archive.
    let c = PipelineCache::open(&device, &cfg(16)).unwrap();
    assert!(!c.is_cold_device(), "device cache with loaded archive must report is_cold_device=false");
    check(&c.compute_pipeline(None, &descs[0]).unwrap());
    let s = c.stats();
    assert_eq!((s.archives_loaded, s.archive_hits, s.compiles), (1, 1, 0), "{s:?}");
    let warm = s.lookup_nanos;
    check(&c.compute_pipeline(Some(2), &descs[1]).unwrap());
    assert_eq!(c.stats().compiles, 1);
    let second = c.flush().unwrap().expect("second archive");
    drop(c);
    assert_eq!(archives(&dir).len(), 2);
    eprintln!("pso cache: cold compile {:.2} ms, archive lookup {:.2} ms", cold as f64 / 1e6, warm as f64 / 1e6);

    // Second archive holds only B (A came from the first archive, so it was not recompiled).
    let only_b = device
        .newArchiveWithURL_error(&NSURL::fileURLWithPath(&NSString::from_str(second.to_str().unwrap())))
        .unwrap();
    assert!(only_b.newComputePipelineStateWithDescriptor_error(&descs[1]).is_ok());
    let a_in_second = only_b.newComputePipelineStateWithDescriptor_error(&descs[0]).is_ok();
    eprintln!("pso cache: session archive also contains earlier pipelines: {a_in_second}");

    // Session 3: max 1 archive means compaction. Both keyed pipelines are rebuilt through
    // lookupArchives, then one durably published & verified archive replaces both covered shards.
    let c = PipelineCache::open(&device, &cfg(1)).unwrap();
    assert!(c.is_compacting());
    check(&c.compute_pipeline(Some(1), &descs[0]).unwrap());
    check(&c.compute_pipeline(Some(2), &descs[1]).unwrap());
    let s = c.stats();
    assert_eq!((s.archive_hits, s.compiles), (0, 2));
    eprintln!("pso cache: compaction rebuild of 2 pipelines {:.2} ms", s.compile_nanos as f64 / 1e6);
    let compact = c.flush().unwrap().expect("compacted archive");
    drop(c);
    assert_eq!(archives(&dir), vec![compact]);

    // Session 4: both are hits from the compacted archive.
    let c = PipelineCache::open(&device, &cfg(16)).unwrap();
    check(&c.compute_pipeline(None, &descs[0]).unwrap());
    check(&c.compute_pipeline(None, &descs[1]).unwrap());
    let s = c.stats();
    assert_eq!((s.archives_loaded, s.archive_hits, s.compiles), (1, 2, 0), "{s:?}");
    assert_eq!(c.flush().unwrap(), None);
    drop(c);

    // Corrupt or truncated archives are dropped at open, not fatal. (Handing junk to Metal
    // would raise inside newArchiveWithURL.)
    let good = std::fs::read(&archives(&dir)[0]).unwrap();
    std::fs::write(dir.join("zz-corrupt.mtl4a"), b"not an archive").unwrap();
    std::fs::write(dir.join("zz-truncated.mtl4a"), &good[..good.len() / 2]).unwrap();
    let c = PipelineCache::open(&device, &cfg(16)).unwrap();
    let s = c.stats();
    assert_eq!((s.archives_loaded, s.archives_rejected), (1, 2));
    assert!(!dir.join("zz-corrupt.mtl4a").exists() && !dir.join("zz-truncated.mtl4a").exists());
    check(&c.compute_pipeline(None, &descs[1]).unwrap());
    assert_eq!(c.stats().archive_hits, 1);
    drop(c);

    // No directory: a plain compiler with no serializer, so flush does nothing.
    let c = PipelineCache::open(&device, &PipelineCacheConfig { dir: None, max_archives: 16, flush_on_drop: true }).unwrap();
    check(&c.compute_pipeline(None, &descs[0]).unwrap());
    assert_eq!(c.flush().unwrap(), None);

    // Metal 4.1 MSL source compilation (`MTLLanguageVersion4_1` / `__METAL_VERSION__ == 410`)
    // and compute pipeline build through `MTL4Compiler`.
    let msl_4_1 = r#"
        #include <metal_stdlib>
        using namespace metal;
        static_assert(__METAL_VERSION__ >= 410, "expected Metal 4.1 language version");
        kernel void msl41_noop(device uint* out [[buffer(0)]], uint tid [[thread_position_in_grid]]) {
            if (tid == 0) out[0] = __METAL_VERSION__;
        }
    "#;
    let lib41 = c.library_from_source("msl41_test", msl_4_1).expect("Metal 4.1 MSL library");
    let pso41 = c.compute_pipeline_from_function(Some(41), &lib41, "msl41_noop").expect("Metal 4.1 compute pipeline");
    check(&pso41);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn port_pso_cache_env_precedence() {
    let prev_port = std::env::var_os("PORT_PSO_CACHE");
    let prev_aw2 = std::env::var_os("AW2_PSO_CACHE");
    let prev_max_p = std::env::var_os("PORT_PSO_MAX_ARCHIVES");
    let prev_max_a = std::env::var_os("AW2_PSO_MAX_ARCHIVES");

    std::env::remove_var("PORT_PSO_CACHE");
    std::env::set_var("AW2_PSO_CACHE", "/tmp/aw2-pso-legacy");
    assert_eq!(PipelineCacheConfig::from_env().dir, Some(PathBuf::from("/tmp/aw2-pso-legacy")));
    std::env::set_var("PORT_PSO_CACHE", "/tmp/port-pso-primary");
    assert_eq!(PipelineCacheConfig::from_env().dir, Some(PathBuf::from("/tmp/port-pso-primary")));
    std::env::set_var("PORT_PSO_CACHE", "off");
    assert_eq!(PipelineCacheConfig::from_env().dir, None);

    std::env::remove_var("PORT_PSO_MAX_ARCHIVES");
    std::env::set_var("AW2_PSO_MAX_ARCHIVES", "12");
    assert_eq!(PipelineCacheConfig::from_env().max_archives, 12);
    std::env::set_var("PORT_PSO_MAX_ARCHIVES", "24");
    assert_eq!(PipelineCacheConfig::from_env().max_archives, 24);

    match prev_port {
        Some(v) => std::env::set_var("PORT_PSO_CACHE", v),
        None => std::env::remove_var("PORT_PSO_CACHE"),
    }
    match prev_aw2 {
        Some(v) => std::env::set_var("AW2_PSO_CACHE", v),
        None => std::env::remove_var("AW2_PSO_CACHE"),
    }
    match prev_max_p {
        Some(v) => std::env::set_var("PORT_PSO_MAX_ARCHIVES", v),
        None => std::env::remove_var("PORT_PSO_MAX_ARCHIVES"),
    }
    match prev_max_a {
        Some(v) => std::env::set_var("AW2_PSO_MAX_ARCHIVES", v),
        None => std::env::remove_var("AW2_PSO_MAX_ARCHIVES"),
    }
}

fn synthetic_msl(name: &str, val: u32) -> String {
    format!("kernel void {name}(device uint *out [[buffer(0)]]) {{ out[0] = {val}; }}")
}

fn mp_child_cache() -> (Retained<ProtocolObject<dyn MTLDevice>>, PipelineCache) {
    let device = MTLCreateSystemDefaultDevice().expect("Metal device");
    let mut cfg = PipelineCacheConfig::from_env();
    cfg.flush_on_drop = false;
    let cache = PipelineCache::open(&device, &cfg).expect("child open cache");
    (device, cache)
}

#[test]
#[ignore]
fn mp_child_compact_a_only() {
    let (_device, cache) = mp_child_cache();
    assert!(cache.is_compacting(), "child compact_a_only must enter compaction");
    for (k, n, v) in [(0xA01u128, "k_mp_a1", 11), (0xA02u128, "k_mp_a2", 12)] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        let _ = cache.compute_pipeline_from_function(Some(k), &lib, n).unwrap();
    }
    let wrote = cache.flush().expect("compact A flush");
    assert!(wrote.is_some(), "covering 2 A shards must publish replacement");
}

#[test]
#[ignore]
fn mp_child_strict_b_and_a() {
    let (_device, cache) = mp_child_cache();
    assert!(
        !cache.is_compacting(),
        "fresh reader after compaction must not repeatedly compact deferred B"
    );
    for (k, n, v) in [
        (0xB01u128, "k_mp_b1", 21),
        (0xB02u128, "k_mp_b2", 22),
        (0xA01u128, "k_mp_a1", 11),
        (0xA02u128, "k_mp_a2", 12),
    ] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        dxil_metal::pso_cache::run_archive_only(|| {
            cache.compute_pipeline_from_function(Some(k), &lib, n)
        })
        .unwrap_or_else(|e| panic!("strict archive-only miss for {n}: {e}"));
    }
    let st = cache.stats();
    assert_eq!((st.archive_hits, st.compiles), (4, 0), "{st:?}");
}

#[test]
#[ignore]
fn mp_child_failed_publish_a() {
    use std::os::unix::fs::PermissionsExt;

    let (_device, cache) = mp_child_cache();
    assert!(cache.is_compacting(), "child failed_publish_a must enter compaction");
    let dev_dir = cache.dir().unwrap().to_path_buf();
    for (k, n, v) in [(0xA01u128, "k_mp_a1", 11), (0xA02u128, "k_mp_a2", 12)] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        let _ = cache.compute_pipeline_from_function(Some(k), &lib, n).unwrap();
    }
    // Make device directory read-only so publication fails at the OS boundary.
    std::fs::set_permissions(&dev_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let res = cache.flush();
    std::fs::set_permissions(&dev_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(res.is_err(), "read-only device dir must fail publication cleanly");
    assert!(cache.is_compacting(), "failed publication must keep compaction pending");
}

#[test]
#[ignore]
fn mp_child_concurrent_a() {
    let (_device, cache) = mp_child_cache();
    for (k, n, v) in [(0xA01u128, "k_mp_a1", 11), (0xA03u128, "k_mp_a3", 13)] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        let _ = cache.compute_pipeline_from_function(Some(k), &lib, n).unwrap();
    }
    let _ = cache.flush().expect("concurrent_a flush");
}

#[test]
#[ignore]
fn mp_child_concurrent_b() {
    let (_device, cache) = mp_child_cache();
    for (k, n, v) in [(0xB01u128, "k_mp_b1", 21), (0xB03u128, "k_mp_b3", 23)] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        let _ = cache.compute_pipeline_from_function(Some(k), &lib, n).unwrap();
    }
    let _ = cache.flush().expect("concurrent_b flush");
}

#[test]
#[ignore]
fn mp_child_strict_all_after_concurrent() {
    let (_device, cache) = mp_child_cache();
    for (k, n, v) in [
        (0xA01u128, "k_mp_a1", 11),
        (0xA02u128, "k_mp_a2", 12),
        (0xA03u128, "k_mp_a3", 13),
        (0xB01u128, "k_mp_b1", 21),
        (0xB02u128, "k_mp_b2", 22),
        (0xB03u128, "k_mp_b3", 23),
    ] {
        let lib = cache.library_from_source(n, &synthetic_msl(n, v)).unwrap();
        dxil_metal::pso_cache::run_archive_only(|| {
            cache.compute_pipeline_from_function(Some(k), &lib, n)
        })
        .unwrap_or_else(|e| panic!("strict archive-only miss for {n}: {e}"));
    }
    let st = cache.stats();
    assert_eq!((st.archive_hits, st.compiles), (6, 0), "{st:?}");
}

#[test]
fn disjoint_workloads_survive_short_compaction_and_failed_publication_in_new_process() {
    use std::process::Command;

    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    if !device.supportsFamily(MTLGPUFamily::Metal4) {
        eprintln!("skipping: Metal 4 unavailable");
        return;
    }

    let exe = std::env::current_exe().expect("test exe path");
    let run_child = |pso_dir: &Path, child_fn: &str, max_arch: usize| {
        let out = Command::new(&exe)
            .arg("--ignored")
            .arg("--exact")
            .arg(child_fn)
            .arg("--nocapture")
            .env("PORT_PSO_CACHE", pso_dir)
            .env("PORT_PSO_MAX_ARCHIVES", max_arch.to_string())
            .output()
            .expect("spawn child test process");
        assert!(
            out.status.success(),
            "child {child_fn} failed ({:?})\nstdout:\n{}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // --- Part 1: Normal short A-only compaction followed by strict B+A replay in new process ---
    let root1 = tmpdir("mp-ab");
    let pso1 = root1.join("pso");
    let cfg_seed = PipelineCacheConfig {
        dir: Some(pso1.clone()),
        max_archives: 64,
        flush_on_drop: false,
    };
    let dev_dir1;
    {
        let seed = PipelineCache::open(&device, &cfg_seed).unwrap();
        dev_dir1 = seed.dir().unwrap().to_path_buf();
        let l1 = seed.library_from_source("a1", &synthetic_msl("k_mp_a1", 11)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA01), &l1, "k_mp_a1").unwrap();
        seed.flush_incremental().unwrap().unwrap();
        let l2 = seed.library_from_source("a2", &synthetic_msl("k_mp_a2", 12)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA02), &l2, "k_mp_a2").unwrap();
        seed.flush_incremental().unwrap().unwrap();
        let lb1 = seed.library_from_source("b1", &synthetic_msl("k_mp_b1", 21)).unwrap();
        let lb2 = seed.library_from_source("b2", &synthetic_msl("k_mp_b2", 22)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB01), &lb1, "k_mp_b1").unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB02), &lb2, "k_mp_b2").unwrap();
        seed.flush_incremental().unwrap().unwrap();
    }
    assert_eq!(archives(&dev_dir1).len(), 3);

    // Child process compacts with max_archives=2 running ONLY A -> retires A1+A2 into 1 archive,
    // retains B untouched (2 archives total).
    run_child(&pso1, "mp_child_compact_a_only", 2);
    assert_eq!(archives(&dev_dir1).len(), 2);

    // Brand-new OS process strictly replays B and A with 0 compiles and no repeat compaction.
    run_child(&pso1, "mp_child_strict_b_and_a", 1);

    // Two concurrent OS processes writing disjoint workloads A3 and B3 simultaneously.
    let mut c_a = Command::new(&exe)
        .arg("--ignored")
        .arg("--exact")
        .arg("mp_child_concurrent_a")
        .env("PORT_PSO_CACHE", &pso1)
        .env("PORT_PSO_MAX_ARCHIVES", "1")
        .spawn()
        .unwrap();
    let mut c_b = Command::new(&exe)
        .arg("--ignored")
        .arg("--exact")
        .arg("mp_child_concurrent_b")
        .env("PORT_PSO_CACHE", &pso1)
        .env("PORT_PSO_MAX_ARCHIVES", "1")
        .spawn()
        .unwrap();
    assert!(c_a.wait().unwrap().success());
    assert!(c_b.wait().unwrap().success());
    run_child(&pso1, "mp_child_strict_all_after_concurrent", 64);
    let _ = std::fs::remove_dir_all(&root1);

    // --- Part 2: Failed publication in child process preserves ALL shards for new-process B replay ---
    let root2 = tmpdir("mp-failpub");
    let pso2 = root2.join("pso");
    let cfg_seed2 = PipelineCacheConfig {
        dir: Some(pso2.clone()),
        max_archives: 64,
        flush_on_drop: false,
    };
    let dev_dir2;
    {
        let seed = PipelineCache::open(&device, &cfg_seed2).unwrap();
        dev_dir2 = seed.dir().unwrap().to_path_buf();
        let l1 = seed.library_from_source("a1", &synthetic_msl("k_mp_a1", 11)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA01), &l1, "k_mp_a1").unwrap();
        seed.flush_incremental().unwrap().unwrap();
        let l2 = seed.library_from_source("a2", &synthetic_msl("k_mp_a2", 12)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xA02), &l2, "k_mp_a2").unwrap();
        seed.flush_incremental().unwrap().unwrap();
        let lb1 = seed.library_from_source("b1", &synthetic_msl("k_mp_b1", 21)).unwrap();
        let lb2 = seed.library_from_source("b2", &synthetic_msl("k_mp_b2", 22)).unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB01), &lb1, "k_mp_b1").unwrap();
        let _ = seed.compute_pipeline_from_function(Some(0xB02), &lb2, "k_mp_b2").unwrap();
        seed.flush_incremental().unwrap().unwrap();
    }
    assert_eq!(archives(&dev_dir2).len(), 3);
    run_child(&pso2, "mp_child_failed_publish_a", 2);
    // All 3 original shards must remain intact after failed publication.
    assert_eq!(archives(&dev_dir2).len(), 3);
    // Brand-new OS process strictly replays B and A with 0 compiles!
    run_child(&pso2, "mp_child_strict_b_and_a", 64);
    let _ = std::fs::remove_dir_all(&root2);
}
