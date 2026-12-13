#undef _WIN32_WINNT
#include "check.h"
// No GPU is needed for effect metadata. The device exposes IUnknown
// AddRef/Release so the probe can check ownership across a pool and child.
typedef HRESULT (WINAPI *effect_fn)(const void *, SIZE_T, const char *, void *, void *, const char *,
    UINT, UINT, void *, void *, void *, void **, void **, HRESULT *);
typedef HRESULT (WINAPI *pool_fn)(const void *, SIZE_T, const char *, void *, void *, const char *,
    UINT, UINT, void *, void *, void **, void **, HRESULT *);
typedef HRESULT (WINAPI *file_fn)(const WCHAR *, void *, void *, const char *, UINT, UINT, void *,
    void *, void *, void **, void **, HRESULT *);
typedef HRESULT (WINAPI *resource_fn)(HMODULE, const char *, const char *, void *, void *, const char *,
    UINT, UINT, void *, void *, void *, void **, void **, HRESULT *);
typedef HRESULT (WINAPI *disasm_fn)(void *, BOOL, void **);
typedef HRESULT (WINAPI *desc_fn)(void *, void *);
typedef HRESULT (WINAPI *value_fn)(void *, int);
typedef void *(WINAPI *lookup_fn)(void *, const char *);
typedef void *(WINAPI *pointer_fn)(void *);
typedef ULONG (WINAPI *count_fn)(void *);
typedef HRESULT (WINAPI *pump_fn)(UINT, UINT, void **);
typedef HRESULT (WINAPI *wait_fn)(void *);
#define SLOT(p, n, t) ((t)(*(void ***)(p))[n])
#define GET(m, t, name) ((t)(void *)GetProcAddress(m, #name))
#define RELEASE(p) SLOT(p, 2, count_fn)(p)
#define SENTINEL ((void *)(UINT_PTR)0x4321)
static ULONG refs = 1;
static ULONG WINAPI device_add(void *dev) { (void)dev; return ++refs; }
static ULONG WINAPI device_release(void *dev) { (void)dev; return --refs; }
static void *methods[] = { NULL, (void *)device_add, (void *)device_release };
static void **device = methods;
static const char fx[] = "cbuffer Scene : register(b2) { float weight : COLOR0 = 2.5f; } "
    "technique10 Main { pass Draw {} }";
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryA("d3dx10_33.dll");
    HMODULE dx = LoadLibraryA("d3dx10_43.dll");
    HMODULE compiler = LoadLibraryA("d3dcompiler_47.dll");
    CHECK(old && dx && compiler);
    effect_fn create = GET(dx, effect_fn, D3DX10CreateEffectFromMemory);
    effect_fn legacy = GET(old, effect_fn, D3DX10CreateEffectFromMemory);
    pool_fn create_pool = GET(dx, pool_fn, D3DX10CreateEffectPoolFromMemory);
    disasm_fn disasm = GET(old, disasm_fn, D3DX10DisassembleEffect);
    disasm_fn modern = GET(compiler, disasm_fn, D3DDisassemble10Effect);
    file_fn file = GET(dx, file_fn, D3DX10CreateEffectFromFileW);
    resource_fn resource = GET(dx, resource_fn, D3DX10CreateEffectFromResourceA);
    pump_fn pump_create = GET(dx, pump_fn, D3DX10CreateThreadPump);
    CHECK(create && legacy && create_pool && file && resource && disasm && modern && pump_create);

    void *obj = SENTINEL, *errors = SENTINEL;
    HRESULT hr = 123;
    CHECK(create(NULL, 0, NULL, NULL, NULL, NULL, 0, 0, &device, NULL, NULL, &obj, &errors, &hr) == E_FAIL);
    CHECK(file(NULL, NULL, NULL, NULL, 0, 0, &device, NULL, NULL, &obj, &errors, NULL) == E_FAIL);
    CHECK(resource(NULL, NULL, NULL, NULL, NULL, NULL, 0, 0, &device, NULL, NULL, &obj, &errors, NULL) ==
        (HRESULT)0x88760b59);
    CHECK(obj == SENTINEL && errors == SENTINEL && hr == 123);
    CHECK(create(fx, sizeof(fx), NULL, NULL, NULL, NULL, 0, 0, &device, NULL, NULL, &obj, &errors,
        NULL) == (HRESULT)0x8876086c);
    CHECK(obj == SENTINEL && errors && errors != SENTINEL && refs == 1);
    CHECK(!RELEASE(errors));
    for (int n = 0; n < 2; ++n) {
        CHECK((n ? legacy : create)(fx, sizeof(fx), NULL, NULL, NULL, "fx_4_0", 0, 0,
            &device, NULL, NULL, &obj, &errors, &hr) == S_OK);
        CHECK(obj && !errors && hr == 123 && refs == 2);
        unsigned char unaligned[26];
        memset(unaligned, 0xa5, sizeof(unaligned));
        CHECK(SLOT(obj, 6, desc_fn)(obj, unaligned + 1) == S_OK);
        UINT desc[6];
        memcpy(desc, unaligned + 1, sizeof(desc));
        CHECK(unaligned[0] == 0xa5 && unaligned[25] == 0xa5);
        CHECK(desc[0] == 0 && desc[1] == 1u + n && desc[3] == 1 && desc[5] == 1);
        void *v = SLOT(obj, 11, lookup_fn)(obj, "color0");
        CHECK(v && SLOT(v, 0, count_fn)(v) && v == SLOT(obj, 10, lookup_fn)(obj, "weight"));
        float readback = 0;
        CHECK(SLOT(v, 26, desc_fn)(v, &readback) == S_OK && readback == 2.5f);
        CHECK(SLOT(v, 29, value_fn)(v, 7) == S_OK);
        CHECK(SLOT(v, 26, desc_fn)(v, &readback) == S_OK && readback == 7.0f);
        void *t = SLOT(obj, 13, lookup_fn)(obj, "Main");
        CHECK(t && SLOT(t, 0, count_fn)(t));
        void *pass = SLOT(t, 5, lookup_fn)(t, "Draw");
        CHECK(pass && SLOT(pass, 0, count_fn)(pass) && SLOT(pass, 7, value_fn)(pass, 0) == S_OK);

        void *text = NULL;
        CHECK((n ? disasm : modern)(obj, FALSE, &text) == S_OK && text);
        char *str = SLOT(text, 3, pointer_fn)(text);
        CHECK(str && strstr(str, "Scene") && strstr(str, "pass Draw"));
        CHECK(!RELEASE(text));
        CHECK(!RELEASE(obj) && refs == 1);
    }
    void *pool = NULL, *pump = NULL;
    CHECK(create_pool(fx, sizeof(fx), NULL, NULL, NULL, "fx_4_0", 0, 0, &device, NULL, &pool,
        &errors, NULL) == S_OK && pool);
    void *parent = SLOT(pool, 3, pointer_fn)(pool);
    CHECK(parent && SLOT(parent, 4, count_fn)(parent));
    CHECK(pump_create(1, 1, &pump) == S_OK && pump);
    CHECK(create(fx, sizeof(fx), NULL, NULL, NULL, "fx_4_1", 0, 1, &device, pool, pump, &obj,
        &errors, &hr) == S_OK && !obj);
    CHECK(SLOT(pump, 4, count_fn)(pump) == 1);
    CHECK(SLOT(pump, 5, wait_fn)(pump) == S_OK && hr == S_OK && obj && !errors);
    CHECK(!RELEASE(pump) && RELEASE(pool) == 1);
    UINT child[6];
    CHECK(SLOT(obj, 6, desc_fn)(obj, child) == S_OK);
    CHECK(child[0] == 1 && child[2] == 1 && child[4] == 1);
    CHECK(!RELEASE(obj) && refs == 1);
    puts("PASS d3dx10_effect");
    return 0;
}
