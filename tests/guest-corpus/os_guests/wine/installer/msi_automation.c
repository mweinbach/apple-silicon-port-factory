// Late binding over a temporary in-memory MSI database. Every service is
// resolved dynamically. No filesystem, installer or display side effects.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <oleauto.h>

static const GUID none = {0};
static const GUID installer_id = {0xc1090, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID factory_id = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID dispatch_id = {0x20400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

#define GET DISPATCH_PROPERTYGET
#define PUT DISPATCH_PROPERTYPUT
#define METHOD DISPATCH_METHOD
#define EQ(a, b) CHECK((a) == (b))
#define NAMED(o, name, d)                                                 \
    do {                                                                  \
        OLECHAR *str = L##name;                                           \
        DISPID id = -1;                                                   \
        EQ(IDispatch_GetIDsOfNames(o, &none, &str, 1, 0x409, &id), S_OK); \
        EQ(id, d);                                                        \
    } while (0)

typedef HRESULT(WINAPI *get_class)(REFCLSID, REFIID, LPVOID *);
typedef HRESULT(WINAPI *can_unload)(void);

static HRESULT invoke(IDispatch *obj, DISPID id, WORD flags, VARIANT *args, UINT count, VARIANT *result,
                      EXCEPINFO *except, UINT *error) {
    DISPID put = DISPID_PROPERTYPUT;
    DISPPARAMS p = {args, flags == PUT ? &put : NULL, count, flags == PUT ? 1u : 0u};
    unsigned char packed[sizeof(p) + 2];
    memset(packed, 0xaf, sizeof(packed));
    memcpy(packed + 1, &p, sizeof(p));
    return IDispatch_Invoke(obj, id, &none, 0x409, flags, (DISPPARAMS *)(packed + 1), result, except, error);
}

int main(void) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    HMODULE com = LoadLibraryW(L"ole32.dll");
    CHECK(msi && ole && com);
    __typeof__(&CLSIDFromProgID) from_id = (void *)GetProcAddress(com, "CLSIDFromProgID");
    __typeof__(&CoCreateInstance) create = (void *)GetProcAddress(com, "CoCreateInstance");
    __typeof__(&CoInitializeEx) init = (void *)GetProcAddress(com, "CoInitializeEx");
    __typeof__(&CoUninitialize) uninit = (void *)GetProcAddress(com, "CoUninitialize");
    CHECK(from_id && create && init && uninit);
    CHECK(SUCCEEDED(init(NULL, COINIT_APARTMENTTHREADED)));
    GUID clsid = {0};
    EQ(from_id(L"WindowsInstaller.Installer", &clsid), S_OK);
    CHECK(!memcmp(&clsid, &installer_id, sizeof(clsid)));
    IDispatch *late = NULL;
    EQ(create(&clsid, NULL, CLSCTX_INPROC_SERVER, &dispatch_id, (void **)&late), S_OK);
    CHECK(late);
    NAMED(late, "CreateRecord", 1);
    EQ(IDispatch_Release(late), 0u);
    uninit();
    get_class factory = (get_class)(void *)GetProcAddress(msi, "DllGetClassObject");
    can_unload unload = (can_unload)(void *)GetProcAddress(msi, "DllCanUnloadNow");
    __typeof__(&SysAllocString) alloc = (void *)GetProcAddress(ole, "SysAllocString");
    __typeof__(&SysFreeString) release = (void *)GetProcAddress(ole, "SysFreeString");
    __typeof__(&VariantClear) clear = (void *)GetProcAddress(ole, "VariantClear");
    CHECK(factory && unload && alloc && release && clear);
    EQ(unload(), S_OK);
    IClassFactory *cf = NULL;
    EQ(factory(&installer_id, &factory_id, (void **)&cf), S_OK);
    EQ(unload(), S_FALSE);
    IDispatch *installer = NULL;
    EQ(IClassFactory_CreateInstance(cf, NULL, &dispatch_id, (void **)&installer), S_OK);
    EQ(IClassFactory_Release(cf), 0u);
    NAMED(installer, "oPeNdAtAbAsE", 4);
    OLECHAR *strings[] = {L"CreateRecord", L"Count", L"Invalid"};
    DISPID ids[3] = {-2, -2, -2};
    EQ(IDispatch_GetIDsOfNames(installer, &none, strings, 3, 0x409, ids), DISP_E_UNKNOWNNAME);
    CHECK(ids[0] == 1 && ids[1] == 0 && ids[2] == -1);

    VARIANT args[2] = {{0}}, out = {0};
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = 3;
    V_VT(&args[1]) = VT_BSTR;
    V_BSTR(&args[1]) = alloc(L"");
    CHECK(V_BSTR(&args[1]));
    EQ(invoke(installer, 4, METHOD, args, 2, &out, NULL, NULL), S_OK);
    EQ(clear(&args[1]), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
    IDispatch *db = V_DISPATCH(&out);
    NAMED(db, "OpenView", 3);
    const WCHAR *queries[] = {L"CREATE TABLE Entry (Id SHORT NOT NULL, Label CHAR(16) PRIMARY KEY Id)",
                              L"INSERT INTO Entry VALUES (7,'seven')", L"SELECT * FROM Entry"};
    IDispatch *view = NULL;
    for (size_t i = 0; i < 3; i++) {
        V_VT(&args[0]) = VT_BSTR;
        V_BSTR(&args[0]) = alloc(queries[i]);
        EQ(invoke(db, 3, METHOD, args, 1, &out, NULL, NULL), S_OK);
        EQ(clear(&args[0]), S_OK);
        CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
        view = V_DISPATCH(&out);
        NAMED(view, "Execute", 1);
        EQ(invoke(view, 1, METHOD, NULL, 0, NULL, NULL, NULL), S_OK);
        if (i < 2)
            EQ(IDispatch_Release(view), 0u);
    }
    NAMED(view, "Fetch", 2);
    EQ(invoke(view, 2, METHOD, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
    IDispatch *row = V_DISPATCH(&out);
    NAMED(row, "FieldCount", 0);
    NAMED(row, "StringData", 1);
    EQ(invoke(row, 0, GET, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 2);
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = 2;
    unsigned char unaligned[sizeof(out) + 2];
    memset(unaligned, 0xa5, sizeof(unaligned));
    EQ(invoke(row, 1, GET, args, 1, (VARIANT *)(unaligned + 1), NULL, NULL), S_OK);
    memcpy(&out, unaligned + 1, sizeof(out));
    CHECK(unaligned[0] == 0xa5 && unaligned[sizeof(out) + 1] == 0xa5);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"seven"));
    EQ(clear(&out), S_OK);
    args[1] = args[0];
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"updated");
    EQ(invoke(row, 1, PUT, args, 2, NULL, NULL, NULL), S_OK);
    EQ(clear(&args[0]), S_OK);
    V_VT(&args[0]) = VT_DISPATCH;
    V_DISPATCH(&args[0]) = db;
    UINT error = 0xfeed;
    EQ(invoke(view, 3, METHOD, args, 2, NULL, NULL, &error), DISP_E_TYPEMISMATCH);
    EQ(error, 0u);
    V_DISPATCH(&args[0]) = row;
    EQ(invoke(view, 3, METHOD, args, 2, NULL, NULL, NULL), S_OK);
    V_I4(&args[1]) = 9;
    EXCEPINFO info = {0};
    EQ(invoke(view, 3, METHOD, args, 2, NULL, &info, NULL), DISP_E_EXCEPTION);
    CHECK(info.wCode == 1000 && info.bstrSource && info.bstrDescription);
    CHECK(!wcscmp(info.bstrDescription, L"Modify,Mode,Record"));
    release(info.bstrSource);
    release(info.bstrDescription);
    NAMED(view, "GetError", 6);
    EQ(invoke(view, 6, METHOD, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"01Id"));
    EQ(clear(&out), S_OK);
    EQ(IDispatch_Release(row), 0u);
    EQ(invoke(view, 2, METHOD, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && !V_DISPATCH(&out));
    NAMED(db, "Commit", 4);
    EQ(invoke(db, 4, METHOD, NULL, 0, NULL, NULL, NULL), S_OK);
    EQ(IDispatch_Release(db), 0u);
    EQ(IDispatch_Release(installer), 0u);
    EQ(unload(), S_FALSE);
    EQ(invoke(view, 1, METHOD, NULL, 0, NULL, NULL, NULL), S_OK);
    EQ(invoke(view, 2, METHOD, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
    row = V_DISPATCH(&out);
    EQ(IDispatch_Release(view), 0u);
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = 2;
    EQ(invoke(row, 1, GET, args, 1, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"updated"));
    EQ(clear(&out), S_OK);
    EQ(IDispatch_Release(row), 0u);
    EQ(unload(), S_OK);
    puts("PASS msi_automation");
    return 0;
}
