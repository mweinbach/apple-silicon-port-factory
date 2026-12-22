//! MSL shared by the compute utilities in `vulkan-metal` and the mesh pipelines emitted
//! by [`super::program`]. Both paths must assemble vertices and subdivide patches
//! identically, so neither keeps its own copy.
//!
//! These are macros because `vulkan-metal` concatenates them into one constant source.

/// Vertex assembly, indexing and attribute conversion (`vk_pull_vertex`).
#[doc(hidden)]
#[macro_export]
macro_rules! vulkan_vertex_pull_msl {
    () => {
        r#"
struct vk_unpack_attr {
    ulong buf_addr;
    uint  stride;
    uint  attr_offset;
    uint  vk_format;
    uint  dst_word_off;
    uint  dst_lanes;
    uint  per_instance; // 0=vertex, 1=instance, 2=VertexIndex, 3=InstanceIndex
    uint  dst_scalar;   // 0=f32, 1=i32, 2=u32
    uint  _pad;
};

struct vk_unpack_verts_params {
    ulong attrs_addr;
    ulong dst_addr;
    ulong index_addr;   // 0 if non-indexed
    uint  attr_count;
    uint  vertex_count;
    uint  dst_stride;   // u32 words per assembled vertex
    uint  index_type;   // 0=u16, 1=u32
    uint  topology;     // VkPrimitiveTopology
    uint  first_vertex;
    int   vertex_offset;
    uint  instance_id;
};

static inline ushort vk_rd_u16(const device uchar* p) {
    if ((ulong(p) & 1ul) == 0ul) return *reinterpret_cast<const device ushort*>(p);
    return ushort(p[0]) | (ushort(p[1]) << 8u);
}

static inline uint vk_rd_u32(const device uchar* p) {
    if ((ulong(p) & 3ul) == 0ul) return *reinterpret_cast<const device uint*>(p);
    return uint(p[0]) | (uint(p[1]) << 8u) | (uint(p[2]) << 16u) | (uint(p[3]) << 24u);
}

// Fetch and convert assembled vertex `i` (after topology expansion and indexing).
// `D` is `device uint*` for the compute pre-pass or `thread uint*` in a mesh pipeline.
template<typename D>
static inline void vk_pull_vertex_inst(constant vk_unpack_verts_params& p, uint i, uint instance_id, D dst) {
    uint src_i = i;
    if (p.topology == 2u) {
        src_i = (i / 2u) + (i % 2u);
    } else if (p.topology == 4u) {
        uint prim = i / 3u;
        uint c = i % 3u;
        if ((prim & 1u) != 0u) {
            src_i = (c == 0u) ? prim : ((c == 1u) ? (prim + 2u) : (prim + 1u));
        } else {
            src_i = prim + c;
        }
    } else if (p.topology == 5u) {
        uint prim = i / 3u;
        uint c = i % 3u;
        src_i = (c == 0u) ? 0u : (prim + c);
    } else if (p.topology == 7u) {
        src_i = (i / 4u) + (i % 4u);
    } else if (p.topology == 9u) {
        uint prim = i / 6u;
        uint c = i % 6u;
        if ((prim & 1u) != 0u) {
            const uint map[6] = { 2u, 1u, 6u, 5u, 4u, 3u };
            src_i = prim * 2u + map[c];
        } else {
            src_i = prim * 2u + c;
        }
    }
    uint vid = 0u;
    if (p.index_addr != 0ul) {
        if (p.index_type == 1u) {
            vid = uint(int(vk_rd_u32(reinterpret_cast<const device uchar*>(p.index_addr + ulong(src_i) * 4ul))) + p.vertex_offset);
        } else {
            vid = uint(int(vk_rd_u16(reinterpret_cast<const device uchar*>(p.index_addr + ulong(src_i) * 2ul))) + p.vertex_offset);
        }
    } else {
        vid = p.first_vertex + src_i;
    }
    constant vk_unpack_attr* attrs = reinterpret_cast<constant vk_unpack_attr*>(p.attrs_addr);
    for (uint ai = 0u; ai < p.attr_count; ++ai) {
        vk_unpack_attr a = attrs[ai];
        if (a.per_instance == 2u) {
            dst[a.dst_word_off] = vid;
            continue;
        }
        if (a.per_instance == 3u) {
            dst[a.dst_word_off] = instance_id;
            continue;
        }
        uint out[4] = { 0u, 0u, 0u, (a.dst_scalar == 0u) ? 0x3F800000u : 1u };
        if (a.buf_addr != 0ul) {
            uint elem = (a.per_instance == 1u) ? instance_id : vid;
            const device uchar* bp = reinterpret_cast<const device uchar*>(
                a.buf_addr + ulong(elem) * ulong(a.stride) + ulong(a.attr_offset));
            switch (a.vk_format) {
                case 98u: case 99u: case 100u:
                    out[0] = vk_rd_u32(bp);
                    break;
                case 101u: case 102u: case 103u:
                    out[0] = vk_rd_u32(bp);
                    out[1] = vk_rd_u32(bp + 4u);
                    break;
                case 104u: case 105u: case 106u:
                    out[0] = vk_rd_u32(bp);
                    out[1] = vk_rd_u32(bp + 4u);
                    out[2] = vk_rd_u32(bp + 8u);
                    break;
                case 107u: case 108u: case 109u:
                    out[0] = vk_rd_u32(bp);
                    out[1] = vk_rd_u32(bp + 4u);
                    out[2] = vk_rd_u32(bp + 8u);
                    out[3] = vk_rd_u32(bp + 12u);
                    break;
                case 37u: { // RGBA8_UNORM
                    float4 u = metal::unpack_unorm4x8_to_float(vk_rd_u32(bp));
                    out[0] = as_type<uint>(u.x);
                    out[1] = as_type<uint>(u.y);
                    out[2] = as_type<uint>(u.z);
                    out[3] = as_type<uint>(u.w);
                    break;
                }
                case 44u: { // BGRA8_UNORM
                    float4 u = metal::unpack_unorm4x8_to_float(vk_rd_u32(bp));
                    out[0] = as_type<uint>(u.z);
                    out[1] = as_type<uint>(u.y);
                    out[2] = as_type<uint>(u.x);
                    out[3] = as_type<uint>(u.w);
                    break;
                }
                case 83u: // RG16_SFLOAT
                    out[0] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp))));
                    out[1] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp + 2u))));
                    break;
                case 97u: // RGBA16_SFLOAT
                    out[0] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp))));
                    out[1] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp + 2u))));
                    out[2] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp + 4u))));
                    out[3] = as_type<uint>(float(as_type<half>(vk_rd_u16(bp + 6u))));
                    break;
                default:
                    for (uint k = 0u; k < a.dst_lanes && k < 4u; ++k) {
                        out[k] = vk_rd_u32(bp + k * 4u);
                    }
                    break;
            }
        }
        for (uint k = 0u; k < a.dst_lanes && k < 4u; ++k) {
            dst[a.dst_word_off + k] = out[k];
        }
    }
}

