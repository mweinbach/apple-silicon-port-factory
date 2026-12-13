// Guest ABI checks for property enum objects and distinct VARIANT/PROPVARIANT conversions.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)
typedef struct iface {
    void **v;
} iface;
typedef struct value {
    WORD vt, r[3];
    UINT64 bits, extra;
} value;
typedef HRESULT(WINAPI *list_t)(iface *, const GUID *, iface **);
typedef HRESULT(WINAPI *number_t)(iface *, ULONG *);
typedef HRESULT(WINAPI *find_t)(iface *, const value *, ULONG *);
typedef HRESULT(WINAPI *get_t)(iface *, ULONG, const GUID *, iface **);
typedef HRESULT(WINAPI *value_t)(iface *, value *);
typedef HRESULT(WINAPI *label_t)(iface *, WCHAR **);
typedef HRESULT(WINAPI *format_t)(iface *, const value *, ULONG, WCHAR **);
typedef ULONG(WINAPI *release_t)(iface *);
#define RELEASE(obj) ((release_t)(obj)->v[2])(obj)

int main(void) {
    HMODULE dll = LoadLibraryW(L"propsys.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(dll && ole && sizeof(value) == 24);
    BIND(ole, void, CoTaskMemFree, void *);
    BIND(dll, HRESULT, PSGetPropertyDescriptionByName, const WCHAR *, const GUID *, iface **);
    BIND(dll, int, VariantCompare, const value *, const value *);
    BIND(dll, HRESULT, VariantToString, const value *, WCHAR *, UINT);
    BIND(dll, HRESULT, PropVariantToString, const value *, WCHAR *, UINT);
    BIND(dll, HRESULT, InitVariantFromBuffer, const void *, DWORD, value *);
    BIND(dll, HRESULT, PropVariantToGUID, const value *, GUID *);
    BIND(dll, void, ClearVariantArray, value *, ULONG);
    const GUID desc_id = {0x6f79d558, 0x3e96, 0x4549, {0xa1, 0xd1, 0x7d, 0x75, 0xd2, 0x28, 0x88, 0x14}};
    const GUID list_id = {0xa99400f4, 0x3d84, 0x4557, {0x94, 0xba, 0x12, 0x42, 0xfb, 0x2c, 0xc9, 0xa6}};
    const GUID type_id = {0x9b6e051c, 0x5ddd, 0x4321, {0x90, 0x70, 0xfe, 0x2a, 0xcb, 0x55, 0xe7, 0x94}};
    iface *desc = NULL, *list = NULL, *item = NULL;
    value rating = {19, {0}, 38, 0}, signed_number = {3, {0}, 0xffffffff, 0};
    WCHAR *text = NULL, shortbuf[2] = {1, 1};
    CHECK(VariantCompare(&rating, &signed_number) == 1 && VariantCompare(&signed_number, &rating) == -1);
    CHECK(VariantToString(&rating, shortbuf, 2) == (HRESULT)0x8007007a && shortbuf[0] == 0);
    CHECK(PropVariantToString(&rating, shortbuf, 2) == (HRESULT)0x8007007a && !wcscmp(shortbuf, L"3"));
    CHECK(PSGetPropertyDescriptionByName(L"System.Rating", &desc_id, &desc) == S_OK && desc);
    CHECK(((format_t)desc->v[22])(desc, &rating, 0, &text) == S_OK && !wcscmp(text, L"3 Stars"));
    CoTaskMemFree(text);
    CHECK(((list_t)desc->v[20])(desc, &list_id, &list) == S_OK && list);
    CHECK(RELEASE(desc) == 0);
    ULONG count = 0, index = 0;
    CHECK(((number_t)list->v[3])(list, &count) == S_OK && count == 5);
    CHECK(((find_t)list->v[6])(list, &rating, &index) == S_OK && index == 2);
    CHECK(((get_t)list->v[4])(list, index, &type_id, &item) == S_OK && item);
    CHECK(RELEASE(list) == 0);
    value result = {0};
    CHECK(((value_t)item->v[5])(item, &result) == S_OK && result.vt == 19 && result.bits == 38);
    CHECK(((value_t)item->v[6])(item, &result) == S_OK && result.vt == 19 && result.bits == 50);
    text = (WCHAR *)(UINT_PTR)1;
    CHECK(FAILED(((label_t)item->v[8])(item, &text)) && !text);
    CHECK(((label_t)item->v[7])(item, &text) == S_OK && text);
    CHECK(RELEASE(item) == 0 && !wcscmp(text, L"3 Stars"));
    CoTaskMemFree(text);
    GUID copied = {0};
    CHECK(InitVariantFromBuffer(&desc_id, 16, &result) == S_OK);
    CHECK(PropVariantToGUID(&result, &copied) == S_OK && !memcmp(&copied, &desc_id, sizeof(GUID)));
    ClearVariantArray(&result, 1);
    CHECK(result.vt == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(dll));
    puts("propsys typed enumeration guest OK");
    puts("PASS propsys_enum");
    return 0;
}
