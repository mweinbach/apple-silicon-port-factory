// DLSS 4.5 (rrlite preset M / L) front-end & back-end compute kernels:
// - 2-pass parallel auto-exposure on NGX's endpoint-aligned grid
// - Preset M folded input embedding (enc0_m: fast FP8 MPP, half MPP, exact K32)
// - Preset M folded expansion + head (dec0_m: fast FP8 MPP, half MPP, exact K32)
// - Tiled paired-row anisotropic-Gaussian reconstruction with hardware 5-tap
//   Catmull-Rom history and fused half-resolution history mean (post)
// - Tiled separable 5-tap 3->2 downsample with direct output write (down)

// ---------------------------------------------------------------------------
// 1. Exposure measurement (2-pass parallel reduction)
// ---------------------------------------------------------------------------
kernel void dlss45_exposure_reduce(
    constant Dlss45Params& p [[buffer(0)]],
    device uchar* S [[buffer(2)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup float partial[256];
    const uint sw = p.sw, sh = p.sh;
    const uint rw = p.render_w, rh = p.render_h;
    const uint cw = colorTex.get_width(), ch = colorTex.get_height();
    const uint bx = tgid.x * 32u, by = tgid.y * 32u;
    const float sx_scale = sw > 1u ? (float(rw - 1u) / float(sw - 1u)) : 0.0f;
    const float sy_scale = sh > 1u ? (float(rh - 1u) / float(sh - 1u)) : 0.0f;
    float sum = 0.0f;
    for (uint i = tid; i < 1024u; i += 256u) {
        uint sx = bx + (i & 31u);
        uint sy = by + (i >> 5u);
        if (sx < sw && sy < sh) {
            uint rx = min(rw - 1u, uint(fma(float(sx), sx_scale, 0.5f)));
            uint ry = min(rh - 1u, uint(fma(float(sy), sy_scale, 0.5f)));
            uint cx = min(uint(max(p.color_origin_x, 0)) + rx, cw - 1u);
            uint cy = min(uint(max(p.color_origin_y, 0)) + ry, ch - 1u);
            float3 c = colorTex.read(uint2(cx, cy)).rgb;
            float inv_pre = (p.use_game_exposure != 0u && p.pre_exposure > 1e-6f) ? (1.0f / p.pre_exposure) : 1.0f;
            float l = (0.25f * c.r + 0.5f * c.g + 0.25f * c.b) * inv_pre;
            if (is_finite_f(l)) {
                sum += clamp(l, 0.0f, 10000.0f);
            }
        }
    }
    partial[tid] = sum;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint s = 128u; s > 0u; s >>= 1u) {
        if (tid < s) partial[tid] += partial[tid + s];
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    if (tid == 0u) {
        device float* out = reinterpret_cast<device float*>(S + p.o_exp_partials);
        out[tgid.y * p.exp_blocks_x + tgid.x] = partial[0];
    }
}

kernel void dlss45_exposure_final(
    constant Dlss45Params& p [[buffer(0)]],
    device uchar* S [[buffer(2)]],
    texture2d<float, access::read> exposureTex [[texture(1)]],
    uint tid [[thread_index_in_threadgroup]])
{
    device float* st = reinterpret_cast<device float*>(S + p.o_state);
    if (p.hdr == 0u) {
        if (tid == 0u) {
            st[0] = 1.0f;
            st[1] = 1.0f;
            st[2] = 1.0f;
        }
        return;
    }
    if (p.use_game_exposure != 0u && p.has_exposure != 0u) {
        if (tid == 0u) {
            float raw_e = exposureTex.read(uint2(0u, 0u)).r;
            float base_e = (is_finite_f(raw_e) && raw_e > 0.0f) ? raw_e : 1.0f;
            float pre = (is_finite_f(p.pre_exposure) && p.pre_exposure > 1e-6f) ? p.pre_exposure : 1.0f;
            float scl = (is_finite_f(p.exposure_scale) && p.exposure_scale > 0.0f) ? p.exposure_scale : 1.0f;
            // `st[0]` holds the previous frame's un-pre-exposed `E * S` so
            // `e2 = st[0] / pre_curr` keeps `e1 / e2 = (E_curr*S_curr)/(E_prev*S_prev)`
            // invariant even when `pre_exposure` changes between frames.
            float es = f16r(clamp(base_e * scl, 1e-4f, 1e4f));
            float e1 = f16r(clamp(es / pre, 1e-4f, 1e4f));
            float prev_es = (p.reset != 0u || !is_finite_f(st[0]) || st[0] <= 0.0f) ? 1.0f : st[0];
            float e2 = (p.reset != 0u) ? 1.0f : f16r(clamp(prev_es / pre, 1e-4f, 1e4f));
            st[1] = e1 > 0.0f ? e1 : 1.0f;
            st[2] = e2 > 0.0f ? e2 : 1.0f;
            st[0] = es > 0.0f ? es : 1.0f;
        }
        return;
    }
    threadgroup float partial[256];
    device const float* blocks = reinterpret_cast<device const float*>(S + p.o_exp_partials);
    float sum = 0.0f;
    for (uint i = tid; i < p.exp_blocks; i += 256u) {
        sum += blocks[i];
    }
    partial[tid] = sum;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint s = 128u; s > 0u; s >>= 1u) {
        if (tid < s) partial[tid] += partial[tid + s];
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    if (tid == 0u) {
        float count = float(max(p.sw * p.sh, 1u));
        float mean = partial[0] / count;
        float auto_e = 0.23547087609767914f / max(mean, 0.005f);
        if (p.use_game_exposure != 0u) {
            float pre = (is_finite_f(p.pre_exposure) && p.pre_exposure > 1e-6f) ? p.pre_exposure : 1.0f;
            float scl = (is_finite_f(p.exposure_scale) && p.exposure_scale > 0.0f) ? p.exposure_scale : 1.0f;
            float es = f16r(clamp(auto_e * scl, 1e-4f, 1e4f));
            float e1 = f16r(clamp(es / pre, 1e-4f, 1e4f));
            float prev_es = (p.reset != 0u || !is_finite_f(st[0]) || st[0] <= 0.0f) ? 1.0f : st[0];
            float e2 = (p.reset != 0u) ? 1.0f : f16r(clamp(prev_es / pre, 1e-4f, 1e4f));
            st[1] = e1 > 0.0f ? e1 : 1.0f;
            st[2] = e2 > 0.0f ? e2 : 1.0f;
            st[0] = es > 0.0f ? es : 1.0f;
        } else {
            float e1 = f16r(auto_e);
            float prev = (p.reset != 0u || !is_finite_f(st[0]) || st[0] <= 0.0f) ? 1.0f : st[0];
            st[1] = e1;
            st[2] = prev;
            st[0] = e1;
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Preset M input stage (enc0_m: folded 4x20 -> 64)
// ---------------------------------------------------------------------------
template <typename DepthTex>
static inline void enc0_m_exact_impl(
    constant Dlss45Params& p,
    device const uchar* W8,
    device const half* W16,
    device uchar* S,
    texture2d<float, access::read> colorTex,
    DepthTex depthTex,
    texture2d<float, access::read> motionTex,
    texture2d<float, access::sample> prevMvTex,
    texture2d<float, access::sample> halfPrevTex,
    texture2d<float, access::sample> featPrevTex,
    texture2d<float, access::write> mvAOut,
    texture2d<float, access::write> mvBOut,
    texture2d<float, access::write> mvCOut,
    uint2 tgid,
    uint tid,
    threadgroup uchar* fe)
{
    const int bx = int(tgid.x) * 8 - 2;
    const int by = int(tgid.y) * 8 - 2;
    const uint px = tid & 7u, py = tid >> 3u;
    uchar f20[20];
    gather_enc0_pixel(
        p, S, W16, colorTex, depthTex, motionTex,
        prevMvTex, halfPrevTex, featPrevTex,
        mvAOut, mvBOut, mvCOut,
        bx + int(px), by + int(py), py < 4u, f20);
    const uint tok = (py >> 1u) * 4u + (px >> 1u);
    const uint q = (py & 1u) * 2u + (px & 1u);
    for (uint a = 0u; a < 20u; ++a) {
        fe[tok * 80u + q * 20u + a] = f20[a];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 64 threads: 16 tokens x 4 channel groups of 16.
    const uint t = tid >> 2u;
    const uint cbase = (tid & 3u) * 16u;
    const int tkx = (bx >> 1) + int(t & 3u);
    const int tky = (by >> 1) + int(t >> 2u);
    if (tkx < 0 || tky < 0 || tkx >= int(p.tw) || tky >= int(p.th)) return;

    device uchar* out = S + p.o_tokens0 + (ulong(tky) * ulong(p.tw) + ulong(tkx)) * 64ul + ulong(cbase);
    device const uchar* ew = W8 + p.enc0_w;
    device const half* eb = W16 + p.enc0_b;
    // Match NVIDIA's per-pixel K32 f16 accumulation (each q=0..3 holds one pixel's 20 active slots).
    for (uint ci = 0u; ci < 16u; ++ci) {
        uint c = cbase + ci;
        float acc = float(eb[c]);
        device const uchar* wrow = ew + ulong(c) * 96ul;
        for (uint qp = 0u; qp < 4u; ++qp) {
            float part = 0.0f;
            uint base = qp * 20u;
            for (uint a = 0u; a < 20u; ++a) {
                part += float(e4_to_h_soft(fe[t * 80u + base + a])) * float(e4_to_h_soft(wrow[base + a]));
            }
            acc = f16r(part + acc);
        }
        out[ci] = e4_code_f32_soft(clamp(acc, -DLSS_TWO_PI, DLSS_TWO_PI));
    }
}

kernel void dlss45_enc0_m_exact_f(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    texture2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uchar fe[16 * 80];
    enc0_m_exact_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe);
}

kernel void dlss45_enc0_m_exact_d(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    depth2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uchar fe[16 * 80];
    enc0_m_exact_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe);
}

#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
template <typename DepthTex>
static inline void enc0_m_fast_impl(
    constant Dlss45Params& p,
    device const uchar* W8,
    device const half* W16,
    device uchar* S,
    texture2d<float, access::read> colorTex,
    DepthTex depthTex,
    texture2d<float, access::read> motionTex,
    texture2d<float, access::sample> prevMvTex,
    texture2d<float, access::sample> halfPrevTex,
    texture2d<float, access::sample> featPrevTex,
    texture2d<float, access::write> mvAOut,
    texture2d<float, access::write> mvBOut,
    texture2d<float, access::write> mvCOut,
    uint2 tgid,
    uint tid,
    threadgroup uint4* fe_v,
    threadgroup uint4* out_v)
{
    // 16x16 pixels = 4 adjacent 8x8 blocks = 64 tokens; 128 threads = 4 SGs (2 pixels/thread).
    // fe: [64][96] E4 (6 KB), out_h: [64][64] half (8 KB) -> 14 KB TG total.
    threadgroup uchar* fe = reinterpret_cast<threadgroup uchar*>(fe_v);
    threadgroup half* out_h = reinterpret_cast<threadgroup half*>(out_v);

    const int bx = int(tgid.x) * 16 - 2;
    const int by = int(tgid.y) * 16 - 2;
    for (uint pass = 0u; pass < 2u; ++pass) {
        const uint pi = tid + pass * 128u;
        const uint px = pi & 15u, py = pi >> 4u;
        uchar f20[20];
        gather_enc0_pixel(
            p, S, W16, colorTex, depthTex, motionTex,
            prevMvTex, halfPrevTex, featPrevTex,
            mvAOut, mvBOut, mvCOut,
            bx + int(px), by + int(py), (py & 7u) < 4u, f20);
        const uint tok = (py >> 1u) * 8u + (px >> 1u);
        const uint q = (py & 1u) * 2u + (px & 1u);
        threadgroup uchar* dst = fe + tok * 96u + q * 20u;
        for (uint a = 0u; a < 20u; ++a) dst[a] = f20[a];
        if (q == 3u) {
            threadgroup uint4* pad = reinterpret_cast<threadgroup uint4*>(fe + tok * 96u + 80u);
            *pad = uint4(0u);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tA = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(fe, dextents<int, 2>(96, 64));
    auto tB = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        const_cast<device uchar*>(W8) + p.enc0_w, dextents<int, 2>(96, 64));
    auto tC = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(out_h, dextents<int, 2>(64, 64));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, 64, 96, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(tA, tB, tC);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 64 tokens x 64 channels = 1024 half4s; 128 threads = 8 half4s each (2 threads/token).
    device const half4* eb4 = reinterpret_cast<device const half4*>(W16 + p.enc0_b);
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(out_v);
    const uint tok = tid >> 1u;
    const uint half_c = (tid & 1u) * 8u;
    const int tkx = (bx >> 1) + int(tok & 7u);
    const int tky = (by >> 1) + int(tok >> 3u);
    if (tkx < 0 || tky < 0 || tkx >= int(p.tw) || tky >= int(p.th)) return;
    device uchar4* dst4 = reinterpret_cast<device uchar4*>(
        S + p.o_tokens0 + (ulong(tky) * ulong(p.tw) + ulong(tkx)) * 64ul);
    for (uint j = 0u; j < 8u; ++j) {
        uint c4 = half_c + j;
        half4 v = clamp(src4[tok * 16u + c4] + eb4[c4], half4(-DLSS_TWO_PI_H), half4(DLSS_TWO_PI_H));
        dst4[c4] = pack_e4(v);
    }
}

kernel void dlss45_enc0_m_fast_f(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    texture2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 fe_v[384];
    threadgroup uint4 out_v[512];
    enc0_m_fast_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe_v, out_v);
}

kernel void dlss45_enc0_m_fast_d(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    depth2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 fe_v[384];
    threadgroup uint4 out_v[512];
    enc0_m_fast_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe_v, out_v);
}
#endif

#if defined(__HAVE_TENSOR__)
template <typename DepthTex>
static inline void enc0_m_half_impl(
    constant Dlss45Params& p,
    device const half* WH,
    device const half* W16,
    device uchar* S,
    texture2d<float, access::read> colorTex,
    DepthTex depthTex,
    texture2d<float, access::read> motionTex,
    texture2d<float, access::sample> prevMvTex,
    texture2d<float, access::sample> halfPrevTex,
    texture2d<float, access::sample> featPrevTex,
    texture2d<float, access::write> mvAOut,
    texture2d<float, access::write> mvBOut,
    texture2d<float, access::write> mvCOut,
    uint2 tgid,
    uint tid,
    threadgroup uint4* fe_v,
    threadgroup uint4* out_v)
{
    // 16x16 pixels = 64 tokens; 128 threads = 4 SGs.
    // fe_h: [64][96] half (12 KB), out_h: [64][64] half (8 KB) -> 20 KB TG.
    threadgroup half* fe_h = reinterpret_cast<threadgroup half*>(fe_v);
    threadgroup half* out_h = reinterpret_cast<threadgroup half*>(out_v);

    const int bx = int(tgid.x) * 16 - 2;
    const int by = int(tgid.y) * 16 - 2;
    for (uint pass = 0u; pass < 2u; ++pass) {
        const uint pi = tid + pass * 128u;
        const uint px = pi & 15u, py = pi >> 4u;
        uchar f20[20];
        gather_enc0_pixel(
            p, S, W16, colorTex, depthTex, motionTex,
            prevMvTex, halfPrevTex, featPrevTex,
            mvAOut, mvBOut, mvCOut,
            bx + int(px), by + int(py), (py & 7u) < 4u, f20);
        const uint tok = (py >> 1u) * 8u + (px >> 1u);
        const uint q = (py & 1u) * 2u + (px & 1u);
        threadgroup half* dst = fe_h + tok * 96u + q * 20u;
        for (uint a = 0u; a < 20u; ++a) dst[a] = e4_to_h_soft(f20[a]);
        if (q == 3u) {
            threadgroup half* pad = fe_h + tok * 96u + 80u;
            for (uint a = 0u; a < 16u; ++a) pad[a] = half(0.0h);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tA = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(fe_h, dextents<int, 2>(96, 64));
    auto tB = tensor<device half, dextents<int, 2>, tensor_inline>(
        const_cast<device half*>(WH) + p.enc0_w, dextents<int, 2>(96, 64));
    auto tC = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(out_h, dextents<int, 2>(64, 64));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, 64, 96, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(tA, tB, tC);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half4* eb4 = reinterpret_cast<device const half4*>(W16 + p.enc0_b);
    threadgroup const half4* src4 = reinterpret_cast<threadgroup const half4*>(out_v);
    const uint tok = tid >> 1u;
    const uint half_c = (tid & 1u) * 8u;
    const int tkx = (bx >> 1) + int(tok & 7u);
    const int tky = (by >> 1) + int(tok >> 3u);
    if (tkx < 0 || tky < 0 || tkx >= int(p.tw) || tky >= int(p.th)) return;
    device uchar4* dst4 = reinterpret_cast<device uchar4*>(
        S + p.o_tokens0 + (ulong(tky) * ulong(p.tw) + ulong(tkx)) * 64ul);
    for (uint j = 0u; j < 8u; ++j) {
        uint c4 = half_c + j;
        half4 v = clamp(src4[tok * 16u + c4] + eb4[c4], half4(-DLSS_TWO_PI_H), half4(DLSS_TWO_PI_H));
        dst4[c4] = pack_e4(v);
    }
}

kernel void dlss45_enc0_m_half_f(
    constant Dlss45Params& p [[buffer(0)]],
    device const half* WH [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    texture2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 fe_v[768];
    threadgroup uint4 out_v[512];
    enc0_m_half_impl(p, WH, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe_v, out_v);
}

kernel void dlss45_enc0_m_half_d(
    constant Dlss45Params& p [[buffer(0)]],
    device const half* WH [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    depth2d<float, access::read> depthTex [[texture(1)]],
    texture2d<float, access::read> motionTex [[texture(2)]],
    texture2d<float, access::sample> prevMvTex [[texture(3)]],
    texture2d<float, access::sample> halfPrevTex [[texture(4)]],
    texture2d<float, access::sample> featPrevTex [[texture(5)]],
    texture2d<float, access::write> mvAOut [[texture(6)]],
    texture2d<float, access::write> mvBOut [[texture(7)]],
    texture2d<float, access::write> mvCOut [[texture(8)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    threadgroup uint4 fe_v[768];
    threadgroup uint4 out_v[512];
    enc0_m_half_impl(p, WH, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, fe_v, out_v);
}
#endif

// ---------------------------------------------------------------------------
// 3. Preset M expansion stage (dec0_m: 64 -> 4x20 used + per-pixel head)
// ---------------------------------------------------------------------------
static inline void dec0_m_write_pixel(
    constant Dlss45Params& p,
    uint px,
    uint py,
    thread const half v[17],
    texture2d<float, access::read> mvACur,
    texture2d<float, access::sample> featPrev,
    texture2d<float, access::write> featOut,
    texture2d<float, access::write> gateOut,
    texture2d<float, access::write> mixOut,
    texture2d<float, access::write> covOut)
{
    const uint2 at = uint2(px, py);
    const float g0 = sigmoid_l(float(v[0]));
    const float g1 = sigmoid_l(float(v[1]));
    const float g2 = sigmoid_l(float(v[10]));
    gateOut.write(float4(g0, g1, g2, 0.0f), at);

    const float3 m = float3(float(v[11]), float(v[12]), float(v[13]));
    const float mxv = max(max(m.x, m.y), m.z);
    const float3 ex = exp2((m - mxv) * 1.442695f);
    const float3 mm = ex * (1.0f / (ex.z + (ex.x + ex.y)));
    mixOut.write(float4(mm, 0.0f), at);

    const float a = p.dec0_sigma * sigmoid_l(clamp(float(v[14]), -20.0f, 20.0f));
    const float b = p.dec0_sigma * sigmoid_l(clamp(float(v[15]), -20.0f, 20.0f));
    const float rho = tanh_l(float(v[16]) * p.dec0_rho);
    covOut.write(float4(a * a, b * b, a * b * rho, 0.0f), at);

    half4 hist = half4(0.0h);
    if (p.reset == 0u) {
        const float2 mv = mvACur.read(at).xy;
        const float2 jitter = float2(p.jitter[0], p.jitter[1]);
        const float2 fx = float2(p.fx[0], p.fx[1]);
        const float2 f = fma(float2(float(px) + 0.5f, float(py) + 0.5f) - jitter, fx, mv);
        const float2 hiSize = float2(1.5f * float(p.out_w), 1.5f * float(p.out_h));
        if (f.x >= 0.0f && f.y >= 0.0f && f.x <= hiSize.x && f.y <= hiSize.y) {
            const float2 rndSize = float2(float(p.render_w), float(p.render_h));
            const float2 prev_jit = float2(p.prev_jitter[0], p.prev_jitter[1]);
            float2 norm = fma(f, 1.0f / hiSize, prev_jit * (1.0f / rndSize));
            float2 texels = norm * rndSize;
            if (p.max_rw != p.render_w || p.max_rh != p.render_h) {
                texels = clamp(texels, float2(0.5f), rndSize - 0.5f);
            }
            float2 uv = texels * float2(p.render_inv[0], p.render_inv[1]);
            hist = half4(featPrev.sample(DLSS_LIN_SAMPLER, uv, level(0.0f)));
        }
    }
    // Separate binary16 sub, mul, mul, add matching dec0_m.comp.
    half4 fv = half4(
        half(tanh_l(float(v[2]))), half(tanh_l(float(v[3]))),
        half(tanh_l(float(v[4]))), half(tanh_l(float(v[5]))));
    half4 gv = half4(
        half(0.5h) * half(tanh_l(float(half(0.5h) * v[6]))) + half(0.5h),
        half(0.5h) * half(tanh_l(float(half(0.5h) * v[7]))) + half(0.5h),
        half(0.5h) * half(tanh_l(float(half(0.5h) * v[8]))) + half(0.5h),
        half(0.5h) * half(tanh_l(float(half(0.5h) * v[9]))) + half(0.5h));
    half4 blend = (half4(1.0h) - gv) * hist + gv * fv;
    featOut.write(float4(blend), at);
}

kernel void dlss45_dec0_m_exact(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> mvACur [[texture(0)]],
    texture2d<float, access::sample> featPrev [[texture(1)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint tidx [[thread_position_in_grid]])
{
    if (tidx >= p.tw * p.th) return;
    const uint tx = tidx % p.tw, ty = tidx / p.tw;
    device const uchar* tok = S + p.o_dec1 + ulong(tidx) * 64ul;
    half tk[64];
    for (uint k = 0u; k < 64u; ++k) tk[k] = e4_to_h_soft(tok[k]);
    device const uchar* dw = W8 + p.dec0_w;
    device const half* db = W16 + p.dec0_b;
    for (uint q = 0u; q < 4u; ++q) {
        uint px = 2u * tx + (q & 1u), py = 2u * ty + (q >> 1u);
        if (px >= p.render_w || py >= p.render_h) continue;
        half v[17];
        for (uint j = 0u; j < 17u; ++j) {
            uint row = q * 20u + j;
            float acc = float(db[row]);
            device const uchar* wr = dw + ulong(row) * 64ul;
            float s0 = 0.0f;
            for (uint k = 0u; k < 32u; ++k) s0 += float(tk[k]) * float(e4_to_h_soft(wr[k]));
            acc = f16r(s0 + acc);
            float s1 = 0.0f;
            for (uint k = 32u; k < 64u; ++k) s1 += float(tk[k]) * float(e4_to_h_soft(wr[k]));
            acc = f16r(s1 + acc);
            v[j] = e4_to_h_soft(e4_code_f32_soft(acc));
        }
        dec0_m_write_pixel(p, px, py, v, mvACur, featPrev, featOut, gateOut, mixOut, covOut);
    }
}

#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
kernel void dlss45_dec0_m_fast(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> mvACur [[texture(0)]],
    texture2d<float, access::sample> featPrev [[texture(1)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    // 8x8 tokens = 16x16 render pixels; 128 threads = 4 SGs.
    // tk: [64][64] E4 (4 KB), eo: [64][96] half (12 KB) -> 16 KB TG.
    threadgroup uint4 tk_v[256];
    threadgroup uint4 eo_v[768];
    threadgroup uchar* tk = reinterpret_cast<threadgroup uchar*>(tk_v);
    threadgroup half* eo = reinterpret_cast<threadgroup half*>(eo_v);

    const uint tok = tid >> 1u;
    const uint c16 = tid & 1u;
    const uint tx = min(tgid.x * 8u + (tok & 7u), p.tw - 1u);
    const uint ty = min(tgid.y * 8u + (tok >> 3u), p.th - 1u);
    device const uint4* src = reinterpret_cast<device const uint4*>(
        S + p.o_dec1 + (ulong(ty) * ulong(p.tw) + ulong(tx)) * 64ul);
    tk_v[tok * 4u + c16 * 2u] = src[c16 * 2u];
    tk_v[tok * 4u + c16 * 2u + 1u] = src[c16 * 2u + 1u];
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tA = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(tk, dextents<int, 2>(64, 64));
    auto tB = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        const_cast<device uchar*>(W8) + p.dec0_w, dextents<int, 2>(64, 96));
    auto tC = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(eo, dextents<int, 2>(96, 64));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, 96, 64, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(tA, tB, tC);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half* db = W16 + p.dec0_b;
    for (uint pass = 0u; pass < 2u; ++pass) {
        const uint pi = tid + pass * 128u;
        const uint lx = pi & 15u, ly = pi >> 4u;
        const uint px = tgid.x * 16u + lx;
        const uint py = tgid.y * 16u + ly;
        if (px >= p.render_w || py >= p.render_h) continue;
        const uint lt = (ly >> 1u) * 8u + (lx >> 1u);
        const uint q = (ly & 1u) * 2u + (lx & 1u);
        threadgroup const half* er = eo + lt * 96u + q * 20u;
        half v[17];
        for (uint j = 0u; j < 17u; ++j) {
            v[j] = e4_rt_h(er[j] + db[q * 20u + j]);
        }
        dec0_m_write_pixel(p, px, py, v, mvACur, featPrev, featOut, gateOut, mixOut, covOut);
    }
}
#endif

#if defined(__HAVE_TENSOR__)
kernel void dlss45_dec0_m_half(
    constant Dlss45Params& p [[buffer(0)]],
    device const half* WH [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::read> mvACur [[texture(0)]],
    texture2d<float, access::sample> featPrev [[texture(1)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    // 8x8 tokens = 16x16 render pixels; 128 threads = 4 SGs.
    // tk_h: [64][64] half (8 KB), eo_h: [64][96] half (12 KB) -> 20 KB TG.
    threadgroup uint4 tk_v[512];
    threadgroup uint4 eo_v[768];
    threadgroup half* tk_h = reinterpret_cast<threadgroup half*>(tk_v);
    threadgroup half* eo_h = reinterpret_cast<threadgroup half*>(eo_v);

    const uint tok = tid >> 1u;
    const uint c32 = (tid & 1u) * 32u;
    const uint tx = min(tgid.x * 8u + (tok & 7u), p.tw - 1u);
    const uint ty = min(tgid.y * 8u + (tok >> 3u), p.th - 1u);
    device const uchar* src = S + p.o_dec1 + (ulong(ty) * ulong(p.tw) + ulong(tx)) * 64ul + ulong(c32);
    threadgroup half* dst = tk_h + tok * 64u + c32;
    for (uint k = 0u; k < 32u; ++k) dst[k] = e4_to_h_soft(src[k]);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tA = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tk_h, dextents<int, 2>(64, 64));
    auto tB = tensor<device half, dextents<int, 2>, tensor_inline>(
        const_cast<device half*>(WH) + p.dec0_w, dextents<int, 2>(64, 96));
    auto tC = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(eo_h, dextents<int, 2>(96, 64));
    constexpr auto desc = tensor_ops::matmul2d_descriptor(
        64, 96, 64, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(tA, tB, tC);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half* db = W16 + p.dec0_b;
    for (uint pass = 0u; pass < 2u; ++pass) {
        const uint pi = tid + pass * 128u;
        const uint lx = pi & 15u, ly = pi >> 4u;
        const uint px = tgid.x * 16u + lx;
        const uint py = tgid.y * 16u + ly;
        if (px >= p.render_w || py >= p.render_h) continue;
        const uint lt = (ly >> 1u) * 8u + (lx >> 1u);
        const uint q = (ly & 1u) * 2u + (lx & 1u);
        threadgroup const half* er = eo_h + lt * 96u + q * 20u;
        half v[17];
        for (uint j = 0u; j < 17u; ++j) {
            v[j] = e4_rt_h(er[j] + db[q * 20u + j]);
        }
        dec0_m_write_pixel(p, px, py, v, mvACur, featPrev, featOut, gateOut, mixOut, covOut);
    }
}
#endif

// ---------------------------------------------------------------------------
// 4. Reconstruction (tiled 16x16 hi-res pixels per 16x8 TG, fused halfOut)
// ---------------------------------------------------------------------------
static inline float3 history_bicubic(
    texture2d<float, access::sample> histTex,
    float2 hiSize,
    float2 q)
{
    const float2 inv = 1.0f / hiSize;
    const float2 base = floor(q - 0.5f) + 0.5f;
    const float2 t = clamp(q - base, float2(0.0f), float2(1.0f));
    const float2 t2 = t * t, t3 = t * t2;
    const float2 w0 = t2 - (t + t3) * 0.5f;
    const float2 w1 = (t3 * 1.5f - t2 * 2.5f) + 1.0f;
    const float2 w3 = (t3 - t2) * 0.5f;
    const float2 w2 = ((1.0f - w0) - w1) - w3;
    const float2 w12 = w1 + w2;
    const float2 mid = inv * (base + w2 / w12);
    const float2 lo = inv * (base - 1.0f);
    const float2 hi = inv * (base + 2.0f);
    const float a = w0.x * w12.y;
    const float b = w0.y * w12.x;
    const float c = w12.x * w12.y;
    const float d = w3.y * w12.x;
    const float e = w3.x * w12.y;
    const float3 s = fma(histTex.sample(DLSS_LIN_SAMPLER, float2(hi.x, mid.y), level(0.0f)).rgb, float3(e),
                     fma(histTex.sample(DLSS_LIN_SAMPLER, float2(mid.x, hi.y), level(0.0f)).rgb, float3(d),
                     fma(histTex.sample(DLSS_LIN_SAMPLER, mid, level(0.0f)).rgb, float3(c),
                     fma(histTex.sample(DLSS_LIN_SAMPLER, float2(mid.x, lo.y), level(0.0f)).rgb, float3(b),
                         histTex.sample(DLSS_LIN_SAMPLER, float2(lo.x, mid.y), level(0.0f)).rgb * a))));
    return s * (1.0f / (e + (d + (c + (b + a)))));
}

static inline void load_post_texel(
    constant Dlss45Params& p,
    texture2d<float, access::read> colorTex,
    texture2d<float, access::read> mixTex,
    texture2d<float, access::read> gateTex,
    texture2d<float, access::read> covTex,
    int2 rel,
    uint rw,
    uint rh,
    uint cw,
    uint ch,
    float e1,
    uint hdr,
    thread half4& out0,
    thread half4& out1,
    thread half4& out2)
{
    const int2 tc = clamp(rel, int2(0), int2(int(rw) - 1, int(rh) - 1));
    const uint2 t = uint2(tc);
    const float3 c = e1 * colorTex.read(clamp_origin(p.color_origin_x, p.color_origin_y, tc, rw, rh, cw, ch)).rgb;
    float3 comp;
    if (hdr != 0u) {
        float3 l = float3(
            max(is_finite_f(c.x) ? fma(min(c.x, 32752.0f), 100.0f, 1.0f) : 1.0f, 1e-4f),
            max(is_finite_f(c.y) ? fma(min(c.y, 32752.0f), 100.0f, 1.0f) : 1.0f, 1e-4f),
            max(is_finite_f(c.z) ? fma(min(c.z, 32752.0f), 100.0f, 1.0f) : 1.0f, 1e-4f));
        comp = (log2(l) * 0.30103f) * 0.36f;
    } else {
        comp = float3(
            is_finite_f(c.x) ? min(c.x, 32752.0f) : 0.0f,
            is_finite_f(c.y) ? min(c.y, 32752.0f) : 0.0f,
            is_finite_f(c.z) ? min(c.z, 32752.0f) : 0.0f);
    }
    const float4 mv = mixTex.read(t);
    const float4 gv = gateTex.read(t);
    const float4 cov = covTex.read(t);
    out0 = half4(half(comp.x), half(comp.y), half(comp.z), half(mv.x));
    out1 = half4(half(mv.y), half(mv.z), half(gv.x), half(gv.y));
    out2 = half4(half(gv.z), half(cov.x * -0.721325f), half(cov.y * -0.721325f), half(cov.z * -1.44265f));
}

kernel void dlss45_post(
    constant Dlss45Params& p [[buffer(0)]],
    device uchar* S [[buffer(2)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    texture2d<float, access::read> motionTex [[texture(1)]],
    texture2d<float, access::read> mixTex [[texture(2)]],
    texture2d<float, access::read> gateTex [[texture(3)]],
    texture2d<float, access::read> covTex [[texture(4)]],
    texture2d<float, access::sample> histPrev [[texture(5)]],
    texture2d<float, access::read> mvATex [[texture(6)]],
    texture2d<float, access::read> mvBTex [[texture(7)]],
    texture2d<float, access::sample> mvCTex [[texture(8)]],
    texture2d<float, access::write> histOut [[texture(9)]],
    texture2d<float, access::write> halfOut [[texture(10)]],
    texture2d<float, access::read> reactiveTex [[texture(11)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    // 1D 128-thread TG mapped to 16x8 paired-row threads guarantees `tid ^ 1`
    // pairs adjacent X pixels within the same simdgroup on every Apple GPU.
    const uint2 lid = uint2(tid & 15u, tid >> 4u);
    const uint2 gid = uint2(tgid.x * 16u + lid.x, tgid.y * 8u + lid.y);
    // 16x16 shared render-texel tile (6 KB) covers every scale ratio rw<=ow (hi2rnd<=2/3)
    // and both preset M (-1..1) and preset L (-1..2); supersampling taps outside the
    // tile read directly via `load_post_texel`.
    threadgroup half4 tile0[256];
    threadgroup half4 tile1[256];
    threadgroup half4 tile2[256];

    device const float* state = reinterpret_cast<device const float*>(S + p.o_state);
    const float e1 = state[1] == 0.0f ? 1.0f : state[1];
    const float e2 = state[2] == 0.0f ? 1.0f : state[2];
    const uint rw = p.render_w, rh = p.render_h;
    const uint hw = p.hi_w, hh = p.hi_h;
    const uint hdr = p.hdr;
    const bool preset_l = p.preset_l != 0u;
    const float PACK = hdr != 0u ? 0.4081632490158081f : 1.0f;
    const float2 hiTexSize = float2(float(hw), float(hh));
    const float2 hiSize = float2(1.5f * float(p.out_w), 1.5f * float(p.out_h));
    const float2 rndSize = float2(float(rw), float(rh));
    const float2 hi2rnd = float2(p.hi2rnd[0], p.hi2rnd[1]);
    const float2 rndOffs = float2(p.jitter[0], p.jitter[1]);
    const float2 renderInv = float2(p.render_inv[0], p.render_inv[1]);
    const uint cw = colorTex.get_width(), ch = colorTex.get_height();

    const float2 posMin = fma(float2(float(16u * tgid.x) + 0.5f, float(16u * tgid.y) + 0.5f), hi2rnd, rndOffs);
    const int2 origin = int2(floor(posMin - 0.5f)) - 1;

    const uint li = lid.y * 16u + lid.x;
    for (uint e = 0u; e < 2u; ++e) {
        const uint te = e * 128u + li;
        const int2 rel = origin + int2(int(te & 15u), int(te >> 4u));
        half4 t0, t1, t2;
        load_post_texel(p, colorTex, mixTex, gateTex, covTex, rel, rw, rh, cw, ch, e1, hdr, t0, t1, t2);
        tile0[te] = t0;
        tile1[te] = t1;
        tile2[te] = t2;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Paired vertical rows matching post_m.comp (even row y0, odd row y0 + 1).
    const uint y0 = 2u * gid.y;
    const bool inside0 = gid.x < hw && y0 < hh;
    const float2 pos0 = fma(float2(float(gid.x), float(y0)) + 0.5f, hi2rnd, rndOffs);
    const float2 pos1 = fma(float2(float(gid.x), float(y0 + 1u)) + 0.5f, hi2rnd, rndOffs);

    half4 a0[2] = { half4(0.0h), half4(0.0h) };
    half4 a1[2] = { half4(0.0h), half4(0.0h) };
    half2 a2 = half2(0.0h);
    float Wsum[2] = { 0.0f, 0.0f };
    if (inside0) {
        const int2 base = int2(floor(pos0 - 0.5f));
        const half2 d0 = half2((float2(base) + 0.5f) - pos0);
        const int ownBaseY = int(floor(pos1.y - 0.5f));
        const half d1y = ownBaseY != base.y
            ? (half((float(ownBaseY) + 0.5f) - pos1.y) - half(1.0h))
            : half((float(base.y) + 0.5f) - pos1.y);
        const half2 dy0 = half2(d0.y, d1y);
        const int tap_hi = preset_l ? 2 : 1;
        for (int i = -1; i <= tap_hi; ++i) {
            const half dx = d0.x + half(i);
            const half sq = dx * dx;
            const int kx = base.x - origin.x + i;
            for (int j = -1; j <= tap_hi; ++j) {
                const int ky = base.y - origin.y + j;
                half4 t0, t1, t2;
                if (uint(kx) < 16u && uint(ky) < 16u) {
                    const uint k = uint(ky * 16 + kx);
                    t0 = tile0[k]; t1 = tile1[k]; t2 = tile2[k];
                } else {
                    load_post_texel(p, colorTex, mixTex, gateTex, covTex, int2(base.x + i, base.y + j), rw, rh, cw, ch, e1, hdr, t0, t1, t2);
                }
                const half2 dy = dy0 + half(j);
                const half2 ex = (half2(sq * t2.y) + (dy * dy) * t2.z) + (dx * dy) * t2.w;
                const float w0 = exp2(float(ex.x));
                const float w1 = exp2(float(ex.y));
                const half wh0 = half(w0), wh1 = half(w1);
                Wsum[0] += w0;
                Wsum[1] += w1;
                a0[0] = fma(half4(wh0), t0, a0[0]);
                a1[0] = fma(half4(wh0), t1, a1[0]);
                a0[1] = fma(half4(wh1), t0, a0[1]);
                a1[1] = fma(half4(wh1), t1, a1[1]);
                a2 = fma(half2(wh0, wh1), half2(t2.x), a2);
            }
        }
    }

    device uint* packed = reinterpret_cast<device uint*>(S + p.o_packed);
    const uint mw_tex = motionTex.get_width(), mh_tex = motionTex.get_height();
    const float2 mvScaleDisp = float2(p.motion_scale[0] * 1.5f, p.motion_scale[1] * 1.5f);
    const float2 mvOffs = float2(p.motion_offset[0], p.motion_offset[1]);
    const bool displayMv = p.display_mv != 0u;

    float3 outA_pair[2] = { float3(0.0f), float3(0.0f) };
    for (uint r = 0u; r < 2u; ++r) {
        const uint2 pix = uint2(gid.x, y0 + r);
        if (pix.x >= hw || pix.y >= hh) continue;
        const float2 centre = float2(pix) + 0.5f;
        const float2 pos = r == 0u ? pos0 : pos1;
        const int2 nearp = clamp(int2(floor(pos)), int2(0), int2(int(rw) - 1, int(rh) - 1));
        const uint2 nu = uint2(nearp);
        const float Wr = Wsum[r];
        float3 cur, m, g;
        if (Wr > 0.0f && is_finite_f(Wr)) {
            const float inv = 1.0f / Wr;
            cur = inv * float3(a0[r].rgb);
            m = inv * float3(a0[r].w, a1[r].x, a1[r].y);
            g = inv * float3(a1[r].z, a1[r].w, r == 0u ? a2.x : a2.y);
        } else {
            const int2 nt = nearp - origin;
            if (uint(nt.x) < 16u && uint(nt.y) < 16u) {
                const uint nk = uint(nt.y * 16 + nt.x);
                cur = float3(tile0[nk].rgb);
                m = float3(tile0[nk].w, tile1[nk].x, tile1[nk].y);
                g = float3(tile1[nk].z, tile1[nk].w, tile2[nk].x);
            } else {
                half4 t0, t1, t2;
                load_post_texel(p, colorTex, mixTex, gateTex, covTex, nearp, rw, rh, cw, ch, e1, hdr, t0, t1, t2);
                cur = float3(t0.rgb);
                m = float3(t0.w, t1.x, t1.y);
                g = float3(t1.z, t1.w, t2.x);
            }
        }

        float2 mvA, mvB, mvC;
        if (displayMv) {
            const int2 mt = int2((centre * (1.0f / hiSize)) * float2(float(p.out_w), float(p.out_h)));
            mvA = motionTex.read(clamp_origin(p.motion_origin_x, p.motion_origin_y, mt, p.mv_w, p.mv_h, mw_tex, mh_tex)).xy;
            mvB = mvA; mvC = mvA;
        } else {
            float2 mvPos = pos;
            if (p.max_rw != rw || p.max_rh != rh) {
                mvPos = clamp(pos, float2(0.5f), rndSize - 0.5f);
            }
            mvA = mvATex.read(nu).xy;
            mvB = mvBTex.read(nu).xy;
            mvC = mvCTex.sample(DLSS_LIN_SAMPLER, mvPos * renderInv, level(0.0f)).xy;
        }

        float3 big = float3(mvA, m.x), smallv = float3(mvC, m.y);
        if (big.z < smallv.z) { float3 tmp = big; big = smallv; smallv = tmp; }
        float3 second = !(smallv.z < m.z) ? smallv : float3(mvB, m.z);
        if (big.z < second.z) { float3 tmp = big; big = second; second = tmp; }
        const float k1 = clamp(fma(big.z, 1.1f, -0.05f), 0.0f, 1.0f);
        const float k2 = clamp(fma(second.z, 1.1f, -0.05f), 0.0f, 1.0f);
        const float kn = 1.0f / max(k1 + k2, 1e-10f);
        float b2 = k2 * kn, b1 = k1 * kn;
        if (b2 < (1.0f / 255.0f)) { b2 = 0.0f; b1 = 1.0f; }

        const float2 q1 = displayMv ? fma(mvScaleDisp, big.xy + mvOffs, centre) : (centre + big.xy);
        const bool out1 = q1.x < 0.0f || q1.y < 0.0f || q1.x > hiSize.x || q1.y > hiSize.y || p.reset != 0u;
        const bool same = all(second.xy == big.xy);
        const uint2 colC = clamp_origin(p.color_origin_x, p.color_origin_y, nearp, rw, rh, cw, ch);

        float3 hist;
        if (preset_l) {
            float3 h1;
            if (out1) {
                h1 = colorTex.read(colC).rgb;
            } else {
                float3 hs = history_bicubic(histPrev, hiTexSize, q1);
                h1 = hdr != 0u ? (expand3(hs, 1u) * (1.0f / e2)) : hs;
            }
            float3 h2 = float3(0.0f);
            if (b2 > 0.0f) {
                const float2 q2 = centre + second.xy;
                if (same || displayMv) {
                    h2 = h1;
                } else if (q2.x < 0.0f || q2.y < 0.0f || q2.x > hiSize.x || q2.y > hiSize.y || p.reset != 0u) {
                    h2 = out1 ? h1 : colorTex.read(colC).rgb;
                } else {
                    float3 hs = history_bicubic(histPrev, hiTexSize, q2);
                    h2 = hdr != 0u ? (expand3(hs, 1u) * (1.0f / e2)) : hs;
                }
            }
            hist = e1 * fma(float3(b1), h1, b2 * h2);
        } else {
            const float3 h1 = out1 ? compress3(e2 * colorTex.read(colC).rgb, hdr) : history_bicubic(histPrev, hiTexSize, q1);
            float3 h2 = float3(0.0f);
            if (b2 > 0.0f) {
                const float2 q2 = centre + second.xy;
                if (same || displayMv) {
                    h2 = h1;
                } else if (q2.x < 0.0f || q2.y < 0.0f || q2.x > hiSize.x || q2.y > hiSize.y || p.reset != 0u) {
                    h2 = out1 ? h1 : compress3(e2 * colorTex.read(colC).rgb, hdr);
                } else {
                    h2 = history_bicubic(histPrev, hiTexSize, q2);
                }
            }
            hist = e1 * (expand3(fma(float3(b1), h1, b2 * h2), hdr) * (1.0f / e2));
        }

        const float3 lin = expand3(cur, hdr);
        const float g0 = clamp(p.post_gain * Wr * g.x, 0.0f, 1.0f);
        float ga = fma(g0, 1.0f - g.y, g.y);
        float gb = fma(g0, 1.0f - g.z, g.z);
        if (p.has_reactive != 0u) {
            const int2 rrel = (p.reactive_w == rw && p.reactive_h == rh)
                ? nearp
                : int2(floor((centre * (1.0f / hiSize)) * float2(float(p.reactive_w), float(p.reactive_h))));
            const uint2 rc = clamp_origin(
                p.reactive_origin_x, p.reactive_origin_y, rrel,
                p.reactive_w, p.reactive_h, reactiveTex.get_width(), reactiveTex.get_height());
            const float r_raw = reactiveTex.read(rc).r;
            const float r_val = is_finite_f(r_raw) ? clamp(r_raw, 0.0f, 1.0f) : 0.0f;
            ga = fma(r_val, 1.0f - ga, ga);
            gb = fma(r_val, 1.0f - gb, gb);
        }
        float3 outA = fma(lin - hist, float3(ga), hist);
        if (!is_finite_f(outA.x + outA.y + outA.z)) outA = lin;
        float3 outB = fma(lin - hist, float3(gb), hist);
        if (!is_finite_f(outB.x + outB.y + outB.z)) outB = lin;

        histOut.write(float4(compress3(outA, hdr), 0.0f), pix);
        const float3 pk = compress3(outB, hdr) * PACK;
        const uint pr = uint(min(max(fma(pk.x, 2047.0f, 0.5f), 0.0f), 2047.0f));
        const uint pg = uint(min(max(fma(pk.y, 2047.0f, 0.5f), 0.0f), 2047.0f));
        const uint pb = uint(min(max(fma(pk.z, 1023.0f, 0.5f), 0.0f), 1023.0f));
        packed[ulong(pix.y) * ulong(hw) + ulong(pix.x)] = pr | (pg << 11u) | (pb << 22u);
        outA_pair[r] = outA;
    }

    // Fused 2x2 half-resolution mean via simd_shuffle_xor across adjacent X lanes
    // (16x8 TG stores lid.x contiguously, so lane ^ 1 is always (lid.x ^ 1, lid.y)).
    const float3 myCol = outA_pair[0] + outA_pair[1];
    const float3 nbrCol = simd_shuffle_xor(myCol, 1u);
    if (inside0 && (lid.x & 1u) == 0u) {
        const bool x1 = (gid.x + 1u) < hw;
        const bool y1 = (y0 + 1u) < hh;
        float3 sum = myCol;
        float n = y1 ? 2.0f : 1.0f;
        if (x1) { sum += nbrCol; n += y1 ? 2.0f : 1.0f; }
        const float3 mean = sum * (1.0f / n);
        const float3 pk = clamp(compress3(mean, hdr) * PACK, float3(0.0f), float3(1.0f));
        const float3 q10 = rint(pk * 1023.0f) * (1.0f / 1023.0f);
        halfOut.write(float4(q10, 0.0f), uint2(gid.x >> 1u, y0 >> 1u));
    }
}

// ---------------------------------------------------------------------------
// 5. Tiled separable 5-tap 3->2 downsample (16x16 output pixels per TG)
// ---------------------------------------------------------------------------
static inline half3 filter5_h3(half3 a, half3 b, half3 c, half3 d, half3 e, bool odd) {
    const half w0 = as_type<half>(ushort(odd ? 0xA8E7u : 0xA94Bu));
    const half w1 = as_type<half>(ushort(odd ? 0x35F4u : 0x2D96u));
    const half w2 = as_type<half>(ushort(0x38F6u));
    const half w3 = as_type<half>(ushort(odd ? 0x2D96u : 0x35F4u));
    const half w4 = as_type<half>(ushort(odd ? 0xA94Bu : 0xA8E7u));
    half3 s = w0 * a;
    s = fma(half3(w1), b, s);
    s = fma(half3(w2), c, s);
    s = fma(half3(w3), d, s);
    s = fma(half3(w4), e, s);
    half3 mn = min(min(min(a, b), min(c, d)), e);
    half3 mx = max(max(max(a, b), max(c, d)), e);
    return min(max(s, mn), mx);
}

static inline half3 unpack_11_11_10(uint w, uint hdr) {
    if (hdr == 0u) {
        return half3(
            half(float(w & 2047u) * (1.0f / 2047.0f)),
            half(float((w >> 11u) & 2047u) * (1.0f / 2047.0f)),
            half(float(w >> 22u) * (1.0f / 1023.0f)));
    }
    return half3(
        half(float(w & 2047u) * 0.0011968734906986356f),
        half(float((w >> 11u) & 2047u) * 0.0011968734906986356f),
        half(float(w >> 22u) * 0.002394916955381632f));
}

kernel void dlss45_down(
    constant Dlss45Params& p [[buffer(0)]],
    device uchar* S [[buffer(2)]],
    texture2d<float, access::read> colorTex [[texture(0)]],
    texture2d<float, access::write> outTex [[texture(4)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint2 lid [[thread_position_in_threadgroup]],
    uint2 pix [[thread_position_in_grid]])
{
    // 16x16 output block -> 24x24 source span + 2-texel halo = 28 source rows.
    threadgroup half4 rows[28 * 16];
    device const uint* packed = reinterpret_cast<device const uint*>(S + p.o_packed);
    const int hw = int(p.hi_w), hh = int(p.hi_h);
    const int base_y = int(tgid.y) * 24 - 2;
    const uint hdr = p.hdr;

    // Horizontal 5-tap pass: 256 threads cover 28 * 16 = 448 entries.
    const uint li = lid.y * 16u + lid.x;
    for (uint item = li; item < 28u * 16u; item += 256u) {
        const uint ry_l = item >> 4u;
        const uint ox_l = item & 15u;
        const int sy = clamp(base_y + int(ry_l), 0, hh - 1);
        // Exact floor((ox + 0.5) * 1.5): even -> 3*(ox/2), odd -> 3*(ox/2)+2.
        const uint ox_g = tgid.x * 16u + ox_l;
        const int ccx = int((ox_g >> 1u) * 3u + ((ox_g & 1u) != 0u ? 2u : 0u));
        device const uint* srow = packed + ulong(sy) * ulong(p.hi_w);
        half3 t0 = unpack_11_11_10(srow[uint(clamp(ccx - 2, 0, hw - 1))], hdr);
        half3 t1 = unpack_11_11_10(srow[uint(clamp(ccx - 1, 0, hw - 1))], hdr);
        half3 t2 = unpack_11_11_10(srow[uint(clamp(ccx,     0, hw - 1))], hdr);
        half3 t3 = unpack_11_11_10(srow[uint(clamp(ccx + 1, 0, hw - 1))], hdr);
        half3 t4 = unpack_11_11_10(srow[uint(clamp(ccx + 2, 0, hw - 1))], hdr);
        rows[item] = half4(filter5_h3(t0, t1, t2, t3, t4, (ox_g & 1u) != 0u), 0.0h);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (pix.x >= p.out_w || pix.y >= p.out_h) return;
    const int cy = int((pix.y >> 1u) * 3u + ((pix.y & 1u) != 0u ? 2u : 0u)) - base_y;
    const uint c0 = uint(cy - 2) * 16u + lid.x;
    const half3 fv = filter5_h3(
        rows[c0].rgb, rows[c0 + 16u].rgb, rows[c0 + 32u].rgb,
        rows[c0 + 48u].rgb, rows[c0 + 64u].rgb, (pix.y & 1u) != 0u);

    float3 outp;
    if (hdr != 0u) {
        device const float* state = reinterpret_cast<device const float*>(S + p.o_state);
        const float expo = state[1] == 0.0f ? 1.0f : state[1];
        const float3 v = clamp(float3(fv), float3(1e-4f), float3(3.0f));
        outp = (exp2(v * (1.0f / 0.36f) * DLSS_L10) - 1.0f) * (1.0f / 100.0f) * (1.0f / expo);
    } else {
        outp = float3(fv);
    }
    if (p.srgb_out != 0u) {
        outp = float3(linear_to_srgb1(outp.x), linear_to_srgb1(outp.y), linear_to_srgb1(outp.z));
    }

    const float2 out2rnd = float2(float(p.render_w) / float(p.out_w), float(p.render_h) / float(p.out_h));
    const float2 rndOffs = float2(p.jitter[0], p.jitter[1]);
    const int2 r = int2(floor(fma(float2(pix) + 0.5f, out2rnd, rndOffs)));
    const uint2 cc = clamp_origin(p.color_origin_x, p.color_origin_y, r, p.render_w, p.render_h, colorTex.get_width(), colorTex.get_height());
    const float alpha = colorTex.read(cc).a;
    outTex.write(float4(outp, alpha), uint2(uint(p.out_origin_x) + pix.x, uint(p.out_origin_y) + pix.y));
}
