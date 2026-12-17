inline float2 pf_unpack_pair(uint w) {
    uint flags = ((w & 0x7c007c00u) + 0x04000400u) & 0x80008000u;
    half2 finite = as_type<half2>(w ^ (flags >> 1));
    uint2 restore(flags << 15, (flags & 0x80000000u) >> 1);
    return as_type<float2>(as_type<uint2>(float2(finite)) | restore);
}
