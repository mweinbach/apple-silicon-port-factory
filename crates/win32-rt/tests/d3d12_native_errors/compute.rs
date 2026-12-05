use super::com::*;
use d3d12::pso::{self, Bytecode, ComputePipelineDesc};
use dxil_metal::{DescriptorRange, DescriptorRangeType, ShaderProducer};

#[path = "placed.rs"]
mod placed;
#[path = "capture.rs"]
mod capture;
#[path = "slots.rs"]
mod slots;
#[path = "image_handoff.rs"]
pub(super) mod image_handoff;

const SHADER: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/guard.dxil");
const G: u32 = 0xdead_beef;
const COPY_DEST: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;
const UAV: u32 = 8;

fn pipeline(d: &Com) -> (Com, Com) {
    compute(d, ShaderProducer::NativeDxil)
}

fn compute(d: &Com, expected: ShaderProducer) -> (Com, Com) {
    compute_at(d, expected, 0)
}

fn compute_at(d: &Com, expected: ShaderProducer, first: u32) -> (Com, Com) {
    let range = |range_type, offset| DescriptorRange {
        range_type,
        num_descriptors: 1,
        base_shader_register: 0,
        register_space: 0,
        flags: dxil_metal::root_signature::flags::DESCRIPTORS_VOLATILE,
        offset_in_descriptors_from_table_start: offset,
    };
    let mut params = vec![RootParameterKind::DescriptorTable(vec![
        range(DescriptorRangeType::Srv, first),
        range(DescriptorRangeType::Uav, first + 1),
    ])];
    if expected == ShaderProducer::Msc {
        // Same DXIL, different (unselected) recipe.
        params.push(RootParameterKind::Constants {
            shader_register: 1,
            register_space: 0,
            num_32bit_values: 1,
        });
    }
    let root = d.root(params);
    let mut bytes = SHADER.to_vec();
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    from_bytes(d, root, &bytes, expected)
}

fn from_bytes(d: &Com, root: Com, bytes: &[u8], expected: ShaderProducer) -> (Com, Com) {
    let desc = ComputePipelineDesc {
        root_signature: root.0,
        cs: Bytecode {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        },
        node_mask: 0,
        cached: Bytecode { ptr: null(), len: 0 },
        flags: 0,
    };
    let pso = create(ID3D12PipelineState1, |out| {
        call!(d, CreateComputePipelineState(
        &desc => *const ComputePipelineDesc, &IID_ID3D12PipelineState => *const Guid, out => *mut P) -> HRESULT)
    });
    let pso::PipelineKind::Compute(p) = &unsafe { pso::pso_from_ptr(pso.0) }.unwrap().kind else {
        panic!("expected compute PSO")
    };
    assert_eq!(p.shader.producer, expected);
    (root, pso)
}

pub(super) fn run() {
    slots::run();
    recording();
    graphics();
    placed::run();
    stale_allocator();
    wrong_queue();
    repeated_member();
    descriptors(None);
    descriptors(Some(2));
    descriptors(Some(9));
    capture::optional();
}

pub(super) fn mixed() {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let (_, native) = pipeline(&d);
    let (_, reference) = compute(&d, ShaderProducer::Msc);

    let l = d.list(&a, native.0);
    call!(l, Dispatch(1 => u32, 1 => u32, 1 => u32) -> ());
    call!(l, SetPipelineState(reference.0 => P) -> ());
    assert_eq!(l.close(), E_FAIL);
    assert_eq!(d.reason(), S_OK);

    let legacy = d.list(&a, reference.0);
    call!(legacy, SetComputeRootDescriptorTable(9 => u32, 0 => u64) -> ());
    assert_eq!(legacy.close(), S_OK);
    let selected = d.list(&a, native.0);
    assert_eq!(selected.close(), S_OK);
    q.execute(&[&selected, &legacy]);
    assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
    assert!(d
        .diagnostic()
        .contains("rejected mixed batch: list 1: SetComputeRoot"));
}

