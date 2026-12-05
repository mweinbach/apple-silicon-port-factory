//! Exercise the actual mesh ExecuteIndirect encoder before and after sealing.
use super::*;
#[path = "../common/converters.rs"]
mod converters;
#[path = "../common/indirect_bundle.rs"]
mod portable;
use bindings::{buffer, read_slices, render_target};
use d3d12_metal::{
    metal::{
        clear,
        cmdlist::{CommandAllocator, CommandList, TargetView},
        device::shader_validation_enabled,
        encstats::c::ei_icb,
        indirect::{arg, IndirectLayout},
        pipeline::pso_cache,
        pso_manifest::prewarm_into_cache,
        queue::{ListType, Queue},
    },
    types::heap_type,
};
use dxil_metal::{precompiled, pso_cache::run_archive_only, ShaderPipeline};
use std::{env, fs, path::Path, process::Command, sync::atomic::Ordering};

fn draws() {
    let queue = Queue::new(ListType::Direct, "counted mesh").unwrap();
    let layout = IndirectLayout::new(
        20,
        &[(arg::CONSTANT, [0, 0, 2]), (arg::DISPATCH_MESH, [0; 3])],
    )
    .unwrap();
    let (a, p) = (signed(AS), signed(PS));
    for object in [false, true] {
        let m = signed(if object { MS } else { MS_DIRECT });
        let desc = desc(object.then_some(a.as_slice()), &m, &p);
        let rs = root_signature();
        let pipeline = Arc::new(MeshPipeline::new(rs.clone(), &desc, "counted mesh").unwrap());
        check_producers(&pipeline);
        let groups = if object { 1 } else { 4 };
        for (count, enabled) in [
            (3, true),
            (0, true),
            (1, true),
            (2, true),
            (9, true),
            (3, false),
        ] {
            // Per-command cull mask, gray level and grid. The middle grid
            // must reset its command, even when that ICB slot was recycled.
            let words: [u32; 18] = [
                2,
                93,
                groups,
                1,
                1,
                0,
                137,
                groups,
                0,
                1,
                0,
                201,
                groups,
                1,
                1,
                count,
                0,
                u32::from(enabled),
            ];
            let args = buffer(heap_type::UPLOAD, std::mem::size_of_val(&words));
            unsafe {
                args.cpu_ptr()
                    .unwrap()
                    .cast::<[u32; 18]>()
                    .write_unaligned(words)
            };
            let target = render_target(1);
            let read = buffer(heap_type::READBACK, SIZE * SIZE * 4);
            let alloc = CommandAllocator::new(ListType::Direct).unwrap();
            let mut list = CommandList::new(ListType::Direct).unwrap();
            list.begin(&alloc).unwrap();
            let tv = TargetView::rtv(&target, None).unwrap();
            unsafe { list.clear_rtv(&tv, [0., 0., 0., 1.], &[]).unwrap() };
            list.set_render_targets(vec![tv], None);
            list.set_viewports_raw(&[(0., 0., SIZE as f32, SIZE as f32, 0., 1.)]);
            list.gfx_root.set_root_signature(rs.clone()).unwrap();
            list.gfx_root.set_constants(0, 0, &[15, 31, 0, 0]).unwrap();
            list.set_mesh_pipeline(pipeline.clone());
            list.set_predication(Some((args.gpu_va + 64, 0)));
            let before = ei_icb.load(Ordering::Relaxed);
            list.execute_indirect(&layout, 3, args.gpu_va, None, Some(args.gpu_va + 60))
                .unwrap();
            assert_eq!(
                ei_icb.load(Ordering::Relaxed),
                before + u64::from(!shader_validation_enabled())
            );
            list.set_predication(None);
            read_slices(&mut list, &target, &read, 1);
            list.close().unwrap();
            queue.try_submit(&[&list.cb]).unwrap();
            queue.wait_idle();
            let pixels = unsafe {
                std::slice::from_raw_parts(read.cpu_ptr().unwrap().cast::<[u8; 4]>(), SIZE * SIZE)
            };
            if !enabled || count == 0 {
                assert_quadrants(pixels, [false; 4], 0);
            } else if count < 3 {
                assert_quadrants(pixels, [true, !object, true, true], 93);
            } else {
                assert_quadrants(pixels, [true; 4], 201);
            }
        }
    }
}

