// Dynamic Win64 guest verification for win32u!NtUserSetInteractiveCtrlRotationAngle
// and USER32 -noname ordinal alias user32!#2594
// (crates/win32-rt/src/misc/win32u/dial319/rotation324.rs):
//   - Component type clamping outside 1..=8 to 3 (win32kfull 0x2a60e0)
//   - Device/broadcast dispatch & default inheritance (0x2ddb44)
//   - Component type filtering & accumulator reset on OS scaling (0x15d580, 0x15d8f6)
//   - Scaled quantization with checked overflow (0x261757)
//   - Zero-delta rotation message suppression (0x15e1eb)
//   - No haptics synthesized; live reports observed via GetInteractiveControlInfo (#2589)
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
#define DIAL_INFO_SIZE      0x1Cu

#define HID_PAGE_GD         0x01u
#define HID_USAGE_IC        0x0Eu
#define HID_USAGE_DIAL      0x37u
#define HID_PAGE_BTN        0x09u

#define WM_IC_ROTATION      0x02EFu
#define WM_IC_BTN1_DOWN     0x02F1u
#define DIAL_WM_MOUSEWHEEL  0x020Au
#define IC_STATE_BTN1       0x04u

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

typedef BOOL    (WINAPI *PFN_SetIcRotAngle)(UINT32, UINT32, UINT32, INT32);
typedef BOOL    (WINAPI *PFN_GetIcDeviceInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetIcInfo)(UINT32, void *);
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

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK rot_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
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

