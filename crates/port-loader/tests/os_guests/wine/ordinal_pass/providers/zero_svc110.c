// Dynamic Win64 guest test for verified guest-local SCM/PnP sechost.dll exports:
//   I_ScBroadcastServiceControlMessage (retail ord #1129, RVA 0x4a890)
//   I_ScQueryServiceConfig             (retail ord #1132, RVA 0x1e740)
//   I_ScRegisterPreshutdownRestart     (retail ord #1134, RVA 0x4a960)
//   I_ScReparseServiceDatabase         (retail ord #1135, RVA 0x4aa10)
//   I_ScSendPnPMessage                 (retail ord #1138, RVA 0xd090)
//   I_ScSendTSMessage                  (retail ord #1139, RVA 0x4a890)
//   I_ScValidatePnPService             (retail ord #1141, RVA 0xe960)
// Exercises Win64 ABI, live guest SCM/PnP/registry state, live HandlerEx
// callbacks, service ACL enforcement, unaligned buffers, and 0x4000-stride
// PAGE_NOACCESS / PAGE_READONLY / boundary-straddling guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_SC_MANAGER_CONNECT           0x00000001u
#define Z_SC_MANAGER_ALL_ACCESS        0x000F003Fu
#define Z_SERVICE_QUERY_CONFIG         0x00000001u
#define Z_SERVICE_QUERY_STATUS         0x00000004u
#define Z_SERVICE_ALL_ACCESS           0x000F01FFu
#define Z_WRITE_DAC                    0x00040000u
#define Z_DACL_SECURITY_INFORMATION    0x00000004u

#define Z_SERVICE_WIN32_OWN_PROCESS    0x00000010u
#define Z_SERVICE_DEMAND_START         0x00000003u
#define Z_SERVICE_ERROR_NORMAL         0x00000001u
#define Z_SERVICE_STOPPED              0x00000001u
#define Z_SERVICE_RUNNING              0x00000004u
#define Z_SERVICE_CONFIG_DESCRIPTION   0x00000001u

#define Z_SERVICE_CONTROL_DEVICEEVENT           11u
#define Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE 12u
#define Z_SERVICE_CONTROL_POWEREVENT            13u
#define Z_SERVICE_CONTROL_SESSIONCHANGE         14u
#define Z_SERVICE_CONTROL_PRESHUTDOWN           15u
#define Z_SERVICE_CONTROL_USER_LOGON            33u

#define Z_SERVICE_ACCEPT_HARDWAREPROFILECHANGE  0x00000020u
#define Z_SERVICE_ACCEPT_POWEREVENT             0x00000040u
#define Z_SERVICE_ACCEPT_SESSIONCHANGE          0x00000080u
#define Z_SERVICE_ACCEPT_PRESHUTDOWN            0x00000100u

#define Z_ERROR_INVALID_LEVEL          124u
#define Z_ERROR_INVALID_SERVICE_CTRL   1052u
#define Z_ERROR_SERVICE_DOES_NOT_EXIST 1060u
#define Z_ERROR_SERVICE_NOT_ACTIVE     1062u
#define Z_ERROR_SHUTDOWN_IN_PROGRESS   1115u
#define Z_RPC_S_NO_CALL_ACTIVE         1725u
#define Z_ERROR_REBOOT_REQUIRED        3010u

#define Z_PAGE_STRIDE                  0x4000u

typedef struct {
    DWORD dwServiceType;
    DWORD dwCurrentState;
    DWORD dwControlsAccepted;
    DWORD dwWin32ExitCode;
    DWORD dwServiceSpecificExitCode;
    DWORD dwCheckPoint;
    DWORD dwWaitHint;
} Z_SERVICE_STATUS;

