
// Host constants of a mesh draw. Threadgroup `group.x` packs `1..=32` consecutive
// invocations starting at `first` (clamped by `count`); `group.y` offsets `instance_id`.
struct GeometryMeshDraw {
    vk_unpack_verts_params pull;
    uint first;
    uint count;
};

struct MeshStream {
    RasterMesh mesh;
    uint vertexBase;
    thread uchar* localIdx;
    uint emitted, primitives, strip, overflow;
};

// The same windows and winding as the buffer stream. When `localIdx != nullptr`
// (packed multi-invocation threadgroups), stores lane-local vertex indices until
// `simd_prefix_exclusive_sum` compacts primitives across the SIMDgroup.
inline void assemble(thread MeshStream& s, uint width, uint index) {
    if (++s.strip < width) return;
    uint at = s.primitives++ * width;
    uint i0 = index + 1u - width;
    if (s.localIdx != nullptr) {
        s.localIdx[at] = uchar(i0);
        if (width == 2u) {
            s.localIdx[at + 1u] = uchar(index);
        } else if (width == 3u) {
            bool odd = (s.strip & 1u) == 0u;
            s.localIdx[at + 1u] = uchar(odd ? index : index - 1u);
            s.localIdx[at + 2u] = uchar(odd ? index - 1u : index);
        }
        return;
    }
    s.mesh.set_index(at, i0);
    if (width == 2u) {
        s.mesh.set_index(at + 1u, index);
    } else if (width == 3u) {
        bool odd = (s.strip & 1u) == 0u;
        s.mesh.set_index(at + 1u, odd ? index : index - 1u);
        s.mesh.set_index(at + 2u, odd ? index - 1u : index);
    }
}
