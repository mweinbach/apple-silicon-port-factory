/* Guest-local MADCAP multicast lease manager & DHCP ServiceMain verification.
 * Exercises McastApiStartup/Cleanup, McastGenUID, McastEnumerateScopes,
 * McastRequestAddress, McastRenewAddress, McastReleaseAddress, and ServiceMain
 * in dhcpcsvc.dll via dynamic imports, backed solely by guest registry scopes.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <madcapcl.h>
#include <winsvc.h>
#include <stddef.h>

#ifndef AF_INET
#define AF_INET 2
#endif
#ifndef AF_INET6
#define AF_INET6 23
#endif

_Static_assert(sizeof(IPNG_ADDRESS) == 16, "IPNG_ADDRESS Win64 size");
_Static_assert(sizeof(MCAST_CLIENT_UID) == 16, "MCAST_CLIENT_UID Win64 size");
_Static_assert(offsetof(MCAST_CLIENT_UID, ClientUIDLength) == 8, "ClientUIDLength offset");
_Static_assert(sizeof(MCAST_SCOPE_CTX) == 48, "MCAST_SCOPE_CTX Win64 size");
_Static_assert(offsetof(MCAST_SCOPE_CTX, Interface) == 16, "Interface offset");
_Static_assert(offsetof(MCAST_SCOPE_CTX, ServerID) == 32, "ServerID offset");
_Static_assert(sizeof(MCAST_SCOPE_ENTRY) == 88, "MCAST_SCOPE_ENTRY Win64 size");
_Static_assert(offsetof(MCAST_SCOPE_ENTRY, LastAddr) == 48, "LastAddr offset");
_Static_assert(offsetof(MCAST_SCOPE_ENTRY, TTL) == 64, "TTL offset");
_Static_assert(offsetof(MCAST_SCOPE_ENTRY, ScopeDesc) == 72, "ScopeDesc offset");
_Static_assert(sizeof(MCAST_LEASE_REQUEST) == 48, "MCAST_LEASE_REQUEST Win64 size");
_Static_assert(offsetof(MCAST_LEASE_REQUEST, ServerAddress) == 16, "req ServerAddress offset");
_Static_assert(offsetof(MCAST_LEASE_REQUEST, MinAddrCount) == 32, "req MinAddrCount offset");
_Static_assert(offsetof(MCAST_LEASE_REQUEST, AddrCount) == 34, "req AddrCount offset");
_Static_assert(offsetof(MCAST_LEASE_REQUEST, pAddrBuf) == 40, "req pAddrBuf offset");
_Static_assert(sizeof(MCAST_LEASE_RESPONSE) == 40, "MCAST_LEASE_RESPONSE Win64 size");
_Static_assert(offsetof(MCAST_LEASE_RESPONSE, ServerAddress) == 8, "resp ServerAddress offset");
_Static_assert(offsetof(MCAST_LEASE_RESPONSE, AddrCount) == 24, "resp AddrCount offset");
_Static_assert(offsetof(MCAST_LEASE_RESPONSE, pAddrBuf) == 32, "resp pAddrBuf offset");

typedef DWORD (WINAPI *mcast_startup_fn)(PDWORD);
typedef VOID (WINAPI *mcast_cleanup_fn)(VOID);
typedef DWORD (WINAPI *mcast_gen_uid_fn)(LPMCAST_CLIENT_UID);
typedef DWORD (WINAPI *mcast_enum_scopes_fn)(IP_ADDR_FAMILY, BOOL, PMCAST_SCOPE_ENTRY, PDWORD, PDWORD);
typedef DWORD (WINAPI *mcast_request_fn)(IP_ADDR_FAMILY, LPMCAST_CLIENT_UID, PMCAST_SCOPE_CTX, PMCAST_LEASE_REQUEST, PMCAST_LEASE_RESPONSE);
typedef DWORD (WINAPI *mcast_renew_fn)(IP_ADDR_FAMILY, LPMCAST_CLIENT_UID, PMCAST_LEASE_REQUEST, PMCAST_LEASE_RESPONSE);
typedef DWORD (WINAPI *mcast_release_fn)(IP_ADDR_FAMILY, LPMCAST_CLIENT_UID, PMCAST_LEASE_REQUEST);
typedef VOID (WINAPI *service_main_fn)(DWORD, LPWSTR *);

typedef LONG (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_close_fn)(HKEY);
typedef LONG (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);

typedef SC_HANDLE (WINAPI *open_scm_w_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef SC_HANDLE (WINAPI *open_svc_w_fn)(SC_HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *query_svc_fn)(SC_HANDLE, LPSERVICE_STATUS);
typedef BOOL (WINAPI *ctrl_svc_fn)(SC_HANDLE, DWORD, LPSERVICE_STATUS);
typedef BOOL (WINAPI *close_svc_fn)(SC_HANDLE);

#define GET(mod, ty, var, sym) \
    ty var = (ty)(void *)GetProcAddress(mod, #sym); \
    CHECK(var != NULL)

static reg_create_w_fn g_pRegCreateW = NULL;
static reg_set_w_fn g_pRegSetW = NULL;
static reg_close_fn g_pRegClose = NULL;
static reg_del_tree_w_fn g_pRegDeleteTreeW = NULL;
static service_main_fn g_pServiceMain = NULL;

static WCHAR g_dhcp_svc_name[] = L"Dhcp";
static LPWSTR g_dhcp_svc_argv[1] = { g_dhcp_svc_name };

static const WCHAR g_scopes_root[] =
    L"SYSTEM\\CurrentControlSet\\Services\\Dhcp\\Parameters\\McastScopes";

static int set_reg_sz(HKEY key, LPCWSTR name, LPCWSTR val) {
    DWORD bytes = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    return g_pRegSetW(key, name, 0, REG_SZ, (const BYTE *)val, bytes) == ERROR_SUCCESS;
}

static int set_reg_dword(HKEY key, LPCWSTR name, DWORD val) {
    return g_pRegSetW(key, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val)) == ERROR_SUCCESS;
}

static int create_scope(
    LPCWSTR subkey,
    LPCWSTR scope_id,
    LPCWSTR last_addr,
    LPCWSTR server_id,
    LPCWSTR iface,
    DWORD ttl,
    LPCWSTR desc
) {
    WCHAR path[256];
    wcscpy(path, g_scopes_root);
    wcscat(path, L"\\");
    wcscat(path, subkey);
    HKEY hk = NULL;
    if (g_pRegCreateW(HKEY_LOCAL_MACHINE, path, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    int ok = 1;
    ok = ok && set_reg_sz(hk, L"ScopeID", scope_id);
    ok = ok && set_reg_sz(hk, L"LastAddr", last_addr);
    ok = ok && set_reg_sz(hk, L"ServerID", server_id);
    if (iface != NULL) {
        ok = ok && set_reg_sz(hk, L"Interface", iface);
    }
    ok = ok && set_reg_dword(hk, L"TTL", ttl);
    if (desc != NULL) {
        ok = ok && set_reg_sz(hk, L"ScopeDesc", desc);
    }
    g_pRegClose(hk);
    return ok;
}

static DWORD WINAPI dhcp_service_thread(LPVOID param) {
    (void)param;
    g_pServiceMain(1, g_dhcp_svc_argv);
    return 0;
}

int main(void) {
    HMODULE dhcp = LoadLibraryW(L"dhcpcsvc.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(dhcp != NULL && adv != NULL);

    GET(dhcp, mcast_startup_fn, pStartup, McastApiStartup);
    GET(dhcp, mcast_cleanup_fn, pCleanup, McastApiCleanup);
    GET(dhcp, mcast_gen_uid_fn, pGenUid, McastGenUID);
    GET(dhcp, mcast_enum_scopes_fn, pEnumScopes, McastEnumerateScopes);
    GET(dhcp, mcast_request_fn, pRequest, McastRequestAddress);
    GET(dhcp, mcast_renew_fn, pRenew, McastRenewAddress);
    GET(dhcp, mcast_release_fn, pRelease, McastReleaseAddress);
    GET(dhcp, service_main_fn, pSvcMain, ServiceMain);
    g_pServiceMain = pSvcMain;

    GET(adv, reg_create_w_fn, pRegCreateW, RegCreateKeyExW);
    GET(adv, reg_set_w_fn, pRegSetW, RegSetValueExW);
    GET(adv, reg_close_fn, pRegClose, RegCloseKey);
    GET(adv, reg_del_tree_w_fn, pRegDelTreeW, RegDeleteTreeW);
    g_pRegCreateW = pRegCreateW;
    g_pRegSetW = pRegSetW;
    g_pRegClose = pRegClose;
    g_pRegDeleteTreeW = pRegDelTreeW;

    GET(adv, open_scm_w_fn, pOpenScm, OpenSCManagerW);
    GET(adv, open_svc_w_fn, pOpenSvc, OpenServiceW);
    GET(adv, query_svc_fn, pQuerySvc, QueryServiceStatus);
    GET(adv, ctrl_svc_fn, pCtrlSvc, ControlService);
    GET(adv, close_svc_fn, pCloseSvc, CloseServiceHandle);

    /* Ensure clean guest scope key before starting. */
    g_pRegDeleteTreeW(HKEY_LOCAL_MACHINE, g_scopes_root);

    /* 1. Uninitialized calls fail with ERROR_NOT_READY. */
    DWORD len = 0, count = 0;
    BYTE dummy_uid_bytes[MCAST_CLIENT_ID_LEN];
    memset(dummy_uid_bytes, 0, sizeof(dummy_uid_bytes));
    MCAST_CLIENT_UID dummy_uid = { dummy_uid_bytes, MCAST_CLIENT_ID_LEN };
    MCAST_SCOPE_CTX dummy_ctx;
    memset(&dummy_ctx, 0, sizeof(dummy_ctx));
    MCAST_LEASE_REQUEST dummy_req;
    memset(&dummy_req, 0, sizeof(dummy_req));
    MCAST_LEASE_RESPONSE dummy_resp;
    memset(&dummy_resp, 0, sizeof(dummy_resp));

    CHECK(pGenUid(&dummy_uid) == ERROR_NOT_READY);
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, &len, &count) == ERROR_NOT_READY);
    CHECK(pRequest(AF_INET, &dummy_uid, &dummy_ctx, &dummy_req, &dummy_resp) == ERROR_NOT_READY);
    CHECK(pRenew(AF_INET, &dummy_uid, &dummy_req, &dummy_resp) == ERROR_NOT_READY);
    CHECK(pRelease(AF_INET, &dummy_uid, &dummy_req) == ERROR_NOT_READY);

    /* 2. Startup and negative checks when no scopes are configured. */
    DWORD ver = 0;
    CHECK(pStartup(&ver) == ERROR_SUCCESS && ver == MCAST_API_CURRENT_VERSION);

    CHECK(pEnumScopes(0, TRUE, NULL, &len, &count) == ERROR_INVALID_PARAMETER);
    CHECK(pEnumScopes(99, TRUE, NULL, &len, &count) == ERROR_INVALID_PARAMETER);
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, NULL, &count) == ERROR_INVALID_PARAMETER);
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, &len, NULL) == ERROR_INVALID_PARAMETER);

    /* Zero fabricated default scopes: empty guest config returns ERROR_NO_DATA. */
    len = 999;
    count = 999;
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, &len, &count) == ERROR_NO_DATA);
    CHECK(len == 0 && count == 0);
    CHECK(pEnumScopes(AF_INET6, TRUE, NULL, &len, &count) == ERROR_NO_DATA);
    CHECK(len == 0 && count == 0);

    BYTE uid1_bytes[MCAST_CLIENT_ID_LEN + 2];
    memset(uid1_bytes, 0xCC, sizeof(uid1_bytes));
    BYTE uid1_raw[sizeof(MCAST_CLIENT_UID) + 2];
    memset(uid1_raw, 0xA5, sizeof(uid1_raw));
    MCAST_CLIENT_UID uid1_init = { uid1_bytes + 1, MCAST_CLIENT_ID_LEN };
    memcpy(uid1_raw + 1, &uid1_init, sizeof(uid1_init));
    CHECK(pGenUid((LPMCAST_CLIENT_UID)(uid1_raw + 1)) == ERROR_SUCCESS);
    CHECK(uid1_bytes[0] == 0xCC && uid1_bytes[1] == 0 && uid1_bytes[MCAST_CLIENT_ID_LEN + 1] == 0xCC);

    BYTE dummy_addr4[4] = { 239, 255, 42, 1 };
    dummy_req.AddrCount = 1;
    dummy_req.pAddrBuf = dummy_addr4;
    dummy_resp.AddrCount = 1;
    dummy_resp.pAddrBuf = dummy_addr4;
    CHECK(pRequest(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &dummy_ctx, &dummy_req, &dummy_resp) == ERROR_NO_DATA);
    CHECK(pRenew(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &dummy_req, &dummy_resp) == ERROR_FILE_NOT_FOUND);
    CHECK(pRelease(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &dummy_req) == ERROR_FILE_NOT_FOUND);

    /* 3. Invalid guest registry scopes are ignored; valid scope respects ReQuery. */
    CHECK(create_scope(L"BadUnicast", L"10.0.0.1", L"10.0.0.5", L"192.0.2.1", NULL, 16, L"Bad"));
    CHECK(create_scope(L"BadReverse", L"239.1.1.5", L"239.1.1.1", L"192.0.2.1", NULL, 16, L"Bad"));
    CHECK(create_scope(L"BadTTL", L"239.1.1.1", L"239.1.1.5", L"192.0.2.1", NULL, 300, L"Bad"));
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, &len, &count) == ERROR_NO_DATA);

    CHECK(create_scope(L"ScopeA", L"239.255.42.1", L"239.255.42.3", L"192.0.2.50", L"127.0.0.1", 16, L"Guest Scope A"));

    /* ReQuery=FALSE uses cached empty list; ReQuery=TRUE reloads from guest registry. */
    CHECK(pEnumScopes(AF_INET, FALSE, NULL, &len, &count) == ERROR_NO_DATA);

    BYTE odd_len_raw[6], odd_cnt_raw[6];
    memset(odd_len_raw, 0x77, sizeof(odd_len_raw));
    memset(odd_cnt_raw, 0x88, sizeof(odd_cnt_raw));
    DWORD zero_dw = 0;
    memcpy(odd_len_raw + 1, &zero_dw, 4);
    memcpy(odd_cnt_raw + 1, &zero_dw, 4);
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, (PDWORD)(odd_len_raw + 1), (PDWORD)(odd_cnt_raw + 1)) == ERROR_MORE_DATA);
    CHECK(odd_len_raw[0] == 0x77 && odd_len_raw[5] == 0x77);
    CHECK(odd_cnt_raw[0] == 0x88 && odd_cnt_raw[5] == 0x88);

    DWORD req_len = 0, req_cnt = 0;
    memcpy(&req_len, odd_len_raw + 1, 4);
    memcpy(&req_cnt, odd_cnt_raw + 1, 4);
    CHECK(req_cnt == 1);
    CHECK(req_len == sizeof(MCAST_SCOPE_ENTRY) + (DWORD)((wcslen(L"Guest Scope A") + 1) * sizeof(WCHAR)));

    /* Undersized buffer returns ERROR_MORE_DATA without overflowing. */
    BYTE small_buf[42];
    memset(small_buf, 0x6B, sizeof(small_buf));
    DWORD small_len = 40;
    CHECK(pEnumScopes(AF_INET, FALSE, (PMCAST_SCOPE_ENTRY)(small_buf + 1), &small_len, &count) == ERROR_MORE_DATA);
    CHECK(small_len == req_len && count == 1);
    CHECK(small_buf[0] == 0x6B && small_buf[41] == 0x6B);

    /* Full enumeration into odd-aligned buffer with canary guards. */
    BYTE scope_raw[256];
    CHECK(req_len + 2 <= sizeof(scope_raw));
    memset(scope_raw, 0x5A, sizeof(scope_raw));
    DWORD out_len = req_len;
    CHECK(pEnumScopes(AF_INET, FALSE, (PMCAST_SCOPE_ENTRY)(scope_raw + 1), &out_len, &count) == ERROR_SUCCESS);
    CHECK(out_len == req_len && count == 1);
    CHECK(scope_raw[0] == 0x5A && scope_raw[1 + req_len] == 0x5A);

    MCAST_SCOPE_ENTRY ent;
    memcpy(&ent, scope_raw + 1, sizeof(ent));
    const BYTE exp_first4[4] = { 239, 255, 42, 1 };
    const BYTE exp_last4[4] = { 239, 255, 42, 3 };
    const BYTE exp_srv4[4] = { 192, 0, 2, 50 };
    const BYTE exp_if4[4] = { 127, 0, 0, 1 };
    CHECK(memcmp(&ent.ScopeCtx.ScopeID.IpAddrV4, exp_first4, 4) == 0);
    CHECK(memcmp(&ent.LastAddr.IpAddrV4, exp_last4, 4) == 0);
    CHECK(memcmp(&ent.ScopeCtx.ServerID.IpAddrV4, exp_srv4, 4) == 0);
    CHECK(memcmp(&ent.ScopeCtx.Interface.IpAddrV4, exp_if4, 4) == 0);
    CHECK(ent.TTL == 16);
    CHECK(ent.ScopeDesc.Length == 26 && ent.ScopeDesc.MaximumLength == 28);
    CHECK((BYTE *)ent.ScopeDesc.Buffer >= scope_raw + 1 + sizeof(MCAST_SCOPE_ENTRY));
    CHECK((BYTE *)ent.ScopeDesc.Buffer + ent.ScopeDesc.MaximumLength <= scope_raw + 1 + req_len);
    WCHAR desc_copy[32];
    memset(desc_copy, 0, sizeof(desc_copy));
    memcpy(desc_copy, ent.ScopeDesc.Buffer, ent.ScopeDesc.MaximumLength);
    CHECK(wcscmp(desc_copy, L"Guest Scope A") == 0);

    /* 4. IPv4 lease lifecycle with unaligned structs & buffers. */
    BYTE ctx_raw[sizeof(MCAST_SCOPE_CTX) + 2];
    memset(ctx_raw, 0x3C, sizeof(ctx_raw));
    memcpy(ctx_raw + 1, &ent.ScopeCtx, sizeof(MCAST_SCOPE_CTX));

    BYTE addr1_raw[10];
    memset(addr1_raw, 0xE1, sizeof(addr1_raw));
    MCAST_LEASE_REQUEST req1;
    memset(&req1, 0, sizeof(req1));
    req1.LeaseDuration = 1200;
    req1.MinLeaseDuration = 300;
    req1.MinAddrCount = 2;
    req1.AddrCount = 2;

    MCAST_LEASE_RESPONSE resp1;
    memset(&resp1, 0, sizeof(resp1));
    resp1.AddrCount = 2;
    resp1.pAddrBuf = addr1_raw + 1;

    /* Invalid parameter / capacity rejection before any allocation. */
    MCAST_LEASE_REQUEST bad_req = req1;
    bad_req.MinAddrCount = 3;
    CHECK(pRequest(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), (PMCAST_SCOPE_CTX)(ctx_raw + 1), &bad_req, &resp1) == ERROR_INVALID_PARAMETER);
    bad_req = req1;
    bad_req.MinLeaseDuration = 2000;
    CHECK(pRequest(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), (PMCAST_SCOPE_CTX)(ctx_raw + 1), &bad_req, &resp1) == ERROR_INVALID_PARAMETER);
    MCAST_LEASE_RESPONSE small_resp = resp1;
    small_resp.AddrCount = 1;
    CHECK(pRequest(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), (PMCAST_SCOPE_CTX)(ctx_raw + 1), &req1, &small_resp) == ERROR_INSUFFICIENT_BUFFER);

    BYTE req1_raw[sizeof(MCAST_LEASE_REQUEST) + 2];
    BYTE resp1_raw[sizeof(MCAST_LEASE_RESPONSE) + 2];
    memset(req1_raw, 0x41, sizeof(req1_raw));
    memset(resp1_raw, 0x42, sizeof(resp1_raw));
    memcpy(req1_raw + 1, &req1, sizeof(req1));
    memcpy(resp1_raw + 1, &resp1, sizeof(resp1));

    CHECK(pRequest(
        AF_INET,
        (LPMCAST_CLIENT_UID)(uid1_raw + 1),
        (PMCAST_SCOPE_CTX)(ctx_raw + 1),
        (PMCAST_LEASE_REQUEST)(req1_raw + 1),
        (PMCAST_LEASE_RESPONSE)(resp1_raw + 1)
    ) == ERROR_SUCCESS);
    CHECK(req1_raw[0] == 0x41 && req1_raw[sizeof(req1_raw) - 1] == 0x41);
    CHECK(resp1_raw[0] == 0x42 && resp1_raw[sizeof(resp1_raw) - 1] == 0x42);
    CHECK(addr1_raw[0] == 0xE1 && addr1_raw[9] == 0xE1);

    memcpy(&resp1, resp1_raw + 1, sizeof(resp1));
    CHECK(resp1.AddrCount == 2);
    CHECK(resp1.LeaseEndTime - resp1.LeaseStartTime == 1200);
    CHECK(memcmp(&resp1.ServerAddress.IpAddrV4, exp_srv4, 4) == 0);
    const BYTE exp_grant1[8] = { 239, 255, 42, 1, 239, 255, 42, 2 };
    CHECK(memcmp(addr1_raw + 1, exp_grant1, 8) == 0);

    /* Duplicate active UID rejected. */
    CHECK(pRequest(
        AF_INET,
        (LPMCAST_CLIENT_UID)(uid1_raw + 1),
        (PMCAST_SCOPE_CTX)(ctx_raw + 1),
        (PMCAST_LEASE_REQUEST)(req1_raw + 1),
        (PMCAST_LEASE_RESPONSE)(resp1_raw + 1)
    ) == ERROR_ALREADY_EXISTS);

    /* Client 2 requests specific multicast address 239.255.42.3. */
    BYTE uid2_bytes[MCAST_CLIENT_ID_LEN];
    MCAST_CLIENT_UID uid2 = { uid2_bytes, MCAST_CLIENT_ID_LEN };
    CHECK(pGenUid(&uid2) == ERROR_SUCCESS);

    BYTE want_addr[4] = { 239, 255, 42, 3 };
    BYTE out_of_range[4] = { 239, 255, 42, 99 };
    BYTE addr2_out[4] = { 0 };
    MCAST_LEASE_REQUEST req2;
    memset(&req2, 0, sizeof(req2));
    req2.LeaseDuration = 600;
    req2.AddrCount = 1;
    req2.pAddrBuf = out_of_range;
    MCAST_LEASE_RESPONSE resp2;
    memset(&resp2, 0, sizeof(resp2));
    resp2.AddrCount = 1;
    resp2.pAddrBuf = addr2_out;
    CHECK(pRequest(AF_INET, &uid2, &ent.ScopeCtx, &req2, &resp2) == ERROR_INVALID_PARAMETER);

    req2.pAddrBuf = want_addr;
    CHECK(pRequest(AF_INET, &uid2, &ent.ScopeCtx, &req2, &resp2) == ERROR_SUCCESS);
    CHECK(resp2.AddrCount == 1 && memcmp(addr2_out, want_addr, 4) == 0);

    /* Client 3 hits scope exhaustion -> ERROR_NO_DATA. */
    BYTE uid3_bytes[MCAST_CLIENT_ID_LEN];
    MCAST_CLIENT_UID uid3 = { uid3_bytes, MCAST_CLIENT_ID_LEN };
    CHECK(pGenUid(&uid3) == ERROR_SUCCESS);
    BYTE addr3_out[8] = { 0 };
    MCAST_LEASE_REQUEST req3;
    memset(&req3, 0, sizeof(req3));
    req3.LeaseDuration = 600;
    req3.MinAddrCount = 1;
    req3.AddrCount = 2;
    MCAST_LEASE_RESPONSE resp3;
    memset(&resp3, 0, sizeof(resp3));
    resp3.AddrCount = 2;
    resp3.pAddrBuf = addr3_out;
    CHECK(pRequest(AF_INET, &uid3, &ent.ScopeCtx, &req3, &resp3) == ERROR_NO_DATA);

    /* Renew Client 1: negative checks + valid odd-aligned renew. */
    MCAST_LEASE_REQUEST ren1;
    memset(&ren1, 0, sizeof(ren1));
    ren1.LeaseDuration = 2400;
    ren1.ServerAddress = resp1.ServerAddress;
    ren1.AddrCount = 2;
    ren1.pAddrBuf = addr1_raw + 1;

    BYTE ren1_out[10];
    memset(ren1_out, 0xD2, sizeof(ren1_out));
    MCAST_LEASE_RESPONSE ren1_resp;
    memset(&ren1_resp, 0, sizeof(ren1_resp));
    ren1_resp.AddrCount = 2;
    ren1_resp.pAddrBuf = ren1_out + 1;

    CHECK(pRenew(AF_INET, &uid3, &ren1, &ren1_resp) == ERROR_FILE_NOT_FOUND);
    BYTE wrong_addrs[8] = { 239, 255, 42, 1, 239, 255, 42, 3 };
    ren1.pAddrBuf = wrong_addrs;
    CHECK(pRenew(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &ren1, &ren1_resp) == ERROR_INVALID_PARAMETER);
    ren1.pAddrBuf = addr1_raw + 1;
    ren1.ServerAddress.IpAddrV4 ^= 1u;
    CHECK(pRenew(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &ren1, &ren1_resp) == ERROR_FILE_NOT_FOUND);
    ren1.ServerAddress = resp1.ServerAddress;

    CHECK(pRenew(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &ren1, &ren1_resp) == ERROR_SUCCESS);
    CHECK(ren1_resp.AddrCount == 2);
    CHECK(ren1_resp.LeaseEndTime - ren1_resp.LeaseStartTime == 2400);
    CHECK(memcmp(ren1_out + 1, exp_grant1, 8) == 0);
    CHECK(ren1_out[0] == 0xD2 && ren1_out[9] == 0xD2);

    /* Release Client 2: wrong addr fails, valid succeeds, double release fails. */
    MCAST_LEASE_REQUEST rel2;
    memset(&rel2, 0, sizeof(rel2));
    rel2.ServerAddress = resp2.ServerAddress;
    rel2.AddrCount = 1;
    rel2.pAddrBuf = addr1_raw + 1;
    CHECK(pRelease(AF_INET, &uid2, &rel2) == ERROR_INVALID_PARAMETER);
    rel2.pAddrBuf = addr2_out;
    CHECK(pRelease(AF_INET, &uid2, &rel2) == ERROR_SUCCESS);
    CHECK(pRelease(AF_INET, &uid2, &rel2) == ERROR_FILE_NOT_FOUND);

    /* Client 3 now gets partial allocation (AddrCount=2, MinAddrCount=1 -> 1 addr: 239.255.42.3). */
    CHECK(pRequest(AF_INET, &uid3, &ent.ScopeCtx, &req3, &resp3) == ERROR_SUCCESS);
    CHECK(resp3.AddrCount == 1 && memcmp(addr3_out, want_addr, 4) == 0);

    /* Removing backing ScopeA causes renewal to fail with ERROR_NO_DATA, while release still works. */
    WCHAR scope_a_path[256];
    wcscpy(scope_a_path, g_scopes_root);
    wcscat(scope_a_path, L"\\ScopeA");
    CHECK(g_pRegDeleteTreeW(HKEY_LOCAL_MACHINE, scope_a_path) == ERROR_SUCCESS);
    CHECK(pRenew(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &ren1, &ren1_resp) == ERROR_NO_DATA);
    CHECK(pRelease(AF_INET, (LPMCAST_CLIENT_UID)(uid1_raw + 1), &ren1) == ERROR_SUCCESS);
    MCAST_LEASE_REQUEST rel3;
    memset(&rel3, 0, sizeof(rel3));
    rel3.ServerAddress = resp3.ServerAddress;
    rel3.AddrCount = 1;
    rel3.pAddrBuf = addr3_out;
    CHECK(pRelease(AF_INET, &uid3, &rel3) == ERROR_SUCCESS);

    /* 5. IPv6 configured scope enumeration, request, renew, release. */
    CHECK(create_scope(L"ScopeV6", L"ff1e::200", L"ff1e::201", L"2001:db8::50", L"::1", 8, L"Guest V6"));
    DWORD len6 = 0, cnt6 = 0;
    CHECK(pEnumScopes(AF_INET6, TRUE, NULL, &len6, &cnt6) == ERROR_MORE_DATA);
    CHECK(cnt6 == 1 && len6 <= sizeof(scope_raw));
    CHECK(pEnumScopes(AF_INET6, FALSE, (PMCAST_SCOPE_ENTRY)scope_raw, &len6, &cnt6) == ERROR_SUCCESS);
    MCAST_SCOPE_ENTRY ent6;
    memcpy(&ent6, scope_raw, sizeof(ent6));
    CHECK(ent6.TTL == 8);

    BYTE uid6_bytes[MCAST_CLIENT_ID_LEN];
    MCAST_CLIENT_UID uid6 = { uid6_bytes, MCAST_CLIENT_ID_LEN };
    CHECK(pGenUid(&uid6) == ERROR_SUCCESS);
    BYTE addr6_out[16] = { 0 };
    MCAST_LEASE_REQUEST req6;
    memset(&req6, 0, sizeof(req6));
    req6.LeaseDuration = 900;
    req6.AddrCount = 1;
    MCAST_LEASE_RESPONSE resp6;
    memset(&resp6, 0, sizeof(resp6));
    resp6.AddrCount = 1;
    resp6.pAddrBuf = addr6_out;
    CHECK(pRequest(AF_INET6, &uid6, &ent6.ScopeCtx, &req6, &resp6) == ERROR_SUCCESS);
    const BYTE exp_v6[16] = { 0xff, 0x1e, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x00 };
    CHECK(resp6.AddrCount == 1 && memcmp(addr6_out, exp_v6, 16) == 0);

    req6.ServerAddress = resp6.ServerAddress;
    req6.pAddrBuf = addr6_out;
    req6.LeaseDuration = 1800;
    BYTE ren6_out[16] = { 0 };
    resp6.pAddrBuf = ren6_out;
    CHECK(pRenew(AF_INET6, &uid6, &req6, &resp6) == ERROR_SUCCESS);
    CHECK(resp6.LeaseEndTime - resp6.LeaseStartTime == 1800 && memcmp(ren6_out, exp_v6, 16) == 0);
    CHECK(pRelease(AF_INET6, &uid6, &req6) == ERROR_SUCCESS);
    CHECK(pRelease(AF_INET6, &uid6, &req6) == ERROR_FILE_NOT_FOUND);

    /* 6. ServiceMain guest SCM lifecycle (start -> interrogate -> stop). */
    HANDLE thr = CreateThread(NULL, 0, dhcp_service_thread, NULL, 0, NULL);
    CHECK(thr != NULL);

    SC_HANDLE scm = pOpenScm(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);
    SC_HANDLE svc = NULL;
    int running = 0;
    for (int i = 0; i < 200; i++) {
        if (!svc) {
            svc = pOpenSvc(scm, L"Dhcp", SERVICE_ALL_ACCESS);
        }
        if (svc) {
            SERVICE_STATUS st;
            memset(&st, 0, sizeof(st));
            if (pQuerySvc(svc, &st) && st.dwCurrentState == SERVICE_RUNNING) {
                running = 1;
                break;
            }
        }
        Sleep(10);
    }
    CHECK(running && svc != NULL);

    SERVICE_STATUS ctrl_st;
    memset(&ctrl_st, 0, sizeof(ctrl_st));
    CHECK(pCtrlSvc(svc, SERVICE_CONTROL_INTERROGATE, &ctrl_st) && ctrl_st.dwCurrentState == SERVICE_RUNNING);
    CHECK(pCtrlSvc(svc, SERVICE_CONTROL_STOP, &ctrl_st));
    CHECK(WaitForSingleObject(thr, 5000) == WAIT_OBJECT_0);
    CloseHandle(thr);

    SERVICE_STATUS final_st;
    memset(&final_st, 0, sizeof(final_st));
    CHECK(pQuerySvc(svc, &final_st) && final_st.dwCurrentState == SERVICE_STOPPED);
    pCloseSvc(svc);
    pCloseSvc(scm);

    /* Final cleanup & post-cleanup ERROR_NOT_READY verification. */
    g_pRegDeleteTreeW(HKEY_LOCAL_MACHINE, g_scopes_root);
    pCleanup();
    CHECK(pEnumScopes(AF_INET, TRUE, NULL, &len, &count) == ERROR_NOT_READY);

    puts("PASS zero_mcast");
    return 0;
}
