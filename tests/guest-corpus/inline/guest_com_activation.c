
#define COBJMACROS
#define CINTERFACE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

static const GUID kIidUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIidClassFactory =
    {0x00000001, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kClsidMMDeviceEnumerator =
    {0xbcde0395, 0xe52f, 0x467c, {0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e}};
static const GUID kIidMMDeviceEnumerator =
    {0xa95664d2, 0x9614, 0x4f35, {0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6}};
static const GUID kUnknownClsid =
    {0xdeadbeef, 0x1234, 0x5678, {0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22, 0x33, 0x44}};
static const GUID kGuestWidgetClsid =
    {0x13572468, 0xaaaa, 0xbbbb, {0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02, 0x03, 0x04}};
static const GUID kGuestWidgetIid =
    {0x24681357, 0x1111, 0x2222, {0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa}};

/* Guest COM widget object + IClassFactory to verify CoRegisterClassObject -> CoCreateInstance. */
typedef struct GuestWidget GuestWidget;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(GuestWidget *This, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(GuestWidget *This);
    ULONG   (STDMETHODCALLTYPE *Release)(GuestWidget *This);
    int     (STDMETHODCALLTYPE *Compute)(GuestWidget *This, int a, int b);
} GuestWidgetVtbl;

struct GuestWidget {
    const GuestWidgetVtbl *lpVtbl;
    LONG refs;
    int bias;
};

static HRESULT STDMETHODCALLTYPE widget_qi(GuestWidget *This, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0 || memcmp(riid, &kGuestWidgetIid, sizeof(GUID)) == 0) {
        *ppv = This;
        This->lpVtbl->AddRef(This);
        return S_OK;
    }
    *ppv = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE widget_addref(GuestWidget *This) {
    return (ULONG)InterlockedIncrement(&This->refs);
}
static ULONG STDMETHODCALLTYPE widget_release(GuestWidget *This) {
    LONG r = InterlockedDecrement(&This->refs);
    if (r == 0) HeapFree(GetProcessHeap(), 0, This);
    return (ULONG)r;
}
static int STDMETHODCALLTYPE widget_compute(GuestWidget *This, int a, int b) {
    return a * 10 + b + This->bias;
}
static const GuestWidgetVtbl g_widget_vtbl = {
    widget_qi, widget_addref, widget_release, widget_compute
};

typedef struct GuestFactory GuestFactory;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(GuestFactory *This, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(GuestFactory *This);
    ULONG   (STDMETHODCALLTYPE *Release)(GuestFactory *This);
    HRESULT (STDMETHODCALLTYPE *CreateInstance)(GuestFactory *This, IUnknown *outer, REFIID riid, void **ppv);
    HRESULT (STDMETHODCALLTYPE *LockServer)(GuestFactory *This, BOOL lock);
} GuestFactoryVtbl;

struct GuestFactory {
    const GuestFactoryVtbl *lpVtbl;
    LONG refs;
    LONG create_calls;
};

static HRESULT STDMETHODCALLTYPE fac_qi(GuestFactory *This, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0 || memcmp(riid, &kIidClassFactory, sizeof(GUID)) == 0) {
        *ppv = This;
        This->lpVtbl->AddRef(This);
        return S_OK;
    }
    *ppv = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE fac_addref(GuestFactory *This) {
    return (ULONG)InterlockedIncrement(&This->refs);
}
static ULONG STDMETHODCALLTYPE fac_release(GuestFactory *This) {
    return (ULONG)InterlockedDecrement(&This->refs);
}
static HRESULT STDMETHODCALLTYPE fac_create(GuestFactory *This, IUnknown *outer, REFIID riid, void **ppv) {
    if (outer != NULL) return CLASS_E_NOAGGREGATION;
    InterlockedIncrement(&This->create_calls);
    GuestWidget *w = (GuestWidget *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(GuestWidget));
    if (!w) return E_OUTOFMEMORY;
    w->lpVtbl = &g_widget_vtbl;
    w->refs = 1;
    w->bias = 7;
    HRESULT hr = w->lpVtbl->QueryInterface(w, riid, ppv);
    w->lpVtbl->Release(w);
    return hr;
}
static HRESULT STDMETHODCALLTYPE fac_lock(GuestFactory *This, BOOL lock) {
    (void)This; (void)lock;
    return S_OK;
}
static const GuestFactoryVtbl g_fac_vtbl = {
    fac_qi, fac_addref, fac_release, fac_create, fac_lock
};

int main(void) {
    /* 1. CoInitializeEx, CoCreateGuid, StringFromGUID2/CLSIDFromString, CoTaskMem */
    HRESULT hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    CHECK(hr == S_OK, "first CoInitializeEx == S_OK");
    hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    CHECK(hr == S_FALSE, "second CoInitializeEx == S_FALSE");

    GUID g1, g2;
    CHECK(CoCreateGuid(&g1) == S_OK && CoCreateGuid(&g2) == S_OK, "CoCreateGuid");
    CHECK(memcmp(&g1, &g2, sizeof(GUID)) != 0, "two GUIDs distinct");

    WCHAR gbuf[64];
    int nch = StringFromGUID2(&g1, gbuf, 64);
    CHECK(nch == 39, "StringFromGUID2 returns 39 chars including NUL");
    GUID g1_rt;
    CHECK(CLSIDFromString(gbuf, &g1_rt) == S_OK && memcmp(&g1, &g1_rt, sizeof(GUID)) == 0, "GUID round-trip");

    uint8_t *mem = (uint8_t *)CoTaskMemAlloc(32);
    CHECK(mem != NULL, "CoTaskMemAlloc");
    for (int i = 0; i < 32; ++i) mem[i] = (uint8_t)(i + 1);
    mem = (uint8_t *)CoTaskMemRealloc(mem, 128);
    CHECK(mem != NULL, "CoTaskMemRealloc");
    for (int i = 0; i < 32; ++i) CHECK(mem[i] == (uint8_t)(i + 1), "CoTaskMemRealloc preserved bytes");
    CoTaskMemFree(mem);
    printf("CORPUS_COM: init_guid_taskmem ok\n");

    /* 2. Unregistered CLSID fails loudly with REGDB_E_CLASSNOTREG */
    void *bad = (void *)(uintptr_t)0x1;
    hr = CoCreateInstance(&kUnknownClsid, NULL, CLSCTX_INPROC_SERVER, &kIidUnknown, &bad);
    CHECK(hr == REGDB_E_CLASSNOTREG && bad == NULL, "unknown CLSID -> REGDB_E_CLASSNOTREG and NULL out");
    printf("CORPUS_COM: unknown_clsid_fails_loudly ok\n");

    /* 3. Builtin COM activation: CLSID_MMDeviceEnumerator */
    IUnknown *mm_enum = NULL;
    hr = CoCreateInstance(&kClsidMMDeviceEnumerator, NULL, CLSCTX_ALL, &kIidMMDeviceEnumerator, (void **)&mm_enum);
    CHECK(hr == S_OK && mm_enum != NULL, "CoCreateInstance(MMDeviceEnumerator)");
    IUnknown *mm_unk = NULL;
    CHECK(IUnknown_QueryInterface(mm_enum, &kIidUnknown, (void **)&mm_unk) == S_OK && mm_unk != NULL, "QI IUnknown");
    void *bad_if = (void *)(uintptr_t)0x1;
    CHECK(IUnknown_QueryInterface(mm_enum, &kGuestWidgetIid, &bad_if) == E_NOINTERFACE && bad_if == NULL, "QI unsupported -> E_NOINTERFACE");
    IUnknown_Release(mm_unk);
    IUnknown_Release(mm_enum);
    printf("CORPUS_COM: builtin_mmdevice_enum ok\n");

    /* 4. Guest IClassFactory registered via CoRegisterClassObject + activated via CoCreateInstance */
    GuestFactory factory = { &g_fac_vtbl, 1, 0 };
    DWORD reg_cookie = 0;
    hr = CoRegisterClassObject(
        &kGuestWidgetClsid,
        (IUnknown *)&factory,
        CLSCTX_INPROC_SERVER,
        REGCLS_MULTIPLEUSE,
        &reg_cookie
    );
    CHECK(hr == S_OK && reg_cookie != 0, "CoRegisterClassObject");

    GuestWidget *w = NULL;
    hr = CoCreateInstance(&kGuestWidgetClsid, NULL, CLSCTX_INPROC_SERVER, &kGuestWidgetIid, (void **)&w);
    CHECK(hr == S_OK && w != NULL && factory.create_calls == 1, "CoCreateInstance invoked guest IClassFactory");
    CHECK(w->lpVtbl->Compute(w, 4, 2) == 49, "guest COM method Compute(4, 2) == 49");
    w->lpVtbl->Release(w);

    /* Unsupported IID from guest factory -> E_NOINTERFACE */
    void *nope = (void *)(uintptr_t)0x1;
    hr = CoCreateInstance(&kGuestWidgetClsid, NULL, CLSCTX_INPROC_SERVER, &kIidMMDeviceEnumerator, &nope);
    CHECK(hr == E_NOINTERFACE && nope == NULL, "guest factory E_NOINTERFACE");

    CHECK(CoRevokeClassObject(reg_cookie) == S_OK, "CoRevokeClassObject");
    hr = CoCreateInstance(&kGuestWidgetClsid, NULL, CLSCTX_INPROC_SERVER, &kGuestWidgetIid, (void **)&w);
    CHECK(hr == REGDB_E_CLASSNOTREG, "revoked CLSID -> REGDB_E_CLASSNOTREG");
    printf("CORPUS_COM: guest_class_factory_roundtrip ok\n");

    CoUninitialize();
    CoUninitialize();
    printf("CORPUS_COM: PASS ALL\n");
    fflush(stdout);
    return 0;
}
