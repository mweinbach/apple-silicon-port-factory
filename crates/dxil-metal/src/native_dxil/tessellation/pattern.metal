// D3D11.3 functional specification, sections 10.13 and 11.7.
// Evaluate a primitive by ordinal. Mesh groups can partition even a 64x64
// patch without a device scratch buffer or an index stream in the payload.
// Coordinates remain unsigned 16.16 until the domain function is called.
struct PFEdge {
    uint n, fine, coarse, weight, split, cuts;
};
struct PFPattern {
    PFEdge edge[6]; // outer in D3D semantic order, inner U and V at 4 and 5
    uint domain, topology, count, minimum;
};
struct PFPrimitive { uint2 v[3]; };

// Represent the first half of a transition by one bit per possible cut.
// The level k inserts alternate positions between cuts from earlier levels.
// This is the D3D ruler order. Bit zero belongs only to the outside edge.
constant constexpr uint pfCutMask[33] = {
    0x00000000u, 0x00000000u, 0x00010000u, 0x00010100u, 0x01010100u, 0x01010110u,
    0x01011110u, 0x01111110u, 0x11111110u, 0x11111114u, 0x11111154u, 0x11111554u,
    0x11115554u, 0x11155554u, 0x11555554u, 0x15555554u, 0x55555554u, 0x55555556u,
    0x5555555eu, 0x5555557eu, 0x555555feu, 0x555557feu, 0x55555ffeu, 0x55557ffeu,
    0x5555fffeu, 0x5557fffeu, 0x555ffffeu, 0x557ffffeu, 0x55fffffeu, 0x57fffffeu,
    0x5ffffffeu, 0x7ffffffeu, 0xfffffffeu
};
inline uint pf_cuts(uint n) { return pfCutMask[n >> 1]; }

inline PFEdge pf_edge(uint fixed, uint mode) {
    uint parity = mode == 3 ? 1u : mode == 4 ? 0u : (fixed >> 16) & 1u;
    uint n = (fixed + 65535) >> 16;
    n += (n ^ parity) & 1u;
    uint low = n > 2 ? n - 2 : n;
    uint k = low / 2;
    uint split = k ? 2 * (k ^ (1u << (31u - clz(k)))) + 1 : 0;
    uint weight = n <= 2 ? 65536u : (fixed - low * 65536 + 1) / 2;
    return {n, (65536 + n / 2) / n, (65536 + low / 2) / low, weight, split, pf_cuts(n)};
}

// Mirror after rounding so both directions agree down to the last bit.
inline uint pf_at(PFEdge e, uint i) {
    if (2 * i == e.n) return 32768;
    uint j = min(i, e.n - i);
    uint lo = (j - uint(j > e.split)) * e.coarse;
    uint hi = j * e.fine;
    uint t = (lo * (65536 - e.weight) + hi * e.weight + 32768) >> 16;
    return i == j ? t : 65536 - t;
}

inline uint pf_factor(float x, uint mode, float limit) {
    // Power-of-two preprocessing, if requested, is in the hull program.
    // At the fixed-function interface pow2 and integer are identical.
    float lo = mode == 4 ? 2.0f : 1.0f;
    float hi = mode == 3 ? 63.0f : 64.0f;
    x = isnan(x) ? lo : clamp(min(x, limit), lo, hi);
    return uint(rint((mode <= 2 ? ceil(x) : x) * 65536.0f));
}

inline PFPattern pf_pattern(uint domain, uint mode, uint topology, float limit,
                            thread const float* factors) {
    PFPattern p = {};
    p.domain = domain;
    p.topology = topology;
    uint sides = domain + 1;
    uint boundary = 0;
    for (uint i = 0; i < sides; ++i) {
        if (!(factors[i] > 0.0f)) return p; // includes NaN and either zero
        uint m = domain == 1 && i == 0 ? 1u : mode; // isoline density
        p.edge[i] = pf_edge(pf_factor(factors[i], m, limit), m);
        boundary += p.edge[i].n;
    }
    if (domain == 1) {
        p.count = p.edge[0].n * (p.edge[1].n + uint(topology == 1));
        return p;
    }
    uint u = pf_factor(factors[4], mode, limit);
    uint v = domain == 2 ? u : pf_factor(factors[5], mode, limit);
    if (boundary == sides && max(u, v) == 65536) {
        p.minimum = 1;
        p.count = topology == 1 ? sides : sides - 2;
        return p;
    }
    // Once any edge or axis subdivides, each interior axis needs at
    // least one point. Odd partitioning starts with a pair about to split.
    uint floor_factor = mode == 3 ? 65537u : 131072u;
    p.edge[4] = pf_edge(max(u, floor_factor), mode);
    p.edge[5] = pf_edge(max(v, floor_factor), mode);
    uint a = p.edge[4].n, b = p.edge[5].n, h = a / 2;
    uint inside = domain == 3 ? (a - 1) * (b - 1)
                             : (a & 1) ? 3 * h * h : 3 * h * (h - 1) + 1;
    // Euler's formula for a triangulated disk counts even collapsed faces.
    p.count = topology == 1 ? boundary + inside : boundary + 2 * inside - 2;
    return p;
}