fn graphics() {
    let d = device();
    let root = d.root(vec![]);
    let vs = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
    // D3D12 pipeline stream with a root signature, a real fullscreen vertex
    // shader, triangle topology and D32_FLOAT depth format.
    let stream = [
        0u64,
        root.0 as u64,
        1,
        vs.as_ptr() as u64,
        vs.len() as u64,
        14 | (3 << 32),
        16 | (40 << 32),
    ];
    let desc = pso::StreamDesc {
        size: size_of_val(&stream),
        stream: stream.as_ptr().cast(),
    };
    let p = create(ID3D12PipelineState1, |out| {
        call!(d, CreatePipelineState(
        &desc => *const pso::StreamDesc, &IID_ID3D12PipelineState => *const Guid, out => *mut P) -> HRESULT)
    });
    let pso::PipelineKind::Graphics(g) = &unsafe { pso::pso_from_ptr(p.0) }.unwrap().kind else {
        panic!("expected graphics PSO")
    };
    assert_eq!(g.vs.producer, ShaderProducer::NativeDxil);
    let a = d.alloc();
    for indexed in [false, true] {
        let l = d.list(&a, null_mut());
        call!(l, ClearState(p.0 => P) -> ());
        call!(l, IASetPrimitiveTopology(4 => u32) -> ());
        if indexed {
            call!(l, DrawIndexedInstanced(3 => u32, 1 => u32, 0 => u32, 0 => i32, 0 => u32) -> ());
        } else {
            call!(l, DrawInstanced(3 => u32, 1 => u32, 0 => u32, 0 => u32) -> ());
        }
        assert_eq!(l.close(), E_FAIL);
        assert_eq!(l.reset_list(&a), E_FAIL);
        assert_eq!(d.reason(), S_OK);
    }
}

fn recording() {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let (root, pso) = pipeline(&d);

    // Without a native PSO the historical logging policy remains in effect.
    let legacy = d.list(&a, null_mut());
    call!(legacy, Dispatch(1 => u32, 1 => u32, 1 => u32) -> ());
    assert_eq!(legacy.close(), S_OK);
    let label = [b'L' as u16, 0];
    assert_eq!(
        call!(legacy, SetName(label.as_ptr() => *const u16) -> HRESULT),
        S_OK
    );
    assert_eq!(legacy.reset_list(&a), S_OK);
    assert_eq!(a.reset_alloc(), E_FAIL);
    let mut second = legacy.0;
    assert_eq!(
        call!(d, CreateCommandList(0 => u32, 0 => u32, a.0 => P, pso.0 => P,
            &IID_ID3D12GraphicsCommandList => *const Guid, &mut second => *mut P) -> HRESULT),
        E_INVALIDARG
    );
    assert!(second.is_null());

    // Bad root setter before the first PSO. Force the CS to replay it in
    // an earlier packet. Later state changes must not erase the first error.
    call!(legacy, SetComputeRootSignature(root.0 => P) -> ());
    call!(legacy, SetComputeRootDescriptorTable(7 => u32, 0 => u64) -> ());
    for _ in 0..=d3d12::cs::BATCH {
        call!(legacy, SetPipelineState(pso.0 => P) -> ());
    }
    call!(legacy, ClearState(null_mut() => P) -> ());
    call!(legacy, Dispatch(1 => u32, 1 => u32, 1 => u32) -> ());
    assert_eq!(legacy.close(), E_INVALIDARG);
    assert_eq!(legacy.reset_list(&a), E_INVALIDARG);
    assert_eq!(legacy.close(), E_INVALIDARG);
    assert_eq!(d.reason(), S_OK);
    assert_eq!(a.reset_alloc(), S_OK);

    // An initial native PSO without its root signature reaches the actual
    // dispatch encoder and fails there. Close fails permanently for that list.
    let bad = d.list(&a, pso.0);
    call!(bad, Dispatch(1 => u32, 1 => u32, 1 => u32) -> ());
    assert_eq!(bad.close(), E_FAIL);
    assert_eq!(bad.reset_list(&a), E_FAIL);
    assert_eq!(a.reset_alloc(), S_OK);
    assert_eq!(d.reason(), S_OK);
    let f = d.fence();
    q.sync(&f, 1);
    q.execute(&[&bad]);
    assert_eq!(d.reason(), DXGI_ERROR_INVALID_CALL);
    assert!(d.diagnostic().contains("failed Close"));
    assert!(d.diagnostic().contains("Dispatch(1, 1, 1)"));
    assert_eq!(f.completed(), u64::MAX);
}

