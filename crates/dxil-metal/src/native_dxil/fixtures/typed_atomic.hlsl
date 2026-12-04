// Use DXC with -validator-version 1.7 -Qstrip_debug -Qstrip_reflect and
// -T cs_6_5 -E Atomic -D WORD=uint -Fo typed_atomic_uint.dxil
// -T cs_6_6 -E Atomic -D WORD=int  -Fo typed_atomic_sint.dxil
// -T cs_6_6 -E Compact -D WORD=uint -Fo typed_compact.dxil
RWBuffer<WORD> cells : register(u2, space1);
RWByteAddressBuffer report : register(u1);

[numthreads(64,1,1)]
void Atomic(uint lane : SV_GroupIndex) {
    uint n;
    cells.GetDimensions(n);
    if (lane == 0) cells[10] = WORD(42);
    DeviceMemoryBarrierWithGroupSync();

    WORD ticket, previous, winner;
    WORD bit = WORD(1u << (lane & 15));
    WORD value = WORD(lane - 32u);
    InterlockedAdd(cells[1], WORD(1), ticket);
    InterlockedAnd(cells[2], ~bit);
    InterlockedOr(cells[3], bit);
    InterlockedXor(cells[4], WORD(lane * 37));
    InterlockedMin(cells[5], value);
    InterlockedMax(cells[6], value);
    InterlockedExchange(cells[7], WORD(lane), previous);
    InterlockedCompareExchange(cells[8], WORD(0xffffffffu), WORD(lane), winner);
    InterlockedAdd(cells[n - 1], WORD(1));
    // Out-of-range atomics must not write. Their returned bits are undefined.
    InterlockedAdd(cells[n], WORD(1));
    InterlockedAdd(cells[0xffffffffu], WORD(1));
    if (lane == 0) {
        WORD success, failure;
        InterlockedCompareExchange(cells[10], WORD(42), WORD(111), success);
        InterlockedCompareExchange(cells[10], WORD(42), WORD(222), failure);
        report.Store2(1024, uint2(success, failure));
    }
    DeviceMemoryBarrierWithGroupSync();
    report.Store4(lane * 16, uint4(ticket, previous, winner, cells[1]));
    if (lane == 0) report.Store2(1032, uint2(cells[10], n));
}

// Each wave reserves one contiguous range. Compare the set and length of
// the compacted values. Neither wave ordering nor interlocked winners are fixed.
[numthreads(64,1,1)]
void Compact(uint lane : SV_GroupIndex) {
    bool keep = (lane & 3) != 1;
    uint n = WaveActiveCountBits(keep);
    uint base = 0;
    if (WaveIsFirstLane()) InterlockedAdd(cells[0], n, base);
    base = WaveReadLaneFirst(base);
    uint prefix = WavePrefixCountBits(keep);
    if (keep) cells[1 + base + prefix] = lane;
    report.Store(lane * 4, n);
}
