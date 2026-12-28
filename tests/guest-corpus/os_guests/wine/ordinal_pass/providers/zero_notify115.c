/* Dynamic Win64 guest test for verified retail Windows 10 x64 dhcpcsvc.dll
 * (and historical XP/2003 export spelling DhcpGetDhcpServicedConnctions)
 * connection-state notification, class, PnP refresh, vendor-option, and
 * serviced-adapter APIs:
 *   - DhcpRegisterConnectionStateNotification
 *   - DhcpDeRegisterConnectionStateNotification
 *   - DhcpGetNotificationStatus
 *   - DhcpEnumClasses
 *   - DhcpHandlePnPEvent
 *   - DhcpSetMSFTVendorSpecificOptions
 *   - DhcpGetDhcpServicedConnctions / DhcpGetDhcpServicedConnections
 *
 * Also validates server-owned event lifetime/teardown, effective guest token
 * authorization (non-admin denial on privileged mutations and anonymous token
 * denial across all exports), real class consumption in remaining-size queries,
 * overlap rejection, and unaligned Win64 ABI layouts.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define DHCP_NOTIF_DHCP_ENABLED       0x0001u
#define DHCP_NOTIF_MEDIA_DISCONNECTED 0x0002u
#define DHCP_NOTIF_DHCP_DISABLED      0x0004u
#define DHCP_NOTIF_LEASE_CHANGED      0x0008u

#define DHCP_CALLER_TCPUI             1u
#define DHCP_MSFT_FLAG_SET            1u
#define DHCP_MSFT_FLAG_QUERY_SIZE     2u
#define DHCP_MSFT_FLAG_DELETE         3u
#define DHCP_MSFT_FORBIDDEN_OPT       0x00dcu

typedef struct {
    WORD    wEventType;
    LPWSTR *ppwszAdapterNames;
    DWORD   dwNumAdapters;
} DhcpNotifStatus;

typedef struct {
    DhcpNotifStatus *pElements;
    DWORD            dwNumElements;
} DhcpNotifStatusArray;

typedef struct {
    DWORD  Flags;
    LPWSTR ClassName;
    LPWSTR ClassDescr;
    BYTE  *ClassData;
    DWORD  ClassDataLen;
} DhcpClassInfo;

typedef struct {
    DWORD Version;
    BOOL  HostNameChanged;
    BOOL  MaskChanged;
    BOOL  GateWayChanged;
    BOOL  ClassIdChanged;
} DhcpPnpChange;

typedef struct {
    DWORD Flags;
    BYTE *Data;
    DWORD nBytesData;
} DhcpClassId;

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

_Static_assert(sizeof(DhcpNotifStatus) == 24, "DhcpNotifStatus Win64 size");
_Static_assert(offsetof(DhcpNotifStatus, wEventType) == 0, "wEventType offset");
_Static_assert(offsetof(DhcpNotifStatus, ppwszAdapterNames) == 8, "ppwszAdapterNames offset");
_Static_assert(offsetof(DhcpNotifStatus, dwNumAdapters) == 16, "dwNumAdapters offset");

_Static_assert(sizeof(DhcpNotifStatusArray) == 16, "DhcpNotifStatusArray Win64 size");
_Static_assert(offsetof(DhcpNotifStatusArray, pElements) == 0, "pElements offset");
_Static_assert(offsetof(DhcpNotifStatusArray, dwNumElements) == 8, "dwNumElements offset");

_Static_assert(sizeof(DhcpClassInfo) == 40, "DhcpClassInfo Win64 size");
_Static_assert(offsetof(DhcpClassInfo, ClassName) == 8, "ClassName offset");
_Static_assert(offsetof(DhcpClassInfo, ClassDescr) == 16, "ClassDescr offset");
_Static_assert(offsetof(DhcpClassInfo, ClassData) == 24, "ClassData offset");
_Static_assert(offsetof(DhcpClassInfo, ClassDataLen) == 32, "ClassDataLen offset");

_Static_assert(sizeof(DhcpPnpChange) == 20, "DhcpPnpChange Win64 size");
_Static_assert(offsetof(DhcpPnpChange, ClassIdChanged) == 16, "ClassIdChanged offset");

_Static_assert(sizeof(DhcpClassId) == 24, "DhcpClassId Win64 size");
_Static_assert(sizeof(DhcpParams) == 32, "DhcpParams Win64 size");
_Static_assert(sizeof(DhcpParamsArray) == 16, "DhcpParamsArray Win64 size");

typedef DWORD (WINAPI *reg_conn_notif_fn)(DWORD, HANDLE *, LPWSTR *);
typedef DWORD (WINAPI *dereg_conn_notif_fn)(DWORD, LPWSTR);
typedef DWORD (WINAPI *get_notif_status_fn)(LPWSTR, DhcpNotifStatusArray *);
typedef DWORD (WINAPI *enum_classes_fn)(DWORD, LPWSTR, DWORD *, void *);
typedef DWORD (WINAPI *handle_pnp_fn)(DWORD, DWORD, LPWSTR, const DhcpPnpChange *, LPVOID);
typedef DWORD (WINAPI *set_msft_vendor_fn)(DWORD, LPWSTR, const DhcpClassId *, const DhcpParamsArray *, DWORD *);
typedef DWORD (WINAPI *get_serviced_fn)(DWORD, LPWSTR **, DWORD *);

typedef LONG (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_query_w_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *reg_close_fn)(HKEY);
typedef LONG (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);
typedef BOOL (WINAPI *imp_anon_fn)(HANDLE);
typedef BOOL (WINAPI *revert_self_fn)(void);

#define GET(mod, ty, var, sym) \
    ty var = (ty)(void *)GetProcAddress((mod), #sym); \
    CHECK((var) != NULL)

int main(void) {
    HMODULE dhcp = LoadLibraryW(L"dhcpcsvc.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(dhcp != NULL && adv != NULL);
    CHECK(is_port_builtin(dhcp) && is_port_builtin(adv));

    GET(dhcp, reg_conn_notif_fn, pRegConnNotif, DhcpRegisterConnectionStateNotification);
    GET(dhcp, dereg_conn_notif_fn, pDeRegConnNotif, DhcpDeRegisterConnectionStateNotification);
    GET(dhcp, get_notif_status_fn, pGetNotifStatus, DhcpGetNotificationStatus);
    GET(dhcp, enum_classes_fn, pEnumClasses, DhcpEnumClasses);
    GET(dhcp, handle_pnp_fn, pHandlePnP, DhcpHandlePnPEvent);
    GET(dhcp, set_msft_vendor_fn, pSetMsftVendor, DhcpSetMSFTVendorSpecificOptions);
    GET(dhcp, get_serviced_fn, pGetServicedTypo, DhcpGetDhcpServicedConnctions);
    CHECK(pRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, NULL, NULL) == ERROR_INVALID_PARAMETER);
    GET(dhcp, get_serviced_fn, pGetServiced, DhcpGetDhcpServicedConnections);

    GET(adv, reg_create_w_fn, pRegCreateW, RegCreateKeyExW);
    GET(adv, reg_set_w_fn, pRegSetW, RegSetValueExW);
    GET(adv, reg_query_w_fn, pRegQueryW, RegQueryValueExW);
    GET(adv, reg_close_fn, pRegClose, RegCloseKey);
    GET(adv, reg_del_tree_w_fn, pRegDeleteTreeW, RegDeleteTreeW);
    GET(adv, imp_anon_fn, pImpersonateAnonymous, ImpersonateAnonymousToken);
    GET(adv, revert_self_fn, pRevertToSelf, RevertToSelf);

    HANDLE proc_heap = GetProcessHeap();
    CHECK(proc_heap != NULL);
    WCHAR lo_name[] = L"lo0";

    /* -----------------------------------------------------------------------
     * 1. Connection-state notifications: register, real server-owned event
     *    lifetime/teardown, status drain, partial/full deregister, overlap
     *    rejection, unaligned spans, anonymous denial, and ProcessHeap ownership.
     * ----------------------------------------------------------------------- */
    {
        HANDLE ev = NULL;
        LPWSTR ev_name = NULL;

        /* Negative validation checks including overlapping output slots. */
        CHECK(pRegConnNotif(0, &ev, &ev_name) == ERROR_INVALID_PARAMETER);
        CHECK(pRegConnNotif(0x10u, &ev, &ev_name) == ERROR_INVALID_PARAMETER);
        CHECK(pRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, NULL, &ev_name) == ERROR_INVALID_PARAMETER);
        CHECK(pRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, &ev, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, (HANDLE *)(uintptr_t)0x1000u, &ev_name) == ERROR_INVALID_PARAMETER);
        BYTE overlap_reg[16];
        memset(overlap_reg, 0, sizeof(overlap_reg));
        CHECK(pRegConnNotif(
            DHCP_NOTIF_DHCP_ENABLED,
            (HANDLE *)(void *)overlap_reg,
            (LPWSTR *)(void *)(overlap_reg + 4)
        ) == ERROR_INVALID_PARAMETER);
        CHECK(pDeRegConnNotif(0, lo_name) == ERROR_INVALID_PARAMETER);
        CHECK(pDeRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, NULL) == ERROR_INVALID_PARAMETER);

        /* Register with unaligned output slots for bits 0x1 | 0x8. */
        BYTE ev_slab[sizeof(HANDLE) + 2];
        BYTE name_slab[sizeof(LPWSTR) + 2];
        memset(ev_slab, 0xA5, sizeof(ev_slab));
        memset(name_slab, 0x5A, sizeof(name_slab));

        CHECK(pRegConnNotif(
            DHCP_NOTIF_DHCP_ENABLED | DHCP_NOTIF_LEASE_CHANGED,
            (HANDLE *)(void *)(ev_slab + 1),
            (LPWSTR *)(void *)(name_slab + 1)
        ) == ERROR_SUCCESS);
        CHECK(ev_slab[0] == 0xA5 && ev_slab[sizeof(ev_slab) - 1] == 0xA5);
        CHECK(name_slab[0] == 0x5A && name_slab[sizeof(name_slab) - 1] == 0x5A);

        memcpy(&ev, ev_slab + 1, sizeof(ev));
        memcpy(&ev_name, name_slab + 1, sizeof(ev_name));
        CHECK(ev != NULL && ev_name != NULL);
        CHECK(wcsncmp(ev_name, L"Global\\", 7) == 0);
        CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);

        /* Closing client handle while registered keeps server-owned named event alive. */
        CHECK(CloseHandle(ev));
        ev = OpenEventW(SYNCHRONIZE, FALSE, ev_name);
        CHECK(ev != NULL);
        CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);

        /* Non-zero DhcpNotifStatusArray input is rejected. */
        DhcpNotifStatusArray bad_in = { NULL, 1u };
        CHECK(pGetNotifStatus(ev_name, &bad_in) == ERROR_INVALID_PARAMETER);
        DhcpNotifStatusArray bad_in2 = { (DhcpNotifStatus *)(uintptr_t)0x1000u, 0u };
        CHECK(pGetNotifStatus(ev_name, &bad_in2) == ERROR_INVALID_PARAMETER);

        /* Unknown event name rejected. */
        WCHAR unknown_ev[] = L"Global\\no-such-notif-115";
        DhcpNotifStatusArray zero_in = { NULL, 0u };
        CHECK(pGetNotifStatus(unknown_ev, &zero_in) == ERROR_INVALID_PARAMETER);

        /* Standard (non-admin) guest is denied DhcpHandlePnPEvent and event stays unsignaled. */
        DhcpPnpChange pnp = { 0u, FALSE, FALSE, FALSE, FALSE };
        BYTE pnp_slab[sizeof(DhcpPnpChange) + 2];
        memset(pnp_slab, 0x77, sizeof(pnp_slab));
        memcpy(pnp_slab + 1, &pnp, sizeof(pnp));
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, lo_name, (const DhcpPnpChange *)(const void *)(pnp_slab + 1), NULL) == ERROR_ACCESS_DENIED);
        CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);

        /* Anonymous token is denied connection-state notification operations. */
        CHECK(pImpersonateAnonymous(GetCurrentThread()));
        {
            HANDLE anon_ev = NULL;
            LPWSTR anon_name = NULL;
            DhcpNotifStatusArray anon_arr = { NULL, 0u };
            CHECK(pRegConnNotif(DHCP_NOTIF_LEASE_CHANGED, &anon_ev, &anon_name) == ERROR_ACCESS_DENIED);
            CHECK(pGetNotifStatus(ev_name, &anon_arr) == ERROR_ACCESS_DENIED);
            CHECK(pDeRegConnNotif(DHCP_NOTIF_LEASE_CHANGED, ev_name) == ERROR_ACCESS_DENIED);
        }
        CHECK(pRevertToSelf());

        /* Query status with unaligned output struct (2 active entries, 0 queued adapters). */
        BYTE arr_slab[sizeof(DhcpNotifStatusArray) + 2];
        memset(arr_slab, 0xCC, sizeof(arr_slab));
        memset(arr_slab + 1, 0, sizeof(DhcpNotifStatusArray));
        CHECK(pGetNotifStatus(ev_name, (DhcpNotifStatusArray *)(void *)(arr_slab + 1)) == ERROR_SUCCESS);
        CHECK(arr_slab[0] == 0xCC && arr_slab[sizeof(arr_slab) - 1] == 0xCC);

        DhcpNotifStatusArray out_arr;
        memcpy(&out_arr, arr_slab + 1, sizeof(out_arr));
        CHECK(out_arr.dwNumElements == 2u && out_arr.pElements != NULL);
        CHECK(out_arr.pElements[0].wEventType == DHCP_NOTIF_DHCP_ENABLED);
        CHECK(out_arr.pElements[0].dwNumAdapters == 0u && out_arr.pElements[0].ppwszAdapterNames == NULL);
        CHECK(out_arr.pElements[1].wEventType == DHCP_NOTIF_LEASE_CHANGED);
        CHECK(out_arr.pElements[1].dwNumAdapters == 0u && out_arr.pElements[1].ppwszAdapterNames == NULL);
        CHECK(HeapFree(proc_heap, 0, out_arr.pElements));

        /* Partial deregister bit 0x1 leaves bit 0x8 active. */
        CHECK(pDeRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, ev_name) == ERROR_SUCCESS);
        CHECK(pDeRegConnNotif(DHCP_NOTIF_DHCP_ENABLED, ev_name) == ERROR_INVALID_PARAMETER);

        DhcpNotifStatusArray rem = { NULL, 0u };
        CHECK(pGetNotifStatus(ev_name, &rem) == ERROR_SUCCESS);
        CHECK(rem.dwNumElements == 1u && rem.pElements[0].wEventType == DHCP_NOTIF_LEASE_CHANGED);
        CHECK(HeapFree(proc_heap, 0, rem.pElements));

        /* Deregister final bit 0x8 and close client handle -> named event unregisters cleanly. */
        CHECK(pDeRegConnNotif(DHCP_NOTIF_LEASE_CHANGED, ev_name) == ERROR_SUCCESS);
        DhcpNotifStatusArray gone = { NULL, 0u };
        CHECK(pGetNotifStatus(ev_name, &gone) == ERROR_INVALID_PARAMETER);

        CHECK(CloseHandle(ev));
        CHECK(OpenEventW(SYNCHRONIZE, FALSE, ev_name) == NULL);
        CHECK(HeapFree(proc_heap, 0, ev_name));
    }

    /* -----------------------------------------------------------------------
     * 2. DhcpHandlePnPEvent authorization + DhcpEnumClasses round-trip +
     *    real class consumption in DhcpSetMSFTVendorSpecificOptions(QUERY_SIZE).
     * ----------------------------------------------------------------------- */
    {
        DhcpPnpChange pnp_ok = { 0u, FALSE, FALSE, FALSE, TRUE };
        DhcpPnpChange pnp_v1 = { 1u, FALSE, FALSE, FALSE, FALSE };
        WCHAR missing_if[] = L"nonexistent_notify115_if99";
        DhcpParamsArray empty_arr = { 0u, NULL };

        CHECK(pHandlePnP(1u, DHCP_CALLER_TCPUI, lo_name, &pnp_ok, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pHandlePnP(0u, 2u, lo_name, &pnp_ok, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, lo_name, &pnp_ok, (LPVOID)(uintptr_t)0x1u) == ERROR_INVALID_PARAMETER);
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, lo_name, NULL, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, lo_name, &pnp_v1, NULL) == ERROR_NOT_SUPPORTED);
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, missing_if, &pnp_ok, NULL) == ERROR_ACCESS_DENIED);

        DWORD sz = 16u;
        CHECK(pEnumClasses(0u, lo_name, &sz, NULL) == ERROR_INVALID_DATA);
        CHECK(pEnumClasses(1u, lo_name, &sz, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pEnumClasses(0u, NULL, &sz, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pEnumClasses(0u, lo_name, NULL, NULL) == ERROR_INVALID_PARAMETER);
        sz = 0u;
        CHECK(pEnumClasses(0u, missing_if, &sz, NULL) == ERROR_FILE_NOT_FOUND);

        /* Baseline remaining DHCP message size without active DhcpClassId. */
        DWORD rem_no_cls = 0u;
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, &rem_no_cls) == ERROR_SUCCESS);

        const WCHAR if_subkey[] =
            L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\lo0";
        HKEY hk = NULL;
        DWORD disp = 0u;
        CHECK(pRegCreateW(
            HKEY_LOCAL_MACHINE,
            if_subkey,
            0u,
            NULL,
            0u,
            KEY_READ | KEY_WRITE,
            NULL,
            &hk,
            &disp
        ) == ERROR_SUCCESS && hk != NULL);

        const WCHAR cls_name[] = L"GuestClass115";
        CHECK(pRegSetW(
            hk,
            L"DhcpClassId",
            0u,
            REG_SZ,
            (const BYTE *)cls_name,
            (DWORD)sizeof(cls_name)
        ) == ERROR_SUCCESS);

        /* Standard user cannot invoke DhcpHandlePnPEvent; DhcpClassIdBin is not written. */
        CHECK(pHandlePnP(0u, DHCP_CALLER_TCPUI, lo_name, &pnp_ok, NULL) == ERROR_ACCESS_DENIED);
        DWORD bin_ty = 0u;
        BYTE bin_buf[32];
        DWORD bin_len = sizeof(bin_buf);
        CHECK(pRegQueryW(hk, L"DhcpClassIdBin", NULL, &bin_ty, bin_buf, &bin_len) == ERROR_FILE_NOT_FOUND);

        /* Active DhcpClassId is consumed by DhcpSetMSFTVendorSpecificOptions(QUERY_SIZE) as Option 77. */
        DWORD rem_with_cls = 0u;
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, &rem_with_cls) == ERROR_SUCCESS);
        CHECK(rem_with_cls + 2u + 13u == rem_no_cls);

        /* Size probe -> ERROR_MORE_DATA with exact required bytes. */
        sz = 0u;
        CHECK(pEnumClasses(0u, lo_name, &sz, NULL) == ERROR_MORE_DATA);
        CHECK(sz >= (DWORD)(sizeof(DhcpClassInfo) + 16u + sizeof(cls_name) + 2u));

        /* Overlapping Size & ClassInfoArray rejected. */
        BYTE cls_slab[512];
        CHECK((size_t)sz + 2u <= sizeof(cls_slab));
        DWORD *ov_sz = (DWORD *)(void *)(cls_slab + 8);
        *ov_sz = sz;
        CHECK(pEnumClasses(0u, lo_name, ov_sz, cls_slab) == ERROR_INVALID_PARAMETER);

        /* Unaligned caller buffer receives packed DhcpClassInfo + inline data/name. */
        memset(cls_slab, 0xE1, sizeof(cls_slab));
        DWORD in_sz = sz;
        CHECK(pEnumClasses(0u, lo_name, &in_sz, cls_slab + 1) == ERROR_SUCCESS);
        CHECK(in_sz == 1u);
        CHECK(cls_slab[0] == 0xE1 && cls_slab[sz + 1] == 0xE1);

        DhcpClassInfo info;
        memcpy(&info, cls_slab + 1, sizeof(info));
        CHECK(info.Flags == 0u);
        CHECK(info.ClassName != NULL && wcscmp(info.ClassName, L"GuestClass115") == 0);
        CHECK(info.ClassDescr == NULL);
        CHECK(info.ClassData != NULL && info.ClassDataLen == 13u);
        CHECK(memcmp(info.ClassData, "GuestClass115", 13) == 0);

        /* Anonymous caller is denied DhcpEnumClasses. */
        CHECK(pImpersonateAnonymous(GetCurrentThread()));
        {
            DWORD anon_sz = 0u;
            CHECK(pEnumClasses(0u, lo_name, &anon_sz, NULL) == ERROR_ACCESS_DENIED);
        }
        CHECK(pRevertToSelf());

        CHECK(pRegClose(hk) == ERROR_SUCCESS);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, if_subkey);

        /* After removing guest registry class, DhcpEnumClasses reports 0 classes and remaining size restores. */
        sz = 0u;
        CHECK(pEnumClasses(0u, lo_name, &sz, NULL) == ERROR_SUCCESS && sz == 0u);
        DWORD rem_restored = 0u;
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, &rem_restored) == ERROR_SUCCESS);
        CHECK(rem_restored == rem_no_cls);
    }

    /* -----------------------------------------------------------------------
     * 3. DhcpSetMSFTVendorSpecificOptions: negative validation, option 0xdc
     *    rejection, unaligned query remaining size, and guest authorization.
     * ----------------------------------------------------------------------- */
    {
        DhcpParamsArray empty_arr = { 0u, NULL };
        DWORD rem0 = 0u, rem1 = 0u;

        CHECK(pSetMsftVendor(0u, lo_name, NULL, &empty_arr, &rem0) == ERROR_INVALID_PARAMETER);
        CHECK(pSetMsftVendor(4u, lo_name, NULL, &empty_arr, &rem0) == ERROR_INVALID_PARAMETER);
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, NULL, NULL, &empty_arr, &rem0) == ERROR_INVALID_PARAMETER);
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_SET, lo_name, NULL, &empty_arr, NULL) == ERROR_INVALID_PARAMETER);

        /* Bad ClassId (Flags != 0) rejected. */
        BYTE cid_bytes[4] = { 'M', 'S', 'F', 'T' };
        DhcpClassId bad_cid = { 1u, cid_bytes, 4u };
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, &bad_cid, &empty_arr, &rem0) == ERROR_INVALID_PARAMETER);

        /* Unaligned RemainingSize query succeeds for authenticated standard user. */
        BYTE rem_slab[sizeof(DWORD) + 2];
        memset(rem_slab, 0x3C, sizeof(rem_slab));
        CHECK(pSetMsftVendor(
            DHCP_MSFT_FLAG_QUERY_SIZE,
            lo_name,
            NULL,
            &empty_arr,
            (DWORD *)(void *)(rem_slab + 1)
        ) == ERROR_SUCCESS);
        CHECK(rem_slab[0] == 0x3C && rem_slab[sizeof(rem_slab) - 1] == 0x3C);
        memcpy(&rem0, rem_slab + 1, sizeof(rem0));
        CHECK(rem0 > 0u && rem0 < 4096u);

        /* Option 0xdc (220) -> ERROR_NOT_SUPPORTED; option 0 / 255 -> ERROR_INVALID_PARAMETER. */
        BYTE p220_data[4] = { 1u, 2u, 3u, 4u };
        DhcpParams p220 = { 0u, DHCP_MSFT_FORBIDDEN_OPT, TRUE, p220_data, 4u };
        DhcpParamsArray arr220 = { 1u, &p220 };
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_SET, lo_name, NULL, &arr220, NULL) == ERROR_NOT_SUPPORTED);
        p220.OptionId = 0u;
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_SET, lo_name, NULL, &arr220, NULL) == ERROR_INVALID_PARAMETER);
        p220.OptionId = 255u;
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_SET, lo_name, NULL, &arr220, NULL) == ERROR_INVALID_PARAMETER);

        /* Standard (non-admin) guest is denied SET and DELETE without mutating remaining size. */
        BYTE payload[20];
        memset(payload, 0x55, sizeof(payload));
        DhcpParams p_ok = { 0u, 11u, TRUE, payload, (DWORD)sizeof(payload) };
        DhcpParamsArray arr_ok = { 1u, &p_ok };
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_SET, lo_name, NULL, &arr_ok, NULL) == ERROR_ACCESS_DENIED);
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_DELETE, lo_name, NULL, &arr_ok, NULL) == ERROR_ACCESS_DENIED);
        CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, &rem1) == ERROR_SUCCESS);
        CHECK(rem1 == rem0);

        /* Anonymous caller is denied even read-only QUERY_SIZE. */
        CHECK(pImpersonateAnonymous(GetCurrentThread()));
        {
            DWORD anon_rem = 0u;
            CHECK(pSetMsftVendor(DHCP_MSFT_FLAG_QUERY_SIZE, lo_name, NULL, &empty_arr, &anon_rem) == ERROR_ACCESS_DENIED);
        }
        CHECK(pRevertToSelf());
    }

    /* -----------------------------------------------------------------------
     * 4. DhcpGetDhcpServicedConnctions & DhcpGetDhcpServicedConnections:
     *    validation, overlap rejection, unaligned outputs, genuine adapter
     *    verification, anonymous denial, and guest EnableDHCP = 0 filtering.
     * ----------------------------------------------------------------------- */
    {
        LPWSTR *names = NULL;
        DWORD count = 0u;

        CHECK(pGetServicedTypo(1u, &names, &count) == ERROR_INVALID_PARAMETER);
        CHECK(pGetServicedTypo(0u, NULL, &count) == ERROR_INVALID_PARAMETER);
        CHECK(pGetServicedTypo(0u, &names, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pGetServicedTypo(0u, (LPWSTR **)(uintptr_t)0x1000u, &count) == ERROR_INVALID_PARAMETER);
        BYTE ov_serv[16];
        memset(ov_serv, 0, sizeof(ov_serv));
        CHECK(pGetServicedTypo(
            0u,
            (LPWSTR **)(void *)ov_serv,
            (DWORD *)(void *)(ov_serv + 4)
        ) == ERROR_INVALID_PARAMETER);

        CHECK(pImpersonateAnonymous(GetCurrentThread()));
        {
            LPWSTR *anon_names = NULL;
            DWORD anon_cnt = 0u;
            CHECK(pGetServicedTypo(0u, &anon_names, &anon_cnt) == ERROR_ACCESS_DENIED);
        }
        CHECK(pRevertToSelf());

        BYTE ptr_slab[sizeof(LPWSTR *) + 2];
        BYTE cnt_slab[sizeof(DWORD) + 2];
        memset(ptr_slab, 0x91, sizeof(ptr_slab));
        memset(cnt_slab, 0x29, sizeof(cnt_slab));

        CHECK(pGetServicedTypo(
            0u,
            (LPWSTR **)(void *)(ptr_slab + 1),
            (DWORD *)(void *)(cnt_slab + 1)
        ) == ERROR_SUCCESS);
        CHECK(ptr_slab[0] == 0x91 && ptr_slab[sizeof(ptr_slab) - 1] == 0x91);
        CHECK(cnt_slab[0] == 0x29 && cnt_slab[sizeof(cnt_slab) - 1] == 0x29);

        memcpy(&names, ptr_slab + 1, sizeof(names));
        memcpy(&count, cnt_slab + 1, sizeof(count));
        CHECK(names != NULL);

        WCHAR first_guid[128];
        first_guid[0] = 0;
        for (DWORD i = 0u; i < count; ++i) {
            CHECK(names[i] != NULL && names[i][0] == L'{');
            if (i == 0u && wcslen(names[i]) < 127u) {
                wcscpy(first_guid, names[i]);
            }
            /* Each returned adapter resolves cleanly in DhcpEnumClasses. */
            DWORD csz = 0u;
            DWORD erc = pEnumClasses(0u, names[i], &csz, NULL);
            CHECK(erc == ERROR_SUCCESS || erc == ERROR_MORE_DATA);
            CHECK(HeapFree(proc_heap, 0, names[i]));
        }
        CHECK(HeapFree(proc_heap, 0, names));

        /* Win10 spelling returns matching count; guest EnableDHCP=0 excludes first adapter. */
        LPWSTR *names2 = NULL;
        DWORD count2 = 0u;
        CHECK(pGetServiced(0u, &names2, &count2) == ERROR_SUCCESS && names2 != NULL);
        CHECK(count2 == count);
        for (DWORD i = 0u; i < count2; ++i) {
            CHECK(HeapFree(proc_heap, 0, names2[i]));
        }
        CHECK(HeapFree(proc_heap, 0, names2));

        if (count > 0u && first_guid[0] != 0) {
            WCHAR disable_subkey[256];
            swprintf(
                disable_subkey,
                256,
                L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\%ls",
                first_guid
            );
            disable_subkey[255] = 0;
            HKEY hk = NULL;
            DWORD disp = 0u;
            CHECK(pRegCreateW(
                HKEY_LOCAL_MACHINE,
                disable_subkey,
                0u,
                NULL,
                0u,
                KEY_READ | KEY_WRITE,
                NULL,
                &hk,
                &disp
            ) == ERROR_SUCCESS && hk != NULL);
            DWORD zero = 0u;
            CHECK(pRegSetW(hk, L"EnableDHCP", 0u, REG_DWORD, (const BYTE *)&zero, sizeof(zero)) == ERROR_SUCCESS);
            CHECK(pRegClose(hk) == ERROR_SUCCESS);

            LPWSTR *names3 = NULL;
            DWORD count3 = 0u;
            CHECK(pGetServicedTypo(0u, &names3, &count3) == ERROR_SUCCESS && names3 != NULL);
            CHECK(count3 == count - 1u);
            for (DWORD i = 0u; i < count3; ++i) {
                CHECK(HeapFree(proc_heap, 0, names3[i]));
            }
            CHECK(HeapFree(proc_heap, 0, names3));

            pRegDeleteTreeW(HKEY_LOCAL_MACHINE, disable_subkey);
        }
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dhcp));

    puts("PASS zero_notify115");
    return 0;
}
