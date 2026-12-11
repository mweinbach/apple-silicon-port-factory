// The two line taps have exactly the same weight. For close values
// use the same single-rounding difference as pf_weighted. With a wide
// same-sign pair the larger half is already at least the smaller
// endpoint. With opposite signs each half lies between the endpoints.
// No endpoint clamp is needed. Keep signed zeros on the sum path.
inline float4 pf_midpoint(float4 a, float4 b) {
    float4 delta = b - a;
    float4 bound = min(abs(a), abs(b));
    float4 sum = a * 0.5f + b * 0.5f;
    return select(sum, fma(float4(0.5f), delta, a),
                  (abs(delta) <= bound) & (bound > 0.0f));
}
// Only for a strictly interior mip weight. The sum preserves the
// signs of equal zero endpoints. A close nonzero pair uses the same
// difference as pf_weighted, including exact equality. Keep both
// endpoint clamps for roundoff in unequal, distant pairs.
inline float4 pf_between(float4 a, float4 b, float f) {
    float4 delta = b - a;
    float4 bound = min(abs(a), abs(b));
    float4 sum = a * (1.0f - f) + b * f;
    float4 value = select(sum, fma(float4(f), delta, a),
                          (abs(delta) <= bound) & (bound > 0.0f));
    value = select(value, min(a, b), value < min(a, b));
    return select(value, max(a, b), value > max(a, b));
}
