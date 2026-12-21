// OpenDLSS-NR exact Ada F13/F24 software reference kernels (concatenated after nr_common.metal).
// Reproduces Ada's 16-product F13 (FP8) and 8-product F24 (FP16) dot-product rounding,
// K-order accumulation, split-K partition order, and exact softmax trees.

kernel void nr_gemm_fp8_exact(
    constant NrGemmFp8Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint3 ltid [[thread_position_in_threadgroup]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint col_groups = (p.n + 15u) / 16u;
    uint batch = tgid.x / col_groups;
    uint cg = tgid.x % col_groups;
    uint row_base = (tgid.y + tgid.z * 65535u) * 16u;
    uint col_base = cg * 16u;
    if (batch >= p.batches || row_base >= p.rows || col_base >= p.n) return;

    threadgroup uchar tg_a[16 * 32];
    threadgroup uchar tg_b[16 * 32];

    device const uchar* a_ptr = reinterpret_cast<device const uchar*>(p.a_va);
    device const uchar* b_ptr = reinterpret_cast<device const uchar*>(p.b_va);
    uint a_col_base = ((p.flags & NR_F_BROADCAST_INPUT) != 0u) ? 0u : (batch * p.k);
    ulong b_batch_base = ulong(batch) * ulong(p.n) * ulong(p.k);

    uint row = row_base + ltid.y;
    uint col = col_base + ltid.x;
    uint out_col = batch * p.n + col;
    bool valid = (row < p.rows) && (col < p.n);

    float sums = 0.0f;
    if (valid && (p.flags & NR_F_RESIDUAL) != 0u) {
        ulong ridx = ulong(row) * ulong(p.output_stride) + ulong(out_col);
        float rv = ((p.flags & NR_F_RESIDUAL_E4) != 0u)
            ? nr_decode_e4m3(reinterpret_cast<device const uchar*>(p.res_va)[ridx])
            : nr_f16_to_f32(reinterpret_cast<device const ushort*>(p.res_va)[ridx]);
        if ((p.flags & NR_F_SCALE_RESIDUAL) != 0u) {
            float sv = nr_f16_to_f32(reinterpret_cast<device const ushort*>(p.aux_va)[col]);
            rv = nr_round_f16(rv * sv);
        }
        sums = nr_round_f16(rv);
    }
    float part_sums = 0.0f;

    uint lr = tid >> 4u;        // 0..15
    uint lk = (tid & 15u) * 2u; // 0,2,...,30
    for (uint kb = 0u; kb < p.k; kb += 32u) {
        uint ar = min(row_base + lr, p.rows - 1u);
        ulong a_off = ulong(ar) * ulong(p.input_stride) + ulong(a_col_base + kb + lk);
        tg_a[lr * 32u + lk] = a_ptr[a_off];
        tg_a[lr * 32u + lk + 1u] = a_ptr[a_off + 1u];

        uint bc = min(col_base + lr, p.n - 1u);
        ulong b_off = b_batch_base + ulong(bc) * ulong(p.k) + ulong(kb + lk);
        tg_b[lr * 32u + lk] = b_ptr[b_off];
        tg_b[lr * 32u + lk + 1u] = b_ptr[b_off + 1u];
        threadgroup_barrier(mem_flags::mem_threadgroup);

        if (valid) {
            float av0[16], bv0[16], av1[16], bv1[16];
            for (uint i = 0u; i < 16u; ++i) {
                av0[i] = nr_decode_e4m3(tg_a[ltid.y * 32u + i]);
                bv0[i] = nr_decode_e4m3(tg_b[ltid.x * 32u + i]);
                av1[i] = nr_decode_e4m3(tg_a[ltid.y * 32u + 16u + i]);
                bv1[i] = nr_decode_e4m3(tg_b[ltid.x * 32u + 16u + i]);
            }
            sums = nr_ada_fp8_fdpa16(av0, bv0, sums);
            sums = nr_ada_fp8_fdpa16(av1, bv1, sums);
            if (p.partition != 0u && (((kb + 32u) % p.partition) == 0u || (kb + 32u) >= p.k)) {
                part_sums = (kb < p.partition) ? sums : nr_round_f16(part_sums + sums);
                sums = 0.0f;
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    if (!valid) return;
    float val = (p.partition != 0u) ? part_sums : sums;
    if ((p.flags & NR_F_SILU) != 0u) val = nr_silu_f32(val);
    uint hb = nr_f16_bits(val);
    ulong oidx = ulong(row) * ulong(p.output_stride) + ulong(out_col);
    if ((p.flags & (NR_F_QUANTIZE | NR_F_DUAL)) != 0u) {
        reinterpret_cast<device uchar*>(p.out_e4_va)[oidx] = nr_encode_e4m3(hb);
    }
    if ((p.flags & NR_F_QUANTIZE) == 0u) {
        reinterpret_cast<device ushort*>(p.out_f16_va)[oidx] = ushort(hb);
    }
}

kernel void nr_gemm_f16_exact(
    constant NrGemmF16Params& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint3 ltid [[thread_position_in_threadgroup]])
{
    uint row = (tgid.y + tgid.z * 65535u) * 16u + ltid.y;
    uint col = tgid.x * 16u + ltid.x;
    if (row >= p.rows || col >= p.n) return;
    device const ushort* a_ptr = reinterpret_cast<device const ushort*>(p.a_va);
    device const ushort* b_ptr = reinterpret_cast<device const ushort*>(p.b_va);
    float acc = 0.0f;
    for (uint kb = 0u; kb < p.k; kb += 8u) {
        float av[8], bv[8];
        for (uint i = 0u; i < 8u; ++i) {
            av[i] = nr_f16_to_f32(a_ptr[ulong(row) * ulong(p.k) + ulong(kb + i)]);
            bv[i] = nr_f16_to_f32(b_ptr[ulong(kb + i) * ulong(p.padded_n) + ulong(col)]);
        }
        acc = nr_ada_f16_fdpa8(av, bv, acc);
    }
    uint hb = nr_f16_bits(acc);
    ulong oidx = ulong(row) * ulong(p.n) + ulong(col);
    if ((p.flags & NR_F_OUT_F32) != 0u) {
        reinterpret_cast<device float*>(p.out_va)[oidx] = nr_f16_to_f32(hb);
    } else if ((p.flags & NR_F_QUANTIZE) != 0u) {
        reinterpret_cast<device uchar*>(p.out_e4_va)[oidx] = nr_encode_e4m3(hb);
    } else {
        reinterpret_cast<device ushort*>(p.out_va)[oidx] = ushort(hb);
    }
    if ((p.flags & NR_F_DUAL) != 0u) {
        reinterpret_cast<device uchar*>(p.out_e4_va)[oidx] = nr_encode_e4m3(hb);
    }
}

// 1 TG = 128 threads = 1 (window, head). Shared memory: 2+2+2+8+4 = 18 KB (<= 32 KB).
kernel void nr_window_attend_exact(
    constant NrWinAttnParams& p [[buffer(0)]],
    uint3 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint head = tgid.x;
    uint win = tgid.y + tgid.z * 65535u;
    if (win >= p.window_count) return;
    int win_x = int((win % p.windows_x) * 8u) - int(p.shift_x);
    int win_y = int((win / p.windows_x) * 8u) - int(p.shift_y);
    ulong stride3 = ulong(p.channels) * 3ul;
    ulong head_base = ulong(head) * 96ul;
    device const uchar* qkv = reinterpret_cast<device const uchar*>(p.qkv_va);
    device const ushort* prior = reinterpret_cast<device const ushort*>(p.prior_va) + ulong(head) * 4096ul;
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);

    threadgroup uchar qs[64 * 32];
    threadgroup uchar ks[64 * 32];
    threadgroup uchar vs[64 * 32];
    threadgroup ushort scores[64 * 64];
    threadgroup uchar weights[64 * 64];

    for (uint i = tid; i < 64u * 32u; i += 128u) {
        uint tok = i >> 5u;
        uint c = i & 31u;
        int qx = win_x + int(tok & 7u);
        int qy = win_y + int(tok >> 3u);
        qs[i] = (qx >= 0 && qy >= 0 && qx < int(p.width) && qy < int(p.height))
            ? qkv[(ulong(qy) * ulong(p.width) + ulong(qx)) * stride3 + head_base + c]
            : uchar(0u);
        uint kl = nr_inverse_tiled_token(tok);
        int kx = win_x + int(kl & 7u);
        int ky = win_y + int(kl >> 3u);
        if (kx >= 0 && ky >= 0 && kx < int(p.width) && ky < int(p.height)) {
            ulong kb = (ulong(ky) * ulong(p.width) + ulong(kx)) * stride3 + head_base;
            ks[i] = qkv[kb + 32u + c];
            vs[i] = qkv[kb + 64u + c];
        } else {
            ks[i] = uchar(0u);
            vs[i] = uchar(0u);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // S = Q K^T + prior -> expWeight (4096 / 128 = 32 entries per thread).
    for (uint i = tid; i < 4096u; i += 128u) {
        uint q_row = i >> 6u;
        uint k_row = i & 63u;
        float av0[16], bv0[16], av1[16], bv1[16];
        for (uint c = 0u; c < 16u; ++c) {
            av0[c] = nr_decode_e4m3(qs[q_row * 32u + c]);
            bv0[c] = nr_decode_e4m3(ks[k_row * 32u + c]);
            av1[c] = nr_decode_e4m3(qs[q_row * 32u + 16u + c]);
            bv1[c] = nr_decode_e4m3(ks[k_row * 32u + 16u + c]);
        }
        float s = nr_ada_fp8_fdpa16(av0, bv0, nr_f16_to_f32(prior[i]));
        s = nr_ada_fp8_fdpa16(av1, bv1, s);
        scores[i] = nr_exp_weight_bits(s);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (tid < 64u) {
        float total = nr_softmax64_tg(&scores[tid * 64u]);
        float rcp = nr_round_f16(1.0f / total);
        for (uint k = 0u; k < 64u; ++k) {
            float w = nr_f16_to_f32(scores[tid * 64u + k]) * rcp;
            weights[tid * 64u + k] = nr_encode_e4m3(nr_f16_bits(w));
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // O = P V (2048 / 128 = 16 entries per thread).
    for (uint i = tid; i < 2048u; i += 128u) {
        uint q_row = i >> 5u;
        uint c = i & 31u;
        int qx = win_x + int(q_row & 7u);
        int qy = win_y + int(q_row >> 3u);
        if (qx < 0 || qy < 0 || qx >= int(p.width) || qy >= int(p.height)) continue;
        float acc = 0.0f;
        for (uint g = 0u; g < 4u; ++g) {
            float wv[16], vv[16];
            for (uint j = 0u; j < 16u; ++j) {
                uint pk = g * 16u + j;
                wv[j] = nr_decode_e4m3(weights[q_row * 64u + pk]);
                vv[j] = nr_decode_e4m3(vs[pk * 32u + c]);
            }
            acc = nr_ada_fp8_fdpa16(wv, vv, acc);
        }
        ulong oidx = (ulong(qy) * ulong(p.width) + ulong(qx)) * ulong(p.channels) + ulong(head) * 32ul + ulong(c);
        out[oidx] = nr_encode_e4m3(nr_f16_bits(acc));
    }
}

// Streamed ViT global attention: 1 TG = 128 threads = 1 (head, 16-query tile).
// Streams 64-key blocks; bit-exact with global_attend.comp, ~7.5 KB TG memory.
kernel void nr_global_attend_exact(
    constant NrGlobAttnParams& p [[buffer(0)]],
    uint2 tgid [[threadgroup_position_in_grid]],
    uint tid [[thread_index_in_threadgroup]])
{
    uint head = tgid.x;
    uint q_tile = tgid.y;
    ulong stride3 = ulong(p.channels) * 3ul;
    ulong head_base = ulong(head) * 96ul;
    device const uchar* qkv = reinterpret_cast<device const uchar*>(p.qkv_va);
    device uchar* out = reinterpret_cast<device uchar*>(p.out_va);

    threadgroup uchar qs[16 * 32];
    threadgroup uchar ks[64 * 32];
    threadgroup uchar vs[64 * 32];
    threadgroup ushort scores[16 * 64];
    threadgroup uchar weights[16 * 64];
    threadgroup ushort totals[16];
    threadgroup ushort rcps[16];

    for (uint i = tid; i < 16u * 32u; i += 128u) {
        uint qr = i >> 5u;
        uint c = i & 31u;
        uint tok = q_tile * 16u + qr;
        qs[i] = (tok < p.tokens) ? qkv[ulong(tok) * stride3 + head_base + c] : uchar(0u);
    }
    if (tid < 16u) totals[tid] = ushort(0u);
    threadgroup_barrier(mem_flags::mem_threadgroup);

    float o_acc[4] = { 0.0f, 0.0f, 0.0f, 0.0f };
    for (uint k_base = 0u; k_base < p.padded_tokens; k_base += 64u) {
        for (uint i = tid; i < 64u * 32u; i += 128u) {
            uint kr = i >> 5u;
            uint c = i & 31u;
            uint tok = k_base + kr;
            ulong kb = ulong(tok) * stride3 + head_base;
            ks[i] = qkv[kb + 32u + c];
            vs[i] = qkv[kb + 64u + c];
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        for (uint i = tid; i < 16u * 64u; i += 128u) {
            uint qr = i >> 6u;
            uint kr = i & 63u;
            float av0[16], bv0[16], av1[16], bv1[16];
            for (uint c = 0u; c < 16u; ++c) {
                av0[c] = nr_decode_e4m3(qs[qr * 32u + c]);
                bv0[c] = nr_decode_e4m3(ks[kr * 32u + c]);
                av1[c] = nr_decode_e4m3(qs[qr * 32u + 16u + c]);
                bv1[c] = nr_decode_e4m3(ks[kr * 32u + 16u + c]);
            }
            float s = nr_ada_fp8_fdpa16(av0, bv0, 0.0f);
            s = nr_ada_fp8_fdpa16(av1, bv1, s);
            ushort eb = nr_vit_exp_weight_bits(s);
            scores[i] = eb;
            weights[i] = nr_encode_e4m3(eb);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        if (tid < 16u) {
            float blk = nr_softmax64_tg(&scores[tid * 64u]);
            totals[tid] = ushort(nr_f16_bits(nr_f16_to_f32(totals[tid]) + blk));
        }
        for (uint s = 0u; s < 4u; ++s) {
            uint i = tid + s * 128u;
            uint qr = i >> 5u;
            uint c = i & 31u;
            float acc = o_acc[s];
            for (uint g = 0u; g < 4u; ++g) {
                float wv[16], vv[16];
                for (uint j = 0u; j < 16u; ++j) {
                    uint pk = g * 16u + j;
                    wv[j] = nr_decode_e4m3(weights[qr * 64u + pk]);
                    vv[j] = nr_decode_e4m3(vs[pk * 32u + c]);
                }
                acc = nr_ada_fp8_fdpa16(wv, vv, acc);
            }
            o_acc[s] = acc;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    if (tid < 16u) {
        float tot = nr_f16_to_f32(totals[tid]);
        uint padding = p.padded_tokens - p.tokens;
        if (padding > 0u) {
            float corr = nr_round_f16(nr_f16_to_f32(nr_vit_exp_weight_bits(0.0f)) * float(padding));
            tot = nr_round_f16(tot - corr);
        }
        rcps[tid] = ushort(nr_f16_bits(1.0f / tot));
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint s = 0u; s < 4u; ++s) {
        uint i = tid + s * 128u;
        uint qr = i >> 5u;
        uint c = i & 31u;
        uint tok = q_tile * 16u + qr;
        if (tok >= p.tokens) continue;
        float val = nr_round_f16(o_acc[s] * nr_f16_to_f32(rcps[qr]));
        out[ulong(tok) * ulong(p.channels) + ulong(head) * 32ul + ulong(c)] = nr_encode_e4m3(nr_f16_bits(val));
    }
}
