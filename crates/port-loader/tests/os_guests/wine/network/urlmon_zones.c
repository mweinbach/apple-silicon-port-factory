// Offline URI zone and security ID checks using the SDK's COM vtables.
// No registry writes, login, live transport, external navigation or UI.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

static ULONG calls;
static HRESULT STDMETHODCALLTYPE action(IInternetSecurityManager *self, LPCWSTR url, DWORD id, BYTE *policy,
                                        DWORD size, BYTE *context, DWORD length, DWORD flags,
                                        DWORD reserved) {
    DWORD value = 0;
    if (!self || !url || !policy || size != 4 || context || length || flags != PUAF_NOUI || reserved)
        return E_INVALIDARG;
    memcpy(&value, policy, 4);
    if (value != URLPOLICY_DISALLOW || id != URLACTION_FEATURE_ZONE_ELEVATION)
        return E_INVALIDARG;
    ++calls;
    return S_FALSE;
}
static IInternetSecurityManagerVtbl methods = {.ProcessUrlAction = action};
static IInternetSecurityManager custom = {&methods};

int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll");
    CHECK(url);
    BIND(url, CoInternetCreateZoneManager);
    BIND(url, CoInternetCreateSecurityManager);
    BIND(url, CoInternetIsFeatureZoneElevationEnabled);
    BIND(url, CreateUri);
    BIND(url, CompareSecurityIds);
    IInternetZoneManager *zones = NULL;
    CHECK(pCoInternetCreateZoneManager(NULL, &zones, 0) == S_OK && zones);
    DWORD id = 99, count = 99, zone = 99;
    CHECK(IInternetZoneManager_CreateZoneEnumerator(zones, &id, &count, 1) == E_INVALIDARG);
    CHECK(id == 99 && count == 99);
    CHECK(IInternetZoneManager_CreateZoneEnumerator(zones, &id, &count, 0) == S_OK && count >= 5);
    CHECK(IInternetZoneManager_GetZoneAt(zones, id, 3, &zone) == S_OK && zone == URLZONE_INTERNET);
    CHECK(IInternetZoneManager_DestroyZoneEnumerator(zones, id) == S_OK);
    CHECK(IInternetZoneManager_GetZoneAt(zones, id, 3, &zone) == E_INVALIDARG);
    ZONEATTRIBUTES data;
    memset(&data, 0xa3, sizeof(data));
    data.cbSize = sizeof(data);
    CHECK(IInternetZoneManager_GetZoneAttributes(zones, zone, &data) == S_OK);
    CHECK(!wcscmp(data.szDisplayName, L"Internet") && data.dwTemplateMinLevel == 0x11000);
    BYTE bytes[128];
    memset(bytes, 0xbc, sizeof(bytes));
    DWORD policy = 0;
    CHECK(IInternetZoneManager_GetZoneActionPolicy(zones, zone, URLACTION_SCRIPT_OVERRIDE_SAFETY, bytes + 1,
                                                   3, URLZONEREG_DEFAULT) == E_INVALIDARG);
    CHECK(bytes[1] == 0xbc);
    CHECK(IInternetZoneManager_GetZoneActionPolicy(zones, zone, URLACTION_SCRIPT_OVERRIDE_SAFETY, bytes + 1,
                                                   4, URLZONEREG_DEFAULT) == S_OK);
    memcpy(&policy, bytes + 1, sizeof(policy));
    CHECK(policy == URLPOLICY_DISALLOW && bytes[0] == 0xbc && bytes[5] == 0xbc);
    CHECK(!IInternetZoneManager_Release(zones));

    IInternetSecurityManager *security = NULL;
    CHECK(pCoInternetCreateSecurityManager(NULL, &security, 0) == S_OK && security);
    const WCHAR *name = L"https://Example.invalid:9001/dir?query=1#anchor";
    CHECK(IInternetSecurityManager_MapUrlToZone(security, L"file:///C:/sample.txt", &zone, 0) == S_OK);
    CHECK(zone == URLZONE_LOCAL_MACHINE);
    CHECK(IInternetSecurityManager_MapUrlToZone(security, name, &zone, 0) == S_OK &&
          zone == URLZONE_INTERNET);
    count = 1;
    CHECK(IInternetSecurityManager_GetSecurityId(security, name, bytes + 1, &count, 0) ==
          HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(count == 1);
    static const char expected[] = "https:example.invalid\x03\0\0\0";
    count = sizeof(bytes) - 2;
    CHECK(IInternetSecurityManager_GetSecurityId(security, name, bytes + 1, &count, 0) == S_OK);
    CHECK(count == sizeof(expected) - 1 && !memcmp(bytes + 1, expected, count));
    CHECK(bytes[0] == 0xbc && bytes[count + 1] == 0xbc);
    BYTE same[] = "http:example.invalid\x03\0\0\0";
    BYTE other[] = "https:sub.example.invalid\x03\0\0\0";
    BYTE ip[] = "http:127.0.0.1\x03\0\0\0";
    CHECK(pCompareSecurityIds(bytes + 1, count, same, sizeof(same) - 1, 0) == S_OK);
    CHECK(pCompareSecurityIds(bytes + 1, count, other, sizeof(other) - 1, 0) == S_FALSE);
    CHECK(pCompareSecurityIds(bytes + 1, count, ip, sizeof(ip) - 1, 0) == E_INVALIDARG);
    same[sizeof(same) - 2] = 0x80;
    CHECK(pCompareSecurityIds(bytes + 1, count, same, sizeof(same) - 1, 0) == E_INVALIDARG);
    CHECK(IInternetSecurityManager_ProcessUrlAction(security, name, URLACTION_SCRIPT_OVERRIDE_SAFETY,
                                                    bytes + 1, sizeof(policy), NULL, 0, PUAF_NOUI,
                                                    0) == S_FALSE);
    memcpy(&policy, bytes + 1, sizeof(policy));
    CHECK(policy == URLPOLICY_DISALLOW);
    const IID ex2id = {0xf1e50292, 0xa795, 0x4117, {0x8e, 0x09, 0x2b, 0x56, 0x0a, 0x72, 0xac, 0x60}};
    IInternetSecurityManagerEx2 *ex2 = NULL;
    CHECK(IInternetSecurityManager_QueryInterface(security, &ex2id, (void **)&ex2) == S_OK && ex2);
    IInternetSecurityManager_Release(security);
    IUri *uri = NULL;
    CHECK(pCreateUri(name, 0, 0, &uri) == S_OK && uri);
    zone = 99;
    CHECK(IUri_GetZone(uri, &zone) == E_NOTIMPL && zone == (DWORD)-1);
    BOOL has = TRUE;
    CHECK(IUri_HasProperty(uri, Uri_PROPERTY_ZONE, &has) == S_OK && !has);
    CHECK(IInternetSecurityManagerEx2_MapUrlToZoneEx2(ex2, uri, &zone, 0, NULL, NULL) == S_OK);
    CHECK(zone == URLZONE_INTERNET);
    CHECK(!IUri_Release(uri) && !IInternetSecurityManagerEx2_Release(ex2));
    CHECK(pCoInternetIsFeatureZoneElevationEnabled(NULL, name, &custom, GET_FEATURE_FROM_REGISTRY) == S_OK);
    CHECK(calls == 1);
    CHECK(FreeLibrary(url));
    puts("PASS urlmon_zones");
    return 0;
}
