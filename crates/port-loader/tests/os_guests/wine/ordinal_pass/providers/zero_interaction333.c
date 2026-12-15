// Dynamic Win64 guest verification for win32u!NtUserSetProcessInteractionFlags
// and USER32 -noname ordinal alias user32!#2595
// (crates/win32-rt/src/misc/win32u/interaction333.rs):
//   - Private ordinal #2595 stays -noname on user32.dll
//   - Unconditional TRUE return, LastError preservation, low-byte truncation (cl, dl, r8b)
//   - Retail InteractiveControlDefaultScroller::Reset (0x2e12dc) normalization:
//     (0,0)->(2,Ctrl), (0,mod!=0)->(2,mod), (2,0)->bare wheel, (0,0xF8)->bare wheel,
//     (1/3,mod)->VK_OEM_PLUS/VK_OEM_MINUS hotkey without WM_MOUSEWHEEL
//   - SendZoomModifiers (0x2e1504) order (Ctrl, Alt, Shift) and clean modifier release
//   - Effective min_wheel_delta in scroll (promotion_type=1) vs ZoomWheelDelta=120 floor (promotion_type=2)
//   - Negative isolation: direct app mode (promotion_type=0) stays unaltered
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

#define DIAL_DEVINFO_SIZE   0x28u

#define HID_PAGE_GD         0x01u
#define HID_USAGE_IC        0x0Eu
#define HID_USAGE_DIAL      0x37u
#define HID_PAGE_BTN        0x09u

#define IC_WM_KEYDOWN       0x0100u
#define IC_WM_KEYUP         0x0101u
#define IC_WM_SYSKEYDOWN    0x0104u
#define IC_WM_SYSKEYUP      0x0105u
#define IC_WM_MOUSEWHEEL    0x020Au
#define WM_IC_ROTATION      0x02EFu
#define WM_IC_LAST          0x02F9u

#define IC_MK_SHIFT         0x0004u
#define IC_MK_CONTROL       0x0008u

#define IC_VK_SHIFT         0x10u
#define IC_VK_CONTROL       0x11u
#define IC_VK_MENU          0x12u
#define IC_VK_OEM_PLUS      0xBBu
#define IC_VK_OEM_MINUS     0xBDu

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

typedef BOOL    (WINAPI *PFN_SetProcInteractionFlags)(UINT32, UINT32, UINT32);
typedef BOOL    (WINAPI *PFN_GetIcDeviceInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_SetIcFocus)(UINT32, UINT32, HWND);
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
typedef SHORT   (WINAPI *PFN_GetAsyncKeyState)(int);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK interaction_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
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

static int drain_collect(PFN_PeekMessageW peek, HWND hwnd, MSG *out, int cap) {
    MSG m;
    int n = 0;
    while (n < cap && peek(&m, hwnd, IC_WM_KEYDOWN, WM_IC_LAST, PM_REMOVE)) {
        out[n++] = m;
    }
    return n;
}

static int find_msg(const MSG *arr, int n, UINT msg, WPARAM *wp, LPARAM *lp) {
    for (int i = 0; i < n; i++) {
        if (arr[i].message == msg) {
            if (wp) *wp = arr[i].wParam;
            if (lp) *lp = arr[i].lParam;
            return 1;
        }
    }
    return 0;
}

static int has_any_key_msg(const MSG *arr, int n) {
    for (int i = 0; i < n; i++) {
        UINT m = arr[i].message;
        if (m == IC_WM_KEYDOWN || m == IC_WM_KEYUP || m == IC_WM_SYSKEYDOWN || m == IC_WM_SYSKEYUP) {
            return 1;
        }
    }
    return 0;
}

typedef struct {
    UINT msg;
    WPARAM vk;
} KeyEvent;

