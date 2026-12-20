// GPU-compute Temporal Anti-Aliasing & Upsampling (TAAU) utility kernels.
//
// Two-pass Metal 4 pipeline sharing a single compute encoder:
//   1. `port_taau_resolve_{f,d}`: 3x3 depth-dilated closest-fragment motion
//      vector selection, unjittered Blackman-Harris/Gaussian current sample
//      reconstruction, perceptual log2(1 + luma) HDR compression, 3x3 YCoCg
//      variance-clipped ray-to-AABB history clamping, 5-tap Catmull-Rom
//      bicubic reprojection, reactive/reset/disocclusion blend modulation.
//   2. `port_taau_rcas`: gentle contrast-adaptive 4-neighbor sharpening in
//      log-luminance space (anti-ringing) followed by inverse log-luminance
//      conversion directly into the output texture (safe even when output
//      aliases color in place, because pass 1 writes a private history buffer).
//
// Coordinate conventions match `MTLFXTemporalScaler` and FidelityFX FSR 3:
//   - `hr_uv = (gid + 0.5) / out_size`
//   - `lr_pos = hr_uv * render_size + jitter` (unjittered ref -> jittered input)
//   - `prev_uv = hr_uv + mv * mv_uv_scale - mv_jitter_cancel`
//   - `depth_reversed != 0` means larger depth is closer (1 = near, 0 = far).

struct TaauParams {
    uint2 render_size;
    uint2 out_size;
    uint2 color_origin;
    uint2 depth_origin;
    uint2 motion_origin;
    uint2 reactive_origin;
    uint2 out_origin;
    uint2 mv_max;
    float2 inv_render_size;
    float2 inv_out_size;
    float2 jitter;
    float2 mv_uv_scale;
    float2 mv_jitter_cancel;
    float pre_exp_ratio;
    float sharpness;
    float scale_avg;
    uint flags; // bit 0: reset, bit 1: depth_reversed, bit 2: has_reactive, bit 3: has_exposure, bit 4: out_res_mv
};

constant uint PORT_TAAU_FLAG_RESET        = 1u << 0;
constant uint PORT_TAAU_FLAG_DEPTH_REV    = 1u << 1;
constant uint PORT_TAAU_FLAG_HAS_REACTIVE = 1u << 2;
constant uint PORT_TAAU_FLAG_HAS_EXPOSURE = 1u << 3;
constant uint PORT_TAAU_FLAG_OUT_RES_MV   = 1u << 4;

inline half port_taau_luma(half3 rgb) {
    return dot(rgb, half3(0.2126h, 0.7152h, 0.0722h));
}

inline float3 port_taau_sanitize(float3 c) {
    return clamp(select(float3(0.0f), c, isfinite(c)), float3(0.0f), float3(60000.0f));
}

// Perceptual log-peak compression preserving exact RGB hue across the full HDR
// range (0..60000) without RGBA16Float mantissa collapse near 1.0 or per-channel
// clipping on saturated primaries (e.g. [5000, 0, 0]).
inline float3 port_taau_lin_to_log(float3 c) {
    float m = max(max(c.r, c.g), max(c.b, 0.0f));
    float s = (m < 1e-4f) ? 1.44269504f : (log2(1.0f + m) / m);
    return c * s;
}

inline float3 port_taau_log_to_lin(float3 t) {
    float3 tp = max(t, float3(0.0f));
    float m = clamp(max(max(tp.r, tp.g), tp.b), 0.0f, 15.872f);
    float s = (m < 1e-4f) ? 0.69314718f : ((exp2(m) - 1.0f) / m);
    return clamp(tp * s, float3(0.0f), float3(60000.0f));
}

inline float3 port_taau_rgb_to_ycocg(float3 c) {
    float co = c.r - c.b;
    float t  = c.b + co * 0.5f;
    float cg = c.g - t;
    float y  = t + cg * 0.5f;
    return float3(y, co, cg);
}

