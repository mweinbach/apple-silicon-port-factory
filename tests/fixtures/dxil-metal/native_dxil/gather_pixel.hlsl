// dxc -T ps_6_6 -E Pixel -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_pixel.dxil gather_pixel.hlsl
Texture2D<float4> images[2] : register(t0);
SamplerState state : register(s0);

float4 Pixel(float4 pos : SV_Position) : SV_Target {
    uint x = uint(pos.x);
    // Adjacent lanes can select a null descriptor. Large gradients must
    // still fetch the view's first mip. The offset varies within each row.
    return images[NonUniformResourceIndex(x & 1)].GatherRed(
        state, pos.xy * 4.0, int2(x + 9, int(pos.y) - 11));
}
