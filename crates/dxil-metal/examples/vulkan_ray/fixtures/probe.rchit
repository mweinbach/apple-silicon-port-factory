#version 460
#extension GL_EXT_ray_tracing : require
layout(location=0) rayPayloadInEXT uvec4 value;
hitAttributeEXT vec2 attr;
void main() {
    value.x += gl_HitKindEXT;
    value.z = uint(attr.x * 16) + uint(attr.y * 32);
    value.w = uint(gl_HitTEXT * 8) + uint(gl_InstanceCustomIndexEXT)
        + 64u * (uint(gl_InstanceID) + 4u * uint(gl_GeometryIndexEXT));
}
