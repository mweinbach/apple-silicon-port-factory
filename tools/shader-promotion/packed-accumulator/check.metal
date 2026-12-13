#include <metal_stdlib>
using namespace metal;

namespace original {
#include "rgb.metal"
}

namespace folded {
#define PF_RGB_FOLD
#include "rgb.metal"
#undef PF_RGB_FOLD
}

struct Input {
    uint4 lo, hi, largest;
};

struct Output {
    uint4 plane, volume, corner;
    uint4 folded_plane, folded_volume, folded_corner;
    uint4 truncated_plane, truncated_corner;
};

kernel void verify_sums(device const Input *in [[buffer(0)]],
                        device Output *out [[buffer(1)]],
                        uint tid [[thread_position_in_grid]]) {
    Input v = in[tid];
    original::PFRgbSum<36> a = {v.lo, v.hi, v.largest};
    original::PFRgbSum<44> b = {v.lo, v.hi, v.largest};
    folded::PFRgbSum<36> unmodified = {v.lo, v.hi, v.largest};
    folded::PFRgbSum<44> d = {v.lo, v.hi, v.largest};

    // Negative controls discard every bit below the leading 32. Some
    // sums just above a rounding midpoint will now appear to be ties.
    uint4 drop = 32u - clz(v.hi);
    auto truncated = unmodified;
    truncated.lo = (v.lo >> drop) << drop;
    out[tid] = {
        as_type<uint4>(original::pf_packed_result(a)),
        as_type<uint4>(original::pf_packed_result(b)),
        as_type<uint4>(original::pf_packed_thirds(a)),
        as_type<uint4>(folded::pf_packed_result(unmodified)),
        as_type<uint4>(folded::pf_packed_result(d)),
        as_type<uint4>(folded::pf_packed_thirds(unmodified)),
        as_type<uint4>(folded::pf_packed_result(truncated)),
        as_type<uint4>(folded::pf_packed_thirds(truncated)),
    };
}
