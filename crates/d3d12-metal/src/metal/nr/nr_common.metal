// OpenDLSS-NR shared Metal 4.1 structs and exact publication helpers.
// Ported from maanHimself/OpenDLSS-NR (MIT License).
// Contains zero NVIDIA software, headers, or model weights.
// Compiled with fast_math = false and rtz_fp_conversion = false (IEEE RNE).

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

constant uint NR_F_RESIDUAL = 1u;
constant uint NR_F_SCALE_RESIDUAL = 2u;
constant uint NR_F_SILU = 8u;
constant uint NR_F_QUANTIZE = 16u;
constant uint NR_F_DUAL = 32u;
constant uint NR_F_RESIDUAL_E4 = 64u;
constant uint NR_F_BROADCAST_INPUT = 128u;
constant uint NR_F_OUT_F32 = 256u;

#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)
constant uint NR_FB_SKIP_F16 = 1u;
constant uint NR_FB_OUT_E4 = 2u;
constant uint NR_FB_OUT_F16 = 4u;
#endif

constant uint NR_FRAME_HISTORY_VALID = 1u << 0;
constant uint NR_FRAME_HAS_MOTION = 1u << 1;
constant uint NR_FRAME_HAS_EXPOSURE = 1u << 2;
constant uint NR_FRAME_FLOAT_HDR = 1u << 3;
constant uint NR_FRAME_LINEAR_LDR = 1u << 4;

struct NrGemmFp8Params {
    ulong a_va;
    ulong b_va;
    ulong out_f16_va;
    ulong out_e4_va;
    ulong res_va;
    ulong aux_va;
    uint rows;
    uint k;
    uint n;
    uint input_stride;
    uint output_stride;
    uint batches;
    uint partition;
    uint flags;
    uint _pad0;
    uint _pad1;
};

struct NrGemmF16Params {
    ulong a_va;
    ulong b_va;
    ulong out_va;
    ulong out_e4_va;
    uint rows;
    uint k;
    uint n;
    uint padded_n;
    uint flags;
    uint _pad0;
};

struct NrOpsParams {
    ulong in32_va;
    ulong in16_va;
    ulong in8_va;
    ulong skip8_va;
    ulong aux_a_va;
    ulong aux_b_va;
    ulong out8_va;
    ulong out16_va;
    uint count;
    uint channels;
    uint in_w;
    uint in_h;
    uint out_w;
    uint out_h;
    uint dual;
    uint _pad0;
};

struct NrNormParams {
    ulong qkv_va;
    ulong scale_va;
    ulong out_va;
    uint tokens;
    uint padded_tokens;
    uint heads;
    uint channels;
};

struct NrWinAttnParams {
    ulong qkv_va;
    ulong prior_va;
    ulong out_va;
    uint width;
    uint height;
    uint channels;
    uint heads;
    uint shift_x;
    uint shift_y;
    uint windows_x;
    uint window_count;
};

struct NrGlobAttnParams {
    ulong qkv_va;
    ulong out_va;
    uint tokens;
    uint padded_tokens;
    uint heads;
    uint channels;
    uint _pad0;
    uint _pad1;
};

struct NrFusedWinAttnParams {
    ulong qkv_va;
    ulong scale_va;
    ulong prior_va;
    ulong out_va;
    uint width;
    uint height;
    uint channels;
    uint heads;
    uint shift_x;
    uint shift_y;
    uint windows_x;
    uint window_count;
};

struct NrFusedMlpParams {
    ulong in_va;
    ulong in_s_va;
    ulong w1_va;
    ulong w2_va;
    ulong w1_s_va;
    ulong w2_s_va;
    ulong out_va;
    uint rows;
    uint k;
    uint hidden;
    uint n;
    uint input_stride;
    uint output_stride;
    uint batches;
    uint flags;
};

