// DXGI device layer ABI + shared KMT handles. No GPU submissions.
#undef _WIN32_WINNT
#include "check.h"
typedef LONG (WINAPI *packet_fn)(void *);
typedef HRESULT (WINAPI *layers_fn)(const void *, UINT);
typedef HRESULT (WINAPI *register_fn)(void);
typedef HRESULT (WINAPI *create_fn)(void *, void *, UINT, const UINT *, UINT, void **);
typedef HRESULT (WINAPI *dxgi_fn)(HMODULE, void *, void *, UINT, const UINT *, UINT, void **);
#define LOAD(mod, name, t) ((t)(void *)GetProcAddress(mod, #name))
#define INVALID ((LONG)0xc000000d)
static int check_device(HMODULE d, HMODULE g) {
    packet_fn enumerate = LOAD(g, D3DKMTEnumAdapters, packet_fn);
    packet_fn create = LOAD(d, D3DKMTCreateDevice, packet_fn);
    packet_fn query = LOAD(d, D3DKMTGetDeviceState, packet_fn);
    packet_fn destroy = LOAD(g, D3DKMTDestroyDevice, packet_fn);
    packet_fn close = LOAD(d, D3DKMTCloseAdapter, packet_fn);
    packet_fn new_ctx = LOAD(d, D3DKMTCreateContext, packet_fn);
    packet_fn free_ctx = LOAD(d, D3DKMTDestroyContext, packet_fn);
    packet_fn set_priority = LOAD(d, D3DKMTSetContextSchedulingPriority, packet_fn);
    packet_fn get_priority = LOAD(d, D3DKMTGetContextSchedulingPriority, packet_fn);
    CHECK(new_ctx && free_ctx && set_priority && get_priority);
    CHECK(create && enumerate && query && destroy && close);
    CHECK(!GetProcAddress(d, "D3DKMTEnumAdapters"));
    CHECK(create(NULL) == INVALID && query(NULL) == INVALID && close(NULL) == INVALID);
    UINT list[1 + 16 * 5] = {0};
    CHECK(enumerate(list) == 0);
    if (list[0]) {
        UINT desc[16] = {list[1]};
        desc[3] = 0xdeadbeef;
        CHECK(create(desc) == 0 && desc[3] && desc[3] != 0xdeadbeef);
        UINT state[] = {desc[3], 1, 0xdeadbeef, 0xbad0cafe};
        CHECK(query(state) == 0 && state[2] == 1 && state[3] == 0xbad0cafe);
        UINT context[25] = { desc[3] };
        context[24] = 0xbad0cafe;
        CHECK(new_ctx(context) == 0 && context[8] && context[12] > 0 && context[24] == 0xbad0cafe);
        INT priority[] = { (INT)context[8], -2 };
        CHECK(set_priority(priority) == 0);
        priority[1] = 8;
        CHECK(set_priority(priority) == INVALID);
        CHECK(get_priority(priority) == 0 && priority[1] == -2);
        CHECK(free_ctx(priority) == 0);
        CHECK(get_priority(priority) == INVALID && priority[1] == -2);
        CHECK(destroy(state) == 0);
        state[2] = 0xdeadbeef;
        CHECK(query(state) == INVALID && state[2] == 0xdeadbeef);
        CHECK(close(list + 1) == 0);
    }
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE d = LoadLibraryA("d3d11.dll"), x = LoadLibraryA("dxgi.dll"), g = LoadLibraryA("gdi32.dll");
    CHECK(d && x && g);
    register_fn reg = LOAD(d, D3D11CoreRegisterLayers, register_fn);
    create_fn device = LOAD(d, D3D11CoreCreateDevice, create_fn);
    layers_fn layers = LOAD(x, DXGID3D10RegisterLayers, layers_fn);
    dxgi_fn create = LOAD(x, DXGID3D10CreateDevice, dxgi_fn);
    CHECK(reg && device && layers && create);
    CHECK(layers(NULL, 0) == S_OK && layers(NULL, 1) == E_INVALIDARG);
    CHECK(reg() == S_OK && reg() == S_OK);
    UINT level = 0xa100;
    void *sentinel = (void *)(UINT_PTR)0x1234, *out = sentinel;
    CHECK(create(NULL, NULL, NULL, 0, &level, 1, &out) == E_FAIL && out == sentinel);
    CHECK(create(d, NULL, NULL, 0, &level, 1, &out) == E_INVALIDARG && !out);
    out = sentinel;
    CHECK(device(NULL, NULL, 0, &level, 1, &out) == E_INVALIDARG && !out);
    CHECK(!check_device(d, g));
    puts("PASS d3dx10_core");
    return 0;
}
