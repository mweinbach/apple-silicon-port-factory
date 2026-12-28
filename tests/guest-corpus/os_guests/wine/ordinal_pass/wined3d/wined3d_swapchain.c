// Hidden-window NO3D presentation, mapped-buffer lifetime, and reset callbacks.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
#define GUI(module, name) \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); CHECK(p##name)
typedef struct {
    void *output;
    UINT width, height, format, count, bind, samples, quality, effect;
    HWND hwnd;
    BOOL windowed, auto_depth;
    UINT depth_format, flags, refresh;
    BOOL restore;
} chain_desc;
typedef struct { UINT row, slice; BYTE *data; } mapping;
static unsigned visits;
static HRESULT __cdecl reject_reset(void *resource) {
    if (!resource) return E_POINTER;
    ++visits;
    return E_ACCESSDENIED;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"wined3d.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(lib && user && gdi && sizeof(chain_desc) == 72);
    GUI(user, CreateWindowExW);
    GUI(user, DestroyWindow);
    GUI(user, GetDC);
    GUI(user, ReleaseDC);
    GUI(gdi, GetPixel);
    FN(void *, create, UINT);
    FN(void *, get_adapter, void *, UINT);
    FN(void *, adapter_get_output, void *, UINT);
    FN(ULONG, decref, void *);
    FN(HRESULT, device_create, void *, void *, UINT, HWND, UINT, BYTE, const UINT *, UINT, void *, void **);
    FN(ULONG, device_decref, void *);
    FN(HRESULT, device_reset, void *, const chain_desc *, void *, void *, BOOL);
    FN(HRESULT, swapchain_create, void *, const chain_desc *, void *, void *, void *, void **);
    FN(HRESULT, swapchain_resize_buffers, void *, UINT, UINT, UINT, UINT, UINT, UINT, UINT);
    FN(HRESULT, swapchain_present, void *, const RECT *, const RECT *, HWND, UINT, UINT);
    FN(ULONG, swapchain_decref, void *);
    FN(void *, swapchain_get_back_buffer, void *, UINT);
    FN(void *, swapchain_get_front_buffer, void *);
    FN(void *, swapchain_get_state, void *);
    FN(void, swapchain_state_get_size, void *, UINT *, UINT *);
    FN(void *, texture_get_resource, void *);
    FN(HRESULT, resource_map, void *, UINT, mapping *, const UINT *, UINT);
    FN(HRESULT, resource_unmap, void *, UINT);

    HWND hwnd = pCreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 16, 8, NULL, NULL, NULL, NULL);
    CHECK(hwnd);
    void *root = create(2), *dev = NULL, *chain = NULL;
    void *adapter = get_adapter(root, 0);
    UINT level = 0x5000;
    CHECK(root && adapter && device_create(root, adapter, 1, hwnd, 0, 4, &level, 1, NULL, &dev) == S_OK);
    chain_desc desc = {adapter_get_output(adapter, 0), 16, 8, 118, 1, 0x20, 0, 0, 0,
                       hwnd, TRUE, FALSE, 0, 0x10001, 0, FALSE};
    CHECK(desc.output && swapchain_create(dev, &desc, NULL, NULL, NULL, &chain) == S_OK && chain);
    void *state = swapchain_get_state(chain);
    void *back = texture_get_resource(swapchain_get_back_buffer(chain, 0));
    void *front = texture_get_resource(swapchain_get_front_buffer(chain));
    CHECK(back && front && front != back && state);
    mapping m = {0};
    CHECK(resource_map(back, 0, &m, NULL, 0x40000000) == S_OK);
    CHECK(m.row == 64 && m.slice == 512 && m.data);
    *(DWORD *)(m.data + 3*m.row + 8) = 0xffcd2081u;
    CHECK(swapchain_resize_buffers(chain, 0, 4, 4, 118, 0, 0, 0) == (HRESULT)0x887601ae);
    CHECK(resource_unmap(back, 0) == S_OK);
    RECT bad = {-1, 0, 8, 8};
    CHECK(FAILED(swapchain_present(chain, &bad, NULL, NULL, 0, 0)));
    CHECK(swapchain_present(chain, NULL, NULL, NULL, 0, 0) == S_OK);
    CHECK(resource_map(front, 0, &m, NULL, 0x80000000) == S_OK);
    CHECK(*(DWORD *)(m.data + 3*m.row + 8) == 0xffcd2081u);
    CHECK(resource_unmap(front, 0) == S_OK);
    HDC dc = pGetDC(hwnd);
    CHECK(dc && pGetPixel(dc, 2, 3) == RGB(0xcd, 0x20, 0x81));
    CHECK(pReleaseDC(hwnd, dc));
    CHECK(device_reset(dev, &desc, NULL, reject_reset, TRUE) == E_ACCESSDENIED && visits == 1);
    CHECK(swapchain_resize_buffers(chain, 0, 4, 4, 118, 0, 0, 0) == S_OK);
    UINT w = 0, h = 0;
    swapchain_state_get_size(state, &w, &h);
    CHECK(w == 4 && h == 4);
    CHECK(swapchain_decref(chain) == 0 && device_decref(dev) == 0 && decref(root) == 0);
    CHECK(pDestroyWindow(hwnd));
    puts("PASS wined3d_swapchain");
    return 0;
}
