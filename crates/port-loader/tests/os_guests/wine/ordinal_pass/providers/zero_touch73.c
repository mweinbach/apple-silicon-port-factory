// Verified Win64 dynamic guest test for win32u synthetic pointer device
// creation and pointer device injection initialization syscalls backed by
// win32u/touch73.rs:
// - NtUserCreateSyntheticPointerDevice2
// - NtUserInitializePointerDeviceInjection
// - NtUserInitializePointerDeviceInjectionEx
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_MONITOR_HANDLE
#define ERROR_INVALID_MONITOR_HANDLE 1461u
#endif

#ifndef MONITOR_DEFAULTTOPRIMARY
#define MONITOR_DEFAULTTOPRIMARY 1u
#endif
#ifndef SM_XVIRTUALSCREEN
#define SM_XVIRTUALSCREEN 76
#endif
#ifndef SM_YVIRTUALSCREEN
#define SM_YVIRTUALSCREEN 77
#endif

#define T73_DESC_SIZE               0x28u
#define T73_POINTER_DEV_INFO_SIZE   1080u
#define T73_PTI_SIZE                152u
#define T73_TOUCH_INFO_SIZE         144u
#define T73_PEN_INFO_SIZE           120u

#define T73_PT_TOUCH                2u
#define T73_PT_PEN                  3u
#define T73_PT_TOUCHPAD             5u

#define T73_FEEDBACK_DEFAULT        1u
#define T73_FEEDBACK_INDIRECT       2u
#define T73_FEEDBACK_NONE           3u

#define T73_WM_POINTERDEVICECHANGE  0x0238u
#define T73_WM_POINTERUPDATE        0x0245u
#define T73_WM_POINTERDOWN          0x0246u
#define T73_WM_POINTERUP            0x0247u
#define T73_WM_POINTERENTER         0x0249u
#define T73_WM_POINTERLEAVE         0x024Au

#define T73_PDC_ARRIVAL             1u
#define T73_PDC_REMOVAL             2u

typedef BOOL     (WINAPI *CreateSynthPtrDev2Fn)(const void *, HANDLE *);
typedef BOOL     (WINAPI *InitPtrDevInjFn)(UINT32, UINT32, HANDLE, UINT32, HANDLE *);
typedef BOOL     (WINAPI *InitPtrDevInjExFn)(UINT32, UINT32, HANDLE, UINT32, UINT32, HANDLE *);
typedef BOOL     (WINAPI *InjectPtrInputFn)(HANDLE, const void *, UINT32);
typedef BOOL     (WINAPI *RemoveInjDevFn)(HANDLE);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef int      (WINAPI *GetSysMetricsFn)(int);
typedef HMONITOR (WINAPI *MonFromPointFn)(POINT, DWORD);
typedef BOOL     (WINAPI *GetPtrDevsFn)(UINT32 *, void *);
typedef BOOL     (WINAPI *GetPtrDevPropsFn)(HANDLE, UINT32 *, void *);
typedef BOOL     (WINAPI *GetPtrTouchInfoFn)(UINT32, void *);
typedef BOOL     (WINAPI *GetPtrPenInfoFn)(UINT32, void *);
typedef BOOL     (WINAPI *RegPtrDevNotifFn)(HWND, BOOL);

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK touch73_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint16_t rd_u16(const unsigned char *p, size_t off) {
    uint16_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const unsigned char *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_desc(
    unsigned char out[T73_DESC_SIZE],
    uint32_t pointer_type,
    uint32_t max_count,
    uint32_t visual_mode,
    uint64_t hmonitor,
    uint32_t dim_x,
    uint32_t dim_y,
    uint32_t flags
) {
    memset(out, 0, T73_DESC_SIZE);
    wr_u32(out, 0x00, pointer_type);
    wr_u32(out, 0x04, max_count);
    wr_u32(out, 0x08, visual_mode);
    wr_u64(out, 0x10, hmonitor);
    wr_u32(out, 0x18, dim_x);
    wr_u32(out, 0x1C, dim_y);
    wr_u32(out, 0x20, flags);
}

static void build_touch_pti(
    unsigned char out[T73_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t pressure
) {
    memset(out, 0, T73_PTI_SIZE);
    wr_u32(out, 0, T73_PT_TOUCH);
    wr_u32(out, 8, T73_PT_TOUCH);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 7u);
    wr_i32(out, 112, x - 2);
    wr_i32(out, 116, y - 2);
    wr_i32(out, 120, x + 2);
    wr_i32(out, 124, y + 2);
    wr_u32(out, 144, 135u);
    wr_u32(out, 148, pressure);
}

static void build_pen_pti(
    unsigned char out[T73_PTI_SIZE],
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t pressure
) {
    memset(out, 0, T73_PTI_SIZE);
    wr_u32(out, 0, T73_PT_PEN);
    wr_u32(out, 8, T73_PT_PEN);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, pressure);
}