struct NrFusedBlock32Params {
    ulong in_va;
    ulong skip_va;
    ulong w1_va;
    ulong w2_va;
    ulong qkv_va;
    ulong proj_va;
    ulong w1_s_va;
    ulong w2_s_va;
    ulong qkv_s_va;
    ulong proj_s_va;
    ulong ffn_skip_va;
    ulong attn_skip_va;
    ulong attn_scale_va;
    ulong prior_va;
    ulong out_e4_va;
    ulong out_f16_va;
    uint width;
    uint height;
    uint shift_x;
    uint shift_y;
    uint windows_x;
    uint window_count;
    uint flags;
    uint _pad0;
};

struct NrQuantParams {
    ulong in_va;
    ulong out_va;
    ulong scale_va;
    uint rows;
    uint k;
    uint in_stride;
    uint out_stride;
    uint batches;
    uint _pad0;
};

struct NrGemmI8Params {
    ulong a_va;
    ulong a_s_va;
    ulong b_va;
    ulong b_s_va;
    ulong out_va;
    ulong res_va;
    ulong aux_va;
    uint rows;
    uint k;
    uint n;
    uint input_stride;
    uint output_stride;
    uint batches;
    uint flags;
    uint _pad0;
};

struct NrPreprocessProxyParams {
    ulong proxy_va;
    ulong features_va;
    uint full_w;
    uint full_h;
    uint valid_w;
    uint valid_h;
    uint src_w;
    uint src_h;
    uint seed;
    float auto_mask;
    float local_tone;
    float local_structure;
    float skin_structure;
    float style;
};

struct NrFrameParams {
    ulong buf_va;
    uint full_w;
    uint full_h;
    uint valid_w;
    uint valid_h;
    uint src_origin_x;
    uint src_origin_y;
    uint mv_origin_x;
    uint mv_origin_y;
    uint mv_max_x;
    uint mv_max_y;
    uint out_origin_x;
    uint out_origin_y;
    float mv_uv_scale_x;
    float mv_uv_scale_y;
    float mv_jitter_x;
    float mv_jitter_y;
    float auto_mask;
    float paper_white;
    float color_strength;
    float intensity;
    float local_tone;
    float local_structure;
    float skin_structure;
    float style;
    float blend_scale;
    uint seed;
    uint flags;
    uint _pad0;
};

struct NrSelftestParams {
    ulong in_va;
    ulong out_va;
    uint count;
    uint _pad0;
};

static inline float nr_pow2(int e) {
    return as_type<float>(uint(clamp(e, -126, 127) + 127) << 23u);
}

static inline uint nr_round_shr_even(uint value, uint shift) {
    if (shift == 0u) return value;
    if (shift > 31u) return 0u;
    uint q = value >> shift;
    uint rem = value & ((1u << shift) - 1u);
    uint half_way = 1u << (shift - 1u);
    return q + ((rem > half_way || (rem == half_way && (q & 1u) != 0u)) ? 1u : 0u);
}

static inline uint nr_f16_bits(float value) {
    uint bits = as_type<uint>(value);
    uint sign = (bits >> 16u) & 0x8000u;
    uint exp = (bits >> 23u) & 0xffu;
    uint man = bits & 0x7fffffu;
    if (exp == 0xffu) return sign | (man != 0u ? 0x7e00u : 0x7c00u);
    int he = int(exp) - 112;
    if (he >= 31) return sign | 0x7c00u;
    if (he <= 0) {
        if (he < -10) return sign;
        return sign | nr_round_shr_even(man | 0x800000u, uint(14 - he));
    }
    uint rounded = nr_round_shr_even(man, 13u);
    if (rounded == 0x400u) {
        rounded = 0u;
        he += 1;
    }
    if (he >= 31) return sign | 0x7c00u;
    return sign | (uint(he) << 10u) | rounded;
}

