//! End-to-end GPU test of `dxil_metal::air_tbuf::rewrite_metallib_typed_buffers`.
//!
//! Compiles a self-contained MSL 4.0 compute shader using the exact `IRDescriptorTableEntry`
//! layout `{ gpuVA, textureViewID, metadata }` emitted by Metal Shader Converter, rewrites the
//! compiled `.metallib` through `air_tbuf::rewrite_metallib_typed_buffers`, loads it on the
//! real Metal GPU, and verifies:
//! - Native hardware `texture_buffer_1d` fast path (`sw_format == 0`) with and without format tags.
//! - Software fallback (`sw_format != 0`) for `R32G32B32_{SINT,UINT,FLOAT}` (unsupported natively
//!   on Apple7–9), `R16_UINT`, `R32_UINT`, `R8G8B8A8_UNORM`, `R10G10B10A2_UNORM`, `R11G11B10_FLOAT`,
//!   `R16G16B16A16_FLOAT`, `R8G8B8A8_SNORM`, custom 12-bit `Shader4ComponentMapping` swizzles,
//!   out-of-bounds zero reads / dropped writes, and `get_width()`.
//!
//! These are codec tests with hand-built descriptors. In particular, the sRGB
//! codecs and RGB32 writes do not grant D3D buffer view support. See the
//! d3d12-metal gpu_buffer_views test for guest validation and the WARP comparison
//! of missing channels on out-of-range reads.
#![cfg(all(target_os = "macos", feature = "metal"))]

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

fn unique_temp_path(prefix: &str, suffix: &str) -> PathBuf {
    let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}-{}-{seq}{suffix}", std::process::id()))
}

use dxil_metal::air_tbuf::{
    rewrite_metallib_typed_buffers, rewrite_metallib_typed_buffers_info, tbuf_format_bit,
    TBUF_READ_MASK_FC_NAME, TBUF_SWIZZLE_BIT, TBUF_WRITE_MASK_FC_NAME,
};
use dxil_metal::runtime::{buffer_metadata_sw, BufferView, DescriptorTableEntry, SwTypedFormat, DEFAULT_SWIZZLE};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSString, NSURL};
use objc2_metal::*;

// Four 32-bit texels. Use the same native view for comparisons with legacy
// entries so the only difference seen by the AIR helper is the metadata.
fn native_texture(
    buf: &ProtocolObject<dyn MTLBuffer>,
    fmt: MTLPixelFormat,
) -> Retained<ProtocolObject<dyn MTLTexture>> {
    let td = unsafe {
        MTLTextureDescriptor::textureBufferDescriptorWithPixelFormat_width_resourceOptions_usage(
            fmt,
            4,
            buf.resourceOptions(),
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite | MTLTextureUsage::PixelFormatView,
        )
    };
    buf.newTextureWithDescriptor_offset_bytesPerRow(&td, 0, 16).expect("native texture buffer")
}

enum NativeTag {
    Legacy,
    Mapped(SwTypedFormat),
    WordUav(SwTypedFormat),
}

fn native_entry(
    buf: &ProtocolObject<dyn MTLBuffer>,
    tex: &ProtocolObject<dyn MTLTexture>,
    tag: NativeTag,
) -> DescriptorTableEntry {
    let mut entry = DescriptorTableEntry::buffer_view(&BufferView {
        gpu_va: buf.gpuAddress(),
        size: 16,
        texture_buffer_view_id: unsafe { std::mem::transmute::<MTLResourceID, u64>(tex.gpuResourceID()) },
        texture_view_offset_in_elements: 0,
        typed_buffer: true,
    });
    assert_ne!(entry.texture_view_id, 0);
    assert_eq!(entry.metadata, (1u64 << 63) | 16);
    // Exercise the wire layout independently of the current view encoder.
    // Bits 48–53 carry the original format and bit 54 marks an R32 word
    // UAV. Only bits 40–45 select the software path.
    entry.metadata |= match tag {
        NativeTag::Legacy => 0,
        NativeTag::Mapped(fmt) => (fmt as u64) << 48,
        NativeTag::WordUav(fmt) => ((fmt as u64) << 48) | (1 << 54),
    };
    assert_eq!((entry.metadata >> 40) & 63, 0);
    entry
}

const MSL_TEST_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct DescF {
    device uchar* va;
    texture_buffer<float, access::read_write> tbuf;
    uint64_t meta;
};
struct DescU {
    device uchar* va;
    texture_buffer<uint, access::read_write> tbuf;
    uint64_t meta;
};
struct DescS {
    device uchar* va;
    texture_buffer<int, access::read_write> tbuf;
    uint64_t meta;
};

struct Args {
    constant DescF* f;
    constant DescU* u;
    constant DescS* s;
    device float4* outF;
    device uint4* outU;
    device int4* outS;
    device uint* outW;
};

kernel void test_tbuf_all(constant Args& a [[buffer(0)]], uint gid [[thread_position_in_grid]]) {
    // Slot 0 = read source, Slot 1 = write dest
    float4 fv = a.f[0].tbuf.read(gid);
    a.outF[gid] = fv;
    a.f[1].tbuf.write(fv, gid);
    a.f[1].tbuf.fence();

    uint4 uv = a.u[0].tbuf.read(gid);
    a.outU[gid] = uv;
    a.u[1].tbuf.write(uv, gid);

    int4 sv = a.s[0].tbuf.read(gid);
    a.outS[gid] = sv;
    a.s[1].tbuf.write(sv, gid);

    if (gid == 0) {
        a.outW[0] = a.f[0].tbuf.get_width();
        a.outW[1] = a.u[0].tbuf.get_width();
        a.outW[2] = a.s[0].tbuf.get_width();
    }
}
"#;

fn compile_msl_to_metallib(src: &str) -> Option<Vec<u8>> {
    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = unique_temp_path("dxil-air-tbuf-test", "");
    std::fs::create_dir_all(&dir).ok()?;
    let _guard = DirGuard(dir.clone());
    let mf = dir.join("t.metal");
    let air = dir.join("t.air");
    let lib = dir.join("t.metallib");
    std::fs::write(&mf, src).ok()?;
    let out1 = Command::new("xcrun")
        .args(["metal", "-std=metal4.0", "-O2", "-c"])
        .arg(&mf)
        .arg("-o")
        .arg(&air)
        .output()
        .ok()?;
    if !out1.status.success() {
        let stderr = String::from_utf8_lossy(&out1.stderr);
        if stderr.contains("unable to find utility") || stderr.contains("not found") {
            return None;
        }
        panic!("xcrun metal failed:\n{stderr}");
    }
    let out2 = Command::new("xcrun")
        .args(["metallib"])
        .arg(&air)
        .arg("-o")
        .arg(&lib)
        .output()
        .ok()?;
    if !out2.status.success() {
        panic!("xcrun metallib failed:\n{}", String::from_utf8_lossy(&out2.stderr));
    }
    std::fs::read(&lib).ok()
}

