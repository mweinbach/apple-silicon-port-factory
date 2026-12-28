// Dynamic Win64 guest test for bluetoothapis.dll guest-local PnP service
// instance lookup, BR/LE devnode cleanup, and bulk SDP service enablement
// (bt207):
//   BluetoothGetServicePnpInstance
//   BthpCleanupBRDeviceNode
//   BthpCleanupLEDeviceNodes
//   BthpEnableAllServices
//
// Strictly guest-local: exercises HKLM\SYSTEM\CurrentControlSet\Enum
// ({BTHENUM, BTHLEDevice, BTHLE}) and HKLM\...\BTHPORT\Parameters
// ({Devices, LocalServices, ServiceGroups, Restrictions}), odd-aligned guest
// buffers with sentinel guards, and 0x4000 [RW | NOACCESS] / PAGE_READONLY
// memory boundaries. Cleans up all temporary registry state before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(lib, type, name) \
    type p_##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_MORE_DATA
#define ERROR_MORE_DATA 234u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_SERVICE_NOT_FOUND
#define ERROR_SERVICE_NOT_FOUND 1243u
#endif

#ifndef HKEY_LOCAL_MACHINE
#define HKEY_LOCAL_MACHINE ((HKEY)(ULONG_PTR)0x80000002u)
#endif
#ifndef KEY_READ
#define KEY_READ 0x00020019u
#endif
#ifndef KEY_ALL_ACCESS
#define KEY_ALL_ACCESS 0x000F003Fu
#endif
#ifndef REG_SZ
#define REG_SZ 1u
#endif
#ifndef REG_BINARY
#define REG_BINARY 3u
#endif
#ifndef REG_DWORD
#define REG_DWORD 4u
#endif
#ifndef REG_MULTI_SZ
#define REG_MULTI_SZ 7u
#endif

#define BT_DEV_INFO_SIZE       0x230u
#define BT_LOCAL_SVC_INFO_SIZE 0x410u
#define BT_INST_SVC_EX_SIZE    0x214u

typedef struct _LOCAL_BT_LOCAL_SVC_INFO {
    BOOL   Enabled;
    DWORD  pad0;
    UINT64 btAddr;
    WCHAR  szName[256];
    WCHAR  szDeviceString[256];
} LOCAL_BT_LOCAL_SVC_INFO;
_Static_assert(sizeof(LOCAL_BT_LOCAL_SVC_INFO) == BT_LOCAL_SVC_INFO_SIZE, "local svc info size");

typedef struct _LOCAL_BT_INST_SVC_EX {
    BYTE  guidService[16];
    DWORD ulRecordHandle;
    WCHAR szServiceName[256];
} LOCAL_BT_INST_SVC_EX;
_Static_assert(sizeof(LOCAL_BT_INST_SVC_EX) == BT_INST_SVC_EX_SIZE, "inst svc ex size");

typedef DWORD (WINAPI *fn_BluetoothGetServicePnpInstance)(
    const UINT64 *pbtAddr,
    const BYTE   *pGuidService,
    DWORD         ulInstance,
    WCHAR        *pszInstanceId,
    DWORD         cchInstanceId,
    HKEY         *phDevKey);
typedef void (WINAPI *fn_BthpCleanupBRDeviceNode)(UINT64 btAddr);
typedef void (WINAPI *fn_BthpCleanupLEDeviceNodes)(UINT64 localAddr, UINT64 remoteAddr);
typedef DWORD (WINAPI *fn_BthpEnableAllServices)(HANDLE hRadio, const void *pbdi);

typedef DWORD (WINAPI *fn_BluetoothEnumerateInstalledServicesEx)(
    HANDLE, const void *, DWORD *, LOCAL_BT_INST_SVC_EX *);
typedef DWORD (WINAPI *fn_BluetoothGetLocalServiceInfo)(
    HANDLE, const BYTE *, DWORD, LOCAL_BT_LOCAL_SVC_INFO *);
