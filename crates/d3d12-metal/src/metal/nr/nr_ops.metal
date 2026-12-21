// OpenDLSS-NR elementwise, normalization, frame preprocess/composite, and
// scalar self-test compute kernels (concatenated after nr_common.metal).

kernel void nr_ops_f32_to_f16(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx >= p.count) return;
    device const float* src = reinterpret_cast<device const float*>(p.in32_va);
    device ushort* dst = reinterpret_cast<device ushort*>(p.out16_va);
    dst[idx] = ushort(nr_f16_bits(src[idx]));
}

kernel void nr_ops_downsample_fp8(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx >= p.count) return;
    uint c = idx % p.channels;
    uint pixel = idx / p.channels;
    uint ox = pixel % p.out_w;
    uint oy = pixel / p.out_w;
    uint sx = ox * 2u;
    uint sy = oy * 2u;
    uint hb = 0u;
    if (sx + 1u < p.in_w && sy + 1u < p.in_h) {
        device const ushort* src = reinterpret_cast<device const ushort*>(p.in16_va);
        float v00 = nr_f16_to_f32(src[(sy * p.in_w + sx) * p.channels + c]);
        float v10 = nr_f16_to_f32(src[(sy * p.in_w + sx + 1u) * p.channels + c]);
        float v01 = nr_f16_to_f32(src[((sy + 1u) * p.in_w + sx) * p.channels + c]);
        float v11 = nr_f16_to_f32(src[((sy + 1u) * p.in_w + sx + 1u) * p.channels + c]);
        float top = nr_round_f16(v00 + v10);
        float bot = nr_round_f16(v01 + v11);
        float sum = nr_round_f16(top + bot);
        hb = nr_f16_bits(sum * 0.25f);
    }
    device uchar* dst = reinterpret_cast<device uchar*>(p.out8_va);
    dst[idx] = nr_encode_e4m3(hb);
}

kernel void nr_ops_post_blend(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx >= p.count) return;
    uint c = idx % p.channels;
    uint pixel = idx / p.channels;
    uint ox = pixel % p.out_w;
    uint oy = pixel / p.out_w;
    uint src_idx = ((oy >> 1u) * p.in_w + (ox >> 1u)) * p.channels + c;
    device const uchar* in8 = reinterpret_cast<device const uchar*>(p.in8_va);
    device const uchar* skip8 = reinterpret_cast<device const uchar*>(p.skip8_va);
    device const ushort* sa = reinterpret_cast<device const ushort*>(p.aux_a_va);
    device const ushort* sb = reinterpret_cast<device const ushort*>(p.aux_b_va);
    float up = nr_decode_e4m3(in8[src_idx]);
    float ad = nr_decode_e4m3(skip8[idx]);
    float in_val = nr_round_f16(up * nr_f16_to_f32(sa[c]));
    uint hb = nr_f16_bits(fma(ad, nr_f16_to_f32(sb[c]), in_val));
    reinterpret_cast<device ushort*>(p.out16_va)[idx] = ushort(hb);
    reinterpret_cast<device uchar*>(p.out8_va)[idx] = nr_encode_e4m3(hb);
}

kernel void nr_ops_upsample_residual(
    constant NrOpsParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint idx = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (idx >= p.count) return;
    uint c = idx % p.channels;
    uint pixel = idx / p.channels;
    uint ox = pixel % p.out_w;
    uint oy = pixel / p.out_w;
    uint src_idx = ((oy >> 1u) * p.in_w + (ox >> 1u)) * p.channels + c;
    float proj = nr_f16_to_f32(reinterpret_cast<device const ushort*>(p.in16_va)[src_idx]);
    float skip = nr_decode_e4m3(reinterpret_cast<device const uchar*>(p.skip8_va)[idx]);
    float scale = nr_f16_to_f32(reinterpret_cast<device const ushort*>(p.aux_a_va)[c]);
    uint hb = nr_f16_bits(fma(skip, scale, proj));
    reinterpret_cast<device uchar*>(p.out8_va)[idx] = nr_encode_e4m3(hb);
    if (p.dual != 0u) {
        reinterpret_cast<device ushort*>(p.out16_va)[idx] = ushort(hb);
    }
}

