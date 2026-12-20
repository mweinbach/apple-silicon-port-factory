// Opt-in GPU-compute motion-assisted Frame Generation (2x/3x/4x) utility kernels.
//
// Pipeline:
//   1. `port_fg_capture_guide_{f,d}` (during `upscale_temporal`, before transient
//      depth/motion targets can be aliased or overwritten): builds a half-resolution
//      `RGBA16Float` guide texture storing `(mv_uv.x, mv_uv.y, d_enc, reactive)`
//      via 3x3 closest-depth dilation.
//      - `mv_uv` follows the same convention as `taau.metal`: `prev_uv = cur_uv + mv_uv`.
//      - `d_enc = pow(closer, 0.25)` where `closer = 1` is near and `0` is far
//        (already normalized for `depth_reversed`), keeping high `half` precision
//        across reverse-Z and far-plane distances.
//   2. `port_fg_capture_mfx_{f,d}` (optional, only when `PORT_FRAME_GEN_BACKEND=metalfx`):
//      captures full-resolution `RG16Float` pixel-space motion vectors (`mv_uv * out_size`)
//      and `R32Float` depth for `MTL4FXFrameInterpolator`.
//   3. `port_fg_hud_mask` (during `Present`, once per rendered frame):
//      builds a full-resolution `R8Unorm` static-overlay mask from luma-adaptive
//      frame-to-frame pixel agreement (`prev_color` vs `cur_color`) gated by
//      3x3 neighborhood consensus and nonzero 3D motion, so static HUD/UI stays
//      crisp without ghosting into adjacent moving pixels.
//   4. `port_fg_project` (during `Present`, once per intermediate timestamp `t in (0, 1)`):
//      forward-projects quarter-resolution closest-depth cells from frame `F1` (`t = 1`)
//      to `p_t = p_1 + (1 - t) * mv_uv` via `atomic_max` on `(d12 << 20) | (py << 10) | px`.
//   5. `port_fg_interpolate` (during `Present`, once per `t in (0, 1)`):
//      reconstructs an intermediate frame at time `t` between `prev_color` (`F0`) and
//      `cur_color` (`F1`) with cooperative 7x7 `proj` neighborhood caching, foreground
//      silhouette consistency refinement, bidirectional bounds/depth/HUD/color
//      disocclusion, reactive ghost suppression, and static HUD/UI preservation.

struct FgGuideParams {
    uint2 render_size;
    uint2 out_size;
    uint2 guide_size;
    uint2 depth_origin;
    uint2 motion_origin;
    uint2 reactive_origin;
    uint2 mv_max;
    float2 inv_render_size;
    float2 inv_guide_size;
    float2 jitter;
    float2 mv_uv_scale;
    float2 mv_jitter_cancel;
    uint flags; // bit 0: depth_reversed, bit 1: has_reactive, bit 2: out_res_mv
    uint _pad;
};

struct FgInterpParams {
    uint2 out_size;
    uint2 guide_size;
    uint2 proj_size;
    float2 inv_out_size;
    float2 inv_guide_size;
    float2 inv_proj_size;
    float t;
    uint flags; // bit 0: has_prev_guide
};

constant uint PORT_FG_GFLAG_DEPTH_REV    = 1u << 0;
constant uint PORT_FG_GFLAG_HAS_REACTIVE = 1u << 1;
constant uint PORT_FG_GFLAG_OUT_RES_MV   = 1u << 2;

constant uint PORT_FG_IFLAG_HAS_PREV_GUIDE = 1u << 0;

inline float port_fg_closer(float d, uint flags) {
    float dc = isfinite(d) ? clamp(d, 0.0f, 1.0f) : 0.0f;
    return ((flags & PORT_FG_GFLAG_DEPTH_REV) != 0u) ? dc : (1.0f - dc);
}

