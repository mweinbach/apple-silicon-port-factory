// OpenDLSS-NR optimized Metal 4.1 MPP FP8 E4M3 kernels (concatenated after nr_common.metal).
// Uses native metal_fp8_e4m3_format matmul2d (relaxed_precision = true, dynamic K),
// hardware half arithmetic + pack/unpack E4M3 (0/65536 diffs vs numerics.bin),
// fused C=32 Swin blocks (16 KB TG), fused expert/split-512 MLPs (16 KB TG),
// and fused cosine-norm + 8x8 window attention (10 KB TG).
// Requires macOS/iOS 27+ (__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__).

#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)

constexpr constant int NR_DYN_K = tensor_ops::dynamic_length_v<int>;

static inline half4 nr_clean_h4(half4 v) {
    return select(v, half4(0.0h), (as_type<ushort4>(v) & ushort4(0x7fffu)) > ushort4(0x7c00u));
}

static inline uchar4 nr_pack_e4(half4 v) {
    return pack<metal_fp8_e4m3_format>(nr_clean_h4(v)).as_storage_type();
}

static inline half4 nr_unpack_e4(uchar4 raw) {
    half4 h = unpack<half>(packed_metal_fp8_e4m3<4>(raw));
    return select(h, half4(0.0h), (raw & uchar4(0x7fu)) == uchar4(0x7fu));
}

static inline half4 nr_e4_rt4(half4 v) {
    return unpack<half>(pack<metal_fp8_e4m3_format>(nr_clean_h4(v)));
}

static inline half4 nr_silu_h4(half4 v) {
    half4 bnd = clamp(v, half4(-4.0h), half4(4.0h));
    half4 inner = fma(half4(as_type<half>(ushort(0xab28u))), abs(bnd), half4(as_type<half>(ushort(0x3728u))));
    half4 poly = fma(bnd, inner, half4(as_type<half>(ushort(0x3b28u))));
    return v * poly;
}

// ---- Standalone FP8 GEMM (dynamic K, relaxed_precision = true, SG = 4) ----

template <int BM, int BN>
static inline void nr_gemm_fp8_plain_impl(constant NrGemmFp8Params& p, uint3 tgid) {
    uint col_groups = (p.n + uint(BN) - 1u) / uint(BN);
    uint batch = tgid.x / col_groups;
    uint cg = tgid.x % col_groups;
    uint tile_m = (tgid.y + tgid.z * 65535u) * uint(BM);
    uint tile_n = cg * uint(BN);
    if (batch >= p.batches || tile_m >= p.rows || tile_n >= p.n) return;

    device uchar* a_ptr = reinterpret_cast<device uchar*>(p.a_va);
    device uchar* b_ptr = reinterpret_cast<device uchar*>(p.b_va) + ulong(batch) * ulong(p.n) * ulong(p.k);
    device half* c_ptr = reinterpret_cast<device half*>(p.out_f16_va);
    uint a_col = ((p.flags & NR_F_BROADCAST_INPUT) != 0u) ? 0u : (batch * p.k);
    uint c_col = batch * p.n + tile_n;

    auto tA = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        a_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tB = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        b_ptr, dextents<int, 2>(int(p.k), int(p.n)));
    auto tC = tensor<device half, dextents<int, 2>, tensor_inline>(
        c_ptr, dextents<int, 2>(int(p.output_stride), int(p.rows)));
    auto sA = tA.slice(int(a_col), int(tile_m));
    auto sB = tB.slice(0, int(tile_n));
    auto sC = tC.slice(int(c_col), int(tile_m));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        BM, BN, NR_DYN_K, false, true, true,
        tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(sA, sB, sC);
}

template <int BM, int BN>
static inline void nr_gemm_fp8_epi_impl(
    constant NrGemmFp8Params& p,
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

    device uchar* a_ptr = reinterpret_cast<device uchar*>(p.a_va);
    device uchar* b_ptr = reinterpret_cast<device uchar*>(p.b_va) + ulong(batch) * ulong(p.n) * ulong(p.k);
    uint a_col = ((p.flags & NR_F_BROADCAST_INPUT) != 0u) ? 0u : (batch * p.k);

    auto tA = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        a_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tB = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        b_ptr, dextents<int, 2>(int(p.k), int(p.n)));
    auto tT = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp, dextents<int, 2>(BN, BM));
    auto sA = tA.slice(int(a_col), int(tile_m));
    auto sB = tB.slice(0, int(tile_n));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        BM, BN, NR_DYN_K, false, true, true,
        tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(sA, sB, tT);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const bool has_res = (p.flags & NR_F_RESIDUAL) != 0u;
    const bool res_e4 = (p.flags & NR_F_RESIDUAL_E4) != 0u;
    const bool scale_res = (p.flags & NR_F_SCALE_RESIDUAL) != 0u;
    const bool do_silu = (p.flags & NR_F_SILU) != 0u;
    const bool do_quant = (p.flags & (NR_F_QUANTIZE | NR_F_DUAL)) != 0u;
    const bool do_f16 = (p.flags & NR_F_QUANTIZE) == 0u;

    const uint n_cols4 = uint(BN / 4);
    const uint total4 = uint(BM * BN) / 4u;
    const uint stride4 = p.output_stride / 4u;
    const uint out_c4_base = (batch * p.n + tile_n) / 4u;
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(tmp);
    device half4* out16_4 = reinterpret_cast<device half4*>(p.out_f16_va);
    device uchar4* out8_4 = reinterpret_cast<device uchar4*>(p.out_e4_va);
    device const uchar4* res8_4 = reinterpret_cast<device const uchar4*>(p.res_va);
    device const half4* res16_4 = reinterpret_cast<device const half4*>(p.res_va);
    device const half4* aux4 = reinterpret_cast<device const half4*>(p.aux_va);

    for (uint i = tid; i < total4; i += 128u) {
        uint r = i / n_cols4;
        uint c4 = i % n_cols4;
        uint row = tile_m + r;
        uint col = tile_n + c4 * 4u;
        if (row >= p.rows || col >= p.n) continue;
        half4 v = src4[i];
        ulong oidx4 = ulong(row) * ulong(stride4) + ulong(out_c4_base + c4);
        if (has_res) {
            half4 rv = res_e4 ? nr_unpack_e4(res8_4[oidx4]) : res16_4[oidx4];
            if (scale_res) rv *= aux4[col / 4u];
            v += rv;
        }
        if (do_silu) v = nr_silu_h4(v);
        if (do_f16) out16_4[oidx4] = v;
        if (do_quant) out8_4[oidx4] = nr_pack_e4(v);
    }
}

