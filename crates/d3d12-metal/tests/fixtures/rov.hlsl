// Clean-room HLSL test fixture for D3D12 Rasterizer Order Views (ROVs) on Metal 4.
//
// `PS_Rov`: accumulates `acc = acc * 3 + (instance_id + 1)` into a
// `RasterizerOrderedTexture2D<uint>` across overlapping fullscreen triangles.
// Because `f(acc, k) = acc * 3 + k` is non-commutative, drawing instances 0..4
// in a single `DrawInstanced(3, 4, 0, 0)` call ONLY yields `(((0*3+1)*3+2)*3+3)*3+4 = 58`
// when fragments execute in strict rasterization order.
//
// `PS_Plain`: ordinary non-ROV fragment shader writing a constant color, used in
// the same render pass immediately after `PS_Rov` to verify restoring the shared
// argument table on `MTLRenderStages::Fragment`.

struct VsOut {
    float4 pos : SV_Position;
    nointerpolation uint inst : INSTANCE_ID;
};

VsOut VS_Main(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    VsOut o;
    o.pos = float4((vid == 1) ? 3.0 : -1.0, (vid == 2) ? 3.0 : -1.0, 0.0, 1.0);
    o.inst = iid;
    return o;
}

RasterizerOrderedTexture2D<uint> g_rov : register(u0);

float4 PS_Rov(VsOut inp) : SV_Target0 {
    uint2 p = uint2(inp.pos.xy);
    uint old_val = g_rov[p];
    uint next_val = old_val * 3u + (inp.inst + 1u);
    g_rov[p] = next_val;
    return float4(float(next_val) / 255.0, 0.5, 0.25, 1.0);
}

float4 PS_Plain(VsOut inp) : SV_Target0 {
    return float4(0.25, 0.75, 1.0, 1.0);
}
