enum PFKind { PF_UINT, PF_INT, PF_FLOAT, PF_UNORM, PF_SNORM, PF_SRGB };
enum PFOrder { PF_RGBA, PF_BGRA, PF_BGRX, PF_ALPHA };
struct PFLayout { uint bytes, bits; PFKind kind; PFOrder order; };
inline PFLayout pf_layout(uint fmt);

// The descriptor base already includes FirstElement. Byte loads also handle
// non-vector-aligned RGB32 views and 8/16-bit views at odd word offsets.
inline uint pf_word(device const uchar *p, uint bytes) {
    uint v = 0;
    for (uint i = 0; i < bytes; ++i) v |= uint(p[i]) << (i * 8);
    return v;
}
inline void pf_put(device uchar *p, uint bytes, uint v) {
    for (uint i = 0; i < bytes; ++i) p[i] = uchar(v >> (i * 8));
}
inline uint pf_max(uint width) { return ~0u >> (32u - width); }
inline float pf_linear(float c) {
    return c <= 0.04045f ? c / 12.92f : pow((c + 0.055f) / 1.055f, 2.4f);
}
inline uint pf_decode(uint raw, uint width, PFKind kind) {
    uint sign = 1u << (width - 1u);
    int value = as_type<int>((raw ^ sign) - sign);
    switch (kind) {
        case PF_UINT: return raw;
        case PF_INT: return as_type<uint>(value);
        case PF_FLOAT:
            if (width == 32) return raw;
            // Binary16 and the unsigned 11/10-bit formats share the same exponent.
            return as_type<uint>(float(as_type<half>(ushort(raw << (width == 16 ? 0u : 15u - width)))));
        case PF_SNORM: return as_type<uint>(max(-1.0f, float(value) / float(sign - 1u)));
        default: return as_type<uint>(float(raw) / float(pf_max(width)));
    }
}
inline uint pf_ufloat(float f, uint mantissa) {
    uint inf = 31u << mantissa;
    if (isnan(f)) return inf | (1u << (mantissa - 1u));
    if (f <= 0.0f) return 0u;
    if (isinf(f)) return inf;
    uint bits = as_type<uint>(f);
    uint exponent = bits >> 23;
    if (exponent < 113u) return uint(f * float(1u << (14u + mantissa)));
    if (exponent > 142u) return inf - 1u;
    return ((exponent - 112u) << mantissa) | ((bits & 0x7fffffu) >> (23u - mantissa));
}
inline uint pf_encode(uint bits, uint width, PFKind kind) {
    if (width == 32) return bits;
    uint limit = pf_max(width);
    int hi = int(limit >> 1);
    float f = as_type<float>(bits);
    if (kind != PF_FLOAT && isnan(f)) f = 0.0f;
    switch (kind) {
        case PF_UINT: return min(bits, limit);
        case PF_INT: return uint(clamp(as_type<int>(bits), -hi-1, hi)) & limit;
        case PF_FLOAT:
            // D3D narrows floating formats toward zero, saturating finite
            // overflow. A native half cast would round to nearest here.
            if (width == 16) return ((bits >> 16) & 0x8000u) | pf_ufloat(abs(f), 10u);
            return pf_ufloat(f, width - 5u);
        case PF_SNORM: return uint(int(round(clamp(f, -1.0f, 1.0f) * float(hi)))) & limit;
        default: return uint(round(clamp(f, 0.0f, 1.0f) * float(limit)));
    }
}
inline uint pf_channels(PFLayout l) {
    return l.bits == 11 ? 3u : l.bits == 10 ? 4u : l.bytes * 8u / l.bits;
}
inline uint pf_width(PFLayout l, uint i) {
    if (l.bits == 11 && i == 2) return 10u;
    if (l.bits == 10 && i == 3) return 2u;
    return l.bits;
}
inline uint4 pf_sw_read(device const uchar *data, ulong meta, uint index) {
    PFLayout l = pf_layout(pf_format(meta));
    if (!l.bytes) return uint4(0);
    // Out-of-bounds reads zero present components. Still supply defaults for
    // missing components and apply the original view's component mapping.
    bool valid = index < uint(meta) / l.bytes;
    device const uchar *p = data + (valid ? index * l.bytes : 0u);
    uint one = l.kind == PF_UINT || l.kind == PF_INT ? 1u : as_type<uint>(1.0f);
    uint4 v(0u, 0u, 0u, one);
    bool packed_view = l.bits == 10 || l.bits == 11;
    uint word = valid && packed_view ? pf_word(p, 4) : 0u;
    for (uint i = 0; i < pf_channels(l); ++i) {
        uint width = pf_width(l, i);
        uint raw = !valid ? 0u : packed_view ? (word >> (i * l.bits)) & pf_max(width)
                               : pf_word(p + i * (width / 8u), width / 8u);
        v[i] = pf_decode(raw, width, l.kind);
        if (l.kind == PF_SRGB && i != 3) v[i] = as_type<uint>(pf_linear(as_type<float>(v[i])));
    }
    if (l.order == PF_ALPHA) v = uint4(0u, 0u, 0u, v.x);
    if (l.order == PF_BGRA || l.order == PF_BGRX) v = v.zyxw;
    if (l.order == PF_BGRX) v.w = one;
    uint4 result;
    for (uint i = 0; i < 4; ++i) {
        uint c = (pf_swizzle(meta) >> (3u*i)) & 7u;
        result[i] = c < 4u ? v[c] : c == 5u ? one : 0u;
    }
    return result;
}
inline void pf_sw_write(device uchar *data, ulong meta, uint index, uint4 v) {
    PFLayout l = pf_layout(pf_format(meta));
    // D3D does not permit sRGB UAVs.
    if (!l.bytes || l.kind == PF_SRGB || index >= uint(meta) / l.bytes) return;
    device uchar *p = data + index * l.bytes;
    if (l.order == PF_ALPHA) v.x = v.w;
    if (l.order == PF_BGRA || l.order == PF_BGRX) v = v.zyxw;
    if (l.order == PF_BGRX) v.w = as_type<uint>(1.0f);
    bool packed_view = l.bits == 10 || l.bits == 11;
    uint word = 0;
    for (uint i = 0; i < pf_channels(l); ++i) {
        uint width = pf_width(l, i);
        uint raw = pf_encode(v[i], width, l.kind);
        if (packed_view) word |= raw << (i * l.bits);
        else pf_put(p + i * (width / 8u), width / 8u, raw);
    }
    if (packed_view) pf_put(p, 4, word);
}
