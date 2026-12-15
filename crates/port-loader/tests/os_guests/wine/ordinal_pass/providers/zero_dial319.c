// Dynamic Win64 guest verification for Interactive Control (Surface Dial /
// System Multi-Axis Controller) syscalls and verified USER32 -noname ordinal
// aliases (crates/win32-rt/src/misc/win32u/dial319.rs):
//   - win32u!NtUserAcquireInteractiveControlBackgroundAccess / user32!#2588
//   - win32u!NtUserGetInteractiveControlInfo                 / user32!#2589
//   - win32u!NtUserGetInteractiveControlDeviceInfo           / user32!#2590
//   - win32u!NtUserSetInteractiveControlFocus                / user32!#2592
//   - win32u!NtUserInteractiveControlQueryUsage              / user32!#2593
//   - win32u!NtUserGetInteractiveCtrlSupportedWaveforms      / user32!#2609
//   - Haptics (NtUserSendInteractiveControlHapticsReport / user32!#2591)
//     intentionally unsupported without a genuine guest output consumer.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#define PAGE_STRIDE                 0x4000u
#define DIAL_DEVINFO_SIZE           0x28u
#define DIAL_INFO_SIZE              0x1Cu
#define DIAL_DEFAULT_HIMETRIC       0x16A8u

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#define HID_PAGE_GD                 0x01u
#define HID_USAGE_IC                0x0Eu
#define HID_USAGE_X                 0x30u
#define HID_USAGE_Y                 0x31u
#define HID_USAGE_SLIDER            0x36u
#define HID_USAGE_DIAL              0x37u
#define HID_PAGE_BTN                0x09u
#define HID_PAGE_DIG                0x0Du
#define HID_USAGE_TOUCH             0x33u

#define WM_IC_TOUCH_DOWN            0x02E8u
#define WM_IC_TOUCH_UP              0x02E9u
#define WM_IC_GOTFOCUS              0x02EBu
#define WM_IC_LOSTFOCUS             0x02ECu
#define WM_IC_ROTATION              0x02EFu
#define WM_IC_BTN1_UP               0x02F0u
#define WM_IC_BTN1_DOWN             0x02F1u
#define WM_IC_CONTACT_ENTER         0x02F2u
#define WM_IC_CONTACT_EXIT          0x02F3u
#define DIAL_WM_MOUSEWHEEL          0x020Au
#define DIAL_MK_CONTROL             0x0008u

#define IC_STATE_TOUCH              0x01u
#define IC_STATE_ON_SCREEN          0x02u
#define IC_STATE_BTN1               0x04u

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
} DialUsageProperties;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} DialInputValue;

_Static_assert(sizeof(DialUsageProperties) == 32, "USAGE_PROPERTIES size");
_Static_assert(sizeof(DialInputValue) == 12, "INPUT_INJECTION_VALUE size");

