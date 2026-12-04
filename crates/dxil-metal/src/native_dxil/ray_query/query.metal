#ifndef PF_RAY_QUERY_MSL
#define PF_RAY_QUERY_MSL
// Metal restricts intersection_query to function-local storage. Pass it by
// reference and keep DXR state in a separate value, one per DXIL allocation.
using PFIntersectionQuery = metal::raytracing::intersection_query<
    metal::raytracing::instancing, metal::raytracing::triangle_data>;

// DXR permits either traversal order. Search triangles first with the exact
// open interval. Then reuse the query for boxes with a conservative interval.
// Metal can prune equal-distance boxes at either endpoint (including after a
// commit). Keep the DXR committed hit across that reset and subsequent box
// candidates. Metal can eliminate unused fields and the entire second search
// for a static SKIP_PROCEDURAL_PRIMITIVES.
struct PFQueryHit {
    uint kind;
    float t;
    uint index, user_id, geometry, primitive;
    float3 origin, direction;
    float4x3 object_to_world, world_to_object;
    bool front;
    float2 barycentrics;
};

template<uint fixed_flags> struct PFRayQuery {
    const device PFAccelerationStructure* header;
    metal::raytracing::ray world;
    uint flags, mask;
    bool started, finished, triangle_committed, boxes, stationary;
    PFQueryHit hit;

    void trace(const device PFAccelerationStructure* h, uint dynamic_flags, uint instance_mask,
               metal::raytracing::ray r) thread {
        header = h;
        world = r;
        flags = fixed_flags | dynamic_flags;
        mask = instance_mask & 255u;
        started = boxes = false;
        stationary = all(r.direction == float3(0.0f));
        // Never touch an absent TLAS. For a moving ray and finite geometry
        // there is no intersection at an infinite lower bound.
        finished = h == nullptr || mask == 0u || (!stationary && isinf(r.min_distance));
    }

    // Call only for a committed triangle. Once box traversal starts, Metal's
    // query no longer contains the original triangle.
    PFQueryHit committed_triangle(const thread PFIntersectionQuery& q) const thread {
        if (boxes) return hit;
        PFQueryHit h;
        h.kind = 1u;
        h.t = q.get_committed_distance();
        h.index = q.get_committed_instance_id();
        h.user_id = q.get_committed_user_instance_id();
        h.geometry = q.get_committed_geometry_id();
        h.primitive = q.get_committed_primitive_id();
        h.origin = q.get_committed_ray_origin();
        h.direction = q.get_committed_ray_direction();
        h.object_to_world = q.get_committed_object_to_world_transform();
        h.world_to_object = q.get_committed_world_to_object_transform();
        h.front = q.is_committed_triangle_front_facing();
        h.barycentrics = q.get_committed_triangle_barycentric_coord();
        return h;
    }

    bool start_boxes(thread PFIntersectionQuery& q) thread {
        using namespace metal::raytracing;
        if ((fixed_flags & 0x200u) || (flags & 0x200u)) return false;
        hit.kind = status(q);
        hit.t = committed_t(q);
        if (hit.kind == 1u) {
            if (flags & 4u) return false;
            hit = committed_triangle(q);
        }
        started = boxes = true;
        ray r = world;
        if (stationary) {
            // Metal requires a nonzero direction. A segment starting at the
            // point includes every box containing it. DXR permits additional
            // box candidates. Return the original zero object direction.
            r.direction = float3(0.0f, 0.0f, 1.0f);
            r.min_distance = 0.0f;
            r.max_distance = 1.0f;
        } else {
            // Widen only the search for candidates. A DXR shader tests its
            // own procedural hits against the original TMin and current TMax.
            r.min_distance = nextafter(world.min_distance, 0.0f);
            r.max_distance = max(nextafter(hit.t, INFINITY), 0x1.0p-126f);
        }
        q.reset(r, header->scene, mask, params(true));
        return q.next();
    }

    metal::raytracing::intersection_params params(bool for_boxes) const thread {
        using namespace metal::raytracing;
        intersection_params p;
        p.force_opacity((flags & 1u) ? forced_opacity::opaque :
                        (flags & 2u) ? forced_opacity::non_opaque : forced_opacity::none);
        p.accept_any_intersection(!for_boxes && (flags & 4u) != 0u);
        // Bit 3 skips a closest-hit shader. Inline traversal invokes no shaders.
        p.set_triangle_cull_mode((flags & 0x10u) ? triangle_cull_mode::back :
                                 (flags & 0x20u) ? triangle_cull_mode::front : triangle_cull_mode::none);
        p.set_opacity_cull_mode((flags & 0x40u) ? opacity_cull_mode::opaque :
                                (flags & 0x80u) ? opacity_cull_mode::non_opaque : opacity_cull_mode::none);
        // On M3 Ultra, combining Metal's bounding-box cull with a dynamic
        // force-opaque override lost triangle hits. In that combination
        // discard box candidates explicitly during the triangle search.
        p.set_geometry_cull_mode(for_boxes ? geometry_cull_mode::triangle :
                                 (flags & 1u) ? geometry_cull_mode::none : geometry_cull_mode::bounding_box);
        return p;
    }

    bool proceed(thread PFIntersectionQuery& q) thread {
        if (finished) return false;
        triangle_committed = false;
        if (!started && ((flags & 0x100u) || stationary || world.min_distance == world.max_distance)) {
            finished = !start_boxes(q);
            return !finished;
        }
        if (!started) {
            started = true;
            q.reset(world, header->scene, mask, params(false));
        }
        while (q.next()) {
            if (boxes || q.get_candidate_intersection_type() == metal::raytracing::intersection_type::triangle)
                return true;
        }
        finished = boxes || !start_boxes(q);
        return !finished;
    }

    // DXR Abort only prevents further traversal. Preserve all committed data.
    void abort_search() thread { finished = true; }

    void commit_triangle(thread PFIntersectionQuery& q) thread {
        if (!triangle_committed) q.commit_triangle_intersection();
        triangle_committed = true;
        if (flags & 4u) finished = true;
    }

    float3 candidate_direction(const thread PFIntersectionQuery& q) const thread {
        return stationary ? float3(0.0f) : q.get_candidate_ray_direction();
    }

    void commit_procedural(const thread PFIntersectionQuery& q, float t) thread {
        // Do not shrink Metal's interval. A different candidate can legally
        // commit at exactly this same distance, even when it equals TMin.
        hit.kind = 2u;
        hit.t = t;
        hit.index = q.get_candidate_instance_id();
        hit.user_id = q.get_candidate_user_instance_id();
        hit.geometry = q.get_candidate_geometry_id();
        hit.primitive = q.get_candidate_primitive_id();
        hit.origin = q.get_candidate_ray_origin();
        hit.direction = candidate_direction(q);
        hit.object_to_world = q.get_candidate_object_to_world_transform();
        hit.world_to_object = q.get_candidate_world_to_object_transform();
        if (flags & 4u) finished = true;
    }

    uint status(const thread PFIntersectionQuery& q) const thread {
        if (boxes) return hit.kind;
        if (!started) return 0u;
        return q.get_committed_intersection_type() == metal::raytracing::intersection_type::triangle ? 1u : 0u;
    }

    float committed_t(const thread PFIntersectionQuery& q) const thread {
        if (boxes) return hit.t;
        return status(q) == 0u ? world.max_distance : q.get_committed_distance();
    }

    uint candidate_contribution(const thread PFIntersectionQuery& q) const thread {
        return header->contributions[q.get_candidate_instance_id()];
    }
    uint committed_contribution(const thread PFIntersectionQuery& q) const thread {
        return header->contributions[boxes ? hit.index : q.get_committed_instance_id()];
    }
};
#endif
