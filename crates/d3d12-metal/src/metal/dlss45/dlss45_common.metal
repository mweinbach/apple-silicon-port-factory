// DLSS 4.5 (rrlite preset M / L) shared Metal 4 structs, exact numeric helpers,
// and per-pixel feature gathering (concatenated ahead of dlss45_stages.metal
// and dlss45_net.metal). Compiled with MTLMathMode::Safe + Precise + IEEE RNE.

#include <metal_stdlib>
#if defined(__HAVE_TENSOR__)
#include <metal_tensor>
#include <MetalPerformancePrimitives/MetalPerformancePrimitives.h>
using namespace mpp;
#endif
#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
#include <metal_packed_numeric>
#endif
using namespace metal;

struct GpuLayer {
    uint c, heads, nc, npm, cin;
    uint q, v, wo, w1, w2, merge_w, expand_w;
    uint g1, bo, g2, b2, attn_bias, b1, merge_b, expand_b;
};
static_assert(sizeof(GpuLayer) == 80, "GpuLayer layout mismatch");

struct Dlss45Params {
    uint render_w, render_h, out_w, out_h;
    uint max_rw, max_rh;
    uint gw, gh, tw, th, hi_w, hi_h, half_w, half_h;
    uint frame, reset, depth_flag, hdr, preset_l, display_mv;
    int color_origin_x, color_origin_y;
    int depth_origin_x, depth_origin_y;
    int motion_origin_x, motion_origin_y;
    int out_origin_x, out_origin_y;
    uint mv_w, mv_h;
    uint sw, sh, exp_blocks_x, exp_blocks;
    float jitter[2], prev_jitter[2], motion_scale[2], motion_offset[2];
    float fx[2], hi2rnd[2], half_inv[2], render_inv[2];
    float change_scale, change_gain, dec0_sigma, dec0_rho, post_gain;
    uint o_state, o_exp_partials, o_packed;
    uint enc0_w, enc0_b, dec0_w, dec0_b;
    uint emb_w1, emb_b1, emb_w2, emb_b2, dither;
    uint o_tokens0, o_dec1, o_skipl;
    uint srgb_out;
    GpuLayer layers[12];
    uint layer_in[12], layer_skip[12], layer_out[12], layer_merged[12];
    uint layer_w[12], layer_h[12], layer_sx[12], layer_sy[12];
    float pre_exposure, exposure_scale;
    uint use_game_exposure, has_exposure;
    uint has_reactive, reactive_w, reactive_h;
    int reactive_origin_x, reactive_origin_y;
};
static_assert(sizeof(Dlss45Params) == 1664, "Dlss45Params layout mismatch");

constant float DLSS_L10 = 3.321928094887362f;
constant float DLSS_TWO_PI = 6.2831855f;
constant half DLSS_TWO_PI_H = half(6.2831855f);
constant half DLSS_RMS_EPS_H = as_type<half>(ushort(0x0800u)); // 2^-13
// Exact binary16 softmax polynomial constants (swin_model.py / model_enc3.py).
constant half DLSS_C_SCALE_H = half(0.0972222164273262f / 5.656854152679443f);
constant half DLSS_SOFT_CLAMP_H = half(0.55615234375f);
constant half DLSS_SOFT_P1_H = half(0.92730712890625f);
constant half DLSS_SOFT_P0_H = half(1.375f);
// Exact binary16 GELU approximation constants (model_enc3.py).
constant half DLSS_GELU_K1_H = half(0.41216981f);
constant half DLSS_GELU_K2_H = half(0.08108133f);

static inline bool is_finite_f(float x) {
    return (as_type<uint>(x) & 0x7f800000u) != 0x7f800000u;
}

static inline float f16r(float x) {
    return float(half(x));
}

