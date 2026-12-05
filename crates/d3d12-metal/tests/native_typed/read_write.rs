//! Full command-list admission for the additional RG32Uint texture-buffer case.
use super::*;
use d3d12_metal::{
    metal::{descriptor::resource_heap as tracked, heap::Heap, pipeline::pso_cache},
    types::HeapDesc,
};
use dxil_metal::ShaderPipeline;
use objc2_metal::{MTLBuffer, MTLReadWriteTextureTier};

#[path = "../common/converters.rs"]
mod converters;

const SHADER: &[u8] = include_bytes!("../fixtures/typed_rg_rw.cs.dxil");
const SIZE: usize = 16 * 8;
const REPORT: usize = 8 * 56;
const SLOT: usize = size_of::<Entry>();
const LEFT: std::ops::Range<usize> = 2..8;
const RIGHT: std::ops::Range<usize> = 8..12;

fn desc(format: u32, first: u32, count: u32) -> [u8; 40] {
    let mut d = [0; 40];
    for (b, v) in d.chunks_exact_mut(4).zip([format, 1, first, 0, count]) {
        b.copy_from_slice(&v.to_le_bytes());
    }
    d
}

fn put(dst: usize, r: &Resource, d: [u8; 40]) {
    unsafe { tracked::write_uav(dst, Some(r), None, Some(&d)).unwrap() }
}

// The renderer uses shared Metal storage for buffer-only default heaps.
// Seed it only with the queue idle and no active accesses to any alias.
fn storage(r: &mut Resource) -> &mut [u8] {
    assert_eq!(r.shared_slice(0, SIZE).unwrap().len(), SIZE);
    let ptr = r.buffer().unwrap().contents().as_ptr();
    unsafe { std::slice::from_raw_parts_mut(ptr.cast(), SIZE) }
}

fn seed(r: &mut Resource) -> [[u32; 2]; 16] {
    let pairs =
        std::array::from_fn(|i| [u32::MAX - i as u32, 0x8000_00f0 ^ (i as u32 * 0x0102_0304)]);
    for (b, v) in storage(r).chunks_exact_mut(4).zip(pairs.as_flattened()) {
        b.copy_from_slice(&v.to_le_bytes());
    }
    pairs
}

fn check(before: [[u32; 2]; 16], r: &Resource, report: &[u32]) {
    let load = |v: &[[u32; 2]], i| {
        let [x, y] = v.get(i).copied().unwrap_or([0, 0]);
        [x, y, 0, 1]
    };
    let mut after = before;
    for i in 0..8 {
        let [x, y, ..] = load(&before[LEFT], i);
        let [u, v, ..] = load(&before[RIGHT], i);
        if let Some(p) = after[LEFT].get_mut(i) {
            *p = [y ^ u, x.wrapping_add(3)];
        }
        if let Some(p) = after[RIGHT].get_mut(i) {
            *p = [v.wrapping_add(x), u ^ y];
        }
    }
    for (i, lane) in report.chunks_exact(14).enumerate() {
        assert_eq!(lane[..4], load(&after[LEFT], i));
        assert_eq!(lane[4..8], load(&after[RIGHT], i ^ 1));
        assert_eq!(lane[8..12], load(&before[LEFT], i));
        assert_eq!(lane[12..], [6, 4]);
    }
    let expected: Vec<_> = after
        .into_iter()
        .flatten()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!(r.shared_slice(0, SIZE).unwrap(), expected);
}

