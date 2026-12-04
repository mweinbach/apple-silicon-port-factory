// Project-owned PS for linked.vs.dxil. Rebuild with
// dxc -T ps_6_0 -E PS -validator-version 1.6 -Fo exports.ps.dxil exports.hlsl
struct Pixel {
    float3 rgb : SV_Target0;
    float4 rgba : SV_Target1;
    uint marker : SV_Target2;
    float depth : SV_Depth;
};

Pixel PS(float4 pos : SV_Position) {
    Pixel result;
    if (pos.x < 4) {
        discard;
        return result;
    }
    result.rgb = float3(0.25, 0.5, 0.75);
    result.rgba = float4(1, 0, 0.5, 0.25);
    result.marker = 0x87654320u + uint(pos.x);
    result.depth = 0.5;
    return result;
}

// Exercise only the reference converter's documented integer bitcast.
// dxc -T ps_6_0 -E Bits -validator-version 1.6 -Fo export_bits.ps.dxil exports.hlsl
cbuffer Params : register(b0) { float4 probe; };
float4 Bits(float4 pos : SV_Position) : SV_Target0 {
    return probe[uint(pos.x) & 3].xxxx;
}

// Only the buffer and depth remain observable when the PSO binds no colors.
// dxc -T ps_6_0 -E Effects -validator-version 1.6 -Fo export_effects.ps.dxil exports.hlsl
RWByteAddressBuffer logWords : register(u0);
float4 Effects(float4 pos : SV_Position) : SV_Target1 {
    uint i = uint(pos.y) * 8 + uint(pos.x);
    logWords.Store(4 * i, 100 + i);
    if (pos.x < 4) discard;
    logWords.Store(4 * i, 200 + i);
    return 1;
}
