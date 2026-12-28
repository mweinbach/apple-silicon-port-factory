// dxc -T cs_6_5 -E Publish -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo publish65.dxil coherence.hlsl
// dxc -T cs_6_6 -E Publish -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo publish66.dxil coherence.hlsl
// dxc -T cs_6_8 -E Publish -Qstrip_debug -Qstrip_reflect -Fo publish68.dxil coherence.hlsl
// dxc -T cs_6_6 -E Publish -D GROUP_ONLY -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo group_only66.dxil coherence.hlsl
// dxc -T cs_6_8 -E Publish -D HANDLE_ONLY -Qstrip_debug -Qstrip_reflect -Fo handle_only68.dxil coherence.hlsl
// dxc -T cs_6_6 -E Conditional -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo conditional66.dxil coherence.hlsl
// dxc -T cs_6_6 -E Backedge -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo backedge66.dxil coherence.hlsl
// dxc -T cs_6_8 -E Local -Qstrip_debug -Qstrip_reflect -Fo local_scope68.dxil coherence.hlsl
// Each group publishes a pair. Only the last group reads all 128 pairs.
// GROUP_ONLY and HANDLE_ONLY do not guarantee cross-group publication in
// DXIL. Native tests exercise the stronger ordering selected by the emitter.
globallycoherent RWStructuredBuffer<uint> records : register(u0);
#if __SHADER_TARGET_MINOR == 5
globallycoherent RWTexture2D<uint> image : register(u1);
#define COORD(i) uint2((i) >> 1, (i) & 1)
#else
globallycoherent RWTexture2DArray<uint> image : register(u1);
#define COORD(i) uint3((i) >> 1, 0, (i) & 1)
#endif
globallycoherent RWByteAddressBuffer progress : register(u2);
RWByteAddressBuffer result : register(u3);
groupshared uint last;

[numthreads(32, 1, 1)]
void Publish(uint group : SV_GroupID, uint lane : SV_GroupIndex) {
    if (lane == 0) {
        records[group] = group ^ 0x9876u;
        image[COORD(group)] = 5 * group + 9;
#if defined(HANDLE_ONLY)
        Barrier(records, DEVICE_SCOPE); // leaves the image unordered
#elif __SHADER_TARGET_MINOR >= 8
        Barrier(UAV_MEMORY, DEVICE_SCOPE);
#elif !defined(GROUP_ONLY)
        DeviceMemoryBarrier();
#endif
        uint ticket;
        progress.InterlockedAdd(0, 1, ticket);
        last = ticket;
    }
#if __SHADER_TARGET_MINOR >= 8
    Barrier(ALL_MEMORY, DEVICE_SCOPE | GROUP_SCOPE | GROUP_SYNC);
#elif defined(GROUP_ONLY)
    GroupMemoryBarrierWithGroupSync();
#else
    AllMemoryBarrierWithGroupSync();
#endif
    if (last != 127) return;
    for (uint i = lane; i < 128; i += 32) {
        result.Store2(8 * i, uint2(records[i], image[COORD(i)]));
    }
}

[numthreads(32, 1, 1)]
void Conditional(uint i : SV_DispatchThreadID) {
    records[i] = i;
    if (i & 1) DeviceMemoryBarrier();
    uint ticket;
    progress.InterlockedAdd(0, 1, ticket);
    result.Store(4 * i, ticket);
}

[numthreads(32, 1, 1)]
void Backedge(uint i : SV_DispatchThreadID) {
    records[i] = i;
    DeviceMemoryBarrier();
    [loop] for (uint n = 0; n <= (i & 3); ++n) {
        uint ticket;
        progress.InterlockedAdd(0, 1, ticket);
        records[i] = ticket; // invalidates publication before the next iteration
    }
}

#if __SHADER_TARGET_MINOR >= 8
[numthreads(64, 1, 1)]
void Local(uint i : SV_GroupIndex) {
    progress.Store(4 * i, i + 17);
    Barrier(UAV_MEMORY, GROUP_SCOPE | GROUP_SYNC);
    result.Store(4 * i, progress.Load(4 * (63 - i)));
}
#endif
