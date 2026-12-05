//! Execute the exported standalone library with the required vertex and draw
//! ABI. Both triangles overlap. The split variant restarts Metal primitive IDs.
use super::*;
use crate::standalone_ordered::{ordered_root, LAYER_VS, ORDERED_PS, ROUTED_VS, SWAPPED_VS};

fn draw(d: &Device, pso: &Obj<dyn MTLRenderPipelineState>, root: &RootSignature, split: bool) {
    let history = words(d, &[3; N * N]);
    let mut args = root.layout().new_argument_buffer();
    args.set_root_descriptor(root.layout(), 0, history.gpuAddress());
    let image = buffer(d, &args.bytes);

    // PFOrderedDraw in native_dxil/geometry/ordered.metal. One live layer
    // and viewport, a triangle list, no index or vertex buffers.
    let mut draw = [0u32; 1040 / 4];
    draw[5] = 1 | (1 << 16);
    draw[6] = 3;
    draw[7] = u32::from(split);
    let draw = words(d, &draw);
    let targets = FORMATS.map(|format| texture(d, format, false));
    let resident = d
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    for b in [&history, &image, &draw] {
        resident.addAllocation(Obj::from_ref(&**b));
    }
    for t in &targets {
        resident.addAllocation(Obj::from_ref(&**t));
    }
    resident.commit();
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(6);
    let table = d.newArgumentTableWithDescriptor_error(&desc).unwrap();
    // Indices are below the table size. The set keeps all pointed-to buffers resident.
    unsafe {
        table.setAddress_atIndex(
            image.gpuAddress(),
            runtime::ARGUMENT_BUFFER_BIND_POINT as usize,
        );
        table.setAddress_atIndex(draw.gpuAddress(), 5);
    }
    let q = d.newMTL4CommandQueue().unwrap();
    let allocator = d.newCommandAllocator().unwrap();
    let cb = d.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    cb.useResidencySet(&resident);
    let pass = MTL4RenderPassDescriptor::new();
    for (slot, t) in targets.iter().enumerate() {
        let c = unsafe { pass.colorAttachments().objectAtIndexedSubscript(slot) };
        c.setTexture(Some(t));
        c.setLoadAction(MTLLoadAction::Clear);
        c.setStoreAction(MTLStoreAction::Store);
    }
    let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    enc.setRenderPipelineState(pso);
    enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
    enc.setViewport(MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N as f64,
        height: N as f64,
        znear: 0.,
        zfar: 1.,
    });
    let count = if split { 3 } else { 6 };
    for start in (0..6).step_by(count) {
        // The vertex stage generates complete triples from these IDs.
        unsafe {
            enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                start,
                count,
                1,
                0,
            );
        }
    }
    enc.endEncoding();
    cb.endCommandBuffer();
    let event = d.newSharedEvent().unwrap();
    let mut command = NonNull::from(&*cb);
    unsafe { q.commit_count(NonNull::from(&mut command), 1) };
    q.signalEvent_value(Obj::from_ref(&*event), 1);
    assert!(
        event.waitUntilSignaledValue_timeoutMS(1, 30_000),
        "GPU timeout"
    );

    let [raw, ids, position] = targets.each_ref().map(read);
    // The first primitive's leading ID is 0, the second's is 3. Both
    // route to physical index zero, but PS receives (5,17) then (8,20).
    let first = 3u32 * 65599 + 5 + 31 * 17;
    let tag = 8 + 31 * 20 + 997;
    let last = first.wrapping_mul(65599).wrapping_add(tag);
    for i in 0..N * N {
        assert_eq!(raw[i], [8., 20., 1., 1.].map(f32::to_bits), "raw pixel {i}");
        assert_eq!(
            ids[i],
            [first, last, tag, 4 * i as u32],
            "ordered pixel {i}"
        );
        let (x, y) = ((i % N) as f32 + 0.5, (i / N) as f32 + 0.5);
        assert_eq!(position[i], [x, y, x, y].map(f32::to_bits));
        // Shared, aligned storage, with the queue finished and no pending use.
        let word = unsafe { history.contents().cast::<u32>().as_ptr().add(i).read() };
        assert_eq!(word, last, "history pixel {i}");
    }
    eprintln!(
        "{} matched {N}x{N} raw indices, primitive IDs and ordered histories, split={split}",
        d.name()
    );
}

