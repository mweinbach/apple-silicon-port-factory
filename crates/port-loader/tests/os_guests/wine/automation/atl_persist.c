// Compile with the tests/os_guests include directory. The vtables here are
// guest code, including the full nine-slot IDispatch::Invoke callback.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    const WCHAR *name;
    LONG id;
    const GUID *page, *iid;
    DWORD offset, size;
    WORD vt;
} Legacy;
typedef struct {
    const WCHAR *name;
    const GUID *page, *iid;
    void *classes;
    DWORD class_count;
    LONG id;
    DWORD offset, size;
    WORD vt;
} Current;
typedef struct {
    WORD vt, reserved[3];
    LONG val;
    DWORD pad[3];
} Scalar;
typedef struct {
    Scalar *arg;
    LONG *names;
    UINT count, named;
} Params;
typedef struct {
    void **table;
    LONG value;
    unsigned refs, gets, puts;
} Object;
_Static_assert(sizeof(Legacy) == 48 && sizeof(Current) == 56 && sizeof(Scalar) == 24, "Win64 layout");
static const GUID dispatch_iid = {0x20400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID zero;
static int error_log;
static HRESULT WINAPI read_prop(Object *self, const WCHAR *key, Scalar *v, void *log) {
    if (wcscmp(key, L"Amount") || v->vt != 3 || log != &error_log)
        return E_FAIL;
    self->gets++;
    v->val = self->value;
    return S_OK;
}
static HRESULT WINAPI write_prop(Object *self, const WCHAR *key, const Scalar *v) {
    if (wcscmp(key, L"Amount") || v->vt != 3)
        return E_FAIL;
    self->puts++;
    self->value = v->val;
    return S_OK;
}
static HRESULT WINAPI query(Object *self, const GUID *iid, void **out) {
    if (memcmp(iid, &dispatch_iid, 16))
        return E_NOINTERFACE;
    *out = self;
    self->refs++;
    return S_OK;
}
static ULONG WINAPI release(Object *self) {
    return --self->refs;
}
static HRESULT WINAPI invoke(Object *self, LONG id, const GUID *iid, LCID lcid, WORD flags, const Params *dp,
                             Scalar *v, void *exception, UINT *arg_error) {
    if (id != 77 || memcmp(iid, &zero, 16) || lcid != 0x400 || exception || arg_error || !dp)
        return E_INVALIDARG;
    if (flags == 2 && v && !dp->count && !dp->named) {
        self->gets++;
        v->vt = 3;
        v->val = self->value;
        return S_OK;
    }
    if (flags == 4 && !v && dp->count == 1 && dp->named == 1 && dp->names && *dp->names == -3 && dp->arg &&
        dp->arg->vt == 3) {
        self->puts++;
        self->value = dp->arg->val;
        return S_OK;
    }
    return E_INVALIDARG;
}

int main(void) {
    const WCHAR *dlls[] = {L"atl.dll", L"atl80.dll", L"atl90.dll", L"atl100.dll", L"atl110.dll"};
    void *bag_table[] = {NULL, NULL, NULL, read_prop, write_prop};
    void *control_table[] = {query, NULL, release, NULL, NULL, NULL, invoke};
    Legacy older[] = {{L"Amount", 77, &zero, &dispatch_iid, 0, 0, 0}, {0}};
    Current newer[] = {{L"Amount", &zero, &dispatch_iid, NULL, 0, 77, 0, 0, 0}, {0}};
    for (int i = 0; i < 5; i++) {
        HMODULE dll = LoadLibraryW(dlls[i]);
        CHECK(dll);
        HRESULT(WINAPI * load)(void *, void *, const void *, void *, void *) =
            (void *)GetProcAddress(dll, "AtlIPersistPropertyBag_Load");
        HRESULT(WINAPI * save)(void *, BOOL, BOOL, const void *, void *, void *) =
            (void *)GetProcAddress(dll, "AtlIPersistPropertyBag_Save");
        CHECK(load && (void *)load == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(52)));
        CHECK(save && (void *)save == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(53)));
        const void *map = i < 3 ? (void *)older : (void *)newer;
        Object bag = {bag_table, 0, 1, 0, 0};
        Object control = {control_table, 42, 1, 0, 0};
        CHECK(save(&bag, TRUE, TRUE, map, &control, &control) == S_OK);
        CHECK(bag.puts == 1 && bag.value == 42 && control.gets == 1 && control.refs == 1);
        bag.value = -456;
        CHECK(load(&bag, &error_log, map, &control, &control) == S_OK);
        CHECK(bag.gets == 1 && control.puts == 1 && control.value == -456 && control.refs == 1);
        CHECK(load(NULL, NULL, map, &control, &control) == E_POINTER);
        CHECK(FreeLibrary(dll));
    }
    puts("PASS atl_persist");
    return 0;
}
