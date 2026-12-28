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

// Probe the exact register bits delivered to R32_UINT.
// dxc -T ps_6_0 -E Bits -validator-version 1.6 -Fo export_bits.ps.dxil exports.hlsl
cbuffer Params : register(b0) { float4 probe; };
float4 Bits(float4 pos : SV_Position) : SV_Target0 {
    return probe[uint(pos.x) & 3].xxxx;
}

// Both slots carry the same red. Only the second supplies a blend alpha.
// dxc -T ps_6_0 -E Pair -validator-version 1.6 -Fo export_pair.ps.dxil exports.hlsl
struct BlendPair {
    float red : SV_Target0;
    float4 full : SV_Target1;
};
BlendPair Pair(float4 pos : SV_Position) {
    BlendPair result;
    float r = pos.y < 4 ? 0.125 : 0.875;
    result.red = r;
    result.full = float4(r, 0.75, 0, probe[uint(pos.x) & 3]);
    return result;
}

// Exercise the geometry wrapper's layer and viewport inputs alongside both
// output specializations. Every expected red is an exact binary fraction.
// dxc -T ps_6_0 -E RoutedScalar -validator-version 1.6 -Fo export_routed.ps.dxil exports.hlsl
float RoutedScalar(float4 pos : SV_Position, nointerpolation uint tag : TAG,
                   nointerpolation uint layer : SV_RenderTargetArrayIndex,
                   nointerpolation uint viewport : SV_ViewportArrayIndex) : SV_Target0 {
    return float((layer + 1) * 32 + viewport + tag) / 64.0;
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
