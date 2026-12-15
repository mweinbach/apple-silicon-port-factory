// Verified Win64 dynamic guest test for win32u!NtUserSetFeatureReportResponse
// and the user32!SetFeatureReportResponse alias on
// genuine guest synthetic Precision Touchpads (win32u/ptp298.rs):
//   - win32u!NtUserSetFeatureReportResponse
//   - win32u!NtUserInitializeInputDeviceInjection / NtUserInjectDeviceInput / NtUserRemoveInjectionDevice
//   - win32u!NtUserGetPointerDevice / NtUserGetPointerDevices / user32!GetPointerDevices
//   - user32!SystemParametersInfoW (SPI_GETTOUCHPADPARAMETERS / SPI_SETTOUCHPADPARAMETERS)
//   - win32u!NtUserGetPrecisionTouchPadConfiguration / NtUserEnableTouchPad
//
// Retail Win64 evidence (reference-pexk4xyk/win32kbase.sys 10.0.26100.863):
//   - 0x1d6070..0x1d64a9 NtUserSetFeatureReportResponse (HANDLE, const INPUT_INJECTION_VALUE*, UINT32) -> BOOL
//   - 0x2559a3 SEH filter -> SetLastNtError (0x1024c4) -> ERROR_NOACCESS on misalignment/AV
//   - 0x1fa970..0x1faa61 RIMIDEResetPointerDeviceMaxCount (0x0D/0x55 contact max 1..=5 for PTP)
//   - 0x17fedc..0x17fee2 NtUserInjectDeviceInput first-report gate ([rim+0x10])
//   - Pad type 0x0D/0x59 writes internal pPointerDeviceInfo+0x3c0 (ETW telemetry only at
//     0x1b20f8 / 0xd1dfc, unobservable via Win32 APIs or input processing -> rejected)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE                 0x4000u
#define POINTER_DEVICE_INFO_SIZE    1080u

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif
#ifndef PAGE_GUARD
#define PAGE_GUARD                  0x100u
#endif

#define FEAT_PT_TOUCH               2u
#define FEAT_PT_PEN                 3u
#define FEAT_PDI_TOUCH_PAD          4u

#define FEAT_PAGE_GD                0x01u
#define FEAT_USAGE_X                0x30u
#define FEAT_USAGE_Y                0x31u
#define FEAT_PAGE_BTN               0x09u
#define FEAT_USAGE_BTN1             0x01u
#define FEAT_USAGE_BTN2             0x02u
#define FEAT_USAGE_BTN3             0x03u
#define FEAT_PAGE_DIG               0x0Du
#define FEAT_USAGE_TOUCHPAD         0x05u
#define FEAT_USAGE_TIP              0x42u
#define FEAT_USAGE_CONF             0x47u
#define FEAT_USAGE_CID              0x51u
#define FEAT_USAGE_CCOUNT           0x54u
#define FEAT_USAGE_CMAX             0x55u
#define FEAT_USAGE_PAD_TYPE         0x59u

#define FEAT_SPI_GET_PTP            0x00AEu
#define FEAT_SPI_SET_PTP            0x00AFu
#define FEAT_PTP_V0_SIZE            24u
#define FEAT_PTP_V1_SIZE            44u
#define FEAT_V1_SET_DEFAULT         0x000001BFu
#define FEAT_V0_F1_FOUR_PLUS        (1u << 5)

#define FEAT_WM_LBUTTONDOWN         0x0201u
#define FEAT_WM_RBUTTONDOWN         0x0204u
#define FEAT_WM_MOUSEWHEEL          0x020Au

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
} FeatUsageInfo;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} FeatInjectionValue;

typedef struct {
    DWORD    displayOrientation;
    HANDLE   device;
    DWORD    pointerDeviceType;
    HMONITOR monitor;
    UINT32   startingCursorId;
    USHORT   maxActiveContacts;
    WCHAR    productString[520];
} FeatPointerDeviceInfo;

typedef struct {
    HANDLE hDevice;
    DWORD  dwType;
} FeatRawInputDeviceList;

