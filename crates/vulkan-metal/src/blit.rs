//! Fullscreen Metal 4 blit pipelines for `vkCmdBlitImage[2]` (scaling, flips,
//! format conversion, nearest/linear filtering, 2D/2D-array/3D, color & depth).
//!
//! [`BLIT_MSL`] is compiled into the shared `utilities*.metallib` during offline
//! prewarm (`port-loader/src/shader_prewarm.rs`) so sealed macOS and iOS bundles
//! execute blits without runtime MSL compilation. Unsealed sessions fall back to
//! compiling [`BLIT_MSL`] once via `metal-core`.

use metal_core::{pipeline as mc_pipe, Device};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Portable MSL 4.0 vertex and fragment entry points for `vkCmdBlitImage`.
/// Prefixed with `vk_blit_` so it appends cleanly onto `clear::bundled_source()`.
pub const BLIT_MSL: &str = r#"
#include <metal_stdlib>

struct vk_blit_params {
    float4 uv_rect; // (u0, v0, u1 - u0, v1 - v0)
    float  slice_or_z;
    float  mip;
    uint   layer;
    uint   _pad;
};

struct vk_blit_vs_out {
    float4 pos [[position]];
    float2 uv;
};

vertex vk_blit_vs_out vk_blit_vs(uint vid [[vertex_id]],
                                 constant vk_blit_params& p [[buffer(0)]]) {
    const float2 corners[3] = {
        float2(0.0, 0.0),
        float2(2.0, 0.0),
        float2(0.0, 2.0),
    };
    float2 t = corners[vid];
    vk_blit_vs_out o;
    o.pos = float4(t.x * 2.0 - 1.0, 1.0 - t.y * 2.0, 0.0, 1.0);
    o.uv  = p.uv_rect.xy + t * p.uv_rect.zw;
    return o;
}

fragment float4 vk_blit_fs_2d_f_near(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, in.uv, metal::level(p.mip));
}

fragment float4 vk_blit_fs_2d_f_lin(vk_blit_vs_out in [[stage_in]],
                                    constant vk_blit_params& p [[buffer(0)]],
                                    metal::texture2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, in.uv, metal::level(p.mip));
}

fragment uint4 vk_blit_fs_2d_u(vk_blit_vs_out in [[stage_in]],
                               constant vk_blit_params& p [[buffer(0)]],
                               metal::texture2d<uint> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, mip);
}

fragment int4 vk_blit_fs_2d_i(vk_blit_vs_out in [[stage_in]],
                              constant vk_blit_params& p [[buffer(0)]],
                              metal::texture2d<int> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, mip);
}

fragment float4 vk_blit_fs_2da_f_near(vk_blit_vs_out in [[stage_in]],
                                      constant vk_blit_params& p [[buffer(0)]],
                                      metal::texture2d_array<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, in.uv, p.layer, metal::level(p.mip));
}

fragment float4 vk_blit_fs_2da_f_lin(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture2d_array<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, in.uv, p.layer, metal::level(p.mip));
}

fragment uint4 vk_blit_fs_2da_u(vk_blit_vs_out in [[stage_in]],
                                constant vk_blit_params& p [[buffer(0)]],
                                metal::texture2d_array<uint> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, p.layer, mip);
}

fragment int4 vk_blit_fs_2da_i(vk_blit_vs_out in [[stage_in]],
                               constant vk_blit_params& p [[buffer(0)]],
                               metal::texture2d_array<int> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, p.layer, mip);
}

fragment float4 vk_blit_fs_3d_f_near(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture3d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, float3(in.uv, p.slice_or_z), metal::level(p.mip));
}

fragment float4 vk_blit_fs_3d_f_lin(vk_blit_vs_out in [[stage_in]],
                                    constant vk_blit_params& p [[buffer(0)]],
                                    metal::texture3d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, float3(in.uv, p.slice_or_z), metal::level(p.mip));
}

struct vk_blit_depth_out {
    float depth [[depth(any)]];
};

fragment vk_blit_depth_out vk_blit_fs_depth_2d(vk_blit_vs_out in [[stage_in]],
                                               constant vk_blit_params& p [[buffer(0)]],
                                               metal::depth2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    vk_blit_depth_out o;
    o.depth = tex.sample(s, in.uv, metal::level(p.mip));
    return o;
}

struct vk_rt_instances_params {
    ulong src;
    ulong dst;
    ulong header;
    ulong tlas_id;
    ulong null_blas_id;
    uint  dst_offset;
    uint  count;
    uint  init_header;
    uint  pointers;
};

struct vk_rt_src_inst {
    float m[12];
    uint  id_and_mask;
    uint  sbt_and_flags;
    ulong blas_ref;
};

struct vk_rt_dst_inst {
    float m[12];
    uint  options;
    uint  mask;
    uint  ift;
    uint  user_id;
    ulong asid;
};

kernel void vk_rt_instances(constant vk_rt_instances_params& p [[buffer(0)]],
                            uint i [[thread_position_in_grid]]) {
    if (p.init_header != 0u && i == 0u) {
        device ulong* h = reinterpret_cast<device ulong*>(p.header);
        h[0] = p.tlas_id;
        h[1] = p.header + 64ul;
        for (uint k = 2u; k < 8u; ++k) h[k] = 0ul;
    }
    if (i >= p.count) return;
    uint idx = p.dst_offset + i;
    device vk_rt_dst_inst& d = reinterpret_cast<device vk_rt_dst_inst*>(p.dst)[idx];
    device uint* sbt_offsets = reinterpret_cast<device uint*>(p.header + 64ul);
    ulong sa = p.pointers != 0u
        ? reinterpret_cast<const device ulong*>(p.src)[i]
        : (p.src + ulong(i) * 64ul);
    ulong blas = 0ul;
    uint id_mask = 0u;
    uint sbt_flags = 0u;
    if (sa != 0ul) {
        const device vk_rt_src_inst& s = *reinterpret_cast<const device vk_rt_src_inst*>(sa);
        for (uint row = 0u; row < 3u; ++row) {
            for (uint col = 0u; col < 4u; ++col) {
                d.m[3u * col + row] = s.m[4u * row + col];
            }
        }
        id_mask = s.id_and_mask;
        sbt_flags = s.sbt_and_flags;
        blas = s.blas_ref;
    } else {
        for (uint k = 0u; k < 12u; ++k) d.m[k] = 0.0f;
    }
    bool active = blas != 0ul;
    d.options = (sbt_flags >> 24u) & 0xFu;
    d.mask = active ? (id_mask >> 24u) : 0u;
    d.ift = 0u;
    d.user_id = id_mask & 0x00FFFFFFu;
    d.asid = active ? blas : p.null_blas_id;
    sbt_offsets[idx] = active ? (sbt_flags & 0x00FFFFFFu) : 0u;
}

struct vk_clamp_mesh_indirect_params {
    ulong src_addr;
    ulong dst_addr;
    ulong count_addr;
    uint  max_draws;
    uint  stride;
};

kernel void vk_clamp_mesh_indirect(constant vk_clamp_mesh_indirect_params& p [[buffer(0)]],
                                   uint i [[thread_position_in_grid]]) {
    if (i >= p.max_draws) return;
    uint n = metal::min(*reinterpret_cast<const device uint*>(p.count_addr), p.max_draws);
    device uint* dst = reinterpret_cast<device uint*>(p.dst_addr + ulong(i) * 12ul);
    if (i < n) {
        const device uint* src = reinterpret_cast<const device uint*>(p.src_addr + ulong(i) * ulong(p.stride));
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
    } else {
        dst[0] = 0u;
        dst[1] = 0u;
        dst[2] = 0u;
    }
}

struct vk_patch_ray_indirect_params {
    ulong indirect_addr; // 0 => use inline_grid
    ulong args_addr;
    ulong out_grid_addr; // 6*u32 MTLDispatchThreadsIndirectArguments (0 => skip)
    ulong rgen_addr;     // optional SBT entry address for multi-raygen selection (0 => always active)
    uint  want_group;
    uint  inline_x;
    uint  inline_y;
    uint  inline_z;
    uint  tile_x;
    uint  tile_y;
    uint  max_tg;
    uint  _pad;
};

