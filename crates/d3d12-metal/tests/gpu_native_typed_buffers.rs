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
    runtime::{DescriptorTableEntry as Entry, SwTypedFormat, DEFAULT_SWIZZLE},
    CompileOptions, CompileRequest, ShaderProducer,
};
use objc2_metal::MTLDevice;
use std::{env, fs, path::Path, process::Command, sync::Arc};

#[path = "native_typed/atomics.rs"]
mod atomics;
#[path = "native_typed/captured.rs"]
mod captured;
#[path = "native_typed/read_write.rs"]
mod read_write;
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

fn signature(uavs: u32) -> Arc<RootSignature> {
    let param = |kind| RootParameter {
        kind,
        visibility: 0,
    };
    let range = |range_type, base_shader_register, offset, num_descriptors| DescriptorRange {
        range_type,
        base_shader_register,
        register_space: 1,
        num_descriptors,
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
                range(DescriptorRangeType::Srv, 3, 2, 1),
                range(DescriptorRangeType::Uav, 2, 5, uavs),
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

// Called only when no submitted command can observe the heap.
fn write_slot(heap: &DescriptorHeap, slot: u32, entry: Entry) {
    assert!(slot < heap.count);
    unsafe {
        std::ptr::copy_nonoverlapping(
            entry.to_bytes().as_ptr(),
            (heap.cpu_base as *mut u8).add(slot as usize * 24),
            24,
        )
    };
    descriptor::bump_desc_heap_gen();
}

#[derive(Clone, Copy, Debug)]
struct View {
    dxgi: u32,
    first: u32,
    count: u32,
    map: u32,
}

impl View {
    fn new(dxgi: u32, first: u32, count: u32) -> Self {
        Self {
            dxgi,
            first,
            count,
            map: DEFAULT_SWIZZLE,
        }
    }

    fn stride(self) -> usize {
        SwTypedFormat::from_dxgi(self.dxgi).unwrap().1 as usize
    }

    fn entry(self, r: &Resource, write: bool) -> Entry {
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
        Self::with_uavs(input, producer, 1)
    }

    fn with_uavs(input: &[u8], producer: ShaderProducer, uavs: u32) -> Self {
        let rs = signature(uavs);
        let mut shader = input.to_vec();
        dxbc::sign_container(&mut shader).unwrap();
        let p = ComputePipeline::new(rs, &shader, "typed transfer").unwrap();
        assert_eq!(p.shader.producer, producer);
        let access = bindings(&p, &shader);
        Self {
            queue: Queue::new(ListType::Direct, "typed transfer").unwrap(),
            heap: DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 5 + uavs, true, "typed table")
                .unwrap(),
            pipeline: Arc::new(p),
            access,
        }
    }

    fn run(&self, src: Entry, dst: Entry, first: u32) -> [[u32; 10]; 8] {
        let data = self.dispatch(Some(src), dst, first, REPORT_BYTES);
        std::array::from_fn(|i| data[10 * i..10 * i + 10].try_into().unwrap())
    }

    fn write(&self, slot: u32, entry: Entry) {
        write_slot(&self.heap, slot, entry);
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
                assert_eq!(a.descriptor_range(self.heap.count).unwrap(), slot..slot + 1);
                a.check_descriptor(&entry).unwrap();
            }
            self.write(slot, entry);
        }
        self.submit(first, len, || {}).unwrap()
    }

    fn submit(
        &self,
        first: u32,
        len: usize,
        after_close: impl FnOnce(),
    ) -> Result<Vec<u32>, String> {
        self.submit_dispatch(first, len, None, after_close)
    }

    fn submit_dispatch<R>(
        &self,
        first: u32,
        len: usize,
        indirect: Option<(u64, Option<u64>)>,
        after_close: impl FnOnce() -> R,
    ) -> Result<Vec<u32>, String> {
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
        if let Some((args, count)) = indirect {
            use d3d12_metal::metal::indirect::{arg, IndirectLayout};
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            list.execute_indirect(&layout, 1, args, None, count).unwrap();
        } else {
            list.dispatch(1, 1, 1).unwrap();
        }
        list.close().unwrap();
        let through_submit = after_close();
        if let Err(e) = self.queue.try_submit(&[&list.cb]) {
            assert!(bytes(&mut report, 0, len + 16).iter().all(|&b| b == GUARD));
            return Err(e);
        }
        // The queue must keep admitted views alive until GPU completion,
        // even when the caller releases the D3D objects at submit return.
        drop(through_submit);
        self.queue.wait_idle();
        alloc.reset();
        assert_eq!(bytes(&mut report, len, 16), &[GUARD; 16]);
        Ok(bytes(&mut report, 0, len)
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect())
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
    if compiler == "msc" && backend == "cache-only" {
        cmd.env(
            "PORT_SHADER_CACHE",
            env::var_os("PORT_TYPED_BUFFER_PREVIOUS_CACHE").unwrap(),
        );
    }
    if compiler == "native" || backend == "cache-only" {
        cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("no-converter"));
    }
    assert!(
        cmd.status().unwrap().success(),
        "{compiler}/{backend} failed"
    );
    fs::read(result).unwrap()
}

fn dispatch(file: &Path) {
    let replay = env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only";
    let producer = match env::var("PORT_SHADER_COMPILER").unwrap().as_str() {
        "native" => ShaderProducer::NativeDxil,
        "msc" if replay => ShaderProducer::Unrecorded,
        "msc" => ShaderProducer::Msc,
        _ => unreachable!(),
    };
    // Let the first captured dispatch exercise a fresh process with no
    // previously created test views. Keep the comparison byte order stable.
    let mut captures = vec![];
    if let Some(dirs) = env::var_os("PORT_TYPED_BUFFER_CASES") {
        let defer_views = producer == ShaderProducer::NativeDxil && replay;
        for dir in env::split_paths(&dirs) {
            captures.extend(captured::dispatch_case(&dir, producer, defer_views));
        }
    }
    let mut output = vec![];
    if producer != ShaderProducer::Unrecorded {
        output.extend(vectors::exercise(producer));
        output.extend(atomics::exercise(producer));
    }
    output.extend(captures);
    assert!(
        !output.is_empty(),
        "previous cache replay requires inspected cases"
    );
    fs::write(file, output).unwrap();
    if producer == ShaderProducer::NativeDxil && !replay {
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
    if reference && env::var_os("PORT_TYPED_BUFFER_PREVIOUS_CACHE").is_some() {
        // Only the inspected original programs can have pre-existing entries.
        // Their canonical output follows the authored vectors in both runs.
        let previous = child(&dir, "msc", "cache-only");
        assert!(
            actual.ends_with(&previous),
            "previous cache output mismatch"
        );
        eprintln!(
            "Compared {} bytes from previous cache entries",
            previous.len()
        );
    }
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