typedef BOOL    (WINAPI *PFN_SetFeatureReportResponse)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectDeviceInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_GetPointerDevices)(UINT32 *, void *);
typedef BOOL    (WINAPI *PFN_GetPointerDevice)(HANDLE, void *);
typedef HANDLE  (WINAPI *PFN_CreateSynthPointer)(UINT32, UINT32, UINT32);
typedef void    (WINAPI *PFN_DestroySynthPointer)(HANDLE);
typedef BOOL    (WINAPI *PFN_EnableTouchPad)(BOOL);
typedef BOOL    (WINAPI *PFN_GetPtpConfigV0)(void *);
typedef BOOL    (WINAPI *PFN_SystemParametersInfoW)(UINT, UINT, PVOID, UINT);
typedef UINT    (WINAPI *PFN_GetRawInputDeviceList)(void *, UINT *, UINT);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK feat_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void add_usage(FeatUsageInfo *arr, int *n, USHORT page, USHORT usage, INT32 lo, INT32 hi) {
    FeatUsageInfo *p = &arr[(*n)++];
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

static FeatInjectionValue mk_val(USHORT page, USHORT usage, INT32 value, USHORT index) {
    FeatInjectionValue v;
    memset(&v, 0, sizeof(v));
    v.page = page;
    v.usage = usage;
    v.value = value;
    v.index = index;
    return v;
}

static int query_device_contacts(
    PFN_GetPointerDevice fn_single,
    PFN_GetPointerDevices fn_list,
    HANDLE hdev,
    USHORT *out_contacts
) {
    FeatPointerDeviceInfo single;
    memset(&single, 0, sizeof(single));
    if (!fn_single(hdev, &single)) return 0;
    if (single.device != hdev || single.pointerDeviceType != FEAT_PDI_TOUCH_PAD) return 0;

    UINT32 count = 0u;
    if (!fn_list(&count, NULL) || count == 0u) return 0;
    size_t bytes = (size_t)count * POINTER_DEVICE_INFO_SIZE;
    unsigned char *buf = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, bytes);
    if (!buf) return 0;
    UINT32 filled = count;
    int matched = 0;
    if (fn_list(&filled, buf)) {
        for (UINT32 i = 0; i < filled; i++) {
            FeatPointerDeviceInfo info;
            memcpy(&info, buf + (size_t)i * POINTER_DEVICE_INFO_SIZE, sizeof(info));
            if (info.device == hdev &&
                info.pointerDeviceType == FEAT_PDI_TOUCH_PAD &&
                info.maxActiveContacts == single.maxActiveContacts) {
                matched = 1;
                break;
            }
        }
    }
    HeapFree(GetProcessHeap(), 0, buf);
    if (matched && out_contacts) {
        *out_contacts = single.maxActiveContacts;
    }
    return matched;
}

static int query_spi_contacts(
    PFN_SystemParametersInfoW fn_spi,
    PFN_GetPtpConfigV0 fn_v0,
    uint32_t *out_max,
    int *out_four_plus
) {
    uint32_t v1[FEAT_PTP_V1_SIZE / 4u];
    uint32_t v0[FEAT_PTP_V0_SIZE / 4u];
    memset(v1, 0, sizeof(v1));
    memset(v0, 0, sizeof(v0));
    v1[0] = 1u;
    v0[0] = 0u;
    if (!fn_spi(FEAT_SPI_GET_PTP, FEAT_PTP_V1_SIZE, v1, 0u)) return 0;
    if (!fn_v0(v0)) return 0;
    if (out_max) *out_max = v1[1];
    if (out_four_plus) *out_four_plus = ((v0[5] & FEAT_V0_F1_FOUR_PLUS) != 0u) ? 1 : 0;
    return 1;
}

static void drain_counts(
    PFN_PeekMessageW peek,
    PFN_DispatchMessageW dispatch,
    HWND hwnd,
    int *out_lbtn,
    int *out_rbtn,
    int *out_wheel
) {
    MSG m;
    int lb = 0, rb = 0, wh = 0;
    while (peek(&m, hwnd, 0u, 0u, PM_REMOVE)) {
        if (m.message == FEAT_WM_LBUTTONDOWN) lb++;
        else if (m.message == FEAT_WM_RBUTTONDOWN) rb++;
        else if (m.message == FEAT_WM_MOUSEWHEEL) wh++;
        dispatch(&m);
    }
    if (out_lbtn) *out_lbtn = lb;
    if (out_rbtn) *out_rbtn = rb;
    if (out_wheel) *out_wheel = wh;
}

