// dxc -T ps_6_6 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -O3 -Fo standalone_outputs.ps.dxil standalone_outputs.hlsl
// Separate returns produce conditional DXIL stores to c.y and c.w. The
// integer mask on b tests negative zero, a NaN payload, subnormals and -1.
struct Colors {
    float4 a : SV_Target0;
    float4 b : SV_Target1;
    float4 c : SV_Target2;
};
Colors PS(float4 p : SV_Position) {
    uint2 xy = uint2(p.xy);
    Colors o;
    o.a = float4(p.xy, 5, 7);
    o.b = asfloat(uint4(0x80000000u, 0x7fc12345u, 0x80000001u + xy.x, 0xbf800000u));
    o.c.xz = float2(11, p.y);
    [branch] if ((xy.x & 1u) != 0) {
        o.c.yw = float2(p.x + 13, p.y + 17);
        return o;
    }
    o.a.z += p.x;
    return o;
}
