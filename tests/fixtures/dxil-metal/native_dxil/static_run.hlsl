// dxc -T cs_6_5 -E StaticRun -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo static_run.dxil static_run.hlsl
StructuredBuffer<uint4> src : register(t0);
RWByteAddressBuffer dst : register(u0);

uint4 decode(uint4 v) {
    uint x = asuint(exp2(f16tof32(v.x >> 16)));
    return uint4(x, v.y, v.z, v.w);
}

[numthreads(1, 1, 1)]
void StaticRun()
{
    uint4 a = decode(src[2]);
    uint4 b = decode(src[3]);
    uint4 c = decode(src[4]);
    uint4 d = decode(src[5]);
    uint4 e = decode(src[6]);
    dst.Store4(0, a);
    dst.Store4(16, b);
    dst.Store4(32, c);
    dst.Store4(48, d);
    dst.Store4(64, e);
    dst.Store4(80, src[7]);
}
