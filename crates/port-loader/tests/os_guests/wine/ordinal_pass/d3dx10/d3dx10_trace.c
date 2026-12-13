#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT (WINAPI *offset_fn)(const void *, SIZE_T, UINT, SIZE_T, SIZE_T, SIZE_T *, SIZE_T *);
typedef HRESULT (WINAPI *region_fn)(const void *, SIZE_T, UINT, const char *, SIZE_T, SIZE_T, SIZE_T *, void **);
typedef HRESULT (WINAPI *trace_fn)(const void *, SIZE_T, void *, UINT, UINT, UINT, void **);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const char *(WINAPI *bytes_fn)(void *);
#define GET(m, t, name) ((t)(void *)GetProcAddress(m, #name))
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define SENTINEL ((void *)(UINT_PTR)0x1111)
// A small signed ps_5_0 program. Byte offsets inside SHEX are 8, 20, 32, 52.
static const UINT shader[] = {
    0x43425844, 0x8c73f256, 0x67afcb5a, 0x43e30b57, 0x01bfc8fa, 1, 100, 1, 36,
    0x58454853, 56, 0x50, 14, 0x03001062, 0x001010f2, 0, 0x03000065, 0x001020f2,
    0, 0x05000036, 0x001020f2, 0, 0x00101e46, 0, 0x0100003e,
};
struct step { UINT id, active; BYTE written, read; WORD misc; UINT opcode; UINT64 cycle; };
static HRESULT WINAPI stats(void *self, UINT *data) {
    (void)self;
    data[0] = 5; // D3D11_PIXEL_SHADER
    data[11] = 2;
    return S_OK;
}
static HRESULT WINAPI get_step(void *self, UINT index, struct step *out) {
    (void)self;
    if (index >= 2) return E_FAIL;
    *out = (struct step){index, 1, !index, 0, 0, index ? 62u : 54u, 98u + index};
    return S_OK;
}
static HRESULT WINAPI written(void *self, UINT index, UINT reg, UINT *desc, UINT *value) {
    (void)self;
    if (index || reg) return E_FAIL;
    desc[0] = 6; // D3D11_TRACE_OUTPUT_REGISTER
    value[0] = 0x3f800000;
    value[4] = 1;
    return S_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryA("d3dcompiler_43.dll");
    CHECK(old && !GetProcAddress(old, "D3DDisassembleRegion"));
    for (int i = 0; i < 2; i++) {
        HMODULE m = LoadLibraryA(i ? "d3dcompiler_46.dll" : "d3dcompiler_47.dll");
        CHECK(m);
        offset_fn offsets = GET(m, offset_fn, D3DGetTraceInstructionOffsets);
        region_fn region = GET(m, region_fn, D3DDisassembleRegion);
        trace_fn trace = GET(m, trace_fn, D3DDisassemble11Trace);
        CHECK(offsets && region && trace);
        SIZE_T words[5] = {0,0,0,0,0xface}, total = 0;
        CHECK(offsets(shader, sizeof shader, 0, 0, 4, words, &total) == S_OK);
        CHECK(total == 2 && words[0] == 32 && words[1] == 52 && !words[2]);
        CHECK(offsets(shader, sizeof shader, 1, 0, 4, words, &total) == S_OK);
        CHECK(total == 4 && words[0] == 8 && words[1] == 20 && words[4] == 0xface);
        CHECK(offsets(shader, sizeof shader, 2, 0, 1, words, &total) == E_INVALIDARG);
        CHECK(total == 4 && words[0] == 8);
        void *blob = SENTINEL;
        SIZE_T end = 0x3333;
        CHECK(region(shader, sizeof shader, 0, NULL, 12, 1, &end, &blob) == E_INVALIDARG);
        CHECK(end == 0x3333 && blob == SENTINEL);
        CHECK(region(shader, sizeof shader, 0x24, "Marker", words[2], 1, &end, &blob) == S_OK);
        CHECK(end == words[3] && blob);
        const char *s = SLOT(blob,3,bytes_fn)(blob);
        CHECK(strstr(s, "Marker") && strstr(s, "mov o0.xyzw, v0.xyzw") && !strstr(s, "ret\n"));
        CHECK(!SLOT(blob,2,release_fn)(blob));
        void *table[11] = {0};
        table[5] = (void *)stats;
        table[8] = (void *)get_step;
        table[9] = (void *)written;
        void **object = table;
        CHECK(trace(shader, sizeof shader, &object, 0, 2, 64, &blob) == S_OK);
        s = SLOT(blob,3,bytes_fn)(blob);
        CHECK(strstr(s, "cycle 98") && strstr(s, "o0 x=0x3f800000") && strstr(s, "ret\n"));
        CHECK(!SLOT(blob,2,release_fn)(blob));
    }
    puts("PASS d3dx10_trace");
    return 0;
}