inline half3 port_taau_lin_to_log_h(half3 c) {
    half3 cc = clamp(select(half3(0.0h), c, isfinite(c)), half3(0.0h), half3(60000.0h));
    half m = max(max(cc.r, cc.g), cc.b);
    return cc * ((m < 1e-3h) ? 1.442695h : (log2(1.0h + m) / m));
}

inline half3 port_taau_log_to_lin_h(half3 t) {
    half3 tp = max(t, half3(0.0h));
    half m = clamp(max(max(tp.r, tp.g), tp.b), 0.0h, 15.87h);
    return clamp(tp * ((m < 1e-3h) ? 0.693147h : ((exp2(m) - 1.0h) / m)), half3(0.0h), half3(60000.0h));
}

inline half3 port_taau_rgb_to_ycocg_h(half3 c) {
    half co = c.r - c.b;
    half t  = c.b + co * 0.5h;
    half cg = c.g - t;
    return half3(t + cg * 0.5h, co, cg);
}

inline half3 port_taau_ycocg_to_rgb_h(half3 c) {
    half t = c.x - c.z * 0.5h;
    half b = t - c.y * 0.5h;
    return half3(b + c.y, c.z + t, b);
}

inline half3 port_taau_clip_aabb_h(half3 mn, half3 mx, half3 hist, thread half& clip_t) {
    half3 center = 0.5h * (mx + mn);
    half3 extents = max(0.5h * (mx - mn), half3(1e-4h));
    half3 offset = hist - center;
    half3 v = abs(offset / extents);
    half ma = max(v.x, max(v.y, v.z));
    if (ma > 1.0h) {
        clip_t = 1.0h - (1.0h / ma);
        return center + offset / ma;
    }
    clip_t = 0.0h;
    return hist;
}

inline half4 port_taau_catmull_rom_5(
    texture2d<half, access::sample> tex,
    float2 uv,
    float2 tex_size,
    float2 inv_size
) {
    constexpr sampler s(coord::normalized, address::clamp_to_edge, filter::linear);
    float2 sp = uv * tex_size;
    float2 tc1 = floor(sp - 0.5f) + 0.5f;
    float2 f = sp - tc1;
    float2 f2 = f * f;
    float2 f3 = f2 * f;
    float2 w0 = f2 - 0.5f * (f3 + f);
    float2 w1 = 1.5f * f3 - 2.5f * f2 + 1.0f;
    float2 w3 = 0.5f * (f3 - f2);
    float2 w2 = 1.0f - w0 - w1 - w3;
    float2 w12 = w1 + w2;
    float2 tc0 = (tc1 - 1.0f) * inv_size;
    float2 tc3 = (tc1 + 2.0f) * inv_size;
    float2 tc12 = (tc1 + w2 / max(w12, float2(1e-5f))) * inv_size;

    half k0 = half(w12.x * w0.y);
    half k1 = half(w0.x * w12.y);
    half k2 = half(w12.x * w12.y);
    half k3 = half(w3.x * w12.y);
    half k4 = half(w12.x * w3.y);
    half4 c = tex.sample(s, float2(tc12.x, tc0.y)) * k0
            + tex.sample(s, float2(tc0.x, tc12.y)) * k1
            + tex.sample(s, float2(tc12.x, tc12.y)) * k2
            + tex.sample(s, float2(tc3.x, tc12.y)) * k3
            + tex.sample(s, float2(tc12.x, tc3.y)) * k4;
    return c * half(1.0f / max(float(k0 + k1 + k2 + k3 + k4), 1e-5f));
}

inline float port_taau_read_exposure(texture2d<float, access::read> exposure, uint flags) {
    if ((flags & PORT_TAAU_FLAG_HAS_EXPOSURE) == 0u) {
        return 1.0f;
    }
    float e = exposure.read(uint2(0u, 0u)).r;
    return (isfinite(e) && e > 1e-4f) ? clamp(e, 1e-4f, 1e4f) : 1.0f;
}

