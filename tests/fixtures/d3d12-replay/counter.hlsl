// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo counter.cs.dxil counter.hlsl
RWStructuredBuffer<uint> output : register(u0);
[numthreads(1, 1, 1)]
void main() {
    uint ticket = output.IncrementCounter();
    output[ticket] = ticket ^ 0x12345678u;
}
