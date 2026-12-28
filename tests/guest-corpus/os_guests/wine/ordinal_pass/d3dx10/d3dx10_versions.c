#undef _WIN32_WINNT
// Dynamic calls through each SDK's own export table. Signed ps_4_0 with one ret.
#include "check.h"
typedef HRESULT (WINAPI *reflect_fn)(const void *, SIZE_T, const GUID *, void **);
typedef HRESULT (WINAPI *old_reflect_fn)(const void *, SIZE_T, void **);
typedef HRESULT (WINAPI *old_disasm_fn)(const void *, SIZE_T, BOOL, const char *, void **);
typedef HRESULT (WINAPI *get_uint_fn)(void *, UINT *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const char *(WINAPI *bytes_fn)(void *);
typedef void (WINAPI *mute_fn)(void);
typedef BYTE (WINAPI *inject_fn)(UINT_PTR, UINT_PTR, UINT_PTR);
typedef UINT (WINAPI *level_fn)(void *);
typedef HRESULT (WINAPI *device_fn)(void *, UINT, HMODULE, UINT, void **);
typedef HRESULT (WINAPI *swap_fn)(void *, UINT, HMODULE, UINT, void *, void **, void **);
#define SLOT(p, n, type) ((type)(*(void ***)(p))[n])
#define GET(t, name) ((t)(void *)GetProcAddress(mod, #name))
static const GUID ids[] = {
    {0x17f27486,0xa342,0x4d10,{0x88,0x42,0xab,0x08,0x74,0xe7,0xf6,0x70}},
    {0x0a233719,0x3960,0x4578,{0x9d,0x7c,0x20,0x3b,0x8b,0x1d,0x9c,0xc1}},
    {0x8d536ca1,0x0cca,0x4956,{0xa8,0x37,0x78,0x69,0x63,0x75,0x55,0x84}},
};
static const DWORD program[] = {
    0x43425844,0x4e260eb1,0x229fa3ce,0x2c64d6b3,0xe8c71aea,
    1,56,1,36,0x52444853,12,0x40,3,0x0100003e
};
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    char name[40];
    for (int sdk = 33; sdk <= 47; ++sdk) {
        if (sdk == 44 || sdk == 45) continue;
        snprintf(name, sizeof(name), "d3dcompiler_%d.dll", sdk);
        HMODULE mod = LoadLibraryA(name);
        CHECK(mod);
        mute_fn mute = GET(mute_fn, DebugSetMute);
        inject_fn inject = GET(inject_fn, D3DReturnFailure1);
        CHECK(mute && !!inject == (sdk >= 38));
        SetLastError(0xabcdef01u);
        mute();
        if (inject) {
            CHECK(!inject(0, 0, 0));
            CHECK(!inject(~(UINT_PTR)0, 1, 0xdeadbeefu));
        }
        CHECK(GetLastError() == 0xabcdef01u);
    }
    for (int sdk = 40; sdk <= 46; ++sdk) {
        if (sdk == 44 || sdk == 45) continue;
        snprintf(name, sizeof(name), "d3dcompiler_%d.dll", sdk);
        HMODULE mod = LoadLibraryA(name);
        CHECK(mod && GetProcAddress(mod, "D3DCompile"));
        CHECK(!!GetProcAddress(mod, "D3DCreateBlob") == (sdk >= 43));
        CHECK(!!GetProcAddress(mod, "D3DCompile2") == (sdk >= 46));
        CHECK(!GetProcAddress(mod, "D3DCreateFunctionLinkingGraph"));
        CHECK(!GetProcAddress(mod, "D3DCreateLinker"));
        CHECK(!GetProcAddress(mod, "D3DLoadModule"));
        reflect_fn reflect = GET(reflect_fn, D3DReflect);
        CHECK(reflect);
        int expected = sdk < 43 ? 0 : (sdk == 43 ? 1 : 2);
        for (int n = 0; n < 3; ++n) {
            void *obj = (void *)(UINT_PTR)0xdead;
            HRESULT hr = reflect(program, sizeof(program), ids+n, &obj);
            if (n != expected) {
                CHECK(hr == E_NOINTERFACE && !obj);
                continue;
            }
            CHECK(hr == S_OK && obj);
            CHECK(!SLOT(obj, 2, release_fn)(obj));
        }
    }
    for (int sdk = 33; sdk <= 43; ++sdk) {
        snprintf(name, sizeof(name), "d3dx10_%d.dll", sdk);
        HMODULE mod = LoadLibraryA(name);
        CHECK(mod);
        level_fn level = GET(level_fn, D3DX10GetDriverLevel);
        CHECK(!!level == (sdk <= 37));
        if (level) {
            DWORD unused = 0xdeadbeef;
            CHECK(level(NULL) == 1000 && level(&unused) == 1000 && unused == 0xdeadbeef);
        }
        device_fn create = GET(device_fn, D3DX10CreateDevice);
        swap_fn swap = GET(swap_fn, D3DX10CreateDeviceAndSwapChain);
        old_reflect_fn reflect = GET(old_reflect_fn, D3DX10ReflectShader);
        old_disasm_fn disasm = GET(old_disasm_fn, D3DX10DisassembleShader);
        CHECK(!!create == (sdk >= 35) && !!swap == (sdk >= 35));
        CHECK(!!reflect == (sdk <= 39) && !!disasm == (sdk <= 39));
        void *obj = (void *)(UINT_PTR)0x1234, *chain = obj;
        if (create) {
            CHECK(create(NULL, 0xffffffff, NULL, 0, &obj) == E_INVALIDARG && !obj);
            CHECK(swap(NULL, 0, NULL, 0, NULL, &chain, &obj) == E_INVALIDARG && !chain && !obj);
        }
        if (reflect) {
            CHECK(reflect(program, sizeof(program)-1, &obj) == E_INVALIDARG && !obj);
            CHECK(reflect(program, sizeof(program), &obj) == S_OK && obj);
            UINT count = 99;
            CHECK(SLOT(obj, 11, get_uint_fn)(obj, &count) == S_OK && count == 0);
            CHECK(!SLOT(obj, 2, release_fn)(obj));
            CHECK(disasm(program, sizeof(program), FALSE, "sdk", &obj) == S_OK && obj);
            const char *s = SLOT(obj, 3, bytes_fn)(obj);
            CHECK(s && strstr(s, "sdk") && strstr(s, "ps_4_0"));
            CHECK(!SLOT(obj, 2, release_fn)(obj));
        }
    }
    puts("PASS d3dx10_versions");
    return 0;
}
