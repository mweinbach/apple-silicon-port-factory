// Vertex inputs for testing individual fragment stages. Adjacent rectangles
// change the flat selector on a derivative-quad boundary. UV is constant.
#include <metal_stdlib>
using namespace metal;

struct Control { uint first, last, split; float u; };
static float4 position_for(uint v, bool split) {
    const float2 corners[] = {{0,0},{1,0},{0,1},{0,1},{1,0},{1,1}};
    float2 p = corners[v % 6];
    if (split) p.x = (p.x + float(v / 6)) * 0.5f;
    return float4(p * 2.0f - 1.0f, 0.5f, 1.0f);
}

struct UV {
    float4 p [[position]];
    float2 uv [[user(loc0)]];
};
vertex UV uv_only(uint v [[vertex_id]], constant Control& c [[buffer(6)]]) {
    return {position_for(v, c.split), float2(c.u, 0.25f)};
}

struct Signed {
    float4 p [[position]];
    float2 uv [[user(loc0)]];
    int index [[user(loc1), flat]];
};
vertex Signed signed_index(uint v [[vertex_id]], constant Control& c [[buffer(6)]]) {
    return {position_for(v, c.split), float2(c.u, 0.25f), int(v < 6 ? c.first : c.last)};
}

struct Unsigned {
    float4 p [[position]];
    float2 uv [[user(loc0)]];
    uint index [[user(loc1), flat]];
};
vertex Unsigned unsigned_index(uint v [[vertex_id]], constant Control& c [[buffer(6)]]) {
    return {position_for(v, c.split), float2(c.u, 0.25f), v < 6 ? c.first : c.last};
}

struct Shifted {
    float4 p [[position]];
    float2 uv [[user(loc1)]];
    uint index [[user(loc2), flat]];
};
vertex Shifted shifted_index(uint v [[vertex_id]], constant Control& c [[buffer(6)]]) {
    return {position_for(v, false), float2(c.u, 0.25f), c.first};
}

struct Lighting {
    float4 p [[position]];
    float3 normal [[user(loc0)]];
    float2 uv [[user(loc1)]];
    float3 view [[user(loc2)]];
    float3 light [[user(loc3)]];
    float4 base [[user(loc4), flat]];
    float metallic [[user(loc5), flat]];
    float roughness [[user(loc6), flat]];
    uint color_index [[user(loc7), flat]];
    uint normal_index [[user(loc8), flat]];
    uint surface_index [[user(loc9), flat]];
};
vertex Lighting lighting(uint v [[vertex_id]], constant Control& c [[buffer(6)]]) {
    return {position_for(v, false), float3(0,0,1), float2(c.u,0.25f),
            float3(1,0,0), float3(0,0,1), float4(1), 0.0f, 0.5f,
            c.first, ~0u, ~0u};
}
