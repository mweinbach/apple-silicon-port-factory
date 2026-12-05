//! Real native command lists. Each run starts with private empty caches and
//! replays the same fixtures in fresh loose and sealed cache-only processes.
#![cfg(target_os = "macos")]

use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::{CommandAllocator, CommandList, CopyLoc},
        descriptor::{self, heap_kind, DescriptorHeap},
        fence::Fence,
        indirect::{arg, IndirectLayout},
        pipeline::ComputePipeline,
        queue::{ListType, Queue},
        resource::Resource,
        views::{self, Entry},
    },
    types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc},
};
use dxil_metal::{
    DescriptorRange, DescriptorRangeType as Class, RootDescriptor, RootDescriptorKind,
    RootParameter, RootParameterKind as Param, RootSignature, RootSignatureDesc,
    RootSignatureVersion, ShaderPipeline, ShaderProducer, StaticSampler,
};
use std::{env, fs, process::Command, sync::Arc};

#[path = "common/converters.rs"]
mod converters;

#[path = "gpu_native_bindings/anisotropy.rs"]
mod anisotropy;
#[path = "gpu_native_bindings/arrays.rs"]
mod arrays;
#[path = "gpu_native_bindings/array_uav.rs"]
mod array_uav;
#[path = "gpu_native_bindings/atomics.rs"]
mod atomics;
#[path = "gpu_native_bindings/axis.rs"]
mod axis;
#[path = "gpu_native_bindings/batches.rs"]
mod batches;
#[path = "gpu_native_bindings/capture.rs"]
mod capture;
#[path = "gpu_native_bindings/comparison.rs"]
mod comparison;
#[path = "gpu_native_bindings/cube.rs"]
mod cube;
#[path = "gpu_native_bindings/draw_feedback.rs"]
mod draw_feedback;
#[path = "gpu_native_bindings/gather.rs"]
mod gather;
#[path = "gpu_native_bindings/graphics.rs"]
mod graphics;
#[path = "gpu_native_bindings/handoff.rs"]
mod handoff;
#[path = "gpu_native_bindings/inactive.rs"]
mod inactive;
#[path = "gpu_native_bindings/indexed_raw.rs"]
mod indexed_raw;
#[path = "gpu_native_bindings/indexed_texture.rs"]
mod indexed_texture;
#[path = "gpu_native_bindings/indexed_volume.rs"]
mod indexed_volume;
#[path = "gpu_native_bindings/indexed_draw.rs"]
mod indexed_draw;
#[path = "gpu_native_bindings/mip.rs"]
mod mip;
#[path = "gpu_native_bindings/ordinary_depth.rs"]
mod ordinary_depth;
#[path = "gpu_native_bindings/packed.rs"]
mod packed;
#[path = "gpu_native_bindings/packed_filter.rs"]
mod packed_filter;
#[path = "gpu_native_bindings/portable.rs"]
mod portable;
#[path = "gpu_native_bindings/projection_capture.rs"]
mod projection_capture;
#[path = "gpu_native_bindings/r32.rs"]
mod r32;
#[path = "gpu_native_bindings/raw_vertex.rs"]
mod raw_vertex;
#[path = "gpu_native_bindings/root_words.rs"]
mod root_words;
#[path = "gpu_native_bindings/resource_heap.rs"]
mod resource_heap;
#[path = "gpu_native_bindings/sampler_heap.rs"]
mod sampler_heap;
#[path = "gpu_native_bindings/slice.rs"]
mod slice;
#[path = "gpu_native_bindings/uav.rs"]
mod uav;
#[path = "gpu_native_bindings/unorm_store.rs"]
mod unorm_store;
#[path = "gpu_native_bindings/texture1d.rs"]
mod texture1d;
#[path = "gpu_native_bindings/view_lod.rs"]
mod view_lod;
// The shared fixture also has helpers gated by the sibling crate metal feature.
#[allow(dead_code, unexpected_cfgs)]
#[path = "../../dxil-metal/tests/native_dxbc/fixtures.rs"]
mod legacy;

const CONTROL: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/control.dxil");
const NULL: Entry = [0; 24];
const GUARD: u32 = 0xdeadbeef;

