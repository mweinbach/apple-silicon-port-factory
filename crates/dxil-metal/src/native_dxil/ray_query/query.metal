#ifndef PF_RAY_QUERY_MSL
#define PF_RAY_QUERY_MSL
// A DXIL allocation refers to one query throughout the invocation. Reuse the
// same Metal object on TraceRayInline, even if the next trace changes TLAS.
// Metal restricts intersection_query to function-local storage. Pass it by
// reference and keep the extra DXR state in a separate value.
using PFIntersectionQuery = metal::raytracing::intersection_query<
    metal::raytracing::instancing, metal::raytracing::triangle_data>;
template<uint fixed_flags> struct PFRayQuery {
    const device PFAccelerationStructure* header;
    metal::raytracing::ray world;
    uint flags;
    bool started;
    bool finished;
    bool triangle_committed;

    void trace(thread PFIntersectionQuery& q, const device PFAccelerationStructure* h, uint dynamic_flags, uint mask,
               metal::raytracing::ray r) thread {
        using namespace metal::raytracing;
        header = h;
        world = r;
        flags = fixed_flags | dynamic_flags;
        started = false;
        // A null D3D TLAS is a defined miss. Never dereference its header or
        // consult uninitialized/stale Metal state, even for pre-Proceed reads.
        finished = h == nullptr || (mask & 255u) == 0u;
        if (finished) return;
        intersection_params p;
        p.force_opacity((flags & 1u) ? forced_opacity::opaque :
                        (flags & 2u) ? forced_opacity::non_opaque : forced_opacity::none);
        p.accept_any_intersection((flags & 4u) != 0u);
        // Bit 3 skips a closest-hit shader. Inline traversal invokes no shaders.
        p.set_triangle_cull_mode((flags & 0x10u) ? triangle_cull_mode::back :
                                 (flags & 0x20u) ? triangle_cull_mode::front : triangle_cull_mode::none);
        p.set_opacity_cull_mode((flags & 0x40u) ? opacity_cull_mode::opaque :
                                (flags & 0x80u) ? opacity_cull_mode::non_opaque : opacity_cull_mode::none);
        p.set_geometry_cull_mode((flags & 0x100u) ? geometry_cull_mode::triangle :
                                 (flags & 0x200u) ? geometry_cull_mode::bounding_box : geometry_cull_mode::none);
        q.reset(r, h->scene, mask & 255u, p);
    }

    bool proceed(thread PFIntersectionQuery& q) thread {
        if (finished) return false;
        started = true;
        triangle_committed = false;
        finished = !q.next();
        return !finished;
    }

    // DXR Abort only prevents further traversal. Preserve all committed data.
    void abort_search() thread { finished = true; }

    void commit_triangle(thread PFIntersectionQuery& q) thread {
        if (!triangle_committed) q.commit_triangle_intersection();
        triangle_committed = true;
        if (flags & 4u) finished = true;
    }

    void commit_procedural(thread PFIntersectionQuery& q, float t) thread {
        q.commit_bounding_box_intersection(t);
        if (flags & 4u) finished = true;
    }

    uint candidate_type(const thread PFIntersectionQuery& q) const thread {
        return q.get_candidate_intersection_type() == metal::raytracing::intersection_type::triangle ? 0u : 1u;
    }

    uint status(const thread PFIntersectionQuery& q) const thread {
        using metal::raytracing::intersection_type;
        if (!started) return 0u;
        auto kind = q.get_committed_intersection_type();
        return kind == intersection_type::triangle ? 1u : kind == intersection_type::bounding_box ? 2u : 0u;
    }

    float committed_t(const thread PFIntersectionQuery& q) const thread {
        return status(q) == 0u ? world.max_distance : q.get_committed_distance();
    }

    uint candidate_contribution(const thread PFIntersectionQuery& q) const thread {
        return header->contributions[q.get_candidate_instance_id()];
    }
    uint committed_contribution(const thread PFIntersectionQuery& q) const thread {
        return header->contributions[q.get_committed_instance_id()];
    }
};
#endif
