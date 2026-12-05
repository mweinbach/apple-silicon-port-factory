// DXIL scalar doubles travel as IEEE binary64 bits. Keep the product's
// binary64 rounding separate from any subsequent conversion to binary32.
// The D3D double rules require gradual underflow, including on input.

// Normalize a positive finite nonzero magnitude. Return its significand
// with the leading one at bit 63 and the unbiased exponent of that bit.
inline ulong pf_normalize_fp(ulong bits, int fraction, int bias, thread int& exponent) {
    int field = int(bits >> fraction);
    ulong leading = 1ul << fraction;
    ulong sig = (bits & (leading - 1ul)) | (field ? leading : 0ul);
    int shift = int(clz(sig));
    exponent = max(field, 1) - bias + (63 - shift - fraction);
    return sig << shift;
}

// The discarded bits may have been jammed into bit zero. Both destination
// widths discard at least eleven bits, so this preserves every tie decision.
inline ulong pf_round_even(ulong sig, int shift) {
    if (shift > 64) return 0ul;
    if (shift == 64) return ulong(sig > (1ul << 63));
    ulong kept = sig >> shift;
    ulong halfway = 1ul << (shift - 1);
    ulong tail = sig & ((1ul << shift) - 1ul);
    return kept + ulong(tail > halfway || (tail == halfway && (kept & 1ul) != 0ul));
}

inline ulong pf_pack_fp(ulong sig, int exponent, int fraction, int bias) {
    int field = exponent + bias;
    int infinity = 2 * bias + 1;
    if (field >= infinity) return ulong(infinity) << fraction;
    // Round once at the final place, even for a subnormal. Adding the
    // leading one to field-1 also handles carries into normal or infinity.
    int shift = 63 - fraction + max(1 - field, 0);
    return (ulong(max(field - 1, 0)) << fraction) + pf_round_even(sig, shift);
}

inline ulong pf_dmul(ulong a, ulong b) {
    constexpr ulong signBit = 1ul << 63, inf = 0x7ff0000000000000ul, quiet = 1ul << 51;
    ulong sign = (a ^ b) & signBit;
    ulong x = a & ~signBit, y = b & ~signBit;
    if (x > inf) return a | quiet;
    if (y > inf) return b | quiet;
    if (x == inf || y == inf) return (x == 0 || y == 0) ? (inf | quiet) : (sign | inf);
    if (x == 0 || y == 0) return sign;

    int ex, ey;
    x = pf_normalize_fp(x, 52, 1023, ex);
    y = pf_normalize_fp(y, 52, 1023, ey);
    ulong hi = mulhi(x, y), lo = x * y;
    // The full product leads at bit 126 or 127. Only the high word and
    // whether any lower bit is nonzero can affect the rounded result.
    int carry = int(hi >> 63);
    ulong sig = (hi << (1 - carry)) | ulong(lo != 0);
    return sign | pf_pack_fp(sig, ex + ey + carry, 52, 1023);
}

inline float pf_dtof(ulong a) {
    constexpr ulong inf = 0x7ff0000000000000ul;
    uint sign = uint(a >> 32) & 0x80000000u;
    ulong x = a & ~(1ul << 63);
    if (x == 0) return as_type<float>(sign);
    if (x >= inf) {
        uint payload = x == inf ? 0u : (0x00400000u | uint((x - inf) >> 29));
        return as_type<float>(sign | 0x7f800000u | payload);
    }
    int e;
    ulong sig = pf_normalize_fp(x, 52, 1023, e);
    return as_type<float>(sign | uint(pf_pack_fp(sig, e, 23, 127)));
}

inline ulong pf_ftod(float value) {
    uint a = as_type<uint>(value);
    ulong sign = ulong(a >> 31) << 63;
    uint x = a & 0x7fffffffu;
    if (x == 0) return sign;
    if (x >= 0x7f800000u) {
        ulong payload = x == 0x7f800000u ? 0ul : (ulong(x & 0x007fffffu) << 29) | (1ul << 51);
        return sign | 0x7ff0000000000000ul | payload;
    }
    int e;
    ulong sig = pf_normalize_fp(x, 23, 127, e);
    return sign | ((ulong(e + 1022) << 52) + (sig >> 11));
}