#[test]
fn native_descriptor_submission() {
    if env::var_os("PORT_TEST_NATIVE_CHILD").is_some() {
        portable::activate();
        let q = Queue::new(ListType::Direct, "native descriptor tests").expect("Metal 4 queue");
        // The first shader-visible view is created only after recording.
        // Exercise a cold draw on the producer and a cold typed store on
        // both cache players. Other operations must tolerate pool growth.
        if env::var("PORT_SHADER_BACKEND").unwrap() == "inprocess" {
            graphics::draw(&q);
            dxbc(&q);
        } else {
            dxbc(&q);
            graphics::draw(&q);
        }
        control(&q, false);
        control(&q, true);
        sampled(&q, true);
        sampled(&q, false);
        packed::run(&q, true);
        packed_filter::run(&q);
        batches::run(&q);
        arrays::tables(&q);
        arrays::direct(&q);
        array_uav::run(&q, true);
        indexed_raw::run(&q);
        indexed_texture::run(&q);
        indexed_draw::run(&q);
        root_words::run(&q);
        uav::run(&q);
        unorm_store::run(&q, true);
        atomics::run(&q);
        comparison::run(&q, false);
        comparison::run(&q, true);
        anisotropy::run(&q);
        ordinary_depth::run(&q);
        cube::run(&q, true);
        slice::run(&q, true);
        view_lod::run(&q);
        r32::run(&q, true);
        raw_vertex::run(&q);
        mip::run(&q);
        inactive::run(&q);
        gather::draw(&q);
        texture1d::run(&q);
        sampler_heap::run(&q);
        resource_heap::run(&q);
        if env::var_os("PORT_TEST_UAV_MANIFEST").is_some() {
            capture::run(&q, true);
        }
        q.wait_idle();
        converters::assert_no_converters();
        let pipeline = ShaderPipeline::global().unwrap();
        let stats = pipeline.stats();
        eprintln!(
            "native {:?}, {} conversions, {} disk hits",
            env::var("PORT_SHADER_BACKEND").unwrap(),
            stats.compiles,
            stats.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits > 0);
            if let Some(bundle) = dxil_metal::precompiled::active() {
                assert_eq!(pipeline.converter_fingerprint(), bundle.namespace);
            }
        } else {
            assert!(stats.compiles > 0);
            let file = std::path::PathBuf::from(env::var_os("PORT_TEST_NATIVE_CHILD").unwrap());
            portable::utility(file.parent().unwrap());
            fs::write(file, pipeline.converter_fingerprint()).unwrap();
        }
        return;
    }
    cache_children("native_descriptor_submission");
}

