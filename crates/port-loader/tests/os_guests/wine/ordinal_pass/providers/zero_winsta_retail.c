// Dynamic Win64 guest test for verified guest-local winsta.dll retail exports:
//   ServerLicensingLoadPolicy
//   ServerLicensingUnloadPolicy
// Cross-checks handle validation, policy catalog checks, active-policy unload
// rejection (ERROR_BUSY), deactivation + unload lifecycle, NULL local default
// handle semantics, closed-handle rejection, and withheld stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define POLICY_ID_NONE           0u
#define POLICY_ID_PER_DEVICE     2u
#define POLICY_ID_PER_USER       4u
#define POLICY_ID_NOT_CONFIGURED 5u

#ifndef ERROR_BUSY
#define ERROR_BUSY 170u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif

typedef HANDLE  (WINAPI *fn_ServerLicensingOpenA)(LPCSTR);
typedef HANDLE  (WINAPI *fn_ServerLicensingOpenW)(LPCWSTR);
typedef VOID    (WINAPI *fn_ServerLicensingClose)(HANDLE);
typedef BOOLEAN (WINAPI *fn_ServerLicensingGetAvailablePolicyIds)(HANDLE, PULONG *, PULONG);
typedef BOOLEAN (WINAPI *fn_ServerLicensingGetPolicy)(HANDLE, PULONG);
typedef ULONG   (WINAPI *fn_ServerLicensingSetPolicy)(HANDLE, ULONG, PULONG);
typedef BOOLEAN (WINAPI *fn_ServerLicensingDeactivateCurrentPolicy)(HANDLE);
typedef BOOLEAN (WINAPI *fn_ServerLicensingLoadPolicy)(HANDLE, ULONG);
typedef BOOLEAN (WINAPI *fn_ServerLicensingUnloadPolicy)(HANDLE, ULONG);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws = LoadLibraryW(L"winsta.dll");
    CHECK(k32 != NULL && ws != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ws));

    GET(ws, fn_ServerLicensingOpenA, ServerLicensingOpenA);
    GET(ws, fn_ServerLicensingOpenW, ServerLicensingOpenW);
    GET(ws, fn_ServerLicensingClose, ServerLicensingClose);
    GET(ws, fn_ServerLicensingGetAvailablePolicyIds, ServerLicensingGetAvailablePolicyIds);
    GET(ws, fn_ServerLicensingGetPolicy, ServerLicensingGetPolicy);
    GET(ws, fn_ServerLicensingSetPolicy, ServerLicensingSetPolicy);
    GET(ws, fn_ServerLicensingDeactivateCurrentPolicy, ServerLicensingDeactivateCurrentPolicy);
    GET(ws, fn_ServerLicensingLoadPolicy, ServerLicensingLoadPolicy);
    GET(ws, fn_ServerLicensingUnloadPolicy, ServerLicensingUnloadPolicy);

    /* Withheld exports still resolve in the export table as distinct thunks (not called). */
    const char *withheld_names[] = {
        "RemoteAssistancePrepareSystemRestore",
        "ServerGetInternetConnectorStatus",
        "WinStationActivateLicense",
        "WinStationAutoReconnect",
        "_WinStationBeepOpen",
        "_WinStationShadowTargetSetup",
        "_WinStationWaitForConnect",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(ws, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pServerLicensingLoadPolicy);
        CHECK((void *)fp != (void *)pServerLicensingUnloadPolicy);
    }

    HANDLE h_w = pServerLicensingOpenW(NULL);
    HANDLE h_a = pServerLicensingOpenA("localhost");
    CHECK(h_w != NULL && h_a != NULL);

    /* Cross-check available policy IDs with unaligned output slots. */
    BYTE raw_ids[sizeof(PULONG) + 4];
    BYTE raw_cnt[sizeof(ULONG) + 4];
    memset(raw_ids, 0xCC, sizeof(raw_ids));
    memset(raw_cnt, 0xCC, sizeof(raw_cnt));
    PULONG *pp_ids = (PULONG *)(void *)(raw_ids + 1);
    PULONG p_cnt = (PULONG)(void *)(raw_cnt + 1);
    CHECK(pServerLicensingGetAvailablePolicyIds(h_w, pp_ids, p_cnt) == 1);
    PULONG ids = NULL;
    ULONG count = 0;
    memcpy(&ids, pp_ids, sizeof(ids));
    memcpy(&count, p_cnt, sizeof(count));
    CHECK(ids != NULL && count == 3u);
    CHECK(LocalFree(ids) == NULL);

    /* Negative: bogus handle fails both Load and Unload with ERROR_INVALID_HANDLE. */
    HANDLE bogus = (HANDLE)(uintptr_t)0xdeadbeefULL;
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingLoadPolicy(bogus, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(bogus, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* Negative: unknown / NONE policy IDs fail with ERROR_NOT_FOUND. */
    const ULONG bad_ids[] = { POLICY_ID_NONE, 1u, 3u, 9999u };
    for (size_t i = 0; i < sizeof(bad_ids) / sizeof(bad_ids[0]); i++) {
        SetLastError(ERROR_SUCCESS);
        CHECK(pServerLicensingLoadPolicy(h_w, bad_ids[i]) == 0);
        CHECK(GetLastError() == ERROR_NOT_FOUND);
        SetLastError(ERROR_SUCCESS);
        CHECK(pServerLicensingUnloadPolicy(h_w, bad_ids[i]) == 0);
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    /* Negative: unloading a valid policy that has not been loaded fails with ERROR_NOT_FOUND. */
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(h_w, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    /* Positive: load Per-User policy and verify idempotent reload across open handles. */
    SetLastError(ERROR_INVALID_PARAMETER);
    CHECK(pServerLicensingLoadPolicy(h_w, POLICY_ID_PER_USER) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pServerLicensingLoadPolicy(h_a, POLICY_ID_PER_USER) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);

    /* Activate Per-User policy; unloading while active must fail with ERROR_BUSY. */
    ULONG status = 99u;
    ULONG cur = 0u;
    CHECK(pServerLicensingSetPolicy(h_w, POLICY_ID_PER_USER, &status) == ERROR_SUCCESS);
    CHECK(status == ERROR_SUCCESS);
    CHECK(pServerLicensingGetPolicy(h_a, &cur) == 1 && cur == POLICY_ID_PER_USER);

    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_BUSY);

    /* Deactivate current policy; unloading Per-User now succeeds once, then fails ERROR_NOT_FOUND. */
    CHECK(pServerLicensingDeactivateCurrentPolicy(h_w) == 1);
    CHECK(pServerLicensingGetPolicy(h_a, &cur) == 1 && cur == POLICY_ID_NONE);

    SetLastError(ERROR_INVALID_PARAMETER);
    CHECK(pServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    /* Default initial policy (POLICY_ID_NOT_CONFIGURED) is currently inactive and loaded:
       unload once, verify second unload fails, then reload via NULL handle. */
    CHECK(pServerLicensingUnloadPolicy(NULL, POLICY_ID_NOT_CONFIGURED) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(NULL, POLICY_ID_NOT_CONFIGURED) == 0);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    /* Positive + negative via NULL default local licensing handle with Per-Device policy. */
    CHECK(pServerLicensingLoadPolicy(NULL, POLICY_ID_PER_DEVICE) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pServerLicensingSetPolicy(NULL, POLICY_ID_PER_DEVICE, &status) == ERROR_SUCCESS);
    CHECK(status == ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(NULL, POLICY_ID_PER_DEVICE) == 0);
    CHECK(GetLastError() == ERROR_BUSY);

    /* Reload and switch active back to POLICY_ID_NOT_CONFIGURED, then unload Per-Device. */
    CHECK(pServerLicensingLoadPolicy(NULL, POLICY_ID_NOT_CONFIGURED) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pServerLicensingSetPolicy(NULL, POLICY_ID_NOT_CONFIGURED, &status) == ERROR_SUCCESS);
    CHECK(status == ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(NULL, POLICY_ID_PER_DEVICE) == 1);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(NULL, POLICY_ID_PER_DEVICE) == 0);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    /* Active POLICY_ID_NOT_CONFIGURED cannot be unloaded while active. */
    CHECK(pServerLicensingUnloadPolicy(h_w, POLICY_ID_NOT_CONFIGURED) == 0);
    CHECK(GetLastError() == ERROR_BUSY);

    /* Closed handles must be rejected by both Load and Unload. */
    pServerLicensingClose(h_w);
    pServerLicensingClose(h_a);
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingLoadPolicy(h_w, POLICY_ID_PER_USER) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    SetLastError(ERROR_SUCCESS);
    CHECK(pServerLicensingUnloadPolicy(h_a, POLICY_ID_NOT_CONFIGURED) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(FreeLibrary(ws));
    puts("PASS zero_winsta_retail");
    return 0;
}
