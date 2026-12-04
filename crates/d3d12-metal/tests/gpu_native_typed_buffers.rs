//! Original DXIL through the production Metal 4 PSO, view and command-list paths.
//! Each backend runs in a separate process because compiler policy and caches
//! are process-wide. Explicitly requested tests fail if a prerequisite is absent.
#![cfg(target_os = "macos")]

use d3d12_metal::{
    metal::{
        cmdlist::{CommandAllocator, CommandList},
        descriptor::{self, heap_kind, DescriptorHeap},
        pipeline::ComputePipeline,
        queue::{ListType, Queue},
        resource::Resource,
        views,
    },
    types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc},
};
use dxil_metal::{
    dxbc, native_dxil,
    root_signature::*,
    runtime::{buffer_metadata_sw, DescriptorTableEntry as Entry, SwTypedFormat, DEFAULT_SWIZZLE},
    CompileOptions, CompileRequest, ShaderProducer,
};
use objc2_metal::MTLDevice;
use std::{env, fs, path::Path, process::Command, sync::Arc};

#[path = "native_typed/atomics.rs"]
mod atomics;
#[path = "native_typed/captured.rs"]
mod captured;
#[path = "native_typed/vectors.rs"]
mod vectors;

const UINT: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_uint.dxil");
const SINT: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_sint.dxil");
const FLOAT: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_float.dxil");
const SNORM: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_snorm.dxil");
const UNORM: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_unorm.dxil");
const STORE_UINT: &[u8] =
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_store_uint.dxil");
const STORE_SINT: &[u8] =
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_store_sint.dxil");
const STORE_FLOAT: &[u8] =
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/typed_store_float.dxil");
const GUARD: u8 = 0xa5;
const REPORT_BYTES: usize = 8 * 40;

fn strict_msc() -> bool {
    env::var("PORT_TEST_STRICT_TYPED_MSC").as_deref() == Ok("1")
}

fn signature() -> Arc<RootSignature> {
    let param = |kind| RootParameter {
        kind,
        visibility: 0,
    };
    let range = |range_type, base_shader_register, offset| DescriptorRange {
        range_type,
        base_shader_register,
        register_space: 1,
        num_descriptors: 1,
        flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
        offset_in_descriptors_from_table_start: offset,
    };
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            param(RootParameterKind::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            }),
            param(RootParameterKind::DescriptorTable(vec![
                range(DescriptorRangeType::Srv, 3, 2),
                range(DescriptorRangeType::Uav, 2, 5),
            ])),
            param(RootParameterKind::Descriptor(
                RootDescriptorKind::Uav,
                RootDescriptor {
                    shader_register: 1,
                    register_space: 0,
                    flags: flags::ROOT_DESCRIPTOR_V1_0_DEFAULT,
                },
            )),
        ],
        static_samplers: vec![],
        flags: 0,
    })
}

fn buffer(len: usize) -> Box<Resource> {
    let d = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: len as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let hp = HeapProperties {
        Type: heap_type::UPLOAD,
        ..Default::default()
    };
    let r = Box::new(Resource::new_committed_default(&d, &hp, "typed view test").unwrap());
    r.register_ptr();
    r
}

// Called only while the queue is idle. All buffers are shared allocations.
fn bytes(r: &mut Resource, offset: usize, len: usize) -> &mut [u8] {
    assert!(offset.checked_add(len).unwrap() <= r.desc.Width as usize);
    unsafe { std::slice::from_raw_parts_mut(r.cpu_ptr().unwrap().add(offset), len) }
}

fn slot(e: views::Entry) -> Entry {
    let word = |i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
    Entry {
        gpu_va: word(0),
        texture_view_id: word(8),
        metadata: word(16),
    }
}

#[derive(Clone, Copy, Debug)]
struct View {
    dxgi: u32,
    first: u32,
    count: u32,
    map: u32,
    force_software: bool,
}

