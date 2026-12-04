//! D3D12 typed buffer views on Metal 4. The MSL probes exercise hardware views
//! directly. The DXIL fixture goes through the production descriptor, pipeline,
//! software fallback and dispatch paths, including views with no texture ID.
//!
//! Run with Metal validation, `--test-threads=1 --nocapture`. Set
//! `PORT_TEST_STRICT_WARP=1` to require the missing out-of-range W channel
//! as well. See `docs/design/TYPED_BUFFER_VIEWS.md` for the Windows reference.

use std::sync::Arc;

use d3d12_metal::layout::PlacedFootprint;
use d3d12_metal::metal::cmdlist::{Barrier, CommandAllocator, CommandList, CopyLoc};
use d3d12_metal::metal::descriptor::{heap_kind, DescriptorHeap};
use d3d12_metal::metal::pipeline::ComputePipeline;
use d3d12_metal::metal::queue::{self, ListType, Queue};
use d3d12_metal::metal::resource::{Resource, MAX_TEXTURE_BUFFER_WIDTH, SWIZZLE_IDENTITY};
use d3d12_metal::metal::views;
use d3d12_metal::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
use dxil_metal::runtime::{buffer_metadata, buffer_metadata_sw, SwTypedFormat, DEFAULT_SWIZZLE};
use dxil_metal::{BackendKind, RootSignature, RootSignatureDesc};
use objc2_foundation::NSString;
use objc2_metal::*;

const DEFAULT_MAPPING: u32 = 0x1688;

fn have_device() -> bool {
    let available = d3d12_metal::metal::device().is_some();
    if !available {
        eprintln!("skipping buffer view GPU test (requires Metal 4)");
    }
    available
}

fn entry_words(e: &views::Entry) -> [u64; 3] {
    std::array::from_fn(|i| u64::from_le_bytes(e[i * 8..][..8].try_into().unwrap()))
}

fn aligned(format: MTLPixelFormat, offset: u64) -> bool {
    let dev = d3d12_metal::metal::device().unwrap();
    offset.is_multiple_of(dev.dev.minimumTextureBufferAlignmentForPixelFormat(format).max(1) as u64)
}

fn buf_desc(bytes: u64, flags: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: flags,
        ..Default::default()
    }
}

fn tex2d_desc(w: u64, h: u32, dxgi: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: w,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: dxgi,
        SampleCount: 1,
        Layout: 0,
        Flags: 0,
        ..Default::default()
    }
}

