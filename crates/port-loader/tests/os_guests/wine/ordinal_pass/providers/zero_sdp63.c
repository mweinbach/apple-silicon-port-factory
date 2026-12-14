// Dynamic Win64 guest test for bluetoothapis.dll SDP service discovery,
// installed/local service registry, PnP/service-group, device record, and SCM
// exports (sdp63):
//   BluetoothFindFirstService, BluetoothFindFirstServiceEx,
//   BluetoothFindNextService, BluetoothFindServiceClose,
//   BluetoothEnumerateInstalledServices, BluetoothEnumerateInstalledServicesEx,
//   BluetoothEnumerateLocalServices, BluetoothGetLocalServiceInfo,
//   BluetoothSetLocalServiceInfo, BluetoothSetServiceState,
//   BluetoothSetServiceStateEx, BthpSetServiceState, BthpSetServiceStateEx,
//   BluetoothUpdateDeviceRecord, BthpFindPnpInfo, BthpIsTopOfServiceGroup,
//   BthpIsBluetoothServiceRunning, FindNextOpenVCOMPort,
//   InstallIncomingComPort, BthpCleanupDeviceLocalServices,
//   BthpCleanupDeviceRemoteServices
//
// Exercises odd-aligned guest buffers with sentinel guards, [RW | NOACCESS]
// and PAGE_READONLY memory boundary enforcement, live SDP record parsing and
// bt53 cursor interop, guest HKLM BTHPORT registry records, and guest SCM
// service state transitions (all cleaned up before exit).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_MORE_DATA
#define ERROR_MORE_DATA 234u
#endif
#ifndef ERROR_NO_MORE_ITEMS
#define ERROR_NO_MORE_ITEMS 259u
#endif
#ifndef ERROR_SERVICE_DISABLED
#define ERROR_SERVICE_DISABLED 1058u
#endif
#ifndef ERROR_SERVICE_DOES_NOT_EXIST
#define ERROR_SERVICE_DOES_NOT_EXIST 1060u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_REVISION_MISMATCH
#define ERROR_REVISION_MISMATCH 1306u
#endif

#define BT_SEARCH_PARAMS_SIZE   0x20u
#define BT_SVC_INFO_SIZE        0x5C8u
#define BT_DEV_INFO_SIZE        0x230u
#define BT_LOCAL_SVC_INFO_SIZE  0x410u
#define BT_LOCAL_SVC_ENTRY_SIZE 0x14u
#define BT_INST_SVC_EX_SIZE     0x214u
#define BT_PNP_INFO_SIZE        0x1Cu

#define BT_SVC_DISABLE 0u
#define BT_SVC_ENABLE  1u

typedef struct _LOCAL_BT_SEARCH_PARAMS {
    DWORD       dwSize;
    DWORD       pad0;
    const void *pbdi;
    HANDLE      hRadio;
    BOOL        fIssueInquiry;
    DWORD       pad1;
} LOCAL_BT_SEARCH_PARAMS;
_Static_assert(sizeof(LOCAL_BT_SEARCH_PARAMS) == BT_SEARCH_PARAMS_SIZE, "search params size");

typedef struct _LOCAL_BT_LOCAL_SVC_INFO {
    BOOL   Enabled;
    DWORD  pad0;
    UINT64 btAddr;
    WCHAR  szName[256];
    WCHAR  szDeviceString[256];
} LOCAL_BT_LOCAL_SVC_INFO;
_Static_assert(sizeof(LOCAL_BT_LOCAL_SVC_INFO) == BT_LOCAL_SVC_INFO_SIZE, "local svc info size");

typedef struct _LOCAL_BT_LOCAL_SVC_ENTRY {
    BYTE  guidService[16];
    DWORD ulInstanceCount;
} LOCAL_BT_LOCAL_SVC_ENTRY;
_Static_assert(sizeof(LOCAL_BT_LOCAL_SVC_ENTRY) == BT_LOCAL_SVC_ENTRY_SIZE, "local svc entry size");

typedef struct _LOCAL_BT_INST_SVC_EX {
    BYTE  guidService[16];
    DWORD ulRecordHandle;
    WCHAR szServiceName[256];
} LOCAL_BT_INST_SVC_EX;
_Static_assert(sizeof(LOCAL_BT_INST_SVC_EX) == BT_INST_SVC_EX_SIZE, "inst svc ex size");

typedef struct _LOCAL_BTHP_PNP_INFO {
    USHORT vendorId;
    USHORT productId;
    USHORT vendorIdSource;
    USHORT reserved[9];
    DWORD  dwValidFlags;
} LOCAL_BTHP_PNP_INFO;
_Static_assert(sizeof(LOCAL_BTHP_PNP_INFO) == BT_PNP_INFO_SIZE, "pnp info size");

typedef HANDLE (WINAPI *fn_BluetoothFindFirstService)(const void *, void *);
typedef HANDLE (WINAPI *fn_BluetoothFindFirstServiceEx)(const void *, void *, DWORD);
typedef BOOL (WINAPI *fn_BluetoothFindNextService)(HANDLE, void *);
typedef BOOL (WINAPI *fn_BluetoothFindServiceClose)(HANDLE);

typedef DWORD (WINAPI *fn_BluetoothEnumerateInstalledServices)(HANDLE, const void *, DWORD *, BYTE *);
typedef DWORD (WINAPI *fn_BluetoothEnumerateInstalledServicesEx)(HANDLE, const void *, DWORD *, void *);
typedef DWORD (WINAPI *fn_BluetoothEnumerateLocalServices)(HANDLE, DWORD *, void *);
typedef DWORD (WINAPI *fn_BluetoothGetLocalServiceInfo)(HANDLE, const BYTE *, DWORD, void *);
typedef DWORD (WINAPI *fn_BluetoothSetLocalServiceInfo)(HANDLE, const BYTE *, DWORD, const void *);

