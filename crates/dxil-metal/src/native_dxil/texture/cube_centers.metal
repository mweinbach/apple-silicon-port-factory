// Transport each positive-weight packed tap with a hardware point sample.
// The sampler does no spatial or mip interpolation. Keep the same
// fixed-point grid, three-way corner split and exact sum as pf_cube_spatial.
// Coordinates are unnormalized directions from the center of the cube.
// At the selected mip every component is an integer in [-N, N]. The
// unique major has magnitude N and each minor is 2*i+1-N. Ratios are
// exact dyadics for the supported widths, including N = 1.
inline float3 pf_center_dir(uint face, float major, float u, float v) {
    float s = (face & 1u) != 0u ? -1.0f : 1.0f;
    float3 a = float3(s * major, -v, -s * u);
    float3 b = float3(u, s * major, s * v);
    float3 c = float3(s * u, -v, s * major);
    return select(select(a, b, bool3((face >> 1) == 1u)), c, bool3(face >= 4u));
}

inline bool pf_center_supported(ulong meta, bool linear, uint side) {
    // Check the live, authenticated packed cube marker and a zero view
    // LOD floor. The width belongs to the selected view-relative mip.
    return (meta == (26ul << 32)) & linear & ((side - 1u) < 1024u)
        & ((side & (side - 1u)) == 0u);
}

