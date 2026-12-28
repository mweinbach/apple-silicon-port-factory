// Dynamic Win64 guest test for verified SHCore 10.0.26100 scaling, current-window,
// and window-monitor listener ordinals (#228, #240, #245-#246, #249-#255).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef WM_DPICHANGED
#define WM_DPICHANGED 0x02E0u
#endif
#ifndef SW_SHOWNA
#define SW_SHOWNA 8
#endif
#ifndef SW_HIDE
#define SW_HIDE 0
#endif

#define HR_OK                    ((HRESULT)0x00000000L)
#define HR_NOINTERFACE           ((HRESULT)0x80004002L)
#define HR_POINTER               ((HRESULT)0x80004003L)
#define HR_INVALIDARG            ((HRESULT)0x80070057L)
#define HR_ELEMENTNOTFOUND       ((HRESULT)0x8002802BL)
#define SCF_SCALE_BIT            ((WPARAM)1u)

typedef HRESULT (WINAPI *SetDesignModeScaleFactorFn)(int, UINT);
typedef HRESULT (WINAPI *RegisterScaleChangeSinkForWindowFn)(HWND, void *, DWORD *);
typedef HRESULT (WINAPI *RegisterScaleChangeNotificationsForWindowFn)(HWND, HWND, UINT, DWORD *);
typedef HRESULT (WINAPI *RevokeScaleChangeNotificationsForWindowFn)(HWND, DWORD);
typedef HRESULT (WINAPI *UpdateScalingInfoCacheFn)(void);
typedef HRESULT (WINAPI *RegisterCurrentWindowChangeListenerFn)(void *, ULONGLONG *);
typedef HRESULT (WINAPI *RegisterWindowMonitorChangeListenerFn)(HWND, void *, ULONGLONG *);
typedef HRESULT (WINAPI *UnregisterCurrentWindowChangeListenerFn)(ULONGLONG);
typedef HRESULT (WINAPI *UnregisterWindowMonitorChangeListenerFn)(HWND, ULONGLONG);
typedef HRESULT (WINAPI *AddCurrentWindowCandidateFn)(HWND);
typedef HRESULT (WINAPI *GetCurrentWindowFn)(HWND *);
typedef HRESULT (WINAPI *GetScaleFactorForWindowFn)(HWND, UINT *);

typedef ATOM    (WINAPI *RegisterClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregisterClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWindowExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWindowFn)(HWND);
typedef LRESULT (WINAPI *DefWindowProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *MoveWindowFn)(HWND, int, int, int, int, BOOL);
typedef BOOL    (WINAPI *ShowWindowFn)(HWND, int);
typedef BOOL    (WINAPI *SetPropWFn)(HWND, LPCWSTR, HANDLE);
typedef HANDLE  (WINAPI *RemovePropWFn)(HWND, LPCWSTR);
typedef BOOL    (WINAPI *PeekMessageWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *SendMessageWFn)(HWND, UINT, WPARAM, LPARAM);

static DefWindowProcWFn g_def_wnd_proc = NULL;

static LRESULT CALLBACK scale54_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

// --- Mock IScaleChangeSink (QI, AddRef, Release, ScaleChanged(UINT)) ---

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *ScaleChanged)(void *, UINT);
} ScaleSinkVtbl;

typedef struct {
    const ScaleSinkVtbl *vtbl;
    LONG refs;
    UINT calls;
    UINT last_scale;
} MockScaleSink;

static HRESULT WINAPI sink_qi(void *self, const void *iid, void **out) {
    (void)self;
    (void)iid;
    if (out) *out = NULL;
    return HR_NOINTERFACE;
}

static ULONG WINAPI sink_addref(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedIncrement(&s->refs);
}

static ULONG WINAPI sink_release(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedDecrement(&s->refs);
}

static HRESULT WINAPI sink_changed(void *self, UINT scale) {
    MockScaleSink *s = (MockScaleSink *)self;
    s->last_scale = scale;
    s->calls++;
    return HR_OK;
}

