// Only the tap-count decisions are candidates. Keep log_minor and all
// coordinate arithmetic in the original filter unchanged.
#include <metal_stdlib>
using namespace metal;

static __attribute__((noinline)) uint from_root(float x) {
    float root = sqrt(x);
    if (!(root >= 0.5f && root <= 2.0f))
        return 0u;
    int ceiling = int((as_type<uint>(root) + 0x007fffffu) >> 23) - 127;
    return uint(ceiling + 2);
}

static __attribute__((noinline)) uint from_square(float x) {
    // At x = T*T + n ulps, each component for T = 0.5, 1, 2 is
    // round(1 + n * (3/8) * 2^-23). Keep each FMA fused.
    float3 boundary = fma(float3(x), float3(1.5f, 0.375f, 0.09375f), float3(0.625f));
    if (!((x >= 0.25f) & (boundary.z <= 1.0f)))
        return 0u;
    int ceiling = int(boundary.y > 1.0f) - int(boundary.x <= 1.0f);
    return uint(ceiling + 2);
}

static __attribute__((noinline)) bool from_division(float x, float y) {
    return x / y > 1.0f;
}

static __attribute__((noinline)) bool from_difference(float x, float y) {
    // The step above y, rescaled to the ulps above 1, becomes 1.5 for
    // powers of two and 0.75 otherwise. The second step is always >= 1.5.
    uint upper = (as_type<uint>(y) + 0x007fffffu) >> 23;
    float scale = as_type<float>(((254u - upper) << 23) | 0x00400000u);
    return fma(x - y, scale, 1.0f) > 1.0f;
}

kernel void check_decisions(constant uint& first [[buffer(0)]],
                            device uint* out [[buffer(1)]],
                            uint i [[thread_position_in_grid]]) {
    uint bits = first + i;
    float x = as_type<float>(bits);
    // Deliberately wrong next to all three upper bounds.
    uint naive = uint(x >= 0.25f && x <= 4.0f) * (1u + uint(x > 0.25f) + uint(x > 1.0f));
    uint baseline = 0, trial = 0;
    for (uint j = 0; j < 4; ++j) {
        float numerator = as_type<float>(bits + j - 1u);
        baseline |= uint(from_division(numerator, x)) << j;
        trial |= uint(from_difference(numerator, x)) << j;
    }
    out[i] = from_root(x) | (from_square(x) << 2) | (naive << 4)
        | (baseline << 8) | (trial << 12) | (bits << 16);
}
