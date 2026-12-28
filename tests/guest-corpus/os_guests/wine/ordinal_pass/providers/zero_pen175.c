// Dynamic Win64 guest test for retail x64 ninput.dll downlevel input exports:
//   #1    DefaultInputHandler (named + ordinal #1)
//   #2506 ConfigureDownlevelInput (ordinal-only -noname)
// Verifies export visibility, validated guest-memory parsing and clamping in
// #2506, synthetic PT_PEN and PT_TOUCH WM_POINTER* routing through
// DefaultInputHandler (hover promotion, -PenInteractionModel 1 vs 2, barrel
// button override, RegisterTouchWindow exclusion, stationary tap promotion,
// two-finger GID_ZOOM -> Ctrl+WM_MOUSEWHEEL, SetGestureConfig pan blocking,
// SysListView32/SHELLDLL_DefView zoom veto), and GID_PAN scroll modes
// (scrollbar thumb-track, SB_LINEDOWN line-stepping, wheel delta quantization,
// speed percentage scaling, horizontal wheel negation, and mismatched wParam
// handle closure).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define ORD(lib, n) ((void *)GetProcAddress((lib), MAKEINTRESOURCEA(n)))
#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#ifndef SM_XVIRTUALSCREEN
#define SM_XVIRTUALSCREEN 76
#endif
#ifndef SM_YVIRTUALSCREEN
#define SM_YVIRTUALSCREEN 77
#endif

#define P175_WM_SETTINGCHANGE 0x001Au
#define P175_WM_DISPLAYCHANGE 0x007Eu
#define P175_WM_HSCROLL       0x0114u
#define P175_WM_VSCROLL       0x0115u
#define P175_WM_GESTURE       0x0119u
#define P175_WM_MOUSEMOVE     0x0200u
#define P175_WM_LBUTTONDOWN   0x0201u
#define P175_WM_LBUTTONUP     0x0202u
#define P175_WM_MOUSEWHEEL    0x020Au
#define P175_WM_MOUSEHWHEEL   0x020Eu
#define P175_WM_POINTERUPDATE 0x0245u
#define P175_WM_POINTERDOWN   0x0246u
#define P175_WM_POINTERUP     0x0247u
#define P175_WM_POINTERENTER  0x0249u
#define P175_WM_POINTERLEAVE  0x024Au

#define P175_PT_TOUCH         2u
#define P175_PT_PEN           3u
#define P175_FEEDBACK_NONE    3u

#define P175_PF_INRANGE       0x00000002u
#define P175_PF_INCONTACT     0x00000004u
#define P175_PF_DOWN          0x00010000u
#define P175_PF_UPDATE        0x00020000u
#define P175_PF_UP            0x00040000u
#define P175_PEN_FLAG_BARREL  0x00000001u

#define P175_GID_BEGIN        1u
#define P175_GID_END          2u
#define P175_GID_ZOOM         3u
#define P175_GID_PAN          4u
#define P175_GF_BEGIN         0x00000001u
#define P175_GF_END           0x00000004u
#define P175_GC_PAN           0x00000001u

#define P175_SB_HORZ          0
#define P175_SB_VERT          1
#define P175_SB_LINEUP        0u
#define P175_SB_LINEDOWN      1u
#define P175_SB_THUMBTRACK    5u
#define P175_SB_ENDSCROLL     8u
#define P175_SIF_ALL          0x0017u

#define P175_MK_CONTROL       0x0008u
#define P175_WHEEL_DELTA      120

#define P175_PTI_SIZE         152u
#define P175_GI_SIZE          56u

typedef LRESULT (WINAPI *DefaultInputHandlerFn)(HWND, UINT, WPARAM, LPARAM);
typedef void    (WINAPI *ConfigureDownlevelInputFn)(LPCSTR);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *SetFocusFn)(HWND);
typedef int     (WINAPI *GetSysMetricsFn)(int);
typedef int     (WINAPI *SetScrollInfoFn)(HWND, int, const void *, BOOL);
typedef int     (WINAPI *GetScrollPosFn)(HWND, int);
typedef int     (WINAPI *SetScrollPosFn)(HWND, int, int, BOOL);
typedef SHORT   (WINAPI *GetKeyStateFn)(int);
typedef HANDLE  (WINAPI *CreateSynthPtrDevFn)(UINT32, UINT32, UINT32);
typedef void    (WINAPI *DestroySynthPtrDevFn)(HANDLE);
typedef BOOL    (WINAPI *InjectSynthPtrFn)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *RegisterTouchWinFn)(HWND, ULONG);
typedef BOOL    (WINAPI *SetGestureConfigFn)(HWND, DWORD, UINT, const void *, UINT);
typedef BOOL    (WINAPI *GetGestureInfoFn)(HANDLE, void *);
typedef BOOL    (WINAPI *NtUserInjectGestureFn)(HWND, UINT32, ULONG_PTR, const void *, const void *);

