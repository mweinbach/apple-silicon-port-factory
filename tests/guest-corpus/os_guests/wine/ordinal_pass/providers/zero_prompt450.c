// Dynamic Win64 guest test for verified Windows 7 x64 wer.dll export #60
// (WerpPromtUser, RVA 0x33a98 -> werui.dll!WerUIPromptUser, RVA 0x16650).
//
// Verified AMD64 retail PE/PDB evidence:
// - Win7 RTM x64 wer.dll (MSDL 4A5BE0817c000, wer.pdb
//   73B967D92AC143868AFF9F21BDFA12A22):
//   - Export #60 WerpPromtUser (RVA 0x33a98) -> delay-load thunk to
//     werui.dll!WerUIPromptUser.
// - Win10 x64 werui.dll (MSDL 5CCBDF7474000, WerUi.pdb
//   05E0BD73F02F434CB1E5946AF2E4B5EB1):
//   - Export #7 WerUIPromptUser (RVA 0x16650):
//     HRESULT WINAPI WerpPromtUser(HREPORT, HWND, WER_USER_PROMPT_INPUT *, BOOL *)
//   - WER_USER_PROMPT_INPUT is 0x28 bytes on Win64:
//     +0x00 LPCWSTR pwzMainInstruction
//     +0x08 LPCWSTR pwzContent
//     +0x10 LPCWSTR pwzAcceptButton (IDOK = 1)
//     +0x18 LPCWSTR pwzCancelButton (IDCANCEL = 2, default button)
//     +0x20 BOOL    bRequireElevation
//   - Rejects NULL hReport / pInput / pbUserResponse with E_INVALIDARG,
//     clears *pbUserResponse = FALSE, validates live report ownership &
//     WerpGetReportFlags mask 0x00180000 -> 0x800703EF (ERROR_CAN_NOT_COMPLETE),
//     rejects unsupported elevation with 0x80070032 (ERROR_NOT_SUPPORTED),
//     refuses headless auto-accept/synthetic cancel with 0x800705B3, and runs
//     a genuine modal dialog with real controls driven via WH_CALLWNDPROC.
//
// Strictly guest-local; restores all windows, hooks, reports, memory, and DLLs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name)                                        \
    type p##name = (type)(void *)GetProcAddress((lib), #name);      \
    CHECK(p##name != NULL)

#define HR_OK                                    ((HRESULT)0x00000000L)
#define HR_ACCESSDENIED                          ((HRESULT)0x80070005L)
#define HR_INVALID_DATA                          ((HRESULT)0x8007000DL)
#define HR_NOT_SUPPORTED                         ((HRESULT)0x80070032L)
#define HR_INVALIDARG                            ((HRESULT)0x80070057L)
#define HR_BUSY                                  ((HRESULT)0x800700AAL)
#define HR_NOACCESS                              ((HRESULT)0x800703E6L)
#define HR_CAN_NOT_COMPLETE                      ((HRESULT)0x800703EFL)
#define HR_INVALID_WINDOW_HANDLE                 ((HRESULT)0x80070578L)
#define HR_WINDOW_OF_OTHER_THREAD                ((HRESULT)0x80070580L)
#define HR_REQUIRES_INTERACTIVE_WINSTATION       ((HRESULT)0x800705B3L)

#define WER_REP_APP_CRASH                        2u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u
#define G_SW_HIDE                                0

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_IDC_PROMPT_HEADER                      0x0401
#define G_IDC_PROMPT_CONTENT                     0x0402

#define OWNER_POS_OFFSET                         50

typedef struct {
    LPCWSTR pwzMainInstruction;
    LPCWSTR pwzContent;
    LPCWSTR pwzAcceptButton;
    LPCWSTR pwzCancelButton;
    BOOL    bRequireElevation;
} G_WER_USER_PROMPT_INPUT;

_Static_assert(sizeof(G_WER_USER_PROMPT_INPUT) == 0x28, "WER_USER_PROMPT_INPUT size");
_Static_assert(offsetof(G_WER_USER_PROMPT_INPUT, pwzMainInstruction) == 0x00, "off 0x00");
_Static_assert(offsetof(G_WER_USER_PROMPT_INPUT, pwzContent) == 0x08, "off 0x08");
_Static_assert(offsetof(G_WER_USER_PROMPT_INPUT, pwzAcceptButton) == 0x10, "off 0x10");
_Static_assert(offsetof(G_WER_USER_PROMPT_INPUT, pwzCancelButton) == 0x18, "off 0x18");
_Static_assert(offsetof(G_WER_USER_PROMPT_INPUT, bRequireElevation) == 0x20, "off 0x20");

typedef struct {
    DWORD  dwSize;
    HANDLE hProcess;
    WCHAR  wzConsentKey[64];
    WCHAR  wzFriendlyEventName[128];
    WCHAR  wzApplicationName[128];
    WCHAR  wzApplicationPath[260];
    WCHAR  wzDescription[512];
    HWND   hwndParent;
} G_WER_REPORT_INFORMATION;

_Static_assert(sizeof(G_WER_REPORT_INFORMATION) == 2208, "WER_REPORT_INFORMATION size");

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpSetReportFlags)(HANDLE, DWORD);
typedef HRESULT (WINAPI *fn_WerpGetReportFlags)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpPromtUser)(HANDLE, HWND, const G_WER_USER_PROMPT_INPUT *, BOOL *);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_GetWindowRect)(HWND, RECT *);
typedef BOOL    (WINAPI *fn_ShowWindow)(HWND, int);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef UINT    (WINAPI *fn_GetDlgItemTextW)(HWND, int, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);