inline float2 port_fg_read_mv_uv(
    texture2d<float, access::read> motion,
    int2 best_p,
    constant FgGuideParams& p
) {
    uint2 mv_coord;
    if ((p.flags & PORT_FG_GFLAG_OUT_RES_MV) != 0u) {
        float2 hr_pos = ((float2(best_p) + 0.5f - p.jitter) * p.inv_render_size) * float2(p.out_size) - 0.5f;
        int2 ip = clamp(int2(rint(hr_pos)), int2(0), int2(p.mv_max));
        mv_coord = uint2(ip) + p.motion_origin;
    } else {
        mv_coord = uint2(clamp(best_p, int2(0), int2(p.mv_max))) + p.motion_origin;
    }
    float2 mv_raw = motion.read(mv_coord).xy;
    if (!all(isfinite(mv_raw))) {
        return float2(0.0f);
    }
    float2 mv_uv = mv_raw * p.mv_uv_scale - p.mv_jitter_cancel;
    return clamp(select(float2(0.0f), mv_uv, isfinite(mv_uv)), float2(-1.0f), float2(1.0f));
}

inline half port_fg_read_reactive(
    texture2d<half, access::read> reactive_tex,
    int2 base_p,
    int2 best_p,
    constant FgGuideParams& p
) {
    if ((p.flags & PORT_FG_GFLAG_HAS_REACTIVE) == 0u) {
        return 0.0h;
    }
    half r0 = reactive_tex.read(uint2(base_p) + p.reactive_origin).r;
    half r1 = reactive_tex.read(uint2(best_p) + p.reactive_origin).r;
    r0 = isfinite(r0) ? r0 : 0.0h;
    r1 = isfinite(r1) ? r1 : 0.0h;
    return clamp(max(r0, r1), 0.0h, 1.0h);
}

#define PORT_FG_CAPTURE_GUIDE_BODY(READ_DEPTH) \
    if (gid.x >= p.guide_size.x || gid.y >= p.guide_size.y) return; \
    float2 uv = (float2(gid) + 0.5f) * p.inv_guide_size; \
    int2 r_max = int2(p.render_size) - int2(1); \
    int2 base_p = clamp(int2(floor(uv * float2(p.render_size))), int2(0), r_max); \
    int2 best_p = base_p; \
    float best_closer = -1.0f; \
    for (int dy = -1; dy <= 1; ++dy) { \
        for (int dx = -1; dx <= 1; ++dx) { \
            int2 q = clamp(base_p + int2(dx, dy), int2(0), r_max); \
            uint2 dcoord = uint2(q) + p.depth_origin; \
            float c = port_fg_closer((READ_DEPTH), p.flags); \
            if (c > best_closer) { \
                best_closer = c; \
                best_p = q; \
            } \
        } \
    } \
    float2 mv_uv = port_fg_read_mv_uv(motion, best_p, p); \
    half d_enc = half(sqrt(sqrt(max(best_closer, 0.0f)))); \
    half reactive = port_fg_read_reactive(reactive_tex, base_p, best_p, p); \
    guide_out.write(half4(half2(mv_uv), d_enc, reactive), gid);

kernel void port_fg_capture_guide_f(
    texture2d<float, access::read> depth       [[texture(0)]],
    texture2d<float, access::read> motion      [[texture(1)]],
    texture2d<half, access::read> reactive_tex [[texture(2)]],
    texture2d<half, access::write> guide_out   [[texture(3)]],
    constant FgGuideParams& p                  [[buffer(0)]],
    uint2 gid                                  [[thread_position_in_grid]]
) {
    PORT_FG_CAPTURE_GUIDE_BODY(depth.read(dcoord).r)
}

kernel void port_fg_capture_guide_d(
    depth2d<float, access::read> depth         [[texture(0)]],
    texture2d<float, access::read> motion      [[texture(1)]],
    texture2d<half, access::read> reactive_tex [[texture(2)]],
    texture2d<half, access::write> guide_out   [[texture(3)]],
    constant FgGuideParams& p                  [[buffer(0)]],
    uint2 gid                                  [[thread_position_in_grid]]
) {
    PORT_FG_CAPTURE_GUIDE_BODY(depth.read(dcoord))
}

