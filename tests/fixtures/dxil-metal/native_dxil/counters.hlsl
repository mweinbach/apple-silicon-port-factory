// dxc -T cs_6_5 -E Transfer -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo counters65.dxil counters.hlsl
// dxc -T cs_6_6 -E Transfer -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo counters66.dxil counters.hlsl
// dxc -T cs_6_6 -E Direct -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo direct_counter.dxil counters.hlsl
ConsumeStructuredBuffer<uint2> source : register(u0);
AppendStructuredBuffer<uint2> target : register(u1);
RWStructuredBuffer<uint> up : register(u2);
RWStructuredBuffer<uint> down : register(u3);
RWByteAddressBuffer result : register(u4);

[numthreads(32, 1, 1)]
void Transfer(uint id : SV_DispatchThreadID) {
    uint2 item = source.Consume();
    target.Append(uint2(item.x ^ 0xabcddcba, item.y + 37));
    uint a = up.IncrementCounter();
    uint b = down.DecrementCounter();
    uint count, stride;
    up.GetDimensions(count, stride);
    result.Store4(id * 16, uint4(a, b, count, stride));
    // An ignored result is still an observable update.
    if (id == 0) up.IncrementCounter();
}

#if __SHADER_TARGET_MINOR >= 6
[numthreads(32, 1, 1)]
void Direct(uint id : SV_DispatchThreadID) {
    AppendStructuredBuffer<uint> dst = ResourceDescriptorHeap[NonUniformResourceIndex(1 + (id & 1))];
    dst.Append(id);
}
#endif
