#include <metal_stdlib>
using namespace metal;

struct Clip { float4 p [[position]]; };
using Grid = mesh<Clip, void, 3, 1, topology::triangle>;
inline void emit_grid(Grid out, uint tid, uint count) {
    if (tid == 0) {
        out.set_vertex(0, Clip{float4(-1, -1, 0.5f, 1)});
        out.set_vertex(1, Clip{float4( 3, -1, 0.5f, 1)});
        out.set_vertex(2, Clip{float4(-1,  3, 0.5f, 1)});
        out.set_index(0, 0);
        out.set_index(1, 1);
        out.set_index(2, 2);
        out.set_primitive_count(count);
    }
}
[[mesh]] void fixed_grid(Grid out, uint tid [[thread_index_in_threadgroup]]) {
    emit_grid(out, tid, 1u);
}
[[mesh]] void bound_grid(Grid out, uint tid [[thread_index_in_threadgroup]],
                         constant uint *args [[buffer(2)]]) {
    emit_grid(out, tid, args[0]);
}
[[mesh]] void unused_grid(Grid out, uint tid [[thread_index_in_threadgroup]],
                          constant uint *args [[buffer(2)]]) {
    (void)args;
    emit_grid(out, tid, 1u);
}

fragment float4 read_red(constant uint *args [[buffer(2)]]) {
    return float4(float(args[0]), 0, 0, 1);
}
fragment float4 read_green(constant uint *args [[buffer(2)]]) {
    return float4(0, float(args[0]), 0, 1);
}
fragment float4 red() { return float4(1, 0, 0, 1); }
fragment float4 green() { return float4(0, 1, 0, 1); }

kernel void route(device const uint *a [[buffer(0)]], device uint *b [[buffer(1)]],
                  device uint *c [[buffer(2)]]) {
    for (uint i = 0; i != 3; i++) {
        b[i] = a[i];
        c[i] = a[i + 3u];
    }
    b[3] = 0x54455354u;
    c[3] = 0x42554632u;
}
