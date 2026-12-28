// dxc -T lib_6_6 -enable-payload-qualifiers -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo ray_paq.dxil ray_paq.hlsl
// SM 6.6 can carry the same field access annotations as later libraries.
struct [raypayload] Payload {
    uint n : read(caller, miss, closesthit) : write(caller, miss);
};
[shader("miss")]
void Copy(inout Payload p) { p.n += 1; }
[shader("raygeneration")]
void Launch() {}
