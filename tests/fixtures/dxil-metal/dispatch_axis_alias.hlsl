// dxc -T cs_6_6 -E main -O3 -Qstrip_debug -Qstrip_reflect dispatch_axis_alias.hlsl -Fo dispatch_axis_alias.cs.dxil
Texture2D<uint> wide : register(t0);
Texture2D<uint> tall : register(t1);
Buffer<uint> words : register(t2);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint v;
    switch (tid.x) {
        case 0: v = words[0]; break;
        case 1: v = words[1] ^ 7; break;
        case 7: v = words[2] + 9; break;
        default: v = wide.Load(uint3(0, 0, 0)); break;
    }
    switch (tid.y) {
        case 0: v += 3; break;
        case 1: v ^= words[3]; break;
        case 2: v *= 2; break;
        default: v += tall.Load(uint3(0, 0, 0)); break;
    }
    Buffer<uint> direct = ResourceDescriptorHeap[0];
    result.Store(4 * (tid.y * 4 + tid.x), v + words[4] + direct[0]);
}
