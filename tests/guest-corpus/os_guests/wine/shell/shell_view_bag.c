// Win64 view state and in-memory property bag integration.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

typedef struct object {
    void **vt;
} object;
typedef struct variant {
    WORD vt, reserved[3];
    UINT64 value, extra;
} variant;
typedef HRESULT(WINAPI *query_t)(object *, const GUID *, object **);
typedef ULONG(WINAPI *release_t)(object *);
typedef HRESULT(WINAPI *write_t)(object *, LPCWSTR, const variant *);
typedef HRESULT(WINAPI *save_t)(object *, object *, BOOL);
typedef HRESULT(WINAPI *load_t)(object *, object *);
typedef HRESULT(WINAPI *seek_t)(object *, LONGLONG, DWORD, ULONGLONG *);
#define RELEASE(obj) ((release_t)(obj)->vt[2])(obj)
#define PUT(obj, v) ((write_t)(obj)->vt[4])(obj, L"Mode", &v)

int main(void) {
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    HMODULE sys = LoadLibraryW(L"propsys.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && sys && ole);
    BIND(shell, HRESULT, SHGetViewStatePropertyBag, const BYTE *, LPCWSTR, DWORD, const GUID *, object **);
    CHECK((void *)SHGetViewStatePropertyBag == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(515)));
    HRESULT(WINAPI * read_long)(object *, LPCWSTR, LONG *) =
        (void *)GetProcAddress(shell, MAKEINTRESOURCEA(496));
    CHECK(read_long != NULL);
    BIND(sys, HRESULT, PSCreateMemoryPropertyStore, const GUID *, object **);
    BIND(ole, HRESULT, CreateStreamOnHGlobal, void *, BOOL, object **);

    const GUID bag_id = {0x55272a00, 0x42cb, 0x11ce, {0x81, 0x35, 0, 0xaa, 0, 0x4b, 0xb8, 0x51}};
    const GUID stream_id = {0x109, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    const BYTE parent[] = {4, 0, 0xfe, 1, 0, 0};
    const BYTE child[] = {4, 0, 0xfe, 1, 4, 0, 0xfe, 2, 0, 0};
    const WCHAR *name = L"GuestFolder-243FF70E";
    object *folder = NULL, *inherit = NULL, *local = NULL;
    CHECK(SHGetViewStatePropertyBag(child, name, 9, &bag_id, &folder) == E_INVALIDARG && folder == NULL);
    CHECK(SHGetViewStatePropertyBag(child, name, 5, &bag_id, &folder) == S_OK && folder);
    CHECK(SHGetViewStatePropertyBag(child, name, 0x80000005, &bag_id, &local) == S_OK && local);
    CHECK(SHGetViewStatePropertyBag(parent, name, 17, &bag_id, &inherit) == S_OK && inherit);
    LONG mode = 0;
    variant v = {3, {0}, 27, 0};
    CHECK(PUT(inherit, v) == S_OK);
    CHECK(RELEASE(inherit) == 0);
    CHECK(read_long(folder, L"Mode", &mode) == S_OK && mode == 27);
    CHECK(FAILED(read_long(local, L"Mode", &mode)));
    v.value = 45;
    CHECK(PUT(folder, v) == S_OK);
    CHECK(RELEASE(folder) == 0);
    CHECK(read_long(local, L"Mode", &mode) == S_OK && mode == 45);
    CHECK(RELEASE(local) == 0);

    object *store = NULL, *persist = NULL, *stm = NULL;
    CHECK(PSCreateMemoryPropertyStore(&bag_id, &store) == S_OK && store);
    CHECK(((query_t)store->vt[0])(store, &stream_id, &persist) == S_OK && persist);
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stm) == S_OK && stm);
    CHECK(PUT(store, v) == S_OK);
    CHECK(((save_t)persist->vt[6])(persist, stm, TRUE) == S_OK);
    v.value = 88;
    CHECK(PUT(store, v) == S_OK);
    CHECK(read_long(store, L"Mode", &mode) == S_OK && mode == 88);
    CHECK(((seek_t)stm->vt[5])(stm, 0, 0, NULL) == S_OK);
    CHECK(((load_t)persist->vt[5])(persist, stm) == S_OK);
    CHECK(RELEASE(stm) == 0);
    CHECK(read_long(store, L"Mode", &mode) == S_OK && mode == 45);
    CHECK(RELEASE(persist) == 1 && RELEASE(store) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(sys) && FreeLibrary(shell));
    puts("view bag guest OK");
    puts("PASS shell_view_bag");
    return 0;
}
