// Exercise argument ordering and a malformed, privately created MSP.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>
#define SLOT(name,n) __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name && (void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(n)))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    SLOT(MsiApplyPatchA,174);
    SLOT(MsiApplyPatchW,175);
    SLOT(MsiRemovePatchesA,237);
    SLOT(MsiRemovePatchesW,238);
    SLOT(MsiApplyMultiplePatchesA,239);
    SLOT(MsiApplyMultiplePatchesW,240);
    typedef UINT (WINAPI *migration)(void *,void *,void *,DWORD);
    typedef UINT (__cdecl *custom_action)(DWORD,const GUID *);
    migration migrate_a = (void *)GetProcAddress(msi,"Migrate10CachedPackagesA");
    migration migrate = (void *)GetProcAddress(msi,"Migrate10CachedPackagesW");
    CHECK(migrate_a && (void *)migrate_a == (void *)GetProcAddress(msi,MAKEINTRESOURCEA(235)));
    custom_action action = (void *)GetProcAddress(msi,"__wine_msi_call_dll_function");
    CHECK(action && migrate && (void *)migrate == (void *)GetProcAddress(msi,MAKEINTRESOURCEA(236)));
    const char *product = "{4E1732B2-AC34-4D23-8A4E-97A9A9FC854A}";
    const WCHAR *wproduct = L"{4E1732B2-AC34-4D23-8A4E-97A9A9FC854A}";
    const WCHAR *patch = L"{AA715F39-B131-481D-81BE-4832082FCEA2}";
    CHECK(pMsiApplyPatchA(NULL,NULL,INSTALLTYPE_DEFAULT,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiApplyPatchW(L"file",wproduct,INSTALLTYPE_DEFAULT,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiApplyPatchA("missing",NULL,INSTALLTYPE_SINGLE_INSTANCE,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiRemovePatchesA(product,NULL,INSTALLTYPE_SINGLE_INSTANCE,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiRemovePatchesW(patch,wproduct,INSTALLTYPE_DEFAULT,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiRemovePatchesW(patch,wproduct,INSTALLTYPE_SINGLE_INSTANCE,NULL) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiApplyMultiplePatchesA("a;  ;b",NULL,NULL) == ERROR_INVALID_NAME);
    CHECK(pMsiApplyMultiplePatchesW(L"file",NULL,L"") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiApplyMultiplePatchesW(L"file",NULL,L"/help") == ERROR_INVALID_COMMAND_LINE);
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH,dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir,L"msp",0,file));
    CHECK(pMsiApplyPatchW(file,NULL,INSTALLTYPE_DEFAULT,NULL) == ERROR_PATCH_PACKAGE_INVALID);
    CHECK(DeleteFileW(file));
    CHECK(pMsiApplyMultiplePatchesW(file,NULL,NULL) == ERROR_PATCH_PACKAGE_OPEN_FAILED);
    GUID id = {0x12345678,0x1234,0x5678,{0,1,2,3,4,5,6,7}};
    CHECK(action(1,NULL) == ERROR_INVALID_PARAMETER);
    CHECK(action(0xfeed0123,&id) == RPC_S_SERVER_UNAVAILABLE);
    SetLastError(0x1771);
    CHECK(migrate(NULL,NULL,&id,0) == 0 && GetLastError() == 0x1771);
    CHECK(migrate_a(&id,NULL,NULL,~0u) == 0 && GetLastError() == 0x1771);
    CHECK(id.Data1 == 0x12345678 && id.Data4[7] == 7);
    puts("PASS installer_servicing");
    return 0;
}
