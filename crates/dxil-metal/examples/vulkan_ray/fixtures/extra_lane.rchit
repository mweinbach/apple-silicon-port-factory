#version 460
#extension GL_EXT_ray_tracing : require
layout(location=0) rayPayloadInEXT uvec4 value;
hitAttributeEXT vec3 attr;
void main() { value.z = floatBitsToUint(attr.z); }