static fn_WerReportCloseHandle g_WerReportCloseHandle;
static fn_WerpSetReportFlags   g_WerpSetReportFlags;
static fn_WerpPromtUser        g_WerpPromtUser;

static fn_CreateWindowExW      g_CreateWindowExW;
static fn_DestroyWindow        g_DestroyWindow;
static fn_DefWindowProcW       g_DefWindowProcW;
static fn_IsWindowVisible      g_IsWindowVisible;
static fn_IsWindowEnabled      g_IsWindowEnabled;
static fn_GetWindowRect        g_GetWindowRect;
static fn_ShowWindow           g_ShowWindow;
static fn_CallNextHookEx       g_CallNextHookEx;
static fn_GetDlgItem           g_GetDlgItem;
static fn_GetDlgCtrlID         g_GetDlgCtrlID;
static fn_GetWindowTextW       g_GetWindowTextW;
static fn_GetDlgItemTextW      g_GetDlgItemTextW;
static fn_GetFocus             g_GetFocus;
static fn_PostMessageW         g_PostMessageW;
static fn_SendMessageW         g_SendMessageW;
static fn_EndDialog            g_EndDialog;

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

// ---- Cross-thread owner helper ----

typedef struct {
    LPCWSTR class_name;
    HANDLE  ev_ready;
    HANDLE  ev_done;
    HWND    hwnd_out;
} CrossThreadOwnerCtx;

static DWORD WINAPI cross_thread_owner_proc(LPVOID param) {
    CrossThreadOwnerCtx *ctx = (CrossThreadOwnerCtx *)param;
    HWND w = g_CreateWindowExW(
        0u, ctx->class_name, L"CrossThreadOwner450", WS_POPUP,
        20, 20, 120, 60, NULL, NULL, GetModuleHandleW(NULL), NULL);
    ctx->hwnd_out = w;
    SetEvent(ctx->ev_ready);
    WaitForSingleObject(ctx->ev_done, 5000u);
    if (w != NULL) {
        g_DestroyWindow(w);
    }
    return 0u;
}

// ---- Genuine WH_CALLWNDPROC modal driver state ----

