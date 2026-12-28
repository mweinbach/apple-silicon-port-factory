// Dynamic Win64 guest regression for windows.storage.dll #1001/#1002
// SCNSystemInitialize / SCNInitializeDesktop (scn389.rs):
// Verified against retail Win11 24H2 x64 windows.storage.dll (10.0.26100.863,
// #1001 RVA 0x376b20 -> #1002 RVA 0x372920 -> _SCNGetWindow 0x14e04c ->
// SCNInitialize 0x374148 -> CChangeNotify::InitializeThread 0x322a24 ->
// CChangeNotify::s_WndProc 0x14eb40) and shell32.dll (DoAutorunPrompt 0x2b5f30 ->
// CMountPoint::AppAllowsAutoRun 0x40c270 -> CAutoPlayParams::PromptUser 0x185010).
//
// Exercises:
// - #1001 SCNSystemInitialize & #1002 SCNInitializeDesktop creating the real
//   "ChangeNotify" worker thread, real "WorkerW" window via SHCreateWorkerWindowW,
//   SetShellChangeNotifyWindow on the owning thread, Global_WindowsStorage_hwndSCN,
//   and exact 5 UIPI filters (0x401, 0x402, 0x403, 0x406, WM_NULL).
// - Idempotency and global HWND recovery when Global_WindowsStorage_hwndSCN is stale.
// - Real downstream #1003 SHChangeNotifyAutoplayDrive -> 0x408 processing
//   (QueryCancelAutoPlay allow + ShellUI IAutoPlayUI CoCreateInstance on worker thread,
//   QueryCancelAutoPlay cancel suppressing ShellUI, invalid drive ignored).
// - Real downstream CChangeNotify wire protocol (0x401 CHANGEREGISTER, malformed 0x401
//   rejection, 0x403 CHANGEEVENT -> SHChangeNotification_Lock delivery, 0x402 deregister,
//   and 0x409 deregister-with-0x40B ack).
// - Teardown via WM_CLOSE and PostThreadMessageW(WM_QUIT), worker thread exit, #1003 E_FAIL
//   when torn down, clean reinit with distinct HWND, and foreign-owner protection without
//   deadlocks or stale HWND/global overwrites.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define WM_SCN_REGISTER          0x0401u
#define WM_SCN_DEREGISTER        0x0402u
#define WM_SCN_NOTIFY            0x0403u
#define WM_SCN_SUSPEND_RESUME    0x0406u
#define WM_SCN_AUTOPLAY_DRIVE    0x0408u
#define WM_SCN_DEREGISTER_ACKREQ 0x0409u
#define WM_SCN_DEREGISTER_ACK    0x040Bu
#define WM_SUB_NOTIFY            0x8010u

#define CHANGEREGISTER_SIG       0xDEAFDEAFu
#define CHANGEEVENT_SIG          0xFADEFADEu
#define SCN_HEADER_SIZE          0x30u

#define MSGFLT_ALLOW_VAL         1u
#define MSGFLTINFO_NONE_VAL      0u
#define MSGFLTINFO_ALREADY_VAL   1u

#define CLSCTX_INPROC_VAL        1u
#define REGCLS_MULTIPLEUSE_VAL   1u
#define SHCNRF_SHELLLEVEL_VAL    0x0002
#define SHCNRF_NEWDELIVERY_VAL   0x8000
#define SHCNE_ASSOCCHANGED_VAL   0x08000000L

#ifndef THREAD_QUERY_LIMITED_INFORMATION
#define THREAD_QUERY_LIMITED_INFORMATION 0x0800u
#endif

typedef struct {
    DWORD cbSize;
    DWORD ExtStatus;
} scn_cfs_t;

typedef BOOL (WINAPI *pfn_scn_init)(void);
typedef HRESULT (WINAPI *pfn_autoplay_drive)(LPCWSTR pszPath);
typedef uintptr_t *(WINAPI *pfn_global_hwnd_scn)(void);

typedef HWND (WINAPI *pfn_get_scn_window)(void);
typedef BOOL (WINAPI *pfn_set_scn_window)(HWND hwnd);
typedef BOOL (WINAPI *pfn_change_msg_filter_ex)(HWND hwnd, UINT msg, DWORD action, scn_cfs_t *cfs);

typedef HRESULT (WINAPI *pfn_get_thread_desc)(HANDLE hThread, PWSTR *ppszThreadDescription);

