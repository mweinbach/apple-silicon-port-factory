// The Metal query must live outside this struct. Each invocation owns the
// storage to which query points. Only this pointer follows SPIR-V references.
struct QueryState {
    thread PFIntersectionQuery* query;
    PFRayQuery<0u> state;
    bool shrink;

    void initialize(const device PFAccelerationStructure* h, uint flags, uint mask,
                    raytracing::ray ray) thread {
        shrink = false;
        state.trace(h, flags, mask, ray);
    }

    // Match the conservative upper bound used when starting box traversal.
    // Keep candidates at the inclusive endpoint, including a zero-length ray.
    static float upper(float t) {
        return max(nextafter(t, INFINITY), 0x1.0p-126f);
    }

    void generate(float t) thread {
        // A shader may report several intersections for the same candidate.
        // Reflect a closer hit immediately. Keep the first on a tie and accept
        // the initial upper endpoint. TerminateOnFirstHit freezes the winner.
        if (state.finished && (state.flags & 4u)) return;
        float old = state.hit.t;
        if (t >= state.world.min_distance &&
            (t < old || (t == old && state.hit.kind == 0u))) {
            state.commit_procedural(*query, t);
            shrink |= !state.stationary && upper(t) < upper(old);
        }
    }

    bool proceed() thread {
        // Commit once per Metal candidate, only when leaving it. Later box
        // searches use the updated bound. Stationary rays use a different
        // parameterization for conservative traversal and must keep it.
        if (shrink && !state.finished)
            query->commit_bounding_box_intersection(upper(state.hit.t));
        shrink = false;
        return state.proceed(*query);
    }
};