static inline float nr_tree_sum16(thread float r[16]) {
    for (uint s = 8u; s > 0u; s >>= 1u) {
        for (uint c = 0u; c < s; ++c) r[c] = nr_round_f16(r[c] + r[c + s]);
    }
    return r[0];
}

kernel void nr_window_normalize(
    constant NrNormParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint id = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (id >= p.tokens * p.heads) return;
    uint token = id / p.heads;
    uint head = id % p.heads;
    ulong base = ulong(token) * ulong(p.channels) * 3ul + ulong(head) * 96ul;
    device const ushort* qkv = reinterpret_cast<device const ushort*>(p.qkv_va);
    device const float* scales = reinterpret_cast<device const float*>(p.scale_va);
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);
    float q[32], k[32], r[16];
    for (uint c = 0u; c < 32u; ++c) {
        q[c] = nr_f16_to_f32(qkv[base + c]);
        k[c] = nr_f16_to_f32(qkv[base + 32u + c]);
    }
    for (uint c = 0u; c < 16u; ++c) {
        float hs = nr_round_f16(q[c + 16u] * q[c + 16u]);
        r[c] = nr_round_f16(fma(q[c], q[c], hs));
    }
    float q_norm = nr_round_f16(rsqrt(nr_tree_sum16(r)));
    for (uint c = 0u; c < 16u; ++c) {
        float hs = nr_round_f16(k[c + 16u] * k[c + 16u]);
        r[c] = nr_round_f16(fma(k[c], k[c], hs));
    }
    float k_norm = nr_round_f16(rsqrt(nr_tree_sum16(r)));
    float scale = nr_round_f16(scales[head]);
    for (uint c = 0u; c < 32u; ++c) {
        float nq = nr_round_f16(q[c] * q_norm);
        out[base + c] = nr_encode_e4m3(nr_f16_bits(nq * scale));
        out[base + 32u + c] = nr_encode_e4m3(nr_f16_bits(k[c] * k_norm));
        out[base + 64u + c] = nr_encode_e4m3(qkv[base + 64u + c]);
    }
}

kernel void nr_global_normalize(
    constant NrNormParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint id = (tgid.x + tgid.y * 65535u) * 256u + tid;
    if (id >= p.padded_tokens * p.heads) return;
    uint token = id / p.heads;
    uint head = id % p.heads;
    ulong base = ulong(token) * ulong(p.channels) * 3ul + ulong(head) * 96ul;
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);
    if (token >= p.tokens) {
        for (uint c = 0u; c < 96u; ++c) out[base + c] = uchar(0u);
        return;
    }
    device const ushort* qkv = reinterpret_cast<device const ushort*>(p.qkv_va);
    device const float* scales = reinterpret_cast<device const float*>(p.scale_va);
    float q[32], k[32], r[16];
    for (uint c = 0u; c < 32u; ++c) {
        q[c] = nr_f16_to_f32(qkv[base + c]);
        k[c] = nr_f16_to_f32(qkv[base + 32u + c]);
    }
    for (uint c = 0u; c < 16u; ++c) {
        float hs = nr_round_f16(q[c + 16u] * q[c + 16u]);
        float ls = q[c] * q[c];
        r[c] = nr_round_f16(ls + hs);
    }
    float q_norm = nr_round_f16(rsqrt(nr_tree_sum16(r)));
    for (uint c = 0u; c < 16u; ++c) {
        float hs = nr_round_f16(k[c + 16u] * k[c + 16u]);
        float ls = k[c] * k[c];
        r[c] = nr_round_f16(ls + hs);
    }
    float k_norm = nr_round_f16(rsqrt(nr_tree_sum16(r)));
    float learned = nr_round_f16(scales[head]);
    float head_scale = nr_round_f16(sqrt(32.0f));
    for (uint c = 0u; c < 32u; ++c) {
        float nq0 = nr_round_f16(q[c] * q_norm);
        float nq1 = nr_round_f16(nq0 * head_scale);
        out[base + c] = nr_encode_e4m3(nr_f16_bits(nq1 * learned));
        out[base + 32u + c] = nr_encode_e4m3(nr_f16_bits(k[c] * k_norm));
        out[base + 64u + c] = nr_encode_e4m3(qkv[base + 64u + c]);
    }
}