fn make_buf_srv(dxgi: u32, mapping: u32, first: u64, num: u32, stride: u32, flags: u32) -> [u8; 40] {
    let mut d = [0u8; 40];
    d[0..4].copy_from_slice(&dxgi.to_le_bytes());
    d[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_SRV_DIMENSION_BUFFER
    d[8..12].copy_from_slice(&mapping.to_le_bytes());
    d[16..24].copy_from_slice(&first.to_le_bytes());
    d[24..28].copy_from_slice(&num.to_le_bytes());
    d[28..32].copy_from_slice(&stride.to_le_bytes());
    d[32..36].copy_from_slice(&flags.to_le_bytes());
    d
}

fn make_buf_uav(dxgi: u32, first: u64, num: u32, stride: u32, flags: u32) -> [u8; 40] {
    let mut d = [0u8; 40];
    d[0..4].copy_from_slice(&dxgi.to_le_bytes());
    d[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_UAV_DIMENSION_BUFFER
    d[8..16].copy_from_slice(&first.to_le_bytes());
    d[16..20].copy_from_slice(&num.to_le_bytes());
    d[20..24].copy_from_slice(&stride.to_le_bytes());
    d[32..36].copy_from_slice(&flags.to_le_bytes());
    d
}

fn dispatch_compute(q: &Queue, src: &str, fn_name: &str, heap_gpu: u64, out_gpu: u64) {
    let dev = d3d12_metal::metal::device().expect("metal device");
    let lib = dev
        .dev
        .newLibraryWithSource_options_error(&NSString::from_str(src), None)
        .expect("compile test MSL");
    let func = lib.newFunctionWithName(&NSString::from_str(fn_name)).expect("find kernel");
    let pso = dev.dev.newComputePipelineStateWithFunction_error(&func).expect("create PSO");

    dev.commit_residency();
    let alloc = dev.dev.newCommandAllocator().expect("command allocator");
    let cb = dev.dev.newCommandBuffer().expect("command buffer");
    cb.beginCommandBufferWithAllocator(&alloc);

    let atd = MTL4ArgumentTableDescriptor::new();
    atd.setMaxBufferBindCount(2);
    let at = dev.dev.newArgumentTableWithDescriptor_error(&atd).expect("argument table");

    let enc = cb.computeCommandEncoder().expect("compute encoder");
    enc.setComputePipelineState(&pso);
    unsafe {
        at.setAddress_atIndex(heap_gpu, 0);
        at.setAddress_atIndex(out_gpu, 1);
    }
    enc.setArgumentTable(Some(&at));
    enc.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize { width: 1, height: 1, depth: 1 },
        MTLSize { width: 1, height: 1, depth: 1 },
    );
    enc.endEncoding();
    cb.endCommandBuffer();

    q.submit(&[&*cb]);
    q.wait_idle();
}

#[test]
fn oversized_srv_keeps_its_range_and_native_windows_read_on_gpu() {
    if !have_device() {
        return;
    }
    queue::collect_all();
    let q = Queue::new(ListType::Direct, "gpu_buf_views_oversize").unwrap();
    let hp_up = HeapProperties { Type: heap_type::UPLOAD, ..Default::default() };
    let hp_rb = HeapProperties { Type: heap_type::READBACK, ..Default::default() };

    // 256 MiB + 4 KiB buffer: with DXGI_FORMAT_R8_UINT (bpe = 1), its total element count
    // exceeds Apple Silicon's maxTextureBufferWidth (268,435,456 = 2^28) while using only ~256 MiB.
    let total_elems = MAX_TEXTURE_BUFFER_WIDTH + 4096;
    let big = Resource::new_committed_default(&buf_desc(total_elems, 0), &hp_up, "oversize_tbuf").unwrap();
    unsafe {
        let p = big.cpu_ptr().unwrap();
        *p.add(0) = 0x11;
        *p.add(1) = 0x22;
        *p.add((MAX_TEXTURE_BUFFER_WIDTH - 1) as usize) = 0xAB;
        *p.add(MAX_TEXTURE_BUFFER_WIDTH as usize) = 0xCD;
        *p.add((MAX_TEXTURE_BUFFER_WIDTH + 3) as usize) = 0xEF;
    }

    // The whole view is software. Its non-null VA, byte length, format and mapping
    // are consumed by the rewritten shader below. Never bind its zero ID as a texture.
    let full_desc = make_buf_srv(62, DEFAULT_MAPPING, 0, total_elems as u32, 0, 0); // R8_UINT
    let e_full = views::srv_entry(Some(&big), Some(&full_desc)).expect("oversized typed buffer SRV must succeed");
    assert_eq!(
        entry_words(&e_full),
        [big.gpu_va, 0, buffer_metadata_sw(total_elems, SwTypedFormat::R8Uint, DEFAULT_SWIZZLE)]
    );

    // A separate view ending at the hardware ceiling is still native.
    let exact_desc = make_buf_srv(62, DEFAULT_MAPPING, 0, MAX_TEXTURE_BUFFER_WIDTH as u32, 0, 0);
    let e_exact = views::srv_entry(Some(&big), Some(&exact_desc)).unwrap();
    let [_, exact_id, exact_meta] = entry_words(&e_exact);
    assert_ne!(exact_id, 0);
    assert_eq!(exact_meta, buffer_metadata(MAX_TEXTURE_BUFFER_WIDTH, 0, true));

    // A small aligned view starting at 2^28 is also native.
    let high_desc = make_buf_srv(62, DEFAULT_MAPPING, MAX_TEXTURE_BUFFER_WIDTH, 64, 0, 0);
    let e_high = views::srv_entry(Some(&big), Some(&high_desc)).expect("high-offset typed buffer SRV must succeed");
    let [high_va, high_tv, high_meta] = entry_words(&e_high);
    assert_eq!(high_va, big.gpu_va + MAX_TEXTURE_BUFFER_WIDTH);
    assert_ne!(high_tv, 0);
    assert_eq!(high_meta, buffer_metadata(64, 0, true));

    // Direct (non-pooled) view at exact MAX_TEXTURE_BUFFER_WIDTH must also pass Metal debug layer.
    let direct = big.buffer_texture_view(MTLPixelFormat::R8Uint, 0, MAX_TEXTURE_BUFFER_WIDTH, false);
    assert!(direct.is_some(), "direct texture-buffer view at exact max width must succeed");

    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "oversize_heap").unwrap();
    unsafe {
        let base = heap.cpu_base as *mut u8;
        std::ptr::copy_nonoverlapping(e_exact.as_ptr(), base, 24);
        std::ptr::copy_nonoverlapping(e_high.as_ptr(), base.add(24), 24);
    }
    let out = Resource::new_committed_default(&buf_desc(64, 0), &hp_rb, "oversize_out").unwrap();

    let src = r#"
        #include <metal_stdlib>
        using namespace metal;
        struct BufEntry {
            uint64_t gpu_va;
            texture_buffer<uint, access::read> tbuf;
            uint64_t meta;
        };
        kernel void probe_oversize(
            device const uchar* heap [[buffer(0)]],
            device uint* out [[buffer(1)]]
        ) {
            device const BufEntry* exact = reinterpret_cast<device const BufEntry*>(heap);
            device const BufEntry* high_v = reinterpret_cast<device const BufEntry*>(heap + 24);
            out[0] = exact->tbuf.read(0u).x;
            out[1] = exact->tbuf.read(1u).x;
            out[2] = exact->tbuf.read(268435455u).x;
            out[3] = exact->tbuf.read(268435456u).x;
            out[4] = high_v->tbuf.read(0u).x;
            out[5] = high_v->tbuf.read(3u).x;
            out[6] = exact->tbuf.get_width();
            out[7] = high_v->tbuf.get_width();
        }
    "#;
    dispatch_compute(&q, src, "probe_oversize", heap.gpu_base, out.gpu_va);

    let got = unsafe { std::ptr::read_unaligned(out.cpu_ptr().unwrap() as *const [u32; 8]) };
    assert_eq!(got[0], 0x11, "native view index 0");
    assert_eq!(got[1], 0x22, "native view index 1");
    assert_eq!(got[2], 0xAB, "last native element");
    assert_eq!(got[3], 0x00, "the next byte belongs only to the larger view");
    assert_eq!(got[4], 0xCD, "high-offset view index 0 (= buffer byte 2^28)");
    assert_eq!(got[5], 0xEF, "high-offset view index 3 (= buffer byte 2^28 + 3)");
    assert_eq!(got[6], MAX_TEXTURE_BUFFER_WIDTH as u32, "exact hardware width");
    assert_eq!(got[7], 64, "high-offset hardware width");
}