typedef HANDLE (WINAPI *pfn_sh_alloc_shared)(const void *pvData, DWORD dwSize, DWORD dwProcessId);
typedef BOOL (WINAPI *pfn_sh_free_shared)(HANDLE hData, DWORD dwProcessId);

typedef HANDLE (WINAPI *pfn_shcn_lock)(HANDLE hChange, DWORD dwProcId, void ***pppidl, LONG *plEvent);
typedef BOOL (WINAPI *pfn_shcn_unlock)(HANDLE hLock);

typedef HRESULT (WINAPI *pfn_co_register_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_delete_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);
typedef LONG (WINAPI *pfn_reg_override)(HKEY, HKEY);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iautoplay_ui = {
    0x4D0BBC56u, 0x877Fu, 0x463Au, {0x82, 0x52, 0x88, 0x53, 0xF8, 0x13, 0x47, 0x0F}};
static const GUID k_clsid_test_shellui = {
    0xC7426389u, 0x1002u, 0x4389u, {0x9A, 0x3C, 0x55, 0xE3, 0x50, 0x37, 0x29, 0x20}};
static const WCHAR k_clsid_test_shellui_str[] =
    L"{c7426389-1002-4389-9a3c-55e350372920}";
static const WCHAR k_autoplay_shellui_subkey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\AutoplayExtensions\\ShellUI";

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static void put_u32_le(BYTE *buf, size_t off, uint32_t v) {
    buf[off + 0] = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

// ---------------------------------------------------------------------------
// Foreground window probe for QueryCancelAutoPlay
// ---------------------------------------------------------------------------

static UINT g_cancel_msg = 0;
static volatile LONG g_cancel_reply = 0;
static volatile LONG g_cancel_count = 0;
static volatile LONG g_cancel_last_drive = -1;
static HANDLE g_cancel_event = NULL;
static pfn_shcn_lock p_shcn_lock;
static pfn_shcn_unlock p_shcn_unlock;
static LONG delivery;

static LRESULT CALLBACK fg_probe_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SUB_NOTIFY) {
        void **pidls = NULL;
        LONG event = 0;
        HANDLE h = p_shcn_lock((HANDLE)wp, (DWORD)lp, &pidls, &event);
        if (h && p_shcn_unlock(h)) delivery = event;
        return 0;
    }
    if (g_cancel_msg != 0 && msg == g_cancel_msg) {
        InterlockedExchange(&g_cancel_last_drive, (LONG)(intptr_t)wp);
        InterlockedIncrement(&g_cancel_count);
        if (g_cancel_event != NULL) {
            SetEvent(g_cancel_event);
        }
        return (LRESULT)g_cancel_reply;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

// ---------------------------------------------------------------------------
// Guest COM IClassFactory + IAutoPlayUI probe for AutoplayExtensions\ShellUI
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
} dummy_ui_t;

static volatile LONG g_ui_created = 0;
static volatile LONG g_ui_released = 0;
static volatile LONG g_ui_worker_tid = 0;
static HANDLE g_ui_event = NULL;

static HRESULT WINAPI dummy_ui_qi(void *self, const GUID *riid, void **ppv) {
    dummy_ui_t *u = (dummy_ui_t *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iautoplay_ui)) {
        InterlockedIncrement(&u->refs);
        *ppv = u;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI dummy_ui_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((dummy_ui_t *)self)->refs);
}

static ULONG WINAPI dummy_ui_release(void *self) {
    dummy_ui_t *u = (dummy_ui_t *)self;
    LONG r = InterlockedDecrement(&u->refs);
    if (r == 0) {
        InterlockedIncrement(&g_ui_released);
        if (g_ui_event != NULL) {
            SetEvent(g_ui_event);
        }
    }
    return (ULONG)r;
}

static void *g_dummy_ui_vtbl[3] = {
    (void *)dummy_ui_qi,
    (void *)dummy_ui_addref,
    (void *)dummy_ui_release,
};

static dummy_ui_t g_dummy_ui = { g_dummy_ui_vtbl, 0 };

typedef struct {
    void **vtbl;
    LONG refs;
} shellui_factory_t;

static HRESULT WINAPI factory_qi(void *self, const GUID *riid, void **ppv) {
    shellui_factory_t *f = (shellui_factory_t *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&f->refs);
        *ppv = f;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI factory_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((shellui_factory_t *)self)->refs);
}

static ULONG WINAPI factory_release(void *self) {
    return (ULONG)InterlockedDecrement(&((shellui_factory_t *)self)->refs);
}