kernel void nr_preprocess_proxy(
    constant NrPreprocessProxyParams& p [[buffer(0)]],
    uint2 id [[thread_position_in_grid]])
{
    if (id.x >= p.full_w || id.y >= p.full_h) return;
    int rx = id.x < p.valid_w ? int(id.x) : 2 * int(p.valid_w) - int(id.x) - 2;
    int ry = id.y < p.valid_h ? int(id.y) : 2 * int(p.valid_h) - int(id.y) - 2;
    uint sx = uint(clamp(rx, 0, int(p.valid_w) - 1));
    uint sy = uint(clamp(ry, 0, int(p.valid_h) - 1));
    uint ix = min(((2u * sx + 1u) * p.src_w) / (2u * p.valid_w), p.src_w - 1u);
    uint iy = min(((2u * sy + 1u) * p.src_h) / (2u * p.valid_h), p.src_h - 1u);
    device const float4* proxy = reinterpret_cast<device const float4*>(p.proxy_va);
    device float* feat = reinterpret_cast<device float*>(p.features_va);
    float4 rgba = proxy[ulong(iy) * ulong(p.src_w) + ulong(ix)];
    float r = nr_round_f16(nr_round_f16(nr_round_f16(rgba.r) - 0.5f) * 0.125f);
    float g = nr_round_f16(nr_round_f16(nr_round_f16(rgba.g) - 0.5f) * 0.125f);
    float b = nr_round_f16(nr_round_f16(nr_round_f16(rgba.b) - 0.5f) * 0.125f);
    float3 noise = nr_gaussian3(id.x, id.y, p.seed);
    ulong base = (ulong(id.y) * ulong(p.full_w) + ulong(id.x)) * 16ul;
    feat[base + 0ul] = noise.x;
    feat[base + 1ul] = noise.y;
    feat[base + 2ul] = noise.z;
    feat[base + 3ul] = 1.0f;
    feat[base + 4ul] = r;
    feat[base + 5ul] = g;
    feat[base + 6ul] = b;
    feat[base + 7ul] = r;
    feat[base + 8ul] = g;
    feat[base + 9ul] = b;
    feat[base + 10ul] = p.style / 128.0f;
    feat[base + 11ul] = nr_round_f16(p.local_tone);
    feat[base + 12ul] = nr_round_f16(p.auto_mask > 0.0f ? 1.0f : p.local_structure);
    feat[base + 13ul] = nr_round_f16(p.auto_mask > 0.0f ? (p.skin_structure < 0.0f ? p.local_structure : p.skin_structure) : -1.0f);
    feat[base + 14ul] = nr_round_f16(p.auto_mask > 0.0f ? p.local_structure : -1.0f);
    feat[base + 15ul] = 0.0f;
}

static inline float nr_read_exposure(texture2d<float, access::read> exp_tex, uint flags) {
    if ((flags & NR_FRAME_HAS_EXPOSURE) == 0u) return 1.0f;
    float e = exp_tex.read(uint2(0u, 0u)).r;
    return (isfinite(e) && e > 1e-6f && e < 1e6f) ? e : 1.0f;
}

static inline bool nr_prev_uv(
    constant NrFrameParams& p,
    texture2d<float, access::read> motion_tex,
    uint2 src_px,
    thread float2& out_uv)
{
    if ((p.flags & NR_FRAME_HISTORY_VALID) == 0u) return false;
    float2 valid = float2(p.valid_w, p.valid_h);
    float2 uv = (float2(src_px) + 0.5f) / valid;
    if ((p.flags & NR_FRAME_HAS_MOTION) == 0u) {
        out_uv = uv;
        return true;
    }
    uint2 mv_size = uint2(p.mv_max_x + 1u, p.mv_max_y + 1u);
    uint2 mv_c = min(uint2(uv * float2(mv_size)), uint2(p.mv_max_x, p.mv_max_y));
    float2 mv_raw = motion_tex.read(mv_c + uint2(p.mv_origin_x, p.mv_origin_y)).xy;
    if (!all(isfinite(mv_raw))) return false;
    float2 prev = uv + (mv_raw * float2(p.mv_uv_scale_x, p.mv_uv_scale_y) - float2(p.mv_jitter_x, p.mv_jitter_y));
    if (any(prev < float2(0.0f)) || any(prev > float2(1.0f))) return false;
    out_uv = prev;
    return true;
}

