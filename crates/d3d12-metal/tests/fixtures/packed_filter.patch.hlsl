// dxc -T STAGE_6_6 -E ENTRY -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_filter.patch.STAGE.dxil packed_filter.patch.hlsl
// Compile vs, hs, ds and gs using the uppercase stage as ENTRY.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), DescriptorTable(SRV(t0,numDescriptors=2)), DescriptorTable(Sampler(s0,numDescriptors=2))"
struct CP { float4 pos : POSITION; float4 color : COLOR0; };
struct Raster { float4 pos : SV_Position; float4 color : COLOR0; };
struct Patch {
    float edges[3] : SV_TessFactor;
    float inside : SV_InsideTessFactor;
    float value : TEXCOORD0;
};
Texture2D<float4> first : register(t0);
Texture2D<float4> second : register(t1);
SamplerState interpolate : register(s0);
SamplerState nearest : register(s1);

// Exactly 1 - 2^-14. Quantize the comparison to a renderable channel.
float midpoint(float v) { return v == 0.99993896484375 ? 1 : 0; }

[RootSignature(ROOT)]
CP VS(CP v) {
    v.color.a = midpoint(first.SampleLevel(interpolate, 0.5, 0).r);
    return v;
}

Patch constants() {
    Patch p = { { 1, 1, 1 }, 1, second.SampleLevel(nearest, 0.5, 0).g };
    return p;
}

[RootSignature(ROOT)]
[domain("tri")] [partitioning("integer")] [outputtopology("triangle_cw")]
[outputcontrolpoints(3)] [patchconstantfunc("constants")]
CP HS(InputPatch<CP,3> cp, uint n : SV_OutputControlPointID) {
    CP v = cp[n];
    v.color.r = midpoint(first.SampleLevel(interpolate, 0.5, 0).r);
    return v;
}

[RootSignature(ROOT)] [domain("tri")]
Raster DS(Patch p, float3 uvw : SV_DomainLocation, OutputPatch<CP,3> cp) {
    Raster v;
    v.pos = cp[0].pos * uvw.x + cp[1].pos * uvw.y + cp[2].pos * uvw.z;
    float b = midpoint(second.SampleLevel(interpolate, 0.5, 0).r);
    v.color = float4(cp[0].color.r, p.value, b, cp[0].color.a);
    return v;
}

[RootSignature(ROOT)] [maxvertexcount(3)]
void GS(triangle Raster tri[3], inout TriangleStream<Raster> result) {
    for (uint i = 0; i < 3; ++i) {
        Raster v = tri[i];
        v.color.b *= midpoint(first.SampleLevel(interpolate, 0.5, 0).r);
        result.Append(v);
    }
}