inline void port_taau_finish(
    uint2 gid,
    int2 best_p,
    int2 base_p,
    float2 hr_uv,
    half center_dist,
    half3 cur_yc,
    half3 mu,
    half3 var,
    half3 min_c,
    half3 max_c,
    texture2d<float, access::read> motion,
    texture2d<half, access::sample> hist_prev,
    texture2d<half, access::write> hist_next,
    texture2d<half, access::read> reactive_tex,
    constant TaauParams& p
) {
    bool reset = (p.flags & PORT_TAAU_FLAG_RESET) != 0u;
    if (reset) {
        half3 cur_log = max(port_taau_ycocg_to_rgb_h(cur_yc), half3(0.0h));
        hist_next.write(half4(cur_log, 1.0h), gid);
        return;
    }

    uint2 mv_coord;
    if ((p.flags & PORT_TAAU_FLAG_OUT_RES_MV) != 0u) {
        float2 hr_pos = ((float2(best_p) + 0.5f - p.jitter) * p.inv_render_size) * float2(p.out_size) - 0.5f;
        int2 ip = clamp(int2(rint(hr_pos)), int2(0), int2(p.mv_max));
        mv_coord = uint2(ip) + p.motion_origin;
    } else {
        mv_coord = uint2(clamp(best_p, int2(0), int2(p.mv_max))) + p.motion_origin;
    }
    float2 mv_raw = motion.read(mv_coord).xy;
    bool mv_ok = all(isfinite(mv_raw));
    float2 mv_uv = mv_ok ? (mv_raw * p.mv_uv_scale - p.mv_jitter_cancel) : float2(0.0f);
    float2 prev_uv = hr_uv + mv_uv;
    bool in_bounds = mv_ok && all(prev_uv >= float2(0.0f)) && all(prev_uv <= float2(1.0f));

    if (!in_bounds) {
        half3 cur_log = max(port_taau_ycocg_to_rgb_h(cur_yc), half3(0.0h));
        hist_next.write(half4(cur_log, 1.0h), gid);
        return;
    }

    half reactive = 0.0h;
    if ((p.flags & PORT_TAAU_FLAG_HAS_REACTIVE) != 0u) {
        half r0 = reactive_tex.read(uint2(base_p) + p.reactive_origin).r;
        half r1 = reactive_tex.read(uint2(best_p) + p.reactive_origin).r;
        r0 = isfinite(r0) ? r0 : 0.0h;
        r1 = isfinite(r1) ? r1 : 0.0h;
        reactive = clamp(max(r0, r1), 0.0h, 1.0h);
    }

    half4 h4 = port_taau_catmull_rom_5(hist_prev, prev_uv, float2(p.out_size), p.inv_out_size);
    half3 h_log = clamp(select(half3(0.0h), h4.rgb, isfinite(h4.rgb)), half3(0.0h), half3(15.87h));
    if (abs(p.pre_exp_ratio - 1.0f) > 1e-5f) {
        h_log = half3(port_taau_lin_to_log(port_taau_log_to_lin(float3(h_log)) * p.pre_exp_ratio));
    }
    half prev_conf = isfinite(h4.a) ? clamp(h4.a, 1.0h, 16.0h) : 1.0h;

    // Velocity- and reactivity-adaptive YCoCg variance clipping.
    half3 sigma = sqrt(max(var, half3(0.0h)));
    half speed_px = half(length(mv_uv * float2(p.out_size)));
    half gamma = mix(1.25h, 0.75h, clamp(speed_px * 0.12h, 0.0h, 1.0h));
    gamma *= (1.0h - 0.65h * reactive);
    half3 aabb_min = max(min_c, mu - gamma * sigma);
    half3 aabb_max = min(max_c, mu + gamma * sigma);
    // Keep current sample strictly inside the clipping box on degenerate flat pixels.
    aabb_min = min(aabb_min, cur_yc);
    aabb_max = max(aabb_max, cur_yc);

    half clip_t = 0.0h;
    half3 h_yc = port_taau_clip_aabb_h(aabb_min, aabb_max, port_taau_rgb_to_ycocg_h(h_log), clip_t);

    // Base accumulation rate scaled to Halton phase count (~12 at 1.0x, ~14 at 1.35x).
    half alpha = clamp(0.10h / max(half(p.scale_avg), 1.0h), 0.045h, 0.09h);
    if (p.scale_avg > 1.02f) {
        // Favor samples landing close to this output pixel's center during upscaling.
        alpha *= clamp(1.30h - center_dist, 0.45h, 1.30h);
    }
    alpha = max(alpha, max(0.14h * clip_t, reactive * 0.85h));

    half conf = min(prev_conf * (1.0h - 0.5h * clip_t) * (1.0h - 0.85h * reactive) + 1.0h, 16.0h);
    alpha = clamp(max(alpha, 1.0h / max(conf, 1.0h)), 0.03h, 1.0h);

    half3 out_log = max(port_taau_ycocg_to_rgb_h(mix(h_yc, cur_yc, alpha)), half3(0.0h));
    hist_next.write(half4(out_log, conf), gid);
}