fn stale_allocator() {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let (_, pso) = pipeline(&d);
    let l = d.list(&a, pso.0);
    assert_eq!(l.close(), S_OK);
    assert_eq!(a.reset_alloc(), S_OK);
    q.execute(&[&l]);
    assert_eq!(d.reason(), DXGI_ERROR_INVALID_CALL);
    assert!(d.diagnostic().contains("allocator reset"));
}

fn wrong_queue() {
    let d = device();
    let desc = CommandQueueDesc {
        Type: 2,
        ..Default::default()
    }; // COMPUTE
    let q = create(ID3D12CommandQueue1, |out| {
        call!(d, CreateCommandQueue(&desc => *const CommandQueueDesc,
            &IID_ID3D12CommandQueue => *const Guid, out => *mut P) -> HRESULT)
    });
    let a = d.alloc();
    let (_, pso) = pipeline(&d);
    let direct = d.list(&a, pso.0);
    assert_eq!(direct.close(), S_OK);
    q.execute(&[&direct]);
    assert_eq!(d.reason(), DXGI_ERROR_INVALID_CALL);
    assert!(d.diagnostic().contains("Direct list 0 on Compute queue"));
}

fn repeated_member() {
    // A plain copy has no native admission record. Exercise both directions
    // of replay across calls and a duplicate inside a single mixed call.
    for case in 0..3 {
        let d = device();
        let q = d.queue();
        let a = d.alloc();
        let (_, pso) = pipeline(&d);
        let src = d.upload(&[17]);
        let dst = d.buffer(1, heap_type::READBACK, 0, COPY_DEST);
        let copy = d.list(&a, null_mut());
        copy.copy(&dst, &src, 4);
        assert_eq!(copy.close(), S_OK);
        let native = d.list(&a, pso.0);
        assert_eq!(native.close(), S_OK);
        if case < 2 {
            if case == 0 {
                q.execute(&[&copy]);
            } else {
                q.execute(&[&copy, &native]);
            }
            q.sync(&d.fence(), 1);
            assert_eq!(dst.read::<1>(), [17]);
        }
        let before = q.metal_queue().last_submitted();
        match case {
            0 => q.execute(&[&copy, &native]),
            1 => q.execute(&[&copy]),
            _ => q.execute(&[&copy, &copy, &native]),
        }
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        assert!(d.diagnostic().contains("already submitted or repeated"));
        assert_eq!(q.metal_queue().last_submitted(), before);
    }
}

// Each dispatch owns a separate heap and guard-padded output. The first
// list uses the reference producer in a selected process, native otherwise.
struct Dispatch {
    root: Com,
    pso: Com,
    heap: Com,
    cpu: usize,
    gpu: u64,
    out: Com,
    read: Com,
}

impl Dispatch {
    fn new(d: &Com, producer: ShaderProducer, setup: &Com, seed: &Com) -> Self {
        let stage = Self::resources(d, compute(d, producer), setup, seed, 18, 2);
        let inc = call!(d, GetDescriptorHandleIncrementSize(0 => u32) -> u32) as usize;
        let uav: [u32; 10] = [0, 1, 1, 0, 16, 4, 0, 0, 0, 0];
        call!(d, CreateUnorderedAccessView(stage.out.0 => P, null_mut() => P,
            uav.as_ptr().cast() => *const [u8; 40], stage.cpu + inc => usize) -> ());
        stage
    }

    fn resources(
        d: &Com,
        (root, pso): (Com, Com),
        setup: &Com,
        seed: &Com,
        words: usize,
        slots: u32,
    ) -> Self {
        let desc = DescriptorHeapDesc {
            NumDescriptors: slots,
            Flags: 1,
            ..Default::default()
        };
        let heap = create(ID3D12DescriptorHeap, |out| {
            call!(d, CreateDescriptorHeap(
            &desc => *const DescriptorHeapDesc, &IID_ID3D12DescriptorHeap => *const Guid, out => *mut P) -> HRESULT)
        });
        let mut cpu = 0;
        let mut gpu = 0;
        call!(heap, GetCPUDescriptorHandleForHeapStart(&mut cpu => *mut usize) -> *mut usize);
        call!(heap, GetGPUDescriptorHandleForHeapStart(&mut gpu => *mut u64) -> *mut u64);
        let out = d.buffer(
            words,
            heap_type::DEFAULT,
            resource_flags::ALLOW_UNORDERED_ACCESS,
            COPY_DEST,
        );
        let read = d.buffer(words, heap_type::READBACK, 0, COPY_DEST);
        setup.copy(&out, seed, (words * 4) as u64);
        setup.copy(&read, seed, (words * 4) as u64);
        setup.transition(&out, COPY_DEST, UAV);
        Self {
            root,
            pso,
            heap,
            cpu,
            gpu,
            out,
            read,
        }
    }