static DefWinProcWFn  g_def_proc   = NULL;
static GetScrollPosFn g_get_spos   = NULL;
static SetScrollPosFn g_set_spos   = NULL;
static int            g_line_steps = 0;

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i16(unsigned char *p, size_t off, int16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static LRESULT CALLBACK pen175_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == P175_WM_VSCROLL) {
        UINT code = (UINT)(wp & 0xFFFFu);
        if (code == P175_SB_LINEDOWN || code == P175_SB_LINEUP) {
            int cur = g_get_spos(hwnd, P175_SB_VERT);
            int next = (code == P175_SB_LINEDOWN) ? (cur + 1) : (cur > 0 ? cur - 1 : 0);
            g_set_spos(hwnd, P175_SB_VERT, next, TRUE);
            g_line_steps++;
            return 0;
        }
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

static void set_scroll(SetScrollInfoFn set_si, HWND hwnd, int bar, int min_v, int max_v, uint32_t page, int pos) {
    unsigned char si[28];
    memset(si, 0, sizeof(si));
    wr_u32(si, 0, 28u);
    wr_u32(si, 4, P175_SIF_ALL);
    wr_i32(si, 8, min_v);
    wr_i32(si, 12, max_v);
    wr_u32(si, 16, page);
    wr_i32(si, 20, pos);
    set_si(hwnd, bar, si, TRUE);
}

static void build_pen_pti(unsigned char out[P175_PTI_SIZE], int32_t x, int32_t y, uint32_t flags, uint32_t pen_flags) {
    memset(out, 0, P175_PTI_SIZE);
    wr_u32(out, 0, P175_PT_PEN);
    wr_u32(out, 8, P175_PT_PEN);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 104, pen_flags);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, 512u);
}

static void build_touch_pti(unsigned char out[P175_PTI_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, P175_PTI_SIZE);
    wr_u32(out, 0, P175_PT_TOUCH);
    wr_u32(out, 8, P175_PT_TOUCH);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 7u);
    wr_i32(out, 112, x - 2);
    wr_i32(out, 116, y - 2);
    wr_i32(out, 120, x + 2);
    wr_i32(out, 124, y + 2);
    wr_u32(out, 144, 90u);
    wr_u32(out, 148, 512u);
}

static BOOL inject_gesture(
    NtUserInjectGestureFn inj_g,
    HWND hwnd,
    uint32_t id,
    uint32_t flags,
    int16_t x,
    int16_t y,
    uint32_t instance_id,
    uint64_t args
) {
    unsigned char gi[P175_GI_SIZE];
    memset(gi, 0, sizeof(gi));
    wr_u32(gi, 0x00, P175_GI_SIZE);
    wr_u32(gi, 0x04, flags);
    wr_u32(gi, 0x08, id);
    wr_u64(gi, 0x10, (uint64_t)(uintptr_t)hwnd);
    wr_i16(gi, 0x18, x);
    wr_i16(gi, 0x1A, y);
    wr_u32(gi, 0x1C, instance_id);
    wr_u32(gi, 0x20, instance_id);
    wr_u64(gi, 0x28, args);
    return inj_g(hwnd, 0u, 0u, gi, NULL);
}

static int dispatch_pointer_msgs(
    PeekMsgWFn peek_msg,
    DefaultInputHandlerFn def_input,
    HWND hwnd
) {
    MSG m;
    int handled = 0;
    while (peek_msg(&m, hwnd, P175_WM_POINTERUPDATE, P175_WM_POINTERLEAVE, PM_REMOVE)) {
        if (m.message == P175_WM_POINTERDOWN
            || m.message == P175_WM_POINTERUPDATE
            || m.message == P175_WM_POINTERUP)
        {
            if (def_input(hwnd, m.message, m.wParam, m.lParam) != 0) {
                return -1;
            }
            handled++;
        }
    }
    return handled;
}