typedef DWORD (WINAPI *fn_BluetoothSetLocalServiceInfo)(
    HANDLE, const BYTE *, DWORD, const LOCAL_BT_LOCAL_SVC_INFO *);
typedef DWORD (WINAPI *fn_FindNextOpenVCOMPort)(DWORD *);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, DWORD, HKEY *);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static const BYTE GUID_SERIAL_PORT[16] = {
    0x01, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
    0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB
};
static const BYTE GUID_PNP_INFO[16] = {
    0x00, 0x12, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
    0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB
};
static const BYTE GUID_HID[16] = {
    0x24, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
    0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB
};

static void put_u32(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static void put_u64(BYTE *p, UINT64 v) {
    memcpy(p, &v, sizeof(v));
}

static void init_dev_info(BYTE *buf, UINT64 addr, DWORD cod, const WCHAR *name) {
    memset(buf, 0, BT_DEV_INFO_SIZE);
    put_u32(buf + 0x00, BT_DEV_INFO_SIZE);
    put_u64(buf + 0x08, addr);
    put_u32(buf + 0x10, cod);
    if (name != NULL) {
        size_t len = wcslen(name);
        if (len > 247u) len = 247u;
        memcpy(buf + 0x40, name, len * sizeof(WCHAR));
    }
}

static int reg_key_exists(fn_RegOpenKeyExW pOpen, fn_RegCloseKey pClose, LPCWSTR subkey) {
    HKEY hk = NULL;
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &hk) == (LONG)ERROR_SUCCESS) {
        pClose(hk);
        return 1;
    }
    return 0;
}

static int seed_devnode(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    LPCWSTR inst_subkey,
    LPCWSTR unique_id,
    int phantom,
    int as_dword,
    LPCWSTR tag_val
) {
    HKEY h_inst = NULL;
    if (pCreate(HKEY_LOCAL_MACHINE, inst_subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_inst, NULL)
        != (LONG)ERROR_SUCCESS) {
        return 0;
    }
    if (phantom) {
        DWORD one = 1u;
        if (pSet(h_inst, L"Phantom", 0, REG_DWORD, (const BYTE *)&one, sizeof(one))
            != (LONG)ERROR_SUCCESS) {
            pClose(h_inst);
            return 0;
        }
    }
    HKEY h_params = NULL;
    if (pCreate(h_inst, L"Device Parameters", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_params, NULL)
        != (LONG)ERROR_SUCCESS) {
        pClose(h_inst);
        return 0;
    }
    LONG rc;
    if (as_dword) {
        DWORD bad = 0xDEADBEEFu;
        rc = pSet(h_params, L"Bluetooth_UniqueID", 0, REG_DWORD, (const BYTE *)&bad, sizeof(bad));
    } else {
        DWORD cb = (DWORD)((wcslen(unique_id) + 1u) * sizeof(WCHAR));
        rc = pSet(h_params, L"Bluetooth_UniqueID", 0, REG_SZ, (const BYTE *)unique_id, cb);
    }
    if (rc == (LONG)ERROR_SUCCESS && tag_val != NULL) {
        DWORD cb = (DWORD)((wcslen(tag_val) + 1u) * sizeof(WCHAR));
        rc = pSet(h_params, L"TestTag207", 0, REG_SZ, (const BYTE *)tag_val, cb);
    }
    pClose(h_params);
    pClose(h_inst);
    return rc == (LONG)ERROR_SUCCESS ? 1 : 0;
}

/* Builds a 3-record SDP blob: SerialPort (0x1101, handle 0x00010011),
 * PnPInfo (0x1200, handle 0x00010022), HID (0x1124, handle 0x00010033). */
