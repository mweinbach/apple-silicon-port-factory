// DLSS 4.5 (rrlite preset M / L) Swin-block network kernels:
// - Fast  (Metal 4.1 MPP FP8 E4M3 matmul2d, fused 8x8 block = 64 tokens, 4 SGs)
// - Half  (Metal 4.0+ MPP half matmul2d, fused 64-token block or 32-token tube)
// - Exact (always compiled, K32-rounded f16 reference matching swin_model.py)

static inline void dec0_l_write_pixel(
    constant Dlss45Params& p,
    uint2 at,
    thread const half v[32],
    texture2d<float, access::write> featOut,
    texture2d<float, access::write> gateOut,
    texture2d<float, access::write> mixOut,
    texture2d<float, access::write> covOut)
{
    // Natural channels for NGX's pair-order columns 0,1,6 (gates), 2..5 (feat),
    // 7..9 (mix), 10..12 (cov a, b, rho). See l_head.glsl.
    gateOut.write(float4(sigmoid_l(float(v[0])), sigmoid_l(float(v[1])), sigmoid_l(float(v[12])), 0.0f), at);
    const float3 m = float3(float(v[13]), float(v[16]), float(v[17]));
    const float mx = max(max(m.x, m.y), m.z);
    const float3 ex = exp2((m - mx) * 1.442695f);
    mixOut.write(float4(ex * (1.0f / (ex.z + (ex.x + ex.y))), 0.0f), at);
    const float a = p.dec0_sigma * sigmoid_l(clamp(float(v[20]), -20.0f, 20.0f));
    const float b = p.dec0_sigma * sigmoid_l(clamp(float(v[21]), -20.0f, 20.0f));
    const float rho = tanh_l(float(v[24]) * p.dec0_rho);
    covOut.write(float4(a * a, b * b, a * b * rho, 0.0f), at);
    featOut.write(float4(tanh_l(float(v[4])), tanh_l(float(v[5])), tanh_l(float(v[8])), tanh_l(float(v[9]))), at);
}

// ===========================================================================
// Exact mode: K32-rounded f16 reference matching swin_model.py / m_model.py
// (1 TG = 1 4x4 window = 16 tokens, 256 threads)
// ===========================================================================
constant uint EXACT_TG = 256u;

static inline half sumsq_token_exact_h(threadgroup const half* row, uint C) {
    half lane_s0[4], lane_s1[4];
    uint planes = C / 32u;
    for (uint t = 0u; t < 4u; ++t) {
        half p0 = 0.0h, p1 = 0.0h, q0 = 0.0h, q1 = 0.0h;
        for (uint pp = 0u; pp < planes; ++pp) {
            uint b0 = pp * 32u + 4u * t;
            uint b1 = pp * 32u + 4u * (t + 4u);
            half a0 = row[b0];     a0 *= a0;
            half a1 = row[b0 + 1]; a1 *= a1;
            half a2 = row[b0 + 2]; a2 *= a2;
            half a3 = row[b0 + 3]; a3 *= a3;
            half c0 = row[b1];     c0 *= c0;
            half c1 = row[b1 + 1]; c1 *= c1;
            half c2 = row[b1 + 2]; c2 *= c2;
            half c3 = row[b1 + 3]; c3 *= c3;
            half ps0 = a0 + a2, ps1 = a1 + a3;
            half qs0 = c0 + c2, qs1 = c1 + c3;
            if (pp == 0u) { p0 = ps0; p1 = ps1; q0 = qs0; q1 = qs1; }
            else { p0 += ps0; p1 += ps1; q0 += qs0; q1 += qs1; }
        }
        lane_s0[t] = p0 + q0;
        lane_s1[t] = p1 + q1;
    }
    half a0 = (lane_s0[0] + lane_s0[1]) + (lane_s0[2] + lane_s0[3]);
    half a1 = (lane_s1[0] + lane_s1[1]) + (lane_s1[2] + lane_s1[3]);
    return a0 + a1;
}

