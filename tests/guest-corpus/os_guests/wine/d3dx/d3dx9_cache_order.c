// D3DX9 remaps on a shuffled indexed grid. Independent timestamp LRU,
// unaligned overlapping input/output and both index widths.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *Optimize)(const void *, UINT, UINT, BOOL, DWORD *);
enum { NF = 128, NV = 86, SLOTS = 12 };
typedef struct {
    DWORD x[3];
} Tri;
static UINT misses(const Tri *input, const DWORD *order) {
    DWORD tags[SLOTS], last[SLOTS] = {0}, clock = 0, miss = 0;
    for (UINT i = 0; i < SLOTS; i++)
        tags[i] = ~0u;
    for (UINT i = 0; i < NF; i++)
        for (UINT j = 0; j < 3; j++) {
            DWORD vid = input[order ? order[i] : i].x[j];
            UINT found = SLOTS, oldest = 0;
            for (UINT k = 0; k < SLOTS; k++) {
                if (tags[k] == vid) {
                    found = k;
                    break;
                }
                if (last[k] < last[oldest])
                    oldest = k;
            }
            if (found == SLOTS) {
                miss++;
                found = oldest;
                tags[oldest] = vid;
            }
            last[found] = ++clock;
        }
    return miss;
}
static int exercise(Optimize faces, Optimize vertices, BOOL wide, BOOL repeated) {
    Tri source[NF], ordered[NF];
    DWORD remap[NF], expected[NV];
    BYTE seen[NF] = {0};
    BYTE buf[12 * NF + 2], shadow[sizeof buf];
    const UINT step = wide ? 4 : 2;
    for (UINT i = 0; i < NF; i++) {
        UINT f = (37 * i + 11) % NF, a = (f / 16) * 9 + (f / 2) % 8;
        source[i] = f % 2 ? (Tri){{a + 9, a + 1, a + 10}} : (Tri){{a, a + 1, a + 9}};
        if (repeated && !(i % 11))
            source[i].x[2] = source[i].x[0];
    }
    memset(buf, 0xcd, sizeof buf);
    for (UINT i = 0; i < NF; i++)
        for (UINT j = 0; j < 3; j++)
            memcpy(buf + 1 + (3 * i + j) * step, source[i].x + j, step);
    memcpy(shadow, buf, sizeof buf);
    CHECK(faces(buf + 1, NF, NV, wide, (DWORD *)(buf + 1)) == S_OK);
    CHECK(buf[0] == 0xcd &&
          !memcmp(buf + 1 + sizeof remap, shadow + 1 + sizeof remap, sizeof buf - 1 - sizeof remap));
    memcpy(remap, buf + 1, sizeof remap);
    for (UINT i = 0; i < NF; i++) {
        CHECK(remap[i] < NF && !seen[remap[i]]);
        seen[remap[i]] = 1;
        ordered[i] = source[remap[i]];
    }
    UINT before = misses(source, NULL), after = misses(source, remap);
    CHECK(after <= before && (repeated || after < before));
    memset(expected, 0xff, sizeof expected);
    memset(seen, 0, sizeof seen);
    UINT used = 0;
    for (UINT i = 0; i < NF; i++)
        for (UINT j = 0; j < 3; j++) {
            DWORD v = ordered[i].x[j];
            if (!seen[v]) {
                seen[v] = 1;
                expected[used++] = v;
            }
            memcpy(buf + 1 + (3 * i + j) * step, &v, step);
        }
    CHECK(used <= 81 && (repeated || used == 81));
    memcpy(shadow, buf, sizeof buf);
    CHECK(vertices(buf + 1, NF, NV, wide, (DWORD *)(buf + 1)) == S_OK);
    CHECK(buf[0] == 0xcd && !memcmp(buf + 1, expected, sizeof expected));
    CHECK(!memcmp(buf + 1 + sizeof expected, shadow + 1 + sizeof expected, sizeof buf - 1 - sizeof expected));
    memcpy(buf, shadow, sizeof buf);
    DWORD invalid = 999;
    memcpy(buf + 1 + (3 * NF - 1) * step, &invalid, step);
    memcpy(shadow, buf, sizeof buf);
    CHECK(faces(buf + 1, NF, NV, wide, (DWORD *)(buf + 1)) == (HRESULT)0x8876086c);
    CHECK(!memcmp(buf, shadow, sizeof buf));
    CHECK(vertices(buf + 1, NF, NV, wide, (DWORD *)(buf + 1)) == (HRESULT)0x8876086c);
    CHECK(!memcmp(buf, shadow, sizeof buf));
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    Optimize faces = (void *)GetProcAddress(lib, "D3DXOptimizeFaces");
    Optimize vertices = (void *)GetProcAddress(lib, "D3DXOptimizeVertices");
    CHECK(faces && vertices);
    for (BOOL wide = 0; wide < 2; wide++)
        for (BOOL repeated = 0; repeated < 2; repeated++)
            CHECK(exercise(faces, vertices, wide, repeated) == 0);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_cache_order");
    return 0;
}