static size_t build_sample_sdp_blob(BYTE *out, size_t cap) {
    static const BYTE kRec1Body[] = {
        /* 0x0000: handle 0x00010011 */
        0x09, 0x00, 0x00, 0x0A, 0x00, 0x01, 0x00, 0x11,
        /* 0x0001: class ID list [0x1101] */
        0x09, 0x00, 0x01, 0x35, 0x03, 0x19, 0x11, 0x01,
        /* 0x0100: name "Serial207" */
        0x09, 0x01, 0x00, 0x25, 0x09, 'S','e','r','i','a','l','2','0','7'
    };
    static const BYTE kRec2Body[] = {
        /* 0x0000: handle 0x00010022 */
        0x09, 0x00, 0x00, 0x0A, 0x00, 0x01, 0x00, 0x22,
        /* 0x0001: class ID list [0x1200] */
        0x09, 0x00, 0x01, 0x35, 0x03, 0x19, 0x12, 0x00,
        /* 0x0201: VID 0x045E */
        0x09, 0x02, 0x01, 0x09, 0x04, 0x5E,
        /* 0x0202: PID 0x0B13 */
        0x09, 0x02, 0x02, 0x09, 0x0B, 0x13,
        /* 0x0204: PrimaryRecord TRUE */
        0x09, 0x02, 0x04, 0x28, 0x01,
        /* 0x0205: VendorIDSource 2 */
        0x09, 0x02, 0x05, 0x09, 0x00, 0x02,
        /* 0x0100: name "PnP207" */
        0x09, 0x01, 0x00, 0x25, 0x06, 'P','n','P','2','0','7'
    };
    static const BYTE kRec3Body[] = {
        /* 0x0000: handle 0x00010033 */
        0x09, 0x00, 0x00, 0x0A, 0x00, 0x01, 0x00, 0x33,
        /* 0x0001: class ID list [0x1124] */
        0x09, 0x00, 0x01, 0x35, 0x03, 0x19, 0x11, 0x24,
        /* 0x0100: name "HID207" */
        0x09, 0x01, 0x00, 0x25, 0x06, 'H','I','D','2','0','7'
    };
    const size_t inner_len =
        (2u + sizeof(kRec1Body)) + (2u + sizeof(kRec2Body)) + (2u + sizeof(kRec3Body));
    const size_t total = 2u + inner_len;
    if (total > cap || inner_len > 0xFFu) return 0u;
    size_t pos = 0u;
    out[pos++] = 0x35;
    out[pos++] = (BYTE)inner_len;
    out[pos++] = 0x35;
    out[pos++] = (BYTE)sizeof(kRec1Body);
    memcpy(out + pos, kRec1Body, sizeof(kRec1Body)); pos += sizeof(kRec1Body);
    out[pos++] = 0x35;
    out[pos++] = (BYTE)sizeof(kRec2Body);
    memcpy(out + pos, kRec2Body, sizeof(kRec2Body)); pos += sizeof(kRec2Body);
    out[pos++] = 0x35;
    out[pos++] = (BYTE)sizeof(kRec3Body);
    memcpy(out + pos, kRec3Body, sizeof(kRec3Body)); pos += sizeof(kRec3Body);
    return pos;
}

