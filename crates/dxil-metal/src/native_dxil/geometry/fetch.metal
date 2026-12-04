#ifndef PF_VERTEX_INPUTS_DEFINED
#define PF_VERTEX_INPUTS_DEFINED
struct PFVertexBuffer { const device uchar* data; uint length; uint stride; };
struct PFVertexInputs { PFVertexBuffer buffers[31]; uint4 attributes[32]; };
static_assert(sizeof(PFVertexBuffer) == 16 && sizeof(PFVertexInputs) == 1008, "vertex input ABI");

inline uint4 pf_fetch(constant PFVertexInputs& ia, uint reg, uint vertexIndex,
                      uint instanceID, uint firstInstance) {
    uint4 a = ia.attributes[reg];
    PFVertexBuffer vb = ia.buffers[a.x & 0x7fffffffu];
    uint index = (a.x >> 31) ? firstInstance + (a.z ? instanceID / a.z : 0u) : vertexIndex;
    uint kind = a.w & 255u, lanes = (a.w >> 8) & 255u, bytes = a.w >> 16;
    // IA byte address arithmetic wraps at 32 bits. Check the full element
    // with a wider sum before dereferencing, including when the slot is null.
    uint offset = index * vb.stride + a.y;
    bool valid = vb.data != nullptr && ulong(offset) + lanes * bytes <= vb.length;
    uint4 bits = uint4(0u, 0u, 0u, kind >= 3u ? as_type<uint>(1.0f) : 1u);
    for (uint c = 0; c < lanes; ++c) {
        uint raw = 0u;
        if (valid) {
            for (uint j = 0; j < bytes; ++j)
                raw |= uint(vb.data[offset + c * bytes + j]) << (8u * j);
        }
        uint shift = 32u - bytes * 8u;
        int extended = as_type<int>(raw << shift) >> shift;
        if (kind == 2u) raw = as_type<uint>(extended);
        if (kind == 3u && bytes == 2u) raw = as_type<uint>(float(as_type<half>(ushort(raw))));
        if (kind == 4u) raw = as_type<uint>(float(raw) / float(0xffffffffu >> shift));
        if (kind == 5u) raw = as_type<uint>(max(-1.0f, float(extended) / float(0x7fffffffu >> shift)));
        bits[c] = raw;
    }
    return bits;
}
#endif
