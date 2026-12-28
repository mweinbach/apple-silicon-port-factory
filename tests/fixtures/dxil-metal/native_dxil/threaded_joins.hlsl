// dxc -T cs_6_5 -E Joined -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo threaded_joins.dxil threaded_joins.hlsl
cbuffer Input : register(b0) {
    uint4 scale;
    uint4 shift;
    uint4 mix;
}
RWByteAddressBuffer dst : register(u0);
[numthreads(32,1,1)]
void Joined(uint i : SV_GroupIndex) {
    uint3 x = uint3(i, i+1, 2*i);
    uint y = i*7;
    [branch] if ((i & 3u) == 0) {
        x = shift.zxy;
        y = scale.w;
    } else {
        bool use = (i & 8u) != 0;
        [branch] if (use) {
            x = x * scale.xyz + shift.xyz;
        }
        [branch] if (use) {
            y = y * mix.x + mix.y;
        }
    }
    dst.Store4(16*i, uint4(x,y));
}
