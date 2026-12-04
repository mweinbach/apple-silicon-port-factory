//! Physical Metal 4 differential controls. Commands and prerequisites are in
//! docs/design/LINEAR_COMPUTE.md. Explicit opt-in makes a missing device or converter
//! a test failure, and keeps the process-wide switch out of other test binaries.
#![cfg(target_os = "macos")]

use std::sync::Arc;

use d3d12_metal::metal::{
    self,
    binding::{RootState, UploadRing},
    cmdlist::{CommandAllocator, CommandList},
    descriptor::{self, heap_kind, DescriptorHeap},
    indirect::{arg, IndirectLayout},
    linear::{self, HeapImage, LinearCompute, LinearEncoder},
    pipeline::{self, ComputePipeline, MtlComputePipeline},
    queue::{ListType, Queue},
    resource::Resource,
    views,
};
use d3d12_metal::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
use dxil_metal::{
    linear::{Layout, Slot, Source},
    runtime::DescriptorTableEntry as Entry,
    *,
};
use objc2_metal::*;

#[path = "linear/capture.rs"]
mod capture;
#[path = "linear/samplers.rs"]
mod samplers;
#[path = "linear/textures.rs"]
mod textures;

const GUARD: u32 = 0xbad0_cafe;
const BUFFERS: &[u8] = include_bytes!("../../dxil-metal/tests/fixtures/linear_bindings.cs.dxil");

fn signed(bytes: &[u8]) -> Vec<u8> {
    let mut blob = bytes.to_vec();
    let checksum = hash::dxbc_checksum(&blob[20..]);
    blob[4..20].copy_from_slice(&checksum);
    blob
}

fn gpu() -> Queue {
    assert!(
        linear::enabled(),
        "set PORT_SHADER_LINEAR=1 before launching the test"
    );
    eprintln!(
        "Metal device {}",
        metal::device().expect("Metal 4 device").dev.name()
    );
    Queue::new(ListType::Direct, "linear comparison").unwrap()
}

fn resource(desc: ResourceDesc) -> Arc<Resource> {
    let heap = HeapProperties {
        Type: heap_type::DEFAULT,
        ..Default::default()
    };
    let r = Arc::new(Resource::new_committed_default(&desc, &heap, "linear test").unwrap());
    r.register_ptr();
    r
}

fn buffer(n: usize, writable: bool) -> Arc<Resource> {
    let b = resource(ResourceDesc {
        Dimension: dim::BUFFER,
        Width: (n * 4) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: if writable {
            resource_flags::ALLOW_UNORDERED_ACCESS
        } else {
            0
        },
        ..Default::default()
    });
    fill(&b, |_| GUARD);
    b
}

fn words(b: &Resource) -> Vec<u32> {
    let m = b.buffer().unwrap();
    assert_eq!(m.storageMode(), MTLStorageMode::Shared);
    // Tests wait for queue completion before inspecting any shared output.
    unsafe {
        std::slice::from_raw_parts(m.contents().as_ptr().cast::<u32>(), m.length() / 4).to_vec()
    }
}

fn fill(b: &Resource, value: impl Fn(usize) -> u32) {
    let m = b.buffer().unwrap();
    assert_eq!(m.storageMode(), MTLStorageMode::Shared);
    for i in 0..m.length() / 4 {
        unsafe { m.contents().as_ptr().cast::<u32>().add(i).write(value(i)) };
    }
}

fn put(heap: &DescriptorHeap, index: usize, bytes: [u8; 24]) {
    assert!(index < heap.count as usize);
    unsafe { (heap.cpu_base as *mut [u8; 24]).add(index).write(bytes) };
    descriptor::bump_desc_heap_gen();
}

fn record(q: &Queue, encode: impl FnOnce(&mut CommandList), before_submit: impl FnOnce()) {
    let allocator = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&allocator).unwrap();
    encode(&mut list);
    list.close().unwrap();
    before_submit();
    metal::device().unwrap().commit_residency();
    q.submit_immediate_list(&mut list);
    q.wait_idle();
}

