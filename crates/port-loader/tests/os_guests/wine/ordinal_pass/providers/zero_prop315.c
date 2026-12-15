// Verified Win64 dynamic guest test for NtUserGetExtendedPointerDeviceProperty
// and genuine guest Precision Touchpad pointer-device enumeration
// (win32u/prop315.rs + user32/input/touch/devices.rs):
//   - win32u!NtUserGetExtendedPointerDeviceProperty
//   - user32!GetPointerDevices / win32u!NtUserGetPointerDevices
//   - win32u!NtUserGetPointerDevice
//   - user32!GetPointerDeviceProperties / win32u!NtUserGetPointerDeviceProperties
//   - user32!GetPointerDeviceRects / win32u!NtUserGetPointerDeviceCursors
//   - win32u!NtUserGetPointerDeviceOrientation / NtUserGetPointerDeviceInputSpace
//
// Retail Win64 evidence (reference-pexk4xyk/win32kbase.sys 10.0.26100.863):
//   - 0x1d37c0 NtUserGetExtendedPointerDeviceProperty (20 bytes: u32 id + 16 data)
//   - 0x1fc524 ValidateProperty (IDs 0..=7, requires internal device type 7)
//   - 0x1fc578 RIMGetExtendedPointerDeviceProperty (field widths & trailing preservation)
//   - 0x1fc674 RIMIDEPopulateExtendedPointerDeviceProperties (zeroes 0x60; RCZ 50, 25)
//   - 0x1f8ac0 RIMIDESetPointerDeviceType (0x0D/0x05 -> internal 7, public type 4)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE                 0x4000u
#define EXT_PROP_SIZE               20u
#define POINTER_DEVICE_INFO_SIZE    1080u
#define POINTER_DEVICE_PROP_SIZE    28u

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE        6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER   122u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif
#ifndef PAGE_GUARD
#define PAGE_GUARD                  0x100u
#endif

#define PROP_PT_TOUCH               2u
#define PROP_PT_PEN                 3u
#define PROP_PDI_EXTERNAL_PEN       2u
#define PROP_PDI_TOUCH              3u
#define PROP_PDI_TOUCH_PAD          4u

#define PROP_PAGE_GD                0x01u
#define PROP_USAGE_X                0x30u
#define PROP_USAGE_Y                0x31u
#define PROP_PAGE_BTN               0x09u
#define PROP_USAGE_BTN1             0x01u
#define PROP_USAGE_BTN2             0x02u
#define PROP_USAGE_BTN3             0x03u
#define PROP_PAGE_DIG               0x0Du
#define PROP_USAGE_TOUCHPAD         0x05u
#define PROP_USAGE_TIP              0x42u
#define PROP_USAGE_CONF             0x47u
#define PROP_USAGE_CID              0x51u
#define PROP_USAGE_CMAX             0x55u

#define PROP_SPI_GET_PTP            0x00AEu
#define PROP_SPI_SET_PTP            0x00AFu
#define PROP_PTP_V1_SIZE            44u

typedef struct {
    USHORT level;
    USHORT page;
    USHORT usage;
    INT32  logicalMinimum;
    INT32  logicalMaximum;
    USHORT unit;
    USHORT exponent;
    BYTE   count;
    INT32  physicalMinimum;
    INT32  physicalMaximum;
} PropUsageInfo;

typedef struct {
    DWORD   displayOrientation;
    HANDLE  device;
    DWORD   pointerDeviceType;
    HMONITOR monitor;
    UINT32  startingCursorId;
    USHORT  maxActiveContacts;
    WCHAR   productString[520];
} PropPointerDeviceInfo;

typedef struct {
    INT32   logicalMin;
    INT32   logicalMax;
    INT32   physicalMin;
    INT32   physicalMax;
    UINT32  unit;
    UINT32  unitExponent;
    USHORT  usagePageId;
    USHORT  usageId;
} PropPointerDeviceProperty;

typedef struct {
    HANDLE hDevice;
    DWORD  dwType;
} PropRawInputDeviceList;