int main(void) {
    CHECK(sizeof(FeatUsageInfo) == 32u);
    CHECK(sizeof(FeatInjectionValue) == 12u);
    CHECK(sizeof(FeatPointerDeviceInfo) == POINTER_DEVICE_INFO_SIZE);

    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetFeatureReportResponse, PFN_SetFeatureReportResponse);
    SetLastError(0);
    CHECK(!pNtUserSetFeatureReportResponse(NULL, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);
    BIND(w32u, NtUserGetPointerDevice, PFN_GetPointerDevice);
    BIND(w32u, NtUserGetPointerDevices, PFN_GetPointerDevices);
    BIND(w32u, NtUserEnableTouchPad, PFN_EnableTouchPad);
    BIND(w32u, NtUserGetPrecisionTouchPadConfiguration, PFN_GetPtpConfigV0);

    BIND(u32, GetPointerDevices, PFN_GetPointerDevices);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSynthPointer);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySynthPointer);
    BIND(u32, SystemParametersInfoW, PFN_SystemParametersInfoW);
    BIND(u32, GetRawInputDeviceList, PFN_GetRawInputDeviceList);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DispatchMessageW, PFN_DispatchMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    g_def_wndproc = pDefWindowProcW;

    // The retail alias is named; its ordinal varies between Windows versions.
    PFN_SetFeatureReportResponse pU32SetFeature =
        (PFN_SetFeatureReportResponse)(void *)GetProcAddress(u32, "SetFeatureReportResponse");

    UINT32 baseline = 0u;
    CHECK(pGetPointerDevices(&baseline, NULL) == TRUE);

    // Save current SPI V1 PTP parameters so we restore them cleanly at exit.
    uint32_t saved_v1[FEAT_PTP_V1_SIZE / 4u];
    memset(saved_v1, 0, sizeof(saved_v1));
    saved_v1[0] = 1u;
    CHECK(pSystemParametersInfoW(FEAT_SPI_GET_PTP, FEAT_PTP_V1_SIZE, saved_v1, 0u) == TRUE);

    // Build clickpad, discrete-button, and incomplete PTP usage sets.
    FeatUsageInfo click_usages[8];
    int n_click = 0;
    add_usage(click_usages, &n_click, FEAT_PAGE_GD, FEAT_USAGE_X, 0, 1000);
    add_usage(click_usages, &n_click, FEAT_PAGE_GD, FEAT_USAGE_Y, 0, 1000);
    add_usage(click_usages, &n_click, FEAT_PAGE_DIG, FEAT_USAGE_TIP, 0, 1);
    add_usage(click_usages, &n_click, FEAT_PAGE_DIG, FEAT_USAGE_CONF, 0, 1);
    add_usage(click_usages, &n_click, FEAT_PAGE_DIG, FEAT_USAGE_CID, 0, 5);
    add_usage(click_usages, &n_click, FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 1, 5);
    add_usage(click_usages, &n_click, FEAT_PAGE_BTN, FEAT_USAGE_BTN1, 0, 1);

    FeatUsageInfo disc_usages[8];
    int n_disc = 0;
    add_usage(disc_usages, &n_disc, FEAT_PAGE_GD, FEAT_USAGE_X, 0, 1000);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_GD, FEAT_USAGE_Y, 0, 1000);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_DIG, FEAT_USAGE_TIP, 0, 1);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_DIG, FEAT_USAGE_CONF, 0, 1);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_DIG, FEAT_USAGE_CID, 0, 4);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 1, 4);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_BTN, FEAT_USAGE_BTN2, 0, 1);
    add_usage(disc_usages, &n_disc, FEAT_PAGE_BTN, FEAT_USAGE_BTN3, 0, 1);

    FeatUsageInfo incomplete_usages[8];
    int n_inc = 0;
    add_usage(incomplete_usages, &n_inc, FEAT_PAGE_GD, FEAT_USAGE_X, 0, 1000);
    add_usage(incomplete_usages, &n_inc, FEAT_PAGE_GD, FEAT_USAGE_Y, 0, 1000);
    add_usage(incomplete_usages, &n_inc, FEAT_PAGE_DIG, FEAT_USAGE_TIP, 0, 1);
    add_usage(incomplete_usages, &n_inc, FEAT_PAGE_DIG, FEAT_USAGE_CID, 0, 5);
    add_usage(incomplete_usages, &n_inc, FEAT_PAGE_BTN, FEAT_USAGE_BTN1, 0, 1);

    HANDLE h_ptp1 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
        FEAT_PAGE_DIG, FEAT_USAGE_TOUCHPAD, click_usages, (UINT32)n_click, NULL, 3u, &h_ptp1) == TRUE);
    CHECK(h_ptp1 != NULL);

    HANDLE h_inc = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
        FEAT_PAGE_DIG, FEAT_USAGE_TOUCHPAD, incomplete_usages, (UINT32)n_inc, NULL, 3u, &h_inc) == TRUE);
    CHECK(h_inc != NULL);

    HANDLE h_touch = pCreateSyntheticPointerDevice(FEAT_PT_TOUCH, 2u, 3u);
    HANDLE h_pen   = pCreateSyntheticPointerDevice(FEAT_PT_PEN, 1u, 3u);
    CHECK(h_touch != NULL && h_pen != NULL);

    FeatInjectionValue valid_one = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 0);

    // 1. Count range validation (0, 8, UINT32_MAX) runs before pointer probe and handle check.
    {
        static const UINT32 bad_counts[3] = { 0u, 8u, 0xFFFFFFFFu };
        for (size_t i = 0; i < 3u; i++) {
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(NULL, NULL, bad_counts[i]) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(h_ptp1, &valid_one, bad_counts[i]) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }
        CHECK(pU32SetFeature != NULL);
        {
            SetLastError(0u);
            CHECK(pU32SetFeature(h_ptp1, &valid_one, 0u) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }
    }

    // 2. NULL, low address, and misaligned pointers fail with ERROR_NOACCESS before handle check.
    {
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(NULL, NULL, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, (const void *)(uintptr_t)0x1000u, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        uint32_t aligned_raw[8];
        unsigned char *base = (unsigned char *)aligned_raw;
        for (size_t off = 1u; off <= 3u; off++) {
            memcpy(base + off, &valid_one, sizeof(valid_one));
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(NULL, base + off, 1u) == FALSE);
            CHECK(GetLastError() == ERROR_NOACCESS);
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(h_ptp1, base + off, 1u) == FALSE);
            CHECK(GetLastError() == ERROR_NOACCESS);
        }
    }

    // 3. Invalid handles and live non-PTP devices (touch, pen, raw mouse/kbd, incomplete PTP) -> ERROR_INVALID_PARAMETER.
    {
        HANDLE bad_devs[6] = {
            NULL,
            INVALID_HANDLE_VALUE,
            (HANDLE)(uintptr_t)0x5B00FFF0u,
            h_touch,
            h_pen,
            h_inc
        };
        for (size_t i = 0; i < 6u; i++) {
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(bad_devs[i], &valid_one, 1u) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }

        UINT raw_cnt = 0u;
        CHECK(pGetRawInputDeviceList(NULL, &raw_cnt, (UINT)sizeof(FeatRawInputDeviceList)) == 0u);
        if (raw_cnt > 0u) {
            FeatRawInputDeviceList *raw_list = (FeatRawInputDeviceList *)HeapAlloc(
                GetProcessHeap(), 0, (size_t)raw_cnt * sizeof(FeatRawInputDeviceList));
            CHECK(raw_list != NULL);
            UINT got = pGetRawInputDeviceList(raw_list, &raw_cnt, (UINT)sizeof(FeatRawInputDeviceList));
            CHECK(got != (UINT)-1);
            for (UINT i = 0; i < got; i++) {
                if (raw_list[i].dwType == 0u || raw_list[i].dwType == 1u) {
                    SetLastError(0u);
                    CHECK(pNtUserSetFeatureReportResponse(raw_list[i].hDevice, &valid_one, 1u) == FALSE);
                    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
                }
            }
            HeapFree(GetProcessHeap(), 0, raw_list);
        }
    }

    // 4. Positive 0x55 contact max 1..=5 updates on sole live PTP before first report:
    //    verify LastError preservation, NtUserGetPointerDevice, GetPointerDevices,
    //    NtUserGetPointerDevices, SPI V1 maxSupportedContacts, and V0 fourPlusContacts.
    {
        static const INT32 seq[6] = { 1, 2, 3, 3, 4, 5 };
        for (size_t i = 0; i < 6u; i++) {
            FeatInjectionValue v = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, seq[i], 0);
            DWORD cookie = 0x32300000u + (DWORD)i;
            SetLastError(cookie);
            CHECK(pNtUserSetFeatureReportResponse(h_ptp1, &v, 1u) == TRUE);
            CHECK(GetLastError() == cookie);

            USHORT got_c = 0u;
            CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
            CHECK(got_c == (USHORT)seq[i]);
            CHECK(query_device_contacts(pNtUserGetPointerDevice, pNtUserGetPointerDevices, h_ptp1, &got_c));
            CHECK(got_c == (USHORT)seq[i]);

            uint32_t spi_max = 0u;
            int four_plus = -1;
            CHECK(query_spi_contacts(pSystemParametersInfoW, pNtUserGetPrecisionTouchPadConfiguration, &spi_max, &four_plus));
            CHECK(spi_max == (uint32_t)seq[i]);
            CHECK(four_plus == (seq[i] >= 4 ? 1 : 0));
        }

        {
            FeatInjectionValue v = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 0);
            SetLastError(0x3230BEEFu);
            CHECK(pU32SetFeature(h_ptp1, &v, 1u) == TRUE);
            CHECK(GetLastError() == 0x3230BEEFu);
            USHORT got_c = 0u;
            CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
            CHECK(got_c == 3u);
        }

        // Max valid count = 7: last valid entry wins.
        FeatInjectionValue seven[7] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 5, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 4, 1),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 2),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 3),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 1, 4),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 4, 5),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 5, 6),
        };
        SetLastError(0x32300077u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, seven, 7u) == TRUE);
        CHECK(GetLastError() == 0x32300077u);
        USHORT got_c = 0u;
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 5u);
    }

    // 5. Negative values, wrong pages/usages (including unobservable 0x59 pad type), and atomic rollback.
    {
        FeatInjectionValue bad_single[9] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 0, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, -1, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 6, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, INT32_MIN, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, INT32_MAX, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_PAD_TYPE, 0, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_PAD_TYPE, 1, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CCOUNT, 3, 0),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_CMAX, 3, 0),
        };
        for (size_t i = 0; i < 9u; i++) {
            SetLastError(0u);
            CHECK(pNtUserSetFeatureReportResponse(h_ptp1, &bad_single[i], 1u) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            USHORT got_c = 0u;
            CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
            CHECK(got_c == 5u);
        }

        FeatInjectionValue atomic_bad_range[2] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 6, 1),
        };
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, atomic_bad_range, 2u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        USHORT got_c = 0u;
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 5u);

        FeatInjectionValue atomic_bad_pad[2] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_PAD_TYPE, 0, 1),
        };
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, atomic_bad_pad, 2u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 5u);

        FeatInjectionValue atomic_seven_bad[7] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 1),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 4, 2),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 1, 3),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 4),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 5),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 0, 6),
        };
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, atomic_seven_bad, 7u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 5u);
    }

    // 6. 16 KiB guard pages: PAGE_NOACCESS straddle, PAGE_GUARD straddle, unaligned before guard,
    //    and positive PAGE_READONLY aligned input array.
    {
        unsigned char *region = (unsigned char *)VirtualAlloc(
            NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

        unsigned char *straddle_1 = region + PAGE_STRIDE - 8u;
        memcpy(straddle_1, &valid_one, 8u);
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, straddle_1, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        unsigned char *straddle_2 = region + PAGE_STRIDE - 20u;
        memcpy(straddle_2, &valid_one, sizeof(valid_one));
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, straddle_2, 2u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        unsigned char *unaligned_before_guard = region + PAGE_STRIDE - 13u;
        memcpy(unaligned_before_guard, &valid_one, sizeof(valid_one));
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, unaligned_before_guard, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot) == TRUE);
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, straddle_1, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        USHORT got_c = 0u;
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 5u);

        // Read-only aligned input buffer succeeds.
        FeatInjectionValue ro_arr[2] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 4, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 1, 1),
        };
        memcpy(region, ro_arr, sizeof(ro_arr));
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
        SetLastError(0x32301234u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, region, 2u) == TRUE);
        CHECK(GetLastError() == 0x32301234u);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &got_c));
        CHECK(got_c == 1u);

        CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    }

    // 7. Contact processing observability + permanent lockout after first NtUserInjectDeviceInput.
    {
        uint32_t test_v1[FEAT_PTP_V1_SIZE / 4u];
        memset(test_v1, 0, sizeof(test_v1));
        test_v1[0] = 1u;
        test_v1[4] = FEAT_V1_SET_DEFAULT;
        test_v1[5] = 0u; // MOST_SENSITIVE (0 ms AAP delay)
        test_v1[6] = 10u;
        test_v1[7] = 50u;
        test_v1[8] = 50u;
        CHECK(pSystemParametersInfoW(FEAT_SPI_SET_PTP, FEAT_PTP_V1_SIZE, test_v1, 0u) == TRUE);
        CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);

        HINSTANCE hinst = GetModuleHandleW(NULL);
        LPCWSTR kCls = L"ZeroFeature323Wnd";
        WNDCLASSEXW wc;
        memset(&wc, 0, sizeof(wc));
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = feat_wndproc;
        wc.hInstance = hinst;
        wc.lpszClassName = kCls;
        CHECK(pRegisterClassExW(&wc) != 0);

        HWND hwnd = pCreateWindowExW(
            0, kCls, L"feat323", WS_POPUP | WS_VISIBLE,
            40, 40, 400, 300, NULL, NULL, hinst, NULL);
        CHECK(hwnd != NULL);
        pSetFocus(hwnd);
        CHECK(pSetCursorPos(120, 120) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, NULL, NULL, NULL);

        // Add independent second discrete-button PTP device (initial max = 4).
        HANDLE h_ptp2 = NULL;
        CHECK(pNtUserInitializeInputDeviceInjection(
            FEAT_PAGE_DIG, FEAT_USAGE_TOUCHPAD, disc_usages, (UINT32)n_disc, NULL, 3u, &h_ptp2) == TRUE);
        CHECK(h_ptp2 != NULL && h_ptp2 != h_ptp1);

        USHORT c1 = 0u, c2 = 0u;
        uint32_t spi_max = 0u;
        int four_plus = -1;
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &c1) && c1 == 1u);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp2, &c2) && c2 == 4u);
        CHECK(query_spi_contacts(pSystemParametersInfoW, pNtUserGetPrecisionTouchPadConfiguration, &spi_max, &four_plus));
        CHECK(spi_max == 4u && four_plus == 1);

        FeatInjectionValue pan_start[6] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_TIP, 1, 0),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_X, 300, 0),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_Y, 300, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_TIP, 1, 1),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_X, 400, 1),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_Y, 300, 1),
        };
        FeatInjectionValue pan_down[6] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_TIP, 1, 0),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_X, 300, 0),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_Y, 340, 0),
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_TIP, 1, 1),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_X, 400, 1),
            mk_val(FEAT_PAGE_GD,  FEAT_USAGE_Y, 340, 1),
        };
        FeatInjectionValue f_up[1] = {
            mk_val(FEAT_PAGE_DIG, FEAT_USAGE_TIP, 0, 0),
        };

        // h_ptp1 (maxActiveContacts == 1): 2-finger tap clamps to 1 finger -> WM_LBUTTONDOWN only.
        int lb = 0, rb = 0, wh = 0;
        CHECK(pNtUserInjectDeviceInput(h_ptp1, pan_start, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp1, f_up, 1u) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, &lb, &rb, &wh);
        CHECK(lb >= 1 && rb == 0);

        // 2-finger pan on h_ptp1 clamps to 1 finger -> no WM_MOUSEWHEEL.
        CHECK(pNtUserInjectDeviceInput(h_ptp1, pan_start, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp1, pan_down, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp1, f_up, 1u) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, &lb, &rb, &wh);
        CHECK(wh == 0);

        // Post-first-report lockout on h_ptp1 -> ERROR_INVALID_PARAMETER, maxActiveContacts stays 1.
        FeatInjectionValue raise_five = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 5, 0);
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp1, &raise_five, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp1, &c1) && c1 == 1u);

        // h_ptp2 (no input yet): update to 2 contacts succeeds; 2-finger tap -> WM_RBUTTONDOWN,
        // 2-finger pan -> WM_MOUSEWHEEL; then h_ptp2 is locked out too.
        FeatInjectionValue set_two = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 2, 0);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp2, &set_two, 1u) == TRUE);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp2, &c2) && c2 == 2u);
        CHECK(query_spi_contacts(pSystemParametersInfoW, pNtUserGetPrecisionTouchPadConfiguration, &spi_max, &four_plus));
        CHECK(spi_max == 2u && four_plus == 0);

        CHECK(pSetCursorPos(120, 120) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, NULL, NULL, NULL);
        CHECK(pNtUserInjectDeviceInput(h_ptp2, pan_start, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp2, f_up, 1u) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, &lb, &rb, &wh);
        CHECK(rb >= 1);

        CHECK(pNtUserInjectDeviceInput(h_ptp2, pan_start, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp2, pan_down, 6u) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp2, f_up, 1u) == TRUE);
        drain_counts(pPeekMessageW, pDispatchMessageW, hwnd, &lb, &rb, &wh);
        CHECK(wh >= 1);

        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp2, &raise_five, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp2, &c2) && c2 == 2u);

        // First report received while touchpad is disabled still locks out feature report updates.
        HANDLE h_ptp3 = NULL;
        CHECK(pNtUserInitializeInputDeviceInjection(
            FEAT_PAGE_DIG, FEAT_USAGE_TOUCHPAD, click_usages, (UINT32)n_click, NULL, 3u, &h_ptp3) == TRUE);
        CHECK(h_ptp3 != NULL);
        FeatInjectionValue set_three = mk_val(FEAT_PAGE_DIG, FEAT_USAGE_CMAX, 3, 0);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp3, &set_three, 1u) == TRUE);
        CHECK(pNtUserEnableTouchPad(FALSE) == TRUE);
        CHECK(pNtUserInjectDeviceInput(h_ptp3, f_up, 1u) == TRUE);
        CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);
        SetLastError(0u);
        CHECK(pNtUserSetFeatureReportResponse(h_ptp3, &set_two, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        USHORT c3 = 0u;
        CHECK(query_device_contacts(pNtUserGetPointerDevice, pGetPointerDevices, h_ptp3, &c3) && c3 == 3u);

        CHECK(pNtUserRemoveInjectionDevice(h_ptp3) == TRUE);
        CHECK(pNtUserRemoveInjectionDevice(h_ptp2) == TRUE);
        CHECK(pDestroyWindow(hwnd) == TRUE);
        CHECK(pUnregisterClassW(kCls, hinst) == TRUE);
    }

    // 8. Removed PTP handle fails with ERROR_INVALID_PARAMETER; restore clean state.
    CHECK(pNtUserRemoveInjectionDevice(h_ptp1) == TRUE);
    SetLastError(0u);
    CHECK(pNtUserSetFeatureReportResponse(h_ptp1, &valid_one, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pNtUserRemoveInjectionDevice(h_inc) == TRUE);
    pDestroySyntheticPointerDevice(h_touch);
    pDestroySyntheticPointerDevice(h_pen);

    CHECK(pSystemParametersInfoW(FEAT_SPI_SET_PTP, FEAT_PTP_V1_SIZE, saved_v1, 0u) == TRUE);
    CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);

    UINT32 final_count = 99u;
    CHECK(pGetPointerDevices(&final_count, NULL) == TRUE);
    CHECK(final_count == baseline);

    puts("PASS zero_feature323");
    return 0;
}
