// Only the hardware buffer is rounded. Evaluation can read the original
// binary32 levels, including the two triangle lanes ignored by subdivision.
// Classify by bits before half conversion (a small positive edge must survive).
inline half pfLevel(float level, bool edge) {
    uint bits = as_type<uint>(level);
    if (bits == 0u || bits > 0x7f800000u)
        return edge ? half(0) : half(1);
    return half(metal::ceil(metal::clamp(level, 1.0f, 64.0f)));
}

inline void pfFactors(device half* dst, uint patchID, uint edges, float4 outer, float2 inner) {
    uint base = patchID * (edges == 3u ? 4u : 6u);
    bool subdivided = false;
    for (uint i = 0; i < edges; ++i) {
        half level = pfLevel(outer[i], true);
        dst[base + i] = level;
        subdivided |= level > half(1);
    }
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
