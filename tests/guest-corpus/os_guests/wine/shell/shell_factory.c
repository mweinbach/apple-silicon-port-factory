// x64 class factory entry points, guest LPFNCREATEINSTANCE callback and
// QueryCancelAutoPlay class moniker. This does not register any handlers.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

static const GUID factory_iid = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID desktop_id = {0x00021400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID folder_iid = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID moniker_id = {0x0000031a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

static int calls;
static IShellFolder *desktop;
static HRESULT CALLBACK on_create(IUnknown *outer, REFIID iid, void **out) {
    ++calls;
    if (outer != (IUnknown *)desktop || !iid || !out || *out)
        return E_INVALIDARG;
    return IShellFolder_QueryInterface(desktop, iid, out);
}

typedef HRESULT(CALLBACK *Constructor)(IUnknown *, REFIID, void **);
typedef HRESULT(WINAPI *MakeFactory)(REFIID, void **, Constructor, DWORD *, REFIID);
typedef HRESULT(WINAPI *GetClass)(REFCLSID, REFIID, void **);

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && ole);
    MakeFactory create = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(70));
    GetClass get = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(128));
    CHECK(create && get && (void *)get == (void *)GetProcAddress(shell, "DllGetClassObject"));
    CHECK(!GetProcAddress(shell, "SHCreateDefClassObject") && !GetProcAddress(shell, "SHDllGetClassObject"));
    CHECK(!GetProcAddress(shell, "#70") && !GetProcAddress(shell, "#128"));
    IClassFactory *factory = NULL;
    CHECK(get(&folder_iid, &factory_iid, (void **)&factory) == CLASS_E_CLASSNOTAVAILABLE && !factory);
    CHECK(get(&desktop_id, &folder_iid, (void **)&factory) == E_NOINTERFACE && !factory);
    CHECK(get(&desktop_id, &factory_iid, (void **)&factory) == S_OK && factory);
    CHECK(IClassFactory_CreateInstance(factory, NULL, &folder_iid, (void **)&desktop) == S_OK && desktop);
    CHECK(IClassFactory_Release(factory) == 0);
    BYTE count[6] = {0xa9, 7, 0, 0, 0, 0xa9};
    DWORD *refs = (DWORD *)(count + 1);
    factory = NULL;
    CHECK(create(&unknown_iid, (void **)&factory, on_create, refs, &folder_iid) == E_NOINTERFACE);
    CHECK(count[1] == 7 && !factory);
    CHECK(create(&factory_iid, (void **)&factory, on_create, refs, &folder_iid) == S_OK && factory);
    CHECK(count[1] == 8 && IClassFactory_AddRef(factory) == 2 && count[1] == 8);
    IUnknown *obj = (IUnknown *)desktop;
    CHECK(IClassFactory_CreateInstance(factory, (IUnknown *)desktop, &factory_iid, (void **)&obj) ==
              E_NOINTERFACE &&
          !obj && calls == 0);
    CHECK(IClassFactory_CreateInstance(factory, (IUnknown *)desktop, &folder_iid, (void **)&obj) == S_OK &&
          obj == (IUnknown *)desktop && calls == 1);
    IUnknown_Release(obj);
    CHECK(IClassFactory_CreateInstance(factory, (IUnknown *)desktop, &unknown_iid, (void **)&obj) == S_OK &&
          obj == (IUnknown *)desktop && calls == 2);
    IUnknown_Release(obj);
    CHECK(IClassFactory_Release(factory) == 1 && count[1] == 8);
    CHECK(IClassFactory_Release(factory) == 0 && count[1] == 7 && count[0] == 0xa9 && count[5] == 0xa9);
    IShellFolder_Release(desktop);

    HRESULT(WINAPI * autoplay)(IMoniker **) =
        (void *)GetProcAddress(shell, "SHCreateQueryCancelAutoPlayMoniker");
    __typeof__(&CoTaskMemFree) free_mem = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(autoplay && free_mem && autoplay(NULL) == E_INVALIDARG);
    IMoniker *moniker = NULL;
    CHECK(autoplay(&moniker) == S_OK && moniker);
    DWORD kind = 0;
    CLSID cls;
    CHECK(IMoniker_IsSystemMoniker(moniker, &kind) == S_OK && kind == MKSYS_CLASSMONIKER);
    CHECK(IMoniker_GetClassID(moniker, &cls) == S_OK && !memcmp(&cls, &moniker_id, sizeof(cls)));
    WCHAR *name = NULL;
    CHECK(IMoniker_GetDisplayName(moniker, NULL, NULL, &name) == S_OK && name);
    CHECK(!_wcsicmp(name, L"clsid:331f1768-05a9-4ddd-b86e-dae34ddc998a:"));
    free_mem(name);
    CHECK(IMoniker_Release(moniker) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(shell));
    puts("shell_factory OK");
    puts("PASS shell_factory");
    return 0;
}
