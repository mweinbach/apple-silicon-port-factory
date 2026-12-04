// dxc -T lib_6_6 -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo native_texture.dxil native_texture.hlsl
// Repeat with lib_6_5 for native_texture_65.dxil. The two profiles encode
// resource arrays differently. Every lane reads the UAV written before trace.
Texture2D<float> first : register(t0);
Texture2D<float> layers[3] : register(t1);
SamplerState pointSampler : register(s0);
RaytracingAccelerationStructure scene : register(t4);
RWTexture2D<float> target : register(u0);
cbuffer Settings : register(b0) { uint shift; }
struct Payload { float value; };

[shader("raygeneration")]
void Launch() {
    uint2 xy = DispatchRaysIndex().xy;
    uint i = (xy.x + xy.y + shift) % 3u;
    target[xy] = first.Load(int3(xy, 0)) + layers[NonUniformResourceIndex(i)].Load(int3(xy, 0));
    RayDesc ray;
    ray.Origin = float3((xy.x & 1u) ? -2.0 : 0.125, 0.25, -1.0);
    ray.Direction = float3(0, 0, 1);
    ray.TMin = 0.0;
    ray.TMax = 4.0;
    Payload p;
    p.value = -777.0;
    TraceRay(scene, 0, 1, 0, 0, 0, ray, p);
    target[xy] = p.value;
}

[shader("closesthit")]
void Hit(inout Payload p, in BuiltInTriangleIntersectionAttributes a) {
    uint2 xy = DispatchRaysIndex().xy;
    float2 step = 1.0 / float2(DispatchRaysDimensions().xy);
    float2 uv = (float2(xy) + 0.5) * step;
    float sampled = layers[1].SampleGrad(pointSampler, uv, float2(step.x, 0), float2(0, step.y));
    p.value = target[xy] + sampled + 16 * RayTCurrent();
}

[shader("miss")]
void Miss(inout Payload p) {
    uint2 xy = DispatchRaysIndex().xy;
    p.value = target[xy] + layers[2].Load(int3(xy, 0)) - 8;
}
