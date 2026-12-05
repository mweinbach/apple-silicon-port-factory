#version 460
#extension GL_EXT_ray_tracing : require
layout(location=0) rayPayloadInEXT uvec4 value;
void main() {
    value.x += 100;
    value.z = uint(gl_RayTmaxEXT * 10);
}
