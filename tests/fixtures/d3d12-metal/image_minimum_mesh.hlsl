// Compile amplify and mesh with the flags from image_minimum.hlsl and
// profiles as_6_6 and ms_6_6. Link with its fragment entry.
struct Payload { float value; };
groupshared Payload data;

[numthreads(1, 1, 1)]
void amplify() {
    Texture2DArray<float4> a = ResourceDescriptorHeap[0];
    SamplerState s = SamplerDescriptorHeap[5];
    data.value = a.SampleLevel(s, float3(0, 0, 1), 0).r;
    DispatchMesh(1, 1, 1, data);
}

struct Vertex {
    float4 pos : SV_Position;
    float2 result : TEXCOORD0;
};
Texture2DArray<float4> image : register(t0);
SamplerState state : register(s0);

[outputtopology("triangle")]
[numthreads(4, 1, 1)]
void mesh(uint i : SV_GroupIndex, in payload Payload p,
          out vertices Vertex v[4], out indices uint3 t[2]) {
    float value = image.SampleGrad(state, float3(0, 0, 1),
                                   float2(0.0625, 0), float2(0, 0.0625)).r;
    SetMeshOutputCounts(4, 2);
    v[i].pos = float4((i & 1) ? 1 : -1, (i & 2) ? 1 : -1, 0.5, 1);
    v[i].result = float2(p.value, value);
    if (i < 2) t[i] = i ? uint3(1, 3, 2) : uint3(0, 1, 2);
}
