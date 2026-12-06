// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo saturate.dxil saturate.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    float4 v = asfloat(source.Load4(pos));
    float a = saturate(v.x);
    float b = saturate(a);
    float c = saturate(v.y);
    float d = saturate(v.z);
    result.Store4(pos, asuint(float4(b, abs(c), d, saturate(v.w))));
}
