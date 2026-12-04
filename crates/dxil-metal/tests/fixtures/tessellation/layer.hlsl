// A one-triangle patch with distinct IDs at each corner. Use four draw
// instances and a step rate of two to exercise array and viewport routing.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=8,b0), SRV(t0)"
struct CP {
    float4 pos : POSITION;
    uint3 ids : TEXCOORD0;
};

[RootSignature(ROOT)]
CP VS(float4 pos : POSITION, uint tag : TAG, uint vertex : SV_VertexID, uint instance : SV_InstanceID) {
    CP v = { pos, uint3(vertex, instance, tag) };
    return v;
}

struct Patch {
    float edges[3] : SV_TessFactor;
    float inside : SV_InsideTessFactor;
};
Patch constants() {
    Patch p = { { 1, 1, 1 }, 1 };
    return p;
}

[RootSignature(ROOT)]
[domain("tri")] [partitioning("integer")] [outputtopology("triangle_ccw")]
[outputcontrolpoints(3)] [patchconstantfunc("constants")]
CP HS(InputPatch<CP, 3> cp, uint id : SV_OutputControlPointID) {
    return cp[id];
}

struct Raster {
    float4 pos : SV_Position;
    nointerpolation uint layer : SV_RenderTargetArrayIndex;
    nointerpolation uint viewport : SV_ViewportArrayIndex;
    nointerpolation uint2 code : TEXCOORD0;
    noperspective float x : TEXCOORD1;
};

[RootSignature(ROOT)] [domain("tri")]
Raster DS(Patch p, float3 uvw : SV_DomainLocation, OutputPatch<CP, 3> cp) {
    uint n = uvw.y == 1 ? 1 : (uvw.x == 1 ? 0 : 2);
    CP v = cp[n];
    Raster o;
    o.pos = v.pos;
    o.layer = v.ids.y >> 1;
    o.viewport = v.ids.y & 1;
    o.code = uint2(v.ids.x + 8 * v.ids.y, v.ids.z);
    o.x = (v.pos.x / v.pos.w + 1) * 0.5;
    return o;
}

[RootSignature(ROOT)]
float4 PS(Raster v) : SV_Target {
    return float4(v.code.x / 255., (v.code.y + 10 * v.layer + v.viewport) / 255., v.x, 1);
}
