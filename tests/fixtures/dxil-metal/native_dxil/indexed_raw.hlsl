// dxc -T cs_6_6 -E IndexedRaw -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_raw.dxil indexed_raw.hlsl
ByteAddressBuffer requests : register(t2);
ByteAddressBuffer data[] : register(t7, space3);
RWByteAddressBuffer output : register(u0);

[numthreads(8, 1, 1)]
void IndexedRaw(uint id : SV_DispatchThreadID)
{
    // The caller supplies zero, one or two iterations per lane. Keep each
    // load conditional and make the second selection depend on live data.
    uint4 job = requests.Load4(id * 16);
    [loop] for (uint i = 0; i < job.z; ++i) {
        uint index = job.x + i * job.y;
        uint2 pair = data[NonUniformResourceIndex(index)].Load2(job.w);
        output.Store2(id * 16 + i * 8, pair);
    }
}
