// Verified Win64 win32u.dll NtUser* syscalls (wndops-final pass, 18 exports).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)

#define CPD_A2U_W 0x01u
#define CPD_CLASS_W 0x10u
#define CPD_WINDOW_W 0x20u
#define SPI_GETSOUNDSENTRY_W 0x0040u
#define SPI_SETSOUNDSENTRY_W 0x0041u
#define SSF_SOUNDSENTRYON_W 0x0001u
#define SSF_AVAILABLE_W 0x0002u
#define SSWF_TITLE_W 1u
#define SSWF_DISPLAY_W 3u
#define WM_TEST_SEND_RECV (WM_USER + 91)

typedef struct {
    DWORD dwPrivateDataSize;
    DWORD fdwProperty;
    DWORD fdwConversionCaps;
    DWORD fdwSentenceCaps;
    DWORD fdwUICaps;
    DWORD fdwSCSCaps;
    DWORD fdwSelectCaps;
} IMEINFO64;

typedef struct {
    HKL hkl;
    IMEINFO64 ImeInfo;
    WCHAR wszUIClass[16];
    ULONG fdwInitConvMode;
    INT fInitOpen;
    INT fLoadFlag;
    DWORD dwProdVersion;
    DWORD dwImeWinVersion;
    WCHAR wszImeDescription[50];
    WCHAR wszImeFile[80];
    DWORD fFlags;
} IMEINFOEX64;

_Static_assert(sizeof(IMEINFOEX64) == 352, "Win64 IMEINFOEX layout must be 352 bytes");
_Static_assert(offsetof(IMEINFOEX64, wszImeFile) == 0xBC, "wszImeFile offset must be 0xBC");
_Static_assert(sizeof(SOUNDSENTRYW) == 56, "Win64 SOUNDSENTRYW layout must be 56 bytes");
_Static_assert(offsetof(SOUNDSENTRYW, iWindowsEffect) == 32, "iWindowsEffect offset must be 32");

typedef BOOL (WINAPI *FnEnableWindowGDIScaledDpiMessage)(HWND, BOOL);
typedef BOOL (WINAPI *FnIsWindowGDIScaledDpiMessageEnabled)(HWND);
typedef BOOL (WINAPI *FnEnableMouseInPointerForWindow)(HWND, BOOL);
typedef BOOL (WINAPI *FnDisableProcessWindowsGhosting)(void);
typedef BOOL (WINAPI *FnRegisterGhostWindow)(HWND, HWND);
typedef ULONG_PTR (WINAPI *FnGetCPD)(HWND, ULONG, LONG_PTR);
typedef BOOL (WINAPI *FnAllowSetForegroundWindow)(ULONG);
typedef BOOL (WINAPI *FnClearWakeMask)(void);
typedef ULONG (WINAPI *FnGetQueueStatusReadonly)(ULONG_PTR);
typedef HWND (WINAPI *FnGetSendMessageReceiver)(ULONG);
typedef HANDLE (WINAPI *FnGetInputEvent)(ULONG);
typedef BOOL (WINAPI *FnSetThreadInputBlocked)(ULONG, BOOL);
typedef BOOL (WINAPI *FnResetDblClk)(void);
typedef BOOL (WINAPI *FnSetProcessMousewheelRoutingMode)(ULONG);
typedef ULONG (WINAPI *FnGetAppImeLevel)(HWND);
typedef BOOL (WINAPI *FnSetAppImeLevel)(HWND, ULONG);
typedef BOOL (WINAPI *FnGetImeInfoEx)(void *, ULONG);
typedef BOOL (WINAPI *FnSetImeInfoEx)(const void *);
typedef BOOL (WINAPI *FnSetCursorContents)(HANDLE, const ICONINFO *);
typedef BOOL (WINAPI *FnSoundSentry)(void);
typedef HANDLE (WINAPI *FnSetThreadDpiAwarenessContext)(HANDLE);

static volatile LONG g_cpd_wide_len = 0;
static volatile HWND g_wheel_target = NULL;
static volatile DWORD g_sender_tid = 0;
static volatile HWND g_observed_receiver = NULL;
static FnGetSendMessageReceiver g_fn_get_send_recv = NULL;

