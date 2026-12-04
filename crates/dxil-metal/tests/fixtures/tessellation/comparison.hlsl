// Exercise the last legal point ID, a loop across the entire output patch
// and three distinct depth views. Every comparison uses a single mip.
#define ROOT "DescriptorTable(SRV(t0,numDescriptors=3)), DescriptorTable(Sampler(s0))"
Texture2D<float> pointDepth : register(t0);
Texture2D<float> patchDepth : register(t1);
Texture2D<float> domainDepth : register(t2);
SamplerComparisonState cmp : register(s0);

struct Input { uint index : INDEX; };
struct Point { uint index : INDEX; float passed : RESULT; };
struct Constants {
    float edges[3] : SV_TessFactor;
    float inside : SV_InsideTessFactor;
    float count : COUNT;
    uint last : LAST;
};
struct Raster { float4 pos : SV_Position; float4 color : COLOR0; };

[RootSignature(ROOT)]
Input VS(uint id : SV_VertexID) {
    Input o = { id };
    return o;
}

Constants constants(InputPatch<Input,32> src, OutputPatch<Point,32> dst, uint patchID : SV_PrimitiveID) {
    float total = 0;
    uint sum = 0;
    [loop] for (uint i = 0; i < 32; ++i) {
        total += dst[i].passed;
        sum += dst[i].index;
    }
    float gate = patchDepth.SampleCmpLevelZero(cmp, 0.5, 0.625);
    float f = sum == 496 ? gate * 4 : 0;
    // If a draw accidentally rounds up its patch count, the extra patch
    // overwrites the image even when the first patch should be culled.
    if (patchID != 0) {
        f = 4;
        total = 0;
    }
    Constants p = { { f, f, f }, f, total, src[31].index & 31 };
    return p;
}

[RootSignature(ROOT)]
[domain("tri")] [partitioning("pow2")] [outputtopology("triangle_cw")]
[outputcontrolpoints(32)] [patchconstantfunc("constants")]
Point HS(InputPatch<Input,32> src, uint i : SV_OutputControlPointID) {
    Point o;
    o.index = src[31-i].index;
    o.passed = pointDepth.SampleCmpLevelZero(cmp, 0.5, i / 32.0);
    return o;
}

[RootSignature(ROOT)] [domain("tri")]
Raster DS(Constants p, float3 uvw : SV_DomainLocation, OutputPatch<Point,32> cp) {
    float pass = domainDepth.SampleCmpLevelZero(cmp, uvw.xy, 0.75);
    float fail = domainDepth.SampleCmpLevelZero(cmp, uvw.xy, 0.875);
    Raster v;
    v.pos = float4(4 * uvw.xy - 1, 0.5, 1);
    v.color = float4(p.count / 32, pass - fail,
                     cp[p.last].index == 0 && cp[0].index == 31 ? 0.25 : 0, 1);
    return v;
}