static inline float nr_f16_to_f32(uint bits) {
    uint sign = (bits & 0x8000u) << 16u;
    uint exp = (bits >> 10u) & 0x1fu;
    uint man = bits & 0x03ffu;
    if (exp == 0u) {
        if (man == 0u) return as_type<float>(sign);
        uint shift = clz(man) - 21u;
        uint norm = (man << shift) & 0x03ffu;
        return as_type<float>(sign | ((113u - shift) << 23u) | (norm << 13u));
    }
    if (exp == 0x1fu) return as_type<float>(sign | 0x7f800000u | (man << 13u));
    return as_type<float>(sign | ((exp + 112u) << 23u) | (man << 13u));
}

static inline float nr_round_f16(float value) {
    return nr_f16_to_f32(nr_f16_bits(value));
}

static inline float nr_truncate_half(float value) {
    uint bits = as_type<uint>(value);
    uint sign_bit = (bits >> 16u) & 0x8000u;
    uint exp = (bits >> 23u) & 0xffu;
    uint man = bits & 0x7fffffu;
    uint hb;
    if (exp == 0xffu) {
        hb = sign_bit | (man != 0u ? 0x7e00u : 0x7c00u);
    } else {
        int he = int(exp) - 112;
        if (he >= 31) hb = sign_bit | 0x7c00u;
        else if (he <= 0) {
            hb = he < -10 ? sign_bit : (sign_bit | ((man | 0x800000u) >> uint(14 - he)));
        } else {
            hb = sign_bit | (uint(he) << 10u) | (man >> 13u);
        }
    }
    return nr_f16_to_f32(hb);
}

static inline float nr_decode_e4m3(uint bits) {
    bool neg = (bits & 0x80u) != 0u;
    uint exp = (bits >> 3u) & 0x0fu;
    uint man = bits & 0x07u;
    float v;
    if (exp == 0u) v = float(man) * 0.001953125f;
    else if (exp == 15u && man == 7u) v = 0.0f;
    else v = (1.0f + float(man) * 0.125f) * nr_pow2(int(exp) - 7);
    return (neg && v != 0.0f) ? -v : v;
}

static inline uchar nr_encode_e4m3(uint half_bits) {
    if ((half_bits & 0x7c00u) == 0x7c00u && (half_bits & 0x03ffu) != 0u) return uchar(0u);
    if ((half_bits & 0x7fffu) == 0u) return uchar((half_bits >> 8u) & 0x80u);
    uint neg = (half_bits & 0x8000u) != 0u ? 0x80u : 0u;
    uint exp = (half_bits >> 10u) & 0x1fu;
    uint man = half_bits & 0x03ffu;
    uint code;
    if (exp == 31u) {
        code = 0x7eu;
    } else if (exp <= 8u) {
        uint sig = (exp == 0u) ? man : (1024u + man);
        uint shift = (exp == 0u) ? 15u : (16u - exp);
        code = min(nr_round_shr_even(sig, shift), 8u);
    } else {
        uint e4e = exp - 8u;
        uint e4m = nr_round_shr_even(man, 7u);
        if (e4m == 8u) { e4m = 0u; e4e += 1u; }
        code = (e4e > 15u || (e4e == 15u && e4m > 6u)) ? 0x7eu : ((e4e << 3u) | e4m);
    }
    return uchar(neg | code);
}

static inline float nr_silu_f32(float value) {
    float bounded = nr_round_f16(clamp(value, -4.0f, 4.0f));
    float absolute = nr_round_f16(fabs(bounded));
    float inner = nr_round_f16(fma(nr_f16_to_f32(0xab28u), absolute, nr_f16_to_f32(0x3728u)));
    float poly = nr_round_f16(fma(bounded, inner, nr_f16_to_f32(0x3b28u)));
    return nr_round_f16(value * poly);
}

static inline ushort nr_exp_weight_bits(float score) {
    float affine = nr_round_f16(fma(score, 0.044921875f, 1.30078125f));
    affine = clamp(affine, 1.03125f, nr_f16_to_f32(0x3e47u));
    return ushort(((nr_f16_bits(affine) << 5u) + 0x8000u) & 0xffffu);
}

