// Verified Win64 dynamic guest test for Precision Touchpad configuration,
// enablement, and genuine guest device/input processing (win32u/ptp298.rs +
// user32 #2544/#2548/#2549 + SPI_GET/SETTOUCHPADPARAMETERS 0xAE/0xAF):
//   - win32u!NtUserEnableTouchPad
//   - win32u!NtUserGetPrecisionTouchPadConfiguration
//   - win32u!NtUserSetPrecisionTouchPadConfiguration
//   - user32!#2544 (-noname EnableTouchPad)
//   - user32!#2548 (-noname GetPrecisionTouchPadConfiguration)
//   - user32!#2549 (-noname SetPrecisionTouchPadConfiguration)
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

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_CALL_NOT_IMPLEMENTED
#define ERROR_CALL_NOT_IMPLEMENTED 120u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_CHILD_MUST_BE_VOLATILE
#define ERROR_CHILD_MUST_BE_VOLATILE 1021u
#endif

#define PTP_SPI_GET 0x00AEu
#define PTP_SPI_SET 0x00AFu
#define PTP_V0_SIZE 24u
#define PTP_V1_SIZE 44u

#define PTP_WM_SETTINGCHANGE 0x001Au
#define PTP_WM_INPUT         0x00FFu
#define PTP_WM_LBUTTONDOWN   0x0201u
#define PTP_WM_LBUTTONUP     0x0202u
#define PTP_WM_RBUTTONDOWN   0x0204u
#define PTP_WM_RBUTTONUP     0x0205u
#define PTP_WM_MOUSEWHEEL    0x020Au
#define PTP_MK_CONTROL       0x0008u

#define PTP_V1_ST_PRESENT       (1u << 0)
#define PTP_V1_ST_EXT_MOUSE     (1u << 2)
#define PTP_V1_ST_ENABLED       (1u << 3)
#define PTP_V1_ST_ACTIVE        (1u << 4)
#define PTP_V1_ST_FB_SUPP       (1u << 5)
#define PTP_V1_ST_CF_SUPP       (1u << 6)

#define PTP_V1_SET_ALLOW_MOUSE  (1u << 0)
#define PTP_V1_SET_FB_ENABLED   (1u << 1)
#define PTP_V1_SET_TAP          (1u << 2)
#define PTP_V1_SET_TAP_DRAG     (1u << 3)
#define PTP_V1_SET_TWO_FINGER   (1u << 4)
#define PTP_V1_SET_RIGHT_ZONE   (1u << 5)
#define PTP_V1_SET_HONOR_ACCEL  (1u << 6)
#define PTP_V1_SET_PAN          (1u << 7)
#define PTP_V1_SET_ZOOM         (1u << 8)
#define PTP_V1_SET_SCROLL_DIR   (1u << 9)
#define PTP_V1_SET_DEFAULT      0x000001BFu

#define PTP_V0_F0_ENABLED       (1u << 0)
#define PTP_V0_F0_SCROLL_DIR    (1u << 3)
#define PTP_V0_F0_PRESENT       (1u << 6)
#define PTP_V0_F0_PAN           (1u << 7)
#define PTP_V0_F0_ZOOM          (1u << 8)
#define PTP_V0_F0_TAP           (1u << 9)
#define PTP_V0_F0_TWO_FINGER    (1u << 10)

#define PTP_V0_F1_ALLOW_MOUSE   (1u << 0)
#define PTP_V0_F1_RIGHT_ZONE    (1u << 1)
#define PTP_V0_F1_TAP_DRAG      (1u << 2)
#define PTP_V0_F1_ACTIVE        (1u << 3)
#define PTP_V0_F1_EXT_MOUSE     (1u << 4)
#define PTP_V0_F1_FOUR_PLUS     (1u << 5)
#define PTP_V0_F1_FB_SUPP       (1u << 7)
#define PTP_V0_F1_FB_ENABLED    (1u << 24)
#define PTP_V0_F1_CF_SUPP       (1u << 25)

