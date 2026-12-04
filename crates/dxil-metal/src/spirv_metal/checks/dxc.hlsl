struct Params { uint bias; };
[[vk::push_constant]] ConstantBuffer<Params> params;
[[vk::binding(7, 2)]] RWStructuredBuffer<uint> output_data;
[numthreads(8,1,1)]
void main(uint3 gid : SV_DispatchThreadID) {
    output_data[gid.x] = (gid.x + params.bias) * 8u;
}
struct Raster {
    float4 pos : SV_Position;
    [[vk::location(0)]] float2 uv : TEXCOORD0;
};
Raster vs([[vk::location(2)]] float2 p : POSITION) {
    Raster r;
    r.pos = float4(p, 0., 1.);
    r.uv = p * float2(.5,-.5) + .5;
    return r;
}
[[vk::binding(4, 1)]] Texture2D<float4> tex;
[[vk::binding(4, 2)]] SamplerState samp;
float4 fs(Raster r) : SV_Target0 { return tex.SampleLevel(samp, r.uv, 0.); }

// A valid negative case. The pinned importer would ignore this fetch offset.
float4 offset_load(float4 p : SV_Position) : SV_Target0 {
    return tex.Load(int3(p.xy, 0), int2(1, 0));
}
