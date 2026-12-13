// One private, volatile HKLM override exercises read-only COM installer
// inventory. No product installation, host registry writes or file access.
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

#define PRODUCT L"{AF108F34-7E61-439D-A70D-367C9C73D50D}"
#define CODE L"43F801FA16E7D9347AD063C7C9375DD0"
#define PATCH L"{B91A458E-E80C-4661-B71E-88395125AA80}"
#define PATCHKEY L"E854A19BC08E16647BE188931552AA08"
#define UPGRADE L"{C49D5C29-65FA-45BB-ABA9-68D597EDC539}"
#define UPGRADEKEY L"92C5D94CAF56BB54BA9A865D79DE5C93"
#define INSTALLER L"Software\\Classes\\Installer\\"
#define ROOT INSTALLER L"Products\\" CODE
#define DATA L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\"
#define PROD DATA L"Products\\" CODE
#define PROPS PROD L"\\InstallProperties"
static int write_value(HKEY sandbox, const WCHAR *path, const WCHAR *key, DWORD kind, const void *value,
                       DWORD size) {
    HKEY reg;
    CHECK(RegCreateKeyExW(sandbox, path, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &reg, NULL) ==
          ERROR_SUCCESS);
    LSTATUS rc = RegSetValueExW(reg, key, 0, kind, value, size);
    CHECK(RegCloseKey(reg) == ERROR_SUCCESS && rc == ERROR_SUCCESS);
    return 0;
}
#define SET(sub, key, value) CHECK(!write_value(root, sub, key, REG_SZ, value, sizeof(value)))
#define FEATURE(name) SET(PROD L"\\Features", name, L"{vlQdpRj]=khdQ6uv{EQ")