#[test]
fn air_tbuf_rewriter_native_and_software_formats_execute_on_metal_gpu() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_TEST_SRC) else {
        eprintln!("skipping GPU air_tbuf test: xcrun metal unavailable");
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping GPU air_tbuf test: no Metal device");
        return;
    };

    let rewritten = rewrite_metallib_typed_buffers(&orig_metallib)
        .expect("rewrite_metallib_typed_buffers must rewrite typed-buffer metallib");

    // Load rewritten metallib on Metal and compile compute PSO.
    let tmp = unique_temp_path("dxil-air-tbuf-rw", ".metallib");
    std::fs::write(&tmp, &rewritten).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device
        .newLibraryWithURL_error(&url)
        .expect("Metal must accept rewritten MTLB metallib");
    let _ = std::fs::remove_file(&tmp);
    let empty_fcv = MTLFunctionConstantValues::new();
    let func = lib
        .newFunctionWithName_constantValues_error(&NSString::from_str("test_tbuf_all"), &empty_fcv)
        .expect("entry function with empty function constants (defaults to all formats)");
    let pso = device
        .newComputePipelineStateWithFunction_error(&func)
        .expect("Metal must compile rewritten compute PSO");

    let queue = device.newCommandQueue().expect("queue");
    let alloc_buf = |len: usize| {
        device
            .newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared)
            .expect("buffer")
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Args {
        f: u64,
        u: u64,
        s: u64,
        out_f: u64,
        out_u: u64,
        out_s: u64,
        out_w: u64,
    }

    let run_case = |f_descs: [DescriptorTableEntry; 2],
                    u_descs: [DescriptorTableEntry; 2],
                    s_descs: [DescriptorTableEntry; 2],
                    extra_res: &[&ProtocolObject<dyn MTLResource>],
                    threads: usize|
     -> (Vec<[f32; 4]>, Vec<[u32; 4]>, Vec<[i32; 4]>, [u32; 3]) {
        let bf = alloc_buf(48);
        let bu = alloc_buf(48);
        let bs = alloc_buf(48);
        unsafe {
            let pf = bf.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(f_descs[0].to_bytes().as_ptr(), pf, 24);
            std::ptr::copy_nonoverlapping(f_descs[1].to_bytes().as_ptr(), pf.add(24), 24);
            let pu = bu.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(u_descs[0].to_bytes().as_ptr(), pu, 24);
            std::ptr::copy_nonoverlapping(u_descs[1].to_bytes().as_ptr(), pu.add(24), 24);
            let ps = bs.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(s_descs[0].to_bytes().as_ptr(), ps, 24);
            std::ptr::copy_nonoverlapping(s_descs[1].to_bytes().as_ptr(), ps.add(24), 24);
        }
        let out_f = alloc_buf(threads * 16);
        let out_u = alloc_buf(threads * 16);
        let out_s = alloc_buf(threads * 16);
        let out_w = alloc_buf(16);
        let args_buf = alloc_buf(std::mem::size_of::<Args>());
        let args = Args {
            f: bf.gpuAddress(),
            u: bu.gpuAddress(),
            s: bs.gpuAddress(),
            out_f: out_f.gpuAddress(),
            out_u: out_u.gpuAddress(),
            out_s: out_s.gpuAddress(),
            out_w: out_w.gpuAddress(),
        };
        unsafe {
            std::ptr::write_unaligned(args_buf.contents().as_ptr() as *mut Args, args);
        }

        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*bf),
            ProtocolObject::from_ref(&*bu),
            ProtocolObject::from_ref(&*bs),
            ProtocolObject::from_ref(&*out_f),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
            ProtocolObject::from_ref(&*out_w),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        for &r in extra_res {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            MTLSize { width: threads, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());

        let rf = unsafe { std::slice::from_raw_parts(out_f.contents().as_ptr() as *const [f32; 4], threads).to_vec() };
        let ru = unsafe { std::slice::from_raw_parts(out_u.contents().as_ptr() as *const [u32; 4], threads).to_vec() };
        let rs = unsafe { std::slice::from_raw_parts(out_s.contents().as_ptr() as *const [i32; 4], threads).to_vec() };
        let rw = unsafe { *(out_w.contents().as_ptr() as *const [u32; 3]) };
        (rf, ru, rs, rw)
    };

    // --- Case 1: Software R32G32B32_SINT + R16_UINT + R10G10B10A2_UNORM (with OOB lane 3!) ---
    let src_s = alloc_buf(64);
    let dst_s = alloc_buf(64);
    let src_u = alloc_buf(64);
    let dst_u = alloc_buf(64);
    let src_f = alloc_buf(64);
    let dst_f = alloc_buf(64);

    // 3 elements of R32G32B32_SINT (36 bytes -> lane 3 is OOB and must return (0,0,0,0)!)
    let s_in: [[i32; 3]; 3] = [[-10, 20, -30], [100, -200, 300], [i32::MIN, 0, i32::MAX]];
    // 3 elements of R16_UINT (6 bytes -> lane 3 is OOB!)
    let u_in: [u16; 3] = [0x1234, 0xabcd, 0xffff];
    // 3 elements of R10G10B10A2_UNORM (12 bytes -> lane 3 is OOB!)
    let pack_10a2 = |r: u32, g: u32, b: u32, a: u32| r | (g << 10) | (b << 20) | (a << 30);
    let f_in: [u32; 3] = [
        pack_10a2(1023, 0, 512, 3),
        pack_10a2(0, 1023, 0, 1),
        pack_10a2(256, 768, 1023, 2),
    ];
    unsafe {
        std::ptr::copy_nonoverlapping(s_in.as_ptr() as *const u8, src_s.contents().as_ptr() as *mut u8, 36);
        std::ptr::copy_nonoverlapping(u_in.as_ptr() as *const u8, src_u.contents().as_ptr() as *mut u8, 6);
        std::ptr::copy_nonoverlapping(f_in.as_ptr() as *const u8, src_f.contents().as_ptr() as *mut u8, 12);
    }

    let sw_desc = |buf: &ProtocolObject<dyn MTLBuffer>, bytes: u64, fmt: SwTypedFormat, swz: u32| DescriptorTableEntry {
        gpu_va: buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(bytes, fmt, swz),
    };

    let (rf, ru, rs, rw) = run_case(
        [
            sw_desc(&src_f, 12, SwTypedFormat::R10G10B10A2Unorm, DEFAULT_SWIZZLE),
            sw_desc(&dst_f, 12, SwTypedFormat::R10G10B10A2Unorm, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
            sw_desc(&dst_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
            sw_desc(&dst_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        ],
        &[
            ProtocolObject::from_ref(&*src_f),
            ProtocolObject::from_ref(&*dst_f),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
        ],
        4,
    );

    // Width queries must return exact element counts (12/4=3, 6/2=3, 36/12=3).
    assert_eq!(rw, [3, 3, 3], "software get_width mismatch");

    // R32G32B32_SINT reads: (x, y, z, 1) for in-bounds, (0, 0, 0, 0) for OOB lane 3.
    assert_eq!(rs[0], [-10, 20, -30, 1]);
    assert_eq!(rs[1], [100, -200, 300, 1]);
    assert_eq!(rs[2], [i32::MIN, 0, i32::MAX, 1]);
    assert_eq!(rs[3], [0, 0, 0, 0], "OOB R32G32B32_SINT read must return 0");
    // R32G32B32_SINT write-back must roundtrip all 3 elements cleanly without touching lane 3!
    let s_written: [[i32; 3]; 4] = unsafe { *(dst_s.contents().as_ptr() as *const [[i32; 3]; 4]) };
    assert_eq!(&s_written[..3], &s_in);
    assert_eq!(s_written[3], [0, 0, 0], "OOB write must be dropped");

    // R16_UINT reads & writes: (r, 0, 0, 1) in-bounds, (0, 0, 0, 0) OOB.
    assert_eq!(ru[0], [0x1234, 0, 0, 1]);
    assert_eq!(ru[1], [0xabcd, 0, 0, 1]);
    assert_eq!(ru[2], [0xffff, 0, 0, 1]);
    assert_eq!(ru[3], [0, 0, 0, 0]);
    let u_written: [u16; 4] = unsafe { *(dst_u.contents().as_ptr() as *const [u16; 4]) };
    assert_eq!(&u_written[..3], &u_in);
    assert_eq!(u_written[3], 0);

    // R10G10B10A2_UNORM reads & writes roundtrip.
    assert!((rf[0][0] - 1.0).abs() < 1e-3 && (rf[0][2] - (512.0 / 1023.0)).abs() < 1e-3 && (rf[0][3] - 1.0).abs() < 1e-3);
    assert!((rf[1][1] - 1.0).abs() < 1e-3 && (rf[1][3] - (1.0 / 3.0)).abs() < 1e-3);
    assert_eq!(rf[3], [0.0, 0.0, 0.0, 0.0]);
    let f_written: [u32; 4] = unsafe { *(dst_f.contents().as_ptr() as *const [u32; 4]) };
    assert_eq!(&f_written[..3], &f_in);
    assert_eq!(f_written[3], 0);

    // --- Case 2: Native reads, writes, width and fence with legacy and tagged entries. ---
    let nf_src_b = alloc_buf(64);
    let nf_dst_b = alloc_buf(64);
    let nu_src_b = alloc_buf(64);
    let nu_dst_b = alloc_buf(64);
    let ns_src_b = alloc_buf(64);
    let ns_dst_b = alloc_buf(64);
    unsafe {
        std::ptr::write_unaligned(nf_src_b.contents().as_ptr() as *mut [u8; 4], [255, 128, 0, 255]);
        std::ptr::write_unaligned(nu_src_b.contents().as_ptr() as *mut u32, 0xdead_beef);
        std::ptr::write_unaligned(ns_src_b.contents().as_ptr() as *mut i32, -4242);
        for src in [&nf_src_b, &nu_src_b, &ns_src_b] {
            let p = src.contents().as_ptr().cast::<u32>();
            p.add(3).write_unaligned(0x9070_3020);
            p.add(4).write_unaligned(0xabab_abab);
        }
    }
    let tf0 = native_texture(&nf_src_b, MTLPixelFormat::RGBA8Unorm);
    let tf1 = native_texture(&nf_dst_b, MTLPixelFormat::RGBA8Unorm);
    let tu0 = native_texture(&nu_src_b, MTLPixelFormat::R32Uint);
    let tu1 = native_texture(&nu_dst_b, MTLPixelFormat::R32Uint);
    let ts0 = native_texture(&ns_src_b, MTLPixelFormat::R32Sint);
    let ts1 = native_texture(&ns_dst_b, MTLPixelFormat::R32Sint);
    let run_native = |tagged: bool| {
        let tag = |value| if tagged { value } else { NativeTag::Legacy };
        for dst in [&nf_dst_b, &nu_dst_b, &ns_dst_b] {
            unsafe { dst.contents().as_ptr().cast::<u8>().write_bytes(0xa5, 20) };
        }
        let result = run_case(
            [
                native_entry(&nf_src_b, &tf0, tag(NativeTag::Mapped(SwTypedFormat::R8G8B8A8Unorm))),
                native_entry(&nf_dst_b, &tf1, NativeTag::Legacy),
            ],
            [
                native_entry(&nu_src_b, &tu0, tag(NativeTag::Mapped(SwTypedFormat::R32Uint))),
                native_entry(&nu_dst_b, &tu1, tag(NativeTag::WordUav(SwTypedFormat::R32Uint))),
            ],
            [
                native_entry(&ns_src_b, &ts0, tag(NativeTag::Mapped(SwTypedFormat::R32Sint))),
                native_entry(&ns_dst_b, &ts1, tag(NativeTag::WordUav(SwTypedFormat::R32Sint))),
            ],
            &[
                ProtocolObject::from_ref(&*tf0),
                ProtocolObject::from_ref(&*tf1),
                ProtocolObject::from_ref(&*tu0),
                ProtocolObject::from_ref(&*tu1),
                ProtocolObject::from_ref(&*ts0),
                ProtocolObject::from_ref(&*ts1),
            ],
            5, // One thread past the view. Compare the observed read, and guard the store.
        );
        for (src, dst) in [(&nf_src_b, &nf_dst_b), (&nu_src_b, &nu_dst_b), (&ns_src_b, &ns_dst_b)] {
            let words = unsafe { dst.contents().as_ptr().cast::<[u32; 5]>().read_unaligned() };
            let expected = unsafe { src.contents().as_ptr().cast::<[u32; 4]>().read_unaligned() };
            assert_eq!(&words[..4], &expected, "native store (tagged={tagged})");
            assert_eq!(words[4], 0xa5a5_a5a5, "store escaped the native view (tagged={tagged})");
        }
        result
    };
    let legacy = run_native(false);
    assert_eq!(run_native(true), legacy, "format tags changed native AIR behavior");
    let (rf2, ru2, rs2, rw2) = legacy;
    assert_eq!(rw2, [4, 4, 4], "native get_width mismatch");
    assert!((rf2[0][0] - 1.0).abs() < 1e-3 && (rf2[0][1] - (128.0 / 255.0)).abs() < 1e-2);
    assert_eq!(ru2[0], [0xdead_beef, 0, 0, 1]);
    assert_eq!(rs2[0], [-4242, 0, 0, 1]);
    assert_eq!(ru2[3][0], 0x9070_3020);
    assert_eq!(ru2[4][0], 0);

    // --- Case 3: Custom 12-bit Shader4ComponentMapping swizzle (B, G, R, 0) on R32G32B32_FLOAT ---
    let swz_bgro = 2u32 | (1u32 << 3) | (0u32 << 6) | (4u32 << 9);
    let f3_in: [f32; 3] = [1.25, 2.5, 3.75];
    unsafe {
        std::ptr::copy_nonoverlapping(f3_in.as_ptr() as *const u8, src_f.contents().as_ptr() as *mut u8, 12);
    }
    let (rf3, _, _, rw3) = run_case(
        [
            sw_desc(&src_f, 12, SwTypedFormat::R32G32B32Float, swz_bgro),
            sw_desc(&dst_f, 12, SwTypedFormat::R32G32B32Float, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
            sw_desc(&dst_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
            sw_desc(&dst_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        ],
        &[
            ProtocolObject::from_ref(&*src_f),
            ProtocolObject::from_ref(&*dst_f),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
        ],
        4,
    );
    assert_eq!(rw3[0], 1);
    assert_eq!(rf3[0], [3.75, 2.5, 1.25, 0.0], "custom 12-bit swizzle mismatch");
    assert_eq!(rf3[1], [0.0, 0.0, 0.0, 0.0], "OOB R32G32B32_FLOAT read must return 0");

    // --- Case 4: Extended formats (R11G11B10_FLOAT, R8G8B8A8_SNORM, R8G8B8A8_UNORM_SRGB,
    //     R16G16B16A16_FLOAT, R10G10B10A2_UINT) & >2^28 element get_width() ---
    let srgb_src = alloc_buf(64);
    let snorm_dst = alloc_buf(64);
    let r11_src = alloc_buf(64);
    let r11_dst = alloc_buf(64);
    let u10_src = alloc_buf(64);
    let u10_dst = alloc_buf(64);
    unsafe {
        // R8G8B8A8_UNORM_SRGB: [0, 128, 255, 128] -> linear ~[0.0, 0.21586, 1.0, 128/255]
        std::ptr::write_unaligned(srgb_src.contents().as_ptr() as *mut [u8; 4], [0, 128, 255, 128]);
        // R11G11B10_FLOAT: 1.0 (0x3c0), 2.5 (0x410), 0.5 (0x1c0)
        let packed_r11: u32 = 0x3c0u32 | (0x410u32 << 11) | (0x1c0u32 << 22);
        std::ptr::write_unaligned(r11_src.contents().as_ptr() as *mut u32, packed_r11);
        // R10G10B10A2_UINT: (1023, 511, 255, 3)
        let packed_u10: u32 = 1023u32 | (511u32 << 10) | (255u32 << 20) | (3u32 << 30);
        std::ptr::write_unaligned(u10_src.contents().as_ptr() as *mut u32, packed_u10);
    }
    let run_srgb = |fmt, mapping, threads| {
        run_case(
            [
                sw_desc(&srgb_src, 4, fmt, mapping),
                sw_desc(&snorm_dst, 4, SwTypedFormat::R8G8B8A8Snorm, DEFAULT_SWIZZLE),
            ],
            [
                sw_desc(&u10_src, 4, SwTypedFormat::R10G10B10A2Uint, DEFAULT_SWIZZLE),
                sw_desc(&u10_dst, 4, SwTypedFormat::R10G10B10A2Uint, DEFAULT_SWIZZLE),
            ],
            [
                sw_desc(&src_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
                sw_desc(&dst_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
            ],
            &[
                ProtocolObject::from_ref(&*srgb_src),
                ProtocolObject::from_ref(&*snorm_dst),
                ProtocolObject::from_ref(&*u10_src),
                ProtocolObject::from_ref(&*u10_dst),
                ProtocolObject::from_ref(&*src_s),
                ProtocolObject::from_ref(&*dst_s),
            ],
            threads,
        )
    };
    let (rf4, ru4, _, _) = run_srgb(SwTypedFormat::R8G8B8A8UnormSrgb, DEFAULT_SWIZZLE, 1);
    assert!(rf4[0][0].abs() < 1e-4);
    assert!((rf4[0][1] - 0.215_860_5).abs() < 1e-3, "sRGB->linear mismatch: {:?}", rf4[0]);
    assert!((rf4[0][2] - 1.0).abs() < 1e-3);
    assert!((rf4[0][3] - (128.0 / 255.0)).abs() < 1e-3);
    assert_eq!(ru4[0], [1023, 511, 255, 3]);
    assert_eq!(unsafe { *(u10_dst.contents().as_ptr() as *const u32) }, 1023 | (511 << 10) | (255 << 20) | (3 << 30));

    // BGRA sRGB is another internal codec. The mapping A,G,B,R is applied
    // after channel order and color conversion. Alpha remains linear. Leave
    // a guard texel after the declared range in both source and destination.
    unsafe {
        let p = srgb_src.contents().as_ptr().cast::<[u8; 4]>();
        p.add(1).write([255; 4]);
        snorm_dst.contents().as_ptr().cast::<[u8; 4]>().add(1).write([0xa5; 4]);
    }
    let agbr = 3 | (1 << 3) | (2 << 6);
    let (bgra, _, _, widths) = run_srgb(SwTypedFormat::B8G8R8A8UnormSrgb, agbr, 2);
    assert_eq!(widths[0], 1);
    assert!((bgra[0][0] - 128.0 / 255.0).abs() < 1e-6, "linear alpha {:?}", bgra[0]);
    assert!((bgra[0][1] - 0.215_860_5).abs() < 1e-4, "decoded green {:?}", bgra[0]);
    assert_eq!(&bgra[0][2..], &[0.0, 1.0]);
    assert_eq!(bgra[1], [0.0; 4]);
    assert_eq!(unsafe { snorm_dst.contents().as_ptr().cast::<[u8; 4]>().add(1).read() }, [0xa5; 4]);

    let (rf5, _, _, _) = run_case(
        [
            sw_desc(&r11_src, 4, SwTypedFormat::R11G11B10Float, DEFAULT_SWIZZLE),
            sw_desc(&r11_dst, 4, SwTypedFormat::R11G11B10Float, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
            sw_desc(&dst_u, 6, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
            sw_desc(&dst_s, 36, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        ],
        &[
            ProtocolObject::from_ref(&*r11_src),
            ProtocolObject::from_ref(&*r11_dst),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
        ],
        1,
    );
    assert!((rf5[0][0] - 1.0).abs() < 1e-3 && (rf5[0][1] - 2.5).abs() < 1e-3 && (rf5[0][2] - 0.5).abs() < 1e-3 && (rf5[0][3] - 1.0).abs() < 1e-4);
    assert_eq!(
        unsafe { *(r11_dst.contents().as_ptr() as *const u32) },
        0x3c0u32 | (0x410u32 << 11) | (0x1c0u32 << 22),
        "R11G11B10_FLOAT roundtrip mismatch"
    );

    // Oversized > 2^28 element width query (2,145,386,496 bytes -> 1,072,693,248 R16_UINT elems,
    // 536,346,624 R32_UINT elems, 178,782,208 R32G32B32_SINT elems).
    // Only dispatch thread 0 with an in-bounds element at index 0 so backing storage is valid.
    let mega_bytes = 2_145_386_496u64;
    let (_, _, _, rw_mega) = run_case(
        [
            sw_desc(&src_f, mega_bytes, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
            sw_desc(&dst_f, 4, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_u, mega_bytes, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
            sw_desc(&dst_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        ],
        [
            sw_desc(&src_s, mega_bytes, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
            sw_desc(&dst_s, 12, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        ],
        &[
            ProtocolObject::from_ref(&*src_f),
            ProtocolObject::from_ref(&*dst_f),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
        ],
        1,
    );
    assert_eq!(rw_mega, [(mega_bytes / 4) as u32, (mega_bytes / 2) as u32, (mega_bytes / 12) as u32]);
}

const MSL_ATOMIC_TEST_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct DescU {
    device uchar* va;
    texture_buffer<uint, access::read_write> tbuf;
    uint64_t meta;
};
struct DescS {
    device uchar* va;
    texture_buffer<int, access::read_write> tbuf;
    uint64_t meta;
};
struct AtomicArgs {
    constant DescU* u;
    constant DescS* s;
    device uint* outU;
    device int* outS;
};

kernel void test_tbuf_atomics(constant AtomicArgs& a [[buffer(0)]], uint gid [[thread_position_in_grid]]) {
    if (gid != 0) return;
    // Exercise add/min/max/and/or/xor/exchange on in-bounds slot 0 and OOB slot 5.
    a.outU[0] = a.u[0].tbuf.atomic_fetch_add(0u, uint4(10u, 0, 0, 0)).x;
    a.outU[1] = a.u[0].tbuf.atomic_fetch_min(0u, uint4(5u, 0, 0, 0)).x;
    a.outU[2] = a.u[0].tbuf.atomic_fetch_max(0u, uint4(42u, 0, 0, 0)).x;
    a.outU[3] = a.u[0].tbuf.atomic_fetch_and(0u, uint4(0x0fu, 0, 0, 0)).x;
    a.outU[4] = a.u[0].tbuf.atomic_fetch_or(0u, uint4(0xf0u, 0, 0, 0)).x;
    a.outU[5] = a.u[0].tbuf.atomic_fetch_xor(0u, uint4(0xffu, 0, 0, 0)).x;
    a.outU[6] = a.u[0].tbuf.atomic_exchange(0u, uint4(777u, 0, 0, 0)).x;
    a.outU[7] = a.u[0].tbuf.atomic_fetch_add(5u, uint4(99u, 0, 0, 0)).x; // OOB -> 0

    a.outS[0] = a.s[0].tbuf.atomic_fetch_add(0u, int4(-15, 0, 0, 0)).x;
    a.outS[1] = a.s[0].tbuf.atomic_fetch_min(0u, int4(-100, 0, 0, 0)).x;
    a.outS[2] = a.s[0].tbuf.atomic_fetch_max(0u, int4(-50, 0, 0, 0)).x;
    a.outS[3] = a.s[0].tbuf.atomic_exchange(0u, int4(-1234, 0, 0, 0)).x;
    a.outS[4] = a.s[0].tbuf.atomic_fetch_add(5u, int4(7, 0, 0, 0)).x; // OOB -> 0
}
"#;

#[test]
fn air_tbuf_rewriter_atomics_execute_on_metal_gpu() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_ATOMIC_TEST_SRC) else {
        eprintln!("skipping GPU air_tbuf atomic test: xcrun metal unavailable");
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping GPU air_tbuf atomic test: no Metal device");
        return;
    };
    let rewritten = rewrite_metallib_typed_buffers(&orig_metallib)
        .expect("rewrite_metallib_typed_buffers must rewrite atomic typed-buffer metallib");
    let tmp = unique_temp_path("dxil-air-tbuf-atom", ".metallib");
    std::fs::write(&tmp, &rewritten).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device.newLibraryWithURL_error(&url).expect("Metal library");
    let _ = std::fs::remove_file(&tmp);
    let empty_fcv = MTLFunctionConstantValues::new();
    let func = lib
        .newFunctionWithName_constantValues_error(
            &NSString::from_str("test_tbuf_atomics"),
            &empty_fcv,
        )
        .expect("fn");
    let pso = device.newComputePipelineStateWithFunction_error(&func).expect("pso");
    let queue = device.newCommandQueue().expect("queue");
    let alloc_buf = |len: usize| {
        device.newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared).expect("buf")
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AtomicArgs {
        u: u64,
        s: u64,
        out_u: u64,
        out_s: u64,
    }

    let bu_data = alloc_buf(64);
    let bs_data = alloc_buf(64);
    let tu = native_texture(&bu_data, MTLPixelFormat::R32Uint);
    let ts = native_texture(&bs_data, MTLPixelFormat::R32Sint);
    let software = |buf: &ProtocolObject<dyn MTLBuffer>, format| DescriptorTableEntry {
        gpu_va: buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(16, format, DEFAULT_SWIZZLE),
    };
    let du_buf = alloc_buf(24);
    let ds_buf = alloc_buf(24);
    let out_u = alloc_buf(64);
    let out_s = alloc_buf(64);
    let args_buf = alloc_buf(std::mem::size_of::<AtomicArgs>());
    for (kind, du, ds) in [
        ("software", software(&bu_data, SwTypedFormat::R32Uint), software(&bs_data, SwTypedFormat::R32Sint)),
        (
            "native",
            native_entry(&bu_data, &tu, NativeTag::Legacy),
            native_entry(&bs_data, &ts, NativeTag::Legacy),
        ),
        (
            "tagged native",
            native_entry(&bu_data, &tu, NativeTag::WordUav(SwTypedFormat::R32Uint)),
            native_entry(&bs_data, &ts, NativeTag::WordUav(SwTypedFormat::R32Sint)),
        ),
    ] {
        unsafe {
            let u = bu_data.contents().as_ptr().cast::<u32>();
            let s = bs_data.contents().as_ptr().cast::<i32>();
            u.write_unaligned(20);
            s.write_unaligned(5);
            u.add(5).write_unaligned(0);
            s.add(5).write_unaligned(0);
            out_u.contents().as_ptr().cast::<u8>().write_bytes(0xa5, 32);
            out_s.contents().as_ptr().cast::<u8>().write_bytes(0xa5, 20);
            std::ptr::copy_nonoverlapping(du.to_bytes().as_ptr(), du_buf.contents().as_ptr() as *mut u8, 24);
            std::ptr::copy_nonoverlapping(ds.to_bytes().as_ptr(), ds_buf.contents().as_ptr() as *mut u8, 24);
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut AtomicArgs,
                AtomicArgs {
                    u: du_buf.gpuAddress(),
                    s: ds_buf.gpuAddress(),
                    out_u: out_u.gpuAddress(),
                    out_s: out_s.gpuAddress(),
                },
            );
        }
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*du_buf),
            ProtocolObject::from_ref(&*ds_buf),
            ProtocolObject::from_ref(&*bu_data),
            ProtocolObject::from_ref(&*bs_data),
            ProtocolObject::from_ref(&*tu),
            ProtocolObject::from_ref(&*ts),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            MTLSize { width: 1, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
        let ru: [u32; 8] = unsafe { *(out_u.contents().as_ptr() as *const [u32; 8]) };
        let rs: [i32; 5] = unsafe { *(out_s.contents().as_ptr() as *const [i32; 5]) };
        // 20 -> +10=30 -> min(5)=5 -> max(42)=42 -> &0xf=0xa -> |0xf0=0xfa -> ^0xff=0x05 -> xchg(777)
        assert_eq!(ru, [20, 30, 5, 42, 0x0a, 0xfa, 0x05, 0], "unsigned {kind} atomics mismatch");
        assert_eq!(unsafe { *(bu_data.contents().as_ptr() as *const u32) }, 777);
        assert_eq!(unsafe { *(bu_data.contents().as_ptr().cast::<u32>().add(5)) }, 0, "OOB atomic wrote memory");
        // 5 -> +(-15)=-10 -> min(-100)=-100 -> max(-50)=-50 -> xchg(-1234)
        assert_eq!(rs, [5, -10, -100, -50, 0], "signed {kind} atomics mismatch");
        assert_eq!(unsafe { *(bs_data.contents().as_ptr() as *const i32) }, -1234);
        assert_eq!(unsafe { *(bs_data.contents().as_ptr().cast::<i32>().add(5)) }, 0, "OOB signed atomic wrote memory");
    }
}

#[test]
fn air_tbuf_rewriter_d3d_conversion_rules_saturation_rtz_and_srgb_on_metal_gpu() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_TEST_SRC) else {
        eprintln!("skipping GPU air_tbuf D3D conversion test: xcrun metal unavailable");
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping GPU air_tbuf D3D conversion test: no Metal device");
        return;
    };
    let rewritten = rewrite_metallib_typed_buffers(&orig_metallib)
        .expect("rewrite_metallib_typed_buffers must rewrite typed-buffer metallib");
    let tmp = unique_temp_path("dxil-air-tbuf-d3d", ".metallib");
    std::fs::write(&tmp, &rewritten).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device.newLibraryWithURL_error(&url).expect("Metal library");
    let _ = std::fs::remove_file(&tmp);
    let empty_fcv = MTLFunctionConstantValues::new();
    let func = lib
        .newFunctionWithName_constantValues_error(&NSString::from_str("test_tbuf_all"), &empty_fcv)
        .expect("fn");
    let pso = device.newComputePipelineStateWithFunction_error(&func).expect("pso");
    let queue = device.newCommandQueue().expect("queue");
    let alloc_buf = |len: usize| {
        device.newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared).expect("buf")
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Args {
        f: u64,
        u: u64,
        s: u64,
        out_f: u64,
        out_u: u64,
        out_s: u64,
        out_w: u64,
    }

    let sw_desc = |buf: &ProtocolObject<dyn MTLBuffer>, bytes: u64, fmt: SwTypedFormat| DescriptorTableEntry {
        gpu_va: buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(bytes, fmt, DEFAULT_SWIZZLE),
    };

    let run = |f_descs: [DescriptorTableEntry; 2],
               u_descs: [DescriptorTableEntry; 2],
               s_descs: [DescriptorTableEntry; 2],
               res: &[&ProtocolObject<dyn MTLResource>],
               threads: usize|
     -> Vec<[f32; 4]> {
        let bf = alloc_buf(48);
        let bu = alloc_buf(48);
        let bs = alloc_buf(48);
        unsafe {
            let pf = bf.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(f_descs[0].to_bytes().as_ptr(), pf, 24);
            std::ptr::copy_nonoverlapping(f_descs[1].to_bytes().as_ptr(), pf.add(24), 24);
            let pu = bu.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(u_descs[0].to_bytes().as_ptr(), pu, 24);
            std::ptr::copy_nonoverlapping(u_descs[1].to_bytes().as_ptr(), pu.add(24), 24);
            let ps = bs.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(s_descs[0].to_bytes().as_ptr(), ps, 24);
            std::ptr::copy_nonoverlapping(s_descs[1].to_bytes().as_ptr(), ps.add(24), 24);
        }
        let out_f = alloc_buf(threads * 16);
        let out_u = alloc_buf(threads * 16);
        let out_s = alloc_buf(threads * 16);
        let out_w = alloc_buf(16);
        let args_buf = alloc_buf(std::mem::size_of::<Args>());
        unsafe {
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut Args,
                Args {
                    f: bf.gpuAddress(),
                    u: bu.gpuAddress(),
                    s: bs.gpuAddress(),
                    out_f: out_f.gpuAddress(),
                    out_u: out_u.gpuAddress(),
                    out_s: out_s.gpuAddress(),
                    out_w: out_w.gpuAddress(),
                },
            );
        }
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*bf),
            ProtocolObject::from_ref(&*bu),
            ProtocolObject::from_ref(&*bs),
            ProtocolObject::from_ref(&*out_f),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
            ProtocolObject::from_ref(&*out_w),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        for &r in res {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            MTLSize { width: threads, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
        unsafe { std::slice::from_raw_parts(out_f.contents().as_ptr() as *const [f32; 4], threads).to_vec() }
    };

    // 1) Integer UAV narrowing saturation (R16_UINT, R8_SINT, R10G10B10A2_UINT)
    //    + Half-float RTZ narrowing & finite overflow clamping (R16G16B16A16_FLOAT).
    let f32_src = alloc_buf(64);
    let f16_dst = alloc_buf(64);
    let u32_src = alloc_buf(64);
    let u16_dst = alloc_buf(64);
    let s32_src = alloc_buf(64);
    let s8_dst = alloc_buf(64);
    let f_vals: [[f32; 4]; 2] = [
        [1.0009, -1.0009, 65536.0, -1e20],
        [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 2.0f32.powi(-24)],
    ];
    let u_vals: [u32; 2] = [65536, u32::MAX];
    let s_vals: [i32; 2] = [128, -200];
    unsafe {
        std::ptr::copy_nonoverlapping(f_vals.as_ptr() as *const u8, f32_src.contents().as_ptr() as *mut u8, 32);
        std::ptr::copy_nonoverlapping(u_vals.as_ptr() as *const u8, u32_src.contents().as_ptr() as *mut u8, 8);
        std::ptr::copy_nonoverlapping(s_vals.as_ptr() as *const u8, s32_src.contents().as_ptr() as *mut u8, 8);
    }
    run(
        [
            sw_desc(&f32_src, 32, SwTypedFormat::R32G32B32A32Float),
            sw_desc(&f16_dst, 16, SwTypedFormat::R16G16B16A16Float),
        ],
        [
            sw_desc(&u32_src, 8, SwTypedFormat::R32Uint),
            sw_desc(&u16_dst, 4, SwTypedFormat::R16Uint),
        ],
        [
            sw_desc(&s32_src, 8, SwTypedFormat::R32Sint),
            sw_desc(&s8_dst, 2, SwTypedFormat::R8Sint),
        ],
        &[
            ProtocolObject::from_ref(&*f32_src),
            ProtocolObject::from_ref(&*f16_dst),
            ProtocolObject::from_ref(&*u32_src),
            ProtocolObject::from_ref(&*u16_dst),
            ProtocolObject::from_ref(&*s32_src),
            ProtocolObject::from_ref(&*s8_dst),
        ],
        2,
    );
    let f16_out: [[u16; 4]; 2] = unsafe { *(f16_dst.contents().as_ptr() as *const [[u16; 4]; 2]) };
    assert_eq!(f16_out[0], [0x3c00, 0xbc00, 0x7bff, 0xfbff], "f16 RTZ & finite overflow mismatch");
    assert_eq!(f16_out[1][0], 0x7c00, "+Inf must stay +Inf");
    assert_eq!(f16_out[1][1], 0xfc00, "-Inf must stay -Inf");
    assert_eq!(f16_out[1][2] & 0x7c00, 0x7c00);
    assert_ne!(f16_out[1][2] & 0x03ff, 0, "NaN must remain NaN");
    assert_eq!(f16_out[1][3], 0x0001, "2^-24 subnormal must encode to 0x0001");

    let u16_out: [u16; 2] = unsafe { *(u16_dst.contents().as_ptr() as *const [u16; 2]) };
    assert_eq!(u16_out, [65535, 65535], "R16_UINT store must saturate to 65535");
    let s8_out: [i8; 2] = unsafe { *(s8_dst.contents().as_ptr() as *const [i8; 2]) };
    assert_eq!(s8_out, [127, -128], "R8_SINT store must saturate to [-128, 127]");

    // 2) R11G11B10_FLOAT RTZ narrowing & finite overflow + R10G10B10A2_UINT saturation
    //    + R16_SINT saturation.
    let r11_dst = alloc_buf(64);
    let u32x4_src = alloc_buf(64);
    let u10a2_dst = alloc_buf(64);
    let s16_dst = alloc_buf(64);
    let f_r11_vals: [[f32; 4]; 2] = [
        [1.015, 65536.0, 65536.0, 1.0],
        [f32::INFINITY, -5.0, f32::NAN, 1.0],
    ];
    let u_10a2_vals: [[u32; 4]; 1] = [[2000, 1024, 500, 7]];
    let s_16_vals: [i32; 2] = [40000, -40000];
    unsafe {
        std::ptr::copy_nonoverlapping(f_r11_vals.as_ptr() as *const u8, f32_src.contents().as_ptr() as *mut u8, 32);
        std::ptr::copy_nonoverlapping(u_10a2_vals.as_ptr() as *const u8, u32x4_src.contents().as_ptr() as *mut u8, 16);
        std::ptr::copy_nonoverlapping(s_16_vals.as_ptr() as *const u8, s32_src.contents().as_ptr() as *mut u8, 8);
    }
    run(
        [
            sw_desc(&f32_src, 32, SwTypedFormat::R32G32B32A32Float),
            sw_desc(&r11_dst, 8, SwTypedFormat::R11G11B10Float),
        ],
        [
            sw_desc(&u32x4_src, 16, SwTypedFormat::R32G32B32A32Uint),
            sw_desc(&u10a2_dst, 4, SwTypedFormat::R10G10B10A2Uint),
        ],
        [
            sw_desc(&s32_src, 8, SwTypedFormat::R32Sint),
            sw_desc(&s16_dst, 4, SwTypedFormat::R16Sint),
        ],
        &[
            ProtocolObject::from_ref(&*f32_src),
            ProtocolObject::from_ref(&*r11_dst),
            ProtocolObject::from_ref(&*u32x4_src),
            ProtocolObject::from_ref(&*u10a2_dst),
            ProtocolObject::from_ref(&*s32_src),
            ProtocolObject::from_ref(&*s16_dst),
        ],
        2,
    );
    let r11_out: [u32; 2] = unsafe { *(r11_dst.contents().as_ptr() as *const [u32; 2]) };
    assert_eq!(
        r11_out[0],
        0x3c0u32 | (0x7bfu32 << 11) | (0x3dfu32 << 22),
        "R11G11B10_FLOAT RTZ & finite overflow mismatch"
    );
    assert_eq!(
        r11_out[1],
        0x7c0u32 | (0x000u32 << 11) | (0x3f0u32 << 22),
        "R11G11B10_FLOAT +Inf/neg/NaN mismatch"
    );
    let u10a2_out: u32 = unsafe { *(u10a2_dst.contents().as_ptr() as *const u32) };
    assert_eq!(
        u10a2_out,
        1023u32 | (1023u32 << 10) | (500u32 << 20) | (3u32 << 30),
        "R10G10B10A2_UINT store must saturate each channel"
    );
    let s16_out: [i16; 2] = unsafe { *(s16_dst.contents().as_ptr() as *const [i16; 2]) };
    assert_eq!(s16_out, [32767, -32768], "R16_SINT store must saturate to [-32768, 32767]");

    // 3) Exhaustive 256-entry R8G8B8A8_UNORM_SRGB accuracy & exact endpoints (`0 -> 0.0`, `255 -> 1.0`).
    let srgb_all = alloc_buf(256 * 4);
    let srgb_dummy_dst = alloc_buf(256 * 4);
    let dummy_u = alloc_buf(16);
    let dummy_s = alloc_buf(16);
    unsafe {
        let p = srgb_all.contents().as_ptr() as *mut u8;
        for i in 0..256usize {
            *p.add(i * 4) = i as u8;
            *p.add(i * 4 + 1) = (255 - i) as u8;
            *p.add(i * 4 + 2) = i as u8;
            *p.add(i * 4 + 3) = i as u8;
        }
    }
    let srgb_out = run(
        [
            sw_desc(&srgb_all, 256 * 4, SwTypedFormat::R8G8B8A8UnormSrgb),
            sw_desc(&srgb_dummy_dst, 4, SwTypedFormat::R8G8B8A8Unorm),
        ],
        [
            sw_desc(&dummy_u, 4, SwTypedFormat::R32Uint),
            sw_desc(&dummy_u, 4, SwTypedFormat::R32Uint),
        ],
        [
            sw_desc(&dummy_s, 4, SwTypedFormat::R32Sint),
            sw_desc(&dummy_s, 4, SwTypedFormat::R32Sint),
        ],
        &[
            ProtocolObject::from_ref(&*srgb_all),
            ProtocolObject::from_ref(&*srgb_dummy_dst),
            ProtocolObject::from_ref(&*dummy_u),
            ProtocolObject::from_ref(&*dummy_s),
        ],
        256,
    );
    assert_eq!(srgb_out[0][0].to_bits(), 0.0f32.to_bits(), "sRGB byte 0 must be exact 0.0");
    assert_eq!(srgb_out[255][0].to_bits(), 1.0f32.to_bits(), "sRGB byte 255 must be exact 1.0");
    let lin_to_srgb_exact = |y: f64| -> f64 {
        if y <= 0.0031308 {
            y * 12.92
        } else {
            1.055 * y.powf(1.0 / 2.4) - 0.055
        }
    };
    let mut max_inv_err = 0.0f64;
    for (i, v) in srgb_out.iter().enumerate() {
        let inv = lin_to_srgb_exact((v[0] as f64).max(0.0)) * 255.0;
        let err = (inv - i as f64).abs();
        if err > max_inv_err {
            max_inv_err = err;
        }
        assert!(
            err < 0.5,
            "sRGB byte {i} linear={} -> inverse sRGB {inv:.4} exceeds D3D 0.5 tolerance (err={err:.4})",
            v[0]
        );
    }
    assert!(max_inv_err < 0.05, "expected max inverse-sRGB error < 0.05, got {max_inv_err:.5}");
}

#[test]
fn air_tbuf_rewriter_emits_expected_helper_attributes() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_TEST_SRC) else {
        eprintln!("skipping air_tbuf attribute test: xcrun metal unavailable");
        return;
    };
    let rewritten = rewrite_metallib_typed_buffers(&orig_metallib)
        .expect("rewrite_metallib_typed_buffers must rewrite typed-buffer metallib");

    // Extract embedded AIR bitcode payload from the single-entry MTLB container.
    assert!(rewritten.len() >= 88 && &rewritten[0..4] == b"MTLB");
    let bc_off = u64::from_le_bytes(rewritten[72..80].try_into().unwrap()) as usize;
    let bc_sz = u64::from_le_bytes(rewritten[80..88].try_into().unwrap()) as usize;
    let bc = &rewritten[bc_off..bc_off + bc_sz];
    assert!(
        &bc[0..4] == b"BC\xc0\xde" || &bc[0..4] == &[0xde, 0xc0, 0x17, 0x0b],
        "expected LLVM bitcode or wrapper magic inside MTLB, got {:02x?}",
        &bc[0..4]
    );

    let tmp_bc = unique_temp_path("dxil-air-tbuf-attrs", ".air");
    std::fs::write(&tmp_bc, bc).expect("write extracted AIR bitcode");
    let air_opt_path = Command::new("xcrun")
        .args(["-f", "metal"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            let cand = p.parent()?.join("air-opt");
            cand.exists().then_some(cand)
        });
    let dis = if let Some(air_opt) = air_opt_path {
        Command::new(air_opt).args(["-S", "-o", "-"]).arg(&tmp_bc).output()
    } else {
        Command::new("xcrun").args(["metal-dis", "-o", "-"]).arg(&tmp_bc).output()
    };
    let _ = std::fs::remove_file(&tmp_bc);
    let out = match dis {
        Ok(o) => o,
        Err(_) => {
            eprintln!("skipping air_tbuf attribute test: xcrun metal-dis unavailable");
            return;
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("unable to find utility") || stderr.contains("not found") {
            eprintln!("skipping air_tbuf attribute test: xcrun metal-dis unavailable");
            return;
        }
        panic!("xcrun metal-dis failed:\n{stderr}");
    }
    let ir = String::from_utf8_lossy(&out.stdout);

    // Collect `attributes #N = { ... }` definitions.
    let mut attr_groups: std::collections::HashMap<String, Vec<String>> = Default::default();
    for line in ir.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("attributes #") {
            if let Some((num, body)) = rest.split_once(" = {") {
                if let Some(inner) = body.strip_suffix('}') {
                    let tokens = inner.split_whitespace().map(|s| s.to_string()).collect();
                    attr_groups.insert(format!("#{num}"), tokens);
                }
            }
        }
    }

    let mut slow_read = 0usize;
    let mut slow_write = 0usize;
    let mut fast_read = 0usize;
    let mut fast_write = 0usize;

    for line in ir.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("define ") || !trimmed.contains("@__port_tbuf_") {
            continue;
        }
        let name_start = trimmed.find("@__port_tbuf_").unwrap() + 1;
        let name_end = trimmed[name_start..].find('(').unwrap() + name_start;
        let fn_name = &trimmed[name_start..name_end];
        let hash_pos = trimmed
            .rfind('#')
            .unwrap_or_else(|| panic!("helper {fn_name} missing attribute group: {trimmed}"));
        let group_id = trimmed[hash_pos..].split_whitespace().next().unwrap();
        let attrs = attr_groups
            .get(group_id)
            .unwrap_or_else(|| panic!("missing attributes definition for {group_id} on {fn_name}"));
        let has = |a: &str| attrs.iter().any(|t| t == a);

        if fn_name.starts_with("__port_tbuf_read_") && fn_name.ends_with("_slow") {
            slow_read += 1;
            assert!(has("cold") && has("noinline") && has("nounwind") && has("readonly") && has("willreturn"),
                "{fn_name} expected cold+noinline+nounwind+readonly+willreturn, got {attrs:?}");
            assert!(!has("alwaysinline"), "{fn_name} must not be alwaysinline: {attrs:?}");
        } else if fn_name.starts_with("__port_tbuf_write_") && fn_name.ends_with("_slow") {
            slow_write += 1;
            assert!(has("cold") && has("noinline") && has("nounwind") && has("willreturn"),
                "{fn_name} expected cold+noinline+nounwind+willreturn, got {attrs:?}");
            assert!(!has("readonly") && !has("alwaysinline"),
                "{fn_name} must not be readonly or alwaysinline: {attrs:?}");
        } else if fn_name.starts_with("__port_tbuf_read_") || fn_name.starts_with("__port_tbuf_width") {
            fast_read += 1;
            assert!(has("alwaysinline") && has("nounwind") && has("readonly") && has("willreturn"),
                "{fn_name} expected alwaysinline+nounwind+readonly+willreturn, got {attrs:?}");
            assert!(!has("cold") && !has("noinline"), "{fn_name} must not be cold/noinline: {attrs:?}");
        } else if fn_name.starts_with("__port_tbuf_write_") || fn_name.starts_with("__port_tbuf_fence") {
            fast_write += 1;
            assert!(has("alwaysinline") && has("nounwind") && has("willreturn"),
                "{fn_name} expected alwaysinline+nounwind+willreturn, got {attrs:?}");
            assert!(!has("readonly") && !has("cold") && !has("noinline"),
                "{fn_name} must not be readonly/cold/noinline: {attrs:?}");
        } else {
            panic!("unexpected helper function name: {fn_name}");
        }
    }

    assert_eq!(slow_read, 2, "expected read_f32_slow + read_int_slow");
    assert_eq!(slow_write, 2, "expected write_f32_slow + write_int_slow");
    assert!(fast_read >= 4, "expected read + get_width wrappers, got {fast_read}");
    assert!(fast_write >= 4, "expected write + fence wrappers, got {fast_write}");
}

#[test]
fn air_tbuf_function_constant_specialization_prunes_dead_formats_on_gpu() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_TEST_SRC) else {
        eprintln!("skipping GPU air_tbuf specialization test: xcrun metal unavailable");
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        eprintln!("skipping GPU air_tbuf specialization test: no Metal device");
        return;
    };

    let rw = rewrite_metallib_typed_buffers_info(&orig_metallib)
        .expect("rewrite_metallib_typed_buffers_info must succeed");
    assert!(rw.has_read_mask_fc, "MSL_TEST_SRC reads typed buffers so read FC must be present");
    assert!(rw.has_write_mask_fc, "MSL_TEST_SRC writes typed buffers so write FC must be present");

    let tmp = unique_temp_path("dxil-air-tbuf-spec", ".metallib");
    std::fs::write(&tmp, &rw.metallib).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device.newLibraryWithURL_error(&url).expect("Metal library");
    let _ = std::fs::remove_file(&tmp);

    let compile_with_masks = |read_mask: u64, write_mask: u64| -> (objc2::rc::Retained<ProtocolObject<dyn MTLComputePipelineState>>, u64) {
        let fcv = MTLFunctionConstantValues::new();
        unsafe {
            fcv.setConstantValue_type_withName(
                std::ptr::NonNull::new(&read_mask as *const u64 as *mut std::ffi::c_void).unwrap(),
                MTLDataType::ULong,
                &NSString::from_str(TBUF_READ_MASK_FC_NAME),
            );
            fcv.setConstantValue_type_withName(
                std::ptr::NonNull::new(&write_mask as *const u64 as *mut std::ffi::c_void).unwrap(),
                MTLDataType::ULong,
                &NSString::from_str(TBUF_WRITE_MASK_FC_NAME),
            );
        }
        let func = lib
            .newFunctionWithName_constantValues_error(&NSString::from_str("test_tbuf_all"), &fcv)
            .expect("specialized function");
        let desc = MTLComputePipelineDescriptor::new();
        desc.setComputeFunction(Some(&func));
        let pso = device
            .newComputePipelineStateWithDescriptor_options_reflection_error(
                &desc,
                MTLPipelineOption::None,
                None,
            )
            .expect("specialized compute PSO");
        let ba_desc = MTLBinaryArchiveDescriptor::new();
        let ba = device.newBinaryArchiveWithDescriptor_error(&ba_desc).expect("binary archive");
        ba.addComputePipelineFunctionsWithDescriptor_error(&desc).expect("add to binary archive");
        let bin_path = unique_temp_path("dxil-air-tbuf-spec-bin", ".bin");
        let bin_url = NSURL::fileURLWithPath(&NSString::from_str(bin_path.to_str().unwrap()));
        ba.serializeToURL_error(&bin_url).expect("serialize archive");
        let bin_sz = std::fs::metadata(&bin_path).expect("archive size").len();
        let _ = std::fs::remove_file(&bin_path);
        (pso, bin_sz)
    };

    let (_pso_all, sz_all) = compile_with_masks(u64::MAX, u64::MAX);
    let (pso_zero, sz_zero) = compile_with_masks(0, 0);
    let subset_r = tbuf_format_bit(SwTypedFormat::R10G10B10A2Unorm)
        | tbuf_format_bit(SwTypedFormat::R32Uint)
        | tbuf_format_bit(SwTypedFormat::R32G32B32Sint);
    let subset_w = tbuf_format_bit(SwTypedFormat::R16Uint);
    let (pso_subset, sz_subset) = compile_with_masks(subset_r, subset_w);

    eprintln!(
        "air_tbuf binary archive sizes: all={sz_all}B subset={sz_subset}B zero={sz_zero}B"
    );
    assert!(
        sz_zero < sz_all,
        "mask=0 must prune dead software fallback code (zero={sz_zero}B vs all={sz_all}B)"
    );
    assert!(
        sz_subset < sz_all,
        "subset mask must prune inactive formats and swizzle (subset={sz_subset}B vs all={sz_all}B)"
    );

    // Execute both `pso_zero` (native hardware fast path) and `pso_subset` (active subset formats)
    // on the real GPU and verify bit-exact readback.
    let queue = device.newCommandQueue().expect("queue");
    let alloc_buf = |len: usize| {
        device
            .newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared)
            .expect("buf")
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Args {
        f: u64,
        u: u64,
        s: u64,
        out_f: u64,
        out_u: u64,
        out_s: u64,
        out_w: u64,
    }

    let run = |pso: &ProtocolObject<dyn MTLComputePipelineState>,
               f_descs: [DescriptorTableEntry; 2],
               u_descs: [DescriptorTableEntry; 2],
               s_descs: [DescriptorTableEntry; 2],
               extra: &[&ProtocolObject<dyn MTLResource>]|
     -> ([f32; 4], [u32; 4], [i32; 4], [u32; 3]) {
        let bf = alloc_buf(48);
        let bu = alloc_buf(48);
        let bs = alloc_buf(48);
        unsafe {
            let pf = bf.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(f_descs[0].to_bytes().as_ptr(), pf, 24);
            std::ptr::copy_nonoverlapping(f_descs[1].to_bytes().as_ptr(), pf.add(24), 24);
            let pu = bu.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(u_descs[0].to_bytes().as_ptr(), pu, 24);
            std::ptr::copy_nonoverlapping(u_descs[1].to_bytes().as_ptr(), pu.add(24), 24);
            let ps = bs.contents().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(s_descs[0].to_bytes().as_ptr(), ps, 24);
            std::ptr::copy_nonoverlapping(s_descs[1].to_bytes().as_ptr(), ps.add(24), 24);
        }
        let out_f = alloc_buf(16);
        let out_u = alloc_buf(16);
        let out_s = alloc_buf(16);
        let out_w = alloc_buf(16);
        let args_buf = alloc_buf(std::mem::size_of::<Args>());
        unsafe {
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut Args,
                Args {
                    f: bf.gpuAddress(),
                    u: bu.gpuAddress(),
                    s: bs.gpuAddress(),
                    out_f: out_f.gpuAddress(),
                    out_u: out_u.gpuAddress(),
                    out_s: out_s.gpuAddress(),
                    out_w: out_w.gpuAddress(),
                },
            );
        }
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(pso);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*bf),
            ProtocolObject::from_ref(&*bu),
            ProtocolObject::from_ref(&*bs),
            ProtocolObject::from_ref(&*out_f),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
            ProtocolObject::from_ref(&*out_w),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        for &r in extra {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            MTLSize { width: 1, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
        unsafe {
            (
                *(out_f.contents().as_ptr() as *const [f32; 4]),
                *(out_u.contents().as_ptr() as *const [u32; 4]),
                *(out_s.contents().as_ptr() as *const [i32; 4]),
                *(out_w.contents().as_ptr() as *const [u32; 3]),
            )
        }
    };

    // 1) `pso_zero` on native hardware texture buffers (all sw paths DCE'd).
    let mk_native_tb = |fmt: MTLPixelFormat, bytes: usize, width: usize| {
        let buf = alloc_buf(bytes);
        let td = MTLTextureDescriptor::new();
        td.setTextureType(MTLTextureType::TypeTextureBuffer);
        td.setPixelFormat(fmt);
        unsafe { td.setWidth(width) };
        td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        td.setStorageMode(MTLStorageMode::Shared);
        let tex = buf
            .newTextureWithDescriptor_offset_bytesPerRow(&td, 0, bytes)
            .expect("native texture buffer");
        let desc = DescriptorTableEntry::buffer_view(&BufferView {
            gpu_va: buf.gpuAddress(),
            size: bytes as u64,
            texture_buffer_view_id: unsafe {
                std::mem::transmute::<MTLResourceID, u64>(tex.gpuResourceID())
            },
            texture_view_offset_in_elements: 0,
            typed_buffer: true,
        });
        (buf, tex, desc)
    };
    let (nf_s_buf, nf_s_tex, nf_s_d) = mk_native_tb(MTLPixelFormat::RGBA32Float, 64, 4);
    let (nf_d_buf, nf_d_tex, nf_d_d) = mk_native_tb(MTLPixelFormat::RGBA32Float, 64, 4);
    let (nu_s_buf, nu_s_tex, nu_s_d) = mk_native_tb(MTLPixelFormat::R32Uint, 64, 16);
    let (nu_d_buf, nu_d_tex, nu_d_d) = mk_native_tb(MTLPixelFormat::R32Uint, 64, 16);
    let (ns_s_buf, ns_s_tex, ns_s_d) = mk_native_tb(MTLPixelFormat::R32Sint, 64, 16);
    let (ns_d_buf, ns_d_tex, ns_d_d) = mk_native_tb(MTLPixelFormat::R32Sint, 64, 16);
    unsafe {
        std::ptr::write_unaligned(nf_s_buf.contents().as_ptr() as *mut [f32; 4], [1.5, -2.5, 3.25, 4.0]);
        std::ptr::write_unaligned(nu_s_buf.contents().as_ptr() as *mut u32, 0x1234_5678);
        std::ptr::write_unaligned(ns_s_buf.contents().as_ptr() as *mut i32, -9876);
    }
    let (rf, ru, rs, rw_w) = run(
        &pso_zero,
        [nf_s_d, nf_d_d],
        [nu_s_d, nu_d_d],
        [ns_s_d, ns_d_d],
        &[
            ProtocolObject::from_ref(&*nf_s_buf),
            ProtocolObject::from_ref(&*nf_s_tex),
            ProtocolObject::from_ref(&*nf_d_buf),
            ProtocolObject::from_ref(&*nf_d_tex),
            ProtocolObject::from_ref(&*nu_s_buf),
            ProtocolObject::from_ref(&*nu_s_tex),
            ProtocolObject::from_ref(&*nu_d_buf),
            ProtocolObject::from_ref(&*nu_d_tex),
            ProtocolObject::from_ref(&*ns_s_buf),
            ProtocolObject::from_ref(&*ns_s_tex),
            ProtocolObject::from_ref(&*ns_d_buf),
            ProtocolObject::from_ref(&*ns_d_tex),
        ],
    );
    assert_eq!(rf, [1.5, -2.5, 3.25, 4.0]);
    assert_eq!(ru[0], 0x1234_5678);
    assert_eq!(rs[0], -9876);
    assert_eq!(rw_w, [4, 16, 16]);

    // 2) `pso_subset` on active software subset (`R10G10B10A2Unorm`, `R32Uint -> R16Uint`, `R32G32B32Sint`).
    let sf_buf = alloc_buf(64);
    let su_buf = alloc_buf(64);
    let su_dst = alloc_buf(64);
    let ss_buf = alloc_buf(64);
    let ss_dst = alloc_buf(64);
    let sf_dst = alloc_buf(64);
    let packed_10a2: u32 = 1023 | (512 << 10) | (0 << 20) | (3 << 30);
    unsafe {
        std::ptr::write_unaligned(sf_buf.contents().as_ptr() as *mut u32, packed_10a2);
        std::ptr::write_unaligned(su_buf.contents().as_ptr() as *mut u32, 70000);
        std::ptr::write_unaligned(ss_buf.contents().as_ptr() as *mut [i32; 3], [-11, 22, -33]);
    }
    let sw = |buf: &ProtocolObject<dyn MTLBuffer>, bytes: u64, fmt: SwTypedFormat| DescriptorTableEntry {
        gpu_va: buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(bytes, fmt, DEFAULT_SWIZZLE),
    };
    let (rf, ru, rs, rw_w) = run(
        &pso_subset,
        [
            sw(&sf_buf, 16, SwTypedFormat::R10G10B10A2Unorm),
            sw(&sf_dst, 16, SwTypedFormat::R10G10B10A2Unorm), // not in subset_w -> skipped cleanly
        ],
        [
            sw(&su_buf, 16, SwTypedFormat::R32Uint),
            sw(&su_dst, 8, SwTypedFormat::R16Uint),
        ],
        [
            sw(&ss_buf, 24, SwTypedFormat::R32G32B32Sint),
            sw(&ss_dst, 24, SwTypedFormat::R32G32B32Sint),
        ],
        &[
            ProtocolObject::from_ref(&*sf_buf),
            ProtocolObject::from_ref(&*sf_dst),
            ProtocolObject::from_ref(&*su_buf),
            ProtocolObject::from_ref(&*su_dst),
            ProtocolObject::from_ref(&*ss_buf),
            ProtocolObject::from_ref(&*ss_dst),
        ],
    );
    assert!((rf[0] - 1.0).abs() < 1e-4 && (rf[1] - 512.0 / 1023.0).abs() < 1e-4 && rf[2] == 0.0 && (rf[3] - 1.0).abs() < 1e-4);
    assert_eq!(ru, [70000, 0, 0, 1]);
    assert_eq!(unsafe { *(su_dst.contents().as_ptr() as *const u16) }, 65535);
    assert_eq!(rs, [-11, 22, -33, 1]);
    assert_eq!(rw_w, [4, 4, 2]);

    // 3) Verify swizzle works when TBUF_SWIZZLE_BIT is set.
    let (pso_swz, _) = compile_with_masks(subset_r | TBUF_SWIZZLE_BIT, 0);
    // Custom swizzle: (B, G, R, 0) = (2) | (1<<3) | (0<<6) | (4<<9)
    let swz_bgr0: u32 = 2 | (1 << 3) | (0 << 6) | (4 << 9);
    let sw_swz_f = DescriptorTableEntry {
        gpu_va: sf_buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(16, SwTypedFormat::R10G10B10A2Unorm, swz_bgr0),
    };
    let (rf_swz, _, _, _) = run(
        &pso_swz,
        [sw_swz_f, nf_d_d],
        [nu_s_d, nu_d_d],
        [ns_s_d, ns_d_d],
        &[
            ProtocolObject::from_ref(&*sf_buf),
            ProtocolObject::from_ref(&*nf_d_buf),
            ProtocolObject::from_ref(&*nf_d_tex),
            ProtocolObject::from_ref(&*nu_s_buf),
            ProtocolObject::from_ref(&*nu_s_tex),
            ProtocolObject::from_ref(&*nu_d_buf),
            ProtocolObject::from_ref(&*nu_d_tex),
            ProtocolObject::from_ref(&*ns_s_buf),
            ProtocolObject::from_ref(&*ns_s_tex),
            ProtocolObject::from_ref(&*ns_d_buf),
            ProtocolObject::from_ref(&*ns_d_tex),
        ],
    );
    assert!(
        rf_swz[0] == 0.0 && (rf_swz[1] - 512.0 / 1023.0).abs() < 1e-4 && (rf_swz[2] - 1.0).abs() < 1e-4 && rf_swz[3] == 0.0,
        "swizzled R10G10B10A2Unorm mismatch: {rf_swz:?}"
    );
}

#[test]
fn air_tbuf_merges_with_existing_function_constants_on_metal_gpu() {
    const MSL_WITH_EXISTING_FC: &str = r#"
#include <metal_stdlib>
using namespace metal;
constant bool user_add_ten [[function_constant(0)]];
struct DescU {
    device uchar* va;
    texture_buffer<uint, access::read> tbuf;
    uint64_t meta;
};
struct Args {
    constant DescU* u;
    device uint4* outU;
};
kernel void test_existing_fc(constant Args& a [[buffer(0)]], uint gid [[thread_position_in_grid]]) {
    uint4 v = a.u[0].tbuf.read(gid);
    if (user_add_ten) {
        v.x += 10u;
    }
    a.outU[gid] = v;
}
"#;
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_WITH_EXISTING_FC) else {
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        return;
    };
    let rw = rewrite_metallib_typed_buffers_info(&orig_metallib)
        .expect("must rewrite metallib that already declares function constants");
    assert!(rw.has_read_mask_fc);
    assert!(!rw.has_write_mask_fc);

    let tmp = unique_temp_path("dxil-air-tbuf-merge-fc", ".metallib");
    std::fs::write(&tmp, &rw.metallib).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device.newLibraryWithURL_error(&url).expect("Metal library with merged FCs");
    let _ = std::fs::remove_file(&tmp);

    let add_ten: bool = true;
    let read_mask: u64 = tbuf_format_bit(SwTypedFormat::R16Uint);
    let fcv = MTLFunctionConstantValues::new();
    unsafe {
        fcv.setConstantValue_type_withName(
            std::ptr::NonNull::new(&add_ten as *const bool as *mut std::ffi::c_void).unwrap(),
            MTLDataType::Bool,
            &NSString::from_str("user_add_ten"),
        );
        fcv.setConstantValue_type_withName(
            std::ptr::NonNull::new(&read_mask as *const u64 as *mut std::ffi::c_void).unwrap(),
            MTLDataType::ULong,
            &NSString::from_str(TBUF_READ_MASK_FC_NAME),
        );
    }
    let func = lib
        .newFunctionWithName_constantValues_error(&NSString::from_str("test_existing_fc"), &fcv)
        .expect("specialized merged-FC function");
    let pso = device.newComputePipelineStateWithFunction_error(&func).expect("pso");

    let queue = device.newCommandQueue().unwrap();
    let alloc_buf = |len: usize| {
        device
            .newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared)
            .unwrap()
    };
    let src = alloc_buf(16);
    let desc_buf = alloc_buf(24);
    let out_buf = alloc_buf(16);
    let args_buf = alloc_buf(16);
    #[repr(C)]
    struct Args {
        u: u64,
        out_u: u64,
    }
    let sw = DescriptorTableEntry {
        gpu_va: src.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(4, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
    };
    unsafe {
        std::ptr::write_unaligned(src.contents().as_ptr() as *mut u16, 32u16);
        std::ptr::copy_nonoverlapping(sw.to_bytes().as_ptr(), desc_buf.contents().as_ptr() as *mut u8, 24);
        std::ptr::write_unaligned(
            args_buf.contents().as_ptr() as *mut Args,
            Args { u: desc_buf.gpuAddress(), out_u: out_buf.gpuAddress() },
        );
    }
    let cb = queue.commandBuffer().unwrap();
    let enc = cb.computeCommandEncoder().unwrap();
    enc.setComputePipelineState(&pso);
    unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
    for r in [
        ProtocolObject::from_ref(&*src),
        ProtocolObject::from_ref(&*desc_buf),
        ProtocolObject::from_ref(&*out_buf),
    ] {
        enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
    }
    enc.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize { width: 1, height: 1, depth: 1 },
        MTLSize { width: 1, height: 1, depth: 1 },
    );
    enc.endEncoding();
    cb.commit();
    cb.waitUntilCompleted();
    assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
    let out: [u32; 4] = unsafe { *(out_buf.contents().as_ptr() as *const [u32; 4]) };
    assert_eq!(out, [42, 0, 0, 1], "existing FC + injected air_tbuf FC must both evaluate cleanly");
}

#[test]
fn air_tbuf_inline_hot_formats_oob_and_custom_swizzle_on_metal_gpu() {
    let Some(orig_metallib) = compile_msl_to_metallib(MSL_TEST_SRC) else {
        return;
    };
    let Some(device) = MTLCreateSystemDefaultDevice() else {
        return;
    };
    let rewritten = rewrite_metallib_typed_buffers(&orig_metallib)
        .expect("air_tbuf rewriter must handle hot-format inline paths");

    let tmp = unique_temp_path("dxil-air-tbuf-hot", ".metallib");
    std::fs::write(&tmp, &rewritten).expect("write rewritten metallib");
    let url = NSURL::fileURLWithPath(&NSString::from_str(tmp.to_str().unwrap()));
    let lib = device.newLibraryWithURL_error(&url).expect("Metal library");
    let _ = std::fs::remove_file(&tmp);

    let empty_fcv = MTLFunctionConstantValues::new();
    let func = lib
        .newFunctionWithName_constantValues_error(&NSString::from_str("test_tbuf_all"), &empty_fcv)
        .expect("test_tbuf_all");
    let pso = device.newComputePipelineStateWithFunction_error(&func).expect("pso");
    let queue = device.newCommandQueue().unwrap();
    let alloc_buf = |len: usize| {
        device
            .newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared)
            .unwrap()
    };

    // Allocate 2 elements for each buffer, but advertise only 1 element (`byte_size = 4` / `2`)
    // in metadata so gid=0 exercises the in-bounds inline hot path and gid=1 exercises OOB.
    let src_f = alloc_buf(16);
    let dst_f = alloc_buf(16);
    let src_u = alloc_buf(16);
    let dst_u = alloc_buf(16);
    let src_s = alloc_buf(16);
    let dst_s = alloc_buf(16);
    let out_f = alloc_buf(32);
    let out_u = alloc_buf(32);
    let out_s = alloc_buf(32);
    let out_w = alloc_buf(16);
    let desc_buf = alloc_buf(24 * 6);
    let args_buf = alloc_buf(64);

    #[repr(C)]
    struct Args {
        f_descs: u64,
        u_descs: u64,
        s_descs: u64,
        out_f: u64,
        out_u: u64,
        out_s: u64,
        out_w: u64,
    }
    let write_descs = |entries: &[DescriptorTableEntry; 6]| unsafe {
        let p = desc_buf.contents().as_ptr() as *mut u8;
        for (i, e) in entries.iter().enumerate() {
            std::ptr::copy_nonoverlapping(e.to_bytes().as_ptr(), p.add(i * 24), 24);
        }
    };
    let run_2 = || {
        unsafe {
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut Args,
                Args {
                    f_descs: desc_buf.gpuAddress(),
                    u_descs: desc_buf.gpuAddress() + 48,
                    s_descs: desc_buf.gpuAddress() + 96,
                    out_f: out_f.gpuAddress(),
                    out_u: out_u.gpuAddress(),
                    out_s: out_s.gpuAddress(),
                    out_w: out_w.gpuAddress(),
                },
            );
        }
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*src_f),
            ProtocolObject::from_ref(&*dst_f),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
            ProtocolObject::from_ref(&*out_f),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
            ProtocolObject::from_ref(&*out_w),
            ProtocolObject::from_ref(&*desc_buf),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 2, height: 1, depth: 1 },
            MTLSize { width: 1, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
    };
    let sw = |buf: &ProtocolObject<dyn MTLBuffer>, bytes: u64, fmt: SwTypedFormat, swz: u32| {
        DescriptorTableEntry {
            gpu_va: buf.gpuAddress(),
            texture_view_id: 0,
            metadata: buffer_metadata_sw(bytes, fmt, swz),
        }
    };

    // Pass 1: In-bounds (gid=0) and OOB (gid=1) on inline hot formats:
    // R8G8B8A8Unorm -> R32Float, R32Uint -> R16Uint (with saturation), R32Sint -> R32Sint.
    unsafe {
        // src_f[0] = RGBA8(51, 102, 153, 255) = [0.2, 0.4, 0.6, 1.0], sentinel at [1]
        let pf = src_f.contents().as_ptr() as *mut u32;
        std::ptr::write_unaligned(pf, 0xff99_6633u32);
        std::ptr::write_unaligned(pf.add(1), 0xffff_ffffu32);
        let df = dst_f.contents().as_ptr() as *mut u32;
        std::ptr::write_unaligned(df, 0);
        std::ptr::write_unaligned(df.add(1), 0xdead_beefu32);

        // src_u[0] = 70000 (saturates to 65535 on R16Uint write), sentinel at [1]
        let pu = src_u.contents().as_ptr() as *mut u32;
        std::ptr::write_unaligned(pu, 70_000u32);
        std::ptr::write_unaligned(pu.add(1), 1234u32);
        let du = dst_u.contents().as_ptr() as *mut u16;
        std::ptr::write_unaligned(du, 0);
        std::ptr::write_unaligned(du.add(1), 0xbeefu16);

        // src_s[0] = -42, sentinel at [1]
        let ps = src_s.contents().as_ptr() as *mut i32;
        std::ptr::write_unaligned(ps, -42i32);
        std::ptr::write_unaligned(ps.add(1), 99i32);
        let ds = dst_s.contents().as_ptr() as *mut i32;
        std::ptr::write_unaligned(ds, 0);
        std::ptr::write_unaligned(ds.add(1), 0x1234_5678i32);
    }
    write_descs(&[
        sw(&src_f, 4, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
        sw(&dst_f, 4, SwTypedFormat::R32Float, DEFAULT_SWIZZLE),
        sw(&src_u, 4, SwTypedFormat::R32Uint, DEFAULT_SWIZZLE),
        sw(&dst_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        sw(&src_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
        sw(&dst_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
    ]);
    run_2();

    let rf: [[f32; 4]; 2] = unsafe { *(out_f.contents().as_ptr() as *const [[f32; 4]; 2]) };
    let ru: [[u32; 4]; 2] = unsafe { *(out_u.contents().as_ptr() as *const [[u32; 4]; 2]) };
    let rs: [[i32; 4]; 2] = unsafe { *(out_s.contents().as_ptr() as *const [[i32; 4]; 2]) };
    assert!((rf[0][0] - 0.2).abs() < 1e-4 && (rf[0][1] - 0.4).abs() < 1e-4 && (rf[0][2] - 0.6).abs() < 1e-4 && (rf[0][3] - 1.0).abs() < 1e-4, "inline RGBA8Unorm: {:?}", rf[0]);
    assert_eq!(rf[1], [0.0; 4], "OOB inline RGBA8Unorm must return all zeros");
    assert_eq!(ru[0], [70_000, 0, 0, 1], "inline R32Uint read");
    assert_eq!(ru[1], [0, 0, 0, 0], "OOB inline R32Uint must return all zeros");
    assert_eq!(rs[0], [-42, 0, 0, 1], "inline R32Sint read");
    assert_eq!(rs[1], [0, 0, 0, 0], "OOB inline R32Sint must return all zeros");
    unsafe {
        let df = dst_f.contents().as_ptr() as *const u32;
        assert!((f32::from_bits(std::ptr::read_unaligned(df)) - 0.2).abs() < 1e-4, "inline R32Float write");
        assert_eq!(std::ptr::read_unaligned(df.add(1)), 0xdead_beefu32, "OOB inline R32Float write must not clobber");
        let du = dst_u.contents().as_ptr() as *const u16;
        assert_eq!(std::ptr::read_unaligned(du), 65_535u16, "inline R16Uint write must saturate");
        assert_eq!(std::ptr::read_unaligned(du.add(1)), 0xbeefu16, "OOB inline R16Uint write must not clobber");
        let ds = dst_s.contents().as_ptr() as *const i32;
        assert_eq!(std::ptr::read_unaligned(ds), -42i32, "inline R32Sint write");
        assert_eq!(std::ptr::read_unaligned(ds.add(1)), 0x1234_5678i32, "OOB inline R32Sint write must not clobber");
    }

    // Pass 2: Non-identity swizzles on inline-accelerated formats MUST bypass the inline path
    // and execute `apply_swizzle` in the slow helper:
    // - R8G8B8A8Unorm with BGRA swizzle (2, 1, 0, 3) -> [0.6, 0.4, 0.2, 1.0]
    // - R32Uint with (G=1, R=0, R=0, ZERO=4) -> [0, 70000, 70000, 0]
    // - R32Sint with (ONE=5, R=0, ZERO=4, R=0) -> [1, -42, 0, -42]
    let swz_bgra = 2u32 | (1u32 << 3) | (0u32 << 6) | (3u32 << 9);
    let swz_grr0 = 1u32 | (0u32 << 3) | (0u32 << 6) | (4u32 << 9);
    let swz_1r0r = 5u32 | (0u32 << 3) | (4u32 << 6) | (0u32 << 9);
    write_descs(&[
        sw(&src_f, 4, SwTypedFormat::R8G8B8A8Unorm, swz_bgra),
        sw(&dst_f, 4, SwTypedFormat::R32Float, DEFAULT_SWIZZLE),
        sw(&src_u, 4, SwTypedFormat::R32Uint, swz_grr0),
        sw(&dst_u, 4, SwTypedFormat::R32Uint, DEFAULT_SWIZZLE),
        sw(&src_s, 4, SwTypedFormat::R32Sint, swz_1r0r),
        sw(&dst_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
    ]);
    run_2();

    let rf2: [[f32; 4]; 2] = unsafe { *(out_f.contents().as_ptr() as *const [[f32; 4]; 2]) };
    let ru2: [[u32; 4]; 2] = unsafe { *(out_u.contents().as_ptr() as *const [[u32; 4]; 2]) };
    let rs2: [[i32; 4]; 2] = unsafe { *(out_s.contents().as_ptr() as *const [[i32; 4]; 2]) };
    assert!((rf2[0][0] - 0.6).abs() < 1e-4 && (rf2[0][1] - 0.4).abs() < 1e-4 && (rf2[0][2] - 0.2).abs() < 1e-4 && (rf2[0][3] - 1.0).abs() < 1e-4, "swizzled RGBA8Unorm: {:?}", rf2[0]);
    assert_eq!(ru2[0], [0, 70_000, 70_000, 0], "swizzled R32Uint must bypass inline fast path");
    assert_eq!(rs2[0], [1, -42, 0, -42], "swizzled R32Sint must bypass inline fast path");

    // Pass 3: R16Uint inline ReadU32 and R32G32B32Sint inline ReadS32 (in-bounds, OOB, and
    // non-identity swizzle bypass) on the default full-mask pipeline.
    let src_rgb32 = alloc_buf(32);
    unsafe {
        let pu16 = src_u.contents().as_ptr() as *mut u16;
        std::ptr::write_unaligned(pu16, 0xBEEFu16);
        std::ptr::write_unaligned(pu16.add(1), 0x1234u16);
        let prgb = src_rgb32.contents().as_ptr() as *mut i32;
        std::ptr::write_unaligned(prgb, -11);
        std::ptr::write_unaligned(prgb.add(1), 22);
        std::ptr::write_unaligned(prgb.add(2), -33);
        std::ptr::write_unaligned(prgb.add(3), 99);
    }
    let run_2_with = |pso_cur: &ProtocolObject<dyn MTLComputePipelineState>, extra: &ProtocolObject<dyn MTLBuffer>| {
        unsafe {
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut Args,
                Args {
                    f_descs: desc_buf.gpuAddress(),
                    u_descs: desc_buf.gpuAddress() + 48,
                    s_descs: desc_buf.gpuAddress() + 96,
                    out_f: out_f.gpuAddress(),
                    out_u: out_u.gpuAddress(),
                    out_s: out_s.gpuAddress(),
                    out_w: out_w.gpuAddress(),
                },
            );
        }
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(pso_cur);
        unsafe { enc.setBuffer_offset_atIndex(Some(&args_buf), 0, 0) };
        for r in [
            ProtocolObject::from_ref(&*src_f),
            ProtocolObject::from_ref(&*dst_f),
            ProtocolObject::from_ref(&*src_u),
            ProtocolObject::from_ref(&*dst_u),
            ProtocolObject::from_ref(&*src_s),
            ProtocolObject::from_ref(&*dst_s),
            ProtocolObject::from_ref(&*out_f),
            ProtocolObject::from_ref(&*out_u),
            ProtocolObject::from_ref(&*out_s),
            ProtocolObject::from_ref(&*out_w),
            ProtocolObject::from_ref(&*desc_buf),
            ProtocolObject::from_ref(extra),
        ] {
            enc.useResource_usage(r, MTLResourceUsage::Read | MTLResourceUsage::Write);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 2, height: 1, depth: 1 },
            MTLSize { width: 1, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "GPU err: {:?}", cb.error());
    };
    write_descs(&[
        sw(&src_f, 4, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
        sw(&dst_f, 4, SwTypedFormat::R32Float, DEFAULT_SWIZZLE),
        sw(&src_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        sw(&dst_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        sw(&src_rgb32, 12, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        sw(&dst_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
    ]);
    run_2_with(&pso, &src_rgb32);
    let ru3: [[u32; 4]; 2] = unsafe { *(out_u.contents().as_ptr() as *const [[u32; 4]; 2]) };
    let rs3: [[i32; 4]; 2] = unsafe { *(out_s.contents().as_ptr() as *const [[i32; 4]; 2]) };
    assert_eq!(ru3[0], [0xBEEF, 0, 0, 1], "R16Uint read");
    assert_eq!(ru3[1], [0, 0, 0, 0], "OOB R16Uint read must return all zeros");
    assert_eq!(rs3[0], [-11, 22, -33, 1], "inline R32G32B32Sint read");
    assert_eq!(rs3[1], [0, 0, 0, 0], "OOB inline R32G32B32Sint read must return all zeros");

    // Non-identity swizzles on R16Uint and R32G32B32Sint must route through slow helper swizzle epilogue.
    write_descs(&[
        sw(&src_f, 4, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
        sw(&dst_f, 4, SwTypedFormat::R32Float, DEFAULT_SWIZZLE),
        sw(&src_u, 2, SwTypedFormat::R16Uint, swz_grr0),
        sw(&dst_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        sw(&src_rgb32, 12, SwTypedFormat::R32G32B32Sint, swz_bgra),
        sw(&dst_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
    ]);
    run_2_with(&pso, &src_rgb32);
    let ru3_swz: [[u32; 4]; 2] = unsafe { *(out_u.contents().as_ptr() as *const [[u32; 4]; 2]) };
    let rs3_swz: [[i32; 4]; 2] = unsafe { *(out_s.contents().as_ptr() as *const [[i32; 4]; 2]) };
    assert_eq!(ru3_swz[0], [0, 0xBEEF, 0xBEEF, 0], "swizzled R16Uint must bypass inline fast path");
    assert_eq!(rs3_swz[0], [-33, 22, -11, 1], "swizzled R32G32B32Sint must bypass inline fast path");

    // Pass 4: Inline-only specialized PSO (no TBUF_SWIZZLE_BIT, only inline formats enabled,
    // so `slow_call_bb` is completely dead-code-eliminated by `gate_fc_bits(slow_only_mask)`).
    let r_inline_only = tbuf_format_bit(SwTypedFormat::R8G8B8A8Unorm)
        | tbuf_format_bit(SwTypedFormat::R32Uint)
        | tbuf_format_bit(SwTypedFormat::R32G32B32Sint);
    let w_inline_only = tbuf_format_bit(SwTypedFormat::R32Float)
        | tbuf_format_bit(SwTypedFormat::R16Uint)
        | tbuf_format_bit(SwTypedFormat::R32Sint);
    let fcv_inline = MTLFunctionConstantValues::new();
    unsafe {
        fcv_inline.setConstantValue_type_withName(
            std::ptr::NonNull::new(&r_inline_only as *const u64 as *mut std::ffi::c_void).unwrap(),
            MTLDataType::ULong,
            &NSString::from_str(TBUF_READ_MASK_FC_NAME),
        );
        fcv_inline.setConstantValue_type_withName(
            std::ptr::NonNull::new(&w_inline_only as *const u64 as *mut std::ffi::c_void).unwrap(),
            MTLDataType::ULong,
            &NSString::from_str(TBUF_WRITE_MASK_FC_NAME),
        );
    }
    let fn_inline = lib
        .newFunctionWithName_constantValues_error(&NSString::from_str("test_tbuf_all"), &fcv_inline)
        .expect("inline-only specialized function");
    let pso_inline = device
        .newComputePipelineStateWithFunction_error(&fn_inline)
        .expect("inline-only specialized PSO");
    unsafe {
        let pu32 = src_u.contents().as_ptr() as *mut u32;
        std::ptr::write_unaligned(pu32, 0xBEEFu32);
        std::ptr::write_unaligned(dst_f.contents().as_ptr() as *mut u32, 0);
        std::ptr::write_unaligned(dst_u.contents().as_ptr() as *mut u16, 0);
        std::ptr::write_unaligned(dst_s.contents().as_ptr() as *mut i32, 0);
    }
    write_descs(&[
        sw(&src_f, 4, SwTypedFormat::R8G8B8A8Unorm, DEFAULT_SWIZZLE),
        sw(&dst_f, 4, SwTypedFormat::R32Float, DEFAULT_SWIZZLE),
        sw(&src_u, 4, SwTypedFormat::R32Uint, DEFAULT_SWIZZLE),
        sw(&dst_u, 2, SwTypedFormat::R16Uint, DEFAULT_SWIZZLE),
        sw(&src_rgb32, 12, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
        sw(&dst_s, 4, SwTypedFormat::R32Sint, DEFAULT_SWIZZLE),
    ]);
    run_2_with(&pso_inline, &src_rgb32);
    let rf4: [[f32; 4]; 2] = unsafe { *(out_f.contents().as_ptr() as *const [[f32; 4]; 2]) };
    let ru4: [[u32; 4]; 2] = unsafe { *(out_u.contents().as_ptr() as *const [[u32; 4]; 2]) };
    let rs4: [[i32; 4]; 2] = unsafe { *(out_s.contents().as_ptr() as *const [[i32; 4]; 2]) };
    assert!((rf4[0][0] - 0.2).abs() < 1e-4 && (rf4[0][3] - 1.0).abs() < 1e-4, "inline-only RGBA8: {:?}", rf4[0]);
    assert_eq!(ru4[0], [0xBEEF, 0, 0, 1], "inline-only R32Uint read");
    assert_eq!(rs4[0], [-11, 22, -33, 1], "inline-only R32G32B32Sint read");
    unsafe {
        assert!((f32::from_bits(std::ptr::read_unaligned(dst_f.contents().as_ptr() as *const u32)) - 0.2).abs() < 1e-4);
        assert_eq!(std::ptr::read_unaligned(dst_u.contents().as_ptr() as *const u16), 0xBEEFu16);
        assert_eq!(std::ptr::read_unaligned(dst_s.contents().as_ptr() as *const i32), -11i32);
    }
}
