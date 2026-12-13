#include <metal_stdlib>
using namespace metal;
#include "control.metal"
#include "compact_ftou.metal"

// Keep stages independent. A rearranged minimum can agree in a larger
// expression but yield a different value when it is observed alone.
static __attribute__((noinline)) float original(float x) {
    return pf_min(1.0f, pf_max(0.0f, x));
}
static __attribute__((noinline)) float ordered(float x) {
    return select(0.0f, min(1.0f, x), x > 0.0f);
}
static __attribute__((noinline)) float numeric(float x) {
    return metal::fmin(1.0f, metal::fmax(0.0f, x));
}
static __attribute__((noinline)) float integer_cap(float x) {
    return as_type<float>(min(as_type<uint>(metal::fmax(0.0f, x)), 0x3f800000u));
}
static __attribute__((noinline)) float lower(float x) {
    return metal::fmax(0.0f, x);
}
static __attribute__((noinline)) float upper(float x) {
    return metal::fmin(1.0f, x);
}

// Independent of floating-point casts and clamps. Every shift remains
// valid even when the compiler evaluates the inactive side of a choice.
static __attribute__((noinline)) uint decode(uint u) {
    uint e = u >> 23, frac = (u & 0x7fffffu) | 0x800000u;
    if (u > 0x7f800000u || e < 127u) return 0u;
    if (e >= 159u) return ~0u;
    return e >= 150u ? (frac << ((e - 150u) & 31u)) : (frac >> ((150u - e) & 31u));
}

// These two declarations mirror the emitted source. run.sh checks
// them against the Rust emitter before compiling the probe.
static __attribute__((noinline)) float original_level(float last, float lod) {
    float l = min(last, pf_max(0.0f, pf_min(last, lod)));
    return l;
}
static __attribute__((noinline)) float short_level(float last, float lod) {
    float l = metal::fmax(0.0f, metal::fmin(last, lod));
    return l;
}

inline uint3 taps(float l) {
    float base = floor(l);
    return uint3(as_type<uint>(base), l == base, l == base ? 0u : as_type<uint>(l - base));
}

// Check both the selected mip levels and the blend weight. Reproduce
// the M3's input flush in integer arithmetic, including negative zero.
static __attribute__((noinline)) bool wrong_level(float x, uint pos, bool nan, float last) {
    uint hi = as_type<uint>(last);
    uint ref = nan ? hi : min(pos < 0x00800000u ? 0u : pos, hi);
    uint3 expected = taps(as_type<float>(ref));
    bool2 changed(any(taps(original_level(last, x)) != expected),
                  any(taps(short_level(last, x)) != expected));
    return any(changed);
}

// Compare values that may flow to a numeric sink. Integer ordering
// checks the two arithmetic results without reusing any FP comparison.
inline uint numeric_key(uint u) {
    if ((u & 0x7fffffffu) > 0x7f800000u) return ~0u;
    if ((u & 0x7fffffffu) == 0u) return 0x80000000u;
    return u & 0x80000000u ? ~u : u ^ 0x80000000u;
}

inline uint2 extrema_key(float2 v) {
    return uint2(numeric_key(as_type<uint>(v.x)), numeric_key(as_type<uint>(v.y)));
}

static __attribute__((noinline)) float2 ordered_extrema(float a, float b) {
    return float2(pf_min(a, b), pf_max(a, b));
}

static __attribute__((noinline)) float2 native_extrema(float a, float b) {
    return float2(metal::fmin(a, b), metal::fmax(a, b));
}

// Propagate through operations allowed by the pass. Observe a comparison,
// an ordered saturate and a normal lower bound as raw output bits.
static __attribute__((noinline)) uint3 consumers(float2 v) {
    float p = precise::sqrt(v.x * v.x + v.y * v.y);
    float delta = v.y - v.x;
    float sat = select(0.0f, min(1.0f, delta), delta > 0.0f);
    return uint3(v.x < v.y, as_type<uint>(sat), as_type<uint>(pf_max(0x1p-24f, p)));
}