static const ScaleSinkVtbl g_sink_vtbl = {
    sink_qi, sink_addref, sink_release, sink_changed
};

static const ScaleSinkVtbl g_bad_sink_vtbl = {
    sink_qi, sink_addref, sink_release, NULL
};

// --- Mock ICurrentWindowChangeListener (QI, AddRef, Release, CurrentWindowChanged()) ---

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CurrentWindowChanged)(void *);
} CurListenerVtbl;

typedef struct {
    const CurListenerVtbl *vtbl;
    LONG refs;
    UINT calls;
} MockCurListener;

static ULONG WINAPI cur_addref(void *self) {
    MockCurListener *l = (MockCurListener *)self;
    return (ULONG)InterlockedIncrement(&l->refs);
}

static ULONG WINAPI cur_release(void *self) {
    MockCurListener *l = (MockCurListener *)self;
    return (ULONG)InterlockedDecrement(&l->refs);
}

static HRESULT WINAPI cur_changed(void *self) {
    MockCurListener *l = (MockCurListener *)self;
    l->calls++;
    return HR_OK;
}

static const CurListenerVtbl g_cur_vtbl = {
    sink_qi, cur_addref, cur_release, cur_changed
};

// --- Mock IWindowMonitorChangeListener (QI, AddRef, Release, WindowMoved, WindowDestroyed, WindowDpiChanged) ---

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *WindowMoved)(void *);
    HRESULT (WINAPI *WindowDestroyed)(void *);
    HRESULT (WINAPI *WindowDpiChanged)(void *);
} MonListenerVtbl;

typedef struct {
    const MonListenerVtbl *vtbl;
    LONG refs;
    UINT moved;
    UINT destroyed;
    UINT dpi_changed;
} MockMonListener;

static ULONG WINAPI mon_addref(void *self) {
    MockMonListener *l = (MockMonListener *)self;
    return (ULONG)InterlockedIncrement(&l->refs);
}

static ULONG WINAPI mon_release(void *self) {
    MockMonListener *l = (MockMonListener *)self;
    return (ULONG)InterlockedDecrement(&l->refs);
}

static HRESULT WINAPI mon_moved(void *self) {
    MockMonListener *l = (MockMonListener *)self;
    l->moved++;
    return HR_OK;
}

static HRESULT WINAPI mon_destroyed(void *self) {
    MockMonListener *l = (MockMonListener *)self;
    l->destroyed++;
    return HR_OK;
}

static HRESULT WINAPI mon_dpi(void *self) {
    MockMonListener *l = (MockMonListener *)self;
    l->dpi_changed++;
    return HR_OK;
}

static const MonListenerVtbl g_mon_vtbl = {
    sink_qi, mon_addref, mon_release, mon_moved, mon_destroyed, mon_dpi
};