fn cache_children(test: &str) {
    if d3d12_metal::metal::device().is_none() {
        eprintln!("skipping native descriptor tests (requires Metal 4)");
        return;
    }
    let root = env::temp_dir().join(format!(
        "pf-native-bindings-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let fingerprint = root.join("namespace");
    for backend in ["inprocess", "cache-only", "sealed"] {
        let mut cmd = Command::new(if backend == "sealed" {
            portable::player(&root)
        } else {
            env::current_exe().unwrap()
        });
        cmd.args([
            "--exact",
            test,
            "--include-ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PORT_TEST_NATIVE_CHILD", &fingerprint)
        .env("MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING", "1")
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
        .env("PORT_SHADER_BACKEND", backend)
        .env("PORT_SHADER_CACHE", root.join("shaders"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_CACHE", root.join("psos"))
        .env("PORT_PSO_MANIFEST", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST_FALLBACK", "0")
        .env_remove("PORT_TEST_SEALED_PLAYER")
        .env_remove("PORT_REQUIRED_SHADER_NAMESPACE")
        .env_remove("PORT_SHADER_SELECTION")
        .env_remove("PORT_SHADER_TARGET")
        .env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"))
        .env_remove("AW2_SHADER_FINGERPRINT")
        .env_remove("PORT_SHADER_FINGERPRINT");
        if backend == "sealed" {
            portable::prepare(&root, &mut cmd);
        } else if backend == "cache-only" {
            cmd.env_remove("PORT_SHADER_COMPILER").env(
                "PORT_SHADER_FINGERPRINT",
                fs::read_to_string(&fingerprint).unwrap(),
            );
        } else {
            cmd.env("PORT_SHADER_COMPILER", "native")
                .env("PORT_PSO_MANIFEST", root.join("recipes"))
                .env("PORT_SHADER_MANIFEST", root.join("requests"));
        }
        assert!(cmd.status().unwrap().success(), "{backend} child failed");
    }
    portable::verify(&root);
    fs::remove_dir_all(root).unwrap();
}

fn buffer(words: &[u32]) -> Resource {
    buffer_with_flags(words, resource_flags::ALLOW_UNORDERED_ACCESS)
}

fn buffer_with_flags(words: &[u32], flags: u32) -> Resource {
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: std::mem::size_of_val(words) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: flags,
        ..Default::default()
    };
    let hp = HeapProperties {
        Type: heap_type::UPLOAD,
        ..Default::default()
    };
    let r = Resource::new_committed_default(&desc, &hp, "native shared words").unwrap();
    write(&r, words);
    r
}

fn write(r: &Resource, words: &[u32]) {
    assert!(std::mem::size_of_val(words) <= r.desc.Width as usize);
    unsafe {
        r.cpu_ptr()
            .unwrap()
            .copy_from_nonoverlapping(words.as_ptr().cast(), std::mem::size_of_val(words))
    };
}

fn read<const N: usize>(r: &Resource) -> [u32; N] {
    assert!(N * 4 <= r.desc.Width as usize);
    unsafe { r.cpu_ptr().unwrap().cast::<[u32; N]>().read_unaligned() }
}

fn desc(words: &[u32]) -> [u8; 40] {
    let mut bytes = [0; 40];
    for (dst, word) in bytes.chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

fn put(h: &DescriptorHeap, i: usize, slot: Entry) {
    assert!(i < h.count as usize);
    unsafe { (h.cpu_base as *mut Entry).add(i).write_unaligned(slot) };
    descriptor::bump_desc_heap_gen();
}

fn range(class: Class, reg: u32, space: u32, count: u32, offset: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: class,
        num_descriptors: count,
        base_shader_register: reg,
        register_space: space,
        flags: dxil_metal::root_signature::flags::DESCRIPTORS_VOLATILE,
        offset_in_descriptors_from_table_start: offset,
    }
}

fn signature(params: Vec<Param>, samplers: Vec<StaticSampler>) -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: params
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
        static_samplers: samplers,
    })
}

fn root(kind: RootDescriptorKind, reg: u32) -> Param {
    Param::Descriptor(
        kind,
        RootDescriptor {
            shader_register: reg,
            register_space: 0,
            flags: 0,
        },
    )
}

fn rejected(q: &Queue, list: &CommandList, expected: &str) {
    let e = q.try_submit(&[&list.cb]).unwrap_err();
    assert!(
        e.contains("native descriptor admission") && e.contains(expected),
        "{e}"
    );
}

// The first candidate is table[3], after a hole and an unused t3. The UAV
// follows via APPEND. Store3 has exactly one complete destination and a
// protected suffix. The second lane reads beyond the SRV, inside its backing.
fn control(q: &Queue, indirect: bool) {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 2,
                register_space: 3,
                num_32bit_values: 3,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 3, 1, 2, 2),
                range(Class::Uav, 7, 2, 1, u32::MAX),
            ]),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), CONTROL, "native control").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 6, true, "volatile").unwrap();
    let a = buffer(&[GUARD, GUARD, 11, 22, 100, 200]);
    let b = buffer(&[GUARD, GUARD, 33, 44, 300, 400]);
    let out = buffer(&[GUARD; 12]);
    let srv = |r: &Resource, stride, count| {
        views::srv_entry(
            Some(r),
            Some(&desc(&[0, 1, 0x1688, 0, 1, 0, count, stride])),
        )
        .unwrap()
    };
    let uav = views::uav_entry(Some(&out), Some(&desc(&[39, 1, 1, 0, 7, 0, 0, 0, 1]))).unwrap();
    let slot_a = srv(&a, 8, 1);
    let slot_b = srv(&b, 8, 1);
    // Wrong stride on a distinct view with the same byte count.
    let wrong = buffer(&[0; 5]);
    let bad = srv(&wrong, 4, 2);
    put(&heap, 3, [0xff; 24]); // unused
    put(&heap, 4, bad); // deliberately wrong at recording and prepare time
    put(&heap, 5, uav);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let args = buffer(&[7, 1, 1, 1]);
    let count = buffer(&[1]);
    let record = |list: &mut CommandList| {
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root
            .set_constants(0, 0, &[3, 0, if indirect { 999 } else { 7 }])
            .unwrap();
        list.compute_root.set_table(1, heap.gpu_base + 24).unwrap();
        if indirect {
            let layout =
                IndirectLayout::new(16, &[(arg::CONSTANT, [0, 2, 1]), (arg::DISPATCH, [0; 3])])
                    .unwrap();
            list.execute_indirect(&layout, 1, args.gpu_va, None, Some(count.gpu_va))
                .unwrap();
        } else {
            list.dispatch(1, 1, 1).unwrap();
        }
        // A later root write does not change what the recorded dispatch consumes.
        list.compute_root
            .set_table(1, heap.gpu_base + 5 * 24)
            .unwrap();
        list.close().unwrap();
    };
    record(&mut list);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut list, 0);
    put(&heap, 4, slot_a);
    assert_eq!(q.try_submit_prepared(batch).unwrap().submitted_cbs, 1);
    q.wait_idle();
    let expected = |x, y| {
        [
            GUARD,
            x,
            y,
            7,
            GUARD,
            0,
            0,
            7 * 33,
            GUARD,
            GUARD,
            GUARD,
            GUARD,
        ]
    };
    assert_eq!(read::<12>(&out), expected(11, 22));

    assert!(q
        .try_submit(&[&list.cb])
        .unwrap_err()
        .contains("already submitted"));
    record(&mut list);
    put(&heap, 4, bad);
    rejected(q, &list, "incompatible live view");
    let r = q.execute_command_lists(&mut [&mut list]);
    assert_eq!(r.submitted_cbs, 0);
    assert!(q.take_submission_error().unwrap().contains("slot 3"));
    assert!(q.take_submission_error().is_none());
    q.wait_idle();
    assert_eq!(read::<12>(&out), expected(11, 22));

    // A valid structured input can still overlap the final raw output.
    // Reject the operation even though both accesses use ordinary pointers.
    put(&heap, 4, srv(&out, 8, 1));
    rejected(q, &list, "incompatible overlapping buffer");
    let remapped = buffer(&[0; 4]);
    let slot = views::srv_entry(
        Some(&remapped),
        Some(&desc(&[0, 1, 0x1000, 0, 1, 0, 1, 8])),
    )
    .unwrap();
    put(&heap, 4, slot);
    rejected(q, &list, "unrepresented raw or structured component mapping");
    assert_eq!(read::<12>(&out), expected(11, 22));

    put(&heap, 4, slot_b);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<12>(&out), expected(33, 44));

    record(&mut list);
    put(&heap, 4, NULL);
    q.try_execute_command_lists(&mut [&mut list]).unwrap();
    q.wait_idle();
    assert_eq!(read::<12>(&out), expected(0, 0));
    record(&mut list);
    put(&heap, 4, slot_a);
    put(&heap, 5, NULL);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<12>(&out), expected(0, 0));

    record(&mut list);
    put(&heap, 5, uav);
    let truncated = buffer(&[0; 4]);
    put(&heap, 4, srv(&truncated, 8, 5));
    rejected(q, &list, "truncated");
    put(&heap, 4, slot_b);
    drop(b);
    rejected(q, &list, "live view");

    // Re-recording the same logical command buffer must detach all checks.
    list.begin(&alloc).unwrap();
    list.copy_buffer(&out, 0, &a, 8, 4).unwrap();
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<1>(&out), [11]);
}