// Cooperatively cache the threadgroup's clamped input neighborhood (at most 19x19
// since render_size <= out_size, allowing 1 ULP rounding slack) so each input texel
// is read and converted to log-peak YCoCg once instead of 9x per output pixel.
#define PORT_TAAU_RESOLVE_BODY(DEPTH_READ)                                                        \
    threadgroup half3 tg_yc[19][19];                                                              \
    threadgroup float tg_depth[19][19];                                                           \
    bool has_exp = (p.flags & PORT_TAAU_FLAG_HAS_EXPOSURE) != 0u;                                 \
    float exp_scale = port_taau_read_exposure(exposure, p.flags);                                 \
    float2 render_f = float2(p.render_size);                                                      \
    int2 lr_max = int2(p.render_size) - int2(1);                                                  \
    int2 b0 = clamp(int2(floor(((float2(tgid * 16u) + 0.5f) * p.inv_out_size) * render_f + p.jitter)), int2(0), lr_max); \
    int2 b1 = clamp(int2(floor(((float2(tgid * 16u + 15u) + 0.5f) * p.inv_out_size) * render_f + p.jitter)), int2(0), lr_max); \
    int2 t_min = clamp(b0 - int2(1), int2(0), lr_max);                                            \
    int2 t_max = min(clamp(b1 + int2(1), int2(0), lr_max), t_min + int2(18));                     \
    uint tile_w = uint(t_max.x - t_min.x + 1);                                                    \
    uint tile_count = tile_w * uint(t_max.y - t_min.y + 1);                                       \
    float d_sign = ((p.flags & PORT_TAAU_FLAG_DEPTH_REV) != 0u) ? 1.0f : -1.0f;                   \
    for (uint k = tindex; k < tile_count; k += 256u) {                                            \
        uint ty = k / tile_w;                                                                     \
        uint tx = k - ty * tile_w;                                                                \
        uint2 sp = uint2(t_min + int2(int(tx), int(ty)));                                         \
        half3 c_raw = color.read(sp + p.color_origin).rgb;                                        \
        if (has_exp) {                                                                            \
            float3 c_lin = port_taau_sanitize(float3(c_raw));                                     \
            tg_yc[ty][tx] = half3(port_taau_rgb_to_ycocg(port_taau_lin_to_log(c_lin * exp_scale))); \
        } else {                                                                                  \
            tg_yc[ty][tx] = port_taau_rgb_to_ycocg_h(port_taau_lin_to_log_h(c_raw));              \
        }                                                                                         \
        uint2 dcoord = sp + p.depth_origin;                                                       \
        float dv = DEPTH_READ;                                                                    \
        tg_depth[ty][tx] = isfinite(dv) ? (dv * d_sign) : -1e30f;                                 \
    }                                                                                             \
    threadgroup_barrier(mem_flags::mem_threadgroup);                                              \
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;                                   \
    float2 hr_uv = (float2(gid) + 0.5f) * p.inv_out_size;                                         \
    float2 lr_pos = hr_uv * render_f + p.jitter;                                                  \
    int2 base_p = clamp(int2(floor(lr_pos)), int2(0), lr_max);                                    \
    half center_dist = half(length((float2(base_p) + 0.5f) - lr_pos));                            \
    float best_d = -1e30f;                                                                        \
    int2 best_p = base_p;                                                                         \
    half k_sharp_log2 = ((p.scale_avg > 1.02f) ? -2.6h : -2.9h) * 1.442695h;                      \
    int sx[3], sy[3], lx[3], ly[3];                                                               \
    half wx[3], wy[3];                                                                            \
    _Pragma("unroll")                                                                             \
    for (int i = 0; i < 3; ++i) {                                                                 \
        sx[i] = clamp(base_p.x + i - 1, t_min.x, t_max.x);                                        \
        sy[i] = clamp(base_p.y + i - 1, t_min.y, t_max.y);                                        \
        lx[i] = sx[i] - t_min.x;                                                                  \
        ly[i] = sy[i] - t_min.y;                                                                  \
        half dx = half((float(sx[i]) + 0.5f) - lr_pos.x);                                         \
        half dy = half((float(sy[i]) + 0.5f) - lr_pos.y);                                         \
        wx[i] = exp2(k_sharp_log2 * dx * dx);                                                     \
        wy[i] = exp2(k_sharp_log2 * dy * dy);                                                     \
    }                                                                                             \
    half3 c0 = tg_yc[ly[1]][lx[1]];                                                               \
    half3 m1_d = half3(0.0h);                                                                     \
    half3 m2_d = half3(0.0h);                                                                     \
    half3 min_c = c0;                                                                             \
    half3 max_c = c0;                                                                             \
    half3 cur_sum = half3(0.0h);                                                                  \
    half w_sum = 0.0h;                                                                            \
    _Pragma("unroll")                                                                             \
    for (int j = 0; j < 3; ++j) {                                                                 \
        int row = ly[j];                                                                          \
        half wj = wy[j];                                                                          \
        _Pragma("unroll")                                                                         \
        for (int i = 0; i < 3; ++i) {                                                             \
            int col = lx[i];                                                                      \
            half3 cy = tg_yc[row][col];                                                           \
            half3 cd = cy - c0;                                                                   \
            m1_d += cd;                                                                           \
            m2_d = fma(cd, cd, m2_d);                                                             \
            min_c = min(min_c, cy);                                                               \
            max_c = max(max_c, cy);                                                               \
            half w = wx[i] * wj;                                                                  \
            cur_sum = fma(cy, w, cur_sum);                                                        \
            w_sum += w;                                                                           \
            float dv = tg_depth[row][col];                                                        \
            if (dv > best_d) {                                                                    \
                best_d = dv;                                                                      \
                best_p = int2(sx[i], sy[j]);                                                      \
            }                                                                                     \
        }                                                                                         \
    }                                                                                             \
    half3 mean_d = m1_d * (1.0h / 9.0h);                                                          \
    half3 mu = c0 + mean_d;                                                                       \
    half3 var = m2_d * (1.0h / 9.0h) - mean_d * mean_d;                                           \
    half3 cur_yc = cur_sum / max(w_sum, 1e-4h);                                                   \
    port_taau_finish(                                                                             \
        gid, best_p, base_p, hr_uv, center_dist, cur_yc, mu, var, min_c, max_c,                   \
        motion, hist_prev, hist_next, reactive_tex, p                                             \
    );

