// Compile VS and PS separately at shader model 6.6. The root binds b0 twice
// with disjoint stage visibility. See docs/design/NATIVE_DXIL_GRAPHICS.md.
cbuffer PerStage : register(b0, space1) { float4 params; }
Texture2D<float4> source : register(t3, space1);
SamplerState pointSampler : register(s2, space1);

struct ToPixel {
    float4 position : SV_Position;
    noperspective float2 uv : TEXCOORD1;
    float2 perspectiveUV : TEXCOORD3;
    nointerpolation int tag : COLOR1;
    nointerpolation uint2 ids : DRAW0;
};

ToPixel VS(float4 position : POSITION, uint vertex : SV_VertexID,
           float2 uv : DATA3, int tag : TAG, uint instance : SV_InstanceID) {
    ToPixel o;
    // Only x uses b0. The optional optimizer can narrow this four-word load.
    o.position = float4(position.x * params.x, position.yzw);
    o.uv = o.perspectiveUV = uv;
    o.tag = tag;
    o.ids = uint2(vertex, instance);
    return o;
}

struct Colors {
    float4 color : SV_Target0;
    uint4 ids : SV_Target1;
    float4 slopes : SV_Target2;
};

Colors PS(ToPixel i, bool front : SV_IsFrontFace) {
    Colors o;
    float red = source.Sample(pointSampler, i.uv, int2(0, 0), params.z).r;
    red += 0.125 * source.SampleBias(pointSampler, i.uv, params.w, int2(1, -1), params.z).r;
    o.color = float4(red * params.x, i.uv.x, i.perspectiveUV.y, i.position.w);
    o.ids = uint4(i.ids, asuint(i.tag), front ? 7u : 13u);
    float xy = i.position.x * i.position.y;
    o.slopes = float4(ddx_fine(xy), ddy_fine(xy), ddx_coarse(xy), ddy_coarse(xy));
    clip(i.position.x - params.y);
    return o;
}
