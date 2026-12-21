use super::*;
use crate::metal::cmdlist::{CommandAllocator, CommandList};
use crate::metal::metalfx::TemporalUpscaleParams;
use crate::metal::pipeline::compute_pipeline_from_function_tg;
use crate::metal::resource::Resource;
use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
use graph::{
    select_mpp_tile, NrFusedMlpParams, NrFusedWinAttnParams, NrGemmF16Params, NrGemmFp8Params,
    NrGemmI8Params, NrGlobAttnParams, NrNormParams, NrQuantParams, NrSelftestParams,
    NrWinAttnParams, PsoId, F_BROADCAST_INPUT, F_DUAL, F_OUT_F32, F_QUANTIZE, F_RESIDUAL,
    F_RESIDUAL_E4, F_SCALE_RESIDUAL, F_SILU,
};
use model::{quantize_e4m3_to_i8_per_row, quantize_e4m3_to_mxi8_block32, write_synthetic_model};
use numeric::{
    ada_f16_fdpa8, ada_fp8_fdpa16, e4m3_from_f16_bits, e4m3_to_f32_zero_nan, exp_weight, f16_bits,
    f16_to_f32, mp_cubic_silu, ref_gemm_f16_element, ref_gemm_fp8_element, ref_window_attend,
    round_f16, vit_exp_weight,
};
use std::collections::HashMap;
use std::path::PathBuf;

struct Xorshift(u32);
impl Xorshift {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

fn finite_half(draw: u32) -> u16 {
    let mut b = (draw & 0xffff) as u16;
    if (b & 0x7c00) == 0x7c00 {
        b &= 0x7bff;
    }
    b
}

fn is_half_nan(b: u16) -> bool {
    (b & 0x7c00) == 0x7c00 && (b & 0x03ff) != 0
}

fn read_numerics_bin(path: &Path) -> Option<HashMap<String, Vec<u8>>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..8] != b"NRNUM001" {
        return None;
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut off = 12usize;
    let mut map = HashMap::new();
    for _ in 0..count {
        if off + 8 > bytes.len() {
            return None;
        }
        let tag = String::from_utf8_lossy(&bytes[off..off + 4]).into_owned();
        let len = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        off += 8;
        if off + len > bytes.len() {
            return None;
        }
        map.insert(tag, bytes[off..off + len].to_vec());
        off += len;
    }
    Some(map)
}

fn run_single<T: Copy>(pso: &crate::metal::pipeline::MtlComputePipeline, params: &T, grid: MTLSize, tg: MTLSize) {
    let dev = crate::metal::device().expect("Metal device");
    let q = Queue::new(ListType::Compute, "nr_test").unwrap();
    let alloc = dev.dev.newCommandAllocator().unwrap();
    let cb = dev.dev.newCommandBuffer().unwrap();
    let table = new_argument_table("nr_test").unwrap();
    let mut ring = UploadRing::default();
    let pva = ring.upload(bytes_of(params), 256).unwrap();
    alloc.reset();
    cb.beginCommandBufferWithAllocator(&alloc);
    let enc = cb.computeCommandEncoder().unwrap();
    unsafe { table.setAddress_atIndex(pva, 0) };
    enc.setArgumentTable(Some(&table));
    enc.setComputePipelineState(pso);
    enc.dispatchThreadgroups_threadsPerThreadgroup(grid, tg);
    enc.endEncoding();
    cb.endCommandBuffer();
    let ticket = q.submit(&[&cb]);
    q.timeline.wait_cpu(ticket, u64::MAX);
}

fn to_buf<T: Copy>(data: &[T], label: &str) -> SendBuf {
    let nbytes = std::mem::size_of_val(data).max(16);
    let b = alloc_shared_buf(nbytes, label).unwrap();
    if !data.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr() as *const u8,
                b.0.contents().as_ptr() as *mut u8,
                std::mem::size_of_val(data),
            );
        }
    }
    b
}

fn from_buf<T: Copy + Default>(b: &SendBuf, len: usize) -> Vec<T> {
    let mut out = vec![T::default(); len];
    if len > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                b.0.contents().as_ptr() as *const u8,
                out.as_mut_ptr() as *mut u8,
                len * std::mem::size_of::<T>(),
            );
        }
    }
    out
}

fn temp_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("port_nr_test_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn config_defaults_off_and_parses_env() {
    let _lock = crate::metal::env_test_lock();
    let keys = [
        "PORT_NR",
        "PORT_NR_MODEL",
        "PORT_NR_PRECISION",
        "PORT_NR_STYLE",
        "PORT_NR_INTENSITY",
        "PORT_NR_PAPER_WHITE",
        "PORT_NR_TEMPORAL",
        "PORT_NR_AUTO_MASK",
    ];
    let saved: Vec<_> = keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
    for &k in &keys {
        std::env::remove_var(k);
    }
    let d = NrConfig::from_env();
    assert!(!d.enabled);
    assert_eq!(d.precision, NrPrecision::Fast);
    assert_eq!(d.style, NrStyle::Off);
    assert!(d.temporal);
    assert!(d.auto_mask);

    std::env::set_var("PORT_NR", "1");
    std::env::set_var("PORT_NR_PRECISION", "exact");
    std::env::set_var("PORT_NR_STYLE", "cinematic");
    std::env::set_var("PORT_NR_INTENSITY", "0.75");
    std::env::set_var("PORT_NR_PAPER_WHITE", "2.5");
    std::env::set_var("PORT_NR_TEMPORAL", "0");
    std::env::set_var("PORT_NR_AUTO_MASK", "0");
    let c = NrConfig::from_env();
    assert!(c.enabled);
    assert_eq!(c.precision, NrPrecision::Exact);
    assert_eq!(NrPrecision::parse("int8"), NrPrecision::Int8);
    assert_eq!(NrPrecision::parse("mxint8"), NrPrecision::MxInt8);
    assert_eq!(c.style, NrStyle::Cinematic);
    assert!((c.intensity - 0.75).abs() < 1e-6);
    assert!((c.paper_white - 2.5).abs() < 1e-6);
    assert!(!c.temporal);
    assert!(!c.auto_mask);

    for (k, v) in saved {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }
}