// Software bit-exact OCP E4M3FN encode: RNE, saturating to +-448, NaN -> +0.
static inline uchar e4_code_f32_soft(float v) {
    uint bits = as_type<uint>(v);
    if ((bits & 0x7fffffffu) > 0x7f800000u) return uchar(0u);
    uint sign = (bits >> 24) & 0x80u;
    float a = min(abs(v), 448.0f);
    if (a < 0.015625f) {
        return uchar(sign | uint(rint(a * 512.0f)));
    }
    uint u = as_type<uint>(a);
    uint normal = ((u + 0x7ffffu + ((u >> 20) & 1u)) >> 20) - (120u << 3);
    return uchar(sign | normal);
}

// Software exact OCP E4M3FN decode (NaN 0x7f/0xff -> 0).
static inline half e4_to_h_soft(uchar c) {
    if ((uint(c) & 0x7fu) == 0x7fu) return half(0.0h);
    ushort bits = ushort(((uint(c) & 0x80u) << 8) | ((uint(c) & 0x7fu) << 7));
    return as_type<half>(bits) * half(256.0h);
}

static inline half4 e4_to_h4_soft(uchar4 c) {
    return half4(e4_to_h_soft(c.x), e4_to_h_soft(c.y), e4_to_h_soft(c.z), e4_to_h_soft(c.w));
}

static inline uchar4 h4_to_e4_soft(half4 v) {
    return uchar4(
        e4_code_f32_soft(float(v.x)),
        e4_code_f32_soft(float(v.y)),
        e4_code_f32_soft(float(v.z)),
        e4_code_f32_soft(float(v.w)));
}

static inline half4 h4_clean(half4 v) {
    return select(v, half4(0.0h), (as_type<ushort4>(v) & ushort4(0x7fffu)) > ushort4(0x7c00u));
}

#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
static inline uchar4 pack_e4(half4 v) {
    return pack<metal_fp8_e4m3_format>(h4_clean(v)).as_storage_type();
}
static inline half4 unpack_e4(uchar4 raw) {
    half4 h = unpack<half>(packed_metal_fp8_e4m3<4>(raw));
    return select(h, half4(0.0h), (raw & uchar4(0x7fu)) == uchar4(0x7fu));
}
static inline uchar pack_e4_1(half v) {
    half clean = ((as_type<ushort>(v) & 0x7fffu) > 0x7c00u) ? half(0.0h) : v;
    return pack<metal_fp8_e4m3_format>(half4(clean, 0.0h, 0.0h, 0.0h)).as_storage_type().x;
}
#else
static inline uchar4 pack_e4(half4 v) { return h4_to_e4_soft(v); }
static inline half4 unpack_e4(uchar4 raw) { return e4_to_h4_soft(raw); }
static inline uchar pack_e4_1(half v) { return e4_code_f32_soft(float(v)); }
#endif

static inline half e4_rt_h(half v) {
    return e4_to_h_soft(pack_e4_1(v));
}

static inline half4 e4_rt_h4(half4 v) {
    return unpack_e4(pack_e4(v));
}

static inline uint gp32(uint c) {
    return 2u * ((c & 31u) >> 2u) + (c & 1u) + 16u * ((c & 3u) >> 1u);
}

static inline uint mirror_i(int v, int n) {
    if (n <= 1) return 0u;
    int period = 2 * (n - 1);
    int r = abs(v) % period;
    return uint(r < n ? r : period - r);
}

static inline int floor_div2(int a) {
    return a >> 1;
}

static inline float compress1(float v, uint hdr) {
    if (hdr == 0u) return v;
    float mapped = fma(v, 100.0f, 1.0f);
    float lg = log2(max(mapped, 1e-4f));
    float b10 = lg * 0.30103f;
    return b10 * 0.36f;
}

static inline float colour1(float v, uint hdr) {
    if (!is_finite_f(v)) {
        return 0.0f;
    }
    float c = min(v, 32752.0f);
    return hdr != 0u ? compress1(c, 1u) : c;
}

static inline float3 compress3(float3 v, uint hdr) {
    return float3(compress1(v.x, hdr), compress1(v.y, hdr), compress1(v.z, hdr));
}