kernel void vk_patch_ray_indirect(constant vk_patch_ray_indirect_params& p [[buffer(0)]],
                                  uint gid [[thread_position_in_grid]]) {
    if (gid != 0u) return;
    uint gx = p.inline_x;
    uint gy = p.inline_y;
    uint gz = p.inline_z;
    if (p.indirect_addr != 0ul) {
        const device uint* g = reinterpret_cast<const device uint*>(p.indirect_addr);
        gx = g[0];
        gy = g[1];
        gz = g[2];
    }
    if (p.rgen_addr != 0ul) {
        const device uint* h = reinterpret_cast<const device uint*>(p.rgen_addr);
        if (h[0] != 0x50465254u || h[1] != p.want_group) {
            gx = 0u;
            gy = 0u;
            gz = 0u;
        }
    }
    device ulong* a = reinterpret_cast<device ulong*>(p.args_addr);
    a[7] = ulong(gx) | (ulong(gy) << 32ul);
    a[8] = ulong(gz);
    if (p.out_grid_addr != 0ul) {
        device uint* og = reinterpret_cast<device uint*>(p.out_grid_addr);
        og[0] = gx;
        og[1] = gy;
        og[2] = gz;
        if (gx == 0u || gy == 0u || gz == 0u) {
            og[3] = 1u;
            og[4] = 1u;
            og[5] = 1u;
        } else {
            uint max_t = metal::max(p.max_tg, 1u);
            uint tx = metal::max(p.tile_x, 1u);
            uint ty = metal::max(p.tile_y, 1u);
            if (gy == 1u && gz == 1u) {
                tx = metal::min(gx, metal::max(1u, metal::min(max_t, tx * ty)));
                ty = 1u;
            } else {
                while (tx * ty > max_t && (tx > 1u || ty > 1u)) {
                    if (tx >= ty && tx > 1u) tx = metal::max(tx >> 1u, 1u);
                    else ty = metal::max(ty >> 1u, 1u);
                }
                while (ty > gy && ty > 1u) {
                    uint ny = metal::max(ty >> 1u, 1u);
                    if (tx < gx && (tx << 1u) * ny <= max_t) tx <<= 1u;
                    ty = ny;
                }
                tx = metal::clamp(tx, 1u, gx);
                ty = metal::clamp(ty, 1u, gy);
            }
            og[3] = tx;
            og[4] = ty;
            og[5] = 1u;
        }
    }
}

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
    return ushort(p[0]) | (ushort(p[1]) << 8u);
}

static inline uint vk_rd_u32(const device uchar* p) {
    return uint(p[0]) | (uint(p[1]) << 8u) | (uint(p[2]) << 16u) | (uint(p[3]) << 24u);
}

