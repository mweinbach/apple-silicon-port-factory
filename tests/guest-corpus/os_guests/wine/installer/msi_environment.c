// Process-only MSI Automation environment and read-only guest registry.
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
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole && msi);
    get_class factory = (get_class)(void *)GetProcAddress(msi, "DllGetClassObject");
    can_unload unload = (can_unload)(void *)GetProcAddress(msi, "DllCanUnloadNow");
    __typeof__(&SysAllocString) alloc = (void *)GetProcAddress(ole, "SysAllocString");
    __typeof__(&VariantClear) clear = (void *)GetProcAddress(ole, "VariantClear");
    CHECK(factory && unload && alloc && clear);
    EQ(unload(), S_OK);
    IClassFactory *cf = NULL;
    EQ(factory(&installer_id, &factory_id, (void **)&cf), S_OK);
    IDispatch *installer = NULL;
    EQ(IClassFactory_CreateInstance(cf, NULL, &dispatch_id, (void **)&installer), S_OK);
    EQ(IClassFactory_Release(cf), 0u);
    NAMED(installer, "RegistryValue", 11);
    NAMED(installer, "Environment", 12);
    VARIANT args[3] = {{0}}, out = {0};
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"");
    V_VT(&args[1]) = VT_BSTR;
    V_BSTR(&args[1]) = alloc(L"WindowsInstaller.Installer\\CLSID");
    V_VT(&args[2]) = VT_I4;
    V_I4(&args[2]) = 0;
    EQ(invoke(installer, 11, METHOD, args + 1, 2, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BOOL && V_BOOL(&out) == VARIANT_TRUE);
    EQ(invoke(installer, 11, METHOD, args, 3, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !lstrcmpW(V_BSTR(&out), L"{000C1090-0000-0000-C000-000000000046}"));
    EQ(clear(&out), S_OK);
    EQ(clear(&args[0]), S_OK);
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"MsiAbsent");
    EQ(invoke(installer, 11, METHOD, args, 3, &out, NULL, NULL), DISP_E_BADINDEX);
    EQ(clear(&args[0]), S_OK);
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = -1;
    EQ(invoke(installer, 11, METHOD, args, 3, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_EMPTY);
    EQ(clear(&args[1]), S_OK);

    const WCHAR variable[] = L"InstallerPrivateVariableA5F66412";
    WCHAR buf[64];
    SetLastError(0);
    CHECK(!GetEnvironmentVariableW(variable, buf, 64) && GetLastError() == ERROR_ENVVAR_NOT_FOUND);
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"Guest Value");
    V_VT(&args[1]) = VT_BSTR;
    V_BSTR(&args[1]) = alloc(variable);
    EQ(invoke(installer, 12, PUT, args, 2, NULL, NULL, NULL), S_OK);
    CHECK(GetEnvironmentVariableW(variable, buf, 64) == 11 && !lstrcmpW(buf, L"Guest Value"));
    CHECK(SetEnvironmentVariableW(variable, L"Updated"));
    EQ(invoke(installer, 12, GET, args + 1, 1, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !lstrcmpW(V_BSTR(&out), L"Updated"));
    CHECK(SetEnvironmentVariableW(variable, NULL));
    EQ(clear(&out), S_OK);
    EQ(clear(&args[0]), S_OK);
    EQ(clear(&args[1]), S_OK);
    EQ(IDispatch_Release(installer), 0u);
    EQ(unload(), S_OK);
    CHECK(FreeLibrary(msi) && FreeLibrary(ole));
    puts("PASS msi_environment");
    return 0;
}