static inline float3 nr_scene_to_proxy(float3 raw_rgb, float exp_scale, constant NrFrameParams& p) {
    float3 scene = float3(nr_finite_nonneg(raw_rgb.r), nr_finite_nonneg(raw_rgb.g), nr_finite_nonneg(raw_rgb.b));
    if ((p.flags & NR_FRAME_FLOAT_HDR) != 0u) {
        float3 s = scene * exp_scale;
        return float3(nr_proxy_component(s.r, p.paper_white),
                      nr_proxy_component(s.g, p.paper_white),
                      nr_proxy_component(s.b, p.paper_white));
    }
    if ((p.flags & NR_FRAME_LINEAR_LDR) != 0u) {
        return float3(nr_round_f16(nr_srgb_encode(scene.r)),
                      nr_round_f16(nr_srgb_encode(scene.g)),
                      nr_round_f16(nr_srgb_encode(scene.b)));
    }
    return float3(nr_round_f16(clamp(scene.r, 0.0f, 1.0f)),
                  nr_round_f16(clamp(scene.g, 0.0f, 1.0f)),
                  nr_round_f16(clamp(scene.b, 0.0f, 1.0f)));
}

kernel void nr_preprocess_frame(
    constant NrFrameParams& p [[buffer(0)]],
    texture2d<float, access::read> scene_tex [[texture(0)]],
    texture2d<float, access::sample> hist_prev [[texture(1)]],
    texture2d<float, access::read> motion_tex [[texture(2)]],
    texture2d<float, access::read> exp_tex [[texture(3)]],
    uint2 id [[thread_position_in_grid]])
{
    if (id.x >= p.full_w || id.y >= p.full_h) return;
    int rx = id.x < p.valid_w ? int(id.x) : 2 * int(p.valid_w) - int(id.x) - 2;
    int ry = id.y < p.valid_h ? int(id.y) : 2 * int(p.valid_h) - int(id.y) - 2;
    uint2 sp = uint2(uint(clamp(rx, 0, int(p.valid_w) - 1)), uint(clamp(ry, 0, int(p.valid_h) - 1)));
    float exp_scale = nr_read_exposure(exp_tex, p.flags);
    float3 raw = scene_tex.read(sp + uint2(p.src_origin_x, p.src_origin_y)).rgb;
    float3 proxy = nr_scene_to_proxy(raw, exp_scale, p);
    float3 centered = float3(nr_round_f16(nr_round_f16(nr_round_f16(proxy.r) - 0.5f) * 0.125f),
                             nr_round_f16(nr_round_f16(nr_round_f16(proxy.g) - 0.5f) * 0.125f),
                             nr_round_f16(nr_round_f16(nr_round_f16(proxy.b) - 0.5f) * 0.125f));
    float3 hist = centered;
    float2 puv;
    if (nr_prev_uv(p, motion_tex, sp, puv)) {
        float3 h = nr_catmull_rom_5(hist_prev, puv, float2(p.valid_w, p.valid_h));
        hist = float3(nr_round_f16(nr_round_f16(nr_round_f16(h.r) - 0.5f) * 0.125f),
                      nr_round_f16(nr_round_f16(nr_round_f16(h.g) - 0.5f) * 0.125f),
                      nr_round_f16(nr_round_f16(nr_round_f16(h.b) - 0.5f) * 0.125f));
    }
    float3 noise = nr_gaussian3(id.x, id.y, p.seed);
    device float4* feat = reinterpret_cast<device float4*>(p.buf_va);
    ulong base = (ulong(id.y) * ulong(p.full_w) + ulong(id.x)) * 4ul;
    feat[base + 0ul] = float4(noise, 1.0f);
    feat[base + 1ul] = float4(centered, hist.r);
    feat[base + 2ul] = float4(hist.g, hist.b, p.style / 128.0f, nr_round_f16(p.local_tone));
    feat[base + 3ul] = float4(
        nr_round_f16(p.auto_mask > 0.0f ? 1.0f : p.local_structure),
        nr_round_f16(p.auto_mask > 0.0f ? (p.skin_structure < 0.0f ? p.local_structure : p.skin_structure) : -1.0f),
        nr_round_f16(p.auto_mask > 0.0f ? p.local_structure : -1.0f),
        0.0f);
}

static inline float3 nr_row3(float3 a, float3 b, float3 c, float3 v) {
    return float3(dot(a, v), dot(b, v), dot(c, v));
}
static inline float nr_luma(float3 c) { return dot(c, float3(0.212639f, 0.715169f, 0.072192f)); }