#define NR_DEF_GEMM_PAIR(BM, BN) \
kernel void nr_gemm_fp8_fast_plain_##BM##x##BN( \
    constant NrGemmFp8Params& p [[buffer(0)]], \
    uint3 tgid [[threadgroup_position_in_grid]]) { \
    nr_gemm_fp8_plain_impl<BM, BN>(p, tgid); \
} \
kernel void nr_gemm_fp8_fast_epi_##BM##x##BN( \
    constant NrGemmFp8Params& p [[buffer(0)]], \
    uint3 tgid [[threadgroup_position_in_grid]], \
    uint tid [[thread_index_in_threadgroup]]) { \
    threadgroup uint4 tmp_v[(BM * BN) / 8]; \
    nr_gemm_fp8_epi_impl<BM, BN>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v)); \
}

NR_DEF_GEMM_PAIR(64, 32)
NR_DEF_GEMM_PAIR(64, 64)
NR_DEF_GEMM_PAIR(32, 64)
#undef NR_DEF_GEMM_PAIR

// ---- Standalone FP16 adapter/head GEMM (16->32 dual, 32->4 f32) ----

template <int K_STATIC, int BN>
static inline void nr_gemm_f16_fast_impl(
    constant NrGemmF16Params& p,
    uint3 tgid,
    uint tid,
    threadgroup half* tmp)
{
    uint tile_m = (tgid.y + tgid.z * 65535u) * 64u;
    uint tile_n = tgid.x * uint(BN);
    if (tile_m >= p.rows || tile_n >= p.n) return;

    device half* a_ptr = reinterpret_cast<device half*>(p.a_va);
    device half* b_ptr = reinterpret_cast<device half*>(p.b_va);
    auto tA = tensor<device half, dextents<int, 2>, tensor_inline>(a_ptr, dextents<int, 2>(K_STATIC, int(p.rows)));
    auto tB = tensor<device half, dextents<int, 2>, tensor_inline>(b_ptr, dextents<int, 2>(int(p.padded_n), K_STATIC));
    auto tT = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp, dextents<int, 2>(BN, 64));
    auto sA = tA.slice(0, int(tile_m));
    auto sB = tB.slice(int(tile_n), 0);
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, BN, K_STATIC, false, false, true,
        tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(sA, sB, tT);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const bool out_f32 = (p.flags & NR_F_OUT_F32) != 0u;
    const bool do_quant = (p.flags & (NR_F_QUANTIZE | NR_F_DUAL)) != 0u;
    const bool do_f16 = !out_f32 && (p.flags & NR_F_QUANTIZE) == 0u;
    const uint n4 = uint(BN / 4);
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(tmp);
    device float4* o32 = reinterpret_cast<device float4*>(p.out_va);
    device half4* o16 = reinterpret_cast<device half4*>(p.out_va);
    device uchar4* o8 = reinterpret_cast<device uchar4*>(p.out_e4_va);
    for (uint i = tid; i < 64u * n4; i += 128u) {
        uint r = i / n4;
        uint c4 = i % n4;
        uint row = tile_m + r;
        uint col = tile_n + c4 * 4u;
        if (row >= p.rows || col >= p.n) continue;
        half4 v = src4[i];
        ulong oidx4 = ulong(row) * ulong(p.n / 4u) + ulong(col / 4u);
        if (out_f32) o32[oidx4] = float4(v);
        if (do_f16) o16[oidx4] = v;
        if (do_quant) o8[oidx4] = nr_pack_e4(v);
    }
}

kernel void nr_gemm_f16_fast_16x32(
    constant NrGemmF16Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 tmp_v[256]; // 4 KB
    nr_gemm_f16_fast_impl<16, 32>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v));
}

kernel void nr_gemm_f16_fast_32x16(
    constant NrGemmF16Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 tmp_v[128]; // 2 KB
    nr_gemm_f16_fast_impl<32, 16>(p, tgid, tid, reinterpret_cast<threadgroup half*>(tmp_v));
}

// ---- Fused 2-layer MLP (W1 -> SiLU -> E4 -> W2) in 16 KB TG ----
// Expert C=64/128/256: broadcast input [rows][k], W1 [e][128][k], W2 [e][32][128], out [rows][e*32].
// Split-512 w2+w3: strided input [rows][512], W1 [8][256][64], W2 [8][64][256], out [rows][512].

