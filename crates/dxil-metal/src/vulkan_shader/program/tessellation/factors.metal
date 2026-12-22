// Only the packed levels are rounded. Evaluation can read the original
// binary32 levels, including the two triangle lanes ignored by subdivision.
// Classify by bits before half conversion (a small positive edge must survive).
inline half pfLevel(float level, bool edge) {
    uint bits = as_type<uint>(level);
    if (bits == 0u || bits > 0x7f800000u)
        return edge ? half(0) : half(1);
    return half(metal::ceil(metal::clamp(level, 1.0f, 64.0f)));
}

template<typename D>
inline void pfFactors(D dst, uint patchID, uint edges, float4 outer, float2 inner) {
    uint base = patchID * (edges == 2u ? 2u : (edges == 3u ? 4u : 6u));
    bool subdivided = false;
    for (uint i = 0; i < edges; ++i) {
        half level = pfLevel(outer[i], true);
        dst[base + i] = level;
        subdivided |= level > half(1);
    }
    if (edges == 2u) return;
    half a = pfLevel(inner.x, false);
    half b = edges == 4u ? pfLevel(inner.y, false) : half(1);
    // A unit inner level on a subdivided patch acts as 1 + epsilon.
    half lo = (subdivided || a > half(1) || b > half(1)) ? half(2) : half(1);
    if (edges == 3u) {
        dst[base + 3] = metal::max(a, lo);
    } else {
        // Khronos CTS and Metal both use inner 0 along u, inner 1 along v.
        dst[base + 4] = metal::max(a, lo);
        dst[base + 5] = metal::max(b, lo);
    }
}

inline half pfLevelFrac(float level, bool edge, float lo, float hi) {
    uint bits = as_type<uint>(level);
    if (bits == 0u || bits > 0x7f800000u)
        return edge ? half(0) : half(lo);
    return half(metal::clamp(level, lo, hi));
}

template<typename D>
inline void pfFactorsSpaced(D dst, uint patchID, uint edges, float4 outer, float2 inner, uint spacing) {
    if (spacing == 0u) {
        pfFactors(dst, patchID, edges, outer, inner);
        return;
    }
    float lo_v = (spacing == 1u) ? 2.0f : 1.0f;
    float hi_v = (spacing == 1u) ? 64.0f : 63.0f;
    uint base = patchID * (edges == 2u ? 2u : (edges == 3u ? 4u : 6u));
    bool subdivided = (spacing == 1u);
    for (uint i = 0; i < edges; ++i) {
        half level = pfLevelFrac(outer[i], true, lo_v, hi_v);
        dst[base + i] = level;
        subdivided |= level > half(1);
    }
    if (edges == 2u) return;
    half a = pfLevelFrac(inner.x, false, lo_v, hi_v);
    half b = edges == 4u ? pfLevelFrac(inner.y, false, lo_v, hi_v) : half(lo_v);
    // For fractional_odd on a subdivided patch, a unit inner factor behaves as 1 + epsilon.
    half lo_in = (spacing == 2u && (subdivided || a > half(1) || b > half(1)))
        ? as_type<half>(ushort(0x3c01u))
        : half(lo_v);
    if (edges == 3u) {
        dst[base + 3] = metal::max(a, lo_in);
    } else {
        dst[base + 4] = metal::max(a, lo_in);
        dst[base + 5] = metal::max(b, lo_in);
    }
}