kernel void port_taau_resolve_f(
    texture2d<half, access::read> color         [[texture(0)]],
    texture2d<float, access::read> depth        [[texture(1)]],
    texture2d<float, access::read> motion       [[texture(2)]],
    texture2d<half, access::sample> hist_prev   [[texture(3)]],
    texture2d<half, access::write> hist_next    [[texture(4)]],
    texture2d<half, access::read> reactive_tex  [[texture(5)]],
    texture2d<float, access::read> exposure     [[texture(6)]],
    constant TaauParams& p                      [[buffer(0)]],
    uint2 gid                                   [[thread_position_in_grid]],
    uint2 tgid                                  [[threadgroup_position_in_grid]],
    uint tindex                                 [[thread_index_in_threadgroup]]
) {
    PORT_TAAU_RESOLVE_BODY(depth.read(dcoord).r)
}

kernel void port_taau_resolve_d(
    texture2d<half, access::read> color         [[texture(0)]],
    depth2d<float, access::read> depth          [[texture(1)]],
    texture2d<float, access::read> motion       [[texture(2)]],
    texture2d<half, access::sample> hist_prev   [[texture(3)]],
    texture2d<half, access::write> hist_next    [[texture(4)]],
    texture2d<half, access::read> reactive_tex  [[texture(5)]],
    texture2d<float, access::read> exposure     [[texture(6)]],
    constant TaauParams& p                      [[buffer(0)]],
    uint2 gid                                   [[thread_position_in_grid]],
    uint2 tgid                                  [[threadgroup_position_in_grid]],
    uint tindex                                 [[thread_index_in_threadgroup]]
) {
    PORT_TAAU_RESOLVE_BODY(depth.read(dcoord))
}

