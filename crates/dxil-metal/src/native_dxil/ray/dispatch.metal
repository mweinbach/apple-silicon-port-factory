// D3D12_DISPATCH_RAYS_DESC followed by the existing six argument words.
// Native linkage uses the last word for a sticky, GPU-written diagnostic mask.
using namespace metal::raytracing;
struct PFShaderTable { constant ulong* base; ulong bytes; ulong stride; };
struct PFDispatch {
    constant ulong* launch;
    ulong launchBytes;
    PFShaderTable misses, hits, calls;
    uint width, height, depth, pad;
    constant uint* root;
    ulong resources, samplers, visible, intersections;
    device atomic_uint* faults;
};
static_assert(sizeof(PFDispatch) == 152 && __builtin_offsetof(PFDispatch, root) == 104,
              "DispatchRaysArgument ABI");
struct PFContext { constant PFDispatch* args; uint3 index; bool failed; };
struct PFRecord { uint slot; constant uint* local; };
struct PFWords { thread uint* data; uint count; };
struct PFRay {
    float3 origin, direction;
    float tmin, tmax;
    uint flags;
};
struct PFHit {
    uint instance, user, geometry, primitive, kind;
    float t;
    float3 origin, direction;
    float4x3 objectToWorld, worldToObject;
    uint attr[8];
    bool nonopaque, accepted, stop;
};
enum PFTableKind : uint { PFLaunch, PFMiss, PFTriangle, PFProcedural, PFCallable };
enum PFFault : uint { PFRange=1, PFIdentifier=2, PFLocal=4, PFPayload=8,
                      PFDepth=16, PFFlags=32, PFAttributes=64, PFDescriptor=128, PFStorage=256 };
inline void pf_fault(thread PFContext& ctx, uint reason) {
    ctx.failed = true;
    atomic_fetch_or_explicit(ctx.args->faults, reason, memory_order_relaxed);
}

// Inspect the live descriptor bytes before forming a typed Metal object.
// D3D still requires valid, resident GPU addresses and compatible views.
struct PFSlot { ulong address, view, meta; };
inline bool pf_slot(constant PFSlot& d, uint kind, uint unit) {
    bool empty = !(d.address | d.view | d.meta);
    switch (kind) {
    case 16: return !(d.address & 255ul) && !d.view && !d.meta; // TLAS
    case 2: case 4: case 5: case 7: case 9: return empty || (!d.address && d.view && (d.meta == 0ul || d.meta == 0x80000000ul));
    case 14: return d.address && !d.view && !(d.meta >> 32) && isfinite(as_type<float>(uint(d.meta)));
    default: return empty || (d.address && !(d.address & 3ul) && !d.view &&
                              !(d.meta >> 32) && uint(d.meta) % unit == 0u);
    }
}

// Emitted alongside the state-specific identifier map.
inline bool pf_identifier(thread PFContext&, constant ulong*, PFTableKind, ulong);

inline PFRecord pf_record(thread PFContext& ctx, PFShaderTable table, ulong i, PFTableKind kind) {
    // Stride zero deliberately broadcasts record zero. A final record need
    // not occupy a full stride. Check before arithmetic or dereferencing.
    if (!table.base || table.bytes < 32ul ||
        (table.stride && i > (table.bytes - 32ul) / table.stride)) {
        pf_fault(ctx, PFRange);
        return {};
    }
    ulong offset = i * table.stride;
    ulong available = table.bytes - offset;
    if (table.stride) available = min(available, table.stride);
    constant ulong* id = table.base + offset / 8ul;
    if (!(id[0] | id[1] | id[2] | id[3])) return {}; // D3D null shader
    if (!pf_identifier(ctx, id, kind, available)) return {};
    return {uint(id[1]), reinterpret_cast<constant uint*>(id + 4)};
}

inline PFRecord pf_hit_record(thread PFContext& ctx, const device PFAccelerationStructure* scene,
                              thread const PFHit& h, uint first, uint multiplier, bool box) {
    ulong index = ulong(scene->contributions[h.instance]) + (first & 15u)
                + ulong(multiplier & 15u) * h.geometry;
    return pf_record(ctx, ctx.args->hits, index, box ? PFProcedural : PFTriangle);
}

// Stage routers are generated from the linked exports. Depth counts active
// TraceRay calls. CallShader does not consume a TraceRay level.
template<uint D> inline void pf_call(thread PFContext&, PFRecord, PFWords);
template<uint D> inline void pf_miss(thread PFContext&, PFRecord, PFWords, PFRay, thread PFHit&);
template<uint D> inline void pf_closest(thread PFContext&, PFRecord, PFWords, PFRay, thread PFHit&);
template<uint D> inline void pf_intersect(thread PFContext&, PFRecord, PFWords, PFRay, thread PFHit&);
// Normal return accepts. IgnoreHit and AcceptHitAndEndSearch return 0 and 2.
template<uint D> inline uint pf_any(thread PFContext&, PFRecord, PFWords, PFRay, thread PFHit&);

template<uint D>
inline bool pf_report(thread PFContext& ctx, PFRecord record, PFWords payload, PFRay r,
                      thread PFHit& best, float t, uint kind, PFWords attr) {
    if (!(r.tmin <= t && t <= best.t)) return false;
    if (kind > 127u || attr.count > 8u) { pf_fault(ctx, PFAttributes); return false; }
    PFHit hit = best;
    hit.t = t;
    hit.kind = kind;
    for (uint i = 0; i < attr.count; ++i) hit.attr[i] = attr.data[i];
    uint action = hit.nonopaque ? pf_any<D>(ctx, record, payload, r, hit) : 1u;
    // Any-hit payload changes survive IgnoreHit. Only the winning candidate's
    // distance, attributes and hit kind reach the closest-hit invocation.
    if (!action || ctx.failed) return false;
    hit.accepted = true;
    hit.stop = action == 2u || (r.flags & 4u);
    best = hit;
    return true;
}

