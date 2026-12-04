// Compile both entries with DXC, e.g.
// dxc -T ps_6_6 -E Masked -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guard_masked.ps.dxil guard_pixel.hlsl
// Compile Open as guard_open.ps.dxil. It is a rejection test only. Never draw with it.
Texture2D<float4> source : register(t3, space1);
struct Colors {
    float4 color : SV_Target0;
    uint4 ids : SV_Target1;
    float4 extra : SV_Target2;
};
Colors paint(float4 pos, bool independent) {
    uint2 xy = uint2(pos.xy);
    uint flags = xy.x;
    float x;
    if ((flags & 1) == 0 || (flags & 2) == 0)
        x = source.Load(int3(xy, 0)).r;
    Colors o;
    o.ids = uint4(xy, flags & 1, flags & 2);
    float tint = 0.5 * x + 1.0;
    bool take = independent ? (flags & 4) != 0 : (flags & 1) == 0;
    o.color = float4(take ? tint : 19.0, 0, 0, 1);
    o.extra = pos.xyxy;
    return o;
}
Colors Masked(float4 pos : SV_Position) { return paint(pos, false); }
Colors Open(float4 pos : SV_Position) { return paint(pos, true); }