// Direct raster entries know the domain from the DS. A separately
// compiled geometry adapter must instead use the validated HS payload.
template<typename P>
inline uint pf_pattern_domain(P p) {
#ifdef PF_TESS_DOMAIN
    return PF_TESS_DOMAIN;
#else
    return p->domain;
#endif
}

// Traverse each ring clockwise in domain space. Endpoints use the next
// side's first point, important for rounding at the triangle's corners.
template<typename P>
inline uint pf_span(P p, uint ring, uint side) {
    return ring == 0 ? p->edge[side].n
        : p->edge[pf_pattern_domain(p) == 2 ? 4 : 5 - (side & 1)].n - 2 * ring;
}

template<typename P>
inline __attribute__((always_inline)) uint2 pf_side(P p, uint r, uint s, uint i) {
    if (pf_pattern_domain(p) == 3) {
        PFEdge x = p->edge[4], y = p->edge[5];
        if (r == 0) {
            uint t = pf_at(p->edge[s], i);
            switch (s) {
                case 0: return uint2(0, 65536 - t);
                case 1: return uint2(t, 0);
                case 2: return uint2(65536, t);
                default: return uint2(65536 - t, 65536);
            }
        }
        uint a = s == 0 ? r : s == 1 ? r + i : s == 2 ? x.n - r : x.n - r - i;
        uint b = s == 0 ? y.n - r - i : s == 1 ? r : s == 2 ? r + i : y.n - r;
        return uint2(pf_at(x, a), pf_at(y, b));
    }
    uint span = pf_span(p, r, s);
    if (span == 0) return uint2(21845); // unique centre, W gets the remainder
    if (i == span) { s = (s + 1) % 3; i = 0; }
    PFEdge e = p->edge[r ? 4 : s];
    uint inset = (pf_at(e, r) * 43690 + 32768) >> 16;
    uint t = pf_at(e, s == 1 ? r + i : e.n - r - i) - (inset + 1) / 2;
    if (s == 0) return uint2(inset, t);
    if (s == 1) return uint2(t, inset);
    return uint2(t, 65536 - inset - t);
}

// Find one advance in two merged half-edge cut masks by population count.
// At equal positions advance inside first. Reflect both the order and the
// indices for the second half. The middle has one advance per odd span.
struct PFStep { uint outer, inner, advanceOuter, rotate; };
inline PFStep pf_transition(PFEdge outer, PFEdge inner, uint k) {
    uint a = outer.n, b = inner.n - 2;
    uint h = a / 2 + b / 2;
    bool reverse = k >= a + b - h;
    if (reverse) k = a + b - 1 - k;
    if (k >= h) {
        bool out = k - h == (b & 1);
        return {a / 2, b / 2 + (out ? (b & 1) : 0u), uint(out), uint(out)};
    }
    // Equal counts imply identical cut masks. Only the outer side has
    // cut zero. Each subsequent cut takes one inner then one outer step.
    // Leave the odd centre above and the mirror rule below unchanged.
    if (a == inner.n) {
        uint out = 1u - (k & 1u);
        uint o = (k + 1u) >> 1, i = k >> 1;
        return {reverse ? a - o - out : o, reverse ? b - i - (1 - out) : i, out, 0};
    }
    uint x = outer.cuts | uint(a >= 2), y = inner.cuts;
    uint o = 0, i = 0;
    for (uint shift = 16; shift != 0; shift >>= 1) {
        uint mask = (1u << shift) - 1;
        uint nx = popcount(x & mask), ny = popcount(y & mask);
        if (k >= nx + ny) {
            k -= nx + ny;
            o += nx;
            i += ny;
            x >>= shift;
            y >>= shift;
        }
    }
    i += k;
    uint out = uint(k == (y & 1));
    return {reverse ? a - o - out : o, reverse ? b - i - (1 - out) : i, out, 0};
}

// For the regular rings, both sides have the same spacing. The diagonal
// changes direction halfway along each trapezoid. Keep the leading vertex
// deterministic for flat varyings and geometry consumers.
inline PFStep pf_regular(uint n, uint k) {
    if (k == 0) return {0, 0, 1, 0};
    if (k == 2 * n + 1) return {n + 1, n, 1, 0};
    uint cell = (k - 1) / 2, second = (k - 1) & 1;
    if (cell < (n + 1) / 2)
        return {cell + 1, cell + second, second, 1 - second};
    return {cell + 1 + second, cell, 1 - second, 1 - second};
}

template<typename P>
inline PFPrimitive pf_strip(P p, uint r, uint s, PFStep step) {
    uint2 a = pf_side(p, r, s, step.outer);
    uint2 b = pf_side(p, r + 1, s, step.inner);
    if (step.advanceOuter) {
        uint2 c = pf_side(p, r, s, step.outer + 1);
        if (step.rotate) return {{b, a, c}};
        return {{a, c, b}};
    }
    uint2 c = pf_side(p, r + 1, s, step.inner + 1);
    if (step.rotate) return {{a, c, b}};
    return {{b, a, c}};
}