static HRESULT WINAPI factory_create_instance(
    void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (outer != NULL || riid == NULL) return E_NOINTERFACE;
    if (!guid_eq(riid, &k_iid_iautoplay_ui) && !guid_eq(riid, &k_iid_iunknown)) {
        return E_NOINTERFACE;
    }
    InterlockedExchange(&g_ui_worker_tid, (LONG)GetCurrentThreadId());
    InterlockedIncrement(&g_ui_created);
    InterlockedExchange(&g_dummy_ui.refs, 1);
    *ppv = &g_dummy_ui;
    return S_OK;
}

static HRESULT WINAPI factory_lock_server(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}

static void *g_factory_vtbl[5] = {
    (void *)factory_qi,
    (void *)factory_addref,
    (void *)factory_release,
    (void *)factory_create_instance,
    (void *)factory_lock_server,
};

static shellui_factory_t g_factory = { g_factory_vtbl, 1 };

static BOOL wait_event_pumping(HANDLE ev, DWORD timeout_ms) {
    DWORD start = GetTickCount();
    for (;;) {
        MSG msg;
        while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if (WaitForSingleObject(ev, 0) == WAIT_OBJECT_0) {
            return TRUE;
        }
        DWORD elapsed = GetTickCount() - start;
        if (elapsed >= timeout_ms) {
            return FALSE;
        }
        DWORD rem = timeout_ms - elapsed;
        if (rem > 25u) rem = 25u;
        MsgWaitForMultipleObjects(1u, &ev, FALSE, rem, QS_ALLINPUT);
    }
}

// ---------------------------------------------------------------------------
// Secondary thread owning a foreign ShellChangeNotifyWindow
// ---------------------------------------------------------------------------

typedef struct {
    pfn_set_scn_window set_scn;
    HANDLE ready_ev;
    HANDLE stop_ev;
    HWND hwnd;
    BOOL set_ok;
} foreign_owner_ctx_t;

static DWORD WINAPI foreign_owner_thread(LPVOID param) {
    foreign_owner_ctx_t *ctx = (foreign_owner_ctx_t *)param;
    HWND w = CreateWindowExW(
        0, L"STATIC", L"ZeroScn389Foreign", 0, 0, 0, 1, 1, NULL, NULL, NULL, NULL);
    ctx->hwnd = w;
    ctx->set_ok = (w != NULL) && ctx->set_scn(w);
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->stop_ev, 5000u);
    if (w != NULL) {
        DestroyWindow(w);
    }
    return 0;
}

static void build_change_register(
    BYTE out[SCN_HEADER_SIZE],
    HWND hwnd,
    UINT u_msg,
    DWORD ul_id,
    LONG events,
    LONG sources) {
    memset(out, 0, SCN_HEADER_SIZE);
    put_u32_le(out, 0x00, CHANGEREGISTER_SIG);
    put_u32_le(out, 0x04, SCN_HEADER_SIZE);
    put_u32_le(out, 0x08, SCN_HEADER_SIZE);
    put_u32_le(out, 0x0C, (uint32_t)(int32_t)(intptr_t)hwnd);
    put_u32_le(out, 0x10, (uint32_t)u_msg);
    put_u32_le(out, 0x14, (uint32_t)ul_id);
    put_u32_le(out, 0x18, (uint32_t)sources);
    put_u32_le(out, 0x1C, (uint32_t)events);
    put_u32_le(out, 0x20, 1u);
    put_u32_le(out, 0x24, 0u);
    put_u32_le(out, 0x28, GetCurrentProcessId());
    put_u32_le(out, 0x2c, GetCurrentThreadId());
}

