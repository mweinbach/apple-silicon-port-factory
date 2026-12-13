// ABI from Wine 12 include/wine/wined3d.h. Exercise the private software
// renderer with a reentrant device-parent callback and unaligned outputs.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
#define INVALID ((HRESULT)0x8876086c)
static void *created, *owner;
static ULONG (__cdecl *incref)(void *);
static ULONG (__cdecl *decref)(void *);
static unsigned callback_count;
static void __cdecl on_create(void *self, void *device) {
    if (incref(device) == 2 && decref(device) == 1) ++callback_count;
    created = device;
    owner = self;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"wined3d.dll");
    CHECK(lib);
    FN(void *, create, UINT);
    FN(ULONG, get_renderer, void);
    FN(ULONG, get_adapter_count, void *);
    FN(void *, get_adapter, void *, UINT);
    FN(UINT, calculate_format_pitch, void *, UINT, UINT);
    FN(HRESULT, device_create, void *, void *, UINT, HWND, UINT, BYTE, const UINT *, UINT, void *, void **);
    FN(HRESULT, device_begin_scene, void *);
    FN(HRESULT, device_end_scene, void *);
    FN(void *, device_get_state, void *);
    FN(UINT, state_get_feature_level, void *);
    FN(UINT, device_get_max_frame_latency, void *);
    FN(void, device_set_max_frame_latency, void *, UINT);
    FN(HRESULT, palette_create, void *, UINT, UINT, const void *, void **);
    FN(HRESULT, palette_get_entries, void *, UINT, UINT, UINT, void *);
    FN(HRESULT, palette_set_entries, void *, UINT, UINT, UINT, const void *);
    FN(ULONG, palette_decref, void *);
    incref = (void *)GetProcAddress(lib, "wined3d_device_incref");
    decref = (void *)GetProcAddress(lib, "wined3d_device_decref");
    ULONG (__cdecl *root_release)(void *) = (void *)GetProcAddress(lib, "wined3d_decref");
    CHECK(incref && decref && root_release);
    void *root = create(2);
    CHECK(root && get_renderer() == 3 && get_adapter_count(root) == 1);
    void *adapter = get_adapter(root, 0);
    CHECK(adapter && !get_adapter(root, 1));
    CHECK(calculate_format_pitch(adapter, 118, 29) == 116);
    CHECK(calculate_format_pitch(adapter, 0x31545844, 7) == 16);
    UINT levels[] = {0xb000, 0x5000};
    void *ops[] = {(void *)on_create, NULL, NULL, NULL};
    void **parent = ops;
    void *dev = (void *)(uintptr_t)0x1234;
    CHECK(FAILED(device_create(root, adapter, 1, NULL, 0, 4, levels, 1, &parent, &dev)));
    CHECK(dev == (void *)(uintptr_t)0x1234 && !callback_count);
    CHECK(device_create(root, adapter, 1, NULL, 0, 4, levels, 2, &parent, &dev) == S_OK);
    CHECK(dev && created == dev && owner == &parent && callback_count == 1);
    CHECK(root_release(root) == 1);
    CHECK(state_get_feature_level(device_get_state(dev)) == 0x5000);
    CHECK(device_end_scene(dev) == INVALID);
    CHECK(device_begin_scene(dev) == S_OK && device_begin_scene(dev) == INVALID);
    CHECK(device_end_scene(dev) == S_OK);
    device_set_max_frame_latency(dev, 5);
    CHECK(device_get_max_frame_latency(dev) == 5);
    device_set_max_frame_latency(dev, 0);
    CHECK(device_get_max_frame_latency(dev) == 3);
    unsigned char entries[] = {1,2,3,4}, result[6], two[] = {8,9};
    void *palette = NULL;
    CHECK(palette_create(dev, 1, 4, entries, &palette) == S_OK && palette);
    CHECK(palette_set_entries(palette, 0, 1, 2, two) == S_OK);
    memset(result, 0xa5, sizeof(result));
    CHECK(palette_get_entries(palette, 0, 3, 2, result + 1) == INVALID);
    CHECK(result[1] == 0xa5 && result[2] == 0xa5);
    CHECK(palette_get_entries(palette, 0, 0, 4, result + 1) == S_OK);
    CHECK(!memcmp(result, "\xa5\x01\x08\x09\x04\xa5", 6));
    CHECK(palette_decref(palette) == 0 && decref(dev) == 0);
    puts("PASS wined3d_objects");
    return 0;
}