#[test]
fn scalar_cpu_and_gpu_match_all_halfs_and_optional_numerics_bin() {
    let ks = kernels().expect("compile NR MSL");
    let sections = std::env::var_os("PORT_NR_NUMERICS_BIN")
        .map(PathBuf::from)
        .and_then(|p| read_numerics_bin(&p));

    let mk_st = |name: &str| {
        compute_pipeline_from_function_tg(&ks.lib, name, Some([256, 1, 1])).unwrap()
    };
    let dummy_in = to_buf(&[0u32; 4], "st_dummy");

    // 1. e4m3_encode over all 65536 half patterns
    let out_e4 = alloc_shared_buf(65536, "st_e4").unwrap();
    run_single(
        &mk_st("nr_selftest_e4m3_encode"),
        &NrSelftestParams { in_va: dummy_in.0.gpuAddress(), out_va: out_e4.0.gpuAddress(), count: 65536, _pad0: 0 },
        MTLSize { width: 256, height: 1, depth: 1 },
        MTLSize { width: 256, height: 1, depth: 1 },
    );
    let gpu_e4: Vec<u8> = from_buf(&out_e4, 65536);
    for i in 0..65536u32 {
        assert_eq!(gpu_e4[i as usize], e4m3_from_f16_bits(i as u16), "e4en mismatch at {i:#06x}");
    }
    if let Some(ref s) = sections {
        assert_eq!(gpu_e4, s["E4EN"], "E4EN mismatch vs numerics.bin");
    }

    // 2. e4m3_decode over all 256 bytes
    let out_dec = alloc_shared_buf(256 * 4, "st_dec").unwrap();
    run_single(
        &mk_st("nr_selftest_e4m3_decode"),
        &NrSelftestParams { in_va: dummy_in.0.gpuAddress(), out_va: out_dec.0.gpuAddress(), count: 256, _pad0: 0 },
        MTLSize { width: 1, height: 1, depth: 1 },
        MTLSize { width: 256, height: 1, depth: 1 },
    );
    let gpu_dec: Vec<u32> = from_buf(&out_dec, 256);
    for i in 0..256u32 {
        let cpu = e4m3_to_f32_zero_nan(i as u8).to_bits();
        assert_eq!(gpu_dec[i as usize], cpu, "e4de mismatch at {i:#04x}");
    }
    if let Some(ref s) = sections {
        let exp = &s["E4DE"];
        for i in 0..256usize {
            let e = u32::from_le_bytes(exp[i * 4..i * 4 + 4].try_into().unwrap());
            // Compare numerical bits (ignoring sign of zero on 0x80 and NaN codes 0x7f/0xff).
            if (i & 0x7f) == 0 || (i & 0x7f) == 0x7f {
                continue;
            }
            assert_eq!(gpu_dec[i], e, "E4DE mismatch vs numerics.bin at {i:#04x}");
        }
    }

    // 3. f16_bits
    let f16_count = sections.as_ref().map_or(8192, |s| s["F16B"].len() / 2);
    let mut rng = Xorshift(0x9e37_79b9);
    let f16_in: Vec<u32> = (0..f16_count).map(|_| rng.next()).collect();
    let in_f16 = to_buf(&f16_in, "st_f16in");
    let out_f16 = alloc_shared_buf(f16_count * 2, "st_f16out").unwrap();
    run_single(
        &mk_st("nr_selftest_f16_bits"),
        &NrSelftestParams { in_va: in_f16.0.gpuAddress(), out_va: out_f16.0.gpuAddress(), count: f16_count as u32, _pad0: 0 },
        MTLSize { width: f16_count.div_ceil(256), height: 1, depth: 1 },
        MTLSize { width: 256, height: 1, depth: 1 },
    );
    let gpu_f16: Vec<u16> = from_buf(&out_f16, f16_count);
    for i in 0..f16_count {
        let cpu = f16_bits(f32::from_bits(f16_in[i]));
        assert_eq!(gpu_f16[i], cpu, "f16_bits mismatch at {i}");
        if let Some(ref s) = sections {
            let e = u16::from_le_bytes(s["F16B"][i * 2..i * 2 + 2].try_into().unwrap());
            assert!(gpu_f16[i] == e || (is_half_nan(gpu_f16[i]) && is_half_nan(e)), "F16B mismatch at {i}");
        }
    }

    // 4. silu, exp_weight, vit_exp_weight over all finite half patterns
    let run_h16 = |entry: &str| -> Vec<u16> {
        let out = alloc_shared_buf(65536 * 2, entry).unwrap();
        run_single(
            &mk_st(entry),
            &NrSelftestParams { in_va: dummy_in.0.gpuAddress(), out_va: out.0.gpuAddress(), count: 65536, _pad0: 0 },
            MTLSize { width: 256, height: 1, depth: 1 },
            MTLSize { width: 256, height: 1, depth: 1 },
        );
        let v = from_buf(&out, 65536);
        crate::metal::queue::defer_release_all(DeferredBuf(out));
        v
    };
    let gpu_silu = run_h16("nr_selftest_silu");
    let gpu_expw = run_h16("nr_selftest_exp_weight");
    let gpu_vitw = run_h16("nr_selftest_vit_exp_weight");
    for i in 0..65536u32 {
        let b = i as u16;
        if (b & 0x7c00) == 0x7c00 {
            continue;
        }
        let x = f16_to_f32(b);
        assert_eq!(gpu_silu[i as usize], f16_bits(mp_cubic_silu(x)), "silu at {b:#06x}");
        assert_eq!(gpu_expw[i as usize], f16_bits(exp_weight(x)), "expw at {b:#06x}");
        assert_eq!(gpu_vitw[i as usize], f16_bits(vit_exp_weight(x)), "vitw at {b:#06x}");
        if let Some(ref s) = sections {
            let es = u16::from_le_bytes(s["SILU"][i as usize * 2..i as usize * 2 + 2].try_into().unwrap());
            let ee = u16::from_le_bytes(s["EXPW"][i as usize * 2..i as usize * 2 + 2].try_into().unwrap());
            assert_eq!(gpu_silu[i as usize], es, "SILU vs numerics.bin at {b:#06x}");
            assert_eq!(gpu_expw[i as usize], ee, "EXPW vs numerics.bin at {b:#06x}");
        }
    }

    // 5. ada_fp8_fdpa16
    let n8 = sections.as_ref().map_or(2048, |s| s["FDP8"].len() / 2);
    let mut rng8 = Xorshift(0x85eb_ca6b);
    let mut packed8 = Vec::with_capacity(n8 * 33);
    let mut exp8_cpu = Vec::with_capacity(n8);
    for _ in 0..n8 {
        let mut a = [0.0f32; 16];
        let mut b = [0.0f32; 16];
        for i in 0..16 {
            a[i] = e4m3_to_f32_zero_nan((rng8.next() & 0xff) as u8);
        }
        for i in 0..16 {
            b[i] = e4m3_to_f32_zero_nan((rng8.next() & 0xff) as u8);
        }
        let acc = f16_to_f32(finite_half(rng8.next()));
        packed8.extend(a.iter().map(|v| v.to_bits()));
        packed8.extend(b.iter().map(|v| v.to_bits()));
        packed8.push(acc.to_bits());
        exp8_cpu.push(f16_bits(ada_fp8_fdpa16(&a, &b, acc)));
    }
    let in8 = to_buf(&packed8, "st_fdp8_in");
    let out8 = alloc_shared_buf(n8 * 2, "st_fdp8_out").unwrap();
    run_single(
        &mk_st("nr_selftest_fdpa_fp8"),
        &NrSelftestParams { in_va: in8.0.gpuAddress(), out_va: out8.0.gpuAddress(), count: n8 as u32, _pad0: 0 },
        MTLSize { width: n8.div_ceil(256), height: 1, depth: 1 },
        MTLSize { width: 256, height: 1, depth: 1 },
    );
    let gpu_fdp8: Vec<u16> = from_buf(&out8, n8);
    for i in 0..n8 {
        assert_eq!(gpu_fdp8[i], exp8_cpu[i], "fdpa_fp8 cpu/gpu mismatch at {i}");
        if let Some(ref s) = sections {
            let e = u16::from_le_bytes(s["FDP8"][i * 2..i * 2 + 2].try_into().unwrap());
            assert_eq!(gpu_fdp8[i], e, "FDP8 vs numerics.bin at {i}");
        }
    }

    // 6. ada_f16_fdpa8
    let n16 = sections.as_ref().map_or(2048, |s| s["FD16"].len() / 2);
    let mut rng16 = Xorshift(0xc2b2_ae35);
    let mut packed16 = Vec::with_capacity(n16 * 17);
    let mut exp16_cpu = Vec::with_capacity(n16);
    for _ in 0..n16 {
        let mut a = [0.0f32; 8];
        let mut b = [0.0f32; 8];
        for i in 0..8 {
            a[i] = f16_to_f32(finite_half(rng16.next()));
        }
        for i in 0..8 {
            b[i] = f16_to_f32(finite_half(rng16.next()));
        }
        let acc = f16_to_f32(finite_half(rng16.next()));
        packed16.extend(a.iter().map(|v| v.to_bits()));
        packed16.extend(b.iter().map(|v| v.to_bits()));
        packed16.push(acc.to_bits());
        exp16_cpu.push(f16_bits(ada_f16_fdpa8(&a, &b, acc)));
    }
    let in16 = to_buf(&packed16, "st_fdp16_in");
    let out16 = alloc_shared_buf(n16 * 2, "st_fdp16_out").unwrap();
    run_single(
        &mk_st("nr_selftest_fdpa_f16"),
        &NrSelftestParams { in_va: in16.0.gpuAddress(), out_va: out16.0.gpuAddress(), count: n16 as u32, _pad0: 0 },
        MTLSize { width: n16.div_ceil(256), height: 1, depth: 1 },
        MTLSize { width: 256, height: 1, depth: 1 },
    );
    let gpu_fdp16: Vec<u16> = from_buf(&out16, n16);
    for i in 0..n16 {
        assert_eq!(gpu_fdp16[i], exp16_cpu[i], "fdpa_f16 cpu/gpu mismatch at {i}");
        if let Some(ref s) = sections {
            let e = u16::from_le_bytes(s["FD16"][i * 2..i * 2 + 2].try_into().unwrap());
            assert_eq!(gpu_fdp16[i], e, "FD16 vs numerics.bin at {i}");
        }
    }

    for b in [dummy_in, out_e4, out_dec, in_f16, out_f16, in8, out8, in16, out16] {
        crate::metal::queue::defer_release_all(DeferredBuf(b));
    }
    eprintln!(
        "  scalar numerics OK (E4EN=65536, E4DE=256, F16B={f16_count}, SILU/EXPW/VITW=65536, FDP8={n8}, FD16={n16}, external_numerics_bin={})",
        sections.is_some()
    );
}

