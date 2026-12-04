// Project-owned linked DXR control. Build with DXC from this directory.
// dxc -T lib_6_5 -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo native_ray.dxil native_ray.hlsl
RaytracingAccelerationStructure scene : register(t2, space1);
RWStructuredBuffer<uint4> outputWords : register(u3);
cbuffer Globals : register(b0) {
    uint flags, mask, bounce, firstRecord;
    uint multiplier, missRecord, callableRecord, mode;
};
cbuffer Local : register(b1, space2) { uint tag; };
cbuffer Extra : register(b3, space2) { uint bias; };
StructuredBuffer<uint> weights : register(t4, space2);
RWStructuredBuffer<uint> logWords : register(u5, space2);
struct Payload { uint result; uint count; float t; uint aux; };
struct Args { uint x; uint y; };
struct Attr { uint key; float value; };

[shader("raygeneration")]
void Launch() {
    uint3 i = DispatchRaysIndex(), size = DispatchRaysDimensions();
    uint lane = (i.z * size.y + i.y) * size.x + i.x;
    Payload p;
    p.result = tag + lane;
    p.count = 0;
    p.t = -1.0;
    p.aux = 0;
    RayDesc r;
    r.Origin = float3(float(i.x) + 0.25, 0.25, -1.0);
    r.Direction = float3(0.0, 0.0, 1.0);
    r.TMin = 0.25;
    r.TMax = 10.0;
    // Join whole vectors across the endpoint and stationary cases.
    if (mode == 4) {
        r.TMin = r.TMax = 2.0;
    } else if (mode == 5) {
        r.Origin.z = 1.0;
        r.Direction = 0.0;
        r.TMin = r.TMax = 0.0;
    }
    TraceRay(scene, flags, mask, firstRecord, multiplier, missRecord, r, p);
    Args a;
    a.x = p.result;
    a.y = lane;
    CallShader(callableRecord, a);
    outputWords[lane] = uint4(a.x, p.count, asuint(p.t), p.aux ^ a.y);
}

[shader("callable")]
void Add(inout Args a) {
    a.x += tag + bias;
    a.y ^= DispatchRaysIndex().z << 16;
}

[shader("callable")]
void Mix(inout Args a) {
    a.x = a.x * weights[0] + tag;
    a.y ^= DispatchRaysDimensions().y << 20;
}

[shader("callable")]
void Store(inout Args a) { logWords[a.y] = a.x; }

[shader("miss")]
void Sky(inout Payload p) {
    p.result += tag;
    p.count += 100;
    p.t = RayTCurrent();
    p.aux += asuint(WorldRayOrigin().z);
}

[shader("closesthit")]
void Triangle(inout Payload p, in BuiltInTriangleIntersectionAttributes a) {
    p.result += tag;
    p.count += 1;
    p.t = RayTCurrent();
    p.aux = (GeometryIndex() << 12) | HitKind();
    if (p.count <= bounce) {
        RayDesc r;
        r.Origin = WorldRayOrigin() + WorldRayDirection() * (p.t + 0.5);
        r.Direction = WorldRayDirection();
        r.TMin = RayTMin();
        r.TMax = 8.0;
        TraceRay(scene, 0, mask, firstRecord, multiplier, missRecord, r, p);
    }
}

[shader("intersection")]
void Bounds() {
    // The intersection is inside the box in object space. Exercise out-of-range
    // reports, nearest accepted attributes and ReportHit's Boolean result.
    float t = ObjectRayDirection().z == 0.0 ? RayTMin()
        : (0.0 - ObjectRayOrigin().z) / ObjectRayDirection().z;
    Attr a;
    a.key = 99;
    a.value = 0.0;
    if (ReportHit(RayTMin() - 0.125, 1, a)) return;
    a.key = tag + 1;
    a.value = 3.0;
    bool accepted = ReportHit(t + 0.25, 5, a);
    a.key = tag + (accepted ? 2 : 4);
    a.value = 7.0;
    ReportHit(t, 6, a);
}

[shader("anyhit")]
void Filter(inout Payload p, in Attr a) {
    p.count += 10;
    if (mode == 1 && HitKind() == 5) IgnoreHit();
    if (mode == 2) AcceptHitAndEndSearch();
    if (mode == 3 && a.value == 7.0) IgnoreHit();
}

[shader("closesthit")]
void Procedural(inout Payload p, in Attr a) {
    p.result += a.key;
    p.count += 2;
    p.t = RayTCurrent();
    p.aux = (HitKind() << 8) | uint(a.value);
    p.aux ^= (InstanceID() << 12) | (InstanceIndex() << 20) | (GeometryIndex() << 24);
    p.aux ^= uint(ObjectToWorld3x4()[2][3] - WorldToObject3x4()[0][3]) << 28;
    p.aux ^= RayFlags();
}

// A valid export with a larger callable ABI. Routing the launcher's two-word
// Args to it must fault before this store can touch the caller's next word.
[shader("callable")]
void Wide(inout Payload p) { p.aux = 0xabcdef01; }