#[test]
fn dxil_typed_views_read_and_write_the_declared_range() {
    let strict = std::env::var("PORT_TEST_STRICT_WARP").as_deref() == Ok("1");
    if !have_device() {
        assert!(!strict, "WARP comparison requires a Metal 4 device");
        return;
    }
    if BackendKind::from_env().is_none() && !dxil_metal::converter_available() {
        assert!(!strict, "WARP comparison requires MSC or a populated cache-only backend");
        eprintln!("skipping DXIL dispatch (install MSC or select a populated cache-only backend)");
        return;
    }
    queue::collect_all();
    let cs = include_bytes!("fixtures/buffer_views.cs.dxil");
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(cs).unwrap());
    let pso = Arc::new(ComputePipeline::new(rs, cs, "buffer_views").unwrap());
    let q = Queue::new(ListType::Direct, "buffer_views").unwrap();
    let limit = MAX_TEXTURE_BUFFER_WIDTH as u32;
    // Same inputs as fixtures/buffer_views_warp.cpp. Build the PSO before
    // creating the descriptors used by this dispatch.
    let mut alpha_differences = 0;
    let mut records = Vec::new();
    for (first, count, map) in [
        (3, 64, 0x1100),
        (0, limit, 0x1100),
        (limit + 16, 64, 0x1100),
        (0, limit + 4096, 0x1100),
        (3, 64, DEFAULT_MAPPING),
        (3, 64, 0x1828),
    ] {
        let got = dispatch_dxil_view(&q, &pso, first, count, map);
        let record = format!("first={first} count={count} mapping={map:x} readback={got:x?}");
        eprintln!("{record}");
        records.push(record);
        let mapped = |r| match map {
            0x1100 => [r, r, 0, r],
            DEFAULT_MAPPING => [r, 0, 0, 1],
            0x1828 => [r, 1, r, 0],
            _ => unreachable!(),
        };
        assert_eq!(&got[0..4], &[count, count, 2, 2], "GetDimensions");
        assert_eq!(&got[4..8], &mapped(0x11), "first mapped SRV element");
        assert_eq!(&got[8..12], &mapped(0xb7), "last mapped SRV element");
        assert_eq!(&got[12..15], &[0; 3], "first invalid SRV element, XYZ");
        // WARP returns the missing-channel default W=1, even with R routed
        // to W. The current shader paths can return 0. Track that difference
        // separately from view addressing and make full parity reproducible.
        if got[15] != 1 {
            assert_eq!(got[15], 0, "unexpected out-of-range W");
            alpha_differences += 1;
        }
        let edge = if count > limit {
            [0xab, 0xcd]
        } else if count == limit {
            [0xb7, 0]
        } else {
            [0, 0]
        };
        assert_eq!(&got[16..18], &edge, "either side of the Metal width limit");
        assert_eq!(&got[18..24], &[0, 0, 0x11, 0xb7, 0, 0x22], "SRV and UAV reads");
        assert_eq!(&got[24..28], &[0xa5a5_a5a5, 0xa5a5_a5a5, 0x6020_ff90, 0xa5a5_a5a5], "BGRA store and guards");
        assert_eq!(got[28], if first == 0 { 0x2231 } else { 0x2231a5 }, "first store and neighbors");
        assert_eq!(got[29], 0x005a_7c00, "last store and neighbors");
    }
    if alpha_differences != 0 {
        eprintln!("WARP mismatch on out-of-range R8_UINT W in {alpha_differences} cases (Metal 0, WARP 1)");
    }
    if strict {
        // Compare the untouched records, including every channel, against the
        // independent Windows run. The capability masks can differ by device.
        let reference: Vec<_> = include_str!("fixtures/buffer_views.warp.txt")
            .lines()
            .filter(|line| line.starts_with("first="))
            .collect();
        assert_eq!(records.len(), reference.len());
        for (metal, warp) in records.iter().zip(reference) {
            assert_eq!(metal, warp, "full Metal and Windows WARP readbacks differ");
        }
    }
}