static inline ushort nr_vit_exp_weight_bits(float score) {
    float affine = nr_round_f16(fma(score, nr_f16_to_f32(0x2dbbu), nr_f16_to_f32(0x3ed6u)));
    affine = clamp(affine, nr_f16_to_f32(0x3dc2u), nr_f16_to_f32(0x3fe9u));
    return ushort(((nr_f16_bits(affine) << 4u) + 0x4000u) & 0xffffu);
}

static inline uint nr_inverse_tiled_token(uint token) {
    uint tile = token >> 4u;
    uint within = token & 15u;
    uint x = (tile & 1u) * 4u + (within & 3u);
    uint y = (tile >> 1u) * 4u + (within >> 2u);
    return y * 8u + x;
}

static inline uint nr_tiled_token(uint token) {
    uint x = token & 7u;
    uint y = token >> 3u;
    uint tile = ((y >> 2u) << 1u) | (x >> 2u);
    uint within = ((y & 3u) << 2u) | (x & 3u);
    return (tile << 4u) | within;
}

static inline half nr_silu_h(half v) {
    half bnd = clamp(v, half(-4.0h), half(4.0h));
    half inner = fma(as_type<half>(ushort(0xab28u)), abs(bnd), as_type<half>(ushort(0x3728u)));
    half poly = fma(bnd, inner, as_type<half>(ushort(0x3b28u)));
    return v * poly;
}

static inline half nr_exp_weight_h(half score) {
    half affine = fma(score, as_type<half>(ushort(0x29c0u)), as_type<half>(ushort(0x3d34u)));
    affine = clamp(affine, as_type<half>(ushort(0x3c20u)), as_type<half>(ushort(0x3e47u)));
    return as_type<half>(ushort(((as_type<ushort>(affine) << 5u) + 0x8000u) & 0xffffu));
}

static inline half nr_vit_exp_weight_h(half score) {
    half affine = fma(score, as_type<half>(ushort(0x2dbbu)), as_type<half>(ushort(0x3ed6u)));
    affine = clamp(affine, as_type<half>(ushort(0x3dc2u)), as_type<half>(ushort(0x3fe9u)));
    return as_type<half>(ushort(((as_type<ushort>(affine) << 4u) + 0x4000u) & 0xffffu));
}

static inline int nr_normal_exp(float value) {
    return int((as_type<uint>(fabs(value)) >> 23u) & 0xffu) - 127;
}
static inline int nr_e4m3_exp(float value) { return max(nr_normal_exp(value), -6); }
static inline int nr_f16_exp(float value) { return max(nr_normal_exp(value), -14); }

static inline float nr_ada_fp8_fdpa16(thread const float a[16], thread const float b[16], float acc) {
    if ((as_type<uint>(acc) & 0x7f800000u) == 0x7f800000u) return acc;
    int max_e = (acc != 0.0f) ? nr_f16_exp(acc) : -21;
    for (uint i = 0u; i < 16u; ++i) {
        if (a[i] != 0.0f && b[i] != 0.0f) {
            max_e = max(max_e, nr_e4m3_exp(a[i]) + nr_e4m3_exp(b[i]));
        }
    }
    float scale = nr_pow2(13 - max_e);
    int units = int(trunc(acc * scale));
    for (uint i = 0u; i < 16u; ++i) {
        units += int(trunc((a[i] * b[i]) * scale));
    }
    return nr_round_f16(float(units) * nr_pow2(max_e - 13));
}

static inline float nr_fixed_to_f16(long fixed_sum, int bin_exp) {
    if (fixed_sum == 0L) return 0.0f;
    bool neg = fixed_sum < 0L;
    uint mag = uint(neg ? -fixed_sum : fixed_sum);
    uint msb = 31u - clz(mag);
    int ve = int(msb) + bin_exp;
    uint hb = neg ? 0x8000u : 0u;
    if (ve >= -14) {
        uint sig = (msb > 10u) ? nr_round_shr_even(mag, msb - 10u) : (mag << (10u - msb));
        if (sig >= 2048u) { sig = 1024u; ve += 1; }
        if (ve >= 16) hb |= 0x7c00u;
        else hb |= (uint(ve + 15) << 10u) | (sig - 1024u);
    } else {
        int sub = bin_exp + 24;
        uint man = (sub >= 0) ? (mag << uint(sub)) : nr_round_shr_even(mag, uint(-sub));
        hb |= min(man, 1024u);
    }
    return nr_f16_to_f32(hb);
}

