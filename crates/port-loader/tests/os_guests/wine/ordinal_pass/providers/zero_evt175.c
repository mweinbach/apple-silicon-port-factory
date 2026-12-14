// Dynamic Win64 guest test for retail-verified slc.dll!SLRegisterWindowsEvent
// and slc.dll!SLUnregisterWindowsEvent (crates/win32-rt/src/misc/slc/evt175.rs).
// Verifies slc.dll-only export boundaries, retail NULL-argument ordering,
// forwarding to SLRegisterEvent/SLUnregisterEvent with WINDOWS_APPLICATION_ID
// ({55c92734-d682-4d71-983e-d6ec3f16059f}), cross-DLL interoperability with
// sppc.dll, live signaling / fail-closed admin gating via SLFireEvent,
// handle lifecycle & DuplicateHandle object identity, odd-aligned strings,
// guard-page bounds, and LastError preservation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *sl_open_t)(HANDLE *);
typedef HRESULT (WINAPI *sl_close_t)(HANDLE);
typedef HRESULT (WINAPI *sl_get_slid_list_t)(
    HANDLE, DWORD, const GUID *, DWORD, UINT *, GUID **);
typedef HRESULT (WINAPI *sl_register_event_t)(HANDLE, PCWSTR, const GUID *, HANDLE);
typedef HRESULT (WINAPI *sl_unregister_event_t)(HANDLE, PCWSTR, const GUID *, HANDLE);
typedef HRESULT (WINAPI *sl_fire_event_t)(HANDLE, PCWSTR, const GUID *);
typedef HRESULT (WINAPI *sl_register_win_event_t)(PCWSTR, HANDLE);
typedef HRESULT (WINAPI *sl_unregister_win_event_t)(PCWSTR, HANDLE);
typedef HRESULT (WINAPI *sl_persist_app_policies_t)(const GUID *, const GUID *, DWORD);
typedef BOOL (WINAPI *check_token_membership_t)(HANDLE, PSID, PBOOL);