/// One group, identical slot and queue for compatible, linear and authored MSL.
fn dispatch(q: &Queue, pso: &MtlComputePipeline, root: u64, tg: [u32; 3]) {
    let dev = metal::device().unwrap();
    let alloc = dev.dev.newCommandAllocator().unwrap();
    let cb = dev.dev.newCommandBuffer().unwrap();
    let args = metal::binding::new_argument_table("linear readback").unwrap();
    unsafe { args.setAddress_atIndex(root, runtime::ARGUMENT_BUFFER_BIND_POINT as usize) };
    dev.commit_residency();
    cb.beginCommandBufferWithAllocator(&alloc);
    let e = cb.computeCommandEncoder().unwrap();
    e.setComputePipelineState(pso);
    e.setArgumentTable(Some(&args));
    e.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize {
            width: 1,
            height: 1,
            depth: 1,
        },
        MTLSize {
            width: tg[0] as usize,
            height: tg[1] as usize,
            depth: tg[2] as usize,
        },
    );
    e.endEncoding();
    cb.endCommandBuffer();
    q.submit(&[&cb]);
    q.wait_idle();
}

struct Buffers {
    cbv: Arc<Resource>,
    seed: Arc<Resource>,
    inputs: [Arc<Resource>; 2],
    output: Arc<Resource>,
    heap: DescriptorHeap,
}

impl Buffers {
    fn new() -> Self {
        let v = Self {
            cbv: buffer(128, false),
            seed: buffer(24, false),
            inputs: [buffer(8, false), buffer(8, false)],
            output: buffer(64, true),
            heap: DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8, true, "sparse table").unwrap(),
        };
        fill(&v.cbv, |i| if i == 64 { 17 } else { GUARD });
        fill(&v.seed, |i| 100 + i as u32);
        fill(&v.inputs[0], |i| 10 + i as u32);
        fill(&v.inputs[1], |i| 20 + i as u32);
        for (i, e) in v.entries().iter().enumerate() {
            put(&v.heap, i, e.to_bytes());
        }
        v
    }

    fn entries(&self) -> [Entry; 8] {
        let mut e = [Entry::NULL; 8];
        e[5] = Entry::buffer(self.inputs[0].gpu_va, 32);
        e[6] = Entry::buffer(self.inputs[1].gpu_va, 32);
        e[7] = Entry::buffer(self.output.gpu_va + 16, 224);
        e
    }

    fn bind(&self, root: &mut RootState, rs: &Arc<RootSignature>) {
        root.set_root_signature(rs.clone()).unwrap();
        root.set_constants(0, 0, &[0, 3, 0]).unwrap();
        root.set_descriptor(1, self.cbv.gpu_va + 256).unwrap();
        root.set_descriptor(2, self.seed.gpu_va + 32).unwrap();
        root.set_table(3, self.heap.gpu_base + 2 * 24).unwrap();
    }
}

fn expect_block(words: &mut [u32], base: usize, scale: u32, tag: u32, input: u32) {
    for i in 0..8 {
        words[4 + base + i] = 108 + i as u32 + scale * (input + i as u32) + 17 + tag;
    }
}

