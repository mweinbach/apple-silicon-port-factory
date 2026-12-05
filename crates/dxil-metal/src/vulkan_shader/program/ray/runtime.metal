// Args, Span, Scene and the record constants are emitted from the same plan
// the host decodes. The status word makes a failed dispatch unusable.
struct Context {
    constant Args* args;
    uint3 id, size;
    bool failed;
};
inline void fault(thread Context& c, uint bit) {
    c.failed = true;
    atomic_fetch_or_explicit(c.args->status, bit, memory_order_relaxed);
}
inline bool covers(Span s, ulong n) {
    return s.address && !(s.address & 3ul) && n <= s.bytes && s.address + s.bytes >= s.address;
}
inline Span advance(Span s, ulong offset) {
    if (!covers(s, offset)) return {};
    return {s.address + offset, s.bytes - offset};
}
inline thread uint* subobject(thread uint* words, bool valid, ulong byteOffset) {
    return words && valid ? words + byteOffset / 4ul : nullptr;
}
inline bool missing(thread uint* words) { return words == nullptr; }
inline Span physical(thread Context& c, ulong address, ulong bytes) {
    for (ulong i = 0; i < c.args->physicalCount; ++i) {
        Span s = c.args->physical[i];
        if (address >= s.address && address - s.address <= s.bytes) {
            ulong delta = address - s.address;
            if (bytes <= s.bytes - delta && covers(s, s.bytes))
                return {address, s.bytes - delta};
        }
    }
    fault(c, 1);
    return {};
}

// Give only genuinely indeterminate source words a finite representative.
// Partial stores, call inputs and accepted attributes always retain their bits.
inline uint unspecified(uint i) { return 0x3f000001u + i; }
inline void fresh(thread uint* p, uint n) {
    for (uint i=0; i<n; ++i) p[i] = unspecified(i);
}
inline ulong wide(uint lo, uint hi) { return ulong(lo) | (ulong(hi) << 32); }
// Avoid host-language undefined conversion on source-indeterminate lanes.
inline uint to_u(float x) { return x > 0.0f && x < 0x1p32f ? uint(x) : 0u; }
inline int to_i(float x) { return x >= -0x1p31f && x < 0x1p31f ? int(x) : 0; }

struct Payload { thread uint* words; uint shape; };
struct Ray {
    float3 origin, direction;
    float tmin, tmax;
    uint flags, mask;
};
struct Hit {
    Ray r;
    uint state; // 0 empty, 1 miss, 2 hit
    uint record, instance, custom, geometry, primitive, kind;
    float t;
    float3 origin, direction;
    float4x3 objectToWorld, worldToObject;
    const device float* positions;
    uint attr[8];
    bool nonopaque, stop;
};
struct Frame {
    Hit h;
    Payload payload;
    uint action;
    bool exit;
    uint scratch[8]; // writable intersection attributes, separate from winner
};

template<uint D> inline void run_miss(thread Context&, thread Frame&);
template<uint D> inline void run_closest(thread Context&, thread Frame&);
template<uint D> inline void run_any(thread Context&, thread Frame&);
template<uint D> inline void run_intersection(thread Context&, thread Frame&);
template<uint D> inline void run_callable(thread Context&, thread Frame&);
inline bool procedural(uint record);

template<uint D>
inline void call_stage(thread Context& c, uint index, Payload p) {
    if constexpr (D >= maxDepth) {
        fault(c,8);
    } else {
        if (index >= callCount) { fault(c,2); return; }
        Frame f = {};
        f.h.record = callBase + index;
        f.payload = p;
        run_callable<D+1>(c,f);
    }
}

template<uint D>
inline void execute(thread Context& c, thread const Hit& h, Payload p) {
    if constexpr (D >= maxDepth) {
        fault(c,8);
    } else {
        Frame f = {};
        f.h = h;
        f.payload = p;
        if (h.state == 1) run_miss<D+1>(c,f);
        else if (h.state == 2) {
            if (!(h.r.flags & 8u)) run_closest<D+1>(c,f);
        } else fault(c,32);
    }
}

template<uint D>
inline uint confirm(thread Context& c, thread const Hit& h, Payload p) {
    if (!h.nonopaque) return 1;
    Frame f = {};
    f.h = h;
    f.payload = p;
    f.action = 1;
    run_any<D>(c,f);
    return f.action;
}

template<uint D>
inline bool report_hit(thread Context& c, thread Frame& f, float t, uint kind) {
    if (kind > 127u) { fault(c,16); return false; }
    if (!(f.h.r.tmin <= t && t <= f.h.t)) return false;
    Hit candidate = f.h;
    candidate.state = 2;
    candidate.t = t;
    candidate.kind = kind;
    for (uint i=0; i<8; ++i) candidate.attr[i] = f.scratch[i];
    uint action = confirm<D>(c,candidate,f.payload);
    if (c.failed || !action) return false;
    candidate.stop = action == 2 || (candidate.r.flags & 4u);
    f.h = candidate;
    f.exit = candidate.stop;
    return true;
}

