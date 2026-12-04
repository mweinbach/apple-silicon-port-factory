// Included inside namespace pf_tb. Both view representations fit one slot.
template<typename T, access A> struct Slot {
    device uchar* data;
    texture_buffer<T, A> tex;
    ulong meta;
};
static_assert(sizeof(Slot<uint, access::read>) == 24, "typed buffer descriptor ABI");

template<typename T, access A> inline uint width(constant Slot<T, A>& v) {
    if (!typed(v.meta)) return 0u;
    uint f = format(v.meta);
    if (f != 0u) {
        uint bytes = stride(f);
        return v.data != nullptr && bytes != 0u ? uint(v.meta) / bytes : 0u;
    }
    if (is_null_texture(v.tex)) return 0u;
    uint n = v.tex.get_width(), offset = prefix(v.meta);
    return n > offset ? n - offset : 0u;
}

// Use scalar alignment, including for packed three-channel elements. A null
// pointer here denotes an out-of-range element of a *bound* view. Zero the
// stored channels before supplying defaults and applying the SRV mapping.
template<typename S> inline S channel(const device uchar* p, uint i) {
    return p ? reinterpret_cast<const device S*>(p)[i] : S(0);
}
template<typename S, typename T> inline vec<T, 4> unpack(const device uchar* p, uint bytes) {
    vec<T, 4> v(0, 0, 0, 1);
    for (uint i = 0; i < bytes / sizeof(S); ++i) v[i] = T(channel<S>(p, i));
    return v;
}
template<typename S> inline float4 normalized(const device uchar* p, uint bytes, float scale) {
    float4 v(0, 0, 0, 1);
    for (uint i = 0; i < bytes / sizeof(S); ++i)
        v[i] = max(-1.0f, float(channel<S>(p, i)) / scale);
    return v;
}

inline uint4 decode(uint f, const device uchar* p, uint bytes, uint) {
    switch (f) {
    case R32Uint: case R32G32Uint: case R32G32B32Uint: case R32G32B32A32Uint:
        return unpack<uint, uint>(p, bytes);
    case R16Uint: case R16G16Uint: case R16G16B16A16Uint:
        return unpack<ushort, uint>(p, bytes);
    case R8Uint: case R8G8Uint: case R8G8B8A8Uint:
        return unpack<uchar, uint>(p, bytes);
    case R10G10B10A2Uint: {
        uint w = channel<uint>(p, 0);
        return uint4(w & 1023u, (w >> 10) & 1023u, (w >> 20) & 1023u, w >> 30);
    }
    default: return uint4(0);
    }
}
inline int4 decode(uint f, const device uchar* p, uint bytes, int) {
    switch (f) {
    case R32Sint: case R32G32Sint: case R32G32B32Sint: case R32G32B32A32Sint:
        return unpack<int, int>(p, bytes);
    case R16Sint: case R16G16Sint: case R16G16B16A16Sint:
        return unpack<short, int>(p, bytes);
    case R8Sint: case R8G8Sint: case R8G8B8A8Sint:
        return unpack<char, int>(p, bytes);
    default: return int4(0);
    }
}
inline float4 decode(uint f, const device uchar* p, uint bytes, float) {
    switch (f) {
    case R32Float: case R32G32Float: case R32G32B32Float: case R32G32B32A32Float:
        return unpack<float, float>(p, bytes);
    case R16Float: case R16G16Float: case R16G16B16A16Float:
        return unpack<half, float>(p, bytes);
    case R8Unorm: case R8G8Unorm: case R8G8B8A8Unorm:
        return normalized<uchar>(p, bytes, 255.0f);
    case R8Snorm: case R8G8Snorm: case R8G8B8A8Snorm:
        return normalized<char>(p, bytes, 127.0f);
    case R16Unorm: case R16G16Unorm: case R16G16B16A16Unorm:
        return normalized<ushort>(p, bytes, 65535.0f);
    case R16Snorm: case R16G16Snorm: case R16G16B16A16Snorm:
        return normalized<short>(p, bytes, 32767.0f);
    case A8Unorm:
        return float4(0, 0, 0, float(channel<uchar>(p, 0)) / 255.0f);
    case B8G8R8A8Unorm: case B8G8R8X8Unorm: {
        float4 v = normalized<uchar>(p, bytes, 255.0f).bgra;
        if (f == B8G8R8X8Unorm) v.w = 1.0f;
        return v;
    }
    case R8G8B8A8UnormSrgb: case B8G8R8A8UnormSrgb: {
        float4 v = normalized<uchar>(p, bytes, 255.0f);
        v.xyz = select(precise::pow((v.xyz + 0.055f) / 1.055f, float3(2.4f)),
                       v.xyz / 12.92f, v.xyz <= 0.04045f);
        return f == R8G8B8A8UnormSrgb ? v : v.bgra;
    }
    case R10G10B10A2Unorm:
        return float4(decode(R10G10B10A2Uint, p, bytes, 0u)) / float4(1023, 1023, 1023, 3);
    case R11G11B10Float: {
        // Same exponent bias as binary16, with zero sign and fewer mantissa bits.
        uint w = channel<uint>(p, 0);
        ushort3 bits((w & 2047u) << 4, ((w >> 11) & 2047u) << 4, (w >> 22) << 5);
        return float4(float3(as_type<half3>(bits)), 1.0f);
    }
    default: return float4(0);
    }
}