static int exercise(HMODULE msi, HKEY root) {
    SET(ROOT, L"ProductName", L"Collection");
    SET(PROPS, L"LocalPackage", L"C:\\Cache\\test.msi");
    SET(INSTALLER L"Features\\" CODE, L"Core", L"");
    FEATURE(L"Core");
    SET(DATA L"Components\\" PATCHKEY, CODE, L"01bin\\fixture.dll");

    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole);
    typedef int(WINAPI * use_feature)(const WCHAR *, const WCHAR *);
    use_feature use = (use_feature)(void *)GetProcAddress(msi, "MsiUseFeatureW");
    get_class factory = (get_class)(void *)GetProcAddress(msi, "DllGetClassObject");
    can_unload unload = (can_unload)(void *)GetProcAddress(msi, "DllCanUnloadNow");
    __typeof__(&SysAllocString) alloc = (void *)GetProcAddress(ole, "SysAllocString");
    __typeof__(&VariantClear) clear = (void *)GetProcAddress(ole, "VariantClear");
    CHECK(use && factory && unload && alloc && clear);
    EQ(unload(), S_OK);
    IClassFactory *cf = NULL;
    EQ(factory(&installer_id, &factory_id, (void **)&cf), S_OK);
    IDispatch *installer = NULL;
    EQ(IClassFactory_CreateInstance(cf, NULL, &dispatch_id, (void **)&installer), S_OK);
    EQ(IClassFactory_Release(cf), 0u);
    NAMED(installer, "Features", 36);
    NAMED(installer, "FeatureState", 24);
    NAMED(installer, "FeatureUsageCount", 26);
    NAMED(installer, "FeatureUsageDate", 27);

    VARIANT args[2] = {{0}}, out = {0};
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"Core");
    V_VT(&args[1]) = VT_BSTR;
    V_BSTR(&args[1]) = alloc(PRODUCT);
    EQ(invoke(installer, 24, GET, args, 2, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 4);
    EQ(invoke(installer, 26, GET, args, 2, &out, NULL, NULL), DISP_E_EXCEPTION);
    EQ(use(PRODUCT, L"Core"), 4);
    EQ(invoke(installer, 26, GET, args, 2, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 1);
    EQ(invoke(installer, 27, GET, args, 2, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DATE && V_DATE(&out) > 0.0);
    EQ(clear(&args[0]), S_OK);
    EQ(invoke(installer, 36, GET, &args[1], 1, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
    IDispatch *list = V_DISPATCH(&out);
    NAMED(list, "Count", 1);
    NAMED(list, "Item", 0);
    NAMED(list, "_NewEnum", DISPID_NEWENUM);
    SET(INSTALLER L"Features\\" CODE, L"Aux", L"Core");
    FEATURE(L"Aux");
    EQ(invoke(installer, 36, GET, &args[1], 1, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_DISPATCH && V_DISPATCH(&out));
    IDispatch *changed = V_DISPATCH(&out);
    EQ(invoke(changed, 1, GET, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 2);
    EQ(IDispatch_Release(changed), 0u);
    V_VT(&args[0]) = VT_BSTR;
    V_BSTR(&args[0]) = alloc(L"Aux");
    EQ(invoke(installer, 23, GET, args, 2, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"Core"));
    EQ(clear(&out), S_OK);
    EQ(clear(&args[0]), S_OK);
    EQ(clear(&args[1]), S_OK);
    EQ(IDispatch_Release(installer), 0u);
    EQ(invoke(list, 1, GET, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 1);
    V_VT(&args[0]) = VT_I4;
    V_I4(&args[0]) = 1;
    EQ(invoke(list, 0, GET, args, 1, &out, NULL, NULL), DISP_E_BADINDEX);
    V_I4(&args[0]) = 0;
    EQ(invoke(list, 0, GET, args, 1, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"Core"));
    EQ(clear(&out), S_OK);
    EQ(invoke(list, DISPID_NEWENUM, GET, NULL, 0, &out, NULL, NULL), S_OK);
    CHECK(V_VT(&out) == VT_UNKNOWN && V_UNKNOWN(&out));
    static const GUID enum_id = {0x20404, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    IEnumVARIANT *e = NULL, *copy = NULL;
    EQ(IUnknown_QueryInterface(V_UNKNOWN(&out), &enum_id, (void **)&e), S_OK);
    EQ(clear(&out), S_OK);
    EQ(IDispatch_Release(list), 1u);
    EQ(unload(), S_FALSE);
    EQ(IEnumVARIANT_Clone(e, &copy), S_OK);
    EQ(IEnumVARIANT_Skip(e, 1), S_OK);
    EQ(IEnumVARIANT_Skip(e, 1), S_FALSE);
    unsigned char unaligned[2 * sizeof(VARIANT) + 2];
    memset(unaligned, 0xab, sizeof(unaligned));
    ULONG n = 99;
    EQ(IEnumVARIANT_Next(copy, 2, (VARIANT *)(unaligned + 1), &n), S_FALSE);
    CHECK(n == 1 && unaligned[0] == 0xab && unaligned[sizeof(unaligned) - 1] == 0xab);
    memcpy(&out, unaligned + 1, sizeof(out));
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"Core"));
    EQ(clear(&out), S_OK);
    EQ(IEnumVARIANT_Reset(copy), S_OK);
    EQ(IEnumVARIANT_Next(copy, 1, &out, NULL), S_OK);
    CHECK(V_VT(&out) == VT_BSTR && !wcscmp(V_BSTR(&out), L"Core"));
    EQ(clear(&out), S_OK);
    EQ(IEnumVARIANT_Release(copy), 0u);
    EQ(IEnumVARIANT_Release(e), 0u);
    EQ(unload(), S_OK);
    CHECK(FreeLibrary(ole));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE module = LoadLibraryW(L"msi.dll");
    CHECK(module);
    const WCHAR scratch[] = L"Software\\MsiAutomation_538C97C910BA";
    HKEY root;
    DWORD disposition;
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, scratch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                          &root, &disposition) == ERROR_SUCCESS);
    CHECK(disposition == REG_CREATED_NEW_KEY);
    LSTATUS overridden = RegOverridePredefKey(HKEY_LOCAL_MACHINE, root);
    int failed = overridden != ERROR_SUCCESS || exercise(module, root);
    LSTATUS reset = RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
    LSTATUS closed = RegCloseKey(root);
    LSTATUS deleted = RegDeleteTreeW(HKEY_CURRENT_USER, scratch);
    CHECK(FreeLibrary(module) && !reset && !closed && !deleted && !failed);
    puts("PASS msi_collections");
    return 0;
}