fn exercise_pair(dir: &Path, player: bool) {
    let p = ShaderPipeline::with_policy(
        CacheConfig {
            disk_dir: Some(dir.join("cache")),
            memory_limit_bytes: 0,
        },
        if player {
            BackendKind::CacheOnly
        } else {
            BackendKind::InProcess
        },
        CompilerPolicy::Native,
    )
    .unwrap();
    let root = ordered_root();
    let plain = CompileOptions::default();
    let routed = CompileOptions {
        native_ordered_routing: true,
        ..plain.clone()
    };
    let ps = CompileRequest::new(ORDERED_PS, Some(&root), &plain);
    let vs = CompileRequest::new(ROUTED_VS, Some(&root), &routed);
    let pixel = p.compile(&ps).unwrap();
    assert!(pixel.reflection.info.standalone_ordered_inputs().is_some());

    // Reject missing or differently packed indices, ordinary vertices and
    // renamed ordinary vertices, including when every lookup hits on disk.
    let renamed = CompileOptions {
        metal_function_name: Some(native_dxil::ORDERED_VERTEX_ENTRY.into()),
        ..plain.clone()
    };
    for (bytes, options) in [
        (LAYER_VS, &routed),
        (SWAPPED_VS, &routed),
        (ROUTED_VS, &plain),
        (ROUTED_VS, &renamed),
    ] {
        let wrong = CompileRequest::new(bytes, Some(&root), options);
        let e = p
            .compile_graphics(1, &wrong, Some(&ps), || Ok(()))
            .unwrap_err();
        assert!(
            e.to_string().contains("requires pf_ordered_vertex_v1"),
            "{e}"
        );
    }
    let (vertex, checked) = p.compile_graphics(1, &vs, Some(&ps), || Ok(())).unwrap();
    assert_eq!(checked.unwrap(), pixel);
    if player {
        assert_eq!(p.stats().compiles, 0);
        assert_eq!(p.stats().memory_hits, 0);
        assert_eq!(p.stats().disk_hits, 11);
    }
    let d = MTLCreateSystemDefaultDevice().unwrap();
    let pso = pipeline(
        &d,
        dir,
        (&vertex.reflection, &vertex.metallib),
        (&pixel.reflection, &pixel.metallib),
    );
    for split in [false, true] {
        draw(&d, &pso, &root, split);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the Xcode Metal tools"]
fn standalone_ordered_pair_and_sealed_readback() {
    const CHILD: &str = "PORT_TEST_GRAPHICS_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        let kind = std::env::var("PORT_SHADER_BACKEND").unwrap();
        exercise_pair(Path::new(&dir), kind == "cache-only");
        return std::fs::write(Path::new(&dir).join(format!("{kind}.passed")), []).unwrap();
    }
    let dir = std::env::temp_dir().join(format!("standalone-ordered-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for kind in ["inprocess", "cache-only"] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--ignored",
                "--exact",
                "gpu::standalone_ordered_gpu::standalone_ordered_pair_and_sealed_readback",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("PORT_SHADER_BACKEND", kind)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("METAL_IRCONVERTER_DYLIB", dir.join("absent"))
            .env("AW2_DXILCONV", dir.join("absent"))
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT");
        if kind == "cache-only" {
            child
                .env("HOME", &dir)
                .env("PATH", "")
                .env("PORT_SHADERD", dir.join("absent"));
        }
        assert!(
            child.status().unwrap().success(),
            "{kind} failed in {}",
            dir.display()
        );
        assert!(
            dir.join(format!("{kind}.passed")).is_file(),
            "missing {kind} draw"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
