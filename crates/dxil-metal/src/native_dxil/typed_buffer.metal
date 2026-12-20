// Included inside namespace pf_tb. Both view representations fit one slot.
template<typename T, access A> struct Slot {
    device uchar* data;
    texture_buffer<T, A> tex;
    ulong meta;
};
static_assert(sizeof(Slot<uint, access::read>) == 24, "typed buffer descriptor ABI");

static __attribute__((noinline, cold)) uint width_sw(ulong meta, const device uchar* data, uint f) {
    uint bytes = stride(f);
    return data != nullptr && bytes != 0u ? uint(meta) / bytes : 0u;
}
template<typename T, access A> __attribute__((always_inline)) inline uint width(constant Slot<T, A>& v, bool native_only = false, bool compat = false) {
    if (!native_only && !compat && !typed(v.meta)) return 0u;
    uint f = native_only ? 0u : format(v.meta);
    if (__builtin_expect(f != 0u, 0)) return width_sw(v.meta, v.data, f);
    if (!native_only && !compat && is_null_texture(v.tex)) return 0u;
    uint n = v.tex.get_width(), offset = prefix(v.meta);
    return n > offset ? n - offset : 0u;
}

// Use scalar alignment, including for packed three-channel elements. A null
// pointer here denotes an out-of-range element of a *bound* view. Zero the
// stored channels and supply defaults without applying the SRV mapping.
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
    case B8G8R8A8Unorm: case B8G8R8X8Unorm: {
        float4 v = normalized<uchar>(p, bytes, 255.0f).bgra;
        if (f == B8G8R8X8Unorm) v.w = 1.0f;
        return v;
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

template<typename T>
static __attribute__((noinline, cold)) vec<T, 4> load_sw(const device uchar* data, ulong meta, uint index, uint f) {
    uint bytes = stride(f);
    if (!data || !bytes) return vec<T, 4>(0);
    if (index >= uint(meta) / bytes) return decode(f, nullptr, bytes, T(0));
    return swizzle(decode(f, data + ulong(index) * bytes, bytes, T(0)), mapping(meta));
}
template<typename T>
static __attribute__((noinline, cold)) vec<T, 4> load_oob(uint storage) {
    return decode(storage, nullptr, stride(storage), T(0));
}
// Inline compat fast paths for common unswizzled software typed-buffer formats.
// Matching the full upper metadata word verifies format, zero prefix, identity
// swizzle, and the typed-buffer flag in one compare, while keeping exact OOB
// bounds checks and D3D channel defaults without runtime division.
__attribute__((always_inline)) inline bool load_sw_fast(const device uchar* data, uint sz, uint hi, uint index, thread uint4& out) {
    switch (hi) {
    case sw_hi(R32Uint):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            out = uint4(reinterpret_cast<const device uint*>(data)[index], 0u, 0u, 1u);
        } else {
            out = uint4(0u, 0u, 0u, 1u);
        }
        return true;
    case sw_hi(R16Uint):
        if (__builtin_expect(index < (sz >> 1), 1)) {
            out = uint4(reinterpret_cast<const device ushort*>(data)[index], 0u, 0u, 1u);
        } else {
            out = uint4(0u, 0u, 0u, 1u);
        }
        return true;
    case sw_hi(R32G32B32Uint): {
        if (__builtin_expect(index < 0x15555555u && index * 12u + 12u <= sz, 1)) {
            const device uint* p = reinterpret_cast<const device uint*>(data) + index * 3u;
            out = uint4(p[0], p[1], p[2], 1u);
        } else {
            out = uint4(0u, 0u, 0u, 1u);
        }
        return true;
    }
    default:
        return false;
    }
}
__attribute__((always_inline)) inline bool load_sw_fast(const device uchar* data, uint sz, uint hi, uint index, thread int4& out) {
    switch (hi) {
    case sw_hi(R32G32B32Sint): {
        if (__builtin_expect(index < 0x15555555u && index * 12u + 12u <= sz, 1)) {
            const device int* p = reinterpret_cast<const device int*>(data) + index * 3u;
            out = int4(p[0], p[1], p[2], 1);
        } else {
            out = int4(0, 0, 0, 1);
        }
        return true;
    }
    case sw_hi(R32Sint):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            out = int4(reinterpret_cast<const device int*>(data)[index], 0, 0, 1);
        } else {
            out = int4(0, 0, 0, 1);
        }
        return true;
    case sw_hi(R16Sint):
        if (__builtin_expect(index < (sz >> 1), 1)) {
            out = int4(reinterpret_cast<const device short*>(data)[index], 0, 0, 1);
        } else {
            out = int4(0, 0, 0, 1);
        }
        return true;
    default:
        return false;
    }
}
__attribute__((always_inline)) inline bool load_sw_fast(const device uchar* data, uint sz, uint hi, uint index, thread float4& out) {
    switch (hi) {
    case sw_hi(R8G8B8A8Unorm):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            out = unpack_unorm4x8_to_float(reinterpret_cast<const device uint*>(data)[index]);
        } else {
            out = float4(0.0f);
        }
        return true;
    case sw_hi(R10G10B10A2Unorm):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            out = unpack_unorm10a2_to_float(reinterpret_cast<const device uint*>(data)[index]);
        } else {
            out = float4(0.0f);
        }
        return true;
    case sw_hi(R32Float):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            out = float4(reinterpret_cast<const device float*>(data)[index], 0.0f, 0.0f, 1.0f);
        } else {
            out = float4(0.0f, 0.0f, 0.0f, 1.0f);
        }
        return true;
    case sw_hi(R32G32B32Float): {
        if (__builtin_expect(index < 0x15555555u && index * 12u + 12u <= sz, 1)) {
            const device float* p = reinterpret_cast<const device float*>(data) + index * 3u;
            out = float4(p[0], p[1], p[2], 1.0f);
        } else {
            out = float4(0.0f, 0.0f, 0.0f, 1.0f);
        }
        return true;
    }
    default:
        return false;
    }
}

