// dxc -T ps_6_5 -E Loops -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo quad_loops.dxil quad_loops.hlsl
// Pair with Triangles in masked_gradients.hlsl.
RWByteAddressBuffer effects : register(u0);

float4 Loops(float4 p : SV_Position, noperspective float2 uv : TEXCOORD0) : SV_Target
{
    uint2 xy = uint2(p.xy);
    [branch] if ((xy.x & 3) == 0) return float4(-1, -2, -3, -4);

    uint addr = 4 * (xy.y * 8 + xy.x);
    uint a = xy.x + 1, b = xy.y + 11;
    float slope = 0;
    [loop] for (uint k = 0; k <= (xy.y % 3); ++k) {
        // The two inner loops need only the entering lanes. A swap must
        // read both old values, even across the edge back to the header.
        [loop] for (uint i = 0; i < ((xy.x + k) % 5); ++i) {
            [loop] for (uint j = 0; j <= ((xy.y + i) % 3); ++j) {
                effects.InterlockedAdd(addr, a);
                if ((j ^ k) & 1) effects.InterlockedAdd(addr, b);
                uint old = a;
                a = b;
                b = old;
            }
        }
        // A neighbor can skip the inner nest, leave the outer loop, or
        // return before either loop. Its raster input is still needed.
        slope += ddx_fine(uv.x);
    }
    return float4(a, b, slope, ddy_fine(uv.y));
}
