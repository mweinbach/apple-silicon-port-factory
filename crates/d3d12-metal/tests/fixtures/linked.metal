// Handwritten ABI control for linked.hlsl. Used only in a private test cache.
#include <metal_stdlib>
using namespace metal;

struct Input {
    float2 position [[attribute(11)]];
    float4 color [[attribute(14)]];
    float2 offset [[attribute(30)]];
};

struct Varyings {
    float4 position [[position]];
    float4 color [[user(pf_color_1)]];
    uint instance [[user(pf_instance_id_0)]];
};

vertex Varyings linked_vs(Input v [[stage_in]], constant float4& tint [[buffer(2)]],
                          uint vertexID [[vertex_id]], uint baseVertex [[base_vertex]],
                          uint instanceID [[instance_id]], uint baseInstance [[base_instance]]) {
    return {float4(v.position + v.offset, 0.25f, 1.0f),
            float4(v.color.r * tint.x, v.color.g, float(vertexID - baseVertex) * 0.25f, v.color.a),
            instanceID - baseInstance};
}

struct FragmentInput {
    float4 color [[user(pf_color_1)]];
    uint instance [[user(pf_instance_id_0), flat]];
};

fragment float4 linked_ps(FragmentInput v [[stage_in]], constant float4& tint [[buffer(2)]]) {
    return float4(v.color.r, v.color.g * tint.y, v.color.b * tint.z, (1u + v.instance) * tint.w);
}