    fn srv(&self, d: &Com, resource: &Com, stride: u32) {
        // Both views are legal. Only stride four matches StructuredBuffer<uint>.
        let desc: [u32; 10] = [0, 1, 0x1688, 0, 0, 0, 8, stride, 0, 0];
        call!(d, CreateShaderResourceView(resource.0 => P, desc.as_ptr().cast() => *const [u8; 40], self.cpu => usize) -> ());
    }

    fn record(&self, l: &Com) {
        self.dispatch(l, 0, 18);
    }

    fn dispatch(&self, l: &Com, param: u32, words: usize) {
        call!(l, SetDescriptorHeaps(1 => u32, &self.heap.0 => *const P) -> ());
        call!(l, SetComputeRootSignature(null_mut() => P) -> ());
        call!(l, SetComputeRootSignature(self.root.0 => P) -> ());
        call!(l, SetComputeRootDescriptorTable(param => u32, self.gpu => u64) -> ());
        call!(l, Dispatch(1 => u32, 1 => u32, 1 => u32) -> ());
        l.transition(&self.out, UAV, COPY_SOURCE);
        l.copy(&self.read, &self.out, (words * 4) as u64);
    }
}

fn descriptors(reject: Option<usize>) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let f = d.fence();
    let src = d.upload(&[1, 3, 0, 5, 0, 7, 0, 0]);
    let incompatible = d.upload(&[1; 16]);
    let seed = d.upload(&[G; 18]);
    let prefix = d.buffer(1, heap_type::READBACK, 0, COPY_DEST);
    let setup = d.list(&a, null_mut());
    let producer = if dxil_metal::ShaderPipeline::global().unwrap().policy()
        == dxil_metal::CompilerPolicy::PreferNative
    {
        ShaderProducer::Msc
    } else {
        ShaderProducer::NativeDxil
    };
    let first = Dispatch::new(&d, producer, &setup, &seed);
    let last = Dispatch::new(&d, ShaderProducer::NativeDxil, &setup, &seed);
    setup.copy(&prefix, &seed, 4);
    assert_eq!(setup.close(), S_OK);
    q.execute(&[&setup]);
    q.sync(&f, 1);
    assert_eq!(a.reset_alloc(), S_OK);

    first.srv(&d, &src, 4);
    let set_srv = |valid| {
        if valid {
            last.srv(&d, &src, 4)
        } else {
            last.srv(&d, &incompatible, 8)
        }
    };
    set_srv(reject.is_some());
    let n = reject.unwrap_or(2);
    let mut lists = Vec::new();
    for i in 1..n {
        let l = d.list(&a, if i == 1 { first.pso.0 } else { null_mut() });
        l.copy(&prefix, &src, 4);
        if i == 1 {
            first.record(&l);
        }
        assert_eq!(l.close(), S_OK);
        lists.push(l);
    }
    let l = d.list(&a, last.pso.0);
    last.record(&l);

    // An open member drops the whole call. It can still close and execute.
    q.execute(&[&lists[0], &l]);
    assert_eq!(l.close(), S_OK);
    q.sync(&f, 2);
    assert_eq!(prefix.read::<1>(), [G]);
    assert_eq!(d.reason(), S_OK);
    lists.push(l);
    let batch: Vec<_> = lists.iter().collect();
    set_srv(reject.is_none());
    if reject.is_none() {
        q.execute(&batch);
        q.sync(&f, 3);
        assert_eq!(d.reason(), S_OK);
        assert_eq!(prefix.read::<1>(), [1]);
        let expected = [G, 1, G, 1, 25, 0, G, 1, 49, 0, G, 1, 0, 0, G, 0, G, G];
        assert_eq!(first.read.read::<18>(), expected);
        assert_eq!(last.read.read::<18>(), expected);
        assert_eq!(a.reset_alloc(), S_OK);
        assert_eq!(batch[1].reset_list(&a), S_OK);
        assert_eq!(batch[1].close(), S_OK);
        return;
    }

    // No GPU or CPU waiter can depend on a successful Signal after rejection.
    let other = d.queue();
    let sc = q.swapchain();
    assert_eq!(call!(sc, Present(0 => u32, 1 => u32) -> HRESULT), S_OK);
    let never = d.fence();
    let event = Event::on(&f, u64::MAX);
    let ordinary = Event::on(&never, 42);
    let released = d.fence();
    let released_event = Event::on(&released, u64::MAX);
    let waiter = never.clone();
    let join = std::thread::spawn(move || waiter.arm(42, null_mut()));
    assert_eq!(q.wait(&never, 42), S_OK);
    assert_eq!(other.wait(&never, 42), S_OK);
    assert_eq!(other.wait(&released, 1), S_OK);
    d3d12::cs::flush();
    drop(released);
    // A private marker cannot be signaled by the removal walk. It proves the
    // GPU wait itself escaped, even if all guest fence polls report MAX.
    let progressed = d3d12_metal::metal::fence::Fence::new(0).unwrap();
    other.metal_queue().signal(&progressed, 1);
    assert!(!progressed.wait_cpu(1, 1));
    let (device_ref, live) = (d.clone(), d.fence());
    let creator = std::thread::spawn(move || device_ref.race_removal(live));
    let before = d3d12::queue::submit_counters();
    let timeline = q.metal_queue().last_submitted();
    q.execute(&batch);
    assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
    let diagnostic = d.diagnostic().to_owned();
    eprintln!("{diagnostic}");
    for part in [
        "ExecuteCommandLists rejected batch",
        &format!("command buffer {}", n - 1),
        "native descriptor admission",
        "incompatible live view",
    ] {
        assert!(diagnostic.contains(part), "{diagnostic}");
    }
    event.wait();
    ordinary.wait();
    released_event.wait();
    join.join().unwrap();
    creator.join().unwrap();
    assert!(progressed.wait_cpu(1, 10_000));
    Event::on(&f, u64::MAX).wait();
    assert_eq!(f.completed(), u64::MAX);
    assert_eq!(never.completed(), u64::MAX);
    assert_eq!(q.signal(&f, 3), DXGI_ERROR_DEVICE_REMOVED);
    assert_eq!(
        call!(sc, Present(0 => u32, 1 => u32) -> HRESULT),
        DXGI_ERROR_DEVICE_REMOVED
    );
    assert_eq!(
        call!(sc, Present(0 => u32, 0 => u32) -> HRESULT),
        DXGI_ERROR_DEVICE_REMOVED
    );
    assert_eq!(other.wait(&f, 3), DXGI_ERROR_DEVICE_REMOVED);
    assert_eq!(f.cpu_signal(3), DXGI_ERROR_DEVICE_REMOVED);
    assert_eq!(a.reset_alloc(), DXGI_ERROR_DEVICE_REMOVED);
    assert_eq!(batch[0].reset_list(&a), DXGI_ERROR_DEVICE_REMOVED);
    let mut ptr = f.0;
    assert_eq!(d.create_fence(&mut ptr), DXGI_ERROR_DEVICE_REMOVED);
    assert!(ptr.is_null());
    assert_eq!(
        unsafe { d3d12::D3D12CreateDevice(null_mut(), 0xb000, &IID_ID3D12Device14, &mut ptr) },
        DXGI_ERROR_DEVICE_REMOVED
    );
    assert!(ptr.is_null());
    assert_eq!(
        unsafe { d3d12::D3D12CreateDevice(null_mut(), 0xb000, &IID_ID3D12Device14, null_mut()) },
        DXGI_ERROR_DEVICE_REMOVED
    );

    set_srv(true);
    q.execute(&batch);
    d3d12::cs::flush();
    q.metal_queue().wait_idle();
    assert_eq!(q.metal_queue().last_submitted(), timeline);
    assert!(q.metal_queue().take_submission_error().is_none());
    let after = d3d12::queue::submit_counters();
    assert_eq!((after.1, after.2), (before.1, before.2));
    assert_eq!(prefix.read::<1>(), [G]);
    assert_eq!(first.read.read::<18>(), [G; 18]);
    assert_eq!(last.read.read::<18>(), [G; 18]);
    assert_eq!(d.diagnostic(), diagnostic);
}
