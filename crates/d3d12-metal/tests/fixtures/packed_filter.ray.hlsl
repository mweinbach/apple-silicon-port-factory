// dxc -T lib_6_6 -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_filter.ray.dxil packed_filter.ray.hlsl
Texture2D<float4> first : register(t0);
Texture2D<float4> second : register(t1);
RaytracingAccelerationStructure scene : register(t2);
SamplerState interpolate : register(s0);
SamplerState nearest : register(s1);
RWTexture2D<float> target : register(u0);
struct Payload { float value; };

[shader("raygeneration")]
void Launch() {
    uint2 xy = DispatchRaysIndex().xy;
    RayDesc ray;
    ray.Origin = float3(xy.x ? -2.0 : 0.125, 0.25, -1);
    ray.Direction = float3(0, 0, 1);
    ray.TMin = 0;
    ray.TMax = 4;
    Payload p;
    p.value = first.SampleLevel(interpolate, 0.5, 0).x;
    TraceRay(scene, 0, 1, 0, 0, 0, ray, p);
    target[xy] = p.value;
}

[shader("closesthit")]
void Hit(inout Payload p, in BuiltInTriangleIntersectionAttributes a) {
    p.value += second.SampleLevel(nearest, 0.5, 0).x;
}

[shader("miss")]
void Miss(inout Payload p) {
    p.value += second.SampleLevel(interpolate, 0.5, 0).x;
}
