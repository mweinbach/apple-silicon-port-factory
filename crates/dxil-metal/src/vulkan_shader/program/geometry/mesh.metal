
// Host constants of a mesh draw. Threadgroup `first + group` runs one invocation.
struct GeometryMeshDraw {
    vk_unpack_verts_params pull;
    uint first;
    uint _pad;
};

struct MeshStream {
    RasterMesh mesh;
    uint emitted, primitives, strip, overflow;
};

// The same windows and winding as the buffer stream.
inline void assemble(thread MeshStream& s, uint width, uint index) {
    if (++s.strip < width) return;
    uint at = s.primitives++ * width;
    s.mesh.set_index(at, index + 1u - width);
    if (width == 2) {
        s.mesh.set_index(at + 1u, index);
    } else if (width == 3) {
        bool odd = (s.strip & 1u) == 0;
        s.mesh.set_index(at + 1u, odd ? index : index - 1u);
        s.mesh.set_index(at + 2u, odd ? index - 1u : index);
    }
}