fn texture(format: u32, layers: u16, mips: u16, flags: u32) -> Resource {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 4,
        Height: 2,
        DepthOrArraySize: layers,
        MipLevels: mips,
        SampleCount: 1,
        Format: format,
        Flags: flags,
        ..Default::default()
    };
    Resource::new_committed_default(
        &d,
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "native texture",
    )
    .unwrap()
}

fn footprint(width: u32, height: u32) -> PlacedFootprint {
    PlacedFootprint {
        offset: 0,
        format: 2,
        width,
        height,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    }
}

// A single-mip SRV with MostDetailedMip=1. Level zero in the shader must
// address this exact view, including when it lives in a Metal view pool.
fn colors(q: &Queue) -> (Resource, Entry) {
    let tex = colors_resource(q, [11., 22.]);
    let slot = color_slot(&tex);
    (tex, slot)
}

fn colors_resource(q: &Queue, [a, b]: [f32; 2]) -> Resource {
    let tex = texture(2, 1, 2, 0);
    let src = buffer(&[0; 64]);
    write(&src, &[a, 0., 0., 1., b, 0., 0., 1.].map(f32::to_bits));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.copy_texture_region(
        CopyLoc::Subresource(&tex, 1),
        [0; 3],
        CopyLoc::Footprint(&src, footprint(2, 1)),
        None,
    )
    .unwrap();
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    tex
}