fn dispatch_dxil_view(q: &Queue, pso: &Arc<ComputePipeline>, first: u32, count: u32, map: u32) -> [u32; 30] {
    let limit = MAX_TEXTURE_BUFFER_WIDTH as u32;
    let end = first + count;
    let bytes = u64::from(end) + 16;
    let make = |size, ty, label| {
        let flags = if ty == heap_type::DEFAULT { resource_flags::ALLOW_UNORDERED_ACCESS } else { 0 };
        let hp = HeapProperties { Type: ty, ..Default::default() };
        Resource::new_committed_default(&buf_desc(size, flags), &hp, label).unwrap()
    };
    let src = make(bytes, heap_type::UPLOAD, "R8 input");
    let dst = make(bytes, heap_type::DEFAULT, "R8 output");
    let color = make(16, heap_type::UPLOAD, "BGRX input");
    let packed = make(16, heap_type::DEFAULT, "BGRA output");
    let seen = make(96, heap_type::DEFAULT, "shader observations");
    let rb = make(128, heap_type::READBACK, "view readback");
    let head = first.saturating_sub(1);
    unsafe {
        let p = src.cpu_ptr().unwrap();
        p.add(head as usize).write_bytes(0, 4);
        p.add(end as usize - 2).write_bytes(0, 4);
        *p.add(head as usize) = 0xa5;
        *p.add(first as usize) = 0x11;
        *p.add(first as usize + 1) = 0x22;
        *p.add(end as usize - 1) = 0xb7;
        *p.add(end as usize) = 0x5a;
        if count > limit {
            *p.add((first + limit - 1) as usize) = 0xab;
            *p.add((first + limit) as usize) = 0xcd;
        }
        let c = color.cpu_ptr().unwrap();
        c.write_bytes(0xa5, 16);
        c.add(8).cast::<u32>().write_unaligned(0x0890_6020);
    }

    let color_map = 0x1000 | 2 | (3 << 3) | (1 << 9); // B,A,R,G after BGRX supplies A=1
    let entries = [
        views::srv_entry(Some(&src), Some(&make_buf_srv(62, map, first.into(), count, 0, 0))).unwrap(),
        views::srv_entry(Some(&color), Some(&make_buf_srv(88, color_map, 1, 2, 0, 0))).unwrap(),
        views::uav_entry(Some(&dst), Some(&make_buf_uav(62, first.into(), count, 0, 0))).unwrap(),
        views::uav_entry(Some(&packed), Some(&make_buf_uav(87, 1, 2, 0, 0))).unwrap(),
    ];
    let r8 = if count > limit || !aligned(MTLPixelFormat::R8Uint, first.into()) {
        SwTypedFormat::R8Uint
    } else {
        SwTypedFormat::Native
    };
    let bgrx = if aligned(MTLPixelFormat::BGRA8Unorm, 4) {
        SwTypedFormat::Native
    } else {
        SwTypedFormat::B8G8R8X8Unorm
    };
    let expected = [
        (src.gpu_va + u64::from(first), count, r8, map),
        (color.gpu_va + 4, 8, bgrx, color_map),
        (dst.gpu_va + u64::from(first), count, r8, DEFAULT_MAPPING),
        (packed.gpu_va + 4, 8, SwTypedFormat::B8G8R8A8Unorm, DEFAULT_MAPPING),
    ];
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "view table").unwrap();
    for (i, (entry, (start, size, format, mapping))) in entries.iter().zip(expected).enumerate() {
        let [va, id, meta] = entry_words(entry);
        assert_eq!(va, start, "first byte for slot {i}");
        assert_eq!(id != 0, format == SwTypedFormat::Native, "texture ID for slot {i}");
        let expected_meta = if format == SwTypedFormat::Native && mapping != DEFAULT_MAPPING {
            let storage = [SwTypedFormat::R8Uint, SwTypedFormat::B8G8R8X8Unorm][i];
            dxil_metal::runtime::buffer_metadata_mapped(size.into(), storage)
        } else if format == SwTypedFormat::Native {
            buffer_metadata(size.into(), 0, true)
        } else {
            buffer_metadata_sw(size.into(), format, mapping & 0xfff)
        };
        assert_eq!(meta, expected_meta, "metadata for slot {i}");
        unsafe { (heap.cpu_base as *mut views::Entry).add(i).write(*entry) };
    }

    const COPY_DST: u32 = 0x400;
    const COPY_SRC: u32 = 0x800;
    const UAV: u32 = 8;
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    // Only the two guard windows are needed to seed and check the large UAV.
    for off in [head, end - 2] {
        list.copy_buffer(&dst, off.into(), &src, off.into(), 4).unwrap();
    }
    list.copy_buffer(&packed, 0, &color, 0, 16).unwrap();
    list.barrier_list(&[
        Barrier::Transition(&dst as *const _ as usize, COPY_DST, UAV),
        Barrier::Transition(&packed as *const _ as usize, COPY_DST, UAV),
    ]);
    seen.register_ptr();
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(pso.rs.clone()).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, seen.gpu_va).unwrap();
    list.set_compute_pipeline(pso.clone());
    list.dispatch(1, 1, 1).unwrap();
    list.barrier_list(&[
        Barrier::Transition(&dst as *const _ as usize, UAV, COPY_SRC),
        Barrier::Transition(&packed as *const _ as usize, UAV, COPY_SRC),
        Barrier::Transition(&seen as *const _ as usize, UAV, COPY_SRC),
    ]);
    list.copy_buffer(&rb, 0, &seen, 0, 96).unwrap();
    list.copy_buffer(&rb, 96, &packed, 0, 16).unwrap();
    list.copy_buffer(&rb, 112, &dst, head.into(), 4).unwrap();
    list.copy_buffer(&rb, 116, &dst, (end - 2).into(), 4).unwrap();
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();

    unsafe { rb.cpu_ptr().unwrap().cast::<[u32; 30]>().read_unaligned() }
}