#[test]
#[ignore = "physical Metal 4 and PORT_SHADER_LINEAR=1"]
fn control_inline_arrays_rebinding_and_gpu_patched_indirect() {
    let q = gpu();
    let dxil = signed(BUFFERS);
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&dxil).unwrap());
    let base = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "linear arrays").unwrap());
    let trial = base.linear_trial().unwrap();
    let flat = trial.wait().unwrap();
    assert_ne!(base.shader.key, flat.shader_key);
    assert_eq!(flat.threadgroup, [8, 1, 1]);
    let b = Buffers::new();
    let mut root = RootState::default();
    b.bind(&mut root, &rs);
    let mut ring = UploadRing::default();
    let mut expected = vec![GUARD; 64];
    expect_block(&mut expected, 0, 3, 0, 10);
    dispatch(
        &q,
        &base.pso,
        root.flush(&mut ring).unwrap(),
        base.threadgroup,
    );
    assert_eq!(words(&b.output), expected);
    fill(&b.output, |_| GUARD);
    let heaps = [b.heap.gpu_base, 0];
    assert!(flat
        .encoder
        .upload_live(&mut UploadRing::new_gpu_scratch(), &root, heaps)
        .is_err());
    // Failures after reserving the upload must leave the ring cursor reusable.
    let (checkpoint, _) = ring.alloc(1, 256).unwrap();
    let stale = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8, true, "expired").unwrap();
    let expired = stale.gpu_base;
    drop(stale);
    root.set_table(3, expired + 48).unwrap();
    assert!(flat
        .encoder
        .upload_live(&mut ring, &root, [expired, 0])
        .unwrap_err()
        .contains("missing"));
    root.set_table(3, b.heap.gpu_base + 48).unwrap();
    assert!(flat
        .encoder
        .upload_live(&mut ring, &root, [b.heap.gpu_base + 24, 0])
        .is_err());
    root.set_table(3, b.heap.gpu_base + 3 * 24).unwrap();
    assert!(flat
        .encoder
        .upload_live(&mut ring, &root, heaps)
        .unwrap_err()
        .contains("outside"));
    root.set_table(3, b.heap.gpu_base + 2 * 24).unwrap();
    let addr = flat.encoder.upload_live(&mut ring, &root, heaps).unwrap();
    assert_eq!(addr, checkpoint + 256);
    dispatch(&q, &flat.pso, addr, flat.threadgroup);
    assert_eq!(words(&b.output), expected);
    fill(&b.output, |_| GUARD);

    // A live, resident Metal VA outside the D3D resource registry is legal for the
    // compatible bind. It must force a real switch back from the flat pipeline.
    let unregistered = metal::device()
        .unwrap()
        .dev
        .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
        .unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(
            b.seed
                .buffer()
                .unwrap()
                .contents()
                .as_ptr()
                .cast::<u32>()
                .add(8),
            unregistered.contents().as_ptr().cast::<u32>(),
            8,
        )
    };
    let allocation = objc2::runtime::ProtocolObject::from_ref(&*unregistered);
    metal::device().unwrap().add_resident(allocation);
    let args = buffer(4, false);
    fill(&args, |i| [32, 1, 1, 1][i]);
    let predicate = buffer(2, false);
    fill(&predicate, |_| 0);
    let indirect =
        IndirectLayout::new(16, &[(arg::CONSTANT, [0, 0, 1]), (arg::DISPATCH, [0; 3])]).unwrap();
    let second = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8, true, "rebound heap").unwrap();
    let mut entries = b.entries();
    entries.swap(5, 6);
    for (i, e) in entries.iter().enumerate() {
        put(&second, i, e.to_bytes());
    }
    record(
        &q,
        |list| {
            list.set_compute_pipeline(base.clone());
            list.set_descriptor_heaps(heaps[0], 0);
            b.bind(&mut list.compute_root, &rs);
            list.dispatch(1, 1, 1).unwrap();
            list.compute_root.set_constants(0, 0, &[8, 5, 1]).unwrap();
            list.dispatch(1, 1, 1).unwrap();
            list.compute_root.set_constants(0, 0, &[16]).unwrap();
            list.compute_root
                .set_descriptor(2, unregistered.gpuAddress())
                .unwrap();
            list.dispatch(1, 1, 1).unwrap();
            list.compute_root
                .set_descriptor(2, b.seed.gpu_va + 32)
                .unwrap();
            list.compute_root.set_constants(0, 0, &[24]).unwrap();
            list.dispatch(1, 1, 1).unwrap();
            list.execute_indirect(&indirect, 1, args.gpu_va, None, None)
                .unwrap();
            list.compute_root.set_constants(0, 0, &[40]).unwrap();
            assert!(flat
                .encoder
                .upload_live(&mut ring, &list.compute_root, heaps)
                .unwrap_err()
                .contains("parameter 0"));
            list.compute_root.set_constants(0, 1, &[7, 1]).unwrap();
            list.set_descriptor_heaps(second.gpu_base, 0);
            // Even switching back to the original heap requires a fresh bind.
            list.set_descriptor_heaps(heaps[0], 0);
            assert!(flat
                .encoder
                .upload_live(&mut ring, &list.compute_root, heaps)
                .unwrap_err()
                .contains("parameter 3"));
            list.set_descriptor_heaps(second.gpu_base, 0);
            list.compute_root
                .set_table(3, second.gpu_base + 2 * 24)
                .unwrap();
            list.dispatch(1, 1, 1).unwrap();
            // EQUAL_ZERO suppresses this write. Predicated dispatch must use the
            // compatible indirect path even when the direct trial is ready.
            list.compute_root.set_constants(0, 0, &[48]).unwrap();
            list.set_predication(Some((predicate.gpu_va, 0)));
            list.dispatch(1, 1, 1).unwrap();
        },
        || {},
    );
    metal::device().unwrap().remove_resident(allocation);
    for offset in [8, 16, 24, 32] {
        expect_block(&mut expected, offset, 5, 1, 20);
    }
    expect_block(&mut expected, 40, 7, 1, 10);
    assert_eq!(words(&b.output), expected);
    let stats = trial.stats();
    assert_eq!(
        (
            stats.encoded,
            stats.declined,
            stats.pending,
            stats.upload_bytes
        ),
        (4, 1, 0, 4 * 512)
    );
    assert!(trial.first_guard_failure().unwrap().contains("unknown"));
    eprintln!("inline, dynamic array, fallback, indirect patch and heap rebind matched, {stats:?}");
}

