// Win10 TH2 credui!CreduiStringArrayFactory: the last object or server
// lock, not just the caller's factory reference, keeps the DLL loaded.
#define COBJMACROS
#include "check.h"
#include <objidl.h>

static const GUID cls = {0x82bd0e67,0x9fea,0x4748,{0x86,0x72,0xd5,0xef,0xe5,0xb7,0x79,0xb0}};
static const GUID factory = {1,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID strings = {0x101,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};

int main(void) {
    HMODULE mod = LoadLibraryW(L"credui.dll");
    CHECK(mod);
    HRESULT (WINAPI *get)(REFCLSID,REFIID,void **) =
        (void *)GetProcAddress(mod, "DllGetClassObject");
    HRESULT (WINAPI *unload)(void) = (void *)GetProcAddress(mod, "DllCanUnloadNow");
    CHECK(get && unload);
    IClassFactory *a = NULL, *b = NULL;
    CHECK(get(&cls, &factory, (void **)&a) == S_OK && a);
    CHECK(unload() == S_FALSE);
    CHECK(get(&cls, &unknown, (void **)&b) == S_OK && b && b != a);
    IClassFactory *alias = NULL;
    CHECK(IUnknown_QueryInterface((IUnknown *)b, &factory, (void **)&alias) == S_OK && alias == b);
    CHECK(IUnknown_Release((IUnknown *)b) == 1);
    CHECK(IClassFactory_LockServer(a, TRUE) == S_OK);
    CHECK(IClassFactory_Release(a) == 0);
    CHECK(IClassFactory_Release(alias) == 0);
    CHECK(unload() == S_FALSE);
    CHECK(get(&cls, &factory, (void **)&a) == S_OK && a);
    CHECK(IClassFactory_LockServer(a, FALSE) == S_OK);
    IEnumString *e = (void *)1;
    CHECK(IClassFactory_CreateInstance(a, (IUnknown *)a, &strings, (void **)&e) == CLASS_E_NOAGGREGATION && !e);
    CHECK(IClassFactory_CreateInstance(a, NULL, &factory, (void **)&e) == E_NOINTERFACE && !e);
    CHECK(IClassFactory_CreateInstance(a, NULL, &strings, (void **)&e) == S_OK && e);
    CHECK(IClassFactory_Release(a) == 0 && unload() == S_FALSE);
    IUnknown *u = NULL;
    CHECK(IEnumString_QueryInterface(e, &unknown, (void **)&u) == S_OK && (void *)u == e);
    CHECK(IEnumString_Release(e) == 1);
    ULONG got = 99;
    LPOLESTR text[2] = {(LPOLESTR)1, (LPOLESTR)2};
    CHECK(IEnumString_Next(e, 2, text, NULL) == E_INVALIDARG);
    CHECK(IEnumString_Next(e, 2, text, &got) == S_FALSE && got == 0);
    CHECK(text[0] == (LPOLESTR)1 && text[1] == (LPOLESTR)2);
    CHECK(IEnumString_Reset(e) == S_OK && IEnumString_Next(e, 1, text, NULL) == S_FALSE);
    CHECK(IEnumString_Skip(e, 1) == E_NOTIMPL);
    CHECK(IEnumString_Clone(e, NULL) == E_NOTIMPL);
    CHECK(IUnknown_Release(u) == 0 && unload() == S_OK);
    CHECK(get(&unknown, &factory, (void **)&a) == CLASS_E_CLASSNOTAVAILABLE && !a);
    CHECK(get(&cls, &strings, (void **)&a) == E_NOINTERFACE && !a);
    CHECK(get(&cls, &factory, NULL) == E_INVALIDARG && unload() == S_OK);
    puts("PASS zero_factory485");
    return 0;
}
