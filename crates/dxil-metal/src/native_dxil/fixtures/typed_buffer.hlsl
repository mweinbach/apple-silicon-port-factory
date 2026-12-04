// Generate each entry with DXC, -validator-version 1.7 -Qstrip_debug -Qstrip_reflect.
// -T cs_6_5 -E Width -Fo typed_width.dxil
// -T cs_6_6 -E Transfer -D ELEMENT=int4   -Fo typed_sint.dxil
// -T cs_6_5 -E Transfer -D ELEMENT=uint4  -Fo typed_uint.dxil
// -T cs_6_6 -E Transfer -D ELEMENT=float4 -Fo typed_float.dxil
// -T cs_6_6 -E Transfer -D "ELEMENT=unorm float4" -Fo typed_unorm.dxil
// -T cs_6_6 -E Transfer -D "ELEMENT=snorm float4" -Fo typed_snorm.dxil
// -T cs_6_6 -E Transfer -D STORE_ONLY -D ELEMENT=uint4 -Fo typed_store_uint.dxil
// -T cs_6_6 -E Transfer -D STORE_ONLY -D ELEMENT=int4 -Fo typed_store_sint.dxil
// -T cs_6_6 -E Transfer -D STORE_ONLY -D ELEMENT=float4 -Fo typed_store_float.dxil
// -T cs_6_6 -E Residency -Fo typed_residency.dxil
#ifndef ELEMENT
#define ELEMENT uint4
#endif
Buffer<ELEMENT> src : register(t3, space1);
RWBuffer<ELEMENT> dst : register(u2, space1);
RWByteAddressBuffer report : register(u1);
cbuffer Indices : register(b0) { uint first; }

[numthreads(1,1,1)]
void Width() {
    uint n, m;
    src.GetDimensions(n);
    dst.GetDimensions(m);
    report.Store2(0, uint2(n, m));
}

// Read after writing the same element. The last lane probes unsigned wrap
// into the alignment prefix of a native texture-buffer view.
[numthreads(8,1,1)]
void Transfer(uint lane : SV_DispatchThreadID) {
    uint n, m;
    src.GetDimensions(n);
    dst.GetDimensions(m);
    uint i = lane == 7 ? 0xffffffffu : first + lane;
    ELEMENT value = src[i];
    dst[i] = value;
    report.Store4(lane * 40, asuint(value));
#ifdef STORE_ONLY
    // Some views support stores without a typed UAV load.
    report.Store4(lane * 40 + 16, 0);
#else
    report.Store4(lane * 40 + 16, asuint(dst[i]));
#endif
    report.Store2(lane * 40 + 32, uint2(n, m));
}

// Negative control. A normal bounds check cannot answer a residency query.
[numthreads(1,1,1)]
void Residency() {
    uint status;
    ELEMENT v = src.Load(first, status);
    report.Store(0, CheckAccessFullyMapped(status) ? asuint(v.x) : 123u);
}
