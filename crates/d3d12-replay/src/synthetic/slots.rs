//! A CPU clear copy and two late shader descriptors in a real trace stream.
//! The direct shader stores 42 through a raw view of the second word.
use super::*;
use crate::{metal_backend::MetalBackend, replay};

mod mip;

const GUARD: u32 = 0x5a5a_5a5a;
const READ: u64 = 12;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Case {
    Valid,
    UnknownClear,
    Structured,
    ReleasedBuffer,
    ReleasedHeap,
    AmbiguousAddress,
}

fn compute(rs: &RootSignatureDesc, dxil: &[u8]) -> Writer<Vec<u8>> {
    let mut w = Writer::new(Vec::new()).unwrap();
    let mut emit = |c: Call<'_>| w.write(&c, 0).unwrap();
    emit(Call::CreateDevice {
        device: DEV,
        feature_level: 0xc200,
    });
    emit(Call::CreateCommandQueue {
        device: DEV,
        queue: QUEUE,
        desc: bytes_of(&CommandQueueDesc::default()),
    });
    emit(Call::CreateCommandAllocator {
        device: DEV,
        allocator: ALLOC,
        list_type: 0,
    });
    emit(Call::CreateRootSignature {
        device: DEV,
        root_signature: RS,
        blob: &rs.to_blob(),
    });
    let cs = signed(dxil);
    emit(Call::CreateComputePipelineState {
        device: DEV,
        pso: PSO,
        root_signature: RS,
        cs: &cs,
        flags: 0,
    });
    w
}

