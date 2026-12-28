// Verify Win64 state and mode validation without scheduling a system installation.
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
    SLOT(MsiCollectUserInfoA,9);
    SLOT(MsiCollectUserInfoW,10);
    SLOT(MsiConfigureFeatureA,11);
    SLOT(MsiConfigureFeatureW,14);
    SLOT(MsiInstallMissingComponentA,83);
    SLOT(MsiInstallMissingComponentW,84);
    SLOT(MsiInstallMissingFileA,85);
    SLOT(MsiInstallMissingFileW,86);
    SLOT(MsiReinstallFeatureA,126);
    SLOT(MsiReinstallFeatureW,129);
    SLOT(MsiNotifySidChangeA,229);
    SLOT(MsiNotifySidChangeW,230);
    const char *a = "{6C34D41D-7B7A-41A3-B089-ADCA03D82A32}";
    const WCHAR *w = L"{6C34D41D-7B7A-41A3-B089-ADCA03D82A32}";
    const WCHAR *c = L"{7F55D0C6-41A6-49B5-AC1E-5E50A3BB2FCA}";
    CHECK(pMsiCollectUserInfoA(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiCollectUserInfoW(w) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiConfigureFeatureA(a,"Tree",INSTALLSTATE_UNKNOWN) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiConfigureFeatureW(w,L"Tree",INSTALLSTATE_LOCAL) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiReinstallFeatureA(a,NULL,REINSTALLMODE_FILEMISSING) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiReinstallFeatureW(w,L"Tree",REINSTALLMODE_FILEMISSING) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiInstallMissingComponentA(a,a,INSTALLSTATE_ADVERTISED) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiInstallMissingComponentW(w,c,INSTALLSTATE_DEFAULT) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiInstallMissingFileA(a,"") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiInstallMissingFileW(w,L"Source") == ERROR_UNKNOWN_PRODUCT);
    SetLastError(0x1234);
    CHECK(pMsiNotifySidChangeA(NULL,"S-1-5-21-63231-82-1001-2740") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiNotifySidChangeW(L"S-1-5-21-63231-82-1001-2740", L"not a SID") == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x1234);
    CHECK(pMsiNotifySidChangeA("S-1-5-21-63231-82-1001-2740","S-1-5-21-63231-82-1001-2740") == 0);
    puts("PASS installer_maintenance");
    return 0;
}