#[test]
#[ignore = "physical Metal 4 and PORT_SHADER_LINEAR=1"]
fn control_volatile_update_after_close_and_frozen_replay() {
    let q = gpu();
    let dxil = signed(BUFFERS);
    let mut d = RootSignatureDesc::from_blob(&dxil).unwrap();
    d.version = RootSignatureVersion::V1_0;
    let rs = RootSignature::new_deferred(d);
    let base = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "volatile").unwrap());
    let trial = base.linear_trial().unwrap();
    assert!(trial.wait().err().unwrap().contains("volatile"));
    let b = Buffers::new();
    let mut final_entries = b.entries();
    final_entries[5] = final_entries[6];
    record(
        &q,
        |list| {
            list.set_compute_pipeline(base.clone());
            list.set_descriptor_heaps(b.heap.gpu_base, 0);
            b.bind(&mut list.compute_root, &rs);
            list.dispatch(1, 1, 1).unwrap();
        },
        || put(&b.heap, 5, final_entries[5].to_bytes()),
    );
    let mut expected = vec![GUARD; 64];
    expect_block(&mut expected, 0, 3, 0, 20);
    assert_eq!(words(&b.output), expected);
    assert_eq!((trial.stats().declined, trial.stats().encoded), (1, 0));
    let flat = LinearCompute::build(&rs, &dxil, true, false).unwrap();
    let mut root = RootState::default();
    b.bind(&mut root, &rs);
    let mut ring = UploadRing::default();
    assert!(flat
        .encoder
        .upload_live(&mut ring, &root, [b.heap.gpu_base, 0])
        .unwrap_err()
        .contains("volatile"));
    fill(&b.output, |_| GUARD);
    // The live heap now contains the old value. Replay must use the frozen final bytes.
    put(&b.heap, 5, b.entries()[5].to_bytes());
    let image = HeapImage {
        base: b.heap.gpu_base,
        entries: &final_entries,
    };
    let va = flat
        .encoder
        .upload_snapshot(&mut ring, &root, [Some(image), None])
        .unwrap();
    dispatch(&q, &flat.pso, va, flat.threadgroup);
    assert_eq!(words(&b.output), expected);
}