static inline float3 nr_to_oklab(float3 c) {
    float3 lms = nr_row3(float3(0.4122214708f, 0.5363325363f, 0.0514459929f),
                         float3(0.2119034982f, 0.6806995451f, 0.1073969566f),
                         float3(0.0883024619f, 0.2817188376f, 0.6299787005f), c);
    lms = sign(lms) * pow(fabs(lms), float3(1.0f / 3.0f));
    return nr_row3(float3(0.2104542553f, 0.7936177850f, -0.0040720468f),
                   float3(1.9779984951f, -2.4285922050f, 0.4505937099f),
                   float3(0.0259040371f, 0.7827717662f, -0.8086757660f), lms);
}

static inline float3 nr_from_oklab(float3 lab) {
    float3 lms = nr_row3(float3(1.0f, 0.3963377774f, 0.2158037573f),
                         float3(1.0f, -0.1055613458f, -0.0638541728f),
                         float3(1.0f, -0.0894841775f, -1.2914855480f), lab);
    lms *= lms * lms;
    return nr_row3(float3(4.0767416621f, -3.3077115913f, 0.2309699292f),
                   float3(-1.2684380046f, 2.6097574011f, -0.3413193965f),
                   float3(-0.0041960863f, -0.7034186147f, 1.7076147010f), lms);
}

static inline float3 nr_clamp_ap1(float3 c) {
    float3 ap1 = max(nr_row3(float3(0.613097f, 0.339523f, 0.047379f),
                             float3(0.070194f, 0.916354f, 0.013452f),
                             float3(0.020616f, 0.109570f, 0.869815f), c), float3(0.0f));
    return nr_row3(float3(1.705051f, -0.621792f, -0.083259f),
                   float3(-0.130256f, 1.140805f, -0.010548f),
                   float3(-0.024003f, -0.128969f, 1.152972f), ap1);
}

static inline float3 nr_upgrade_tonemap(float3 original, float3 proxy, float3 neural) {
    float oy = nr_luma(original);
    float py = nr_luma(proxy);
    float ny = nr_luma(neural);
    if (ny <= 1e-5f) return original;
    float ratio = oy < py ? oy / max(py, 1e-6f) : (ny + max(0.0f, oy - py)) / ny;
    float3 res = nr_to_oklab(neural * ratio);
    float3 cor = nr_to_oklab(neural);
    float rc = length(res.yz);
    float cc = length(cor.yz);
    float sc = (cc == 0.0f) ? 1.0f : (rc / cc);
    return nr_clamp_ap1(nr_from_oklab(float3(res.x, cor.y * sc, cor.z * sc)));
}

static inline float3 nr_rgb_to_hsl(float3 rgb) {
    float hi = max(max(rgb.r, rgb.g), rgb.b);
    float lo = min(min(rgb.r, rgb.g), rgb.b);
    float sum = hi + lo;
    float l = sum * 0.5f;
    float h = 0.0f, s = 0.0f;
    if (hi > lo) {
        float d = hi - lo;
        s = l > 0.5f ? d / ((2.0f - hi) - lo) : d / sum;
        if (hi == rgb.r) h = fma(rgb.g - rgb.b, 1.0f / d, rgb.g < rgb.b ? 6.0f : 0.0f) / 6.0f;
        else if (hi == rgb.g) h = fma(rgb.b - rgb.r, 1.0f / d, 2.0f) / 6.0f;
        else h = fma(rgb.r - rgb.g, 1.0f / d, 4.0f) / 6.0f;
    }
    return float3(h, s, l);
}

static inline float nr_hue_to_rgb(float p, float q, float hue) {
    float h = hue;
    if (h < 0.0f) h += 1.0f;
    if (h > 1.0f) h -= 1.0f;
    if (h < as_type<float>(0x3e2aaaabu)) return fma(h, (q - p) * 6.0f, p);
    if (h < 0.5f) return q;
    if (h < as_type<float>(0x3f2aaaabu)) return fma((as_type<float>(0x3f2aaaabu) - h) * (q - p), 6.0f, p);
    return p;
}

