#include <metal_stdlib>
using namespace metal;

// Include the original DXIL comparison helpers from the checkout under test.
#include "control.metal"

kernel void probe(device uint4* outputs [[buffer(0)]],
                  constant uint& first [[buffer(1)]],
                  uint id [[thread_position_in_grid]]) {
    uint bits = id + first;
    float x = as_type<float>(bits);
    float control = pf_min(1.0f, pf_max(0.0f, x));
    float candidate = metal::precise::saturate(x);
    float repeated = pf_min(1.0f, pf_max(0.0f, candidate));
    outputs[id] = uint4(bits, as_type<uint>(control), as_type<uint>(candidate),
                        as_type<uint>(repeated));
}