static __attribute__((noinline)) uint2 roots(float x) {
    float selected = x > 0.0f ? x : 0.0f;
    float floor = abs(metal::fmax(0.0f, x));
    return as_type<uint2>(float2(precise::sqrt(selected), precise::sqrt(floor)));
}

// DXIL Frc for a finite input with source denormals flushed. Decode
// the binary point using only integers, independently of Metal fract.
static uint fraction_word(uint bits) {
    uint mag = bits & 0x7fffffffu;
    uint field = mag >> 23u;
    bool negative = (bits >> 31u) != 0u;
    if (field == 0u || field >= 150u) return 0u;
    uint significand = (mag & 0x7fffffu) | 0x800000u;
    if (field < 126u) {
        if (!negative) return mag;
        // 1 - |x| in [0.5, 1). Round the distance from one to the
        // nearest multiple of 2^-24, breaking ties to even. For |x|
        // below 2^-24 even a tie at one must stay strictly below it.
        if (field <= 102u) return 0x3f7fffffu;
        uint shift = 126u - field;
        uint offset = (1u << (shift - 1u)) - 1u + ((significand >> shift) & 1u);
        return 0x3f800000u - ((significand + offset) >> shift);
    }
    // Retain the fractional bits. At most 24 bits survive, so both
    // the fraction and its complement can be normalized exactly.
    uint shift = 150u - field;
    uint unit = 1u << shift;
    uint value = significand & (unit - 1u);
    if (value == 0u) return 0u;
    if (negative) value = unit - value;
    uint top = 31u - clz(value);
    return ((127u + top - shift) << 23u) | ((value << (23u - top)) & 0x7fffffu);
}

// Keep the guarded DXIL expressions and the proposed replacements
// separate so the optimizer cannot specialize one for a consumer.
static __attribute__((noinline)) float floor_step(float x) {
    // Subtraction can round up to one on small negative inputs.
    float d = x - floor(x);
    return select(d, 0x1.fffffep-1f, d == 1.0f);
}
static __attribute__((noinline)) float integer_step(float x) {
    float d = x - floor(x);
    return as_type<float>(as_type<uint>(d) - uint(d == 1.0f));
}
static __attribute__((noinline)) float bounded_fraction(float x) {
    // At and beyond 2^23 every binary32 value is integral. Clamp to
    // finite endpoints before fract. The difference restores the NaN
    // from the checked path for infinities and unordered inputs.
    float safe = metal::fmax(-0x1p23f, metal::fmin(0x1p23f, x));
    return fract(safe) + (x - x);
}
static __attribute__((noinline)) float predicated_fraction(float x) {
    return pf_fract(x);
}
static __attribute__((noinline)) float checked_fraction(float x) {
    return isfinite(x) ? fract(x) : (x - x);
}

struct Row {
    uint4 origin, stats, clamps, limits, sample, composed, observed, slopes;
    uint4 casts, converted, levels, root_checks, extrema, fractions, repaired, raw_diff;
};

