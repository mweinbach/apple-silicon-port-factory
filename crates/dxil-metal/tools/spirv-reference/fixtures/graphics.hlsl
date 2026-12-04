// One linked pair with nonzero draw bases, packed semantics, a flat varying,
// pixel centers, derivatives, discard, direct heap indexing and clip w != 1.
struct Varyings {
    float4 position : SV_Position;
    noperspective float2 uv : TEXCOORD3;
    nointerpolation uint tag : COLOR1;
};

Varyings drawVS(uint vertex : SV_VertexID, uint instance : SV_InstanceID,
                float2 uv : POSITION3, uint tag : TEXCOORD0) {
    Varyings v;
    v.uv = uv;
    float2 corner = float2((vertex << 1) & 2, vertex & 2);
    v.position = float4(2 * (corner * float2(2, -2) + float2(-1, 1)), 0.5, 2);
    v.tag = tag + instance;
    return v;
}

float4 shade(Varyings v) : SV_Target0 {
    uint x = uint(v.position.x);
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(x & 1)];
    float scale = ddx(v.uv.x) + ddy(v.uv.y);
    if (x == 0) discard;
    return float4(v.uv.x, v.uv.y, v.position.w + scale,
                  v.tag + t.Load(int3(0, 0, 0)).x);
}

// This scalar result goes to an RGB attachment with color writes disabled.
// The fragment must still execute for its UAV side effect.
RWStructuredBuffer<uint> seen : register(u0);
float mark(Varyings v, out float4 unused : SV_Target1) : SV_Target0 {
    uint2 xy = uint2(v.position.xy);
    if (xy.x == 0) discard;
    seen[8 * xy.y + xy.x] = v.tag + 8 * xy.y + xy.x;
    unused = float4(v.uv, 0, 1);
    return 0.25;
}