static UINT32 query_pointer_device_count(GetPtrDevsFn get_devs) {
    UINT32 count = 0;
    if (!get_devs(&count, NULL)) {
        return UINT32_MAX;
    }
    return count;
}

static int pointer_devices_has(
    GetPtrDevsFn get_devs,
    HANDLE dev,
    uint32_t expected_kind,
    uint16_t expected_contacts
) {
    UINT32 count = 0;
    if (!get_devs(&count, NULL) || count == 0) {
        return 0;
    }
    unsigned char *buf = (unsigned char *)calloc((size_t)count, T73_POINTER_DEV_INFO_SIZE);
    if (!buf) {
        return 0;
    }
    int found = 0;
    if (get_devs(&count, buf)) {
        for (UINT32 i = 0; i < count; ++i) {
            const unsigned char *row = buf + (size_t)i * T73_POINTER_DEV_INFO_SIZE;
            if (rd_u64(row, 8) == (uint64_t)(uintptr_t)dev &&
                rd_u32(row, 16) == expected_kind &&
                rd_u16(row, 36) == expected_contacts) {
                found = 1;
                break;
            }
        }
    }
    free(buf);
    return found;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserCreateSyntheticPointerDevice2, CreateSynthPtrDev2Fn);
    BIND(w32u, NtUserInitializePointerDeviceInjection, InitPtrDevInjFn);
    BIND(w32u, NtUserInitializePointerDeviceInjectionEx, InitPtrDevInjExFn);
    BIND(w32u, NtUserInjectPointerInput, InjectPtrInputFn);
    BIND(w32u, NtUserRemoveInjectionDevice, RemoveInjDevFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, GetSystemMetrics, GetSysMetricsFn);
    BIND(u32, MonitorFromPoint, MonFromPointFn);
    BIND(u32, GetPointerDevices, GetPtrDevsFn);
    BIND(u32, GetPointerDeviceProperties, GetPtrDevPropsFn);
    BIND(u32, GetPointerTouchInfo, GetPtrTouchInfoFn);
    BIND(u32, GetPointerPenInfo, GetPtrPenInfoFn);
    BIND(u32, RegisterPointerDeviceNotifications, RegPtrDevNotifFn);
    g_def_proc = DefWindowProcW;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = touch73_wndproc;
    wc.lpszClassName = L"zero_touch73_cls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0,
        wc.lpszClassName,
        L"zero_touch73",
        WS_POPUP | WS_VISIBLE,
        20, 20, 240, 180,
        NULL, NULL, NULL, NULL
    );
    CHECK(hwnd != NULL);
    CHECK(RegisterPointerDeviceNotifications(hwnd, TRUE));

    POINT mon_pt = { 40, 40 };
    HMONITOR hmon = MonitorFromPoint(mon_pt, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);
    int vleft = GetSystemMetrics(SM_XVIRTUALSCREEN);
    int vtop  = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int32_t sx = (int32_t)(70 - vleft);
    int32_t sy = (int32_t)(80 - vtop);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *noacc_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL && noacc_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(noacc_page, 4096, PAGE_NOACCESS, &old_prot));

    UINT32 baseline = query_pointer_device_count(GetPointerDevices);
    CHECK(baseline != UINT32_MAX);

    // ------------------------------------------------------------------
    // 1. NtUserCreateSyntheticPointerDevice2: live touch + pen + teardown
    // ------------------------------------------------------------------
    {
        unsigned char raw_desc[T73_DESC_SIZE + 2];
        memset(raw_desc, 0xAA, sizeof(raw_desc));
        build_desc(raw_desc + 1, T73_PT_TOUCH, 4u, T73_FEEDBACK_NONE, (uint64_t)(uintptr_t)hmon, 0u, 0u, 0u);

        unsigned char raw_dev[sizeof(HANDLE) + 2];
        memset(raw_dev, 0x55, sizeof(raw_dev));
        SetLastError(0x1357u);
        CHECK(NtUserCreateSyntheticPointerDevice2(raw_desc + 1, (HANDLE *)(void *)(raw_dev + 1)));
        CHECK(GetLastError() == 0x1357u);
        CHECK(raw_dev[0] == 0x55 && raw_dev[sizeof(HANDLE) + 1] == 0x55);

        HANDLE touch_dev = NULL;
        memcpy(&touch_dev, raw_dev + 1, sizeof(touch_dev));
        CHECK(touch_dev != NULL);
        CHECK(pointer_devices_has(GetPointerDevices, touch_dev, 3u, 4u));

        UINT32 prop_count = 0;
        CHECK(GetPointerDeviceProperties(touch_dev, &prop_count, NULL));
        CHECK(prop_count >= 2u);

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDEVICECHANGE, T73_WM_POINTERDEVICECHANGE, PM_REMOVE));
        CHECK(msg.wParam == T73_PDC_ARRIVAL);
        CHECK((HANDLE)(uintptr_t)msg.lParam == touch_dev);

        unsigned char pti[T73_PTI_SIZE];
        build_touch_pti(pti, 1u, sx, sy, 0x10006u, 640u);
        CHECK(NtUserInjectPointerInput(touch_dev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERENTER, T73_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDOWN, T73_WM_POINTERDOWN, PM_REMOVE));

        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);
        unsigned char ti[T73_TOUCH_INFO_SIZE];
        memset(ti, 0, sizeof(ti));
        CHECK(GetPointerTouchInfo(pid, ti));
        CHECK(rd_u64(ti, 16) == (uint64_t)(uintptr_t)touch_dev);
        CHECK(rd_i32(ti, 32) == 70);
        CHECK(rd_i32(ti, 36) == 80);
        CHECK(rd_u32(ti, 136) == 135u);
        CHECK(rd_u32(ti, 140) == 640u);

        build_touch_pti(pti, 1u, sx + 4, sy + 2, 0x20006u, 700u);
        CHECK(NtUserInjectPointerInput(touch_dev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERUPDATE, T73_WM_POINTERUPDATE, PM_REMOVE));

        build_touch_pti(pti, 1u, sx + 4, sy + 2, 0x40000u, 0u);
        CHECK(NtUserInjectPointerInput(touch_dev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERUP, T73_WM_POINTERUP, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERLEAVE, T73_WM_POINTERLEAVE, PM_REMOVE));

        CHECK(NtUserRemoveInjectionDevice(touch_dev));
        CHECK(!pointer_devices_has(GetPointerDevices, touch_dev, 3u, 4u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDEVICECHANGE, T73_WM_POINTERDEVICECHANGE, PM_REMOVE));
        CHECK(msg.wParam == T73_PDC_REMOVAL);
        CHECK((HANDLE)(uintptr_t)msg.lParam == touch_dev);

        SetLastError(0);
        CHECK(!NtUserInjectPointerInput(touch_dev, pti, 1u));
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        SetLastError(0);
        CHECK(!NtUserRemoveInjectionDevice(touch_dev));
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        // Pen device via NtUserCreateSyntheticPointerDevice2.
        unsigned char pen_desc[T73_DESC_SIZE];
        build_desc(pen_desc, T73_PT_PEN, 1u, T73_FEEDBACK_DEFAULT, 0u, 0u, 0u, 0u);
        HANDLE pen_dev = NULL;
        CHECK(NtUserCreateSyntheticPointerDevice2(pen_desc, &pen_dev));
        CHECK(pen_dev != NULL);
        CHECK(pointer_devices_has(GetPointerDevices, pen_dev, 2u, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDEVICECHANGE, T73_WM_POINTERDEVICECHANGE, PM_REMOVE));

        build_pen_pti(pti, sx, sy, 0x10006u, 777u);
        CHECK(NtUserInjectPointerInput(pen_dev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERENTER, T73_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDOWN, T73_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pen_pid = (UINT32)(msg.wParam & 0xFFFFu);
        unsigned char pi[T73_PEN_INFO_SIZE];
        memset(pi, 0, sizeof(pi));
        CHECK(GetPointerPenInfo(pen_pid, pi));
        CHECK(rd_u64(pi, 16) == (uint64_t)(uintptr_t)pen_dev);
        CHECK(rd_u32(pi, 104) == 777u);

        build_pen_pti(pti, sx, sy, 0x40000u, 0u);
        CHECK(NtUserInjectPointerInput(pen_dev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERUP, T73_WM_POINTERUP, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERLEAVE, T73_WM_POINTERLEAVE, PM_REMOVE));
        CHECK(NtUserRemoveInjectionDevice(pen_dev));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDEVICECHANGE, T73_WM_POINTERDEVICECHANGE, PM_REMOVE));
    }

    // ------------------------------------------------------------------
    // 2. NtUserCreateSyntheticPointerDevice2: negative validation & limits
    // ------------------------------------------------------------------
    {
        HANDLE dev = (HANDLE)(uintptr_t)0x1234u;
        SetLastError(0);
        CHECK(!NtUserCreateSyntheticPointerDevice2(NULL, &dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(dev == (HANDLE)(uintptr_t)0x1234u);

        SetLastError(0);
        CHECK(!NtUserCreateSyntheticPointerDevice2(noacc_page, &dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        unsigned char desc[T73_DESC_SIZE];
        // Invalid pointerType / maxCount / visualMode / flags / dimension contracts.
        build_desc(desc, 0u, 1u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCH, 0u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCH, 257u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_PEN, 2u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCHPAD, 6u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCHPAD, 2u, T73_FEEDBACK_DEFAULT, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCHPAD, 2u, T73_FEEDBACK_NONE, (uint64_t)(uintptr_t)hmon, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, 0u, 100u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, 0u, 100u, 0u, 1u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 2u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);
        build_desc(desc, T73_PT_TOUCHPAD, 2u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 4u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);

        // Invalid HMONITOR -> ERROR_INVALID_MONITOR_HANDLE (1461).
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, 0xDEADu, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_INVALID_MONITOR_HANDLE);

        // Honest ERROR_NOT_SUPPORTED (50) for indirect feedback, touchpad, custom dims.
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_INDIRECT, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_NOT_SUPPORTED);
        build_desc(desc, T73_PT_TOUCHPAD, 5u, T73_FEEDBACK_NONE, 0u, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_NOT_SUPPORTED);
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, 0u, 1000u, 800u, 1u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, &dev) && GetLastError() == ERROR_NOT_SUPPORTED);

        // Unwritable output HANDLE -> ERROR_NOACCESS (998) with zero handle leak.
        build_desc(desc, T73_PT_TOUCH, 2u, T73_FEEDBACK_NONE, (uint64_t)(uintptr_t)hmon, 0u, 0u, 0u);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, NULL) && GetLastError() == ERROR_NOACCESS);
        CHECK(!NtUserCreateSyntheticPointerDevice2(desc, (HANDLE *)ro_page) && GetLastError() == ERROR_NOACCESS);
        CHECK(query_pointer_device_count(GetPointerDevices) == baseline);
    }

    // ------------------------------------------------------------------
    // 3. NtUserInitializePointerDeviceInjection & Ex: positive + negative
    // ------------------------------------------------------------------
    {
        HANDLE dev = NULL;
        // Win10 ABI rejects PT_TOUCHPAD with ERROR_INVALID_PARAMETER (87).
        CHECK(!NtUserInitializePointerDeviceInjection(T73_PT_TOUCHPAD, 2u, NULL, T73_FEEDBACK_NONE, &dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserInitializePointerDeviceInjectionEx(T73_PT_TOUCH, 0u, NULL, T73_FEEDBACK_NONE, 0u, &dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserInitializePointerDeviceInjectionEx(T73_PT_PEN, 2u, NULL, T73_FEEDBACK_NONE, 0u, &dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserInitializePointerDeviceInjection(T73_PT_TOUCH, 2u, (HANDLE)(uintptr_t)0xDEADu, T73_FEEDBACK_NONE, &dev));
        CHECK(GetLastError() == ERROR_INVALID_MONITOR_HANDLE);
        CHECK(!NtUserInitializePointerDeviceInjectionEx(T73_PT_TOUCH, 2u, (HANDLE)hmon, T73_FEEDBACK_INDIRECT, 0u, &dev));
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(!NtUserInitializePointerDeviceInjection(T73_PT_TOUCH, 2u, (HANDLE)hmon, T73_FEEDBACK_NONE, NULL));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(!NtUserInitializePointerDeviceInjectionEx(T73_PT_PEN, 1u, (HANDLE)hmon, T73_FEEDBACK_NONE, 0u, (HANDLE *)ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(query_pointer_device_count(GetPointerDevices) == baseline);

        // Live 5-arg touch creation (unaligned output) + injection + teardown.
        unsigned char raw_tdev[sizeof(HANDLE) + 2];
        memset(raw_tdev, 0x66, sizeof(raw_tdev));
        SetLastError(0x2468u);
        CHECK(NtUserInitializePointerDeviceInjection(
            T73_PT_TOUCH,
            3u,
            (HANDLE)hmon,
            T73_FEEDBACK_NONE,
            (HANDLE *)(void *)(raw_tdev + 1)
        ));
        CHECK(GetLastError() == 0x2468u);
        CHECK(raw_tdev[0] == 0x66 && raw_tdev[sizeof(HANDLE) + 1] == 0x66);
        HANDLE tdev = NULL;
        memcpy(&tdev, raw_tdev + 1, sizeof(tdev));
        CHECK(tdev != NULL);
        CHECK(pointer_devices_has(GetPointerDevices, tdev, 3u, 3u));

        unsigned char pti[T73_PTI_SIZE];
        MSG msg;
        memset(&msg, 0, sizeof(msg));
        build_touch_pti(pti, 1u, sx, sy, 0x10006u, 520u);
        CHECK(NtUserInjectPointerInput(tdev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERENTER, T73_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDOWN, T73_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);
        unsigned char ti[T73_TOUCH_INFO_SIZE];
        memset(ti, 0, sizeof(ti));
        CHECK(GetPointerTouchInfo(pid, ti));
        CHECK(rd_u64(ti, 16) == (uint64_t)(uintptr_t)tdev);
        build_touch_pti(pti, 1u, sx, sy, 0x40000u, 0u);
        CHECK(NtUserInjectPointerInput(tdev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERUP, T73_WM_POINTERUP, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERLEAVE, T73_WM_POINTERLEAVE, PM_REMOVE));
        CHECK(NtUserRemoveInjectionDevice(tdev));

        CHECK(!NtUserInitializePointerDeviceInjectionEx(T73_PT_PEN, 1u, NULL, T73_FEEDBACK_DEFAULT, 1u, &dev));
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED && dev == NULL);
        // Live 6-arg pen creation (unaligned output) + injection + teardown.
        unsigned char raw_pdev[sizeof(HANDLE) + 2];
        memset(raw_pdev, 0x77, sizeof(raw_pdev));
        SetLastError(0x3579u);
        CHECK(NtUserInitializePointerDeviceInjectionEx(
            T73_PT_PEN,
            1u,
            NULL,
            T73_FEEDBACK_DEFAULT,
            0u,
            (HANDLE *)(void *)(raw_pdev + 1)
        ));
        CHECK(GetLastError() == 0x3579u);
        CHECK(raw_pdev[0] == 0x77 && raw_pdev[sizeof(HANDLE) + 1] == 0x77);
        HANDLE pdev = NULL;
        memcpy(&pdev, raw_pdev + 1, sizeof(pdev));
        CHECK(pdev != NULL);
        CHECK(pointer_devices_has(GetPointerDevices, pdev, 2u, 1u));

        build_pen_pti(pti, sx, sy, 0x10006u, 888u);
        CHECK(NtUserInjectPointerInput(pdev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERENTER, T73_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERDOWN, T73_WM_POINTERDOWN, PM_REMOVE));
        UINT32 ppid = (UINT32)(msg.wParam & 0xFFFFu);
        unsigned char pi[T73_PEN_INFO_SIZE];
        memset(pi, 0, sizeof(pi));
        CHECK(GetPointerPenInfo(ppid, pi));
        CHECK(rd_u64(pi, 16) == (uint64_t)(uintptr_t)pdev);
        CHECK(rd_u32(pi, 104) == 888u);
        build_pen_pti(pti, sx, sy, 0x40000u, 0u);
        CHECK(NtUserInjectPointerInput(pdev, pti, 1u));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERUP, T73_WM_POINTERUP, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, T73_WM_POINTERLEAVE, T73_WM_POINTERLEAVE, PM_REMOVE));
        CHECK(NtUserRemoveInjectionDevice(pdev));
        CHECK(query_pointer_device_count(GetPointerDevices) == baseline);
    }

    CHECK(VirtualFree(noacc_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, NULL));
    puts("PASS zero_touch73");
    return 0;
}
