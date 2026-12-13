#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
struct _CRYPT_PROVIDER_DATA;
struct _CRYPT_PROVIDER_SGNR;
struct _CRYPT_PROVIDER_PRIVDATA;
#include <wintrust.h>
#include <softpub.h>

_Static_assert(sizeof(CRYPT_REGISTER_ACTIONID) == 200, "action structure");
_Static_assert(sizeof(CRYPT_PROVIDER_REGDEFUSAGE) == 40, "usage registration");
_Static_assert(sizeof(CRYPT_PROVIDER_DEFUSAGE) == 40, "usage data");

typedef BOOL (WINAPI *Add)(GUID *, DWORD, CRYPT_REGISTER_ACTIONID *);
typedef BOOL (WINAPI *Remove)(GUID *);
typedef BOOL (WINAPI *Load)(GUID *, CRYPT_PROVIDER_FUNCTIONS *);
typedef BOOL (WINAPI *Usage)(DWORD, const char *, CRYPT_PROVIDER_DEFUSAGE *);
typedef BOOL (WINAPI *RegisterUsage)(const char *, CRYPT_PROVIDER_REGDEFUSAGE *);
typedef BOOL (WINAPI *Callback)(const char *, CRYPT_PROVIDER_DEFUSAGE *);
typedef BOOL (WINAPI *SetFlags)(DWORD);
typedef void (WINAPI *GetFlags)(DWORD *);
typedef HRESULT (WINAPI *Server)(void);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE trust = LoadLibraryA("wintrust.dll"), legacy = LoadLibraryA("softpub.dll");
    CHECK(trust && legacy);
    Add add = (Add)GetProcAddress(trust, "WintrustAddActionID");
    Remove remove = (Remove)GetProcAddress(trust, "WintrustRemoveActionID");
    Load load = (Load)GetProcAddress(trust, "WintrustLoadFunctionPointers");
    SetFlags set = (SetFlags)GetProcAddress(trust, "WintrustSetRegPolicyFlags");
    GetFlags get = (GetFlags)GetProcAddress(trust, "WintrustGetRegPolicyFlags");
    Usage usage = (Usage)GetProcAddress(trust, "WintrustGetDefaultForUsage");
    RegisterUsage install = (RegisterUsage)GetProcAddress(trust, "WintrustAddDefaultForUsage");
    Callback alloc = (Callback)GetProcAddress(legacy, MAKEINTRESOURCEA(6));
    Callback release = (Callback)GetProcAddress(legacy, MAKEINTRESOURCEA(5));
    CHECK(add && remove && load && set && get && usage && install && alloc && release);
    CHECK(alloc == (Callback)GetProcAddress(legacy, "SoftpubLoadDefUsageCallData"));
    CHECK(release == (Callback)GetProcAddress(legacy, "SoftpubFreeDefUsageCallData"));
    DWORD old = 0, current = 0;
    get(&old);
    CHECK(set(old ^ WTPF_VERIFY_V1_OFF));
    get(&current);
    CHECK(set(old) && current == (old ^ WTPF_VERIFY_V1_OFF));

    GUID id = {0x51dc527a, 0x44f8, 0x4354, {0xa0,0x27,0x13,0x11,0x21,0xac,0xbe,0xd1}};
    CRYPT_REGISTER_ACTIONID reg = {0};
    reg.cbStruct = sizeof(reg);
    reg.sInitProvider.cbStruct = sizeof(reg.sInitProvider);
    reg.sInitProvider.pwszDLLName = L"wintrust.dll";
    reg.sInitProvider.pwszFunctionName = L"SoftpubInitialize";
    reg.sCertificatePolicyProvider = reg.sInitProvider;
    SetLastError(0);
    CHECK(!add(&id, WT_ADD_ACTION_ID_RET_RESULT_FLAG, &reg) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(add(&id, 0, &reg));
    CRYPT_PROVIDER_FUNCTIONS table = {0};
    table.cbStruct = sizeof(table);
    CHECK(load(&id, &table) && table.pfnInitialize && !table.pfnCertCheckPolicy);
    CHECK(!table.pfnSignatureTrust && !table.pfnFinalPolicy);
    CHECK(remove(&id) && load(&id, &table));
    CHECK(!table.pfnInitialize && table.pfnAlloc && table.pfnFree);
    SetLastError(0);
    CHECK(remove(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    CRYPT_PROVIDER_REGDEFUSAGE def = {0};
    def.cbStruct = sizeof(def);
    def.pgActionID = &id;
    const char *oid = "1.3.6.1.4.1.311.99999.201";
    CHECK(install(oid, &def));
    CRYPT_PROVIDER_DEFUSAGE data = {0};
    data.cbStruct = sizeof(data);
    CHECK(usage(DWACTION_ALLOCANDFILL, oid, &data));
    CHECK(!memcmp(&data.gActionID, &id, sizeof(id)) && !data.pDefPolicyCallbackData);
    CHECK(usage(DWACTION_FREE, oid, &data));
    CHECK(alloc(szOID_PKIX_KP_SERVER_AUTH, &data));
    HTTPSPolicyCallbackData *policy = data.pDefPolicyCallbackData;
    CHECK(policy && policy->cbStruct == sizeof(*policy) && policy->dwAuthType == AUTHTYPE_SERVER);
    CHECK(!policy->fdwChecks && !policy->pwszServerName && !data.pDefSIPClientData);
    CHECK(!release(szOID_PKIX_KP_CLIENT_AUTH, &data));
    CHECK(policy == data.pDefPolicyCallbackData);
    CHECK(release(szOID_PKIX_KP_SERVER_AUTH, &data) && !data.pDefPolicyCallbackData);
    CHECK(!release(szOID_PKIX_KP_SERVER_AUTH, &data));

    // Registrations affect only this probe's virtual registry.
    const char *pairs[][2] = {
        {"SoftpubDllRegisterServer", "SoftpubDllUnregisterServer"},
        {"mscat32DllRegisterServer", "mscat32DllUnregisterServer"},
        {"mssip32DllRegisterServer", "mssip32DllUnregisterServer"},
    };
    GUID verify = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    for (size_t i = 0; i < sizeof(pairs) / sizeof(pairs[0]); ++i) {
        Server attach = (Server)GetProcAddress(trust, pairs[i][0]);
        Server detach = (Server)GetProcAddress(trust, pairs[i][1]);
        CHECK(attach && detach && attach() == S_OK);
        if (!i) CHECK(load(&verify, &table) && table.pfnInitialize && table.pfnFinalPolicy);
        CHECK(detach() == S_OK);
        if (!i) {
            CHECK(load(&verify, &table) && !table.pfnInitialize && !table.pfnFinalPolicy);
            CHECK(attach() == S_OK);
        }
    }
    puts("PASS trust_registration");
    return 0;
}
