// QueryInterface can uninitialize and reinitialize COM on the issuing
// thread. A new STA cannot publish or consume the old table's packet.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <objbase.h>

#define OLEID(x) {x, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID clsid = OLEID(0x323), global_table = OLEID(0x146), unknown = OLEID(0);
static HRESULT(WINAPI *init)(void *, DWORD);
static void(WINAPI *uninit)(void);
static volatile LONG refs = 1;
static volatile BOOL retire;
static volatile HRESULT nested;

static ULONG WINAPI add_ref(IUnknown *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}

static ULONG WINAPI release(IUnknown *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}

static HRESULT WINAPI query(IUnknown *self, REFIID iid, void **out) {
    if (retire) {
        retire = FALSE;
        uninit();
        nested = init(NULL, COINIT_APARTMENTTHREADED);
    }
    *out = NULL;
    if (memcmp(iid, &unknown, sizeof(IID)))
        return E_NOINTERFACE;
    *out = self;
    add_ref(self);
    return S_OK;
}

static IUnknownVtbl vt = {query, add_ref, release};
static IUnknown object = {&vt};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    init = (void *)GetProcAddress(ole, "CoInitializeEx");
    uninit = (void *)GetProcAddress(ole, "CoUninitialize");
    __typeof__(&CoCreateInstance) create = (void *)GetProcAddress(ole, "CoCreateInstance");
    CHECK(init && uninit && create);
    CHECK(init(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    IGlobalInterfaceTable *table = NULL;
    CHECK(create(&clsid, NULL, CLSCTX_INPROC_SERVER, &global_table, (void **)&table) == S_OK && table);
    DWORD id = 0xffffffff;
    nested = E_FAIL;
    retire = TRUE;
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, &object, &unknown, &id) ==
          CO_E_OBJNOTCONNECTED);
    CHECK(nested == S_OK && !retire && refs == 1 && !id);
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, &object, &unknown, &id) == S_OK);
    CHECK(id && refs == 2);
    nested = E_FAIL;
    retire = TRUE;
    void *received = &object;
    HRESULT result = IGlobalInterfaceTable_GetInterfaceFromGlobal(table, id, &unknown, &received);
    if (result != CO_E_OBJNOTCONNECTED)
        fprintf(stderr,
                "GetInterfaceFromGlobal returned %#lx after reinit %#lx, refs %ld, retired %d, output %p\n",
                (unsigned long)result, (unsigned long)nested, refs, !retire, received);
    CHECK(result == CO_E_OBJNOTCONNECTED);
    CHECK(nested == S_OK && !retire && refs == 1 && !received);
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, id) == E_INVALIDARG);
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, &object, &unknown, &id) == S_OK);
    CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, id, &unknown, &received) == S_OK);
    CHECK(received == &object && refs == 3);
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, id) == S_OK);
    CHECK(IUnknown_Release((IUnknown *)received) == 1);
    CHECK(IGlobalInterfaceTable_Release(table) == 1);
    uninit();
    CHECK(FreeLibrary(ole));
    puts("PASS ole_retire");
    return 0;
}