template<typename T>
static __attribute__((noinline, cold)) vec<T, 4> load_sw_compat(const device uchar* data, ulong meta, uint index, uint f) {
    if (data) {
        vec<T, 4> fast;
        if (load_sw_fast(data, uint(meta), uint(meta >> 32), index, fast)) return fast;
    }
    return load_sw<T>(data, meta, index, f);
}
// Inline only the hottest unswizzled software typed-buffer formats under compat
// (guarded by `f != 0u`, where non-null `data` is enforced at descriptor encode
// time) so common oversized-pool and RGB32SINT views avoid a cold call without
// inflating rare formats.
template<typename T>
__attribute__((always_inline)) inline bool load_sw_inline(const device uchar*, uint, uint, uint, thread vec<T, 4>&) {
    return false;
}
__attribute__((always_inline)) inline bool load_sw_inline(const device uchar* data, uint sz, uint hi, uint index, thread uint4& out) {
    if (hi == sw_hi(R32Uint)) {
        out = uint4(__builtin_expect(index < (sz >> 2), 1)
                        ? reinterpret_cast<const device uint*>(data)[index]
                        : 0u,
                    0u, 0u, 1u);
        return true;
    }
    if (hi == sw_hi(R16Uint)) {
        out = uint4(__builtin_expect(index < (sz >> 1), 1)
                        ? reinterpret_cast<const device ushort*>(data)[index]
                        : 0u,
                    0u, 0u, 1u);
        return true;
    }
    return false;
}
__attribute__((always_inline)) inline bool load_sw_inline(const device uchar* data, uint sz, uint hi, uint index, thread int4& out) {
    if (hi != sw_hi(R32G32B32Sint)) return false;
    // Exact 32-bit equivalent of `ulong(index) * 12ul + 12ul <= ulong(sz)`:
    // 0x15555554 * 12 + 12 = 0xFFFFFFFC, 0x15555555 * 12 + 12 = 0x100000008.
    if (__builtin_expect(index < 0x15555555u && index * 12u + 12u <= sz, 1)) {
        const device int* p = reinterpret_cast<const device int*>(data) + index * 3u;
        out = int4(p[0], p[1], p[2], 1);
    } else {
        out = int4(0, 0, 0, 1);
    }
    return true;
}
__attribute__((always_inline)) inline bool load_sw_inline(const device uchar* data, uint sz, uint hi, uint index, thread float4& out) {
    if (hi == sw_hi(R8G8B8A8Unorm)) {
        out = __builtin_expect(index < (sz >> 2), 1)
            ? unpack_unorm4x8_to_float(reinterpret_cast<const device uint*>(data)[index])
            : float4(0.0f);
        return true;
    }
    if (hi == sw_hi(R10G10B10A2Unorm)) {
        out = __builtin_expect(index < (sz >> 2), 1)
            ? unpack_unorm10a2_to_float(reinterpret_cast<const device uint*>(data)[index])
            : float4(0.0f);
        return true;
    }
    return false;
}