static int drain_gestures_to_handler(
    PeekMsgWFn peek_msg,
    DefaultInputHandlerFn def_input,
    HWND hwnd,
    int *saw_zoom
) {
    MSG m;
    int count = 0;
    while (peek_msg(&m, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE)) {
        if (saw_zoom && m.wParam == P175_GID_ZOOM) {
            *saw_zoom = 1;
        }
        if (def_input(hwnd, m.message, m.wParam, m.lParam) != 0) {
            return -1;
        }
        count++;
    }
    return count;
}

static HWND make_test_window(
    RegClassExWFn reg_cls,
    CreateWinExWFn create_win,
    const WCHAR *cls_name,
    DWORD style,
    int x,
    int y,
    int w,
    int h,
    HWND parent
) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pen175_wndproc;
    wc.lpszClassName = cls_name;
    reg_cls(&wc);
    return create_win(0, cls_name, NULL, style, x, y, w, h, parent, NULL, NULL, NULL);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE ni = LoadLibraryW(L"ninput.dll");
    CHECK(k32 && u32 && w32u && ni);
    CHECK(is_port_builtin(k32) && is_port_builtin(ni));

    // --- 1. Export visibility: #1 DefaultInputHandler (named + ordinal), #2506 (ordinal-only) ---
    DefaultInputHandlerFn pDefByName = (DefaultInputHandlerFn)(void *)GetProcAddress(ni, "DefaultInputHandler");
    DefaultInputHandlerFn pDefByOrd = (DefaultInputHandlerFn)ORD(ni, 1);
    ConfigureDownlevelInputFn pCfg = (ConfigureDownlevelInputFn)ORD(ni, 2506);
    void *p2500 = ORD(ni, 2500);
    void *p2503 = ORD(ni, 2503);
    CHECK(pDefByName != NULL && pDefByOrd == pDefByName);
    CHECK(pCfg != NULL && (void *)pCfg != (void *)pDefByName);
    CHECK((void *)pDefByName != p2500 && (void *)pCfg != p2503);
    CHECK(GetProcAddress(ni, "ConfigureDownlevelInput") == NULL);
    CHECK(GetProcAddress(ni, "#2506") == NULL);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, SetFocus, SetFocusFn);
    BIND(u32, GetSystemMetrics, GetSysMetricsFn);
    BIND(u32, SetScrollInfo, SetScrollInfoFn);
    BIND(u32, GetScrollPos, GetScrollPosFn);
    BIND(u32, SetScrollPos, SetScrollPosFn);
    BIND(u32, GetKeyState, GetKeyStateFn);
    BIND(u32, CreateSyntheticPointerDevice, CreateSynthPtrDevFn);
    BIND(u32, DestroySyntheticPointerDevice, DestroySynthPtrDevFn);
    BIND(u32, InjectSyntheticPointerInput, InjectSynthPtrFn);
    BIND(u32, RegisterTouchWindow, RegisterTouchWinFn);
    BIND(u32, SetGestureConfig, SetGestureConfigFn);
    BIND(u32, GetGestureInfo, GetGestureInfoFn);
    BIND(w32u, NtUserInjectGesture, NtUserInjectGestureFn);

    g_def_proc = pDefWindowProcW;
    g_get_spos = pGetScrollPos;
    g_set_spos = pSetScrollPos;

    // --- 2. #2506 negative memory & overlong string safety ---
    pCfg("-VerticalScrollMode 1 -WheelDelta 40 -VerticalSpeedPct 200 -PenInteractionModel 1");
    pCfg(NULL);
    pCfg((LPCSTR)(uintptr_t)0x1000u);
    pCfg("-UnknownSwitch 123 -WheelDelta");

    char overlong[262];
    memset(overlong, 'x', sizeof(overlong));
    memcpy(overlong, "-WheelDelta 1 ", 14);
    overlong[261] = '\0';
    pCfg(overlong);

    void *pages = VirtualAlloc(NULL, 0x8000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *noacc = (unsigned char *)pages + 0x4000u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(noacc, 0x4000u, PAGE_NOACCESS, &old_prot));
    pCfg((LPCSTR)noacc);
    unsigned char *straddle = noacc - 16;
    memcpy(straddle, "-WheelDelta 1   ", 16);
    pCfg((LPCSTR)straddle);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    // Create test window anchored to the virtual screen.
    int vx = pGetSystemMetrics(SM_XVIRTUALSCREEN);
    int vy = pGetSystemMetrics(SM_YVIRTUALSCREEN);
    int16_t px = (int16_t)(vx + 100);
    int16_t py0 = (int16_t)(vy + 40);
    const WCHAR *cls_main = L"ZeroPen175MainWin";
    HWND hwnd = make_test_window(
        pRegisterClassExW,
        pCreateWindowExW,
        cls_main,
        WS_POPUP | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL,
        vx + 20,
        vy + 20,
        400,
        300,
        NULL
    );
    CHECK(hwnd != NULL);
    set_scroll(pSetScrollInfo, hwnd, P175_SB_VERT, 0, 200, 50u, 20);
    set_scroll(pSetScrollInfo, hwnd, P175_SB_HORZ, 0, 200, 50u, 20);
    pSetFocus(hwnd);

    // --- 3. DefaultInputHandler negative & setting/display change contracts ---
    CHECK(pDefByName(NULL, P175_WM_POINTERDOWN, 42u, 0) == 0);
    CHECK(pDefByName((HWND)(uintptr_t)0xDEADu, P175_WM_GESTURE, P175_GID_PAN, 0xBEEF) == 0);
    CHECK(pDefByName(hwnd, P175_WM_POINTERDOWN, 9999u, 0) == 0);
    CHECK(pDefByName(hwnd, WM_USER + 7u, 0u, 0) == 0);
    CHECK(pDefByName(hwnd, P175_WM_SETTINGCHANGE, 0u, 0) == 0);
    CHECK(pDefByName(hwnd, P175_WM_DISPLAYCHANGE, 0u, 0) == 0);

    // Mismatched wParam on valid HGESTUREINFO: closes handle without scrolling.
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_BEGIN, px, py0, 77u, 0u));
    MSG gmsg;
    CHECK(pPeekMessageW(&gmsg, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));
    CHECK(pDefByName(hwnd, P175_WM_GESTURE, P175_GID_ZOOM, gmsg.lParam) == 0);
    unsigned char gi_probe[P175_GI_SIZE];
    memset(gi_probe, 0, sizeof(gi_probe));
    wr_u32(gi_probe, 0, P175_GI_SIZE);
    CHECK(!pGetGestureInfo((HANDLE)gmsg.lParam, gi_probe));

    // --- 4. Verify prior #2506 (-WheelDelta 40, -VerticalSpeedPct 200) survived negative calls ---
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_BEGIN, px, py0, 81u, 0u));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, 0u, px, (int16_t)(py0 + 120), 81u, 0u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL) == 2);
    MSG mw;
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, 0u, px, (int16_t)(py0 + 240), 81u, 0u));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_END, px, (int16_t)(py0 + 240), 81u, 0u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL) == 2);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE));
    CHECK((int16_t)((mw.wParam >> 16) & 0xFFFFu) == 40);

    // Horizontal wheel negation + speed scaling (-HorizontalScrollMode 1 -WheelDelta 1 -HorizontalSpeedPct 200).
    pCfg("-HorizontalScrollMode 1 -WheelDelta 1 -HorizontalSpeedPct 200");
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_BEGIN, px, (int16_t)(py0 + 60), 82u, 0u));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_END, (int16_t)(px + 60), (int16_t)(py0 + 60), 82u, 0u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL) == 2);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEHWHEEL, P175_WM_MOUSEHWHEEL, PM_REMOVE));
    CHECK((int16_t)((mw.wParam >> 16) & 0xFFFFu) == -10);

    // -WheelDelta 120 + -VerticalSpeedPct 600: dy=+240 -> 1440 / 12 = +120.
    pCfg("-VerticalScrollMode 1 -WheelDelta 120 -VerticalSpeedPct 600");
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_BEGIN, px, py0, 83u, 0u));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_END, px, (int16_t)(py0 + 240), 83u, 0u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL) == 2);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE));
    CHECK((int16_t)((mw.wParam >> 16) & 0xFFFFu) == P175_WHEEL_DELTA);

    // -VerticalScrollMode 2 -ScrollbarMethod 2 (line-stepping via SendMessageTimeoutW).
    pCfg("-VerticalScrollMode 2 -ScrollbarMethod 2 -VerticalSpeedPct 100");
    g_line_steps = 0;
    int pos_before_step = pGetScrollPos(hwnd, P175_SB_VERT);
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_BEGIN, px, (int16_t)(py0 + 160), 84u, 0u));
    CHECK(inject_gesture(pNtUserInjectGesture, hwnd, P175_GID_PAN, P175_GF_END, px, (int16_t)(py0 + 100), 84u, 0u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL) == 2);
    CHECK(g_line_steps > 0);
    CHECK(pGetScrollPos(hwnd, P175_SB_VERT) > pos_before_step);

    // --- 5. Synthetic PT_PEN device: hover, PenInteractionModel 1 vs 2, barrel override ---
    HANDLE pen_dev = pCreateSyntheticPointerDevice(P175_PT_PEN, 1u, P175_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);
    unsigned char pti[P175_PTI_SIZE];

    // 5a. In-air hover promotes to WM_MOUSEMOVE.
    build_pen_pti(pti, 100, 120, P175_PF_INRANGE | P175_PF_UPDATE, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) >= 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEMOVE, P175_WM_MOUSEMOVE, PM_REMOVE));
    build_pen_pti(pti, 100, 120, P175_PF_UPDATE, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    while (pPeekMessageW(&mw, hwnd, P175_WM_POINTERUPDATE, P175_WM_POINTERLEAVE, PM_REMOVE)) {}

    // 5b. -PenInteractionModel 1: drag promotes directly to mouse, zero WM_GESTURE.
    pCfg("-PenInteractionModel 1");
    build_pen_pti(pti, 120, 200, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONDOWN, P175_WM_LBUTTONDOWN, PM_REMOVE));
    build_pen_pti(pti, 120, 100, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEMOVE, P175_WM_MOUSEMOVE, PM_REMOVE));
    build_pen_pti(pti, 120, 100, P175_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONUP, P175_WM_LBUTTONUP, PM_REMOVE));
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));

    // 5c. -PenInteractionModel 2: drag synthesizes GID_PAN -> thumb-track scrolls window.
    pCfg("-PenInteractionModel 2 -VerticalScrollMode 2 -ScrollbarMethod 1 -VerticalSpeedPct 100");
    set_scroll(pSetScrollInfo, hwnd, P175_SB_VERT, 0, 200, 50u, 20);
    while (pPeekMessageW(&mw, hwnd, P175_WM_VSCROLL, P175_WM_VSCROLL, PM_REMOVE)) {}

    build_pen_pti(pti, 120, 220, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_pen_pti(pti, 120, 100, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_pen_pti(pti, 120, 100, P175_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);

    int pen_gestures = drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, NULL);
    CHECK(pen_gestures >= 4);
    CHECK(pGetScrollPos(hwnd, P175_SB_VERT) > 20);
    int saw_track = 0, saw_end = 0;
    while (pPeekMessageW(&mw, hwnd, P175_WM_VSCROLL, P175_WM_VSCROLL, PM_REMOVE)) {
        UINT code = (UINT)(mw.wParam & 0xFFFFu);
        if (code == P175_SB_THUMBTRACK) saw_track = 1;
        if (code == P175_SB_ENDSCROLL) saw_end = 1;
    }
    CHECK(saw_track && saw_end);

    // 5d. -PenInteractionModel 2 with PEN_FLAG_BARREL overrides to mouse promotion.
    build_pen_pti(pti, 120, 200, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN, P175_PEN_FLAG_BARREL);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONDOWN, P175_WM_LBUTTONDOWN, PM_REMOVE));
    build_pen_pti(pti, 120, 200, P175_PF_UP, P175_PEN_FLAG_BARREL);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONUP, P175_WM_LBUTTONUP, PM_REMOVE));
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));

    // --- 6. Synthetic PT_TOUCH device: tap, two-finger zoom, pan block, zoom veto ---
    HANDLE touch_dev = pCreateSyntheticPointerDevice(P175_PT_TOUCH, 2u, P175_FEEDBACK_NONE);
    CHECK(touch_dev != NULL);

    // 6a. Stationary touch tap -> WM_LBUTTONDOWN + WM_LBUTTONUP.
    build_touch_pti(pti, 1u, 140, 140, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_touch_pti(pti, 1u, 140, 140, P175_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONDOWN, P175_WM_LBUTTONDOWN, PM_REMOVE));
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_LBUTTONUP, P175_WM_LBUTTONUP, PM_REMOVE));
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));

    // 6b. Two-finger spread -> GID_ZOOM -> Ctrl + WM_MOUSEWHEEL(+120).
    unsigned char pair[P175_PTI_SIZE * 2u];
    build_touch_pti(pair, 1u, 100, 140, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN);
    build_touch_pti(pair + P175_PTI_SIZE, 2u, 160, 140, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pair, 2u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 2);

    build_touch_pti(pair, 1u, 80, 140, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE);
    build_touch_pti(pair + P175_PTI_SIZE, 2u, 220, 140, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pair, 2u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 2);

    build_touch_pti(pair, 1u, 80, 140, P175_PF_UP);
    build_touch_pti(pair + P175_PTI_SIZE, 2u, 220, 140, P175_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pair, 2u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 2);

    int saw_zoom = 0;
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, hwnd, &saw_zoom) >= 4);
    CHECK(saw_zoom);
    CHECK(pPeekMessageW(&mw, hwnd, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE));
    CHECK((int16_t)((mw.wParam >> 16) & 0xFFFFu) == P175_WHEEL_DELTA);
    CHECK((mw.wParam & P175_MK_CONTROL) != 0);
    CHECK((pGetKeyState(VK_CONTROL) & 0x8000) == 0);
    while (pPeekMessageW(&mw, hwnd, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE)) {}

    // 6c. SetGestureConfig blocking GID_PAN suppresses touch pan WM_GESTURE.
    unsigned char gc[12];
    wr_u32(gc, 0, P175_GID_PAN);
    wr_u32(gc, 4, 0u);
    wr_u32(gc, 8, P175_GC_PAN);
    CHECK(pSetGestureConfig(hwnd, 0u, 1u, gc, 12u));
    build_touch_pti(pti, 1u, 120, 200, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_touch_pti(pti, 1u, 120, 100, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_touch_pti(pti, 1u, 120, 100, P175_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));

    // 6d. RegisterTouchWindow suppresses pen interactive WM_GESTURE.
    CHECK(pRegisterTouchWindow(hwnd, 0u));
    build_pen_pti(pti, 120, 220, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_DOWN, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_pen_pti(pti, 120, 120, P175_PF_INRANGE | P175_PF_INCONTACT | P175_PF_UPDATE, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    build_pen_pti(pti, 120, 120, P175_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u));
    CHECK(dispatch_pointer_msgs(pPeekMessageW, pDefByName, hwnd) == 1);
    CHECK(!pPeekMessageW(&mw, hwnd, P175_WM_GESTURE, P175_WM_GESTURE, PM_REMOVE));

    // 6e. VetoZoomAction: SysListView32 inside SHELLDLL_DefView suppresses Ctrl+wheel.
    HWND defview = make_test_window(
        pRegisterClassExW,
        pCreateWindowExW,
        L"SHELLDLL_DefView",
        WS_POPUP | WS_VISIBLE,
        vx + 460,
        vy + 20,
        240,
        200,
        NULL
    );
    CHECK(defview != NULL);
    HWND listview = make_test_window(
        pRegisterClassExW,
        pCreateWindowExW,
        L"SysListView32",
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        200,
        160,
        defview
    );
    CHECK(listview != NULL);
    pSetFocus(listview);
    CHECK(inject_gesture(pNtUserInjectGesture, listview, P175_GID_ZOOM, P175_GF_BEGIN, 100, 100, 91u, 60u));
    CHECK(inject_gesture(pNtUserInjectGesture, listview, P175_GID_ZOOM, P175_GF_END, 100, 100, 91u, 160u));
    CHECK(drain_gestures_to_handler(pPeekMessageW, pDefByName, listview, NULL) == 2);
    CHECK(!pPeekMessageW(&mw, listview, P175_WM_MOUSEWHEEL, P175_WM_MOUSEWHEEL, PM_REMOVE));

    // Cleanup & restore defaults.
    pDestroySyntheticPointerDevice(touch_dev);
    pDestroySyntheticPointerDevice(pen_dev);
    pDestroyWindow(listview);
    pDestroyWindow(defview);
    pDestroyWindow(hwnd);
    pUnregisterClassW(L"SysListView32", NULL);
    pUnregisterClassW(L"SHELLDLL_DefView", NULL);
    pUnregisterClassW(cls_main, NULL);
    pCfg("-VerticalScrollMode 0 -HorizontalScrollMode 0 -VerticalSpeedPct 100 "
         "-HorizontalSpeedPct 100 -ScrollbarMethod 0 -WheelDelta 1 "
         "-ZoomMethod 0 -ZoomModifiers 0 -PenInteractionModel 0");

    puts("PASS zero_pen175");
    return 0;
}