static inline float nr_ada_f16_fdpa8(thread const float a[8], thread const float b[8], float acc) {
    int max_e = (acc != 0.0f) ? nr_f16_exp(acc) : -21;
    for (uint i = 0u; i < 8u; ++i) {
        if (a[i] != 0.0f && b[i] != 0.0f) {
            max_e = max(max_e, nr_f16_exp(a[i]) + nr_f16_exp(b[i]));
        }
    }
    float scale = nr_pow2(24 - max_e);
    long units = long(trunc(acc * scale));
    for (uint i = 0u; i < 8u; ++i) {
        units += long(trunc((a[i] * b[i]) * scale));
    }
    return nr_fixed_to_f16(units, max_e - 24);
}

static inline float nr_add16(float a, float b) {
    return nr_round_f16(a + b);
}

static inline float nr_softmax64_tg(threadgroup const ushort* row_scores) {
    float t_even = 0.0f;
    float t_odd = 0.0f;
    for (uint pair = 0u; pair < 4u; ++pair) {
        uint ke = pair * 2u;
        float b01 = nr_add16(nr_f16_to_f32(row_scores[ke]), nr_f16_to_f32(row_scores[ke + 8u]));
        float b23 = nr_add16(nr_f16_to_f32(row_scores[ke + 16u]), nr_f16_to_f32(row_scores[ke + 24u]));
        float b45 = nr_add16(nr_f16_to_f32(row_scores[ke + 32u]), nr_f16_to_f32(row_scores[ke + 40u]));
        float b67 = nr_add16(nr_f16_to_f32(row_scores[ke + 48u]), nr_f16_to_f32(row_scores[ke + 56u]));
        float te = nr_add16(nr_add16(nr_add16(b01, b23), b45), b67);
        t_even = (pair == 0u) ? te : nr_add16(t_even, te);

        uint ko = ke + 1u;
        float o01 = nr_add16(nr_f16_to_f32(row_scores[ko]), nr_f16_to_f32(row_scores[ko + 8u]));
        float o23 = nr_add16(nr_f16_to_f32(row_scores[ko + 16u]), nr_f16_to_f32(row_scores[ko + 24u]));
        float o45 = nr_add16(nr_f16_to_f32(row_scores[ko + 32u]), nr_f16_to_f32(row_scores[ko + 40u]));
        float o67 = nr_add16(nr_f16_to_f32(row_scores[ko + 48u]), nr_f16_to_f32(row_scores[ko + 56u]));
        float to = nr_add16(nr_add16(nr_add16(o01, o23), o45), o67);
        t_odd = (pair == 0u) ? to : nr_add16(t_odd, to);
    }
    return nr_add16(t_even, t_odd);
}

static inline float nr_hash_uniform(uint value) {
    uint mixed = value;
    mixed = (mixed >> ((mixed >> 28u) + 4u)) ^ mixed;
    mixed *= 0x108ef2d9u;
    uint integer = ((mixed >> 30u) ^ (mixed >> 8u)) + 1u;
    return float(integer) * as_type<float>(0x33800000u);
}

