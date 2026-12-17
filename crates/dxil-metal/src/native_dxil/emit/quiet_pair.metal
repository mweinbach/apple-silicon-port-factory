inline float2 pf_quiet_pair(uint w) {
    uint flags = ((w & 0x7fff7fffu) + 0x03ff03ffu) & 0x80008000u;
    return float2(as_type<half2>(w | (flags >> 6u)));
}