#[test]
fn gemm_fp8_f16_and_window_attend_match_cpu_reference() {
    let ks = kernels().expect("compile NR MSL");
    let mut rng = Xorshift(0x1234_5678);
    let mut small_e4 = || -> u8 {
        let r = rng.next();
        let sign = ((r >> 7) & 1) as u8;
        let exp = 3 + (r & 3) as u8; // 2^-4 .. 2^-1
        let man = ((r >> 2) & 7) as u8;
        (sign << 7) | (exp << 3) | man
    };

    // Batched strided FP8 GEMM (K=64, N=32, batches=2, rows=96, input_stride=128) + broadcast variant + partitioned residual
    let cases = [
        // (rows, k, n, batches, broadcast, partition, flags)
        (96u32, 32u32, 32u32, 1u32, false, 0u32, F_SILU | F_QUANTIZE),
        (96, 64, 128, 2, true, 0, F_SILU | F_QUANTIZE | F_BROADCAST_INPUT),
        (96, 128, 32, 2, false, 0, F_QUANTIZE),
        (96, 256, 64, 1, false, 0, F_RESIDUAL | F_SCALE_RESIDUAL | F_DUAL),
        (96, 512, 64, 1, false, 256, F_RESIDUAL | F_RESIDUAL_E4 | F_SCALE_RESIDUAL | F_QUANTIZE),
    ];
    for (rows, k, n, batches, broadcast, partition, flags) in cases {
        let in_stride = if broadcast { k } else { k * batches };
        let out_stride = n * batches;
        let a_bytes: Vec<u8> = (0..(rows * in_stride) as usize).map(|_| small_e4()).collect();
        let b_bytes: Vec<u8> = (0..(batches * n * k) as usize).map(|_| small_e4()).collect();
        let res_e4: Vec<u8> = (0..(rows * out_stride) as usize).map(|_| small_e4()).collect();
        let res_f16: Vec<u16> = (0..(rows * out_stride) as usize)
            .map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4())))
            .collect();
        let aux_f16: Vec<u16> = (0..n as usize).map(|_| 0x3800u16).collect();

        let ba = to_buf(&a_bytes, "ga");
        let bb = to_buf(&b_bytes, "gb");
        let bre = to_buf(&res_e4, "gre");
        let brf = to_buf(&res_f16, "grf");
        let baux = to_buf(&aux_f16, "gaux");
        let out16_ex = alloc_shared_buf((rows * out_stride) as usize * 2, "go16e").unwrap();
        let out8_ex = alloc_shared_buf((rows * out_stride) as usize, "go8e").unwrap();

        let res_va = if (flags & F_RESIDUAL_E4) != 0 { bre.0.gpuAddress() } else { brf.0.gpuAddress() };
        let p = NrGemmFp8Params {
            a_va: ba.0.gpuAddress(),
            b_va: bb.0.gpuAddress(),
            out_f16_va: out16_ex.0.gpuAddress(),
            out_e4_va: out8_ex.0.gpuAddress(),
            res_va,
            aux_va: baux.0.gpuAddress(),
            rows,
            k,
            n,
            input_stride: in_stride,
            output_stride: out_stride,
            batches,
            partition,
            flags,
            _pad0: 0,
            _pad1: 0,
        };
        run_single(
            ks.pso(PsoId::ExactGemmFp8).unwrap(),
            &p,
            MTLSize { width: (batches * n.div_ceil(16)) as usize, height: rows.div_ceil(16) as usize, depth: 1 },
            MTLSize { width: 16, height: 16, depth: 1 },
        );
        let g16: Vec<u16> = from_buf(&out16_ex, (rows * out_stride) as usize);
        let g8: Vec<u8> = from_buf(&out8_ex, (rows * out_stride) as usize);

        for r in 0..rows as usize {
            for b in 0..batches as usize {
                let a_off = r * in_stride as usize + if broadcast { 0 } else { b * k as usize };
                for c in 0..n as usize {
                    let b_off = (b * n as usize + c) * k as usize;
                    let oidx = r * out_stride as usize + b * n as usize + c;
                    let init = if (flags & F_RESIDUAL) != 0 {
                        let rv = if (flags & F_RESIDUAL_E4) != 0 {
                            e4m3_to_f32_zero_nan(res_e4[oidx])
                        } else {
                            f16_to_f32(res_f16[oidx])
                        };
                        if (flags & F_SCALE_RESIDUAL) != 0 {
                            round_f16(rv * f16_to_f32(aux_f16[c]))
                        } else {
                            rv
                        }
                    } else {
                        0.0
                    };
                    let mut v = ref_gemm_fp8_element(&a_bytes[a_off..a_off + k as usize], &b_bytes[b_off..b_off + k as usize], k as usize, partition as usize, init);
                    if (flags & F_SILU) != 0 {
                        v = mp_cubic_silu(v);
                    }
                    let hb = f16_bits(v);
                    if (flags & (F_QUANTIZE | F_DUAL)) != 0 {
                        assert_eq!(g8[oidx], e4m3_from_f16_bits(hb), "exact gemm e4 mismatch ({rows}x{k}x{n} b={b} r={r} c={c})");
                    }
                    if (flags & F_QUANTIZE) == 0 {
                        assert_eq!(g16[oidx], hb, "exact gemm f16 mismatch ({rows}x{k}x{n} b={b} r={r} c={c})");
                    }
                }
            }
        }

        // Also run fast MPP and verify finite & numerically close to exact F13.
        if ks.fast.is_ok() {
            let out16_fa = alloc_shared_buf((rows * out_stride) as usize * 2, "go16f").unwrap();
            let out8_fa = alloc_shared_buf((rows * out_stride) as usize, "go8f").unwrap();
            let pf = NrGemmFp8Params { out_f16_va: out16_fa.0.gpuAddress(), out_e4_va: out8_fa.0.gpuAddress(), ..p };
            let (tidx, bm, bn) = select_mpp_tile(rows, n);
            run_single(
                ks.pso(PsoId::FastGemmFp8Epi(tidx)).unwrap(),
                &pf,
                MTLSize { width: (batches * n.div_ceil(bn)) as usize, height: rows.div_ceil(bm) as usize, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            let f8: Vec<u8> = from_buf(&out8_fa, (rows * out_stride) as usize);
            let f16v: Vec<u16> = from_buf(&out16_fa, (rows * out_stride) as usize);
            let mut max_diff = 0.0f32;
            let mut sum_sq = 0.0f64;
            let mut max_ulp = 0u32;
            let mut worst = (0u8, 0u8, 0.0f32, 0.0f32);
            let total_n = (rows * out_stride) as usize;
            for i in 0..total_n {
                if (flags & (F_QUANTIZE | F_DUAL)) != 0 {
                    assert_ne!(f8[i] & 0x7f, 0x7f, "fast gemm produced NaN at {i}");
                    let fv = e4m3_to_f32_zero_nan(f8[i]);
                    let ev = e4m3_to_f32_zero_nan(g8[i]);
                    let d = (fv - ev).abs();
                    sum_sq += f64::from(d) * f64::from(d);
                    if d > max_diff {
                        max_diff = d;
                        worst = (f8[i], g8[i], fv, ev);
                    }
                    let u = if (f8[i] ^ g8[i]) & 0x80 == 0 {
                        (f8[i] as i32 - g8[i] as i32).unsigned_abs()
                    } else {
                        ((f8[i] & 0x7f) as u32) + ((g8[i] & 0x7f) as u32)
                    };
                    max_ulp = max_ulp.max(u);
                } else {
                    let fv = f16_to_f32(f16v[i]);
                    let ev = f16_to_f32(g16[i]);
                    let d = (fv - ev).abs();
                    sum_sq += f64::from(d) * f64::from(d);
                    if d > max_diff {
                        max_diff = d;
                        worst = (0, 0, fv, ev);
                    }
                }
            }
            let rmse = (sum_sq / total_n as f64).sqrt();
            eprintln!(
                "  fast gemm ({rows}x{k}x{n} b={batches} part={partition} flags={flags:#x}): max_diff={max_diff:.5} rmse={rmse:.5} max_e4_ulp={max_ulp} worst=({:#04x}:{:.4} vs {:#04x}:{:.4})",
                worst.0, worst.2, worst.1, worst.3
            );
            // Ada F13 truncates each 16-product group toward zero while MPP accumulates in half RNE;
            // allow up to 2 E4M3 ULPs (or tiny zero-crossing / split-K drift) while failing any layout bug.
            assert!(rmse < 0.05, "fast vs exact gemm ({rows}x{k}x{n}) RMSE too high: {rmse}");
            if (flags & (F_QUANTIZE | F_DUAL)) != 0 {
                assert!(max_diff <= (worst.3.abs() * 0.25).max(0.25), "fast vs exact gemm ({rows}x{k}x{n}) diverged: max_diff={max_diff} worst={worst:?}");
            } else {
                assert!(max_diff <= 0.1, "fast vs exact gemm ({rows}x{k}x{n}) diverged: max_diff={max_diff}");
            }
            crate::metal::queue::defer_release_all(DeferredBuf(out16_fa));
            crate::metal::queue::defer_release_all(DeferredBuf(out8_fa));
        }

        for b in [ba, bb, bre, brf, baux, out16_ex, out8_ex] {
            crate::metal::queue::defer_release_all(DeferredBuf(b));
        }
    }

    // F16 GEMM (16->32 dual and 32->4 f32)
    for (k, n, pn, flags) in [(16u32, 32u32, 32u32, F_DUAL), (32, 4, 16, F_OUT_F32)] {
        let rows = 80u32;
        let a: Vec<u16> = (0..(rows * k) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
        let b: Vec<u16> = (0..(k * pn) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
        let ba = to_buf(&a, "fa");
        let bb = to_buf(&b, "fb");
        let bo = alloc_shared_buf((rows * n) as usize * 4, "fo").unwrap();
        let be = alloc_shared_buf((rows * n) as usize, "fe").unwrap();
        let p = NrGemmF16Params { a_va: ba.0.gpuAddress(), b_va: bb.0.gpuAddress(), out_va: bo.0.gpuAddress(), out_e4_va: be.0.gpuAddress(), rows, k, n, padded_n: pn, flags, _pad0: 0 };
        run_single(
            ks.pso(PsoId::ExactGemmF16).unwrap(),
            &p,
            MTLSize { width: n.div_ceil(16) as usize, height: rows.div_ceil(16) as usize, depth: 1 },
            MTLSize { width: 16, height: 16, depth: 1 },
        );
        let gv_f32: Vec<f32> = if (flags & F_OUT_F32) != 0 { from_buf(&bo, (rows * n) as usize) } else { Vec::new() };
        let gv_f16: Vec<u16> = if (flags & F_OUT_F32) == 0 { from_buf(&bo, (rows * n) as usize) } else { Vec::new() };
        let ge: Vec<u8> = from_buf(&be, (rows * n) as usize);
        for r in 0..rows as usize {
            for c in 0..n as usize {
                let ref_v = ref_gemm_f16_element(&a[r * k as usize..(r + 1) * k as usize], &b, k as usize, pn as usize, c);
                let hb = f16_bits(ref_v);
                if (flags & F_OUT_F32) != 0 {
                    assert_eq!(gv_f32[r * n as usize + c].to_bits(), f16_to_f32(hb).to_bits());
                } else {
                    assert_eq!(gv_f16[r * n as usize + c], hb);
                    assert_eq!(ge[r * n as usize + c], e4m3_from_f16_bits(hb));
                }
            }
        }
        if ks.fast.is_ok() {
            let bo_f = alloc_shared_buf((rows * n) as usize * 4, "fo_f").unwrap();
            let be_f = alloc_shared_buf((rows * n) as usize, "fe_f").unwrap();
            let pf = NrGemmF16Params { out_va: bo_f.0.gpuAddress(), out_e4_va: be_f.0.gpuAddress(), ..p };
            let (id, bn) = if k == 16 { (PsoId::FastGemmF16_16x32, 32u32) } else { (PsoId::FastGemmF16_32x16, 16u32) };
            run_single(
                ks.pso(id).unwrap(),
                &pf,
                MTLSize { width: n.div_ceil(bn) as usize, height: rows.div_ceil(64) as usize, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            let mut max_diff = 0.0f32;
            if (flags & F_OUT_F32) != 0 {
                let fv: Vec<f32> = from_buf(&bo_f, (rows * n) as usize);
                for i in 0..fv.len() {
                    max_diff = max_diff.max((fv[i] - gv_f32[i]).abs());
                }
            } else {
                let fv: Vec<u16> = from_buf(&bo_f, (rows * n) as usize);
                for i in 0..fv.len() {
                    max_diff = max_diff.max((f16_to_f32(fv[i]) - f16_to_f32(gv_f16[i])).abs());
                }
            }
            assert!(max_diff < 0.05, "fast vs exact f16 gemm ({k}x{n}) diverged: max_diff={max_diff}");
            crate::metal::queue::defer_release_all(DeferredBuf(bo_f));
            crate::metal::queue::defer_release_all(DeferredBuf(be_f));
        }
        for buf in [ba, bb, bo, be] {
            crate::metal::queue::defer_release_all(DeferredBuf(buf));
        }
    }

    // Window attention (12x12, 2 heads, shift=(4,4))
    let (w, h, heads) = (12u32, 12u32, 2u32);
    let ch = heads * 32;
    let qkv: Vec<u8> = (0..(w * h * ch * 3) as usize).map(|_| small_e4()).collect();
    let mut prior: Vec<u16> = (0..(heads * 64 * 64) as usize)
        .map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4())))
        .collect();
    // Include -Inf prior entries (OpenDLSS-NR issue #5: copied verbatim, clamped by exp_weight).
    prior[3] = 0xfc00;
    prior[4096 + 17] = 0xfc00;
    let bq = to_buf(&qkv, "wq");
    let bp = to_buf(&prior, "wp");
    let bo_ex = alloc_shared_buf((w * h * ch) as usize, "wo_ex").unwrap();
    let wx = (w + 4).div_ceil(8);
    let wy = (h + 4).div_ceil(8);
    let wp = NrWinAttnParams {
        qkv_va: bq.0.gpuAddress(),
        prior_va: bp.0.gpuAddress(),
        out_va: bo_ex.0.gpuAddress(),
        width: w,
        height: h,
        channels: ch,
        heads,
        shift_x: 4,
        shift_y: 4,
        windows_x: wx,
        window_count: wx * wy,
    };
    run_single(
        ks.pso(PsoId::ExactWinAttn).unwrap(),
        &wp,
        MTLSize { width: heads as usize, height: (wx * wy) as usize, depth: 1 },
        MTLSize { width: 128, height: 1, depth: 1 },
    );
    let got_ex: Vec<u8> = from_buf(&bo_ex, (w * h * ch) as usize);
    for hd in 0..heads as usize {
        for win in 0..(wx * wy) {
            let win_x = ((win % wx) * 8) as i32 - 4;
            let win_y = ((win / wx) * 8) as i32 - 4;
            let rw = ref_window_attend(
                &qkv,
                w as usize,
                h as usize,
                heads as usize,
                hd,
                win_x,
                win_y,
                &prior[hd * 4096..(hd + 1) * 4096],
            );
            for ql in 0..64usize {
                let qx = win_x + (ql & 7) as i32;
                let qy = win_y + (ql >> 3) as i32;
                if qx < 0 || qy < 0 || qx >= w as i32 || qy >= h as i32 {
                    continue;
                }
                for c in 0..32 {
                    let oidx = (qy as usize * w as usize + qx as usize) * ch as usize + hd * 32 + c;
                    assert_eq!(got_ex[oidx], rw[ql * 32 + c], "window_attend exact mismatch hd={hd} ({qx},{qy}) c={c}");
                }
            }
        }
    }
    if ks.fast.is_ok() {
        let bo_fa = alloc_shared_buf((w * h * ch) as usize, "wo_fa").unwrap();
        let wpf = NrWinAttnParams { out_va: bo_fa.0.gpuAddress(), ..wp };
        let fast_win_pso = compute_pipeline_from_function_tg(&ks.lib, "nr_window_attend_fast", Some([128, 1, 1])).unwrap();
        run_single(
            &fast_win_pso,
            &wpf,
            MTLSize { width: heads as usize, height: (wx * wy) as usize, depth: 1 },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
        let got_fa: Vec<u8> = from_buf(&bo_fa, (w * h * ch) as usize);
        let mut max_diff = 0.0f32;
        for i in 0..got_ex.len() {
            assert_ne!(got_fa[i] & 0x7f, 0x7f, "window_attend_fast produced NaN at {i}");
            max_diff = max_diff.max((e4m3_to_f32_zero_nan(got_fa[i]) - e4m3_to_f32_zero_nan(got_ex[i])).abs());
        }
        assert!(max_diff < 0.15, "window_attend fast vs exact diverged: max_diff={max_diff}");
        crate::metal::queue::defer_release_all(DeferredBuf(bo_fa));
    }
    for buf in [bq, bp, bo_ex] {
        crate::metal::queue::defer_release_all(DeferredBuf(buf));
    }

    // Streamed global ViT attention (tokens=75, padded=128 -> two 64-key blocks + padding correction).
    let (tokens, padded, g_heads) = (75u32, 128u32, 2u32);
    let g_ch = g_heads * 32;
    let stride3 = (g_ch * 3) as usize;
    let mut g_qkv = vec![0u8; padded as usize * stride3];
    for t in 0..tokens as usize {
        for c in 0..stride3 {
            g_qkv[t * stride3 + c] = small_e4();
        }
    }
    let bgq = to_buf(&g_qkv, "gq");
    let bgo_ex = alloc_shared_buf((tokens * g_ch) as usize, "go_gex").unwrap();
    let gp = NrGlobAttnParams {
        qkv_va: bgq.0.gpuAddress(),
        out_va: bgo_ex.0.gpuAddress(),
        tokens,
        padded_tokens: padded,
        heads: g_heads,
        channels: g_ch,
        _pad0: 0,
        _pad1: 0,
    };
    run_single(
        ks.pso(PsoId::ExactGlobAttn).unwrap(),
        &gp,
        MTLSize { width: g_heads as usize, height: tokens.div_ceil(16) as usize, depth: 1 },
        MTLSize { width: 128, height: 1, depth: 1 },
    );
    let got_gex: Vec<u8> = from_buf(&bgo_ex, (tokens * g_ch) as usize);
    // CPU reference mirroring global_attend.comp (softmax64 tree + padding subtraction).
    let softmax64 = |s: &[f32; 64]| -> f32 {
        let pair = |p: usize, par: usize| -> f32 {
            let k = p * 2 + par;
            let a = round_f16(s[k] + s[k + 8]);
            let b = round_f16(s[k + 16] + s[k + 24]);
            let c = round_f16(s[k + 32] + s[k + 40]);
            let d = round_f16(s[k + 48] + s[k + 56]);
            let ab = round_f16(a + b);
            let abc = round_f16(ab + c);
            round_f16(abc + d)
        };
        let e0 = round_f16(pair(0, 0) + pair(1, 0));
        let e1 = round_f16(e0 + pair(2, 0));
        let even = round_f16(e1 + pair(3, 0));
        let o0 = round_f16(pair(0, 1) + pair(1, 1));
        let o1 = round_f16(o0 + pair(2, 1));
        let odd = round_f16(o1 + pair(3, 1));
        round_f16(even + odd)
    };
    for hd in 0..g_heads as usize {
        let hb = hd * 96;
        for q in 0..tokens as usize {
            let mut total = 0.0f32;
            let mut o_acc = [0.0f32; 32];
            for kb in (0..padded as usize).step_by(64) {
                let mut sc = [0.0f32; 64];
                let mut wt = [0u8; 64];
                for kr in 0..64 {
                    let mut av = [0.0f32; 16];
                    let mut bv = [0.0f32; 16];
                    let mut acc = 0.0f32;
                    for g in 0..2 {
                        for c in 0..16 {
                            av[c] = e4m3_to_f32_zero_nan(g_qkv[q * stride3 + hb + g * 16 + c]);
                            bv[c] = e4m3_to_f32_zero_nan(g_qkv[(kb + kr) * stride3 + hb + 32 + g * 16 + c]);
                        }
                        acc = ada_fp8_fdpa16(&av, &bv, acc);
                    }
                    let ew = vit_exp_weight(acc);
                    sc[kr] = ew;
                    wt[kr] = e4m3_from_f16_bits(f16_bits(ew));
                }
                total = round_f16(total + softmax64(&sc));
                for c in 0..32 {
                    let mut acc = o_acc[c];
                    for g in 0..4 {
                        let mut wv = [0.0f32; 16];
                        let mut vv = [0.0f32; 16];
                        for j in 0..16 {
                            wv[j] = e4m3_to_f32_zero_nan(wt[g * 16 + j]);
                            vv[j] = e4m3_to_f32_zero_nan(g_qkv[(kb + g * 16 + j) * stride3 + hb + 64 + c]);
                        }
                        acc = ada_fp8_fdpa16(&wv, &vv, acc);
                    }
                    o_acc[c] = acc;
                }
            }
            let corr = round_f16(vit_exp_weight(0.0) * (padded - tokens) as f32);
            let rcp = round_f16(1.0 / round_f16(total - corr));
            for c in 0..32 {
                let want = e4m3_from_f16_bits(f16_bits(round_f16(o_acc[c] * rcp)));
                let got = got_gex[q * g_ch as usize + hd * 32 + c];
                assert_eq!(got, want, "global_attend exact mismatch hd={hd} q={q} c={c}");
            }
        }
    }
    if ks.fast.is_ok() {
        let bgo_fa = alloc_shared_buf((tokens * g_ch) as usize, "go_gfa").unwrap();
        let gpf = NrGlobAttnParams { out_va: bgo_fa.0.gpuAddress(), ..gp };
        run_single(
            ks.pso(PsoId::FastGlobAttn).unwrap(),
            &gpf,
            MTLSize { width: g_heads as usize, height: tokens.div_ceil(32) as usize, depth: 1 },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
        let got_gfa: Vec<u8> = from_buf(&bgo_fa, (tokens * g_ch) as usize);
        let mut max_diff = 0.0f32;
        for i in 0..got_gex.len() {
            assert_ne!(got_gfa[i] & 0x7f, 0x7f, "global_attend_fast produced NaN at {i}");
            max_diff = max_diff.max((e4m3_to_f32_zero_nan(got_gfa[i]) - e4m3_to_f32_zero_nan(got_gex[i])).abs());
        }
        assert!(max_diff < 0.25, "global_attend fast vs exact diverged: max_diff={max_diff}");
        crate::metal::queue::defer_release_all(DeferredBuf(bgo_fa));
    }
    for buf in [bgq, bgo_ex] {
        crate::metal::queue::defer_release_all(DeferredBuf(buf));
    }
}

#[test]
fn synthetic_31_and_71_block_models_parity_and_hook() {
    let dir31 = temp_dir("m31");
    write_synthetic_model(&dir31, 31, 42).unwrap();

    // Verify bad block count & bad hash rejection.
    let bad_dir = temp_dir("bad_hash");
    write_synthetic_model(&bad_dir, 31, 7).unwrap();
    let mut s0 = std::fs::read(bad_dir.join("model/stage0.bin")).unwrap();
    s0[0] ^= 0xff;
    std::fs::write(bad_dir.join("model/stage0.bin"), &s0).unwrap();
    assert!(Model::load(&bad_dir, true).is_err(), "corrupt stage must fail SHA-256 verification");
    let _ = std::fs::remove_dir_all(&bad_dir);

    let mut sess = Session::open(&dir31, true).expect("load 31-block synthetic model");
    assert_eq!(sess.model.topology.block_count, 31);
    let geom = Geometry::from_valid(33, 33).unwrap();
    assert_eq!((geom.full_width, geom.full_height), (320, 320));
    let feats = vec![0.125f32; (geom.full_rows() as usize) * 16];

    let exact_run = sess.run_features(&geom, &feats, NrPrecision::Exact, true).expect("exact 31-block run");
    assert_eq!(exact_run.boundaries.len(), 35);
    assert!(exact_run.head.iter().all(|v| v.is_finite()), "exact head contains non-finite");

    // Round-trip fixture parity check (must pass bit-exact against its own captured boundaries + head).
    let fix_dir = temp_dir("fix31");
    let feat_bytes: Vec<u8> = feats.iter().flat_map(|v| v.to_le_bytes()).collect();
    let head_bytes: Vec<u8> = exact_run.head.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(fix_dir.join("features.bin"), &feat_bytes).unwrap();
    std::fs::write(fix_dir.join("head.bin"), &head_bytes).unwrap();
    let mut blocks_json = Vec::new();
    let mut trans_json = Vec::new();
    let tp = sess.model.topology;
    let [d0, d1, d2, d3, d4, _] = geom.levels;
    for name in tp.reference_boundary_names() {
        let data = &exact_run.boundaries[&name];
        let fname = format!("{name}.bin");
        std::fs::write(fix_dir.join(&fname), data).unwrap();
        if let Some(id) = name.strip_prefix("transition-") {
            let (lv, ch) = match id {
                "0-1" => (d0, 32),
                "2-3" => (d1, 64),
                "4-5" => (d2, 128),
                "6-7" => (d3, 256),
                _ => (d4, 512),
            };
            trans_json.push(format!(r#"{{"id":"{id}","width":{},"height":{},"channels":{ch},"file":"{fname}"}}"#, lv.width, lv.height));
        } else {
            let b: u32 = name.strip_prefix("block-").unwrap().parse().unwrap();
            let (lv, ch) = if b == 0 { (geometry::Level { width: geom.full_width, height: geom.full_height }, 32) }
                else if b <= 2 || (28..=29).contains(&b) { (d0, 32) }
                else if (3..=4).contains(&b) || (26..=27).contains(&b) { (d1, 64) }
                else if (5..=6).contains(&b) || (24..=25).contains(&b) { (d2, 128) }
                else if (7..=8).contains(&b) || (22..=23).contains(&b) { (d3, 256) }
                else if (9..=10).contains(&b) || (19..=21).contains(&b) { (d4, 512) }
                else { (geom.levels[5], 1024) };
            blocks_json.push(format!(r#"{{"block":{b},"width":{},"height":{},"channels":{ch},"file":"{fname}"}}"#, lv.width, lv.height));
        }
    }
    let fman = format!(
        r#"{{"sourceDimensions":[33,33],"fullDimensions":[320,320],"inputFeatures":{{"file":"features.bin"}},"checks":["boundaries","head"],"blocks":[{}],"transitions":[{}],"referenceHead":{{"file":"head.bin"}}}}"#,
        blocks_json.join(","),
        trans_json.join(",")
    );
    std::fs::write(fix_dir.join("manifest.json"), fman).unwrap();
    let report = sess.verify_fixture(&fix_dir, NrPrecision::Exact, 2).expect("verify fixture");
    assert_eq!(report.failures, 0, "fixture failures:\n{}", report.lines.join("\n"));
    assert_eq!(report.bit_exact, 36);
    assert!(report.repeatable);
    assert!(report.instrumented_matches_production);
    let _ = std::fs::remove_dir_all(&fix_dir);

    if kernels().unwrap().fast.is_ok() {
        for prec in [NrPrecision::Fast, NrPrecision::Int8, NrPrecision::MxInt8] {
            if kernels().unwrap().check_precision(prec).is_err() {
                continue;
            }
            let cand = sess.run_features(&geom, &feats, prec, true).unwrap_or_else(|e| panic!("31-block {} failed: {e}", prec.as_str()));
            if !cand.head.iter().all(|v| v.is_finite()) {
                let mut first_bad = String::new();
                for name in tp.reference_boundary_names() {
                    if let Some(b) = cand.boundaries.get(&name) {
                        let nans = b.iter().filter(|&&x| (x & 0x7f) == 0x7f).count();
                        let mx = b.iter().map(|&x| e4m3_to_f32_zero_nan(x).abs()).fold(0.0f32, f32::max);
                        let sat = b.iter().filter(|&&x| (x & 0x7f) == 0x7e).count();
                        let ex_mx = exact_run.boundaries[&name].iter().map(|&x| e4m3_to_f32_zero_nan(x).abs()).fold(0.0f32, f32::max);
                        if nans > 0 || sat > 0 {
                            first_bad.push_str(&format!("\n  {name}: nans={nans} sat448={sat}/{} max={mx:.2} (exact_max={ex_mx:.2})", b.len()));
                            if first_bad.len() > 800 { break; }
                        }
                    }
                }
                let head_nans = cand.head.iter().filter(|v| v.is_nan()).count();
                let head_infs = cand.head.iter().filter(|v| v.is_infinite()).count();
                panic!("{} head contains non-finite (nans={head_nans}, infs={head_infs}){first_bad}", prec.as_str());
            }
            assert_eq!(cand.boundaries.len(), 35);
            let cmp = summarize_head_diff(&cand.head, &exact_run.head, cand.elapsed_ms, exact_run.elapsed_ms);
            let b0_info = if let Some(b0) = cand.boundaries.get("block-0") {
                let (cnt, mx, sq, ma) = b0.iter().zip(&exact_run.boundaries["block-0"]).fold((0usize, 0u32, 0.0f64, 0.0f32), |(cnt, mx, sq, ma), (&a, &b)| {
                    let u = if (a ^ b) & 0x80 == 0 {
                        (a as i32 - b as i32).unsigned_abs()
                    } else {
                        ((a & 0x7f) as u32) + ((b & 0x7f) as u32)
                    };
                    let d = (e4m3_to_f32_zero_nan(a) - e4m3_to_f32_zero_nan(b)).abs();
                    (cnt + usize::from(a != b), mx.max(u), sq + f64::from(d) * f64::from(d), ma.max(d))
                });
                let b0_rmse = (sq / b0.len() as f64).sqrt();
                format!("block0_diff={cnt}/{} (max_e4_ulp={mx} rmse={b0_rmse:.4} max_abs={ma:.4})", b0.len())
            } else {
                "block0=skipped".into()
            };
            let b0_max = exact_run.boundaries["block-0"].iter().map(|&x| e4m3_to_f32_zero_nan(x).abs()).fold(0.0f32, f32::max);
            let head_max = exact_run.head.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
            eprintln!(
                "nr 31-block 320x320 [{}]: exact={:.2} ms cand={:.2} ms dispatches={} pool={:.1} MiB block0_max={b0_max:.2} {b0_info} exact_head_max={head_max:.1} max_abs={:.4} rmse={:.5} psnr={:.2} dB",
                prec.as_str(),
                cmp.exact_ms,
                cmp.fast_ms,
                cand.dispatches,
                cand.pool_bytes as f64 / (1024.0 * 1024.0),
                cmp.max_abs,
                cmp.rmse,
                cmp.psnr_db,
            );
        }

        // Verify post-upscale hook inside CommandList::upscale_temporal across 2 frames for fast and int8.
        let make_tex = |w: u64, h: u32, fmt: u32, flags: u32, label: &str| {
            let desc = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: w,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Format: fmt,
                Layout: 0,
                Flags: flags,
                ..Default::default()
            };
            let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
            Resource::new_committed_default(&desc, &hp, label).unwrap()
        };
        let q = Queue::new(ListType::Direct, "nr_hook_q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let rtv_uav = resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS;
        let color = make_tex(64, 64, 10, rtv_uav, "nr-c");
        let depth = make_tex(64, 64, 41, rtv_uav, "nr-d");
        let motion = make_tex(64, 64, 34, rtv_uav, "nr-m");
        let out = make_tex(64, 64, 10, rtv_uav, "nr-o");
        for (prec, ctx_id) in [(NrPrecision::Fast, 0x51a0u64), (NrPrecision::Int8, 0x51a1u64)] {
            if kernels().unwrap().check_precision(prec).is_err() {
                continue;
            }
            let mut cfg = NrConfig::default();
            cfg.enabled = true;
            cfg.model_dir = Some(dir31.clone());
            cfg.verify_hashes = false;
            cfg.precision = prec;
            let engine = Arc::new(Engine::from_config(cfg).unwrap());
            set_test_engine(Some(engine));
            for frame in 0..2 {
                cl.begin(&alloc).unwrap();
                let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [64, 64]);
                p.context_id = ctx_id;
                p.reset = frame == 0;
                cl.upscale_temporal(&p).expect("upscale_temporal with NR hook");
                cl.close().unwrap();
                let _ = q.execute_command_lists(&mut [&mut cl]);
                q.wait_idle();
            }
            evict_context(ctx_id);
            set_test_engine(None);
        }
    }

    // 71-block fast load & 1-frame check (33x33 -> 320x320)
    if kernels().unwrap().fast.is_ok() {
        let dir71 = temp_dir("m71");
        write_synthetic_model(&dir71, 71, 99).unwrap();
        let mut s71 = Session::open(&dir71, true).expect("load 71-block synthetic model");
        let b512 = s71.bench(512, 512, NrPrecision::Fast, 1, 3).expect("bench 71-block 512");
        eprintln!(
            "nr 71-block 512x512 (field {}x{}): dispatches={} weights={:.1} MiB pool={:.1} MiB peak={:.1} MiB min={:.2} ms med={:.2} ms",
            b512.geometry.full_width,
            b512.geometry.full_height,
            b512.dispatches,
            b512.weight_bytes as f64 / (1024.0 * 1024.0),
            b512.pool_bytes as f64 / (1024.0 * 1024.0),
            b512.peak_live_bytes as f64 / (1024.0 * 1024.0),
            b512.min_ms,
            b512.median_ms,
        );
        if std::env::var_os("PORT_NR_BENCH").is_some() {
            for prec in [NrPrecision::Fast, NrPrecision::Int8, NrPrecision::MxInt8] {
                if kernels().unwrap().check_precision(prec).is_err() {
                    continue;
                }
                for (bw, bh) in [(512, 512), (1280, 720), (1920, 1080)] {
                    let br = s71.bench(bw, bh, prec, 2, 5).expect("bench 71-block");
                    eprintln!(
                        "nr 71-block [{}] {bw}x{bh} (field {}x{}): dispatches={} weights={:.1} MiB pool={:.1} MiB min={:.2} ms med={:.2} ms",
                        prec.as_str(),
                        br.geometry.full_width,
                        br.geometry.full_height,
                        br.dispatches,
                        br.weight_bytes as f64 / (1024.0 * 1024.0),
                        br.pool_bytes as f64 / (1024.0 * 1024.0),
                        br.min_ms,
                        br.median_ms,
                    );
                }
                for (bw, bh) in [(512, 512), (1280, 720), (1920, 1080)] {
                    let br = sess.bench(bw, bh, prec, 2, 5).expect("bench 31-block");
                    eprintln!(
                        "nr 31-block [{}] {bw}x{bh} (field {}x{}): dispatches={} weights={:.1} MiB pool={:.1} MiB min={:.2} ms med={:.2} ms",
                        prec.as_str(),
                        br.geometry.full_width,
                        br.geometry.full_height,
                        br.dispatches,
                        br.weight_bytes as f64 / (1024.0 * 1024.0),
                        br.pool_bytes as f64 / (1024.0 * 1024.0),
                        br.min_ms,
                        br.median_ms,
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir71);
    }

    let _ = std::fs::remove_dir_all(&dir31);
}

#[test]
fn int8_mxint8_and_fused_kernels_match_reference() {
    let ks = kernels().expect("compile NR MSL");
    // 1. Verify fused kernels stay within 16 KB threadgroup memory (2+ TGs/core on Apple Silicon).
    if ks.fast.is_ok() {
        for id in [
            PsoId::FastFusedBlock32,
            PsoId::FastFusedMlpExpert,
            PsoId::FastFusedMlpS512,
            PsoId::FastFusedNormWinAttn,
            PsoId::FastGlobAttn,
        ] {
            let tg = ks.pso(id).unwrap().staticThreadgroupMemoryLength();
            assert!(tg <= 16384, "{id:?} TG memory {tg} > 16384");
        }
    }
    if ks.int8.is_ok() {
        for id in [
            PsoId::FusedBlock32I8,
            PsoId::FusedMlpExpertI8,
            PsoId::FusedNormWinAttnI8,
        ] {
            let tg = ks.pso(id).unwrap().staticThreadgroupMemoryLength();
            assert!(tg <= 16384, "{id:?} TG memory {tg} > 16384");
        }
    }

    let mut rng = Xorshift(0x55aa_1357);
    let mut small_e4 = || -> u8 {
        let r = rng.next();
        let sign = ((r >> 7) & 1) as u8;
        let exp = 3 + (r & 3) as u8; // 2^-4 .. 2^-1
        let man = ((r >> 2) & 7) as u8;
        (sign << 7) | (exp << 3) | man
    };

    // 2. INT8 & MXINT8 GEMM accuracy vs exact CPU reference (normal + 16x ViT-style outlier channel).
    for (label, rows, k, n, outlier) in [
        ("normal 96x64x32", 96u32, 64u32, 32u32, false),
        ("normal 96x128x64", 96, 128, 64, false),
        ("narrow 128x1024x128", 128, 1024, 128, false),
        ("outlier16x 128x1024x128", 128, 1024, 128, true),
    ] {
        let mut a_e4: Vec<u8> = (0..(rows * k) as usize).map(|_| small_e4()).collect();
        if outlier {
            for r in 0..rows as usize {
                // Inject one large E4M3 outlier (16.0 = 0x58) per row to test dynamic range.
                a_e4[r * k as usize + 7] = 0x58;
            }
        }
        let b_e4: Vec<u8> = (0..(n * k) as usize).map(|_| small_e4()).collect();
        let a_f16: Vec<u16> = a_e4.iter().map(|&c| f16_bits(e4m3_to_f32_zero_nan(c))).collect();
        let res_f16: Vec<u16> = (0..(rows * n) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
        let aux_f16: Vec<u16> = (0..n as usize).map(|_| 0x3800u16).collect();
        let mut ref_out = vec![0.0f32; (rows * n) as usize];
        for r in 0..rows as usize {
            for c in 0..n as usize {
                let init = round_f16(f16_to_f32(res_f16[r * n as usize + c]) * 0.5);
                let v = ref_gemm_fp8_element(&a_e4[r * k as usize..(r + 1) * k as usize], &b_e4[c * k as usize..(c + 1) * k as usize], k as usize, 0, init);
                ref_out[r * n as usize + c] = mp_cubic_silu(v);
            }
        }

        let (tidx, bm, bn) = select_mpp_tile(rows, n);
        let ba_f16 = to_buf(&a_f16, "q_af16");
        let bres = to_buf(&res_f16, "q_res");
        let baux = to_buf(&aux_f16, "q_aux");

        let mut i8_rmse_opt = None;
        if ks.int8.is_ok() {
            let mut bq = vec![0u8; (n * k) as usize];
            let mut bs = vec![0u8; n as usize * 4];
            quantize_e4m3_to_i8_per_row(&b_e4, n as usize, k as usize, &mut bq, &mut bs);
            let bbq = to_buf(&bq, "i8_bq");
            let bbs = to_buf(&bs, "i8_bs");
            let baq = alloc_shared_buf((rows * k) as usize, "i8_aq").unwrap();
            let bas = alloc_shared_buf(rows as usize * 4, "i8_as").unwrap();
            let bout = alloc_shared_buf((rows * n) as usize * 2, "i8_out").unwrap();
            let qp = NrQuantParams { in_va: ba_f16.0.gpuAddress(), out_va: baq.0.gpuAddress(), scale_va: bas.0.gpuAddress(), rows, k, in_stride: k, out_stride: k, batches: 1, _pad0: 0 };
            if k <= 512 {
                run_single(ks.pso(PsoId::QuantI8Sg).unwrap(), &qp, MTLSize { width: rows.div_ceil(4) as usize, height: 1, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            } else {
                run_single(ks.pso(PsoId::QuantI8Tg).unwrap(), &qp, MTLSize { width: rows as usize, height: 1, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            }
            let gp = NrGemmI8Params {
                a_va: baq.0.gpuAddress(), a_s_va: bas.0.gpuAddress(), b_va: bbq.0.gpuAddress(), b_s_va: bbs.0.gpuAddress(),
                out_va: bout.0.gpuAddress(), res_va: bres.0.gpuAddress(), aux_va: baux.0.gpuAddress(),
                rows, k, n, input_stride: k, output_stride: n, batches: 1,
                flags: F_RESIDUAL | F_SCALE_RESIDUAL | F_SILU, _pad0: 0,
            };
            run_single(ks.pso(PsoId::GemmI8(tidx)).unwrap(), &gp, MTLSize { width: n.div_ceil(bn) as usize, height: rows.div_ceil(bm) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            let got: Vec<u16> = from_buf(&bout, (rows * n) as usize);
            let mut sum_sq = 0.0f64;
            for i in 0..ref_out.len() {
                let gv = f16_to_f32(got[i]);
                assert!(gv.is_finite());
                let d = f64::from(gv - ref_out[i]);
                sum_sq += d * d;
            }
            let rmse = (sum_sq / ref_out.len() as f64).sqrt();
            i8_rmse_opt = Some(rmse);
            eprintln!("  int8   gemm [{label}]: rmse={rmse:.5}");
            assert!(rmse < if outlier { 1.0 } else { 0.08 }, "int8 gemm [{label}] rmse={rmse}");
            for b in [bbq, bbs, baq, bas, bout] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
        }

        if ks.mxint8.is_ok() {
            let mut bq = vec![0u8; (n * k) as usize];
            let mut bs = vec![0u8; (n * (k / 32)) as usize];
            quantize_e4m3_to_mxi8_block32(&b_e4, n as usize, k as usize, &mut bq, &mut bs);
            let bbq = to_buf(&bq, "mx_bq");
            let bbs = to_buf(&bs, "mx_bs");
            let baq = alloc_shared_buf((rows * k) as usize, "mx_aq").unwrap();
            let bas = alloc_shared_buf((rows * (k / 32)) as usize, "mx_as").unwrap();
            let bout = alloc_shared_buf((rows * n) as usize * 2, "mx_out").unwrap();
            let qp = NrQuantParams { in_va: ba_f16.0.gpuAddress(), out_va: baq.0.gpuAddress(), scale_va: bas.0.gpuAddress(), rows, k, in_stride: k, out_stride: k, batches: 1, _pad0: 0 };
            run_single(ks.pso(PsoId::QuantMxI8).unwrap(), &qp, MTLSize { width: (rows * (k / 32)).div_ceil(4) as usize, height: 1, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            let gp = NrGemmI8Params {
                a_va: baq.0.gpuAddress(), a_s_va: bas.0.gpuAddress(), b_va: bbq.0.gpuAddress(), b_s_va: bbs.0.gpuAddress(),
                out_va: bout.0.gpuAddress(), res_va: bres.0.gpuAddress(), aux_va: baux.0.gpuAddress(),
                rows, k, n, input_stride: k, output_stride: n, batches: 1,
                flags: F_RESIDUAL | F_SCALE_RESIDUAL | F_SILU, _pad0: 0,
            };
            run_single(ks.pso(PsoId::GemmMxI8(tidx)).unwrap(), &gp, MTLSize { width: n.div_ceil(bn) as usize, height: rows.div_ceil(bm) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            let got: Vec<u16> = from_buf(&bout, (rows * n) as usize);
            let mut sum_sq = 0.0f64;
            for i in 0..ref_out.len() {
                let gv = f16_to_f32(got[i]);
                assert!(gv.is_finite());
                let d = f64::from(gv - ref_out[i]);
                sum_sq += d * d;
            }
            let rmse = (sum_sq / ref_out.len() as f64).sqrt();
            eprintln!("  mxint8 gemm [{label}]: rmse={rmse:.5}");
            // Note: on outlier16x (16.0 is an exact power of 2, so UE8M0 chooses 2^-2 = 0.25 for
            // block 0, leaving blocks 1..31 untouched, plus Ada F13 reference truncation bias).
            assert!(rmse < if outlier { 0.30 } else { 0.02 }, "mxint8 gemm [{label}] rmse={rmse}");
            if outlier {
                if let Some(i8_r) = i8_rmse_opt {
                    assert!(rmse < i8_r * 0.45, "expected mxint8 ({rmse}) << int8 ({i8_r}) on outlier");
                }
            }
            for b in [bbq, bbs, baq, bas, bout] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
        }
        for b in [ba_f16, bres, baux] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
    }

    // 3. Fused norm + window attention (fast & int8) vs exact (norm + attend) with shift=(4,4) and -Inf priors.
    let (w, h, heads) = (12u32, 12u32, 2u32);
    let ch = heads * 32;
    let qkv_f16: Vec<u16> = (0..(w * h * ch * 3) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
    let scales = vec![1.5f32; heads as usize];
    let mut prior: Vec<u16> = (0..(heads * 64 * 64) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
    prior[5] = 0xfc00;
    let bq = to_buf(&qkv_f16, "fw_qkv");
    let bs = to_buf(&scales, "fw_sc");
    let bp = to_buf(&prior, "fw_pr");
    let bnorm = alloc_shared_buf((w * h * ch * 3) as usize, "fw_norm").unwrap();
    let bo_ex = alloc_shared_buf((w * h * ch) as usize, "fw_ex").unwrap();
    let np = NrNormParams { qkv_va: bq.0.gpuAddress(), scale_va: bs.0.gpuAddress(), out_va: bnorm.0.gpuAddress(), tokens: w * h, padded_tokens: w * h, heads, channels: ch };
    run_single(ks.pso(PsoId::WindowNorm).unwrap(), &np, MTLSize { width: (w * h * heads).div_ceil(256) as usize, height: 1, depth: 1 }, MTLSize { width: 256, height: 1, depth: 1 });
    let wx = (w + 4).div_ceil(8);
    let wy = (h + 4).div_ceil(8);
    let wp = NrWinAttnParams { qkv_va: bnorm.0.gpuAddress(), prior_va: bp.0.gpuAddress(), out_va: bo_ex.0.gpuAddress(), width: w, height: h, channels: ch, heads, shift_x: 4, shift_y: 4, windows_x: wx, window_count: wx * wy };
    run_single(ks.pso(PsoId::ExactWinAttn).unwrap(), &wp, MTLSize { width: heads as usize, height: (wx * wy) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
    let ref_win: Vec<f32> = from_buf::<u8>(&bo_ex, (w * h * ch) as usize).into_iter().map(e4m3_to_f32_zero_nan).collect();

    if ks.fast.is_ok() {
        let bo = alloc_shared_buf((w * h * ch) as usize, "fw_fa").unwrap();
        let fp = NrFusedWinAttnParams { qkv_va: bq.0.gpuAddress(), scale_va: bs.0.gpuAddress(), prior_va: bp.0.gpuAddress(), out_va: bo.0.gpuAddress(), width: w, height: h, channels: ch, heads, shift_x: 4, shift_y: 4, windows_x: wx, window_count: wx * wy };
        run_single(ks.pso(PsoId::FastFusedNormWinAttn).unwrap(), &fp, MTLSize { width: heads as usize, height: (wx * wy) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let got: Vec<u8> = from_buf(&bo, ref_win.len());
        let rmse = (got.iter().zip(&ref_win).map(|(&g, &r)| f64::from(e4m3_to_f32_zero_nan(g) - r).powi(2)).sum::<f64>() / ref_win.len() as f64).sqrt();
        eprintln!("  fused norm+winattn [fast]: rmse={rmse:.5}");
        assert!(rmse < 0.03, "fused norm+winattn fast rmse={rmse}");
        crate::metal::queue::defer_release_all(DeferredBuf(bo));
    }
    if ks.int8.is_ok() {
        let bo = alloc_shared_buf((w * h * ch) as usize * 2, "fw_i8").unwrap();
        let fp = NrFusedWinAttnParams { qkv_va: bq.0.gpuAddress(), scale_va: bs.0.gpuAddress(), prior_va: bp.0.gpuAddress(), out_va: bo.0.gpuAddress(), width: w, height: h, channels: ch, heads, shift_x: 4, shift_y: 4, windows_x: wx, window_count: wx * wy };
        run_single(ks.pso(PsoId::FusedNormWinAttnI8).unwrap(), &fp, MTLSize { width: heads as usize, height: (wx * wy) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let got: Vec<u16> = from_buf(&bo, ref_win.len());
        let rmse = (got.iter().zip(&ref_win).map(|(&g, &r)| f64::from(f16_to_f32(g) - r).powi(2)).sum::<f64>() / ref_win.len() as f64).sqrt();
        eprintln!("  fused norm+winattn [int8]: rmse={rmse:.5}");
        assert!(rmse < 0.03, "fused norm+winattn int8 rmse={rmse}");
        crate::metal::queue::defer_release_all(DeferredBuf(bo));
    }
    for b in [bq, bs, bp, bnorm, bo_ex] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }

    // 4. Fused global ViT attention (int8) vs exact (global_norm + global_attend).
    if ks.int8.is_ok() {
        let (toks, pad, gh) = (75u32, 128u32, 2u32);
        let gc = gh * 32;
        let gqkv: Vec<u16> = (0..(toks * gc * 3) as usize).map(|_| f16_bits(e4m3_to_f32_zero_nan(small_e4()))).collect();
        let gsc = vec![1.0f32; gh as usize];
        let bgq = to_buf(&gqkv, "fg_qkv");
        let bgs = to_buf(&gsc, "fg_sc");
        let bgn = alloc_shared_buf((pad * gc * 3) as usize, "fg_n").unwrap();
        let bge = alloc_shared_buf((toks * gc) as usize, "fg_ex").unwrap();
        let bgi = alloc_shared_buf((toks * gc) as usize * 2, "fg_i8").unwrap();
        let np = NrNormParams { qkv_va: bgq.0.gpuAddress(), scale_va: bgs.0.gpuAddress(), out_va: bgn.0.gpuAddress(), tokens: toks, padded_tokens: pad, heads: gh, channels: gc };
        run_single(ks.pso(PsoId::GlobalNorm).unwrap(), &np, MTLSize { width: (pad * gh).div_ceil(256) as usize, height: 1, depth: 1 }, MTLSize { width: 256, height: 1, depth: 1 });
        let gp = NrGlobAttnParams { qkv_va: bgn.0.gpuAddress(), out_va: bge.0.gpuAddress(), tokens: toks, padded_tokens: pad, heads: gh, channels: gc, _pad0: 0, _pad1: 0 };
        run_single(ks.pso(PsoId::ExactGlobAttn).unwrap(), &gp, MTLSize { width: gh as usize, height: toks.div_ceil(16) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let fp = NrFusedWinAttnParams { qkv_va: bgq.0.gpuAddress(), scale_va: bgs.0.gpuAddress(), out_va: bgi.0.gpuAddress(), width: toks, height: pad, channels: gc, heads: gh, ..Default::default() };
        run_single(ks.pso(PsoId::FusedGlobAttnI8).unwrap(), &fp, MTLSize { width: gh as usize, height: toks.div_ceil(32) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let re: Vec<f32> = from_buf::<u8>(&bge, (toks * gc) as usize).into_iter().map(e4m3_to_f32_zero_nan).collect();
        let gi: Vec<u16> = from_buf(&bgi, re.len());
        let rmse = (gi.iter().zip(&re).map(|(&g, &r)| f64::from(f16_to_f32(g) - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
        eprintln!("  fused globattn     [int8]: rmse={rmse:.5}");
        assert!(rmse < 0.03, "fused globattn int8 rmse={rmse}");
        for b in [bgq, bgs, bgn, bge, bgi] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
    }

    // 5. Fused MLPs (expert fast/int8 and s512 fast) vs exact 2-step GEMM.
    if ks.fast.is_ok() {
        let (rows, ch, e) = (80u32, 64u32, 2u32);
        let x: Vec<u8> = (0..(rows * ch) as usize).map(|_| small_e4()).collect();
        let w1: Vec<u8> = (0..(e * 128 * ch) as usize).map(|_| small_e4()).collect();
        let w2: Vec<u8> = (0..(e * 32 * 128) as usize).map(|_| small_e4()).collect();
        let bx = to_buf(&x, "fm_x");
        let bw1 = to_buf(&w1, "fm_w1");
        let bw2 = to_buf(&w2, "fm_w2");
        let bmid = alloc_shared_buf((rows * e * 128) as usize, "fm_mid").unwrap();
        let bex = alloc_shared_buf((rows * ch) as usize, "fm_ex").unwrap();
        let bfa = alloc_shared_buf((rows * ch) as usize, "fm_fa").unwrap();
        let p1 = NrGemmFp8Params { a_va: bx.0.gpuAddress(), b_va: bw1.0.gpuAddress(), out_e4_va: bmid.0.gpuAddress(), rows, k: ch, n: 128, input_stride: ch, output_stride: e * 128, batches: e, flags: F_SILU | F_QUANTIZE | F_BROADCAST_INPUT, ..Default::default() };
        let p2 = NrGemmFp8Params { a_va: bmid.0.gpuAddress(), b_va: bw2.0.gpuAddress(), out_e4_va: bex.0.gpuAddress(), rows, k: 128, n: 32, input_stride: e * 128, output_stride: ch, batches: e, flags: F_QUANTIZE, ..Default::default() };
        run_single(ks.pso(PsoId::ExactGemmFp8).unwrap(), &p1, MTLSize { width: (e * 8) as usize, height: rows.div_ceil(16) as usize, depth: 1 }, MTLSize { width: 16, height: 16, depth: 1 });
        run_single(ks.pso(PsoId::ExactGemmFp8).unwrap(), &p2, MTLSize { width: (e * 2) as usize, height: rows.div_ceil(16) as usize, depth: 1 }, MTLSize { width: 16, height: 16, depth: 1 });
        let mp = NrFusedMlpParams { in_va: bx.0.gpuAddress(), w1_va: bw1.0.gpuAddress(), w2_va: bw2.0.gpuAddress(), out_va: bfa.0.gpuAddress(), rows, k: ch, hidden: 128, n: 32, input_stride: ch, output_stride: ch, batches: e, ..Default::default() };
        run_single(ks.pso(PsoId::FastFusedMlpExpert).unwrap(), &mp, MTLSize { width: e as usize, height: rows.div_ceil(64) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let re: Vec<f32> = from_buf::<u8>(&bex, (rows * ch) as usize).into_iter().map(e4m3_to_f32_zero_nan).collect();
        let gf: Vec<u8> = from_buf(&bfa, re.len());
        let rmse = (gf.iter().zip(&re).map(|(&g, &r)| f64::from(e4m3_to_f32_zero_nan(g) - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
        eprintln!("  fused mlp expert   [fast]: rmse={rmse:.5}");
        assert!(rmse < 0.15, "fused mlp expert fast rmse={rmse}");

        if ks.int8.is_ok() {
            let xf16: Vec<u16> = x.iter().map(|&c| f16_bits(e4m3_to_f32_zero_nan(c))).collect();
            let mut w1q = vec![0u8; w1.len()];
            let mut w1s = vec![0u8; (e * 128) as usize * 4];
            let mut w2q = vec![0u8; w2.len()];
            let mut w2s = vec![0u8; (e * 32) as usize * 4];
            quantize_e4m3_to_i8_per_row(&w1, (e * 128) as usize, ch as usize, &mut w1q, &mut w1s);
            quantize_e4m3_to_i8_per_row(&w2, (e * 32) as usize, 128, &mut w2q, &mut w2s);
            let bxf = to_buf(&xf16, "fmi_xf");
            let bxq = alloc_shared_buf(x.len(), "fmi_xq").unwrap();
            let bxs = alloc_shared_buf(rows as usize * 4, "fmi_xs").unwrap();
            let bw1q = to_buf(&w1q, "fmi_w1q");
            let bw1s = to_buf(&w1s, "fmi_w1s");
            let bw2q = to_buf(&w2q, "fmi_w2q");
            let bw2s = to_buf(&w2s, "fmi_w2s");
            let bi8 = alloc_shared_buf(re.len() * 2, "fmi_o").unwrap();
            let qp = NrQuantParams { in_va: bxf.0.gpuAddress(), out_va: bxq.0.gpuAddress(), scale_va: bxs.0.gpuAddress(), rows, k: ch, in_stride: ch, out_stride: ch, batches: 1, _pad0: 0 };
            run_single(ks.pso(PsoId::QuantI8Sg).unwrap(), &qp, MTLSize { width: rows.div_ceil(4) as usize, height: 1, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            let mpi = NrFusedMlpParams { in_va: bxq.0.gpuAddress(), in_s_va: bxs.0.gpuAddress(), w1_va: bw1q.0.gpuAddress(), w2_va: bw2q.0.gpuAddress(), w1_s_va: bw1s.0.gpuAddress(), w2_s_va: bw2s.0.gpuAddress(), out_va: bi8.0.gpuAddress(), rows, k: ch, hidden: 128, n: 32, input_stride: ch, output_stride: ch, batches: e, ..Default::default() };
            run_single(ks.pso(PsoId::FusedMlpExpertI8).unwrap(), &mpi, MTLSize { width: e as usize, height: rows.div_ceil(64) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
            let gi: Vec<u16> = from_buf(&bi8, re.len());
            // Also compare against a pure FP32 2-layer MLP (no E4M3 hidden truncation) to separate
            // real INT8 error from exact's intermediate E4M3 rounding.
            let mut ref_fp32 = vec![0.0f32; re.len()];
            for r in 0..rows as usize {
                for b in 0..e as usize {
                    let mut h = [0.0f32; 128];
                    for m in 0..128 {
                        let mut acc = 0.0f32;
                        for kk in 0..ch as usize {
                            acc += e4m3_to_f32_zero_nan(x[r * ch as usize + kk])
                                * e4m3_to_f32_zero_nan(w1[(b * 128 + m) * ch as usize + kk]);
                        }
                        h[m] = mp_cubic_silu(round_f16(acc));
                    }
                    for c in 0..32 {
                        let mut acc = 0.0f32;
                        for m in 0..128 {
                            acc += h[m] * e4m3_to_f32_zero_nan(w2[(b * 32 + c) * 128 + m]);
                        }
                        ref_fp32[r * ch as usize + b * 32 + c] = acc;
                    }
                }
            }
            let rmse_ex = (gi.iter().zip(&re).map(|(&g, &r)| f64::from(f16_to_f32(g) - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
            let rmse_fp32 = (gi.iter().zip(&ref_fp32).map(|(&g, &r)| f64::from(f16_to_f32(g) - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
            let ex_vs_fp32 = (re.iter().zip(&ref_fp32).map(|(&g, &r)| f64::from(g - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
            eprintln!("  fused mlp expert   [int8]: rmse_vs_exact={rmse_ex:.5} rmse_vs_fp32={rmse_fp32:.5} (exact_vs_fp32={ex_vs_fp32:.5})");
            assert!(rmse_fp32 < 0.15 && rmse_fp32 < ex_vs_fp32, "fused mlp expert int8 vs fp32 rmse={rmse_fp32} (exact={ex_vs_fp32})");
            for b in [bxf, bxq, bxs, bw1q, bw1s, bw2q, bw2s, bi8] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
        }
        for b in [bx, bw1, bw2, bmid, bex, bfa] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }

        // s512 fused MLP (64 -> 256 -> 64, 8 branches, rows = 80)
        let (rows, e) = (80u32, 8u32);
        let x: Vec<u8> = (0..(rows * 512) as usize).map(|_| small_e4()).collect();
        let w1: Vec<u8> = (0..(e * 256 * 64) as usize).map(|_| small_e4()).collect();
        let w2: Vec<u8> = (0..(e * 64 * 256) as usize).map(|_| small_e4()).collect();
        let bx = to_buf(&x, "fs_x");
        let bw1 = to_buf(&w1, "fs_w1");
        let bw2 = to_buf(&w2, "fs_w2");
        let bmid = alloc_shared_buf((rows * 2048) as usize, "fs_mid").unwrap();
        let bex = alloc_shared_buf((rows * 512) as usize, "fs_ex").unwrap();
        let bfa = alloc_shared_buf((rows * 512) as usize, "fs_fa").unwrap();
        let p1 = NrGemmFp8Params { a_va: bx.0.gpuAddress(), b_va: bw1.0.gpuAddress(), out_e4_va: bmid.0.gpuAddress(), rows, k: 64, n: 256, input_stride: 512, output_stride: 2048, batches: e, flags: F_SILU | F_QUANTIZE, ..Default::default() };
        let p2 = NrGemmFp8Params { a_va: bmid.0.gpuAddress(), b_va: bw2.0.gpuAddress(), out_e4_va: bex.0.gpuAddress(), rows, k: 256, n: 64, input_stride: 2048, output_stride: 512, batches: e, flags: F_QUANTIZE, ..Default::default() };
        run_single(ks.pso(PsoId::ExactGemmFp8).unwrap(), &p1, MTLSize { width: (e * 16) as usize, height: rows.div_ceil(16) as usize, depth: 1 }, MTLSize { width: 16, height: 16, depth: 1 });
        run_single(ks.pso(PsoId::ExactGemmFp8).unwrap(), &p2, MTLSize { width: (e * 4) as usize, height: rows.div_ceil(16) as usize, depth: 1 }, MTLSize { width: 16, height: 16, depth: 1 });
        let mp = NrFusedMlpParams { in_va: bx.0.gpuAddress(), w1_va: bw1.0.gpuAddress(), w2_va: bw2.0.gpuAddress(), out_va: bfa.0.gpuAddress(), rows, k: 64, hidden: 256, n: 64, input_stride: 512, output_stride: 512, batches: e, ..Default::default() };
        run_single(ks.pso(PsoId::FastFusedMlpS512).unwrap(), &mp, MTLSize { width: e as usize, height: rows.div_ceil(64) as usize, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
        let re: Vec<f32> = from_buf::<u8>(&bex, (rows * 512) as usize).into_iter().map(e4m3_to_f32_zero_nan).collect();
        let gf: Vec<u8> = from_buf(&bfa, re.len());
        let rmse = (gf.iter().zip(&re).map(|(&g, &r)| f64::from(e4m3_to_f32_zero_nan(g) - r).powi(2)).sum::<f64>() / re.len() as f64).sqrt();
        eprintln!("  fused mlp s512     [fast]: rmse={rmse:.5}");
        assert!(rmse < 0.25, "fused mlp s512 fast rmse={rmse}");
        for b in [bx, bw1, bw2, bmid, bex, bfa] { crate::metal::queue::defer_release_all(DeferredBuf(b)); }
    }
}