typedef DWORD (WINAPI *fn_BluetoothSetServiceState)(HANDLE, const void *, const BYTE *, DWORD);
typedef DWORD (WINAPI *fn_BluetoothSetServiceStateEx)(HANDLE, const void *, DWORD, DWORD, const void *);
typedef DWORD (WINAPI *fn_BthpSetServiceState)(
    HANDLE, const void *, DWORD, const BYTE *, DWORD, const void *, BYTE, BYTE, BYTE);
typedef DWORD (WINAPI *fn_BthpSetServiceStateEx)(
    HANDLE, const void *, DWORD, const BYTE *, DWORD, const void *, BYTE, BYTE, BYTE, BYTE);
typedef DWORD (WINAPI *fn_BluetoothUpdateDeviceRecord)(const void *);

typedef void (WINAPI *fn_BthpFindPnpInfo)(HANDLE, const void *, void *, BOOL);
typedef BYTE (WINAPI *fn_BthpIsTopOfServiceGroup)(HANDLE, const void *, const BYTE *);
typedef BOOL (WINAPI *fn_BthpIsBluetoothServiceRunning)(void);
typedef DWORD (WINAPI *fn_FindNextOpenVCOMPort)(DWORD *);
typedef DWORD (WINAPI *fn_InstallIncomingComPort)(const void *, DWORD);
typedef void (WINAPI *fn_BthpCleanupDeviceLocalServices)(const void *);
typedef void (WINAPI *fn_BthpCleanupDeviceRemoteServices)(const void *);

typedef HANDLE (WINAPI *fn_BluetoothFindFirstClassId)(const void *, BYTE *);
typedef BOOL (WINAPI *fn_BluetoothFindClassIdClose)(HANDLE);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

#define Z_SC_MANAGER_ALL_ACCESS     0x000F003Fu
#define Z_SERVICE_ALL_ACCESS        0x000F01FFu
#define Z_SERVICE_WIN32_SHARE_PROC  0x00000020u
#define Z_SERVICE_DEMAND_START      0x00000003u
#define Z_SERVICE_ERROR_NORMAL      0x00000001u
#define Z_SERVICE_STOP_PENDING      0x00000003u
#define Z_SERVICE_RUNNING           0x00000004u

typedef struct _LOCAL_SERVICE_STATUS {
    DWORD dwServiceType;
    DWORD dwCurrentState;
    DWORD dwControlsAccepted;
    DWORD dwWin32ExitCode;
    DWORD dwServiceSpecificExitCode;
    DWORD dwCheckPoint;
    DWORD dwWaitHint;
} LOCAL_SERVICE_STATUS;
_Static_assert(sizeof(LOCAL_SERVICE_STATUS) == 28u, "service status size");

typedef void (WINAPI *fn_ServiceCtrlHandler)(DWORD);
typedef HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *fn_CreateServiceW)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD, LPCWSTR, LPCWSTR, DWORD *, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *fn_DeleteService)(HANDLE);
typedef BOOL (WINAPI *fn_CloseServiceHandle)(HANDLE);
typedef HANDLE (WINAPI *fn_RegisterServiceCtrlHandlerW)(LPCWSTR, fn_ServiceCtrlHandler);
typedef BOOL (WINAPI *fn_SetServiceStatus)(HANDLE, const LOCAL_SERVICE_STATUS *);

static void WINAPI guest_bthserv_ctrl_handler(DWORD ctrl) {
    (void)ctrl;
}

static int all_byte(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) return 0;
    }
    return 1;
}

static void make_base_uuid(BYTE out[16], DWORD short_id) {
    static const BYTE bt_base[16] = {
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
        0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB
    };
    memcpy(out, bt_base, 16);
    out[0] = (BYTE)(short_id & 0xFFu);
    out[1] = (BYTE)((short_id >> 8) & 0xFFu);
    out[2] = (BYTE)((short_id >> 16) & 0xFFu);
    out[3] = (BYTE)((short_id >> 24) & 0xFFu);
}

