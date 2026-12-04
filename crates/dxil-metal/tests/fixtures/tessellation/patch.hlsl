// Original linked controls. Use the same IA, root constants and fragment
// output as the renderer's triangle tests. See the adjacent build script.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=8,b0), SRV(t0)"
cbuffer Args : register(b0) { float4 factors; float4 tint; }
struct CP { float4 pos : POSITION; float4 color : COLOR0; };
struct Raster { float4 pos : SV_Position; float4 color : COLOR0; };
struct Patch {
    float edges[2] : SV_TessFactor;
    float2 data : TEXCOORD0;
    uint tag : TEXCOORD1;
};

Patch constants(InputPatch<CP, 2> input, OutputPatch<CP, 3> output, uint patch : SV_PrimitiveID) {
    Patch p;
    p.edges[0] = factors.x;
    p.edges[1] = factors.y;
    p.data = float2(output[2 - (patch & 1)].color.x, input[1].color.y);
    p.tag = patch + 1;
    return p;
}

[RootSignature(ROOT)]
[domain("isoline")] [partitioning("fractional_odd")] [maxtessfactor(32)]
#ifdef POINTS
[outputtopology("point")]
#else
[outputtopology("line")]
#endif
[outputcontrolpoints(3)] [patchconstantfunc("constants")]
CP HS(InputPatch<CP, 2> input, uint id : SV_OutputControlPointID, uint patch : SV_PrimitiveID) {
    CP v = input[id & 1];
    v.color.x = tint.x * v.color.x + (id + patch) * 0.125;
    return v;
}

[RootSignature(ROOT)] [domain("isoline")]
Raster DS(Patch p, float2 uv : SV_DomainLocation, OutputPatch<CP, 3> cp, uint patch : SV_PrimitiveID) {
    Raster v;
    // At 32x32 and density 1.25 the two isolines cross the centres of
    // rows 8 and 24. Successive patches occupy adjacent 16-pixel spans.
    v.pos = float4(uv.x + float(patch) - 0.96875, 0.46875 - 2 * uv.y, 0.5, 1);
    v.color = float4(p.data.x, p.data.y + cp[patch & 1].color.z,
                     p.edges[patch & 1] * 0.125 + 0.125 * p.tag + uv.y, 1);
    return v;
}

[RootSignature(ROOT)]
float4 PSPatch(Raster v, uint patch : SV_PrimitiveID) : SV_Target {
    return float4(0.25 + 0.5 * patch, v.color.gba);
}

// Transform the patch ID before rasterization. Split each triangle into
// two vertically scaled copies so both GS instances contribute to readback.
struct Routed {
    float4 pos : SV_Position;
    float4 color : COLOR0;
    uint primitive : SV_PrimitiveID;
};
[RootSignature(ROOT)]
[instance(2)] [maxvertexcount(3)]
void GSPatch(triangle Raster v[3], uint patch : SV_PrimitiveID,
             uint copy : SV_GSInstanceID, inout TriangleStream<Routed> stream) {
    [unroll] for (uint i = 0; i < 3; ++i) {
        Routed r;
        r.pos = v[i].pos;
        r.pos.y = r.pos.y * 0.5 + 0.5 - copy;
        r.color = float4(0, copy, v[i].color.b, 1);
        r.primitive = 1 - patch;
        stream.Append(r);
    }
}