static int extract_key_events(const MSG *arr, int n, KeyEvent *out, int cap) {
    int k = 0;
    for (int i = 0; i < n && k < cap; i++) {
        UINT m = arr[i].message;
        if (m == IC_WM_KEYDOWN || m == IC_WM_KEYUP || m == IC_WM_SYSKEYDOWN || m == IC_WM_SYSKEYUP) {
            out[k].msg = m;
            out[k].vk = arr[i].wParam;
            k++;
        }
    }
    return k;
}

static int modifiers_clean(PFN_GetAsyncKeyState get_async) {
    if ((get_async((int)IC_VK_CONTROL) & 0x8000) != 0) return 0;
    if ((get_async((int)IC_VK_MENU) & 0x8000) != 0) return 0;
    if ((get_async((int)IC_VK_SHIFT) & 0x8000) != 0) return 0;
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetProcessInteractionFlags, PFN_SetProcInteractionFlags);
    BIND(w32u, NtUserGetInteractiveControlDeviceInfo, PFN_GetIcDeviceInfo);
    BIND(w32u, NtUserSetInteractiveControlFocus, PFN_SetIcFocus);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);

    BIND_ORD(u32, 2590, pU32GetDevInfo, PFN_GetIcDeviceInfo);
    BIND_ORD(u32, 2592, pU32SetFocus, PFN_SetIcFocus);
    BIND_ORD(u32, 2595, pU32SetProcInteractionFlags, PFN_SetProcInteractionFlags);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, GetAsyncKeyState, PFN_GetAsyncKeyState);
    g_def_wndproc = pDefWindowProcW;

    // 1. Negative export check: private ordinal #2595 must stay -noname on user32.dll.
    CHECK(GetProcAddress(u32, "SetProcessInteractionFlags") == NULL);
    CHECK(GetProcAddress(u32, "#2595") == NULL);

    // 2. LastError preservation and unconditional TRUE return on both entrypoints.
    SetLastError(0x33300001u);
    CHECK(pNtUserSetProcessInteractionFlags(0u, 0u, 0u) == TRUE && GetLastError() == 0x33300001u);
    CHECK(pU32SetProcInteractionFlags(0u, 0u, 0u) == TRUE && GetLastError() == 0x33300001u);

    // 3. Create window and live synthetic centi-degree Surface Dial.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = interaction_wndproc;
    wc.lpszClassName = L"ZeroInteraction333Wnd";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0u, L"ZeroInteraction333Wnd", L"Int333", WS_POPUP | WS_VISIBLE,
        20, 20, 240, 200, NULL, NULL, NULL, NULL);
    CHECK(hwnd != NULL);
    pSetFocus(hwnd);
    pSetCursorPos(60, 60);

    MSG batch[64];
    KeyEvent keys[32];
    drain_collect(pPeekMessageW, hwnd, batch, 64);

    DialUsageProperties props[2];
    int n_props = 0;
    add_prop(props, &n_props, 1u, HID_PAGE_GD, HID_USAGE_DIAL, -3600, 3600, 0x14u, 0x0Eu, -3600, 3600);
    add_prop(props, &n_props, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);

    HANDLE dev = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
              HID_PAGE_GD, HID_USAGE_IC, props, (UINT32)n_props, NULL, 3u, &dev) == TRUE);
    CHECK(dev != NULL);

    _Alignas(4) unsigned char dev_buf[DIAL_DEVINFO_SIZE];
    UINT32 dev_id = 0u;
    for (UINT32 cand = 1u; cand <= 16u; cand++) {
        if (pU32GetDevInfo(cand, dev_buf) == TRUE) {
            dev_id = cand;
            break;
        }
    }
    CHECK(dev_id != 0u);

    DialInputValue r_pos[1];
    DialInputValue r_neg[1];
    r_pos[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 45);
    r_neg[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, -45);

    WPARAM wh_wp = 0;
    LPARAM rot_lp = 0;
    int n_msgs = 0;
    int n_keys = 0;

    // 4. Default (0, 0, 0) in zoom mode (promotion_type = 2): Ctrl + WM_MOUSEWHEEL (+120).
    CHECK(pU32SetFocus(dev_id, 2u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & IC_MK_CONTROL) == IC_MK_CONTROL);
    CHECK((wh_wp & IC_MK_SHIFT) == 0u);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 5. (0, 0x04, 0) via user32!#2595: zoom_type=0 -> Wheel, Shift modifier only (no Ctrl).
    SetLastError(0x33300002u);
    CHECK(pU32SetProcInteractionFlags(0u, 0x04u, 0u) == TRUE && GetLastError() == 0x33300002u);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & IC_MK_CONTROL) == 0u);
    CHECK((wh_wp & IC_MK_SHIFT) == IC_MK_SHIFT);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 2
          && keys[0].msg == IC_WM_KEYDOWN && keys[0].vk == IC_VK_SHIFT
          && keys[1].msg == IC_WM_KEYUP   && keys[1].vk == IC_VK_SHIFT);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 6. (2, 0x00, 0): explicit Wheel zoom with NO modifiers (must not apply Ctrl default).
    CHECK(pNtUserSetProcessInteractionFlags(2u, 0u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & (IC_MK_CONTROL | IC_MK_SHIFT)) == 0u);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);
    CHECK(!has_any_key_msg(batch, n_msgs));
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 7. (0, 0xF8, 0): non-zero high modifier bits bypass 0x0102 Ctrl default -> bare wheel.
    CHECK(pU32SetProcInteractionFlags(0u, 0xF8u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & (IC_MK_CONTROL | IC_MK_SHIFT)) == 0u);
    CHECK(!has_any_key_msg(batch, n_msgs));
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 8. (2, 0x02, 0): Alt-only Wheel zoom -> SYSKEYDOWN/SYSKEYUP(VK_MENU) + WM_MOUSEWHEEL.
    CHECK(pU32SetProcInteractionFlags(2u, 0x02u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & (IC_MK_CONTROL | IC_MK_SHIFT)) == 0u);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 2
          && keys[0].msg == IC_WM_SYSKEYDOWN && keys[0].vk == IC_VK_MENU
          && keys[1].msg == IC_WM_SYSKEYUP   && keys[1].vk == IC_VK_MENU);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 9. (1, 0x01, 0): Hotkey zoom (Ctrl + VK_OEM_PLUS / VK_OEM_MINUS, NO WM_MOUSEWHEEL).
    CHECK(pU32SetProcInteractionFlags(1u, 0x01u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 4
          && keys[0].msg == IC_WM_KEYDOWN && keys[0].vk == IC_VK_CONTROL
          && keys[1].msg == IC_WM_KEYDOWN && keys[1].vk == IC_VK_OEM_PLUS
          && keys[2].msg == IC_WM_KEYUP   && keys[2].vk == IC_VK_OEM_PLUS
          && keys[3].msg == IC_WM_KEYUP   && keys[3].vk == IC_VK_CONTROL);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    CHECK(pNtUserInjectDeviceInput(dev, r_neg, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 4
          && keys[0].msg == IC_WM_KEYDOWN && keys[0].vk == IC_VK_CONTROL
          && keys[1].msg == IC_WM_KEYDOWN && keys[1].vk == IC_VK_OEM_MINUS
          && keys[2].msg == IC_WM_KEYUP   && keys[2].vk == IC_VK_OEM_MINUS
          && keys[3].msg == IC_WM_KEYUP   && keys[3].vk == IC_VK_CONTROL);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 10. (1, 0x00, 0): Hotkey zoom with NO modifiers -> bare VK_OEM_PLUS down+up.
    CHECK(pNtUserSetProcessInteractionFlags(1u, 0u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 2
          && keys[0].msg == IC_WM_KEYDOWN && keys[0].vk == IC_VK_OEM_PLUS
          && keys[1].msg == IC_WM_KEYUP   && keys[1].vk == IC_VK_OEM_PLUS);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 11. (3, 0x07, 0): non-0/non-2 zoom_type -> Hotkey with Ctrl+Alt+Shift in retail order.
    CHECK(pU32SetProcInteractionFlags(3u, 0x07u, 0u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 8
          && keys[0].msg == IC_WM_KEYDOWN  && keys[0].vk == IC_VK_CONTROL
          && keys[1].msg == IC_WM_KEYDOWN  && keys[1].vk == IC_VK_MENU
          && keys[2].msg == IC_WM_KEYDOWN  && keys[2].vk == IC_VK_SHIFT
          && keys[3].msg == IC_WM_KEYDOWN  && keys[3].vk == IC_VK_OEM_PLUS
          && keys[4].msg == IC_WM_KEYUP    && keys[4].vk == IC_VK_OEM_PLUS
          && keys[5].msg == IC_WM_KEYUP    && keys[5].vk == IC_VK_CONTROL
          && keys[6].msg == IC_WM_SYSKEYUP && keys[6].vk == IC_VK_MENU
          && keys[7].msg == IC_WM_KEYUP    && keys[7].vk == IC_VK_SHIFT);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 12. Low-byte truncation (cl, dl, r8b): high bits ignored.
    CHECK(pU32SetProcInteractionFlags(0x12340001u, 0x56780001u, 0x9ABC0000u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    n_keys = extract_key_events(batch, n_msgs, keys, 32);
    CHECK(n_keys == 4 && keys[1].vk == IC_VK_OEM_PLUS);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    CHECK(pNtUserSetProcessInteractionFlags(0x00000100u, 0x00000100u, 0x00000100u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & IC_MK_CONTROL) == IC_MK_CONTROL);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 13. min_wheel_delta (arg3): scroll applies 60/200; zoom floors at ZoomWheelDelta=120.
    CHECK(pU32SetProcInteractionFlags(0u, 0u, 60u) == TRUE);
    CHECK(pU32SetFocus(dev_id, 1u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & (IC_MK_CONTROL | IC_MK_SHIFT)) == 0u);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == -60);

    CHECK(pNtUserInjectDeviceInput(dev, r_neg, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 60);

    // Zoom with arg3 = 60 stays floored at 120.
    CHECK(pU32SetFocus(dev_id, 2u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & IC_MK_CONTROL) == IC_MK_CONTROL);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 120);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // arg3 = 200 exceeds 120 -> applies to both zoom (+200) and scroll (-200).
    CHECK(pU32SetProcInteractionFlags(0u, 0u, 200u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((wh_wp & IC_MK_CONTROL) == IC_MK_CONTROL);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == 200);
    CHECK(modifiers_clean(pGetAsyncKeyState));

    CHECK(pU32SetFocus(dev_id, 1u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == -200);

    // 14. Negative isolation: promotion_type = 0 (direct app mode) is unaffected.
    CHECK(pU32SetProcInteractionFlags(1u, 0x07u, 200u) == TRUE);
    CHECK(pU32SetFocus(dev_id, 0u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(pNtUserInjectDeviceInput(dev, r_pos, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 64);
    CHECK(find_msg(batch, n_msgs, WM_IC_ROTATION, NULL, &rot_lp) == 1 && rot_lp == 45);
    CHECK(find_msg(batch, n_msgs, IC_WM_MOUSEWHEEL, NULL, NULL) == 0);
    CHECK(!has_any_key_msg(batch, n_msgs));
    CHECK(modifiers_clean(pGetAsyncKeyState));

    // 15. Clean teardown & restore defaults.
    CHECK(pNtUserSetProcessInteractionFlags(0u, 0u, 0u) == TRUE);
    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(pUnregisterClassW(L"ZeroInteraction333Wnd", NULL) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(dev) == TRUE);

    printf("PASS zero_interaction333\n");
    return 0;
}