fn exercise(producer: ShaderProducer) -> Vec<u8> {
    let mut output = vec![];
    let native = producer == ShaderProducer::NativeDxil;
    let mut gpu = Gpu::with_uavs(SHADER, producer, 2);
    gpu.heap = tracked::new(7, true, "final table").unwrap();
    let dst = gpu.heap.cpu_base + 5 * SLOT;
    let second = dst + SLOT;
    let stage = tracked::new(2, false, "staging").unwrap();
    let src = stage.cpu_base;
    let mut args = buffer(16);
    for word in bytes(&mut args, 0, 16).chunks_exact_mut(4) {
        word.copy_from_slice(&1u32.to_le_bytes());
    }
    let indirect = Some((args.gpu_va + 4, Some(args.gpu_va)));

    // Use adjacent views of one placement, with another live but dormant
    // allocation at the same heap offset. Only the final writes select it.
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 65536,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                Flags: 0xc0, // D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS
                ..Default::default()
            },
            "overlapping placements",
        )
        .unwrap(),
    );
    let placed = || {
        let r = Box::new(
            Resource::new_placed_default(
                &heap,
                0,
                &ResourceDesc {
                    Width: SIZE as u64,
                    ..args.desc
                },
                "placed pairs",
            )
            .unwrap(),
        );
        r.register_ptr();
        r
    };
    let mut r = placed();
    let other = placed();
    let left = desc(17, 2, 6);
    let right = desc(17, 8, 4);
    put(src, &r, left);
    put(src + SLOT, &r, right);
    let copy = || unsafe { tracked::copy(dst, src, 2) };
    let device = d3d12_metal::metal::device().unwrap();
    let verified = cfg!(target_arch = "aarch64")
        && dxil_metal::pso_cache::device_identity(&device.dev)
            == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
        && device.dev.readWriteTextureSupport() == MTLReadWriteTextureTier::Tier2;
    for kind in [None, indirect] {
        let before = seed(&mut r);
        // Close with an invalid write. A copied replacement must win.
        unsafe { tracked::failed_view(second, true) };
        let result = gpu.submit_dispatch(0, REPORT, kind, copy);
        if native && !verified {
            let error = result.unwrap_err();
            assert!(
                error.contains("unverified R32G32_UINT read_write"),
                "{error}"
            );
        } else {
            let report = result.unwrap();
            check(before, &r, &report);
            output.extend(report.into_iter().flat_map(u32::to_le_bytes));
            output.extend_from_slice(r.shared_slice(0, SIZE).unwrap());
        }
    }
    if !native || !verified {
        return output;
    }

    // Keep argument values safe even if a bad submission escapes checking.
    for word in storage(&mut r)[16..28].chunks_exact_mut(4) {
        word.copy_from_slice(&1u32.to_le_bytes());
    }
    let original = r.shared_slice(0, SIZE).unwrap().to_vec();
    let reject = |kind, expect: &str, late: &dyn Fn()| {
        copy();
        let e = gpu.submit_dispatch(0, REPORT, kind, late).unwrap_err();
        assert!(
            e.contains("native descriptor admission") && e.contains(expect),
            "{e}"
        );
        assert_eq!(r.shared_slice(0, SIZE).unwrap(), original);
    };
    let overlap = "incompatible overlapping buffer";
    reject(None, overlap, &|| unsafe { tracked::copy(second, src, 1) });
    reject(indirect, overlap, &|| put(second, &r, desc(17, 6, 4)));
    reject(None, "overlapping placed allocations", &|| {
        put(second, &other, right)
    });
    reject(None, "truncated", &|| put(second, &r, desc(17, 8, 9)));
    reject(None, "empty view", &|| put(second, &r, desc(17, 16, 1)));
    reject(None, "incompatible numeric format", &|| {
        put(second, &r, desc(18, 8, 4))
    });
    reject(None, "unsupported typed UAV access", &|| {
        put(second, &r, desc(17, 9, 4))
    });
    reject(None, "read_write", &|| {
        descriptor::bump_desc_heap_range(second, SLOT)
    });
    reject(indirect, "descriptor creation failed", &|| {
        let mut d = right;
        d[24] = 8; // No counter resource.
        assert!(unsafe { tracked::write_uav(second, Some(&r), None, Some(&d)) }.is_err());
    });
    let stale = buffer(SIZE);
    reject(None, "D3D owner was released", &|| {
        put(second, &stale, right);
        stale.retire_native_access();
    });
    reject(None, "no matching live view", &|| {
        let dropped = buffer(SIZE);
        put(second, &dropped, right);
    });
    let make = |d: ResourceDesc| {
        Box::new(Resource::new_committed_default(&d, &heap.desc.Properties, "bad parent").unwrap())
    };
    let readonly = make(ResourceDesc { Flags: 0, ..r.desc });
    reject(None, "lacks ALLOW_UNORDERED_ACCESS", &|| {
        put(second, &readonly, right)
    });
    let malformed = make(ResourceDesc {
        SampleQuality: 1,
        ..r.desc
    });
    reject(None, "read_write", &|| put(second, &malformed, right));

    // A distinct, unambiguous address makes the indirect read itself legal.
    // The final write spans still have to exclude it and the count word.
    let mut shared = buffer(SIZE);
    bytes(&mut shared, 0, SIZE).copy_from_slice(&original);
    put(src, &shared, left);
    put(src + SLOT, &shared, right);
    let address = shared.gpu_va + 16;
    reject(Some((address, None)), overlap, &|| {});
    reject(Some((args.gpu_va + 4, Some(address))), overlap, &|| {});
    assert_eq!(shared.shared_slice(0, SIZE).unwrap(), original);

    // Drop the only D3D owner at successful submission, before waiting.
    // The report still has to contain both views' complete GPU results.
    let mut transient = make(r.desc);
    seed(&mut transient);
    put(src, &transient, left);
    put(src + SLOT, &transient, right);
    let report = gpu
        .submit_dispatch(0, REPORT, None, || {
            copy();
            transient
        })
        .unwrap();
    let bytes: Vec<_> = report.into_iter().flat_map(u32::to_le_bytes).collect();
    assert_eq!(bytes, output[..REPORT]);
    output
}