static inline void swin_block_exact_core(
    threadgroup half* x0buf,   // [16][128]
    threadgroup uchar* act,    // [16][128] E4M3
    threadgroup uchar* acc,    // [16][128] E4M3
    threadgroup half* x2,      // [16][128]
    threadgroup uchar* qbuf,   // [16][32] E4M3
    threadgroup half* vbuf,    // [16][32]
    threadgroup half* sbuf,    // [16][16]
    device const uchar* W8,
    device const half* W16,
    constant GpuLayer& L,
    uint tid)
{
    const uint C = L.c, heads = L.heads, nc = L.nc;
    // RMS norm 1 (exact half reduction matching sumsq_tokens over natural order).
    if (tid < 16u) {
        half ss = sumsq_token_exact_h(x0buf + tid * 128u, C);
        sbuf[tid] = half(1.0f / sqrt(float(ss + DLSS_RMS_EPS_H)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = tid; i < 16u * C; i += EXACT_TG) {
        uint t = i / C, c = i % C;
        half r = sbuf[t] * W16[L.g1 + c];
        act[t * 128u + c] = e4_code_f32_soft(float(x0buf[t * 128u + c] * r));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint h = 0u; h < heads; ++h) {
        for (uint i = tid; i < 512u; i += EXACT_TG) {
            uint t = i >> 5u, n = i & 31u;
            float qs = 0.0f, vs = 0.0f;
            device const uchar* qw = W8 + L.q + ulong((h * 32u + n) * C);
            device const uchar* vw = W8 + L.v + ulong((h * 32u + n) * C);
            for (uint k0 = 0u; k0 < C; k0 += 32u) {
                float qp = 0.0f, vp = 0.0f;
                for (uint k = 0u; k < 32u; ++k) {
                    float hv = float(e4_to_h_soft(act[t * 128u + k0 + k]));
                    qp += hv * float(e4_to_h_soft(qw[k0 + k]));
                    vp += hv * float(e4_to_h_soft(vw[k0 + k]));
                }
                qs = f16r(qp + qs);
                vs = f16r(vp + vs);
            }
            qbuf[t * 32u + n] = e4_code_f32_soft(qs);
            vbuf[t * 32u + n] = half(vs);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (tid < 256u) {
            uint qr = tid >> 4u, kr = tid & 15u;
            float s = 0.0f;
            for (uint d = 0u; d < 32u; ++d) {
                s += float(e4_to_h_soft(qbuf[qr * 32u + d])) * float(e4_to_h_soft(qbuf[kr * 32u + d]));
            }
            sbuf[tid] = half(s + float(W16[L.attn_bias + h * 256u + tid]));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (tid < 16u) {
            uint qr = tid;
            half w[16];
            for (uint j = 0u; j < 8u; ++j) {
                half2 pr = softmax_exp_pair(sbuf[qr * 16u + 2u * j], sbuf[qr * 16u + 2u * j + 1u]);
                w[2u * j] = pr.x;
                w[2u * j + 1u] = pr.y;
            }
            // Butterfly sum order (8, 2, 4, 1) matching model_enc3.py::row_sum16.
            half s8[8];
            for (uint j = 0u; j < 8u; ++j) s8[j] = w[j] + w[j + 8u];
            half s4[4];
            s4[0] = s8[0] + s8[2]; s4[1] = s8[1] + s8[3];
            s4[2] = s8[4] + s8[6]; s4[3] = s8[5] + s8[7];
            half s2_0 = s4[0] + s4[2], s2_1 = s4[1] + s4[3];
            half inv = half(1.0f / float(s2_0 + s2_1));
            for (uint j = 0u; j < 16u; ++j) sbuf[qr * 16u + j] = w[j] * inv;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < 512u; i += EXACT_TG) {
            uint t = i >> 5u, n = i & 31u;
            float sum = 0.0f;
            for (uint j = 0u; j < 16u; ++j) {
                sum += float(sbuf[t * 16u + j]) * float(vbuf[j * 32u + n]);
            }
            acc[t * 128u + h * 32u + n] = e4_code_f32_soft(sum);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    // Wo: chained K32 per head starting from f16(x0 + bo).
    for (uint i = tid; i < 16u * C; i += EXACT_TG) {
        uint t = i / C, c = i % C;
        float s = float(x0buf[t * 128u + c] + W16[L.bo + c]);
        for (uint h = 0u; h < heads; ++h) {
            device const uchar* ww = W8 + L.wo + ulong((h * C + c) * 32u);
            float part = 0.0f;
            for (uint k = 0u; k < 32u; ++k) {
                part += float(e4_to_h_soft(acc[t * 128u + h * 32u + k])) * float(e4_to_h_soft(ww[k]));
            }
            s = f16r(part + s);
        }
        x2[t * 128u + c] = half(s);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // RMS norm 2.
    if (tid < 16u) {
        half ss = sumsq_token_exact_h(x2 + tid * 128u, C);
        sbuf[tid] = half(1.0f / sqrt(float(ss + DLSS_RMS_EPS_H)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = tid; i < 16u * C; i += EXACT_TG) {
        uint t = i / C, c = i % C;
        half x1 = x2[t * 128u + c];
        half r = sbuf[t] * W16[L.g2 + c];
        act[t * 128u + c] = e4_code_f32_soft(float(x1 * r));
        x2[t * 128u + c] = x1 + W16[L.b2 + c];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // MLP chunks (K32-rounded W1, per-chunk f16-rounded W2 accumulation).
    const uint hid = nc * 32u;
    for (uint ch = 0u; ch < nc; ++ch) {
        for (uint i = tid; i < 512u; i += EXACT_TG) {
            uint t = i >> 5u, j = i & 31u;
            float z = float(W16[L.b1 + ch * 32u + j]);
            device const uchar* ww = W8 + L.w1 + ulong((ch * 32u + j) * C);
            for (uint k0 = 0u; k0 < C; k0 += 32u) {
                float part = 0.0f;
                for (uint k = 0u; k < 32u; ++k) {
                    part += float(e4_to_h_soft(act[t * 128u + k0 + k])) * float(e4_to_h_soft(ww[k0 + k]));
                }
                z = f16r(part + z);
            }
            qbuf[t * 32u + j] = e4_code_f32_soft(float(gelu_poly_h(half(z))));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < 16u * C; i += EXACT_TG) {
            uint t = i / C, c = i % C;
            float s = 0.0f;
            device const uchar* ww = W8 + L.w2 + ulong(c * hid + ch * 32u);
            for (uint j = 0u; j < 32u; ++j) {
                s += float(e4_to_h_soft(qbuf[t * 32u + j])) * float(e4_to_h_soft(ww[j]));
            }
            x2[t * 128u + c] = half(s + float(x2[t * 128u + c]));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
}

kernel void dlss45_layer_exact(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    constant uint& active_layer [[buffer(4)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    const uint l = active_layer;
    constant GpuLayer& L = p.layers[l];
    const uint C = L.c, cin = L.cin, npm = L.npm;
    const uint gW = p.layer_w[l], gH = p.layer_h[l];
    const int sx = int(p.layer_sx[l]), sy = int(p.layer_sy[l]);
    const int X0 = int(tgid.x) * 4 - sx, Y0 = int(tgid.y) * 4 - sy;

    threadgroup half x0buf[16 * 128];
    threadgroup uchar act[16 * 128];
    threadgroup uchar acc[16 * 128];
    threadgroup half x2[16 * 128];
    threadgroup uchar qbuf[16 * 32];
    threadgroup half vbuf[16 * 32];
    threadgroup half sbuf[16 * 16];

    device const uchar* inb = S + p.layer_in[l];
    device const uchar* skipb = S + p.layer_skip[l];
    if (cin > 0u) {
        const uint W2 = gW / 2u, H2 = gH / 2u;
        const int Xb = 8 * (int(tgid.x) >> 1) - sx;
        const int Yb = 8 * (int(tgid.y) >> 1) - sy;
        for (uint i = tid; i < 16u * C; i += EXACT_TG) {
            uint t = i / C, c = i % C;
            int X = X0 + int(t & 3u), Y = Y0 + int(t >> 2u);
            int rx = X - Xb, ry = Y - Yb;
            uint lx = mirror_i(floor_div2(Xb) + (rx >> 1), int(W2));
            uint ly = mirror_i(floor_div2(Yb) + (ry >> 1), int(H2));
            uint q = uint(((ry & 1) << 1) | (rx & 1));
            device const uchar* tok = inb + (ulong(ly) * ulong(W2) + ulong(lx)) * ulong(cin);
            float sum = float(W16[L.expand_b + q * C + c]);
            device const uchar* ew = W8 + L.expand_w + ulong((q * C + c) * cin);
            for (uint k0 = 0u; k0 < cin; k0 += 32u) {
                float part = 0.0f;
                for (uint k = 0u; k < 32u; ++k) {
                    part += float(e4_to_h_soft(tok[k0 + k])) * float(e4_to_h_soft(ew[k0 + k]));
                }
                sum = f16r(part + sum);
            }
            half qv = e4_to_h_soft(e4_code_f32_soft(sum));
            uint sxi = mirror_i(X, int(gW)), syi = mirror_i(Y, int(gH));
            half sk = e4_to_h_soft(skipb[(ulong(syi) * ulong(gW) + ulong(sxi)) * ulong(C) + ulong(c)]);
            x0buf[t * 128u + c] = qv + sk;
        }
    } else {
        for (uint i = tid; i < 16u * C; i += EXACT_TG) {
            uint t = i / C, c = i % C;
            uint mx = mirror_i(X0 + int(t & 3u), int(gW));
            uint my = mirror_i(Y0 + int(t >> 2u), int(gH));
            x0buf[t * 128u + c] = e4_to_h_soft(inb[(ulong(my) * ulong(gW) + ulong(mx)) * ulong(C) + ulong(c)]);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    swin_block_exact_core(x0buf, act, acc, x2, qbuf, vbuf, sbuf, W8, W16, L, tid);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar* outb = S + p.layer_out[l];
    for (uint i = tid; i < 16u * C; i += EXACT_TG) {
        uint t = i / C, c = i % C;
        int X = X0 + int(t & 3u), Y = Y0 + int(t >> 2u);
        uchar code = e4_code_f32_soft(float(x2[t * 128u + c]));
        if (X >= 0 && Y >= 0 && X < int(gW) && Y < int(gH)) {
            outb[(ulong(Y) * ulong(gW) + ulong(X)) * ulong(C) + ulong(c)] = code;
        }
        act[t * 128u + c] = code;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (npm > 0u) {
        const uint fourC = 4u * C;
        const uint mw = gW / 2u, mh = gH / 2u;
        device uchar* mergeb = S + p.layer_merged[l];
        for (uint i = tid; i < 4u * npm; i += EXACT_TG) {
            uint m = i / npm, n = i % npm;
            int mx = 2 * int(tgid.x) + int(m & 1u) - floor_div2(sx);
            int my = 2 * int(tgid.y) + int(m >> 1u) - floor_div2(sy);
            if (mx < 0 || my < 0 || mx >= int(mw) || my >= int(mh)) continue;
            float sum = float(W16[L.merge_b + n]);
            device const uchar* mwgt = W8 + L.merge_w + ulong(n * fourC);
            for (uint q = 0u; q < 4u; ++q) {
                uint tx = 2u * (m & 1u) + (q & 1u);
                uint ty = 2u * (m >> 1u) + (q >> 1u);
                uint t = ty * 4u + tx;
                for (uint k0 = 0u; k0 < C; k0 += 32u) {
                    float part = 0.0f;
                    for (uint k = 0u; k < 32u; ++k) {
                        part += float(e4_to_h_soft(act[t * 128u + k0 + k])) * float(e4_to_h_soft(mwgt[q * C + k0 + k]));
                    }
                    sum = f16r(part + sum);
                }
            }
            mergeb[(ulong(my) * ulong(mw) + ulong(mx)) * ulong(npm) + ulong(n)] =
                e4_code_f32_soft(clamp(sum, -DLSS_TWO_PI, DLSS_TWO_PI));
        }
    }
}

template <typename DepthTex>
static inline void enc0_l_exact_impl(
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
    threadgroup uchar* tg_raw)
{
    const uint sx = p.layer_sx[10];
    const uint sy = p.layer_sy[10];
    const int X0 = int(tgid.x) * 4 - int(sx);
    const int Y0 = int(tgid.y) * 4 - int(sy);

    // 14,656 B total (16-byte aligned partitions of tg_raw).
    threadgroup half* x0buf = reinterpret_cast<threadgroup half*>(tg_raw);
    threadgroup uchar* act = tg_raw + 4096;
    threadgroup uchar* acc = tg_raw + 6144;
    threadgroup half* x2 = reinterpret_cast<threadgroup half*>(tg_raw + 8192);
    threadgroup uchar* qbuf = tg_raw + 12288;
    threadgroup half* vbuf = reinterpret_cast<threadgroup half*>(tg_raw + 12800);
    threadgroup half* sbuf = reinterpret_cast<threadgroup half*>(tg_raw + 13824);
    threadgroup uchar* fe = tg_raw + 14336;

    if (tid < 16u) {
        uchar f20[20];
        gather_enc0_pixel(
            p, S, W16, colorTex, depthTex, motionTex,
            prevMvTex, halfPrevTex, featPrevTex,
            mvAOut, mvBOut, mvCOut,
            X0 + int(tid & 3u), Y0 + int(tid >> 2u), (tgid.y & 1u) == 0u, f20);
        for (uint a = 0u; a < 20u; ++a) fe[tid * 20u + a] = f20[a];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint i = tid; i < 16u * 32u; i += EXACT_TG) {
        uint t = i >> 5u, n = i & 31u;
        float sum = float(W16[p.emb_b1 + n]);
        device const uchar* ww = W8 + p.emb_w1 + ulong(n * 32u);
        for (uint a = 0u; a < 20u; ++a) {
            sum += float(e4_to_h_soft(fe[t * 20u + a])) * float(e4_to_h_soft(ww[a]));
        }
        act[t * 128u + n] = e4_code_f32_soft(max(f16r(sum), 0.0f));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = tid; i < 16u * 32u; i += EXACT_TG) {
        uint t = i >> 5u, n = i & 31u;
        float sum = float(W16[p.emb_b2 + n]);
        device const uchar* ww = W8 + p.emb_w2 + ulong(n * 32u);
        for (uint a = 0u; a < 32u; ++a) {
            sum += float(e4_to_h_soft(act[t * 128u + a])) * float(e4_to_h_soft(ww[a]));
        }
        x0buf[t * 128u + n] = half(sum);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    constant GpuLayer& L = p.layers[10];
    swin_block_exact_core(x0buf, act, acc, x2, qbuf, vbuf, sbuf, W8, W16, L, tid);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar* skipb = S + p.o_skipl;
    for (uint i = tid; i < 16u * 32u; i += EXACT_TG) {
        uint t = i >> 5u, c = i & 31u;
        int X = X0 + int(t & 3u), Y = Y0 + int(t >> 2u);
        uchar code = e4_code_f32_soft(float(x2[t * 128u + c]));
        if (X >= 0 && Y >= 0 && X < int(p.gw) && Y < int(p.gh)) {
            skipb[(ulong(Y) * ulong(p.gw) + ulong(X)) * 32ul + ulong(c)] = code;
        }
        act[t * 128u + c] = code;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar* mergeb = S + p.o_tokens0;
    for (uint i = tid; i < 4u * 64u; i += EXACT_TG) {
        uint m = i >> 6u, n = i & 63u;
        int mx = 2 * int(tgid.x) + int(m & 1u) - int(sx >> 1u);
        int my = 2 * int(tgid.y) + int(m >> 1u) - int(sy >> 1u);
        if (mx < 0 || my < 0 || mx >= int(p.tw) || my >= int(p.th)) continue;
        float sum = float(W16[L.merge_b + n]);
        device const uchar* mwgt = W8 + L.merge_w + ulong(n * 128u);
        for (uint q = 0u; q < 4u; ++q) {
            uint t = (2u * (m >> 1u) + (q >> 1u)) * 4u + (2u * (m & 1u) + (q & 1u));
            float part = 0.0f;
            for (uint k = 0u; k < 32u; ++k) {
                part += float(e4_to_h_soft(act[t * 128u + k])) * float(e4_to_h_soft(mwgt[q * 32u + k]));
            }
            sum = f16r(part + sum);
        }
        mergeb[(ulong(my) * ulong(p.tw) + ulong(mx)) * 64ul + ulong(n)] =
            e4_code_f32_soft(clamp(sum, -DLSS_TWO_PI, DLSS_TWO_PI));
    }
}

kernel void dlss45_enc0_l_exact_f(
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
    threadgroup uint4 tg_v[14656 / 16];
    enc0_l_exact_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_enc0_l_exact_d(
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
    threadgroup uint4 tg_v[14656 / 16];
    enc0_l_exact_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_dec0_l_exact(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8 [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    const uint sx = p.layer_sx[11];
    const uint sy = p.layer_sy[11];
    const int X0 = int(tgid.x) * 4 - int(sx);
    const int Y0 = int(tgid.y) * 4 - int(sy);
    const int Xb = 8 * (int(tgid.x) >> 1) - int(sx);
    const int Yb = 8 * (int(tgid.y) >> 1) - int(sy);

    threadgroup half x0buf[16 * 128];
    threadgroup uchar act[16 * 128];
    threadgroup uchar acc[16 * 128];
    threadgroup half x2[16 * 128];
    threadgroup uchar qbuf[16 * 32];
    threadgroup half vbuf[16 * 32];
    threadgroup half sbuf[16 * 16];

    constant GpuLayer& L = p.layers[11];
    device const uchar* inb = S + p.o_dec1;
    device const uchar* skipb = S + p.o_skipl;
    for (uint i = tid; i < 16u * 32u; i += EXACT_TG) {
        uint t = i >> 5u, c = i & 31u;
        int X = X0 + int(t & 3u), Y = Y0 + int(t >> 2u);
        int rx = X - Xb, ry = Y - Yb;
        uint lx = mirror_i(floor_div2(Xb) + (rx >> 1), int(p.tw));
        uint ly = mirror_i(floor_div2(Yb) + (ry >> 1), int(p.th));
        uint q = uint(((ry & 1) << 1) | (rx & 1));
        device const uchar* tok = inb + (ulong(ly) * ulong(p.tw) + ulong(lx)) * 64ul;
        float sum = float(W16[L.expand_b + q * 32u + c]);
        device const uchar* ew = W8 + L.expand_w + ulong((q * 32u + c) * 64u);
        for (uint k0 = 0u; k0 < 64u; k0 += 32u) {
            float part = 0.0f;
            for (uint k = 0u; k < 32u; ++k) {
                part += float(e4_to_h_soft(tok[k0 + k])) * float(e4_to_h_soft(ew[k0 + k]));
            }
            sum = f16r(part + sum);
        }
        half qv = e4_to_h_soft(e4_code_f32_soft(sum));
        uint sxi = mirror_i(X, int(p.gw)), syi = mirror_i(Y, int(p.gh));
        half sk = e4_to_h_soft(skipb[(ulong(syi) * ulong(p.gw) + ulong(sxi)) * 32ul + ulong(c)]);
        x0buf[t * 128u + c] = qv + sk;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    swin_block_exact_core(x0buf, act, acc, x2, qbuf, vbuf, sbuf, W8, W16, L, tid);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (tid < 16u) {
        int X = X0 + int(tid & 3u), Y = Y0 + int(tid >> 2u);
        if (X >= 0 && Y >= 0 && X < int(p.render_w) && Y < int(p.render_h)) {
            half v[32];
            for (uint c = 0u; c < 32u; ++c) v[c] = x2[tid * 128u + c];
            dec0_l_write_pixel(p, uint2(X, Y), v, featOut, gateOut, mixOut, covOut);
        }
    }
}

// ===========================================================================
// Shared SIMD helpers for MPP Fast (FP8) and Half (FP16) paths
// ===========================================================================
#if defined(__HAVE_TENSOR__)

static inline uint win_tok_from_xy(uint lx, uint ly) {
    return ((ly >> 2u) << 5u) | ((lx >> 2u) << 4u) | ((ly & 3u) << 2u) | (lx & 3u);
}

// In-place 16x16 softmax (exp_trick) for one window, executed by 1 simdgroup.
// All 32 lanes active: 4 rows simultaneously (lane >> 3), 8 pairs/row (lane & 7).
static inline void softmax_16x16_sg(
    threadgroup half* scores,
    device const half* bias,
    uint lane)
{
    const uint r_off = lane >> 3u;
    const uint p_idx = lane & 7u;
    const uint c_even = p_idx * 2u;
    for (uint r0 = 0u; r0 < 16u; r0 += 4u) {
        uint r = r0 + r_off;
        uint idx = r * 16u + c_even;
        half se = scores[idx] + bias[idx];
        half so = scores[idx + 1u] + bias[idx + 1u];
        half2 w = softmax_exp_pair(se, so);
        half s = w.x + w.y;
        s = s + simd_shuffle_xor(s, 4u);
        s = s + simd_shuffle_xor(s, 1u);
        s = s + simd_shuffle_xor(s, 2u);
        half inv = half(1.0f / float(s));
        scores[idx] = w.x * inv;
        scores[idx + 1u] = w.y * inv;
    }
}

#endif

// ===========================================================================
// Fast mode: Metal 4.1 MPP FP8 E4M3 matmul2d
// Fused 8x8 block = 64 tokens (4 window-major 4x4 windows), 128 threads = 4 SGs
// ===========================================================================
#if defined(__HAVE_METAL_FP8_E4M3_FORMAT_TYPE__)

template <int C, int HEADS, int NC>
static inline void swin_block_fast_core(
    threadgroup uchar* base,
    device uchar* W8,
    device const half* W16,
    constant GpuLayer& L,
    uint tid,
    uint sgid,
    uint lane)
{
    // Partition `base` (size 64*C*2 + 64*C + 6144 bytes, 16-byte aligned):
    //   x_res: [64][C] half  at 0
    //   h_e4:  [64][C] uchar at 64*C*2
    //   tmp:   6144 bytes    at 64*C*3  (tmp0 = 0..2048, tmp1 = 2048..6144)
    constexpr int X_BYTES = 64 * C * 2;
    constexpr int H_BYTES = 64 * C;
    constexpr int C_PER_LANE = C / 32;
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup uchar* h_e4 = base + X_BYTES;
    threadgroup uchar* tmp = base + X_BYTES + H_BYTES;
    threadgroup half* tmp_h0 = reinterpret_cast<threadgroup half*>(tmp);
    threadgroup half* tmp_h1 = reinterpret_cast<threadgroup half*>(tmp + 2048);

    // 1. RMSNorm 1 -> h_e4, and add bo to x_res.
    {
        half g_reg[C_PER_LANE];
        half b_reg[C_PER_LANE];
        for (int k = 0; k < C_PER_LANE; ++k) {
            uint c = uint(k * 32) + lane;
            g_reg[k] = W16[L.g1 + c];
            b_reg[k] = W16[L.bo + c];
        }
        for (uint t0 = 0u; t0 < 16u; ++t0) {
            uint tok = sgid * 16u + t0;
            threadgroup half* xr = x_res + tok * uint(C);
            threadgroup uchar* hr = h_e4 + tok * uint(C);
            float ss = 0.0f;
            half xv[C_PER_LANE];
            for (int k = 0; k < C_PER_LANE; ++k) {
                half v = xr[uint(k * 32) + lane];
                xv[k] = v;
                ss = fma(float(v), float(v), ss);
            }
            ss = simd_sum(ss);
            half inv = half(1.0f / sqrt(float(half(ss) + DLSS_RMS_EPS_H)));
            for (int k = 0; k < C_PER_LANE; ++k) {
                uint c = uint(k * 32) + lane;
                hr[c] = pack_e4_1(xv[k] * (inv * g_reg[k]));
                xr[c] = xv[k] + b_reg[k];
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 2. Multi-head window attention + per-head Wo accumulation into x_res.
    auto tH = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        h_e4, dextents<int, 2>(C, 64));
    auto tTmp1 = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(
        tmp_h1, dextents<int, 2>(32, 64));
    auto tTmp0E4 = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        tmp, dextents<int, 2>(32, 64));
    auto tXres = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(
        x_res, dextents<int, 2>(C, 64));

    constexpr auto d_qv = tensor_ops::matmul2d_descriptor(
        64, 32, C, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        16, 16, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        16, 32, 16, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_wo = tensor_ops::matmul2d_descriptor(
        64, C, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    tensor_ops::matmul2d<d_qv, execution_simdgroups<4>> op_qv;
    tensor_ops::matmul2d<d_s, execution_simdgroups<1>> op_s;
    tensor_ops::matmul2d<d_o, execution_simdgroups<1>> op_o;
    tensor_ops::matmul2d<d_wo, execution_simdgroups<4>> op_wo;

    threadgroup const half4* tmp1_h4 = reinterpret_cast<threadgroup const half4*>(tmp_h1);
    threadgroup uchar4* tmp0_u4 = reinterpret_cast<threadgroup uchar4*>(tmp);

    for (int h = 0; h < HEADS; ++h) {
        // Q_h: [64, C] x [32, C]^T -> tmp1 (4 KB) -> pack to tmp0 (2 KB E4).
        auto tWq = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.q + ulong(h * 32 * C), dextents<int, 2>(C, 32));
        op_qv.run(tH, tWq, tTmp1);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < 512u; i += 128u) {
            tmp0_u4[i] = pack_e4(tmp1_h4[i]);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        // V_h: [64, C] x [32, C]^T -> tmp1 (4 KB half).
        auto tWv = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.v + ulong(h * 32 * C), dextents<int, 2>(C, 32));
        op_qv.run(tH, tWv, tTmp1);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        // Per-simdgroup attention on window `sgid`:
        //   q_e4[sgid] at tmp[sgid*512 .. +512]
        //   v_h[sgid]  at tmp_h1[sgid*512 .. +512] (1024 B)
        {
            auto tQw = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
                tmp + sgid * 512u, dextents<int, 2>(32, 16));
            auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQw), decltype(tQw), half>();
            op_s.run(tQw, tQw, cS);
            simdgroup_barrier(mem_flags::mem_threadgroup);

            threadgroup half* sw = tmp_h0 + sgid * 256u;
            auto tSw = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(sw, dextents<int, 2>(16, 16));
            cS.store(tSw);
            simdgroup_barrier(mem_flags::mem_threadgroup);

            softmax_16x16_sg(sw, W16 + L.attn_bias + uint(h * 256), lane);
            simdgroup_barrier(mem_flags::mem_threadgroup);

            threadgroup half* vw = tmp_h1 + sgid * 512u;
            auto tVw = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(vw, dextents<int, 2>(32, 16));
            auto cO = op_o.template get_destination_cooperative_tensor<decltype(tSw), decltype(tVw), half>();
            op_o.run(tSw, tVw, cO);
            simdgroup_barrier(mem_flags::mem_threadgroup);

            cO.store(tVw);
            simdgroup_barrier(mem_flags::mem_threadgroup);

            threadgroup const half4* ow4 = reinterpret_cast<threadgroup const half4*>(vw);
            threadgroup uchar4* oe4 = reinterpret_cast<threadgroup uchar4*>(tmp + sgid * 512u);
            for (uint i = lane; i < 128u; i += 32u) {
                oe4[i] = pack_e4(ow4[i]);
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        // x_res += O_h @ W_o[h]^T
        auto tWo = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.wo + ulong(h * C * 32), dextents<int, 2>(32, C));
        op_wo.run(tTmp0E4, tWo, tXres);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    // 3. RMSNorm 2 -> h_e4, and add b2 to x_res.
    {
        half g_reg[C_PER_LANE];
        half b_reg[C_PER_LANE];
        for (int k = 0; k < C_PER_LANE; ++k) {
            uint c = uint(k * 32) + lane;
            g_reg[k] = W16[L.g2 + c];
            b_reg[k] = W16[L.b2 + c];
        }
        for (uint t0 = 0u; t0 < 16u; ++t0) {
            uint tok = sgid * 16u + t0;
            threadgroup half* xr = x_res + tok * uint(C);
            threadgroup uchar* hr = h_e4 + tok * uint(C);
            float ss = 0.0f;
            half xv[C_PER_LANE];
            for (int k = 0; k < C_PER_LANE; ++k) {
                half v = xr[uint(k * 32) + lane];
                xv[k] = v;
                ss = fma(float(v), float(v), ss);
            }
            ss = simd_sum(ss);
            half inv = half(1.0f / sqrt(float(half(ss) + DLSS_RMS_EPS_H)));
            for (int k = 0; k < C_PER_LANE; ++k) {
                uint c = uint(k * 32) + lane;
                hr[c] = pack_e4_1(xv[k] * (inv * g_reg[k]));
                xr[c] = xv[k] + b_reg[k];
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // 4. MLP chunks (32 hidden channels per chunk, exact per-chunk f16 accumulation).
    constexpr int HID = NC * 32;
    auto tW2All = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
        W8 + L.w2, dextents<int, 2>(HID, C));
    for (int ch = 0; ch < NC; ++ch) {
        auto tW1 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.w1 + ulong(ch * 32 * C), dextents<int, 2>(C, 32));
        op_qv.run(tH, tW1, tTmp1);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        device const half4* b1_4 = reinterpret_cast<device const half4*>(W16 + L.b1 + uint(ch * 32));
        for (uint i = tid; i < 512u; i += 128u) {
            tmp0_u4[i] = pack_e4(gelu_poly_h4(tmp1_h4[i] + b1_4[i & 7u]));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto sW2 = tW2All.slice(ch * 32, 0);
        op_wo.run(tTmp0E4, sW2, tXres);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
}

template <int C, int HEADS, int NC, int NPM, int CIN>
static inline void layer_fast_impl(
    constant Dlss45Params& p,
    device const uchar* W8_c,
    device uchar* S,
    device const half* W16,
    uint layer_idx,
    uint2 tgid,
    uint tid,
    uint sgid,
    uint lane,
    threadgroup uchar* base)
{
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    device uchar* W8 = const_cast<device uchar*>(W8_c);

    constant GpuLayer& L = p.layers[layer_idx];
    const uint gW = p.layer_w[layer_idx], gH = p.layer_h[layer_idx];
    const int sx = int(p.layer_sx[layer_idx]), sy = int(p.layer_sy[layer_idx]);
    const int Xb = int(tgid.x) * 8 - sx, Yb = int(tgid.y) * 8 - sy;

    device const uchar* inb = S + p.layer_in[layer_idx];
    device const uchar* skipb = S + p.layer_skip[layer_idx];

    if constexpr (CIN > 0) {
        threadgroup uchar* low_e4 = base + 64 * C * 3;
        threadgroup half* exp_h = reinterpret_cast<threadgroup half*>(low_e4 + 2048);
        const uint W2 = gW >> 1u, H2 = gH >> 1u;
        const int lx0 = Xb >> 1, ly0 = Yb >> 1;
        for (uint i = tid; i < uint(16 * CIN / 4); i += 128u) {
            uint m = i / uint(CIN / 4);
            uint c4 = i % uint(CIN / 4);
            uint gx = mirror_i(lx0 + int(m & 3u), int(W2));
            uint gy = mirror_i(ly0 + int(m >> 2u), int(H2));
            reinterpret_cast<threadgroup uchar4*>(low_e4)[i] =
                *reinterpret_cast<device const uchar4*>(inb + (ulong(gy) * ulong(W2) + ulong(gx)) * ulong(CIN) + ulong(c4 * 4u));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto tLow = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            low_e4, dextents<int, 2>(CIN, 16));
        auto tExp = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(
            exp_h, dextents<int, 2>(C, 16));
        constexpr auto d_exp = tensor_ops::matmul2d_descriptor(
            16, C, CIN, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
        tensor_ops::matmul2d<d_exp, execution_simdgroups<4>> op_exp;

        for (int q = 0; q < 4; ++q) {
            auto tWexp = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
                W8 + L.expand_w + ulong(q * C * CIN), dextents<int, 2>(CIN, C));
            op_exp.run(tLow, tWexp, tExp);
            threadgroup_barrier(mem_flags::mem_threadgroup);

            device const half4* eb4 = reinterpret_cast<device const half4*>(W16 + L.expand_b + uint(q * C));
            threadgroup const half4* eh4 = reinterpret_cast<threadgroup const half4*>(exp_h);
            uint qx = uint(q & 1), qy = uint(q >> 1);
            for (uint i = tid; i < uint(16 * C / 4); i += 128u) {
                uint m = i / uint(C / 4);
                uint c4 = i % uint(C / 4);
                uint lx = (m & 3u) * 2u + qx;
                uint ly = (m >> 2u) * 2u + qy;
                uint tok = win_tok_from_xy(lx, ly);
                uint gx = mirror_i(Xb + int(lx), int(gW));
                uint gy = mirror_i(Yb + int(ly), int(gH));
                uchar4 sk_raw = *reinterpret_cast<device const uchar4*>(
                    skipb + (ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c4 * 4u));
                half4 qv = e4_rt_h4(eh4[i] + eb4[c4]);
                reinterpret_cast<threadgroup half4*>(x_res)[tok * uint(C / 4) + c4] = qv + unpack_e4(sk_raw);
            }
            threadgroup_barrier(mem_flags::mem_threadgroup);
        }
    } else {
        for (uint i = tid; i < uint(64 * C / 4); i += 128u) {
            uint tok = i / uint(C / 4);
            uint c4 = i % uint(C / 4);
            uint w = tok >> 4u, r = tok & 15u;
            uint lx = (w & 1u) * 4u + (r & 3u);
            uint ly = (w >> 1u) * 4u + (r >> 2u);
            uint gx = mirror_i(Xb + int(lx), int(gW));
            uint gy = mirror_i(Yb + int(ly), int(gH));
            uchar4 raw = *reinterpret_cast<device const uchar4*>(
                inb + (ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c4 * 4u));
            reinterpret_cast<threadgroup half4*>(x_res)[i] = unpack_e4(raw);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    swin_block_fast_core<C, HEADS, NC>(base, W8, W16, L, tid, sgid, lane);

    // Publish FP8 output (and rearrange into h_e4 for patch merge if NPM > 0).
    device uchar* outb = S + p.layer_out[layer_idx];
    threadgroup uchar4* merge_in4 = reinterpret_cast<threadgroup uchar4*>(base + 64 * C * 2);
    threadgroup const half4* xr4 = reinterpret_cast<threadgroup const half4*>(x_res);
    for (uint i = tid; i < uint(64 * C / 4); i += 128u) {
        uint tok = i / uint(C / 4);
        uint c4 = i % uint(C / 4);
        uint w = tok >> 4u, r = tok & 15u;
        uint lx = (w & 1u) * 4u + (r & 3u);
        uint ly = (w >> 1u) * 4u + (r >> 2u);
        uchar4 code = pack_e4(xr4[i]);
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(gW) && gy < int(gH)) {
            *reinterpret_cast<device uchar4*>(
                outb + (ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c4 * 4u)) = code;
        }
        if constexpr (NPM > 0) {
            uint m = (ly >> 1u) * 4u + (lx >> 1u);
            uint q = (ly & 1u) * 2u + (lx & 1u);
            merge_in4[m * uint(C) + q * uint(C / 4) + c4] = code;
        }
    }

    if constexpr (NPM > 0) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        auto tMin = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            base + 64 * C * 2, dextents<int, 2>(4 * C, 16));
        auto tWm = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.merge_w, dextents<int, 2>(4 * C, NPM));
        auto tMout = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(
            x_res, dextents<int, 2>(NPM, 16));
        constexpr auto d_m = tensor_ops::matmul2d_descriptor(
            16, NPM, 4 * C, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
        tensor_ops::matmul2d<d_m, execution_simdgroups<4>> op_m;
        op_m.run(tMin, tWm, tMout);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        device uchar* mergeb = S + p.layer_merged[layer_idx];
        device const half4* mb4 = reinterpret_cast<device const half4*>(W16 + L.merge_b);
        const uint mw = gW >> 1u, mh = gH >> 1u;
        const int mx0 = Xb >> 1, my0 = Yb >> 1;
        for (uint i = tid; i < uint(16 * NPM / 4); i += 128u) {
            uint m = i / uint(NPM / 4);
            uint n4 = i % uint(NPM / 4);
            int mx = mx0 + int(m & 3u), my = my0 + int(m >> 2u);
            if (mx >= 0 && my >= 0 && mx < int(mw) && my < int(mh)) {
                half4 v = clamp(xr4[i] + mb4[n4], half4(-DLSS_TWO_PI_H), half4(DLSS_TWO_PI_H));
                *reinterpret_cast<device uchar4*>(
                    mergeb + (ulong(my) * ulong(mw) + ulong(mx)) * ulong(NPM) + ulong(n4 * 4u)) = pack_e4(v);
            }
        }
    }
}

#define DLSS_DEF_FAST_LAYER(NAME, C, H, NC, NPM, CIN) \
kernel void dlss45_layer_fast_##NAME( \
    constant Dlss45Params& p [[buffer(0)]], \
    device const uchar* W8 [[buffer(1)]], \
    device uchar* S [[buffer(2)]], \
    device const half* W16 [[buffer(3)]], \
    constant uint& active_layer [[buffer(4)]], \
    uint2 tgid [[threadgroup_position_in_grid]], \
    uint tid [[thread_index_in_threadgroup]], \
    uint sgid [[simdgroup_index_in_threadgroup]], \
    uint lane [[thread_index_in_simdgroup]]) \
{ \
    threadgroup uint4 tg_v[(64 * (C) * 3 + 6144) / 16]; \
    layer_fast_impl<C, H, NC, NPM, CIN>(p, W8, S, W16, active_layer, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v)); \
}

DLSS_DEF_FAST_LAYER(enc1, 64, 2, 8, 96, 0)
DLSS_DEF_FAST_LAYER(enc2, 96, 4, 12, 128, 0)
DLSS_DEF_FAST_LAYER(tube, 128, 4, 16, 0, 0)
DLSS_DEF_FAST_LAYER(dec2, 96, 4, 12, 0, 128)
DLSS_DEF_FAST_LAYER(dec1, 64, 2, 8, 0, 96)
#undef DLSS_DEF_FAST_LAYER

template <typename DepthTex>
static inline void enc0_l_fast_impl(
    constant Dlss45Params& p,
    device const uchar* W8_c,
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
    uint sgid,
    uint lane,
    threadgroup uchar* base)
{
    constexpr int C = 32;
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup uchar* h_e4 = base + 64 * C * 2;
    threadgroup uchar* tmp = base + 64 * C * 3;
    threadgroup half* tmp_h1 = reinterpret_cast<threadgroup half*>(tmp + 2048);
    device uchar* W8 = const_cast<device uchar*>(W8_c);

    const uint sx = p.layer_sx[10], sy = p.layer_sy[10];
    const int Xb = int(tgid.x) * 8 - int(sx), Yb = int(tgid.y) * 8 - int(sy);

    if (tid < 64u) {
        uint lx = tid & 7u, ly = tid >> 3u;
        uchar f20[20];
        gather_enc0_pixel(
            p, S, W16, colorTex, depthTex, motionTex,
            prevMvTex, halfPrevTex, featPrevTex,
            mvAOut, mvBOut, mvCOut,
            Xb + int(lx), Yb + int(ly), ly < 4u, f20);
        uint tok = win_tok_from_xy(lx, ly);
        threadgroup uchar* dst = tmp + tok * 32u;
        for (uint a = 0u; a < 20u; ++a) dst[a] = f20[a];
        for (uint a = 20u; a < 32u; ++a) dst[a] = uchar(0u);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Embedding: 64x32x32 -> +b1 -> ReLU -> E4 -> 64x32x32 -> +b2 -> x_res.
    auto tFe = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(tmp, dextents<int, 2>(32, 64));
    auto tEw1 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(W8 + p.emb_w1, dextents<int, 2>(32, 32));
    auto tZ = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp_h1, dextents<int, 2>(32, 64));
    constexpr auto d_e = tensor_ops::matmul2d_descriptor(
        64, 32, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_e, execution_simdgroups<4>> op_e;
    op_e.run(tFe, tEw1, tZ);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half4* b1_4 = reinterpret_cast<device const half4*>(W16 + p.emb_b1);
    threadgroup const half4* z4 = reinterpret_cast<threadgroup const half4*>(tmp_h1);
    threadgroup uchar4* he4 = reinterpret_cast<threadgroup uchar4*>(h_e4);
    for (uint i = tid; i < 512u; i += 128u) {
        he4[i] = pack_e4(max(z4[i] + b1_4[i & 7u], half4(0.0h)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tHe = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(h_e4, dextents<int, 2>(32, 64));
    auto tEw2 = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(W8 + p.emb_w2, dextents<int, 2>(32, 32));
    auto tX = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(32, 64));
    op_e.run(tHe, tEw2, tX);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half4* b2_4 = reinterpret_cast<device const half4*>(W16 + p.emb_b2);
    threadgroup half4* xr4 = reinterpret_cast<threadgroup half4*>(x_res);
    for (uint i = tid; i < 512u; i += 128u) {
        xr4[i] = xr4[i] + b2_4[i & 7u];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    constant GpuLayer& L = p.layers[10];
    swin_block_fast_core<32, 2, 4>(base, W8, W16, L, tid, sgid, lane);

    device uchar* skipb = S + p.o_skipl;
    for (uint i = tid; i < 512u; i += 128u) {
        uint tok = i >> 3u, c4 = i & 7u;
        uint w = tok >> 4u, r = tok & 15u;
        uint lx = (w & 1u) * 4u + (r & 3u), ly = (w >> 1u) * 4u + (r >> 2u);
        uchar4 code = pack_e4(xr4[i]);
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(p.gw) && gy < int(p.gh)) {
            *reinterpret_cast<device uchar4*>(skipb + (ulong(gy) * ulong(p.gw) + ulong(gx)) * 32ul + ulong(c4 * 4u)) = code;
        }
        uint m = (ly >> 1u) * 4u + (lx >> 1u);
        uint q = (ly & 1u) * 2u + (lx & 1u);
        he4[m * 32u + q * 8u + c4] = code;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tMin = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(h_e4, dextents<int, 2>(128, 16));
    auto tWm = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(W8 + L.merge_w, dextents<int, 2>(128, 64));
    auto tMout = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(64, 16));
    constexpr auto d_m = tensor_ops::matmul2d_descriptor(
        16, 64, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_m, execution_simdgroups<4>> op_m;
    op_m.run(tMin, tWm, tMout);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar* mergeb = S + p.o_tokens0;
    device const half4* mb4 = reinterpret_cast<device const half4*>(W16 + L.merge_b);
    const int mx0 = Xb >> 1, my0 = Yb >> 1;
    for (uint i = tid; i < 256u; i += 128u) {
        uint m = i >> 4u, n4 = i & 15u;
        int mx = mx0 + int(m & 3u), my = my0 + int(m >> 2u);
        if (mx >= 0 && my >= 0 && mx < int(p.tw) && my < int(p.th)) {
            half4 v = clamp(xr4[i] + mb4[n4], half4(-DLSS_TWO_PI_H), half4(DLSS_TWO_PI_H));
            *reinterpret_cast<device uchar4*>(mergeb + (ulong(my) * ulong(p.tw) + ulong(mx)) * 64ul + ulong(n4 * 4u)) = pack_e4(v);
        }
    }
}

kernel void dlss45_enc0_l_fast_f(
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
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    threadgroup uint4 tg_v[(64 * 32 * 3 + 6144) / 16];
    enc0_l_fast_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_enc0_l_fast_d(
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
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    threadgroup uint4 tg_v[(64 * 32 * 3 + 6144) / 16];
    enc0_l_fast_impl(p, W8, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_dec0_l_fast(
    constant Dlss45Params& p [[buffer(0)]],
    device const uchar* W8_c [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    constexpr int C = 32;
    constexpr int CIN = 64;
    constexpr int TG_BYTES = 64 * C * 3 + 6144; // 12 KB
    threadgroup uint4 tg_v[TG_BYTES / 16];
    threadgroup uchar* base = reinterpret_cast<threadgroup uchar*>(tg_v);
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup uchar* low_e4 = base + 64 * C * 3;
    threadgroup half* exp_h = reinterpret_cast<threadgroup half*>(low_e4 + 2048);
    device uchar* W8 = const_cast<device uchar*>(W8_c);

    constant GpuLayer& L = p.layers[11];
    const uint sx = p.layer_sx[11], sy = p.layer_sy[11];
    const int Xb = int(tgid.x) * 8 - int(sx), Yb = int(tgid.y) * 8 - int(sy);
    const int lx0 = Xb >> 1, ly0 = Yb >> 1;
    device const uchar* inb = S + p.o_dec1;
    device const uchar* skipb = S + p.o_skipl;

    for (uint i = tid; i < 256u; i += 128u) {
        uint m = i >> 4u, c4 = i & 15u;
        uint gx = mirror_i(lx0 + int(m & 3u), int(p.tw));
        uint gy = mirror_i(ly0 + int(m >> 2u), int(p.th));
        reinterpret_cast<threadgroup uchar4*>(low_e4)[i] =
            *reinterpret_cast<device const uchar4*>(inb + (ulong(gy) * ulong(p.tw) + ulong(gx)) * 64ul + ulong(c4 * 4u));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tLow = tensor<threadgroup metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(low_e4, dextents<int, 2>(CIN, 16));
    auto tExp = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(exp_h, dextents<int, 2>(C, 16));
    constexpr auto d_exp = tensor_ops::matmul2d_descriptor(
        16, C, CIN, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_exp, execution_simdgroups<4>> op_exp;

    for (int q = 0; q < 4; ++q) {
        auto tWexp = tensor<device metal_fp8_e4m3_format, dextents<int, 2>, tensor_inline>(
            W8 + L.expand_w + ulong(q * C * CIN), dextents<int, 2>(CIN, C));
        op_exp.run(tLow, tWexp, tExp);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        device const half4* eb4 = reinterpret_cast<device const half4*>(W16 + L.expand_b + uint(q * C));
        threadgroup const half4* eh4 = reinterpret_cast<threadgroup const half4*>(exp_h);
        uint qx = uint(q & 1), qy = uint(q >> 1);
        for (uint i = tid; i < 128u; i += 128u) {
            uint m = i >> 3u, c4 = i & 7u;
            uint lx = (m & 3u) * 2u + qx, ly = (m >> 2u) * 2u + qy;
            uint tok = win_tok_from_xy(lx, ly);
            uint gx = mirror_i(Xb + int(lx), int(p.gw));
            uint gy = mirror_i(Yb + int(ly), int(p.gh));
            uchar4 sk_raw = *reinterpret_cast<device const uchar4*>(
                skipb + (ulong(gy) * ulong(p.gw) + ulong(gx)) * 32ul + ulong(c4 * 4u));
            reinterpret_cast<threadgroup half4*>(x_res)[tok * 8u + c4] = e4_rt_h4(eh4[i] + eb4[c4]) + unpack_e4(sk_raw);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    swin_block_fast_core<32, 2, 4>(base, W8, W16, L, tid, sgid, lane);

    if (tid < 64u) {
        uint lx = tid & 7u, ly = tid >> 3u;
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(p.render_w) && gy < int(p.render_h)) {
            uint tok = win_tok_from_xy(lx, ly);
            half v[32];
            for (uint c = 0u; c < 32u; ++c) v[c] = x_res[tok * 32u + c];
            dec0_l_write_pixel(p, uint2(gx, gy), v, featOut, gateOut, mixOut, covOut);
        }
    }
}
#endif // __HAVE_METAL_FP8_E4M3_FORMAT_TYPE__

// ===========================================================================
// Half mode: Metal 4.0+ MPP half matmul2d (fallback when FP8 type is absent)
// `W8` buffer holds widened exact binary16 weights (element index == byte index).
// ===========================================================================
#if defined(__HAVE_TENSOR__)

template <int M, int SG, int C, int HEADS, int NC>
static inline void swin_block_half_core(
    threadgroup uchar* base,
    device half* WH,
    device const half* W16,
    constant GpuLayer& L,
    uint tid,
    uint sgid,
    uint lane)
{
    // x_res: [M][C] half at 0
    // h_h:   [M][C] half at M*C*2
    // tmp0:  [M][32] half at M*C*4
    // tmp1:  [M][32] half at M*C*4 + M*64
    constexpr int X_BYTES = M * C * 2;
    constexpr int TMP_SLOT = M * 32; // half elements
    constexpr int C_PER_LANE = C / 32;
    constexpr int TOK_PER_SG = M / SG;
    constexpr uint NTHREADS = uint(SG * 32);
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup half* h_h = reinterpret_cast<threadgroup half*>(base + X_BYTES);
    threadgroup half* tmp0 = reinterpret_cast<threadgroup half*>(base + 2 * X_BYTES);
    threadgroup half* tmp1 = tmp0 + TMP_SLOT;

    {
        half g_reg[C_PER_LANE], b_reg[C_PER_LANE];
        for (int k = 0; k < C_PER_LANE; ++k) {
            uint c = uint(k * 32) + lane;
            g_reg[k] = W16[L.g1 + c];
            b_reg[k] = W16[L.bo + c];
        }
        for (uint t0 = 0u; t0 < uint(TOK_PER_SG); ++t0) {
            uint tok = sgid * uint(TOK_PER_SG) + t0;
            threadgroup half* xr = x_res + tok * uint(C);
            threadgroup half* hr = h_h + tok * uint(C);
            float ss = 0.0f;
            half xv[C_PER_LANE];
            for (int k = 0; k < C_PER_LANE; ++k) {
                half v = xr[uint(k * 32) + lane];
                xv[k] = v;
                ss = fma(float(v), float(v), ss);
            }
            ss = simd_sum(ss);
            half inv = half(1.0f / sqrt(float(half(ss) + DLSS_RMS_EPS_H)));
            for (int k = 0; k < C_PER_LANE; ++k) {
                uint c = uint(k * 32) + lane;
                hr[c] = e4_to_h_soft(e4_code_f32_soft(float(xv[k] * (inv * g_reg[k]))));
                xr[c] = xv[k] + b_reg[k];
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tH = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_h, dextents<int, 2>(C, M));
    auto tT0 = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp0, dextents<int, 2>(32, M));
    auto tT1 = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp1, dextents<int, 2>(32, M));
    auto tXres = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(C, M));

    constexpr auto d_qv = tensor_ops::matmul2d_descriptor(
        M, 32, C, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_s = tensor_ops::matmul2d_descriptor(
        16, 16, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_o = tensor_ops::matmul2d_descriptor(
        16, 32, 16, false, false, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    constexpr auto d_wo = tensor_ops::matmul2d_descriptor(
        M, C, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply_accumulate);
    tensor_ops::matmul2d<d_qv, execution_simdgroups<SG>> op_qv;
    tensor_ops::matmul2d<d_s, execution_simdgroups<1>> op_s;
    tensor_ops::matmul2d<d_o, execution_simdgroups<1>> op_o;
    tensor_ops::matmul2d<d_wo, execution_simdgroups<SG>> op_wo;

    for (int h = 0; h < HEADS; ++h) {
        auto tWq = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.q + ulong(h * 32 * C), dextents<int, 2>(C, 32));
        auto tWv = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.v + ulong(h * 32 * C), dextents<int, 2>(C, 32));
        op_qv.run(tH, tWq, tT0);
        op_qv.run(tH, tWv, tT1);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < uint(TMP_SLOT); i += NTHREADS) {
            tmp0[i] = e4_to_h_soft(e4_code_f32_soft(float(tmp0[i])));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        {
            threadgroup half* qw = tmp0 + sgid * 512u;
            threadgroup half* vw = tmp1 + sgid * 512u;
            auto tQw = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(qw, dextents<int, 2>(32, 16));
            auto tVw = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(vw, dextents<int, 2>(32, 16));
            auto cS = op_s.template get_destination_cooperative_tensor<decltype(tQw), decltype(tQw), half>();
            op_s.run(tQw, tQw, cS);
            simdgroup_barrier(mem_flags::mem_threadgroup);
            auto tSw = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(qw, dextents<int, 2>(16, 16));
            cS.store(tSw);
            simdgroup_barrier(mem_flags::mem_threadgroup);
            softmax_16x16_sg(qw, W16 + L.attn_bias + uint(h * 256), lane);
            simdgroup_barrier(mem_flags::mem_threadgroup);
            auto cO = op_o.template get_destination_cooperative_tensor<decltype(tSw), decltype(tVw), half>();
            op_o.run(tSw, tVw, cO);
            simdgroup_barrier(mem_flags::mem_threadgroup);
            cO.store(tQw);
            simdgroup_barrier(mem_flags::mem_threadgroup);
            for (uint i = lane; i < 512u; i += 32u) {
                qw[i] = e4_to_h_soft(e4_code_f32_soft(float(qw[i])));
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto tWo = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.wo + ulong(h * C * 32), dextents<int, 2>(32, C));
        op_wo.run(tT0, tWo, tXres);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    {
        half g_reg[C_PER_LANE], b_reg[C_PER_LANE];
        for (int k = 0; k < C_PER_LANE; ++k) {
            uint c = uint(k * 32) + lane;
            g_reg[k] = W16[L.g2 + c];
            b_reg[k] = W16[L.b2 + c];
        }
        for (uint t0 = 0u; t0 < uint(TOK_PER_SG); ++t0) {
            uint tok = sgid * uint(TOK_PER_SG) + t0;
            threadgroup half* xr = x_res + tok * uint(C);
            threadgroup half* hr = h_h + tok * uint(C);
            float ss = 0.0f;
            half xv[C_PER_LANE];
            for (int k = 0; k < C_PER_LANE; ++k) {
                half v = xr[uint(k * 32) + lane];
                xv[k] = v;
                ss = fma(float(v), float(v), ss);
            }
            ss = simd_sum(ss);
            half inv = half(1.0f / sqrt(float(half(ss) + DLSS_RMS_EPS_H)));
            for (int k = 0; k < C_PER_LANE; ++k) {
                uint c = uint(k * 32) + lane;
                hr[c] = e4_to_h_soft(e4_code_f32_soft(float(xv[k] * (inv * g_reg[k]))));
                xr[c] = xv[k] + b_reg[k];
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    constexpr int HID = NC * 32;
    auto tW2All = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.w2, dextents<int, 2>(HID, C));
    for (int ch = 0; ch < NC; ++ch) {
        auto tW1 = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.w1 + ulong(ch * 32 * C), dextents<int, 2>(C, 32));
        op_qv.run(tH, tW1, tT0);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint i = tid; i < uint(TMP_SLOT); i += NTHREADS) {
            tmp0[i] = e4_to_h_soft(e4_code_f32_soft(float(gelu_poly_h(tmp0[i] + W16[L.b1 + uint(ch * 32) + (i & 31u)]))));
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        auto sW2 = tW2All.slice(ch * 32, 0);
        op_wo.run(tT0, sW2, tXres);
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
}

template <int M, int SG, int C, int HEADS, int NC, int NPM, int CIN>
static inline void layer_half_impl(
    constant Dlss45Params& p,
    device const half* WH_c,
    device uchar* S,
    device const half* W16,
    uint layer_idx,
    uint2 tgid,
    uint tid,
    uint sgid,
    uint lane,
    threadgroup uchar* base)
{
    constexpr uint NTHREADS = uint(SG * 32);
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    device half* WH = const_cast<device half*>(WH_c);

    constant GpuLayer& L = p.layers[layer_idx];
    const uint gW = p.layer_w[layer_idx], gH = p.layer_h[layer_idx];
    const int sx = int(p.layer_sx[layer_idx]), sy = int(p.layer_sy[layer_idx]);
    const int Xb = int(tgid.x) * 8 - sx;
    const int Yb = (M == 32 ? int(tgid.y) * 4 : int(tgid.y) * 8) - sy;

    device const uchar* inb = S + p.layer_in[layer_idx];
    device const uchar* skipb = S + p.layer_skip[layer_idx];

    if constexpr (CIN > 0) {
        threadgroup half* low_h = reinterpret_cast<threadgroup half*>(base + M * C * 4);
        threadgroup half* exp_h = low_h + 16 * CIN;
        const uint W2 = gW >> 1u, H2 = gH >> 1u;
        const int lx0 = Xb >> 1, ly0 = Yb >> 1;
        for (uint i = tid; i < uint(16 * CIN); i += NTHREADS) {
            uint m = i / uint(CIN), c = i % uint(CIN);
            uint gx = mirror_i(lx0 + int(m & 3u), int(W2));
            uint gy = mirror_i(ly0 + int(m >> 2u), int(H2));
            low_h[i] = e4_to_h_soft(inb[(ulong(gy) * ulong(W2) + ulong(gx)) * ulong(CIN) + ulong(c)]);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        auto tLow = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(low_h, dextents<int, 2>(CIN, 16));
        auto tExp = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(exp_h, dextents<int, 2>(C, 16));
        constexpr auto d_exp = tensor_ops::matmul2d_descriptor(
            16, C, CIN, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
        tensor_ops::matmul2d<d_exp, execution_simdgroups<SG>> op_exp;

        for (int q = 0; q < 4; ++q) {
            auto tWexp = tensor<device half, dextents<int, 2>, tensor_inline>(
                WH + L.expand_w + ulong(q * C * CIN), dextents<int, 2>(CIN, C));
            op_exp.run(tLow, tWexp, tExp);
            threadgroup_barrier(mem_flags::mem_threadgroup);
            uint qx = uint(q & 1), qy = uint(q >> 1);
            for (uint i = tid; i < uint(16 * C); i += NTHREADS) {
                uint m = i / uint(C), c = i % uint(C);
                uint lx = (m & 3u) * 2u + qx, ly = (m >> 2u) * 2u + qy;
                uint tok = ((ly >> 2u) << 5u) | ((lx >> 2u) << 4u) | ((ly & 3u) << 2u) | (lx & 3u);
                uint gx = mirror_i(Xb + int(lx), int(gW));
                uint gy = mirror_i(Yb + int(ly), int(gH));
                half qv = e4_to_h_soft(e4_code_f32_soft(float(exp_h[i] + W16[L.expand_b + uint(q * C) + c])));
                half sk = e4_to_h_soft(skipb[(ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c)]);
                x_res[tok * uint(C) + c] = qv + sk;
            }
            threadgroup_barrier(mem_flags::mem_threadgroup);
        }
    } else {
        for (uint i = tid; i < uint(M * C); i += NTHREADS) {
            uint tok = i / uint(C), c = i % uint(C);
            uint w = tok >> 4u, r = tok & 15u;
            uint lx = (w & 1u) * 4u + (r & 3u);
            uint ly = (M == 32 ? 0u : ((w >> 1u) * 4u)) + (r >> 2u);
            uint gx = mirror_i(Xb + int(lx), int(gW));
            uint gy = mirror_i(Yb + int(ly), int(gH));
            x_res[i] = e4_to_h_soft(inb[(ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c)]);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    swin_block_half_core<M, SG, C, HEADS, NC>(base, WH, W16, L, tid, sgid, lane);

    device uchar* outb = S + p.layer_out[layer_idx];
    threadgroup half* merge_in = reinterpret_cast<threadgroup half*>(base + M * C * 2);
    for (uint i = tid; i < uint(M * C); i += NTHREADS) {
        uint tok = i / uint(C), c = i % uint(C);
        uint w = tok >> 4u, r = tok & 15u;
        uint lx = (w & 1u) * 4u + (r & 3u);
        uint ly = (M == 32 ? 0u : ((w >> 1u) * 4u)) + (r >> 2u);
        uchar code = e4_code_f32_soft(float(x_res[i]));
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(gW) && gy < int(gH)) {
            outb[(ulong(gy) * ulong(gW) + ulong(gx)) * ulong(C) + ulong(c)] = code;
        }
        if constexpr (NPM > 0) {
            uint m = (ly >> 1u) * 4u + (lx >> 1u);
            uint q = (ly & 1u) * 2u + (lx & 1u);
            merge_in[m * uint(4 * C) + q * uint(C) + c] = e4_to_h_soft(code);
        }
    }

    if constexpr (NPM > 0) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        auto tMin = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(merge_in, dextents<int, 2>(4 * C, 16));
        auto tWm = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.merge_w, dextents<int, 2>(4 * C, NPM));
        auto tMout = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(NPM, 16));
        constexpr auto d_m = tensor_ops::matmul2d_descriptor(
            16, NPM, 4 * C, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
        tensor_ops::matmul2d<d_m, execution_simdgroups<SG>> op_m;
        op_m.run(tMin, tWm, tMout);
        threadgroup_barrier(mem_flags::mem_threadgroup);

        device uchar* mergeb = S + p.layer_merged[layer_idx];
        const uint mw = gW >> 1u, mh = gH >> 1u;
        const int mx0 = Xb >> 1, my0 = Yb >> 1;
        for (uint i = tid; i < uint(16 * NPM); i += NTHREADS) {
            uint m = i / uint(NPM), n = i % uint(NPM);
            int mx = mx0 + int(m & 3u), my = my0 + int(m >> 2u);
            if (mx >= 0 && my >= 0 && mx < int(mw) && my < int(mh)) {
                half v = clamp(x_res[i] + W16[L.merge_b + n], -DLSS_TWO_PI_H, DLSS_TWO_PI_H);
                mergeb[(ulong(my) * ulong(mw) + ulong(mx)) * ulong(NPM) + ulong(n)] = e4_code_f32_soft(float(v));
            }
        }
    }
}

#define DLSS_DEF_HALF_LAYER(NAME, M, SG, C, H, NC, NPM, CIN) \
kernel void dlss45_layer_half_##NAME( \
    constant Dlss45Params& p [[buffer(0)]], \
    device const half* WH [[buffer(1)]], \
    device uchar* S [[buffer(2)]], \
    device const half* W16 [[buffer(3)]], \
    constant uint& active_layer [[buffer(4)]], \
    uint2 tgid [[threadgroup_position_in_grid]], \
    uint tid [[thread_index_in_threadgroup]], \
    uint sgid [[simdgroup_index_in_threadgroup]], \
    uint lane [[thread_index_in_simdgroup]]) \
{ \
    threadgroup uint4 tg_v[((M) * (C) * 4 + (M) * 128) / 16]; \
    layer_half_impl<M, SG, C, H, NC, NPM, CIN>(p, WH, S, W16, active_layer, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v)); \
}

DLSS_DEF_HALF_LAYER(enc1, 64, 4, 64, 2, 8, 96, 0)
DLSS_DEF_HALF_LAYER(enc2, 64, 4, 96, 4, 12, 128, 0)
DLSS_DEF_HALF_LAYER(tube, 32, 2, 128, 4, 16, 0, 0)
DLSS_DEF_HALF_LAYER(dec2, 64, 4, 96, 4, 12, 0, 128)
DLSS_DEF_HALF_LAYER(dec1, 64, 4, 64, 2, 8, 0, 96)
#undef DLSS_DEF_HALF_LAYER

template <typename DepthTex>
static inline void enc0_l_half_impl(
    constant Dlss45Params& p,
    device const half* WH_c,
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
    uint sgid,
    uint lane,
    threadgroup uchar* base)
{
    // 16 KB TG: x_res [64][32] half (4 KB), h_h [64][32] half (4 KB),
    // tmp0 [64][32] half (4 KB), tmp1 [64][32] half (4 KB).
    constexpr int C = 32;
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup half* h_h = reinterpret_cast<threadgroup half*>(base + 64 * C * 2);
    threadgroup half* tmp0 = reinterpret_cast<threadgroup half*>(base + 64 * C * 4);
    threadgroup half* tmp1 = tmp0 + 64 * 32;
    device half* WH = const_cast<device half*>(WH_c);

    const uint sx = p.layer_sx[10], sy = p.layer_sy[10];
    const int Xb = int(tgid.x) * 8 - int(sx), Yb = int(tgid.y) * 8 - int(sy);

    if (tid < 64u) {
        uint lx = tid & 7u, ly = tid >> 3u;
        uchar f20[20];
        gather_enc0_pixel(
            p, S, W16, colorTex, depthTex, motionTex,
            prevMvTex, halfPrevTex, featPrevTex,
            mvAOut, mvBOut, mvCOut,
            Xb + int(lx), Yb + int(ly), ly < 4u, f20);
        uint tok = win_tok_from_xy(lx, ly);
        threadgroup half* dst = tmp0 + tok * 32u;
        for (uint a = 0u; a < 20u; ++a) dst[a] = e4_to_h_soft(f20[a]);
        for (uint a = 20u; a < 32u; ++a) dst[a] = half(0.0h);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tFe = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp0, dextents<int, 2>(32, 64));
    auto tEw1 = tensor<device half, dextents<int, 2>, tensor_inline>(WH + p.emb_w1, dextents<int, 2>(32, 32));
    auto tZ = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(tmp1, dextents<int, 2>(32, 64));
    constexpr auto d_e = tensor_ops::matmul2d_descriptor(
        64, 32, 32, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_e, execution_simdgroups<4>> op_e;
    op_e.run(tFe, tEw1, tZ);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half4* b1_4 = reinterpret_cast<device const half4*>(W16 + p.emb_b1);
    threadgroup const half4* z4 = reinterpret_cast<threadgroup const half4*>(tmp1);
    threadgroup half4* hh4 = reinterpret_cast<threadgroup half4*>(h_h);
    for (uint i = tid; i < 512u; i += 128u) {
        hh4[i] = e4_rt_h4(max(z4[i] + b1_4[i & 7u], half4(0.0h)));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tHe = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_h, dextents<int, 2>(32, 64));
    auto tEw2 = tensor<device half, dextents<int, 2>, tensor_inline>(WH + p.emb_w2, dextents<int, 2>(32, 32));
    auto tX = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(32, 64));
    op_e.run(tHe, tEw2, tX);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device const half4* b2_4 = reinterpret_cast<device const half4*>(W16 + p.emb_b2);
    threadgroup half4* xr4 = reinterpret_cast<threadgroup half4*>(x_res);
    for (uint i = tid; i < 512u; i += 128u) {
        xr4[i] = xr4[i] + b2_4[i & 7u];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    constant GpuLayer& L = p.layers[10];
    swin_block_half_core<64, 4, 32, 2, 4>(base, WH, W16, L, tid, sgid, lane);

    device uchar* skipb = S + p.o_skipl;
    for (uint i = tid; i < 512u; i += 128u) {
        uint tok = i >> 3u, c4 = i & 7u;
        uint w = tok >> 4u, r = tok & 15u;
        uint lx = (w & 1u) * 4u + (r & 3u), ly = (w >> 1u) * 4u + (r >> 2u);
        uchar4 code = pack_e4(xr4[i]);
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(p.gw) && gy < int(p.gh)) {
            *reinterpret_cast<device uchar4*>(skipb + (ulong(gy) * ulong(p.gw) + ulong(gx)) * 32ul + ulong(c4 * 4u)) = code;
        }
        uint m = (ly >> 1u) * 4u + (lx >> 1u);
        uint q = (ly & 1u) * 2u + (lx & 1u);
        hh4[m * 32u + q * 8u + c4] = unpack_e4(code);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tMin = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(h_h, dextents<int, 2>(128, 16));
    auto tWm = tensor<device half, dextents<int, 2>, tensor_inline>(WH + L.merge_w, dextents<int, 2>(128, 64));
    auto tMout = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(x_res, dextents<int, 2>(64, 16));
    constexpr auto d_m = tensor_ops::matmul2d_descriptor(
        16, 64, 128, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_m, execution_simdgroups<4>> op_m;
    op_m.run(tMin, tWm, tMout);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    device uchar* mergeb = S + p.o_tokens0;
    device const half4* mb4 = reinterpret_cast<device const half4*>(W16 + L.merge_b);
    const int mx0 = Xb >> 1, my0 = Yb >> 1;
    for (uint i = tid; i < 256u; i += 128u) {
        uint m = i >> 4u, n4 = i & 15u;
        int mx = mx0 + int(m & 3u), my = my0 + int(m >> 2u);
        if (mx >= 0 && my >= 0 && mx < int(p.tw) && my < int(p.th)) {
            half4 v = clamp(xr4[i] + mb4[n4], half4(-DLSS_TWO_PI_H), half4(DLSS_TWO_PI_H));
            *reinterpret_cast<device uchar4*>(mergeb + (ulong(my) * ulong(p.tw) + ulong(mx)) * 64ul + ulong(n4 * 4u)) = pack_e4(v);
        }
    }
}

kernel void dlss45_enc0_l_half_f(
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
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    threadgroup uint4 tg_v[(64 * 32 * 4 + 64 * 128) / 16];
    enc0_l_half_impl(p, WH, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_enc0_l_half_d(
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
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    threadgroup uint4 tg_v[(64 * 32 * 4 + 64 * 128) / 16];
    enc0_l_half_impl(p, WH, W16, S, colorTex, depthTex, motionTex, prevMvTex, halfPrevTex, featPrevTex, mvAOut, mvBOut, mvCOut, tgid, tid, sgid, lane, reinterpret_cast<threadgroup uchar*>(tg_v));
}

kernel void dlss45_dec0_l_half(
    constant Dlss45Params& p [[buffer(0)]],
    device const half* WH_c [[buffer(1)]],
    device uchar* S [[buffer(2)]],
    device const half* W16 [[buffer(3)]],
    texture2d<float, access::write> featOut [[texture(2)]],
    texture2d<float, access::write> gateOut [[texture(3)]],
    texture2d<float, access::write> mixOut [[texture(4)]],
    texture2d<float, access::write> covOut [[texture(5)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]],
    uint sgid [[simdgroup_index_in_threadgroup]],
    uint lane [[thread_index_in_simdgroup]])
{
    constexpr int C = 32;
    constexpr int CIN = 64;
    threadgroup uint4 tg_v[(64 * C * 4 + 64 * 128) / 16]; // 16 KB
    threadgroup uchar* base = reinterpret_cast<threadgroup uchar*>(tg_v);
    threadgroup half* x_res = reinterpret_cast<threadgroup half*>(base);
    threadgroup half* low_h = reinterpret_cast<threadgroup half*>(base + 64 * C * 4);
    threadgroup half* exp_h = low_h + 16 * CIN;
    device half* WH = const_cast<device half*>(WH_c);

    constant GpuLayer& L = p.layers[11];
    const uint sx = p.layer_sx[11], sy = p.layer_sy[11];
    const int Xb = int(tgid.x) * 8 - int(sx), Yb = int(tgid.y) * 8 - int(sy);
    const int lx0 = Xb >> 1, ly0 = Yb >> 1;
    device const uchar* inb = S + p.o_dec1;
    device const uchar* skipb = S + p.o_skipl;

    for (uint i = tid; i < 16u * uint(CIN); i += 128u) {
        uint m = i / uint(CIN), c = i % uint(CIN);
        uint gx = mirror_i(lx0 + int(m & 3u), int(p.tw));
        uint gy = mirror_i(ly0 + int(m >> 2u), int(p.th));
        low_h[i] = e4_to_h_soft(inb[(ulong(gy) * ulong(p.tw) + ulong(gx)) * 64ul + ulong(c)]);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    auto tLow = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(low_h, dextents<int, 2>(CIN, 16));
    auto tExp = tensor<threadgroup half, dextents<int, 2>, tensor_inline>(exp_h, dextents<int, 2>(C, 16));
    constexpr auto d_exp = tensor_ops::matmul2d_descriptor(
        16, C, CIN, false, true, true, tensor_ops::matmul2d_descriptor::mode::multiply);
    tensor_ops::matmul2d<d_exp, execution_simdgroups<4>> op_exp;

    for (int q = 0; q < 4; ++q) {
        auto tWexp = tensor<device half, dextents<int, 2>, tensor_inline>(
            WH + L.expand_w + ulong(q * C * CIN), dextents<int, 2>(CIN, C));
        op_exp.run(tLow, tWexp, tExp);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        uint qx = uint(q & 1), qy = uint(q >> 1);
        for (uint i = tid; i < 16u * uint(C); i += 128u) {
            uint m = i / uint(C), c = i % uint(C);
            uint lx = (m & 3u) * 2u + qx, ly = (m >> 2u) * 2u + qy;
            uint tok = win_tok_from_xy(lx, ly);
            uint gx = mirror_i(Xb + int(lx), int(p.gw));
            uint gy = mirror_i(Yb + int(ly), int(p.gh));
            half qv = e4_rt_h(exp_h[i] + W16[L.expand_b + uint(q * C) + c]);
            half sk = e4_to_h_soft(skipb[(ulong(gy) * ulong(p.gw) + ulong(gx)) * 32ul + ulong(c)]);
            x_res[tok * uint(C) + c] = qv + sk;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    swin_block_half_core<64, 4, 32, 2, 4>(base, WH, W16, L, tid, sgid, lane);

    if (tid < 64u) {
        uint lx = tid & 7u, ly = tid >> 3u;
        int gx = Xb + int(lx), gy = Yb + int(ly);
        if (gx >= 0 && gy >= 0 && gx < int(p.render_w) && gy < int(p.render_h)) {
            uint tok = win_tok_from_xy(lx, ly);
            half v[32];
            for (uint c = 0u; c < 32u; ++c) v[c] = x_res[tok * 32u + c];
            dec0_l_write_pixel(p, uint2(gx, gy), v, featOut, gateOut, mixOut, covOut);
        }
    }
}

#endif // __HAVE_TENSOR__