fn trace(case: Case) -> Vec<u8> {
    const UP: u64 = 10;
    const OUT: u64 = 11;
    const STAGE: u64 = 20;
    const VISIBLE: u64 = 21;
    const CPU: u64 = 0x10000;
    const DST: u64 = 0x20000;
    const GPU: u64 = 0x30000;
    const STEP: u64 = RESOURCE_DESCRIPTOR_SIZE as u64;
    let rs = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: dxil_metal::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        parameters: vec![],
        static_samplers: vec![],
    };
    let mut w = compute(
        &rs,
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/coherent66.dxil"),
    );
    let mut emit = |c: Call<'_>| w.write(&c, 0).unwrap();
    for (resource, kind) in [
        (UP, heap_type::UPLOAD),
        (OUT, heap_type::DEFAULT),
        (READ, heap_type::READBACK),
    ] {
        let flags = if resource == OUT {
            resource_flags::ALLOW_UNORDERED_ACCESS
        } else {
            0
        };
        // A malformed trace can claim overlapping recorded addresses even
        // when playback has two unrelated backing allocations.
        let alias = case == Case::AmbiguousAddress && resource == READ;
        let size = if resource == OUT { 16 } else { 512 };
        emit(Call::CreateCommittedResource {
            device: DEV,
            resource,
            heap_properties: bytes_of(&HeapProperties {
                Type: kind,
                ..Default::default()
            }),
            heap_flags: 0,
            desc: bytes_of(&buffer_desc(size, flags)),
            initial_state: if resource == UP { 0xac3 } else { 0x400 },
            clear_value: None,
            gpu_va: if alias {
                (UP << 24) + 256
            } else {
                resource << 24
            },
        });
    }
    emit(Call::WriteResource {
        resource: UP,
        subresource: 0,
        offset: 0,
        data: bytes_of(&[GUARD; 4]),
    });
    emit(Call::CreateCommandList {
        device: DEV,
        list: 30,
        list_type: 0,
        allocator: ALLOC,
        initial_pso: 0,
    });
    for dst in [OUT, READ] {
        emit(Call::CopyBufferRegion {
            list: 30,
            dst,
            dst_offset: 0,
            src: UP,
            src_offset: 0,
            size: 16,
        });
    }
    emit(Call::ResourceBarrier {
        list: 30,
        barriers: bytes_of(&transition(OUT, 0x400, 8, 0)),
    });
    emit(Call::Close { list: 30 });
    emit(Call::ExecuteCommandLists {
        queue: QUEUE,
        lists: U64s::from_slice(&[30]),
    });

    for (heap, cpu_start, gpu_start) in [(STAGE, CPU, 0), (VISIBLE, DST, GPU)] {
        let d = DescriptorHeapDesc {
            NumDescriptors: 4,
            Flags: u32::from(heap == VISIBLE),
            ..Default::default()
        };
        emit(Call::CreateDescriptorHeap {
            device: DEV,
            heap,
            desc: bytes_of(&d),
            cpu_start,
            gpu_start,
        });
    }
    let raw = [39u32, 1, 1, 0, 1, 0, 0, 0, 1, 0];
    let structured = [0u32, 1, 1, 0, 1, 4, 0, 0, 0, 0];
    let mut clear = raw;
    clear[2] = 2;
    emit(Call::CreateUnorderedAccessView {
        resource: OUT,
        counter: 0,
        desc: Some(bytes_of(&clear)),
        dest: CPU,
    });
    emit(Call::CopyDescriptorsSimple {
        count: 1,
        dest: CPU + STEP,
        src: CPU,
        heap_type: 0,
    });
    emit(Call::CopyDescriptorsSimple {
        count: 1,
        dest: DST,
        src: CPU,
        heap_type: 0,
    });
    // Overwrite the clear's source. Both the latest UAV and the late
    // shader location differ from the copied CPU handle used by the clear.
    for (dest, desc) in [
        (CPU, &raw),
        (CPU + 2 * STEP, &structured),
        (DST + STEP, &structured),
    ] {
        emit(Call::CreateUnorderedAccessView {
            resource: OUT,
            counter: 0,
            desc: Some(bytes_of(desc)),
            dest,
        });
    }
    emit(Call::CreateCommandList {
        device: DEV,
        list: LIST,
        list_type: 0,
        allocator: ALLOC,
        initial_pso: PSO,
    });
    emit(Call::SetDescriptorHeaps {
        list: LIST,
        heaps: U64s::from_slice(&[VISIBLE]),
    });
    emit(Call::ClearUnorderedAccessViewUint {
        list: LIST,
        gpu_handle: GPU,
        cpu_handle: if case == Case::UnknownClear {
            CPU + 4 * STEP
        } else {
            CPU + STEP
        },
        resource: OUT,
        values: U32s::from_slice(&[13; 4]),
        rects: &[],
    });
    emit(Call::ResourceBarrier {
        list: LIST,
        barriers: bytes_of(&uav_barrier(OUT)),
    });
    emit(Call::SetComputeRootSignature {
        list: LIST,
        root_signature: 0,
    });
    emit(Call::SetComputeRootSignature {
        list: LIST,
        root_signature: RS,
    });
    emit(Call::Dispatch {
        list: LIST,
        x: 1,
        y: 1,
        z: 1,
    });
    emit(Call::ResourceBarrier {
        list: LIST,
        barriers: bytes_of(&transition(OUT, 8, 0x800, 0)),
    });
    emit(Call::CopyBufferRegion {
        list: LIST,
        dst: READ,
        dst_offset: 0,
        src: OUT,
        src_offset: 0,
        size: 16,
    });
    emit(Call::Close { list: LIST });
    let src = if case == Case::Structured {
        CPU + 2 * STEP
    } else {
        CPU
    };
    emit(Call::CopyDescriptors {
        dest_ranges: U64s::from_slice(&[DST + STEP, 1]),
        src_ranges: U64s::from_slice(&[src, 1]),
        heap_type: 0,
    });
    emit(Call::Release { object: STAGE });
    match case {
        Case::ReleasedBuffer => emit(Call::Release { object: OUT }),
        Case::ReleasedHeap => emit(Call::Release { object: VISIBLE }),
        Case::AmbiguousAddress => emit(Call::CreateConstantBufferView {
            buffer_location: (UP << 24) + 256,
            size: 256,
            dest: DST + STEP,
        }),
        _ => {}
    }
    emit(Call::ExecuteCommandLists {
        queue: QUEUE,
        lists: U64s::from_slice(&[LIST]),
    });
    w.into_inner()
}

