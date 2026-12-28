#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT (WINAPI *graph_fn)(UINT, void **);
typedef HRESULT (WINAPI *linker_fn)(void **);
typedef HRESULT (WINAPI *module_fn)(const void *, SIZE_T, void **);
typedef HRESULT (WINAPI *signature_fn)(void *, const void *, UINT, void **);
typedef HRESULT (WINAPI *instance_fn)(void *, void **, void **);
typedef HRESULT (WINAPI *pass_fn)(void *, void *, INT, void *, INT);
typedef HRESULT (WINAPI *swizzle_fn)(void *, void *, INT, const char *, void *, INT, const char *);
typedef HRESULT (WINAPI *generate_fn)(void *, UINT, void **);
typedef HRESULT (WINAPI *bind_fn)(void *, UINT, UINT, UINT);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const char *(WINAPI *data_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define RELEASE(x) CHECK(!SLOT(x,2,release_fn)(x))
#define SENTINEL ((void *)(UINT_PTR)0x4444)
struct parameter {
    const char *name, *semantic;
    UINT kind, cls, rows, columns, interpolation, flags, registers[4];
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE h = LoadLibraryA("d3dcompiler_47.dll");
    HMODULE old = LoadLibraryA("d3dcompiler_46.dll");
    CHECK(h && old && !GetProcAddress(old, "D3DCreateFunctionLinkingGraph"));
    graph_fn graph = (graph_fn)(void *)GetProcAddress(h, "D3DCreateFunctionLinkingGraph");
    linker_fn linker = (linker_fn)(void *)GetProcAddress(h, "D3DCreateLinker");
    module_fn load = (module_fn)(void *)GetProcAddress(h, "D3DLoadModule");
    CHECK(graph && linker && load && GetProcAddress(h, "D3DReflectLibrary"));

    void *g = SENTINEL, *l = SENTINEL, *module = SENTINEL;
    CHECK(graph(1, &g) == E_INVALIDARG && g == SENTINEL);
    CHECK(linker(NULL) == E_INVALIDARG);
    BYTE junk[48] = {0};
    CHECK(load(junk, sizeof junk, &module) == E_FAIL && module == SENTINEL);
    CHECK(linker(&l) == S_OK && l);
    CHECK(graph(0, &g) == S_OK && g);
    char name[] = "value";
    struct parameter p = { name, "COLOR0", 3, 1, 1, 4, 0, 1, {0} };
    BYTE packed[sizeof(p) + 1];
    memcpy(packed + 1, &p, sizeof p);
    void *src = NULL, *dst = NULL, *errors = NULL;
    CHECK(SLOT(g,4,signature_fn)(g, packed + 1, 1, &src) == S_OK && src);
    name[0] = 'X';
    p.semantic = "SV_Target";
    p.flags = 2;
    CHECK(SLOT(g,5,signature_fn)(g, &p, 1, &dst) == S_OK && dst);
    CHECK(SLOT(g,3,instance_fn)(g, &module, &errors) == E_FAIL && !module && errors);
    CHECK(strstr(SLOT(errors,3,data_fn)(errors), "unassigned"));
    RELEASE(errors);
    CHECK(SLOT(g,7,pass_fn)(g, src, -1, dst, 0) == E_INVALIDARG);
    CHECK(SLOT(g,8,swizzle_fn)(g, src, 0, "bgra", dst, 0, "xyzw") == S_OK);
    CHECK(SLOT(g,7,pass_fn)(g, src, 0, dst, 0) == E_INVALIDARG);
    RELEASE(src);
    RELEASE(dst);
    void *hlsl = SENTINEL;
    CHECK(SLOT(g,10,generate_fn)(g, 1, &hlsl) == E_INVALIDARG && hlsl == SENTINEL);
    CHECK(SLOT(g,10,generate_fn)(g, 0, &hlsl) == S_OK && hlsl);
    const char *text = SLOT(hlsl,3,data_fn)(hlsl);
    CHECK(strstr(text, "COLOR0") && strstr(text, "SV_Target") && strstr(text, "_value.zyxw"));
    RELEASE(hlsl);
    CHECK(SLOT(g,3,instance_fn)(g, &module, &errors) == S_OK && module && !errors);
    RELEASE(g);
    CHECK(SLOT(module,3,bind_fn)(module, 0, 1, 4) == E_FAIL);
    CHECK(SLOT(module,5,bind_fn)(module, 0, 1, 1) == S_FALSE);
    RELEASE(module);
    RELEASE(l);
    puts("PASS d3dx10_linker");
    return 0;
}