kernel void check_words(constant uint& start [[buffer(0)]],
                        device Row* out [[buffer(1)]],
                        uint tid [[thread_position_in_grid]],
                        uint lane [[thread_index_in_simdgroup]],
                        uint width [[threads_per_simdgroup]]) {
    uint4 stats = 0u, clamps = 0u, limits = 0u;
    uint first = start + tid * 128u;
    uint4 sample = 0u, composed = 0u;
    uint4 observed = 0u, slopes = 0u;
    uint checksum = 0u;
    uint4 casts = 0u, converted = 0u, levels = 0u;
    uint4 root_checks = 0u, extrema = 0u, fractions = 0u;
    uint4 repaired = 0u, raw_diff = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0; j < 128u; ++j) {
        uint bits = first + j;
        float x = as_type<float>(bits);
        uint mag = bits & 0x7fffffffu;
        bool nan = mag > 0x7f800000u;
        uint pos = (bits < 0x80000000u && !nan) ? mag : 0u;
        uint neg = (bits >= 0x80000000u && !nan) ? mag : 0u;
        uint ieee = min(0x3f800000u, pos);
        uint ftz = pos < 0x00800000u ? 0u : ieee;
        uint a = as_type<uint>(original(x));
        uint b = as_type<uint>(ordered(x));
        uint c = as_type<uint>(numeric(x));
        uint d = as_type<uint>(lower(x));
        uint e = as_type<uint>(integer_cap(x));
        // Exercise the whole falling ramp in one optimization unit. Integer
        // numerators in (1/2, 1) give an exact complement in units of 2^-23.
        float y = (x - 0.5f) * 2.0f;
        float inner = as_type<float>(min(as_type<uint>(metal::fmax(0.0f, y)), 0x3f800000u));
        uint ramp = min(as_type<uint>(metal::fmax(0.0f, 1.0f - inner)), 0x3f800000u);
        uint expected_ramp = pos <= 0x3f000000u ? 0x3f800000u :
            pos >= 0x3f800000u ? 0u : as_type<uint>(float(0x3f800000u - pos) * 0x1p-23f);
        composed += uint4(e != a, ramp != expected_ramp, nan && ramp != 0x3f800000u,
                          0x3f000000u < pos && pos < 0x3f800000u);
        uint reverse = as_type<uint>(lower(upper(x)));
        if (j == 0u) sample = uint4(a, b, c, d);
        // The upper-only proof excludes values > 1. It admits NaNs on
        // the false branch of the original ordered comparison.
        clamps += uint4(a != ftz, b != a, c != a, (pos <= 0x3f800000u) && d != a);
        uint4 actual = as_type<uint4>(float4(
            metal::fmax(x, as_type<float>(0x38d1b717u)),
            metal::fmax(as_type<float>(0x00800000u), x),
            metal::fmin(x, as_type<float>(0xbe800000u)),
            metal::fmin(as_type<float>(0x80800000u), x)));
        uint4 expected = uint4(max(0x38d1b717u, pos), max(0x00800000u, pos),
                               0x80000000u | max(0x3e800000u, neg),
                               0x80000000u | max(0x00800000u, neg));
        limits += uint4(actual != expected);
        stats += uint4(nan, reverse != a, reverse != (nan ? 0x3f800000u : ftz), a != ieee);
        // A mip expression can expose its integer and fractional parts
        // separately. Also count raw differences that make the transform
        // ineligible for a float export or a bitcast.
        uint choice = (bits ^ (bits >> 16u)) & 31u;
        float cap = float(choice == 31u ? 32768u : choice);
        float old = pf_min(pf_max(x, 0.0f), cap);
        float value = metal::fmin(metal::fmax(x, 0.0f), cap);
        uint ref = min(pos < 0x00800000u ? 0u : pos, as_type<uint>(cap));
        observed += uint4(as_type<uint>(value) != ref, uint(old) != uint(value),
                          as_type<uint>(fract(old)) != as_type<uint>(fract(value)),
                          as_type<uint>(old) != as_type<uint>(value));

        // Exercise the whole expression. The two lengths can tie, be
        // nonfinite or disagree on which operand is NaN.
        float z = as_type<float>((bits & 7u) == 0u ? 0x7fc00001u : bits * 0x9e3779b9u);
        float2 left = float2(x, -x), right = float2(z, 0.0f);
        float p = (left.x * left.x) + (left.y * left.y);
        float q = (right.x * right.x) + (right.y * right.y);
        float before = precise::log2(precise::sqrt(pf_max(p, q)) * 0.5f);
        float after = precise::log2(precise::sqrt(metal::fmax(p, q)) * 0.5f);
        float u = pf_min(pf_max(before, 0.0f), cap);
        float v = metal::fmin(metal::fmax(after, 0.0f), cap);
        slopes += uint4(uint(u) != uint(v), as_type<uint>(fract(u)) != as_type<uint>(fract(v)),
                        isnan(p) && isnan(q), isnan(p) != isnan(q));
        uint want = decode(bits);
        uint checked = checked_ftou(x), predicated = predicated_ftou(x), capped = pf_ftou(x);
        // Omitting the final mask is safe to execute but wrong on overflow.
        uint clamped = uint(as_type<float>(min(0x4f7fffffu, pos)));
        casts += uint4(want != checked, want != predicated, want != capped, want != clamped);
        if (j == 0u) converted = uint4(want, checked, predicated, capped);
        float last = float(1u + choice % 15u);
        levels += uint4(wrong_level(x, pos, nan, 0.0f), wrong_level(x, pos, nan, last),
                        wrong_level(x, pos, nan, 15.0f),
                        any(taps(original_level(last, x)) != taps(min(last, lower(x)))));
        // Exercise every binary32 word as a root argument. Separately
        // model the ordered floor with the device's input flush in bits.
        uint2 r = roots(x);
        uint in_bits = pos < 0x00800000u ? 0u : pos;
        uint want_root = as_type<uint>(precise::sqrt(as_type<float>(in_bits)));
        uint wrong_root = as_type<uint>(precise::sqrt(abs(x)));
        root_checks += uint4(r.x != want_root, r.y != want_root, r.x != r.y, wrong_root != want_root);

        // These are paired samples, not the Cartesian product of two
        // binary32 inputs. Include opposite zeros and two distinct NaNs.
        uint lhs = bits, rhs = bits * 0x9e3779b9u;
        if ((j & 7u) == 0u) {
            lhs = bits & 0x80000000u;
            rhs = lhs ^ 0x80000000u;
        } else if ((j & 7u) == 1u) {
            lhs = 0x7fc00000u | (bits & 0x003fffffu);
            rhs = 0xffc00000u | (rhs & 0x003fffffu);
        }
        float fa = as_type<float>(lhs) * 1.125f;
        float fb = as_type<float>(rhs) * 0.75f;
        uint2 keys = extrema_key(float2(fa, fb));
        uint2 extremes = keys.x == ~0u ? keys.yy : keys.y == ~0u ? keys.xx :
            uint2(min(keys.x, keys.y), max(keys.x, keys.y));
        float2 old_pair = ordered_extrema(fa, fb);
        float2 new_pair = native_extrema(fa, fb);
        extrema += uint4(any(extrema_key(old_pair) != extremes), any(extrema_key(new_pair) != extremes),
                         any(consumers(old_pair) != consumers(new_pair)),
                         any(as_type<uint2>(old_pair) != as_type<uint2>(new_pair)));
        // A comparison with one is constant only on the finite path.
        bool finite = mag < 0x7f800000u;
        float f = checked_fraction(x);
        bool negative_normal = (bits >> 31u) && mag >= 0x00800000u && finite;
        fractions += uint4(finite && as_type<uint>(f) != fraction_word(bits),
                           (f < 1.0f) != finite || (1.0f > f) != finite,
                           !finite && isnan(f),
                           negative_normal && (x - floor(x) == 1.0f));
        float4 attempts(floor_step(x), integer_step(x), bounded_fraction(x), predicated_fraction(x));
        uint4 words = as_type<uint4>(attempts);
        repaired += uint4(finite ? words != uint4(fraction_word(bits)) : !isnan(attempts));
        raw_diff += uint4(words != uint4(as_type<uint>(f)));
        checksum += bits;
    }
    uint n = simd_sum(128u), total = simd_sum(checksum);
    stats = simd_sum(stats);
    clamps = simd_sum(clamps);
    limits = simd_sum(limits);
    composed = simd_sum(composed);
    observed = simd_sum(observed);
    slopes = simd_sum(slopes);
    casts = simd_sum(casts);
    levels = simd_sum(levels);
    root_checks = simd_sum(root_checks);
    extrema = simd_sum(extrema);
    fractions = simd_sum(fractions);
    repaired = simd_sum(repaired);
    raw_diff = simd_sum(raw_diff);
    if (lane == 0u) {
        out[tid / width] = {uint4(first, n, total, width), stats, clamps, limits, sample,
                            composed, observed, slopes, casts, converted, levels, root_checks, extrema, fractions, repaired, raw_diff};
    }
}