inline bool select_record(thread Context& c, const device Scene* s, thread Hit& h,
                          uint offset, uint stride, bool box) {
    if (h.instance >= s->instances || !s->as.contributions || h.custom > 0xffffffu) {
        fault(c,2); return false;
    }
    uint base = s->as.contributions[h.instance];
    ulong slot = ulong(base) + (offset & 15u) + ulong(h.geometry) * (stride & 15u);
    if (base > 0xffffffu || slot >= hitCount) { fault(c,2); return false; }
    h.record = hitBase + uint(slot);
    if (procedural(h.record) != box) { fault(c,2); return false; }
    return true;
}

inline void bary(thread Hit& h, float2 uv, bool front) {
    h.kind = front ? 254u : 255u;
    h.attr[0] = as_type<uint>(uv.x);
    h.attr[1] = as_type<uint>(uv.y);
}

// Both APIs use an open triangle interval, inclusive procedural reports,
// the same low flag bits and an unspecified traversal order. Reuse the DXR
// query (including stationary and equal-endpoint boxes), but resolve Vulkan
// records, payloads, confirmation and deferred hit-object execution here.
template<uint D>
inline void trace_ray(thread Hit& result, thread Context& c, const device Scene* s, Ray r,
                     uint offset, uint stride, uint miss, Payload p) {
    if constexpr (D >= maxDepth) {
        fault(c,8); return;
    } else {
        uint f = r.flags;
        if (!s || (f & ~1023u) || popcount(f & 195u)>1 || popcount(f & 304u)>1 ||
            (f & 768u)==768u || !(r.tmin >= 0 && r.tmin <= r.tmax) ||
            !all(isfinite(r.origin)) || !all(isfinite(r.direction))) {
            fault(c,16); return;
        }
        Hit winner = {};
        winner.r = r;
        winner.t = r.tmax;
        PFIntersectionQuery q;
        // Position data is associated with the Metal query itself. For a
        // triangle-only table there is no second box search to reset it.
        PFRayQuery<triangleOnly ? 512u : 0u> traversal = {};
        traversal.trace(&s->as,f,r.mask,ray(r.origin,r.direction,r.tmin,r.tmax));
        while (traversal.proceed(q)) {
            Hit h = {};
            h.r = r;
            h.instance = q.get_candidate_instance_id();
            h.custom = q.get_candidate_user_instance_id();
            h.geometry = q.get_candidate_geometry_id();
            h.primitive = q.get_candidate_primitive_id();
            h.origin = q.get_candidate_ray_origin();
            h.direction = traversal.candidate_direction(q);
            h.objectToWorld = q.get_candidate_object_to_world_transform();
            h.worldToObject = q.get_candidate_world_to_object_transform();
            if (!select_record(c,s,h,offset,stride,traversal.boxes)) return;
            if (traversal.boxes) {
                h.t = traversal.committed_t(q);
                h.nonopaque = q.is_candidate_non_opaque_bounding_box();
                Frame box = {};
                box.h = h;
                box.payload = p;
                fresh(box.scratch,8);
                run_intersection<D+1>(c,box);
                if (c.failed) return;
                if (box.h.state == 2) {
                    winner = box.h;
                    traversal.commit_procedural(q,winner.t);
                    if (winner.stop) break;
                }
            } else {
                h.state = 2;
                h.nonopaque = true;
                h.t = q.get_candidate_triangle_distance();
                bary(h,q.get_candidate_triangle_barycentric_coord(),q.is_candidate_triangle_front_facing());
                if constexpr (needPositions)
                    h.positions = static_cast<const device float*>(q.get_candidate_primitive_data());
                uint action = confirm<D+1>(c,h,p);
                if (c.failed) return;
                if (action) traversal.commit_triangle(q);
                if (action == 2) break;
            }
        }
        uint status = traversal.status(q);
        if (status == 0) {
            uint i = miss & 65535u;
            if (i >= missCount) { fault(c,2); return; }
            winner.state = 1;
            winner.record = 1u + i;
        } else if (status == 1) {
            PFQueryHit h = traversal.committed_triangle(q);
            winner.state = 2;
            winner.t = h.t;
            winner.instance = h.index;
            winner.custom = h.user_id;
            winner.geometry = h.geometry;
            winner.primitive = h.primitive;
            winner.origin = h.origin;
            winner.direction = h.direction;
            winner.objectToWorld = h.object_to_world;
            winner.worldToObject = h.world_to_object;
            bary(winner,h.barycentrics,h.front);
            if constexpr (needPositions)
                winner.positions = static_cast<const device float*>(q.get_committed_primitive_data());
            if (!select_record(c,s,winner,offset,stride,false)) return;
        }
        result = winner;
    }
}