static inline float3 expand3(float3 v, uint hdr) {
    if (hdr == 0u) return v;
    float3 sc = clamp(v, float3(1e-4f), float3(3.0f)) * (1.0f / 0.36f);
    float3 e = sc * DLSS_L10;
    return (exp2(e) - 1.0f) * (1.0f / 100.0f);
}

static inline float linear_to_srgb1(float c) {
    float x = is_finite_f(c) ? clamp(c, 0.0f, 1.0f) : 0.0f;
    return (x <= 0.0031308f) ? (x * 12.92f) : (1.055f * pow(x, 1.0f / 2.4f) - 0.055f);
}

static inline float sigmoid_l(float v) {
    return f16r(1.0f / (exp2(v * -1.442695f) + 1.0f));
}

static inline float tanh_l(float t) {
    float m = abs(t);
    float s = t * t;
    float big = m >= 9.0109138f ? 1.0f : fma(1.0f / (exp2(m * 2.88539f) + 1.0f), -2.0f, 1.0f);
    float small = fma(
        fma(fma(fma(fma(0.01573968306183815f, s, -0.05230396240949631f), s, 0.13315297663211823f),
                s, -0.33332768082618713f),
            s, 0.0f),
        t, t);
    return m >= 0.6f ? (t < 0.0f ? -big : big) : small;
}

static inline half gelu_poly_h(half z) {
    half cz = clamp(z, half(-2.0h), half(2.0h));
    half inner = DLSS_GELU_K1_H - (DLSS_GELU_K2_H * abs(cz));
    half gate = half(0.5h) + (cz * inner);
    return z * gate;
}

static inline half4 gelu_poly_h4(half4 z) {
    half4 cz = clamp(z, half4(-2.0h), half4(2.0h));
    half4 inner = half4(DLSS_GELU_K1_H) - (half4(DLSS_GELU_K2_H) * abs(cz));
    half4 gate = half4(0.5h) + (cz * inner);
    return z * gate;
}

// Exact paired-half softmax exponent trick (model_enc3.py::exp_trick).
static inline half2 softmax_exp_pair(half s_even, half s_odd) {
    half te = clamp(s_even * DLSS_C_SCALE_H, -DLSS_SOFT_CLAMP_H, DLSS_SOFT_CLAMP_H);
    half to = clamp(s_odd * DLSS_C_SCALE_H, -DLSS_SOFT_CLAMP_H, DLSS_SOFT_CLAMP_H);
    half pe = te * (te * (-te) + DLSS_SOFT_P1_H) + DLSS_SOFT_P0_H;
    half po = to * (to * (-to) + DLSS_SOFT_P1_H) + DLSS_SOFT_P0_H;
    uint be = uint(as_type<ushort>(pe));
    uint bo = uint(as_type<ushort>(po));
    uint word = ((be | (bo << 16u)) << 5u) + 0x7FF88000u;
    return half2(as_type<half>(ushort(word & 0xffffu)), as_type<half>(ushort(word >> 16u)));
}

// NGX dithered truncation of an f32 feature value to the OCP E4M3FN grid.
static inline uchar dither_to_e4(float v, uint n) {
    if (!is_finite_f(v)) return uchar(0u);
    half h = half(clamp(v, -65504.0f, 1024.0f));
    ushort e = as_type<ushort>(h) & 0xFC00u;
    half added = h + as_type<half>(ushort(e | ushort(n)));
    half t = added - as_type<half>(e);
    half r = as_type<half>(ushort(as_type<ushort>(t) & 0xFF80u));
    return e4_code_f32_soft(clamp(float(r), -448.0f, 448.0f));
}

static inline float read_depth_tex(texture2d<float, access::read> tex, uint2 coord) {
    return tex.read(coord).r;
}
static inline float read_depth_tex(depth2d<float, access::read> tex, uint2 coord) {
    return tex.read(coord);
}

