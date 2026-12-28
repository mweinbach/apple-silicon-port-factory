// Self-contained x64 property map with unaligned IUnknown and SAFEARRAY fields.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>

typedef struct {
    const WCHAR *name;
    const GUID *page, *iid;
    void *classes;
    DWORD count;
    LONG id;
    DWORD offset, size;
    VARTYPE type;
} Entry;
_Static_assert(sizeof(Entry) == 56, "Modern ATL layout");
typedef struct {
    void **table;
    ULONG refs;
} Object;
static Object child, bag;
static GUID zero;
static unsigned reads, writes;
static int empty;
static SAFEARRAY *supplied;
static __typeof__(&SafeArrayGetElement) get_number;
static ULONG WINAPI retain(Object *p) {
    return ++p->refs;
}
static ULONG WINAPI release(Object *p) {
    return --p->refs;
}
static HRESULT WINAPI read_property(Object *p, const WCHAR *name, VARIANT *v, IErrorLog *log) {
    if (p != &bag || !name || !v || log)
        return E_INVALIDARG;
    reads++;
    if (name[0] == L'C' && V_VT(v) == VT_UNKNOWN) {
        if (!empty) {
            retain(&child);
            V_UNKNOWN(v) = (IUnknown *)&child;
        }
    } else if (name[0] == L'A' && V_VT(v) == (VT_ARRAY | VT_I4)) {
        V_ARRAY(v) = supplied;
        supplied = NULL;
    } else
        return E_FAIL;
    return S_OK;
}
static HRESULT WINAPI write_property(Object *p, const WCHAR *name, VARIANT *v) {
    if (p != &bag || !name || !v)
        return E_INVALIDARG;
    if (name[0] == L'C') {
        if (V_VT(v) != VT_UNKNOWN || V_UNKNOWN(v) != (IUnknown *)&child || child.refs != 3)
            return E_FAIL;
    } else if (name[0] == L'A') {
        LONG at = -1, value = 0;
        if (V_VT(v) != (VT_ARRAY | VT_I4) || !V_ARRAY(v) || get_number(V_ARRAY(v), &at, &value) != S_OK ||
            value != -4321)
            return E_FAIL;
    } else
        return E_FAIL;
    writes++;
    return S_OK;
}

int main(void) {
    HMODULE atl = LoadLibraryW(L"atl110.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    CHECK(atl && ole && aut);
    HRESULT(WINAPI * load)(void *, void *, const void *, void *, void *) =
        (void *)GetProcAddress(atl, "AtlIPersistPropertyBag_Load");
    HRESULT(WINAPI * save)(void *, BOOL, BOOL, const void *, void *, void *) =
        (void *)GetProcAddress(atl, "AtlIPersistPropertyBag_Save");
    HRESULT(WINAPI * read_stream)(IStream *, const void *, void *, void *) =
        (void *)GetProcAddress(atl, "AtlIPersistStreamInit_Load");
    HRESULT(WINAPI * write_stream)(IStream *, BOOL, const void *, void *, void *) =
        (void *)GetProcAddress(atl, "AtlIPersistStreamInit_Save");
    CHECK(load && save && read_stream && write_stream);
    CHECK((void *)read_stream == (void *)GetProcAddress(atl, MAKEINTRESOURCEA(50)));
    CHECK((void *)write_stream == (void *)GetProcAddress(atl, MAKEINTRESOURCEA(51)));
    __typeof__(&CreateStreamOnHGlobal) create_stream = (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    __typeof__(&SafeArrayCreateVector) create_array = (void *)GetProcAddress(aut, "SafeArrayCreateVector");
    __typeof__(&SafeArrayPutElement) put_number = (void *)GetProcAddress(aut, "SafeArrayPutElement");
    get_number = (void *)GetProcAddress(aut, "SafeArrayGetElement");
    CHECK(create_stream && create_array && put_number && get_number);

    void *unknown[] = {NULL, retain, release};
    void *properties[] = {NULL, retain, release, read_property, write_property};
    child = (Object){unknown, 1};
    bag = (Object){properties, 1};
    Entry rows[] = {{L"Child", &zero, NULL, NULL, 0, 0, 1, 8, VT_UNKNOWN},
                    {L"Array", &zero, NULL, NULL, 0, 0, 9, 8, VT_ARRAY | VT_I4},
                    {0}};
    BYTE unaligned[sizeof(rows) + 1], fields[18] = {0};
    fields[0] = fields[17] = 0xa5;
    void *map = unaligned + 1;
    rows[0].classes = &zero;
    rows[0].count = 1;
    memcpy(map, rows, sizeof(rows));
    CHECK(load(&bag, NULL, map, fields, NULL) == E_ACCESSDENIED && !reads && child.refs == 1);
    rows[0].classes = NULL;
    rows[0].count = 0;
    memcpy(map, rows, sizeof(rows));
    LONG at = -1, value = -4321;
    supplied = create_array(VT_I4, at, 1);
    CHECK(supplied && put_number(supplied, &at, &value) == S_OK);
    CHECK(load(&bag, NULL, map, fields, NULL) == S_OK && reads == 2 && child.refs == 2 && !supplied);
    CHECK(save(&bag, TRUE, TRUE, map, fields, NULL) == S_OK && writes == 2 && child.refs == 2);

    IStream *stm = NULL;
    CHECK(create_stream(NULL, TRUE, &stm) == S_OK && stm);
    ULONG written = 0, got = 0;
    BYTE bytes[] = {9, 8, 7, 6}, copy[4];
    LARGE_INTEGER start = {0};
    CHECK(IStream_Write(stm, bytes, 4, &written) == S_OK && written == 4);
    CHECK(IStream_Seek(stm, start, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(read_stream(NULL, map, fields, NULL) == E_POINTER);
    CHECK(read_stream(stm, map, fields, NULL) == E_NOTIMPL);
    CHECK(write_stream(stm, TRUE, map, fields, NULL) == E_NOTIMPL);
    CHECK(IStream_Read(stm, copy, 4, &got) == S_OK && got == 4 && !memcmp(copy, bytes, 4));
    CHECK(IStream_Release(stm) == 0);

    empty = 1;
    CHECK(load(&bag, NULL, map, fields, NULL) == S_OK && reads == 4 && child.refs == 1);
    for (int n = 1; n <= 16; n++)
        CHECK(fields[n] == 0);
    CHECK(fields[0] == 0xa5 && fields[17] == 0xa5);
    CHECK(FreeLibrary(atl) && FreeLibrary(aut) && FreeLibrary(ole));
    puts("PASS atl_fields");
    return 0;
}