#if defined(PF_CUBE_WEIGHTS)
template<class Sum>
inline float4 pf_center_filter(texturecube<float, access::sample> tex, uint m,
#if defined(PF_SHARED_CUBE_TAPS)
#if defined(PF_CUBE_RUN6) || defined(PF_CUBE_CELLS)
                               uint face, float2 uv, int side, bool linear, bool use_centers, bool packed_rgb,
                               uint pf_lane, uint pf_width) {
#else
                               uint face, float2 uv, int side, bool linear, bool use_centers, bool packed_rgb) {
#endif
#else
                               uint face, float2 uv, int side, bool linear, bool use_centers) {
#endif
#if defined(PF_CUBE_ROW_READS)
    constexpr sampler pair(address::clamp_to_edge, filter::nearest, mip_filter::nearest);
#else
    constexpr sampler point(coord::normalized, address::clamp_to_edge,
                            filter::nearest, mip_filter::nearest);
#endif
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    p = select(p, float2(0.0f), isnan(p));
    // q is in [-128, side*256-128]. Mirroring the negative half
    // texel leaves the home index at 0 and gives its exact distance.
    // Interpreting q as unsigned also includes the left/top seam.
    int2 q = int2(rint(p * 256.0f));
    if (!linear) {
        uint2 point_texel = uint2(clamp((q + 128) >> 8, int2(0), int2(side - 1)));
        return tex.read(point_texel, face, m);
    }
    uint2 distance = uint2(abs(q));
    uint2 f = distance & 255u;
    bool2 edge = as_type<uint2>(q) >= uint2((side - 1) * 256);
    uint2 home = min(distance >> 8u, uint2(side - 1));
    bool2 low = q < 0;
    // In a corner, 3*x*(256-y)+x*y equals 768*x-2*x*y.
    // The two side weights are positive exactly when f.x and f.y
    // respectively are nonzero. The primary tap gets the remainder.
    bool corner = all(edge);
    uint product = f.x * f.y;
    uint span = corner ? 768u : 256u;
    uint2 weights = span * f - (product << uint(corner));
    uint diagonal_weight = corner ? 0u : product;
    uint primary_weight = (span << 8u) - weights.x - weights.y - diagonal_weight;

    float4 first;
    float4 taps_x, taps_y, taps_xy;
#if defined(PF_CUBE_CELLS)
    uint pf_owner = pf_lane;
    bool pf_share = (pf_width == 32u) & packed_rgb & use_centers &
                    (side > 1) & (m < 128u) & (product != 0u);
    if (pf_share) {
        // Offset the signed cell by one. Each axis needs eleven
        // bits, including the low and high seam regions.
        uint2 pf_cell = (as_type<uint2>(q) + 256u) >> 8u;
        uint pf_key = (m << 25u) | (face << 22u) | (pf_cell.y << 11u) | pf_cell.x;
        // First partition by cell parity. The ballots reduce the
        // number of intervening lanes. They never establish equality.
        uint pf_live = uint(ulong(simd_active_threads_mask()));
        uint pf_peers = pf_live;
        bool pf_part0 = (pf_key & (1u << 0u)) != 0u;
        uint pf_vote0 = uint(ulong(simd_ballot(pf_part0)));
        pf_peers &= pf_part0 ? pf_vote0 : ~pf_vote0;
        bool pf_part1 = (pf_key & (1u << 11u)) != 0u;
        uint pf_vote1 = uint(ulong(simd_ballot(pf_part1)));
        pf_peers &= pf_part1 ? pf_vote1 : ~pf_vote1;
        // A run begins at the first peer or a change of the complete
        // key. There is always a start at or below this active lane.
        uint pf_bit = 1u << pf_lane;
        uint pf_pre = pf_peers & (pf_bit - 1u);
        ushort pf_prev = ushort(31u - clz(pf_pre == 0u ? pf_bit : pf_pre));
        uint pf_prior_key = simd_shuffle(pf_key, pf_prev);
        uint pf_starts = uint(ulong(simd_ballot((pf_pre == 0u) | (pf_key != pf_prior_key))));
        pf_owner = 31u - clz(pf_starts & (pf_pre | pf_bit));
        // A later run can also reuse its first peer if the full key
        // matches. That peer always fetches its own taps.
        uint pf_leader = ctz(pf_peers);
        uint pf_first_key = simd_shuffle(pf_key, ushort(pf_leader));
        pf_owner = pf_first_key == pf_key ? pf_leader : pf_owner;
    }
    if (pf_owner != pf_lane) {
        first = taps_x = taps_y = taps_xy = float4(0.0f);
    } else
#endif
#if defined(PF_CUBE_UNIT)
    // The compiler has proved a dispatch-uniform cube SRV at this site.
    // A unit face has one address. Positive x and y make all three
    // requests live, each on a distinct signed cube axis. No diagonal.
    if (packed_rgb & use_centers & (side == 1) & (product != 0u)) {
        uint xface = (face < 2u ? 4u : 0u)
                   | (uint(low.x) ^ uint((face == 0u) | (face == 5u)));
        uint yface = ((face >> 1u) == 1u ? 4u : 2u)
                   | (uint(low.y) ^ uint(face != 2u));
#if defined(PF_CUBE_RUN6)
        // Select only a live run of six. Outside a 32-lane group,
        // or without an identical mip, perform the three local reads.
        uint runs = 0u;
        if (pf_width == 32u) {
            uint live = uint(ulong(simd_active_threads_mask()));
            uint pairs = live & (live >> 1u);
            uint six = pairs & (pairs >> 2u) & (pairs >> 4u);
            if (simd_all(m == simd_broadcast_first(m))) runs = six;
        }
        if (runs != 0u) {
            uint base_lane = ctz(runs);
            uint needed = simd_or((1u << face) | (1u << xface) | (1u << yface));
            uint owner_face = (pf_lane - base_lane) & 31u;
            uint4 value(0u);
            // Read the union of positive requests exactly once. No
            // inactive face, helper lane or additional mip contributes.
            if ((needed & (1u << owner_face)) != 0u)
                value = as_type<uint4>(tex.read(uint2(0u), owner_face, m));
            first = as_type<float4>(simd_shuffle(value, ushort(base_lane + face)));
            taps_x = as_type<float4>(simd_shuffle(value, ushort(base_lane + xface)));
            taps_y = as_type<float4>(simd_shuffle(value, ushort(base_lane + yface)));
        } else {
            first = tex.read(uint2(0u), face, m);
            taps_x = tex.read(uint2(0u), xface, m);
            taps_y = tex.read(uint2(0u), yface, m);
        }
#else
        first = tex.read(uint2(0u), face, m);
        taps_x = tex.read(uint2(0u), xface, m);
        taps_y = tex.read(uint2(0u), yface, m);
#endif
        taps_xy = first;
    } else
#endif
#if defined(PF_CUBE_ROW_READS)
    // Both neighbors and the diagonal contribute. Coordinates within
    // both pairs stay inside the same face, even in a partial view.
    if (packed_rgb & use_centers & !any(edge) & (product != 0u)) {
        auto lo = tex.block_read<2, 1>(pair, int2(home), face, m);
        auto hi = tex.block_read<2, 1>(pair, int2(home) + int2(0, 1), face, m);
        first = lo.value<0, 0>();
        taps_x = lo.value<1, 0>();
        taps_y = hi.value<0, 0>();
        taps_xy = hi.value<1, 0>();
#else
#if defined(PF_SHARED_CUBE_TAPS)
    if (packed_rgb && use_centers) {
#else
    if (use_centers) {
#endif
        // The edge tap's crossing minor becomes the adjacent face's major.
        // Reduce the old major by 1 to land exactly at that face's first
        // or last texel. Its other minor remains the along-edge center.
        float n = float(side);
        float2 a = float2(home) * 2.0f + (1.0f - n);
        float2 b = select(a + 2.0f, select(float2(n), float2(-n), low), edge);
        auto read_center = [&](float d, float u, float v) {
            return tex.sample(point, pf_center_dir(face, d, u, v), level(float(m)));
        };
        first = read_center(n, a.x, a.y);
        if (weights.x) taps_x = read_center(n - float(edge.x), b.x, a.y);
        if (weights.y) taps_y = read_center(n - float(edge.y), a.x, b.y);
        if (diagonal_weight) taps_xy = read_center(n - float(any(edge)), b.x, b.y);
#endif
    } else {
        int last = side - 1;
        int2 p0 = int2(home);
        int3 next(p0 + 1, face);
        auto read = [&](int3 pt) { return tex.read(uint2(pt.xy), uint(pt.z), m); };
        first = tex.read(home, face, m);
        if (weights.x) {
            int3 x(p0 + int2(1, 0), face);
            if (edge.x) x = pf_cube_edge(pf_cube_edges[face][low.x ? 0 : 1], p0.y, last, next);
            taps_x = read(x);
        }
        if (weights.y) {
            int3 y(p0 + int2(0, 1), face);
            if (edge.y) y = pf_cube_edge(pf_cube_edges[face][low.y ? 2 : 3], p0.x, last, next);
            taps_y = read(y);
        }
        if (diagonal_weight) taps_xy = read(next);
    }
#if defined(PF_SHARED_CUBE_TAPS)
#if defined(PF_CUBE_CELLS)
    if (pf_share) {
        // A missing corner diagonal must never be read or observed.
        if (corner) taps_xy = first;
        // Exchange raw tap bits. Each lane uses its own weights.
        first = as_type<float4>(simd_shuffle(as_type<uint4>(first), ushort(pf_owner)));
        taps_x = as_type<float4>(simd_shuffle(as_type<uint4>(taps_x), ushort(pf_owner)));
        taps_y = as_type<float4>(simd_shuffle(as_type<uint4>(taps_y), ushort(pf_owner)));
        taps_xy = as_type<float4>(simd_shuffle(as_type<uint4>(taps_xy), ushort(pf_owner)));
    }
#endif
    // Reuse the snapped footprint across formats. A signed half or
    // shared-exponent view still needs its complete signed accumulator.
    // Consume only the same positive-weight taps as pf_cube_spatial.
    if (!packed_rgb) {
        PFPlaneSum wide = {};
        pf_packed_add(wide, first, primary_weight);
        if (weights.x) pf_packed_add(wide, taps_x, weights.x);
        if (weights.y) pf_packed_add(wide, taps_y, weights.y);
        if (diagonal_weight) pf_packed_add(wide, taps_xy, diagonal_weight);
        return corner ? pf_packed_thirds(wide) : pf_packed_result(wide);
    }
#endif
    // Inactive channels have no arithmetic contribution. Keep their
    // storage unobserved by testing the original positive tap weights.
    float4 x = weights.x ? taps_x : first;
    float4 y = weights.y ? taps_y : first;
    float4 z = diagonal_weight ? taps_xy : first;
    uint4 a = as_type<uint4>(first), b = as_type<uint4>(x);
    uint4 c = as_type<uint4>(y), d = as_type<uint4>(z);
    // Zero belongs to every finite common lattice. Order the unsigned
    // bit patterns from 1 .. UINT_MAX, then 0. Undo the rotation after
    // the minimum so that an all-zero lane still starts at E = 113.
    uint4 least = min(min(a - 1u, b - 1u), min(c - 1u, d - 1u)) + 1u;
    uint4 e = max(least >> 23, 113u);
    uint4 high = max(max(a, b), max(c, d)) >> 23;
    // In units of 2^(e-127-6), a packed component needs <= 7 + spread
    // bits. The cap at 142 excludes active infinities and NaNs. Retain
    // the full accumulator for any rejected channel.
    if (all(high <= min(e + (corner ? 7u : 9u), 142u))) {
        if (!corner) {
            // 7 + 9 + 8 = 24. Both horizontal rows and their signed
            // difference are exact on the same lattice. Round once in Y.
            float4 fx = float4(float(f.x) * 0x1p-8f);
            float4 fy = float4(float(f.y) * 0x1p-8f);
            float4 lo = fma(x - first, fx, first);
            float4 hi = fma(z - y, fx, y);
            return fma(hi - lo, fy, lo);
        }
        // At a corner reserve two more bits for thirds. The numerator
        // is less than 2^14 * 3 * 2^16. Adding a common power of two
        // aligns each significand with the low bits of a float. Its
        // encoded bias times the total weight vanishes modulo 2^32.
        // Keep the remainder as sticky below the rounding midpoint.
        float4 offset = as_type<float4>((e + 17u) << 23);
        uint4 n = as_type<uint4>(first + offset) * primary_weight
                + as_type<uint4>(x + offset) * weights.x
                + as_type<uint4>(y + offset) * weights.y;
        uint4 shift = min(clz(n), 31u);
        uint4 norm = n << shift;
        uint4 quotient = norm / 3u;
        uint4 sticky = uint4(quotient * 3u != norm);
        return float4(quotient | sticky) * as_type<float4>((e - 22u - shift) << 23);
    }
    Sum sum = {};
    pf_packed_add(sum, first, primary_weight);
#if defined(PF_CUBE_TERMS)
    // x, y and z already replace an absent tap with first. Its
    // positive weight put the same bits into largest above. Repeating
    // them with weight zero changes neither the maximum nor the sum.
    pf_packed_add(sum, x, weights.x);
    pf_packed_add(sum, y, weights.y);
    pf_packed_add(sum, z, diagonal_weight);
#else
    if (weights.x) pf_packed_add(sum, taps_x, weights.x);
    if (weights.y) pf_packed_add(sum, taps_y, weights.y);
    if (diagonal_weight) pf_packed_add(sum, taps_xy, diagonal_weight);
#endif
    return corner ? pf_packed_thirds(sum) : pf_packed_result(sum);
}
#else
template<class Sum>
inline float4 pf_center_filter(texturecube<float, access::sample> tex, uint m,
                               uint face, float2 uv, int side) {
    constexpr sampler point(coord::normalized, address::clamp_to_edge,
                            filter::nearest, mip_filter::nearest);
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    p = select(p, float2(0.0f), isnan(p));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    int2 xy = int2(floor(p));
    uint2 f = uint2((p - float2(xy)) * 256.0f);
    int2 home = clamp(xy, int2(0), int2(side - 1));
    bool2 low = xy < 0;
    bool2 edge = low | (xy >= (side - 1));
    f = select(f, 256u - f, low);
    uint2 near = 256u - f;
    uint diagonal_weight = f.x * f.y;
    bool corner = all(edge);
    uint scale = corner ? 3u : 1u;
    uint extra = corner ? diagonal_weight : 0u;

    // The edge tap's crossing minor becomes the adjacent face's major.
    // Reduce the old major by 1 to land exactly at that face's first
    // or last texel. Its other minor remains the along-edge center.
    float n = float(side);
    float2 a = float2(home) * 2.0f + (1.0f - n);
    float2 b = select(a + 2.0f, select(float2(n), float2(-n), low), edge);
    auto read_center = [&](float d, float u, float v) {
        return tex.sample(point, pf_center_dir(face, d, u, v), level(float(m)));
    };
    Sum sum = {};
    pf_packed_add(sum, read_center(n, a.x, a.y), scale * near.x * near.y + extra);
    if (f.x != 0u)
        pf_packed_add(sum, read_center(n - float(edge.x), b.x, a.y), scale * f.x * near.y + extra);
    if (f.y != 0u)
        pf_packed_add(sum, read_center(n - float(edge.y), a.x, b.y), scale * near.x * f.y + extra);
    if (corner) return pf_packed_thirds(sum);
    if (diagonal_weight != 0u)
        pf_packed_add(sum, read_center(n - float(any(edge)), b.x, b.y), diagonal_weight);
    return pf_packed_result(sum);
}
#endif