static inline uint2 clamp_origin(int ox, int oy, int2 rel, uint max_w, uint max_h, uint tex_w, uint tex_h) {
    int2 c = clamp(rel, int2(0), int2(int(max_w) - 1, int(max_h) - 1));
    uint x = min(uint(max(ox, 0) + c.x), tex_w - 1u);
    uint y = min(uint(max(oy, 0) + c.y), tex_h - 1u);
    return uint2(x, y);
}

constexpr sampler DLSS_LIN_SAMPLER(filter::linear, address::clamp_to_edge, coord::normalized);

// Gather one render pixel's 20 active dithered FP8 features in `gp32(slot)`
// rank order (`feat_out[0..20]`) and write the three motion-candidate surfaces
// when the pixel is inside the render rectangle.
template <typename DepthTex>
static inline void gather_enc0_pixel(
    constant Dlss45Params& p,
    device const uchar* S,
    device const half* W16,
    texture2d<float, access::read> colorTex,
    DepthTex depthTex,
    texture2d<float, access::read> motionTex,
    texture2d<float, access::sample> prevMvTex,
    texture2d<float, access::sample> halfPrevTex,
    texture2d<float, access::sample> featPrevTex,
    texture2d<float, access::write> mvAOut,
    texture2d<float, access::write> mvBOut,
    texture2d<float, access::write> mvCOut,
    int raw_x,
    int raw_y,
    bool fused_fourth,
    thread uchar feat_out[20])
{
    const uint rw = p.render_w, rh = p.render_h;
    const int ax = abs(raw_x), ay = abs(raw_y);
    const uint2 m = uint2(mirror_i(raw_x, int(rw)), mirror_i(raw_y, int(rh)));
    const bool outside = raw_x < 0 || raw_y < 0 || ax >= int(rw) || ay >= int(rh);
    const int2 mi = int2(m);

    const uint cw = colorTex.get_width(), ch = colorTex.get_height();
    const uint mw_tex = motionTex.get_width(), mh_tex = motionTex.get_height();

    device const float* state = reinterpret_cast<device const float*>(S + p.o_state);
    const float e1 = state[1] == 0.0f ? 1.0f : state[1];
    const float e2 = state[2] == 0.0f ? 1.0f : state[2];

    const float2 centre = float2(m) + 0.5f;
    const float2 jitter = float2(p.jitter[0], p.jitter[1]);
    const float2 prev_jit = float2(p.prev_jitter[0], p.prev_jitter[1]);
    const float2 f = centre - jitter;
    const float2 hiSize = float2(1.5f * float(p.out_w), 1.5f * float(p.out_h));
    const float2 rndSize = float2(float(rw), float(rh));
    const float2 rnd2hi = float2(p.fx[0], p.fx[1]);
    const float2 hi2rnd = float2(p.hi2rnd[0], p.hi2rnd[1]);
    const float2 mvOffs = float2(p.motion_offset[0], p.motion_offset[1]);
    const float2 halfInv = float2(p.half_inv[0], p.half_inv[1]);
    const float2 renderInv = float2(p.render_inv[0], p.render_inv[1]);

    float2 mvA, mvB, mvC;
    if (p.display_mv != 0u) {
        const float2 dispScale = float2(p.motion_scale[0] * 1.5f, p.motion_scale[1] * 1.5f);
        const float2 mvPix = float2(float(p.out_w) / float(rw), float(p.out_h) / float(rh));
        const int2 t = int2(floor(f * mvPix));
        const uint2 mc = clamp_origin(p.motion_origin_x, p.motion_origin_y, t, p.mv_w, p.mv_h, mw_tex, mh_tex);
        const float2 raw = motionTex.read(mc).xy;
        const float2 mv = dispScale * (mvOffs + raw);
        mvA = mv; mvB = mv; mvC = mv;
    } else {
        const uint dw = depthTex.get_width(), dh = depthTex.get_height();
        const float2 mvScale = float2(p.motion_scale[0] * rnd2hi.x, p.motion_scale[1] * rnd2hi.y);
        int2 lo = mi, hi = mi;
        float dlo = read_depth_tex(depthTex, clamp_origin(p.depth_origin_x, p.depth_origin_y, mi, rw, rh, dw, dh));
        float dhi = dlo;
        const int2 offs[8] = {
            int2(-1, -1), int2(0, -1), int2(1, -1), int2(-1, 0),
            int2(1, 0),   int2(-1, 1), int2(0, 1),  int2(1, 1)
        };
        for (int k = 0; k < 8; ++k) {
            int2 nt = mi + offs[k];
            float d = read_depth_tex(depthTex, clamp_origin(p.depth_origin_x, p.depth_origin_y, nt, rw, rh, dw, dh));
            if (d < dlo) { dlo = d; lo = nt; }
            if (d > dhi) { dhi = d; hi = nt; }
        }
        int2 pa = p.depth_flag != 0u ? hi : lo;
        int2 pb = p.depth_flag != 0u ? lo : hi;
        mvA = mvScale * (mvOffs + motionTex.read(clamp_origin(p.motion_origin_x, p.motion_origin_y, pa, p.mv_w, p.mv_h, mw_tex, mh_tex)).xy);
        mvB = mvScale * (mvOffs + motionTex.read(clamp_origin(p.motion_origin_x, p.motion_origin_y, pb, p.mv_w, p.mv_h, mw_tex, mh_tex)).xy);
        mvC = mvScale * (mvOffs + motionTex.read(clamp_origin(p.motion_origin_x, p.motion_origin_y, mi, p.mv_w, p.mv_h, mw_tex, mh_tex)).xy);
    }

    if (!outside) {
        mvAOut.write(float4(mvA, 0.0f, 0.0f), m);
        mvBOut.write(float4(mvB, 0.0f, 0.0f), m);
        mvCOut.write(float4(mvC, 0.0f, 0.0f), m);
    }

    const float3 own = colorTex.read(clamp_origin(p.color_origin_x, p.color_origin_y, mi, rw, rh, cw, ch)).rgb;

    float2 q[4];
    if (p.display_mv != 0u) {
        q[0] = fma(f, rnd2hi, mvA);
        q[1] = q[0];
        q[2] = q[0];
    } else {
        q[0] = mvA + f * rnd2hi;
        q[1] = mvC + f * rnd2hi;
        q[2] = mvB + f * rnd2hi;
    }
    q[3] = fused_fourth ? fma(centre, rnd2hi, mvC) : (centre * rnd2hi + mvC);

    float3 h[4];
    const float2 halfMaxUv = float2(
        max(hiSize.x - 1.0f, 0.5f) * halfInv.x,
        max(hiSize.y - 1.0f, 0.5f) * halfInv.y);
    for (int k = 0; k < 4; ++k) {
        if (k > 0 && all(q[k] == q[0])) { h[k] = h[0]; continue; }
        if (k > 1 && all(q[k] == q[1])) { h[k] = h[1]; continue; }
        float3 s = own;
        const bool off = q[k].x < 0.0f || q[k].y < 0.0f || q[k].x > hiSize.x || q[k].y > hiSize.y || p.reset != 0u;
        if (!off) {
            float2 uv = q[k] * halfInv;
            if (float(p.half_w * 2u) != hiSize.x || float(p.half_h * 2u) != hiSize.y) {
                uv = clamp(uv, halfInv, halfMaxUv);
            }
            const float3 ph = halfPrevTex.sample(DLSS_LIN_SAMPLER, uv, level(0.0f)).rgb;
            if (p.hdr != 0u) {
                s = expand3(ph * 2.45f, 1u) * (1.0f / e2);
            } else {
                s = ph;
            }
        }
        const float3 es = e1 * s;
        h[k] = float3(colour1(es.x, p.hdr), colour1(es.y, p.hdr), colour1(es.z, p.hdr));
    }

    float4 feat = float4(0.0f);
    float mf = 0.0f;
    if (p.reset == 0u) {
        float2 prevTexels = (f + prev_jit) + mvA * hi2rnd;
        if (p.max_rw != rw || p.max_rh != rh) {
            prevTexels = clamp(prevTexels, float2(0.5f), rndSize - 0.5f);
        } else {
            prevTexels = clamp(prevTexels, float2(0.0f), rndSize);
        }
        const float2 prev = prevMvTex.sample(DLSS_LIN_SAMPLER, prevTexels * renderInv, level(0.0f)).xy;
        const float2 dm = (p.change_scale * (540.0f / float(rh))) * (mvA * hi2rnd - hi2rnd * prev);
        const float d2 = fma(dm.x, dm.x, dm.y * dm.y);
        mf = p.change_gain * (log2(d2 > 0.0f ? (sqrt(d2) + 1.0f) : 1.0f) * 0.6931472f);

        const bool off0 = q[0].x < 0.0f || q[0].y < 0.0f || q[0].x > hiSize.x || q[0].y > hiSize.y;
        if (!off0) {
            float2 norm = fma(q[0], 1.0f / hiSize, prev_jit * (1.0f / rndSize));
            float2 ftex = norm * rndSize;
            if (p.max_rw != rw || p.max_rh != rh) {
                ftex = clamp(ftex, float2(0.5f), rndSize - 0.5f);
            }
            feat = featPrevTex.sample(DLSS_LIN_SAMPLER, ftex * renderInv, level(0.0f));
        }
    }

    const float3 ec = e1 * own;
    const float3 col = float3(colour1(ec.x, p.hdr), colour1(ec.y, p.hdr), colour1(ec.z, p.hdr));

    const uint nidx = ((p.frame & 7u) << 8u) | (uint(ay & 15) << 4u) | uint(ax & 15);
    device const ushort* dith = reinterpret_cast<device const ushort*>(W16 + p.dither);
    const uint n = uint(dith[nidx]) >> 9u;

    // 20 active feature slots mapped directly into `gp32(slot)` rank order:
    //   slot  0 -> gp32 =  0 (col.r)    slot  1 ->  1 (col.g)
    //   slot  2 -> 16 (feat.x)          slot  3 -> 17 (feat.y)
    //   slot  4 ->  2 (col.b)           slot  5 ->  3 (h0.r)
    //   slot  6 -> 18 (feat.z)          slot  7 -> 19 (feat.w)
    //   slot  8 ->  4 (h0.g)            slot  9 ->  5 (h0.b)
    //   slot 12 ->  6 (h1.r)            slot 13 ->  7 (h1.g)
    //   slot 16 ->  8 (h1.b)            slot 17 ->  9 (h2.r)
    //   slot 20 -> 10 (h2.g)            slot 21 -> 11 (h2.b)
    //   slot 24 -> 12 (h3.r)            slot 25 -> 13 (h3.g)
    //   slot 28 -> 14 (h3.b)            slot 29 -> 15 (mf)
    feat_out[0]  = dither_to_e4(col.x, n);
    feat_out[1]  = dither_to_e4(col.y, n);
    feat_out[2]  = dither_to_e4(col.z, n);
    feat_out[3]  = dither_to_e4(h[0].x, n);
    feat_out[4]  = dither_to_e4(h[0].y, n);
    feat_out[5]  = dither_to_e4(h[0].z, n);
    feat_out[6]  = dither_to_e4(h[1].x, n);
    feat_out[7]  = dither_to_e4(h[1].y, n);
    feat_out[8]  = dither_to_e4(h[1].z, n);
    feat_out[9]  = dither_to_e4(h[2].x, n);
    feat_out[10] = dither_to_e4(h[2].y, n);
    feat_out[11] = dither_to_e4(h[2].z, n);
    feat_out[12] = dither_to_e4(h[3].x, n);
    feat_out[13] = dither_to_e4(h[3].y, n);
    feat_out[14] = dither_to_e4(h[3].z, n);
    feat_out[15] = dither_to_e4(mf, n);
    feat_out[16] = dither_to_e4(feat.x, n);
    feat_out[17] = dither_to_e4(feat.y, n);
    feat_out[18] = dither_to_e4(feat.z, n);
    feat_out[19] = dither_to_e4(feat.w, n);
}
