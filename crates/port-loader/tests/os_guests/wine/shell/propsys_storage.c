// Combined x64 shell/propsys structured storage, adapter and SPS1 persistence probe.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

typedef struct object {
    void **vt;
} object;
typedef struct key {
    GUID fmt;
    ULONG id;
} key;
typedef struct prop {
    WORD vt, reserved[3];
    UINT64 value, extra;
} prop;
typedef struct spec {
    ULONG kind;
    UINT64 id;
} spec;
typedef HRESULT(WINAPI *query_t)(object *, const GUID *, object **);
typedef ULONG(WINAPI *release_t)(object *);
typedef HRESULT(WINAPI *count_t)(object *, ULONG *);
typedef HRESULT(WINAPI *value_t)(object *, const key *, prop *);
typedef HRESULT(WINAPI *commit_t)(object *);
typedef HRESULT(WINAPI *serialize_t)(object *, BYTE **, ULONG *);
typedef HRESULT(WINAPI *load_t)(object *, const BYTE *, ULONG);
#define RELEASE(obj) ((release_t)(obj)->vt[2])(obj)

int main(void) {
    HMODULE sys = LoadLibraryW(L"propsys.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(sys && shell && ole);
    BIND(ole, void, CoTaskMemFree, void *);
    BIND(sys, HRESULT, PSCreateMemoryPropertyStore, const GUID *, object **);
    BIND(sys, HRESULT, PSCreateAdapterFromPropertyStore, object *, const GUID *, object **);
    BIND(sys, HRESULT, PSCreatePropertyStoreFromPropertySetStorage, object *, DWORD, const GUID *, object **);
    BIND(sys, HRESULT, PSGetPropertyFromPropertyStorage, const BYTE *, ULONG, const key *, prop *);
    BIND(shell, HRESULT, SHPropStgCreate, object *, const GUID *, const GUID *, DWORD, DWORD, DWORD,
         object **, DWORD *);
    BIND(shell, HRESULT, SHPropStgReadMultiple, object *, DWORD, ULONG, const spec *, prop *);
    BIND(shell, HRESULT, SHPropStgWriteMultiple, object *, DWORD *, ULONG, const spec *, prop *, ULONG);

    const GUID iid_store = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
    const GUID iid_persist = {0xe318ad57, 0x0aa0, 0x450f, {0xac, 0xa5, 0x6f, 0xab, 0x71, 0x03, 0xd9, 0x17}};
    const GUID iid_sets = {0x13a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    const key first = {{0xb725f130, 0x47ef, 0x101a, {0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac}}, 42};
    object *store = NULL, *sets = NULL, *section = NULL, *wrapped = NULL, *persist = NULL;
    CHECK(PSCreateMemoryPropertyStore(&iid_store, &store) == S_OK && store);
    CHECK(PSCreateAdapterFromPropertyStore(store, &iid_sets, &sets) == S_OK && sets);
    DWORD page = 0;
    CHECK(SHPropStgCreate(sets, &first.fmt, NULL, 0, 0x12, 3, &section, &page) == (HRESULT)0x80030002 &&
          !section);
    CHECK(SHPropStgCreate(sets, &first.fmt, NULL, 0, 0x12, 4, &section, &page) == S_OK);
    CHECK(section && page == 1200);
    spec write = {0, (UINT64)L"Sample"}, read = {1, 42};
    prop value = {19, {0}, 7321, 0};
    CHECK(SHPropStgWriteMultiple(section, &page, 1, &write, &value, 42) == S_OK);
    value.value = 0;
    CHECK(SHPropStgReadMultiple(section, page, 1, &read, &value) == S_OK && value.vt == 19 &&
          value.value == 7321);
    CHECK(RELEASE(section) == 0);
    CHECK(PSCreatePropertyStoreFromPropertySetStorage(sets, 0, &iid_store, &wrapped) == S_OK && wrapped);
    ULONG count = 0;
    CHECK(((count_t)wrapped->vt[3])(wrapped, &count) == S_OK && count == 1);
    value.value = 82;
    CHECK(((value_t)wrapped->vt[6])(wrapped, &first, &value) == S_OK);
    CHECK(((value_t)store->vt[5])(store, &first, &value) == S_OK && value.value == 7321);
    CHECK(((commit_t)wrapped->vt[7])(wrapped) == S_OK);
    CHECK(((value_t)store->vt[5])(store, &first, &value) == S_OK && value.value == 82);
    CHECK(RELEASE(wrapped) == 0 && RELEASE(sets) == 0);
    CHECK(((query_t)store->vt[0])(store, &iid_persist, &persist) == S_OK && persist);
    BYTE *packet = NULL;
    ULONG n = 0;
    CHECK(((serialize_t)persist->vt[5])(persist, &packet, &n) == S_OK && packet && n > 30);
    CHECK(memcmp(packet + 4, "1SPS", 4) == 0);
    value.value = 0;
    CHECK(PSGetPropertyFromPropertyStorage(packet, n, &first, &value) == S_OK && value.value == 82);
    CHECK(FAILED(PSGetPropertyFromPropertyStorage(packet, n - 1, &first, &value)));
    CHECK(((load_t)persist->vt[4])(persist, NULL, 0) == S_OK);
    CHECK(((count_t)store->vt[3])(store, &count) == S_OK && !count);
    CHECK(((load_t)persist->vt[4])(persist, packet, n) == S_OK);
    CoTaskMemFree(packet);
    CHECK(RELEASE(persist) == 1);
    CHECK(((value_t)store->vt[5])(store, &first, &value) == S_OK && value.vt == 19 && value.value == 82);
    CHECK(RELEASE(store) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(shell) && FreeLibrary(sys));
    puts("property storage guest OK");
    puts("PASS propsys_storage");
    return 0;
}
