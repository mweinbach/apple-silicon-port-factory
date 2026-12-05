// Independent triangle producers for input-attachment readback tests.
#include <metal_stdlib>
using namespace metal;

float4 position(uint id) {
    float2 p = id == 0 ? float2(-1,-1) : (id == 1 ? float2(3,-1) : float2(-1,3));
    return float4(p, 0.5, 1);
}
struct Plain { float4 p [[position]]; };
struct Layered { float4 p [[position]]; uint layer [[render_target_array_index]]; };
struct UV { float4 p [[position]]; float2 uv [[user(loc0)]]; };
struct Two { float4 p [[position]]; float4 c [[user(loc0)]]; float2 uv [[user(loc1)]]; };
struct Color { float4 p [[position]]; float4 c [[user(loc0)]]; };

vertex Plain plain(uint id [[vertex_id]]) { return {position(id)}; }
vertex Layered layered(uint id [[vertex_id]], uint layer [[instance_id]]) {
    return {position(id), layer};
}
vertex UV centered(uint id [[vertex_id]]) { return {position(id), float2(0.5)}; }
vertex Two textured(uint id [[vertex_id]]) {
    float4 p = position(id);
    return {p, float4(1), p.xy * float2(0.5,-0.5) + 0.5};
}
vertex Color overlap(uint id [[vertex_id]], uint instance [[instance_id]]) {
    const float4 c[] = {float4(1,0,0,0.25), float4(0,1,0,0.5), float4(0,0,1,0.75)};
    return {position(id), c[instance]};
}

struct Depth { float d [[depth(any)]]; };
uint value(float4 p, uint layer, uint sample) {
    return 1 + uint(p.x) + 8 * uint(p.y) + 64 * sample + 256 * layer;
}
fragment float4 seed_float(float4 p [[position]], uint layer [[render_target_array_index]], uint s [[sample_id]]) {
    float n = value(p,layer,s);
    return float4(n,-n,n+1,1);
}
fragment int4 seed_int(float4 p [[position]], uint layer [[render_target_array_index]], uint s [[sample_id]]) {
    int n = int(value(p,layer,s));
    return int4(-n,n,-3*n,7);
}
fragment uint4 seed_uint(float4 p [[position]], uint layer [[render_target_array_index]], uint s [[sample_id]]) {
    uint n = value(p,layer,s);
    return uint4(n,n+1,n+2,0xf0000000u+n);
}
fragment Depth seed_depth(float4 p [[position]], uint layer [[render_target_array_index]], uint s [[sample_id]]) {
    return {float(value(p,layer,s)) / 512.0};
}

struct TexCoord { float4 p [[position]]; float2 uv [[user(loc1)]]; };
vertex TexCoord texture_only(uint id [[vertex_id]]) {
    float4 p = position(id);
    return {p, p.xy * float2(0.5,-0.5) + 0.5};
}
