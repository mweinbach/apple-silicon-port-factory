// Verify activation-context section 12 independently of COM class lookup.
// A retained key and an active stack frame independently keep the bytes live.
#include "check.h"

typedef struct {
    DWORD size, reserved, module_bytes, module_offset, model;
} ClassRecord;

static HANDLE open_context(const WCHAR *path) {
    ACTCTXW desc = {0};
    desc.cbSize = sizeof(desc);
    desc.lpSource = path;
    return CreateActCtxW(&desc);
}

static BOOL find_class(const WCHAR *key, DWORD flags, ACTCTX_SECTION_KEYED_DATA *data) {
    memset(data, 0, sizeof(*data));
    data->cbSize = sizeof(*data);
    return FindActCtxSectionStringW(flags, NULL, ACTIVATION_CONTEXT_SECTION_WINRT_ACTIVATABLE_CLASSES, key, data);
}

static int confirm(const ACTCTX_SECTION_KEYED_DATA *data, const WCHAR *name, DWORD model) {
    ClassRecord rec;
    CHECK(data->lpData && data->ulLength >= sizeof(rec));
    memcpy(&rec, data->lpData, sizeof(rec));
    CHECK(rec.size == sizeof(rec) && rec.model == model);
    CHECK(data->lpSectionBase && data->ulAssemblyRosterIndex == 1);
    CHECK(rec.module_bytes == sizeof(WCHAR) * wcslen(name));
    CHECK((UINT64)rec.module_offset + rec.module_bytes + 2 <= data->ulSectionTotalLength);
    BYTE *module = (BYTE *)data->lpSectionBase + rec.module_offset;
    CHECK(!memcmp(name, module, rec.module_bytes + 2));
    CHECK((BYTE *)data->lpSectionGlobalData <= module);
    CHECK(module + rec.module_bytes + 2 <= (BYTE *)data->lpSectionGlobalData + data->ulSectionGlobalDataLength);
    return 0;
}

// Use a real HSTRING and do the lookup through COM. A key for a class
// with the wrong threading model must fail before the server is loaded.
static int check_model(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase);
    typedef HRESULT(WINAPI *make_str)(PCWSTR, DWORD, void **);
    typedef HRESULT(WINAPI *del_str)(void *);
    typedef HRESULT(WINAPI *get_factory)(void *, const GUID *, void **);
    typedef HRESULT(WINAPI *activate)(void *, void **);
    typedef HRESULT(WINAPI *init)(DWORD);
    typedef void(WINAPI *uninit)(void);
#define IMPORT(name, type) \
    type name = (type)GetProcAddress(combase, #name); \
    CHECK(name)
    IMPORT(WindowsCreateString, make_str);
    IMPORT(WindowsDeleteString, del_str);
    IMPORT(RoGetActivationFactory, get_factory);
    IMPORT(RoActivateInstance, activate);
    IMPORT(RoInitialize, init);
    IMPORT(RoUninitialize, uninit);
#undef IMPORT
    const WCHAR sta[] = L"Corpus.Example.Additional";
    const WCHAR missing[] = L"Corpus.Missing";
    const GUID iid = {0x55667788, 0, 0, {0}};
    void *str = NULL, *object = (void *)1;
    CHECK(!WindowsCreateString(sta, (DWORD)wcslen(sta), &str));
    CHECK(RoGetActivationFactory(str, &iid, &object) == CO_E_NOTINITIALIZED && !object);
    CHECK(SUCCEEDED(RoInitialize(1)));
    CHECK(RoGetActivationFactory(str, &iid, &object) == RPC_E_WRONG_THREAD && !object);
    CHECK(RoActivateInstance(str, &object) == RPC_E_WRONG_THREAD && !object);
    CHECK(!WindowsDeleteString(str));
    CHECK(!WindowsCreateString(missing, (DWORD)wcslen(missing), &str));
    CHECK(RoGetActivationFactory(str, &iid, &object) == REGDB_E_CLASSNOTREG && !object);
    CHECK(!WindowsDeleteString(str));
    const WCHAR direct[] = L"Corpus.Direct";
    CHECK(!WindowsCreateString(direct, (DWORD)wcslen(direct), &str));
    CHECK(RoGetActivationFactory(str, &iid, &object) == E_NOINTERFACE && !object);
    // Successful instance creation requires a new IActivationFactory QI
    // followed by a call to slot 6. A second call detects a leaked reference.
    typedef ULONG(WINAPI *release_t)(void *);
    for (int i = 0; i != 2; ++i) {
        CHECK(!RoActivateInstance(str, &object) && object);
        release_t release = (release_t)(*(void ***)object)[2];
        CHECK(release(object) == 0);
        object = NULL;
    }
    CHECK(!WindowsDeleteString(str));
    CHECK(!GetModuleHandleW(L"other.dll"));
    RoUninitialize();
    return 0;
}

int main(void) {
    static const WCHAR cls[] = L"Corpus.Example.Widget";
    ACTCTX_SECTION_KEYED_DATA first, second;
    CHECK(!find_class(cls, 0, &first));
    HANDLE outer = open_context(L"classes.manifest");
    HANDLE inner = open_context(L"nested.manifest");
    CHECK(outer != INVALID_HANDLE_VALUE && inner != INVALID_HANDLE_VALUE);
    CHECK(open_context(L"broken.manifest") == INVALID_HANDLE_VALUE);
    CHECK(open_context(L"escape.manifest") == INVALID_HANDLE_VALUE);
    ULONG_PTR cookie1, cookie2;
    CHECK(ActivateActCtx(outer, &cookie1));
    ReleaseActCtx(outer);
    CHECK(find_class(cls, FIND_ACTCTX_SECTION_KEY_RETURN_HACTCTX, &first));
    CHECK(first.hActCtx == outer && !confirm(&first, L"widget.dll", 0));
    CHECK(ActivateActCtx(inner, &cookie2));
    ReleaseActCtx(inner);
    CHECK(!find_class(L"Unrelated.Test", 0, &second));
    CHECK(find_class(cls, 0, &second) && !second.hActCtx);
    CHECK(!confirm(&second, L"other.dll", 2));
    CHECK(find_class(L"Corpus.Example.Additional", 0, &second));
    CHECK(!confirm(&second, L"other.dll", 1));
    CHECK(!check_model());
    CHECK(DeactivateActCtx(0, cookie2));
    CHECK(!find_class(L"Corpus.Example.Additional", 0, &second));
    CHECK(find_class(cls, 0, &second));
    CHECK(!confirm(&second, L"widget.dll", 0));
    CHECK(DeactivateActCtx(0, cookie1));
    CHECK(!find_class(cls, 0, &second));
    CHECK(!confirm(&first, L"widget.dll", 0));
    ReleaseActCtx(first.hActCtx);
    puts("PASS activation_context");
    return 0;
}