static int drain_collect(PFN_PeekMessageW peek, HWND hwnd, MSG *out, int cap) {
    MSG m;
    int n = 0;
    while (n < cap && peek(&m, hwnd, DIAL_WM_MOUSEWHEEL, 0x02F9u, PM_REMOVE)) {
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
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetInteractiveCtrlRotationAngle, PFN_SetIcRotAngle);
    BIND(w32u, NtUserGetInteractiveControlDeviceInfo, PFN_GetIcDeviceInfo);
    BIND(w32u, NtUserGetInteractiveControlInfo, PFN_GetIcInfo);
    BIND(w32u, NtUserSetInteractiveControlFocus, PFN_SetIcFocus);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);

    BIND_ORD(u32, 2589, pU32GetInfo, PFN_GetIcInfo);
    BIND_ORD(u32, 2590, pU32GetDevInfo, PFN_GetIcDeviceInfo);
    BIND_ORD(u32, 2592, pU32SetFocus, PFN_SetIcFocus);
    BIND_ORD(u32, 2594, pU32SetRotAngle, PFN_SetIcRotAngle);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    g_def_wndproc = pDefWindowProcW;

    // 1. Private ordinal #2594 must stay -noname on user32.dll.
    CHECK(GetProcAddress(u32, "SetInteractiveCtrlRotationAngle") == NULL);
    CHECK(GetProcAddress(u32, "#2594") == NULL);

    // 2. Unknown devices and arbitrary haptics modes still return TRUE and preserve LastError.
    SetLastError(0x32400001u);
    CHECK(pNtUserSetInteractiveCtrlRotationAngle(99u, 3u, 2u, 500) == TRUE
          && GetLastError() == 0x32400001u);
    CHECK(pU32SetRotAngle(0x00010001u, 3u, 1u, 500) == TRUE
          && GetLastError() == 0x32400001u);

    // 3. Create window and live synthetic centi-degree dial (device 1, unit_one = 1).
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = rot_wndproc;
    wc.lpszClassName = L"ZeroRotation324Wnd";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0u, L"ZeroRotation324Wnd", L"Rot", WS_POPUP | WS_VISIBLE,
        20, 20, 240, 200, NULL, NULL, NULL, NULL);
    CHECK(hwnd != NULL);
    MSG batch[32];
    drain_collect(pPeekMessageW, hwnd, batch, 32);

    DialUsageProperties centi_props[2];
    int n_centi = 0;
    add_prop(centi_props, &n_centi, 1u, HID_PAGE_GD, HID_USAGE_DIAL, -36000, 36000, 0x14u, 0x0Eu, -36000, 36000);
    add_prop(centi_props, &n_centi, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);

    HANDLE dev1 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
              HID_PAGE_GD, HID_USAGE_IC, centi_props, (UINT32)n_centi, NULL, 3u, &dev1) == TRUE);
    CHECK(dev1 != NULL);

    // Discover live device ID (starts at 1 in a fresh guest process).
    _Alignas(4) unsigned char dev_buf[DIAL_DEVINFO_SIZE];
    UINT32 dev1_id = 0;
    for (UINT32 cand = 1u; cand <= 16u; cand++) {
        if (pU32GetDevInfo(cand, dev_buf) == TRUE) {
            dev1_id = cand;
            break;
        }
    }
    CHECK(dev1_id != 0u);
    CHECK(pU32SetFocus(dev1_id, 0u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 32);

    // Set resolution = 100 via user32!#2594 with non-zero haptics_mode; verify no haptics enabled.
    SetLastError(0x32400002u);
    CHECK(pU32SetRotAngle(dev1_id, 3u, 1u, 100) == TRUE && GetLastError() == 0x32400002u);
    memset(dev_buf, 0, sizeof(dev_buf));
    CHECK(pU32GetDevInfo(dev1_id, dev_buf) == TRUE);
    CHECK(rd_u32(dev_buf, 0x20u) == 1u); // no haptics controller
    CHECK(rd_u32(dev_buf, 0x24u) == 0u); // waveform count == 0

    // 4. Quantization & zero-message suppression (0x261757, 0x15e1eb).
    DialInputValue r_sub1[1];
    r_sub1[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 40);
    CHECK(pNtUserInjectDeviceInput(dev1, r_sub1, 1u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0);

    // Sub-step +40 with Button 1 down: BTN1_DOWN posted, ROTATION suppressed, GetInfo reports delta == 0.
    DialInputValue r_sub2_btn[2];
    r_sub2_btn[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 40);
    r_sub2_btn[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_sub2_btn, 2u) == TRUE);
    int n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    WPARAM btn_wp = 0;
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, NULL, NULL) == 0);
    CHECK(find_in(batch, n_msgs, WM_IC_BTN1_DOWN, &btn_wp, NULL) == 1);

    _Alignas(4) unsigned char info_buf[DIAL_INFO_SIZE];
    memset(info_buf, 0xAA, sizeof(info_buf));
    CHECK(pU32GetInfo((UINT32)btn_wp, info_buf) == TRUE);
    CHECK(rd_u32(info_buf, 0x14u) == IC_STATE_BTN1);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 0);

    // +30 crosses 100 (40 + 40 + 30 = 110 -> emits 100, acc = 10).
    DialInputValue r_cross[2];
    r_cross[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 30);
    r_cross[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_cross, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    WPARAM rot_wp = 0;
    LPARAM rot_lp = 0;
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 100);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 100);

    // Multi-tick +295 (10 + 295 = 305 -> emits 300, acc = 5).
    DialInputValue r_multi[2];
    r_multi[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 295);
    r_multi[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_multi, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 300);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 300);

    // Negative direction: -60 (5 - 60 = -55 -> suppressed), -70 (-55 - 70 = -125 -> emits -100, acc = -25).
    DialInputValue r_neg1[2];
    r_neg1[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, -60);
    r_neg1[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_neg1, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0);

    DialInputValue r_neg2[2];
    r_neg2[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, -70);
    r_neg2[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_neg2, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == -100);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == -100);

    // 5. Non-dial component types inside 1..=8 (1,2,4,5,6,7,8) do NOT alter dial resolution or acc.
    CHECK(pU32SetRotAngle(dev1_id, 3u, 0u, 100) == TRUE); // res=100, acc=0
    DialInputValue r_60[2];
    r_60[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 60);
    r_60[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_60, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // acc=60

    static const UINT32 kNonDialTypes[] = { 1u, 2u, 4u, 5u, 6u, 7u, 8u };
    for (size_t i = 0; i < sizeof(kNonDialTypes) / sizeof(kNonDialTypes[0]); i++) {
        CHECK(pNtUserSetInteractiveCtrlRotationAngle(dev1_id, kNonDialTypes[i], 0u, 500) == TRUE);
    }
    DialInputValue r_40[2];
    r_40[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 40);
    r_40[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_40, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 100);

    // 6. Clamping comp_type outside 1..=8 (0, 9, UINT32_MAX) -> 3 (Dial) + acc reset (0x15d8f6).
    CHECK(pNtUserInjectDeviceInput(dev1, r_60, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // acc=60
    CHECK(pU32SetRotAngle(dev1_id, 0u, 0u, 100) == TRUE);      // clamped to 3, acc reset to 0
    CHECK(pNtUserInjectDeviceInput(dev1, r_60, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // 0 + 60 < 100 -> suppressed!

    CHECK(pU32SetRotAngle(dev1_id, 9u, 0u, 200) == TRUE);      // clamped to 3, res=200, acc=0
    DialInputValue r_150[2];
    r_150[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 150);
    r_150[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_150, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // 150 < 200
    DialInputValue r_50[2];
    r_50[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 50);
    r_50[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_50, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 200);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 200);

    // UINT32_MAX also clamps to 3 (Dial).
    CHECK(pNtUserSetInteractiveCtrlRotationAngle(dev1_id, 0xFFFFFFFFu, 0u, 120) == TRUE);
    DialInputValue r_120[2];
    r_120[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 120);
    r_120[1] = mk_val(HID_PAGE_BTN, 1u, 1);
    CHECK(pNtUserInjectDeviceInput(dev1, r_120, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 120);

    // 7. Promotion mode 1 (scroll) also suppresses sub-step wheel synthesis.
    CHECK(pU32SetRotAngle(dev1_id, 3u, 0u, 200) == TRUE);
    CHECK(pU32SetFocus(dev1_id, 1u, hwnd) == TRUE);
    pSetFocus(hwnd);
    pSetCursorPos(60, 60);
    drain_collect(pPeekMessageW, hwnd, batch, 32);

    CHECK(pNtUserInjectDeviceInput(dev1, r_150, 2u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0);
    CHECK(pNtUserInjectDeviceInput(dev1, r_50, 2u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    WPARAM wh_wp = 0;
    CHECK(find_in(batch, n_msgs, DIAL_WM_MOUSEWHEEL, &wh_wp, NULL) == 1);
    CHECK((int16_t)(uint16_t)(wh_wp >> 16) == -120);

    // 8. Whole-degree dial (device 2, native unit_one = 100) + resolution = 0 reset.
    DialUsageProperties whole_props[2];
    int n_whole = 0;
    add_prop(whole_props, &n_whole, 1u, HID_PAGE_GD, HID_USAGE_DIAL, -360, 360, 0x14u, 0x00u, -360, 360);
    add_prop(whole_props, &n_whole, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);
    HANDLE dev2 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
              HID_PAGE_GD, HID_USAGE_IC, whole_props, (UINT32)n_whole, NULL, 3u, &dev2) == TRUE);
    UINT32 dev2_id = dev1_id + 1u;
    CHECK(pU32GetDevInfo(dev2_id, dev_buf) == TRUE);
    CHECK(pU32SetFocus(dev2_id, 0u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 32);

    CHECK(pU32SetRotAngle(dev2_id, 3u, 0u, 250) == TRUE);
    DialInputValue r_1[1];
    r_1[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 1);
    CHECK(pNtUserInjectDeviceInput(dev2, r_1, 1u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // acc=100
    CHECK(pNtUserInjectDeviceInput(dev2, r_1, 1u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0); // acc=200
    CHECK(pNtUserInjectDeviceInput(dev2, r_1, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 250); // acc=50

    // res == 0 resets to native unit_one (100) and clears acc (50 -> 0).
    CHECK(pU32SetRotAngle(dev2_id, 3u, 0u, 0) == TRUE);
    CHECK(pNtUserInjectDeviceInput(dev2, r_1, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 100);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 100);

    // 9. Broadcast device_id == 0 default inheritance + checked overflow on live wide dial (device 3).
    CHECK(pU32SetRotAngle(0u, 3u, 0u, 150) == TRUE);
    CHECK(pU32SetRotAngle(0u, 2u, 0u, 999) == TRUE); // non-dial must NOT overwrite default

    DialUsageProperties wide_props[2];
    int n_wide = 0;
    add_prop(wide_props, &n_wide, 1u, HID_PAGE_GD, HID_USAGE_DIAL, INT32_MIN, INT32_MAX, 0x14u, 0x0Eu, 0, 0);
    add_prop(wide_props, &n_wide, 1u, HID_PAGE_BTN, 1u, 0, 1, 0u, 0u, 0, 1);
    HANDLE dev3 = NULL;
    CHECK(pNtUserInitializeInputDeviceInjection(
              HID_PAGE_GD, HID_USAGE_IC, wide_props, (UINT32)n_wide, NULL, 3u, &dev3) == TRUE);
    UINT32 dev3_id = dev2_id + 1u;
    CHECK(pU32GetDevInfo(dev3_id, dev_buf) == TRUE);
    CHECK(pU32SetFocus(dev3_id, 0u, hwnd) == TRUE);
    drain_collect(pPeekMessageW, hwnd, batch, 32);

    // Inherited default resolution == 150.
    DialInputValue r_100[1];
    r_100[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 100);
    CHECK(pNtUserInjectDeviceInput(dev3, r_100, 1u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0);
    DialInputValue r_60_only[1];
    r_60_only[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 60);
    CHECK(pNtUserInjectDeviceInput(dev3, r_60_only, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 150);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 150);

    // Overflow check 1: res = INT32_MAX, two +1.5e9 injections accumulate safely in 64-bit.
    CHECK(pU32SetRotAngle(dev3_id, 3u, 0u, INT32_MAX) == TRUE);
    DialInputValue r_big[1];
    r_big[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 1500000000);
    CHECK(pNtUserInjectDeviceInput(dev3, r_big, 1u) == TRUE);
    CHECK(drain_collect(pPeekMessageW, hwnd, batch, 32) == 0);
    CHECK(pNtUserInjectDeviceInput(dev3, r_big, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == (LPARAM)INT32_MAX);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == INT32_MAX);

    // Overflow check 2: res = -1 with INT32_MIN delta must not divide-trap.
    CHECK(pU32SetRotAngle(dev3_id, 3u, 0u, -1) == TRUE);
    DialInputValue r_min[1];
    r_min[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, INT32_MIN);
    CHECK(pNtUserInjectDeviceInput(dev3, r_min, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == (LPARAM)INT32_MIN);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == INT32_MIN);

    // Overflow check 3: negative resolution (-100) matches retail truncating idiv/imul.
    CHECK(pU32SetRotAngle(dev3_id, 3u, 0u, -100) == TRUE);
    DialInputValue r_250[1];
    r_250[0] = mk_val(HID_PAGE_GD, HID_USAGE_DIAL, 250);
    CHECK(pNtUserInjectDeviceInput(dev3, r_250, 1u) == TRUE);
    n_msgs = drain_collect(pPeekMessageW, hwnd, batch, 32);
    CHECK(find_in(batch, n_msgs, WM_IC_ROTATION, &rot_wp, &rot_lp) == 1);
    CHECK(rot_lp == 200);
    CHECK(pU32GetInfo((UINT32)rot_wp, info_buf) == TRUE);
    CHECK((INT32)rd_u32(info_buf, 0x18u) == 200);

    // 10. Clean teardown & restore default resolution.
    CHECK(pU32SetRotAngle(0u, 3u, 0u, 0) == TRUE);
    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(pUnregisterClassW(L"ZeroRotation324Wnd", NULL) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(dev3) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(dev2) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(dev1) == TRUE);

    printf("PASS zero_rotation324\n");
    return 0;
}
