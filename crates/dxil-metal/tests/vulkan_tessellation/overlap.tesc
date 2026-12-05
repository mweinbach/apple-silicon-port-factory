#version 450
// Both variants are valid modules outside the cooperating-thread contract.
layout(vertices=3) out;
layout(location=0) out float weight[];

void main() {
    weight[gl_InvocationID] = float(gl_InvocationID + 1);
#ifndef SHARED_WRITERS
    // Another invocation can be writing weight[1] in the same phase.
    float level = weight[1];
#endif
    barrier();
#ifdef SHARED_WRITERS
    // Equal values are legal Vulkan writes. Direct parallel Metal stores
    // would still race, so this backend must decline the module.
    float level = 2.0;
#else
    if (gl_InvocationID == 0)
#endif
    {
        for (int i=0; i<4; ++i) gl_TessLevelOuter[i] = level;
        for (int i=0; i<2; ++i) gl_TessLevelInner[i] = level;
    }
}
