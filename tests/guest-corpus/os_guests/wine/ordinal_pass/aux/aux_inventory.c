#undef _WIN32_WINNT
#include "check.h"
#include <slpublic.h>

#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"slc.dll");
    CHECK(dll);
    BIND(SLGetInstalledSAMLicenseApplications); BIND(SLGetSAMLicense);
    BIND(SLInstallSAMLicense); BIND(SLUninstallSAMLicense);
    /* Exercise the public ABI without ever attempting a system installation.
       Synthetic XML round trips are tested directly inside the runtime. */
    UINT count = 44;
    GUID *ids = (GUID *)(uintptr_t)0x55;
    CHECK(p_SLGetInstalledSAMLicenseApplications(NULL, &ids) == E_INVALIDARG);
    CHECK(ids == (GUID *)(uintptr_t)0x55);
    CHECK(p_SLGetInstalledSAMLicenseApplications(&count, &ids) == S_OK && !count && !ids);
    GUID absent = {0xaab441, 0x97, 0xa, {1,2,3,4,5,6,7,8}};
    BYTE *data = (BYTE *)(uintptr_t)0x1133;
    count = 210;
    CHECK(p_SLGetSAMLicense(&absent, &count, &data) == (HRESULT)0xc004f011);
    CHECK(count == 210 && data == (BYTE *)(uintptr_t)0x1133);
    CHECK(p_SLInstallSAMLicense(NULL, 0, NULL) == E_INVALIDARG);
    CHECK(p_SLUninstallSAMLicense(NULL) == E_INVALIDARG);
    CHECK(p_SLGetInstalledSAMLicenseApplications(&count, &ids) == S_OK && !count && !ids);
    puts("PASS aux_inventory");
    return 0;
}