static void write_u32_le(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static void write_u64_le(BYTE *p, UINT64 v) {
    memcpy(p, &v, sizeof(v));
}

static DWORD read_u32_le(const BYTE *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void init_dev_info(BYTE *dev, UINT64 addr, const WCHAR *name) {
    memset(dev, 0, BT_DEV_INFO_SIZE);
    write_u32_le(dev + 0x00, BT_DEV_INFO_SIZE);
    write_u64_le(dev + 0x08, addr);
    write_u32_le(dev + 0x10, 0x00000540u);
    if (name != NULL) {
        size_t n = wcslen(name);
        if (n >= 248) n = 247;
        memcpy(dev + 0x40, name, (n + 1) * sizeof(WCHAR));
    }
}

typedef struct _BUF {
    BYTE   data[1024];
    size_t len;
} BUF;

static void buf_push(BUF *b, const BYTE *src, size_t n) {
    memcpy(b->data + b->len, src, n);
    b->len += n;
}

static void buf_push_attr(BUF *b, USHORT id, const BYTE *val, size_t n) {
    BYTE hdr[3] = { 0x09u, (BYTE)(id >> 8), (BYTE)(id & 0xFFu) };
    buf_push(b, hdr, 3);
    buf_push(b, val, n);
}

static void buf_push_str_attr(BUF *b, USHORT id, BYTE tag, const char *s) {
    size_t n = strlen(s);
    BYTE hdr[5] = { 0x09u, (BYTE)(id >> 8), (BYTE)(id & 0xFFu), tag, (BYTE)n };
    buf_push(b, hdr, 5);
    buf_push(b, (const BYTE *)s, n);
}

static void wrap_seq(BUF *dst, const BUF *inner) {
    if (inner->len <= 0xFFu) {
        BYTE h[2] = { 0x35u, (BYTE)inner->len };
        buf_push(dst, h, 2);
    } else {
        BYTE h[3] = { 0x36u, (BYTE)(inner->len >> 8), (BYTE)(inner->len & 0xFFu) };
        buf_push(dst, h, 3);
    }
    buf_push(dst, inner->data, inner->len);
}

static void build_test_sdp_blob(BUF *out) {
    out->len = 0;

    /* Record 1: SerialPort (0x1101) with attributes 0x0000..0x000C, 0x0100..0x0102, 0x0300. */
    BUF r1;
    r1.len = 0;
    {
        static const BYTE a0[] = { 0x0A, 0x00, 0x01, 0x00, 0x11 };
        static const BYTE a1[] = { 0x35, 0x03, 0x19, 0x11, 0x01 };
        static const BYTE a2[] = { 0x0A, 0x00, 0x00, 0x00, 0x07 };
        static const BYTE a3[] = { 0x19, 0x11, 0x01 };
        static const BYTE a4[] = {
            0x35, 0x0C, 0x35, 0x03, 0x19, 0x01, 0x00,
            0x35, 0x05, 0x19, 0x00, 0x03, 0x08, 0x04
        };
        static const BYTE a5[] = { 0x35, 0x03, 0x19, 0x10, 0x02 };
        static const BYTE a6[] = { 0x35, 0x09, 0x09, 'e', 'n', 0x09, 0x00, 0x6A, 0x09, 0x01, 0x00 };
        static const BYTE a7[] = { 0x0A, 0x00, 0x00, 0x00, 0x3C };
        static const BYTE a8[] = { 0x08, 0xFF };
        static const BYTE a9[] = { 0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x01, 0x09, 0x01, 0x02 };
        static const BYTE a300[] = { 0x08, 0x42 };
        buf_push_attr(&r1, 0x0000u, a0, sizeof(a0));
        buf_push_attr(&r1, 0x0001u, a1, sizeof(a1));
        buf_push_attr(&r1, 0x0002u, a2, sizeof(a2));
        buf_push_attr(&r1, 0x0003u, a3, sizeof(a3));
        buf_push_attr(&r1, 0x0004u, a4, sizeof(a4));
        buf_push_attr(&r1, 0x0005u, a5, sizeof(a5));
        buf_push_attr(&r1, 0x0006u, a6, sizeof(a6));
        buf_push_attr(&r1, 0x0007u, a7, sizeof(a7));
        buf_push_attr(&r1, 0x0008u, a8, sizeof(a8));
        buf_push_attr(&r1, 0x0009u, a9, sizeof(a9));
        buf_push_str_attr(&r1, 0x000Au, 0x45u, "https://doc.example");
        buf_push_str_attr(&r1, 0x000Bu, 0x45u, "https://cli.example");
        buf_push_str_attr(&r1, 0x000Cu, 0x45u, "https://ico.example");
        buf_push_str_attr(&r1, 0x0100u, 0x25u, "Serial Console");
        buf_push_str_attr(&r1, 0x0101u, 0x25u, "RFCOMM Port");
        buf_push_str_attr(&r1, 0x0102u, 0x25u, "PortFactory");
        buf_push_attr(&r1, 0x0300u, a300, sizeof(a300));
    }

    /* Record 2: PnP Information (0x1200). */
    BUF r2;
    r2.len = 0;
    {
        static const BYTE a0[] = { 0x0A, 0x00, 0x01, 0x00, 0x22 };
        static const BYTE a1[] = { 0x35, 0x03, 0x19, 0x12, 0x00 };
        static const BYTE vid[] = { 0x09, 0x04, 0x5E };
        static const BYTE pid[] = { 0x09, 0x0B, 0x13 };
        static const BYTE pri[] = { 0x28, 0x01 };
        static const BYTE src[] = { 0x09, 0x00, 0x02 };
        buf_push_attr(&r2, 0x0000u, a0, sizeof(a0));
        buf_push_attr(&r2, 0x0001u, a1, sizeof(a1));
        buf_push_attr(&r2, 0x0201u, vid, sizeof(vid));
        buf_push_attr(&r2, 0x0202u, pid, sizeof(pid));
        buf_push_attr(&r2, 0x0204u, pri, sizeof(pri));
        buf_push_attr(&r2, 0x0205u, src, sizeof(src));
        buf_push_str_attr(&r2, 0x0100u, 0x25u, "Device ID");
    }

    /* Record 3: HID (0x1124). */
    BUF r3;
    r3.len = 0;
    {
        static const BYTE a0[] = { 0x0A, 0x00, 0x01, 0x00, 0x33 };
        static const BYTE a1[] = { 0x35, 0x03, 0x19, 0x11, 0x24 };
        buf_push_attr(&r3, 0x0000u, a0, sizeof(a0));
        buf_push_attr(&r3, 0x0001u, a1, sizeof(a1));
        buf_push_str_attr(&r3, 0x0100u, 0x25u, "HID Keyboard");
    }

    BUF inner;
    inner.len = 0;
    wrap_seq(&inner, &r1);
    wrap_seq(&inner, &r2);
    wrap_seq(&inner, &r3);
    wrap_seq(out, &inner);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE bt = LoadLibraryW(L"bluetoothapis.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && bt != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(bt));

    GET(bt, fn_BluetoothFindFirstService, BluetoothFindFirstService);
    GET(bt, fn_BluetoothFindFirstServiceEx, BluetoothFindFirstServiceEx);
    GET(bt, fn_BluetoothFindNextService, BluetoothFindNextService);
    GET(bt, fn_BluetoothFindServiceClose, BluetoothFindServiceClose);
    GET(bt, fn_BluetoothEnumerateInstalledServices, BluetoothEnumerateInstalledServices);
    GET(bt, fn_BluetoothEnumerateInstalledServicesEx, BluetoothEnumerateInstalledServicesEx);
    GET(bt, fn_BluetoothEnumerateLocalServices, BluetoothEnumerateLocalServices);
    GET(bt, fn_BluetoothGetLocalServiceInfo, BluetoothGetLocalServiceInfo);
    GET(bt, fn_BluetoothSetLocalServiceInfo, BluetoothSetLocalServiceInfo);
    GET(bt, fn_BluetoothSetServiceState, BluetoothSetServiceState);
    GET(bt, fn_BluetoothSetServiceStateEx, BluetoothSetServiceStateEx);
    GET(bt, fn_BthpSetServiceState, BthpSetServiceState);
    GET(bt, fn_BthpSetServiceStateEx, BthpSetServiceStateEx);
    GET(bt, fn_BluetoothUpdateDeviceRecord, BluetoothUpdateDeviceRecord);
    GET(bt, fn_BthpFindPnpInfo, BthpFindPnpInfo);
    GET(bt, fn_BthpIsTopOfServiceGroup, BthpIsTopOfServiceGroup);
    GET(bt, fn_BthpIsBluetoothServiceRunning, BthpIsBluetoothServiceRunning);
    GET(bt, fn_FindNextOpenVCOMPort, FindNextOpenVCOMPort);
    GET(bt, fn_InstallIncomingComPort, InstallIncomingComPort);
    GET(bt, fn_BthpCleanupDeviceLocalServices, BthpCleanupDeviceLocalServices);
    GET(bt, fn_BthpCleanupDeviceRemoteServices, BthpCleanupDeviceRemoteServices);

    GET(bt, fn_BluetoothFindFirstClassId, BluetoothFindFirstClassId);
    GET(bt, fn_BluetoothFindClassIdClose, BluetoothFindClassIdClose);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_CreateServiceW, CreateServiceW);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);
    GET(adv, fn_RegisterServiceCtrlHandlerW, RegisterServiceCtrlHandlerW);
    GET(adv, fn_SetServiceStatus, SetServiceStatus);

    static const UINT64 TEST_ADDR = 0x001122334463ULL;
    static const WCHAR DEV_KEY[] =
        L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices\\001122334463";
    static const WCHAR SG_KEY[] =
        L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\ServiceGroups";
    static const WCHAR UNSUP_KEY[] =
        L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Unsupported";
    static const WCHAR SPP_LOCAL_KEY[] =
        L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\LocalServices\\{00001101-0000-1000-8000-00805f9b34fb}";
    static const WCHAR HID_LOCAL_KEY[] =
        L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\LocalServices\\{00001124-0000-1000-8000-00805f9b34fb}";

    BYTE spp_guid[16], hid_guid[16], other_guid[16];
    make_base_uuid(spp_guid, 0x1101u);
    make_base_uuid(hid_guid, 0x1124u);
    make_base_uuid(other_guid, 0x110Au);

    /* Populate guest device SDP CachedServices blob. */
    BUF sdp_blob;
    build_test_sdp_blob(&sdp_blob);
    CHECK(sdp_blob.len > 256u);

    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, DEV_KEY);
    HKEY hk_dev = NULL;
    CHECK(pRegCreateKeyExW(
              HKEY_LOCAL_MACHINE, DEV_KEY, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk_dev, NULL) ==
          ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
              hk_dev, L"CachedServices", 0, REG_BINARY, sdp_blob.data, (DWORD)sdp_blob.len) ==
          ERROR_SUCCESS);
    CHECK(pRegCloseKey(hk_dev) == ERROR_SUCCESS);

    /* Odd-aligned BLUETOOTH_DEVICE_INFO and search/service buffers with sentinels. */
    BYTE dev_raw[BT_DEV_INFO_SIZE + 4];
    memset(dev_raw, 0xA5, sizeof(dev_raw));
    BYTE *dev = dev_raw + 1;
    init_dev_info(dev, TEST_ADDR, L"GuestBT63");

    /* 1. BluetoothFindFirstService[Ex] / Next / Close + guard-page / readonly + bt53 interop. */
    {
        BYTE sp_raw[BT_SEARCH_PARAMS_SIZE + 4];
        memset(sp_raw, 0x5A, sizeof(sp_raw));
        LOCAL_BT_SEARCH_PARAMS sp_val;
        memset(&sp_val, 0, sizeof(sp_val));
        sp_val.dwSize = BT_SEARCH_PARAMS_SIZE;
        sp_val.pbdi = dev;
        sp_val.hRadio = NULL;
        memcpy(sp_raw + 1, &sp_val, sizeof(sp_val));

        BYTE svc_raw[BT_SVC_INFO_SIZE + 4];
        memset(svc_raw, 0xA5, sizeof(svc_raw));
        BYTE *svc = svc_raw + 1;
        memset(svc, 0, BT_SVC_INFO_SIZE);
        write_u32_le(svc, BT_SVC_INFO_SIZE);

        /* Validation errors: invalid flags, inquiry-only flag, bad dwSize, non-NULL hRadio. */
        CHECK(pBluetoothFindFirstServiceEx(sp_raw + 1, svc, 4u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(pBluetoothFindFirstServiceEx(sp_raw + 1, svc, 1u) == NULL);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);

        write_u32_le(svc, 0x10u);
        CHECK(pBluetoothFindFirstService(sp_raw + 1, svc) == NULL);
        CHECK(GetLastError() == ERROR_REVISION_MISMATCH);
        write_u32_le(svc, BT_SVC_INFO_SIZE);

        sp_val.hRadio = (HANDLE)(uintptr_t)0x1234;
        memcpy(sp_raw + 1, &sp_val, sizeof(sp_val));
        CHECK(pBluetoothFindFirstService(sp_raw + 1, svc) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        sp_val.hRadio = NULL;
        memcpy(sp_raw + 1, &sp_val, sizeof(sp_val));

        /* Guard-page [RW | NOACCESS] and PAGE_READONLY rejection on output buffer. */
        SYSTEM_INFO si;
        GetSystemInfo(&si);
        SIZE_T pg = si.dwAllocationGranularity;
        BYTE *pair = (BYTE *)VirtualAlloc(NULL, pg * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pair != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(pair + pg, pg, PAGE_NOACCESS, &old_prot));
        BYTE *short_out = pair + pg - (BT_SVC_INFO_SIZE - 1u);
        memset(short_out + 4, 0x5Au, BT_SVC_INFO_SIZE - 5u);
        write_u32_le(short_out, BT_SVC_INFO_SIZE);
        CHECK(pBluetoothFindFirstService(sp_raw + 1, short_out) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(all_byte(short_out + 4, BT_SVC_INFO_SIZE - 5u, 0x5Au));

        write_u32_le(pair, BT_SVC_INFO_SIZE);
        CHECK(VirtualProtect(pair, pg, PAGE_READONLY, &old_prot));
        CHECK(pBluetoothFindFirstService(sp_raw + 1, pair) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(VirtualFree(pair, 0, MEM_RELEASE));

        /* Live enumeration across all 3 records. */
        HANDLE h = pBluetoothFindFirstService(sp_raw + 1, svc);
        CHECK(h != NULL);
        CHECK(svc_raw[0] == 0xA5u && svc_raw[BT_SVC_INFO_SIZE + 1] == 0xA5u);
        CHECK(read_u32_le(svc + 0x00) == BT_SVC_INFO_SIZE);
        CHECK(read_u32_le(svc + 0x14) == 0xF0001FFFu);
        CHECK(read_u32_le(svc + 0x18) == 0x00010011u);
        CHECK(read_u32_le(svc + 0x28) == 7u);
        CHECK(memcmp(svc + 0x2C, spp_guid, 16) == 0);
        CHECK(read_u32_le(svc + 0x6C) == 0x3Cu);
        CHECK(read_u32_le(svc + 0x70) == 0xFFu);

        WCHAR wbuf[32];
        memcpy(wbuf, svc + 0x0B4, sizeof(wbuf));
        CHECK(wcscmp(wbuf, L"Serial Console") == 0);
        memcpy(wbuf, svc + 0x2A4, sizeof(wbuf));
        CHECK(wcscmp(wbuf, L"RFCOMM Port") == 0);
        memcpy(wbuf, svc + 0x434, sizeof(wbuf));
        CHECK(wcscmp(wbuf, L"PortFactory") == 0);

        /* Cross-check bt53 BluetoothFindFirstClassId directly on the returned service info. */
        BYTE cid[16];
        memset(cid, 0, sizeof(cid));
        HANDLE h_cls = pBluetoothFindFirstClassId(svc, cid);
        CHECK(h_cls != NULL);
        CHECK(memcmp(cid, spp_guid, 16) == 0);
        CHECK(pBluetoothFindClassIdClose(h_cls) == TRUE);

        /* Record 2 (PnP Info) and Record 3 (HID). */
        CHECK(pBluetoothFindNextService(h, svc) == TRUE);
        CHECK(read_u32_le(svc + 0x18) == 0x00010022u);
        CHECK(pBluetoothFindNextService(h, svc) == TRUE);
        CHECK(read_u32_le(svc + 0x18) == 0x00010033u);
        CHECK(pBluetoothFindNextService(h, svc) == FALSE);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
        CHECK(pBluetoothFindServiceClose(h) == TRUE);
        CHECK(pBluetoothFindServiceClose(h) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    }

    /* 2. BthpFindPnpInfo (odd-aligned output + sentinel verification). */
    {
        BYTE pnp_raw[BT_PNP_INFO_SIZE + 4];
        memset(pnp_raw, 0xA5, sizeof(pnp_raw));
        memset(pnp_raw + 1, 0, BT_PNP_INFO_SIZE);
        pBthpFindPnpInfo(NULL, dev, pnp_raw + 1, TRUE);
        CHECK(pnp_raw[0] == 0xA5u && pnp_raw[BT_PNP_INFO_SIZE + 1] == 0xA5u);
        LOCAL_BTHP_PNP_INFO pnp;
        memcpy(&pnp, pnp_raw + 1, sizeof(pnp));
        CHECK(pnp.dwValidFlags == 0x0Fu);
        CHECK(pnp.vendorId == 0x045Eu);
        CHECK(pnp.productId == 0x0B13u);
        CHECK(pnp.vendorIdSource == 2u);
    }

    /* 3. BthpIsTopOfServiceGroup + SetServiceState[Ex] + EnumerateInstalledServices[Ex] + Cleanup. */
    {
        HKEY hk_sg = NULL;
        CHECK(pRegCreateKeyExW(
                  HKEY_LOCAL_MACHINE, SG_KEY, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk_sg, NULL) ==
              ERROR_SUCCESS);
        static const WCHAR multi_group[] =
            L"{00001101-0000-1000-8000-00805f9b34fb}\0"
            L"{00001124-0000-1000-8000-00805f9b34fb}\0";
        CHECK(pRegSetValueExW(
                  hk_sg, L"ZeroSdp63Group", 0, REG_MULTI_SZ,
                  (const BYTE *)multi_group, (DWORD)sizeof(multi_group)) == ERROR_SUCCESS);

        CHECK(pBthpIsTopOfServiceGroup(NULL, dev, spp_guid) == 1u);
        CHECK(pBthpIsTopOfServiceGroup(NULL, dev, hid_guid) == 0u);
        CHECK(pBthpIsTopOfServiceGroup(NULL, dev, other_guid) == 1u);

        /* bCheckServiceGroup=1 blocks subordinate HID with ERROR_SERVICE_DISABLED. */
        CHECK(pBthpSetServiceState(NULL, dev, 0u, hid_guid, BT_SVC_ENABLE, NULL, 1u, 0u, 1u) ==
              ERROR_SERVICE_DISABLED);

        /* bCheckRestriction=1 blocks GUID marked in BTHPORT\Parameters\Unsupported. */
        HKEY hk_unsup = NULL;
        CHECK(pRegCreateKeyExW(
                  HKEY_LOCAL_MACHINE, UNSUP_KEY, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk_unsup, NULL) ==
              ERROR_SUCCESS);
        DWORD one = 1u;
        static const WCHAR spp_str[] = L"{00001101-0000-1000-8000-00805f9b34fb}";
        CHECK(pRegSetValueExW(
                  hk_unsup, spp_str, 0, REG_DWORD, (const BYTE *)&one, sizeof(one)) == ERROR_SUCCESS);
        CHECK(pBthpSetServiceStateEx(
                  NULL, dev, 0u, spp_guid, BT_SVC_ENABLE, NULL, 0u, 1u, 1u, 0u) ==
              ERROR_SERVICE_DISABLED);
        CHECK(pRegDeleteValueW(hk_unsup, spp_str) == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hk_unsup) == ERROR_SUCCESS);

        /* Enable SerialPort via BluetoothSetServiceState and HID via BluetoothSetServiceStateEx. */
        CHECK(pBluetoothSetServiceState(NULL, dev, spp_guid, BT_SVC_ENABLE) == ERROR_SUCCESS);
        CHECK(pBluetoothSetServiceStateEx(NULL, dev, 0x00010033u, BT_SVC_ENABLE, NULL) ==
              ERROR_SUCCESS);
        CHECK(pBluetoothSetServiceState(NULL, dev, other_guid, BT_SVC_ENABLE) ==
              ERROR_SERVICE_DOES_NOT_EXIST);

        /* BluetoothEnumerateInstalledServices: NULL probe, short buffer, odd-aligned full read. */
        BYTE cnt_raw[8];
        memset(cnt_raw, 0x5A, sizeof(cnt_raw));
        DWORD *u_cnt = (DWORD *)(void *)(cnt_raw + 1);
        DWORD zero = 0u;
        memcpy(u_cnt, &zero, 4);
        CHECK(pBluetoothEnumerateInstalledServices(NULL, dev, u_cnt, NULL) == ERROR_MORE_DATA);
        CHECK(read_u32_le(cnt_raw + 1) == 2u && cnt_raw[0] == 0x5Au && cnt_raw[5] == 0x5Au);

        BYTE g_raw[36];
        memset(g_raw, 0xA5, sizeof(g_raw));
        write_u32_le(cnt_raw + 1, 1u);
        CHECK(pBluetoothEnumerateInstalledServices(NULL, dev, u_cnt, g_raw + 1) == ERROR_MORE_DATA);
        CHECK(read_u32_le(cnt_raw + 1) == 2u);
        CHECK(g_raw[0] == 0xA5u && g_raw[17] == 0xA5u);

        CHECK(pBluetoothEnumerateInstalledServices(NULL, dev, u_cnt, g_raw + 1) == ERROR_SUCCESS);
        CHECK(read_u32_le(cnt_raw + 1) == 2u && g_raw[0] == 0xA5u && g_raw[33] == 0xA5u);
        CHECK((memcmp(g_raw + 1, spp_guid, 16) == 0 && memcmp(g_raw + 17, hid_guid, 16) == 0) ||
              (memcmp(g_raw + 1, hid_guid, 16) == 0 && memcmp(g_raw + 17, spp_guid, 16) == 0));

        /* BluetoothEnumerateInstalledServicesEx: NULL probe + full read with handles & names. */
        DWORD ex_cnt = 0u;
        CHECK(pBluetoothEnumerateInstalledServicesEx(NULL, dev, &ex_cnt, NULL) == ERROR_MORE_DATA);
        CHECK(ex_cnt == 2u);
        BYTE ex_raw[BT_INST_SVC_EX_SIZE * 2 + 4];
        memset(ex_raw, 0xA5, sizeof(ex_raw));
        CHECK(pBluetoothEnumerateInstalledServicesEx(NULL, dev, &ex_cnt, ex_raw + 1) ==
              ERROR_SUCCESS);
        CHECK(ex_cnt == 2u && ex_raw[0] == 0xA5u && ex_raw[BT_INST_SVC_EX_SIZE * 2 + 1] == 0xA5u);

        int saw_spp = 0, saw_hid = 0;
        for (int i = 0; i < 2; i++) {
            LOCAL_BT_INST_SVC_EX item;
            memcpy(&item, ex_raw + 1 + (size_t)i * BT_INST_SVC_EX_SIZE, sizeof(item));
            if (memcmp(item.guidService, spp_guid, 16) == 0) {
                CHECK(item.ulRecordHandle == 0x00010011u);
                CHECK(wcscmp(item.szServiceName, L"Serial Console") == 0);
                saw_spp = 1;
            } else if (memcmp(item.guidService, hid_guid, 16) == 0) {
                CHECK(item.ulRecordHandle == 0x00010033u);
                CHECK(wcscmp(item.szServiceName, L"HID Keyboard") == 0);
                saw_hid = 1;
            }
        }
        CHECK(saw_spp && saw_hid);

        /* BthpCleanupDeviceRemoteServices disables all installed services. */
        pBthpCleanupDeviceRemoteServices(dev);
        ex_cnt = 0u;
        CHECK(pBluetoothEnumerateInstalledServices(NULL, dev, &ex_cnt, NULL) == ERROR_SUCCESS);
        CHECK(ex_cnt == 0u);
        CHECK(pBluetoothSetServiceState(NULL, dev, spp_guid, BT_SVC_DISABLE) ==
              ERROR_SERVICE_DOES_NOT_EXIST);

        CHECK(pRegDeleteValueW(hk_sg, L"ZeroSdp63Group") == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hk_sg) == ERROR_SUCCESS);
    }

    /* 4. Local services, VCOM port allocation, and device local cleanup. */
    {
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, SPP_LOCAL_KEY);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, HID_LOCAL_KEY);

        BYTE dev_a[BT_DEV_INFO_SIZE], dev_b[BT_DEV_INFO_SIZE];
        init_dev_info(dev_a, 0x00AA11223344ULL, L"ComPeerA");
        init_dev_info(dev_b, 0x00AA11223355ULL, L"ComPeerB");

        CHECK(pInstallIncomingComPort(dev_a, 0u) == ERROR_SUCCESS);
        CHECK(pInstallIncomingComPort(dev_b, 1u) == ERROR_SUCCESS);

        /* Also register a second local service GUID via BluetoothSetLocalServiceInfo. */
        LOCAL_BT_LOCAL_SVC_INFO custom_svc;
        memset(&custom_svc, 0, sizeof(custom_svc));
        custom_svc.Enabled = TRUE;
        custom_svc.btAddr = 0x00AA11223344ULL;
        wcscpy(custom_svc.szName, L"LocalHID");
        wcscpy(custom_svc.szDeviceString, L"HID0:");
        CHECK(pBluetoothSetLocalServiceInfo(NULL, hid_guid, 0u, &custom_svc) == ERROR_SUCCESS);
        CHECK(pBluetoothSetLocalServiceInfo(
                  (HANDLE)(uintptr_t)0x99, hid_guid, 0u, &custom_svc) == ERROR_INVALID_HANDLE);

        /* FindNextOpenVCOMPort returns 2 (odd-aligned output + sentinels). */
        BYTE port_raw[8];
        memset(port_raw, 0x5A, sizeof(port_raw));
        CHECK(pFindNextOpenVCOMPort((DWORD *)(void *)(port_raw + 1)) == ERROR_SUCCESS);
        CHECK(read_u32_le(port_raw + 1) == 2u && port_raw[0] == 0x5Au && port_raw[5] == 0x5Au);

        /* BluetoothEnumerateLocalServices: NULL probe, partial copy, full copy. */
        DWORD lcnt = 0u;
        CHECK(pBluetoothEnumerateLocalServices(NULL, &lcnt, NULL) == ERROR_MORE_DATA);
        CHECK(lcnt >= 2u);

        LOCAL_BT_LOCAL_SVC_ENTRY one_entry;
        DWORD partial = 1u;
        CHECK(pBluetoothEnumerateLocalServices(NULL, &partial, &one_entry) == ERROR_MORE_DATA);
        CHECK(partial == 1u);

        LOCAL_BT_LOCAL_SVC_ENTRY entries[8];
        DWORD cap = 8u;
        CHECK(pBluetoothEnumerateLocalServices(NULL, &cap, entries) == ERROR_SUCCESS);
        CHECK(cap >= 2u);
        int found_spp = 0, found_hid = 0;
        for (DWORD i = 0; i < cap; i++) {
            if (memcmp(entries[i].guidService, spp_guid, 16) == 0) {
                CHECK(entries[i].ulInstanceCount == 2u);
                found_spp = 1;
            } else if (memcmp(entries[i].guidService, hid_guid, 16) == 0) {
                CHECK(entries[i].ulInstanceCount == 1u);
                found_hid = 1;
            }
        }
        CHECK(found_spp && found_hid);

        /* BluetoothGetLocalServiceInfo: odd-aligned read on slot 0 and unused slot 2. */
        BYTE linfo_raw[BT_LOCAL_SVC_INFO_SIZE + 4];
        memset(linfo_raw, 0xA5, sizeof(linfo_raw));
        CHECK(pBluetoothGetLocalServiceInfo(NULL, spp_guid, 0u, linfo_raw + 1) == ERROR_SUCCESS);
        CHECK(linfo_raw[0] == 0xA5u && linfo_raw[BT_LOCAL_SVC_INFO_SIZE + 1] == 0xA5u);
        LOCAL_BT_LOCAL_SVC_INFO linfo;
        memcpy(&linfo, linfo_raw + 1, sizeof(linfo));
        CHECK(linfo.Enabled == TRUE);
        CHECK(linfo.btAddr == 0x00AA11223344ULL);
        CHECK(wcscmp(linfo.szName, L"ComPeerA") == 0);

        CHECK(pBluetoothGetLocalServiceInfo(NULL, hid_guid, 0u, linfo_raw + 1) == ERROR_SUCCESS);
        memcpy(&linfo, linfo_raw + 1, sizeof(linfo));
        CHECK(linfo.Enabled == TRUE);
        CHECK(wcscmp(linfo.szName, L"LocalHID") == 0);
        CHECK(wcscmp(linfo.szDeviceString, L"HID0:") == 0);

        CHECK(pBluetoothGetLocalServiceInfo(NULL, spp_guid, 2u, &linfo) == ERROR_SUCCESS);
        CHECK(linfo.Enabled == FALSE && linfo.btAddr == 0ULL && linfo.szName[0] == 0);
        CHECK(pBluetoothGetLocalServiceInfo(NULL, other_guid, 0u, &linfo) == ERROR_NOT_FOUND);

        /* BthpCleanupDeviceLocalServices disables dev_a's instances only (slot 0 + HID 0). */
        pBthpCleanupDeviceLocalServices(dev_a);
        CHECK(pBluetoothGetLocalServiceInfo(NULL, spp_guid, 0u, &linfo) == ERROR_SUCCESS);
        CHECK(linfo.Enabled == FALSE);
        CHECK(pBluetoothGetLocalServiceInfo(NULL, spp_guid, 1u, &linfo) == ERROR_SUCCESS);
        CHECK(linfo.Enabled == TRUE);
        CHECK(pFindNextOpenVCOMPort((DWORD *)(void *)(port_raw + 1)) == ERROR_SUCCESS);
        CHECK(read_u32_le(port_raw + 1) == 0u);

        pBthpCleanupDeviceLocalServices(dev_b);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, SPP_LOCAL_KEY);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, HID_LOCAL_KEY);
    }

    /* 5. BluetoothUpdateDeviceRecord: updates existing device Name, rejects missing/bad size. */
    {
        BYTE upd[BT_DEV_INFO_SIZE];
        init_dev_info(upd, TEST_ADDR, L"RenamedBT63");
        write_u32_le(upd, 0x10u);
        CHECK(pBluetoothUpdateDeviceRecord(upd) == ERROR_REVISION_MISMATCH);
        write_u32_le(upd, BT_DEV_INFO_SIZE);
        CHECK(pBluetoothUpdateDeviceRecord(upd) == ERROR_SUCCESS);

        HKEY hk_chk = NULL;
        CHECK(pRegOpenKeyExW(HKEY_LOCAL_MACHINE, DEV_KEY, 0, KEY_READ, &hk_chk) == ERROR_SUCCESS);
        BYTE name_bin[64];
        DWORD ty = 0u, cb = sizeof(name_bin);
        CHECK(pRegQueryValueExW(hk_chk, L"Name", NULL, &ty, name_bin, &cb) == ERROR_SUCCESS);
        CHECK(ty == REG_BINARY && cb == 12u && memcmp(name_bin, "RenamedBT63", 12) == 0);
        CHECK(pRegCloseKey(hk_chk) == ERROR_SUCCESS);

        BYTE missing[BT_DEV_INFO_SIZE];
        init_dev_info(missing, 0x009988776655ULL, L"Missing");
        CHECK(pBluetoothUpdateDeviceRecord(missing) == ERROR_NOT_FOUND);
    }

    /* 6. BthpIsBluetoothServiceRunning: live guest SCM transitions on BTHSERV. */
    {
        CHECK(pBthpIsBluetoothServiceRunning() == FALSE);
        HANDLE h_scm = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_ALL_ACCESS);
        CHECK(h_scm != NULL);
        HANDLE h_svc = pCreateServiceW(
            h_scm, L"BTHSERV", L"Bluetooth Support Service", Z_SERVICE_ALL_ACCESS,
            Z_SERVICE_WIN32_SHARE_PROC, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
            L"C:\\Windows\\System32\\svchost.exe", NULL, NULL, NULL, NULL, NULL);
        CHECK(h_svc != NULL);
        CHECK(pBthpIsBluetoothServiceRunning() == FALSE);

        HANDLE h_st =
            pRegisterServiceCtrlHandlerW(L"BTHSERV", guest_bthserv_ctrl_handler);
        CHECK(h_st != NULL);
        LOCAL_SERVICE_STATUS st;
        memset(&st, 0, sizeof(st));
        st.dwServiceType = Z_SERVICE_WIN32_SHARE_PROC;
        st.dwCurrentState = Z_SERVICE_RUNNING;
        CHECK(pSetServiceStatus(h_st, &st) == TRUE);
        CHECK(pBthpIsBluetoothServiceRunning() == TRUE);

        st.dwCurrentState = Z_SERVICE_STOP_PENDING;
        CHECK(pSetServiceStatus(h_st, &st) == TRUE);
        CHECK(pBthpIsBluetoothServiceRunning() == FALSE);

        CHECK(pDeleteService(h_svc) == TRUE);
        CHECK(pCloseServiceHandle(h_svc) == TRUE);
        CHECK(pCloseServiceHandle(h_scm) == TRUE);
        CHECK(pBthpIsBluetoothServiceRunning() == FALSE);
    }

    /* Clean up temporary guest device registry tree. */
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, DEV_KEY);

    /* Hardware and GATT exports remain distinct non-NULL thunks. */
    {
        static const char *const withheld[] = {
            "BluetoothDisconnectDevice",
            "BluetoothGATTRegisterEvent",
            "BluetoothGATTBeginReliableWrite"
        };
        for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
            FARPROC fp = GetProcAddress(bt, withheld[i]);
            CHECK(fp != NULL);
            CHECK((void *)fp != (void *)pBluetoothFindFirstService);
        }
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(bt));
    puts("PASS zero_sdp63");
    return 0;
}
