#undef _WIN32_WINNT
#include "check.h"
#include <d3d9.h>
#include <d3d10.h>
#include <d3d11.h>

/* Checked against Wine 12.0-rc2 a2dbe4e6, each D3DX DLL's
 * Makefile.in and .spec, d3dx9_36/main.c, d3dx10_*_main.c and
 * d3dx11_*_main.c. The graphics SDK numbers come from d3d9.h,
 * d3d10.idl and d3d11.idl, independently checked by the MinGW headers.
 * Each interval below describes an implemented export. No Wine-only
 * stubs or compatibility-only names are required. */
_Static_assert(D3D_SDK_VERSION == 32, "D3D9 SDK");
_Static_assert(D3D10_SDK_VERSION == 29, "D3D10 SDK");
_Static_assert(D3D11_SDK_VERSION == 7, "D3D11 SDK");
_Static_assert(sizeof(void *) == 8, "Win64 guest");

typedef BOOL(WINAPI *CheckVersion)(UINT, UINT);
typedef DWORD(WINAPI *CpuOptimizations)(BOOL);
enum { NOT_OPTIMIZED = 0 };
typedef struct {
    const char *name;
    UINT api, sdk, revision;
    HMODULE handle;
    CheckVersion version;
} Module;
#define V9(v) {"d3dx9_" #v ".dll", 9, D3D_SDK_VERSION, v, NULL, NULL}
#define V10(v) {"d3dx10_" #v ".dll", 10, D3D10_SDK_VERSION, v, NULL, NULL}
#define V11(v) {"d3dx11_" #v ".dll", 11, D3D11_SDK_VERSION, v, NULL, NULL}
static Module modules[] = {V9(24),  V9(25),  V9(26),  V9(27),  V9(28),  V9(29),  V9(30),  V9(31),  V9(32),
                           V9(33),  V9(34),  V9(35),  V9(36),  V9(37),  V9(38),  V9(39),  V9(40),  V9(41),
                           V9(42),  V9(43),  V10(33), V10(34), V10(35), V10(36), V10(37), V10(38), V10(39),
                           V10(40), V10(41), V10(42), V10(43), V11(42), V11(43)};
#define N(a) (sizeof(a) / sizeof((a)[0]))
_Static_assert(N(modules) == 33, "30 historical DLLs and 3 latest");

typedef struct {
    const char *name;
    UINT first9, last9, first10, last10, first11, last11;
} Rule;
static const Rule rules[] = {{"D3DXCheckVersion", 24, 43, 0, 0, 0, 0},
                             {"D3DX10CheckVersion", 0, 0, 33, 43, 0, 0},
                             {"D3DX11CheckVersion", 0, 0, 0, 0, 42, 43},
                             {"D3DXCreateMesh", 24, 43, 0, 0, 0, 0},
                             {"D3DX10CreateMesh", 0, 0, 33, 43, 0, 0},
                             {"D3DX11GetImageInfoFromMemory", 0, 0, 0, 0, 42, 43},
                             {"D3DXComputeNormalMap", 24, 43, 0, 0, 0, 0},
                             {"D3DX10ComputeNormalMap", 0, 0, 33, 43, 0, 0},
                             {"D3DX11ComputeNormalMap", 0, 0, 0, 0, 42, 43},
                             {"D3DXComputeIMTFromPerTexelSignal", 26, 43, 0, 0, 0, 0},
                             {"D3DXComputeIMTFromPerVertexSignal", 26, 43, 0, 0, 0, 0},
                             {"D3DXComputeIMTFromSignal", 26, 43, 0, 0, 0, 0},
                             {"D3DXComputeIMTFromTexture", 26, 43, 0, 0, 0, 0},
                             {"D3DXUVAtlasPack", 25, 43, 0, 0, 0, 0},
                             {"D3DXSHMultiply2", 32, 43, 33, 43, 0, 0},
                             {"D3DXSHMultiply3", 32, 43, 33, 43, 0, 0},
                             {"D3DXSHMultiply4", 32, 43, 33, 43, 0, 0},
                             {"D3DXSHMultiply5", 32, 43, 33, 43, 0, 0},
                             {"D3DXSHMultiply6", 32, 43, 33, 43, 0, 0},
                             {"D3DX10GetFeatureLevel1", 0, 0, 35, 43, 0, 0},
                             {"D3DXGetShaderConstantTable", 24, 43, 0, 0, 0, 0},
                             {"D3DXGetShaderConstantTableEx", 36, 43, 0, 0, 0, 0},
                             {"D3DXPreprocessShader", 28, 43, 0, 0, 0, 0},
                             {"D3DXPreprocessShaderFromFileA", 28, 43, 0, 0, 0, 0},
                             {"D3DXPreprocessShaderFromFileW", 28, 43, 0, 0, 0, 0},
                             {"D3DXPreprocessShaderFromResourceA", 28, 43, 0, 0, 0, 0},
                             {"D3DXPreprocessShaderFromResourceW", 28, 43, 0, 0, 0, 0},
                             {"D3DXCpuOptimizations", 24, 30, 33, 43, 0, 0}};

