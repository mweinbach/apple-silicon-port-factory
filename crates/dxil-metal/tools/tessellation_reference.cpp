// Optional differential oracle. Supply Microsoft's D3D11.3 reference sources
// on the include path. No reference code is linked into the compiler or player.
// Input per case is three u32s (DXIL domain, partitioning, output primitive)
// followed by six f32 factors. Output is primitive count, then (u,v) pairs in
// emitted index order as unsigned 16.16 coordinates. All words are little endian.
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <math.h>

// Avoid collisions with libc++'s overloads. Include the reference untouched.
#define fmin reference_min
#define fmax reference_max
#include "tessellator.cpp"

int main() {
    uint32_t state[3];
    while (std::fread(state, sizeof(state), 1, stdin) == 1) {
        float f[6];
        if (std::fread(f, sizeof(f), 1, stdin) != 1) return 1;
        // The minimum triangle path assumes a fresh index counter.
        CHWTessellator t;
        t.Init(static_cast<D3D11_TESSELLATOR_PARTITIONING>(state[1] - 1),
               static_cast<D3D11_TESSELLATOR_OUTPUT_PRIMITIVE>(state[2] - 1));
        switch (state[0]) {
        case 1: t.TessellateIsoLineDomain(f[0], f[1]); break;
        case 2: t.TessellateTriDomain(f[0], f[1], f[2], f[4]); break;
        case 3: t.TessellateQuadDomain(f[0], f[1], f[2], f[3], f[4], f[5]); break;
        default: return 2;
        }
        uint32_t width = state[2] < 3 ? state[2] : 3;
        uint32_t count = t.GetIndexCount() / width;
        if (std::fwrite(&count, sizeof(count), 1, stdout) != 1) return 3;
        for (int i = 0; i < t.GetIndexCount(); ++i) {
            auto p = t.GetPoints()[t.GetIndices()[i]];
            uint32_t uv[] = {uint32_t(p.u * 65536), uint32_t(p.v * 65536)};
            if (std::fwrite(uv, sizeof(uv), 1, stdout) != 1) return 4;
        }
    }
    return std::ferror(stdin) || std::ferror(stdout);
}
