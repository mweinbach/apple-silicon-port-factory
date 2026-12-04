// Build from this directory with
// dxc -T lib_6_3 -Qstrip_debug -Fo procedural.lib.dxil procedural.hlsl
// The test signs the container before use. Both variants keep the same VFT
// slot, intersection entry, roots and dispatch. Only the any-hit import changes.

RaytracingAccelerationStructure Scene : register(t0);
RWStructuredBuffer<uint> Output : register(u0);
cbuffer Local : register(b0, space1) { uint tag; };

struct Payload { uint value; };
struct Attributes { uint value; };

[shader("raygeneration")]
void Shoot() {
    RayDesc ray;
    ray.Origin = float3(0.5, 0.5, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 4.0;
    Payload p = {0};
    TraceRay(Scene, 0, 255, 0, 1, 0, ray, p);
    Output[0] = p.value;
}

[shader("miss")]
void Miss(inout Payload p) { p.value = 0xdeadbeef; }

[shader("intersection")]
void Intersect() {
    Attributes a = {17};
    ReportHit(1.5, 0x41, a);
}

[shader("anyhit")]
void Accept(inout Payload p, Attributes a) {
    p.value = 0x1100;
}

[shader("anyhit")]
void Reject(inout Payload p, Attributes a) {
    IgnoreHit();
}

[shader("closesthit")]
void Shade(inout Payload p, Attributes a) {
    p.value |= tag | (a.value << 16) | HitKind();
}