#[test]
fn typed_buffer_offset_overhang_swizzle_and_empty_work_on_gpu() {
    if !have_device() {
        return;
    }
    queue::collect_all();
    let q = Queue::new(ListType::Direct, "gpu_buf_views_semantics").unwrap();
    let hp_up = HeapProperties { Type: heap_type::UPLOAD, ..Default::default() };
    let hp_rb = HeapProperties { Type: heap_type::READBACK, ..Default::default() };

    // 64-byte buffer = 16 R32_UINT / RGBA8 elements.
    let buf = Resource::new_committed_default(&buf_desc(64, 0), &hp_up, "sem_buf").unwrap();
    unsafe {
        let p = buf.cpu_ptr().unwrap() as *mut u32;
        for i in 0..16u32 {
            p.add(i as usize).write(0x1000 + i);
        }
        // Element 0 as RGBA8 bytes: R=0x40 (~0.251), G=0x80 (~0.502), B=0xC0 (~0.753), A=0x20 (~0.125).
        p.add(0).write(u32::from_le_bytes([0x40, 0x80, 0xC0, 0x20]));
    }

    // Use an exact four-element native window. The DXIL test above handles
    // unaligned starts, including devices that need software descriptors.
    let d_off = make_buf_srv(42, DEFAULT_MAPPING, 0, 4, 0, 0);
    let e_off = views::srv_entry(Some(&buf), Some(&d_off)).unwrap();
    assert_eq!(entry_words(&e_off)[2], buffer_metadata(16, 0, true));

    // 2. Overhanging NumElements=1000 on 16-element buffer (R32_UINT -> clamped to 16).
    let d_over = make_buf_srv(42, DEFAULT_MAPPING, 0, 1000, 0, 0);
    let e_over = views::srv_entry(Some(&buf), Some(&d_over)).unwrap();
    let over_meta = entry_words(&e_over)[2];
    assert_eq!(over_meta & 0xffff_ffff, 64, "overhang must clamp to buffer capacity");

    // 3. Custom Shader4ComponentMapping (R<-B(2), G<-G(1), B<-R(0), A<-FORCE_1(5) = 0x1A0A) on RGBA8_UNORM.
    let map_bgr1 = (2u32) | (1 << 3) | (0 << 6) | (5 << 9) | (1 << 12);
    let d_swz = make_buf_srv(28, map_bgr1, 0, 4, 0, 0);
    let e_swz = views::srv_entry(Some(&buf), Some(&d_swz)).unwrap();

    // 4. Zero-initialized Shader4ComponentMapping (0) must behave as identity, not (R,R,R,R).
    let d_zero_map = make_buf_srv(28, 0, 0, 4, 0, 0);
    let e_zero_map = views::srv_entry(Some(&buf), Some(&d_zero_map)).unwrap();

    // 5. B8G8R8X8_UNORM (dxgi 88) read-only SRV must force alpha to 1.0 and swap R/B.
    let d_bgrx = make_buf_srv(88, DEFAULT_MAPPING, 0, 4, 0, 0);
    let e_bgrx = views::srv_entry(Some(&buf), Some(&d_bgrx)).unwrap();

    // 6. Empty (NumElements=0) and past-end (FirstElement=16) views encode null descriptors.
    assert_eq!(views::srv_entry(Some(&buf), Some(&make_buf_srv(42, DEFAULT_MAPPING, 0, 0, 0, 0))).unwrap(), [0u8; 24]);
    assert_eq!(views::srv_entry(Some(&buf), Some(&make_buf_srv(42, DEFAULT_MAPPING, 16, 4, 0, 0))).unwrap(), [0u8; 24]);
    assert_eq!(views::srv_entry(Some(&buf), Some(&make_buf_srv(42, DEFAULT_MAPPING, u64::MAX, 4, 0, 0))).unwrap(), [0u8; 24]);

    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 5, true, "sem_heap").unwrap();
    unsafe {
        let base = heap.cpu_base as *mut u8;
        for (i, e) in [e_off, e_over, e_swz, e_zero_map, e_bgrx].iter().enumerate() {
            assert_ne!(entry_words(e)[1], 0, "MSL requires a native ID in slot {i}");
            std::ptr::copy_nonoverlapping(e.as_ptr(), base.add(i * 24), 24);
        }
    }
    let out = Resource::new_committed_default(&buf_desc(128, 0), &hp_rb, "sem_out").unwrap();

    let src = r#"
        #include <metal_stdlib>
        using namespace metal;
        struct UintEntry {
            uint64_t gpu_va;
            texture_buffer<uint, access::read> tbuf;
            uint64_t meta;
        };
        struct FloatEntry {
            uint64_t gpu_va;
            texture_buffer<float, access::read> tbuf;
            uint64_t meta;
        };
        struct Out {
            uint4 vals;
            float4 swz;
            float4 zero_map;
            float4 bgrx;
        };
        kernel void probe_sem(
            device const uchar* heap [[buffer(0)]],
            device Out* out [[buffer(1)]]
        ) {
            device const UintEntry* off_v = reinterpret_cast<device const UintEntry*>(heap);
            device const UintEntry* over_v = reinterpret_cast<device const UintEntry*>(heap + 24);
            device const FloatEntry* swz_v = reinterpret_cast<device const FloatEntry*>(heap + 48);
            device const FloatEntry* zmap_v = reinterpret_cast<device const FloatEntry*>(heap + 72);
            device const FloatEntry* bgrx_v = reinterpret_cast<device const FloatEntry*>(heap + 96);
            out->vals = uint4(
                off_v->tbuf.read(3u).x,
                off_v->tbuf.read(4u).x,
                over_v->tbuf.read(15u).x,
                over_v->tbuf.read(16u).x
            );
            out->swz = swz_v->tbuf.read(0u);
            out->zero_map = zmap_v->tbuf.read(0u);
            out->bgrx = bgrx_v->tbuf.read(0u);
        }
    "#;
    dispatch_compute(&q, src, "probe_sem", heap.gpu_base, out.gpu_va);

    let (vals, swz, zmap, bgrx) = unsafe {
        let p = out.cpu_ptr().unwrap();
        (
            std::ptr::read_unaligned(p as *const [u32; 4]),
            std::ptr::read_unaligned(p.add(16) as *const [f32; 4]),
            std::ptr::read_unaligned(p.add(32) as *const [f32; 4]),
            std::ptr::read_unaligned(p.add(48) as *const [f32; 4]),
        )
    };
    assert_eq!(vals, [0x1003, 0, 0x100F, 0], "last valid and first invalid reads");
    for (got, bytes) in [
        (swz, [0xc0, 0x80, 0x40, 255]),
        (zmap, [0x40, 0x80, 0xc0, 0x20]),
        (bgrx, [0xc0, 0x80, 0x40, 255]),
    ] {
        for (v, byte) in got.into_iter().zip(bytes) {
            assert!((v * 255.0 - byte as f32).abs() < 0.5, "{got:?} vs {bytes:?}");
        }
    }

    // Direct non-pooled swizzled view also succeeds and differs from identity.
    let direct_swz = buf
        .buffer_texture_view_swizzled(MTLPixelFormat::RGBA8Unorm, 0, 4, false, 0x0102_0304)
        .expect("direct swizzled texture-buffer view must succeed");
    assert_eq!(direct_swz.width(), 4);

    // The visible length excludes any preceding elements, even on overhang.
    let uav_buf = Resource::new_committed_default(
        &buf_desc(64, resource_flags::ALLOW_UNORDERED_ACCESS),
        &hp_rb,
        "sem_uav_buf",
    )
    .unwrap();
    unsafe {
        std::ptr::write_bytes(uav_buf.cpu_ptr().unwrap(), 0, 64);
    }
    let sub = views::uav_entry(Some(&uav_buf), Some(&make_buf_uav(42, 3, 100, 0, 0))).unwrap();
    let [va, id, meta] = entry_words(&sub);
    assert_eq!(va, uav_buf.gpu_va + 12);
    if aligned(MTLPixelFormat::R32Uint, 12) {
        assert_ne!(id, 0);
        assert_eq!(meta, dxil_metal::runtime::buffer_metadata_word_uav(52, false));
    } else {
        assert_eq!(id, 0);
        assert_eq!(meta, buffer_metadata_sw(52, SwTypedFormat::R32Uint, DEFAULT_SWIZZLE));
    }

    // Only hand a native descriptor to this direct MSL kernel.
    let e_uav = views::uav_entry(Some(&uav_buf), Some(&make_buf_uav(42, 0, 100, 0, 0))).unwrap();
    assert_ne!(entry_words(&e_uav)[1], 0);
    assert_eq!(entry_words(&e_uav)[2], dxil_metal::runtime::buffer_metadata_word_uav(64, false));
    let uav_heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "sem_uav_heap").unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(e_uav.as_ptr(), uav_heap.cpu_base as *mut u8, 24);
    }
    let uav_src = r#"
        #include <metal_stdlib>
        using namespace metal;
        struct UavEntry {
            uint64_t gpu_va;
            texture_buffer<uint, access::read_write> tbuf;
            uint64_t meta;
        };
        kernel void write_tbuf(
            device const UavEntry* heap [[buffer(0)]],
            device uint* unused_out [[buffer(1)]]
        ) {
            heap[0].tbuf.write(uint4(0xCAFEBABEu, 0, 0, 0), 0u);
            heap[0].tbuf.write(uint4(0xDEADBEEFu, 0, 0, 0), 15u);
            heap[0].tbuf.write(uint4(0xBAD0BAD0u, 0, 0, 0), 16u);
            unused_out[0] = heap[0].tbuf.get_width();
        }
    "#;
    dispatch_compute(&q, uav_src, "write_tbuf", uav_heap.gpu_base, out.gpu_va);
    let uav_words = unsafe { std::ptr::read_unaligned(uav_buf.cpu_ptr().unwrap() as *const [u32; 16]) };
    assert_eq!(uav_words[0], 0xCAFE_BABE);
    assert_eq!(&uav_words[1..15], &[0; 14]);
    assert_eq!(uav_words[15], 0xDEAD_BEEF);
    let uav_width = unsafe { std::ptr::read_unaligned(out.cpu_ptr().unwrap() as *const u32) };
    assert_eq!(uav_width, 16, "overhanging typed UAV width must clamp to 16 elements");
}

