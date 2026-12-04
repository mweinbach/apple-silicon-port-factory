#ifndef PF_ACCELERATION_STRUCTURE_MSL
#define PF_ACCELERATION_STRUCTURE_MSL
#include <metal_stdlib>
#include <metal_raytracing>

// Matches the 64-byte header written by d3d12-metal::rt::accel and rt::kernels.
struct PFAccelerationStructure {
    metal::raytracing::instance_acceleration_structure scene;
    const device uint* contributions;
    ulong padding[6];
};
static_assert(sizeof(PFAccelerationStructure) == 64 &&
              __builtin_offsetof(PFAccelerationStructure, contributions) == 8,
              "TLAS header ABI");
#endif