static inline float3 nr_hsl_to_rgb(float3 hsl) {
    if (hsl.y <= 0.0f) return float3(hsl.z);
    float q = hsl.z < 0.5f ? hsl.z * (hsl.y + 1.0f) : fma(-hsl.z, hsl.y, hsl.z + hsl.y);
    float p = (hsl.z + hsl.z) - q;
    return float3(nr_hue_to_rgb(p, q, hsl.x + as_type<float>(0x3eaaaaabu)),
                  nr_hue_to_rgb(p, q, hsl.x),
                  nr_hue_to_rgb(p, q, hsl.x - as_type<float>(0x3eaaaaabu)));
}

static inline float3 nr_apply_style(float3 neural, float style, float tone) {
    float st = clamp(tone, 0.0f, 1.0f);
    float exposure = (style == 1.0f) ? -0.1f * st : 0.0f;
    float contrast = (style == 1.0f) ? -0.25f * st : 0.0f;
    float sat = (style == 1.0f) ? -0.1f * st : -0.15f * st;
    float3 color;
    for (int c = 0; c < 3; ++c) {
        float v = clamp(neural[c], 0.0f, 1.0f);
        float ex = clamp(v * exp2(exposure), 0.0f, 1.0f);
        float sq = ex * ex;
        float cd = fma(sq, 3.0f - (ex + ex), -ex);
        float cv = clamp(fma(contrast, cd, ex), 0.0f, 1.0f);
        color[c] = cv <= 0.0f ? 0.0f : exp2(log2(max(0.0f, exp2(log2(cv)))));
    }
    float3 hsl = nr_rgb_to_hsl(color);
    float3 adj = nr_hsl_to_rgb(float3(hsl.x, clamp(hsl.y * (sat + 1.0f), 0.0f, 1.0f), hsl.z));
    float3 again = nr_rgb_to_hsl(adj);
    float s2 = again.y <= 0.0f ? 0.0f : clamp(exp2(log2(again.y)), 0.0f, 1.0f);
    return clamp(nr_hsl_to_rgb(float3(again.x, s2, again.z)), float3(0.0f), float3(1.0f));
}

// HDR-preserving composite: writes back in the caller's color space (no ACES/display transform).
kernel void nr_composite_frame(
    constant NrFrameParams& p [[buffer(0)]],
    texture2d<float, access::read> scene_tex [[texture(0)]],
    texture2d<float, access::sample> hist_prev [[texture(1)]],
    texture2d<float, access::read> motion_tex [[texture(2)]],
    texture2d<float, access::read> exp_tex [[texture(3)]],
    texture2d<float, access::write> out_tex [[texture(4)]],
    texture2d<float, access::write> hist_next [[texture(5)]],
    uint2 id [[thread_position_in_grid]])
{
    if (id.x >= p.valid_w || id.y >= p.valid_h) return;
    float4 raw = scene_tex.read(id + uint2(p.src_origin_x, p.src_origin_y));
    float exp_scale = nr_read_exposure(exp_tex, p.flags);
    float paper = max(p.paper_white, 0.05f);
    float3 proxy_code = nr_scene_to_proxy(raw.rgb, exp_scale, p);
    device const float* head = reinterpret_cast<device const float*>(p.buf_va);
    ulong fo = (ulong(id.y) * ulong(p.full_w) + ulong(id.x)) * 4ul;
    float3 h = float3(head[fo], head[fo + 1ul], head[fo + 2ul]);
    h = select(float3(0.0f), h, isfinite(h));
    float3 neural = clamp(fma(h, float3(0.03125f), fma(proxy_code, float3(0.125f), float3(-0.0625f))) * 8.0f + 0.5f, 0.0f, 1.0f);
    float2 puv;
    if (nr_prev_uv(p, motion_tex, id, puv)) {
        float logit = isfinite(head[fo + 3ul]) ? head[fo + 3ul] : -20.0f;
        float w = clamp((1.0f / (1.0f + exp2(logit * as_type<float>(0xbfb8aa3bu)))) * clamp(p.blend_scale, 0.0f, 1.0f), 0.0f, 1.0f);
        float3 hist = nr_catmull_rom_5(hist_prev, puv, float2(p.valid_w, p.valid_h));
        neural = fma(float3(w), hist - neural, neural);
    }
    float3 history = float3(nr_truncate_half(neural.r), nr_truncate_half(neural.g), nr_truncate_half(neural.b));
    hist_next.write(float4(history, 1.0f), id);

    float3 styled = (p.style != 0.0f) ? nr_apply_style(history, p.style, p.local_tone) : history;
    float3 published = history;
    if (p.style != 0.0f || p.intensity != 1.0f) {
        for (int c = 0; c < 3; ++c) {
            published[c] = nr_truncate_half(clamp(fma(p.intensity, styled[c] - proxy_code[c], proxy_code[c]), 0.0f, 1.0f));
        }
    }

    float3 out_rgb;
    if ((p.flags & NR_FRAME_FLOAT_HDR) != 0u) {
        float3 scene = float3(nr_finite_nonneg(raw.r), nr_finite_nonneg(raw.g), nr_finite_nonneg(raw.b));
        float3 orig = (scene * exp_scale) / paper;
        float3 proxy_lin = float3(nr_srgb_decode(proxy_code.r), nr_srgb_decode(proxy_code.g), nr_srgb_decode(proxy_code.b));
        float3 neural_lin = float3(nr_srgb_decode(published.r), nr_srgb_decode(published.g), nr_srgb_decode(published.b));
        float3 upgraded = nr_upgrade_tonemap(orig, proxy_lin, neural_lin);
        float oy = nr_luma(orig);
        float uy = nr_luma(upgraded);
        float ratio = (oy == 0.0f) ? 1.0f : clamp(uy / oy, 0.0f, 4.0f);
        float3 luma_only = orig * ratio;
        float3 res = (luma_only + (upgraded - luma_only) * p.color_strength) * paper;
        out_rgb = res / exp_scale;
    } else if ((p.flags & NR_FRAME_LINEAR_LDR) != 0u) {
        out_rgb = float3(nr_srgb_decode(published.r), nr_srgb_decode(published.g), nr_srgb_decode(published.b));
    } else {
        out_rgb = published;
    }
    out_tex.write(float4(out_rgb, raw.a), id + uint2(p.out_origin_x, p.out_origin_y));
}