typedef BOOL    (WINAPI *PFN_GetIcDeviceInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetWaveforms)(UINT32, void *, LONG *);
typedef BOOL    (WINAPI *PFN_GetIcInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_IcQueryUsage)(UINT32, USHORT, USHORT, USHORT, INT32 *);
typedef BOOL    (WINAPI *PFN_SetIcFocus)(UINT32, UINT32, HWND);
typedef BOOL    (WINAPI *PFN_AcquireIcBg)(UINT32, UINT32, HWND);
typedef BOOL    (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectDeviceInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK dial_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void add_prop(
    DialUsageProperties *arr,
    int *n,
    USHORT level,
    USHORT page,
    USHORT usage,
    INT32 lmin,
    INT32 lmax,
    USHORT unit,
    USHORT exp,
    INT32 pmin,
    INT32 pmax
) {
    DialUsageProperties *p = &arr[(*n)++];
    memset(p, 0, sizeof(*p));
    p->level = level;
    p->page = page;
    p->usage = usage;
    p->logicalMinimum = lmin;
    p->logicalMaximum = lmax;
    p->unit = unit;
    p->exponent = exp;
    p->count = 1;
    p->physicalMinimum = pmin;
    p->physicalMaximum = pmax;
}

static DialInputValue mk_val(USHORT page, USHORT usage, INT32 val) {
    DialInputValue v;
    v.page = page;
    v.usage = usage;
    v.value = val;
    v.index = 0;
    return v;
}

static uint32_t rd_u32(const unsigned char *buf, size_t off) {
    uint32_t v = 0;
    memcpy(&v, buf + off, 4);
    return v;
}

static int drain_find(
    PFN_PeekMessageW peek,
    HWND hwnd,
    UINT target_msg,
    WPARAM *out_wp,
    LPARAM *out_lp
) {
    MSG m;
    int hits = 0;
    while (peek(&m, hwnd, DIAL_WM_MOUSEWHEEL, 0x02f9u, PM_REMOVE)) {
        if (m.message == target_msg) {
            hits++;
            if (out_wp) *out_wp = m.wParam;
            if (out_lp) *out_lp = m.lParam;
        }
    }
    return hits;
}

static int drain_collect(
    PFN_PeekMessageW peek,
    HWND hwnd,
    MSG *out,
    int cap
) {
    MSG m;
    int n = 0;
    while (peek(&m, hwnd, DIAL_WM_MOUSEWHEEL, 0x02f9u, PM_REMOVE)) {
        if (n >= cap) return -1;
        out[n++] = m;
    }
    return n;
}

static int find_in(const MSG *arr, int n, UINT msg, WPARAM *wp, LPARAM *lp) {
    for (int i = 0; i < n; i++) {
        if (arr[i].message == msg) {
            if (wp) *wp = arr[i].wParam;
            if (lp) *lp = arr[i].lParam;
            return 1;
        }
    }
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserGetInteractiveControlDeviceInfo, PFN_GetIcDeviceInfo);
    BIND(w32u, NtUserGetInteractiveCtrlSupportedWaveforms, PFN_GetWaveforms);
    BIND(w32u, NtUserGetInteractiveControlInfo, PFN_GetIcInfo);
    BIND(w32u, NtUserInteractiveControlQueryUsage, PFN_IcQueryUsage);
    BIND(w32u, NtUserSetInteractiveControlFocus, PFN_SetIcFocus);
    BIND(w32u, NtUserAcquireInteractiveControlBackgroundAccess, PFN_AcquireIcBg);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);

    BIND_ORD(u32, 2588, pU32AcquireBg, PFN_AcquireIcBg);
    BIND_ORD(u32, 2589, pU32GetInfo, PFN_GetIcInfo);
    BIND_ORD(u32, 2590, pU32GetDevInfo, PFN_GetIcDeviceInfo);
    BIND_ORD(u32, 2592, pU32SetFocus, PFN_SetIcFocus);
    BIND_ORD(u32, 2593, pU32QueryUsage, PFN_IcQueryUsage);
    BIND_ORD(u32, 2609, pU32Waveforms, PFN_GetWaveforms);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    g_def_wndproc = pDefWindowProcW;

    // 1. Verify haptics stays unsupported and private ordinals remain -noname.
    CHECK(GetProcAddress(w32u, "NtUserSendInteractiveControlHapticsReport") != NULL);
    CHECK(GetProcAddress(u32, MAKEINTRESOURCEA(2591)) != NULL);
    CHECK(GetProcAddress(u32, "AcquireInteractiveControlBackgroundAccess") == NULL);
    CHECK(GetProcAddress(u32, "GetInteractiveControlInfo") == NULL);
    CHECK(GetProcAddress(u32, "GetInteractiveControlDeviceInfo") == NULL);
    CHECK(GetProcAddress(u32, "SendInteractiveControlHapticsReport") == NULL);
    CHECK(GetProcAddress(u32, "SetInteractiveControlFocus") == NULL);
    CHECK(GetProcAddress(u32, "InteractiveControlQueryUsage") == NULL);
    CHECK(GetProcAddress(u32, "#2588") == NULL);
    CHECK(GetProcAddress(u32, "#2589") == NULL);
    CHECK(GetProcAddress(u32, "#2590") == NULL);
    CHECK(GetProcAddress(u32, "#2591") == NULL);
    CHECK(GetProcAddress(u32, "#2592") == NULL);
    CHECK(GetProcAddress(u32, "#2593") == NULL);
    CHECK(GetProcAddress(u32, "#2609") == NULL);
    CHECK(GetProcAddress(u32, "GetInteractiveCtrlSupportedWaveforms") == NULL);
    CHECK(!pNtUserGetInteractiveCtrlSupportedWaveforms(1, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 2. Negative validation: NULL, zero-id, invalid HWND, bad message range, alignment.
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32GetDevInfo(1u, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) unsigned char info_buf[DIAL_INFO_SIZE];
    memset(info_buf, 0xA5, sizeof(info_buf));
    CHECK(pNtUserGetInteractiveControlInfo(0u, info_buf) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32GetInfo(0u, info_buf) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserGetInteractiveControlInfo(0x00010001u, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    for (size_t i = 0; i < sizeof(info_buf); i++) {
        CHECK(info_buf[i] == 0xA5u);
    }

    CHECK(pNtUserInteractiveControlQueryUsage(0x00010001u, 0u, HID_PAGE_GD, HID_USAGE_DIAL, NULL) == FALSE
          && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32QueryUsage(0x00010001u, 0u, HID_PAGE_GD, HID_USAGE_DIAL, NULL) == FALSE
          && GetLastError() == ERROR_NOACCESS);

    HWND bogus_hwnd = (HWND)(uintptr_t)0x12345678u;
    CHECK(pNtUserSetInteractiveControlFocus(0u, 0u, bogus_hwnd) == FALSE
          && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pU32SetFocus(0u, 0u, bogus_hwnd) == FALSE
          && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // ValidateHwnd runs BEFORE message range validation (retail 0x263406..0x26344b).
    CHECK(pNtUserAcquireInteractiveControlBackgroundAccess(0u, 0x0100u, bogus_hwnd) == FALSE
          && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pU32AcquireBg(0u, 0x02E7u, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32AcquireBg(0u, 0x02FAu, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    // Win64 4-byte alignment checks on GetDeviceInfo & GetInfo.
    unsigned char unaligned[DIAL_DEVINFO_SIZE + 8];
    memset(unaligned, 0x5A, sizeof(unaligned));
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32GetDevInfo(1u, unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pNtUserGetInteractiveControlInfo(0x00010001u, unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32GetInfo(0x00010001u, unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    for (size_t i = 0; i < sizeof(unaligned); i++) {
        CHECK(unaligned[i] == 0x5Au);
    }

    // 3. 16 KiB (0x4000) guard page probes (PAGE_NOACCESS straddle + PAGE_READONLY).
    unsigned char *guard_pages = (unsigned char *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    unsigned char *second_page = guard_pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(second_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);
    LONG wave_bytes = 8;
    CHECK(!pU32Waveforms(1, second_page - 4, &wave_bytes));
    CHECK(GetLastError() == ERROR_NOACCESS && wave_bytes == 8);
    CHECK(!pU32Waveforms(1, NULL, (LONG *)(void *)second_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, second_page - 16) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pNtUserGetInteractiveControlInfo(0x00010001u, second_page - 12) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pNtUserInteractiveControlQueryUsage(
              0x00010001u, 0u, HID_PAGE_GD, HID_USAGE_DIAL, (INT32 *)(void *)(second_page - 2)) == FALSE
          && GetLastError() == ERROR_NOACCESS);

    CHECK(VirtualProtect(second_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
    CHECK(pU32GetDevInfo(1u, second_page) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32GetInfo(0x00010001u, second_page) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32QueryUsage(0x00010001u, 0u, HID_PAGE_GD, HID_USAGE_DIAL, (INT32 *)(void *)second_page) == FALSE
          && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);

    // Missing device/report preserves caller LastError and output canary.
    _Alignas(4) unsigned char dev_buf[DIAL_DEVINFO_SIZE];
    memset(dev_buf, 0xCC, sizeof(dev_buf));
    SetLastError(0x31900001u);
    CHECK(!pU32Waveforms(1, NULL, &wave_bytes));
    CHECK(GetLastError() == 0x31900001u && wave_bytes == 8);
    CHECK(pNtUserGetInteractiveControlDeviceInfo(99u, dev_buf) == FALSE && GetLastError() == 0x31900001u);
    CHECK(pNtUserGetInteractiveControlInfo(0x00010063u, info_buf) == FALSE && GetLastError() == 0x31900001u);
    INT32 q_canary = 0x11223344;
    CHECK(pNtUserInteractiveControlQueryUsage(0x00010063u, 0u, HID_PAGE_GD, HID_USAGE_DIAL, &q_canary) == FALSE
          && GetLastError() == 0x31900001u);
    CHECK(q_canary == 0x11223344);

    // 4. Required dial+button capabilities check and 5-device cap.
    DialUsageProperties bad_dial_only[1];
    int n_bad = 0;
    add_prop(bad_dial_only, &n_bad, 1u, HID_PAGE_GD, HID_USAGE_DIAL, -100, 100, 0x14u, 0x0Eu, -100, 100);
    HANDLE h_bad1 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(HID_PAGE_GD, HID_USAGE_IC, bad_dial_only, 1u, NULL, 3u, &h_bad1) == TRUE);
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, dev_buf) == FALSE);
    CHECK(pNtUserRemoveInjectionDevice(h_bad1) == TRUE);

    DialUsageProperties bad_btn_only[1];
    n_bad = 0;
    add_prop(bad_btn_only, &n_bad, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);
    HANDLE h_bad2 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(HID_PAGE_GD, HID_USAGE_IC, bad_btn_only, 1u, NULL, 3u, &h_bad2) == TRUE);
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, dev_buf) == FALSE);
    CHECK(pNtUserRemoveInjectionDevice(h_bad2) == TRUE);

    DialUsageProperties valid_props[7];
    int n_valid = 0;
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_GD, HID_USAGE_DIAL, -3600, 3600, 0x14u, 0x0Eu, -3600, 3600);
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_BTN, 2u, 0, 1, 0u, 0u, 0, 1);
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_GD, HID_USAGE_X, 0, 2000, 0u, 0u, 0, 2000);
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_GD, HID_USAGE_Y, 0, 2000, 0u, 0u, 0, 2000);
    add_prop(valid_props, &n_valid, 1u, HID_PAGE_DIG, HID_USAGE_TOUCH, 0, 1, 0u, 0u, 0, 1);
    add_prop(valid_props, &n_valid, 2u, HID_PAGE_GD, HID_USAGE_SLIDER, 0, 100, 0u, 0u, 0, 1000);

    // Fill all 5 retail Interactive Control slots, verify 6th is not attached.
    HANDLE devs[6] = { NULL, NULL, NULL, NULL, NULL, NULL };
    for (uint32_t i = 0; i < 5u; i++) {
        CHECK(pNtUserInitializeInputDeviceInjection(
                  HID_PAGE_GD, HID_USAGE_IC, valid_props, (UINT32)n_valid, NULL, 3u, &devs[i]) == TRUE);
        memset(dev_buf, 0, sizeof(dev_buf));
        SetLastError(0x31900002u);
        CHECK(pU32GetDevInfo(i + 1u, dev_buf) == TRUE && GetLastError() == 0x31900002u);
        CHECK(rd_u32(dev_buf, 0x00u) == i + 1u);
        CHECK(rd_u32(dev_buf, 0x04u) == 0u);
        CHECK(rd_u32(dev_buf, 0x08u) == 0u);
        CHECK(rd_u32(dev_buf, 0x0Cu) == DIAL_DEFAULT_HIMETRIC);
        CHECK(rd_u32(dev_buf, 0x10u) == DIAL_DEFAULT_HIMETRIC);
        CHECK(rd_u32(dev_buf, 0x14u) == 2u);
        CHECK(rd_u32(dev_buf, 0x18u) == 1u);
        CHECK(rd_u32(dev_buf, 0x1Cu) == 0u);
        CHECK(rd_u32(dev_buf, 0x20u) == 1u);
        CHECK(rd_u32(dev_buf, 0x24u) == 0u);
        // The high word may contain an input report ID. This query uses
        // LOWORD only, unlike GetInteractiveControlDeviceInfo.
        uint32_t waves[2] = {0x12345678u, 0xabcdef01u};
        wave_bytes = sizeof(waves);
        CHECK(pNtUserGetInteractiveCtrlSupportedWaveforms(0x10000u | (i + 1u), waves, &wave_bytes));
        CHECK(wave_bytes == 0 && GetLastError() == 0x31900002u);
        CHECK(waves[0] == 0x12345678u && waves[1] == 0xabcdef01u);
        wave_bytes = -1;
        CHECK(pU32Waveforms(i + 1u, NULL, &wave_bytes) && wave_bytes == 0);
    }
    CHECK(pNtUserInitializeInputDeviceInjection(
              HID_PAGE_GD, HID_USAGE_IC, valid_props, (UINT32)n_valid, NULL, 3u, &devs[5]) == TRUE);
    CHECK(pNtUserGetInteractiveControlDeviceInfo(6u, dev_buf) == FALSE);
    for (int i = 5; i >= 1; i--) {
        CHECK(pNtUserRemoveInjectionDevice(devs[i]) == TRUE);
    }
    CHECK(pNtUserGetInteractiveControlDeviceInfo(2u, dev_buf) == FALSE);
    // Device 1 (devs[0]) remains live.
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, dev_buf) == TRUE);

    // 5. Create two guest windows for genuine focus, background-access & promotion routing.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = dial_wndproc;
    wc.lpszClassName = L"ZeroDial319Wnd";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd_a = pCreateWindowExW(
        0u, L"ZeroDial319Wnd", L"A", WS_POPUP | WS_VISIBLE,
        20, 20, 220, 180, NULL, NULL, NULL, NULL);
    HWND hwnd_b = pCreateWindowExW(
        0u, L"ZeroDial319Wnd", L"B", WS_POPUP | WS_VISIBLE,
        260, 20, 220, 180, NULL, NULL, NULL, NULL);
    CHECK(hwnd_a != NULL && hwnd_b != NULL);
    drain_find(pPeekMessageW, hwnd_a, 0u, NULL, NULL);
    drain_find(pPeekMessageW, hwnd_b, 0u, NULL, NULL);

    // Set direct app focus (promotion_type = 0) on window A via user32!#2592.
    SetLastError(0x31900003u);
    CHECK(pU32SetFocus(1u, 0u, hwnd_a) == TRUE && GetLastError() == 0x31900003u);
    WPARAM got_wp = 0;
    LPARAM got_lp = -1;
    CHECK(drain_find(pPeekMessageW, hwnd_a, WM_IC_GOTFOCUS, &got_wp, &got_lp) == 1);
    CHECK((got_wp & 0xFFFFu) == 1u && got_lp == 0);

    // Focus-only snapshot has no raw HID report -> QueryUsage returns FALSE.
    INT32 dummy = 77;
    CHECK(pU32QueryUsage((UINT32)got_wp, 0u, HID_PAGE_GD, HID_USAGE_DIAL, &dummy) == FALSE);
    CHECK(dummy == 77);

    // Inject genuine report into device 1: rotation +150, btn1 down, (320, 480), touch 1, slider 42.
    DialInputValue r1[6];
    r1[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 150);
    r1[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    r1[2] = mk_val(HID_PAGE_GD, HID_USAGE_X, 320);
    r1[3] = mk_val(HID_PAGE_GD, HID_USAGE_Y, 480);
    r1[4] = mk_val(HID_PAGE_DIG, HID_USAGE_TOUCH, 1);
    r1[5] = mk_val(HID_PAGE_GD, HID_USAGE_SLIDER, 42);
    CHECK(pNtUserInjectDeviceInput(devs[0], r1, 6u) == TRUE);

    MSG batch[32];
    int n_a = drain_collect(pPeekMessageW, hwnd_a, batch, 32);
    WPARAM rot_wp = 0, btn_wp = 0, ent_wp = 0;
    LPARAM rot_lp = 0, btn_lp = 0, ent_lp = 0;
    CHECK(find_in(batch, n_a, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 150);
    CHECK(find_in(batch, n_a, WM_IC_BTN1_DOWN, &btn_wp, &btn_lp) == 1);
    CHECK(btn_lp == 1 && btn_wp == rot_wp);
    CHECK(find_in(batch, n_a, WM_IC_TOUCH_DOWN, NULL, NULL) == 1);
    CHECK(find_in(batch, n_a, WM_IC_CONTACT_ENTER, &ent_wp, &ent_lp) == 1);
    CHECK(ent_lp == (LPARAM)((480u << 16) | 320u));

    // Query 28-byte INTERACTIVE_CONTROL_INFO via user32!#2589.
    memset(info_buf, 0, sizeof(info_buf));
    SetLastError(0x31900004u);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE && GetLastError() == 0x31900004u);
    CHECK(rd_u32(info_buf, 0x00u) == 0u);
    CHECK(rd_u32(info_buf, 0x04u) == 320u);
    CHECK(rd_u32(info_buf, 0x08u) == 480u);
    CHECK(rd_u32(info_buf, 0x0Cu) == 320u);
    CHECK(rd_u32(info_buf, 0x10u) == 480u);
    CHECK(rd_u32(info_buf, 0x14u) == (IC_STATE_TOUCH | IC_STATE_ON_SCREEN | IC_STATE_BTN1));
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 150);

    // QueryUsage via user32!#2593 with odd-aligned writable output + sentinels,
    // exact collection (2), wildcard collection (0), and wrong collection (1).
    unsigned char odd_q[8];
    memset(odd_q, 0xAA, sizeof(odd_q));
    CHECK(pU32QueryUsage((UINT32)rot_wp, 2u, HID_PAGE_GD, HID_USAGE_SLIDER, (INT32 *)(void *)(odd_q + 1)) == TRUE);
    INT32 scaled_slider = 0;
    memcpy(&scaled_slider, odd_q + 1, 4);
    CHECK(scaled_slider == 420); // 42 mapped from 0..100 -> 0..1000
    CHECK(odd_q[0] == 0xAAu && odd_q[5] == 0xAAu);

    INT32 wildcard_val = 0;
    CHECK(pNtUserInteractiveControlQueryUsage((UINT32)rot_wp, 0u, HID_PAGE_GD, HID_USAGE_SLIDER, &wildcard_val) == TRUE);
    CHECK(wildcard_val == 420);
    CHECK(pNtUserInteractiveControlQueryUsage((UINT32)rot_wp, 1u, HID_PAGE_GD, HID_USAGE_SLIDER, &wildcard_val) == FALSE);
    CHECK(wildcard_val == 420);

    // 6. Selective background access on window B for rotation (0x02EF) only.
    CHECK(pU32AcquireBg(1u, WM_IC_ROTATION, hwnd_b) == TRUE);

    // Non-matching button release (0x02F0) + contact exit (0x02F3) stays on A.
    DialInputValue r2[1];
    r2[0] = mk_val(HID_PAGE_BTN, 1u, 0);
    CHECK(pNtUserInjectDeviceInput(devs[0], r2, 1u) == TRUE);
    n_a = drain_collect(pPeekMessageW, hwnd_a, batch, 32);
    LPARAM exit_lp = 0;
    CHECK(find_in(batch, n_a, WM_IC_BTN1_UP, NULL, NULL) == 1);
    CHECK(find_in(batch, n_a, WM_IC_TOUCH_UP, NULL, NULL) == 1);
    CHECK(find_in(batch, n_a, WM_IC_CONTACT_EXIT, NULL, &exit_lp) == 1);
    CHECK(exit_lp == (LPARAM)((480u << 16) | 320u));
    CHECK(drain_collect(pPeekMessageW, hwnd_b, batch, 32) == 0);

    // Matching rotation (0x02EF) promotes B: A gets LOSTFOCUS, B gets GOTFOCUS + ROTATION.
    DialInputValue r3[1];
    r3[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, -90);
    CHECK(pNtUserInjectDeviceInput(devs[0], r3, 1u) == TRUE);
    CHECK(drain_find(pPeekMessageW, hwnd_a, WM_IC_LOSTFOCUS, NULL, NULL) == 1);
    int n_b = drain_collect(pPeekMessageW, hwnd_b, batch, 32);
    LPARAM b_rot_lp = 0;
    CHECK(find_in(batch, n_b, WM_IC_GOTFOCUS, NULL, NULL) == 1);
    CHECK(find_in(batch, n_b, WM_IC_ROTATION, NULL, &b_rot_lp) == 1);
    CHECK(b_rot_lp == -90);

    // 7. Promotion modes 1 (scroll) and 2 (zoom): raw 0x02EF suppressed, WM_MOUSEWHEEL synthesized.
    CHECK(pNtUserAcquireInteractiveControlBackgroundAccess(1u, 0u, NULL) == TRUE);
    CHECK(pNtUserSetInteractiveControlFocus(1u, 1u, hwnd_b) == TRUE);
    pSetFocus(hwnd_b);
    pSetCursorPos(300, 60);
    drain_collect(pPeekMessageW, hwnd_b, batch, 32);

    DialInputValue r4[1];
    r4[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 30);
    CHECK(pNtUserInjectDeviceInput(devs[0], r4, 1u) == TRUE);
    n_b = drain_collect(pPeekMessageW, hwnd_b, batch, 32);
    WPARAM wh_wp = 0;
    CHECK(find_in(batch, n_b, WM_IC_ROTATION, NULL, NULL) == 0);
    CHECK(find_in(batch, n_b, DIAL_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & DIAL_MK_CONTROL) == 0u);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == -120);

    CHECK(pNtUserSetInteractiveControlFocus(1u, 2u, hwnd_b) == TRUE);
    DialInputValue r5[1];
    r5[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 45);
    CHECK(pNtUserInjectDeviceInput(devs[0], r5, 1u) == TRUE);
    n_b = drain_collect(pPeekMessageW, hwnd_b, batch, 32);
    CHECK(find_in(batch, n_b, WM_IC_ROTATION, NULL, NULL) == 0);
    CHECK(find_in(batch, n_b, DIAL_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & DIAL_MK_CONTROL) != 0u);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);

    // 8. Window destruction and device teardown leave no dangling state.
    CHECK(pDestroyWindow(hwnd_b) == TRUE);
    CHECK(pDestroyWindow(hwnd_a) == TRUE);
    CHECK(pUnregisterClassW(L"ZeroDial319Wnd", NULL) == TRUE);
    CHECK(pNtUserSetInteractiveControlFocus(1u, 0u, hwnd_b) == FALSE
          && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pNtUserRemoveInjectionDevice(devs[0]) == TRUE);
    CHECK(pNtUserGetInteractiveControlDeviceInfo(1u, dev_buf) == FALSE);
    wave_bytes = 16;
    CHECK(!pU32Waveforms(1, NULL, &wave_bytes) && wave_bytes == 16);

    printf("PASS zero_dial319\n");
    return 0;
}