template<typename T, access A>
__attribute__((always_inline)) inline vec<T, 4> load(constant Slot<T, A>& v, uint index, bool native_only = false, bool compat = false) {
    if (compat) {
        if (native_only) return v.tex.read(index + prefix(v.meta));
        uint hi = uint(v.meta >> 32);
        uint f = format_hi(hi);
        if (__builtin_expect(f == 0u, 1)) return v.tex.read(index + prefix_hi(hi));
        vec<T, 4> fast;
        if (load_sw_inline(v.data, uint(v.meta), hi, index, fast)) return fast;
        return load_sw_compat<T>(v.data, v.meta, index, f);
    }
    if (!native_only && !typed(v.meta)) return vec<T, 4>(0);
    uint f = native_only ? 0u : format(v.meta);
    if (__builtin_expect(f == 0u, 1)) {
        if (!native_only && is_null_texture(v.tex)) return vec<T, 4>(0);
        uint n = v.tex.get_width(), offset = prefix(v.meta);
        if (offset < n && index < n - offset) return v.tex.read(index + offset);
        // D3D supplies format defaults on a miss, even with an SRV mapping.
        // A mapped Metal texture would apply its mapping to the defaults too.
        uint storage = mapping(v.meta) & 63u;
        if (storage != 0u) return load_oob<T>(storage);
        return v.tex.read(n);
    }
    return load_sw<T>(v.data, v.meta, index, f);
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
    case R32Uint: case R32G32Uint: case R32G32B32A32Uint:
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
    case R32Sint: case R32G32Sint: case R32G32B32A32Sint:
        return pack<int>(p, bytes, v);
    case R16Sint: case R16G16Sint: case R16G16B16A16Sint:
        return pack<short>(p, bytes, clamp(v, -32768, 32767));
    case R8Sint: case R8G8Sint: case R8G8B8A8Sint:
        return pack<char>(p, bytes, clamp(v, -128, 127));
    }
}
inline void encode(uint f, device uchar* p, uint bytes, float4 v) {
    switch (f) {
    case R32Float: case R32G32Float: case R32G32B32A32Float:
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
    case B8G8R8A8Unorm:
        return pack<uchar>(p, bytes, quantize(v.bgra, 0, 255));
    case R10G10B10A2Unorm:
        return encode(R10G10B10A2Uint, p, bytes, uint4(quantize(v, 0, float4(1023, 1023, 1023, 3))));
    case R11G11B10Float:
        *reinterpret_cast<device uint*>(p) = unsigned_float(v.x, 6)
            | (unsigned_float(v.y, 6) << 11) | (unsigned_float(v.z, 5) << 22);
        return;
    }
}

// A later load through this or another handle in the same thread must
// observe the converted value. A write-only texture cannot be fenced.
template<typename T> inline void after_store(constant Slot<T, access::write>&) {}
template<typename T> inline void after_store(constant Slot<T, access::read_write>& v) {
    v.tex.fence();
}

