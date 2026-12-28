// for e in Iteration Bypass Republish Append Initialized; do
//   dxc -T cs_6_5 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "collective_$(echo "$e" | tr A-Z a-z).dxil" collectives.hlsl
// done
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
groupshared uint tile[64];

// One wave. The loop has a single exit but the switch crosses arms.
// Each reduction sees the lanes remaining on this particular iteration.
[numthreads(32, 1, 1)]
void Iteration(uint p : SV_DispatchThreadID) {
    uint x = src.Load(16 * p);
    if (x == 0) return;
    uint sum = 0, votes = 0;
    [loop] for (uint k = 0; k < (x & 7); ++k) {
        uint term = x;
        switch ((x + k) & 3) {
            case 0: term += 5;
            case 1: term ^= k + 7; break;
            case 2: term *= 2; break;
            default: term = 37; break;
        }
        sum += WaveActiveSum(term);
        if ((term & 1) != 0) votes += WaveActiveMax(x);
    }
    dst.Store2(p * 8, uint2(sum, votes));
}

// Exercise independently observable effects on either side of the
// rendezvous. Bypassing lanes must leave both output words untouched.
[numthreads(64, 1, 1)]
void Bypass(uint p : SV_DispatchThreadID, uint lane : SV_GroupIndex) {
    uint x = src.Load(16 * p);
    if (x == 0) return;
    uint old;
    dst.InterlockedAdd(p * 8 + 4, x + 1, old);
    tile[lane] = x + lane;
    GroupMemoryBarrierWithGroupSync();
    dst.Store(p * 8, tile[63 - lane]);
}

// Identical concurrent stores are intentional here. Serialize accesses
// to this word in Metal, with shared barriers between each use.
groupshared uint flag;
[numthreads(64, 1, 1)]
void Republish(uint p : SV_DispatchThreadID, uint lane : SV_GroupIndex) {
    uint x = src.Load(16 * p);
    flag = 0;
    GroupMemoryBarrierWithGroupSync();
    if (x & 1) flag = 1;
    GroupMemoryBarrierWithGroupSync();
    if (!flag) return;
    GroupMemoryBarrierWithGroupSync();
    flag = 0;
    GroupMemoryBarrierWithGroupSync();
    if (x & 2) flag = 1;
    GroupMemoryBarrierWithGroupSync();
    if (!flag) return;
    tile[lane] = x;
    GroupMemoryBarrierWithGroupSync();
    dst.Store2(p * 8, uint2(tile[lane ^ 32], x));
}

groupshared uint count;
// The two entries separate a source-defined initialized reduction from
// the representation chosen for an unspecified initial ticket.
void reduce(uint p, uint lane) {
    uint x = src.Load(16 * p);
    if (x != 0) {
        uint ticket;
        InterlockedAdd(count, 1, ticket);
        tile[ticket] = x;
    }
    GroupMemoryBarrierWithGroupSync();
    uint n = count;
    [loop] for (uint step = 1; step < n; step *= 2) {
        if ((lane & (step * 2 - 1)) == 0 && lane + step < n)
            tile[lane] += tile[lane + step];
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane == 0) dst.Store2(p * 8, uint2(n, n ? tile[0] : 0));
}

[numthreads(64, 1, 1)]
void Append(uint p : SV_DispatchThreadID, uint lane : SV_GroupIndex) {
    reduce(p, lane);
}

[numthreads(64, 1, 1)]
void Initialized(uint p : SV_DispatchThreadID, uint lane : SV_GroupIndex) {
    uint old;
    InterlockedExchange(count, 0, old);
    if (lane == 0) tile[0] = 0;
    GroupMemoryBarrierWithGroupSync();
    reduce(p, lane);
}
