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

inline float port_taau_luma(float3 rgb) {
    return dot(rgb, float3(0.2126f, 0.7152f, 0.0722f));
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

inline float3 port_taau_ycocg_to_rgb(float3 c) {
    float t = c.x - c.z * 0.5f;
    float g = c.z + t;
    float b = t - c.y * 0.5f;
    float r = b + c.y;
    return float3(r, g, b);
}

inline float3 port_taau_clip_aabb(float3 mn, float3 mx, float3 hist, thread float& clip_t) {
    float3 center = 0.5f * (mx + mn);
    float3 extents = max(0.5f * (mx - mn), float3(1e-5f));
    float3 offset = hist - center;
    float3 v = abs(offset / extents);
    float ma = max(v.x, max(v.y, v.z));
    if (ma > 1.0f) {
        clip_t = 1.0f - (1.0f / ma);
        return center + offset / ma;
    }
    clip_t = 0.0f;
    return hist;
}

inline float4 port_taau_catmull_rom_5(
    texture2d<float, access::sample> tex,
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

    float k0 = w12.x * w0.y;
    float k1 = w0.x * w12.y;
    float k2 = w12.x * w12.y;
    float k3 = w3.x * w12.y;
    float k4 = w12.x * w3.y;
    float4 c = tex.sample(s, float2(tc12.x, tc0.y)) * k0
             + tex.sample(s, float2(tc0.x, tc12.y)) * k1
             + tex.sample(s, float2(tc12.x, tc12.y)) * k2
             + tex.sample(s, float2(tc3.x, tc12.y)) * k3
             + tex.sample(s, float2(tc12.x, tc3.y)) * k4;
    return c / max(k0 + k1 + k2 + k3 + k4, 1e-5f);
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
    float center_dist,
    float3 cur_yc,
    float3 m1,
    float3 m2,
    float3 min_c,
    float3 max_c,
    texture2d<float, access::read> motion,
    texture2d<float, access::sample> hist_prev,
    texture2d<float, access::write> hist_next,
    texture2d<float, access::read> reactive_tex,
    constant TaauParams& p
) {
    bool reset = (p.flags & PORT_TAAU_FLAG_RESET) != 0u;
    if (reset) {
        float3 cur_log = max(port_taau_ycocg_to_rgb(cur_yc), float3(0.0f));
        hist_next.write(float4(cur_log, 1.0f), gid);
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
        float3 cur_log = max(port_taau_ycocg_to_rgb(cur_yc), float3(0.0f));
        hist_next.write(float4(cur_log, 1.0f), gid);
        return;
    }

    float reactive = 0.0f;
    if ((p.flags & PORT_TAAU_FLAG_HAS_REACTIVE) != 0u) {
        float r0 = reactive_tex.read(uint2(base_p) + p.reactive_origin).r;
        float r1 = reactive_tex.read(uint2(best_p) + p.reactive_origin).r;
        r0 = isfinite(r0) ? r0 : 0.0f;
        r1 = isfinite(r1) ? r1 : 0.0f;
        reactive = clamp(max(r0, r1), 0.0f, 1.0f);
    }

    float4 h4 = port_taau_catmull_rom_5(hist_prev, prev_uv, float2(p.out_size), p.inv_out_size);
    float3 h_log = select(float3(0.0f), h4.rgb, isfinite(h4.rgb));
    h_log = clamp(h_log, float3(0.0f), float3(15.87f));
    if (abs(p.pre_exp_ratio - 1.0f) > 1e-5f) {
        h_log = port_taau_lin_to_log(port_taau_log_to_lin(h_log) * p.pre_exp_ratio);
    }
    float prev_conf = isfinite(h4.a) ? clamp(h4.a, 1.0f, 16.0f) : 1.0f;

    // Velocity- and reactivity-adaptive YCoCg variance clipping.
    float3 mu = m1 * (1.0f / 9.0f);
    float3 sigma = sqrt(max(m2 * (1.0f / 9.0f) - mu * mu, float3(0.0f)));
    float speed_px = length(mv_uv * float2(p.out_size));
    float gamma = mix(1.25f, 0.75f, clamp(speed_px * 0.12f, 0.0f, 1.0f));
    gamma *= (1.0f - 0.65f * reactive);
    float3 aabb_min = max(min_c, mu - gamma * sigma);
    float3 aabb_max = min(max_c, mu + gamma * sigma);
    // Keep current sample strictly inside the clipping box on degenerate flat pixels.
    aabb_min = min(aabb_min, cur_yc);
    aabb_max = max(aabb_max, cur_yc);

    float clip_t = 0.0f;
    float3 h_yc = port_taau_clip_aabb(aabb_min, aabb_max, port_taau_rgb_to_ycocg(h_log), clip_t);

    // Base accumulation rate scaled to Halton phase count (~12 at 1.0x, ~14 at 1.35x).
    float alpha = clamp(0.10f / max(p.scale_avg, 1.0f), 0.045f, 0.09f);
    if (p.scale_avg > 1.02f) {
        // Favor samples landing close to this output pixel's center during upscaling.
        alpha *= clamp(1.30f - center_dist * 1.0f, 0.45f, 1.30f);
    }
    alpha = max(alpha, 0.14f * clip_t);
    alpha = max(alpha, reactive * 0.85f);

    float conf = min(prev_conf * (1.0f - 0.5f * clip_t) * (1.0f - 0.85f * reactive) + 1.0f, 16.0f);
    alpha = clamp(max(alpha, 1.0f / max(conf, 1.0f)), 0.03f, 1.0f);

    float3 out_log = max(port_taau_ycocg_to_rgb(mix(h_yc, cur_yc, alpha)), float3(0.0f));
    hist_next.write(float4(out_log, conf), gid);
}

#define PORT_TAAU_RESOLVE_BODY(DEPTH_READ)                                                        \
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;                                   \
    float exp_scale = port_taau_read_exposure(exposure, p.flags);                                 \
    float2 hr_uv = (float2(gid) + 0.5f) * p.inv_out_size;                                         \
    float2 lr_pos = hr_uv * float2(p.render_size) + p.jitter;                                     \
    int2 lr_max = int2(p.render_size) - int2(1);                                                  \
    int2 base_p = clamp(int2(floor(lr_pos)), int2(0), lr_max);                                    \
    float center_dist = length((float2(base_p) + 0.5f) - lr_pos);                                 \
    bool depth_rev = (p.flags & PORT_TAAU_FLAG_DEPTH_REV) != 0u;                                  \
    float best_d = depth_rev ? -1e30f : 1e30f;                                                    \
    int2 best_p = base_p;                                                                         \
    float3 m1 = float3(0.0f);                                                                     \
    float3 m2 = float3(0.0f);                                                                     \
    float3 min_c = float3(1e30f);                                                                 \
    float3 max_c = float3(-1e30f);                                                                \
    float3 cur_sum = float3(0.0f);                                                                \
    float w_sum = 0.0f;                                                                           \
    float k_sharp = (p.scale_avg > 1.02f) ? -2.6f : -2.9f;                                        \
    for (int dy = -1; dy <= 1; ++dy) {                                                            \
        for (int dx = -1; dx <= 1; ++dx) {                                                        \
            int2 sp = clamp(base_p + int2(dx, dy), int2(0), lr_max);                              \
            float3 c_lin = port_taau_sanitize(color.read(uint2(sp) + p.color_origin).rgb);        \
            float3 cy = port_taau_rgb_to_ycocg(port_taau_lin_to_log(c_lin * exp_scale));          \
            m1 += cy;                                                                             \
            m2 += cy * cy;                                                                        \
            min_c = min(min_c, cy);                                                               \
            max_c = max(max_c, cy);                                                               \
            float2 dpos = (float2(sp) + 0.5f) - lr_pos;                                           \
            float w = exp2(k_sharp * dot(dpos, dpos) * 1.44269504f);                              \
            cur_sum += cy * w;                                                                    \
            w_sum += w;                                                                           \
            uint2 dcoord = uint2(sp) + p.depth_origin;                                            \
            float dv = DEPTH_READ;                                                                \
            if (isfinite(dv) && (depth_rev ? (dv > best_d) : (dv < best_d))) {                    \
                best_d = dv;                                                                      \
                best_p = sp;                                                                      \
            }                                                                                     \
        }                                                                                         \
    }                                                                                             \
    float3 cur_yc = cur_sum / max(w_sum, 1e-5f);                                                  \
    port_taau_finish(                                                                             \
        gid, best_p, base_p, hr_uv, center_dist, cur_yc, m1, m2, min_c, max_c,                    \
        motion, hist_prev, hist_next, reactive_tex, p                                             \
    );

kernel void port_taau_resolve_f(
    texture2d<float, access::read> color        [[texture(0)]],
    texture2d<float, access::read> depth        [[texture(1)]],
    texture2d<float, access::read> motion       [[texture(2)]],
    texture2d<float, access::sample> hist_prev  [[texture(3)]],
    texture2d<float, access::write> hist_next   [[texture(4)]],
    texture2d<float, access::read> reactive_tex [[texture(5)]],
    texture2d<float, access::read> exposure     [[texture(6)]],
    constant TaauParams& p                      [[buffer(0)]],
    uint2 gid                                   [[thread_position_in_grid]]
) {
    PORT_TAAU_RESOLVE_BODY(depth.read(dcoord).r)
}

kernel void port_taau_resolve_d(
    texture2d<float, access::read> color        [[texture(0)]],
    depth2d<float, access::read> depth          [[texture(1)]],
    texture2d<float, access::read> motion       [[texture(2)]],
    texture2d<float, access::sample> hist_prev  [[texture(3)]],
    texture2d<float, access::write> hist_next   [[texture(4)]],
    texture2d<float, access::read> reactive_tex [[texture(5)]],
    texture2d<float, access::read> exposure     [[texture(6)]],
    constant TaauParams& p                      [[buffer(0)]],
    uint2 gid                                   [[thread_position_in_grid]]
) {
    PORT_TAAU_RESOLVE_BODY(depth.read(dcoord))
}

#undef PORT_TAAU_RESOLVE_BODY

kernel void port_taau_rcas(
    texture2d<float, access::read> hist     [[texture(0)]],
    texture2d<float, access::write> output  [[texture(1)]],
    texture2d<float, access::read> exposure [[texture(2)]],
    constant TaauParams& p                  [[buffer(0)]],
    uint2 gid                               [[thread_position_in_grid]]
) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;
    float3 e = hist.read(gid).rgb;
    float3 res_log = e;
    if (p.sharpness > 0.0f) {
        uint xm = gid.x > 0u ? gid.x - 1u : 0u;
        uint xp = min(gid.x + 1u, p.out_size.x - 1u);
        uint ym = gid.y > 0u ? gid.y - 1u : 0u;
        uint yp = min(gid.y + 1u, p.out_size.y - 1u);
        float3 b = hist.read(uint2(gid.x, ym)).rgb;
        float3 d = hist.read(uint2(xm, gid.y)).rgb;
        float3 f = hist.read(uint2(xp, gid.y)).rgb;
        float3 h = hist.read(uint2(gid.x, yp)).rgb;
        float bl = port_taau_luma(b), dl = port_taau_luma(d), el = port_taau_luma(e);
        float fl = port_taau_luma(f), hl = port_taau_luma(h);
        float mn = min(min(bl, dl), min(fl, hl));
        float mx = max(max(bl, dl), max(fl, hl));
        float range = max(mx, el) - min(mn, el);
        float nz = clamp(abs(0.25f * (bl + dl + fl + hl) - el) / max(range, 1e-4f), 0.0f, 1.0f);
        float gain = p.sharpness * (1.0f - 0.5f * nz);
        float lobe = -clamp(gain * clamp(range / max(max(mx, el) + 0.25f, 0.25f), 0.0f, 1.0f), 0.0f, 0.16f);
        float3 sharp = (lobe * (b + d + f + h) + e) / (4.0f * lobe + 1.0f);
        float3 min_rgb = min(min(min(b, d), min(f, h)), e);
        float3 max_rgb = max(max(max(b, d), max(f, h)), e);
        res_log = clamp(sharp, min_rgb * 0.96f, max_rgb * 1.04f);
    }
    float exp_scale = port_taau_read_exposure(exposure, p.flags);
    float3 out_lin = port_taau_log_to_lin(res_log) / exp_scale;
    out_lin = clamp(select(float3(0.0f), out_lin, isfinite(out_lin)), float3(0.0f), float3(60000.0f));
    output.write(float4(out_lin, 1.0f), gid + p.out_origin);
}
