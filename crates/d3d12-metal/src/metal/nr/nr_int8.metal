// OpenDLSS-NR INT8 (Metal 4.0+, M5 Apple10 NAX target) and MXINT8 (Metal 4.1 27.3+)
// MPP TensorOps kernels (concatenated after nr_common.metal).
//
// - `int8` path (#if defined(__HAVE_TENSOR__)): zero dependency on FP8 types, so it
//   compiles on macOS/iOS 26.0+ Metal 4.0 as well as Metal 4.1. Uses per-output-channel
//   symmetric int8 weights and dynamic per-row symmetric int8 activations with
//   `int8_t x int8_t -> int32_t` matmul2d (2x FP16 rate on Apple10 NAX).
// - `mxint8` path (#if defined(__HAVE_TENSOR_MULTIPLANE__)): uses Metal 4.1 OCP MXINT8
//   (`tensor_blockwise<tensor_plane_scales, device metal_fp8_ue8m0_format, 32, 1>`)
//   with `int8_t x int8_t -> half` matmul2d for block-32 exponent resilience on ViT
//   layers with activation outliers.

#if defined(__HAVE_TENSOR__)

constexpr constant int NR_I8_DYN_K = tensor_ops::dynamic_length_v<int>;

static inline int8_t nr_q_i8(float v, float inv_scale) {
    float q = rint(clamp(v * inv_scale, -127.0f, 127.0f));
    return int8_t(int(q));
}

// Saturate to [-lim, +lim] and replace NaN with 0 so INT8/MXINT8 inter-layer F16
// state never overflows to Inf (which would turn SiLU(-Inf) or Inf*0 into NaN)
// and matches E4M3FN's [-448, +448] clamp where the reference graph writes E4.
static inline half nr_sat_h(float v, float lim) {
    return isnan(v) ? half(0.0h) : half(clamp(v, -lim, lim));
}

static inline half4 nr_sat_h4(half4 v, half lim) {
    return select(clamp(v, half4(-lim), half4(lim)), half4(0.0h), isnan(v));
}

// ---- Dynamic per-row symmetric INT8 quantizer (half -> int8_t + f32 scale) ----
// 1 TG = 128 threads = 4 simdgroups; 1 simdgroup per (row, batch) when K <= 512,
// or 1 TG per (row, batch) when K > 512.

kernel void nr_quant_f16_to_i8_sg(
    constant NrQuantParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint id = (tgid.x + tgid.y * 65535u) * 4u + sgid;
    uint total = p.rows * p.batches;
    if (id >= total) return;
    uint row = id / p.batches;
    uint batch = id % p.batches;
    device const half* src = reinterpret_cast<device const half*>(p.in_va)
        + ulong(row) * ulong(p.in_stride) + ulong(batch * p.k);
    device int8_t* dst = reinterpret_cast<device int8_t*>(p.out_va)
        + ulong(row) * ulong(p.out_stride) + ulong(batch * p.k);

    float amax = 0.0f;
    for (uint c = lane; c < p.k; c += 32u) {
        amax = max(amax, fabs(float(src[c])));
    }
    amax = simd_max(amax);
    bool valid = amax > 0.0f && isfinite(amax);
    float scale = valid ? (amax * (1.0f / 127.0f)) : 0.0f;
    float inv_s = valid ? (127.0f / amax) : 0.0f;
    if (lane == 0u) {
        reinterpret_cast<device float*>(p.scale_va)[ulong(row) * ulong(p.batches) + ulong(batch)] = scale;
    }
    for (uint c = lane; c < p.k; c += 32u) {
        dst[c] = nr_q_i8(float(src[c]), inv_s);
    }
}

kernel void nr_quant_f16_to_i8_tg(
    constant NrQuantParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint id = tgid.x + tgid.y * 65535u;
    uint total = p.rows * p.batches;
    if (id >= total) return;
    uint row = id / p.batches;
    uint batch = id % p.batches;
    device const half* src = reinterpret_cast<device const half*>(p.in_va)
        + ulong(row) * ulong(p.in_stride) + ulong(batch * p.k);
    device int8_t* dst = reinterpret_cast<device int8_t*>(p.out_va)
        + ulong(row) * ulong(p.out_stride) + ulong(batch * p.k);

    threadgroup float sg_max[4];
    float amax = 0.0f;
    for (uint c = tid; c < p.k; c += 128u) {
        amax = max(amax, fabs(float(src[c])));
    }
    amax = simd_max(amax);
    if (lane == 0u) sg_max[sgid] = amax;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    amax = max(max(sg_max[0], sg_max[1]), max(sg_max[2], sg_max[3]));
    bool valid = amax > 0.0f && isfinite(amax);
    float scale = valid ? (amax * (1.0f / 127.0f)) : 0.0f;
    float inv_s = valid ? (127.0f / amax) : 0.0f;
    if (tid == 0u) {
        reinterpret_cast<device float*>(p.scale_va)[ulong(row) * ulong(p.batches) + ulong(batch)] = scale;
    }
    for (uint c = tid; c < p.k; c += 128u) {
        dst[c] = nr_q_i8(float(src[c]), inv_s);
    }
}

// ---- Standalone INT8 GEMM (int8_t x int8_t -> int32_t -> rescaled half) ----

template <int BM, int BN>
static inline void nr_gemm_i8_impl(
    constant NrGemmI8Params& p,
    uint3 tgid,
    uint tid,
    threadgroup half* tmp)
{
    uint col_groups = (p.n + uint(BN) - 1u) / uint(BN);
    uint batch = tgid.x / col_groups;
    uint cg = tgid.x % col_groups;
    uint tile_m = (tgid.y + tgid.z * 65535u) * uint(BM);
    uint tile_n = cg * uint(BN);
    if (batch >= p.batches || tile_m >= p.rows || tile_n >= p.n) return;

    const bool bcast = (p.flags & NR_F_BROADCAST_INPUT) != 0u;
    const uint a_col = bcast ? 0u : (batch * p.k);
    const uint a_sb = bcast ? 0u : batch;
    const uint a_s_stride = bcast ? 1u : p.batches;

    device int8_t* a_ptr = reinterpret_cast<device int8_t*>(p.a_va);
    device int8_t* b_ptr = reinterpret_cast<device int8_t*>(p.b_va) + ulong(batch) * ulong(p.n) * ulong(p.k);
    device const float* a_s = reinterpret_cast<device const float*>(p.a_s_va);
    device const float* b_s = reinterpret_cast<device const float*>(p.b_s_va) + ulong(batch) * ulong(p.n);

    auto tA = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        a_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tB = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        b_ptr, dextents<int, 2>(int(p.k), int(p.n)));
    auto sA = tA.slice(int(a_col), int(tile_m));
    auto sB = tB.slice(0, int(tile_n));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        BM, BN, NR_I8_DYN_K, false, true, true,
        tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    auto acc = op.template get_destination_cooperative_tensor<decltype(sA), decltype(sB), int32_t>();
    op.run(sA, sB, acc);

    // Rescale int32 -> half in registers and scatter into compact TG half tile (4-8 KB).
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < acc.get_capacity(); ++i) {
        if (!acc.is_valid_element(i)) continue;
        auto coord = acc.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        uint row = tile_m + r;
        uint col = tile_n + c;
        half hv = half(0.0h);
        if (row < p.rows && col < p.n) {
            float s = a_s[ulong(row) * ulong(a_s_stride) + ulong(a_sb)] * b_s[col];
            hv = nr_sat_h(float(acc[i]) * s, 65504.0f);
        }
        tmp[r * uint(BN) + c] = hv;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const bool has_res = (p.flags & NR_F_RESIDUAL) != 0u;
    const bool scale_res = (p.flags & NR_F_SCALE_RESIDUAL) != 0u;
    const bool do_silu = (p.flags & NR_F_SILU) != 0u;
    const half out_lim = ((p.flags & NR_F_QUANTIZE) != 0u) ? half(448.0h) : half(65504.0h);
    const uint n4 = uint(BN / 4);
    const uint total4 = uint(BM * BN) / 4u;
    const uint stride4 = p.output_stride / 4u;
    const uint out_c4_base = (batch * p.n + tile_n) / 4u;
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(tmp);
    device half4* out4 = reinterpret_cast<device half4*>(p.out_va);
    device const half4* res4 = reinterpret_cast<device const half4*>(p.res_va);
    device const half4* aux4 = reinterpret_cast<device const half4*>(p.aux_va);

    for (uint i = tid; i < total4; i += 128u) {
        uint r = i / n4;
        uint c4 = i % n4;
        uint row = tile_m + r;
        uint col = tile_n + c4 * 4u;
        if (row >= p.rows || col >= p.n) continue;
        half4 v = nr_sat_h4(src4[i], half(65504.0h));
        ulong oidx4 = ulong(row) * ulong(stride4) + ulong(out_c4_base + c4);
        if (has_res) {
            half4 rv = res4[oidx4];
            if (scale_res) rv *= aux4[col / 4u];
            v = nr_sat_h4(v + rv, half(65504.0h));
        }
        if (do_silu) {
            v = half4(nr_silu_h(v.x), nr_silu_h(v.y), nr_silu_h(v.z), nr_silu_h(v.w));
        }
        out4[oidx4] = nr_sat_h4(v, out_lim);
    }
}

