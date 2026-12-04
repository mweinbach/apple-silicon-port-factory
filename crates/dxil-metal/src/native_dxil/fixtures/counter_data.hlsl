// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo counter_data.dxil counter_data.hlsl
RWStructuredBuffer<uint> values : register(u0);

[numthreads(32, 1, 1)]
void main() {
    uint ticket = values.IncrementCounter();
    uint old;
    InterlockedAdd(values[0], 1, old);
    values[ticket + 1] = old;
}