static inline float3 nr_gaussian3(uint x, uint y, uint seed) {
    uint base = (x * 0x8da6b343u) ^ (seed * 0x9e3779b9u) ^ (y * 0xd8163841u) ^ 0x243f6a88u;
    base = (base >> ((base >> 28u) + 4u)) ^ base;
    base *= 0x108ef2d9u;
    base = (base >> 22u) ^ base;
    float u0 = nr_hash_uniform(base * 0x2c9277b5u + 0xac564b05u);
    float u1 = nr_hash_uniform(base * 0xfa6dc5f9u + 0x4712a88eu);
    float u2 = nr_hash_uniform(base * 0xcaa5b80du + 0x21dd796bu);
    float u3 = nr_hash_uniform(base * 0x83232c31u + 0x3463e0acu);
    float r0 = sqrt(log2(u0) * as_type<float>(0x3f317218u) * -2.0f);
    float r1 = sqrt(log2(u2) * as_type<float>(0x3f317218u) * -2.0f);
    float a0 = u1 * as_type<float>(0x40c90fdbu);
    float a1 = u3 * as_type<float>(0x40c90fdbu);
    return float3(nr_round_f16(r0 * cos(a0)), nr_round_f16(r0 * sin(a0)), nr_round_f16(r1 * cos(a1)));
}

static inline float nr_finite_nonneg(float v) {
    return (isfinite(v) && fabs(v) <= 65504.0f) ? max(v, 0.0f) : 0.0f;
}

static inline float nr_srgb_encode(float v) {
    float b = clamp(v, 0.0f, 1.0f);
    return b <= 0.0031308f ? 12.92f * b : 1.055f * pow(b, 1.0f / 2.4f) - 0.055f;
}

static inline float nr_srgb_decode(float v) {
    float b = clamp(v, 0.0f, 1.0f);
    return b <= 0.04045f ? b / 12.92f : pow((b + 0.055f) / 1.055f, 2.4f);
}

static inline float nr_proxy_component(float scene, float paper_white) {
    float v = scene / max(paper_white, 0.05f);
    if (v > 0.75f) v = 0.75f + 0.25f * (1.0f - exp(-5.770780f * (v - 0.75f)));
    return nr_round_f16(nr_srgb_encode(v));
}

static inline float3 nr_catmull_rom_5(texture2d<float, access::sample> tex, float2 uv, float2 valid) {
    constexpr sampler lin(coord::normalized, address::clamp_to_edge, filter::linear);
    float2 pos = uv * valid;
    float2 base = floor(pos - 0.5f) + 0.5f;
    float2 f = clamp(pos - base, float2(0.0f), float2(1.0f));
    float2 sq = f * f;
    float2 cb = f * sq;
    float2 w0 = fma(f + cb, float2(-0.5f), sq);
    float2 w1 = (cb * 1.5f - sq * 2.5f) + 1.0f;
    float2 w3 = (cb - sq) * 0.5f;
    float2 w2 = ((1.0f - w0) - w1) - w3;
    float2 mid_w = w1 + w2;
    float2 low = clamp(base - 1.0f, float2(0.5f), valid - 0.5f) / valid;
    float2 ctr = clamp(base + w2 / mid_w, float2(0.5f), valid - 0.5f) / valid;
    float2 hi = clamp(base + 2.0f, float2(0.5f), valid - 0.5f) / valid;
    float3 left = tex.sample(lin, float2(low.x, ctr.y), level(0.0f)).rgb;
    float3 top = tex.sample(lin, float2(ctr.x, low.y), level(0.0f)).rgb;
    float3 mid = tex.sample(lin, ctr, level(0.0f)).rgb;
    float3 bot = tex.sample(lin, float2(ctr.x, hi.y), level(0.0f)).rgb;
    float3 right = tex.sample(lin, float2(hi.x, ctr.y), level(0.0f)).rgb;
    float a = w0.x * mid_w.y;
    float b = w0.y * mid_w.x;
    float c = mid_w.x * mid_w.y;
    float d = w3.y * mid_w.x;
    float e = w3.x * mid_w.y;
    float3 val = fma(left, float3(a), top * b);
    val = fma(mid, float3(c), val);
    val = fma(bot, float3(d), val);
    val = fma(right, float3(e), val);
    return val * (1.0f / (e + (d + (c + (a + b)))));
}
