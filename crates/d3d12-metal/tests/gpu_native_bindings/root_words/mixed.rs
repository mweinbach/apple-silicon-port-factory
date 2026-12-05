//! One root signature and one original compute shader. Two distinct portable
//! recipes deliberately choose different producers. Exercise both orders.
use super::*;
use d3d12_metal::metal::pso_manifest::{PsoManifest, PsoManifestWriter};
use dxil_metal::CompilerPolicy;

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and the reference converter"]
fn mixed_root_reset() {
    selected_pair(
        "root_words::mixed::mixed_root_reset",
        layout(5),
        SHADER,
        exercise,
    );
}

// Run the original bytecode as two distinct PSO recipes on one mixed
// heap, then reopen both selected producers in a tool-free process.
pub(crate) fn selected_pair(
    test: &str,
    rs: Arc<RootSignature>,
    code: &[u8],
    exercise: impl FnOnce(&Arc<RootSignature>, &[u8]),
) {
    let mut code = code.to_vec();
    dxil_metal::dxbc::sign_container(&mut code).unwrap();
    if let Some(namespace) = env::var_os("PORT_TEST_ROOT_RESET_NS") {
        exercise(&rs, &code);
        let pipeline = ShaderPipeline::global().unwrap();
        let stats = pipeline.stats();
        if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits >= 2);
        } else {
            fs::write(namespace, pipeline.converter_fingerprint()).unwrap();
        }
        return;
    }

    let dir = env::temp_dir().join(format!(
        "native-root-reset-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let writer = PsoManifestWriter::open(dir.join("recipes")).unwrap();
    writer.record_compute(&rs, &code, false, false).unwrap();
    let recipes = PsoManifest::load(writer.dir()).unwrap();
    let key = recipes.entries[0].key;
    let compiler = dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative).unwrap();
    let selection = dir.join("selection");
    fs::write(
        &selection,
        format!("port-shader-selection-v1\ncompiler {compiler}\nnative {key:032x}\n"),
    )
    .unwrap();
    let ns = dir.join("namespace");
    for replay in [false, true] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            test,
            "--nocapture",
            "--test-threads=1",
        ])
        .env("PORT_TEST_ROOT_RESET_NS", &ns)
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("psos"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env_remove("PORT_PSO_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env_remove("AW2_SHADER_FINGERPRINT");
        if replay {
            let empty = dir.join("empty");
            fs::create_dir(&empty).unwrap();
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_SHADER_FINGERPRINT", fs::read_to_string(&ns).unwrap())
                .env("METAL_IRCONVERTER_DYLIB", dir.join("absent.dylib"))
                .env("DXILCONV_DYLIB", dir.join("absent.dylib"))
                .env("PATH", &empty)
                .env("HOME", &empty)
                .env_remove("PORT_SHADER_SELECTION")
                .env_remove("PORT_SHADER_COMPILER");
        } else {
            cmd.env("PORT_SHADER_COMPILER", "prefer-native")
                .env("PORT_SHADER_BACKEND", "inprocess")
                .env("PORT_SHADER_SELECTION", &selection)
                .env_remove("PORT_SHADER_FINGERPRINT");
        }
        assert!(cmd.status().unwrap().success(), "cache-only={replay}");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn exercise(rs: &Arc<RootSignature>, code: &[u8]) {
    let q = Queue::new(ListType::Direct, "mixed root selectors").unwrap();
    let make = |pin| {
        Arc::new(
            ComputePipeline::new_with_all_opts(rs.clone(), code, "selectors", pin, false).unwrap(),
        )
    };
    let native = make(false);
    let reference = make(true);
    assert_eq!(native.shader.producer, ShaderProducer::NativeDxil);
    assert_eq!(reference.shader.producer, ShaderProducer::Msc);

    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8, true, "mixed resources").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "mixed sampler").unwrap();
    let (_tex, srv) = colors(&q);
    let inputs = [10, 20, 30].map(|i| buffer(&[i, i + 1, i + 2, i + 3]));
    let out = [(); 2].map(|_| buffer(&[GUARD; 16]));
    let args = buffer(&[2, 1, 1, 1]);
    put(&heap, 1, raw(&out[1], true));
    put(&heap, 2, raw(&out[0], true));
    put(&heap, 4, srv);
    for (i, r) in inputs.iter().enumerate() {
        put(&heap, 5 + i, raw(r, false));
    }
    put(
        &samplers,
        0,
        views::sampler_entry(&views::SamplerDesc {
            address: [1; 3],
            max_lod: f32::MAX,
            ..Default::default()
        })
        .unwrap(),
    );
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    for (a, b) in [(&native, &reference), (&reference, &native)] {
        for count in [1, 0] {
            for dst in &out {
                write(dst, &[GUARD; 16]);
            }
            let mut list = CommandList::new(ListType::Direct).unwrap();
            list.begin(&alloc).unwrap();
            list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
            list.compute_root.set_root_signature(rs.clone()).unwrap();
            list.compute_root.set_table(0, heap.gpu_base + 24).unwrap();
            list.compute_root
                .set_constants(1, 4, &[1, 4, u32::MAX, 17])
                .unwrap();
            list.set_compute_pipeline(a.clone());
            list.execute_indirect(&patch(4), count, args.gpu_va, None, None)
                .unwrap();
            // Do not rebind the selector. Its original value was one and the
            // command supplied two. Only a real reset selects zero here.
            list.set_compute_pipeline(b.clone());
            list.compute_root
                .set_constants(1, 6, &[u32::MAX - 1])
                .unwrap();
            list.dispatch(1, 1, 1).unwrap();
            list.close().unwrap();
            q.try_submit(&[&list.cb]).unwrap();
            q.wait_idle();
            if count != 0 {
                check(&out[0], 30, 11., 17);
            } else {
                assert_eq!(read::<16>(&out[0]), [GUARD; 16]);
            }
            check(&out[1], 10, 11., 17);
        }
    }
}
