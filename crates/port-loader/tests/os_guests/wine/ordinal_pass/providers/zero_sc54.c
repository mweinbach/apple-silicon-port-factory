// Dynamic Win64 guest test for verified guest-local SCM sechost.dll exports:
//   CreateServiceEx                (retail ord #1046, RVA 0x49c10)
//   I_ScRpcBindA                   (retail ord #1136, RVA 0x4c990)
//   I_ScRpcBindW                   (retail ord #1137, RVA 0x4c9a0)
//   QueryLocalUserServiceName      (retail ord #1205, RVA 0x4aab0)
//   QueryUserServiceName           (retail ord #1216, RVA 0xe100)
//   QueryUserServiceNameForContext (retail ord #1217, RVA 0x4b460)
// Exercises Win64 register+stack ABI, unaligned guest buffers, PAGE_NOACCESS /
// PAGE_READONLY guard pages, guest SCM service creation/query/cleanup,
// local ncalrpc:[ntsvcs] RPC binding round-trip, and per-user service name
// formatting and token-backed resolution.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_SC_MANAGER_ALL_ACCESS        0x000F003Fu
#define Z_SERVICE_ALL_ACCESS           0x000F01FFu
#define Z_SERVICE_QUERY_CONFIG         0x00000001u
#define Z_SERVICE_WIN32_OWN_PROCESS    0x00000010u
#define Z_SERVICE_USER_OWN_PROCESS     0x00000050u
#define Z_SERVICE_DEMAND_START         0x00000003u
#define Z_SERVICE_ERROR_NORMAL         0x00000001u

#define Z_ERROR_SERVICE_DOES_NOT_EXIST 1060u
#define Z_ERROR_SERVICE_EXISTS         1073u

#define Z_TOKEN_USER                   1u
#define Z_TOKEN_STATISTICS             10u
#define Z_TOKEN_SESSION_ID             12u

#define Z_RPC_C_AUTHN_LEVEL_PKT_PRIVACY 6u
#define Z_RPC_C_AUTHN_WINNT            10u

typedef HANDLE (WINAPI *fn_CreateServiceEx)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR, const BYTE *);
typedef HANDLE (WINAPI *fn_I_ScRpcBindA)(LPCSTR);
typedef HANDLE (WINAPI *fn_I_ScRpcBindW)(LPCWSTR);
typedef DWORD (WINAPI *fn_QueryUserServiceNameForContext)(
    LPCWSTR, ULONG64, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *fn_QueryUserServiceName)(
    LPCWSTR, LPCWSTR, DWORD, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *fn_QueryLocalUserServiceName)(
    LPCWSTR, LPWSTR, LPDWORD);

typedef HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *fn_OpenServiceW)(HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_CloseServiceHandle)(HANDLE);
typedef BOOL (WINAPI *fn_DeleteService)(HANDLE);
typedef BOOL (WINAPI *fn_QueryServiceConfigW)(HANDLE, BYTE *, DWORD, LPDWORD);
typedef BOOL (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_GetTokenInformation)(HANDLE, DWORD, LPVOID, DWORD, LPDWORD);
typedef BOOL (WINAPI *fn_ConvertSidToStringSidW)(PSID, LPWSTR *);

typedef LONG (WINAPI *fn_RpcBindingToStringBindingW)(HANDLE, LPWSTR *);
typedef LONG (WINAPI *fn_RpcStringFreeW)(LPWSTR *);
typedef LONG (WINAPI *fn_RpcBindingInqAuthInfoExW)(
    HANDLE, LPWSTR *, LPDWORD, LPDWORD, void **, LPDWORD, DWORD, void *);
typedef LONG (WINAPI *fn_RpcBindingFree)(HANDLE *);

static int read_unaligned_u32(const BYTE *p, DWORD *out) {
    memcpy(out, p, sizeof(*out));
    return 1;
}

