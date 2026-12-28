// Vtable callbacks, including two calls with Win64 stack arguments.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    void **methods;
} iface;
typedef struct {
    ULONGLONG words[3];
} value;
typedef struct {
    ULONGLONG kind, id;
} spec;
static unsigned calls;
static const GUID fmt = {0xb725f130, 0x47ef, 0x101a, {0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac}};
static iface storage;
static ULONG WINAPI on_release(iface *self) {
    if (self == &storage && calls == 1)
        ++calls;
    return 1;
}
static HRESULT WINAPI on_open(iface *self, const GUID *format, DWORD mode, iface **out) {
    if (!self || format != &fmt || mode != 16 || calls != 0)
        return E_FAIL;
    *out = &storage;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI on_delete(iface *self, const GUID *format) {
    if (!self || format != &fmt || calls != 2)
        return E_FAIL;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI on_create(iface *self, const GUID *format, const GUID *classid, DWORD flags, DWORD mode,
                                iface **out) {
    if (!self || format != &fmt || classid || flags != 2 || mode != 16 || calls != 3)
        return E_FAIL;
    *out = &storage;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI on_read(iface *self, ULONG count, const spec *specs, value *out) {
    if (self != &storage || count != 1 || specs->kind != 1 || out->words[0] != 0)
        return E_FAIL;
    if (specs->id == 1 && calls == 4) {
        out->words[0] = 2;
        out->words[1] = 1252;
    } else if (specs->id == 7 && calls == 5) {
        out->words[0] = 19;
        out->words[1] = 99;
    } else
        return E_FAIL;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI on_write(iface *self, ULONG count, const spec *specs, const value *values,
                               ULONG first_id) {
    if (self != &storage || count != 1 || specs->id != 7 || first_id != 11 || values->words[1] != 99 ||
        calls != 8)
        return E_FAIL;
    ++calls;
    return S_OK;
}
static HRESULT WINAPI on_stat(iface *self, void *out) {
    if (self != &storage || !out || (calls != 6 && calls != 7))
        return E_FAIL;
    memset(out, 0, 64);
    ++calls;
    return S_OK;
}
#define BIND_SLOT(name, ord, ...)                                            \
    HRESULT(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ord)))

int main(void) {
    HMODULE dll = LoadLibraryW(L"shell32.dll");
    CHECK(dll);
    BIND_SLOT(SHPropStgCreate, 685, iface *, const GUID *, const GUID *, DWORD, DWORD, DWORD, iface **,
              UINT *);
    BIND_SLOT(SHPropStgReadMultiple, 688, iface *, UINT, ULONG, const spec *, value *);
    BIND_SLOT(SHPropStgWriteMultiple, 689, iface *, UINT *, ULONG, const spec *, value *, ULONG);
    void *storage_methods[15] = {[2] = on_release, [3] = on_read, [4] = on_write, [14] = on_stat};
    void *set_methods[7] = {[3] = on_create, [4] = on_open, [5] = on_delete};
    storage.methods = storage_methods;
    iface set = {set_methods};
    iface *active = NULL;
    UINT page = 0;
    CHECK(SHPropStgCreate(&set, &fmt, NULL, 2, 16, 2, &active, &page) == S_OK);
    CHECK(calls == 5 && page == 1252 && active == &storage);
    const spec key = {1, 7};
    value data = {{123, 0, 0}};
    CHECK(SHPropStgReadMultiple(active, page, 1, &key, &data) == S_OK);
    CHECK(calls == 7 && data.words[0] == 19 && data.words[1] == 99);
    CHECK(SHPropStgWriteMultiple(active, &page, 1, &key, &data, 11) == S_OK);
    CHECK(calls == 9);
    CHECK(SHPropStgCreate(&set, &fmt, NULL, 2, 16, 5, &active, &page) == E_INVALIDARG);
    CHECK(active == NULL && calls == 9);
    CHECK(FreeLibrary(dll));
    puts("shell property guest OK");
    puts("PASS shell_property");
    return 0;
}