#[test]
fn srgb_texture_srvs_decode_color_and_preserve_linear_alpha_before_mapping() {
    if !have_device() {
        return;
    }
    queue::collect_all();
    let q = Queue::new(ListType::Direct, "srgb_views").unwrap();
    let hp = |ty| HeapProperties { Type: ty, ..Default::default() };
    let upload = Resource::new_committed_default(&buf_desc(256, 0), &hp(heap_type::UPLOAD), "pixel").unwrap();
    let out = Resource::new_committed_default(&buf_desc(16, 0), &hp(heap_type::READBACK), "decoded").unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "srgb_heap").unwrap();
    unsafe { upload.cpu_ptr().unwrap().cast::<[u8; 4]>().write([8, 128, 255, 64]) };

    // The sRGB formats are legal *texture* SRVs. Exercise both branches of
    // the transfer function and route A to R so a misplaced decode is visible.
    let lo = 8.0 / (255.0 * 12.92);
    let mid = ((128.0f32 / 255.0 + 0.055) / 1.055).powf(2.4);
    let alpha = 64.0 / 255.0;
    let map = 0x1000u32 | 3 | (1 << 3) | (2 << 9); // A,G,R,B
    for (base, srgb, expected) in [
        (27, 29u32, [alpha, mid, lo, 1.0]),
        (90, 91, [alpha, mid, 1.0, lo]),
        (92, 93, [1.0, mid, 1.0, lo]),
    ] {
        let tex = Resource::new_committed_default(&tex2d_desc(1, 1, base), &hp(heap_type::DEFAULT), "srgb").unwrap();
        let fp = PlacedFootprint { offset: 0, format: base, width: 1, height: 1, depth: 1, row_pitch: 256, _pad: 0 };
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.copy_texture_region(CopyLoc::Subresource(&tex, 0), [0; 3], CopyLoc::Footprint(&upload, fp), None)
            .unwrap();
        list.close().unwrap();
        q.submit(&[&list.cb]);
        q.wait_idle();

        let mut desc = [0; 40];
        desc[..4].copy_from_slice(&srgb.to_le_bytes());
        desc[4..8].copy_from_slice(&4u32.to_le_bytes()); // TEXTURE2D
        desc[8..12].copy_from_slice(&map.to_le_bytes());
        desc[20..24].copy_from_slice(&1u32.to_le_bytes()); // MipLevels
        let entry = views::srv_entry(Some(&tex), Some(&desc)).unwrap();
        assert_ne!(entry_words(&entry)[1], 0);
        unsafe { (heap.cpu_base as *mut views::Entry).write(entry) };
        let src = r#"
            #include <metal_stdlib>
            using namespace metal;
            struct Entry { ulong va; texture2d<float, access::read> tex; ulong meta; };
            kernel void decode(device const Entry *e [[buffer(0)]], device float4 *out [[buffer(1)]]) {
                out[0] = e->tex.read(uint2(0));
            }
        "#;
        dispatch_compute(&q, src, "decode", heap.gpu_base, out.gpu_va);
        let got = unsafe { out.cpu_ptr().unwrap().cast::<[f32; 4]>().read_unaligned() };
        for (value, want) in got.into_iter().zip(expected) {
            assert!((value - want).abs() < 0.5 / 255.0, "DXGI {srgb} got {got:?}, expected {expected:?}");
        }
    }
}

