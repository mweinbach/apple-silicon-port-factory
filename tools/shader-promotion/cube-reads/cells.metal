#include <metal_stdlib>
using namespace metal;

#define PF_PLANE_WORDS
#define PF_RGB_WORDS
#include "accumulator.metal"
#include "rgb.metal"
#include "rgb_split.metal"
#include "cube.metal"

#define PF_CUBE_WEIGHTS
#define PF_SHARED_CUBE_TAPS
#define PF_CUBE_UNIT
#define PF_CUBE_CELLS
namespace point_cells {
#include "cube_centers.metal"
}
#define PF_CUBE_ROW_READS
namespace paired_cells {
#include "cube_centers.metal"
}
namespace fault_cells {
#include "fault.metal"
}
#define PF_CUBE_RUN6
namespace unit_cells {
#include "cube_centers.metal"
}

struct CellOutput { uint4 scalar, paired, unit, fault, echo; };

kernel void cube_cells(texturecube<float> tex [[texture(0)]],
                       device const uint4* requests [[buffer(0)]],
                       device CellOutput* results [[buffer(1)]],
                       uint group [[threadgroup_position_in_grid]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint width [[threads_per_simdgroup]]) {
    // The host checks for one 32-lane SIMD group per threadgroup.
    uint i = group * 32u + lane;
    uint4 q = requests[i];
    if (q.z >= 6u) {
        results[i] = CellOutput{q, q, q, q, q};
        return;
    }
    uint side = tex.get_width(q.w);
    float2 uv = float2(q.xy) / float(128u * side) - 1.0f;
    bool centers = point_cells::pf_center_supported(26ul << 32, true, side);
    auto a = point_cells::pf_center_filter<PFRgbSplit>(tex, q.w, q.z, uv, int(side), true, centers, true, lane, width);
    auto b = paired_cells::pf_center_filter<PFRgbSplit>(tex, q.w, q.z, uv, int(side), true, centers, true, lane, width);
    auto c = unit_cells::pf_center_filter<PFRgbSplit>(tex, q.w, q.z, uv, int(side), true, centers, true, lane, width);
    auto d = fault_cells::pf_center_filter<PFRgbSplit>(tex, q.w, q.z, uv, int(side), true, centers, true, lane, width);
    results[i] = CellOutput{as_type<uint4>(a), as_type<uint4>(b), as_type<uint4>(c), as_type<uint4>(d), q};
}
