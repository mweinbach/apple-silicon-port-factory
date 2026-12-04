// RuntimeDrawInfo and RuntimeDrawParams use the same binding points as the
// reference path. The native encoder dispatches one group per complete input
// primitive per draw instance. Its gsInstances comes from GS reflection.
struct PFDrawInfo {
    ushort indexType;
    uchar topology, vertices;
    ushort maxPrimitives, objectStride, meshStride, gsInstances, patches, controlPoints;
    const device uchar* indices;
};
static_assert(sizeof(PFDrawInfo) == 24, "draw info ABI");

inline uint pf_index(const device uchar* p, uint index, ushort type) {
    uint bytes = type == 1 ? 2u : 4u;
    uint result = 0u;
    for (uint j = 0; j < bytes; ++j)
        result |= uint(p[index * bytes + j]) << (8u * j);
    return result;
}