#define PTP_PAGE_GD             0x01u
#define PTP_USAGE_X             0x30u
#define PTP_USAGE_Y             0x31u
#define PTP_PAGE_BTN            0x09u
#define PTP_USAGE_BTN1          0x01u
#define PTP_PAGE_DIG            0x0Du
#define PTP_USAGE_TOUCHPAD      0x05u
#define PTP_USAGE_PRESSURE      0x30u
#define PTP_USAGE_TIP           0x42u
#define PTP_USAGE_CONF          0x47u
#define PTP_USAGE_CID           0x51u
#define PTP_USAGE_CMAX          0x55u
#define PTP_PAGE_HAPTICS        0x0Eu

#define PTP_RIDEV_INPUTSINK     0x00000100u
#define PTP_RIDEV_REMOVE        0x00000001u
#define PTP_IMDT_MOUSE          2u
#define PTP_IMDT_TOUCHPAD       16u
#define PTP_IMO_INJECTED        2u
#define PTP_INPUT_SIZE          40u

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
} PtpUsageProperties;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} PtpInputValue;

typedef struct {
    USHORT usUsagePage;
    USHORT usUsage;
    DWORD  dwFlags;
    HWND   hwndTarget;
} PtpRawInputDevice;

typedef BOOL    (WINAPI *PFN_EnableTouchPad)(BOOL);
typedef BOOL    (WINAPI *PFN_GetPtpConfig)(void *);
typedef BOOL    (WINAPI *PFN_SetPtpConfig)(void *);
typedef BOOL    (WINAPI *PFN_SystemParametersInfoW)(UINT, UINT, PVOID, UINT);
typedef BOOL    (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectDeviceInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_RegisterTouchPadCapable)(BOOL);
typedef BOOL    (WINAPI *PFN_GetCurrentInputMessageSource)(UINT32 *);
typedef BOOL    (WINAPI *PFN_RegisterRawInputDevices)(const void *, UINT, UINT);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef BOOL    (WINAPI *PFN_GetCursorPos)(POINT *);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef UINT    (WINAPI *PFN_SendInput)(UINT, const void *, int);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_IsWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LONG    (WINAPI *PFN_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *PFN_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *PFN_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG    (WINAPI *PFN_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *PFN_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *PFN_RegCloseKey)(HKEY);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_GetPtpConfig g_u32_get_ptp = NULL;
static PFN_SetPtpConfig g_u32_set_ptp = NULL;
static PFN_DestroyWindow g_destroy_window = NULL;
static PFN_IsWindow g_is_window = NULL;
static PFN_GetCurrentInputMessageSource g_get_src = NULL;

static HWND g_cb_a = NULL;
static HWND g_cb_b = NULL;
static HWND g_cb_destroyed = NULL;
static int  g_cb_count = 0;
static int  g_cb_reentered = 0;
static uint32_t g_last_wheel_src_device = 0;
static uint32_t g_last_wheel_src_origin = 0;
static int16_t  g_last_wheel_delta = 0;
static WPARAM   g_last_wheel_wp = 0;
static int      g_wheel_hits = 0;

static LRESULT CALLBACK input_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == PTP_WM_MOUSEWHEEL && g_get_src) {
        UINT32 src[2] = { 0, 0 };
        if (g_get_src(src)) {
            g_last_wheel_src_device = src[0];
            g_last_wheel_src_origin = src[1];
        }
        g_last_wheel_delta = (int16_t)(uint16_t)(wp >> 16);
        g_last_wheel_wp = wp;
        g_wheel_hits++;
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK setting_change_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == PTP_WM_SETTINGCHANGE && wp == PTP_SPI_SET) {
        int idx = g_cb_count++;
        HWND other = (hwnd == g_cb_a) ? g_cb_b : g_cb_a;
        if (idx == 0 && other != NULL && g_is_window(other)) {
            g_cb_destroyed = other;
            g_destroy_window(other);
        }
        if (!g_cb_reentered) {
            g_cb_reentered = 1;
            uint32_t cfg[PTP_V1_SIZE / 4];
            memset(cfg, 0, sizeof(cfg));
            cfg[0] = 1u;
            CHECK(g_u32_get_ptp(cfg) == TRUE);
            cfg[6] = 15u;
            CHECK(g_u32_set_ptp(cfg) == TRUE);
        }
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void add_prop(PtpUsageProperties *arr, int *n, USHORT page, USHORT usage, INT32 lo, INT32 hi) {
    PtpUsageProperties *p = &arr[(*n)++];
    memset(p, 0, sizeof(*p));
    p->level = 1;
    p->page = page;
    p->usage = usage;
    p->logicalMinimum = lo;
    p->logicalMaximum = hi;
    p->count = 1;
    p->physicalMinimum = lo;
    p->physicalMaximum = hi;
}

static PtpInputValue mk_val(USHORT page, USHORT usage, INT32 val, USHORT idx) {
    PtpInputValue v;
    v.page = page;
    v.usage = usage;
    v.value = val;
    v.index = idx;
    return v;
}

static int drain_and_count(
    PFN_PeekMessageW peek,
    PFN_DispatchMessageW dispatch,
    HWND hwnd,
    UINT target_msg,
    WPARAM *out_wp
) {
    MSG m;
    int hits = 0;
    while (peek(&m, hwnd, 0u, 0u, PM_REMOVE)) {
        if (m.message == target_msg) {
            hits++;
            if (out_wp) *out_wp = m.wParam;
        }
        dispatch(&m);
    }
    return hits;
}

static int read_hkcu_dword(
    PFN_RegOpenKeyExW open_fn,
    PFN_RegQueryValueExW query_fn,
    PFN_RegCloseKey close_fn,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD *out
) {
    HKEY hk = NULL;
    if (open_fn(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &hk) != 0 || hk == NULL) {
        return 0;
    }
    DWORD ty = 0;
    DWORD cb = sizeof(DWORD);
    DWORD val = 0;
    LONG rc = query_fn(hk, name, NULL, &ty, (LPBYTE)&val, &cb);
    close_fn(hk);
    if (rc != 0 || ty != REG_DWORD || cb != sizeof(DWORD)) {
        return 0;
    }
    *out = val;
    return 1;
}

static BOOL send_mouse_wheel(PFN_SendInput send_input, int32_t delta) {
    unsigned char rec[PTP_INPUT_SIZE];
    memset(rec, 0, sizeof(rec));
    uint32_t ty = 0u;      // INPUT_MOUSE
    uint32_t flags = 0x800u; // MOUSEEVENTF_WHEEL
    uint32_t data = (uint32_t)delta;
    memcpy(rec + 0, &ty, 4);
    memcpy(rec + 16, &data, 4);
    memcpy(rec + 20, &flags, 4);
    return send_input(1u, rec, (int)PTP_INPUT_SIZE) == 1u;
}

static BOOL send_key_down_up(PFN_SendInput send_input, WORD vk) {
    unsigned char recs[2 * PTP_INPUT_SIZE];
    memset(recs, 0, sizeof(recs));
    uint32_t ty = 1u; // INPUT_KEYBOARD
    uint32_t up = 2u; // KEYEVENTF_KEYUP
    memcpy(recs + 0, &ty, 4);
    memcpy(recs + 8, &vk, 2);
    memcpy(recs + PTP_INPUT_SIZE + 0, &ty, 4);
    memcpy(recs + PTP_INPUT_SIZE + 8, &vk, 2);
    memcpy(recs + PTP_INPUT_SIZE + 12, &up, 4);
    return send_input(2u, recs, (int)PTP_INPUT_SIZE) == 2u;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(w32u != NULL && u32 != NULL && adv != NULL);

    BIND(w32u, NtUserEnableTouchPad, PFN_EnableTouchPad);
    BIND(w32u, NtUserGetPrecisionTouchPadConfiguration, PFN_GetPtpConfig);
    BIND(w32u, NtUserSetPrecisionTouchPadConfiguration, PFN_SetPtpConfig);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);
    BIND(w32u, NtUserRegisterTouchPadCapable, PFN_RegisterTouchPadCapable);

    BIND_ORD(u32, 2544, pU32EnableTouchPad, PFN_EnableTouchPad);
    BIND_ORD(u32, 2548, pU32GetPtpConfig, PFN_GetPtpConfig);
    BIND_ORD(u32, 2549, pU32SetPtpConfig, PFN_SetPtpConfig);

    BIND(u32, SystemParametersInfoW, PFN_SystemParametersInfoW);
    BIND(u32, GetCurrentInputMessageSource, PFN_GetCurrentInputMessageSource);
    BIND(u32, RegisterRawInputDevices, PFN_RegisterRawInputDevices);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, GetCursorPos, PFN_GetCursorPos);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, SendInput, PFN_SendInput);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, IsWindow, PFN_IsWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DispatchMessageW, PFN_DispatchMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    BIND(adv, RegOpenKeyExW, PFN_RegOpenKeyExW);
    BIND(adv, RegCreateKeyExW, PFN_RegCreateKeyExW);
    BIND(adv, RegOverridePredefKey, PFN_RegOverridePredefKey);
    BIND(adv, RegDeleteKeyW, PFN_RegDeleteKeyW);
    BIND(adv, RegQueryValueExW, PFN_RegQueryValueExW);
    BIND(adv, RegCloseKey, PFN_RegCloseKey);

    g_def_wndproc = pDefWindowProcW;
    g_u32_get_ptp = pU32GetPtpConfig;
    g_u32_set_ptp = pU32SetPtpConfig;
    g_destroy_window = pDestroyWindow;
    g_is_window = pIsWindow;
    g_get_src = pGetCurrentInputMessageSource;

    // Exercise the actual syscall before checking aliases. Wine's exception
    // thunks have separate identities even for matching Win32u/User32 APIs.
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(NULL) == FALSE && GetLastError() == ERROR_NOACCESS);
    // The two PE modules can have different entry thunks. Verify their
    // shared state below and the ordinal-only names here.
    CHECK(GetProcAddress(u32, "EnableTouchPad") == NULL);
    CHECK(GetProcAddress(u32, "GetPrecisionTouchPadConfiguration") == NULL);
    CHECK(GetProcAddress(u32, "SetPrecisionTouchPadConfiguration") == NULL);
    CHECK(GetProcAddress(u32, "#2544") == NULL);
    CHECK(GetProcAddress(u32, "#2548") == NULL);
    CHECK(GetProcAddress(u32, "#2549") == NULL);

    // 2. Checked memory, alignment, PAGE_READONLY, version & size validation.
    CHECK(pNtUserSetPrecisionTouchPadConfiguration(NULL) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32GetPtpConfig(NULL) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32SetPtpConfig(NULL) == FALSE && GetLastError() == ERROR_NOACCESS);

    unsigned char unaligned[PTP_V1_SIZE + 8];
    memset(unaligned, 0xA5, sizeof(unaligned));
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pNtUserSetPrecisionTouchPadConfiguration(unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32GetPtpConfig(unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32SetPtpConfig(unaligned + 1) == FALSE && GetLastError() == ERROR_NOACCESS);
    for (size_t i = 0; i < sizeof(unaligned); i++) {
        CHECK(unaligned[i] == 0xA5u);
    }

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    *(uint32_t *)ro_page = 0u;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) == TRUE);
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(ro_page) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READWRITE, &old_prot) == TRUE);
    *(uint32_t *)ro_page = 1u;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) == TRUE);
    CHECK(pU32GetPtpConfig(ro_page) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) == TRUE);

    uint32_t v0[PTP_V0_SIZE / 4];
    uint32_t v1[PTP_V1_SIZE / 4];
    memset(v0, 0, sizeof(v0));
    v0[0] = 1u;
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(v0) == FALSE && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    CHECK(pNtUserSetPrecisionTouchPadConfiguration(v0) == FALSE && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    CHECK(pSystemParametersInfoW(PTP_SPI_GET, PTP_V0_SIZE, v1, 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    v1[0] = 2u;
    CHECK(pU32GetPtpConfig(v1) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    // 3. Positive V1/V0/SPI round-trip, out-of-range preservation, and guest registry persistence.
    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    SetLastError(0x29810001u);
    CHECK(pU32GetPtpConfig(v1) == TRUE && GetLastError() == 0x29810001u);
    CHECK(v1[0] == 1u);
    CHECK(v1[4] == PTP_V1_SET_DEFAULT);
    CHECK(v1[5] == 2u && v1[6] == 10u && v1[7] == 50u && v1[8] == 50u);

    v1[4] = PTP_V1_SET_TAP | PTP_V1_SET_PAN | PTP_V1_SET_SCROLL_DIR; // allowActiveWhenMousePresent = 0
    v1[5] = 1u;
    v1[6] = 18u;
    v1[7] = 75u;
    v1[8] = 80u;
    v1[9] = 40u;
    v1[10] = 30u;
    SetLastError(0x29810002u);
    CHECK(pU32SetPtpConfig(v1) == TRUE && GetLastError() == 0x29810002u);

    DWORD reg_val = 0;
    CHECK(read_hkcu_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad", L"CursorSpeed", &reg_val) && reg_val == 18u);
    CHECK(read_hkcu_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad", L"ScrollDirection", &reg_val) && reg_val == 1u);

    // V0 syscall observes V1 update & inactive status when external mouse present.
    memset(v0, 0, sizeof(v0));
    v0[0] = 0u;
    SetLastError(0x29810003u);
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(v0) == TRUE && GetLastError() == 0x29810003u);
    CHECK(v0[2] == 1u && v0[4] == 18u);
    CHECK((v0[3] & PTP_V0_F0_ENABLED) != 0u);
    CHECK((v0[3] & PTP_V0_F0_SCROLL_DIR) != 0u);
    CHECK((v0[3] & PTP_V0_F0_TAP) != 0u);
    CHECK((v0[3] & PTP_V0_F0_PAN) != 0u);
    CHECK((v0[3] & PTP_V0_F0_ZOOM) == 0u);
    CHECK((v0[5] & PTP_V0_F1_ALLOW_MOUSE) == 0u);
    CHECK((v0[5] & PTP_V0_F1_EXT_MOUSE) != 0u);
    CHECK((v0[5] & PTP_V0_F1_ACTIVE) == 0u);
    CHECK(((v0[5] >> 8) & 0xFFu) == 75u && ((v0[5] >> 16) & 0xFFu) == 80u);

    // V0 Set via NtUserSetPrecisionTouchPadConfiguration restores defaults.
    v0[2] = 2u;
    v0[3] = PTP_V0_F0_PAN | PTP_V0_F0_ZOOM | PTP_V0_F0_TAP | PTP_V0_F0_TWO_FINGER;
    v0[4] = 10u;
    v0[5] = PTP_V0_F1_ALLOW_MOUSE | PTP_V0_F1_RIGHT_ZONE | PTP_V0_F1_TAP_DRAG | PTP_V0_F1_FB_ENABLED | (50u << 8) | (50u << 16);
    SetLastError(0x29810004u);
    CHECK(pNtUserSetPrecisionTouchPadConfiguration(v0) == TRUE && GetLastError() == 0x29810004u);

    // Out-of-range fields keep prior valid values.
    uint32_t bad_v1[PTP_V1_SIZE / 4];
    memset(bad_v1, 0, sizeof(bad_v1));
    bad_v1[0] = 1u;
    bad_v1[4] = PTP_V1_SET_DEFAULT;
    bad_v1[5] = 99u;
    bad_v1[6] = 0u;
    bad_v1[7] = 200u;
    bad_v1[8] = 200u;
    bad_v1[9] = 200u;
    bad_v1[10] = 200u;
    CHECK(pU32SetPtpConfig(bad_v1) == TRUE);
    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    CHECK(pU32GetPtpConfig(v1) == TRUE);
    CHECK(v1[5] == 2u && v1[6] == 10u && v1[7] == 50u && v1[8] == 50u && v1[9] == 40u && v1[10] == 30u);

    // 4. Genuine guest Precision Touchpad device + full input path.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    LPCWSTR kInClass = L"ZeroPtp298InputWnd";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = input_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kInClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(0, kInClass, L"ptp", WS_POPUP | WS_VISIBLE, 40, 40, 400, 300, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);
    pSetFocus(hwnd);
    CHECK(pSetCursorPos(120, 120) == TRUE);

    // Register for raw HID Precision Touchpad (0x0D/0x05) & touchpad wheel provenance.
    PtpRawInputDevice rid;
    rid.usUsagePage = PTP_PAGE_DIG;
    rid.usUsage = PTP_USAGE_TOUCHPAD;
    rid.dwFlags = PTP_RIDEV_INPUTSINK;
    rid.hwndTarget = hwnd;
    CHECK(pRegisterRawInputDevices(&rid, 1u, (UINT)sizeof(rid)) == TRUE);
    CHECK(pNtUserRegisterTouchPadCapable(TRUE) == TRUE);

    // Attach genuine guest synthetic HID Precision Touchpad device.
    PtpUsageProperties props[10];
    int nprops = 0;
    add_prop(props, &nprops, PTP_PAGE_GD, PTP_USAGE_X, 0, 1000);
    add_prop(props, &nprops, PTP_PAGE_GD, PTP_USAGE_Y, 0, 1000);
    add_prop(props, &nprops, PTP_PAGE_DIG, PTP_USAGE_TIP, 0, 1);
    add_prop(props, &nprops, PTP_PAGE_DIG, PTP_USAGE_CONF, 0, 1);
    add_prop(props, &nprops, PTP_PAGE_DIG, PTP_USAGE_CID, 0, 5);
    add_prop(props, &nprops, PTP_PAGE_DIG, PTP_USAGE_CMAX, 1, 5);
    add_prop(props, &nprops, PTP_PAGE_BTN, PTP_USAGE_BTN1, 0, 1);
    add_prop(props, &nprops, PTP_PAGE_HAPTICS, 0x01u, 0, 100);
    add_prop(props, &nprops, PTP_PAGE_DIG, PTP_USAGE_PRESSURE, 0, 100);

    HANDLE hdev = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(PTP_PAGE_DIG, PTP_USAGE_TOUCHPAD, props, (UINT32)nprops, NULL, 3u, &hdev) == TRUE);
    CHECK(hdev != NULL);

    // Device presence & capabilities now live in both V1 and V0.
    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    CHECK(pU32GetPtpConfig(v1) == TRUE);
    CHECK((v1[3] & PTP_V1_ST_PRESENT) != 0u);
    CHECK((v1[3] & PTP_V1_ST_FB_SUPP) != 0u);
    CHECK((v1[3] & PTP_V1_ST_CF_SUPP) != 0u);
    CHECK(v1[1] == 5u);

    memset(v0, 0, sizeof(v0));
    v0[0] = 0u;
    CHECK(pNtUserGetPrecisionTouchPadConfiguration(v0) == TRUE);
    CHECK((v0[3] & PTP_V0_F0_PRESENT) != 0u);
    CHECK((v0[5] & PTP_V0_F1_FOUR_PLUS) != 0u);
    CHECK((v0[5] & PTP_V0_F1_FB_SUPP) != 0u);
    CHECK((v0[5] & PTP_V0_F1_CF_SUPP) != 0u);

    // Cursor speed scaling: speed 10 -> +20px; speed 20 -> +40px; raw WM_INPUT delivered.
    PtpInputValue f_down[4] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_CID, 1, 0),
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 200, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 200, 0),
    };
    PtpInputValue f_move[4] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_CID, 1, 0),
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 220, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 200, 0),
    };
    PtpInputValue f_up[1] = { mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 0, 0) };

    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_move, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    POINT pt = { 0, 0 };
    CHECK(pGetCursorPos(&pt) == TRUE && pt.x == 140);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_INPUT, NULL) >= 1);

    v1[6] = 20u;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_move, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(pGetCursorPos(&pt) == TRUE && pt.x == 180);

    // NtUserEnableTouchPad(FALSE) via #2544 suppresses both cursor motion & WM_INPUT and persists Status\Enabled=0.
    SetLastError(0x29810005u);
    CHECK(pU32EnableTouchPad(FALSE) == TRUE && GetLastError() == 0x29810005u);
    CHECK(pU32GetPtpConfig(v1) == TRUE && !(v1[3] & PTP_V1_ST_ENABLED));
    CHECK(read_hkcu_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad\\Status", L"Enabled", &reg_val) && reg_val == 0u);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_move, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(pGetCursorPos(&pt) == TRUE && pt.x == 180);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_INPUT, NULL) == 0);
    CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);
    CHECK(pU32GetPtpConfig(v1) == TRUE && (v1[3] & PTP_V1_ST_ENABLED));
    CHECK(read_hkcu_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad\\Status", L"Enabled", &reg_val) && reg_val == 1u);

    // 1-finger tap gated by tapEnabled.
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) >= 1);

    v1[4] &= ~PTP_V1_SET_TAP;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) == 0);

    // 2-finger pan + scrollDirection sign flip + IMDT_TOUCHPAD provenance + zoom (Ctrl+WM_MOUSEWHEEL).
    PtpInputValue pan_start[6] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 300, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 300, 0),
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 400, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 300, 1),
    };
    PtpInputValue pan_down[6] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 300, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 340, 0),
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 400, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 340, 1),
    };
    PtpInputValue zoom_spread[6] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 240, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 300, 0),
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 460, 1),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 300, 1),
    };

    g_wheel_hits = 0;
    g_last_wheel_delta = 0;
    g_last_wheel_src_device = 0;
    g_last_wheel_src_origin = 0;
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, pan_start, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, pan_down, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(g_wheel_hits >= 1 && g_last_wheel_delta == -120 && g_last_wheel_src_device == PTP_IMDT_TOUCHPAD && g_last_wheel_src_origin == PTP_IMO_INJECTED);

    // Regular SendInput(INPUT_MOUSE, MOUSEEVENTF_WHEEL) must stay IMDT_MOUSE (no bypass).
    g_wheel_hits = 0;
    g_last_wheel_delta = 0;
    g_last_wheel_src_device = 0;
    g_last_wheel_src_origin = 0;
    CHECK(send_mouse_wheel(pSendInput, 120));
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(g_wheel_hits >= 1 && g_last_wheel_delta == 120 && g_last_wheel_src_device == PTP_IMDT_MOUSE && g_last_wheel_src_origin == PTP_IMO_INJECTED);

    v1[4] |= PTP_V1_SET_SCROLL_DIR;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    g_wheel_hits = 0;
    g_last_wheel_delta = 0;
    CHECK(pNtUserInjectDeviceInput(hdev, pan_start, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, pan_down, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(g_wheel_hits >= 1 && g_last_wheel_delta == 120);

    // Pinch/spread zoom -> Ctrl + WM_MOUSEWHEEL.
    g_wheel_hits = 0;
    g_last_wheel_wp = 0;
    CHECK(pNtUserInjectDeviceInput(hdev, pan_start, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, zoom_spread, 6u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(g_wheel_hits >= 1 && (g_last_wheel_wp & PTP_MK_CONTROL) != 0u && g_last_wheel_delta == 120);

    // Physical clickpad right-click zone toggle.
    PtpInputValue rc_press[4] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 1, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_X, 900, 0),
        mk_val(PTP_PAGE_GD, PTP_USAGE_Y, 900, 0),
        mk_val(PTP_PAGE_BTN, PTP_USAGE_BTN1, 1, 0),
    };
    PtpInputValue rc_rel[2] = {
        mk_val(PTP_PAGE_DIG, PTP_USAGE_TIP, 0, 0),
        mk_val(PTP_PAGE_BTN, PTP_USAGE_BTN1, 0, 0),
    };
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, rc_press, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, rc_rel, 2u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_RBUTTONDOWN, NULL) >= 1);

    v1[4] &= ~PTP_V1_SET_RIGHT_ZONE;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, rc_press, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, rc_rel, 2u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) >= 1);

    // Keyboard AAP: sensitivityLevel=2 suppresses tap right after SendInput(INPUT_KEYBOARD);
    // sensitivityLevel=0 (MOST_SENSITIVE) allows immediate tap.
    v1[4] = PTP_V1_SET_DEFAULT;
    v1[5] = 2u;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    CHECK(send_key_down_up(pSendInput, (WORD)'A'));
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) == 0);

    v1[5] = 0u;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    CHECK(send_key_down_up(pSendInput, (WORD)'A'));
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) >= 1);

    // allowActiveWhenMousePresent=0 suppresses touchpad while guest external mouse exists.
    v1[4] &= ~PTP_V1_SET_ALLOW_MOUSE;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, 0u, NULL);
    CHECK(pNtUserInjectDeviceInput(hdev, f_down, 4u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f_up, 1u) == TRUE);
    CHECK(drain_and_count(pPeekMessageW, pDispatchMessageW, hwnd, PTP_WM_LBUTTONDOWN, NULL) == 0);

    // Remove guest PTP device -> touchpadPresent returns to 0.
    CHECK(pNtUserRemoveInjectionDevice(hdev) == TRUE);
    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    CHECK(pU32GetPtpConfig(v1) == TRUE);
    CHECK((v1[3] & PTP_V1_ST_PRESENT) == 0u && v1[1] == 0u);

    rid.dwFlags = PTP_RIDEV_REMOVE;
    rid.hwndTarget = NULL;
    CHECK(pRegisterRawInputDevices(&rid, 1u, (UINT)sizeof(rid)) == TRUE);
    CHECK(pNtUserRegisterTouchPadCapable(FALSE) == TRUE);
    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(pUnregisterClassW(kInClass, hinst) == TRUE);

    // 5. WM_SETTINGCHANGE callback revalidation + safe reentrancy on #2549.
    LPCWSTR kCbClass = L"ZeroPtp298CbWnd";
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = setting_change_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kCbClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    g_cb_a = pCreateWindowExW(0, kCbClass, L"a", WS_POPUP | WS_VISIBLE, 10, 10, 60, 60, NULL, NULL, hinst, NULL);
    g_cb_b = pCreateWindowExW(0, kCbClass, L"b", WS_POPUP | WS_VISIBLE, 80, 10, 60, 60, NULL, NULL, hinst, NULL);
    CHECK(g_cb_a != NULL && g_cb_b != NULL);
    g_cb_destroyed = NULL;
    g_cb_count = 0;
    g_cb_reentered = 0;

    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    v1[4] = PTP_V1_SET_DEFAULT;
    v1[5] = 2u;
    v1[6] = 12u;
    v1[7] = 50u;
    v1[8] = 50u;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    CHECK(g_cb_destroyed != NULL && !pIsWindow(g_cb_destroyed));
    CHECK(g_cb_reentered == 1 && g_cb_count == 2);

    memset(v1, 0, sizeof(v1));
    v1[0] = 1u;
    CHECK(pU32GetPtpConfig(v1) == TRUE && v1[6] == 15u);

    if (pIsWindow(g_cb_a)) CHECK(pDestroyWindow(g_cb_a) == TRUE);
    if (pIsWindow(g_cb_b)) CHECK(pDestroyWindow(g_cb_b) == TRUE);
    CHECK(pUnregisterClassW(kCbClass, hinst) == TRUE);

    // 6. Guest registry error propagation (volatile HKCU override -> ERROR_CHILD_MUST_BE_VOLATILE).
    {
        LPCWSTR kVolSub = L"Software\\ZeroPtp298VolErrTmp";
        HKEY hvol = NULL;
        CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, kVolSub, 0, NULL, REG_OPTION_VOLATILE, KEY_WRITE, NULL, &hvol, NULL) == 0 && hvol != NULL);
        CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, hvol) == 0);

        CHECK(pNtUserEnableTouchPad(FALSE) == FALSE && GetLastError() == ERROR_CHILD_MUST_BE_VOLATILE);
        memset(v1, 0, sizeof(v1));
        v1[0] = 1u;
        CHECK(pU32GetPtpConfig(v1) == TRUE);
        CHECK((v1[3] & PTP_V1_ST_ENABLED) != 0u && v1[6] == 15u);

        v1[6] = 19u;
        CHECK(pU32SetPtpConfig(v1) == FALSE && GetLastError() == ERROR_CHILD_MUST_BE_VOLATILE);
        memset(v1, 0, sizeof(v1));
        v1[0] = 1u;
        CHECK(pU32GetPtpConfig(v1) == TRUE && v1[6] == 15u);

        v1[6] = 14u;
        CHECK(pSystemParametersInfoW(PTP_SPI_SET, PTP_V1_SIZE, v1, 0u) == TRUE);
        memset(v1, 0, sizeof(v1));
        v1[0] = 1u;
        CHECK(pU32GetPtpConfig(v1) == TRUE && v1[6] == 14u);

        CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == 0);
        CHECK(pRegCloseKey(hvol) == 0);
        CHECK(pRegDeleteKeyW(HKEY_CURRENT_USER, kVolSub) == 0);
    }

    // Restore clean defaults.
    v1[4] = PTP_V1_SET_DEFAULT;
    v1[5] = 2u;
    v1[6] = 10u;
    v1[7] = 50u;
    v1[8] = 50u;
    v1[9] = 0u;
    v1[10] = 0u;
    CHECK(pU32SetPtpConfig(v1) == TRUE);
    CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);

    puts("PASS zero_ptp298");
    return 0;
}
