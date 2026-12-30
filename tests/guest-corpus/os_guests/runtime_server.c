// Small in-process server for activation_context.c. Verify that activation
// selects the factory interface and hands ownership of the instance to the caller.
#include "check.h"

typedef struct Server Server;
typedef struct {
    HRESULT(WINAPI *query)(Server *, const GUID *, void **);
    ULONG(WINAPI *add)(Server *);
    ULONG(WINAPI *release)(Server *);
    HRESULT(WINAPI *iids)(Server *, ULONG *, GUID **);
    HRESULT(WINAPI *class_name)(Server *, void **);
    HRESULT(WINAPI *trust)(Server *, int *);
    HRESULT(WINAPI *activate)(Server *, void **);
} FactoryMethods;
struct Server {
    const FactoryMethods *methods;
    ULONG refs;
};
static Server factory, instance;
static ULONG WINAPI add(Server *self) { return ++self->refs; }
static ULONG WINAPI drop(Server *self) { return --self->refs; }

static HRESULT WINAPI query(Server *self, const GUID *iid, void **out) {
    static const GUID activation_iid = {0x35, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID inspectable_iid = {0xaf86e2e0, 0xb12d, 0x4c6a, {0x9c, 0x5a, 0xd7, 0xaa, 0x65, 0x10, 0x1e, 0x90}};
    static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    *out = NULL;
    if (memcmp(iid, &inspectable_iid, sizeof(GUID)) && memcmp(iid, &unknown_iid, sizeof(GUID))
            && (self != &factory || memcmp(iid, &activation_iid, sizeof(GUID))))
        return E_NOINTERFACE;
    add(self);
    *out = self;
    return S_OK;
}

static HRESULT WINAPI activate(Server *self, void **out) {
    // The QI result must be the only outstanding factory reference at entry.
    if (self != &factory || self->refs != 1 || instance.refs)
        return E_UNEXPECTED;
    add(&instance);
    *out = &instance;
    return S_OK;
}

static const FactoryMethods methods = {query, add, drop, NULL, NULL, NULL, activate};
static Server factory = {&methods, 0}, instance = {&methods, 0};

__declspec(dllexport) HRESULT WINAPI DllGetActivationFactory(void *name, void **out) {
    typedef const WCHAR *(WINAPI *raw_fn)(void *, UINT32 *);
    raw_fn read_name = (void *)GetProcAddress(GetModuleHandleW(L"combase.dll"), "WindowsGetStringRawBuffer");
    *out = NULL;
    UINT32 n = 0;
    if (!read_name || wcscmp(read_name(name, &n), L"Corpus.Direct"))
        return REGDB_E_CLASSNOTREG;
    if (factory.refs)
        return E_UNEXPECTED;
    add(&factory);
    *out = &factory;
    return S_OK;
}
