
// D3D11.3 §§7.18.12–13, 7.18.16.2. On Apple9 a hardware linear
// sample of RG11B10Float can round a half-weight sum to half precision.
// Read the unchanged view at integer centers and filter in float.
struct PFCubeAxes { int3 x, y, normal; };

inline PFCubeAxes pf_cube_axes(uint face) {
    const int3 x(1, 0, 0), y(0, 1, 0), z(0, 0, 1);
    switch (face) {
        case 0: return {-z, -y,  x};
        case 1: return { z, -y, -x};
        case 2: return { x,  z,  y};
        case 3: return { x, -z, -y};
        case 4: return { x, -y,  z};
        default: return {-x, -y, -z};
    }
}

inline uint pf_cube_face(float3 d) {
    // An unordered component cannot win against a numeric magnitude.
    // Keep the Z, Y, X priority if none of the three is ordered.
    float3 a = select(abs(d), float3(-1.0f), isnan(d));
    uint k = a.z >= max(a.x, a.y) ? 2u : (a.y >= a.x ? 1u : 0u);
    return 2u * k + uint(d[k] < 0.0f);
}

inline int pf_cube_component(int3 p, int3 a) {
    return p.x * a.x + p.y * a.y + p.z * a.z;
}

// Select only the actual minor component. Multiplying an unrelated
// infinity by a zero axis coefficient would introduce a spurious NaN.
inline float pf_cube_minor(float3 d, int3 axis) {
    uint k = axis.x != 0 ? 0u : (axis.y != 0 ? 1u : 2u);
    return axis[k] < 0 ? -d[k] : d[k];
}

inline float4 pf_cube_blend(float4 a, float4 b, float f) {
    // Exclude zero-weight nonfinite texels, including at mip endpoints.
    if (f == 0.0f) return a;
    if (f == 1.0f) return b;
    return pf_weighted(a, b, f);
}

// At most one coordinate is outside. Preserve the along-edge texel index
// even on an odd-sized face. Reprojecting a direction beyond the edge
// could move that index. Centers use half-texel units about the face center.
template<class Fetch>
inline float4 pf_cube_edge(uint face, int2 p, int side, Fetch fetch) {
    if (all(p >= 0) && all(p < side)) return fetch(uint2(p), face);
    PFCubeAxes a = pf_cube_axes(face);
    bool x = p.x < 0 || p.x >= side;
    int sign = (x ? p.x : p.y) < 0 ? -1 : 1;
    uint other = pf_cube_face(float3(sign * (x ? a.x : a.y)));
    PFCubeAxes b = pf_cube_axes(other);
    int along = 2 * (x ? p.y : p.x) + 1 - side;
    int3 center = (side - 1) * a.normal + along * (x ? a.y : a.x);
    int2 ij(pf_cube_component(center, b.x), pf_cube_component(center, b.y));
    return fetch(uint2((ij + side - 1) / 2), other);
}

template<class Fetch>
inline float4 pf_cube_spatial(uint face, float2 uv, int side, Fetch fetch) {
    // Snap to 8 fractional texel bits before choosing the four neighbors.
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    // §3.2.4.1 converts a NaN scaled coordinate to fixed zero. This
    // also keeps 0/0 and infinity/infinity out of the integer conversion.
    p = select(p, float2(0.0f), isnan(p));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    int2 xy = int2(floor(p));
    float2 f = p - float2(xy);
    bool x = xy.x < 0 || xy.x + 1 >= side;
    bool y = xy.y < 0 || xy.y + 1 >= side;
    float4 t[4];
    if (x && y) {
        // i is the tap on the primary face. Assign the missing corner
        // equally to all three incident texels. Their finite unsigned
        // packed values (and constant swizzles) cannot overflow float.
        uint i = uint(xy.x < 0) + 2u * uint(xy.y < 0);
        int2 home = clamp(xy, int2(0), int2(side - 1));
        t[i] = fetch(uint2(home), face);
        t[i ^ 1u] = pf_cube_edge(face, home + int2(xy.x < 0 ? -1 : 1, 0), side, fetch);
        t[i ^ 2u] = pf_cube_edge(face, home + int2(0, xy.y < 0 ? -1 : 1), side, fetch);
        t[i ^ 3u] = ((t[i] + t[i ^ 1u]) + t[i ^ 2u]) / 3.0f;
    } else {
        t[0] = pf_cube_edge(face, xy, side, fetch);
        t[1] = pf_cube_edge(face, xy + int2(1, 0), side, fetch);
        t[2] = pf_cube_edge(face, xy + int2(0, 1), side, fetch);
        t[3] = pf_cube_edge(face, xy + int2(1), side, fetch);
    }
    return pf_cube_blend(pf_cube_blend(t[0], t[1], f.x), pf_cube_blend(t[2], t[3], f.x), f.y);
}

template<class Width, class Read>
inline float4 pf_cube_filter(float3 ray, uint limits, float lo, float hi, float lod,
                             Width width, Read read_texel) {
    uint face = pf_cube_face(ray);
    PFCubeAxes a = pf_cube_axes(face);
    float major = abs(ray[face / 2u]);
    float2 uv = float2(pf_cube_minor(ray, a.x), pf_cube_minor(ray, a.y)) / major;
    auto level_color = [&](uint m) {
        return pf_cube_spatial(face, uv, int(width(m)), [&](uint2 p, uint f) {
            return read_texel(p, f, m);
        });
    };
    // Integer reads bypass physical sampler clamps. Apply the whole
    // effective interval once, then use the actual adjacent mip levels.
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    uint base = uint(floor(l));
    float f = l - float(base);
    if ((limits >> 24) == 0xa3u) return level_color(base + uint(f >= 0.5f));
    float4 color = level_color(base);
    if (f == 0.0f) return color;
    return pf_cube_blend(color, level_color(base + 1u), f);
}