#[test]
fn advertised_typed_buffer_formats_create_exact_views() {
    use d3d12_metal::format::{support, support1, support2, TABLE};

    if !have_device() {
        return;
    }
    queue::collect_all();
    // A partial trailing texel must never count toward the visible length.
    let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
    let buf =
        Resource::new_committed_default(&buf_desc(255, resource_flags::ALLOW_UNORDERED_ACCESS), &hp, "format matrix")
            .unwrap();
    for f in TABLE.iter().filter(|f| f.dxgi != 0) {
        let (s1, s2) = support(f.dxgi);
        let buffer = s1 & support1::BUFFER != 0;
        let readable = buffer && s1 & support1::SHADER_LOAD != 0;
        let writable = buffer && s1 & support1::TYPED_UNORDERED_ACCESS_VIEW != 0 && s2 & support2::UAV_TYPED_STORE != 0;
        for first in [0, 1] {
            let srv = make_buf_srv(f.dxgi, DEFAULT_MAPPING, first, u32::MAX, 0, 0);
            let uav = make_buf_uav(f.dxgi, first, u32::MAX, 0, 0);
            for (kind, supported, result) in [
                ("SRV", readable, views::srv_entry(Some(&buf), Some(&srv))),
                ("UAV", writable, views::uav_entry(Some(&buf), Some(&uav))),
            ] {
                assert_eq!(result.is_ok(), supported, "{} {kind} first={first} {result:?}", f.name);
                if let Ok(entry) = result {
                    let (codec, bytes) = SwTypedFormat::from_dxgi(f.dxgi).expect("oversize fallback");
                    assert_eq!(bytes, u64::from(f.bytes));
                    let size = (255 / bytes - first) * bytes;
                    let [va, id, meta] = entry_words(&entry);
                    assert_eq!(va, buf.gpu_va + first * bytes);
                    let expected = if id == 0 {
                        buffer_metadata_sw(size, codec, DEFAULT_SWIZZLE)
                    } else if kind == "UAV" && matches!(f.dxgi, 42 | 43) {
                        dxil_metal::runtime::buffer_metadata_word_uav(size, f.dxgi == 43)
                    } else {
                        buffer_metadata(size, 0, true)
                    };
                    assert_eq!(meta, expected, "{} {kind} first={first}", f.name);
                }
            }
        }
    }
}

