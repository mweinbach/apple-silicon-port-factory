// Reuse the VS and HS in layer.hlsl. Exercise both DS -> PS and DS -> GS -> PS.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=8,b0), SRV(t0)"
struct CP { float4 pos : POSITION; uint3 ids : TEXCOORD0; };
struct Patch { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
struct Transit { float4 pos : SV_Position; nointerpolation uint2 indices : TEXCOORD0; };
struct Raster {
    float4 pos : SV_Position;
    nointerpolation uint layer : SV_RenderTargetArrayIndex;
    nointerpolation uint view : SV_ViewportArrayIndex;
};

Transit pointValue(CP v) {
    Transit t;
    t.pos = v.pos;
    // The low bits alone would select a different slice or a disabled viewport.
    uint n = v.ids.y;
    if (n == 0) t.indices = uint2(0x10000, 0x20002) + v.ids.x;
    else if (n == 1) t.indices = uint2(1, 1);
    else if (n == 2) t.indices = uint2(0, 3); // legal slot, no bound viewport
    else t.indices = uint2(2, 1); // outside this two-slice RTV
    return t;
}
Raster route(Transit t) {
    Raster v = { t.pos, t.indices.x, t.indices.y };
    return v;
}

[RootSignature(ROOT)] [domain("tri")]
Transit DSTransit(Patch p, float3 uvw : SV_DomainLocation, OutputPatch<CP,3> cp) {
    return pointValue(cp[uvw.y == 1 ? 1 : (uvw.x == 1 ? 0 : 2)]);
}
[RootSignature(ROOT)] [domain("tri")]
Raster DS(Patch p, float3 uvw : SV_DomainLocation, OutputPatch<CP,3> cp) {
    return route(pointValue(cp[uvw.y == 1 ? 1 : (uvw.x == 1 ? 0 : 2)]));
}
[RootSignature(ROOT)] [maxvertexcount(3)]
void GS(triangle Transit vertices[3], inout TriangleStream<Raster> result) {
    for (uint i = 0; i < 3; ++i) result.Append(route(vertices[i]));
}
[RootSignature(ROOT)]
float4 PS(Raster v) : SV_Target {
    return float4(v.layer & 255, v.view & 255, (v.layer >> 16) + (v.view >> 16), 255) / 255.;
}
