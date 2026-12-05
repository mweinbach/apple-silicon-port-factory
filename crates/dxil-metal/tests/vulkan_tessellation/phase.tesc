#version 450
// Four assembled input points, three output invocations, two phase boundaries.
layout(vertices=3) out;
layout(constant_id=9) const float gain = 0.5;
layout(location=2) in vec4 levels[];
layout(location=3) out float weight[];
layout(location=6) patch out float total;

void main() {
    weight[gl_InvocationID] = gain * float(gl_InvocationID + 1);
    barrier();
    if (gl_InvocationID == 0) {
        total = weight[1] + weight[2] + float(gl_PatchVerticesIn);
        for (int i=0; i<4; ++i) gl_TessLevelOuter[i] = levels[0][i];
        for (int i=0; i<2; ++i) gl_TessLevelInner[i] = levels[1][i];
    }
    barrier();
    vec4 p = gl_in[gl_InvocationID].gl_Position;
    p.z = total / 32.0;
    gl_out[gl_InvocationID].gl_Position = p;
}