impl View {
    fn new(dxgi: u32, first: u32, count: u32) -> Self {
        Self {
            dxgi,
            first,
            count,
            map: DEFAULT_SWIZZLE,
            force_software: false,
        }
    }

    fn stride(self) -> usize {
        SwTypedFormat::from_dxgi(self.dxgi).unwrap().1 as usize
    }

    fn entry(self, r: &Resource, write: bool) -> Entry {
        if self.force_software {
            // Also cover software formats for which this device happens to
            // have native support, without changing the renderer's policy.
            let (fmt, n) = SwTypedFormat::from_dxgi(self.dxgi).unwrap();
            views::note_sw_typed_view(fmt, write, self.map != DEFAULT_SWIZZLE);
            return Entry::buffer(
                r.gpu_va + u64::from(self.first) * n,
                buffer_metadata_sw(u64::from(self.count) * n, fmt, self.map),
            );
        }
        let mut d = [0u8; 40];
        d[..4].copy_from_slice(&self.dxgi.to_le_bytes());
        d[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
        let p = if write { 8 } else { 16 };
        d[p..p + 8].copy_from_slice(&u64::from(self.first).to_le_bytes());
        d[p + 8..p + 12].copy_from_slice(&self.count.to_le_bytes());
        let e = if write {
            views::uav_entry(Some(r), Some(&d)).unwrap()
        } else {
            d[8..12].copy_from_slice(&(0x1000 | self.map).to_le_bytes());
            views::srv_entry(Some(r), Some(&d)).unwrap()
        };
        slot(e)
    }
}

struct Gpu {
    queue: Queue,
    heap: DescriptorHeap,
    pipeline: Arc<ComputePipeline>,
    access: Vec<native_dxil::ResourceAccess>,
}

fn bindings(p: &ComputePipeline, input: &[u8]) -> Vec<native_dxil::ResourceAccess> {
    // Native cache-only replay must use the persisted contract. For MSC we
    // obtain the same binding layout independently from the source.
    if p.shader.producer == ShaderProducer::NativeDxil {
        let Some(dxil_metal::native::NativeBindings::Dxil(access)) = &p.shader.native_bindings
        else {
            panic!("missing native DXIL contract");
        };
        return access.clone();
    }
    let opts = CompileOptions::default();
    native_dxil::translate(&CompileRequest::new(input, Some(&p.rs), &opts))
        .unwrap()
        .access
}

impl Gpu {
    fn new(input: &[u8], producer: ShaderProducer) -> Self {
        let rs = signature();
        let mut shader = input.to_vec();
        dxbc::sign_container(&mut shader).unwrap();
        let p = ComputePipeline::new(rs, &shader, "typed transfer").unwrap();
        assert_eq!(p.shader.producer, producer);
        let access = bindings(&p, &shader);
        Self {
            queue: Queue::new(ListType::Direct, "typed transfer").unwrap(),
            heap: DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 6, true, "typed table").unwrap(),
            pipeline: Arc::new(p),
            access,
        }
    }

    fn run(&self, src: Entry, dst: Entry, first: u32) -> [[u32; 10]; 8] {
        let data = self.dispatch(Some(src), dst, first, REPORT_BYTES);
        std::array::from_fn(|i| data[10 * i..10 * i + 10].try_into().unwrap())
    }

