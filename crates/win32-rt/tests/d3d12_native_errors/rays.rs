//! A valid null acceleration structure misses. Corrupt just the ray generation
//! identifier in a second live table so only the GPU can diagnose the failure.
use super::com::*;
use d3d12_metal::rt::pipeline::*;
use dxil_metal::{RootDescriptor, RootDescriptorKind};

fn pipeline(d: &Com) -> (Com, Com, [u32; 24]) {
    let addr = |kind, shader_register| {
        RootParameterKind::Descriptor(
            kind,
            RootDescriptor {
                shader_register,
                register_space: 0,
                flags: 0,
            },
        )
    };
    let root = d.root(vec![
        addr(RootDescriptorKind::Srv, 0),
        addr(RootDescriptorKind::Uav, 0),
        addr(RootDescriptorKind::Srv, 1),
        RootParameterKind::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
    ]);
    let mut dxil = include_bytes!("../../../d3d12-metal/tests/fixtures/dispatch_rays.lib.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
    let names = ["RayGenMain", "MissMain"].map(|s| s.encode_utf16().chain([0]).collect::<Vec<_>>());
    let exports = names.each_ref().map(|name| RawExportDesc {
        Name: name.as_ptr(),
        ExportToRename: null(),
        Flags: 0,
        _pad: 0,
    });
    let library = RawDxilLibraryDesc {
        pShaderBytecode: dxil.as_ptr(),
        BytecodeLength: dxil.len(),
        NumExports: exports.len() as u32,
        _pad: 0,
        pExports: exports.as_ptr(),
    };
    let shader_config = [32u32, 8];
    let depth = 1u32;
    let sub = |kind, p| RawStateSubobject {
        Type: kind,
        _pad: 0,
        pDesc: p,
    };
    let objects = [
        sub(subobject_type::DXIL_LIBRARY, std::ptr::from_ref(&library).cast()),
        sub(
            subobject_type::GLOBAL_ROOT_SIGNATURE,
            std::ptr::from_ref(&root.0).cast(),
        ),
        sub(
            subobject_type::RAYTRACING_SHADER_CONFIG,
            shader_config.as_ptr().cast(),
        ),
        sub(
            subobject_type::RAYTRACING_PIPELINE_CONFIG,
            std::ptr::from_ref(&depth).cast(),
        ),
    ];
    let desc = RawStateObjectDesc {
        Type: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
        NumSubobjects: objects.len() as u32,
        pSubobjects: objects.as_ptr(),
    };
    let state = create(ID3D12StateObject, |out| {
        call!(d, CreateStateObject(
        &desc => *const RawStateObjectDesc, &IID_ID3D12StateObject => *const Guid, out => *mut P) -> HRESULT)
    });
    let so = unsafe { d3d12::pso::state_object_from_ptr(state.0).unwrap() };
    assert!(so.pipeline.as_ref().unwrap().native_shader().is_some());
    let props = create(ID3D12StateObjectProperties1, |out| {
        call!(state, QueryInterface(
        &IID_ID3D12StateObjectProperties => *const Guid, out => *mut P) -> HRESULT)
    });
    let mut table = [0; 24];
    for (i, name) in names.iter().enumerate() {
        let ptr = call!(props, GetShaderIdentifier(name.as_ptr() => *const u16) -> *const c_void);
        assert!(!ptr.is_null());
        table[16 * i..16 * i + 8].copy_from_slice(&unsafe { ptr.cast::<[u32; 8]>().read_unaligned() });
    }
    (root, state, table)
}

fn va(buffer: &Com) -> u64 {
    call!(buffer, GetGPUVirtualAddress() -> u64)
}

pub(super) fn run(replace: bool) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let f = d.fence();
    let start = d.fence();
    let (root, state, mut words) = pipeline(&d);
    let input = d.upload(&[0, 0]);
    let output = d.buffer(8, heap_type::DEFAULT, resource_flags::ALLOW_UNORDERED_ACCESS, 8);
    let read = d.buffer(8, heap_type::READBACK, 0, 0x400);
    let valid = d.upload(&words);
    words[6] ^= 0x40;
    let corrupt = d.upload(&words);
    let bad = d.list(&a, null_mut());
    call!(bad, SetPipelineState1(state.0 => P) -> ());
    call!(bad, SetComputeRootSignature(root.0 => P) -> ());
    call!(bad, SetComputeRootShaderResourceView(1 => u32, va(&output) => u64) -> ());
    assert_eq!(bad.close(), E_INVALIDARG);
    assert_eq!(bad.reset_list(&a), E_INVALIDARG);
    let bad = d.list(&a, null_mut());
    call!(bad, SetPipelineState1(state.0 => P) -> ());
    call!(bad, DispatchRays(null() => *const DispatchRaysDesc) -> ());
    assert_eq!(bad.close(), E_INVALIDARG);
    assert_eq!(d.reason(), S_OK);
    let record = |l: &Com, table: &Com| {
        let base = va(table);
        let desc = DispatchRaysDesc {
            RayGenerationShaderRecord: VaRange {
                StartAddress: base,
                SizeInBytes: 32,
            },
            MissShaderTable: VaRangeAndStride {
                StartAddress: base + 64,
                SizeInBytes: 32,
                StrideInBytes: 32,
            },
            Width: 1,
            Height: 1,
            Depth: 1,
            ..Default::default()
        };
        call!(l, SetPipelineState1(state.0 => P) -> ());
        call!(l, SetComputeRootSignature(root.0 => P) -> ());
        call!(l, SetComputeRootShaderResourceView(0 => u32, 0 => u64) -> ());
        call!(l, SetComputeRootUnorderedAccessView(1 => u32, va(&output) => u64) -> ());
        call!(l, SetComputeRootShaderResourceView(2 => u32, va(&input) => u64) -> ());
        let constants = [0u32, 255, 0, 1];
        call!(l, SetComputeRoot32BitConstants(3 => u32, 4 => u32, constants.as_ptr() => *const u32, 0 => u32) -> ());
        call!(l, DispatchRays(&desc => *const DispatchRaysDesc) -> ());
    };
    let l = d.list(&a, null_mut());
    record(&l, &valid);
    l.transition(&output, 8, 0x800);
    l.copy(&read, &output, 32);
    l.transition(&output, 0x800, 8);
    assert_eq!(l.close(), S_OK);
    q.execute(&[&l]);
    q.sync(&f, 1);
    assert_eq!(
        read.read::<8>(),
        [0, 0xdead0001, 0, 1, 100f32.to_bits(), 0, 0, 0x1111]
    );
    assert_eq!(a.reset_alloc(), S_OK);
    assert_eq!(l.reset_list(&a), S_OK);
    record(&l, &corrupt);
    assert_eq!(l.close(), S_OK);

    assert_eq!(q.wait(&start, 1), S_OK);
    let event = Event::on(&f, 2);
    let removed = Event::on(&start, u64::MAX);
    q.execute(&[&l]);
    assert_eq!(q.signal(&f, 2), S_OK);
    d3d12::cs::flush();
    assert_eq!(f.completed(), 1);
    assert_eq!(d.reason(), S_OK);

    // Even queue destruction while waiting on this GPU batch must not
    // obstruct fault delivery. The callback cannot use a borrowed COM pointer.
    let teardown = std::thread::spawn(move || drop(q));
    let d = if replace {
        drop(d);
        let fresh = device();
        let mut ptr = fresh.0;
        assert_eq!(
            call!(f, GetDevice(&IID_ID3D12Device => *const Guid, &mut ptr => *mut P) -> HRESULT),
            E_FAIL
        );
        assert!(ptr.is_null());
        fresh
    } else {
        d
    };
    assert_eq!(start.cpu_signal(1), S_OK);
    event.wait();
    assert_eq!(
        f.completed(),
        u64::MAX,
        "ordinary signal escaped before the GPU diagnostic"
    );
    if replace {
        assert_eq!(d.reason(), S_OK);
        assert_eq!(d.fence().completed(), 0);
    } else {
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        let detail = d.diagnostic();
        eprintln!("{detail}");
        assert!(detail.contains("native DispatchRays GPU fault") && detail.contains("identifier"));
    }
    removed.wait();
    teardown.join().unwrap();
    assert_eq!(a.reset_alloc(), DXGI_ERROR_DEVICE_REMOVED);
}
