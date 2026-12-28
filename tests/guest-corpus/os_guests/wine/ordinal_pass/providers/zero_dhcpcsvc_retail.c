/* Dynamic Win64 guest test for verified retail Windows 10 x64 dhcpcsvc.dll
 * guest-local notification and option exports:
 *   - DhcpOpenGlobalEvent
 *   - DhcpRegisterOptions / DhcpDeRegisterOptions
 *   - DhcpRequestOptions
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef ERROR_NO_SYSTEM_RESOURCES
#define ERROR_NO_SYSTEM_RESOURCES 1450u
#endif
#ifndef EVENT_MODIFY_STATE
#define EVENT_MODIFY_STATE 0x0002u
#endif

#define DHCP_OPT_SUBNET_MASK 1u
#define DHCP_OPT_DNS_SERVERS 6u
#define DHCP_OPT_HOST_NAME   12u
#define DHCP_OPT_DEFAULT_TTL 23u
#define DHCP_OPT_MTU         26u

#define DHCP_REQ_SYNCHRONOUS   0x02u
#define DHCP_REG_HANDLE_EVENT  0x01u

typedef struct {
    DWORD Flags;
    DWORD OptionId;
    BOOL  IsVendor;
    BYTE *Data;
    DWORD nBytesData;
} DhcpParams;

typedef struct {
    DWORD       nParams;
    DhcpParams *Params;
} DhcpParamsArray;

_Static_assert(sizeof(DhcpParams) == 32, "DhcpParams Win64 size");
_Static_assert(sizeof(DhcpParamsArray) == 16, "DhcpParamsArray Win64 size");

typedef HANDLE (WINAPI *open_global_event_fn)(VOID);
typedef DWORD  (WINAPI *reg_options_fn)(LPWSTR, const BYTE *, DWORD, HANDLE *);
typedef DWORD  (WINAPI *dereg_options_fn)(HANDLE);
typedef DWORD  (WINAPI *req_options_fn)(LPWSTR, const BYTE *, DWORD, BYTE **, DWORD *, BYTE **, DWORD *);

typedef DWORD  (WINAPI *req_params_fn)(DWORD, LPVOID, LPCWSTR, const void *, const DhcpParamsArray *, const DhcpParamsArray *, BYTE *, DWORD *, LPCWSTR);
typedef DWORD  (WINAPI *reg_param_change_fn)(DWORD, LPVOID, LPCWSTR, const void *, const DhcpParamsArray *, HANDLE *);
typedef DWORD  (WINAPI *dereg_param_change_fn)(DWORD, LPVOID, HANDLE);
typedef DWORD  (WINAPI *notify_cfg_change_fn)(LPCWSTR, LPCWSTR, BOOL, DWORD, DWORD, DWORD, int);

typedef LONG   (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG   (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG   (WINAPI *reg_query_w_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG   (WINAPI *reg_close_fn)(HKEY);
typedef LONG   (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);

#define GET(mod, ty, var, sym) \
    ty var = (ty)(void *)GetProcAddress((mod), #sym); \
    CHECK((var) != NULL)

int main(void) {
    HMODULE dhcp = LoadLibraryW(L"dhcpcsvc.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(dhcp != NULL && adv != NULL);
    CHECK(is_port_builtin(dhcp) && is_port_builtin(adv));

    GET(dhcp, open_global_event_fn, pOpenGlobalEvent, DhcpOpenGlobalEvent);
    GET(dhcp, reg_options_fn, pRegOptions, DhcpRegisterOptions);
    GET(dhcp, dereg_options_fn, pDeRegOptions, DhcpDeRegisterOptions);
    GET(dhcp, req_options_fn, pReqOptions, DhcpRequestOptions);

    GET(dhcp, req_params_fn, pReqParams, DhcpRequestParams);
    GET(dhcp, reg_param_change_fn, pRegParamChange, DhcpRegisterParamChange);
    GET(dhcp, dereg_param_change_fn, pDeRegParamChange, DhcpDeRegisterParamChange);
    GET(dhcp, notify_cfg_change_fn, pNotifyCfgChange, DhcpNotifyConfigChange);

    GET(adv, reg_create_w_fn, pRegCreateW, RegCreateKeyExW);
    GET(adv, reg_set_w_fn, pRegSetW, RegSetValueExW);
    GET(adv, reg_query_w_fn, pRegQueryW, RegQueryValueExW);
    GET(adv, reg_close_fn, pRegClose, RegCloseKey);
    GET(adv, reg_del_tree_w_fn, pRegDeleteTreeW, RegDeleteTreeW);

    /* -----------------------------------------------------------------------
     * 1. DhcpOpenGlobalEvent: manual-reset named event L"DHCPNEWIPADDRESS".
     * ----------------------------------------------------------------------- */
    {
        HANDLE h1 = pOpenGlobalEvent();
        CHECK(h1 != NULL);
        HANDLE h2 = pOpenGlobalEvent();
        CHECK(h2 != NULL);
        HANDLE h3 = OpenEventW(SYNCHRONIZE | EVENT_MODIFY_STATE, FALSE, L"DHCPNEWIPADDRESS");
        CHECK(h3 != NULL);

        CHECK(ResetEvent(h1));
        CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);
        CHECK(SetEvent(h1));
        /* Manual-reset stays signaled across multiple waiters until ResetEvent. */
        CHECK(WaitForSingleObject(h2, 0) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(h3, 0) == WAIT_OBJECT_0);
        CHECK(ResetEvent(h3));
        CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);

        CHECK(CloseHandle(h3));
        CHECK(CloseHandle(h2));
        CHECK(CloseHandle(h1));
    }

    WCHAR lo_name[] = L"lo0";

    /* -----------------------------------------------------------------------
     * 2. DhcpRegisterOptions / DhcpDeRegisterOptions: validation, unaligned
     *    buffers, DhcpNotifyConfigChange signaling, param-change interop,
     *    and guest registry DhcpRequestOptions merge + 256-byte cap.
     * ----------------------------------------------------------------------- */
    {
        const BYTE sample_opts[3] = { DHCP_OPT_SUBNET_MASK, DHCP_OPT_HOST_NAME, DHCP_OPT_MTU };
        HANDLE ev = (HANDLE)(uintptr_t)0x1234u;

        /* Negative validation checks. */
        CHECK(pRegOptions(lo_name, sample_opts, 3, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pRegOptions(lo_name, sample_opts, 3, (HANDLE *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);

        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(lo_name, sample_opts, 0, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(lo_name, sample_opts, 256, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(lo_name, NULL, 2, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(lo_name, (const BYTE *)(uintptr_t)0x1000u, 2, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(NULL, sample_opts, 2, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        WCHAR empty_w[] = L"";
        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(empty_w, sample_opts, 2, &ev) == ERROR_INVALID_PARAMETER && ev == NULL);

        WCHAR missing_w[] = L"nonexistent_dhcp_if99";
        ev = (HANDLE)(uintptr_t)0x1234u;
        CHECK(pRegOptions(missing_w, sample_opts, 2, &ev) == ERROR_FILE_NOT_FOUND && ev == NULL);

        CHECK(pDeRegOptions(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pDeRegOptions((HANDLE)(uintptr_t)0x5555u) == ERROR_INVALID_PARAMETER);

        /* Positive with unaligned adapter string, option slice, and HANDLE output. */
        BYTE adapter_slab[sizeof(lo_name) + 2];
        memset(adapter_slab, 0xCC, sizeof(adapter_slab));
        memcpy(adapter_slab + 1, lo_name, sizeof(lo_name));

        BYTE opt_slab[5];
        opt_slab[0] = 0x99;
        memcpy(opt_slab + 1, sample_opts, sizeof(sample_opts));
        opt_slab[4] = 0x88;

        BYTE handle_slab[sizeof(HANDLE) + 2];
        memset(handle_slab, 0xAA, sizeof(handle_slab));

        CHECK(pRegOptions(
            (LPWSTR)(void *)(adapter_slab + 1),
            opt_slab + 1,
            3,
            (HANDLE *)(void *)(handle_slab + 1)
        ) == ERROR_SUCCESS);
        CHECK(handle_slab[0] == 0xAA && handle_slab[sizeof(handle_slab) - 1] == 0xAA);

        HANDLE reg_ev = NULL;
        memcpy(&reg_ev, handle_slab + 1, sizeof(reg_ev));
        CHECK(reg_ev != NULL);
        CHECK(WaitForSingleObject(reg_ev, 0) == WAIT_TIMEOUT);

        /* Existing DhcpNotifyConfigChange wakes the registered event. */
        CHECK(pNotifyCfgChange(NULL, lo_name, FALSE, 0, 0, 0, 1) == ERROR_SUCCESS);
        CHECK(WaitForSingleObject(reg_ev, 0) == WAIT_OBJECT_0);
        CHECK(pDeRegOptions(reg_ev) == ERROR_SUCCESS);
        CHECK(pDeRegOptions(reg_ev) == ERROR_INVALID_PARAMETER);

        /* Cross-compatibility with DhcpRegisterParamChange / DhcpDeRegisterParamChange. */
        DhcpParams param_item;
        memset(&param_item, 0, sizeof(param_item));
        param_item.OptionId = DHCP_OPT_MTU;
        DhcpParamsArray arr;
        arr.nParams = 1;
        arr.Params = &param_item;
        HANDLE pc_ev = NULL;
        CHECK(pRegParamChange(DHCP_REG_HANDLE_EVENT, NULL, lo_name, NULL, &arr, &pc_ev) == ERROR_SUCCESS);
        CHECK(pc_ev != NULL);
        CHECK(pDeRegOptions(pc_ev) == ERROR_SUCCESS);

        HANDLE opt_ev = NULL;
        CHECK(pRegOptions(lo_name, sample_opts, 1, &opt_ev) == ERROR_SUCCESS);
        CHECK(opt_ev != NULL);
        CHECK(pDeRegParamChange(0, NULL, opt_ev) == ERROR_SUCCESS);

        /* Guest registry merge and 256-byte cap verification. */
        const WCHAR if_subkey[] =
            L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\lo0";
        HKEY hk = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateW(
            HKEY_LOCAL_MACHINE,
            if_subkey,
            0,
            NULL,
            0,
            KEY_READ | KEY_WRITE,
            NULL,
            &hk,
            &disp
        ) == ERROR_SUCCESS && hk != NULL);

        const BYTE seed[2] = { DHCP_OPT_SUBNET_MASK, DHCP_OPT_DNS_SERVERS };
        CHECK(pRegSetW(hk, L"DhcpRequestOptions", 0, REG_BINARY, seed, (DWORD)sizeof(seed)) == ERROR_SUCCESS);

        const BYTE merge_req[4] = { DHCP_OPT_DNS_SERVERS, DHCP_OPT_HOST_NAME, DHCP_OPT_MTU, DHCP_OPT_HOST_NAME };
        HANDLE m_ev = NULL;
        CHECK(pRegOptions(lo_name, merge_req, (DWORD)sizeof(merge_req), &m_ev) == ERROR_SUCCESS);
        CHECK(pDeRegOptions(m_ev) == ERROR_SUCCESS);

        DWORD out_ty = 0;
        BYTE out_reg[16];
        DWORD out_len = sizeof(out_reg);
        CHECK(pRegQueryW(hk, L"DhcpRequestOptions", NULL, &out_ty, out_reg, &out_len) == ERROR_SUCCESS);
        CHECK(out_ty == REG_BINARY && out_len == 4);
        CHECK(out_reg[0] == DHCP_OPT_SUBNET_MASK && out_reg[1] == DHCP_OPT_DNS_SERVERS &&
              out_reg[2] == DHCP_OPT_HOST_NAME && out_reg[3] == DHCP_OPT_MTU);

        /* Existing 256-byte REG_BINARY rejected with ERROR_INVALID_PARAMETER. */
        BYTE full256[256];
        for (int i = 0; i < 256; ++i) full256[i] = (BYTE)i;
        CHECK(pRegSetW(hk, L"DhcpRequestOptions", 0, REG_BINARY, full256, 256) == ERROR_SUCCESS);
        HANDLE ov_ev = (HANDLE)(uintptr_t)0x9999u;
        const BYTE one_opt[1] = { 15u };
        CHECK(pRegOptions(lo_name, one_opt, 1, &ov_ev) == ERROR_INVALID_PARAMETER && ov_ev == NULL);

        /* Existing 255 bytes missing 0 and 255: adding {0, 255} overflows >= 256; adding {255} fits. */
        BYTE existing255[255];
        for (int i = 0; i < 254; ++i) existing255[i] = (BYTE)(i + 1);
        existing255[254] = 1u;
        CHECK(pRegSetW(hk, L"DhcpRequestOptions", 0, REG_BINARY, existing255, 255) == ERROR_SUCCESS);
        const BYTE two_missing[2] = { 0u, 255u };
        ov_ev = (HANDLE)(uintptr_t)0x7777u;
        CHECK(pRegOptions(lo_name, two_missing, 2, &ov_ev) == ERROR_INVALID_PARAMETER && ov_ev == NULL);

        const BYTE one_missing[1] = { 255u };
        HANDLE fit_ev = NULL;
        CHECK(pRegOptions(lo_name, one_missing, 1, &fit_ev) == ERROR_SUCCESS && fit_ev != NULL);
        CHECK(pDeRegOptions(fit_ev) == ERROR_SUCCESS);

        CHECK(pRegClose(hk) == ERROR_SUCCESS);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, if_subkey);
    }

    /* -----------------------------------------------------------------------
     * 3. DhcpRequestOptions: validation, >= 255 -> ERROR_NO_SYSTEM_RESOURCES,
     *    unaligned outputs, [len, payload...] framing cross-checked with
     *    DhcpRequestParams, and LocalFree ownership.
     * ----------------------------------------------------------------------- */
    {
        const BYTE req[6] = {
            DHCP_OPT_SUBNET_MASK,
            DHCP_OPT_HOST_NAME,
            DHCP_OPT_DEFAULT_TTL,
            DHCP_OPT_MTU,
            DHCP_OPT_MTU, /* duplicate */
            250u          /* unbacked */
        };
        BYTE *opt_list = (BYTE *)(uintptr_t)0x1111u;
        DWORD opt_list_sz = 0x2222u;
        BYTE *ret_opts = (BYTE *)(uintptr_t)0x3333u;
        DWORD ret_cnt = 0x4444u;

        /* Negative validation checks. */
        CHECK(pReqOptions(NULL, req, 4, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, NULL, 4, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 0, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 4, NULL, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 4, &opt_list, NULL, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 4, &opt_list, &opt_list_sz, NULL, &ret_cnt) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 4, &opt_list, &opt_list_sz, &ret_opts, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pReqOptions(lo_name, req, 4, (BYTE **)(uintptr_t)0x1000u, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_INVALID_PARAMETER);

        BYTE big_req[255];
        memset(big_req, 1, sizeof(big_req));
        CHECK(pReqOptions(lo_name, big_req, 255, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_NO_SYSTEM_RESOURCES);

        /* Unknown adapter zeroes all 4 out parameters and returns ERROR_FILE_NOT_FOUND. */
        WCHAR missing_w[] = L"nonexistent_req_if77";
        opt_list = (BYTE *)(uintptr_t)0x1111u;
        opt_list_sz = 0x2222u;
        ret_opts = (BYTE *)(uintptr_t)0x3333u;
        ret_cnt = 0x4444u;
        CHECK(pReqOptions(missing_w, req, 4, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_FILE_NOT_FOUND);
        CHECK(opt_list == NULL && opt_list_sz == 0 && ret_opts == NULL && ret_cnt == 0);

        /* Cross-check reference values from DhcpRequestParams on lo0. */
        DhcpParams rp_items[4];
        memset(rp_items, 0, sizeof(rp_items));
        rp_items[0].OptionId = DHCP_OPT_SUBNET_MASK;
        rp_items[1].OptionId = DHCP_OPT_HOST_NAME;
        rp_items[2].OptionId = DHCP_OPT_DEFAULT_TTL;
        rp_items[3].OptionId = DHCP_OPT_MTU;
        DhcpParamsArray send_arr = { 0, NULL };
        DhcpParamsArray recv_arr = { 4, rp_items };
        BYTE rp_buf[512];
        DWORD rp_sz = sizeof(rp_buf);
        CHECK(pReqParams(DHCP_REQ_SYNCHRONOUS, NULL, lo_name, NULL, &send_arr, &recv_arr, rp_buf, &rp_sz, NULL) == ERROR_SUCCESS);
        CHECK(rp_items[0].nBytesData == 4 && rp_items[1].nBytesData > 0 &&
              rp_items[2].nBytesData == 1 && rp_items[3].nBytesData == 2);

        /* Positive call with unaligned output pointers. */
        BYTE list_slab[sizeof(BYTE *) + 2];
        BYTE sz_slab[sizeof(DWORD) + 2];
        BYTE ret_slab[sizeof(BYTE *) + 2];
        BYTE cnt_slab[sizeof(DWORD) + 2];
        memset(list_slab, 0xC1, sizeof(list_slab));
        memset(sz_slab, 0xD2, sizeof(sz_slab));
        memset(ret_slab, 0xE3, sizeof(ret_slab));
        memset(cnt_slab, 0xF4, sizeof(cnt_slab));

        CHECK(pReqOptions(
            lo_name,
            req,
            (DWORD)sizeof(req),
            (BYTE **)(void *)(list_slab + 1),
            (DWORD *)(void *)(sz_slab + 1),
            (BYTE **)(void *)(ret_slab + 1),
            (DWORD *)(void *)(cnt_slab + 1)
        ) == ERROR_SUCCESS);
        CHECK(list_slab[0] == 0xC1 && list_slab[sizeof(list_slab) - 1] == 0xC1);
        CHECK(sz_slab[0] == 0xD2 && sz_slab[sizeof(sz_slab) - 1] == 0xD2);
        CHECK(ret_slab[0] == 0xE3 && ret_slab[sizeof(ret_slab) - 1] == 0xE3);
        CHECK(cnt_slab[0] == 0xF4 && cnt_slab[sizeof(cnt_slab) - 1] == 0xF4);

        memcpy(&opt_list, list_slab + 1, sizeof(opt_list));
        memcpy(&opt_list_sz, sz_slab + 1, sizeof(opt_list_sz));
        memcpy(&ret_opts, ret_slab + 1, sizeof(ret_opts));
        memcpy(&ret_cnt, cnt_slab + 1, sizeof(ret_cnt));

        CHECK(opt_list != NULL && ret_opts != NULL && ret_cnt == 4);
        CHECK(ret_opts[0] == DHCP_OPT_SUBNET_MASK &&
              ret_opts[1] == DHCP_OPT_HOST_NAME &&
              ret_opts[2] == DHCP_OPT_DEFAULT_TTL &&
              ret_opts[3] == DHCP_OPT_MTU);

        DWORD pos = 0;
        for (DWORD i = 0; i < 4; ++i) {
            CHECK(pos < opt_list_sz);
            DWORD len = opt_list[pos++];
            CHECK(pos + len <= opt_list_sz);
            DWORD want_len = rp_items[i].nBytesData;
            if (want_len > 255u) want_len = 255u;
            CHECK(len == want_len);
            CHECK(memcmp(opt_list + pos, rp_items[i].Data, len) == 0);
            pos += len;
        }
        CHECK(pos == opt_list_sz);
        CHECK(LocalFree(opt_list) == NULL);
        CHECK(LocalFree(ret_opts) == NULL);

        /* Querying only an absent option succeeds with 0 returned items. */
        const BYTE absent_opt[1] = { 250u };
        CHECK(pReqOptions(lo_name, absent_opt, 1, &opt_list, &opt_list_sz, &ret_opts, &ret_cnt) == ERROR_SUCCESS);
        CHECK(ret_cnt == 0 && opt_list_sz == 0 && opt_list != NULL && ret_opts != NULL);
        CHECK(LocalFree(opt_list) == NULL);
        CHECK(LocalFree(ret_opts) == NULL);
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dhcp));

    puts("PASS zero_dhcpcsvc_retail");
    return 0;
}