template<typename D>
static inline void vk_pull_vertex(constant vk_unpack_verts_params& p, uint i, D dst) {
    vk_pull_vertex_inst(p, i, p.instance_id, dst);
}
"#
    };
}

/// Patch subdivision (`vk_tess_patch_counts`, `vk_tess_generate`).
#[doc(hidden)]
#[macro_export]
macro_rules! vulkan_tessellator_msl {
    () => {
        r#"
// Vulkan tessellation primitive generator. Factors are the packed, clamped half levels
// written by the control stage: outer levels first, then inner, `pid` patches apart.
template<typename F>
static inline uint vk_tess_seg_count(F factors, uint idx, uint spacing, thread float& raw_f) {
    float v = float(factors[idx]);
    if (!(v > 0.0f)) {
        raw_f = 0.0f;
        return 0u;
    }
    if (spacing == 1u) {
        raw_f = metal::clamp(v, 2.0f, 64.0f);
        uint c = uint(metal::ceil(raw_f));
        return metal::min((c + 1u) & ~1u, 64u);
    }
    if (spacing == 2u) {
        raw_f = metal::clamp(v, 1.0f, 63.0f);
        uint c = uint(metal::ceil(raw_f));
        return metal::min(c | 1u, 63u);
    }
    raw_f = metal::clamp(v, 1.0f, 64.0f);
    return metal::clamp(uint(metal::ceil(raw_f)), 1u, 64u);
}

static inline float vk_tess_edge_t(uint i, uint n, float f, uint spacing) {
    if (i == 0u || n == 0u) return 0.0f;
    if (i >= n) return 1.0f;
    if (spacing == 0u || f >= float(n)) return float(i) / float(n);
    if (spacing == 1u) {
        uint m = n / 2u;
        if (i == m) return 0.5f;
        if (i < m) return float(i) / f;
        return 1.0f - float(n - i) / f;
    }
    // spacing == 2u: fractional_odd (n = 2m + 1 >= 3).
    uint m = (n - 1u) / 2u;
    if (i < m) return float(i) / f;
    if (i == m) return 0.5f - 0.5f / f;
    if (i == m + 1u) return 0.5f + 0.5f / f;
    return 1.0f - float(n - i) / f;
}

template<typename F>
static inline void vk_tess_patch_counts(F factors,
                                        uint pid,
                                        uint domain,
                                        bool point_mode,
                                        uint spacing,
                                        thread uint& out_verts,
                                        thread uint& out_prims) {
    float r = 0.0f;
    if (domain == 2u) {
        // Isolines (Vulkan 23.2.3): outer[0] = line density (equal spacing), outer[1] = segments.
        uint b = pid * 2u;
        uint o0 = vk_tess_seg_count(factors, b + 0u, 0u, r);
        uint o1 = vk_tess_seg_count(factors, b + 1u, spacing, r);
        if (o0 == 0u || o1 == 0u) {
            out_verts = 0u;
            out_prims = 0u;
            return;
        }
        uint verts = o0 * (o1 + 1u);
        out_verts = verts;
        out_prims = point_mode ? verts : (o0 * o1);
        return;
    }
    if (domain == 1u) {
        uint b = pid * 6u;
        uint o0 = vk_tess_seg_count(factors, b + 0u, spacing, r);
        uint o1 = vk_tess_seg_count(factors, b + 1u, spacing, r);
        uint o2 = vk_tess_seg_count(factors, b + 2u, spacing, r);
        uint o3 = vk_tess_seg_count(factors, b + 3u, spacing, r);
        if (o0 == 0u || o1 == 0u || o2 == 0u || o3 == 0u) {
            out_verts = 0u;
            out_prims = 0u;
            return;
        }
        uint min_in = (spacing == 1u) ? 2u : 1u;
        uint i0 = metal::max(vk_tess_seg_count(factors, b + 4u, spacing, r), min_in);
        uint i1 = metal::max(vk_tess_seg_count(factors, b + 5u, spacing, r), min_in);
        if (o0 == 1u && o1 == 1u && o2 == 1u && o3 == 1u && i0 == 1u && i1 == 1u) {
            out_verts = 4u;
            out_prims = point_mode ? 4u : 2u;
            return;
        }
        uint sub_min = (spacing == 2u) ? 3u : 2u;
        i0 = metal::max(i0, sub_min);
        i1 = metal::max(i1, sub_min);
        uint verts = o0 + o1 + o2 + o3 + (i0 - 1u) * (i1 - 1u);
        uint tris = o0 + o1 + o2 + o3 + 2u * (i0 * i1 - i0 - i1);
        out_verts = verts;
        out_prims = point_mode ? verts : tris;
        return;
    }
    uint b = pid * 4u;
    uint o0 = vk_tess_seg_count(factors, b + 0u, spacing, r);
    uint o1 = vk_tess_seg_count(factors, b + 1u, spacing, r);
    uint o2 = vk_tess_seg_count(factors, b + 2u, spacing, r);
    if (o0 == 0u || o1 == 0u || o2 == 0u) {
        out_verts = 0u;
        out_prims = 0u;
        return;
    }
    uint min_in = (spacing == 1u) ? 2u : 1u;
    uint inn = metal::max(vk_tess_seg_count(factors, b + 3u, spacing, r), min_in);
    if (o0 == 1u && o1 == 1u && o2 == 1u && inn == 1u) {
        out_verts = 3u;
        out_prims = point_mode ? 3u : 1u;
        return;
    }
    inn = metal::max(inn, (spacing == 2u) ? 3u : 2u);
    uint verts = o0 + o1 + o2;
    uint k = inn - 2u;
    uint tris = o0 + o1 + o2 + 3u * k;
    uint steps = k >> 1u;
    uint sum_k = steps * (k - steps + 1u);
    verts += 3u * sum_k;
    tris += 6u * (sum_k - steps);
    k &= 1u;
    if (k == 1u) {
        verts += 3u;
        tris += 1u;
    } else {
        verts += 1u;
    }
    out_verts = verts;
    out_prims = point_mode ? verts : tris;
}

// Receives every primitive of one patch in order. `w` ends at the counted capacity.
struct vk_tess_buffer_sink {
    device float4* dst;
    uint w;
    uint end_w;
    uint pid;
    bool skip(uint) thread { return false; }
    bool done() thread const { return false; }
    void put(float3 a) thread { dst[w++] = float4(a, as_type<float>(pid)); }
    void pt(float3 a) thread { if (w < end_w) put(a); }
    void line(float3 a, float3 b) thread { if (w + 2u <= end_w) { put(a); put(b); } }
    void tri(float3 a, float3 b, float3 c) thread { if (w + 3u <= end_w) { put(a); put(b); put(c); } }
};

// Input triples are wound clockwise in Vulkan's upper-left (u, v) domain (u right, v down).
template<typename S>
static inline void vk_tess_tri(thread S& sink, float3 a, float3 b, float3 c, bool cw) {
    sink.tri(a, cw ? b : c, cw ? c : b);
}

template<typename S>
static inline void vk_tess_strip(thread S& sink, float3 oa, float3 ob, uint no, float fo,
                                 float3 ia, float3 ib, uint ni, float fi, uint spacing, bool cw) {
    if (sink.skip(no + ni)) return;
    uint i = 0u, j = 0u;
    while (i < no || j < ni) {
        float3 po0 = (no > 0u) ? metal::mix(oa, ob, vk_tess_edge_t(i, no, fo, spacing)) : oa;
        float3 pi0 = (ni > 0u) ? metal::mix(ia, ib, vk_tess_edge_t(j, ni, fi, spacing)) : ia;
        bool step_o = (i < no) && (j == ni || (2u * i + 1u) * ni <= (2u * j + 1u) * no);
        if (step_o) {
            float3 po1 = metal::mix(oa, ob, vk_tess_edge_t(i + 1u, no, fo, spacing));
            vk_tess_tri(sink, po0, po1, pi0, cw);
            i += 1u;
        } else {
            float3 pi1 = metal::mix(ia, ib, vk_tess_edge_t(j + 1u, ni, fi, spacing));
            vk_tess_tri(sink, po0, pi1, pi0, cw);
            j += 1u;
        }
    }
}

template<typename F, typename S>
static inline void vk_tess_generate(F factors, uint pid, uint domain, bool cw, bool pt, uint sp,
                                    thread S& sink) {
    if (domain == 2u) {
        uint b = pid * 2u;
        float fo0, fo1;
        uint o0 = vk_tess_seg_count(factors, b + 0u, 0u, fo0);
        uint o1 = vk_tess_seg_count(factors, b + 1u, sp, fo1);
        for (uint j = 0u; j < o0 && !sink.done(); ++j) {
            float v = float(j) / float(o0);
            if (sink.skip(pt ? o1 + 1u : o1)) continue;
            if (pt) {
                for (uint i = 0u; i <= o1; ++i) {
                    float u = vk_tess_edge_t(i, o1, fo1, sp);
                    sink.pt(float3(u, v, 0.0f));
                }
            } else {
                for (uint i = 0u; i < o1; ++i) {
                    float u0 = vk_tess_edge_t(i, o1, fo1, sp);
                    float u1 = vk_tess_edge_t(i + 1u, o1, fo1, sp);
                    sink.line(float3(u0, v, 0.0f), float3(u1, v, 0.0f));
                }
            }
        }
        return;
    }
    if (domain == 1u) {
        uint b = pid * 6u;
        float fo0, fo1, fo2, fo3, fi0, fi1;
        uint o0 = vk_tess_seg_count(factors, b + 0u, sp, fo0);
        uint o1 = vk_tess_seg_count(factors, b + 1u, sp, fo1);
        uint o2 = vk_tess_seg_count(factors, b + 2u, sp, fo2);
        uint o3 = vk_tess_seg_count(factors, b + 3u, sp, fo3);
        uint min_in = (sp == 1u) ? 2u : 1u;
        uint i0 = metal::max(vk_tess_seg_count(factors, b + 4u, sp, fi0), min_in);
        uint i1 = metal::max(vk_tess_seg_count(factors, b + 5u, sp, fi1), min_in);
        float3 q00 = float3(0.0f, 0.0f, 0.0f);
        float3 q10 = float3(1.0f, 0.0f, 0.0f);
        float3 q11 = float3(1.0f, 1.0f, 0.0f);
        float3 q01 = float3(0.0f, 1.0f, 0.0f);
        if (o0 == 1u && o1 == 1u && o2 == 1u && o3 == 1u && i0 == 1u && i1 == 1u) {
            if (pt) {
                sink.pt(q00);
                sink.pt(q10);
                sink.pt(q11);
                sink.pt(q01);
            } else {
                vk_tess_tri(sink, q00, q10, q11, cw);
                vk_tess_tri(sink, q00, q11, q01, cw);
            }
            return;
        }
        uint sub_min = (sp == 2u) ? 3u : 2u;
        if (i0 < sub_min) { i0 = sub_min; fi0 = float(sub_min); }
        if (i1 < sub_min) { i1 = sub_min; fi1 = float(sub_min); }
        if (pt) {
            if (!sink.skip(o1)) for (uint i = 0u; i < o1; ++i) sink.pt(metal::mix(q00, q10, vk_tess_edge_t(i, o1, fo1, sp)));
            if (!sink.skip(o2)) for (uint i = 0u; i < o2; ++i) sink.pt(metal::mix(q10, q11, vk_tess_edge_t(i, o2, fo2, sp)));
            if (!sink.skip(o3)) for (uint i = 0u; i < o3; ++i) sink.pt(metal::mix(q11, q01, vk_tess_edge_t(i, o3, fo3, sp)));
            if (!sink.skip(o0)) for (uint i = 0u; i < o0; ++i) sink.pt(metal::mix(q01, q00, vk_tess_edge_t(i, o0, fo0, sp)));
            for (uint y = 1u; y < i1 && !sink.done(); ++y) {
                if (sink.skip(i0 - 1u)) continue;
                float vy = vk_tess_edge_t(y, i1, fi1, sp);
                for (uint x = 1u; x < i0; ++x) {
                    sink.pt(float3(vk_tess_edge_t(x, i0, fi0, sp), vy, 0.0f));
                }
            }
            return;
        }
        uint m0 = i0 - 2u;
        uint m1 = i1 - 2u;
        float u0 = vk_tess_edge_t(1u, i0, fi0, sp);
        float u1 = vk_tess_edge_t(i0 - 1u, i0, fi0, sp);
        float v0 = vk_tess_edge_t(1u, i1, fi1, sp);
        float v1 = vk_tess_edge_t(i1 - 1u, i1, fi1, sp);
        float3 c00 = float3(u0, v0, 0.0f);
        float3 c10 = float3(u1, v0, 0.0f);
        float3 c11 = float3(u1, v1, 0.0f);
        float3 c01 = float3(u0, v1, 0.0f);
        vk_tess_strip(sink, q00, q10, o1, fo1, c00, c10, m0, float(m0), sp, cw);
        if (sink.done()) return;
        vk_tess_strip(sink, q10, q11, o2, fo2, c10, c11, m1, float(m1), sp, cw);
        if (sink.done()) return;
        vk_tess_strip(sink, q11, q01, o3, fo3, c11, c01, m0, float(m0), sp, cw);
        if (sink.done()) return;
        vk_tess_strip(sink, q01, q00, o0, fo0, c01, c00, m1, float(m1), sp, cw);
        for (uint y = 0u; y < m1 && !sink.done(); ++y) {
            if (sink.skip(2u * m0)) continue;
            float ya = vk_tess_edge_t(y + 1u, i1, fi1, sp);
            float yb = vk_tess_edge_t(y + 2u, i1, fi1, sp);
            for (uint x = 0u; x < m0; ++x) {
                float xa = vk_tess_edge_t(x + 1u, i0, fi0, sp);
                float xb = vk_tess_edge_t(x + 2u, i0, fi0, sp);
                float3 p00 = float3(xa, ya, 0.0f);
                float3 p10 = float3(xb, ya, 0.0f);
                float3 p11 = float3(xb, yb, 0.0f);
                float3 p01 = float3(xa, yb, 0.0f);
                vk_tess_tri(sink, p00, p10, p11, cw);
                vk_tess_tri(sink, p00, p11, p01, cw);
            }
        }
        return;
    }
    uint b = pid * 4u;
    float fo0, fo1, fo2, finn_raw;
    uint o0 = vk_tess_seg_count(factors, b + 0u, sp, fo0);
    uint o1 = vk_tess_seg_count(factors, b + 1u, sp, fo1);
    uint o2 = vk_tess_seg_count(factors, b + 2u, sp, fo2);
    uint min_in = (sp == 1u) ? 2u : 1u;
    uint inn = metal::max(vk_tess_seg_count(factors, b + 3u, sp, finn_raw), min_in);
    float3 t0 = float3(1.0f, 0.0f, 0.0f);
    float3 t1 = float3(0.0f, 1.0f, 0.0f);
    float3 t2 = float3(0.0f, 0.0f, 1.0f);
    if (o0 == 1u && o1 == 1u && o2 == 1u && inn == 1u) {
        if (pt) {
            sink.pt(t0);
            sink.pt(t1);
            sink.pt(t2);
        } else {
            vk_tess_tri(sink, t0, t1, t2, cw);
        }
        return;
    }
    uint sub_min = (sp == 2u) ? 3u : 2u;
    if (inn < sub_min) { inn = sub_min; }
    float finn = float(inn);
    uint k_in = inn - 2u;
    float s = (1.0f - float(k_in) / finn) / 3.0f;
    float3 c0 = float3(1.0f - 2.0f * s, s, s);
    float3 c1 = float3(s, 1.0f - 2.0f * s, s);
    float3 c2 = float3(s, s, 1.0f - 2.0f * s);
    if (pt) {
        if (!sink.skip(o0)) for (uint i = 0u; i < o0; ++i) sink.pt(metal::mix(t1, t2, vk_tess_edge_t(i, o0, fo0, sp)));
        if (!sink.skip(o1)) for (uint i = 0u; i < o1; ++i) sink.pt(metal::mix(t2, t0, vk_tess_edge_t(i, o1, fo1, sp)));
        if (!sink.skip(o2)) for (uint i = 0u; i < o2; ++i) sink.pt(metal::mix(t0, t1, vk_tess_edge_t(i, o2, fo2, sp)));
        uint k = k_in;
        float3 r0 = c0, r1 = c1, r2 = c2;
        while (k >= 2u && !sink.done()) {
            if (!sink.skip(k)) for (uint i = 0u; i < k; ++i) sink.pt(metal::mix(r1, r2, float(i) / float(k)));
            if (!sink.skip(k)) for (uint i = 0u; i < k; ++i) sink.pt(metal::mix(r2, r0, float(i) / float(k)));
            if (!sink.skip(k)) for (uint i = 0u; i < k; ++i) sink.pt(metal::mix(r0, r1, float(i) / float(k)));
            k -= 2u;
            float sn = (1.0f - float(k) / finn) / 3.0f;
            r0 = float3(1.0f - 2.0f * sn, sn, sn);
            r1 = float3(sn, 1.0f - 2.0f * sn, sn);
            r2 = float3(sn, sn, 1.0f - 2.0f * sn);
        }
        if (k == 1u) {
            sink.pt(r0);
            sink.pt(r1);
            sink.pt(r2);
        } else {
            sink.pt(float3(1.0f / 3.0f));
        }
        return;
    }
    vk_tess_strip(sink, t1, t2, o0, fo0, c1, c2, k_in, float(k_in), sp, cw);
    vk_tess_strip(sink, t2, t0, o1, fo1, c2, c0, k_in, float(k_in), sp, cw);
    vk_tess_strip(sink, t0, t1, o2, fo2, c0, c1, k_in, float(k_in), sp, cw);
    uint k = k_in;
    float3 r0 = c0, r1 = c1, r2 = c2;
    while (k >= 2u && !sink.done()) {
        uint kn = k - 2u;
        float sn = (1.0f - float(kn) / finn) / 3.0f;
        float3 n0 = float3(1.0f - 2.0f * sn, sn, sn);
        float3 n1 = float3(sn, 1.0f - 2.0f * sn, sn);
        float3 n2 = float3(sn, sn, 1.0f - 2.0f * sn);
        vk_tess_strip(sink, r1, r2, k, float(k), n1, n2, kn, float(kn), 0u, cw);
        if (sink.done()) return;
        vk_tess_strip(sink, r2, r0, k, float(k), n2, n0, kn, float(kn), 0u, cw);
        if (sink.done()) return;
        vk_tess_strip(sink, r0, r1, k, float(k), n0, n1, kn, float(kn), 0u, cw);
        k = kn;
        r0 = n0; r1 = n1; r2 = n2;
    }
    if (k == 1u) {
        vk_tess_tri(sink, r0, r1, r2, cw);
    }
}
"#
    };
}