static void format_slot_subkey(WCHAR *dst, DWORD slot) {
    static const WCHAR kPrefix[] =
        L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\LocalServices\\"
        L"{00001101-0000-1000-8000-00805f9b34fb}\\";
    size_t plen = wcslen(kPrefix);
    memcpy(dst, kPrefix, plen * sizeof(WCHAR));
    WCHAR num[16];
    int n = 0;
    DWORD v = slot;
    if (v == 0u) {
        num[n++] = L'0';
    } else {
        WCHAR rev[16];
        int r = 0;
        while (v > 0u) {
            rev[r++] = (WCHAR)(L'0' + (v % 10u));
            v /= 10u;
        }
        while (r > 0) {
            num[n++] = rev[--r];
        }
    }
    num[n] = L'\0';
    memcpy(dst + plen, num, (size_t)(n + 1) * sizeof(WCHAR));
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE bt = LoadLibraryW(L"bluetoothapis.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && bt != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(bt) && is_port_builtin(adv));

    BIND(bt, fn_BluetoothGetServicePnpInstance, BluetoothGetServicePnpInstance);
    BIND(bt, fn_BthpCleanupBRDeviceNode, BthpCleanupBRDeviceNode);
    BIND(bt, fn_BthpCleanupLEDeviceNodes, BthpCleanupLEDeviceNodes);
    BIND(bt, fn_BthpEnableAllServices, BthpEnableAllServices);

    BIND(bt, fn_BluetoothEnumerateInstalledServicesEx, BluetoothEnumerateInstalledServicesEx);
    BIND(bt, fn_BluetoothGetLocalServiceInfo, BluetoothGetLocalServiceInfo);
    BIND(bt, fn_BluetoothSetLocalServiceInfo, BluetoothSetLocalServiceInfo);
    BIND(bt, fn_FindNextOpenVCOMPort, FindNextOpenVCOMPort);

    BIND(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    BIND(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    BIND(adv, fn_RegQueryValueExW, RegQueryValueExW);
    BIND(adv, fn_RegSetValueExW, RegSetValueExW);
    BIND(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    BIND(adv, fn_RegDeleteValueW, RegDeleteValueW);
    BIND(adv, fn_RegCloseKey, RegCloseKey);

    /* Guard-page region [RW | NOACCESS] for boundary checks. */
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* =========================================================================
     * 1. BluetoothGetServicePnpInstance
     * ========================================================================= */
    {
        static const WCHAR kDevRoot[] = L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_SVC";
        static const WCHAR kPhantom[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_SVC\\0000_PHANTOM";
        static const WCHAR kBadType[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_SVC\\0001_BADTYPE";
        static const WCHAR kLive[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_SVC\\0002_LIVE";
        static const WCHAR kUidMixed[] =
            L"{00001101-0000-1000-8000-00805F9B34FB}#00aabbccdd07_00010011";
        static const WCHAR kExpectedId[] = L"BTHENUM\\BT207_G_SVC\\0002_LIVE";

        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDevRoot);
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                           kPhantom, kUidMixed, 1, 0, L"phantom"));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                           kBadType, kUidMixed, 0, 1, L"badtype"));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                           kLive, kUidMixed, 0, 0, L"live-tag-207"));

        UINT64 addr = 0x00AABBCCDD07ULL;
        DWORD inst = 0x00010011u;

        /* Positive with live returned HKEY. */
        WCHAR id_buf[128];
        memset(id_buf, 0, sizeof(id_buf));
        HKEY h_dev = NULL;
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, id_buf, 128u, &h_dev) == ERROR_SUCCESS);
        CHECK(wcscmp(id_buf, kExpectedId) == 0);
        CHECK(h_dev != NULL);

        WCHAR tag_buf[32];
        DWORD tag_ty = 0u, tag_cb = sizeof(tag_buf);
        memset(tag_buf, 0, sizeof(tag_buf));
        CHECK(p_RegQueryValueExW(
                  h_dev, L"TestTag207", NULL, &tag_ty, (BYTE *)tag_buf, &tag_cb) == (LONG)ERROR_SUCCESS);
        CHECK(tag_ty == REG_SZ && wcscmp(tag_buf, L"live-tag-207") == 0);
        CHECK(p_RegCloseKey(h_dev) == (LONG)ERROR_SUCCESS);

        /* Positive with phDevKey == NULL. */
        memset(id_buf, 0, sizeof(id_buf));
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, id_buf, 128u, NULL) == ERROR_SUCCESS);
        CHECK(wcscmp(id_buf, kExpectedId) == 0);

        /* Insufficient buffer -> ERROR_INSUFFICIENT_BUFFER, *phDevKey untouched. */
        HKEY sentinel_h = (HKEY)(ULONG_PTR)0xDEADBEEFu;
        HKEY out_h = sentinel_h;
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, id_buf, 4u, &out_h) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(out_h == sentinel_h);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, NULL, 0u, &out_h) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(out_h == sentinel_h);

        /* Non-matching queries -> ERROR_SERVICE_NOT_FOUND (1243). */
        UINT64 other_addr = 0x001122334455ULL;
        CHECK(p_BluetoothGetServicePnpInstance(
                  &other_addr, GUID_SERIAL_PORT, inst, id_buf, 128u, NULL) == ERROR_SERVICE_NOT_FOUND);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_HID, inst, id_buf, 128u, NULL) == ERROR_SERVICE_NOT_FOUND);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst + 1u, id_buf, 128u, NULL) == ERROR_SERVICE_NOT_FOUND);

        /* Invalid pointers -> ERROR_INVALID_PARAMETER. */
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, id_buf, 128u,
                  (HANDLE *)(void *)(id_buf + 1)) == ERROR_INVALID_PARAMETER);
        CHECK(p_BluetoothGetServicePnpInstance(
                  NULL, GUID_SERIAL_PORT, inst, id_buf, 128u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, NULL, inst, id_buf, 128u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, NULL, 16u, NULL) == ERROR_INVALID_PARAMETER);

        /* Odd-aligned inputs & outputs with sentinel guards. */
        BYTE raw_addr[16], raw_guid[24], raw_id[256], raw_key[16];
        memset(raw_addr, 0xA5, sizeof(raw_addr));
        memset(raw_guid, 0x5A, sizeof(raw_guid));
        memset(raw_id, 0xCC, sizeof(raw_id));
        memset(raw_key, 0x33, sizeof(raw_key));
        memcpy(raw_addr + 1, &addr, sizeof(addr));
        memcpy(raw_guid + 1, GUID_SERIAL_PORT, 16u);
        CHECK(p_BluetoothGetServicePnpInstance(
                  (const UINT64 *)(void *)(raw_addr + 1),
                  raw_guid + 1,
                  inst,
                  (WCHAR *)(void *)(raw_id + 1),
                  64u,
                  (HKEY *)(void *)(raw_key + 1)) == ERROR_SUCCESS);
        CHECK(raw_id[0] == 0xCCu && raw_key[0] == 0x33u && raw_key[9] == 0x33u);
        HKEY got_h = NULL;
        memcpy(&got_h, raw_key + 1, sizeof(got_h));
        CHECK(got_h != NULL);
        CHECK(p_RegCloseKey(got_h) == (LONG)ERROR_SUCCESS);

        /* Guard-page tail-exact succeeds; guard straddle & PAGE_READONLY fail cleanly. */
        DWORD need_cch = (DWORD)(wcslen(kExpectedId) + 1u);
        WCHAR *tail_ok = (WCHAR *)(void *)(guard - need_cch * sizeof(WCHAR));
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst, tail_ok, need_cch, NULL) == ERROR_SUCCESS);
        CHECK(wcscmp(tail_ok, kExpectedId) == 0);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst,
                  (WCHAR *)(void *)(guard - 4), need_cch, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_BluetoothGetServicePnpInstance(
                  (const UINT64 *)(void *)(guard - 4), GUID_SERIAL_PORT, inst,
                  id_buf, 128u, NULL) == ERROR_INVALID_PARAMETER);

        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst,
                  (WCHAR *)(void *)region, 64u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_BluetoothGetServicePnpInstance(
                  &addr, GUID_SERIAL_PORT, inst,
                  id_buf, 128u, (HKEY *)(void *)region) == ERROR_INVALID_PARAMETER);
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDevRoot) == (LONG)ERROR_SUCCESS);
    }

    /* =========================================================================
     * 2. BthpCleanupBRDeviceNode & BthpCleanupLEDeviceNodes
     * ========================================================================= */
    {
        static const WCHAR kBrRoot[] = L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR";
        static const WCHAR kLeDevRoot[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLEDevice\\BT207_G_LEDEV";
        static const WCHAR kLeBusRoot[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLE\\BT207_G_LEBUS";

        static const WCHAR kBrPresent[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR\\0000_PRESENT";
        static const WCHAR kBrPhantom[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR\\0001_PHANTOM";
        static const WCHAR kBrOther[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR\\0002_OTHER";
        static const WCHAR kBrSvc[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR\\0003_SVC";
        static const WCHAR kBrDword[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHENUM\\BT207_G_BR\\0004_DWORD";

        static const WCHAR kLeDevPresent[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLEDevice\\BT207_G_LEDEV\\0000_PRESENT";
        static const WCHAR kLeDevPhantom[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLEDevice\\BT207_G_LEDEV\\0001_PHANTOM";
        static const WCHAR kLeDevSwapped[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLEDevice\\BT207_G_LEDEV\\0002_SWAPPED";
        static const WCHAR kLeBusPresent[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLE\\BT207_G_LEBUS\\0000_PRESENT";
        static const WCHAR kLeBusDword[] =
            L"SYSTEM\\CurrentControlSet\\Enum\\BTHLE\\BT207_G_LEBUS\\0001_DWORD";

        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kBrRoot);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kLeDevRoot);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kLeBusRoot);

        UINT64 br_addr = 0x0012ABCD7807ULL;
        UINT64 local_le = 0x00AA11223307ULL;
        UINT64 remote_le = 0x00BB44556607ULL;

        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kBrPresent,
            L"{00000000-0000-0000-0000-000000000000}#0012abcd7807_00000000", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kBrPhantom,
            L"{00000000-0000-0000-0000-000000000000}#0012ABCD7807_00000000", 1, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kBrOther,
            L"{00000000-0000-0000-0000-000000000000}#0012abcd78ff_00000000", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kBrSvc,
            L"{00001101-0000-1000-8000-00805f9b34fb}#0012abcd7807_00000001", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kBrDword,
            L"{00000000-0000-0000-0000-000000000000}#0012abcd7807_00000000", 0, 1, NULL));

        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kLeDevPresent,
            L"Dev_00aa11223307_00bb44556607", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kLeDevPhantom,
            L"DEV_00AA11223307_00BB44556607", 1, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kLeDevSwapped,
            L"Dev_00bb44556607_00aa11223307", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kLeBusPresent,
            L"Dev_00aa11223307_00bb44556607", 0, 0, NULL));
        CHECK(seed_devnode(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey, kLeBusDword,
            L"Dev_00aa11223307_00bb44556607", 0, 1, NULL));

        /* BR cleanup removes present + phantom matching BR devnodes only. */
        p_BthpCleanupBRDeviceNode(br_addr);
        CHECK(!reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrPresent));
        CHECK(!reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrPhantom));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrOther));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrSvc));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrDword));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeDevPresent));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeBusPresent));

        /* Idempotent second BR cleanup. */
        p_BthpCleanupBRDeviceNode(br_addr);
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrOther));

        /* LE cleanup removes matching BTHLEDevice (present + phantom) and BTHLE. */
        p_BthpCleanupLEDeviceNodes(local_le, remote_le);
        CHECK(!reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeDevPresent));
        CHECK(!reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeDevPhantom));
        CHECK(!reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeBusPresent));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeDevSwapped));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kLeBusDword));
        CHECK(reg_key_exists(p_RegOpenKeyExW, p_RegCloseKey, kBrOther));

        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kBrRoot) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kLeDevRoot) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kLeBusRoot) == (LONG)ERROR_SUCCESS);
    }

    /* =========================================================================
     * 3. BthpEnableAllServices
     * ========================================================================= */
    {
        static const WCHAR kDev1Key[] =
            L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices\\00ccdd002071";
        static const WCHAR kDev2Key[] =
            L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices\\00ccdd002072";
        static const WCHAR kSgKey[] =
            L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\ServiceGroups";
        static const WCHAR kRestrKey[] =
            L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Restrictions\\COD Major 05 Minor 10";

        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDev1Key);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDev2Key);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kRestrKey);

        BYTE sdp_blob[256];
        size_t sdp_len = build_sample_sdp_blob(sdp_blob, sizeof(sdp_blob));
        CHECK(sdp_len > 0u);

        const WCHAR *dev_keys[2] = { kDev1Key, kDev2Key };
        for (int i = 0; i < 2; i++) {
            HKEY hk = NULL;
            CHECK(p_RegCreateKeyExW(
                      HKEY_LOCAL_MACHINE, dev_keys[i], 0, NULL, 0,
                      KEY_ALL_ACCESS, NULL, &hk, NULL) == (LONG)ERROR_SUCCESS);
            CHECK(p_RegSetValueExW(
                      hk, L"CachedServices", 0, REG_BINARY, sdp_blob, (DWORD)sdp_len)
                  == (LONG)ERROR_SUCCESS);
            CHECK(p_RegCloseKey(hk) == (LONG)ERROR_SUCCESS);
        }

        /* ServiceGroups priority: SerialPort > HID. */
        HKEY h_sg = NULL;
        CHECK(p_RegCreateKeyExW(
                  HKEY_LOCAL_MACHINE, kSgKey, 0, NULL, 0,
                  KEY_ALL_ACCESS, NULL, &h_sg, NULL) == (LONG)ERROR_SUCCESS);
        static const WCHAR kGroupMulti[] =
            L"{00001101-0000-1000-8000-00805f9b34fb}\0"
            L"{00001124-0000-1000-8000-00805f9b34fb}\0";
        CHECK(p_RegSetValueExW(
                  h_sg, L"TestGroup207G", 0, REG_MULTI_SZ,
                  (const BYTE *)kGroupMulti, (DWORD)sizeof(kGroupMulti)) == (LONG)ERROR_SUCCESS);

        /* Seed LocalServices SerialPort slot 0 so FindNextOpenVCOMPort allocates a live slot. */
        LOCAL_BT_LOCAL_SVC_INFO slot0;
        memset(&slot0, 0, sizeof(slot0));
        slot0.Enabled = TRUE;
        slot0.btAddr = 0x00AA00000001ULL;
        wcscpy(slot0.szName, L"SeedPort0");
        CHECK(p_BluetoothSetLocalServiceInfo(NULL, GUID_SERIAL_PORT, 0u, &slot0) == ERROR_SUCCESS);

        DWORD expected_slot1 = 0u;
        CHECK(p_FindNextOpenVCOMPort(&expected_slot1) == ERROR_SUCCESS);

        /* Negative checks. */
        BYTE dev1[BT_DEV_INFO_SIZE];
        init_dev_info(dev1, 0x00CCDD002071ULL, 0u, L"Guest207A");
        CHECK(p_BthpEnableAllServices((HANDLE)(ULONG_PTR)0x1234u, dev1) == ERROR_INVALID_HANDLE);
        CHECK(p_BthpEnableAllServices(NULL, NULL) == ERROR_INVALID_PARAMETER);

        BYTE missing_dev[BT_DEV_INFO_SIZE];
        init_dev_info(missing_dev, 0x00CCDD00207FULL, 0u, L"Missing207");
        CHECK(p_BthpEnableAllServices(NULL, missing_dev) == ERROR_NOT_FOUND);
        CHECK(p_BthpEnableAllServices(NULL, guard - 16) == ERROR_INVALID_PARAMETER);

        /* Positive with odd-aligned pbdi + sentinel bytes. */
        BYTE odd_dev[BT_DEV_INFO_SIZE + 8u];
        memset(odd_dev, 0xA5, sizeof(odd_dev));
        memcpy(odd_dev + 1, dev1, BT_DEV_INFO_SIZE);
        CHECK(p_BthpEnableAllServices(NULL, odd_dev + 1) == ERROR_SUCCESS);
        CHECK(odd_dev[0] == 0xA5u && odd_dev[BT_DEV_INFO_SIZE + 1u] == 0xA5u);

        /* Verify SerialPort + PnPInfo enabled and HID suppressed by ServiceGroups. */
        DWORD cnt = 0u;
        CHECK(p_BluetoothEnumerateInstalledServicesEx(NULL, dev1, &cnt, NULL) == ERROR_MORE_DATA);
        CHECK(cnt == 2u);
        LOCAL_BT_INST_SVC_EX ex[2];
        memset(ex, 0, sizeof(ex));
        CHECK(p_BluetoothEnumerateInstalledServicesEx(NULL, dev1, &cnt, ex) == ERROR_SUCCESS);
        int saw_spp = 0, saw_pnp = 0, saw_hid = 0;
        for (DWORD i = 0; i < cnt; i++) {
            if (memcmp(ex[i].guidService, GUID_SERIAL_PORT, 16u) == 0 &&
                ex[i].ulRecordHandle == 0x00010011u) saw_spp = 1;
            if (memcmp(ex[i].guidService, GUID_PNP_INFO, 16u) == 0 &&
                ex[i].ulRecordHandle == 0x00010022u) saw_pnp = 1;
            if (memcmp(ex[i].guidService, GUID_HID, 16u) == 0) saw_hid = 1;
        }
        CHECK(saw_spp && saw_pnp && !saw_hid);

        /* Verify incoming VCOM slot was installed with device address and name. */
        LOCAL_BT_LOCAL_SVC_INFO slot1;
        memset(&slot1, 0, sizeof(slot1));
        CHECK(p_BluetoothGetLocalServiceInfo(
                  NULL, GUID_SERIAL_PORT, expected_slot1, &slot1) == ERROR_SUCCESS);
        CHECK(slot1.Enabled == TRUE);
        CHECK(slot1.btAddr == 0x00CCDD002071ULL);
        CHECK(wcscmp(slot1.szName, L"Guest207A") == 0);

        DWORD expected_slot2 = 0u;
        CHECK(p_FindNextOpenVCOMPort(&expected_slot2) == ERROR_SUCCESS);

        /* COD restriction DontAddIncomingSPPInWizard=1 suppresses incoming VCOM install
         * while remote services are still enabled; also exercise PAGE_READONLY tail pbdi. */
        HKEY h_restr = NULL;
        CHECK(p_RegCreateKeyExW(
                  HKEY_LOCAL_MACHINE, kRestrKey, 0, NULL, 0,
                  KEY_ALL_ACCESS, NULL, &h_restr, NULL) == (LONG)ERROR_SUCCESS);
        DWORD one = 1u;
        CHECK(p_RegSetValueExW(
                  h_restr, L"DontAddIncomingSPPInWizard", 0, REG_DWORD,
                  (const BYTE *)&one, sizeof(one)) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegCloseKey(h_restr) == (LONG)ERROR_SUCCESS);

        BYTE dev2[BT_DEV_INFO_SIZE];
        DWORD cod_restricted = (0x05u << 8) | (0x10u << 2);
        init_dev_info(dev2, 0x00CCDD002072ULL, cod_restricted, L"Guest207B");
        BYTE *tail_dev = guard - BT_DEV_INFO_SIZE;
        memcpy(tail_dev, dev2, BT_DEV_INFO_SIZE);
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(p_BthpEnableAllServices(NULL, tail_dev) == ERROR_SUCCESS);
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        DWORD cnt2 = 0u;
        CHECK(p_BluetoothEnumerateInstalledServicesEx(NULL, dev2, &cnt2, NULL) == ERROR_MORE_DATA);
        CHECK(cnt2 == 2u);
        LOCAL_BT_LOCAL_SVC_INFO slot2;
        memset(&slot2, 0, sizeof(slot2));
        CHECK(p_BluetoothGetLocalServiceInfo(
                  NULL, GUID_SERIAL_PORT, expected_slot2, &slot2) == ERROR_SUCCESS);
        CHECK(slot2.Enabled == FALSE);

        /* Clean up all BTHPORT registry fixtures. */
        WCHAR slot_key[160];
        format_slot_subkey(slot_key, 0u);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, slot_key);
        format_slot_subkey(slot_key, expected_slot1);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, slot_key);
        format_slot_subkey(slot_key, expected_slot2);
        (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, slot_key);
        (void)p_RegDeleteValueW(h_sg, L"TestGroup207G");
        CHECK(p_RegCloseKey(h_sg) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kRestrKey) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDev1Key) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, kDev2Key) == (LONG)ERROR_SUCCESS);
    }

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(bt));

    puts("PASS zero_bt207");
    return 0;
}
