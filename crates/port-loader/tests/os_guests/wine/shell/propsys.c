// Dynamic propsys bindings. Build with the port-loader os_guests include directory.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

typedef struct iface {
    void **vtbl;
} iface;
typedef HRESULT(WINAPI *get_count_t)(iface *, UINT *);
typedef HRESULT(WINAPI *get_at_t)(iface *, UINT, const GUID *, iface **);
typedef HRESULT(WINAPI *get_flags_t)(iface *, DWORD *);
typedef HRESULT(WINAPI *get_name_t)(iface *, LPWSTR *);
typedef ULONG(WINAPI *release_t)(iface *);

int main(void) {
    HMODULE dll = LoadLibraryW(L"propsys.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(dll && ole);
    BIND(ole, void, CoTaskMemFree, void *);
    BIND(dll, void, GetProxyDllInfo, const void ***, const GUID **);
    BIND(dll, HRESULT, InitPropVariantFromInt32Vector, const LONG *, ULONG, void *);
    BIND(dll, HRESULT, PropVariantToInt32Vector, const void *, LONG *, ULONG, ULONG *);
    BIND(dll, HRESULT, PropVariantToStringAlloc, const void *, LPWSTR *);
    BIND(dll, void, ClearPropVariantArray, void *, ULONG);
    BIND(dll, HRESULT, InitVariantFromBooleanArray, const BOOL *, ULONG, void *);
    BIND(dll, HRESULT, VariantToBooleanArrayAlloc, const void *, BOOL **, ULONG *);
    BIND(dll, void, ClearVariantArray, void *, ULONG);
    BIND(dll, double, VariantToDoubleWithDefault, const void *, double);
    BIND(dll, HRESULT, PSGetPropertyDescriptionListFromString, LPCWSTR, const GUID *, iface **);

    CHECK((void *)GetProxyDllInfo == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(3)));
    const void **files = NULL;
    const GUID *clsid = NULL;
    GetProxyDllInfo(&files, &clsid);
    CHECK(clsid && clsid->Data1 == 0xf562a2c8 && files && !*files);

    BYTE raw[25] = {0};
    BYTE *value = raw + 1;
    LONG source[] = {3, 1, 4};
    LONG result[] = {-1, -1, -1};
    ULONG count = 88;
    CHECK(InitPropVariantFromInt32Vector(source, 3, value) == S_OK);
    source[0] = -99;
    CHECK(PropVariantToInt32Vector(value, result, 2, &count) == (HRESULT)0x80028016);
    CHECK(count == 0 && result[0] == -1);
    CHECK(PropVariantToInt32Vector(value, result, 3, &count) == S_OK);
    CHECK(count == 3 && result[0] == 3 && result[1] == 1 && result[2] == 4);
    LPWSTR text = NULL;
    CHECK(PropVariantToStringAlloc(value, &text) == S_OK);
    ClearPropVariantArray(value, 1);
    CHECK(text && wcscmp(text, L"3; 1; 4") == 0);
    CoTaskMemFree(text);
    CHECK(VariantToDoubleWithDefault(value, 12.25) == 12.25);

    const BOOL bools[] = {0, 7, -8};
    BOOL *copy = NULL;
    CHECK(InitVariantFromBooleanArray(bools, 3, value) == S_OK);
    CHECK(VariantToBooleanArrayAlloc(value, &copy, &count) == S_OK);
    ClearVariantArray(value, 1);
    CHECK(copy && count == 3 && !copy[0] && copy[1] && copy[2]);
    CoTaskMemFree(copy);

    const GUID list_iid = {0x1f9fc1d0, 0xc39b, 0x4b26, {0x81, 0x7f, 0x01, 0x19, 0x67, 0xd3, 0x44, 0x0e}};
    const GUID desc_iid = {0x6f79d558, 0x3e96, 0x4549, {0xa1, 0xd1, 0x7d, 0x75, 0xd2, 0x28, 0x88, 0x14}};
    iface *list = NULL, *desc = NULL;
    CHECK(PSGetPropertyDescriptionListFromString(L"prop:/System.Title;System.Size", &list_iid, &list) ==
          S_OK);
    CHECK(list);
    UINT n = 0;
    CHECK(((get_count_t)list->vtbl[3])(list, &n) == S_OK && n == 2);
    CHECK(((get_at_t)list->vtbl[4])(list, 0, &desc_iid, &desc) == S_OK && desc);
    ((release_t)list->vtbl[2])(list);
    DWORD flags = 0;
    CHECK(((get_flags_t)desc->vtbl[9])(desc, &flags) == S_OK && (flags & 2));
    CHECK(((get_name_t)desc->vtbl[4])(desc, &text) == S_OK);
    ((release_t)desc->vtbl[2])(desc);
    CHECK(text && wcscmp(text, L"System.Title") == 0);
    CoTaskMemFree(text);
    CHECK(FreeLibrary(ole) && FreeLibrary(dll));
    puts("propsys guest OK");
    puts("PASS propsys");
    return 0;
}