enum {
    MODE_NONE = 0,
    MODE_CLICK_OK = 1,
    MODE_CLICK_CANCEL = 2,
    MODE_WM_CLOSE = 3,
    MODE_REENTRANT = 4,
    MODE_DESTROY_OWNER_THEN_OK = 5,
    MODE_CLOSE_REPORT_THEN_OK = 6,
    MODE_BLOCK_FLAG_THEN_OK = 7,
    MODE_FREE_HEAP_OUT_THEN_OK = 8,
    MODE_PROTECT_RO_OUT_THEN_OK = 9,
    MODE_HIDE_SPOOF_OK_THEN_CLOSE = 10,
    MODE_FORGE_ENDDIALOG_OK = 11,
};

static int     g_mode = MODE_NONE;
static HWND    g_owner_target = NULL;
static HANDLE  g_report_target = NULL;
static void   *g_heap_out_target = NULL;
static void   *g_vm_out_target = NULL;

static int     g_shown_count = 0;
static BOOL    g_owner_disabled = FALSE;
static int     g_focus_id = 0;
static RECT    g_dlg_rect;
static HRESULT g_reentrant_hr = HR_OK;

static WCHAR   g_cap_title[256];
static WCHAR   g_cap_header[256];
static WCHAR   g_cap_content[256];
static WCHAR   g_cap_ok[128];
static WCHAR   g_cap_cancel[128];

static void arm_driver(int mode, HWND owner, HANDLE rep, void *heap_out, void *vm_out) {
    g_mode = mode;
    g_owner_target = owner;
    g_report_target = rep;
    g_heap_out_target = heap_out;
    g_vm_out_target = vm_out;
    g_shown_count = 0;
    g_owner_disabled = FALSE;
    g_focus_id = 0;
    memset(&g_dlg_rect, 0, sizeof(g_dlg_rect));
    g_reentrant_hr = HR_OK;
    g_cap_title[0] = 0;
    g_cap_header[0] = 0;
    g_cap_content[0] = 0;
    g_cap_ok[0] = 0;
    g_cap_cancel[0] = 0;
}