#undef PORT_TAAU_RESOLVE_BODY

kernel void port_taau_rcas(
    texture2d<half, access::read> hist      [[texture(0)]],
    texture2d<half, access::write> output   [[texture(1)]],
    texture2d<float, access::read> exposure [[texture(2)]],
    constant TaauParams& p                  [[buffer(0)]],
    uint2 gid                               [[thread_position_in_grid]]
) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;
    half3 e = hist.read(gid).rgb;
    half3 res_log = e;
    if (p.sharpness > 0.0f) {
        int2 g = int2(gid);
        int2 h_max = int2(p.out_size) - int2(1);
        half3 b = hist.read(uint2(g.x, max(g.y - 1, 0))).rgb;
        half3 d = hist.read(uint2(max(g.x - 1, 0), g.y)).rgb;
        half3 f = hist.read(uint2(min(g.x + 1, h_max.x), g.y)).rgb;
        half3 h = hist.read(uint2(g.x, min(g.y + 1, h_max.y))).rgb;
        half bl = port_taau_luma(b), dl = port_taau_luma(d), el = port_taau_luma(e);
        half fl = port_taau_luma(f), hl = port_taau_luma(h);
        half mn = min(min(bl, dl), min(fl, hl));
        half mx = max(max(bl, dl), max(fl, hl));
        half range = max(mx, el) - min(mn, el);
        half nz = clamp(abs(0.25h * (bl + dl + fl + hl) - el) / max(range, 1e-4h), 0.0h, 1.0h);
        half gain = half(p.sharpness) * (1.0h - 0.5h * nz);
        half lobe = -clamp(gain * clamp(range / max(max(mx, el) + 0.25h, 0.25h), 0.0h, 1.0h), 0.0h, 0.16h);
        half3 sharp = (lobe * (b + d + f + h) + e) / (4.0h * lobe + 1.0h);
        half3 min_rgb = min(min(min(b, d), min(f, h)), e);
        half3 max_rgb = max(max(max(b, d), max(f, h)), e);
        res_log = clamp(sharp, min_rgb * 0.96h, max_rgb * 1.04h);
    }
    if ((p.flags & PORT_TAAU_FLAG_HAS_EXPOSURE) != 0u) {
        float exp_scale = port_taau_read_exposure(exposure, p.flags);
        float3 out_lin = port_taau_log_to_lin(float3(res_log)) / exp_scale;
        out_lin = clamp(select(float3(0.0f), out_lin, isfinite(out_lin)), float3(0.0f), float3(60000.0f));
        output.write(half4(half3(out_lin), 1.0h), gid + p.out_origin);
    } else {
        output.write(half4(port_taau_log_to_lin_h(res_log), 1.0h), gid + p.out_origin);
    }
}
