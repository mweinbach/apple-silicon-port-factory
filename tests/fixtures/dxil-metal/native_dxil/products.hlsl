// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo products.dxil products.hlsl
// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Gis -Fo products.precise.dxil products.hlsl
ByteAddressBuffer input : register(t0);
RWByteAddressBuffer output : register(u0);
[numthreads(32, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    float4 a = asfloat(input.Load4(32 * id));
    float4 b = asfloat(input.Load4(32 * id + 16));
    float x = a.x * b.x + a.y * b.y;
    float y = a.z * b.z + a.w * b.w;
    float z = a.x * a.y - b.w * b.z;
    float v = x * b.w + y * b.x + z * a.z + a.w * b.y + a.y * a.y;
    output.Store(id * 4, asuint(v));
}