inline void pf_triangle(thread PFHit& h, float2 bary, bool front) {
    h.kind = front ? 254u : 255u;
    h.attr[0] = as_type<uint>(bary.x);
    h.attr[1] = as_type<uint>(bary.y);
}

inline void pf_params(thread intersection_params& p, uint f) {
    if (f & 1u) p.force_opacity(forced_opacity::opaque);
    if (f & 2u) p.force_opacity(forced_opacity::non_opaque);
    p.accept_any_intersection((f & 4u) != 0);
    if (f & 16u) p.set_triangle_cull_mode(triangle_cull_mode::back);
    if (f & 32u) p.set_triangle_cull_mode(triangle_cull_mode::front);
    if (f & 64u) p.set_opacity_cull_mode(opacity_cull_mode::opaque);
    if (f & 128u) p.set_opacity_cull_mode(opacity_cull_mode::non_opaque);
    if (f & 256u) p.set_geometry_cull_mode(geometry_cull_mode::triangle);
    if (f & 512u) p.set_geometry_cull_mode(geometry_cull_mode::bounding_box);
}

template<uint D>
inline void pf_trace(thread PFContext& ctx, const device PFAccelerationStructure* scene,
                     PFRay r, uint mask, uint first, uint multiplier, uint miss, PFWords payload) {
    // Specialization gives Metal a finite, acyclic call graph even when a
    // closest-hit, miss or callable shader traces another ray conditionally.
    if constexpr (D >= PFMaxDepth) {
        pf_fault(ctx, PFDepth);
    } else {
        uint f = r.flags | PFPipelineFlags;
        if ((f & ~1023u) || popcount(f & 195u) > 1 || popcount(f & 304u) > 1 ||
            (f & 768u) == 768u) {
            pf_fault(ctx, PFFlags);
            return;
        }
        PFHit hit = {};
        hit.t = r.tmax;
        bool found = false, procedural = false;
        if (scene && (mask & 255u)) {
            intersection_params params;
            pf_params(params, f);
            intersection_query<instancing, triangle_data> q;
            q.reset(ray(r.origin, r.direction, r.tmin, r.tmax), scene->scene, mask & 255u, params);
            while (q.next()) {
                PFHit c = {};
                c.instance = q.get_candidate_instance_id();
                c.user = q.get_candidate_user_instance_id();
                c.geometry = q.get_candidate_geometry_id();
                c.primitive = q.get_candidate_primitive_id();
                c.origin = q.get_candidate_ray_origin();
                c.direction = q.get_candidate_ray_direction();
                c.objectToWorld = q.get_candidate_object_to_world_transform();
                c.worldToObject = q.get_candidate_world_to_object_transform();
                bool box = q.get_candidate_intersection_type() == intersection_type::bounding_box;
                PFRecord record = pf_hit_record(ctx, scene, c, first, multiplier, box);
                if (ctx.failed) return;
                if (box) {
                    c.nonopaque = q.is_candidate_non_opaque_bounding_box();
                    c.t = q.get_committed_intersection_type() == intersection_type::none
                        ? r.tmax : q.get_committed_distance();
                    pf_intersect<D+1>(ctx, record, payload, r, c);
                    if (ctx.failed) return;
                    if (c.accepted) {
                        q.commit_bounding_box_intersection(c.t);
                        hit = c;
                        if (c.stop) { q.abort(); break; }
                    }
                } else {
                    c.t = q.get_candidate_triangle_distance();
                    pf_triangle(c, q.get_candidate_triangle_barycentric_coord(),
                                q.is_candidate_triangle_front_facing());
                    uint action = pf_any<D+1>(ctx, record, payload, r, c);
                    if (ctx.failed) return;
                    if (action) q.commit_triangle_intersection();
                    if (action == 2u) { q.abort(); break; }
                }
            }
            auto type = q.get_committed_intersection_type();
            found = type != intersection_type::none;
            procedural = type == intersection_type::bounding_box;
            if (found && !(f & 8u)) {
                // Opaque triangles may commit without producing a candidate.
                hit.instance = q.get_committed_instance_id();
                hit.user = q.get_committed_user_instance_id();
                hit.geometry = q.get_committed_geometry_id();
                hit.primitive = q.get_committed_primitive_id();
                hit.t = q.get_committed_distance();
                hit.origin = q.get_committed_ray_origin();
                hit.direction = q.get_committed_ray_direction();
                hit.objectToWorld = q.get_committed_object_to_world_transform();
                hit.worldToObject = q.get_committed_world_to_object_transform();
                if (!procedural)
                    pf_triangle(hit, q.get_committed_triangle_barycentric_coord(),
                                q.is_committed_triangle_front_facing());
            }
        }
        if (!found) {
            hit.t = r.tmax;
            auto record = pf_record(ctx, ctx.args->misses, miss & 65535u, PFMiss);
            if (!ctx.failed) pf_miss<D+1>(ctx, record, payload, r, hit);
        } else if (!(f & 8u)) {
            auto record = pf_hit_record(ctx, scene, hit, first, multiplier, procedural);
            if (!ctx.failed) pf_closest<D+1>(ctx, record, payload, r, hit);
        }
    }
}