int main(void) {
    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(shcore != NULL && user32 != NULL);

    // All 11 targets are ordinal-only (-noname) in shcore.dll.
    CHECK(!GetProcAddress(shcore, "SetDesignModeScaleFactor"));
    CHECK(!GetProcAddress(shcore, "RegisterScaleChangeSinkForWindow"));
    CHECK(!GetProcAddress(shcore, "RegisterScaleChangeNotificationsForWindow"));
    CHECK(!GetProcAddress(shcore, "RevokeScaleChangeNotificationsForWindow"));
    CHECK(!GetProcAddress(shcore, "UpdateScalingInfoCache"));
    CHECK(!GetProcAddress(shcore, "RegisterCurrentWindowChangeListener"));
    CHECK(!GetProcAddress(shcore, "RegisterWindowMonitorChangeListener"));
    CHECK(!GetProcAddress(shcore, "UnregisterCurrentWindowChangeListener"));
    CHECK(!GetProcAddress(shcore, "UnregisterWindowMonitorChangeListener"));
    CHECK(!GetProcAddress(shcore, "AddCurrentWindowCandidate"));
    CHECK(!GetProcAddress(shcore, "GetCurrentWindow"));

    BIND_ORD(shcore, 228, SetDesignModeScaleFactor, SetDesignModeScaleFactorFn);
    BIND_ORD(shcore, 240, RegisterScaleChangeSinkForWindow, RegisterScaleChangeSinkForWindowFn);
    BIND_ORD(shcore, 244, GetScaleFactorForWindow, GetScaleFactorForWindowFn);
    BIND_ORD(shcore, 245, RegisterScaleChangeNotificationsForWindow, RegisterScaleChangeNotificationsForWindowFn);
    BIND_ORD(shcore, 246, RevokeScaleChangeNotificationsForWindow, RevokeScaleChangeNotificationsForWindowFn);
    BIND_ORD(shcore, 249, UpdateScalingInfoCache, UpdateScalingInfoCacheFn);
    BIND_ORD(shcore, 250, RegisterCurrentWindowChangeListener, RegisterCurrentWindowChangeListenerFn);
    BIND_ORD(shcore, 251, RegisterWindowMonitorChangeListener, RegisterWindowMonitorChangeListenerFn);
    BIND_ORD(shcore, 252, UnregisterCurrentWindowChangeListener, UnregisterCurrentWindowChangeListenerFn);
    BIND_ORD(shcore, 253, UnregisterWindowMonitorChangeListener, UnregisterWindowMonitorChangeListenerFn);
    BIND_ORD(shcore, 254, AddCurrentWindowCandidate, AddCurrentWindowCandidateFn);
    BIND_ORD(shcore, 255, GetCurrentWindow, GetCurrentWindowFn);

    BIND(user32, RegisterClassExW, RegisterClassExWFn);
    BIND(user32, UnregisterClassW, UnregisterClassWFn);
    BIND(user32, CreateWindowExW, CreateWindowExWFn);
    BIND(user32, DestroyWindow, DestroyWindowFn);
    BIND(user32, DefWindowProcW, DefWindowProcWFn);
    BIND(user32, MoveWindow, MoveWindowFn);
    BIND(user32, ShowWindow, ShowWindowFn);
    BIND(user32, SetPropW, SetPropWFn);
    BIND(user32, RemovePropW, RemovePropWFn);
    BIND(user32, PeekMessageW, PeekMessageWFn);
    BIND(user32, SendMessageW, SendMessageWFn);
    g_def_wnd_proc = p_DefWindowProcW;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = scale54_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroScale54TestCls";
    CHECK(p_RegisterClassExW(&wc) != 0);

    HWND w1 = p_CreateWindowExW(0, wc.lpszClassName, L"W1", WS_POPUP, 10, 10, 100, 80, NULL, NULL, hinst, NULL);
    HWND w2 = p_CreateWindowExW(0, wc.lpszClassName, L"W2", WS_POPUP, 20, 20, 100, 80, NULL, NULL, hinst, NULL);
    HWND w3 = p_CreateWindowExW(0, wc.lpszClassName, L"W3", WS_POPUP, 30, 30, 100, 80, NULL, NULL, hinst, NULL);
    HWND uncached = p_CreateWindowExW(0, wc.lpszClassName, L"U", WS_POPUP, 40, 40, 60, 60, NULL, NULL, hinst, NULL);
    CHECK(w1 && w2 && w3 && uncached);

    // -----------------------------------------------------------------------
    // 1. Scaling sinks (#240), notifications (#245), cache update (#249),
    //    design mode (#228), and revoke (#246).
    // -----------------------------------------------------------------------
    MockScaleSink sink1 = { &g_sink_vtbl, 1, 0, 0 };
    MockScaleSink sink_null = { &g_sink_vtbl, 1, 0, 0 };
    MockScaleSink bad_sink = { &g_bad_sink_vtbl, 1, 0, 0 };

    unsigned char c32_raw[6];
    memset(c32_raw, 0x5a, sizeof(c32_raw));
    DWORD *c32_unaligned = (DWORD *)(c32_raw + 1);

    CHECK(RegisterScaleChangeSinkForWindow(w1, &sink1, NULL) == HR_POINTER);
    CHECK(RegisterScaleChangeSinkForWindow(w1, NULL, c32_unaligned) == HR_POINTER);
    CHECK(RegisterScaleChangeSinkForWindow(w1, &bad_sink, c32_unaligned) == HR_POINTER);
    CHECK(RegisterScaleChangeSinkForWindow((HWND)(uintptr_t)0x123456, &sink1, c32_unaligned) == HR_INVALIDARG);
    CHECK(RegisterScaleChangeNotificationsForWindow(w1, NULL, WM_APP + 21, c32_unaligned) == HR_INVALIDARG);
    CHECK(RegisterScaleChangeNotificationsForWindow(w1, w1, WM_APP + 21, NULL) == HR_POINTER);
    CHECK(c32_raw[0] == 0x5a && c32_raw[5] == 0x5a);
    CHECK(sink1.refs == 1 && bad_sink.refs == 1);

    UINT base_scale = 0;
    CHECK(GetScaleFactorForWindow(w1, &base_scale) == HR_OK && base_scale > 0);

    CHECK(RegisterScaleChangeSinkForWindow(w1, &sink1, c32_unaligned) == HR_OK);
    DWORD sink_cookie = 0;
    memcpy(&sink_cookie, c32_raw + 1, sizeof(DWORD));
    CHECK(sink_cookie != 0 && sink1.refs == 2);
    CHECK(c32_raw[0] == 0x5a && c32_raw[5] == 0x5a);

    const UINT NOTIFY_MSG = WM_APP + 21;
    DWORD msg_cookie = 0;
    CHECK(RegisterScaleChangeNotificationsForWindow(w1, w1, NOTIFY_MSG, &msg_cookie) == HR_OK);
    CHECK(msg_cookie != 0 && msg_cookie != sink_cookie);

    // #249 UpdateScalingInfoCache picks up WindowOverrideScaleFactor change.
    CHECK(p_SetPropW(w1, L"WindowOverrideScaleFactor", (HANDLE)(uintptr_t)150));
    UINT expected_150 = base_scale * 150u / 100u;
    CHECK(UpdateScalingInfoCache() == HR_OK);
    CHECK(sink1.calls == 1 && sink1.last_scale == expected_150);
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    CHECK(p_PeekMessageW(&msg, w1, NOTIFY_MSG, NOTIFY_MSG, PM_REMOVE));
    CHECK((msg.wParam & SCF_SCALE_BIT) != 0 && msg.lParam == 0);

    // Repeating #249 without change does not re-notify.
    CHECK(UpdateScalingInfoCache() == HR_OK);
    CHECK(sink1.calls == 1);
    CHECK(!p_PeekMessageW(&msg, w1, NOTIFY_MSG, NOTIFY_MSG, PM_REMOVE));
    p_RemovePropW(w1, L"WindowOverrideScaleFactor");

    // NULL target window registers on default device scaling info.
    DWORD null_cookie = 0;
    CHECK(RegisterScaleChangeSinkForWindow(NULL, &sink_null, &null_cookie) == HR_OK);
    CHECK(null_cookie != 0 && sink_null.refs == 2);

    // #228 SetDesignModeScaleFactor updates both w1 and NULL registrations.
    UINT design_a = 200u;
    if (design_a == expected_150 || design_a == base_scale) design_a = 225u;
    if (design_a == expected_150 || design_a == base_scale) design_a = 250u;
    UINT design_b = 175u;
    UINT design_c = 140u;
    CHECK(SetDesignModeScaleFactor(1, design_a) == HR_OK);
    CHECK(sink1.calls == 2 && sink1.last_scale == design_a);
    CHECK(sink_null.calls == 1 && sink_null.last_scale == design_a);
    CHECK(p_PeekMessageW(&msg, w1, NOTIFY_MSG, NOTIFY_MSG, PM_REMOVE));
    CHECK((msg.wParam & SCF_SCALE_BIT) != 0);

    // Repeated #228 with same scale does not re-fire.
    CHECK(SetDesignModeScaleFactor(1, design_a) == HR_OK);
    CHECK(sink1.calls == 2 && sink_null.calls == 1);

    // #246 Revoke: uncached valid window -> S_OK; cached window bad cookie -> E_INVALIDARG.
    CHECK(RevokeScaleChangeNotificationsForWindow(uncached, 777) == HR_OK);
    CHECK(RevokeScaleChangeNotificationsForWindow(w1, 777) == HR_INVALIDARG);
    CHECK(RevokeScaleChangeNotificationsForWindow(w1, sink_cookie) == HR_OK);
    CHECK(sink1.refs == 1);
    CHECK(RevokeScaleChangeNotificationsForWindow(w1, sink_cookie) == HR_INVALIDARG);

    CHECK(SetDesignModeScaleFactor(1, design_b) == HR_OK);
    CHECK(sink1.calls == 2); // revoked
    CHECK(sink_null.calls == 2 && sink_null.last_scale == design_b);
    CHECK(p_PeekMessageW(&msg, w1, NOTIFY_MSG, NOTIFY_MSG, PM_REMOVE));

    CHECK(RevokeScaleChangeNotificationsForWindow(w1, msg_cookie) == HR_OK);
    CHECK(RevokeScaleChangeNotificationsForWindow(NULL, null_cookie) == HR_OK);
    CHECK(sink_null.refs == 1);
    CHECK(RevokeScaleChangeNotificationsForWindow(NULL, null_cookie) == HR_INVALIDARG);
    CHECK(SetDesignModeScaleFactor(1, design_c) == HR_OK);
    CHECK(sink_null.calls == 2);
    CHECK(!p_PeekMessageW(&msg, w1, NOTIFY_MSG, NOTIFY_MSG, PM_REMOVE));

    // -----------------------------------------------------------------------
    // 2. Current window tracker (#250, #252, #254, #255).
    // -----------------------------------------------------------------------
    unsigned char hwnd_raw[10];
    memset(hwnd_raw, 0xa5, sizeof(hwnd_raw));
    HWND *hwnd_unaligned = (HWND *)(hwnd_raw + 1);
    CHECK(GetCurrentWindow(NULL) == HR_POINTER);
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    HWND cur = (HWND)(uintptr_t)1;
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == NULL && hwnd_raw[0] == 0xa5 && hwnd_raw[9] == 0xa5);

    MockCurListener cur_l = { &g_cur_vtbl, 1, 0 };
    unsigned char c64_raw[10];
    memset(c64_raw, 0x6b, sizeof(c64_raw));
    ULONGLONG *c64_unaligned = (ULONGLONG *)(c64_raw + 1);

    CHECK(RegisterCurrentWindowChangeListener(NULL, c64_unaligned) == HR_POINTER);
    CHECK(RegisterCurrentWindowChangeListener(&cur_l, NULL) == HR_POINTER);
    CHECK(RegisterCurrentWindowChangeListener(&cur_l, c64_unaligned) == HR_OK);
    ULONGLONG cur_cookie = 0;
    memcpy(&cur_cookie, c64_raw + 1, sizeof(ULONGLONG));
    CHECK(cur_cookie != 0 && cur_l.refs == 2);
    CHECK(c64_raw[0] == 0x6b && c64_raw[9] == 0x6b);
    CHECK(RegisterCurrentWindowChangeListener(&cur_l, c64_unaligned) == HR_INVALIDARG);
    CHECK(cur_l.refs == 2);

    CHECK(AddCurrentWindowCandidate(NULL) == HR_INVALIDARG);
    CHECK(AddCurrentWindowCandidate(w1) == HR_OK);
    CHECK(cur_l.calls == 1);
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == w1);

    // Adding second hidden candidate keeps w1; showing w2 promotes w2.
    CHECK(AddCurrentWindowCandidate(w2) == HR_OK);
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == w1);

    p_ShowWindow(w2, SW_SHOWNA);
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == w2);
    UINT calls_after_show = cur_l.calls;
    CHECK(calls_after_show >= 2);

    // Moving current window fires CurrentWindowChanged.
    CHECK(p_MoveWindow(w2, 45, 55, 110, 90, FALSE));
    CHECK(cur_l.calls > calls_after_show);

    // Hiding w2 falls back to w1.
    p_ShowWindow(w2, SW_HIDE);
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == w1);

    // -----------------------------------------------------------------------
    // 3. Per-window monitor change listener (#251, #253).
    // -----------------------------------------------------------------------
    MockMonListener mon1 = { &g_mon_vtbl, 1, 0, 0, 0 };
    MockMonListener mon2 = { &g_mon_vtbl, 1, 0, 0, 0 };

    CHECK(RegisterWindowMonitorChangeListener(w3, NULL, c64_unaligned) == HR_POINTER);
    CHECK(RegisterWindowMonitorChangeListener(w3, &mon1, NULL) == HR_POINTER);
    CHECK(RegisterWindowMonitorChangeListener(NULL, &mon1, c64_unaligned) == HR_INVALIDARG);
    CHECK(RegisterWindowMonitorChangeListener(w3, &mon1, c64_unaligned) == HR_OK);
    ULONGLONG mon1_cookie = 0;
    memcpy(&mon1_cookie, c64_raw + 1, sizeof(ULONGLONG));
    CHECK(mon1_cookie != 0 && mon1.refs == 2);
    CHECK(c64_raw[0] == 0x6b && c64_raw[9] == 0x6b);
    CHECK(RegisterWindowMonitorChangeListener(w3, &mon1, c64_unaligned) == HR_INVALIDARG);
    CHECK(mon1.refs == 2);

    ULONGLONG mon2_cookie = 0;
    CHECK(RegisterWindowMonitorChangeListener(w3, &mon2, &mon2_cookie) == HR_OK);
    CHECK(mon2_cookie != 0 && mon2_cookie != mon1_cookie && mon2.refs == 2);

    CHECK(p_MoveWindow(w3, 60, 70, 120, 100, FALSE));
    CHECK(mon1.moved >= 1 && mon2.moved >= 1);

    RECT suggested = { 60, 70, 180, 170 };
    p_SendMessageW(w3, WM_DPICHANGED, MAKEWPARAM(144, 144), (LPARAM)&suggested);
    CHECK(mon1.dpi_changed == 1 && mon2.dpi_changed == 1);

    // Unregister mon1 (#253): releases ref, blocks duplicate unregister, rejects bad HWND.
    CHECK(UnregisterWindowMonitorChangeListener(NULL, mon1_cookie) == HR_INVALIDARG);
    CHECK(UnregisterWindowMonitorChangeListener(uncached, 0x1234ULL) == HR_ELEMENTNOTFOUND);
    CHECK(UnregisterWindowMonitorChangeListener(w3, mon1_cookie) == HR_OK);
    CHECK(mon1.refs == 1);
    CHECK(UnregisterWindowMonitorChangeListener(w3, mon1_cookie) == HR_ELEMENTNOTFOUND);

    // Destroy w3 notifies only mon2 (WindowDestroyed) and releases its ref.
    CHECK(p_DestroyWindow(w3));
    CHECK(mon1.destroyed == 0);
    CHECK(mon2.destroyed == 1 && mon2.refs == 1);
    CHECK(UnregisterWindowMonitorChangeListener(w3, mon2_cookie) == HR_INVALIDARG);

    // Destroy remaining windows and unregister current-window listener (#252).
    CHECK(p_DestroyWindow(w1));
    CHECK(p_DestroyWindow(w2));
    CHECK(p_DestroyWindow(uncached));
    CHECK(GetCurrentWindow(hwnd_unaligned) == HR_OK);
    memcpy(&cur, hwnd_raw + 1, sizeof(HWND));
    CHECK(cur == NULL);

    CHECK(UnregisterCurrentWindowChangeListener(cur_cookie) == HR_OK);
    CHECK(cur_l.refs == 1);
    CHECK(UnregisterCurrentWindowChangeListener(cur_cookie) == HR_ELEMENTNOTFOUND);

    CHECK(p_UnregisterClassW(wc.lpszClassName, hinst));
    puts("PASS zero_scale54");
    return 0;
}
