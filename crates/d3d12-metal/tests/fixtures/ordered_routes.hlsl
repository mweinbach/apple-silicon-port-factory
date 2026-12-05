// Build all four DXIL fixtures from this directory.
// for route in layer both; do for stage in vs ps; do
//   dxc -T ${stage}_6_6 -E $stage -D$route=1 -validator-version 1.6 \
//     -Qstrip_reflect -Qstrip_debug ordered_routes.hlsl -Fo ordered_routes_$route.$stage.dxil
// done; done

struct V {
    float4 position : SV_Position;
    uint slice : SV_RenderTargetArrayIndex;
#ifdef both
    uint view : SV_ViewportArrayIndex;
#endif
    nointerpolation uint token : TEXCOORD0;
};

V vs(float2 xy : POSITION, uint2 route : TEXCOORD1, uint salt : TEXCOORD2,
     uint v : SV_VertexID, uint i : SV_InstanceID) {
    V o;
    o.position = float4(xy, 0.25, 1.0);
    o.slice = route.x;
#ifdef both
    o.view = route.y;
#endif
    o.token = v + 43 * i + salt;
    return o;
}

RasterizerOrderedTexture2D<uint> history : register(u0);
Buffer<uint> bias : register(t0);
uint ps(V input, uint primitive : SV_PrimitiveID, bool front : SV_IsFrontFace) : SV_Target {
    uint n;
    bias.GetDimensions(n);
    uint tag = input.token + 17 * primitive + 31 * input.slice + (front ? 41 : 0) + n + bias[1];
#ifdef both
    tag += 37 * input.view;
#endif
    uint2 xy = uint2(input.position.xy);
    history[xy] = history[xy] * 65599u + tag;
    return tag;
}