kernel void vk_unpack_verts(constant vk_unpack_verts_params& p [[buffer(0)]],
                            uint i [[thread_position_in_grid]]) {
    if (i >= p.vertex_count) return;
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
    device uint* dst = reinterpret_cast<device uint*>(p.dst_addr) + ulong(i) * ulong(p.dst_stride);
    const device vk_unpack_attr* attrs = reinterpret_cast<const device vk_unpack_attr*>(p.attrs_addr);
    for (uint ai = 0u; ai < p.attr_count; ++ai) {
        vk_unpack_attr a = attrs[ai];
        if (a.per_instance == 2u) {
            dst[a.dst_word_off] = vid;
            continue;
        }
        if (a.per_instance == 3u) {
            dst[a.dst_word_off] = p.instance_id;
            continue;
        }
        uint out[4] = { 0u, 0u, 0u, (a.dst_scalar == 0u) ? 0x3F800000u : 1u };
        if (a.buf_addr != 0ul) {
            uint elem = (a.per_instance == 1u) ? p.instance_id : vid;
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
                case 37u: // RGBA8_UNORM
                    out[0] = as_type<uint>(float(bp[0]) / 255.0f);
                    out[1] = as_type<uint>(float(bp[1]) / 255.0f);
                    out[2] = as_type<uint>(float(bp[2]) / 255.0f);
                    out[3] = as_type<uint>(float(bp[3]) / 255.0f);
                    break;
                case 44u: // BGRA8_UNORM
                    out[0] = as_type<uint>(float(bp[2]) / 255.0f);
                    out[1] = as_type<uint>(float(bp[1]) / 255.0f);
                    out[2] = as_type<uint>(float(bp[0]) / 255.0f);
                    out[3] = as_type<uint>(float(bp[3]) / 255.0f);
                    break;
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

struct vk_ycbcr_params {
    uint width;
    uint height;
    uint fmt_kind;      // 0=2plane(Y,CbCr), 1=3plane(Y,Cb,Cr), 2=G8B8G8R8, 3=B8G8R8G8
    uint bit_depth;     // 8, 10 (upper 10 of 16), 16
    uint model;         // 0=RGB_ID, 1=YCBCR_ID, 2=709, 3=601, 4=2020
    uint range;         // 0=FULL, 1=NARROW
    uint sub_x;         // 1 or 2
    uint sub_y;         // 1 or 2
    uint x_off;         // 0=COSITED_EVEN, 1=MIDPOINT
    uint y_off;         // 0=COSITED_EVEN, 1=MIDPOINT
    uint chroma_filter; // 0=NEAREST, 1=LINEAR
    uint _pad;
    uint swizzle[4];    // 0=ID, 1=ZERO, 2=ONE, 3=R, 4=G, 5=B, 6=A
};

static inline float vk_ycbcr_swiz(float4 c, uint code, float id_val) {
    switch (code) {
        case 1u: return 0.0f;
        case 2u: return 1.0f;
        case 3u: return c.r;
        case 4u: return c.g;
        case 5u: return c.b;
        case 6u: return c.a;
        default: return id_val;
    }
}

kernel void vk_ycbcr_to_rgba(constant vk_ycbcr_params& p [[buffer(0)]],
                             metal::texture2d<float> p0 [[texture(0)]],
                             metal::texture2d<float> p1 [[texture(1)]],
                             metal::texture2d<float> p2 [[texture(2)]],
                             metal::texture2d<float, metal::access::write> dst [[texture(3)]],
                             uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= p.width || gid.y >= p.height) return;
    float y_val = 0.0f;
    float cb_val = 0.5f;
    float cr_val = 0.5f;
    if (p.fmt_kind == 2u || p.fmt_kind == 3u) {
        uint cw = metal::max(p0.get_width(), 1u);
        uint pair_x = metal::min(gid.x >> 1u, cw - 1u);
        float4 pair = p0.read(uint2(pair_x, gid.y));
        bool odd = (gid.x & 1u) != 0u;
        if (p.fmt_kind == 2u) {
            y_val = odd ? pair.b : pair.r;
            if (p.chroma_filter != 0u && p.sub_x == 2u) {
                float fx = p.x_off == 0u ? (float(gid.x) * 0.5f) : ((float(gid.x) + 0.5f) * 0.5f - 0.5f);
                int x0 = metal::clamp(int(metal::floor(fx)), 0, int(cw) - 1);
                int x1 = metal::clamp(x0 + 1, 0, int(cw) - 1);
                float t = metal::clamp(fx - float(x0), 0.0f, 1.0f);
                float4 a0 = p0.read(uint2(uint(x0), gid.y));
                float4 a1 = p0.read(uint2(uint(x1), gid.y));
                cb_val = metal::mix(a0.g, a1.g, t);
                cr_val = metal::mix(a0.a, a1.a, t);
            } else {
                cb_val = pair.g;
                cr_val = pair.a;
            }
        } else {
            y_val = odd ? pair.a : pair.g;
            if (p.chroma_filter != 0u && p.sub_x == 2u) {
                float fx = p.x_off == 0u ? (float(gid.x) * 0.5f) : ((float(gid.x) + 0.5f) * 0.5f - 0.5f);
                int x0 = metal::clamp(int(metal::floor(fx)), 0, int(cw) - 1);
                int x1 = metal::clamp(x0 + 1, 0, int(cw) - 1);
                float t = metal::clamp(fx - float(x0), 0.0f, 1.0f);
                float4 a0 = p0.read(uint2(uint(x0), gid.y));
                float4 a1 = p0.read(uint2(uint(x1), gid.y));
                cb_val = metal::mix(a0.r, a1.r, t);
                cr_val = metal::mix(a0.b, a1.b, t);
            } else {
                cb_val = pair.r;
                cr_val = pair.b;
            }
        }
    } else {
        y_val = p0.read(gid).r;
        uint cw = metal::max(p1.get_width(), 1u);
        uint ch = metal::max(p1.get_height(), 1u);
        if (p.chroma_filter == 0u) {
            uint2 cc = uint2(metal::min(gid.x / p.sub_x, cw - 1u),
                             metal::min(gid.y / p.sub_y, ch - 1u));
            if (p.fmt_kind == 0u) {
                float2 uv = p1.read(cc).rg;
                cb_val = uv.x;
                cr_val = uv.y;
            } else {
                cb_val = p1.read(cc).r;
                cr_val = p2.read(cc).r;
            }
        } else {
            float u = (p.sub_x == 1u)
                ? (float(gid.x) + 0.5f) / float(cw)
                : ((p.x_off == 0u ? (float(gid.x) + 1.0f) : (float(gid.x) + 0.5f)) / float(2u * cw));
            float v = (p.sub_y == 1u)
                ? (float(gid.y) + 0.5f) / float(ch)
                : ((p.y_off == 0u ? (float(gid.y) + 1.0f) : (float(gid.y) + 0.5f)) / float(2u * ch));
            constexpr metal::sampler sl(metal::coord::normalized,
                                        metal::address::clamp_to_edge,
                                        metal::filter::linear);
            if (p.fmt_kind == 0u) {
                float2 uv = p1.sample(sl, float2(u, v), metal::level(0.0f)).rg;
                cb_val = uv.x;
                cr_val = uv.y;
            } else {
                cb_val = p1.sample(sl, float2(u, v), metal::level(0.0f)).r;
                cr_val = p2.sample(sl, float2(u, v), metal::level(0.0f)).r;
            }
        }
    }
    if (p.bit_depth == 10u) {
        y_val = (y_val * 65535.0f) / 64.0f / 1023.0f;
        cb_val = (cb_val * 65535.0f) / 64.0f / 1023.0f;
        cr_val = (cr_val * 65535.0f) / 64.0f / 1023.0f;
    }
    // Vulkan canonical channels: R=Cr, G=Y, B=Cb, A=1.
    float4 raw = float4(cr_val, y_val, cb_val, 1.0f);
    float4 sw = float4(
        vk_ycbcr_swiz(raw, p.swizzle[0], raw.r),
        vk_ycbcr_swiz(raw, p.swizzle[1], raw.g),
        vk_ycbcr_swiz(raw, p.swizzle[2], raw.b),
        vk_ycbcr_swiz(raw, p.swizzle[3], raw.a)
    );
    if (p.model == 0u) {
        dst.write(sw, gid);
        return;
    }
    float maxv = (p.bit_depth == 16u) ? 65535.0f : ((p.bit_depth == 10u) ? 1023.0f : 255.0f);
    float half_c = (p.bit_depth == 16u) ? 32768.0f : ((p.bit_depth == 10u) ? 512.0f : 128.0f);
    float sc = (p.bit_depth == 16u) ? 256.0f : ((p.bit_depth == 10u) ? 4.0f : 1.0f);
    float cr = sw.r * maxv;
    float y = sw.g * maxv;
    float cb = sw.b * maxv;
    if (p.range == 1u) {
        y = (y - 16.0f * sc) / (219.0f * sc);
        cb = (cb - 128.0f * sc) / (224.0f * sc);
        cr = (cr - 128.0f * sc) / (224.0f * sc);
    } else {
        y = y / maxv;
        cb = (cb - half_c) / maxv;
        cr = (cr - half_c) / maxv;
    }
    if (p.model == 1u) {
        dst.write(float4(cr, y, cb, sw.a), gid);
        return;
    }
    float kr = 0.2126f, kb = 0.0722f;
    if (p.model == 3u) { kr = 0.299f; kb = 0.114f; }
    else if (p.model == 4u) { kr = 0.2627f; kb = 0.0593f; }
    float kg = 1.0f - kr - kb;
    float r = y + 2.0f * (1.0f - kr) * cr;
    float b = y + 2.0f * (1.0f - kb) * cb;
    float g = y - (2.0f * kb * (1.0f - kb) / kg) * cb - (2.0f * kr * (1.0f - kr) / kg) * cr;
    dst.write(float4(r, g, b, sw.a), gid);
}

static inline uint vk_prim_count(uint topology, uint count) {
    switch (topology) {
        case 0u: return count;
        case 1u: return count / 2u;
        case 2u: return count > 1u ? count - 1u : 0u;
        case 3u: return count / 3u;
        case 4u:
        case 5u: return count > 2u ? count - 2u : 0u;
        case 6u: return count / 4u;
        case 7u: return count > 3u ? count - 3u : 0u;
        case 8u: return count / 6u;
        case 9u: return count >= 6u ? (count - 4u) / 2u : 0u;
        default: return 0u;
    }
}

static inline uint vk_tess_seg_count(const device half* factors, uint idx, uint spacing, thread float& raw_f) {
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

static inline void vk_tess_patch_counts(const device half* factors,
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
    while (k >= 2u) {
        verts += 3u * k;
        tris += 3u * (k + (k - 2u));
        k -= 2u;
    }
    if (k == 1u) {
        verts += 3u;
        tris += 1u;
    } else {
        verts += 1u;
    }
    out_verts = verts;
    out_prims = point_mode ? verts : tris;
}

static inline void vk_tess_emit_pt(device float4* dst, thread uint& w, uint end_w, uint pid, float3 a) {
    if (w >= end_w) return;
    dst[w++] = float4(a, as_type<float>(pid));
}

static inline void vk_tess_emit_line(device float4* dst, thread uint& w, uint end_w, uint pid, float3 a, float3 b) {
    if (w + 2u > end_w) return;
    float pw = as_type<float>(pid);
    dst[w++] = float4(a, pw);
    dst[w++] = float4(b, pw);
}

static inline void vk_tess_emit_tri(device float4* dst,
                                    thread uint& w,
                                    uint end_w,
                                    uint pid,
                                    float3 a,
                                    float3 b,
                                    float3 c,
                                    bool cw) {
    if (w + 3u > end_w) return;
    float pw = as_type<float>(pid);
    // Input triples are wound clockwise in Vulkan's upper-left (u, v) domain (u right, v down).
    dst[w++] = float4(a, pw);
    dst[w++] = float4(cw ? b : c, pw);
    dst[w++] = float4(cw ? c : b, pw);
}

static inline void vk_tess_emit_strip(device float4* dst,
                                      thread uint& w,
                                      uint end_w,
                                      uint pid,
                                      float3 oa,
                                      float3 ob,
                                      uint no,
                                      float fo,
                                      float3 ia,
                                      float3 ib,
                                      uint ni,
                                      float fi,
                                      uint spacing,
                                      bool cw) {
    uint i = 0u, j = 0u;
    while (i < no || j < ni) {
        float3 po0 = (no > 0u) ? metal::mix(oa, ob, vk_tess_edge_t(i, no, fo, spacing)) : oa;
        float3 pi0 = (ni > 0u) ? metal::mix(ia, ib, vk_tess_edge_t(j, ni, fi, spacing)) : ia;
        bool step_o = (i < no) && (j == ni || (2u * i + 1u) * ni <= (2u * j + 1u) * no);
        if (step_o) {
            float3 po1 = metal::mix(oa, ob, vk_tess_edge_t(i + 1u, no, fo, spacing));
            vk_tess_emit_tri(dst, w, end_w, pid, po0, po1, pi0, cw);
            i += 1u;
        } else {
            float3 pi1 = metal::mix(ia, ib, vk_tess_edge_t(j + 1u, ni, fi, spacing));
            vk_tess_emit_tri(dst, w, end_w, pid, po0, pi1, pi0, cw);
            j += 1u;
        }
    }
}

struct vk_tess_count_params {
    ulong factors_addr;
    ulong counts_addr;
    ulong offsets_addr;
    ulong totals_addr;
    uint  patch_count;
    uint  domain;     // 0 = tri, 1 = quad, 2 = isoline
    uint  spacing;
    uint  point_mode;
};

kernel void vk_tess_count(constant vk_tess_count_params& p [[buffer(0)]],
                          uint pid [[thread_position_in_grid]]) {
    if (pid >= p.patch_count) return;
    uint v = 0u, pr = 0u;
    vk_tess_patch_counts(
        reinterpret_cast<const device half*>(p.factors_addr),
        pid,
        p.domain,
        p.point_mode != 0u,
        p.spacing,
        v,
        pr);
    reinterpret_cast<device uint*>(p.counts_addr)[pid] = pr;
}

struct vk_scan_params {
    ulong src_addr;
    ulong dst_addr;
    ulong sums_addr;
    ulong totals_addr; // optional uint[2] { total, overflow } (must start zeroed)
    ulong count_addr;  // optional indirect u32 count (0 => use count)
    uint  count;
    uint  count_mul;
    uint  src_stride;
    uint  is_top;
};

// Deterministic 256-wide (8 x 32-lane SIMD) exact exclusive prefix scan with u32 overflow tracking.
kernel void vk_scan_blocks(constant vk_scan_params& p [[buffer(0)]],
                           uint gid [[thread_position_in_grid]],
                           uint lid [[thread_position_in_threadgroup]],
                           uint bid [[threadgroup_position_in_grid]]) {
    uint n = (p.count_addr != 0ul)
        ? (reinterpret_cast<const device uint*>(p.count_addr)[0] * p.count_mul)
        : p.count;
    uint v = (gid < n)
        ? reinterpret_cast<const device uint*>(p.src_addr)[ulong(gid) * ulong(p.src_stride)]
        : 0u;
    uint hi_v = v >> 16u;
    uint lo_v = v & 0xFFFFu;
    ulong sg_total = (ulong(metal::simd_sum(hi_v)) << 16ul) + ulong(metal::simd_sum(lo_v));
    uint hi_ex = metal::simd_prefix_exclusive_sum(hi_v);
    uint lo_ex = metal::simd_prefix_exclusive_sum(lo_v);
    threadgroup ulong tg_sums[8];
    threadgroup ulong tg_offs[8];
    uint lane = lid & 31u;
    uint sg = lid >> 5u;
    if (lane == 0u) tg_sums[sg] = sg_total;
    metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup);
    if (lid == 0u) {
        ulong acc = 0ul;
        for (uint i = 0u; i < 8u; ++i) {
            tg_offs[i] = acc;
            acc += tg_sums[i];
        }
        bool ov = acc > 0xFFFFFFFFul;
        uint sat = ov ? 0xFFFFFFFFu : uint(acc);
        if (p.sums_addr != 0ul) {
            reinterpret_cast<device uint*>(p.sums_addr)[bid] = sat;
        }
        if (p.totals_addr != 0ul) {
            device metal::atomic_uint* tot =
                reinterpret_cast<device metal::atomic_uint*>(p.totals_addr);
            if (p.is_top != 0u && bid == 0u) {
                metal::atomic_store_explicit(&tot[0], sat, metal::memory_order_relaxed);
            }
            if (ov) {
                metal::atomic_fetch_or_explicit(&tot[1], 1u, metal::memory_order_relaxed);
            }
        }
    }
    metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup);
    if (gid < n) {
        ulong local_ex = (ulong(hi_ex) << 16ul) + ulong(lo_ex) + tg_offs[sg];
        reinterpret_cast<device uint*>(p.dst_addr)[gid] =
            (local_ex > 0xFFFFFFFFul) ? 0xFFFFFFFFu : uint(local_ex);
    }
}

struct vk_scan_add_params {
    ulong dst_addr;
    ulong block_offs_addr;
    ulong totals_addr;
    ulong count_addr;
    uint  count;
    uint  count_mul;
};

kernel void vk_scan_add(constant vk_scan_add_params& p [[buffer(0)]],
                        uint gid [[thread_position_in_grid]],
                        uint bid [[threadgroup_position_in_grid]]) {
    if (bid == 0u) return;
    uint n = (p.count_addr != 0ul)
        ? (reinterpret_cast<const device uint*>(p.count_addr)[0] * p.count_mul)
        : p.count;
    if (gid >= n) return;
    ulong add = ulong(reinterpret_cast<const device uint*>(p.block_offs_addr)[bid]);
    device uint* dst = reinterpret_cast<device uint*>(p.dst_addr);
    ulong sum = ulong(dst[gid]) + add;
    if (sum > 0xFFFFFFFFul) {
        dst[gid] = 0xFFFFFFFFu;
        if (p.totals_addr != 0ul) {
            metal::atomic_fetch_or_explicit(
                reinterpret_cast<device metal::atomic_uint*>(p.totals_addr) + 1u,
                1u,
                metal::memory_order_relaxed);
        }
    } else {
        dst[gid] = uint(sum);
    }
}

struct vk_geom_compact_params {
    ulong draws_addr;
    ulong offsets_addr;
    ulong src_idx_addr;
    ulong dst_idx_addr;
    ulong totals_addr;
    ulong compact_draw_addr; // 4*u32 MTLDrawPrimitivesIndirectArguments
    ulong clip_ind_addr;     // optional 3*u32 MTLDispatchThreadgroupsIndirectArguments
    ulong count_addr;        // optional indirect primitive count (0 => use threads)
    uint  threads;
    uint  count_mul;
    uint  out_arity;
    uint  clip_tg;
};

kernel void vk_geom_compact(constant vk_geom_compact_params& p [[buffer(0)]],
                            uint gid [[thread_position_in_grid]]) {
    uint n = (p.count_addr != 0ul)
        ? (reinterpret_cast<const device uint*>(p.count_addr)[0] * p.count_mul)
        : p.threads;
    if (gid == 0u) {
        uint tv = reinterpret_cast<const device uint*>(p.totals_addr)[0];
        device uint* cd = reinterpret_cast<device uint*>(p.compact_draw_addr);
        cd[0] = tv;
        cd[1] = 1u;
        cd[2] = 0u;
        cd[3] = 0u;
        if (p.clip_ind_addr != 0ul && p.out_arity != 0u) {
            uint tp = tv / p.out_arity;
            uint tg = metal::max(p.clip_tg, 1u);
            device uint* ci = reinterpret_cast<device uint*>(p.clip_ind_addr);
            ci[0] = (tp + tg - 1u) / tg;
            ci[1] = 1u;
            ci[2] = 1u;
        }
    }
    if (gid >= n) return;
    const device uint* d = reinterpret_cast<const device uint*>(p.draws_addr) + ulong(gid) * 6ul;
    uint cnt = d[0];
    if (cnt == 0u) return;
    uint src_off = d[2];
    uint dst_off = reinterpret_cast<const device uint*>(p.offsets_addr)[gid];
    const device uint* src = reinterpret_cast<const device uint*>(p.src_idx_addr) + ulong(src_off);
    device uint* dst = reinterpret_cast<device uint*>(p.dst_idx_addr) + ulong(dst_off);
    for (uint i = 0u; i < cnt; ++i) {
        dst[i] = src[i];
    }
}

struct vk_tess_prepare_indirect_params {
    ulong totals_addr;
    ulong eval_params_addr;
    ulong eval_ind_addr;   // 3*u32 MTLDispatchThreadgroupsIndirectArguments (tg=64)
    ulong expand_ind_addr; // optional 6*u32 MTLDispatchThreadsIndirectArguments
    ulong draw_ind_addr;   // optional 4*u32 MTLDrawPrimitivesIndirectArguments
    ulong clip_ind_addr;   // optional 3*u32 MTLDispatchThreadgroupsIndirectArguments (tg=util_tg)
    ulong pstats_dst;      // optional active pipeline-stats query slot base
    uint  invocations;
    uint  geom_tg;
    uint  util_tg;
    uint  arity;           // 1 = points, 2 = lines, 3 = triangles
    uint  write_pstats;    // 0 = none, 1 = tess+geom (GS_INV+TES_INV), 2 = tess (TES_INV + optional CLIP_INV)
    uint  write_clip_inv;
};

struct vk_tess_emit_params {
    ulong factors_addr;
    ulong counts_addr;
    ulong offsets_addr;
    ulong out_coords_addr;
    uint  patch_count;
    uint  domain;
    uint  is_cw;
    uint  spacing;
    uint  point_mode;
    uint  _pad;
};

kernel void vk_tess_emit(constant vk_tess_emit_params& p [[buffer(0)]],
                         uint pid [[thread_position_in_grid]]) {
    if (pid >= p.patch_count) return;
    uint prim_count = reinterpret_cast<const device uint*>(p.counts_addr)[pid];
    if (prim_count == 0u) return;
    uint prim_off = reinterpret_cast<const device uint*>(p.offsets_addr)[pid];
    bool pt = p.point_mode != 0u;
    uint arity = pt ? 1u : ((p.domain == 2u) ? 2u : 3u);
    device float4* dst = reinterpret_cast<device float4*>(p.out_coords_addr);
    uint w = prim_off * arity;
    uint end_w = w + prim_count * arity;
    const device half* factors = reinterpret_cast<const device half*>(p.factors_addr);
    bool cw = p.is_cw != 0u;
    uint sp = p.spacing;
    if (p.domain == 2u) {
        uint b = pid * 2u;
        float fo0, fo1;
        uint o0 = vk_tess_seg_count(factors, b + 0u, 0u, fo0);
        uint o1 = vk_tess_seg_count(factors, b + 1u, sp, fo1);
        for (uint j = 0u; j < o0; ++j) {
            float v = float(j) / float(o0);
            if (pt) {
                for (uint i = 0u; i <= o1; ++i) {
                    float u = vk_tess_edge_t(i, o1, fo1, sp);
                    vk_tess_emit_pt(dst, w, end_w, pid, float3(u, v, 0.0f));
                }
            } else {
                for (uint i = 0u; i < o1; ++i) {
                    float u0 = vk_tess_edge_t(i, o1, fo1, sp);
                    float u1 = vk_tess_edge_t(i + 1u, o1, fo1, sp);
                    vk_tess_emit_line(dst, w, end_w, pid, float3(u0, v, 0.0f), float3(u1, v, 0.0f));
                }
            }
        }
        return;
    }
    if (p.domain == 1u) {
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
                vk_tess_emit_pt(dst, w, end_w, pid, q00);
                vk_tess_emit_pt(dst, w, end_w, pid, q10);
                vk_tess_emit_pt(dst, w, end_w, pid, q11);
                vk_tess_emit_pt(dst, w, end_w, pid, q01);
            } else {
                vk_tess_emit_tri(dst, w, end_w, pid, q00, q10, q11, cw);
                vk_tess_emit_tri(dst, w, end_w, pid, q00, q11, q01, cw);
            }
            return;
        }
        uint sub_min = (sp == 2u) ? 3u : 2u;
        if (i0 < sub_min) { i0 = sub_min; fi0 = float(sub_min); }
        if (i1 < sub_min) { i1 = sub_min; fi1 = float(sub_min); }
        if (pt) {
            for (uint i = 0u; i < o1; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(q00, q10, vk_tess_edge_t(i, o1, fo1, sp)));
            for (uint i = 0u; i < o2; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(q10, q11, vk_tess_edge_t(i, o2, fo2, sp)));
            for (uint i = 0u; i < o3; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(q11, q01, vk_tess_edge_t(i, o3, fo3, sp)));
            for (uint i = 0u; i < o0; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(q01, q00, vk_tess_edge_t(i, o0, fo0, sp)));
            for (uint y = 1u; y < i1; ++y) {
                float vy = vk_tess_edge_t(y, i1, fi1, sp);
                for (uint x = 1u; x < i0; ++x) {
                    vk_tess_emit_pt(dst, w, end_w, pid, float3(vk_tess_edge_t(x, i0, fi0, sp), vy, 0.0f));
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
        vk_tess_emit_strip(dst, w, end_w, pid, q00, q10, o1, fo1, c00, c10, m0, float(m0), sp, cw);
        vk_tess_emit_strip(dst, w, end_w, pid, q10, q11, o2, fo2, c10, c11, m1, float(m1), sp, cw);
        vk_tess_emit_strip(dst, w, end_w, pid, q11, q01, o3, fo3, c11, c01, m0, float(m0), sp, cw);
        vk_tess_emit_strip(dst, w, end_w, pid, q01, q00, o0, fo0, c01, c00, m1, float(m1), sp, cw);
        for (uint y = 0u; y < m1; ++y) {
            float ya = vk_tess_edge_t(y + 1u, i1, fi1, sp);
            float yb = vk_tess_edge_t(y + 2u, i1, fi1, sp);
            for (uint x = 0u; x < m0; ++x) {
                float xa = vk_tess_edge_t(x + 1u, i0, fi0, sp);
                float xb = vk_tess_edge_t(x + 2u, i0, fi0, sp);
                float3 p00 = float3(xa, ya, 0.0f);
                float3 p10 = float3(xb, ya, 0.0f);
                float3 p11 = float3(xb, yb, 0.0f);
                float3 p01 = float3(xa, yb, 0.0f);
                vk_tess_emit_tri(dst, w, end_w, pid, p00, p10, p11, cw);
                vk_tess_emit_tri(dst, w, end_w, pid, p00, p11, p01, cw);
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
            vk_tess_emit_pt(dst, w, end_w, pid, t0);
            vk_tess_emit_pt(dst, w, end_w, pid, t1);
            vk_tess_emit_pt(dst, w, end_w, pid, t2);
        } else {
            vk_tess_emit_tri(dst, w, end_w, pid, t0, t1, t2, cw);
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
        for (uint i = 0u; i < o0; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(t1, t2, vk_tess_edge_t(i, o0, fo0, sp)));
        for (uint i = 0u; i < o1; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(t2, t0, vk_tess_edge_t(i, o1, fo1, sp)));
        for (uint i = 0u; i < o2; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(t0, t1, vk_tess_edge_t(i, o2, fo2, sp)));
        uint k = k_in;
        float3 r0 = c0, r1 = c1, r2 = c2;
        while (k >= 2u) {
            for (uint i = 0u; i < k; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(r1, r2, float(i) / float(k)));
            for (uint i = 0u; i < k; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(r2, r0, float(i) / float(k)));
            for (uint i = 0u; i < k; ++i) vk_tess_emit_pt(dst, w, end_w, pid, metal::mix(r0, r1, float(i) / float(k)));
            k -= 2u;
            float sn = (1.0f - float(k) / finn) / 3.0f;
            r0 = float3(1.0f - 2.0f * sn, sn, sn);
            r1 = float3(sn, 1.0f - 2.0f * sn, sn);
            r2 = float3(sn, sn, 1.0f - 2.0f * sn);
        }
        if (k == 1u) {
            vk_tess_emit_pt(dst, w, end_w, pid, r0);
            vk_tess_emit_pt(dst, w, end_w, pid, r1);
            vk_tess_emit_pt(dst, w, end_w, pid, r2);
        } else {
            vk_tess_emit_pt(dst, w, end_w, pid, float3(1.0f / 3.0f));
        }
        return;
    }
    vk_tess_emit_strip(dst, w, end_w, pid, t1, t2, o0, fo0, c1, c2, k_in, float(k_in), sp, cw);
    vk_tess_emit_strip(dst, w, end_w, pid, t2, t0, o1, fo1, c2, c0, k_in, float(k_in), sp, cw);
    vk_tess_emit_strip(dst, w, end_w, pid, t0, t1, o2, fo2, c0, c1, k_in, float(k_in), sp, cw);
    uint k = k_in;
    float3 r0 = c0, r1 = c1, r2 = c2;
    while (k >= 2u) {
        uint kn = k - 2u;
        float sn = (1.0f - float(kn) / finn) / 3.0f;
        float3 n0 = float3(1.0f - 2.0f * sn, sn, sn);
        float3 n1 = float3(sn, 1.0f - 2.0f * sn, sn);
        float3 n2 = float3(sn, sn, 1.0f - 2.0f * sn);
        vk_tess_emit_strip(dst, w, end_w, pid, r1, r2, k, float(k), n1, n2, kn, float(kn), 0u, cw);
        vk_tess_emit_strip(dst, w, end_w, pid, r2, r0, k, float(k), n2, n0, kn, float(kn), 0u, cw);
        vk_tess_emit_strip(dst, w, end_w, pid, r0, r1, k, float(k), n0, n1, kn, float(kn), 0u, cw);
        k = kn;
        r0 = n0; r1 = n1; r2 = n2;
    }
    if (k == 1u) {
        vk_tess_emit_tri(dst, w, end_w, pid, r0, r1, r2, cw);
    }
}

static inline void vk_atomic_add64(device metal::atomic_uint* c, uint v) {
    if (v == 0u) return;
    uint prev = metal::atomic_fetch_add_explicit(&c[0], v, metal::memory_order_relaxed);
    if (prev > 0xFFFFFFFFu - v) {
        metal::atomic_fetch_add_explicit(&c[1], 1u, metal::memory_order_relaxed);
    }
}

static inline void vk_atomic_add64_u64(device metal::atomic_uint* c, ulong v) {
    uint lo = uint(v);
    uint hi = uint(v >> 32ul);
    if (lo != 0u) {
        uint prev = metal::atomic_fetch_add_explicit(&c[0], lo, metal::memory_order_relaxed);
        if (prev > 0xFFFFFFFFu - lo) hi += 1u;
    }
    if (hi != 0u) {
        metal::atomic_fetch_add_explicit(&c[1], hi, metal::memory_order_relaxed);
    }
}

static inline ulong vk_simd_sum_u64(ulong v) {
    ulong s0 = ulong(metal::simd_sum(uint(v & 0xFFFFul)));
    ulong s1 = ulong(metal::simd_sum(uint((v >> 16ul) & 0xFFFFul)));
    ulong s2 = ulong(metal::simd_sum(uint((v >> 32ul) & 0xFFFFul)));
    ulong s3 = ulong(metal::simd_sum(uint((v >> 48ul) & 0xFFFFul)));
    return s0 + (s1 << 16ul) + (s2 << 32ul) + (s3 << 48ul);
}

kernel void vk_tess_prepare_indirect_v2(constant vk_tess_prepare_indirect_params& p [[buffer(0)]],
                                        uint gid [[thread_position_in_grid]]) {
    if (gid != 0u) return;
    uint tt = reinterpret_cast<const device uint*>(p.totals_addr)[0];
    uint tv = tt * p.arity;
    reinterpret_cast<device uint*>(p.eval_params_addr)[6] = tv; // TessEvalParams.vertex_count
    device uint* ei = reinterpret_cast<device uint*>(p.eval_ind_addr);
    ei[0] = (tv + 63u) / 64u;
    ei[1] = 1u;
    ei[2] = 1u;
    if (p.expand_ind_addr != 0ul) {
        uint gt = tt * p.invocations;
        uint gtg = (gt == 0u) ? 1u : metal::min(gt, metal::max(p.geom_tg, 1u));
        device uint* xi = reinterpret_cast<device uint*>(p.expand_ind_addr);
        xi[0] = gt;
        xi[1] = 1u;
        xi[2] = 1u;
        xi[3] = gtg;
        xi[4] = 1u;
        xi[5] = 1u;
    }
    if (p.draw_ind_addr != 0ul) {
        device uint* di = reinterpret_cast<device uint*>(p.draw_ind_addr);
        di[0] = tv;
        di[1] = 1u;
        di[2] = 0u;
        di[3] = 0u;
    }
    if (p.clip_ind_addr != 0ul) {
        uint utg = metal::max(p.util_tg, 1u);
        device uint* ci = reinterpret_cast<device uint*>(p.clip_ind_addr);
        ci[0] = (tt + utg - 1u) / utg;
        ci[1] = 1u;
        ci[2] = 1u;
    }
    if (p.pstats_dst != 0ul) {
        device metal::atomic_uint* dst =
            reinterpret_cast<device metal::atomic_uint*>(p.pstats_dst);
        if (p.write_pstats == 1u) {
            vk_atomic_add64(dst + 3u * 2u, tt * p.invocations);
            vk_atomic_add64(dst + 9u * 2u, tv);
        } else if (p.write_pstats == 2u) {
            vk_atomic_add64(dst + 9u * 2u, tv);
            if (p.write_clip_inv != 0u) vk_atomic_add64(dst + 5u * 2u, tt);
        }
    }
}

struct vk_pstats_const_params {
    ulong dst;
    ulong d[11];
};

kernel void vk_pstats_add_const(constant vk_pstats_const_params& p [[buffer(0)]],
                                uint gid [[thread_position_in_grid]]) {
    if (gid != 0u) return;
    device metal::atomic_uint* dst = reinterpret_cast<device metal::atomic_uint*>(p.dst);
    for (uint i = 0u; i < 11u; ++i) {
        if (p.d[i] != 0ul) vk_atomic_add64_u64(dst + i * 2u, p.d[i]);
    }
}

struct vk_pstats_indirect_draw_params {
    ulong dst;
    ulong src;
    uint  draw_count;
    uint  stride;
    uint  topology;
    uint  clip;
};

kernel void vk_pstats_add_indirect_draw(constant vk_pstats_indirect_draw_params& p [[buffer(0)]],
                                        uint gid [[thread_position_in_grid]]) {
    ulong v_local = 0ul;
    ulong p_local = 0ul;
    if (gid < p.draw_count) {
        const device uint* cmd =
            reinterpret_cast<const device uint*>(p.src + ulong(gid) * ulong(p.stride));
        ulong vc = ulong(cmd[0]);
        ulong ic = ulong(cmd[1]);
        v_local = vc * ic;
        p_local = ulong(vk_prim_count(p.topology, cmd[0])) * ic;
    }
    ulong v_sum = vk_simd_sum_u64(v_local);
    ulong p_sum = vk_simd_sum_u64(p_local);
    if (metal::simd_is_first()) {
        device metal::atomic_uint* dst = reinterpret_cast<device metal::atomic_uint*>(p.dst);
        if (v_sum != 0ul) {
            vk_atomic_add64_u64(dst + 0u, v_sum);
            vk_atomic_add64_u64(dst + 2u * 2u, v_sum);
        }
        if (p_sum != 0ul) {
            vk_atomic_add64_u64(dst + 1u * 2u, p_sum);
            if (p.clip != 0u) vk_atomic_add64_u64(dst + 5u * 2u, p_sum);
        }
    }
}

struct vk_pstats_indirect_dispatch_params {
    ulong dst;
    ulong src;
    ulong wg_total;
};

kernel void vk_pstats_add_indirect_dispatch(
    constant vk_pstats_indirect_dispatch_params& p [[buffer(0)]],
    uint gid [[thread_position_in_grid]]) {
    if (gid != 0u) return;
    const device uint* g = reinterpret_cast<const device uint*>(p.src);
    ulong total = ulong(g[0]) * ulong(g[1]) * ulong(g[2]) * p.wg_total;
    vk_atomic_add64_u64(reinterpret_cast<device metal::atomic_uint*>(p.dst) + 10u * 2u, total);
}

struct vk_pstats_geom_params {
    ulong dst;
    ulong draw_addr;
    uint  threads;
    uint  out_arity;
    uint  clip;
    uint  compact; // 1 => draw_addr points to single compacted MTLDrawPrimitivesIndirectArguments
};

kernel void vk_pstats_add_geom_prims(constant vk_pstats_geom_params& p [[buffer(0)]],
                                     uint gid [[thread_position_in_grid]]) {
    if (p.out_arity == 0u) return;
    if (p.compact != 0u) {
        if (gid != 0u) return;
        uint prims = reinterpret_cast<const device uint*>(p.draw_addr)[0] / p.out_arity;
        if (prims == 0u) return;
        device metal::atomic_uint* dst = reinterpret_cast<device metal::atomic_uint*>(p.dst);
        vk_atomic_add64(dst + 4u * 2u, prims);
        if (p.clip != 0u) vk_atomic_add64(dst + 5u * 2u, prims);
        return;
    }
    ulong local = 0ul;
    if (gid < p.threads) {
        const device uint* draws = reinterpret_cast<const device uint*>(p.draw_addr);
        local = ulong(draws[ulong(gid) * 6ul] / p.out_arity);
    }
    ulong prims = vk_simd_sum_u64(local);
    if (prims != 0ul && metal::simd_is_first()) {
        device metal::atomic_uint* dst = reinterpret_cast<device metal::atomic_uint*>(p.dst);
        vk_atomic_add64_u64(dst + 4u * 2u, prims);
        if (p.clip != 0u) vk_atomic_add64_u64(dst + 5u * 2u, prims);
    }
}

static inline float vk_clip_eval(float4 p, uint plane) {
    switch (plane) {
        case 0u: return p.w + p.x;
        case 1u: return p.w - p.x;
        case 2u: return p.w + p.y;
        case 3u: return p.w - p.y;
        case 4u: return p.z;
        default: return p.w - p.z;
    }
}

static inline uint vk_clip_count_prim(thread const float4* v, uint arity, bool depth_clamp) {
    uint planes = depth_clamp ? 4u : 6u;
    if (arity == 1u) {
        for (uint pl = 0u; pl < planes; ++pl) {
            if (vk_clip_eval(v[0], pl) < 0.0f) return 0u;
        }
        return 1u;
    }
    if (arity == 2u) {
        float t0 = 0.0f, t1 = 1.0f;
        for (uint pl = 0u; pl < planes; ++pl) {
            float d0 = vk_clip_eval(v[0], pl);
            float d1 = vk_clip_eval(v[1], pl);
            if (d0 < 0.0f && d1 < 0.0f) return 0u;
            if (d0 >= 0.0f && d1 >= 0.0f) continue;
            float t = d0 / (d0 - d1);
            if (d0 < 0.0f) t0 = metal::max(t0, t); else t1 = metal::min(t1, t);
            if (t0 > t1) return 0u;
        }
        return 1u;
    }
    float4 poly[12];
    float4 tmp[12];
    uint n = 3u;
    poly[0] = v[0]; poly[1] = v[1]; poly[2] = v[2];
    for (uint pl = 0u; pl < planes; ++pl) {
        uint out_n = 0u;
        for (uint i = 0u; i < n; ++i) {
            float4 a = poly[i];
            float4 b = poly[(i + 1u == n) ? 0u : (i + 1u)];
            float da = vk_clip_eval(a, pl);
            float db = vk_clip_eval(b, pl);
            bool ia = da >= 0.0f, ib = db >= 0.0f;
            if (ia && ib) {
                if (out_n < 12u) tmp[out_n++] = b;
            } else if (ia && !ib) {
                if (da > 0.0f && out_n < 12u) tmp[out_n++] = a + (b - a) * (da / (da - db));
            } else if (!ia && ib) {
                if (db > 0.0f && out_n < 12u) tmp[out_n++] = a + (b - a) * (da / (da - db));
                if (out_n < 12u) tmp[out_n++] = b;
            }
        }
        n = out_n;
        if (n < 3u) return 0u;
        for (uint i = 0u; i < n; ++i) poly[i] = tmp[i];
    }
    return n - 2u;
}

struct vk_clip_vert {
    float4 p;
    float  c[8];
};

static inline uint vk_clip_count_prim_ext(thread const vk_clip_vert* v,
                                          uint arity,
                                          bool depth_clamp,
                                          uint clip_count) {
    uint fplanes = depth_clamp ? 4u : 6u;
    uint total_planes = fplanes + clip_count;
    if (arity == 1u) {
        for (uint pl = 0u; pl < total_planes; ++pl) {
            float d = (pl < fplanes) ? vk_clip_eval(v[0].p, pl) : v[0].c[pl - fplanes];
            if (d < 0.0f) return 0u;
        }
        return 1u;
    }
    if (arity == 2u) {
        float t0 = 0.0f, t1 = 1.0f;
        for (uint pl = 0u; pl < total_planes; ++pl) {
            float d0 = (pl < fplanes) ? vk_clip_eval(v[0].p, pl) : v[0].c[pl - fplanes];
            float d1 = (pl < fplanes) ? vk_clip_eval(v[1].p, pl) : v[1].c[pl - fplanes];
            if (d0 < 0.0f && d1 < 0.0f) return 0u;
            if (d0 >= 0.0f && d1 >= 0.0f) continue;
            float t = d0 / (d0 - d1);
            if (d0 < 0.0f) t0 = metal::max(t0, t); else t1 = metal::min(t1, t);
            if (t0 > t1) return 0u;
        }
        return 1u;
    }
    vk_clip_vert poly[20];
    vk_clip_vert tmp[20];
    uint n = 3u;
    poly[0] = v[0]; poly[1] = v[1]; poly[2] = v[2];
    for (uint pl = 0u; pl < total_planes; ++pl) {
        uint out_n = 0u;
        for (uint i = 0u; i < n; ++i) {
            vk_clip_vert a = poly[i];
            vk_clip_vert b = poly[(i + 1u == n) ? 0u : (i + 1u)];
            float da = (pl < fplanes) ? vk_clip_eval(a.p, pl) : a.c[pl - fplanes];
            float db = (pl < fplanes) ? vk_clip_eval(b.p, pl) : b.c[pl - fplanes];
            bool ia = da >= 0.0f, ib = db >= 0.0f;
            if (ia && ib) {
                if (out_n < 20u) tmp[out_n++] = b;
            } else if (ia && !ib) {
                if (da > 0.0f && out_n < 20u) {
                    float t = da / (da - db);
                    vk_clip_vert m;
                    m.p = a.p + (b.p - a.p) * t;
                    for (uint k = 0u; k < clip_count; ++k) m.c[k] = a.c[k] + (b.c[k] - a.c[k]) * t;
                    tmp[out_n++] = m;
                }
            } else if (!ia && ib) {
                if (db > 0.0f && out_n < 20u) {
                    float t = da / (da - db);
                    vk_clip_vert m;
                    m.p = a.p + (b.p - a.p) * t;
                    for (uint k = 0u; k < clip_count; ++k) m.c[k] = a.c[k] + (b.c[k] - a.c[k]) * t;
                    tmp[out_n++] = m;
                }
                if (out_n < 20u) tmp[out_n++] = b;
            }
        }
        n = out_n;
        if (n < 3u) return 0u;
        for (uint i = 0u; i < n; ++i) poly[i] = tmp[i];
    }
    return n - 2u;
}

struct vk_pstats_clip_prims_params {
    ulong dst;
    ulong pos_addr;
    uint  prim_count;
    uint  arity;
    uint  stride_words;
    uint  depth_clamp;
    ulong count_addr;    // optional indirect prim_count (0 => use prim_count)
    uint  clip_word_off; // word offset within vertex for ClipDistance[0..8]
    uint  clip_count;    // 0..=8
    uint  cull_word_off; // word offset within vertex for CullDistance[0..8]
    uint  cull_count;    // 0..=8
};

kernel void vk_pstats_clip_prims(constant vk_pstats_clip_prims_params& p [[buffer(0)]],
                                 uint gid [[thread_position_in_grid]]) {
    uint prims = (p.count_addr != 0ul)
        ? reinterpret_cast<const device uint*>(p.count_addr)[0]
        : p.prim_count;
    uint local = 0u;
    if (gid < prims) {
        const device uint* base = reinterpret_cast<const device uint*>(p.pos_addr);
        uint cc = metal::min(p.clip_count, 8u);
        uint uc = metal::min(p.cull_count, 8u);
        bool culled = false;
        for (uint ci = 0u; ci < uc; ++ci) {
            bool all_neg = true;
            for (uint k = 0u; k < p.arity && k < 3u; ++k) {
                const device uint* vp = base + ulong(gid * p.arity + k) * ulong(p.stride_words);
                if (!(as_type<float>(vp[p.cull_word_off + ci]) < 0.0f)) {
                    all_neg = false;
                }
            }
            if (all_neg) { culled = true; break; }
        }
        if (!culled) {
            if (cc == 0u) {
                float4 v[3];
                for (uint k = 0u; k < p.arity && k < 3u; ++k) {
                    const device uint* vp = base + ulong(gid * p.arity + k) * ulong(p.stride_words);
                    v[k] = float4(as_type<float>(vp[0]), as_type<float>(vp[1]),
                                  as_type<float>(vp[2]), as_type<float>(vp[3]));
                }
                local = vk_clip_count_prim(v, p.arity, p.depth_clamp != 0u);
            } else {
                vk_clip_vert v[3];
                for (uint k = 0u; k < p.arity && k < 3u; ++k) {
                    const device uint* vp = base + ulong(gid * p.arity + k) * ulong(p.stride_words);
                    v[k].p = float4(as_type<float>(vp[0]), as_type<float>(vp[1]),
                                    as_type<float>(vp[2]), as_type<float>(vp[3]));
                    for (uint ci = 0u; ci < cc; ++ci) {
                        v[k].c[ci] = as_type<float>(vp[p.clip_word_off + ci]);
                    }
                    for (uint ci = cc; ci < 8u; ++ci) v[k].c[ci] = 0.0f;
                }
                local = vk_clip_count_prim_ext(v, p.arity, p.depth_clamp != 0u, cc);
            }
        }
    }
    uint sg = metal::simd_sum(local);
    if (sg != 0u && metal::simd_is_first()) {
        vk_atomic_add64(reinterpret_cast<device metal::atomic_uint*>(p.dst + 6ul * 8ul), sg);
    }
}

struct vk_pstats_clip_geom_params {
    ulong dst;
    ulong vert_addr;
    ulong idx_addr;
    ulong draw_addr;
    uint  threads;
    uint  pos_word_off;
    uint  vert_stride;
    uint  out_arity;
    uint  depth_clamp;
    uint  compact; // 1 => draw_addr is single compacted MTLDrawPrimitivesIndirectArguments
};

kernel void vk_pstats_clip_geom(constant vk_pstats_clip_geom_params& p [[buffer(0)]],
                                uint gid [[thread_position_in_grid]]) {
    if (p.out_arity == 0u) return;
    const device uint* verts = reinterpret_cast<const device uint*>(p.vert_addr);
    const device uint* idxs = reinterpret_cast<const device uint*>(p.idx_addr);
    if (p.compact != 0u) {
        uint total_prims = reinterpret_cast<const device uint*>(p.draw_addr)[0] / p.out_arity;
        uint local = 0u;
        if (gid < total_prims) {
            float4 v[3];
            for (uint k = 0u; k < p.out_arity && k < 3u; ++k) {
                uint vi = idxs[ulong(gid) * ulong(p.out_arity) + k];
                const device uint* vp =
                    verts + ulong(vi) * ulong(p.vert_stride) + ulong(p.pos_word_off);
                v[k] = float4(as_type<float>(vp[0]), as_type<float>(vp[1]),
                              as_type<float>(vp[2]), as_type<float>(vp[3]));
            }
            local = vk_clip_count_prim(v, p.out_arity, p.depth_clamp != 0u);
        }
        uint sg = metal::simd_sum(local);
        if (sg != 0u && metal::simd_is_first()) {
            vk_atomic_add64(reinterpret_cast<device metal::atomic_uint*>(p.dst + 6ul * 8ul), sg);
        }
        return;
    }
    ulong local = 0ul;
    if (gid < p.threads) {
        const device uint* draws = reinterpret_cast<const device uint*>(p.draw_addr);
        uint vcnt = draws[ulong(gid) * 6ul];
        uint vstart = draws[ulong(gid) * 6ul + 2ul];
        uint pcnt = vcnt / p.out_arity;
        for (uint pi = 0u; pi < pcnt; ++pi) {
            float4 v[3];
            for (uint k = 0u; k < p.out_arity && k < 3u; ++k) {
                uint vi = idxs[vstart + pi * p.out_arity + k];
                const device uint* vp =
                    verts + ulong(vi) * ulong(p.vert_stride) + ulong(p.pos_word_off);
                v[k] = float4(as_type<float>(vp[0]), as_type<float>(vp[1]),
                              as_type<float>(vp[2]), as_type<float>(vp[3]));
            }
            local += ulong(vk_clip_count_prim(v, p.out_arity, p.depth_clamp != 0u));
        }
    }
    ulong total = vk_simd_sum_u64(local);
    if (total != 0ul && metal::simd_is_first()) {
        vk_atomic_add64_u64(reinterpret_cast<device metal::atomic_uint*>(p.dst + 6ul * 8ul), total);
    }
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BlitParams {
    pub uv_rect: [f32; 4],
    pub slice_or_z: f32,
    pub mip: f32,
    pub layer: u32,
    pub _pad: u32,
}

impl BlitParams {
    pub fn as_bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                self as *const Self as *const u8,
                std::mem::size_of::<Self>(),
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleKind {
    Float,
    Uint,
    Sint,
    Depth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SrcDim {
    D2,
    D2Array,
    D3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BlitKey {
    dim: SrcDim,
    kind: SampleKind,
    linear: bool,
    dst_format: usize,
    dst_samples: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RtInstancesParams {
    pub src: u64,
    pub dst: u64,
    pub header: u64,
    pub tlas_id: u64,
    pub null_blas_id: u64,
    pub dst_offset: u32,
    pub count: u32,
    pub init_header: u32,
    pub pointers: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClampMeshIndirectParams {
    pub src_addr: u64,
    pub dst_addr: u64,
    pub count_addr: u64,
    pub max_draws: u32,
    pub stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PatchRayIndirectParams {
    pub indirect_addr: u64,
    pub args_addr: u64,
    pub out_grid_addr: u64,
    pub rgen_addr: u64,
    pub want_group: u32,
    pub inline_x: u32,
    pub inline_y: u32,
    pub inline_z: u32,
    pub tile_x: u32,
    pub tile_y: u32,
    pub max_tg: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnpackAttr {
    pub buf_addr: u64,
    pub stride: u32,
    pub attr_offset: u32,
    pub vk_format: u32,
    pub dst_word_off: u32,
    pub dst_lanes: u32,
    pub per_instance: u32,
    pub dst_scalar: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnpackVertsParams {
    pub attrs_addr: u64,
    pub dst_addr: u64,
    pub index_addr: u64,
    pub attr_count: u32,
    pub vertex_count: u32,
    pub dst_stride: u32,
    pub index_type: u32,
    pub topology: u32,
    pub first_vertex: u32,
    pub vertex_offset: i32,
    pub instance_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct YcbcrParams {
    pub width: u32,
    pub height: u32,
    pub fmt_kind: u32,
    pub bit_depth: u32,
    pub model: u32,
    pub range: u32,
    pub sub_x: u32,
    pub sub_y: u32,
    pub x_off: u32,
    pub y_off: u32,
    pub chroma_filter: u32,
    pub _pad: u32,
    pub swizzle: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TessCountParams {
    pub factors_addr: u64,
    pub counts_addr: u64,
    pub offsets_addr: u64,
    pub totals_addr: u64,
    pub patch_count: u32,
    pub domain: u32,
    pub spacing: u32,
    pub point_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TessEmitParams {
    pub factors_addr: u64,
    pub counts_addr: u64,
    pub offsets_addr: u64,
    pub out_coords_addr: u64,
    pub patch_count: u32,
    pub domain: u32,
    pub is_cw: u32,
    pub spacing: u32,
    pub point_mode: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsConstParams {
    pub dst: u64,
    pub d: [u64; 11],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsIndirectDrawParams {
    pub dst: u64,
    pub src: u64,
    pub draw_count: u32,
    pub stride: u32,
    pub topology: u32,
    pub clip: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsIndirectDispatchParams {
    pub dst: u64,
    pub src: u64,
    pub wg_total: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScanParams {
    pub src_addr: u64,
    pub dst_addr: u64,
    pub sums_addr: u64,
    pub totals_addr: u64,
    pub count_addr: u64,
    pub count: u32,
    pub count_mul: u32,
    pub src_stride: u32,
    pub is_top: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScanAddParams {
    pub dst_addr: u64,
    pub block_offs_addr: u64,
    pub totals_addr: u64,
    pub count_addr: u64,
    pub count: u32,
    pub count_mul: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GeomCompactParams {
    pub draws_addr: u64,
    pub offsets_addr: u64,
    pub src_idx_addr: u64,
    pub dst_idx_addr: u64,
    pub totals_addr: u64,
    pub compact_draw_addr: u64,
    pub clip_ind_addr: u64,
    pub count_addr: u64,
    pub threads: u32,
    pub count_mul: u32,
    pub out_arity: u32,
    pub clip_tg: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TessPrepareIndirectParams {
    pub totals_addr: u64,
    pub eval_params_addr: u64,
    pub eval_ind_addr: u64,
    pub expand_ind_addr: u64,
    pub draw_ind_addr: u64,
    pub clip_ind_addr: u64,
    pub pstats_dst: u64,
    pub invocations: u32,
    pub geom_tg: u32,
    pub util_tg: u32,
    pub arity: u32,
    pub write_pstats: u32,
    pub write_clip_inv: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsGeomParams {
    pub dst: u64,
    pub draw_addr: u64,
    pub threads: u32,
    pub out_arity: u32,
    pub clip: u32,
    pub compact: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsClipPrimsParams {
    pub dst: u64,
    pub pos_addr: u64,
    pub prim_count: u32,
    pub arity: u32,
    pub stride_words: u32,
    pub depth_clamp: u32,
    pub count_addr: u64,
    pub clip_word_off: u32,
    pub clip_count: u32,
    pub cull_word_off: u32,
    pub cull_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstatsClipGeomParams {
    pub dst: u64,
    pub vert_addr: u64,
    pub idx_addr: u64,
    pub draw_addr: u64,
    pub threads: u32,
    pub pos_word_off: u32,
    pub vert_stride: u32,
    pub out_arity: u32,
    pub depth_clamp: u32,
    pub compact: u32,
}

pub fn struct_bytes<T: Copy>(v: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v as *const T as *const u8, std::mem::size_of::<T>()) }
}

struct BlitState {
    library: dxil_metal::pso_cache::Library,
    psos: Mutex<HashMap<BlitKey, dxil_metal::pso_cache::RenderPipeline>>,
    compute_psos: Mutex<HashMap<&'static str, dxil_metal::pso_cache::ComputePipeline>>,
    depth_write_dss: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
}

unsafe impl Send for BlitState {}
unsafe impl Sync for BlitState {}

static BLIT_STATE: OnceLock<Result<BlitState, String>> = OnceLock::new();

fn state(dev: &Device) -> Result<&'static BlitState, String> {
    BLIT_STATE
        .get_or_init(|| {
            let library = if let Some(file) = dxil_metal::pso_cache::utility_library_path() {
                let lib = dxil_metal::pso_cache::library_from_file(&dev.dev, &file)
                    .map_err(|e| format!("load bundled utility library {}: {e}", file.display()))?;
                if lib
                    .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_blit_vs"))
                    .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_ycbcr_to_rgba"))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_unpack_verts"))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_tess_emit"))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str(
                            "vk_pstats_add_const",
                        ))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str(
                            "vk_pstats_clip_prims",
                        ))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_scan_blocks"))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str(
                            "vk_geom_compact",
                        ))
                        .is_some()
                    && lib
                        .newFunctionWithName(&objc2_foundation::NSString::from_str(
                            "vk_tess_prepare_indirect_v2",
                        ))
                        .is_some()
                {
                    lib
                } else {
                    if dxil_metal::cache::source_compilation_disabled()
                        || dxil_metal::precompiled::active().is_some()
                    {
                        return Err(format!(
                            "bundled utility library {} is missing vk_blit_vs",
                            file.display()
                        ));
                    }
                    compile_blit_library(dev)?
                }
            } else {
                if dxil_metal::cache::source_compilation_disabled()
                    || dxil_metal::precompiled::active().is_some()
                {
                    return Err(
                        "vkCmdBlitImage requires a precompiled utility library in sealed playback"
                            .into(),
                    );
                }
                compile_blit_library(dev)?
            };
            let dsd = MTLDepthStencilDescriptor::new();
            dsd.setDepthCompareFunction(MTLCompareFunction::Always);
            dsd.setDepthWriteEnabled(true);
            let depth_write_dss = dev
                .dev
                .newDepthStencilStateWithDescriptor(&dsd)
                .ok_or("failed to create depth-write state for vkCmdBlitImage")?;
            Ok(BlitState {
                library,
                psos: Mutex::new(HashMap::new()),
                compute_psos: Mutex::new(HashMap::new()),
                depth_write_dss,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn compile_blit_library(dev: &Device) -> Result<dxil_metal::pso_cache::Library, String> {
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion::Version4_0);
    dev.dev
        .newLibraryWithSource_options_error(
            &objc2_foundation::NSString::from_str(BLIT_MSL),
            Some(&opts),
        )
        .map_err(|e| format!("compile vkCmdBlitImage utility MSL: {e}"))
}

fn fragment_name(dim: SrcDim, kind: SampleKind, linear: bool) -> Result<&'static str, String> {
    Ok(match (dim, kind, linear) {
        (SrcDim::D2, SampleKind::Float, false) => "vk_blit_fs_2d_f_near",
        (SrcDim::D2, SampleKind::Float, true) => "vk_blit_fs_2d_f_lin",
        (SrcDim::D2, SampleKind::Uint, _) => "vk_blit_fs_2d_u",
        (SrcDim::D2, SampleKind::Sint, _) => "vk_blit_fs_2d_i",
        (SrcDim::D2, SampleKind::Depth, false) => "vk_blit_fs_depth_2d",
        (SrcDim::D2Array, SampleKind::Float, false) => "vk_blit_fs_2da_f_near",
        (SrcDim::D2Array, SampleKind::Float, true) => "vk_blit_fs_2da_f_lin",
        (SrcDim::D2Array, SampleKind::Uint, _) => "vk_blit_fs_2da_u",
        (SrcDim::D2Array, SampleKind::Sint, _) => "vk_blit_fs_2da_i",
        (SrcDim::D3, SampleKind::Float, false) => "vk_blit_fs_3d_f_near",
        (SrcDim::D3, SampleKind::Float, true) => "vk_blit_fs_3d_f_lin",
        _ => {
            return Err(format!(
                "unsupported vkCmdBlitImage combination dim={dim:?} kind={kind:?} linear={linear}"
            ));
        }
    })
}

pub fn pipeline_for(
    dev: &Device,
    dim: SrcDim,
    kind: SampleKind,
    linear: bool,
    dst_format: MTLPixelFormat,
    dst_samples: usize,
) -> Result<
    (
        dxil_metal::pso_cache::RenderPipeline,
        Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
    ),
    String,
> {
    let linear = linear && kind == SampleKind::Float;
    let st = state(dev)?;
    let key = BlitKey {
        dim,
        kind,
        linear,
        dst_format: dst_format.0,
        dst_samples: dst_samples.max(1),
    };
    let dss = (kind == SampleKind::Depth).then(|| st.depth_write_dss.clone());
    if let Some(p) = st.psos.lock().unwrap().get(&key) {
        return Ok((p.clone(), dss));
    }
    let fs_name = fragment_name(dim, kind, linear)?;
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&mc_pipe::function_descriptor(&st.library, "vk_blit_vs")));
    desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(&st.library, fs_name)));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    unsafe { desc.setRasterSampleCount(key.dst_samples) };
    if kind != SampleKind::Depth {
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setPixelFormat(dst_format);
    }
    let cache = mc_pipe::pso_cache()?;
    let pso = cache
        .render_pipeline(None, &desc)
        .map_err(|e| format!("vkCmdBlitImage PSO ({fs_name}, fmt={}): {e}", dst_format.0))?;
    st.psos.lock().unwrap().insert(key, pso.clone());
    Ok((pso, dss))
}

pub fn compute_pipeline_for(
    dev: &Device,
    name: &'static str,
) -> Result<dxil_metal::pso_cache::ComputePipeline, String> {
    let st = state(dev)?;
    if let Some(p) = st.compute_psos.lock().unwrap().get(name) {
        return Ok(p.clone());
    }
    let cache = mc_pipe::pso_cache()?;
    let req_tg = match name {
        "vk_scan_blocks" | "vk_scan_add" => Some([crate::programs::SCAN_BLOCK, 1, 1]),
        "vk_ycbcr_to_rgba" => Some([8, 8, 1]),
        _ => None,
    };
    let pso = crate::programs::compute_pipeline_tuned(cache, None, &*st.library, name, req_tg, true)
        .map_err(|e| format!("vulkan utility compute PSO ({name}): {e}"))?;
    st.compute_psos.lock().unwrap().insert(name, pso.clone());
    Ok(pso)
}
