#version 450
#ifdef QUAD
layout(quads, equal_spacing, cw) in;
#else
layout(triangles, equal_spacing, ccw) in;
#endif
layout(location=3) in float weight[];
layout(location=6) patch in float total;
layout(location=0) out vec4 probe;

void main() {
    vec2 uv = gl_TessCoord.xy;
    // Affine in both domains. The nonlinear varying makes subdivision visible.
    gl_Position = gl_in[2].gl_Position
        + uv.x * (gl_in[0].gl_Position - gl_in[2].gl_Position)
        + uv.y * (gl_in[1].gl_Position - gl_in[2].gl_Position);
    probe = vec4(uv * uv,
                 total + weight[2] + float(gl_PatchVerticesIn + gl_PrimitiveID),
                 gl_TessLevelOuter[0] + gl_TessLevelInner[0] + gl_TessCoord.z);
}
