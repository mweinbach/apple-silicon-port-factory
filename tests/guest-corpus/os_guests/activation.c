// The manifest maps a class to an unrelated filename. The host must load
// that file, pass the original fast-pass HSTRING and query the guest object.
#include "check.h"

static const wchar_t class_name[] = L"Corpus.Example.Widget";
static const GUID value_iid = {0x16a09ea7, 0x4512, 0x418b, {0x9c, 0x29, 0xb1, 0x60, 0x49, 0x5f, 0xc1, 0x02}};

typedef struct Value Value;
typedef struct {
    HRESULT(WINAPI *query)(Value *, const GUID *, void **);
    ULONG(WINAPI *add)(Value *);
    ULONG(WINAPI *release)(Value *);
    ULONG(WINAPI *refs)(Value *);
} Methods;
struct Value {
    const Methods *vt;
    ULONG count;
};

#ifdef BUILD_SERVER
static ULONG WINAPI add(Value *v) { return ++v->count; }
static ULONG WINAPI release(Value *v) { return --v->count; }
static ULONG WINAPI refs(Value *v) { return v->count; }
static HRESULT WINAPI query(Value *v, const GUID *iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &value_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = v;
    add(v);
    return S_OK;
}
static const Methods methods = {query, add, release, refs};
static Value object = {&methods, 0};

__declspec(dllexport) HRESULT WINAPI DllGetActivationFactory(void *name, void **out) {
    typedef const wchar_t *(WINAPI * raw_fn)(void *, UINT32 *);
    raw_fn raw = (raw_fn)GetProcAddress(LoadLibraryW(L"combase.dll"), "WindowsGetStringRawBuffer");
    UINT32 length = 0;
    *out = NULL;
    if (!raw || wcscmp(raw(name, &length), class_name) || length != wcslen(class_name))
        return REGDB_E_CLASSNOTREG;
    add(&object);
    *out = &object;
    return S_OK;
}
#else
int main(void) {
    HMODULE strings = LoadLibraryW(L"api-ms-win-core-winrt-string-l1-1-0.dll");
    HMODULE runtime = LoadLibraryW(L"api-ms-win-core-winrt-l1-1-0.dll");
    CHECK(strings && runtime);
    typedef HRESULT(WINAPI * create_fn)(const wchar_t *, UINT32, void *, void **);
    typedef HRESULT(WINAPI * get_fn)(void *, const GUID *, void **);
    typedef HRESULT(WINAPI * init_fn)(UINT32);
    typedef void(WINAPI * uninit_fn)(void);
    create_fn create = (create_fn)GetProcAddress(strings, "WindowsCreateStringReference");
    get_fn get = (get_fn)GetProcAddress(runtime, "RoGetActivationFactory");
    init_fn init = (init_fn)GetProcAddress(runtime, "RoInitialize");
    uninit_fn uninit = (uninit_fn)GetProcAddress(runtime, "RoUninitialize");
    CHECK(create && get && init && uninit && SUCCEEDED(init(1)));
    UINT64 header[3] = {0};
    void *name = NULL, *out = NULL;
    CHECK(SUCCEEDED(create(class_name, (UINT32)wcslen(class_name), header, &name)));
    // The API set, ole32 and combase must all accept the same reference and
    // heap strings. Duplicating a caller-backed reference makes an owned copy.
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    typedef HRESULT(WINAPI * dup_fn)(void *, void **);
    typedef HRESULT(WINAPI * delete_fn)(void *);
    typedef const wchar_t *(WINAPI * raw_fn)(void *, UINT32 *);
    dup_fn dup = (dup_fn)GetProcAddress(ole, "WindowsDuplicateString");
    raw_fn raw = (raw_fn)GetProcAddress(strings, "WindowsGetStringRawBuffer");
    delete_fn del = (delete_fn)GetProcAddress(strings, "WindowsDeleteString");
    void *copy = NULL;
    UINT32 length = 0;
    CHECK(dup && raw && del && SUCCEEDED(dup(name, &copy)) && copy && copy != name);
    CHECK(!wcscmp(raw(copy, &length), class_name) && length == wcslen(class_name));
    CHECK(SUCCEEDED(del(copy)));
    CHECK(get(name, &value_iid, &out) == REGDB_E_CLASSNOTREG && !out);

    wchar_t file[MAX_PATH];
    CHECK(GetModuleFileNameW(NULL, file, MAX_PATH));
    wchar_t *leaf = wcsrchr(file, L'\\');
    CHECK(leaf && (size_t)(leaf - file) + 20 < MAX_PATH);
    wcscpy(leaf + 1, L"classes.manifest");
    ACTCTXW desc = {.cbSize = sizeof(desc), .lpSource = file};
    HANDLE context = CreateActCtxW(&desc);
    CHECK(context != INVALID_HANDLE_VALUE);
    ULONG_PTR cookie;
    CHECK(ActivateActCtx(context, &cookie));
    ReleaseActCtx(context);
    GUID unknown = {0x55, 0, 0, {0}};
    CHECK(get(name, &unknown, &out) == E_NOINTERFACE && !out);
    CHECK(get(name, &value_iid, &out) == S_OK && out);
    Value *v = out;
    CHECK(v->vt->refs(v) == 1);
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    LONG(WINAPI * query_active)(DWORD, void *, SIZE_T, SIZE_T *) =
        (void *)GetProcAddress(nt, "RtlQueryInformationActiveActivationContext");
    void(WINAPI * push)(void *, HANDLE) =
        (void *)GetProcAddress(nt, "RtlActivateActivationContextUnsafeFast");
    void(WINAPI * pop)(void *) = (void *)GetProcAddress(nt, "RtlDeactivateActivationContextUnsafeFast");
    void(WINAPI * release_context)(HANDLE) = (void *)GetProcAddress(nt, "RtlReleaseActivationContext");
    CHECK(query_active && push && pop && release_context);
    SIZE_T needed = 0;
    CHECK(query_active(1, NULL, 0, &needed) == (LONG)0xc0000023 && needed == 16);
    HANDLE active[2] = {NULL, NULL};
    SetLastError(123);
    CHECK(!query_active(1, active, sizeof(active), &needed) && active[0] == context && GetLastError() == 123);
    CHECK(DeactivateActCtx(0, cookie));
    CHECK(get(name, &value_iid, &out) == REGDB_E_CLASSNOTREG && !out);
    BYTE frame[73] = {0}, nested[73] = {0};
    push(frame + 1, active[0]);
    release_context(active[0]);
    CHECK(get(name, &value_iid, &out) == S_OK && out == v);
    CHECK(v->vt->release(v) == 1);
    push(nested + 1, NULL);
    CHECK(get(name, &value_iid, &out) == REGDB_E_CLASSNOTREG && !out);
    pop(nested + 1);
    CHECK(get(name, &value_iid, &out) == S_OK && out == v);
    CHECK(v->vt->release(v) == 1);
    pop(frame + 1);
    CHECK(get(name, &value_iid, &out) == REGDB_E_CLASSNOTREG && !out);
    CHECK(v->vt->release(v) == 0);
    uninit();
    puts("PASS activation");
    return 0;
}
#endif