typedef DWORD (WINAPI *fn_I_ScQueryServiceConfig)(HANDLE, DWORD, PVOID *);
typedef DWORD (WINAPI *fn_I_ScValidatePnPService)(LPCWSTR, LPCWSTR, BOOL, UINT64 *);
typedef DWORD (WINAPI *fn_I_ScSendPnPMessage)(HANDLE, UINT64, DWORD, DWORD, const BYTE *, DWORD *);
typedef DWORD (WINAPI *fn_I_ScBroadcastServiceControlMessage)(DWORD, DWORD, DWORD, const BYTE *);
typedef DWORD (WINAPI *fn_I_ScSendTSMessage)(DWORD, DWORD, DWORD, const BYTE *);
typedef DWORD (WINAPI *fn_I_ScRegisterPreshutdownRestart)(LPCWSTR, DWORD);
typedef DWORD (WINAPI *fn_I_ScReparseServiceDatabase)(DWORD);

typedef HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *fn_CreateServiceW)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef HANDLE (WINAPI *fn_OpenServiceW)(HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_CloseServiceHandle)(HANDLE);
typedef BOOL (WINAPI *fn_DeleteService)(HANDLE);
typedef BOOL (WINAPI *fn_ChangeServiceConfig2W)(HANDLE, DWORD, LPCVOID);
typedef HANDLE (WINAPI *fn_RegisterServiceCtrlHandlerExW)(LPCWSTR, void *, LPVOID);
typedef BOOL (WINAPI *fn_SetServiceStatus)(HANDLE, const Z_SERVICE_STATUS *);
typedef BOOL (WINAPI *fn_ConvertStringSDToSDW)(LPCWSTR, DWORD, PVOID *, LPDWORD);
typedef BOOL (WINAPI *fn_SetServiceObjectSecurity)(HANDLE, DWORD, PVOID);
typedef BOOL (WINAPI *fn_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *fn_RevertToSelf)(void);

static fn_I_ScRegisterPreshutdownRestart g_pRegPreshutdown = NULL;
static const WCHAR g_kPnPSvc[] = L"Zero110PnPSvc";
static volatile DWORD g_last_ctrl = 0;
static volatile DWORD g_last_ev = 0;
static volatile DWORD g_last_first_u32 = 0;
static volatile uintptr_t g_last_ctx = 0;
static volatile DWORD g_reentrant_preshutdown_rc = 0xFFFFFFFFu;
static volatile DWORD g_preshutdown_hits = 0;

static DWORD WINAPI guest_handler_ex(DWORD ctrl, DWORD ev, LPVOID data, LPVOID ctx) {
    g_last_ctrl = ctrl;
    g_last_ev = ev;
    g_last_ctx = (uintptr_t)ctx;
    if (data != NULL) {
        DWORD first = 0;
        memcpy(&first, data, sizeof(first));
        g_last_first_u32 = first;
    } else {
        g_last_first_u32 = 0;
    }
    if (ctrl == Z_SERVICE_CONTROL_PRESHUTDOWN) {
        g_preshutdown_hits = g_preshutdown_hits + 1u;
        if (g_pRegPreshutdown != NULL) {
            g_reentrant_preshutdown_rc = g_pRegPreshutdown(g_kPnPSvc, 0);
        }
        return ERROR_SUCCESS;
    }
    if (ctrl == Z_SERVICE_CONTROL_DEVICEEVENT) {
        return 0x1234u;
    }
    if (ctrl == Z_SERVICE_CONTROL_POWEREVENT) {
        return 0x5678u;
    }
    if (ctrl == Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE) {
        return 0x2468u;
    }
    return ERROR_SUCCESS;
}

