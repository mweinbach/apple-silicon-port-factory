//! The guest can reuse a CPU staging slot immediately and change volatile
//! GPU descriptors before Execute. Exercise both sides through the actual
//! COM calls, including the first visible fence progress on a late refusal.
use super::*;
use d3d12::cmdlist::CopyLocation as Loc;
use d3d12_metal::layout::PlacedFootprint;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const SRV: u32 = 0x40;
const RTV: u32 = 4;

// The timeline can advance before Metal delivers commit feedback. Wait
// for the one actual commit of each setup list before testing admission.
// Run last in the isolated native child, which owns its timing hook.
static FINISHED: AtomicUsize = AtomicUsize::new(0);
fn feedback(_: u32, _: u32, _: u64, _: u64, _: u64) {
    FINISHED.fetch_add(1, Ordering::Release);
}

fn submit(d: &Com, q: &Com, l: &Com) {
    let seen = FINISHED.load(Ordering::Acquire);
    q.execute(&[l]);
    assert_eq!(d.reason(), S_OK, "{}", d.diagnostic());
    q.sync(&d.fence(), 1);
    let deadline = Instant::now() + Duration::from_secs(20);
    while FINISHED.load(Ordering::Acquire) == seen {
        assert!(Instant::now() < deadline, "no Metal feedback");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn storage(d: &Com, flags: u32) -> Com {
    let h = HeapDesc {
        SizeInBytes: 65536,
        Properties: HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        Flags: flags,
        ..Default::default()
    };
    create(
        ID3D12Heap1,
        |out| call!(d, CreateHeap(&h => *const HeapDesc, &IID_ID3D12Heap => *const Guid, out => *mut P) -> HRESULT),
    )
}

fn image(d: &Com, h: &Com, [w, y, z]: [u32; 3], fmt: u32, state: u32) -> Com {
    let r = ResourceDesc {
        Dimension: if z == 1 {
            dim::TEXTURE2D
        } else {
            dim::TEXTURE3D
        },
        Width: w as u64,
        Height: y,
        DepthOrArraySize: z as u16,
        MipLevels: 1,
        Format: fmt,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS
            | if z == 1 {
                resource_flags::ALLOW_RENDER_TARGET
            } else {
                0
            },
        ..Default::default()
    };
    create(ID3D12Resource2, |out| {
        call!(d, CreatePlacedResource(
            h.0 => P, 0 => u64, &r => *const ResourceDesc, state => u32,
            null() => *const ClearValue, &IID_ID3D12Resource => *const Guid, out => *mut P
        ) -> HRESULT)
    })
}

fn shader(d: &Com, shader: &[u8], counts: [u32; 3]) -> (Com, Com) {
    let mut offset = 0;
    let mut ranges = Vec::new();
    for (ty, count) in [
        DescriptorRangeType::Srv,
        DescriptorRangeType::Uav,
        DescriptorRangeType::Cbv,
    ]
    .into_iter()
    .zip(counts)
    {
        if count == 0 {
            continue;
        }
        ranges.push(DescriptorRange {
            range_type: ty,
            num_descriptors: count,
            base_shader_register: 0,
            register_space: 0,
            flags: dxil_metal::root_signature::flags::DESCRIPTORS_VOLATILE,
            offset_in_descriptors_from_table_start: offset,
        });
        offset += count;
    }
    let root = d.root(vec![RootParameterKind::DescriptorTable(ranges)]);
    let mut bytes = shader.to_vec();
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    from_bytes(d, root, &bytes, ShaderProducer::NativeDxil)
}

struct Descriptors {
    h: Com,
    cpu: usize,
    gpu: u64,
    inc: usize,
}

impl Descriptors {
    fn new(d: &Com, visible: bool, n: u32) -> Self {
        let desc = DescriptorHeapDesc {
            NumDescriptors: n,
            Flags: visible as u32,
            ..Default::default()
        };
        let h = create(ID3D12DescriptorHeap, |out| {
            call!(d, CreateDescriptorHeap(
                &desc => *const DescriptorHeapDesc, &IID_ID3D12DescriptorHeap => *const Guid, out => *mut P
            ) -> HRESULT)
        });
        let mut cpu = 0;
        let mut gpu = 0;
        call!(h, GetCPUDescriptorHandleForHeapStart(&mut cpu => *mut usize) -> *mut usize);
        if visible {
            call!(h, GetGPUDescriptorHandleForHeapStart(&mut gpu => *mut u64) -> *mut u64);
        }
        let inc = call!(d, GetDescriptorHandleIncrementSize(0 => u32) -> u32) as usize;
        Self { h, cpu, gpu, inc }
    }

    fn cpu(&self, n: usize) -> usize {
        self.cpu + self.inc * n
    }

    fn gpu(&self, n: usize) -> u64 {
        self.gpu + (self.inc * n) as u64
    }

    fn bind(&self, l: &Com) {
        call!(l, SetDescriptorHeaps(1 => u32, &self.h.0 => *const P) -> ());
    }

    fn srv(&self, d: &Com, n: usize, r: &Com) {
        call!(d, CreateShaderResourceView(r.0 => P, null() => *const [u8; 40], self.cpu(n) => usize) -> ());
    }

    fn uav(&self, d: &Com, n: usize, r: &Com, fmt: u32) {
        // Explicit D3D12_UAV_DIMENSION_TEXTURE2D, mip and plane zero.
        let words = [fmt, 4, 0, 0, 0, 0, 0, 0, 0, 0];
        let desc: *const [u8; 40] = if fmt == 0 {
            null()
        } else {
            words.as_ptr().cast()
        };
        call!(d, CreateUnorderedAccessView(r.0 => P, null_mut() => P, desc => *const [u8; 40], self.cpu(n) => usize) -> ());
    }

    fn cbv(&self, d: &Com, n: usize, r: &Com) {
        let addr = call!(r, GetGPUVirtualAddress() -> u64);
        // D3D12_CONSTANT_BUFFER_VIEW_DESC, including trailing padding.
        let desc = [addr, 256];
        call!(d, CreateConstantBufferView(&desc => *const [u64; 2], self.cpu(n) => usize) -> ());
    }

    fn run(&self, l: &Com, p: &(Com, Com), n: usize, z: u32) {
        call!(l, SetPipelineState(p.1.0 => P) -> ());
        call!(l, SetComputeRootSignature(p.0.0 => P) -> ());
        call!(l, SetComputeRootDescriptorTable(0 => u32, self.gpu(n) => u64) -> ());
        call!(l, Dispatch(2 => u32, 2 => u32, z => u32) -> ());
    }
}

fn tex(r: &Com) -> Loc {
    Loc {
        resource: r.0,
        ty: 0,
        _pad: 0,
        u: PlacedFootprint::default(),
    }
}

fn buf(r: &Com, [width, height, depth]: [u32; 3], format: u32) -> Loc {
    Loc {
        resource: r.0,
        ty: 1,
        _pad: 0,
        u: PlacedFootprint {
            width,
            height,
            depth,
            format,
            row_pitch: 256,
            ..Default::default()
        },
    }
}

fn copy(l: &Com, to: Loc, from: Loc) {
    call!(l, CopyTextureRegion(
        &to => *const Loc, 0 => u32, 0 => u32, 0 => u32, &from => *const Loc, null() => *const c_void
    ) -> ());
}

fn set_word(r: &Com, i: usize, v: u32) {
    let mut p: P = null_mut();
    assert_eq!(
        call!(r, Map(0 => u32, null() => *const c_void, &mut p => *mut P) -> HRESULT),
        S_OK
    );
    assert!(!p.is_null());
    unsafe { p.cast::<u32>().add(i).write_unaligned(v) }
    call!(r, Unmap(0 => u32, null() => *const c_void) -> ());
}

// Exactly representable finite R11G11B10 values. Rows in both copy
// footprints have 256 bytes, or 64 packed pixels, including padding.
fn pixel(x: u32, y: u32, z: u32) -> u32 {
    (0x3c0 + x) | ((0x3c0 + y) << 11) | ((0x1e0 + z) << 22)
}

// The second dispatch writes a smaller alias. Its CBV origin is still
// mutable behind the wait, after Execute and a queued Signal.
fn volume(deny: bool) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let h = storage(&d, 0x44);
    let m = storage(&d, 0x44);
    let old = image(&d, &h, [6, 4, 4], 26, COPY_DEST);
    let mid = image(&d, &m, [5, 3, 3], 26, UAV);
    let dst = image(&d, &h, [5, 3, 3], 26, 0);
    let p = shader(
        &d,
        include_bytes!("../../../dxil-metal/tests/fixtures/volume_permuted.cs.dxil"),
        [1, 1, 0],
    );
    let s = shader(
        &d,
        include_bytes!("../../../dxil-metal/tests/fixtures/volume_shifted.cs.dxil"),
        [1, 1, 1],
    );
    let mut v = [0; 4 * 4 * 64];
    for z in 0..4 {
        for y in 0..4 {
            for x in 0..6 {
                v[((z * 4 + y) * 64 + x) as usize] = pixel(x, y, z);
            }
        }
    }
    let src = d.upload(&v);
    let cb = d.upload(&[0; 64]);
    let out = d.buffer(576, heap_type::READBACK, 0, COPY_DEST);
    let heap = Descriptors::new(&d, true, 5);
    heap.srv(&d, 0, &old);
    heap.uav(&d, 1, &mid, 0);
    heap.srv(&d, 2, &mid);
    heap.uav(&d, 3, &dst, 0);
    heap.cbv(&d, 4, &cb);
    let l = d.list(&a, null_mut());
    copy(&l, tex(&old), buf(&src, [6, 4, 4], 26));
    l.transition(&old, COPY_DEST, SRV);
    heap.bind(&l);
    heap.run(&l, &p, 0, 2);
    l.transition(&mid, UAV, SRV);
    l.transition(&dst, 0, UAV);
    heap.run(&l, &s, 2, 2);
    if !deny {
        l.transition(&dst, UAV, COPY_SOURCE);
        copy(&l, buf(&out, [5, 3, 3], 26), tex(&dst));
    }
    assert_eq!(l.close(), S_OK);
    let gate = d.fence();
    let done = d.fence();
    let event = Event::on(&done, 3);
    assert_eq!(q.wait(&gate, 1), S_OK);
    q.execute(&[&l]);
    assert_eq!(d.reason(), S_OK);
    assert_eq!(q.signal(&done, 3), S_OK);
    assert_eq!(done.completed(), 0);
    // The shifted shader takes its X offset from origin.z at byte 24.
    set_word(&cb, 6, deny as u32);
    assert_eq!(gate.cpu_signal(1), S_OK);
    // Observe the first visible progress directly as well as the event.
    let deadline = Instant::now() + Duration::from_secs(20);
    let first = loop {
        let n = done.completed();
        if n != 0 {
            break n;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    event.wait();
    if deny {
        assert_eq!(first, u64::MAX);
        assert_eq!(done.completed(), u64::MAX);
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        let e = d.diagnostic();
        assert!(
            e.contains("GPU origin check") && e.contains("dispatched [0, 0, 0]"),
            "{e}"
        );
        assert_eq!(q.signal(&done, 4), DXGI_ERROR_DEVICE_REMOVED);
        eprintln!(
            "origin refusal woke the event, reported removal first and rejected later Signal ({e})"
        );
    } else {
        assert_eq!(first, 3);
        assert_eq!(done.completed(), 3);
        assert_eq!(d.reason(), S_OK);
        let words = out.read::<576>();
        for z in 0..3 {
            for y in 0..3 {
                for x in 0..5 {
                    assert_eq!(words[((z * 3 + y) * 64 + x) as usize], pixel(x, z, y));
                }
            }
        }
        eprintln!("guest accepted origin, verified 45 transposed R11G11B10 texels");
    }
    q.metal_queue().wait_idle();
}

fn activate(l: &Com, r: &Com) {
    let b = ResourceBarrier {
        Type: 1,
        Flags: 0,
        u: [0, r.0 as u64, 0],
    };
    call!(l, ResourceBarrier(1 => u32, &b => *const ResourceBarrier) -> ());
    call!(l, DiscardResource(r.0 => P, null() => *const c_void) -> ());
}

fn clear(
    d: &Com,
    l: &Com,
    stage: &Descriptors,
    gpu: &Descriptors,
    n: usize,
    r: &Com,
    fmt: u32,
    value: u32,
) {
    activate(l, r);
    l.transition(r, RTV, UAV);
    stage.uav(d, 0, r, fmt);
    gpu.uav(d, n, r, fmt);
    let values = [value; 4];
    call!(l, ClearUnorderedAccessViewUint(
        gpu.gpu(n) => u64, stage.cpu(0) => usize, r.0 => P,
        &values => *const [u32; 4], 0 => u32, null() => *const Rect
    ) -> ());
}

// Give the incoming weight image a defined value in an earlier Execute.
// Reuse must prove that the later clear of the overlapping larger weight
// image actually invalidated it. The incoming color image is fresh.
fn color(invalid: bool) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let hc = storage(&d, 0x84);
    let hw = storage(&d, 0x84);
    let mc = storage(&d, 0x84);
    let mw = storage(&d, 0x84);
    let oldc = image(&d, &hc, [8, 6, 1], 10, RTV);
    let oldw = image(&d, &hw, [8, 6, 1], 54, RTV);
    let midc = image(&d, &mc, [7, 5, 1], 10, RTV);
    let midw = image(&d, &mw, [7, 5, 1], 54, RTV);
    let dstc = image(&d, &hc, [7, 5, 1], 10, RTV);
    let dstw = image(&d, &hw, [7, 5, 1], 54, RTV);
    let p = shader(
        &d,
        include_bytes!("../../../dxil-metal/tests/fixtures/image_stores_update.cs.dxil"),
        [2, 2, 0],
    );
    let gpu = Descriptors::new(&d, true, 12);
    let cpu = Descriptors::new(&d, false, 1);
    let first = d.list(&a, null_mut());
    gpu.bind(&first);
    clear(&d, &first, &cpu, &gpu, 8, &dstw, 54, 0x3400);
    first.transition(&dstw, UAV, RTV);
    assert_eq!(first.close(), S_OK);
    submit(&d, &q, &first);
    let setup = d.list(&a, null_mut());
    gpu.bind(&setup);
    clear(&d, &setup, &cpu, &gpu, 9, &oldc, 10, 0x3400);
    setup.transition(&oldc, UAV, SRV);
    clear(&d, &setup, &cpu, &gpu, 10, &oldw, 54, 0x3c00);
    setup.transition(&oldw, UAV, SRV);
    // Reusing the CPU staging slot must leave the recorded clear intact.
    cpu.uav(&d, 0, &dstw, 54);
    assert_eq!(setup.close(), S_OK);
    // The negative control deliberately breaks the matching GPU handle.
    // The encoded clear runs, but loses its value as evidence.
    if invalid {
        gpu.uav(&d, 10, &midw, 54);
    }
    submit(&d, &q, &setup);
    let out = d.buffer(320, heap_type::READBACK, 0, COPY_DEST);
    let w = d.buffer(320, heap_type::READBACK, 0, COPY_DEST);
    let l = d.list(&a, null_mut());
    gpu.bind(&l);
    for (n, r) in [(0, &oldc), (1, &oldw), (4, &midc), (5, &midw)] {
        gpu.srv(&d, n, r);
    }
    for (n, r) in [(2, &midc), (3, &midw), (6, &dstc), (7, &dstw)] {
        gpu.uav(&d, n, r, 0);
    }
    for r in [&midc, &midw] {
        call!(l, DiscardResource(r.0 => P, null() => *const c_void) -> ());
        l.transition(r, RTV, UAV);
    }
    gpu.run(&l, &p, 0, 1);
    for r in [&midc, &midw] {
        l.transition(r, UAV, SRV);
    }
    for r in [&dstc, &dstw] {
        l.transition(r, RTV, UAV);
    }
    gpu.run(&l, &p, 4, 1);
    for (r, b, f) in [(&dstc, &out, 10), (&dstw, &w, 54)] {
        l.transition(r, UAV, COPY_SOURCE);
        copy(&l, buf(b, [7, 5, 1], f), tex(r));
    }
    assert_eq!(l.close(), S_OK);
    if invalid {
        q.execute(&[&l]);
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        let e = d.diagnostic();
        assert!(e.contains("no confirmed ordered invalidation"), "{e}");
        eprintln!("stale GPU clear handle prevented reuse ({e})");
    } else {
        submit(&d, &q, &l);
        // The unsigned clears set the binary16 bits for 0.25 and 1.
        // The weight is above the branch threshold everywhere.
        let c = out.read::<320>();
        let v = w.read::<320>();
        for y in 0..5 {
            for x in 0..7 {
                assert_eq!(&c[y * 64 + x * 2..y * 64 + x * 2 + 2], &[0x3400_3400; 2]);
                assert_eq!(v[y * 64 + x / 2] >> ((x % 2) * 16) & 0xffff, 0x3c00);
            }
        }
        eprintln!("guest matching clear handles, verified all 35 RGBA16F and R16F texels");
    }
    q.metal_queue().wait_idle();
}

pub(crate) fn run() {
    volume(false);
    volume(true);
    d3d12_metal::metal::queue::set_feedback_hook(feedback);
    color(false);
    color(true);
}
