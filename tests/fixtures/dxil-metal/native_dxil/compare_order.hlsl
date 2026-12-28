// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo compare_order.dxil compare_order.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

// Keep both operands dynamic and every comparison independently observable.
[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    float2 pair = asfloat(source.Load2(pos));
    precise float x = pair.x, y = pair.y;
    result.Store4(pos, uint4(!(x <= y), !(x < y), !(x >= y), !(x > y)));
}
