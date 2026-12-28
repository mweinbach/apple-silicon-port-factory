// Advertising an update does not install code or open Internet services.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>

#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(url, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE url = LoadLibraryW(L"urlmon.dll");
    CHECK(url && sizeof(SOFTDISTINFO) == 72 && sizeof(HIT_LOGGING_INFO) == 56);
    BIND(SetSoftwareUpdateAdvertisementState);
    BIND(GetSoftwareUpdateInfo);
    BIND(AsyncInstallDistributionUnit);
    BIND(FaultInIEFeature);
    BIND(IEInstallScope);
    BIND(CoInstall);
    BIND(IsLoggingEnabledA);
    BIND(IsLoggingEnabledW);
    BIND(WriteHitLogging);
    BIND(CreateUri);
    HRESULT (WINAPI *priv)(IUri *, void **) = (void *)GetProcAddress(url, "GetIUriPriv");
    BOOL (WINAPI *warning)(DWORD) = (void *)GetProcAddress(url, "ShouldShowIntranetWarningSecband");
    CHECK(priv && warning);
    LPCWSTR key = L"OfflineDistributionTest";
    SOFTDISTINFO info = { .cbSize = sizeof(info), .dwAdState = 0x11223344 };
    BYTE buffer[sizeof(info) + 2];
    memset(buffer, 0x6c, sizeof(buffer));
    memcpy(buffer + 1, &info, sizeof(info));
    SOFTDISTINFO *out = (SOFTDISTINFO *)(buffer + 1);
    CHECK(pGetSoftwareUpdateInfo(key, out) == E_FAIL && !memcmp(out, &info, sizeof(info)));
    CHECK(pSetSoftwareUpdateAdvertisementState(key, 2, 0x11220001, 0xff330006) == S_OK);
    CHECK(pSetSoftwareUpdateAdvertisementState(key, 4, 0, 0) == E_INVALIDARG);
    CHECK(pGetSoftwareUpdateInfo(key, out) == S_OK);
    memcpy(&info, out, sizeof(info));
    CHECK(info.dwAdState == 2 && info.dwAdvertisedVersionMS == 0x11220001 && info.dwAdvertisedVersionLS == 0xff330006);
    CHECK(!info.dwInstalledVersionMS && !info.dwUpdateVersionMS && !info.szTitle && !info.szHREF);
    CHECK(buffer[0] == 0x6c && buffer[sizeof(buffer) - 1] == 0x6c);
    WCHAR endpoint[] = L"https://site.invalid/no-download.cab";
    CHECK(pAsyncInstallDistributionUnit(NULL,NULL,NULL,0,0,endpoint,NULL,NULL,0) == INET_E_CODE_INSTALL_SUPPRESSED);
    CHECK(pAsyncInstallDistributionUnit(NULL,NULL,NULL,0,0,endpoint,NULL,buffer,0) == E_INVALIDARG);
    uCLSSPEC spec = { .tyspec = TYSPEC_CLSID };
    CHECK(pCoInstall(NULL,0,&spec,NULL,endpoint) == E_INVALIDARG);
    QUERYCONTEXT query = {.dwContext=CLSCTX_INPROC_SERVER};
    CHECK(pFaultInIEFeature(NULL,&spec,&query,FIEF_FLAG_PEEK) == S_FALSE);
    CHECK(pFaultInIEFeature(NULL,&spec,&query,FIEF_FLAG_FORCE_JITUI) == E_ACCESSDENIED);
    CHECK(!query.dwVersionHi && !query.dwVersionLo);
    spec.tyspec = TYSPEC_MIMETYPE;
    CHECK(pCoInstall(NULL,0,&spec,&query,NULL) == CS_E_PACKAGE_NOTFOUND);
    DWORD scope = 99;
    CHECK(pIEInstallScope(&scope) == E_FAIL && !scope);
    CHECK(!pIsLoggingEnabledA(NULL) && !pIsLoggingEnabledW(endpoint) && !warning(0));
    HIT_LOGGING_INFO hit = { .dwStructSize = sizeof(hit) };
    CHECK(!pWriteHitLogging(&hit) && GetLastError() == ERROR_NOT_SUPPORTED);
    IUri *uri = NULL;
    CHECK(pCreateUri(endpoint,0,0,&uri) == S_OK && uri);
    void *result = uri;
    CHECK(priv(uri,&result) == E_NOTIMPL && !result);
    CHECK(IUri_Release(uri) == 0);
    puts("PASS internet_urlmon_software");
    return 0;
}
