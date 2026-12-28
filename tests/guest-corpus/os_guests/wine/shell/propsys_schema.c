// x64 .propdesc guest. Uses only its own unique temporary file.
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
typedef ULONG(WINAPI *release_t)(object *);
typedef HRESULT(WINAPI *number_t)(object *, ULONG *);
typedef HRESULT(WINAPI *string_t)(object *, WCHAR **);
typedef HRESULT(WINAPI *relative_t)(object *, prop *, prop *, WCHAR **, WCHAR **);
#define RELEASE(obj) ((release_t)(obj)->vt[2])(obj)
#define XML(label)                                                                                       \
    "<schema xmlns='http://schemas.microsoft.com/windows/2006/propertydescription' schemaVersion='1.0'>" \
    "<propertyDescriptionList publisher='Sample' product='Editor'>"                                      \
    "<propertyDescription formatID='{f9cbb9ef-f9bf-4cbb-b44a-8791b67b489a}' propID='37' "                \
    "name='Sample.Editor.Count'>"                                                                        \
    "<searchInfo isColumn='true' isColumnSparse='false' columnIndexType='OnDisk' maxSize='8'/>"          \
    "<labelInfo label='" label "' invitationText='Set count'/>"                                          \
    "<typeInfo type='UInt32' isViewable='true'/>"                                                        \
    "<displayInfo relativeDescriptionType='Count' defaultColumnWidth='17'/>"                             \
    "</propertyDescription></propertyDescriptionList></schema>"

static int write_schema(const WCHAR *file, const char *text) {
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return 0;
    DWORD n = 0, len = (DWORD)strlen(text);
    BOOL wrote = WriteFile(h, text, len, &n, NULL);
    return CloseHandle(h) && wrote && n == len;
}

int main(void) {
    HMODULE sys = LoadLibraryW(L"propsys.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(sys && ole);
    BIND(ole, HRESULT, CoInitialize, void *);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, void, CoTaskMemFree, void *);
    BIND(sys, HRESULT, PSRegisterPropertySchema, const WCHAR *);
    BIND(sys, HRESULT, PSUnregisterPropertySchema, const WCHAR *);
    BIND(sys, HRESULT, PSRefreshPropertySchema, void);
    BIND(sys, HRESULT, PSGetPropertyKeyFromName, const WCHAR *, key *);
    BIND(sys, HRESULT, PSGetPropertyDescription, const key *, const GUID *, object **);
    BIND(sys, HRESULT, PSEnumeratePropertyDescriptions, int, const GUID *, object **);
    BIND(sys, HRESULT, PSFormatForDisplayAlloc, const key *, const prop *, DWORD, WCHAR **);
    const GUID search = {0x078f91bd, 0x29a2, 0x440f, {0x92, 0x4e, 0x46, 0xa2, 0x91, 0x52, 0x45, 0x20}};
    const GUID objects = {0x1f9fc1d0, 0xc39b, 0x4b26, {0x81, 0x7f, 0x01, 0x19, 0x67, 0xd3, 0x44, 0x0e}};
    CHECK(SUCCEEDED(CoInitialize(NULL)));
    CHECK(PSRegisterPropertySchema(L"relative.propdesc") == E_INVALIDARG);
    WCHAR tmp[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp) > 0);
    CHECK(GetTempFileNameW(tmp, L"pds", 0, file) != 0);
    CHECK(write_schema(file, XML("Original")));
    CHECK(PSRegisterPropertySchema(file) == S_OK);
    key k = {0};
    CHECK(PSGetPropertyKeyFromName(L"Sample.Editor.Count", &k) == S_OK && k.id == 37);
    CHECK(k.fmt.Data1 == 0xf9cbb9ef);
    object *desc = NULL, *list = NULL;
    CHECK(PSGetPropertyDescription(&k, &search, &desc) == S_OK && desc);
    ULONG value = 0;
    CHECK(((number_t)desc->vt[10])(desc, &value) == S_OK && value == 17);
    CHECK(((number_t)desc->vt[24])(desc, &value) == S_OK && value == 2);
    CHECK(((number_t)desc->vt[25])(desc, &value) == S_OK && value == 1);
    CHECK(((number_t)desc->vt[27])(desc, &value) == S_OK && value == 8);
    CHECK(PSEnumeratePropertyDescriptions(2, &objects, &list) == S_OK && list);
    CHECK(((number_t)list->vt[3])(list, &value) == S_OK && value == 1);
    CHECK(RELEASE(list) == 0);
    WCHAR *text = NULL, *other = NULL;
    prop a = {19, {0}, 12, 0}, b = {19, {0}, 100, 0};
    CHECK(((relative_t)desc->vt[15])(desc, &a, &b, &text, &other) == S_OK);
    CHECK(wcscmp(text, L"Smaller") == 0 && wcscmp(other, L"Larger") == 0);
    CoTaskMemFree(text);
    CoTaskMemFree(other);
    CHECK(write_schema(file, XML("Reloaded")));
    CHECK(PSRefreshPropertySchema() == S_OK);
    CHECK(PSFormatForDisplayAlloc(&k, &a, 0x2001, &text) == S_OK);
    CHECK(wcscmp(text, L"Reloaded: 12") == 0);
    CoTaskMemFree(text);
    CHECK(write_schema(file, "<broken>"));
    CHECK(FAILED(PSRefreshPropertySchema()));
    CHECK(DeleteFileW(file));
    CHECK(PSUnregisterPropertySchema(file) == S_OK);
    CHECK(FAILED(PSGetPropertyKeyFromName(L"Sample.Editor.Count", &k)));
    CHECK(((string_t)desc->vt[6])(desc, &text) == S_OK && wcscmp(text, L"Original") == 0);
    CoTaskMemFree(text);
    CHECK(RELEASE(desc) == 0);
    CoUninitialize();
    CHECK(FreeLibrary(ole) && FreeLibrary(sys));
    puts("property schema guest OK");
    puts("PASS propsys_schema");
    return 0;
}