template<typename P>
inline PFPrimitive pf_centre(P p, uint r, uint k) {
    if (pf_pattern_domain(p) == 2)
        return {{pf_side(p, r, 0, 0), pf_side(p, r, 1, 0), pf_side(p, r, 2, 0)}};
    // An odd short axis leaves a one-cell-wide central rectangle.
    bool wide = p->edge[4].n > p->edge[5].n;
    uint s = uint(wide), n = pf_span(p, r, s), i = k / 2;
    uint2 a = pf_side(p, r, s, i), c = pf_side(p, r, s, i + 1);
    uint2 b = pf_side(p, r, s + 2, n - i), d = pf_side(p, r, s + 2, n - i - 1);
    if (!wide && (n & 1) && i == n / 2) {
        if (k & 1) return {{a, c, d}};
        return {{a, d, b}};
    }
    if (k & 1) return {{b, c, d}};
    if (!wide && (n & 1)) return {{a, c, b}};
    return {{b, a, c}};
}

template<typename P>
inline uint2 pf_point(P p, uint k) {
    uint last = min(p->edge[4].n, p->edge[5].n) / 2;
    for (uint r = 0; r <= last; ++r) {
        if (r && pf_pattern_domain(p) == 2 && pf_span(p, r, 0) == 0) return uint2(21845);
        if (r && pf_pattern_domain(p) == 3) {
            if (pf_span(p, r, 0) == 0) return pf_side(p, r, 1, k);
            if (pf_span(p, r, 1) == 0) return pf_side(p, r, 0, k);
        }
        for (uint s = 0; s <= pf_pattern_domain(p); ++s) {
            uint n = pf_span(p, r, s);
            if (k < n) return pf_side(p, r, s, k);
            k -= n;
        }
    }
    return uint2(0); // unreachable for k < count
}

// The first strip can have arbitrary edge counts. Its four sides
// have independent lengths even when the two inside axes are equal.
template<typename P>
inline PFPrimitive pf_triangles(P p, uint k) {
    bool quad = pf_pattern_domain(p) == 3;
    uint a = p->edge[4].n, b = p->edge[5].n;
    uint last = min(a, b) >> 1;
    uint len0 = p->edge[0].n + b - 2;
    uint len1 = p->edge[1].n + a - 2;
    uint len2 = p->edge[2].n + b - 2;
    uint ends = len0 + len1 + len2;
    uint boundary = ends + (quad ? p->edge[3].n + a - 2 : 0u);
    if (k < boundary) {
        uint side = uint(k >= len0) + uint(k >= len0 + len1) + uint(k >= ends);
        uint first = side < 2 ? (side ? len0 : 0u) : (side == 2 ? len0 + len1 : ends);
        uint edge = quad ? 5 - (side & 1u) : 4u;
        return pf_strip(p, 0, side, pf_transition(p->edge[side], p->edge[edge], k - first));
    }
    k -= boundary;
    // For r >= 1, quad strip r has 4*(a+b-4*r-2) triangles,
    // triangle strip r has 6*(a-2*r-1). The sums for strips 1..m
    // are strictly increasing until the centre at last <= 32.
    uint m = 0, start = 0;
    for (uint step = 16; step; step >>= 1) {
        uint j = min(m + step, last - 1);
        uint next = quad ? 4*j*(a+b-2*j-4) : 6*j*(a-j-2);
        if (k >= next) { m = j; start = next; }
    }
    k -= start;
    uint r = m + 1;
    if (r == last) return pf_centre(p, r, k);
    uint first = 2*(b-2*r-1), second = 2*(a-2*r-1);
    uint side = k >= first + second ? 2u : 0u;
    if (side != 0) k -= first + second;
    if (k >= first) { ++side; k -= first; }
    uint n = pf_span(p, r+1, side);
    return pf_strip(p, r, side, pf_regular(n, k));
}

template<typename P>
inline PFPrimitive pf_primitive(P p, uint k, bool points) {
    if (pf_pattern_domain(p) == 1) {
        uint width = p->edge[1].n + uint(points);
        uint v = pf_at(p->edge[0], k / width), i = k % width;
        uint2 a(pf_at(p->edge[1], i), v);
        if (points) return {{a}};
        return {{a, uint2(pf_at(p->edge[1], i + 1), v)}};
    }
    PFPrimitive result;
    if (p->minimum && pf_pattern_domain(p) == 3) {
        uint2 a(0), b(65536, 0), c(65536), d(0, 65536);
        if (points) {
            uint2 corners[4] = {a, b, c, d};
            return {{corners[k]}};
        }
        result = k ? PFPrimitive{{b, c, d}} : PFPrimitive{{a, b, d}};
    } else if (points) {
        return {{pf_point(p, k)}};
    } else {
        result = p->minimum ? pf_centre(p, 0, 0) : pf_triangles(p, k);
    }
    if (p->topology == 4) {
        uint2 b = result.v[1];
        result.v[1] = result.v[2];
        result.v[2] = b;
    }
    return result;
}

template<typename P>
inline PFPrimitive pf_primitive(P p, uint k) {
    return pf_primitive(p, k, p->topology == 1);
}