kernel void nr_fused_mlp_expert_fast(
    constant NrFusedMlpParams& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint batch = tgid.x;
    uint tile_m = (tgid.y + tgid.z * 65535u) * 64u;
    if (batch >= p.batches || tile_m >= p.rows) return;

    threadgroup uint4 buf_v[1024]; // 16 KB = 64 x 128 half
    threadgroup half* h_tg = reinterpret_cast<threadgroup half*>(buf_v);

    device uchar* x_ptr = reinterpret_cast<device uchar*>(p.in_va);
    device uchar* w1_ptr = reinterpret_cast<device uchar*>(p.w1_va) + ulong(batch) * 128ul * ulong(p.k);
    device uchar* w2_ptr = reinterpret_cast<device uchar*>(p.w2_va) + ulong(batch) * 32ul * 128ul;
    auto tX = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        x_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tW1 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        w1_ptr, dextents<int, 2>(int(p.k), 128));
    auto tW2 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        w2_ptr, dextents<int, 2>(128, 32));
    auto tH = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_tg, dextents<int, 2>(128, 64));
    auto sX = tX.slice(0, int(tile_m));

    constexpr auto d1 = tensor_ops::matmul2d_descriptor(
        64, 128, NR_DYN_K, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d2 = tensor_ops::matmul2d_descriptor(
        64, 32, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d1, execution_simdgroups<4>> op1;
    tensor_ops::matmul2d<d2, execution_simdgroups<4>> op2;
    op1.run(sX, tW1, tH);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half4* h4 = reinterpret_cast<threadgroup half4*>(buf_v);
    for (uint i = tid; i < 64u * 32u; i += 128u) {
        h4[i] = nr_e4_rt4(nr_silu_h4(h4[i]));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto cY = op2.template get_destination_cooperative_tensor<decltype(tH), decltype(tW2), half>();
    op2.run(tH, tW2, cY);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tY = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_tg, dextents<int, 2>(32, 64));
    cY.store(tY);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 128 threads = 64 rows * 2 halves (16 cols = 4 half4 each)
    uint r = tid >> 1u;
    uint row = tile_m + r;
    if (row >= p.rows) return;
    uint hc4 = (tid & 1u) * 4u;
    device uchar4* dst4 = reinterpret_cast<device uchar4*>(p.out_va)
        + ulong(row) * ulong(p.output_stride / 4u) + ulong(batch * 8u + hc4);
    threadgroup const half4* y4 = h4 + r * 8u + hc4;
    dst4[0] = nr_pack_e4(y4[0]);
    dst4[1] = nr_pack_e4(y4[1]);
    dst4[2] = nr_pack_e4(y4[2]);
    dst4[3] = nr_pack_e4(y4[3]);
}

kernel void nr_fused_mlp_s512_fast(
    constant NrFusedMlpParams& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint batch = tgid.x;
    uint tile_m = (tgid.y + tgid.z * 65535u) * 64u;
    if (batch >= p.batches || tile_m >= p.rows) return;

    threadgroup uint4 buf_v[1024]; // 16 KB = 64 x 128 half
    threadgroup half* h_tg = reinterpret_cast<threadgroup half*>(buf_v);
    threadgroup half4* h4 = reinterpret_cast<threadgroup half4*>(buf_v);

    device uchar* x_ptr = reinterpret_cast<device uchar*>(p.in_va);
    device uchar* w1_ptr = reinterpret_cast<device uchar*>(p.w1_va) + ulong(batch) * 256ul * 64ul;
    device uchar* w2_ptr = reinterpret_cast<device uchar*>(p.w2_va) + ulong(batch) * 64ul * 256ul;
    auto tX = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        x_ptr, dextents<int, 2>(int(p.input_stride), int(p.rows)));
    auto tW1 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        w1_ptr, dextents<int, 2>(64, 256));
    auto tW2 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        w2_ptr, dextents<int, 2>(256, 64));
    auto tH = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_tg, dextents<int, 2>(128, 64));
    auto sX = tX.slice(int(batch * 64u), int(tile_m));

    constexpr auto d1 = tensor_ops::matmul2d_descriptor(
        64, 128, 64, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d2_mul = tensor_ops::matmul2d_descriptor(
        64, 64, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d2_mac = tensor_ops::matmul2d_descriptor(
        64, 64, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    tensor_ops::matmul2d<d1, execution_simdgroups<4>> op1;
    tensor_ops::matmul2d<d2_mul, execution_simdgroups<4>> op2_mul;
    tensor_ops::matmul2d<d2_mac, execution_simdgroups<4>> op2_mac;
    auto sW2_0 = tW2.slice(0, 0);
    auto cY = op2_mac.template get_destination_cooperative_tensor<decltype(tH), decltype(sW2_0), half>();

    for (int hb = 0; hb < 256; hb += 128) {
        auto sW1 = tW1.slice(0, hb);
        auto sW2 = tW2.slice(hb, 0);
        op1.run(sX, sW1, tH);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < 64u * 32u; i += 128u) {
            h4[i] = nr_e4_rt4(nr_silu_h4(h4[i]));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (hb == 0) op2_mul.run(tH, sW2, cY);
        else op2_mac.run(tH, sW2, cY);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    auto tY = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_tg, dextents<int, 2>(64, 64));
    cY.store(tY);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar4* dst4 = reinterpret_cast<device uchar4*>(p.out_va);
    const uint stride4 = p.output_stride / 4u;
    const uint b4 = batch * 16u;
    for (uint i = tid; i < 64u * 16u; i += 128u) {
        uint r = i >> 4u;
        uint c4 = i & 15u;
        uint row = tile_m + r;
        if (row >= p.rows) continue;
        dst4[ulong(row) * ulong(stride4) + ulong(b4 + c4)] = nr_pack_e4(h4[i]);
    }
}

// ---- Fused C=32 Swin block in 16 KB TG (6 dispatches -> 1) ----
// W1(32->128) -> SiLU -> E4 -> W2(128->32) + skip*s -> QKV(32->96) -> norm -> 8x8 attn -> proj + ffn*s

kernel void nr_fused_block32_fast(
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

    threadgroup uint4 buf_v[1024]; // 16 KB (2 TGs/core)
    threadgroup uchar* buf = reinterpret_cast<threadgroup uchar*>(buf_v);
    threadgroup half* buf_h = reinterpret_cast<threadgroup half*>(buf_v);

    // 1. Load 64 x 32 E4 input into buf[0..2048] (128 threads = 64 tokens * 16 B uint4).
    const uint tok2 = tid >> 1u;
    const uint c16 = (tid & 1u) * 16u;
    const int px2 = win_x + int(tok2 & 7u);
    const int py2 = win_y + int(tok2 >> 3u);
    const bool valid2 = (px2 >= 0 && py2 >= 0 && px2 < int(p.width) && py2 < int(p.height));
    const ulong pix2 = valid2 ? (ulong(py2) * ulong(p.width) + ulong(px2)) : 0ul;
    threadgroup uint4* x_tg = buf_v; // 128 * 16 B = 2 KB
    if (valid2) {
        x_tg[tid] = *reinterpret_cast<device const uint4*>(
            reinterpret_cast<device const uchar*>(p.in_va) + pix2 * 32ul + ulong(c16));
    } else {
        x_tg[tid] = uint4(0u);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 2. FFN W1: 64 x 128 x 32 (e4 x e4 -> half regs).
    auto tX = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(buf, dextents<int, 2>(32, 64));
    auto tW1 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device uchar*>(p.w1_va), dextents<int, 2>(32, 128));
    constexpr auto d_w1 = tensor_ops::matmul2d_descriptor(
        64, 128, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_w1, execution_simdgroups<4>> op_w1;
    auto cH = op_w1.template get_destination_cooperative_tensor<decltype(tX), decltype(tW1), half>();
    op_w1.run(tX, tW1, cH);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tH = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(buf_h, dextents<int, 2>(128, 64));
    cH.store(tH);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup half4* buf_h4 = reinterpret_cast<threadgroup half4*>(buf_v);
    for (uint i = tid; i < 64u * 32u; i += 128u) {
        buf_h4[i] = nr_e4_rt4(nr_silu_h4(buf_h4[i]));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 3. FFN W2: 64 x 32 x 128 (half x e4 -> half regs).
    auto tW2 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device uchar*>(p.w2_va), dextents<int, 2>(128, 32));
    constexpr auto d_w2 = tensor_ops::matmul2d_descriptor(
        64, 32, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_w2, execution_simdgroups<4>> op_w2;
    auto cFfn = op_w2.template get_destination_cooperative_tensor<decltype(tH), decltype(tW2), half>();
    op_w2.run(tH, tW2, cFfn);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Store ffn_f16 at buf[0..4096], add skip * ffn_skip_scale, write ffn_e4 at buf[4096..6144].
    auto tFfn = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(buf_h, dextents<int, 2>(32, 64));
    cFfn.store(tFfn);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    {
        uint hc4 = (tid & 1u) * 4u;
        device const half4* fs = reinterpret_cast<device const half4*>(p.ffn_skip_va) + hc4;
        threadgroup half4* dst_f16 = buf_h4 + tok2 * 8u + hc4;
        threadgroup uchar4* dst_e4 = reinterpret_cast<threadgroup uchar4*>(buf + 4096u) + tok2 * 8u + hc4;
        half4 s0 = half4(0.0h), s1 = half4(0.0h), s2 = half4(0.0h), s3 = half4(0.0h);
        if (valid2) {
            if ((p.flags & NR_FB_SKIP_F16) != 0u) {
                device const half4* sp = reinterpret_cast<device const half4*>(p.skip_va) + pix2 * 8ul + hc4;
                s0 = sp[0]; s1 = sp[1]; s2 = sp[2]; s3 = sp[3];
            } else {
                device const uchar4* sp = reinterpret_cast<device const uchar4*>(p.skip_va) + pix2 * 8ul + hc4;
                s0 = nr_unpack_e4(sp[0]); s1 = nr_unpack_e4(sp[1]);
                s2 = nr_unpack_e4(sp[2]); s3 = nr_unpack_e4(sp[3]);
            }
        }
        half4 r0 = fma(s0, fs[0], dst_f16[0]);
        half4 r1 = fma(s1, fs[1], dst_f16[1]);
        half4 r2 = fma(s2, fs[2], dst_f16[2]);
        half4 r3 = fma(s3, fs[3], dst_f16[3]);
        dst_f16[0] = r0; dst_f16[1] = r1; dst_f16[2] = r2; dst_f16[3] = r3;
        dst_e4[0] = nr_pack_e4(r0); dst_e4[1] = nr_pack_e4(r1);
        dst_e4[2] = nr_pack_e4(r2); dst_e4[3] = nr_pack_e4(r3);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 4. QKV: 64 x 96 x 32 (e4 at buf[4096..6144] -> half regs -> buf[4096..16384]).
    // ffn_f16 stays safely at buf[0..4096].
    auto tFfnE4 = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        buf + 4096u, dextents<int, 2>(32, 64));
    auto tWqkv = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device uchar*>(p.qkv_va), dextents<int, 2>(32, 96));
    constexpr auto d_qkv = tensor_ops::matmul2d_descriptor(
        64, 96, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_qkv, execution_simdgroups<4>> op_qkv;
    auto cQkv = op_qkv.template get_destination_cooperative_tensor<decltype(tFfnE4), decltype(tWqkv), half>();
    op_qkv.run(tFfnE4, tWqkv, cQkv);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half* qkv_tg = reinterpret_cast<threadgroup half*>(buf + 4096u);
    auto tQkv = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(qkv_tg, dextents<int, 2>(96, 64));
    cQkv.store(tQkv);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 5. Cosine norm (4 simdgroups x 16 tokens x 32 lanes) -> pack to E4 in registers.
    const half learned = half(*reinterpret_cast<device const float*>(p.attn_scale_va));
    uchar4 qe[4], ke[4], ve[4];
    for (uint g = 0u; g < 4u; ++g) {
        half4 qv = half4(0.0h), kv = half4(0.0h), vv = half4(0.0h);
        for (uint j = 0u; j < 4u; ++j) {
            uint tok = sgid * 16u + g * 4u + j;
            int tx = win_x + int(tok & 7u);
            int ty = win_y + int(tok >> 3u);
            if (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height)) {
                threadgroup const half* row = qkv_tg + tok * 96u;
                half q = row[lane];
                half k = row[32u + lane];
                half v = row[64u + lane];
                float sq = simd_sum(float(q) * float(q));
                float sk = simd_sum(float(k) * float(k));
                half qn = sq > 0.0f ? half(rsqrt(sq)) : half(0.0h);
                half kn = sk > 0.0f ? half(rsqrt(sk)) : half(0.0h);
                qv[j] = (q * qn) * learned;
                kv[j] = k * kn;
                vv[j] = v;
            }
        }
        qe[g] = nr_pack_e4(qv);
        ke[g] = nr_pack_e4(kv);
        ve[g] = nr_pack_e4(vv);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // vs: buf[4096..6144], qs: buf[6144..8192], ks: buf[8192..10240]
    threadgroup uchar* vs = buf + 4096u;
    threadgroup uchar* qs = buf + 6144u;
    threadgroup uchar* ks = buf + 8192u;
    for (uint g = 0u; g < 4u; ++g) {
        for (uint j = 0u; j < 4u; ++j) {
            uint tok = sgid * 16u + g * 4u + j;
            uint pt = nr_tiled_token(tok);
            qs[tok * 32u + lane] = qe[g][j];
            ks[pt * 32u + lane] = ke[g][j];
            vs[pt * 32u + lane] = ve[g][j];
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 6. Attention S = Q K^T -> scores at buf[6144..14336] (8 KB).
    auto tQ = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 64));
    auto tK = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), half>();
    op_s.run(tQ, tK, cS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half* scores = reinterpret_cast<threadgroup half*>(buf + 6144u);
    auto tS = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(64, 64));
    cS.store(tS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half* prior = reinterpret_cast<device const half*>(p.prior_va);
    for (uint r = sgid; r < 64u; r += 4u) {
        uint ro = r * 64u;
        half e0 = nr_exp_weight_h(scores[ro + lane] + prior[ro + lane]);
        half e1 = nr_exp_weight_h(scores[ro + lane + 32u] + prior[ro + lane + 32u]);
        half rcp = half(1.0f / simd_sum(float(e0) + float(e1)));
        scores[ro + lane] = e0 * rcp;
        scores[ro + lane + 32u] = e1 * rcp;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 7. O = P V -> attn at buf[4096..8192] (4 KB half).
    auto tV = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        64, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;
    auto cO = op_o.template get_destination_cooperative_tensor<decltype(tS), decltype(tV), half>();
    op_o.run(tS, tV, cO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    threadgroup half* attn_tg = reinterpret_cast<threadgroup half*>(buf + 4096u);
    auto tAttn = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(attn_tg, dextents<int, 2>(32, 64));
    cO.store(tAttn);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 8. Proj: 64 x 32 x 32 (half x e4 -> half) + ffn_f16 * attn_skip_scale.
    auto tWp = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        reinterpret_cast<device uchar*>(p.proj_va), dextents<int, 2>(32, 32));
    constexpr auto d_p = tensor_ops::matmul2d_descriptor(
        64, 32, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_p, execution_simdgroups<4>> op_p;
    auto cOut = op_p.template get_destination_cooperative_tensor<decltype(tAttn), decltype(tWp), half>();
    op_p.run(tAttn, tWp, cOut);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    cOut.store(tAttn);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (!valid2) return;
    uint hc4 = (tid & 1u) * 4u;
    device const half4* as = reinterpret_cast<device const half4*>(p.attn_skip_va) + hc4;
    threadgroup const half4* skip4 = buf_h4 + tok2 * 8u + hc4;
    threadgroup const half4* out4 = reinterpret_cast<threadgroup const half4*>(attn_tg) + tok2 * 8u + hc4;
    half4 r0 = fma(skip4[0], as[0], out4[0]);
    half4 r1 = fma(skip4[1], as[1], out4[1]);
    half4 r2 = fma(skip4[2], as[2], out4[2]);
    half4 r3 = fma(skip4[3], as[3], out4[3]);
    if ((p.flags & NR_FB_OUT_E4) != 0u) {
        device uchar4* de = reinterpret_cast<device uchar4*>(p.out_e4_va) + pix2 * 8ul + hc4;
        de[0] = nr_pack_e4(r0); de[1] = nr_pack_e4(r1);
        de[2] = nr_pack_e4(r2); de[3] = nr_pack_e4(r3);
    }
    if ((p.flags & NR_FB_OUT_F16) != 0u) {
        device half4* df = reinterpret_cast<device half4*>(p.out_f16_va) + pix2 * 8ul + hc4;
        df[0] = r0; df[1] = r1; df[2] = r2; df[3] = r3;
    }
}

// ---- Fused cosine-norm + 8x8 window attention in 10 KB TG (C=64/128/256/512) ----

kernel void nr_fused_norm_winattn_fast(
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
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);
    const half learned = half(reinterpret_cast<device const float*>(p.scale_va)[head]);

    // 10 KB TG total (vs 2 KB + scores 8 KB aliased with qs 2 KB + ks 2 KB).
    threadgroup uint4 buf_v[640];
    threadgroup uchar* vs = reinterpret_cast<threadgroup uchar*>(buf_v);
    threadgroup uchar* qs = vs + 2048u;
    threadgroup uchar* ks = vs + 4096u;
    threadgroup half* scores = reinterpret_cast<threadgroup half*>(vs + 2048u);

    for (uint g = 0u; g < 4u; ++g) {
        half4 qv = half4(0.0h), kv = half4(0.0h), vv = half4(0.0h);
        for (uint j = 0u; j < 4u; ++j) {
            uint tok = sgid * 16u + g * 4u + j;
            int tx = win_x + int(tok & 7u);
            int ty = win_y + int(tok >> 3u);
            if (tx >= 0 && ty >= 0 && tx < int(p.width) && ty < int(p.height)) {
                ulong base = (ulong(ty) * ulong(p.width) + ulong(tx)) * stride3 + head_base;
                half q = qkv[base + lane];
                half k = qkv[base + 32u + lane];
                half v = qkv[base + 64u + lane];
                float sq = simd_sum(float(q) * float(q));
                float sk = simd_sum(float(k) * float(k));
                half qn = sq > 0.0f ? half(rsqrt(sq)) : half(0.0h);
                half kn = sk > 0.0f ? half(rsqrt(sk)) : half(0.0h);
                qv[j] = (q * qn) * learned;
                kv[j] = k * kn;
                vv[j] = v;
            }
        }
        uchar4 qe = nr_pack_e4(qv);
        uchar4 ke = nr_pack_e4(kv);
        uchar4 ve = nr_pack_e4(vv);
        for (uint j = 0u; j < 4u; ++j) {
            uint tok = sgid * 16u + g * 4u + j;
            uint pt = nr_tiled_token(tok);
            qs[tok * 32u + lane] = qe[j];
            ks[pt * 32u + lane] = ke[j];
            vs[pt * 32u + lane] = ve[j];
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tQ = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 64));
    auto tK = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), half>();
    op_s.run(tQ, tK, cS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tS = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(64, 64));
    cS.store(tS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint r = sgid; r < 64u; r += 4u) {
        uint ro = r * 64u;
        half e0 = nr_exp_weight_h(scores[ro + lane] + prior[ro + lane]);
        half e1 = nr_exp_weight_h(scores[ro + lane + 32u] + prior[ro + lane + 32u]);
        half rcp = half(1.0f / simd_sum(float(e0) + float(e1)));
        scores[ro + lane] = e0 * rcp;
        scores[ro + lane + 32u] = e1 * rcp;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tV = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        64, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;
    auto cO = op_o.template get_destination_cooperative_tensor<decltype(tS), decltype(tV), half>();
    op_o.run(tS, tV, cO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tO = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(32, 64));
    cO.store(tO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    uint tok2 = tid >> 1u;
    int qx = win_x + int(tok2 & 7u);
    int qy = win_y + int(tok2 >> 3u);
    if (qx < 0 || qy < 0 || qx >= int(p.width) || qy >= int(p.height)) return;
    uint hc4 = (tid & 1u) * 4u;
    ulong ob = (ulong(qy) * ulong(p.width) + ulong(qx)) * ulong(p.channels) + ulong(head) * 32ul;
    device uchar4* d4 = reinterpret_cast<device uchar4*>(out + ob) + hc4;
    threadgroup const half4* o4 = reinterpret_cast<threadgroup const half4*>(scores) + tok2 * 8u + hc4;
    d4[0] = nr_pack_e4(o4[0]); d4[1] = nr_pack_e4(o4[1]);
    d4[2] = nr_pack_e4(o4[2]); d4[3] = nr_pack_e4(o4[3]);
}

// Standalone fast 8x8 window attention (takes pre-normalized E4M3 QKV, 10 KB TG).
kernel void nr_window_attend_fast(
    constant NrWinAttnParams& p [[buffer(0)]],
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
    device const uchar* qkv = reinterpret_cast<device const uchar*>(p.qkv_va);
    device const half* prior = reinterpret_cast<device const half*>(p.prior_va) + ulong(head) * 4096ul;
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);

    threadgroup uint4 buf_v[640];
    threadgroup uchar* vs = reinterpret_cast<threadgroup uchar*>(buf_v);
    threadgroup uchar* qs = vs + 2048u;
    threadgroup uchar* ks = vs + 4096u;
    threadgroup half* scores = reinterpret_cast<threadgroup half*>(vs + 2048u);

    uint tok2 = tid >> 1u;
    uint c16 = (tid & 1u) * 16u;
    int qx2 = win_x + int(tok2 & 7u);
    int qy2 = win_y + int(tok2 >> 3u);
    if (qx2 >= 0 && qy2 >= 0 && qx2 < int(p.width) && qy2 < int(p.height)) {
        *reinterpret_cast<threadgroup uint4*>(qs + tid * 16u) =
            *reinterpret_cast<device const uint4*>(qkv + (ulong(qy2) * ulong(p.width) + ulong(qx2)) * stride3 + head_base + c16);
    } else {
        *reinterpret_cast<threadgroup uint4*>(qs + tid * 16u) = uint4(0u);
    }
    uint kl = nr_inverse_tiled_token(tok2);
    int kx = win_x + int(kl & 7u);
    int ky = win_y + int(kl >> 3u);
    if (kx >= 0 && ky >= 0 && kx < int(p.width) && ky < int(p.height)) {
        ulong kb = (ulong(ky) * ulong(p.width) + ulong(kx)) * stride3 + head_base + c16;
        *reinterpret_cast<threadgroup uint4*>(ks + tid * 16u) = *reinterpret_cast<device const uint4*>(qkv + kb + 32ul);
        *reinterpret_cast<threadgroup uint4*>(vs + tid * 16u) = *reinterpret_cast<device const uint4*>(qkv + kb + 64ul);
    } else {
        *reinterpret_cast<threadgroup uint4*>(ks + tid * 16u) = uint4(0u);
        *reinterpret_cast<threadgroup uint4*>(vs + tid * 16u) = uint4(0u);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tQ = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 64));
    auto tK = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        64, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_s, execution_simdgroups<4>> op_s;
    auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQ), decltype(tK), half>();
    op_s.run(tQ, tK, cS);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    auto tS = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(64, 64));
    cS.store(tS);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint r = sgid; r < 64u; r += 4u) {
        uint ro = r * 64u;
        half e0 = nr_exp_weight_h(scores[ro + lane] + prior[ro + lane]);
        half e1 = nr_exp_weight_h(scores[ro + lane + 32u] + prior[ro + lane + 32u]);
        half rcp = half(1.0f / simd_sum(float(e0) + float(e1)));
        scores[ro + lane] = e0 * rcp;
        scores[ro + lane + 32u] = e1 * rcp;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tV = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        64, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_o, execution_simdgroups<4>> op_o;
    auto cO = op_o.template get_destination_cooperative_tensor<decltype(tS), decltype(tV), half>();
    op_o.run(tS, tV, cO);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    auto tO = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(32, 64));
    cO.store(tO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (qx2 < 0 || qy2 < 0 || qx2 >= int(p.width) || qy2 >= int(p.height)) return;
    uint hc4 = (tid & 1u) * 4u;
    device uchar4* d4 = reinterpret_cast<device uchar4*>(out + (ulong(qy2) * ulong(p.width) + ulong(qx2)) * ulong(p.channels) + ulong(head) * 32ul) + hc4;
    threadgroup const half4* o4 = reinterpret_cast<threadgroup const half4*>(scores) + tok2 * 8u + hc4;
    d4[0] = nr_pack_e4(o4[0]); d4[1] = nr_pack_e4(o4[1]);
    d4[2] = nr_pack_e4(o4[2]); d4[3] = nr_pack_e4(o4[3]);
}

// ---- Fast ViT global normalize (1 simdgroup = 1 token*head) & streamed attend ----

kernel void nr_global_normalize_fast(
    constant NrNormParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint id = (tgid.x + tgid.y * 65535u) * 4u + sgid; // 4 simdgroups = 128 threads/TG
    if (id >= p.padded_tokens * p.heads) return;
    uint token = id / p.heads;
    uint head = id % p.heads;
    ulong base = ulong(token) * ulong(p.channels) * 3ul + ulong(head) * 96ul;
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);
    if (token >= p.tokens) {
        if (lane < 24u) reinterpret_cast<device uchar4*>(out + base)[lane] = uchar4(0u);
        return;
    }
    device const half* qkv = reinterpret_cast<device const half*>(p.qkv_va);
    half q = qkv[base + lane];
    half k = qkv[base + 32u + lane];
    half v = qkv[base + 64u + lane];
    float sq = simd_sum(float(q) * float(q));
    float sk = simd_sum(float(k) * float(k));
    half learned = half(reinterpret_cast<device const float*>(p.scale_va)[head]) * half(sqrt(32.0f));
    half nq = (sq > 0.0f ? (q * half(rsqrt(sq))) : half(0.0h)) * learned;
    half nk = sk > 0.0f ? (k * half(rsqrt(sk))) : half(0.0h);
    half4 q4 = half4(quad_broadcast(nq, 0), quad_broadcast(nq, 1), quad_broadcast(nq, 2), quad_broadcast(nq, 3));
    half4 k4 = half4(quad_broadcast(nk, 0), quad_broadcast(nk, 1), quad_broadcast(nk, 2), quad_broadcast(nk, 3));
    half4 v4 = half4(quad_broadcast(v, 0), quad_broadcast(v, 1), quad_broadcast(v, 2), quad_broadcast(v, 3));
    if ((lane & 3u) == 0u) {
        uint c4 = lane >> 2u;
        reinterpret_cast<device uchar4*>(out + base)[c4] = nr_pack_e4(q4);
        reinterpret_cast<device uchar4*>(out + base + 32u)[c4] = nr_pack_e4(k4);
        reinterpret_cast<device uchar4*>(out + base + 64u)[c4] = nr_pack_e4(v4);
    }
}

// Streamed ViT global attention: 1 TG = 128 threads = 1 (head, 32-query tile), ~9.2 KB TG.
kernel void nr_global_attend_fast(
    constant NrGlobAttnParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    uint head = tgid.x;
    uint q_tile = tgid.y;
    ulong stride3 = ulong(p.channels) * 3ul;
    ulong head_base = ulong(head) * 96ul;
    device const uchar* qkv = reinterpret_cast<device const uchar*>(p.qkv_va);
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);

    threadgroup uint4 qs_v[64];     // 1 KB (32 x 32)
    threadgroup uint4 ks_v[128];    // 2 KB (64 x 32)
    threadgroup uint4 vs_v[128];    // 2 KB (64 x 32)
    threadgroup uint4 sc_v[256];    // 4 KB (32 x 64 half)
    threadgroup float totals[32];   // 128 B
    threadgroup uchar* qs = reinterpret_cast<threadgroup uchar*>(qs_v);
    threadgroup uchar* ks = reinterpret_cast<threadgroup uchar*>(ks_v);
    threadgroup uchar* vs = reinterpret_cast<threadgroup uchar*>(vs_v);
    threadgroup half* scores = reinterpret_cast<threadgroup half*>(sc_v);

    if (tid < 64u) {
        uint qr = tid >> 1u;
        uint c16 = (tid & 1u) * 16u;
        uint tok = q_tile * 32u + qr;
        qs_v[tid] = (tok < p.tokens)
            ? *reinterpret_cast<device const uint4*>(qkv + ulong(tok) * stride3 + head_base + c16)
            : uint4(0u);
    }
    if (tid < 32u) totals[tid] = 0.0f;
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tQ = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(qs, dextents<int, 2>(32, 32));
    auto tK = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(ks, dextents<int, 2>(32, 64));
    auto tS = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(64, 32));
    auto tV = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(vs, dextents<int, 2>(32, 64));
    constexpr auto desc_s = tensor_ops::matmul2d_descriptor(
        32, 64, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto desc_o_mul = tensor_ops::matmul2d_descriptor(
        32, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto desc_o_mac = tensor_ops::matmul2d_descriptor(
        32, 32, 64, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    tensor_ops::matmul2d<desc_s, execution_simdgroups<4>> op_s;
    tensor_ops::matmul2d<desc_o_mul, execution_simdgroups<4>> op_o_mul;
    tensor_ops::matmul2d<desc_o_mac, execution_simdgroups<4>> op_o_mac;
    auto cO = op_o_mac.template get_destination_cooperative_tensor<decltype(tS), decltype(tV), half>();

    const uint kr2 = tid >> 1u;
    const uint c16 = (tid & 1u) * 16u;
    for (uint k_base = 0u; k_base < p.padded_tokens; k_base += 64u) {
        ulong kb = ulong(k_base + kr2) * stride3 + head_base + c16;
        ks_v[tid] = *reinterpret_cast<device const uint4*>(qkv + kb + 32ul);
        vs_v[tid] = *reinterpret_cast<device const uint4*>(qkv + kb + 64ul);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        op_s.run(tQ, tK, tS);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        for (uint r = sgid; r < 32u; r += 4u) {
            uint ro = r * 64u;
            half e0 = nr_vit_exp_weight_h(scores[ro + lane]);
            half e1 = nr_vit_exp_weight_h(scores[ro + lane + 32u]);
            float blk = simd_sum(float(e0) + float(e1));
            scores[ro + lane] = e0;
            scores[ro + lane + 32u] = e1;
            if (lane == 0u) totals[r] += blk;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        if (k_base == 0u) op_o_mul.run(tS, tV, cO);
        else op_o_mac.run(tS, tV, cO);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    if (tid < 32u) {
        float tot = totals[tid];
        uint padding = p.padded_tokens - p.tokens;
        if (padding > 0u) tot -= float(nr_vit_exp_weight_h(half(0.0h))) * float(padding);
        totals[tid] = (tot > 0.0f) ? (1.0f / tot) : 0.0f;
    }
    auto tO = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(scores, dextents<int, 2>(32, 32));
    cO.store(tO);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (tid < 64u) {
        uint qr = tid >> 1u;
        uint tok = q_tile * 32u + qr;
        if (tok >= p.tokens) return;
        uint hc4 = (tid & 1u) * 4u;
        half rcp = half(totals[qr]);
        threadgroup const half4* o4 = reinterpret_cast<threadgroup const half4*>(scores) + qr * 8u + hc4;
        device uchar4* d4 = reinterpret_cast<device uchar4*>(out + ulong(tok) * ulong(p.channels) + ulong(head) * 32ul) + hc4;
        d4[0] = nr_pack_e4(o4[0] * rcp); d4[1] = nr_pack_e4(o4[1] * rcp);
        d4[2] = nr_pack_e4(o4[2] * rcp); d4[3] = nr_pack_e4(o4[3] * rcp);
    }
}

// ---- Vectorized hardware-FP8 elementwise ops (no integer division, uchar4/half4) ----

kernel void nr_ops_downsample_fp8_fast(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x;
    uint ox = gid.y;
    uint oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    uint sx = ox << 1u;
    uint sy = oy << 1u;
    uchar4 res = uchar4(0u);
    if (sx + 1u < p.in_w && sy + 1u < p.in_h) {
        device const half4* src = reinterpret_cast<device const half4*>(p.in16_va);
        ulong r0 = (ulong(sy) * ulong(p.in_w) + ulong(sx)) * ulong(ch4) + ulong(c4);
        ulong r1 = r0 + ulong(p.in_w) * ulong(ch4);
        half4 avg = ((src[r0] + src[r0 + ch4]) + (src[r1] + src[r1 + ch4])) * half(0.25h);
        res = nr_pack_e4(avg);
    }
    reinterpret_cast<device uchar4*>(p.out8_va)[(ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4)] = res;
}

kernel void nr_ops_post_blend_fast(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x;
    uint ox = gid.y;
    uint oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    ulong dst_i = (ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4);
    ulong src_i = (ulong(oy >> 1u) * ulong(p.in_w) + ulong(ox >> 1u)) * ulong(ch4) + ulong(c4);
    half4 up = nr_unpack_e4(reinterpret_cast<device const uchar4*>(p.in8_va)[src_i]);
    half4 ad = nr_unpack_e4(reinterpret_cast<device const uchar4*>(p.skip8_va)[dst_i]);
    half4 sa = reinterpret_cast<device const half4*>(p.aux_a_va)[c4];
    half4 sb = reinterpret_cast<device const half4*>(p.aux_b_va)[c4];
    half4 v = fma(ad, sb, up * sa);
    reinterpret_cast<device half4*>(p.out16_va)[dst_i] = v;
    reinterpret_cast<device uchar4*>(p.out8_va)[dst_i] = nr_pack_e4(v);
}

kernel void nr_ops_upsample_residual_fast(
    constant NrOpsParams& p [[buffer(0)]],
    uint3 gid [[thread_position_in_grid]])
{
    uint c4 = gid.x;
    uint ox = gid.y;
    uint oy = gid.z;
    uint ch4 = p.channels >> 2u;
    if (c4 >= ch4 || ox >= p.out_w || oy >= p.out_h) return;
    ulong dst_i = (ulong(oy) * ulong(p.out_w) + ulong(ox)) * ulong(ch4) + ulong(c4);
    ulong src_i = (ulong(oy >> 1u) * ulong(p.in_w) + ulong(ox >> 1u)) * ulong(ch4) + ulong(c4);
    half4 proj = reinterpret_cast<device const half4*>(p.in16_va)[src_i];
    half4 skip = nr_unpack_e4(reinterpret_cast<device const uchar4*>(p.skip8_va)[dst_i]);
    half4 sa = reinterpret_cast<device const half4*>(p.aux_a_va)[c4];
    half4 v = fma(skip, sa, proj);
    reinterpret_cast<device uchar4*>(p.out8_va)[dst_i] = nr_pack_e4(v);
    if (p.dual != 0u) reinterpret_cast<device half4*>(p.out16_va)[dst_i] = v;
}

#endif // __HAVE_METAL_FP8_E4M3_FORMAT_TYPE__