fn exercise() {
    for case in [
        Case::Valid,
        Case::UnknownClear,
        Case::Structured,
        Case::ReleasedBuffer,
        Case::ReleasedHeap,
        Case::AmbiguousAddress,
    ] {
        let mut backend = MetalBackend::new().unwrap();
        let report = replay::replay(&trace(case), &mut backend, None, 10).unwrap();
        assert!(!report.truncated && report.skipped.is_empty(), "{report}");
        assert_eq!(
            report.decode_errors.total + report.warnings.total,
            0,
            "{report}"
        );
        let expected = if case == Case::Valid {
            assert_eq!(report.failed.total, 0, "{report}");
            [GUARD, 42, 13, GUARD]
        } else if case == Case::UnknownClear {
            assert_eq!(report.failed.total, 1, "{report}");
            assert!(
                report.failed.items[0]
                    .1
                    .contains("unknown or ambiguous UAV clear handle"),
                "{report}"
            );
            // Playback collects errors and continues with the valid dispatch.
            [GUARD, 42, GUARD, GUARD]
        } else {
            let reason = match case {
                Case::AmbiguousAddress => {
                    assert!(
                        report.failed.items[0]
                            .1
                            .contains("ambiguous recorded descriptor address"),
                        "{report}"
                    );
                    "descriptor creation failed"
                }
                Case::Structured => "incompatible live view Structured(4)",
                _ => "D3D owner was released",
            };
            assert_eq!(
                report.failed.total,
                if case == Case::AmbiguousAddress { 2 } else { 1 },
                "{report}"
            );
            let error = &report.failed.items.last().unwrap().1;
            assert!(
                error.contains("ExecuteCommandLists rejected batch") && error.contains(reason),
                "{report}"
            );
            [GUARD; 4]
        };
        let bytes = backend.resource(READ).unwrap().shared_slice(0, 16).unwrap();
        assert_eq!(bytes, bytes_of(&expected), "{case:?}");
        eprintln!("native descriptor trace {case:?} matched all words");
    }
    mip::exercise();
}

#[test]
#[ignore = "requires Metal 4 and Xcode Metal tools"]
fn native_descriptor_trace() {
    use std::{env, fs, process::Command, time::SystemTime};

    // Compiler policy and the live registry are process-wide. Use the same
    // isolated producer/reader arrangement as gpu_native_bindings.
    if let Some(namespace) = env::var_os("PORT_TEST_NATIVE_CHILD") {
        exercise();
        let p = dxil_metal::ShaderPipeline::global().unwrap();
        assert_eq!(p.policy(), dxil_metal::CompilerPolicy::Native);
        let stats = p.stats();
        let backend = env::var("PORT_SHADER_BACKEND").unwrap();
        eprintln!(
            "{backend} replay used {} conversions and {} disk hits",
            stats.compiles, stats.disk_hits
        );
        assert!(!dxil_metal::converter_available() && !dxil_metal::dxilconv::available());
        if backend == "cache-only" {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits > 0);
        } else {
            assert!(stats.compiles > 0);
            fs::write(namespace, p.converter_fingerprint()).unwrap();
        }
        return;
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = env::temp_dir().join(format!("descriptor-trace-{}-{stamp}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let namespace = root.join("namespace");
    for backend in ["inprocess", "cache-only"] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "synthetic::slots::native_descriptor_trace",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PORT_TEST_NATIVE_CHILD", &namespace)
        .env("PORT_SHADER_BACKEND", backend)
        .env("PORT_SHADER_CACHE", root.join("shaders"))
        .env("PORT_PSO_CACHE", root.join("psos"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env_remove("PORT_PSO_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"))
        .env_remove("AW2_SHADER_FINGERPRINT")
        .env_remove("PORT_SHADER_SELECTION");
        if backend == "cache-only" {
            cmd.env_remove("PORT_SHADER_COMPILER").env(
                "PORT_SHADER_FINGERPRINT",
                fs::read_to_string(&namespace).unwrap(),
            );
        } else {
            cmd.env("PORT_SHADER_COMPILER", "native")
                .env_remove("PORT_SHADER_FINGERPRINT");
        }
        assert!(
            cmd.status().unwrap().success(),
            "{backend} trace replay failed"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