    fn dispatch(&self, src: Option<Entry>, dst: Entry, first: u32, len: usize) -> Vec<u32> {
        for (slot, class, entry) in [
            (2, DescriptorRangeType::Srv, src),
            (5, DescriptorRangeType::Uav, Some(dst)),
        ] {
            let access = self
                .access
                .iter()
                .filter(|a| a.space == 1 && a.class == class);
            let Some(entry) = entry else {
                assert_eq!(access.count(), 0);
                continue;
            };
            assert!(access.clone().next().is_some());
            for a in access {
                assert_eq!(a.descriptor_range(6).unwrap(), slot as u32..slot as u32 + 1);
                a.check_descriptor(&entry).unwrap();
            }
            // The heap has six 24-byte slots and is idle between submissions.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    entry.to_bytes().as_ptr(),
                    (self.heap.cpu_base as *mut u8).add(slot * 24),
                    24,
                )
            };
        }
        descriptor::bump_desc_heap_gen();
        let mut report = buffer(len + 16);
        bytes(&mut report, 0, len + 16).fill(GUARD);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_descriptor_heaps(self.heap.gpu_base, 0);
        list.set_compute_pipeline(self.pipeline.clone());
        list.compute_root
            .set_root_signature(self.pipeline.rs.clone())
            .unwrap();
        list.compute_root.set_constants(0, 0, &[first]).unwrap();
        list.compute_root.set_table(1, self.heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(2, report.gpu_va).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        self.queue.submit(&[&list.cb]);
        self.queue.wait_idle();
        alloc.reset();
        assert_eq!(bytes(&mut report, len, 16), &[GUARD; 16]);
        bytes(&mut report, 0, len)
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }
}

fn child(dir: &Path, compiler: &str, backend: &str) -> Vec<u8> {
    let result = dir.join(format!("{compiler}-{backend}.result"));
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "native_and_cache_only",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("PORT_TYPED_TEST_RESULT", &result)
    .env("PORT_SHADER_COMPILER", compiler)
    .env("PORT_SHADER_BACKEND", backend)
    .env("PORT_SHADER_CACHE", dir.join(compiler))
    .env("PORT_SHADER_CACHE_FALLBACK", "0")
    .env("PORT_PSO_CACHE", "off")
    .env("PORT_PSO_MANIFEST", "0")
    .env("PORT_SHADER_MANIFEST", "0")
    .env("MTL_DEBUG_LAYER", "1");
    if compiler == "native" {
        cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("no-converter"));
    }
    assert!(
        cmd.status().unwrap().success(),
        "{compiler}/{backend} failed"
    );
    fs::read(result).unwrap()
}

fn dispatch(file: &Path) {
    let producer = match env::var("PORT_SHADER_COMPILER").unwrap().as_str() {
        "native" => ShaderProducer::NativeDxil,
        "msc" => ShaderProducer::Msc,
        _ => unreachable!(),
    };
    let mut output = vectors::exercise(producer);
    output.extend(atomics::exercise(producer));
    if let Some(dirs) = env::var_os("PORT_TYPED_BUFFER_CASES") {
        for dir in env::split_paths(&dirs) {
            output.extend(captured::dispatch_case(&dir, producer));
        }
    }
    fs::write(file, output).unwrap();
    if producer == ShaderProducer::NativeDxil
        && env::var("PORT_SHADER_BACKEND").unwrap() == "inprocess"
    {
        if let Some(dirs) = env::var_os("PORT_TYPED_BUFFER_MANIFESTS") {
            for dir in env::split_paths(&dirs) {
                captured::pipelines(&dir);
            }
        }
    }
}

fn compare(reference: bool) {
    let dir = env::temp_dir().join(format!("typed-{}-{reference}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let actual = child(&dir, "native", "inprocess");
    assert!(!actual.is_empty());
    let other = if reference {
        child(&dir, "msc", "inprocess")
    } else {
        child(&dir, "native", "cache-only")
    };
    assert_eq!(actual.len(), other.len());
    if let Some(i) = actual.iter().zip(&other).position(|(a, b)| a != b) {
        panic!(
            "differential mismatch at byte {i} (native {}, comparison {})",
            actual[i], other[i]
        );
    }
    eprintln!("Compared {} bytes", actual.len());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires Metal 4 and the Xcode Metal tools"]
fn native_and_cache_only() {
    if let Some(file) = env::var_os("PORT_TYPED_TEST_RESULT") {
        dispatch(Path::new(&file));
    } else {
        compare(false);
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and Metal Shader Converter"]
fn compare_with_msc() {
    compare(true);
}