typedef struct {
    HANDLE ready_ev;
    HANDLE stop_ev;
    HWND worker_hwnd;
} SendWorkerCtx;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETTEXT && lp != 0) {
        const WCHAR *s = (const WCHAR *)lp;
        LONG n = 0;
        while (n < 64 && s[n] != 0) {
            n++;
        }
        g_cpd_wide_len = n;
        return 1;
    }
    if (msg == WM_MOUSEWHEEL) {
        g_wheel_target = hwnd;
        return 0;
    }
    if (msg == WM_TEST_SEND_RECV && g_fn_get_send_recv != NULL) {
        g_observed_receiver = g_fn_get_send_recv(g_sender_tid);
        return 42;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static DWORD WINAPI send_worker_proc(LPVOID param) {
    SendWorkerCtx *ctx = (SendWorkerCtx *)param;
    HWND hw = CreateWindowExW(
        0, L"WndOpsFinalClass", L"Worker", WS_POPUP,
        0, 0, 40, 40, NULL, NULL, GetModuleHandleW(NULL), NULL
    );
    ctx->worker_hwnd = hw;
    SetEvent(ctx->ready_ev);
    if (hw != NULL) {
        while (WaitForSingleObject(ctx->stop_ev, 0) != WAIT_OBJECT_0) {
            MSG m;
            while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
                DispatchMessageW(&m);
            }
            Sleep(1);
        }
        DestroyWindow(hw);
    }
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u && u32);

    BIND(w32u, NtUserEnableWindowGDIScaledDpiMessage, FnEnableWindowGDIScaledDpiMessage);
    BIND(w32u, NtUserEnableMouseInPointerForWindow, FnEnableMouseInPointerForWindow);
    BIND(w32u, NtUserDisableProcessWindowsGhosting, FnDisableProcessWindowsGhosting);
    BIND(w32u, NtUserRegisterGhostWindow, FnRegisterGhostWindow);
    BIND(w32u, NtUserGetCPD, FnGetCPD);
    BIND(w32u, NtUserAllowSetForegroundWindow, FnAllowSetForegroundWindow);
    BIND(w32u, NtUserClearWakeMask, FnClearWakeMask);
    BIND(w32u, NtUserGetQueueStatusReadonly, FnGetQueueStatusReadonly);
    BIND(w32u, NtUserGetSendMessageReceiver, FnGetSendMessageReceiver);
    BIND(w32u, NtUserGetInputEvent, FnGetInputEvent);
    BIND(w32u, NtUserSetThreadInputBlocked, FnSetThreadInputBlocked);
    BIND(w32u, NtUserResetDblClk, FnResetDblClk);
    BIND(w32u, NtUserSetProcessMousewheelRoutingMode, FnSetProcessMousewheelRoutingMode);
    BIND(w32u, NtUserGetAppImeLevel, FnGetAppImeLevel);
    BIND(w32u, NtUserSetAppImeLevel, FnSetAppImeLevel);
    BIND(w32u, NtUserGetImeInfoEx, FnGetImeInfoEx);
    BIND(w32u, NtUserSetImeInfoEx, FnSetImeInfoEx);
    BIND(w32u, NtUserSetCursorContents, FnSetCursorContents);
    BIND(w32u, NtUserSoundSentry, FnSoundSentry);
    g_fn_get_send_recv = NtUserGetSendMessageReceiver;

    BIND(u32, SetThreadDpiAwarenessContext, FnSetThreadDpiAwarenessContext);
    FnIsWindowGDIScaledDpiMessageEnabled is_gdi_scaled =
        (FnIsWindowGDIScaledDpiMessageEnabled)(void *)GetProcAddress(u32, (LPCSTR)(ULONG_PTR)2710);
    CHECK(is_gdi_scaled);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.style = CS_DBLCLKS;
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"WndOpsFinalClass";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"W1", WS_POPUP | WS_VISIBLE,
        20, 20, 120, 100, NULL, NULL, wc.hInstance, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"W2", WS_POPUP | WS_VISIBLE,
        220, 20, 120, 100, NULL, NULL, wc.hInstance, NULL
    );
    HWND child = CreateWindowExW(
        0, L"STATIC", L"Child", WS_CHILD | WS_VISIBLE,
        4, 4, 40, 20, w1, NULL, wc.hInstance, NULL
    );
    CHECK(w1 != NULL && w2 != NULL && child != NULL);

    // 1. GDI-scaled DPI message opt-in shares user32!#2709/#2710.
    CHECK(!NtUserEnableWindowGDIScaledDpiMessage(w1, TRUE)
          && GetLastError() == ERROR_NOT_SUPPORTED);
    HANDLE old_ctx = SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-5);
    HWND gdi_w = CreateWindowExW(
        0, wc.lpszClassName, L"Gdi", WS_POPUP, 0, 0, 80, 60, NULL, NULL, wc.hInstance, NULL
    );
    SetThreadDpiAwarenessContext(old_ctx);
    CHECK(gdi_w != NULL);
    CHECK(!is_gdi_scaled(gdi_w));
    CHECK(NtUserEnableWindowGDIScaledDpiMessage(gdi_w, TRUE));
    CHECK(is_gdi_scaled(gdi_w));
    CHECK(NtUserEnableWindowGDIScaledDpiMessage(gdi_w, FALSE));
    CHECK(!is_gdi_scaled(gdi_w));
    CHECK(DestroyWindow(gdi_w));

    // 2. Per-window mouse-in-pointer shares user32!#2656.
    CHECK(!NtUserEnableMouseInPointerForWindow(NULL, TRUE)
          && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserEnableMouseInPointerForWindow(w1, TRUE));
    CHECK(NtUserEnableMouseInPointerForWindow(w1, FALSE));

    // 3. CallProcData deduplication + ANSI->Wide dispatch via CallWindowProcA.
    LONG_PTR proc_val = GetWindowLongPtrW(w1, GWLP_WNDPROC);
    CHECK(NtUserGetCPD(NULL, CPD_A2U_W | CPD_WINDOW_W, proc_val) == 0);
    CHECK(NtUserGetCPD(w1, CPD_A2U_W | CPD_CLASS_W, proc_val) == 0);
    ULONG_PTR cpd1 = NtUserGetCPD(w1, CPD_A2U_W | CPD_WINDOW_W, proc_val);
    ULONG_PTR cpd2 = NtUserGetCPD(w1, CPD_A2U_W | CPD_WINDOW_W, proc_val);
    CHECK(cpd1 != 0 && cpd1 == cpd2);
    g_cpd_wide_len = 0;
    CHECK(CallWindowProcA((WNDPROC)cpd1, w1, WM_SETTEXT, 0, (LPARAM)"world") == 1);
    CHECK(g_cpd_wide_len == 5);

    // 4. Foreground permission integrated with LockSetForegroundWindow + SetForegroundWindow.
    DWORD pid = GetCurrentProcessId();
    DWORD tid = GetCurrentThreadId();
    CHECK(!NtUserAllowSetForegroundWindow(0x7FFF1234u)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SetForegroundWindow(w1));
    if (GetForegroundWindow() != NULL) {
        CHECK(LockSetForegroundWindow(LSFW_LOCK));
        CHECK(!SetForegroundWindow(w2) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(NtUserAllowSetForegroundWindow(pid));
        CHECK(SetForegroundWindow(w2));
        CHECK(LockSetForegroundWindow(LSFW_LOCK));
        CHECK(NtUserAllowSetForegroundWindow(ASFW_ANY));
        CHECK(SetForegroundWindow(w1));
    } else {
        CHECK(NtUserAllowSetForegroundWindow(pid));
        CHECK(NtUserAllowSetForegroundWindow(ASFW_ANY));
    }

    // 5. Readonly queue status, GetInputEvent, and ClearWakeMask.
    CHECK(NtUserGetQueueStatusReadonly((ULONG_PTR)~0ULL) == 0);
    CHECK(NtUserGetInputEvent(0xFFFFFFFFu) == NULL && GetLastError() == ERROR_INVALID_FLAGS);
    HANDLE qev = NtUserGetInputEvent(QS_POSTMESSAGE);
    CHECK(qev != NULL);
    CHECK(PostThreadMessageW(tid, WM_USER + 77, 1, 2));
    ULONG qs = NtUserGetQueueStatusReadonly(QS_POSTMESSAGE);
    CHECK(qs == ((QS_POSTMESSAGE << 16) | QS_POSTMESSAGE));
    CHECK(WaitForSingleObject(qev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(qev, 0) == WAIT_TIMEOUT); /* synchronization event */
    CHECK(NtUserClearWakeMask());
    CHECK(NtUserGetQueueStatusReadonly(QS_POSTMESSAGE) == qs);
    CHECK(WaitForSingleObject(qev, 0) == WAIT_TIMEOUT);
    MSG msg;
    // Remove only our own message. Unvalidated paint regions keep
    // generating WM_PAINT when a test loop discards them without dispatch.
    CHECK(PeekMessageW(&msg, NULL, WM_USER + 77, WM_USER + 77, PM_REMOVE));
    CHECK(msg.wParam == 1 && msg.lParam == 2);
    CHECK(NtUserGetInputEvent(QS_POSTMESSAGE) == qev); /* queue owns the event */

    // 6. Cross-thread SendMessage receiver tracking.
    CHECK(NtUserGetSendMessageReceiver(0) == NULL && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(NtUserGetSendMessageReceiver(tid) == NULL);
    SendWorkerCtx sctx;
    sctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    sctx.stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    sctx.worker_hwnd = NULL;
    CHECK(sctx.ready_ev != NULL && sctx.stop_ev != NULL);
    HANDLE th = CreateThread(NULL, 0, send_worker_proc, &sctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(sctx.ready_ev, 5000) == WAIT_OBJECT_0);
    CHECK(sctx.worker_hwnd != NULL);
    g_sender_tid = tid;
    g_observed_receiver = NULL;
    CHECK(SendMessageW(sctx.worker_hwnd, WM_TEST_SEND_RECV, 0, 0) == 42);
    CHECK(g_observed_receiver == sctx.worker_hwnd);
    CHECK(NtUserGetSendMessageReceiver(tid) == NULL);
    SetEvent(sctx.stop_ev);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CloseHandle(sctx.ready_ev);
    CloseHandle(sctx.stop_ev);

    // 7. Thread input blocking + ResetDblClk + process mousewheel routing mode.
    CHECK(!NtUserSetThreadInputBlocked(0, TRUE) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetFocus(w1);
    CHECK(!PeekMessageW(&msg, NULL, WM_KEYDOWN, WM_KEYDOWN, PM_NOREMOVE));
    CHECK(NtUserSetThreadInputBlocked(tid, TRUE));
    INPUT ki;
    memset(&ki, 0, sizeof(ki));
    ki.type = INPUT_KEYBOARD;
    ki.ki.wVk = 'A';
    CHECK(SendInput(1, &ki, sizeof(INPUT)) == 1);
    CHECK(!PeekMessageW(&msg, NULL, WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE));
    CHECK(NtUserSetThreadInputBlocked(tid, FALSE));
    CHECK(SendInput(1, &ki, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE) && msg.wParam == 'A');

    CHECK(NtUserResetDblClk());
    CHECK(!NtUserSetProcessMousewheelRoutingMode(9) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetFocus(w1);
    CHECK(SetCursorPos(260, 60));
    CHECK(!PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_NOREMOVE));
    INPUT wi;
    memset(&wi, 0, sizeof(wi));
    wi.type = INPUT_MOUSE;
    wi.mi.dwFlags = MOUSEEVENTF_WHEEL;
    wi.mi.mouseData = (DWORD)WHEEL_DELTA;

    CHECK(NtUserSetProcessMousewheelRoutingMode(0));
    g_wheel_target = NULL;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w1);

    FnSetProcessMousewheelRoutingMode set_routing = (void *)GetProcAddress(u32, MAKEINTRESOURCEA(2657));
    CHECK(set_routing && set_routing(2));
    g_wheel_target = NULL;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w2);
    CHECK(NtUserSetProcessMousewheelRoutingMode(0));

    // 8. AppImeLevel + IMEINFOEX (unaligned, HKL & filename lookup, fLoadFlag immutability).
    CHECK(NtUserGetAppImeLevel(NULL) == 0 && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserSetAppImeLevel(w1, 3));
    CHECK(NtUserGetAppImeLevel(w1) == 3);

    unsigned char ime_raw[sizeof(IMEINFOEX64) + 2];
    memset(ime_raw, 0, sizeof(ime_raw));
    IMEINFOEX64 rec;
    memset(&rec, 0, sizeof(rec));
    rec.hkl = (HKL)(ULONG_PTR)0xE0020411u;
    rec.ImeInfo.dwPrivateDataSize = 128;
    const WCHAR fname[] = L"GuestIme.ime";
    memcpy(rec.wszImeFile, fname, sizeof(fname));
    memcpy(ime_raw + 1, &rec, sizeof(rec));
    CHECK(NtUserSetImeInfoEx(ime_raw + 1));
    rec.fLoadFlag = 1;
    memcpy(ime_raw + 1, &rec, sizeof(rec));
    CHECK(NtUserSetImeInfoEx(ime_raw + 1));
    rec.ImeInfo.dwPrivateDataSize = 999;
    memcpy(ime_raw + 1, &rec, sizeof(rec));
    CHECK(NtUserSetImeInfoEx(ime_raw + 1));

    unsigned char q_raw[sizeof(IMEINFOEX64) + 2];
    memset(q_raw, 0, sizeof(q_raw));
    IMEINFOEX64 q;
    memset(&q, 0, sizeof(q));
    q.hkl = rec.hkl;
    memcpy(q_raw + 1, &q, sizeof(q));
    CHECK(NtUserGetImeInfoEx(q_raw + 1, 0));
    memcpy(&q, q_raw + 1, sizeof(q));
    CHECK(q.ImeInfo.dwPrivateDataSize == 128);

    memset(&q, 0, sizeof(q));
    const WCHAR fname_lo[] = L"guestime.IME";
    memcpy(q.wszImeFile, fname_lo, sizeof(fname_lo));
    memcpy(q_raw + 1, &q, sizeof(q));
    CHECK(NtUserGetImeInfoEx(q_raw + 1, 3));
    memcpy(&q, q_raw + 1, sizeof(q));
    CHECK(q.hkl == rec.hkl);

    // 9. SetCursorContents replaces custom cursor in place and rejects stock cursor.
    HCURSOR stock_arrow = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    BYTE and_m[16], xor_m[16];
    memset(and_m, 0xFF, sizeof(and_m));
    memset(xor_m, 0x00, sizeof(xor_m));
    HCURSOR c1 = CreateCursor(NULL, 1, 2, 16, 8, and_m, xor_m);
    HCURSOR c2 = CreateCursor(NULL, 5, 6, 16, 8, and_m, xor_m);
    CHECK(c1 != NULL && c2 != NULL);
    ICONINFO ii, ii_after;
    CHECK(GetIconInfo(c2, &ii));
    CHECK(!NtUserSetCursorContents(stock_arrow, &ii)
          && GetLastError() == ERROR_INVALID_CURSOR_HANDLE);
    CHECK(NtUserSetCursorContents(c1, &ii));
    CHECK(GetIconInfo(c1, &ii_after));
    CHECK(ii_after.xHotspot == 5 && ii_after.yHotspot == 6);
    if (ii.hbmMask) DeleteObject(ii.hbmMask);
    if (ii.hbmColor) DeleteObject(ii.hbmColor);
    if (ii_after.hbmMask) DeleteObject(ii_after.hbmMask);
    if (ii_after.hbmColor) DeleteObject(ii_after.hbmColor);
    CHECK(DestroyCursor(c1) && DestroyCursor(c2));

    // 10. SoundSentry with 56-byte Win64 SOUNDSENTRYW + DisableProcessWindowsGhosting.
    SOUNDSENTRYW ss;
    memset(&ss, 0, sizeof(ss));
    ss.cbSize = sizeof(ss);
    ss.dwFlags = SSF_SOUNDSENTRYON_W;
    ss.iWindowsEffect = SSWF_DISPLAY_W;
    CHECK(!SystemParametersInfoW(SPI_SETSOUNDSENTRY_W, sizeof(ss), &ss, 0)
          && GetLastError() == ERROR_NOT_SUPPORTED);
    ss.iWindowsEffect = SSWF_TITLE_W;
    CHECK(SystemParametersInfoW(SPI_SETSOUNDSENTRY_W, sizeof(ss), &ss, 0));
    SOUNDSENTRYW got_ss;
    memset(&got_ss, 0, sizeof(got_ss));
    got_ss.cbSize = sizeof(got_ss);
    CHECK(SystemParametersInfoW(SPI_GETSOUNDSENTRY_W, sizeof(got_ss), &got_ss, 0));
    CHECK(got_ss.dwFlags == (SSF_SOUNDSENTRYON_W | SSF_AVAILABLE_W));
    CHECK(got_ss.iWindowsEffect == SSWF_TITLE_W);
    CHECK(NtUserSoundSentry());

    CHECK(NtUserRegisterGhostWindow(child, w1));
    CHECK(NtUserDisableProcessWindowsGhosting());
    CHECK(!NtUserRegisterGhostWindow(child, w1) && GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(DestroyWindow(child));
    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));

    puts("PASS wndops");
    return 0;
}