fn color_slot(tex: &Resource) -> Entry {
    views::srv_entry(Some(tex), Some(&desc(&[2, 4, 0x1688, 0, 1, 1]))).unwrap()
}

fn sampled(q: &Queue, statics: bool) {
    let shader = include_bytes!("../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
    let mut params = vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
        root(RootDescriptorKind::Uav, 0),
    ];
    let mut samplers = vec![];
    if statics {
        for reg in [1, 0] {
            samplers.push(StaticSampler {
                shader_register: reg,
                filter: 0,
                address_u: if reg == 0 { 2 } else { 3 },
                ..Default::default()
            });
        }
    } else {
        params.push(Param::DescriptorTable(vec![range(
            Class::Sampler,
            0,
            0,
            2,
            0,
        )]));
    }
    let rs = signature(params, samplers);
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native samplers").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let tex = colors_resource(q, [11., 22.]);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "textures").unwrap();
    let sh = DescriptorHeap::new(heap_kind::SAMPLER, 2, true, "samplers").unwrap();
    let out = buffer(&[GUARD; 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let record = |list: &mut CommandList| {
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, if statics { 0 } else { sh.gpu_base });
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        if !statics {
            list.compute_root.set_table(2, sh.gpu_base).unwrap();
        }
        let address_patch = IndirectLayout::new(
            20,
            &[
                (arg::UNORDERED_ACCESS_VIEW, [1, 0, 0]),
                (arg::DISPATCH, [0; 3]),
            ],
        )
        .unwrap();
        let error = list
            .execute_indirect(&address_patch, 1, out.gpu_va, Some(&[0; 20]), None)
            .unwrap_err();
        assert!(error.contains("GPU-written root address"), "{error}");
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
    };
    let sampler = |u, bias| {
        views::sampler_entry(&views::SamplerDesc {
            address: [u, 1, 1],
            max_anisotropy: 1,
            comparison: 1,
            max_lod: f32::MAX,
            mip_lod_bias: bias,
            ..Default::default()
        })
        .unwrap()
    };
    // Keep the static case lazy. For dynamic slots only the states need to
    // exist at dispatch. Install and replace their IDs after Close.
    let entries = (!statics).then(|| (sampler(2, 0.), sampler(3, 0.), sampler(2, 16.0)));
    record(&mut list);
    if let Some((mirror, clamp, invalid_bias)) = entries {
        rejected(q, &list, "Sampler");
        put(&sh, 0, invalid_bias);
        put(&sh, 1, clamp);
        rejected(q, &list, "MipLODBias");
        put(&sh, 0, mirror);
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<128>(&out), [0; 128], "null texture reads");

    record(&mut list);
    let wrong_shape = texture(2, 2, 1, 0);
    put(
        &heap,
        0,
        views::srv_entry(Some(&wrong_shape), None).unwrap(),
    );
    rejected(q, &list, "incompatible live view");
    let wrong_format = texture(42, 1, 1, 0);
    put(
        &heap,
        0,
        views::srv_entry(Some(&wrong_format), None).unwrap(),
    );
    rejected(q, &list, "numeric format");
    let clamp = desc(&[2, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()]);
    put(
        &heap,
        0,
        views::srv_entry(Some(&tex), Some(&clamp)).unwrap(),
    );
    rejected(q, &list, "ResourceMinLODClamp");

    put(&heap, 0, color_slot(&tex));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let pair = |a, b| [a, 0., 0., 1., b, 0., 0., 1.].map(f32::to_bits);
    assert_eq!(read::<8>(&out), pair(22., 11.), "mirror then clamp");
    // Shader Validation checks the actual source of a copied pool slot.
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{MTLAllocation, MTLPixelFormat, MTLResidencySet, MTLTextureType};
    let device = d3d12_metal::metal::device().unwrap();
    let mip = |tex: &Resource| {
        tex.texture_view(
            MTLPixelFormat::RGBA32Float,
            MTLTextureType::Type2D,
            (1, 1),
            (0, 1),
        )
        .unwrap()
    };
    assert!(device
        .residency
        .containsAllocation(ProtocolObject::from_ref(&*mip(&tex))));

    record(&mut list);
    // Only the gated submission below may pin this replacement. Earlier
    // submissions can still have releases queued on the background reaper.
    let late = colors_resource(q, [33., 44.]);
    put(&heap, 0, color_slot(&late));
    // Keep a handle to observe membership after the D3D owner dies.
    let view = mip(&late);
    let source: &ProtocolObject<dyn MTLAllocation> = ProtocolObject::from_ref(&*view);
    if let Some((mirror, clamp, _)) = entries {
        put(&sh, 0, clamp);
        put(&sh, 1, mirror);
    }
    write(&out, &[GUARD; 8]);
    // Hold the GPU behind a real wait while dropping both original heaps
    // and the texture (including its mip view) after queue acceptance.
    let mut stale = CommandList::new(ListType::Direct).unwrap();
    record(&mut stale);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let result = q.try_execute_command_lists(&mut [&mut list]);
    // Flush coalesced work while the gate is closed. This keeps the lease
    // on the queue for the synchronous collection in wait_idle.
    q.flush_timeline();
    drop((heap, sh, tex, late));
    device.commit_residency();
    let resident_while_blocked = device.residency.containsAllocation(source);
    gate.signal_cpu(1);
    result.unwrap();
    q.wait_idle();
    assert!(resident_while_blocked);
    assert!(!device.residency.containsAllocation(source));
    assert_eq!(
        read::<8>(&out),
        if statics {
            pair(44., 33.)
        } else {
            pair(33., 44.)
        }
    );
    rejected(q, &stale, "no live bound heap");
}

// The project's signed SM5 compute guest copies b0 to each typed float4
// UAV element. The root table has 142 preceding CBV/SRV slots.
fn dxbc(q: &Queue) {
    let rs = legacy::compute_root();
    let p = Arc::new(ComputePipeline::new(rs.clone(), &legacy::guest_cs(), "native SM5").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxbc);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 150, true, "SM5 table").unwrap();
    let color = [0.25, 0.5, 0.75, 1.].map(f32::to_bits);
    let constants = buffer(&color);
    let out = buffer(&[GUARD; 264]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let record = |list: &mut CommandList| {
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
    };
    record(&mut list);
    put(&heap, 0, views::cbv_entry(constants.gpu_va, 20));
    rejected(q, &list, "outside a live allocation");
    put(&heap, 0, views::cbv_entry(constants.gpu_va, 16));
    let typed =
        |fmt, first, n| views::uav_entry(Some(&out), Some(&desc(&[fmt, 1, first, 0, n]))).unwrap();
    put(&heap, 142, typed(3, 0, 64));
    rejected(q, &list, "numeric format");
    let read_only = buffer_with_flags(&[GUARD; 264], 0);
    for first in [0, 1] {
        let denied =
            views::uav_entry(Some(&read_only), Some(&desc(&[2, 1, first, 0, 63]))).unwrap();
        put(&heap, 142, denied);
        rejected(q, &list, "ALLOW_UNORDERED_ACCESS");
    }
    for first in [0, 1] {
        if first != 0 {
            record(&mut list);
        }
        write(&out, &[GUARD; 264]);
        put(&heap, 142, typed(2, first, 63));
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        for (i, got) in read::<264>(&out).chunks_exact(4).enumerate() {
            let expected = if (first..first + 63).contains(&(i as u32)) {
                color
            } else {
                [GUARD; 4]
            };
            assert_eq!(got, expected, "SM5 element {i}, first={first}");
        }
    }
}