#[test]
fn invalid_buffer_views_fail_cleanly_without_metal_abort() {
    if !have_device() {
        return;
    }
    queue::collect_all();
    let hp_def = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
    let buf = Resource::new_committed_default(
        &buf_desc(256, resource_flags::ALLOW_UNORDERED_ACCESS),
        &hp_def,
        "invalid_views_buf",
    )
    .unwrap();
    let tex = Resource::new_committed_default(&tex2d_desc(16, 16, 28), &hp_def, "invalid_views_tex").unwrap();

    // Includes unsupported optional formats (67, 85, 86) and texture-only
    // formats with internal software codecs (29, 65, 91). Even an empty view
    // must reject an invalid format before considering the null encoding.
    for dxgi in [0u32, 27, 29, 39, 40, 65, 67, 71, 85, 86, 91, 93, 103, u32::MAX] {
        for n in [0, 8] {
            let srv = views::srv_entry(Some(&buf), Some(&make_buf_srv(dxgi, DEFAULT_MAPPING, 0, n, 0, 0)));
            let uav = views::uav_entry(Some(&buf), Some(&make_buf_uav(dxgi, 0, n, 0, 0)));
            assert!(srv.unwrap_err().contains(&format!("({dxgi})")));
            assert!(uav.unwrap_err().contains(&format!("({dxgi})")));
        }
    }
    for dxgi in [6, 7, 8, 88] {
        let srv = views::srv_entry(Some(&buf), Some(&make_buf_srv(dxgi, DEFAULT_MAPPING, 0, 8, 0, 0))).unwrap();
        assert_eq!(entry_words(&srv)[0], buf.gpu_va);
        assert!(views::uav_entry(Some(&buf), Some(&make_buf_uav(dxgi, 0, 8, 0, 0))).is_err());
    }
    // Direct Metal cannot write BGRA texture buffers. This D3D12 device
    // implements the optional store with the software codec.
    let srv = views::srv_entry(Some(&buf), Some(&make_buf_srv(87, DEFAULT_MAPPING, 0, 8, 0, 0))).unwrap();
    assert_ne!(entry_words(&srv)[1], 0);
    let uav = views::uav_entry(Some(&buf), Some(&make_buf_uav(87, 0, 8, 0, 0))).unwrap();
    assert_eq!(
        entry_words(&uav),
        [buf.gpu_va, 0, buffer_metadata_sw(32, SwTypedFormat::B8G8R8A8Unorm, DEFAULT_SWIZZLE)]
    );

    for map in [0x1006, 0x1000 | (7 << 9), 0x2000 | DEFAULT_MAPPING] {
        for first in [0, 1] {
            assert!(views::srv_entry(Some(&buf), Some(&make_buf_srv(42, map, first, 8, 0, 0)))
                .unwrap_err()
                .contains("mapping"));
        }
    }
    for (dxgi, stride, flags) in [(39, 16, 1), (42, 0, 1), (29, 4, 0), (42, 0, 2)] {
        assert!(views::srv_entry(Some(&buf), Some(&make_buf_srv(dxgi, DEFAULT_MAPPING, 0, 8, stride, flags))).is_err());
        assert!(views::uav_entry(Some(&buf), Some(&make_buf_uav(dxgi, 0, 8, stride, flags))).is_err());
    }
    for (dxgi, stride, flags, bytes) in [(39, 0, 1, 4), (0, 16, 0, 16)] {
        let srv =
            views::srv_entry(Some(&buf), Some(&make_buf_srv(dxgi, DEFAULT_MAPPING, 1, 8, stride, flags))).unwrap();
        let uav = views::uav_entry(Some(&buf), Some(&make_buf_uav(dxgi, 1, 8, stride, flags))).unwrap();
        assert_eq!(entry_words(&srv), [buf.gpu_va + bytes, 0, 8 * bytes]);
        assert_eq!(srv, uav);
    }
    let mut no_counter = make_buf_uav(42, 0, 8, 0, 0);
    no_counter[24..32].copy_from_slice(&4096u64.to_le_bytes());
    assert!(views::uav_entry(Some(&buf), Some(&no_counter)).unwrap_err().contains("CounterOffsetInBytes"));
    assert_eq!(views::uav_entry(Some(&buf), Some(&make_buf_uav(42, 64, 8, 0, 0))).unwrap(), [0; 24]);

    // Buffer view of a texture resource must fail cleanly.
    assert!(views::srv_entry(Some(&tex), Some(&make_buf_srv(42, DEFAULT_MAPPING, 0, 8, 0, 0))).is_err());
    assert!(views::srv_entry(Some(&tex), Some(&make_buf_srv(39, DEFAULT_MAPPING, 0, 8, 0, 1))).is_err());
    assert!(views::uav_entry(Some(&tex), Some(&make_buf_uav(42, 0, 8, 0, 0))).is_err());

    // Direct low-level Resource::buffer_texture_view(_id) precondition checks must also return None
    // without triggering Metal assertions under MTL_DEBUG_LAYER=1.
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::RGBA8Unorm, 0, 0, false).is_none());
    assert!(buf.buffer_texture_view(MTLPixelFormat::RGBA8Unorm, 0, 0, false).is_none());
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::RGBA8Unorm, 0, MAX_TEXTURE_BUFFER_WIDTH + 1, false).is_none());
    assert!(buf.buffer_texture_view(MTLPixelFormat::RGBA8Unorm, 0, MAX_TEXTURE_BUFFER_WIDTH + 1, false).is_none());
    if !aligned(MTLPixelFormat::RGBA8Unorm, 4) {
        assert!(buf.buffer_texture_view_id(MTLPixelFormat::RGBA8Unorm, 4, 4, false).is_none());
        assert!(buf.buffer_texture_view(MTLPixelFormat::RGBA8Unorm, 4, 4, false).is_none());
    }
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::RGBA8Unorm, 0, 65, false).is_none()); // > 256 bytes
    assert!(buf.buffer_texture_view(MTLPixelFormat::RGBA8Unorm, 0, 65, false).is_none());
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::BC1_RGBA, 0, 4, false).is_none());
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::Depth32Float, 0, 4, false).is_none());
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::RGBA8Unorm_sRGB, 0, 4, false).is_none());
    assert!(buf.buffer_texture_view(MTLPixelFormat::BGRA8Unorm_sRGB, 0, 4, false).is_none());
    assert!(buf.buffer_texture_view_id(MTLPixelFormat::BGRA8Unorm, 0, 4, true).is_none());
    assert!(buf.buffer_texture_view(MTLPixelFormat::BGRA8Unorm, 0, 4, true).is_none());
    assert!(buf.buffer_texture_view_id_swizzled(MTLPixelFormat::RGBA8Unorm, 0, 4, true, 0x0502_0304).is_none());
    assert!(buf.buffer_texture_view_id_swizzled(MTLPixelFormat::RGBA8Unorm, 0, 4, false, 0x0604_0302).is_none());
    assert!(buf.buffer_texture_view_swizzled(MTLPixelFormat::RGBA8Unorm, 0, 4, false, 0x0504_03ff).is_none());
    // Valid baseline succeeds.
    assert!(buf.buffer_texture_view_id_swizzled(MTLPixelFormat::RGBA8Unorm, 0, 4, false, SWIZZLE_IDENTITY).is_some());
}
