// dxc -T cs_6_5 -E Main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo extension_sized.dxil extension_sized.hlsl
// An ordinary counter with the same stride as a vendor command record.
// Even with no vendor names, the compile request cannot disambiguate it.
struct Record { uint words[64]; };
RWStructuredBuffer<Record> records : register(u0);
[numthreads(1, 1, 1)]
void Main() {
    uint index = records.IncrementCounter();
    records[index].words[0] = 7;
}