fn cache_hits() {
    let stats = ShaderPipeline::global().unwrap().stats();
    assert_eq!(stats.compiles, 0);
    assert_eq!(stats.disk_hits, 1);
}

#[test]
#[ignore = "requires Metal 4 and native DXIL, or its populated cache"]
fn native() {
    exercise(ShaderProducer::NativeDxil);
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        cache_hits();
    }
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires Metal 4 and Metal Shader Converter"]
fn reference() {
    exercise(ShaderProducer::Msc);
}

#[path = "../common/indirect_bundle.rs"]
mod portable;

fn sealed_result(file: &Path) {
    use dxil_metal::precompiled;
    let dir = file.parent().unwrap();
    let root = dir.join("shaders");
    let run = || exercise(ShaderProducer::NativeDxil);
    let output = if file.ends_with("build.result") {
        let data = run();
        let ns = ShaderPipeline::global().unwrap().converter_fingerprint();
        let bundle = portable::export(dir, ns, 1);
        portable::seal(&bundle, &d3d12_metal::metal::clear::bundled_source());
        data
    } else {
        precompiled::activate_for_replay(&root, Some(&dir.join("player"))).unwrap();
        let cache = pso_cache().unwrap();
        let data = if file.ends_with("prepare.result") {
            let data = run();
            cache.flush().unwrap();
            data
        } else {
            assert!(file.ends_with("play.result"));
            let data = dxil_metal::pso_cache::run_archive_only(run);
            let stats = cache.stats();
            assert_eq!(stats.compiles, 0);
            // Both the test pipeline and the ExecuteIndirect expander.
            assert!(stats.archive_hits >= 2, "{stats:?}");
            eprintln!("{stats:?}");
            data
        };
        cache_hits();
        precompiled::Bundle::verify(&root).unwrap();
        data
    };
    converters::assert_no_converters();
    assert_eq!(
        output.len(),
        2 * (REPORT + SIZE),
        "requires a qualified GPU"
    );
    fs::write(file, output).unwrap();
}

#[test]
#[ignore = "requires the qualified device and offline Metal tools for the producer"]
fn archive_only() {
    if let Some(result) = env::var_os("PORT_TYPED_TEST_RESULT") {
        sealed_result(Path::new(&result));
        return;
    }
    let dir = env::temp_dir().join(format!("typed-rg-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    for phase in ["build", "prepare", "play"] {
        let result = dir.join(format!("{phase}.result"));
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "read_write::archive_only",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PORT_TYPED_TEST_RESULT", &result)
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_CACHE", dir.join("builder"))
        .env("PORT_SHADER_MANIFEST", "0")
        .env_remove("PORT_METAL_PIPELINE_EXPORT")
        .env("METAL_IRCONVERTER_DYLIB", dir.join("no-converter"))
        .env("MTL_DEBUG_LAYER", "1")
        // Instrumented pipelines cannot supply reusable archives.
        .env("MTL_SHADER_VALIDATION", "0");
        if phase == "build" {
            cmd.env("PORT_SHADER_BACKEND", "inprocess")
                .env("PORT_PSO_MANIFEST", dir.join("recorded"));
        } else {
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_PSO_MANIFEST", "0")
                .env("HOME", &empty)
                .env("PATH", &empty);
        }
        assert!(cmd.status().unwrap().success(), "{phase} failed in {dir:?}");
        assert_eq!(
            fs::read(result).unwrap(),
            fs::read(dir.join("build.result")).unwrap()
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