#[test]
#[ignore = "physical Metal 4 and PORT_SHADER_LINEAR=1"]
fn control_strict_lookups_never_schedule_conversion() {
    let dxil = signed(BUFFERS);
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&dxil).unwrap());
    if BackendKind::from_env() == Some(BackendKind::CacheOnly) {
        // Fresh process with only the compatible Tier-1 entry. Exercise default,
        // misspelled and exact opt-in settings without racing process-wide state.
        let q = Queue::new(ListType::Direct, "cache-only readback").unwrap();
        let enabled = std::env::var("PORT_SHADER_LINEAR").as_deref() == Ok("1");
        assert_eq!(linear::enabled(), enabled);
        let p = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "cached explicit").unwrap());
        if enabled {
            assert!(p
                .linear_trial()
                .unwrap()
                .result()
                .unwrap()
                .err()
                .unwrap()
                .contains("disabled"));
        } else {
            assert!(p.linear_trial().is_none());
        }
        let b = Buffers::new();
        if !enabled {
            assert!(
                linear::enable_binding_tracking().is_err(),
                "late tracking would miss live objects"
            );
        }
        record(
            &q,
            |list| {
                list.set_compute_pipeline(p.clone());
                list.set_descriptor_heaps(b.heap.gpu_base, 0);
                b.bind(&mut list.compute_root, &rs);
                list.dispatch(1, 1, 1).unwrap();
            },
            || {},
        );
        let mut expected = vec![GUARD; 64];
        expect_block(&mut expected, 0, 3, 0, 10);
        assert_eq!(words(&b.output), expected);
        let pipeline = ShaderPipeline::global().unwrap();
        assert_eq!(pipeline.backend(), BackendKind::CacheOnly);
        assert_eq!(pipeline.stats().compiles, 0);
        return;
    }
    let _q = gpu();
    // Warm both variants. A strict lookup must still decline a new trial.
    let build = || ComputePipeline::new(rs.clone(), &dxil, "strict lookups").unwrap();
    let warm = build();
    let flat = warm.linear_trial().unwrap().wait().unwrap();
    let pipeline = ShaderPipeline::global().unwrap();
    assert!(pipeline.cache().has_cached_entry(warm.shader.key));
    assert!(
        !pipeline.cache().has_cached_entry(flat.shader_key),
        "use a dedicated cache for this test"
    );
    let n = pipeline.stats().compiles;
    for p in [
        cache::run_cache_only(build),
        pso_cache::run_archive_only(build),
    ] {
        let trial = p.linear_trial().unwrap();
        assert!(trial.result().unwrap().err().unwrap().contains("disabled"));
    }
    assert_eq!(ShaderPipeline::global().unwrap().stats().compiles, n);
    assert!(cache::run_cache_only(|| LinearCompute::build(&rs, &dxil, false, false)).is_err());
    for flag in [None, Some("true"), Some("1")] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "control_strict_lookups_never_schedule_conversion",
                "--ignored",
                "--test-threads=1",
            ])
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", pipeline.converter_fingerprint())
            .env("PORT_SHADERD", "/nonexistent/dxil-metald")
            .env(
                "METAL_IRCONVERTER_DYLIB",
                "/nonexistent/libmetalirconverter.dylib",
            )
            .env_remove("PORT_SHADER_LINEAR");
        if let Some(value) = flag {
            child.env("PORT_SHADER_LINEAR", value);
        }
        assert!(
            child.status().unwrap().success(),
            "cache-only control with {flag:?}"
        );
    }
}

/// Isolate the extra CPU work for the exact mixed-buffer fixture. There is no
/// GPU submission, command-list lock, pass timing, shader compilation or queue
/// wait inside the measured loop. No timing threshold is a correctness gate.
#[test]
#[ignore = "local CPU timing with Metal allocations and PORT_SHADER_LINEAR=1"]
fn measure_changed_root_uploads() {
    use std::{hint::black_box, time::Instant};
    let _q = gpu();
    let dxil = signed(BUFFERS);
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&dxil).unwrap());
    let p = ComputePipeline::new(rs.clone(), &dxil, "CPU remapping").unwrap();
    let encoder = &p.linear_trial().unwrap().wait().unwrap().encoder;
    let b = Buffers::new();
    let mut root = RootState::default();
    b.bind(&mut root, &rs);
    let mut ring = UploadRing::default();
    const N: usize = 2048;
    let mut measure = |extra| {
        // All earlier allocations in this test were CPU-only and never submitted.
        ring.reset();
        let start = Instant::now();
        for i in 0..N {
            root.set_constants(0, 2, &[(i & 1) as u32]).unwrap();
            black_box(root.flush(&mut ring).unwrap());
            if extra {
                black_box(
                    encoder
                        .upload_live(&mut ring, &root, [b.heap.gpu_base, 0])
                        .unwrap(),
                );
            }
        }
        start.elapsed().as_nanos() / N as u128
    };
    measure(true);
    measure(false);
    let mut times = [vec![], vec![]];
    for round in 0..11 {
        for n in [round % 2, 1 - round % 2] {
            times[n].push(measure(n == 1));
        }
    }
    for t in &mut times {
        t.sort_unstable();
    }
    eprintln!("median of 11 x {N} changed roots, CPU ns per iteration, compatible {} ({} bytes), compatible plus remap {} ({} extra bytes before allocator alignment)",
        times[0][5],rs.layout().size,times[1][5],encoder.plan().upload_bytes());
}
