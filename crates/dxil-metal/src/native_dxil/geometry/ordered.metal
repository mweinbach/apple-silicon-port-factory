// Matches the renderer's ordered draw upload at vertex buffer 5. A zero
// step keeps the native draw, including hardware indexing and instancing.
// Otherwise the renderer draws explicit triples with original primitive IDs
// encoded by vertex_start, including when it submits just one at a time.
struct PFOrderedDraw {
    const device uchar* indices;
    uint base_vertex;
    uint first_instance;
    uint index_width;
    ushort layers;
    ushort views;
    uint step;
    uint split;
    PFVertexInputs ia;
};
static_assert(sizeof(PFOrderedDraw) == 1040, "ordered draw ABI");

inline uint pf_ordered_index(constant PFOrderedDraw& d, uint i) {
    if (!d.index_width) return i;
    const device uchar* b = d.indices + ulong(i) * d.index_width;
    uint value = uint(b[0]) | (uint(b[1]) << 8);
    if (d.index_width == 4u) value |= (uint(b[2]) << 16) | (uint(b[3]) << 24);
    return value;
}

struct PFOrderedIDs { uint current, leading, instance, base, first; };
inline PFOrderedIDs pf_ordered_ids(constant PFOrderedDraw& d, uint v, uint i,
                                   uint base, uint first) {
    if (!d.step) return {v - base, v - base, i - first, base, first};
    uint p = v / 3u, lane = v % 3u;
    // A strip alternates winding but keeps the first vertex of each window
    // as the D3D leading vertex, including for ordinary flat attributes.
    if (d.step == 1u && (p & 1u) && lane) lane = 3u - lane;
    uint start = p * d.step;
    return {pf_ordered_index(d, start + lane), pf_ordered_index(d, start),
            i, d.base_vertex, d.first_instance};
}
