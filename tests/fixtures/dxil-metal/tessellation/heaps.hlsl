// Each phase touches a distinct resource. Only the patch function reads slots 1..2.
// The domain also runs through a separately compiled geometry wrapper.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT | CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | SAMPLER_HEAP_DIRECTLY_INDEXED), RootConstants(num32BitConstants=1,b0)"
cbuffer Args : register(b0) { uint select; }
struct CP { float4 pos : POSITION; float4 color : COLOR0; };
struct Raster { float4 pos : SV_Position; float4 color : COLOR0; };
struct Patch {
    float edges[3] : SV_TessFactor;
    float inside : SV_InsideTessFactor;
    float value : TEXCOORD0;
};

[RootSignature(ROOT)]
CP VS(CP v) {
    Texture2D<float4> texture = ResourceDescriptorHeap[4];
    SamplerState state = SamplerDescriptorHeap[0];
    v.color.a += texture.SampleLevel(state, float2(0.5,0.5), 0).r;
    return v;
}

Patch constants() {
    ByteAddressBuffer b = ResourceDescriptorHeap[1 + (select & 1)];
    float factor = asfloat(b.Load(0));
    Patch p = { { factor, factor, factor }, factor, asfloat(b.Load(4)) };
    return p;
}

[RootSignature(ROOT)]
[domain("tri")] [partitioning("integer")] [outputtopology("triangle_cw")]
[outputcontrolpoints(3)] [patchconstantfunc("constants")]
CP HS(InputPatch<CP,3> cp, uint n : SV_OutputControlPointID) {
    ByteAddressBuffer b = ResourceDescriptorHeap[0];
    CP v = cp[n];
    v.color.r = asfloat(b.Load(0));
    return v;
}

[RootSignature(ROOT)] [domain("tri")]
Raster DS(Patch p, float3 uvw : SV_DomainLocation, OutputPatch<CP,3> cp) {
    ByteAddressBuffer b = ResourceDescriptorHeap[3];
    Raster v;
    v.pos = cp[0].pos * uvw.x + cp[1].pos * uvw.y + cp[2].pos * uvw.z;
    v.color = float4(cp[0].color.r, p.value, asfloat(b.Load(0)), cp[0].color.a);
    return v;
}

[RootSignature(ROOT)] [maxvertexcount(3)]
void GS(triangle Raster vertices[3], inout TriangleStream<Raster> result) {
    ByteAddressBuffer b = ResourceDescriptorHeap[5];
    for (uint i = 0; i < 3; ++i) {
        Raster v = vertices[i];
        v.color = v.color.bgra;
        v.color.r *= asfloat(b.Load(0));
        result.Append(v);
    }
}