template<typename T> inline vec<T, 4> swizzle(vec<T, 4> v, uint map) {
    if (map == identity) return v;
    vec<T, 4> result;
    for (uint i = 0; i < 4; ++i) {
        uint c = (map >> (3u * i)) & 7u;
        result[i] = c < 4u ? v[c] : T(c == 5u);
    }
    return result;
}

template<typename T, access A>
inline vec<T, 4> load(constant Slot<T, A>& v, uint index) {
    if (!typed(v.meta)) return vec<T, 4>(0);
    uint f = format(v.meta);
    if (f == 0u) {
        if (is_null_texture(v.tex)) return vec<T, 4>(0);
        // Route misses to a known out-of-view texel for format defaults and
        // hardware swizzle. Adding the prefix first could wrap into real data.
        uint n = v.tex.get_width(), offset = prefix(v.meta);
        return v.tex.read(offset < n && index < n - offset ? index + offset : n);
    }
    uint bytes = stride(f);
    if (!v.data || !bytes) return vec<T, 4>(0);
    const device uchar* p = index < uint(v.meta) / bytes ? v.data + ulong(index) * bytes : nullptr;
    return swizzle(decode(f, p, bytes, T(0)), mapping(v.meta));
}

// D3D float format conversion truncates toward zero. Map finite overflow
// to the largest finite value and retain infinities and quiet NaNs. Both
// unsigned packed floats and binary16 have five exponent bits and bias 15.
inline uint magnitude(float x, uint mantissa) {
    uint u = as_type<uint>(x) & 0x7fffffffu, e = u >> 23;
    uint inf = 31u << mantissa;
    if (u > 0x7f800000u) return inf | (1u << (mantissa - 1u));
    if (u == 0x7f800000u) return inf;
    if (e >= 143u) return inf - 1u;
    if (e >= 113u) return (u - (112u << 23)) >> (23u - mantissa);
    if (e < 113u - mantissa) return 0u;
    return ((u & 0x7fffffu) | 0x800000u) >> (136u - mantissa - e);
}
inline uint unsigned_float(float x, uint mantissa) {
    return x < 0.0f ? 0u : magnitude(x, mantissa);
}
inline float4 quantize(float4 v, float lo, float4 scale) {
    return round(clamp(select(v, float4(0), isnan(v)), lo, 1.0f) * scale);
}
template<typename S, typename T>
inline void pack(device uchar* p, uint bytes, vec<T, 4> v) {
    for (uint i = 0; i < bytes / sizeof(S); ++i)
        reinterpret_cast<device S*>(p)[i] = S(v[i]);
}
inline void encode(uint f, device uchar* p, uint bytes, uint4 v) {
    switch (f) {
    case R32Uint: case R32G32Uint: case R32G32B32Uint: case R32G32B32A32Uint:
        return pack<uint>(p, bytes, v);
    case R16Uint: case R16G16Uint: case R16G16B16A16Uint:
        return pack<ushort>(p, bytes, min(v, 65535u));
    case R8Uint: case R8G8Uint: case R8G8B8A8Uint:
        return pack<uchar>(p, bytes, min(v, 255u));
    case R10G10B10A2Uint:
        v = min(v, uint4(1023, 1023, 1023, 3));
        *reinterpret_cast<device uint*>(p) = v.x | (v.y << 10) | (v.z << 20) | (v.w << 30);
        return;
    }
}
inline void encode(uint f, device uchar* p, uint bytes, int4 v) {
    switch (f) {
    case R32Sint: case R32G32Sint: case R32G32B32Sint: case R32G32B32A32Sint:
        return pack<int>(p, bytes, v);
    case R16Sint: case R16G16Sint: case R16G16B16A16Sint:
        return pack<short>(p, bytes, clamp(v, -32768, 32767));
    case R8Sint: case R8G8Sint: case R8G8B8A8Sint:
        return pack<char>(p, bytes, clamp(v, -128, 127));
    }
}
inline void encode(uint f, device uchar* p, uint bytes, float4 v) {
    switch (f) {
    case R32Float: case R32G32Float: case R32G32B32Float: case R32G32B32A32Float:
        return pack<float>(p, bytes, v);
    case R16Float: case R16G16Float: case R16G16B16A16Float:
        for (uint i = 0; i < bytes / 2u; ++i) {
            uint sign = (as_type<uint>(v[i]) >> 16) & 0x8000u;
            reinterpret_cast<device ushort*>(p)[i] = ushort(sign | magnitude(v[i], 10));
        }
        return;
    case R8Unorm: case R8G8Unorm: case R8G8B8A8Unorm:
        return pack<uchar>(p, bytes, quantize(v, 0, 255));
    case R8Snorm: case R8G8Snorm: case R8G8B8A8Snorm:
        return pack<char>(p, bytes, quantize(v, -1, 127));
    case R16Unorm: case R16G16Unorm: case R16G16B16A16Unorm:
        return pack<ushort>(p, bytes, quantize(v, 0, 65535));
    case R16Snorm: case R16G16Snorm: case R16G16B16A16Snorm:
        return pack<short>(p, bytes, quantize(v, -1, 32767));
    case A8Unorm:
        *p = uchar(quantize(v, 0, 255).w);
        return;
    case B8G8R8A8Unorm: case B8G8R8X8Unorm:
        return pack<uchar>(p, bytes, quantize(v.bgra, 0, 255));
    case R10G10B10A2Unorm:
        return encode(R10G10B10A2Uint, p, bytes, uint4(quantize(v, 0, float4(1023, 1023, 1023, 3))));
    case R11G11B10Float:
        *reinterpret_cast<device uint*>(p) = unsigned_float(v.x, 6)
            | (unsigned_float(v.y, 6) << 11) | (unsigned_float(v.z, 5) << 22);
        return;
    }
}

template<typename T>
inline void store(constant Slot<T, access::read_write>& v, uint index, vec<T, 4> value) {
    if (!typed(v.meta)) return;
    uint f = format(v.meta);
    if (f == 0u) {
        if (is_null_texture(v.tex)) return;
        uint n = v.tex.get_width(), offset = prefix(v.meta);
        if (offset < n && index < n - offset) {
            v.tex.write(value, index + offset);
            // A later load in this thread must see the converted stored value.
            v.tex.fence();
        }
    } else {
        uint bytes = stride(f);
        if (v.data && bytes && index < uint(v.meta) / bytes)
            encode(f, v.data + ulong(index) * bytes, bytes, value);
    }
}