#define LOAD(dll, type, var, sym)                               \
    type var = (type)(void *)GetProcAddress((dll), #sym);       \
    CHECK((var) != NULL)

#define SL_E_INVALID_EVENT_ID           ((HRESULT)0xC004F019u)
#define SL_E_EVENT_NOT_REGISTERED       ((HRESULT)0xC004F01Au)
#define SL_E_EVENT_ALREADY_REGISTERED   ((HRESULT)0xC004F01Bu)

static const GUID EXPECTED_WIN_APP = {
    0x55C92734u, 0xD682u, 0x4D71u,
    { 0x98, 0x3E, 0xD6, 0xEC, 0x3F, 0x16, 0x05, 0x9F }
};

static const GUID OTHER_APP = {
    0x1750A001u, 0x2233u, 0x4455u,
    { 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD }
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE slc = LoadLibraryW(L"slc.dll");
    HMODULE sppc = LoadLibraryW(L"sppc.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(slc != NULL && sppc != NULL && advapi != NULL && slc != sppc);
    CHECK(is_port_builtin(slc) && is_port_builtin(sppc));

    LOAD(slc, sl_register_win_event_t, p_reg_win, SLRegisterWindowsEvent);
    LOAD(slc, sl_unregister_win_event_t, p_unreg_win, SLUnregisterWindowsEvent);

    // Wine 12 & retail boundary: Windows event wrappers live on slc.dll only.
    CHECK(GetProcAddress(sppc, "SLRegisterWindowsEvent") == NULL);
    CHECK(GetProcAddress(sppc, "SLUnregisterWindowsEvent") == NULL);

    LOAD(slc, sl_open_t, p_open, SLOpen);
    LOAD(sppc, sl_close_t, p_close, SLClose);
    LOAD(sppc, sl_get_slid_list_t, p_get_slids, SLGetSLIDList);
    LOAD(slc, sl_register_event_t, p_slc_reg, SLRegisterEvent);
    LOAD(sppc, sl_register_event_t, p_sppc_reg, SLRegisterEvent);
    LOAD(sppc, sl_unregister_event_t, p_sppc_unreg, SLUnregisterEvent);
    LOAD(sppc, sl_fire_event_t, p_fire, SLFireEvent);
    LOAD(slc, sl_persist_app_policies_t, p_persist, SLPersistApplicationPolicies);
    LOAD(advapi, check_token_membership_t, p_check_member, CheckTokenMembership);

    HANDLE hslc = NULL;
    CHECK(p_open(&hslc) == S_OK && hslc != NULL);

    UINT count = 0;
    GUID *win_app = NULL;
    GUID *win_sku = NULL;
    CHECK(p_get_slids(hslc, 0, NULL, 0, &count, &win_app) == S_OK && count == 1 && win_app != NULL);
    CHECK(memcmp(win_app, &EXPECTED_WIN_APP, sizeof(GUID)) == 0);
    CHECK(p_get_slids(hslc, 0, win_app, 1, &count, &win_sku) == S_OK && count == 1 && win_sku != NULL);

    const WCHAR *k_state = L"msft:rm/event/licensingstatechanged";
    const WCHAR *k_policy = L"msft:rm/event/policychanged";
    const WCHAR *k_notif = L"msft:rm/event/usernotification";

    HANDLE ev_a = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_b = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_c = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_tmp = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE mutex = CreateMutexW(NULL, FALSE, NULL);
    CHECK(ev_a != NULL && ev_b != NULL && ev_c != NULL && ev_tmp != NULL && mutex != NULL);

    // 1. Positive forwarding & cross-DLL table sharing on all three SL_EVENT_* IDs.
    SetLastError(0x13572468u);
    CHECK(p_reg_win(k_policy, ev_a) == S_OK);
    CHECK(GetLastError() == 0x13572468u);

    // Duplicate registration collides across slc!SLRegisterWindowsEvent and sppc!SLRegisterEvent.
    CHECK(p_reg_win(k_policy, ev_a) == SL_E_EVENT_ALREADY_REGISTERED);
    CHECK(p_sppc_reg(hslc, k_policy, win_app, ev_a) == SL_E_EVENT_ALREADY_REGISTERED);

    // Distinct app GUID does not collide; distinct Windows event kinds do not collide.
    CHECK(p_slc_reg(hslc, k_policy, &OTHER_APP, ev_a) == S_OK);
    CHECK(p_reg_win(k_state, ev_a) == S_OK);
    CHECK(p_reg_win(k_notif, ev_a) == S_OK);
    CHECK(p_reg_win(k_policy, ev_b) == S_OK);
    CHECK(p_unreg_win(k_policy, ev_c) == SL_E_EVENT_NOT_REGISTERED);

    // DuplicateHandle shares kernel Event object identity with the registered handle.
    HANDLE dup_a = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), ev_a, GetCurrentProcess(), &dup_a, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(dup_a != NULL && dup_a != ev_a);
    CHECK(p_reg_win(k_policy, dup_a) == SL_E_EVENT_ALREADY_REGISTERED);
    CHECK(p_unreg_win(k_policy, dup_a) == S_OK);
    CHECK(p_unreg_win(k_policy, ev_a) == SL_E_EVENT_NOT_REGISTERED);
    CHECK(CloseHandle(dup_a));
    CHECK(p_reg_win(k_policy, ev_a) == S_OK);

    // Register via sppc!SLRegisterEvent(WINDOWS_APPLICATION_ID) and unregister via SLUnregisterWindowsEvent.
    CHECK(p_sppc_reg(hslc, k_notif, win_app, ev_c) == S_OK);
    CHECK(p_reg_win(k_notif, ev_c) == SL_E_EVENT_ALREADY_REGISTERED);
    CHECK(p_unreg_win(k_notif, ev_c) == S_OK);
    CHECK(p_sppc_unreg(hslc, k_notif, win_app, ev_c) == SL_E_EVENT_NOT_REGISTERED);

    // Policy persistence coexists cleanly without forging signals.
    CHECK(p_persist(win_app, win_sku, 0) == S_OK);
    CHECK(WaitForSingleObject(ev_a, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ev_b, 0) == WAIT_TIMEOUT);

    // 2. Live event signaling / fail-closed admin gating via SLFireEvent.
    static const BYTE k_admins_sid[16] = {
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0
    };
    BOOL is_admin = FALSE;
    CHECK(p_check_member(NULL, (PSID)(const void *)k_admins_sid, &is_admin));

    CHECK(p_fire(hslc, L"invalid", win_app) == SL_E_INVALID_EVENT_ID);
    HRESULT fire_hr = p_fire(hslc, k_policy, win_app);
    if (is_admin) {
        CHECK(fire_hr == S_OK);
        CHECK(WaitForSingleObject(ev_a, 0) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(ev_b, 0) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(ev_c, 0) == WAIT_TIMEOUT);
        CHECK(ResetEvent(ev_a) && ResetEvent(ev_b));
    } else {
        CHECK(fire_hr == E_ACCESSDENIED);
        CHECK(WaitForSingleObject(ev_a, 0) == WAIT_TIMEOUT);
        CHECK(WaitForSingleObject(ev_b, 0) == WAIT_TIMEOUT);
    }

    // Cross-DLL unregister via sppc!SLUnregisterEvent and cleanup of remaining listeners.
    CHECK(p_sppc_unreg(hslc, k_policy, win_app, ev_a) == S_OK);
    CHECK(p_unreg_win(k_policy, ev_a) == SL_E_EVENT_NOT_REGISTERED);
    CHECK(p_unreg_win(k_policy, ev_b) == S_OK);
    CHECK(p_unreg_win(k_state, ev_a) == S_OK);
    CHECK(p_unreg_win(k_notif, ev_a) == S_OK);
    CHECK(p_sppc_unreg(hslc, k_policy, &OTHER_APP, ev_a) == S_OK);
    CHECK(p_fire(hslc, k_policy, win_app) == (is_admin ? SL_E_EVENT_NOT_REGISTERED : E_ACCESSDENIED));

    // Closed guest handle evicts its registration cleanly.
    CHECK(p_reg_win(k_policy, ev_tmp) == S_OK);
    CHECK(CloseHandle(ev_tmp));
    CHECK(p_unreg_win(k_policy, ev_tmp) == E_INVALIDARG);
    CHECK(p_fire(hslc, k_policy, win_app) == (is_admin ? SL_E_EVENT_NOT_REGISTERED : E_ACCESSDENIED));

    // 3. Odd-aligned (+1 byte) event ID string.
    uint8_t odd_buf[96];
    memset(odd_buf, 0xA5, sizeof(odd_buf));
    size_t policy_bytes = (wcslen(k_policy) + 1u) * sizeof(WCHAR);
    memcpy(odd_buf + 1, k_policy, policy_bytes);
    PCWSTR odd_policy = (PCWSTR)(const void *)(odd_buf + 1);
    CHECK(p_reg_win(odd_policy, ev_c) == S_OK);
    CHECK(p_unreg_win(odd_policy, ev_c) == S_OK);
    CHECK(odd_buf[0] == 0xA5u && odd_buf[1 + policy_bytes] == 0xA5u);

    // 4. Negative tests: retail NULL check order (NULL arg wins over bad event ID).
    SetLastError(0x24681357u);
    CHECK(p_reg_win(NULL, ev_c) == E_INVALIDARG);
    CHECK(p_reg_win(k_policy, NULL) == E_INVALIDARG);
    CHECK(p_reg_win(L"invalid", NULL) == E_INVALIDARG);
    CHECK(p_reg_win((PCWSTR)(uintptr_t)1u, NULL) == E_INVALIDARG);
    CHECK(p_unreg_win(NULL, ev_c) == E_INVALIDARG);
    CHECK(p_unreg_win(k_policy, NULL) == E_INVALIDARG);
    CHECK(p_unreg_win(L"invalid", NULL) == E_INVALIDARG);
    CHECK(p_unreg_win((PCWSTR)(uintptr_t)1u, NULL) == E_INVALIDARG);

    // Invalid event ID strings with a live Event handle -> SL_E_INVALID_EVENT_ID.
    CHECK(p_reg_win(L"", ev_c) == SL_E_INVALID_EVENT_ID);
    CHECK(p_reg_win(L"invalid", ev_c) == SL_E_INVALID_EVENT_ID);
    CHECK(p_reg_win(L"MSFT:RM/EVENT/POLICYCHANGED", ev_c) == SL_E_INVALID_EVENT_ID);
    CHECK(p_unreg_win(L"", ev_c) == SL_E_INVALID_EVENT_ID);
    CHECK(p_unreg_win(L"invalid", ev_c) == SL_E_INVALID_EVENT_ID);
    CHECK(p_unreg_win(L"MSFT:RM/EVENT/POLICYCHANGED", ev_c) == SL_E_INVALID_EVENT_ID);

    // Non-event handles (HSLC, Mutex, bogus handle) -> E_INVALIDARG.
    CHECK(p_reg_win(k_policy, hslc) == E_INVALIDARG);
    CHECK(p_reg_win(k_policy, mutex) == E_INVALIDARG);
    CHECK(p_reg_win(k_policy, (HANDLE)(uintptr_t)0x1234u) == E_INVALIDARG);
    CHECK(p_unreg_win(k_policy, hslc) == E_INVALIDARG);
    CHECK(p_unreg_win(k_policy, mutex) == E_INVALIDARG);
    CHECK(p_unreg_win(k_policy, (HANDLE)(uintptr_t)0x1234u) == E_INVALIDARG);

    // Unmapped pointers and unpaired UTF-16 surrogates -> E_INVALIDARG.
    const WCHAR bad_surr1[2] = { 0xD800u, 0u };
    const WCHAR bad_surr2[2] = { 0xDC00u, 0u };
    CHECK(p_reg_win((PCWSTR)(uintptr_t)1u, ev_c) == E_INVALIDARG);
    CHECK(p_unreg_win((PCWSTR)(uintptr_t)1u, ev_c) == E_INVALIDARG);
    CHECK(p_reg_win(bad_surr1, ev_c) == E_INVALIDARG);
    CHECK(p_unreg_win(bad_surr2, ev_c) == E_INVALIDARG);

    // 5. Guard-page boundary validation ([PAGE_READWRITE | PAGE_NOACCESS]).
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    BYTE *guard = pages + 0x4000u;
    CHECK(VirtualProtect(guard, 0x4000u, PAGE_NOACCESS, &old_prot));

    BYTE *at_end = guard - policy_bytes;
    memcpy(at_end, k_policy, policy_bytes);
    CHECK(p_reg_win((PCWSTR)(const void *)at_end, ev_c) == S_OK);
    CHECK(p_unreg_win((PCWSTR)(const void *)at_end, ev_c) == S_OK);

    // Unterminated string touching PAGE_NOACCESS fails safely with E_INVALIDARG.
    BYTE *unterm = guard - (policy_bytes - sizeof(WCHAR));
    memcpy(unterm, k_policy, policy_bytes - sizeof(WCHAR));
    CHECK(p_reg_win((PCWSTR)(const void *)unterm, ev_c) == E_INVALIDARG);
    CHECK(p_unreg_win((PCWSTR)(const void *)unterm, ev_c) == E_INVALIDARG);
    CHECK(p_reg_win((PCWSTR)(const void *)guard, ev_c) == E_INVALIDARG);
    CHECK(p_unreg_win((PCWSTR)(const void *)guard, ev_c) == E_INVALIDARG);

    CHECK(GetLastError() == 0x24681357u);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(CloseHandle(mutex) && CloseHandle(ev_a) && CloseHandle(ev_b) && CloseHandle(ev_c));
    CHECK(LocalFree(win_sku) == NULL && LocalFree(win_app) == NULL);
    CHECK(p_close(hslc) == S_OK);

    puts("PASS zero_evt175");
    return 0;
}
