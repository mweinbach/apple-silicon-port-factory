// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo quantized.dxil quantized.hlsl
// Repeat with -Gis -Fo quantized.precise.dxil.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);

// DXC attaches memory scopes to the private array when inlining this call.
void lookup(uint index, out uint tag) {
    uint table[4] = {11, 23, 37, 51};
    table[index & 3] = index;
    tag = table[(index >> 2) & 3];
}

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint tag;
    lookup(lane, tag);
    float4 v = float4(f32tof16(asfloat(args.Load4(lane * 16))));
    float q = (v.x - v.y) / (v.z - v.w);
    uint bin = uint(clamp(q * 14.93333f + 0.53333f, 0.0f, 15.0f));
    result.Store2(lane * 8, uint2(bin, tag));
}
