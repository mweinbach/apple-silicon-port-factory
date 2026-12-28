// dxc -T cs_6_5 -E wide -Fo unsigned64.dxil unsigned64.hlsl
RWByteAddressBuffer output : register(u0);

[numthreads(64, 1, 1)]
void wide(uint id : SV_DispatchThreadID)
{
    uint64_t bit = uint64_t(1) << (id & 63);
    uint64_t x = (bit + 0xffffffffull) ^ 0x8000000000000000ull;
    uint64_t y = (uint64_t(id) * 0xd6e8feb86659fd93ull) | bit;
    uint64_t z = x < y ? x - y : y - x;
    for (uint i = 0; i < (id & 7); ++i)
        z = (z >> 7) + (z ^ (bit - uint64_t(i)));
    uint64_t d = y | 1ull;
    uint64_t div = x / d;
    uint64_t rem = x % d;
    uint64_t r = (z ^ (z >> (id & 63))) & 0xfffffffedcba9876ull;
    uint off = id * 32;
    output.Store4(off, uint4(uint(x), uint(x >> 32), uint(z), uint(z >> 32)));
    output.Store4(off + 16, uint4(uint(r), uint(r >> 32), uint(div), uint(rem ^ (rem >> 32))));
}