static int expected(const Module *m, const Rule *r) {
    UINT a = m->api == 9 ? r->first9 : m->api == 10 ? r->first10 : r->first11;
    UINT b = m->api == 9 ? r->last9 : m->api == 10 ? r->last10 : r->last11;
    return m->revision >= a && m->revision <= b;
}
static int sdk(const Module *m, UINT d3d, UINT d3dx) {
    BOOL got = m->version(d3d, d3dx);
    BOOL want = (d3d == m->sdk && d3dx == m->revision);
    if (got != want)
        fprintf(stderr, "%s CheckVersion(%u,%u) returned %d, expected %d\n", m->name, d3d, d3dx, got, want);
    CHECK(got == want);
    return 0;
}

static int verify(Module *m) {
    CHECK(GetModuleHandleA(m->name) == m->handle);
    CHECK(m->version == (CheckVersion)(void *)GetProcAddress(m->handle, rules[m->api - 9].name));
    CHECK(!sdk(m, m->sdk, m->revision));
    CHECK(!sdk(m, m->sdk - 1, m->revision));
    CHECK(!sdk(m, m->sdk + 1, m->revision));
    CHECK(!sdk(m, m->sdk, m->revision - 1));
    CHECK(!sdk(m, m->sdk, m->revision + 1));
    CHECK(!sdk(m, 0, m->revision));
    CHECK(!sdk(m, 0xffffffffu, m->revision));
    CHECK(!sdk(m, m->sdk, 0xffffffffu));
    CHECK(!sdk(m, m->sdk | 0x80000000u, m->revision));
    CHECK(!sdk(m, m->sdk, m->revision | 0x80000000u));
    for (UINT rev = 24; rev <= 43; ++rev)
        CHECK(!sdk(m, m->sdk, rev));
    for (size_t i = 0; i < N(rules); ++i) {
        const Rule *r = &rules[i];
        int want = expected(m, r);
        SetLastError(0);
        FARPROC p = GetProcAddress(m->handle, r->name);
        DWORD last = GetLastError();
        if ((p != NULL) != want || (!want && last != ERROR_PROC_NOT_FOUND))
            fprintf(stderr, "%s %s presence %d expected %d, error %lu\n", m->name, r->name, p != NULL, want,
                    last);
        CHECK((p != NULL) == want);
        if (!want)
            CHECK(last == ERROR_PROC_NOT_FOUND);
        if (want && !strcmp(r->name, "D3DXCpuOptimizations")) {
            /* This runtime has no selectable 3DNow, SSE or SSE2 backend.
             * Wine d3dx9_36/main.c returns DWORD, while d3dx10math.h
             * defines zero as D3DX_NOT_OPTIMIZED and one as 3DNow.
             * Check the mode itself, independent of the LastError value. */
            CpuOptimizations cpu = (CpuOptimizations)(void *)p;
            CHECK(cpu(FALSE) == NOT_OPTIMIZED);
            CHECK(cpu(TRUE) == NOT_OPTIMIZED);
            CHECK(cpu(FALSE) == NOT_OPTIMIZED);
        }
    }
    return 0;
}
int main(void) {
    /* Retain each function pointer before loading its neighbors. This catches
     * shared last-loaded-version state as well as a collapsed module handle. */
    for (size_t i = 0; i < N(modules); ++i) {
        Module *m = &modules[i];
        m->handle = LoadLibraryA(m->name);
        if (!m->handle)
            fprintf(stderr, "load failed for %s\n", m->name);
        CHECK(m->handle);
        for (size_t j = 0; j < i; ++j) {
            if (modules[j].handle == m->handle)
                fprintf(stderr, "%s and %s unexpectedly share a handle\n", m->name, modules[j].name);
            CHECK(modules[j].handle != m->handle);
        }
        m->version = (CheckVersion)(void *)GetProcAddress(m->handle, rules[m->api - 9].name);
        CHECK(m->version);
    }
    for (size_t i = 0; i < N(modules); ++i)
        CHECK(!verify(&modules[i]));
    for (size_t i = N(modules); i > 0; --i) {
        Module *m = &modules[i - 1];
        HMODULE duplicate = LoadLibraryA(m->name);
        CHECK(duplicate == m->handle);
        CHECK(FreeLibrary(duplicate));
        CHECK(!sdk(m, m->sdk, m->revision));
        CHECK(FreeLibrary(m->handle));
    }
    puts("PASS d3dx_versions");
    return 0;
}