#undef PORT_FG_CAPTURE_GUIDE_BODY

#define PORT_FG_CAPTURE_MFX_BODY(READ_DEPTH) \
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return; \
    float2 uv = (float2(gid) + 0.5f) / float2(p.out_size); \
    int2 r_max = int2(p.render_size) - int2(1); \
    int2 base_p = clamp(int2(floor(uv * float2(p.render_size))), int2(0), r_max); \
    uint2 dcoord = uint2(base_p) + p.depth_origin; \
    float d_raw = (READ_DEPTH); \
    float d_clean = isfinite(d_raw) ? clamp(d_raw, 0.0f, 1.0f) : (((p.flags & PORT_FG_GFLAG_DEPTH_REV) != 0u) ? 0.0f : 1.0f); \
    float2 mv_uv = port_fg_read_mv_uv(motion, base_p, p); \
    float2 mv_px = mv_uv * float2(p.out_size); \
    mv_out.write(half4(half2(mv_px), 0.0h, 0.0h), gid); \
    depth_out.write(float4(d_clean, 0.0f, 0.0f, 0.0f), gid);

kernel void port_fg_capture_mfx_f(
    texture2d<float, access::read> depth   [[texture(0)]],
    texture2d<float, access::read> motion  [[texture(1)]],
    texture2d<half, access::write> mv_out  [[texture(2)]],
    texture2d<float, access::write> depth_out [[texture(3)]],
    constant FgGuideParams& p              [[buffer(0)]],
    uint2 gid                              [[thread_position_in_grid]]
) {
    PORT_FG_CAPTURE_MFX_BODY(depth.read(dcoord).r)
}

kernel void port_fg_capture_mfx_d(
    depth2d<float, access::read> depth     [[texture(0)]],
    texture2d<float, access::read> motion  [[texture(1)]],
    texture2d<half, access::write> mv_out  [[texture(2)]],
    texture2d<float, access::write> depth_out [[texture(3)]],
    constant FgGuideParams& p              [[buffer(0)]],
    uint2 gid                              [[thread_position_in_grid]]
) {
    PORT_FG_CAPTURE_MFX_BODY(depth.read(dcoord))
}

#undef PORT_FG_CAPTURE_MFX_BODY

inline half4 port_fg_closest_guide_2x2(
    texture2d<half, access::read> guide,
    uint2 proj_coord,
    constant FgInterpParams& p
) {
    float2 uv = (float2(proj_coord) + 0.5f) * p.inv_proj_size;
    int2 g_max = int2(p.guide_size) - int2(1);
    int2 g0 = clamp(int2(floor(uv * float2(p.guide_size) - 0.5f)), int2(0), g_max);
    int2 g1 = min(g0 + int2(1), g_max);
    half4 a = guide.read(uint2(g0.x, g0.y));
    half4 b = guide.read(uint2(g1.x, g0.y));
    half4 c = guide.read(uint2(g0.x, g1.y));
    half4 d = guide.read(uint2(g1.x, g1.y));
    half4 best = (b.z > a.z) ? b : a;
    best = (c.z > best.z) ? c : best;
    best = (d.z > best.z) ? d : best;
    return best;
}

kernel void port_fg_project(
    texture2d<half, access::read> guide_cur [[texture(0)]],
    constant FgInterpParams& p              [[buffer(0)]],
    device atomic_uint* proj                [[buffer(1)]],
    uint2 gid                               [[thread_position_in_grid]]
) {
    if (gid.x >= p.proj_size.x || gid.y >= p.proj_size.y) return;
    half4 g = port_fg_closest_guide_2x2(guide_cur, gid, p);
    float2 mv_uv = float2(g.xy);
    if (!all(isfinite(mv_uv)) || dot(mv_uv, mv_uv) > 0.36f) {
        return;
    }
    float2 dst_f = (float2(gid) + 0.5f) + (1.0f - p.t) * mv_uv * float2(p.proj_size);
    int2 dst = int2(floor(dst_f));
    if (dst.x < 0 || dst.y < 0 || dst.x >= int(p.proj_size.x) || dst.y >= int(p.proj_size.y)) {
        return;
    }
    uint d12 = clamp(uint(rint(clamp(float(g.z), 0.0f, 1.0f) * 4094.0f)) + 1u, 1u, 4095u);
    uint packed = (d12 << 20) | ((gid.y & 0x3FFu) << 10) | (gid.x & 0x3FFu);
    atomic_fetch_max_explicit(&proj[uint(dst.y) * p.proj_size.x + uint(dst.x)], packed, memory_order_relaxed);
}

