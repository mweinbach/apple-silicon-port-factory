// Compile VS, HS and MS separately with DXC, for example
// dxc -T hs_6_6 -E HS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guard_stages.hs.dxil guard_stages.hlsl
// Each body has its own incoming edge, including the patch function.
StructuredBuffer<float> values : register(t0);

float choice(float selector) {
    float x;
    if (selector == 0) x = values[0];
    else if (selector == 1) x = values[1];
    else if (selector == 2) x = values[2];
    return x * 0.5;
}

struct V {
    float4 pos : SV_Position;
    float color : COLOR;
};

V VS(uint i : SV_VertexID) {
    V v;
    v.pos = float4(i & 1, i >> 1, 0.5, 1);
    v.color = choice(values[3]);
    return v;
}

struct Patch {
    float edges[3] : SV_TessFactor;
    float inside : SV_InsideTessFactor;
    float color : COLOR1;
};

Patch constants(InputPatch<V, 3> input, OutputPatch<V, 3> output) {
    Patch p;
    p.edges[0] = p.edges[1] = p.edges[2] = p.inside = 2;
    // The separately compiled hull body can pass an unspecified value
    // into this access. The test requires a length-checked view.
    p.color = choice(input[0].pos.x) + values[asuint(output[0].color)];
    return p;
}

[domain("tri")] [partitioning("integer")] [outputtopology("triangle_cw")]
[outputcontrolpoints(3)] [patchconstantfunc("constants")]
V HS(InputPatch<V, 3> input, uint i : SV_OutputControlPointID) {
    V v = input[i];
    v.color = choice(input[0].pos.y);
    return v;
}

[outputtopology("triangle")]
[numthreads(3, 1, 1)]
void MS(uint i : SV_GroupIndex, out vertices V v[3], out indices uint3 tri[1]) {
    SetMeshOutputCounts(3, 1);
    v[i] = VS(i);
    if (i == 0) tri[0] = uint3(0, 1, 2);
}