static void wr32(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static DWORD rd32(const BYTE *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static UINT64 rd64(const BYTE *p) {
    UINT64 v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int apply_sddl(
    fn_ConvertStringSDToSDW pConv,
    fn_SetServiceObjectSecurity pSetSec,
    HANDLE h_svc,
    LPCWSTR sddl
) {
    PVOID sd = NULL;
    if (!pConv(sddl, 1u, &sd, NULL) || sd == NULL) {
        return 0;
    }
    BOOL ok = pSetSec(h_svc, Z_DACL_SECURITY_INFORMATION, sd);
    LocalFree(sd);
    return ok != FALSE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(k32 != NULL && adv != NULL && sec != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(sec));

    GET(sec, fn_I_ScQueryServiceConfig, I_ScQueryServiceConfig);
    GET(sec, fn_I_ScValidatePnPService, I_ScValidatePnPService);
    GET(sec, fn_I_ScSendPnPMessage, I_ScSendPnPMessage);
    GET(sec, fn_I_ScBroadcastServiceControlMessage, I_ScBroadcastServiceControlMessage);
    GET(sec, fn_I_ScSendTSMessage, I_ScSendTSMessage);
    GET(sec, fn_I_ScRegisterPreshutdownRestart, I_ScRegisterPreshutdownRestart);
    GET(sec, fn_I_ScReparseServiceDatabase, I_ScReparseServiceDatabase);
    g_pRegPreshutdown = pI_ScRegisterPreshutdownRestart;

    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_CreateServiceW, CreateServiceW);
    GET(adv, fn_OpenServiceW, OpenServiceW);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_ChangeServiceConfig2W, ChangeServiceConfig2W);
    GET(adv, fn_RegisterServiceCtrlHandlerExW, RegisterServiceCtrlHandlerExW);
    GET(adv, fn_SetServiceStatus, SetServiceStatus);
    fn_ConvertStringSDToSDW pConvertSD = (fn_ConvertStringSDToSDW)(void *)
        GetProcAddress(adv, "ConvertStringSecurityDescriptorToSecurityDescriptorW");
    CHECK(pConvertSD != NULL);
    GET(adv, fn_SetServiceObjectSecurity, SetServiceObjectSecurity);
    GET(adv, fn_ImpersonateAnonymousToken, ImpersonateAnonymousToken);
    GET(adv, fn_RevertToSelf, RevertToSelf);

    // 0x4000-stride guard pages: NOACCESS, READONLY, and RW+NOACCESS straddle pair.
    BYTE *noaccess_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *straddle = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL && straddle != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(straddle + Z_PAGE_STRIDE, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    HANDLE scm_all = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_ALL_ACCESS);
    HANDLE scm_conn = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_CONNECT);
    CHECK(scm_all != NULL && scm_conn != NULL);

    // =========================================================================
    // 1. I_ScQueryServiceConfig (levels 1, 2, 3, 4 + errors + guard pages)
    // =========================================================================
    const WCHAR *kCfgSvc = L"Zero110CfgSvc";
    const WCHAR *kCfgDisp = L"Zero110 Config Display";
    const WCHAR *kCfgBin = L"C:\\Guest\\zero110_cfg.exe";
    const WCHAR *kCfgDesc = L"Zero110 Live Description";
    HANDLE h_cfg = pCreateServiceW(
        scm_all, kCfgSvc, kCfgDisp, Z_SERVICE_ALL_ACCESS,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        kCfgBin, NULL, NULL, NULL, NULL, NULL);
    CHECK(h_cfg != NULL);
    const WCHAR *desc_slot = kCfgDesc;
    CHECK(pChangeServiceConfig2W(h_cfg, Z_SERVICE_CONFIG_DESCRIPTION, &desc_slot));

    BYTE unaligned_ptr_slot[16];
    memset(unaligned_ptr_slot, 0xCC, sizeof(unaligned_ptr_slot));
    CHECK(pI_ScQueryServiceConfig(h_cfg, 1u, (PVOID *)(void *)(unaligned_ptr_slot + 1)) == ERROR_SUCCESS);
    BYTE *raw_cfg = (BYTE *)(uintptr_t)rd64(unaligned_ptr_slot + 1);
    CHECK(raw_cfg != NULL);
    const WCHAR *out_disp = (const WCHAR *)(uintptr_t)rd64(raw_cfg + 0);
    const WCHAR *out_desc = (const WCHAR *)(uintptr_t)rd64(raw_cfg + 8);
    const WCHAR *out_img  = (const WCHAR *)(uintptr_t)rd64(raw_cfg + 16);
    CHECK(out_disp != NULL && wcscmp(out_disp, kCfgDisp) == 0);
    CHECK(out_desc != NULL && wcscmp(out_desc, kCfgDesc) == 0);
    CHECK(out_img  != NULL && wcscmp(out_img,  kCfgBin)  == 0);
    CHECK(LocalFree(raw_cfg) == NULL);

    // Handle type & access checks across levels 1..4.
    PVOID out_p = NULL;
    HANDLE h_cfg_status_only = pOpenServiceW(scm_all, kCfgSvc, Z_SERVICE_QUERY_STATUS);
    HANDLE h_cfg_dup = pOpenServiceW(scm_all, kCfgSvc, Z_SERVICE_QUERY_STATUS | Z_SERVICE_QUERY_CONFIG);
    CHECK(h_cfg_status_only != NULL && h_cfg_dup != NULL);

    CHECK(pI_ScQueryServiceConfig(scm_all, 1u, &out_p) == ERROR_INVALID_HANDLE);
    CHECK(pI_ScQueryServiceConfig(h_cfg_status_only, 1u, &out_p) == ERROR_ACCESS_DENIED);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 2u, &out_p) == ERROR_INVALID_HANDLE);
    CHECK(pI_ScQueryServiceConfig(scm_conn, 2u, &out_p) == ERROR_ACCESS_DENIED);
    CHECK(pI_ScQueryServiceConfig(scm_all, 2u, &out_p) == ERROR_NOT_SUPPORTED);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 3u, &out_p) == ERROR_NOT_SUPPORTED);
    CHECK(pI_ScQueryServiceConfig(h_cfg_dup, 4u, &out_p) == ERROR_NOT_SUPPORTED);
    CHECK(out_p == NULL);
    CHECK(pI_ScQueryServiceConfig(h_cfg_status_only, 4u, &out_p) == ERROR_ACCESS_DENIED);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 0u, &out_p) == Z_ERROR_INVALID_LEVEL);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 5u, &out_p) == Z_ERROR_INVALID_LEVEL);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 1u, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 1u, (PVOID *)(void *)ro_page) == ERROR_NOACCESS);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 1u, (PVOID *)(void *)noaccess_page) == ERROR_NOACCESS);
    CHECK(pI_ScQueryServiceConfig(h_cfg, 1u, (PVOID *)(void *)(straddle + Z_PAGE_STRIDE - 4u)) == ERROR_NOACCESS);

    CHECK(pCloseServiceHandle(h_cfg_dup));
    CHECK(pCloseServiceHandle(h_cfg_status_only));
    CHECK(pDeleteService(h_cfg));
    CHECK(pCloseServiceHandle(h_cfg));

    // =========================================================================
    // 2. I_ScValidatePnPService & I_ScSendPnPMessage (live HandlerEx + ACLs)
    // =========================================================================
    HANDLE h_pnp = pCreateServiceW(
        scm_all, g_kPnPSvc, g_kPnPSvc, Z_SERVICE_ALL_ACCESS | Z_WRITE_DAC,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        L"C:\\Guest\\zero110_pnp.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(h_pnp != NULL);

    UINT64 pnp_ctx = 0u;
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, &pnp_ctx) == Z_ERROR_SERVICE_NOT_ACTIVE);
    CHECK(pI_ScValidatePnPService(NULL, NULL, FALSE, &pnp_ctx) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScValidatePnPService(NULL, L"", FALSE, &pnp_ctx) == ERROR_INVALID_NAME);
    CHECK(pI_ScValidatePnPService(NULL, L"Bad\\Svc", FALSE, &pnp_ctx) == ERROR_INVALID_NAME);
    CHECK(pI_ScValidatePnPService(NULL, L"Bad/Svc", FALSE, &pnp_ctx) == ERROR_INVALID_NAME);
    CHECK(pI_ScValidatePnPService(NULL, L"Zero110MissingSvc", FALSE, &pnp_ctx) == Z_ERROR_SERVICE_DOES_NOT_EXIST);
    CHECK(pI_ScValidatePnPService(NULL, (LPCWSTR)(void *)noaccess_page, FALSE, &pnp_ctx) == ERROR_NOACCESS);
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, (UINT64 *)(void *)ro_page) == ERROR_NOACCESS);
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, (UINT64 *)(void *)(straddle + Z_PAGE_STRIDE - 4u)) == ERROR_NOACCESS);

    CHECK(apply_sddl(pConvertSD, pSetServiceObjectSecurity, h_pnp, L"D:(A;;GA;;;WD)"));
    HANDLE sh_pnp = pRegisterServiceCtrlHandlerExW(g_kPnPSvc, (void *)guest_handler_ex, (LPVOID)(uintptr_t)0xBEEFu);
    CHECK(sh_pnp != NULL);
    Z_SERVICE_STATUS st = {0};
    st.dwServiceType = Z_SERVICE_WIN32_OWN_PROCESS;
    st.dwCurrentState = Z_SERVICE_RUNNING;
    st.dwControlsAccepted = Z_SERVICE_ACCEPT_POWEREVENT | Z_SERVICE_ACCEPT_HARDWAREPROFILECHANGE |
                            Z_SERVICE_ACCEPT_SESSIONCHANGE;
    CHECK(pSetServiceStatus(sh_pnp, &st));

    // bImpersonate outside RPC call returns RPC_S_NO_CALL_ACTIVE (1725).
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, TRUE, &pnp_ctx) == Z_RPC_S_NO_CALL_ACTIVE);

    // Unaligned output pointer succeeds.
    BYTE unaligned_ctx[16];
    memset(unaligned_ctx, 0xAA, sizeof(unaligned_ctx));
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, (UINT64 *)(void *)(unaligned_ctx + 1)) == ERROR_SUCCESS);
    pnp_ctx = rd64(unaligned_ctx + 1);
    CHECK(pnp_ctx != 0u);

    // Send DEVICEEVENT (11) with unaligned 32-byte DEV_BROADCAST_HDR + unaligned result.
    BYTE dev_buf[36];
    memset(dev_buf, 0, sizeof(dev_buf));
    wr32(dev_buf + 1, 32u);
    wr32(dev_buf + 5, 5u);
    BYTE unaligned_res[8];
    memset(unaligned_res, 0, sizeof(unaligned_res));
    CHECK(pI_ScSendPnPMessage(
        NULL, pnp_ctx, Z_SERVICE_CONTROL_DEVICEEVENT, 0x8000u,
        dev_buf + 1, (DWORD *)(void *)(unaligned_res + 1)) == ERROR_SUCCESS);
    CHECK(rd32(unaligned_res + 1) == 0x1234u);
    CHECK(g_last_ctrl == Z_SERVICE_CONTROL_DEVICEEVENT);
    CHECK(g_last_ev == 0x8000u);
    CHECK(g_last_first_u32 == 32u);
    CHECK(g_last_ctx == (uintptr_t)0xBEEFu);

    // Send HARDWAREPROFILECHANGE (12), and verify unaccepted control -> 1052.
    DWORD res = 0u;
    CHECK(pI_ScSendPnPMessage(
        NULL, pnp_ctx, Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE, 0x001Du, NULL, &res) == ERROR_SUCCESS);
    CHECK(res == 0x2468u && g_last_ctrl == Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE && g_last_ev == 0x001Du);
    st.dwControlsAccepted &= ~Z_SERVICE_ACCEPT_HARDWAREPROFILECHANGE;
    CHECK(pSetServiceStatus(sh_pnp, &st));
    CHECK(pI_ScSendPnPMessage(
        NULL, pnp_ctx, Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE, 0x001Du, NULL, &res) == Z_ERROR_INVALID_SERVICE_CTRL);
    st.dwControlsAccepted |= Z_SERVICE_ACCEPT_HARDWAREPROFILECHANGE;
    CHECK(pSetServiceStatus(sh_pnp, &st));

    // Send POWEREVENT (13) with PBT_POWERSETTINGCHANGE (0x8013) + 24-byte unaligned struct.
    BYTE pwr_buf[28];
    memset(pwr_buf, 0, sizeof(pwr_buf));
    wr32(pwr_buf + 1, 0x11223344u);
    wr32(pwr_buf + 17, 4u); // DataLength = 4 -> total 24 bytes
    wr32(pwr_buf + 21, 1u);
    CHECK(pI_ScSendPnPMessage(
        NULL, pnp_ctx, Z_SERVICE_CONTROL_POWEREVENT, 0x8013u, pwr_buf + 1, &res) == ERROR_SUCCESS);
    CHECK(res == 0x5678u && g_last_ctrl == Z_SERVICE_CONTROL_POWEREVENT && g_last_first_u32 == 0x11223344u);

    // Error & guard-page checks for I_ScSendPnPMessage.
    CHECK(pI_ScSendPnPMessage(NULL, 0u, Z_SERVICE_CONTROL_POWEREVENT, 0u, NULL, &res) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, 99u, 0u, NULL, &res) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, Z_SERVICE_CONTROL_DEVICEEVENT, 0x8000u, NULL, &res) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, Z_SERVICE_CONTROL_POWEREVENT, 0u, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScSendPnPMessage(NULL, 0xDEADBEEFULL, Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE, 0u, NULL, &res) == ERROR_INVALID_DATA);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, Z_SERVICE_CONTROL_DEVICEEVENT, 0x8000u, noaccess_page, &res) == ERROR_NOACCESS);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, Z_SERVICE_CONTROL_POWEREVENT, 0u, NULL, (DWORD *)(void *)ro_page) == ERROR_NOACCESS);
    // Straddling payload: header says 32 bytes starting 16 bytes before NOACCESS page.
    wr32(straddle + Z_PAGE_STRIDE - 16u, 32u);
    CHECK(pI_ScSendPnPMessage(
        NULL, pnp_ctx, Z_SERVICE_CONTROL_DEVICEEVENT, 0x8000u,
        straddle + Z_PAGE_STRIDE - 16u, &res) == ERROR_NOACCESS);

    // Live ACL check: deny Everyone on service DACL -> ERROR_ACCESS_DENIED.
    CHECK(apply_sddl(pConvertSD, pSetServiceObjectSecurity, h_pnp, L"D:(D;;GA;;;WD)"));
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, &pnp_ctx) == ERROR_ACCESS_DENIED);
    CHECK(pI_ScSendPnPMessage(NULL, pnp_ctx, Z_SERVICE_CONTROL_HARDWAREPROFILECHANGE, 0u, NULL, &res) == ERROR_ACCESS_DENIED);
    CHECK(apply_sddl(pConvertSD, pSetServiceObjectSecurity, h_pnp, L"D:(A;;GA;;;WD)"));
    CHECK(pI_ScValidatePnPService(NULL, g_kPnPSvc, FALSE, &pnp_ctx) == ERROR_SUCCESS);

    // =========================================================================
    // 3. I_ScRegisterPreshutdownRestart, I_ScBroadcastServiceControlMessage,
    //    and I_ScSendTSMessage
    // =========================================================================
    // Service lacks SERVICE_ACCEPT_PRESHUTDOWN -> ERROR_INVALID_PARAMETER.
    CHECK(pI_ScRegisterPreshutdownRestart(g_kPnPSvc, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScRegisterPreshutdownRestart(g_kPnPSvc, 1u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScRegisterPreshutdownRestart(NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScRegisterPreshutdownRestart(L"Bad\\Name", 0u) == ERROR_INVALID_NAME);
    CHECK(pI_ScRegisterPreshutdownRestart(L"Zero110MissingSvc", 0u) == Z_ERROR_SERVICE_DOES_NOT_EXIST);
    CHECK(pI_ScRegisterPreshutdownRestart((LPCWSTR)(void *)noaccess_page, 0u) == ERROR_NOACCESS);

    // Enable SERVICE_ACCEPT_PRESHUTDOWN -> succeeds.
    st.dwControlsAccepted |= Z_SERVICE_ACCEPT_PRESHUTDOWN;
    CHECK(pSetServiceStatus(sh_pnp, &st));
    CHECK(pI_ScRegisterPreshutdownRestart(g_kPnPSvc, 0u) == ERROR_SUCCESS);

    // Broadcast SESSIONCHANGE via I_ScSendTSMessage with unaligned payload.
    BYTE wts_buf[12];
    memset(wts_buf, 0, sizeof(wts_buf));
    wr32(wts_buf + 1, 8u);
    wr32(wts_buf + 5, 3u);
    CHECK(pI_ScSendTSMessage(Z_SERVICE_CONTROL_SESSIONCHANGE, 5u, 8u, wts_buf + 1) == ERROR_SUCCESS);
    CHECK(g_last_ctrl == Z_SERVICE_CONTROL_SESSIONCHANGE && g_last_ev == 5u && g_last_first_u32 == 8u);

    // Broadcast PRESHUTDOWN; verify live callback + re-entrant ERROR_SHUTDOWN_IN_PROGRESS.
    g_preshutdown_hits = 0u;
    g_reentrant_preshutdown_rc = 0xFFFFFFFFu;
    CHECK(pI_ScBroadcastServiceControlMessage(Z_SERVICE_CONTROL_PRESHUTDOWN, 0u, 0u, NULL) == ERROR_SUCCESS);
    CHECK(g_preshutdown_hits >= 1u && g_last_ctrl == Z_SERVICE_CONTROL_PRESHUTDOWN);
    CHECK(g_reentrant_preshutdown_rc == Z_ERROR_SHUTDOWN_IN_PROGRESS);
    // Phase resets after broadcast completes.
    CHECK(pI_ScRegisterPreshutdownRestart(g_kPnPSvc, 0u) == ERROR_SUCCESS);

    // Broadcast errors & guard pages.
    CHECK(pI_ScBroadcastServiceControlMessage(1u, 0u, 0u, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScBroadcastServiceControlMessage(Z_SERVICE_CONTROL_SESSIONCHANGE, 5u, 0u, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScBroadcastServiceControlMessage(Z_SERVICE_CONTROL_USER_LOGON, 5u, 8u, wts_buf + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScSendTSMessage(Z_SERVICE_CONTROL_SESSIONCHANGE, 5u, 8u, noaccess_page) == ERROR_NOACCESS);
    CHECK(pI_ScSendTSMessage(Z_SERVICE_CONTROL_SESSIONCHANGE, 5u, 16u, straddle + Z_PAGE_STRIDE - 8u) == ERROR_NOACCESS);

    // Anonymous impersonation fails broadcast with ERROR_ACCESS_DENIED.
    CHECK(pImpersonateAnonymousToken(GetCurrentThread()));
    CHECK(pI_ScBroadcastServiceControlMessage(Z_SERVICE_CONTROL_PRESHUTDOWN, 0u, 0u, NULL) == ERROR_ACCESS_DENIED);
    CHECK(pRevertToSelf());

    CHECK(pDeleteService(h_pnp));
    CHECK(pCloseServiceHandle(h_pnp));

    // =========================================================================
    // 4. I_ScReparseServiceDatabase (guest registry <-> live guest SCM sync)
    // =========================================================================
    CHECK(pI_ScReparseServiceDatabase(2u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScReparseServiceDatabase(99u) == ERROR_INVALID_PARAMETER);

    CHECK(pI_ScReparseServiceDatabase(0u) == ERROR_ACCESS_DENIED);
    CHECK(pI_ScReparseServiceDatabase(1u) == ERROR_ACCESS_DENIED);
    CHECK(pCloseServiceHandle(scm_conn));
    CHECK(pCloseServiceHandle(scm_all));

    CHECK(VirtualFree(straddle, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(adv));

    puts("PASS zero_svc110");
    return 0;
}