static void build_change_event(BYTE out[SCN_HEADER_SIZE], LONG l_event, DWORD u_flags) {
    memset(out, 0, SCN_HEADER_SIZE);
    put_u32_le(out, 0x00, CHANGEEVENT_SIG);
    put_u32_le(out, 0x04, SCN_HEADER_SIZE);
    put_u32_le(out, 0x08, SCN_HEADER_SIZE);
    put_u32_le(out, 0x0C, (uint32_t)l_event);
    put_u32_le(out, 0x10, (uint32_t)u_flags);
    put_u32_le(out, 0x24, GetCurrentProcessId());
    put_u32_le(out, 0x28, GetCurrentThreadId());
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE k32 = LoadLibraryW(L"kernel32.dll");
    HMODULE shlw = LoadLibraryW(L"shlwapi.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && u32 && k32 && shlw && sh32 && ole && adv);

    pfn_scn_init p_scn_sys = (pfn_scn_init)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)1001u);
    pfn_scn_init p_scn_desk = (pfn_scn_init)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)1002u);
    pfn_autoplay_drive p_autoplay =
        (pfn_autoplay_drive)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)1003u);
    pfn_global_hwnd_scn p_hwnd_scn =
        (pfn_global_hwnd_scn)(void *)GetProcAddress(ws, "Global_WindowsStorage_hwndSCN");
    CHECK(p_scn_sys && p_scn_desk && p_autoplay && p_hwnd_scn);

    pfn_get_scn_window p_get_scn =
        (pfn_get_scn_window)(void *)GetProcAddress(u32, "GetShellChangeNotifyWindow");
    pfn_set_scn_window p_set_scn =
        (pfn_set_scn_window)(void *)GetProcAddress(u32, "SetShellChangeNotifyWindow");
    pfn_change_msg_filter_ex p_filter_ex =
        (pfn_change_msg_filter_ex)(void *)GetProcAddress(u32, "ChangeWindowMessageFilterEx");
    CHECK(p_get_scn && p_set_scn && p_filter_ex);

    pfn_get_thread_desc p_get_thr_desc =
        (pfn_get_thread_desc)(void *)GetProcAddress(k32, "GetThreadDescription");
    CHECK(p_get_thr_desc);

    pfn_sh_alloc_shared p_sh_alloc =
        (pfn_sh_alloc_shared)(void *)GetProcAddress(shlw, "SHAllocShared");
    pfn_sh_free_shared p_sh_free =
        (pfn_sh_free_shared)(void *)GetProcAddress(shlw, "SHFreeShared");
    CHECK(p_sh_alloc && p_sh_free);

    p_shcn_lock =
        (pfn_shcn_lock)(void *)GetProcAddress(sh32, "SHChangeNotification_Lock");
    p_shcn_unlock =
        (pfn_shcn_unlock)(void *)GetProcAddress(sh32, "SHChangeNotification_Unlock");
    CHECK(p_shcn_lock && p_shcn_unlock);

    pfn_co_register_class p_co_reg =
        (pfn_co_register_class)(void *)GetProcAddress(ole, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_revoke =
        (pfn_co_revoke_class)(void *)GetProcAddress(ole, "CoRevokeClassObject");
    CHECK(p_co_reg && p_co_revoke);

    pfn_reg_create_w p_reg_create =
        (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    pfn_reg_set_w p_reg_set =
        (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_delete_tree_w p_reg_del_tree =
        (pfn_reg_delete_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    pfn_reg_close p_reg_close =
        (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    pfn_reg_override p_reg_override =
        (pfn_reg_override)(void *)GetProcAddress(adv, "RegOverridePredefKey");
    CHECK(p_reg_create && p_reg_set && p_reg_del_tree && p_reg_close && p_reg_override);

    uintptr_t *hwnd_slot = p_hwnd_scn();
    CHECK(hwnd_slot != NULL);
    CHECK(p_get_scn() == NULL);
    CHECK(*hwnd_slot == 0u);
    CHECK(p_autoplay(L"C:\\") == E_FAIL);

    // -----------------------------------------------------------------------
    // 1. #1001 SCNSystemInitialize: worker thread, WorkerW, global HWND, filters
    // -----------------------------------------------------------------------
    CHECK(p_scn_sys() == TRUE);
    HWND hwnd1 = p_get_scn();
    CHECK(hwnd1 != NULL);
    CHECK(*hwnd_slot == (uintptr_t)hwnd1);
    CHECK(IsWindow(hwnd1));
    CHECK(IsWindowUnicode(hwnd1));
    CHECK(GetWindowLongPtrW(hwnd1, 0) != 0);

    WCHAR cls_name[32];
    memset(cls_name, 0, sizeof(cls_name));
    CHECK(GetClassNameW(hwnd1, cls_name, 32) > 0);
    CHECK(wcscmp(cls_name, L"WorkerW") == 0);

    DWORD owner_pid = 0;
    DWORD tid1 = GetWindowThreadProcessId(hwnd1, &owner_pid);
    CHECK(owner_pid == GetCurrentProcessId());
    CHECK(tid1 != 0u && tid1 != GetCurrentThreadId());

    HANDLE h_worker1 = OpenThread(SYNCHRONIZE | THREAD_QUERY_LIMITED_INFORMATION, FALSE, tid1);
    CHECK(h_worker1 != NULL);
    PWSTR thr_desc = NULL;
    CHECK(p_get_thr_desc(h_worker1, &thr_desc) == S_OK && thr_desc != NULL);
    CHECK(wcscmp(thr_desc, L"ChangeNotify") == 0);
    LocalFree(thr_desc);

    // Verify exact 5 retail UIPI message filters are already allowed on hwnd1.
    const UINT expected_filters[5] = {
        WM_SCN_REGISTER, WM_SCN_DEREGISTER, WM_SCN_NOTIFY, WM_SCN_SUSPEND_RESUME, WM_NULL
    };
    for (int i = 0; i < 5; ++i) {
        scn_cfs_t cfs = { sizeof(scn_cfs_t), 0u };
        CHECK(p_filter_ex(hwnd1, expected_filters[i], MSGFLT_ALLOW_VAL, &cfs));
        CHECK(cfs.ExtStatus == MSGFLTINFO_ALREADY_VAL);
    }
    {
        scn_cfs_t cfs = { sizeof(scn_cfs_t), 0xFFFFFFFFu };
        CHECK(p_filter_ex(hwnd1, 0x0455u, MSGFLT_ALLOW_VAL, &cfs));
        CHECK(cfs.ExtStatus == MSGFLTINFO_NONE_VAL);
    }

    // -----------------------------------------------------------------------
    // 2. Idempotency & stale Global_WindowsStorage_hwndSCN recovery
    // -----------------------------------------------------------------------
    CHECK(p_scn_desk() == TRUE);
    CHECK(p_scn_sys() == TRUE);
    CHECK(p_get_scn() == hwnd1);
    CHECK(GetWindowThreadProcessId(hwnd1, NULL) == tid1);

    *hwnd_slot = (uintptr_t)0xDEADu;
    CHECK(p_scn_desk() == TRUE);
    CHECK(*hwnd_slot == (uintptr_t)hwnd1);
    CHECK(p_get_scn() == hwnd1);

    // -----------------------------------------------------------------------
    // 3. Downstream #1003 SHChangeNotifyAutoplayDrive -> 0x408 processing
    // -----------------------------------------------------------------------
    {
        WCHAR hive_path[128];
        swprintf(hive_path, 128, L"Software\\ZeroScn389\\%lu", (unsigned long)GetCurrentProcessId());
        HKEY h_override = NULL;
        CHECK(p_reg_create(
            HKEY_USERS, hive_path, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_override, NULL)
            == ERROR_SUCCESS);
        CHECK(p_reg_override(HKEY_LOCAL_MACHINE, h_override) == ERROR_SUCCESS);
        p_reg_close(h_override);

        HKEY h_ui = NULL;
        CHECK(p_reg_create(
            HKEY_LOCAL_MACHINE, k_autoplay_shellui_subkey, 0, NULL, 0,
            KEY_ALL_ACCESS, NULL, &h_ui, NULL) == ERROR_SUCCESS);
        CHECK(p_reg_set(
            h_ui, NULL, 0, REG_SZ, (const BYTE *)k_clsid_test_shellui_str,
            (DWORD)sizeof(k_clsid_test_shellui_str)) == ERROR_SUCCESS);
        p_reg_close(h_ui);

        DWORD reg_cookie = 0;
        CHECK(p_co_reg(
            &k_clsid_test_shellui, &g_factory, CLSCTX_INPROC_VAL,
            REGCLS_MULTIPLEUSE_VAL, &reg_cookie) == S_OK);

        WNDCLASSW wc;
        memset(&wc, 0, sizeof(wc));
        wc.lpfnWndProc = fg_probe_wndproc;
        wc.lpszClassName = L"ZeroScn389FgProbe";
        RegisterClassW(&wc);

        HWND fg = CreateWindowExW(
            0, L"ZeroScn389FgProbe", L"ZeroScn389FgProbe",
            WS_POPUP | WS_VISIBLE, 0, 0, 16, 16, NULL, NULL, NULL, NULL);
        CHECK(fg != NULL);
        ShowWindow(fg, SW_SHOW);
        CHECK(SetForegroundWindow(fg));

        g_cancel_msg = RegisterWindowMessageW(L"QueryCancelAutoPlay");
        CHECK(g_cancel_msg != 0u);
        g_cancel_event = CreateEventW(NULL, TRUE, FALSE, NULL);
        g_ui_event = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(g_cancel_event && g_ui_event);

        // 3a. Allowed autoplay on D:\media -> QueryCancelAutoPlay(3) + ShellUI on worker thread.
        InterlockedExchange(&g_cancel_reply, 0);
        InterlockedExchange(&g_cancel_count, 0);
        InterlockedExchange(&g_cancel_last_drive, -1);
        InterlockedExchange(&g_ui_created, 0);
        InterlockedExchange(&g_ui_released, 0);
        InterlockedExchange(&g_ui_worker_tid, 0);

        CHECK(p_autoplay(L"D:\\media") == S_OK);
        CHECK(wait_event_pumping(g_ui_event, 3000u));
        CHECK(g_cancel_count == 1 && g_cancel_last_drive == 3);
        CHECK(g_ui_created == 1 && g_ui_released == 1);
        CHECK((DWORD)g_ui_worker_tid == tid1);

        // 3b. Cancelled autoplay on E:\disc -> QueryCancelAutoPlay(4) returns 1, ShellUI skipped.
        ResetEvent(g_cancel_event);
        ResetEvent(g_ui_event);
        InterlockedExchange(&g_cancel_reply, 1);
        CHECK(p_autoplay(L"E:\\disc") == S_OK);
        CHECK(wait_event_pumping(g_cancel_event, 3000u));
        CHECK(g_cancel_count == 2 && g_cancel_last_drive == 4);
        SendMessageW(hwnd1, WM_NULL, 0, 0);
        CHECK(g_ui_created == 1);

        // 3c. Invalid / non-drive paths post drive -1 and do not prompt.
        CHECK(p_autoplay(NULL) == S_OK);
        CHECK(p_autoplay(L"relative\\file") == S_OK);
        SendMessageW(hwnd1, WM_SCN_AUTOPLAY_DRIVE, (WPARAM)(intptr_t)-1, 0);
        SendMessageW(hwnd1, WM_SCN_AUTOPLAY_DRIVE, (WPARAM)26u, 0);
        CHECK(g_cancel_count == 2);
        CHECK(g_ui_created == 1);

        CHECK(DestroyWindow(fg));
        CloseHandle(g_cancel_event);
        CloseHandle(g_ui_event);
        g_cancel_event = NULL;
        g_ui_event = NULL;
        CHECK(p_co_revoke(reg_cookie) == S_OK);
        CHECK(p_reg_override(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
        p_reg_del_tree(HKEY_USERS, hive_path);
    }

    // -----------------------------------------------------------------------
    // 4. Downstream CChangeNotify wire protocol: 0x401, 0x403, 0x402, 0x409
    // -----------------------------------------------------------------------
    {
        HWND sub = CreateWindowExW(
            0, L"ZeroScn389FgProbe", L"ZeroScn389Sub", 0, 0, 0, 1, 1, NULL, NULL, NULL, NULL);
        CHECK(sub != NULL);
        DWORD pid = GetCurrentProcessId();

        // The worker must never consume a different kind of section, accept
        // a foreign sender, or trust the guest-writable hidden length.
        HANDLE plain = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 52, NULL);
        CHECK(plain != NULL);
        CHECK(!SendMessageW(hwnd1, WM_SCN_NOTIFY, (WPARAM)plain, (LPARAM)pid));
        CHECK(CloseHandle(plain));
        HANDLE short_packet = p_sh_alloc(NULL, 4, pid);
        CHECK(short_packet != NULL);
        CHECK(!SendMessageW(hwnd1, WM_SCN_NOTIFY, (WPARAM)short_packet, (LPARAM)(pid + 1)));
        BYTE *view = MapViewOfFile(short_packet, FILE_MAP_WRITE, 0, 0, 0);
        CHECK(view != NULL);
        put_u32_le(view, 0, 0x100000);
        CHECK(UnmapViewOfFile(view));
        CHECK(!SendMessageW(hwnd1, WM_SCN_NOTIFY, (WPARAM)short_packet, (LPARAM)pid));
        CHECK(!p_sh_free(short_packet, pid));

        // Malformed CHANGEREGISTER signature rejected with 0.
        BYTE bad_reg[SCN_HEADER_SIZE];
        build_change_register(
            bad_reg, sub, WM_SUB_NOTIFY, 55u, SHCNE_ASSOCCHANGED_VAL,
            SHCNRF_SHELLLEVEL_VAL | SHCNRF_NEWDELIVERY_VAL);
        put_u32_le(bad_reg, 0x00, 0x12345678u);
        HANDLE h_bad = p_sh_alloc(bad_reg, SCN_HEADER_SIZE, pid);
        CHECK(h_bad != NULL);
        CHECK(SendMessageW(hwnd1, WM_SCN_REGISTER, (WPARAM)h_bad, (LPARAM)pid) == 0);
        CHECK(p_sh_free(h_bad, pid));

        // Valid CHANGEREGISTER (ulID=77) -> returns 77.
        BYTE reg_pkt[SCN_HEADER_SIZE];
        build_change_register(
            reg_pkt, sub, WM_SUB_NOTIFY, 77u, SHCNE_ASSOCCHANGED_VAL,
            SHCNRF_SHELLLEVEL_VAL | SHCNRF_NEWDELIVERY_VAL);
        HANDLE h_reg = p_sh_alloc(reg_pkt, SCN_HEADER_SIZE, pid);
        CHECK(h_reg != NULL);
        CHECK(SendMessageW(hwnd1, WM_SCN_REGISTER, (WPARAM)h_reg, (LPARAM)pid) == 77);
        CHECK(!SendMessageW(hwnd1, WM_SCN_REGISTER, (WPARAM)h_reg, (LPARAM)pid));
        CHECK(p_sh_free(h_reg, pid));

        // Valid CHANGEEVENT (SHCNE_ASSOCCHANGED) -> delivered to sub and handle freed by worker.
        BYTE ev_pkt[SCN_HEADER_SIZE];
        build_change_event(ev_pkt, SHCNE_ASSOCCHANGED_VAL, 0u);
        HANDLE h_ev = p_sh_alloc(ev_pkt, SCN_HEADER_SIZE, pid);
        CHECK(h_ev != NULL);
        CHECK(SendMessageW(hwnd1, WM_SCN_NOTIFY, (WPARAM)h_ev, (LPARAM)pid) == 1);

        MSG got;
        memset(&got, 0, sizeof(got));
        CHECK(delivery == SHCNE_ASSOCCHANGED_VAL);
        CHECK(!p_sh_free(h_ev, pid));
        delivery = 0;

        // Deregister ID 77 via 0x402: succeeds once, fails second time, blocks further delivery.
        CHECK(SendMessageW(hwnd1, WM_SCN_DEREGISTER, 77u, (LPARAM)pid) == 1);
        CHECK(SendMessageW(hwnd1, WM_SCN_DEREGISTER, 77u, (LPARAM)pid) == 0);

        HANDLE h_ev2 = p_sh_alloc(ev_pkt, SCN_HEADER_SIZE, pid);
        CHECK(h_ev2 != NULL);
        CHECK(SendMessageW(hwnd1, WM_SCN_NOTIFY, (WPARAM)h_ev2, (LPARAM)pid) == 1);
        CHECK(delivery == 0);

        // Register ID 88 and deregister via 0x409 -> client receives 0x40B ack with wParam=88.
        build_change_register(
            reg_pkt, sub, WM_SUB_NOTIFY, 88u, SHCNE_ASSOCCHANGED_VAL,
            SHCNRF_SHELLLEVEL_VAL | SHCNRF_NEWDELIVERY_VAL);
        HANDLE h_reg2 = p_sh_alloc(reg_pkt, SCN_HEADER_SIZE, pid);
        CHECK(h_reg2 != NULL);
        CHECK(SendMessageW(hwnd1, WM_SCN_REGISTER, (WPARAM)h_reg2, (LPARAM)pid) == 88);
        CHECK(p_sh_free(h_reg2, pid));
        CHECK(SendMessageW(hwnd1, WM_SCN_DEREGISTER_ACKREQ, 88u, (LPARAM)pid) == 1);
        CHECK(PeekMessageW(&got, sub, WM_SCN_DEREGISTER_ACK, WM_SCN_DEREGISTER_ACK, PM_REMOVE));
        CHECK(got.wParam == 88u);

        CHECK(DestroyWindow(sub));
        UnregisterClassW(L"ZeroScn389FgProbe", NULL);
    }

    // -----------------------------------------------------------------------
    // 5. Teardown via WM_CLOSE, reinit via #1002, and teardown via WM_QUIT
    // -----------------------------------------------------------------------
    SendMessageW(hwnd1, WM_CLOSE, 0, 0);
    CHECK(!IsWindow(hwnd1));
    CHECK(p_get_scn() == NULL);
    CHECK(*hwnd_slot == 0u);
    CHECK(WaitForSingleObject(h_worker1, 5000u) == WAIT_OBJECT_0);
    CloseHandle(h_worker1);
    CHECK(p_autoplay(L"C:\\") == E_FAIL);

    CHECK(p_scn_desk() == TRUE);
    HWND hwnd2 = p_get_scn();
    CHECK(hwnd2 != NULL && hwnd2 != hwnd1);
    CHECK(*hwnd_slot == (uintptr_t)hwnd2);
    CHECK(IsWindow(hwnd2));
    CHECK(p_autoplay(L"C:\\") == S_OK);

    DWORD tid2 = GetWindowThreadProcessId(hwnd2, NULL);
    CHECK(tid2 != 0u && tid2 != GetCurrentThreadId());
    HANDLE h_worker2 = OpenThread(SYNCHRONIZE | THREAD_QUERY_LIMITED_INFORMATION, FALSE, tid2);
    CHECK(h_worker2 != NULL);
    CHECK(PostThreadMessageW(tid2, WM_QUIT, 0, 0));
    CHECK(WaitForSingleObject(h_worker2, 5000u) == WAIT_OBJECT_0);
    CloseHandle(h_worker2);
    CHECK(!IsWindow(hwnd2));
    CHECK(p_get_scn() == NULL);
    CHECK(*hwnd_slot == 0u);

    // -----------------------------------------------------------------------
    // 6. Foreign owner protection: no stale overwrite, no leaked worker
    // -----------------------------------------------------------------------
    {
        foreign_owner_ctx_t ctx;
        memset(&ctx, 0, sizeof(ctx));
        ctx.set_scn = p_set_scn;
        ctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        ctx.stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ctx.ready_ev && ctx.stop_ev);

        HANDLE h_foreign = CreateThread(NULL, 0, foreign_owner_thread, &ctx, 0, NULL);
        CHECK(h_foreign != NULL);
        CHECK(WaitForSingleObject(ctx.ready_ev, 5000u) == WAIT_OBJECT_0);
        CHECK(ctx.set_ok && ctx.hwnd != NULL);
        CHECK(p_get_scn() == ctx.hwnd);
        CHECK(*hwnd_slot == (uintptr_t)ctx.hwnd);

        // Non-owning thread calling #1002 fails with ERROR_ACCESS_DENIED and preserves slots.
        SetLastError(0u);
        CHECK(p_scn_desk() == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(p_get_scn() == ctx.hwnd);
        CHECK(*hwnd_slot == (uintptr_t)ctx.hwnd);

        // Clearing global slot while foreign desktop slot is live still fails cleanly.
        *hwnd_slot = 0u;
        SetLastError(0u);
        CHECK(p_scn_sys() == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(p_get_scn() == ctx.hwnd);
        CHECK(*hwnd_slot == 0u);

        SetEvent(ctx.stop_ev);
        CHECK(WaitForSingleObject(h_foreign, 5000u) == WAIT_OBJECT_0);
        CloseHandle(h_foreign);
        CloseHandle(ctx.ready_ev);
        CloseHandle(ctx.stop_ev);
        CHECK(p_get_scn() == NULL);

        // After foreign teardown, reinit succeeds and tears down cleanly.
        CHECK(p_scn_sys() == TRUE);
        HWND hwnd3 = p_get_scn();
        CHECK(hwnd3 != NULL && hwnd3 != hwnd2 && *hwnd_slot == (uintptr_t)hwnd3);
        DWORD tid3 = GetWindowThreadProcessId(hwnd3, NULL);
        HANDLE h_worker3 = OpenThread(SYNCHRONIZE, FALSE, tid3);
        CHECK(h_worker3 != NULL);
        SendMessageW(hwnd3, WM_CLOSE, 0, 0);
        CHECK(WaitForSingleObject(h_worker3, 5000u) == WAIT_OBJECT_0);
        CloseHandle(h_worker3);
        CHECK(p_get_scn() == NULL && *hwnd_slot == 0u);
    }

    FreeLibrary(adv);
    FreeLibrary(ole);
    FreeLibrary(sh32);
    FreeLibrary(shlw);
    FreeLibrary(k32);
    FreeLibrary(u32);
    FreeLibrary(ws);

    puts("PASS zero_scn389");
    return 0;
}
