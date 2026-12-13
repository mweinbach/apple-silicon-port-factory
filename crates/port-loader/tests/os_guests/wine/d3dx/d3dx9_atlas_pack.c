// D3DXUVAtlasPack: XMM3 gutter, Win64 stack slot 8 callback frequency,
// trailing callback context, reserved options, and face-partition buffer.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#define REQUIRE(x)          \
    do {                    \
        if (!(x)) {         \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
enum { STRIDE = 31, N = 9 };
static BYTE vertices[STRIDE * N + 2], index_bytes[26], label_bytes[18];
static UINT held, bad, nwrites, partition_reads;
static BYTE tex_type = D3DDECLTYPE_FLOAT2;
static DWORD WINAPI nfaces(ID3DXMesh *m) {
    (void)m;
    return 4;
}
static DWORD WINAPI nverts(ID3DXMesh *m) {
    (void)m;
    return N;
}
static DWORD WINAPI stride(ID3DXMesh *m) {
    (void)m;
    return STRIDE;
}
static DWORD WINAPI options(ID3DXMesh *m) {
    (void)m;
    return 0;
}
static HRESULT WINAPI declaration(ID3DXMesh *m, D3DVERTEXELEMENT9 *out) {
    (void)m;
    D3DVERTEXELEMENT9 e[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0},
                             {0, 12, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 0},
                             {0, 20, tex_type, 0, D3DDECLUSAGE_TEXCOORD, 1},
                             D3DDECL_END()};
    memcpy(out, e, sizeof e);
    return S_OK;
}
static HRESULT WINAPI vlock(ID3DXMesh *m, DWORD flags, void **out) {
    (void)m;
    REQUIRE(!held && out && (!flags || flags == D3DLOCK_READONLY));
    held = 1;
    nwrites += !flags;
    *out = vertices + 1;
    return S_OK;
}
static HRESULT WINAPI ilock(ID3DXMesh *m, DWORD flags, void **out) {
    (void)m;
    REQUIRE(!held && out && flags == D3DLOCK_READONLY);
    held = 2;
    *out = index_bytes + 1;
    return S_OK;
}
static HRESULT WINAPI unlock(ID3DXMesh *m) {
    (void)m;
    REQUIRE(held);
    held = 0;
    return S_OK;
}
static DWORD WINAPI size(ID3DXBuffer *p) {
    (void)p;
    return 16;
}
static void *WINAPI data(ID3DXBuffer *p) {
    (void)p;
    ++partition_reads;
    return label_bytes + 1;
}
typedef struct State {
    UINT count, stop;
    float last;
} State;
static State state;
static HRESULT WINAPI progress(float complete, void *ctx) {
    REQUIRE(!held && ctx == &state && complete >= 0 && complete <= 1);
    REQUIRE(!state.count ? complete == 0 : complete > state.last);
    state.last = complete;
    return ++state.count == state.stop ? S_FALSE : S_OK;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXUVAtlasPack) pack = (void *)GetProcAddress(lib, "D3DXUVAtlasPack");
    CHECK(pack);
    ID3DXMeshVtbl methods = {.GetNumFaces = nfaces,
                             .GetNumVertices = nverts,
                             .GetNumBytesPerVertex = stride,
                             .GetOptions = options,
                             .GetDeclaration = declaration,
                             .LockVertexBuffer = vlock,
                             .LockIndexBuffer = ilock,
                             .UnlockVertexBuffer = unlock,
                             .UnlockIndexBuffer = unlock};
    ID3DXMesh mesh = {&methods};
    ID3DXBufferVtbl partitions = {.GetBufferPointer = data, .GetBufferSize = size};
    ID3DXBuffer labels = {&partitions};
    WORD indices[] = {0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7};
    DWORD charts[] = {33, 33, 91, 91}, adj[] = {~0u, 1, ~0u, 0, ~0u, ~0u, ~0u, 3, ~0u, 2, ~0u, ~0u};
    memset(vertices, 0xcd, sizeof vertices);
    for (UINT i = 0; i < N; i++) {
        float x = (float)(i % 2), y = (float)(i / 2 % 2),
              v[] = {x + 2 * (i / 4), y, 0, (float)i, .125f, 2 + 3 * x, 4 + 3 * y};
        memcpy(vertices + 1 + STRIDE * i, v, sizeof v);
    }
    memcpy(index_bytes + 1, indices, sizeof indices);
    memcpy(label_bytes + 1, charts, sizeof charts);
    BYTE original[sizeof vertices];
    memcpy(original, vertices, sizeof vertices);
    CHECK(pack(&mesh, 100, 50, 10.f, 1, NULL, progress, .25f, &state, 0, &labels) == D3DERR_INVALIDCALL);
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, progress, .25f, &state, 1, &labels) == D3DERR_INVALIDCALL);
    CHECK(!bad && !state.count && !held && !nwrites);
    state.stop = 2;
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, progress, .25f, &state, 0, &labels) == E_ABORT);
    CHECK(state.count == 2 && !held && !nwrites && !memcmp(original, vertices, sizeof vertices));
    state = (State){0};
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, progress, .25f, &state, 0, &labels) == S_OK);
    CHECK(!held && !bad && nwrites == 1 && partition_reads >= 2);
    CHECK(state.count >= 3 && state.count <= 5 && state.last == 1.f);
    float uv[8][2];
    for (UINT i = 0; i < 8; i++) {
        BYTE *v = vertices + 1 + STRIDE * i, *old = original + 1 + STRIDE * i;
        CHECK(!memcmp(v, old, 20) && !memcmp(v + 28, old + 28, 3));
        memcpy(uv[i], v + 20, sizeof uv[i]);
        CHECK(uv[i][0] >= 0 && uv[i][0] <= 1 && uv[i][1] >= 0 && uv[i][1] <= 1);
    }
    CHECK(vertices[0] == 0xcd && !memcmp(vertices + 1 + 8 * STRIDE, original + 1 + 8 * STRIDE, STRIDE + 1));
    float gap = uv[4][0] - uv[3][0];
    CHECK(gap >= .1f && gap < .101f && uv[3][0] > .449f && uv[3][1] > .899f);
    CHECK(!memcmp(index_bytes + 1, indices, sizeof indices) &&
          !memcmp(label_bytes + 1, charts, sizeof charts));
    // Reverse the second triangle inside the first chart.
    memcpy(vertices, original, sizeof vertices);
    float folded = 0;
    memcpy(vertices + 1 + 3 * STRIDE + 20, &folded, sizeof folded);
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, NULL, 0, NULL, 0, &labels) == D3DERR_INVALIDCALL &&
          nwrites == 1);
    tex_type = D3DDECLTYPE_USHORT2N;
    for (UINT i = 0; i < 8; i++) {
        WORD value[2] = {(i % 2) ? 65535 : 0, (i / 2 % 2) ? 65535 : 0};
        memcpy(vertices + 1 + i * STRIDE + 20, value, 4);
    }
    memcpy(original, vertices, sizeof original);
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, NULL, 0, NULL, 0, &labels) == S_OK && nwrites == 2);
    WORD packed[8][2];
    for (UINT i = 0; i < 8; i++) {
        BYTE *v = vertices + 1 + i * STRIDE, *old = original + 1 + i * STRIDE;
        CHECK(!memcmp(v, old, 20) && !memcmp(v + 24, old + 24, 7));
        memcpy(packed[i], v + 20, 4);
    }
    CHECK(packed[4][0] - packed[3][0] >= 6554 && packed[4][0] - packed[3][0] < 6685);
    // At this aspect ratio the second chart cannot remain nondegenerate
    // after its source FLOAT16_2 coordinates are packed back to half.
    tex_type = D3DDECLTYPE_FLOAT16_2;
    for (UINT i = 0; i < 8; i++) {
        WORD one = i < 4 ? 0x3c00 : 0x0400;
        WORD value[2] = {(i % 2) ? one : 0, (i / 2 % 2) ? one : 0};
        memcpy(vertices + 1 + i * STRIDE + 20, value, 4);
    }
    memcpy(original, vertices, sizeof original);
    CHECK(pack(&mesh, 100, 50, 10.f, 1, adj, NULL, 0, NULL, 0, &labels) == D3DERR_INVALIDCALL &&
          nwrites == 2);
    CHECK(!memcmp(original, vertices, sizeof original) && !held && !bad);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_atlas_pack");
    return 0;
}
