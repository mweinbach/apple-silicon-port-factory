// dxc -T cs_6_5 -E Publish -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo publish.dxil publish.hlsl
RWByteAddressBuffer dst : register(u0);
groupshared uint head;
groupshared uint payload[128];

// Publish both a shared word and a device word. Every exchange except
// the first observes a predecessor whose payload must already be visible.
// No thread waits for a particular lane to run.
[numthreads(128, 1, 1)]
void Publish(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint base = group.x * 516 * 4;
    if (lane == 0) head = 0xffffffffu;
    GroupMemoryBarrierWithGroupSync();

    uint bits = (group.x * 128 + lane) ^ 0xf12567bdu;
    payload[lane] = bits;
    dst.Store(base + lane * 4, ~bits);
    AllMemoryBarrier();
    uint previous;
    InterlockedExchange(head, lane, previous);
    AllMemoryBarrier();
    uint3 seen = uint3(previous, 0, 0);
    if (previous < 128) {
        seen.y = payload[previous];
        seen.z = dst.Load(base + previous * 4);
    }
    dst.Store3(base + (128 + 3 * lane) * 4, seen);
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0) dst.Store(base + 512 * 4, head);
}
