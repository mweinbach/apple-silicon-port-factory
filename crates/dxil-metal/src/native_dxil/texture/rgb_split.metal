// For an authenticated R11G11B10_FLOAT plane or cube, each channel
// is a multiple of 2^-20 with at most seven significant bits. Ordinary
// weights are <= 65536. Corner weights are even (3ab + xy with a, b
// equal to x, y modulo 2) and never exceed 196608. Thus each product
// fits 24 significant bits, including at corners and on subnormals.
struct PFRgbSplit {
    uint4 whole, largest;
    float4 fraction;
};

inline void pf_packed_add(thread PFRgbSplit& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel) & 0x7fffffffu;
    sum.largest = max(sum.largest, bits);
    // Bound special encodings before the cast. Restore them separately.
    float4 finite_texel = as_type<float4>(min(bits, 0x477e0000u));
    float4 q = finite_texel * (float(weight) * 0x1p-2f);
    sum.whole += uint4(q);
    sum.fraction += fract(q);
}

// Sum of whole parts <= 65024 * 196608 / 4 < 2^32. At most
// four fractions, each an exact multiple of 2^-22, sum to < 4.
// Recombine in original 2^-36 units, including the carry from
// the fractions. Use the same sticky bit and corner division.
inline PFRgbSum<36> pf_rgb_merge(PFRgbSplit sum) {
    uint4 f = uint4(sum.fraction * 0x1p22f);
    uint4 lo = (sum.whole << 22u) + f;
    uint4 hi = (sum.whole + (f >> 22u)) >> 10u;
    return {lo, hi, sum.largest};
}

inline float4 pf_packed_result(PFRgbSplit sum) {
    return pf_packed_result(pf_rgb_merge(sum));
}

inline float4 pf_packed_thirds(PFRgbSplit sum) {
    return pf_packed_thirds(pf_rgb_merge(sum));
}