static LRESULT CALLBACK prompt_driver_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        if (g_mode != MODE_NONE && cwp->message == G_WM_WINDOWPOSCHANGED &&
            g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hhdr = g_GetDlgItem(hdlg, G_IDC_PROMPT_HEADER);
            HWND hcnt = g_GetDlgItem(hdlg, G_IDC_PROMPT_CONTENT);
            HWND hok = g_GetDlgItem(hdlg, G_IDOK);
            HWND hcancel = g_GetDlgItem(hdlg, G_IDCANCEL);
            if (hhdr != NULL && hcnt != NULL && hok != NULL && hcancel != NULL) {
                int mode = g_mode;
                g_mode = MODE_NONE;
                g_shown_count++;

                if (g_owner_target != NULL) {
                    g_owner_disabled = !g_IsWindowEnabled(g_owner_target);
                }
                HWND hfocus = g_GetFocus();
                g_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                g_GetWindowRect(hdlg, &g_dlg_rect);

                g_GetWindowTextW(hdlg, g_cap_title, (int)(sizeof(g_cap_title) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_PROMPT_HEADER, g_cap_header,
                                  (int)(sizeof(g_cap_header) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_PROMPT_CONTENT, g_cap_content,
                                  (int)(sizeof(g_cap_content) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDOK, g_cap_ok,
                                  (int)(sizeof(g_cap_ok) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDCANCEL, g_cap_cancel,
                                  (int)(sizeof(g_cap_cancel) / sizeof(WCHAR)));

                if (mode == MODE_CLICK_OK) {
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_CLICK_CANCEL) {
                    g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_WM_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (mode == MODE_REENTRANT) {
                    G_WER_USER_PROMPT_INPUT inner_inp = { NULL, NULL, NULL, NULL, FALSE };
                    BOOL inner_resp = TRUE;
                    g_reentrant_hr = g_WerpPromtUser(g_report_target, NULL, &inner_inp, &inner_resp);
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_DESTROY_OWNER_THEN_OK) {
                    if (g_owner_target != NULL) {
                        g_DestroyWindow(g_owner_target);
                    }
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_CLOSE_REPORT_THEN_OK) {
                    if (g_report_target != NULL) {
                        g_WerReportCloseHandle(g_report_target);
                    }
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_BLOCK_FLAG_THEN_OK) {
                    if (g_report_target != NULL) {
                        g_WerpSetReportFlags(g_report_target, 0x00100000u);
                    }
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_FREE_HEAP_OUT_THEN_OK) {
                    if (g_heap_out_target != NULL) {
                        HeapFree(GetProcessHeap(), 0u, g_heap_out_target);
                    }
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_PROTECT_RO_OUT_THEN_OK) {
                    if (g_vm_out_target != NULL) {
                        DWORD old_prot = 0u;
                        VirtualProtect(g_vm_out_target, PAGE_STRIDE, PAGE_READONLY, &old_prot);
                    }
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_HIDE_SPOOF_OK_THEN_CLOSE) {
                    g_ShowWindow(hdlg, G_SW_HIDE);
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDOK, (LPARAM)hok);
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (mode == MODE_FORGE_ENDDIALOG_OK) {
                    g_EndDialog(hdlg, (INT_PTR)G_IDOK);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(k32 != NULL && wer != NULL && u32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer) && is_port_builtin(u32));

    GET(wer, fn_WerReportCreate, WerReportCreate);
    GET(wer, fn_WerReportCloseHandle, WerReportCloseHandle);
    GET(wer, fn_WerpSetReportFlags, WerpSetReportFlags);
    GET(wer, fn_WerpGetReportFlags, WerpGetReportFlags);
    GET(wer, fn_WerpPromtUser, WerpPromtUser);

    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_GetWindowRect, GetWindowRect);
    GET(u32, fn_ShowWindow, ShowWindow);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetDlgItemTextW, GetDlgItemTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_EndDialog, EndDialog);

    g_WerReportCloseHandle = pWerReportCloseHandle;
    g_WerpSetReportFlags = pWerpSetReportFlags;
    g_WerpPromtUser = pWerpPromtUser;
    g_CreateWindowExW = pCreateWindowExW;
    g_DestroyWindow = pDestroyWindow;
    g_DefWindowProcW = pDefWindowProcW;
    g_IsWindowVisible = pIsWindowVisible;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_GetWindowRect = pGetWindowRect;
    g_ShowWindow = pShowWindow;
    g_CallNextHookEx = pCallNextHookEx;
    g_GetDlgItem = pGetDlgItem;
    g_GetDlgCtrlID = pGetDlgCtrlID;
    g_GetWindowTextW = pGetWindowTextW;
    g_GetDlgItemTextW = pGetDlgItemTextW;
    g_GetFocus = pGetFocus;
    g_PostMessageW = pPostMessageW;
    g_SendMessageW = pSendMessageW;
    g_EndDialog = pEndDialog;

    // 1. Register guest owner class and create live local + foreign reports.
    static const WCHAR kOwnerClass[] = L"ZeroPrompt450OwnerClass";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = kOwnerClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0u, kOwnerClass, L"ZeroPrompt450 Owner", WS_POPUP,
        110, 130, 180, 90, NULL, NULL, wc.hInstance, NULL);
    CHECK(owner != NULL);

    G_WER_REPORT_INFORMATION rep_info;
    memset(&rep_info, 0, sizeof(rep_info));
    rep_info.dwSize = (DWORD)sizeof(rep_info);
    rep_info.hProcess = GetCurrentProcess();
    wcscpy(rep_info.wzApplicationName, L"GuestPrompt450App");

    HANDLE hrep = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &rep_info, &hrep) == HR_OK);
    CHECK(hrep != NULL);

    G_WER_REPORT_INFORMATION foreign_info;
    memset(&foreign_info, 0, sizeof(foreign_info));
    foreign_info.dwSize = (DWORD)sizeof(foreign_info);
    foreign_info.hProcess = (HANDLE)(uintptr_t)0x5678u;
    wcscpy(foreign_info.wzApplicationName, L"Foreign450App");

    HANDLE hforeign = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &foreign_info, &hforeign) == HR_OK);
    CHECK(hforeign != NULL);

    G_WER_USER_PROMPT_INPUT input = {
        L"Allow local report inspection?",
        L"Guest-local WER diagnostic prompt details.",
        L"Send Report",
        L"Do Not Send",
        FALSE
    };

    // 2. Negative validation without hook driver (headless refusal + parameter checks).
    BOOL resp = 99;
    CHECK(pWerpPromtUser(NULL, owner, &input, &resp) == HR_INVALIDARG);
    CHECK(resp == 99);
    CHECK(pWerpPromtUser(hrep, owner, NULL, &resp) == HR_INVALIDARG);
    CHECK(resp == 99);
    CHECK(pWerpPromtUser(hrep, owner, &input, NULL) == HR_INVALIDARG);

    resp = TRUE;
    CHECK(pWerpPromtUser((HANDLE)(uintptr_t)0x1234u, NULL, &input, &resp) == HR_INVALIDARG);
    CHECK(resp == FALSE);

    HANDLE closed_rep = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &closed_rep) == HR_OK);
    CHECK(pWerReportCloseHandle(closed_rep) == HR_OK);
    resp = TRUE;
    CHECK(pWerpPromtUser(closed_rep, NULL, &input, &resp) == HR_INVALIDARG);
    CHECK(resp == FALSE);

    // Foreign-process report ownership rejection.
    resp = TRUE;
    CHECK(pWerpPromtUser(hforeign, NULL, &input, &resp) == HR_ACCESSDENIED);
    CHECK(resp == FALSE);

    // Report flags 0x00180000 block UI prompting with ERROR_CAN_NOT_COMPLETE (0x800703EF).
    static const DWORD bad_flags[3] = { 0x00080000u, 0x00100000u, 0x00180000u };
    for (int i = 0; i < 3; i++) {
        CHECK(pWerpSetReportFlags(hrep, bad_flags[i]) == HR_OK);
        DWORD cur_flags = 0u;
        CHECK(pWerpGetReportFlags(hrep, &cur_flags) == HR_OK && cur_flags == bad_flags[i]);
        resp = TRUE;
        CHECK(pWerpPromtUser(hrep, owner, &input, &resp) == HR_CAN_NOT_COMPLETE);
        CHECK(resp == FALSE);
    }
    CHECK(pWerpSetReportFlags(hrep, 0x00000001u) == HR_OK);

    // Unsupported elevation rejected honestly with ERROR_NOT_SUPPORTED.
    G_WER_USER_PROMPT_INPUT elev_input = input;
    elev_input.bRequireElevation = TRUE;
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, owner, &elev_input, &resp) == HR_NOT_SUPPORTED);
    CHECK(resp == FALSE);

    // Invalid and cross-thread owner handles.
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, (HWND)(uintptr_t)0x1234u, &input, &resp) == HR_INVALID_WINDOW_HANDLE);
    CHECK(resp == FALSE);

    CrossThreadOwnerCtx ct_ctx;
    ct_ctx.class_name = kOwnerClass;
    ct_ctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    ct_ctx.ev_done = CreateEventW(NULL, TRUE, FALSE, NULL);
    ct_ctx.hwnd_out = NULL;
    CHECK(ct_ctx.ev_ready != NULL && ct_ctx.ev_done != NULL);
    HANDLE hthr = CreateThread(NULL, 0, cross_thread_owner_proc, &ct_ctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(ct_ctx.ev_ready, 5000u) == WAIT_OBJECT_0);
    CHECK(ct_ctx.hwnd_out != NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, ct_ctx.hwnd_out, &input, &resp) == HR_WINDOW_OF_OTHER_THREAD);
    CHECK(resp == FALSE);
    CHECK(SetEvent(ct_ctx.ev_done));
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(hthr));
    CHECK(CloseHandle(ct_ctx.ev_ready));
    CHECK(CloseHandle(ct_ctx.ev_done));

    // Guard-page straddling input struct, input string, and read-only output buffer.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL,
                         (const G_WER_USER_PROMPT_INPUT *)(void *)(pages + PAGE_STRIDE - 0x20u),
                         &resp) == HR_NOACCESS);
    CHECK(resp == FALSE);

    WCHAR *straddle_w = (WCHAR *)(void *)(pages + PAGE_STRIDE - 4u);
    straddle_w[0] = L'W';
    straddle_w[1] = L'E';
    G_WER_USER_PROMPT_INPUT bad_str_input = input;
    bad_str_input.pwzContent = straddle_w;
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL, &bad_str_input, &resp) == HR_NOACCESS);
    CHECK(resp == FALSE);

    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pWerpPromtUser(hrep, NULL, &input, (BOOL *)(void *)pages) == HR_NOACCESS);
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

    // Headless refusal without active hook driver (no auto-accept or synthetic cancel).
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, owner, &input, &resp) == HR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(resp == FALSE);

    // 3. Install genuine WH_CALLWNDPROC guest driver for interactive modal tests.
    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)prompt_driver_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    // 3a. Accept via real IDOK button click with real owner window.
    arm_driver(MODE_CLICK_OK, owner, NULL, NULL, NULL);
    resp = FALSE;
    CHECK(pWerpPromtUser(hrep, owner, &input, &resp) == HR_OK);
    CHECK(resp == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(g_owner_disabled == TRUE);
    CHECK(pIsWindowEnabled(owner) != FALSE);
    CHECK(g_focus_id == G_IDCANCEL);
    CHECK(wcscmp(g_cap_title, L"GuestPrompt450App") == 0);
    CHECK(wcscmp(g_cap_header, L"Allow local report inspection?") == 0);
    CHECK(wcscmp(g_cap_content, L"Guest-local WER diagnostic prompt details.") == 0);
    CHECK(wcscmp(g_cap_ok, L"Send Report") == 0);
    CHECK(wcscmp(g_cap_cancel, L"Do Not Send") == 0);
    CHECK(g_dlg_rect.left == 110 + OWNER_POS_OFFSET);
    CHECK(g_dlg_rect.top == 130 + OWNER_POS_OFFSET);

    // 3b. Cancel via real IDCANCEL button click.
    arm_driver(MODE_CLICK_CANCEL, owner, NULL, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, owner, &input, &resp) == HR_OK);
    CHECK(resp == FALSE);
    CHECK(g_shown_count == 1);

    // 3c. Dismiss via WM_CLOSE.
    arm_driver(MODE_WM_CLOSE, NULL, NULL, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL, &input, &resp) == HR_OK);
    CHECK(resp == FALSE);
    CHECK(g_shown_count == 1);

    // 3d. All-NULL prompt strings + unaligned output buffer with guard bytes.
    G_WER_USER_PROMPT_INPUT default_input = { NULL, NULL, NULL, NULL, FALSE };
    BYTE raw_out[sizeof(BOOL) + 2];
    memset(raw_out, 0x5A, sizeof(raw_out));
    arm_driver(MODE_CLICK_OK, NULL, NULL, NULL, NULL);
    CHECK(pWerpPromtUser(hrep, NULL, &default_input, (BOOL *)(void *)(raw_out + 1)) == HR_OK);
    CHECK(raw_out[0] == 0x5A && raw_out[1 + sizeof(BOOL)] == 0x5A);
    BOOL unaligned_resp = FALSE;
    memcpy(&unaligned_resp, raw_out + 1, sizeof(unaligned_resp));
    CHECK(unaligned_resp == TRUE);
    CHECK(wcscmp(g_cap_ok, L"Send information") == 0);
    CHECK(wcscmp(g_cap_cancel, L"Cancel") == 0);

    // 3e. Same-thread reentry inside modal -> inner fails HR_BUSY, outer completes.
    arm_driver(MODE_REENTRANT, NULL, hrep, NULL, NULL);
    resp = FALSE;
    CHECK(pWerpPromtUser(hrep, NULL, &input, &resp) == HR_OK);
    CHECK(resp == TRUE);
    CHECK(g_reentrant_hr == HR_BUSY);

    // 3f. Owner destroyed across modal callback -> HR_INVALID_WINDOW_HANDLE, FALSE.
    HWND doomed_owner = pCreateWindowExW(
        0u, kOwnerClass, L"DoomedOwner450", WS_POPUP,
        40, 40, 120, 60, NULL, NULL, wc.hInstance, NULL);
    CHECK(doomed_owner != NULL);
    arm_driver(MODE_DESTROY_OWNER_THEN_OK, doomed_owner, NULL, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, doomed_owner, &input, &resp) == HR_INVALID_WINDOW_HANDLE);
    CHECK(resp == FALSE);

    // 3g. Report closed across modal callback -> HR_INVALIDARG, FALSE.
    HANDLE doomed_rep = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &doomed_rep) == HR_OK);
    arm_driver(MODE_CLOSE_REPORT_THEN_OK, NULL, doomed_rep, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(doomed_rep, NULL, &input, &resp) == HR_INVALIDARG);
    CHECK(resp == FALSE);

    // 3h. Report flags mutated to 0x00100000 across modal callback -> HR_CAN_NOT_COMPLETE.
    arm_driver(MODE_BLOCK_FLAG_THEN_OK, NULL, hrep, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL, &input, &resp) == HR_CAN_NOT_COMPLETE);
    CHECK(resp == FALSE);
    CHECK(pWerpSetReportFlags(hrep, 0u) == HR_OK);

    // 3i. HeapFree output across modal callback -> OutputSpan watch rejects with HR_NOACCESS.
    BOOL *heap_out = (BOOL *)HeapAlloc(GetProcessHeap(), 0u, 16u);
    CHECK(heap_out != NULL);
    *heap_out = TRUE;
    arm_driver(MODE_FREE_HEAP_OUT_THEN_OK, NULL, NULL, heap_out, NULL);
    CHECK(pWerpPromtUser(hrep, NULL, &input, heap_out) == HR_NOACCESS);

    // 3j. VirtualProtect output to PAGE_READONLY across modal callback -> HR_NOACCESS.
    *(BOOL *)(void *)pages = TRUE;
    arm_driver(MODE_PROTECT_RO_OUT_THEN_OK, NULL, NULL, NULL, pages);
    CHECK(pWerpPromtUser(hrep, NULL, &input, (BOOL *)(void *)pages) == HR_NOACCESS);

    // 3k. Hide dialog then spoof WM_COMMAND(IDOK) -> disarmed, cannot accept.
    arm_driver(MODE_HIDE_SPOOF_OK_THEN_CLOSE, NULL, NULL, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL, &input, &resp) == HR_OK);
    CHECK(resp == FALSE);

    // 3l. Forged EndDialog(IDOK) bypassing button -> HR_INVALID_DATA, FALSE.
    arm_driver(MODE_FORGE_ENDDIALOG_OK, NULL, NULL, NULL, NULL);
    resp = TRUE;
    CHECK(pWerpPromtUser(hrep, NULL, &input, &resp) == HR_INVALID_DATA);
    CHECK(resp == FALSE);

    // 4. Cleanup all guest-local hooks, windows, reports, allocations, and DLLs.
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(kOwnerClass, wc.hInstance));
    CHECK(pWerReportCloseHandle(hrep) == HR_OK);
    CHECK(pWerReportCloseHandle(hforeign) == HR_OK);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(wer));

    puts("PASS zero_prompt450");
    return 0;
}