// ---- Scalar self-test entry points (mirror OpenDLSS-NR numerics.bin cases) ----

kernel void nr_selftest_f16_bits(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    float v = as_type<float>(reinterpret_cast<device const uint*>(p.in_va)[id]);
    reinterpret_cast<device ushort*>(p.out_va)[id] = ushort(nr_f16_bits(v));
}
kernel void nr_selftest_e4m3_encode(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    reinterpret_cast<device uchar*>(p.out_va)[id] = nr_encode_e4m3(id);
}
kernel void nr_selftest_e4m3_decode(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    reinterpret_cast<device uint*>(p.out_va)[id] = as_type<uint>(nr_decode_e4m3(id));
}
kernel void nr_selftest_silu(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    reinterpret_cast<device ushort*>(p.out_va)[id] = ushort(nr_f16_bits(nr_silu_f32(nr_f16_to_f32(id))));
}
kernel void nr_selftest_exp_weight(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    reinterpret_cast<device ushort*>(p.out_va)[id] = nr_exp_weight_bits(nr_f16_to_f32(id));
}
kernel void nr_selftest_vit_exp_weight(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    reinterpret_cast<device ushort*>(p.out_va)[id] = nr_vit_exp_weight_bits(nr_f16_to_f32(id));
}
kernel void nr_selftest_fdpa_fp8(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    device const uint* src = reinterpret_cast<device const uint*>(p.in_va) + id * 33u;
    float a[16], b[16];
    for (uint i = 0u; i < 16u; ++i) {
        a[i] = as_type<float>(src[i]);
        b[i] = as_type<float>(src[16u + i]);
    }
    float acc = as_type<float>(src[32u]);
    reinterpret_cast<device ushort*>(p.out_va)[id] = ushort(nr_f16_bits(nr_ada_fp8_fdpa16(a, b, acc)));
}
kernel void nr_selftest_fdpa_f16(constant NrSelftestParams& p [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    device const uint* src = reinterpret_cast<device const uint*>(p.in_va) + id * 17u;
    float a[8], b[8];
    for (uint i = 0u; i < 8u; ++i) {
        a[i] = as_type<float>(src[i]);
        b[i] = as_type<float>(src[8u + i]);
    }
    float acc = as_type<float>(src[16u]);
    reinterpret_cast<device ushort*>(p.out_va)[id] = ushort(nr_f16_bits(nr_ada_f16_fdpa8(a, b, acc)));
}