fn phase(dir: &Path, mode: &str) {
    if matches!(mode, "capture" | "validate") {
        draws();
        let shaders = ShaderPipeline::global().unwrap();
        assert_eq!(shaders.stats().compiles, 4);
        if mode == "capture" {
            fs::write(dir.join("namespace"), shaders.converter_fingerprint()).unwrap();
        }
    } else {
        let root = dir.join("shaders");
        precompiled::activate_for_replay(&root, Some(&dir.join("player"))).unwrap();
        let shaders = ShaderPipeline::global().unwrap();
        assert_eq!(shaders.backend(), BackendKind::CacheOnly);
        let cache = pso_cache().unwrap();
        match mode {
            "partial" => {
                let e = mesh::mesh_icb_kernel().err().expect("partial mesh library");
                assert!(e.contains("missing aw2_ei_mesh_icb_vs"), "{e}");
                assert_eq!(cache.stats().compiles, 0);
            }
            "prepare" => {
                let e = run_archive_only(mesh::mesh_icb_kernel)
                    .err()
                    .expect("cold archive");
                assert!(e.contains("archive-only cache miss"), "{e}");
                let count = clear::prewarm_compute_variants().unwrap();
                let report =
                    prewarm_into_cache(cache, &[root.join(precompiled::RECIPES)], 1).unwrap();
                assert_eq!(
                    report.tier1_new_compiles + report.tier1_failed + report.pso_failed,
                    0
                );
                assert_eq!(report.pso_new_compiles, 4);
                assert_eq!(cache.stats().compiles, count as u64 + 4);
                assert!(report.archive_written.as_ref().is_some_and(|p| p.is_file()));
            }
            "prefer-in-pass" | "compute" => {
                run_archive_only(|| {
                    draws();
                    // Two primary and two lazy render descriptors, plus
                    // one shared compute expander. No vertex PSO was saved.
                    assert_eq!(cache.stats().archive_hits, 5);
                    mesh::mesh_icb_kernel().unwrap();
                    assert_eq!(cache.stats().archive_hits, 5);
                    let e = mesh::mesh_icb_expander(&[28], 1)
                        .err()
                        .expect("missing vertex descriptor");
                    assert!(e.contains("archive-only cache miss"), "{e}");
                });
                assert_eq!(cache.stats().compiles, 0);
                assert_eq!(shaders.stats().disk_hits, 4);
            }
            _ => unreachable!(),
        }
        assert_eq!(shaders.stats().compiles, 0);
        eprintln!("{mode} {:?} {:?}", shaders.stats(), cache.stats());
    }
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires physical Metal 4 and the offline Metal compiler"]
fn sealed_mesh_indirect() {
    const CHILD: &str = "PF_MESH_INDIRECT_PHASE";
    if let Ok(mode) = env::var(CHILD) {
        return phase(&env::current_dir().unwrap(), &mode);
    }
    let dir = env::temp_dir().join(format!("pf-mesh-indirect-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = |mode: &str| {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.current_dir(&dir)
            .args([
                "--exact",
                "indirect::sealed_mesh_indirect",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD, mode)
            .env("MTL_DEBUG_LAYER", "1")
            .env_remove("MTL_SHADER_VALIDATION")
            .env("PORT_EI_ICB", "1")
            .env("PORT_EI_INPASS", if mode == "compute" { "0" } else { "1" })
            .env("PORT_ENC_STATS", "1")
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_BACKEND", "inprocess")
            .env("PORT_SHADER_CACHE", dir.join("shaders"))
            .env("PORT_PSO_CACHE", dir.join("pso"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_MANIFEST", "off")
            .env("PORT_PSO_MANIFEST", "off")
            .env_remove("PORT_SHADER_SELECTION")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_PSO_MANIFEST_FALLBACK")
            .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
            .env("METAL_IRCONVERTER_DYLIB", dir.join("absent"));
        match mode {
            "capture" => {
                cmd.env("PORT_PSO_MANIFEST", dir.join("recorded"));
            }
            "validate" => {
                cmd.env("MTL_SHADER_VALIDATION", "1")
                    .env("PORT_PSO_CACHE", "off")
                    .env("PORT_SHADER_CACHE", dir.join("instrumented"));
            }
            _ => {
                cmd.env("HOME", &dir)
                    .env("PATH", dir.join("absent"))
                    .env("PORT_SHADER_BACKEND", "cache-only")
                    .env(
                        "PORT_REQUIRED_SHADER_NAMESPACE",
                        fs::read_to_string(dir.join("namespace")).unwrap(),
                    );
            }
        }
        assert!(cmd.status().unwrap().success(), "{mode}");
    };
    run("validate");
    run("capture");
    let ns = fs::read_to_string(dir.join("namespace")).unwrap();
    let bundle = portable::export(&dir, &ns, 4);
    let source = clear::bundled_source();
    portable::seal(&bundle, &source);
    run("prepare");
    run("prefer-in-pass");
    run("compute");
    precompiled::Bundle::verify(&bundle.root).unwrap();
    portable::seal(
        &bundle,
        &source.replace("aw2_ei_mesh_icb_vs(", "absent_entry("),
    );
    run("partial");
    fs::remove_dir_all(dir).unwrap();
}