typedef BOOL   (WINAPI *PFN_GetExtProp)(HANDLE, void *);
typedef BOOL   (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL   (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef BOOL   (WINAPI *PFN_GetPointerDevices)(UINT32 *, void *);
typedef BOOL   (WINAPI *PFN_GetPointerDevice)(HANDLE, void *);
typedef BOOL   (WINAPI *PFN_GetPointerDeviceProps)(HANDLE, UINT32 *, void *);
typedef BOOL   (WINAPI *PFN_GetPointerDeviceRects)(HANDLE, RECT *, RECT *);
typedef BOOL   (WINAPI *PFN_GetPointerDeviceCursors)(HANDLE, UINT32 *, void *);
typedef BOOL   (WINAPI *PFN_GetPointerDeviceOrient)(HANDLE, UINT32 *);
typedef BOOL   (WINAPI *PFN_GetPointerDeviceSpace)(HANDLE, UINT64 *);
typedef HANDLE (WINAPI *PFN_CreateSynthPointer)(UINT32, UINT32, UINT32);
typedef void   (WINAPI *PFN_DestroySynthPointer)(HANDLE);
typedef BOOL   (WINAPI *PFN_EnableTouchPad)(BOOL);
typedef BOOL   (WINAPI *PFN_SystemParametersInfoW)(UINT, UINT, PVOID, UINT);
typedef UINT   (WINAPI *PFN_GetRawInputDeviceList)(void *, UINT *, UINT);

static void add_usage(PropUsageInfo *arr, int *n, USHORT page, USHORT usage, INT32 lo, INT32 hi) {
    PropUsageInfo *p = &arr[(*n)++];
    memset(p, 0, sizeof(*p));
    p->level = 1;
    p->page = page;
    p->usage = usage;
    p->logicalMinimum = lo;
    p->logicalMaximum = hi;
    p->unit = 0x11;
    p->exponent = 0x0e;
    p->count = 1;
    p->physicalMinimum = lo;
    p->physicalMaximum = hi;
}

static uint32_t rd_u32(const unsigned char *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static int all_bytes_eq(const unsigned char *p, size_t len, unsigned char expected) {
    for (size_t i = 0; i < len; i++) {
        if (p[i] != expected) return 0;
    }
    return 1;
}

static int find_device_in_list(
    PFN_GetPointerDevices fn_get_devices,
    HANDLE target,
    PropPointerDeviceInfo *out_info,
    UINT32 *out_total
) {
    UINT32 count = 0;
    if (!fn_get_devices(&count, NULL)) return -1;
    if (out_total) *out_total = count;
    if (count == 0) return 0;
    size_t bytes = (size_t)count * POINTER_DEVICE_INFO_SIZE;
    unsigned char *buf = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, bytes + 2u);
    if (!buf) return -1;
    memset(buf, 0xA5, bytes + 2u);
    UINT32 filled = count;
    BOOL ok = fn_get_devices(&filled, buf + 1u);
    int found = 0;
    if (ok && buf[0] == 0xA5u && buf[bytes + 1u] == 0xA5u) {
        for (UINT32 i = 0; i < filled; i++) {
            PropPointerDeviceInfo info;
            memcpy(&info, buf + 1u + (size_t)i * POINTER_DEVICE_INFO_SIZE, sizeof(info));
            if (info.device == target) {
                if (out_info) *out_info = info;
                found = 1;
                break;
            }
        }
    } else {
        found = -1;
    }
    HeapFree(GetProcessHeap(), 0, buf);
    return found;
}

static int verify_all_ide_extended_props(PFN_GetExtProp fn_ext, HANDLE hdev) {
    static const size_t offsets[8] = { 0u, 1u, 2u, 3u, 1u, 2u, 3u, 1u };
    for (uint32_t id = 0; id < 8u; id++) {
        size_t off = offsets[id];
        unsigned char raw[EXT_PROP_SIZE + 8u];
        memset(raw, 0xA5, sizeof(raw));
        unsigned char *prop = raw + off + 1u;
        memset(prop, 0x5A, EXT_PROP_SIZE);
        wr_u32(prop, id);

        DWORD cookie = 0x31500000u + id;
        SetLastError(cookie);
        CHECK(fn_ext(hdev, prop) == TRUE);
        CHECK(GetLastError() == cookie);
        CHECK(raw[off] == 0xA5u);
        CHECK(raw[off + 1u + EXT_PROP_SIZE] == 0xA5u);
        CHECK(rd_u32(prop) == id);

        if (id == 2u) {
            CHECK(rd_u32(prop + 4u) == 50u);
            CHECK(rd_u32(prop + 8u) == 25u);
            CHECK(all_bytes_eq(prop + 12u, 8u, 0x5Au));
        } else if (id == 3u || id == 7u) {
            CHECK(rd_u32(prop + 4u) == 0u);
            CHECK(all_bytes_eq(prop + 8u, 12u, 0x5Au));
        } else {
            CHECK(all_bytes_eq(prop + 4u, 16u, 0x00u));
        }
    }
    return 0;
}

static int check_incomplete_ptp_rejected(
    PFN_InitInputDeviceInj fn_init,
    PFN_RemoveInjDevice fn_remove,
    PFN_GetPointerDevices fn_get_devices,
    PFN_GetPointerDevice fn_get_device,
    PFN_GetPointerDeviceProps fn_get_props,
    PFN_GetExtProp fn_ext,
    const PropUsageInfo *usages,
    int n_usages,
    UINT32 baseline_count
) {
    HANDLE hbad = NULL;
    CHECK(fn_init(PROP_PAGE_DIG, PROP_USAGE_TOUCHPAD, usages, (UINT32)n_usages, NULL, 3u, &hbad) == TRUE);
    CHECK(hbad != NULL);

    UINT32 total = 99u;
    CHECK(find_device_in_list(fn_get_devices, hbad, NULL, &total) == 0);
    CHECK(total == baseline_count);

    unsigned char pdi[POINTER_DEVICE_INFO_SIZE];
    memset(pdi, 0x66, sizeof(pdi));
    SetLastError(0u);
    CHECK(fn_get_device(hbad, pdi) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(all_bytes_eq(pdi, sizeof(pdi), 0x66u));

    UINT32 pcnt = 0u;
    SetLastError(0u);
    CHECK(fn_get_props(hbad, &pcnt, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    unsigned char ext[EXT_PROP_SIZE];
    memset(ext, 0x77, sizeof(ext));
    wr_u32(ext, 2u);
    SetLastError(0u);
    CHECK(fn_ext(hbad, ext) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(all_bytes_eq(ext + 4u, 16u, 0x77u));

    CHECK(fn_remove(hbad) == TRUE);
    return 0;
}

int main(void) {
    CHECK(sizeof(PropUsageInfo) == 32u);
    CHECK(sizeof(PropPointerDeviceInfo) == POINTER_DEVICE_INFO_SIZE);
    CHECK(sizeof(PropPointerDeviceProperty) == POINTER_DEVICE_PROP_SIZE);

    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserGetExtendedPointerDeviceProperty, PFN_GetExtProp);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);
    BIND(w32u, NtUserGetPointerDevices, PFN_GetPointerDevices);
    BIND(w32u, NtUserGetPointerDevice, PFN_GetPointerDevice);
    BIND(w32u, NtUserGetPointerDeviceProperties, PFN_GetPointerDeviceProps);
    BIND(w32u, NtUserGetPointerDeviceRects, PFN_GetPointerDeviceRects);
    BIND(w32u, NtUserGetPointerDeviceCursors, PFN_GetPointerDeviceCursors);
    BIND(w32u, NtUserGetPointerDeviceOrientation, PFN_GetPointerDeviceOrient);
    BIND(w32u, NtUserGetPointerDeviceInputSpace, PFN_GetPointerDeviceSpace);
    BIND(w32u, NtUserEnableTouchPad, PFN_EnableTouchPad);

    BIND(u32, GetPointerDevices, PFN_GetPointerDevices);
    BIND(u32, GetPointerDeviceProperties, PFN_GetPointerDeviceProps);
    BIND(u32, GetPointerDeviceRects, PFN_GetPointerDeviceRects);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSynthPointer);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySynthPointer);
    BIND(u32, SystemParametersInfoW, PFN_SystemParametersInfoW);
    BIND(u32, GetRawInputDeviceList, PFN_GetRawInputDeviceList);

    // No unproven user32!GetExtendedPointerDeviceProperty / #1850 export.
    CHECK(GetProcAddress(u32, "GetExtendedPointerDeviceProperty") == NULL);

    UINT32 baseline = 0u;
    CHECK(pGetPointerDevices(&baseline, NULL) == TRUE);

    // 1. Negative validation order: NULL property -> ERROR_INVALID_PARAMETER before handle check.
    SetLastError(0u);
    CHECK(pNtUserGetExtendedPointerDeviceProperty(NULL, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char scratch[EXT_PROP_SIZE];
    memset(scratch, 0x77, sizeof(scratch));
    wr_u32(scratch, 2u);
    SetLastError(0u);
    CHECK(pNtUserGetExtendedPointerDeviceProperty(NULL, scratch) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(all_bytes_eq(scratch + 4u, 16u, 0x77u));

    SetLastError(0u);
    CHECK(pNtUserGetExtendedPointerDeviceProperty(INVALID_HANDLE_VALUE, scratch) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(all_bytes_eq(scratch + 4u, 16u, 0x77u));

    SetLastError(0u);
    CHECK(pNtUserGetExtendedPointerDeviceProperty((HANDLE)(uintptr_t)0x5B00FFF0u, scratch) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(all_bytes_eq(scratch + 4u, 16u, 0x77u));

    // 2. Incomplete (0x0D/0x05) devices missing required HID usages must not enumerate
    //    and must be rejected by NtUserGetExtendedPointerDeviceProperty.
    {
        PropUsageInfo bad[8];
        int n = 0;

        // Missing Confidence (0x0D/0x47)
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 0, 1000);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }

        // Missing Contact Identifier (0x0D/0x51)
        n = 0;
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 0, 1000);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }

        // Missing Tip Switch (0x0D/0x42)
        n = 0;
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 0, 1000);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }

        // Missing buttons altogether
        n = 0;
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 0, 1000);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }

        // Invalid button combination: Button 1 + Button 2 without Button 3
        n = 0;
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 0, 1000);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN2, 0, 1);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }

        // Zero-span X axis (logicalMin == logicalMax)
        n = 0;
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_X, 500, 500);
        add_usage(bad, &n, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
        add_usage(bad, &n, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
        add_usage(bad, &n, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);
        if (check_incomplete_ptp_rejected(
                pNtUserInitializeInputDeviceInjection, pNtUserRemoveInjectionDevice,
                pGetPointerDevices, pNtUserGetPointerDevice, pGetPointerDeviceProperties,
                pNtUserGetExtendedPointerDeviceProperty, bad, n, baseline)) {
            return 1;
        }
    }

    // 3. Create two genuine guest Precision Touchpads (clickpad + discrete buttons).
    PropUsageInfo click_usages[8];
    int n_click = 0;
    add_usage(click_usages, &n_click, PROP_PAGE_GD, PROP_USAGE_X, 0, 1200);
    add_usage(click_usages, &n_click, PROP_PAGE_GD, PROP_USAGE_Y, 0, 800);
    add_usage(click_usages, &n_click, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
    add_usage(click_usages, &n_click, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
    add_usage(click_usages, &n_click, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 5);
    add_usage(click_usages, &n_click, PROP_PAGE_DIG, PROP_USAGE_CMAX, 1, 5);
    add_usage(click_usages, &n_click, PROP_PAGE_BTN, PROP_USAGE_BTN1, 0, 1);

    HANDLE h_ptp1 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
        PROP_PAGE_DIG, PROP_USAGE_TOUCHPAD, click_usages, (UINT32)n_click, NULL, 3u, &h_ptp1) == TRUE);
    CHECK(h_ptp1 != NULL);

    PropUsageInfo disc_usages[8];
    int n_disc = 0;
    add_usage(disc_usages, &n_disc, PROP_PAGE_GD, PROP_USAGE_X, 0, 1600);
    add_usage(disc_usages, &n_disc, PROP_PAGE_GD, PROP_USAGE_Y, 0, 900);
    add_usage(disc_usages, &n_disc, PROP_PAGE_DIG, PROP_USAGE_TIP, 0, 1);
    add_usage(disc_usages, &n_disc, PROP_PAGE_DIG, PROP_USAGE_CONF, 0, 1);
    add_usage(disc_usages, &n_disc, PROP_PAGE_DIG, PROP_USAGE_CID, 0, 4);
    add_usage(disc_usages, &n_disc, PROP_PAGE_DIG, PROP_USAGE_CMAX, 1, 4);
    add_usage(disc_usages, &n_disc, PROP_PAGE_BTN, PROP_USAGE_BTN2, 0, 1);
    add_usage(disc_usages, &n_disc, PROP_PAGE_BTN, PROP_USAGE_BTN3, 0, 1);

    HANDLE h_ptp2 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
        PROP_PAGE_DIG, PROP_USAGE_TOUCHPAD, disc_usages, (UINT32)n_disc, NULL, 3u, &h_ptp2) == TRUE);
    CHECK(h_ptp2 != NULL && h_ptp2 != h_ptp1);

    // Also create live synthetic touch + pen devices to verify coexistence & type-7 gating.
    HANDLE h_touch = pCreateSyntheticPointerDevice(PROP_PT_TOUCH, 2u, 3u);
    HANDLE h_pen   = pCreateSyntheticPointerDevice(PROP_PT_PEN, 1u, 3u);
    CHECK(h_touch != NULL && h_pen != NULL);

    // 4. Verify live enumeration & cross-API consistency for all four pointer devices.
    PropPointerDeviceInfo info1, info2, info_touch, info_pen;
    UINT32 total = 0u;
    CHECK(find_device_in_list(pGetPointerDevices, h_ptp1, &info1, &total) == 1);
    CHECK(total == baseline + 4u);
    CHECK(find_device_in_list(pNtUserGetPointerDevices, h_ptp2, &info2, NULL) == 1);
    CHECK(find_device_in_list(pGetPointerDevices, h_touch, &info_touch, NULL) == 1);
    CHECK(find_device_in_list(pGetPointerDevices, h_pen, &info_pen, NULL) == 1);

    CHECK(info1.pointerDeviceType == PROP_PDI_TOUCH_PAD);
    CHECK(info1.monitor == NULL && info1.displayOrientation == 0u && info1.maxActiveContacts == 5u);
    CHECK(info1.startingCursorId > 1u && info1.productString[0] != 0u);

    CHECK(info2.pointerDeviceType == PROP_PDI_TOUCH_PAD);
    CHECK(info2.monitor == NULL && info2.displayOrientation == 0u && info2.maxActiveContacts == 4u);
    CHECK(info2.startingCursorId > 1u && info2.startingCursorId != info1.startingCursorId);
    CHECK(info2.productString[0] != 0u);

    CHECK(info_touch.pointerDeviceType == PROP_PDI_TOUCH);
    CHECK(info_pen.pointerDeviceType == PROP_PDI_EXTERNAL_PEN);

    // Single-device query + properties + rects + cursors + orientation + input space.
    unsigned char single_raw[POINTER_DEVICE_INFO_SIZE + 2u];
    memset(single_raw, 0xB4, sizeof(single_raw));
    CHECK(pNtUserGetPointerDevice(h_ptp1, single_raw + 1u) == TRUE);
    CHECK(single_raw[0] == 0xB4u && single_raw[POINTER_DEVICE_INFO_SIZE + 1u] == 0xB4u);
    PropPointerDeviceInfo single_info;
    memcpy(&single_info, single_raw + 1u, sizeof(single_info));
    CHECK(single_info.device == h_ptp1 && single_info.pointerDeviceType == PROP_PDI_TOUCH_PAD && single_info.maxActiveContacts == 5u);

    unsigned char props_raw[8u * POINTER_DEVICE_PROP_SIZE + 2u];
    memset(props_raw, 0xC3, sizeof(props_raw));
    UINT32 prop_cnt = 2u;
    SetLastError(0u);
    CHECK(pGetPointerDeviceProperties(h_ptp1, &prop_cnt, props_raw + 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(prop_cnt == (UINT32)n_click);
    CHECK(all_bytes_eq(props_raw, sizeof(props_raw), 0xC3u));
    CHECK(pNtUserGetPointerDeviceProperties(h_ptp1, &prop_cnt, props_raw + 1u) == TRUE);
    CHECK(props_raw[0] == 0xC3u && props_raw[(size_t)n_click * POINTER_DEVICE_PROP_SIZE + 1u] == 0xC3u);
    PropPointerDeviceProperty p0;
    memcpy(&p0, props_raw + 1u, sizeof(p0));
    CHECK(p0.usagePageId == PROP_PAGE_GD && p0.usageId == PROP_USAGE_X && p0.logicalMin == 0 && p0.logicalMax == 1200);

    RECT dev_rc, disp_rc;
    memset(&dev_rc, 0, sizeof(dev_rc));
    memset(&disp_rc, 0, sizeof(disp_rc));
    CHECK(pGetPointerDeviceRects(h_ptp1, &dev_rc, &disp_rc) == TRUE);
    CHECK(pNtUserGetPointerDeviceRects(h_ptp2, &dev_rc, &disp_rc) == TRUE);

    UINT32 cur_cnt = 0u;
    CHECK(pNtUserGetPointerDeviceCursors(h_ptp1, &cur_cnt, NULL) == TRUE && cur_cnt == 1u);
    UINT32 orient = 77u;
    CHECK(pNtUserGetPointerDeviceOrientation(h_ptp1, &orient) == TRUE && orient == 0u);
    UINT64 space_luid = 0u;
    CHECK(pNtUserGetPointerDeviceInputSpace(h_ptp1, &space_luid) == TRUE);

    // 5. Positive extended properties for both genuine PTP devices (all IDs 0..=7, unaligned).
    if (verify_all_ide_extended_props(pNtUserGetExtendedPointerDeviceProperty, h_ptp1)) return 1;
    if (verify_all_ide_extended_props(pNtUserGetExtendedPointerDeviceProperty, h_ptp2)) return 1;

    // SPI_SETTOUCHPADPARAMETERS & NtUserEnableTouchPad do not overwrite per-device RCZ (50, 25).
    {
        uint32_t saved_v1[PROP_PTP_V1_SIZE / 4u];
        uint32_t mod_v1[PROP_PTP_V1_SIZE / 4u];
        memset(saved_v1, 0, sizeof(saved_v1));
        saved_v1[0] = 1u;
        CHECK(pSystemParametersInfoW(PROP_SPI_GET_PTP, PROP_PTP_V1_SIZE, saved_v1, 0u) == TRUE);
        memcpy(mod_v1, saved_v1, sizeof(mod_v1));
        mod_v1[9] = 35u;
        mod_v1[10] = 15u;
        CHECK(pSystemParametersInfoW(PROP_SPI_SET_PTP, PROP_PTP_V1_SIZE, mod_v1, 0u) == TRUE);
        CHECK(pNtUserEnableTouchPad(FALSE) == TRUE);

        unsigned char ext2[EXT_PROP_SIZE];
        memset(ext2, 0x5A, sizeof(ext2));
        wr_u32(ext2, 2u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, ext2) == TRUE);
        CHECK(rd_u32(ext2 + 4u) == 50u && rd_u32(ext2 + 8u) == 25u);
        CHECK(all_bytes_eq(ext2 + 12u, 8u, 0x5Au));

        CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);
        CHECK(pSystemParametersInfoW(PROP_SPI_SET_PTP, PROP_PTP_V1_SIZE, saved_v1, 0u) == TRUE);
    }

    // 6. Negative tests: out-of-range IDs, non-PTP pointer devices, raw mouse/kbd handles, NULL prop.
    {
        static const uint32_t bad_ids[5] = { 8u, 9u, 0x100u, 0x7FFFFFFFu, 0xFFFFFFFFu };
        for (size_t i = 0; i < 5u; i++) {
            unsigned char ext[EXT_PROP_SIZE];
            memset(ext, 0x88, sizeof(ext));
            wr_u32(ext, bad_ids[i]);
            SetLastError(0u);
            CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, ext) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK(all_bytes_eq(ext + 4u, 16u, 0x88u));
        }

        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        HANDLE non_ptp[2] = { h_touch, h_pen };
        for (size_t i = 0; i < 2u; i++) {
            for (uint32_t id = 0; id <= 8u; id++) {
                unsigned char ext[EXT_PROP_SIZE];
                memset(ext, 0x99, sizeof(ext));
                wr_u32(ext, id);
                SetLastError(0u);
                CHECK(pNtUserGetExtendedPointerDeviceProperty(non_ptp[i], ext) == FALSE);
                CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
                CHECK(all_bytes_eq(ext + 4u, 16u, 0x99u));
            }
        }

        // Live raw mouse/keyboard handles must fail with ERROR_INVALID_PARAMETER.
        UINT raw_cnt = 0u;
        CHECK(pGetRawInputDeviceList(NULL, &raw_cnt, (UINT)sizeof(PropRawInputDeviceList)) == 0u);
        if (raw_cnt > 0u) {
            PropRawInputDeviceList *raw_list = (PropRawInputDeviceList *)HeapAlloc(
                GetProcessHeap(), 0, (size_t)raw_cnt * sizeof(PropRawInputDeviceList));
            CHECK(raw_list != NULL);
            UINT got = pGetRawInputDeviceList(raw_list, &raw_cnt, (UINT)sizeof(PropRawInputDeviceList));
            CHECK(got != (UINT)-1);
            for (UINT i = 0; i < got; i++) {
                if (raw_list[i].dwType == 0u || raw_list[i].dwType == 1u) {
                    unsigned char ext[EXT_PROP_SIZE];
                    memset(ext, 0x44, sizeof(ext));
                    wr_u32(ext, 2u);
                    SetLastError(0u);
                    CHECK(pNtUserGetExtendedPointerDeviceProperty(raw_list[i].hDevice, ext) == FALSE);
                    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
                    CHECK(all_bytes_eq(ext + 4u, 16u, 0x44u));
                }
            }
            HeapFree(GetProcessHeap(), 0, raw_list);
        }
    }

    // 7. 16 KiB guard pages, PAGE_READONLY, PAGE_GUARD, straddling unaligned pointers & low address.
    {
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, (void *)(uintptr_t)0x1000u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        unsigned char *region = (unsigned char *)VirtualAlloc(
            NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        memset(region, 0xCC, PAGE_STRIDE);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);
        unsigned char *straddle_aligned = region + PAGE_STRIDE - 12u;
        unsigned char *straddle_unaligned = region + PAGE_STRIDE - 11u;
        wr_u32(straddle_aligned, 2u);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, straddle_aligned) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(all_bytes_eq(straddle_aligned + 4u, 8u, 0xCCu));

        memset(region + PAGE_STRIDE - 16u, 0xCC, 16u);
        wr_u32(straddle_unaligned, 2u);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, straddle_unaligned) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(all_bytes_eq(straddle_unaligned + 4u, 7u, 0xCCu));

        // Live non-PTP pointer device (touch) probes property first -> ERROR_NOACCESS on straddle.
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_touch, straddle_unaligned) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // PAGE_GUARD straddle -> ERROR_NOACCESS.
        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot) == TRUE);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, straddle_unaligned) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(all_bytes_eq(straddle_unaligned + 4u, 7u, 0xCCu));

        // PAGE_READONLY full 20-byte structs (aligned at +0 and non-overlapping unaligned at +33):
        // read succeeds, writeback faults -> ERROR_NOACCESS.
        memset(region, 0xDD, 64u);
        wr_u32(region, 2u);
        wr_u32(region + 33u, 2u);
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, region) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, region + 33u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    }

    // 8. Lifetime ends immediately with NtUserRemoveInjectionDevice / DestroySyntheticPointerDevice.
    CHECK(pNtUserRemoveInjectionDevice(h_ptp1) == TRUE);
    CHECK(find_device_in_list(pGetPointerDevices, h_ptp1, NULL, &total) == 0);
    CHECK(total == baseline + 3u);
    CHECK(find_device_in_list(pGetPointerDevices, h_ptp2, NULL, NULL) == 1);

    {
        unsigned char ext[EXT_PROP_SIZE];
        memset(ext, 0xEE, sizeof(ext));
        wr_u32(ext, 2u);
        SetLastError(0u);
        CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp1, ext) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(all_bytes_eq(ext + 4u, 16u, 0xEEu));

        SetLastError(0u);
        CHECK(pNtUserGetPointerDevice(h_ptp1, single_raw + 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        UINT32 pn = 0u;
        SetLastError(0u);
        CHECK(pGetPointerDeviceProperties(h_ptp1, &pn, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        CHECK(pGetPointerDeviceRects(h_ptp1, &dev_rc, &disp_rc) == FALSE);
        CHECK(pNtUserGetPointerDeviceCursors(h_ptp1, &cur_cnt, NULL) == FALSE);
        CHECK(pNtUserGetPointerDeviceOrientation(h_ptp1, &orient) == FALSE);
        CHECK(pNtUserGetPointerDeviceInputSpace(h_ptp1, &space_luid) == FALSE);
    }

    // Destroy second PTP via DestroySyntheticPointerDevice (routes through remove_input_device) + touch/pen.
    pDestroySyntheticPointerDevice(h_ptp2);
    pDestroySyntheticPointerDevice(h_touch);
    pDestroySyntheticPointerDevice(h_pen);

    CHECK(find_device_in_list(pGetPointerDevices, h_ptp2, NULL, &total) == 0);
    CHECK(total == baseline);
    SetLastError(0u);
    CHECK(pNtUserGetExtendedPointerDeviceProperty(h_ptp2, scratch) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    puts("PASS zero_prop315");
    return 0;
}
