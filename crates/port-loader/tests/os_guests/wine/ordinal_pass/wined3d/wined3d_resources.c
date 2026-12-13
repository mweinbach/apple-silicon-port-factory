// Mapped storage and a deferred buffer update across WineD3D's Win64 ABI.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
#define INVALID ((HRESULT)0x8876086c)
#define MAP_READ 0x80000000u
#define MAP_WRITE 0x40000000u
typedef struct { UINT row, slice; BYTE *data; } mapping;
typedef struct { UINT kind, format, samples, quality, usage, bind, access, width, height, depth, size; } desc;
static void *destroyed;
static unsigned releases;
static unsigned children;
static void WINAPI on_destroy(void *ptr) { ++releases; destroyed = ptr; }
static HRESULT __cdecl on_sub(void *self, UINT type, void *tex, UINT index, void **parent, void ***ops) {
    if (!self || type != 3 || !tex) return E_INVALIDARG;
    *parent = (void *)(uintptr_t)(index + 101);
    *ops = NULL;
    ++children;
    return S_OK;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"wined3d.dll");
    CHECK(lib);
    FN(void *, create, UINT);
    FN(void *, get_adapter, void *, UINT);
    FN(ULONG, decref, void *);
    FN(HRESULT, device_create, void *, void *, UINT, HWND, UINT, BYTE, const UINT *, UINT, void *, void **);
    FN(ULONG, device_decref, void *);
    FN(void *, device_get_immediate_context, void *);
    FN(HRESULT, buffer_create, void *, const UINT *, const void *, void *, void *, void **);
    FN(ULONG, buffer_decref, void *);
    FN(void *, buffer_get_resource, void *);
    FN(HRESULT, texture_create, void *, const desc *, UINT, UINT, UINT, const void *, void *, void *, void **);
    FN(ULONG, texture_decref, void *);
    FN(void *, texture_get_resource, void *);
    FN(void *, texture_get_sub_resource_parent, void *, UINT);
    FN(UINT, texture_set_lod, void *, UINT);
    FN(UINT, texture_get_lod, void *);
    FN(HRESULT, resource_map, void *, UINT, mapping *, const UINT *, UINT);
    FN(HRESULT, resource_unmap, void *, UINT);
    FN(UINT, resource_get_sub_resource_count, void *);
    FN(void, resource_get_desc, void *, desc *);
    FN(HRESULT, deferred_context_create, void *, void **);
    FN(void, deferred_context_destroy, void *);
    FN(HRESULT, device_context_map, void *, void *, UINT, mapping *, const UINT *, UINT);
    FN(HRESULT, device_context_unmap, void *, void *, UINT);
    FN(HRESULT, deferred_context_record_command_list, void *, BYTE, void **);
    FN(void, device_context_execute_command_list, void *, void *, BYTE);
    FN(ULONG, command_list_decref, void *);

    void *root = create(2), *dev = NULL;
    UINT level = 0x5000;
    void *callbacks[] = {NULL, NULL, NULL, (void *)on_sub};
    void **owner = callbacks;
    CHECK(root && !device_create(root, get_adapter(root, 0), 1, NULL, 0, 4, &level, 1, &owner, &dev));
    CHECK(dev && decref(root) == 1);
    void *tex = NULL, *ops[] = {(void *)on_destroy};
    desc td = {3, 118, 0, 0, 0x20000000, 0, 14, 8, 4, 1, 0};
    CHECK(!texture_create(dev, &td, 2, 3, 0x20, NULL, &td, ops, &tex));
    CHECK(children == 6 && texture_get_sub_resource_parent(tex, 4) == (void *)105);
    CHECK(texture_set_lod(tex, 9) == 0 && texture_get_lod(tex) == 2);
    void *res = texture_get_resource(tex);
    CHECK(res && resource_get_sub_resource_count(res) == 6);
    BYTE raw[sizeof(desc) + 2];
    memset(raw, 0xa5, sizeof(raw));
    resource_get_desc(res, (desc *)(void *)(raw + 1));
    desc got;
    memcpy(&got, raw + 1, sizeof(got));
    CHECK(raw[0] == 0xa5 && raw[sizeof(raw)-1] == 0xa5);
    CHECK(got.width == 8 && got.height == 4 && got.size == 352);
    UINT box[] = {1, 1, 4, 2, 0, 1};
    mapping out = {111,222,NULL};
    CHECK(resource_map(res, 6, &out, NULL, MAP_WRITE) == E_INVALIDARG && out.row == 111);
    CHECK(!resource_map(res, 4, &out, box, MAP_WRITE) && out.row == 16 && out.slice == 32);
    out.data[0] = 0xf3;
    CHECK(resource_map(res, 4, &out, NULL, MAP_READ) == INVALID);
    CHECK(!resource_unmap(res, 4));
    CHECK(!resource_map(res, 4, &out, NULL, MAP_READ) && out.data[20] == 0xf3);
    CHECK(!resource_unmap(res, 4));
    CHECK(!texture_decref(tex) && destroyed == &td && releases == 1);

    UINT bd[] = {32, 0x200, 1, 13, 0, 0};
    void *buf = NULL, *deferred = NULL, *list = NULL;
    CHECK(!buffer_create(dev, bd, NULL, &bd, ops, &buf));
    res = buffer_get_resource(buf);
    CHECK(!deferred_context_create(dev, &deferred));
    CHECK(!device_context_map(deferred, res, 0, &out, NULL, MAP_WRITE | 0x2000));
    memset(out.data, 0x6c, 32);
    CHECK(deferred_context_record_command_list(deferred, 0, &list) == INVALID && !list);
    CHECK(!device_context_unmap(deferred, res, 0));
    CHECK(!deferred_context_record_command_list(deferred, 0, &list) && list);
    deferred_context_destroy(deferred);
    CHECK(buffer_decref(buf) == 1 && releases == 1);
    CHECK(!resource_map(res, 0, &out, NULL, MAP_READ) && out.data[31] == 0);
    CHECK(!resource_unmap(res, 0));
    device_context_execute_command_list(device_get_immediate_context(dev), list, 1);
    CHECK(!resource_map(res, 0, &out, NULL, MAP_READ) && out.data[0] == 0x6c && out.data[31] == 0x6c);
    CHECK(!resource_unmap(res, 0));
    CHECK(!command_list_decref(list) && destroyed == &bd && releases == 2);
    CHECK(!device_decref(dev));
    puts("PASS wined3d_resources");
    return 0;
}