#define NR_DEF_I8(BM, BN) \
kernel void nr_gemm_i8_##BM##x##BN( \
    constant NrGemmI8Params& p [[buffer(0)]], \
    uint3 tgid [[threadgroup_position_in_grid]], \
    uint tid [[thread_index_in_threadgroup]]) { \
    threadgroup uint4 tmp_v[(BM * BN) / 8]; \
    nr_gemm_i8_impl<BM, BN>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v)); \
}

NR_DEF_I8(64, 32)
NR_DEF_I8(64, 64)
NR_DEF_I8(32, 64)
#undef NR_DEF_I8

// ---- Fused 2-layer INT8 MLP (16 KB TG, on-chip hidden quantization) ----

kernel void nr_fused_mlp_expert_i8(
    constant NrFusedMlpParams& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint batch = tgid.x;
    uint tile_m = (tgid.y + tgid.z * 65535u) * 64u;
    if (batch >= p.batches || tile_m >= p.rows) return;

    threadgroup uint4 buf_v[1024]; // 16 KB = 64 x 128 half
    threadgroup half* h_tg = reinterpret_cast<threadgroup half*>(buf_v);
    threadgroup int8_t* hi_tg = reinterpret_cast<threadgroup int8_t*>(buf_v);

    device int8_t* x_ptr = reinterpret_cast<device int8_t*>(p.in_va);
    device const float* xs = reinterpret_cast<device const float*>(p.in_s_va);
    device int8_t* w1_ptr = reinterpret_cast<device int8_t*>(p.w1_va) + ulong(batch) * 128ul * ulong(p.k);
    device int8_t* w2_ptr = reinterpret_cast<device int8_t*>(p.w2_va) + ulong(batch) * 32ul * 128ul;
    device const float* w1s = reinterpret_cast<device const float*>(p.w1_s_va) + ulong(batch) * 128ul;
    device const float* w2s = reinterpret_cast<device const float*>(p.w2_s_va) + ulong(batch) * 32ul;

    auto tX = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        x_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tW1 = tensor<device int8_t, dextents<int, 2>, tensor_inline>(w1_ptr, dextents<int, 2>(int(p.k), 128));
    auto tW2 = tensor<device int8_t, dextents<int, 2>, tensor_inline>(w2_ptr, dextents<int, 2>(128, 32));
    auto sX = tX.slice(0, int(tile_m));
    constexpr auto d1 = tensor_ops::matmul2d_descriptor(
        64, 128, NR_I8_DYN_K, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d2 = tensor_ops::matmul2d_descriptor(
        64, 32, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d1, execution_simdgroups<4>> op1;
    tensor_ops::matmul2d<d2, execution_simdgroups<4>> op2;
    auto cH = op1.template get_destination_cooperative_tensor<decltype(sX), decltype(tW1), int32_t>();
    op1.run(sX, tW1, cH);

    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cH.get_capacity(); ++i) {
        if (!cH.is_valid_element(i)) continue;
        auto coord = cH.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        uint row = tile_m + r;
        float v = (row < p.rows) ? (float(cH[i]) * (xs[row] * w1s[c])) : 0.0f;
        h_tg[r * 128u + c] = nr_sat_h(float(nr_silu_h(nr_sat_h(v, 65504.0f))), 448.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Quantize 64 x 128 half -> 64 x 128 int8 (8 KB) + h_scale[64] (256 B at buf[8192..8448]).
    // Hold each lane's 16 char4 values in registers so we never overwrite unread half rows in-place.
    threadgroup float* h_scale = reinterpret_cast<threadgroup float*>(hi_tg + 8192u);
    char4 qreg[16];
    float sreg[16];
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        half4 v = reinterpret_cast<threadgroup const half4*>(h_tg + r * 128u)[lane];
        float amax = simd_max(max(max(fabs(float(v.x)), fabs(float(v.y))), max(fabs(float(v.z)), fabs(float(v.w)))));
        sreg[g] = amax > 0.0f ? (amax * (1.0f / 127.0f)) : 0.0f;
        float inv_s = amax > 0.0f ? (127.0f / amax) : 0.0f;
        qreg[g] = char4(nr_q_i8(float(v.x), inv_s), nr_q_i8(float(v.y), inv_s),
                        nr_q_i8(float(v.z), inv_s), nr_q_i8(float(v.w), inv_s));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        reinterpret_cast<threadgroup char4*>(hi_tg + r * 128u)[lane] = qreg[g];
        if (lane == 0u) h_scale[r] = sreg[g];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tHi = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(hi_tg, dextents<int, 2>(128, 64));
    auto cY = op2.template get_destination_cooperative_tensor<decltype(tHi), decltype(tW2), int32_t>();
    op2.run(tHi, tW2, cY);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Rescale into buf[8448..12544] (4 KB half, non-overlapping with h_scale at 8192..8448).
    threadgroup half* y_tg = reinterpret_cast<threadgroup half*>(hi_tg + 8448u);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cY.get_capacity(); ++i) {
        if (!cY.is_valid_element(i)) continue;
        auto coord = cY.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        y_tg[r * 32u + c] = nr_sat_h(float(cY[i]) * (h_scale[r] * w2s[c]), 448.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    uint r = tid >> 1u;
    uint row = tile_m + r;
    if (row >= p.rows) return;
    uint hc4 = (tid & 1u) * 4u;
    device half4* dst4 = reinterpret_cast<device half4*>(p.out_va)
        + ulong(row) * ulong(p.output_stride / 4u) + ulong(batch * 8u + hc4);
    threadgroup const half4* y4 = reinterpret_cast<threadgroup const half4*>(y_tg) + r * 8u + hc4;
    dst4[0] = y4[0]; dst4[1] = y4[1]; dst4[2] = y4[2]; dst4[3] = y4[3];
}

// ---- Fused C=32 INT8 Swin block in 16 KB TG (all 6 matmuls int8 x int8 -> int32) ----

kernel void nr_fused_block32_i8(
    constant NrFusedBlock32Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint win = tgid.x + tgid.y * 65535u;
    if (win >= p.window_count) return;
    int win_x = int((win % p.windows_x) * 8u) - int(p.shift_x);
    int win_y = int((win / p.windows_x) * 8u) - int(p.shift_y);

    threadgroup uint4 buf_v[1024]; // 16 KB exact
    threadgroup int8_t* buf = reinterpret_cast<threadgroup int8_t*>(buf_v);
    threadgroup half* buf_h = reinterpret_cast<threadgroup half*>(buf_v);

    // 1. Load 64 x 32 half input and quantize on-chip -> buf[0..2048] i8, buf[2048..2304] f32 scale.
    threadgroup float* x_scale = reinterpret_cast<threadgroup float*>(buf + 2048u);
    device const half* in_h = reinterpret_cast<device const half*>(p.in_va);
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        int tx = win_x + int(tok & 7u);
        int ty = win_y + int(tok >> 3u);
        float v = (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height))
            ? float(in_h[(ulong(ty) * ulong(p.width) + ulong(tx)) * 32ul + ulong(lane)])
            : 0.0f;
        float amax = simd_max(fabs(v));
        if (lane == 0u) x_scale[tok] = amax > 0.0f ? (amax * (1.0f / 127.0f)) : 0.0f;
        float inv_s = amax > 0.0f ? (127.0f / amax) : 0.0f;
        buf[tok * 32u + lane] = nr_q_i8(v, inv_s);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 2. W1: 64 x 128 x 32 (i8 x i8 -> i32) in two 64-col halves; rescale & SiLU into
    //    the low 16 bits of each int32 slot before barrier so buf[0..16384] holds 64x128 half.
    auto tX = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(buf, dextents<int, 2>(32, 64));
    auto tW1 = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device int8_t*>(p.w1_va), dextents<int, 2>(32, 128));
    device const float* w1s = reinterpret_cast<device const float*>(p.w1_s_va);
    constexpr auto d_w1 = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_w1, execution_simdgroups<4>> op_w1;
    auto sW1_0 = tW1.slice(0, 0);
    auto sW1_1 = tW1.slice(0, 64);
    auto cH0 = op_w1.template get_destination_cooperative_tensor<decltype(tX), decltype(sW1_0), int32_t>();
    auto cH1 = op_w1.template get_destination_cooperative_tensor<decltype(tX), decltype(sW1_1), int32_t>();
    op_w1.run(tX, sW1_0, cH0);
    op_w1.run(tX, sW1_1, cH1);
    // Keep x_scale multiplied into cH0/cH1 bitcast as half before overwriting buf[0..16384].
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cH0.get_capacity(); ++i) {
        if (!cH0.is_valid_element(i)) continue;
        auto coord = cH0.get_multidimensional_index(i);
        float v = float(cH0[i]) * (x_scale[uint(coord[1])] * w1s[uint(coord[0])]);
        cH0[i] = int(as_type<ushort>(nr_sat_h(float(nr_silu_h(nr_sat_h(v, 65504.0f))), 448.0f)));
    }
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cH1.get_capacity(); ++i) {
        if (!cH1.is_valid_element(i)) continue;
        auto coord = cH1.get_multidimensional_index(i);
        float v = float(cH1[i]) * (x_scale[uint(coord[1])] * w1s[64u + uint(coord[0])]);
        cH1[i] = int(as_type<ushort>(nr_sat_h(float(nr_silu_h(nr_sat_h(v, 65504.0f))), 448.0f)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cH0.get_capacity(); ++i) {
        if (!cH0.is_valid_element(i)) continue;
        auto coord = cH0.get_multidimensional_index(i);
        buf_h[uint(coord[1]) * 128u + uint(coord[0])] = as_type<half>(ushort(cH0[i]));
    }
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cH1.get_capacity(); ++i) {
        if (!cH1.is_valid_element(i)) continue;
        auto coord = cH1.get_multidimensional_index(i);
        buf_h[uint(coord[1]) * 128u + 64u + uint(coord[0])] = as_type<half>(ushort(cH1[i]));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Quantize 64 x 128 half -> buf[0..8192] i8, buf[8192..8448] f32 scale.
    char4 qreg[16];
    float sreg[16];
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        half4 v = reinterpret_cast<threadgroup const half4*>(buf_h + r * 128u)[lane];
        float amax = simd_max(max(max(fabs(float(v.x)), fabs(float(v.y))), max(fabs(float(v.z)), fabs(float(v.w)))));
        sreg[g] = amax > 0.0f ? (amax * (1.0f / 127.0f)) : 0.0f;
        float inv_s = amax > 0.0f ? (127.0f / amax) : 0.0f;
        qreg[g] = char4(nr_q_i8(float(v.x), inv_s), nr_q_i8(float(v.y), inv_s),
                        nr_q_i8(float(v.z), inv_s), nr_q_i8(float(v.w), inv_s));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup float* h_scale = reinterpret_cast<threadgroup float*>(buf + 8192u);
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        reinterpret_cast<threadgroup char4*>(buf + r * 128u)[lane] = qreg[g];
        if (lane == 0u) h_scale[r] = sreg[g];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 3. W2: 64 x 32 x 128 -> rescale using h_scale, store into ffn_f16 at buf[0..4096].
    auto tH = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(buf, dextents<int, 2>(128, 64));
    auto tW2 = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device int8_t*>(p.w2_va), dextents<int, 2>(128, 32));
    device const float* w2s = reinterpret_cast<device const float*>(p.w2_s_va);
    constexpr auto d_w2 = tensor_ops::matmul2d_descriptor(
        64, 32, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_w2, execution_simdgroups<4>> op_w2;
    auto cFfn = op_w2.template get_destination_cooperative_tensor<decltype(tH), decltype(tW2), int32_t>();
    op_w2.run(tH, tW2, cFfn);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cFfn.get_capacity(); ++i) {
        if (!cFfn.is_valid_element(i)) continue;
        auto coord = cFfn.get_multidimensional_index(i);
        float v = float(cFfn[i]) * (h_scale[uint(coord[1])] * w2s[uint(coord[0])]);
        cFfn[i] = int(as_type<ushort>(nr_sat_h(v, 65504.0f)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cFfn.get_capacity(); ++i) {
        if (!cFfn.is_valid_element(i)) continue;
        auto coord = cFfn.get_multidimensional_index(i);
        buf_h[uint(coord[1]) * 32u + uint(coord[0])] = as_type<half>(ushort(cFfn[i]));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Add skip * ffn_skip_scale, quantize ffn_f16 -> ffn_i8 at buf[4096..6144], ffn_scale at buf[6144..6400].
    device const half* skip_h = reinterpret_cast<device const half*>(p.skip_va);
    device const half* fs = reinterpret_cast<device const half*>(p.ffn_skip_va);
    threadgroup int8_t* ffn_i8 = buf + 4096u;
    threadgroup float* ffn_scale = reinterpret_cast<threadgroup float*>(buf + 6144u);
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        int tx = win_x + int(tok & 7u);
        int ty = win_y + int(tok >> 3u);
        half sv = (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height))
            ? skip_h[(ulong(ty) * ulong(p.width) + ulong(tx)) * 32ul + ulong(lane)]
            : half(0.0h);
        half rv = nr_sat_h(float(fma(sv, fs[lane], buf_h[tok * 32u + lane])), 448.0f);
        buf_h[tok * 32u + lane] = rv;
        float fv = float(rv);
        float amax = simd_max(fabs(fv));
        if (lane == 0u) ffn_scale[tok] = amax > 0.0f ? (amax * (1.0f / 127.0f)) : 0.0f;
        ffn_i8[tok * 32u + lane] = nr_q_i8(fv, amax > 0.0f ? (127.0f / amax) : 0.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 4. QKV: 64 x 96 x 32 -> qkv_tg at buf[4096..16384] (12 KB half). ffn_f16 safe at buf[0..4096].
    auto tFfnI8 = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(ffn_i8, dextents<int, 2>(32, 64));
    auto tWqkv = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device int8_t*>(p.qkv_va), dextents<int, 2>(32, 96));
    device const float* wqs = reinterpret_cast<device const float*>(p.qkv_s_va);
    constexpr auto d_qkv = tensor_ops::matmul2d_descriptor(
        64, 96, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_qkv, execution_simdgroups<4>> op_qkv;
    auto cQkv = op_qkv.template get_destination_cooperative_tensor<decltype(tFfnI8), decltype(tWqkv), int32_t>();
    op_qkv.run(tFfnI8, tWqkv, cQkv);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cQkv.get_capacity(); ++i) {
        if (!cQkv.is_valid_element(i)) continue;
        auto coord = cQkv.get_multidimensional_index(i);
        float v = float(cQkv[i]) * (ffn_scale[uint(coord[1])] * wqs[uint(coord[0])]);
        cQkv[i] = int(as_type<ushort>(nr_sat_h(v, 65504.0f)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup half* qkv_tg = reinterpret_cast<threadgroup half*>(buf + 4096u);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cQkv.get_capacity(); ++i) {
        if (!cQkv.is_valid_element(i)) continue;
        auto coord = cQkv.get_multidimensional_index(i);
        qkv_tg[uint(coord[1]) * 96u + uint(coord[0])] = as_type<half>(ushort(cQkv[i]));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 5. Cosine norm + per-token int8 Q/K and per-column int8 V.
    // Non-overlapping layout in buf[4096..15232]:
    //   vs[4096..6144], qs[6144..8192], ks[8192..10240], scores[6144..14336],
    //   q_scale[14336..14592], k_scale[14592..14848], v_col_scale[14848..14976], p_scale[14976..15232].
    const float learned = *reinterpret_cast<device const float*>(p.attn_scale_va);
    int8_t qi[16], ki[16];
    float qs_r[16], ks_r[16];
    half vr[16];
    float vmax_local = 0.0f;
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        int tx = win_x + int(tok & 7u);
        int ty = win_y + int(tok >> 3u);
        if (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height)) {
            threadgroup const half* row = qkv_tg + tok * 96u;
            float q = float(row[lane]);
            float k = float(row[32u + lane]);
            float v = float(row[64u + lane]);
            float sq = simd_sum(q * q);
            float sk = simd_sum(k * k);
            float qn = (sq > 0.0f ? rsqrt(sq) : 0.0f) * learned;
            float kn = sk > 0.0f ? rsqrt(sk) : 0.0f;
            float qm = simd_max(fabs(q));
            float km = simd_max(fabs(k));
            qs_r[g] = qm > 0.0f ? (qn * qm * (1.0f / 127.0f)) : 0.0f;
            ks_r[g] = km > 0.0f ? (kn * km * (1.0f / 127.0f)) : 0.0f;
            qi[g] = nr_q_i8(q, qm > 0.0f ? (127.0f / qm) : 0.0f);
            ki[g] = nr_q_i8(k, km > 0.0f ? (127.0f / km) : 0.0f);
            vr[g] = half(v);
            vmax_local = max(vmax_local, fabs(v));
        } else {
            qs_r[g] = 0.0f; ks_r[g] = 0.0f; qi[g] = 0; ki[g] = 0; vr[g] = half(0.0h);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Reduce vmax_local across the 4 simdgroups for each column `lane` (using buf[15232..15744]).
    threadgroup float* vc_tmp = reinterpret_cast<threadgroup float*>(buf + 15232u);
    vc_tmp[sgid * 32u + lane] = vmax_local;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    float vc_max = max(max(vc_tmp[lane], vc_tmp[32u + lane]), max(vc_tmp[64u + lane], vc_tmp[96u + lane]));
    float vc_scale = vc_max > 0.0f ? (vc_max * (1.0f / 127.0f)) : 0.0f;
    float vc_inv = vc_max > 0.0f ? (127.0f / vc_max) : 0.0f;

    threadgroup int8_t* vs = buf + 4096u;
    threadgroup int8_t* qs = buf + 6144u;
    threadgroup int8_t* ks = buf + 8192u;
    threadgroup float* q_scale = reinterpret_cast<threadgroup float*>(buf + 14336u);
    threadgroup float* k_scale = reinterpret_cast<threadgroup float*>(buf + 14592u);
    threadgroup float* v_col_scale = reinterpret_cast<threadgroup float*>(buf + 14848u);
    threadgroup float* p_scale = reinterpret_cast<threadgroup float*>(buf + 14976u);
    if (sgid == 0u) v_col_scale[lane] = vc_scale;
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        uint pt = nr_tiled_token(tok);
        qs[tok * 32u + lane] = qi[g];
        ks[pt * 32u + lane] = ki[g];
        vs[pt * 32u + lane] = nr_q_i8(float(vr[g]), vc_inv);
        if (lane == 0u) {
            q_scale[tok] = qs_r[g];
            k_scale[pt] = ks_r[g];
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 6. S = Q K^T (i8 x i8 -> i32) -> scores at buf[6144..14336].
    auto tQ = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 64));
    auto tK = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), int32_t>();
    op_s.run(tQ, tK, cS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half* scores = reinterpret_cast<threadgroup half*>(buf + 6144u);
    device const half* prior = reinterpret_cast<device const half*>(p.prior_va);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cS.get_capacity(); ++i) {
        if (!cS.is_valid_element(i)) continue;
        auto coord = cS.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        float s = float(cS[i]) * (q_scale[r] * k_scale[c]);
        scores[r * 64u + c] = half(s) + prior[r * 64u + c];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Softmax + quantize P [0,1] -> p_i8 at buf[6144..10240] (via regs so no overlap).
    threadgroup int8_t* p_i8 = buf + 6144u;
    int8_t pr0[16], pr1[16];
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        uint ro = r * 64u;
        float e0 = float(nr_exp_weight_h(scores[ro + lane]));
        float e1 = float(nr_exp_weight_h(scores[ro + lane + 32u]));
        float esum = simd_sum(e0 + e1);
        float rcp = (esum > 0.0f && isfinite(esum)) ? (1.0f / esum) : 0.0f;
        float p0 = e0 * rcp;
        float p1 = e1 * rcp;
        float pm = simd_max(max(p0, p1));
        if (lane == 0u) p_scale[r] = pm > 0.0f ? (pm * (1.0f / 127.0f)) : 0.0f;
        float inv_p = pm > 0.0f ? (127.0f / pm) : 0.0f;
        pr0[g] = nr_q_i8(p0, inv_p);
        pr1[g] = nr_q_i8(p1, inv_p);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        p_i8[r * 64u + lane] = pr0[g];
        p_i8[r * 64u + lane + 32u] = pr1[g];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 7. O = P V (i8 x i8 -> i32) -> rescale -> quantize to attn_i8 at buf[4096..6144], attn_scale at buf[6144..6400].
    auto tP = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(p_i8, dextents<int, 2>(64, 64));
    auto tV = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        64, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;
    auto cO = op_o.template get_destination_cooperative_tensor<decltype(tP), decltype(tV), int32_t>();
    op_o.run(tP, tV, cO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half* attn_h = reinterpret_cast<threadgroup half*>(buf + 4096u);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cO.get_capacity(); ++i) {
        if (!cO.is_valid_element(i)) continue;
        auto coord = cO.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        attn_h[r * 32u + c] = nr_sat_h(float(cO[i]) * (p_scale[r] * v_col_scale[c]), 448.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup int8_t* attn_i8 = buf + 8192u;
    threadgroup float* attn_scale = reinterpret_cast<threadgroup float*>(buf + 10240u);
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        float v = float(attn_h[tok * 32u + lane]);
        float amax = simd_max(fabs(v));
        if (lane == 0u) attn_scale[tok] = amax > 0.0f ? (amax * (1.0f / 127.0f)) : 0.0f;
        attn_i8[tok * 32u + lane] = nr_q_i8(v, amax > 0.0f ? (127.0f / amax) : 0.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 8. Proj: 64 x 32 x 32 (i8 x i8 -> i32) + ffn_f16 * attn_skip_scale.
    auto tAi = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(attn_i8, dextents<int, 2>(32, 64));
    auto tWp = tensor<device int8_t, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device int8_t*>(p.proj_va), dextents<int, 2>(32, 32));
    device const float* wps = reinterpret_cast<device const float*>(p.proj_s_va);
    constexpr auto d_p = tensor_ops::matmul2d_descriptor(
        64, 32, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_p, execution_simdgroups<4>> op_p;
    auto cOut = op_p.template get_destination_cooperative_tensor<decltype(tAi), decltype(tWp), int32_t>();
    op_p.run(tAi, tWp, cOut);
    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cOut.get_capacity(); ++i) {
        if (!cOut.is_valid_element(i)) continue;
        auto coord = cOut.get_multidimensional_index(i);
        float v = float(cOut[i]) * (attn_scale[uint(coord[1])] * wps[uint(coord[0])]);
        attn_h[uint(coord[1]) * 32u + uint(coord[0])] = nr_sat_h(v, 65504.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    uint tok2 = tid >> 1u;
    int px2 = win_x + int(tok2 & 7u);
    int py2 = win_y + int(tok2 >> 3u);
    if (px2 < 0 || py2 < 0 || px2 >= int(p.width) || py2 >= int(p.height)) return;
    ulong pix2 = ulong(py2) * ulong(p.width) + ulong(px2);
    uint hc4 = (tid & 1u) * 4u;
    device const half4* as = reinterpret_cast<device const half4*>(p.attn_skip_va) + hc4;
    threadgroup const half4* skip4 = reinterpret_cast<threadgroup const half4*>(buf_h) + tok2 * 8u + hc4;
    threadgroup const half4* out4 = reinterpret_cast<threadgroup const half4*>(attn_h) + tok2 * 8u + hc4;
    device half4* df = reinterpret_cast<device half4*>(p.out_f16_va) + pix2 * 8ul + hc4;
    df[0] = nr_sat_h4(fma(skip4[0], as[0], out4[0]), half(448.0h));
    df[1] = nr_sat_h4(fma(skip4[1], as[1], out4[1]), half(448.0h));
    df[2] = nr_sat_h4(fma(skip4[2], as[2], out4[2]), half(448.0h));
    df[3] = nr_sat_h4(fma(skip4[3], as[3], out4[3]), half(448.0h));
}

// ---- Fused cosine-norm + 8x8 window attention in INT8 (~11.6 KB TG, half out) ----

kernel void nr_fused_norm_winattn_i8(
    constant NrFusedWinAttnParams& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint head = tgid.x;
    uint win = tgid.y + tgid.z * 65535u;
    if (win >= p.window_count) return;
    int win_x = int((win % p.windows_x) * 8u) - int(p.shift_x);
    int win_y = int((win / p.windows_x) * 8u) - int(p.shift_y);
    ulong stride3 = ulong(p.channels) * 3ul;
    ulong head_base = ulong(head) * 96ul;
    device const half* qkv = reinterpret_cast<device const half*>(p.qkv_va);
    device const half* prior = reinterpret_cast<device const half*>(p.prior_va) + ulong(head) * 4096ul;
    device half* out = reinterpret_cast<device half*>(p.out_va);
    const float learned = reinterpret_cast<device const float*>(p.scale_va)[head];

    threadgroup uint4 buf_v[736]; // 11,776 B (<= 16 KB, 2 TGs/core)
    threadgroup int8_t* buf = reinterpret_cast<threadgroup int8_t*>(buf_v);
    threadgroup int8_t* vs = buf;
    threadgroup int8_t* qs = buf + 2048u;
    threadgroup int8_t* ks = buf + 4096u;
    threadgroup half* scores = reinterpret_cast<threadgroup half*>(buf + 2048u);
    threadgroup float* q_scale = reinterpret_cast<threadgroup float*>(buf + 10240u);
    threadgroup float* k_scale = reinterpret_cast<threadgroup float*>(buf + 10496u);
    threadgroup float* v_col_scale = reinterpret_cast<threadgroup float*>(buf + 10752u);
    threadgroup float* p_scale = reinterpret_cast<threadgroup float*>(buf + 10880u);
    threadgroup float* vc_tmp = reinterpret_cast<threadgroup float*>(buf + 11136u);

    half vr[16];
    float vmax_local = 0.0f;
    for (uint g = 0u; g < 16u; ++g) {
        uint tok = sgid * 16u + g;
        uint pt = nr_tiled_token(tok);
        int tx = win_x + int(tok & 7u);
        int ty = win_y + int(tok >> 3u);
        if (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height)) {
            ulong base = (ulong(ty) * ulong(p.width) + ulong(tx)) * stride3 + head_base;
            float q = float(qkv[base + lane]);
            float k = float(qkv[base + 32u + lane]);
            float v = float(qkv[base + 64u + lane]);
            float sq = simd_sum(q * q);
            float sk = simd_sum(k * k);
            float qn = (sq > 0.0f ? rsqrt(sq) : 0.0f) * learned;
            float kn = sk > 0.0f ? rsqrt(sk) : 0.0f;
            float qm = simd_max(fabs(q));
            float km = simd_max(fabs(k));
            qs[tok * 32u + lane] = nr_q_i8(q, qm > 0.0f ? (127.0f / qm) : 0.0f);
            ks[pt * 32u + lane] = nr_q_i8(k, km > 0.0f ? (127.0f / km) : 0.0f);
            if (lane == 0u) {
                q_scale[tok] = qm > 0.0f ? (qn * qm * (1.0f / 127.0f)) : 0.0f;
                k_scale[pt] = km > 0.0f ? (kn * km * (1.0f / 127.0f)) : 0.0f;
            }
            vr[g] = half(v);
            vmax_local = max(vmax_local, fabs(v));
        } else {
            qs[tok * 32u + lane] = 0;
            ks[pt * 32u + lane] = 0;
            if (lane == 0u) { q_scale[tok] = 0.0f; k_scale[pt] = 0.0f; }
            vr[g] = half(0.0h);
        }
    }
    vc_tmp[sgid * 32u + lane] = vmax_local;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    float vc_max = max(max(vc_tmp[lane], vc_tmp[32u + lane]), max(vc_tmp[64u + lane], vc_tmp[96u + lane]));
    float vc_inv = vc_max > 0.0f ? (127.0f / vc_max) : 0.0f;
    if (sgid == 0u) v_col_scale[lane] = vc_max > 0.0f ? (vc_max * (1.0f / 127.0f)) : 0.0f;
    for (uint g = 0u; g < 16u; ++g) {
        uint pt = nr_tiled_token(sgid * 16u + g);
        vs[pt * 32u + lane] = nr_q_i8(float(vr[g]), vc_inv);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tQ = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 64));
    auto tK = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), int32_t>();
    op_s.run(tQ, tK, cS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cS.get_capacity(); ++i) {
        if (!cS.is_valid_element(i)) continue;
        auto coord = cS.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        scores[r * 64u + c] = half(float(cS[i]) * (q_scale[r] * k_scale[c])) + prior[r * 64u + c];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    int8_t pr0[16], pr1[16];
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        uint ro = r * 64u;
        float e0 = float(nr_exp_weight_h(scores[ro + lane]));
        float e1 = float(nr_exp_weight_h(scores[ro + lane + 32u]));
        float esum = simd_sum(e0 + e1);
        float rcp = (esum > 0.0f && isfinite(esum)) ? (1.0f / esum) : 0.0f;
        float p0 = e0 * rcp;
        float p1 = e1 * rcp;
        float pm = simd_max(max(p0, p1));
        if (lane == 0u) p_scale[r] = pm > 0.0f ? (pm * (1.0f / 127.0f)) : 0.0f;
        float inv_p = pm > 0.0f ? (127.0f / pm) : 0.0f;
        pr0[g] = nr_q_i8(p0, inv_p);
        pr1[g] = nr_q_i8(p1, inv_p);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup int8_t* p_i8 = buf + 2048u;
    for (uint g = 0u; g < 16u; ++g) {
        uint r = sgid * 16u + g;
        p_i8[r * 64u + lane] = pr0[g];
        p_i8[r * 64u + lane + 32u] = pr1[g];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tP = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(p_i8, dextents<int, 2>(64, 64));
    auto tV = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        64, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;
    auto cO = op_o.template get_destination_cooperative_tensor<decltype(tP), decltype(tV), int32_t>();
    op_o.run(tP, tV, cO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    #pragma clang loop unroll(full)
    for (unsigned short i = 0; i < cO.get_capacity(); ++i) {
        if (!cO.is_valid_element(i)) continue;
        auto coord = cO.get_multidimensional_index(i);
        uint c = uint(coord[0]);
        uint r = uint(coord[1]);
        scores[r * 32u + c] = nr_sat_h(float(cO[i]) * (p_scale[r] * v_col_scale[c]), 448.0f);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    uint tok2 = tid >> 1u;
    int qx = win_x + int(tok2 & 7u);
    int qy = win_y + int(tok2 >> 3u);
    if (qx < 0 || qy < 0 || qx >= int(p.width) || qy >= int(p.height)) return;
    uint hc4 = (tid & 1u) * 4u;
    device half4* d4 = reinterpret_cast<device half4*>(out + (ulong(qy) * ulong(p.width) + ulong(qx)) * ulong(p.channels) + ulong(head) * 32ul) + hc4;
    threadgroup const half4* o4 = reinterpret_cast<threadgroup const half4*>(scores) + tok2 * 8u + hc4;
    d4[0] = o4[0]; d4[1] = o4[1]; d4[2] = o4[2]; d4[3] = o4[3];
}

// ---- Streamed ViT global attention in INT8 (reads raw half QKV + scale, writes half) ----

kernel void nr_fused_global_attn_i8(
    constant NrFusedWinAttnParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint head = tgid.x;
    uint q_tile = tgid.y;
    uint tokens = p.width; // reuse width = tokens, height = padded_tokens
    uint padded = p.height;
    ulong stride3 = ulong(p.channels) * 3ul;
    ulong head_base = ulong(head) * 96ul;
    device const half* qkv = reinterpret_cast<device const half*>(p.qkv_va);
    device half* out = reinterpret_cast<device half*>(p.out_va);
    const float learned = reinterpret_cast<device const float*>(p.scale_va)[head] * sqrt(32.0f);

    threadgroup int8_t qs[32 * 32];   // 1 KB
    threadgroup int8_t ks[64 * 32];   // 2 KB
    threadgroup int8_t vs[64 * 32];   // 2 KB
    threadgroup half scores[32 * 64]; // 4 KB
    threadgroup int8_t p_i8[32 * 64]; // 2 KB
    threadgroup float q_scale[32];
    threadgroup float k_scale[64];
    threadgroup float vc_scale[32];
    threadgroup float vc_tmp[128];
    threadgroup float totals[32];
    threadgroup float o_acc[32 * 32]; // 4 KB float accumulator across streamed K blocks
    // Total: ~16.5 KB (<= 32 KB).

    for (uint g = 0u; g < 8u; ++g) {
        uint qr = sgid * 8u + g;
        uint tok = q_tile * 32u + qr;
        o_acc[qr * 32u + lane] = 0.0f;
        if (tok < tokens) {
            float q = float(qkv[ulong(tok) * stride3 + head_base + lane]);
            float sq = simd_sum(q * q);
            float qn = (sq > 0.0f ? rsqrt(sq) : 0.0f) * learned;
            float qm = simd_max(fabs(q));
            qs[qr * 32u + lane] = nr_q_i8(q, qm > 0.0f ? (127.0f / qm) : 0.0f);
            if (lane == 0u) { q_scale[qr] = qm > 0.0f ? (qn * qm * (1.0f / 127.0f)) : 0.0f; totals[qr] = 0.0f; }
        } else {
            qs[qr * 32u + lane] = 0;
            if (lane == 0u) { q_scale[qr] = 0.0f; totals[qr] = 0.0f; }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tQ = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 32));
    auto tK = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    auto tP = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(p_i8, dextents<int, 2>(64, 32));
    auto tV = tensor<threadgroup int8_t, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        32, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        32, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;

    const float p_scale_const = 2.0f / 127.0f; // vit_exp_weight is in [1.0, ~2.0]
    const float p_inv_const = 127.0f / 2.0f;

    for (uint k_base = 0u; k_base < padded; k_base += 64u) {
        half vr[16];
        float vmax_local = 0.0f;
        for (uint g = 0u; g < 16u; ++g) {
            uint kr = sgid * 16u + g;
            uint tok = k_base + kr;
            if (tok < tokens) {
                ulong kb = ulong(tok) * stride3 + head_base;
                float k = float(qkv[kb + 32u + lane]);
                float v = float(qkv[kb + 64u + lane]);
                float sk = simd_sum(k * k);
                float kn = sk > 0.0f ? rsqrt(sk) : 0.0f;
                float km = simd_max(fabs(k));
                ks[kr * 32u + lane] = nr_q_i8(k, km > 0.0f ? (127.0f / km) : 0.0f);
                if (lane == 0u) k_scale[kr] = km > 0.0f ? (kn * km * (1.0f / 127.0f)) : 0.0f;
                vr[g] = half(v);
                vmax_local = max(vmax_local, fabs(v));
            } else {
                ks[kr * 32u + lane] = 0;
                if (lane == 0u) k_scale[kr] = 0.0f;
                vr[g] = half(0.0h);
            }
        }
        vc_tmp[sgid * 32u + lane] = vmax_local;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        float vc_max = max(max(vc_tmp[lane], vc_tmp[32u + lane]), max(vc_tmp[64u + lane], vc_tmp[96u + lane]));
        float vc_inv = vc_max > 0.0f ? (127.0f / vc_max) : 0.0f;
        if (sgid == 0u) vc_scale[lane] = vc_max > 0.0f ? (vc_max * (1.0f / 127.0f)) : 0.0f;
        for (uint g = 0u; g < 16u; ++g) {
            vs[(sgid * 16u + g) * 32u + lane] = nr_q_i8(float(vr[g]), vc_inv);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), int32_t>();
        op_s.run(tQ, tK, cS);
        #pragma clang loop unroll(full)
        for (unsigned short i = 0; i < cS.get_capacity(); ++i) {
            if (!cS.is_valid_element(i)) continue;
            auto coord = cS.get_multidimensional_index(i);
            uint c = uint(coord[0]);
            uint r = uint(coord[1]);
            scores[r * 64u + c] = half(float(cS[i]) * (q_scale[r] * k_scale[c]));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        for (uint r = sgid; r < 32u; r += 4u) {
            uint ro = r * 64u;
            uint k0 = k_base + lane;
            uint k1 = k_base + lane + 32u;
            float e0 = (k0 < tokens) ? float(nr_vit_exp_weight_h(scores[ro + lane])) : 0.0f;
            float e1 = (k1 < tokens) ? float(nr_vit_exp_weight_h(scores[ro + lane + 32u])) : 0.0f;
            float blk = simd_sum(e0 + e1);
            p_i8[ro + lane] = nr_q_i8(e0, p_inv_const);
            p_i8[ro + lane + 32u] = nr_q_i8(e1, p_inv_const);
            if (lane == 0u) totals[r] += blk;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto cO = op_o.template get_destination_cooperative_tensor<decltype(tP), decltype(tV), int32_t>();
        op_o.run(tP, tV, cO);
        #pragma clang loop unroll(full)
        for (unsigned short i = 0; i < cO.get_capacity(); ++i) {
            if (!cO.is_valid_element(i)) continue;
            auto coord = cO.get_multidimensional_index(i);
            uint c = uint(coord[0]);
            uint r = uint(coord[1]);
            o_acc[r * 32u + c] += float(cO[i]) * (p_scale_const * vc_scale[c]);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    if (tid < 32u) totals[tid] = totals[tid] > 0.0f ? (1.0f / totals[tid]) : 0.0f;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint g = 0u; g < 8u; ++g) {
        uint qr = sgid * 8u + g;
        uint tok = q_tile * 32u + qr;
        if (tok >= tokens) continue;
        out[ulong(tok) * ulong(p.channels) + ulong(head) * 32ul + ulong(lane)] =
            nr_sat_h(o_acc[qr * 32u + lane] * totals[qr], 448.0f);
    }
}

// ---- Metal 4.0+ FP16-only helpers (no FP8 types, shared by INT8 / MXINT8) ----

kernel void nr_ops_f32_to_f16_fast(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx4 = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx4 * 4u >= p.count) return;
    reinterpret_cast<device half4*>(p.out16_va)[idx4] =
        half4(reinterpret_cast<device const float4*>(p.in32_va)[idx4]);
}

kernel void nr_ops_downsample_f16(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x, ox = gid.y, oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    uint sx = ox << 1u, sy = oy << 1u;
    half4 res = half4(0.0h);
    if (sx + 1u < p.in_w && sy + 1u < p.in_h) {
        device const half4* src = reinterpret_cast<device const half4*>(p.in16_va);
        ulong r0 = (ulong(sy) * ulong(p.in_w) + ulong(sx)) * ulong(ch4) + ulong(c4);
        ulong r1 = r0 + ulong(p.in_w) * ulong(ch4);
        res = ((src[r0] + src[r0 + ch4]) + (src[r1] + src[r1 + ch4])) * half(0.25h);
    }
    reinterpret_cast<device half4*>(p.out16_va)[(ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4)] = nr_sat_h4(res, half(448.0h));
}

kernel void nr_ops_post_blend_f16(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x, ox = gid.y, oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    ulong dst_i = (ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4);
    ulong src_i = (ulong(oy >> 1u) * ulong(p.in_w) + ulong(ox >> 1u)) * ulong(ch4) + ulong(c4);
    half4 up = reinterpret_cast<device const half4*>(p.in16_va)[src_i];
    half4 ad = reinterpret_cast<device const half4*>(p.skip8_va)[dst_i];
    half4 sa = reinterpret_cast<device const half4*>(p.aux_a_va)[c4];
    half4 sb = reinterpret_cast<device const half4*>(p.aux_b_va)[c4];
    reinterpret_cast<device half4*>(p.out16_va)[dst_i] = nr_sat_h4(fma(ad, sb, up * sa), half(448.0h));
}

kernel void nr_ops_upsample_residual_f16(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x, ox = gid.y, oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    ulong dst_i = (ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4);
    ulong src_i = (ulong(oy >> 1u) * ulong(p.in_w) + ulong(ox >> 1u)) * ulong(ch4) + ulong(c4);
    half4 proj = reinterpret_cast<device const half4*>(p.in16_va)[src_i];
    half4 skip = reinterpret_cast<device const half4*>(p.skip8_va)[dst_i];
    half4 sa = reinterpret_cast<device const half4*>(p.aux_a_va)[c4];
    reinterpret_cast<device half4*>(p.out16_va)[dst_i] = nr_sat_h4(fma(skip, sa, proj), half(448.0h));
}

kernel void nr_ops_f16_to_e4_soft(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx >= p.count) return;
    ushort hb = reinterpret_cast<device const ushort*>(p.in16_va)[idx];
    reinterpret_cast<device uchar*>(p.out8_va)[idx] = nr_encode_e4m3(hb);
}

template <int K_STATIC, int BN, bool OUT_F32>
static inline void nr_gemm_f16_m4_impl(
    constant NrGemmF16Params& p,
    uint3 tgid,
    uint tid,
    threadgroup half* tmp)
{
    uint tile_m = (tgid.y + tgid.z * 65535u) * 64u;
    uint tile_n = tgid.x * uint(BN);
    if (tile_m >= p.rows || tile_n >= p.n) return;
    auto tA = tensor<device half, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device half*>(p.a_va), dextents<int, 2>(K_STATIC, int(p.rows)));
    auto tB = tensor<device half, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device half*>(p.b_va), dextents<int, 2>(int(p.padded_n), K_STATIC));
    auto tT = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp, dextents<int, 2>(BN, 64));
    auto sA = tA.slice(0, int(tile_m));
    auto sB = tB.slice(int(tile_n), 0);
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, BN, K_STATIC, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(sA, sB, tT);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const uint n4 = uint(BN / 4);
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(tmp);
    for (uint i = tid; i < 64u * n4; i += 128u) {
        uint r = i / n4;
        uint c4 = i % n4;
        uint row = tile_m + r;
        uint col = tile_n + c4 * 4u;
        if (row >= p.rows || col >= p.n) continue;
        ulong oidx4 = ulong(row) * ulong(p.n / 4u) + ulong(col / 4u);
        if (OUT_F32) reinterpret_cast<device float4*>(p.out_va)[oidx4] = float4(src4[i]);
        else reinterpret_cast<device half4*>(p.out_va)[oidx4] = nr_sat_h4(src4[i], half(65504.0h));
    }
}

kernel void nr_gemm_f16_m4_16x32(
    constant NrGemmF16Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 tmp_v[256];
    nr_gemm_f16_m4_impl<16, 32, false>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v));
}

kernel void nr_gemm_f16_m4_32x16(
    constant NrGemmF16Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 tmp_v[128];
    nr_gemm_f16_m4_impl<32, 16, true>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v));
}

// ---- Metal 4.1 27.3+ OCP MXINT8 (int8_t + block-32 UE8M0 scale plane) ----

#if defined(__HAVE_TENSOR_MULTIPLANE__) && defined(__HAVE_METAL_FP8_UE8M0_FORMAT_TYPE__)

// 1 simdgroup (32 lanes) quantizes one 32-element half block -> int8_t[32] + 1 UE8M0 byte.
kernel void nr_quant_f16_to_mxi8(
    constant NrQuantParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint blocks_per_row = p.in_stride >> 5u;
    uint blk = (tgid.x + tgid.y * 65535u) * 4u + sgid;
    uint total_blocks = p.rows * blocks_per_row;
    if (blk >= total_blocks) return;
    ulong base = ulong(blk) * 32ul;
    float v = float(reinterpret_cast<device const half*>(p.in_va)[base + lane]);
    float amax = simd_max(fabs(v));
    uchar ue = uchar(0u);
    float inv_s = 0.0f;
    if (amax > 0.0f && isfinite(amax)) {
        // Choose power-of-two scale 2^e so amax / 2^e <= 127 (i.e. 2^e >= amax / 127).
        uint bits = as_type<uint>(amax);
        int exp = int((bits >> 23u) & 0xffu) - 127;
        // mantissa in [1, 2): if amax >= 127/64 * 2^exp = 1.984375 * 2^exp, bump exp.
        if ((bits & 0x7fffffu) > 0x7e0000u) exp += 1;
        int se = clamp(exp - 6, -126, 127);
        ue = uchar(se + 127);
        inv_s = as_type<float>(uint(127 - se) << 23u);
    }
    reinterpret_cast<device int8_t*>(p.out_va)[base + lane] = nr_q_i8(v, inv_s);
    if (lane == 0u) reinterpret_cast<device uchar*>(p.scale_va)[blk] = ue;
}

template <int BM, int BN>
static inline void nr_gemm_mxi8_impl(
    constant NrGemmI8Params& p,
    uint3 tgid,
    uint tid,
    threadgroup half* tmp)
{
    uint col_groups = (p.n + uint(BN) - 1u) / uint(BN);
    uint batch = tgid.x / col_groups;
    uint cg = tgid.x % col_groups;
    uint tile_m = (tgid.y + tgid.z * 65535u) * uint(BM);
    uint tile_n = cg * uint(BN);
    if (batch >= p.batches || tile_m >= p.rows || tile_n >= p.n) return;

    using SP = tensor_blockwise<tensor_plane_scales, device metal_fp8_ue8m0_format, 32, 1>;
    uint a_col = ((p.flags & NR_F_BROADCAST_INPUT) != 0u) ? 0u : (batch * p.k);
    device int8_t* a_ptr = reinterpret_cast<device int8_t*>(p.a_va);
    device uchar* as_ptr = reinterpret_cast<device uchar*>(p.a_s_va);
    device int8_t* b_ptr = reinterpret_cast<device int8_t*>(p.b_va) + ulong(batch) * ulong(p.n) * ulong(p.k);
    device uchar* bs_ptr = reinterpret_cast<device uchar*>(p.b_s_va) + ulong(batch) * ulong(p.n) * ulong(p.k >> 5u);

    auto tA = tensor<device int8_t, dextents<int, 2>, tensor_inline, SP>(
        a_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)), array<int, 2>{1, int(p.input_stride)}, SP(as_ptr));
    auto tB = tensor<device int8_t, dextents<int, 2>, tensor_inline, SP>(
        b_ptr, dextents<int, 2>(int(p.k), int(p.n)), array<int, 2>{1, int(p.k)}, SP(bs_ptr));
    auto tT = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp, dextents<int, 2>(BN, BM));
    auto sA = tA.slice(int(a_col), int(tile_m));
    auto sB = tB.slice(0, int(tile_n));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        BM, BN, NR_I8_DYN_K, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(sA, sB, tT);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const bool has_res = (p.flags & NR_F_RESIDUAL) != 0u;
    const bool scale_res = (p.flags & NR_F_SCALE_RESIDUAL) != 0u;
    const bool do_silu = (p.flags & NR_F_SILU) != 0u;
    const half out_lim = ((p.flags & NR_F_QUANTIZE) != 0u) ? half(448.0h) : half(65504.0h);
    const uint n4 = uint(BN / 4);
    const uint total4 = uint(BM * BN) / 4u;
    const uint stride4 = p.output_stride / 4u;
    const uint out_c4_base = (batch * p.n + tile_n) / 4u;
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(tmp);
    device half4* out4 = reinterpret_cast<device half4*>(p.out_va);
    device const half4* res4 = reinterpret_cast<device const half4*>(p.res_va);
    device const half4* aux4 = reinterpret_cast<device const half4*>(p.aux_va);

    for (uint i = tid; i < total4; i += 128u) {
        uint r = i / n4;
        uint c4 = i % n4;
        uint row = tile_m + r;
        uint col = tile_n + c4 * 4u;
        if (row >= p.rows || col >= p.n) continue;
        half4 v = nr_sat_h4(src4[i], half(65504.0h));
        ulong oidx4 = ulong(row) * ulong(stride4) + ulong(out_c4_base + c4);
        if (has_res) {
            half4 rv = res4[oidx4];
            if (scale_res) rv *= aux4[col / 4u];
            v = nr_sat_h4(v + rv, half(65504.0h));
        }
        if (do_silu) {
            v = half4(nr_silu_h(v.x), nr_silu_h(v.y), nr_silu_h(v.z), nr_silu_h(v.w));
        }
        out4[oidx4] = nr_sat_h4(v, out_lim);
    }
}

#define NR_DEF_MXI8(BM, BN) \
kernel void nr_gemm_mxi8_##BM##x##BN( \
    constant NrGemmI8Params& p [[buffer(0)]], \
    uint3 tgid [[threadgroup_position_in_grid]], \
    uint tid [[thread_index_in_threadgroup]]) { \
    threadgroup uint4 tmp_v[(BM * BN) / 8]; \
    nr_gemm_mxi8_impl<BM, BN>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v)); \
}

NR_DEF_MXI8(64, 32)
NR_DEF_MXI8(64, 64)
NR_DEF_MXI8(32, 64)
#undef NR_DEF_MXI8

#endif // __HAVE_TENSOR_MULTIPLANE__ && __HAVE_METAL_FP8_UE8M0_FORMAT_TYPE__

#endif // __HAVE_TENSOR__