inline half port_fg_cdiff(half3 a, half3 b) {
    half3 d = abs(a - b);
    half dl = dot(d, half3(0.299h, 0.587h, 0.114h));
    half dm = max(d.r, max(d.g, d.b));
    return 0.65h * dl + 0.35h * dm;
}

kernel void port_fg_hud_mask(
    texture2d<half, access::read> prev_color [[texture(0)]],
    texture2d<half, access::read> cur_color  [[texture(1)]],
    texture2d<half, access::read> guide_cur  [[texture(2)]],
    texture2d<half, access::write> hud_mask  [[texture(3)]],
    constant FgInterpParams& p               [[buffer(0)]],
    uint2 gid                                [[thread_position_in_grid]],
    uint2 tgid                               [[threadgroup_position_in_grid]],
    uint2 ltid                               [[thread_position_in_threadgroup]],
    uint tindex                              [[thread_index_in_threadgroup]]
) {
    threadgroup uchar tg_st[18][18];
    int2 o_max = int2(p.out_size) - int2(1);
    int2 base = int2(tgid * 16u) - int2(1);
    for (uint idx = tindex; idx < 324u; idx += 256u) {
        uint ly = idx / 18u;
        uint lx = idx - ly * 18u;
        int2 sc = clamp(base + int2(int(lx), int(ly)), int2(0), o_max);
        half3 a = prev_color.read(uint2(sc)).rgb;
        half3 b = cur_color.read(uint2(sc)).rgb;
        half ds = port_fg_cdiff(a, b);
        half lum = max(
            dot(a, half3(0.299h, 0.587h, 0.114h)),
            dot(b, half3(0.299h, 0.587h, 0.114h))
        );
        half thr_c = clamp(0.004h + 0.055h * lum, 0.006h, 0.032h);
        half thr_n = thr_c * 1.45h;
        uchar st = 0u;
        if (ds < thr_c) {
            st = 2u;
        } else if (ds < thr_n) {
            st = 1u;
        }
        tg_st[ly][lx] = st;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;

    int2 g_max = int2(p.guide_size) - int2(1);
    float2 uv = (float2(gid) + 0.5f) * p.inv_out_size;
    int2 gc = clamp(int2(floor(uv * float2(p.guide_size))), int2(0), g_max);
    float mv_px = length(float2(guide_cur.read(uint2(gc)).xy) * float2(p.out_size));
    half mv_gate = half(clamp((mv_px - 1.5f) * 0.4f, 0.0f, 1.0f));
    if (mv_gate <= 0.0h) {
        hud_mask.write(half4(0.0h), gid);
        return;
    }

    uint cx = ltid.x + 1u;
    uint cy = ltid.y + 1u;
    uchar c_st = tg_st[cy][cx];
    uint nb = uint(tg_st[cy - 1u][cx - 1u] > 0u) + uint(tg_st[cy - 1u][cx] > 0u) + uint(tg_st[cy - 1u][cx + 1u] > 0u)
            + uint(tg_st[cy][cx - 1u] > 0u)                                      + uint(tg_st[cy][cx + 1u] > 0u)
            + uint(tg_st[cy + 1u][cx - 1u] > 0u) + uint(tg_st[cy + 1u][cx] > 0u) + uint(tg_st[cy + 1u][cx + 1u] > 0u);
    half mask = 0.0h;
    if (c_st == 2u && nb >= 5u) {
        mask = mv_gate;
    } else if (c_st >= 1u && nb >= 7u) {
        mask = mv_gate * 0.85h;
    }
    hud_mask.write(half4(mask, 0.0h, 0.0h, 0.0h), gid);
}

kernel void port_fg_interpolate(
    texture2d<half, access::sample> prev_color  [[texture(0)]],
    texture2d<half, access::sample> cur_color   [[texture(1)]],
    texture2d<half, access::sample> guide_prev  [[texture(2)]],
    texture2d<half, access::read> guide_cur     [[texture(3)]],
    texture2d<half, access::write> output       [[texture(4)]],
    texture2d<half, access::sample> hud_mask    [[texture(5)]],
    constant FgInterpParams& p                  [[buffer(0)]],
    const device uint* proj                     [[buffer(1)]],
    uint2 gid                                   [[thread_position_in_grid]],
    uint2 tgid                                  [[threadgroup_position_in_grid]],
    uint tindex                                 [[thread_index_in_threadgroup]]
) {
    threadgroup uint tg_proj[7][7];
    int2 p_max = int2(p.proj_size) - int2(1);
    int2 tg_origin = int2(floor((float2(tgid * 16u) + 0.5f) * p.inv_out_size * float2(p.proj_size))) - int2(1);
    if (tindex < 49u) {
        uint ly = tindex / 7u;
        uint lx = tindex - ly * 7u;
        int2 pc = clamp(tg_origin + int2(int(lx), int(ly)), int2(0), p_max);
        tg_proj[ly][lx] = proj[uint(pc.y) * p.proj_size.x + uint(pc.x)];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) return;

    constexpr sampler s_lin(coord::normalized, address::clamp_to_edge, filter::linear);
    constexpr sampler s_pt(coord::normalized, address::clamp_to_edge, filter::nearest);

    float2 uv = (float2(gid) + 0.5f) * p.inv_out_size;
    float2 out_f = float2(p.out_size);
    int2 g_max = int2(p.guide_size) - int2(1);
    int2 gc = clamp(int2(floor(uv * float2(p.guide_size))), int2(0), g_max);
    half4 g_direct = guide_cur.read(uint2(gc));

    int2 pc = clamp(int2(floor(uv * float2(p.proj_size))), int2(0), p_max);
    int2 rel = pc - tg_origin;
    uint packed = 0u;
    if (rel.x >= 1 && rel.x <= 5 && rel.y >= 1 && rel.y <= 5) {
        packed = tg_proj[rel.y][rel.x];
        if (packed == 0u) {
            uint best = 0u;
            best = max(best, tg_proj[rel.y - 1][rel.x]);
            best = max(best, tg_proj[rel.y + 1][rel.x]);
            best = max(best, tg_proj[rel.y][rel.x - 1]);
            best = max(best, tg_proj[rel.y][rel.x + 1]);
            if (best == 0u) {
                best = max(best, tg_proj[rel.y - 1][rel.x - 1]);
                best = max(best, tg_proj[rel.y - 1][rel.x + 1]);
                best = max(best, tg_proj[rel.y + 1][rel.x - 1]);
                best = max(best, tg_proj[rel.y + 1][rel.x + 1]);
            }
            packed = best;
        }
    } else {
        packed = proj[uint(pc.y) * p.proj_size.x + uint(pc.x)];
    }

    bool has_prev_g = (p.flags & PORT_FG_IFLAG_HAS_PREV_GUIDE) != 0u;
    float2 v = float2(g_direct.xy);
    half d_cur = g_direct.z;
    half reactive = g_direct.w;
    bool from_proj = false;

    if (packed != 0u) {
        uint src_px = packed & 0x3FFu;
        uint src_py = (packed >> 10) & 0x3FFu;
        half4 g_fg = port_fg_closest_guide_2x2(guide_cur, uint2(src_px, src_py), p);
        float2 v_fg = float2(g_fg.xy);
        // Refine 4x4 coarse projection silhouettes against `guide_cur` at the
        // warped frame-1 source so edges stay crisp without blocky overhang.
        float2 uv1_fg = uv - (1.0f - p.t) * v_fg;
        if (all(uv1_fg >= float2(0.0f)) && all(uv1_fg <= float2(1.0f))) {
            int2 gc_fg = clamp(int2(floor(uv1_fg * float2(p.guide_size))), int2(0), g_max);
            half4 g1_chk = guide_cur.read(uint2(gc_fg));
            float dv_px = length((float2(g1_chk.xy) - v_fg) * out_f);
            bool depth_ok = (g1_chk.z + 0.04h >= g_fg.z) || (g_fg.z > g_direct.z + 0.02h);
            if (dv_px < 6.0f && depth_ok) {
                v = float2(g1_chk.xy);
                d_cur = g1_chk.z;
                reactive = max(reactive, g1_chk.w);
                from_proj = true;
            }
        }
    }

    if (!from_proj && has_prev_g) {
        // Region about to be occluded in F1 (or hole behind fast foreground):
        // prefer the farther background flow from F0 if F1's direct pixel is closer.
        half4 g0_dir = guide_prev.sample(s_pt, uv);
        if (g_direct.z > g0_dir.z + 0.04h && length((float2(g_direct.xy) - float2(g0_dir.xy)) * out_f) > 3.0f) {
            v = float2(g0_dir.xy);
            d_cur = g0_dir.z;
            reactive = max(reactive, g0_dir.w);
        }
    }

    if (!all(isfinite(v)) || dot(v, v) > 0.36f) {
        v = float2(0.0f);
    }

    float2 uv0 = uv + p.t * v;
    float2 uv1 = uv - (1.0f - p.t) * v;
    bool ok0 = all(uv0 >= float2(0.0f)) && all(uv0 <= float2(1.0f));
    bool ok1 = all(uv1 >= float2(0.0f)) && all(uv1 <= float2(1.0f));

    half4 c1_s4 = cur_color.read(gid);
    half3 c0_s = prev_color.read(gid).rgb;
    half3 c1_s = c1_s4.rgb;
    half3 c0_w = prev_color.sample(s_lin, uv0).rgb;
    half3 c1_w = cur_color.sample(s_lin, uv1).rgb;

    bool occ0 = !ok0;
    bool occ1 = !ok1;
    if (has_prev_g && ok0) {
        half4 g0 = guide_prev.sample(s_pt, uv0);
        if (g0.z > d_cur + 0.055h && length((float2(g0.xy) - v) * out_f) > 3.0f) {
            occ0 = true;
        }
        reactive = max(reactive, g0.w * 0.5h);
    }
    if (ok1) {
        int2 gc1 = clamp(int2(floor(uv1 * float2(p.guide_size))), int2(0), g_max);
        half4 g1 = guide_cur.read(uint2(gc1));
        if (g1.z > d_cur + 0.055h && length((float2(g1.xy) - v) * out_f) > 3.0f) {
            occ1 = true;
        }
        reactive = max(reactive, g1.w);
    }

    half diff_s = port_fg_cdiff(c0_s, c1_s);
    half diff_w = port_fg_cdiff(c0_w, c1_w);
    float mv_px = length(v * out_f);

    // Reject warped samples that land inside a static HUD/UI overlay over a
    // moving 3D background so UI elements never ghost into adjacent pixels.
    bool hud0 = false;
    bool hud1 = false;
    if (mv_px > 1.5f && (diff_w > 0.06h || !ok0 || !ok1)) {
        if (ok0) {
            if (hud_mask.sample(s_lin, uv0).r > 0.2h) {
                hud0 = true;
                occ0 = true;
            } else if (diff_w > 0.18h || !ok1) {
                int2 gc0 = clamp(int2(floor(uv0 * float2(p.guide_size))), int2(0), g_max);
                if (length(float2(guide_cur.read(uint2(gc0)).xy) * out_f) > 3.0f) {
                    half d_at_0 = port_fg_cdiff(c0_w, cur_color.sample(s_lin, uv0).rgb);
                    if (d_at_0 < 0.06h && (!ok1 || d_at_0 * 2.5h < diff_w)) {
                        hud0 = true;
                        occ0 = true;
                    }
                }
            }
        }
        if (ok1) {
            if (hud_mask.sample(s_lin, uv1).r > 0.2h) {
                hud1 = true;
                occ1 = true;
            } else if (diff_w > 0.18h || !ok0) {
                int2 gc1_h = clamp(int2(floor(uv1 * float2(p.guide_size))), int2(0), g_max);
                if (length(float2(guide_cur.read(uint2(gc1_h)).xy) * out_f) > 3.0f) {
                    half d_at_1 = port_fg_cdiff(prev_color.sample(s_lin, uv1).rgb, c1_w);
                    if (d_at_1 < 0.06h && (!ok0 || d_at_1 * 2.5h < diff_w)) {
                        hud1 = true;
                        occ1 = true;
                    }
                }
            }
        }
    }

    half t_h = half(p.t);
    half3 interp;
    if (occ0 && !occ1) {
        interp = c1_w;
    } else if (occ1 && !occ0) {
        interp = c0_w;
    } else if (occ0 && occ1) {
        if (hud0 || hud1) {
            interp = (!ok1 && hud0) ? c1_s : ((!ok0 && hud1) ? c0_s : mix(c0_s, c1_s, t_h));
        } else {
            half w1 = (t_h >= 0.5h) ? 0.85h : 0.15h;
            interp = mix(c0_w, c1_w, w1);
        }
    } else {
        half mismatch = clamp((diff_w - 0.14h) * 3.0h, 0.0h, 1.0h);
        half react_bias = clamp(reactive * 0.75h, 0.0h, 0.75h);
        half snap_w = clamp(max(mismatch * 0.7h, react_bias * mismatch), 0.0h, 0.85h);
        half target = (t_h >= 0.5h) ? 1.0h : 0.0h;
        half w1 = mix(t_h, target, snap_w);
        interp = mix(c0_w, c1_w, w1);
    }

    // Static HUD / UI preservation: overlays drawn after temporal upscaling sit
    // unchanged between F0 and F1 on top of moving 3D geometry.
    if (mv_px > 1.5f) {
        half mv_gate = half(clamp((mv_px - 1.5f) * 0.4f, 0.0f, 1.0f));
        half ui_c = hud_mask.read(gid).r * mv_gate;
        if (ui_c < mv_gate && diff_s < 0.14h) {
            int2 o_max = int2(p.out_size) - int2(1);
            int2 ig = int2(gid);
            half h_nb = max(
                max(hud_mask.read(uint2(clamp(ig + int2(1, 0), int2(0), o_max))).r,
                    hud_mask.read(uint2(clamp(ig + int2(-1, 0), int2(0), o_max))).r),
                max(hud_mask.read(uint2(clamp(ig + int2(0, 1), int2(0), o_max))).r,
                    hud_mask.read(uint2(clamp(ig + int2(0, -1), int2(0), o_max))).r)
            );
            ui_c = max(ui_c, h_nb * mv_gate * clamp((0.14h - diff_s) * 10.0h, 0.0h, 1.0h));
        }
        if (ui_c > 0.0h) {
            interp = mix(interp, c1_s, ui_c);
        } else if (mv_px > 2.5f && diff_s < 0.10h && diff_w > 0.18h && diff_s * 2.2h < diff_w) {
            half sw = clamp((0.10h - diff_s) * 14.0h, 0.0h, 1.0h)
                    * clamp((diff_w - 0.18h) * 6.0h, 0.0h, 1.0h);
            interp = mix(interp, mix(c0_s, c1_s, t_h), sw);
        }
    }

    half3 safe_rgb = select(c1_s, interp, isfinite(interp));
    output.write(half4(safe_rgb, c1_s4.a), gid);
}
