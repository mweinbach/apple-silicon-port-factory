/* Virtual HKCR proxy metadata only, isolated under a volatile test subtree. */
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <rpcproxy.h>
#include <stddef.h>

_Static_assert(sizeof(ProxyFileInfo) == 80, "Win64 ProxyFileInfo size");
_Static_assert(offsetof(ProxyFileInfo, TableSize) == 40, "Win64 ProxyFileInfo layout");
_Static_assert(offsetof(CInterfaceStubHeader, DispatchTableCount) == 16, "Win64 stub header");

static __typeof__(&RegGetValueW) query;
static int check_string(const WCHAR *path, const WCHAR *name, const WCHAR *wanted) {
    WCHAR buffer[512];
    DWORD size = sizeof(buffer), type = 0;
    CHECK(query(HKEY_CLASSES_ROOT, path, name, RRF_RT_REG_SZ, &type, buffer, &size) == 0);
    CHECK(type == REG_SZ && size == (wcslen(wanted) + 1) * sizeof(WCHAR));
    CHECK(!memcmp(buffer, wanted, size));
    return 0;
}
#define BIND(lib, name)                                              \
    __typeof__(&name) p_##name = (void *)GetProcAddress(lib, #name); \
    CHECK(p_##name)
#define INTERFACE_KEY L"Interface\\{1234ABCD-0203-4455-6677-8899AABBCCDD}"
#define CLASS_ID L"{55112233-3344-5566-7788-99AABBCCDDEE}"
#define CLASS_KEY L"CLSID\\" CLASS_ID

static int metadata(HMODULE dll, HMODULE adv, HMODULE ole) {
    BIND(dll, NdrDllRegisterProxy);
    BIND(dll, NdrDllUnregisterProxy);
    BIND(adv, RegGetValueW);
    BIND(adv, RegSetKeyValueW);
    BIND(ole, CoGetPSClsid);
    query = p_RegGetValueW;
    IID id = {0x1234abcd, 0x0203, 0x4455, {0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd}};
    CLSID class_id = {0x55112233, 0x3344, 0x5566, {0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee}};
    CLSID resolved;
    CInterfaceStubVtbl stub = {0};
    stub.header.piid = &id;
    stub.header.DispatchTableCount = 7;
    PCInterfaceStubVtblList stubs[] = {&stub, NULL};
    PCInterfaceName names[] = {"IFixture", NULL};
    ProxyFileInfo info = {0};
    info.pStubVtblList = stubs;
    info.pNamesArray = names;
    info.TableSize = 1;
    info.TableVersion = 2;
    const ProxyFileInfo *files[] = {&info, NULL};
    CHECK(p_NdrDllRegisterProxy(NULL, files, &class_id) == E_HANDLE);
    CHECK(p_NdrDllRegisterProxy(dll, files + 1, &class_id) == E_NOINTERFACE);
    stub.header.DispatchTableCount = 1;
    CHECK(p_NdrDllRegisterProxy(dll, files, &class_id) == E_INVALIDARG);
    CHECK(p_CoGetPSClsid(&id, &resolved) == REGDB_E_IIDNOTREG);
    stub.header.DispatchTableCount = 7;
    CHECK(p_NdrDllRegisterProxy(dll, files, &class_id) == S_OK);
    CHECK(p_CoGetPSClsid(&id, &resolved) == S_OK && !memcmp(&resolved, &class_id, sizeof(CLSID)));
    CHECK(!check_string(INTERFACE_KEY, NULL, L"IFixture"));
    CHECK(!check_string(INTERFACE_KEY L"\\NumMethods", NULL, L"7"));
    CHECK(!check_string(INTERFACE_KEY L"\\ProxyStubClsid32", NULL, CLASS_ID));
    CHECK(!check_string(CLASS_KEY, NULL, L"PSFactoryBuffer"));
    CHECK(!check_string(CLASS_KEY L"\\InprocServer32", L"ThreadingModel", L"Both"));
    WCHAR module[512];
    DWORD n = GetModuleFileNameW(dll, module, 512);
    CHECK(n > 0 && n < 512);
    CHECK(!check_string(CLASS_KEY L"\\InprocServer32", NULL, module));
    const WCHAR custom[] = L"Preserve";
    CHECK(!p_RegSetKeyValueW(HKEY_CLASSES_ROOT, CLASS_KEY, L"Other", REG_SZ, custom, sizeof(custom)));
    CHECK(p_NdrDllUnregisterProxy(dll, files, &class_id) == S_OK);
    CHECK(p_CoGetPSClsid(&id, &resolved) == REGDB_E_IIDNOTREG);
    CHECK(!check_string(CLASS_KEY, L"Other", custom));
    DWORD size = 0;
    CHECK(query(HKEY_CLASSES_ROOT, CLASS_KEY L"\\InprocServer32", NULL, RRF_RT_REG_SZ, NULL, NULL, &size) ==
          ERROR_FILE_NOT_FOUND);
    CHECK(p_NdrDllRegisterProxy(dll, files, NULL) == S_OK);
    CHECK(p_CoGetPSClsid(&id, &resolved) == S_OK && !memcmp(&resolved, &id, sizeof(CLSID)));
    CHECK(p_NdrDllUnregisterProxy(dll, files, NULL) == S_OK);
    CHECK(p_CoGetPSClsid(&id, &resolved) == REGDB_E_IIDNOTREG);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(dll && adv && ole);
    BIND(adv, RegCreateKeyExW);
    BIND(adv, RegCloseKey);
    BIND(adv, RegDeleteTreeW);
    BIND(adv, RegOverridePredefKey);
    BIND(ole, CoInitializeEx);
    BIND(ole, CoUninitialize);
    CHECK(SUCCEEDED(p_CoInitializeEx(NULL, COINIT_MULTITHREADED)));
    const WCHAR fixture[] = L"RpcProxyFixture-{8697C142-D2BD-4355-A2C4-6D50B07435B7}";
    HKEY root = NULL;
    DWORD disposition = 0;
    CHECK(!p_RegCreateKeyExW(HKEY_CURRENT_USER, fixture, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                             &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    int failed = 1;
    if (p_RegOverridePredefKey(HKEY_CLASSES_ROOT, root) == 0) {
        failed = metadata(dll, adv, ole);
        if (p_RegOverridePredefKey(HKEY_CLASSES_ROOT, NULL) != 0)
            failed = 1;
    }
    CHECK(p_RegCloseKey(root) == 0);
    CHECK(p_RegDeleteTreeW(HKEY_CURRENT_USER, fixture) == 0);
    p_CoUninitialize();
    CHECK(FreeLibrary(ole) && FreeLibrary(adv) && FreeLibrary(dll));
    CHECK(!failed);
    puts("PASS rpc_registry");
    return 0;
}
