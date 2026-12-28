// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo normal_bounds.dxil normal_bounds.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    float x = asfloat(source.Load(pos));
    precise float a = max(x, 0.0001f);
    precise float b = max(asfloat(0x00800000u), x);
    precise float c = min(x, -0.25f);
    precise float d = min(asfloat(0x80800000u), x);
    result.Store4(pos, asuint(float4(a, b, c, d)));
}
