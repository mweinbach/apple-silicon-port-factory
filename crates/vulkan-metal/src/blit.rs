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
    ulong out_grid_addr; // optional 3*u32 indirect dispatch buffer (0 => skip)
    ulong rgen_addr;     // optional SBT entry address for multi-raygen selection (0 => always active)
    uint  want_group;
    uint  inline_x;
    uint  inline_y;
    uint  inline_z;
};

kernel void vk_patch_ray_indirect(constant vk_patch_ray_indirect_params& p [[buffer(0)]]) {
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
    let pso = cache
        .compute_pipeline_from_function(None, &st.library, name)
        .map_err(|e| format!("vulkan utility compute PSO ({name}): {e}"))?;
    st.compute_psos.lock().unwrap().insert(name, pso.clone());
    Ok(pso)
}