template<typename T>
static __attribute__((noinline, cold)) void store_sw(device uchar* data, ulong meta, uint index, uint f, vec<T, 4> value) {
    uint bytes = stride(f);
    if (data && bytes && index < uint(meta) / bytes)
        encode(f, data + ulong(index) * bytes, bytes, value);
}
__attribute__((always_inline)) inline bool store_sw_fast(device uchar* data, uint sz, uint hi, uint index, uint4 value) {
    switch (hi) {
    case sw_hi(R32Uint):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            reinterpret_cast<device uint*>(data)[index] = value.x;
        }
        return true;
    case sw_hi(R16Uint):
        if (__builtin_expect(index < (sz >> 1), 1)) {
            reinterpret_cast<device ushort*>(data)[index] = ushort(min(value.x, 65535u));
        }
        return true;
    default:
        return false;
    }
}
__attribute__((always_inline)) inline bool store_sw_fast(device uchar* data, uint sz, uint hi, uint index, int4 value) {
    switch (hi) {
    case sw_hi(R32Sint):
        if (__builtin_expect(index < (sz >> 2), 1)) {
            reinterpret_cast<device int*>(data)[index] = value.x;
        }
        return true;
    case sw_hi(R16Sint):
        if (__builtin_expect(index < (sz >> 1), 1)) {
            reinterpret_cast<device short*>(data)[index] = short(clamp(value.x, -32768, 32767));
        }
        return true;
    default:
        return false;
    }
}
__attribute__((always_inline)) inline bool store_sw_fast(device uchar* data, uint sz, uint hi, uint index, float4 value) {
    if (hi == sw_hi(R32Float)) {
        if (__builtin_expect(index < (sz >> 2), 1)) {
            reinterpret_cast<device float*>(data)[index] = value.x;
        }
        return true;
    }
    return false;
}

template<typename T>
__attribute__((always_inline)) inline bool store_sw_inline(device uchar*, uint, uint, uint, vec<T, 4>) {
    return false;
}
__attribute__((always_inline)) inline bool store_sw_inline(device uchar* data, uint sz, uint hi, uint index, uint4 value) {
    if (hi == sw_hi(R32Uint)) {
        if (__builtin_expect(index < (sz >> 2), 1)) {
            reinterpret_cast<device uint*>(data)[index] = value.x;
        }
        return true;
    }
    if (hi == sw_hi(R16Uint)) {
        if (__builtin_expect(index < (sz >> 1), 1)) {
            reinterpret_cast<device ushort*>(data)[index] = ushort(min(value.x, 65535u));
        }
        return true;
    }
    return false;
}

template<typename T>
static __attribute__((noinline, cold)) void store_sw_compat(device uchar* data, ulong meta, uint index, uint f, vec<T, 4> value) {
    if (data && store_sw_fast(data, uint(meta), uint(meta >> 32), index, value)) return;
    store_sw<T>(data, meta, index, f, value);
}

template<typename T, access A>
__attribute__((always_inline)) inline void store(constant Slot<T, A>& v, uint index, vec<T, 4> value, bool native_only = false, bool compat = false, bool fence = true) {
    if (compat) {
        if (native_only) {
            v.tex.write(value, index + prefix(v.meta));
            if (fence) after_store(v);
            return;
        }
        uint hi = uint(v.meta >> 32);
        uint f = format_hi(hi);
        if (__builtin_expect(f == 0u, 1)) {
            v.tex.write(value, index + prefix_hi(hi));
            if (fence) after_store(v);
            return;
        }
        if (store_sw_inline(v.data, uint(v.meta), hi, index, value)) return;
        store_sw_compat<T>(v.data, v.meta, index, f, value);
        return;
    }
    if (!native_only && !typed(v.meta)) return;
    uint f = native_only ? 0u : format(v.meta);
    if (__builtin_expect(f == 0u, 1)) {
        if (!native_only && is_null_texture(v.tex)) return;
        uint n = v.tex.get_width(), offset = prefix(v.meta);
        if (offset < n && index < n - offset) {
            v.tex.write(value, index + offset);
            if (fence) after_store(v);
        }
    } else {
        store_sw<T>(v.data, v.meta, index, f, value);
    }
}