static void write_unaligned_u32(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static int wide_bytes_eq(const BYTE *raw, const WCHAR *expected) {
    size_t n = wcslen(expected);
    for (size_t i = 0; i <= n; ++i) {
        uint16_t u = 0;
        memcpy(&u, raw + i * 2u, 2u);
        if (u != (uint16_t)expected[i]) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(k32 != NULL && adv != NULL && sec != NULL && rpc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) &&
          is_port_builtin(sec) && is_port_builtin(rpc));

    GET(sec, fn_CreateServiceEx, CreateServiceEx);
    GET(sec, fn_I_ScRpcBindA, I_ScRpcBindA);
    GET(sec, fn_I_ScRpcBindW, I_ScRpcBindW);
    GET(sec, fn_QueryUserServiceNameForContext, QueryUserServiceNameForContext);
    GET(sec, fn_QueryUserServiceName, QueryUserServiceName);
    GET(sec, fn_QueryLocalUserServiceName, QueryLocalUserServiceName);

    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_OpenServiceW, OpenServiceW);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_QueryServiceConfigW, QueryServiceConfigW);
    GET(adv, fn_OpenProcessToken, OpenProcessToken);
    GET(adv, fn_GetTokenInformation, GetTokenInformation);
    GET(adv, fn_ConvertSidToStringSidW, ConvertSidToStringSidW);

    GET(rpc, fn_RpcBindingToStringBindingW, RpcBindingToStringBindingW);
    GET(rpc, fn_RpcStringFreeW, RpcStringFreeW);
    GET(rpc, fn_RpcBindingInqAuthInfoExW, RpcBindingInqAuthInfoExW);
    GET(rpc, fn_RpcBindingFree, RpcBindingFree);

    BYTE *noaccess_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000u, PAGE_READONLY, &old_prot));

    /* ---------------------------------------------------------------------
     * 1. I_ScRpcBindA & I_ScRpcBindW
     * --------------------------------------------------------------------- */
    CHECK(pI_ScRpcBindA("localhost") == NULL);
    CHECK(pI_ScRpcBindA("") == NULL);
    CHECK(pI_ScRpcBindA((LPCSTR)(void *)noaccess_page) == NULL);

    HANDLE h_bind_a = pI_ScRpcBindA(NULL);
    CHECK(h_bind_a != NULL);
    LPWSTR sb = NULL;
    CHECK(pRpcBindingToStringBindingW(h_bind_a, &sb) == 0);
    CHECK(sb != NULL && wcscmp(sb, L"ncalrpc:[ntsvcs]") == 0);
    CHECK(pRpcStringFreeW(&sb) == 0);

    DWORD auth_level = 0, auth_svc = 0, authz_svc = 99u;
    DWORD qos[4] = { 0, 0, 0, 0 };
    CHECK(pRpcBindingInqAuthInfoExW(
        h_bind_a, NULL, &auth_level, &auth_svc, NULL, &authz_svc, 1u, qos) == 0);
    CHECK(auth_level == Z_RPC_C_AUTHN_LEVEL_PKT_PRIVACY);
    CHECK(auth_svc == Z_RPC_C_AUTHN_WINNT);
    CHECK(qos[0] == 1u && qos[1] == 1u && qos[2] == 1u && qos[3] == 3u);
    CHECK(pRpcBindingFree(&h_bind_a) == 0 && h_bind_a == NULL);

    /* Unaligned local machine names and local NetBIOS computer name succeed. */
    static const WCHAR *kLocalNames[] = { NULL, L"", L".", L"localhost", L"\\\\localhost", L"\\\\." };
    for (size_t i = 0; i < sizeof(kLocalNames) / sizeof(kLocalNames[0]); ++i) {
        HANDLE hb = pI_ScRpcBindW(kLocalNames[i]);
        CHECK(hb != NULL);
        LPWSTR s = NULL;
        CHECK(pRpcBindingToStringBindingW(hb, &s) == 0);
        CHECK(s != NULL && wcscmp(s, L"ncalrpc:[ntsvcs]") == 0);
        CHECK(pRpcStringFreeW(&s) == 0);
        CHECK(pRpcBindingFree(&hb) == 0);
    }

    BYTE unaligned_local[32];
    memset(unaligned_local, 0, sizeof(unaligned_local));
    memcpy(unaligned_local + 1, L"localhost", sizeof(L"localhost"));
    HANDLE h_unaligned = pI_ScRpcBindW((LPCWSTR)(void *)(unaligned_local + 1));
    CHECK(h_unaligned != NULL);
    CHECK(pRpcBindingFree(&h_unaligned) == 0);

    WCHAR comp_name[260];
    DWORD comp_len = 260u;
    if (GetComputerNameW(comp_name, &comp_len) && comp_len > 0u) {
        HANDLE h_comp = pI_ScRpcBindW(comp_name);
        CHECK(h_comp != NULL);
        CHECK(pRpcBindingFree(&h_comp) == 0);
    }

    CHECK(pI_ScRpcBindW(L"\\\\") == NULL);
    CHECK(pI_ScRpcBindW(L"remote-host.invalid") == NULL);
    CHECK(pI_ScRpcBindW((LPCWSTR)(void *)noaccess_page) == NULL);

    /* ---------------------------------------------------------------------
     * 2. QueryUserServiceNameForContext
     * --------------------------------------------------------------------- */
    DWORD cch = 0u;
    CHECK(pQueryUserServiceNameForContext(NULL, 1ULL, NULL, &cch) == ERROR_INVALID_PARAMETER);
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 0ULL, NULL, &cch) == ERROR_INVALID_PARAMETER);
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 1ULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 1ULL, NULL, (LPDWORD)(void *)noaccess_page) == ERROR_NOACCESS);
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 1ULL, NULL, (LPDWORD)(void *)ro_page) == ERROR_NOACCESS);

    cch = 10u;
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 0x3e7ULL, NULL, &cch) == ERROR_INVALID_PARAMETER);

    cch = 0u;
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 0x3e7ULL, NULL, &cch) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(cch == 0x101u);

    WCHAR small_buf[256];
    cch = 256u;
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 0x3e7ULL, small_buf, &cch) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(cch == 0x101u);

    cch = 0x101u;
    CHECK(pQueryUserServiceNameForContext((LPCWSTR)(void *)noaccess_page, 0x3e7ULL, small_buf, &cch) == ERROR_NOACCESS);
    cch = 0x101u;
    CHECK(pQueryUserServiceNameForContext(L"Zero54Ctx", 0x3e7ULL, (LPWSTR)(void *)ro_page, &cch) == ERROR_NOACCESS);

    BYTE unaligned_ctx_out[257 * 2 + 4];
    BYTE unaligned_ctx_len[8];
    memset(unaligned_ctx_out, 0xCC, sizeof(unaligned_ctx_out));
    write_unaligned_u32(unaligned_ctx_len + 1, 0x101u);
    CHECK(pQueryUserServiceNameForContext(
        L"Zero54Ctx",
        0x1a2b3c4d5eULL,
        (LPWSTR)(void *)(unaligned_ctx_out + 1),
        (LPDWORD)(void *)(unaligned_ctx_len + 1)) == ERROR_SUCCESS);
    DWORD got_len = 0u;
    CHECK(read_unaligned_u32(unaligned_ctx_len + 1, &got_len));
    CHECK(got_len == (DWORD)(wcslen(L"Zero54Ctx_1a2b3c4d5e") + 1u));
    CHECK(wide_bytes_eq(unaligned_ctx_out + 1, L"Zero54Ctx_1a2b3c4d5e"));

    /* Overlong template (> 256 WCHARs after suffix) -> ERROR_INSUFFICIENT_BUFFER. */
    WCHAR long_tmpl[256];
    for (int i = 0; i < 252; ++i) long_tmpl[i] = L'A';
    long_tmpl[252] = L'\0';
    WCHAR full_buf[260];
    cch = 0x101u;
    CHECK(pQueryUserServiceNameForContext(long_tmpl, 0x12345ULL, full_buf, &cch) == ERROR_INSUFFICIENT_BUFFER);

    /* ---------------------------------------------------------------------
     * 3. CreateServiceEx
     * --------------------------------------------------------------------- */
    HANDLE scm = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);

    static const WCHAR kSvcReg[] = L"Zero54RegSvc";
    static const WCHAR kSvcUser[] = L"Zero54UserTmpl";
    static const WCHAR kPath[] = L"C:\\Local\\zero54.exe";
    static const WCHAR kDeps[] = L"DepOne\0DepTwo\0";

    /* Bad revision, bad arch, guard pages. */
    const BYTE bad_rev[4] = { 0u, 0u, 0u, 0u };
    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, kSvcReg, kSvcReg, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, bad_rev) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    const BYTE bad_arch[4] = { 1u, 0u, 0x99u, 0x99u };
    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, kSvcReg, kSvcReg, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, bad_arch) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, kSvcReg, kSvcReg, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, noaccess_page) == NULL);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, (LPCWSTR)(void *)noaccess_page, NULL, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, NULL) == NULL);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, kSvcReg, NULL, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        L"Base", (LPDWORD)(void *)ro_page, NULL, NULL, NULL, NULL) == NULL);
    CHECK(GetLastError() == ERROR_NOACCESS);

    /* Unaligned WOW64 i386 create_info + multi-sz dependencies. */
    BYTE wow_info[6] = { 0u, 1u, 0u, 0x4Cu, 0x01u, 0u };
    HANDLE h_reg = pCreateServiceEx(
        scm, kSvcReg, L"Zero54 Regular", Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, kDeps, NULL, NULL, wow_info + 1);
    CHECK(h_reg != NULL);

    /* Duplicate name rejected with ERROR_SERVICE_EXISTS. */
    SetLastError(0);
    CHECK(pCreateServiceEx(
        scm, kSvcReg, NULL, Z_SERVICE_ALL_ACCESS, Z_SERVICE_WIN32_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, NULL) == NULL);
    CHECK(GetLastError() == Z_ERROR_SERVICE_EXISTS);

    /* Query back via OpenServiceW + QueryServiceConfigW. */
    HANDLE h_open = pOpenServiceW(scm, kSvcReg, Z_SERVICE_QUERY_CONFIG);
    CHECK(h_open != NULL);
    DWORD cfg_need = 0u;
    CHECK(!pQueryServiceConfigW(h_open, NULL, 0u, &cfg_need));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && cfg_need >= 64u);
    BYTE *cfg_buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, cfg_need);
    CHECK(cfg_buf != NULL);
    CHECK(pQueryServiceConfigW(h_open, cfg_buf, cfg_need, &cfg_need));
    DWORD queried_type = 0u;
    memcpy(&queried_type, cfg_buf, 4u);
    CHECK(queried_type == Z_SERVICE_WIN32_OWN_PROCESS);
    CHECK(HeapFree(GetProcessHeap(), 0, cfg_buf));
    CHECK(pCloseServiceHandle(h_open));

    /* Create per-user service template with AMD64 create_info. */
    const BYTE amd64_info[4] = { 1u, 0u, 0x64u, 0x86u };
    HANDLE h_user = pCreateServiceEx(
        scm, kSvcUser, kSvcUser, Z_SERVICE_ALL_ACCESS, Z_SERVICE_USER_OWN_PROCESS,
        Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL, kPath,
        NULL, NULL, NULL, NULL, NULL, amd64_info);
    CHECK(h_user != NULL);

    /* ---------------------------------------------------------------------
     * 4. QueryLocalUserServiceName & QueryUserServiceName
     * --------------------------------------------------------------------- */
    HANDLE h_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &h_tok));

    DWORD tok_session = 0u, ret_len = 0u;
    CHECK(pGetTokenInformation(h_tok, Z_TOKEN_SESSION_ID, &tok_session, sizeof(tok_session), &ret_len));

    BYTE stats_buf[64];
    memset(stats_buf, 0, sizeof(stats_buf));
    CHECK(pGetTokenInformation(h_tok, Z_TOKEN_STATISTICS, stats_buf, sizeof(stats_buf), &ret_len));
    CHECK(ret_len >= 16u);
    ULONG64 auth_luid = 0ULL;
    memcpy(&auth_luid, stats_buf + 8, sizeof(auth_luid));
    CHECK(auth_luid != 0ULL);

    DWORD user_need = 0u;
    CHECK(!pGetTokenInformation(h_tok, Z_TOKEN_USER, NULL, 0u, &user_need));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && user_need >= 16u);
    BYTE *user_buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, user_need);
    CHECK(user_buf != NULL);
    CHECK(pGetTokenInformation(h_tok, Z_TOKEN_USER, user_buf, user_need, &user_need));
    PSID user_sid = NULL;
    memcpy(&user_sid, user_buf, sizeof(user_sid));
    CHECK(user_sid != NULL);
    LPWSTR sid_str = NULL;
    CHECK(pConvertSidToStringSidW(user_sid, &sid_str) && sid_str != NULL);
    CHECK(HeapFree(GetProcessHeap(), 0, user_buf));
    CHECK(CloseHandle(h_tok));

    /* Expected formatted name from QueryUserServiceNameForContext. */
    WCHAR expected_name[260];
    DWORD exp_cch = 0x101u;
    CHECK(pQueryUserServiceNameForContext(kSvcUser, auth_luid, expected_name, &exp_cch) == ERROR_SUCCESS);

    /* Sizing probe on QueryLocalUserServiceName returns exact needed length. */
    DWORD local_cch = 0u;
    CHECK(pQueryLocalUserServiceName(kSvcUser, NULL, &local_cch) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(local_cch == exp_cch);

    /* Unaligned buffer & length slot succeed. */
    BYTE unaligned_local_out[260 * 2 + 4];
    BYTE unaligned_local_len[8];
    memset(unaligned_local_out, 0xAA, sizeof(unaligned_local_out));
    write_unaligned_u32(unaligned_local_len + 1, local_cch);
    CHECK(pQueryLocalUserServiceName(
        kSvcUser,
        (LPWSTR)(void *)(unaligned_local_out + 1),
        (LPDWORD)(void *)(unaligned_local_len + 1)) == ERROR_SUCCESS);
    DWORD got_local_len = 0u;
    CHECK(read_unaligned_u32(unaligned_local_len + 1, &got_local_len));
    CHECK(got_local_len == exp_cch);
    CHECK(wide_bytes_eq(unaligned_local_out + 1, expected_name));

    /* QueryUserServiceName with matching SID + session returns identical result. */
    DWORD user_cch = 0u;
    CHECK(pQueryUserServiceName(kSvcUser, sid_str, tok_session, NULL, &user_cch) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(user_cch == exp_cch);

    WCHAR user_out[260];
    CHECK(pQueryUserServiceName(kSvcUser, sid_str, tok_session, user_out, &user_cch) == ERROR_SUCCESS);
    CHECK(user_cch == exp_cch && wcscmp(user_out, expected_name) == 0);

    /* Negative & guard-page checks. */
    DWORD err_cch = 0u;
    CHECK(pQueryLocalUserServiceName(kSvcReg, NULL, &err_cch) == Z_ERROR_SERVICE_DOES_NOT_EXIST);
    CHECK(err_cch == 0x101u);

    err_cch = 0u;
    CHECK(pQueryLocalUserServiceName(L"Zero54NoSuchSvc", NULL, &err_cch) == Z_ERROR_SERVICE_DOES_NOT_EXIST);
    CHECK(err_cch == 0x101u);

    err_cch = 0u;
    CHECK(pQueryUserServiceName(kSvcUser, sid_str, tok_session + 77u, NULL, &err_cch) == Z_ERROR_SERVICE_DOES_NOT_EXIST);
    CHECK(err_cch == 0x101u);

    err_cch = 0u;
    CHECK(pQueryUserServiceName(kSvcUser, L"bad-sid", tok_session, NULL, &err_cch) == ERROR_INVALID_PARAMETER);
    CHECK(err_cch == 0x101u);

    err_cch = 8u;
    CHECK(pQueryLocalUserServiceName(kSvcUser, NULL, &err_cch) == ERROR_INVALID_PARAMETER);
    CHECK(err_cch == 0x101u);

    err_cch = exp_cch;
    CHECK(pQueryLocalUserServiceName(kSvcUser, (LPWSTR)(void *)ro_page, &err_cch) == ERROR_NOACCESS);
    err_cch = 0u;
    CHECK(pQueryLocalUserServiceName(kSvcUser, NULL, (LPDWORD)(void *)ro_page) == ERROR_NOACCESS);
    CHECK(pQueryUserServiceName((LPCWSTR)(void *)noaccess_page, sid_str, tok_session, NULL, &err_cch) == ERROR_NOACCESS);

    CHECK(LocalFree(sid_str) == NULL);

    /* Cleanup guest SCM entries and guard pages. */
    CHECK(pDeleteService(h_user));
    CHECK(pCloseServiceHandle(h_user));
    CHECK(pDeleteService(h_reg));
    CHECK(pCloseServiceHandle(h_reg));
    CHECK(pCloseServiceHandle(scm));

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(rpc));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(adv));

    puts("PASS zero_sc54");
    return 0;
}
